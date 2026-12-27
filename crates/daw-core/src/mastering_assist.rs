// SPDX-License-Identifier: GPL-3.0-or-later
//! Guided private mastering: bounded, reproducible rules over measurements of
//! a disposable offline mix taken before any proposed chain.
//!
//! Everything here is pure and deterministic. Measurements come from the
//! engine's offline measurement pass; suggestions only ever map onto the
//! existing [`MasteringRecipe`] chains, with values clamped to each recipe's
//! own control ranges. No loudness target is imposed, silence never counts as
//! tonal evidence, and leaving the mix untouched is always a valid outcome.
//! An optional local reference informs matched listening and explained deltas
//! only; its path and audio never enter project data.

use crate::mastering::MasteringRecipe;
use crate::model::BuiltinEffectKind;

pub const MAX_SUGGESTIONS: usize = 3;
/// Gated 400 ms windows needed before any decision (about 3.2 s of signal).
pub const MIN_GATED_WINDOWS: u32 = 8;
/// Broad balance window treated as "no change supported".
pub const LOW_MINUS_MID_MAX_DB: f32 = 4.0;
pub const HIGH_MINUS_MID_MAX_DB: f32 = -2.0;
pub const HIGH_MINUS_MID_MIN_DB: f32 = -22.0;
/// Ceiling used by suggested limiters, labelled dBFS (sample peak).
pub const SUGGESTED_CEILING_DBFS: f32 = -1.0;
/// Largest drive the alternate may propose.
pub const MAX_DRIVE_DB: f32 = 2.0;

#[derive(Clone, Debug, PartialEq, Default)]
pub struct Measurements {
    pub sample_rate: u32,
    pub analysed_frames: u64,
    pub song_frames: u64,
    /// True when only a region was scanned.
    pub region: bool,
    pub integrated_lufs: Option<f64>,
    /// 95th and 10th percentile of gated short-term loudness.
    pub short_term_high_lufs: Option<f32>,
    pub short_term_low_lufs: Option<f32>,
    pub sample_peak_dbfs: f32,
    pub true_peak_dbfs: f32,
    /// Peak minus gated RMS level.
    pub crest_db: f32,
    /// Longest continuous run of offline block readings over the candidate reduction limit.
    pub reduction_frames: u64,
    /// Position of the comparison excerpt relative to the scanned passage.
    pub audition_offset: u64,
    /// Runs of three or more flat-topped samples near or above full scale.
    pub clipped_runs: u32,
    /// Broad band balance over loudness-weighted gated windows only.
    pub low_minus_mid_db: f32,
    pub high_minus_mid_db: f32,
    pub correlation: f32,
    pub gated_windows: u32,
    pub tonal_windows: u32,
}

impl Measurements {
    pub fn coverage(&self) -> f32 {
        if self.song_frames == 0 {
            return 0.0;
        }
        (self.analysed_frames as f64 / self.song_frames as f64).clamp(0.0, 1.0) as f32
    }
}

/// What the existing master chain already does.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct MasterContext {
    pub existing_limiter: bool,
    pub existing_dynamics: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SuggestionKind {
    LowExcess,
    HarshTop,
    DarkTop,
    PeakControl,
    GentleGlue,
    StereoCheck,
}

impl SuggestionKind {
    pub const fn recipe(self) -> MasteringRecipe {
        match self {
            Self::LowExcess => MasteringRecipe::BassControl,
            Self::HarshTop => MasteringRecipe::SmoothTop,
            Self::DarkTop | Self::PeakControl | Self::GentleGlue => MasteringRecipe::CleanFinish,
            Self::StereoCheck => MasteringRecipe::StereoCheck,
        }
    }

