// SPDX-License-Identifier: GPL-3.0-or-later
// Experimental realtime CLAP audio insert, isolated from the DAW's callback.
// Audio thread only exchanges fixed-size blocks over lock-free SPSC rings.
// Blocking child-process pipes are exclusively owned by this worker thread.
use std::io::{self, Read};
use std::os::fd::AsRawFd;
use std::process::Stdio;

/// An unresponsive child can stop reading halfway through a block. POLLOUT
/// alone does not guarantee a whole write fits; keep the pipe nonblocking and
/// enforce one absolute deadline for the full packet, including MIDI.
fn write_live_block(input: &mut std::process::ChildStdin, bytes: &[u8], timeout: Duration) -> bool {
    let started = std::time::Instant::now();
    let mut sent = 0;
    while sent < bytes.len() {
        let Some(remaining) = timeout.checked_sub(started.elapsed()) else {
            return false;
        };
        let mut descriptor = libc::pollfd {
            fd: input.as_raw_fd(), events: libc::POLLOUT, revents: 0,
        };
        let millis = remaining.as_millis().clamp(1, i32::MAX as u128) as i32;
        // SAFETY: only polls our owned child stdin file descriptor.
        let ready = unsafe { libc::poll(&mut descriptor, 1, millis) };
        if ready < 0 {
            if io::Error::last_os_error().kind() == io::ErrorKind::Interrupted { continue; }
            return false;
        }
        if ready == 0 || descriptor.revents & libc::POLLOUT == 0 {
            return false;
        }
        match std::io::Write::write(input, &bytes[sent..]) {
            Ok(0) => return false,
            Ok(count) => sent += count,
            Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted) => continue,
            Err(_) => return false,
        }
    }
    true
}

/// Read an entire audio block with one absolute deadline. A plugin might
/// write only some bytes and freeze: poll+read_exact would wait forever.
/// The stdout pipe must be nonblocking before calling this function.
fn read_live_block<R: Read + AsRawFd>(
    output: &mut R,
    bytes: &mut [u8],
    timeout: Duration,
) -> bool {
    let started = std::time::Instant::now();
    let mut filled = 0usize;
    while filled < bytes.len() {
        let Some(remaining) = timeout.checked_sub(started.elapsed()) else {
            return false;
        };
        let millis = remaining.as_millis().clamp(1, i32::MAX as u128) as i32;
        let mut descriptor = libc::pollfd {
            fd: output.as_raw_fd(), events: libc::POLLIN, revents: 0,
        };
        // SAFETY: poll only observes the owned child stdout fd; no memory is transferred.
        let ready = unsafe { libc::poll(&mut descriptor, 1, millis) };
        if ready < 0 {
            if io::Error::last_os_error().kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return false;
        }
        if ready == 0 || (descriptor.revents & libc::POLLIN) == 0 {
            return false;
        }
        match output.read(&mut bytes[filled..]) {
            Ok(0) => return false,
            Ok(count) => filled += count,
            Err(e) if e.kind() == io::ErrorKind::Interrupted
                || e.kind() == io::ErrorKind::WouldBlock => continue,
            Err(_) => return false,
        }
    }
    true
}

use daw_core::model::ClapLiveInsert;
use daw_core::plugin_state::{FORMAT_CLAP, FORMAT_VST3};
use daw_engine::live_plugin::{
    LIVE_BLOCK, LIVE_MIDI_COUNT_BYTES, LIVE_MIDI_EVENT_BYTES, LIVE_MIDI_PACKET_BYTES, LiveMidiMessage, LivePluginEffect, PluginTiming,
    live_plugin_pair, validate_worker_ready_magic, validate_worker_ready_version,
};
use daw_engine::plugin_editor::{
    EditorFailure, EditorState, MAX_TITLE_BYTES, OPCODE_COMMAND, OPCODE_CONTROL,
    OPCODE_SIDECHAIN, STATUS_AUDIO_SUBSTITUTED, STATUS_CONTROL,
    STATUS_NOTICES, notice, read_notices,
};
use daw_engine::plugin_params::{
    LIVE_PARAM_PACKET_BYTES, MAX_PARAM_LIST_BYTES, MAX_PARAM_REPORT_BYTES, OPCODE_PARAMS,
    OPCODE_REFRESH, STATUS_PARAMS, decode_param_list, decode_param_report, encode_param_events,
};

/// Read the worker's versioned startup handshake in stages: marker, protocol
/// version, then timing. A legacy or mismatched worker is rejected before
/// its timing or any later payload is interpreted and before the app writes
/// a single audio or control byte.
fn read_live_worker_ready<R: Read + AsRawFd>(
    output: &mut R,
    timeout: Duration,
) -> Result<PluginTiming, String> {
    let mut magic = [0_u8; 4];
    if !read_live_block(output, &mut magic, timeout) {
        return Err("worker closed before its protocol handshake".into());
    }
    validate_worker_ready_magic(&magic)?;
    let mut version = [0_u8; 4];
    if !read_live_block(output, &mut version, timeout) {
        return Err("worker handshake is missing its protocol version".into());
    }
    validate_worker_ready_version(&version)?;
    let mut timing = [0_u8; 8];
    if !read_live_block(output, &mut timing, timeout) {
        return Err("worker handshake is missing its timing header".into());
    }
    Ok(PluginTiming::decode(timing))
}

/// A timing trailer belongs to the audio block immediately before it.
fn read_plugin_timing(
    output: &mut std::process::ChildStdout,
    control: &LivePluginControl,
    timeout: Duration,
    timing: &mut PluginTiming,
) -> bool {
    let mut bytes = [0; 8];
    if !read_live_block(output, &mut bytes, timeout) {
        return false;
    }
    *timing = PluginTiming::decode(bytes);
    control.set_reported_latency(timing.latency, timing.tail);
    true
}

/// Read a `len:u32` + payload message from the worker, bounded by `limit`.
fn read_sized_message(
    output: &mut std::process::ChildStdout,
    limit: usize,
    timeout: Duration,
) -> Option<Vec<u8>> {
    let mut length = [0_u8; 4];
    if !read_live_block(output, &mut length, timeout) {
        return None;
    }
    let length = u32::from_le_bytes(length) as usize;
    if length > limit {
        return None;
    }
    let mut payload = vec![0_u8; length];
    read_live_block(output, &mut payload, timeout).then_some(payload)
}

/// Only one capture can be in flight on a worker. Keep the ID even if the
/// UI caller times out, so the eventual reply cannot complete a later save.
fn claim_state_request(control: &LivePluginControl, pending: &mut Option<u64>) -> bool {
    if pending.is_some() {
        return false;
    }
    *pending = control.take_state_request();
    pending.is_some()
}

fn read_param_replacement(
    output: &mut std::process::ChildStdout,
    control: &LivePluginControl,
    timeout: Duration,
) -> bool {
    let Some(list) = read_sized_message(output, MAX_PARAM_LIST_BYTES, timeout)
        .and_then(|bytes| decode_param_list(&bytes).ok()) else { return false; };
    control.load_params(list);
    true
}

/// Read what follows a reply's status (and audio): a state answer, a value
/// report and notices, in that order. False when the worker broke framing.
fn read_reply_trailers(
    output: &mut std::process::ChildStdout,
    status: u8,
    control: &LivePluginControl,
    timeout: Duration,
    pending_state: &mut Option<u64>,
) -> bool {
    if status & daw_engine::plugin_params::STATUS_PARAM_LIST != 0
        && !read_param_replacement(output, control, timeout)
    {
        return false;
    }
    let mut deliver_state = |answer| {
        if let Some(id) = pending_state.take() {
            control.deliver_state(id, answer);
        }
    };
    if status & 0x01 != 0 {
        let mut length = [0_u8; 4];
        if !read_live_block(output, &mut length, Duration::from_millis(1_000)) {
            deliver_state(Err("plugin state length was truncated".into()));
            return false;
        }
        let length = u32::from_le_bytes(length) as usize;
        if length > daw_engine::live_plugin::MAX_PLUGIN_STATE_BYTES {
            deliver_state(Err(format!(
                "plugin state is {length} bytes; limit is {}",
                daw_engine::live_plugin::MAX_PLUGIN_STATE_BYTES
            )));
            return false;
        }
        let mut state = vec![0_u8; length];
        if !read_live_block(output, &mut state, Duration::from_millis(1_000)) {
            deliver_state(Err("plugin state payload was truncated".into()));
            return false;
        }
        deliver_state(Ok(state));
    } else if status & 0x02 != 0 {
        deliver_state(Err("plugin worker could not save native state".into()));
    }
    let report = if status & STATUS_PARAMS != 0 {
        let Some(report) = read_sized_message(output, MAX_PARAM_REPORT_BYTES, timeout)
            .and_then(|bytes| decode_param_report(&bytes).ok())
        else {
            return false;
        };
        control.report_params(&report);
        report
    } else {
        Vec::new()
    };
    status & STATUS_NOTICES == 0 || read_editor_notices(output, control, timeout, &report)
}

fn read_editor_notices(
    output: &mut std::process::ChildStdout,
    control: &LivePluginControl,
    timeout: Duration,
    report: &[daw_engine::plugin_params::PluginParamValue],
) -> bool {
    let mut count = [0_u8; 1];
    if !read_live_block(output, &mut count, timeout) {
        return false;
    }
    let mut bytes = vec![0_u8; usize::from(count[0]) * daw_engine::plugin_editor::NOTICE_BYTES];
    if !read_live_block(output, &mut bytes, timeout) {
        return false;
    }
    let mut packet = Vec::with_capacity(1 + bytes.len());
    packet.push(count[0]);
    packet.extend_from_slice(&bytes);
    let Ok(notices) = read_notices(&mut packet.as_slice()) else {
        return false;
    };
    for news in notices {
        match news.kind {
            notice::STATE_DIRTY => control.mark_state_dirty(),
            notice::PARAM_TOUCHED => control.mark_param_touched(news.value, report),
            notice::EDITOR_OPEN => control.set_editor_state(EditorState::Open),
            notice::EDITOR_CLOSED => control.set_editor_state(EditorState::Closed),
            notice::EDITOR_FAILED => {
                control.set_editor_failed(EditorFailure::from_value(news.value));
            }
            _ => {}
        }
    }

    true
}

