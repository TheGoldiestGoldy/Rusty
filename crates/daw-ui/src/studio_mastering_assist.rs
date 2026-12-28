// SPDX-License-Identifier: GPL-3.0-or-later
//! Session-only state for the guided mastering pass: generation tokens,
//! input fingerprints, cancellation and stale-result refusal. Nothing here is
//! saved in the project, and no reference path or audio is retained.

use super::studio_mastering_scan::{ScanPassage, assist_fingerprint, project_bar_edges};
use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum AssistPhase {
    Idle,
    Analyzing,
    Ready,
    Stale,
}

pub(super) struct AssistJob {
    pub(super) generation: u64,
    pub(super) fingerprint: u64,
    pub(super) cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

/// Captured project and loaded sources for one native Arrangement scan.
struct CapturedScanInputs {
    project: Project,
    project_path: Option<PathBuf>,
    rate: u32,
    media_budget_mb: usize,
    media: HashMap<PathBuf, Arc<AudioAsset>>,
    native: HashMap<SampleRef, NativeSample>,
    multi: HashMap<SampleRef, Arc<MultiSampleSet>>,
    banks: HashMap<String, SoundFontBank>,
}

impl Studio {
    fn mastering_scan_sources_match(&self, captured: &CapturedScanInputs) -> bool {
        self.sample_rate == captured.rate
            && self.view == View::Arrangement
            && self.project_path == captured.project_path
            && captured.media.iter().all(|(path, asset)| {
                self.media.get(path).is_some_and(|media| Arc::ptr_eq(&media.asset, asset))
            })
            && (captured.native.is_empty() || self.native_samples.rate == captured.rate)
            && captured.native.iter().all(|(sample, previous)| {
                matches!(self.native_samples.slots.get(sample),
                    Some(NativeSampleSlot::Ready(now)) if Arc::ptr_eq(&now.frames, &previous.frames))
            })
            && captured.multi.iter().all(|(sample, previous)| {
                matches!(self.multi_samples.slots.get(sample),
                    Some(MultiSlot::Ready(now)) if Arc::ptr_eq(now, previous))
            })
            && captured.banks.iter().all(|(name, previous)| {
                self.soundfont_library.loaded().get(name)
                    .is_some_and(|now| Arc::ptr_eq(now, previous))
            })
    }

    fn capture_scan_inputs(&self, rate: u32) -> Result<ValidatedScanInputs, String> {
        if self.view != View::Arrangement {
            return Err("analyse from the Arrangement view".into());
        }
        let unsupported = self
            .project
            .tracks
            .iter()
            .filter(|track| track.frozen.is_none())
            .any(|track| {
                let mut rack_plugin = false;
                for rack in &track.racks {
                    rack.visit_plugins(&mut |insert, _| rack_plugin |= insert.enabled);
                }
                rack_plugin
                    || track.live_inserts.iter().any(|insert| insert.enabled)
                    || track.midi_out.is_some()
                    || Self::track_uses_spatial_insert(track)
            });
        if unsupported || Self::audio_uses_spatial_insert(&self.project.master.effects) {
            return Err("offline analysis needs native playback without external instruments, plug-ins or spatial devices".into());
        }
        if rate != self.sample_rate {
            return Err("analysis sample rate changed".into());
        }
        let paths = self
            .project
            .tracks
            .iter()
            .filter(|track| track.frozen.is_none())
            .flat_map(|track| track.playback_clips(false))
            .filter_map(|clip| match &clip.kind {
                ClipKind::Audio(audio) => Some(audio.source.clone()),
                _ => None,
            })
            .chain(self.project.tracks.iter().filter_map(|track| {
                track
                    .frozen
                    .as_ref()
                    .map(|frozen| self.frozen_media_path(frozen))
            }));
        let mut media = HashMap::new();
        for path in paths {
            let prepared = self
                .media
                .get(&path)
                .filter(|prepared| prepared.asset.id().sample_rate.get() == rate)
                .ok_or_else(|| "a required audio clip or frozen track is not ready".to_string())?;
            media.insert(path, Arc::clone(&prepared.asset));
        }
        if self.native_samples.rate != rate && !project_native_samples(&self.project).is_empty() {
            return Err("native samples are not ready at the analysis rate".into());
        }
        let mut native = HashMap::new();
        for sample in project_native_samples(&self.project) {
            match self.native_samples.slots.get(&sample) {
                Some(NativeSampleSlot::Ready(value)) => {
                    native.insert(sample, value.clone());
                }
                _ => return Err("a required native sample is not ready".into()),
            }
        }
        let mut multi = HashMap::new();
        for sample in project_multisamplers(&self.project) {
            match self.multi_samples.slots.get(&sample) {
                Some(MultiSlot::Ready(value))
                    if value.missing.is_empty() && value.unsupported.is_empty() =>
                {
                    multi.insert(sample, Arc::clone(value));
                }
                _ => return Err("a required multisample is not ready".into()),
            }
        }
        let banks = self
            .soundfont_library
            .snapshot_required(&self.project_soundfont_banks())?;
        Ok(ValidatedScanInputs(CapturedScanInputs {
            project: self.project.clone(),
            project_path: self.project_path.clone(),
            rate,
            media_budget_mb: self.settings.media_budget_mb,
            media,
            native,
            multi,
            banks,
        }))
    }
}

/// One captured native Arrangement render input, shared by scan and verification.
struct ValidatedScanInputs(CapturedScanInputs);

impl ValidatedScanInputs {
    fn scan_edges(&self, passage: ScanPassage) -> Option<Vec<u64>> {
        let project = &self.0.project;
        project_bar_edges(project, passage.rate, passage.start, passage.frames)
    }

    fn render(
        &self,
        passage: ScanPassage,
        candidate: Option<(MasteringRecipe, &[f32])>,
        cancel: &std::sync::atomic::AtomicBool,
        progress: impl FnMut(f32),
    ) -> Result<daw_core::mastering_assist::Measurements, String> {
        let (mut compiled, schedule, ids) = self.build_render(passage, candidate, cancel)?;
        let mut pass = daw_engine::mastering_analysis::MeasurePass::new(
            passage.rate,
            passage.song_frames,
            passage.region,
        );
        pass.monitor_candidate(ids, &mut compiled.graph);
        measure_render(
            compiled,
            &schedule,
            passage.start,
            passage.frames,
            cancel,
            &mut pass,
            progress,
        )?;
        Ok(pass.finish())
    }

    /// Capture the same bounded excerpt from the unchanged and candidate graphs.
    /// The caller must pass the exact candidate vector that already verified.
    fn audition_pcm(
        &self,
        mut passage: ScanPassage,
        recipe: MasteringRecipe,
        values: &[f32],
        cancel: &std::sync::atomic::AtomicBool,
    ) -> Result<(AuditionFrames, [f32; 2]), String> {
        use daw_engine::mastering_analysis::AUDITION_SECONDS;
        passage.frames = passage
            .frames
            .min(u64::from(passage.rate) * AUDITION_SECONDS);
        let render = |candidate| {
            let (compiled, schedule, _) = self.build_render(passage, candidate, cancel)?;
            let mut measure = daw_engine::mastering_analysis::MeasurePass::new(
                passage.rate,
                passage.song_frames,
                true,
            );
            let mut frames = Vec::with_capacity(passage.frames as usize);
            stream_export(
                compiled,
                &schedule,
                passage.start,
                passage.frames,
                true,
                |samples| {
                    if cancel.load(std::sync::atomic::Ordering::Relaxed) {
                        return Err(ASSIST_CANCELLED.into());
                    }
                    if samples.iter().any(|sample| !sample.is_finite()) {
                        return Err("audition contains unusable audio samples".into());
                    }
                    measure.push(samples);
                    frames.extend(samples.chunks_exact(2).map(|pair| StereoFrame {
                        left: pair[0],
                        right: pair[1],
                    }));
                    Ok(())
                },
            )?;
            let loudness = measure
                .finish()
                .integrated_lufs
                .filter(|lufs| lufs.is_finite())
                .ok_or("audition needs measurable sound in both excerpts")?;
            Ok::<_, String>((frames, loudness))
        };
        let (before, before_lufs) = render(None)?;
        let (after, after_lufs) = render(Some((recipe, values)))?;
        if cancel.load(std::sync::atomic::Ordering::Relaxed)
            || before.len() as u64 != passage.frames
            || after.len() as u64 != passage.frames
        {
            return Err("audition did not capture the complete excerpt".into());
        }
        let (before_trim, after_trim) =
            daw_core::mastering_assist::match_trims_db(before_lufs, after_lufs);
        Ok(([before.into(), after.into()], [before_trim, after_trim]))
    }

