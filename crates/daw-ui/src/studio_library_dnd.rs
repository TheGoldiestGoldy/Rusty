// SPDX-License-Identifier: GPL-3.0-or-later
// Drag and drop from the Library onto tracks, the FX chain tab and mixer
// strips. A single click only selects a Library row (samples also audition);
// insertion/import happens when the row is dropped on a valid target.

use super::*;

use std::sync::{
    Condvar as PadCondvar, Mutex as PadMutex,
    atomic::{AtomicBool as PadAtomicBool, AtomicU64 as PadAtomicU64},
};

/// One pending pad-sample load resolved and committed only after decode.
pub(super) struct PadLoadJob {
    pub(super) sample: SampleRef,
    pub(super) rate: u32,
    pub(super) cancel: Arc<PadAtomicBool>,
    pub(super) started: Arc<PadAtomicBool>,
    pub(super) result: std::sync::mpsc::Sender<Result<NativeSample, String>>,
}

#[derive(Default)]
pub(super) struct PadLoadQueueState {
    pub(super) pending: Option<PadLoadJob>,
    pub(super) current: Option<Arc<PadAtomicBool>>,
    pub(super) shutdown: bool,
}

/// At most one running pad decode and one latest pending request. Replacing a
/// request cancels both so rapid clicks never accumulate decoders or stale
/// completed buffers.
pub(super) struct PadLoadQueue {
    pub(super) state: PadMutex<PadLoadQueueState>,
    pub(super) ready: PadCondvar,
}

impl PadLoadQueue {
    pub(super) fn new() -> Arc<Self> {
        Arc::new(Self {
            state: PadMutex::new(PadLoadQueueState::default()),
            ready: PadCondvar::new(),
        })
    }

