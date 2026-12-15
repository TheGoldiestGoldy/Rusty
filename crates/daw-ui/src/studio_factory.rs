// SPDX-License-Identifier: GPL-3.0-or-later
// FACTORY: third-party content packs in the Library, the MULTI-SAMPLER
// device, sample audition and the Credits & Licences window.
//
// Packs live outside the project (daw_core::content). The index is read on a
// worker thread at start-up; searching and filtering run over the in-memory
// index and only recompute when the query or a filter changes. Rows are
// virtualised, so tens of thousands of sounds stay responsive. Audition uses
// its own small output stream, so it works whether or not the project plays.

use daw_core::content::{AssetRecord, ContentLibrary, InstalledPack, content_root};
use daw_core::preview::{PreviewItem, PreviewManifest, instrument_id, kit_id, native_preset_id};
use daw_core::{MULTISAMPLER_BANK, MultiSamplerState};
use daw_core::recorded::{LoadBudget, RecordedCatalogue};
use daw_engine::multisample::{
    LoadProgress, MultiSampleSet, MultiSamplerHandle, MultiSamplerInstrument, MultiSamplerShared,
    load_multisample,
};

// ------------------------------------------------------------------ audition

/// Longest audition loaded into memory. Factory previews are at most a few
/// seconds; a long imported sample is truncated rather than allowed to grow
/// without a bound. Decoding runs off the audio callback.
const MAX_PREVIEW_SECONDS: usize = 60;

/// Shared between the UI and the audition stream's callback. The callback
/// only reads atomics and `try_lock`s, so it never waits on the UI.
#[derive(Default)]
struct PreviewShared {
    playback: std::sync::Mutex<PreviewPlayback>,
    looping: std::sync::atomic::AtomicBool,
    volume_bits: std::sync::atomic::AtomicU32,
}

#[derive(Default)]
struct PreviewPlayback {
    frames: Option<Arc<[StereoFrame]>>,
    position: usize,
    playing: bool,
}

impl PreviewShared {
    fn stop(&self) {
        let mut playback = self.playback.lock().unwrap();
        playback.playing = false;
        playback.position = 0;
    }

    fn render(&self, data: &mut [f32], channels: usize) {
        let Ok(mut playback) = self.playback.try_lock() else {
            data.fill(0.0);
            return;
        };
        let PreviewPlayback { frames, position, playing } = &mut *playback;
        let Some(frames) = frames.as_deref().filter(|_| *playing) else {
            data.fill(0.0);
            return;
        };
        let volume = f32::from_bits(self.volume_bits.load(Ordering::Relaxed));
        let looping = self.looping.load(Ordering::Relaxed);
        // Keep the cursor and playing flag under the same guard as Stop.
        *playing = fill_preview_block(data, channels, frames, volume, looping, position);
    }
}

type PreviewLoad = mpsc::Receiver<Result<Arc<[StereoFrame]>, String>>;

/// The item named in the player under the factory credits box.
#[derive(Clone, Debug)]
struct PreviewTrack {
    id: String,
    name: String,
    path: PathBuf,
}

/// Fill one output callback from the audition buffer. Pure apart from the
/// caller's position, so the end-of-buffer and loop rules are testable
/// without an audio device. Returns whether the voice is still playing.
fn fill_preview_block(
    data: &mut [f32],
    channels: usize,
    frames: &[StereoFrame],
    volume: f32,
    looping: bool,
    position: &mut usize,
) -> bool {
    if frames.is_empty() {
        return false;
    }
    let channels = channels.max(1);
    let mut pos = *position;
    for out in data.chunks_mut(channels) {
        if pos >= frames.len() {
            if looping {
                pos = 0;
            } else {
                *position = pos;
                return false;
            }
        }
        let frame = &frames[pos];
        out[0] = frame.left * volume;
        if channels > 1 {
            out[1] = frame.right * volume;
        }
        pos += 1;
    }
    *position = pos;
    true
}

type SamplePreviewStream = Box<dyn cpal::traits::StreamTrait + Send + Sync>;

fn build_sample_preview_stream<D>(
    device: D,
    shared: Arc<PreviewShared>,
    stream_error: Arc<std::sync::atomic::AtomicBool>,
) -> Result<(SamplePreviewStream, u32), String>
where
    D: cpal::traits::DeviceTrait,
    D::Stream: Send + Sync + 'static,
{
    use cpal::traits::StreamTrait;

    let config = device.default_output_config().map_err(|error| error.to_string())?;
    if config.sample_format() != cpal::SampleFormat::F32 {
        return Err("audition needs a float output".into());
    }
    let channels = usize::from(config.channels()).max(1);
    let rate = config.sample_rate();
    let stream = device
        .build_output_stream(
            config.config(),
            move |data: &mut [f32], _| shared.render(data, channels),
            move |_error| {
                stream_error.store(true, Ordering::Release);
            },
            None,
        )
        .map_err(|error| error.to_string())?;
    stream.play().map_err(|error| error.to_string())?;
    Ok((Box::new(stream), rate))
}

struct SamplePreviewer {
    stream: Option<SamplePreviewStream>,
    rate: u32,
    shared: Arc<PreviewShared>,
    loading: Option<(PathBuf, PreviewLoad)>,
    /// Peak envelope of the last auditioned file, for the waveform view.
    peaks: Option<(PathBuf, Arc<[f32]>, usize)>,
    track: Option<PreviewTrack>,
    looping: bool,
    /// Set by the stream error callback. Polling drops the stream and lets
    /// the next PLAY recreate it after a device change.
    stream_error: Arc<std::sync::atomic::AtomicBool>,
    error: Option<String>,
    /// Tempo of the auditioned file, filled in by its decode thread once the
    /// audio is already playing. Each audition gets a new slot, so a result
    /// for an earlier file never shows up under a later one. Display only.
    tempo: Arc<std::sync::Mutex<Option<Option<daw_engine::tempo::TempoEstimate>>>>,
}

impl Default for SamplePreviewer {
    fn default() -> Self {
        let shared = Arc::new(PreviewShared::default());
        shared.volume_bits.store(0.7_f32.to_bits(), Ordering::Relaxed);
        Self {
            stream: None,
            rate: 0,
            shared,
            loading: None,
            peaks: None,
            track: None,
            looping: false,
            stream_error: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            error: None,
            tempo: Arc::default(),
        }
    }
}

impl SamplePreviewer {
    fn ensure_stream(&mut self) -> Result<(), String> {
        use cpal::traits::HostTrait;
        if self.stream.is_some() {
            return Ok(());
        }
        let host = cpal::default_host();
        let shared = Arc::clone(&self.shared);
        let stream_error = Arc::clone(&self.stream_error);
        let (stream, rate) = if host.id() == cpal::HostId::Jack {
            // CPAL's default JACK client name is shared by every stream in
            // this process. Keep the audition stream out of the playback
            // route inventory by giving this known secondary stream its own
            // process-scoped client identity.
            let mut jack_host =
                cpal::platform::JackHost::new().map_err(|error| error.to_string())?;
            let name = format!(
                "{}{}",
                daw_engine::driver::JACK_SAMPLE_PREVIEW_CLIENT_PREFIX,
                std::process::id()
            );
            let device = jack_host
                .output_device_with_name(&name)
                .ok_or("no JACK output for audition")?;
            build_sample_preview_stream(device, shared, stream_error)?
        } else {
            let device = host.default_output_device().ok_or("no audio output for audition")?;
            build_sample_preview_stream(device, shared, stream_error)?
        };
        self.rate = rate;
        self.stream = Some(stream);
        Ok(())
    }

    /// Start a named preview. The previous voice is stopped before the new
    /// file is requested, so rapid clicks never layer two items.
    fn play_track(&mut self, path: PathBuf, id: String, name: String) {
        self.stop();
        self.track = Some(PreviewTrack { id, name, path: path.clone() });
        if let Err(error) = self.ensure_stream() {
            self.error = Some(error);
            return;
        }
        let rate = self.rate;
        let (sender, receiver) = mpsc::channel();
        let job = path.clone();
        let tempo = Arc::default();
        self.tempo = Arc::clone(&tempo);
        let _ = std::thread::Builder::new().name("rusty-audition".into()).spawn(move || {
            let result = match decode_to_source(&job, rate, 0) {
                Ok(Source::Samples { frames, .. }) => {
                    let max = rate as usize * MAX_PREVIEW_SECONDS;
                    let frames = if frames.len() > max {
                        frames[..max].to_vec().into()
                    } else {
                        frames
                    };
                    Ok(frames)
                }
                Ok(_) => Err("no audio".to_string()),
                Err(error) => Err(error.to_string()),
            };
            let decoded = result.as_ref().ok().cloned();
            let _ = sender.send(result);
            // Playback has its audio; measure the tempo afterwards.
            if let Some(frames) = decoded {
                let estimate = daw_engine::tempo::detect_tempo_chunked(
                    frames.chunks(TempoAnalyses::CHUNK_FRAMES), rate);
                *tempo.lock().unwrap() = Some(estimate);
            }
        });
        self.loading = Some((path, receiver));
        self.error = None;
    }

    fn replay(&mut self) {
        let Some(track) = self.track.clone() else { return };
        self.play_track(track.path, track.id, track.name);
    }

    fn stop(&mut self) {
        self.loading = None;
        self.shared.stop();
    }

    /// Stop and forget the named item (project switch or a missing preview).
    fn clear(&mut self) {
        self.stop();
        self.track = None;
        self.peaks = None;
        self.tempo = Arc::default();
    }

    /// Detected tempo of the auditioned file: `None` while it is measured,
    /// `Some(None)` when the file has no clear tempo.
    fn tempo(&self) -> Option<Option<daw_engine::tempo::TempoEstimate>> {
        self.tempo.lock().unwrap().clone()
    }

