// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;

type Discovery = std::sync::mpsc::Sender<Result<Vec<CaptureSource>, String>>;

fn pulse(id: &str, label: &str, channels: usize) -> CaptureSource {
    CaptureSource {
        id: cpal::DeviceId::new(cpal::HostId::PulseAudio, id),
        label: label.into(),
        channels,
    }
}

fn air() -> CaptureSource {
    pulse("alsa_input.usb-AIR_192_6", "AIR 192|6", 2)
}

fn mono(source: &CaptureSource, channel: usize) -> InputChoice {
    InputChoice::Source {
        id: source.saved_id().into_owned(),
        label: source.label.clone(),
        channels: InputChannelMap::Mono(channel),
    }
}

/// An empty project whose device discovery is a channel the test owns, so
/// no real device query can start while the sender is alive.
fn studio(devices: Option<Vec<CaptureSource>>) -> (Studio, Discovery) {
    let mut studio = Studio::with_project(48_000, Studio::empty_project());
    studio.project.tracks.clear();
    studio.backend = Backend::PulseAudio;
    let (sender, receiver) = std::sync::mpsc::channel();
    studio.capture_refresh = Some(receiver);
    studio.capture_devices = devices.map(|devices| (Instant::now(), Ok(devices)));
    (studio, sender)
}

fn plan(tracks: &[Track], devices: &[CaptureSource]) -> NewInputPlan {
    plan_with(tracks, &HashMap::new(), devices)
}

fn plan_with(
    tracks: &[Track],
    session: &HashMap<u64, InputChannelMap>,
    devices: &[CaptureSource],
) -> NewInputPlan {
    let occupants = input_occupants(tracks, session, devices);
    let candidates: Vec<_> = devices
        .iter()
        .filter(|source| assignable_input_source(source))
        .cloned()
        .collect();
    plan_new_track_input(&candidates, &occupants)
}

fn alsa(id: &str, channels: usize) -> CaptureSource {
    CaptureSource {
        id: cpal::DeviceId::new(cpal::HostId::Alsa, id),
        label: format!("ALSA · {id}"),
        channels,
    }
}

fn row_labels(devices: &[CaptureSource], occupants: &[InputOccupant]) -> Vec<String> {
    shared_input_entries(devices, occupants)
        .into_iter()
        .map(|(label, _)| label)
        .collect()
}

fn track_on(id: u64, source: &CaptureSource, channels: RecordInputChannels) -> Track {
    let mut track = Track::new(id, format!("AUDIO {id}"), TrackKind::Audio);
    track.record_input = Some(source.label.clone());
    track.record_input_id = Some(source.saved_id().into_owned());
    track.record_input_channels = channels;
    track
}

#[test]
fn unarmed_armed_auto_and_stereo_tracks_all_reserve_their_channels() {
    let devices = [air()];
    assert_eq!(
        plan(&[], &devices),
        NewInputPlan::Assign(mono(&devices[0], 0))
    );
    let mut first = track_on(1, &devices[0], RecordInputChannels::Mono1);
    for armed in [false, true] {
        first.armed = armed;
        assert_eq!(
            plan(&[first.clone()], &devices),
            NewInputPlan::Assign(mono(&devices[0], 1))
        );
    }
    // Freeing input 1 makes it the next choice again.
    let second = track_on(2, &devices[0], RecordInputChannels::Mono2);
    assert_eq!(
        plan(&[second], &devices),
        NewInputPlan::Assign(mono(&devices[0], 0))
    );
    let stereo = track_on(3, &devices[0], RecordInputChannels::Stereo);
    assert_eq!(
        plan(&[stereo], &devices),
        NewInputPlan::Ask(AskReason::Full)
    );
    // An auto track has no input of its own until it is armed.
    let mut auto = Track::new(4, "Auto", TrackKind::Audio);
    assert_eq!(
        plan(&[auto.clone()], &devices),
        NewInputPlan::Assign(mono(&devices[0], 0))
    );
    auto.armed = true;
    assert_eq!(plan(&[auto], &devices), NewInputPlan::Ask(AskReason::Full));
}

