// SPDX-License-Identifier: GPL-3.0-or-later
//! Control-thread device identities and JACK graph observations.

use cpal::traits::{DeviceTrait, HostTrait};
use cpal::{Device, DeviceId, Host, HostId, SampleFormat};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::CStr;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::health::OutputLoss;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceChoice {
    pub id: DeviceId,
    pub label: String,
}

/// Put safe, recognizable output routes before aliases and virtual endpoints.
///
/// This is only a deterministic discovery order. A successful open is still
/// the evidence that a route works, and an explicit device choice is never
/// reordered or replaced by this helper.
pub(super) fn output_priority(host: HostId, id: Option<&DeviceId>, label: &str) -> (u8, String) {
    let id_text = id.map_or("", DeviceId::id).to_ascii_lowercase();
    let label = label.to_ascii_lowercase();
    let is_default = match host {
        HostId::Alsa | HostId::PulseAudio => id_text == "default",
        HostId::Jack => id_text == "output",
    };
    if is_default {
        return (0, id_text);
    }

    let digital = ["hdmi", "iec958", "s/pdif", "digital"]
        .iter()
        .any(|part| label.contains(part) || id_text.contains(part));
    let virtual_route = [
        "null", "loopback", "monitor", "surround", "dmix", "pulse", "pipewire",
    ]
    .iter()
    .any(|part| label.contains(part) || id_text.contains(part));
    let recognizable_analog = (label.contains("air 192")
        || label.contains("air192")
        || label.contains("hda intel")
        || label.contains("built-in")
        || label.contains("sof-hda")
        || label.contains("pch"))
        && !digital
        && !label.contains("headphone");
    let rank = if virtual_route {
        4
    } else if recognizable_analog {
        1
    } else if digital || label.contains("headphone") {
        3
    } else {
        2
    };
    (rank, id_text)
}

pub(super) fn sort_output_choices(host: HostId, choices: &mut [DeviceChoice]) {
    choices.sort_by_key(|choice| output_priority(host, Some(&choice.id), &choice.label));
}

pub(super) fn sort_output_devices(host: HostId, devices: &mut [Device]) {
    devices.sort_by_key(|device| {
        let label = device.to_string();
        output_priority(host, device.id().ok().as_ref(), &label)
    });
}

fn alsa_card_id(index: u32) -> Option<String> {
    let path = Path::new("/proc/asound").join(format!("card{index}/id"));
    let value = std::fs::read_to_string(path).ok()?;
    let id = value.trim();
    (!id.is_empty()).then(|| id.to_owned())
}

fn stable_alsa_pcm_id(raw: &str, card_id: impl FnOnce(u32) -> Option<String>) -> Option<String> {
    let Some((kind, address)) = raw.split_once(':') else {
        return Some(raw.to_owned());
    };
    if !matches!(kind, "hw" | "plughw") && !address.starts_with("CARD=") {
        return Some(raw.to_owned());
    }
    let (card, device) = address.split_once(',').unwrap_or((address, "0"));
    let card = card.strip_prefix("CARD=").unwrap_or(card);
    let device = device
        .strip_prefix("DEV=")
        .unwrap_or(device)
        .parse::<u32>()
        .ok()?;
    let card = match card.parse::<u32>() {
        Ok(index) => card_id(index)?,
        Err(_) if !card.is_empty() => card.to_owned(),
        Err(_) => return None,
    };
    Some(format!("{kind}:CARD={card},DEV={device}"))
}

pub(super) fn device_key(id: &DeviceId) -> Option<DeviceId> {
    if id.host() == HostId::Alsa {
        stable_alsa_pcm_id(id.id(), alsa_card_id).map(|key| DeviceId::new(id.host(), key))
    } else {
        Some(id.clone())
    }
}

pub(super) fn devices_for_direction(host: &Host, input: bool) -> Vec<(DeviceChoice, Device)> {
    let mut devices = BTreeMap::<String, (bool, DeviceChoice, Device)>::new();
    for device in host.devices().into_iter().flatten() {
        if !(if input {
            device.supports_input()
        } else {
            device.supports_output()
        }) {
            continue;
        }
        let Ok(raw) = device.id() else { continue };
        let Some(id) = device_key(&raw) else { continue };
        let named = raw == id;
        let key = id.to_string();
        if devices
            .get(&key)
            .is_some_and(|(valid, _, _)| *valid || !named)
        {
            continue;
        }
        let choice = DeviceChoice {
            id,
            label: device.to_string(),
        };
        devices.insert(key, (named, choice, device));
    }
    devices
        .into_values()
        .map(|(_, choice, device)| (choice, device))
        .collect()
}

/// Direct ALSA and JACK inputs. The ALSA default remains available for
/// custom configuration, while explicitly selected hardware stays pinned.
pub fn direct_input_devices(host_id: HostId) -> Vec<DeviceChoice> {
    let Ok(host) = cpal::host_from_id(host_id) else {
        return Vec::new();
    };
    devices_for_direction(&host, true)
        .into_iter()
        .map(|(choice, _)| choice)
        .collect()
}