    fn set_volume(&self, volume: f32) {
        self.shared.volume_bits.store(volume.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
    }

    fn set_loop(&mut self, looping: bool) {
        self.looping = looping;
        self.shared.looping.store(looping, Ordering::Relaxed);
    }

    fn loop_enabled(&self) -> bool {
        self.looping
    }

    fn track(&self) -> Option<&PreviewTrack> {
        self.track.as_ref()
    }

    fn is_playing(&self) -> bool {
        self.shared.playback.lock().unwrap().playing
    }

    fn is_loading(&self) -> bool {
        self.loading.is_some()
    }

    fn is_active(&self) -> bool {
        self.is_playing() || self.is_loading()
    }

    /// Start playback once a decode finishes. Returns true while busy.
    fn poll(&mut self) -> bool {
        if self.stream_error.swap(false, Ordering::AcqRel) {
            self.stream = None;
            self.stop();
            self.error = Some("audio output stopped; press play to retry".into());
        }
        if let Some((path, receiver)) = &self.loading {
            match receiver.try_recv() {
                Ok(Ok(frames)) => {
                    let peaks = native_sample_peaks(&frames);
                    let length = frames.len();
                    let old = std::mem::replace(&mut *self.shared.playback.lock().unwrap(), PreviewPlayback {
                        frames: Some(frames),
                        position: 0,
                        playing: true,
                    });
                    drop(old);
                    self.peaks = Some((path.clone(), peaks, length));
                    self.loading = None;
                }
                Ok(Err(error)) => {
                    self.error = Some(error);
                    self.loading = None;
                }
                Err(TryRecvError::Empty) => return true,
                Err(TryRecvError::Disconnected) => {
                    self.error = Some("preview decoding stopped unexpectedly".into());
                    self.loading = None;
                }
            }
        }
        self.is_playing()
    }

    /// Playback position as a fraction of the auditioned file, including when
    /// stopped (0 at the start, 1 at the end).
    fn progress_fraction(&self) -> Option<f32> {
        let (_, _, length) = self.peaks.as_ref()?;
        let length = (*length).max(1) as f32;
        Some((self.shared.playback.lock().unwrap().position as f32 / length).clamp(0.0, 1.0))
    }

    /// Playback position as a fraction of the auditioned file.
    fn progress(&self) -> Option<f32> {
        self.progress_fraction()
    }
}

// ------------------------------------------------------------------ multisample cache

enum MultiSlot {
    /// Waiting its turn: one instrument decodes at a time.
    Queued,
    Loading(mpsc::Receiver<Result<MultiSampleSet, String>>, Arc<LoadProgress>),
    Ready(Arc<MultiSampleSet>),
    Failed(String),
}

/// Loads factory instruments one at a time under one shared memory budget.
///
/// A request is queued, the worker reserves the instrument's decoded size
/// before it decodes anything, and the reservation is replaced by the measured
/// size afterwards. Over-budget and failed loads leave no slot holding memory,
/// and the track keeps whatever it was playing. Instruments no track uses any
/// more are dropped (queued ones cancelled, an in-flight one discarded on
/// arrival), so a late result can never take the place of a newer choice.
struct MultiSampleCache {
    slots: HashMap<SampleRef, MultiSlot>,
    queue: std::collections::VecDeque<SampleRef>,
    budget: Arc<std::sync::Mutex<LoadBudget>>,
    abandoned: HashSet<SampleRef>,
}

impl Default for MultiSampleCache {
    fn default() -> Self {
        Self::with_budget(LoadBudget::detect())
    }
}

/// Status of one MULTI-SAMPLER instrument for the UI.
enum MultiStatus {
    Loading(usize, usize),
    Ready(Arc<MultiSampleSet>),
    Failed(String),
}

fn sfz_location(sfz: &SampleRef) -> Option<(PathBuf, Option<PathBuf>)> {
    match sfz {
        SampleRef::Content { pack, .. } => {
            let path = sfz.file_path()?;
            Some((path, content_root().map(|root| root.join(pack))))
        }
        SampleRef::File { path } => Some((path.clone(), None)),
        SampleRef::Factory { .. } => None,
    }
}

/// Conservative decoded-size estimate for an SFZ that the recorded catalogue
/// does not know, from the sizes of the sample files it names (WAV is stored
/// as 16-bit, so its file size is the decoded size; compressed formats expand).
fn estimate_sfz_decoded_bytes(path: &Path) -> Result<u64, String> {
    let dir = path.parent().unwrap_or(Path::new("."));
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut include = |name: &str| std::fs::read_to_string(dir.join(name)).ok();
    let parsed = daw_core::sfz::parse_sfz(&text, &mut include).map_err(|e| e.to_string())?;
    let mut names: Vec<&str> = parsed.regions.iter()
        .filter(|r| r.lochan <= 1 && r.hichan >= 1)
        .map(|r| r.sample.as_str()).collect();
    names.sort_unstable();
    names.dedup();
    let mut total = 0u64;
    for name in names {
        // A missing file is reported by the decoder; it adds nothing here.
        let Ok(meta) = std::fs::metadata(dir.join(name)) else { continue };
        let factor = match Path::new(name).extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase).as_deref() {
            Some("wav") => 1,
            Some("flac") => 3,
            _ => 12,
        };
        total = total.saturating_add(meta.len().saturating_mul(factor));
    }
    Ok(total)
}

fn budget_key(sfz: &SampleRef) -> String {
    format!("{sfz:?}")
}

impl MultiSampleCache {
    fn with_budget(budget: LoadBudget) -> Self {
        Self {
            slots: HashMap::new(),
            queue: Default::default(),
            budget: Arc::new(std::sync::Mutex::new(budget)),
            abandoned: HashSet::new(),
        }
    }

    /// Decoded bytes currently reserved or held, and the budget.
    fn budget_use(&self) -> (u64, u64) {
        self.budget.lock().map_or((0, 0), |b| (b.in_use(), b.limit()))
    }

    fn request(&mut self, sfz: &SampleRef) {
        if self.slots.contains_key(sfz) {
            self.abandoned.remove(sfz);
            return;
        }
        if sfz_location(sfz).is_none() {
            self.slots.insert(sfz.clone(), MultiSlot::Failed("not an sfz file".into()));
            return;
        }
        self.slots.insert(sfz.clone(), MultiSlot::Queued);
        self.queue.push_back(sfz.clone());
        self.pump();
    }

    /// Start the next queued load when none is running.
    fn pump(&mut self) {
        if self.slots.values().any(|slot| matches!(slot, MultiSlot::Loading(..))) {
            return;
        }
        while let Some(sfz) = self.queue.pop_front() {
            if !matches!(self.slots.get(&sfz), Some(MultiSlot::Queued)) {
                continue; // cancelled while waiting
            }
            let Some((path, boundary)) = sfz_location(&sfz) else { continue };
            let estimate = match &sfz {
                SampleRef::Content { pack, path } => {
                    RecordedCatalogue::embedded().get(pack, path).map(|patch| patch.decoded_bytes)
                }
                _ => None,
            };
            let progress = Arc::new(LoadProgress::default());
            let (sender, receiver) = mpsc::channel();
            let job_progress = Arc::clone(&progress);
            let budget = Arc::clone(&self.budget);
            let key = budget_key(&sfz);
            let spawned = std::thread::Builder::new().name("rusty-sfz-load".into()).spawn(move || {
                let _ = sender.send(load_within_budget(&path, boundary.as_deref(), &job_progress, &budget, &key, estimate));
            });
            let slot = match spawned {
                Ok(_) => MultiSlot::Loading(receiver, progress),
                Err(error) => MultiSlot::Failed(error.to_string()),
            };
            self.slots.insert(sfz, slot);
            return;
        }
    }

    fn settle(&mut self, sfz: &SampleRef, result: Result<MultiSampleSet, String>) {
        if self.abandoned.remove(sfz) {
            self.slots.remove(sfz);
            self.release(sfz);
            return;
        }
        self.slots.insert(sfz.clone(), match result {
            Ok(set) => MultiSlot::Ready(Arc::new(set)),
            Err(error) => MultiSlot::Failed(error),
        });
    }

    fn release(&self, sfz: &SampleRef) {
        if let Ok(mut budget) = self.budget.lock() {
            budget.release(&budget_key(sfz));
        }
    }

    /// Block until the running load finishes, then start the next.
    fn wait_loading(&mut self) {
        let running = self.slots.iter().find_map(|(key, slot)| match slot {
            MultiSlot::Loading(..) => Some(key.clone()),
            _ => None,
        });
        if let Some(key) = running
            && let Some(MultiSlot::Loading(receiver, _)) = self.slots.get(&key)
        {
            let result = receiver.recv().unwrap_or_else(|_| Err("loader stopped".into()));
            self.settle(&key, result);
        }
        self.pump();
    }

    fn get(&mut self, sfz: &SampleRef, wait: bool) -> Option<Arc<MultiSampleSet>> {
        self.request(sfz);
        while wait && matches!(self.slots.get(sfz), Some(MultiSlot::Queued | MultiSlot::Loading(..))) {
            self.wait_loading();
        }
        match self.slots.get(sfz)? {
            MultiSlot::Ready(set) => Some(Arc::clone(set)),
            _ => None,
        }
    }

    fn status(&self, sfz: &SampleRef) -> MultiStatus {
        match self.slots.get(sfz) {
            Some(MultiSlot::Ready(set)) => MultiStatus::Ready(Arc::clone(set)),
            Some(MultiSlot::Failed(error)) => MultiStatus::Failed(error.clone()),
            Some(MultiSlot::Loading(_, progress)) => MultiStatus::Loading(
                progress.done.load(Ordering::Relaxed),
                progress.total.load(Ordering::Relaxed),
            ),
            Some(MultiSlot::Queued) | None => MultiStatus::Loading(0, 0),
        }
    }

    fn poll(&mut self) -> (bool, bool) {
        let mut loaded = false;
        let finished: Vec<(SampleRef, Result<MultiSampleSet, String>)> = self.slots.iter()
            .filter_map(|(key, slot)| {
                let MultiSlot::Loading(receiver, _) = slot else { return None };
                match receiver.try_recv() {
                    Ok(result) => Some((key.clone(), result)),
                    Err(TryRecvError::Empty) => None,
                    Err(TryRecvError::Disconnected) => Some((key.clone(), Err("loader stopped".into()))),
                }
            })
            .collect();
        for (key, result) in finished {
            loaded |= result.is_ok() && !self.abandoned.contains(&key);
            self.settle(&key, result);
        }
        self.pump();
        let busy = self.slots.values().any(|slot| matches!(slot, MultiSlot::Queued | MultiSlot::Loading(..)));
        (loaded, busy)
    }

    /// Drop instruments no track uses any more, to free their memory. Queued
    /// ones are cancelled; a running decode is discarded when it finishes.
    fn retain(&mut self, used: &[SampleRef]) {
        let unused: Vec<SampleRef> = self.slots.keys().filter(|key| !used.contains(key)).cloned().collect();
        for key in unused {
            if matches!(self.slots.get(&key), Some(MultiSlot::Loading(..))) {
                self.abandoned.insert(key);
            } else {
                self.slots.remove(&key);
                self.release(&key);
            }
        }
    }
}

/// Reserve the instrument's decoded size, decode it, then swap the estimate
/// for the measured size. Any refusal or failure releases the reservation.
fn load_within_budget(
    path: &Path,
    boundary: Option<&Path>,
    progress: &LoadProgress,
    budget: &std::sync::Mutex<LoadBudget>,
    key: &str,
    catalogue_estimate: Option<u64>,
) -> Result<MultiSampleSet, String> {
    let reserve = |bytes: u64| -> Result<(), String> {
        budget.lock().map_err(|_| "memory budget unavailable".to_string())?
            .try_reserve(key, bytes).map_err(|error| error.to_string())
    };
    let estimate = match catalogue_estimate {
        Some(bytes) => bytes,
        None => estimate_sfz_decoded_bytes(path)?,
    };
    reserve(estimate)?;
    let outcome = load_multisample(path, boundary, progress)
        .and_then(|set| reserve(set.memory_bytes as u64).map(|()| set));
    if outcome.is_err() && let Ok(mut budget) = budget.lock() {
        budget.release(key);
    }
    outcome
}

/// "piano_keys" -> "piano keys" (catalogue families), other names unchanged.
/// What to tell the user when a track names a pack that is not installed. The
/// saved reference stays in the project; nothing else is substituted.
fn missing_pack_notice(pack: &str, sfz_path: &str) -> String {
    let size = RecordedCatalogue::embedded().get(pack, sfz_path)
        .map_or(String::new(), |patch| format!(" (about {:.0} MB of audio)", patch.decoded_bytes as f64 / 1e6));
    format!(
        "the pack \"{pack}\" is not installed{size}. this track keeps its reference and stays silent until you install it: \
python3 tools/content/rusty_content.py build {pack}  (sources are listed in CONTENT_SOURCES.json), then reopen the project."
    )
}

fn row_index_key(row: FactoryRow) -> (u8, u16, u32) {
    match row {
        FactoryRow::Instrument(p, i) => (0, p, u32::from(i)),
        FactoryRow::Kit(p, k) => (1, p, u32::from(k)),
        FactoryRow::Sound(p, a) => (2, p, a),
    }
}

fn family_label(family: &str) -> String {
    family.replace('_', " ")
}

fn project_multisamplers(project: &Project) -> Vec<SampleRef> {
    let mut samples = Vec::new();
    let mut collect = |device: &BuiltinInstrument| {
        samples.extend(device.multisampler.as_ref().and_then(|state| state.sfz.clone()));
    };
    for track in &project.tracks {
        track.instrument.iter().for_each(&mut collect);
        for rack in &track.racks {
            rack.visit_native_instruments(&mut collect);
        }
    }
    samples
}

