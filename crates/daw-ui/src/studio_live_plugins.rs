// SPDX-License-Identifier: GPL-3.0-or-later
// Experimental realtime CLAP audio insert, isolated from the DAW's callback.
// Audio thread only exchanges fixed-size blocks over lock-free SPSC rings.
// Blocking child-process pipes are exclusively owned by this worker thread.

use super::*;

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
            fd: input.as_raw_fd(),
            events: libc::POLLOUT,
            revents: 0,
        };
        let millis = remaining.as_millis().clamp(1, i32::MAX as u128) as i32;
        // SAFETY: only polls our owned child stdin file descriptor.
        let ready = unsafe { libc::poll(&mut descriptor, 1, millis) };
        if ready < 0 {
            if io::Error::last_os_error().kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return false;
        }
        if ready == 0 || descriptor.revents & libc::POLLOUT == 0 {
            return false;
        }
        match std::io::Write::write(input, &bytes[sent..]) {
            Ok(0) => return false,
            Ok(count) => sent += count,
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                ) =>
            {
                continue;
            }
            Err(_) => return false,
        }
    }
    true
}

/// The audio of a worker's reply. A broken or hostile plug-in never hands
/// NaN or infinity to the mix.
fn decode_reply_audio(bytes: &[u8], frames: &mut [StereoFrame; LIVE_BLOCK]) {
    let sample = |bytes: &[u8]| {
        let value = f32::from_le_bytes(bytes.try_into().expect("four bytes"));
        if value.is_finite() { value } else { 0.0 }
    };
    for (frame, encoded) in frames.iter_mut().zip(bytes.chunks_exact(8)) {
        frame.left = sample(&encoded[..4]);
        frame.right = sample(&encoded[4..]);
    }
}

/// Read an entire audio block with one absolute deadline. A plugin might
/// write only some bytes and freeze: poll+read_exact would wait forever.
/// The stdout pipe must be nonblocking before calling this function.
fn read_live_block<R: Read + AsRawFd>(output: &mut R, bytes: &mut [u8], timeout: Duration) -> bool {
    let started = std::time::Instant::now();
    let mut filled = 0usize;
    while filled < bytes.len() {
        let Some(remaining) = timeout.checked_sub(started.elapsed()) else {
            return false;
        };
        let millis = remaining.as_millis().clamp(1, i32::MAX as u128) as i32;
        let mut descriptor = libc::pollfd {
            fd: output.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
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
            Err(e)
                if e.kind() == io::ErrorKind::Interrupted
                    || e.kind() == io::ErrorKind::WouldBlock =>
            {
                continue;
            }
            Err(_) => return false,
        }
    }
    true
}

