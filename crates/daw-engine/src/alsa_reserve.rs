// SPDX-License-Identifier: GPL-3.0-or-later
//! Whether Rusty may open a sound card itself, and the claim it holds meanwhile.
//!
//! Rusty never takes a sound card away from another program (D044). A card is
//! left alone while a sound server uses it, also while it is idle, while
//! another program has one of its sides open or holds its claim, and while a
//! sound server does not say. A name that does not say which card it opens may
//! open any of them. The claim is the session bus name
//! `org.freedesktop.ReserveDevice1.Audio<card>`: Rusty takes a free one and
//! never asks anybody for one.
//!
//! Control thread only. These calls block.

use cpal::{DeviceId, HostId};
use std::collections::BTreeMap;
use std::io::ErrorKind;
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, Weak, mpsc};
use std::time::{Duration, Instant};
use zbus::{Connection, block_on, connection::Builder};

const INTERFACE: &str = "org.freedesktop.ReserveDevice1";
/// Told to programs that ask for a card Rusty holds.
const PRIORITY: i32 = 10;
/// The only `RequestName` flag used. Rusty takes a claim that is free and
/// nothing else: it never asks a holder to let go, queues or replaces.
const DO_NOT_QUEUE: u32 = 0x4;
const PRIMARY_OWNER: u32 = 1;
const ALREADY_OWNER: u32 = 4;
const CALL_TIMEOUT: Duration = Duration::from_secs(2);
/// A sound server that takes longer to list its cards has not answered.
const SERVER_TIMEOUT: Duration = Duration::from_secs(1);
/// How long a stream or a claim of Rusty's own gets to finish closing.
const OWN_CLOSE_TIMEOUT: Duration = Duration::from_secs(1);

/// The programs that hold cards for all others.
const SOUND_SERVERS: [&str; 3] = ["pulseaudio", "pipewire", "wireplumber"];

/// Answers other programs while a card is ours.
struct Held;

#[zbus::interface(name = "org.freedesktop.ReserveDevice1")]
impl Held {
    /// The card stays with the open stream.
    fn request_release(&self, _priority: i32) -> bool {
        false
    }

    #[zbus(property)]
    fn priority(&self) -> i32 {
        PRIORITY
    }

    #[zbus(property)]
    fn application_name(&self) -> &str {
        "Rusty"
    }
}

/// Holds one card for direct access, or every card for a name that may open
/// any of them. Dropping the last handle returns them.
#[derive(Debug)]
pub struct CardReservation {
    // Closing the connection releases the bus name.
    _bus: Option<Connection>,
    _cards: Vec<Arc<CardReservation>>,
}

/// Why Rusty leaves a card alone, in the words for the musician.
#[derive(Clone, Debug)]
pub struct Refusal(String);

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// Who a card is left to.
#[derive(Debug, PartialEq, Eq)]
enum Holder {
    /// A sound server, which shares the card among all programs.
    Server(String),
    Program {
        name: Option<String>,
        /// There is a sound server to go on with.
        server: bool,
    },
    /// A sound server is there and did not say.
    Unknown,
}

impl Holder {
    fn program(name: Option<String>, server: bool) -> Self {
        match name {
            Some(name) if SOUND_SERVERS.contains(&name.as_str()) => Self::Server(name),
            name => Self::Program { name, server },
        }
    }

    fn name(&self) -> Option<&str> {
        match self {
            Self::Server(name) => Some(name),
            Self::Program { name, .. } => name.as_deref(),
            Self::Unknown => None,
        }
    }

    fn refusal(&self, card: &str) -> Refusal {
        Refusal(match self {
            Self::Server(name) => format!(
                "{card} is used by {name}, for all programs. rusty left it alone. \
                 choose pulseaudio in OUTPUT."
            ),
            Self::Program { name, server } => {
                let name = name.as_deref().unwrap_or("another program");
                let way = if *server {
                    " choose pulseaudio in OUTPUT."
                } else {
                    ""
                };
                format!("{card} is used by {name}. rusty left it alone.{way}")
            }
            Self::Unknown => format!(
                "rusty cannot tell whether {card} is in use, so it left it alone. \
                 choose pulseaudio in OUTPUT."
            ),
        })
    }
}