    fn build_render(
        &self,
        passage: ScanPassage,
        candidate: Option<(MasteringRecipe, &[f32])>,
        cancel: &std::sync::atomic::AtomicBool,
    ) -> Result<(PluginExportGraph, ArrangementSchedule, Vec<u64>), String> {
        if cancel.load(std::sync::atomic::Ordering::Relaxed) {
            return Err(ASSIST_CANCELLED.into());
        }
        let captured = &self.0;
        if passage.rate != captured.rate || passage.frames == 0 {
            return Err("scan passage no longer matches captured inputs".into());
        }
        let mut project = captured.project.clone();
        let ids = if let Some((recipe, values)) = candidate {
            insert_assist_recipe(&mut project, recipe, values)?.module_ids
        } else {
            Vec::new()
        };
        let mut offline =
            Studio::with_native_offline_project(captured.rate, project, captured.media_budget_mb);
        offline.project_path = captured.project_path.clone();
        for (path, asset) in &captured.media {
            offline
                .media
                .insert(path.clone(), Studio::prepare_audio_asset(Arc::clone(asset)));
        }
        offline.native_samples.rate = captured.rate;
        for (sample, value) in &captured.native {
            offline
                .native_samples
                .slots
                .insert(sample.clone(), NativeSampleSlot::Ready(value.clone()));
        }
        for (sample, value) in &captured.multi {
            offline
                .multi_samples
                .slots
                .insert(sample.clone(), MultiSlot::Ready(Arc::clone(value)));
        }
        offline
            .soundfont_library
            .restore_snapshot(captured.banks.clone());
        if cancel.load(std::sync::atomic::Ordering::Relaxed) {
            return Err(ASSIST_CANCELLED.into());
        }
        let compiled = offline.compiled_plugin_export_graph()?;
        let schedule = offline.arrangement_schedule_with_routes(&offline.offline_routes);
        Ok((compiled, schedule, ids))
    }
}

/// The bar scan beside an assist pass; `None` when no scan was run.
type BarScan = Option<Result<daw_engine::mix_scan::Report, daw_engine::mix_scan::Stopped>>;

impl ValidatedScanInputs {
    /// `render`, plus the bar scan from the same pass. A scan needs two edges.
    fn render_with_scan(
        &self,
        passage: ScanPassage,
        cancel: &std::sync::atomic::AtomicBool,
        progress: impl FnMut(f32),
        (edges, key): (&[u64], daw_core::mix_plan::ScanKey),
    ) -> (
        Result<daw_core::mastering_assist::Measurements, String>,
        BarScan,
    ) {
        if edges.len() < 2 {
            let result = self.render(passage, None, cancel, progress);
            let stopped = if cancel.load(std::sync::atomic::Ordering::Relaxed) {
                daw_engine::mix_scan::Stopped::Cancelled
            } else {
                daw_engine::mix_scan::Stopped::Range
            };
            return (result, Some(Err(stopped)));
        }
        let (mut compiled, schedule, ids) = match self.build_render(passage, None, cancel) {
            Ok(built) => built,
            Err(why) => return (Err(why), None),
        };
        let mut pass = daw_engine::mastering_analysis::MeasurePass::new(
            passage.rate,
            passage.song_frames,
            passage.region,
        );
        pass.monitor_candidate(ids, &mut compiled.graph);
        let (rendered, scan) = measure_render_with_scan(
            compiled,
            &schedule,
            (passage.start, passage.frames),
            cancel,
            &mut pass,
            progress,
            (edges, key),
        );
        (rendered.map(|()| pass.finish()), Some(scan))
    }
}

fn spawn_detached_assist_worker(
    captured: Arc<ValidatedScanInputs>,
    passage: ScanPassage,
    cancel: Arc<std::sync::atomic::AtomicBool>,
    (edges, key): (Vec<u64>, daw_core::mix_plan::ScanKey),
) -> std::sync::mpsc::Receiver<AssistMessage> {
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let edges = if edges.len() < 2 {
            captured.scan_edges(passage).unwrap_or_default()
        } else {
            edges
        };
        let (result, report) = captured.render_with_scan(
            passage,
            &cancel,
            |progress| {
                let _ = sender.send(AssistMessage::Progress(progress));
            },
            (edges.as_slice(), key),
        );
        // The scan goes first. It is published only when Done is accepted.
        if let Some(report) = report {
            let _ = sender.send(AssistMessage::Scan(report));
        }
        let _ = sender.send(AssistMessage::Done(result));
    });
    receiver
}

const PREPARING_COMPARISON: &str = "preparing the matched comparison…";
const COMPARISON_READY: &str = "matched comparison ready. choose before or after.";
const COMPARISON_PLAYBACK: [(&str, &str); 2] = [
    ("before", "auditioning before at matched loudness"),
    ("after", "auditioning after at matched loudness"),
];

type AuditionFrames = [Arc<[StereoFrame]>; 2];

type PreparedComparison = Result<(AuditionFrames, GuidedOutput), String>;

struct AssistAudition {
    fingerprint: u64,
    slot: usize,
    recipe: MasteringRecipe,
    values: Vec<f32>,
    output_rate: u32,
    output_generation: (u64, u64, u64),
    cancel: Arc<std::sync::atomic::AtomicBool>,
    receiver: Option<std::sync::mpsc::Receiver<PreparedComparison>>,
    frames: Option<AuditionFrames>,
}