    /// Control-label fragments this suggestion moves toward their maximum.
    const fn intent(self) -> &'static [&'static str] {
        match self {
            Self::LowExcess => &["bass", "restraint"],
            Self::HarshTop => &["focus", "soft"],
            Self::DarkTop => &["tone"],
            Self::GentleGlue => &["glue"],
            Self::PeakControl | Self::StereoCheck => &[],
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Confidence {
    Low,
    Medium,
    High,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Suggestion {
    pub kind: SuggestionKind,
    pub title: &'static str,
    pub reason: String,
    pub tradeoff: &'static str,
    pub confidence: Confidence,
    /// Intensity as a fraction of each intent control's span above default.
    pub amount: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CandidateChain {
    pub recipe: MasteringRecipe,
    pub label: &'static str,
    /// One value per recipe control, clamped to that control's range.
    pub values: Vec<f32>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Proposal {
    /// Bounded drive for the alternate chain, kept so rejection can rebuild it.
    drive_db: f32,
    /// Set when the master must not gain another limiter.
    skip_limiters: bool,
    pub suggestions: Vec<Suggestion>,
    pub notes: Vec<String>,
    pub conservative: Option<CandidateChain>,
    pub alternate: Option<CandidateChain>,
    pub coverage_label: String,
}

impl Proposal {
    pub fn untouched_only(&self) -> bool {
        self.conservative.is_none() && self.alternate.is_none()
    }
}

pub fn recipe_has_limiter(recipe: MasteringRecipe) -> bool {
    recipe
        .def()
        .modules
        .iter()
        .any(|module| module.kind == BuiltinEffectKind::Limiter)
}

/// Build bounded control values for a recipe. `strength` scales every move
/// away from the defaults; `overrides` are user-edited values that a rescan
/// must keep.
pub fn candidate_values(
    recipe: MasteringRecipe,
    suggestions: &[Suggestion],
    drive_db: f32,
    strength: f32,
    overrides: &[(usize, f32)],
) -> Vec<f32> {
    let strength = strength.clamp(0.0, 1.0);
    let def = recipe.def();
    def.controls
        .iter()
        .enumerate()
        .map(|(index, control)| {
            let label = control.label.to_ascii_lowercase();
            let mut want = control.default;
            if label.contains("drive") {
                want = control.default + drive_db.max(0.0);
            } else if label.contains("ceiling") {
                want = SUGGESTED_CEILING_DBFS;
            } else {
                for suggestion in suggestions {
                    if suggestion.kind.recipe() == recipe
                        && suggestion
                            .kind
                            .intent()
                            .iter()
                            .any(|part| label.contains(part))
                    {
                        want = control.default
                            + (control.max - control.default) * suggestion.amount.clamp(0.0, 1.0);
                    }
                }
            }
            // Strength scales tone and drive only. The ceiling is a safety bound,
            // so the rendered value must match the one the verdict judges.
            let amount = if label.contains("ceiling") {
                1.0
            } else {
                strength
            };
            let mut value = control.default + (want - control.default) * amount;
            if let Some(&(_, user)) = overrides.iter().find(|(i, _)| *i == index) {
                value = user;
            }
            let (lo, hi) = (control.min.min(control.max), control.max.max(control.min));
            value.clamp(lo, hi)
        })
        .collect()
}

fn suggestion(
    kind: SuggestionKind,
    title: &'static str,
    reason: String,
    tradeoff: &'static str,
    confidence: Confidence,
    amount: f32,
) -> Suggestion {
    Suggestion {
        kind,
        title,
        reason,
        tradeoff,
        confidence,
        amount,
    }
}

fn confidence_for(windows: u32) -> Confidence {
    if windows >= MIN_GATED_WINDOWS * 8 {
        Confidence::High
    } else if windows >= MIN_GATED_WINDOWS * 2 {
        Confidence::Medium
    } else {
        Confidence::Low
    }
}

pub fn coverage_label(m: &Measurements) -> String {
    let percent = (m.coverage() * 100.0).round();
    if m.region {
        format!("region preview: {percent:.0}% of the song scanned, incomplete coverage")
    } else if m.coverage() < 0.999 {
        format!("partial scan: {percent:.0}% of the song, incomplete coverage")
    } else {
        "full song".into()
    }
}

/// True when the mix already looks controlled: low crest with peaks near the
/// ceiling. Such mixes never receive extra drive or another limiter.
pub fn already_controlled(m: &Measurements) -> bool {
    m.crest_db < 8.0 && m.sample_peak_dbfs > SUGGESTED_CEILING_DBFS - 0.5
}

/// Drive derived from measured headroom and crest, never from a fixed target.
pub fn bounded_drive_db(m: &Measurements, ctx: MasterContext) -> f32 {
    if ctx.existing_limiter || m.clipped_runs > 0 || already_controlled(m) || m.crest_db < 9.0 {
        return 0.0;
    }
    let headroom = SUGGESTED_CEILING_DBFS - m.sample_peak_dbfs;
    (headroom * 0.5).clamp(0.0, MAX_DRIVE_DB)
}

/// Bounded rules over measured values. At most three suggestions, each with
/// the measured value in its reason; untouched is always available.
pub fn analyse(m: &Measurements, ctx: MasterContext) -> Proposal {
    let mut notes = Vec::new();
    let mut suggestions = Vec::new();
    let coverage = coverage_label(m);
    if m.region || m.coverage() < 0.999 {
        notes.push(format!(
            "{coverage}; results describe only the scanned passage"
        ));
    }
    let Some(integrated) = m
        .integrated_lufs
        .filter(|_| m.gated_windows >= MIN_GATED_WINDOWS)
    else {
        notes.push("silent or too short to measure; leaving the sound untouched".into());
        return Proposal {
            drive_db: 0.0,
            skip_limiters: true,
            suggestions,
            notes,
            conservative: None,
            alternate: None,
            coverage_label: coverage,
        };
    };
    if m.clipped_runs > 0 {
        notes.push(format!(
            "{} clipped runs are already printed in the mix; a limiter cannot undo them. fix at the source; no gain is added",
            m.clipped_runs
        ));
    }
    if m.correlation < 0.0 {
        notes.push(format!(
            "stereo correlation {:.2} suggests phase issues; check the individual track rather than the master",
            m.correlation
        ));
    }
    if ctx.existing_limiter {
        notes.push("the master already has a limiter; it is kept and no limiter is added".into());
    }
    let controlled = already_controlled(m);
    if controlled {
        notes.push(format!(
            "crest {:.1} dB with peaks at {:.1} dBFS: the mix is already controlled",
            m.crest_db, m.sample_peak_dbfs
        ));
    }
    let tonal_ok = m.tonal_windows >= MIN_GATED_WINDOWS;
    let conf = confidence_for(m.tonal_windows);
    if !tonal_ok {
        notes.push("too few loud passages for tonal evidence; tone left unchanged".into());
    } else {
        if m.low_minus_mid_db > LOW_MINUS_MID_MAX_DB {
            let excess = m.low_minus_mid_db - LOW_MINUS_MID_MAX_DB;
            suggestions.push(suggestion(
                SuggestionKind::LowExcess,
                "Restrain low end",
                format!("lows sit {:.1} dB above mids in loud passages ({excess:.1} dB beyond the broad window)", m.low_minus_mid_db),
                "less bass weight; listen for thinner kick and bass notes",
                conf,
                (excess / 8.0).clamp(0.1, 1.0),
            ));
        }
        if m.high_minus_mid_db > HIGH_MINUS_MID_MAX_DB {
            let excess = m.high_minus_mid_db - HIGH_MINUS_MID_MAX_DB;
            suggestions.push(suggestion(
                SuggestionKind::HarshTop,
                "Soften top end",
                format!("highs sit {:.1} dB relative to mids ({excess:.1} dB brighter than the broad window)", m.high_minus_mid_db),
                "less air and consonant clarity; prefer a vocal fix for isolated sibilance",
                conf,
                (excess / 8.0).clamp(0.1, 1.0),
            ));
        } else if m.high_minus_mid_db < HIGH_MINUS_MID_MIN_DB {
            let lack = HIGH_MINUS_MID_MIN_DB - m.high_minus_mid_db;
            suggestions.push(suggestion(
                SuggestionKind::DarkTop,
                "Open the tone",
                format!(
                    "highs sit {:.1} dB below mids ({lack:.1} dB darker than the broad window)",
                    -m.high_minus_mid_db
                ),
                "more brightness can expose noise and hiss",
                conf,
                (lack / 10.0).clamp(0.1, 1.0),
            ));
        }
    }
    if !ctx.existing_limiter
        && !controlled
        && m.clipped_runs == 0
        && m.sample_peak_dbfs > SUGGESTED_CEILING_DBFS
    {
        suggestions.push(suggestion(
            SuggestionKind::PeakControl,
            "Catch peaks",
            format!(
                "sample peak {:.1} dBFS exceeds the {SUGGESTED_CEILING_DBFS:.1} dBFS ceiling",
                m.sample_peak_dbfs
            ),
            "light limiting can soften the loudest transients",
            Confidence::High,
            0.0,
        ));
    }
    if !ctx.existing_dynamics
        && !controlled
        && m.crest_db > 18.0
        && let (Some(high), Some(low)) = (m.short_term_high_lufs, m.short_term_low_lufs)
    {
        suggestions.push(suggestion(
            SuggestionKind::GentleGlue,
            "Gentle glue",
            format!(
                "crest {:.1} dB and short-term range {:.1} LU; integrated {integrated:.1} LUFS",
                m.crest_db,
                high - low
            ),
            "reduces dynamics; quiet passages get relatively louder",
            Confidence::Low,
            0.25,
        ));
    }
    suggestions.truncate(MAX_SUGGESTIONS);
    let drive = bounded_drive_db(m, ctx);
    // A limiter's default drive adds gain, which clipped input must not get.
    let skip_limiters = ctx.existing_limiter || controlled || m.clipped_runs > 0;
    let recipes = chain_recipes(&suggestions, skip_limiters);
    if suggestions.is_empty() {
        notes.push(
            "no useful improvement is supported by the measurements; untouched is recommended"
                .into(),
        );
    } else if recipes.is_empty() {
        let why = if m.clipped_runs > 0 {
            "every matching chain would limit a clipped mix; fix the source instead"
        } else if ctx.existing_limiter {
            "every matching chain would add a second limiter; adjust tracks or the existing chain instead"
        } else {
            "every matching chain would limit an already controlled mix; adjust tracks instead"
        };
        notes.push(why.into());
    }
    let (conservative, alternate) = candidate_pair(&recipes, &suggestions, drive);
    Proposal {
        drive_db: drive,
        skip_limiters,
        suggestions,
        notes,
        conservative,
        alternate,
        coverage_label: coverage,
    }
}

/// The conservative and alternate chains for the supported recipes.
fn candidate_pair(
    recipes: &[MasteringRecipe],
    suggestions: &[Suggestion],
    drive_db: f32,
) -> (Option<CandidateChain>, Option<CandidateChain>) {
    let conservative = recipes.first().map(|&recipe| CandidateChain {
        recipe,
        label: "Conservative",
        values: candidate_values(recipe, suggestions, 0.0, 0.5, &[]),
    });
    let alternate = recipes
        .get(1)
        .or(recipes.first())
        .map(|&recipe| CandidateChain {
            recipe,
            label: "Alternate",
            values: candidate_values(recipe, suggestions, drive_db, 1.0, &[]),
        });
    (conservative, alternate)
}

/// The distinct recipes that the given suggestions support, in suggestion order.
/// Limiter recipes are left out when the master must not gain another limiter.
fn chain_recipes(suggestions: &[Suggestion], skip_limiters: bool) -> Vec<MasteringRecipe> {
    let mut recipes = Vec::new();
    for suggestion in suggestions {
        let recipe = suggestion.kind.recipe();
        if skip_limiters && recipe_has_limiter(recipe) {
            continue;
        }
        if !recipes.contains(&recipe) {
            recipes.push(recipe);
        }
    }
    recipes
}

/// Drop suggestions the user rejected and rebuild the candidate chains from
/// the remaining ones. With nothing left, untouched is the outcome.
pub fn without_rejected(mut proposal: Proposal, rejected: &[SuggestionKind]) -> Proposal {
    if rejected.is_empty() {
        return proposal;
    }
    let before = proposal.suggestions.len();
    proposal.suggestions.retain(|s| !rejected.contains(&s.kind));
    let recipes = chain_recipes(&proposal.suggestions, proposal.skip_limiters);
    let (conservative, alternate) =
        candidate_pair(&recipes, &proposal.suggestions, proposal.drive_db);
    proposal.conservative = conservative;
    proposal.alternate = alternate;
    for chain in proposal
        .conservative
        .iter_mut()
        .chain(proposal.alternate.iter_mut())
    {
        reset_rejected_moves(
            chain.recipe,
            &mut chain.values,
            &proposal.suggestions,
            rejected,
        );
    }
    if before > proposal.suggestions.len() && proposal.suggestions.is_empty() {
        proposal
            .notes
            .push("every suggestion was rejected; untouched playback is kept".into());
    }
    proposal
}

/// Return controls moved only by rejected suggestions to their defaults.
/// Recipes can be shared, so a surviving chain may still hold a rejected move.
/// Drive, ceiling and controls a surviving suggestion supports are kept.
fn reset_rejected_moves(
    recipe: MasteringRecipe,
    values: &mut [f32],
    surviving: &[Suggestion],
    rejected: &[SuggestionKind],
) {
    for (value, control) in values.iter_mut().zip(recipe.def().controls.iter()) {
        let label = control.label.to_ascii_lowercase();
        if label.contains("drive") || label.contains("ceiling") {
            continue;
        }
        let moves = |kind: SuggestionKind| {
            kind.recipe() == recipe && kind.intent().iter().any(|part| label.contains(part))
        };
        if rejected.iter().any(|kind| moves(*kind)) && !surviving.iter().any(|s| moves(s.kind)) {
            *value = control.default;
        }
    }
}

#[cfg(test)]
mod rebuild_tests;

/// Largest crest-factor loss tolerated before drive is backed off.
pub const VERIFY_MAX_CREST_LOSS_DB: f32 = 3.0;
/// More than this much attenuation for a continuous 400 ms calls for less drive.
pub const VERIFY_MAX_REDUCTION_DB: f32 = 3.0;
/// Bounded back-off step per verification pass.
pub const VERIFY_DRIVE_STEP_DB: f32 = 0.5;

/// Verify a rendered candidate against the pre-chain measurements. Drive is
/// reduced by one bounded step for sustained reduction, lost transients or a peak that
/// exceeds the ceiling. Ceilings are sample-peak dBFS, not true peak.
/// Signal integrity wins over reaching a level target; shortfalls are explained.
pub fn verify_backoff(
    drive_db: f32,
    achieved: &Measurements,
    before: &Measurements,
    ceiling_dbfs: f32,
) -> (f32, Vec<String>) {
    let mut notes = Vec::new();
    let drive = drive_db.max(0.0);
    if !verifiable(drive_db, achieved, before, ceiling_dbfs) {
        notes.push("not verified: the render has a number that cannot be read".into());
        return (0.0, notes);
    }
    let crest_loss = before.crest_db - achieved.crest_db;
    let (crest_breach, peak_breach, sustained) = breaches(achieved, before, ceiling_dbfs);
    if !crest_breach && !peak_breach && !sustained {
        notes.push(format!(
            "verified: crest change {:+.1} dB, sample peak {:.1} dBFS within the {ceiling_dbfs:.1} dBFS ceiling",
            -crest_loss, achieved.sample_peak_dbfs
        ));
        return (drive, notes);
    }
    if crest_breach {
        notes.push(format!(
            "transients lost {crest_loss:.1} dB of crest (limit {VERIFY_MAX_CREST_LOSS_DB:.1} dB); drive reduced"
        ));
    }
    if peak_breach {
        notes.push(format!(
            "sample peak {:.1} dBFS exceeds the {ceiling_dbfs:.1} dBFS ceiling (dBFS, not true peak); drive reduced",
            achieved.sample_peak_dbfs
        ));
    }
    if sustained {
        notes.push(format!(
            "sustained gain reduction above {VERIFY_MAX_REDUCTION_DB:.1} dB for at least 400 ms"
        ));
    }
    let next = (drive - VERIFY_DRIVE_STEP_DB).max(0.0);
    if next == 0.0 && drive == 0.0 {
        notes.push("no drive left to remove; the target level is not reached and signal integrity is prioritised".into());
    }
    (next, notes)
}

/// Verdict on one rendered candidate. Only `Verified` may be applied.
#[derive(Clone, Debug, PartialEq)]
pub enum Verification {
    Verified { drive_db: f32, notes: Vec<String> },
    Retry { drive_db: f32, notes: Vec<String> },
    Failed { notes: Vec<String> },
}

/// A non-finite number would slip past every threshold comparison.
fn verifiable(drive_db: f32, achieved: &Measurements, before: &Measurements, ceiling: f32) -> bool {
    [
        drive_db,
        ceiling,
        before.crest_db,
        achieved.crest_db,
        achieved.sample_peak_dbfs,
    ]
    .iter()
    .all(|v| v.is_finite())
}

/// (transients collapsed, sample peak over the ceiling, sustained gain reduction)
fn breaches(achieved: &Measurements, before: &Measurements, ceiling: f32) -> (bool, bool, bool) {
    let crest_loss = before.crest_db - achieved.crest_db;
    (
        before.integrated_lufs.is_some() && crest_loss > VERIFY_MAX_CREST_LOSS_DB,
        achieved.sample_peak_dbfs > (ceiling + 0.05).min(0.0),
        achieved.reduction_frames > 0
            && achieved.reduction_frames >= (u64::from(achieved.sample_rate) * 2).div_ceil(5),
    )
}

/// Typed form of `verify_backoff`: an empty, silent or unreadable render, or a
/// breach with no drive left to remove, fails instead of passing at zero drive.
pub fn verify_candidate(
    drive_db: f32,
    achieved: &Measurements,
    before: &Measurements,
    ceiling_dbfs: f32,
) -> Verification {
    // A silent or empty 'before' gives nothing to compare against.
    let silent = achieved.analysed_frames == 0
        || before.analysed_frames == 0
        || !before.integrated_lufs.is_some_and(f64::is_finite)
        || !achieved.integrated_lufs.is_some_and(f64::is_finite);
    if silent || !verifiable(drive_db, achieved, before, ceiling_dbfs) {
        return Verification::Failed {
            notes: vec!["not verified: the render is empty, silent or unreadable".into()],
        };
    }
    // Equal frame counts at different rates are different passages.
    if achieved.sample_rate != before.sample_rate {
        return Verification::Failed {
            notes: vec!["not verified: the render and the scan use different sample rates".into()],
        };
    }
    // Peak and crest of passages of different length are not comparable.
    if achieved.analysed_frames != before.analysed_frames {
        return Verification::Failed {
            notes: vec!["not verified: the render and the scan cover different lengths".into()],
        };
    }
    let (crest, peak, sustained) = breaches(achieved, before, ceiling_dbfs);
    let (next, mut notes) = verify_backoff(drive_db, achieved, before, ceiling_dbfs);
    if !crest && !peak && !sustained {
        if let (Some(note), Some(lufs)) = (notes.last_mut(), achieved.integrated_lufs) {
            use std::fmt::Write as _;
            let _ = write!(note, ", {lufs:.1} LUFS integrated");
        }
        Verification::Verified {
            drive_db: next,
            notes,
        }
    } else if drive_db > 0.0 {
        Verification::Retry {
            drive_db: next,
            notes,
        }
    } else {
        Verification::Failed { notes }
    }
}

/// Peak limit a rendered candidate is judged against. A chain with a limiter
/// must respect its own ceiling. A chain without one cannot pull peaks down,
/// so allow an existing hot mix up to full scale but never above it.
pub fn verification_ceiling_dbfs(
    has_limiter: bool,
    ceiling_dbfs: f32,
    before: &Measurements,
) -> f32 {
    if !has_limiter && ceiling_dbfs.is_finite() && before.sample_peak_dbfs.is_finite() {
        ceiling_dbfs.max(before.sample_peak_dbfs).min(0.0)
    } else {
        ceiling_dbfs
    }
}

/// Most renders one verification may spend before it gives up.
pub const VERIFY_MAX_RENDERS: usize = 5;

/// Refuse a drive or ceiling that no render can be judged against. A NaN
/// limit compares false with every peak, so it must never reach a verdict.
pub fn check_verify_inputs(drive_db: f32, ceiling_dbfs: f32) -> Result<(), String> {
    if drive_db.is_finite() && ceiling_dbfs.is_finite() {
        Ok(())
    } else {
        Err("not verified: the drive or ceiling is not a number".to_string())
    }
}

/// Render, judge and back the drive off until a candidate verifies. `render`
/// renders the chain at the given drive; its error (including cancel) ends the
/// run. A `Verified` drive is always one that was rendered and judged.
pub fn verify_render_loop(
    drive_db: f32,
    before: &Measurements,
    ceiling_dbfs: f32,
    render: &mut dyn FnMut(f32) -> Result<Measurements, String>,
) -> Result<Verification, String> {
    check_verify_inputs(drive_db, ceiling_dbfs)?;
    let mut drive = drive_db;
    let mut log = Vec::new();
    for _ in 0..VERIFY_MAX_RENDERS {
        let achieved = render(drive)?;
        match verify_candidate(drive, &achieved, before, ceiling_dbfs) {
            Verification::Verified { notes, .. } => {
                log.extend(notes);
                return Ok(Verification::Verified {
                    drive_db: drive,
                    notes: log,
                });
            }
            Verification::Retry {
                drive_db: next,
                notes,
            } => {
                log.extend(notes);
                if !next.is_finite() || next >= drive {
                    break;
                }
                drive = next;
            }
            Verification::Failed { notes } => {
                log.extend(notes);
                break;
            }
        }
    }
    log.push("not verified: the candidate still breaches its limits".into());
    Ok(Verification::Failed { notes: log })
}

/// [`verify_render_loop`] over whole control vectors. The returned vector is
/// the one that was rendered and judged, and is present only when verified.
pub fn verify_rendered_chain(
    drive_db: f32,
    before: &Measurements,
    ceiling_dbfs: f32,
    values_for: &mut dyn FnMut(f32) -> Vec<f32>,
    render: &mut dyn FnMut(&[f32]) -> Result<Measurements, String>,
) -> Result<(Verification, Option<Vec<f32>>), String> {
    let mut last: Vec<f32> = Vec::new();
    let mut unchanged = false;
    let verdict = verify_render_loop(drive_db, before, ceiling_dbfs, &mut |drive| {
        let values = values_for(drive);
        if values.iter().any(|value| !value.is_finite()) {
            return Err("suggested settings are not finite".to_string());
        }
        // An override, zero strength or clamping can pin every control, so
        // backing off would only render the same chain again.
        if !last.is_empty()
            && values
                .iter()
                .map(|value| value.to_bits())
                .eq(last.iter().map(|value| value.to_bits()))
        {
            unchanged = true;
            return Err("backing off cannot change these settings".to_string());
        }
        let achieved = render(&values)?;
        last = values;
        Ok(achieved)
    });
    if unchanged {
        let notes = vec![
            "not verified: the candidate breaches its limits and backing off cannot change it"
                .to_string(),
        ];
        return Ok((Verification::Failed { notes }, None));
    }
    let verdict = verdict?;
    let verified = matches!(verdict, Verification::Verified { .. }).then_some(last);
    Ok((verdict, verified))
}

/// Attenuation-only matching: the louder of mix and reference is turned down
/// so both play at the same integrated loudness. Returns (mix, reference)
/// trims in dB, both at or below zero. Monitor-only; never printed.
pub fn match_trims_db(mix_lufs: f64, reference_lufs: f64) -> (f32, f32) {
    let delta = (mix_lufs - reference_lufs) as f32;
    // A silent or broken measurement must never become a monitor gain.
    if !delta.is_finite() {
        return (0.0, 0.0);
    }
    if delta > 0.0 {
        (-delta, 0.0)
    } else {
        (0.0, delta)
    }
}

/// Explained deltas between like measurements of the mix and a local
/// reference. Uncertain when either side has too little gated material.
pub fn compare_reference(mix: &Measurements, reference: &Measurements) -> Vec<String> {
    let (Some(a), Some(b)) = (mix.integrated_lufs, reference.integrated_lufs) else {
        return vec!["reference or mix is silent or too short; no comparison".into()];
    };
    let mut lines = Vec::new();
    if mix.region {
        lines.push(
            "uncertain: the mix scan covers only one region; deltas describe that passage".into(),
        );
    }
    if reference.region {
        lines.push(
            "uncertain: the reference covers only part of its file; deltas describe that passage"
                .into(),
        );
    }
    if mix.tonal_windows < MIN_GATED_WINDOWS || reference.tonal_windows < MIN_GATED_WINDOWS {
        lines.push("uncertain: too few loud passages on one side to compare tone".into());
        // No tonal deltas from too little material; loudness is still measured.
        lines.push(format!("loudness: mix {a:.1} lufs, reference {b:.1} lufs"));
        return lines;
    }
    if mix.region {
        lines.push("uncertain: the mix scan is a region preview, so its passages may not match the reference".into());
    }
    let seconds = |m: &Measurements| match m.sample_rate {
        0 => 0.0,
        rate => m.analysed_frames as f64 / rate as f64,
    };
    let (mix_secs, reference_secs) = (seconds(mix), seconds(reference));
    let (long, short) = (mix_secs.max(reference_secs), mix_secs.min(reference_secs));
    if short <= 0.0 || long / short >= 4.0 {
        lines.push("uncertain: the mix and reference lengths differ a lot, so the passages are not like for like".into());
    }
    let (mt, rt) = match_trims_db(a, b);
    lines.push(format!(
        "suggested trims for a level match (monitor only) · mix {mt:+.2} dB, reference {rt:+.2} dB"
    ));
    lines.push(format!(
        "lows vs mids: mix {:+.1} dB, reference {:+.1} dB",
        mix.low_minus_mid_db, reference.low_minus_mid_db
    ));
    lines.push(format!(
        "highs vs mids: mix {:+.1} dB, reference {:+.1} dB",
        mix.high_minus_mid_db, reference.high_minus_mid_db
    ));
    lines.push(format!(
        "crest: mix {:.1} dB, reference {:.1} dB",
        mix.crest_db, reference.crest_db
    ));
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base() -> Measurements {
        Measurements {
            sample_rate: 48_000,
            analysed_frames: 48_000 * 60,
            song_frames: 48_000 * 60,
            integrated_lufs: Some(-16.0),
            short_term_high_lufs: Some(-13.0),
            short_term_low_lufs: Some(-20.0),
            sample_peak_dbfs: -3.0,
            true_peak_dbfs: -2.5,
            crest_db: 13.0,
            low_minus_mid_db: 1.0,
            high_minus_mid_db: -10.0,
            correlation: 0.8,
            gated_windows: 120,
            tonal_windows: 120,
            ..Measurements::default()
        }
    }

    #[test]
    fn adv_q39_reference_length_is_compared_in_seconds() {
        let at = |rate, frames| Measurements {
            sample_rate: rate,
            analysed_frames: frames,
            ..base()
        };
        let warns = |mix: &Measurements, reference: &Measurements| {
            compare_reference(mix, reference)
                .iter()
                .any(|line| line.contains("lengths differ"))
        };
        let mix = at(44_100, 44_100 * 60);
        // The same minute at a much higher rate is like for like.
        assert!(!warns(&mix, &at(192_000, 192_000 * 60)));
        // Equal frame counts can still be very different durations.
        assert!(warns(&mix, &at(192_000, 44_100 * 60)));
        // An unknown rate cannot support a duration match.
        assert!(warns(&mix, &at(0, 44_100 * 60)));
    }

    #[test]
    fn adv_q39_region_or_mismatched_reference_comparison_is_uncertain() {
        let full = base();
        let reference = base();
        let ok = compare_reference(&full, &reference);
        assert!(!ok.iter().any(|l| l.contains("uncertain")));
        let region = Measurements {
            region: true,
            ..base()
        };
        assert!(
            compare_reference(&region, &reference)
                .iter()
                .any(|l| l.contains("region preview"))
        );
        let short = Measurements {
            analysed_frames: 48_000 * 10,
            ..base()
        };
        assert!(
            compare_reference(&full, &short)
                .iter()
                .any(|l| l.contains("lengths differ"))
        );
    }

    #[test]
    fn adv_q39_silent_input_is_untouched_with_no_gain() {
        let proposal = analyse(&Measurements::default(), MasterContext::default());
        assert!(proposal.suggestions.is_empty());
        assert!(proposal.untouched_only());
        assert!(!proposal.notes.is_empty());
    }

    #[test]
    fn adv_q39_low_heavy_is_bounded_explained_and_repeatable() {
        let mut m = base();
        m.low_minus_mid_db = 10.0;
        let first = analyse(&m, MasterContext::default());
        let second = analyse(&m, MasterContext::default());
        assert_eq!(first, second);
        assert!(first.suggestions.len() <= MAX_SUGGESTIONS);
        let low = first
            .suggestions
            .iter()
            .find(|s| s.kind == SuggestionKind::LowExcess)
            .expect("low suggestion");
        assert!(low.reason.contains("10.0"));
        let chain = first.conservative.expect("candidate");
        let def = chain.recipe.def();
        assert_eq!(chain.values.len(), def.controls.len());
        for (value, control) in chain.values.iter().zip(def.controls) {
            assert!(
                *value >= control.min.min(control.max) && *value <= control.max.max(control.min)
            );
        }
    }

    #[test]
    fn adv_q39_spectrally_different_inputs_differ() {
        let mut dark = base();
        dark.high_minus_mid_db = -30.0;
        let mut low = base();
        low.low_minus_mid_db = 10.0;
        let a = analyse(&dark, MasterContext::default());
        let b = analyse(&low, MasterContext::default());
        assert_ne!(a.suggestions[0].kind, b.suggestions[0].kind);
    }

    #[test]
    fn adv_q39_controlled_master_gets_no_limiter_or_drive() {
        let mut m = base();
        m.crest_db = 6.0;
        m.sample_peak_dbfs = -0.6;
        m.low_minus_mid_db = 10.0;
        let ctx = MasterContext {
            existing_limiter: true,
            existing_dynamics: true,
        };
        assert_eq!(bounded_drive_db(&m, ctx), 0.0);
        let proposal = analyse(&m, ctx);
        for chain in [&proposal.conservative, &proposal.alternate]
            .into_iter()
            .flatten()
        {
            assert!(!recipe_has_limiter(chain.recipe));
        }
    }

    #[test]
    fn adv_q39_clipped_input_gets_no_drive_and_warning() {
        let mut m = base();
        m.clipped_runs = 4;
        assert_eq!(bounded_drive_db(&m, MasterContext::default()), 0.0);
        let proposal = analyse(&m, MasterContext::default());
        assert!(proposal.notes.iter().any(|n| n.contains("clipped")));
    }

    #[test]
    fn adv_q39_rejected_suggestion_removes_its_chain() {
        let mut m = base();
        m.low_minus_mid_db = 10.0;
        let proposal = analyse(&m, MasterContext::default());
        assert!(proposal.conservative.is_some());
        let kept = without_rejected(proposal, &[SuggestionKind::LowExcess]);
        assert!(
            kept.suggestions
                .iter()
                .all(|s| s.kind != SuggestionKind::LowExcess)
        );
        for chain in [&kept.conservative, &kept.alternate].into_iter().flatten() {
            assert!(
                kept.suggestions
                    .iter()
                    .any(|s| s.kind.recipe() == chain.recipe)
            );
        }
        if kept.suggestions.is_empty() {
            assert!(kept.untouched_only());
            assert!(kept.notes.iter().any(|n| n.contains("rejected")));
        }
        let same = analyse(&m, MasterContext::default());
        assert_eq!(
            without_rejected(analyse(&m, MasterContext::default()), &[]),
            same
        );
    }

    #[test]
    fn adv_q39_verify_backoff_is_bounded_and_explained() {
        let before = base();
        let mut hit = base();
        hit.crest_db = before.crest_db - 5.0;
        let (drive, notes) = verify_backoff(2.0, &hit, &before, -1.0);
        assert!((drive - 1.5).abs() < 1e-6);
        assert!(notes.iter().any(|n| n.contains("transients")));
        let (zero, notes) = verify_backoff(0.0, &hit, &before, -1.0);
        assert_eq!(zero, 0.0);
        assert!(notes.iter().any(|n| n.contains("integrity")));
        let (same, ok) = verify_backoff(1.0, &before, &before, -1.0);
        assert_eq!(same, 1.0);
        assert!(ok[0].contains("verified"));
        let mut loud = base();
        loud.sample_peak_dbfs = 0.0;
        let (_, peak) = verify_backoff(1.0, &loud, &before, -1.0);
        assert!(peak.iter().any(|n| n.contains("dBFS, not true peak")));
    }

    #[test]
    fn adv_q39_reference_match_is_attenuation_only() {
        let (mix, reference) = match_trims_db(-14.0, -20.02);
        assert!(mix <= 0.0 && reference == 0.0);
        assert!((mix + 6.02).abs() < 0.02);
        let (mix, reference) = match_trims_db(-20.0, -14.0);
        assert!(mix == 0.0 && reference < 0.0);
    }
}