/// The kernel card name in a hardware PCM address such as `hw:CARD=A6,DEV=0`.
fn card_name(id: &DeviceId) -> Option<&str> {
    if id.host() != HostId::Alsa {
        return None;
    }
    let (_, address) = id.id().split_once(':')?;
    let card = address.split(',').next()?.strip_prefix("CARD=")?;
    (!card.is_empty()).then_some(card)
}

fn card_index(name: &str) -> Option<u32> {
    if let Ok(index) = name.parse() {
        return Some(index);
    }
    let link = std::fs::read_link(format!("/proc/asound/{name}")).ok()?;
    link.to_str()?.strip_prefix("card")?.parse().ok()
}

/// The `status` texts of the card's PCMs, playback and capture.
fn pcm_statuses(index: u32) -> impl Iterator<Item = String> {
    std::fs::read_dir(format!("/proc/asound/card{index}"))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|pcm| pcm.file_name().to_string_lossy().starts_with("pcm"))
        .filter_map(|pcm| std::fs::read_dir(pcm.path()).ok())
        .flatten()
        .flatten()
        .filter_map(|sub| std::fs::read_to_string(sub.path().join("status")).ok())
}

/// The thread that has a PCM open, from the PCM's `status` text.
fn owner_thread(status: &str) -> Option<u32> {
    field(status, "owner_pid")?
        .parse()
        .ok()
        .filter(|id| *id != 0)
}

/// The value of a `name : value` line.
fn field<'a>(text: &'a str, name: &str) -> Option<&'a str> {
    text.lines()
        .filter_map(|line| line.split_once(':'))
        .find_map(|(key, value)| (key.trim() == name).then(|| value.trim()))
}

/// The process a thread belongs to.
fn process_of(thread: u32) -> Option<u32> {
    let status = std::fs::read_to_string(format!("/proc/{thread}/status")).ok()?;
    field(&status, "Tgid")?.parse().ok()
}

fn program_name(process: u32) -> Option<String> {
    let name = std::fs::read_to_string(format!("/proc/{process}/comm")).ok()?;
    let name = name.trim();
    (!name.is_empty()).then(|| name.to_owned())
}

/// The process was started by this one. The engine process is the app's child.
fn is_child(process: u32) -> bool {
    std::fs::read_to_string(format!("/proc/{process}/status")).is_ok_and(|status| {
        field(&status, "PPid").and_then(|id| id.parse().ok()) == Some(std::process::id())
    })
}

/// This process, the app that started it or the engine process it started.
fn is_rusty(process: u32) -> bool {
    process == std::process::id()
        || process == std::os::unix::process::parent_id()
        || is_child(process)
}

/// The processes that have a side of the card open. `None` stands for one that
/// cannot be told.
fn open_by(index: u32) -> impl Iterator<Item = Option<u32>> {
    pcm_statuses(index)
        .filter(|status| status.trim() != "closed")
        .map(|status| owner_thread(&status).and_then(process_of))
}