// ------------------------------------------------------------------ browser state

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum FactoryKind {
    All,
    /// Verified recorded instruments only (the flagship entry, 400-B).
    Real,
    Instruments,
    Kits,
    OneShots,
    Loops,
    Favourites,
    Recent,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum FactoryLicence {
    Any,
    Cc0,
    By,
    BySa,
}

impl FactoryLicence {
    fn accepts(self, id: &str) -> bool {
        match self {
            Self::Any => true,
            Self::Cc0 => id == "CC0-1.0",
            Self::By => id.starts_with("CC-BY-") && !id.starts_with("CC-BY-SA"),
            Self::BySa => id.starts_with("CC-BY-SA"),
        }
    }
}

/// A row the factory list can show.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum FactoryRow {
    Instrument(u16, u16),
    Kit(u16, u16),
    Sound(u16, u32),
}

struct FactoryUi {
    library: Option<Arc<ContentLibrary>>,
    /// Generated preview manifest (empty when the install has no previews).
    previews: Option<Arc<PreviewManifest>>,
    loading: Option<mpsc::Receiver<(ContentLibrary, f64, PreviewManifest)>>,
    index_ms: f64,
    kind: FactoryKind,
    licence: FactoryLicence,
    family: Option<String>,
    pack: Option<String>,
    rows: Vec<FactoryRow>,
    rows_key: String,
    selected: Option<FactoryRow>,
    favourites: BTreeSet<String>,
    recent: Vec<String>,
    previewer: SamplePreviewer,
    volume: f32,
    show_credits: bool,
    credits_text: Option<String>,
}

impl Default for FactoryUi {
    fn default() -> Self {
        let (favourites, recent) = load_factory_prefs();
        Self {
            library: None,
            previews: None,
            loading: None,
            index_ms: 0.0,
            kind: FactoryKind::Real,
            licence: FactoryLicence::Any,
            family: None,
            pack: None,
            rows: Vec::new(),
            rows_key: String::new(),
            selected: None,
            favourites,
            recent,
            previewer: SamplePreviewer::default(),
            volume: 0.7,
            show_credits: false,
            credits_text: None,
        }
    }
}

fn factory_prefs_path() -> Option<PathBuf> {
    content_root()?.parent().map(|dir| dir.join("factory-browser.json"))
}

fn load_factory_prefs() -> (BTreeSet<String>, Vec<String>) {
    let Some(path) = factory_prefs_path() else { return Default::default() };
    let Ok(text) = fs::read_to_string(path) else { return Default::default() };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) else { return Default::default() };
    let list = |key: &str| -> Vec<String> {
        value[key]
            .as_array()
            .map(|items| items.iter().filter_map(|v| v.as_str().map(str::to_string)).collect())
            .unwrap_or_default()
    };
    (list("favourites").into_iter().collect(), list("recent"))
}

impl FactoryUi {
    fn save_prefs(&self) {
        let Some(path) = factory_prefs_path() else { return };
        let value = serde_json::json!({
            "favourites": self.favourites.iter().collect::<Vec<_>>(),
            "recent": self.recent,
        });
        if let Some(dir) = path.parent() {
            let _ = fs::create_dir_all(dir);
        }
        let tmp = path.with_extension("json.tmp");
        if fs::write(&tmp, value.to_string()).is_ok() {
            let _ = fs::rename(tmp, path);
        }
    }

    fn start_loading(&mut self) {
        let Some(root) = content_root() else { return };
        let (sender, receiver) = mpsc::channel();
        let _ = std::thread::Builder::new().name("rusty-content-index".into()).spawn(move || {
            let started = std::time::Instant::now();
            let library = ContentLibrary::load(&root);
            let previews = PreviewManifest::load(&root).unwrap_or_default();
            let _ = sender.send((library, started.elapsed().as_secs_f64() * 1000.0, previews));
        });
        self.loading = Some(receiver);
    }

    fn poll(&mut self) -> bool {
        if self.library.is_none() && self.loading.is_none() {
            self.start_loading();
        }
        if let Some(receiver) = &self.loading {
            match receiver.try_recv() {
                Ok((library, ms, previews)) => {
                    self.library = Some(Arc::new(library));
                    self.previews = Some(Arc::new(previews));
                    self.index_ms = ms;
                    self.loading = None;
                    self.rows_key.clear();
                }
                Err(TryRecvError::Empty) => return true,
                Err(TryRecvError::Disconnected) => self.loading = None,
            }
        }
        false
    }

    fn remember(&mut self, id: &str) {
        self.recent.retain(|existing| existing != id);
        self.recent.insert(0, id.to_string());
        self.recent.truncate(40);
        self.save_prefs();
    }

    /// The generated preview record for a stable factory id, if present.
    fn preview_item(&self, id: &str) -> Option<&PreviewItem> {
        self.previews.as_ref()?.item(id)
    }

    /// Resolve a preview record's file against the content root. The manifest
    /// path is validated by `PreviewManifest::item_path`.
    fn preview_file(&self, item: &PreviewItem) -> Option<PathBuf> {
        let root = &self.library.as_ref()?.root;
        self.previews.as_ref()?.item_path(root, item)
    }

    /// Recompute the visible rows when the query or a filter changed.
    fn refresh_rows(&mut self, query: &str) {
        let key = format!("{query}|{:?}|{:?}|{:?}|{:?}|{}", self.kind, self.licence, self.family, self.pack,
            self.favourites.len() + self.recent.len() * 1000);
        if key == self.rows_key {
            return;
        }
        self.rows_key = key;
        self.rows.clear();
        let Some(library) = self.library.clone() else { return };
        let words: Vec<&str> = query.split_whitespace().collect();
        let matches = |text: &str| {
            let text = text.to_lowercase();
            words.iter().all(|word| text.contains(word))
        };
        for (p, pack) in library.packs.iter().enumerate() {
            let m = &pack.manifest;
            if self.pack.as_ref().is_some_and(|id| id != &m.id) || !self.licence.accepts(&m.license.id) {
                continue;
            }
            let pack_text = format!("{} {} {}", m.name, m.category, m.publisher);
            if self.kind == FactoryKind::Real {
                let catalogue = RecordedCatalogue::embedded();
                for (i, inst) in m.instruments.iter().enumerate() {
                    let Some(patch) = catalogue.get(&m.id, &inst.sfz).filter(|patch| patch.accepted) else { continue };
                    if self.family.as_ref().is_none_or(|f| f == &patch.family)
                        && matches(&format!("{} {} {} {pack_text}", inst.name, patch.patch_name, family_label(&patch.family)))
                    {
                        self.rows.push(FactoryRow::Instrument(p as u16, i as u16));
                    }
                }
            }
            if matches!(self.kind, FactoryKind::All | FactoryKind::Instruments) {
                for (i, inst) in m.instruments.iter().enumerate() {
                    if self.family.as_ref().is_none_or(|f| f == &inst.family)
                        && matches(&format!("{} {} {pack_text}", inst.name, inst.family))
                    {
                        self.rows.push(FactoryRow::Instrument(p as u16, i as u16));
                    }
                }
            }
            if matches!(self.kind, FactoryKind::All | FactoryKind::Kits) {
                for (k, kit) in m.kits.iter().enumerate() {
                    if self.family.as_ref().is_none_or(|f| f == "Drums")
                        && matches(&format!("{} kit drums {pack_text}", kit.name))
                    {
                        self.rows.push(FactoryRow::Kit(p as u16, k as u16));
                    }
                }
            }
        }
        if !matches!(self.kind, FactoryKind::Instruments | FactoryKind::Kits | FactoryKind::Real) {
            for (p, pack) in library.packs.iter().enumerate() {
                let m = &pack.manifest;
                if self.pack.as_ref().is_some_and(|id| id != &m.id) || !self.licence.accepts(&m.license.id) {
                    continue;
                }
                for (a, asset) in pack.assets.iter().enumerate() {
                    if asset.kind == "zone" || asset.duplicate_of.is_some() {
                        continue; // zones belong to instruments; duplicates shown once
                    }
                    let kind_ok = match self.kind {
                        FactoryKind::OneShots => asset.kind == "one-shot",
                        FactoryKind::Loops => asset.kind == "loop",
                        FactoryKind::Favourites => self.favourites.contains(&asset.id),
                        FactoryKind::Recent => self.recent.contains(&asset.id),
                        _ => true,
                    };
                    if kind_ok
                        && self.family.as_ref().is_none_or(|f| f == &asset.family)
                        && (words.is_empty()
                            || matches(&format!("{} {} {} {} {}", asset.name, asset.family,
                                asset.tags.join(" "), asset.path, m.name)))
                    {
                        self.rows.push(FactoryRow::Sound(p as u16, a as u32));
                    }
                }
            }
            if self.kind == FactoryKind::Recent {
                let order: HashMap<&str, usize> =
                    self.recent.iter().enumerate().map(|(i, id)| (id.as_str(), i)).collect();
                self.rows.sort_by_key(|row| match row {
                    FactoryRow::Sound(p, a) => order
                        .get(library.packs[*p as usize].assets[*a as usize].id.as_str())
                        .copied()
                        .unwrap_or(usize::MAX),
                    _ => 0,
                });
            }
        }
    }
}

fn row_pack(library: &ContentLibrary, row: FactoryRow) -> &InstalledPack {
    let p = match row {
        FactoryRow::Instrument(p, _) | FactoryRow::Kit(p, _) | FactoryRow::Sound(p, _) => p,
    };
    &library.packs[p as usize]
}

fn format_bytes(bytes: u64) -> String {
    if bytes >= 1_000_000_000 {
        format!("{:.1} GB", bytes as f64 / 1e9)
    } else {
        format!("{:.0} MB", bytes as f64 / 1e6)
    }
}

/// The drum rack a factory kit describes. Pads keep the kit's GM notes; a
/// kit pad outside the 16 pads goes to the first free one.
fn drum_rack_from_content_kit(pack: &str, kit: &daw_core::content::KitDef) -> DrumRackState {
    let mut rack = DrumRackState {
        kit: Some(kit.name.clone()),
        ..DrumRackState::default()
    };
    let mut pending = Vec::new();
    for pad in &kit.pads {
        let sample = SampleRef::Content { pack: pack.to_string(), path: pad.path.clone() };
        match rack.pad_for_note(pad.note) {
            Some(index) if rack.pads[index].sample.is_none() => {
                rack.pads[index].sample = Some(sample);
                rack.pads[index].choke = pad.choke;
            }
            _ => pending.push((sample, pad.choke)),
        }
    }
    for (sample, choke) in pending {
        if let Some(free) = rack.pads.iter_mut().find(|pad| pad.sample.is_none()) {
            free.sample = Some(sample);
            free.choke = choke;
        }
    }
    rack
}

/// Every factory file a project uses, as `(pack id, path)`.
fn project_content_refs(project: &Project) -> BTreeSet<(String, String)> {
    let mut used = BTreeSet::new();
    let root = content_root();
    fn add(used: &mut BTreeSet<(String, String)>, sample: &SampleRef) {
        if let SampleRef::Content { pack, path } = sample {
            used.insert((pack.clone(), path.clone()));
        }
    }
    for track in &project.tracks {
        if let Some(instrument) = &track.instrument {
            if let Some(rack) = &instrument.drum_rack {
                rack.pads.iter().filter_map(|p| p.sample.as_ref()).for_each(|s| add(&mut used, s));
            }
            if let Some(sample) = instrument.sampler.as_ref().and_then(|s| s.sample.as_ref()) {
                add(&mut used, sample);
            }
            if let Some(sfz) = instrument.multisampler.as_ref().and_then(|m| m.sfz.as_ref()) {
                add(&mut used, sfz);
            }
        }
        // Audio clips store a file path; recognise ones inside the content root.
        if let Some(root) = &root {
            for clip in &track.clips {
                if let ClipKind::Audio(audio) = &clip.kind
                    && let Ok(rel) = audio.source.strip_prefix(root)
                {
                    let mut parts = rel.components();
                    if let Some(pack) = parts.next() {
                        used.insert((
                            pack.as_os_str().to_string_lossy().into_owned(),
                            parts.as_path().to_string_lossy().replace('\\', "/"),
                        ));
                    }
                }
            }
        }
    }
    used
}