use daw_engine::plugin_state_parts::IncomingState;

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
fn read_plugin_timing<R: Read + AsRawFd>(
    output: &mut R,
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
fn read_sized_message<R: Read + AsRawFd>(
    output: &mut R,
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

/// How long a worker that plays no export may take to answer a control
/// packet. A parked plug-in that asked for a block gets it then, and that
/// block can take as long as the first one of a stream.
const CONTROL_REPLY: Duration = Duration::from_millis(2_500);

/// The save under way on one worker. Only one can be. Its ID outlives a
/// caller that timed out, so a late reply cannot complete a later save.
struct PendingState {
    id: u64,
    claimed_at: std::time::Instant,
    state: IncomingState,
}

impl PendingState {
    fn new(id: u64) -> Self {
        Self {
            id,
            claimed_at: std::time::Instant::now(),
            state: IncomingState::default(),
        }
    }

    fn poll_after(&self) -> Duration {
        // A slow plug-in may still be saving on its main thread. Let it
        // finish, but poll less often once a project save has likely given up.
        if self.claimed_at.elapsed() >= STATE_TIMEOUT {
            Duration::from_millis(100)
        } else {
            Duration::from_millis(5)
        }
    }
}

fn claim_state_request(control: &LivePluginControl, pending: &mut Option<PendingState>) -> bool {
    if pending.is_some() {
        return false;
    }
    *pending = control.take_state_request().map(PendingState::new);
    pending.is_some()
}

/// Whether an idle worker is due a control packet for a save: at once for a
/// new request and between parts, now and then while the plug-in is saving.
fn state_due(
    pending: &Option<PendingState>,
    control: &LivePluginControl,
    last_exchange: std::time::Instant,
) -> bool {
    match pending {
        Some(save) => save.state.started() || last_exchange.elapsed() >= save.poll_after(),
        None => control.state_request_pending(),
    }
}

fn answer_state(
    control: &LivePluginControl,
    pending: &mut Option<PendingState>,
    answer: Result<Vec<u8>, String>,
) {
    if let Some(save) = pending.take() {
        control.deliver_state(save.id, answer);
    }
}

/// After the first part, the worker sends the next part with every reply.
fn state_reply_follows(
    control: &LivePluginControl,
    pending: &mut Option<PendingState>,
    has_state: bool,
) -> bool {
    if !has_state && pending.as_ref().is_some_and(|save| save.state.started()) {
        answer_state(
            control,
            pending,
            Err("plugin state continuation is missing".into()),
        );
        return false;
    }
    true
}

/// Read one part of a state. Returns the answer once it is complete. False
/// when the frame is broken: later messages cannot be told from the rest of
/// it, so the stream ends.
fn read_state_part<R: Read + AsRawFd>(
    output: &mut R,
    pending: &mut Option<PendingState>,
    timeout: Duration,
) -> (bool, Option<Result<Vec<u8>, String>>) {
    let Some(save) = pending.as_mut() else {
        return (false, None);
    };
    let mut left = [0_u8; 4];
    let part = if !read_live_block(output, &mut left, timeout) {
        Err("plugin state length was truncated".to_owned())
    } else {
        match save.state.part_len(u32::from_le_bytes(left)) {
            Ok(len) if read_live_block(output, save.state.room(len), timeout) => {
                Ok(save.state.take_whole())
            }
            Ok(_) => Err("plugin state payload was truncated".to_owned()),
            Err(error) => Err(error),
        }
    };
    (part.is_ok(), part.transpose())
}

fn read_param_replacement<R: Read + AsRawFd>(
    output: &mut R,
    control: &LivePluginControl,
    timeout: Duration,
) -> bool {
    let Some(list) = read_sized_message(output, MAX_PARAM_LIST_BYTES, timeout)
        .and_then(|bytes| decode_param_list(&bytes).ok())
    else {
        return false;
    };
    control.load_params(list);
    true
}

fn read_reply_trailers<R: Read + AsRawFd>(
    output: &mut R,
    status: u8,
    control: &LivePluginControl,
    timeout: Duration,
    pending_state: &mut Option<PendingState>,
) -> bool {
    if !state_reply_follows(control, pending_state, status & 0x03 != 0) {
        return false;
    }
    if status & daw_engine::plugin_params::STATUS_PARAM_LIST != 0
        && !read_param_replacement(output, control, timeout)
    {
        return false;
    }
    let (whole_frame, answer) = if status & 0x01 != 0 {
        read_state_part(output, pending_state, Duration::from_millis(1_000))
    } else if status & 0x02 != 0 {
        let error = "plugin worker could not save native state";
        (true, Some(Err(error.into())))
    } else {
        (true, None)
    };
    // The report first: its values are not newer than the state, and whoever
    // waits for the state must know them.
    let whole_frame = whole_frame && read_report_and_notices(output, status, control, timeout);
    if let Some(answer) = answer {
        answer_state(control, pending_state, answer);
    }
    whole_frame
}

fn read_report_and_notices<R: Read + AsRawFd>(
    output: &mut R,
    status: u8,
    control: &LivePluginControl,
    timeout: Duration,
) -> bool {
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

fn read_editor_notices<R: Read + AsRawFd>(
    output: &mut R,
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

static LIVE_STATE_FILE_COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Write a saved state blob to a private temporary file for the child to load
/// at startup. The child reads it before announcing readiness, so the parent
/// removes the file immediately afterwards. It is not synced to the disk: it
/// means nothing after a crash, and Play would wait seconds on a busy disk.
/// Never called from the audio thread.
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
        .map_err(|e| format!("write plugin state tempfile: {e}"));
    drop(file);
    if let Err(err) = result {
        let _ = fs::remove_file(&path);
        return Err(err);
    }
    Ok(path)
}

pub(super) struct LivePluginRuntime {
    pub(super) bridge: std::thread::JoinHandle<()>,
    pub(super) missed_blocks: Arc<std::sync::atomic::AtomicU64>,
    pub(super) class_id: String,
    /// The insert this worker was started for, and the class it asked for: the
    /// worker may answer with a more exact `class_id`. See `serves`.
    pub(super) uid: u64,
    pub(super) asked_class: String,
    /// The saved state in the project that this worker continues from. It
    /// differs from the insert's when undo or a preset replaced that state.
    pub(super) continues: std::cell::RefCell<Option<daw_core::plugin_state::PluginStateBlob>>,
    /// Values set by hand that the project's state may lack.
    pub(super) hand_set: std::cell::RefCell<HandSet>,
    /// Control side of this bridge: state capture, parameter table, latency.
    pub(super) control: LivePluginControl,
    /// Stable running-worker identity (`live_adoption_key`). A graph edit
    /// whose insert keeps this key adopts the running worker and bridge
    /// instead of respawning them.
    pub(super) adoption_key: u64,
    /// `plugin_identity` of the insert this worker was started for.
    pub(super) identity: u64,
    pub(super) bridge_delay_blocks: usize,
    /// Child process id, for diagnostics, the soak harness and crash tests.
    pub(super) pid: Arc<std::sync::atomic::AtomicU32>,
    pub(super) bundle: PathBuf,
    pub(super) failure: Arc<std::sync::OnceLock<String>>,
    pub(super) failure_reported: bool,
    /// Its worker was started with limits on.
    pub(super) limited: bool,
    /// Track (or group) the insert lives on, for offline failure reports
    /// and span lookups, plus its chain slot.
    pub(super) track: u64,
    pub(super) slot: usize,
    pub(super) rack_uid: Option<u64>,
    pub(super) rack_worker: u64,
    pub(super) instrument: bool,
}

impl LivePluginRuntime {
    /// Whether this worker runs `insert` of `track`. The project can change
    /// while the graph still plays the previous one.
    pub(super) fn serves(&self, track: u64, insert: &ClapLiveInsert) -> bool {
        self.track == track
            && self.uid == insert.uid
            && self.bundle == insert.bundle
            && (insert.class_id == self.class_id || insert.class_id == self.asked_class)
    }
}

/// The worker that answers for an insert: its state, values and card. This is
/// the only way from the project to a running worker. `controls` is by track
/// and insert uid, because an index means another insert after an edit.
pub(super) fn running_insert<'a>(
    runtimes: &'a HashMap<u64, LivePluginRuntime>,
    controls: &HashMap<(u64, u64), u64>,
    track: u64,
    insert: &ClapLiveInsert,
) -> Option<&'a LivePluginRuntime> {
    runtimes
        .get(controls.get(&(track, insert.uid))?)
        .filter(|runtime| runtime.serves(track, insert))
}

/// A stable identity for a running live worker: everything that must stay
/// the same for an edit to adopt the worker instead of respawning it —
/// the insert's [`ClapLiveInsert::runtime_key`] (track, chain place, bundle,
/// class) and uid, its role, the node it renders in (a Session track's monitor and lane are
/// separate instances) and the sample rate the child was opened at.
pub(crate) fn live_adoption_key(
    insert: &ClapLiveInsert,
    track: u64,
    index: usize,
    node_id: u32,
    instrument: bool,
    rate: u32,
) -> u64 {
    let base = insert.runtime_key(track, index);
    // Second FNV-1a round folds the rest in without clashing
    // with `runtime_key` values themselves.
    let mut hash = 0x6c69_7665_5f6b_6579_u64; // "live_key"
    for value in [
        base,
        insert.uid,
        u64::from(node_id),
        u64::from(instrument),
        u64::from(rate),
        u64::from(plugin_limits_on()),
    ] {
        for byte in value.to_le_bytes() {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x0100_0000_01b3);
        }
    }
    hash
}