pub fn direct_input_device(id: &DeviceId) -> Option<Device> {
    let host = cpal::host_from_id(id.host()).ok()?;
    match (id.host(), id.id()) {
        (HostId::Alsa, "default") | (HostId::Jack, "input") => {
            return host.default_input_device();
        }
        (HostId::Jack, _) => return None,
        _ => {}
    }
    devices_for_direction(&host, true)
        .into_iter()
        .find_map(|(choice, device)| (choice.id == *id).then_some(device))
}

fn alsa_raw_id(id: &DeviceId) -> Option<DeviceId> {
    let (kind, address) = id.id().split_once(':')?;
    if matches!(kind, "hw" | "plughw") && address.starts_with("CARD=") {
        return Some(DeviceId::new(id.host(), format!("hw:{address}")));
    }
    None
}

/// Restrict convertible profiles to their raw PCM's physical channel count.
/// A software alias reporting the enumeration maximum is ambiguous, so keep
/// its stereo default. Explicit fixed-width software PCMs remain testable.
pub(super) fn alsa_channel_limit(
    host: &Host,
    id: &DeviceId,
    input: bool,
    rate: u32,
    offered: usize,
) -> Option<usize> {
    let Some(raw) = alsa_raw_id(id) else {
        return match offered {
            0 | 64.. => None,
            3.. if id.id() == "default" => None,
            _ => Some(offered),
        };
    };
    if raw == *id {
        return Some(offered);
    }
    let raw_width = devices_for_direction(host, input)
        .into_iter()
        .find_map(|(choice, device)| (choice.id == raw).then_some(device))
        .and_then(|device| {
            let width = |config: cpal::SupportedStreamConfigRange| {
                (config.min_sample_rate()..=config.max_sample_rate())
                    .contains(&rate)
                    .then(|| usize::from(config.channels()))
            };
            if input {
                device
                    .supported_input_configs()
                    .ok()?
                    .filter_map(width)
                    .max()
            } else {
                device
                    .supported_output_configs()
                    .ok()?
                    .filter_map(width)
                    .max()
            }
        });
    Some(offered.min(raw_width?))
}

/// Maximum float PCM input width for an ALSA route at the live rate. ALSA's
/// capability calls can open the PCM and belong on the control thread.
pub fn alsa_input_channels(id: &DeviceId, rate: u32) -> Option<usize> {
    let offered = direct_input_device(id)?
        .supported_input_configs()
        .ok()?
        .filter(|config| {
            config.sample_format() == SampleFormat::F32
                && (config.min_sample_rate()..=config.max_sample_rate()).contains(&rate)
        })
        .map(|config| usize::from(config.channels()))
        .max()?;
    let host = cpal::host_from_id(HostId::Alsa).ok()?;
    alsa_channel_limit(&host, id, true, rate, offered)
}

/// Recheck numeric ALSA slots after opening a stream. Named devices compare
/// without translating back to a potentially recycled card index.
pub fn opened_device_matches(raw: &DeviceId, expected: &DeviceId) -> bool {
    device_key(raw).as_ref() == Some(expected)
}

/// A port on the application client and the peers found when it opened.
type JackPorts = Vec<(String, Vec<String>)>;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(from = "JackPorts", into = "JackPorts")]
pub struct JackRoute(
    Arc<Mutex<JackPorts>>,
    /// Links somebody added beside those of the route, for each port. Playback
    /// does not depend on them, but a new stream gets them too.
    Arc<Mutex<Vec<Vec<String>>>>,
);

impl From<JackPorts> for JackRoute {
    fn from(ports: JackPorts) -> Self {
        Self(Arc::new(Mutex::new(ports)), Arc::default())
    }
}

impl From<JackRoute> for JackPorts {
    fn from(route: JackRoute) -> Self {
        let ports = route.0.lock().unwrap_or_else(|error| error.into_inner());
        ports.clone()
    }
}

impl JackRoute {
    pub fn opened(before: &BTreeSet<String>, capture: bool, channels: usize) -> Option<Self> {
        let own = std::process::id();
        Self::from_snapshot(&JackGraph::open()?, before, own, capture, channels)
    }

    pub(super) fn from_snapshot(
        graph: &JackGraph,
        before: &BTreeSet<String>,
        process: u32,
        capture: bool,
        channels: usize,
    ) -> Option<Self> {
        let current = graph.stream_clients(process, capture);
        let mut added = current.difference(before);
        let client = added.next()?;
        if added.next().is_some() {
            return None;
        }
        Self::read_with(graph, client, if capture { "in" } else { "out" }, channels)
    }

    fn read_with(graph: &JackGraph, client: &str, prefix: &str, channels: usize) -> Option<Self> {
        let routes: Vec<_> = (0..channels)
            .filter_map(|index| {
                let port = format!("{client}:{prefix}_{index}");
                let peers = graph.connections(&port)?.to_vec();
                Some((port, peers))
            })
            .collect();
        (routes.len() == channels && channels != 0).then(|| routes.into())
    }

