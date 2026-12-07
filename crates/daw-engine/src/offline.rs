// SPDX-License-Identifier: GPL-3.0-or-later
//! Offline rendering through the playback engine (maturity 2).
//!
//! Export runs the same [`RenderEngine`] block path as playback: the
//! graph's arrangement sequencer, automation ramps, controller lanes and
//! the output clamp all behave exactly as they do live. Output is handed
//! out in small interleaved chunks, so a caller can stream it to disk and
//! memory stays bounded whatever the length.

use crate::engine::{EngineCommand, create_render_engine};
use crate::graph::AudioGraph;
use crate::parallel::{RenderPool, default_workers};

/// Frames per chunk handed to the writer.
pub const OFFLINE_BLOCK: usize = 1024;

#[derive(Debug)]
pub enum OfflineRenderError<E> {
    Media(std::io::Error),
    Output(E),
}

impl<E: std::fmt::Display> std::fmt::Display for OfflineRenderError<E> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Media(error) => error.fmt(formatter),
            Self::Output(error) => error.fmt(formatter),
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
) -> Result<f32, E> {
    assert!(
        !graph.has_blocking_media(),
        "use render_offline_checked for blocking media"
    );
    render_offline_checked(graph, frames, setup, write).map_err(|error| match error {
        OfflineRenderError::Output(error) => error,
        OfflineRenderError::Media(_) => unreachable!("graph has no blocking media"),
    })
}

/// Render as in [`render_offline`], with optional blocking disk sources.
/// A checked source read failure stops the export before handing out a
/// chunk containing those samples.
pub fn render_offline_checked<E>(
    graph: AudioGraph,
    frames: u64,
    setup: &[EngineCommand],
    write: impl FnMut(&[f32]) -> Result<(), E>,
) -> Result<f32, OfflineRenderError<E>> {
    render_offline_with_clamp(graph, frames, setup, true, write)
}

/// Checked offline rendering without the output clamp. Track prints and
/// stems preserve pre-fader headroom, with the same disk error handling.
pub fn render_offline_unclamped<E>(
    graph: AudioGraph,
    frames: u64,
    setup: &[EngineCommand],
    write: impl FnMut(&[f32]) -> Result<(), E>,
) -> Result<f32, OfflineRenderError<E>> {
    render_offline_with_clamp(graph, frames, setup, false, write)
}

fn render_offline_with_clamp<E>(
    graph: AudioGraph,
    frames: u64,
    setup: &[EngineCommand],
    clamp: bool,
    mut write: impl FnMut(&[f32]) -> Result<(), E>,
) -> Result<f32, OfflineRenderError<E>> {
    let (mut controller, mut engine) = create_render_engine(graph);
    engine.set_render_pool(RenderPool::start_offline(default_workers()));
    // A fresh engine's queue holds far more than a few setup commands.
    for &command in setup {
        let _ = controller.immediate(command);
    }
    let _ = controller.seek_arrangement(0, 1);
    let _ = controller.immediate(EngineCommand::Play);
    let mut buffer = vec![0.0_f32; OFFLINE_BLOCK * 2];
    let mut left = frames;
    let mut peak = 0.0_f32;
    while left > 0 {
        let len = left.min(OFFLINE_BLOCK as u64) as usize;
        let chunk = &mut buffer[..len * 2];
        if clamp {
            engine.process_interleaved(chunk, 2);
        } else {
            engine.process_interleaved_unclamped(chunk, 2);
        }
        if let Some(error) = engine.graph().media_read_error() {
            return Err(OfflineRenderError::Media(std::io::Error::new(
                error.kind(),
                error.to_string(),
            )));
        }
        peak = chunk
            .iter()
            .fold(peak, |peak, sample| peak.max(sample.abs()));
        write(chunk).map_err(OfflineRenderError::Output)?;
        left -= len as u64;
    }
    drop(controller);
    Ok(peak)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::arrangement_schedule::ArrangementSchedule;
    use crate::engine::create_engine;
    use crate::graph::{GraphBuilder, NodeSpec, Source};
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
        assert_eq!(result, Err("disk full"));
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