pub(super) fn rack_live_adoption_key(
    insert: &ClapLiveInsert,
    track: u64,
    node: u32,
    rate: u32,
    instrument: bool,
) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    (
        track,
        insert.uid,
        &insert.bundle,
        &insert.class_id,
        node,
        rate,
        instrument,
        plugin_limits_on(),
    )
        .hash(&mut hash);
    hash.finish()
}

/// A silent stand-in for an insert whose running worker will be adopted at
/// the next live swap. Its bridge half is discarded: at adoption the old
/// graph's live effect (same key) moves in and this one takes its place in
/// the old graph, where it repeats the running plug-in's delay and sound
/// until that graph is freed. Before adoption it renders the same
/// silence-then-dry fallback as any workerless bridge, so a swap that never
/// happens cannot crash.
pub(crate) fn live_adoption_placeholder(
    key: u64,
    insert_uid: u64,
    latency: u32,
    bridge_delay_blocks: usize,
) -> LivePluginEffect {
    let (mut effect, worker) = live_plugin_pair();
    effect.set_bridge_delay_blocks(bridge_delay_blocks);
    worker.control().set_reported_latency(latency, 0);
    drop(worker);
    effect.set_runtime_key(key);
    effect.set_key(insert_uid);
    effect
}

pub(super) fn prepare_live_clap(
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

pub(super) fn prepare_offline_plugin(
    insert: &ClapLiveInsert,
    rate: u32,
    instrument: bool,
) -> Result<(LivePluginEffect, LivePluginControl, LivePluginRuntime), String> {
    prepare_live_plugin(insert, rate, instrument, true)
}

/// An offline plug-in with `values` that the insert's state does not hold. It has
/// every one of them before its first sample, or it does not start. It starts
/// from a state with them, as it would from a saved song: many plug-ins glide to
/// a value that reaches them while they play, and automation must come after it.
pub(super) fn prepare_offline_plugin_with(
    insert: &ClapLiveInsert,
    rate: u32,
    instrument: bool,
    values: &[(u32, f64)],
) -> Result<(LivePluginEffect, LivePluginControl, LivePluginRuntime), PluginActivationFailure> {
    let start = |insert: &ClapLiveInsert| {
        let limits = plugin_limits_on();
        prepare_live_plugin_with_transport(insert, rate, instrument, true, false, limits)
    };
    let (mut effect, control, runtime) = start(insert)?;
    if values.is_empty() {
        return Ok((effect, control, runtime));
    }
    let delay = runtime.bridge_delay_blocks;
    let bytes =
        capture_after_parameter_replay(&mut effect, &control, delay, values, STATE_TIMEOUT)?;
    if bytes.is_empty() {
        // It keeps no state. It goes on with the values it has just taken.
        effect.reset();
        return Ok((effect, control, runtime));
    }
    let mut insert = insert.clone();
    insert.class_id.clone_from(&runtime.class_id);
    insert.state = state_blob(&insert.bundle, &insert.class_id, rate, &bytes)?;
    drop(effect);
    start(&insert)
}

fn state_format(bundle: &Path) -> &'static str {
    match bundle.extension().and_then(|ext| ext.to_str()) {
        Some("vst3") => daw_core::plugin_state::FORMAT_VST3,
        Some("lv2") => daw_core::plugin_state::FORMAT_LV2,
        _ => daw_core::plugin_state::FORMAT_CLAP,
    }
}