    /// Confirm CPAL's initial client slots are connected to the expected
    /// physical names. The driver must refuse ambiguous numbering.
    pub fn matches_system_ports(&self, expected: &[String]) -> bool {
        let routes = self.0.lock().unwrap_or_else(|error| error.into_inner());
        routes.len() == expected.len()
            && routes
                .iter()
                .zip(expected)
                .all(|((_, peers), port)| peers.as_slice() == std::slice::from_ref(port))
    }

    pub fn peer_label(&self) -> String {
        let routes = self.0.lock().unwrap_or_else(|error| error.into_inner());
        routes
            .iter()
            .flat_map(|(_, peers)| peers.iter().map(String::as_str))
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// The programs behind the linked ports, each once, as JACK names them.
    pub fn peer_clients(&self) -> Vec<String> {
        let routes = self.0.lock().unwrap_or_else(|error| error.into_inner());
        clients_of(routes.iter().flat_map(|(_, peers)| peers))
    }

    /// What is wrong with the links in `graph`, and the programs at their
    /// other ends. `None` while every known link holds.
    pub fn broken(&self, graph: &JackGraph) -> Option<(OutputLoss, Vec<String>)> {
        if self.connected(graph) {
            self.remember_added(graph);
            return None;
        }
        let routes = self.0.lock().unwrap_or_else(|error| error.into_inner());
        let mut missing = Vec::new();
        for (port, peers) in routes.iter() {
            let Some(now) = graph.connections(port) else {
                // Rusty's own port is gone. That says nothing about the others.
                return Some((OutputLoss::LinkLost, Vec::new()));
            };
            missing.extend(peers.iter().filter(|peer| !now.contains(peer)));
        }
        let gone = missing
            .iter()
            .copied()
            .filter(|peer| !graph.ports.contains_key(*peer));
        let gone = clients_of(gone);
        Some(if gone.is_empty() {
            (OutputLoss::LinkCut, clients_of(missing))
        } else {
            (OutputLoss::LinkLost, gone)
        })
    }

    /// While the route holds, every other link was added beside it. Known as
    /// that, it is not taken for a moved one when the route breaks.
    fn remember_added(&self, graph: &JackGraph) {
        let routes = self.0.lock().unwrap_or_else(|error| error.into_inner());
        let added = routes
            .iter()
            .map(|(port, peers)| {
                let now = graph.connections(port).unwrap_or_default().iter();
                now.filter(|peer| !peers.contains(peer)).cloned().collect()
            })
            .collect();
        *self.1.lock().unwrap_or_else(|error| error.into_inner()) = added;
    }

    /// What a new stream is linked to: the route, and of the added links those
    /// whose ports are there.
    fn to_restore(&self, graph: &JackGraph) -> Vec<Vec<String>> {
        let mut wanted = self.peer_channels();
        let added = self.1.lock().unwrap_or_else(|error| error.into_inner());
        for (peers, added) in wanted.iter_mut().zip(added.iter()) {
            let there = added.iter().filter(|peer| graph.ports.contains_key(*peer));
            peers.extend(there.cloned());
        }
        wanted
    }

    /// Follow links somebody made by hand: if Rusty's ports lead to a port
    /// that is neither in this route nor was added beside it, the links in
    /// `graph` become the route.
    pub fn take_over(&self, graph: &JackGraph) -> bool {
        let mut routes = self.0.lock().unwrap_or_else(|error| error.into_inner());
        let mut added = self.1.lock().unwrap_or_else(|error| error.into_inner());
        let mut moved = false;
        let mut linked = Vec::with_capacity(routes.len());
        for (index, (port, peers)) in routes.iter().enumerate() {
            let Some(now) = graph.connections(port) else {
                return false;
            };
            let added = added.get(index).map_or(&[][..], Vec::as_slice);
            moved |= now
                .iter()
                .any(|peer| !peers.contains(peer) && !added.contains(peer));
            linked.push((port.clone(), now.to_vec()));
        }
        if moved {
            *routes = linked;
            added.clear();
        }
        moved
    }

    /// Channel-ordered JACK source peers for route compatibility checks.
    pub fn peer_channels(&self) -> Vec<Vec<String>> {
        let routes = self.0.lock().unwrap_or_else(|error| error.into_inner());
        routes.iter().map(|(_, peers)| peers.clone()).collect()
    }

    /// Whether two saved routes describe the same channel-to-peer mapping.
    /// Port names belong to their old stream; peers and channel order are the
    /// properties `restore` reproduces on a fresh stream.
    pub fn same_peer_mapping(&self, other: &Self) -> bool {
        self.peer_channels() == other.peer_channels()
    }

    /// Construct a saved-route fixture from channel-ordered peer lists. The
    /// generated application port names are placeholders: `restore` uses the
    /// expected peers and channel order, never the previous stream's ports.
    #[doc(hidden)]
    pub fn from_channel_peers(channels: &[Vec<String>]) -> Self {
        let routes = channels
            .iter()
            .enumerate()
            .map(|(index, peers)| (format!("saved:in_{index}"), peers.clone()))
            .collect::<JackPorts>();
        routes.into()
    }

    /// An empty manual patch is valid while waiting for the user, but
    /// should never be advertised as a working stereo output.
    pub fn unpatched_channels(&self) -> usize {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter(|(_, peers)| peers.is_empty())
            .count()
    }

    /// The caller explicitly selected this destination. Never repatch an
    /// existing edge, including one made since the last background probe.
    pub fn connect_stereo(&self, destination: &str) -> Result<(), String> {
        let sources = {
            let routes = self.0.lock().unwrap_or_else(|e| e.into_inner());
            let [(left, l), (right, r)] = routes.as_slice() else {
                return Err("JACK output is not stereo".into());
            };
            if !l.is_empty() || !r.is_empty() {
                return Err("JACK output is already patched".into());
            }
            [left.clone(), right.clone()]
        };
        jack_control(&JackRequest::ConnectStereo(sources, destination.into()))?;
        Ok(())
    }

    pub fn connected(&self, graph: &JackGraph) -> bool {
        let mut routes = self
            .0
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone();
        let mut learned = false;
        for (port, peers) in &mut routes {
            let Some(now) = graph.connections(port) else {
                return false;
            };
            if peers.is_empty() && !now.is_empty() {
                *peers = now.to_vec();
                learned = true;
            } else if peers.iter().any(|peer| !now.contains(peer)) {
                return false;
            }
        }
        if learned {
            *self.0.lock().unwrap_or_else(|error| error.into_inner()) = routes;
        }
        true
    }

    pub fn endpoints_present(&self, graph: &JackGraph) -> bool {
        let routes = self
            .0
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone();
        routes
            .iter()
            .flat_map(|(_, peers)| peers)
            .all(|peer| graph.ports.contains_key(peer))
    }

    pub fn same_stream(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    /// Restore the previous channel-to-peer relationships onto this fresh
    /// stream. Only edges of the just-opened application ports are modified.
    pub fn restore(&self, previous: &Self, capture: bool) -> Result<(), String> {
        let current = self.0.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let expected = previous.0.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if current.len() != expected.len() {
            return Err("The JACK stream opened with a different channel count".into());
        }
        let graph = JackGraph::open().ok_or("The JACK server is unavailable")?;
        if !previous.endpoints_present(&graph) {
            return Err("A previous JACK peer is still missing".into());
        }
        let mut restored = Vec::with_capacity(current.len());
        let mut changes = Vec::new();
        let wanted = previous.to_restore(&graph);
        for (((port, connected), (_, known)), peers) in
            current.into_iter().zip(expected).zip(wanted)
        {
            for peer in connected.iter().filter(|peer| !peers.contains(peer)) {
                changes.push(JackConnection::new(&port, peer, capture, false));
            }
            for peer in peers.iter().filter(|peer| !connected.contains(peer)) {
                changes.push(JackConnection::new(&port, peer, capture, true));
            }
            restored.push((port, known));
        }
        if !changes.is_empty() {
            jack_control(&JackRequest::Restore(changes))?;
        }
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = restored;
        Ok(())
    }
}

/// The program of each port, as JACK names it, each once.
fn clients_of<'a>(ports: impl IntoIterator<Item = &'a String>) -> Vec<String> {
    let mut clients: Vec<String> = Vec::new();
    for port in ports {
        let client = port.split_once(':').map_or(port.as_str(), |(name, _)| name);
        if !clients.iter().any(|known| known == client) {
            clients.push(client.to_owned());
        }
    }
    clients
}

static JACK_CONTROL_EXE: OnceLock<PathBuf> = OnceLock::new();
pub const JACK_CONTROL_ARG: &str = "--internal-jack-control";

pub fn set_jack_control_executable(exe: PathBuf) {
    let _ = JACK_CONTROL_EXE.set(exe);
}

pub(super) fn has_jack_control() -> bool {
    JACK_CONTROL_EXE.get().is_some()
}

/// Snapshot from a separate process. JACK2 can destroy existing clients when
/// opening a new client after server shutdown, before Rust can drop them.
/// The control probe must therefore never share libjack globals with CPAL.
#[derive(Deserialize, Serialize)]
pub struct JackGraph {
    pub sample_rate: u32,
    ports: BTreeMap<String, Vec<String>>,
    pub stereo_destination: Option<String>,
}

impl JackGraph {
    pub fn open() -> Option<Self> {
        // The engine process has the streams, and this one those that play in
        // the app.
        let owners = [Some(std::process::id()), crate::process::engine_pid()];
        jack_control(&JackRequest::Snapshot(
            owners.into_iter().flatten().collect(),
        ))
        .ok()?
    }

