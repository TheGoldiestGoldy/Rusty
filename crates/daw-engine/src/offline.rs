// SPDX-License-Identifier: GPL-3.0-or-later
//! Offline rendering through the playback engine (maturity 2).
//!
//! Export runs the same [`RenderEngine`] block path as playback: the
//! graph's arrangement sequencer, automation ramps, controller lanes and
//! the output clamp all behave exactly as they do live. Output is handed
//! out in small interleaved chunks, so a caller can stream it to disk and
//! memory stays bounded whatever the length.

use crate::engine::{Controller, EngineCommand, RenderEngine, create_render_engine};
use crate::graph::AudioGraph;
use crate::parallel::{RenderPool, default_workers};

/// Frames per chunk handed to the writer.
pub const OFFLINE_BLOCK: usize = 1024;

#[derive(Clone, Copy)]
struct OfflineRenderMode {
    clamp: bool,
    preserve_nonfinite: bool,
}

#[derive(Debug)]
pub enum OfflineRenderError<E> {
    Media(std::io::Error),
    Output(E),
    ExcessivePluginLatency,
    WarpWorkerFailed,
}

impl<E: std::fmt::Display> std::fmt::Display for OfflineRenderError<E> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Media(error) => error.fmt(formatter),
            Self::Output(error) => error.fmt(formatter),
            Self::ExcessivePluginLatency => formatter
                .write_str("Plug-in latency exceeded the export graph's compensation limit"),
            Self::WarpWorkerFailed => {
                formatter.write_str("a warped clip worker failed during export")
            }
        }
    }
}

/// Render `frames` stereo frames of `graph`, playing from project frame 0.
///
/// `setup` commands apply before the first frame (for example muting the
/// metronome). `write` receives interleaved stereo chunks of at most
/// [`OFFLINE_BLOCK`] frames, in order; an error from it stops the render.
/// Returns the peak absolute sample. Uses normal-priority worker threads
/// when the machine has spare cores (never real-time, so an export cannot
/// starve live playback); the result is bit-identical either way.
pub fn render_offline<E>(
    graph: AudioGraph,
    frames: u64,
    setup: &[EngineCommand],
    write: impl FnMut(&[f32]) -> Result<(), E>,
) -> Result<f32, OfflineRenderError<E>> {
    assert!(
        !graph.has_blocking_media(),
        "use render_offline_checked for blocking media"
    );
    render_offline_checked(graph, frames, setup, write)
}

/// Render as in [`render_offline`], with optional blocking disk sources.
/// A checked source read failure stops the export before handing out a
/// chunk containing those samples.
pub fn render_offline_checked<E>(
    graph: AudioGraph,
    frames: u64,
    setup: &[EngineCommand],
    mut write: impl FnMut(&[f32]) -> Result<(), E>,
) -> Result<f32, OfflineRenderError<E>> {
    render_offline_observed(graph, frames, setup, true, |samples, _| write(samples))
}

/// Checked offline rendering without the output clamp. Track prints and
/// stems preserve pre-fader headroom, with the same disk error handling.
pub fn render_offline_unclamped<E>(
    graph: AudioGraph,
    frames: u64,
    setup: &[EngineCommand],
    mut write: impl FnMut(&[f32]) -> Result<(), E>,
) -> Result<f32, OfflineRenderError<E>> {
    render_offline_observed(graph, frames, setup, false, |samples, _| write(samples))
}

/// Offline render with a read-only graph observation at the end of each block.
pub fn render_offline_observed<E>(
    graph: AudioGraph,
    frames: u64,
    setup: &[EngineCommand],
    clamp: bool,
    write: impl FnMut(&[f32], &AudioGraph) -> Result<(), E>,
) -> Result<f32, OfflineRenderError<E>> {
    render_offline_observed_with_mode(graph, frames, setup, clamp, false, write)
}