/// A stream Rusty is closing may need a moment.
fn wait_until_own_closed(index: u32) {
    let deadline = Instant::now() + OWN_CLOSE_TIMEOUT;
    while open_by(index)
        .flatten()
        .any(|process| !is_child(process) && is_rusty(process))
        && Instant::now() < deadline
    {
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// A card's name from `/proc/asound/cards`.
fn listed_name(cards: &str, index: u32) -> Option<&str> {
    cards.lines().find_map(|line| {
        let (number, card) = line.trim_start().split_once(" [")?;
        if number.parse() != Ok(index) {
            return None;
        }
        let (_, name) = card.split_once("]: ")?.1.split_once(" - ")?;
        Some(name.trim())
    })
}

/// The name of the card behind a hardware PCM, such as `AIR 192 6`.
pub fn card_label(id: &DeviceId) -> Option<String> {
    listed_label(card_name(id).and_then(card_index)?)
}

fn listed_label(index: u32) -> Option<String> {
    let cards = std::fs::read_to_string("/proc/asound/cards").ok()?;
    listed_name(&cards, index).map(str::to_owned)
}

fn card_title(index: u32) -> String {
    listed_label(index).unwrap_or_else(|| format!("sound card {index}"))
}

/// The capture channel count a USB card declares, read without opening it, so
/// a card the sound server holds still lists all of its inputs.
pub fn declared_capture_channels(id: &DeviceId) -> Option<usize> {
    let index = card_name(id).and_then(card_index)?;
    let stream = std::fs::read_to_string(format!("/proc/asound/card{index}/stream0")).ok()?;
    capture_channels(&stream)
}

fn capture_channels(stream: &str) -> Option<usize> {
    let (_, capture) = stream.split_once("\nCapture:")?;
    capture
        .lines()
        .take_while(|line| !line.starts_with("Playback:"))
        .filter_map(|line| line.trim().strip_prefix("Channels:"))
        .filter_map(|count| count.trim().parse().ok())
        .max()
}

/// What the sound server says about one card.
enum Server {
    Absent,
    Silent,
    /// It answered. The name is set when it uses the card.
    Answers(Option<&'static str>),
}

/// `None`: the server did not answer.
fn list_card(socket: UnixStream, index: u32) -> Option<Option<&'static str>> {
    socket.set_read_timeout(Some(SERVER_TIMEOUT)).ok()?;
    socket.set_write_timeout(Some(SERVER_TIMEOUT)).ok()?;
    let cookie = pulseaudio::cookie_path_from_env().and_then(|path| std::fs::read(path).ok());
    let client = pulseaudio::Client::new_unix(c"Rusty card check", socket, cookie).ok()?;
    let card = format!("{index}\0");
    let listed = |props: &pulseaudio::protocol::Props| {
        props.get_bytes(c"alsa.card") == Some(card.as_bytes())
    };
    let sinks = block_on(client.list_sinks()).ok()?;
    let sources = block_on(client.list_sources()).ok()?;
    if !sinks.iter().any(|sink| listed(&sink.props))
        && !sources.iter().any(|source| listed(&source.props))
    {
        return Some(None);
    }
    let name = block_on(client.server_info()).ok()?.server_name;
    let pipewire = name.is_some_and(|name| name.to_string_lossy().contains("PipeWire"));
    Some(Some(if pipewire { "pipewire" } else { "pulseaudio" }))
}

/// Ask the sound server behind `socket` whether it uses the card. A server
/// that hangs is left behind on its own thread.
fn ask_server(socket: Option<&Path>, index: u32) -> Server {
    let Some(path) = socket.map(Path::to_owned) else {
        return Server::Absent;
    };
    let (connected, connection) = mpsc::channel();
    let (answered, answer) = mpsc::channel();
    let spawned = std::thread::Builder::new()
        .name("rusty-card-check".into())
        .spawn(move || {
            let server = match UnixStream::connect(path) {
                Ok(socket) => {
                    if let Ok(copy) = socket.try_clone() {
                        let _ = connected.send(copy);
                    }
                    list_card(socket, index).map_or(Server::Silent, Server::Answers)
                }
                // Nobody listens there.
                Err(error)
                    if matches!(
                        error.kind(),
                        ErrorKind::NotFound | ErrorKind::ConnectionRefused
                    ) =>
                {
                    Server::Absent
                }
                Err(_) => Server::Silent,
            };
            let _ = answered.send(server);
        });
    if spawned.is_err() {
        return Server::Silent;
    }
    let server = answer
        .recv_timeout(SERVER_TIMEOUT)
        .unwrap_or(Server::Silent);
    // Ends the client's own thread too.
    if let Ok(connection) = connection.try_recv() {
        let _ = connection.shutdown(Shutdown::Both);
    }
    server
}

fn server_socket() -> Option<PathBuf> {
    pulseaudio::socket_path_from_env()
}

fn session_bus() -> zbus::Result<Connection> {
    block_on(Builder::session().method_timeout(CALL_TIMEOUT).build())
}

fn bus_call<B, R>(bus: &Connection, method: &str, body: &B) -> zbus::Result<R>
where
    B: serde::Serialize + zbus::zvariant::DynamicType,
    R: for<'d> zbus::zvariant::DynamicDeserialize<'d>,
{
    block_on(bus.call_method(
        Some("org.freedesktop.DBus"),
        "/org/freedesktop/DBus",
        Some("org.freedesktop.DBus"),
        method,
        body,
    ))?
    .body()
    .deserialize()
}

/// The connection that has the claim on a card, and its process.
fn claimant(bus: &Connection, index: u32) -> zbus::Result<Option<(String, u32)>> {
    let name = format!("{INTERFACE}.Audio{index}");
    if !bus_call::<_, bool>(bus, "NameHasOwner", &name)? {
        return Ok(None);
    }
    let owner: String = bus_call(bus, "GetNameOwner", &name)?;
    let process = bus_call(bus, "GetConnectionUnixProcessID", &owner)?;
    Ok(Some((owner, process)))
}

/// One card of this process, and the bus name of its last claim.
struct Claim {
    reservation: Weak<CardReservation>,
    connection: String,
}

fn claims() -> MutexGuard<'static, BTreeMap<u32, Claim>> {
    static CLAIMS: LazyLock<Mutex<BTreeMap<u32, Claim>>> = LazyLock::new(Mutex::default);
    CLAIMS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Look at a card without touching it: who uses it, if not Rusty.
/// `ours` is the bus name of a claim this process made before.
fn look(
    index: u32,
    socket: Option<&Path>,
    bus: Option<&Connection>,
    ours: Option<&str>,
) -> Result<bool, Holder> {
    let server = ask_server(socket, index);
    if let Server::Answers(Some(name)) = server {
        return Err(Holder::Server(name.into()));
    }
    let there = !matches!(server, Server::Absent);
    if let Some(process) = open_by(index).find(|process| !process.is_some_and(is_rusty)) {
        return Err(Holder::program(process.and_then(program_name), there));
    }
    if matches!(server, Server::Silent) {
        return Err(Holder::Unknown);
    }
    let Some(bus) = bus else { return Ok(there) };
    match claimant(bus, index) {
        Ok(None) => Ok(there),
        // Another connection of this process counts only as the claim it
        // made before.
        Ok(Some((connection, process)))
            if ours == Some(connection.as_str())
                || (process != std::process::id() && is_rusty(process)) =>
        {
            Ok(there)
        }
        Ok(Some((_, process))) => Err(Holder::program(program_name(process), there)),
        Err(_) => Err(Holder::Unknown),
    }
}

/// Take the free claim on a card. `Ok(false)`: the engine process that this
/// one started has it already.
fn take_name(
    bus: &Connection,
    index: u32,
    ours: Option<&str>,
    server: bool,
) -> Result<bool, Holder> {
    let name = format!("{INTERFACE}.Audio{index}");
    let path = format!("/org/freedesktop/ReserveDevice1/Audio{index}");
    block_on(bus.object_server().at(path.as_str(), Held)).map_err(|_| Holder::Unknown)?;
    let deadline = Instant::now() + OWN_CLOSE_TIMEOUT;
    loop {
        let result: u32 = bus_call(bus, "RequestName", &(name.as_str(), DO_NOT_QUEUE))
            .map_err(|_| Holder::Unknown)?;
        if matches!(result, PRIMARY_OWNER | ALREADY_OWNER) {
            return Ok(true);
        }
        let Some((connection, process)) = claimant(bus, index).map_err(|_| Holder::Unknown)? else {
            continue;
        };
        if process != std::process::id() && is_child(process) {
            return Ok(false);
        }
        // Only a claim of Rusty's own that is about to go is worth a wait.
        let closing =
            ours == Some(connection.as_str()) || process == std::os::unix::process::parent_id();
        if !closing || Instant::now() >= deadline {
            return Err(Holder::program(program_name(process), server));
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Names whose ALSA plugin only ever talks to a sound server, or to nothing.
const SERVER_ROUTES: [&str; 4] = ["pulse", "pipewire", "jack", "null"];

/// The numbers of the sound cards the system has.
fn listed_cards() -> impl Iterator<Item = u32> {
    std::fs::read_dir("/proc/asound")
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            entry
                .file_name()
                .to_str()?
                .strip_prefix("card")?
                .parse()
                .ok()
        })
}

/// Whether `default` can take a card from a sound server. It goes to the
/// server while that answers. Without one it opens a card, where it mixes with
/// other programs; a server that cannot be reached still shows by the card it
/// holds or claims.
fn default_takes_no_card(socket: Option<&Path>) -> bool {
    match ask_server(socket, u32::MAX) {
        Server::Answers(_) => true,
        Server::Silent => false,
        Server::Absent => {
            let bus = session_bus().ok();
            !listed_cards().any(|index| {
                open_by(index)
                    .flatten()
                    .filter_map(program_name)
                    .any(|name| SOUND_SERVERS.contains(&name.as_str()))
                    || bus.as_ref().is_some_and(|bus| {
                        !matches!(claimant(bus, index), Ok(claim)
                            if claim.as_ref().is_none_or(|(_, process)| is_rusty(*process)))
                    })
            })
        }
    }
}

/// Claim one card under the rule.
fn reserve_card(
    index: u32,
    socket: Option<&Path>,
) -> Result<Option<Arc<CardReservation>>, Refusal> {
    // Playback and capture on one card share a single claim.
    let mut held = claims();
    if let Some(existing) = held
        .get(&index)
        .and_then(|claim| claim.reservation.upgrade())
    {
        return Ok(Some(existing));
    }
    let ours = held.get(&index).map(|claim| claim.connection.clone());
    let refuse = |holder: Holder| holder.refusal(&card_title(index));
    // A host without a session bus has no claims.
    let bus = session_bus().ok();
    let server = look(index, socket, bus.as_ref(), ours.as_deref()).map_err(refuse)?;
    let Some(bus) = bus else { return Ok(None) };
    if !take_name(&bus, index, ours.as_deref(), server).map_err(refuse)? {
        return Ok(None);
    }
    let connection = bus
        .unique_name()
        .map(ToString::to_string)
        .unwrap_or_default();
    // A server or a program may have come in between. Returning drops the claim.
    look(index, socket, Some(&bus), Some(&connection)).map_err(refuse)?;
    wait_until_own_closed(index);
    let reservation = Arc::new(CardReservation {
        _bus: Some(bus),
        _cards: Vec::new(),
    });
    held.insert(
        index,
        Claim {
            reservation: Arc::downgrade(&reservation),
            connection,
        },
    );
    Ok(Some(reservation))
}

/// Whether the ALSA device may be opened, for output, input or a listing. A
/// direct card address gets the claim on its card, which the caller holds as
/// long as it has the card open. A server route needs none. Any other name may
/// open any card, so every card has to pass.
pub fn reserve(id: &DeviceId) -> Result<Option<Arc<CardReservation>>, Refusal> {
    Cards::default().reserve(id)
}

/// Who uses the card behind an ALSA device, if that is not Rusty and can be
/// named. Claims and opens nothing.
pub fn user(id: &DeviceId) -> Option<String> {
    let index = card_name(id).and_then(card_index)?;
    let ours = claims().get(&index).map(|claim| claim.connection.clone());
    let bus = session_bus().ok();
    let socket = server_socket();
    let holder = look(index, socket.as_deref(), bus.as_ref(), ours.as_deref()).err()?;
    holder.name().map(str::to_owned)
}

/// The words for a card that the rule let through and that was busy all the
/// same when it was opened.
pub(crate) fn busy(id: Option<&DeviceId>, name: &str) -> Refusal {
    let index = id.and_then(card_name).and_then(card_index);
    let socket = server_socket();
    let holder = index
        .and_then(|index| look(index, socket.as_deref(), None, None).err())
        .unwrap_or(Holder::Program {
            name: None,
            server: index.is_some() && socket.is_some(),
        });
    holder.refusal(&index.map_or_else(|| name.to_owned(), card_title))
}

/// One pass over many devices asks about each card once, and keeps its claim
/// until the pass ends.
#[derive(Default)]
pub struct Cards(BTreeMap<u32, Result<Option<Arc<CardReservation>>, Refusal>>);

impl Cards {
    pub fn reserve(&mut self, id: &DeviceId) -> Result<Option<Arc<CardReservation>>, Refusal> {
        self.reserve_at(id, server_socket().as_deref())
    }

    fn reserve_at(
        &mut self,
        id: &DeviceId,
        socket: Option<&Path>,
    ) -> Result<Option<Arc<CardReservation>>, Refusal> {
        if id.host() != HostId::Alsa {
            return Ok(None);
        }
        if let Some(card) = card_name(id) {
            // A card that is not there cannot be opened either.
            return match card_index(card) {
                Some(index) => self.card(index, socket),
                None => Ok(None),
            };
        }
        let name = id.id();
        if SERVER_ROUTES.contains(&name) || (name == "default" && default_takes_no_card(socket)) {
            return Ok(None);
        }
        let mut cards = Vec::new();
        for index in listed_cards() {
            let Ok(card) = self.card(index, socket) else {
                let way = if matches!(ask_server(socket, u32::MAX), Server::Absent) {
                    ""
                } else {
                    " choose pulseaudio in OUTPUT."
                };
                return Err(Refusal(format!(
                    "rusty cannot tell whether {name} reaches a card in use, \
                     so it left it alone.{way}"
                )));
            };
            cards.extend(card);
        }
        Ok((!cards.is_empty()).then(|| {
            Arc::new(CardReservation {
                _bus: None,
                _cards: cards,
            })
        }))
    }

    fn card(
        &mut self,
        index: u32,
        socket: Option<&Path>,
    ) -> Result<Option<Arc<CardReservation>>, Refusal> {
        self.0
            .entry(index)
            .or_insert_with(|| reserve_card(index, socket))
            .clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn alsa(id: &str) -> DeviceId {
        DeviceId::new(HostId::Alsa, id)
    }

    #[test]
    fn only_direct_card_addresses_are_reserved() {
        assert_eq!(card_name(&alsa("hw:CARD=A6,DEV=0")), Some("A6"));
        assert_eq!(card_name(&alsa("plughw:CARD=PCH,DEV=2")), Some("PCH"));
        assert_eq!(card_name(&alsa("sysdefault:CARD=A6")), Some("A6"));
        assert_eq!(card_name(&alsa("default")), None);
        assert_eq!(card_name(&alsa("pipewire")), None);
        assert_eq!(
            card_name(&DeviceId::new(HostId::PulseAudio, "x:CARD=A6")),
            None
        );
    }

    #[test]
    fn capture_width_comes_from_the_usb_stream_description() {
        let stream = "Interface : USB Audio\n\nPlayback:\n  Interface 1\n    Channels: 8\n\n\
                      Capture:\n  Interface 2\n    Channels: 4\n  Interface 2\n    Channels: 6\n";
        assert_eq!(capture_channels(stream), Some(6));
        assert_eq!(capture_channels("x\n\nPlayback:\n    Channels: 2\n"), None);
    }

    #[test]
    fn the_program_using_a_card_is_read_from_its_status() {
        let running = "state: RUNNING\nowner_pid   : 1145\ntrigger_time: 188226.320136000\n";
        assert_eq!(owner_thread(running), Some(1145));
        for nobody in [
            "closed\n",
            "",
            "state: RUNNING\nowner_pid   : ",
            "owner_pid",
            "owner_pid   : 0\n",
            "owner_pid   : 99999999999\n",
            "owner_pid   : -3\n",
        ] {
            assert_eq!(owner_thread(nobody), None, "{nobody:?}");
        }
        // The status names a thread. The program is the process it runs in.
        let from_a_thread = std::thread::Builder::new()
            .name("data-loop.0".into())
            // SAFETY: gettid takes no arguments and cannot fail.
            .spawn(|| process_of(unsafe { libc::gettid() } as u32))
            .unwrap()
            .join()
            .unwrap();
        assert_eq!(from_a_thread, Some(std::process::id()));
        assert!(program_name(std::process::id()).is_some());
        assert_eq!(process_of(u32::MAX), None);
    }

    #[test]
    fn a_card_is_called_by_the_name_the_system_lists() {
        let cards = " 1 [NVidia         ]: HDA-Intel - HDA NVidia\n\
                     \x20                     HDA NVidia at 0x53080000 irq 17\n\
                     \x203 [A6             ]: USB-Audio - AIR 192 6\n\
                     \x20                     M-Audio AIR 192 6 at usb-0000:00:14.0-4, high speed\n";
        assert_eq!(listed_name(cards, 3), Some("AIR 192 6"));
        assert_eq!(listed_name(cards, 1), Some("HDA NVidia"));
        assert_eq!(listed_name(cards, 2), None);
        assert_eq!(listed_name("--- no soundcards ---\n", 0), None);
    }

    #[test]
    #[ignore = "requires scripts/test-alsa-reservation.sh on a private bus"]
    fn reservation_outlives_its_creator_and_releases_on_another_thread() {
        assert_eq!(std::env::var("RUSTY_PRIVATE_BUS").as_deref(), Ok("1"));
        let reservation =
            std::thread::spawn(|| reserve(&alsa("hw:CARD=98,DEV=0")).unwrap().unwrap())
                .join()
                .unwrap();

        // Joining first leaves only the creator's runtime helper serving Held.
        let observer = session_bus().unwrap();
        let name = "org.freedesktop.ReserveDevice1.Audio98";
        let released: bool = block_on(observer.call_method(
            Some(name),
            "/org/freedesktop/ReserveDevice1/Audio98",
            Some(INTERFACE),
            "RequestRelease",
            &(PRIORITY + 1),
        ))
        .unwrap()
        .body()
        .deserialize()
        .unwrap();
        assert!(!released);
        let has_owner = || -> bool {
            block_on(observer.call_method(
                Some("org.freedesktop.DBus"),
                "/org/freedesktop/DBus",
                Some("org.freedesktop.DBus"),
                "NameHasOwner",
                &name,
            ))
            .unwrap()
            .body()
            .deserialize()
            .unwrap()
        };
        assert!(has_owner());
        drop(reservation);
        let deadline = std::time::Instant::now() + CALL_TIMEOUT;
        while has_owner() {
            assert!(std::time::Instant::now() < deadline, "reservation leaked");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// A sound server that holds a card and would give it up when asked.
    struct Server {
        bus: Connection,
        requests: Arc<AtomicUsize>,
    }

    struct Yields(Arc<AtomicUsize>);

    #[zbus::interface(name = "org.freedesktop.ReserveDevice1")]
    impl Yields {
        fn request_release(&self, _priority: i32) -> bool {
            self.0.fetch_add(1, Ordering::SeqCst);
            true
        }
    }

    fn server_holding(card: u32) -> Server {
        let bus = session_bus().unwrap();
        let requests = Arc::new(AtomicUsize::new(0));
        let path = format!("/org/freedesktop/ReserveDevice1/Audio{card}");
        block_on(bus.object_server().at(path, Yields(Arc::clone(&requests)))).unwrap();
        // As sound servers do: the name may be replaced.
        const ALLOW_REPLACEMENT: u32 = 0x1;
        block_on(bus.call_method(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            Some("org.freedesktop.DBus"),
            "RequestName",
            &(
                format!("{INTERFACE}.Audio{card}"),
                ALLOW_REPLACEMENT | DO_NOT_QUEUE,
            ),
        ))
        .unwrap();
        Server { bus, requests }
    }

    fn owner(card: u32) -> Option<String> {
        block_on(session_bus().unwrap().call_method(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            Some("org.freedesktop.DBus"),
            "GetNameOwner",
            &(format!("{INTERFACE}.Audio{card}")),
        ))
        .ok()?
        .body()
        .deserialize()
        .ok()
    }

    #[test]
    #[ignore = "requires scripts/test-alsa-reservation.sh on a private bus"]
    fn a_card_a_sound_server_holds_is_never_asked_for() {
        assert_eq!(std::env::var("RUSTY_PRIVATE_BUS").as_deref(), Ok("1"));
        let server = server_holding(90);
        assert!(reserve(&alsa("hw:CARD=90,DEV=0")).is_err());
        assert_eq!(server.requests.load(Ordering::SeqCst), 0);
        assert_eq!(
            owner(90),
            server.bus.unique_name().map(|name| name.to_string())
        );
    }

    fn private_server() -> PathBuf {
        assert_eq!(std::env::var("RUSTY_PRIVATE_BUS").as_deref(), Ok("1"));
        std::env::var_os("RUSTY_PRIVATE_PULSE")
            .expect("the private sound server of the script")
            .into()
    }

    #[test]
    #[ignore = "requires scripts/test-alsa-reservation.sh on a private bus"]
    fn a_card_a_server_lists_is_left_alone_while_idle() {
        let socket = private_server();
        // Nothing holds the claim and nothing is open.
        assert_eq!(owner(95), None);
        let refusal = Cards::default()
            .reserve_at(&alsa("hw:CARD=95,DEV=0"), Some(&socket))
            .unwrap_err();
        assert_eq!(
            refusal.to_string(),
            "sound card 95 is used by pulseaudio, for all programs. rusty left it alone. \
             choose pulseaudio in OUTPUT."
        );
        assert_eq!(owner(95), None);
    }

    #[test]
    #[ignore = "requires scripts/test-alsa-reservation.sh on a private bus"]
    fn a_server_that_does_not_answer_means_no() {
        assert_eq!(std::env::var("RUSTY_PRIVATE_BUS").as_deref(), Ok("1"));
        let folder = std::env::temp_dir().join(format!("rusty-silent-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let socket = folder.join("native");
        // It takes the connection and never says a word.
        let _silent = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        let started = std::time::Instant::now();
        let refusal = Cards::default()
            .reserve_at(&alsa("hw:CARD=96,DEV=0"), Some(&socket))
            .unwrap_err();
        assert!(started.elapsed() < Duration::from_secs(3));
        assert_eq!(
            refusal.to_string(),
            "rusty cannot tell whether sound card 96 is in use, so it left it alone. \
             choose pulseaudio in OUTPUT."
        );
        assert_eq!(owner(96), None);
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    #[ignore = "requires scripts/test-alsa-reservation.sh on a private bus"]
    fn looking_at_a_used_card_claims_nothing() {
        let socket = private_server();
        let watcher = session_bus().unwrap();
        let bus = block_on(zbus::fdo::DBusProxy::new(&watcher)).unwrap();
        let mut changes = block_on(bus.receive_name_owner_changed_with_args(&[(
            0,
            "org.freedesktop.ReserveDevice1.Audio95",
        )]))
        .unwrap();
        // A sound server lists the card, and its claim is free.
        let id = alsa("hw:CARD=95,DEV=0");
        assert!(Cards::default().reserve_at(&id, Some(&socket)).is_err());
        // Give a change the time to arrive.
        std::thread::sleep(Duration::from_millis(200));
        use zbus::export::futures_core::Stream;
        let mut context = std::task::Context::from_waker(std::task::Waker::noop());
        assert!(
            std::pin::Pin::new(&mut changes)
                .poll_next(&mut context)
                .is_pending()
        );
    }

    #[test]
    #[ignore = "requires scripts/test-alsa-reservation.sh on a private bus"]
    fn a_free_card_is_claimed_and_given_back() {
        assert_eq!(std::env::var("RUSTY_PRIVATE_BUS").as_deref(), Ok("1"));
        let id = alsa("hw:CARD=92,DEV=0");
        assert_eq!(user(&id), None);
        let card = reserve(&id).unwrap().unwrap();
        let shared = reserve(&alsa("plughw:CARD=92,DEV=0")).unwrap().unwrap();
        assert!(Arc::ptr_eq(&card, &shared));
        assert!(owner(92).is_some());
        drop((card, shared));
        let deadline = std::time::Instant::now() + CALL_TIMEOUT;
        while owner(92).is_some() {
            assert!(std::time::Instant::now() < deadline, "the claim stayed");
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}