impl Drop for AssistAudition {
    fn drop(&mut self) {
        self.cancel
            .store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

type MeasurementJob = (
    Arc<std::sync::atomic::AtomicBool>,
    std::sync::mpsc::Receiver<Result<daw_core::mastering_assist::Measurements, String>>,
);
type VerifiedValues = Result<Option<Vec<f32>>, String>;

pub(super) struct AssistState {
    /// Bar scan held until its `Done` is accepted.
    pending_bar_scan: Option<Result<daw_engine::mix_scan::Report, daw_engine::mix_scan::Stopped>>,
    /// Bar scan of the accepted result; cleared with it.
    bar_scan: Option<Result<daw_engine::mix_scan::Report, daw_engine::mix_scan::Stopped>>,
    pub(super) generation: u64,
    pub(super) phase: AssistPhase,
    pub(super) job: Option<AssistJob>,
    pub(super) result: Option<(u64, daw_core::mastering_assist::Measurements)>,
    /// Fraction of the offline pass done, 0..=1.
    pub(super) progress: f32,
    /// Locked recipe control values the user edited; kept across rescans.
    overrides: Vec<(MasteringRecipe, usize, f32)>,
    pub(super) strength: f32,
    /// Worker channel for the live generation; dropped on cancel or stale.
    pub(super) receiver: Option<std::sync::mpsc::Receiver<AssistMessage>>,
    /// Region and sample rate the fingerprint covers.
    pub(super) input: (Option<(u64, u64)>, u32),
    passage: Option<ScanPassage>,
    captured_scan: Option<Arc<ValidatedScanInputs>>,
    /// In-memory measurements of an optional local reference. Only numbers
    /// are kept: no path, no audio, and nothing is saved or rendered.
    pub(super) reference: Option<daw_core::mastering_assist::Measurements>,
    /// Running local reference measurement: cancel flag and result channel.
    reference_job: Option<MeasurementJob>,
    /// Session-only text entry; cleared as soon as measuring starts.
    reference_entry: String,
    /// Suggestions the user rejected; kept across rescans, session-only.
    pub(super) rejected: Vec<daw_core::mastering_assist::SuggestionKind>,
    /// Numbers measured from a decoded output file, shown apart from the service preview.
    pub(super) output: Option<daw_core::mastering_assist::Measurements>,
    /// Session-only text entry for an exported file to re-measure; cleared when measuring starts.
    output_entry: String,
    applied_output_baseline: Option<(u64, daw_core::mastering_assist::Measurements, f32)>,
    /// True when the running local measurement targets the output file, not the reference.
    job_is_output: bool,
    measurement_generation: u64,
    output_generation: u64,
    /// Rendered candidates that passed verification, oldest first and bounded.
    verdicts: Vec<VerifiedCandidate>,
    /// Candidate slot that `verdicts` belongs to: 0 conservative, 1 alternate.
    slot: usize,
    /// Verdicts of the slot that is not current.
    parked: [ParkedVerdicts; 2],
    /// Cancel flag of the running candidate verification, if one is running.
    verify_cancel: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    /// Result channel of the running verification and the input it was started for.
    verify_run: Option<VerifyRun>,
    verification_notes: Vec<String>,
    audition: Option<AssistAudition>,
}

/// Verdicts set aside while another candidate slot is current, with the scan
/// generation and locked controls they were earned under.
#[derive(Default)]
struct ParkedVerdicts {
    generation: u64,
    overrides: Vec<(MasteringRecipe, usize, u32)>,
    verdicts: Vec<VerifiedCandidate>,
}

/// Room for the candidates of one scan; the oldest verdict is dropped first.
const MAX_VERDICTS: usize = 8;

/// A verification is only accepted for the token, input and recipe it started with.
struct VerifyRun {
    receiver: std::sync::mpsc::Receiver<VerifyOutcome>,
    token: std::sync::Arc<std::sync::atomic::AtomicBool>,
    fingerprint: u64,
    recipe: MasteringRecipe,
}

/// Exactly what was rendered and verified: input, recipe and control bits.
struct VerifiedCandidate {
    fingerprint: u64,
    recipe: MasteringRecipe,
    value_bits: Vec<u32>,
}

impl Default for AssistState {
    fn default() -> Self {
        Self {
            generation: 0,
            phase: AssistPhase::Idle,
            job: None,
            result: None,
            progress: 0.0,
            overrides: Vec::new(),
            strength: 1.0,
            receiver: None,
            input: (None, 0),
            passage: None,
            captured_scan: None,
            pending_bar_scan: None,
            bar_scan: None,
            reference: None,
            reference_job: None,
            verify_cancel: None,
            verify_run: None,
            verification_notes: Vec::new(),
            audition: None,
            reference_entry: String::new(),
            rejected: Vec::new(),
            output: None,
            output_entry: String::new(),
            applied_output_baseline: None,
            job_is_output: false,
            measurement_generation: 0,
            output_generation: 0,
            verdicts: Vec::new(),
            slot: 0,
            parked: Default::default(),
        }
    }
}

impl Drop for AssistState {
    /// A replaced or reset state stops its workers so no render keeps
    /// running for a project that is no longer open.
    fn drop(&mut self) {
        if let Some(job) = self.job.take() {
            job.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        if let Some((cancel, _)) = self.reference_job.take() {
            cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        if let Some(flag) = self.verify_cancel.take() {
            flag.store(true, std::sync::atomic::Ordering::Relaxed);
        }
    }
}

/// One off-thread verdict and the exact value vector it covers.
type VerifyOutcome = Result<(daw_core::mastering_assist::Verification, Option<Vec<f32>>), String>;

/// Render and judge a candidate away from the interface thread. A set flag
/// stops further renders and turns a late result into a refusal.
fn spawn_verify_worker(
    drive_db: f32,
    before: daw_core::mastering_assist::Measurements,
    ceiling_dbfs: f32,
    cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
    mut values_for: impl FnMut(f32) -> Vec<f32> + Send + 'static,
    mut render: impl FnMut(
        &[f32],
        &std::sync::atomic::AtomicBool,
    ) -> Result<daw_core::mastering_assist::Measurements, String>
    + Send
    + 'static,
) -> std::sync::mpsc::Receiver<VerifyOutcome> {
    let (send, receive) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let cancelled = || cancel.load(std::sync::atomic::Ordering::Relaxed);
        let outcome = daw_core::mastering_assist::verify_rendered_chain(
            drive_db,
            &before,
            ceiling_dbfs,
            &mut values_for,
            &mut |values: &[f32]| {
                if cancelled() {
                    return Err("verification cancelled".to_string());
                }
                render(values, &cancel)
            },
        );
        let _ = send.send(if cancelled() {
            Err("verification cancelled".to_string())
        } else {
            outcome
        });
    });
    receive
}

impl AssistState {
    /// Start a run. Any earlier run is cancelled and its result invalidated.
    pub(super) fn begin(
        &mut self,
        fingerprint: u64,
    ) -> (u64, std::sync::Arc<std::sync::atomic::AtomicBool>) {
        self.cancel();
        self.generation += 1;
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        self.job = Some(AssistJob {
            generation: self.generation,
            fingerprint,
            cancel: std::sync::Arc::clone(&cancel),
        });
        self.result = None;
        self.progress = 0.0;
        self.phase = AssistPhase::Analyzing;
        (self.generation, cancel)
    }

    /// Start one off-thread verification bound to the scanned input and recipe.
    /// An earlier run is told to stop and its receiver is dropped unread.
    fn start_verify_run(
        &mut self,
        bound: (u64, MasteringRecipe),
        drive_db: f32,
        before: daw_core::mastering_assist::Measurements,
        ceiling_dbfs: f32,
        values_for: impl FnMut(f32) -> Vec<f32> + Send + 'static,
        render: impl FnMut(
            &[f32],
            &std::sync::atomic::AtomicBool,
        ) -> Result<daw_core::mastering_assist::Measurements, String>
        + Send
        + 'static,
    ) {
        self.audition = None;
        self.verification_notes.clear();
        if let Some(old) = self.verify_cancel.take() {
            old.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        let token = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let receiver = spawn_verify_worker(
            drive_db,
            before,
            ceiling_dbfs,
            std::sync::Arc::clone(&token),
            values_for,
            render,
        );
        self.verify_cancel = Some(std::sync::Arc::clone(&token));
        self.verify_run = Some(VerifyRun {
            receiver,
            token,
            fingerprint: bound.0,
            recipe: bound.1,
        });
    }

    /// Make one candidate slot current. Each keeps its own verdicts, so a failed
    /// render revokes only that candidate. A running render is stopped first.
    fn select_slot(&mut self, slot: usize) {
        if slot == self.slot || slot >= self.parked.len() {
            return;
        }
        self.cancel_verify();
        let overrides: Vec<(MasteringRecipe, usize, u32)> = self
            .overrides
            .iter()
            .map(|&(recipe, control, value)| (recipe, control, value.to_bits()))
            .collect();
        self.parked[self.slot] = ParkedVerdicts {
            generation: self.generation,
            overrides: overrides.clone(),
            verdicts: std::mem::take(&mut self.verdicts),
        };
        self.slot = slot;
        let parked = std::mem::take(&mut self.parked[slot]);
        if parked.generation == self.generation && parked.overrides == overrides {
            self.verdicts = parked.verdicts;
        }
    }

    /// Stop only the verification render. The scan and earlier verdicts stay.
    fn cancel_verify(&mut self) {
        self.audition = None;
        self.verification_notes.clear();
        if let Some(token) = self.verify_cancel.take() {
            token.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        self.verify_run = None;
    }

    /// Take a worker outcome only while its own cancel token is still the live
    /// one and the input is unchanged. Returns the exact vector that passed.
    fn accept_verification(
        &mut self,
        token: &std::sync::Arc<std::sync::atomic::AtomicBool>,
        scanned: u64,
        current: u64,
        recipe: MasteringRecipe,
        outcome: VerifyOutcome,
    ) -> Result<Option<Vec<f32>>, String> {
        let live = self
            .verify_cancel
            .as_ref()
            .is_some_and(|flag| std::sync::Arc::ptr_eq(flag, token));
        if !live {
            return Err("verification replaced".to_string());
        }
        self.verify_cancel = None;
        if scanned != current {
            self.verdicts.clear();
            return Err("project changed during verification".to_string());
        }
        let (verdict, values) = match outcome {
            Ok(done) => done,
            Err(error) => {
                self.verdicts
                    .retain(|old| old.fingerprint != scanned || old.recipe != recipe);
                return Err(error);
            }
        };
        self.record_verification(scanned, recipe, values.as_deref().unwrap_or(&[]), &verdict);
        use daw_core::mastering_assist::Verification;
        self.verification_notes = match verdict {
            Verification::Verified { notes, .. }
            | Verification::Retry { notes, .. }
            | Verification::Failed { notes } => notes,
        };
        Ok(values.filter(|values| self.is_verified(current, recipe, Some(values))))
    }

    /// Keep a verdict only for a passing render of an audible, current scan.
    /// Anything else removes the verdict for these exact values, or every
    /// verdict for this input and recipe when no rendered vector came back.
    fn record_verification(
        &mut self,
        fingerprint: u64,
        recipe: MasteringRecipe,
        values: &[f32],
        verdict: &daw_core::mastering_assist::Verification,
    ) {
        let audible = matches!(
            &self.result,
            Some((scanned, m)) if *scanned == fingerprint && m.integrated_lufs.is_some()
        );
        let passed = matches!(
            verdict,
            daw_core::mastering_assist::Verification::Verified { .. }
        );
        let value_bits: Vec<u32> = values.iter().map(|v| v.to_bits()).collect();
        self.verdicts.retain(|v| {
            v.fingerprint != fingerprint
                || v.recipe != recipe
                || (!value_bits.is_empty() && v.value_bits != value_bits)
        });
        if audible && passed {
            if self.verdicts.len() >= MAX_VERDICTS {
                self.verdicts.remove(0);
            }
            self.verdicts.push(VerifiedCandidate {
                fingerprint,
                recipe,
                value_bits,
            });
        }
    }

    /// The newest vector that passed for this input and recipe. This is what
    /// was rendered, so it is what Apply writes, including any back-off.
    fn verified_values(&self, now: u64, recipe: MasteringRecipe) -> Option<Vec<f32>> {
        self.verdicts
            .iter()
            .rev()
            .find(|v| v.fingerprint == now && v.recipe == recipe)
            .map(|v| {
                v.value_bits
                    .iter()
                    .map(|&bits| f32::from_bits(bits))
                    .collect()
            })
    }

    /// A changed request voids every verdict and stops any running check.
    fn forget_verdicts(&mut self) {
        self.cancel_verify();
        self.verdicts.clear();
        for parked in self.parked.iter_mut() {
            *parked = Default::default();
        }
    }

    /// `values` of `None` checks input and recipe only.
    fn is_verified(&self, now: u64, recipe: MasteringRecipe, values: Option<&[f32]>) -> bool {
        self.verdicts.iter().any(|v| {
            v.fingerprint == now
                && v.recipe == recipe
                && values.is_none_or(|values| {
                    values
                        .iter()
                        .map(|x| x.to_bits())
                        .eq(v.value_bits.iter().copied())
                })
        })
    }

    /// Poll the stored verification once. A pending run is kept, a finished
    /// one is consumed, and a cancelled or replaced one is dropped unread.
    fn poll_verify_run(&mut self, current: u64) -> Option<(MasteringRecipe, VerifiedValues)> {
        let run = self.verify_run.take()?;
        let live = self
            .verify_cancel
            .as_ref()
            .is_some_and(|flag| std::sync::Arc::ptr_eq(flag, &run.token));
        if !live {
            return None;
        }
        let polled = self.poll_verification(
            &run.receiver,
            &run.token,
            run.fingerprint,
            current,
            run.recipe,
        );
        match polled {
            Some(outcome) => Some((run.recipe, outcome)),
            None => {
                self.verify_run = Some(run);
                None
            }
        }
    }

    /// Non-blocking check of a running verification. `None` means still
    /// rendering; a worker that vanished without a reply is a refusal.
    fn poll_verification(
        &mut self,
        receiver: &std::sync::mpsc::Receiver<VerifyOutcome>,
        token: &std::sync::Arc<std::sync::atomic::AtomicBool>,
        scanned: u64,
        current: u64,
        recipe: MasteringRecipe,
    ) -> Option<Result<Option<Vec<f32>>, String>> {
        let outcome = match receiver.try_recv() {
            Ok(outcome) => outcome,
            Err(std::sync::mpsc::TryRecvError::Empty) => return None,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                Err("verification stopped without a result".to_string())
            }
        };
        Some(self.accept_verification(token, scanned, current, recipe, outcome))
    }

    /// Cancel is non-destructive: it only sets the flag and drops the job.
    pub(super) fn cancel(&mut self) {
        self.audition = None;
        self.verification_notes.clear();
        self.captured_scan = None;
        self.pending_bar_scan = None;
        self.bar_scan = None;
        if self.passage.take().is_some() {
            self.result = None;
            self.phase = AssistPhase::Idle;
        }
        self.parked = Default::default();
        self.receiver = None;
        self.verify_run = None;
        self.verdicts.clear();
        if let Some(flag) = self.verify_cancel.take() {
            flag.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        if let Some(job) = self.job.take() {
            job.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
            self.phase = AssistPhase::Idle;
        }
    }

    /// The ready line. A missing or partial bar scan is never shown as whole.
    fn ready_status(&self) -> &'static str {
        match &self.bar_scan {
            Some(Ok(report)) if report.whole() => "ready · nothing applied",
            Some(Ok(_)) => "ready · bar scan incomplete; rescan",
            _ => "ready · no bar scan; rescan",
        }
    }

    /// Accept a worker result only for the live generation and an input that
    /// still matches the fingerprint taken at the start.
    fn accept(
        &mut self,
        generation: u64,
        current: u64,
        measurements: daw_core::mastering_assist::Measurements,
    ) -> bool {
        let live = matches!(&self.job, Some(job) if job.generation == generation);
        if !live {
            return false;
        }
        let started = self.job.take().map(|job| job.fingerprint);
        if started != Some(current) {
            self.pending_bar_scan = None;
            self.bar_scan = None;
            self.captured_scan = None;
            self.passage = None;
            self.phase = AssistPhase::Stale;
            return false;
        }
        self.result = Some((current, measurements));
        self.bar_scan = self.pending_bar_scan.take();
        self.progress = 1.0;
        self.phase = AssistPhase::Ready;
        true
    }

    /// Re-check on every frame: an edit marks a ready result stale.
    pub(super) fn observe(&mut self, current: u64) {
        let changed = match (&self.job, &self.result) {
            (Some(job), _) => job.fingerprint != current,
            (None, Some((fp, _))) => *fp != current,
            _ => false,
        };
        if changed && self.phase != AssistPhase::Idle {
            self.audition = None;
            self.verification_notes.clear();
            self.captured_scan = None;
            self.pending_bar_scan = None;
            self.bar_scan = None;
            self.passage = None;
            self.receiver = None;
            self.verify_run = None;
            // A render of superseded input has no use; stop it now.
            if let Some(flag) = self.verify_cancel.take() {
                flag.store(true, std::sync::atomic::Ordering::Relaxed);
            }
            if let Some(job) = self.job.take() {
                job.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
            }
            self.phase = AssistPhase::Stale;
        }
    }

    fn override_for(&self, recipe: MasteringRecipe, index: usize) -> Option<f32> {
        self.overrides
            .iter()
            .find(|(r, i, _)| *r == recipe && *i == index)
            .map(|(_, _, v)| *v)
    }

    fn overrides_for(&self, recipe: MasteringRecipe) -> Vec<(usize, f32)> {
        self.overrides
            .iter()
            .filter(|(r, _, _)| *r == recipe)
            .map(|(_, index, value)| (*index, *value))
            .collect()
    }

    /// Keep a user value on its own recipe and control across rescans.
    fn set_override(&mut self, recipe: MasteringRecipe, index: usize, value: f32) {
        if !value.is_finite() {
            return;
        }
        self.overrides
            .retain(|(r, i, _)| (*r, *i) != (recipe, index));
        self.overrides.push((recipe, index, value));
        self.drop_verification();
    }

    fn clear_override(&mut self, recipe: MasteringRecipe, index: usize) {
        self.overrides
            .retain(|(r, i, _)| (*r, *i) != (recipe, index));
        self.drop_verification();
    }

    fn candidate_strength(&self, slot: usize) -> f32 {
        if slot == 0 {
            self.strength * 0.5
        } else {
            self.strength
        }
    }

    /// An edited control makes earlier and running verifications out of date.
    fn drop_verification(&mut self) {
        self.audition = None;
        self.verification_notes.clear();
        if let Some(flag) = self.verify_cancel.take() {
            flag.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        self.verify_run = None;
        self.verdicts.clear();
    }

    fn can_apply(&self, current: u64) -> bool {
        self.phase == AssistPhase::Ready && matches!(&self.result, Some((fp, _)) if *fp == current)
    }
}

/// Messages from the offline analysis worker. Progress is throttled.
pub(super) enum AssistMessage {
    Progress(f32),
    /// Bar scan from the same render; sent before `Done`, published only with it.
    Scan(Result<daw_engine::mix_scan::Report, daw_engine::mix_scan::Stopped>),
    Done(Result<daw_core::mastering_assist::Measurements, String>),
}

const ASSIST_CANCELLED: &str = "analysis cancelled";

/// Sample-peak ceiling the output file is checked against, in dBFS.
const ASSIST_OUTPUT_CEILING_DBFS: f32 = -1.0;

fn distinct_assist_settings(
    first: MasteringRecipe,
    values: &[f32],
    other: MasteringRecipe,
    alternate: &[f32],
) -> bool {
    first != other || values != alternate
}

/// Flags for a decoded output file measurement, labelled as the output file
/// rather than the service preview. Ceilings are sample-peak dBFS.
fn assist_output_file_notes(
    output: &daw_core::mastering_assist::Measurements,
    ceiling_dbfs: f32,
    export_normalizes: bool,
) -> Vec<String> {
    let mut notes = Vec::new();
    if output.clipped_runs > 0 {
        notes.push(format!(
            "output file: {} possible clipped flat tops. check the export level.",
            output.clipped_runs
        ));
    }
    let Some(loudness) = output.integrated_lufs else {
        notes.push("output file: silent or too short to measure".to_string());
        return notes;
    };
    notes.push(format!(
        "output file: sample peak {:.1} dBFS, loudness {:.1} LUFS",
        output.sample_peak_dbfs, loudness
    ));
    if !ceiling_dbfs.is_finite() || !output.sample_peak_dbfs.is_finite() {
        notes.push("output file: ceiling not checked, a value is not a number".to_string());
    } else if output.sample_peak_dbfs > (ceiling_dbfs + 0.05).min(0.0) {
        notes.push(format!(
            "ceiling discrepancy: output file peaks {:.1} dBFS above the {ceiling_dbfs:.1} dBFS ceiling",
            output.sample_peak_dbfs
        ));
    }
    if export_normalizes {
        notes.push(
            "export normalization is on and may raise the level past the chain ceiling".to_string(),
        );
    }
    notes
}

/// Compare a decoded output file with the pre-chain scan. The notes name
/// crest loss and ceiling breaches; they never change the project.
fn assist_output_verdict(
    before: &daw_core::mastering_assist::Measurements,
    output: &daw_core::mastering_assist::Measurements,
    ceiling_dbfs: f32,
) -> Vec<String> {
    if output.integrated_lufs.is_none() {
        return Vec::new();
    }
    if !ceiling_dbfs.is_finite() || !output.sample_peak_dbfs.is_finite() {
        return vec!["output file check: not checked, a value is not a number".to_string()];
    }
    // This is a read-only check on a finished file. No drive was changed.
    let mut notes = Vec::new();
    let loss = before.crest_db - output.crest_db;
    if !loss.is_finite() {
        notes.push("output file check: crest could not be measured".into());
    } else if before.integrated_lufs.is_some()
        && loss > daw_core::mastering_assist::VERIFY_MAX_CREST_LOSS_DB
    {
        notes.push(format!(
            "output file check: transients lost {loss:.1} dB of crest"
        ));
    }
    if output.sample_peak_dbfs > (ceiling_dbfs + 0.05).min(0.0) {
        notes.push(format!(
            "output file check: sample peak exceeds the {ceiling_dbfs:.1} dBFS ceiling"
        ));
    }
    if output.clipped_runs > 0 {
        notes.push("output file check: inspect the flat tops before delivery".into());
    }
    if notes.is_empty() {
        notes.push(format!(
            "output file check: verified within the {ceiling_dbfs:.1} dBFS ceiling"
        ));
    }
    notes
}

/// Analyse a disposable offline render of the current mix (existing inserts
/// and manual master chain rendered once, no proposed chain) on a worker
/// thread. The live graph and playback are never touched. Cancellation is
/// checked on every rendered block; a cancelled run reports no measurements.
#[cfg(test)]
fn spawn_assist_worker(
    compiled: PluginExportGraph,
    schedule: ArrangementSchedule,
    passage: ScanPassage,
    cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
) -> std::sync::mpsc::Receiver<AssistMessage> {
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut pass = daw_engine::mastering_analysis::MeasurePass::new(
            passage.rate,
            passage.song_frames,
            passage.region,
        );
        let rendered = measure_render(
            compiled,
            &schedule,
            passage.start,
            passage.frames,
            &cancel,
            &mut pass,
            |fraction| {
                let _ = sender.send(AssistMessage::Progress(fraction));
            },
        );
        let outcome = rendered.map(|()| pass.finish());
        let _ = sender.send(AssistMessage::Done(outcome));
    });
    receiver
}

/// One offline render feeds both the assist pass and the bar scan. A tap error
/// rejects only the scan report. A render error or cancel rejects both.
fn measure_render_with_scan(
    compiled: PluginExportGraph,
    schedule: &ArrangementSchedule,
    range: (u64, u64),
    cancel: &std::sync::atomic::AtomicBool,
    pass: &mut daw_engine::mastering_analysis::MeasurePass,
    progress: impl FnMut(f32),
    (edges, key): (&[u64], daw_core::mix_plan::ScanKey),
) -> (
    Result<(), String>,
    Result<daw_engine::mix_scan::Report, daw_engine::mix_scan::Stopped>,
) {
    // Edges that do not span exactly this render would put evidence on the wrong bars.
    let (start, frames) = range;
    let spans_render =
        edges.first() == Some(&start) && edges.last().copied() == start.checked_add(frames);
    let edges: &[u64] = if spans_render { edges } else { &[] };
    let mut assist = Err(String::from("the render did not run"));
    let mut unused = Some(compiled);
    let mut progress = progress;
    let scan = daw_engine::mix_scan::measure(edges, key, cancel, |sink| {
        let Some(compiled) = unused.take() else {
            return Err(String::from("the render already ran"));
        };
        let rendered = measure_render_observed(
            compiled,
            schedule,
            range,
            cancel,
            pass,
            &mut progress,
            |samples, real| sink(samples, real),
        );
        match rendered {
            Ok(tapped) => {
                assist = Ok(());
                tapped
            }
            Err(why) => {
                assist = Err(why.clone());
                Err(why)
            }
        }
    });
    // Bad bar edges stop the scan before it renders. The assist still runs.
    if let Some(compiled) = unused {
        let (start, frames) = range;
        assist = measure_render(compiled, schedule, start, frames, cancel, pass, progress);
    }
    (assist, scan)
}

/// Stream one offline render into `pass`, on the calling worker thread.
/// Analysis and candidate verification share this path, so both refuse a
/// cancelled render, including one cancelled after its last block.
fn measure_render(
    compiled: PluginExportGraph,
    schedule: &ArrangementSchedule,
    start: u64,
    frames: u64,
    cancel: &std::sync::atomic::AtomicBool,
    pass: &mut daw_engine::mastering_analysis::MeasurePass,
    progress: impl FnMut(f32),
) -> Result<(), String> {
    let range = (start, frames);
    measure_render_observed(compiled, schedule, range, cancel, pass, progress, |_, _| {
        Ok(())
    })
    .map(|_| ())
}

/// The same single render, also handed to `tap` with whether a graph made
/// each block. Synthetic gaps reach it as invalid audio.
fn measure_render_observed(
    compiled: PluginExportGraph,
    schedule: &ArrangementSchedule,
    (start, frames): (u64, u64),
    cancel: &std::sync::atomic::AtomicBool,
    pass: &mut daw_engine::mastering_analysis::MeasurePass,
    mut progress: impl FnMut(f32),
    mut tap: impl FnMut(&[f32], bool) -> Result<(), String>,
) -> Result<Result<(), String>, String> {
    let mut last_sent = 0.0_f32;
    let mut tapped = Ok(());
    stream_export_observed_raw(compiled, schedule, start, frames, true, |samples, graph| {
        if cancel.load(std::sync::atomic::Ordering::Relaxed) {
            return Err(ASSIST_CANCELLED.into());
        }
        // A scan failure never aborts the assist. A failed tap gets no more blocks and keeps its first error.
        if tapped.is_ok() {
            tapped = tap(samples, graph.is_some());
        }
        pass.push_rendered(samples, graph)?;
        let fraction = if frames == 0 {
            1.0
        } else {
            (pass.frames() as f64 / frames as f64).min(1.0) as f32
        };
        if fraction - last_sent >= 0.01 {
            last_sent = fraction;
            progress(fraction);
        }
        Ok(())
    })?;
    if cancel.load(std::sync::atomic::Ordering::Relaxed) {
        return Err(ASSIST_CANCELLED.to_string());
    }
    Ok(tapped)
}

impl Studio {
    /// Fingerprint of the current project and analysis input. A recorded edit,
    /// project switch, range or rate change produces a different value.
    fn mastering_assist_fingerprint(&self, region: Option<(u64, u64)>, rate: u32) -> u64 {
        // A maintained edit counter instead of serializing the whole project
        // every frame: each recorded edit, undo or redo changes it.
        // The project generation changes on every open or new project, where
        // history restarts and its revision alone could repeat.
        let mut bytes = self.history.revision().to_le_bytes().to_vec();
        bytes.extend_from_slice(&self.project_generation.to_le_bytes());
        assist_fingerprint(&bytes, region, rate)
    }

    /// Start an offline analysis of the pre-chain mix over `start..start+frames`.
    /// The worker builds a graph from the captured project and media handles.
    fn start_mastering_assist_range(
        &mut self,
        start: u64,
        frames: u64,
        rate: u32,
        region: bool,
        song_frames: u64,
    ) {
        if self.mastering_capture_active() {
            self.mastering.assist.cancel();
            self.status = "finish recording before analysing the mix".into();
            return;
        }
        if frames == 0 || rate == 0 {
            self.mastering.assist.cancel();
            self.status = "nothing to analyse: the song is empty".into();
            return;
        }
        let region_key = region.then_some((start, frames));
        // Show history any edit it has not seen yet before binding this scan to it.
        self.history.sync(&mut self.project);
        let fingerprint = self.mastering_assist_fingerprint(region_key, rate);
        let captured = match self.capture_scan_inputs(rate) {
            Ok(captured) => Arc::new(captured),
            Err(error) => {
                self.mastering.assist.cancel();
                self.status = format!("analysis unavailable: {error}");
                return;
            }
        };
        let (generation, cancel) = self.mastering.assist.begin(fingerprint);
        let passage = ScanPassage {
            generation,
            start,
            frames,
            rate,
            region,
            song_frames,
        };
        self.mastering.assist.captured_scan = Some(Arc::clone(&captured));
        self.mastering.assist.passage = Some(passage);
        self.mastering.assist.input = (region_key, rate);
        let Ok(key) = super::studio_mix_bindings::master_scan_key(fingerprint, region_key, rate)
        else {
            self.mastering.assist.cancel();
            self.status = "analysis unavailable: this passage has no scan key".into();
            return;
        };
        let receiver = spawn_detached_assist_worker(captured, passage, cancel, (Vec::new(), key));
        self.mastering.assist.receiver = Some(receiver);
        self.status = if region {
            "analysing a region preview (incomplete coverage)…".into()
        } else {
            "analysing the full song offline…".into()
        };
    }

    fn cancel_mastering_assist(&mut self) {
        self.mastering.assist.cancel();
        self.status = "analysis cancelled; the project is unchanged".into();
    }

    /// Drain worker messages. A result is accepted only for the live
    /// generation and an unchanged input; otherwise it is refused.
    fn poll_mastering_assist(&mut self) {
        let phase = self.mastering.assist.phase;
        if self.mastering.assist.receiver.is_none() && phase != AssistPhase::Ready {
            return;
        }
        let (region, rate) = self.mastering.assist.input;
        let current = self.mastering_assist_fingerprint(region, rate);
        let Some(receiver) = self.mastering.assist.receiver.take() else {
            self.mastering.assist.observe(current);
            return;
        };
        let mut done = None;
        loop {
            match receiver.try_recv() {
                Ok(AssistMessage::Progress(fraction)) => self.mastering.assist.progress = fraction,
                Ok(AssistMessage::Scan(outcome)) => {
                    self.mastering.assist.pending_bar_scan = Some(outcome);
                }
                Ok(AssistMessage::Done(outcome)) => {
                    done = Some(outcome);
                    break;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => break,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    done = Some(Err("analysis worker stopped".into()));
                    break;
                }
            }
        }
        let generation = self.mastering.assist.generation;
        match done {
            None => {
                self.mastering.assist.receiver = Some(receiver);
                self.mastering.assist.observe(current);
            }
            Some(Ok(measurements)) => {
                let sources_changed = self.sample_rate != rate
                    || self
                        .mastering
                        .assist
                        .captured_scan
                        .as_ref()
                        .is_some_and(|captured| !self.mastering_scan_sources_match(&captured.0));
                if sources_changed {
                    self.mastering.assist.cancel();
                    self.mastering.assist.result = None;
                    self.status = "the mix sources changed. analyse again.".into();
                    return;
                }
                if !self
                    .mastering
                    .assist
                    .passage
                    .is_some_and(|passage| passage.matches(generation, &measurements))
                {
                    self.mastering.assist.cancel();
                    self.mastering.assist.result = None;
                    self.status =
                        "analysis refused: the measured passage did not match; rescan".into();
                    return;
                }
                if self
                    .mastering
                    .assist
                    .accept(generation, current, measurements)
                {
                    self.status = "analysis ready; nothing has been applied".into();
                } else {
                    self.status = "analysis refused: the mix changed while it ran; rescan".into();
                }
            }
            Some(Err(error)) => {
                self.mastering.assist.cancel();
                self.status = format!("analysis stopped: {error}; the project is unchanged");
            }
        }
    }
}

impl Studio {
    /// Guided pass panel: analyse, cancel, explain, and apply once.
    pub(super) fn mastering_assist_row(&mut self, ui: &mut egui::Ui) {
        self.poll_mastering_assist();
        self.poll_mastering_assist_verify();
        self.poll_mastering_assist_reference();
        let rate = self.sample_rate;
        let song = (self.max_project_seconds().max(0.2) * f64::from(rate)).ceil() as u64;
        let phase = self.mastering.assist.phase;
        let busy = self.mastering_capture_active() || self.read_only.is_some();
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new("guided").font(eg_mono(8.5)).color(EG_ASH));
            if phase == AssistPhase::Analyzing {
                if ui.small_button("cancel")
                    .help("CANCEL ANALYSIS", "stop the offline scan. the project and playback are unchanged.")
                    .clicked()
                {
                    self.cancel_mastering_assist();
                }
                ui.add(egui::ProgressBar::new(self.mastering.assist.progress).desired_width(120.0));
                ui.ctx().request_repaint();
            } else if ui.add_enabled(!busy, egui::Button::new("analyze song"))
                .help("ANALYZE", "measure a disposable offline copy of the full mix before any proposed chain. nothing is uploaded or changed.")
                .clicked()
            {
                self.start_mastering_assist_range(0, song, rate, false, song);
            }
            let preview = (u64::from(rate) * 30).min(song);
            if phase != AssistPhase::Analyzing
                && preview < song
                && ui.add_enabled(!busy, egui::Button::new("preview 30 s"))
                    .help("REGION PREVIEW", "scan only the first 30 seconds for a quick look. results are labelled as incomplete coverage.")
                    .clicked()
            {
                self.start_mastering_assist_range(0, preview, rate, true, song);
            }
            let label = match phase {
                AssistPhase::Idle => "not analysed",
                AssistPhase::Analyzing => "analysing offline…",
                AssistPhase::Ready => self.mastering.assist.ready_status(),
                AssistPhase::Stale => "stale: the mix changed; rescan",
            };
            ui.label(egui::RichText::new(label).font(eg_mono(8.5)).color(EG_SMOKE));
        });
        if self.mastering.assist.verify_run.is_some() {
            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new("verifying offline…")
                        .font(eg_mono(8.5))
                        .color(EG_SMOKE),
                );
                if ui
                    .small_button("cancel verify")
                    .help(
                        "CANCEL VERIFY",
                        "stop the test render. the scan and project stay as they are.",
                    )
                    .clicked()
                {
                    self.mastering.assist.cancel_verify();
                }
            });
            // The worker reply is polled per frame, so keep frames coming.
            ui.ctx().request_repaint();
        }
        self.mastering_assist_reference_entry(ui);
        for note in self.mastering_assist_output_lines() {
            ui.label(egui::RichText::new(note).font(eg_mono(8.5)).color(EG_ASH));
        }
        let Some((fingerprint, measured)) = self.mastering.assist.result.clone() else {
            return;
        };
        let full = daw_core::mastering_assist::analyse(&measured, self.mastering_assist_context());
        ui.label(
            egui::RichText::new(format!("coverage: {}", full.coverage_label))
                .font(eg_mono(8.5))
                .color(EG_SMOKE),
        );
        if let Some(note) = self.mastering_assist_export_note() {
            ui.label(egui::RichText::new(note).font(eg_mono(8.5)).color(EG_ASH));
        }
        let mut toggled = None;
        for suggestion in &full.suggestions {
            let rejected = self.mastering.assist.rejected.contains(&suggestion.kind);
            ui.horizontal_wrapped(|ui| {
                let state = if rejected { " (rejected)" } else { "" };
                use daw_core::mastering_assist::Confidence;
                let confidence = match suggestion.confidence {
                    Confidence::Low => "low",
                    Confidence::Medium => "medium",
                    Confidence::High => "high",
                };
                ui.label(egui::RichText::new(format!(
                    "{}{} · {confidence} confidence — {} (tradeoff: {})",
                    suggestion.title, state, suggestion.reason, suggestion.tradeoff
                )).font(eg_mono(10.0)).color(if rejected { EG_ASH } else { EG_BONE }));
                if ui.small_button(if rejected { "restore" } else { "reject" })
                    .help("REJECT SUGGESTION", "leave this suggestion out of the proposed chain. kept when you rescan; nothing changes until you press apply.")
                    .clicked()
                {
                    toggled = Some(suggestion.kind);
                }
            });
        }
        if let Some(kind) = toggled {
            self.mastering.assist.forget_verdicts();
            let list = &mut self.mastering.assist.rejected;
            if let Some(index) = list.iter().position(|k| *k == kind) {
                list.remove(index);
            } else {
                list.push(kind);
            }
        }
        let proposal =
            daw_core::mastering_assist::without_rejected(full, &self.mastering.assist.rejected);
        for note in &proposal.notes {
            ui.label(
                egui::RichText::new(note.as_str())
                    .font(eg_mono(8.5))
                    .color(EG_ASH),
            );
        }
        self.mastering_assist_reference_lines(ui, &measured);
        if proposal.untouched_only() {
            ui.label(
                egui::RichText::new("untouched playback is the recommended outcome")
                    .font(eg_mono(8.5))
                    .color(EG_SMOKE),
            );
            return;
        }
        let (region, rate) = self.mastering.assist.input;
        let current = self.mastering_assist_fingerprint(region, rate);
        let allowed = !busy && fingerprint == current && self.mastering.assist.can_apply(current);
        if fingerprint == current && self.mastering.assist.can_apply(current) {
            for note in &self.mastering.assist.verification_notes {
                ui.label(egui::RichText::new(note).font(eg_mono(8.5)).color(EG_ASH));
            }
        }
        let alternate_drive = daw_core::mastering_assist::bounded_drive_db(
            &measured,
            self.mastering_assist_context(),
        );
        let build_values = |chain: &daw_core::mastering_assist::CandidateChain, slot| {
            let assist = &self.mastering.assist;
            daw_core::mastering_assist::candidate_values(
                chain.recipe,
                &proposal.suggestions,
                if slot == 0 { 0.0 } else { alternate_drive },
                assist.candidate_strength(slot),
                &assist.overrides_for(chain.recipe),
            )
        };
        let alternate = proposal.alternate.as_ref().filter(|alternate| {
            proposal.conservative.as_ref().is_none_or(|first| {
                distinct_assist_settings(
                    first.recipe,
                    &build_values(first, 0),
                    alternate.recipe,
                    &build_values(alternate, 1),
                )
            })
        });
        if alternate.is_none() && self.mastering.assist.slot != 0 {
            self.mastering.assist.select_slot(0);
        }
        let mut chosen = None;
        let mut verify_slot = None;
        ui.horizontal_wrapped(|ui| {
            for (slot, chain) in [proposal.conservative.as_ref(), alternate]
                .into_iter().enumerate()
            {
                let Some(chain) = chain else { continue };
                let label = chain.label.to_lowercase();
                if ui.add_enabled(allowed, egui::Button::new(format!("verify {label}")))
                    .help("VERIFY OFFLINE", "measure this candidate over the same passage before applying.")
                    .clicked()
                {
                    verify_slot = Some(slot);
                }
                let verified = (slot == self.mastering.assist.slot)
                    .then(|| self.mastering.assist.verified_values(current, chain.recipe)).flatten();
                let text = format!("apply {label}: {}", chain.recipe.def().name);
                if ui.add_enabled(allowed && verified.is_some(), egui::Button::new(text))
                    .help("APPLY ONCE", "insert checked devices as one undo step. stays off until these settings pass a check on the current mix.")
                    .clicked()
                    && let Some(values) = verified
                {
                    let mut picked = chain.clone();
                    picked.values = values;
                    chosen = Some(picked);
                }
            }
        });
        let active = if self.mastering.assist.slot == 0 {
            &proposal.conservative
        } else {
            &proposal.alternate
        };
        if allowed
            && verify_slot.is_none()
            && chosen.is_none()
            && let Some(chain) = active
        {
            self.mastering_assist_audition_row(ui, current, chain.recipe);
        }
        let mut strength = self.mastering.assist.strength;
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new("strength").font(eg_mono(8.5)).color(EG_ASH));
            ui.add(egui::Slider::new(&mut strength, 0.0..=1.0).show_value(true))
                .help("SUGGESTION STRENGTH", "scale every suggested move away from the recipe defaults. 0 keeps the defaults. nothing changes until you press apply.");
        });
        let strength = strength.clamp(0.0, 1.0);
        let changed = strength.to_bits() != self.mastering.assist.strength.to_bits();
        let overrides = self.mastering.assist.overrides.clone();
        self.mastering.assist.strength = strength;
        if let Some(chain) = active {
            let slot = self.mastering.assist.slot;
            let drive = if slot == 0 { 0.0 } else { alternate_drive };
            let suggested = daw_core::mastering_assist::candidate_values(
                chain.recipe,
                &proposal.suggestions,
                drive,
                self.mastering.assist.candidate_strength(slot),
                &[],
            );
            let checked = self.mastering.assist.verified_values(current, chain.recipe);
            let displayed = if changed {
                &suggested
            } else {
                checked.as_ref().unwrap_or(&suggested)
            };
            self.mastering_assist_override_controls(ui, chain.recipe, displayed);
        }
        if changed || overrides != self.mastering.assist.overrides {
            self.mastering.assist.forget_verdicts();
        }
        if let Some(slot) = verify_slot {
            self.mastering.assist.select_slot(slot);
            self.start_mastering_assist_verify();
        } else if let Some(chain) = chosen {
            self.apply_mastering_assist_chain(&chain);
        }
    }

    /// Exercise the same checked Apply path as the visible control.
    #[cfg(test)]
    fn apply_mastering_assist_candidate(
        &mut self,
        recipe: MasteringRecipe,
        values: &[f32],
    ) -> bool {
        self.apply_mastering_assist_chain(&daw_core::mastering_assist::CandidateChain {
            recipe,
            label: "test",
            values: values.to_vec(),
        })
    }
}

