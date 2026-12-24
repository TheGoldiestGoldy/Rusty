// SPDX-License-Identifier: GPL-3.0-or-later
// Drag and drop from the Library onto tracks, the FX chain tab and mixer
// strips. A single click only selects a Library row (samples also audition);
// insertion/import happens when the row is dropped on a valid target.

use std::sync::{
    Condvar as PadCondvar, Mutex as PadMutex,
    atomic::{AtomicBool as PadAtomicBool, AtomicU64 as PadAtomicU64},
};

/// One pending pad-sample load resolved and committed only after decode.
struct PadLoadJob {
    sample: SampleRef,
    rate: u32,
    cancel: Arc<PadAtomicBool>,
    started: Arc<PadAtomicBool>,
    result: std::sync::mpsc::Sender<Result<NativeSample, String>>,
}

#[derive(Default)]
struct PadLoadQueueState {
    pending: Option<PadLoadJob>,
    current: Option<Arc<PadAtomicBool>>,
    shutdown: bool,
}

/// At most one running pad decode and one latest pending request. Replacing a
/// request cancels both so rapid clicks never accumulate decoders or stale
/// completed buffers.
struct PadLoadQueue {
    state: PadMutex<PadLoadQueueState>,
    ready: PadCondvar,
}

impl PadLoadQueue {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            state: PadMutex::new(PadLoadQueueState::default()),
            ready: PadCondvar::new(),
        })
    }

    fn submit(&self, job: PadLoadJob) {
        let mut state = self.state.lock().unwrap();
        if let Some(pending) = state.pending.take() {
            pending.cancel.store(true, Ordering::Release);
        }
        if let Some(current) = state.current.take() {
            current.store(true, Ordering::Release);
        }
        state.pending = Some(job);
        self.ready.notify_one();
    }

    fn cancel_all(&self) {
        let mut state = self.state.lock().unwrap();
        if let Some(pending) = state.pending.take() {
            pending.cancel.store(true, Ordering::Release);
        }
        if let Some(current) = state.current.take() {
            current.store(true, Ordering::Release);
        }
    }

    fn shutdown(&self) {
        let mut state = self.state.lock().unwrap();
        state.shutdown = true;
        if let Some(pending) = state.pending.take() {
            pending.cancel.store(true, Ordering::Release);
        }
        if let Some(current) = state.current.take() {
            current.store(true, Ordering::Release);
        }
        self.ready.notify_all();
    }

    fn next_job(&self) -> Option<PadLoadJob> {
        let mut state = self.state.lock().unwrap();
        loop {
            if state.shutdown {
                return None;
            }
            if let Some(job) = state.pending.take() {
                if job.cancel.load(Ordering::Acquire) {
                    continue;
                }
                state.current = Some(Arc::clone(&job.cancel));
                return Some(job);
            }
            state = self.ready.wait(state).unwrap();
        }
    }

    fn finish_current(&self, cancel: &Arc<PadAtomicBool>) {
        let mut state = self.state.lock().unwrap();
        if state
            .current
            .as_ref()
            .is_some_and(|current| Arc::ptr_eq(current, cancel))
        {
            state.current = None;
        }
    }
}

#[derive(Default)]
struct PadLoadWorkerStats {
    started: PadAtomicU64,
    finished: PadAtomicU64,
    cancelled: PadAtomicU64,
    active: PadAtomicU64,
    max_active: PadAtomicU64,
    exited: PadAtomicU64,
}

struct PadLoadWorker {
    queue: Arc<PadLoadQueue>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl PadLoadWorker {
    fn spawn() -> std::io::Result<Self> {
        Self::spawn_with(execute_pad_load_job).map(|(worker, _stats)| worker)
    }

    fn spawn_with(
        run: impl Fn(&PadLoadJob) + Send + 'static,
    ) -> std::io::Result<(Self, Arc<PadLoadWorkerStats>)> {
        let queue = PadLoadQueue::new();
        let stats = Arc::new(PadLoadWorkerStats::default());
        let thread_queue = Arc::clone(&queue);
        let thread_stats = Arc::clone(&stats);
        let handle = std::thread::Builder::new()
            .name("rusty-pad-load".into())
            .spawn(move || pad_load_worker_loop(&thread_queue, &thread_stats, run))?;
        Ok((
            Self {
                queue,
                handle: Some(handle),
            },
            stats,
        ))
    }
}

impl Drop for PadLoadWorker {
    fn drop(&mut self) {
        // Same nonblocking teardown as the audition worker: cancel queued and
        // running work, wake the thread and detach it. A decode blocked in
        // file I/O cannot hang window close or project replacement.
        self.queue.shutdown();
        if let Some(handle) = self.handle.take() {
            drop(handle);
        }
    }
}

fn pad_load_worker_loop(
    queue: &PadLoadQueue,
    stats: &PadLoadWorkerStats,
    run: impl Fn(&PadLoadJob),
) {
    while let Some(job) = queue.next_job() {
        job.started.store(true, Ordering::Release);
        if job.cancel.load(Ordering::Acquire) {
            stats.cancelled.fetch_add(1, Ordering::AcqRel);
            queue.finish_current(&job.cancel);
            continue;
        }
        stats.started.fetch_add(1, Ordering::AcqRel);
        let active = stats.active.fetch_add(1, Ordering::AcqRel) + 1;
        stats.max_active.fetch_max(active, Ordering::AcqRel);
        run(&job);
        stats.active.fetch_sub(1, Ordering::AcqRel);
        if job.cancel.load(Ordering::Acquire) {
            stats.cancelled.fetch_add(1, Ordering::AcqRel);
        } else {
            stats.finished.fetch_add(1, Ordering::AcqRel);
        }
        queue.finish_current(&job.cancel);
    }
    stats.exited.fetch_add(1, Ordering::AcqRel);
}

fn execute_pad_load_job(job: &PadLoadJob) {
    execute_pad_load_job_with(job, load_pad_sample);
}

/// Worker-side validation and decode for one pad source. Metadata and file
/// kind checks happen here, never on the UI thread; non-regular paths are
/// refused before opening so FIFOs/devices cannot block a decoder.
fn load_pad_sample(sample: &SampleRef, rate: u32) -> Result<NativeSample, String> {
    match sample {
        SampleRef::File { path } => {
            let metadata = std::fs::metadata(path).map_err(|error| match error.kind() {
                std::io::ErrorKind::NotFound => format!("file missing: {}", path.display()),
                _ => format!("{}: {error}", path.display()),
            })?;
            if !metadata.is_file() {
                return Err(format!("not a regular audio file: {}", path.display()));
            }
        }
        SampleRef::Content { pack, path } => {
            if let Some(file) = sample.file_path() {
                let metadata = std::fs::metadata(&file).map_err(|error| match error.kind() {
                    std::io::ErrorKind::NotFound => {
                        format!(
                            "factory pack missing: {pack} ({path}). install the pack to restore it."
                        )
                    }
                    _ => format!("{pack}/{path}: {error}"),
                })?;
                if !metadata.is_file() {
                    return Err(format!("not a regular audio file: {pack}/{path}"));
                }
            }
        }
        SampleRef::Factory { .. } => {}
    }
    load_native_sample(sample, rate)
}

fn execute_pad_load_job_with(
    job: &PadLoadJob,
    load: impl FnOnce(&SampleRef, u32) -> Result<NativeSample, String>,
) {
    if job.cancel.load(Ordering::Acquire) {
        return;
    }
    let result = load(&job.sample, job.rate);
    if job.cancel.load(Ordering::Acquire) {
        return;
    }
    let _ = job.result.send(result);
}

#[derive(Clone, Debug, PartialEq)]
struct PadSwapPadSnapshot {
    sample: Option<SampleRef>,
    layers: Option<Box<daw_core::drum_rack::DrumLayers>>,
    region: Option<daw_core::drum_rack::PadRegion>,
    fade_in_ms: u32,
    fade_out_ms: u32,
    reversed: bool,
}

impl PadSwapPadSnapshot {
    fn capture(pad: Option<&DrumPad>) -> Self {
        match pad {
            Some(pad) => Self {
                sample: pad.sample.clone(),
                layers: pad.layers.clone(),
                region: pad.region,
                fade_in_ms: pad.fade_in_ms,
                fade_out_ms: pad.fade_out_ms,
                reversed: pad.reversed,
            },
            None => Self {
                sample: None,
                layers: None,
                region: None,
                fade_in_ms: 0,
                fade_out_ms: 0,
                reversed: false,
            },
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
struct PadSwapTargetState {
    track: u64,
    bank: daw_core::drum_rack::DrumBank,
    pad: usize,
    instrument_uid: u64,
    expected_pad: PadSwapPadSnapshot,
}

struct PadLoadPending {
    target: PadSwapTargetState,
    sample: SampleRef,
    select_pad: bool,
    selection_nav: u64,
    generation: u64,
    rate: u32,
    intent_seq: u64,
    accepted_epoch: u64,
    /// View in which this gesture was admitted; Arrangement freezes block
    /// delivery and commit while Session keeps frozen Arrangement tracks usable.
    view: View,
    from_drop: bool,
    latest_from_drop: bool,
    library_hot_swap: bool,
    started: Arc<PadAtomicBool>,
    pin_token: Option<PadPinToken>,
    // Keep the result with its original intent and lineage pin until the
    // gesture ends. A newer request cancels both through the normal path.
    decoded: Option<NativeSample>,
    receiver: std::sync::mpsc::Receiver<Result<NativeSample, String>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct PadLineageKey {
    generation: u64,
    track: u64,
    bank: u8,
    pad: usize,
    instrument_uid: u64,
}

#[derive(Clone)]
struct ActiveOsPadGesture {
    drop_seq: u64,
    key: PadLineageKey,
    target: PadSwapTargetState,
    baseline_epoch: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PadSelectionSnapshot {
    selected_track: Option<u64>,
    drum_track: Option<u64>,
    bank: u8,
    selected_pad: usize,
}

impl PadLineageKey {
    fn from_state(generation: u64, state: &PadSwapTargetState) -> Self {
        Self {
            generation,
            track: state.track,
            bank: state.bank as u8,
            pad: state.pad,
            instrument_uid: state.instrument_uid,
        }
    }

    fn bank(self) -> daw_core::drum_rack::DrumBank {
        daw_core::drum_rack::DrumBank::ALL[(self.bank as usize).min(3)]
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum AudioLineageKind {
    Session,
    Arrangement,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct AudioLineageKey {
    generation: u64,
    track: u64,
    kind: AudioLineageKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct SamplerLineageKey {
    generation: u64,
    track: u64,
    instrument_uid: u64,
}

#[derive(Clone)]
struct ManagedLineage<S> {
    intent_seq: u64,
    epoch: u64,
    state: S,
}

#[derive(Clone)]
struct LineageEntry<S> {
    epoch: u64,
    incarnation: u64,
    state: S,
    managed_commit: Option<ManagedLineage<S>>,
    pins: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PadPinToken {
    key: PadLineageKey,
    incarnation: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct AudioPinToken {
    key: AudioLineageKey,
    incarnation: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SamplerPinToken {
    key: SamplerLineageKey,
    incarnation: u64,
}

const MAX_LINEAGE_TARGETS: usize = 32;

#[derive(Clone, Copy, Default)]
struct PadIntentRecord {
    requested: u64,
    applied: u64,
}

fn lineage_observe<K, S>(
    clock: &mut u64,
    incarnation_clock: &mut u64,
    map: &mut HashMap<K, LineageEntry<S>>,
    key: K,
    state: S,
) -> u64
where
    K: Clone + Eq + std::hash::Hash,
    S: Clone + PartialEq,
{
    if let Some(entry) = map.get(&key) {
        if entry.state == state {
            return entry.epoch;
        }
        let pins = entry.pins;
        let incarnation = entry.incarnation;
        *clock = clock.saturating_add(1);
        let epoch = *clock;
        map.insert(
            key,
            LineageEntry {
                epoch,
                incarnation,
                state,
                managed_commit: None,
                pins,
            },
        );
        return epoch;
    }
    if map.len() >= MAX_LINEAGE_TARGETS
        && let Some(oldest) = map
            .iter()
            .filter(|(_, entry)| entry.pins == 0)
            .min_by_key(|(_, entry)| entry.epoch)
            .map(|(key, _)| key.clone())
    {
        map.remove(&oldest);
    }
    *clock = clock.saturating_add(1);
    *incarnation_clock = incarnation_clock.saturating_add(1);
    let epoch = *clock;
    map.insert(
        key,
        LineageEntry {
            epoch,
            incarnation: *incarnation_clock,
            state,
            managed_commit: None,
            pins: 0,
        },
    );
    epoch
}

fn lineage_record_managed<K, S>(
    clock: &mut u64,
    incarnation_clock: &mut u64,
    map: &mut HashMap<K, LineageEntry<S>>,
    key: K,
    state: S,
    intent_seq: u64,
) -> u64
where
    K: Clone + Eq + std::hash::Hash,
    S: Clone + PartialEq,
{
    let epoch = lineage_observe(clock, incarnation_clock, map, key.clone(), state.clone());
    if let Some(entry) = map.get_mut(&key) {
        entry.managed_commit = Some(ManagedLineage {
            intent_seq,
            epoch,
            state,
        });
    }
    epoch
}

fn lineage_reconciles<K, S>(
    map: &HashMap<K, LineageEntry<S>>,
    key: &K,
    current: &S,
    epoch: u64,
    intent_seq: u64,
) -> bool
where
    K: Eq + std::hash::Hash,
    S: PartialEq,
{
    map.get(key).is_some_and(|entry| {
        entry.state == *current
            && entry.managed_commit.as_ref().is_some_and(|commit| {
                commit.epoch == epoch && commit.intent_seq < intent_seq && commit.state == *current
            })
    })
}

/// Causal per-target mutation lineage for delayed OS drops. Epochs advance on
/// any observed target state change (including manual edits and Undo), and a
/// managed commit only reconciles a stale drop while its exact epoch is still
/// current. Value equality alone never reintroduces an old edit lineage.
#[derive(Default)]
struct OsDropLineage {
    generation: Option<u64>,
    clock: u64,
    incarnation_clock: u64,
    pads: HashMap<PadLineageKey, LineageEntry<PadSwapTargetState>>,
    pad_intents: HashMap<PadLineageKey, PadIntentRecord>,
    global_pad_intent: PadIntentRecord,
    audio: HashMap<AudioLineageKey, LineageEntry<AudioDestinationSnapshot>>,
    samplers: HashMap<SamplerLineageKey, LineageEntry<SamplerState>>,
    midi: HashMap<u64, LineageEntry<MidiTempoMeterState>>,
}

impl OsDropLineage {
    fn begin_generation(&mut self, generation: u64) {
        if self.generation == Some(generation)
            || self.generation.is_some_and(|current| generation < current)
        {
            return;
        }
        self.generation = Some(generation);
        self.pads.clear();
        self.pad_intents.clear();
        self.global_pad_intent = PadIntentRecord::default();
        self.audio.clear();
        self.samplers.clear();
        self.midi.clear();
    }

    fn observe_pad(&mut self, generation: u64, state: PadSwapTargetState) -> u64 {
        self.begin_generation(generation);
        let key = PadLineageKey::from_state(generation, &state);
        lineage_observe(
            &mut self.clock,
            &mut self.incarnation_clock,
            &mut self.pads,
            key,
            state,
        )
    }

    fn pin_pad_key(&mut self, generation: u64, target: &PadSwapTargetState) -> Option<PadPinToken> {
        self.begin_generation(generation);
        let key = PadLineageKey::from_state(generation, target);
        let entry = self.pads.get_mut(&key)?;
        entry.pins = entry.pins.saturating_add(1);
        Some(PadPinToken {
            key,
            incarnation: entry.incarnation,
        })
    }

    fn unpin_pad_token(&mut self, token: PadPinToken) {
        if let Some(entry) = self.pads.get_mut(&token.key)
            && entry.incarnation == token.incarnation
        {
            entry.pins = entry.pins.saturating_sub(1);
        }
    }

    fn pin_audio_key(
        &mut self,
        generation: u64,
        track: u64,
        kind: AudioLineageKind,
    ) -> Option<AudioPinToken> {
        self.begin_generation(generation);
        let key = AudioLineageKey {
            generation,
            track,
            kind,
        };
        let entry = self.audio.get_mut(&key)?;
        entry.pins = entry.pins.saturating_add(1);
        Some(AudioPinToken {
            key,
            incarnation: entry.incarnation,
        })
    }

    fn unpin_audio_token(&mut self, token: AudioPinToken) {
        if let Some(entry) = self.audio.get_mut(&token.key)
            && entry.incarnation == token.incarnation
        {
            entry.pins = entry.pins.saturating_sub(1);
        }
    }

    fn pin_sampler_key(
        &mut self,
        generation: u64,
        track: u64,
        instrument_uid: u64,
    ) -> Option<SamplerPinToken> {
        self.begin_generation(generation);
        let key = SamplerLineageKey {
            generation,
            track,
            instrument_uid,
        };
        let entry = self.samplers.get_mut(&key)?;
        entry.pins = entry.pins.saturating_add(1);
        Some(SamplerPinToken {
            key,
            incarnation: entry.incarnation,
        })
    }

    fn unpin_sampler_token(&mut self, token: SamplerPinToken) {
        if let Some(entry) = self.samplers.get_mut(&token.key)
            && entry.incarnation == token.incarnation
        {
            entry.pins = entry.pins.saturating_sub(1);
        }
    }

    fn note_pad_managed_intent(
        &mut self,
        generation: u64,
        target: &PadSwapTargetState,
        intent_seq: u64,
    ) {
        self.begin_generation(generation);
        self.global_pad_intent.requested = self.global_pad_intent.requested.max(intent_seq);
        let key = PadLineageKey::from_state(generation, target);
        if !self.pad_intents.contains_key(&key)
            && self.pad_intents.len() >= MAX_LINEAGE_TARGETS
            && let Some(oldest) = self
                .pad_intents
                .iter()
                .min_by_key(|(_, record)| record.requested)
                .map(|(key, _)| *key)
        {
            self.pad_intents.remove(&oldest);
        }
        let record = self.pad_intents.entry(key).or_default();
        record.requested = record.requested.max(intent_seq);
    }

    /// `Some(true)` when the newer managed intent already committed a refresh;
    /// `Some(false)` when it was only requested (pending/failed/cancelled).
    /// Global gesture order: any newer managed pad gesture supersedes an
    /// older OS drop, independent of target.
    fn pad_newer_managed_intent(
        &self,
        _generation: u64,
        _target: &PadSwapTargetState,
        intent_seq: u64,
    ) -> Option<bool> {
        (self.global_pad_intent.requested > intent_seq)
            .then_some(self.global_pad_intent.applied >= self.global_pad_intent.requested)
    }

    fn record_pad_managed(
        &mut self,
        generation: u64,
        state: PadSwapTargetState,
        intent_seq: u64,
    ) -> u64 {
        self.begin_generation(generation);
        let key = PadLineageKey::from_state(generation, &state);
        let intent_key = key;
        let epoch = lineage_record_managed(
            &mut self.clock,
            &mut self.incarnation_clock,
            &mut self.pads,
            key,
            state,
            intent_seq,
        );
        self.global_pad_intent.requested = self.global_pad_intent.requested.max(intent_seq);
        self.global_pad_intent.applied = self.global_pad_intent.applied.max(intent_seq);
        let record = self.pad_intents.entry(intent_key).or_default();
        record.requested = record.requested.max(intent_seq);
        record.applied = record.applied.max(intent_seq);
        epoch
    }

    fn prune_uncommitted(&mut self) {
        self.pads
            .retain(|_, entry| entry.managed_commit.is_some() || entry.pins > 0);
        self.audio
            .retain(|_, entry| entry.managed_commit.is_some() || entry.pins > 0);
        self.samplers
            .retain(|_, entry| entry.managed_commit.is_some() || entry.pins > 0);
        self.midi
            .retain(|_, entry| entry.managed_commit.is_some() || entry.pins > 0);
    }

    fn pad_reconciles(
        &self,
        generation: u64,
        current: &PadSwapTargetState,
        epoch: u64,
        intent_seq: u64,
    ) -> bool {
        let key = PadLineageKey::from_state(generation, current);
        lineage_reconciles(&self.pads, &key, current, epoch, intent_seq)
    }

    /// Exact snapshot/epoch match, or reconciliation across a legitimate
    /// managed predecessor commit on the same pad. Shared by dispatch and
    /// active-gesture blocker retirement so both use one invalidation rule.
    fn pad_snapshot_matches(
        &self,
        generation: u64,
        current: &PadSwapTargetState,
        epoch: u64,
        expected: &PadSwapTargetState,
        baseline_epoch: u64,
        intent_seq: u64,
    ) -> bool {
        (current == expected && epoch == baseline_epoch)
            || self.pad_reconciles(generation, current, epoch, intent_seq)
    }

    fn observe_audio(
        &mut self,
        generation: u64,
        track: u64,
        kind: AudioLineageKind,
        snapshot: AudioDestinationSnapshot,
    ) -> u64 {
        self.begin_generation(generation);
        let key = AudioLineageKey {
            generation,
            track,
            kind,
        };
        lineage_observe(
            &mut self.clock,
            &mut self.incarnation_clock,
            &mut self.audio,
            key,
            snapshot,
        )
    }

    fn record_audio_managed(
        &mut self,
        generation: u64,
        track: u64,
        kind: AudioLineageKind,
        snapshot: AudioDestinationSnapshot,
        intent_seq: u64,
    ) -> u64 {
        self.begin_generation(generation);
        let key = AudioLineageKey {
            generation,
            track,
            kind,
        };
        lineage_record_managed(
            &mut self.clock,
            &mut self.incarnation_clock,
            &mut self.audio,
            key,
            snapshot,
            intent_seq,
        )
    }

    fn audio_reconciles(
        &self,
        generation: u64,
        track: u64,
        kind: AudioLineageKind,
        current: &AudioDestinationSnapshot,
        epoch: u64,
        intent_seq: u64,
    ) -> bool {
        let key = AudioLineageKey {
            generation,
            track,
            kind,
        };
        lineage_reconciles(&self.audio, &key, current, epoch, intent_seq)
    }

    fn observe_sampler(
        &mut self,
        generation: u64,
        track: u64,
        instrument_uid: u64,
        state: SamplerState,
    ) -> u64 {
        self.begin_generation(generation);
        let key = SamplerLineageKey {
            generation,
            track,
            instrument_uid,
        };
        lineage_observe(
            &mut self.clock,
            &mut self.incarnation_clock,
            &mut self.samplers,
            key,
            state,
        )
    }

    fn record_sampler_managed(
        &mut self,
        generation: u64,
        track: u64,
        instrument_uid: u64,
        state: SamplerState,
        intent_seq: u64,
    ) -> u64 {
        self.begin_generation(generation);
        let key = SamplerLineageKey {
            generation,
            track,
            instrument_uid,
        };
        lineage_record_managed(
            &mut self.clock,
            &mut self.incarnation_clock,
            &mut self.samplers,
            key,
            state,
            intent_seq,
        )
    }

    fn sampler_reconciles(
        &self,
        generation: u64,
        track: u64,
        instrument_uid: u64,
        current: &SamplerState,
        epoch: u64,
        intent_seq: u64,
    ) -> bool {
        let key = SamplerLineageKey {
            generation,
            track,
            instrument_uid,
        };
        lineage_reconciles(&self.samplers, &key, current, epoch, intent_seq)
    }

    fn observe_midi(&mut self, generation: u64, state: MidiTempoMeterState) -> u64 {
        self.begin_generation(generation);
        lineage_observe(
            &mut self.clock,
            &mut self.incarnation_clock,
            &mut self.midi,
            generation,
            state,
        )
    }

    fn record_midi_managed(
        &mut self,
        generation: u64,
        state: MidiTempoMeterState,
        intent_seq: u64,
    ) -> u64 {
        self.begin_generation(generation);
        lineage_record_managed(
            &mut self.clock,
            &mut self.incarnation_clock,
            &mut self.midi,
            generation,
            state,
            intent_seq,
        )
    }

    fn midi_reconciles(
        &self,
        generation: u64,
        current: &MidiTempoMeterState,
        epoch: u64,
        intent_seq: u64,
    ) -> bool {
        lineage_reconciles(&self.midi, &generation, current, epoch, intent_seq)
    }
}

#[derive(Default)]
struct ContextPinTokens {
    pad: Option<PadPinToken>,
    audio: Option<AudioPinToken>,
    sampler: Option<SamplerPinToken>,
}

/// Recorded before Arrangement lays out this pass. The lane under the
/// pointer may not exist until the import has been painted.
struct DropHoverPaint {
    pass: u64,
    generation: u64,
    pos: Pos2,
    stationary: bool,
}

#[derive(Default)]
struct PadLoadManager {
    worker: Option<PadLoadWorker>,
    pending: Option<PadLoadPending>,
    drop_classify: DropClassifyManager,
    intent_clock: u64,
    lineage: OsDropLineage,
    active_pad_gestures: Vec<ActiveOsPadGesture>,
    context_pins: HashMap<u64, ContextPinTokens>,
    selection_nav: u64,
    observed_selection: Option<PadSelectionSnapshot>,
    editor_nav: u64,
    observed_editor: Option<DropEditorFocus>,
    hover_paint: Option<DropHoverPaint>,
}

impl PadLoadManager {
    fn next_intent_seq(&mut self) -> u64 {
        self.intent_clock = self.intent_clock.saturating_add(1);
        self.intent_clock
    }

    fn ensure_worker(&mut self) -> Result<(), String> {
        if self.worker.is_none() {
            self.worker =
                Some(PadLoadWorker::spawn().map_err(|error| format!("sample loader: {error}"))?);
        }
        Ok(())
    }

    fn cancel_pending(&mut self) {
        if let Some(worker) = &self.worker {
            worker.queue.cancel_all();
        }
        if let Some(pending) = self.pending.take()
            && let Some(token) = pending.pin_token
        {
            self.lineage.unpin_pad_token(token);
        }
    }

    fn take_pending(&mut self) -> Option<PadLoadPending> {
        let pending = self.pending.take()?;
        if let Some(token) = pending.pin_token {
            self.lineage.unpin_pad_token(token);
        }
        Some(pending)
    }

    fn submit(&mut self, job: PadLoadJob, mut pending: PadLoadPending) -> Result<(), String> {
        self.ensure_worker()?;
        pending.pin_token = self
            .lineage
            .pin_pad_key(pending.generation, &pending.target);
        if let Some(worker) = &self.worker {
            worker.queue.submit(job);
        }
        self.pending = Some(pending);
        Ok(())
    }

    fn pin_context_tokens(&mut self, context: &OsDropContext, pin_pad: bool) {
        let generation = context.generation;
        let mut tokens = ContextPinTokens::default();
        if pin_pad && let Some(PadDropIntent::Ready { target, .. }) = &context.pad {
            tokens.pad = self.lineage.pin_pad_key(generation, target);
        }
        if let Some(sampler) = &context.sampler {
            tokens.sampler =
                self.lineage
                    .pin_sampler_key(generation, sampler.track, sampler.instrument_uid);
        }
        if let AudioDropIntent::ExistingTrack {
            track, snapshot, ..
        } = &context.audio
        {
            tokens.audio = self
                .lineage
                .pin_audio_key(generation, *track, snapshot.kind());
        }
        if tokens.pad.is_some() || tokens.audio.is_some() || tokens.sampler.is_some() {
            self.context_pins.insert(context.drop_seq, tokens);
        }
    }

    fn release_context_pins(&mut self, drop_seq: u64) {
        if let Some(tokens) = self.context_pins.remove(&drop_seq) {
            if let Some(token) = tokens.pad {
                self.lineage.unpin_pad_token(token);
            }
            if let Some(token) = tokens.audio {
                self.lineage.unpin_audio_token(token);
            }
            if let Some(token) = tokens.sampler {
                self.lineage.unpin_sampler_token(token);
            }
        }
    }

    fn reclaim_stale_classifiers(&mut self, generation: u64) -> usize {
        let dropped = self.drop_classify.take_stale_jobs(generation);
        let count = dropped.len();
        for job in dropped {
            self.release_context_pins(job.context.drop_seq);
            self.finish_os_pad_gesture(job.context.drop_seq);
        }
        count
    }

    fn finish_os_pad_gesture(&mut self, drop_seq: u64) {
        self.active_pad_gestures
            .retain(|gesture| gesture.drop_seq != drop_seq);
    }

    fn retire_os_pad_gesture_key(&mut self, key: PadLineageKey) {
        self.active_pad_gestures
            .retain(|gesture| gesture.key != key);
    }

    fn retain_active_pad_gestures(&mut self, generation: u64) {
        self.active_pad_gestures
            .retain(|gesture| gesture.key.generation == generation);
    }

    fn pending_superseded_by_newer_os_pad(&self, pending: &PadLoadPending) -> bool {
        self.active_pad_gestures.iter().any(|gesture| {
            gesture.drop_seq > pending.intent_seq && gesture.key.generation == pending.generation
        })
    }

    fn precheck_os_drop(&mut self, path_count: usize, generation: u64) -> Result<(), String> {
        if path_count == 0 {
            return Ok(());
        }
        if path_count > MAX_PATHS_PER_DROP_BATCH {
            return Err(format!(
                "too many files in one drop (maximum {MAX_PATHS_PER_DROP_BATCH})"
            ));
        }
        self.drop_classify.note_current_generation(generation);
        self.reclaim_stale_classifiers(generation);
        if self.drop_classify.outstanding >= MAX_OUTSTANDING_DROPS {
            return Err("too many queued file drops; wait for the current drops".into());
        }
        Ok(())
    }

    fn submit_os_drop(
        &mut self,
        paths: Vec<PathBuf>,
        context: OsDropContext,
    ) -> Result<(), String> {
        if paths.is_empty() {
            return Ok(());
        }
        if paths.len() > MAX_PATHS_PER_DROP_BATCH {
            return Err(format!(
                "too many files in one drop (maximum {MAX_PATHS_PER_DROP_BATCH})"
            ));
        }
        if self.drop_classify.outstanding >= MAX_OUTSTANDING_DROPS {
            return Err("too many queued file drops; wait for the current drops".into());
        }
        let drop_seq = context.drop_seq;
        let pad_route_eligible = paths
            .iter()
            .any(|path| !is_midi_path(path) && is_supported_audio_path(path));
        let active_pad_gesture = if pad_route_eligible {
            match &context.pad {
                Some(PadDropIntent::Ready {
                    target,
                    baseline_epoch,
                }) => Some(ActiveOsPadGesture {
                    drop_seq,
                    key: PadLineageKey::from_state(context.generation, target),
                    target: target.clone(),
                    baseline_epoch: *baseline_epoch,
                }),
                _ => None,
            }
        } else {
            None
        };
        self.pin_context_tokens(&context, pad_route_eligible);
        match self.drop_classify.submit(paths, context) {
            Ok(()) => {
                if let Some(gesture) = active_pad_gesture {
                    self.active_pad_gestures.push(gesture);
                }
                Ok(())
            }
            Err(error) => {
                self.release_context_pins(drop_seq);
                Err(error)
            }
        }
    }
}

#[derive(Clone, PartialEq)]
struct SamplerDropTarget {
    track: u64,
    zones: bool,
    instrument_uid: u64,
    expected_state: SamplerState,
    baseline_epoch: u64,
    view: View,
}

#[derive(Clone, Debug, PartialEq)]
enum PadDropIntent {
    Ready {
        target: PadSwapTargetState,
        baseline_epoch: u64,
    },
    Unavailable(&'static str),
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum AudioDestinationSnapshot {
    Session {
        scenes: Vec<u64>,
        slots: Vec<(u64, u64, i64, i64)>,
    },
    Arrangement {
        clips: Vec<(u64, i64, i64)>,
    },
}

impl AudioDestinationSnapshot {
    fn kind(&self) -> AudioLineageKind {
        match self {
            Self::Session { .. } => AudioLineageKind::Session,
            Self::Arrangement { .. } => AudioLineageKind::Arrangement,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum AudioDropIntent {
    ExistingTrack {
        track: u64,
        /// The Session slot the file was dropped on. Later files of the same
        /// batch take the next empty slots below it.
        scene: Option<u64>,
        snapshot: AudioDestinationSnapshot,
        baseline_epoch: u64,
    },
    NewTrack,
    /// Nothing under the pointer can take the file; says where to drop it.
    Refused(&'static str),
}

#[derive(Clone, Debug, PartialEq)]
struct MidiTempoMeterState {
    tempo_map: daw_core::TempoMap,
    time_signature: TimeSignature,
}

#[derive(Clone, Debug, PartialEq)]
struct MidiTempoMeterSnapshot {
    state: MidiTempoMeterState,
    baseline_epoch: u64,
}

/// Keep one snapshot on the UI side, never one per queued worker job.
/// A group can change while its primary clip or note stays the same.
struct DropEditorFocus {
    view: View,
    detail: Detail,
    edit_focus: EditFocus,
    master: Option<Option<u64>>,
    tracks: Vec<u64>,
    piano_insertion: Option<i64>,
    selection: EditorSelection,
}

impl DropEditorFocus {
    fn matches(&self, studio: &Studio) -> bool {
        self.view == studio.view
            && self.detail == studio.detail
            && self.edit_focus == studio.edit_focus
            && self.master == studio.master_focus
            && self.tracks == studio.selected_tracks
            && self.piano_insertion == studio.piano_insertion
            && self.selection.track == studio.selected_track
            && self.selection.clip == studio.selected_clip
            && self.selection.clips == studio.arrangement_selection
            && self.selection.piano_note == studio.piano_selected
            && self.selection.piano_notes == studio.piano_selection
            && self.selection.piano_span == studio.piano_span
            && self.selection.piano_note_owned == studio.piano_note_owned
    }
}

#[derive(Clone, PartialEq)]
struct OsDropContext {
    /// Project generation captured when the drop arrived. Project-affecting
    /// routes reject results after installation replaced the project.
    generation: u64,
    /// User-gesture order captured before asynchronous classification, used
    /// to prevent an older pad drop from superseding a newer pad request.
    drop_seq: u64,
    /// Selection-navigation generation when this drop gesture was admitted;
    /// a later explicit navigation overrides its delayed selection intent.
    selection_nav: u64,
    view: View,
    editor_nav: u64,
    over_library: bool,
    /// The release may be covered by a higher layer. Reject non-MIDI paths only.
    pointer_covered_target: bool,
    pad: Option<PadDropIntent>,
    sampler: Option<SamplerDropTarget>,
    audio: AudioDropIntent,
    midi_tempo_meter: Option<MidiTempoMeterSnapshot>,
}

struct OsDropClassified {
    context: OsDropContext,
    /// Path plus whether the metadata classifier saw a directory. Errors and
    /// missing paths classify as non-directories, matching `Path::is_dir`.
    entries: Vec<(PathBuf, bool)>,
    /// True when this project-only batch stopped early because the project
    /// generation changed between path classifications.
    aborted_stale: bool,
}

struct DropClassifyJob {
    context: OsDropContext,
    paths: Vec<PathBuf>,
}

#[derive(Default)]
struct DropClassifyQueueState {
    jobs: std::collections::VecDeque<DropClassifyJob>,
    active_context: Option<OsDropContext>,
    shutdown: bool,
}

/// One persistent bounded classifier for OS drop paths. Metadata runs on this
/// worker so a stalled mount cannot block the UI thread or the pad decoder.
struct DropClassifyQueue {
    state: PadMutex<DropClassifyQueueState>,
    ready: PadCondvar,
    generation: PadAtomicU64,
}

impl DropClassifyQueue {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            state: PadMutex::new(DropClassifyQueueState::default()),
            ready: PadCondvar::new(),
            generation: PadAtomicU64::new(0),
        })
    }

    fn set_generation(&self, generation: u64) {
        self.generation.store(generation, Ordering::Release);
    }

    fn is_stale(&self, generation: u64) -> bool {
        self.generation.load(Ordering::Acquire) != generation
    }

    fn push(&self, job: DropClassifyJob) {
        let mut state = self.state.lock().unwrap();
        state.jobs.push_back(job);
        self.ready.notify_one();
    }

    /// Drop queued project-only batches from replaced projects while keeping
    /// global Library drops (which may add a folder place) and their FIFO order.
    fn reclaim_stale(&self, current_generation: u64) -> Vec<DropClassifyJob> {
        let mut state = self.state.lock().unwrap();
        self.set_generation(current_generation);
        let mut removed = Vec::new();
        let mut kept = std::collections::VecDeque::with_capacity(state.jobs.len());
        while let Some(job) = state.jobs.pop_front() {
            if job.context.generation == current_generation || job.context.over_library {
                kept.push_back(job);
            } else {
                removed.push(job);
            }
        }
        state.jobs = kept;
        removed
    }

    fn next_job(&self) -> Option<DropClassifyJob> {
        let mut state = self.state.lock().unwrap();
        loop {
            if let Some(job) = state.jobs.pop_front() {
                state.active_context = Some(job.context.clone());
                return Some(job);
            }
            if state.shutdown {
                return None;
            }
            state = self.ready.wait(state).unwrap();
        }
    }

    fn finish_active(&self) {
        let mut state = self.state.lock().unwrap();
        state.active_context = None;
    }

    fn shutdown(&self) {
        let mut state = self.state.lock().unwrap();
        state.shutdown = true;
        state.jobs.clear();
        state.active_context = None;
        self.ready.notify_all();
    }
}

struct DropClassifyWorker {
    queue: Arc<DropClassifyQueue>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl DropClassifyWorker {
    fn spawn(results: std::sync::mpsc::Sender<OsDropClassified>) -> std::io::Result<Self> {
        Self::spawn_with(results, |path| {
            std::fs::metadata(path)
                .map(|metadata| metadata.is_dir())
                .unwrap_or(false)
        })
    }

    fn spawn_with(
        results: std::sync::mpsc::Sender<OsDropClassified>,
        classify: impl Fn(&Path) -> bool + Send + 'static,
    ) -> std::io::Result<Self> {
        let queue = DropClassifyQueue::new();
        let thread_queue = Arc::clone(&queue);
        let handle = std::thread::Builder::new()
            .name("rusty-drop-classify".into())
            .spawn(move || {
                while let Some(job) = thread_queue.next_job() {
                    let mut entries = Vec::with_capacity(job.paths.len());
                    let mut aborted_stale = false;
                    for path in job.paths {
                        if !job.context.over_library
                            && thread_queue.is_stale(job.context.generation)
                        {
                            aborted_stale = true;
                            break;
                        }
                        let is_dir = classify(&path);
                        if !job.context.over_library
                            && thread_queue.is_stale(job.context.generation)
                        {
                            entries.clear();
                            aborted_stale = true;
                            break;
                        }
                        entries.push((path, is_dir));
                    }
                    let sent = results
                        .send(OsDropClassified {
                            context: job.context,
                            entries,
                            aborted_stale,
                        })
                        .is_ok();
                    thread_queue.finish_active();
                    if !sent {
                        break;
                    }
                }
            })?;
        Ok(Self {
            queue,
            handle: Some(handle),
        })
    }

    /// Remove every queued/active context when the worker channel is already
    /// disconnected so callers can release their live lineage pins once.
    fn drain_contexts(&mut self) -> Vec<OsDropContext> {
        let mut state = self.queue.state.lock().unwrap();
        let mut contexts: Vec<OsDropContext> =
            state.jobs.drain(..).map(|job| job.context).collect();
        if let Some(active) = state.active_context.take() {
            contexts.push(active);
        }
        contexts
    }
}

impl Drop for DropClassifyWorker {
    fn drop(&mut self) {
        self.queue.shutdown();
        if let Some(handle) = self.handle.take() {
            drop(handle);
        }
    }
}

const MAX_OUTSTANDING_DROPS: usize = 16;
const MAX_PATHS_PER_DROP_BATCH: usize = 64;

#[derive(Default)]
struct DropClassifyManager {
    worker: Option<DropClassifyWorker>,
    receiver: Option<std::sync::mpsc::Receiver<OsDropClassified>>,
    outstanding: usize,
}

impl DropClassifyManager {
    fn note_current_generation(&mut self, current_generation: u64) {
        if let Some(worker) = &self.worker {
            worker.queue.set_generation(current_generation);
        }
    }

    fn take_stale_jobs(&mut self, current_generation: u64) -> Vec<DropClassifyJob> {
        let dropped = self.worker.as_ref().map_or_else(Vec::new, |worker| {
            worker.queue.reclaim_stale(current_generation)
        });
        self.outstanding = self.outstanding.saturating_sub(dropped.len());
        dropped
    }

    fn submit(&mut self, paths: Vec<PathBuf>, context: OsDropContext) -> Result<(), String> {
        if paths.is_empty() {
            return Ok(());
        }
        if paths.len() > MAX_PATHS_PER_DROP_BATCH {
            return Err(format!(
                "too many files in one drop (maximum {MAX_PATHS_PER_DROP_BATCH})"
            ));
        }
        if self.outstanding >= MAX_OUTSTANDING_DROPS {
            return Err("too many queued file drops; wait for the current drops".into());
        }
        if self.worker.is_none() {
            let (sender, receiver) = std::sync::mpsc::channel();
            self.worker = Some(
                DropClassifyWorker::spawn(sender)
                    .map_err(|error| format!("drop classifier: {error}"))?,
            );
            self.receiver = Some(receiver);
        }
        let worker = self.worker.as_ref().ok_or("drop classifier unavailable")?;
        worker.queue.set_generation(context.generation);
        worker.queue.push(DropClassifyJob { context, paths });
        self.outstanding += 1;
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PadSwapOutcome {
    Rejected,
    Applied,
    AppliedUnchanged,
    Pending,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PadMutation {
    Changed,
    Unchanged,
}

fn is_supported_audio_path(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            matches!(
                extension.to_ascii_lowercase().as_str(),
                "wav"
                    | "wave"
                    | "flac"
                    | "mp3"
                    | "mp1"
                    | "mp2"
                    | "ogg"
                    | "ogv"
                    | "oga"
                    | "ogx"
                    | "ogm"
                    | "spx"
                    | "opus"
                    | "aif"
                    | "aiff"
                    | "aifc"
                    | "caf"
                    | "mp4"
                    | "m4a"
                    | "m4p"
                    | "m4b"
                    | "m4r"
                    | "m4v"
                    | "mov"
                    | "webm"
                    | "mkv"
            )
        })
}

/// Something dragged out of the Library.
#[derive(Clone, Debug, PartialEq)]
enum LibraryItem {
    Instrument(InstrumentPreset),
    /// A Rusty built-in instrument and the factory preset to start from.
    Device(daw_engine::NativeKind, usize),
    /// A native device by its `NATIVE_DEVICES` sentinel bank.
    Native(&'static str),
    Effect(BuiltinEffectKind),
    MidiEffect(MidiEffectKind),
    Plugin(PathBuf),
    Sample(PathBuf),
    /// A Standard MIDI File.
    Midi(PathBuf),
    /// A factory pack sound: pack id, path in the pack, resolved file.
    FactorySample(String, String, PathBuf),
    /// A factory multisample instrument: pack id, SFZ path, display name.
    FactoryInstrument(String, String, String),
    /// A factory drum kit: pack id and kit index.
    FactoryKit(String, usize),
    /// A one-drop mastering or bus chain from the Mixing/Mastering Library.
    MasteringRecipe(daw_core::MasteringRecipe),
}

impl LibraryItem {
    fn label(&self) -> String {
        let file = |path: &PathBuf| {
            path.file_stem()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned()
        };
        match self {
            Self::Instrument(preset) => preset.name.to_string(),
            Self::Device(kind, preset) => {
                format!(
                    "{} {}",
                    kind.code(),
                    kind.presets().get(*preset).map_or("", |p| p.name)
                )
            }
            Self::Native(bank) => daw_core::native_device(bank)
                .map_or_else(|| (*bank).to_string(), |device| device.name.to_string()),
            Self::Effect(kind) => kind.label().to_string(),
            Self::MidiEffect(kind) => kind.label().to_string(),
            Self::Plugin(path) | Self::Sample(path) | Self::Midi(path) => file(path),
            Self::FactorySample(_, _, path) => file(path),
            Self::FactoryInstrument(_, _, name) => name.clone(),
            Self::FactoryKit(pack, kit) => format!("{pack} kit {}", kit + 1),
            Self::MasteringRecipe(recipe) => {
                format!("{} → {}", recipe.def().name, recipe.destination().label())
            }
        }
    }
}

/// Where a Library item may go. `None` is empty Arrangement space, which
/// creates a fitting new track.
fn library_item_accepts(item: &LibraryItem, kind: Option<TrackKind>) -> bool {
    match (item, kind) {
        (LibraryItem::Instrument(_), Some(TrackKind::Midi) | None) => true,
        (LibraryItem::Instrument(_), _) => false,
        (LibraryItem::Native(_), Some(TrackKind::Midi) | None) => true,
        (LibraryItem::Native(_), _) => false,
        (LibraryItem::Device(..), Some(TrackKind::Midi) | None) => true,
        (LibraryItem::Device(..), _) => false,
        // The master takes built-in effects only.
        (LibraryItem::Plugin(_), Some(TrackKind::Master)) => false,
        (LibraryItem::Effect(_) | LibraryItem::Plugin(_), Some(_)) => true,
        (LibraryItem::Effect(_) | LibraryItem::Plugin(_), None) => false,
        (LibraryItem::MidiEffect(_), Some(TrackKind::Midi) | None) => true,
        (LibraryItem::MidiEffect(_), _) => false,
        (LibraryItem::Sample(_), Some(TrackKind::Audio) | None) => true,
        (LibraryItem::Sample(_), _) => false,
        (LibraryItem::Midi(_), Some(TrackKind::Midi) | None) => true,
        (LibraryItem::Midi(_), _) => false,
        (LibraryItem::FactorySample(..), Some(TrackKind::Audio) | None) => true,
        (LibraryItem::FactorySample(..), _) => false,
        (
            LibraryItem::FactoryInstrument(..) | LibraryItem::FactoryKit(..),
            Some(TrackKind::Midi) | None,
        ) => true,
        (LibraryItem::FactoryInstrument(..) | LibraryItem::FactoryKit(..), _) => false,
        (LibraryItem::MasteringRecipe(recipe), Some(kind)) => recipe.destination().accepts(kind),
        (LibraryItem::MasteringRecipe(_), None) => false,
    }
}

/// Drop target helper: while a Library item hovers `rect`, outline it (ember
/// when it fits, smoke when it does not). Returns the item on release.
fn library_drop_on(ui: &egui::Ui, rect: Rect, kind: Option<TrackKind>) -> Option<LibraryItem> {
    library_drop_on_target(ui, rect, kind, true)
}

fn library_drop_on_target(
    ui: &egui::Ui,
    rect: Rect,
    kind: Option<TrackKind>,
    accepts_clip: bool,
) -> Option<LibraryItem> {
    let ctx = ui.ctx();
    let item = egui::DragAndDrop::payload::<LibraryItem>(ctx)?;
    let fits = library_item_accepts(&item, kind)
        && (accepts_clip
            || !matches!(
                &*item,
                LibraryItem::Sample(_) | LibraryItem::FactorySample(..) | LibraryItem::Midi(_)
            ));
    library_drop_payload_on(ui, rect, &item, fits)
}

/// Hit test for a Library drag: `None` when it is not over the visible part
/// of `rect`, otherwise whether the primary button lifted there this frame.
/// The first button release ends the drag, as in egui. For a primary release,
/// its own point wins over any later motion in the frame.
fn library_drop_hit(ui: &egui::Ui, rect: Rect) -> Option<bool> {
    let ctx = ui.ctx();
    let (point, released) = ctx.input(|input| {
        let release = input.events.iter().find_map(|event| match event {
            egui::Event::PointerButton {
                pos,
                button,
                pressed: false,
                ..
            } => Some((*pos, *button)),
            _ => None,
        });
        match release {
            Some((pos, egui::PointerButton::Primary)) => Some((pos, true)),
            Some(_) => None,
            None => input.pointer.latest_pos().map(|pos| (pos, false)),
        }
    })?;
    (rect.contains(point)
        && ui.clip_rect().contains(point)
        && ctx.layer_id_at(point) == Some(ui.layer_id()))
    .then_some(released)
}

fn library_drop_payload_on(
    ui: &egui::Ui,
    rect: Rect,
    item: &LibraryItem,
    fits: bool,
) -> Option<LibraryItem> {
    let released = library_drop_hit(ui, rect)?;
    ui.painter().rect_stroke(
        rect.shrink(1.0),
        2.0,
        Stroke::new(1.5_f32, if fits { EG_EMBER } else { EG_SMOKE }),
        egui::StrokeKind::Inside,
    );
    if released {
        egui::DragAndDrop::take_payload::<LibraryItem>(ui.ctx());
        return Some(item.clone());
    }
    None
}

/// A narrow slot between cards gets the drop before the whole channel does.
fn library_effect_drop_on(ui: &egui::Ui, rect: Rect) -> Option<Result<LibraryItem, &'static str>> {
    let item = egui::DragAndDrop::payload::<LibraryItem>(ui.ctx())?;
    // These items use the enclosing track target even when released over an audio effect gap.
    if matches!(
        &*item,
        LibraryItem::MidiEffect(_)
            | LibraryItem::Midi(_)
            | LibraryItem::Sample(_)
            | LibraryItem::FactorySample(..)
    ) || matches!(&*item, LibraryItem::MasteringRecipe(_))
    {
        return None;
    }
    let fits = matches!(&*item, LibraryItem::Effect(_))
        || matches!(&*item, LibraryItem::MasteringRecipe(recipe) if recipe.destination().accepts(TrackKind::Master))
        || matches!(&*item, LibraryItem::Plugin(path) if live_plugin_format(path).is_some());
    let item = library_drop_payload_on(ui, rect, &item, fits)?;
    // A rejection belongs to the gap as well. Don't forward it to the
    // broader channel target, where an instrument drop could replace a synth.
    Some(if fits {
        Ok(item)
    } else {
        Err("drop an audio effect in the gap")
    })
}

/// A track row, Session slot or mixer strip that can take a desktop file, or
/// empty space (`track: None`), which makes a new track.
#[derive(Clone, Copy)]
struct FileDropZone {
    rect: Rect,
    layer: egui::LayerId,
    track: Option<u64>,
    scene: Option<u64>,
}

/// The zones one pass painted. A desktop drop arrives before the next pass
/// paints, so it is matched against the previous one.
#[derive(Clone, Default)]
struct FileDropZones {
    pass: u64,
    zones: Vec<FileDropZone>,
}

fn note_file_drop_zone(ui: &egui::Ui, rect: Rect, track: Option<u64>, scene: Option<u64>) {
    let rect = rect.intersect(ui.clip_rect());
    if !rect.is_positive() {
        return;
    }
    let pass = ui.ctx().cumulative_pass_nr();
    let zone = FileDropZone {
        rect,
        layer: ui.layer_id(),
        track,
        scene,
    };
    ui.ctx().data_mut(|data| {
        let noted = data.get_temp_mut_or_default::<FileDropZones>(egui::Id::NULL);
        if noted.pass != pass {
            noted.pass = pass;
            noted.zones.clear();
        }
        noted.zones.push(zone);
    });
}

/// The visible zone under a desktop drag. Anything floating above it wins.
fn file_drop_zone_at(ctx: &egui::Context, at: Pos2) -> Option<FileDropZone> {
    let pass = ctx.cumulative_pass_nr();
    let zone = ctx.data_mut(|data| {
        let noted = data.get_temp_mut_or_default::<FileDropZones>(egui::Id::NULL);
        (noted.pass.checked_add(1) == Some(pass))
            .then(|| noted.zones.iter().rev().find(|zone| zone.rect.contains(at)))
            .flatten()
            .copied()
    })?;
    (ctx.layer_id_at(at) == Some(zone.layer)).then_some(zone)
}

/// Label that follows the pointer while a Library item is dragged.
fn paint_library_drag_ghost(ctx: &egui::Context) {
    let Some(item) = egui::DragAndDrop::payload::<LibraryItem>(ctx) else {
        return;
    };
    let Some(pointer) = ctx.input(|input| input.pointer.latest_pos()) else {
        return;
    };
    paint_drag_label(ctx, pointer, &item.label());
}

fn drag_painter(ctx: &egui::Context) -> egui::Painter {
    ctx.layer_painter(egui::LayerId::new(
        egui::Order::Tooltip,
        egui::Id::new("library_drag_ghost"),
    ))
}

fn paint_drag_label(ctx: &egui::Context, pointer: Pos2, label: &str) {
    let painter = drag_painter(ctx);
    let text = format!("+ {}", label.to_uppercase());
    let galley = painter.layout_no_wrap(text, eg_mono(10.0), EG_VOID);
    let rect = Rect::from_min_size(
        pointer + Vec2::new(14.0, 10.0),
        galley.size() + Vec2::new(12.0, 8.0),
    );
    painter.rect_filled(rect, 2.0, EG_EMBER);
    painter.galley(rect.min + Vec2::new(6.0, 4.0), galley, EG_VOID);
}

/// Sample backing a Library sample row, for cue-loaded pad/sampler targets.
fn library_item_sample_ref(item: &LibraryItem) -> Option<SampleRef> {
    match item {
        LibraryItem::Sample(path) => Some(SampleRef::File { path: path.clone() }),
        LibraryItem::FactorySample(pack, path, _) => Some(SampleRef::Content {
            pack: pack.clone(),
            path: path.clone(),
        }),
        _ => None,
    }
}

impl Studio {
    /// Apply a dropped Library item to `target` (a track id), or to a new
    /// track when dropped on empty Arrangement space.
    fn apply_library_drop(&mut self, target: Option<u64>, item: LibraryItem) {
        self.apply_library_drop_at(target, item, DeviceInsertPosition::Auto);
    }

    /// The browser toolbar swap key: arm in-place replacement for the
    /// selected DRUM RACK pad or MIDI track's instrument, or turn it off.
    fn toggle_hot_swap_target(&mut self) {
        if self.library.hot_swap.is_some() {
            self.library.hot_swap = None;
            self.status = "hot-swap off".into();
            return;
        }
        let Some(track_id) = self.selected_track else {
            self.status = "select a midi track or drum pad, then arm swap".into();
            return;
        };
        let Some(track) = self
            .project
            .tracks
            .iter()
            .find(|track| track.id == track_id)
        else {
            self.status = "select a midi track or drum pad, then arm swap".into();
            return;
        };
        if track.kind != TrackKind::Midi {
            self.status = "select a midi track, or press swap on an effect card".into();
            return;
        }
        if Self::instrument_rack(track).is_some() {
            self.status = "select a chain inside the instrument rack to change its device".into();
            return;
        }
        let target = self.instrument_swap_target(track_id);
        self.library.hot_swap = Some(target);
        if let HotSwapTarget::Pad { pad, .. } = target {
            self.status = format!(
                "hot-swap on: pad {:02} · click a library sound to replace it in place",
                pad + 1
            );
        } else {
            self.status =
                "hot-swap on: selected instrument · click a library synth or preset to swap it"
                    .into();
        }
    }

    /// What a swap key on this MIDI track arms: the selected pad of a flat
    /// DRUM RACK, otherwise the whole instrument.
    fn instrument_swap_target(&self, track: u64) -> HotSwapTarget {
        let is_drum = self.project.tracks.iter().any(|candidate| {
            candidate.id == track
                && candidate
                    .instrument
                    .as_ref()
                    .is_some_and(|instrument| instrument.bank == DRUM_RACK_BANK)
        });
        if !is_drum {
            return HotSwapTarget::Instrument { track };
        }
        let (bank, pad) = if self.drum_ui.track == Some(track) {
            (
                self.drum_ui.bank,
                self.drum_ui.selected_pad.min(DRUM_PADS - 1),
            )
        } else {
            (daw_core::drum_rack::DrumBank::A, 0)
        };
        HotSwapTarget::Pad { track, bank, pad }
    }

    /// The swap key on an instrument card. A key press on another card moves
    /// the armed target there.
    fn toggle_instrument_swap(&mut self, track: u64) {
        if self.library.hot_swap != Some(self.instrument_swap_target(track)) {
            self.library.hot_swap = None;
        }
        self.selected_track = Some(track);
        self.toggle_hot_swap_target();
        self.library.focus_requested = self.library.hot_swap.is_some();
    }

    /// The swap key on a built-in effect card, on a track or the master.
    fn toggle_effect_swap(&mut self, owner: u64, uid: u64) {
        if self.armed_effect(owner) == Some(uid) {
            self.library.hot_swap = None;
            self.status = "hot-swap off".into();
            return;
        }
        self.library.hot_swap = Some(HotSwapTarget::Effect { owner, uid });
        self.library.swapped_effects.clear();
        self.library.focus_requested = true;
        self.status = "hot-swap on: effect · click a library effect to replace it in place".into();
    }

    /// The effect that hot-swap would replace. After undo steps that is the
    /// one an earlier swap took out.
    fn armed_effect(&self, on: u64) -> Option<u64> {
        let Some(HotSwapTarget::Effect { owner, uid }) = self.library.hot_swap else {
            return None;
        };
        let chain = self.effect_chain(owner).filter(|_| owner == on)?;
        std::iter::once(uid)
            .chain(self.library.swapped_effects.iter().rev().copied())
            .find(|uid| chain.iter().any(|effect| effect.uid == *uid))
    }

    /// Put a new effect in the armed one's place, on or bypassed as it was.
    fn swap_effect(&mut self, owner: u64, kind: BuiltinEffectKind) {
        let Some(old) = self.armed_effect(owner) else {
            self.library.hot_swap = None;
            self.status = "hot-swap target is gone; swap off".into();
            return;
        };
        if let Some(reason) = self.insert_lock_reason() {
            self.status = reason.into();
            return;
        }
        if self.recorder.is_some() || self.midi_take.is_some() {
            self.status = "finish the take before swapping effects".into();
            return;
        }
        if self.arrangement_frozen_track(owner) {
            self.status = "unfreeze the track before swapping effects".into();
            return;
        }
        let Some(chain) = self.effect_chain_mut(owner) else {
            return;
        };
        let structure_before = effect_chain_structure(chain);
        let Some(slot) = chain.iter_mut().find(|effect| effect.uid == old) else {
            return;
        };
        let mut effect = BuiltinEffect::new(kind);
        effect.enabled = slot.enabled;
        let uid = effect.uid;
        *slot = effect;
        if let Some(order) = self
            .project
            .track_mut(owner)
            .and_then(|track| track.device_chain.as_mut())
        {
            for entry in &mut order.effects {
                if *entry == TrackEffectRef::Builtin(old) {
                    *entry = TrackEffectRef::Builtin(uid);
                }
            }
        }
        self.presets.current.remove(&(owner, old));
        self.effect_chain_edited(owner, &structure_before);
        self.library.hot_swap = Some(HotSwapTarget::Effect { owner, uid });
        self.library.swapped_effects.push(old);
        self.status = format!(
            "hot-swapped to {} · undo restores the previous effect",
            kind.label()
        );
    }

    /// Replace the armed pad or instrument in place with a clicked Library
    /// item. Returns true when the item belongs to the swap target (applied
    /// or refused with a status), false for unrelated row types.
    fn apply_hot_swap_item(&mut self, item: &LibraryItem) -> bool {
        let Some(target) = self.library.hot_swap else {
            return false;
        };
        match target {
            HotSwapTarget::Pad { track, bank, pad } => {
                let Some(sample) = library_item_sample_ref(item) else {
                    return false;
                };
                let name = sample.label();
                let factory = matches!(sample, SampleRef::Factory { .. });
                match self.request_hot_swap_pad_sample(track, bank, pad, sample, false) {
                    PadSwapOutcome::Applied => {
                        self.status = format!(
                            "hot-swapped pad {:02} · undo restores the previous sample",
                            pad + 1
                        );
                    }
                    PadSwapOutcome::AppliedUnchanged => {
                        self.status = if factory {
                            format!("pad {:02} already plays {name}", pad + 1)
                        } else {
                            format!("pad {:02} already plays {name} · audio refreshed", pad + 1)
                        };
                    }
                    PadSwapOutcome::Pending => {
                        self.status = format!(
                            "pad {:02}: loading {name} · current sound stays until ready",
                            pad + 1
                        );
                    }
                    PadSwapOutcome::Rejected => {
                        if !self
                            .project
                            .tracks
                            .iter()
                            .any(|candidate| candidate.id == track)
                        {
                            self.library.hot_swap = None;
                            self.status = "hot-swap target is gone; swap off".into();
                        }
                    }
                }
                true
            }
            HotSwapTarget::Effect { owner, .. } => {
                let LibraryItem::Effect(kind) = item else {
                    return false;
                };
                self.swap_effect(owner, *kind);
                true
            }
            HotSwapTarget::Instrument { track }
                if self.native_kind(track) == Some(NativeKind::Sampler)
                    && library_item_sample_ref(item).is_some() =>
            {
                if let Some(sample) = library_item_sample_ref(item) {
                    self.request_sampler_swap(track, sample);
                }
                true
            }
            HotSwapTarget::Instrument { track } => {
                let compatible = matches!(
                    item,
                    LibraryItem::Instrument(_)
                        | LibraryItem::Device(..)
                        | LibraryItem::Native(_)
                        | LibraryItem::FactoryInstrument(..)
                        | LibraryItem::FactoryKit(..)
                );
                if !compatible {
                    return false;
                }
                let Some(track_state) = self
                    .project
                    .tracks
                    .iter()
                    .find(|candidate| candidate.id == track)
                else {
                    self.library.hot_swap = None;
                    self.status = "hot-swap target is gone; swap off".into();
                    return true;
                };
                if track_state.kind != TrackKind::Midi {
                    self.library.hot_swap = None;
                    self.status = "hot-swap target is gone; swap off".into();
                    return true;
                }
                if Self::instrument_rack(track_state).is_some() {
                    // A flat-instrument loader refuses rack tracks; reject the
                    // whole attempt here before touching selection, devices or
                    // the project, including factory kits and presets.
                    self.status =
                        "select a chain inside the instrument rack to change its device".into();
                    return true;
                }
                if self.recorder.is_some() || self.midi_take.is_some() {
                    self.status = "finish the take before swapping instruments".into();
                    return true;
                }
                let assigned_bank = if let LibraryItem::Instrument(_) = item {
                    let Some(bank) = self.default_bank_name() else {
                        self.error =
                            Some("install a soundfont bank before assigning a preset.".into());
                        self.status = "install a soundfont bank before assigning a preset".into();
                        return true;
                    };
                    Some(bank)
                } else {
                    None
                };
                let factory_kit = if let LibraryItem::FactoryKit(pack, index) = item {
                    let kit = self
                        .factory
                        .library
                        .as_ref()
                        .and_then(|library| library.pack(pack))
                        .and_then(|pack| pack.manifest.kits.get(*index))
                        .cloned();
                    if kit.is_none() {
                        return true;
                    }
                    kit
                } else {
                    None
                };
                if let LibraryItem::Native(bank) = item
                    && daw_core::native_device(bank).is_none()
                    && daw_engine::NativeKind::from_bank(bank).is_none()
                {
                    return true;
                }
                let prior = self.selected_track;
                let before_instrument = self
                    .project
                    .tracks
                    .iter()
                    .find(|candidate| candidate.id == track)
                    .and_then(|candidate| candidate.instrument.clone());
                self.selected_track = Some(track);
                let applied = match item {
                    LibraryItem::Instrument(preset) => {
                        self.assign_preset_to_selected_or_new(*preset);
                        assigned_bank.is_some_and(|bank| {
                            self.project
                                .tracks
                                .iter()
                                .find(|candidate| candidate.id == track)
                                .and_then(|candidate| candidate.instrument.as_ref())
                                .is_some_and(|instrument| instrument.bank == bank)
                        })
                    }
                    LibraryItem::Device(kind, preset) => {
                        self.assign_native_device(*kind, *preset);
                        self.project
                            .tracks
                            .iter()
                            .find(|candidate| candidate.id == track)
                            .and_then(|candidate| candidate.instrument.as_ref())
                            .is_some_and(|instrument| instrument.bank == kind.bank())
                    }
                    LibraryItem::Native(bank) => {
                        self.load_native_device(Some(track), bank);
                        self.project
                            .tracks
                            .iter()
                            .find(|candidate| candidate.id == track)
                            .and_then(|candidate| candidate.instrument.as_ref())
                            != before_instrument.as_ref()
                    }
                    LibraryItem::FactoryInstrument(pack, sfz, name) => {
                        self.load_factory_instrument(Some(track), pack, sfz, name);
                        self.project
                            .tracks
                            .iter()
                            .find(|candidate| candidate.id == track)
                            .and_then(|candidate| candidate.instrument.as_ref())
                            != before_instrument.as_ref()
                    }
                    LibraryItem::FactoryKit(pack, _) => factory_kit
                        .as_ref()
                        .is_some_and(|kit| self.load_factory_kit(Some(track), pack, kit)),
                    _ => false,
                };
                if !applied {
                    self.selected_track = prior;
                    return true;
                }
                self.status = format!(
                    "hot-swapped the instrument on track {track} · undo restores the previous device"
                );
                true
            }
        }
    }

    /// Current flat DRUM RACK target for one pad, or None when the track is
    /// missing, not a flat drum rack, rack-backed, or the pad note is invalid.
    fn pad_swap_target_state(
        &self,
        track_id: u64,
        bank: daw_core::drum_rack::DrumBank,
        pad: usize,
    ) -> Option<PadSwapTargetState> {
        let track = self
            .project
            .tracks
            .iter()
            .find(|track| track.id == track_id)?;
        if track.kind != TrackKind::Midi || Self::instrument_rack(track).is_some() {
            return None;
        }
        let instrument = track.instrument.as_ref()?;
        if instrument.bank != DRUM_RACK_BANK || bank.note(pad).is_none() || pad >= DRUM_PADS {
            return None;
        }
        let expected_pad = PadSwapPadSnapshot::capture(
            instrument
                .drum_rack
                .as_ref()
                .and_then(|rack| rack.pad(bank, pad)),
        );
        Some(PadSwapTargetState {
            track: track_id,
            bank,
            pad,
            instrument_uid: instrument.uid,
            expected_pad,
        })
    }

    fn pad_swap_unavailable_status(&self, track_id: u64) -> &'static str {
        if self
            .project
            .tracks
            .iter()
            .find(|track| track.id == track_id)
            .is_some_and(|track| Self::instrument_rack(track).is_some())
        {
            "select a chain inside the instrument rack to change its device"
        } else {
            "hot-swap needs a drum rack pad"
        }
    }

    /// Keep only native sample buffers the current project references, so
    /// swapped-out or superseded hot-swap buffers are freed promptly.
    fn prune_native_sample_cache(&mut self) {
        let referenced: HashSet<SampleRef> =
            project_native_samples(&self.project).into_iter().collect();
        self.native_samples
            .slots
            .retain(|sample, _| referenced.contains(sample));
    }

    fn track_is_frozen(&self, track_id: u64) -> bool {
        self.project
            .tracks
            .iter()
            .find(|track| track.id == track_id)
            .is_some_and(|track| track.frozen.is_some())
    }

    /// Arrangement freeze blocks edits to the Arrangement destination;
    /// Session keeps using the live instrument on the same track.
    fn arrangement_frozen_track(&self, track_id: u64) -> bool {
        self.view == View::Arrangement && self.track_is_frozen(track_id)
    }

    /// Revalidate a captured drop view as well as the current view so an
    /// Arrangement gesture cannot commit after the user switches to Session,
    /// while a Session gesture remains allowed in Session on a frozen track.
    fn drop_track_frozen_blocked(&self, track_id: u64, drop_view: View) -> bool {
        self.track_is_frozen(track_id)
            && (drop_view == View::Arrangement || self.view == View::Arrangement)
    }

    /// Apply a validated pad swap as one project edit and refresh the live
    /// params. The decoded sample is inserted before this is called.
    fn apply_pad_sample_swap(
        &mut self,
        target: &PadSwapTargetState,
        sample: SampleRef,
        select_pad: bool,
        view: View,
    ) -> Option<PadMutation> {
        if self.drop_track_frozen_blocked(target.track, view) {
            self.status =
                "pad unchanged: unfreeze the track in arrangement before editing its pad".into();
            return None;
        }
        if self
            .pad_swap_target_state(target.track, target.bank, target.pad)
            .as_ref()
            != Some(target)
        {
            return None;
        }
        let updated = {
            let instrument = self
                .project
                .track_mut(target.track)
                .and_then(|track| track.instrument.as_mut())?;
            if instrument.uid != target.instrument_uid || instrument.bank != DRUM_RACK_BANK {
                return None;
            }
            let uid = instrument.uid;
            let rack = instrument
                .drum_rack
                .get_or_insert_with(DrumRackState::default);
            let kit_changed = target.bank == daw_core::drum_rack::DrumBank::A && rack.kit.is_some();
            let slot = rack.pad_mut(target.bank, target.pad)?;
            slot.sample = Some(sample);
            slot.layers = None;
            slot.region = None;
            slot.fade_in_ms = 0;
            slot.fade_out_ms = 0;
            slot.reversed = false;
            if target.bank == daw_core::drum_rack::DrumBank::A {
                rack.kit = None;
            }
            let after_pad = PadSwapPadSnapshot::capture(rack.pad(target.bank, target.pad));
            let mutation = if kit_changed || after_pad != target.expected_pad {
                PadMutation::Changed
            } else {
                PadMutation::Unchanged
            };
            (uid, daw_engine::DrumRackParams::from_state(rack), mutation)
        };
        if let Some(handle) = self.drum_rack_handles.get(&(target.track, updated.0)) {
            handle.set_params(updated.1);
        }
        if updated.2 == PadMutation::Changed {
            self.dirty = true;
            self.soundfont_rebuild_pending = true;
        }
        if select_pad
            && self.selected_track == Some(target.track)
            && self.drum_ui.track == Some(target.track)
            && self.drum_ui.bank == target.bank
        {
            self.drum_ui.selected_pad = target.pad;
            // This is a managed assignment, not newer user navigation: refresh
            // the observed snapshot without advancing selection_nav so a
            // later pending gesture with the same generation still selects.
            let snapshot = self.pad_selection_snapshot();
            self.library.pad_load.observed_selection = Some(snapshot);
        }
        Some(updated.2)
    }

    /// Request a DRUM RACK pad sample change. Unsupported extensions and
    /// rack-backed tracks are rejected before mutation; metadata checks and
    /// decoding for supported file extensions run on the single bounded
    /// worker while the old pad keeps sounding. Only a still-current
    /// successful decode commits the edit.
    fn request_pad_sample_swap(
        &mut self,
        track_id: u64,
        bank: daw_core::drum_rack::DrumBank,
        pad: usize,
        sample: SampleRef,
        select_pad: bool,
    ) -> PadSwapOutcome {
        self.request_pad_sample_swap_origin(track_id, bank, pad, sample, select_pad, false)
    }

    fn request_hot_swap_pad_sample(
        &mut self,
        track_id: u64,
        bank: daw_core::drum_rack::DrumBank,
        pad: usize,
        sample: SampleRef,
        select_pad: bool,
    ) -> PadSwapOutcome {
        self.request_pad_sample_swap_origin(track_id, bank, pad, sample, select_pad, true)
    }

    fn request_pad_sample_swap_origin(
        &mut self,
        track_id: u64,
        bank: daw_core::drum_rack::DrumBank,
        pad: usize,
        sample: SampleRef,
        select_pad: bool,
        hot_swap: bool,
    ) -> PadSwapOutcome {
        let selection_nav = self.sync_pad_selection_navigation();
        let intent_seq = self.library.pad_load.next_intent_seq();
        self.request_pad_sample_swap_with_intent(
            track_id,
            bank,
            pad,
            sample,
            select_pad,
            hot_swap,
            selection_nav,
            None,
            None,
            intent_seq,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn request_pad_sample_swap_with_intent(
        &mut self,
        track_id: u64,
        bank: daw_core::drum_rack::DrumBank,
        pad: usize,
        sample: SampleRef,
        select_pad: bool,
        hot_swap: bool,
        selection_nav: u64,
        expected_target: Option<&PadSwapTargetState>,
        baseline_epoch: Option<u64>,
        intent_seq: u64,
        intent_view: Option<View>,
    ) -> PadSwapOutcome {
        if self.recorder.is_some() || self.midi_take.is_some() {
            self.status = "finish the take before changing pad samples".into();
            return PadSwapOutcome::Rejected;
        }
        let intent_view = intent_view.unwrap_or(self.view);
        if self.drop_track_frozen_blocked(track_id, intent_view) {
            self.status =
                "pad unchanged: unfreeze the track in arrangement before editing its pad".into();
            return PadSwapOutcome::Rejected;
        }
        if let SampleRef::File { path } = &sample
            && !is_supported_audio_path(path)
        {
            self.status = format!("pad unchanged: unsupported audio file: {}", path.display());
            return PadSwapOutcome::Rejected;
        }
        let from_drop = expected_target.is_some();
        let generation = self.factory.previewer.clear_generation;
        let current = self.pad_swap_target_state(track_id, bank, pad);
        let current_epoch = current.as_ref().map(|state| {
            self.library
                .pad_load
                .lineage
                .observe_pad(generation, state.clone())
        });
        let (target, accepted_epoch) = if let Some(expected) = expected_target {
            let (Some(baseline_epoch), Some(current), Some(epoch)) =
                (baseline_epoch, current, current_epoch)
            else {
                self.status = "drop ignored: pad target changed while classifying".into();
                return PadSwapOutcome::Rejected;
            };
            if !self.library.pad_load.lineage.pad_snapshot_matches(
                generation,
                &current,
                epoch,
                expected,
                baseline_epoch,
                intent_seq,
            ) {
                self.status = "drop ignored: pad target changed while classifying".into();
                return PadSwapOutcome::Rejected;
            }
            (current, epoch)
        } else {
            let (Some(current), Some(epoch)) = (current, current_epoch) else {
                self.status = self.pad_swap_unavailable_status(track_id).into();
                return PadSwapOutcome::Rejected;
            };
            (current, epoch)
        };
        if self
            .library
            .pad_load
            .pending
            .as_ref()
            .is_some_and(|pending| pending.intent_seq > intent_seq)
        {
            self.status = "drop ignored: a newer pad edit is pending".into();
            return PadSwapOutcome::Rejected;
        }
        if from_drop
            && let Some(applied) = self
                .library
                .pad_load
                .lineage
                .pad_newer_managed_intent(generation, &target, intent_seq)
        {
            self.status = if applied {
                "drop ignored: a newer pad edit was already applied".into()
            } else {
                "drop ignored: a newer pad edit was requested".into()
            };
            return PadSwapOutcome::Rejected;
        }
        let mut job_select_pad = select_pad;
        let mut job_selection_nav = selection_nav;
        let mut job_library_hot_swap = hot_swap;
        let mut job_from_drop = from_drop;
        let mut job_intent_seq = intent_seq;
        let job_latest_from_drop = from_drop;
        if let Some(pending) = self.library.pad_load.pending.as_ref().filter(|pending| {
            pending.generation == generation
                && pending.rate == self.sample_rate
                && pending.target == target
                && pending.sample == sample
        }) && pending.accepted_epoch == accepted_epoch
        {
            // The newest compatible gesture owns selection policy: a later
            // Library activation (select_pad=false) clears an older OS drop's
            // navigation intent, while a later OS drop selects its target.
            let merged_select = select_pad;
            let merged_from_drop = pending.from_drop | from_drop;
            let merged_intent = pending.intent_seq.max(intent_seq);
            if !pending.started.load(Ordering::Acquire) {
                if let Some(pending) = self.library.pad_load.pending.as_mut() {
                    pending.intent_seq = merged_intent;
                    pending.accepted_epoch = accepted_epoch;
                    pending.from_drop = merged_from_drop;
                    pending.select_pad = merged_select;
                    pending.selection_nav = selection_nav;
                    pending.latest_from_drop = from_drop;
                    pending.library_hot_swap = hot_swap;
                    pending.view = intent_view;
                }
                self.library.pad_load.lineage.note_pad_managed_intent(
                    generation,
                    &target,
                    merged_intent,
                );
                return PadSwapOutcome::Pending;
            }
            // A fresh activation must revalidate file contents instead
            // of reusing a started decode; only compatible-epoch request
            // effects (selection/provenance/intent) transfer.
            job_select_pad = merged_select;
            job_selection_nav = selection_nav;
            job_library_hot_swap = hot_swap;
            job_from_drop = merged_from_drop;
            job_intent_seq = merged_intent;
        }
        self.library
            .pad_load
            .lineage
            .note_pad_managed_intent(generation, &target, job_intent_seq);
        self.library.pad_load.cancel_pending();
        self.native_samples.set_rate(self.sample_rate);
        // Only synthesized factory voices have no filesystem identity and
        // may use an already-decoded cached buffer directly. File-backed
        // samples are always re-validated/re-decoded on the worker, even on
        // a cache hit, so a deleted or invalid path is never persisted.
        if matches!(&sample, SampleRef::Factory { .. })
            && self.native_samples.ready(&sample).is_some()
        {
            let effective_select =
                job_select_pad && job_selection_nav == self.library.pad_load.selection_nav;
            match self.apply_pad_sample_swap(&target, sample, effective_select, intent_view) {
                Some(mutation) => {
                    self.record_pad_commit(&target, job_intent_seq);
                    self.prune_native_sample_cache();
                    return match mutation {
                        PadMutation::Changed => PadSwapOutcome::Applied,
                        PadMutation::Unchanged => PadSwapOutcome::AppliedUnchanged,
                    };
                }
                None => {
                    self.status = "pad unchanged: target changed before the swap applied".into();
                    return PadSwapOutcome::Rejected;
                }
            }
        }
        let cancel = Arc::new(PadAtomicBool::new(false));
        let started = Arc::new(PadAtomicBool::new(false));
        let (sender, receiver) = std::sync::mpsc::channel();
        let job = PadLoadJob {
            sample: sample.clone(),
            rate: self.sample_rate,
            cancel,
            started: Arc::clone(&started),
            result: sender,
        };
        let pending = PadLoadPending {
            target,
            sample,
            select_pad: job_select_pad,
            selection_nav: job_selection_nav,
            generation,
            rate: self.sample_rate,
            intent_seq: job_intent_seq,
            accepted_epoch,
            view: intent_view,
            from_drop: job_from_drop,
            latest_from_drop: job_latest_from_drop,
            library_hot_swap: job_library_hot_swap,
            started,
            pin_token: None,
            decoded: None,
            receiver,
        };
        if let Err(error) = self.library.pad_load.submit(job, pending) {
            self.status = format!("pad unchanged: {error}");
            return PadSwapOutcome::Rejected;
        }
        self.prune_native_sample_cache();
        PadSwapOutcome::Pending
    }

    fn record_pad_commit(&mut self, target: &PadSwapTargetState, intent_seq: u64) {
        let Some(target_after) = self.pad_swap_target_state(target.track, target.bank, target.pad)
        else {
            return;
        };
        let generation = self.factory.previewer.clear_generation;
        self.library
            .pad_load
            .lineage
            .record_pad_managed(generation, target_after, intent_seq);
    }

    fn finish_pad_swap(&mut self, pending: PadLoadPending, decoded: NativeSample) {
        if self.recorder.is_some() || self.midi_take.is_some() {
            self.status = "pad unchanged: finish the take before changing pad samples".into();
            self.prune_native_sample_cache();
            return;
        }
        if pending.rate != self.sample_rate
            || pending.generation != self.factory.previewer.clear_generation
        {
            self.status = "pad unchanged: target changed while loading".into();
            self.prune_native_sample_cache();
            return;
        }
        if self.drop_track_frozen_blocked(pending.target.track, pending.view) {
            self.status =
                "pad unchanged: unfreeze the track in arrangement before editing its pad".into();
            self.prune_native_sample_cache();
            return;
        }
        let Some(current) = self.pad_swap_target_state(
            pending.target.track,
            pending.target.bank,
            pending.target.pad,
        ) else {
            self.status = "pad unchanged: target changed while loading".into();
            self.prune_native_sample_cache();
            return;
        };
        let current_epoch = self
            .library
            .pad_load
            .lineage
            .observe_pad(pending.generation, current.clone());
        if current != pending.target || current_epoch != pending.accepted_epoch {
            self.status = "pad unchanged: target changed while loading".into();
            self.prune_native_sample_cache();
            return;
        }
        // A successful delivery is a discrete edit, even if an earlier
        // change and a later recipe confirmation share this frame.
        let selection = self.editor_selection();
        self.history.observe(&mut self.project, selection, false);
        self.native_samples.set_rate(self.sample_rate);
        self.native_samples
            .slots
            .insert(pending.sample.clone(), NativeSampleSlot::Ready(decoded));
        // A selection intent older than the latest explicit pad navigation
        // must not pull focus back when this delayed load commits.
        self.sync_pad_selection_navigation();
        let select_pad =
            pending.select_pad && pending.selection_nav == self.library.pad_load.selection_nav;
        let mutation = match self.apply_pad_sample_swap(
            &pending.target,
            pending.sample.clone(),
            select_pad,
            pending.view,
        ) {
            Some(mutation) => mutation,
            None => {
                self.status = "pad unchanged: target changed before the swap applied".into();
                self.prune_native_sample_cache();
                return;
            }
        };
        if mutation == PadMutation::Unchanged
            && !matches!(pending.sample, SampleRef::Factory { .. })
        {
            self.soundfont_rebuild_pending = true;
        }
        let selection = self.editor_selection();
        self.history.observe(&mut self.project, selection, false);
        self.record_pad_commit(&pending.target, pending.intent_seq);
        let refreshed = !matches!(pending.sample, SampleRef::Factory { .. });
        self.status = match mutation {
            PadMutation::Changed if pending.latest_from_drop => format!(
                "pad {:02} now plays {} · undo restores the previous sample",
                pending.target.pad + 1,
                pending.sample.label()
            ),
            PadMutation::Changed if pending.library_hot_swap => format!(
                "hot-swapped pad {:02} · undo restores the previous sample",
                pending.target.pad + 1
            ),
            PadMutation::Changed => format!(
                "loaded into pad {:02} · undo restores the previous sample",
                pending.target.pad + 1
            ),
            PadMutation::Unchanged if refreshed => format!(
                "pad {:02} already plays {} · audio refreshed",
                pending.target.pad + 1,
                pending.sample.label()
            ),
            PadMutation::Unchanged => format!(
                "pad {:02} already plays {}",
                pending.target.pad + 1,
                pending.sample.label()
            ),
        };
        self.prune_native_sample_cache();
    }

    /// Retire unresolved OS pad gestures once their captured destination
    /// snapshot and baseline epoch are no longer valid under the same exact /
    /// managed-predecessor reconciliation rule used at dispatch. This also
    /// retires missing/replaced racks without waiting for classifier IO.
    fn retire_invalid_os_pad_gestures(&mut self) {
        let generation = self.factory.previewer.clear_generation;
        let gestures = self.library.pad_load.active_pad_gestures.clone();
        let mut stale = Vec::new();
        for gesture in gestures {
            if gesture.key.generation != generation {
                stale.push(gesture.drop_seq);
                continue;
            }
            let Some(current) = self
                .pad_swap_target_state(
                    gesture.target.track,
                    gesture.target.bank,
                    gesture.target.pad,
                )
                .filter(|state| PadLineageKey::from_state(generation, state) == gesture.key)
            else {
                stale.push(gesture.drop_seq);
                continue;
            };
            let epoch = self
                .library
                .pad_load
                .lineage
                .observe_pad(generation, current.clone());
            if !self.library.pad_load.lineage.pad_snapshot_matches(
                generation,
                &current,
                epoch,
                &gesture.target,
                gesture.baseline_epoch,
                gesture.drop_seq,
            ) {
                stale.push(gesture.drop_seq);
            }
        }
        for seq in stale {
            self.library.pad_load.finish_os_pad_gesture(seq);
        }
    }

    /// Also called after a release frame finalizes the gesture. Never
    /// receive twice or unpin while the result is waiting behind a newer drop.
    fn drain_decoded_pad(&mut self) {
        let manager = &self.library.pad_load;
        let Some(pending) = manager.pending.as_ref() else {
            return;
        };
        if pending.decoded.is_none()
            || self.history.pending.is_some()
            || self.automation_gesture.is_some()
            || self.tap.burst_active(Instant::now())
            || (!pending.latest_from_drop && manager.pending_superseded_by_newer_os_pad(pending))
        {
            return;
        }
        let mut pending = self.library.pad_load.take_pending().expect("checked above");
        let decoded = pending.decoded.take().expect("checked above");
        self.finish_pad_swap(pending, decoded);
        self.prune_idle_lineage();
    }

    /// Called once per frame from `poll_factory`: resolve the one current pad
    /// load, discard stale results after project replacement, and prune old
    /// buffers. Decoding never runs on the UI or audio thread.
    fn poll_pad_swap(&mut self, ctx: &egui::Context) {
        self.sync_pad_selection_navigation();
        self.retire_invalid_os_pad_gestures();
        let had_pending = self.library.pad_load.pending.is_some();
        let stale = self
            .library
            .pad_load
            .pending
            .as_ref()
            .is_some_and(|pending| {
                pending.generation != self.factory.previewer.clear_generation
                    || pending.rate != self.sample_rate
            });
        if stale {
            self.library.pad_load.cancel_pending();
            self.prune_native_sample_cache();
            self.prune_idle_lineage();
            return;
        }
        if self
            .library
            .pad_load
            .pending
            .as_ref()
            .is_some_and(|pending| {
                !pending.latest_from_drop
                    && self
                        .library
                        .pad_load
                        .pending_superseded_by_newer_os_pad(pending)
            })
        {
            ctx.request_repaint_after(Duration::from_millis(30));
            return;
        }
        let received = self.library.pad_load.pending.as_ref().and_then(|pending| {
            pending
                .decoded
                .is_none()
                .then(|| pending.receiver.try_recv())
        });
        match received {
            Some(Ok(Ok(decoded))) => {
                self.library
                    .pad_load
                    .pending
                    .as_mut()
                    .expect("checked above")
                    .decoded = Some(decoded);
            }
            Some(Ok(Err(error))) => {
                self.library.pad_load.take_pending();
                self.status = format!("pad unchanged: {error}");
                self.prune_native_sample_cache();
            }
            Some(Err(std::sync::mpsc::TryRecvError::Empty)) => {
                ctx.request_repaint_after(Duration::from_millis(30));
            }
            Some(Err(std::sync::mpsc::TryRecvError::Disconnected)) => {
                self.library.pad_load.take_pending();
                self.status = "pad unchanged: sample loader stopped".into();
                self.prune_native_sample_cache();
            }
            None => {}
        }
        if had_pending && self.library.pad_load.pending.is_none() {
            self.prune_idle_lineage();
        } else {
            self.drain_decoded_pad();
        }
    }

    /// Enter in the focused Library: load the selected item to the chosen
    /// target. An armed hot-swap always wins; else a sample goes to the
    /// selected drum pad or sampler, otherwise the selected track decides.
    fn activate_library_item(&mut self, item: LibraryItem) {
        if self.library.hot_swap.is_some() && self.apply_hot_swap_item(&item) {
            return;
        }
        if let Some(track) = self.selected_track {
            if let Some(sample) = library_item_sample_ref(&item) {
                let instrument = self
                    .project
                    .tracks
                    .iter()
                    .find(|candidate| candidate.id == track)
                    .and_then(|track| track.instrument.as_ref());
                if instrument.is_some_and(|instrument| instrument.bank == DRUM_RACK_BANK) {
                    let pad = self.drum_ui.selected_pad.min(DRUM_PADS - 1);
                    let bank = if self.drum_ui.track == Some(track) {
                        self.drum_ui.bank
                    } else {
                        daw_core::drum_rack::DrumBank::A
                    };
                    let name = sample.label();
                    let factory = matches!(sample, SampleRef::Factory { .. });
                    match self.request_pad_sample_swap(track, bank, pad, sample, false) {
                        PadSwapOutcome::Applied => {
                            self.status = format!(
                                "loaded into pad {:02} · undo restores the previous sample",
                                pad + 1
                            );
                        }
                        PadSwapOutcome::AppliedUnchanged => {
                            self.status = if factory {
                                format!("pad {:02} already plays {name}", pad + 1)
                            } else {
                                format!("pad {:02} already plays {name} · audio refreshed", pad + 1)
                            };
                        }
                        PadSwapOutcome::Pending => {
                            self.status = format!(
                                "pad {:02}: loading {name} · current sound stays until ready",
                                pad + 1
                            );
                        }
                        PadSwapOutcome::Rejected => {}
                    }
                    return;
                }
                if instrument.is_some_and(|instrument| instrument.bank == SAMPLER_BANK) {
                    self.set_sampler_sample(track, sample);
                    self.status =
                        "loaded into the sampler · undo restores the previous sample".into();
                    return;
                }
            }
            self.apply_library_drop(Some(track), item);
        } else {
            self.apply_library_drop(None, item);
        }
    }

    /// A covered pad/sampler must not fall through to audio import. If the
    /// backend supplies no release point, any overlap with a visible floating
    /// layer is ambiguous. Reject that WAV rather than guessing which part
    /// of the target the user could see. MIDI is position-independent.
    fn os_drop_target_covered(&self, ctx: &egui::Context, release: Option<Pos2>) -> bool {
        let overlays = if release.is_none() {
            ctx.memory(|memory| {
                memory
                    .layer_ids()
                    .filter(|layer| layer.order > egui::Order::Background)
                    .filter(|layer| memory.areas().is_visible(layer))
                    .filter_map(|layer| memory.area_rect(layer.id).map(|rect| (layer, rect)))
                    .collect::<Vec<_>>()
            })
        } else {
            Vec::new()
        };
        let covered = |rect: Rect, layer: egui::LayerId| {
            if !rect.is_positive() {
                return false;
            }
            if let Some(at) = release {
                return rect.contains(at) && ctx.layer_id_at(at) != Some(layer);
            }
            overlays.iter().any(|&(other, area)| {
                let area = ctx
                    .layer_transform_to_global(other)
                    .map_or(area, |t| t * area);
                let overlap = rect.intersect(area);
                overlap.is_positive() && ctx.layer_id_at(overlap.center()) != Some(layer)
            })
        };
        let generation = self.factory.previewer.clear_generation;
        if self.detail == Detail::Channel
            && !self.master_selected()
            && let Some(geometry) = self.drum_ui.pad_drop_geometry.as_ref()
            && geometry.pass_nr.checked_add(1) == Some(ctx.cumulative_pass_nr())
            && geometry.generation == generation
            && self.selected_track == Some(geometry.track)
            && self.drum_ui.track == Some(geometry.track)
            && self.drum_ui.bank as u8 == geometry.bank
            && self
                .project
                .tracks
                .iter()
                .find(|track| track.id == geometry.track)
                .and_then(|track| track.instrument.as_ref())
                .is_some_and(|instrument| {
                    instrument.uid == geometry.instrument_uid && instrument.bank == DRUM_RACK_BANK
                })
            && (geometry.detail_height - self.detail_height).abs() <= 0.01
            && geometry.detail_rect == self.detail_rect
            && geometry.content_rect == ctx.content_rect()
            && geometry
                .visible_pad_rects
                .iter()
                .any(|rect| covered(*rect, geometry.layer_id))
        {
            return true;
        }
        self.detail == Detail::Channel
            && !self.master_selected()
            && self
                .sampler_ui
                .drop_geometry
                .as_ref()
                .is_some_and(|geometry| {
                    geometry.pass_nr.checked_add(1) == Some(ctx.cumulative_pass_nr())
                        && geometry.generation == generation
                        && self.selected_track == Some(geometry.track)
                        && self
                            .project
                            .tracks
                            .iter()
                            .find(|track| track.id == geometry.track)
                            .and_then(|track| track.instrument.as_ref())
                            .is_some_and(|instrument| {
                                instrument.uid == geometry.instrument_uid
                                    && instrument.bank == SAMPLER_BANK
                            })
                        && (geometry.detail_height - self.detail_height).abs() <= 0.01
                        && geometry.detail_rect == self.detail_rect
                        && geometry.content_rect == ctx.content_rect()
                        && (covered(geometry.base_rect, geometry.layer_id)
                            || geometry
                                .zone_rect
                                .is_some_and(|zone| covered(zone, geometry.layer_id)))
                })
    }

    /// Folder drops are pointer-bound too: require the rendered Library
    /// rectangle and the background layer as the topmost layer at the point,
    /// so a floating History window cannot add a place on the hidden panel.
    fn os_drop_pointer_over_library(&self, ctx: &egui::Context, pointer: Pos2) -> bool {
        let panel = self.library.panel.intersect(ctx.content_rect());
        panel.is_positive()
            && panel.contains(pointer)
            && ctx.layer_id_at(pointer) == Some(egui::LayerId::background())
    }

    /// While desktop files hover the window, name the first one at the
    /// pointer and outline what a drop there would change.
    fn paint_file_drag(&mut self, ctx: &egui::Context, at: Option<Pos2>) {
        // winit can report the same path more than once during one drag.
        let hovered = ctx.input(|input| {
            let mut paths: Vec<PathBuf> = Vec::new();
            for path in input.raw.hovered_files.iter().filter_map(|file| file.path.as_ref()) {
                if !paths.contains(path) {
                    paths.push(path.clone());
                }
            }
            paths
        });
        let Some(first) = hovered.first() else {
            return;
        };
        // Drag motion sends no event that egui knows.
        ctx.request_repaint_after(Duration::from_millis(16));
        let Some(at) = at.filter(|at| ctx.content_rect().contains(*at)) else {
            return;
        };
        let mut color = EG_EMBER;
        let target = if !hovered.iter().any(|path| is_supported_audio_path(path)) {
            // A folder. MIDI makes its own tracks wherever it lands.
            (!hovered.iter().any(|path| is_midi_path(path))
                && self.os_drop_pointer_over_library(ctx, at))
            .then_some(self.library.panel)
        } else if let Some((_, _, pad)) = self.os_drop_pad_at(ctx, Some(at)) {
            self.drum_ui
                .pad_drop_geometry
                .as_ref()
                .map(|geometry| geometry.visible_pad_rects[pad])
        } else {
            self.os_drag_sampler_rect(ctx, at)
                .or_else(|| {
                    let zone = file_drop_zone_at(ctx, at)?;
                    if zone.scene.is_some_and(|scene| {
                        self.project.tracks.iter().any(|track| {
                            Some(track.id) == zone.track && track.session_slots.contains_key(&scene)
                        })
                    }) {
                        color = EG_SMOKE;
                    }
                    Some(zone.rect)
                })
        };
        if let Some(rect) = target {
            drag_painter(ctx).rect_stroke(
                rect.shrink(1.0),
                2.0,
                Stroke::new(1.5_f32, color),
                egui::StrokeKind::Inside,
            );
        }
        let name = first.file_stem().unwrap_or_default().to_string_lossy();
        let label = match hovered.len() {
            1 => name.into_owned(),
            files => format!("{name} and {} more", files - 1),
        };
        paint_drag_label(ctx, at, &label);
    }

    fn os_drag_sampler_rect(&self, ctx: &egui::Context, at: Pos2) -> Option<Rect> {
        let geometry = self.sampler_ui.drop_geometry.as_ref()?;
        if self.detail != Detail::Channel
            || self.selected_track != Some(geometry.track)
            || self.arrangement_frozen_track(geometry.track)
            || geometry.pass_nr.checked_add(1) != Some(ctx.cumulative_pass_nr())
            || !geometry.clip_rect.contains(at)
            || ctx.layer_id_at(at) != Some(geometry.layer_id)
        {
            return None;
        }
        geometry
            .zone_rect
            .into_iter()
            .chain([geometry.base_rect])
            .find(|rect| rect.contains(at))
            .map(|rect| rect.intersect(geometry.clip_rect))
    }

    fn os_drop_pad_at(
        &mut self,
        ctx: &egui::Context,
        pointer: Option<Pos2>,
    ) -> Option<(u64, daw_core::drum_rack::DrumBank, usize)> {
        let Some(pointer) = pointer else {
            self.drum_ui.clear_pad_drop_geometry();
            return None;
        };
        if self.detail != Detail::Channel || self.master_selected() {
            self.drum_ui.clear_pad_drop_geometry();
            return None;
        }
        let Some(track_id) = self.selected_track else {
            self.drum_ui.clear_pad_drop_geometry();
            return None;
        };
        let Some(track) = self
            .project
            .tracks
            .iter()
            .find(|track| track.id == track_id)
        else {
            self.drum_ui.clear_pad_drop_geometry();
            return None;
        };
        if track.kind != TrackKind::Midi
            || self.drum_ui.track != Some(track_id)
            || self.native_kind(track_id) != Some(NativeKind::DrumRack)
            || (self.view == View::Arrangement && track.frozen.is_some())
        {
            self.drum_ui.clear_pad_drop_geometry();
            return None;
        }
        let Some(instrument_uid) = track
            .instrument
            .as_ref()
            .filter(|instrument| instrument.bank == DRUM_RACK_BANK)
            .map(|instrument| instrument.uid)
        else {
            self.drum_ui.clear_pad_drop_geometry();
            return None;
        };
        let bank = self.drum_ui.bank;
        let geometry = self.drum_ui.pad_drop_geometry.as_ref()?;
        #[cfg(test)]
        if geometry.test_fixture {
            let pad = self.drum_ui.pad_rects.iter().position(|rect| {
                rect.width() > 0.0 && rect.height() > 0.0 && rect.contains(pointer)
            })?;
            return Some((track_id, bank, pad));
        }
        let valid = geometry.pass_nr.checked_add(1) == Some(ctx.cumulative_pass_nr())
            && geometry.generation == self.factory.previewer.clear_generation
            && geometry.track == track_id
            && geometry.instrument_uid == instrument_uid
            && geometry.bank == bank as u8
            && geometry.content_rect == ctx.content_rect()
            && (geometry.detail_height - self.detail_height).abs() <= 0.01
            && geometry.detail_rect == self.detail_rect
            && geometry.clip_rect.contains(pointer)
            && ctx.layer_id_at(pointer) == Some(geometry.layer_id);
        if !valid {
            self.drum_ui.clear_pad_drop_geometry();
            return None;
        }
        let pad = geometry
            .visible_pad_rects
            .iter()
            .position(|rect| rect.is_positive() && rect.contains(pointer));
        pad.map(|pad| (track_id, bank, pad))
    }

    fn current_sampler_state(&self, track_id: u64, instrument_uid: u64) -> Option<SamplerState> {
        let track = self
            .project
            .tracks
            .iter()
            .find(|track| track.id == track_id)?;
        if track.kind != TrackKind::Midi || Self::instrument_rack(track).is_some() {
            return None;
        }
        let instrument = track.instrument.as_ref()?;
        (instrument.uid == instrument_uid && instrument.bank == SAMPLER_BANK)
            .then(|| instrument.sampler.clone().unwrap_or_default())
    }

    /// Sampler drop target for one OS path, resolved from rendered clipped
    /// layer geometry and the sampler's identity/state at drop time so a
    /// delayed classification cannot redirect the edit to another track or
    /// overwrite a later edit. Missing/stale/covered/clipped geometry never
    /// targets the sampler.
    fn os_drop_sampler_target(
        &mut self,
        ctx: &egui::Context,
        pointer: Option<Pos2>,
    ) -> Option<SamplerDropTarget> {
        let pointer = pointer?;
        let geometry = self.sampler_ui.drop_geometry.clone()?;
        let track_id = self.selected_track?;
        if self.detail != Detail::Channel
            || self.master_selected()
            || self.native_kind(track_id) != Some(NativeKind::Sampler)
            || self.arrangement_frozen_track(track_id)
        {
            self.sampler_ui.clear_drop_geometry();
            return None;
        }
        let (instrument_uid, expected_state) = {
            let track = self
                .project
                .tracks
                .iter()
                .find(|track| track.id == track_id)?;
            if track.kind != TrackKind::Midi || Self::instrument_rack(track).is_some() {
                return None;
            }
            let instrument = track.instrument.as_ref()?;
            if instrument.bank != SAMPLER_BANK {
                return None;
            }
            (
                instrument.uid,
                instrument.sampler.clone().unwrap_or_default(),
            )
        };
        let zones = {
            #[cfg(test)]
            if geometry.test_fixture {
                let zones = geometry
                    .zone_rect
                    .is_some_and(|zone| zone.contains(pointer));
                if !geometry.base_rect.contains(pointer) && !zones {
                    return None;
                }
                zones
            } else {
                let valid = geometry.pass_nr.checked_add(1) == Some(ctx.cumulative_pass_nr())
                    && geometry.generation == self.factory.previewer.clear_generation
                    && geometry.track == track_id
                    && geometry.instrument_uid == instrument_uid
                    && geometry.content_rect == ctx.content_rect()
                    && (geometry.detail_height - self.detail_height).abs() <= 0.01
                    && geometry.detail_rect == self.detail_rect
                    && geometry.clip_rect.contains(pointer)
                    && ctx.layer_id_at(pointer) == Some(geometry.layer_id);
                if !valid {
                    self.sampler_ui.clear_drop_geometry();
                    return None;
                }
                let in_zone = geometry
                    .zone_rect
                    .is_some_and(|zone| zone.is_positive() && zone.contains(pointer));
                let in_base =
                    geometry.base_rect.is_positive() && geometry.base_rect.contains(pointer);
                if !in_zone && !in_base {
                    return None;
                }
                in_zone
            }
            #[cfg(not(test))]
            {
                let valid = geometry.pass_nr.checked_add(1) == Some(ctx.cumulative_pass_nr())
                    && geometry.generation == self.factory.previewer.clear_generation
                    && geometry.track == track_id
                    && geometry.instrument_uid == instrument_uid
                    && geometry.content_rect == ctx.content_rect()
                    && (geometry.detail_height - self.detail_height).abs() <= 0.01
                    && geometry.detail_rect == self.detail_rect
                    && geometry.clip_rect.contains(pointer)
                    && ctx.layer_id_at(pointer) == Some(geometry.layer_id);
                if !valid {
                    self.sampler_ui.clear_drop_geometry();
                    return None;
                }
                let in_zone = geometry
                    .zone_rect
                    .is_some_and(|zone| zone.is_positive() && zone.contains(pointer));
                let in_base =
                    geometry.base_rect.is_positive() && geometry.base_rect.contains(pointer);
                if !in_zone && !in_base {
                    return None;
                }
                in_zone
            }
        };
        let generation = self.factory.previewer.clear_generation;
        let baseline_epoch = self.library.pad_load.lineage.observe_sampler(
            generation,
            track_id,
            instrument_uid,
            expected_state.clone(),
        );
        Some(SamplerDropTarget {
            track: track_id,
            zones,
            instrument_uid,
            expected_state,
            baseline_epoch,
            view: self.view,
        })
    }

    fn sampler_drop_target_matches(&mut self, target: &SamplerDropTarget, intent_seq: u64) -> bool {
        if self.drop_track_frozen_blocked(target.track, target.view) {
            return false;
        }
        let generation = self.factory.previewer.clear_generation;
        let Some(current) = self.current_sampler_state(target.track, target.instrument_uid) else {
            let key = SamplerLineageKey {
                generation,
                track: target.track,
                instrument_uid: target.instrument_uid,
            };
            self.library.pad_load.lineage.samplers.remove(&key);
            return false;
        };
        let epoch = self.library.pad_load.lineage.observe_sampler(
            generation,
            target.track,
            target.instrument_uid,
            current.clone(),
        );
        if current == target.expected_state && epoch == target.baseline_epoch {
            return true;
        }
        self.library.pad_load.lineage.sampler_reconciles(
            generation,
            target.track,
            target.instrument_uid,
            &current,
            epoch,
            intent_seq,
        )
    }

    fn capture_audio_destination_state(
        &self,
        track_id: u64,
        kind: AudioLineageKind,
    ) -> Option<AudioDestinationSnapshot> {
        let track = self
            .project
            .tracks
            .iter()
            .find(|track| track.id == track_id)?;
        if track.kind != TrackKind::Audio {
            return None;
        }
        Some(match kind {
            AudioLineageKind::Session => AudioDestinationSnapshot::Session {
                scenes: self
                    .project
                    .session
                    .as_ref()
                    .map(|session| session.scenes.clone())
                    .unwrap_or_default(),
                slots: track
                    .session_slots
                    .iter()
                    .map(|(&scene, clip)| {
                        (scene, clip.id, clip.start.ticks(), clip.duration.ticks())
                    })
                    .collect(),
            },
            AudioLineageKind::Arrangement => AudioDestinationSnapshot::Arrangement {
                clips: track
                    .clips
                    .iter()
                    .map(|clip| (clip.id, clip.start.ticks(), clip.duration.ticks()))
                    .collect(),
            },
        })
    }

    /// The track under the pointer decides. Audio cannot go on a MIDI, group
    /// or return track, so a file dropped there gets a new track. Away from
    /// every track, or without a pointer, the selected track decides.
    fn os_drop_audio_intent(
        &mut self,
        ctx: &egui::Context,
        pointer: Option<Pos2>,
    ) -> AudioDropIntent {
        let zone = pointer.and_then(|at| file_drop_zone_at(ctx, at));
        if zone.is_none() && pointer.is_some_and(|at| self.os_drop_pointer_over_library(ctx, at)) {
            return AudioDropIntent::Refused("drop audio on a track, a pad or empty space");
        }
        if pointer
            .and_then(|at| ctx.layer_id_at(at))
            .is_some_and(|layer| layer.order != egui::Order::Background)
        {
            return AudioDropIntent::Refused(
                "drop ignored: close the floating window covering the target",
            );
        }
        let wanted = zone.map_or(self.selected_track, |zone| zone.track);
        let selected_audio = wanted.filter(|id| {
            self.project
                .tracks
                .iter()
                .any(|track| track.id == *id && track.kind == TrackKind::Audio)
        });
        let Some(track_id) = selected_audio else {
            return AudioDropIntent::NewTrack;
        };
        let scene = zone.and_then(|zone| zone.scene);
        if let Some(scene) = scene
            && self
                .project
                .tracks
                .iter()
                .any(|track| track.id == track_id && track.session_slots.contains_key(&scene))
        {
            return AudioDropIntent::Refused("drop audio on an empty session slot");
        }
        let kind = if self.view == View::Session {
            AudioLineageKind::Session
        } else {
            AudioLineageKind::Arrangement
        };
        let Some(snapshot) = self.capture_audio_destination_state(track_id, kind) else {
            return AudioDropIntent::NewTrack;
        };
        let generation = self.factory.previewer.clear_generation;
        let baseline_epoch = self.library.pad_load.lineage.observe_audio(
            generation,
            track_id,
            kind,
            snapshot.clone(),
        );
        AudioDropIntent::ExistingTrack {
            track: track_id,
            scene,
            snapshot,
            baseline_epoch,
        }
    }

    fn audio_drop_destination_matches(
        &mut self,
        track_id: u64,
        snapshot: &AudioDestinationSnapshot,
        baseline_epoch: u64,
        intent_seq: u64,
    ) -> bool {
        let generation = self.factory.previewer.clear_generation;
        let kind = snapshot.kind();
        let Some(current) = self.capture_audio_destination_state(track_id, kind) else {
            return false;
        };
        if matches!(snapshot, AudioDestinationSnapshot::Session { .. })
            && self.project.session.is_none()
        {
            return false;
        }
        let epoch = self.library.pad_load.lineage.observe_audio(
            generation,
            track_id,
            kind,
            current.clone(),
        );
        if current == *snapshot && epoch == baseline_epoch {
            return true;
        }
        self.library
            .pad_load
            .lineage
            .audio_reconciles(generation, track_id, kind, &current, epoch, intent_seq)
    }

    fn current_midi_tempo_meter_state(&self) -> MidiTempoMeterState {
        MidiTempoMeterState {
            tempo_map: self.project.tempo_map.clone(),
            time_signature: self.project.time_signature,
        }
    }

    fn midi_drop_intent_matches(
        &mut self,
        snapshot: &MidiTempoMeterSnapshot,
        intent_seq: u64,
    ) -> bool {
        let generation = self.factory.previewer.clear_generation;
        let current = self.current_midi_tempo_meter_state();
        let epoch = self
            .library
            .pad_load
            .lineage
            .observe_midi(generation, current.clone());
        if current == snapshot.state && epoch == snapshot.baseline_epoch {
            return true;
        }
        self.library
            .pad_load
            .lineage
            .midi_reconciles(generation, &current, epoch, intent_seq)
    }

    /// Observe every tracked drop target once per frame so external edits and
    /// Undo advance its epoch and invalidate older managed-commit lineage even
    /// when the target's value later returns to an earlier snapshot.
    fn sync_os_drop_lineage(&mut self) {
        let generation = self.factory.previewer.clear_generation;
        self.library.pad_load.lineage.begin_generation(generation);
        let pad_keys: Vec<PadLineageKey> =
            self.library.pad_load.lineage.pads.keys().copied().collect();
        for key in pad_keys {
            let current = self
                .pad_swap_target_state(key.track, key.bank(), key.pad)
                .filter(|state| state.instrument_uid == key.instrument_uid);
            match current {
                Some(state) => {
                    self.library.pad_load.lineage.observe_pad(generation, state);
                }
                None => {
                    self.library.pad_load.lineage.pads.remove(&key);
                    self.library.pad_load.lineage.pad_intents.remove(&key);
                    self.library.pad_load.retire_os_pad_gesture_key(key);
                }
            }
        }
        let audio_keys: Vec<AudioLineageKey> = self
            .library
            .pad_load
            .lineage
            .audio
            .keys()
            .copied()
            .collect();
        for key in audio_keys {
            let current = self.capture_audio_destination_state(key.track, key.kind);
            match current {
                Some(snapshot) => {
                    self.library
                        .pad_load
                        .lineage
                        .observe_audio(generation, key.track, key.kind, snapshot);
                }
                None => {
                    self.library.pad_load.lineage.audio.remove(&key);
                }
            }
        }
        let sampler_keys: Vec<SamplerLineageKey> = self
            .library
            .pad_load
            .lineage
            .samplers
            .keys()
            .copied()
            .collect();
        for key in sampler_keys {
            let current = self.current_sampler_state(key.track, key.instrument_uid);
            match current {
                Some(state) => {
                    self.library.pad_load.lineage.observe_sampler(
                        generation,
                        key.track,
                        key.instrument_uid,
                        state,
                    );
                }
                None => {
                    self.library.pad_load.lineage.samplers.remove(&key);
                }
            }
        }
        if self.library.pad_load.lineage.midi.contains_key(&generation) {
            let current = self.current_midi_tempo_meter_state();
            self.library
                .pad_load
                .lineage
                .observe_midi(generation, current);
        }
    }

    fn prune_idle_lineage(&mut self) {
        if self.library.pad_load.drop_classify.outstanding == 0
            && self.library.pad_load.pending.is_none()
        {
            self.library.pad_load.lineage.prune_uncommitted();
        }
    }

    fn pad_selection_snapshot(&self) -> PadSelectionSnapshot {
        PadSelectionSnapshot {
            selected_track: self.selected_track,
            drum_track: self.drum_ui.track,
            bank: self.drum_ui.bank as u8,
            selected_pad: self.drum_ui.selected_pad.min(DRUM_PADS - 1),
        }
    }

    /// Observe pad-navigation state changes between frames and advance the
    /// navigation generation that invalidates older delayed selection intents.
    fn sync_pad_selection_navigation(&mut self) -> u64 {
        let current = self.pad_selection_snapshot();
        let manager = &mut self.library.pad_load;
        if manager.observed_selection != Some(current) {
            if manager.observed_selection.is_some() {
                manager.selection_nav = manager.selection_nav.saturating_add(1);
            }
            manager.observed_selection = Some(current);
        }
        manager.selection_nav
    }

    /// Explicit user pad/bank navigation hook called by the DRUM RACK and
    /// shared STEP-grid bank picker; increments even when the clicked pad or
    /// bank equals the current value or navigation returns to an earlier one.
    fn note_pad_selection_navigation(&mut self) {
        let current = self.pad_selection_snapshot();
        let manager = &mut self.library.pad_load;
        manager.observed_selection = Some(current);
        manager.selection_nav = manager.selection_nav.saturating_add(1);
    }

    /// Publish the current project generation to the bounded OS-drop
    /// classifier worker. `Studio::install_project_at` calls this synchronously
    /// right after `factory.previewer.clear()` (and before returning to the
    /// event loop) so an already-blocked multi-path classifier sees the
    /// replacement before its next path call.
    fn publish_os_drop_generation(&mut self) {
        let generation = self.factory.previewer.clear_generation;
        self.library
            .pad_load
            .drop_classify
            .note_current_generation(generation);
        self.library.pad_load.lineage.begin_generation(generation);
        self.library.pad_load.retain_active_pad_gestures(generation);
    }

    fn audio_drop_after_import(&mut self, path: &Path) {
        if self.media.contains_key(path) {
            self.import_tempo_notice = Some(path.to_path_buf());
            self.poll_import_tempo();
        }
    }

    /// Direct routing fixtures use a synthetic move as their explicit release
    /// coordinate. Real desktop input always enters through Studio::update.
    #[cfg(test)]
    fn handle_os_drop(&mut self, ctx: &egui::Context, paths: Vec<PathBuf>) {
        let release = ctx.input(|input| {
            input.events.iter().rev().find_map(|event| match event {
                egui::Event::PointerMoved(pos) => Some(*pos),
                _ => None,
            })
        });
        self.handle_os_drop_at(ctx, paths, release);
    }

    /// Capture one batch and its destination before bounded asynchronous
    /// classification. Only coordinates supplied with the drop itself can
    /// authorize a pad/sampler replacement or a Library Places change.
    fn handle_os_drop_at(
        &mut self,
        ctx: &egui::Context,
        paths: Vec<PathBuf>,
        release: Option<Pos2>,
    ) {
        let generation = self.factory.previewer.clear_generation;
        if paths.is_empty() {
            ctx.request_repaint();
            return;
        }
        if let Err(error) = self
            .library
            .pad_load
            .precheck_os_drop(paths.len(), generation)
        {
            self.status = format!("drop unavailable: {error}");
            return;
        }
        let pointer = release.filter(|at| at.is_finite() && ctx.content_rect().contains(*at));
        let has_non_midi = paths.iter().any(|path| !is_midi_path(path));
        let pointer_covered_target = has_non_midi && self.os_drop_target_covered(ctx, pointer);
        let over_library = pointer.is_some_and(|at| self.os_drop_pointer_over_library(ctx, at));
        let selection_nav = self.sync_pad_selection_navigation();
        // MIDI paths route before pad samples, so a MIDI-only drop must not
        // capture or block the pad beneath the pointer. Non-MIDI drops still
        // capture pad geometry so unsupported files are refused in place.
        let pad_geometry = if has_non_midi && !pointer_covered_target {
            self.os_drop_pad_at(ctx, pointer)
        } else {
            None
        };
        self.prune_idle_lineage();
        self.sync_os_drop_lineage();
        let drop_seq = self.library.pad_load.next_intent_seq();
        let pad = pad_geometry.map(|(track, bank, pad)| {
            match self.pad_swap_target_state(track, bank, pad) {
                Some(state) => {
                    let baseline_epoch = self
                        .library
                        .pad_load
                        .lineage
                        .observe_pad(generation, state.clone());
                    PadDropIntent::Ready {
                        target: state,
                        baseline_epoch,
                    }
                }
                None => PadDropIntent::Unavailable(self.pad_swap_unavailable_status(track)),
            }
        });
        let sampler = if has_non_midi && !pointer_covered_target {
            self.os_drop_sampler_target(ctx, pointer)
        } else {
            None
        };
        let audio = if has_non_midi && !pointer_covered_target {
            self.os_drop_audio_intent(ctx, pointer)
        } else {
            AudioDropIntent::NewTrack
        };
        let midi_tempo_meter = paths.iter().any(|path| is_midi_path(path)).then(|| {
            let state = self.current_midi_tempo_meter_state();
            let baseline_epoch = self
                .library
                .pad_load
                .lineage
                .observe_midi(generation, state.clone());
            MidiTempoMeterSnapshot {
                state,
                baseline_epoch,
            }
        });
        let context = OsDropContext {
            generation,
            drop_seq,
            selection_nav,
            view: self.view,
            editor_nav: self.sync_drop_editor_navigation(),
            over_library,
            pointer_covered_target,
            pad,
            sampler,
            audio,
            midi_tempo_meter,
        };
        match self.library.pad_load.submit_os_drop(paths, context) {
            Ok(()) => ctx.request_repaint(),
            Err(error) => self.status = format!("drop unavailable: {error}"),
        }
    }

    fn poll_os_drop_route(&mut self, ctx: &egui::Context) {
        let generation = self.factory.previewer.clear_generation;
        self.publish_os_drop_generation();
        if self.library.pad_load.drop_classify.outstanding > 0 {
            self.library.pad_load.reclaim_stale_classifiers(generation);
            self.sync_drop_editor_navigation();
        }
        if self.library.pad_load.drop_classify.outstanding > 0
            || self.library.pad_load.pending.is_some()
        {
            self.sync_os_drop_lineage();
        }
        let mut results = Vec::new();
        let mut disconnected = false;
        if let Some(receiver) = self.library.pad_load.drop_classify.receiver.as_ref() {
            loop {
                match receiver.try_recv() {
                    Ok(result) => results.push(result),
                    Err(std::sync::mpsc::TryRecvError::Empty) => break,
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                        disconnected = true;
                        break;
                    }
                }
            }
        }
        let had_results = !results.is_empty();
        if disconnected {
            if let Some(mut worker) = self.library.pad_load.drop_classify.worker.take() {
                let contexts = worker.drain_contexts();
                for context in contexts {
                    self.library.pad_load.release_context_pins(context.drop_seq);
                    self.library
                        .pad_load
                        .finish_os_pad_gesture(context.drop_seq);
                }
            }
            self.library.pad_load.drop_classify.receiver = None;
            self.library.pad_load.drop_classify.outstanding = 0;
            self.status = "drop classifier stopped".into();
        }
        for result in results {
            self.library.pad_load.drop_classify.outstanding = self
                .library
                .pad_load
                .drop_classify
                .outstanding
                .saturating_sub(1);
            self.apply_os_drop_classified(result);
        }
        if had_results {
            self.prune_idle_lineage();
        }
        if self.library.pad_load.drop_classify.outstanding > 0 {
            self.library.pad_load.hover_paint = self.drop_hover_paint(ctx);
            ctx.request_repaint_after(Duration::from_millis(30));
        } else {
            self.library.pad_load.observed_editor = None;
            self.library.pad_load.hover_paint = None;
        }
    }

    fn drop_hover_paint(&self, ctx: &egui::Context) -> Option<DropHoverPaint> {
        if self.view != View::Arrangement {
            return None;
        }
        let pass = ctx.cumulative_pass_nr();
        let generation = self.factory.previewer.clear_generation;
        let previous = self
            .library
            .pad_load
            .hover_paint
            .as_ref()
            .filter(|paint| {
                paint.pass.checked_add(1) == Some(pass) && paint.generation == generation
            })
            .map(|paint| paint.pos);
        ctx.input(|i| {
            let pos = i.pointer.hover_pos()?;
            // egui gives both pointer entry and a repeated position a
            // zero delta. Only the latter is a stationary observation.
            let stationary = i.pointer.delta() == Vec2::ZERO
                && i.raw_scroll_delta == Vec2::ZERO
                && !i.events.iter().any(|event| match event {
                    egui::Event::PointerMoved(at) => Some(*at) != previous,
                    egui::Event::PointerButton { .. }
                    | egui::Event::Touch { .. }
                    | egui::Event::PointerGone => true,
                    // Keyboard commands run before polling. Their actual
                    // selection changes are observed independently.
                    _ => false,
                });
            Some(DropHoverPaint {
                pass,
                generation,
                pos,
                stationary,
            })
        })
    }

    /// Only the actual Arrangement hover assignment can identify a track
    /// change caused by repaint, including rows with no visible widgets.
    /// Observe earlier edits first, then carry just this track change into
    /// both snapshots. Pointer entry, movement and clicks remain navigation.
    fn select_hovered_arrangement_track(&mut self, ctx: &egui::Context, track: u64) {
        if self
            .library
            .pad_load
            .hover_paint
            .as_ref()
            .is_some_and(|paint| {
                paint.stationary
                    && paint.pass == ctx.cumulative_pass_nr()
                    && paint.generation == self.factory.previewer.clear_generation
            })
        {
            self.sync_pad_selection_navigation();
            self.sync_drop_editor_navigation();
            let manager = &mut self.library.pad_load;
            if let Some(pad) = &mut manager.observed_selection {
                pad.selected_track = Some(track);
            }
            if let Some(editor) = &mut manager.observed_editor {
                editor.selection.track = Some(track);
            }
        }
        self.selected_track = Some(track);
    }

    fn drop_editor_focus(&self) -> DropEditorFocus {
        DropEditorFocus {
            view: self.view,
            detail: self.detail,
            edit_focus: self.edit_focus,
            master: self.master_focus,
            tracks: self.selected_tracks.clone(),
            piano_insertion: self.piano_insertion,
            selection: self.editor_selection(),
        }
    }

    /// Compare by reference on busy frames. Copy selection only at admission
    /// or on a change, and count only changes outside managed imports.
    fn sync_drop_editor_navigation(&mut self) -> u64 {
        let observed = self.library.pad_load.observed_editor.as_ref();
        if !observed.is_some_and(|focus| focus.matches(self)) {
            if observed.is_some() {
                let nav = &mut self.library.pad_load.editor_nav;
                *nav = nav.saturating_add(1);
            }
            self.library.pad_load.observed_editor = Some(self.drop_editor_focus());
        }
        self.library.pad_load.editor_nav
    }

    fn apply_os_drop_classified(&mut self, result: OsDropClassified) {
        let generation = result.context.generation;
        let view = result.context.view;
        let selection_nav = self.sync_pad_selection_navigation();
        let preserve_focus = self.sync_drop_editor_navigation() != result.context.editor_nav
            || selection_nav != result.context.selection_nav;
        let live_focus = self.library.pad_load.observed_editor.take();
        if result.aborted_stale {
            self.status = "drop ignored: project changed while classifying".into();
        }
        let mut midi_allowed: Option<bool> = None;
        let mut sampler_allowed: Option<bool> = None;
        let mut audio_allowed: Option<bool> = None;
        let mut audio_new_track: Option<u64> = None;
        // A successful MIDI import in this batch selects the new MIDI track
        // and opens Detail::Clip. Preserve the old synchronous sequential loop:
        // non-MIDI paths after it no longer target the pre-drop sampler/pad or
        // captured existing audio track and fall through to the new-audio-track
        // route instead.
        let mut midi_import_changed_ui = false;
        for (path, is_dir) in result.entries {
            if is_dir {
                if result.context.over_library {
                    self.add_library_place(path.clone());
                    self.status = format!("added folder to the library: {}", path.display());
                } else {
                    self.status = "use + folder in the library to add a place".into();
                }
                continue;
            }
            if generation != self.factory.previewer.clear_generation {
                self.status = "drop ignored: project changed while classifying".into();
                continue;
            }
            if is_midi_path(&path) {
                let allowed = if let Some(allowed) = midi_allowed {
                    allowed
                } else {
                    let allowed = result
                        .context
                        .midi_tempo_meter
                        .as_ref()
                        .is_none_or(|snapshot| {
                            self.midi_drop_intent_matches(snapshot, result.context.drop_seq)
                        });
                    midi_allowed = Some(allowed);
                    if !allowed {
                        self.status =
                            "drop ignored: project tempo or meter changed while classifying".into();
                    }
                    allowed
                };
                if !allowed {
                    continue;
                }
                let previous_view = self.view;
                let view_changed = previous_view != view;
                let next_id_before = self.next_id;
                let selected_before = self.selected_track;
                let detail_before = self.detail;
                let before_tempo = self.current_midi_tempo_meter_state();
                self.view = view;
                self.import_midi_file(&path, None);
                let imported = self.next_id != next_id_before;
                if self.selected_track != selected_before || self.detail != detail_before {
                    midi_import_changed_ui = true;
                }
                // A successful MIDI selection transition invalidates a new
                // audio lane cached earlier in this batch; the next WAV must
                // create the second lane like the old sequential loop. Failed
                // MIDI leaves selection untouched and keeps that cached lane.
                if imported && self.selected_track != selected_before {
                    audio_new_track = None;
                }
                let after_tempo = self.current_midi_tempo_meter_state();
                if after_tempo != before_tempo {
                    self.library.pad_load.lineage.record_midi_managed(
                        generation,
                        after_tempo,
                        result.context.drop_seq,
                    );
                }
                self.view = previous_view;
                if view_changed && imported {
                    self.restart_for_edit();
                }
                continue;
            }
            if !midi_import_changed_ui && let Some(target) = &result.context.sampler {
                let allowed = if let Some(allowed) = sampler_allowed {
                    allowed
                } else {
                    let frozen = self.drop_track_frozen_blocked(target.track, target.view);
                    let allowed = !frozen
                        && self.sampler_drop_target_matches(target, result.context.drop_seq);
                    sampler_allowed = Some(allowed);
                    if !allowed {
                        self.status = if frozen {
                            "drop ignored: unfreeze the track in arrangement before editing its sampler".into()
                        } else {
                            "drop ignored: sampler target changed while classifying".into()
                        };
                    }
                    allowed
                };
                if !allowed {
                    continue;
                }
                if self.drop_track_frozen_blocked(target.track, result.context.view) {
                    self.status = "drop ignored: unfreeze the track in arrangement before editing its sampler".into();
                    continue;
                }
                let before_state = self.current_sampler_state(target.track, target.instrument_uid);
                if target.zones {
                    self.add_sampler_zones(target.track, &[path]);
                } else {
                    self.set_sampler_file(target.track, path);
                }
                let after_state = self.current_sampler_state(target.track, target.instrument_uid);
                if after_state != before_state
                    && let Some(after_state) = after_state
                {
                    self.library.pad_load.lineage.record_sampler_managed(
                        generation,
                        target.track,
                        target.instrument_uid,
                        after_state,
                        result.context.drop_seq,
                    );
                }
                continue;
            }
            if !midi_import_changed_ui && let Some(intent) = result.context.pad.clone() {
                match intent {
                    PadDropIntent::Unavailable(message) => {
                        self.status = message.into();
                    }
                    PadDropIntent::Ready {
                        target,
                        baseline_epoch,
                    } => {
                        let name = path
                            .file_name()
                            .unwrap_or_default()
                            .to_string_lossy()
                            .into_owned();
                        match self.request_pad_sample_swap_with_intent(
                            target.track,
                            target.bank,
                            target.pad,
                            SampleRef::File { path: path.clone() },
                            true,
                            false,
                            result.context.selection_nav,
                            Some(&target),
                            Some(baseline_epoch),
                            result.context.drop_seq,
                            Some(result.context.view),
                        ) {
                            PadSwapOutcome::Applied => {
                                self.status = format!(
                                    "pad {:02} now plays {name} · undo restores the previous sample",
                                    target.pad + 1
                                );
                            }
                            PadSwapOutcome::AppliedUnchanged => {
                                self.status = format!(
                                    "pad {:02} already plays {name} · audio refreshed",
                                    target.pad + 1
                                );
                            }
                            PadSwapOutcome::Pending => {
                                self.status = format!(
                                    "pad {:02}: loading {name} · current sound stays until ready",
                                    target.pad + 1
                                );
                            }
                            PadSwapOutcome::Rejected => {}
                        }
                    }
                }
                continue;
            }
            if result.context.pointer_covered_target {
                // MIDI elements above remain position-independent; every
                // pointer-bound non-MIDI element behind the overlay is
                // rejected instead of falling through to unbound import.
                self.status = "drop ignored: close the floating window covering the target".into();
                continue;
            }
            let refused = matches!(result.context.audio, AudioDropIntent::Refused(_));
            let audio_intent = if midi_import_changed_ui && !refused {
                AudioDropIntent::NewTrack
            } else {
                result.context.audio.clone()
            };
            match &audio_intent {
                AudioDropIntent::Refused(reason) => self.status = (*reason).into(),
                AudioDropIntent::ExistingTrack {
                    track,
                    scene,
                    snapshot,
                    baseline_epoch,
                } => {
                    let track = *track;
                    let baseline_epoch = *baseline_epoch;
                    let allowed = if let Some(allowed) = audio_allowed {
                        allowed
                    } else {
                        let allowed = self.audio_drop_destination_matches(
                            track,
                            snapshot,
                            baseline_epoch,
                            result.context.drop_seq,
                        );
                        audio_allowed = Some(allowed);
                        if !allowed {
                            self.status =
                                "drop ignored: audio destination changed while classifying".into();
                        }
                        allowed
                    };
                    if !allowed {
                        continue;
                    }
                    let previous_view = self.view;
                    let view_changed = previous_view != view;
                    self.view = view;
                    let imported = if view == View::Session {
                        match self.first_empty_scene_from(track, *scene) {
                            Some(scene) => {
                                let next_id_before = self.next_id;
                                self.import_audio_cell(track, Some(scene), path.clone());
                                self.next_id != next_id_before
                            }
                            None => {
                                self.error = Some("add an empty scene to import this clip".into());
                                false
                            }
                        }
                    } else {
                        let next_id_before = self.next_id;
                        self.import_audio_cell(track, None, path.clone());
                        self.next_id != next_id_before
                    };
                    if imported
                        && let Some(current) =
                            self.capture_audio_destination_state(track, snapshot.kind())
                    {
                        self.library.pad_load.lineage.record_audio_managed(
                            generation,
                            track,
                            snapshot.kind(),
                            current,
                            result.context.drop_seq,
                        );
                    }
                    self.audio_drop_after_import(&path);
                    self.view = previous_view;
                    if view_changed && imported {
                        self.restart_for_edit();
                    }
                }
                AudioDropIntent::NewTrack => {
                    let previous_view = self.view;
                    let view_changed = previous_view != view;
                    self.view = view;
                    let next_id_before = self.next_id;
                    let imported = if let Some(track) = audio_new_track {
                        if view == View::Session {
                            match self.first_empty_scene(track) {
                                Some(scene) => {
                                    self.import_audio_cell(track, Some(scene), path.clone());
                                    self.next_id != next_id_before
                                }
                                None => {
                                    self.error =
                                        Some("add an empty scene to import this clip".into());
                                    false
                                }
                            }
                        } else {
                            self.import_audio_cell(track, None, path.clone());
                            self.next_id != next_id_before
                        }
                    } else {
                        self.add_audio(path.clone());
                        let imported = self.next_id != next_id_before;
                        if imported
                            && let Some(track) = self.selected_track.filter(|id| {
                                self.project.tracks.iter().any(|candidate| {
                                    candidate.id == *id && candidate.kind == TrackKind::Audio
                                })
                            })
                        {
                            audio_new_track = Some(track);
                        }
                        imported
                    };
                    self.audio_drop_after_import(&path);
                    self.view = previous_view;
                    if view_changed && imported {
                        self.restart_for_edit();
                    }
                }
            }
        }
        // A MIDI import and a new audio lane use the temporary selection
        // to route later entries. Restore only once, after the complete batch.
        // Imports append tracks/clips and cannot remove the live selection.
        if !preserve_focus
            && live_focus
                .as_ref()
                .is_some_and(|prior| prior.selection.clip != self.selected_clip)
        {
            // Clear the outgoing clip's notes now. Otherwise the next piano
            // roll paint clears them and looks like intervening navigation.
            self.piano_selected = None;
            self.piano_selection.clear();
            self.piano_span = None;
            self.piano_insertion = None;
            self.piano_note_owned = false;
            self.piano_keyboard_focus = false;
        }
        if let Some(focus) = live_focus.filter(|_| preserve_focus) {
            self.selected_track = focus.selection.track;
            self.selected_tracks = focus.tracks;
            self.piano_insertion = focus.piano_insertion;
            self.selected_clip = focus.selection.clip;
            self.arrangement_selection = focus.selection.clips;
            self.piano_selected = focus.selection.piano_note;
            self.piano_selection = focus.selection.piano_notes;
            self.piano_span = focus.selection.piano_span;
            self.piano_note_owned = focus.selection.piano_note_owned;
            self.detail = focus.detail;
            self.edit_focus = focus.edit_focus;
            self.master_focus = focus.master;
        } else {
            // Mirror Studio's end-of-frame cleanup before recording an import's
            // selection. Otherwise clearing an invalid group or Master focus
            // during paint looks like user input before the next delivery.
            if self.view != View::Arrangement
                || self.arrangement_selection.last().copied() != self.selected_clip
            {
                self.arrangement_selection.clear();
            }
            if self
                .master_focus
                .is_some_and(|was| was != self.selected_track)
            {
                self.master_focus = None;
            }
        }
        // Importing can select a new track and clip. Publish that state as
        // managed so it cannot veto the next queued import's selection.
        self.library.pad_load.observed_selection = Some(self.pad_selection_snapshot());
        if self.library.pad_load.drop_classify.outstanding != 0 {
            self.library.pad_load.observed_editor = Some(self.drop_editor_focus());
        }
        self.library
            .pad_load
            .release_context_pins(result.context.drop_seq);
        self.library
            .pad_load
            .finish_os_pad_gesture(result.context.drop_seq);
    }

    fn apply_library_drop_at(
        &mut self,
        target: Option<u64>,
        item: LibraryItem,
        position: DeviceInsertPosition,
    ) {
        if matches!(&item, LibraryItem::Effect(_) | LibraryItem::MasteringRecipe(_))
            && let Some(reason) = self.insert_lock_reason()
        {
            self.status = reason.into();
            return;
        }
        if matches!(&item, LibraryItem::Plugin(_)) && self.plugin_insert_blocked() {
            return;
        }
        if self.recorder.is_some() || self.midi_take.is_some() {
            self.status = "finish the take before changing devices".into();
            return;
        }
        let track = target.and_then(|id| self.project.tracks.iter().find(|track| track.id == id));
        if target.is_some() && track.is_none() {
            return;
        }
        if self.view == View::Arrangement && track.is_some_and(|track| track.frozen.is_some()) {
            self.error =
                Some("unfreeze the track before changing arrangement media or devices".into());
            return;
        }
        let kind = track.map(|track| track.kind);
        if !library_item_accepts(&item, kind) {
            self.status = match item {
                LibraryItem::Instrument(_)
                | LibraryItem::Native(_)
                | LibraryItem::Device(..)
                | LibraryItem::FactoryInstrument(..)
                | LibraryItem::FactoryKit(..) => "instruments go on midi tracks".into(),
                LibraryItem::Sample(_) | LibraryItem::FactorySample(..) => {
                    "audio files go on audio tracks".into()
                }
                LibraryItem::Midi(_) => "midi files go on midi tracks or empty space".into(),
                LibraryItem::MidiEffect(_) => "midi effects go on midi tracks".into(),
                LibraryItem::Plugin(_) if kind == Some(TrackKind::Master) => {
                    "the master takes built-in effects. put plug-ins on a return or group.".into()
                }
                LibraryItem::MasteringRecipe(recipe) => match recipe.destination() {
                    daw_core::RecipeDestination::Master => {
                        "master chains go on the master strip or its channel. select MASTER first."
                            .into()
                    }
                    daw_core::RecipeDestination::Bus => {
                        "bus chains go on an audio, midi or group bus track".into()
                    }
                },
                _ => "drop effects onto a track, the fx chain or a mixer strip".into(),
            };
            return;
        }
        let rack_refused = track.is_some_and(|track| {
            Self::instrument_rack(track).is_some()
                && matches!(
                    &item,
                    LibraryItem::Instrument(_)
                        | LibraryItem::Native(_)
                        | LibraryItem::Device(..)
                        | LibraryItem::FactoryInstrument(..)
                        | LibraryItem::FactoryKit(..)
                )
        });
        if rack_refused {
            self.status = "select a chain inside the instrument rack to change its device".into();
            return;
        }
        if let Some(id) = target {
            // Offline VST2 rendering acts on an existing clip. Keep that
            // selection only when the clip belongs to the target track.
            let keep_clip = matches!(&item, LibraryItem::Plugin(path) if plugin_format(path) == Some("VST2"))
                && self.selected_clip.is_some_and(|clip| {
                    self.project
                        .tracks
                        .iter()
                        .find(|track| track.id == id)
                        .is_some_and(|track| {
                            track.all_clips().any(|candidate| candidate.id == clip)
                        })
                });
            self.selected_track = Some(id);
            self.master_focus = None;
            if !keep_clip {
                self.selected_clip = None;
            }
        }
        match item {
            LibraryItem::Instrument(preset) => {
                if target.is_none() {
                    // Empty space: a new MIDI track gets the instrument.
                    self.selected_track = None;
                }
                self.assign_preset_to_selected_or_new(preset);
            }
            LibraryItem::Device(kind, preset) => {
                if target.is_none() {
                    self.selected_track = None;
                }
                self.assign_native_device(kind, preset);
            }
            LibraryItem::Native(bank) => {
                self.load_native_device(target, bank);
            }
            LibraryItem::Effect(kind) => {
                self.add_builtin_effect_at(kind, position);
            }
            LibraryItem::MidiEffect(kind) => {
                self.add_midi_effect(kind);
            }
            LibraryItem::Plugin(path) => self.request_plugin_insert_at(path, position),
            LibraryItem::Sample(path) => {
                if target.is_none() {
                    self.selected_track = None;
                }
                self.import_audio(path);
            }
            LibraryItem::Midi(path) => self.import_midi_file(&path, target),
            LibraryItem::FactorySample(pack, rel, path) => {
                if target.is_none() {
                    self.selected_track = None;
                }
                self.import_audio(path);
                if let Some(asset) = self
                    .factory
                    .library
                    .as_ref()
                    .and_then(|l| l.pack(&pack))
                    .and_then(|p| p.assets.iter().find(|a| a.path == rel))
                    .map(|a| a.id.clone())
                {
                    self.factory.remember(&asset);
                }
            }
            LibraryItem::FactoryInstrument(pack, sfz, name) => {
                self.load_factory_instrument(target, &pack, &sfz, &name);
            }
            LibraryItem::FactoryKit(pack, index) => {
                let kit = self
                    .factory
                    .library
                    .as_ref()
                    .and_then(|l| l.pack(&pack))
                    .and_then(|p| p.manifest.kits.get(index))
                    .cloned();
                if let Some(kit) = kit {
                    self.load_factory_kit(target, &pack, &kit);
                }
            }
            LibraryItem::MasteringRecipe(recipe) => {
                let target = target.map(daw_core::RecipeTarget::Track);
                self.request_recipe(recipe, target);
            }
        }
    }
}

#[cfg(test)]
mod library_dnd_tests {
    use super::*;

    /// Record a committed project state the way one app frame does.
    fn observe_swap(studio: &mut Studio) {
        let selection = studio.editor_selection();
        studio
            .history
            .observe(&mut studio.project, selection, false);
    }

    /// One MIDI track carrying a DRUM RACK with two named pads and a clean
    /// history baseline.
    fn drum_rack_studio(tag: &str) -> (Studio, u64, PathBuf) {
        let dir = std::env::temp_dir().join(format!("rusty-460-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project = Project::new("hot-swap", Tempo::from_bpm(120.0).unwrap());
        let track_id = 1;
        studio
            .project
            .tracks
            .push(Track::new(track_id, "KIT", TrackKind::Midi));
        studio.selected_track = Some(track_id);
        studio.load_native_device(Some(track_id), DRUM_RACK_BANK);
        if let Some(rack) = studio
            .project
            .track_mut(track_id)
            .and_then(|track| track.instrument.as_mut())
            .and_then(|instrument| instrument.drum_rack.as_mut())
        {
            rack.pads[3].sample = Some(SampleRef::File {
                path: dir.join("old-kick.wav"),
            });
            rack.pads[5].sample = Some(SampleRef::File {
                path: dir.join("old-hit.wav"),
            });
            rack.kit = Some("Old Kit".into());
        }
        studio.drum_ui.track = Some(track_id);
        studio.drum_ui.selected_pad = 3;
        studio.dirty = false;
        studio.soundfont_rebuild_pending = false;
        studio.history = ProjectHistory::new(&studio.project);
        (studio, track_id, dir)
    }

    fn pad_sample(studio: &Studio, track: u64, pad: usize) -> Option<SampleRef> {
        pad_sample_in_bank(studio, track, daw_core::drum_rack::DrumBank::A, pad)
    }

    fn pad_sample_in_bank(
        studio: &Studio,
        track: u64,
        bank: daw_core::drum_rack::DrumBank,
        pad: usize,
    ) -> Option<SampleRef> {
        studio
            .project
            .tracks
            .iter()
            .find(|candidate| candidate.id == track)
            .and_then(|track| track.instrument.as_ref())
            .and_then(|instrument| instrument.drum_rack.as_ref())
            .and_then(|rack| rack.pad(bank, pad))
            .and_then(|pad| pad.sample.clone())
    }

    fn blocked_pad_worker() -> (
        PadLoadWorker,
        std::sync::mpsc::Receiver<()>,
        std::sync::mpsc::Sender<()>,
    ) {
        let (entered_tx, entered_rx) = std::sync::mpsc::channel::<()>();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let (worker, _stats) = PadLoadWorker::spawn_with(move |job| {
            execute_pad_load_job_with(job, |sample, rate| {
                let _ = entered_tx.send(());
                let _ = release_rx.recv();
                load_native_sample(sample, rate)
            });
        })
        .unwrap();
        (worker, entered_rx, release_tx)
    }

    fn barrier_pad_worker() -> (
        PadLoadWorker,
        std::sync::mpsc::Receiver<()>,
        std::sync::mpsc::Sender<()>,
        std::sync::mpsc::Receiver<()>,
    ) {
        let (entered_tx, entered_rx) = std::sync::mpsc::channel::<()>();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
        let (worker, _stats) = PadLoadWorker::spawn_with(move |job| {
            if job.cancel.load(Ordering::Acquire) {
                return;
            }
            let _ = entered_tx.send(());
            let _ = release_rx.recv();
            let result = load_native_sample(&job.sample, job.rate);
            if job.cancel.load(Ordering::Acquire) {
                return;
            }
            if job.result.send(result).is_ok() {
                // Signal only after the result is queued on the real
                // PadLoadPending receiver; cancelled decodes never signal.
                let _ = done_tx.send(());
            }
        })
        .unwrap();
        (worker, entered_rx, release_tx, done_rx)
    }

    fn inject_blocked_drop_classifier(
        studio: &mut Studio,
    ) -> (
        std::sync::mpsc::Receiver<PathBuf>,
        std::sync::mpsc::Sender<()>,
    ) {
        let (result_tx, result_rx) = std::sync::mpsc::channel();
        let (entered_tx, entered_rx) = std::sync::mpsc::channel::<PathBuf>();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let worker = DropClassifyWorker::spawn_with(result_tx, move |path| {
            let _ = entered_tx.send(path.to_path_buf());
            let _ = release_rx.recv();
            std::fs::metadata(path)
                .map(|metadata| metadata.is_dir())
                .unwrap_or(false)
        })
        .unwrap();
        studio.library.pad_load.drop_classify.worker = Some(worker);
        studio.library.pad_load.drop_classify.receiver = Some(result_rx);
        studio.library.pad_load.drop_classify.outstanding = 0;
        (entered_rx, release_tx)
    }

    fn wait_drop_classifier_idle(studio: &mut Studio, ctx: &egui::Context) {
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        loop {
            studio.poll_factory(ctx);
            if studio.library.pad_load.drop_classify.outstanding == 0 {
                return;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "classifier result did not arrive"
            );
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn release_blocked_classifier_batch(
        entered_rx: &std::sync::mpsc::Receiver<PathBuf>,
        release_tx: &std::sync::mpsc::Sender<()>,
        paths: &[PathBuf],
    ) {
        for path in paths {
            assert_eq!(
                entered_rx
                    .recv_timeout(Duration::from_secs(2))
                    .expect("blocked classifier entry"),
                *path
            );
            release_tx.send(()).unwrap();
        }
    }

    fn wait_drop_classifier_outstanding(studio: &mut Studio, ctx: &egui::Context, expected: usize) {
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        loop {
            studio.poll_factory(ctx);
            if studio.library.pad_load.drop_classify.outstanding == expected {
                return;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "classifier did not reach outstanding {expected}"
            );
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn pump_until(
        studio: &mut Studio,
        ctx: &egui::Context,
        what: &str,
        done: impl Fn(&Studio) -> bool,
    ) {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            studio.poll_factory(ctx);
            if done(studio) {
                return;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "{what} did not settle; outstanding {} pending {:?} status {}",
                studio.library.pad_load.drop_classify.outstanding,
                studio.library.pad_load.pending.is_some(),
                studio.status
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn sampler_sample(studio: &Studio, track_id: u64) -> Option<SampleRef> {
        studio
            .project
            .tracks
            .iter()
            .find(|track| track.id == track_id)
            .and_then(|track| track.instrument.as_ref())
            .and_then(|instrument| instrument.sampler.as_ref())
            .and_then(|sampler| sampler.sample.clone())
    }

    fn prepare_pad_drop_ui(studio: &mut Studio, track: u64) {
        studio.detail = Detail::Channel;
        studio.drum_ui.track = Some(track);
        studio.drum_ui.bank = daw_core::drum_rack::DrumBank::A;
        studio.drum_ui.set_test_pad_rect(
            3,
            Rect::from_min_size(Pos2::new(10.0, 10.0), Vec2::new(60.0, 30.0)),
        );
        studio.library.panel = Rect::from_min_size(Pos2::new(600.0, 0.0), Vec2::new(260.0, 600.0));
    }

    fn send_drop_at(studio: &mut Studio, ctx: &egui::Context, pos: Pos2, path: PathBuf) {
        let _ = ctx.run(
            egui::RawInput {
                events: vec![egui::Event::PointerMoved(pos)],
                ..Default::default()
            },
            |ctx| studio.handle_os_drop(ctx, vec![path.clone()]),
        );
    }

    fn sampler_drop_studio() -> (Studio, u64) {
        let mut studio = Studio::with_sample_rate(48_000);
        let track_id = studio
            .project
            .tracks
            .iter()
            .find(|track| track.kind == TrackKind::Midi)
            .unwrap()
            .id;
        studio.selected_track = Some(track_id);
        studio.load_native_device(Some(track_id), SAMPLER_BANK);
        studio.detail = Detail::Channel;
        studio.sampler_ui.set_test_drop_rects(
            Rect::from_min_size(Pos2::new(10.0, 10.0), Vec2::new(80.0, 40.0)),
            Some(Rect::from_min_size(
                Pos2::new(10.0, 10.0),
                Vec2::new(80.0, 40.0),
            )),
        );
        studio.library.panel = Rect::from_min_size(Pos2::new(600.0, 0.0), Vec2::new(260.0, 600.0));
        (studio, track_id)
    }

    fn sampler_zones(studio: &Studio, track_id: u64) -> Vec<SampleRef> {
        studio
            .project
            .tracks
            .iter()
            .find(|track| track.id == track_id)
            .and_then(|track| track.instrument.as_ref())
            .and_then(|instrument| instrument.sampler.as_ref())
            .map(|sampler| {
                sampler
                    .zones
                    .iter()
                    .map(|zone| zone.sample.clone())
                    .collect()
            })
            .unwrap_or_default()
    }

    fn audio_drop_studio(view: View, with_track: bool) -> (Studio, Option<u64>) {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project = Project::new("audio batch", Tempo::from_bpm(120.0).unwrap());
        studio.selected_track = None;
        studio.project.tracks.clear();
        let track = if with_track {
            studio.add_audio_track();
            studio.selected_track
        } else {
            None
        };
        studio.selected_track = track;
        studio.view = view;
        studio.library.panel = Rect::from_min_size(Pos2::new(600.0, 0.0), Vec2::new(260.0, 600.0));
        (studio, track)
    }

    fn midi_drop_studio(tag: &str) -> Studio {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project = Project::new(tag, Tempo::from_bpm(120.0).unwrap());
        studio.selected_track = None;
        studio.project.tracks.clear();
        studio.view = View::Arrangement;
        studio.library.panel = Rect::from_min_size(Pos2::new(600.0, 0.0), Vec2::new(260.0, 600.0));
        studio
    }

    fn clip_sources(track: &Track) -> Vec<PathBuf> {
        track
            .clips
            .iter()
            .filter_map(|clip| match &clip.kind {
                ClipKind::Audio(audio) => Some(audio.source.clone()),
                _ => None,
            })
            .collect()
    }

    fn track_clip_sources(studio: &Studio, track_id: u64) -> Vec<PathBuf> {
        studio
            .project
            .tracks
            .iter()
            .find(|track| track.id == track_id)
            .map(clip_sources)
            .unwrap_or_default()
    }

    fn track_session_sources(studio: &Studio, track_id: u64) -> Vec<PathBuf> {
        studio
            .project
            .tracks
            .iter()
            .find(|track| track.id == track_id)
            .map(|track| {
                track
                    .session_slots
                    .values()
                    .filter_map(|clip| match &clip.kind {
                        ClipKind::Audio(audio) => Some(audio.source.clone()),
                        _ => None,
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    fn track_session_slot_count(studio: &Studio, track_id: u64) -> usize {
        studio
            .project
            .tracks
            .iter()
            .find(|track| track.id == track_id)
            .map_or(0, |track| track.session_slots.len())
    }

    #[test]
    fn hot_swap_on_a_pad_is_one_undo_step_and_undo_restores_the_previous_sample() {
        let ctx = eg_test_context();
        let (mut studio, track, dir) = drum_rack_studio("pad-swap");
        let before = studio.project.clone();
        let new_sample = dir.join("new-kick.wav");
        write_test_wav(&new_sample, 2_400, 48_000);
        studio.library.hot_swap = Some(HotSwapTarget::Pad {
            track,
            bank: daw_core::drum_rack::DrumBank::A,
            pad: 3,
        });
        assert!(studio.apply_hot_swap_item(&LibraryItem::Sample(new_sample.clone())));
        pump_pad_swap(&mut studio, &ctx, |studio| {
            pad_sample(studio, track, 3)
                == Some(SampleRef::File {
                    path: new_sample.clone(),
                })
        });
        assert_eq!(
            pad_sample(&studio, track, 5),
            Some(SampleRef::File {
                path: dir.join("old-hit.wav")
            })
        );
        assert!(studio.soundfont_rebuild_pending);
        observe_swap(&mut studio);
        assert_eq!(studio.history.undo_len(), 1, "one click is one undo step");
        // Wrong row types are left to normal selection/audition, never a swap.
        assert!(!studio.apply_hot_swap_item(&LibraryItem::Effect(BuiltinEffectKind::Eq3)));
        assert_eq!(
            pad_sample(&studio, track, 3),
            Some(SampleRef::File { path: new_sample })
        );
        // Still armed until toggled off or replaced.
        assert!(studio.library.hot_swap.is_some());
        studio.toggle_hot_swap_target();
        assert!(studio.library.hot_swap.is_none());

        studio.history_step(false);
        assert_eq!(
            studio.project, before,
            "undo restores the previous pad sample in one step"
        );
        studio.history_step(true);
        assert_eq!(
            pad_sample(&studio, track, 3),
            Some(SampleRef::File {
                path: dir.join("new-kick.wav")
            })
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn hot_swap_does_not_survive_project_replacement_with_reused_track_ids() {
        let (mut studio, track, dir) = drum_rack_studio("swap-project");
        let _scratch = ScratchDir(dir.clone());
        let path = dir.join("same-id-reopen.rusty");
        studio.library.hot_swap = Some(HotSwapTarget::Pad {
            track,
            bank: daw_core::drum_rack::DrumBank::A,
            pad: 3,
        });
        let replacement = studio.project.clone();
        studio.install_project_at(Some(path), replacement, HashMap::new(), Vec::new());
        assert!(
            studio.library.hot_swap.is_none(),
            "replacing the project, including same-ID reopen/new project, must disarm hot-swap"
        );
        let before = studio.project.clone();
        let new_sample = dir.join("after-reopen.wav");
        assert!(
            !studio.apply_hot_swap_item(&LibraryItem::Sample(new_sample)),
            "a stale target must not replace a same-ID pad in the new project"
        );
        assert_eq!(studio.project, before);
    }

    #[test]
    fn hot_swap_on_a_midi_track_replaces_its_instrument_in_one_undo_step() {
        let (mut studio, track, dir) = drum_rack_studio("instrument-swap");
        let before = studio.project.clone();
        studio.library.hot_swap = Some(HotSwapTarget::Instrument { track });
        let item = LibraryItem::FactoryInstrument(
            "fixture-pack".into(),
            "piano.sfz".into(),
            "Fixture Piano".into(),
        );
        assert!(studio.apply_hot_swap_item(&item));
        let loaded = studio
            .project
            .tracks
            .iter()
            .find(|candidate| candidate.id == track)
            .and_then(|track| track.instrument.as_ref())
            .and_then(|instrument| instrument.multisampler.clone())
            .expect("the MIDI track now carries the clicked factory instrument");
        assert_eq!(
            loaded.sfz,
            Some(SampleRef::Content {
                pack: "fixture-pack".into(),
                path: "piano.sfz".into(),
            })
        );
        observe_swap(&mut studio);
        assert_eq!(studio.history.undo_len(), 1);
        // A sample does not replace an instrument target; normal audition wins.
        assert!(!studio.apply_hot_swap_item(&LibraryItem::Sample(dir.join("x.wav"))));
        studio.history_step(false);
        assert_eq!(
            studio.project, before,
            "undo restores the drum rack instrument"
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn enter_activates_a_library_sample_into_the_selected_drum_pad() {
        let ctx = eg_test_context();
        let (mut studio, track, dir) = drum_rack_studio("enter-pad");
        let before = studio.project.clone();
        studio.drum_ui.selected_pad = 5;
        let path = dir.join("via-enter.wav");
        write_test_wav(&path, 2_400, 48_000);
        studio.activate_library_item(LibraryItem::Sample(path.clone()));
        pump_pad_swap(&mut studio, &ctx, |studio| {
            pad_sample(studio, track, 5) == Some(SampleRef::File { path: path.clone() })
        });
        assert_eq!(
            pad_sample(&studio, track, 3),
            Some(SampleRef::File {
                path: dir.join("old-kick.wav")
            })
        );
        observe_swap(&mut studio);
        assert_eq!(studio.history.undo_len(), 1);
        studio.history_step(false);
        assert_eq!(studio.project, before);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn focused_library_arrows_move_selection_and_enter_loads_without_global_keys() {
        let ctx = eg_test_context();
        let (mut studio, track, dir) = drum_rack_studio("keyboard");
        let path = dir.join("arrow-load.wav");
        write_test_wav(&path, 2_400, 48_000);
        studio.library.visible = vec![
            ("fx:EQ3".into(), LibraryItem::Effect(BuiltinEffectKind::Eq3)),
            (
                format!("sample:{}", path.display()),
                LibraryItem::Sample(path.clone()),
            ),
        ];
        let press = |studio: &mut Studio, key: egui::Key, focused: bool| {
            let _ = ctx.run(
                egui::RawInput {
                    events: vec![egui::Event::Key {
                        key,
                        physical_key: None,
                        pressed: true,
                        repeat: false,
                        modifiers: egui::Modifiers::NONE,
                    }],
                    ..Default::default()
                },
                |ctx| {
                    if focused {
                        // In the app the Library's focusable widget is drawn every
                        // frame before this handler; mirror that ownership here.
                        ctx.memory_mut(|memory| memory.request_focus(library_keyboard_id()));
                    }
                    studio.library_keyboard(ctx);
                    assert_eq!(
                        !ctx.input(|input| input.key_pressed(key)),
                        focused,
                        "library key consumption for {key:?}"
                    );
                },
            );
        };
        // Without the Library keyboard context the browser ignores the keys.
        press(&mut studio, egui::Key::ArrowDown, false);
        assert_eq!(studio.library_selected, None);
        press(&mut studio, egui::Key::ArrowDown, true);
        assert_eq!(studio.library_selected.as_deref(), Some("fx:EQ3"));
        press(&mut studio, egui::Key::ArrowDown, true);
        assert_eq!(
            studio.library_selected,
            Some(format!("sample:{}", path.display()))
        );
        press(&mut studio, egui::Key::ArrowUp, true);
        assert_eq!(studio.library_selected.as_deref(), Some("fx:EQ3"));
        press(&mut studio, egui::Key::ArrowDown, true);
        press(&mut studio, egui::Key::Enter, true);
        pump_pad_swap(&mut studio, &ctx, |studio| {
            pad_sample(studio, track, 3) == Some(SampleRef::File { path: path.clone() })
        });
        assert_eq!(
            pad_sample(&studio, track, 3),
            Some(SampleRef::File { path: path.clone() }),
            "Enter loads the selected sample into the selected pad"
        );
        observe_swap(&mut studio);
        assert_eq!(studio.history.undo_len(), 1);
        let _ = fs::remove_dir_all(dir);
    }

    fn write_test_wav(path: &Path, frames: usize, rate: u32) {
        write_test_tone(path, frames, rate, 440.0);
    }

    fn write_test_tone(path: &Path, frames: usize, rate: u32, hz: f32) {
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: rate,
            bits_per_sample: 32,
            sample_format: hound::SampleFormat::Float,
        };
        let mut writer = hound::WavWriter::create(path, spec).unwrap();
        for i in 0..frames {
            let sample = (std::f32::consts::TAU * hz * i as f32 / rate as f32).sin() * 0.2;
            writer.write_sample(sample).unwrap();
        }
        writer.finalize().unwrap();
    }

    #[test]
    fn os_folder_drop_on_the_library_adds_a_place_without_touching_the_project() {
        let ctx = eg_test_context();
        let dir = std::env::temp_dir().join(format!("rusty-460-os-folder-{}", std::process::id()));
        let config =
            std::env::temp_dir().join(format!("rusty-460-os-config-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_dir_all(&config);
        fs::create_dir_all(dir.join("nested")).unwrap();
        fs::create_dir_all(&config).unwrap();
        let mut studio = Studio::with_sample_rate(48_000);
        studio.settings = AppSettings::load(Some(config.clone()));
        studio.sample_roots.clear();
        studio.rescan_library();
        studio.library.panel = Rect::from_min_size(Pos2::ZERO, Vec2::new(260.0, 600.0));
        let before = studio.project.clone();
        let _ = ctx.run(
            egui::RawInput {
                events: vec![egui::Event::PointerMoved(Pos2::new(100.0, 100.0))],
                ..Default::default()
            },
            |ctx| studio.handle_os_drop(ctx, vec![dir.clone()]),
        );
        assert_eq!(studio.project, before, "a folder drop never imports audio");
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            studio.poll_factory(&ctx);
            studio.pump_library_index();
            if studio.library.pending_saves == 0 && studio.settings.library_places.contains(&dir) {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "folder place was not saved/confirmed"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(studio.settings.library_places, vec![dir.clone()]);
        assert!(studio.settings.library_places.len() == 1);
        let _ = ctx.run(
            egui::RawInput {
                events: vec![egui::Event::PointerMoved(Pos2::new(900.0, 100.0))],
                ..Default::default()
            },
            |ctx| studio.handle_os_drop(ctx, vec![dir.clone()]),
        );
        pump_os_drop(&mut studio, &ctx, |studio| {
            studio.status.contains("use + folder in the library")
        });
        assert_eq!(
            studio.settings.library_places,
            vec![dir.clone()],
            "a folder dropped elsewhere does not add a place"
        );
        let _ = fs::remove_dir_all(dir);
        let _ = fs::remove_dir_all(config);
    }

    #[test]
    fn os_audio_drop_lands_on_the_selected_audio_track_and_on_a_drum_pad() {
        let ctx = eg_test_context();
        let dir = std::env::temp_dir().join(format!("rusty-460-os-audio-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let wav = dir.join("drop.wav");
        write_test_wav(&wav, 4_800, 48_000);

        // 1. Selected audio track receives the dropped file as a clip.
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project = Project::new("drop", Tempo::from_bpm(120.0).unwrap());
        studio.add_audio_track();
        let audio_track = studio.selected_track.unwrap();
        studio.library.panel = Rect::from_min_size(Pos2::new(600.0, 0.0), Vec2::new(260.0, 600.0));
        let _ = ctx.run(
            egui::RawInput {
                events: vec![egui::Event::PointerMoved(Pos2::new(900.0, 300.0))],
                ..Default::default()
            },
            |ctx| studio.handle_os_drop(ctx, vec![wav.clone()]),
        );
        pump_os_drop(&mut studio, &ctx, |studio| {
            studio
                .project
                .tracks
                .iter()
                .find(|track| track.id == audio_track)
                .is_some_and(|track| track.clips.len() == 1)
        });
        let track = studio
            .project
            .tracks
            .iter()
            .find(|track| track.id == audio_track)
            .unwrap();
        assert_eq!(track.clips.len(), 1, "drop on the selected audio track");
        assert_eq!(studio.project.tracks.len(), 1, "no extra track created");

        // 2. Drop on an open DRUM RACK pad replaces that pad's sample.
        let (mut studio, drum_track, drum_dir) = drum_rack_studio("os-pad");
        studio.detail = Detail::Channel;
        studio.drum_ui.track = Some(drum_track);
        studio.drum_ui.bank = daw_core::drum_rack::DrumBank::A;
        studio.drum_ui.set_test_pad_rect(
            2,
            Rect::from_min_size(Pos2::new(10.0, 10.0), Vec2::new(60.0, 30.0)),
        );
        studio.library.panel = Rect::from_min_size(Pos2::new(600.0, 0.0), Vec2::new(260.0, 600.0));
        let tracks_before = studio.project.tracks.len();
        let _ = ctx.run(
            egui::RawInput {
                events: vec![egui::Event::PointerMoved(Pos2::new(30.0, 20.0))],
                ..Default::default()
            },
            |ctx| studio.handle_os_drop(ctx, vec![wav.clone()]),
        );
        pump_os_drop(&mut studio, &ctx, |studio| {
            pad_sample(studio, drum_track, 2) == Some(SampleRef::File { path: wav.clone() })
        });
        assert_eq!(
            pad_sample(&studio, drum_track, 2),
            Some(SampleRef::File { path: wav.clone() }),
            "dropped WAV replaces the pad under the pointer"
        );
        assert_eq!(
            pad_sample(&studio, drum_track, 3),
            Some(SampleRef::File {
                path: drum_dir.join("old-kick.wav")
            })
        );
        assert_eq!(
            studio.project.tracks.len(),
            tracks_before,
            "pad drop does not import a new audio track"
        );
        observe_swap(&mut studio);
        assert_eq!(studio.history.undo_len(), 1);
        let _ = fs::remove_dir_all(dir);
        let _ = fs::remove_dir_all(drum_dir);
    }

    #[test]
    fn a_live_plugin_gap_consumes_the_release_before_the_channel() {
        for extension in ["lv2", "clap", "vst3"] {
            let ctx = eg_test_context();
            let pos = Pos2::new(30.0, 30.0);
            let item = LibraryItem::Plugin(format!("bundle.{extension}").into());
            let mut drops = Vec::new();
            for pressed in [true, false] {
                let input = egui::RawInput {
                    events: vec![egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: Default::default(),
                    }],
                    ..Default::default()
                };
                let _ = ctx.run(input, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        if pressed {
                            egui::DragAndDrop::set_payload(ctx, item.clone());
                        }
                        let gap = Rect::from_center_size(pos, Vec2::new(20.0, 16.0));
                        drops.extend(library_effect_drop_on(ui, gap));
                        assert!(
                            library_drop_on(ui, ui.max_rect(), Some(TrackKind::Audio)).is_none()
                        );
                    });
                });
            }
            assert_eq!(drops, [Ok(item)]);
        }
        assert!(live_plugin_format(Path::new("offline.so")).is_none());
    }

    #[test]
    fn mastering_recipe_gap_release_is_handled_by_enclosing_destination() {
        let ctx = eg_test_context();
        let pos = Pos2::new(30.0, 30.0);
        let cases = [
            (
                daw_core::MasteringRecipe::CleanFinish,
                TrackKind::Master,
                true,
            ),
            (
                daw_core::MasteringRecipe::CleanFinish,
                TrackKind::Audio,
                false,
            ),
            (daw_core::MasteringRecipe::DrumGlue, TrackKind::Audio, true),
            (
                daw_core::MasteringRecipe::DrumGlue,
                TrackKind::Master,
                false,
            ),
        ];
        for (recipe, kind, expected_accept) in cases {
            let item = LibraryItem::MasteringRecipe(recipe);
            assert_eq!(
                library_item_accepts(&item, Some(kind)),
                expected_accept,
                "explicit destination acceptance for {recipe:?} on {kind:?}"
            );
            let mut gap_drops = Vec::new();
            let mut enclosing_drops = Vec::new();
            for pressed in [true, false] {
                let input = egui::RawInput {
                    events: vec![egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    }],
                    ..Default::default()
                };
                let _ = ctx.run(input, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        if pressed {
                            egui::DragAndDrop::set_payload(ctx, item.clone());
                        }
                        let gap = Rect::from_center_size(pos, Vec2::new(20.0, 16.0));
                        if let Some(drop) = library_effect_drop_on(ui, gap) {
                            gap_drops.push(drop);
                        }
                        if let Some(drop) = library_drop_on(ui, ui.max_rect(), Some(kind)) {
                            enclosing_drops.push(drop);
                        }
                    });
                });
            }
            assert!(
                gap_drops.is_empty(),
                "recipe gap must not consume the release: {recipe:?} on {kind:?}"
            );
            assert_eq!(
                enclosing_drops,
                vec![item.clone()],
                "enclosing destination receives recipe payload: {recipe:?} on {kind:?}"
            );
            let expected_kinds: Vec<_> = daw_core::recipe_effects(recipe)
                .into_iter()
                .map(|effect| effect.kind)
                .collect();
            match (recipe, kind, expected_accept) {
                (daw_core::MasteringRecipe::CleanFinish, TrackKind::Master, true) => {
                    let mut studio = Studio::with_sample_rate(48_000);
                    studio.project.tracks.clear();
                    studio.selected_track = None;
                    studio.master_focus = None;
                    studio.apply_master_drop(item);
                    assert_eq!(
                        studio
                            .project
                            .master
                            .effects
                            .iter()
                            .map(|effect| effect.kind)
                            .collect::<Vec<_>>(),
                        expected_kinds,
                        "master route applies CleanFinish to master inserts"
                    );
                    assert!(studio.project.tracks.is_empty());
                }
                (daw_core::MasteringRecipe::DrumGlue, TrackKind::Audio, true) => {
                    let mut studio = Studio::with_sample_rate(48_000);
                    studio.project.tracks = vec![Track::new(1, "Bus", TrackKind::Audio)];
                    studio.apply_library_drop(Some(1), item);
                    assert_eq!(
                        studio.project.tracks[0]
                            .effects
                            .iter()
                            .map(|effect| effect.kind)
                            .collect::<Vec<_>>(),
                        expected_kinds,
                        "bus route applies DrumGlue to the target track"
                    );
                    assert!(studio.project.master.effects.is_empty());
                }
                (daw_core::MasteringRecipe::CleanFinish, TrackKind::Audio, false) => {
                    let mut studio = Studio::with_sample_rate(48_000);
                    studio.project.tracks = vec![Track::new(1, "Bus", TrackKind::Audio)];
                    let before = studio.project.clone();
                    studio.apply_library_drop(Some(1), item);
                    assert_eq!(
                        studio.project, before,
                        "master recipe on an audio destination is refused without mutation"
                    );
                    assert!(
                        studio
                            .status
                            .contains("master chains go on the master strip or its channel"),
                        "{}",
                        studio.status
                    );
                }
                (daw_core::MasteringRecipe::DrumGlue, TrackKind::Master, false) => {
                    let mut studio = Studio::with_sample_rate(48_000);
                    studio.project.tracks.clear();
                    let before = studio.project.clone();
                    studio.apply_master_drop(item);
                    assert_eq!(
                        studio.project, before,
                        "bus recipe on master destination is refused without mutation"
                    );
                    assert!(
                        studio
                            .status
                            .contains("bus chains go on an audio, midi or group track"),
                        "{}",
                        studio.status
                    );
                }
                _ => unreachable!(),
            }
        }
    }

    #[test]
    fn library_items_only_drop_where_they_fit() {
        let piano = PRESETS[0];
        let fx = LibraryItem::Effect(BuiltinEffectKind::Eq3);
        assert!(library_item_accepts(
            &LibraryItem::Instrument(piano),
            Some(TrackKind::Midi)
        ));
        assert!(
            library_item_accepts(&LibraryItem::Instrument(piano), None),
            "new MIDI track"
        );
        assert!(!library_item_accepts(
            &LibraryItem::Instrument(piano),
            Some(TrackKind::Audio)
        ));
        for kind in [TrackKind::Audio, TrackKind::Midi, TrackKind::Group] {
            assert!(library_item_accepts(&fx, Some(kind)));
        }
        assert!(!library_item_accepts(&fx, None));
        let rack = LibraryItem::Native(DRUM_RACK_BANK);
        assert!(library_item_accepts(&rack, Some(TrackKind::Midi)));
        assert!(library_item_accepts(&rack, None), "new MIDI track");
        assert!(!library_item_accepts(&rack, Some(TrackKind::Audio)));
        let song = LibraryItem::Midi("song.mid".into());
        assert!(library_item_accepts(&song, Some(TrackKind::Midi)));
        assert!(library_item_accepts(&song, None), "new tracks");
        assert!(!library_item_accepts(&song, Some(TrackKind::Audio)));
        let wav = LibraryItem::Sample("kick.wav".into());
        assert!(library_item_accepts(&wav, Some(TrackKind::Audio)));
        assert!(!library_item_accepts(&wav, Some(TrackKind::Midi)));
    }

    #[test]
    fn dropping_an_effect_on_a_track_adds_it_to_that_track() {
        let creation = eframe::CreationContext::_new_kittest(egui::Context::default());
        let mut studio = Studio::new(&creation, None);
        let target = studio.project.tracks[1].id;
        studio.selected_track = Some(studio.project.tracks[0].id);
        studio.apply_library_drop(
            Some(target),
            LibraryItem::Effect(BuiltinEffectKind::Compressor),
        );
        let track = studio
            .project
            .tracks
            .iter()
            .find(|t| t.id == target)
            .unwrap();
        assert_eq!(track.effects.len(), 1);
        assert_eq!(track.effects[0].kind, BuiltinEffectKind::Compressor);
        assert_eq!(studio.selected_track, Some(target));
        assert_eq!(
            studio.detail,
            Detail::Channel,
            "the CHANNEL tab shows the new device"
        );
        assert!(
            studio.project.tracks[0].effects.is_empty(),
            "not the previously selected track"
        );
    }

    #[test]
    fn vst2_drop_keeps_the_target_tracks_selected_clip_for_offline_render() {
        let mut studio = Studio::with_sample_rate(44_100);
        let (track, clip) = studio
            .project
            .tracks
            .iter()
            .find_map(|track| track.all_clips().next().map(|clip| (track.id, clip.id)))
            .unwrap();
        studio.selected_track = Some(track);
        studio.selected_clip = Some(clip);
        studio.apply_library_drop(
            Some(track),
            LibraryItem::Plugin(PathBuf::from("/tmp/test-vst2.so")),
        );
        assert_eq!(studio.selected_clip, Some(clip));
        assert!(studio.plugin_windows.tools);
    }

    #[test]
    fn an_instrument_dropped_on_an_audio_track_is_refused() {
        let creation = eframe::CreationContext::_new_kittest(egui::Context::default());
        let mut studio = Studio::new(&creation, None);
        studio.add_audio_track();
        let audio = studio.selected_track.unwrap();
        let before = studio.project.clone();
        studio.apply_library_drop(Some(audio), LibraryItem::Instrument(PRESETS[0]));
        assert_eq!(studio.project, before);
        assert!(studio.status.contains("midi"));
    }

    /// Full pointer path: press on a Library row, drag over a drop zone and
    /// release; the payload arrives exactly once.
    #[test]
    fn a_dragged_library_row_is_delivered_to_the_drop_zone() {
        use egui::{Event, PointerButton, RawInput};
        let ctx = eg_test_context();
        let source = Rect::from_min_size(Pos2::new(10.0, 10.0), Vec2::new(200.0, 28.0));
        let zone = Rect::from_min_size(Pos2::new(400.0, 200.0), Vec2::new(300.0, 80.0));
        let mut delivered = Vec::new();
        let frame = |events: Vec<Event>, delivered: &mut Vec<LibraryItem>| {
            let _ = ctx.run(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1000.0, 600.0))),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let row = ui.put(source, |ui: &mut egui::Ui| {
                            eg_list_row(ui, EgGlyph::Circle, "EQ3", "DRAG", false, true)
                        });
                        row.dnd_set_drag_payload(LibraryItem::Effect(BuiltinEffectKind::Eq3));
                        if let Some(item) = library_drop_on(ui, zone, Some(TrackKind::Audio)) {
                            delivered.push(item);
                        }
                    });
                },
            );
        };
        let press = source.center();
        frame(vec![Event::PointerMoved(press)], &mut delivered);
        frame(
            vec![Event::PointerButton {
                pos: press,
                button: PointerButton::Primary,
                pressed: true,
                modifiers: Default::default(),
            }],
            &mut delivered,
        );
        for step in 1..=6 {
            let pos = press + (zone.center() - press) * (step as f32 / 6.0);
            frame(vec![Event::PointerMoved(pos)], &mut delivered);
        }
        frame(
            vec![Event::PointerButton {
                pos: zone.center(),
                button: PointerButton::Primary,
                pressed: false,
                modifiers: Default::default(),
            }],
            &mut delivered,
        );
        frame(vec![], &mut delivered);
        assert_eq!(delivered, vec![LibraryItem::Effect(BuiltinEffectKind::Eq3)]);
    }

    /// Two audio-track drop zones driven with real pointer events. `cover`
    /// floats an area above them; `clip` limits what their ui may show.
    struct DropBench {
        ctx: egui::Context,
        zones: [Rect; 2],
        cover: Option<Rect>,
        clip: Option<Rect>,
    }

    #[derive(Debug, Default, PartialEq)]
    struct DropFrame {
        delivered: Vec<(usize, LibraryItem)>,
        outlined: Vec<(usize, Color32)>,
    }

    impl DropBench {
        fn new() -> Self {
            let size = Vec2::new(200.0, 80.0);
            Self {
                ctx: eg_test_context(),
                zones: [
                    Rect::from_min_size(Pos2::new(100.0, 100.0), size),
                    Rect::from_min_size(Pos2::new(500.0, 100.0), size),
                ],
                cover: None,
                clip: None,
            }
        }

        fn run(
            &self,
            events: Vec<egui::Event>,
            mut draw: impl FnMut(&mut egui::Ui),
        ) -> egui::FullOutput {
            self.ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1000.0, 600.0))),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    if let Some(cover) = self.cover {
                        egui::Area::new(egui::Id::new("library-drop-cover"))
                            .order(egui::Order::Foreground)
                            .fixed_pos(cover.min)
                            .show(ctx, |ui| {
                                ui.allocate_exact_size(cover.size(), Sense::hover());
                            });
                    }
                    egui::CentralPanel::default().show(ctx, |ui| {
                        if let Some(clip) = self.clip {
                            ui.set_clip_rect(clip);
                        }
                        draw(ui);
                    });
                },
            )
        }

        fn frame(&self, events: Vec<egui::Event>) -> DropFrame {
            let mut delivered = Vec::new();
            let output = self.run(events, |ui| {
                for (index, zone) in self.zones.iter().enumerate() {
                    if let Some(item) = library_drop_on(ui, *zone, Some(TrackKind::Audio)) {
                        delivered.push((index, item));
                    }
                }
            });
            let outlined = output
                .shapes
                .iter()
                .filter_map(|clipped| match &clipped.shape {
                    egui::epaint::Shape::Rect(shape) if shape.stroke.width == 1.5 => self
                        .zones
                        .iter()
                        .position(|zone| zone.shrink(1.0) == shape.rect)
                        .map(|index| (index, shape.stroke.color)),
                    _ => None,
                })
                .collect();
            DropFrame {
                delivered,
                outlined,
            }
        }

        /// Hold the primary button away from every zone with `item` in hand.
        fn grab(&self, item: &LibraryItem) {
            let start = Pos2::new(2.0, 2.0);
            self.frame(vec![
                egui::Event::PointerMoved(start),
                drop_button(start, egui::PointerButton::Primary, true),
            ]);
            egui::DragAndDrop::set_payload(&self.ctx, item.clone());
        }
    }

    fn drop_button(pos: Pos2, button: egui::PointerButton, pressed: bool) -> egui::Event {
        egui::Event::PointerButton {
            pos,
            button,
            pressed,
            modifiers: egui::Modifiers::NONE,
        }
    }

    fn drop_release(pos: Pos2) -> egui::Event {
        drop_button(pos, egui::PointerButton::Primary, false)
    }

    #[test]
    fn library_drop_does_not_use_the_next_drag_item() {
        use egui::{Event, PointerButton};
        let bench = DropBench::new();
        let sources = [
            Rect::from_min_size(Pos2::new(10.0, 10.0), Vec2::new(200.0, 28.0)),
            Rect::from_min_size(Pos2::new(300.0, 10.0), Vec2::new(200.0, 28.0)),
        ];
        let items = [
            LibraryItem::Sample("/nope/first.wav".into()),
            LibraryItem::Sample("/nope/second.wav".into()),
        ];
        let frame = |events| {
            let mut delivered = Vec::new();
            let _ = bench.run(events, |ui| {
                for (rect, item) in sources.into_iter().zip(&items) {
                    let row = ui.put(rect, |ui: &mut egui::Ui| {
                        eg_list_row(ui, EgGlyph::Wave, &item.label(), "DRAG", false, true)
                    });
                    row.dnd_set_drag_payload(item.clone());
                }
                for (index, rect) in bench.zones.into_iter().enumerate() {
                    if let Some(item) = library_drop_on(ui, rect, Some(TrackKind::Audio)) {
                        delivered.push((index, item));
                    }
                }
            });
            delivered
        };
        let first = sources[0].center();
        let second = sources[1].center();
        let [first_target, second_target] = bench.zones.map(|rect| rect.center());
        frame(vec![Event::PointerMoved(first)]);
        frame(vec![drop_button(first, PointerButton::Primary, true)]);
        frame(vec![Event::PointerMoved(first_target)]);

        assert_eq!(
            frame(vec![
                drop_release(first_target),
                Event::PointerMoved(second),
                drop_button(second, PointerButton::Primary, true),
                Event::PointerMoved(second + Vec2::new(16.0, 0.0)),
            ]),
            [(0, items[0].clone())]
        );
        assert!(frame(vec![Event::PointerMoved(second_target)]).is_empty());
        assert_eq!(frame(vec![drop_release(second_target)]), [(1, items[1].clone())]);
        assert!(frame(vec![]).is_empty());
    }

    /// Motion batched after the release belongs to the next gesture. The
    /// second item does not fit an audio track: its refusal is the release
    /// target's too, so the caller still gets it exactly once.
    #[test]
    fn library_drop_uses_the_release_point_not_later_motion() {
        use egui::Event;
        for (item, ink) in [
            (LibraryItem::Effect(BuiltinEffectKind::Eq3), EG_EMBER),
            (LibraryItem::Instrument(PRESETS[0]), EG_SMOKE),
        ] {
            for (from, to) in [(0, 1), (1, 0)] {
                let bench = DropBench::new();
                let [a, b] = [bench.zones[from].center(), bench.zones[to].center()];
                for after in [Event::PointerMoved(b), Event::PointerGone] {
                    bench.grab(&item);
                    // Hover still follows the live pointer, newest motion last.
                    let hover = bench.frame(vec![Event::PointerMoved(b), Event::PointerMoved(a)]);
                    assert_eq!(hover.outlined, [(from, ink)]);
                    assert!(hover.delivered.is_empty());

                    let released = bench.frame(vec![drop_release(a), after.clone()]);
                    assert_eq!(
                        released.delivered,
                        [(from, item.clone())],
                        "released over zone {from}, then {after:?}"
                    );
                    assert_eq!(released.outlined, [(from, ink)]);
                    assert_eq!(
                        bench.frame(vec![Event::PointerMoved(b)]),
                        DropFrame::default()
                    );
                }
            }
        }

        // Released over nothing: later motion must not find a target.
        let bench = DropBench::new();
        bench.grab(&LibraryItem::Effect(BuiltinEffectKind::Eq3));
        let released = bench.frame(vec![
            drop_release(Pos2::new(400.0, 400.0)),
            Event::PointerMoved(bench.zones[0].center()),
        ]);
        assert_eq!(released, DropFrame::default());
    }

    /// An instrument refused by the gap must not reach the channel around it,
    /// where it would replace the synth, because the pointer moved on.
    #[test]
    fn library_gap_refusal_survives_motion_into_the_channel() {
        let bench = DropBench::new();
        let gap = Rect::from_min_size(Pos2::new(300.0, 100.0), Vec2::new(20.0, 200.0));
        bench.grab(&LibraryItem::Native(DRUM_RACK_BANK));
        let mut gap_drop = None;
        let mut channel_drop = None;
        let _ = bench.run(
            vec![
                drop_release(gap.center()),
                egui::Event::PointerMoved(Pos2::new(600.0, 300.0)),
            ],
            |ui| {
                gap_drop = library_effect_drop_on(ui, gap);
                channel_drop = library_drop_on(ui, ui.max_rect(), Some(TrackKind::Midi));
            },
        );
        assert_eq!(gap_drop, Some(Err("drop an audio effect in the gap")));
        assert_eq!(channel_drop, None);
    }

    /// A target under a floating layer, or scrolled out of its clip, is not
    /// what the user pointed at. The part still in view keeps working.
    #[test]
    fn library_drop_ignores_covered_and_clipped_targets() {
        use egui::Event;
        let item = LibraryItem::Effect(BuiltinEffectKind::Eq3);
        for covered in [true, false] {
            let mut bench = DropBench::new();
            let zone = bench.zones[0];
            let (left, right) = zone.split_left_right_at_fraction(0.5);
            if covered {
                bench.cover = Some(left);
            } else {
                bench.clip = Some(Rect::from_min_max(right.min, Pos2::new(1000.0, 600.0)));
            }
            let (hidden, visible) = (left.center(), right.center());

            bench.grab(&item);
            assert_eq!(
                bench.frame(vec![Event::PointerMoved(hidden)]),
                DropFrame::default(),
                "no outline on a hidden target, covered {covered}"
            );
            assert_eq!(
                bench.frame(vec![drop_release(hidden)]),
                DropFrame::default(),
                "no drop on a hidden target, covered {covered}"
            );

            bench.grab(&item);
            assert_eq!(
                bench.frame(vec![drop_release(hidden), Event::PointerMoved(visible)]),
                DropFrame::default(),
                "leaving the hidden part does not revive the drop, covered {covered}"
            );

            bench.grab(&item);
            assert_eq!(
                bench.frame(vec![Event::PointerMoved(visible)]).outlined,
                [(0, EG_EMBER)]
            );
            let released = bench.frame(vec![drop_release(visible), Event::PointerMoved(hidden)]);
            assert_eq!(
                released.delivered,
                [(0, item.clone())],
                "the visible part accepts, covered {covered}"
            );
        }
    }

    #[test]
    fn library_drag_cancels_without_a_primary_release() {
        use egui::{Event, PointerButton};
        let item = LibraryItem::Effect(BuiltinEffectKind::Eq3);
        let bench = DropBench::new();
        let over = bench.zones[0].center();
        let escape = Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        for cancel in [
            vec![
                drop_button(over, PointerButton::Secondary, true),
                drop_button(over, PointerButton::Secondary, false),
            ],
            vec![escape],
        ] {
            bench.grab(&item);
            bench.frame(vec![Event::PointerMoved(over)]);
            let cancelled = bench.frame(cancel.clone());
            assert!(cancelled.delivered.is_empty(), "{cancel:?}");
            assert_eq!(
                bench.frame(vec![drop_release(over)]),
                DropFrame::default(),
                "nothing is left to drop after {cancel:?}"
            );
        }

        // A release of another button ends the drag even if the primary
        // release is delivered in the same frame.
        let secondary_click = [
            drop_button(over, PointerButton::Secondary, true),
            drop_button(over, PointerButton::Secondary, false),
        ];
        bench.grab(&item);
        assert_eq!(
            bench.frame(vec![secondary_click[0].clone(), secondary_click[1].clone(), drop_release(over)]),
            DropFrame::default()
        );
        bench.grab(&item);
        let released = bench.frame(vec![
            drop_release(over),
            secondary_click[0].clone(),
            secondary_click[1].clone(),
        ]);
        assert_eq!(released.delivered, [(0, item.clone())]);

        // Leaving the window only pauses the drag while the button is held.
        bench.grab(&item);
        bench.frame(vec![Event::PointerMoved(over)]);
        assert_eq!(bench.frame(vec![Event::PointerGone]), DropFrame::default());
        assert_eq!(
            bench.frame(vec![Event::PointerMoved(over)]).outlined,
            [(0, EG_EMBER)]
        );
        assert_eq!(bench.frame(vec![drop_release(over)]).delivered, [(0, item)]);
    }

    fn pump_pad_swap(studio: &mut Studio, ctx: &egui::Context, done: impl Fn(&Studio) -> bool) {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            studio.poll_native_samples(ctx);
            studio.poll_factory(ctx);
            if done(studio) {
                return;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "pad load never settled; status {}",
                studio.status
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Poll only the pad-load path so unrelated project-sample loads cannot
    /// set `soundfont_rebuild_pending` during a stale-result assertion.
    fn pump_pad_load(studio: &mut Studio, ctx: &egui::Context, done: impl Fn(&Studio) -> bool) {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            studio.poll_factory(ctx);
            if done(studio) {
                return;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "pad load never settled; status {}",
                studio.status
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn os_drop_idle(studio: &Studio) -> bool {
        studio.library.pad_load.drop_classify.outstanding == 0
            && studio.library.pad_load.pending.is_none()
    }

    fn pump_os_drop(studio: &mut Studio, ctx: &egui::Context, done: impl Fn(&Studio) -> bool) {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            studio.poll_factory(ctx);
            if done(studio) && os_drop_idle(studio) {
                return;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "os drop did not settle; outstanding {} pending {} status {}",
                studio.library.pad_load.drop_classify.outstanding,
                studio.library.pad_load.pending.is_some(),
                studio.status
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn rack_backed_studio(tag: &str) -> Studio {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project = Project::new(tag, Tempo::from_bpm(120.0).unwrap());
        studio
            .project
            .tracks
            .push(Track::new(1, "RACK", TrackKind::Midi));
        studio.selected_track = Some(1);
        studio.create_channel_instrument_rack(1).unwrap();
        studio.dirty = false;
        studio.soundfont_rebuild_pending = false;
        studio.history = ProjectHistory::new(&studio.project);
        studio
    }

    #[test]
    fn rack_backed_hot_swap_is_refused_before_any_project_or_ui_mutation() {
        let kit = daw_core::content::KitDef {
            name: "Refused Kit".into(),
            pads: vec![],
            mapping: String::new(),
            preview_role: String::new(),
        };
        let pack = InstalledPack {
            dir: PathBuf::from("/fixture/pack"),
            manifest: daw_core::content::PackManifest {
                id: "fixture".into(),
                name: "Fixture".into(),
                kits: vec![kit.clone()],
                ..Default::default()
            },
            assets: vec![],
        };
        let mut studio = rack_backed_studio("rack-swap");
        studio.factory.library = Some(Arc::new(ContentLibrary {
            root: PathBuf::from("/fixture"),
            packs: vec![pack],
            errors: vec![],
        }));
        let before = studio.project.clone();
        let selected_before = studio.selected_track;
        let devices_before = studio.show_devices;
        let dirty_before = studio.dirty;
        let rebuild_before = studio.soundfont_rebuild_pending;
        let hot_swap = Some(HotSwapTarget::Instrument { track: 1 });
        studio.library.hot_swap = hot_swap;
        let items = [
            LibraryItem::Instrument(PRESETS[0]),
            LibraryItem::Device(daw_engine::NativeKind::Poly, 0),
            LibraryItem::Native(DRUM_RACK_BANK),
            LibraryItem::FactoryInstrument("fixture".into(), "piano.sfz".into(), "Piano".into()),
            LibraryItem::FactoryKit("fixture".into(), 0),
        ];
        for item in &items {
            assert!(
                studio.apply_hot_swap_item(item),
                "compatible row belongs to the armed target"
            );
            assert_eq!(
                studio.project,
                before,
                "{} must not edit the project",
                item.label()
            );
            assert_eq!(
                studio.selected_track,
                selected_before,
                "{} must not change selection",
                item.label()
            );
            assert_eq!(
                studio.show_devices,
                devices_before,
                "{} must not open devices",
                item.label()
            );
            assert_eq!(
                studio.dirty,
                dirty_before,
                "{} must not mark dirty",
                item.label()
            );
            assert_eq!(
                studio.soundfont_rebuild_pending,
                rebuild_before,
                "{} must not queue a rebuild",
                item.label()
            );
            assert_eq!(
                studio.library.hot_swap,
                hot_swap,
                "{} keeps the target unchanged",
                item.label()
            );
            assert!(
                !studio.status.contains("hot-swapped"),
                "{} must not report success: {}",
                item.label(),
                studio.status
            );
        }
        studio.apply_library_drop(Some(1), LibraryItem::FactoryKit("fixture".into(), 0));
        assert_eq!(
            studio.project, before,
            "a direct factory-kit drop must also be refused"
        );
        studio.library.hot_swap = None;
        studio.selected_track = Some(1);
        studio.toggle_hot_swap_target();
        assert!(
            studio.library.hot_swap.is_none(),
            "a rack-backed track must not arm hot-swap"
        );
        assert!(!studio.status.contains("hot-swap on"), "{}", studio.status);
    }

    #[test]
    fn invalid_os_pad_drops_keep_the_working_pad_and_project_unchanged() {
        let ctx = eg_test_context();
        let dir =
            std::env::temp_dir().join(format!("rusty-460-invalid-drop-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let missing = dir.join("missing.wav");
        let corrupt = dir.join("corrupt.wav");
        fs::write(&corrupt, b"this is not a wav file").unwrap();
        let unsupported = dir.join("notes.txt");
        fs::write(&unsupported, b"plain text").unwrap();
        for path in [missing, corrupt, unsupported] {
            let (mut studio, track, drum_dir) = drum_rack_studio("invalid-drop");
            studio.detail = Detail::Channel;
            studio.drum_ui.bank = daw_core::drum_rack::DrumBank::A;
            studio.drum_ui.set_test_pad_rect(
                3,
                Rect::from_min_size(Pos2::new(10.0, 10.0), Vec2::new(60.0, 30.0)),
            );
            studio.library.panel =
                Rect::from_min_size(Pos2::new(600.0, 0.0), Vec2::new(260.0, 600.0));
            let before = studio.project.clone();
            let _ = ctx.run(
                egui::RawInput {
                    events: vec![egui::Event::PointerMoved(Pos2::new(30.0, 20.0))],
                    ..Default::default()
                },
                |ctx| studio.handle_os_drop(ctx, vec![path.clone()]),
            );
            assert_eq!(
                studio.project,
                before,
                "invalid drop {} must preserve the pad immediately",
                path.display()
            );
            let deadline = std::time::Instant::now() + Duration::from_secs(2);
            while !os_drop_idle(&studio) {
                assert!(
                    std::time::Instant::now() < deadline,
                    "invalid drop {} never settled",
                    path.display()
                );
                studio.poll_factory(&ctx);
                std::thread::sleep(Duration::from_millis(2));
            }
            studio.poll_factory(&ctx);
            assert_eq!(
                studio.project,
                before,
                "invalid drop {} must stay refused",
                path.display()
            );
            assert_eq!(
                pad_sample(&studio, track, 3),
                Some(SampleRef::File {
                    path: drum_dir.join("old-kick.wav")
                }),
                "the working pad stays in place for {}",
                path.display()
            );
            assert!(
                !studio.soundfont_rebuild_pending,
                "no stale rebuild for {}",
                path.display()
            );
            assert!(!studio.dirty, "no dirty mark for {}", path.display());
            assert!(
                studio.status.contains("pad unchanged"),
                "status: {}",
                studio.status
            );
            let _ = fs::remove_dir_all(drum_dir);
        }
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn rapid_pad_hot_swaps_keep_the_old_pad_until_the_latest_load_is_ready() {
        let ctx = eg_test_context();
        let (mut studio, track, dir) = drum_rack_studio("rapid-pad");
        let old_wav = dir.join("old-kick.wav");
        write_test_wav(&old_wav, 4_800, 48_000);
        let old_ref = SampleRef::File { path: old_wav };
        studio.native_samples.set_rate(48_000);
        studio.native_samples.slots.insert(
            old_ref.clone(),
            NativeSampleSlot::Ready(NativeSample {
                frames: vec![
                    StereoFrame {
                        left: 0.1,
                        right: 0.1
                    };
                    256
                ]
                .into(),
                peaks: vec![0.1_f32].into(),
            }),
        );
        studio.library.hot_swap = Some(HotSwapTarget::Pad {
            track,
            bank: daw_core::drum_rack::DrumBank::A,
            pad: 3,
        });
        let mut latest = None;
        for index in 0..24 {
            let path = dir.join(format!("rapid-{index}.wav"));
            write_test_wav(&path, 1_200, 48_000);
            assert!(studio.apply_hot_swap_item(&LibraryItem::Sample(path.clone())));
            latest = Some(path);
        }
        assert_eq!(
            pad_sample(&studio, track, 3),
            Some(old_ref.clone()),
            "the previous working sample stays on the pad while the latest request loads"
        );
        assert!(
            studio.native_samples.slots.len() <= 2,
            "rapid requests must not accumulate native cache entries: {}",
            studio.native_samples.slots.len()
        );
        assert!(
            !studio.soundfont_rebuild_pending,
            "no rebuild before the current request succeeds"
        );
        let latest = SampleRef::File {
            path: latest.unwrap(),
        };
        pump_pad_swap(&mut studio, &ctx, |studio| {
            pad_sample(studio, track, 3) == Some(latest.clone())
        });
        assert!(
            studio.soundfont_rebuild_pending,
            "the committed swap asks for one rebuild"
        );
        assert!(
            studio.native_samples.slots.len() <= project_native_samples(&studio.project).len(),
            "settled cache keeps only referenced samples: {} > {}",
            studio.native_samples.slots.len(),
            project_native_samples(&studio.project).len()
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn pad_load_queue_coalesces_rapid_requests_to_one_pending_job() {
        let queue = PadLoadQueue::new();
        let mut receivers = Vec::new();
        let mut cancels = Vec::new();
        for index in 0..=50 {
            let cancel = Arc::new(PadAtomicBool::new(false));
            let (sender, receiver) = std::sync::mpsc::channel();
            queue.submit(PadLoadJob {
                sample: SampleRef::File {
                    path: PathBuf::from(format!("rapid-pad-{index}.wav")),
                },
                rate: 48_000,
                cancel: Arc::clone(&cancel),
                started: Arc::new(PadAtomicBool::new(false)),
                result: sender,
            });
            receivers.push(receiver);
            cancels.push(cancel);
        }
        {
            let state = queue.state.lock().unwrap();
            assert_eq!(
                state.pending.as_ref().map(|job| job.sample.clone()),
                Some(SampleRef::File {
                    path: PathBuf::from("rapid-pad-50.wav")
                })
            );
        }
        for index in 0..50 {
            assert!(
                cancels[index].load(Ordering::Acquire),
                "superseded pad request {index} cancelled"
            );
            assert!(
                matches!(
                    receivers[index].try_recv(),
                    Err(std::sync::mpsc::TryRecvError::Disconnected)
                ),
                "superseded pad request {index} sender dropped"
            );
        }
        assert!(
            !cancels[50].load(Ordering::Acquire),
            "newest pad request stays live"
        );
        let job = queue.next_job().expect("latest request runs");
        assert_eq!(
            job.sample,
            SampleRef::File {
                path: PathBuf::from("rapid-pad-50.wav")
            }
        );
        queue.cancel_all();
        assert!(
            cancels[50].load(Ordering::Acquire),
            "cancelling pending work stops the running pad request"
        );
        queue.shutdown();
        assert!(queue.next_job().is_none());
    }

    #[test]
    fn pad_worker_teardown_does_not_wait_for_a_blocked_file_read() {
        let (entered_tx, entered_rx) = std::sync::mpsc::channel::<()>();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let (worker, stats) = PadLoadWorker::spawn_with(move |job| {
            execute_pad_load_job_with(job, |_sample, _rate| {
                let _ = entered_tx.send(());
                let _ = release_rx.recv();
                Ok(NativeSample {
                    frames: Arc::from([]),
                    peaks: Arc::from([]),
                })
            });
        })
        .unwrap();
        let (sender, receiver) = std::sync::mpsc::channel();
        let cancel = Arc::new(PadAtomicBool::new(false));
        worker.queue.submit(PadLoadJob {
            sample: SampleRef::File {
                path: PathBuf::from("stalled-pad.wav"),
            },
            rate: 48_000,
            cancel: Arc::clone(&cancel),
            started: Arc::new(PadAtomicBool::new(false)),
            result: sender,
        });
        entered_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("the injected blocked read entered");
        let started = std::time::Instant::now();
        drop(worker);
        let elapsed = started.elapsed();
        assert!(
            elapsed < Duration::from_millis(250),
            "pad worker teardown blocked: {elapsed:?}"
        );
        assert!(
            cancel.load(Ordering::Acquire),
            "running pad request cancelled on teardown"
        );
        assert_eq!(
            stats.active.load(Ordering::Acquire),
            1,
            "the detached worker is still blocked"
        );
        assert_eq!(
            stats.exited.load(Ordering::Acquire),
            0,
            "teardown must not join blocked I/O"
        );
        release_tx.send(()).unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while stats.exited.load(Ordering::Acquire) == 0 && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(
            stats.exited.load(Ordering::Acquire),
            1,
            "detached pad worker exits once the read returns"
        );
        assert_eq!(stats.cancelled.load(Ordering::Acquire), 1);
        assert!(matches!(
            receiver.try_recv(),
            Err(std::sync::mpsc::TryRecvError::Disconnected)
        ));
    }

    #[test]
    fn stale_pad_load_result_never_lands_in_a_replacement_project() {
        let ctx = eg_test_context();
        let (entered_tx, entered_rx) = std::sync::mpsc::channel::<()>();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let (worker, _stats) = PadLoadWorker::spawn_with(move |job| {
            execute_pad_load_job_with(job, |sample, rate| {
                let _ = entered_tx.send(());
                let _ = release_rx.recv();
                load_native_sample(sample, rate)
            });
        })
        .unwrap();
        let (mut studio, track, dir) = drum_rack_studio("stale-pad-generation");
        let new_sample = dir.join("stale-new.wav");
        write_test_wav(&new_sample, 2_400, 48_000);
        studio.library.pad_load.worker = Some(worker);
        studio.library.hot_swap = Some(HotSwapTarget::Pad {
            track,
            bank: daw_core::drum_rack::DrumBank::A,
            pad: 3,
        });
        assert!(studio.apply_hot_swap_item(&LibraryItem::Sample(new_sample)));
        entered_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("the stale candidate decode started");
        let replacement = studio.project.clone();
        studio.install_project_at(
            Some(dir.join("replace.rusty")),
            replacement.clone(),
            HashMap::new(),
            Vec::new(),
        );
        let rebuild_before = studio.soundfont_rebuild_pending;
        release_tx.send(()).unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        loop {
            studio.poll_factory(&ctx);
            if studio.library.pad_load.pending.is_none() {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "stale pad load did not settle"
            );
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(
            studio.project, replacement,
            "a stale decode must not edit the replacement project"
        );
        assert_eq!(
            studio.soundfont_rebuild_pending, rebuild_before,
            "no stale rebuild request"
        );
        assert!(studio.library.pad_load.pending.is_none());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn missing_pad_file_is_validated_on_the_worker_not_by_ui_metadata() {
        let ctx = eg_test_context();
        let (mut studio, track, dir) = drum_rack_studio("missing-worker");
        let missing = dir.join("missing-worker.wav");
        studio.library.hot_swap = Some(HotSwapTarget::Pad {
            track,
            bank: daw_core::drum_rack::DrumBank::A,
            pad: 3,
        });
        let before = studio.project.clone();
        let started = std::time::Instant::now();
        assert!(studio.apply_hot_swap_item(&LibraryItem::Sample(missing)));
        assert!(
            started.elapsed() < Duration::from_millis(250),
            "the request path waited on file metadata: {:?}",
            started.elapsed()
        );
        assert!(
            studio.library.pad_load.pending.is_some(),
            "a missing .wav must be submitted to the bounded worker, not rejected by a UI metadata call: {}",
            studio.status
        );
        assert_eq!(
            studio.project, before,
            "request submission must not mutate the pad"
        );
        assert_eq!(
            pad_sample(&studio, track, 3),
            Some(SampleRef::File {
                path: dir.join("old-kick.wav")
            })
        );
        pump_pad_load(&mut studio, &ctx, |studio| {
            studio.library.pad_load.pending.is_none()
        });
        studio.poll_factory(&ctx);
        assert_eq!(
            studio.project, before,
            "the failed worker decode keeps the working pad"
        );
        assert_eq!(
            pad_sample(&studio, track, 3),
            Some(SampleRef::File {
                path: dir.join("old-kick.wav")
            })
        );
        assert!(!studio.soundfont_rebuild_pending);
        assert!(!studio.dirty);
        assert!(
            studio.status.contains("pad unchanged: file missing"),
            "{}",
            studio.status
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn blocked_pad_worker_does_not_block_ui_and_failure_preserves_pad() {
        let ctx = eg_test_context();
        let (entered_tx, entered_rx) = std::sync::mpsc::channel::<()>();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let (worker, _stats) = PadLoadWorker::spawn_with(move |job| {
            execute_pad_load_job_with(job, |_sample, _rate| {
                let _ = entered_tx.send(());
                let _ = release_rx.recv();
                Err("file missing: stalled-share.wav".into())
            });
        })
        .unwrap();
        let (mut studio, track, dir) = drum_rack_studio("blocked-request");
        studio.library.pad_load.worker = Some(worker);
        studio.library.hot_swap = Some(HotSwapTarget::Pad {
            track,
            bank: daw_core::drum_rack::DrumBank::A,
            pad: 3,
        });
        let before = studio.project.clone();
        let candidate = dir.join("stalled-share.wav");
        let started = std::time::Instant::now();
        assert!(studio.apply_hot_swap_item(&LibraryItem::Sample(candidate)));
        let elapsed = started.elapsed();
        assert!(
            elapsed < Duration::from_millis(250),
            "pad request blocked UI: {elapsed:?}"
        );
        assert!(studio.library.pad_load.pending.is_some());
        entered_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("the blocked worker metadata/read entered");
        assert_eq!(studio.project, before);
        assert_eq!(
            pad_sample(&studio, track, 3),
            Some(SampleRef::File {
                path: dir.join("old-kick.wav")
            })
        );
        release_tx.send(()).unwrap();
        pump_pad_load(&mut studio, &ctx, |studio| {
            studio.library.pad_load.pending.is_none()
        });
        studio.poll_factory(&ctx);
        assert_eq!(studio.project, before);
        assert_eq!(
            pad_sample(&studio, track, 3),
            Some(SampleRef::File {
                path: dir.join("old-kick.wav")
            })
        );
        assert!(!studio.soundfont_rebuild_pending);
        assert!(!studio.dirty);
        assert!(
            studio.status.contains("pad unchanged: file missing"),
            "{}",
            studio.status
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn blocked_pad_swap_does_not_overwrite_a_later_same_bank_pad_edit() {
        let ctx = eg_test_context();
        let (mut studio, track, dir) = drum_rack_studio("blocked-same-bank");
        let slow_x = dir.join("slow-x.wav");
        write_test_wav(&slow_x, 2_400, 48_000);
        let (worker, entered_rx, release_tx) = blocked_pad_worker();
        studio.library.pad_load.worker = Some(worker);
        studio.library.hot_swap = Some(HotSwapTarget::Pad {
            track,
            bank: daw_core::drum_rack::DrumBank::B,
            pad: 2,
        });
        assert!(studio.apply_hot_swap_item(&LibraryItem::Sample(slow_x)));
        entered_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("slow X entered the worker");
        let later_y = SampleRef::File {
            path: dir.join("later-y.wav"),
        };
        studio.edit_drum_rack(track, true, |rack| {
            if let Some(slot) = rack.pad_mut(daw_core::drum_rack::DrumBank::B, 2) {
                slot.sample = Some(later_y.clone());
                slot.layers = None;
                slot.region = None;
                slot.fade_in_ms = 0;
                slot.fade_out_ms = 0;
                slot.reversed = false;
            }
        });
        studio.soundfont_rebuild_pending = false;
        let after_y = studio.project.clone();
        release_tx.send(()).unwrap();
        pump_pad_load(&mut studio, &ctx, |studio| {
            studio.library.pad_load.pending.is_none()
        });
        studio.poll_factory(&ctx);
        assert_eq!(
            studio.project, after_y,
            "stale Bank B X completion must not overwrite the later same-bank Y edit"
        );
        assert_eq!(
            pad_sample_in_bank(&studio, track, daw_core::drum_rack::DrumBank::B, 2),
            Some(later_y)
        );
        assert!(
            !studio.soundfont_rebuild_pending,
            "stale completion must not request a rebuild"
        );
        assert!(
            studio.status.contains("target changed while loading"),
            "{}",
            studio.status
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn blocked_pad_swap_does_not_discard_an_intervening_layer_edit() {
        let ctx = eg_test_context();
        let (mut studio, track, dir) = drum_rack_studio("blocked-layer");
        let slow_x = dir.join("slow-x.wav");
        write_test_wav(&slow_x, 2_400, 48_000);
        let (worker, entered_rx, release_tx) = blocked_pad_worker();
        studio.library.pad_load.worker = Some(worker);
        studio.library.hot_swap = Some(HotSwapTarget::Pad {
            track,
            bank: daw_core::drum_rack::DrumBank::A,
            pad: 3,
        });
        assert!(studio.apply_hot_swap_item(&LibraryItem::Sample(slow_x)));
        entered_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("slow X entered the worker");
        let layer_ref = SampleRef::File {
            path: dir.join("layer.wav"),
        };
        let layers = daw_core::drum_rack::DrumLayers {
            mode: Default::default(),
            slots: std::array::from_fn(|index| {
                (index == 0).then(|| daw_core::drum_rack::DrumLayer {
                    sample: layer_ref.clone(),
                    gain: 0.75,
                    tune_st: 0.0,
                    start_frame: 0,
                    min_velocity: 1,
                    max_velocity: 127,
                })
            }),
        };
        studio.edit_drum_rack(track, true, |rack| {
            if let Some(slot) = rack.pad_mut(daw_core::drum_rack::DrumBank::A, 3) {
                slot.layers = Some(Box::new(layers.clone()));
            }
        });
        studio.soundfont_rebuild_pending = false;
        let after_layers = studio.project.clone();
        release_tx.send(()).unwrap();
        pump_pad_load(&mut studio, &ctx, |studio| {
            studio.library.pad_load.pending.is_none()
        });
        studio.poll_factory(&ctx);
        assert_eq!(
            studio.project, after_layers,
            "stale completion must not discard the layered pad edit"
        );
        assert_eq!(
            pad_sample(&studio, track, 3),
            Some(SampleRef::File {
                path: dir.join("old-kick.wav")
            })
        );
        let kept_layers = studio
            .project
            .tracks
            .iter()
            .find(|candidate| candidate.id == track)
            .and_then(|track| track.instrument.as_ref())
            .and_then(|instrument| instrument.drum_rack.as_ref())
            .and_then(|rack| rack.pad(daw_core::drum_rack::DrumBank::A, 3))
            .and_then(|pad| pad.layers.as_ref());
        assert!(
            kept_layers.is_some_and(|layers| layers.slots[0]
                .as_ref()
                .is_some_and(|layer| layer.sample == layer_ref)),
            "the intervening layer edit stays in the pad"
        );
        assert!(!studio.soundfont_rebuild_pending);
        assert!(
            studio.status.contains("target changed while loading"),
            "{}",
            studio.status
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn blocked_pad_swap_survives_an_unrelated_bank_edit() {
        let ctx = eg_test_context();
        let (mut studio, track, dir) = drum_rack_studio("blocked-other-bank");
        let slow_x = dir.join("slow-x.wav");
        write_test_wav(&slow_x, 2_400, 48_000);
        let (worker, entered_rx, release_tx) = blocked_pad_worker();
        studio.library.pad_load.worker = Some(worker);
        studio.library.hot_swap = Some(HotSwapTarget::Pad {
            track,
            bank: daw_core::drum_rack::DrumBank::B,
            pad: 2,
        });
        assert!(studio.apply_hot_swap_item(&LibraryItem::Sample(slow_x.clone())));
        entered_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("slow X entered the worker");
        let bank_a_edit = SampleRef::File {
            path: dir.join("bank-a-edit.wav"),
        };
        studio.edit_drum_rack(track, true, |rack| {
            if let Some(slot) = rack.pad_mut(daw_core::drum_rack::DrumBank::A, 2) {
                slot.sample = Some(bank_a_edit.clone());
            }
        });
        studio.soundfont_rebuild_pending = false;
        let after_bank_a = studio.project.clone();
        release_tx.send(()).unwrap();
        pump_pad_load(&mut studio, &ctx, |studio| {
            studio.library.pad_load.pending.is_none()
        });
        assert_eq!(
            pad_sample_in_bank(&studio, track, daw_core::drum_rack::DrumBank::B, 2),
            Some(SampleRef::File { path: slow_x }),
            "an unrelated Bank A edit must not discard the current Bank B swap"
        );
        assert_eq!(
            pad_sample_in_bank(&studio, track, daw_core::drum_rack::DrumBank::A, 2),
            Some(bank_a_edit),
            "the unrelated Bank A edit is preserved"
        );
        assert_ne!(studio.project, after_bank_a);
        assert!(studio.soundfont_rebuild_pending);
        assert!(
            studio.status.contains("hot-swapped pad 03"),
            "{}",
            studio.status
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn cached_pad_sample_deleted_from_disk_is_not_reassigned_to_another_pad() {
        let ctx = eg_test_context();
        let (mut studio, track, dir) = drum_rack_studio("cached-deleted");
        let x_path = dir.join("cached-x.wav");
        write_test_wav(&x_path, 2_400, 48_000);
        let x_ref = SampleRef::File {
            path: x_path.clone(),
        };
        studio.library.hot_swap = Some(HotSwapTarget::Pad {
            track,
            bank: daw_core::drum_rack::DrumBank::A,
            pad: 1,
        });
        assert!(studio.apply_hot_swap_item(&LibraryItem::Sample(x_path.clone())));
        pump_pad_load(&mut studio, &ctx, |studio| {
            pad_sample(studio, track, 1) == Some(x_ref.clone())
                && studio.library.pad_load.pending.is_none()
        });
        assert!(
            studio.native_samples.ready(&x_ref).is_some(),
            "X is a real cached sample referenced by pad 1"
        );
        studio.dirty = false;
        studio.soundfont_rebuild_pending = false;
        studio.history = ProjectHistory::new(&studio.project);
        studio.library.hot_swap = Some(HotSwapTarget::Pad {
            track,
            bank: daw_core::drum_rack::DrumBank::A,
            pad: 2,
        });
        let before = studio.project.clone();
        let old_pad_two = pad_sample(&studio, track, 2);
        fs::remove_file(&x_path).unwrap();
        let started = std::time::Instant::now();
        assert!(studio.apply_hot_swap_item(&LibraryItem::Sample(x_path.clone())));
        assert!(
            started.elapsed() < Duration::from_millis(250),
            "cached validation request blocked the UI: {:?}",
            started.elapsed()
        );
        assert!(
            studio.library.pad_load.pending.is_some(),
            "a cached sample path must still be validated off the UI thread: {}",
            studio.status
        );
        assert_eq!(
            studio.project, before,
            "no stale cached path may commit before validation"
        );
        assert_eq!(pad_sample(&studio, track, 2), old_pad_two);
        assert!(!studio.dirty);
        assert!(!studio.soundfont_rebuild_pending);
        pump_pad_load(&mut studio, &ctx, |studio| {
            studio.library.pad_load.pending.is_none()
        });
        studio.poll_factory(&ctx);
        assert_eq!(
            studio.project, before,
            "deleted cached X must not be assigned to pad 2"
        );
        assert_eq!(studio.project.tracks[0], before.tracks[0]);
        assert_eq!(pad_sample(&studio, track, 2), old_pad_two);
        assert_eq!(pad_sample(&studio, track, 1), Some(x_ref));
        assert!(
            !studio.dirty,
            "failed cached validation leaves dirty unchanged"
        );
        assert!(
            !studio.soundfont_rebuild_pending,
            "failed cached validation leaves rebuild unchanged"
        );
        assert!(
            !studio.history.can_undo(),
            "failed cached validation adds no undo step"
        );
        assert!(studio.status.contains("pad unchanged"), "{}", studio.status);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn blocked_os_drop_classifier_does_not_block_ui_and_applies_after_release() {
        let ctx = eg_test_context();
        let (result_tx, result_rx) = std::sync::mpsc::channel();
        let (entered_tx, entered_rx) = std::sync::mpsc::channel::<PathBuf>();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let worker = DropClassifyWorker::spawn_with(result_tx, move |path| {
            let _ = entered_tx.send(path.to_path_buf());
            let _ = release_rx.recv();
            std::fs::metadata(path)
                .map(|metadata| metadata.is_dir())
                .unwrap_or(false)
        })
        .unwrap();
        let dir = std::env::temp_dir().join(format!(
            "rusty-460-blocked-classifier-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let wav = dir.join("blocked-classify.wav");
        write_test_wav(&wav, 4_800, 48_000);
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project = Project::new("classifier", Tempo::from_bpm(120.0).unwrap());
        studio.add_audio_track();
        let audio_track = studio.selected_track.unwrap();
        studio.library.panel = Rect::from_min_size(Pos2::new(600.0, 0.0), Vec2::new(260.0, 600.0));
        studio.library.pad_load.drop_classify.worker = Some(worker);
        studio.library.pad_load.drop_classify.receiver = Some(result_rx);
        studio.library.pad_load.drop_classify.outstanding = 0;
        let before = studio.project.clone();
        let started = std::time::Instant::now();
        let _ = ctx.run(
            egui::RawInput {
                events: vec![egui::Event::PointerMoved(Pos2::new(900.0, 300.0))],
                ..Default::default()
            },
            |ctx| studio.handle_os_drop(ctx, vec![wav.clone()]),
        );
        assert!(
            started.elapsed() < Duration::from_millis(250),
            "handle_os_drop waited on blocked classifier metadata: {:?}",
            started.elapsed()
        );
        assert_eq!(
            studio.project, before,
            "the drop must not dispatch before classification"
        );
        assert_eq!(studio.library.pad_load.drop_classify.outstanding, 1);
        assert_eq!(
            entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            wav,
            "classification runs on the bounded worker"
        );
        assert_eq!(studio.project, before);
        release_tx.send(()).unwrap();
        pump_os_drop(&mut studio, &ctx, |studio| {
            studio
                .project
                .tracks
                .iter()
                .find(|track| track.id == audio_track)
                .is_some_and(|track| track.clips.len() == 1)
        });
        let track = studio
            .project
            .tracks
            .iter()
            .find(|track| track.id == audio_track)
            .unwrap();
        assert_eq!(
            track.clips.len(),
            1,
            "released classification imports the audio drop"
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn os_midi_drop_imports_through_the_classifier() {
        let ctx = eg_test_context();
        let source = Studio::with_sample_rate(48_000);
        let (bytes, _) = source.midi_export_bytes(true).unwrap();
        let dir = std::env::temp_dir().join(format!("rusty-460-os-midi-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("dropped.mid");
        fs::write(&path, bytes).unwrap();
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project = Project::new("midi drop", Tempo::from_bpm(120.0).unwrap());
        studio.selected_track = None;
        studio.project.tracks.clear();
        studio.library.panel = Rect::from_min_size(Pos2::new(600.0, 0.0), Vec2::new(260.0, 600.0));
        let _ = ctx.run(
            egui::RawInput {
                events: vec![egui::Event::PointerMoved(Pos2::new(900.0, 300.0))],
                ..Default::default()
            },
            |ctx| studio.handle_os_drop(ctx, vec![path.clone()]),
        );
        pump_os_drop(&mut studio, &ctx, |studio| {
            !studio.project.tracks.is_empty()
        });
        assert!(studio.error.is_none(), "{:?}", studio.error);
        assert!(studio.project.tracks.iter().any(|track| {
            track.kind == TrackKind::Midi
                && track
                    .clips
                    .iter()
                    .any(|clip| matches!(clip.kind, ClipKind::Midi(_)))
        }));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn os_sampler_drop_sets_the_sampler_sample_through_the_classifier() {
        let ctx = eg_test_context();
        let dir = std::env::temp_dir().join(format!("rusty-460-os-sampler-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let wav = dir.join("sampler-drop.wav");
        write_test_wav(&wav, 2_400, 48_000);
        let mut studio = Studio::with_sample_rate(48_000);
        let track_id = studio
            .project
            .tracks
            .iter()
            .find(|track| track.kind == TrackKind::Midi)
            .unwrap()
            .id;
        studio.selected_track = Some(track_id);
        studio.load_native_device(Some(track_id), SAMPLER_BANK);
        assert_eq!(studio.native_kind(track_id), Some(NativeKind::Sampler));
        studio.detail = Detail::Channel;
        studio.sampler_ui.set_test_drop_rects(
            Rect::from_min_size(Pos2::new(10.0, 10.0), Vec2::new(80.0, 40.0)),
            None,
        );
        studio.library.panel = Rect::from_min_size(Pos2::new(600.0, 0.0), Vec2::new(260.0, 600.0));
        let _ = ctx.run(
            egui::RawInput {
                events: vec![egui::Event::PointerMoved(Pos2::new(30.0, 20.0))],
                ..Default::default()
            },
            |ctx| studio.handle_os_drop(ctx, vec![wav.clone()]),
        );
        pump_os_drop(&mut studio, &ctx, |studio| {
            studio
                .project
                .tracks
                .iter()
                .find(|track| track.id == track_id)
                .and_then(|track| track.instrument.as_ref())
                .and_then(|instrument| instrument.sampler.as_ref())
                .and_then(|sampler| sampler.sample.clone())
                == Some(SampleRef::File { path: wav.clone() })
        });
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn delayed_os_pad_drop_does_not_edit_replacement_project() {
        let ctx = eg_test_context();
        let (mut studio, track, dir) = drum_rack_studio("drop-pad-generation");
        let wav = dir.join("drop-x.wav");
        write_test_wav(&wav, 2_400, 48_000);
        studio.detail = Detail::Channel;
        studio.drum_ui.track = Some(track);
        studio.drum_ui.bank = daw_core::drum_rack::DrumBank::A;
        studio.drum_ui.set_test_pad_rect(
            3,
            Rect::from_min_size(Pos2::new(10.0, 10.0), Vec2::new(60.0, 30.0)),
        );
        studio.library.panel = Rect::from_min_size(Pos2::new(600.0, 0.0), Vec2::new(260.0, 600.0));
        let (entered_rx, release_tx) = inject_blocked_drop_classifier(&mut studio);
        let _ = ctx.run(
            egui::RawInput {
                events: vec![egui::Event::PointerMoved(Pos2::new(30.0, 20.0))],
                ..Default::default()
            },
            |ctx| studio.handle_os_drop(ctx, vec![wav.clone()]),
        );
        assert_eq!(
            entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            wav
        );
        let mut replacement = studio.project.clone();
        replacement.name = "Project B".into();
        studio.install_project_at(None, replacement.clone(), HashMap::new(), Vec::new());
        studio.dirty = false;
        studio.soundfont_rebuild_pending = false;
        release_tx.send(()).unwrap();
        pump_os_drop(&mut studio, &ctx, os_drop_idle);
        assert_eq!(
            studio.project, replacement,
            "delayed A pad drop must not edit replacement B"
        );
        assert!(studio.library.pad_load.pending.is_none());
        assert!(!studio.dirty && !studio.soundfont_rebuild_pending);
        assert!(
            studio.status.contains("project changed"),
            "{}",
            studio.status
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn delayed_os_sampler_audio_and_midi_drops_reject_replacement_project() {
        let ctx = eg_test_context();
        let dir = std::env::temp_dir().join(format!(
            "rusty-460-drop-all-generation-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let wav = dir.join("drop-x.wav");
        write_test_wav(&wav, 2_400, 48_000);
        let source = Studio::with_sample_rate(48_000);
        let (midi_bytes, _) = source.midi_export_bytes(true).unwrap();
        let midi = dir.join("drop.mid");
        fs::write(&midi, midi_bytes).unwrap();

        // Sampler target in A must not edit a compatible sampler in B.
        let mut studio = Studio::with_sample_rate(48_000);
        let track_id = studio
            .project
            .tracks
            .iter()
            .find(|track| track.kind == TrackKind::Midi)
            .unwrap()
            .id;
        studio.selected_track = Some(track_id);
        studio.load_native_device(Some(track_id), SAMPLER_BANK);
        studio.detail = Detail::Channel;
        studio.sampler_ui.set_test_drop_rects(
            Rect::from_min_size(Pos2::new(10.0, 10.0), Vec2::new(80.0, 40.0)),
            None,
        );
        studio.library.panel = Rect::from_min_size(Pos2::new(600.0, 0.0), Vec2::new(260.0, 600.0));
        let (entered_rx, release_tx) = inject_blocked_drop_classifier(&mut studio);
        let _ = ctx.run(
            egui::RawInput {
                events: vec![egui::Event::PointerMoved(Pos2::new(30.0, 20.0))],
                ..Default::default()
            },
            |ctx| studio.handle_os_drop(ctx, vec![wav.clone()]),
        );
        assert_eq!(
            entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            wav
        );
        let mut replacement = studio.project.clone();
        replacement.name = "Sampler Project B".into();
        studio.install_project_at(None, replacement.clone(), HashMap::new(), Vec::new());
        release_tx.send(()).unwrap();
        pump_os_drop(&mut studio, &ctx, os_drop_idle);
        assert_eq!(
            studio.project, replacement,
            "delayed sampler drop must not edit replacement B"
        );
        assert!(
            studio.status.contains("project changed"),
            "{}",
            studio.status
        );

        // Unbound audio import in A must not add a clip to B.
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project = Project::new("audio drop A", Tempo::from_bpm(120.0).unwrap());
        studio.selected_track = None;
        studio.project.tracks.clear();
        studio.add_audio_track();
        studio.library.panel = Rect::from_min_size(Pos2::new(600.0, 0.0), Vec2::new(260.0, 600.0));
        let (entered_rx, release_tx) = inject_blocked_drop_classifier(&mut studio);
        let _ = ctx.run(
            egui::RawInput {
                events: vec![egui::Event::PointerMoved(Pos2::new(900.0, 300.0))],
                ..Default::default()
            },
            |ctx| studio.handle_os_drop(ctx, vec![wav.clone()]),
        );
        assert_eq!(
            entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            wav
        );
        let mut replacement = studio.project.clone();
        replacement.name = "Audio Project B".into();
        studio.install_project_at(None, replacement.clone(), HashMap::new(), Vec::new());
        release_tx.send(()).unwrap();
        pump_os_drop(&mut studio, &ctx, os_drop_idle);
        assert_eq!(
            studio.project, replacement,
            "delayed audio drop must not edit replacement B"
        );
        assert!(
            studio.status.contains("project changed"),
            "{}",
            studio.status
        );

        // Unbound MIDI import in A must not add tracks to B.
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project = Project::new("midi drop A", Tempo::from_bpm(120.0).unwrap());
        studio.selected_track = None;
        studio.project.tracks.clear();
        studio.library.panel = Rect::from_min_size(Pos2::new(600.0, 0.0), Vec2::new(260.0, 600.0));
        let (entered_rx, release_tx) = inject_blocked_drop_classifier(&mut studio);
        let _ = ctx.run(
            egui::RawInput {
                events: vec![egui::Event::PointerMoved(Pos2::new(900.0, 300.0))],
                ..Default::default()
            },
            |ctx| studio.handle_os_drop(ctx, vec![midi.clone()]),
        );
        assert_eq!(
            entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            midi
        );
        let mut replacement = studio.project.clone();
        replacement.name = "MIDI Project B".into();
        studio.install_project_at(None, replacement.clone(), HashMap::new(), Vec::new());
        release_tx.send(()).unwrap();
        pump_os_drop(&mut studio, &ctx, os_drop_idle);
        assert_eq!(
            studio.project, replacement,
            "delayed MIDI drop must not edit replacement B"
        );
        assert!(
            studio.status.contains("project changed"),
            "{}",
            studio.status
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn delayed_library_folder_drop_still_updates_global_places_after_project_install() {
        let ctx = eg_test_context();
        let dir = std::env::temp_dir().join(format!(
            "rusty-460-drop-folder-generation-{}",
            std::process::id()
        ));
        let config = std::env::temp_dir().join(format!(
            "rusty-460-drop-folder-config-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_dir_all(&config);
        fs::create_dir_all(dir.join("nested")).unwrap();
        fs::create_dir_all(&config).unwrap();
        let mut studio = Studio::with_sample_rate(48_000);
        studio.settings = AppSettings::load(Some(config.clone()));
        studio.sample_roots.clear();
        studio.rescan_library();
        studio.library.panel = Rect::from_min_size(Pos2::ZERO, Vec2::new(260.0, 600.0));
        let (entered_rx, release_tx) = inject_blocked_drop_classifier(&mut studio);
        let _ = ctx.run(
            egui::RawInput {
                events: vec![egui::Event::PointerMoved(Pos2::new(100.0, 100.0))],
                ..Default::default()
            },
            |ctx| studio.handle_os_drop(ctx, vec![dir.clone()]),
        );
        assert_eq!(
            entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            dir
        );
        let mut replacement = studio.project.clone();
        replacement.name = "Folder Project B".into();
        studio.install_project_at(None, replacement.clone(), HashMap::new(), Vec::new());
        release_tx.send(()).unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            studio.poll_factory(&ctx);
            studio.pump_library_index();
            if studio.settings.library_places.contains(&dir) && os_drop_idle(&studio) {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "folder drop did not apply"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(
            studio.project, replacement,
            "global folder place never edits the project"
        );
        assert_eq!(studio.settings.library_places, vec![dir.clone()]);
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while studio.library.pending_saves > 0 {
            studio.pump_library_index();
            assert!(
                std::time::Instant::now() < deadline,
                "folder place was not saved"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        let _ = fs::remove_dir_all(dir);
        let _ = fs::remove_dir_all(config);
    }

    #[test]
    fn delayed_os_pad_drop_rejects_later_same_pad_edit_and_allows_unrelated_bank() {
        let ctx = eg_test_context();
        // Same-pad edit while classification is blocked rejects the older drop.
        let (mut studio, track, dir) = drum_rack_studio("drop-pad-later-edit");
        let wav = dir.join("drop-x.wav");
        write_test_wav(&wav, 2_400, 48_000);
        studio.detail = Detail::Channel;
        studio.drum_ui.track = Some(track);
        studio.drum_ui.bank = daw_core::drum_rack::DrumBank::A;
        studio.drum_ui.set_test_pad_rect(
            3,
            Rect::from_min_size(Pos2::new(10.0, 10.0), Vec2::new(60.0, 30.0)),
        );
        studio.library.panel = Rect::from_min_size(Pos2::new(600.0, 0.0), Vec2::new(260.0, 600.0));
        let (entered_rx, release_tx) = inject_blocked_drop_classifier(&mut studio);
        let _ = ctx.run(
            egui::RawInput {
                events: vec![egui::Event::PointerMoved(Pos2::new(30.0, 20.0))],
                ..Default::default()
            },
            |ctx| studio.handle_os_drop(ctx, vec![wav.clone()]),
        );
        assert_eq!(
            entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            wav
        );
        let later = SampleRef::File {
            path: dir.join("later-edit.wav"),
        };
        studio.edit_drum_rack(track, true, |rack| {
            if let Some(slot) = rack.pad_mut(daw_core::drum_rack::DrumBank::A, 3) {
                slot.sample = Some(later.clone());
            }
        });
        studio.soundfont_rebuild_pending = false;
        let after_edit = studio.project.clone();
        release_tx.send(()).unwrap();
        pump_os_drop(&mut studio, &ctx, os_drop_idle);
        assert_eq!(
            studio.project, after_edit,
            "older drop must not overwrite newer same-pad edit"
        );
        assert_eq!(pad_sample(&studio, track, 3), Some(later));
        assert!(!studio.soundfont_rebuild_pending);
        assert!(
            studio
                .status
                .contains("pad target changed while classifying"),
            "{}",
            studio.status
        );
        let _ = fs::remove_dir_all(dir);

        // An unrelated bank edit at the same slot must not reject the drop.
        let (mut studio, track, dir) = drum_rack_studio("drop-pad-other-bank");
        let wav = dir.join("drop-x.wav");
        write_test_wav(&wav, 2_400, 48_000);
        studio.detail = Detail::Channel;
        studio.drum_ui.track = Some(track);
        studio.drum_ui.bank = daw_core::drum_rack::DrumBank::B;
        studio.drum_ui.set_test_pad_rect(
            2,
            Rect::from_min_size(Pos2::new(10.0, 10.0), Vec2::new(60.0, 30.0)),
        );
        studio.library.panel = Rect::from_min_size(Pos2::new(600.0, 0.0), Vec2::new(260.0, 600.0));
        let (entered_rx, release_tx) = inject_blocked_drop_classifier(&mut studio);
        let _ = ctx.run(
            egui::RawInput {
                events: vec![egui::Event::PointerMoved(Pos2::new(30.0, 20.0))],
                ..Default::default()
            },
            |ctx| studio.handle_os_drop(ctx, vec![wav.clone()]),
        );
        assert_eq!(
            entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            wav
        );
        let bank_a_edit = SampleRef::File {
            path: dir.join("bank-a-edit.wav"),
        };
        studio.edit_drum_rack(track, true, |rack| {
            if let Some(slot) = rack.pad_mut(daw_core::drum_rack::DrumBank::A, 2) {
                slot.sample = Some(bank_a_edit.clone());
            }
        });
        studio.soundfont_rebuild_pending = false;
        release_tx.send(()).unwrap();
        pump_os_drop(&mut studio, &ctx, |studio| {
            pad_sample_in_bank(studio, track, daw_core::drum_rack::DrumBank::B, 2)
                == Some(SampleRef::File { path: wav.clone() })
        });
        assert_eq!(
            pad_sample_in_bank(&studio, track, daw_core::drum_rack::DrumBank::B, 2),
            Some(SampleRef::File { path: wav })
        );
        assert_eq!(
            pad_sample_in_bank(&studio, track, daw_core::drum_rack::DrumBank::A, 2),
            Some(bank_a_edit)
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn older_os_pad_drop_does_not_cancel_a_newer_pending_pad_request() {
        let ctx = eg_test_context();
        let (mut studio, track, dir) = drum_rack_studio("drop-newer-pending");
        let x = dir.join("older-drop-x.wav");
        let y = dir.join("newer-pending-y.wav");
        write_test_wav(&x, 2_400, 48_000);
        write_test_wav(&y, 2_400, 48_000);
        let (pad_worker, pad_entered_rx, pad_release_tx) = blocked_pad_worker();
        studio.library.pad_load.worker = Some(pad_worker);
        studio.detail = Detail::Channel;
        studio.drum_ui.track = Some(track);
        studio.drum_ui.bank = daw_core::drum_rack::DrumBank::A;
        studio.drum_ui.set_test_pad_rect(
            3,
            Rect::from_min_size(Pos2::new(10.0, 10.0), Vec2::new(60.0, 30.0)),
        );
        studio.library.panel = Rect::from_min_size(Pos2::new(600.0, 0.0), Vec2::new(260.0, 600.0));
        let (entered_rx, release_tx) = inject_blocked_drop_classifier(&mut studio);
        let _ = ctx.run(
            egui::RawInput {
                events: vec![egui::Event::PointerMoved(Pos2::new(30.0, 20.0))],
                ..Default::default()
            },
            |ctx| studio.handle_os_drop(ctx, vec![x.clone()]),
        );
        assert_eq!(entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(), x);
        studio.library.hot_swap = Some(HotSwapTarget::Pad {
            track,
            bank: daw_core::drum_rack::DrumBank::A,
            pad: 3,
        });
        assert!(studio.apply_hot_swap_item(&LibraryItem::Sample(y.clone())));
        pad_entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        let y_ref = SampleRef::File { path: y.clone() };
        assert_eq!(
            studio
                .library
                .pad_load
                .pending
                .as_ref()
                .map(|pending| pending.sample.clone()),
            Some(y_ref.clone())
        );
        release_tx.send(()).unwrap();
        wait_drop_classifier_idle(&mut studio, &ctx);
        assert!(
            studio.library.pad_load.pending.is_some(),
            "older drop must not cancel the newer pending pad request"
        );
        assert_eq!(
            studio
                .library
                .pad_load
                .pending
                .as_ref()
                .map(|pending| pending.sample.clone()),
            Some(y_ref.clone())
        );
        assert_eq!(
            pad_sample(&studio, track, 3),
            Some(SampleRef::File {
                path: dir.join("old-kick.wav")
            }),
            "neither request has committed while the newer decode is blocked"
        );
        assert!(
            studio.status.contains("newer pad edit is pending"),
            "{}",
            studio.status
        );
        pad_release_tx.send(()).unwrap();
        pump_pad_load(&mut studio, &ctx, |studio| {
            pad_sample(studio, track, 3) == Some(y_ref.clone())
        });
        assert_eq!(
            pad_sample(&studio, track, 3),
            Some(y_ref),
            "newer Y wins, not older X"
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn astra4_rejected_zone_keeps_pending_base_playable_in_live_graph() {
        let dir =
            std::env::temp_dir().join(format!("rusty-460-pending-base-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let _scratch = ScratchDir(dir.clone());
        let wav = dir.join("head.wav");
        write_test_wav(&wav, 12_000, 48_000);
        let sample = SampleRef::File { path: wav.clone() };
        let mut studio = midi_drop_studio("pending base");
        let mut track = Track::new(1, "Sampler", TrackKind::Midi);
        let state = SamplerState {
            sample: Some(sample.clone()),
            ..Default::default()
        };
        let root = state.root_note;
        track.instrument = Some(BuiltinInstrument::sampler(state));
        studio.project.tracks.push(track);
        studio.native_samples.set_rate(48_000);
        let (sender, receiver) = std::sync::mpsc::channel();
        studio
            .native_samples
            .slots
            .insert(sample.clone(), NativeSampleSlot::Loading(receiver));
        let render = |graph: &mut daw_engine::AudioGraph| {
            graph.note_on(Studio::track_midi_node(1).unwrap(), root, 112);
            (0..8_192)
                .map(|i| graph.render_frame(i))
                .collect::<Vec<_>>()
        };
        let mut graph = studio.compiled_graph_with_live(true).unwrap();
        assert!(
            render(&mut graph)
                .iter()
                .all(|frame| *frame == StereoFrame::ZERO)
        );
        studio.soundfont_rebuild_pending = false;
        // The loader finished after the graph was built, before the next UI poll.
        let original = load_native_sample(&sample, 48_000).unwrap();
        assert!(sender.send(Ok(original.clone())).is_ok());
        write_test_tone(&wav, 12_000, 48_000, 220.0);
        studio.sampler_ui.zone_picker_output = Some(wav.to_str().unwrap().as_bytes().to_vec());
        studio.choose_sampler_zones(1);
        assert!(sampler_zones(&studio, 1).is_empty());
        assert!(
            studio.status.contains("different name"),
            "{}",
            studio.status
        );
        studio.poll_native_samples(&eg_test_context());
        assert!(Arc::ptr_eq(
            &studio.native_samples.ready(&sample).unwrap().frames,
            &original.frames
        ));
        assert!(
            studio.soundfont_rebuild_pending,
            "rejected addition lost the ready notification"
        );
        studio.soundfont_rebuild_pending = false;
        graph = studio.compiled_graph_with_live(true).unwrap();
        let frames = render(&mut graph);
        assert_eq!(
            detected_note(&frames[1_024..], 48_000),
            Some(69),
            "live graph must play the original A4"
        );
        studio.poll_native_samples(&eg_test_context());
        assert!(
            !studio.soundfont_rebuild_pending,
            "only one notification is needed"
        );
    }

    #[test]
    fn astra4_piano_ruler_click_while_classifying_retains_clip_and_paste_line() {
        let dir = std::env::temp_dir().join(format!("rusty-460-ruler-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let _scratch = ScratchDir(dir.clone());
        let wav = dir.join("later.wav");
        write_test_wav(&wav, 2_400, 48_000);
        let ctx = eg_test_context();
        let mut frame = eframe::Frame::_new_kittest();
        let mut studio = Studio::with_sample_rate(48_000);
        studio.view = View::Arrangement;
        studio.detail = Detail::Clip;
        studio.select_arrangement_clip(1, 2, false, false);
        studio.piano_zoom = 120.0;
        studio.piano_snap = false;
        for _ in 0..3 {
            let _ = full_frame_step(&ctx, &mut studio, &mut frame, Vec::new(), Vec::new(), None);
        }
        studio.select_note(PianoNoteId { clip: 2, index: 0 }, false);
        assert!(studio.piano_copy());
        let output = full_frame_step(&ctx, &mut studio, &mut frame, Vec::new(), Vec::new(), None);
        let ruler = output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Rect(rect)
                    if rect.fill == EG_CARBON
                        && (rect.rect.height() - PIANO_RULER_H).abs() < 0.1
                        && rect.rect.width() > 500.0 =>
                {
                    Some(rect.rect)
                }
                _ => None,
            })
            .expect("visible pinned piano ruler");
        let click = |offset: f32, studio: &mut Studio, frame: &mut eframe::Frame| {
            let pos = Pos2::new(ruler.left() + PIANO_KEY_W + offset, ruler.center().y);
            for pressed in [true, false] {
                let event = egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                };
                let _ = full_frame_step(
                    &ctx,
                    studio,
                    frame,
                    vec![egui::Event::PointerMoved(pos), event],
                    Vec::new(),
                    None,
                );
            }
            let _ = full_frame_step(&ctx, studio, frame, Vec::new(), Vec::new(), None);
        };
        click(90.0, &mut studio, &mut frame);
        let first = studio.piano_insertion.unwrap();
        assert!(studio.piano_keyboard_focus);
        let selection = studio.editor_selection();
        let (entered, release) = inject_blocked_drop_classifier(&mut studio);
        let _ = full_frame_step(
            &ctx,
            &mut studio,
            &mut frame,
            Vec::new(),
            vec![wav.clone()],
            None,
        );
        assert_eq!(entered.recv_timeout(Duration::from_secs(2)).unwrap(), wav);
        click(210.0, &mut studio, &mut frame);
        let chosen = studio.piano_insertion.unwrap();
        assert_ne!(chosen, first);
        assert_eq!(studio.editor_selection(), selection);
        release.send(()).unwrap();
        pump_full_frame_idle(&ctx, &mut studio, &mut frame);
        let _ = full_frame_step(&ctx, &mut studio, &mut frame, Vec::new(), Vec::new(), None);
        assert!(
            studio
                .project
                .tracks
                .iter()
                .any(|t| clip_sources(t).contains(&wav))
        );
        assert_eq!(
            studio.selected_clip,
            Some(2),
            "drop stole the current MIDI clip"
        );
        assert_eq!(studio.piano_insertion, Some(chosen));
        assert_eq!(studio.editor_selection(), selection);
        assert!(studio.piano_paste());
        let ClipKind::Midi(notes) = &studio.piano_clip(2).unwrap().kind else {
            unreachable!()
        };
        assert!(
            notes
                .notes
                .iter()
                .any(|note| note.start.ticks() == chosen && note.pitch == 60)
        );
    }

    #[test]
    fn astra3_warm_corrupt_zone_never_validates_against_live_base() {
        warm_zone_selection("corrupt");
    }

    #[test]
    fn astra3_warm_changed_zone_must_not_replace_shared_base() {
        warm_zone_selection("shared");
    }

    #[test]
    fn astra3_warm_unreferenced_zone_uses_replacement_pitch_and_frames() {
        warm_zone_selection("unreferenced");
    }

    fn warm_zone_selection(case: &str) {
        let dir =
            std::env::temp_dir().join(format!("rusty-460-warm-{case}-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let _scratch = ScratchDir(dir.clone());
        let path = dir.join("base-A4.wav");
        write_test_wav(&path, 4_800, 48_000);
        let sample = SampleRef::File { path: path.clone() };
        let (mut studio, track) = sampler_drop_studio();
        studio.native_samples.set_rate(48_000);
        if case != "unreferenced" {
            studio.set_sampler_file(track, path.clone());
        }
        let old = studio.native_samples.frames(&sample, true).unwrap();
        assert_eq!(detected_note(&old, 48_000), Some(69));
        studio.soundfont_rebuild_pending = false;
        let before = studio.project.clone();
        if case == "corrupt" {
            fs::write(&path, b"bad WAV, valid note name").unwrap();
        } else {
            // Same path, file size and project rate. The audio now plays A3.
            write_test_tone(&path, 4_800, 48_000, 220.0);
        }
        studio.sampler_ui.zone_picker_output = Some(path.to_str().unwrap().as_bytes().to_vec());
        studio.choose_sampler_zones(track);
        let cached = &studio.native_samples.ready(&sample).unwrap().frames;
        if case == "unreferenced" {
            let zone = &studio
                .project
                .tracks
                .iter()
                .find(|t| t.id == track)
                .unwrap()
                .instrument
                .as_ref()
                .unwrap()
                .sampler
                .as_ref()
                .unwrap()
                .zones[0];
            assert_eq!(
                zone.root_note, 57,
                "a warm entry must not decide the new root"
            );
            assert_eq!(detected_note(cached, 48_000), Some(57));
        } else {
            assert!(
                sampler_zones(&studio, track).is_empty(),
                "{case}: {}",
                studio.status
            );
            assert_eq!(studio.project, before);
            assert!(Arc::ptr_eq(&old, cached), "keep the base buffer alive");
            assert!(
                !studio.soundfont_rebuild_pending,
                "already-ready conflicts need no rebuild"
            );
            if case == "shared" {
                assert!(
                    studio.status.contains("different name"),
                    "{}",
                    studio.status
                );
            }
        }
    }

    #[test]
    fn astra3_zone_batch_shares_an_unchanged_base_and_skips_a_changed_zone() {
        let dir = std::env::temp_dir().join(format!("rusty-460-live-zone-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let _scratch = ScratchDir(dir.clone());
        let base = dir.join("base.wav");
        let other = dir.join("zone.wav");
        let (mut studio, track) = sampler_drop_studio();
        studio.native_samples.set_rate(48_000);
        for path in [&base, &other] {
            write_test_wav(path, 4_800, 48_000);
        }
        studio.set_sampler_file(track, base.clone());
        let sample = SampleRef::File { path: base.clone() };
        let live = studio.native_samples.frames(&sample, true).unwrap();
        studio.add_sampler_zones(track, std::slice::from_ref(&other));
        let zone = SampleRef::File {
            path: other.clone(),
        };
        let original = studio.native_samples.frames(&zone, true).unwrap();
        write_test_tone(&other, 4_800, 48_000, 220.0);
        studio.add_sampler_zones(track, &[other, base]);
        assert_eq!(
            sampler_zones(&studio, track),
            vec![zone.clone(), sample.clone()]
        );
        assert!(Arc::ptr_eq(
            &original,
            &studio.native_samples.ready(&zone).unwrap().frames
        ));
        assert!(Arc::ptr_eq(
            &live,
            &studio.native_samples.ready(&sample).unwrap().frames
        ));
        assert!(studio.status.contains("different name"));
    }

    #[test]
    fn astra3_delayed_drop_preserves_new_group_with_same_primary() {
        let dir = std::env::temp_dir().join(format!("rusty-460-group-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let _scratch = ScratchDir(dir.clone());
        let wav = dir.join("take.wav");
        write_test_wav(&wav, 2_400, 48_000);
        let ctx = eg_test_context();
        let (mut studio, target) = audio_drop_studio(View::Arrangement, true);
        let track = target.unwrap();
        studio.import_audio_cell(track, None, wav.clone());
        let a = studio.selected_clip.unwrap();
        studio.import_audio_cell(track, None, wav.clone());
        let b = studio.selected_clip.unwrap();
        studio.select_arrangement_clip(track, b, false, false);
        let (entered, release) = inject_blocked_drop_classifier(&mut studio);
        studio.handle_os_drop_at(&ctx, vec![wav.clone()], None);
        assert_eq!(entered.recv_timeout(Duration::from_secs(2)).unwrap(), wav);
        studio.select_arrangement_clip(track, a, false, false);
        studio.select_arrangement_clip(track, b, true, false);
        assert_eq!(studio.arrangement_selection, vec![a, b]);
        release.send(()).unwrap();
        wait_drop_classifier_idle(&mut studio, &ctx);
        assert_eq!(track_clip_sources(&studio, track).len(), 3);
        assert_eq!(
            studio.selected_clip,
            Some(b),
            "new clip must not steal primary focus"
        );
        assert_eq!(
            studio
                .selected_arrangement_clips()
                .map(|(_, c)| c.id)
                .collect::<Vec<_>>(),
            vec![a, b]
        );
    }

    #[test]
    fn astra3_delayed_drop_preserves_new_track_group_with_same_primary() {
        let dir = std::env::temp_dir().join(format!("rusty-460-tracks-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let _scratch = ScratchDir(dir.clone());
        let wav = dir.join("take.wav");
        write_test_wav(&wav, 2_400, 48_000);
        let ctx = eg_test_context();
        let (mut studio, first) = audio_drop_studio(View::Arrangement, true);
        let a = first.unwrap();
        studio.add_audio_track();
        let b = studio.selected_track.unwrap();
        studio.click_track_header(b, false);
        let before = studio.selected_clip;
        let (entered, release) = inject_blocked_drop_classifier(&mut studio);
        studio.handle_os_drop_at(&ctx, vec![wav.clone()], None);
        assert_eq!(entered.recv_timeout(Duration::from_secs(2)).unwrap(), wav);
        studio.click_track_header(a, false);
        studio.click_track_header(b, true);
        release.send(()).unwrap();
        wait_drop_classifier_idle(&mut studio, &ctx);
        assert_eq!(track_clip_sources(&studio, b), vec![wav]);
        assert_eq!(studio.selected_tracks, vec![a, b]);
        assert_eq!(studio.selected_clip, before);
    }

    #[test]
    fn astra3_two_queued_imports_match_sequential_focus_without_navigation() {
        for view in [View::Arrangement, View::Session] {
            for new_track in [false, true] {
                queued_import_focus(view, new_track, false);
            }
        }
    }

    #[test]
    fn astra5_queued_imports_match_sequential_after_arrangement_cleanup() {
        queued_midi_then_wav_from(InitialDropSelection::Arrangement);
    }

    #[test]
    fn astra5_queued_imports_match_sequential_after_master_cleanup() {
        queued_midi_then_wav_from(InitialDropSelection::Master);
    }

    #[test]
    fn astra5_focusing_same_clip_during_drop_keeps_delete_on_that_clip() {
        change_edit_focus_during_drop(EditFocus::Clips);
    }

    #[test]
    fn astra5_focusing_same_header_during_drop_keeps_channel_shortcuts() {
        change_edit_focus_during_drop(EditFocus::Channel);
    }

    fn change_edit_focus_during_drop(destination: EditFocus) {
        let dir = std::env::temp_dir().join(format!(
            "rusty-460-owner-{destination:?}-{}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        let _scratch = ScratchDir(dir.clone());
        let original = dir.join("original.wav");
        let later = dir.join("later.wav");
        for file in [&original, &later] {
            write_test_wav(file, 2_400, 48_000);
        }
        let ctx = eg_test_context();
        let mut frame = eframe::Frame::_new_kittest();
        let (mut studio, target) = audio_drop_studio(View::Arrangement, true);
        let track = target.unwrap();
        studio.import_audio_cell(track, None, original.clone());
        let clip = studio.selected_clip.unwrap();
        studio.select_arrangement_clip(track, clip, false, false);
        studio.click_track_header(track, false);
        if destination == EditFocus::Channel {
            studio.select_arrangement_clip(track, clip, false, false);
        }
        let _ = full_frame_step(&ctx, &mut studio, &mut frame, Vec::new(), Vec::new(), None);
        let selection = studio.editor_selection();
        let tracks = studio.selected_tracks.clone();
        let (entered, release) = inject_blocked_drop_classifier(&mut studio);
        let _ = full_frame_step(
            &ctx,
            &mut studio,
            &mut frame,
            Vec::new(),
            vec![later.clone()],
            None,
        );
        assert_eq!(entered.recv_timeout(Duration::from_secs(2)).unwrap(), later);
        assert_ne!(studio.edit_focus, destination);
        if destination == EditFocus::Clips {
            studio.select_arrangement_clip(track, clip, false, false);
        } else {
            studio.click_track_header(track, false);
        }
        assert_eq!(studio.edit_focus, destination);
        assert_eq!(studio.editor_selection(), selection);
        assert_eq!(studio.selected_tracks, tracks);
        let _ = full_frame_step(&ctx, &mut studio, &mut frame, Vec::new(), Vec::new(), None);
        release.send(()).unwrap();
        pump_full_frame_idle(&ctx, &mut studio, &mut frame);
        assert_eq!(
            track_clip_sources(&studio, track),
            vec![original.clone(), later.clone()]
        );
        assert_eq!(studio.edit_focus, destination);
        let delete = egui::Event::Key {
            key: egui::Key::Delete,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        let _ = full_frame_step(
            &ctx,
            &mut studio,
            &mut frame,
            vec![delete],
            Vec::new(),
            None,
        );
        if destination == EditFocus::Clips {
            assert_eq!(
                track_clip_sources(&studio, track),
                vec![later],
                "Delete must keep the new import"
            );
        } else {
            assert_eq!(track_clip_sources(&studio, track), vec![original, later]);
            assert_eq!(
                studio.selected_clip,
                Some(clip),
                "header navigation keeps the previous clip"
            );
        }
    }

    #[derive(Clone, Copy, Debug)]
    enum InitialDropSelection {
        Empty,
        Note,
        Arrangement,
        Master,
        Hover,
        Header,
        Move,
        Click,
        NewLane,
        Wide,
        Scrolled,
        MasterScroll,
        MasterScrollTab,
        MasterHidden,
        NewLaneRepeat,
        NewLaneKey,
        NewLaneEnter,
        NewLaneMove,
        NewLaneClick,
        NewLaneTab,
    }

    #[test]
    fn astra8_stationary_pointer_does_not_hide_unrelated_track_changes() {
        for case in ["outside", "overlay", "other row", "folded"] {
            let ctx = eg_test_context();
            let mut frame = eframe::Frame::_new_kittest();
            let mut studio = midi_drop_studio("track change");
            studio
                .project
                .tracks
                .push(Track::new(1, "Group", TrackKind::Group));
            let mut child = Track::new(2, "Child", TrackKind::Midi);
            child.group_id = Some(1);
            studio.project.tracks.push(child);
            studio
                .project
                .tracks
                .push(Track::new(3, "Other", TrackKind::Midi));
            studio.selected_track = Some(1);
            let _ = full_frame_step(&ctx, &mut studio, &mut frame, Vec::new(), Vec::new(), None);
            let id = if case == "other row" { 3_u64 } else { 2_u64 };
            let lane = ctx
                .read_response(egui::Id::new(("arrangement_track_lane", id)))
                .unwrap()
                .rect;
            let pos = Pos2::new(if case == "outside" { 2.0 } else { 700.0 }, lane.center().y);
            if case == "folded" {
                studio.folded_arrangement_groups.insert(1);
            }
            if case == "overlay" {
                drag_history_window_over(&ctx, &mut studio, &mut frame, pos);
            }
            let events = vec![egui::Event::PointerMoved(pos)];
            let _ = full_frame_step(&ctx, &mut studio, &mut frame, events, Vec::new(), None);
            let _ = full_frame_step(&ctx, &mut studio, &mut frame, Vec::new(), Vec::new(), None);
            let (entered, release) = inject_blocked_drop_classifier(&mut studio);
            let path = PathBuf::from("hold.invalid");
            let _ = full_frame_step(
                &ctx,
                &mut studio,
                &mut frame,
                Vec::new(),
                vec![path.clone()],
                None,
            );
            assert_eq!(entered.recv_timeout(Duration::from_secs(2)).unwrap(), path);
            assert_ne!(studio.selected_track, Some(2), "{case}");
            let pad = studio.library.pad_load.selection_nav;
            let editor = studio.library.pad_load.editor_nav;
            // An independent track-only change between paints cannot have
            // come from the stationary pointer in any of these positions.
            studio.selected_track = Some(2);
            let _ = full_frame_step(&ctx, &mut studio, &mut frame, Vec::new(), Vec::new(), None);
            assert!(studio.library.pad_load.selection_nav > pad, "{case}");
            assert!(studio.library.pad_load.editor_nav > editor, "{case}");
            release.send(()).unwrap();
            pump_full_frame_idle(&ctx, &mut studio, &mut frame);
        }
    }

    #[test]
    fn astra9_parked_over_fully_clipped_tracks_keeps_delete_on_wav() {
        queued_midi_then_wav_from(InitialDropSelection::MasterScroll);
    }

    #[test]
    fn astra9_parked_over_fully_clipped_tracks_and_automation_keeps_delete_on_wav() {
        queued_midi_then_wav_from(InitialDropSelection::MasterHidden);
    }

    #[test]
    fn astra9_tab_after_fully_clipped_hover_keeps_session_selection() {
        queued_midi_then_wav_from(InitialDropSelection::MasterScrollTab);
    }

    #[test]
    fn astra8_stationary_pointer_over_space_past_lane_keeps_delete_on_wav() {
        queued_midi_then_wav_from(InitialDropSelection::Wide);
    }

    #[test]
    fn astra8_stationary_pointer_over_row_under_pinned_ruler_keeps_delete_on_wav() {
        queued_midi_then_wav_from(InitialDropSelection::Scrolled);
    }

    #[test]
    fn astra7_parked_pointer_over_a_new_midi_lane_keeps_delete_on_the_wav() {
        queued_midi_then_wav_from(InitialDropSelection::NewLane);
    }

    #[test]
    fn astra7_repeated_same_position_is_still_a_parked_pointer() {
        queued_midi_then_wav_from(InitialDropSelection::NewLaneRepeat);
    }

    #[test]
    fn astra7_unrelated_key_does_not_turn_stationary_hover_into_navigation() {
        queued_midi_then_wav_from(InitialDropSelection::NewLaneKey);
    }

    #[test]
    fn astra7_entering_the_editor_over_a_new_lane_preserves_navigation() {
        queued_midi_then_wav_from(InitialDropSelection::NewLaneEnter);
    }

    #[test]
    fn astra7_moving_back_to_first_imported_lane_preserves_navigation() {
        queued_midi_then_wav_from(InitialDropSelection::NewLaneMove);
    }

    #[test]
    fn astra7_clicking_the_new_second_lane_clip_preserves_navigation() {
        queued_midi_then_wav_from(InitialDropSelection::NewLaneClick);
    }

    #[test]
    fn astra7_tab_after_new_lane_hover_keeps_session_selection() {
        queued_midi_then_wav_from(InitialDropSelection::NewLaneTab);
    }

    #[test]
    fn astra6_stationary_hover_keeps_the_same_delete_target_as_sequential_drops() {
        queued_midi_then_wav_from(InitialDropSelection::Hover);
        queued_midi_then_wav_from(InitialDropSelection::Header);
    }

    #[test]
    fn astra6_moving_to_a_different_lane_during_queued_drops_keeps_navigation() {
        queued_midi_then_wav_from(InitialDropSelection::Move);
    }

    #[test]
    fn astra6_clicking_the_original_clip_during_queued_drops_keeps_navigation() {
        queued_midi_then_wav_from(InitialDropSelection::Click);
    }

    #[test]
    fn astra3_queued_midi_then_wav_matches_sequential_editor_in_real_frames() {
        queued_midi_then_wav_from(InitialDropSelection::Empty);
        queued_midi_then_wav_from(InitialDropSelection::Note);
    }

    fn queued_midi_then_wav_from(initial: InitialDropSelection) {
        let dir = std::env::temp_dir().join(format!(
            "rusty-460-fifo-frame-{initial:?}-{}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        let _scratch = ScratchDir(dir.clone());
        let wav = dir.join("later.wav");
        write_test_wav(&wav, 2_400, 48_000);
        let midi = dir.join("first.mid");
        let master_hidden = matches!(initial, InitialDropSelection::MasterHidden);
        let master_scroll = master_hidden
            || matches!(
                initial,
                InitialDropSelection::MasterScroll | InitialDropSelection::MasterScrollTab
            );
        let mut source = Studio::with_sample_rate(48_000);
        if master_scroll {
            source
                .project
                .tracks
                .retain(|track| track.kind == TrackKind::Midi && !track.clips.is_empty());
            source.project.tracks.truncate(2);
        }
        let (bytes, _) = source.midi_export_bytes(true).unwrap();
        fs::write(&midi, bytes).unwrap();
        let run = |blocked: bool, reselect: bool| {
            let ctx = eg_test_context();
            let mut frame = eframe::Frame::_new_kittest();
            let mut studio = midi_drop_studio("fifo");
            if master_scroll {
                let height = if master_hidden { 600_f32 } else { 790_f32 };
                ctx.data_mut(|d| d.insert_temp(egui::Id::new("test_frame_height"), height));
                studio.project.master.automation =
                    vec![AutomationLane::new(AutomationTarget::MasterVolume); 8];
            }
            if matches!(initial, InitialDropSelection::Wide) {
                studio.zoom = 8.0;
                ctx.data_mut(|d| d.insert_temp(egui::Id::new("test_frame_width"), 2200_f32));
            }
            let _ = full_frame_step(&ctx, &mut studio, &mut frame, Vec::new(), Vec::new(), None);
            let new_lane = matches!(
                initial,
                InitialDropSelection::NewLane
                    | InitialDropSelection::Wide
                    | InitialDropSelection::NewLaneRepeat
                    | InitialDropSelection::NewLaneKey
                    | InitialDropSelection::NewLaneEnter
                    | InitialDropSelection::NewLaneMove
                    | InitialDropSelection::NewLaneClick
                    | InitialDropSelection::NewLaneTab
            );
            let hover = master_scroll
                || new_lane
                || matches!(
                    initial,
                    InitialDropSelection::Hover
                        | InitialDropSelection::Header
                        | InitialDropSelection::Scrolled
                        | InitialDropSelection::Move
                        | InitialDropSelection::Click
                );
            let lane_point = |track: u64| {
                let lane = ctx
                    .read_response(egui::Id::new(("arrangement_track_lane", track)))
                    .unwrap()
                    .rect;
                Pos2::new(700.0, lane.center().y)
            };
            let mut parked = None;
            if new_lane && !matches!(initial, InitialDropSelection::NewLaneEnter) {
                // A separate render locates a lane which does not exist in the
                // tested editor when the desktop delivers the two drops.
                let probe_ctx = eg_test_context();
                let mut probe_frame = eframe::Frame::_new_kittest();
                let mut probe = midi_drop_studio("probe");
                if matches!(initial, InitialDropSelection::Wide) {
                    probe.zoom = studio.zoom;
                    probe_ctx
                        .data_mut(|d| d.insert_temp(egui::Id::new("test_frame_width"), 2200_f32));
                }
                probe.import_midi_file(&midi, None);
                let _ = full_frame_step(
                    &probe_ctx,
                    &mut probe,
                    &mut probe_frame,
                    Vec::new(),
                    Vec::new(),
                    None,
                );
                let lane = probe_ctx
                    .read_response(egui::Id::new((
                        "arrangement_track_lane",
                        probe.project.tracks[1].id,
                    )))
                    .unwrap()
                    .rect;
                let x = if matches!(initial, InitialDropSelection::Wide) {
                    lane.right() + 20.0
                } else {
                    700.0
                };
                let pos = Pos2::new(x, lane.center().y);
                assert!(probe_ctx.content_rect().contains(pos));
                parked = Some(pos);
                let events = vec![egui::Event::PointerMoved(pos)];
                let _ = full_frame_step(&ctx, &mut studio, &mut frame, events, Vec::new(), None);
                let _ =
                    full_frame_step(&ctx, &mut studio, &mut frame, Vec::new(), Vec::new(), None);
                assert!(studio.project.tracks.is_empty());
                assert_eq!(studio.selected_track, None);
            } else if hover && !new_lane {
                studio.import_midi_file(&midi, None);
                let track = studio.selected_track.unwrap();
                let scrolled = master_scroll || matches!(initial, InitialDropSelection::Scrolled);
                if scrolled && !master_scroll {
                    for id in 100..120 {
                        studio
                            .project
                            .tracks
                            .push(Track::new(id, "Empty", TrackKind::Midi));
                    }
                }
                let _ =
                    full_frame_step(&ctx, &mut studio, &mut frame, Vec::new(), Vec::new(), None);
                let pos = if scrolled {
                    let mouse = if master_hidden {
                        let ruler = ctx
                            .read_response(egui::Id::new("arrangement_seek_ruler"))
                            .unwrap()
                            .rect;
                        Pos2::new(850.0, ruler.center().y)
                    } else {
                        Pos2::new(850.0, 300.0)
                    };
                    for _ in 0..3 {
                        let _ = full_frame_step(
                            &ctx,
                            &mut studio,
                            &mut frame,
                            vec![egui::Event::PointerMoved(mouse)],
                            Vec::new(),
                            None,
                        );
                    }
                    let distance = if master_scroll {
                        studio
                            .project
                            .tracks
                            .iter()
                            .map(arrangement_row_total_height)
                            .sum::<f32>()
                            + 206.0
                    } else {
                        205.0
                    };
                    let events = vec![
                        egui::Event::PointerMoved(mouse),
                        egui::Event::MouseWheel {
                            unit: egui::MouseWheelUnit::Point,
                            delta: Vec2::new(0.0, -distance),
                            modifiers: egui::Modifiers::NONE,
                        },
                    ];
                    let _ =
                        full_frame_step(&ctx, &mut studio, &mut frame, events, Vec::new(), None);
                    for _ in 0..40 {
                        let _ = full_frame_step(
                            &ctx,
                            &mut studio,
                            &mut frame,
                            Vec::new(),
                            Vec::new(),
                            None,
                        );
                    }
                    let ruler = ctx
                        .read_response(egui::Id::new("arrangement_seek_ruler"))
                        .unwrap()
                        .rect;
                    Pos2::new(700.0, ruler.center().y)
                } else if matches!(initial, InitialDropSelection::Header) {
                    ctx.read_response(egui::Id::new(("arrangement_track_head", track)))
                        .unwrap()
                        .rect
                        .center()
                } else {
                    lane_point(track)
                };
                let events = vec![egui::Event::PointerMoved(pos)];
                let _ = full_frame_step(&ctx, &mut studio, &mut frame, events, Vec::new(), None);
                let _ =
                    full_frame_step(&ctx, &mut studio, &mut frame, Vec::new(), Vec::new(), None);
                if master_scroll {
                    assert!(studio.project.tracks.iter().all(|track| {
                        ctx.read_response(egui::Id::new(("arrangement_track_lane", track.id)))
                            .is_none()
                    }));
                } else if scrolled {
                    let hidden = studio.selected_track.unwrap();
                    assert_eq!(hidden, studio.project.tracks[1].id);
                    assert!(
                        ctx.read_response(egui::Id::new(("arrangement_track_lane", hidden)))
                            .is_none()
                    );
                } else {
                    assert_eq!(studio.selected_track, Some(track));
                }
            } else if matches!(initial, InitialDropSelection::Arrangement) {
                studio.import_midi_file(&midi, None);
                let (track, clip) = studio.selected_clip_pair().unwrap();
                studio.select_arrangement_clip(track.id, clip.id, false, false);
                assert_eq!(
                    studio.arrangement_selection.last().copied(),
                    studio.selected_clip
                );
            } else if matches!(initial, InitialDropSelection::Master) {
                studio.select_master();
                assert!(studio.master_selected());
            } else if matches!(initial, InitialDropSelection::Note) {
                studio.import_midi_file(&midi, None);
                let roll = studio.piano_roll(studio.selected_clip_pair().unwrap().1);
                studio.sync_piano_selection(&roll);
                let note = *roll.notes.keys().next().unwrap();
                studio.piano_selected = Some(note);
                studio.piano_selection.insert(note);
                // The first import clearing an old paste line is not a user click.
                studio.piano_insertion = Some(PPQ);
            }
            let old = (studio.selected_track, studio.selected_clip);
            let (entered, release) = inject_blocked_drop_classifier(&mut studio);
            let _ = full_frame_step(
                &ctx,
                &mut studio,
                &mut frame,
                Vec::new(),
                vec![midi.clone()],
                None,
            );
            assert_eq!(entered.recv_timeout(Duration::from_secs(2)).unwrap(), midi);
            if blocked {
                let _ = full_frame_step(
                    &ctx,
                    &mut studio,
                    &mut frame,
                    Vec::new(),
                    vec![wav.clone()],
                    None,
                );
            }
            let navigation = |studio: &Studio| {
                (
                    studio.library.pad_load.selection_nav,
                    studio.library.pad_load.editor_nav,
                )
            };
            let admitted = navigation(&studio);
            release.send(()).unwrap();
            let deadline = Instant::now() + Duration::from_secs(5);
            while studio.library.pad_load.drop_classify.outstanding > usize::from(blocked) {
                let events = if matches!(initial, InitialDropSelection::NewLaneRepeat) {
                    vec![egui::Event::PointerMoved(parked.unwrap())]
                } else if matches!(initial, InitialDropSelection::NewLaneKey) {
                    vec![egui::Event::Key {
                        key: egui::Key::Q,
                        physical_key: None,
                        pressed: true,
                        repeat: false,
                        modifiers: egui::Modifiers::NONE,
                    }]
                } else {
                    Vec::new()
                };
                let _ = full_frame_step(&ctx, &mut studio, &mut frame, events, Vec::new(), None);
                assert!(Instant::now() < deadline);
            }
            assert!(
                studio
                    .project
                    .tracks
                    .iter()
                    .any(|t| t.kind == TrackKind::Midi)
            );
            let _ = full_frame_step(&ctx, &mut studio, &mut frame, Vec::new(), Vec::new(), None);
            if !blocked {
                let _ = full_frame_step(
                    &ctx,
                    &mut studio,
                    &mut frame,
                    Vec::new(),
                    vec![wav.clone()],
                    None,
                );
            }
            assert_eq!(entered.recv_timeout(Duration::from_secs(2)).unwrap(), wav);
            assert!(studio.arrangement_selection.is_empty());
            assert!(!studio.master_selected());
            let painted_nav = navigation(&studio);
            let first = studio.selected_clip_pair().unwrap().1.id;
            if new_lane {
                assert_eq!(first, studio.project.tracks[0].clips[0].id);
                let active = if parked.is_some() { 1 } else { 0 };
                assert_eq!(
                    studio.selected_track,
                    Some(studio.project.tracks[active].id)
                );
            } else if master_scroll {
                assert_ne!(Some(first), old.1);
                assert_eq!(studio.project.tracks.len(), 4);
                let lane = |index: usize| {
                    ctx.read_response(egui::Id::new((
                        "automation-lane",
                        MASTER_CHANNEL_KEY,
                        index,
                    )))
                };
                if master_hidden {
                    assert!(
                        (0..8).all(|index| lane(index).is_none()),
                        "all master lanes must also be clipped"
                    );
                } else {
                    let ruler = ctx
                        .read_response(egui::Id::new("arrangement_seek_ruler"))
                        .unwrap();
                    let last_bottom = lane(0).unwrap().rect.top() - TRACK_ROW_H;
                    let clip_top = ruler.rect.bottom() + MARKER_STRIP_H;
                    assert!(
                        (clip_top - last_bottom - 10.0).abs() < 1.0,
                        "last {last_bottom}, clip {clip_top}"
                    );
                }
                assert_eq!(
                    studio.selected_track,
                    Some(studio.project.tracks.last().unwrap().id),
                    "the last new MIDI track must lie beneath the pinned ruler"
                );
                assert!(studio.project.tracks.iter().all(|track| {
                    ctx.read_response(egui::Id::new(("arrangement_track_lane", track.id)))
                        .is_none()
                }));
            } else if hover {
                assert_ne!(Some(first), old.1);
                assert_eq!(
                    studio.selected_track, old.0,
                    "stationary pointer reselects the old lane"
                );
            }
            if reselect {
                match initial {
                    InitialDropSelection::Arrangement => {
                        studio.select_arrangement_clip(
                            old.0.unwrap(),
                            old.1.unwrap(),
                            false,
                            false,
                        );
                    }
                    InitialDropSelection::Master => studio.select_master(),
                    InitialDropSelection::NewLaneTab | InitialDropSelection::MasterScrollTab => {
                        let tab = egui::Event::Key {
                            key: egui::Key::Tab,
                            physical_key: None,
                            pressed: true,
                            repeat: false,
                            modifiers: egui::Modifiers::NONE,
                        };
                        let _ = full_frame_step(
                            &ctx,
                            &mut studio,
                            &mut frame,
                            vec![tab],
                            Vec::new(),
                            None,
                        );
                        assert!(studio.view == View::Session);
                    }
                    InitialDropSelection::Move
                    | InitialDropSelection::NewLaneMove
                    | InitialDropSelection::NewLaneEnter => {
                        let target = if matches!(initial, InitialDropSelection::NewLaneMove) {
                            0
                        } else {
                            1
                        };
                        let new_track = studio.project.tracks[target].id;
                        assert_ne!(Some(new_track), studio.selected_track);
                        let events = vec![egui::Event::PointerMoved(lane_point(new_track))];
                        let _ = full_frame_step(
                            &ctx,
                            &mut studio,
                            &mut frame,
                            events,
                            Vec::new(),
                            None,
                        );
                        assert_eq!(studio.selected_track, Some(new_track));
                    }
                    InitialDropSelection::Click | InitialDropSelection::NewLaneClick => {
                        let id = if new_lane {
                            studio.project.tracks[1].clips[0].id
                        } else {
                            old.1.unwrap()
                        };
                        let clip = ctx
                            .read_response(egui::Id::new(("slate-clip", id)))
                            .unwrap()
                            .rect;
                        let pos =
                            Pos2::new(clip.center().x.min(clip.left() + 40.0), clip.center().y);
                        for pressed in [true, false] {
                            let events = vec![
                                egui::Event::PointerMoved(pos),
                                egui::Event::PointerButton {
                                    pos,
                                    button: egui::PointerButton::Primary,
                                    pressed,
                                    modifiers: egui::Modifiers::NONE,
                                },
                            ];
                            let _ = full_frame_step(
                                &ctx,
                                &mut studio,
                                &mut frame,
                                events,
                                Vec::new(),
                                None,
                            );
                        }
                        assert_eq!(studio.selected_clip, Some(id));
                    }
                    _ => unreachable!(),
                }
                let _ =
                    full_frame_step(&ctx, &mut studio, &mut frame, Vec::new(), Vec::new(), None);
            }
            let before = (
                studio.selected_track,
                studio.selected_clip,
                studio.master_focus,
            );
            if blocked && reselect && hover {
                let (pad, editor) = navigation(&studio);
                assert!(
                    editor > admitted.1,
                    "deliberate navigation must advance editor generation"
                );
                if matches!(
                    initial,
                    InitialDropSelection::Move
                        | InitialDropSelection::NewLaneMove
                        | InitialDropSelection::NewLaneEnter
                ) {
                    assert!(
                        pad > admitted.0,
                        "deliberate track navigation must advance pad generation"
                    );
                }
            }
            release.send(()).unwrap();
            pump_full_frame_idle(&ctx, &mut studio, &mut frame);
            assert!(
                studio
                    .project
                    .tracks
                    .iter()
                    .any(|t| clip_sources(t).contains(&wav))
            );
            let selected = (studio.selected_track, studio.selected_clip, studio.detail);
            if matches!(
                initial,
                InitialDropSelection::NewLaneTab | InitialDropSelection::MasterScrollTab
            ) {
                assert!(studio.view == View::Session);
                assert_eq!(selected, (before.0, before.1, Detail::Mixer));
            } else if hover {
                let wav_id = studio
                    .project
                    .tracks
                    .iter()
                    .flat_map(|t| &t.clips)
                    .find(|c| matches!(&c.kind, ClipKind::Audio(a) if a.source == wav))
                    .unwrap()
                    .id;
                assert_eq!(selected.0, before.0, "hovered lane must remain selected");
                let expected = if reselect { before.1.unwrap() } else { wav_id };
                let delete = egui::Event::Key {
                    key: egui::Key::Delete,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                };
                let other = if new_lane {
                    studio.project.tracks[1].clips[0].id
                } else {
                    old.1.unwrap()
                };
                let _ = full_frame_step(
                    &ctx,
                    &mut studio,
                    &mut frame,
                    vec![delete],
                    Vec::new(),
                    None,
                );
                for id in [other, first, wav_id] {
                    let remains = studio
                        .project
                        .tracks
                        .iter()
                        .flat_map(|t| &t.clips)
                        .any(|c| c.id == id);
                    assert_eq!(
                        remains,
                        id != expected,
                        "Delete on {selected:?}, expected clip {expected}, checked clip {id}, queued={blocked}, {initial:?}"
                    );
                }
                assert_eq!(selected.1, Some(expected));
            } else if reselect {
                assert_eq!(
                    (
                        studio.selected_track,
                        studio.selected_clip,
                        studio.master_focus
                    ),
                    before
                );
            } else {
                let (_, clip) = studio.selected_clip_pair().expect("second import selected");
                assert!(matches!(&clip.kind, ClipKind::Audio(audio) if audio.source == wav));
            }
            if hover && blocked {
                assert_eq!(
                    painted_nav, admitted,
                    "stationary hover changed a navigation counter"
                );
            }
            selected
        };
        let reselect = matches!(
            initial,
            InitialDropSelection::Move
                | InitialDropSelection::Click
                | InitialDropSelection::NewLaneMove
                | InitialDropSelection::NewLaneClick
                | InitialDropSelection::NewLaneTab
                | InitialDropSelection::NewLaneEnter
                | InitialDropSelection::MasterScrollTab
        );
        assert_eq!(run(false, reselect), run(true, reselect));
        if matches!(
            initial,
            InitialDropSelection::Arrangement | InitialDropSelection::Master
        ) {
            // Moving back after the first delivery is genuine navigation.
            run(true, true);
        }
    }

    #[test]
    fn astra3_navigation_between_queued_results_still_wins() {
        queued_import_focus(View::Arrangement, true, true);
    }

    fn queued_import_focus(view: View, new_track: bool, navigate: bool) {
        let dir =
            std::env::temp_dir().join(format!("rusty-460-fifo-{navigate}-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let _scratch = ScratchDir(dir.clone());
        let a = dir.join("first.wav");
        let b = dir.join("second.wav");
        for file in [&a, &b] {
            write_test_wav(file, 2_400, 48_000);
        }
        let ctx = eg_test_context();
        let (mut studio, target) = audio_drop_studio(view, !new_track);
        let (entered, release) = inject_blocked_drop_classifier(&mut studio);
        studio.handle_os_drop_at(&ctx, vec![a.clone()], None);
        studio.handle_os_drop_at(&ctx, vec![b.clone()], None);
        assert_eq!(entered.recv_timeout(Duration::from_secs(2)).unwrap(), a);
        release.send(()).unwrap();
        assert_eq!(entered.recv_timeout(Duration::from_secs(2)).unwrap(), b);
        wait_drop_classifier_outstanding(&mut studio, &ctx, 1);
        let first = studio.selected_clip.unwrap();
        if navigate {
            studio.selected_track = target;
            studio.selected_clip = None;
            studio.detail = Detail::Mixer;
        }
        release.send(()).unwrap();
        wait_drop_classifier_idle(&mut studio, &ctx);
        let (track, clip) = studio
            .project
            .tracks
            .iter()
            .find_map(|track| {
                track
                    .all_clips()
                    .find(|clip| matches!(&clip.kind, ClipKind::Audio(audio) if audio.source == b))
                    .map(|clip| (track.id, clip.id))
            })
            .expect("second import arrived");
        assert_ne!(first, clip);
        if navigate {
            assert_eq!(
                (studio.selected_track, studio.selected_clip, studio.detail),
                (target, None, Detail::Mixer)
            );
        } else {
            assert_eq!(
                (studio.selected_track, studio.selected_clip),
                (Some(track), Some(clip)),
                "only user navigation may prevent selecting the second import"
            );
        }
    }

    #[test]
    fn astra2_delayed_existing_audio_preserves_newer_editor_selection() {
        delayed_drop_preserves_focus("existing");
    }

    #[test]
    fn astra2_delayed_new_audio_preserves_newer_editor_selection() {
        delayed_drop_preserves_focus("new");
    }

    #[test]
    fn astra2_delayed_midi_preserves_newer_editor_selection() {
        delayed_drop_preserves_focus("midi");
    }

    #[test]
    fn astra2_delayed_mixed_preserves_focus_and_sequential_destinations() {
        delayed_drop_preserves_focus("mixed");
    }

    fn delayed_drop_preserves_focus(case: &str) {
        let dir =
            std::env::temp_dir().join(format!("rusty-460-astra2-{case}-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let _scratch = ScratchDir(dir.clone());
        let wav = dir.join("a.wav");
        let later = dir.join("b.wav");
        let selected = dir.join("selected.wav");
        let midi = dir.join("notes.mid");
        for file in [&wav, &later, &selected] {
            write_test_wav(file, 2_400, 48_000);
        }
        let (bytes, _) = Studio::with_sample_rate(48_000)
            .midi_export_bytes(true)
            .unwrap();
        fs::write(&midi, bytes).unwrap();
        let paths = match case {
            "midi" => vec![midi],
            "mixed" => vec![wav.clone(), midi, later.clone()],
            _ => vec![wav.clone()],
        };
        for view in [View::Arrangement, View::Session] {
            let ctx = eg_test_context();
            let (mut studio, target) = audio_drop_studio(view, case == "existing");
            studio.add_audio(selected.clone());
            let track = studio.selected_track.unwrap();
            let clip = studio.selected_clip.unwrap();
            studio.selected_track = target;
            studio.selected_clip = None;
            studio.detail = Detail::Channel;
            let (entered, release) = inject_blocked_drop_classifier(&mut studio);
            let _ = ctx.run(full_frame_raw(Vec::new()), |ctx| {
                studio.handle_os_drop_at(ctx, paths.clone(), None);
            });
            assert_eq!(
                entered.recv_timeout(Duration::from_secs(2)).unwrap(),
                paths[0]
            );
            studio.selected_track = Some(track);
            studio.selected_clip = Some(clip);
            studio.detail = Detail::Mixer;
            release.send(()).unwrap();
            release_blocked_classifier_batch(&entered, &release, &paths[1..]);
            pump_os_drop(&mut studio, &ctx, os_drop_idle);
            let sources = |id| match view {
                View::Arrangement => track_clip_sources(&studio, id),
                View::Session => track_session_sources(&studio, id),
            };
            assert_eq!(sources(track), vec![selected.clone()]);
            if let Some(id) = target {
                assert_eq!(sources(id), vec![wav.clone()]);
            }
            if matches!(case, "new" | "mixed") {
                let lanes: Vec<_> = studio
                    .project
                    .tracks
                    .iter()
                    .filter(|t| t.kind == TrackKind::Audio && t.id != track)
                    .map(|t| sources(t.id))
                    .collect();
                let mut expected = vec![vec![wav.clone()]];
                if case == "mixed" {
                    expected.push(vec![later.clone()]);
                }
                assert_eq!(lanes, expected);
            }
            if matches!(case, "midi" | "mixed") {
                assert!(
                    studio
                        .project
                        .tracks
                        .iter()
                        .any(|t| t.kind == TrackKind::Midi)
                );
            }
            assert_eq!(
                (studio.selected_track, studio.selected_clip, studio.detail),
                (Some(track), Some(clip), Detail::Mixer),
                "{case}: delivery must leave newer editor navigation intact"
            );
        }
    }

    #[test]
    fn astra2_sampler_rejects_bad_and_oversized_zone_choices_without_edits() {
        let (mut studio, track) = sampler_drop_studio();
        let before = studio.project.clone();
        let too_many = vec!["/tmp/test-A4.wav"; MAX_SAMPLER_ZONES + 1].join("\u{1f}");
        studio.sampler_ui.zone_picker_output = Some(too_many.into_bytes());
        studio.choose_sampler_zones(track);
        assert!(studio.status.contains("at most"));
        assert_eq!(studio.project, before);
        assert!(sampler_zone_paths(b"relative.wav").is_err());
        assert!(sampler_zone_paths(&[0xFF]).is_err());
        let missing =
            std::env::temp_dir().join(format!("rusty-missing-{}-A4.wav", std::process::id()));
        assert!(!missing.exists());
        studio.sampler_ui.zone_picker_output = Some(missing.to_str().unwrap().as_bytes().to_vec());
        studio.choose_sampler_zones(track);
        assert_eq!(
            studio.project, before,
            "a note name cannot rescue undecodable audio"
        );
    }

    #[test]
    fn astra2_sampler_zone_map_offers_explicit_multi_file_action() {
        let ctx = eg_test_context();
        let (mut studio, track) = sampler_drop_studio();
        let dir =
            std::env::temp_dir().join(format!("rusty-460-zone-button-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let _scratch = ScratchDir(dir.clone());
        let base = dir.join("base.wav");
        let a = dir.join("one | take.wav");
        let b = dir.join("two.wav");
        for path in [&base, &a, &b] {
            write_test_wav(path, 4_800, 48_000);
        }
        studio.set_sampler_file(track, base.clone());
        studio.history = ProjectHistory::new(&studio.project);
        let mut frame = eframe::Frame::_new_kittest();
        let (_, zone) = full_frame_sampler_geometry(&ctx, &mut studio, &mut frame);
        assert!(zone.is_positive());
        let output = full_frame_step(&ctx, &mut studio, &mut frame, Vec::new(), Vec::new(), None);
        let text_at = |label: &str| {
            output
                .shapes
                .iter()
                .find_map(|clipped| match &clipped.shape {
                    egui::epaint::Shape::Text(text) if text.galley.text() == label => {
                        let center = text.pos + text.galley.size() / 2.0;
                        clipped.clip_rect.contains(center).then_some(center)
                    }
                    _ => None,
                })
        };
        let button =
            text_at("ADD ZONES").expect("visible zone map needs an explicit ADD ZONES button");
        assert!(text_at("DROP FILES HERE TO MAKE ZONES").is_none());
        assert!(text_at("CHOOSE ADD ZONES TO MAP AUDIO FILES").is_some());
        let click = |studio: &mut Studio, frame: &mut eframe::Frame| {
            for pressed in [true, false] {
                let event = egui::Event::PointerButton {
                    pos: button,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                };
                let _ = full_frame_step(
                    &ctx,
                    studio,
                    frame,
                    vec![egui::Event::PointerMoved(button), event],
                    Vec::new(),
                    None,
                );
            }
            let _ = full_frame_step(&ctx, studio, frame, Vec::new(), Vec::new(), None);
        };
        let undo_before = studio.history.undo_len();
        click(&mut studio, &mut frame);
        assert!(
            sampler_zones(&studio, track).is_empty(),
            "cancel leaves the map empty"
        );
        assert_eq!(studio.history.undo_len(), undo_before);
        studio.sampler_ui.zone_picker_output =
            Some(format!("{}\u{1f}{}\n", a.display(), b.display()).into_bytes());
        click(&mut studio, &mut frame);
        assert_eq!(
            sampler_zones(&studio, track),
            vec![SampleRef::File { path: a }, SampleRef::File { path: b },],
            "{}",
            studio.status
        );
        assert_eq!(
            sampler_sample(&studio, track),
            Some(SampleRef::File { path: base.clone() })
        );
        assert_eq!(studio.history.undo_len(), undo_before + 1);
        studio.history_step(false);
        assert_eq!(
            sampler_sample(&studio, track),
            Some(SampleRef::File { path: base })
        );
        assert!(sampler_zones(&studio, track).is_empty());
        studio.history_step(true);
        assert_eq!(sampler_zones(&studio, track).len(), 2);
    }

    #[test]
    fn delayed_os_audio_drop_keeps_original_lane_and_view() {
        let ctx = eg_test_context();
        let dir =
            std::env::temp_dir().join(format!("rusty-460-drop-audio-dest-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let wav = dir.join("drop.wav");
        write_test_wav(&wav, 2_400, 48_000);
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project = Project::new("audio destination", Tempo::from_bpm(120.0).unwrap());
        studio.selected_track = None;
        studio.project.tracks.clear();
        studio.add_audio_track();
        let track_a = studio.selected_track.unwrap();
        studio.add_audio_track();
        let track_b = studio.selected_track.unwrap();
        studio.selected_track = Some(track_a);
        studio.view = View::Arrangement;
        studio.library.panel = Rect::from_min_size(Pos2::new(600.0, 0.0), Vec2::new(260.0, 600.0));
        let (entered_rx, release_tx) = inject_blocked_drop_classifier(&mut studio);
        let _ = ctx.run(
            egui::RawInput {
                events: vec![egui::Event::PointerMoved(Pos2::new(900.0, 300.0))],
                ..Default::default()
            },
            |ctx| studio.handle_os_drop(ctx, vec![wav.clone()]),
        );
        assert_eq!(
            entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            wav
        );
        studio.selected_track = Some(track_b);
        studio.change_view(View::Session);
        release_tx.send(()).unwrap();
        pump_os_drop(&mut studio, &ctx, |studio| {
            studio
                .project
                .tracks
                .iter()
                .find(|track| track.id == track_a)
                .is_some_and(|track| track.clips.len() == 1)
        });
        let a = studio
            .project
            .tracks
            .iter()
            .find(|track| track.id == track_a)
            .unwrap();
        let b = studio
            .project
            .tracks
            .iter()
            .find(|track| track.id == track_b)
            .unwrap();
        assert_eq!(
            a.clips.len(),
            1,
            "audio drop lands on the originally selected track A"
        );
        assert!(
            a.session_slots.is_empty(),
            "captured Arrangement view is respected"
        );
        assert!(
            b.clips.is_empty(),
            "selection change to B must not redirect the drop"
        );
        assert!(
            studio.view == View::Session,
            "the user's current view is restored"
        );
        assert_eq!(studio.selected_track, Some(track_b));
        assert_eq!(studio.selected_clip, None);
        assert_eq!(studio.detail, Detail::Mixer);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn delayed_os_midi_drop_keeps_original_arrangement_view() {
        let ctx = eg_test_context();
        let source = Studio::with_sample_rate(48_000);
        let (bytes, _) = source.midi_export_bytes(true).unwrap();
        let dir =
            std::env::temp_dir().join(format!("rusty-460-drop-midi-view-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let midi = dir.join("view.mid");
        fs::write(&midi, bytes).unwrap();
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project = Project::new("midi view", Tempo::from_bpm(120.0).unwrap());
        studio.selected_track = None;
        studio.project.tracks.clear();
        studio.view = View::Arrangement;
        studio.library.panel = Rect::from_min_size(Pos2::new(600.0, 0.0), Vec2::new(260.0, 600.0));
        let (entered_rx, release_tx) = inject_blocked_drop_classifier(&mut studio);
        let _ = ctx.run(
            egui::RawInput {
                events: vec![egui::Event::PointerMoved(Pos2::new(900.0, 300.0))],
                ..Default::default()
            },
            |ctx| studio.handle_os_drop(ctx, vec![midi.clone()]),
        );
        assert_eq!(
            entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            midi
        );
        studio.change_view(View::Session);
        release_tx.send(()).unwrap();
        pump_os_drop(&mut studio, &ctx, |studio| {
            !studio.project.tracks.is_empty()
        });
        assert!(
            studio.view == View::Session,
            "the user's current view is restored"
        );
        assert_eq!((studio.selected_track, studio.selected_clip), (None, None));
        assert_eq!(studio.detail, Detail::Mixer);
        assert!(
            studio
                .project
                .tracks
                .iter()
                .all(|track| !track.clips.is_empty() && track.session_slots.is_empty()),
            "MIDI drop keeps its captured Arrangement destination"
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn delayed_os_sampler_drop_rejects_later_sampler_edit() {
        let ctx = eg_test_context();
        let dir = std::env::temp_dir().join(format!(
            "rusty-460-drop-sampler-edit-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let wav = dir.join("sampler-drop.wav");
        write_test_wav(&wav, 2_400, 48_000);
        let mut studio = Studio::with_sample_rate(48_000);
        let track_id = studio
            .project
            .tracks
            .iter()
            .find(|track| track.kind == TrackKind::Midi)
            .unwrap()
            .id;
        studio.selected_track = Some(track_id);
        studio.load_native_device(Some(track_id), SAMPLER_BANK);
        studio.detail = Detail::Channel;
        studio.sampler_ui.set_test_drop_rects(
            Rect::from_min_size(Pos2::new(10.0, 10.0), Vec2::new(80.0, 40.0)),
            None,
        );
        studio.library.panel = Rect::from_min_size(Pos2::new(600.0, 0.0), Vec2::new(260.0, 600.0));
        let (entered_rx, release_tx) = inject_blocked_drop_classifier(&mut studio);
        let _ = ctx.run(
            egui::RawInput {
                events: vec![egui::Event::PointerMoved(Pos2::new(30.0, 20.0))],
                ..Default::default()
            },
            |ctx| studio.handle_os_drop(ctx, vec![wav.clone()]),
        );
        assert_eq!(
            entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            wav
        );
        let later = SampleRef::File {
            path: dir.join("sampler-later.wav"),
        };
        studio.edit_sampler(track_id, true, |state| state.sample = Some(later.clone()));
        studio.soundfont_rebuild_pending = false;
        let after_edit = studio.project.clone();
        release_tx.send(()).unwrap();
        pump_os_drop(&mut studio, &ctx, os_drop_idle);
        assert_eq!(
            studio.project, after_edit,
            "older sampler drop must not overwrite later edit"
        );
        assert!(
            studio
                .status
                .contains("sampler target changed while classifying"),
            "{}",
            studio.status
        );
        assert!(!studio.soundfont_rebuild_pending);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn oversized_and_saturated_os_drop_batches_are_bounded() {
        let ctx = eg_test_context();
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project = Project::new("drop caps", Tempo::from_bpm(120.0).unwrap());
        studio.selected_track = None;
        studio.project.tracks.clear();
        let before = studio.project.clone();
        let many: Vec<PathBuf> = (0..=64)
            .map(|index| PathBuf::from(format!("/tmp/rusty-drop-cap-{index}.wav")))
            .collect();
        let _ = ctx.run(
            egui::RawInput {
                events: vec![egui::Event::PointerMoved(Pos2::new(900.0, 300.0))],
                ..Default::default()
            },
            |ctx| studio.handle_os_drop(ctx, many.clone()),
        );
        assert_eq!(studio.library.pad_load.drop_classify.outstanding, 0);
        assert!(
            studio.status.contains("too many files in one drop"),
            "{}",
            studio.status
        );
        assert_eq!(studio.project, before);

        // Saturation: one blocked classifier job holds the worker while the
        // bounded queue accepts at most MAX_OUTSTANDING_DROPS batches.
        let dir =
            std::env::temp_dir().join(format!("rusty-460-drop-saturation-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let wav = dir.join("queued.wav");
        write_test_wav(&wav, 1_200, 48_000);
        let (entered_rx, release_tx) = inject_blocked_drop_classifier(&mut studio);
        for index in 0..MAX_OUTSTANDING_DROPS {
            let _ = ctx.run(
                egui::RawInput {
                    events: vec![egui::Event::PointerMoved(Pos2::new(900.0, 300.0))],
                    ..Default::default()
                },
                |ctx| studio.handle_os_drop(ctx, vec![wav.clone()]),
            );
            assert_eq!(studio.library.pad_load.drop_classify.outstanding, index + 1);
        }
        assert_eq!(
            entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            wav
        );
        let _ = ctx.run(
            egui::RawInput {
                events: vec![egui::Event::PointerMoved(Pos2::new(900.0, 300.0))],
                ..Default::default()
            },
            |ctx| studio.handle_os_drop(ctx, vec![wav.clone()]),
        );
        assert_eq!(
            studio.library.pad_load.drop_classify.outstanding,
            MAX_OUTSTANDING_DROPS
        );
        assert!(
            studio.status.contains("too many queued file drops"),
            "{}",
            studio.status
        );
        drop(release_tx);
        drop(studio);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn queued_os_pad_drops_on_distinct_pads_keep_latest_pending_behavior() {
        let ctx = eg_test_context();
        let (mut studio, track, dir) = drum_rack_studio("drop-queued-distinct");
        let a = dir.join("pad-a.wav");
        let b = dir.join("pad-b.wav");
        write_test_wav(&a, 2_400, 48_000);
        write_test_wav(&b, 2_400, 48_000);
        let (pad_worker, pad_entered_rx, pad_release_tx) = blocked_pad_worker();
        studio.library.pad_load.worker = Some(pad_worker);
        studio.detail = Detail::Channel;
        studio.drum_ui.track = Some(track);
        studio.drum_ui.bank = daw_core::drum_rack::DrumBank::A;
        studio.drum_ui.set_test_pad_rect(
            1,
            Rect::from_min_size(Pos2::new(10.0, 10.0), Vec2::new(60.0, 30.0)),
        );
        studio.drum_ui.set_test_pad_rect(
            2,
            Rect::from_min_size(Pos2::new(80.0, 10.0), Vec2::new(60.0, 30.0)),
        );
        studio.library.panel = Rect::from_min_size(Pos2::new(600.0, 0.0), Vec2::new(260.0, 600.0));
        let (entered_rx, release_tx) = inject_blocked_drop_classifier(&mut studio);
        let _ = ctx.run(
            egui::RawInput {
                events: vec![egui::Event::PointerMoved(Pos2::new(30.0, 20.0))],
                ..Default::default()
            },
            |ctx| studio.handle_os_drop(ctx, vec![a.clone()]),
        );
        assert_eq!(entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(), a);
        let _ = ctx.run(
            egui::RawInput {
                events: vec![egui::Event::PointerMoved(Pos2::new(100.0, 20.0))],
                ..Default::default()
            },
            |ctx| studio.handle_os_drop(ctx, vec![b.clone()]),
        );
        release_tx.send(()).unwrap();
        assert_eq!(entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(), b);
        // Process A's classifier result while B's classifier stays blocked,
        // then wait for A's decoder entry before submitting/replacing with B.
        wait_drop_classifier_outstanding(&mut studio, &ctx, 1);
        assert_eq!(
            studio
                .library
                .pad_load
                .pending
                .as_ref()
                .map(|pending| pending.sample.clone()),
            Some(SampleRef::File { path: a.clone() }),
            "first distinct-pad drop starts its decoder while B classifies"
        );
        pad_entered_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("A reached the pad decoder while B was still classifying");
        release_tx.send(()).unwrap();
        wait_drop_classifier_idle(&mut studio, &ctx);
        let old_pad_one = pad_sample(&studio, track, 1);
        assert_eq!(
            studio
                .library
                .pad_load
                .pending
                .as_ref()
                .map(|pending| pending.sample.clone()),
            Some(SampleRef::File { path: b.clone() }),
            "later distinct-pad drop owns the single pending pad slot"
        );
        // A's cancelled decode returns without delivering; the worker then
        // enters B's decode, which must be the next decoder entry.
        pad_release_tx.send(()).unwrap();
        pad_entered_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("B reached the pad decoder after the superseded A decode returned");
        pad_release_tx.send(()).unwrap();
        pump_pad_load(&mut studio, &ctx, |studio| {
            pad_sample(studio, track, 2) == Some(SampleRef::File { path: b.clone() })
        });
        assert_eq!(
            pad_sample(&studio, track, 1),
            old_pad_one,
            "superseded earlier pad drop leaves pad 1 unchanged"
        );
        assert_eq!(
            pad_sample(&studio, track, 2),
            Some(SampleRef::File { path: b }),
            "later pad drop lands on pad 2"
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn blocked_drop_classifier_teardown_does_not_join_io() {
        let ctx = eg_test_context();
        let dir =
            std::env::temp_dir().join(format!("rusty-460-drop-teardown-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let wav = dir.join("teardown.wav");
        write_test_wav(&wav, 1_200, 48_000);
        let (result_tx, result_rx) = std::sync::mpsc::channel();
        let (entered_tx, entered_rx) = std::sync::mpsc::channel::<()>();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let (exited_tx, exited_rx) = std::sync::mpsc::channel::<()>();
        let worker = DropClassifyWorker::spawn_with(result_tx, move |_path| {
            let _ = entered_tx.send(());
            let _ = release_rx.recv();
            let _ = exited_tx.send(());
            false
        })
        .unwrap();
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project = Project::new("drop teardown", Tempo::from_bpm(120.0).unwrap());
        studio.selected_track = None;
        studio.project.tracks.clear();
        studio.library.panel = Rect::from_min_size(Pos2::new(600.0, 0.0), Vec2::new(260.0, 600.0));
        studio.library.pad_load.drop_classify.worker = Some(worker);
        studio.library.pad_load.drop_classify.receiver = Some(result_rx);
        let _ = ctx.run(
            egui::RawInput {
                events: vec![egui::Event::PointerMoved(Pos2::new(900.0, 300.0))],
                ..Default::default()
            },
            |ctx| studio.handle_os_drop(ctx, vec![wav.clone()]),
        );
        entered_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("classifier entered blocked metadata");
        let worker = studio.library.pad_load.drop_classify.worker.take().unwrap();
        let started = std::time::Instant::now();
        drop(worker);
        assert!(
            started.elapsed() < Duration::from_millis(250),
            "classifier teardown joined blocking metadata: {:?}",
            started.elapsed()
        );
        assert!(
            exited_rx.try_recv().is_err(),
            "worker is still inside blocked metadata"
        );
        release_tx.send(()).unwrap();
        exited_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("detached classifier exits after metadata returns");
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn delayed_os_midi_drop_rejects_later_tempo_or_meter_edit() {
        let ctx = eg_test_context();
        let source = Studio::with_sample_rate(48_000);
        let (bytes, _) = source.midi_export_bytes(true).unwrap();
        let dir =
            std::env::temp_dir().join(format!("rusty-460-midi-intent-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let midi = dir.join("drop.mid");
        fs::write(&midi, bytes).unwrap();
        for (edit_tempo, edit_meter) in [(true, false), (false, true)] {
            let mut studio = Studio::with_sample_rate(48_000);
            studio.project = Project::new("midi intent", Tempo::from_bpm(120.0).unwrap());
            studio.selected_track = None;
            studio.project.tracks.clear();
            studio.library.panel =
                Rect::from_min_size(Pos2::new(600.0, 0.0), Vec2::new(260.0, 600.0));
            let (entered_rx, release_tx) = inject_blocked_drop_classifier(&mut studio);
            let _ = ctx.run(
                egui::RawInput {
                    events: vec![egui::Event::PointerMoved(Pos2::new(900.0, 300.0))],
                    ..Default::default()
                },
                |ctx| studio.handle_os_drop(ctx, vec![midi.clone()]),
            );
            assert_eq!(
                entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
                midi
            );
            if edit_tempo {
                studio.project.tempo_map = daw_core::TempoMap::new(Tempo::from_bpm(90.0).unwrap());
            }
            if edit_meter {
                studio.project.time_signature = TimeSignature::new(3, 4).unwrap();
            }
            let after_edit = studio.project.clone();
            release_tx.send(()).unwrap();
            pump_os_drop(&mut studio, &ctx, os_drop_idle);
            assert_eq!(
                studio.project, after_edit,
                "midi drop must not overwrite a later tempo/meter edit"
            );
            assert!(studio.project.tracks.is_empty());
            assert!(
                studio
                    .status
                    .contains("project tempo or meter changed while classifying"),
                "{}",
                studio.status
            );
        }
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn delayed_os_midi_batch_imports_both_files() {
        let ctx = eg_test_context();
        let source = Studio::with_sample_rate(48_000);
        let (bytes, _) = source.midi_export_bytes(true).unwrap();
        let dir = std::env::temp_dir().join(format!("rusty-460-midi-batch-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let first = dir.join("one.mid");
        let second = dir.join("two.mid");
        fs::write(&first, &bytes).unwrap();
        fs::write(&second, &bytes).unwrap();
        let mut counter = Studio::with_sample_rate(48_000);
        counter.project = Project::new("count", Tempo::from_bpm(120.0).unwrap());
        counter.selected_track = None;
        counter.project.tracks.clear();
        counter.import_midi_file(&first, None);
        let per_file = counter.project.tracks.len();
        assert!(per_file > 0);
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project = Project::new("midi batch", Tempo::from_bpm(120.0).unwrap());
        studio.selected_track = None;
        studio.project.tracks.clear();
        studio.library.panel = Rect::from_min_size(Pos2::new(600.0, 0.0), Vec2::new(260.0, 600.0));
        let _ = ctx.run(
            egui::RawInput {
                events: vec![egui::Event::PointerMoved(Pos2::new(900.0, 300.0))],
                ..Default::default()
            },
            |ctx| studio.handle_os_drop(ctx, vec![first.clone(), second.clone()]),
        );
        pump_os_drop(&mut studio, &ctx, |studio| {
            studio.project.tracks.len() == per_file * 2 && os_drop_idle(studio)
        });
        assert!(studio.error.is_none(), "{:?}", studio.error);
        assert_eq!(studio.project.tracks.len(), per_file * 2);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn delayed_os_audio_batch_imports_two_files_for_session_arrangement_and_new_track() {
        let ctx = eg_test_context();
        let dir =
            std::env::temp_dir().join(format!("rusty-460-audio-batch-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let first = dir.join("first.wav");
        let second = dir.join("second.wav");
        write_test_wav(&first, 2_400, 48_000);
        write_test_wav(&second, 2_400, 48_000);
        let mut expected = vec![first.clone(), second.clone()];
        expected.sort();

        // Existing Session lane: the batch fills two different empty scenes.
        let (mut studio, track) = audio_drop_studio(View::Session, true);
        let track = track.unwrap();
        let (entered_rx, release_tx) = inject_blocked_drop_classifier(&mut studio);
        let _ = ctx.run(
            egui::RawInput {
                events: vec![egui::Event::PointerMoved(Pos2::new(900.0, 300.0))],
                ..Default::default()
            },
            |ctx| studio.handle_os_drop(ctx, vec![first.clone(), second.clone()]),
        );
        release_blocked_classifier_batch(
            &entered_rx,
            &release_tx,
            &[first.clone(), second.clone()],
        );
        pump_os_drop(&mut studio, &ctx, |studio| {
            studio
                .project
                .tracks
                .iter()
                .find(|candidate| candidate.id == track)
                .is_some_and(|candidate| candidate.session_slots.len() == 2)
        });
        let track_ref = studio
            .project
            .tracks
            .iter()
            .find(|t| t.id == track)
            .unwrap();
        let mut scenes: Vec<u64> = track_ref.session_slots.keys().copied().collect();
        scenes.sort();
        scenes.dedup();
        assert_eq!(scenes.len(), 2, "two files use two distinct Session scenes");
        let mut sources: Vec<PathBuf> = track_ref
            .session_slots
            .values()
            .map(|clip| match &clip.kind {
                ClipKind::Audio(audio) => audio.source.clone(),
                _ => panic!("audio session clip expected"),
            })
            .collect();
        sources.sort();
        assert_eq!(sources, expected);
        assert!(studio.view == View::Session);

        // Existing Arrangement lane: the batch appends both clips.
        let (mut studio, track) = audio_drop_studio(View::Arrangement, true);
        let track = track.unwrap();
        let (entered_rx, release_tx) = inject_blocked_drop_classifier(&mut studio);
        let _ = ctx.run(
            egui::RawInput {
                events: vec![egui::Event::PointerMoved(Pos2::new(900.0, 300.0))],
                ..Default::default()
            },
            |ctx| studio.handle_os_drop(ctx, vec![first.clone(), second.clone()]),
        );
        release_blocked_classifier_batch(
            &entered_rx,
            &release_tx,
            &[first.clone(), second.clone()],
        );
        pump_os_drop(&mut studio, &ctx, |studio| {
            studio
                .project
                .tracks
                .iter()
                .find(|candidate| candidate.id == track)
                .is_some_and(|candidate| candidate.clips.len() == 2)
        });
        let track_ref = studio
            .project
            .tracks
            .iter()
            .find(|t| t.id == track)
            .unwrap();
        let mut sources = clip_sources(track_ref);
        sources.sort();
        assert_eq!(sources, expected);

        // New-track route: two files make one new audio track with two clips.
        let (mut studio, _) = audio_drop_studio(View::Arrangement, false);
        let (entered_rx, release_tx) = inject_blocked_drop_classifier(&mut studio);
        let _ = ctx.run(
            egui::RawInput {
                events: vec![egui::Event::PointerMoved(Pos2::new(900.0, 300.0))],
                ..Default::default()
            },
            |ctx| studio.handle_os_drop(ctx, vec![first.clone(), second.clone()]),
        );
        release_blocked_classifier_batch(
            &entered_rx,
            &release_tx,
            &[first.clone(), second.clone()],
        );
        pump_os_drop(&mut studio, &ctx, |studio| {
            studio.project.tracks.len() == 1 && studio.project.tracks[0].clips.len() == 2
        });
        let mut sources = clip_sources(&studio.project.tracks[0]);
        sources.sort();
        assert_eq!(sources, expected);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn delayed_os_audio_batch_rejects_external_destination_edits() {
        let ctx = eg_test_context();
        let dir =
            std::env::temp_dir().join(format!("rusty-460-audio-batch-edit-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let first = dir.join("first.wav");
        let second = dir.join("second.wav");
        let external = dir.join("external.wav");
        write_test_wav(&first, 2_400, 48_000);
        write_test_wav(&second, 2_400, 48_000);
        write_test_wav(&external, 2_400, 48_000);

        // Session external edit fills a slot while the batch is classifying.
        let (mut studio, track) = audio_drop_studio(View::Session, true);
        let track = track.unwrap();
        let (entered_rx, release_tx) = inject_blocked_drop_classifier(&mut studio);
        let _ = ctx.run(
            egui::RawInput {
                events: vec![egui::Event::PointerMoved(Pos2::new(900.0, 300.0))],
                ..Default::default()
            },
            |ctx| studio.handle_os_drop(ctx, vec![first.clone(), second.clone()]),
        );
        studio.import_audio_cell(track, Some(1), external.clone());
        let after_external = studio.project.clone();
        release_blocked_classifier_batch(
            &entered_rx,
            &release_tx,
            &[first.clone(), second.clone()],
        );
        pump_os_drop(&mut studio, &ctx, os_drop_idle);
        assert_eq!(
            studio.project, after_external,
            "external Session edit rejects the older batch"
        );
        assert!(
            studio
                .status
                .contains("audio destination changed while classifying"),
            "{}",
            studio.status
        );

        // Arrangement external edit appends a clip while the batch is classifying.
        let (mut studio, track) = audio_drop_studio(View::Arrangement, true);
        let track = track.unwrap();
        let (entered_rx, release_tx) = inject_blocked_drop_classifier(&mut studio);
        let _ = ctx.run(
            egui::RawInput {
                events: vec![egui::Event::PointerMoved(Pos2::new(900.0, 300.0))],
                ..Default::default()
            },
            |ctx| studio.handle_os_drop(ctx, vec![first.clone(), second.clone()]),
        );
        studio.import_audio_cell(track, None, external.clone());
        let after_external = studio.project.clone();
        release_blocked_classifier_batch(
            &entered_rx,
            &release_tx,
            &[first.clone(), second.clone()],
        );
        pump_os_drop(&mut studio, &ctx, os_drop_idle);
        assert_eq!(
            studio.project, after_external,
            "external Arrangement edit rejects the older batch"
        );
        assert!(
            studio
                .status
                .contains("audio destination changed while classifying"),
            "{}",
            studio.status
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn delayed_os_sampler_zone_batch_adds_two_zones_and_rejects_external_edit() {
        let ctx = eg_test_context();
        let dir =
            std::env::temp_dir().join(format!("rusty-460-sampler-batch-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let first = dir.join("zone-a.wav");
        let second = dir.join("zone-b.wav");
        write_test_wav(&first, 48_000, 48_000);
        write_test_wav(&second, 48_000, 48_000);

        let (mut studio, track) = sampler_drop_studio();
        let (entered_rx, release_tx) = inject_blocked_drop_classifier(&mut studio);
        let _ = ctx.run(
            egui::RawInput {
                events: vec![egui::Event::PointerMoved(Pos2::new(30.0, 20.0))],
                ..Default::default()
            },
            |ctx| studio.handle_os_drop(ctx, vec![first.clone(), second.clone()]),
        );
        release_blocked_classifier_batch(
            &entered_rx,
            &release_tx,
            &[first.clone(), second.clone()],
        );
        pump_os_drop(&mut studio, &ctx, |studio| {
            sampler_zones(studio, track).len() == 2
        });
        let zones = sampler_zones(&studio, track);
        assert!(
            zones.contains(&SampleRef::File {
                path: first.clone()
            }),
            "{zones:?}"
        );
        assert!(
            zones.contains(&SampleRef::File {
                path: second.clone()
            }),
            "{zones:?}"
        );
        assert!(studio.error.is_none(), "{:?}", studio.error);

        let (mut studio, track) = sampler_drop_studio();
        let (entered_rx, release_tx) = inject_blocked_drop_classifier(&mut studio);
        let _ = ctx.run(
            egui::RawInput {
                events: vec![egui::Event::PointerMoved(Pos2::new(30.0, 20.0))],
                ..Default::default()
            },
            |ctx| studio.handle_os_drop(ctx, vec![first.clone(), second.clone()]),
        );
        let external = SampleRef::File {
            path: dir.join("external.wav"),
        };
        studio.edit_sampler(track, true, |state| state.sample = Some(external.clone()));
        let after_edit = studio.project.clone();
        release_blocked_classifier_batch(&entered_rx, &release_tx, &[first, second]);
        pump_os_drop(&mut studio, &ctx, os_drop_idle);
        assert_eq!(
            studio.project, after_edit,
            "external sampler edit rejects the older zone batch"
        );
        assert!(
            studio
                .status
                .contains("sampler target changed while classifying"),
            "{}",
            studio.status
        );
        assert!(sampler_zones(&studio, track).is_empty());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn delayed_audio_import_restores_tempo_notice() {
        let ctx = eg_test_context();
        let dir =
            std::env::temp_dir().join(format!("rusty-460-audio-notice-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let wav = dir.join("notice.wav");
        write_test_wav(&wav, 2_400, 48_000);
        let (mut studio, track) = audio_drop_studio(View::Arrangement, true);
        let track = track.unwrap();
        let (entered_rx, release_tx) = inject_blocked_drop_classifier(&mut studio);
        let _ = ctx.run(
            egui::RawInput {
                events: vec![egui::Event::PointerMoved(Pos2::new(900.0, 300.0))],
                ..Default::default()
            },
            |ctx| studio.handle_os_drop(ctx, vec![wav.clone()]),
        );
        assert_eq!(
            entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            wav
        );
        release_tx.send(()).unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        loop {
            studio.poll_os_drop_route(&ctx);
            if studio.library.pad_load.drop_classify.outstanding == 0 {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "classifier result missing"
            );
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(
            clip_sources(
                studio
                    .project
                    .tracks
                    .iter()
                    .find(|t| t.id == track)
                    .unwrap()
            )
            .len(),
            1
        );
        assert_eq!(
            studio.import_tempo_notice,
            Some(wav.clone()),
            "ordinary audio import tempo notice is restored"
        );
        assert!(studio.media.contains_key(&wav));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn failed_cross_view_audio_and_midi_imports_restore_view_without_mutation() {
        let ctx = eg_test_context();
        let dir =
            std::env::temp_dir().join(format!("rusty-460-cross-view-fail-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let bad_wav = dir.join("bad.wav");
        fs::write(&bad_wav, b"not wave data").unwrap();
        let bad_mid = dir.join("bad.mid");
        fs::write(&bad_mid, b"not midi data").unwrap();

        let (mut studio, track) = audio_drop_studio(View::Arrangement, true);
        let track = track.unwrap();
        let before = studio.project.clone();
        let (entered_rx, release_tx) = inject_blocked_drop_classifier(&mut studio);
        let _ = ctx.run(
            egui::RawInput {
                events: vec![egui::Event::PointerMoved(Pos2::new(900.0, 300.0))],
                ..Default::default()
            },
            |ctx| studio.handle_os_drop(ctx, vec![bad_wav.clone()]),
        );
        assert_eq!(
            entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            bad_wav
        );
        studio.view = View::Session;
        release_tx.send(()).unwrap();
        pump_os_drop(&mut studio, &ctx, os_drop_idle);
        assert!(studio.view == View::Session);
        assert_eq!(studio.project, before);
        assert!(
            studio.error.is_some(),
            "failed audio decode reports an error"
        );
        assert!(
            clip_sources(
                studio
                    .project
                    .tracks
                    .iter()
                    .find(|t| t.id == track)
                    .unwrap()
            )
            .is_empty()
        );

        let mut studio = Studio::with_sample_rate(48_000);
        studio.project = Project::new("midi fail", Tempo::from_bpm(120.0).unwrap());
        studio.selected_track = None;
        studio.project.tracks.clear();
        studio.view = View::Arrangement;
        studio.library.panel = Rect::from_min_size(Pos2::new(600.0, 0.0), Vec2::new(260.0, 600.0));
        let before = studio.project.clone();
        let (entered_rx, release_tx) = inject_blocked_drop_classifier(&mut studio);
        let _ = ctx.run(
            egui::RawInput {
                events: vec![egui::Event::PointerMoved(Pos2::new(900.0, 300.0))],
                ..Default::default()
            },
            |ctx| studio.handle_os_drop(ctx, vec![bad_mid.clone()]),
        );
        assert_eq!(
            entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            bad_mid
        );
        studio.view = View::Session;
        release_tx.send(()).unwrap();
        pump_os_drop(&mut studio, &ctx, os_drop_idle);
        assert!(studio.view == View::Session);
        assert_eq!(studio.project, before);
        assert!(
            studio
                .error
                .as_deref()
                .is_some_and(|error| error.contains("midi import failed"))
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn same_pad_drops_newest_wins_when_earlier_is_still_pending() {
        let ctx = eg_test_context();
        let (mut studio, track, dir) = drum_rack_studio("same-pad-pending");
        let a = dir.join("drop-a.wav");
        let b = dir.join("drop-b.wav");
        write_test_wav(&a, 2_400, 48_000);
        write_test_wav(&b, 2_400, 48_000);
        let (pad_worker, _pad_entered_rx, pad_release_tx) = blocked_pad_worker();
        studio.library.pad_load.worker = Some(pad_worker);
        studio.detail = Detail::Channel;
        studio.drum_ui.track = Some(track);
        studio.drum_ui.bank = daw_core::drum_rack::DrumBank::A;
        studio.drum_ui.set_test_pad_rect(
            3,
            Rect::from_min_size(Pos2::new(10.0, 10.0), Vec2::new(60.0, 30.0)),
        );
        studio.library.panel = Rect::from_min_size(Pos2::new(600.0, 0.0), Vec2::new(260.0, 600.0));
        let (entered_rx, release_tx) = inject_blocked_drop_classifier(&mut studio);
        let _ = ctx.run(
            egui::RawInput {
                events: vec![egui::Event::PointerMoved(Pos2::new(30.0, 20.0))],
                ..Default::default()
            },
            |ctx| studio.handle_os_drop(ctx, vec![a.clone()]),
        );
        assert_eq!(entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(), a);
        let _ = ctx.run(
            egui::RawInput {
                events: vec![egui::Event::PointerMoved(Pos2::new(30.0, 20.0))],
                ..Default::default()
            },
            |ctx| studio.handle_os_drop(ctx, vec![b.clone()]),
        );
        release_tx.send(()).unwrap();
        assert_eq!(entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(), b);
        release_tx.send(()).unwrap();
        wait_drop_classifier_idle(&mut studio, &ctx);
        let b_ref = SampleRef::File { path: b.clone() };
        assert_eq!(
            studio
                .library
                .pad_load
                .pending
                .as_ref()
                .map(|pending| pending.sample.clone()),
            Some(b_ref.clone()),
            "newest same-pad intent owns the pending slot"
        );
        pad_release_tx.send(()).unwrap();
        pad_release_tx.send(()).unwrap();
        pump_pad_load(&mut studio, &ctx, |studio| {
            pad_sample(studio, track, 3) == Some(b_ref.clone())
        });
        assert_eq!(pad_sample(&studio, track, 3), Some(b_ref), "newest B wins");
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn same_pad_drops_newest_wins_after_earlier_commit_and_preserves_manual_edit() {
        let ctx = eg_test_context();
        let (mut studio, track, dir) = drum_rack_studio("same-pad-commit");
        let a = dir.join("drop-a.wav");
        let b = dir.join("drop-b.wav");
        write_test_wav(&a, 2_400, 48_000);
        write_test_wav(&b, 2_400, 48_000);
        studio.detail = Detail::Channel;
        studio.drum_ui.track = Some(track);
        studio.drum_ui.bank = daw_core::drum_rack::DrumBank::A;
        studio.drum_ui.set_test_pad_rect(
            3,
            Rect::from_min_size(Pos2::new(10.0, 10.0), Vec2::new(60.0, 30.0)),
        );
        studio.library.panel = Rect::from_min_size(Pos2::new(600.0, 0.0), Vec2::new(260.0, 600.0));
        let (entered_rx, release_tx) = inject_blocked_drop_classifier(&mut studio);
        let _ = ctx.run(
            egui::RawInput {
                events: vec![egui::Event::PointerMoved(Pos2::new(30.0, 20.0))],
                ..Default::default()
            },
            |ctx| studio.handle_os_drop(ctx, vec![a.clone()]),
        );
        assert_eq!(entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(), a);
        let _ = ctx.run(
            egui::RawInput {
                events: vec![egui::Event::PointerMoved(Pos2::new(30.0, 20.0))],
                ..Default::default()
            },
            |ctx| studio.handle_os_drop(ctx, vec![b.clone()]),
        );
        release_tx.send(()).unwrap();
        assert_eq!(entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(), b);
        let a_ref = SampleRef::File { path: a.clone() };
        let b_ref = SampleRef::File { path: b.clone() };
        pump_pad_load(&mut studio, &ctx, |studio| {
            pad_sample(studio, track, 3) == Some(a_ref.clone())
                && studio.library.pad_load.pending.is_none()
        });
        studio.poll_factory(&ctx);
        assert_eq!(
            studio.library.pad_load.active_pad_gestures.len(),
            1,
            "newer OS B blocker must survive legitimate predecessor A reconciliation on the next retirement pass"
        );
        release_tx.send(()).unwrap();
        pump_os_drop(&mut studio, &ctx, |studio| {
            pad_sample(studio, track, 3) == Some(b_ref.clone()) && os_drop_idle(studio)
        });
        assert_eq!(
            pad_sample(&studio, track, 3),
            Some(b_ref),
            "newest B wins after earlier A commit"
        );
        let _ = fs::remove_dir_all(dir);

        // A later manual edit after A's commit must block B's stale drop.
        let (mut studio, track, dir) = drum_rack_studio("same-pad-manual");
        let a = dir.join("drop-a.wav");
        let b = dir.join("drop-b.wav");
        write_test_wav(&a, 2_400, 48_000);
        write_test_wav(&b, 2_400, 48_000);
        studio.detail = Detail::Channel;
        studio.drum_ui.track = Some(track);
        studio.drum_ui.bank = daw_core::drum_rack::DrumBank::A;
        studio.drum_ui.set_test_pad_rect(
            3,
            Rect::from_min_size(Pos2::new(10.0, 10.0), Vec2::new(60.0, 30.0)),
        );
        studio.library.panel = Rect::from_min_size(Pos2::new(600.0, 0.0), Vec2::new(260.0, 600.0));
        let (entered_rx, release_tx) = inject_blocked_drop_classifier(&mut studio);
        let _ = ctx.run(
            egui::RawInput {
                events: vec![egui::Event::PointerMoved(Pos2::new(30.0, 20.0))],
                ..Default::default()
            },
            |ctx| studio.handle_os_drop(ctx, vec![a.clone()]),
        );
        assert_eq!(entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(), a);
        let _ = ctx.run(
            egui::RawInput {
                events: vec![egui::Event::PointerMoved(Pos2::new(30.0, 20.0))],
                ..Default::default()
            },
            |ctx| studio.handle_os_drop(ctx, vec![b.clone()]),
        );
        release_tx.send(()).unwrap();
        assert_eq!(entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(), b);
        let a_ref = SampleRef::File { path: a };
        pump_pad_load(&mut studio, &ctx, |studio| {
            pad_sample(studio, track, 3) == Some(a_ref.clone())
                && studio.library.pad_load.pending.is_none()
        });
        let manual = SampleRef::File {
            path: dir.join("manual-edit.wav"),
        };
        studio.edit_drum_rack(track, true, |rack| {
            if let Some(slot) = rack.pad_mut(daw_core::drum_rack::DrumBank::A, 3) {
                slot.sample = Some(manual.clone());
            }
        });
        studio.soundfont_rebuild_pending = false;
        let after_manual = studio.project.clone();
        release_tx.send(()).unwrap();
        pump_os_drop(&mut studio, &ctx, os_drop_idle);
        assert_eq!(
            studio.project, after_manual,
            "stale B must not overwrite the manual edit"
        );
        assert_eq!(pad_sample(&studio, track, 3), Some(manual));
        assert!(!studio.soundfont_rebuild_pending);
        assert!(
            studio
                .status
                .contains("pad target changed while classifying"),
            "{}",
            studio.status
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn same_pad_drop_rejects_undo_restoring_an_earlier_managed_pad() {
        let ctx = eg_test_context();
        let (mut studio, track, dir) = drum_rack_studio("undo-managed-pad");
        let a = dir.join("undo-a.wav");
        let b = dir.join("undo-b.wav");
        write_test_wav(&a, 2_400, 48_000);
        write_test_wav(&b, 2_400, 48_000);
        studio.detail = Detail::Channel;
        studio.drum_ui.track = Some(track);
        studio.drum_ui.bank = daw_core::drum_rack::DrumBank::A;
        studio.drum_ui.set_test_pad_rect(
            3,
            Rect::from_min_size(Pos2::new(10.0, 10.0), Vec2::new(60.0, 30.0)),
        );
        studio.library.panel = Rect::from_min_size(Pos2::new(600.0, 0.0), Vec2::new(260.0, 600.0));
        let (entered_rx, release_tx) = inject_blocked_drop_classifier(&mut studio);

        let _ = ctx.run(
            egui::RawInput {
                events: vec![egui::Event::PointerMoved(Pos2::new(30.0, 20.0))],
                ..Default::default()
            },
            |ctx| studio.handle_os_drop(ctx, vec![a.clone()]),
        );
        assert_eq!(entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(), a);
        release_tx.send(()).unwrap();
        let a_ref = SampleRef::File { path: a.clone() };
        pump_pad_load(&mut studio, &ctx, |studio| {
            pad_sample(studio, track, 3) == Some(a_ref.clone())
                && studio.library.pad_load.pending.is_none()
                && studio.library.pad_load.drop_classify.outstanding == 0
        });
        observe_swap(&mut studio);
        assert_eq!(studio.history.undo_len(), 1);

        let manual = SampleRef::File {
            path: dir.join("undo-manual.wav"),
        };
        studio.edit_drum_rack(track, true, |rack| {
            if let Some(slot) = rack.pad_mut(daw_core::drum_rack::DrumBank::A, 3) {
                slot.sample = Some(manual.clone());
            }
        });
        studio.soundfont_rebuild_pending = false;
        observe_swap(&mut studio);
        assert_eq!(studio.history.undo_len(), 2);

        let _ = ctx.run(
            egui::RawInput {
                events: vec![egui::Event::PointerMoved(Pos2::new(30.0, 20.0))],
                ..Default::default()
            },
            |ctx| studio.handle_os_drop(ctx, vec![b.clone()]),
        );
        assert_eq!(entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(), b);
        assert_eq!(pad_sample(&studio, track, 3), Some(manual));

        // Real Undo restores the earlier managed state A while B waits in
        // classification; B must still reject rather than accept equality
        // with the old managed commit record.
        studio.history_step(false);
        assert_eq!(
            pad_sample(&studio, track, 3),
            Some(a_ref.clone()),
            "real undo restored the earlier managed pad"
        );
        let after_undo = studio.project.clone();
        release_tx.send(()).unwrap();
        pump_os_drop(&mut studio, &ctx, os_drop_idle);
        assert_eq!(
            studio.project, after_undo,
            "stale same-pad drop must not overwrite a state restored by Undo"
        );
        assert_eq!(pad_sample(&studio, track, 3), Some(a_ref));
        assert!(
            studio
                .status
                .contains("pad target changed while classifying"),
            "{}",
            studio.status
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn managed_pad_commits_keep_per_target_lineage_across_other_pad_commits() {
        let ctx = eg_test_context();
        for case in 0..2 {
            let other_first = case == 1;
            let tag = format!("pad-lineage-{case}");
            let (mut studio, track, dir) = drum_rack_studio(&tag);
            let pa = dir.join("lineage-p-a.wav");
            let px = dir.join("lineage-q-x.wav");
            let pb = dir.join("lineage-p-b.wav");
            write_test_wav(&pa, 2_400, 48_000);
            write_test_wav(&px, 2_400, 48_000);
            write_test_wav(&pb, 2_400, 48_000);
            studio.detail = Detail::Channel;
            studio.drum_ui.track = Some(track);
            studio.drum_ui.bank = daw_core::drum_rack::DrumBank::A;
            studio.drum_ui.set_test_pad_rect(
                3,
                Rect::from_min_size(Pos2::new(10.0, 10.0), Vec2::new(60.0, 30.0)),
            );
            studio.drum_ui.set_test_pad_rect(
                5,
                Rect::from_min_size(Pos2::new(80.0, 10.0), Vec2::new(60.0, 30.0)),
            );
            studio.library.panel =
                Rect::from_min_size(Pos2::new(600.0, 0.0), Vec2::new(260.0, 600.0));
            let (pad_worker, pad_entered_rx, pad_release_tx) = blocked_pad_worker();
            studio.library.pad_load.worker = Some(pad_worker);
            let (entered_rx, release_tx) = inject_blocked_drop_classifier(&mut studio);
            let send_drop = |studio: &mut Studio, x: f32, path: PathBuf| {
                let _ = ctx.run(
                    egui::RawInput {
                        events: vec![egui::Event::PointerMoved(Pos2::new(x, 20.0))],
                        ..Default::default()
                    },
                    |ctx| studio.handle_os_drop(ctx, vec![path.clone()]),
                );
            };
            if other_first {
                send_drop(&mut studio, 100.0, px.clone());
                send_drop(&mut studio, 30.0, pa.clone());
                send_drop(&mut studio, 30.0, pb.clone());
            } else {
                send_drop(&mut studio, 30.0, pa.clone());
                send_drop(&mut studio, 100.0, px.clone());
                send_drop(&mut studio, 30.0, pb.clone());
            }
            let a_ref = SampleRef::File { path: pa.clone() };
            let x_ref = SampleRef::File { path: px.clone() };
            let b_ref = SampleRef::File { path: pb.clone() };
            let (first_path, second_path, first_pad, second_pad, first_ref, second_ref) =
                if other_first {
                    (&px, &pa, 5usize, 3usize, &x_ref, &a_ref)
                } else {
                    (&pa, &px, 3usize, 5usize, &a_ref, &x_ref)
                };
            assert_eq!(
                entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
                *first_path
            );
            release_tx.send(()).unwrap();
            assert_eq!(
                entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
                *second_path
            );
            wait_drop_classifier_outstanding(&mut studio, &ctx, 2);
            pad_entered_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("first pad decoder entry while B classifier is blocked");
            assert_eq!(
                studio
                    .library
                    .pad_load
                    .pending
                    .as_ref()
                    .map(|pending| pending.sample.clone()),
                Some(first_ref.clone())
            );
            pad_release_tx.send(()).unwrap();
            pump_pad_load(&mut studio, &ctx, |studio| {
                pad_sample(studio, track, first_pad) == Some(first_ref.clone())
                    && studio.library.pad_load.pending.is_none()
            });

            release_tx.send(()).unwrap();
            assert_eq!(entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(), pb);
            wait_drop_classifier_outstanding(&mut studio, &ctx, 1);
            pad_entered_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("second pad decoder entry while B classifier is blocked");
            assert_eq!(
                studio
                    .library
                    .pad_load
                    .pending
                    .as_ref()
                    .map(|pending| pending.sample.clone()),
                Some(second_ref.clone())
            );
            pad_release_tx.send(()).unwrap();
            pump_pad_load(&mut studio, &ctx, |studio| {
                pad_sample(studio, track, second_pad) == Some(second_ref.clone())
                    && studio.library.pad_load.pending.is_none()
            });

            release_tx.send(()).unwrap();
            wait_drop_classifier_idle(&mut studio, &ctx);
            pad_entered_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("newest P drop reaches the decoder after both other commits");
            assert_eq!(
                studio
                    .library
                    .pad_load
                    .pending
                    .as_ref()
                    .map(|pending| pending.sample.clone()),
                Some(b_ref.clone())
            );
            pad_release_tx.send(()).unwrap();
            pump_pad_load(&mut studio, &ctx, |studio| {
                pad_sample(studio, track, 3) == Some(b_ref.clone())
                    && studio.library.pad_load.pending.is_none()
            });
            assert_eq!(pad_sample(&studio, track, 3), Some(b_ref));
            assert_eq!(pad_sample(&studio, track, 5), Some(x_ref));
            let _ = fs::remove_dir_all(dir);
        }

        // A later manual edit on P stays protected even when Q commits after
        // A and before B's classifier reaches the UI.
        let (mut studio, track, dir) = drum_rack_studio("pad-lineage-manual");
        let pa = dir.join("lineage-manual-a.wav");
        let px = dir.join("lineage-manual-x.wav");
        let pb = dir.join("lineage-manual-b.wav");
        write_test_wav(&pa, 2_400, 48_000);
        write_test_wav(&px, 2_400, 48_000);
        write_test_wav(&pb, 2_400, 48_000);
        studio.detail = Detail::Channel;
        studio.drum_ui.track = Some(track);
        studio.drum_ui.bank = daw_core::drum_rack::DrumBank::A;
        studio.drum_ui.set_test_pad_rect(
            3,
            Rect::from_min_size(Pos2::new(10.0, 10.0), Vec2::new(60.0, 30.0)),
        );
        studio.drum_ui.set_test_pad_rect(
            5,
            Rect::from_min_size(Pos2::new(80.0, 10.0), Vec2::new(60.0, 30.0)),
        );
        studio.library.panel = Rect::from_min_size(Pos2::new(600.0, 0.0), Vec2::new(260.0, 600.0));
        let (pad_worker, pad_entered_rx, pad_release_tx) = blocked_pad_worker();
        studio.library.pad_load.worker = Some(pad_worker);
        let (entered_rx, release_tx) = inject_blocked_drop_classifier(&mut studio);
        let send_drop = |studio: &mut Studio, x: f32, path: PathBuf| {
            let _ = ctx.run(
                egui::RawInput {
                    events: vec![egui::Event::PointerMoved(Pos2::new(x, 20.0))],
                    ..Default::default()
                },
                |ctx| studio.handle_os_drop(ctx, vec![path.clone()]),
            );
        };
        send_drop(&mut studio, 30.0, pa.clone());
        send_drop(&mut studio, 100.0, px.clone());
        send_drop(&mut studio, 30.0, pb.clone());
        assert_eq!(entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(), pa);
        release_tx.send(()).unwrap();
        assert_eq!(entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(), px);
        wait_drop_classifier_outstanding(&mut studio, &ctx, 2);
        let a_ref = SampleRef::File { path: pa };
        let x_ref = SampleRef::File { path: px };
        pad_entered_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("A decoder entry");
        pad_release_tx.send(()).unwrap();
        pump_pad_load(&mut studio, &ctx, |studio| {
            pad_sample(studio, track, 3) == Some(a_ref.clone())
                && studio.library.pad_load.pending.is_none()
        });
        let manual = SampleRef::File {
            path: dir.join("lineage-manual-edit.wav"),
        };
        studio.edit_drum_rack(track, true, |rack| {
            if let Some(slot) = rack.pad_mut(daw_core::drum_rack::DrumBank::A, 3) {
                slot.sample = Some(manual.clone());
            }
        });
        studio.soundfont_rebuild_pending = false;
        release_tx.send(()).unwrap();
        assert_eq!(entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(), pb);
        wait_drop_classifier_outstanding(&mut studio, &ctx, 1);
        pad_entered_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("X decoder entry");
        pad_release_tx.send(()).unwrap();
        pump_pad_load(&mut studio, &ctx, |studio| {
            pad_sample(studio, track, 5) == Some(x_ref.clone())
                && studio.library.pad_load.pending.is_none()
        });
        let after_x = studio.project.clone();
        release_tx.send(()).unwrap();
        pump_os_drop(&mut studio, &ctx, os_drop_idle);
        assert_eq!(
            studio.project, after_x,
            "stale B must not overwrite manual P edit"
        );
        assert_eq!(pad_sample(&studio, track, 3), Some(manual));
        assert_eq!(pad_sample(&studio, track, 5), Some(x_ref));
        assert!(
            studio
                .status
                .contains("pad target changed while classifying"),
            "{}",
            studio.status
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn separate_blocked_arrangement_audio_drops_allow_second_and_reject_external_edit() {
        let ctx = eg_test_context();
        let dir = std::env::temp_dir().join(format!(
            "rusty-460-arrangement-separate-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let first = dir.join("first.wav");
        let second = dir.join("second.wav");
        let external = dir.join("external.wav");
        write_test_wav(&first, 2_400, 48_000);
        write_test_wav(&second, 2_400, 48_000);
        write_test_wav(&external, 2_400, 48_000);

        let (mut studio, track) = audio_drop_studio(View::Arrangement, true);
        let track = track.unwrap();
        let (entered_rx, release_tx) = inject_blocked_drop_classifier(&mut studio);
        for path in [&first, &second] {
            let _ = ctx.run(
                egui::RawInput {
                    events: vec![egui::Event::PointerMoved(Pos2::new(900.0, 300.0))],
                    ..Default::default()
                },
                |ctx| studio.handle_os_drop(ctx, vec![path.clone()]),
            );
        }
        assert_eq!(
            entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            first
        );
        release_tx.send(()).unwrap();
        assert_eq!(
            entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            second
        );
        wait_drop_classifier_outstanding(&mut studio, &ctx, 1);
        pump_until(
            &mut studio,
            &ctx,
            "first separate Arrangement clip",
            |studio| track_clip_sources(studio, track).len() == 1,
        );
        release_tx.send(()).unwrap();
        pump_os_drop(&mut studio, &ctx, |studio| {
            track_clip_sources(studio, track).len() == 2
        });
        let mut sources = track_clip_sources(&studio, track);
        sources.sort();
        let mut expected = vec![first.clone(), second.clone()];
        expected.sort();
        assert_eq!(
            sources, expected,
            "sequential separate drops import both clips"
        );

        let (mut studio, track) = audio_drop_studio(View::Arrangement, true);
        let track = track.unwrap();
        let (entered_rx, release_tx) = inject_blocked_drop_classifier(&mut studio);
        for path in [&first, &second] {
            let _ = ctx.run(
                egui::RawInput {
                    events: vec![egui::Event::PointerMoved(Pos2::new(900.0, 300.0))],
                    ..Default::default()
                },
                |ctx| studio.handle_os_drop(ctx, vec![path.clone()]),
            );
        }
        assert_eq!(
            entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            first
        );
        release_tx.send(()).unwrap();
        assert_eq!(
            entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            second
        );
        wait_drop_classifier_outstanding(&mut studio, &ctx, 1);
        pump_until(
            &mut studio,
            &ctx,
            "first Arrangement clip before edit",
            |studio| track_clip_sources(studio, track).len() == 1,
        );
        studio.import_audio_cell(track, None, external.clone());
        let after_external = studio.project.clone();
        release_tx.send(()).unwrap();
        pump_os_drop(&mut studio, &ctx, os_drop_idle);
        assert_eq!(
            studio.project, after_external,
            "external Arrangement edit rejects the older separate drop"
        );
        assert!(
            studio
                .status
                .contains("audio destination changed while classifying"),
            "{}",
            studio.status
        );
        let mut sources = track_clip_sources(&studio, track);
        sources.sort();
        let mut expected = vec![first, external];
        expected.sort();
        assert_eq!(sources, expected);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn separate_blocked_session_audio_drops_allow_second_and_reject_external_edit() {
        let ctx = eg_test_context();
        let dir =
            std::env::temp_dir().join(format!("rusty-460-session-separate-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let first = dir.join("first.wav");
        let second = dir.join("second.wav");
        let external = dir.join("external.wav");
        write_test_wav(&first, 2_400, 48_000);
        write_test_wav(&second, 2_400, 48_000);
        write_test_wav(&external, 2_400, 48_000);

        let (mut studio, track) = audio_drop_studio(View::Session, true);
        let track = track.unwrap();
        let (entered_rx, release_tx) = inject_blocked_drop_classifier(&mut studio);
        for path in [&first, &second] {
            let _ = ctx.run(
                egui::RawInput {
                    events: vec![egui::Event::PointerMoved(Pos2::new(900.0, 300.0))],
                    ..Default::default()
                },
                |ctx| studio.handle_os_drop(ctx, vec![path.clone()]),
            );
        }
        assert_eq!(
            entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            first
        );
        release_tx.send(()).unwrap();
        assert_eq!(
            entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            second
        );
        wait_drop_classifier_outstanding(&mut studio, &ctx, 1);
        pump_until(&mut studio, &ctx, "first separate Session slot", |studio| {
            track_session_slot_count(studio, track) == 1
        });
        release_tx.send(()).unwrap();
        pump_os_drop(&mut studio, &ctx, |studio| {
            track_session_slot_count(studio, track) == 2
        });
        let mut sources = track_session_sources(&studio, track);
        sources.sort();
        let mut expected = vec![first.clone(), second.clone()];
        expected.sort();
        assert_eq!(
            sources, expected,
            "sequential separate drops fill two Session slots"
        );

        let (mut studio, track) = audio_drop_studio(View::Session, true);
        let track = track.unwrap();
        let (entered_rx, release_tx) = inject_blocked_drop_classifier(&mut studio);
        for path in [&first, &second] {
            let _ = ctx.run(
                egui::RawInput {
                    events: vec![egui::Event::PointerMoved(Pos2::new(900.0, 300.0))],
                    ..Default::default()
                },
                |ctx| studio.handle_os_drop(ctx, vec![path.clone()]),
            );
        }
        assert_eq!(
            entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            first
        );
        release_tx.send(()).unwrap();
        assert_eq!(
            entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            second
        );
        wait_drop_classifier_outstanding(&mut studio, &ctx, 1);
        pump_until(
            &mut studio,
            &ctx,
            "first Session clip before edit",
            |studio| track_session_slot_count(studio, track) == 1,
        );
        let scene = studio.first_empty_scene(track).unwrap();
        studio.import_audio_cell(track, Some(scene), external.clone());
        let after_external = studio.project.clone();
        release_tx.send(()).unwrap();
        pump_os_drop(&mut studio, &ctx, os_drop_idle);
        assert_eq!(
            studio.project, after_external,
            "external Session edit rejects the older separate drop"
        );
        assert!(
            studio
                .status
                .contains("audio destination changed while classifying"),
            "{}",
            studio.status
        );
        let mut sources = track_session_sources(&studio, track);
        sources.sort();
        let mut expected = vec![first, external];
        expected.sort();
        assert_eq!(sources, expected);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn separate_blocked_sampler_drops_allow_second_and_reject_external_edit() {
        let ctx = eg_test_context();
        let dir =
            std::env::temp_dir().join(format!("rusty-460-sampler-separate-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let first = dir.join("first.wav");
        let second = dir.join("second.wav");
        let external = dir.join("external.wav");
        write_test_wav(&first, 48_000, 48_000);
        write_test_wav(&second, 48_000, 48_000);
        write_test_wav(&external, 48_000, 48_000);

        // Zone-map route: separate gestures both add a zone.
        let (mut studio, track) = sampler_drop_studio();
        let (entered_rx, release_tx) = inject_blocked_drop_classifier(&mut studio);
        for path in [&first, &second] {
            let _ = ctx.run(
                egui::RawInput {
                    events: vec![egui::Event::PointerMoved(Pos2::new(30.0, 20.0))],
                    ..Default::default()
                },
                |ctx| studio.handle_os_drop(ctx, vec![path.clone()]),
            );
        }
        assert_eq!(
            entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            first
        );
        release_tx.send(()).unwrap();
        assert_eq!(
            entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            second
        );
        wait_drop_classifier_outstanding(&mut studio, &ctx, 1);
        pump_until(&mut studio, &ctx, "first separate sampler zone", |studio| {
            sampler_zones(studio, track).len() == 1
        });
        release_tx.send(()).unwrap();
        pump_os_drop(&mut studio, &ctx, |studio| {
            sampler_zones(studio, track).len() == 2
        });
        let zones = sampler_zones(&studio, track);
        assert!(
            zones.contains(&SampleRef::File {
                path: first.clone()
            }),
            "{zones:?}"
        );
        assert!(
            zones.contains(&SampleRef::File {
                path: second.clone()
            }),
            "{zones:?}"
        );
        assert!(studio.error.is_none(), "{:?}", studio.error);

        // Zone-map route external edit rejects the older gesture.
        let (mut studio, track) = sampler_drop_studio();
        let (entered_rx, release_tx) = inject_blocked_drop_classifier(&mut studio);
        for path in [&first, &second] {
            let _ = ctx.run(
                egui::RawInput {
                    events: vec![egui::Event::PointerMoved(Pos2::new(30.0, 20.0))],
                    ..Default::default()
                },
                |ctx| studio.handle_os_drop(ctx, vec![path.clone()]),
            );
        }
        assert_eq!(
            entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            first
        );
        release_tx.send(()).unwrap();
        assert_eq!(
            entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            second
        );
        wait_drop_classifier_outstanding(&mut studio, &ctx, 1);
        pump_until(
            &mut studio,
            &ctx,
            "first sampler zone before edit",
            |studio| sampler_zones(studio, track).len() == 1,
        );
        studio.add_sampler_zones(track, std::slice::from_ref(&external));
        let after_external = studio.project.clone();
        release_tx.send(()).unwrap();
        pump_os_drop(&mut studio, &ctx, os_drop_idle);
        assert_eq!(
            studio.project, after_external,
            "external sampler zone edit rejects the older gesture"
        );
        assert!(
            studio
                .status
                .contains("sampler target changed while classifying"),
            "{}",
            studio.status
        );
        let zones = sampler_zones(&studio, track);
        assert!(
            zones.contains(&SampleRef::File {
                path: first.clone()
            }),
            "{zones:?}"
        );
        assert!(
            zones.contains(&SampleRef::File {
                path: external.clone()
            }),
            "{zones:?}"
        );
        assert_eq!(zones.len(), 2);

        // Sample-file route: separate gestures set the sample sequentially.
        let (first, second, external) = (
            dir.join("sample-first.wav"),
            dir.join("sample-second.wav"),
            dir.join("sample-external.wav"),
        );
        write_test_wav(&first, 2_400, 48_000);
        write_test_wav(&second, 2_400, 48_000);
        write_test_wav(&external, 2_400, 48_000);
        let (mut studio, track) = sampler_drop_studio();
        studio.sampler_ui.set_test_zone_rect(None);
        let (entered_rx, release_tx) = inject_blocked_drop_classifier(&mut studio);
        for path in [&first, &second] {
            let _ = ctx.run(
                egui::RawInput {
                    events: vec![egui::Event::PointerMoved(Pos2::new(30.0, 20.0))],
                    ..Default::default()
                },
                |ctx| studio.handle_os_drop(ctx, vec![path.clone()]),
            );
        }
        assert_eq!(
            entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            first
        );
        release_tx.send(()).unwrap();
        assert_eq!(
            entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            second
        );
        wait_drop_classifier_outstanding(&mut studio, &ctx, 1);
        let first_ref = SampleRef::File {
            path: first.clone(),
        };
        pump_until(&mut studio, &ctx, "first sampler sample", |studio| {
            sampler_sample(studio, track) == Some(first_ref.clone())
        });
        release_tx.send(()).unwrap();
        let second_ref = SampleRef::File {
            path: second.clone(),
        };
        pump_os_drop(&mut studio, &ctx, |studio| {
            sampler_sample(studio, track) == Some(second_ref.clone())
        });
        assert_eq!(sampler_sample(&studio, track), Some(second_ref));

        // Sample-file route external edit rejects the older gesture.
        let (mut studio, track) = sampler_drop_studio();
        studio.sampler_ui.set_test_zone_rect(None);
        let (entered_rx, release_tx) = inject_blocked_drop_classifier(&mut studio);
        for path in [&first, &second] {
            let _ = ctx.run(
                egui::RawInput {
                    events: vec![egui::Event::PointerMoved(Pos2::new(30.0, 20.0))],
                    ..Default::default()
                },
                |ctx| studio.handle_os_drop(ctx, vec![path.clone()]),
            );
        }
        assert_eq!(
            entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            first
        );
        release_tx.send(()).unwrap();
        assert_eq!(
            entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            second
        );
        wait_drop_classifier_outstanding(&mut studio, &ctx, 1);
        pump_until(
            &mut studio,
            &ctx,
            "first sampler sample before edit",
            |studio| sampler_sample(studio, track) == Some(first_ref.clone()),
        );
        studio.set_sampler_file(track, external.clone());
        let after_external = studio.project.clone();
        let external_ref = SampleRef::File { path: external };
        release_tx.send(()).unwrap();
        pump_os_drop(&mut studio, &ctx, os_drop_idle);
        assert_eq!(
            studio.project, after_external,
            "external sampler sample edit rejects the older gesture"
        );
        assert!(
            studio
                .status
                .contains("sampler target changed while classifying"),
            "{}",
            studio.status
        );
        assert_eq!(sampler_sample(&studio, track), Some(external_ref));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn separate_blocked_midi_drops_allow_second_and_reject_external_edit() {
        let ctx = eg_test_context();
        let dir =
            std::env::temp_dir().join(format!("rusty-460-midi-separate-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let first = dir.join("first.mid");
        let second = dir.join("second.mid");
        let mut first_source = Studio::with_sample_rate(48_000);
        first_source.project.tempo_map = daw_core::TempoMap::new(Tempo::from_bpm(90.0).unwrap());
        let (first_bytes, _) = first_source.midi_export_bytes(true).unwrap();
        fs::write(&first, first_bytes).unwrap();
        let mut second_source = Studio::with_sample_rate(48_000);
        second_source.project.tempo_map = daw_core::TempoMap::new(Tempo::from_bpm(140.0).unwrap());
        let (second_bytes, _) = second_source.midi_export_bytes(true).unwrap();
        fs::write(&second, second_bytes).unwrap();
        let mut counter = midi_drop_studio("midi count");
        counter.import_midi_file(&first, None);
        let per_file = counter.project.tracks.len();
        assert!(per_file > 0);

        let mut studio = midi_drop_studio("midi separate");
        let (entered_rx, release_tx) = inject_blocked_drop_classifier(&mut studio);
        for path in [&first, &second] {
            let _ = ctx.run(
                egui::RawInput {
                    events: vec![egui::Event::PointerMoved(Pos2::new(900.0, 300.0))],
                    ..Default::default()
                },
                |ctx| studio.handle_os_drop(ctx, vec![path.clone()]),
            );
        }
        assert_eq!(
            entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            first
        );
        release_tx.send(()).unwrap();
        assert_eq!(
            entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            second
        );
        wait_drop_classifier_outstanding(&mut studio, &ctx, 1);
        pump_until(&mut studio, &ctx, "first separate MIDI import", |studio| {
            studio.project.tracks.len() == per_file
        });
        release_tx.send(()).unwrap();
        pump_os_drop(&mut studio, &ctx, |studio| {
            studio.project.tracks.len() == per_file * 2
        });
        let bpm = studio
            .project
            .tempo_map
            .tempo_at(MusicalTime::ZERO)
            .unwrap()
            .bpm();
        assert!(
            (bpm - 140.0).abs() < 0.1,
            "second MIDI file tempo applied: {bpm}"
        );

        let mut studio = midi_drop_studio("midi separate external");
        let (entered_rx, release_tx) = inject_blocked_drop_classifier(&mut studio);
        for path in [&first, &second] {
            let _ = ctx.run(
                egui::RawInput {
                    events: vec![egui::Event::PointerMoved(Pos2::new(900.0, 300.0))],
                    ..Default::default()
                },
                |ctx| studio.handle_os_drop(ctx, vec![path.clone()]),
            );
        }
        assert_eq!(
            entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            first
        );
        release_tx.send(()).unwrap();
        assert_eq!(
            entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            second
        );
        wait_drop_classifier_outstanding(&mut studio, &ctx, 1);
        pump_until(
            &mut studio,
            &ctx,
            "first MIDI import before edit",
            |studio| studio.project.tracks.len() == per_file,
        );
        studio.project.tempo_map = daw_core::TempoMap::new(Tempo::from_bpm(100.0).unwrap());
        let after_external = studio.project.clone();
        release_tx.send(()).unwrap();
        pump_os_drop(&mut studio, &ctx, os_drop_idle);
        assert_eq!(
            studio.project, after_external,
            "external tempo edit rejects the older separate MIDI drop"
        );
        assert!(
            studio
                .status
                .contains("project tempo or meter changed while classifying"),
            "{}",
            studio.status
        );
        assert_eq!(studio.project.tracks.len(), per_file);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn blocked_pad_decoder_rejects_undo_restored_target_and_allows_unrelated_edit() {
        let ctx = eg_test_context();
        let (mut studio, track, dir) = drum_rack_studio("decoder-undo");
        let x = dir.join("decoder-x.wav");
        let y = dir.join("decoder-y.wav");
        let m = dir.join("decoder-m.wav");
        write_test_wav(&x, 2_400, 48_000);
        write_test_wav(&y, 2_400, 48_000);
        write_test_wav(&m, 2_400, 48_000);
        prepare_pad_drop_ui(&mut studio, track);
        let x_ref = SampleRef::File { path: x.clone() };
        let y_ref = SampleRef::File { path: y.clone() };
        let m_ref = SampleRef::File { path: m.clone() };
        studio.edit_drum_rack(track, true, |rack| {
            if let Some(slot) = rack.pad_mut(daw_core::drum_rack::DrumBank::A, 3) {
                slot.sample = Some(x_ref.clone());
            }
        });
        studio.soundfont_rebuild_pending = false;
        observe_swap(&mut studio);
        assert_eq!(pad_sample(&studio, track, 3), Some(x_ref.clone()));

        let (pad_worker, pad_entered_rx, pad_release_tx) = blocked_pad_worker();
        studio.library.pad_load.worker = Some(pad_worker);
        let (entered_rx, release_tx) = inject_blocked_drop_classifier(&mut studio);
        send_drop_at(&mut studio, &ctx, Pos2::new(30.0, 20.0), y.clone());
        assert_eq!(entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(), y);
        release_tx.send(()).unwrap();
        wait_drop_classifier_idle(&mut studio, &ctx);
        pad_entered_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("decoder entered for accepted drop Y");
        assert_eq!(
            studio
                .library
                .pad_load
                .pending
                .as_ref()
                .map(|pending| pending.sample.clone()),
            Some(y_ref.clone())
        );

        // Manual X -> M, poll the tracker, then real Undo restores X and
        // poll again. The pending decode's snapshot matches X again, but its
        // accepted epoch is stale and must reject at completion.
        studio.edit_drum_rack(track, true, |rack| {
            if let Some(slot) = rack.pad_mut(daw_core::drum_rack::DrumBank::A, 3) {
                slot.sample = Some(m_ref.clone());
            }
        });
        studio.soundfont_rebuild_pending = false;
        studio.poll_factory(&ctx);
        assert_eq!(pad_sample(&studio, track, 3), Some(m_ref));
        studio.history_step(false);
        assert_eq!(
            pad_sample(&studio, track, 3),
            Some(x_ref.clone()),
            "real Undo restored X"
        );
        studio.poll_factory(&ctx);
        let after_undo = studio.project.clone();
        pad_release_tx.send(()).unwrap();
        pump_pad_load(&mut studio, &ctx, |studio| {
            studio.library.pad_load.pending.is_none()
        });
        assert_eq!(
            studio.project, after_undo,
            "stale decode must not overwrite Undo-restored X despite matching snapshot"
        );
        assert_eq!(pad_sample(&studio, track, 3), Some(x_ref));
        assert!(
            studio
                .status
                .contains("pad unchanged: target changed while loading"),
            "{}",
            studio.status
        );
        let _ = fs::remove_dir_all(dir);

        // Unrelated bank edit while the decoder is blocked must not reject
        // the still-current pending load.
        let (mut studio, track, dir) = drum_rack_studio("decoder-unrelated");
        let x = dir.join("unrelated-x.wav");
        let y = dir.join("unrelated-y.wav");
        let u = dir.join("unrelated-u.wav");
        write_test_wav(&x, 2_400, 48_000);
        write_test_wav(&y, 2_400, 48_000);
        write_test_wav(&u, 2_400, 48_000);
        prepare_pad_drop_ui(&mut studio, track);
        let x_ref = SampleRef::File { path: x.clone() };
        let y_ref = SampleRef::File { path: y.clone() };
        let u_ref = SampleRef::File { path: u.clone() };
        studio.edit_drum_rack(track, true, |rack| {
            if let Some(slot) = rack.pad_mut(daw_core::drum_rack::DrumBank::A, 3) {
                slot.sample = Some(x_ref.clone());
            }
        });
        studio.soundfont_rebuild_pending = false;
        observe_swap(&mut studio);
        let (pad_worker, pad_entered_rx, pad_release_tx) = blocked_pad_worker();
        studio.library.pad_load.worker = Some(pad_worker);
        let (entered_rx, release_tx) = inject_blocked_drop_classifier(&mut studio);
        send_drop_at(&mut studio, &ctx, Pos2::new(30.0, 20.0), y.clone());
        assert_eq!(entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(), y);
        release_tx.send(()).unwrap();
        wait_drop_classifier_idle(&mut studio, &ctx);
        pad_entered_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("unrelated-control decoder entered");
        studio.edit_drum_rack(track, true, |rack| {
            if let Some(slot) = rack.pad_mut(daw_core::drum_rack::DrumBank::B, 3) {
                slot.sample = Some(u_ref.clone());
            }
        });
        studio.soundfont_rebuild_pending = false;
        studio.poll_factory(&ctx);
        pad_release_tx.send(()).unwrap();
        pump_pad_load(&mut studio, &ctx, |studio| {
            pad_sample(studio, track, 3) == Some(y_ref.clone())
                && studio.library.pad_load.pending.is_none()
        });
        assert_eq!(pad_sample(&studio, track, 3), Some(y_ref));
        assert_eq!(
            pad_sample_in_bank(&studio, track, daw_core::drum_rack::DrumBank::B, 3),
            Some(u_ref)
        );
        assert!(
            !studio.status.contains("target changed while loading"),
            "unrelated bank edit must not reject the current load: {}",
            studio.status
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn coalesced_direct_and_os_pad_loads_keep_provenance_epoch_and_manual_protection() {
        let ctx = eg_test_context();
        let a_ref = |dir: &Path| SampleRef::File {
            path: dir.join("coalesce-a.wav"),
        };
        let b_ref = |dir: &Path| SampleRef::File {
            path: dir.join("coalesce-b.wav"),
        };

        // Order 1: direct Library load A then identical OS drop A coalesces.
        // A commits before B is classified; B must reconcile over the now
        // managed OS provenance and win.
        {
            let (mut studio, track, dir) = drum_rack_studio("coalesce-direct-os");
            let a = dir.join("coalesce-a.wav");
            let b = dir.join("coalesce-b.wav");
            write_test_wav(&a, 2_400, 48_000);
            write_test_wav(&b, 2_400, 48_000);
            prepare_pad_drop_ui(&mut studio, track);
            let (pad_worker, pad_entered_rx, pad_release_tx) = blocked_pad_worker();
            studio.library.pad_load.worker = Some(pad_worker);
            let (entered_rx, release_tx) = inject_blocked_drop_classifier(&mut studio);
            let a_ref = a_ref(&dir);
            assert!(matches!(
                studio.request_pad_sample_swap(
                    track,
                    daw_core::drum_rack::DrumBank::A,
                    3,
                    a_ref.clone(),
                    false
                ),
                PadSwapOutcome::Pending
            ));
            pad_entered_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("direct A decoder entered");
            // Advance and return the target state through two manual edits
            // while the direct decode stays blocked; coalescing OS A must
            // adopt the current epoch, not the original pending epoch.
            let old_kick = pad_sample(&studio, track, 3).expect("initial kick");
            let temp = SampleRef::File {
                path: dir.join("coalesce-temp.wav"),
            };
            studio.edit_drum_rack(track, true, |rack| {
                if let Some(slot) = rack.pad_mut(daw_core::drum_rack::DrumBank::A, 3) {
                    slot.sample = Some(temp);
                }
            });
            studio.soundfont_rebuild_pending = false;
            studio.poll_factory(&ctx);
            studio.edit_drum_rack(track, true, |rack| {
                if let Some(slot) = rack.pad_mut(daw_core::drum_rack::DrumBank::A, 3) {
                    slot.sample = Some(old_kick.clone());
                }
            });
            studio.soundfont_rebuild_pending = false;
            studio.poll_factory(&ctx);
            send_drop_at(&mut studio, &ctx, Pos2::new(30.0, 20.0), a.clone());
            assert_eq!(entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(), a);
            release_tx.send(()).unwrap();
            wait_drop_classifier_idle(&mut studio, &ctx);
            let pending = studio
                .library
                .pad_load
                .pending
                .as_ref()
                .expect("coalesced pending");
            assert!(
                pending.from_drop,
                "OS gesture provenance must survive coalescing"
            );
            assert_eq!(pending.sample, a_ref);

            send_drop_at(&mut studio, &ctx, Pos2::new(30.0, 20.0), b.clone());
            assert_eq!(entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(), b);
            // Active direct A started before the fresh compatible OS job was
            // queued; release its cancelled decode, then the fresh A decode.
            pad_release_tx.send(()).unwrap();
            pad_entered_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("fresh OS A decoder entered after cancelled direct decode");
            pad_release_tx.send(()).unwrap();
            pump_pad_load(&mut studio, &ctx, |studio| {
                pad_sample(studio, track, 3) == Some(a_ref.clone())
                    && studio.library.pad_load.pending.is_none()
            });
            let b_ref = b_ref(&dir);
            release_tx.send(()).unwrap();
            wait_drop_classifier_idle(&mut studio, &ctx);
            pad_entered_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("B decoder entered after coalesced A commit");
            assert_eq!(
                studio
                    .library
                    .pad_load
                    .pending
                    .as_ref()
                    .map(|pending| pending.sample.clone()),
                Some(b_ref.clone())
            );
            pad_release_tx.send(()).unwrap();
            pump_pad_load(&mut studio, &ctx, |studio| {
                pad_sample(studio, track, 3) == Some(b_ref.clone())
                    && studio.library.pad_load.pending.is_none()
            });
            assert_eq!(pad_sample(&studio, track, 3), Some(b_ref));
            let _ = fs::remove_dir_all(dir);
        }

        // Order 2: OS drop A then identical direct Library load A coalesces
        // with the newer direct intent; OS provenance is retained, but the
        // newer direct source defers A behind a later OS B classifier.
        {
            let (mut studio, track, dir) = drum_rack_studio("coalesce-os-direct");
            let a = dir.join("coalesce-a.wav");
            let b = dir.join("coalesce-b.wav");
            write_test_wav(&a, 2_400, 48_000);
            write_test_wav(&b, 2_400, 48_000);
            prepare_pad_drop_ui(&mut studio, track);
            let (pad_worker, pad_entered_rx, pad_release_tx, pad_done_rx) = barrier_pad_worker();
            studio.library.pad_load.worker = Some(pad_worker);
            let (entered_rx, release_tx) = inject_blocked_drop_classifier(&mut studio);
            send_drop_at(&mut studio, &ctx, Pos2::new(30.0, 20.0), a.clone());
            assert_eq!(entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(), a);
            release_tx.send(()).unwrap();
            wait_drop_classifier_idle(&mut studio, &ctx);
            pad_entered_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("OS A decoder entered");
            let a_ref = a_ref(&dir);
            assert!(matches!(
                studio.request_pad_sample_swap(
                    track,
                    daw_core::drum_rack::DrumBank::A,
                    3,
                    a_ref.clone(),
                    false
                ),
                PadSwapOutcome::Pending
            ));
            let pending = studio
                .library
                .pad_load
                .pending
                .as_ref()
                .expect("coalesced pending");
            assert!(pending.from_drop, "earlier OS provenance must be preserved");
            assert!(
                !pending.latest_from_drop,
                "coalesced latest source is Library"
            );
            assert_eq!(pending.sample, a_ref);

            send_drop_at(&mut studio, &ctx, Pos2::new(30.0, 20.0), b.clone());
            assert_eq!(entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(), b);
            pad_release_tx.send(()).unwrap();
            pad_entered_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("fresh OS/direct A decoder entered after cancelled OS decode");
            pad_release_tx.send(()).unwrap();
            pad_done_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("coalesced A decode result delivered while B classifier held");
            studio.poll_factory(&ctx);
            assert_eq!(
                studio.library.pad_load.drop_classify.outstanding, 1,
                "newer OS B classifier remains held"
            );
            assert_eq!(
                studio
                    .library
                    .pad_load
                    .pending
                    .as_ref()
                    .map(|pending| pending.sample.clone()),
                Some(a_ref.clone()),
                "coalesced A stays deferred behind newer OS B"
            );
            assert_eq!(
                pad_sample(&studio, track, 3),
                Some(SampleRef::File {
                    path: dir.join("old-kick.wav")
                }),
                "deferred coalesced A must not commit before OS B classifies"
            );
            observe_swap(&mut studio);
            assert_eq!(studio.history.undo_len(), 0);

            let b_ref = b_ref(&dir);
            release_tx.send(()).unwrap();
            wait_drop_classifier_idle(&mut studio, &ctx);
            assert_eq!(
                studio
                    .library
                    .pad_load
                    .pending
                    .as_ref()
                    .map(|pending| pending.sample.clone()),
                Some(b_ref.clone()),
                "newest OS B replaces deferred coalesced A pending"
            );
            pad_entered_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("B decoder entered after cancelled coalesced A");
            pad_release_tx.send(()).unwrap();
            pump_pad_load(&mut studio, &ctx, |studio| {
                pad_sample(studio, track, 3) == Some(b_ref.clone())
                    && studio.library.pad_load.pending.is_none()
            });
            assert_eq!(pad_sample(&studio, track, 3), Some(b_ref));
            let _ = fs::remove_dir_all(dir);
        }

        // B classified while coalesced A is still pending replaces the
        // pending slot immediately and wins without a stale A commit.
        {
            let (mut studio, track, dir) = drum_rack_studio("coalesce-pending-replace");
            let a = dir.join("coalesce-a.wav");
            let b = dir.join("coalesce-b.wav");
            write_test_wav(&a, 2_400, 48_000);
            write_test_wav(&b, 2_400, 48_000);
            prepare_pad_drop_ui(&mut studio, track);
            let (pad_worker, pad_entered_rx, pad_release_tx) = blocked_pad_worker();
            studio.library.pad_load.worker = Some(pad_worker);
            let (entered_rx, release_tx) = inject_blocked_drop_classifier(&mut studio);
            let a_ref = a_ref(&dir);
            assert!(matches!(
                studio.request_pad_sample_swap(
                    track,
                    daw_core::drum_rack::DrumBank::A,
                    3,
                    a_ref.clone(),
                    false
                ),
                PadSwapOutcome::Pending
            ));
            pad_entered_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("direct A decoder entered");
            send_drop_at(&mut studio, &ctx, Pos2::new(30.0, 20.0), a.clone());
            assert_eq!(entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(), a);
            release_tx.send(()).unwrap();
            wait_drop_classifier_idle(&mut studio, &ctx);
            assert!(
                studio
                    .library
                    .pad_load
                    .pending
                    .as_ref()
                    .is_some_and(|p| p.from_drop)
            );
            send_drop_at(&mut studio, &ctx, Pos2::new(30.0, 20.0), b.clone());
            assert_eq!(entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(), b);
            release_tx.send(()).unwrap();
            wait_drop_classifier_idle(&mut studio, &ctx);
            let b_ref = b_ref(&dir);
            assert_eq!(
                studio
                    .library
                    .pad_load
                    .pending
                    .as_ref()
                    .map(|pending| pending.sample.clone()),
                Some(b_ref.clone())
            );
            // A's blocked cancelled decode returns first; B's decode is next.
            pad_release_tx.send(()).unwrap();
            pad_entered_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("B decoder entered after cancelled A decode returned");
            pad_release_tx.send(()).unwrap();
            pump_pad_load(&mut studio, &ctx, |studio| {
                pad_sample(studio, track, 3) == Some(b_ref.clone())
                    && studio.library.pad_load.pending.is_none()
            });
            assert_eq!(pad_sample(&studio, track, 3), Some(b_ref));
            let _ = fs::remove_dir_all(dir);
        }

        // Manual edit after either coalescing order rejects the stale decode.
        for direct_first in [true, false] {
            let tag = if direct_first {
                "coalesce-manual-direct-first"
            } else {
                "coalesce-manual-os-first"
            };
            let (mut studio, track, dir) = drum_rack_studio(tag);
            let a = dir.join("coalesce-a.wav");
            let m = dir.join("coalesce-m.wav");
            write_test_wav(&a, 2_400, 48_000);
            write_test_wav(&m, 2_400, 48_000);
            prepare_pad_drop_ui(&mut studio, track);
            let (pad_worker, pad_entered_rx, pad_release_tx) = blocked_pad_worker();
            studio.library.pad_load.worker = Some(pad_worker);
            let (entered_rx, release_tx) = inject_blocked_drop_classifier(&mut studio);
            let a_ref = a_ref(&dir);
            if direct_first {
                assert!(matches!(
                    studio.request_pad_sample_swap(
                        track,
                        daw_core::drum_rack::DrumBank::A,
                        3,
                        a_ref.clone(),
                        false
                    ),
                    PadSwapOutcome::Pending
                ));
                pad_entered_rx
                    .recv_timeout(Duration::from_secs(2))
                    .expect("direct A decoder entered");
                send_drop_at(&mut studio, &ctx, Pos2::new(30.0, 20.0), a.clone());
                assert_eq!(entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(), a);
                release_tx.send(()).unwrap();
                wait_drop_classifier_idle(&mut studio, &ctx);
            } else {
                send_drop_at(&mut studio, &ctx, Pos2::new(30.0, 20.0), a.clone());
                assert_eq!(entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(), a);
                release_tx.send(()).unwrap();
                wait_drop_classifier_idle(&mut studio, &ctx);
                pad_entered_rx
                    .recv_timeout(Duration::from_secs(2))
                    .expect("OS A decoder entered");
                assert!(matches!(
                    studio.request_pad_sample_swap(
                        track,
                        daw_core::drum_rack::DrumBank::A,
                        3,
                        a_ref.clone(),
                        false
                    ),
                    PadSwapOutcome::Pending
                ));
            }
            assert!(
                studio
                    .library
                    .pad_load
                    .pending
                    .as_ref()
                    .is_some_and(|p| p.from_drop)
            );
            let m_ref = SampleRef::File { path: m };
            studio.edit_drum_rack(track, true, |rack| {
                if let Some(slot) = rack.pad_mut(daw_core::drum_rack::DrumBank::A, 3) {
                    slot.sample = Some(m_ref.clone());
                }
            });
            studio.soundfont_rebuild_pending = false;
            studio.poll_factory(&ctx);
            let after_edit = studio.project.clone();
            pad_release_tx.send(()).unwrap();
            pad_entered_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("fresh coalesced decoder entered after cancelled initial decode");
            pad_release_tx.send(()).unwrap();
            pump_pad_load(&mut studio, &ctx, |studio| {
                studio.library.pad_load.pending.is_none()
            });
            assert_eq!(
                studio.project, after_edit,
                "manual edit must survive coalesced stale decode"
            );
            assert_eq!(pad_sample(&studio, track, 3), Some(m_ref));
            assert!(
                studio
                    .status
                    .contains("pad unchanged: target changed while loading"),
                "{}",
                studio.status
            );
            let _ = fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn coalesced_pad_selection_follows_latest_gesture() {
        let ctx = eg_test_context();
        let a_ref = |dir: &Path| SampleRef::File {
            path: dir.join("select-a.wav"),
        };

        // Direct Library load (select_pad=false) first: user then selects A4
        // before the identical OS drop coalesces on A3.
        {
            let (mut studio, track, dir) = drum_rack_studio("coalesce-select-direct-first");
            let a = dir.join("select-a.wav");
            write_test_wav(&a, 2_400, 48_000);
            prepare_pad_drop_ui(&mut studio, track);
            let (pad_worker, pad_entered_rx, pad_release_tx) = blocked_pad_worker();
            studio.library.pad_load.worker = Some(pad_worker);
            let (entered_rx, release_tx) = inject_blocked_drop_classifier(&mut studio);
            let a_ref = a_ref(&dir);
            let os_label = a_ref.label();
            assert!(matches!(
                studio.request_pad_sample_swap(
                    track,
                    daw_core::drum_rack::DrumBank::A,
                    3,
                    a_ref.clone(),
                    false,
                ),
                PadSwapOutcome::Pending
            ));
            pad_entered_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("direct A decoder entered");
            studio.drum_ui.selected_pad = 4;
            send_drop_at(&mut studio, &ctx, Pos2::new(30.0, 20.0), a.clone());
            assert_eq!(entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(), a);
            release_tx.send(()).unwrap();
            wait_drop_classifier_idle(&mut studio, &ctx);
            assert!(
                studio
                    .library
                    .pad_load
                    .pending
                    .as_ref()
                    .is_some_and(|p| p.select_pad),
                "OS drop selection flag must survive coalescing"
            );
            pad_release_tx.send(()).unwrap();
            pad_entered_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("fresh OS-selected A decoder entered after cancelled direct decode");
            pad_release_tx.send(()).unwrap();
            pump_pad_load(&mut studio, &ctx, |studio| {
                pad_sample(studio, track, 3) == Some(a_ref.clone())
                    && studio.library.pad_load.pending.is_none()
            });
            assert_eq!(
                studio.drum_ui.selected_pad, 3,
                "coalesced OS drop selects pad A3"
            );
            assert!(
                studio.status.contains(&format!(
                    "pad 04 now plays {os_label} · undo restores the previous sample"
                )),
                "OS-latest coalescing completion copy: {}",
                studio.status
            );
            assert!(
                !studio.status.contains("hot-swapped pad"),
                "{}",
                studio.status
            );
            let _ = fs::remove_dir_all(dir);
        }

        // OS drop first (select_pad=true), user selects A4, then an identical
        // newer direct reload coalesces; the latest gesture does not select
        // the pad, so delayed navigation to A3 must not occur.
        {
            let (mut studio, track, dir) = drum_rack_studio("coalesce-select-os-first");
            let a = dir.join("select-a.wav");
            write_test_wav(&a, 2_400, 48_000);
            prepare_pad_drop_ui(&mut studio, track);
            let (pad_worker, pad_entered_rx, pad_release_tx) = blocked_pad_worker();
            studio.library.pad_load.worker = Some(pad_worker);
            let (entered_rx, release_tx) = inject_blocked_drop_classifier(&mut studio);
            send_drop_at(&mut studio, &ctx, Pos2::new(30.0, 20.0), a.clone());
            assert_eq!(entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(), a);
            release_tx.send(()).unwrap();
            wait_drop_classifier_idle(&mut studio, &ctx);
            pad_entered_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("OS A decoder entered");
            studio.drum_ui.selected_pad = 4;
            let a_ref = a_ref(&dir);
            let unarmed_label = a_ref.label();
            assert!(matches!(
                studio.request_pad_sample_swap(
                    track,
                    daw_core::drum_rack::DrumBank::A,
                    3,
                    a_ref.clone(),
                    false,
                ),
                PadSwapOutcome::Pending
            ));
            assert!(
                studio
                    .library
                    .pad_load
                    .pending
                    .as_ref()
                    .is_some_and(|p| !p.select_pad),
                "newer direct load's non-selecting policy must clear older OS selection intent"
            );
            pad_release_tx.send(()).unwrap();
            pad_entered_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("fresh coalesced A decoder entered after cancelled OS decode");
            pad_release_tx.send(()).unwrap();
            pump_pad_load(&mut studio, &ctx, |studio| {
                pad_sample(studio, track, 3) == Some(a_ref.clone())
                    && studio.library.pad_load.pending.is_none()
            });
            assert_eq!(
                studio.drum_ui.selected_pad, 4,
                "newer Library activation preserves the user's A4 selection"
            );
            assert!(
                studio
                    .status
                    .contains("loaded into pad 04 · undo restores the previous sample"),
                "unarmed-Library-latest coalescing completion copy: {}",
                studio.status
            );
            assert!(
                !studio.status.contains("hot-swapped pad"),
                "{}",
                studio.status
            );
            assert!(!studio.status.contains(&unarmed_label), "{}", studio.status);
            let _ = fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn deferred_direct_pad_load_behind_os_classifiers_lets_newest_os_drop_win() {
        let ctx = eg_test_context();
        let a_ref = |dir: &Path| SampleRef::File {
            path: dir.join("timing-a.wav"),
        };
        let b_ref = |dir: &Path| SampleRef::File {
            path: dir.join("timing-b.wav"),
        };

        // Production poll order: poll_pad_swap sees the completed direct
        // Library decode, but newer admitted OS pad gestures defer its commit
        // until classification resolves.
        {
            let (mut studio, track, dir) = drum_rack_studio("timing-commit-before-classify");
            let a = dir.join("timing-a.wav");
            let b = dir.join("timing-b.wav");
            write_test_wav(&a, 2_400, 48_000);
            write_test_wav(&b, 2_400, 48_000);
            prepare_pad_drop_ui(&mut studio, track);
            let (pad_worker, pad_entered_rx, pad_release_tx, pad_done_rx) = barrier_pad_worker();
            studio.library.pad_load.worker = Some(pad_worker);
            let (entered_rx, release_tx) = inject_blocked_drop_classifier(&mut studio);
            let a_ref = a_ref(&dir);
            let b_ref = b_ref(&dir);
            assert!(matches!(
                studio.request_pad_sample_swap(
                    track,
                    daw_core::drum_rack::DrumBank::A,
                    3,
                    a_ref.clone(),
                    false,
                ),
                PadSwapOutcome::Pending
            ));
            pad_entered_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("direct A decoder entered");
            studio.drum_ui.selected_pad = 4;
            send_drop_at(&mut studio, &ctx, Pos2::new(30.0, 20.0), a.clone());
            assert_eq!(entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(), a);
            send_drop_at(&mut studio, &ctx, Pos2::new(30.0, 20.0), b.clone());
            assert_eq!(
                studio.library.pad_load.drop_classify.outstanding, 2,
                "both OS drops wait behind the blocked classifier"
            );
            // Release only the direct decoder; classifiers remain blocked.
            pad_release_tx.send(()).unwrap();
            pad_done_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("direct A decode result delivered while classifiers held");
            studio.poll_factory(&ctx);
            assert_eq!(
                studio
                    .library
                    .pad_load
                    .pending
                    .as_ref()
                    .map(|pending| pending.sample.clone()),
                Some(a_ref.clone()),
                "direct A stays pending while newer OS gestures classify"
            );
            assert_eq!(
                pad_sample(&studio, track, 3),
                Some(SampleRef::File {
                    path: dir.join("old-kick.wav")
                }),
                "direct A must not commit ahead of admitted newer OS gestures"
            );
            assert_eq!(studio.library.pad_load.drop_classify.outstanding, 2);

            // Release OS A classification; worker then blocks entering B.
            release_tx.send(()).unwrap();
            assert_eq!(entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(), b);
            wait_drop_classifier_outstanding(&mut studio, &ctx, 1);
            assert_eq!(
                studio
                    .library
                    .pad_load
                    .pending
                    .as_ref()
                    .map(|pending| pending.sample.clone()),
                Some(a_ref.clone()),
                "OS A coalesces with deferred direct A pending"
            );
            assert!(
                studio
                    .library
                    .pad_load
                    .pending
                    .as_ref()
                    .is_some_and(|p| p.latest_from_drop),
                "OS A becomes the latest intent source"
            );
            pad_entered_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("fresh OS A decoder entered");
            release_tx.send(()).unwrap();
            wait_drop_classifier_idle(&mut studio, &ctx);
            assert_eq!(
                studio
                    .library
                    .pad_load
                    .pending
                    .as_ref()
                    .map(|pending| pending.sample.clone()),
                Some(b_ref.clone()),
                "newest OS B replaces coalesced A pending"
            );
            pad_release_tx.send(()).unwrap();
            pad_entered_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("B decoder entered after cancelled OS A decode returned");
            pad_release_tx.send(()).unwrap();
            pump_pad_load(&mut studio, &ctx, |studio| {
                pad_sample(studio, track, 3) == Some(b_ref.clone())
                    && studio.library.pad_load.pending.is_none()
            });
            assert_eq!(pad_sample(&studio, track, 3), Some(b_ref));
            assert_eq!(studio.drum_ui.selected_pad, 3, "OS B selects pad A3");
            let _ = fs::remove_dir_all(dir);
        }

        // Classifier-first schedule: OS A coalesces while direct A is still
        // blocked, then newest OS B replaces the pending slot.
        {
            let (mut studio, track, dir) = drum_rack_studio("timing-classify-before-commit");
            let a = dir.join("timing-a.wav");
            let b = dir.join("timing-b.wav");
            write_test_wav(&a, 2_400, 48_000);
            write_test_wav(&b, 2_400, 48_000);
            prepare_pad_drop_ui(&mut studio, track);
            let (pad_worker, pad_entered_rx, pad_release_tx) = blocked_pad_worker();
            studio.library.pad_load.worker = Some(pad_worker);
            let (entered_rx, release_tx) = inject_blocked_drop_classifier(&mut studio);
            let a_ref = a_ref(&dir);
            let b_ref = b_ref(&dir);
            assert!(matches!(
                studio.request_pad_sample_swap(
                    track,
                    daw_core::drum_rack::DrumBank::A,
                    3,
                    a_ref.clone(),
                    false,
                ),
                PadSwapOutcome::Pending
            ));
            pad_entered_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("direct A decoder entered");
            send_drop_at(&mut studio, &ctx, Pos2::new(30.0, 20.0), a.clone());
            assert_eq!(entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(), a);
            send_drop_at(&mut studio, &ctx, Pos2::new(30.0, 20.0), b.clone());
            release_tx.send(()).unwrap();
            assert_eq!(entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(), b);
            wait_drop_classifier_outstanding(&mut studio, &ctx, 1);
            assert_eq!(
                studio
                    .library
                    .pad_load
                    .pending
                    .as_ref()
                    .map(|pending| pending.sample.clone()),
                Some(a_ref.clone()),
                "OS A coalesces into blocked direct A pending"
            );
            release_tx.send(()).unwrap();
            wait_drop_classifier_idle(&mut studio, &ctx);
            assert_eq!(
                studio
                    .library
                    .pad_load
                    .pending
                    .as_ref()
                    .map(|pending| pending.sample.clone()),
                Some(b_ref.clone()),
                "newest OS B replaces coalesced pending"
            );
            pad_release_tx.send(()).unwrap();
            pad_entered_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("B decoder entered after cancelled direct A decode returned");
            pad_release_tx.send(()).unwrap();
            pump_pad_load(&mut studio, &ctx, |studio| {
                pad_sample(studio, track, 3) == Some(b_ref.clone())
                    && studio.library.pad_load.pending.is_none()
            });
            assert_eq!(pad_sample(&studio, track, 3), Some(b_ref));
            let _ = fs::remove_dir_all(dir);
        }

        // Independent manual edit after an admitted OS drop rejects that
        // drop even when its classifier was already in flight.
        {
            let (mut studio, track, dir) = drum_rack_studio("timing-manual-protection");
            let a = dir.join("timing-a.wav");
            let b = dir.join("timing-b.wav");
            let m = dir.join("timing-m.wav");
            write_test_wav(&a, 2_400, 48_000);
            write_test_wav(&b, 2_400, 48_000);
            write_test_wav(&m, 2_400, 48_000);
            prepare_pad_drop_ui(&mut studio, track);
            let (pad_worker, pad_entered_rx, pad_release_tx) = blocked_pad_worker();
            studio.library.pad_load.worker = Some(pad_worker);
            let (entered_rx, release_tx) = inject_blocked_drop_classifier(&mut studio);
            let a_ref = a_ref(&dir);
            assert!(matches!(
                studio.request_pad_sample_swap(
                    track,
                    daw_core::drum_rack::DrumBank::A,
                    3,
                    a_ref.clone(),
                    false,
                ),
                PadSwapOutcome::Pending
            ));
            pad_entered_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("direct A decoder entered");
            pad_release_tx.send(()).unwrap();
            pump_until(&mut studio, &ctx, "direct A commit", |studio| {
                pad_sample(studio, track, 3) == Some(a_ref.clone())
                    && studio.library.pad_load.pending.is_none()
            });
            // Admit two OS drops; their metadata stays blocked.
            send_drop_at(&mut studio, &ctx, Pos2::new(30.0, 20.0), a.clone());
            assert_eq!(entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(), a);
            send_drop_at(&mut studio, &ctx, Pos2::new(30.0, 20.0), b.clone());
            let m_ref = SampleRef::File { path: m };
            studio.edit_drum_rack(track, true, |rack| {
                if let Some(slot) = rack.pad_mut(daw_core::drum_rack::DrumBank::A, 3) {
                    slot.sample = Some(m_ref.clone());
                }
            });
            studio.soundfont_rebuild_pending = false;
            studio.poll_factory(&ctx);
            let after_edit = studio.project.clone();
            release_tx.send(()).unwrap();
            assert_eq!(entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(), b);
            wait_drop_classifier_outstanding(&mut studio, &ctx, 1);
            release_tx.send(()).unwrap();
            pump_os_drop(&mut studio, &ctx, os_drop_idle);
            assert_eq!(
                studio.project, after_edit,
                "manual edit must survive older OS drops"
            );
            assert_eq!(pad_sample(&studio, track, 3), Some(m_ref));
            assert!(studio.library.pad_load.pending.is_none());
            let _ = fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn older_os_drop_cannot_overwrite_newer_library_reload_noop_or_pending() {
        let ctx = eg_test_context();
        let x_ref = |dir: &Path| SampleRef::File {
            path: dir.join("reload-x.wav"),
        };
        let setup_pad_x = |studio: &mut Studio, track: u64, x_ref: &SampleRef| {
            prepare_pad_drop_ui(studio, track);
            studio.edit_drum_rack(track, true, |rack| {
                rack.kit = None;
                if let Some(slot) = rack.pad_mut(daw_core::drum_rack::DrumBank::A, 3) {
                    slot.sample = Some(x_ref.clone());
                }
            });
            studio.soundfont_rebuild_pending = false;
            observe_swap(studio);
        };

        // Schedule 1: newer Library X is still pending when older OS Y
        // reaches dispatch; the pending sequence guard rejects Y.
        {
            let (mut studio, track, dir) = drum_rack_studio("reload-pending-other");
            let x = dir.join("reload-x.wav");
            let y = dir.join("reload-y.wav");
            write_test_wav(&x, 2_400, 48_000);
            write_test_wav(&y, 2_400, 48_000);
            let x_ref = x_ref(&dir);
            setup_pad_x(&mut studio, track, &x_ref);
            let (pad_worker, pad_entered_rx, pad_release_tx) = blocked_pad_worker();
            studio.library.pad_load.worker = Some(pad_worker);
            let (entered_rx, release_tx) = inject_blocked_drop_classifier(&mut studio);
            send_drop_at(&mut studio, &ctx, Pos2::new(30.0, 20.0), y.clone());
            assert_eq!(entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(), y);
            assert!(matches!(
                studio.request_pad_sample_swap(
                    track,
                    daw_core::drum_rack::DrumBank::A,
                    3,
                    x_ref.clone(),
                    false,
                ),
                PadSwapOutcome::Pending
            ));
            pad_entered_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("newer Library X decoder entered");
            release_tx.send(()).unwrap();
            wait_drop_classifier_idle(&mut studio, &ctx);
            assert_eq!(
                studio
                    .library
                    .pad_load
                    .pending
                    .as_ref()
                    .map(|pending| pending.sample.clone()),
                Some(x_ref.clone()),
                "older OS Y must not replace newer pending Library X"
            );
            assert_eq!(pad_sample(&studio, track, 3), Some(x_ref.clone()));
            assert!(
                studio.status.contains("newer pad edit is pending"),
                "{}",
                studio.status
            );
            pad_release_tx.send(()).unwrap();
            pump_pad_load(&mut studio, &ctx, |studio| {
                studio.library.pad_load.pending.is_none()
            });
            assert_eq!(pad_sample(&studio, track, 3), Some(x_ref));
            let _ = fs::remove_dir_all(dir);
        }

        // Schedule 2: identical Library reload X commits first with no visible
        // state change; the older OS Y classifier must still be rejected by
        // the tracked managed gesture intent.
        {
            let (mut studio, track, dir) = drum_rack_studio("reload-commit-other");
            let x = dir.join("reload-x.wav");
            let y = dir.join("reload-y.wav");
            write_test_wav(&x, 2_400, 48_000);
            write_test_wav(&y, 2_400, 48_000);
            let x_ref = x_ref(&dir);
            setup_pad_x(&mut studio, track, &x_ref);
            let (pad_worker, pad_entered_rx, pad_release_tx) = blocked_pad_worker();
            studio.library.pad_load.worker = Some(pad_worker);
            let (entered_rx, release_tx) = inject_blocked_drop_classifier(&mut studio);
            send_drop_at(&mut studio, &ctx, Pos2::new(30.0, 20.0), y.clone());
            assert_eq!(entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(), y);
            assert!(matches!(
                studio.request_pad_sample_swap(
                    track,
                    daw_core::drum_rack::DrumBank::A,
                    3,
                    x_ref.clone(),
                    false,
                ),
                PadSwapOutcome::Pending
            ));
            pad_entered_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("newer Library X decoder entered");
            pad_release_tx.send(()).unwrap();
            pump_pad_load(&mut studio, &ctx, |studio| {
                pad_sample(studio, track, 3) == Some(x_ref.clone())
                    && studio.library.pad_load.pending.is_none()
            });
            let after_reload = studio.project.clone();
            release_tx.send(()).unwrap();
            wait_drop_classifier_idle(&mut studio, &ctx);
            assert_eq!(
                studio.project, after_reload,
                "older OS Y must not overwrite the later no-op Library reload X"
            );
            assert_eq!(pad_sample(&studio, track, 3), Some(x_ref));
            assert!(
                studio.library.pad_load.pending.is_none(),
                "older OS Y must not start a pending load after newer Library reload X"
            );
            assert!(
                studio.status.contains("newer pad edit was already applied"),
                "{}",
                studio.status
            );
            let _ = fs::remove_dir_all(dir);
        }

        // Independent manual edit after the no-op reload stays protected.
        {
            let (mut studio, track, dir) = drum_rack_studio("reload-manual-protection");
            let x = dir.join("reload-x.wav");
            let y = dir.join("reload-y.wav");
            let m = dir.join("reload-m.wav");
            write_test_wav(&x, 2_400, 48_000);
            write_test_wav(&y, 2_400, 48_000);
            write_test_wav(&m, 2_400, 48_000);
            let x_ref = x_ref(&dir);
            setup_pad_x(&mut studio, track, &x_ref);
            let (pad_worker, pad_entered_rx, pad_release_tx) = blocked_pad_worker();
            studio.library.pad_load.worker = Some(pad_worker);
            let (entered_rx, release_tx) = inject_blocked_drop_classifier(&mut studio);
            send_drop_at(&mut studio, &ctx, Pos2::new(30.0, 20.0), y.clone());
            assert_eq!(entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(), y);
            assert!(matches!(
                studio.request_pad_sample_swap(
                    track,
                    daw_core::drum_rack::DrumBank::A,
                    3,
                    x_ref.clone(),
                    false,
                ),
                PadSwapOutcome::Pending
            ));
            pad_entered_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("reload X decoder entered");
            pad_release_tx.send(()).unwrap();
            pump_pad_load(&mut studio, &ctx, |studio| {
                pad_sample(studio, track, 3) == Some(x_ref.clone())
                    && studio.library.pad_load.pending.is_none()
            });
            let m_ref = SampleRef::File { path: m };
            studio.edit_drum_rack(track, true, |rack| {
                if let Some(slot) = rack.pad_mut(daw_core::drum_rack::DrumBank::A, 3) {
                    slot.sample = Some(m_ref.clone());
                }
            });
            studio.soundfont_rebuild_pending = false;
            studio.poll_factory(&ctx);
            let after_edit = studio.project.clone();
            release_tx.send(()).unwrap();
            wait_drop_classifier_idle(&mut studio, &ctx);
            assert_eq!(
                studio.project, after_edit,
                "manual edit must survive older OS Y"
            );
            assert_eq!(pad_sample(&studio, track, 3), Some(m_ref));
            assert!(studio.library.pad_load.pending.is_none());
            let _ = fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn coalescing_requires_compatible_epoch_for_stale_os_gesture() {
        let ctx = eg_test_context();

        // Stale OS gesture on A3 at X; observed X->M->X via real Undo; later
        // armed Library load of the same A with select_pad=false must not
        // revive the stale OS gesture's selection/provenance.
        {
            let (mut studio, track, dir) = drum_rack_studio("b3-stale-coalesce");
            let x = dir.join("stale-x.wav");
            let a = dir.join("stale-a.wav");
            let m = dir.join("stale-m.wav");
            write_test_wav(&x, 2_400, 48_000);
            write_test_wav(&a, 2_400, 48_000);
            write_test_wav(&m, 2_400, 48_000);
            prepare_pad_drop_ui(&mut studio, track);
            let x_ref = SampleRef::File { path: x.clone() };
            studio.edit_drum_rack(track, true, |rack| {
                rack.kit = None;
                if let Some(slot) = rack.pad_mut(daw_core::drum_rack::DrumBank::A, 3) {
                    slot.sample = Some(x_ref.clone());
                }
            });
            studio.soundfont_rebuild_pending = false;
            observe_swap(&mut studio);
            let (pad_worker, pad_entered_rx, pad_release_tx) = blocked_pad_worker();
            studio.library.pad_load.worker = Some(pad_worker);
            let (entered_rx, release_tx) = inject_blocked_drop_classifier(&mut studio);
            let a_ref = SampleRef::File { path: a.clone() };
            send_drop_at(&mut studio, &ctx, Pos2::new(30.0, 20.0), a.clone());
            assert_eq!(entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(), a);
            release_tx.send(()).unwrap();
            wait_drop_classifier_idle(&mut studio, &ctx);
            pad_entered_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("OS A decoder entered");
            assert!(
                studio
                    .library
                    .pad_load
                    .pending
                    .as_ref()
                    .is_some_and(|pending| pending.from_drop && pending.select_pad)
            );

            let m_ref = SampleRef::File { path: m };
            studio.edit_drum_rack(track, true, |rack| {
                if let Some(slot) = rack.pad_mut(daw_core::drum_rack::DrumBank::A, 3) {
                    slot.sample = Some(m_ref.clone());
                }
            });
            studio.soundfont_rebuild_pending = false;
            studio.poll_factory(&ctx);
            assert_eq!(pad_sample(&studio, track, 3), Some(m_ref));
            observe_swap(&mut studio);
            studio.history_step(false);
            assert_eq!(pad_sample(&studio, track, 3), Some(x_ref.clone()));
            studio.poll_factory(&ctx);

            studio.drum_ui.selected_pad = 4;
            studio.library.hot_swap = Some(HotSwapTarget::Pad {
                track,
                bank: daw_core::drum_rack::DrumBank::A,
                pad: 3,
            });
            assert!(studio.apply_hot_swap_item(&LibraryItem::Sample(a.clone())));
            let pending = studio
                .library
                .pad_load
                .pending
                .as_ref()
                .expect("fresh Library pending");
            assert!(
                !pending.select_pad,
                "stale OS selection must not transfer across epochs"
            );
            assert!(
                !pending.from_drop,
                "fresh Library load must not inherit stale OS provenance"
            );
            assert_eq!(pending.sample, a_ref);
            pad_release_tx.send(()).unwrap();
            pad_entered_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("fresh Library A decoder entered after cancelled OS decode");
            pad_release_tx.send(()).unwrap();
            pump_pad_load(&mut studio, &ctx, |studio| {
                pad_sample(studio, track, 3) == Some(a_ref.clone())
                    && studio.library.pad_load.pending.is_none()
            });
            assert_eq!(studio.drum_ui.selected_pad, 4);
            assert!(
                studio.status.contains("hot-swapped pad 04"),
                "{}",
                studio.status
            );
            let _ = fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn fresh_activation_revalidates_started_pad_decode() {
        let ctx = eg_test_context();
        // Post-open/post-decode barrier: first decode already holds old bytes
        // when the file is removed; fresh activation must revalidate rather
        // than reusing that started decode.
        let (mut studio, track, dir) = drum_rack_studio("b3-post-open");
        let path = dir.join("race.wav");
        write_test_wav(&path, 2_400, 48_000);
        prepare_pad_drop_ui(&mut studio, track);
        let sample_ref = SampleRef::File { path: path.clone() };
        let (entered_tx, entered_rx) = std::sync::mpsc::channel::<()>();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let first_flag = Arc::new(PadAtomicBool::new(true));
        let (worker, _stats) = PadLoadWorker::spawn_with(move |job| {
            execute_pad_load_job_with(job, |sample, rate| {
                let decoded = load_native_sample(sample, rate);
                if first_flag.swap(false, Ordering::AcqRel) {
                    let _ = entered_tx.send(());
                    let _ = release_rx.recv();
                }
                decoded
            })
        })
        .unwrap();
        studio.library.pad_load.worker = Some(worker);
        assert!(matches!(
            studio.request_pad_sample_swap(
                track,
                daw_core::drum_rack::DrumBank::A,
                3,
                sample_ref.clone(),
                false,
            ),
            PadSwapOutcome::Pending
        ));
        entered_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("old file was opened and decoded before the barrier");
        fs::remove_file(&path).unwrap();
        assert!(matches!(
            studio.request_pad_sample_swap(
                track,
                daw_core::drum_rack::DrumBank::A,
                3,
                sample_ref.clone(),
                false,
            ),
            PadSwapOutcome::Pending
        ));
        let before = studio.project.clone();
        release_tx.send(()).unwrap();
        pump_pad_load(&mut studio, &ctx, |studio| {
            studio.library.pad_load.pending.is_none()
        });
        assert_eq!(
            studio.project, before,
            "fresh activation must not commit bytes decoded before file removal"
        );
        assert_eq!(
            pad_sample(&studio, track, 3),
            Some(SampleRef::File {
                path: dir.join("old-kick.wav")
            })
        );
        assert!(
            studio.status.contains("pad unchanged: file missing"),
            "{}",
            studio.status
        );
        assert!(!studio.dirty && !studio.soundfont_rebuild_pending);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn queued_not_started_compatible_coalescing_keeps_effects_and_selection() {
        let ctx = eg_test_context();
        let (mut studio, track, dir) = drum_rack_studio("b3-queued-coalesce");
        let a = dir.join("queued-a.wav");
        let dummy = dir.join("queued-dummy.wav");
        write_test_wav(&a, 2_400, 48_000);
        write_test_wav(&dummy, 2_400, 48_000);
        prepare_pad_drop_ui(&mut studio, track);
        let (pad_worker, pad_entered_rx, pad_release_tx) = blocked_pad_worker();
        studio.library.pad_load.worker = Some(pad_worker);
        let (entered_rx, release_tx) = inject_blocked_drop_classifier(&mut studio);
        // Dummy decode holds the worker, so the next A request stays queued
        // and not started.
        assert!(matches!(
            studio.request_pad_sample_swap(
                track,
                daw_core::drum_rack::DrumBank::A,
                5,
                SampleRef::File { path: dummy },
                false,
            ),
            PadSwapOutcome::Pending
        ));
        pad_entered_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("dummy pad decoder entered");
        let a_ref = SampleRef::File { path: a.clone() };
        assert!(matches!(
            studio.request_pad_sample_swap(
                track,
                daw_core::drum_rack::DrumBank::A,
                3,
                a_ref.clone(),
                false,
            ),
            PadSwapOutcome::Pending
        ));
        studio.drum_ui.selected_pad = 4;
        send_drop_at(&mut studio, &ctx, Pos2::new(30.0, 20.0), a.clone());
        assert_eq!(entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(), a);
        release_tx.send(()).unwrap();
        wait_drop_classifier_idle(&mut studio, &ctx);
        assert!(
            studio
                .library
                .pad_load
                .pending
                .as_ref()
                .is_some_and(|p| p.select_pad)
        );
        pad_release_tx.send(()).unwrap();
        pad_entered_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("queued A decoder entered after dummy canceled");
        pad_release_tx.send(()).unwrap();
        pump_pad_load(&mut studio, &ctx, |studio| {
            pad_sample(studio, track, 3) == Some(a_ref.clone())
                && studio.library.pad_load.pending.is_none()
        });
        assert_eq!(studio.drum_ui.selected_pad, 3);
        let queued_label = a_ref.label();
        assert!(
            studio.status.contains(&format!(
                "pad 04 now plays {queued_label} · undo restores the previous sample"
            )),
            "queued OS-latest coalescing completion copy: {}",
            studio.status
        );
        assert!(
            !studio.status.contains("hot-swapped pad"),
            "{}",
            studio.status
        );
        assert_eq!(
            pad_sample(&studio, track, 5),
            Some(SampleRef::File {
                path: dir.join("old-hit.wav")
            })
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn delayed_os_selection_stays_scoped_across_bank_track_and_mixed_pads() {
        let ctx = eg_test_context();
        let a_ref = |dir: &Path| SampleRef::File {
            path: dir.join("scope-a.wav"),
        };

        // Bank switch: delayed OS selection for A3 must not overwrite B's
        // selected pad after the user moves to bank B.
        {
            let (mut studio, track, dir) = drum_rack_studio("b3-scope-bank");
            let a = dir.join("scope-a.wav");
            write_test_wav(&a, 2_400, 48_000);
            prepare_pad_drop_ui(&mut studio, track);
            let (pad_worker, pad_entered_rx, pad_release_tx) = blocked_pad_worker();
            studio.library.pad_load.worker = Some(pad_worker);
            let (entered_rx, release_tx) = inject_blocked_drop_classifier(&mut studio);
            let a_ref = a_ref(&dir);
            send_drop_at(&mut studio, &ctx, Pos2::new(30.0, 20.0), a.clone());
            assert_eq!(entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(), a);
            release_tx.send(()).unwrap();
            wait_drop_classifier_idle(&mut studio, &ctx);
            pad_entered_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("A bank A3 decoder entered");
            studio.drum_ui.bank = daw_core::drum_rack::DrumBank::B;
            studio.drum_ui.selected_pad = 4;
            pad_release_tx.send(()).unwrap();
            pump_pad_load(&mut studio, &ctx, |studio| {
                pad_sample_in_bank(studio, track, daw_core::drum_rack::DrumBank::A, 3)
                    == Some(a_ref.clone())
                    && studio.library.pad_load.pending.is_none()
            });
            assert_eq!(studio.drum_ui.bank, daw_core::drum_rack::DrumBank::B);
            assert_eq!(studio.drum_ui.selected_pad, 4);
            assert_eq!(
                pad_sample_in_bank(&studio, track, daw_core::drum_rack::DrumBank::A, 3),
                Some(a_ref)
            );
            let _ = fs::remove_dir_all(dir);
        }

        // Track switch: delayed OS selection on rack 1 must not change the
        // selected pad while the user is on rack 2.
        {
            let (mut studio, track, dir) = drum_rack_studio("b3-scope-track");
            let a = dir.join("scope-a.wav");
            write_test_wav(&a, 2_400, 48_000);
            studio.add_midi_track();
            let second = studio.selected_track.expect("second midi track");
            assert_ne!(second, track);
            studio.load_native_device(Some(second), DRUM_RACK_BANK);
            studio.selected_track = Some(track);
            prepare_pad_drop_ui(&mut studio, track);
            let (pad_worker, pad_entered_rx, pad_release_tx) = blocked_pad_worker();
            studio.library.pad_load.worker = Some(pad_worker);
            let (entered_rx, release_tx) = inject_blocked_drop_classifier(&mut studio);
            let a_ref = a_ref(&dir);
            send_drop_at(&mut studio, &ctx, Pos2::new(30.0, 20.0), a.clone());
            assert_eq!(entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(), a);
            release_tx.send(()).unwrap();
            wait_drop_classifier_idle(&mut studio, &ctx);
            pad_entered_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("A first-rack A3 decoder entered");
            studio.selected_track = Some(second);
            studio.drum_ui.track = Some(second);
            studio.drum_ui.bank = daw_core::drum_rack::DrumBank::A;
            studio.drum_ui.selected_pad = 4;
            pad_release_tx.send(()).unwrap();
            pump_pad_load(&mut studio, &ctx, |studio| {
                pad_sample_in_bank(studio, track, daw_core::drum_rack::DrumBank::A, 3)
                    == Some(a_ref.clone())
                    && studio.library.pad_load.pending.is_none()
            });
            assert_eq!(studio.selected_track, Some(second));
            assert_eq!(studio.drum_ui.track, Some(second));
            assert_eq!(studio.drum_ui.selected_pad, 4);
            assert_eq!(
                pad_sample_in_bank(&studio, track, daw_core::drum_rack::DrumBank::A, 3),
                Some(a_ref.clone())
            );
            assert_ne!(
                pad_sample_in_bank(&studio, second, daw_core::drum_rack::DrumBank::A, 3),
                Some(a_ref)
            );
            let _ = fs::remove_dir_all(dir);
        }

        // Mixed A3/A4 timing: B on A4 replaces pending A on A3 while the A
        // decode is stalled; B lands on A4, A3 keeps its old sample, and
        // selection follows B's target pad.
        {
            let (mut studio, track, dir) = drum_rack_studio("b3-scope-mixed");
            let a = dir.join("scope-a.wav");
            let b = dir.join("scope-b.wav");
            write_test_wav(&a, 2_400, 48_000);
            write_test_wav(&b, 2_400, 48_000);
            prepare_pad_drop_ui(&mut studio, track);
            studio.drum_ui.set_test_pad_rect(
                4,
                Rect::from_min_size(Pos2::new(80.0, 10.0), Vec2::new(60.0, 30.0)),
            );
            let (pad_worker, pad_entered_rx, pad_release_tx) = blocked_pad_worker();
            studio.library.pad_load.worker = Some(pad_worker);
            let (entered_rx, release_tx) = inject_blocked_drop_classifier(&mut studio);
            let b_ref = SampleRef::File { path: b.clone() };
            send_drop_at(&mut studio, &ctx, Pos2::new(30.0, 20.0), a.clone());
            assert_eq!(entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(), a);
            release_tx.send(()).unwrap();
            wait_drop_classifier_idle(&mut studio, &ctx);
            pad_entered_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("A3 decoder entered");
            send_drop_at(&mut studio, &ctx, Pos2::new(100.0, 20.0), b.clone());
            assert_eq!(entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(), b);
            release_tx.send(()).unwrap();
            wait_drop_classifier_idle(&mut studio, &ctx);
            assert_eq!(
                studio
                    .library
                    .pad_load
                    .pending
                    .as_ref()
                    .map(|pending| pending.sample.clone()),
                Some(b_ref.clone())
            );
            pad_release_tx.send(()).unwrap();
            pad_entered_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("B A4 decoder entered after cancelled A3 decode returned");
            pad_release_tx.send(()).unwrap();
            pump_pad_load(&mut studio, &ctx, |studio| {
                pad_sample_in_bank(studio, track, daw_core::drum_rack::DrumBank::A, 4)
                    == Some(b_ref.clone())
                    && studio.library.pad_load.pending.is_none()
            });
            assert_eq!(
                pad_sample_in_bank(&studio, track, daw_core::drum_rack::DrumBank::A, 3),
                Some(SampleRef::File {
                    path: dir.join("old-kick.wav")
                })
            );
            assert_eq!(
                pad_sample_in_bank(&studio, track, daw_core::drum_rack::DrumBank::A, 4),
                Some(b_ref)
            );
            assert_eq!(studio.drum_ui.selected_pad, 4);
            let _ = fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn stale_project_classifiers_are_reclaimed_while_global_folders_keep_fifo() {
        let ctx = eg_test_context();
        let dir = std::env::temp_dir().join(format!(
            "rusty-460-b3-classifier-reclaim-{}",
            std::process::id()
        ));
        let config = std::env::temp_dir().join(format!(
            "rusty-460-b3-classifier-config-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_dir_all(&config);
        fs::create_dir_all(dir.join("folder-one")).unwrap();
        fs::create_dir_all(dir.join("folder-two")).unwrap();
        fs::create_dir_all(&config).unwrap();
        let wav = dir.join("reclaim.wav");
        write_test_wav(&wav, 2_400, 48_000);

        // Project-only saturation: 1 active blocked metadata call + 15 queued
        // stale batches across project replacement must not block the new drop.
        {
            let (mut studio, _) = audio_drop_studio(View::Arrangement, false);
            let (entered_rx, release_tx) = inject_blocked_drop_classifier(&mut studio);
            send_drop_at(&mut studio, &ctx, Pos2::new(900.0, 300.0), wav.clone());
            assert_eq!(
                entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
                wav
            );
            for _ in 0..(MAX_OUTSTANDING_DROPS - 1) {
                send_drop_at(&mut studio, &ctx, Pos2::new(900.0, 300.0), wav.clone());
            }
            assert_eq!(
                studio.library.pad_load.drop_classify.outstanding,
                MAX_OUTSTANDING_DROPS
            );
            let mut replacement = studio.project.clone();
            replacement.name = "Reclaimed Project".into();
            studio.install_project_at(None, replacement.clone(), HashMap::new(), Vec::new());
            let before_tracks = studio.project.tracks.len();
            send_drop_at(&mut studio, &ctx, Pos2::new(900.0, 300.0), wav.clone());
            assert_eq!(
                studio.library.pad_load.drop_classify.outstanding, 2,
                "15 stale queued project batches reclaimed; active old + new drop remain"
            );
            assert!(
                !studio.status.contains("too many queued"),
                "{}",
                studio.status
            );
            release_tx.send(()).unwrap();
            assert_eq!(
                entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
                wav
            );
            release_tx.send(()).unwrap();
            pump_os_drop(&mut studio, &ctx, |studio| {
                studio.project.tracks.len() == before_tracks + 1
            });
            assert_eq!(studio.project.tracks.len(), before_tracks + 1);
            assert_eq!(studio.project.tracks[0].clips.len(), 1);
        }

        // Global Library folders stay queued in FIFO order across replacement,
        // ahead of the new project drop; stale project-only batches are reclaimed.
        {
            let (mut studio, _) = audio_drop_studio(View::Arrangement, false);
            studio.settings = AppSettings::load(Some(config.clone()));
            studio.sample_roots.clear();
            studio.rescan_library();
            studio.library.panel = Rect::from_min_size(Pos2::ZERO, Vec2::new(260.0, 600.0));
            let folder_one = dir.join("folder-one");
            let folder_two = dir.join("folder-two");
            let (entered_rx, release_tx) = inject_blocked_drop_classifier(&mut studio);
            send_drop_at(
                &mut studio,
                &ctx,
                Pos2::new(100.0, 100.0),
                folder_one.clone(),
            );
            assert_eq!(
                entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
                folder_one
            );
            send_drop_at(
                &mut studio,
                &ctx,
                Pos2::new(100.0, 100.0),
                folder_two.clone(),
            );
            for _ in 0..14 {
                send_drop_at(&mut studio, &ctx, Pos2::new(900.0, 300.0), wav.clone());
            }
            assert_eq!(
                studio.library.pad_load.drop_classify.outstanding,
                MAX_OUTSTANDING_DROPS
            );
            let mut replacement = studio.project.clone();
            replacement.name = "Folders Kept Project".into();
            studio.install_project_at(None, replacement.clone(), HashMap::new(), Vec::new());
            let before_tracks = studio.project.tracks.len();
            send_drop_at(&mut studio, &ctx, Pos2::new(900.0, 300.0), wav.clone());
            assert_eq!(
                studio.library.pad_load.drop_classify.outstanding, 3,
                "active folder + queued folder + new drop kept; 14 stale project batches reclaimed"
            );
            release_tx.send(()).unwrap();
            assert_eq!(
                entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
                folder_two
            );
            release_tx.send(()).unwrap();
            assert_eq!(
                entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
                wav
            );
            release_tx.send(()).unwrap();
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            loop {
                studio.poll_factory(&ctx);
                studio.pump_library_index();
                if studio.settings.library_places.len() == 2
                    && studio.project.tracks.len() == before_tracks + 1
                    && os_drop_idle(&studio)
                {
                    break;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "reclaimed folders/new drop did not settle; places {:?} tracks {} status {}",
                    studio.settings.library_places,
                    studio.project.tracks.len(),
                    studio.status
                );
                std::thread::sleep(Duration::from_millis(5));
            }
            assert_eq!(studio.settings.library_places, vec![folder_one, folder_two]);
            assert_eq!(studio.project.tracks.len(), before_tracks + 1);
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            while studio.library.pending_saves > 0 && std::time::Instant::now() < deadline {
                studio.pump_library_index();
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        let _ = fs::remove_dir_all(dir);
        let _ = fs::remove_dir_all(config);
    }

    #[test]
    fn identical_pad_reload_refreshes_without_false_undo_and_failed_intent_status_is_requested() {
        let ctx = eg_test_context();
        {
            let (mut studio, track, dir) = drum_rack_studio("b3-noop-reload");
            let x = dir.join("noop-x.wav");
            write_test_wav(&x, 1_200, 48_000);
            prepare_pad_drop_ui(&mut studio, track);
            let x_ref = SampleRef::File { path: x.clone() };
            studio.edit_drum_rack(track, true, |rack| {
                rack.kit = None;
                if let Some(slot) = rack.pad_mut(daw_core::drum_rack::DrumBank::A, 3) {
                    slot.sample = Some(x_ref.clone());
                }
            });
            studio.soundfont_rebuild_pending = false;
            observe_swap(&mut studio);
            let unrelated = SampleRef::File {
                path: dir.join("unrelated-pad5.wav"),
            };
            studio.edit_drum_rack(track, true, |rack| {
                if let Some(slot) = rack.pad_mut(daw_core::drum_rack::DrumBank::A, 5) {
                    slot.sample = Some(unrelated);
                }
            });
            studio.soundfont_rebuild_pending = false;
            observe_swap(&mut studio);
            assert_eq!(studio.history.undo_len(), 2);
            studio.dirty = false;
            studio.soundfont_rebuild_pending = false;

            assert!(matches!(
                studio.request_pad_sample_swap(
                    track,
                    daw_core::drum_rack::DrumBank::A,
                    3,
                    x_ref.clone(),
                    false,
                ),
                PadSwapOutcome::Pending
            ));
            pump_pad_load(&mut studio, &ctx, |studio| {
                studio.library.pad_load.pending.is_none()
            });
            assert_eq!(
                studio.history.undo_len(),
                2,
                "identical reload adds no undo entry"
            );
            assert!(
                !studio.dirty,
                "identical reload must not dirty clean persisted state"
            );
            assert!(
                studio.soundfont_rebuild_pending,
                "audio refresh still asks for rebuild"
            );
            assert_eq!(
                studio.status,
                format!("pad 04 already plays {} · audio refreshed", x_ref.label())
            );
            assert!(!studio.status.contains("undo"));

            // Replacing bytes on disk refreshes the decoded sample while the
            // equal project state still adds no history entry.
            write_test_wav(&x, 2_400, 48_000);
            assert!(matches!(
                studio.request_pad_sample_swap(
                    track,
                    daw_core::drum_rack::DrumBank::A,
                    3,
                    x_ref.clone(),
                    false,
                ),
                PadSwapOutcome::Pending
            ));
            pump_pad_load(&mut studio, &ctx, |studio| {
                studio.library.pad_load.pending.is_none()
            });
            assert_eq!(
                studio
                    .native_samples
                    .ready(&x_ref)
                    .map(|sample| sample.frames.len()),
                Some(2_400),
                "valid audio cache refreshed from replaced file"
            );
            assert_eq!(studio.history.undo_len(), 2);

            // One real Undo still targets the unrelated earlier pad edit.
            studio.history_step(false);
            assert_eq!(pad_sample(&studio, track, 3), Some(x_ref));
            assert_eq!(
                pad_sample(&studio, track, 5),
                Some(SampleRef::File {
                    path: dir.join("old-hit.wav")
                })
            );
            let _ = fs::remove_dir_all(dir);
        }

        // Failed newer intent preserves the intent watermark but must not
        // claim the edit was already applied.
        {
            let (mut studio, track, dir) = drum_rack_studio("b3-failed-intent");
            let x = dir.join("failed-x.wav");
            let y = dir.join("failed-y.wav");
            write_test_wav(&x, 2_400, 48_000);
            write_test_wav(&y, 2_400, 48_000);
            prepare_pad_drop_ui(&mut studio, track);
            let x_ref = SampleRef::File { path: x };
            studio.edit_drum_rack(track, true, |rack| {
                rack.kit = None;
                if let Some(slot) = rack.pad_mut(daw_core::drum_rack::DrumBank::A, 3) {
                    slot.sample = Some(x_ref.clone());
                }
            });
            studio.soundfont_rebuild_pending = false;
            let (pad_worker, pad_entered_rx, pad_release_tx) = blocked_pad_worker();
            studio.library.pad_load.worker = Some(pad_worker);
            let (entered_rx, release_tx) = inject_blocked_drop_classifier(&mut studio);
            send_drop_at(&mut studio, &ctx, Pos2::new(30.0, 20.0), y.clone());
            assert_eq!(entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(), y);
            let missing = dir.join("missing-new.wav");
            assert!(matches!(
                studio.request_pad_sample_swap(
                    track,
                    daw_core::drum_rack::DrumBank::A,
                    3,
                    SampleRef::File { path: missing },
                    false,
                ),
                PadSwapOutcome::Pending
            ));
            pad_entered_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("missing newer decode entered");
            pad_release_tx.send(()).unwrap();
            pump_pad_load(&mut studio, &ctx, |studio| {
                studio.library.pad_load.pending.is_none()
            });
            assert!(
                studio.status.contains("pad unchanged: file missing"),
                "{}",
                studio.status
            );
            release_tx.send(()).unwrap();
            wait_drop_classifier_idle(&mut studio, &ctx);
            assert!(
                studio
                    .status
                    .contains("drop ignored: a newer pad edit was requested"),
                "{}",
                studio.status
            );
            assert!(!studio.status.contains("already applied"));
            assert_eq!(pad_sample(&studio, track, 3), Some(x_ref));
            assert!(studio.library.pad_load.pending.is_none());
            let _ = fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn lineage_retains_are_bounded_and_rejected_submissions_prune() {
        let mut lineage = OsDropLineage::default();
        for track in 0..100u64 {
            let snapshot = AudioDestinationSnapshot::Arrangement {
                clips: vec![(track, 0, 1)],
            };
            lineage.observe_audio(7, track, AudioLineageKind::Arrangement, snapshot);
        }
        assert!(
            lineage.audio.len() <= 32,
            "audio lineage must stay bounded: {}",
            lineage.audio.len()
        );
        for track in 0..100u64 {
            let target = PadSwapTargetState {
                track,
                bank: daw_core::drum_rack::DrumBank::A,
                pad: 0,
                instrument_uid: 1,
                expected_pad: PadSwapPadSnapshot {
                    sample: None,
                    layers: None,
                    region: None,
                    fade_in_ms: 0,
                    fade_out_ms: 0,
                    reversed: false,
                },
            };
            lineage.note_pad_managed_intent(7, &target, track + 1);
        }
        assert!(
            lineage.pad_intents.len() <= 32,
            "pad intent watermark must stay bounded: {}",
            lineage.pad_intents.len()
        );

        let ctx = eg_test_context();
        let (mut studio, track, dir) = drum_rack_studio("b3-rejected-prune");
        prepare_pad_drop_ui(&mut studio, track);
        let bad = dir.join("unsupported-drop.txt");
        fs::write(&bad, b"not audio").unwrap();
        send_drop_at(&mut studio, &ctx, Pos2::new(30.0, 20.0), bad);
        pump_os_drop(&mut studio, &ctx, os_drop_idle);
        assert!(
            studio.library.pad_load.lineage.pads.is_empty(),
            "rejected submission must not retain an uncommitted pad snapshot"
        );
        assert!(
            studio.library.pad_load.lineage.pad_intents.is_empty(),
            "rejected submission must not retain intent watermark"
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn live_pad_lineage_survives_refused_flood_and_pins_release_on_cancel() {
        let ctx = eg_test_context();

        // Direct A3 decode held live; 16 classifier slots saturated; 40
        // distinct-pad drops refused by the bound must not mutate/evict the
        // live A3 epoch, and A3 commits when its decode completes.
        {
            let (mut studio, track, dir) = drum_rack_studio("live-epoch-refused");
            let a = dir.join("live-a.wav");
            let feed = dir.join("live-feed.wav");
            write_test_wav(&a, 2_400, 48_000);
            write_test_wav(&feed, 2_400, 48_000);
            prepare_pad_drop_ui(&mut studio, track);
            for pad in 0..DRUM_PADS {
                studio.drum_ui.set_test_pad_rect(
                    pad,
                    Rect::from_min_size(Pos2::new(pad as f32 * 20.0, 50.0), Vec2::new(15.0, 20.0)),
                );
            }
            let (pad_worker, pad_entered_rx, pad_release_tx) = blocked_pad_worker();
            studio.library.pad_load.worker = Some(pad_worker);
            let (entered_rx, release_tx) = inject_blocked_drop_classifier(&mut studio);
            let a_ref = SampleRef::File { path: a.clone() };
            assert!(matches!(
                studio.request_pad_sample_swap(
                    track,
                    daw_core::drum_rack::DrumBank::A,
                    3,
                    a_ref.clone(),
                    false,
                ),
                PadSwapOutcome::Pending
            ));
            pad_entered_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("direct A3 decoder entered");
            send_drop_at(&mut studio, &ctx, Pos2::new(900.0, 300.0), feed.clone());
            assert_eq!(
                entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
                feed
            );
            for _ in 1..MAX_OUTSTANDING_DROPS {
                send_drop_at(&mut studio, &ctx, Pos2::new(900.0, 300.0), feed.clone());
            }
            assert_eq!(
                studio.library.pad_load.drop_classify.outstanding,
                MAX_OUTSTANDING_DROPS
            );
            for bank in daw_core::drum_rack::DrumBank::ALL {
                studio.drum_ui.bank = bank;
                for pad in 0..10 {
                    let pos = Pos2::new(pad as f32 * 20.0 + 5.0, 55.0);
                    send_drop_at(&mut studio, &ctx, pos, feed.clone());
                    assert_eq!(
                        studio.library.pad_load.drop_classify.outstanding,
                        MAX_OUTSTANDING_DROPS
                    );
                }
            }
            assert!(
                studio.status.contains("too many queued file drops"),
                "{}",
                studio.status
            );
            assert_eq!(
                studio.library.pad_load.lineage.pads.len(),
                1,
                "refused submissions must not add or evict lineage entries"
            );
            assert!(
                studio.library.pad_load.lineage.pads.keys().any(|key| {
                    key.bank == daw_core::drum_rack::DrumBank::A as u8 && key.pad == 3
                })
            );
            pad_release_tx.send(()).unwrap();
            pump_pad_load(&mut studio, &ctx, |studio| {
                pad_sample(studio, track, 3) == Some(a_ref.clone())
                    && studio.library.pad_load.pending.is_none()
            });
            assert_eq!(pad_sample(&studio, track, 3), Some(a_ref));
            drop(release_tx);
            drop(pad_release_tx);
            let _ = fs::remove_dir_all(dir);
        }

        // Admitted stalled OS A3 classifier remains pinned while >32 direct
        // gestures on distinct pads cycle; supersession is then reported by
        // gesture order, not by an evicted baseline snapshot.
        {
            let (mut studio, track, dir) = drum_rack_studio("live-epoch-os-pin");
            let a = dir.join("live-a.wav");
            write_test_wav(&a, 2_400, 48_000);
            prepare_pad_drop_ui(&mut studio, track);
            let (pad_worker, _pad_entered_rx, pad_release_tx) = blocked_pad_worker();
            studio.library.pad_load.worker = Some(pad_worker);
            let (entered_rx, release_tx) = inject_blocked_drop_classifier(&mut studio);
            send_drop_at(&mut studio, &ctx, Pos2::new(30.0, 20.0), a.clone());
            assert_eq!(entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(), a);
            let a_ref = SampleRef::File { path: a };
            let mut issued = 0;
            for bank in daw_core::drum_rack::DrumBank::ALL {
                for pad in 0..10 {
                    if bank == daw_core::drum_rack::DrumBank::A && pad == 3 {
                        continue;
                    }
                    assert!(matches!(
                        studio.request_pad_sample_swap(track, bank, pad, a_ref.clone(), false),
                        PadSwapOutcome::Pending
                    ));
                    issued += 1;
                }
            }
            assert!(issued > 32);
            assert!(
                studio.library.pad_load.lineage.pads.keys().any(|key| {
                    key.bank == daw_core::drum_rack::DrumBank::A as u8 && key.pad == 3
                }),
                "pinned OS A3 epoch must survive >32 other-pad gestures"
            );
            assert!(studio.library.pad_load.lineage.pads.len() <= MAX_LINEAGE_TARGETS);
            release_tx.send(()).unwrap();
            wait_drop_classifier_idle(&mut studio, &ctx);
            assert!(
                studio.status.contains("a newer pad edit is pending"),
                "pinned baseline passes validation and is superseded by newer gesture: {}",
                studio.status
            );
            assert_eq!(
                pad_sample(&studio, track, 3),
                Some(SampleRef::File {
                    path: dir.join("old-kick.wav")
                })
            );
            drop(release_tx);
            drop(pad_release_tx);
            let _ = fs::remove_dir_all(dir);
        }

        // Cancelling a pending pad job releases its pin so the cancelled
        // target can later be evicted under normal bounded memory.
        {
            let (mut studio, track, dir) = drum_rack_studio("live-epoch-cancel");
            let a = dir.join("live-a.wav");
            write_test_wav(&a, 2_400, 48_000);
            prepare_pad_drop_ui(&mut studio, track);
            let (pad_worker, pad_entered_rx, pad_release_tx) = blocked_pad_worker();
            studio.library.pad_load.worker = Some(pad_worker);
            let a_ref = SampleRef::File { path: a };
            assert!(matches!(
                studio.request_pad_sample_swap(
                    track,
                    daw_core::drum_rack::DrumBank::A,
                    3,
                    a_ref.clone(),
                    false,
                ),
                PadSwapOutcome::Pending
            ));
            pad_entered_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("cancelled decode entered");
            assert!(matches!(
                studio.request_pad_sample_swap(
                    track,
                    daw_core::drum_rack::DrumBank::A,
                    4,
                    a_ref.clone(),
                    false,
                ),
                PadSwapOutcome::Pending
            ));
            let mut issued = 0;
            for bank in daw_core::drum_rack::DrumBank::ALL {
                for pad in 0..10 {
                    if (bank == daw_core::drum_rack::DrumBank::A) && (pad == 3 || pad == 4) {
                        continue;
                    }
                    assert!(matches!(
                        studio.request_pad_sample_swap(track, bank, pad, a_ref.clone(), false),
                        PadSwapOutcome::Pending
                    ));
                    issued += 1;
                }
            }
            assert!(issued > 32);
            assert!(
                !studio.library.pad_load.lineage.pads.keys().any(|key| {
                    key.bank == daw_core::drum_rack::DrumBank::A as u8 && key.pad == 3
                }),
                "cancelled pending pad must not stay pinned"
            );
            drop(pad_release_tx);
            let _ = fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn mixed_source_os_and_armed_library_gesture_order_is_consistent() {
        let ctx = eg_test_context();
        for release_a3_first in [true, false] {
            let tag = if release_a3_first {
                "mixed-source-a3-first"
            } else {
                "mixed-source-a4-first"
            };
            let (mut studio, track, dir) = drum_rack_studio(tag);
            let a3 = dir.join("mixed-a3.wav");
            let a4 = dir.join("mixed-a4.wav");
            write_test_wav(&a3, 2_400, 48_000);
            write_test_wav(&a4, 2_400, 48_000);
            prepare_pad_drop_ui(&mut studio, track);
            studio.drum_ui.selected_pad = 2;
            let (pad_worker, pad_entered_rx, pad_release_tx) = blocked_pad_worker();
            studio.library.pad_load.worker = Some(pad_worker);
            let (entered_rx, release_tx) = inject_blocked_drop_classifier(&mut studio);
            send_drop_at(&mut studio, &ctx, Pos2::new(30.0, 20.0), a3.clone());
            assert_eq!(entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(), a3);
            let a4_ref = SampleRef::File { path: a4.clone() };
            studio.library.hot_swap = Some(HotSwapTarget::Pad {
                track,
                bank: daw_core::drum_rack::DrumBank::A,
                pad: 4,
            });
            assert!(studio.apply_hot_swap_item(&LibraryItem::Sample(a4.clone())));
            pad_entered_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("armed Library A4 decoder entered");
            assert_eq!(
                studio
                    .library
                    .pad_load
                    .pending
                    .as_ref()
                    .map(|p| p.sample.clone()),
                Some(a4_ref.clone())
            );
            if release_a3_first {
                release_tx.send(()).unwrap();
                wait_drop_classifier_idle(&mut studio, &ctx);
                assert!(
                    studio.status.contains("a newer pad edit is pending"),
                    "{}",
                    studio.status
                );
                pad_release_tx.send(()).unwrap();
                pump_pad_load(&mut studio, &ctx, |studio| {
                    pad_sample_in_bank(studio, track, daw_core::drum_rack::DrumBank::A, 4)
                        == Some(a4_ref.clone())
                        && studio.library.pad_load.pending.is_none()
                });
            } else {
                pad_release_tx.send(()).unwrap();
                pump_pad_load(&mut studio, &ctx, |studio| {
                    pad_sample_in_bank(studio, track, daw_core::drum_rack::DrumBank::A, 4)
                        == Some(a4_ref.clone())
                        && studio.library.pad_load.pending.is_none()
                });
                release_tx.send(()).unwrap();
                wait_drop_classifier_idle(&mut studio, &ctx);
                assert!(
                    studio
                        .status
                        .contains("a newer pad edit was already applied"),
                    "{}",
                    studio.status
                );
            }
            assert_eq!(
                pad_sample_in_bank(&studio, track, daw_core::drum_rack::DrumBank::A, 3),
                Some(SampleRef::File {
                    path: dir.join("old-kick.wav")
                }),
                "older OS A3 is globally superseded in both schedules"
            );
            assert_eq!(
                pad_sample_in_bank(&studio, track, daw_core::drum_rack::DrumBank::A, 4),
                Some(a4_ref)
            );
            assert_eq!(
                studio.drum_ui.selected_pad, 2,
                "older OS A3 must not select itself after newer Library A4"
            );
            drop(release_tx);
            drop(pad_release_tx);
            let _ = fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn old_multipath_classifier_aborts_stale_tail_and_keeps_global_folder_fifo() {
        let ctx = eg_test_context();
        let dir =
            std::env::temp_dir().join(format!("rusty-460-5284-multipath-{}", std::process::id()));
        let config = std::env::temp_dir().join(format!(
            "rusty-460-5284-multipath-config-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_dir_all(&config);
        fs::create_dir_all(dir.join("one")).unwrap();
        fs::create_dir_all(dir.join("two")).unwrap();
        fs::create_dir_all(&config).unwrap();
        let old1 = dir.join("old-one.wav");
        let old2 = dir.join("old-two.wav");
        let new = dir.join("new-drop.wav");
        write_test_wav(&old1, 2_400, 48_000);
        write_test_wav(&old2, 2_400, 48_000);
        write_test_wav(&new, 2_400, 48_000);
        let send_batch = |studio: &mut Studio, pos: Pos2, paths: Vec<PathBuf>| {
            let _ = ctx.run(
                egui::RawInput {
                    events: vec![egui::Event::PointerMoved(pos)],
                    ..Default::default()
                },
                |ctx| studio.handle_os_drop(ctx, paths.clone()),
            );
        };

        // Older multi-path project batch: after release of path 1 on a
        // replaced project, the stale tail path 2 is never classified and the
        // new project drop is not starved; accounting retires old once.
        {
            let (mut studio, _) = audio_drop_studio(View::Arrangement, false);
            let (entered_rx, release_tx) = inject_blocked_drop_classifier(&mut studio);
            send_batch(
                &mut studio,
                Pos2::new(900.0, 300.0),
                vec![old1.clone(), old2.clone()],
            );
            assert_eq!(
                entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
                old1
            );
            let mut replacement = studio.project.clone();
            replacement.name = "Multi Path Replacement".into();
            studio.install_project_at(None, replacement, HashMap::new(), Vec::new());
            let before_tracks = studio.project.tracks.len();
            send_batch(&mut studio, Pos2::new(900.0, 300.0), vec![new.clone()]);
            assert_eq!(studio.library.pad_load.drop_classify.outstanding, 2);
            release_tx.send(()).unwrap();
            assert_eq!(
                entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
                new,
                "stale path 2 must not be classified before the new project drop"
            );
            wait_drop_classifier_outstanding(&mut studio, &ctx, 1);
            assert!(
                studio.status.contains("project changed while classifying"),
                "{}",
                studio.status
            );
            release_tx.send(()).unwrap();
            pump_os_drop(&mut studio, &ctx, |studio| {
                studio.project.tracks.len() == before_tracks + 1
            });
            assert_eq!(studio.project.tracks.len(), before_tracks + 1);
            assert_eq!(clip_sources(&studio.project.tracks[0]), vec![new.clone()]);
        }

        // Global Library folder batch stays intact across replacement and
        // classifies both folders FIFO before the queued new project drop.
        {
            let (mut studio, _) = audio_drop_studio(View::Arrangement, false);
            studio.settings = AppSettings::load(Some(config.clone()));
            studio.sample_roots.clear();
            studio.rescan_library();
            studio.library.panel = Rect::from_min_size(Pos2::ZERO, Vec2::new(260.0, 600.0));
            let folder_one = dir.join("one");
            let folder_two = dir.join("two");
            let (entered_rx, release_tx) = inject_blocked_drop_classifier(&mut studio);
            send_batch(
                &mut studio,
                Pos2::new(100.0, 100.0),
                vec![folder_one.clone(), folder_two.clone()],
            );
            assert_eq!(
                entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
                folder_one
            );
            let mut replacement = studio.project.clone();
            replacement.name = "Folder Multi Replacement".into();
            studio.install_project_at(None, replacement, HashMap::new(), Vec::new());
            let before_tracks = studio.project.tracks.len();
            send_batch(&mut studio, Pos2::new(900.0, 300.0), vec![new.clone()]);
            assert_eq!(studio.library.pad_load.drop_classify.outstanding, 2);
            release_tx.send(()).unwrap();
            assert_eq!(
                entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
                folder_two,
                "global Library folder job must classify its remaining path"
            );
            release_tx.send(()).unwrap();
            assert_eq!(
                entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
                new
            );
            release_tx.send(()).unwrap();
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            loop {
                studio.poll_factory(&ctx);
                studio.pump_library_index();
                if studio.settings.library_places.len() == 2
                    && studio.project.tracks.len() == before_tracks + 1
                    && os_drop_idle(&studio)
                {
                    break;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "multipath global folders did not settle: places {:?} tracks {} status {}",
                    studio.settings.library_places,
                    studio.project.tracks.len(),
                    studio.status
                );
                std::thread::sleep(Duration::from_millis(5));
            }
            assert_eq!(studio.settings.library_places, vec![folder_one, folder_two]);
            assert_eq!(studio.project.tracks.len(), before_tracks + 1);
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            while studio.library.pending_saves > 0 && std::time::Instant::now() < deadline {
                studio.pump_library_index();
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        let _ = fs::remove_dir_all(dir);
        let _ = fs::remove_dir_all(config);
    }

    #[test]
    fn cached_factory_noop_stays_clean_and_skips_rebuild() {
        let (mut studio, track, dir) = drum_rack_studio("cached-factory-noop");
        prepare_pad_drop_ui(&mut studio, track);
        let factory = SampleRef::Factory {
            kit: "Boom Kit".into(),
            voice: "Kick".into(),
        };
        studio.edit_drum_rack(track, true, |rack| {
            rack.kit = None;
            if let Some(slot) = rack.pad_mut(daw_core::drum_rack::DrumBank::A, 3) {
                slot.sample = Some(factory.clone());
            }
        });
        studio.soundfont_rebuild_pending = false;
        studio.dirty = false;
        studio.native_samples.set_rate(48_000);
        studio.native_samples.slots.insert(
            factory.clone(),
            NativeSampleSlot::Ready(NativeSample {
                frames: vec![
                    StereoFrame {
                        left: 0.1,
                        right: 0.1
                    };
                    64
                ]
                .into(),
                peaks: vec![0.1].into(),
            }),
        );
        let before = studio.project.clone();
        let outcome = studio.request_pad_sample_swap(
            track,
            daw_core::drum_rack::DrumBank::A,
            3,
            factory.clone(),
            false,
        );
        assert!(
            !matches!(outcome, PadSwapOutcome::Rejected | PadSwapOutcome::Pending),
            "cached Factory no-op should apply immediately"
        );
        assert_eq!(studio.project, before);
        assert!(
            !studio.dirty,
            "cached Factory no-op must leave clean project clean"
        );
        assert!(
            !studio.soundfont_rebuild_pending,
            "cached Factory no-op must skip unnecessary rebuild"
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn lineage_pin_tokens_are_incarnation_scoped_for_pad_audio_and_sampler() {
        let mut lineage = OsDropLineage::default();
        let generation = 1;
        let target = PadSwapTargetState {
            track: 1,
            bank: daw_core::drum_rack::DrumBank::A,
            pad: 3,
            instrument_uid: 9,
            expected_pad: PadSwapPadSnapshot {
                sample: None,
                layers: None,
                region: None,
                fade_in_ms: 0,
                fade_out_ms: 0,
                reversed: false,
            },
        };
        lineage.observe_pad(generation, target.clone());
        let old_pad = lineage.pin_pad_key(generation, &target).expect("pad pin");
        lineage
            .pads
            .remove(&PadLineageKey::from_state(generation, &target));
        lineage.observe_pad(generation, target.clone());
        let new_pad = lineage
            .pin_pad_key(generation, &target)
            .expect("new pad pin");
        assert_ne!(old_pad.incarnation, new_pad.incarnation);
        lineage.unpin_pad_token(old_pad);
        assert_eq!(lineage.pads.values().next().unwrap().pins, 1);
        lineage.unpin_pad_token(new_pad);
        assert_eq!(lineage.pads.values().next().unwrap().pins, 0);

        let audio_key = AudioLineageKey {
            generation,
            track: 2,
            kind: AudioLineageKind::Arrangement,
        };
        let snapshot = AudioDestinationSnapshot::Arrangement {
            clips: vec![(1, 0, 1)],
        };
        lineage.observe_audio(
            generation,
            2,
            AudioLineageKind::Arrangement,
            snapshot.clone(),
        );
        let old_audio = lineage
            .pin_audio_key(generation, 2, AudioLineageKind::Arrangement)
            .expect("audio pin");
        lineage.audio.remove(&audio_key);
        lineage.observe_audio(generation, 2, AudioLineageKind::Arrangement, snapshot);
        let new_audio = lineage
            .pin_audio_key(generation, 2, AudioLineageKind::Arrangement)
            .expect("new audio pin");
        assert_ne!(old_audio.incarnation, new_audio.incarnation);
        lineage.unpin_audio_token(old_audio);
        assert_eq!(lineage.audio.values().next().unwrap().pins, 1);
        lineage.unpin_audio_token(new_audio);
        assert_eq!(lineage.audio.values().next().unwrap().pins, 0);

        let sampler_key = SamplerLineageKey {
            generation,
            track: 3,
            instrument_uid: 7,
        };
        lineage.observe_sampler(generation, 3, 7, SamplerState::default());
        let old_sampler = lineage
            .pin_sampler_key(generation, 3, 7)
            .expect("sampler pin");
        lineage.samplers.remove(&sampler_key);
        lineage.observe_sampler(generation, 3, 7, SamplerState::default());
        let new_sampler = lineage
            .pin_sampler_key(generation, 3, 7)
            .expect("new sampler pin");
        assert_ne!(old_sampler.incarnation, new_sampler.incarnation);
        lineage.unpin_sampler_token(old_sampler);
        assert_eq!(lineage.samplers.values().next().unwrap().pins, 1);
        lineage.unpin_sampler_token(new_sampler);
        assert_eq!(lineage.samplers.values().next().unwrap().pins, 0);
    }

    #[test]
    fn pin_incarnation_survives_rack_absence_undo_and_directory_flood() {
        let ctx = eg_test_context();
        let (mut studio, track, dir) = drum_rack_studio("pin-incarnation");
        let a = dir.join("inc-a.wav");
        let b = dir.join("inc-b.wav");
        write_test_wav(&a, 2_400, 48_000);
        write_test_wav(&b, 2_400, 48_000);
        let drop_dir = dir.join("directory-drop");
        fs::create_dir_all(&drop_dir).unwrap();
        prepare_pad_drop_ui(&mut studio, track);
        for pad in 0..DRUM_PADS {
            studio.drum_ui.set_test_pad_rect(
                pad,
                Rect::from_min_size(Pos2::new(pad as f32 * 20.0, 50.0), Vec2::new(15.0, 20.0)),
            );
        }
        let pos_a3 = Pos2::new(3.0 * 20.0 + 5.0, 55.0);
        let (pad_worker, pad_entered_rx, pad_release_tx) = blocked_pad_worker();
        studio.library.pad_load.worker = Some(pad_worker);
        let (entered_rx, release_tx) = inject_blocked_drop_classifier(&mut studio);
        send_drop_at(&mut studio, &ctx, pos_a3, a.clone());
        assert_eq!(entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(), a);

        // Remove the rack and let sync observe absence; Undo restores the same
        // track/instrument IDs so the key is reused by a new incarnation.
        studio.project.track_mut(track).unwrap().instrument = None;
        observe_swap(&mut studio);
        studio.poll_factory(&ctx);
        assert!(
            studio.library.pad_load.lineage.pads.is_empty(),
            "absence removes the pad lineage entry"
        );
        studio.history_step(false);
        prepare_pad_drop_ui(&mut studio, track);
        for pad in 0..DRUM_PADS {
            studio.drum_ui.set_test_pad_rect(
                pad,
                Rect::from_min_size(Pos2::new(pad as f32 * 20.0, 50.0), Vec2::new(15.0, 20.0)),
            );
        }

        // Admit newer OS B on restored A3; release old stale A first so its
        // old incarnation token must not decrement B's pin.
        send_drop_at(&mut studio, &ctx, pos_a3, b.clone());
        release_tx.send(()).unwrap();
        assert_eq!(
            entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            b,
            "classifier reaches restored B path after stale A metadata"
        );
        wait_drop_classifier_outstanding(&mut studio, &ctx, 1);
        assert!(
            studio
                .status
                .contains("pad target changed while classifying"),
            "{}",
            studio.status
        );
        let b_ref = SampleRef::File { path: b.clone() };
        release_tx.send(()).unwrap();
        wait_drop_classifier_idle(&mut studio, &ctx);
        pad_entered_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("B decoder entered");
        assert_eq!(
            studio
                .library
                .pad_load
                .pending
                .as_ref()
                .map(|pending| pending.sample.clone()),
            Some(b_ref.clone())
        );

        // Classify >32 directory drops on distinct pads (no managed pad
        // intent); the pending B entry must stay pinned and survive eviction.
        let mut dropped_dirs = 0;
        for bank in daw_core::drum_rack::DrumBank::ALL {
            studio.drum_ui.bank = bank;
            for pad in 0..10 {
                if bank == daw_core::drum_rack::DrumBank::A && pad == 3 {
                    continue;
                }
                let pos = Pos2::new(pad as f32 * 20.0 + 5.0, 55.0);
                send_drop_at(&mut studio, &ctx, pos, drop_dir.clone());
                assert_eq!(
                    entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
                    drop_dir
                );
                release_tx.send(()).unwrap();
                wait_drop_classifier_idle(&mut studio, &ctx);
                dropped_dirs += 1;
            }
        }
        assert!(dropped_dirs > 32);
        assert!(
            studio
                .library
                .pad_load
                .lineage
                .pads
                .keys()
                .any(|key| { key.bank == daw_core::drum_rack::DrumBank::A as u8 && key.pad == 3 }),
            "pending B entry must remain pinned through directory flood"
        );
        pad_release_tx.send(()).unwrap();
        pump_pad_load(&mut studio, &ctx, |studio| {
            pad_sample(studio, track, 3) == Some(b_ref.clone())
                && studio.library.pad_load.pending.is_none()
        });
        assert_eq!(pad_sample(&studio, track, 3), Some(b_ref));
        drop(release_tx);
        drop(pad_release_tx);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn reverse_mixed_library_then_os_gesture_order_is_consistent() {
        let ctx = eg_test_context();
        for release_library_decoder_first in [true, false] {
            let tag = if release_library_decoder_first {
                "reverse-mixed-decoder-first"
            } else {
                "reverse-mixed-classifier-first"
            };
            let (mut studio, track, dir) = drum_rack_studio(tag);
            let a3 = dir.join("reverse-a3.wav");
            let a4 = dir.join("reverse-a4.wav");
            write_test_wav(&a3, 2_400, 48_000);
            write_test_wav(&a4, 2_400, 48_000);
            prepare_pad_drop_ui(&mut studio, track);
            studio.drum_ui.set_test_pad_rect(
                4,
                Rect::from_min_size(Pos2::new(80.0, 10.0), Vec2::new(60.0, 30.0)),
            );
            studio.drum_ui.selected_pad = 2;
            let (pad_worker, pad_entered_rx, pad_release_tx, pad_done_rx) = barrier_pad_worker();
            studio.library.pad_load.worker = Some(pad_worker);
            let (entered_rx, release_tx) = inject_blocked_drop_classifier(&mut studio);
            let a3_ref = SampleRef::File { path: a3.clone() };
            assert!(matches!(
                studio.request_pad_sample_swap(
                    track,
                    daw_core::drum_rack::DrumBank::A,
                    3,
                    a3_ref.clone(),
                    false,
                ),
                PadSwapOutcome::Pending
            ));
            pad_entered_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("older Library A3 decoder entered");
            // Newer OS A4 gesture arrives while older Library A3 decode is
            // still blocked; pending A3 remains deferred until A4 classifies.
            send_drop_at(&mut studio, &ctx, Pos2::new(100.0, 20.0), a4.clone());
            assert_eq!(entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(), a4);
            assert_eq!(
                studio
                    .library
                    .pad_load
                    .pending
                    .as_ref()
                    .map(|pending| pending.sample.clone()),
                Some(a3_ref.clone()),
                "older Library A3 stays pending while newer OS A4 gesture classifies"
            );
            let a4_ref = SampleRef::File { path: a4.clone() };
            if release_library_decoder_first {
                pad_release_tx.send(()).unwrap();
                pad_done_rx.recv_timeout(Duration::from_secs(2)).expect(
                    "older Library A3 decode result delivered while OS classifier remained held",
                );
                studio.poll_factory(&ctx);
                assert_eq!(
                    studio.library.pad_load.drop_classify.outstanding, 1,
                    "OS A4 classifier remains held while A3 result is deferred"
                );
                assert_eq!(
                    studio
                        .library
                        .pad_load
                        .pending
                        .as_ref()
                        .map(|p| p.sample.clone()),
                    Some(a3_ref.clone()),
                    "A3 result stays pending/uncommitted while A4 classifies"
                );
                assert_eq!(
                    pad_sample_in_bank(&studio, track, daw_core::drum_rack::DrumBank::A, 3),
                    Some(SampleRef::File {
                        path: dir.join("old-kick.wav")
                    })
                );
                release_tx.send(()).unwrap();
                wait_drop_classifier_idle(&mut studio, &ctx);
                assert_eq!(
                    studio
                        .library
                        .pad_load
                        .pending
                        .as_ref()
                        .map(|p| p.sample.clone()),
                    Some(a4_ref.clone())
                );
                pad_entered_rx
                    .recv_timeout(Duration::from_secs(2))
                    .expect("newer OS A4 decoder entered after cancelled A3 decode returned");
                pad_release_tx.send(()).unwrap();
            } else {
                release_tx.send(()).unwrap();
                wait_drop_classifier_idle(&mut studio, &ctx);
                assert_eq!(
                    studio
                        .library
                        .pad_load
                        .pending
                        .as_ref()
                        .map(|p| p.sample.clone()),
                    Some(a4_ref.clone())
                );
                pad_release_tx.send(()).unwrap();
                pad_entered_rx
                    .recv_timeout(Duration::from_secs(2))
                    .expect("newer OS A4 decoder entered after cancelled A3 decode returned");
                pad_release_tx.send(()).unwrap();
            }
            pump_pad_load(&mut studio, &ctx, |studio| {
                pad_sample_in_bank(studio, track, daw_core::drum_rack::DrumBank::A, 4)
                    == Some(a4_ref.clone())
                    && studio.library.pad_load.pending.is_none()
            });
            assert_eq!(
                pad_sample_in_bank(&studio, track, daw_core::drum_rack::DrumBank::A, 3),
                Some(SampleRef::File {
                    path: dir.join("old-kick.wav")
                }),
                "older Library A3 must not apply once newer OS A4 gesture was admitted"
            );
            assert_eq!(
                pad_sample_in_bank(&studio, track, daw_core::drum_rack::DrumBank::A, 4),
                Some(a4_ref)
            );
            assert_eq!(
                studio.drum_ui.selected_pad, 4,
                "newer OS A4 selection applies in both schedules"
            );
            drop(release_tx);
            drop(pad_release_tx);
            let _ = fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn coalesced_os_library_request_defers_behind_newer_os_gesture() {
        let ctx = eg_test_context();
        for release_a3_first in [true, false] {
            let tag = if release_a3_first {
                "coalesced-order-decode-first"
            } else {
                "coalesced-order-classify-first"
            };
            let (mut studio, track, dir) = drum_rack_studio(tag);
            let x = dir.join("order-x.wav");
            let y = dir.join("order-y.wav");
            write_test_wav(&x, 2_400, 48_000);
            write_test_wav(&y, 2_400, 48_000);
            prepare_pad_drop_ui(&mut studio, track);
            studio.drum_ui.set_test_pad_rect(
                4,
                Rect::from_min_size(Pos2::new(80.0, 10.0), Vec2::new(60.0, 30.0)),
            );
            studio.drum_ui.selected_pad = 2;
            let (pad_worker, pad_entered_rx, pad_release_tx, pad_done_rx) = barrier_pad_worker();
            studio.library.pad_load.worker = Some(pad_worker);
            let (entered_rx, release_tx) = inject_blocked_drop_classifier(&mut studio);
            let x_ref = SampleRef::File { path: x.clone() };
            let y_ref = SampleRef::File { path: y.clone() };

            // Older OS A3 X enters decoder; newer Library A3 X coalesces and
            // replaces the active decode job with a fresh pending job.
            send_drop_at(&mut studio, &ctx, Pos2::new(30.0, 20.0), x.clone());
            assert_eq!(entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(), x);
            release_tx.send(()).unwrap();
            wait_drop_classifier_idle(&mut studio, &ctx);
            pad_entered_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("older OS A3 decoder entered");
            studio.library.hot_swap = Some(HotSwapTarget::Pad {
                track,
                bank: daw_core::drum_rack::DrumBank::A,
                pad: 3,
            });
            assert!(studio.apply_hot_swap_item(&LibraryItem::Sample(x.clone())));
            assert_eq!(
                studio
                    .library
                    .pad_load
                    .pending
                    .as_ref()
                    .map(|p| p.sample.clone()),
                Some(x_ref.clone())
            );
            // Newer OS A4 Y gesture admitted while metadata is held.
            send_drop_at(&mut studio, &ctx, Pos2::new(100.0, 20.0), y.clone());
            assert_eq!(entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(), y);

            // Release the cancelled old A3 decode; fresh coalesced A3 job is
            // now active and blocked at its decoder barrier.
            pad_release_tx.send(()).unwrap();
            pad_entered_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("fresh coalesced A3 decoder entered");

            if release_a3_first {
                pad_release_tx.send(()).unwrap();
                pad_done_rx
                    .recv_timeout(Duration::from_secs(2))
                    .expect("coalesced A3 decode result delivered while OS A4 classifier held");
                studio.poll_factory(&ctx);
                assert_eq!(
                    studio.library.pad_load.drop_classify.outstanding, 1,
                    "OS A4 classifier remains held"
                );
                assert_eq!(
                    studio
                        .library
                        .pad_load
                        .pending
                        .as_ref()
                        .map(|p| p.sample.clone()),
                    Some(x_ref.clone()),
                    "coalesced A3 stays deferred behind newer OS A4"
                );
                assert_eq!(
                    pad_sample_in_bank(&studio, track, daw_core::drum_rack::DrumBank::A, 3),
                    Some(SampleRef::File {
                        path: dir.join("old-kick.wav")
                    })
                );
                release_tx.send(()).unwrap();
                wait_drop_classifier_idle(&mut studio, &ctx);
                assert_eq!(
                    studio
                        .library
                        .pad_load
                        .pending
                        .as_ref()
                        .map(|p| p.sample.clone()),
                    Some(y_ref.clone())
                );
                pad_entered_rx
                    .recv_timeout(Duration::from_secs(2))
                    .expect("OS A4 Y decoder entered after deferred A3 cancelled");
                pad_release_tx.send(()).unwrap();
            } else {
                release_tx.send(()).unwrap();
                wait_drop_classifier_idle(&mut studio, &ctx);
                assert_eq!(
                    studio
                        .library
                        .pad_load
                        .pending
                        .as_ref()
                        .map(|p| p.sample.clone()),
                    Some(y_ref.clone())
                );
                pad_release_tx.send(()).unwrap();
                pad_entered_rx
                    .recv_timeout(Duration::from_secs(2))
                    .expect("OS A4 Y decoder entered after cancelled coalesced A3");
                pad_release_tx.send(()).unwrap();
            }
            pump_pad_load(&mut studio, &ctx, |studio| {
                pad_sample_in_bank(studio, track, daw_core::drum_rack::DrumBank::A, 4)
                    == Some(y_ref.clone())
                    && studio.library.pad_load.pending.is_none()
            });
            assert_eq!(
                pad_sample_in_bank(&studio, track, daw_core::drum_rack::DrumBank::A, 3),
                Some(SampleRef::File {
                    path: dir.join("old-kick.wav")
                }),
                "coalesced Library A3 must not apply before newer OS A4 gesture"
            );
            assert_eq!(
                pad_sample_in_bank(&studio, track, daw_core::drum_rack::DrumBank::A, 4),
                Some(y_ref)
            );
            assert_eq!(studio.drum_ui.selected_pad, 4);
            drop(release_tx);
            drop(pad_release_tx);
            let _ = fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn same_pad_newer_os_replacement_is_consistent_for_valid_failure_and_undo() {
        let ctx = eg_test_context();

        // Two valid distinct WAVs: newer OS Y replaces older pending Library
        // X in both schedules, and one Undo returns to old-kick (not X).
        for decoder_first in [true, false] {
            let tag = if decoder_first {
                "same-pad-valid-decode-first"
            } else {
                "same-pad-valid-classify-first"
            };
            let (mut studio, track, dir) = drum_rack_studio(tag);
            let x = dir.join("same-x.wav");
            let y = dir.join("same-y.wav");
            write_test_wav(&x, 2_400, 48_000);
            write_test_wav(&y, 2_400, 48_000);
            prepare_pad_drop_ui(&mut studio, track);
            let (pad_worker, pad_entered_rx, pad_release_tx, pad_done_rx) = barrier_pad_worker();
            studio.library.pad_load.worker = Some(pad_worker);
            let (entered_rx, release_tx) = inject_blocked_drop_classifier(&mut studio);
            let x_ref = SampleRef::File { path: x.clone() };
            let y_ref = SampleRef::File { path: y.clone() };
            assert!(matches!(
                studio.request_pad_sample_swap(
                    track,
                    daw_core::drum_rack::DrumBank::A,
                    3,
                    x_ref.clone(),
                    false,
                ),
                PadSwapOutcome::Pending
            ));
            pad_entered_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("Library X decoder entered");
            send_drop_at(&mut studio, &ctx, Pos2::new(30.0, 20.0), y.clone());
            assert_eq!(entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(), y);
            if decoder_first {
                pad_release_tx.send(()).unwrap();
                pad_done_rx
                    .recv_timeout(Duration::from_secs(2))
                    .expect("Library X decode result delivered while OS classifier held");
                studio.poll_factory(&ctx);
                assert_eq!(
                    studio
                        .library
                        .pad_load
                        .pending
                        .as_ref()
                        .map(|p| p.sample.clone()),
                    Some(x_ref.clone())
                );
                assert_eq!(
                    pad_sample(&studio, track, 3),
                    Some(SampleRef::File {
                        path: dir.join("old-kick.wav")
                    })
                );
                observe_swap(&mut studio);
                assert_eq!(
                    studio.history.undo_len(),
                    0,
                    "deferred Library X must not commit a history edit"
                );
                release_tx.send(()).unwrap();
                wait_drop_classifier_idle(&mut studio, &ctx);
                assert_eq!(
                    studio
                        .library
                        .pad_load
                        .pending
                        .as_ref()
                        .map(|p| p.sample.clone()),
                    Some(y_ref.clone())
                );
                pad_entered_rx
                    .recv_timeout(Duration::from_secs(2))
                    .expect("OS Y decoder entered after deferred X");
                pad_release_tx.send(()).unwrap();
            } else {
                release_tx.send(()).unwrap();
                wait_drop_classifier_idle(&mut studio, &ctx);
                assert_eq!(
                    studio
                        .library
                        .pad_load
                        .pending
                        .as_ref()
                        .map(|p| p.sample.clone()),
                    Some(y_ref.clone())
                );
                pad_release_tx.send(()).unwrap();
                pad_entered_rx
                    .recv_timeout(Duration::from_secs(2))
                    .expect("OS Y decoder entered after cancelled Library X");
                pad_release_tx.send(()).unwrap();
            }
            pump_pad_load(&mut studio, &ctx, |studio| {
                pad_sample(studio, track, 3) == Some(y_ref.clone())
                    && studio.library.pad_load.pending.is_none()
            });
            assert_eq!(pad_sample(&studio, track, 3), Some(y_ref.clone()));
            observe_swap(&mut studio);
            assert_eq!(studio.history.undo_len(), 1);
            studio.history_step(false);
            assert_eq!(
                pad_sample(&studio, track, 3),
                Some(SampleRef::File {
                    path: dir.join("old-kick.wav")
                }),
                "Undo after newer OS Y restores old-kick, not superseded Library X"
            );
            drop(release_tx);
            drop(pad_release_tx);
            let _ = fs::remove_dir_all(dir);
        }

        // Corrupt newer OS Y: both schedules keep old-kick (failed decode)
        // and create no history entry; Library X is not applied first.
        for decoder_first in [true, false] {
            let tag = if decoder_first {
                "same-pad-corrupt-decode-first"
            } else {
                "same-pad-corrupt-classify-first"
            };
            let (mut studio, track, dir) = drum_rack_studio(tag);
            let x = dir.join("corrupt-x.wav");
            let corrupt = dir.join("corrupt-y.wav");
            write_test_wav(&x, 2_400, 48_000);
            fs::write(&corrupt, b"not a wave file").unwrap();
            prepare_pad_drop_ui(&mut studio, track);
            let before = studio.project.clone();
            let (pad_worker, pad_entered_rx, pad_release_tx, pad_done_rx) = barrier_pad_worker();
            studio.library.pad_load.worker = Some(pad_worker);
            let (entered_rx, release_tx) = inject_blocked_drop_classifier(&mut studio);
            let x_ref = SampleRef::File { path: x.clone() };
            assert!(matches!(
                studio.request_pad_sample_swap(
                    track,
                    daw_core::drum_rack::DrumBank::A,
                    3,
                    x_ref.clone(),
                    false,
                ),
                PadSwapOutcome::Pending
            ));
            pad_entered_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("Library X decoder entered");
            send_drop_at(&mut studio, &ctx, Pos2::new(30.0, 20.0), corrupt.clone());
            assert_eq!(
                entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
                corrupt
            );
            if decoder_first {
                pad_release_tx.send(()).unwrap();
                pad_done_rx
                    .recv_timeout(Duration::from_secs(2))
                    .expect("Library X decode finished");
                studio.poll_factory(&ctx);
                assert_eq!(
                    studio
                        .library
                        .pad_load
                        .pending
                        .as_ref()
                        .map(|p| p.sample.clone()),
                    Some(x_ref.clone())
                );
                assert_eq!(
                    pad_sample(&studio, track, 3),
                    Some(SampleRef::File {
                        path: dir.join("old-kick.wav")
                    })
                );
                release_tx.send(()).unwrap();
                wait_drop_classifier_idle(&mut studio, &ctx);
                assert_eq!(
                    studio
                        .library
                        .pad_load
                        .pending
                        .as_ref()
                        .map(|p| p.sample.clone()),
                    Some(SampleRef::File {
                        path: corrupt.clone()
                    })
                );
                pad_entered_rx
                    .recv_timeout(Duration::from_secs(2))
                    .expect("OS corrupt Y decoder entered after deferred X");
                pad_release_tx.send(()).unwrap();
            } else {
                release_tx.send(()).unwrap();
                wait_drop_classifier_idle(&mut studio, &ctx);
                assert_eq!(
                    studio
                        .library
                        .pad_load
                        .pending
                        .as_ref()
                        .map(|p| p.sample.clone()),
                    Some(SampleRef::File {
                        path: corrupt.clone()
                    })
                );
                pad_release_tx.send(()).unwrap();
                pad_entered_rx
                    .recv_timeout(Duration::from_secs(2))
                    .expect("OS corrupt Y decoder entered after cancelled X");
                pad_release_tx.send(()).unwrap();
            }
            pump_pad_load(&mut studio, &ctx, |studio| {
                studio.library.pad_load.pending.is_none()
            });
            assert_eq!(
                studio.project, before,
                "failed newer OS Y leaves project unchanged"
            );
            assert_eq!(
                pad_sample(&studio, track, 3),
                Some(SampleRef::File {
                    path: dir.join("old-kick.wav")
                })
            );
            assert!(
                studio.status.contains("pad unchanged:"),
                "{}",
                studio.status
            );
            observe_swap(&mut studio);
            assert_eq!(studio.history.undo_len(), 0);
            drop(release_tx);
            drop(pad_release_tx);
            let _ = fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn midi_only_and_invalidated_pad_blockers_do_not_stall_library_loads() {
        let ctx = eg_test_context();
        let midi_bytes = Studio::with_sample_rate(48_000)
            .midi_export_bytes(true)
            .unwrap()
            .0;

        // MIDI-only OS drop over A4 does not register a pad blocker; an
        // unrelated Library A3 decode commits while metadata is still held.
        {
            let (mut studio, track, dir) = drum_rack_studio("blocker-midi-only");
            let x = dir.join("blocker-x.wav");
            let mid = dir.join("blocker.mid");
            write_test_wav(&x, 2_400, 48_000);
            fs::write(&mid, midi_bytes).unwrap();
            prepare_pad_drop_ui(&mut studio, track);
            studio.drum_ui.set_test_pad_rect(
                4,
                Rect::from_min_size(Pos2::new(80.0, 10.0), Vec2::new(60.0, 30.0)),
            );
            studio.drum_ui.selected_pad = 2;
            let (pad_worker, pad_entered_rx, pad_release_tx, pad_done_rx) = barrier_pad_worker();
            studio.library.pad_load.worker = Some(pad_worker);
            let (entered_rx, release_tx) = inject_blocked_drop_classifier(&mut studio);
            let x_ref = SampleRef::File { path: x.clone() };
            assert!(matches!(
                studio.request_pad_sample_swap(
                    track,
                    daw_core::drum_rack::DrumBank::A,
                    3,
                    x_ref.clone(),
                    false,
                ),
                PadSwapOutcome::Pending
            ));
            pad_entered_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("Library X decoder entered");
            send_drop_at(&mut studio, &ctx, Pos2::new(100.0, 20.0), mid.clone());
            assert_eq!(
                entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
                mid
            );
            assert!(
                studio.library.pad_load.active_pad_gestures.is_empty(),
                "MIDI-only drop must not register a pad blocker"
            );
            pad_release_tx.send(()).unwrap();
            pad_done_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("Library X decode finished while MIDI metadata held");
            pump_pad_load(&mut studio, &ctx, |studio| {
                pad_sample_in_bank(studio, track, daw_core::drum_rack::DrumBank::A, 3)
                    == Some(x_ref.clone())
                    && studio.library.pad_load.pending.is_none()
            });
            assert_eq!(
                studio.library.pad_load.drop_classify.outstanding, 1,
                "MIDI metadata still held while Library X committed"
            );
            release_tx.send(()).unwrap();
            wait_drop_classifier_idle(&mut studio, &ctx);
            assert_eq!(
                pad_sample_in_bank(&studio, track, daw_core::drum_rack::DrumBank::A, 3),
                Some(x_ref)
            );
            drop(release_tx);
            drop(pad_release_tx);
            let _ = fs::remove_dir_all(dir);
        }

        // Audio candidate blocker on rack 1 A4 is retired when sync observes
        // that rack removed, unblocking a pending Library A3 decode on rack 2
        // while the classifier metadata remains held.
        {
            let (mut studio, track_one, dir) = drum_rack_studio("blocker-rack-retire");
            let x = dir.join("retire-x.wav");
            let audio = dir.join("retire-a4.wav");
            write_test_wav(&x, 2_400, 48_000);
            write_test_wav(&audio, 2_400, 48_000);
            studio.add_midi_track();
            let track_two = studio.selected_track.expect("second rack track");
            studio.load_native_device(Some(track_two), DRUM_RACK_BANK);
            studio.selected_track = Some(track_one);
            prepare_pad_drop_ui(&mut studio, track_one);
            studio.drum_ui.set_test_pad_rect(
                4,
                Rect::from_min_size(Pos2::new(80.0, 10.0), Vec2::new(60.0, 30.0)),
            );
            let (pad_worker, pad_entered_rx, pad_release_tx, pad_done_rx) = barrier_pad_worker();
            studio.library.pad_load.worker = Some(pad_worker);
            let (entered_rx, release_tx) = inject_blocked_drop_classifier(&mut studio);
            let x_ref = SampleRef::File { path: x.clone() };
            let rack_two_before =
                pad_sample_in_bank(&studio, track_two, daw_core::drum_rack::DrumBank::A, 3);
            assert!(matches!(
                studio.request_pad_sample_swap(
                    track_two,
                    daw_core::drum_rack::DrumBank::A,
                    3,
                    x_ref.clone(),
                    false,
                ),
                PadSwapOutcome::Pending
            ));
            pad_entered_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("rack 2 Library X decoder entered");
            send_drop_at(&mut studio, &ctx, Pos2::new(100.0, 20.0), audio.clone());
            assert_eq!(
                entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
                audio
            );
            assert_eq!(
                studio.library.pad_load.active_pad_gestures.len(),
                1,
                "eligible audio drop over live rack registers a pad blocker"
            );
            pad_release_tx.send(()).unwrap();
            pad_done_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("rack 2 Library X decode finished while audio metadata held");
            studio.poll_factory(&ctx);
            assert_eq!(
                studio
                    .library
                    .pad_load
                    .pending
                    .as_ref()
                    .map(|p| p.sample.clone()),
                Some(x_ref.clone()),
                "live rack 1 audio candidate blocks rack 2 Library load"
            );
            assert_eq!(
                pad_sample_in_bank(&studio, track_two, daw_core::drum_rack::DrumBank::A, 3),
                rack_two_before,
                "protected live target defers the older Library commit"
            );
            // Remove rack 1; poll_pad_swap retires the now-invalid blocker in
            // the same frame, without waiting for classifier metadata.
            studio.project.track_mut(track_one).unwrap().instrument = None;
            studio.poll_factory(&ctx);
            assert_eq!(
                studio.library.pad_load.drop_classify.outstanding, 1,
                "audio classifier stays held while invalidated blocker is retired"
            );
            assert!(
                studio.library.pad_load.active_pad_gestures.is_empty(),
                "invalidated target blocker is retired before metadata returns"
            );
            assert!(studio.library.pad_load.pending.is_none());
            assert_eq!(
                pad_sample_in_bank(&studio, track_two, daw_core::drum_rack::DrumBank::A, 3),
                Some(x_ref)
            );
            release_tx.send(()).unwrap();
            wait_drop_classifier_idle(&mut studio, &ctx);
            assert!(
                studio
                    .status
                    .contains("pad target changed while classifying"),
                "{}",
                studio.status
            );
            assert!(studio.library.pad_load.context_pins.is_empty());
            assert!(studio.library.pad_load.active_pad_gestures.is_empty());
            drop(release_tx);
            drop(pad_release_tx);
            let _ = fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn stale_os_pad_blocker_retires_after_same_uid_target_edit() {
        let ctx = eg_test_context();
        let (mut studio, track, dir) = drum_rack_studio("blocker-same-uid-edit");
        let library_a3 = dir.join("library-a3.wav");
        let drop_a4 = dir.join("drop-a4.wav");
        let manual_a4 = dir.join("manual-a4.wav");
        write_test_wav(&library_a3, 2_400, 48_000);
        write_test_wav(&drop_a4, 2_400, 48_000);
        write_test_wav(&manual_a4, 2_400, 48_000);
        prepare_pad_drop_ui(&mut studio, track);
        studio.drum_ui.set_test_pad_rect(
            4,
            Rect::from_min_size(Pos2::new(80.0, 10.0), Vec2::new(60.0, 30.0)),
        );
        studio.drum_ui.selected_pad = 2;
        let (pad_worker, pad_entered_rx, pad_release_tx, pad_done_rx) = barrier_pad_worker();
        studio.library.pad_load.worker = Some(pad_worker);
        let (entered_rx, release_tx) = inject_blocked_drop_classifier(&mut studio);
        let a3_ref = SampleRef::File {
            path: library_a3.clone(),
        };
        assert!(matches!(
            studio.request_pad_sample_swap(
                track,
                daw_core::drum_rack::DrumBank::A,
                3,
                a3_ref.clone(),
                false,
            ),
            PadSwapOutcome::Pending
        ));
        pad_entered_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("older Library A3 decoder entered");
        send_drop_at(&mut studio, &ctx, Pos2::new(100.0, 20.0), drop_a4.clone());
        assert_eq!(
            entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            drop_a4
        );
        pad_release_tx.send(()).unwrap();
        pad_done_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("older Library A3 decode result delivered while OS A4 classifier held");
        studio.poll_factory(&ctx);
        assert_eq!(studio.library.pad_load.drop_classify.outstanding, 1);
        assert_eq!(studio.library.pad_load.active_pad_gestures.len(), 1);
        assert_eq!(
            studio
                .library
                .pad_load
                .pending
                .as_ref()
                .map(|p| p.sample.clone()),
            Some(a3_ref.clone())
        );
        let old_kick = SampleRef::File {
            path: dir.join("old-kick.wav"),
        };
        assert_eq!(
            pad_sample_in_bank(&studio, track, daw_core::drum_rack::DrumBank::A, 3),
            Some(old_kick),
            "live OS A4 blocker defers Library A3"
        );

        let uid_before = studio
            .project
            .tracks
            .iter()
            .find(|candidate| candidate.id == track)
            .and_then(|candidate| candidate.instrument.as_ref())
            .map(|instrument| instrument.uid)
            .expect("drum rack instrument");
        let manual_ref = SampleRef::File {
            path: manual_a4.clone(),
        };
        studio.edit_drum_rack(track, true, |rack| {
            if let Some(slot) = rack.pad_mut(daw_core::drum_rack::DrumBank::A, 4) {
                slot.sample = Some(manual_ref.clone());
            }
        });
        studio.soundfont_rebuild_pending = false;
        let uid_after = studio
            .project
            .tracks
            .iter()
            .find(|candidate| candidate.id == track)
            .and_then(|candidate| candidate.instrument.as_ref())
            .map(|instrument| instrument.uid)
            .expect("drum rack instrument");
        assert_eq!(
            uid_before, uid_after,
            "manual A4 sample edit must preserve the rack UID"
        );

        // The same poll observes the changed snapshot/epoch, retires the now
        // invalid OS A4 blocker, and commits the unrelated Library A3 result
        // while the classifier metadata remains held.
        studio.poll_factory(&ctx);
        assert_eq!(
            studio.library.pad_load.drop_classify.outstanding, 1,
            "OS A4 classifier remains held"
        );
        assert!(studio.library.pad_load.active_pad_gestures.is_empty());
        assert!(studio.library.pad_load.pending.is_none());
        assert_eq!(
            pad_sample_in_bank(&studio, track, daw_core::drum_rack::DrumBank::A, 3),
            Some(a3_ref)
        );
        assert_eq!(
            pad_sample_in_bank(&studio, track, daw_core::drum_rack::DrumBank::A, 4),
            Some(manual_ref.clone())
        );

        release_tx.send(()).unwrap();
        wait_drop_classifier_idle(&mut studio, &ctx);
        assert_eq!(studio.library.pad_load.drop_classify.outstanding, 0);
        assert_eq!(
            pad_sample_in_bank(&studio, track, daw_core::drum_rack::DrumBank::A, 4),
            Some(manual_ref),
            "stale OS A4 drop must not overwrite the same-UID manual edit"
        );
        assert!(
            studio
                .status
                .contains("pad target changed while classifying"),
            "{}",
            studio.status
        );
        assert!(studio.library.pad_load.context_pins.is_empty());
        assert!(studio.library.pad_load.active_pad_gestures.is_empty());
        drop(release_tx);
        drop(pad_release_tx);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn identical_os_and_library_selection_is_schedule_independent() {
        let ctx = eg_test_context();
        for schedule in [
            "classifier-first",
            "library-request-first",
            "library-commit-first",
        ] {
            let (mut studio, track, dir) = drum_rack_studio(&format!("selection-{schedule}"));
            let x = dir.join("selection-x.wav");
            write_test_wav(&x, 2_400, 48_000);
            prepare_pad_drop_ui(&mut studio, track);
            studio.drum_ui.selected_pad = 4;
            studio.library.hot_swap = Some(HotSwapTarget::Pad {
                track,
                bank: daw_core::drum_rack::DrumBank::A,
                pad: 3,
            });
            let (pad_worker, pad_entered_rx, pad_release_tx, pad_done_rx) = barrier_pad_worker();
            studio.library.pad_load.worker = Some(pad_worker);
            let (entered_rx, release_tx) = inject_blocked_drop_classifier(&mut studio);
            let x_ref = SampleRef::File { path: x.clone() };
            let x_label = x_ref.label();
            let old_kick = SampleRef::File {
                path: dir.join("old-kick.wav"),
            };
            send_drop_at(&mut studio, &ctx, Pos2::new(30.0, 20.0), x.clone());
            assert_eq!(entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(), x);

            match schedule {
                "classifier-first" => {
                    release_tx.send(()).unwrap();
                    wait_drop_classifier_idle(&mut studio, &ctx);
                    pad_entered_rx
                        .recv_timeout(Duration::from_secs(2))
                        .expect("OS X decoder entered");
                    assert!(
                        studio
                            .library
                            .pad_load
                            .pending
                            .as_ref()
                            .is_some_and(|p| p.select_pad),
                        "older OS X request initially owns selection"
                    );
                    assert_eq!(studio.drum_ui.selected_pad, 4);
                    assert!(studio.apply_hot_swap_item(&LibraryItem::Sample(x.clone())));
                    assert!(
                        studio
                            .library
                            .pad_load
                            .pending
                            .as_ref()
                            .is_some_and(|p| !p.select_pad),
                        "newer Library activation clears older OS selection intent"
                    );
                    pad_release_tx.send(()).unwrap();
                    pad_entered_rx
                        .recv_timeout(Duration::from_secs(2))
                        .expect("fresh coalesced X decoder entered");
                }
                "library-request-first" => {
                    assert!(studio.apply_hot_swap_item(&LibraryItem::Sample(x.clone())));
                    pad_entered_rx
                        .recv_timeout(Duration::from_secs(2))
                        .expect("Library X decoder entered");
                    let pending = studio
                        .library
                        .pad_load
                        .pending
                        .as_ref()
                        .expect("Library pending X");
                    assert!(!pending.select_pad);
                    assert_eq!(studio.drum_ui.selected_pad, 4);
                    release_tx.send(()).unwrap();
                    wait_drop_classifier_idle(&mut studio, &ctx);
                    assert!(
                        studio.status.contains("newer pad edit is pending"),
                        "{}",
                        studio.status
                    );
                    let pending = studio
                        .library
                        .pad_load
                        .pending
                        .as_ref()
                        .expect("Library pending remains");
                    assert!(!pending.select_pad);
                    assert!(!pending.from_drop);
                    assert!(!pending.latest_from_drop);
                }
                _ => {
                    assert!(studio.apply_hot_swap_item(&LibraryItem::Sample(x.clone())));
                    pad_entered_rx
                        .recv_timeout(Duration::from_secs(2))
                        .expect("Library X decoder entered");
                    assert!(
                        studio
                            .library
                            .pad_load
                            .pending
                            .as_ref()
                            .is_some_and(|p| !p.select_pad)
                    );
                    pad_release_tx.send(()).unwrap();
                    pad_done_rx
                        .recv_timeout(Duration::from_secs(2))
                        .expect("Library X decode result delivered while OS classifier held");
                    studio.poll_factory(&ctx);
                    assert_eq!(studio.library.pad_load.drop_classify.outstanding, 1);
                    assert!(studio.library.pad_load.pending.is_none());
                    assert_eq!(
                        studio.drum_ui.selected_pad, 4,
                        "Library commit while classifier held preserves A4"
                    );
                    assert_eq!(
                        pad_sample_in_bank(&studio, track, daw_core::drum_rack::DrumBank::A, 3),
                        Some(x_ref.clone())
                    );
                    assert!(
                        studio
                            .status
                            .contains("hot-swapped pad 04 · undo restores the previous sample"),
                        "armed-Library-latest completion copy: {}",
                        studio.status
                    );
                    assert!(!studio.status.contains("now plays"), "{}", studio.status);
                    assert!(!studio.status.contains(&x_label), "{}", studio.status);
                    assert!(
                        !studio.status.contains("loaded into pad"),
                        "{}",
                        studio.status
                    );
                    release_tx.send(()).unwrap();
                    wait_drop_classifier_idle(&mut studio, &ctx);
                    assert_eq!(studio.library.pad_load.drop_classify.outstanding, 0);
                    assert_eq!(studio.drum_ui.selected_pad, 4);
                    assert_eq!(
                        pad_sample_in_bank(&studio, track, daw_core::drum_rack::DrumBank::A, 3),
                        Some(x_ref.clone())
                    );
                    assert!(
                        studio
                            .status
                            .contains("pad target changed while classifying"),
                        "{}",
                        studio.status
                    );
                    assert!(studio.library.pad_load.context_pins.is_empty());
                    assert!(studio.library.pad_load.active_pad_gestures.is_empty());
                    drop(release_tx);
                    drop(pad_release_tx);
                    let _ = fs::remove_dir_all(dir);
                    continue;
                }
            }

            assert_eq!(
                studio.drum_ui.selected_pad, 4,
                "no gesture commits before decoder release"
            );
            assert_eq!(
                pad_sample_in_bank(&studio, track, daw_core::drum_rack::DrumBank::A, 3),
                Some(old_kick),
                "pad A3 must not commit before decoder release"
            );
            assert_eq!(studio.library.pad_load.drop_classify.outstanding, 0);
            let pending = studio.library.pad_load.pending.as_ref().expect("pending X");
            assert_eq!(pending.sample, x_ref);
            assert!(
                !pending.select_pad,
                "newer Library activation owns selection policy in every request order"
            );
            assert!(!pending.latest_from_drop);
            assert!(
                studio
                    .library
                    .pad_load
                    .lineage
                    .pads
                    .values()
                    .any(|entry| entry.pins > 0),
                "pending pad pin retained across coalescing"
            );
            assert!(studio.library.pad_load.context_pins.is_empty());

            pad_release_tx.send(()).unwrap();
            pad_done_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("X decode result delivered");
            pump_pad_load(&mut studio, &ctx, |studio| {
                pad_sample_in_bank(studio, track, daw_core::drum_rack::DrumBank::A, 3)
                    == Some(x_ref.clone())
                    && studio.library.pad_load.pending.is_none()
            });
            assert_eq!(
                studio.drum_ui.selected_pad, 4,
                "all three schedules preserve A4 while updating A3"
            );
            assert!(
                studio
                    .status
                    .contains("hot-swapped pad 04 · undo restores the previous sample"),
                "armed-Library-latest completion copy ({schedule}): {}",
                studio.status
            );
            assert!(!studio.status.contains("now plays"), "{}", studio.status);
            assert!(!studio.status.contains(&x_label), "{}", studio.status);
            assert!(
                !studio.status.contains("loaded into pad"),
                "{}",
                studio.status
            );
            assert!(studio.library.pad_load.context_pins.is_empty());
            assert!(studio.library.pad_load.active_pad_gestures.is_empty());
            drop(release_tx);
            drop(pad_release_tx);
            let _ = fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn delayed_os_pad_commit_preserves_newer_same_bank_navigation() {
        let ctx = eg_test_context();

        // User clicks A4 while the OS A3 decoder is held: the delayed commit
        // updates A3's sample but preserves the newer A4 selection.
        {
            let (mut studio, track, dir) = drum_rack_studio("selection-click-before");
            let x = dir.join("click-before-x.wav");
            write_test_wav(&x, 2_400, 48_000);
            prepare_pad_drop_ui(&mut studio, track);
            let (pad_worker, pad_entered_rx, pad_release_tx, pad_done_rx) = barrier_pad_worker();
            studio.library.pad_load.worker = Some(pad_worker);
            let (entered_rx, release_tx) = inject_blocked_drop_classifier(&mut studio);
            let x_ref = SampleRef::File { path: x.clone() };
            send_drop_at(&mut studio, &ctx, Pos2::new(30.0, 20.0), x.clone());
            assert_eq!(entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(), x);
            release_tx.send(()).unwrap();
            wait_drop_classifier_idle(&mut studio, &ctx);
            pad_entered_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("OS A3 decoder entered");
            studio.drum_ui.selected_pad = 4;
            pad_release_tx.send(()).unwrap();
            pad_done_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("OS A3 decode result delivered");
            studio.poll_factory(&ctx);
            assert_eq!(
                studio.drum_ui.selected_pad, 4,
                "delayed commit must preserve newer click on A4"
            );
            assert_eq!(
                pad_sample_in_bank(&studio, track, daw_core::drum_rack::DrumBank::A, 3),
                Some(x_ref)
            );
            assert!(studio.library.pad_load.pending.is_none());
            assert!(studio.library.pad_load.active_pad_gestures.is_empty());
            drop(release_tx);
            drop(pad_release_tx);
            let _ = fs::remove_dir_all(dir);
        }

        // Click after commit: the commit selects A3, then the later click on
        // A4 wins and the sample remains updated.
        {
            let (mut studio, track, dir) = drum_rack_studio("selection-click-after");
            let x = dir.join("click-after-x.wav");
            write_test_wav(&x, 2_400, 48_000);
            prepare_pad_drop_ui(&mut studio, track);
            studio.drum_ui.selected_pad = 4;
            let (pad_worker, pad_entered_rx, pad_release_tx, pad_done_rx) = barrier_pad_worker();
            studio.library.pad_load.worker = Some(pad_worker);
            let (entered_rx, release_tx) = inject_blocked_drop_classifier(&mut studio);
            let x_ref = SampleRef::File { path: x.clone() };
            send_drop_at(&mut studio, &ctx, Pos2::new(30.0, 20.0), x.clone());
            assert_eq!(entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(), x);
            release_tx.send(()).unwrap();
            wait_drop_classifier_idle(&mut studio, &ctx);
            pad_entered_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("OS A3 decoder entered");
            pad_release_tx.send(()).unwrap();
            pad_done_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("OS A3 decode result delivered");
            studio.poll_factory(&ctx);
            assert_eq!(studio.drum_ui.selected_pad, 3);
            assert_eq!(
                pad_sample_in_bank(&studio, track, daw_core::drum_rack::DrumBank::A, 3),
                Some(x_ref.clone())
            );
            studio.drum_ui.selected_pad = 4;
            assert_eq!(studio.drum_ui.selected_pad, 4);
            assert_eq!(
                pad_sample_in_bank(&studio, track, daw_core::drum_rack::DrumBank::A, 3),
                Some(x_ref)
            );
            drop(release_tx);
            drop(pad_release_tx);
            let _ = fs::remove_dir_all(dir);
        }

        // Switch away to A3 and back to A4 across frames: both navigations
        // advance the generation, so delayed OS selection cannot pull A3 back.
        {
            let (mut studio, track, dir) = drum_rack_studio("selection-away-back");
            let x = dir.join("away-back-x.wav");
            write_test_wav(&x, 2_400, 48_000);
            prepare_pad_drop_ui(&mut studio, track);
            studio.drum_ui.selected_pad = 4;
            let (pad_worker, pad_entered_rx, pad_release_tx, pad_done_rx) = barrier_pad_worker();
            studio.library.pad_load.worker = Some(pad_worker);
            let (entered_rx, release_tx) = inject_blocked_drop_classifier(&mut studio);
            let x_ref = SampleRef::File { path: x.clone() };
            send_drop_at(&mut studio, &ctx, Pos2::new(30.0, 20.0), x.clone());
            assert_eq!(entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(), x);
            release_tx.send(()).unwrap();
            wait_drop_classifier_idle(&mut studio, &ctx);
            pad_entered_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("OS A3 decoder entered");
            studio.drum_ui.selected_pad = 3;
            studio.poll_factory(&ctx);
            studio.drum_ui.selected_pad = 4;
            studio.poll_factory(&ctx);
            pad_release_tx.send(()).unwrap();
            pad_done_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("OS A3 decode result delivered");
            studio.poll_factory(&ctx);
            assert_eq!(
                studio.drum_ui.selected_pad, 4,
                "switch-away/back is newer navigation than delayed OS selection"
            );
            assert_eq!(
                pad_sample_in_bank(&studio, track, daw_core::drum_rack::DrumBank::A, 3),
                Some(x_ref)
            );
            drop(release_tx);
            drop(pad_release_tx);
            let _ = fs::remove_dir_all(dir);
        }

        // Contract for the prepared reserved studio_drum_rack.rs hook: an
        // explicit click on the already-selected pad still advances the
        // generation, so delayed OS selection cannot override it.
        {
            let (mut studio, track, dir) = drum_rack_studio("selection-same-pad-hook");
            let x = dir.join("same-pad-hook-x.wav");
            write_test_wav(&x, 2_400, 48_000);
            prepare_pad_drop_ui(&mut studio, track);
            studio.drum_ui.selected_pad = 4;
            let (pad_worker, pad_entered_rx, pad_release_tx, pad_done_rx) = barrier_pad_worker();
            studio.library.pad_load.worker = Some(pad_worker);
            let (entered_rx, release_tx) = inject_blocked_drop_classifier(&mut studio);
            let x_ref = SampleRef::File { path: x.clone() };
            send_drop_at(&mut studio, &ctx, Pos2::new(30.0, 20.0), x.clone());
            assert_eq!(entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(), x);
            release_tx.send(()).unwrap();
            wait_drop_classifier_idle(&mut studio, &ctx);
            pad_entered_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("OS A3 decoder entered");
            studio.drum_ui.selected_pad = 4;
            studio.note_pad_selection_navigation();
            pad_release_tx.send(()).unwrap();
            pad_done_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("OS A3 decode result delivered");
            studio.poll_factory(&ctx);
            assert_eq!(
                studio.drum_ui.selected_pad, 4,
                "prepared navigation hook protects same-pad click"
            );
            assert_eq!(
                pad_sample_in_bank(&studio, track, daw_core::drum_rack::DrumBank::A, 3),
                Some(x_ref)
            );
            drop(release_tx);
            drop(pad_release_tx);
            let _ = fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn managed_os_selection_refresh_preserves_pending_gesture_generation() {
        let ctx = eg_test_context();
        for commit_x_first in [true, false] {
            let tag = if commit_x_first {
                "managed-select-x-first"
            } else {
                "managed-select-y-dispatch-first"
            };
            let (mut studio, track, dir) = drum_rack_studio(tag);
            let x = dir.join("managed-x.wav");
            let y = dir.join("managed-y.wav");
            write_test_wav(&x, 2_400, 48_000);
            write_test_wav(&y, 2_400, 48_000);
            prepare_pad_drop_ui(&mut studio, track);
            studio.drum_ui.set_test_pad_rect(
                4,
                Rect::from_min_size(Pos2::new(80.0, 10.0), Vec2::new(60.0, 30.0)),
            );
            studio.drum_ui.selected_pad = 5;
            let (pad_worker, pad_entered_rx, pad_release_tx, pad_done_rx) = barrier_pad_worker();
            studio.library.pad_load.worker = Some(pad_worker);
            let (entered_rx, release_tx) = inject_blocked_drop_classifier(&mut studio);
            let x_ref = SampleRef::File { path: x.clone() };
            let y_ref = SampleRef::File { path: y.clone() };

            send_drop_at(&mut studio, &ctx, Pos2::new(30.0, 20.0), x.clone());
            assert_eq!(entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(), x);
            send_drop_at(&mut studio, &ctx, Pos2::new(100.0, 20.0), y.clone());
            // Let X classification finish and Y metadata enter; Y stays held.
            release_tx.send(()).unwrap();
            assert_eq!(entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(), y);
            studio.poll_factory(&ctx);
            pad_entered_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("X decoder entered");
            let nav_before = studio.library.pad_load.selection_nav;
            assert_eq!(
                studio
                    .library
                    .pad_load
                    .pending
                    .as_ref()
                    .map(|p| p.selection_nav),
                Some(nav_before)
            );

            if commit_x_first {
                pad_release_tx.send(()).unwrap();
                pad_done_rx
                    .recv_timeout(Duration::from_secs(2))
                    .expect("X decode result delivered while Y classifier held");
                studio.poll_factory(&ctx);
                assert_eq!(
                    studio.drum_ui.selected_pad, 3,
                    "X drop selects A3 after a successful managed selection"
                );
                assert_eq!(
                    pad_sample_in_bank(&studio, track, daw_core::drum_rack::DrumBank::A, 3),
                    Some(x_ref.clone())
                );
                assert!(studio.library.pad_load.pending.is_none());
                assert_eq!(studio.library.pad_load.drop_classify.outstanding, 1);
                assert_eq!(
                    studio.library.pad_load.active_pad_gestures.len(),
                    1,
                    "Y blocker remains active while its classifier is held"
                );
                assert_eq!(studio.library.pad_load.selection_nav, nav_before);
                // The poll immediately after the managed write must observe
                // A3 as current without counting it as user navigation.
                studio.poll_factory(&ctx);
                assert_eq!(
                    studio.library.pad_load.selection_nav, nav_before,
                    "managed selection refresh must not advance user navigation generation"
                );
                assert_eq!(studio.drum_ui.selected_pad, 3);

                release_tx.send(()).unwrap();
                wait_drop_classifier_idle(&mut studio, &ctx);
                let pending = studio
                    .library
                    .pad_load
                    .pending
                    .as_ref()
                    .expect("Y pending after classification");
                assert_eq!(pending.sample, y_ref);
                assert_eq!(pending.selection_nav, nav_before);
                assert!(pending.select_pad);
                pad_entered_rx
                    .recv_timeout(Duration::from_secs(2))
                    .expect("Y decoder entered");
                pad_release_tx.send(()).unwrap();
                pad_done_rx
                    .recv_timeout(Duration::from_secs(2))
                    .expect("Y decode result delivered");
            } else {
                // Y classification dispatches before X commits; its newer
                // target replaces stale X pending and selects A4.
                release_tx.send(()).unwrap();
                wait_drop_classifier_idle(&mut studio, &ctx);
                let pending = studio
                    .library
                    .pad_load
                    .pending
                    .as_ref()
                    .expect("Y pending after newer dispatch");
                assert_eq!(pending.sample, y_ref);
                assert_eq!(pending.selection_nav, nav_before);
                assert!(pending.select_pad);
                pad_release_tx.send(()).unwrap();
                pad_entered_rx
                    .recv_timeout(Duration::from_secs(2))
                    .expect("Y decoder entered after cancelled X decode returned");
                pad_release_tx.send(()).unwrap();
                pad_done_rx
                    .recv_timeout(Duration::from_secs(2))
                    .expect("Y decode result delivered");
            }
            pump_pad_load(&mut studio, &ctx, |studio| {
                pad_sample_in_bank(studio, track, daw_core::drum_rack::DrumBank::A, 4)
                    == Some(y_ref.clone())
                    && studio.library.pad_load.pending.is_none()
            });
            assert_eq!(
                studio.drum_ui.selected_pad, 4,
                "Y selects A4 in both schedules"
            );
            assert_eq!(
                pad_sample_in_bank(&studio, track, daw_core::drum_rack::DrumBank::A, 4),
                Some(y_ref)
            );
            assert_eq!(
                studio.library.pad_load.selection_nav, nav_before,
                "no user navigation occurred"
            );
            assert_eq!(
                pad_sample_in_bank(&studio, track, daw_core::drum_rack::DrumBank::A, 3),
                if commit_x_first {
                    Some(x_ref)
                } else {
                    Some(SampleRef::File {
                        path: dir.join("old-kick.wav"),
                    })
                }
            );
            assert!(studio.library.pad_load.context_pins.is_empty());
            assert!(studio.library.pad_load.active_pad_gestures.is_empty());
            drop(release_tx);
            drop(pad_release_tx);
            let _ = fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn pad_selection_generation_distinguishes_stale_and_current_gestures() {
        let ctx = eg_test_context();
        let (mut studio, track, dir) = drum_rack_studio("selection-stale-current");
        let x = dir.join("stale-gen-x.wav");
        let y = dir.join("current-gen-y.wav");
        write_test_wav(&x, 2_400, 48_000);
        write_test_wav(&y, 2_400, 48_000);
        prepare_pad_drop_ui(&mut studio, track);
        studio.drum_ui.selected_pad = 5;
        let (pad_worker, pad_entered_rx, pad_release_tx, pad_done_rx) = barrier_pad_worker();
        studio.library.pad_load.worker = Some(pad_worker);
        let (entered_rx, release_tx) = inject_blocked_drop_classifier(&mut studio);
        let x_ref = SampleRef::File { path: x.clone() };
        send_drop_at(&mut studio, &ctx, Pos2::new(30.0, 20.0), x.clone());
        assert_eq!(entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(), x);
        release_tx.send(()).unwrap();
        wait_drop_classifier_idle(&mut studio, &ctx);
        pad_entered_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("stale-generation X decoder entered");
        let nav_before = studio.library.pad_load.selection_nav;
        // Explicit user navigation while X is decoding advances generation.
        studio.drum_ui.selected_pad = 4;
        studio.poll_factory(&ctx);
        assert_eq!(studio.library.pad_load.selection_nav, nav_before + 1);
        pad_release_tx.send(()).unwrap();
        pad_done_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("stale-generation X decode result delivered");
        studio.poll_factory(&ctx);
        assert_eq!(
            studio.drum_ui.selected_pad, 4,
            "stale generation must not override explicit navigation"
        );
        assert_eq!(
            pad_sample_in_bank(&studio, track, daw_core::drum_rack::DrumBank::A, 3),
            Some(x_ref.clone())
        );
        assert_eq!(studio.library.pad_load.selection_nav, nav_before + 1);

        // A new OS drop admitted under the current generation selects its pad.
        let y_ref = SampleRef::File { path: y.clone() };
        send_drop_at(&mut studio, &ctx, Pos2::new(30.0, 20.0), y.clone());
        assert_eq!(entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(), y);
        release_tx.send(()).unwrap();
        wait_drop_classifier_idle(&mut studio, &ctx);
        let pending = studio
            .library
            .pad_load
            .pending
            .as_ref()
            .expect("current-generation Y pending");
        assert_eq!(pending.selection_nav, nav_before + 1);
        pad_entered_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("current-generation Y decoder entered");
        pad_release_tx.send(()).unwrap();
        pad_done_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("current-generation Y decode result delivered");
        pump_pad_load(&mut studio, &ctx, |studio| {
            pad_sample_in_bank(studio, track, daw_core::drum_rack::DrumBank::A, 3)
                == Some(y_ref.clone())
                && studio.library.pad_load.pending.is_none()
        });
        assert_eq!(
            studio.drum_ui.selected_pad, 3,
            "current generation gesture selects its target pad"
        );
        assert_eq!(
            pad_sample_in_bank(&studio, track, daw_core::drum_rack::DrumBank::A, 3),
            Some(y_ref)
        );
        assert_eq!(studio.library.pad_load.selection_nav, nav_before + 1);
        drop(release_tx);
        drop(pad_release_tx);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn pad_commit_success_copy_follows_latest_gesture_source() {
        let ctx = eg_test_context();

        // OS drop with selection applied: OS message includes the sample label.
        {
            let (mut studio, track, dir) = drum_rack_studio("copy-os-selected");
            let file = dir.join("copy-os-selected.wav");
            write_test_wav(&file, 2_400, 48_000);
            let sample = SampleRef::File { path: file.clone() };
            let label = sample.label();
            prepare_pad_drop_ui(&mut studio, track);
            studio.drum_ui.selected_pad = 5;
            let (pad_worker, pad_entered_rx, pad_release_tx, pad_done_rx) = barrier_pad_worker();
            studio.library.pad_load.worker = Some(pad_worker);
            let (entered_rx, release_tx) = inject_blocked_drop_classifier(&mut studio);
            send_drop_at(&mut studio, &ctx, Pos2::new(30.0, 20.0), file.clone());
            assert_eq!(
                entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
                file
            );
            release_tx.send(()).unwrap();
            wait_drop_classifier_idle(&mut studio, &ctx);
            pad_entered_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("OS selected decoder entered");
            pad_release_tx.send(()).unwrap();
            pad_done_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("OS selected decode result delivered");
            studio.poll_factory(&ctx);
            assert_eq!(studio.drum_ui.selected_pad, 3);
            assert!(
                studio.status.contains(&format!(
                    "pad 04 now plays {label} · undo restores the previous sample"
                )),
                "{}",
                studio.status
            );
            drop(release_tx);
            drop(pad_release_tx);
            let _ = fs::remove_dir_all(dir);
        }

        // OS drop whose selection is suppressed by newer navigation: sample
        // still updates and OS copy includes the sample label, not hot-swapped.
        {
            let (mut studio, track, dir) = drum_rack_studio("copy-os-suppressed");
            let file = dir.join("copy-os-suppressed.wav");
            write_test_wav(&file, 2_400, 48_000);
            let sample = SampleRef::File { path: file.clone() };
            let label = sample.label();
            prepare_pad_drop_ui(&mut studio, track);
            let (pad_worker, pad_entered_rx, pad_release_tx, pad_done_rx) = barrier_pad_worker();
            studio.library.pad_load.worker = Some(pad_worker);
            let (entered_rx, release_tx) = inject_blocked_drop_classifier(&mut studio);
            send_drop_at(&mut studio, &ctx, Pos2::new(30.0, 20.0), file.clone());
            assert_eq!(
                entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
                file
            );
            release_tx.send(()).unwrap();
            wait_drop_classifier_idle(&mut studio, &ctx);
            pad_entered_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("OS suppressed decoder entered");
            studio.drum_ui.selected_pad = 4;
            pad_release_tx.send(()).unwrap();
            pad_done_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("OS suppressed decode result delivered");
            studio.poll_factory(&ctx);
            assert_eq!(
                studio.drum_ui.selected_pad, 4,
                "newer A4 navigation preserved"
            );
            assert_eq!(
                pad_sample_in_bank(&studio, track, daw_core::drum_rack::DrumBank::A, 3),
                Some(sample)
            );
            assert!(
                studio.status.contains(&format!(
                    "pad 04 now plays {label} · undo restores the previous sample"
                )),
                "{}",
                studio.status
            );
            assert!(
                !studio.status.contains("hot-swapped pad"),
                "{}",
                studio.status
            );
            drop(release_tx);
            drop(pad_release_tx);
            let _ = fs::remove_dir_all(dir);
        }

        // Library hot-swap source keeps the concise Library copy without label.
        {
            let (mut studio, track, dir) = drum_rack_studio("copy-library");
            let file = dir.join("copy-library-source.wav");
            write_test_wav(&file, 2_400, 48_000);
            let sample = SampleRef::File { path: file.clone() };
            let label = sample.label();
            prepare_pad_drop_ui(&mut studio, track);
            studio.drum_ui.selected_pad = 5;
            studio.library.hot_swap = Some(HotSwapTarget::Pad {
                track,
                bank: daw_core::drum_rack::DrumBank::A,
                pad: 3,
            });
            let (pad_worker, pad_entered_rx, pad_release_tx, pad_done_rx) = barrier_pad_worker();
            studio.library.pad_load.worker = Some(pad_worker);
            assert!(studio.apply_hot_swap_item(&LibraryItem::Sample(file)));
            pad_entered_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("Library decoder entered");
            pad_release_tx.send(()).unwrap();
            pad_done_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("Library decode result delivered");
            studio.poll_factory(&ctx);
            assert_eq!(studio.drum_ui.selected_pad, 5);
            assert_eq!(
                pad_sample_in_bank(&studio, track, daw_core::drum_rack::DrumBank::A, 3),
                Some(sample)
            );
            assert!(
                studio
                    .status
                    .contains("hot-swapped pad 04 · undo restores the previous sample"),
                "{}",
                studio.status
            );
            assert!(!studio.status.contains("now plays"), "{}", studio.status);
            assert!(!studio.status.contains(&label), "{}", studio.status);
            drop(pad_release_tx);
            let _ = fs::remove_dir_all(dir);
        }

        // Unarmed Library activation async completion matches the immediate
        // `loaded into pad` copy instead of claiming a hot-swap.
        {
            let (mut studio, track, dir) = drum_rack_studio("copy-library-unarmed");
            let file = dir.join("copy-library-unarmed.wav");
            write_test_wav(&file, 2_400, 48_000);
            let sample = SampleRef::File { path: file.clone() };
            let label = sample.label();
            prepare_pad_drop_ui(&mut studio, track);
            studio.drum_ui.selected_pad = 3;
            let (pad_worker, pad_entered_rx, pad_release_tx, pad_done_rx) = barrier_pad_worker();
            studio.library.pad_load.worker = Some(pad_worker);
            studio.activate_library_item(LibraryItem::Sample(file));
            pad_entered_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("unarmed Library decoder entered");
            pad_release_tx.send(()).unwrap();
            pad_done_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("unarmed Library decode result delivered");
            studio.poll_factory(&ctx);
            assert_eq!(studio.drum_ui.selected_pad, 3);
            assert_eq!(
                pad_sample_in_bank(&studio, track, daw_core::drum_rack::DrumBank::A, 3),
                Some(sample)
            );
            assert!(
                studio
                    .status
                    .contains("loaded into pad 04 · undo restores the previous sample"),
                "{}",
                studio.status
            );
            assert!(!studio.status.contains("hot-swapped"), "{}", studio.status);
            assert!(!studio.status.contains("now plays"), "{}", studio.status);
            assert!(!studio.status.contains(&label), "{}", studio.status);
            drop(pad_release_tx);
            let _ = fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn identical_coalescing_origin_changes_assert_completion_copy() {
        let ctx = eg_test_context();
        let pairs = [
            ("os", "armed"),
            ("os", "unarmed"),
            ("armed", "unarmed"),
            ("unarmed", "armed"),
            ("armed", "os"),
            ("unarmed", "os"),
        ];
        for queued in [false, true] {
            for (initial_origin, final_origin) in pairs {
                let tag = format!(
                    "coalesce-origin-{}-{}-{}",
                    if queued { "queued" } else { "started" },
                    initial_origin,
                    final_origin
                );
                let (mut studio, track, dir) = drum_rack_studio(&tag);
                let x = dir.join("origin-x.wav");
                let dummy = dir.join("origin-dummy.wav");
                write_test_wav(&x, 2_400, 48_000);
                write_test_wav(&dummy, 2_400, 48_000);
                prepare_pad_drop_ui(&mut studio, track);
                studio.drum_ui.selected_pad = 3;
                let (pad_worker, pad_entered_rx, pad_release_tx, pad_done_rx) =
                    barrier_pad_worker();
                studio.library.pad_load.worker = Some(pad_worker);
                let (entered_rx, release_tx) = inject_blocked_drop_classifier(&mut studio);
                let x_ref = SampleRef::File { path: x.clone() };
                let x_label = x_ref.label();

                let request_origin =
                    |studio: &mut Studio,
                     origin: &str,
                     classifier: &std::sync::mpsc::Receiver<PathBuf>,
                     release: &std::sync::mpsc::Sender<()>| {
                        match origin {
                            "os" => {
                                send_drop_at(studio, &ctx, Pos2::new(30.0, 20.0), x.clone());
                                assert_eq!(
                                    classifier.recv_timeout(Duration::from_secs(2)).unwrap(),
                                    x
                                );
                                release.send(()).unwrap();
                                wait_drop_classifier_idle(studio, &ctx);
                            }
                            "armed" => {
                                studio.library.hot_swap = Some(HotSwapTarget::Pad {
                                    track,
                                    bank: daw_core::drum_rack::DrumBank::A,
                                    pad: 3,
                                });
                                assert!(
                                    studio.apply_hot_swap_item(&LibraryItem::Sample(x.clone()))
                                );
                            }
                            "unarmed" => {
                                studio.library.hot_swap = None;
                                studio.drum_ui.selected_pad = 3;
                                studio.activate_library_item(LibraryItem::Sample(x.clone()));
                            }
                            _ => unreachable!(),
                        }
                    };

                if queued {
                    assert!(matches!(
                        studio.request_pad_sample_swap(
                            track,
                            daw_core::drum_rack::DrumBank::A,
                            5,
                            SampleRef::File { path: dummy },
                            false,
                        ),
                        PadSwapOutcome::Pending
                    ));
                    pad_entered_rx
                        .recv_timeout(Duration::from_secs(2))
                        .expect("dummy decoder entered");
                    assert!(studio.library.pad_load.pending.is_some());
                }
                request_origin(&mut studio, initial_origin, &entered_rx, &release_tx);
                if !queued {
                    pad_entered_rx
                        .recv_timeout(Duration::from_secs(2))
                        .expect("initial X decoder entered");
                }
                let started_before = Arc::clone(
                    &studio
                        .library
                        .pad_load
                        .pending
                        .as_ref()
                        .expect("initial pending X")
                        .started,
                );
                request_origin(&mut studio, final_origin, &entered_rx, &release_tx);
                let pending_after = studio
                    .library
                    .pad_load
                    .pending
                    .as_ref()
                    .expect("coalesced pending X");
                assert!(
                    !pending_after
                        .started
                        .load(std::sync::atomic::Ordering::Acquire),
                    "{tag}: coalesced decode waits behind the blocked worker"
                );
                if queued {
                    assert!(
                        Arc::ptr_eq(&started_before, &pending_after.started),
                        "{tag}: queued coalescing must mutate the existing not-started pending job"
                    );
                } else {
                    assert!(
                        !Arc::ptr_eq(&started_before, &pending_after.started),
                        "{tag}: started coalescing must cancel and re-enqueue with a fresh pending Arc"
                    );
                }
                if queued {
                    // Release the canceled dummy; the coalesced queued X job
                    // is next and starts from its own decoder barrier.
                    pad_release_tx.send(()).unwrap();
                    pad_entered_rx
                        .recv_timeout(Duration::from_secs(2))
                        .expect("coalesced queued X decoder entered");
                } else {
                    // Release the canceled initial X; the restarted latest-origin
                    // job enters next.
                    pad_release_tx.send(()).unwrap();
                    pad_entered_rx
                        .recv_timeout(Duration::from_secs(2))
                        .expect("restarted coalesced X decoder entered");
                }
                pad_release_tx.send(()).unwrap();
                pad_done_rx
                    .recv_timeout(Duration::from_secs(2))
                    .expect("coalesced X decode result delivered");
                pump_pad_load(&mut studio, &ctx, |studio| {
                    pad_sample(studio, track, 3) == Some(x_ref.clone())
                        && studio.library.pad_load.pending.is_none()
                });
                match final_origin {
                    "os" => {
                        assert!(
                            studio.status.contains(&format!(
                                "pad 04 now plays {x_label} · undo restores the previous sample"
                            )),
                            "{tag}: OS completion copy: {}",
                            studio.status
                        );
                        assert!(
                            !studio.status.contains("hot-swapped pad"),
                            "{tag}: {}",
                            studio.status
                        );
                        assert!(
                            !studio.status.contains("loaded into pad"),
                            "{tag}: {}",
                            studio.status
                        );
                    }
                    "armed" => {
                        assert!(
                            studio
                                .status
                                .contains("hot-swapped pad 04 · undo restores the previous sample"),
                            "{tag}: armed Library completion copy: {}",
                            studio.status
                        );
                        assert!(
                            !studio.status.contains("now plays"),
                            "{tag}: {}",
                            studio.status
                        );
                        assert!(
                            !studio.status.contains(&x_label),
                            "{tag}: {}",
                            studio.status
                        );
                        assert!(
                            !studio.status.contains("loaded into pad"),
                            "{tag}: {}",
                            studio.status
                        );
                    }
                    "unarmed" => {
                        assert!(
                            studio
                                .status
                                .contains("loaded into pad 04 · undo restores the previous sample"),
                            "{tag}: unarmed Library completion copy: {}",
                            studio.status
                        );
                        assert!(
                            !studio.status.contains("now plays"),
                            "{tag}: {}",
                            studio.status
                        );
                        assert!(
                            !studio.status.contains("hot-swapped"),
                            "{tag}: {}",
                            studio.status
                        );
                        assert!(
                            !studio.status.contains(&x_label),
                            "{tag}: {}",
                            studio.status
                        );
                    }
                    _ => unreachable!(),
                }
                drop(release_tx);
                drop(pad_release_tx);
                let _ = fs::remove_dir_all(dir);
            }
        }
    }

    struct ScratchDir(PathBuf);

    impl Drop for ScratchDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn full_frame_raw(events: Vec<egui::Event>) -> egui::RawInput {
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1600.0, 1000.0))),
            events,
            ..Default::default()
        }
    }

    fn suppress_history_test_midi(studio: &mut Studio) {
        // The discovery guard uses saturating elapsed time. Keep it closed
        // well beyond the test timeout, without disabling injected receivers.
        studio.midi_last_scan = Some(Instant::now() + Duration::from_secs(86_400));
        studio.midi_ports.clear();
        studio.midi_global_mappings.clear();
    }

    fn locate_master_fader_slot(
        ctx: &egui::Context,
        studio: &mut Studio,
        frame: &mut eframe::Frame,
    ) -> Rect {
        for _ in 0..3 {
            studio.midi_last_scan = Some(Instant::now() + Duration::from_secs(86_400));
            let output = ctx.run(full_frame_raw(Vec::new()), |ctx| {
                eframe::App::update(studio, ctx, frame)
            });
            let label = output.shapes.iter().find_map(|shape| match &shape.shape {
                egui::epaint::Shape::Text(text) if text.galley.text().contains("LEVEL · PEAK") => {
                    Some(text.pos + text.galley.size() / 2.0)
                }
                _ => None,
            });
            let Some(label) = label else { continue };
            let mut candidates: Vec<Rect> = output
                .shapes
                .iter()
                .filter_map(|shape| match &shape.shape {
                    egui::epaint::Shape::Rect(rect)
                        if rect.rect.width() >= 3.0
                            && rect.rect.width() <= 5.0
                            && rect.rect.height() >= 60.0
                            && rect.rect.top() > label.y
                            && rect.rect.center().x < label.x =>
                    {
                        Some(rect.rect)
                    }
                    _ => None,
                })
                .collect();
            candidates.sort_by(|a, b| {
                (label.x - a.center().x)
                    .abs()
                    .partial_cmp(&(label.x - b.center().x).abs())
                    .unwrap()
            });
            if let Some(slot) = candidates.into_iter().next() {
                return slot;
            }
        }
        panic!("master level fader slot");
    }

    fn run_pad_recipe_frame_case(pad_ready_before_press: bool, early_midi: bool) {
        let ctx = eg_test_context();
        let tag = format!(
            "frame-{}-{}",
            if pad_ready_before_press {
                "press"
            } else {
                "release"
            },
            if early_midi { "midi" } else { "plain" }
        );
        let (mut studio, track, dir) = drum_rack_studio(&tag);
        let _scratch = ScratchDir(dir.clone());
        suppress_history_test_midi(&mut studio);
        let old_kick = dir.join("old-kick.wav");
        let new_path = dir.join("frame-new.wav");
        write_test_wav(&old_kick, 2_400, 48_000);
        write_test_wav(&new_path, 2_400, 48_000);
        let old_ref = SampleRef::File {
            path: old_kick.clone(),
        };
        let new_ref = SampleRef::File {
            path: new_path.clone(),
        };
        studio.view = View::Arrangement;
        studio.detail = Detail::Channel;
        studio.project.master.volume = 1.0;
        studio
            .project
            .master
            .effects
            .push(BuiltinEffect::new(BuiltinEffectKind::Eq3));
        let mut midi_tx = None;
        if early_midi {
            studio.midi_ports.insert(
                "Virtual".into(),
                MidiPortSetting {
                    remote: true,
                    ..Default::default()
                },
            );
            studio.project.midi_mappings.push(MidiMapping {
                port: "Virtual".into(),
                channel: None,
                control: MidiControl::Cc(7),
                mode: MidiLearnMode::Absolute,
                min: 0.0,
                max: 1.0,
                takeover: MidiTakeover::Jump,
                target: MidiTarget::Param(AutomationTarget::MasterVolume),
            });
            let (tx, rx) = std::sync::mpsc::channel::<RoutedMidi>();
            studio.midi_receivers.push(("Virtual".into(), rx));
            midi_tx = Some(tx);
        }
        studio.history = ProjectHistory::new(&studio.project);
        let baseline_selection = studio.editor_selection();
        studio
            .history
            .observe(&mut studio.project, baseline_selection, false);
        studio.library.hot_swap = Some(HotSwapTarget::Pad {
            track,
            bank: daw_core::drum_rack::DrumBank::A,
            pad: 3,
        });
        let (pad_worker, pad_entered_rx, pad_release_tx, pad_done_rx) = barrier_pad_worker();
        studio.library.pad_load.worker = Some(pad_worker);
        assert!(studio.apply_hot_swap_item(&LibraryItem::Sample(new_path.clone())));
        pad_entered_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("armed pad decoder entered");
        studio.request_recipe(daw_core::MasteringRecipe::CleanFinish, None);
        assert!(
            matches!(
                studio.mastering.pending,
                Some(PendingMasteringApply::Recipe { .. })
            ),
            "existing master chain must open recipe preview"
        );
        let before_master = studio.project.master.clone();
        let recipe_kinds: Vec<_> = daw_core::recipe_effects(daw_core::MasteringRecipe::CleanFinish)
            .into_iter()
            .map(|effect| effect.kind)
            .collect();
        let expected_kinds: Vec<_> = before_master
            .effects
            .iter()
            .map(|effect| effect.kind)
            .chain(recipe_kinds)
            .collect();
        let mut frame = eframe::Frame::_new_kittest();
        let mut button_pos = None;
        for _ in 0..3 {
            let preview = ctx.run(full_frame_raw(Vec::new()), |ctx| {
                eframe::App::update(&mut studio, ctx, &mut frame)
            });
            for shape in &preview.shapes {
                if let egui::epaint::Shape::Text(text) = &shape.shape
                    && text.galley.text().contains("append chain")
                {
                    button_pos = Some(text.pos + text.galley.size() / 2.0);
                    break;
                }
            }
            if button_pos.is_some() {
                break;
            }
        }
        let button_pos = button_pos.expect("append chain button text in recipe preview");
        let send_midi = |tx: &Option<std::sync::mpsc::Sender<RoutedMidi>>| {
            if let Some(tx) = tx {
                tx.send(RoutedMidi {
                    port: std::sync::Arc::from("Virtual"),
                    event: MidiInputEvent::ControlChange {
                        channel: 0,
                        controller: 7,
                        value: 127,
                    },
                    time_ns: 0,
                    node: None,
                    delivered: false,
                    retrigger_release: None,
                    delivery_id: 0,
                })
                .unwrap();
            }
        };
        if pad_ready_before_press {
            pad_release_tx.send(()).unwrap();
            pad_done_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("pad decode result delivered before press frame");
            send_midi(&midi_tx);
        }
        let _ = ctx.run(
            full_frame_raw(vec![
                egui::Event::PointerMoved(button_pos),
                egui::Event::PointerButton {
                    pos: button_pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ]),
            |ctx| eframe::App::update(&mut studio, ctx, &mut frame),
        );
        assert!(
            studio.mastering.pending.is_some(),
            "confirm button must not apply on press"
        );
        assert_eq!(
            pad_sample(&studio, track, 3),
            Some(if pad_ready_before_press {
                new_ref.clone()
            } else {
                old_ref.clone()
            }),
            "pad state after press frame"
        );
        assert_eq!(
            studio.project.master.effects, before_master.effects,
            "recipe chain must remain unchanged after press frame"
        );
        if early_midi {
            assert_eq!(
                studio.project.master.volume,
                if pad_ready_before_press { 4.0 } else { 1.0 },
                "MIDI edit timing after press frame"
            );
        }
        if !pad_ready_before_press {
            pad_release_tx.send(()).unwrap();
            pad_done_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("pad decode result delivered before release frame");
            send_midi(&midi_tx);
        }
        let _ = ctx.run(
            full_frame_raw(vec![egui::Event::PointerButton {
                pos: button_pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }]),
            |ctx| eframe::App::update(&mut studio, ctx, &mut frame),
        );
        // Verify exact pad + recipe state immediately after the release frame
        // and before any idle/History-finalize frame.
        assert!(
            studio.mastering.pending.is_none(),
            "release frame should confirm recipe"
        );
        assert_eq!(
            pad_sample(&studio, track, 3),
            Some(new_ref.clone()),
            "pad sample immediately after release frame"
        );
        assert_eq!(
            studio
                .project
                .master
                .effects
                .iter()
                .map(|effect| effect.kind)
                .collect::<Vec<_>>(),
            expected_kinds,
            "exact recipe append order immediately after release"
        );
        assert_eq!(
            studio.project.master.effects[..before_master.effects.len()],
            before_master.effects[..],
            "existing master effect preserved at prefix"
        );
        if early_midi {
            assert_eq!(studio.project.master.volume, 4.0);
        }
        let after_master = studio.project.master.clone();
        let _ = ctx.run(full_frame_raw(Vec::new()), |ctx| {
            eframe::App::update(&mut studio, ctx, &mut frame)
        });
        assert_eq!(
            pad_sample(&studio, track, 3),
            Some(new_ref.clone()),
            "idle frame must not alter committed pad"
        );
        assert_eq!(
            studio.project.master, after_master,
            "idle frame must not alter committed recipe state"
        );
        assert!(
            studio.midi_connections.is_empty(),
            "suppressed MIDI discovery must not open physical connections"
        );
        if early_midi {
            assert_eq!(studio.midi_receivers.len(), 1, "injected receiver retained");
        }
        if early_midi {
            assert_eq!(
                studio.history.undo_len(),
                3,
                "MIDI edit, pad commit and recipe must be separate undo steps"
            );
            studio.history_step(false);
            assert_eq!(studio.project.master.volume, 4.0);
            assert_eq!(studio.project.master.effects, before_master.effects);
            assert_eq!(pad_sample(&studio, track, 3), Some(new_ref.clone()));
            studio.history_step(false);
            assert_eq!(studio.project.master.volume, 4.0);
            assert_eq!(studio.project.master.effects, before_master.effects);
            assert_eq!(pad_sample(&studio, track, 3), Some(old_ref.clone()));
            studio.history_step(false);
            assert_eq!(studio.project.master.volume, 1.0);
            assert_eq!(studio.project.master.effects, before_master.effects);
            assert_eq!(pad_sample(&studio, track, 3), Some(old_ref.clone()));
            studio.history_step(true);
            assert_eq!(studio.project.master.volume, 4.0);
            assert_eq!(studio.project.master.effects, before_master.effects);
            assert_eq!(pad_sample(&studio, track, 3), Some(old_ref.clone()));
            studio.history_step(true);
            assert_eq!(studio.project.master.volume, 4.0);
            assert_eq!(studio.project.master.effects, before_master.effects);
            assert_eq!(pad_sample(&studio, track, 3), Some(new_ref.clone()));
            studio.history_step(true);
            assert_eq!(studio.project.master, after_master);
            assert_eq!(pad_sample(&studio, track, 3), Some(new_ref.clone()));
        } else {
            assert_eq!(
                studio.history.undo_len(),
                2,
                "pad commit and recipe must be separate undo steps"
            );
            studio.history_step(false);
            assert_eq!(studio.project.master.effects, before_master.effects);
            assert_eq!(studio.project.master.volume, 1.0);
            assert_eq!(pad_sample(&studio, track, 3), Some(new_ref.clone()));
            studio.history_step(false);
            assert_eq!(studio.project.master.effects, before_master.effects);
            assert_eq!(pad_sample(&studio, track, 3), Some(old_ref.clone()));
            studio.history_step(true);
            assert_eq!(studio.project.master.effects, before_master.effects);
            assert_eq!(pad_sample(&studio, track, 3), Some(new_ref.clone()));
            studio.history_step(true);
            assert_eq!(studio.project.master, after_master);
            assert_eq!(pad_sample(&studio, track, 3), Some(new_ref.clone()));
        }
        assert!(
            studio.midi_connections.is_empty(),
            "suppressed MIDI discovery must not open physical connections"
        );
        if early_midi {
            assert_eq!(studio.midi_receivers.len(), 1, "injected receiver retained");
        }
        drop(midi_tx);
    }

    fn run_active_master_drag_case(return_to_origin: bool) {
        let ctx = eg_test_context();
        let tag = if return_to_origin {
            "frame-drag-origin"
        } else {
            "frame-drag-changed"
        };
        let (mut studio, track, dir) = drum_rack_studio(tag);
        let _scratch = ScratchDir(dir.clone());
        suppress_history_test_midi(&mut studio);
        let old_kick = dir.join("old-kick.wav");
        let new_path = dir.join("frame-drag-new.wav");
        write_test_wav(&old_kick, 2_400, 48_000);
        write_test_wav(&new_path, 2_400, 48_000);
        let old_ref = SampleRef::File {
            path: old_kick.clone(),
        };
        let new_ref = SampleRef::File {
            path: new_path.clone(),
        };
        studio.view = View::Arrangement;
        studio.detail = Detail::Mixer;
        studio.project.master.volume = 1.5;
        studio.history = ProjectHistory::new(&studio.project);
        let baseline_selection = studio.editor_selection();
        studio
            .history
            .observe(&mut studio.project, baseline_selection, false);
        studio.library.hot_swap = Some(HotSwapTarget::Pad {
            track,
            bank: daw_core::drum_rack::DrumBank::A,
            pad: 3,
        });
        let (pad_worker, pad_entered_rx, pad_release_tx, pad_done_rx) = barrier_pad_worker();
        studio.library.pad_load.worker = Some(pad_worker);
        assert!(studio.apply_hot_swap_item(&LibraryItem::Sample(new_path.clone())));
        pad_entered_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("armed pad decoder entered");
        let mut frame = eframe::Frame::_new_kittest();
        let slot = locate_master_fader_slot(&ctx, &mut studio, &mut frame);
        let center = slot.center();
        let press_frame = ctx.run(
            full_frame_raw(vec![
                egui::Event::PointerMoved(center),
                egui::Event::PointerButton {
                    pos: center,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ]),
            |ctx| eframe::App::update(&mut studio, ctx, &mut frame),
        );
        drop(press_frame);
        assert_eq!(studio.project.master.volume, 1.5);
        let drag_pos = Pos2::new(center.x, center.y + 30.0);
        let _ = ctx.run(
            full_frame_raw(vec![egui::Event::PointerMoved(drag_pos)]),
            |ctx| eframe::App::update(&mut studio, ctx, &mut frame),
        );
        let dragged_volume = studio.project.master.volume;
        assert!(
            dragged_volume < 1.5 && dragged_volume > 0.5,
            "live master drag changed level: {dragged_volume}"
        );
        pad_release_tx.send(()).unwrap();
        pad_done_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("pad decode result delivered during active drag");
        let frame_c_events = if return_to_origin {
            vec![egui::Event::PointerMoved(Pos2::new(
                center.x,
                center.y - 20.0,
            ))]
        } else {
            Vec::new()
        };
        let _ = ctx.run(full_frame_raw(frame_c_events), |ctx| {
            eframe::App::update(&mut studio, ctx, &mut frame)
        });
        // While the pointer-held project-edit gesture is active, the decoded
        // pad result must remain staged with the old pad live and no published
        // pad/fader History entry until release.
        assert_eq!(
            pad_sample(&studio, track, 3),
            Some(old_ref.clone()),
            "active gesture stages decoded pad result and keeps old pad live"
        );
        assert_eq!(
            studio.history.undo_len(),
            0,
            "no History entry publishes while the gesture remains active"
        );
        if return_to_origin {
            assert_eq!(studio.project.master.volume, 1.5);
        } else {
            assert_eq!(studio.project.master.volume, dragged_volume);
        }
        let release_pos = if return_to_origin {
            Pos2::new(center.x, center.y - 20.0)
        } else {
            drag_pos
        };
        let _ = ctx.run(
            full_frame_raw(vec![egui::Event::PointerButton {
                pos: release_pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }]),
            |ctx| eframe::App::update(&mut studio, ctx, &mut frame),
        );
        // Staged result applies on the release frame with independent History
        // entries, before any idle frame.
        assert_eq!(
            pad_sample(&studio, track, 3),
            Some(new_ref.clone()),
            "staged pad applies on release frame"
        );
        if return_to_origin {
            assert_eq!(studio.project.master.volume, 1.5);
            assert_eq!(
                studio.history.undo_len(),
                1,
                "net-zero drag must not swallow or duplicate the pad entry"
            );
        } else {
            assert_eq!(studio.project.master.volume, dragged_volume);
            assert_eq!(
                studio.history.undo_len(),
                2,
                "active fader drag and pad commit must be independent undo entries"
            );
        }
        let _ = ctx.run(full_frame_raw(Vec::new()), |ctx| {
            eframe::App::update(&mut studio, ctx, &mut frame)
        });
        assert_eq!(
            pad_sample(&studio, track, 3),
            Some(new_ref.clone()),
            "idle frame must not alter applied staged pad"
        );
        if return_to_origin {
            assert_eq!(studio.project.master.volume, 1.5);
            assert_eq!(studio.history.undo_len(), 1);
            studio.history_step(false);
            assert_eq!(pad_sample(&studio, track, 3), Some(old_ref.clone()));
            assert_eq!(studio.project.master.volume, 1.5);
            studio.history_step(true);
            assert_eq!(pad_sample(&studio, track, 3), Some(new_ref.clone()));
            assert_eq!(studio.project.master.volume, 1.5);
        } else {
            assert_eq!(studio.project.master.volume, dragged_volume);
            assert_eq!(studio.history.undo_len(), 2);
            studio.history_step(false);
            assert_eq!(
                pad_sample(&studio, track, 3),
                Some(old_ref.clone()),
                "first undo restores pad"
            );
            assert_eq!(
                studio.project.master.volume, dragged_volume,
                "first undo preserves the active drag's final level"
            );
            studio.history_step(false);
            assert_eq!(pad_sample(&studio, track, 3), Some(old_ref.clone()));
            assert_eq!(studio.project.master.volume, 1.5);
            studio.history_step(true);
            assert_eq!(pad_sample(&studio, track, 3), Some(old_ref.clone()));
            assert_eq!(studio.project.master.volume, dragged_volume);
            studio.history_step(true);
            assert_eq!(pad_sample(&studio, track, 3), Some(new_ref.clone()));
            assert_eq!(studio.project.master.volume, dragged_volume);
        }
        drop(pad_release_tx);
    }

    fn run_held_drag_midi_case(same_target: bool) {
        let ctx = eg_test_context();
        let tag = if same_target {
            "held-drag-midi-same"
        } else {
            "held-drag-midi-disjoint"
        };
        let (mut studio, track, dir) = drum_rack_studio(tag);
        let _scratch = ScratchDir(dir.clone());
        suppress_history_test_midi(&mut studio);
        write_test_wav(&dir.join("old-kick.wav"), 2_400, 48_000);
        studio.view = View::Arrangement;
        studio.detail = Detail::Mixer;
        studio.project.master.volume = 1.5;
        studio.project.track_mut(track).unwrap().volume = 0.75;
        studio.midi_ports.insert(
            "Virtual".into(),
            MidiPortSetting {
                remote: true,
                ..Default::default()
            },
        );
        let midi_target = if same_target {
            AutomationTarget::MasterVolume
        } else {
            AutomationTarget::Volume
        };
        studio.project.midi_mappings.push(MidiMapping {
            port: "Virtual".into(),
            channel: None,
            control: MidiControl::Cc(7),
            mode: MidiLearnMode::Absolute,
            min: 0.0,
            max: 1.0,
            takeover: MidiTakeover::Jump,
            target: MidiTarget::Param(midi_target),
        });
        let (midi_tx, midi_rx) = std::sync::mpsc::channel::<RoutedMidi>();
        studio.midi_receivers.push(("Virtual".into(), midi_rx));
        studio.history = ProjectHistory::new(&studio.project);
        let selection = studio.editor_selection();
        studio
            .history
            .observe(&mut studio.project, selection, false);
        let mut frame = eframe::Frame::_new_kittest();
        let slot = locate_master_fader_slot(&ctx, &mut studio, &mut frame);
        let center = slot.center();
        let _ = ctx.run(
            full_frame_raw(vec![
                egui::Event::PointerMoved(center),
                egui::Event::PointerButton {
                    pos: center,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ]),
            |ctx| eframe::App::update(&mut studio, ctx, &mut frame),
        );
        assert_eq!(studio.project.master.volume, 1.5);
        let drag_pos = Pos2::new(center.x, center.y + 30.0);
        let _ = ctx.run(
            full_frame_raw(vec![egui::Event::PointerMoved(drag_pos)]),
            |ctx| eframe::App::update(&mut studio, ctx, &mut frame),
        );
        let dragged_volume = studio.project.master.volume;
        assert!(
            dragged_volume < 1.5 && dragged_volume > 0.5,
            "live master drag changed level: {dragged_volume}"
        );
        midi_tx
            .send(RoutedMidi {
                port: std::sync::Arc::from("Virtual"),
                event: MidiInputEvent::ControlChange {
                    channel: 0,
                    controller: 7,
                    value: 127,
                },
                time_ns: 0,
                node: None,
                delivered: false,
                retrigger_release: None,
                delivery_id: 0,
            })
            .unwrap();
        studio.midi_last_scan = Some(Instant::now() + Duration::from_secs(86_400));
        let _ = ctx.run(full_frame_raw(Vec::new()), |ctx| {
            eframe::App::update(&mut studio, ctx, &mut frame)
        });
        if same_target {
            assert_eq!(
                studio.project.master.volume, 4.0,
                "MIDI same-target write is live while drag held"
            );
            assert_eq!(studio.project.track_mut(track).unwrap().volume, 0.75);
        } else {
            assert_eq!(
                studio.project.master.volume, dragged_volume,
                "disjoint MIDI write must not disturb held fader"
            );
            assert_eq!(
                studio.project.track_mut(track).unwrap().volume,
                2.0,
                "disjoint MIDI track-volume write is live"
            );
        }
        let _ = ctx.run(
            full_frame_raw(vec![egui::Event::PointerButton {
                pos: drag_pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }]),
            |ctx| eframe::App::update(&mut studio, ctx, &mut frame),
        );
        assert!(
            studio.midi_connections.is_empty(),
            "suppressed MIDI discovery must not open physical connections"
        );
        assert_eq!(studio.midi_receivers.len(), 1, "injected receiver retained");
        if same_target {
            assert_eq!(studio.project.master.volume, 4.0);
            assert_eq!(studio.project.track_mut(track).unwrap().volume, 0.75);
            assert_eq!(
                studio.history.undo_len(),
                1,
                "same-write-target MIDI belongs to the active gesture transaction"
            );
            studio.history_step(false);
            assert_eq!(studio.project.master.volume, 1.5);
            assert_eq!(studio.project.track_mut(track).unwrap().volume, 0.75);
            studio.history_step(true);
            assert_eq!(studio.project.master.volume, 4.0);
            assert_eq!(studio.project.track_mut(track).unwrap().volume, 0.75);
        } else {
            assert_eq!(studio.project.master.volume, dragged_volume);
            assert_eq!(studio.project.track_mut(track).unwrap().volume, 2.0);
            assert_eq!(
                studio.history.undo_len(),
                2,
                "disjoint MIDI edit and active gesture require edit-specific entries"
            );
            studio.history_step(false);
            assert_eq!(
                studio.project.master.volume, 1.5,
                "newest gesture Undo restores only master fader"
            );
            assert_eq!(
                studio.project.track_mut(track).unwrap().volume,
                2.0,
                "gesture Undo must not revert disjoint MIDI edit"
            );
            studio.history_step(false);
            assert_eq!(studio.project.master.volume, 1.5);
            assert_eq!(studio.project.track_mut(track).unwrap().volume, 0.75);
            studio.history_step(true);
            assert_eq!(studio.project.master.volume, 1.5);
            assert_eq!(studio.project.track_mut(track).unwrap().volume, 2.0);
            studio.history_step(true);
            assert_eq!(studio.project.master.volume, dragged_volume);
            assert_eq!(studio.project.track_mut(track).unwrap().volume, 2.0);
        }
        assert!(
            studio.midi_connections.is_empty(),
            "held-drag MIDI test must not open physical MIDI connections"
        );
        assert_eq!(studio.midi_receivers.len(), 1, "injected receiver retained");
        drop(midi_tx);
    }

    struct StagedDragHarness {
        studio: Studio,
        track: u64,
        frame: eframe::Frame,
        _scratch: ScratchDir,
        drag_pos: Pos2,
        dragged_volume: f32,
        old_ref: SampleRef,
        new_ref: SampleRef,
        pad_entered_rx: std::sync::mpsc::Receiver<()>,
        pad_release_tx: std::sync::mpsc::Sender<()>,
        pad_done_rx: std::sync::mpsc::Receiver<()>,
    }

    fn setup_active_drag_with_staged_library_x(
        ctx: &egui::Context,
        tag: &str,
    ) -> StagedDragHarness {
        let (mut studio, track, dir) = drum_rack_studio(tag);
        let scratch = ScratchDir(dir.clone());
        suppress_history_test_midi(&mut studio);
        let old_kick = dir.join("old-kick.wav");
        let new_path = dir.join("frame-drag-new.wav");
        write_test_wav(&old_kick, 2_400, 48_000);
        write_test_wav(&new_path, 2_400, 48_000);
        let old_ref = SampleRef::File { path: old_kick };
        let new_ref = SampleRef::File {
            path: new_path.clone(),
        };
        studio.view = View::Arrangement;
        studio.detail = Detail::Mixer;
        studio.project.master.volume = 1.5;
        studio.history = ProjectHistory::new(&studio.project);
        let selection = studio.editor_selection();
        studio
            .history
            .observe(&mut studio.project, selection, false);
        studio.library.hot_swap = Some(HotSwapTarget::Pad {
            track,
            bank: daw_core::drum_rack::DrumBank::A,
            pad: 3,
        });
        let (pad_worker, pad_entered_rx, pad_release_tx, pad_done_rx) = barrier_pad_worker();
        studio.library.pad_load.worker = Some(pad_worker);
        assert!(studio.apply_hot_swap_item(&LibraryItem::Sample(new_path)));
        pad_entered_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("armed pad decoder entered");
        let mut frame = eframe::Frame::_new_kittest();
        let slot = locate_master_fader_slot(ctx, &mut studio, &mut frame);
        let center = slot.center();
        let _ = ctx.run(
            full_frame_raw(vec![
                egui::Event::PointerMoved(center),
                egui::Event::PointerButton {
                    pos: center,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ]),
            |ctx| eframe::App::update(&mut studio, ctx, &mut frame),
        );
        let drag_pos = Pos2::new(center.x, center.y + 30.0);
        let _ = ctx.run(
            full_frame_raw(vec![egui::Event::PointerMoved(drag_pos)]),
            |ctx| eframe::App::update(&mut studio, ctx, &mut frame),
        );
        let dragged_volume = studio.project.master.volume;
        assert!(dragged_volume < 1.5 && dragged_volume > 0.5);
        pad_release_tx.send(()).unwrap();
        pad_done_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("X decode result delivered during active drag");
        let _ = ctx.run(full_frame_raw(Vec::new()), |ctx| {
            eframe::App::update(&mut studio, ctx, &mut frame)
        });
        assert!(
            studio.midi_connections.is_empty(),
            "staged frame setup must not open physical MIDI connections"
        );
        StagedDragHarness {
            studio,
            track,
            frame,
            _scratch: scratch,
            drag_pos,
            dragged_volume,
            old_ref,
            new_ref,
            pad_entered_rx,
            pad_release_tx,
            pad_done_rx,
        }
    }

    fn release_staged_drag(ctx: &egui::Context, h: &mut StagedDragHarness) {
        let release = egui::Event::PointerButton {
            pos: h.drag_pos,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        };
        let _ = full_frame_step(
            ctx,
            &mut h.studio,
            &mut h.frame,
            vec![release],
            Vec::new(),
            None,
        );
    }

    #[test]
    fn staged_pad_rechecks_release_and_drops_cancelled_or_replaced_work() {
        for case in ["cancel", "replace", "rate", "freeze"] {
            let ctx = eg_test_context();
            let mut h = setup_active_drag_with_staged_library_x(&ctx, &format!("staged-{case}"));
            let studio = &mut h.studio;
            let pending = studio.library.pad_load.pending.as_ref().unwrap();
            assert!(pending.decoded.is_some());
            let pin = pending.pin_token.unwrap();
            match case {
                "cancel" => studio.library.pad_load.cancel_pending(),
                "replace" => {
                    let mut replacement = studio.project.clone();
                    replacement.name = "same rack and pad IDs".into();
                    studio.install_project_at(None, replacement, HashMap::new(), Vec::new());
                    assert!(studio.library.pad_load.pending.is_none());
                }
                "rate" => studio.sample_rate = 44_100,
                "freeze" => {
                    studio.project.track_mut(h.track).unwrap().frozen =
                        Some(daw_core::FrozenRender {
                            path: h._scratch.0.join("freeze.wav"),
                            frames: 48_000,
                        });
                }
                _ => unreachable!(),
            }
            release_staged_drag(&ctx, &mut h);
            pump_full_frame_idle(&ctx, &mut h.studio, &mut h.frame);
            assert_eq!(pad_sample(&h.studio, h.track, 3), Some(h.old_ref), "{case}");
            assert!(h.studio.library.pad_load.pending.is_none());
            assert!(
                h.studio
                    .library
                    .pad_load
                    .lineage
                    .pads
                    .get(&pin.key)
                    .is_none_or(|entry| entry.pins == 0)
            );
            assert_eq!(
                h.studio.history.undo_len(),
                usize::from(case != "replace"),
                "{case}"
            );
        }
    }

    #[test]
    fn staged_pad_held_through_release_until_newer_classifier_decides() {
        let ctx = eg_test_context();
        let mut h = setup_active_drag_with_staged_library_x(&ctx, "staged-while-classifying");
        let studio = &mut h.studio;
        let pending = studio.library.pad_load.pending.as_ref().unwrap();
        let identity = (
            pending.pin_token,
            pending.accepted_epoch,
            pending.intent_seq,
        );
        let started = Arc::clone(&pending.started);
        let y_path = h._scratch.0.join("superseding.wav");
        write_test_wav(&y_path, 2400, 48_000);
        prepare_pad_drop_ui(studio, h.track);
        let (entered, release) = inject_blocked_drop_classifier(studio);
        send_drop_at(
            studio,
            &eg_test_context(),
            Pos2::new(30.0, 20.0),
            y_path.clone(),
        );
        assert_eq!(
            entered.recv_timeout(Duration::from_secs(2)).unwrap(),
            y_path
        );
        studio.detail = Detail::Mixer;
        release_staged_drag(&ctx, &mut h);
        let studio = &mut h.studio;
        let pending = studio.library.pad_load.pending.as_ref().unwrap();
        assert_eq!(
            (
                pending.pin_token,
                pending.accepted_epoch,
                pending.intent_seq
            ),
            identity
        );
        assert!(Arc::ptr_eq(&started, &pending.started) && pending.decoded.is_some());
        assert!(
            studio
                .library
                .pad_load
                .pending_superseded_by_newer_os_pad(pending)
        );
        assert_eq!(pad_sample(studio, h.track, 3), Some(h.old_ref.clone()));
        assert_eq!(studio.history.undo_len(), 1);
        release.send(()).unwrap();
        wait_drop_classifier_idle(studio, &ctx);
        h.pad_entered_rx
            .recv_timeout(Duration::from_secs(2))
            .unwrap();
        h.pad_release_tx.send(()).unwrap();
        h.pad_done_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        pump_full_frame_idle(&ctx, studio, &mut h.frame);
        assert_eq!(
            pad_sample(studio, h.track, 3),
            Some(SampleRef::File { path: y_path })
        );
        assert_eq!(studio.history.undo_len(), 2);
        studio.history_step(false);
        assert_eq!(pad_sample(studio, h.track, 3), Some(h.old_ref));
        assert_eq!(studio.project.master.volume, h.dragged_volume);
    }

    #[test]
    fn staged_pad_waits_for_tap_or_latch_to_end_then_undoes_separately() {
        for latch in [false, true] {
            let ctx = eg_test_context();
            let (mut studio, track, dir) = drum_rack_studio(&format!("staged-tap-latch-{latch}"));
            let _scratch = ScratchDir(dir.clone());
            suppress_history_test_midi(&mut studio);
            let old = pad_sample(&studio, track, 3);
            let path = dir.join("deferred.wav");
            write_test_wav(&path, 2400, 48_000);
            let new = SampleRef::File { path };
            let (worker, entered, release, done) = barrier_pad_worker();
            studio.library.pad_load.worker = Some(worker);
            studio.request_pad_sample_swap(
                track,
                daw_core::drum_rack::DrumBank::A,
                3,
                new.clone(),
                false,
            );
            entered.recv_timeout(Duration::from_secs(2)).unwrap();
            let original = studio.project.clone();
            let mut frame = eframe::Frame::_new_kittest();
            let pos = Pos2::new(2.0, 2.0);
            let button = |pressed| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            if latch {
                studio.automation_record_mode = AutomationRecordMode::Latch;
                studio.automation_armed = true;
                studio.playing = true;
                studio.playback_view = View::Arrangement;
                studio.automation_knob_change(track, AutomationTarget::Pan, 0.3);
                let _ = full_frame_step(
                    &ctx,
                    &mut studio,
                    &mut frame,
                    vec![button(true)],
                    Vec::new(),
                    None,
                );
            } else {
                let now = Instant::now();
                studio.tap_tempo(now - Duration::from_millis(600));
                assert!(studio.tap_tempo(now));
            }
            release.send(()).unwrap();
            done.recv_timeout(Duration::from_secs(2)).unwrap();
            let events = if latch {
                vec![button(false)]
            } else {
                Vec::new()
            };
            let _ = full_frame_step(&ctx, &mut studio, &mut frame, events, Vec::new(), None);
            assert_eq!(studio.history.undo_len(), 0);
            assert!(
                studio
                    .library
                    .pad_load
                    .pending
                    .as_ref()
                    .unwrap()
                    .decoded
                    .is_some()
            );
            assert_eq!(pad_sample(&studio, track, 3), old);
            if latch {
                assert!(studio.automation_gesture.as_ref().unwrap().latch_holding);
                studio.playhead_frame = studio.tick_to_frame(960);
                let _ =
                    full_frame_step(&ctx, &mut studio, &mut frame, Vec::new(), Vec::new(), None);
                assert_eq!(studio.history.undo_len(), 0);
                studio.toggle_automation_arm();
                studio.playing = false;
            } else {
                studio.tap.taps.clear();
            }
            let edited = studio.project.clone();
            assert_ne!(original, edited);
            let _ = full_frame_step(&ctx, &mut studio, &mut frame, Vec::new(), Vec::new(), None);
            assert_eq!(studio.history.undo_len(), 2);
            assert_eq!(pad_sample(&studio, track, 3), Some(new));
            let complete = studio.project.clone();
            studio.history_step(false);
            assert_eq!(studio.project, edited);
            studio.history_step(false);
            assert_eq!(studio.project, original);
            studio.history_step(true);
            assert_eq!(studio.project, edited);
            studio.history_step(true);
            assert_eq!(studio.project, complete);
        }
    }

    #[test]
    fn held_master_drag_midi_same_parameter_follows_same_target_policy() {
        run_held_drag_midi_case(true);
    }

    #[test]
    fn held_master_drag_midi_disjoint_parameter_stays_independent() {
        run_held_drag_midi_case(false);
    }

    #[test]
    fn held_gate_knob_owns_same_target_midi_after_returning_to_origin() {
        let ctx = eg_test_context();
        let (mut studio, track, dir) = drum_rack_studio("held-gate-net-zero");
        let _scratch = ScratchDir(dir);
        suppress_history_test_midi(&mut studio);
        studio.view = View::Arrangement;
        studio.select_master();
        studio.detail_height = 500.0;
        assert!(!studio.automation_write_active());

        let mut gate = BuiltinEffect::new(BuiltinEffectKind::Gate);
        let threshold = daw_core::EffectParam::Threshold as u16;
        let lookahead = daw_core::EffectParam::GateLookahead as u16;
        let initial_threshold = daw_core::params::effect_param_info(gate.kind, threshold)
            .unwrap()
            .denormalize(0.0);
        gate.set_param_value(threshold, initial_threshold);
        for (controller, param) in [(7, threshold), (8, lookahead)] {
            studio.project.midi_mappings.push(MidiMapping {
                port: "Virtual".into(),
                channel: None,
                control: MidiControl::Cc(controller),
                mode: MidiLearnMode::Absolute,
                min: 0.0,
                max: 1.0,
                takeover: MidiTakeover::Jump,
                target: MidiTarget::Param(AutomationTarget::MasterDevice {
                    device_uid: gate.uid,
                    param,
                }),
            });
        }
        studio.project.master.effects.push(gate);
        studio.midi_ports.insert(
            "Virtual".into(),
            MidiPortSetting {
                remote: true,
                ..Default::default()
            },
        );
        let (midi_tx, midi_rx) = std::sync::mpsc::channel::<RoutedMidi>();
        studio.midi_receivers.push(("Virtual".into(), midi_rx));
        let original = studio.project.clone();
        studio.history = ProjectHistory::new(&original);
        let mut frame = eframe::Frame::_new_kittest();
        let step = |studio: &mut Studio, frame: &mut eframe::Frame, events| {
            ctx.run(full_frame_raw(events), |ctx| {
                eframe::App::update(studio, ctx, frame)
            })
        };
        let mut output = step(&mut studio, &mut frame, Vec::new());
        for _ in 0..2 {
            output = step(&mut studio, &mut frame, Vec::new());
        }
        let label = output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::epaint::Shape::Text(text) if text.galley.text() == "thresh" => {
                    Some(text.visual_bounding_rect().center())
                }
                _ => None,
            })
            .expect("GATE threshold label");
        let center = output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::epaint::Shape::Circle(circle)
                    if (circle.center.x - label.x).abs() < 3.0 && circle.center.y < label.y =>
                {
                    Some(circle.center)
                }
                _ => None,
            })
            .max_by(|a, b| a.y.total_cmp(&b.y))
            .expect("GATE threshold knob");
        let button = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let threshold_now = |studio: &Studio| {
            studio.project.master.effects[0].param_values()[usize::from(threshold)]
        };
        let _ = step(
            &mut studio,
            &mut frame,
            vec![egui::Event::PointerMoved(center), button(center, true)],
        );
        let up = center - Vec2::new(0.0, 40.0);
        let _ = step(&mut studio, &mut frame, vec![egui::Event::PointerMoved(up)]);
        assert!(
            threshold_now(&studio) > initial_threshold,
            "first drag moves the GATE threshold"
        );
        let _ = step(
            &mut studio,
            &mut frame,
            vec![egui::Event::PointerMoved(center)],
        );
        assert_eq!(
            threshold_now(&studio),
            initial_threshold,
            "held knob returns exactly to the origin"
        );
        assert!(studio.automation_gesture.is_none());
        assert_eq!(studio.history.undo_len(), 0);

        for (controller, value) in [(7, 64), (8, 127)] {
            midi_tx
                .send(RoutedMidi {
                    port: std::sync::Arc::from("Virtual"),
                    event: MidiInputEvent::ControlChange {
                        channel: 0,
                        controller,
                        value,
                    },
                    time_ns: 0,
                    node: None,
                    delivered: false,
                    retrigger_release: None,
                    delivery_id: 0,
                })
                .unwrap();
        }
        let _ = step(&mut studio, &mut frame, Vec::new());
        let midi_threshold = threshold_now(&studio);
        assert!(
            midi_threshold > initial_threshold,
            "same-target MIDI stays live"
        );
        let mut disjoint = original.clone();
        let ahead = studio.project.master.effects[0].param_values()[usize::from(lookahead)];
        assert!(disjoint.master.effects[0].set_param_value(lookahead, ahead));

        let _ = step(&mut studio, &mut frame, vec![egui::Event::PointerMoved(up)]);
        assert!(
            threshold_now(&studio) > midi_threshold,
            "held GATE knob still drives the parameter"
        );
        let _ = step(&mut studio, &mut frame, vec![button(up, false)]);
        let final_project = studio.project.clone();
        assert_eq!(studio.history.undo_len(), 2);
        studio.history_step(false);
        assert_eq!(
            threshold_now(&studio),
            initial_threshold,
            "one Undo restores the knob's pre-drag value"
        );
        assert_eq!(studio.project, disjoint);
        studio.history_step(false);
        assert_eq!(studio.project, original);
        studio.history_step(true);
        assert_eq!(studio.project, disjoint);
        studio.history_step(true);
        assert_eq!(studio.project, final_project);
        assert!(studio.project.tracks.iter().any(|t| t.id == track));
        assert!(studio.midi_connections.is_empty());
    }

    #[test]
    fn escape_cancels_a_real_clip_drag_and_a_later_drag_commits_one_undo() {
        let ctx = eg_test_context();
        let dir =
            std::env::temp_dir().join(format!("rusty-460-cancel-real-drag-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let _scratch = ScratchDir(dir.clone());
        let midi = dir.join("cancel-real-drag.mid");
        let (bytes, _) = Studio::with_sample_rate(48_000)
            .midi_export_bytes(true)
            .unwrap();
        fs::write(&midi, bytes).unwrap();
        let mut studio = midi_drop_studio("cancel-real-drag");
        studio.import_midi_file(&midi, None);
        let (track, clip) = studio.selected_clip_pair().unwrap();
        let (clip_id, start) = (clip.id, clip.start);
        studio.select_arrangement_clip(track.id, clip_id, false, false);
        let before = studio.project.clone();
        studio.history = ProjectHistory::new(&studio.project);
        let mut frame = eframe::Frame::_new_kittest();
        let time = std::cell::Cell::new(0.0_f64);
        let mut step = |studio: &mut Studio, events: Vec<egui::Event>| {
            time.set(time.get() + 0.25);
            let _ = full_frame_step(
                &ctx,
                studio,
                &mut frame,
                events,
                Vec::new(),
                Some(time.get()),
            );
        };
        let button = |pos: Pos2, pressed: bool| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let escape = || egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        step(&mut studio, Vec::new());
        step(&mut studio, Vec::new());
        let center = ctx
            .read_response(egui::Id::new(("slate-clip", clip_id)))
            .expect("rendered clip response")
            .rect
            .center();
        let drag_to = Pos2::new(center.x + 48.0, center.y);
        step(&mut studio, vec![egui::Event::PointerMoved(center)]);
        step(&mut studio, vec![button(center, true)]);
        for fraction in [0.25_f32, 0.5, 0.75, 1.0] {
            step(
                &mut studio,
                vec![egui::Event::PointerMoved(
                    center + (drag_to - center) * fraction,
                )],
            );
        }
        assert!(
            studio.clip_drag_origin_x.is_some(),
            "real clip drag captured its origin"
        );
        assert!(
            studio.clip_drag_preview.is_some(),
            "real clip drag has one preview"
        );
        assert!(studio.clip_gesture_snap.is_some());
        assert_eq!(
            studio.project, before,
            "live drag preview does not mutate the project"
        );
        step(&mut studio, vec![escape()]);
        assert!(
            studio.clip_drag_preview.is_none(),
            "Escape releases the drag preview"
        );
        assert!(studio.clip_drag_origin_x.is_none());
        assert!(studio.clip_gesture_snap.is_none());
        assert_eq!(studio.project, before);
        assert_eq!(
            studio.history.undo_len(),
            0,
            "cancelled drag adds no History step"
        );
        assert_eq!(
            studio.arrangement_selection,
            vec![clip_id],
            "one clip selection stays"
        );
        assert_eq!(studio.selected_clip, Some(clip_id));
        // Continued pointer movement while still held must not revive the cancelled drag.
        let continued = Pos2::new(drag_to.x + 48.0, drag_to.y);
        step(&mut studio, vec![egui::Event::PointerMoved(continued)]);
        assert!(
            studio.clip_drag_preview.is_none(),
            "cancelled drag stays cancelled"
        );
        assert_eq!(studio.project, before);
        step(&mut studio, vec![button(continued, false)]);
        assert_eq!(studio.project, before, "release after Escape moves nothing");
        assert_eq!(studio.history.undo_len(), 0);
        // A second real drag commits one move and one Undo restores origin and selection.
        step(&mut studio, vec![egui::Event::PointerMoved(center)]);
        step(&mut studio, vec![button(center, true)]);
        let target = Pos2::new(center.x + studio.zoom, center.y);
        for fraction in [0.25_f32, 0.5, 0.75, 1.0] {
            step(
                &mut studio,
                vec![egui::Event::PointerMoved(
                    center + (target - center) * fraction,
                )],
            );
        }
        assert!(
            studio.clip_drag_preview.is_some(),
            "second real drag previews"
        );
        step(&mut studio, vec![button(target, false)]);
        assert_ne!(studio.project, before, "second real drag commits");
        assert_eq!(
            studio.history.undo_len(),
            1,
            "committed move is one undo step"
        );
        let moved_start = studio.project.tracks[0].clips[0].start;
        assert_ne!(moved_start, start);
        studio.history_step(false);
        assert_eq!(
            studio.project, before,
            "one Undo restores the pre-drag origin"
        );
        assert_eq!(
            studio.arrangement_selection,
            vec![clip_id],
            "selection survives Undo"
        );
        assert_eq!(studio.project.tracks[0].clips[0].start, start);
        studio.history_step(true);
        assert_eq!(studio.project.tracks[0].clips[0].start, moved_start);
        assert!(studio.midi_connections.is_empty());
    }

    struct GateTapHarness {
        ctx: egui::Context,
        studio: Studio,
        frame: eframe::Frame,
        midi_tx: std::sync::mpsc::Sender<RoutedMidi>,
        center: Pos2,
        initial_threshold: f32,
        threshold: u16,
        lookahead: u16,
        gate_uid: u64,
        original: Project,
        _scratch: ScratchDir,
    }

    impl GateTapHarness {
        fn new(tag: &str) -> Self {
            let ctx = eg_test_context();
            let (mut studio, _track, dir) = drum_rack_studio(tag);
            let scratch = ScratchDir(dir);
            suppress_history_test_midi(&mut studio);
            studio.view = View::Arrangement;
            studio.select_master();
            studio.detail_height = 500.0;
            assert!(!studio.automation_write_active());
            let mut gate = BuiltinEffect::new(BuiltinEffectKind::Gate);
            let threshold = daw_core::EffectParam::Threshold as u16;
            let lookahead = daw_core::EffectParam::GateLookahead as u16;
            let gate_uid = gate.uid;
            let initial_threshold = daw_core::params::effect_param_info(gate.kind, threshold)
                .unwrap()
                .denormalize(0.0);
            gate.set_param_value(threshold, initial_threshold);
            for (controller, param) in [(7, threshold), (8, lookahead)] {
                studio.project.midi_mappings.push(MidiMapping {
                    port: "Virtual".into(),
                    channel: None,
                    control: MidiControl::Cc(controller),
                    mode: MidiLearnMode::Absolute,
                    min: 0.0,
                    max: 1.0,
                    takeover: MidiTakeover::Jump,
                    target: MidiTarget::Param(AutomationTarget::MasterDevice {
                        device_uid: gate.uid,
                        param,
                    }),
                });
            }
            studio.project.master.effects.push(gate);
            studio.midi_ports.insert(
                "Virtual".into(),
                MidiPortSetting {
                    remote: true,
                    ..Default::default()
                },
            );
            let (midi_tx, midi_rx) = std::sync::mpsc::channel::<RoutedMidi>();
            studio.midi_receivers.push(("Virtual".into(), midi_rx));
            let original = studio.project.clone();
            studio.history = ProjectHistory::new(&original);
            let mut frame = eframe::Frame::_new_kittest();
            let now = Instant::now();
            studio.tap_tempo(now - Duration::from_millis(600));
            assert!(
                studio.tap_tempo(now),
                "second tap changes the project tempo"
            );
            let mut output =
                full_frame_step(&ctx, &mut studio, &mut frame, Vec::new(), Vec::new(), None);
            for _ in 0..2 {
                output =
                    full_frame_step(&ctx, &mut studio, &mut frame, Vec::new(), Vec::new(), None);
            }
            let label = output
                .shapes
                .iter()
                .find_map(|shape| match &shape.shape {
                    egui::epaint::Shape::Text(text) if text.galley.text() == "thresh" => {
                        Some(text.visual_bounding_rect().center())
                    }
                    _ => None,
                })
                .expect("GATE threshold label");
            let center = output
                .shapes
                .iter()
                .filter_map(|shape| match &shape.shape {
                    egui::epaint::Shape::Circle(circle)
                        if (circle.center.x - label.x).abs() < 3.0 && circle.center.y < label.y =>
                    {
                        Some(circle.center)
                    }
                    _ => None,
                })
                .max_by(|a, b| a.y.total_cmp(&b.y))
                .expect("GATE threshold knob");
            Self {
                ctx,
                studio,
                frame,
                midi_tx,
                center,
                initial_threshold,
                threshold,
                lookahead,
                gate_uid,
                original,
                _scratch: scratch,
            }
        }

        fn step(&mut self, events: Vec<egui::Event>) -> egui::FullOutput {
            full_frame_step(
                &self.ctx,
                &mut self.studio,
                &mut self.frame,
                events,
                Vec::new(),
                None,
            )
        }

        fn threshold(&self) -> f32 {
            self.studio.project.master.effects[0].param_values()[usize::from(self.threshold)]
        }

        fn lookahead(&self) -> f32 {
            self.studio.project.master.effects[0].param_values()[usize::from(self.lookahead)]
        }

        fn send_midi(&self, controller: u8, value: u8) {
            self.midi_tx
                .send(RoutedMidi {
                    port: std::sync::Arc::from("Virtual"),
                    event: MidiInputEvent::ControlChange {
                        channel: 0,
                        controller,
                        value,
                    },
                    time_ns: 0,
                    node: None,
                    delivered: false,
                    retrigger_release: None,
                    delivery_id: 0,
                })
                .unwrap();
        }
    }

    fn gate_button(pos: Pos2, button: egui::PointerButton, pressed: bool) -> egui::Event {
        egui::Event::PointerButton {
            pos,
            button,
            pressed,
            modifiers: egui::Modifiers::NONE,
        }
    }

    #[derive(Clone, Copy)]
    enum TapDragEnd {
        PrimaryRelease,
        PrimaryReleaseThenPrimaryPress,
        MiddleReleaseThenPrimaryPress,
        EscapeWhileHeld,
    }

    #[test]
    fn released_gate_knob_during_tap_burst_keeps_later_midi_writes_independent() {
        for ending in [
            TapDragEnd::PrimaryRelease,
            TapDragEnd::PrimaryReleaseThenPrimaryPress,
            TapDragEnd::MiddleReleaseThenPrimaryPress,
            TapDragEnd::EscapeWhileHeld,
        ] {
            let ending_name = match ending {
                TapDragEnd::PrimaryRelease => "primary-release",
                TapDragEnd::PrimaryReleaseThenPrimaryPress => "primary-repress",
                TapDragEnd::MiddleReleaseThenPrimaryPress => "middle-repress",
                TapDragEnd::EscapeWhileHeld => "escape-held",
            };
            let mut h = GateTapHarness::new(&format!("tap-gate-ending-{ending_name}"));
            let original = h.original.clone();
            let drag_button = if matches!(ending, TapDragEnd::MiddleReleaseThenPrimaryPress) {
                egui::PointerButton::Middle
            } else {
                egui::PointerButton::Primary
            };
            let _ = h.step(vec![
                egui::Event::PointerMoved(h.center),
                gate_button(h.center, drag_button, true),
            ]);
            let up = h.center - Vec2::new(0.0, 40.0);
            let _ = h.step(vec![egui::Event::PointerMoved(up)]);
            assert!(
                h.threshold() > h.initial_threshold,
                "{ending_name}: drag moves threshold"
            );
            let _ = h.step(vec![egui::Event::PointerMoved(h.center)]);
            assert_eq!(
                h.threshold(),
                h.initial_threshold,
                "{ending_name}: knob returns to origin"
            );
            let inert = Pos2::new(1590.0, 990.0);
            match ending {
                TapDragEnd::PrimaryRelease => {
                    let _ = h.step(vec![gate_button(
                        h.center,
                        egui::PointerButton::Primary,
                        false,
                    )]);
                }
                TapDragEnd::PrimaryReleaseThenPrimaryPress => {
                    let _ = h.step(vec![
                        gate_button(h.center, egui::PointerButton::Primary, false),
                        gate_button(inert, egui::PointerButton::Primary, true),
                    ]);
                    assert!(
                        h.ctx.input(|input| input.pointer.any_down()),
                        "unrelated primary press stays held"
                    );
                }
                TapDragEnd::MiddleReleaseThenPrimaryPress => {
                    let _ = h.step(vec![
                        gate_button(h.center, egui::PointerButton::Middle, false),
                        gate_button(inert, egui::PointerButton::Primary, true),
                    ]);
                    assert!(
                        h.ctx.input(|input| input.pointer.any_down()),
                        "unrelated primary press stays held"
                    );
                }
                TapDragEnd::EscapeWhileHeld => {
                    let escape = egui::Event::Key {
                        key: egui::Key::Escape,
                        physical_key: None,
                        pressed: true,
                        repeat: false,
                        modifiers: egui::Modifiers::NONE,
                    };
                    let _ = h.step(vec![escape]);
                    assert!(
                        h.ctx.input(|input| input.pointer.any_down()),
                        "Escape ended drag while button stayed held"
                    );
                }
            }
            assert_eq!(
                h.studio.history.undo_len(),
                0,
                "{ending_name}: TAP burst keeps one pending History step"
            );
            h.send_midi(7, 64);
            h.send_midi(8, 127);
            let _ = h.step(Vec::new());
            let release_threshold =
                daw_core::params::effect_param_info(BuiltinEffectKind::Gate, h.threshold)
                    .unwrap()
                    .denormalize(64.0 / 127.0);
            let release_lookahead =
                daw_core::params::effect_param_info(BuiltinEffectKind::Gate, h.lookahead)
                    .unwrap()
                    .denormalize(1.0);
            assert_eq!(
                h.threshold(),
                release_threshold,
                "{ending_name}: post-release CC7 applies live"
            );
            assert_eq!(
                h.lookahead(),
                release_lookahead,
                "{ending_name}: post-release CC8 applies live"
            );
            let after_midi = h.studio.project.clone();
            match ending {
                TapDragEnd::PrimaryRelease => {}
                TapDragEnd::EscapeWhileHeld => {
                    let _ = h.step(vec![gate_button(
                        h.center,
                        egui::PointerButton::Primary,
                        false,
                    )]);
                }
                TapDragEnd::PrimaryReleaseThenPrimaryPress
                | TapDragEnd::MiddleReleaseThenPrimaryPress => {
                    let _ = h.step(vec![gate_button(
                        inert,
                        egui::PointerButton::Primary,
                        false,
                    )]);
                }
            }
            // End the TAP burst and let the frame commit the pending transaction.
            h.studio.tap.taps.clear();
            let _ = h.step(Vec::new());
            let final_project = h.studio.project.clone();
            assert_eq!(
                h.studio.history.undo_len(),
                2,
                "{ending_name}: TAP gesture and MIDI are separate"
            );
            let mut midi_only = after_midi.clone();
            midi_only.tempo_map = original.tempo_map.clone();
            h.studio.history_step(false);
            assert_eq!(
                h.threshold(),
                release_threshold,
                "{ending_name}: Undo TAP keeps post-release CC7"
            );
            assert_eq!(
                h.lookahead(),
                release_lookahead,
                "{ending_name}: Undo TAP keeps post-release CC8"
            );
            assert_eq!(
                h.studio.project, midi_only,
                "{ending_name}: Undo TAP restores only its tempo change"
            );
            h.studio.history_step(false);
            assert_eq!(
                h.studio.project, original,
                "{ending_name}: second Undo restores both MIDI writes"
            );
            assert_eq!(h.threshold(), h.initial_threshold);
            h.studio.history_step(true);
            assert_eq!(
                h.studio.project, midi_only,
                "{ending_name}: redo restores both MIDI writes first"
            );
            h.studio.history_step(true);
            assert_eq!(
                h.studio.project, final_project,
                "{ending_name}: second redo restores TAP tempo"
            );
            assert!(h.studio.midi_connections.is_empty());
        }
    }

    #[test]
    fn later_real_gate_knob_drag_reacquires_same_target_midi_ownership() {
        let mut h = GateTapHarness::new("tap-gate-reacquire");
        let original = h.original.clone();
        // First drag is cancelled by Escape while held; ownership must retire.
        let _ = h.step(vec![
            egui::Event::PointerMoved(h.center),
            gate_button(h.center, egui::PointerButton::Primary, true),
        ]);
        let up = h.center - Vec2::new(0.0, 40.0);
        let _ = h.step(vec![egui::Event::PointerMoved(up)]);
        assert!(h.threshold() > h.initial_threshold);
        let _ = h.step(vec![egui::Event::PointerMoved(h.center)]);
        assert_eq!(h.threshold(), h.initial_threshold);
        let escape = egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        let _ = h.step(vec![escape]);
        let _ = h.step(vec![gate_button(
            h.center,
            egui::PointerButton::Primary,
            false,
        )]);
        assert!(
            !h.studio.history.gesture_faders.contains(&(
                MASTER_CHANNEL_KEY,
                AutomationTarget::MasterDevice {
                    device_uid: h.gate_uid,
                    param: h.threshold
                },
            )),
            "Escaped drag released effect ownership"
        );
        // Second genuine drag reacquires ownership while held, even net-zero.
        let _ = h.step(vec![
            egui::Event::PointerMoved(h.center),
            gate_button(h.center, egui::PointerButton::Primary, true),
        ]);
        let _ = h.step(vec![egui::Event::PointerMoved(up)]);
        assert!(h.threshold() > h.initial_threshold);
        let _ = h.step(vec![egui::Event::PointerMoved(h.center)]);
        assert_eq!(h.threshold(), h.initial_threshold);
        assert!(
            h.studio.history.gesture_faders.contains(&(
                MASTER_CHANNEL_KEY,
                AutomationTarget::MasterDevice {
                    device_uid: h.gate_uid,
                    param: h.threshold
                },
            )),
            "second real drag reacquired effect ownership"
        );
        h.send_midi(7, 64);
        h.send_midi(8, 127);
        let _ = h.step(Vec::new());
        let release_threshold =
            daw_core::params::effect_param_info(BuiltinEffectKind::Gate, h.threshold)
                .unwrap()
                .denormalize(64.0 / 127.0);
        let release_lookahead =
            daw_core::params::effect_param_info(BuiltinEffectKind::Gate, h.lookahead)
                .unwrap()
                .denormalize(1.0);
        assert_eq!(h.threshold(), release_threshold);
        assert_eq!(h.lookahead(), release_lookahead);
        let after_midi = h.studio.project.clone();
        let _ = h.step(vec![gate_button(
            h.center,
            egui::PointerButton::Primary,
            false,
        )]);
        h.studio.tap.taps.clear();
        let _ = h.step(Vec::new());
        let final_project = h.studio.project.clone();
        assert_eq!(
            h.studio.history.undo_len(),
            2,
            "TAP+held knob and disjoint MIDI are separate"
        );
        let mut midi_only = after_midi.clone();
        midi_only.tempo_map = original.tempo_map.clone();
        let mut undo_tap_expected = original.clone();
        assert!(
            undo_tap_expected.master.effects[0].set_param_value(h.lookahead, release_lookahead)
        );
        h.studio.history_step(false);
        assert_eq!(
            h.threshold(),
            h.initial_threshold,
            "owned same-target CC7 stayed in the knob gesture"
        );
        assert_eq!(
            h.lookahead(),
            release_lookahead,
            "disjoint CC8 stayed independent"
        );
        assert_eq!(h.studio.project, undo_tap_expected);
        assert_ne!(undo_tap_expected, midi_only);
        h.studio.history_step(false);
        assert_eq!(h.studio.project, original);
        h.studio.history_step(true);
        assert_eq!(h.studio.project, undo_tap_expected);
        h.studio.history_step(true);
        assert_eq!(h.studio.project, final_project);
        assert!(h.studio.midi_connections.is_empty());
    }

    #[test]
    fn staged_pad_x_superseded_by_newer_os_y_leaves_pad_and_history_untouched() {
        let ctx = eg_test_context();
        let StagedDragHarness {
            mut studio,
            track,
            mut frame,
            _scratch,
            drag_pos,
            dragged_volume,
            old_ref,
            new_ref,
            pad_entered_rx,
            pad_release_tx,
            pad_done_rx,
        } = setup_active_drag_with_staged_library_x(&ctx, "staged-x-y");
        assert_eq!(
            pad_sample(&studio, track, 3),
            Some(old_ref.clone()),
            "decoded X must be staged with the old pad live during active gesture"
        );
        assert_eq!(studio.history.undo_len(), 0);
        let staged = studio
            .library
            .pad_load
            .pending
            .as_ref()
            .expect("staged X remains in Pending lifecycle");
        assert_eq!(staged.sample, new_ref);
        assert!(
            staged.pin_token.is_some(),
            "staged result keeps its pending pin token"
        );
        let staged_key =
            PadLineageKey::from_state(studio.factory.previewer.clear_generation, &staged.target);
        assert!(
            studio
                .library
                .pad_load
                .lineage
                .pads
                .get(&staged_key)
                .is_some_and(|entry| entry.pins > 0),
            "staged result keeps its target pinned so epoch cannot prune"
        );
        let dir = match &new_ref {
            SampleRef::File { path } => path.parent().unwrap().to_path_buf(),
            _ => unreachable!(),
        };
        let y_path = dir.join("staged-y.wav");
        write_test_wav(&y_path, 2_400, 48_000);
        let y_ref = SampleRef::File {
            path: y_path.clone(),
        };
        studio.detail = Detail::Channel;
        studio.view = View::Arrangement;
        studio.drum_ui.track = Some(track);
        studio.drum_ui.bank = daw_core::drum_rack::DrumBank::A;
        studio.drum_ui.set_test_pad_rect(
            3,
            Rect::from_min_size(Pos2::new(10.0, 10.0), Vec2::new(60.0, 30.0)),
        );
        let (entered_rx, release_tx) = inject_blocked_drop_classifier(&mut studio);
        let drop_ctx = eg_test_context();
        send_drop_at(
            &mut studio,
            &drop_ctx,
            Pos2::new(30.0, 20.0),
            y_path.clone(),
        );
        assert_eq!(
            entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            y_path
        );
        studio.detail = Detail::Mixer;
        release_tx.send(()).unwrap();
        wait_drop_classifier_idle(&mut studio, &ctx);
        pad_entered_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("newer Y decoder entered while pointer-held gesture active");
        assert_eq!(
            studio
                .library
                .pad_load
                .pending
                .as_ref()
                .map(|p| p.sample.clone()),
            Some(y_ref.clone()),
            "newer Y owns the pending lifecycle"
        );
        assert_eq!(
            pad_sample(&studio, track, 3),
            Some(old_ref.clone()),
            "accepted Y must cancel staged X without touching the pad"
        );
        assert_eq!(studio.history.undo_len(), 0);
        let _ = ctx.run(
            full_frame_raw(vec![egui::Event::PointerButton {
                pos: drag_pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }]),
            |ctx| eframe::App::update(&mut studio, ctx, &mut frame),
        );
        assert_eq!(
            pad_sample(&studio, track, 3),
            Some(old_ref.clone()),
            "release must not apply superseded staged X while newer Y is held"
        );
        assert_eq!(
            studio.history.undo_len(),
            1,
            "only the fader gesture commits; no staged-X pad History entry"
        );
        assert_eq!(studio.project.master.volume, dragged_volume);
        pad_release_tx.send(()).unwrap();
        pad_done_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("Y decode result delivered");
        let _ = ctx.run(full_frame_raw(Vec::new()), |ctx| {
            eframe::App::update(&mut studio, ctx, &mut frame)
        });
        assert_eq!(pad_sample(&studio, track, 3), Some(y_ref.clone()));
        assert_eq!(studio.history.undo_len(), 2);
        studio.history_step(false);
        assert_eq!(pad_sample(&studio, track, 3), Some(old_ref.clone()));
        assert_eq!(studio.project.master.volume, dragged_volume);
        studio.history_step(false);
        assert_eq!(studio.project.master.volume, 1.5);
        assert_eq!(pad_sample(&studio, track, 3), Some(old_ref.clone()));
        studio.history_step(true);
        assert_eq!(studio.project.master.volume, dragged_volume);
        assert_eq!(pad_sample(&studio, track, 3), Some(old_ref.clone()));
        studio.history_step(true);
        assert_eq!(pad_sample(&studio, track, 3), Some(y_ref));
        assert_eq!(studio.project.master.volume, dragged_volume);
    }

    #[test]
    fn staged_pad_rejects_target_edit_restore_and_history_jump() {
        let ctx = eg_test_context();
        let StagedDragHarness {
            mut studio,
            track,
            mut frame,
            _scratch,
            drag_pos,
            dragged_volume,
            old_ref,
            new_ref,
            pad_release_tx,
            pad_done_rx,
            ..
        } = setup_active_drag_with_staged_library_x(&ctx, "staged-target-edit");
        assert_eq!(
            pad_sample(&studio, track, 3),
            Some(old_ref.clone()),
            "decoded X staged with old pad live"
        );
        assert_eq!(studio.history.undo_len(), 0);
        let dir = match &new_ref {
            SampleRef::File { path } => path.parent().unwrap().to_path_buf(),
            _ => unreachable!(),
        };
        let temp_ref = SampleRef::File {
            path: dir.join("staged-temp.wav"),
        };
        studio.edit_drum_rack(track, true, |rack| {
            if let Some(slot) = rack.pad_mut(daw_core::drum_rack::DrumBank::A, 3) {
                slot.sample = Some(temp_ref.clone());
            }
        });
        studio.soundfont_rebuild_pending = false;
        studio.poll_factory(&ctx);
        assert_eq!(pad_sample(&studio, track, 3), Some(temp_ref));
        studio.edit_drum_rack(track, true, |rack| {
            if let Some(slot) = rack.pad_mut(daw_core::drum_rack::DrumBank::A, 3) {
                slot.sample = Some(old_ref.clone());
            }
        });
        studio.soundfont_rebuild_pending = false;
        studio.poll_factory(&ctx);
        assert_eq!(pad_sample(&studio, track, 3), Some(old_ref.clone()));
        let _ = ctx.run(
            full_frame_raw(vec![egui::Event::PointerButton {
                pos: drag_pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }]),
            |ctx| eframe::App::update(&mut studio, ctx, &mut frame),
        );
        assert_eq!(
            pad_sample(&studio, track, 3),
            Some(old_ref.clone()),
            "stale staged X must reject after target edit→restore even with equal state"
        );
        assert_eq!(
            studio.history.undo_len(),
            1,
            "only fader gesture entry exists; no stale pad entry"
        );
        studio.history_step(false);
        assert_eq!(pad_sample(&studio, track, 3), Some(old_ref.clone()));
        assert_eq!(studio.project.master.volume, 1.5);
        studio.history_step(true);
        assert_eq!(pad_sample(&studio, track, 3), Some(old_ref.clone()));
        assert_eq!(studio.project.master.volume, dragged_volume);
        drop(pad_release_tx);
        drop(pad_done_rx);
    }

    #[test]
    fn staged_os_pad_preserves_newer_navigation_on_release() {
        let ctx = eg_test_context();
        let (mut studio, track, dir) = drum_rack_studio("staged-route-nav");
        let _scratch = ScratchDir(dir.clone());
        suppress_history_test_midi(&mut studio);
        let old_path = dir.join("old-kick.wav");
        let new_path = dir.join("staged-os-x.wav");
        write_test_wav(&old_path, 2_400, 48_000);
        write_test_wav(&new_path, 2_400, 48_000);
        let old_ref = SampleRef::File { path: old_path };
        let new_ref = SampleRef::File {
            path: new_path.clone(),
        };
        studio.view = View::Arrangement;
        studio.detail = Detail::Mixer;
        studio.project.master.volume = 1.5;
        studio.history = ProjectHistory::new(&studio.project);
        let selection = studio.editor_selection();
        studio
            .history
            .observe(&mut studio.project, selection, false);
        let mut frame = eframe::Frame::_new_kittest();
        let slot = locate_master_fader_slot(&ctx, &mut studio, &mut frame);
        let center = slot.center();
        let _ = ctx.run(
            full_frame_raw(vec![
                egui::Event::PointerMoved(center),
                egui::Event::PointerButton {
                    pos: center,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ]),
            |ctx| eframe::App::update(&mut studio, ctx, &mut frame),
        );
        let drag_pos = Pos2::new(center.x, center.y + 30.0);
        let _ = ctx.run(
            full_frame_raw(vec![egui::Event::PointerMoved(drag_pos)]),
            |ctx| eframe::App::update(&mut studio, ctx, &mut frame),
        );
        let dragged_volume = studio.project.master.volume;
        assert!(dragged_volume < 1.5 && dragged_volume > 0.5);
        studio.detail = Detail::Channel;
        studio.drum_ui.track = Some(track);
        studio.drum_ui.bank = daw_core::drum_rack::DrumBank::A;
        studio.drum_ui.set_test_pad_rect(
            3,
            Rect::from_min_size(Pos2::new(10.0, 10.0), Vec2::new(60.0, 30.0)),
        );
        studio.drum_ui.selected_pad = 3;
        let (entered_rx, release_tx) = inject_blocked_drop_classifier(&mut studio);
        let (pad_worker, pad_entered_rx, pad_release_tx, pad_done_rx) = barrier_pad_worker();
        studio.library.pad_load.worker = Some(pad_worker);
        let drop_ctx = eg_test_context();
        send_drop_at(
            &mut studio,
            &drop_ctx,
            Pos2::new(30.0, 20.0),
            new_path.clone(),
        );
        assert_eq!(
            entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            new_path
        );
        studio.detail = Detail::Mixer;
        release_tx.send(()).unwrap();
        wait_drop_classifier_idle(&mut studio, &ctx);
        pad_entered_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("OS X decoder entered");
        pad_release_tx.send(()).unwrap();
        pad_done_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("OS X decode result delivered while gesture held");
        let _ = ctx.run(full_frame_raw(Vec::new()), |ctx| {
            eframe::App::update(&mut studio, ctx, &mut frame)
        });
        assert_eq!(
            pad_sample(&studio, track, 3),
            Some(old_ref.clone()),
            "OS X result staged with old pad live while gesture active"
        );
        assert_eq!(studio.history.undo_len(), 0);
        studio.drum_ui.selected_pad = 4;
        studio.note_pad_selection_navigation();
        let _ = ctx.run(
            full_frame_raw(vec![egui::Event::PointerButton {
                pos: drag_pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }]),
            |ctx| eframe::App::update(&mut studio, ctx, &mut frame),
        );
        assert_eq!(
            pad_sample(&studio, track, 3),
            Some(new_ref.clone()),
            "staged OS X applies sample on release"
        );
        assert_eq!(
            studio.drum_ui.selected_pad, 4,
            "staged OS selection must not override newer A4 navigation"
        );
        assert_eq!(studio.history.undo_len(), 2);
        studio.history_step(false);
        assert_eq!(pad_sample(&studio, track, 3), Some(old_ref));
        assert_eq!(studio.project.master.volume, dragged_volume);
        studio.history_step(false);
        assert_eq!(studio.project.master.volume, 1.5);
        studio.history_step(true);
        assert_eq!(studio.project.master.volume, dragged_volume);
        studio.history_step(true);
        assert_eq!(pad_sample(&studio, track, 3), Some(new_ref));
        assert_eq!(studio.drum_ui.selected_pad, 4);
    }

    #[test]
    fn async_pad_commit_and_recipe_release_frame_are_separate_undo_steps() {
        run_pad_recipe_frame_case(false, false);
    }

    #[test]
    fn async_pad_commit_and_recipe_pointer_press_frame_are_separate_undo_steps() {
        run_pad_recipe_frame_case(true, false);
    }

    #[test]
    fn active_master_level_drag_keeps_pad_undo_independent() {
        run_active_master_drag_case(false);
    }

    #[test]
    fn active_master_level_drag_returning_to_origin_does_not_swallow_pad_undo() {
        run_active_master_drag_case(true);
    }

    #[test]
    fn same_frame_discrete_midi_edit_pad_and_recipe_release_frame_are_separate_undo_steps() {
        run_pad_recipe_frame_case(false, true);
    }

    #[test]
    fn same_frame_discrete_midi_edit_pad_and_recipe_pointer_press_frame_are_separate_undo_steps() {
        run_pad_recipe_frame_case(true, true);
    }

    #[test]
    fn project_install_publishes_classifier_generation_before_returning() {
        let ctx = eg_test_context();
        let dir = std::env::temp_dir().join(format!(
            "rusty-460-2bd-install-publish-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let _scratch = ScratchDir(dir.clone());
        let old1 = dir.join("old-one.wav");
        let old2 = dir.join("old-two.wav");
        let new = dir.join("new-drop.wav");
        write_test_wav(&old1, 2_400, 48_000);
        write_test_wav(&old2, 2_400, 48_000);
        write_test_wav(&new, 2_400, 48_000);
        let send_batch = |studio: &mut Studio, pos: Pos2, paths: Vec<PathBuf>| {
            let _ = ctx.run(
                egui::RawInput {
                    events: vec![egui::Event::PointerMoved(pos)],
                    ..Default::default()
                },
                |ctx| studio.handle_os_drop(ctx, paths.clone()),
            );
        };
        let (mut studio, _) = audio_drop_studio(View::Arrangement, false);
        let (entered_rx, release_tx) = inject_blocked_drop_classifier(&mut studio);
        send_batch(
            &mut studio,
            Pos2::new(900.0, 300.0),
            vec![old1.clone(), old2.clone()],
        );
        assert_eq!(
            entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            old1
        );
        let old_generation = studio.factory.previewer.clear_generation;
        let mut replacement = studio.project.clone();
        replacement.name = "Install Publish Replacement".into();
        studio.install_project_at(None, replacement.clone(), HashMap::new(), Vec::new());
        assert!(
            studio.factory.previewer.clear_generation > old_generation,
            "project replacement advances classifier generation"
        );
        assert_eq!(
            studio
                .library
                .pad_load
                .drop_classify
                .worker
                .as_ref()
                .expect("classifier worker")
                .queue
                .generation
                .load(Ordering::Acquire),
            studio.factory.previewer.clear_generation,
            "project install must synchronously publish the new generation before returning"
        );
        release_tx.send(()).unwrap();
        send_batch(&mut studio, Pos2::new(900.0, 300.0), vec![new.clone()]);
        assert_eq!(
            entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            new,
            "stale multi-path tail aborts and new project drop classifies without a poll"
        );
        assert_eq!(
            studio.project, replacement,
            "no stale result mutates the replacement before a poll"
        );
        release_tx.send(()).unwrap();
        pump_os_drop(&mut studio, &ctx, |studio| studio.project.tracks.len() == 1);
        assert_eq!(clip_sources(&studio.project.tracks[0]), vec![new]);
    }

    #[test]
    fn history_panel_undo_jump_does_not_bypass_midi_drop_epoch_poll() {
        let ctx = eg_test_context();
        let dir = std::env::temp_dir().join(format!(
            "rusty-460-history-undo-jump-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let _scratch = ScratchDir(dir.clone());
        let midi = dir.join("jump.mid");
        let (bytes, _) = Studio::with_sample_rate(48_000)
            .midi_export_bytes(true)
            .unwrap();
        fs::write(&midi, bytes).unwrap();
        let mut studio = midi_drop_studio("history undo jump");
        studio.project.tempo_map = daw_core::TempoMap::new(Tempo::from_bpm(120.0).unwrap());
        studio.history = ProjectHistory::new(&studio.project);
        studio.project.tempo_map = daw_core::TempoMap::new(Tempo::from_bpm(100.0).unwrap());
        observe_swap(&mut studio);
        studio.project.tempo_map = daw_core::TempoMap::new(Tempo::from_bpm(120.0).unwrap());
        observe_swap(&mut studio);
        assert_eq!(studio.history.position(), 2);
        let (entered_rx, release_tx) = inject_blocked_drop_classifier(&mut studio);
        send_drop_at(&mut studio, &ctx, Pos2::new(900.0, 300.0), midi.clone());
        assert_eq!(
            entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            midi
        );
        // History panel jump from row 2 to row 0 runs two undo steps
        // (120 -> 100 -> 120 BPM) without polling between them.
        studio.history_jump_to(0);
        assert_eq!(studio.history.position(), 0);
        assert_eq!(
            studio.project.tempo_map,
            daw_core::TempoMap::new(Tempo::from_bpm(120.0).unwrap())
        );
        let after_jump = studio.project.clone();
        release_tx.send(()).unwrap();
        pump_os_drop(&mut studio, &ctx, os_drop_idle);
        assert_eq!(
            studio.project, after_jump,
            "Undo jump mutation must reject stale MIDI drop"
        );
        assert!(studio.project.tracks.is_empty());
        assert!(
            studio
                .status
                .contains("project tempo or meter changed while classifying"),
            "{}",
            studio.status
        );
    }

    #[test]
    fn history_panel_redo_jump_does_not_bypass_midi_drop_epoch_poll() {
        let ctx = eg_test_context();
        let dir = std::env::temp_dir().join(format!(
            "rusty-460-history-redo-jump-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let _scratch = ScratchDir(dir.clone());
        let midi = dir.join("jump.mid");
        let (bytes, _) = Studio::with_sample_rate(48_000)
            .midi_export_bytes(true)
            .unwrap();
        fs::write(&midi, bytes).unwrap();
        let mut studio = midi_drop_studio("history redo jump");
        studio.project.tempo_map = daw_core::TempoMap::new(Tempo::from_bpm(120.0).unwrap());
        studio.history = ProjectHistory::new(&studio.project);
        studio.project.tempo_map = daw_core::TempoMap::new(Tempo::from_bpm(100.0).unwrap());
        observe_swap(&mut studio);
        studio.project.tempo_map = daw_core::TempoMap::new(Tempo::from_bpm(120.0).unwrap());
        observe_swap(&mut studio);
        studio.history_jump_to(0);
        assert_eq!(studio.history.position(), 0);
        let (entered_rx, release_tx) = inject_blocked_drop_classifier(&mut studio);
        send_drop_at(&mut studio, &ctx, Pos2::new(900.0, 300.0), midi.clone());
        assert_eq!(
            entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            midi
        );
        // History panel jump from row 0 back to row 2 runs two redo steps
        // (120 -> 100 -> 120 BPM) without polling between them.
        studio.history_jump_to(2);
        assert_eq!(studio.history.position(), 2);
        assert_eq!(
            studio.project.tempo_map,
            daw_core::TempoMap::new(Tempo::from_bpm(120.0).unwrap())
        );
        let after_jump = studio.project.clone();
        release_tx.send(()).unwrap();
        pump_os_drop(&mut studio, &ctx, os_drop_idle);
        assert_eq!(
            studio.project, after_jump,
            "Redo jump mutation must reject stale MIDI drop"
        );
        assert!(studio.project.tracks.is_empty());
        assert!(
            studio
                .status
                .contains("project tempo or meter changed while classifying"),
            "{}",
            studio.status
        );
    }

    #[test]
    fn history_jump_rejects_active_pending_pad_decoder_after_restore_cycle() {
        history_jump_during_pad(false);
    }

    #[test]
    fn history_jump_rejects_staged_pad_after_restore_cycle() {
        history_jump_during_pad(true);
    }

    fn history_jump_during_pad(staged: bool) {
        let ctx = eg_test_context();
        let (mut studio, track, dir) =
            drum_rack_studio(&format!("history-pending-decoder-{staged}"));
        let _scratch = ScratchDir(dir.clone());
        studio.midi_last_scan = Some(Instant::now());
        let old_path = dir.join("old-kick.wav");
        let temp_path = dir.join("temp-pad.wav");
        let x_path = dir.join("pending-jump-x.wav");
        write_test_wav(&old_path, 2_400, 48_000);
        write_test_wav(&x_path, 2_400, 48_000);
        let old_ref = SampleRef::File {
            path: old_path.clone(),
        };
        let temp_ref = SampleRef::File { path: temp_path };
        let x_ref = SampleRef::File {
            path: x_path.clone(),
        };
        studio.history = ProjectHistory::new(&studio.project);
        studio.edit_drum_rack(track, false, |rack| {
            if let Some(slot) = rack.pad_mut(daw_core::drum_rack::DrumBank::A, 3) {
                slot.sample = Some(temp_ref.clone());
            }
        });
        studio.soundfont_rebuild_pending = false;
        observe_swap(&mut studio);
        assert_eq!(studio.history.position(), 1);
        studio.edit_drum_rack(track, false, |rack| {
            if let Some(slot) = rack.pad_mut(daw_core::drum_rack::DrumBank::A, 3) {
                slot.sample = Some(old_ref.clone());
            }
        });
        studio.soundfont_rebuild_pending = false;
        observe_swap(&mut studio);
        assert_eq!(studio.history.position(), 2);
        assert_eq!(pad_sample(&studio, track, 3), Some(old_ref.clone()));

        prepare_pad_drop_ui(&mut studio, track);
        let (pad_worker, pad_entered_rx, pad_release_tx, pad_done_rx) = barrier_pad_worker();
        studio.library.pad_load.worker = Some(pad_worker);
        let (entered_rx, release_tx) = inject_blocked_drop_classifier(&mut studio);
        send_drop_at(&mut studio, &ctx, Pos2::new(30.0, 20.0), x_path.clone());
        assert_eq!(
            entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            x_path
        );
        release_tx.send(()).unwrap();
        wait_drop_classifier_idle(&mut studio, &ctx);
        pad_entered_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("OS X decoder entered");
        let pending = studio
            .library
            .pad_load
            .pending
            .as_ref()
            .expect("pending decode retained");
        assert_eq!(pending.sample, x_ref);
        let identity = (
            pending.pin_token,
            pending.accepted_epoch,
            pending.intent_seq,
        );
        let deliver = || {
            pad_release_tx.send(()).unwrap();
            pad_done_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("X decode result delivered");
        };
        if staged {
            studio.project.master.volume = 1.7;
            let selection = studio.editor_selection();
            studio.history.observe(&mut studio.project, selection, true);
            deliver();
            studio.poll_factory(&ctx);
            let held = studio.library.pad_load.pending.as_ref().unwrap();
            assert!(held.decoded.is_some());
            assert_eq!(
                (held.pin_token, held.accepted_epoch, held.intent_seq),
                identity
            );
            assert_eq!(studio.history.position(), 2);
        }
        let clock_before = studio.library.pad_load.lineage.clock;
        // The jump restores temp then old without a poll between steps. Both
        // states must synchronously advance the pad target lineage so the
        // pending decoder's original accepted epoch is stale even though the
        // final project state equals its original target snapshot.
        studio.history_jump_to(0);
        assert_eq!(studio.history.position(), 0);
        assert_eq!(pad_sample(&studio, track, 3), Some(old_ref.clone()));
        assert_eq!(
            studio.library.pad_load.lineage.clock,
            clock_before + 2,
            "each successful history restore synchronizes drop lineage"
        );
        let after_jump = studio.project.clone();
        if !staged {
            deliver();
        }
        studio.poll_factory(&ctx);
        assert!(studio.library.pad_load.pending.is_none());
        assert_eq!(
            studio.project, after_jump,
            "pending decoder must reject after an equal-state restore cycle"
        );
        assert_eq!(pad_sample(&studio, track, 3), Some(old_ref));
        assert!(
            studio
                .status
                .contains("pad unchanged: target changed while loading"),
            "{}",
            studio.status
        );
        if staged {
            studio.history_jump_to(3);
            assert_eq!(studio.history.position(), 3);
            studio.history_jump_to(0);
            let mut frame = eframe::Frame::_new_kittest();
            pump_full_frame_idle(&ctx, &mut studio, &mut frame);
            assert_eq!(studio.project, after_jump);
            assert_eq!(studio.history.position(), 0);
            assert!(studio.history.can_redo());
        }
        drop(release_tx);
    }

    #[test]
    fn history_noop_and_failed_steps_do_not_reject_pending_midi_drop() {
        let ctx = eg_test_context();
        let dir =
            std::env::temp_dir().join(format!("rusty-460-history-noop-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let _scratch = ScratchDir(dir.clone());
        let midi = dir.join("noop.mid");
        let source = Studio::with_sample_rate(48_000);
        let (bytes, _) = source.midi_export_bytes(true).unwrap();
        fs::write(&midi, bytes).unwrap();
        let mut studio = midi_drop_studio("history no-op");
        studio.midi_last_scan = Some(Instant::now());
        studio.project.tempo_map = daw_core::TempoMap::new(Tempo::from_bpm(120.0).unwrap());
        studio.history = ProjectHistory::new(&studio.project);
        let (entered_rx, release_tx) = inject_blocked_drop_classifier(&mut studio);
        send_drop_at(&mut studio, &ctx, Pos2::new(900.0, 300.0), midi.clone());
        assert_eq!(
            entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            midi
        );
        let clock_before = studio.library.pad_load.lineage.clock;
        let position_before = studio.history.position();
        let tempo_before = studio.project.tempo_map.clone();
        // Boundary and invalid jumps are no-ops; refused recording undo returns
        // before restoring. None may synchronize/invalid/invalidate the drop.
        studio.history_jump_to(99);
        studio.history_jump_to(0);
        studio.history_step(false);
        studio.history_step(true);
        studio.midi_take = Some(MidiTake::new(
            1,
            0,
            48_000,
            studio.project.tempo_map.clone(),
        ));
        studio.history_step(false);
        assert!(
            studio
                .error
                .as_deref()
                .is_some_and(|error| error.contains("finish recording")),
            "{:?}",
            studio.error
        );
        studio.midi_take = None;
        studio.error = None;
        assert_eq!(studio.history.position(), position_before);
        assert_eq!(studio.project.tempo_map, tempo_before);
        assert_eq!(
            studio.library.pad_load.lineage.clock, clock_before,
            "no-op/failed history paths must not advance drop lineage"
        );
        release_tx.send(()).unwrap();
        pump_os_drop(&mut studio, &ctx, |studio| {
            !studio.project.tracks.is_empty()
        });
        assert!(studio.error.is_none(), "{:?}", studio.error);
        assert!(
            !studio
                .status
                .contains("project tempo or meter changed while classifying"),
            "{}",
            studio.status
        );
        assert_eq!(studio.history.position(), position_before);
    }

    #[test]
    fn full_frame_desktop_os_drop_batches_midi_and_audio_through_bounded_classifier() {
        let ctx = eg_test_context();
        let dir =
            std::env::temp_dir().join(format!("rusty-460-desktop-drop-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let _scratch = ScratchDir(dir.clone());
        let wav = dir.join("desktop-drop.wav");
        let midi = dir.join("desktop-drop.mid");
        write_test_wav(&wav, 2_400, 48_000);
        let source = Studio::with_sample_rate(48_000);
        let (bytes, _) = source.midi_export_bytes(true).unwrap();
        fs::write(&midi, bytes).unwrap();
        let (mut studio, audio_track) = audio_drop_studio(View::Arrangement, true);
        let audio_track = audio_track.unwrap();
        studio.midi_last_scan = Some(Instant::now());
        studio.midi_ports.clear();
        studio.history = ProjectHistory::new(&studio.project);
        let (entered_rx, release_tx) = inject_blocked_drop_classifier(&mut studio);
        let before = studio.project.clone();
        let mut frame = eframe::Frame::_new_kittest();
        let mut raw = full_frame_raw(vec![egui::Event::PointerMoved(Pos2::new(900.0, 300.0))]);
        raw.dropped_files = vec![
            egui::DroppedFile {
                path: Some(wav.clone()),
                ..Default::default()
            },
            egui::DroppedFile {
                path: Some(midi.clone()),
                ..Default::default()
            },
        ];
        let started = Instant::now();
        studio.midi_last_scan = Some(Instant::now());
        let _ = ctx.run(raw, |ctx| eframe::App::update(&mut studio, ctx, &mut frame));
        assert!(
            started.elapsed() < Duration::from_millis(400),
            "desktop drop frame blocked: {:?}",
            started.elapsed()
        );
        assert_eq!(
            studio.project, before,
            "desktop dropped_files must submit one bounded batch, not import synchronously"
        );
        assert_eq!(studio.library.pad_load.drop_classify.outstanding, 1);
        assert!(studio.midi_connections.is_empty());
        assert_eq!(
            entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            wav,
            "batch starts with the first classified path"
        );
        assert_eq!(studio.project, before);
        release_tx.send(()).unwrap();
        assert_eq!(
            entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            midi,
            "the same classifier batch continues to the second path"
        );
        release_tx.send(()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            studio.midi_last_scan = Some(Instant::now());
            let _ = ctx.run(full_frame_raw(Vec::new()), |ctx| {
                eframe::App::update(&mut studio, ctx, &mut frame)
            });
            let audio_ready = studio
                .project
                .tracks
                .iter()
                .find(|track| track.id == audio_track)
                .is_some_and(|track| track_clip_sources(&studio, track.id) == vec![wav.clone()]);
            let midi_ready = studio.project.tracks.iter().any(|track| {
                track.kind == TrackKind::Midi
                    && track
                        .clips
                        .iter()
                        .any(|clip| matches!(clip.kind, ClipKind::Midi(_)))
            });
            if audio_ready && midi_ready && os_drop_idle(&studio) {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "desktop batch did not settle: audio {audio_ready}, midi {midi_ready}, status {}",
                studio.status
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(track_clip_sources(&studio, audio_track), vec![wav]);
        assert!(studio.error.is_none(), "{:?}", studio.error);
        assert!(studio.midi_connections.is_empty());
        drop(release_tx);
    }

    #[test]
    fn full_frame_desktop_os_drop_rejects_oversize_without_blocking() {
        let ctx = eg_test_context();
        let (mut studio, _) = audio_drop_studio(View::Arrangement, false);
        studio.midi_last_scan = Some(Instant::now());
        studio.midi_ports.clear();
        studio.history = ProjectHistory::new(&studio.project);
        let before = studio.project.clone();
        let mut frame = eframe::Frame::_new_kittest();
        let mut raw = full_frame_raw(vec![egui::Event::PointerMoved(Pos2::new(900.0, 300.0))]);
        raw.dropped_files = (0..=MAX_PATHS_PER_DROP_BATCH)
            .map(|index| egui::DroppedFile {
                path: Some(PathBuf::from(format!(
                    "/tmp/opencode/oversize-drop-{index}.wav"
                ))),
                ..Default::default()
            })
            .collect();
        let started = Instant::now();
        studio.midi_last_scan = Some(Instant::now());
        let _ = ctx.run(raw, |ctx| eframe::App::update(&mut studio, ctx, &mut frame));
        assert!(
            started.elapsed() < Duration::from_millis(500),
            "oversize drop frame blocked: {:?}",
            started.elapsed()
        );
        assert_eq!(studio.project, before);
        assert_eq!(studio.library.pad_load.drop_classify.outstanding, 0);
        assert!(studio.library.pad_load.drop_classify.worker.is_none());
        assert!(
            studio
                .status
                .contains("too many files in one drop (maximum 64)"),
            "{}",
            studio.status
        );
        assert!(studio.midi_connections.is_empty());
    }

    fn full_frame_sampler_geometry(
        ctx: &egui::Context,
        studio: &mut Studio,
        frame: &mut eframe::Frame,
    ) -> (Rect, Rect) {
        studio.midi_last_scan = Some(Instant::now());
        studio.detail_height = 760.0;
        let _ = ctx.run(full_frame_raw(Vec::new()), |ctx| {
            eframe::App::update(studio, ctx, frame)
        });
        let geometry = studio
            .sampler_ui
            .drop_geometry
            .as_ref()
            .expect("full-frame sampler panel exposes drop geometry");
        let drop_rect = geometry.base_rect;
        let zone_rect = geometry
            .zone_rect
            .expect("full-frame empty sampler still draws its zone map");
        (drop_rect, zone_rect)
    }

    fn sampler_base_point(drop_rect: Rect, zone_rect: Rect) -> Pos2 {
        for row in 0..12 {
            for col in 0..12 {
                let pos = drop_rect.min
                    + Vec2::new(
                        drop_rect.width() * (col as f32 + 0.5) / 12.0,
                        drop_rect.height() * (row as f32 + 0.5) / 12.0,
                    );
                if drop_rect.contains(pos) && !zone_rect.contains(pos) {
                    return pos;
                }
            }
        }
        panic!("sampler panel has an area outside its zone map: {drop_rect:?} {zone_rect:?}");
    }

    fn pump_full_frame_until(
        ctx: &egui::Context,
        studio: &mut Studio,
        frame: &mut eframe::Frame,
        mut done: impl FnMut(&Studio) -> bool,
    ) {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            studio.midi_last_scan = Some(Instant::now());
            let _ = ctx.run(full_frame_raw(Vec::new()), |ctx| {
                eframe::App::update(studio, ctx, frame)
            });
            if done(studio) && os_drop_idle(studio) {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "full-frame OS drop did not settle: {}",
                studio.status
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Escape during a Library sample drag leaves the project, History,
    /// selection and the single preview voice alone. The next drag commits
    /// once. Case adapted from the drag-cancel behaviour described by
    /// naomiaro/waveform-playlist (MIT); no code was copied.
    #[test]
    fn cancelled_library_sample_drag_keeps_one_undo_selection_and_preview_owner() {
        use egui::{Event, PointerButton};
        let ctx = eg_test_context();
        let dir =
            std::env::temp_dir().join(format!("rusty-460-cancel-library-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let _scratch = ScratchDir(dir.clone());
        let wav = dir.join("cancel.wav");
        write_test_wav(&wav, 2_400, 48_000);
        let (mut studio, track_id) = sampler_drop_studio();
        studio.midi_last_scan = Some(Instant::now());
        studio.midi_ports.clear();
        studio.history = ProjectHistory::new(&studio.project);
        let mut frame = eframe::Frame::_new_kittest();
        let (drop_rect, zone_rect) = full_frame_sampler_geometry(&ctx, &mut studio, &mut frame);
        let target = sampler_base_point(drop_rect, zone_rect);
        let start = Pos2::new(2.0, 2.0);
        let button = |pos: Pos2, pressed: bool| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        // The real decode worker runs; no output device is opened, so the
        // voice stays playing until something stops or replaces it.
        studio.factory.previewer.test_stream_ready = true;
        studio.audition_library_sample(wav.clone());
        let preview_owner = format!("sample:{}", wav.display());
        pump_full_frame_until(&ctx, &mut studio, &mut frame, |studio| {
            studio.factory.previewer.is_playing()
        });
        let frames = |studio: &Studio| {
            let playback = studio.factory.previewer.shared.playback.lock().unwrap();
            playback.frames.clone().expect("decoded preview")
        };
        let voice = frames(&studio);
        // Still the same playing voice: not stopped, replaced or restarted
        // with a fresh decode.
        let owner = |studio: &Studio| {
            (
                studio
                    .factory
                    .previewer
                    .track()
                    .map(|track| track.id.clone()),
                studio.factory.previewer.is_playing(),
                studio.factory.previewer.is_loading(),
                Arc::ptr_eq(&frames(studio), &voice),
            )
        };
        let one_owner = (Some(preview_owner), true, false, true);
        assert_eq!(owner(&studio), one_owner);
        let before = studio.project.clone();
        let selection = |studio: &Studio| {
            (
                studio.selected_track,
                studio.selected_clip,
                studio.arrangement_selection.clone(),
                studio.library_selected.clone(),
            )
        };
        let selected = selection(&studio);
        let step = |studio: &mut Studio, frame: &mut eframe::Frame, events: Vec<Event>| {
            let _ = full_frame_step(&ctx, studio, frame, events, Vec::new(), None);
        };
        let grab = |studio: &mut Studio, frame: &mut eframe::Frame| {
            step(
                studio,
                frame,
                vec![Event::PointerMoved(start), button(start, true)],
            );
            egui::DragAndDrop::set_payload(&ctx, LibraryItem::Sample(wav.clone()));
            step(studio, frame, vec![Event::PointerMoved(target)]);
        };

        grab(&mut studio, &mut frame);
        step(
            &mut studio,
            &mut frame,
            vec![Event::Key {
                key: egui::Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        step(&mut studio, &mut frame, vec![button(target, false)]);
        pump_full_frame_idle(&ctx, &mut studio, &mut frame);
        assert_eq!(studio.project, before, "cancelled drag changes nothing");
        assert_eq!(studio.history.undo_len(), 0);
        assert_eq!(selection(&studio), selected);
        assert_eq!(owner(&studio), one_owner);

        grab(&mut studio, &mut frame);
        step(&mut studio, &mut frame, vec![button(target, false)]);
        pump_full_frame_until(&ctx, &mut studio, &mut frame, |studio| {
            sampler_sample(studio, track_id) == Some(SampleRef::File { path: wav.clone() })
        });
        step(&mut studio, &mut frame, Vec::new());
        assert_eq!(studio.history.undo_len(), 1, "one drop is one undo step");
        assert_eq!(selection(&studio), selected);
        assert_eq!(owner(&studio), one_owner);
        studio.history_step(false);
        assert_eq!(studio.project, before);
    }

    #[test]
    fn full_frame_sampler_base_drop_stays_unchanged_until_blocked_classifier_releases() {
        let ctx = eg_test_context();
        let dir =
            std::env::temp_dir().join(format!("rusty-460-sampler-base-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let _scratch = ScratchDir(dir.clone());
        let base_wav = dir.join("sampler-base.wav");
        let zone_wav = dir.join("sampler-zone.wav");
        write_test_wav(&base_wav, 2_400, 48_000);
        write_test_wav(&zone_wav, 2_400, 48_000);
        let (mut studio, track_id) = sampler_drop_studio();
        studio.midi_last_scan = Some(Instant::now());
        studio.midi_ports.clear();
        studio.history = ProjectHistory::new(&studio.project);
        let mut frame = eframe::Frame::_new_kittest();
        let (drop_rect, zone_rect) = full_frame_sampler_geometry(&ctx, &mut studio, &mut frame);
        let base_pos = sampler_base_point(drop_rect, zone_rect);
        assert!(!zone_rect.contains(base_pos));
        let before = studio.project.clone();
        let (entered_rx, release_tx) = inject_blocked_drop_classifier(&mut studio);
        let mut raw = full_frame_raw(vec![egui::Event::PointerMoved(base_pos)]);
        raw.dropped_files = vec![egui::DroppedFile {
            path: Some(base_wav.clone()),
            ..Default::default()
        }];
        studio.midi_last_scan = Some(Instant::now());
        let started = Instant::now();
        let _ = ctx.run(raw, |ctx| {
            studio.update_with_drop_release(ctx, Some(base_pos))
        });
        assert!(started.elapsed() < Duration::from_millis(400));
        assert_eq!(
            studio.project, before,
            "sampler base drop cannot mutate before classification"
        );
        assert_eq!(studio.library.pad_load.drop_classify.outstanding, 1);
        assert_eq!(
            entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            base_wav
        );
        release_tx.send(()).unwrap();
        pump_full_frame_until(&ctx, &mut studio, &mut frame, |studio| {
            let sampler = studio
                .project
                .tracks
                .iter()
                .find(|track| track.id == track_id)
                .and_then(|track| track.instrument.as_ref())
                .and_then(|instrument| instrument.sampler.as_ref())
                .unwrap();
            sampler.sample
                == Some(SampleRef::File {
                    path: base_wav.clone(),
                })
        });
        let sampler = studio
            .project
            .tracks
            .iter()
            .find(|track| track.id == track_id)
            .and_then(|track| track.instrument.as_ref())
            .and_then(|instrument| instrument.sampler.as_ref())
            .unwrap();
        assert_eq!(
            sampler.sample,
            Some(SampleRef::File { path: base_wav }),
            "base drop sets exact sampler sample"
        );
        assert!(
            sampler.zones.is_empty(),
            "base drop must not create zones: {:?}",
            sampler.zones
        );
        assert!(studio.error.is_none(), "{:?}", studio.error);
        assert!(studio.midi_connections.is_empty());
        drop(release_tx);
    }

    #[test]
    fn full_frame_sampler_zone_drop_stays_unchanged_until_blocked_classifier_releases() {
        let ctx = eg_test_context();
        let dir =
            std::env::temp_dir().join(format!("rusty-460-sampler-zone-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let _scratch = ScratchDir(dir.clone());
        let zone_wav = dir.join("sampler-zone.wav");
        write_test_wav(&zone_wav, 48_000, 48_000);
        let (mut studio, track_id) = sampler_drop_studio();
        studio.midi_last_scan = Some(Instant::now());
        studio.midi_ports.clear();
        studio.history = ProjectHistory::new(&studio.project);
        let mut frame = eframe::Frame::_new_kittest();
        let (_drop_rect, zone_rect) = full_frame_sampler_geometry(&ctx, &mut studio, &mut frame);
        let zone_pos = zone_rect.center();
        let before = studio.project.clone();
        let (entered_rx, release_tx) = inject_blocked_drop_classifier(&mut studio);
        let mut raw = full_frame_raw(vec![egui::Event::PointerMoved(zone_pos)]);
        raw.dropped_files = vec![egui::DroppedFile {
            path: Some(zone_wav.clone()),
            ..Default::default()
        }];
        studio.midi_last_scan = Some(Instant::now());
        let started = Instant::now();
        let _ = ctx.run(raw, |ctx| {
            studio.update_with_drop_release(ctx, Some(zone_pos))
        });
        assert!(started.elapsed() < Duration::from_millis(400));
        assert_eq!(
            studio.project, before,
            "sampler zone drop cannot mutate before classification"
        );
        assert_eq!(studio.library.pad_load.drop_classify.outstanding, 1);
        assert_eq!(
            entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            zone_wav
        );
        release_tx.send(()).unwrap();
        pump_full_frame_until(&ctx, &mut studio, &mut frame, |studio| {
            sampler_zones(studio, track_id)
                == vec![SampleRef::File {
                    path: zone_wav.clone(),
                }]
        });
        let sampler = studio
            .project
            .tracks
            .iter()
            .find(|track| track.id == track_id)
            .and_then(|track| track.instrument.as_ref())
            .and_then(|instrument| instrument.sampler.as_ref())
            .unwrap();
        assert_eq!(
            sampler
                .zones
                .iter()
                .map(|zone| zone.sample.clone())
                .collect::<Vec<_>>(),
            vec![SampleRef::File { path: zone_wav }],
            "zone drop adds exactly one zone with the exact path"
        );
        assert_eq!(
            sampler.sample, None,
            "zone drop must not replace the base sample"
        );
        assert!(studio.error.is_none(), "{:?}", studio.error);
        assert!(studio.midi_connections.is_empty());
        drop(release_tx);
    }

    #[test]
    fn full_frame_midi_first_mixed_batch_keeps_old_sequential_sampler_behavior() {
        let ctx = eg_test_context();
        let dir =
            std::env::temp_dir().join(format!("rusty-460-midi-first-mixed-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let _scratch = ScratchDir(dir.clone());
        let midi = dir.join("first.mid");
        let wav = dir.join("second-base.wav");
        let source = Studio::with_sample_rate(48_000);
        let (bytes, _) = source.midi_export_bytes(true).unwrap();
        fs::write(&midi, bytes).unwrap();
        write_test_wav(&wav, 2_400, 48_000);
        let (mut studio, track_id) = sampler_drop_studio();
        studio.midi_last_scan = Some(Instant::now());
        studio.midi_ports.clear();
        studio.history = ProjectHistory::new(&studio.project);
        let mut frame = eframe::Frame::_new_kittest();
        let (drop_rect, zone_rect) = full_frame_sampler_geometry(&ctx, &mut studio, &mut frame);
        let base_pos = sampler_base_point(drop_rect, zone_rect);
        let before = studio.project.clone();
        let (entered_rx, release_tx) = inject_blocked_drop_classifier(&mut studio);
        let mut raw = full_frame_raw(vec![egui::Event::PointerMoved(base_pos)]);
        raw.dropped_files = vec![
            egui::DroppedFile {
                path: Some(midi.clone()),
                ..Default::default()
            },
            egui::DroppedFile {
                path: Some(wav.clone()),
                ..Default::default()
            },
        ];
        studio.midi_last_scan = Some(Instant::now());
        let _ = ctx.run(raw, |ctx| {
            studio.update_with_drop_release(ctx, Some(base_pos))
        });
        assert_eq!(studio.project, before);
        assert_eq!(
            entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            midi
        );
        release_tx.send(()).unwrap();
        assert_eq!(
            entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            wav
        );
        release_tx.send(()).unwrap();
        pump_full_frame_until(&ctx, &mut studio, &mut frame, |studio| {
            studio.project.tracks.iter().any(|track| {
                track.kind == TrackKind::Audio
                    && track_clip_sources(studio, track.id) == vec![wav.clone()]
            })
        });
        let sampler = studio
            .project
            .tracks
            .iter()
            .find(|track| track.id == track_id)
            .and_then(|track| track.instrument.as_ref())
            .and_then(|instrument| instrument.sampler.as_ref())
            .unwrap();
        assert_eq!(
            sampler.sample, None,
            "MIDI-first batch must not target sampler after MIDI changes detail"
        );
        assert!(
            sampler.zones.is_empty(),
            "MIDI-first batch must not add sampler zones"
        );
        assert!(
            studio.project.tracks.iter().any(|track| {
                track.id != track_id
                    && track.kind == TrackKind::Audio
                    && track_clip_sources(&studio, track.id) == vec![wav.clone()]
            }),
            "WAV after MIDI import follows old sequential new-audio-track path: {}",
            studio.status
        );
        assert!(studio.error.is_none(), "{:?}", studio.error);
        assert!(studio.midi_connections.is_empty());
        drop(release_tx);
    }

    #[test]
    fn full_frame_recipe_insertion_and_os_drop_remain_independent() {
        let ctx = eg_test_context();
        let dir =
            std::env::temp_dir().join(format!("rusty-460-desktop-recipe-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let _scratch = ScratchDir(dir.clone());
        let wav = dir.join("after-recipe.wav");
        write_test_wav(&wav, 2_400, 48_000);
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project = Project::new("desktop recipe drop", Tempo::from_bpm(120.0).unwrap());
        studio.selected_track = None;
        studio.selected_clip = None;
        studio.history = ProjectHistory::new(&studio.project);
        studio.view = View::Arrangement;
        studio.detail = Detail::Channel;
        studio.select_master();
        studio.browser_section = BrowserSection::Mastering;
        studio.library_selected = Some("recipe:Clean Finish".into());
        studio.midi_last_scan = Some(Instant::now());
        studio.midi_ports.clear();
        let mut frame = eframe::Frame::_new_kittest();
        studio.midi_last_scan = Some(Instant::now());
        let _ = ctx.run(full_frame_raw(Vec::new()), |ctx| {
            eframe::App::update(&mut studio, ctx, &mut frame)
        });
        let mut raw = full_frame_raw(vec![egui::Event::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::COMMAND,
        }]);
        raw.modifiers = egui::Modifiers::COMMAND;
        studio.midi_last_scan = Some(Instant::now());
        let _ = ctx.run(raw, |ctx| eframe::App::update(&mut studio, ctx, &mut frame));
        let expected: Vec<_> = daw_core::recipe_effects(daw_core::MasteringRecipe::CleanFinish)
            .into_iter()
            .map(|effect| effect.kind)
            .collect();
        assert_eq!(
            studio
                .project
                .master
                .effects
                .iter()
                .map(|effect| effect.kind)
                .collect::<Vec<_>>(),
            expected,
            "full-frame recipe insertion still routes to master: {}",
            studio.status
        );
        assert!(studio.mastering.active.is_some());
        let master_before = studio.project.master.clone();
        let mut raw = full_frame_raw(vec![egui::Event::PointerMoved(Pos2::new(900.0, 300.0))]);
        raw.dropped_files = vec![egui::DroppedFile {
            path: Some(wav.clone()),
            ..Default::default()
        }];
        studio.midi_last_scan = Some(Instant::now());
        let _ = ctx.run(raw, |ctx| eframe::App::update(&mut studio, ctx, &mut frame));
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            studio.midi_last_scan = Some(Instant::now());
            let _ = ctx.run(full_frame_raw(Vec::new()), |ctx| {
                eframe::App::update(&mut studio, ctx, &mut frame)
            });
            let imported = studio.project.tracks.iter().any(|track| {
                track.kind == TrackKind::Audio
                    && track_clip_sources(&studio, track.id) == vec![wav.clone()]
            });
            if imported && os_drop_idle(&studio) {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "full-frame OS drop after recipe did not settle: {}",
                studio.status
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(studio.project.master, master_before);
        assert!(studio.mastering.active.is_some());
        assert!(studio.error.is_none(), "{:?}", studio.error);
        assert!(studio.midi_connections.is_empty());
    }

    #[test]
    fn history_restore_observes_rendered_outgoing_edit_before_next_poll() {
        fn text_centers(output: &egui::FullOutput, label: &str) -> Vec<Pos2> {
            let mut found = Vec::new();
            let mut stack: Vec<&egui::epaint::Shape> =
                output.shapes.iter().map(|clipped| &clipped.shape).collect();
            while let Some(shape) = stack.pop() {
                match shape {
                    egui::epaint::Shape::Text(text) if text.galley.text() == label => {
                        found.push(text.pos + text.galley.size() / 2.0);
                    }
                    egui::epaint::Shape::Vec(children) => stack.extend(children.iter()),
                    _ => {}
                }
            }
            found
        }

        for held_decoder in [false, true] {
            for use_jump in [false, true] {
                let tag = format!(
                    "history-rendered-outgoing-{}-{}",
                    if held_decoder {
                        "decoder"
                    } else {
                        "classifier"
                    },
                    if use_jump { "jump" } else { "step" }
                );
                let ctx = eg_test_context();
                let (mut studio, track, dir) = drum_rack_studio(&tag);
                let _scratch = ScratchDir(dir.clone());
                studio.midi_last_scan = Some(Instant::now());
                let old_path = dir.join("old-kick.wav");
                let x_path = dir.join("incoming-x.wav");
                write_test_wav(&old_path, 2_400, 48_000);
                write_test_wav(&x_path, 2_400, 48_000);
                let old_ref = SampleRef::File {
                    path: old_path.clone(),
                };
                let x_ref = SampleRef::File {
                    path: x_path.clone(),
                };
                studio.history = ProjectHistory::new(&studio.project);
                studio.soundfont_rebuild_pending = false;
                studio.view = View::Arrangement;
                studio.detail = Detail::Channel;
                studio.drum_ui.track = Some(track);
                studio.drum_ui.bank = daw_core::drum_rack::DrumBank::A;
                studio.drum_ui.selected_pad = 3;
                let draw = |studio: &mut Studio, events: Vec<egui::Event>| -> egui::FullOutput {
                    ctx.run(
                        egui::RawInput {
                            screen_rect: Some(Rect::from_min_size(
                                Pos2::ZERO,
                                Vec2::new(1400.0, 900.0),
                            )),
                            events,
                            ..Default::default()
                        },
                        |ctx| {
                            egui::CentralPanel::default().show(ctx, |ui| {
                                studio.draw_drum_rack_device(ui, track);
                            });
                        },
                    )
                };
                let initial = draw(&mut studio, Vec::new());
                let clear = text_centers(&initial, "CLEAR")[0];
                let pad_center = studio.drum_ui.pad_rects[3].center();
                let mut pad_release_tx = None;
                let mut pad_done_rx = None;
                let mut classifier_release_tx = None;
                if held_decoder {
                    let (worker, entered_rx, release_tx, done_rx) = barrier_pad_worker();
                    studio.library.pad_load.worker = Some(worker);
                    studio.library.hot_swap = Some(HotSwapTarget::Pad {
                        track,
                        bank: daw_core::drum_rack::DrumBank::A,
                        pad: 3,
                    });
                    assert!(studio.apply_hot_swap_item(&LibraryItem::Sample(x_path.clone())));
                    entered_rx
                        .recv_timeout(Duration::from_secs(2))
                        .expect("decoder for A entered while pending");
                    pad_release_tx = Some(release_tx);
                    pad_done_rx = Some(done_rx);
                } else {
                    let (entered_rx, release_tx) = inject_blocked_drop_classifier(&mut studio);
                    let _ = ctx.run(
                        egui::RawInput {
                            screen_rect: Some(Rect::from_min_size(
                                Pos2::ZERO,
                                Vec2::new(1400.0, 900.0),
                            )),
                            events: vec![egui::Event::PointerMoved(pad_center)],
                            ..Default::default()
                        },
                        |ctx| studio.handle_os_drop(ctx, vec![x_path.clone()]),
                    );
                    assert_eq!(
                        entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
                        x_path,
                        "classifier for A held"
                    );
                    classifier_release_tx = Some(release_tx);
                }
                // Real rendered CLEAR-pad edit A -> B after admission, before
                // any poll observes the outgoing project state.
                let button = |pos: Pos2, pressed: bool| egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                };
                let _ = draw(&mut studio, vec![egui::Event::PointerMoved(clear)]);
                let _ = draw(&mut studio, vec![button(clear, true)]);
                let _ = draw(&mut studio, vec![button(clear, false)]);
                for _ in 0..2 {
                    if pad_sample(&studio, track, 3).is_none() {
                        break;
                    }
                    let _ = draw(&mut studio, Vec::new());
                }
                assert_eq!(
                    pad_sample(&studio, track, 3),
                    None,
                    "rendered CLEAR edit changed pad A to B"
                );
                observe_swap(&mut studio);
                assert_eq!(studio.history.position(), 1);
                if use_jump {
                    studio.history_jump_to(0);
                } else {
                    studio.history_step(false);
                }
                assert_eq!(studio.history.position(), 0);
                let restored = studio.project.clone();
                assert_eq!(pad_sample(&studio, track, 3), Some(old_ref.clone()));
                if held_decoder {
                    pad_release_tx.take().unwrap().send(()).unwrap();
                    pad_done_rx
                        .take()
                        .unwrap()
                        .recv_timeout(Duration::from_secs(2))
                        .expect("pending decoder result delivered after Undo");
                    studio.poll_factory(&ctx);
                    assert_eq!(
                        studio.project, restored,
                        "stale decoder must not overwrite restored pad after rendered edit {tag}"
                    );
                    assert_eq!(pad_sample(&studio, track, 3), Some(old_ref.clone()));
                    assert!(
                        studio
                            .status
                            .contains("pad unchanged: target changed while loading"),
                        "{tag}: {}",
                        studio.status
                    );
                } else {
                    classifier_release_tx.take().unwrap().send(()).unwrap();
                    pump_os_drop(&mut studio, &ctx, os_drop_idle);
                    assert_eq!(
                        studio.project, restored,
                        "stale classifier must not overwrite restored pad after rendered edit {tag}"
                    );
                    assert_eq!(pad_sample(&studio, track, 3), Some(old_ref.clone()));
                    assert!(
                        studio
                            .status
                            .contains("drop ignored: pad target changed while classifying"),
                        "{tag}: {}",
                        studio.status
                    );
                }
                assert!(
                    !studio
                        .project
                        .tracks
                        .iter()
                        .flat_map(|track| track.all_clips())
                        .any(|clip| matches!(
                            &clip.kind,
                            ClipKind::Midi(midi)
                                if midi.notes.iter().any(|note| note.pitch == 63)
                        )),
                    "no unrelated pad mutation"
                );
                let _ = x_ref;
            }
        }
    }

    #[test]
    fn batched_and_split_same_pad_click_each_count_once_with_held_old_drop() {
        let ctx = eg_test_context();
        for batched in [true, false] {
            let tag = if batched { "batched" } else { "split" };
            let (mut studio, track, dir) = drum_rack_studio(&format!("held-pad-click-{tag}"));
            let _scratch = ScratchDir(dir.clone());
            studio.midi_last_scan = Some(Instant::now());
            let x_path = dir.join("held-old-drop.wav");
            write_test_wav(&x_path, 2_400, 48_000);
            let x_ref = SampleRef::File {
                path: x_path.clone(),
            };
            studio.view = View::Arrangement;
            studio.detail = Detail::Channel;
            studio.drum_ui.track = Some(track);
            studio.drum_ui.bank = daw_core::drum_rack::DrumBank::A;
            studio.drum_ui.selected_pad = 4;
            studio.history = ProjectHistory::new(&studio.project);
            studio.soundfont_rebuild_pending = false;
            let draw = |studio: &mut Studio, events: Vec<egui::Event>| -> egui::FullOutput {
                ctx.run(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(
                            Pos2::ZERO,
                            Vec2::new(1400.0, 900.0),
                        )),
                        events,
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            studio.draw_drum_rack_device(ui, track);
                        });
                    },
                )
            };
            let initial = draw(&mut studio, Vec::new());
            let pad3 = studio.drum_ui.pad_rects[3].center();
            let pad4 = studio.drum_ui.pad_rects[4].center();
            let nav_before_drop = studio.library.pad_load.selection_nav;
            let (entered_rx, release_tx) = inject_blocked_drop_classifier(&mut studio);
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1400.0, 900.0))),
                    events: vec![egui::Event::PointerMoved(pad3)],
                    ..Default::default()
                },
                |ctx| {
                    studio.handle_os_drop(ctx, vec![x_path.clone()]);
                    egui::CentralPanel::default().show(ctx, |ui| {
                        studio.draw_drum_rack_device(ui, track);
                    });
                },
            );
            assert_eq!(
                entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
                x_path
            );
            assert_eq!(studio.drum_ui.selected_pad, 4);
            let button = |pos: Pos2, pressed: bool| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            if batched {
                let _ = draw(
                    &mut studio,
                    vec![
                        egui::Event::PointerMoved(pad4),
                        button(pad4, true),
                        button(pad4, false),
                    ],
                );
                assert_eq!(
                    studio.library.pad_load.selection_nav,
                    nav_before_drop + 1,
                    "one-frame batched same-pad click counts once"
                );
            } else {
                let _ = draw(&mut studio, vec![egui::Event::PointerMoved(pad4)]);
                let _ = draw(&mut studio, vec![button(pad4, true)]);
                assert_eq!(
                    studio.library.pad_load.selection_nav,
                    nav_before_drop + 1,
                    "split-frame press counts once"
                );
                let _ = draw(&mut studio, vec![button(pad4, false)]);
                assert_eq!(
                    studio.library.pad_load.selection_nav,
                    nav_before_drop + 1,
                    "split-frame release does not double-count"
                );
            }
            let _ = initial;
            assert_eq!(studio.drum_ui.selected_pad, 4);
            release_tx.send(()).unwrap();
            pump_os_drop(&mut studio, &ctx, |studio| {
                pad_sample(studio, track, 3) == Some(x_ref.clone())
            });
            assert_eq!(
                studio.drum_ui.selected_pad, 4,
                "same-pad {tag} click must prevent earlier held drop selecting elsewhere"
            );
            assert_eq!(pad_sample(&studio, track, 3), Some(x_ref));
            drop(release_tx);
        }
    }

    fn geometry_drum_rack_studio(tag: &str) -> (Studio, u64, PathBuf) {
        let (mut studio, track, dir) = drum_rack_studio(tag);
        studio.midi_last_scan = Some(Instant::now());
        studio.midi_ports.clear();
        studio.history = ProjectHistory::new(&studio.project);
        studio.view = View::Arrangement;
        studio.detail = Detail::Channel;
        studio.detail_height = 560.0;
        studio.selected_track = Some(track);
        studio.drum_ui.track = Some(track);
        studio.drum_ui.bank = daw_core::drum_rack::DrumBank::A;
        studio.drum_ui.selected_pad = 3;
        (studio, track, dir)
    }

    fn full_frame_geometry_render(
        ctx: &egui::Context,
        studio: &mut Studio,
        frame: &mut eframe::Frame,
        events: Vec<egui::Event>,
        screen: Vec2,
    ) {
        let mut raw = full_frame_raw(events);
        raw.screen_rect = Some(Rect::from_min_size(Pos2::ZERO, screen));
        studio.midi_last_scan = Some(Instant::now());
        let _ = ctx.run(raw, |ctx| eframe::App::update(studio, ctx, frame));
    }

    #[test]
    fn full_frame_visible_pad_drop_is_nonblocking_and_targets_the_pad() {
        let ctx = eg_test_context();
        let dir = std::env::temp_dir().join(format!(
            "rusty-460-visible-pad-geometry-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let _scratch = ScratchDir(dir.clone());
        let wav = dir.join("visible-pad.wav");
        write_test_wav(&wav, 2_400, 48_000);
        let (mut studio, track, drum_dir) = geometry_drum_rack_studio("visible-pad-geom");
        let _drum_scratch = ScratchDir(drum_dir);
        let old_pad = pad_sample(&studio, track, 3);
        let mut frame = eframe::Frame::_new_kittest();
        full_frame_geometry_render(
            &ctx,
            &mut studio,
            &mut frame,
            Vec::new(),
            Vec2::new(1600.0, 1000.0),
        );
        let pad_rect = studio.drum_ui.pad_rects[3];
        assert!(pad_rect.is_positive(), "full frame laid out the pad grid");
        let center = pad_rect.center();
        assert!(
            studio.detail_rect.contains(center),
            "default geometry fixture must expose the target pad: rect {pad_rect:?} detail {:?}",
            studio.detail_rect
        );
        let (entered_rx, release_tx) = inject_blocked_drop_classifier(&mut studio);
        let mut raw = full_frame_raw(vec![egui::Event::PointerMoved(center)]);
        raw.dropped_files = vec![egui::DroppedFile {
            path: Some(wav.clone()),
            ..Default::default()
        }];
        studio.midi_last_scan = Some(Instant::now());
        let started = Instant::now();
        let _ = ctx.run(raw, |ctx| {
            studio.update_with_drop_release(ctx, Some(center))
        });
        assert!(started.elapsed() < Duration::from_millis(400));
        assert_eq!(studio.library.pad_load.drop_classify.outstanding, 1);
        assert_eq!(pad_sample(&studio, track, 3), old_pad);
        assert_eq!(
            entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            wav
        );
        release_tx.send(()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            full_frame_geometry_render(
                &ctx,
                &mut studio,
                &mut frame,
                Vec::new(),
                Vec2::new(1600.0, 1000.0),
            );
            if pad_sample(&studio, track, 3) == Some(SampleRef::File { path: wav.clone() })
                && os_drop_idle(&studio)
            {
                break;
            }
            assert!(Instant::now() < deadline, "visible pad drop did not settle");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(
            pad_sample(&studio, track, 3),
            Some(SampleRef::File { path: wav }),
            "visible rendered pad receives the drop"
        );
        drop(release_tx);
    }

    #[test]
    fn hidden_clipped_resized_or_replaced_pad_geometry_never_mutates_pad() {
        let ctx = eg_test_context();
        let dir = std::env::temp_dir().join(format!(
            "rusty-460-hidden-pad-geometry-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let _scratch = ScratchDir(dir.clone());
        let wav = dir.join("hidden-pad.wav");
        write_test_wav(&wav, 2_400, 48_000);

        // Freeze the Arrangement track after rendering the rack.
        {
            let (mut studio, track, drum_dir) = geometry_drum_rack_studio("hidden-pad-freeze");
            let _drum_scratch = ScratchDir(drum_dir);
            let old_pad = pad_sample(&studio, track, 3);
            let mut frame = eframe::Frame::_new_kittest();
            full_frame_geometry_render(
                &ctx,
                &mut studio,
                &mut frame,
                Vec::new(),
                Vec2::new(1600.0, 1000.0),
            );
            let center = studio.drum_ui.pad_rects[3].center();
            studio.project.track_mut(track).unwrap().frozen = Some(daw_core::FrozenRender {
                path: dir.join("freeze.wav"),
                frames: 48_000,
            });
            let mut raw = full_frame_raw(vec![egui::Event::PointerMoved(center)]);
            raw.dropped_files = vec![egui::DroppedFile {
                path: Some(wav.clone()),
                ..Default::default()
            }];
            studio.midi_last_scan = Some(Instant::now());
            let _ = ctx.run(raw, |ctx| {
                studio.update_with_drop_release(ctx, Some(center))
            });
            let deadline = Instant::now() + Duration::from_secs(5);
            while !os_drop_idle(&studio) && Instant::now() < deadline {
                full_frame_geometry_render(
                    &ctx,
                    &mut studio,
                    &mut frame,
                    Vec::new(),
                    Vec2::new(1600.0, 1000.0),
                );
                std::thread::sleep(Duration::from_millis(5));
            }
            assert_eq!(
                pad_sample(&studio, track, 3),
                old_pad,
                "frozen Arrangement track must not mutate hidden pad"
            );
        }

        // Collapse the detail panel so the pad grid is clipped away, then drop
        // at the former rendered pad position.
        {
            let (mut studio, track, drum_dir) = geometry_drum_rack_studio("hidden-pad-clipped");
            let _drum_scratch = ScratchDir(drum_dir);
            let old_pad = pad_sample(&studio, track, 3);
            let mut frame = eframe::Frame::_new_kittest();
            studio.detail_height = 180.0;
            full_frame_geometry_render(
                &ctx,
                &mut studio,
                &mut frame,
                Vec::new(),
                Vec2::new(1600.0, 1000.0),
            );
            let raw_rect = studio.drum_ui.pad_rects[3];
            let center = raw_rect.center();
            assert!(
                !studio.detail_rect.contains(center),
                "small detail panel clips target pad: rect {raw_rect:?} detail {:?}",
                studio.detail_rect
            );
            let mut raw = full_frame_raw(vec![egui::Event::PointerMoved(center)]);
            raw.dropped_files = vec![egui::DroppedFile {
                path: Some(wav.clone()),
                ..Default::default()
            }];
            studio.midi_last_scan = Some(Instant::now());
            let _ = ctx.run(raw, |ctx| {
                studio.update_with_drop_release(ctx, Some(center))
            });
            let deadline = Instant::now() + Duration::from_secs(5);
            while !os_drop_idle(&studio) && Instant::now() < deadline {
                full_frame_geometry_render(
                    &ctx,
                    &mut studio,
                    &mut frame,
                    Vec::new(),
                    Vec2::new(1600.0, 1000.0),
                );
                std::thread::sleep(Duration::from_millis(5));
            }
            assert_eq!(
                pad_sample(&studio, track, 3),
                old_pad,
                "clipped hidden pad must not be hit"
            );
        }

        // Resize window before a drop without re-rendering the rack at the new size.
        {
            let (mut studio, track, drum_dir) = geometry_drum_rack_studio("hidden-pad-resize");
            let _drum_scratch = ScratchDir(drum_dir);
            let old_pad = pad_sample(&studio, track, 3);
            let mut frame = eframe::Frame::_new_kittest();
            full_frame_geometry_render(
                &ctx,
                &mut studio,
                &mut frame,
                Vec::new(),
                Vec2::new(1600.0, 1000.0),
            );
            let center = studio.drum_ui.pad_rects[3].center();
            let mut raw = full_frame_raw(vec![egui::Event::PointerMoved(center)]);
            raw.screen_rect = Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 600.0)));
            raw.dropped_files = vec![egui::DroppedFile {
                path: Some(wav.clone()),
                ..Default::default()
            }];
            studio.midi_last_scan = Some(Instant::now());
            let _ = ctx.run(raw, |ctx| {
                studio.update_with_drop_release(ctx, Some(center))
            });
            let deadline = Instant::now() + Duration::from_secs(5);
            while !os_drop_idle(&studio) && Instant::now() < deadline {
                full_frame_geometry_render(
                    &ctx,
                    &mut studio,
                    &mut frame,
                    Vec::new(),
                    Vec2::new(900.0, 600.0),
                );
                std::thread::sleep(Duration::from_millis(5));
            }
            assert_eq!(
                pad_sample(&studio, track, 3),
                old_pad,
                "stale geometry after resize must not hit pad"
            );
        }

        // Project replacement with reused track/instrument IDs must clear geometry.
        {
            let (mut studio, track, drum_dir) = geometry_drum_rack_studio("hidden-pad-install");
            let _drum_scratch = ScratchDir(drum_dir);
            let old_pad = pad_sample(&studio, track, 3);
            let mut frame = eframe::Frame::_new_kittest();
            full_frame_geometry_render(
                &ctx,
                &mut studio,
                &mut frame,
                Vec::new(),
                Vec2::new(1600.0, 1000.0),
            );
            let center = studio.drum_ui.pad_rects[3].center();
            let mut replacement = studio.project.clone();
            replacement.name = "Geometry Replacement".into();
            studio.install_project_at(None, replacement.clone(), HashMap::new(), Vec::new());
            assert!(
                studio.drum_ui.pad_drop_geometry.is_none(),
                "project install clears cached pad drop geometry"
            );
            assert_eq!(
                pad_sample(&studio, track, 3),
                old_pad,
                "replacement begins with the same pad state"
            );
            let mut raw = full_frame_raw(vec![egui::Event::PointerMoved(center)]);
            raw.dropped_files = vec![egui::DroppedFile {
                path: Some(wav.clone()),
                ..Default::default()
            }];
            studio.midi_last_scan = Some(Instant::now());
            let _ = ctx.run(raw, |ctx| {
                studio.update_with_drop_release(ctx, Some(center))
            });
            let deadline = Instant::now() + Duration::from_secs(5);
            while !os_drop_idle(&studio) && Instant::now() < deadline {
                full_frame_geometry_render(
                    &ctx,
                    &mut studio,
                    &mut frame,
                    Vec::new(),
                    Vec2::new(1600.0, 1000.0),
                );
                std::thread::sleep(Duration::from_millis(5));
            }
            assert_eq!(
                pad_sample(&studio, track, 3),
                old_pad,
                "stale geometry from previous project must not mutate replacement pad"
            );
        }
    }

    #[test]
    fn absent_or_scroll_clipped_pad_geometry_is_cleared_or_rejected() {
        let ctx = eg_test_context();
        let dir = std::env::temp_dir().join(format!(
            "rusty-460-absent-clipped-pad-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let _scratch = ScratchDir(dir.clone());
        let wav = dir.join("absent-or-clipped.wav");
        write_test_wav(&wav, 2_400, 48_000);

        // Absence: switching away from CHANNEL stops rendering the rack and
        // clears the previous frame's geometry at frame end.
        {
            let (mut studio, track, drum_dir) = geometry_drum_rack_studio("absent-pad-geom");
            let _drum_scratch = ScratchDir(drum_dir);
            let old_pad = pad_sample(&studio, track, 3);
            let mut frame = eframe::Frame::_new_kittest();
            full_frame_geometry_render(
                &ctx,
                &mut studio,
                &mut frame,
                Vec::new(),
                Vec2::new(1600.0, 1000.0),
            );
            let center = studio.drum_ui.pad_rects[3].center();
            assert!(studio.drum_ui.pad_drop_geometry.is_some());
            studio.detail = Detail::Clip;
            full_frame_geometry_render(
                &ctx,
                &mut studio,
                &mut frame,
                Vec::new(),
                Vec2::new(1600.0, 1000.0),
            );
            assert!(
                studio.drum_ui.pad_drop_geometry.is_none(),
                "a frame without the rack clears cached hit geometry"
            );
            let mut raw = full_frame_raw(vec![egui::Event::PointerMoved(center)]);
            raw.dropped_files = vec![egui::DroppedFile {
                path: Some(wav.clone()),
                ..Default::default()
            }];
            studio.midi_last_scan = Some(Instant::now());
            let _ = ctx.run(raw, |ctx| {
                studio.update_with_drop_release(ctx, Some(center))
            });
            let deadline = Instant::now() + Duration::from_secs(5);
            while !os_drop_idle(&studio) && Instant::now() < deadline {
                full_frame_geometry_render(
                    &ctx,
                    &mut studio,
                    &mut frame,
                    Vec::new(),
                    Vec2::new(1600.0, 1000.0),
                );
                std::thread::sleep(Duration::from_millis(5));
            }
            assert_eq!(
                pad_sample(&studio, track, 3),
                old_pad,
                "absent CHANNEL view must not mutate hidden pad"
            );
        }

        // Scroll-clipped viewport: the pad widget lies at raw coordinates
        // outside the ScrollArea clip; only visible intersections are drops.
        {
            let (mut studio, track, drum_dir) = geometry_drum_rack_studio("scroll-clipped-pad");
            let _drum_scratch = ScratchDir(drum_dir);
            let old_pad = pad_sample(&studio, track, 3);
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(600.0, 320.0))),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        egui::ScrollArea::both()
                            .id_salt("scroll_clip_drop_fixture")
                            .max_width(260.0)
                            .max_height(120.0)
                            .scroll_offset(Vec2::new(0.0, 160.0))
                            .show(ui, |ui| {
                                studio.draw_drum_rack_device(ui, track);
                            });
                    });
                },
            );
            let raw_rect = studio.drum_ui.pad_rects[3];
            let visible = studio
                .drum_ui
                .pad_drop_geometry
                .as_ref()
                .expect("scroll-clipped rack rendered geometry")
                .visible_pad_rects[3];
            let raw_center = raw_rect.center();
            assert!(
                raw_rect.is_positive() && (!visible.is_positive() || !visible.contains(raw_center)),
                "pad 3 must be clipped or hidden in the scroll viewport: raw {raw_rect:?} visible {visible:?}"
            );
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(600.0, 320.0))),
                    events: vec![egui::Event::PointerMoved(raw_center)],
                    ..Default::default()
                },
                |ctx| studio.handle_os_drop(ctx, vec![wav.clone()]),
            );
            let deadline = Instant::now() + Duration::from_secs(5);
            while !os_drop_idle(&studio) && Instant::now() < deadline {
                studio.poll_factory(&ctx);
                std::thread::sleep(Duration::from_millis(5));
            }
            assert_eq!(
                pad_sample(&studio, track, 3),
                old_pad,
                "clipped-away raw pad rect portion must not target hidden pad"
            );
            assert_eq!(
                pad_sample(&studio, track, 3),
                old_pad,
                "scroll-clipped drop cannot alter previous project pad"
            );
        }
    }

    #[test]
    fn missing_or_stale_pointer_never_targets_pad_sampler_or_library() {
        let ctx = eg_test_context();
        let dir =
            std::env::temp_dir().join(format!("rusty-460-stale-pointer-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let _scratch = ScratchDir(dir.clone());
        let wav = dir.join("stale-pointer.wav");
        write_test_wav(&wav, 2_400, 48_000);
        let folder = dir.join("stale-folder");
        fs::create_dir_all(&folder).unwrap();

        // Stale pointer over a drum pad: the cursor was at the pad center on a
        // previous frame, but the drop frame carries no pointer movement.
        let (mut studio, track, drum_dir) = drum_rack_studio("stale-pad");
        let _drum_scratch = ScratchDir(drum_dir.clone());
        let old_pad = pad_sample(&studio, track, 3);
        prepare_pad_drop_ui(&mut studio, track);
        let pad_pos = Pos2::new(30.0, 20.0);
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1600.0, 1000.0))),
                events: vec![egui::Event::PointerMoved(pad_pos)],
                ..Default::default()
            },
            |_| {},
        );
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1600.0, 1000.0))),
                events: vec![],
                ..Default::default()
            },
            |ctx| studio.handle_os_drop(ctx, vec![wav.clone()]),
        );
        pump_os_drop(&mut studio, &ctx, os_drop_idle);
        assert_eq!(
            pad_sample(&studio, track, 3),
            old_pad,
            "stale pointer must not target a drum pad"
        );
        assert!(studio.library.pad_load.pending.is_none());

        // Missing pointer (never moved into the window) behaves the same.
        let (mut missing_pointer, missing_track, missing_dir) =
            drum_rack_studio("missing-pointer-pad");
        let _missing_scratch = ScratchDir(missing_dir);
        let missing_old = pad_sample(&missing_pointer, missing_track, 3);
        prepare_pad_drop_ui(&mut missing_pointer, missing_track);
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1600.0, 1000.0))),
                events: vec![],
                ..Default::default()
            },
            |ctx| missing_pointer.handle_os_drop(ctx, vec![wav.clone()]),
        );
        pump_os_drop(&mut missing_pointer, &ctx, os_drop_idle);
        assert_eq!(
            pad_sample(&missing_pointer, missing_track, 3),
            missing_old,
            "missing pointer must not target a drum pad"
        );

        // Stale pointer over the sampler panel.
        let (mut sampler, sampler_track) = sampler_drop_studio();
        let sampler_before = sampler
            .project
            .tracks
            .iter()
            .find(|t| t.id == sampler_track)
            .unwrap()
            .instrument
            .clone();
        let sampler_pos = Pos2::new(30.0, 20.0);
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1600.0, 1000.0))),
                events: vec![egui::Event::PointerMoved(sampler_pos)],
                ..Default::default()
            },
            |_| {},
        );
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1600.0, 1000.0))),
                events: vec![],
                ..Default::default()
            },
            |ctx| sampler.handle_os_drop(ctx, vec![wav.clone()]),
        );
        pump_os_drop(&mut sampler, &ctx, os_drop_idle);
        assert_eq!(
            sampler
                .project
                .tracks
                .iter()
                .find(|t| t.id == sampler_track)
                .unwrap()
                .instrument,
            sampler_before,
            "stale pointer must not mutate a sampler target"
        );

        // Stale pointer over the Library must not add a folder place.
        let mut library = Studio::with_sample_rate(48_000);
        library.settings = AppSettings::load(Some(dir.join("config")));
        library.library.panel = Rect::from_min_size(Pos2::ZERO, Vec2::new(260.0, 600.0));
        library.settings.library_places.clear();
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1600.0, 1000.0))),
                events: vec![egui::Event::PointerMoved(Pos2::new(100.0, 100.0))],
                ..Default::default()
            },
            |_| {},
        );
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1600.0, 1000.0))),
                events: vec![],
                ..Default::default()
            },
            |ctx| library.handle_os_drop(ctx, vec![folder.clone()]),
        );
        pump_os_drop(&mut library, &ctx, os_drop_idle);
        assert!(
            library.settings.library_places.is_empty(),
            "stale pointer must not add a Library folder place"
        );
    }

    fn full_frame_step(
        ctx: &egui::Context,
        studio: &mut Studio,
        frame: &mut eframe::Frame,
        events: Vec<egui::Event>,
        dropped: Vec<PathBuf>,
        time: Option<f64>,
    ) -> egui::FullOutput {
        let mut raw = full_frame_raw(events);
        if let Some(width) = ctx.data(|d| d.get_temp::<f32>(egui::Id::new("test_frame_width"))) {
            raw.screen_rect.as_mut().unwrap().set_width(width);
        }
        if let Some(height) = ctx.data(|d| d.get_temp::<f32>(egui::Id::new("test_frame_height"))) {
            raw.screen_rect.as_mut().unwrap().set_height(height);
        }
        raw.time = time;
        raw.dropped_files = dropped
            .into_iter()
            .map(|path| egui::DroppedFile {
                path: Some(path),
                ..Default::default()
            })
            .collect();
        studio.midi_last_scan = Some(Instant::now() + Duration::from_secs(86_400));
        ctx.run(raw, |ctx| eframe::App::update(studio, ctx, frame))
    }

    fn full_frame_drop_at(
        ctx: &egui::Context,
        studio: &mut Studio,
        release: Pos2,
        dropped: Vec<PathBuf>,
        time: f64,
    ) {
        let mut raw = full_frame_raw(Vec::new());
        raw.time = Some(time);
        raw.dropped_files = dropped
            .into_iter()
            .map(|path| egui::DroppedFile {
                path: Some(path),
                ..Default::default()
            })
            .collect();
        studio.midi_last_scan = Some(Instant::now());
        let _ = ctx.run(raw, |ctx| {
            studio.update_with_drop_release(ctx, Some(release))
        });
    }

    fn pump_full_frame_idle(ctx: &egui::Context, studio: &mut Studio, frame: &mut eframe::Frame) {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let _ = full_frame_step(ctx, studio, frame, Vec::new(), Vec::new(), None);
            if os_drop_idle(studio) {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "full-frame OS drop did not idle: {}",
                studio.status
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn history_window_rect(ctx: &egui::Context) -> Option<Rect> {
        ctx.memory(|memory| memory.area_rect(egui::Id::new(("eg_window", "history".to_owned()))))
    }

    fn drag_history_window_over(
        ctx: &egui::Context,
        studio: &mut Studio,
        frame: &mut eframe::Frame,
        target: Pos2,
    ) {
        studio.history_panel_open = true;
        let _ = full_frame_step(ctx, studio, frame, Vec::new(), Vec::new(), Some(1.0));
        let rect = history_window_rect(ctx).expect("history panel rendered its floating window");
        if rect.contains(target) {
            return;
        }
        let grab = Pos2::new(rect.center().x, rect.top() + 12.0);
        let offset = grab - rect.min;
        let new_grab = target - rect.size() / 2.0 + offset;
        let press = egui::Event::PointerButton {
            pos: grab,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        };
        let release = egui::Event::PointerButton {
            pos: new_grab,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        };
        let _ = full_frame_step(
            ctx,
            studio,
            frame,
            vec![egui::Event::PointerMoved(grab), press],
            Vec::new(),
            Some(2.0),
        );
        let _ = full_frame_step(
            ctx,
            studio,
            frame,
            vec![egui::Event::PointerMoved(new_grab)],
            Vec::new(),
            Some(2.1),
        );
        let _ = full_frame_step(
            ctx,
            studio,
            frame,
            vec![egui::Event::PointerMoved(new_grab), release],
            Vec::new(),
            Some(2.2),
        );
        let _ = full_frame_step(ctx, studio, frame, Vec::new(), Vec::new(), Some(2.3));
        let moved = history_window_rect(ctx).expect("history panel still rendered");
        assert!(
            moved.contains(target),
            "history window drag must cover target {target:?}; rect {moved:?}"
        );
    }

    #[test]
    fn sol897_explicit_stationary_release_targets_pad() {
        let ctx = eg_test_context();
        let dir = std::env::temp_dir().join(format!(
            "rusty-460-files-stationary-pad-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let _scratch = ScratchDir(dir.clone());
        let wav = dir.join("stationary-pad.wav");
        write_test_wav(&wav, 2_400, 48_000);
        let (mut studio, track, drum_dir) = geometry_drum_rack_studio("stationary-pad");
        let _drum_scratch = ScratchDir(drum_dir);
        let mut frame = eframe::Frame::_new_kittest();
        ctx.set_pixels_per_point(2.0);
        let _ = full_frame_step(
            &ctx,
            &mut studio,
            &mut frame,
            Vec::new(),
            Vec::new(),
            Some(1.0),
        );
        // The zoom update rescales the first pass once; settle the layout at
        // 1600x1000 points before taking the target geometry.
        let _ = full_frame_step(
            &ctx,
            &mut studio,
            &mut frame,
            Vec::new(),
            Vec::new(),
            Some(1.05),
        );
        let center = studio.drum_ui.pad_rects[3].center();
        assert!(center.is_finite());
        let _ = full_frame_step(
            &ctx,
            &mut studio,
            &mut frame,
            vec![egui::Event::PointerMoved(center)],
            Vec::new(),
            Some(1.1),
        );
        // Intervening repaint with no pointer motion.
        let _ = full_frame_step(
            &ctx,
            &mut studio,
            &mut frame,
            Vec::new(),
            Vec::new(),
            Some(2.0),
        );
        // An event-correlated point is already in egui units at this scale.
        full_frame_drop_at(&ctx, &mut studio, center, vec![wav.clone()], 3.0);
        pump_full_frame_idle(&ctx, &mut studio, &mut frame);
        assert_eq!(
            pad_sample(&studio, track, 3),
            Some(SampleRef::File { path: wav }),
            "explicit stationary release after an intervening repaint must target the visible pad; status {}",
            studio.status
        );
    }

    #[test]
    fn sol897_explicit_stationary_release_targets_sampler_base_and_zone() {
        let ctx = eg_test_context();
        let dir = std::env::temp_dir().join(format!(
            "rusty-460-stationary-sampler-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let _scratch = ScratchDir(dir.clone());
        let base_wav = dir.join("stationary-base.wav");
        let zone_wav = dir.join("stationary-zone.wav");
        write_test_wav(&base_wav, 2_400, 48_000);
        write_test_wav(&zone_wav, 48_000, 48_000);

        // Base target.
        let (mut studio, track_id) = sampler_drop_studio();
        let mut frame = eframe::Frame::_new_kittest();
        let (drop_rect, zone_rect) = full_frame_sampler_geometry(&ctx, &mut studio, &mut frame);
        let base_pos = sampler_base_point(drop_rect, zone_rect);
        let _ = full_frame_step(
            &ctx,
            &mut studio,
            &mut frame,
            vec![egui::Event::PointerMoved(base_pos)],
            Vec::new(),
            Some(1.1),
        );
        let _ = full_frame_step(
            &ctx,
            &mut studio,
            &mut frame,
            Vec::new(),
            Vec::new(),
            Some(2.0),
        );
        full_frame_drop_at(&ctx, &mut studio, base_pos, vec![base_wav.clone()], 3.0);
        pump_full_frame_idle(&ctx, &mut studio, &mut frame);
        assert_eq!(
            sampler_sample(&studio, track_id),
            Some(SampleRef::File { path: base_wav }),
            "stationary base release must reach the visible sampler; status {}",
            studio.status
        );

        // Zone target.
        let (mut studio, track_id) = sampler_drop_studio();
        let mut frame = eframe::Frame::_new_kittest();
        let (_drop_rect, zone_rect) = full_frame_sampler_geometry(&ctx, &mut studio, &mut frame);
        let zone_pos = zone_rect.center();
        let _ = full_frame_step(
            &ctx,
            &mut studio,
            &mut frame,
            vec![egui::Event::PointerMoved(zone_pos)],
            Vec::new(),
            Some(4.1),
        );
        let _ = full_frame_step(
            &ctx,
            &mut studio,
            &mut frame,
            Vec::new(),
            Vec::new(),
            Some(5.0),
        );
        full_frame_drop_at(&ctx, &mut studio, zone_pos, vec![zone_wav.clone()], 6.0);
        pump_full_frame_idle(&ctx, &mut studio, &mut frame);
        assert_eq!(
            sampler_zones(&studio, track_id),
            vec![SampleRef::File { path: zone_wav }],
            "stationary zone release must reach the visible zone map; status {}",
            studio.status
        );
    }

    #[test]
    fn sol897_explicit_stationary_release_adds_library_place() {
        let ctx = eg_test_context();
        let dir = std::env::temp_dir().join(format!(
            "rusty-460-stationary-library-{}",
            std::process::id()
        ));
        let config = std::env::temp_dir().join(format!(
            "rusty-460-stationary-library-config-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_dir_all(&config);
        fs::create_dir_all(&dir).unwrap();
        fs::create_dir_all(&config).unwrap();
        let _scratch = ScratchDir(dir.clone());
        let _config_scratch = ScratchDir(config.clone());
        let mut studio = Studio::with_sample_rate(48_000);
        studio.settings = AppSettings::load(Some(config));
        studio.library.panel = Rect::from_min_size(Pos2::ZERO, Vec2::new(260.0, 600.0));
        let mut frame = eframe::Frame::_new_kittest();
        let _ = full_frame_step(
            &ctx,
            &mut studio,
            &mut frame,
            Vec::new(),
            Vec::new(),
            Some(1.0),
        );
        let library_pos = Pos2::new(100.0, 300.0);
        assert!(
            studio.library.panel.contains(library_pos),
            "library panel fixture: {:?}",
            studio.library.panel
        );
        let _ = full_frame_step(
            &ctx,
            &mut studio,
            &mut frame,
            vec![egui::Event::PointerMoved(library_pos)],
            Vec::new(),
            Some(1.1),
        );
        let _ = full_frame_step(
            &ctx,
            &mut studio,
            &mut frame,
            Vec::new(),
            Vec::new(),
            Some(2.0),
        );
        full_frame_drop_at(&ctx, &mut studio, library_pos, vec![dir.clone()], 3.0);
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let _ = full_frame_step(&ctx, &mut studio, &mut frame, Vec::new(), Vec::new(), None);
            studio.pump_library_index();
            if os_drop_idle(&studio)
                && studio.library.pending_saves == 0
                && studio.settings.library_places.contains(&dir)
            {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "stationary folder release did not add a Library place; status {}",
                studio.status
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(studio.settings.library_places, vec![dir]);
    }

    #[test]
    fn sol897_freeze_classifier_rejects_pad_without_history() {
        let ctx = eg_test_context();
        let dir = std::env::temp_dir().join(format!(
            "rusty-460-files-freeze-classifier-pad-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let _scratch = ScratchDir(dir.clone());
        let wav = dir.join("freeze-pad.wav");
        write_test_wav(&wav, 2_400, 48_000);
        let (mut studio, track, drum_dir) = geometry_drum_rack_studio("freeze-classifier-pad");
        let _drum_scratch = ScratchDir(drum_dir);
        let mut frame = eframe::Frame::_new_kittest();
        let _ = full_frame_step(
            &ctx,
            &mut studio,
            &mut frame,
            Vec::new(),
            Vec::new(),
            Some(1.0),
        );
        let center = studio.drum_ui.pad_rects[3].center();
        assert!(studio.detail_rect.contains(center));
        let (entered_rx, release_tx) = inject_blocked_drop_classifier(&mut studio);
        full_frame_drop_at(&ctx, &mut studio, center, vec![wav.clone()], 2.0);
        assert_eq!(
            entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            wav
        );
        studio.project.track_mut(track).unwrap().frozen = Some(daw_core::FrozenRender {
            path: dir.join("freeze.wav"),
            frames: 48_000,
        });
        let selection = studio.editor_selection();
        studio
            .history
            .observe(&mut studio.project, selection, false);
        let frozen_project = studio.project.clone();
        let position = studio.history.position();
        let undo = studio.history.undo_len();
        release_tx.send(()).unwrap();
        pump_full_frame_idle(&ctx, &mut studio, &mut frame);
        assert_eq!(
            studio.project, frozen_project,
            "freeze while the classifier is held must reject the stale pad target; status {}",
            studio.status
        );
        assert_eq!(
            studio.history.position(),
            position,
            "no false pad history step"
        );
        assert_eq!(studio.history.undo_len(), undo, "no false pad undo entry");
        drop(release_tx);
    }

    #[test]
    fn sol897_freeze_decoder_rejects_pad_commit_without_history() {
        let ctx = eg_test_context();
        let dir = std::env::temp_dir().join(format!(
            "rusty-460-files-freeze-decoder-pad-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let _scratch = ScratchDir(dir.clone());
        let wav = dir.join("freeze-decoder-pad.wav");
        write_test_wav(&wav, 2_400, 48_000);
        let (mut studio, track, drum_dir) = geometry_drum_rack_studio("freeze-decoder-pad");
        let _drum_scratch = ScratchDir(drum_dir);
        let mut frame = eframe::Frame::_new_kittest();
        let _ = full_frame_step(
            &ctx,
            &mut studio,
            &mut frame,
            Vec::new(),
            Vec::new(),
            Some(1.0),
        );
        let center = studio.drum_ui.pad_rects[3].center();
        assert!(studio.detail_rect.contains(center));
        let (pad_worker, pad_entered_rx, pad_release_tx, pad_done_rx) = barrier_pad_worker();
        studio.library.pad_load.worker = Some(pad_worker);
        let (entered_rx, release_tx) = inject_blocked_drop_classifier(&mut studio);
        full_frame_drop_at(&ctx, &mut studio, center, vec![wav.clone()], 2.0);
        assert_eq!(
            entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            wav
        );
        release_tx.send(()).unwrap();
        pump_until(&mut studio, &ctx, "pad decoder entered", |studio| {
            studio.library.pad_load.pending.is_some()
        });
        pad_entered_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("blocked pad decoder entered");
        studio.project.track_mut(track).unwrap().frozen = Some(daw_core::FrozenRender {
            path: dir.join("freeze.wav"),
            frames: 48_000,
        });
        let selection = studio.editor_selection();
        studio
            .history
            .observe(&mut studio.project, selection, false);
        let frozen_project = studio.project.clone();
        let position = studio.history.position();
        let undo = studio.history.undo_len();
        pad_release_tx.send(()).unwrap();
        pad_done_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("blocked pad decoder delivered its result");
        pump_full_frame_idle(&ctx, &mut studio, &mut frame);
        assert_eq!(
            studio.project, frozen_project,
            "freeze before decoder release must reject the stale pad commit; status {}",
            studio.status
        );
        assert_eq!(
            studio.history.position(),
            position,
            "no false pad history step"
        );
        assert_eq!(studio.history.undo_len(), undo, "no false pad undo entry");
        drop(release_tx);
    }

    #[test]
    fn sol897_freeze_classifier_rejects_sampler_without_history() {
        let ctx = eg_test_context();
        let dir = std::env::temp_dir().join(format!(
            "rusty-460-freeze-classifier-sampler-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let _scratch = ScratchDir(dir.clone());
        let wav = dir.join("freeze-sampler.wav");
        write_test_wav(&wav, 2_400, 48_000);
        let (mut studio, track_id) = sampler_drop_studio();
        let mut frame = eframe::Frame::_new_kittest();
        let (drop_rect, zone_rect) = full_frame_sampler_geometry(&ctx, &mut studio, &mut frame);
        let base_pos = sampler_base_point(drop_rect, zone_rect);
        let (entered_rx, release_tx) = inject_blocked_drop_classifier(&mut studio);
        full_frame_drop_at(&ctx, &mut studio, base_pos, vec![wav.clone()], 2.0);
        assert_eq!(
            entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            wav
        );
        studio.project.track_mut(track_id).unwrap().frozen = Some(daw_core::FrozenRender {
            path: dir.join("freeze.wav"),
            frames: 48_000,
        });
        let selection = studio.editor_selection();
        studio
            .history
            .observe(&mut studio.project, selection, false);
        let frozen_project = studio.project.clone();
        let position = studio.history.position();
        let undo = studio.history.undo_len();
        release_tx.send(()).unwrap();
        pump_full_frame_idle(&ctx, &mut studio, &mut frame);
        assert_eq!(
            studio.project, frozen_project,
            "freeze while the classifier is held must reject the stale sampler target; status {}",
            studio.status
        );
        assert_eq!(
            studio.history.position(),
            position,
            "no false sampler history step"
        );
        assert_eq!(
            studio.history.undo_len(),
            undo,
            "no false sampler undo entry"
        );

        // Session drops remain allowed on a frozen Arrangement track.
        let (mut session_studio, session_track) = sampler_drop_studio();
        session_studio.view = View::Session;
        session_studio.sampler_ui.set_test_zone_rect(None);
        session_studio
            .project
            .track_mut(session_track)
            .unwrap()
            .frozen = Some(daw_core::FrozenRender {
            path: dir.join("freeze-session.wav"),
            frames: 48_000,
        });
        let (entered_rx, release_tx) = inject_blocked_drop_classifier(&mut session_studio);
        let _ = ctx.run(
            egui::RawInput {
                events: vec![egui::Event::PointerMoved(Pos2::new(30.0, 20.0))],
                ..Default::default()
            },
            |ctx| session_studio.handle_os_drop(ctx, vec![wav.clone()]),
        );
        assert_eq!(
            entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            wav
        );
        release_tx.send(()).unwrap();
        pump_os_drop(&mut session_studio, &ctx, |studio| {
            sampler_sample(studio, session_track) == Some(SampleRef::File { path: wav.clone() })
        });
        assert_eq!(
            sampler_sample(&session_studio, session_track),
            Some(SampleRef::File { path: wav }),
            "Session sampler drop should not be blocked by Arrangement freeze; status {}",
            session_studio.status
        );
        drop(release_tx);
    }

    #[test]
    fn sol897_mixed_drop_clears_cached_audio_lane_after_midi() {
        let ctx = eg_test_context();
        let dir =
            std::env::temp_dir().join(format!("rusty-460-mixed-order-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let _scratch = ScratchDir(dir.clone());
        let a = dir.join("a.wav");
        let b = dir.join("b.wav");
        let midi = dir.join("ok.mid");
        let bad_midi = dir.join("bad.mid");
        write_test_wav(&a, 2_400, 48_000);
        write_test_wav(&b, 2_400, 48_000);
        let (bytes, _) = Studio::with_sample_rate(48_000)
            .midi_export_bytes(true)
            .unwrap();
        fs::write(&midi, bytes).unwrap();
        fs::write(&bad_midi, b"not a midi file").unwrap();

        let mixed_studio = |view: View| {
            let mut studio = Studio::with_sample_rate(48_000);
            studio.project = Project::new("mixed order", Tempo::from_bpm(120.0).unwrap());
            studio
                .project
                .tracks
                .push(Track::new(1, "EXISTING MIDI", TrackKind::Midi));
            studio.selected_track = Some(1);
            studio.view = view;
            studio.library.panel =
                Rect::from_min_size(Pos2::new(600.0, 0.0), Vec2::new(260.0, 600.0));
            studio
        };
        let audio_sources = |studio: &Studio, view: View| -> Vec<Vec<PathBuf>> {
            studio
                .project
                .tracks
                .iter()
                .filter(|track| track.kind == TrackKind::Audio)
                .map(|track| match view {
                    View::Arrangement => track_clip_sources(studio, track.id),
                    View::Session => track_session_sources(studio, track.id),
                })
                .collect()
        };
        let sorted_sources = |mut sources: Vec<Vec<PathBuf>>| -> Vec<Vec<PathBuf>> {
            sources.sort();
            sources
        };

        let view_label = |view: View| match view {
            View::Arrangement => "Arrangement",
            View::Session => "Session",
        };
        for view in [View::Arrangement, View::Session] {
            // [MIDI, WAV]
            let mut studio = mixed_studio(view);
            let mut frame = eframe::Frame::_new_kittest();
            let _ = full_frame_step(
                &ctx,
                &mut studio,
                &mut frame,
                Vec::new(),
                vec![midi.clone(), a.clone()],
                Some(1.0),
            );
            pump_full_frame_idle(&ctx, &mut studio, &mut frame);
            assert_eq!(
                sorted_sources(audio_sources(&studio, view)),
                vec![vec![a.clone()]],
                "{}: [MIDI, WAV] creates one new audio lane; status {}",
                view_label(view),
                studio.status
            );

            // [WAV A, MIDI, WAV B]
            let mut studio = mixed_studio(view);
            let mut frame = eframe::Frame::_new_kittest();
            let _ = full_frame_step(
                &ctx,
                &mut studio,
                &mut frame,
                Vec::new(),
                vec![a.clone(), midi.clone(), b.clone()],
                Some(2.0),
            );
            pump_full_frame_idle(&ctx, &mut studio, &mut frame);
            assert_eq!(
                sorted_sources(audio_sources(&studio, view)),
                sorted_sources(vec![vec![a.clone()], vec![b.clone()]]),
                "{}: [WAV A, MIDI, WAV B] creates two new audio lanes; status {}",
                view_label(view),
                studio.status
            );

            // [WAV A, failed MIDI, WAV B] keeps the old sequential append.
            let mut studio = mixed_studio(view);
            let mut frame = eframe::Frame::_new_kittest();
            let _ = full_frame_step(
                &ctx,
                &mut studio,
                &mut frame,
                Vec::new(),
                vec![a.clone(), bad_midi.clone(), b.clone()],
                Some(3.0),
            );
            pump_full_frame_idle(&ctx, &mut studio, &mut frame);
            assert_eq!(
                sorted_sources(audio_sources(&studio, view)),
                vec![vec![a.clone(), b.clone()]],
                "{}: failed MIDI must not clear the cached new audio lane; status {}",
                view_label(view),
                studio.status
            );
        }
    }

    #[test]
    fn sol897_history_window_blocks_pad_drop() {
        let ctx = eg_test_context();
        let dir = std::env::temp_dir().join(format!(
            "rusty-460-files-overlay-pad-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let _scratch = ScratchDir(dir.clone());
        let covered_wav = dir.join("covered-pad.wav");
        let visible_wav = dir.join("visible-pad.wav");
        write_test_wav(&covered_wav, 2_400, 48_000);
        write_test_wav(&visible_wav, 2_400, 48_000);
        let (mut studio, track, drum_dir) = geometry_drum_rack_studio("overlay-pad");
        let _drum_scratch = ScratchDir(drum_dir);
        let old_pad = pad_sample(&studio, track, 3);
        let mut frame = eframe::Frame::_new_kittest();
        let _ = full_frame_step(
            &ctx,
            &mut studio,
            &mut frame,
            Vec::new(),
            Vec::new(),
            Some(1.0),
        );
        let center = studio.drum_ui.pad_rects[3].center();
        assert!(studio.detail_rect.contains(center));
        drag_history_window_over(&ctx, &mut studio, &mut frame, center);
        assert!(
            history_window_rect(&ctx).is_some_and(|rect| rect.contains(center)),
            "History window must cover the pad"
        );
        let before_covered = studio.project.clone();
        let selection_before_covered = studio.selected_track;
        // A missing event or a later move away cannot defeat the overlay veto.
        for events in [Vec::new(), vec![egui::Event::PointerMoved(Pos2::ZERO)]] {
            let _ = full_frame_step(
                &ctx,
                &mut studio,
                &mut frame,
                events,
                vec![covered_wav.clone()],
                None,
            );
            pump_full_frame_idle(&ctx, &mut studio, &mut frame);
            assert_eq!(
                studio.project, before_covered,
                "path-only WAV behind History"
            );
            assert_eq!(studio.selected_track, selection_before_covered);
        }
        full_frame_drop_at(&ctx, &mut studio, center, vec![covered_wav], 4.0);
        pump_full_frame_idle(&ctx, &mut studio, &mut frame);
        assert_eq!(
            pad_sample(&studio, track, 3),
            old_pad,
            "floating History window must block the pad behind it; status {}",
            studio.status
        );
        assert_eq!(
            studio.project, before_covered,
            "covered pad drop must not fall through to global audio import behind the overlay"
        );
        assert_eq!(studio.selected_track, selection_before_covered);

        studio.history_panel_open = false;
        let _ = full_frame_step(
            &ctx,
            &mut studio,
            &mut frame,
            Vec::new(),
            Vec::new(),
            Some(5.0),
        );
        let _ = full_frame_step(
            &ctx,
            &mut studio,
            &mut frame,
            Vec::new(),
            Vec::new(),
            Some(5.1),
        );
        full_frame_drop_at(&ctx, &mut studio, center, vec![visible_wav.clone()], 6.0);
        pump_full_frame_idle(&ctx, &mut studio, &mut frame);
        assert_eq!(
            pad_sample(&studio, track, 3),
            Some(SampleRef::File { path: visible_wav }),
            "uncovered visible pad receives the drop; status {}",
            studio.status
        );
    }

    #[test]
    fn sol897_history_window_blocks_sampler_base_and_zone() {
        let dir =
            std::env::temp_dir().join(format!("rusty-460-overlay-sampler-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let _scratch = ScratchDir(dir.clone());
        let ctx = eg_test_context();
        let base_wav = dir.join("covered-base.wav");
        let zone_wav = dir.join("covered-zone.wav");
        let visible_base = dir.join("visible-base.wav");
        let visible_zone = dir.join("visible-zone.wav");
        write_test_wav(&base_wav, 2_400, 48_000);
        write_test_wav(&zone_wav, 48_000, 48_000);
        write_test_wav(&visible_base, 2_400, 48_000);
        write_test_wav(&visible_zone, 48_000, 48_000);

        // Covered base target.
        let (mut studio, track_id) = sampler_drop_studio();
        let mut frame = eframe::Frame::_new_kittest();
        let (drop_rect, zone_rect) = full_frame_sampler_geometry(&ctx, &mut studio, &mut frame);
        let base_pos = sampler_base_point(drop_rect, zone_rect);
        drag_history_window_over(&ctx, &mut studio, &mut frame, base_pos);
        let before_covered_base = studio.project.clone();
        let selection_before_covered_base = studio.selected_track;
        full_frame_drop_at(&ctx, &mut studio, base_pos, vec![base_wav], 4.0);
        pump_full_frame_idle(&ctx, &mut studio, &mut frame);
        assert_eq!(
            sampler_sample(&studio, track_id),
            None,
            "History window must block the sampler base behind it; status {}",
            studio.status
        );
        assert_eq!(
            studio.project, before_covered_base,
            "covered sampler base drop must not fall through to global audio import behind the overlay"
        );
        assert_eq!(studio.selected_track, selection_before_covered_base);
        studio.history_panel_open = false;
        let _ = full_frame_step(
            &ctx,
            &mut studio,
            &mut frame,
            Vec::new(),
            Vec::new(),
            Some(5.0),
        );
        let _ = full_frame_step(
            &ctx,
            &mut studio,
            &mut frame,
            Vec::new(),
            Vec::new(),
            Some(5.1),
        );
        full_frame_drop_at(&ctx, &mut studio, base_pos, vec![visible_base.clone()], 6.0);
        pump_full_frame_idle(&ctx, &mut studio, &mut frame);
        assert_eq!(
            sampler_sample(&studio, track_id),
            Some(SampleRef::File { path: visible_base }),
            "uncovered sampler base receives the drop; status {}",
            studio.status
        );

        // Covered zone target (fresh context keeps egui time monotonic).
        let ctx = eg_test_context();
        let (mut studio, track_id) = sampler_drop_studio();
        let mut frame = eframe::Frame::_new_kittest();
        let (_drop_rect, zone_rect) = full_frame_sampler_geometry(&ctx, &mut studio, &mut frame);
        let zone_pos = zone_rect.center();
        drag_history_window_over(&ctx, &mut studio, &mut frame, zone_pos);
        let before_covered_zone = studio.project.clone();
        let selection_before_covered_zone = studio.selected_track;
        full_frame_drop_at(&ctx, &mut studio, zone_pos, vec![zone_wav], 7.0);
        pump_full_frame_idle(&ctx, &mut studio, &mut frame);
        assert!(
            sampler_zones(&studio, track_id).is_empty(),
            "History window must block the sampler zone map behind it; status {}",
            studio.status
        );
        assert_eq!(
            studio.project, before_covered_zone,
            "covered sampler zone drop must not fall through to global audio import behind the overlay"
        );
        assert_eq!(studio.selected_track, selection_before_covered_zone);
        studio.history_panel_open = false;
        let _ = full_frame_step(
            &ctx,
            &mut studio,
            &mut frame,
            Vec::new(),
            Vec::new(),
            Some(8.0),
        );
        let _ = full_frame_step(
            &ctx,
            &mut studio,
            &mut frame,
            Vec::new(),
            Vec::new(),
            Some(8.1),
        );
        full_frame_drop_at(&ctx, &mut studio, zone_pos, vec![visible_zone.clone()], 9.0);
        pump_full_frame_idle(&ctx, &mut studio, &mut frame);
        assert_eq!(
            sampler_zones(&studio, track_id),
            vec![SampleRef::File { path: visible_zone }],
            "uncovered sampler zone map receives the drop; status {}",
            studio.status
        );
    }

    #[test]
    fn sol897_clipped_sampler_geometry_rejects_hidden_points() {
        let ctx = eg_test_context();
        let dir =
            std::env::temp_dir().join(format!("rusty-460-clipped-sampler-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let _scratch = ScratchDir(dir.clone());
        let hidden_base_wav = dir.join("hidden-base.wav");
        let hidden_zone_wav = dir.join("hidden-zone.wav");
        let visible_wav = dir.join("visible-base.wav");
        write_test_wav(&hidden_base_wav, 2_400, 48_000);
        write_test_wav(&hidden_zone_wav, 48_000, 48_000);
        write_test_wav(&visible_wav, 2_400, 48_000);

        let clipped_studio = || {
            let (mut studio, track_id) = sampler_drop_studio();
            studio.view = View::Arrangement;
            studio.detail = Detail::Channel;
            studio.library.panel =
                Rect::from_min_size(Pos2::new(1200.0, 0.0), Vec2::new(260.0, 600.0));
            (studio, track_id)
        };
        let render_clipped = |studio: &mut Studio, track_id: u64, ctx: &egui::Context| {
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(600.0, 320.0))),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        egui::ScrollArea::both()
                            .id_salt("clipped_sampler_drop_fixture")
                            .max_width(300.0)
                            .max_height(80.0)
                            .show(ui, |ui| {
                                studio.draw_sampler_device(ui, track_id);
                            });
                    });
                },
            );
        };
        let raw_rects = |studio: &Studio| {
            let geometry = studio
                .sampler_ui
                .drop_geometry
                .as_ref()
                .expect("clipped sampler rendered drop geometry");
            (
                geometry.raw_base_rect,
                geometry.raw_zone_rect.expect("raw sampler zone rect"),
                geometry.clip_rect,
            )
        };
        let grid_point = |rect: Rect, predicate: &dyn Fn(Pos2) -> bool| {
            (0..20)
                .flat_map(|row| (0..20).map(move |col| (row, col)))
                .map(|(row, col)| {
                    rect.min
                        + Vec2::new(
                            rect.width() * (col as f32 + 0.5) / 20.0,
                            rect.height() * (row as f32 + 0.5) / 20.0,
                        )
                })
                .find(|pos| rect.contains(*pos) && predicate(*pos))
                .expect("clipped sampler has the required point")
        };

        // Clipped-away zone map.
        {
            let (mut studio, track_id) = clipped_studio();
            render_clipped(&mut studio, track_id, &ctx);
            let (_raw_base, raw_zone, clip_rect) = raw_rects(&studio);
            let hidden_zone = raw_zone.center();
            assert!(
                !clip_rect.contains(hidden_zone),
                "zone map clipped below viewport"
            );
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(600.0, 320.0))),
                    events: vec![egui::Event::PointerMoved(hidden_zone)],
                    ..Default::default()
                },
                |ctx| studio.handle_os_drop(ctx, vec![hidden_zone_wav.clone()]),
            );
            pump_os_drop(&mut studio, &ctx, os_drop_idle);
            assert!(
                sampler_zones(&studio, track_id).is_empty(),
                "clipped-away zone map must not receive the drop; status {}",
                studio.status
            );
        }

        // Clipped-away base area of the same raw panel.
        {
            let (mut studio, track_id) = clipped_studio();
            render_clipped(&mut studio, track_id, &ctx);
            let (raw_base, raw_zone, clip_rect) = raw_rects(&studio);
            let hidden_base = grid_point(raw_base, &|pos| {
                !raw_zone.contains(pos) && !clip_rect.contains(pos)
            });
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(600.0, 320.0))),
                    events: vec![egui::Event::PointerMoved(hidden_base)],
                    ..Default::default()
                },
                |ctx| studio.handle_os_drop(ctx, vec![hidden_base_wav.clone()]),
            );
            pump_os_drop(&mut studio, &ctx, os_drop_idle);
            assert_eq!(
                sampler_sample(&studio, track_id),
                None,
                "clipped-away panel area must not receive the base drop; status {}",
                studio.status
            );
        }

        // Visible part of the clipped panel still receives a base drop.
        {
            let (mut studio, track_id) = clipped_studio();
            render_clipped(&mut studio, track_id, &ctx);
            let geometry = studio
                .sampler_ui
                .drop_geometry
                .as_ref()
                .expect("clipped sampler re-rendered geometry");
            let visible_base = geometry.base_rect;
            let raw_zone = geometry.raw_zone_rect.expect("raw sampler zone rect");
            assert!(
                visible_base.is_positive(),
                "clipped base rect must have a visible intersection: {visible_base:?}"
            );
            let visible_point = grid_point(visible_base, &|pos| !raw_zone.contains(pos));
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(600.0, 320.0))),
                    events: vec![egui::Event::PointerMoved(visible_point)],
                    ..Default::default()
                },
                |ctx| studio.handle_os_drop(ctx, vec![visible_wav.clone()]),
            );
            pump_os_drop(&mut studio, &ctx, os_drop_idle);
            assert_eq!(
                sampler_sample(&studio, track_id),
                Some(SampleRef::File { path: visible_wav }),
                "visible clipped sampler area remains a valid base hit; status {}",
                studio.status
            );
        }
    }

    #[test]
    fn astra_native_stationary_path_only_drop_never_replaces_sampler_or_adds_a_place() {
        let dir = std::env::temp_dir().join(format!("rusty-460-path-only-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let _scratch = ScratchDir(dir.clone());
        let wav = dir.join("stationary.wav");
        write_test_wav(&wav, 2_400, 48_000);
        for folder in [false, true] {
            let ctx = eg_test_context();
            let (mut studio, track) = sampler_drop_studio();
            studio.settings = AppSettings::load(Some(dir.join("config")));
            let before_places = studio.settings.library_places.clone();
            let before_sample = sampler_sample(&studio, track);
            let before_zones = sampler_zones(&studio, track);
            let mut frame = eframe::Frame::_new_kittest();
            let (base, zone) = full_frame_sampler_geometry(&ctx, &mut studio, &mut frame);
            let at = if folder {
                assert!(studio.library.panel.is_positive());
                studio.library.panel.center()
            } else {
                sampler_base_point(base, zone)
            };
            assert!(at.is_finite());
            let path = if folder { dir.clone() } else { wav.clone() };
            let _ = full_frame_step(
                &ctx,
                &mut studio,
                &mut frame,
                vec![egui::Event::PointerMoved(at)],
                Vec::new(),
                Some(1.1),
            );
            let _ = full_frame_step(
                &ctx,
                &mut studio,
                &mut frame,
                Vec::new(),
                vec![path],
                Some(2.0),
            );
            pump_full_frame_idle(&ctx, &mut studio, &mut frame);
            assert_eq!(studio.settings.library_places, before_places);
            assert_eq!(sampler_sample(&studio, track), before_sample);
            assert_eq!(sampler_zones(&studio, track), before_zones);
            if folder {
                assert!(studio.status.contains("+ folder"), "{}", studio.status);
            } else {
                assert!(
                    studio
                        .project
                        .tracks
                        .iter()
                        .any(|track| clip_sources(track).contains(&wav))
                );
            }
        }
    }

    #[test]
    fn sol897_native_path_only_drop_does_not_reuse_stale_pad_target() {
        let ctx = eg_test_context();
        let dir = std::env::temp_dir().join(format!(
            "rusty-460-files-failed-pointer-pad-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let _scratch = ScratchDir(dir.clone());
        let wav = dir.join("failed-pointer.wav");
        write_test_wav(&wav, 2_400, 48_000);
        let (mut studio, track, drum_dir) = geometry_drum_rack_studio("failed-pointer-pad");
        let _drum_scratch = ScratchDir(drum_dir);
        let old_pad = pad_sample(&studio, track, 3);
        let mut frame = eframe::Frame::_new_kittest();
        let _ = full_frame_step(
            &ctx,
            &mut studio,
            &mut frame,
            Vec::new(),
            Vec::new(),
            Some(1.0),
        );
        let center = studio.drum_ui.pad_rects[3].center();
        let _ = full_frame_step(
            &ctx,
            &mut studio,
            &mut frame,
            vec![egui::Event::PointerMoved(center)],
            Vec::new(),
            Some(1.1),
        );
        let _ = full_frame_step(
            &ctx,
            &mut studio,
            &mut frame,
            Vec::new(),
            Vec::new(),
            Some(2.0),
        );
        let _ = full_frame_step(
            &ctx,
            &mut studio,
            &mut frame,
            Vec::new(),
            vec![wav],
            Some(3.0),
        );
        pump_full_frame_idle(&ctx, &mut studio, &mut frame);
        assert_eq!(
            pad_sample(&studio, track, 3),
            old_pad,
            "a path-only drop must not fall back to stale egui pointer state; status {}",
            studio.status
        );
    }

    #[test]
    fn sol9b_move_after_release_uses_safe_unbound_fallback() {
        move_after_release_unbound(false);
    }

    #[test]
    fn astra_native_drop_before_motion_event_stays_unbound() {
        move_after_release_unbound(true);
    }

    fn move_after_release_unbound(move_next_frame: bool) {
        let ctx = eg_test_context();
        let dir = std::env::temp_dir().join(format!(
            "rusty-460-files-9b-move-after-release-{move_next_frame}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let _scratch = ScratchDir(dir.clone());
        let wav = dir.join("move-after-release.wav");
        write_test_wav(&wav, 2_400, 48_000);
        let (mut studio, track, drum_dir) =
            geometry_drum_rack_studio(&format!("9b-move-after-release-{move_next_frame}"));
        let _drum_scratch = ScratchDir(drum_dir);
        let mut frame = eframe::Frame::_new_kittest();
        let _ = full_frame_step(
            &ctx,
            &mut studio,
            &mut frame,
            Vec::new(),
            Vec::new(),
            Some(1.0),
        );
        let visible: Vec<(usize, Pos2)> = (0..DRUM_PADS)
            .filter_map(|pad| {
                let rect = studio.drum_ui.pad_rects[pad];
                let center = rect.center();
                (rect.is_positive() && studio.detail_rect.contains(center)).then_some((pad, center))
            })
            .collect();
        assert!(
            visible.len() >= 2,
            "full-frame rack fixture must expose at least two pads: {visible:?}"
        );
        let (pad_a, pos_a) = visible[0];
        let (pad_b, pos_b) = visible[1];
        let old_a = pad_sample(&studio, track, pad_a);
        let old_b = pad_sample(&studio, track, pad_b);
        // Pointer is over pad A in the last rendered frame.
        let _ = full_frame_step(
            &ctx,
            &mut studio,
            &mut frame,
            vec![egui::Event::PointerMoved(pos_a)],
            Vec::new(),
            Some(1.1),
        );
        // Release over A, then move to B before the redraw that consumes the
        // desktop drop. XDND has no coordinates for the release itself.
        let before_tracks = studio.project.tracks.len();
        let _ = full_frame_step(
            &ctx,
            &mut studio,
            &mut frame,
            if move_next_frame {
                Vec::new()
            } else {
                vec![egui::Event::PointerMoved(pos_b)]
            },
            vec![wav.clone()],
            Some(2.0),
        );
        // The server has moved but winit won't deliver this
        // motion until after egui consumed the path-only drop.
        if move_next_frame {
            let _ = full_frame_step(
                &ctx,
                &mut studio,
                &mut frame,
                vec![egui::Event::PointerMoved(pos_b)],
                Vec::new(),
                Some(2.1),
            );
        }
        pump_full_frame_idle(&ctx, &mut studio, &mut frame);
        assert_eq!(
            pad_sample(&studio, track, pad_a),
            old_a,
            "move-after-release must not rewrite pad A; status {}",
            studio.status
        );
        assert_eq!(
            pad_sample(&studio, track, pad_b),
            old_b,
            "move-after-release must not write pad B from a post-release pointer sample; status {}",
            studio.status
        );
        assert!(
            studio.project.tracks.len() > before_tracks,
            "ambiguous native pointer must take the safe unbound import fallback; status {}",
            studio.status
        );
    }

    #[test]
    fn sol9b_queued_pad_coalescing_uses_newest_view_for_freeze() {
        let ctx = eg_test_context();
        let dir = std::env::temp_dir().join(format!(
            "rusty-460-files-9b-view-coalesce-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let _scratch = ScratchDir(dir.clone());
        for (tag, first_view, second_view, allowed) in [
            (
                "queued-arr-to-session",
                View::Arrangement,
                View::Session,
                true,
            ),
            (
                "queued-session-to-arr",
                View::Session,
                View::Arrangement,
                false,
            ),
        ] {
            let (mut studio, track, studio_dir) = drum_rack_studio(tag);
            let _studio_scratch = ScratchDir(studio_dir.clone());
            let a = dir.join(format!("{tag}-a.wav"));
            let dummy = dir.join(format!("{tag}-dummy.wav"));
            write_test_wav(&a, 2_400, 48_000);
            write_test_wav(&dummy, 2_400, 48_000);
            prepare_pad_drop_ui(&mut studio, track);
            let old_pad = pad_sample(&studio, track, 3);
            let (pad_worker, pad_entered_rx, pad_release_tx) = blocked_pad_worker();
            studio.library.pad_load.worker = Some(pad_worker);
            // Occupy the single worker so both A requests below queue and
            // coalesce through the not-started pending path.
            assert!(matches!(
                studio.request_pad_sample_swap(
                    track,
                    daw_core::drum_rack::DrumBank::A,
                    5,
                    SampleRef::File {
                        path: dummy.clone()
                    },
                    false,
                ),
                PadSwapOutcome::Pending
            ));
            pad_entered_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("dummy decoder entered");
            let a_ref = SampleRef::File { path: a.clone() };
            let seq = studio.library.pad_load.next_intent_seq();
            assert!(matches!(
                studio.request_pad_sample_swap_with_intent(
                    track,
                    daw_core::drum_rack::DrumBank::A,
                    3,
                    a_ref.clone(),
                    false,
                    false,
                    0,
                    None,
                    None,
                    seq,
                    Some(first_view),
                ),
                PadSwapOutcome::Pending
            ));
            let pending = studio
                .library
                .pad_load
                .pending
                .as_ref()
                .expect("first queued A pending");
            assert!(!pending.started.load(Ordering::Acquire));
            assert!(
                pending.view == first_view,
                "{tag}: first queued view stored"
            );
            let seq = studio.library.pad_load.next_intent_seq();
            assert!(matches!(
                studio.request_pad_sample_swap_with_intent(
                    track,
                    daw_core::drum_rack::DrumBank::A,
                    3,
                    a_ref.clone(),
                    false,
                    false,
                    0,
                    None,
                    None,
                    seq,
                    Some(second_view),
                ),
                PadSwapOutcome::Pending
            ));
            let pending = studio
                .library
                .pad_load
                .pending
                .as_ref()
                .expect("coalesced queued A pending");
            assert!(
                pending.view == second_view,
                "{tag}: queued coalescing must carry the newest gesture view"
            );
            studio.project.track_mut(track).unwrap().frozen = Some(daw_core::FrozenRender {
                path: dir.join(format!("{tag}-freeze.wav")),
                frames: 48_000,
            });
            studio.view = View::Session;
            pad_release_tx.send(()).unwrap();
            pad_entered_rx
                .recv_timeout(Duration::from_secs(2))
                .unwrap_or_else(|_| panic!("{tag}: queued A decoder did not enter"));
            pad_release_tx.send(()).unwrap();
            pump_pad_load(&mut studio, &ctx, |studio| {
                studio.library.pad_load.pending.is_none()
            });
            let expected = if allowed { Some(a_ref) } else { old_pad };
            assert_eq!(
                pad_sample(&studio, track, 3),
                expected,
                "{tag}: newest view must govern freeze eligibility; status {}",
                studio.status
            );
        }
    }

    #[test]
    fn sol9b_covered_overlay_keeps_midi_order_and_rejects_covered_wav() {
        covered_overlay_mixed_drop(false);
    }

    #[test]
    fn astra_native_covered_overlay_keeps_midi_order_and_rejects_covered_wav() {
        covered_overlay_mixed_drop(true);
    }

    fn covered_overlay_mixed_drop(native: bool) {
        let dir = std::env::temp_dir().join(format!(
            "rusty-460-files-9b-covered-midi-{native}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let _scratch = ScratchDir(dir.clone());
        let wav = dir.join("covered-mixed.wav");
        let midi = dir.join("covered-mixed.mid");
        write_test_wav(&wav, 2_400, 48_000);
        let (bytes, _) = Studio::with_sample_rate(48_000)
            .midi_export_bytes(true)
            .unwrap();
        fs::write(&midi, bytes).unwrap();
        let has_midi_clip = |studio: &Studio| {
            studio.project.tracks.iter().any(|track| {
                track.kind == TrackKind::Midi
                    && track
                        .clips
                        .iter()
                        .any(|clip| matches!(clip.kind, ClipKind::Midi(_)))
            })
        };
        let midi_track_count = |studio: &Studio| {
            studio
                .project
                .tracks
                .iter()
                .filter(|track| track.kind == TrackKind::Midi)
                .count()
        };
        for (tag, order) in [
            ("midi-only", vec![midi.clone()]),
            ("midi-wav", vec![midi.clone(), wav.clone()]),
            ("wav-midi", vec![wav.clone(), midi.clone()]),
        ] {
            let ctx = eg_test_context();
            let (mut studio, track, drum_dir) =
                geometry_drum_rack_studio(&format!("9b-{native}-{tag}"));
            let _drum_scratch = ScratchDir(drum_dir);
            let old_pad = pad_sample(&studio, track, 3);
            let before_midi_tracks = midi_track_count(&studio);
            let mut frame = eframe::Frame::_new_kittest();
            let _ = full_frame_step(
                &ctx,
                &mut studio,
                &mut frame,
                Vec::new(),
                Vec::new(),
                Some(1.0),
            );
            let center = studio.drum_ui.pad_rects[3].center();
            drag_history_window_over(&ctx, &mut studio, &mut frame, center);
            if native {
                let _ = full_frame_step(
                    &ctx,
                    &mut studio,
                    &mut frame,
                    vec![egui::Event::PointerMoved(center)],
                    order,
                    Some(4.0),
                );
            } else {
                full_frame_drop_at(&ctx, &mut studio, center, order, 4.0);
            }
            pump_full_frame_idle(&ctx, &mut studio, &mut frame);
            assert_eq!(
                pad_sample(&studio, track, 3),
                old_pad,
                "{tag}: covered pad stays unchanged; status {}",
                studio.status
            );
            assert!(
                midi_track_count(&studio) > before_midi_tracks,
                "{tag}: position-independent MIDI must still import through overlay; status {}",
                studio.status
            );
            assert!(
                has_midi_clip(&studio),
                "{tag}: MIDI clip must be present; status {}",
                studio.status
            );
            assert!(
                studio
                    .project
                    .tracks
                    .iter()
                    .all(|track| track.kind != TrackKind::Audio),
                "{tag}: covered WAV must not fall through to unbound audio import"
            );
        }
    }

    #[test]
    fn sol9b_history_overlay_blocks_library_folder_until_uncovered() {
        let ctx = eg_test_context();
        let dir = std::env::temp_dir().join(format!(
            "rusty-460-files-9b-library-overlay-{}",
            std::process::id()
        ));
        let config = std::env::temp_dir().join(format!(
            "rusty-460-files-9b-library-config-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_dir_all(&config);
        fs::create_dir_all(&dir).unwrap();
        fs::create_dir_all(&config).unwrap();
        let _scratch = ScratchDir(dir.clone());
        let _config_scratch = ScratchDir(config.clone());
        let folder = dir.join("folder");
        fs::create_dir_all(&folder).unwrap();
        let mut studio = Studio::with_sample_rate(48_000);
        studio.settings = AppSettings::load(Some(config));
        studio.library.panel = Rect::NOTHING;
        let mut frame = eframe::Frame::_new_kittest();
        let _ = full_frame_step(
            &ctx,
            &mut studio,
            &mut frame,
            Vec::new(),
            Vec::new(),
            Some(1.0),
        );
        let library_pos = studio.library.panel.center();
        assert!(
            studio.library.panel.is_positive() && studio.library.panel.contains(library_pos),
            "full-frame Library panel fixture: {:?}",
            studio.library.panel
        );
        drag_history_window_over(&ctx, &mut studio, &mut frame, library_pos);
        assert!(
            history_window_rect(&ctx).is_some_and(|rect| rect.contains(library_pos)),
            "History window covers the Library hit point"
        );
        full_frame_drop_at(&ctx, &mut studio, library_pos, vec![folder.clone()], 4.0);
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let _ = full_frame_step(&ctx, &mut studio, &mut frame, Vec::new(), Vec::new(), None);
            studio.pump_library_index();
            if os_drop_idle(&studio) && studio.library.pending_saves == 0 {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "covered Library drop did not settle: {}",
                studio.status
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(
            studio.settings.library_places.is_empty(),
            "History overlay must prevent adding a hidden Library place; status {}",
            studio.status
        );

        studio.history_panel_open = false;
        let _ = full_frame_step(
            &ctx,
            &mut studio,
            &mut frame,
            Vec::new(),
            Vec::new(),
            Some(5.0),
        );
        let _ = full_frame_step(
            &ctx,
            &mut studio,
            &mut frame,
            Vec::new(),
            Vec::new(),
            Some(5.1),
        );
        full_frame_drop_at(&ctx, &mut studio, library_pos, vec![folder.clone()], 6.0);
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let _ = full_frame_step(&ctx, &mut studio, &mut frame, Vec::new(), Vec::new(), None);
            studio.pump_library_index();
            if os_drop_idle(&studio)
                && studio.library.pending_saves == 0
                && studio.settings.library_places.contains(&folder)
            {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "uncovered Library folder drop did not add place; status {}",
                studio.status
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(studio.settings.library_places, vec![folder]);
    }

    fn drop_file_at(
        ctx: &egui::Context,
        studio: &mut Studio,
        frame: &mut eframe::Frame,
        file: &Path,
        at: Pos2,
    ) {
        drop_files_at(ctx, studio, frame, &[file], at);
    }

    fn drop_files_at(
        ctx: &egui::Context,
        studio: &mut Studio,
        frame: &mut eframe::Frame,
        files: &[&Path],
        at: Pos2,
    ) {
        let raw = |dropped: bool| {
            let mut raw = full_frame_raw(Vec::new());
            for file in files {
                if dropped {
                    raw.dropped_files.push(egui::DroppedFile {
                        path: Some(file.to_path_buf()),
                        ..Default::default()
                    });
                } else {
                    raw.hovered_files.push(egui::HoveredFile {
                        path: Some(file.to_path_buf()),
                        ..Default::default()
                    });
                }
            }
            raw
        };
        for dropped in [false, false, true] {
            studio.midi_last_scan = Some(Instant::now());
            let _ = ctx.run(raw(dropped), |ctx| {
                studio.update_with_drop_release(ctx, Some(at))
            });
        }
        pump_full_frame_idle(ctx, studio, frame);
        // Without input, a frame only records the edit at the next idle check.
        observe_swap(studio);
    }

    fn zone_center(ctx: &egui::Context, track: Option<u64>, scene: Option<u64>) -> Pos2 {
        ctx.data_mut(|data| {
            data.get_temp_mut_or_default::<FileDropZones>(egui::Id::NULL)
                .zones
                .iter()
                .find(|zone| zone.track == track && zone.scene == scene)
                .map(|zone| zone.rect.center())
        })
        .expect("the zone is painted")
    }

    #[test]
    fn a_desktop_file_lands_on_the_track_under_the_pointer() {
        let dir = std::env::temp_dir().join(format!("rusty-460-row-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let _scratch = ScratchDir(dir.clone());
        let wav = dir.join("take.wav");
        write_test_wav(&wav, 2_400, 48_000);
        let ctx = eg_test_context();
        let mut frame = eframe::Frame::_new_kittest();
        let (mut studio, pointed) = audio_drop_studio(View::Arrangement, true);
        let pointed = pointed.unwrap();
        studio.add_midi_track();
        let midi = studio.selected_track.unwrap();
        studio.add_audio_track();
        let selected = studio.selected_track.unwrap();
        studio.detail_height = 160.0;
        studio.history = ProjectHistory::new(&studio.project);
        for _ in 0..3 {
            let _ = full_frame_step(&ctx, &mut studio, &mut frame, Vec::new(), Vec::new(), None);
        }

        let at = zone_center(&ctx, Some(pointed), None);
        drop_file_at(&ctx, &mut studio, &mut frame, &wav, at);
        assert_eq!(track_clip_sources(&studio, pointed), vec![wav.clone()]);
        assert!(track_clip_sources(&studio, selected).is_empty());
        assert_eq!(studio.history.undo_len(), 1, "one drop is one undo step");

        // Audio does not fit a MIDI track or empty space: a new track.
        for (track, count) in [(Some(midi), 4), (None, 5)] {
            studio.selected_track = Some(selected);
            let _ = full_frame_step(&ctx, &mut studio, &mut frame, Vec::new(), Vec::new(), None);
            let at = zone_center(&ctx, track, None);
            drop_file_at(&ctx, &mut studio, &mut frame, &wav, at);
            assert_eq!(studio.project.tracks.len(), count);
            assert!(track_clip_sources(&studio, selected).is_empty());
        }
    }

    #[test]
    fn a_desktop_file_lands_in_the_session_slot_under_the_pointer() {
        let dir = std::env::temp_dir().join(format!("rusty-460-slot-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let _scratch = ScratchDir(dir.clone());
        let wav = dir.join("take.wav");
        write_test_wav(&wav, 2_400, 48_000);
        let ctx = eg_test_context();
        let mut frame = eframe::Frame::_new_kittest();
        let (mut studio, track) = audio_drop_studio(View::Session, true);
        let track = track.unwrap();
        for _ in 0..3 {
            let _ = full_frame_step(&ctx, &mut studio, &mut frame, Vec::new(), Vec::new(), None);
        }
        let scenes = studio.project.session.as_ref().unwrap().scenes.clone();
        let at = zone_center(&ctx, Some(track), Some(scenes[1]));
        drop_file_at(&ctx, &mut studio, &mut frame, &wav, at);
        let slots = |studio: &Studio| {
            studio.project.tracks[0]
                .session_slots
                .keys()
                .copied()
                .collect::<Vec<_>>()
        };
        assert_eq!(slots(&studio), vec![scenes[1]]);
        drop_file_at(&ctx, &mut studio, &mut frame, &wav, at);
        assert_eq!(slots(&studio), vec![scenes[1]], "a taken slot stays as it is");
        assert_eq!(studio.status, "drop audio on an empty session slot");

        let library = studio.library.panel.center();
        drop_file_at(&ctx, &mut studio, &mut frame, &wav, library);
        assert_eq!(slots(&studio), vec![scenes[1]], "the library takes folders");
        assert!(studio.status.starts_with("drop audio on a track"));

        let midi = dir.join("part.mid");
        let source = Studio::with_sample_rate(48_000);
        fs::write(&midi, source.midi_export_bytes(true).unwrap().0).unwrap();
        let audio_tracks = |studio: &Studio| {
            let tracks = studio.project.tracks.iter();
            tracks.filter(|track| track.kind == TrackKind::Audio).count()
        };
        let before = audio_tracks(&studio);
        drop_files_at(&ctx, &mut studio, &mut frame, &[&midi, &wav], library);
        assert_eq!(audio_tracks(&studio), before, "refused beside MIDI too");
    }

    #[test]
    fn several_desktop_files_fill_the_session_slots_from_the_pointer_down() {
        let dir = std::env::temp_dir().join(format!("rusty-460-slots-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let _scratch = ScratchDir(dir.clone());
        let files = [dir.join("one.wav"), dir.join("two.wav")];
        for file in &files {
            write_test_wav(file, 2_400, 48_000);
        }
        let ctx = eg_test_context();
        let mut frame = eframe::Frame::_new_kittest();
        let (mut studio, track) = audio_drop_studio(View::Session, true);
        let scenes = &mut studio.project.session.as_mut().unwrap().scenes;
        while scenes.len() < 3 {
            scenes.push(scenes.iter().max().unwrap() + 1);
        }
        let scenes = scenes.clone();
        for _ in 0..3 {
            let _ = full_frame_step(&ctx, &mut studio, &mut frame, Vec::new(), Vec::new(), None);
        }
        let at = zone_center(&ctx, track, Some(scenes[1]));
        drop_files_at(&ctx, &mut studio, &mut frame, &[&files[0], &files[1]], at);
        let slots = &studio.project.tracks[0].session_slots;
        assert_eq!(slots.len(), 2, "{}", studio.status);
        let holds = |row: usize, name: &str| format!("{:?}", slots[&scenes[row]].kind).contains(name);
        assert!(holds(1, "one"), "in order");
        assert!(holds(2, "two"));
    }

    #[test]
    fn effect_swap_keeps_the_slot_and_is_one_undo_step() {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project = Project::new("effect swap", Tempo::from_bpm(120.0).unwrap());
        studio.project.tracks.clear();
        let mut track = Track::new(1, "A", TrackKind::Audio);
        for kind in [
            BuiltinEffectKind::Eq3,
            BuiltinEffectKind::Delay,
            BuiltinEffectKind::Limiter,
        ] {
            track.effects.push(BuiltinEffect::new(kind));
        }
        track.effects[1].enabled = false;
        track.device_chain = Some(track.resolved_device_chain());
        studio.project.tracks.push(track);
        studio
            .project
            .master
            .effects
            .push(BuiltinEffect::new(BuiltinEffectKind::Eq3));
        studio.selected_track = Some(1);
        studio.history = ProjectHistory::new(&studio.project);
        let before = studio.project.clone();
        let old = before.tracks[0].effects[1].uid;
        studio.toggle_effect_swap(1, old);

        for kind in [BuiltinEffectKind::Chorus, BuiltinEffectKind::Phaser] {
            assert!(studio.apply_hot_swap_item(&LibraryItem::Effect(kind)));
            observe_swap(&mut studio);
            let track = &studio.project.tracks[0];
            assert_eq!(track.effects[1].kind, kind);
            assert!(!track.effects[1].enabled, "bypass is kept");
            assert_eq!(
                track.resolved_device_chain().effects[1],
                TrackEffectRef::Builtin(track.effects[1].uid)
            );
            assert_eq!(studio.history.undo_len(), 1);
            studio.history_step(false);
            assert_eq!(studio.project, before);
            assert_eq!(studio.armed_effect(1), Some(old), "still armed after undo");
        }
        for kind in [BuiltinEffectKind::Chorus, BuiltinEffectKind::Phaser] {
            assert!(studio.apply_hot_swap_item(&LibraryItem::Effect(kind)));
            observe_swap(&mut studio);
        }
        assert_eq!(studio.history.undo_len(), 2);
        studio.history_step(false);
        studio.history_step(false);
        assert_eq!(studio.armed_effect(1), Some(old), "armed after every undo");
        assert!(!studio.apply_hot_swap_item(&LibraryItem::Sample("x.wav".into())));

        let master = studio.project.master.effects[0].uid;
        studio.toggle_effect_swap(MASTER_CHANNEL_KEY, master);
        assert_eq!(studio.armed_effect(1), None);
        assert!(studio.apply_hot_swap_item(&LibraryItem::Effect(BuiltinEffectKind::Limiter)));
        assert_eq!(
            studio.project.master.effects[0].kind,
            BuiltinEffectKind::Limiter
        );

        studio.project.master.effects.clear();
        assert!(studio.apply_hot_swap_item(&LibraryItem::Effect(BuiltinEffectKind::Eq3)));
        assert!(studio.library.hot_swap.is_none(), "a deleted target disarms");
        assert!(studio.project.master.effects.is_empty());
    }

    fn finish_sampler_swap(studio: &mut Studio) {
        let ctx = eg_test_context();
        let deadline = Instant::now() + Duration::from_secs(5);
        while studio.sampler_ui.swap.is_some() {
            assert!(Instant::now() < deadline, "the decode never finished");
            std::thread::sleep(Duration::from_millis(2));
            studio.poll_sampler_swap(&ctx);
        }
        observe_swap(studio);
    }

    #[test]
    fn an_armed_sampler_keeps_its_sound_until_the_clicked_sample_is_ready() {
        let dir = std::env::temp_dir().join(format!("rusty-460-sampler-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let _scratch = ScratchDir(dir.clone());
        let [old, kick, bad] = ["old.wav", "kick.wav", "bad.wav"].map(|name| dir.join(name));
        write_test_wav(&old, 2_400, 48_000);
        write_test_wav(&kick, 2_400, 48_000);
        fs::write(&bad, b"not audio").unwrap();
        let (mut studio, track) = sampler_drop_studio();
        studio.native_samples.set_rate(48_000);
        studio.set_sampler_file(track, old.clone());
        let old = SampleRef::File { path: old };
        assert!(studio.native_samples.frames(&old, true).is_some());
        studio.history = ProjectHistory::new(&studio.project);
        let before = studio.project.clone();
        studio.playing = true;
        studio.soundfont_rebuild_pending = false;
        studio.toggle_instrument_swap(track);
        assert_eq!(
            studio.library.hot_swap,
            Some(HotSwapTarget::Instrument { track })
        );

        for file in [bad, dir.join("missing.wav")] {
            assert!(studio.apply_hot_swap_item(&LibraryItem::Sample(file)));
            finish_sampler_swap(&mut studio);
            assert_eq!(studio.project, before);
            assert!(!studio.soundfont_rebuild_pending, "the graph is untouched");
            assert!(studio.status.starts_with("sampler unchanged"));
        }

        assert!(studio.apply_hot_swap_item(&LibraryItem::Sample(kick.clone())));
        assert_eq!(studio.project, before, "nothing changes while it decodes");
        assert!(!studio.soundfont_rebuild_pending);
        finish_sampler_swap(&mut studio);
        let kick_ref = SampleRef::File { path: kick.clone() };
        assert_eq!(sampler_sample(&studio, track), Some(kick_ref.clone()));
        assert!(
            studio.native_samples.ready(&kick_ref).is_some(),
            "the rebuild finds the decoded sample at once"
        );
        assert!(studio.soundfont_rebuild_pending);
        assert_eq!(studio.history.undo_len(), 1);
        studio.history_step(false);
        assert_eq!(studio.project, before);
        assert!(
            studio.native_samples.ready(&old).is_some(),
            "undo plays the old sample at once"
        );

        // A swap that lands during a knob drag stays a step of its own.
        let selection = studio.editor_selection();
        let undo_before = studio.history.undo_len();
        assert!(studio.apply_hot_swap_item(&LibraryItem::Sample(kick.clone())));
        studio.edit_sampler(track, false, |state| state.start = 0.1);
        studio
            .history
            .observe(&mut studio.project, selection.clone(), true);
        finish_sampler_swap(&mut studio);
        studio.edit_sampler(track, false, |state| state.start = 0.2);
        studio.history.observe(&mut studio.project, selection, false);
        assert_eq!(studio.history.undo_len(), undo_before + 3);
        for _ in 0..3 {
            studio.history_step(false);
        }
        assert_eq!(studio.project, before);

        // An edit made while the sample decodes wins.
        assert!(studio.apply_hot_swap_item(&LibraryItem::Sample(kick)));
        studio.edit_sampler(track, true, |state| state.sample = None);
        finish_sampler_swap(&mut studio);
        assert_eq!(sampler_sample(&studio, track), None);
    }

    /// Centres of every painted "swap" legend right of `left`.
    fn swap_keys(output: &egui::FullOutput, left: f32) -> Vec<Pos2> {
        output
            .shapes
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                egui::Shape::Text(text) if text.galley.text() == "swap" => {
                    Some(text.visual_bounding_rect().center())
                }
                _ => None,
            })
            .filter(|at| at.x > left)
            .collect()
    }

    #[test]
    fn swap_keys_on_the_cards_arm_the_selected_pad_and_an_effect() {
        let ctx = eg_test_context();
        let (mut studio, track, dir) = drum_rack_studio("card-swap");
        let _scratch = ScratchDir(dir);
        let effect = BuiltinEffect::new(BuiltinEffectKind::Eq3);
        let uid = effect.uid;
        studio.project.track_mut(track).unwrap().effects.push(effect);
        studio.view = View::Arrangement;
        studio.detail = Detail::Channel;
        let mut frame = eframe::Frame::_new_kittest();
        for _ in 0..3 {
            let _ = full_frame_step(&ctx, &mut studio, &mut frame, Vec::new(), Vec::new(), None);
        }
        let mut click = |studio: &mut Studio| {
            let output = full_frame_step(&ctx, studio, &mut frame, Vec::new(), Vec::new(), None);
            let library = studio.library.panel.right();
            let mut keys = swap_keys(&output, library);
            keys.sort_by(|a, b| a.x.total_cmp(&b.x));
            let at = keys[0];
            for pressed in [true, false] {
                let button = egui::Event::PointerButton {
                    pos: at,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                };
                let events = vec![egui::Event::PointerMoved(at), button];
                let _ = full_frame_step(&ctx, studio, &mut frame, events, Vec::new(), None);
            }
        };
        click(&mut studio);
        let pad = HotSwapTarget::Pad {
            track,
            bank: daw_core::drum_rack::DrumBank::A,
            pad: 3,
        };
        assert_eq!(studio.library.hot_swap, Some(pad));
        click(&mut studio);
        assert_eq!(studio.library.hot_swap, None, "a second press disarms");
        studio.toggle_effect_swap(track, uid);
        assert_eq!(studio.armed_effect(track), Some(uid));
        click(&mut studio);
        assert_eq!(studio.library.hot_swap, Some(pad), "the key moves the target");
    }
}