static LIVE_STATE_FILE_COUNTER: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);

/// Write a saved state blob to a private temporary file for the child to load
/// at startup. The child reads it before announcing readiness, so the parent
/// removes the file immediately afterwards. Never called from the audio thread.
fn write_live_state_file(bytes: &[u8]) -> Result<PathBuf, String> {
    use std::os::unix::fs::OpenOptionsExt;
    let counter = LIVE_STATE_FILE_COUNTER.fetch_add(1, Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!(
        "rustie-plugin-state-{}-{counter}.bin",
        std::process::id()
    ));
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)
        .map_err(|e| format!("create plugin state tempfile {}: {e}", path.display()))?;
    let result = file
        .write_all(bytes)
        .and_then(|()| file.sync_all())
        .map_err(|e| format!("write plugin state tempfile: {e}"));
    drop(file);
    if let Err(err) = result {
        let _ = fs::remove_file(&path);
        return Err(err);
    }
    Ok(path)
}

struct LivePluginRuntime {
    bridge: std::thread::JoinHandle<()>,
    missed_blocks: Arc<std::sync::atomic::AtomicU64>,
    class_id: String,
    /// Control side of this bridge: state capture, parameter table, latency.
    control: LivePluginControl,
    /// Stable running-worker identity (`live_adoption_key`). A graph edit
    /// whose insert keeps this key adopts the running worker and bridge
    /// instead of respawning them.
    adoption_key: u64,
    bridge_delay_blocks: usize,
    /// Child process id, for diagnostics, the soak harness and crash tests.
    pid: Arc<std::sync::atomic::AtomicU32>,
    bundle: PathBuf,
    failure: Arc<std::sync::OnceLock<String>>,
    failure_reported: bool,
    /// Track (or group) the insert lives on, for offline failure reports
    /// and span lookups, plus its chain slot.
    track: u64,
    slot: usize,
    rack_uid: Option<u64>,
    rack_worker: u64,
    instrument: bool,
}

/// A stable identity for a running live worker: everything that must stay
/// the same for an edit to adopt the worker instead of respawning it —
/// the insert's [`ClapLiveInsert::runtime_key`] (track, chain place, bundle,
/// class), the node it renders in (a Session track's monitor and lane are
/// separate instances) and the sample rate the child was opened at.
pub(crate) fn live_adoption_key(
    insert: &ClapLiveInsert,
    track: u64,
    index: usize,
    node_id: u32,
    rate: u32,
) -> u64 {
    let base = insert.runtime_key(track, index);
    // Second FNV-1a round folds the node id and rate in without clashing
    // with `runtime_key` values themselves.
    let mut hash = 0x6c69_7665_5f6b_6579_u64; // "live_key"
    for value in [base, u64::from(node_id), u64::from(rate)] {
        for byte in value.to_le_bytes() {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x0100_0000_01b3);
        }
    }
    hash
}

fn rack_live_adoption_key(insert: &ClapLiveInsert, track: u64, node: u32, rate: u32, instrument: bool) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    (track, insert.uid, &insert.bundle, &insert.class_id, node, rate, instrument).hash(&mut hash);
    hash.finish()
}

/// A silent stand-in for an insert whose running worker will be adopted at
/// the next live swap. Its bridge half is discarded: at adoption the old
/// graph's live effect (same key) moves in and this pair dies with the old
/// graph. Before adoption it renders the same silence-then-dry fallback as
/// any workerless bridge, so a swap that never happens cannot crash.
pub(crate) fn live_adoption_placeholder(key: u64, insert_uid: u64, latency: u32, bridge_delay_blocks: usize) -> LivePluginEffect {
    let (mut effect, worker) = live_plugin_pair();
    effect.set_bridge_delay_blocks(bridge_delay_blocks);
    worker.control().set_reported_latency(latency, 0);
    drop(worker);
    effect.set_runtime_key(key);
    effect.set_key(insert_uid);
    effect
}

fn prepare_live_clap(
    insert: &ClapLiveInsert,
    rate: u32,
) -> Result<(LivePluginEffect, LivePluginControl, LivePluginRuntime), String> {
    prepare_live_plugin(insert, rate, false, false)
}

fn prepare_live_instrument(
    insert: &ClapLiveInsert,
    rate: u32,
) -> Result<(LivePluginEffect, LivePluginControl, LivePluginRuntime), String> {
    prepare_live_plugin(insert, rate, true, false)
}

fn prepare_offline_plugin(
    insert: &ClapLiveInsert,
    rate: u32,
    instrument: bool,
) -> Result<(LivePluginEffect, LivePluginControl, LivePluginRuntime), String> {
    prepare_live_plugin(insert, rate, instrument, true)
}

fn capture_running_insert(insert: &mut ClapLiveInsert, rate: u32, runtime: &LivePluginRuntime) -> Result<(), String> {
    if runtime.bridge.is_finished() {
        return Err("worker stopped".into());
    }
    let format = match insert.bundle.extension().and_then(|ext| ext.to_str()) {
        Some("vst3") => daw_core::plugin_state::FORMAT_VST3,
        Some("lv2") => daw_core::plugin_state::FORMAT_LV2,
        _ => daw_core::plugin_state::FORMAT_CLAP,
    };
    let control = &runtime.control;
    control.take_params_dirty();
    let bytes = capture_project_insert_state(insert, rate, control, format, &runtime.class_id, runtime.instrument)?;
    let state = if bytes.is_empty() { None } else {
        Some(daw_core::plugin_state::PluginStateBlob::from_bytes(format, runtime.class_id.clone(), rate, &bytes)?)
    };
    insert.class_id.clone_from(&runtime.class_id);
    insert.state = state;
    Ok(())
}

/// Session automation can temporarily control the same worker as the audio
/// insert. Serialize its latest manual values in an isolated offline worker
/// initialized with the freshly captured opaque state. A live modulation value can
/// never become the manual baseline through a project save.
fn capture_project_insert_state(
    insert: &ClapLiveInsert,
    rate: u32,
    live: &LivePluginControl,
    format: &str,
    class_id: &str,
    instrument: bool,
) -> Result<Vec<u8>, String> {
    let timeout = Duration::from_millis(1_200);
    let opaque = live.capture_state(timeout)?;
    if !live.has_session_automation() {
        return Ok(opaque);
    }

    let values = live.manual_parameter_values()?;
    if values.is_empty() {
        return Ok(opaque);
    }
    let mut snapshot = insert.clone();
    snapshot.class_id = class_id.to_owned();
    snapshot.state = if opaque.is_empty() {
        None
    } else {
        Some(daw_core::plugin_state::PluginStateBlob::from_bytes(
            format, class_id.to_owned(), rate, &opaque,
        )?)
    };
    let (mut effect, control, runtime) = prepare_offline_plugin(&snapshot, rate, instrument)?;
    capture_after_parameter_replay(&mut effect, &control, runtime.bridge_delay_blocks, &values, timeout)
}

fn capture_after_parameter_replay(
    effect: &mut LivePluginEffect,
    control: &LivePluginControl,
    delay_blocks: usize,
    values: &[(u32, f64)],
    timeout: Duration,
) -> Result<Vec<u8>, String> {
    let missed = effect.missed_counter();
    let before = missed.load(Ordering::Relaxed);
    for batch in values.chunks(daw_engine::plugin_params::LIVE_PARAM_CAPACITY) {
        for &(id, value) in batch {
            effect.param(id, value);
        }
        for _ in 0..LIVE_BLOCK {
            effect.process(daw_engine::StereoFrame::ZERO);
        }
    }
    // Read through the first output sample of the last submitted block.
    // Offline `process` waits for this sequenced worker reply. An empty
    // pipe receive may otherwise dispatch Save ahead of the final batch.
    for _ in 0..delay_blocks.saturating_sub(1) * LIVE_BLOCK + 1 {
        effect.process(daw_engine::StereoFrame::ZERO);
    }
    if missed.load(Ordering::Relaxed) != before {
        return Err("plug-in worker did not acknowledge the saved parameter values".into());
    }
    control.capture_state(timeout)
}

/// Validate the *identity* as well as the encoding before handing untrusted
/// native state to a third-party worker. Old state without a UID is accepted
/// for backwards compatibility; current saves always include their class ID.
fn decode_state_for_insert(
    insert: &ClapLiveInsert,
    format: &str,
) -> Result<Option<Vec<u8>>, String> {
    let Some(state) = insert.state.as_ref() else {
        return Ok(None);
    };
    let same_class = if format == FORMAT_VST3 {
        state.plugin_uid.eq_ignore_ascii_case(&insert.class_id)
    } else {
        state.plugin_uid == insert.class_id
    };
    if !state.plugin_uid.is_empty() && !same_class {
        return Err("saved state belongs to a different plug-in".into());
    }
    let bytes = state.decode(format)?;
    Ok((!bytes.is_empty()).then_some(bytes))
}

/// Deliver a state reply. A broken frame ends the stream, since later
/// messages cannot be safely distinguished from the rest of that frame.
fn deliver_shm_state(
    output: &mut std::process::ChildStdout,
    control: &LivePluginControl,
    pending_state: &mut Option<u64>,
) -> bool {
    use daw_engine::live_shm::{STATE_FAILED_MARKER, STATE_SAVED_MARKER};

    let timeout = Duration::from_secs(1);
    let mut marker = [0];
    let (result, complete) = if !read_live_block(output, &mut marker, timeout) {
        (Err("plugin state marker was truncated".into()), false)
    } else {
        match marker[0] {
            STATE_FAILED_MARKER => (Err("plugin worker could not save native state".into()), true),
            STATE_SAVED_MARKER => match read_sized_message(
                output,
                daw_engine::live_plugin::MAX_PLUGIN_STATE_BYTES,
                timeout,
            ) {
                Some(bytes) => (Ok(bytes), true),
                None => (Err("plugin state reply was truncated or oversized".into()), false),
            },
            _ => (Err("plugin worker sent an invalid state marker".into()), false),
        }
    };
    if let Some(id) = pending_state.take() {
        control.deliver_state(id, result);
    }
    complete
}

fn prepare_live_plugin(
    insert: &ClapLiveInsert,
    rate: u32,
    instrument: bool,
    offline: bool,
) -> Result<(LivePluginEffect, LivePluginControl, LivePluginRuntime), String> {
    prepare_live_plugin_with_transport(insert, rate, instrument, offline, false)
        .map_err(|error| error.message)
}