    /// Whether anything in the graph can receive audio playback. PipeWire has
    /// none while another sound server holds every card.
    pub fn has_playback_ports(&self) -> bool {
        self.ports.keys().any(|name| name.contains(":playback_"))
    }

    /// The exact ordered numeric endpoints behind CPAL's automatic route.
    /// A sparse or ambiguous list cannot define physical channel numbers.
    pub fn system_ports(&self, capture: bool) -> Option<Vec<String>> {
        let prefix = if capture {
            "system:capture_"
        } else {
            "system:playback_"
        };
        let mut numbered = self
            .ports
            .keys()
            .filter_map(|name| {
                name.strip_prefix(prefix).map(|suffix| {
                    suffix
                        .parse::<usize>()
                        .ok()
                        .map(|number| (number, name.clone()))
                })
            })
            .collect::<Option<Vec<_>>>()?;
        numbered.sort_by_key(|(number, _)| *number);
        if numbered.len() > crate::graph::MAX_OUTPUT_PAIRS * 2
            || numbered
                .iter()
                .enumerate()
                .any(|(index, (number, _))| *number != index + 1)
        {
            return None;
        }
        Some(numbered.into_iter().map(|(_, name)| name).collect())
    }

    /// Clients of the streams that `process` has open.
    pub fn stream_clients(&self, process: u32, capture: bool) -> BTreeSet<String> {
        // CPAL 0.18 creates one client per stream and JACK disambiguates
        // another stream from the same process by adding a suffix. The caller's
        // before/after diff accepts one new client only, so concurrent opens
        // within that process remain ambiguous and fail closed.
        let direction = if capture { "in" } else { "out" };
        let prefix = format!("cpal_client_{process}_{direction}");
        let first = format!("{direction}_0");
        self.ports
            .keys()
            .filter_map(|path| {
                let (client, port) = path.split_once(':')?;
                let suffix = client.strip_prefix(&prefix)?;
                (port == first && (suffix.is_empty() || suffix.starts_with('-')))
                    .then(|| client.to_owned())
            })
            .collect()
    }