impl Studio {
    /// Report a finished candidate verification. Runs every frame and never waits.
    fn poll_mastering_assist_verify(&mut self) {
        if self.mastering.assist.verify_run.is_none() {
            return;
        }
        let (region, rate) = self.mastering.assist.input;
        let now = self.mastering_assist_fingerprint(region, rate);
        let Some((recipe, outcome)) = self.mastering.assist.poll_verify_run(now) else {
            return;
        };
        let name = recipe.def().name;
        self.status = match outcome {
            Ok(Some(_)) => match self.mastering.assist.verification_notes.last() {
                Some(note) => format!("{name}: settings checked. {note}"),
                None => format!("{name}: settings checked. apply when ready."),
            },
            Ok(None) => format!("{name}: no setting passed the checks. your mix is unchanged."),
            Err(reason) => format!("{name}: {reason}. your mix is unchanged."),
        };
    }

    pub(super) fn stop_mastering_assist_audition(&mut self) {
        self.mastering.assist.audition = None;
        if self.status == PREPARING_COMPARISON {
            self.status = "comparison cancelled".into();
        } else if self.status == COMPARISON_READY
            || COMPARISON_PLAYBACK
                .iter()
                .any(|(_, playing)| self.status == *playing)
        {
            self.status = "comparison stopped".into();
        }
        self.factory.previewer.stop_guided_frames();
    }