#[derive(Debug)]
struct PluginActivationFailure {
    message: String,
    worker_crash: Option<String>,
}

impl std::fmt::Display for PluginActivationFailure {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl From<String> for PluginActivationFailure {
    fn from(message: String) -> Self {
        Self { message, worker_crash: None }
    }
}

fn signal_exit_during_activation(child: &mut std::process::Child) -> Option<String> {
    use std::os::unix::process::ExitStatusExt;
    // An EOF can arrive a moment before the exit is observable by waitpid.
    let deadline = Instant::now() + Duration::from_millis(10);
    loop {
        match child.try_wait().ok()? {
            Some(status) => return status.signal().map(|_| format!("worker exited during activation ({status})")),
            None if Instant::now() >= deadline => return None,
            None => std::thread::sleep(Duration::from_millis(1)),
        }
    }
}

fn prepare_live_plugin_with_transport(
    insert: &ClapLiveInsert,
    rate: u32,
    instrument: bool,
    offline: bool,
    force_pipe: bool,
) -> Result<(LivePluginEffect, LivePluginControl, LivePluginRuntime), PluginActivationFailure> {
    if !insert.enabled {
        return Err(String::from("inactive live clap insert").into());
    }
    let is_clap = insert.bundle.extension().is_some_and(|ext| ext == "clap");
    let is_vst3 = insert.bundle.extension().is_some_and(|ext| ext == "vst3");
    let is_lv2 = insert.bundle.extension().is_some_and(|ext| ext == "lv2");
    if !insert.bundle.exists() || !(is_clap || is_vst3 || is_lv2) {
        return Err(format!(
            "live clap/vst3/lv2 bundle unavailable: {}",
            insert.bundle.display()
        ).into());
    }
    if (is_clap || is_lv2) && insert.class_id.trim().is_empty() {
        return Err(String::from("select a plug-in class before enabling live processing").into());
    }
    let host = crate::plugin_worker_path()?;
    if !host.is_file() {
        return Err(format!("live plug-in helper missing: {}", host.display()).into());
    }

    // A malformed, oversized, wrong-format or wrong-class native state blob
    // is never passed to another plugin. The insert still loads with defaults.
    let state_format = if is_vst3 {
        FORMAT_VST3
    } else if is_lv2 {
        daw_core::plugin_state::FORMAT_LV2
    } else {
        FORMAT_CLAP
    };
    let decoded_state = decode_state_for_insert(insert, state_format);
    if offline
        && let Err(err) = &decoded_state
    {
        return Err(format!("saved plug-in state is invalid: {err}").into());
    }
    let state_path = match decoded_state {
        Ok(Some(bytes)) => match write_live_state_file(&bytes) {
            Ok(path) => Some(path),
            Err(err) => {
                if offline {
                    return Err(err.into());
                }
                eprintln!("Rusty skipped saved plugin state: {err}");
                None
            }
        },
        Ok(None) => None,
        Err(err) => {
            eprintln!("Rusty ignored invalid saved plugin state: {err}");
            None
        }
    };

    let (mut effect, mut worker) = live_plugin_pair();
    // Automation finds this bridge in its node's rack by the insert's uid.
    effect.set_key(insert.uid);
    if offline {
        effect.enable_offline_wait();
    }
    // Live CLAP and VST3 use shared slots when available. The LV2 worker and
    // offline audio use the paired worker's pipes.
    let shm_host = if !offline && !force_pipe && !is_lv2 {
        daw_engine::live_shm::HostShm::create(rate).map(|(shm, _)| shm)
    } else {
        None
    };
    let control = worker.control();
    let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel::<(String, bool)>(1);
    let path = insert.bundle.clone();
    let class_id = insert.class_id.clone();
    let child_state_path = state_path.clone();
    let child_pid = Arc::new(std::sync::atomic::AtomicU32::new(0));
    let bridge_pid = Arc::clone(&child_pid);
    let failure = Arc::new(std::sync::OnceLock::new());
    let bridge_failure = Arc::clone(&failure);
    let bridge = std::thread::Builder::new()
        .name("rustie-live-clap-ipc".into())
        .spawn(move || {
            let mut command = Command::new(host);
            let shm = shm_host.filter(|ring| ring.configure_child(&mut command).is_ok());
            if is_lv2 {
                command
                    .arg(if instrument {
                        "stream-lv2-instrument"
                    } else {
                        "stream-lv2-effect"
                    })
                    .arg(&path)
                    .arg(&class_id)
                    .arg(rate.to_string());
            } else if is_vst3 {
                command
                    .arg(match (shm.is_some(), instrument) {
                        (true, true) => "stream-vst3-shm-instrument",
                        (true, false) => "stream-vst3-shm-effect",
                        (false, true) => "stream-vst3-instrument",
                        (false, false) => "stream-vst3-effect",
                    })
                    .arg(&path)
                    .arg(rate.to_string());
            } else {
                command
                    .arg(match (shm.is_some(), instrument) {
                        (true, true) => "stream-clap-shm-instrument",
                        (true, false) => "stream-clap-shm-effect",
                        (false, true) => "stream-clap-instrument",
                        (false, false) => "stream-clap-effect",
                    })
                    .arg(&path)
                    .arg(&class_id)
                    .arg(rate.to_string());
            }
            if is_vst3 {
                command.arg(child_state_path.as_deref().unwrap_or_else(|| Path::new("")));
                command.arg(&class_id);
            } else if let Some(state) = child_state_path.as_ref() {
                command.arg(state);
            }
            let spawn = command
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::inherit())
                .spawn();
            drop(command);
            let Ok(mut child) = spawn else { return; };
            bridge_pid.store(child.id(), Ordering::Relaxed);
            let (Some(mut input), Some(mut output)) =
                (child.stdin.take(), child.stdout.take())
            else {
                let _ = child.kill();
                let _ = child.wait();
                return;
            };
            // SAFETY: fcntl touches only our owned child stdout descriptor.
            // O_NONBLOCK prevents the final read from blocking after a partial
            // plugin response, even if the plugin stops mid-frame.
            let flags = unsafe { libc::fcntl(output.as_raw_fd(), libc::F_GETFL) };
            let input_flags = unsafe { libc::fcntl(input.as_raw_fd(), libc::F_GETFL) };
            if flags < 0
                || input_flags < 0
                || unsafe {
                    libc::fcntl(output.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK)
                } < 0
                || unsafe {
                    libc::fcntl(input.as_raw_fd(), libc::F_SETFL, input_flags | libc::O_NONBLOCK)
                } < 0
            {
                let _ = child.kill();
                let _ = child.wait();
                return;
            }
            const AUDIO_BYTES: usize = LIVE_BLOCK * 2 * 4;
            // An optional second audio block carries the key. Its presence is
            // tagged by OPCODE_SIDECHAIN, so unkeyed packets keep the old shape.
            let mut encoded = [0_u8; 1
                + AUDIO_BYTES * 2
                + LIVE_MIDI_PACKET_BYTES
                + LIVE_PARAM_PACKET_BYTES
                + 3
                + MAX_TITLE_BYTES];
            // Every mode now waits for readiness. It proves the plugin loaded,
            // and carries plugin-reported latency into the parent's PDC sum.
            let mut timing = match read_live_worker_ready(&mut output, Duration::from_millis(2_500))
            {
                Ok(timing) => timing,
                Err(error) => {
                    eprintln!("Live CLAP/VST3/LV2 worker rejected during activation: {error}");
                    if let Some(reason) = signal_exit_during_activation(&mut child) {
                        let _ = bridge_failure.set(reason);
                    }
                    let _ = child.kill();
                    let _ = child.wait();
                    return;
                }
            };
            worker.control().set_reported_latency(timing.latency, timing.tail);
            let resolved_class = if is_vst3 {
                let mut uid = [0_u8; 32];
                if !read_live_block(&mut output, &mut uid, Duration::from_millis(150))
                    || !uid.iter().all(u8::is_ascii_hexdigit)
                    || (!class_id.is_empty() && !uid.eq_ignore_ascii_case(class_id.as_bytes()))
                {
                    if let Some(reason) = signal_exit_during_activation(&mut child) {
                        let _ = bridge_failure.set(reason);
                    }
                    let _ = child.kill();
                    let _ = child.wait();
                    return;
                }
                String::from_utf8(uid.to_vec()).expect("hex VST3 class ID")
            } else {
                class_id
            };
            // The parameter list follows readiness. A worker that cannot send
            // it is not trusted with audio either.
            let Some(list) = read_sized_message(
                &mut output,
                MAX_PARAM_LIST_BYTES,
                Duration::from_millis(2_500),
            )
            .and_then(|bytes| decode_param_list(&bytes).ok()) else {
                eprintln!("Live CLAP/VST3 worker sent no parameter list");
                if let Some(reason) = signal_exit_during_activation(&mut child) {
                    let _ = bridge_failure.set(reason);
                }
                let _ = child.kill();
                let _ = child.wait();
                return;
            };
            worker.control().load_params(list);
            let _ = ready_tx.send((resolved_class, shm.is_some()));
            let control = worker.control();
            let mut first_block = true;
            let mut last_child_check = std::time::Instant::now();
            let mut last_exchange = std::time::Instant::now();
            let mut command_bytes = Vec::new();
            let mut pending_state = None;
            if let Some(mut shm) = shm {
                let _ = daw_engine::realtime::request_realtime_for_tid(
                    daw_engine::realtime::current_kernel_tid(),
                    daw_engine::realtime::DEFAULT_RT_PRIORITY,
                );
                while !worker.stopped() {
                    // Editor commands must reach the worker even with a full audio queue.
                    let block = if control.editor_command_pending() { None } else { worker.recv() };
                    let Some(block) = block else {
                        if last_child_check.elapsed() >= Duration::from_millis(20) {
                            if !matches!(child.try_wait(), Ok(None)) {
                                break;
                            }
                            last_child_check = std::time::Instant::now();
                        }
                        let editor_live = matches!(
                            control.editor_state(),
                            EditorState::Open | EditorState::Opening
                        );
                        let due = control.editor_command_pending()
                            || (pending_state.is_none() && control.state_request_pending())
                            || (pending_state.is_some() && last_exchange.elapsed() >= Duration::from_millis(5))
                            || (editor_live && last_exchange.elapsed() >= Duration::from_millis(100));
                        if due {
                            let want_state = claim_state_request(&control, &mut pending_state);
                            let refresh = editor_live && control.take_param_refresh();
                            command_bytes.clear();
                            let command = control.take_editor_command();
                            if let Some(command) = &command {
                                command.encode(&mut command_bytes);
                            }
                            encoded[0] = OPCODE_CONTROL
                                | u8::from(want_state)
                                | if refresh { OPCODE_REFRESH } else { 0 }
                                | if command.is_some() { OPCODE_COMMAND } else { 0 };
                            encoded[1..1 + command_bytes.len()]
                                .copy_from_slice(&command_bytes);
                            let timeout = Duration::from_millis(150);
                            if !write_live_block(
                                &mut input,
                                &encoded[..1 + command_bytes.len()],
                                timeout,
                            ) {
                                break;
                            }
                            let mut status = [0_u8; 1];
                            if !read_live_block(&mut output, &mut status, timeout)
                                || status[0] & STATUS_CONTROL == 0
                                || !read_reply_trailers(&mut output, status[0], &control, timeout, &mut pending_state)
                            {
                                break;
                            }
                            last_exchange = std::time::Instant::now();
                            continue;
                        }
                        std::thread::sleep(Duration::from_micros(350));
                        continue;
                    };
                    let want_state = claim_state_request(&control, &mut pending_state);
                    let refresh = worker.control().take_param_refresh();
                    use daw_engine::live_shm::{FLAG_EDITOR_NOTICES, FLAG_PARAMS_REPORT, FLAG_STATE_REPLY, FLAG_WANT_REFRESH, FLAG_WANT_STATE};
                    let flags = (if want_state { FLAG_WANT_STATE } else { 0 })
                        | (if refresh { FLAG_WANT_REFRESH } else { 0 });
                    let timeout = if first_block { Duration::from_millis(2_500) } else { Duration::from_millis(150) };
                    let Some((mut processed, output_flags)) = shm.publish(&block, flags).and_then(|sequence| {
                        shm.wait_done(sequence, std::time::Instant::now() + timeout)
                            .map(|processed| (processed, shm.output_flags(sequence)))
                    }) else {
                        break;
                    };
                    first_block = false;
                    processed.sequence = block.sequence;
                    processed.transport = block.transport;
                    if output_flags & PluginTiming::SHM_FLAG != 0
                        && !read_plugin_timing(&mut output, &control, timeout, &mut timing)
                    {
                        break;
                    }
                    processed.timing = Some(timing);
                    let _ = worker.send(processed);
                    if output_flags & daw_engine::plugin_params::SHM_PARAM_LIST != 0
                        && !read_param_replacement(&mut output, &control, timeout)
                    {
                        break;
                    }
                    let report = if output_flags & FLAG_PARAMS_REPORT != 0 {
                        let Some(report) = read_sized_message(&mut output, MAX_PARAM_REPORT_BYTES, timeout)
                            .and_then(|bytes| decode_param_report(&bytes).ok()) else {
                            eprintln!("Live plugin worker sent a broken parameter report");
                            break;
                        };
                        control.report_params(&report);
                        report
                    } else {
                        Vec::new()
                    };
                    if output_flags & FLAG_STATE_REPLY != 0 && !deliver_shm_state(&mut output, &control, &mut pending_state) {
                        break;
                    }
                    if output_flags & FLAG_EDITOR_NOTICES != 0 && !read_editor_notices(&mut output, &control, timeout, &report) {
                        eprintln!("Live CLAP worker sent a broken editor notice");
                        break;
                    }
                }
            } else {
                while !worker.stopped() {
                let Some(block) = worker.recv() else {
                    if last_child_check.elapsed() >= Duration::from_millis(20) {
                        if !matches!(child.try_wait(), Ok(None)) {
                            break;
                        }
                        last_child_check = std::time::Instant::now();
                    }
                    // No audio is flowing (transport stopped): editor
                    // commands, state requests and editor news still need
                    // the worker, so send a control packet.
                    let editor_live = matches!(
                        control.editor_state(),
                        EditorState::Open | EditorState::Opening
                    );
                    let due = control.editor_command_pending()
                        || (pending_state.is_none() && control.state_request_pending())
                        || (pending_state.is_some() && last_exchange.elapsed() >= Duration::from_millis(5))
                        || (editor_live && last_exchange.elapsed() >= Duration::from_millis(100));
                    if !due {
                        std::thread::sleep(Duration::from_micros(350));
                        continue;
                    }
                    let want_state = claim_state_request(&control, &mut pending_state);
                    // Values moved in the plug-in's window reach the card.
                    let refresh = editor_live && control.take_param_refresh();
                    command_bytes.clear();
                    let command = control.take_editor_command();
                    if let Some(command) = &command {
                        command.encode(&mut command_bytes);
                    }
                    encoded[0] = OPCODE_CONTROL
                        | u8::from(want_state)
                        | if refresh { OPCODE_REFRESH } else { 0 }
                        | if command.is_some() { OPCODE_COMMAND } else { 0 };
                    encoded[1..1 + command_bytes.len()].copy_from_slice(&command_bytes);
                    let timeout = if offline { Duration::from_secs(5) } else { Duration::from_millis(150) };
                    let mut status = [0_u8; 1];
                    if !write_live_block(&mut input, &encoded[..1 + command_bytes.len()], timeout)
                        || !read_live_block(&mut output, &mut status, timeout)
                        || status[0] & STATUS_CONTROL == 0
                        || !read_reply_trailers(&mut output, status[0], &control, timeout, &mut pending_state)
                    {
                        eprintln!("Live plugin worker stopped answering control packets");
                        break;
                    }
                    last_exchange = std::time::Instant::now();
                    continue;
                };
                let want_state = claim_state_request(&control, &mut pending_state);
                let refresh = control.take_param_refresh();
                let command = control.take_editor_command();
                encoded[0] = u8::from(want_state)
                    | if block.param_count > 0 { OPCODE_PARAMS } else { 0 }
                    | if refresh { OPCODE_REFRESH } else { 0 }
                    | if block.has_sidechain { OPCODE_SIDECHAIN } else { 0 }
                    | if command.is_some() { OPCODE_COMMAND } else { 0 };
                for (i, frame) in block.frames.iter().enumerate() {
                    let at = 1 + i * 8;
                    encoded[at..at + 4].copy_from_slice(&frame.left.to_le_bytes());
                    encoded[at + 4..at + 8].copy_from_slice(&frame.right.to_le_bytes());
                }
                if block.has_sidechain {
                    for (i, frame) in block.sidechain.iter().enumerate() {
                        let at = 1 + AUDIO_BYTES + i * 8;
                        encoded[at..at + 4].copy_from_slice(&frame.left.to_le_bytes());
                        encoded[at + 4..at + 8].copy_from_slice(&frame.right.to_le_bytes());
                    }
                }
                let mut send_size = 1 + AUDIO_BYTES
                    + if block.has_sidechain { AUDIO_BYTES } else { 0 };
                if instrument {
                    let notes_at = send_size;
                    encoded[notes_at..notes_at + LIVE_MIDI_COUNT_BYTES]
                        .copy_from_slice(&block.midi_count.to_le_bytes());
                    for (index, event) in block
                        .midi
                        .iter()
                        .take(usize::from(block.midi_count))
                        .enumerate()
                    {
                        let offset = notes_at
                            + LIVE_MIDI_COUNT_BYTES
                            + index * LIVE_MIDI_EVENT_BYTES;
                        encoded[offset..offset + LIVE_MIDI_EVENT_BYTES]
                            .copy_from_slice(&event.to_wire());
                    }
                    send_size += LIVE_MIDI_PACKET_BYTES;
                }
                if block.param_count > 0 {
                    send_size +=
                        encode_param_events(block.param_events(), &mut encoded[send_size..]);
                }
                if let Some(command) = &command {
                    command_bytes.clear();
                    command.encode(&mut command_bytes);
                    encoded[send_size..send_size + command_bytes.len()]
                        .copy_from_slice(&command_bytes);
                    send_size += command_bytes.len();
                }
                // Do not trust a single POLLOUT to cover all 1,282 bytes.
                // A hung child can leave only a few bytes of pipe capacity.
                if !write_live_block(
                    &mut input,
                    &encoded[..1],
                    if offline {
                        Duration::from_secs(5)
                    } else {
                        Duration::from_millis(150)
                    },
                ) || !write_live_block(
                    &mut input,
                    &block.transport.encode(),
                    if offline {
                        Duration::from_secs(5)
                    } else {
                        Duration::from_millis(150)
                    },
                ) || !write_live_block(
                    &mut input,
                    &encoded[1..send_size],
                    if offline {
                        Duration::from_secs(5)
                    } else {
                        Duration::from_millis(150)
                    },
                ) {
                    eprintln!("Live plugin child stopped consuming audio; using dry fallback");
                    break;
                }
                let timeout = if offline {
                    Duration::from_secs(5)
                } else if first_block {
                    Duration::from_millis(2_500)
                } else {
                    Duration::from_millis(150)
                };
                let mut status = [0_u8; 1];
                if !read_live_block(&mut output, &mut status, timeout) {
                    eprintln!("Live plugin worker missed IPC deadline or exited; using dry fallback");
                    break;
                }
                if !read_live_block(&mut output, &mut encoded[..AUDIO_BYTES], timeout) {
                    eprintln!("Live plugin worker returned a truncated audio block; using dry fallback");
                    break;
                }
                first_block = false;
                last_exchange = std::time::Instant::now();
                let mut processed = block;
                for (i, frame) in processed.frames.iter_mut().enumerate() {
                    let at = i * 8;
                    frame.left = f32::from_le_bytes(encoded[at..at + 4].try_into().unwrap());
                    frame.right = f32::from_le_bytes(encoded[at + 4..at + 8].try_into().unwrap());
                    if !frame.left.is_finite() {
                        frame.left = 0.0;
                    }
                    if !frame.right.is_finite() {
                        frame.right = 0.0;
                    }
                }
                if status[0] & PluginTiming::STATUS != 0
                    && !read_plugin_timing(&mut output, &control, timeout, &mut timing)
                {
                    break;
                }
                processed.timing = Some(timing);
                if status[0] & STATUS_AUDIO_SUBSTITUTED != 0 {
                    let _ = worker.send_substituted(processed);
                } else {
                    let _ = worker.send(processed);
                }
                if !read_reply_trailers(&mut output, status[0], &control, timeout, &mut pending_state) {
                    eprintln!("Live plugin worker sent a broken reply trailer");
                    break;
                }
            }
            }
            if let Some(id) = pending_state {
                control.deliver_state(id, Err("plugin worker stopped before returning state".into()));
            }
            // A normal graph retirement stops the worker explicitly. Report
            // unexpected process death or bridge termination to the UI only.
            if !worker.stopped() {
                let reason = match child.try_wait() {
                    Ok(Some(status)) => format!("worker exited ({status})"),
                    Ok(None) => "worker stopped responding to the audio bridge".into(),
                    Err(error) => format!("could not read the worker exit status: {error}"),
                };
                let _ = bridge_failure.set(reason);
            }
            // The editor window lived in the worker process.
            if control.editor_state() != EditorState::Failed {
                control.set_editor_state(EditorState::Closed);
            }
            drop(input);
            drop(output);
            let _ = child.kill();
            let _ = child.wait();
        })
        .map_err(|e| format!("start isolated clap audio bridge: {e}"))?;
    let ready = ready_rx.recv_timeout(Duration::from_secs(3)).map_err(|_| {
        PluginActivationFailure {
            message: format!(
                "clap/vst3 could not be activated: {} ({})",
                insert.bundle.display(), insert.class_id
            ),
            worker_crash: failure.get().cloned(),
        }
    });
    if let Some(path) = state_path.as_ref() {
        let _ = fs::remove_file(path);
    }
    let (class_id, shared) = ready?;
    let bridge_delay_blocks = if shared {
        daw_engine::live_plugin::SHARED_LIVE_DELAY_BLOCKS
    } else {
        daw_engine::live_plugin::LIVE_DELAY / LIVE_BLOCK
    };
    effect.set_bridge_delay_blocks(bridge_delay_blocks);
    let runtime = LivePluginRuntime {
        class_id,
        bridge_delay_blocks,
        bridge,
        missed_blocks: effect.missed_counter(),
        control: control.clone(),
        adoption_key: 0,
        pid: child_pid,
        bundle: insert.bundle.clone(),
        failure,
        failure_reported: false,
        track: 0,
        slot: 0,
        rack_uid: None,
        rack_worker: 0,
        instrument,
    };
    Ok((effect, control, runtime))
}