#[test]
fn taps_other_kinds_and_missing_devices_reserve_nothing() {
    let devices = [air()];
    let mut tap = track_on(1, &devices[0], RecordInputChannels::Stereo);
    tap.input_tap = Some(AudioInputTap::Master);
    let midi = Track::new(2, "Keys", TrackKind::Midi);
    let gone = track_on(
        3,
        &pulse("alsa_input.gone", "Old mic", 2),
        RecordInputChannels::Stereo,
    );
    assert_eq!(
        plan(&[tap, midi, gone], &devices),
        NewInputPlan::Assign(mono(&devices[0], 0))
    );
}

#[test]
fn session_channels_reserve_only_when_the_device_has_them() {
    let devices = [pulse("alsa_input.quad", "Quad", 4)];
    let tracks = [
        track_on(1, &devices[0], RecordInputChannels::Stereo),
        track_on(2, &devices[0], RecordInputChannels::Stereo),
    ];
    let mut session = HashMap::from([(2, InputChannelMap::Mono(2))]);
    assert_eq!(
        plan_with(&tracks, &session, &devices),
        NewInputPlan::Ask(AskReason::SessionOnly)
    );
    assert_eq!(
        row_labels(&devices, &input_occupants(&tracks, &session, &devices)),
        [
            "Quad · in 1 · in use by AUDIO 1",
            "Quad · in 2 · in use by AUDIO 1",
            "Quad · in 3 (session only) · in use by AUDIO 2",
            "Quad · in 4 (session only)",
            "Quad · in 1+2 (stereo) · in use by AUDIO 1",
            "Quad · in 3+4 (stereo) (session only) · in use by AUDIO 2",
        ]
    );
    session.insert(2, InputChannelMap::Stereo(2));
    assert_eq!(
        plan_with(&tracks, &session, &devices),
        NewInputPlan::Ask(AskReason::Full)
    );
    session.insert(2, InputChannelMap::Mono(9));
    assert_eq!(
        plan_with(&tracks, &session, &devices),
        NewInputPlan::Ask(AskReason::SessionOnly)
    );
    // A session-only route leaves inputs 1 and 2 free to assign.
    session.insert(2, InputChannelMap::Mono(2));
    assert_eq!(
        plan_with(&tracks[1..], &session, &devices),
        NewInputPlan::Assign(mono(&devices[0], 0))
    );
}

#[test]
fn only_a_full_interface_says_all_inputs_are_in_use() {
    assert_eq!(
        audio_add_heading(&NewInputPlan::Ask(AskReason::Full)),
        "all inputs in use · choose one to share"
    );
    for reason in [AskReason::SessionOnly, AskReason::Ambiguous("Vox".into())] {
        assert!(!audio_add_heading(&NewInputPlan::Ask(reason)).contains("all inputs"));
    }
}

#[test]
fn alsa_and_pulse_names_are_compared_without_guessing() {
    use InputRelation::{Distinct, Same, Unknown};
    let hw = alsa("hw:CARD=A6,DEV=0", 2);
    for (other, relation) in [
        (alsa("hw:CARD=A6,DEV=0", 2), Same),
        (alsa("plughw:CARD=A6,DEV=0", 2), Same),
        (alsa("hw:CARD=A6,DEV=1", 2), Distinct),
        (alsa("hw:CARD=PCH,DEV=0", 2), Distinct),
        (alsa("front:CARD=A6,DEV=0", 2), Unknown),
        (alsa("default", 2), Unknown),
        (air(), Unknown),
    ] {
        assert_eq!(
            input_relation(&hw.id, &other.id),
            relation,
            "{}",
            other.label
        );
        assert_eq!(
            input_relation(&other.id, &hw.id),
            relation,
            "{}",
            other.label
        );
    }
    assert_eq!(
        input_relation(&air().id, &pulse("alsa_input.b", "B", 2).id),
        Distinct
    );
}