/// Offline analysis render that preserves non-finite graph samples for a
/// validity scan. The caller must keep the result out of user-facing exports.
pub fn render_offline_observed_raw<E>(
    graph: AudioGraph,
    frames: u64,
    setup: &[EngineCommand],
    clamp: bool,
    write: impl FnMut(&[f32], &AudioGraph) -> Result<(), E>,
) -> Result<f32, OfflineRenderError<E>> {
    render_offline_observed_with_mode(graph, frames, setup, clamp, true, write)
}

fn render_offline_observed_with_mode<E>(
    graph: AudioGraph,
    frames: u64,
    setup: &[EngineCommand],
    clamp: bool,
    preserve_nonfinite: bool,
    mut write: impl FnMut(&[f32], &AudioGraph) -> Result<(), E>,
) -> Result<f32, OfflineRenderError<E>> {
    let (_controller, mut engine) = start_offline(graph, setup);
    let mut buffer = vec![0.0_f32; OFFLINE_BLOCK * 2];
    let mut left = frames;
    let mut peak = 0.0_f32;
    while left > 0 {
        let len = left.min(OFFLINE_BLOCK as u64) as usize;
        let chunk = &mut buffer[..len * 2];
        if preserve_nonfinite {
            engine.process_offline_interleaved_raw(chunk, 2);
        } else if clamp {
            engine.process_offline_interleaved(chunk, 2);
        } else {
            engine.process_interleaved_unclamped(chunk, 2);
        }
        if let Some(error) = engine.graph().media_read_error() {
            return Err(OfflineRenderError::Media(std::io::Error::new(
                error.kind(),
                error.to_string(),
            )));
        }
        if engine.graph().warp_worker_failed() {
            return Err(OfflineRenderError::WarpWorkerFailed);
        }
        peak = chunk
            .iter()
            .fold(peak, |peak, sample| peak.max(sample.abs()));
        write(chunk, engine.graph()).map_err(OfflineRenderError::Output)?;
        left -= len as u64;
    }
    Ok(peak)
}

fn start_offline(graph: AudioGraph, setup: &[EngineCommand]) -> (Controller, RenderEngine) {
    let (mut controller, mut engine) = create_render_engine(graph);
    engine.set_render_pool(RenderPool::start_offline(default_workers()));
    // A fresh engine's queue holds far more than a few setup commands.
    for &command in setup {
        let _ = controller.immediate(command);
    }
    let _ = controller.seek_arrangement(0, 1);
    let _ = controller.immediate(EngineCommand::Play);
    (controller, engine)
}

/// Render the requested project range with the master's current processing
/// delay removed. A longer delay repeats project positions; write each once.
/// A shorter delay can omit positions; preserve the export clock with silence.
/// The sink also receives an empty block when preroll emits no samples,
/// giving it a cancellation checkpoint without advancing the output clock.
pub fn render_offline_aligned<E>(
    graph: AudioGraph,
    range: std::ops::Range<u64>,
    setup: &[EngineCommand],
    clamp: bool,
    mut write: impl FnMut(&[f32]) -> Result<(), E>,
) -> Result<(), OfflineRenderError<E>> {
    render_offline_aligned_observed(graph, range, setup, clamp, |samples, _| write(samples))
}

/// Aligned export with graph readings only for real output samples.
/// Synthesized latency gaps and preroll carry no envelope evidence.
pub fn render_offline_aligned_observed<E>(
    graph: AudioGraph,
    range: std::ops::Range<u64>,
    setup: &[EngineCommand],
    clamp: bool,
    write: impl FnMut(&[f32], Option<&AudioGraph>) -> Result<(), E>,
) -> Result<(), OfflineRenderError<E>> {
    render_offline_aligned_blocks_with_mode(
        graph,
        range,
        setup,
        OfflineRenderMode {
            clamp,
            preserve_nonfinite: false,
        },
        |_, _, _| {},
        write,
    )
}

/// Aligned offline analysis render that preserves non-finite graph samples for
/// a validity scan. The result must stay out of user-facing exports.
pub fn render_offline_aligned_observed_raw<E>(
    graph: AudioGraph,
    range: std::ops::Range<u64>,
    setup: &[EngineCommand],
    clamp: bool,
    write: impl FnMut(&[f32], Option<&AudioGraph>) -> Result<(), E>,
) -> Result<(), OfflineRenderError<E>> {
    render_offline_aligned_blocks_with_mode(
        graph,
        range,
        setup,
        OfflineRenderMode {
            clamp,
            preserve_nonfinite: true,
        },
        |_, _, _| {},
        write,
    )
}