/// Plain-text credits for the factory content a project uses.
fn project_credits(project: &Project, library: &ContentLibrary) -> String {
    let used = project_content_refs(project);
    if used.is_empty() {
        return "this project uses no factory library sounds.".into();
    }
    let mut packs: BTreeMap<&str, usize> = BTreeMap::new();
    for (pack, _) in &used {
        *packs.entry(pack.as_str()).or_default() += 1;
    }
    let mut out = String::from("sounds from the rusty factory library used in this project:\n\n");
    let mut sharealike = false;
    for (id, count) in packs {
        match library.pack(id) {
            Some(pack) => {
                let m = &pack.manifest;
                sharealike |= m.license.sharealike;
                out.push_str(&format!("- {} ({} file{}). {}\n", m.name, count,
                    if count == 1 { "" } else { "s" }, m.attribution));
                if !m.license.attribution_required {
                    out.push_str("  (public domain dedication; credit is voluntary.)\n");
                }
            }
            None => out.push_str(&format!("- {id} ({count} files): pack not installed, credit unknown.\n")),
        }
    }
    if sharealike {
        out.push_str("\nShareAlike: if you distribute modified copies of CC BY-SA recordings themselves \
(for example an edited sample), share them under the same licence. Music made by playing them is your \
own work, but include the credit above.\n");
    }
    out
}

// ------------------------------------------------------------------ Studio integration