/// Device-free probe of the production deadline path: the first LV2 block
/// stalls, the bridge must abandon the child and keep rendering aligned dry
/// audio. No speaker output is produced.
pub(crate) fn probe_live_lv2_timeout(path: &Path, uri: &str, rate: u32) -> Result<(), String> {
    let binding = ClapLiveInsert {
        uid: 0,
        bundle: path.to_path_buf(),
        class_id: uri.into(),
        enabled: true,
        state: None,
        last_touched: None,
        sidechain: None,
    };
    let (effect, control, _runtime) = prepare_live_clap(&binding, rate)?;
    let missed = effect.missed_counter();
    let reported_latency = control.latency_samples() as usize;
    let mut builder = GraphBuilder::new(rate);
    let mut generator = NodeSpec::audio(
        9,
        Source::Tone { frequency_hz: 440.0, phase: 0.0 },
    );
    generator.effects.add_live(effect);
    generator.latency_samples = daw_engine::live_plugin::LIVE_DELAY + reported_latency;
    builder.add_node(generator).add_node(NodeSpec::master(MASTER_ID));
    builder.route(9, MASTER_ID, 1.0);
    let mut graph = builder.build().map_err(|e| format!("lv2 timeout graph: {e:?}"))?;
    let blocks = 120_u64;
    let block_time = Duration::from_secs_f64(LIVE_BLOCK as f64 / f64::from(rate));
    let mut peak = 0.0_f32;
    let started = std::time::Instant::now();
    for block in 0..blocks {
        let block_started = std::time::Instant::now();
        for frame in block * LIVE_BLOCK as u64..(block + 1) * LIVE_BLOCK as u64 {
            let output = graph.render_frame(frame);
            peak = peak.max(output.left.abs()).max(output.right.abs());
        }
        if let Some(rest) = block_time.checked_sub(block_started.elapsed()) {
            std::thread::sleep(rest);
        }
    }
    let misses = missed.load(Ordering::Relaxed);
    println!(
        "lv2 timeout probe: {blocks} blocks in {:?}, peak {peak:.5}, missed blocks {misses}",
        started.elapsed()
    );
    if peak < 0.001 {
        return Err("lv2 timeout fallback produced no dry audio".into());
    }
    if misses == 0 {
        return Err("hung lv2 worker did not miss a deadline".into());
    }
    // A stalled bridge keeps queueing input, so the counter is not bounded by
    // the rendered block count; a dry peak plus a fast return is the gate.
    if started.elapsed() > Duration::from_secs(5) {
        return Err(format!(
            "hung lv2 worker delayed the render for {:?}",
            started.elapsed()
        ));
    }
    Ok(())
}