    fn connections(&self, name: &str) -> Option<&[String]> {
        self.ports.get(name).map(Vec::as_slice)
    }
}

#[derive(Deserialize, Serialize)]
enum JackRequest {
    /// All ports, and the peers of those that these processes own.
    Snapshot(Vec<u32>),
    Restore(Vec<JackConnection>),
    ConnectStereo([String; 2], String),
}

#[derive(Deserialize, Serialize)]
struct JackConnection {
    source: String,
    sink: String,
    connect: bool,
}

impl JackConnection {
    fn new(port: &str, peer: &str, capture: bool, connect: bool) -> Self {
        let (source, sink) = if capture { (peer, port) } else { (port, peer) };
        Self {
            source: source.into(),
            sink: sink.into(),
            connect,
        }
    }
}

fn jack_control(request: &JackRequest) -> Result<Option<JackGraph>, String> {
    let exe = JACK_CONTROL_EXE
        .get()
        .ok_or("JACK control is unavailable")?;
    let request = serde_json::to_string(request).map_err(|error| error.to_string())?;
    let mut child = Command::new(exe)
        .args([JACK_CONTROL_ARG, &request])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| error.to_string())?;
    let mut stdout = child.stdout.take().expect("piped stdout");
    let reader = std::thread::Builder::new()
        .name("rusty-jack-control".into())
        .spawn(move || {
            let mut data = Vec::new();
            stdout.read_to_end(&mut data).map(|_| data)
        });
    let deadline = Instant::now() + Duration::from_secs(1);
    let outcome = loop {
        if reader.is_err() || Instant::now() >= deadline {
            break Err("JACK control query did not finish".into());
        }
        match child.try_wait() {
            Ok(Some(status)) if status.success() => break Ok(()),
            Ok(Some(_)) => break Err("JACK control query failed".into()),
            Ok(None) => std::thread::sleep(Duration::from_millis(5)),
            Err(error) => break Err(error.to_string()),
        }
    };
    if outcome.is_err() {
        let _ = child.kill();
        let _ = child.wait();
    }
    outcome?;
    let data = reader
        .map_err(|error| error.to_string())?
        .join()
        .map_err(|_| "JACK control reader failed")?
        .map_err(|error| error.to_string())?;
    serde_json::from_slice::<Result<Option<JackGraph>, String>>(&data)
        .map_err(|error| error.to_string())?
}

/// Executes one private control request before the application initializes.
pub fn run_jack_control(request: &str) -> Result<(), String> {
    let request = serde_json::from_str(request).map_err(|error| error.to_string())?;
    let response = query_jack(request);
    serde_json::to_writer(std::io::stdout().lock(), &response).map_err(|error| error.to_string())
}

// PipeWire JACK commonly exports named playback_FL/FR ports instead of
// the numbered system ports CPAL connects. Do not guess among devices.
fn stereo_destination(ports: &[String]) -> Option<String> {
    let [a, b] = ports else { return None };
    let (left, right) = if a.ends_with(":playback_FL") {
        (a, b)
    } else {
        (b, a)
    };
    let client = left.strip_suffix(":playback_FL")?;
    (!client.is_empty() && right.strip_suffix(":playback_FR")? == client).then(|| client.to_owned())
}

