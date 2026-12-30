// SPDX-License-Identifier: GPL-3.0-or-later
//! Beats warp mode (brief 240 slice 7): transient-preserving slicing.
//!
//! Beats does not run the spectral stretcher. On the control thread, before
//! the graph is published, [`BeatsLaneClip::new`] finds the transients in the
//! clip's source window and cuts it into slices at them. Each slice starts at
//! the timeline position the warp (ratio, follow-tempo map or saved
//! piecewise map) gives its first source frame, and then plays at the
//! original speed and pitch:
//!
//! * **Faster** (the slice's timeline span is shorter than its source): the
//!   slice is cut at the next slice's start. Its remaining audio keeps playing
//!   for [`CROSSFADE_SECONDS`] and fades out under the next slice, which
//!   starts at full level so its attack is untouched.
//! * **Slower** (the span is longer): when the slice's audio runs out, its
//!   tail loops (crossfaded at every wrap) and fades to silence by the next
//!   slice's start.
//! * **Unchanged** (equal spans): the source plays sample for sample, so a 1x
//!   Beats clip renders exactly like the unwarped clip.
//!
//! The rendered frame is a pure function of the clip-relative position. Seek,
//! loop wrap and restart need no pre-roll, block size does not change the
//! output, and playback and export are identical. The callback path does a
//! binary search over the prepared slice table and reads the shared source;
//! it never allocates or locks.

use std::{io, sync::Arc};

use super::{LaneClipPlacement, StereoFrame, WarpPlaybackMap};

/// Length of the fade between an outgoing slice and the next one, and of the
/// crossfade at each tail-loop wrap.
pub const CROSSFADE_SECONDS: f64 = 0.005;
/// Detector analysis hop: 1 ms windows.
const HOP_SECONDS: f64 = 0.001;
/// Windows of history an onset must rise above.
const HISTORY_WINDOWS: usize = 10;
/// A window is an onset when its peak is at least this many times the mean
/// peak of the preceding history and above [`ONSET_FLOOR`].
const ONSET_RISE: f32 = 2.0;
/// Peak level (linear) below which no onset is reported (about -34 dBFS).
const ONSET_FLOOR: f32 = 0.02;
/// Shortest distance between two onsets.
const MIN_ONSET_GAP_SECONDS: f64 = 0.03;
/// Longest tail-loop window.
const MAX_TAIL_LOOP_SECONDS: f64 = 0.05;

/// One prepared slice. Source frames are absolute indices into the decoded
/// source; output frames are clip-relative.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BeatSlice {
    pub source_start: u64,
    pub source_len: u64,
    pub output_start: u64,
    pub output_len: u64,
    /// Tail-loop window and its wrap crossfade, used only when the slice is
    /// longer on the timeline than in the source. Zero window: silent fill.
    loop_len: u64,
    loop_fade: u64,
}

/// One prepared Beats Arrangement voice. Build and drop on the control thread.
pub struct BeatsLaneClip {
    pub(super) placement: LaneClipPlacement,
    /// Identity of the source buffer (for graph state keys).
    pub(super) source_id: usize,
    source: Arc<[StereoFrame]>,
    slices: Box<[BeatSlice]>,
    crossfade: u64,
}

impl BeatsLaneClip {
    pub(super) fn is_shared(&self) -> bool {
        crate::process::is_shared(self)
            && crate::process::is_shared(Arc::as_ptr(&self.source))
            && super::shared::shared_slice(&self.slices)
    }
}

impl std::fmt::Debug for BeatsLaneClip {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BeatsLaneClip")
            .field("placement", &self.placement)
            .field("slices", &self.slices.len())
            .finish_non_exhaustive()
    }
}