    /// Offer the comparison again after its excerpt ends. Other messages stay.
    pub(super) fn report_mastering_assist_preview_end(&mut self) {
        if COMPARISON_PLAYBACK
            .iter()
            .any(|(_, playing)| self.status == *playing)
        {
            self.status = COMPARISON_READY.into();
        }
    }

    pub(super) fn poll_mastering_assist_audition(&mut self) {
        let assist = &self.mastering.assist;
        let Some(audition) = assist.audition.as_ref() else {
            self.stop_mastering_assist_audition();
            return;
        };
        let (region, rate) = assist.input;
        let current = self.mastering_assist_fingerprint(region, rate);
        if self.playing
            || self.mastering_capture_active()
            || !self.master_selected()
            || self.factory.previewer.output_generation() != audition.output_generation
            || current != audition.fingerprint
            || assist.slot != audition.slot
            || !assist.can_apply(current)
            || !assist.is_verified(current, audition.recipe, Some(&audition.values))
            || !assist
                .captured_scan
                .as_ref()
                .is_some_and(|capture| self.mastering_scan_sources_match(&capture.0))
        {
            self.stop_mastering_assist_audition();
            return;
        }
        let Some(receiver) = &audition.receiver else {
            return;
        };
        let result = match receiver.try_recv() {
            Ok(result) => result,
            Err(std::sync::mpsc::TryRecvError::Empty) => return,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                Err("comparison worker stopped".into())
            }
        };
        match result {
            Ok((frames, output)) => {
                self.factory.previewer.adopt_guided_output(output);
                if let Some(audition) = self.mastering.assist.audition.as_mut() {
                    audition.output_generation = self.factory.previewer.output_generation();
                    audition.output_rate = self.factory.previewer.rate;
                    audition.receiver = None;
                    audition.frames = Some(frames);
                }
                self.status = COMPARISON_READY.into();
            }
            Err(error) => {
                self.stop_mastering_assist_audition();
                self.status = format!("comparison unavailable: {error}");
            }
        }
    }

    fn prepare_mastering_assist_audition(&mut self, current: u64, recipe: MasteringRecipe) {
        self.stop_mastering_assist_audition();
        let assist = &self.mastering.assist;
        let (Some(values), Some(mut passage), Some(capture)) = (
            assist.verified_values(current, recipe),
            assist.passage,
            assist.captured_scan.as_ref(),
        ) else {
            return;
        };
        let Some((fingerprint, measured)) = &assist.result else {
            return;
        };
        if *fingerprint != current {
            return;
        }
        let span = u64::from(passage.rate) * daw_engine::mastering_analysis::AUDITION_SECONDS;
        let offset = measured
            .audition_offset
            .min(passage.frames.saturating_sub(span));
        let Some(start) = passage.start.checked_add(offset) else {
            return;
        };
        passage.start = start;
        let capture = Arc::clone(capture);
        let slot = assist.slot;
        let output_generation = self.factory.previewer.output_generation();
        let open = self.factory.previewer.guided_output_worker();
        let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let render_cancel = Arc::clone(&cancel);
        let render_values = values.clone();
        // A rendezvous keeps device ownership with the worker until the UI
        // has checked freshness. Cancelled streams are dropped on the worker.
        let (sender, receiver) = std::sync::mpsc::sync_channel(0);
        std::thread::spawn(move || {
            let result = (|| {
                let (frames, trims) =
                    capture.audition_pcm(passage, recipe, &render_values, &render_cancel)?;
                if render_cancel.load(std::sync::atomic::Ordering::Relaxed) {
                    return Err(ASSIST_CANCELLED.into());
                }
                let output = open()?;
                let output_rate = output.rate;
                daw_engine::audio_file::check_chunked_resampler_workspace(
                    passage.rate,
                    output_rate,
                )
                .map_err(|error| error.to_string())?;
                let mut adjusted = [Vec::new(), Vec::new()];
                for (index, input) in frames.iter().enumerate() {
                    if render_cancel.load(std::sync::atomic::Ordering::Relaxed) {
                        return Err(ASSIST_CANCELLED.into());
                    }
                    adjusted[index] = daw_engine::audio_file::resample_band_limited(
                        input,
                        passage.rate,
                        output_rate,
                    )
                    .map_err(|error| error.to_string())?;
                    let gain = 10.0_f32.powf(trims[index] / 20.0);
                    for frame in &mut adjusted[index] {
                        frame.left *= gain;
                        frame.right *= gain;
                    }
                }
                let peak = adjusted.iter().flatten().fold(0.0_f32, |peak, frame| {
                    peak.max(frame.left.abs()).max(frame.right.abs())
                });
                if peak > 1.0 {
                    for frame in adjusted.iter_mut().flatten() {
                        frame.left /= peak;
                        frame.right /= peak;
                    }
                }
                if render_cancel.load(std::sync::atomic::Ordering::Relaxed) {
                    return Err(ASSIST_CANCELLED.into());
                }
                Ok((adjusted.map(Arc::from), output))
            })();
            let _ = sender.send(result);
        });
        self.mastering.assist.audition = Some(AssistAudition {
            fingerprint: current,
            slot,
            recipe,
            values,
            output_rate: 0,
            output_generation,
            cancel,
            receiver: Some(receiver),
            frames: None,
        });
        self.status = PREPARING_COMPARISON.into();
    }

    fn mastering_assist_audition_row(
        &mut self,
        ui: &mut egui::Ui,
        current: u64,
        recipe: MasteringRecipe,
    ) {
        if self.playing || self.mastering_capture_active() || !self.master_selected() {
            return;
        }
        if self
            .mastering
            .assist
            .verified_values(current, recipe)
            .is_none()
        {
            return;
        }
        ui.horizontal(|ui| {
            let audition = self.mastering.assist.audition.as_ref();
            if let Some(audition) = audition {
                if let Some(frames) = audition.frames.as_ref() {
                    for ((label, playing), pcm) in COMPARISON_PLAYBACK.into_iter().zip(frames) {
                        if ui.small_button(label).help(
                            "PLAY MATCHED EXCERPT",
                            "audition the same passage at matched loudness without changing the mix.",
                        ).clicked() {
                            self.factory.previewer.set_volume(self.factory.volume);
                            self.status = match self.factory.previewer.play_guided_frames(
                                Arc::clone(pcm), audition.output_rate,
                            ) {
                                Ok(()) => playing.into(),
                                Err(error) => format!("comparison unavailable: {error}"),
                            };
                        }
                    }
                } else {
                    ui.label(egui::RichText::new("preparing comparison…").font(eg_mono(8.5)).color(EG_ASH));
                    ui.ctx().request_repaint();
                }
                if ui.small_button("stop").help(
                    "STOP COMPARISON",
                    "stop the preview and discard the temporary comparison audio.",
                ).clicked() {
                    self.stop_mastering_assist_audition();
                }
            } else if ui.small_button("compare").help(
                "PREPARE COMPARISON",
                "render a short matched-loudness comparison of the verified settings.",
            ).clicked() {
                self.prepare_mastering_assist_audition(current, recipe);
            }
        });
    }

    /// Publish the same checked device settings the offline renderer used.
    fn apply_mastering_assist_chain(
        &mut self,
        chain: &daw_core::mastering_assist::CandidateChain,
    ) -> bool {
        // A take refuses first, so a refused apply leaves history alone.
        if let Some(reason) = self.insert_lock_reason() {
            self.status = reason.into();
            return false;
        }
        let (region, rate) = self.mastering.assist.input;
        // Count any edit history has not seen yet, as scan start does, before comparing.
        self.history.sync(&mut self.project);
        // The scanned key keeps the scan's rate; the current one uses the engine rate.
        let now = self.mastering_assist_fingerprint(region, self.sample_rate);
        if !self.mastering.assist.can_apply(now) {
            self.mastering.assist.observe(now);
            self.status =
                "analysis is stale; rescan before applying. the project is unchanged".into();
            return false;
        }
        if !self
            .mastering
            .assist
            .is_verified(now, chain.recipe, Some(&chain.values))
        {
            self.status = "these settings are not verified yet; nothing was applied".into();
            return false;
        }
        if self
            .mastering
            .assist
            .captured_scan
            .as_ref()
            .is_some_and(|captured| !self.mastering_scan_sources_match(&captured.0))
        {
            self.mastering.assist.cancel();
            self.status = "the mix sources changed. analyse again before applying.".into();
            return false;
        }
        let key =
            |content, rate| super::studio_mix_bindings::master_scan_key(content, region, rate).ok();
        let scanned = self
            .mastering
            .assist
            .result
            .as_ref()
            .map(|(scanned, _)| *scanned);
        let Some(keys) = scanned
            .and_then(|content| key(content, rate))
            .zip(key(now, self.sample_rate))
        else {
            self.status = ASSIST_STALE.into();
            return false;
        };
        let mut candidate = self.project.clone();
        let applied =
            match insert_scanned_recipe(&mut candidate, chain.recipe, &chain.values, Some(keys)) {
                Ok(applied) => applied,
                Err(reason) if reason == ASSIST_STALE => {
                    self.status = reason;
                    return false;
                }
                Err(reason) => {
                    self.status = format!("{reason}; nothing was applied and the analysis is kept");
                    return false;
                }
            };
        let before = self
            .mastering
            .assist
            .result
            .as_ref()
            .map(|(_, measured)| measured.clone());
        self.project = candidate;
        self.finish_applied_recipe(applied);
        if self.mastering.assist.job_is_output {
            self.cancel_mastering_assist_reference();
        }
        self.mastering.assist.output = None;
        self.mastering.assist.applied_output_baseline = before.map(|before| {
            let ceiling = daw_core::mastering_assist::verification_ceiling_dbfs(
                daw_core::mastering_assist::recipe_has_limiter(chain.recipe),
                ASSIST_OUTPUT_CEILING_DBFS,
                &before,
            );
            (self.project_generation, before, ceiling)
        });
        self.mastering.assist.cancel();
        self.mastering.assist.result = None;
        self.mastering.assist.phase = AssistPhase::Idle;
        self.status = format!(
            "{} ({}): editable devices added with {} verified settings. undo restores the previous chain.",
            chain.recipe.def().name,
            chain.label.to_lowercase(),
            chain.values.len(),
        );
        true
    }

    fn mastering_assist_context(&self) -> daw_core::mastering_assist::MasterContext {
        daw_core::mastering_assist::MasterContext {
            existing_limiter: self
                .project
                .master
                .effects
                .iter()
                .any(|effect| effect.kind == daw_core::model::BuiltinEffectKind::Limiter),
            existing_dynamics: self.project.master.effects.iter().any(|effect| {
                matches!(
                    effect.kind,
                    daw_core::model::BuiltinEffectKind::Compressor
                        | daw_core::model::BuiltinEffectKind::Glue
                        | daw_core::model::BuiltinEffectKind::Multiband
                )
            }),
        }
    }

    /// Render the proposed chain over the scanned passage and judge it.
    /// Without a scan there is nothing to bind a verdict to.
    fn start_mastering_assist_verify(&mut self) {
        if self.mastering.assist.result.is_none() {
            self.status = "can't verify: nothing measured yet. analyse the mix first.".into();
            return;
        }
        let (region_key, rate) = self.mastering.assist.input;
        let current = self.mastering_assist_fingerprint(region_key, rate);
        if !matches!(&self.mastering.assist.result, Some((scanned, _)) if *scanned == current) {
            self.status = "can't verify: the mix changed since analysis. analyse again.".into();
            return;
        }
        if matches!(&self.mastering.assist.result, Some((_, m)) if m.integrated_lufs.is_none()) {
            self.status = "can't verify: the scan is silent. the mix stays untouched.".into();
            return;
        }
        let assist = &self.mastering.assist;
        let (Some((_, before)), Some(passage), Some(captured)) =
            (&assist.result, assist.passage, &assist.captured_scan)
        else {
            self.status = "can't verify: the render inputs are missing. analyse again.".into();
            return;
        };
        if !passage.matches(assist.generation, before)
            || !self.mastering_scan_sources_match(&captured.0)
        {
            self.status = "can't verify: the scan passage changed. analyse again.".into();
            return;
        }
        let context = self.mastering_assist_context();
        let proposal = daw_core::mastering_assist::without_rejected(
            daw_core::mastering_assist::analyse(before, context),
            &assist.rejected,
        );
        let selected = if assist.slot == 0 {
            &proposal.conservative
        } else {
            &proposal.alternate
        };
        let Some(chain) = selected else {
            self.status = "there is no supported adjustment for this scan".into();
            return;
        };
        let recipe = chain.recipe;
        let overrides = assist.overrides_for(recipe);
        let strength = assist.candidate_strength(assist.slot);
        let drive = if assist.slot == 0 {
            0.0
        } else {
            daw_core::mastering_assist::bounded_drive_db(before, context)
        };
        let ceiling = daw_core::mastering_assist::verification_ceiling_dbfs(
            daw_core::mastering_assist::recipe_has_limiter(recipe),
            ASSIST_OUTPUT_CEILING_DBFS,
            before,
        );
        let before = before.clone();
        let captured = Arc::clone(captured);
        self.mastering.assist.start_verify_run(
            (current, recipe),
            drive,
            before,
            ceiling,
            move |drive| {
                daw_core::mastering_assist::candidate_values(
                    recipe,
                    &proposal.suggestions,
                    drive,
                    strength,
                    &overrides,
                )
            },
            move |values, cancel| captured.render(passage, Some((recipe, values)), cancel, |_| {}),
        );
        self.status = "checking the suggested settings offline…".into();
    }
}