#[test]
fn an_ambiguous_alias_asks_and_names_the_track() {
    let devices = [
        air(),
        alsa("hw:CARD=A6,DEV=0", 2),
        alsa("plughw:CARD=A6,DEV=0", 2),
    ];
    let ambiguous = NewInputPlan::Ask(AskReason::Ambiguous("AUDIO 1".into()));
    let tracks = [track_on(1, &devices[1], RecordInputChannels::Mono1)];
    assert_eq!(plan(&tracks, &devices), ambiguous);
    let rows = row_labels(
        &devices,
        &input_occupants(&tracks, &HashMap::new(), &devices),
    );
    assert_eq!(rows[0], "AIR 192|6 · in 1 · may be in use by AUDIO 1");
    assert_eq!(rows[1], "AIR 192|6 · in 2");
    assert_eq!(
        rows[6],
        "ALSA · plughw:CARD=A6,DEV=0 · in 1 · in use by AUDIO 1"
    );
    // The Pulse driver does not list the saved ALSA route at all.
    assert_eq!(plan(&tracks, &devices[..1]), ambiguous);
    // Without the Pulse name, hw and plughw are known to be one device.
    assert_eq!(
        plan(&tracks, &devices[1..]),
        NewInputPlan::Assign(mono(&devices[1], 1))
    );
    // Where ALSA is listed, a missing ALSA device is known to be gone.
    let gone = track_on(
        1,
        &alsa("hw:CARD=Gone,DEV=0", 2),
        RecordInputChannels::Mono1,
    );
    assert_eq!(
        plan(&[gone], &devices),
        NewInputPlan::Assign(mono(&devices[0], 0))
    );
    // The same Pulse name is not ambiguous.
    let same = track_on(1, &devices[0], RecordInputChannels::Mono1);
    assert_eq!(
        plan(&[same], &devices),
        NewInputPlan::Assign(mono(&devices[0], 1))
    );
}

#[test]
fn sharing_names_the_other_tracks_on_both_destinations() {
    let (mut studio, _discovery) = studio(Some(vec![air()]));
    for _ in 0..3 {
        studio.apply_track_action(TrackAction::AddAudio);
    }
    studio.project.tracks[0].name = "Vox".into();
    studio.finish_audio_add(Some(mono(&air(), 0)));
    studio.project.tracks[2].name = "Double".into();
    assert!(
        studio.status.ends_with("also in use by Vox"),
        "{}",
        studio.status
    );

    let ctx = eg_test_context();
    let _ = ctx.run(egui::RawInput::default(), |ctx| {
        studio.draw_delete_window(ctx)
    });
    let occupants = ctx
        .data(|data| data.get_temp::<InputOccupants>(input_occupants_id()))
        .unwrap();
    let sharing: Vec<_> = studio
        .project
        .tracks
        .iter()
        .map(|track| studio.track_input_view(track).sharing(&[air()], &occupants))
        .collect();
    assert_eq!(
        sharing,
        [
            Some("in use by Double".to_owned()),
            None,
            Some("in use by Vox".to_owned())
        ]
    );
}

#[test]
fn long_sharer_lists_are_shortened() {
    assert_eq!(join_track_names(&["A", "B", "C"]), "A, B, C");
    assert_eq!(join_track_names(&["A", "B", "C", "D", "E"]), "A, B, C +2");
}

#[test]
fn monitors_loopbacks_and_unknown_channel_counts_are_never_assigned() {
    let skipped = [
        pulse("alsa_output.pci.monitor", "Speakers", 2),
        pulse("sink", "Monitor of Speakers", 2),
        pulse("alsa_input.platform-snd_aloop", "Loopback Analog Stereo", 2),
        pulse("alsa_input.unknown", "Unknown", 0),
        CaptureSource {
            id: cpal::DeviceId::new(cpal::HostId::Alsa, "default"),
            label: "ALSA default PCM (stereo)".into(),
            channels: 2,
        },
        jack_capture_source(0),
    ];
    assert_eq!(plan(&[], &skipped), NewInputPlan::Unassigned);
    assert!(assignable_input_source(&jack_capture_source(2)));
    let mut devices = skipped.to_vec();
    devices.push(pulse("alsa_input.mic", "Mic", 1));
    assert_eq!(
        plan(&[], &devices),
        NewInputPlan::Assign(mono(&devices[6], 0))
    );
}