/// [`render_offline_aligned_observed`] that also calls `block` once per export
/// call, before latency trimming, as `(render_frame, frames, graph)`. This
/// includes preroll, which gives `write` no graph. One call holds up to
/// `OFFLINE_BLOCK` frames. If the engine splits it, buffers read from `graph`
/// may cover only the last part, so `frames` alone does not prove node coverage.
pub(super) fn render_offline_aligned_blocks<E>(
    graph: AudioGraph,
    range: std::ops::Range<u64>,
    setup: &[EngineCommand],
    clamp: bool,
    block: impl FnMut(u64, usize, &AudioGraph),
    write: impl FnMut(&[f32], Option<&AudioGraph>) -> Result<(), E>,
) -> Result<(), OfflineRenderError<E>> {
    render_offline_aligned_blocks_with_mode(
        graph,
        range,
        setup,
        OfflineRenderMode {
            clamp,
            preserve_nonfinite: false,
        },
        block,
        write,
    )
}

fn render_offline_aligned_blocks_with_mode<E>(
    graph: AudioGraph,
    range: std::ops::Range<u64>,
    setup: &[EngineCommand],
    mode: OfflineRenderMode,
    block: impl FnMut(u64, usize, &AudioGraph),
    write: impl FnMut(&[f32], Option<&AudioGraph>) -> Result<(), E>,
) -> Result<(), OfflineRenderError<E>> {
    render_offline_aligned_stepped_with_mode(graph, range, setup, mode, OFFLINE_BLOCK, block, write)
}

/// [`render_offline_aligned_blocks`] with at most `step` frames per export
/// call, kept within `1..=OFFLINE_BLOCK`.
#[cfg(test)]
pub(super) fn render_offline_aligned_stepped<E>(
    graph: AudioGraph,
    range: std::ops::Range<u64>,
    setup: &[EngineCommand],
    clamp: bool,
    step: usize,
    block: impl FnMut(u64, usize, &AudioGraph),
    write: impl FnMut(&[f32], Option<&AudioGraph>) -> Result<(), E>,
) -> Result<(), OfflineRenderError<E>> {
    render_offline_aligned_stepped_with_mode(
        graph,
        range,
        setup,
        OfflineRenderMode {
            clamp,
            preserve_nonfinite: false,
        },
        step,
        block,
        write,
    )
}

