// SPDX-License-Identifier: GPL-3.0-or-later
// Beats warp voices for Arrangement clips (brief 240 slice 7).

use super::*;

/// The Beats voice for a resident Arrangement clip, or `None` when the clip is
/// not a renderable Beats clip on a resident source. Transients and the slice
/// table are computed here, on the control thread, before the graph is
/// published. Export fails on a bad Beats clip; playback reports it in
/// `error` and plays the clip unwarped.
#[allow(clippy::too_many_arguments)]
pub(super) fn beats_lane_clip(
    project: &Project,
    sample_rate: u32,
    clip: &Clip,
    audio: &AudioClip,
    prepared: &PreparedAudio,
    placement: daw_engine::LaneClipPlacement,
    plugin_mode: PluginGraphMode,
    error: &mut Option<String>,
) -> Result<Option<daw_engine::BeatsLaneClip>, String> {
    let (AudioAsset::Resident(asset), Some(warp)) =
        (prepared.asset.as_ref(), audio.beats_settings())
    else {
        return Ok(None);
    };
    let bpm = project
        .tempo_map
        .tempo_at(clip.start)
        .map_or(120.0, |tempo| tempo.bpm());
    let voice = compile_warp_map(
        warp,
        clip,
        placement,
        asset.frames.len() as u64,
        project,
        sample_rate,
    )
    .and_then(|map| {
        daw_engine::BeatsLaneClip::new(
            placement,
            Arc::clone(&asset.frames),
            sample_rate,
            warp_params(clip.id, warp, bpm).speed,
            map,
        )
        .map_err(|error| error.to_string())
    });
    match (voice, plugin_mode) {
        (Ok(voice), _) => Ok(Some(voice)),
        (Err(reason), PluginGraphMode::Offline) => Err(format!(
            "{}: Beats warp could not be prepared: {reason}",
            audio.source.display()
        )),
        (Err(reason), _) => {
            *error = Some(format!(
                "{}: warp unavailable: {reason}",
                audio.source.display()
            ));
            Ok(None)
        }
    }
}

#[cfg(test)]
mod beats_tests {
    use super::*;

    /// A 90 BPM click loop set to Beats and following a 120 BPM project: each
    /// click lands on its beat within 2 ms, and export equals playback.
    #[test]
    fn beats_follow_tempo_clip_lands_clicks_on_the_grid_and_export_matches_playback() {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.view = View::Arrangement;
        studio
            .project
            .tracks
            .retain(|track| track.kind != TrackKind::Midi);
        studio.project.tempo_map = daw_core::TempoMap::new(Tempo::from_bpm(120.0).unwrap());
        let dir = std::env::temp_dir().join(format!("rusty-beats-parity-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let wav = dir.join("clicks-90.wav");
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: 48_000,
            bits_per_sample: 32,
            sample_format: hound::SampleFormat::Float,
        };
        // One click per beat at 90 BPM (32000 frames), over a quiet bed.
        let mut writer = hound::WavWriter::create(&wav, spec).unwrap();
        for i in 0..256_000_u32 {
            let phase = i % 32_000;
            let bed = 0.01 * (std::f32::consts::TAU * 110.0 * i as f32 / 48_000.0).sin();
            let click = if phase < 48 {
                0.8 * (1.0 - phase as f32 / 64.0)
            } else {
                0.0
            };
            writer.write_sample(bed + click).unwrap();
        }
        writer.finalize().unwrap();
        studio.decode_cached(&wav).unwrap();
        let mut audio = daw_core::AudioClip::new(wav.clone());
        audio.warp = Some(daw_core::WarpSettings {
            mode: daw_core::WarpMode::Beats,
            follow_tempo: true,
            source_bpm: Some(90.0),
            stretch_ratio: None,
            pitch_semitones: 0.0,
            fine_cents: 0.0,
            formant_preserve: false,
            map: None,
            engine_rev: daw_core::WARP_ENGINE_REV,
        });
        let mut track = Track::new(92, "BEATS", TrackKind::Audio);
        track.clips.push(Clip {
            id: 701,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(PPQ * 8),
            kind: ClipKind::Audio(audio),
            scale_override: None,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
            groove: None,
            color: None,
        });
        studio.project.tracks.push(track);
        studio.next_id = 1_000;
        assert!(!warp_unavailable(
            &studio.media,
            match &studio.project.tracks.last().unwrap().clips[0].kind {
                ClipKind::Audio(audio) => audio,
                ClipKind::Midi(_) => unreachable!(),
            }
        ));
        // Eight beats at 120 BPM.
        let frames: u64 = 192_000;
        let schedule = studio.compiled_arrangement_schedule();
        let compiled = studio.compiled_plugin_export_graph().unwrap();
        let rendered = dir.join("beats-mix.wav");
        render_mix_to_wav_compensated(
            compiled.graph,
            &schedule,
            frames,
            compiled.latency_frames,
            &rendered,
            48_000,
            compiled.runtimes,
        )
        .unwrap();
        let exported = hound::WavReader::open(rendered)
            .unwrap()
            .into_samples::<f32>()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        let mut worst = 0_u64;
        for beat in 1..8_u64 {
            let target = beat * 24_000;
            let found = (target - 480..target + 480)
                .find(|frame| exported[*frame as usize * 2].abs() > 0.3)
                .unwrap_or_else(|| panic!("no click near beat {beat} (frame {target})"));
            worst = worst.max(found.abs_diff(target));
            // Between beats only the bed (or its tail loop) sounds.
            let between = (target + 2_000..target + 20_000)
                .map(|frame| exported[frame as usize * 2].abs())
                .fold(0.0_f32, f32::max);
            assert!(
                between < 0.1,
                "stray click between beats after {beat}: {between}"
            );
        }
        println!(
            "BEATS_FOLLOW_TEMPO source_bpm=90 project_bpm=120 worst_click_error_frames={worst}"
        );
        assert!(worst <= 96, "click off the grid by {worst} frames");

        let mut graph = studio.compiled_graph_with_live(false).unwrap();
        graph.set_sequencer(ArrangementSequencer::new(&schedule));
        let (mut controller, mut engine) = daw_engine::create_engine(graph);
        controller
            .immediate(EngineCommand::SetGain {
                node: METRONOME_ID,
                gain: 0.0,
            })
            .unwrap();
        controller.seek_arrangement(0, 1).unwrap();
        controller.immediate(EngineCommand::Play).unwrap();
        let mut played = Vec::new();
        let mut buffer = vec![0.0_f32; 441 * 2];
        while played.len() < exported.len() {
            engine.process_interleaved(&mut buffer, 2);
            played.extend_from_slice(&buffer);
        }
        played.truncate(exported.len());
        let first = exported.iter().zip(&played).position(|(a, b)| a != b);
        assert_eq!(first, None, "Beats export and playback differ");
        let _ = fs::remove_dir_all(dir);
    }
}