/// What a plug-in handed over, as the project keeps it. None when it keeps none.
fn state_blob(
    bundle: &Path,
    class_id: &str,
    rate: u32,
    bytes: &[u8],
) -> Result<Option<daw_core::plugin_state::PluginStateBlob>, String> {
    (!bytes.is_empty())
        .then(|| {
            daw_core::plugin_state::PluginStateBlob::from_bytes(
                state_format(bundle),
                class_id.to_owned(),
                rate,
                bytes,
            )
        })
        .transpose()
}

/// With Session automation the state needs a second worker, which can take
/// seconds to start. Without a current policy that is an error instead.
pub(super) fn capture_running_insert(
    insert: &mut ClapLiveInsert,
    rate: u32,
    runtime: &LivePluginRuntime,
    replay: Option<&PluginManager>,
) -> Result<(), String> {
    if runtime.bridge.is_finished() {
        return Err("worker stopped".into());
    }
    let control = &runtime.control;
    control.take_params_dirty();
    let bytes = control.capture_state(STATE_TIMEOUT)?;
    store_plugin_snapshot(
        insert,
        rate,
        control,
        &runtime.class_id,
        runtime.instrument,
        bytes,
        |bundle| {
            replay
                .ok_or("a session clip moves the plug-in")?
                .check_replay(bundle)
        },
    )
}