fn render_offline_aligned_stepped_with_mode<E>(
    mut graph: AudioGraph,
    range: std::ops::Range<u64>,
    setup: &[EngineCommand],
    mode: OfflineRenderMode,
    step: usize,
    mut block: impl FnMut(u64, usize, &AudioGraph),
    mut write: impl FnMut(&[f32], Option<&AudioGraph>) -> Result<(), E>,
) -> Result<(), OfflineRenderError<E>> {
    let step = step.clamp(1, OFFLINE_BLOCK);
    graph.keep_export_mix_clock();
    let (_controller, mut engine) = start_offline(graph, setup);
    let mut buffer = vec![0.0_f32; OFFLINE_BLOCK * 2];
    let mut latency = vec![0; OFFLINE_BLOCK];
    let silence = [0.0_f32; OFFLINE_BLOCK * 2];
    let mut render_frame = 0_u64;
    let mut output_frame = range.start;
    while output_frame < range.end {
        let len = (range.end - output_frame).min(step as u64) as usize;
        if mode.preserve_nonfinite {
            engine.process_export_interleaved_raw(
                &mut buffer[..len * 2],
                &mut latency[..len],
                mode.clamp,
            );
        } else {
            engine.process_export_interleaved(
                &mut buffer[..len * 2],
                &mut latency[..len],
                mode.clamp,
            );
        }
        if let Some(error) = engine.graph().media_read_error() {
            return Err(OfflineRenderError::Media(std::io::Error::new(
                error.kind(),
                error.to_string(),
            )));
        }
        if engine.graph().warp_worker_failed() {
            return Err(OfflineRenderError::WarpWorkerFailed);
        }
        if engine.graph().excessive_live_latency() {
            return Err(OfflineRenderError::ExcessivePluginLatency);
        }
        block(render_frame, len, engine.graph());
        let output_before = output_frame;
        let mut offset = 0;
        while offset < len && output_frame < range.end {
            let delay = latency[offset];
            let length = latency[offset..len]
                .iter()
                .take_while(|&&value| value == delay)
                .count();
            let from = render_frame + offset as u64;
            let position = from.saturating_sub(delay);
            let skip = (output_frame + delay)
                .saturating_sub(from)
                .min(length as u64);
            if position > output_frame {
                let mut gap = (position - output_frame).min(range.end - output_frame);
                output_frame += gap;
                while gap != 0 {
                    let chunk = gap.min(OFFLINE_BLOCK as u64);
                    write(&silence[..chunk as usize * 2], None)
                        .map_err(OfflineRenderError::Output)?;
                    gap -= chunk;
                }
            }
            let take = (length as u64 - skip).min(range.end - output_frame);
            if take != 0 {
                let begin = offset + skip as usize;
                write(
                    &buffer[begin * 2..(begin + take as usize) * 2],
                    Some(engine.graph()),
                )
                .map_err(OfflineRenderError::Output)?;
                output_frame += take;
            }
            offset += length;
        }
        if output_frame == output_before {
            write(&[], None).map_err(OfflineRenderError::Output)?;
        }
        render_frame += len as u64;
    }
    Ok(())
}