const ASSIST_STALE: &str = "analysis is stale; rescan before applying. the project is unchanged";

fn insert_assist_recipe(
    project: &mut Project,
    recipe: MasteringRecipe,
    values: &[f32],
) -> Result<daw_core::AppliedRecipe, String> {
    insert_scanned_recipe(project, recipe, values, None)
}

/// `keys` holds the scanned key, then the current one. A candidate render works
/// on captured inputs and passes `None`.
fn insert_scanned_recipe(
    project: &mut Project,
    recipe: MasteringRecipe,
    values: &[f32],
    keys: Option<(daw_core::mix_plan::ScanKey, daw_core::mix_plan::ScanKey)>,
) -> Result<daw_core::AppliedRecipe, String> {
    let controls = recipe.def().controls;
    if values.len() != controls.len()
        || values
            .iter()
            .zip(controls)
            .any(|(value, def)| !value.is_finite() || !(def.min..=def.max).contains(value))
    {
        return Err("suggested settings are incomplete or out of range".into());
    }
    // Work on a copy so a refused setting leaves the caller's project as it was.
    let mut staged = project.clone();
    let previous_count = staged.master.effects.len();
    use daw_core::mix_plan::{self, Edit, Outcome, Plan, Refusal};
    let edit = Edit::Recipe {
        target: RecipeTarget::Master,
        recipe,
        replace_limiters: false,
    };
    let outcome = match keys {
        None => mix_plan::apply(&mut staged, edit),
        Some((planned, current)) => {
            Plan::new(&staged, planned, edit).and_then(|plan| plan.apply(&mut staged, current))
        }
    };
    let applied = match outcome {
        Ok(Outcome::Recipe(applied)) => applied,
        Err(Refusal::Planner(reason)) => return Err(reason),
        Err(Refusal::Stale) => return Err(ASSIST_STALE.into()),
        Err(_) => return Err("the recipe could not be applied".into()),
    };
    let modules = &mut staged.master.effects[previous_count..];
    for (control, value) in values.iter().enumerate() {
        daw_core::apply_recipe_control(modules, recipe, control, *value);
    }
    for (control, (value, def)) in values.iter().zip(controls).enumerate() {
        let tolerance = ((def.max - def.min) * 0.02).max(1e-3);
        if !daw_core::read_recipe_control(modules, recipe, control)
            .is_some_and(|back| (back - value).abs() <= tolerance)
        {
            return Err("a suggested setting could not be written".into());
        }
    }
    *project = staged;
    Ok(applied)
}