#[test]
fn equal_labels_are_told_apart_by_stable_id() {
    let devices = [
        pulse("alsa_input.a", "USB Mic", 1),
        pulse("alsa_input.b", "USB Mic", 1),
    ];
    let on_b = track_on(1, &devices[1], RecordInputChannels::Mono1);
    assert_eq!(
        plan(&[on_b], &devices),
        NewInputPlan::Assign(mono(&devices[0], 0))
    );
    let on_a = track_on(1, &devices[0], RecordInputChannels::Mono1);
    let occupants = input_occupants(&[on_a], &HashMap::new(), &devices);
    assert_eq!(
        plan_new_track_input(&devices, &occupants),
        NewInputPlan::Ask(AskReason::Full)
    );
    assert_eq!(
        row_labels(&devices, &occupants),
        [
            "USB Mic (alsa_input.a) · in 1 · in use by AUDIO 1",
            "USB Mic (alsa_input.b) · in 1",
        ]
    );
}

#[test]
fn manual_adds_take_input_1_then_2_then_ask_and_can_cancel_or_share() {
    let (mut studio, _discovery) = studio(Some(vec![air()]));
    studio.apply_track_action(TrackAction::AddAudio);
    studio.apply_track_action(TrackAction::AddAudio);
    assert_eq!(studio.project.tracks.len(), 2);
    for (track, channels) in studio
        .project
        .tracks
        .iter()
        .zip([RecordInputChannels::Mono1, RecordInputChannels::Mono2])
    {
        assert_eq!(
            track.record_input_id.as_deref(),
            Some("alsa_input.usb-AIR_192_6")
        );
        assert_eq!(track.record_input_channels, channels);
    }

    let before = (
        studio.project.clone(),
        studio.next_id,
        studio.selected_track,
    );
    studio.dirty = false;
    studio.apply_track_action(TrackAction::AddAudio);
    assert_eq!(
        studio.pending_audio_add,
        Some(PendingAudioAdd {
            group: None,
            asking: true
        })
    );
    let ctx = eg_test_context();
    let _ = ctx.run(egui::RawInput::default(), |ctx| {
        studio.draw_delete_window(ctx)
    });
    assert!(
        studio.pending_audio_add.is_some(),
        "the prompt waits for the user"
    );
    let escape = egui::Event::Key {
        key: egui::Key::Escape,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    };
    let _ = ctx.run(
        egui::RawInput {
            events: vec![escape],
            ..Default::default()
        },
        |ctx| studio.draw_delete_window(ctx),
    );
    assert!(studio.pending_audio_add.is_none());
    assert_eq!(
        (
            studio.project.clone(),
            studio.next_id,
            studio.selected_track
        ),
        before
    );
    assert!(
        !studio.dirty,
        "asking and cancelling must not edit the project"
    );

    studio.apply_track_action(TrackAction::AddAudio);
    studio.finish_audio_add(Some(mono(&air(), 0)));
    assert_eq!(studio.project.tracks.len(), 3);
    assert_eq!(
        studio.project.tracks[..2],
        before.0.tracks[..],
        "existing tracks keep their inputs"
    );
    assert_eq!(
        studio.project.tracks[2].record_input_channels,
        RecordInputChannels::Mono1
    );
    assert!(studio.pending_audio_add.is_none());
}