#[cfg(test)]
mod live_clap_tests {
    use super::*;
    use std::path::Path;
    use std::process::Command;

    fn run_real_offline_plugin(insert: ClapLiveInsert, instrument: bool) {
        let (effect, control, runtime) =
            prepare_offline_plugin(&insert, 48_000, instrument).unwrap();
        let missed = effect.missed_counter();
        let mut builder = GraphBuilder::new(48_000);
        let mut spec = if instrument {
            let mut spec = NodeSpec::midi(9);
            spec.source = Source::Silence;
            spec
        } else {
            NodeSpec::audio(
                9,
                Source::Tone {
                    frequency_hz: 440.0,
                    phase: 0.0,
                },
            )
        };
        spec.effects.add_live(effect);
        spec.latency_samples =
            daw_engine::live_plugin::LIVE_DELAY + control.latency_samples() as usize;
        builder
            .add_node(spec)
            .add_node(NodeSpec::master(MASTER_ID))
            .route(9, MASTER_ID, 1.0);
        let mut graph = builder.build().unwrap();
        if instrument {
            graph.live_midi(9, 0, LiveMidiMessage::NoteOn(60, 100));
        }
        let mut peak = 0.0_f32;
        for frame in 0..(daw_engine::live_plugin::LIVE_DELAY as u64 + 8_192) {
            let out = graph.render_frame(frame);
            peak = peak.max(out.left.abs()).max(out.right.abs());
        }
        if instrument {
            graph.live_midi(9, 0, LiveMidiMessage::Panic);
        }
        drop(graph);
        runtime.bridge.join().unwrap();
        assert_eq!(missed.load(Ordering::Relaxed), 0);
        assert!(peak > 0.001, "real offline plug-in returned peak {peak}");
    }

    #[test]
    #[ignore = "requires RUSTY_TEST_VST3_BUNDLE built by the VST3 fixture harness"]
    fn shared_normal_entry_survives_stopped_and_killed_worker_without_waiting_in_callback() {
        super::plugin_param_tests::with_fixture(|clap| {
            for bundle in [clap, PathBuf::from(std::env::var_os("RUSTY_TEST_VST3_BUNDLE").expect("VST3 fixture bundle"))] {
                let mut insert = super::plugin_param_tests::fixture_insert(bundle.clone());
                if bundle.extension().is_some_and(|s| s == "vst3") { insert.class_id.clear(); }
                let (mut effect, _, runtime) = prepare_live_plugin(&insert, 48_000, false, false).unwrap();
                let pid = runtime.pid.load(Ordering::Relaxed);
                assert_ne!(pid, 0);
                assert!(fs::read_to_string(format!("/proc/{pid}/maps")).unwrap().contains("memfd:rusty-live-shm"));
                let mut worst = Duration::ZERO;
                let render = |effect: &mut LivePluginEffect, worst: &mut Duration| {
                    let start = std::time::Instant::now();
                    let mut last = StereoFrame::ZERO;
                    for _ in 0..128 { last = effect.process(StereoFrame { left: 0.25, right: 0.25 }); }
                    *worst = (*worst).max(start.elapsed());
                    last
                };
                for _ in 0..20 { render(&mut effect, &mut worst); std::thread::sleep(Duration::from_micros(2667)); }
                // SAFETY: this test signals only the child PID it just created.
                assert_eq!(unsafe { libc::kill(pid as i32, libc::SIGSTOP) }, 0);
                for _ in 0..20 { render(&mut effect, &mut worst); std::thread::sleep(Duration::from_micros(2667)); }
                // SAFETY: resume the same owned child before testing process death.
                assert_eq!(unsafe { libc::kill(pid as i32, libc::SIGCONT) }, 0);
                for _ in 0..20 { render(&mut effect, &mut worst); std::thread::sleep(Duration::from_micros(2667)); }
                // SAFETY: terminate only the isolated child of this test.
                assert_eq!(unsafe { libc::kill(pid as i32, libc::SIGKILL) }, 0);
                for block in 0..20 {
                    let last = render(&mut effect, &mut worst);
                    if block > 8 { assert_eq!(last.left, 0.25, "dead effect uses latency-matched dry input"); }
                    std::thread::sleep(Duration::from_micros(2667));
                }
                assert!(runtime.missed_blocks.load(Ordering::Relaxed) > 0);
                assert!(worst < Duration::from_millis(10), "callback waited for worker: {worst:?}");
                drop(effect);
                let join_start = std::time::Instant::now();
                runtime.bridge.join().unwrap();
                assert!(join_start.elapsed() < Duration::from_secs(2));
                eprintln!("normal shared entry {bundle:?}: PID {pid}, worst 128-frame callback {worst:?}, worker reaped");
                assert!(!PathBuf::from(format!("/proc/{pid}")).exists());
            }
        });
    }