pub(super) fn store_plugin_snapshot(
    insert: &mut ClapLiveInsert,
    rate: u32,
    control: &LivePluginControl,
    class_id: &str,
    instrument: bool,
    bytes: Vec<u8>,
    check: impl FnOnce(&Path) -> Result<(), String>,
) -> Result<(), String> {
    // Only the Session path can start another worker. Check after the
    // opaque state arrived: permission may have changed during the wait.
    let bytes = if control.has_session_automation() {
        check(&insert.bundle)?;
        capture_project_insert_state(insert, rate, control, class_id, instrument, bytes)?
    } else {
        bytes
    };
    let state = state_blob(&insert.bundle, class_id, rate, &bytes)?;
    class_id.clone_into(&mut insert.class_id);
    // The same state again keeps sharing the text undo and saves hold.
    if insert.state != state {
        insert.state = state;
    }
    Ok(())
}

pub(super) const STATE_TIMEOUT: Duration = Duration::from_millis(1_200);

/// Session automation can temporarily control the same worker as the audio
/// insert. Serialize its latest manual values in an isolated offline worker
/// initialized with the freshly captured opaque state. A live modulation value can
/// never become the manual baseline through a project save.
fn capture_project_insert_state(
    insert: &ClapLiveInsert,
    rate: u32,
    live: &LivePluginControl,
    class_id: &str,
    instrument: bool,
    opaque: Vec<u8>,
) -> Result<Vec<u8>, String> {
    let timeout = STATE_TIMEOUT;

    let values = live.manual_parameter_values()?;
    if values.is_empty() {
        return Ok(opaque);
    }
    let mut snapshot = insert.clone();
    snapshot.class_id = class_id.to_owned();
    snapshot.state = state_blob(&insert.bundle, class_id, rate, &opaque)?;
    let (mut effect, control, runtime) = prepare_offline_plugin(&snapshot, rate, instrument)?;
    capture_after_parameter_replay(
        &mut effect,
        &control,
        runtime.bridge_delay_blocks,
        &values,
        timeout,
    )
}