impl Studio {
    fn poll_factory(&mut self, ctx: &egui::Context) {
        // Escape is an audition-only shortcut here: it never touches project
        // playback, and a focused text field or modal keeps priority.
        if self.factory.previewer.is_active()
            && !ctx.wants_keyboard_input()
            && ctx.input(|input| input.key_pressed(egui::Key::Escape))
        {
            self.factory.previewer.stop();
            self.status = "preview stopped".into();
        }
        if self.factory.poll() {
            ctx.request_repaint_after(Duration::from_millis(50));
        }
        let library_sample = self.factory.previewer.loading.as_ref().is_some_and(|(path, _)|
            self.library_selected.as_deref() == Some(format!("sample:{}", path.display()).as_str()));
        if self.factory.previewer.poll() {
            ctx.request_repaint_after(Duration::from_millis(33));
        }
        if self.poll_import_tempo() {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
        if library_sample && self.factory.previewer.loading.is_none() {
            self.status = if let Some(error) = &self.factory.previewer.error {
                format!("sample selected · preview unavailable: {error}")
            } else {
                "auditioning sample · drag it onto an audio track or pad to place it".into()
            };
        }
        let used = project_multisamplers(&self.project);
        for sfz in &used {
            self.multi_samples.request(sfz);
        }
        let (loaded, busy) = self.multi_samples.poll();
        if loaded {
            self.soundfont_rebuild_pending = true;
        }
        if busy {
            ctx.request_repaint_after(Duration::from_millis(60));
        }
        if !busy && self.multi_samples.slots.len() > used.len() {
            self.multi_samples.retain(&used);
        }
    }

    /// Load a factory multisample instrument on the selected MIDI track, or a
    /// new one.
    fn load_factory_instrument(&mut self, target: Option<u64>, pack: &str, sfz: &str, name: &str) {
        if self.recorder.is_some() || self.midi_take.is_some() {
            self.status = "finish the take before changing devices".into();
            return;
        }
        let track_id = match target.filter(|id| {
            self.project.tracks.iter().any(|t| t.id == *id && t.kind == TrackKind::Midi)
        }) {
            Some(id) => id,
            None => {
                self.add_midi_track();
                let Some(id) = self.selected_track else { return };
                id
            }
        };
        let state = MultiSamplerState {
            sfz: Some(SampleRef::Content { pack: pack.into(), path: sfz.into() }),
            name: name.to_string(),
            ..MultiSamplerState::default()
        };
        if !self.can_assign_flat_instrument(track_id) {
            return;
        }
        if let Some(track) = self.project.track_mut(track_id) {
            track.instrument = Some(BuiltinInstrument::multisampler(state));
            track.name = name.to_string();
            if let Some(insert) = track.live_clap_mut() {
                insert.enabled = false;
            }
        }
        self.selected_track = Some(track_id);
        self.detail = Detail::Channel;
        self.dirty = true;
        self.soundfont_rebuild_pending = true;
        self.status = format!("loading {name}…");
    }

    /// Load a factory kit into a DRUM RACK on the selected MIDI track or a new one.
    fn load_factory_kit(&mut self, target: Option<u64>, pack: &str, kit: &daw_core::content::KitDef) {
        let target = target.filter(|id| {
            self.project.tracks.iter().any(|t| t.id == *id && t.kind == TrackKind::Midi)
        });
        self.load_native_device(target, DRUM_RACK_BANK);
        let Some(track_id) = self.selected_track else { return };
        let rack = drum_rack_from_content_kit(pack, kit);
        if let Some(track) = self.project.track_mut(track_id) {
            if let Some(instrument) = track.instrument.as_mut() {
                instrument.drum_rack = Some(rack);
            }
            track.name = kit.name.clone();
        }
        self.soundfont_rebuild_pending = true;
        self.status = format!("{} loaded in a DRUM RACK", kit.name);
    }

    /// Start the generated preview for a factory item, or fall back to the
    /// raw sample file when no preview has been generated (one-shots/loops).
    /// This never touches the project, history or audio graph.
    fn start_factory_preview(&mut self, id: &str, name: &str, fallback: Option<PathBuf>) {
        let generated = self.factory.preview_item(id)
            .filter(|item| !item.silent)
            .and_then(|item| self.factory.preview_file(item));
        if let Some(path) = generated.filter(|path| path.is_file()) {
            self.factory.previewer.set_volume(self.factory.volume);
            self.factory.previewer.play_track(path, id.to_string(), name.to_string());
            self.status = format!("previewing {name}");
            return;
        }
        if let Some(path) = fallback {
            if path.is_file() {
                self.factory.previewer.set_volume(self.factory.volume);
                self.factory.previewer.play_track(path, id.to_string(), name.to_string());
                self.status = format!("auditioning {name} · no generated preview");
            } else {
                self.factory.previewer.clear();
                self.factory.previewer.error = Some(format!("sample file is missing: {}", path.display()));
                self.status = format!("{name}: sample file is missing");
            }
            return;
        }
        self.factory.previewer.clear();
        self.factory.previewer.error = Some(format!(
            "no preview generated for {name}. run: cargo run -p daw-engine --bin render-previews -- --set fixtures"
        ));
        self.status = format!("no preview for {name} yet");
    }

    /// Preview a built-in PNO-1/EPN-1/SYN-1/FM-1 preset by index.
    fn start_native_preview(&mut self, kind: daw_engine::NativeKind, preset: usize) {
        let Some(preset) = kind.presets().get(preset) else { return };
        let id = native_preset_id(kind.bank(), preset.name);
        let name = format!("{} · {}", kind.code(), preset.name);
        self.start_factory_preview(&id, &name, None);
    }

    /// The compact transport directly beneath the factory credits/detail box.
    fn factory_preview_player(&mut self, ui: &mut egui::Ui) {
        let Some(track) = self.factory.previewer.track().cloned() else { return };
        let playing = self.factory.previewer.is_playing();
        let loading = self.factory.previewer.is_loading();
        let mut looping = self.factory.previewer.loop_enabled();
        let progress = self.factory.previewer.progress_fraction().unwrap_or(0.0);
        egui::Frame::new()
            .fill(EG_CARBON)
            .stroke(Stroke::new(1.0_f32, EG_LINE2))
            .inner_margin(egui::Margin::same(7))
            .corner_radius(3.0)
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    let label = if playing {
                        "■ STOP"
                    } else if loading {
                        "… LOADING"
                    } else {
                        "▶ PLAY"
                    };
                    if eg_key(
                        ui,
                        ("factory-preview-play", &track.id),
                        Vec2::new(46.0, 22.0),
                        label,
                        playing,
                        EgKeyStyle::Primary,
                    )
                    .on_hover_text("play or stop the selected factory sound. escape also stops it.")
                    .clicked()
                    {
                        if playing || loading {
                            self.factory.previewer.stop();
                        } else {
                            self.factory.previewer.replay();
                        }
                        ui.ctx().request_repaint();
                    }
                    if eg_key(
                        ui,
                        ("factory-preview-loop", &track.id),
                        Vec2::new(42.0, 22.0),
                        "LOOP",
                        looping,
                        EgKeyStyle::Toggle,
                    )
                    .on_hover_text("repeat the preview until stop or another sound is selected.")
                    .clicked()
                    {
                        looping = !looping;
                        self.factory.previewer.set_loop(looping);
                        ui.ctx().request_repaint();
                    }
                    if let Some(Some(tempo)) = self.factory.previewer.tempo() {
                        ui.label(egui::RichText::new(format!("{:.1} bpm", tempo.bpm)).size(11.0).color(EG_BONE))
                            .on_hover_text(format!(
                                "tempo measured from this sound, {:.0}% sure. previewing changes nothing in the project.",
                                tempo.confidence * 100.0));
                    }
                    let name_color = if self.factory.previewer.error.is_some() { EG_REC } else { EG_BONE };
                    let name = ui.add(
                        egui::Label::new(egui::RichText::new(&track.name).size(11.0).color(name_color))
                            .truncate(),
                    );
                    match &self.factory.previewer.error {
                        Some(error) => name.on_hover_text(error),
                        None => name.on_hover_text(&track.id),
                    };
                    let mut volume = self.factory.volume;
                    if eg_fader(ui, &mut volume, 1.0, 0.7, Vec2::new(58.0, 15.0), false, EG_COBALT)
                        .help(
                            "PREVIEW VOLUME",
                            "shared factory preview level. it does not change the project master. wheel nudges it; double-click returns to 70%.",
                        )
                        .changed()
                    {
                        self.factory.volume = volume;
                        self.factory.previewer.set_volume(volume);
                    }
                });
                let (rect, _) = ui.allocate_exact_size(
                    Vec2::new(ui.available_width(), 3.0),
                    Sense::hover(),
                );
                let painter = ui.painter_at(rect);
                painter.rect_filled(rect, 1.0, EG_VOID);
                if progress > 0.0 && (playing || loading) {
                    let filled = Rect::from_min_size(
                        rect.min,
                        Vec2::new(rect.width() * progress, rect.height()),
                    );
                    painter.rect_filled(filled, 1.0, EG_EMBER);
                }
            });
    }

    /// The FACTORY section of the Library.
    fn factory_browser(&mut self, ui: &mut egui::Ui, query: &str) {
        let Some(library) = self.factory.library.clone() else {
            eg_empty_state(ui, EgGlyph::Crate, "reading the factory library…", None);
            return;
        };
        if library.packs.is_empty() {
            eg_group_row(ui, "factory", Some(0));
            eg_empty_state(ui, EgGlyph::Crate, "the crate is empty. install the factory packs to fill it.", None);
            ui.label(egui::RichText::new(format!(
                "tools/content/rusty_content.py build --tier core  →  {}",
                library.root.display())).font(eg_mono(9.5)).color(EG_ASH));
            return;
        }
        // ---- filter keys
        let key = |ui: &mut egui::Ui, label: &str, on: bool, hint: &str| {
            eg_key(ui, ("factory-filter", label), Vec2::new(0.0_f32.max(label.len() as f32 * 7.0 + 14.0), 20.0),
                label, on, EgKeyStyle::Toggle).on_hover_text(hint).clicked()
        };
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(3.0, 3.0);
            for (kind, label, hint) in [
                (FactoryKind::Real, "REAL", "recorded acoustic and electric instruments that passed the catalogue audit."),
                (FactoryKind::All, "ALL", "everything in the factory library."),
                (FactoryKind::Instruments, "INSTR", "playable multisampled instruments (MULTI-SAMPLER)."),
                (FactoryKind::Kits, "KITS", "ready-made DRUM RACK kits."),
                (FactoryKind::OneShots, "SHOTS", "one-shot samples."),
                (FactoryKind::Loops, "LOOPS", "loops and ambience beds."),
                (FactoryKind::Favourites, "★", "your favourite sounds."),
                (FactoryKind::Recent, "RECENT", "sounds you used recently."),
            ] {
                if key(ui, label, self.factory.kind == kind, hint) {
                    if (kind == FactoryKind::Real) != (self.factory.kind == FactoryKind::Real) {
                        self.factory.family = None; // the two family vocabularies differ
                    }
                    self.factory.kind = kind;
                }
            }
        });
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(3.0, 3.0);
            for (licence, label, hint) in [
                (FactoryLicence::Any, "ANY LICENCE", "show every licence."),
                (FactoryLicence::Cc0, "CC0", "public domain: no conditions."),
                (FactoryLicence::By, "CC BY", "free to use; credit the author when you share your work."),
                (FactoryLicence::BySa, "CC BY-SA", "credit the author; modified copies of the recordings must stay cc by-sa."),
            ] {
                if key(ui, label, self.factory.licence == licence, hint) {
                    self.factory.licence = licence;
                }
            }
        });
        ui.horizontal(|ui| {
            let packs = library.packs.iter().map(|p| (p.manifest.id.clone(), p.manifest.name.clone()));
            let current = self.factory.pack.as_ref().and_then(|id| library.pack(id)).map_or("all packs".to_string(), |p| p.manifest.name.clone());
            egui::ComboBox::from_id_salt("factory_pack")
                .selected_text(current)
                .width(ui.available_width() * 0.55)
                .show_ui(ui, |ui| { eg_menu_body(ui);
                    ui.selectable_value(&mut self.factory.pack, None, "all packs");
                    for (id, name) in packs {
                        ui.selectable_value(&mut self.factory.pack, Some(id), name);
                    }
                });
            let mut families: BTreeSet<String> = BTreeSet::new();
            if self.factory.kind == FactoryKind::Real {
                families.extend(RecordedCatalogue::embedded().families_present().into_iter().map(String::from));
            } else {
                for pack in &library.packs {
                    families.extend(pack.manifest.instruments.iter().map(|i| i.family.clone()));
                    families.extend(pack.assets.iter().filter(|a| a.kind != "zone").map(|a| a.family.clone()));
                }
            }
            egui::ComboBox::from_id_salt("factory_family")
                .selected_text(self.factory.family.as_deref().map_or("all families".to_string(), family_label))
                .width(ui.available_width())
                .show_ui(ui, |ui| { eg_menu_body(ui);
                    ui.selectable_value(&mut self.factory.family, None, "all families");
                    for family in families.into_iter().filter(|f| !f.is_empty()) {
                        let label = family_label(&family);
                        ui.selectable_value(&mut self.factory.family, Some(family), label);
                    }
                });
        });
        ui.add_space(4.0);
        self.factory.refresh_rows(query);
        let rows = self.factory.rows.clone();
        eg_group_row(ui, &format!("factory · {} packs", library.packs.len()), Some(rows.len()));

        // Reserve room for the detail, credits and preview transport.
        let list_height = (ui.available_height() - 258.0).max(120.0);
        let mut selected_row: Option<FactoryRow> = None;
        egui::ScrollArea::vertical()
            .id_salt("factory_rows")
            .max_height(list_height)
            .auto_shrink([false, false])
            .show_rows(ui, 28.0, rows.len(), |ui, range| {
                ui.set_max_width(ui.available_width());
                for row in &rows[range] {
                    let pack = row_pack(&library, *row);
                    let lic = pack.manifest.license.short();
                    let selected = self.factory.selected == Some(*row);
                    let response = match *row {
                        FactoryRow::Instrument(_, i) => {
                            let inst = &pack.manifest.instruments[i as usize];
                            let r = eg_list_row(ui, EgGlyph::Keys, &format!("{}  {}", inst.name, pack.manifest.name.to_lowercase()), "DRAG", selected, true)
                                .help("INSTRUMENT", format!("{} ({}, {}). click to audition; drag onto a midi track to play it in a MULTI-SAMPLER.",
                                    inst.name, pack.manifest.name, lic));
                            r.dnd_set_drag_payload(LibraryItem::FactoryInstrument(pack.manifest.id.clone(), inst.sfz.clone(), format!("{} {}", pack.manifest.name, inst.name)));
                            r
                        }
                        FactoryRow::Kit(_, k) => {
                            let kit = &pack.manifest.kits[k as usize];
                            let r = eg_list_row(ui, EgGlyph::Grid, &kit.name, "KIT", selected, true)
                                .help("DRUM KIT", format!("{} pads from {} ({}). click to audition; drag onto a midi track to load it in a DRUM RACK.",
                                    kit.pads.len(), pack.manifest.name, lic));
                            r.dnd_set_drag_payload(LibraryItem::FactoryKit(pack.manifest.id.clone(), k as usize));
                            r
                        }
                        FactoryRow::Sound(_, a) => {
                            let asset = &pack.assets[a as usize];
                            let star = if self.factory.favourites.contains(&asset.id) { "★ " } else { "" };
                            let tag = match (asset.bpm, asset.kind.as_str()) {
                                (Some(bpm), _) => format!("{bpm:.0} bpm"),
                                (None, "loop") => "LOOP".into(),
                                _ => lic.clone(),
                            };
                            let playing = self.factory.previewer.track().is_some_and(|track| track.id == asset.id);
                            let r = eg_row(ui, EgRow {
                                glyph: EgGlyph::Wave,
                                name: &format!("{star}{}", asset.name),
                                tag: &tag,
                                selected,
                                enabled: true,
                                nested: false,
                                progress: playing.then(|| self.factory.previewer.progress_fraction()).flatten(),
                            })
                                .help("SAMPLE", format!("{} · {} · {}. click to audition. drag onto an audio track, a drum pad or the sampler.",
                                    asset.name, pack.manifest.name, lic));
                            if let Some(path) = pack.file(&asset.path) {
                                r.dnd_set_drag_payload(LibraryItem::FactorySample(pack.manifest.id.clone(), asset.path.clone(), path));
                            }
                            r
                        }
                    };
                    if response.clicked() {
                        selected_row = Some(*row);
                    }
                }
            });
        if let Some(row) = selected_row {
            self.factory.selected = Some(row);
            let pack = row_pack(&library, row);
            let pack_id = &pack.manifest.id;
            match row {
                FactoryRow::Sound(_, a) => {
                    let asset = &pack.assets[a as usize];
                    self.start_factory_preview(&asset.id, &asset.name, pack.file(&asset.path));
                }
                FactoryRow::Instrument(_, i) => {
                    let inst = &pack.manifest.instruments[i as usize];
                    let name = format!("{} {}", pack.manifest.name, inst.name);
                    let id = instrument_id(pack_id, &inst.sfz);
                    self.start_factory_preview(&id, name.trim(), None);
                }
                FactoryRow::Kit(_, k) => {
                    let kit = &pack.manifest.kits[k as usize];
                    let name = format!("{} · {}", pack.manifest.name, kit.name);
                    let id = kit_id(pack_id, &kit.name);
                    self.start_factory_preview(&id, &name, None);
                }
            }
        }
        ui.add_space(6.0);
        self.factory_info(ui, &library);
    }

    /// Details, audition and licence of the selected factory row.
    fn factory_info(&mut self, ui: &mut egui::Ui, library: &ContentLibrary) {
        let Some(row) = self.factory.selected else {
            ui.horizontal(|ui| {
                if ui.small_button("credits & licences").clicked() {
                    self.factory.show_credits = true;
                }
                ui.label(egui::RichText::new(format!("{} sounds · index {:.0} ms",
                    library.asset_count(), self.factory.index_ms)).size(10.0).color(STUDIO_DIM));
            });
            return;
        };
        if !matches!(row, FactoryRow::Instrument(p, _) | FactoryRow::Kit(p, _) | FactoryRow::Sound(p, _) if (p as usize) < library.packs.len()) {
            self.factory.selected = None;
            return;
        }
        let pack = row_pack(library, row);
        let m = &pack.manifest;
        let frame = egui::Frame::new().fill(EG_CARBON).stroke(Stroke::new(1.0_f32, EG_LINE2))
            .inner_margin(egui::Margin::same(8)).corner_radius(3.0);
        frame.show(ui, |ui| {
            ui.set_width(ui.available_width());
            let title = match row {
                FactoryRow::Instrument(_, i) => m.instruments[i as usize].name.clone(),
                FactoryRow::Kit(_, k) => m.kits[k as usize].name.clone(),
                FactoryRow::Sound(_, a) => pack.assets[a as usize].name.clone(),
            };
            ui.label(egui::RichText::new(title).size(12.0).color(EG_BONE));
            ui.label(egui::RichText::new(format!("{} · {}", m.name, m.publisher)).size(10.0).color(STUDIO_DIM));
            if let FactoryRow::Sound(_, a) = row {
                let asset: &AssetRecord = &pack.assets[a as usize];
                // On a 1280x800 window the sample facts and waveform would push
                // the player below the panel. Keep the credits and player;
                // the waveform returns on a taller window.
                let compact_detail = ui.available_height() < 170.0;
                // Waveform of the auditioned file.
                let (rect, response) = if compact_detail {
                    (Rect::NOTHING, None)
                } else {
                    let (rect, response) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 38.0), Sense::click());
                    (rect, Some(response))
                };
                let painter = ui.painter_at(rect);
                if !compact_detail {
                    painter.rect_filled(rect, 2.0, EG_VOID);
                }
                let path = pack.file(&asset.path);
                let showing_current = self.factory.previewer.track()
                    .is_some_and(|track| track.id == asset.id);
                if let Some((_, peaks, _)) = &self.factory.previewer.peaks
                    && showing_current
                {
                    let n = peaks.len().max(1);
                    for (i, peak) in peaks.iter().enumerate() {
                        let x = rect.left() + (i as f32 + 0.5) * rect.width() / n as f32;
                        let h = (peak.min(1.0) * rect.height() * 0.48).max(0.5);
                        painter.line_segment([Pos2::new(x, rect.center().y - h), Pos2::new(x, rect.center().y + h)],
                            Stroke::new(1.0_f32, EG_EMBER.gamma_multiply(0.8)));
                    }
                    if let Some(progress) = self.factory.previewer.progress() {
                        let x = rect.left() + progress.clamp(0.0, 1.0) * rect.width();
                        painter.line_segment([Pos2::new(x, rect.top()), Pos2::new(x, rect.bottom())], Stroke::new(1.0_f32, EG_BONE));
                    }
                } else if !compact_detail {
                    painter.text(rect.center(), egui::Align2::CENTER_CENTER, "CLICK TO AUDITION", eg_mono(9.0), EG_SMOKE);
                }
                if response.is_some_and(|response| response.clicked()) {
                    self.start_factory_preview(&asset.id, &asset.name, path.clone());
                }
                let mut facts = Vec::new();
                if let Some(rate) = asset.sample_rate { facts.push(format!("{:.1} kHz", rate as f32 / 1000.0)); }
                if let Some(bits) = asset.bit_depth { facts.push(format!("{bits}-bit")); }
                if let Some(ch) = asset.channels { facts.push(if ch == 1 { "mono".into() } else { "stereo".into() }); }
                if let Some(d) = asset.duration_s { facts.push(format!("{d:.2} s")); }
                if let Some(bpm) = asset.bpm { facts.push(format!("{bpm:.0} BPM ({})", asset.bpm_source.as_deref().unwrap_or("source"))); }
                if let Some(key) = &asset.key { facts.push(key.clone()); }
                if !compact_detail {
                    ui.label(egui::RichText::new(facts.join(" · ")).font(eg_mono(9.0)).color(EG_ASH));
                    ui.label(egui::RichText::new(if asset.modified {
                        format!("modified upstream: {}", asset.processing.as_deref().unwrap_or("see pack"))
                    } else {
                        "unmodified copy of the upstream file.".into()
                    }).size(9.5).color(STUDIO_DIM));
                }
                ui.horizontal(|ui| {
                    let fav = self.factory.favourites.contains(&asset.id);
                    if ui.small_button(if fav { "★ Favourite" } else { "☆ Favourite" }).clicked() {
                        if fav { self.factory.favourites.remove(&asset.id); } else { self.factory.favourites.insert(asset.id.clone()); }
                        self.factory.save_prefs();
                    }
                    let role = self.factory.preview_item(&asset.id)
                        .map_or("no preview", |item| item.role.label());
                    ui.label(egui::RichText::new(format!("PREVIEW · {role}")).font(eg_mono(8.5)).color(STUDIO_DIM));
                });
                if let Some(error) = &self.factory.previewer.error {
                    ui.label(egui::RichText::new(error).size(9.5).color(EG_REC));
                }
            }
            if let FactoryRow::Instrument(_, i) = row {
                let inst = &m.instruments[i as usize];
                let name = format!("{} {}", m.name, inst.name);
                match RecordedCatalogue::embedded().get(&m.id, &inst.sfz) {
                    Some(patch) => {
                        ui.label(egui::RichText::new(format!("{} · {} · {:.0} MB · up to {} voices",
                            family_label(&patch.family), patch.recording_kind.replace('_', " "),
                            patch.decoded_bytes as f64 / 1e6, patch.max_voices.max(1)))
                            .font(eg_mono(9.0)).color(EG_ASH));
                        if !patch.accepted {
                            ui.label(egui::RichText::new(format!("not in REAL: {}", patch.reasons.join("; ")))
                                .size(9.5).color(EG_REC));
                        }
                    }
                    None => {
                        ui.label(egui::RichText::new("not in the recorded catalogue: shown under ALL only.")
                            .size(9.5).color(STUDIO_DIM));
                    }
                }
                let (used, limit) = self.multi_samples.budget_use();
                ui.label(egui::RichText::new(format!("INSTRUMENT MEMORY {:.0} / {:.0} MB",
                    used as f64 / 1e6, limit as f64 / 1e6)).font(eg_mono(9.0)).color(EG_ASH));
                if eg_key(ui, ("factory-load", row_index_key(row)), Vec2::new(150.0, 22.0), "LOAD ON TRACK",
                    false, EgKeyStyle::Toggle)
                    .on_hover_text("put this instrument on the selected midi track, or on a new one. undo restores the previous sound.")
                    .clicked()
                {
                    let target = self.selected_track;
                    self.load_factory_instrument(target, &m.id, &inst.sfz, name.trim());
                }
            }
            let lic = &m.license;
            let licence_line = if lic.id == "CC0-1.0" {
                "cc0: public domain. no conditions; credit is welcome.".to_string()
            } else if lic.sharealike {
                format!("{}: credit required. modified copies of the recordings must stay {}.", lic.short(), lic.short())
            } else {
                format!("{}: free to use; credit the author when you share your work.", lic.short())
            };
            ui.label(egui::RichText::new(licence_line).size(10.0).color(if lic.sharealike { EG_EMBER } else { EG_ASH }));
            ui.horizontal(|ui| {
                if ui.small_button("credits & licences").clicked() {
                    self.factory.show_credits = true;
                }
                if !m.homepage.is_empty() {
                    ui.hyperlink_to("source", &m.homepage);
                }
            });
        });
    }

    /// The Credits & Licences window.
    fn factory_credits_window(&mut self, ctx: &egui::Context) {
        if !self.factory.show_credits {
            return;
        }
        let mut open = true;
        let library = self.factory.library.clone();
        eg_window("credits & licences")
            .open(&mut open)
            .default_size(Vec2::new(620.0, 520.0))
            .vscroll(true)
            .show(ctx, |ui| {
                ui.label(egui::RichText::new("Rusty's code is GPL-3.0-or-later. The factory sounds below are separate works by \
the people named, each under its own licence. Rusty does not put any licence on the music you make.").size(11.0));
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui.button("credits for this project").on_hover_text("list the factory sounds this project uses and the credit each needs.").clicked()
                        && let Some(library) = &library
                    {
                        self.factory.credits_text = Some(project_credits(&self.project, library));
                    }
                    if let Some(text) = &self.factory.credits_text
                        && ui.button("copy").clicked()
                    {
                        ui.ctx().copy_text(text.clone());
                    }
                });
                if let Some(text) = self.factory.credits_text.as_mut() {
                    ui.add(egui::TextEdit::multiline(text).text_color(EG_BONE).desired_rows(6).desired_width(f32::INFINITY).font(eg_mono(10.0)));
                }
                ui.separator();
                let Some(library) = &library else {
                    ui.label("the factory library is still loading.");
                    return;
                };
                if library.packs.is_empty() {
                    ui.label(format!("no packs installed in {}.", library.root.display()));
                }
                for pack in &library.packs {
                    let m = &pack.manifest;
                    ui.label(egui::RichText::new(&m.name).size(13.0).color(EG_BONE));
                    ui.label(egui::RichText::new(format!("{} · {} · {} sounds · {}", m.publisher, m.license.short(),
                        m.asset_count, format_bytes(m.installed_bytes))).size(10.0).color(STUDIO_DIM));
                    ui.label(egui::RichText::new(&m.attribution).size(10.5));
                    let obligations = if m.license.id == "CC0-1.0" {
                        "no conditions. credit is voluntary."
                    } else if m.license.sharealike {
                        "credit required. if you share modified copies of these recordings, use the same licence."
                    } else {
                        "credit required when you share work that uses these sounds."
                    };
                    ui.label(egui::RichText::new(obligations).size(10.0).color(EG_ASH));
                    ui.horizontal(|ui| {
                        if !m.license.url.is_empty() {
                            ui.hyperlink_to("licence", &m.license.url);
                        }
                        if !m.homepage.is_empty() {
                            ui.hyperlink_to("source", &m.homepage);
                        }
                        ui.label(egui::RichText::new(pack.dir.display().to_string()).font(eg_mono(8.5)).color(STUDIO_DIM));
                    });
                    ui.add_space(8.0);
                }
                for (dir, error) in &library.errors {
                    ui.colored_label(EG_REC, format!("could not read {}: {error}", dir.display()));
                }
            });
        if !open {
            self.factory.show_credits = false;
        }
    }

    fn draw_multisampler_device(&mut self, ui: &mut egui::Ui, track_id: u64) {
        let Some(state) = self.project.tracks.iter().find(|t| t.id == track_id)
            .and_then(|t| t.instrument.as_ref()).and_then(|i| i.multisampler.clone()) else { return };
        let mut edited = state.clone();
        let status = state.sfz.as_ref().map(|sfz| self.multi_samples.status(sfz));
        let handle = self.instrument_key(track_id).and_then(|key| self.multi_handles.get(&key));
        let voices = handle
            .map_or(0, |h| h.active_voices.load(Ordering::Relaxed));
        if voices > 0 || matches!(status, Some(MultiStatus::Loading(..))) {
            ui.ctx().request_repaint_after(Duration::from_millis(60));
        }
        let mut changed = false;
        chassis_frame().show(ui, |ui| {
            ui.horizontal(|ui| {
                let subtitle = match &status {
                    Some(MultiStatus::Ready(set)) => format!("{} ZONES · {:.0} MB · {} VOICES", set.zones.len(),
                        set.memory_bytes as f64 / 1e6, voices),
                    Some(MultiStatus::Loading(done, total)) => format!("LOADING {done}/{total}"),
                    Some(MultiStatus::Failed(_)) => "NOT LOADED".into(),
                    None => "NO INSTRUMENT".into(),
                };
                chassis_title(ui, "MULTI-SAMPLER", &format!("{} · {subtitle}", state.name.to_uppercase()), voices > 0);
            });
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                changed |= chassis_knob(ui, "ms-gain", "GAIN", &mut edited.gain, 0.0..=2.0, 1.0,
                    |v| format!("{:+.1} dB", 20.0 * v.max(1e-4).log10()), "output level.");
                changed |= chassis_knob(ui, "ms-tune", "TUNE", &mut edited.tune_st, -24.0..=24.0, 0.0,
                    |v| format!("{v:+.0} ST"), "transpose the whole instrument in semitones.");
                changed |= chassis_knob(ui, "ms-rel", "RELEASE", &mut edited.release_scale, 0.1..=4.0, 1.0,
                    |v| format!("×{v:.2}"), "scale every zone's release time.");
                changed |= chassis_knob(ui, "ms-vel", "VELOCITY", &mut edited.velocity_sens, 0.0..=1.0, 1.0,
                    |v| format!("{:.0}%", v * 100.0), "how much key velocity changes the level (the instrument's own layers still switch by velocity).");
            });
            match &status {
                Some(MultiStatus::Ready(set)) => {
                    if !set.missing.is_empty() {
                        ui.colored_label(EG_REC, format!("{} samples could not be read; their zones are silent.", set.missing.len()));
                    }
                    if set.unsupported.is_empty() {
                        ui.label(egui::RichText::new("every sfz feature this instrument uses is supported.").size(10.0).color(EG_CHASSIS_INK));
                    } else {
                        let list = set.unsupported.keys().take(12).cloned().collect::<Vec<_>>().join(", ");
                        ui.label(egui::RichText::new(format!("ignored sfz features: {list}")).size(10.0).color(CHASSIS_DIM))
                            .on_hover_text("rusty plays the zones, velocity layers, round robins, release samples, pedal, loops and choke groups. these extra opcodes are not played yet.");
                    }
                    for note in &set.approximations {
                        ui.label(egui::RichText::new(note).size(10.0).color(CHASSIS_DIM));
                    }
                }
                Some(MultiStatus::Failed(error)) => {
                    ui.colored_label(EG_REC, format!("could not load: {error}"));
                    let missing = match (&state.sfz, &self.factory.library) {
                        (Some(SampleRef::Content { pack, path }), Some(library)) if library.pack(pack).is_none() => {
                            Some(missing_pack_notice(pack, path))
                        }
                        _ => None,
                    };
                    let advice = missing.unwrap_or_else(|| "install or repair the pack with tools/content/rusty_content.py, then reopen the project.".into());
                    ui.label(egui::RichText::new(advice).size(10.0).color(CHASSIS_DIM));
                }
                _ => {}
            }
            if let Some(SampleRef::Content { pack, .. }) = &state.sfz
                && let Some(library) = &self.factory.library
                && let Some(installed) = library.pack(pack)
            {
                ui.label(egui::RichText::new(format!("{} · {}", installed.manifest.attribution, installed.manifest.license.short()))
                    .size(9.5).color(CHASSIS_DIM));
            }
        });
        if changed {
            if let Some(handle) = handle {
                handle.set(&edited);
            }
            if let Some(instrument) = self.project.track_mut(track_id).and_then(|t| t.instrument.as_mut()) {
                instrument.multisampler = Some(edited);
            }
            self.dirty = true;
        }
    }
}