    #[test]
    #[ignore = "paced capacity measurement with external fixture"]
    fn measure_paced_bridge_capacity() {
        let path = PathBuf::from(std::env::var_os("RUSTY_SOAK_BUNDLE").expect("bundle"));
        let class = std::env::var("RUSTY_SOAK_CLASS").unwrap_or_default();
        let instances: u32 = std::env::var("RUSTY_SOAK_INSTANCES").unwrap().parse().unwrap();
        let seconds: u64 = std::env::var("RUSTY_SOAK_SECONDS").unwrap().parse().unwrap();
        let delay: usize = std::env::var("RUSTY_SOAK_DELAY").unwrap().parse().unwrap();
        let force_pipe = std::env::var("RUSTY_SOAK_PIPE").is_ok_and(|value| value == "1");
        let mut builder = GraphBuilder::new(48000);
        builder.add_node(NodeSpec::master(MASTER_ID));
        let mut runtimes = Vec::new();
        let mut counters = Vec::new();
        for id in 1..=instances {
            let config = ClapLiveInsert {
                uid: u64::from(id), bundle: path.clone(), class_id: class.clone(),
                enabled: true, state: None, last_touched: None,
                            sidechain: None,
};
            let (mut effect, _, runtime) = prepare_live_plugin_with_transport(&config, 48000, false, false, force_pipe).unwrap();
            effect.set_bridge_delay_blocks(delay);
            let mut spec = NodeSpec::audio(id, Source::Tone { frequency_hz: 440.0, phase: 0.0 });
            spec.latency_samples = effect.declared_latency_samples();
            counters.push(effect.missed_counter());
            spec.effects.add_live(effect);
            builder.add_node(spec).route(id, MASTER_ID, 1.0 / instances as f32);
            runtimes.push(runtime);
        }
        let mut graph = builder.build().unwrap();
        let mut output = [StereoFrame::ZERO; LIVE_BLOCK];
        let start = std::time::Instant::now();
        let cpu = || {
            // SAFETY: zero initializes the output struct passed to getrusage.
            let mut r: libc::rusage = unsafe { std::mem::zeroed() };
            // SAFETY: r points to valid writable storage.
            assert_eq!(unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut r) }, 0);
            let sec = |t: libc::timeval| t.tv_sec as f64 + t.tv_usec as f64 / 1e6;
            sec(r.ru_utime) + sec(r.ru_stime)
        };
        let cpu_start = cpu();
        let mut worst = Duration::ZERO;
        let mut overruns = 0;
        let mut first_miss = None;
        let mut peak = 0.0_f32;
        let mut rendered = 0;
        let stop_on_miss = std::env::var("RUSTY_SOAK_STOP_ON_MISS").is_ok_and(|value| value == "1");
        for block in 0..seconds * 375 {
            rendered = block + 1;
            let deadline = start + Duration::from_nanos(block * 8_000_000 / 3);
            if let Some(wait) = deadline.checked_duration_since(std::time::Instant::now()) {
                std::thread::sleep(wait);
            }
            let now = std::time::Instant::now();
            graph.render_block(block * LIVE_BLOCK as u64, &mut output);
            worst = worst.max(now.elapsed());
            for frame in &output { peak = peak.max(frame.left.abs()).max(frame.right.abs()); }
            overruns += u64::from(start.elapsed() > Duration::from_nanos((block + 1) * 8_000_000 / 3));
            if first_miss.is_none() && counters.iter().any(|c| c.load(Ordering::Relaxed) != 0) {
                first_miss = Some(block);
                if stop_on_miss { break; }
            }
        }
        if first_miss.is_none() { assert!(peak > 0.001, "soak produced no audio"); }
        let misses: Vec<_> = counters.iter().map(|c| c.load(Ordering::Relaxed)).collect();
        eprintln!("soak {path:?} pipe={force_pipe} instances={instances} delay_blocks={delay} wall={:?} first_miss={first_miss:?} misses={misses:?} worst_callback={worst:?} schedule_overruns={overruns} host_cpu_seconds={:.6} rendered_blocks={rendered} peak={peak:.5}",start.elapsed(),cpu()-cpu_start);
        drop(graph);
        for runtime in runtimes { runtime.bridge.join().unwrap(); }
    }

    #[test]
    fn rejects_missing_clap_without_starting_child() {
        let config = ClapLiveInsert {
            uid: 0,
            bundle: PathBuf::from("/no/such/rustie-live-plugin.clap"),
            class_id: "example".into(),
            enabled: true,
            state: None,
            last_touched: None,
                    sidechain: None,
};
        assert!(prepare_live_clap(&config, 44_100).is_err());
    }

    #[test]
    fn worker_handshake_rejects_legacy_and_mismatched_versions_before_writing() {
        use std::io::Write;
        use std::os::unix::net::UnixStream;
        let timeout = Duration::from_secs(1);

        // Legacy unversioned readiness: b"R" + latency + tail (9 bytes).
        let (mut parent, mut worker) = UnixStream::pair().unwrap();
        let mut legacy = [0_u8; 9];
        legacy[0] = b'R';
        legacy[1..].copy_from_slice(
            &PluginTiming {
                latency: 10,
                tail: 20,
            }
            .encode(),
        );
        worker.write_all(&legacy).unwrap();
        let error = read_live_worker_ready(&mut parent, timeout).unwrap_err();
        assert!(error.contains("protocol marker mismatch"), "{error}");
        assert!(error.contains("legacy or incompatible worker"), "{error}");
        worker.set_nonblocking(true).unwrap();
        let mut probe = [0_u8; 1];
        assert!(
            matches!(std::io::Read::read(&mut worker, &mut probe), Err(ref e)
                if e.kind() == io::ErrorKind::WouldBlock),
            "app wrote to a rejected legacy worker"
        );

        // Same magic with an incompatible protocol version.
        let (mut parent, mut worker) = UnixStream::pair().unwrap();
        let mut wrong = daw_engine::live_plugin::encode_worker_ready(PluginTiming::default());
        wrong[4..8].copy_from_slice(&3_u32.to_le_bytes());
        worker.write_all(&wrong[..8]).unwrap();
        let error = read_live_worker_ready(&mut parent, timeout).unwrap_err();
        assert!(error.contains("version 3"), "{error}");
        assert!(error.contains("required version 5"), "{error}");
        worker.set_nonblocking(true).unwrap();
        assert!(
            matches!(std::io::Read::read(&mut worker, &mut probe), Err(ref e)
                if e.kind() == io::ErrorKind::WouldBlock),
            "app wrote to a version-mismatched worker"
        );

        // Matching version: the staged reader decodes the timing.
        let (mut parent, mut worker) = UnixStream::pair().unwrap();
        let timing = PluginTiming {
            latency: 17,
            tail: 4096,
        };
        worker
            .write_all(&daw_engine::live_plugin::encode_worker_ready(timing))
            .unwrap();
        assert_eq!(read_live_worker_ready(&mut parent, timeout), Ok(timing));
    }

    /// Compile the in-tree LV2 fixture bundle with the system compiler. `None`
    /// (with a printed reason) when the tools or the worker binary are absent.
    pub(super) fn lv2_fixture() -> Option<(PathBuf, PathBuf)> {
        static FIXTURE: std::sync::OnceLock<Option<(PathBuf, PathBuf)>> = std::sync::OnceLock::new();
        FIXTURE.get_or_init(build_lv2_fixture).clone()
    }

    fn build_lv2_fixture() -> Option<(PathBuf, PathBuf)> {
        let exe = std::env::current_exe().ok()?;
        let worker = exe
            .ancestors()
            .skip(1)
            .take(6)
            .map(|dir| dir.join("daw-plugin-host"))
            .find(|candidate| candidate.is_file());
        let Some(worker) = worker else {
            eprintln!("skipped: run `cargo test --workspace` to build the plug-in worker");
            return None;
        };
        let source = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../daw-plugin-host/tests/fixtures/05-lv2");
        let flags = Command::new("pkg-config")
            .args(["--cflags-only-I", "lv2"])
            .output()
            .ok()
            .filter(|out| out.status.success())?;
        let flags = String::from_utf8_lossy(&flags.stdout).into_owned();
        let root = std::env::temp_dir().join(format!("rusty-lv2-ui-{}", std::process::id()));
        let bundle = root.join("rusty-test.lv2");
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&bundle).unwrap();
        for name in ["fixture.ttl", "manifest.ttl"] {
            fs::copy(source.join("rusty-test.lv2").join(name), bundle.join(name)).unwrap();
        }
        for (src, out) in [
            ("fixture.c", "rusty-test.so"),
            ("stereo.c", "rusty-stereo.so"),
            ("filestate.c", "rusty-filestate.so"),
        ] {
            let status = Command::new(std::env::var_os("CC").unwrap_or_else(|| "cc".into()))
                .args(["-std=c11", "-O2", "-fPIC", "-shared", "-fvisibility=hidden"])
                .args(flags.split_whitespace())
                .arg(source.join(src))
                .arg("-o")
                .arg(bundle.join(out))
                .status()
                .ok()?;
            assert!(status.success(), "fixture {src} failed to compile");
        }
        // SAFETY: every test that sets these variables sets identical values.
        unsafe {
            std::env::set_var("RUSTY_PLUGIN_WORKER", &worker);
            std::env::set_var("LV2_PATH", &root);
        }
        Some((worker, bundle))
    }

    fn tone_graph_through(effect: LivePluginEffect) -> daw_engine::AudioGraph {
        let mut builder = GraphBuilder::new(48_000);
        let mut spec = NodeSpec::audio(
            9,
            Source::Tone {
                frequency_hz: 440.0,
                phase: 0.0,
            },
        );
        spec.effects.add_live(effect);
        builder
            .add_node(spec)
            .add_node(NodeSpec::master(MASTER_ID))
            .route(9, MASTER_ID, 1.0);
        builder.build().unwrap()
    }

    fn render_tone_through(effect: LivePluginEffect, frames: usize) -> Vec<f32> {
        let mut graph = tone_graph_through(effect);
        (0..frames).map(|frame| graph.render_frame(frame as u64).left).collect()
    }

    fn filestate_insert(bundle: &Path) -> ClapLiveInsert {
        ClapLiveInsert {
            uid: 0,
            bundle: bundle.to_path_buf(),
            class_id: "urn:rusty:test:lv2:filestate".into(),
            enabled: true,
            state: None,
            last_touched: None,
            sidechain: None,
        }
    }

    #[test]
    fn parameter_replay_waits_for_the_last_processed_block_before_save() {
        let (mut effect, mut worker) = live_plugin_pair();
        let control = effect.control();
        let bridge_control = control.clone();
        let delay = daw_engine::live_plugin::LIVE_DELAY / LIVE_BLOCK;
        effect.enable_offline_wait();
        effect.set_bridge_delay_blocks(delay);
        let values = (0..=daw_engine::plugin_params::LIVE_PARAM_CAPACITY as u32)
            .map(|id| (id, 0.25))
            .collect::<Vec<_>>();
        let last = values.last().unwrap().0;
        let bridge = std::thread::spawn(move || {
            let mut last_value = None;
            while !worker.stopped() {
                if let Some(block) = worker.recv() {
                    if let Some(param) = block.param_events().iter().find(|param| param.id == last) {
                        // Force the final audio reply to lag behind submission.
                        std::thread::sleep(Duration::from_millis(25));
                        if let Some(request) = bridge_control.take_state_request() {
                            bridge_control.deliver_state(request, Err("state overtook the final parameter block".into()));
                        }
                        last_value = Some(param.value);
                    }
                    assert!(worker.send(block));
                }
                if let Some(request) = bridge_control.take_state_request() {
                    let state = last_value.map(|value| value.to_le_bytes().to_vec())
                        .ok_or_else(|| "state overtook parameter replay".to_owned());
                    bridge_control.deliver_state(request, state);
                }
                std::thread::yield_now();
            }
        });
        let result = capture_after_parameter_replay(&mut effect, &control, delay, &values, Duration::from_secs(1));
        drop(effect);
        bridge.join().unwrap();
        assert_eq!(result.unwrap(), 0.25_f64.to_le_bytes());
    }

    /// Acceptance (brief 300): state saved through the production control path
    /// survives a cold reopen, and normal playback and offline export render
    /// the same samples through the real isolated worker.
    #[test]
    fn lv2_file_state_reopens_cold_and_export_matches_playback() {
        let Some((_worker, bundle)) = lv2_fixture() else {
            return;
        };
        // Session one: move the gain knob to 2.0 and save through the control path.
        let mut first = filestate_insert(&bundle);
        first.uid = 42;
        let (effect, control, runtime) = prepare_offline_plugin(&first, 48_000, false).unwrap();
        assert!(control.set_param(2, 0.5));
        use daw_engine::session::{SessionClock, SessionEnvelope, SessionLane, SessionLaunch, SessionVoice, TrackLaunch};
        let mut frames = vec![StereoFrame { left: 0.2, right: 0.2 }; 8_192];
        // The fixture changes an opaque file-backed polarity flag only
        // after the envelope has begun, independently of any control port.
        frames[4_200] = StereoFrame { left: 0.95, right: 0.95 };
        let mut node = NodeSpec::audio(9, Source::Samples { frames: frames.into(), start_frame: 0 });
        node.effects.add_live(effect);
        let clip = Clip {
            id: 8, start: MusicalTime::ZERO, duration: MusicalTime::from_ticks(PPQ),
            kind: ClipKind::Midi(MidiClip::default()), scale_override: None,
            envelopes: Vec::new(), groove: None, color: None, session_capture: None, take_id: None,
        };
        let mut lane = AutomationLane::new(AutomationTarget::PluginParam { insert_uid: 42, param_id: 2 });
        lane.set_point(MusicalTime::ZERO, 0.0);
        let voice = SessionVoice::new(&clip).with_envelopes(vec![SessionEnvelope::new(
            9, AutomationParam::Plugin { insert: 42, param: 2 },
            daw_core::ClipEnvelope { lane, loop_ticks: None },
        )]);
        let clock = Arc::new(SessionClock::new(&daw_core::TempoMap::default(), 48_000).unwrap());
        node.session = Some(SessionLane::new(clock, 0, vec![voice], None));
        let mut builder = GraphBuilder::new(48_000);
        builder.add_node(node).add_node(NodeSpec::master(MASTER_ID)).route(9, MASTER_ID, 1.0);
        // The Session clip drives the authoritative worker's gain to zero.
        // Project state must still capture manually selected gain 2.0.
        let (mut driver, mut engine) = daw_engine::create_engine(builder.build().unwrap());
        driver.immediate(EngineCommand::Play).unwrap();
        let mut scratch = vec![0.0; 8_192];
        engine.process_interleaved(&mut scratch, 2);
        let mut launch = SessionLaunch::new(0);
        launch.tracks[0] = TrackLaunch::Clip(8);
        driver.launch_session(launch).unwrap();
        engine.process_interleaved(&mut scratch, 2);
        assert!(control.has_session_automation());
        assert!(scratch[4_096..].iter().all(|sample| sample.abs() < 0.0001));
        let bytes = capture_project_insert_state(
            &first, 48_000, &control, daw_core::plugin_state::FORMAT_LV2, &runtime.class_id, false,
        ).unwrap();
        drop(engine);
        drop(driver);
        assert!(bytes.starts_with(b"RLV3"), "state is URI keyed");
        let blob = daw_core::plugin_state::PluginStateBlob::from_bytes(
            daw_core::plugin_state::FORMAT_LV2,
            runtime.class_id.clone(),
            48_000,
            &bytes,
        )
        .unwrap();
        runtime.bridge.join().unwrap();

        // Session two: a new worker process restores it; the knob default is 1.0.
        let mut reopened = filestate_insert(&bundle);
        reopened.state = Some(blob);
        let (mut live, live_control, live_runtime) =
            prepare_live_plugin(&reopened, 48_000, false, false).unwrap();
        // The normal entry keeps its deadline path; give the synthetic render
        // the bounded wait the other bridge tests use.
        live.enable_offline_wait();
        let (export, _, export_runtime) = prepare_offline_plugin(&reopened, 48_000, false).unwrap();
        let delay = live_runtime.bridge_delay_blocks * LIVE_BLOCK;
        let frames = delay + 8 * LIVE_BLOCK;
        let playback = render_tone_through(live, frames);
        let exported = render_tone_through(export, frames);
        drop(live_control);
        let export_delay = export_runtime.bridge_delay_blocks * LIVE_BLOCK;
        live_runtime.bridge.join().unwrap();
        export_runtime.bridge.join().unwrap();

        // Reference tone without any plug-in.
        let mut builder = GraphBuilder::new(48_000);
        builder
            .add_node(NodeSpec::audio(
                9,
                Source::Tone {
                    frequency_hz: 440.0,
                    phase: 0.0,
                },
            ))
            .add_node(NodeSpec::master(MASTER_ID))
            .route(9, MASTER_ID, 1.0);
        let mut graph = builder.build().unwrap();
        let tone: Vec<f32> = (0..frames).map(|f| graph.render_frame(f as u64).left).collect();
        assert_eq!(playback.len(), exported.len());
        for n in 0..frames - delay.max(export_delay) {
            assert!(
                (playback[n + delay] + 2.0 * tone[n]).abs() < 1e-5,
                "saved manual gain and live polarity did not both apply at {n}: {} vs {}",
                playback[n + delay],
                -2.0 * tone[n]
            );
            assert!(
                (exported[n + export_delay] + 2.0 * tone[n]).abs() < 1e-5,
                "export differs from the restored gain at {n}"
            );
        }
        let peak = |samples: &[f32]| samples.iter().fold(0.0_f32, |peak, s| peak.max(s.abs()));
        let checked = frames - delay.max(export_delay);
        assert!(peak(&tone[..checked]) > 0.01, "reference tone is silent");
        assert!(
            (peak(&playback) - 2.0 * peak(&tone[..checked])).abs() < 1e-4,
            "restored gain missing from playback peak"
        );
        assert!((peak(&exported) - peak(&playback)).abs() < 1e-6);
    }

    /// Opt-in, installed plug-ins: the export path and normal playback must
    /// give the same samples for a real LV2 effect, with no fallback block.
    fn assert_real_lv2_export_matches_playback(bundle: &str, uri: &str) {
        let bundle = PathBuf::from(bundle);
        let insert = ClapLiveInsert {
            uid: 0,
            bundle: bundle.clone(),
            class_id: uri.into(),
            enabled: true,
            state: None,
            last_touched: None,
            sidechain: None,
        };
        let (mut live, _live_control, live_runtime) =
            prepare_live_plugin(&insert, 48_000, false, false).unwrap();
        live.enable_offline_wait();
        let live_missed = live.missed_counter();
        let (export, _export_control, export_runtime) =
            prepare_offline_plugin(&insert, 48_000, false).unwrap();
        let export_missed = export.missed_counter();
        let delay = live_runtime.bridge_delay_blocks * LIVE_BLOCK;
        let export_delay = export_runtime.bridge_delay_blocks * LIVE_BLOCK;
        let frames = delay.max(export_delay) + 48_000;
        let playback = render_tone_through(live, frames);
        let exported = render_tone_through(export, frames);
        live_runtime.bridge.join().unwrap();
        export_runtime.bridge.join().unwrap();
        assert_eq!(live_missed.load(Ordering::Relaxed), 0, "playback fell back");
        assert_eq!(export_missed.load(Ordering::Relaxed), 0, "export fell back");
        let peak = playback.iter().fold(0.0_f32, |p, s| p.max(s.abs()));
        assert!(peak > 0.001, "{uri} produced peak {peak}");
        let worst = (0..frames - delay.max(export_delay))
            .map(|n| (playback[n + delay] - exported[n + export_delay]).abs())
            .fold(0.0_f32, f32::max);
        eprintln!("{uri}: peak {peak:.5}, worst playback-vs-export difference {worst:e}");
        assert!(worst < 1e-5, "export differs from playback by {worst}");
    }

    #[test]
    #[ignore = "requires installed lsp-plugins LV2 and the built daw-plugin-host (RUSTY_PLUGIN_WORKER)"]
    fn real_lsp_lv2_compressor_export_matches_playback() {
        assert_real_lv2_export_matches_playback(
            "/usr/lib/lv2/lsp-plugins.lv2",
            "http://lsp-plug.in/plugins/lv2/compressor_stereo",
        );
    }

    #[test]
    #[ignore = "requires installed x42-plugins LV2 and the built daw-plugin-host (RUSTY_PLUGIN_WORKER)"]
    fn real_x42_dpl_lv2_limiter_export_matches_playback() {
        assert_real_lv2_export_matches_playback(
            "/usr/lib/lv2/dpl.lv2",
            "http://gareus.org/oss/lv2/dpl#stereo",
        );
    }

    #[test]
    fn native_state_rejects_another_plugins_identity_before_worker_spawn() {
        use daw_core::plugin_state::{FORMAT_CLAP, FORMAT_VST3, PluginStateBlob};
        let mut insert = ClapLiveInsert {
            uid: 0,
            bundle: PathBuf::from("/not/a/real/plugin.clap"),
            class_id: "our.class".to_owned(),
            enabled: true,
            state: Some(
                PluginStateBlob::from_bytes(FORMAT_CLAP, "foreign.class", 44_100, b"state")
                    .unwrap(),
            ),
            last_touched: None,
                    sidechain: None,
};
        let mismatch = decode_state_for_insert(&insert, FORMAT_CLAP).unwrap_err();
        assert_eq!(mismatch, "saved state belongs to a different plug-in");
        assert!(!mismatch.contains("foreign.class"));
        assert!(decode_state_for_insert(&insert, FORMAT_VST3).is_err());

        insert.state.as_mut().unwrap().plugin_uid = "our.class".to_owned();
        assert_eq!(
            decode_state_for_insert(&insert, FORMAT_CLAP).unwrap(),
            Some(b"state".to_vec())
        );

        // Old blobs without a UID remain accepted when the bytes are valid.
        insert.state.as_mut().unwrap().plugin_uid.clear();
        assert_eq!(
            decode_state_for_insert(&insert, FORMAT_CLAP).unwrap(),
            Some(b"state".to_vec())
        );
        insert.state.as_mut().unwrap().data_hex = "definitely-not-hex".into();
        assert!(decode_state_for_insert(&insert, FORMAT_CLAP).is_err());

        insert.state = None;
        assert!(decode_state_for_insert(&insert, FORMAT_CLAP).unwrap().is_none());
    }

    #[test]
    #[ignore = "requires /usr/lib/clap/lsp-plugins.clap and the built daw-plugin-host"]
    fn real_lsp_clap_limiter_processes_non_realtime_without_fallback() {
        run_real_offline_plugin(
            ClapLiveInsert {
                uid: 0,
                bundle: PathBuf::from("/usr/lib/clap/lsp-plugins.clap"),
                class_id: "in.lsp-plug.limiter_stereo".into(),
                enabled: true,
                state: None,
                last_touched: None,
                            sidechain: None,
},
            false,
        );
    }

    #[test]
    #[ignore = "requires an official Surge XT CLAP fixture in RUSTIE_SURGE_CLAP"]
    fn real_surge_xt_clap_instrument_processes_non_realtime_without_fallback() {
        let bundle = std::env::var_os("RUSTIE_SURGE_CLAP")
            .map(PathBuf::from)
            .expect("RUSTIE_SURGE_CLAP must name the official Surge XT.clap bundle");
        let class_id = std::env::var("RUSTIE_SURGE_CLAP_CLASS")
            .unwrap_or_else(|_| "org.surge-synth-team.surge-xt".into());
        run_real_offline_plugin(
            ClapLiveInsert {
                uid: 0,
                bundle,
                class_id,
                enabled: true,
                state: None,
                last_touched: None,
                            sidechain: None,
},
            true,
        );
    }

    #[test]
    #[ignore = "requires an official Surge XT VST3 fixture in RUSTIE_SURGE_VST3"]
    fn real_surge_xt_vst3_instrument_processes_non_realtime_without_fallback() {
        let bundle = std::env::var_os("RUSTIE_SURGE_VST3")
            .map(PathBuf::from)
            .expect("RUSTIE_SURGE_VST3 must name the official Surge XT.vst3 bundle");
        let class_id = std::env::var("RUSTIE_SURGE_VST3_CLASS")
            .unwrap_or_else(|_| "ABCDEF019182FAEB566D624153675854".into());
        run_real_offline_plugin(
            ClapLiveInsert {
                uid: 0,
                bundle,
                class_id,
                enabled: true,
                state: None,
                last_touched: None,
                            sidechain: None,
},
            true,
        );
    }
}