#[test]
fn group_adds_follow_the_same_rule_and_land_in_the_group() {
    let (mut studio, _discovery) = studio(Some(vec![air()]));
    studio.apply_track_action(TrackAction::NewGroup(None));
    let group = studio.selected_track.unwrap();
    for _ in 0..3 {
        studio.apply_track_action(TrackAction::AddAudioToGroup(group));
    }
    assert_eq!(studio.project.tracks.len(), 3, "the third add waits");
    assert_eq!(
        studio.pending_audio_add,
        Some(PendingAudioAdd {
            group: Some(group),
            asking: true
        })
    );
    studio.finish_audio_add(Some(mono(&air(), 1)));
    let members: Vec<_> = studio
        .project
        .tracks
        .iter()
        .filter(|track| track.group_id == Some(group))
        .map(|track| track.record_input_channels)
        .collect();
    assert_eq!(
        members,
        [
            RecordInputChannels::Mono1,
            RecordInputChannels::Mono2,
            RecordInputChannels::Mono2,
        ]
    );

    studio.apply_track_action(TrackAction::AddAudioToGroup(group));
    studio.remove_track_confirmed(group);
    studio.advance_audio_add();
    assert!(
        studio.pending_audio_add.is_none(),
        "a deleted group drops its waiting track"
    );
    assert_eq!(studio.project.tracks.len(), 3);
}

#[test]
fn a_song_with_an_imported_clip_still_starts_at_input_1() {
    let (mut studio, _discovery) = studio(Some(vec![air()]));
    studio.add_audio_track(); // As a file drop does: on auto, not armed.
    for _ in 0..2 {
        studio.apply_track_action(TrackAction::AddAudio);
    }
    assert!(studio.pending_audio_add.is_none());
    assert_eq!(studio.project.tracks[0].record_input_id, None);
    let occupants = studio.known_input_occupants();
    let sharing: Vec<_> = studio
        .project
        .tracks
        .iter()
        .map(|track| studio.track_input_view(track).sharing(&[air()], &occupants))
        .collect();
    assert_eq!(sharing, [None, None, None]);
    let inputs: Vec<_> = studio.project.tracks[1..]
        .iter()
        .map(|track| track.record_input_channels)
        .collect();
    assert_eq!(
        inputs,
        [RecordInputChannels::Mono1, RecordInputChannels::Mono2]
    );
}

#[test]
fn routes_survive_duplicate_save_reopen_and_reversed_enumeration() {
    let other = pulse("alsa_input.zz-other", "Other", 2);
    let (mut studio, _discovery) = studio(Some(vec![air(), other.clone()]));
    for _ in 0..2 {
        studio.apply_track_action(TrackAction::AddAudio);
    }
    let second = studio.project.tracks[1].id;
    studio.apply_track_action(TrackAction::DuplicateChannel(second));
    assert_eq!(studio.project.tracks.len(), 3);
    let saved = daw_core::project_to_json(&studio.project, true).unwrap();
    studio.project = load_project_bytes(&saved).unwrap().project;
    studio.capture_devices = Some((Instant::now(), Ok(vec![other, air()])));
    let routes: Vec<_> = studio
        .project
        .tracks
        .iter()
        .map(|track| {
            let (source, channels) = studio.track_capture_settings(Some(track.id)).unwrap();
            (source.label.clone(), channels)
        })
        .collect();
    let on = |channel| ("AIR 192|6".to_owned(), InputChannelMap::Mono(channel));
    assert_eq!(
        routes,
        [on(0), on(1), on(1)],
        "a copy keeps its input and nothing is reassigned"
    );
}

#[test]
fn a_duplicate_keeps_an_input_the_project_cannot_save() {
    let quad = pulse("alsa_input.quad", "Quad", 4);
    let (mut studio, _discovery) = studio(Some(vec![quad.clone()]));
    studio.add_audio_track();
    let id = studio.selected_track.unwrap();
    studio.apply_track_input(id, mono(&quad, 2));
    studio.apply_track_action(TrackAction::DuplicateChannel(id));
    let copy = studio.selected_track.unwrap();
    assert_ne!(copy, id);
    let (_, channels) = studio.track_capture_settings(Some(copy)).unwrap();
    assert_eq!(channels, InputChannelMap::Mono(2));
}

