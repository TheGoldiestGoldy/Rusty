// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;

fn studio_with(instrument: BuiltinInstrument) -> Studio {
    let mut studio = Studio::with_sample_rate(48_000);
    studio.project.tracks[0].instrument = Some(instrument);
    studio
}

#[test]
fn same_kind_replacement_has_its_own_state_key_and_live_handle() {
    let kind = daw_engine::NativeKind::Piano;
    let mut studio = studio_with(BuiltinInstrument::native(
        kind.bank(),
        "First",
        kind.default_values(),
    ));
    studio.selected_track = Some(1);
    let state_key = |studio: &mut Studio| {
        midi_source_state_key(
            &studio.project.tracks[0],
            &mut studio.native_samples,
            studio.soundfont_library.loaded(),
            studio.instrument_handles.tones(),
            true,
        )
    };
    let _old_graph = studio.compiled_graph_with_live(true).unwrap();
    let old_key = studio.instrument_key(1).unwrap();
    let old_state = state_key(&mut studio);
    let old_handle = studio.instrument_handles.native(&old_key).unwrap().clone();
    let mut values = kind.default_values();
    values[0] = 0.123;
    studio.set_native_values(1, &values, Some("Edited"));
    assert_eq!(studio.instrument_key(1), Some(old_key));
    assert_eq!(state_key(&mut studio), old_state);
    assert_eq!(old_handle.get(0), 0.123);

    studio.assign_native_device(kind, 0);
    let new_key = studio.instrument_key(1).unwrap();
    assert_ne!(new_key, old_key);
    assert_ne!(state_key(&mut studio), old_state);
    let _new_graph = studio.compiled_graph_with_live(true).unwrap();
    assert!(!std::sync::Arc::ptr_eq(
        studio.instrument_handles.native(&new_key).unwrap(),
        &old_handle
    ));
    assert_eq!(old_handle.get(0), 0.123);
}

#[test]
fn offline_graphs_do_not_share_or_reset_live_native_handles() {
    let mut lnf = studio_with(BuiltinInstrument::lnf1(
        *daw_engine::Lnf1Params::default().values(),
    ));
    let _live = lnf.compiled_graph_with_live(true).unwrap();
    let handle = lnf
        .instrument_handles
        .lnf1(&lnf.instrument_key(1).unwrap())
        .unwrap()
        .clone();
    let before = std::sync::Arc::strong_count(&handle);
    let _offline = lnf.compiled_graph_with_live(false).unwrap();
    assert_eq!(std::sync::Arc::strong_count(&handle), before);

    let kind = daw_engine::NativeKind::Piano;
    let mut native = studio_with(BuiltinInstrument::native(
        kind.bank(),
        "mda Piano",
        kind.default_values(),
    ));
    let _live = native.compiled_graph_with_live(true).unwrap();
    let handle = native
        .instrument_handles
        .native(&native.instrument_key(1).unwrap())
        .unwrap()
        .clone();
    let mut values = kind.default_values();
    values[0] = 0.123;
    handle.set_values(&values);
    let before = std::sync::Arc::strong_count(&handle);
    let _offline = native.compiled_graph_with_live(false).unwrap();
    assert_eq!(std::sync::Arc::strong_count(&handle), before);
    assert_eq!(handle.get(0), 0.123);

    let mut sampler = studio_with(BuiltinInstrument::sampler(SamplerState::default()));
    let _live = sampler.compiled_graph_with_live(true).unwrap();
    let handle = sampler
        .instrument_handles
        .sampler(&sampler.instrument_key(1).unwrap())
        .unwrap()
        .clone();
    let mut params = handle.params();
    params.gain = 0.123;
    handle.set_params(params);
    let before = std::sync::Arc::strong_count(&handle);
    let _offline = sampler.compiled_graph_with_live(false).unwrap();
    assert_eq!(std::sync::Arc::strong_count(&handle), before);
    assert_eq!(handle.params().gain, 0.123);

    let mut drum = studio_with(BuiltinInstrument::drum_rack(
        daw_core::DrumRackState::default(),
    ));
    let _live = drum.compiled_graph_with_live(true).unwrap();
    let handle = drum
        .instrument_handles
        .drum_rack(&drum.instrument_key(1).unwrap())
        .unwrap()
        .clone();
    let mut params = handle.params();
    params.pads[0].gain = 0.123;
    handle.set_params(params);
    let before = std::sync::Arc::strong_count(&handle);
    let _offline = drum.compiled_graph_with_live(false).unwrap();
    assert_eq!(std::sync::Arc::strong_count(&handle), before);
    assert_eq!(handle.params().pads[0].gain, 0.123);
}