/// Safe device-free end-to-end performance probe of the actual isolated live
/// CLAP/VST3 worker + bounded graph bridge. This does NOT produce speaker sound.
pub(crate) fn probe_live_clap(path: &Path, class_id: &str, rate: u32) -> Result<(), String> {
    let binding = ClapLiveInsert {
        uid: 0,
        bundle: path.to_path_buf(),
        class_id: class_id.into(),
        enabled: true,
        state: None,
        last_touched: None,
            sidechain: None,
};
    let (effect, control, runtime) = prepare_live_clap(&binding, rate)?;
    let missed = effect.missed_counter();
    let reported_latency = control.latency_samples() as usize;
    let mut builder = GraphBuilder::new(rate);
    let mut generator = NodeSpec::audio(
        9,
        Source::Tone { frequency_hz: 440.0, phase: 0.0 }
    );
    generator.effects.add_live(effect);
    let bridge_delay = runtime.bridge_delay_blocks * LIVE_BLOCK;
    generator.latency_samples = bridge_delay + reported_latency;
    builder.add_node(generator).add_node(NodeSpec::master(MASTER_ID));
    builder.route(9, MASTER_ID, 1.0);
    let mut graph = builder.build().map_err(|e| format!("Live CLAP graph: {e:?}"))?;
    let blocks = 400_u64;
    let frames_per_block = LIVE_BLOCK as u64;
    let block_time = Duration::from_secs_f64(frames_per_block as f64 / f64::from(rate));
    let mut peak = 0.0_f32;
    for block in 0..blocks {
        let started = std::time::Instant::now();
        for frame in block * frames_per_block..(block + 1) * frames_per_block {
            let output = graph.render_frame(frame);
            peak = peak.max(output.left.abs()).max(output.right.abs());
        }
        if let Some(rest) = block_time.checked_sub(started.elapsed()) {
            std::thread::sleep(rest);
        }
    }
    let deadline_misses = missed.load(Ordering::Relaxed);
    println!("Live plugin graph probe: {blocks} blocks, {rate} Hz, peak {peak:.5}, dry fallback blocks {deadline_misses}, bridge latency {} samples, plugin-reported latency {reported_latency} samples", bridge_delay);
    if peak < 0.001 {
        return Err("Live plugin graph generated no nonzero samples".into());
    }
    if deadline_misses > blocks / 2 {
        return Err(format!("Too many late plugin effect blocks: {deadline_misses}/{blocks}; plugin not reliable enough for live use"));
    }
    Ok(())
}


