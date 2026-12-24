// SPDX-License-Identifier: GPL-3.0-or-later
//! Safe wrapper over the vendored Signalsmith Stretch shim (slice 1 of brief 240).
//!
//! This crate only owns the algorithm instance. It deliberately does **not**
//! decide how a host drives it: the qualification (see the brief 240 handoff)
//! showed that raw `process()` output depends on how the host slices calls, so
//! the fixed-grid adapter that makes output independent of the callback size is
//! [`GridStretcher`]. Treat [`Stretcher::process`] as a primitive and drive it
//! through the adapter.
//!
//! Realtime rules: every allocation happens in [`Stretcher::new`]. `process`,
//! `seek`, `reset` and the setters never allocate or lock. Create and drop
//! instances off the audio thread.

use std::ptr::NonNull;

mod adapter;

pub use adapter::{GridStretcher, MAX_SPEED, MIN_SPEED, QUANTUM};

/// Largest pitch shift, in semitones either way, that the model allows. Larger
/// values (or non-finite ones) are clamped: absurd ratios such as `1e9` poison
/// the algorithm's state with permanent NaN.
pub const MAX_TRANSPOSE_SEMITONES: f32 = 24.0;

/// Channel counts the shim supports (mono and stereo, matching the engine).
pub const MAX_CHANNELS: usize = 2;

#[repr(C)]
struct Raw {
    _private: [u8; 0],
}

// SAFETY: these match the signatures in `shim.cpp`, built by `build.rs`.
unsafe extern "C" {
    fn ss_create(channels: i32, sample_rate: i32, preset: i32, seed: u32) -> *mut Raw;
    fn ss_destroy(handle: *mut Raw);
    fn ss_reset(handle: *mut Raw);
    fn ss_restart(handle: *mut Raw) -> i32;
    fn ss_input_latency(handle: *const Raw) -> i32;
    fn ss_output_latency(handle: *const Raw) -> i32;
    fn ss_block_samples(handle: *const Raw) -> i32;
    fn ss_interval_samples(handle: *const Raw) -> i32;
    fn ss_set_transpose_semitones(handle: *mut Raw, semitones: f32);
    fn ss_set_transpose_tonal(handle: *mut Raw, semitones: f32, tonality_hz: f32);
    fn ss_seek(handle: *mut Raw, preroll: *const *const f32, frames: i32, playback_rate: f64);
    fn ss_process(
        handle: *mut Raw,
        input: *const *const f32,
        in_frames: i32,
        output: *const *mut f32,
        out_frames: i32,
    );
}

/// Algorithm configuration. `DefaultSplit` is the only preset the first saved
/// engine revision may use: unsplit work spikes a whole STFT frame into one
/// callback (measured at 5x the deadline for 16 voices).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Preset {
    /// Default block and interval with split computation.
    DefaultSplit,
    /// Cheaper block and interval with split computation.
    Cheaper,
    /// Default 120 ms window with a 20 ms interval for pitch accuracy.
    PitchAccurate,
}

impl Preset {
    fn raw(self) -> i32 {
        match self {
            Self::DefaultSplit => 0,
            Self::Cheaper => 1,
            Self::PitchAccurate => 2,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StretchError {
    /// Channel count outside 1..=2, sample rate outside 8 kHz..=384 kHz, or
    /// the allocation failed.
    Create,
    /// Buffer lists do not match the channel count, channel lengths differ, or
    /// a length does not fit the C interface.
    Shape,
}

impl std::fmt::Display for StretchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Create => f.write_str("stretcher could not be created"),
            Self::Shape => f.write_str("stretcher buffers have the wrong shape"),
        }
    }
}

impl std::error::Error for StretchError {}

/// One stretch/pitch processor. `Send` (move it to the render thread) but not
/// `Sync`: every method that changes state takes `&mut self`.
pub struct Stretcher {
    raw: NonNull<Raw>,
    channels: usize,
}

// SAFETY: the C++ object owns all of its state. shim.cpp reaches no shared or
// thread-local state through the handle, and Stretcher is not Sync, so one thread at a
// time uses it. Moving it to another thread is therefore allowed.
unsafe impl Send for Stretcher {}