fn physical_stereo(client: &jack::Client) -> Option<String> {
    stereo_destination(&client.ports(
        None,
        Some(jack::jack_sys::FLOAT_MONO_AUDIO),
        jack::PortFlags::IS_PHYSICAL | jack::PortFlags::IS_INPUT,
    ))
}

fn query_jack(request: JackRequest) -> Result<Option<JackGraph>, String> {
    let (client, _) = jack::Client::new("rusty_control", jack::ClientOptions::NO_START_SERVER)
        .map_err(|error| format!("The JACK server is unavailable: {error}"))?;
    match request {
        JackRequest::Snapshot(owners) => {
            let own: Vec<String> = owners
                .iter()
                .map(|pid| format!("cpal_client_{pid}_"))
                .collect();
            let ports = client
                .ports(None, None, jack::PortFlags::empty())
                .into_iter()
                .map(|name| {
                    let peers = if own.iter().any(|prefix| name.starts_with(prefix)) {
                        jack_connections(&client, &name)
                    } else {
                        Vec::new()
                    };
                    (name, peers)
                })
                .collect();
            Ok(Some(JackGraph {
                sample_rate: client.sample_rate(),
                stereo_destination: physical_stereo(&client),
                ports,
            }))
        }
        JackRequest::ConnectStereo([left, right], destination) => {
            if physical_stereo(&client).as_ref() != Some(&destination)
                || [&left, &right].iter().any(|port| {
                    port.contains('\0')
                        || client.port_by_name(port).is_none()
                        || !jack_connections(&client, port).is_empty()
                })
            {
                return Err("JACK ports changed. Check the patch and retry.".into());
            }
            let fl = format!("{destination}:playback_FL");
            let fr = format!("{destination}:playback_FR");
            client
                .connect_ports_by_name(&left, &fl)
                .map_err(|e| format!("Connect JACK left: {e}"))?;
            if let Err(e) = client.connect_ports_by_name(&right, &fr) {
                let _ = client.disconnect_ports_by_name(&left, &fl);
                return Err(format!("Connect JACK right: {e}. Check both ports."));
            }
            Ok(None)
        }
        JackRequest::Restore(changes) => {
            for JackConnection {
                source,
                sink,
                connect,
            } in changes
            {
                if source.contains('\0') || sink.contains('\0') {
                    return Err("Invalid JACK port name".into());
                }
                let result = if connect {
                    client.connect_ports_by_name(&source, &sink)
                } else {
                    client.disconnect_ports_by_name(&source, &sink)
                };
                result.map_err(|error| format!("Restore JACK route {source} → {sink}: {error}"))?;
            }
            Ok(None)
        }
    }
}