/// Synthetic scheduled MIDI performance through the real isolated CLAP instrument.
/// Headless: verifies output from the MIDI graph without touching any sound device.
pub(crate) fn probe_live_clap_instrument(path: &Path, class_id: &str, rate: u32) -> Result<(), String> {
    let binding = ClapLiveInsert {
        uid: 0,
        bundle: path.to_path_buf(),
        class_id: class_id.into(),
        enabled: true,
        state: None,
        last_touched: None,
            sidechain: None,
};
    let (instrument, control, runtime) = prepare_live_instrument(&binding, rate)?;
    let misses = instrument.missed_counter();
    let reported_latency = control.latency_samples() as usize;
    let mut builder = GraphBuilder::new(rate);
    let mut spec = NodeSpec::midi(9);
    spec.source = Source::Silence;
    spec.effects.add_live(instrument);
    let bridge_delay = runtime.bridge_delay_blocks * LIVE_BLOCK;
    spec.latency_samples = bridge_delay + reported_latency;
    builder.add_node(spec).add_node(NodeSpec::master(MASTER_ID));
    builder.route(9, MASTER_ID, 1.0);
    let mut graph = builder.build().map_err(|e| format!("CLAP instrument graph: {e:?}"))?;
    let mut performance = [
        (17, LiveMidiMessage::NoteOn(60, 105)),
        (rate as u64 / 4, LiveMidiMessage::Sustain(127)),
        (rate as u64 / 3, LiveMidiMessage::PitchBend(12_288)),
        (rate as u64 / 2, LiveMidiMessage::NoteOff(60)),
        (rate as u64 * 3 / 4, LiveMidiMessage::Sustain(0)),
        (rate as u64, LiveMidiMessage::Panic),
    ].into_iter().peekable();
    let blocks = 550_u64;
    let block_time = Duration::from_secs_f64(LIVE_BLOCK as f64 / f64::from(rate));
    let mut peak = 0.0_f32;
    for block in 0..blocks {
        let started = std::time::Instant::now();
        for offset in 0..LIVE_BLOCK {
            let frame = block * LIVE_BLOCK as u64 + offset as u64;
            if let Some((_, message)) = performance.next_if(|(at, _)| *at == frame) {
                graph.live_midi(9, 0, message);
            }
            let output = graph.render_frame(frame);
            peak = peak.max(output.left.abs()).max(output.right.abs());
        }
        if let Some(rest) = block_time.checked_sub(started.elapsed()) {
            std::thread::sleep(rest);
        }
    }
    let missed = misses.load(Ordering::Relaxed);
    println!("Live MIDI instrument graph: {blocks} blocks, {rate} Hz, peak {peak:.5}, missed blocks {missed}, bridge latency {} samples, plugin-reported latency {reported_latency} samples", bridge_delay);
    if peak < 0.002 { return Err("Realtime CLAP MIDI instrument produced no sound".into()); }
    if missed > blocks / 2 {
        return Err(format!("Realtime CLAP instrument missed {missed}/{blocks} blocks"));
    }
    Ok(())
}


#[cfg(test)]
mod live_worker_pipe_safety_tests {
    use super::*;
    #[test]
    fn full_unread_child_pipe_times_out_without_blocking_thread() {
        let mut child = Command::new("sh").arg("-c").arg("sleep 3")
            .stdin(Stdio::piped()).spawn().expect("spawn unread pipe");
        let mut input = child.stdin.take().unwrap();
        let flags = unsafe { libc::fcntl(input.as_raw_fd(), libc::F_GETFL) };
        assert!(flags >= 0);
        assert!(unsafe { libc::fcntl(input.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK) } >= 0);
        let data = vec![0u8; 1024 * 1024];
        let start = std::time::Instant::now();
        assert!(!write_live_block(&mut input, &data, Duration::from_millis(100)));
        assert!(start.elapsed() < Duration::from_secs(2));
        let _ = child.kill();
        let _ = child.wait();
    }
}