/// Offline only. [`render_offline_aligned_blocks`] that also hands `block` the
/// PreFx and PostFx frames of `node` for each export call, at render frames
/// before latency trimming. `None` means a frame was lost or this graph has no
/// such node: the caller must then mark its scan incomplete.
pub(super) fn render_offline_node_tap<E>(
    mut graph: AudioGraph,
    node: usize,
    range: std::ops::Range<u64>,
    setup: &[EngineCommand],
    clamp: bool,
    mut block: impl FnMut(u64, &AudioGraph, Option<(&[crate::StereoFrame], &[crate::StereoFrame])>),
    write: impl FnMut(&[f32], Option<&AudioGraph>) -> Result<(), E>,
) -> Result<(), OfflineRenderError<E>> {
    // A refused install leaves no tap, so every call below reads `None`.
    graph.install_node_tap(node, OFFLINE_BLOCK);
    let tapped = move |frame: u64, frames: usize, graph: &AudioGraph| {
        let spans = graph.read_node_tap().and_then(|tap| tap.taken(frames));
        block(frame, graph, spans);
    };
    render_offline_aligned_blocks(graph, range, setup, clamp, tapped, write)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::arrangement_schedule::ArrangementSchedule;
    use crate::engine::create_engine;
    use crate::graph::{GraphBuilder, NodeSpec, Source};

    #[test]
    fn terminal_warp_worker_failure_aborts_checked_export_before_publishing_a_chunk() {
        let _serial = crate::graph::warp_test_serial();
        use crate::{
            ClipPlayback, LaneClipPlacement, LaneClipSource, WarpMode, WarpParams, WarpedLaneClip,
        };
        use std::sync::Arc;

        let source: Arc<[crate::StereoFrame]> = vec![crate::StereoFrame::ZERO; 32_000].into();
        let voice = WarpedLaneClip::new(
            LaneClipPlacement {
                start_frame: 0,
                end_frame: 16_000,
                source_offset_frames: 0,
                gain: 1.0,
                fade_in_frames: 0,
                fade_out_frames: 0,
                crossfade_frames: 0,
                crossfade_curve: daw_core::model::CrossfadeCurve::EqualPower,
                play: ClipPlayback::NORMAL,
            },
            source,
            48_000,
            WarpParams {
                speed: 1.0,
                semitones: 0.0,
                seed: 9,
                accurate_pitch: false,
                tonality_hz: 0.0,
            },
            WarpMode::Offline,
            0,
        )
        .unwrap();
        voice.mark_worker_failed_for_test();
        let mut builder = GraphBuilder::new(48_000);
        builder
            .add_node(NodeSpec::audio(
                1,
                Source::prepared_clip_lane(vec![LaneClipSource::Warped(Box::new(voice))]),
            ))
            .add_node(NodeSpec::master(2));
        builder.route(1, 2, 1.0);
        let mut chunks = 0;
        let result = render_offline_checked(builder.build().unwrap(), 1_024, &[], |_| {
            chunks += 1;
            Ok::<_, ()>(())
        });
        assert!(matches!(result, Err(OfflineRenderError::WarpWorkerFailed)));
        assert_eq!(chunks, 0, "failed warp must not publish the current chunk");
    }
    use crate::sequencer::ArrangementSequencer;

    fn tone_graph() -> AudioGraph {
        let mut builder = GraphBuilder::new(48_000);
        builder
            .add_node(NodeSpec::audio(
                1,
                Source::Tone {
                    frequency_hz: 440.0,
                    phase: 0.0,
                },
            ))
            .add_node(NodeSpec::master(9))
            .route(1, 9, 10.0);
        builder.build().unwrap()
    }

    #[test]
    fn adv_q39_aligned_render_can_cancel_during_preroll() {
        let start = 48_000;
        let mut first_chunk = None;
        let result =
            render_offline_aligned(tone_graph(), start..start + 1_024, &[], false, |samples| {
                first_chunk = Some(samples.len());
                Err("cancelled")
            });
        assert!(matches!(
            result,
            Err(OfflineRenderError::Output("cancelled"))
        ));
        assert_eq!(
            first_chunk,
            Some(0),
            "the sink must be reached before output"
        );
    }

    #[test]
    fn output_matches_a_playback_capture_and_is_clamped() {
        let schedule = || {
            ArrangementSchedule::new(
                vec![
                    (
                        1_000,
                        EngineCommand::SetGain {
                            node: 1,
                            gain: 0.25,
                        },
                    ),
                    (
                        3_000,
                        EngineCommand::RampGain {
                            node: 1,
                            target_gain: 1.0,
                            duration_frames: 2_000,
                        },
                    ),
                ],
                Vec::new(),
            )
        };
        let mut exported = Vec::new();
        let mut graph = tone_graph();
        graph.set_sequencer(ArrangementSequencer::new(&schedule()));
        let peak = render_offline(graph, 8_000, &[], |chunk| {
            assert!(chunk.len() <= OFFLINE_BLOCK * 2);
            exported.extend_from_slice(chunk);
            Ok::<(), ()>(())
        })
        .unwrap();
        assert_eq!(exported.len(), 16_000);
        assert_eq!(peak, 1.0, "a loud tone clips at the output clamp");

        // The same graph played in uneven callbacks, as a device would.
        let mut graph = tone_graph();
        graph.set_sequencer(ArrangementSequencer::new(&schedule()));
        let (mut controller, mut engine) = create_engine(graph);
        controller.seek_arrangement(0, 1).unwrap();
        controller.immediate(EngineCommand::Play).unwrap();
        let mut played = Vec::new();
        let mut buffer = vec![0.0_f32; 333 * 2];
        while played.len() < 16_000 {
            engine.process_interleaved(&mut buffer, 2);
            played.extend_from_slice(&buffer);
        }
        played.truncate(16_000);
        let first = exported.iter().zip(&played).position(|(a, b)| a != b);
        assert_eq!(
            first,
            None,
            "{:?}",
            first.map(|i| (i, exported[i], played[i]))
        );
    }

    #[test]
    fn public_offline_helpers_ignore_audition_commands() {
        use crate::graph::StereoFrame;
        use daw_core::model::{BuiltinEffect, BuiltinEffectKind};
        use std::sync::Arc;

        let graph = || {
            let frames: Arc<[StereoFrame]> = vec![
                StereoFrame {
                    left: 0.6,
                    right: -0.2
                };
                8_192
            ]
            .into();
            let mut gain = BuiltinEffect::new(BuiltinEffectKind::Utility);
            gain.utility.gain_db = -6.0;
            let mut master = NodeSpec::master(9);
            master.effects = crate::effects::EffectRack::prepare(&[gain], 48_000);
            let mut builder = GraphBuilder::new(48_000);
            builder.add_node(NodeSpec::audio(
                1,
                Source::Samples {
                    frames,
                    start_frame: 0,
                },
            ));
            builder.add_node(master).route(1, 9, 1.0);
            builder.build().unwrap()
        };
        let monitor = [EngineCommand::SetMasterMonitor {
            before: true,
            gain_db: -24.0,
            mono: true,
        }];
        let render = |setup: &[EngineCommand], path: u8| {
            let mut pcm = Vec::new();
            let mut collect = |chunk: &[f32]| {
                pcm.extend_from_slice(chunk);
                Ok::<(), ()>(())
            };
            match path {
                0 => {
                    render_offline_checked(graph(), 4_096, setup, &mut collect).unwrap();
                }
                1 => {
                    render_offline_unclamped(graph(), 4_096, setup, &mut collect).unwrap();
                }
                _ => {
                    render_offline_aligned(graph(), 0..4_096, setup, true, &mut collect).unwrap();
                }
            }
            pcm
        };
        for path in 0..3 {
            let expected = render(&[], path);
            assert!(expected.chunks_exact(2).any(|s| (s[0] - s[1]).abs() > 0.05));
            let actual = render(&monitor, path);
            assert_eq!(actual.len(), expected.len());
            let first = actual.iter().zip(&expected).position(|(a, b)| a != b);
            assert_eq!(
                first, None,
                "audition controls must not affect offline path {path}"
            );
        }
    }

    #[test]
    fn intermediate_render_preserves_headroom_and_mixdown_clamps_the_same_samples() {
        let frames = OFFLINE_BLOCK as u64 + 173;
        let mut intermediate = Vec::new();
        let peak = render_offline_unclamped(tone_graph(), frames, &[], |chunk| {
            intermediate.extend_from_slice(chunk);
            Ok::<_, ()>(())
        })
        .unwrap();
        assert!(peak > 1.0);
        let mut mix = Vec::new();
        render_offline(tone_graph(), frames, &[], |chunk| {
            mix.extend_from_slice(chunk);
            Ok::<_, ()>(())
        })
        .unwrap();
        assert_eq!(mix.len(), frames as usize * 2);
        assert_eq!(intermediate.len(), mix.len());
        assert!(
            intermediate
                .iter()
                .zip(mix)
                .all(|(&raw, mixed)| raw.clamp(-1.0, 1.0) == mixed)
        );
    }

    #[test]
    fn setup_commands_apply_from_the_first_frame_and_errors_stop_the_render() {
        let mut chunks = 0;
        let result = render_offline(
            tone_graph(),
            10 * OFFLINE_BLOCK as u64,
            &[EngineCommand::SetGain { node: 1, gain: 0.0 }],
            |chunk| {
                assert!(chunk.iter().all(|s| *s == 0.0));
                chunks += 1;
                if chunks == 3 {
                    Err("disk full")
                } else {
                    Ok(())
                }
            },
        );
        assert!(matches!(
            result,
            Err(OfflineRenderError::Output("disk full"))
        ));
        assert_eq!(chunks, 3);
    }

    #[test]
    fn a_45_minute_render_streams_in_bounded_chunks() {
        // An empty mix: the point is the length, not the sound.
        let frames = 48_000 * 60 * 45;
        let mut seen = 0_u64;
        let mut largest = 0;
        let mut builder = GraphBuilder::new(48_000);
        builder.add_node(NodeSpec::master(9));
        render_offline(builder.build().unwrap(), frames, &[], |chunk| {
            seen += (chunk.len() / 2) as u64;
            largest = largest.max(chunk.len());
            Ok::<(), ()>(())
        })
        .unwrap();
        assert_eq!(seen, frames);
        assert_eq!(largest, OFFLINE_BLOCK * 2);
    }
}