impl BeatsLaneClip {
    /// Builds the slice table. `speed` is source frames per timeline frame
    /// and is used when `map` is `None`; a map (absolute source frames at the
    /// output rate) governs otherwise. Control thread only: allocates.
    pub fn new(
        placement: LaneClipPlacement,
        source: Arc<[StereoFrame]>,
        sample_rate: u32,
        speed: f64,
        map: Option<Arc<WarpPlaybackMap>>,
    ) -> io::Result<Self> {
        let invalid = |reason: &str| io::Error::new(io::ErrorKind::InvalidInput, reason.to_owned());
        if placement.play.reversed || placement.play.rate != 1.0 {
            return Err(invalid(
                "Beats clips carry their speed in the warp, not ClipPlayback",
            ));
        }
        if sample_rate == 0 {
            return Err(invalid("Beats needs a positive sample rate"));
        }
        let length = placement.end_frame.saturating_sub(placement.start_frame);
        let timing = match map.as_deref() {
            Some(map) => {
                if map.end_frame() != length {
                    return Err(invalid(
                        "warp schedule endpoint must match the clip duration",
                    ));
                }
                Timing::Map(map.points())
            }
            None => {
                if !speed.is_finite()
                    || !(daw_stretch::MIN_SPEED..=daw_stretch::MAX_SPEED).contains(&speed)
                {
                    return Err(invalid("Beats speed is outside the supported range"));
                }
                Timing::Ratio {
                    offset: placement.source_offset_frames,
                    speed,
                }
            }
        };
        let begin = timing.source_at_output(0);
        let mapped_end = timing.source_at_output(length);
        let end = mapped_end.min(source.len() as u64);
        if length == 0 || begin >= end {
            return Err(invalid("Beats clip has no source audio in its window"));
        }
        let render_end = if end < mapped_end {
            timing.output_at_source(end).clamp(1, length)
        } else {
            length
        };
        let onsets = detect_onsets(&source, begin, end, sample_rate);
        let crossfade = ((CROSSFADE_SECONDS * f64::from(sample_rate)).round() as u64).max(1);
        let max_loop = ((MAX_TAIL_LOOP_SECONDS * f64::from(sample_rate)).round() as u64).max(2);
        let mut starts: Vec<(u64, u64)> = Vec::with_capacity(onsets.len() + 1);
        starts.push((begin, 0));
        for onset in onsets {
            let output = timing.output_at_source(onset);
            if output > starts.last().map_or(0, |&(_, o)| o) && output < render_end {
                starts.push((onset, output));
            }
        }
        let slices = starts
            .iter()
            .enumerate()
            .map(|(index, &(source_start, output_start))| {
                let (source_end, output_end) =
                    starts.get(index + 1).copied().unwrap_or((end, render_end));
                let source_len = source_end - source_start;
                let output_len = output_end - output_start;
                let loop_len = (source_len / 2).min(max_loop);
                let loop_len = if loop_len >= 2 { loop_len } else { 0 };
                BeatSlice {
                    source_start,
                    source_len,
                    output_start,
                    output_len,
                    loop_len,
                    loop_fade: crossfade.min(loop_len / 2),
                }
            })
            .collect();
        Ok(Self {
            placement,
            source_id: source.as_ptr() as usize,
            source,
            slices,
            crossfade,
        })
    }

    /// The prepared slices, in timeline order.
    pub fn slices(&self) -> &[BeatSlice] {
        &self.slices
    }

    /// Realtime safe: no allocation, no locks.
    pub(super) fn sample(&self, position: u64) -> StereoFrame {
        let length = self
            .placement
            .end_frame
            .saturating_sub(self.placement.start_frame);
        let Some(relative) = position
            .checked_sub(self.placement.start_frame)
            .filter(|relative| *relative < length)
        else {
            return StereoFrame::ZERO;
        };
        let index = self
            .slices
            .partition_point(|slice| slice.output_start <= relative)
            .saturating_sub(1);
        let slice = &self.slices[index];
        let elapsed = relative - slice.output_start;
        if elapsed >= slice.output_len {
            return StereoFrame::ZERO;
        }
        let mut pcm = self.body(slice, elapsed);
        if index > 0 {
            let previous = &self.slices[index - 1];
            pcm.add(self.tail(previous, relative - previous.output_start));
        }
        self.placement.apply_envelope(pcm, position)
    }

    fn read(&self, frame: u64) -> StereoFrame {
        usize::try_from(frame)
            .ok()
            .and_then(|frame| self.source.get(frame))
            .copied()
            .unwrap_or(StereoFrame::ZERO)
    }