    pub(super) fn submit(&self, job: PadLoadJob) {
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

    pub(super) fn shutdown(&self) {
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

    pub(super) fn next_job(&self) -> Option<PadLoadJob> {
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

    pub(super) fn finish_current(&self, cancel: &Arc<PadAtomicBool>) {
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
pub(super) struct PadLoadWorkerStats {
    pub(super) started: PadAtomicU64,
    pub(super) finished: PadAtomicU64,
    pub(super) cancelled: PadAtomicU64,
    pub(super) active: PadAtomicU64,
    pub(super) max_active: PadAtomicU64,
    pub(super) exited: PadAtomicU64,
}

pub(super) struct PadLoadWorker {
    pub(super) queue: Arc<PadLoadQueue>,
    pub(super) handle: Option<std::thread::JoinHandle<()>>,
}

impl PadLoadWorker {
    pub(super) fn spawn() -> std::io::Result<Self> {
        Self::spawn_with(execute_pad_load_job).map(|(worker, _stats)| worker)
    }

    pub(super) fn spawn_with(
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
pub(super) struct PadSwapPadSnapshot {
    pub(super) sample: Option<SampleRef>,
    pub(super) layers: Option<Box<daw_core::drum_rack::DrumLayers>>,
    pub(super) region: Option<daw_core::drum_rack::PadRegion>,
    pub(super) fade_in_ms: u32,
    pub(super) fade_out_ms: u32,
    pub(super) reversed: bool,
}

impl PadSwapPadSnapshot {
    pub(super) fn capture(pad: Option<&DrumPad>) -> Self {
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
pub(super) struct PadSwapTargetState {
    pub(super) track: u64,
    pub(super) bank: daw_core::drum_rack::DrumBank,
    pub(super) pad: usize,
    pub(super) instrument_uid: u64,
    expected_pad: PadSwapPadSnapshot,
}

pub(super) struct PadLoadPending {
    pub(super) target: PadSwapTargetState,
    pub(super) sample: SampleRef,
    select_pad: bool,
    pub(super) selection_nav: u64,
    pub(super) generation: u64,
    pub(super) rate: u32,
    intent_seq: u64,
    accepted_epoch: u64,
    /// View in which this gesture was admitted; Arrangement freezes block
    /// delivery and commit while Session keeps frozen Arrangement tracks usable.
    pub(super) view: View,
    from_drop: bool,
    latest_from_drop: bool,
    library_hot_swap: bool,
    pub(super) started: Arc<PadAtomicBool>,
    pin_token: Option<PadPinToken>,
    // Keep the result with its original intent and lineage pin until the
    // gesture ends. A newer request cancels both through the normal path.
    pub(super) decoded: Option<NativeSample>,
    pub(super) receiver: std::sync::mpsc::Receiver<Result<NativeSample, String>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) struct PadLineageKey {
    pub(super) generation: u64,
    pub(super) track: u64,
    pub(super) bank: u8,
    pub(super) pad: usize,
    pub(super) instrument_uid: u64,
}

#[derive(Clone)]
pub(super) struct ActiveOsPadGesture {
    drop_seq: u64,
    pub(super) key: PadLineageKey,
    pub(super) target: PadSwapTargetState,
    baseline_epoch: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct PadSelectionSnapshot {
    pub(super) selected_track: Option<u64>,
    drum_track: Option<u64>,
    pub(super) bank: u8,
    pub(super) selected_pad: usize,
}

impl PadLineageKey {
    pub(super) fn from_state(generation: u64, state: &PadSwapTargetState) -> Self {
        Self {
            generation,
            track: state.track,
            bank: state.bank as u8,
            pad: state.pad,
            instrument_uid: state.instrument_uid,
        }
    }

    pub(super) fn bank(self) -> daw_core::drum_rack::DrumBank {
        daw_core::drum_rack::DrumBank::ALL[(self.bank as usize).min(3)]
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum AudioLineageKind {
    Session,
    Arrangement,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) struct AudioLineageKey {
    pub(super) generation: u64,
    pub(super) track: u64,
    pub(super) kind: AudioLineageKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) struct SamplerLineageKey {
    pub(super) generation: u64,
    pub(super) track: u64,
    pub(super) instrument_uid: u64,
}

#[derive(Clone)]
pub(super) struct ManagedLineage<S> {
    intent_seq: u64,
    epoch: u64,
    pub(super) state: S,
}

#[derive(Clone)]
pub(super) struct LineageEntry<S> {
    epoch: u64,
    incarnation: u64,
    pub(super) state: S,
    managed_commit: Option<ManagedLineage<S>>,
    pins: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct PadPinToken {
    pub(super) key: PadLineageKey,
    incarnation: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct AudioPinToken {
    pub(super) key: AudioLineageKey,
    incarnation: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct SamplerPinToken {
    pub(super) key: SamplerLineageKey,
    incarnation: u64,
}

const MAX_LINEAGE_TARGETS: usize = 32;

#[derive(Clone, Copy, Default)]
pub(super) struct PadIntentRecord {
    pub(super) requested: u64,
    pub(super) applied: u64,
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
pub(super) struct OsDropLineage {
    pub(super) generation: Option<u64>,
    pub(super) clock: u64,
    incarnation_clock: u64,
    pub(super) pads: HashMap<PadLineageKey, LineageEntry<PadSwapTargetState>>,
    pad_intents: HashMap<PadLineageKey, PadIntentRecord>,
    global_pad_intent: PadIntentRecord,
    pub(super) audio: HashMap<AudioLineageKey, LineageEntry<AudioDestinationSnapshot>>,
    samplers: HashMap<SamplerLineageKey, LineageEntry<SamplerState>>,
    pub(super) midi: HashMap<u64, LineageEntry<MidiTempoMeterState>>,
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
pub(super) struct ContextPinTokens {
    pub(super) pad: Option<PadPinToken>,
    pub(super) audio: Option<AudioPinToken>,
    pub(super) sampler: Option<SamplerPinToken>,
}

/// Recorded before Arrangement lays out this pass. The lane under the
/// pointer may not exist until the import has been painted.
pub(super) struct DropHoverPaint {
    pub(super) pass: u64,
    pub(super) generation: u64,
    pub(super) pos: Pos2,
    stationary: bool,
}

#[derive(Default)]
pub(super) struct PadLoadManager {
    pub(super) worker: Option<PadLoadWorker>,
    pub(super) pending: Option<PadLoadPending>,
    drop_classify: DropClassifyManager,
    intent_clock: u64,
    lineage: OsDropLineage,
    active_pad_gestures: Vec<ActiveOsPadGesture>,
    context_pins: HashMap<u64, ContextPinTokens>,
    pub(super) selection_nav: u64,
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

    pub(super) fn cancel_pending(&mut self) {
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

    pub(super) fn submit(
        &mut self,
        job: PadLoadJob,
        mut pending: PadLoadPending,
    ) -> Result<(), String> {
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
pub(super) struct SamplerDropTarget {
    pub(super) track: u64,
    pub(super) zones: bool,
    pub(super) instrument_uid: u64,
    expected_state: SamplerState,
    baseline_epoch: u64,
    pub(super) view: View,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum PadDropIntent {
    Ready {
        target: PadSwapTargetState,
        baseline_epoch: u64,
    },
    Unavailable(&'static str),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum AudioDestinationSnapshot {
    Session {
        scenes: Vec<u64>,
        slots: Vec<(u64, u64, i64, i64)>,
    },
    Arrangement {
        clips: Vec<(u64, i64, i64)>,
    },
}

impl AudioDestinationSnapshot {
    pub(super) fn kind(&self) -> AudioLineageKind {
        match self {
            Self::Session { .. } => AudioLineageKind::Session,
            Self::Arrangement { .. } => AudioLineageKind::Arrangement,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum AudioDropIntent {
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
pub(super) struct MidiTempoMeterState {
    pub(super) tempo_map: daw_core::TempoMap,
    pub(super) time_signature: TimeSignature,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct MidiTempoMeterSnapshot {
    pub(super) state: MidiTempoMeterState,
    baseline_epoch: u64,
}

/// Keep one snapshot on the UI side, never one per queued worker job.
/// A group can change while its primary clip or note stays the same.
pub(super) struct DropEditorFocus {
    pub(super) view: View,
    pub(super) detail: Detail,
    pub(super) edit_focus: EditFocus,
    pub(super) master: Option<Option<u64>>,
    pub(super) tracks: Vec<u64>,
    pub(super) piano_insertion: Option<i64>,
    pub(super) selection: EditorSelection,
}

impl DropEditorFocus {
    pub(super) fn matches(&self, studio: &Studio) -> bool {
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
pub(super) struct OsDropContext {
    /// Project generation captured when the drop arrived. Project-affecting
    /// routes reject results after installation replaced the project.
    pub(super) generation: u64,
    /// User-gesture order captured before asynchronous classification, used
    /// to prevent an older pad drop from superseding a newer pad request.
    drop_seq: u64,
    /// Selection-navigation generation when this drop gesture was admitted;
    /// a later explicit navigation overrides its delayed selection intent.
    pub(super) selection_nav: u64,
    pub(super) view: View,
    editor_nav: u64,
    pub(super) over_library: bool,
    /// The release may be covered by a higher layer. Reject non-MIDI paths only.
    pointer_covered_target: bool,
    pub(super) pad: Option<PadDropIntent>,
    pub(super) sampler: Option<SamplerDropTarget>,
    pub(super) audio: AudioDropIntent,
    midi_tempo_meter: Option<MidiTempoMeterSnapshot>,
}

pub(super) struct OsDropClassified {
    pub(super) context: OsDropContext,
    /// Path plus whether the metadata classifier saw a directory. Errors and
    /// missing paths classify as non-directories, matching `Path::is_dir`.
    pub(super) entries: Vec<(PathBuf, bool)>,
    /// True when this project-only batch stopped early because the project
    /// generation changed between path classifications.
    aborted_stale: bool,
}

pub(super) struct DropClassifyJob {
    pub(super) context: OsDropContext,
    pub(super) paths: Vec<PathBuf>,
}

#[derive(Default)]
pub(super) struct DropClassifyQueueState {
    pub(super) jobs: std::collections::VecDeque<DropClassifyJob>,
    active_context: Option<OsDropContext>,
    pub(super) shutdown: bool,
}

/// One persistent bounded classifier for OS drop paths. Metadata runs on this
/// worker so a stalled mount cannot block the UI thread or the pad decoder.
pub(super) struct DropClassifyQueue {
    pub(super) state: PadMutex<DropClassifyQueueState>,
    pub(super) ready: PadCondvar,
    pub(super) generation: PadAtomicU64,
}

impl DropClassifyQueue {
    pub(super) fn new() -> Arc<Self> {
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

    pub(super) fn push(&self, job: DropClassifyJob) {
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

    pub(super) fn next_job(&self) -> Option<DropClassifyJob> {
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

    pub(super) fn shutdown(&self) {
        let mut state = self.state.lock().unwrap();
        state.shutdown = true;
        state.jobs.clear();
        state.active_context = None;
        self.ready.notify_all();
    }
}

pub(super) struct DropClassifyWorker {
    pub(super) queue: Arc<DropClassifyQueue>,
    pub(super) handle: Option<std::thread::JoinHandle<()>>,
}

impl DropClassifyWorker {
    pub(super) fn spawn(
        results: std::sync::mpsc::Sender<OsDropClassified>,
    ) -> std::io::Result<Self> {
        Self::spawn_with(results, |path| {
            std::fs::metadata(path)
                .map(|metadata| metadata.is_dir())
                .unwrap_or(false)
        })
    }

    pub(super) fn spawn_with(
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
pub(super) struct DropClassifyManager {
    pub(super) worker: Option<DropClassifyWorker>,
    pub(super) receiver: Option<std::sync::mpsc::Receiver<OsDropClassified>>,
    pub(super) outstanding: usize,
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

    pub(super) fn submit(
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
pub(super) enum PadSwapOutcome {
    Rejected,
    Applied,
    AppliedUnchanged,
    Pending,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PadMutation {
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
pub(super) enum LibraryItem {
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
    pub(super) fn label(&self) -> String {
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
pub(super) fn library_item_accepts(item: &LibraryItem, kind: Option<TrackKind>) -> bool {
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
pub(super) fn library_drop_on(
    ui: &egui::Ui,
    rect: Rect,
    kind: Option<TrackKind>,
) -> Option<LibraryItem> {
    library_drop_on_target(ui, rect, kind, true)
}

pub(super) fn library_drop_on_target(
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
pub(super) fn library_drop_hit(ui: &egui::Ui, rect: Rect) -> Option<bool> {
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
pub(super) fn library_effect_drop_on(
    ui: &egui::Ui,
    rect: Rect,
) -> Option<Result<LibraryItem, &'static str>> {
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
/// empty space (`track: None`), which makes a new track. The master strip
/// names the selected track.
#[derive(Clone, Copy)]
pub(super) struct FileDropZone {
    pub(super) rect: Rect,
    pub(super) layer: egui::LayerId,
    pub(super) track: Option<u64>,
    pub(super) scene: Option<u64>,
}

/// The zones one pass painted. A desktop drop arrives before the next pass
/// paints, so it is matched against the previous one.
#[derive(Clone, Default)]
pub(super) struct FileDropZones {
    pub(super) pass: u64,
    pub(super) zones: Vec<FileDropZone>,
}

pub(super) fn note_file_drop_zone(
    ui: &egui::Ui,
    rect: Rect,
    track: Option<u64>,
    scene: Option<u64>,
) {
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
pub(super) fn paint_library_drag_ghost(ctx: &egui::Context) {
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
    pub(super) fn apply_library_drop(&mut self, target: Option<u64>, item: LibraryItem) {
        self.apply_library_drop_at(target, item, DeviceInsertPosition::Auto);
    }

    /// The browser toolbar swap key: arm in-place replacement for the
    /// selected DRUM RACK pad or MIDI track's instrument, or turn it off.
    pub(super) fn toggle_hot_swap_target(&mut self) {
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
    pub(super) fn instrument_swap_target(&self, track: u64) -> HotSwapTarget {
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
    pub(super) fn toggle_instrument_swap(&mut self, track: u64) {
        if self.library.hot_swap != Some(self.instrument_swap_target(track)) {
            self.library.hot_swap = None;
        }
        self.selected_track = Some(track);
        self.toggle_hot_swap_target();
        self.library.focus_requested = self.library.hot_swap.is_some();
    }

    /// The swap key on a built-in effect card, on a track or the master.
    pub(super) fn toggle_effect_swap(&mut self, owner: u64, uid: u64) {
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
    pub(super) fn armed_effect(&self, on: u64) -> Option<u64> {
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
    pub(super) fn apply_hot_swap_item(&mut self, item: &LibraryItem) -> bool {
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
    pub(super) fn arrangement_frozen_track(&self, track_id: u64) -> bool {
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
        if let Some(handle) = self
            .instrument_handles
            .drum_rack(&(target.track, updated.0))
        {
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
    pub(super) fn drain_decoded_pad(&mut self) {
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
    pub(super) fn poll_pad_swap(&mut self, ctx: &egui::Context) {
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
    pub(super) fn activate_library_item(&mut self, item: LibraryItem) {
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
    pub(super) fn paint_file_drag(&mut self, ctx: &egui::Context, at: Option<Pos2>) {
        // winit can report the same path more than once during one drag.
        let hovered = ctx.input(|input| {
            let mut paths: Vec<PathBuf> = Vec::new();
            for path in input
                .raw
                .hovered_files
                .iter()
                .filter_map(|file| file.path.as_ref())
            {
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
            self.os_drag_sampler_rect(ctx, at).or_else(|| {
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
    pub(super) fn sync_os_drop_lineage(&mut self) {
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
    pub(super) fn note_pad_selection_navigation(&mut self) {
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
    pub(super) fn publish_os_drop_generation(&mut self) {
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
            self.audio_editor
                .set_import_tempo_notice(Some(path.to_path_buf()));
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
    pub(super) fn handle_os_drop_at(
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

    pub(super) fn poll_os_drop_route(&mut self, ctx: &egui::Context) {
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
    pub(super) fn select_hovered_arrangement_track(&mut self, ctx: &egui::Context, track: u64) {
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

    pub(super) fn apply_library_drop_at(
        &mut self,
        target: Option<u64>,
        item: LibraryItem,
        position: DeviceInsertPosition,
    ) {
        if matches!(
            &item,
            LibraryItem::Effect(_) | LibraryItem::MasteringRecipe(_)
        ) && let Some(reason) = self.insert_lock_reason()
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
#[path = "studio_library_dnd_tests.rs"]
mod library_dnd_tests;