impl Studio {
    fn mastering_assist_output_lines(&self) -> Vec<String> {
        let assist = &self.mastering.assist;
        let Some(output) = assist
            .output
            .as_ref()
            .filter(|_| assist.output_generation == self.project_generation)
        else {
            return Vec::new();
        };
        let baseline = assist
            .applied_output_baseline
            .as_ref()
            .filter(|(generation, _, _)| *generation == self.project_generation);
        // A region scan covers less than the exported file, so it cannot judge it.
        let full_song = baseline.filter(|(_, before, _)| !before.region);
        let ceiling = full_song.map_or(ASSIST_OUTPUT_CEILING_DBFS, |(_, _, ceiling)| *ceiling);
        let mut notes = assist_output_file_notes(
            output,
            ceiling,
            self.mastering_assist_export_note().is_some(),
        );
        if let Some((_, before, _)) = full_song {
            notes.push("comparison baseline: scan before the last guided apply".into());
            notes.extend(assist_output_verdict(before, output, ceiling));
        } else if baseline.is_some() {
            notes.push(
                "comparison uncertain: last apply used a region. analyse the full song first."
                    .into(),
            );
        }
        notes
    }

    /// Warn when the export dialog would normalize after the master chain,
    /// which could raise the level past the chain ceiling. Read-only.
    fn mastering_assist_export_note(&self) -> Option<&'static str> {
        let options = self.export_dialog.as_ref()?;
        if matches!(options.normalize, ExportNormalize::Off) {
            return None;
        }
        Some(
            "export normalization is on and may raise the level past the chain ceiling; turn it off for a mastered export",
        )
    }

    /// Per-control user values for the proposed recipe. They are session-only,
    /// survive rescans and are used by the next apply; nothing is written until then.
    fn mastering_assist_override_controls(
        &mut self,
        ui: &mut egui::Ui,
        recipe: MasteringRecipe,
        suggested: &[f32],
    ) {
        for (index, (def, suggested)) in recipe.def().controls.iter().zip(suggested).enumerate() {
            let (lo, hi) = (def.min.min(def.max), def.max.max(def.min));
            let set = self.mastering.assist.override_for(recipe, index);
            let mut value = set.unwrap_or(*suggested).clamp(lo, hi);
            let (changed, reset) = ui
                .horizontal(|ui| {
                    ui.label(egui::RichText::new(def.label).font(eg_mono(8.5)).color(EG_ASH));
                    let changed = ui
                        .add(egui::Slider::new(&mut value, lo..=hi).suffix(format!(" {}", def.unit)))
                        .help("SET THIS CONTROL", "choose your own value for this control. it is kept when you rescan and used when you apply.")
                        .changed();
                    let reset = set.is_some()
                        && ui
                            .small_button("reset")
                            .help("RESET CONTROL", "go back to the suggested value for this control.")
                            .clicked();
                    (changed, reset)
                })
                .inner;
            if changed {
                self.mastering.assist.set_override(recipe, index, value);
            } else if reset {
                self.mastering.assist.clear_override(recipe, index);
            }
        }
    }

    /// Keep only the measured numbers of a local reference. The project,
    /// undo history and analysis fingerprint are not touched, and the status
    /// text never names the file.
    fn set_mastering_assist_reference(
        &mut self,
        reference: daw_core::mastering_assist::Measurements,
    ) {
        self.mastering.assist.reference = Some(reference);
        self.status = "local reference measured in memory; it is never saved or rendered".into();
    }

    /// Explained, level-matched deltas against the local reference.
    fn mastering_assist_reference_lines(
        &mut self,
        ui: &mut egui::Ui,
        mix: &daw_core::mastering_assist::Measurements,
    ) {
        let Some(reference) = self.mastering.assist.reference.clone() else {
            return;
        };
        ui.label(
            egui::RichText::new("local reference (comparison only, not printed)")
                .font(eg_mono(8.5))
                .color(EG_ASH),
        );
        if let Some(note) = assist_passage_note(mix, &reference) {
            ui.label(egui::RichText::new(note).font(eg_mono(8.5)).color(EG_ASH));
        }
        for line in daw_core::mastering_assist::compare_reference(mix, &reference) {
            ui.label(egui::RichText::new(line).font(eg_mono(8.5)).color(EG_SMOKE));
        }
        if ui
            .small_button("clear reference")
            .help(
                "CLEAR REFERENCE",
                "forget the local reference measurements. the project is unchanged.",
            )
            .clicked()
        {
            self.mastering.assist.reference = None;
        }
    }
}