#[test]
fn a_waiting_track_is_dropped_with_its_project_or_driver() {
    for switch_driver in [false, true] {
        let (mut studio, _discovery) = studio(None);
        studio.apply_track_action(TrackAction::AddAudio);
        assert!(studio.pending_audio_add.is_some());
        if switch_driver {
            studio.set_backend(Backend::Alsa);
        } else {
            assert!(studio.install_project_at(
                None,
                Studio::empty_project(),
                HashMap::new(),
                Vec::new()
            ));
        }
        assert!(
            studio.pending_audio_add.is_none(),
            "driver change: {switch_driver}"
        );
        assert!(
            studio
                .project
                .tracks
                .iter()
                .all(|track| track.kind != TrackKind::Audio)
        );
    }
}

#[test]
fn a_level_is_shown_only_for_an_input_that_reports_one() {
    let devices = [air()];
    let mut occupants = input_occupants(
        &[track_on(1, &devices[0], RecordInputChannels::Mono2)],
        &HashMap::new(),
        &devices,
    );
    assert_eq!(
        row_labels(&devices, &occupants)[1],
        "AIR 192|6 · in 2 · in use by AUDIO 1"
    );
    occupants[0].signal = true;
    let rows = row_labels(&devices, &occupants);
    assert_eq!(rows[0], "AIR 192|6 · in 1");
    assert_eq!(rows[1], "AIR 192|6 · in 2 · signal · in use by AUDIO 1");
    assert!(
        !rows[2].contains("signal"),
        "stereo needs its own level: {}",
        rows[2]
    );
}

#[test]
fn adding_waits_for_the_first_discovery() {
    let (mut studio, discovery) = studio(None);
    studio.apply_track_action(TrackAction::AddAudio);
    assert!(studio.project.tracks.is_empty());
    assert_eq!(
        studio.pending_audio_add,
        Some(PendingAudioAdd {
            group: None,
            asking: false
        })
    );
    discovery.send(Ok(vec![air()])).unwrap();
    studio.advance_audio_add();
    assert_eq!(studio.project.tracks.len(), 1);
    assert_eq!(
        studio.project.tracks[0].record_input_channels,
        RecordInputChannels::Mono1
    );
}

#[test]
fn without_known_hardware_or_from_record_the_track_stays_auto() {
    let (mut studio, _discovery) = studio(Some(vec![pulse("alsa_input.unknown", "Unknown", 0)]));
    studio.apply_track_action(TrackAction::AddAudio);
    studio.capture_devices = Some((Instant::now(), Err("no server".into())));
    studio.apply_track_action(TrackAction::AddAudio);
    studio.capture_devices = Some((Instant::now(), Ok(vec![air()])));
    studio.add_audio_track(); // Record's own path assigns nothing.
    assert_eq!(studio.project.tracks.len(), 3);
    assert!(
        studio
            .project
            .tracks
            .iter()
            .all(|track| TrackInputView::of(track).auto)
    );
}

#[test]
fn a_third_physical_input_is_only_used_when_picked_and_is_never_saved() {
    let quad = pulse("alsa_input.quad", "Quad", 4);
    let (mut studio, _discovery) = studio(Some(vec![quad.clone()]));
    for _ in 0..3 {
        studio.apply_track_action(TrackAction::AddAudio);
    }
    assert_eq!(
        studio.project.tracks.len(),
        2,
        "input 3 is not assigned without asking"
    );
    assert_eq!(
        studio.pending_audio_add,
        Some(PendingAudioAdd {
            group: None,
            asking: true
        })
    );
    assert!(studio.session_input_channels.is_empty());

    studio.finish_audio_add(Some(mono(&quad, 2)));
    assert_eq!(studio.project.tracks.len(), 3);
    let id = studio.selected_track.unwrap();
    assert_eq!(
        studio.session_input_channels.get(&id),
        Some(&InputChannelMap::Mono(2))
    );
    assert_eq!(studio.session_input_channels.len(), 1);
    let track = studio
        .project
        .tracks
        .iter()
        .find(|track| track.id == id)
        .unwrap();
    assert_eq!(track.record_input_channels, RecordInputChannels::default());
    assert!(studio.status.contains("session only"));
}