    /// The slice's own output at `elapsed` frames into its timeline span.
    fn body(&self, slice: &BeatSlice, elapsed: u64) -> StereoFrame {
        if slice.output_len <= slice.source_len {
            return self.read(slice.source_start + elapsed);
        }
        // Slower: play through, then loop the tail and fade to silence.
        let (len, window, fade) = (slice.source_len, slice.loop_len, slice.loop_fade);
        if window == 0 {
            return if elapsed < len {
                self.read(slice.source_start + elapsed)
            } else {
                StereoFrame::ZERO
            };
        }
        let loop_start = slice.source_start + len - window;
        let pcm = if elapsed < len - window {
            self.read(slice.source_start + elapsed)
        } else {
            let cycle = (elapsed - (len - window)) % window;
            let current = self.read(loop_start + cycle);
            if cycle + fade >= window && fade > 0 {
                // Blend toward the frames just before the loop start so the
                // wrap back to `loop_start` continues without a jump.
                let into = (cycle + fade + 1 - window) as f32 / (fade + 1) as f32;
                let earlier = self.read(loop_start + cycle - window);
                StereoFrame {
                    left: current.left * (1.0 - into) + earlier.left * into,
                    right: current.right * (1.0 - into) + earlier.right * into,
                }
            } else {
                current
            }
        };
        if elapsed < len {
            pcm
        } else {
            let fill = slice.output_len - len;
            pcm.scaled(1.0 - (elapsed - len) as f32 / fill as f32)
        }
    }

    /// A cut slice's audio past its timeline end, fading out under the next.
    fn tail(&self, slice: &BeatSlice, elapsed: u64) -> StereoFrame {
        let past = elapsed.saturating_sub(slice.output_len);
        if slice.output_len >= slice.source_len
            || elapsed < slice.output_len
            || elapsed >= slice.source_len
            || past >= self.crossfade
        {
            return StereoFrame::ZERO;
        }
        self.read(slice.source_start + elapsed)
            .scaled(1.0 - past as f32 / self.crossfade as f32)
    }
}

/// Clip-relative timeline frames to absolute source frames.
enum Timing<'a> {
    Ratio { offset: u64, speed: f64 },
    Map(&'a [super::WarpMapPoint]),
}

impl Timing<'_> {
    fn source_at_output(&self, output: u64) -> u64 {
        match *self {
            Self::Ratio { offset, speed } => {
                offset.saturating_add((output as f64 * speed).round() as u64)
            }
            Self::Map(points) => {
                let end = points
                    .partition_point(|p| p.output_frame < output)
                    .clamp(1, points.len() - 1);
                let (a, b) = (points[end - 1], points[end]);
                let t = (output.min(b.output_frame).saturating_sub(a.output_frame)) as f64
                    / (b.output_frame - a.output_frame) as f64;
                (a.source_frame as f64 + t * (b.source_frame - a.source_frame) as f64).round()
                    as u64
            }
        }
    }

    fn output_at_source(&self, source: u64) -> u64 {
        match *self {
            Self::Ratio { offset, speed } => {
                (source.saturating_sub(offset) as f64 / speed).round() as u64
            }
            Self::Map(points) => {
                let end = points
                    .partition_point(|p| p.source_frame < source)
                    .clamp(1, points.len() - 1);
                let (a, b) = (points[end - 1], points[end]);
                let t = (source.clamp(a.source_frame, b.source_frame) - a.source_frame) as f64
                    / (b.source_frame - a.source_frame) as f64;
                (a.output_frame as f64 + t * (b.output_frame - a.output_frame) as f64).round()
                    as u64
            }
        }
    }
}