/// Say when the mix scan and the reference do not cover like passages. The
/// reference is always measured whole from its start, so a region scan or a
/// very different length makes the tonal and loudness deltas uncertain.
fn assist_passage_note(
    mix: &daw_core::mastering_assist::Measurements,
    reference: &daw_core::mastering_assist::Measurements,
) -> Option<&'static str> {
    let (a, b) = (mix.analysed_frames as f64, reference.analysed_frames as f64);
    if a <= 0.0 || b <= 0.0 {
        return Some("uncertain: one side has no measured audio, so passages cannot be compared");
    }
    if mix.region {
        return Some(
            "uncertain: the mix scan is a region preview and the reference is its whole file; passages may not match. analyze the full song to compare",
        );
    }
    if a.max(b) / a.min(b) > 1.25 {
        return Some(
            "uncertain: the mix and the reference differ in length by more than a quarter; the deltas compare unlike passages",
        );
    }
    None
}

/// Decode a local file and measure it in memory. Errors never name the file.
fn assist_measure_file(
    path: &std::path::Path,
    reference_rate: Option<u32>,
    cancel: &std::sync::atomic::AtomicBool,
) -> Result<daw_core::mastering_assist::Measurements, String> {
    let mut pass = None;
    let mut interleaved = Vec::new();
    let mut measure = |rate: u32, stereo: &[StereoFrame]| {
        // Bound time-based meter buffers before trusting file metadata.
        if !(8_000..=384_000).contains(&rate) {
            return Err(daw_engine::audio_file::AudioLoadError::InvalidSampleRate);
        }
        if cancel.load(std::sync::atomic::Ordering::Relaxed) {
            return Err(daw_engine::audio_file::AudioLoadError::Decode(
                ASSIST_CANCELLED.into(),
            ));
        }
        interleaved.clear();
        interleaved.extend(stereo.iter().flat_map(|frame| [frame.left, frame.right]));
        pass.get_or_insert_with(|| {
            daw_engine::mastering_analysis::MeasurePass::new(rate, 0, false)
        })
        .push(&interleaved);
        Ok(())
    };
    // Match reference filter responses at the mix rate. Never resample a
    // finished file before checking its actual sample peaks.
    let decoded = match reference_rate {
        Some(rate) => {
            daw_engine::audio_file::decode_to_chunks(path, rate, |block| measure(rate, block))
        }
        None => daw_engine::audio_file::decode_native_chunks(path, measure),
    };
    if cancel.load(std::sync::atomic::Ordering::Relaxed) {
        return Err(ASSIST_CANCELLED.into());
    }
    match (decoded, pass) {
        (Ok(_), Some(pass)) => Ok(pass.finish()),
        _ => Err("the audio file could not be decoded".into()),
    }
}

impl Studio {
    /// Measure a local reference on a worker. The path moves into the worker
    /// and is dropped after decoding; it is never stored, shown or logged.
    fn start_mastering_assist_reference(&mut self, path: std::path::PathBuf) {
        self.start_assist_measurement(path, Some(self.sample_rate));
        self.status = "measuring the local reference in memory…".into();
    }

    fn start_assist_measurement(&mut self, path: std::path::PathBuf, reference_rate: Option<u32>) {
        self.cancel_mastering_assist_reference();
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = std::sync::Arc::clone(&cancel);
        let (sender, receiver) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let outcome = assist_measure_file(&path, reference_rate, &flag);
            drop(path);
            let _ = sender.send(outcome);
        });
        self.mastering.assist.reference_job = Some((cancel, receiver));
        self.mastering.assist.measurement_generation = self.project_generation;
        self.mastering.assist.job_is_output = reference_rate.is_none();
    }

    /// Measure a decoded exported file on a worker. Only numbers are kept; the path is never stored.
    fn start_mastering_assist_output(&mut self, path: std::path::PathBuf) {
        self.mastering.assist.output = None;
        self.start_assist_measurement(path, None);
        self.status = "measuring the exported file in memory…".into();
    }

    fn cancel_mastering_assist_reference(&mut self) {
        if let Some((cancel, _)) = self.mastering.assist.reference_job.take() {
            cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        }
    }

    fn poll_mastering_assist_reference(&mut self) {
        let Some((cancel, receiver)) = self.mastering.assist.reference_job.take() else {
            return;
        };
        if self.mastering.assist.measurement_generation != self.project_generation {
            cancel.store(true, std::sync::atomic::Ordering::Relaxed);
            return;
        }
        match receiver.try_recv() {
            Ok(Ok(measured)) if self.mastering.assist.job_is_output => {
                self.mastering.assist.output_generation = self.project_generation;
                self.mastering.assist.output = Some(measured);
                self.status = "output file measured in memory; see the output file lines".into();
            }
            Ok(Ok(measured)) => self.set_mastering_assist_reference(measured),
            Ok(Err(error)) if self.mastering.assist.job_is_output => {
                self.status = format!("output file not measured: {error}");
            }
            Ok(Err(error)) => self.status = format!("reference not used: {error}"),
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                self.mastering.assist.reference_job = Some((cancel, receiver));
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.status = "reference measurement stopped".into();
            }
        }
    }

    fn mastering_assist_reference_entry(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new("reference").font(eg_mono(8.5)).color(EG_ASH));
            let measuring = self.mastering.assist.reference_job.is_some();
            ui.add_enabled(
                !measuring,
                egui::TextEdit::singleline(&mut self.mastering.assist.reference_entry)
                    .desired_width(160.0)
                    .hint_text("local file path"),
            )
            .help("LOCAL REFERENCE", "optional. a local audio file to compare against. it is decoded in memory, never saved, rendered or uploaded, and the path is cleared once measuring starts.");
            if measuring {
                if ui.small_button("cancel reference")
                    .help("CANCEL REFERENCE", "stop measuring the reference. the project is unchanged.")
                    .clicked()
                {
                    self.cancel_mastering_assist_reference();
                    self.status = "reference cancelled; the project is unchanged".into();
                }
            } else if ui
                .add_enabled(
                    !self.mastering.assist.reference_entry.trim().is_empty(),
                    egui::Button::new("measure reference"),
                )
                .help("MEASURE REFERENCE", "measure the local file for level-matched comparison only. it never enters the chain or the bounce.")
                .clicked()
            {
                let entry = std::mem::take(&mut self.mastering.assist.reference_entry);
                self.start_mastering_assist_reference(std::path::PathBuf::from(entry.trim()));
            }
        });
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new("exported file").font(eg_mono(8.5)).color(EG_ASH));
            let measuring = self.mastering.assist.reference_job.is_some();
            ui.add_enabled(
                !measuring,
                egui::TextEdit::singleline(&mut self.mastering.assist.output_entry)
                    .desired_width(160.0)
                    .hint_text("bounced file path"),
            )
            .help("EXPORTED FILE", "optional. a bounced file to re-measure after decoding. the path is cleared once measuring starts and never saved.");
            if ui
                .add_enabled(
                    !measuring && !self.mastering.assist.output_entry.trim().is_empty(),
                    egui::Button::new("measure output"),
                )
                .help("MEASURE OUTPUT", "decode the exported file and check its peak against the chain ceiling. shown as output file, apart from the service preview.")
                .clicked()
            {
                let entry = std::mem::take(&mut self.mastering.assist.output_entry);
                self.start_mastering_assist_output(std::path::PathBuf::from(entry.trim()));
            }
        });
    }
}

#[cfg(test)]
#[path = "studio_mastering_assist_tests.rs"]
mod tests;