/// Build the MULTI-SAMPLER source for a graph node (studio_instrument_sources.rs).
fn build_multisampler_source(
    cache: &mut MultiSampleCache,
    handles: &mut HashMap<InstrumentKey, MultiSamplerHandle>,
    sample_rate: u32,
    key: InstrumentKey,
    state: &MultiSamplerState,
    wait: bool,
) -> Option<Source> {
    let set = cache.get(state.sfz.as_ref()?, wait)?;
    let handle = handles
        .entry(key)
        .or_insert_with(|| MultiSamplerShared::new(state))
        .clone();
    handle.set(state);
    Some(Source::SoundFont {
        instrument: Box::new(MultiSamplerInstrument::new(sample_rate, set, handle)),
    })
}

#[cfg(test)]
mod factory_tests {
    use super::*;
    use daw_core::content::{InstrumentDef, KitDef, KitPadDef};

    #[test]
    fn library_sample_async_decode_failure_reaches_the_status() {
        let ctx = eg_test_context();
        let mut studio = Studio::with_sample_rate(44_100);
        let path = PathBuf::from("/tmp/broken-preview.wav");
        studio.library_selected = Some(format!("sample:{}", path.display()));
        let (send, receive) = mpsc::channel();
        studio.factory.previewer.loading = Some((path, receive));
        send.send(Err("invalid WAV".into())).unwrap();
        studio.poll_factory(&ctx);
        assert!(studio.status.contains("preview unavailable: invalid WAV"), "{}", studio.status);
    }