impl Drop for Stretcher {
    fn drop(&mut self) {
        // SAFETY: `raw` came from `ss_create` and is destroyed exactly once.
        unsafe { ss_destroy(self.raw.as_ptr()) }
    }
}

impl Stretcher {
    /// Allocates and configures an instance (not realtime safe). The seed fixes
    /// the phase randomisation used beyond a 2x slow-down, so a clip's seed must
    /// be a pure function of saved project data for export determinism.
    pub fn new(
        channels: usize,
        sample_rate: u32,
        preset: Preset,
        seed: u32,
    ) -> Result<Self, StretchError> {
        let rate = i32::try_from(sample_rate).map_err(|_| StretchError::Create)?;
        let count = i32::try_from(channels).map_err(|_| StretchError::Create)?;
        // SAFETY: plain value arguments; the shim validates them.
        let raw = unsafe { ss_create(count, rate, preset.raw(), seed) };
        NonNull::new(raw)
            .map(|raw| Self { raw, channels })
            .ok_or(StretchError::Create)
    }

    pub fn channels(&self) -> usize {
        self.channels
    }

    /// Source frames between the analysis centre and the newest input frame.
    pub fn input_latency(&self) -> usize {
        // SAFETY: `raw` is live for the life of `self`.
        usize::try_from(unsafe { ss_input_latency(self.raw.as_ptr()) }).unwrap_or(0)
    }

    /// Output frames between the analysis centre and what `process` emits.
    pub fn output_latency(&self) -> usize {
        // SAFETY: raw is live until Drop, and the getter takes a const handle, so it only reads.
        usize::try_from(unsafe { ss_output_latency(self.raw.as_ptr()) }).unwrap_or(0)
    }

    /// STFT block length in frames.
    pub fn block_samples(&self) -> usize {
        // SAFETY: same as output_latency: raw is live until Drop and the getter only reads.
        usize::try_from(unsafe { ss_block_samples(self.raw.as_ptr()) }).unwrap_or(0)
    }

    /// STFT hop length in frames.
    pub fn interval_samples(&self) -> usize {
        // SAFETY: same as output_latency: raw is live until Drop and the getter only reads.
        usize::try_from(unsafe { ss_interval_samples(self.raw.as_ptr()) }).unwrap_or(0)
    }

    /// Frames of pre-roll `seek` wants: one block plus one interval.
    pub fn preroll_frames(&self) -> usize {
        self.block_samples() + self.interval_samples()
    }

    /// Back to the freshly configured state (keeps the seed stream position).
    pub fn reset(&mut self) {
        // SAFETY: exclusive access through `&mut self`.
        unsafe { ss_reset(self.raw.as_ptr()) }
    }

    /// Rebuilds the algorithm as `new` made it, including the seeded random
    /// stream, so a clip restart reproduces a fresh instance bit for bit (plain
    /// [`Self::reset`] keeps the stream position, which matters beyond a 2x
    /// slow-down). Allocates: not realtime safe. On `Err` the previous state is
    /// kept. Pitch must be set again afterwards.
    pub fn restart(&mut self) -> Result<(), StretchError> {
        // SAFETY: exclusive access through `&mut self`.
        if unsafe { ss_restart(self.raw.as_ptr()) } == 1 {
            Ok(())
        } else {
            Err(StretchError::Create)
        }
    }

    /// Pitch shift in semitones, independent of the time ratio.
    pub fn set_transpose_semitones(&mut self, semitones: f32) {
        let semitones = if semitones.is_finite() {
            semitones.clamp(-MAX_TRANSPOSE_SEMITONES, MAX_TRANSPOSE_SEMITONES)
        } else {
            0.0
        };
        // SAFETY: raw is live until Drop, and &mut self gives this call exclusive access to it.
        unsafe { ss_set_transpose_semitones(self.raw.as_ptr(), semitones) }
    }