fn jack_connections(client: &jack::Client, name: &str) -> Vec<String> {
    let mut names = Vec::new();
    let Some(port) = client.port_by_name(name) else {
        return names;
    };
    // SAFETY: the client and port belong to the same live server. JACK
    // returns an owned null-terminated list, freed once with jack_free.
    // The short-lived control process does not activate this client.
    unsafe {
        use jack::jack_sys::{jack_free, jack_port_get_all_connections};
        let list = jack_port_get_all_connections(client.raw(), port.raw());
        if !list.is_null() {
            let mut next = list;
            while !(*next).is_null() {
                names.push(CStr::from_ptr(*next).to_string_lossy().into_owned());
                next = next.add(1);
            }
            jack_free(list.cast());
        }
    }
    names
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_single_matching_physical_pair_is_offered() {
        let l = "A:playback_FL".to_owned();
        let r = "A:playback_FR".to_owned();
        assert_eq!(
            stereo_destination(&[r.clone(), l.clone()]).as_deref(),
            Some("A")
        );
        assert_eq!(
            stereo_destination(&[l.clone(), "B:playback_FR".into()]),
            None
        );
        assert_eq!(
            stereo_destination(&[l.clone(), r.clone(), "B:playback_FL".into()]),
            None
        );
        assert_eq!(stereo_destination(&[l.clone(), l]), None);
        assert_eq!(stereo_destination(&[r]), None);
    }

    #[test]
    fn h02_retry_requires_a_unique_new_complete_output_for_this_process() {
        let client = format!("cpal_client_{}_out", std::process::id());
        let mut graph = JackGraph {
            sample_rate: 48000,
            ports: BTreeMap::new(),
            stereo_destination: Some("sink".into()),
        };
        graph.ports.insert(format!("{client}:out_0"), vec![]);
        let own = std::process::id();
        let before = graph.stream_clients(own, false);
        let retry = |graph: &JackGraph| JackRoute::from_snapshot(graph, &before, own, false, 2);
        assert!(retry(&graph).is_none());
        graph.ports.insert(format!("{client}-01:out_0"), vec![]);
        assert!(retry(&graph).is_none());
        graph.ports.insert(format!("{client}-01:out_1"), vec![]);
        assert_eq!(retry(&graph).unwrap().unpatched_channels(), 2);
        graph.ports.insert(format!("{client}-02:out_0"), vec![]);
        assert!(retry(&graph).is_none());
    }

    #[test]
    fn h02_sole_same_process_candidate_fails_closed_until_stereo_complete() {
        let client = format!("cpal_client_{}_out-01", std::process::id());
        let mut graph = JackGraph {
            sample_rate: 48000,
            ports: BTreeMap::new(),
            stereo_destination: Some("sink".into()),
        };
        graph.ports.insert(format!("{client}:out_0"), Vec::new());
        let before = BTreeSet::new();

        let own = std::process::id();
        assert!(JackRoute::from_snapshot(&graph, &before, own, false, 2).is_none());
        graph.ports.insert(format!("{client}:out_1"), Vec::new());
        assert!(JackRoute::from_snapshot(&graph, &before, own, false, 2).is_some());
    }

    #[test]
    fn h02_stream_client_inventory_excludes_foreign_processes() {
        let pid = std::process::id();
        let foreign_pid = if pid > 1 { pid - 1 } else { pid + 1 };
        let own = format!("cpal_client_{pid}_out");
        let own_second = format!("{own}-01");
        let foreign = format!("cpal_client_{foreign_pid}_out");
        let mut graph = JackGraph {
            sample_rate: 48000,
            ports: BTreeMap::new(),
            stereo_destination: Some("sink".into()),
        };
        for client in [&own, &own_second, &foreign] {
            graph.ports.insert(format!("{client}:out_0"), Vec::new());
        }

        assert_eq!(
            graph.stream_clients(pid, false),
            BTreeSet::from([own, own_second]),
        );
        // The engine process owns the streams it opened for the app.
        assert_eq!(
            graph.stream_clients(foreign_pid, false),
            BTreeSet::from([foreign]),
        );
    }

    #[test]
    fn saved_route_peer_mappings_compare_by_channel_order_not_old_port_names() {
        let one = JackRoute::from_channel_peers(&[
            vec!["system:capture_1".into()],
            vec!["system:capture_2".into()],
        ]);
        let same = JackRoute::from_channel_peers(&[
            vec!["system:capture_1".into()],
            vec!["system:capture_2".into()],
        ]);
        let swapped = JackRoute::from_channel_peers(&[
            vec!["system:capture_2".into()],
            vec!["system:capture_1".into()],
        ]);
        assert!(one.same_peer_mapping(&same));
        assert!(!one.same_peer_mapping(&swapped));
        assert_eq!(one.peer_channels()[0], ["system:capture_1"]);
    }

    #[test]
    fn peer_clients_are_named_once_without_their_ports() {
        let clients = |peers: &[&[&str]]| {
            let peers: Vec<Vec<String>> = peers
                .iter()
                .map(|channel| channel.iter().map(|peer| (*peer).to_owned()).collect())
                .collect();
            JackRoute::from_channel_peers(&peers).peer_clients()
        };
        assert_eq!(clients(&[&["X:send_FL"], &["X:send_FR"]]), ["X"]);
        assert_eq!(
            clients(&[&["X:send_FL", "Y Z:in_1"], &["X:send_FR", "Y Z:in_2"]]),
            ["X", "Y Z"]
        );
        assert!(clients(&[&[], &[]]).is_empty());
    }

    #[test]
    fn a_broken_link_is_blamed_on_the_port_that_is_gone() {
        let names = |names: &[&str]| -> Vec<String> {
            names.iter().map(|name| (*name).to_owned()).collect()
        };
        let both = [names(&["A:l", "B:l"]), names(&["A:r", "B:r"])];
        let graph = |links: &[Vec<String>], there: &[&str]| {
            let own = links.iter().enumerate();
            let mut ports: BTreeMap<_, _> = own
                .map(|(index, links)| (format!("saved:in_{index}"), links.clone()))
                .collect();
            ports.extend(there.iter().map(|port| ((*port).to_owned(), vec![])));
            JackGraph {
                sample_rate: 48_000,
                ports,
                stereo_destination: None,
            }
        };
        let route = JackRoute::from_channel_peers(&both);
        let everything = ["A:l", "A:r", "B:l", "B:r"];
        assert_eq!(route.broken(&graph(&both, &everything)), None);
        let only_a = [names(&["A:l"]), names(&["A:r"])];
        assert_eq!(
            route.broken(&graph(&only_a, &["A:l", "A:r"])),
            Some((OutputLoss::LinkLost, names(&["B"])))
        );
        assert_eq!(
            route.broken(&graph(&only_a, &everything)),
            Some((OutputLoss::LinkCut, names(&["B"])))
        );
        // Fewer links are no new ones. Another port is.
        assert!(!route.take_over(&graph(&only_a, &everything)));
        assert_eq!(route.peer_clients(), ["A", "B"]);
        let moved = graph(&[names(&["C:l"]), names(&["C:r"])], &everything);
        assert!(route.take_over(&moved));
        assert_eq!(route.peer_clients(), ["C"]);
        assert_eq!(route.broken(&moved), None);
    }

    #[test]
    fn a_new_stream_also_gets_the_added_links_whose_ports_are_there() {
        let names = |names: &[&str]| -> Vec<String> {
            names.iter().map(|name| (*name).to_owned()).collect()
        };
        let route = JackRoute::from_channel_peers(&[names(&["A:l"]), names(&["A:r"])]);
        let mut graph = JackGraph {
            sample_rate: 48_000,
            ports: BTreeMap::from([
                ("saved:in_0".into(), names(&["A:l", "Rec:l"])),
                ("saved:in_1".into(), names(&["A:r"])),
                ("A:l".into(), vec![]),
                ("A:r".into(), vec![]),
                ("Rec:l".into(), vec![]),
            ]),
            stereo_destination: None,
        };
        assert_eq!(route.broken(&graph), None);
        assert_eq!(route.peer_clients(), ["A"], "playback depends on A alone");
        for port in ["saved:in_0", "saved:in_1"] {
            graph.ports.insert(port.into(), vec![]);
        }
        let both = [names(&["A:l", "Rec:l"]), names(&["A:r"])];
        assert_eq!(route.to_restore(&graph), both);
        graph.ports.remove("Rec:l");
        assert_eq!(route.to_restore(&graph), [names(&["A:l"]), names(&["A:r"])]);
    }

    #[test]
    fn manual_stereo_links_are_learned_and_loss_is_distinct_from_waiting() {
        let route = JackRoute::from(vec![("out_0".into(), vec![]), ("out_1".into(), vec![])]);
        let mut graph = JackGraph {
            sample_rate: 48000,
            ports: route.0.lock().unwrap().iter().cloned().collect(),
            stereo_destination: None,
        };
        assert!(route.connected(&graph));
        assert_eq!(route.unpatched_channels(), 2);
        graph.ports.get_mut("out_0").unwrap().push("L".into());
        assert!(route.connected(&graph));
        assert_eq!(route.unpatched_channels(), 1);
        assert!(route.connect_stereo("A").is_err());
        graph.ports.get_mut("out_1").unwrap().push("R".into());
        assert!(route.connected(&graph));
        assert_eq!(route.unpatched_channels(), 0);
        graph.ports.get_mut("out_0").unwrap().clear();
        assert!(!route.connected(&graph));
    }

    #[test]
    fn a_named_alsa_pcm_survives_card_renumbering_without_inheriting_the_old_slot() {
        let key = stable_alsa_pcm_id("hw:CARD=2,DEV=0", |i| (i == 2).then(|| "A6".into()));
        assert_eq!(key.as_deref(), Some("hw:CARD=A6,DEV=0"));
        assert_eq!(
            stable_alsa_pcm_id("hw:7,0", |i| (i == 7).then(|| "A6".into())),
            key
        );
        assert_ne!(stable_alsa_pcm_id("hw:2,0", |_| Some("Webcam".into())), key);
        assert_eq!(stable_alsa_pcm_id("hw:2,0", |_| None), None);
    }

    #[test]
    fn output_ranking_prefers_default_then_analog_then_other_routes() {
        let choice = |id: &str, label: &str| DeviceChoice {
            id: DeviceId::new(HostId::Alsa, id),
            label: label.into(),
        };
        let mut choices = vec![
            choice("null", "Null Output"),
            choice("hdmi:CARD=PCH,DEV=3", "HDA Intel HDMI"),
            choice("hw:CARD=PCH,DEV=0", "HDA Intel PCH Analog"),
            choice("default", "Default ALSA Output"),
            choice("hw:CARD=A6,DEV=0", "AIR 192 6 USB Audio"),
        ];
        sort_output_choices(HostId::Alsa, &mut choices);
        assert_eq!(
            choices
                .iter()
                .map(|choice| choice.id.id())
                .collect::<Vec<_>>(),
            vec![
                "default",
                "hw:CARD=A6,DEV=0",
                "hw:CARD=PCH,DEV=0",
                "hdmi:CARD=PCH,DEV=3",
                "null",
            ]
        );
    }

    #[test]
    fn backend_default_ids_are_ranked_without_reordering_explicit_choices() {
        assert_eq!(
            output_priority(
                HostId::Jack,
                Some(&DeviceId::new(HostId::Jack, "output")),
                "JACK Output"
            )
            .0,
            0
        );
        assert_eq!(
            output_priority(
                HostId::PulseAudio,
                Some(&DeviceId::new(HostId::PulseAudio, "default")),
                "PulseAudio Default",
            )
            .0,
            0
        );
        let explicit = DeviceId::new(HostId::Alsa, "hw:CARD=A6,DEV=0");
        assert_eq!(
            output_priority(HostId::Alsa, Some(&explicit), "AIR 192 6").0,
            1
        );
    }

    #[test]
    fn virtual_monitor_is_not_promoted_by_a_hardware_name() {
        let id = DeviceId::new(HostId::Alsa, "monitor:A6");
        assert_eq!(
            output_priority(
                HostId::Alsa,
                Some(&id),
                "Monitor of AIR 192 6 Analog Stereo"
            )
            .0,
            4
        );
    }
}