#[test]
fn native_instrument_families_render_automation_identically_live_and_offline() {
    use daw_core::{
        AutomationSegment,
        rack_params::{DrumField, MultiSamplerParam},
        sampler_params::SamplerParam,
    };
    let sample_ref = SampleRef::File {
        path: "native-automation-fixture.wav".into(),
    };
    let folder = std::env::temp_dir().join(format!("rusty-automation-sfz-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let sfz = SampleRef::File {
        path: folder.join("fixture.sfz"),
    };
    let mut drum = daw_core::DrumRackState::default();
    drum.pads[0].sample = Some(sample_ref.clone());
    let mut fixtures: Vec<_> = daw_engine::NativeKind::ALL
        .into_iter()
        .map(|kind| {
            let mut values = kind.default_values();
            // The test renders only 100 ticks. Hear rate automation from
            // the start instead of waiting for Soft Brass's delayed vibrato.
            if kind == daw_engine::NativeKind::June {
                values[daw_core::native_params::june::DELAY] = 0.0;
            }
            (
                BuiltinInstrument::native(kind.bank(), kind.presets()[0].name, values),
                0,
                60,
            )
        })
        .collect();
    fixtures.extend([
        (
            BuiltinInstrument::lnf1(*daw_engine::Lnf1Params::default().values()),
            daw_engine::Lnf1ParamId::OutputLevel as u16,
            60,
        ),
        (
            BuiltinInstrument::sampler(SamplerState {
                sample: Some(sample_ref.clone()),
                ..Default::default()
            }),
            SamplerParam::Gain as u16,
            60,
        ),
        (
            BuiltinInstrument::drum_rack(drum),
            DrumField::Gain.index(0).unwrap(),
            daw_core::DRUM_FIRST_NOTE,
        ),
        (
            BuiltinInstrument::multisampler(MultiSamplerState {
                sfz: Some(sfz.clone()),
                ..Default::default()
            }),
            MultiSamplerParam::Gain as u16,
            60,
        ),
    ]);
    let pcm: Vec<i16> = (0..24_000)
        .map(|i| (8_000.0 * (i as f32 * 0.057).sin()) as i16)
        .collect();
    let stereo: Vec<StereoFrame> = pcm
        .iter()
        .map(|&sample| {
            let value = f32::from(sample) / 32_768.0;
            StereoFrame {
                left: value,
                right: value,
            }
        })
        .collect();
    // As the loader does.
    let stereo: Arc<[StereoFrame]> = daw_engine::process::shared(|| stereo.into());
    let mut writer = hound::WavWriter::create(
        folder.join("a.wav"),
        hound::WavSpec {
            channels: 1,
            sample_rate: 48_000,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        },
    )
    .unwrap();
    pcm.iter().for_each(|&s| writer.write_sample(s).unwrap());
    writer.finalize().unwrap();
    // Every list a region can have. The callback reads them all.
    std::fs::write(
        folder.join("fixture.sfz"),
        "<control> set_cc20=127 <region> sample=a.wav lokey=0 hikey=127 locc1=0 hicc1=127 amp_velcurve_64=0.8 \
         amplitude_oncc20=50 pan_oncc21=20 amp_veltrack_oncc22=10 ampeg_release_oncc23=1",
    )
    .unwrap();
    // The loader itself, so that the check sees where it builds things.
    let multisample = MultiSampleCache::default().get(&sfz, true).unwrap();
    assert!(
        multisample.unsupported.is_empty(),
        "{:?}",
        multisample.unsupported
    );
    let shaped = AutomationSegment::Curve {
        bend: 0.75.try_into().unwrap(),
    };
    for (instrument, param, pitch) in fixtures {
        let uid = instrument.uid;
        let bank = instrument.bank.clone();
        let mut studio = studio_with(instrument);
        studio.view = View::Arrangement;
        studio.project.metronome_enabled = false;
        studio.project.tracks.truncate(1);
        studio.native_samples.set_rate(48_000);
        studio.native_samples.slots.insert(
            sample_ref.clone(),
            NativeSampleSlot::Ready(NativeSample {
                frames: stereo.clone(),
                peaks: native_sample_peaks(&stereo),
            }),
        );
        studio
            .multi_samples
            .slots
            .insert(sfz.clone(), MultiSlot::Ready(multisample.clone()));
        let track = &mut studio.project.tracks[0];
        let track_id = track.id;
        track.muted = false;
        track.clips = vec![Clip {
            id: 713,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(PPQ),
            kind: ClipKind::Midi(MidiClip::new(vec![MidiNote {
                expression: None,
                step: Default::default(),
                pitch,
                start: MusicalTime::ZERO,
                duration: MusicalTime::from_ticks(PPQ),
                velocity: 100,
                muted: false,
            }])),
            scale_override: None,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
            groove: None,
            color: None,
        }];
        track.automation.clear();
        studio.show_native_instrument_lane(&egui::Context::default(), track_id, uid, param);
        let points = [
            (0, 0.98, shaped),
            (17, 0.15, AutomationSegment::Hold),
            (43, 0.8, shaped),
            (77, 0.3, AutomationSegment::Linear),
        ];
        let lane = &mut studio.project.track_mut(track_id).unwrap().automation[0];
        for (tick, value, segment) in points {
            let index = lane.set_point(MusicalTime::from_ticks(tick), value);
            lane.points[index].segment = segment;
        }
        let schedule = studio.compiled_arrangement_schedule();
        assert_eq!(schedule.curves().len(), 1, "{bank}");
        let frame_count = studio.tick_to_frame(100);
        let render = |graph, schedule: &ArrangementSchedule| {
            let mut graph: daw_engine::AudioGraph = graph;
            graph.set_sequencer(ArrangementSequencer::new(schedule));
            let mut exported = Vec::new();
            daw_engine::offline::render_offline(graph, frame_count, &[], |chunk| {
                exported.extend_from_slice(chunk);
                Ok::<(), ()>(())
            })
            .unwrap();
            exported
        };
        let exported = render(studio.compiled_graph_with_live(false).unwrap(), &schedule);
        assert!(
            exported.iter().any(|sample| sample.abs() > 0.0001),
            "{bank} rendered silence"
        );
        studio.project.track_mut(track_id).unwrap().automation[0].enabled = false;
        let manual = studio.compiled_arrangement_schedule();
        assert!(manual.curves().is_empty());
        assert_ne!(
            exported,
            render(studio.compiled_graph_with_live(false).unwrap(), &manual),
            "{bank} automation produced manual PCM"
        );
        studio.project.track_mut(track_id).unwrap().automation[0].enabled = true;
        let mut graph = studio.compiled_graph_with_live(true).unwrap();
        graph.set_sequencer(ArrangementSequencer::new(&schedule));
        let (mut controller, mut engine) = daw_engine::create_engine(graph);
        controller.seek_arrangement(0, 1).unwrap();
        controller.immediate(EngineCommand::Play).unwrap();
        let mut block = [0.0; 257 * 2];
        for (at, expected) in exported.chunks(block.len()).enumerate() {
            engine.process_interleaved(&mut block[..expected.len()], 2);
            for (offset, (&expected, &actual)) in expected.iter().zip(&block).enumerate() {
                assert_eq!(
                    expected.to_bits(),
                    actual.to_bits(),
                    "{bank} sample {}: {expected} vs {actual}",
                    at * block.len() + offset
                );
            }
        }
    }
}

#[test]
fn offline_multisampler_does_not_share_the_live_handle() {
    let sfz = SampleRef::File {
        path: "isolated-fixture.sfz".into(),
    };
    let state = MultiSamplerState {
        sfz: Some(sfz.clone()),
        ..Default::default()
    };
    let mut studio = studio_with(BuiltinInstrument::multisampler(state));
    studio.multi_samples.slots.insert(
        sfz,
        MultiSlot::Ready(std::sync::Arc::new(MultiSampleSet::default())),
    );
    let _live = studio.compiled_graph_with_live(true).unwrap();
    let handle = studio
        .instrument_handles
        .multi(&studio.instrument_key(1).unwrap())
        .unwrap()
        .clone();
    let before = std::sync::Arc::strong_count(&handle);
    let _offline = studio.compiled_graph_with_live(false).unwrap();
    assert_eq!(std::sync::Arc::strong_count(&handle), before);
}

const BANK: &str = "qa-two-programs.sf2";

fn soundfont_studio() -> Studio {
    let mut studio = Studio::with_sample_rate(48_000);
    let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../daw-engine/tests/fixtures")
        .join(BANK);
    let parsed = daw_engine::instruments::load_sound_font(&fixture).unwrap();
    studio.soundfont_library.insert_loaded(BANK, parsed);
    studio.project = Project::new("Held SoundFont voice", Tempo::default());
    let mut track = Track::new(1, "Keys", TrackKind::Midi);
    track.instrument = Some(BuiltinInstrument::new(BANK, "Acoustic Grand Piano"));
    studio.project.tracks.push(track);
    studio
}

struct Playing {
    control: daw_engine::Controller,
    engine: daw_engine::RenderEngine,
    node: u32,
}

impl Playing {
    fn holding_a_note(studio: &mut Studio) -> Self {
        let graph = studio.compiled_graph_with_live(true).unwrap();
        let node = Studio::track_midi_node(1).unwrap();
        let (control, engine) = daw_engine::create_engine(graph);
        let mut playing = Self {
            control,
            engine,
            node,
        };
        playing.send(EngineCommand::SetMonitoring(true));
        playing.send(EngineCommand::NoteOn {
            node,
            note: 60,
            velocity: 127,
        });
        assert!(peak(&playing.render()) > 0.001);
        playing
    }

    fn send(&mut self, command: EngineCommand) {
        self.control.immediate(command).unwrap();
    }

    fn swap(&mut self, studio: &mut Studio) {
        let next = studio.compiled_graph_with_live(true).unwrap();
        assert!(self.control.replace_graph_live(next, 1).is_ok());
    }

    /// 100 ms of output.
    fn render(&mut self) -> Vec<f32> {
        let mut out = vec![0.0; 9_600];
        self.engine.process_interleaved(&mut out, 2);
        out
    }
}

/// Peak of the second half, after the live swap's crossfade has ended.
fn peak(out: &[f32]) -> f32 {
    out[out.len() / 2..]
        .iter()
        .fold(0.0, |peak, sample| peak.max(sample.abs()))
}

#[test]
fn a_held_soundfont_track_note_survives_an_unrelated_edit_and_still_stops() {
    let mut studio = soundfont_studio();
    let mut playing = Playing::holding_a_note(&mut studio);
    studio.project.tracks[0].name = "Renamed".into();
    playing.swap(&mut studio);
    assert!(peak(&playing.render()) > 0.001, "the held note was cut");
    // The release reaches the voice that was carried over.
    playing.send(EngineCommand::NoteOff {
        node: playing.node,
        note: 60,
    });
    for _ in 0..30 {
        playing.render();
    }
    assert!(peak(&playing.render()) < 0.001, "the note is stuck");
}

#[test]
fn a_changed_or_removed_soundfont_does_not_keep_sounding() {
    for preset in [Some("Bright Acoustic Piano"), None] {
        let mut studio = soundfont_studio();
        let mut playing = Playing::holding_a_note(&mut studio);
        studio.project.tracks[0].instrument =
            preset.map(|preset| BuiltinInstrument::new(BANK, preset));
        playing.swap(&mut studio);
        playing.render();
        assert!(peak(&playing.render()) < 0.001, "{preset:?}");
    }
}

#[test]
fn a_preset_change_after_a_live_edit_reaches_the_running_soundfont() {
    let mut studio = soundfont_studio();
    let mut playing = Playing::holding_a_note(&mut studio);
    studio.project.tracks[0].name = "Renamed".into();
    playing.swap(&mut studio);
    assert!(peak(&playing.render()) > 0.001);
    // The preset knob talks to the handle made by the latest build. A new
    // synth has no held note, so the track falls silent if it gets there.
    let preset = studio.project.tracks[0]
        .instrument
        .as_ref()
        .unwrap()
        .resolve();
    let synth = daw_engine::instruments::build_synth(
        &studio.soundfont_library.loaded()[BANK],
        48_000,
        preset.channel,
        1,
    )
    .unwrap();
    studio
        .instrument_handles
        .soundfont_mut(playing.node)
        .unwrap()
        .replace(synth, preset.channel)
        .unwrap();
    playing.render();
    assert!(
        peak(&playing.render()) < 0.001,
        "the old synth kept playing"
    );
}

#[test]
fn a_soundfont_with_a_moved_controller_starts_fresh() {
    let mut studio = soundfont_studio();
    let mut playing = Playing::holding_a_note(&mut studio);
    // A pedal whose release the edit deletes must not stay down.
    playing.send(EngineCommand::LiveMidi {
        node: playing.node,
        channel: 0,
        message: daw_engine::live_plugin::LiveMidiMessage::ControlChange(64, 127),
    });
    playing.render();
    studio.project.tracks[0].name = "Renamed".into();
    playing.swap(&mut studio);
    playing.render();
    assert!(peak(&playing.render()) < 0.001);
}

#[test]
fn a_sequenced_soundfont_note_holds_through_an_edit_until_it_is_deleted() {
    let mut studio = soundfont_studio();
    studio.view = View::Arrangement;
    studio.project.tracks[0].clips.push(Clip {
        id: 20,
        start: MusicalTime::ZERO,
        duration: MusicalTime::from_ticks(PPQ * 16),
        kind: ClipKind::Midi(daw_core::MidiClip::new(vec![daw_core::MidiNote {
            expression: None,
            step: Default::default(),
            pitch: 60,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(PPQ * 16),
            velocity: 127,
            muted: false,
        }])),
        scale_override: None,
        envelopes: Vec::new(),
        session_capture: None,
        take_id: None,
        groove: None,
        color: None,
    });
    let graph = |studio: &mut Studio| {
        let mut graph = studio.compiled_graph_with_live(true).unwrap();
        let schedule = studio.compiled_arrangement_schedule();
        graph.set_sequencer(studio.arrangement_sequencer(&schedule));
        graph
    };
    let (control, engine) = daw_engine::create_engine(graph(&mut studio));
    let mut playing = Playing {
        control,
        engine,
        node: Studio::track_midi_node(1).unwrap(),
    };
    playing.send(EngineCommand::Play);
    assert!(peak(&playing.render()) > 0.001);

    studio.project.tracks[0].name = "Renamed".into();
    let next = graph(&mut studio);
    assert!(playing.control.replace_graph_live(next, 1).is_ok());
    assert!(peak(&playing.render()) > 0.001, "the held note was cut");

    studio.project.tracks[0].clips.clear();
    let next = graph(&mut studio);
    assert!(playing.control.replace_graph_live(next, 2).is_ok());
    for _ in 0..30 {
        playing.render();
    }
    assert!(peak(&playing.render()) < 0.001, "the deleted note is stuck");
}

/// The same instrument as `soundfont_studio`, inside an instrument rack.
fn soundfont_rack_studio() -> Studio {
    use daw_core::device_rack::{DeviceRack, RackChain, RackInstrument, RackKind};
    let mut studio = soundfont_studio();
    let track = &mut studio.project.tracks[0];
    let device = track.instrument.take().unwrap();
    let mut chain = RackChain::new(3);
    chain.instrument = Some(RackInstrument::Native(Box::new(device)));
    track.racks.push(DeviceRack {
        uid: 2,
        kind: RackKind::Instrument,
        selector: 0,
        chains: vec![chain],
        macros: Default::default(),
    });
    track.device_chain = Some(daw_core::TrackDeviceChain {
        instrument_rack: Some(2),
        ..Default::default()
    });
    studio
}

#[test]
fn a_held_soundfont_note_survives_an_edit_after_play_and_after_a_seek() {
    for (name, rack) in [("rack", true), ("flat", false)] {
        for seek_while_playing in [false, true] {
            let mut studio = if rack {
                soundfont_rack_studio()
            } else {
                soundfont_studio()
            };
            let mut playing = Playing::holding_a_note(&mut studio);
            // Play sends a seek and then starts, as the transport bar does.
            playing.control.seek_arrangement(0, 1).unwrap();
            playing.send(EngineCommand::Play);
            playing.render();
            if seek_while_playing {
                playing.control.seek_arrangement(48_000, 2).unwrap();
                playing.render();
            }
            playing.send(EngineCommand::NoteOn {
                node: playing.node,
                note: 60,
                velocity: 127,
            });
            assert!(peak(&playing.render()) > 0.001);
            studio.project.tracks[0].name = "Renamed".into();
            let next = studio.compiled_graph_with_live(true).unwrap();
            assert!(playing.control.replace_graph_live(next, 3).is_ok());
            assert!(
                peak(&playing.render()) > 0.001,
                "{name}, seek while playing: {seek_while_playing}"
            );
        }
    }
}

/// Loudness of a new note after an edit.
fn new_note_level(playing: &mut Playing) -> f32 {
    playing.send(EngineCommand::NoteOn {
        node: playing.node,
        note: 60,
        velocity: 127,
    });
    playing.render();
    let out = playing.render();
    out.iter().map(|sample| sample.abs()).sum::<f32>() / out.len() as f32
}

#[test]
fn undoing_a_preset_change_does_not_keep_the_replaced_soundfont() {
    let mut studio = soundfont_studio();
    let mut reference = Playing::holding_a_note(&mut studio);
    reference.send(EngineCommand::NoteOff {
        node: reference.node,
        note: 60,
    });
    for _ in 0..30 {
        reference.render();
    }
    let expected = new_note_level(&mut reference);

    for drained in [false, true] {
        let mut studio = soundfont_studio();
        let mut playing = Playing::holding_a_note(&mut studio);
        let preset = studio.project.tracks[0]
            .instrument
            .as_ref()
            .unwrap()
            .resolve();
        let synth = daw_engine::instruments::build_synth(
            &studio.soundfont_library.loaded()[BANK],
            48_000,
            preset.channel,
            1,
        )
        .unwrap();
        // The preset knob swaps the synth without a rebuild.
        studio
            .instrument_handles
            .soundfont_mut(playing.node)
            .unwrap()
            .replace(synth, preset.channel)
            .unwrap();
        if drained {
            playing.render();
        }
        // Undo: the project names the first preset again, so the key matches.
        playing.swap(&mut studio);
        playing.render();
        let level = new_note_level(&mut playing);
        assert!(
            (level - expected).abs() < expected * 0.05,
            "drained: {drained}, {level} is not {expected}"
        );
    }
}
