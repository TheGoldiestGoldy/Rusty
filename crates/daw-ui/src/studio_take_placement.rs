// SPDX-License-Identifier: GPL-3.0-or-later
// Where a recorded take belongs in the song. Stop and the next start after a
// crash both place a take here, so that it lands on the same sample.

use super::*;

/// Where the first sample of one lane of a take belongs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct TakeStart {
    /// Project frame of the first sample that plays.
    pub(super) frame: u64,
    /// Samples before that one. They lie ahead of the project's start.
    pub(super) trim: u64,
    /// What messages about lost input count from.
    pub(super) origin: i64,
}

/// Place frame zero of the take at the project frame the performer actually
/// heard when it was captured:
///   * `arm_frame` is the transport frame when capture was armed.
///   * the first accepted hardware buffer was captured `first_buffer_frames`
///     later, so that is where the WAV's first sample belongs.
///   * output already rendered but not yet audible is not part of the heard
///     timeline, so the predicted output delay is removed again.
pub(super) fn aligned_start_frame(
    arm_frame: u64,
    first_buffer_frames: u64,
    output_delay_frames: u64,
) -> u64 {
    arm_frame
        .saturating_add(first_buffer_frames)
        .saturating_sub(output_delay_frames)
}

impl ActiveRecording {
    /// Where the first lane begins.
    pub(super) fn start(&self) -> TakeStart {
        self.start_of(self.calibration, self.arm_frame, self.output_delay_frames)
    }

    /// Where a lane begins that was armed with these values. Until the first
    /// input arrives this is an estimate for a take without a timing plan.
    pub(super) fn start_of(
        &self,
        calibration: Option<CalibratedTake>,
        arm_frame: u64,
        output_delay_frames: u64,
    ) -> TakeStart {
        let first_capture = self.clock.first_capture.load(Ordering::Acquire);
        let calibrated = calibration
            .filter(|_| first_capture != u64::MAX)
            .map(|calibration| {
                calibration.start(self.clock.live_origin_ns.saturating_add(first_capture))
            });
        let frame = calibrated
            .map(|frame| frame.max(0) as u64)
            .or_else(|| {
                self.tap
                    .as_deref()
                    .and_then(TrackCaptureStatus::first_frame)
            })
            .or_else(|| self.timing.map(|plan| plan.start))
            .unwrap_or_else(|| {
                aligned_start_frame(arm_frame, self.first_buffer_frames(), output_delay_frames)
            });
        let origin = calibrated
            .unwrap_or_else(|| self.timing.map_or(frame as i64, |plan| plan.start as i64));
        #[cfg(feature = "native-pipewire")]
        let frame = self
            .native
            .as_ref()
            .and_then(|take| take.first_frame())
            .unwrap_or(frame);
        TakeStart {
            frame,
            trim: calibrated.map_or(0, |frame| frame.min(0).unsigned_abs()),
            origin,
        }
    }

    /// Frames between arming and the first accepted input buffer.
    pub(super) fn first_buffer_frames(&self) -> u64 {
        match self.clock.first_capture.load(Ordering::Acquire) {
            u64::MAX => 0,
            first => ns_to_frames(
                first.saturating_sub(self.armed_ns),
                self.clock.sample_rate.max(1),
            ),
        }
    }
}

/// Start tick, length in ticks and the rest in nanoseconds of `frames` samples
/// that begin at `start_frame`.
pub(super) fn take_ticks(
    map: &daw_core::TempoMap,
    start_frame: u64,
    frames: u64,
    rate: u32,
) -> (i64, i64, i64) {
    let rate = rate.max(1);
    let frame_at = |tick| {
        map.sample_frame_at(MusicalTime::from_ticks(tick), rate)
            .unwrap_or(0)
    };
    let start = tick_at_project_frame(map, rate, start_frame);
    let delta = i128::from(start_frame) - i128::from(frame_at(start));
    let offset_ns = (delta * 1_000_000_000 / i128::from(rate)) as i64;
    let end_frame = start_frame.saturating_add(frames);
    let mut end = tick_at_project_frame(map, rate, end_frame);
    if frame_at(end) < end_frame {
        end = end.saturating_add(1);
    }
    (start, end.saturating_sub(start).max(1), offset_ns)
}

/// The clip that plays a take of `frames` samples. `trim` must be less.
pub(super) fn take_clip(
    map: &daw_core::TempoMap,
    id: u64,
    path: PathBuf,
    (start_frame, trim): (u64, u64),
    frames: u64,
    rate: u32,
) -> Clip {
    let (start, length, offset_ns) = take_ticks(map, start_frame, frames - trim, rate);
    let mut audio = AudioClip::new(path);
    audio.placement_offset_ns = offset_ns;
    audio.source_offset_frames = trim;
    Clip {
        id,
        start: MusicalTime::from_ticks(start),
        duration: MusicalTime::from_ticks(length),
        kind: ClipKind::Audio(audio),
        scale_override: None,
        envelopes: Vec::new(),
        session_capture: None,
        take_id: None,
        groove: None,
        color: None,
    }
}

impl Studio {
    /// The input a take was made with becomes the choice of its track.
    pub(super) fn keep_take_routes(&mut self, recording: &ActiveRecording) {
        for route in recording.preview.routes() {
            if let Some(track) = self.project.track_mut(route.track_id) {
                track.record_input = route.input;
                track.record_input_id = route.input_id;
                if let Some(channels) = route.channels {
                    track.record_input_channels = channels;
                }
            }
        }
    }
}