    /// Pitch shift that only moves content below `tonality_hz`. A non-positive
    /// limit is the plain shift, so Tonal output never changes.
    pub fn set_transpose_tonal(&mut self, semitones: f32, tonality_hz: f32) {
        if !tonality_hz.is_finite() || tonality_hz <= 0.0 {
            return self.set_transpose_semitones(semitones);
        }
        let semitones = if semitones.is_finite() {
            semitones.clamp(-MAX_TRANSPOSE_SEMITONES, MAX_TRANSPOSE_SEMITONES)
        } else {
            0.0
        };
        // SAFETY: raw is live until Drop, and &mut self gives this call exclusive access to it.
        unsafe { ss_set_transpose_tonal(self.raw.as_ptr(), semitones, tonality_hz) }
    }

    /// Feeds pre-roll (the audio immediately before the position about to be
    /// processed) without producing output. `preroll` holds one slice per
    /// channel; the shim reads the last [`Self::preroll_frames`] frames of it.
    pub fn seek(&mut self, preroll: &[&[f32]], playback_rate: f64) -> Result<(), StretchError> {
        let frames = self.check_input(preroll)?;
        let mut pointers = [std::ptr::null::<f32>(); MAX_CHANNELS];
        for (slot, channel) in pointers.iter_mut().zip(preroll) {
            *slot = channel.as_ptr();
        }
        let rate = if playback_rate.is_finite() && playback_rate > 0.0 {
            playback_rate
        } else {
            1.0
        };
        // SAFETY: `pointers` holds `channels` valid slices of `frames` samples.
        unsafe { ss_seek(self.raw.as_ptr(), pointers.as_ptr(), frames, rate) };
        Ok(())
    }

    /// Consumes `input` (planar, one slice per channel) and fills `output`
    /// (same channel count); the length ratio input/output is the playback
    /// speed for this call. Allocation-free.
    pub fn process(
        &mut self,
        input: &[&[f32]],
        output: &mut [&mut [f32]],
    ) -> Result<(), StretchError> {
        let in_frames = self.check_input(input)?;
        if output.len() != self.channels {
            return Err(StretchError::Shape);
        }
        let out_len = output.first().map_or(0, |channel| channel.len());
        if output.iter().any(|channel| channel.len() != out_len) {
            return Err(StretchError::Shape);
        }
        let out_frames = i32::try_from(out_len).map_err(|_| StretchError::Shape)?;
        let mut inputs = [std::ptr::null::<f32>(); MAX_CHANNELS];
        for (slot, channel) in inputs.iter_mut().zip(input) {
            *slot = channel.as_ptr();
        }
        let mut outputs = [std::ptr::null_mut::<f32>(); MAX_CHANNELS];
        for (slot, channel) in outputs.iter_mut().zip(output.iter_mut()) {
            *slot = channel.as_mut_ptr();
        }
        // SAFETY: shapes were validated above; the shim only reads `in_frames`
        // and writes `out_frames` samples per channel.
        unsafe {
            ss_process(
                self.raw.as_ptr(),
                inputs.as_ptr(),
                in_frames,
                outputs.as_ptr(),
                out_frames,
            )
        };
        Ok(())
    }

    fn check_input(&self, input: &[&[f32]]) -> Result<i32, StretchError> {
        if input.len() != self.channels {
            return Err(StretchError::Shape);
        }
        let frames = input.first().map_or(0, |channel| channel.len());
        if input.iter().any(|channel| channel.len() != frames) {
            return Err(StretchError::Shape);
        }
        i32::try_from(frames).map_err(|_| StretchError::Shape)
    }
}

/// Test-only allocation counter (feature `alloc-probe`).
#[cfg(feature = "alloc-probe")]
pub mod probe {
    // SAFETY: these match the signatures in `shim.cpp`, built with the same feature.
    unsafe extern "C" {
        fn ss_probe_begin();
        fn ss_probe_end() -> std::os::raw::c_ulong;
        fn ss_probe_allocate_once();
    }

    /// Runs `f` and returns how many C++ heap calls (new/delete) this thread made.
    pub fn count_cpp_heap_calls(f: impl FnOnce()) -> u64 {
        // SAFETY: the shim keeps the counters per thread.
        unsafe { ss_probe_begin() };
        f();
        unsafe { ss_probe_end() as u64 }
    }

    /// One deliberate allocation, to prove the counter can see allocations.
    pub fn allocate_once() {
        // SAFETY: the shim allocates and frees through a pointer of this thread only.
        unsafe { ss_probe_allocate_once() }
    }
}