    #[test]
    fn double_clicking_factory_rows_never_changes_the_project() {
        use egui::{Event, PointerButton, RawInput};
        let ctx = eg_test_context();
        install_midnight_ember_theme(&ctx);
        let mut studio = Studio::with_sample_rate(44_100);
        studio.factory.kind = FactoryKind::All;
        studio.factory.library = Some(Arc::new(ContentLibrary {
            root: PathBuf::from("/test"),
            packs: vec![InstalledPack {
                dir: PathBuf::from("/test/p"),
                manifest: daw_core::content::PackManifest {
                    id: "p".into(), name: "Fixture".into(),
                    instruments: vec![InstrumentDef { name: "Test Piano".into(), sfz: "p.sfz".into(), family: "Keys".into(), preview_role: String::new() }],
                    kits: vec![KitDef { name: "Test Kit".into(), pads: vec![], mapping: String::new(), preview_role: String::new() }],
                    ..Default::default()
                },
                assets: vec![AssetRecord { id: "p:s".into(), name: "Test Sample".into(), path: "s.wav".into(), kind: "one-shot".into(), ..Default::default() }],
            }],
            errors: vec![],
        }));
        let before = studio.project.clone();
        let mut time = 0.0;
        for (label, expected) in [("Test Piano", FactoryRow::Instrument(0, 0)),
            ("Test Kit", FactoryRow::Kit(0, 0)), ("Test Sample", FactoryRow::Sound(0, 0))] {
            let mut frame = |events: Vec<Event>| {
                time += 0.05;
                ctx.run(RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(700.0, 900.0))),
                    time: Some(time), events, ..Default::default()
                }, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| studio.factory_browser(ui, ""));
                })
            };
            let output = frame(vec![]);
            let pos = output.shapes.iter().find_map(|shape| match &shape.shape {
                egui::epaint::Shape::Text(text) if text.galley.text() == label => Some(text.pos + Vec2::new(4.0, 5.0)),
                _ => None,
            }).unwrap_or_else(|| panic!("missing factory row {label}"));
            let _ = frame(vec![Event::PointerMoved(pos)]);
            for _ in 0..2 {
                let _ = frame(vec![Event::PointerButton { pos, button: PointerButton::Primary, pressed: true, modifiers: Default::default() }]);
                let _ = frame(vec![Event::PointerButton { pos, button: PointerButton::Primary, pressed: false, modifiers: Default::default() }]);
            }
            assert_eq!(studio.factory.selected, Some(expected), "click must select {label}");
            assert_eq!(studio.project, before, "double-clicking {label} must not insert content");
        }
    }

    #[test]
    fn a_preview_click_never_edits_the_project_or_compiles_a_graph() {
        let creation = eframe::CreationContext::_new_kittest(egui::Context::default());
        let mut studio = Studio::new(&creation, None);
        let before = studio.project.clone();
        let revision = studio.history.revision();
        let compiles = studio.graph_compiles;
        let dirty = studio.dirty;
        studio.start_native_preview(daw_engine::NativeKind::Poly, 0);
        assert_eq!(studio.project, before);
        assert_eq!(studio.history.revision(), revision, "no undo step");
        assert_eq!(studio.graph_compiles, compiles, "no graph rebuild");
        assert_eq!(studio.dirty, dirty, "no dirty project");
        assert!(studio.status.contains("no preview"), "{}", studio.status);
        assert!(studio.factory.previewer.error.is_some());
    }

    #[test]
    fn preview_transport_keeps_its_item_stops_at_zero_and_loops_on_request() {
        let mut previewer = SamplePreviewer::default();
        let path = PathBuf::from("preview.ogg");
        previewer.track = Some(PreviewTrack {
            id: "native:rusty-syn-1:Mono Glide".into(),
            name: "SYN-1 · Mono Glide".into(),
            path: path.clone(),
        });
        previewer.peaks = Some((path, Arc::from(vec![0.1_f32; 100]), 100));
        previewer.shared.playback.lock().unwrap().position = 40;
        assert_eq!(previewer.progress_fraction(), Some(0.4));
        previewer.set_loop(true);
        assert!(previewer.loop_enabled());
        previewer.stop();
        assert_eq!(previewer.shared.playback.lock().unwrap().position, 0);
        assert!(!previewer.is_playing());
        assert!(previewer.track().is_some(), "STOP keeps the item named for PLAY");
    }

    #[test]
    fn stopping_wins_over_an_in_flight_preview_callback() {
        let previewer = SamplePreviewer::default();
        let shared = &previewer.shared;
        // Hold the same guard a callback takes while it renders a block.
        let mut in_flight = shared.playback.lock().unwrap();
        in_flight.playing = true;
        in_flight.frames = Some(Arc::from([StereoFrame { left: 1.0, right: 1.0 }; 8]));
        let (stopping, started) = mpsc::channel();
        let (stopped, done) = mpsc::channel();
        std::thread::scope(|scope| {
            scope.spawn(move || {
                stopping.send(()).unwrap();
                shared.stop();
                stopped.send(()).unwrap();
            });
            started.recv().unwrap();
            let completed_before_callback = done.recv_timeout(Duration::from_millis(50));
            in_flight.position = 4;
            in_flight.playing = true;
            drop(in_flight);
            assert_eq!(completed_before_callback, Err(mpsc::RecvTimeoutError::Timeout));
            done.recv().unwrap();
        });
        let mut output = [1.0; 4];
        shared.render(&mut output, 2);
        assert_eq!(output, [0.0; 4]);
        assert_eq!(shared.playback.lock().unwrap().position, 0);
        assert!(!previewer.is_playing());
    }

    #[test]
    fn escape_cancels_a_preview_even_when_its_decode_is_ready() {
        let ctx = eg_test_context();
        let mut studio = Studio::with_sample_rate(44_100);
        let (send, receive) = mpsc::channel();
        studio.factory.previewer.loading = Some((PathBuf::from("preview.ogg"), receive));
        send.send(Ok(Arc::from([StereoFrame { left: 1.0, right: 1.0 }]))).unwrap();
        let _ = ctx.run(egui::RawInput {
            events: vec![egui::Event::Key {
                key: egui::Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
            ..Default::default()
        }, |ctx| studio.poll_factory(ctx));
        assert!(!studio.factory.previewer.is_active());
        assert_eq!(studio.status, "preview stopped");
    }

    #[test]
    fn preview_block_stops_at_the_end_and_wraps_only_when_looping() {
        let frames = [
            StereoFrame { left: 1.0, right: 2.0 },
            StereoFrame { left: 3.0, right: 4.0 },
        ];
        let mut position = 0;
        let mut data = [0.0_f32; 8];
        assert!(!fill_preview_block(&mut data, 2, &frames, 0.5, false, &mut position));
        assert_eq!(position, 2);
        assert_eq!(data, [0.5, 1.0, 1.5, 2.0, 0.0, 0.0, 0.0, 0.0]);
        let mut position = 0;
        let mut data = [0.0_f32; 8];
        assert!(fill_preview_block(&mut data, 2, &frames, 0.5, true, &mut position));
        assert_eq!(position, 2, "two full loops leave the cursor at the loop end");
        assert_eq!(data, [0.5, 1.0, 1.5, 2.0, 0.5, 1.0, 1.5, 2.0]);
        let mut position = 0;
        let mut mono = [0.0_f32; 4];
        assert!(fill_preview_block(&mut mono, 1, &frames, 1.0, true, &mut position));
        assert_eq!(mono, [1.0, 3.0, 1.0, 3.0]);
        let mut position = 0;
        let mut empty = [0.0_f32; 2];
        assert!(!fill_preview_block(&mut empty, 2, &[], 1.0, true, &mut position));
    }

    #[test]
    fn a_missing_preview_is_reported_without_fake_player_state() {
        let creation = eframe::CreationContext::_new_kittest(egui::Context::default());
        let mut studio = Studio::new(&creation, None);
        studio.start_factory_preview("missing:id", "missing sound", None);
        assert!(studio.factory.previewer.track().is_none());
        assert!(!studio.factory.previewer.is_playing());
        assert!(studio.factory.previewer.error.as_deref().unwrap_or_default().contains("no preview generated"));
        assert!(studio.status.contains("no preview for missing sound"));
    }

    #[test]
    fn content_kits_fill_gm_pads_and_keep_chokes() {
        let kit = KitDef {
            name: "Test".into(),
            pads: vec![
                KitPadDef { note: 36, path: "k.wav".into(), role: "kick".into(), choke: None },
                KitPadDef { note: 42, path: "ch.wav".into(), role: "closed hat".into(), choke: Some(1) },
                KitPadDef { note: 70, path: "x.wav".into(), role: "perc".into(), choke: None },
            ],
            mapping: String::new(),
            preview_role: String::new(),
        };
        let rack = drum_rack_from_content_kit("pack", &kit);
        assert_eq!(rack.pads[0].sample, Some(SampleRef::Content { pack: "pack".into(), path: "k.wav".into() }));
        assert_eq!(rack.pads[6].choke, Some(1));
        assert!(rack.pads.iter().any(|p| p.sample == Some(SampleRef::Content { pack: "pack".into(), path: "x.wav".into() })),
            "a note outside the pads still gets a pad");
    }

    #[test]
    fn licence_filter_separates_families() {
        assert!(FactoryLicence::Cc0.accepts("CC0-1.0"));
        assert!(FactoryLicence::By.accepts("CC-BY-4.0"));
        assert!(!FactoryLicence::By.accepts("CC-BY-SA-3.0"));
        assert!(FactoryLicence::BySa.accepts("CC-BY-SA-3.0"));
    }

    #[test]
    fn search_over_twenty_thousand_sounds_is_fast() {
        let assets: Vec<AssetRecord> = (0..20_000)
            .map(|i| AssetRecord {
                id: format!("p:{i}"),
                path: format!("Drums/kick-{i}.wav"),
                name: format!("Kick {i}"),
                kind: if i % 3 == 0 { "loop".into() } else { "one-shot".into() },
                family: "Drums".into(),
                tags: vec!["kick".into(), "punchy".into()],
                ..Default::default()
            })
            .collect();
        let library = ContentLibrary {
            root: PathBuf::from("/c"),
            packs: vec![InstalledPack {
                dir: PathBuf::from("/c/p"),
                manifest: daw_core::content::PackManifest { id: "p".into(), name: "P".into(), ..Default::default() },
                assets,
            }],
            errors: Vec::new(),
        };
        let mut ui = FactoryUi { library: Some(Arc::new(library)), ..FactoryUi { kind: FactoryKind::All, ..FactoryUi::default() } };
        let started = std::time::Instant::now();
        ui.refresh_rows("kick 19");
        let elapsed = started.elapsed();
        let expected = (0..20_000).filter(|i| i.to_string().contains("19")).count();
        assert_eq!(ui.rows.len(), expected);
        ui.kind = FactoryKind::Loops;
        ui.refresh_rows("");
        assert_eq!(ui.rows.len(), 6_667);
        assert!(elapsed < Duration::from_millis(250), "search took {elapsed:?}");
    }

    #[test]
    fn project_credits_name_each_pack_and_sharealike() {
        let mut project = Project::new("t", Tempo::from_bpm(120.0).unwrap());
        let mut track = Track::new(1, "Kit", TrackKind::Midi);
        let mut rack = DrumRackState::default();
        rack.pads[0].sample = Some(SampleRef::Content { pack: "sa".into(), path: "k.wav".into() });
        track.instrument = Some(BuiltinInstrument::drum_rack(rack));
        project.tracks.push(track);
        let library = ContentLibrary {
            root: PathBuf::from("/c"),
            packs: vec![InstalledPack {
                dir: PathBuf::from("/c/sa"),
                manifest: daw_core::content::PackManifest {
                    id: "sa".into(),
                    name: "Share Kit".into(),
                    attribution: "Share Kit by Someone, CC BY-SA 3.0.".into(),
                    license: daw_core::content::PackLicense { id: "CC-BY-SA-3.0".into(), sharealike: true, attribution_required: true, url: String::new() },
                    ..Default::default()
                },
                assets: Vec::new(),
            }],
            errors: Vec::new(),
        };
        let text = project_credits(&project, &library);
        assert!(text.contains("Share Kit by Someone"), "{text}");
        assert!(text.contains("ShareAlike"), "{text}");
    }

    // ---------------------------------------------------------- 400-B load budget

    fn wav_bytes(frames: usize) -> Vec<u8> {
        let data = (frames * 2) as u32;
        let mut out = Vec::new();
        out.extend(b"RIFF");
        out.extend((36 + data).to_le_bytes());
        out.extend(b"WAVEfmt ");
        out.extend(16u32.to_le_bytes());
        out.extend(1u16.to_le_bytes());
        out.extend(1u16.to_le_bytes());
        out.extend(44_100u32.to_le_bytes());
        out.extend(88_200u32.to_le_bytes());
        out.extend(2u16.to_le_bytes());
        out.extend(16u16.to_le_bytes());
        out.extend(b"data");
        out.extend(data.to_le_bytes());
        out.extend((0..frames).flat_map(|i| (((i % 50) as i16 - 25) * 300).to_le_bytes()));
        out
    }

    /// A one-sample instrument whose decoded size is exactly 1000 bytes.
    fn fixture_instrument(dir: &Path, name: &str) -> SampleRef {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join(format!("{name}.wav")), wav_bytes(500)).unwrap();
        let sfz = dir.join(format!("{name}.sfz"));
        std::fs::write(&sfz, format!("<region> sample={name}.wav key=60\n")).unwrap();
        SampleRef::File { path: sfz }
    }

    fn fixture_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("rusty-400b-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn settle_all(cache: &mut MultiSampleCache) {
        while cache.slots.values().any(|s| matches!(s, MultiSlot::Queued | MultiSlot::Loading(..))) {
            cache.wait_loading();
        }
    }

    #[test]
    fn over_budget_load_fails_before_decoding_and_holds_no_memory() {
        let dir = fixture_dir("over");
        let big = fixture_instrument(&dir, "big");
        let mut cache = MultiSampleCache::with_budget(LoadBudget::new(500));
        assert!(cache.get(&big, true).is_none());
        let MultiStatus::Failed(error) = cache.status(&big) else { panic!("expected failure") };
        assert!(error.contains("nothing was loaded"), "{error}");
        assert_eq!(cache.budget_use().0, 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn aggregate_over_budget_refuses_the_second_and_keeps_the_first_playing() {
        let dir = fixture_dir("aggregate");
        let (a, b) = (fixture_instrument(&dir, "a"), fixture_instrument(&dir, "b"));
        let mut cache = MultiSampleCache::with_budget(LoadBudget::new(1500));
        assert!(cache.get(&a, true).is_some());
        assert_eq!(cache.budget_use().0, 1000, "the estimate is replaced by the measured size");
        assert!(cache.get(&b, true).is_none());
        assert!(matches!(cache.status(&b), MultiStatus::Failed(_)));
        assert!(matches!(cache.status(&a), MultiStatus::Ready(_)), "an active set is never evicted");
        assert_eq!(cache.budget_use().0, 1000);
        // Freeing the first makes room for the second.
        cache.retain(&[]);
        assert_eq!(cache.budget_use().0, 0);
        assert!(cache.get(&b, true).is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn loads_run_one_at_a_time_in_request_order() {
        let dir = fixture_dir("serial");
        let (a, b) = (fixture_instrument(&dir, "a"), fixture_instrument(&dir, "b"));
        let mut cache = MultiSampleCache::with_budget(LoadBudget::new(1 << 20));
        cache.request(&a);
        cache.request(&b);
        let loading = cache.slots.values().filter(|s| matches!(s, MultiSlot::Loading(..))).count();
        assert_eq!(loading, 1);
        assert!(matches!(cache.slots.get(&b), Some(MultiSlot::Queued)));
        settle_all(&mut cache);
        assert!(matches!(cache.status(&a), MultiStatus::Ready(_)));
        assert!(matches!(cache.status(&b), MultiStatus::Ready(_)));
        assert_eq!(cache.budget_use().0, 2000);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_choice_that_is_dropped_never_lands_and_frees_its_reservation() {
        let dir = fixture_dir("stale");
        let (a, b) = (fixture_instrument(&dir, "a"), fixture_instrument(&dir, "b"));
        let mut cache = MultiSampleCache::with_budget(LoadBudget::new(1 << 20));
        cache.request(&a);
        cache.request(&b);
        cache.retain(std::slice::from_ref(&b)); // the track moved on from a while it decodes
        settle_all(&mut cache);
        assert!(!cache.slots.contains_key(&a), "the stale result is discarded");
        assert!(matches!(cache.status(&b), MultiStatus::Ready(_)));
        assert_eq!(cache.budget_use().0, 1000);
        let c = fixture_instrument(&dir, "c");
        let d = fixture_instrument(&dir, "d");
        cache.request(&c); // starts decoding at once
        cache.request(&d); // waits behind it
        cache.retain(std::slice::from_ref(&b));
        assert!(!cache.slots.contains_key(&d), "a queued request that is dropped never starts");
        settle_all(&mut cache);
        assert!(!cache.slots.contains_key(&c), "the running one is discarded on arrival");
        assert_eq!(cache.budget_use().0, 1000);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_failed_load_releases_its_reservation() {
        let missing = SampleRef::File { path: PathBuf::from("/nonexistent/rusty-400b/none.sfz") };
        let mut cache = MultiSampleCache::with_budget(LoadBudget::new(1 << 20));
        assert!(cache.get(&missing, true).is_none());
        assert!(matches!(cache.status(&missing), MultiStatus::Failed(_)));
        assert_eq!(cache.budget_use().0, 0);
    }

    fn library_with(instruments: Vec<(&str, &str, &str)>) -> ContentLibrary {
        let mut by_pack: Vec<(String, Vec<InstrumentDef>)> = Vec::new();
        for (pack, name, sfz) in instruments {
            let def = InstrumentDef { name: name.into(), sfz: sfz.into(), family: "Piano".into(), preview_role: String::new() };
            match by_pack.iter_mut().find(|(id, _)| id == pack) {
                Some((_, list)) => list.push(def),
                None => by_pack.push((pack.into(), vec![def])),
            }
        }
        ContentLibrary {
            root: PathBuf::from("/c"),
            packs: by_pack.into_iter().map(|(id, instruments)| InstalledPack {
                dir: PathBuf::from(format!("/c/{id}")),
                manifest: daw_core::content::PackManifest { id: id.clone(), name: id, instruments, ..Default::default() },
                assets: Vec::new(),
            }).collect(),
            errors: Vec::new(),
        }
    }

    #[test]
    fn real_mode_lists_only_accepted_catalogued_patches_and_filters_by_family() {
        let rejected = RecordedCatalogue::embedded().patches().iter().find(|p| !p.accepted).expect("a rejected patch");
        let library = library_with(vec![
            ("ganjo", "ganjo", "ganjo.sfz"),
            ("ganjo", "not catalogued", "other.sfz"),
            (rejected.pack_id.as_str(), "rejected", rejected.sfz_path.as_str()),
        ]);
        let mut ui = FactoryUi { library: Some(Arc::new(library)), ..FactoryUi::default() };
        assert_eq!(ui.kind, FactoryKind::Real, "the flagship browser opens on REAL");
        ui.refresh_rows("");
        assert_eq!(ui.rows.len(), 1, "{:?}", ui.rows);
        ui.family = Some("guitars".into());
        ui.refresh_rows("");
        assert_eq!(ui.rows.len(), 1);
        ui.family = Some("brass".into());
        ui.refresh_rows("");
        assert!(ui.rows.is_empty());
        ui.family = None;
        ui.kind = FactoryKind::All;
        ui.refresh_rows("");
        assert!(ui.rows.len() > 1, "ALL still shows what the catalogue does not list");
    }

    #[test]
    fn loading_a_real_patch_is_one_undoable_assignment() {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project.tracks.push(Track::new(1, "Keys", TrackKind::Midi));
        studio.selected_track = Some(1);
        let selection = studio.editor_selection();
        studio.history.observe(&mut studio.project, selection, false);
        let before = studio.project.clone();
        studio.load_factory_instrument(Some(1), "ganjo", "ganjo.sfz", "Ganjo");
        let after = studio.project.clone();
        let selection = studio.editor_selection();
        studio.history.observe(&mut studio.project, selection, false);
        studio.history_step(false);
        assert_eq!(studio.project, before, "one undo restores the previous instrument");
        studio.history_step(true);
        assert_eq!(studio.project, after, "redo brings the patch back");
        let loaded = studio.project.track_mut(1).and_then(|t| t.instrument.clone()).and_then(|i| i.multisampler);
        let state = loaded.expect("a MULTI-SAMPLER was assigned");
        assert_eq!(state.sfz, Some(SampleRef::Content { pack: "ganjo".into(), path: "ganjo.sfz".into() }));
        assert_eq!(state.name, "Ganjo");
    }

    #[test]
    fn a_missing_pack_names_the_pack_size_and_install_command() {
        let notice = missing_pack_notice("ganjo", "ganjo.sfz");
        assert!(notice.contains("\"ganjo\" is not installed"), "{notice}");
        assert!(notice.contains("MB of audio"), "{notice}");
        assert!(notice.contains("rusty_content.py build ganjo"), "{notice}");
        assert!(!missing_pack_notice("unknown-pack", "x.sfz").contains("MB of audio"));
    }
}