/// Transient onsets (absolute source frames) in `begin..end`, excluding the
/// window start itself. A 1 ms peak envelope marks a window whose peak rises
/// [`ONSET_RISE`] times above the mean of the previous 10 ms; the onset is the
/// first sample in that window (or the one before) that crosses a tenth of the
/// rise. Deterministic and control-thread only.
pub fn detect_onsets(source: &[StereoFrame], begin: u64, end: u64, sample_rate: u32) -> Vec<u64> {
    let end = end.min(source.len() as u64);
    if begin >= end || sample_rate == 0 {
        return Vec::new();
    }
    let level = |frame: &StereoFrame| {
        let peak = frame.left.abs().max(frame.right.abs());
        if peak.is_finite() { peak } else { 0.0 }
    };
    let window = &source[begin as usize..end as usize];
    let hop = ((HOP_SECONDS * f64::from(sample_rate)).round() as usize).max(1);
    let gap = (MIN_ONSET_GAP_SECONDS * f64::from(sample_rate)).round() as u64;
    let peaks: Vec<f32> = window
        .chunks(hop)
        .map(|chunk| chunk.iter().map(level).fold(0.0, f32::max))
        .collect();
    let mut onsets = Vec::new();
    // The window start is slice 0 already; the first onset may follow it
    // closely (an attack a few milliseconds into the trimmed clip).
    let mut last: Option<u64> = None;
    for (k, &peak) in peaks.iter().enumerate() {
        // Sound in the first window is slice 0's own start.
        if k == 0 {
            continue;
        }
        let history = &peaks[k.saturating_sub(HISTORY_WINDOWS)..k];
        let before = history.iter().sum::<f32>() / history.len() as f32;
        if peak < ONSET_FLOOR || peak < ONSET_RISE * before {
            continue;
        }
        let threshold = before + 0.1 * (peak - before);
        let from = k.saturating_sub(1) * hop;
        let to = ((k + 1) * hop).min(window.len());
        let Some(at) = window[from..to].iter().position(|f| level(f) > threshold) else {
            continue;
        };
        let onset = begin + (from + at) as u64;
        if onset > begin && last.is_none_or(|last| onset >= last + gap) {
            onsets.push(onset);
            last = Some(onset);
        }
    }
    onsets
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::{ClipPlayback, WarpMapPoint};
    use daw_core::CrossfadeCurve;

    const RATE: u32 = 48_000;
    const SPACING: u64 = 12_000;
    const CLICKS: u64 = 8;

    /// A quiet 110 Hz bed with a decaying 2 kHz click every 250 ms.
    fn click_track() -> (Arc<[StereoFrame]>, Vec<u64>) {
        let frames = SPACING * CLICKS + RATE as u64;
        let clicks: Vec<u64> = (0..CLICKS).map(|i| 1_000 + i * SPACING).collect();
        let pcm = (0..frames)
            .map(|n| {
                let t = n as f32 / RATE as f32;
                let mut value = 0.01 * (std::f32::consts::TAU * 110.0 * t).sin();
                if let Some(&click) = clicks.iter().rev().find(|&&c| c <= n) {
                    let age = (n - click) as f32 / RATE as f32;
                    value +=
                        0.8 * (std::f32::consts::TAU * 2_000.0 * age).sin() * (-age * 300.0).exp();
                }
                StereoFrame {
                    left: value,
                    right: value,
                }
            })
            .collect();
        (pcm, clicks)
    }

    fn placement(length: u64, offset: u64) -> LaneClipPlacement {
        LaneClipPlacement {
            start_frame: 0,
            end_frame: length,
            source_offset_frames: offset,
            gain: 1.0,
            fade_in_frames: 0,
            fade_out_frames: 0,
            crossfade_frames: 0,
            crossfade_curve: CrossfadeCurve::EqualPower,
            play: ClipPlayback::NORMAL,
        }
    }

    fn render(clip: &BeatsLaneClip, length: u64) -> Vec<StereoFrame> {
        (0..length).map(|frame| clip.sample(frame)).collect()
    }

    /// First frame at or after `from` whose level exceeds `threshold`.
    fn first_above(pcm: &[StereoFrame], from: u64, threshold: f32) -> u64 {
        from + pcm[from as usize..]
            .iter()
            .position(|f| f.left.abs() > threshold)
            .unwrap() as u64
    }

    /// Worst distance (frames) between each click's rendered attack and its
    /// warped target. `target` maps a source frame to a clip-relative frame.
    fn worst_transient_error(
        clip: &BeatsLaneClip,
        source: &[StereoFrame],
        clicks: &[u64],
        length: u64,
        target: impl Fn(u64) -> f64,
    ) -> f64 {
        let output = render(clip, length);
        let mut worst = 0.0_f64;
        let mut checked = 0;
        for &click in clicks {
            let attack = first_above(source, click.saturating_sub(10), 0.3);
            let expected = target(attack);
            if expected + 100.0 >= length as f64 {
                continue;
            }
            let found = first_above(&output, (expected as u64).saturating_sub(200), 0.3);
            worst = worst.max((found as f64 - expected).abs());
            checked += 1;
        }
        assert!(checked >= 3, "too few transients inside the clip");
        worst
    }

    #[test]
    fn beats_detects_each_click_onset_within_a_millisecond() {
        let (source, clicks) = click_track();
        let onsets = detect_onsets(&source, 0, source.len() as u64, RATE);
        assert_eq!(onsets.len(), clicks.len(), "{onsets:?}");
        for (onset, click) in onsets.iter().zip(&clicks) {
            assert!(onset.abs_diff(*click) <= 48, "{onset} vs {click}");
        }
        // A steady tone has no transients.
        let tone: Arc<[StereoFrame]> = (0..RATE)
            .map(|n| {
                let v = 0.5 * (std::f32::consts::TAU * 440.0 * n as f32 / RATE as f32).sin();
                StereoFrame { left: v, right: v }
            })
            .collect();
        assert!(detect_onsets(&tone, 0, RATE as u64, RATE).is_empty());
    }

    #[test]
    fn beats_transients_land_within_two_ms_at_half_unity_and_double_speed() {
        let (source, clicks) = click_track();
        let limit = 2.0 * f64::from(RATE) / 1000.0;
        for speed in [0.5, 1.0, 2.0] {
            let length = ((SPACING * (CLICKS - 1)) as f64 / speed) as u64;
            let length = length.min(((source.len() as f64 - 1.0) / speed) as u64);
            let clip =
                BeatsLaneClip::new(placement(length, 0), Arc::clone(&source), RATE, speed, None)
                    .unwrap();
            let worst =
                worst_transient_error(&clip, &source, &clicks, length, |s| s as f64 / speed);
            println!(
                "BEATS speed={speed} worst_transient_error_frames={worst} ({:.3} ms)",
                worst * 1000.0 / f64::from(RATE)
            );
            assert!(worst <= limit, "speed {speed}: {worst} frames late/early");
        }
    }

    #[test]
    fn beats_at_unity_renders_the_source_exactly() {
        let (source, _) = click_track();
        let length = SPACING * 5 + 77;
        let mut place = placement(length, 333);
        place.start_frame = 1_000;
        place.end_frame = 1_000 + length;
        place.gain = 0.7;
        place.fade_in_frames = 100;
        place.fade_out_frames = 200;
        let clip = BeatsLaneClip::new(place, Arc::clone(&source), RATE, 1.0, None).unwrap();
        assert!(clip.slices().len() > 3);
        let plain = place.resident(Arc::clone(&source));
        for position in 0..place.end_frame + 10 {
            assert_eq!(
                clip.sample(position),
                plain.sample(position),
                "frame {position}"
            );
        }
    }

    #[test]
    fn beats_at_unity_matches_plain_playback_past_eof() {
        let (source, _) = click_track();
        let length = source.len() as u64 + SPACING;
        let place = placement(length, 333);
        let clip = BeatsLaneClip::new(place, Arc::clone(&source), RATE, 1.0, None).unwrap();
        let plain = place.resident(Arc::clone(&source));
        for position in 0..length {
            assert_eq!(
                clip.sample(position),
                plain.sample(position),
                "frame {position}"
            );
        }
        let invalid = placement(length, u64::MAX - 1);
        assert!(BeatsLaneClip::new(invalid, source, RATE, 1.0, None).is_err());
    }

    #[test]
    fn beats_follows_a_piecewise_map_and_keeps_slices_at_original_speed() {
        let (source, clicks) = click_track();
        // First 3 clicks at 1x, the rest stretched to half speed.
        let knee_source = 1_000 + 3 * SPACING - 500;
        let end_source = 1_000 + 7 * SPACING;
        let knee_output = knee_source;
        let end_output = knee_output + (end_source - knee_source) * 2;
        let map = WarpPlaybackMap::new(vec![
            WarpMapPoint {
                output_frame: 0,
                source_frame: 0,
            },
            WarpMapPoint {
                output_frame: knee_output,
                source_frame: knee_source,
            },
            WarpMapPoint {
                output_frame: end_output,
                source_frame: end_source,
            },
        ])
        .unwrap();
        let clip = BeatsLaneClip::new(
            placement(end_output, 0),
            Arc::clone(&source),
            RATE,
            1.0,
            Some(Arc::new(map)),
        )
        .unwrap();
        let target = |s: u64| {
            if s <= knee_source {
                s as f64
            } else {
                knee_output as f64 + (s - knee_source) as f64 * 2.0
            }
        };
        let worst = worst_transient_error(&clip, &source, &clicks, end_output, target);
        assert!(worst <= 96.0, "{worst}");
        // A stretched slice starts with its source attack, sample for sample.
        let slice = clip.slices()[5];
        for i in 0..200 {
            assert_eq!(
                clip.sample(slice.output_start + i),
                source[(slice.source_start + i) as usize]
            );
        }
    }

    #[test]
    fn beats_render_is_position_pure_for_seek_loop_and_export() {
        let (source, _) = click_track();
        for speed in [0.5, 0.75, 2.0] {
            let length = 40_000;
            let build = || {
                BeatsLaneClip::new(placement(length, 0), Arc::clone(&source), RATE, speed, None)
                    .unwrap()
            };
            let (a, b) = (build(), build());
            let first = render(&a, length);
            assert_eq!(first, render(&b, length), "two renders differ");
            // Jump around (seek, loop wrap) and compare with the linear render.
            for start in [0_u64, 17, 12_345, 30_000, 5] {
                for frame in start..(start + 2_000).min(length) {
                    assert_eq!(a.sample(frame), first[frame as usize]);
                }
            }
            assert!(
                first
                    .iter()
                    .all(|f| f.left.is_finite() && f.left.abs() <= 1.5)
            );
        }
    }

    #[test]
    fn beats_slow_down_tail_loops_and_fades_before_the_next_slice() {
        let (source, _) = click_track();
        let length = 70_000;
        let clip =
            BeatsLaneClip::new(placement(length, 0), Arc::clone(&source), RATE, 0.5, None).unwrap();
        let slice = clip.slices()[1];
        assert!(slice.output_len > slice.source_len);
        // The fill is not silent (the bed keeps sounding) ...
        let middle =
            slice.output_start + slice.source_len + (slice.output_len - slice.source_len) / 4;
        let energy: f32 = (middle..middle + 960)
            .map(|f| clip.sample(f).left.abs())
            .sum();
        assert!(energy > 0.5, "tail loop is silent: {energy}");
        // ... and it fades to nothing at the next slice.
        let end = slice.output_start + slice.output_len;
        assert!(clip.body(&slice, slice.output_len - 1).left.abs() < 1e-3);
        assert!(clip.sample(end - 1).left.abs() < 1e-3);
    }

    #[test]
    fn beats_speed_up_fades_the_cut_slice_over_five_ms() {
        let (source, _) = click_track();
        let clip =
            BeatsLaneClip::new(placement(40_000, 0), Arc::clone(&source), RATE, 2.0, None).unwrap();
        let slice = clip.slices()[1];
        assert!(slice.output_len < slice.source_len);
        let fade = (CROSSFADE_SECONDS * f64::from(RATE)).round() as u64;
        assert_eq!(fade, 240);
        let into_next = clip.tail(&slice, slice.output_len + 10);
        assert!(into_next.left.abs() > 0.0);
        assert_eq!(
            clip.tail(&slice, slice.output_len + fade),
            StereoFrame::ZERO
        );
    }
}