pub(super) fn capture_after_parameter_replay(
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

/// Read a state reply that follows shared-memory audio. A broken frame ends
/// the stream.
fn deliver_shm_state<R: Read + AsRawFd>(
    output: &mut R,
    control: &LivePluginControl,
    pending_state: &mut Option<PendingState>,
) -> bool {
    use daw_engine::live_shm::{STATE_FAILED_MARKER, STATE_SAVED_MARKER};

    if pending_state.is_none() {
        return false;
    }
    let timeout = Duration::from_secs(1);
    let mut marker = [0];
    let (error, whole_frame) = if !read_live_block(output, &mut marker, timeout) {
        ("plugin state marker was truncated", false)
    } else {
        match marker[0] {
            STATE_SAVED_MARKER => {
                let (whole_frame, answer) = read_state_part(output, pending_state, timeout);
                if let Some(answer) = answer {
                    answer_state(control, pending_state, answer);
                }
                return whole_frame;
            }
            STATE_FAILED_MARKER => ("plugin worker could not save native state", true),
            _ => ("plugin worker sent an invalid state marker", false),
        }
    };
    answer_state(control, pending_state, Err(error.into()));
    whole_frame
}

pub(super) fn prepare_live_plugin(
    insert: &ClapLiveInsert,
    rate: u32,
    instrument: bool,
    offline: bool,
) -> Result<(LivePluginEffect, LivePluginControl, LivePluginRuntime), String> {
    prepare_live_plugin_with_transport(insert, rate, instrument, offline, false, plugin_limits_on())
        .map_err(|error| error.message)
}

#[derive(Debug)]
pub(super) struct PluginActivationFailure {
    pub(super) message: String,
    pub(super) worker_crash: Option<String>,
}

impl std::fmt::Display for PluginActivationFailure {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl From<String> for PluginActivationFailure {
    fn from(message: String) -> Self {
        Self {
            message,
            worker_crash: None,
        }
    }
}

/// How a worker that stopped answering ended, or `None` when it still runs.
/// An EOF can arrive a moment before the exit is observable by waitpid.
fn exit_status_soon(
    child: &mut std::process::Child,
) -> io::Result<Option<std::process::ExitStatus>> {
    let deadline = Instant::now() + Duration::from_millis(50);
    loop {
        match child.try_wait()? {
            None if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(1)),
            status => return Ok(status),
        }
    }
}

fn signal_exit_during_activation(child: &mut std::process::Child) -> Option<String> {
    use std::os::unix::process::ExitStatusExt;
    let status = exit_status_soon(child).ok()??;
    status
        .signal()
        .map(|_| format!("worker exited during activation ({status})"))
}

pub(super) fn prepare_live_plugin_with_transport(
    insert: &ClapLiveInsert,
    rate: u32,
    instrument: bool,
    offline: bool,
    force_pipe: bool,
    limited: bool,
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
        )
        .into());
    }
    if (is_clap || is_lv2) && insert.class_id.trim().is_empty() {
        return Err(String::from("select a plug-in class before enabling live processing").into());
    }
    let host = studio_plugin_start::plugin_host_path()?;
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
    if offline && let Err(err) = &decoded_state {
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
            limit_plugin_worker(&mut command, limited);
            let shm = shm_host.filter(|ring| ring.configure_child(&mut command).is_ok());
            if offline {
                command.env_remove(daw_engine::live_plugin::LIVE_WORKER_ENV);
            } else {
                command.env(daw_engine::live_plugin::LIVE_WORKER_ENV, "1");
            }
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
            // SAFETY: reads the flags of our owned child stdin descriptor.
            let input_flags = unsafe { libc::fcntl(input.as_raw_fd(), libc::F_GETFL) };
            if flags < 0
                || input_flags < 0
                // SAFETY: changes only the flags of the owned stdout descriptor.
                || unsafe {
                    libc::fcntl(output.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK)
                } < 0
                // SAFETY: changes only the flags of the owned stdin descriptor.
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
            // Playback waits for the bridge and the worker's audio thread alike,
            // so a busy computer must not hold up either. A CLAP or VST3 worker
            // asks for its own audio thread. An LV2 worker plays on its main
            // thread and cannot tell playback from an export, so Rusty asks.
            if !offline {
                use daw_engine::realtime::{
                    DEFAULT_RT_PRIORITY, current_kernel_tid, request_realtime_for_tid,
                    request_realtime_without_inheritance,
                };
                let _ = request_realtime_for_tid(current_kernel_tid(), DEFAULT_RT_PRIORITY);
                if is_lv2 {
                    let _ = request_realtime_without_inheritance(
                        child.id() as i32,
                        DEFAULT_RT_PRIORITY,
                    );
                }
            }
            if let Some(mut shm) = shm {
                while !worker.stopped() || control.finishing_state() {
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
                            || state_due(&pending_state, &control, last_exchange)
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
                            let timeout = CONTROL_REPLY;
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
                    processed.param_serial = block.param_serial;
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
                    let has_state = output_flags & FLAG_STATE_REPLY != 0;
                    if !state_reply_follows(&control, &mut pending_state, has_state)
                        || (has_state && !deliver_shm_state(&mut output, &control, &mut pending_state)) {
                        break;
                    }
                    if output_flags & FLAG_EDITOR_NOTICES != 0 && !read_editor_notices(&mut output, &control, timeout, &report) {
                        eprintln!("Live CLAP worker sent a broken editor notice");
                        break;
                    }
                }
            } else {
                while !worker.stopped() || control.finishing_state() {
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
                        || state_due(&pending_state, &control, last_exchange)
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
                    let timeout = if offline { Duration::from_secs(5) } else { CONTROL_REPLY };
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
                decode_reply_audio(&encoded[..AUDIO_BYTES], &mut processed.frames);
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
            answer_state(
                &control,
                &mut pending_state,
                Err("plugin worker stopped before returning state".into()),
            );
            // A normal graph retirement stops the worker explicitly. Report
            // unexpected process death or bridge termination to the UI only.
            if !worker.stopped() {
                let reason = match exit_status_soon(&mut child) {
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
    let ready =
        ready_rx
            .recv_timeout(Duration::from_secs(3))
            .map_err(|_| PluginActivationFailure {
                message: format!(
                    "clap/vst3 could not be activated: {} ({})",
                    insert.bundle.display(),
                    insert.class_id
                ),
                worker_crash: failure.get().cloned(),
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
        uid: insert.uid,
        asked_class: insert.class_id.clone(),
        continues: std::cell::RefCell::new(insert.state.clone()),
        hand_set: std::cell::RefCell::new(HandSet::new(&control)),
        bridge_delay_blocks,
        bridge,
        missed_blocks: effect.missed_counter(),
        control: control.clone(),
        adoption_key: 0,
        identity: 0,
        pid: child_pid,
        bundle: insert.bundle.clone(),
        failure,
        failure_reported: false,
        limited,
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
        Source::Tone {
            frequency_hz: 440.0,
            phase: 0.0,
        },
    );
    generator.effects.add_live(effect);
    generator.latency_samples = daw_engine::live_plugin::LIVE_DELAY + reported_latency;
    builder
        .add_node(generator)
        .add_node(NodeSpec::master(MASTER_ID));
    builder.route(9, MASTER_ID, 1.0);
    let mut graph = builder
        .build()
        .map_err(|e| format!("lv2 timeout graph: {e:?}"))?;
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
#[path = "studio_live_clap_tests.rs"]
pub(super) mod live_clap_tests;

#[cfg(test)]
#[path = "studio_plugin_lifecycle_tests.rs"]
mod plugin_lifecycle_tests;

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
        Source::Tone {
            frequency_hz: 440.0,
            phase: 0.0,
        },
    );
    generator.effects.add_live(effect);
    let bridge_delay = runtime.bridge_delay_blocks * LIVE_BLOCK;
    generator.latency_samples = bridge_delay + reported_latency;
    builder
        .add_node(generator)
        .add_node(NodeSpec::master(MASTER_ID));
    builder.route(9, MASTER_ID, 1.0);
    let mut graph = builder
        .build()
        .map_err(|e| format!("Live CLAP graph: {e:?}"))?;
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
    println!(
        "Live plugin graph probe: {blocks} blocks, {rate} Hz, peak {peak:.5}, dry fallback blocks {deadline_misses}, bridge latency {} samples, plugin-reported latency {reported_latency} samples",
        bridge_delay
    );
    if peak < 0.001 {
        return Err("Live plugin graph generated no nonzero samples".into());
    }
    if deadline_misses > blocks / 2 {
        return Err(format!(
            "Too many late plugin effect blocks: {deadline_misses}/{blocks}; plugin not reliable enough for live use"
        ));
    }
    Ok(())
}

/// Synthetic scheduled MIDI performance through the real isolated CLAP instrument.
/// Headless: verifies output from the MIDI graph without touching any sound device.
pub(crate) fn probe_live_clap_instrument(
    path: &Path,
    class_id: &str,
    rate: u32,
) -> Result<(), String> {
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
    let mut graph = builder
        .build()
        .map_err(|e| format!("CLAP instrument graph: {e:?}"))?;
    let mut performance = [
        (17, LiveMidiMessage::NoteOn(60, 105)),
        (rate as u64 / 4, LiveMidiMessage::Sustain(127)),
        (rate as u64 / 3, LiveMidiMessage::PitchBend(12_288)),
        (rate as u64 / 2, LiveMidiMessage::NoteOff(60)),
        (rate as u64 * 3 / 4, LiveMidiMessage::Sustain(0)),
        (rate as u64, LiveMidiMessage::Panic),
    ]
    .into_iter()
    .peekable();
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
    println!(
        "Live MIDI instrument graph: {blocks} blocks, {rate} Hz, peak {peak:.5}, missed blocks {missed}, bridge latency {} samples, plugin-reported latency {reported_latency} samples",
        bridge_delay
    );
    if peak < 0.002 {
        return Err("Realtime CLAP MIDI instrument produced no sound".into());
    }
    if missed > blocks / 2 {
        return Err(format!(
            "Realtime CLAP instrument missed {missed}/{blocks} blocks"
        ));
    }
    Ok(())
}

#[cfg(test)]
#[path = "studio_live_plugins_hostile_tests.rs"]
mod hostile_tests;

#[cfg(test)]
mod live_worker_pipe_safety_tests {
    use super::*;
    #[test]
    fn full_unread_child_pipe_times_out_without_blocking_thread() {
        let mut child = Command::new("sh")
            .arg("-c")
            .arg("sleep 3")
            .stdin(Stdio::piped())
            .spawn()
            .expect("spawn unread pipe");
        let mut input = child.stdin.take().unwrap();
        // SAFETY: reads the flags of the pipe this test owns.
        let flags = unsafe { libc::fcntl(input.as_raw_fd(), libc::F_GETFL) };
        assert!(flags >= 0);
        // SAFETY: changes only the flags of the same owned pipe.
        assert!(
            unsafe { libc::fcntl(input.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK) } >= 0
        );
        let data = vec![0u8; 1024 * 1024];
        let start = std::time::Instant::now();
        assert!(!write_live_block(
            &mut input,
            &data,
            Duration::from_millis(100)
        ));
        assert!(start.elapsed() < Duration::from_secs(2));
        let _ = child.kill();
        let _ = child.wait();
    }
}
