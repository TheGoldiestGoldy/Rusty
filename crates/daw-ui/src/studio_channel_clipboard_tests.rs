// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;
use std::collections::HashSet;

/// A MIDI channel with a clip, a Session clip, an EQ, a drum rack, a
/// plug-in insert, automation and mixer settings.
fn rich_studio() -> (Studio, u64) {
    let mut studio = Studio::with_sample_rate(48_000);
    let scene = studio.project.session.as_ref().unwrap().scenes[0];
    let source_id = studio.project.tracks[0].id;
    let group_id = studio.next_id;
    studio.next_id += 1;
    studio
        .project
        .tracks
        .insert(0, Track::new(group_id, "Bus", TrackKind::Group));
    let slot_id = studio.next_id;
    studio.next_id += 1;
    let track = studio.project.track_mut(source_id).unwrap();
    track.group_id = Some(group_id);
    track.volume = 0.7;
    track.pan = -0.4;
    track.muted = true;
    track.armed = true;
    let mut eq = BuiltinEffect::new(BuiltinEffectKind::Eq8);
    eq.gains_db[3] = 4.5;
    track.effects.push(eq);
    track.instrument = Some(BuiltinInstrument::drum_rack(default_drum_rack()));
    track.live_inserts = vec![ClapLiveInsert {
        uid: 0,
        bundle: PathBuf::from("/usr/lib/clap/X.clap"),
        class_id: "x".into(),
        enabled: false,
        state: None,
        last_touched: None,
        sidechain: None,
    }];
    let mut lane = daw_core::AutomationLane::new(daw_core::AutomationTarget::Volume);
    lane.set_point(MusicalTime::from_ticks(PPQ), 0.5);
    lane.set_point(MusicalTime::from_ticks(PPQ * 2), 0.75);
    lane.points[0].segment = daw_core::AutomationSegment::Hold;
    track.automation.push(lane);
    for device_uid in [
        track.effects[0].uid,
        track.instrument.as_ref().unwrap().uid,
        123,
    ] {
        let mut lane = daw_core::AutomationLane::new(AutomationTarget::DeviceParam {
            device_uid,
            param: 0,
        });
        lane.set_point(MusicalTime::ZERO, 0.25);
        lane.set_point(MusicalTime::from_ticks(PPQ), 0.8);
        lane.points[0].segment = daw_core::AutomationSegment::Curve {
            bend: 0.25.try_into().unwrap(),
        };
        track.automation.push(lane);
    }
    let mut slot = track.clips[0].clone();
    slot.id = slot_id;
    track.session_slots.insert(scene, slot);
    studio.history = ProjectHistory::new(&studio.project);
    (studio, source_id)
}

fn all_ids(project: &Project) -> Vec<u64> {
    project
        .tracks
        .iter()
        .flat_map(|t| std::iter::once(t.id).chain(t.all_clips().map(|c| c.id)))
        .collect()
}

fn track(studio: &Studio, id: u64) -> &Track {
    studio.project.tracks.iter().find(|t| t.id == id).unwrap()
}

/// An audio channel with two loop passes and an A/B comp segment.
fn take_studio() -> (Studio, u64) {
    let mut studio = Studio::with_sample_rate(48_000);
    studio.add_audio_track();
    let track_id = studio.selected_track.unwrap();
    let lane_a = studio.next_id;
    studio.next_id += 1;
    let take_a = studio.next_id;
    studio.next_id += 1;
    let lane_b = studio.next_id;
    studio.next_id += 1;
    let take_b = studio.next_id;
    studio.next_id += 1;
    let comp_id = studio.next_id;
    studio.next_id += 1;
    let track = studio.project.track_mut(track_id).unwrap();
    for (lane_id, take_id, source) in [(lane_a, take_a, "a.wav"), (lane_b, take_b, "b.wav")] {
        track.take_lanes.push(daw_core::TakeLane {
            id: lane_id,
            take: Clip {
                id: take_id,
                start: MusicalTime::ZERO,
                duration: MusicalTime::from_ticks(PPQ),
                kind: ClipKind::Audio(daw_core::AudioClip::new(source.into())),
                scale_override: None,
                envelopes: Vec::new(),
                session_capture: None,
                take_id: None,
                groove: None,
                color: None,
            },
            partial: false,
        });
    }
    track.clips.push(Clip {
        id: comp_id,
        start: MusicalTime::ZERO,
        duration: MusicalTime::from_ticks(PPQ),
        kind: ClipKind::Audio(daw_core::AudioClip::new("a.wav".into())),
        scale_override: None,
        envelopes: Vec::new(),
        session_capture: None,
        take_id: Some(lane_a),
        groove: None,
        color: None,
    });
    studio.history = ProjectHistory::new(&studio.project);
    (studio, track_id)
}

#[test]
fn duplicating_a_track_with_takes_rekeys_lanes_and_comp_links() {
    let (mut studio, source_id) = take_studio();
    let source = track(&studio, source_id).clone();
    let before = studio.project.tracks.len();
    studio.duplicate_channels(&[source_id]);
    assert_eq!(studio.project.tracks.len(), before + 1);
    let copy_id = studio.selected_track.unwrap();
    let copy = track(&studio, copy_id).clone();
    let source_lane_ids: HashSet<_> = source.take_lanes.iter().map(|lane| lane.id).collect();
    let source_take_ids: HashSet<_> = source.take_lanes.iter().map(|lane| lane.take.id).collect();
    assert_eq!(copy.take_lanes.len(), source.take_lanes.len());
    for lane in &copy.take_lanes {
        assert!(!source_lane_ids.contains(&lane.id));
        assert!(!source_take_ids.contains(&lane.take.id));
        assert_eq!(lane.take.take_id, None);
    }
    let comp = copy
        .clips
        .iter()
        .find(|clip| clip.take_id.is_some())
        .unwrap();
    assert!(
        copy.take_lanes
            .iter()
            .any(|lane| Some(lane.id) == comp.take_id),
        "the copied comp must point at the copied lane"
    );
    assert!(studio.project.prepare_session().is_ok());
    assert_eq!(&source, track(&studio, source_id));
}

#[test]
fn pasting_a_comp_segment_on_another_track_drops_the_take_link() {
    let (mut studio, source_id) = take_studio();
    let comp = studio
        .project
        .tracks
        .iter()
        .find(|track| track.id == source_id)
        .unwrap()
        .clips
        .iter()
        .find(|clip| clip.take_id.is_some())
        .unwrap()
        .clone();
    studio.add_audio_track();
    let target_id = studio.selected_track.unwrap();
    assert_ne!(target_id, source_id);
    studio.clip_clipboard = vec![(source_id, comp)];
    studio.selected_track = Some(target_id);
    studio.selected_clip = None;
    studio.paste_clip();
    let pasted = studio
        .project
        .tracks
        .iter()
        .find(|track| track.id == target_id)
        .unwrap()
        .clips
        .last()
        .unwrap();
    assert_eq!(pasted.take_id, None);
    assert!(studio.project.prepare_session().is_ok());
}

#[test]
fn take_lane_ids_are_reserved_when_checking_channel_id_space() {
    let (mut studio, source_id) = take_studio();
    let before = studio.project.tracks.len();
    studio.next_id = u64::MAX - 4;
    studio.duplicate_channels(&[source_id]);
    assert_eq!(studio.project.tracks.len(), before);
    assert_eq!(studio.error.as_deref(), Some("no track ids available"));
}

#[test]
fn duplicate_channel_copies_everything_with_new_ids() {
    let (mut studio, source_id) = rich_studio();
    let before = studio.project.tracks.len();
    studio.duplicate_channels(&[source_id]);
    assert_eq!(studio.project.tracks.len(), before + 1);
    let copy_id = studio.selected_track.unwrap();
    assert_ne!(copy_id, source_id);
    assert_eq!(studio.edit_focus, EditFocus::Channel);
    let source = track(&studio, source_id).clone();
    let copy = track(&studio, copy_id).clone();
    // Right below its source, inside the same group.
    let index = |id| {
        studio
            .project
            .tracks
            .iter()
            .position(|t| t.id == id)
            .unwrap()
    };
    assert_eq!(index(copy_id), index(source_id) + 1);
    assert_eq!(copy.group_id, source.group_id);
    assert_eq!(copy.name, format!("{} copy", source.name));
    assert!(!copy.armed, "a copy is never armed");
    assert_eq!(copy.kind, source.kind);
    assert_eq!(copy.volume, source.volume);
    assert_eq!(copy.pan, source.pan);
    assert_eq!(copy.muted, source.muted);
    assert_eq!(copy.solo, source.solo);
    let effect_uid = copy.effects[0].uid;
    let instrument_uid = copy.instrument.as_ref().unwrap().uid;
    assert_ne!(effect_uid, source.effects[0].uid);
    assert_ne!(instrument_uid, source.instrument.as_ref().unwrap().uid);
    let mut copied_effects = copy.effects.clone();
    copied_effects[0].uid = source.effects[0].uid;
    assert_eq!(copied_effects, source.effects);
    let mut copied_instrument = copy.instrument.clone().unwrap();
    copied_instrument.uid = source.instrument.as_ref().unwrap().uid;
    assert_eq!(Some(copied_instrument), source.instrument);
    assert_eq!(copy.live_inserts, source.live_inserts);
    let mut expected = source.automation.clone();
    expected[1].target = AutomationTarget::DeviceParam {
        device_uid: effect_uid,
        param: 0,
    };
    expected[2].target = AutomationTarget::DeviceParam {
        device_uid: instrument_uid,
        param: 0,
    };
    assert_eq!(copy.automation, expected);
    assert_eq!(copy.clips.len(), source.clips.len());
    assert_eq!(copy.session_slots.len(), source.session_slots.len());
    for (a, b) in copy.all_clips().zip(source.all_clips()) {
        assert_ne!(a.id, b.id);
        assert_eq!(a.kind, b.kind);
        assert_eq!(a.start, b.start);
        assert_eq!(a.duration, b.duration);
    }
    let ids = all_ids(&studio.project);
    assert_eq!(
        ids.iter().collect::<HashSet<_>>().len(),
        ids.len(),
        "IDs must be unique"
    );
    assert_eq!(studio.project.next_object_id(), Some(studio.next_id));
    assert!(studio.project.validate_groups().is_ok());
    // A second duplicate gets a free name.
    studio.duplicate_channels(&[source_id]);
    let names = studio
        .project
        .tracks
        .iter()
        .map(|t| t.name.as_str())
        .collect::<Vec<_>>();
    assert!(names.contains(&"Demo Sine Synth copy 2"), "{names:?}");
}

#[test]
fn editing_duplicate_leaves_original_unchanged() {
    let (mut studio, source_id) = rich_studio();
    let original = track(&studio, source_id).clone();
    studio.duplicate_channels(&[source_id]);
    let copy_id = studio.selected_track.unwrap();
    let copy = studio.project.track_mut(copy_id).unwrap();
    if let ClipKind::Midi(midi) = &mut copy.clips[0].kind {
        midi.notes[0].pitch = 30;
    }
    copy.effects[0].gains_db[3] = -9.0;
    let rack = copy
        .instrument
        .as_mut()
        .unwrap()
        .drum_rack
        .as_mut()
        .unwrap();
    rack.pads[0].gain = 0.1;
    copy.automation[0].points[0].value = 1.9;
    copy.volume = 1.2;
    assert_eq!(track(&studio, source_id), &original);
}

#[test]
fn paste_creates_new_channel_never_overwrites() {
    let (mut studio, source_id) = rich_studio();
    studio.copy_channels(&[source_id]);
    let other = studio
        .project
        .tracks
        .iter()
        .find(|t| t.kind == TrackKind::Group)
        .unwrap()
        .id;
    studio.selected_track = Some(other);
    let selected = track(&studio, other).clone();
    let before = studio.project.tracks.len();
    studio.paste_channel(Some(other));
    assert_eq!(studio.project.tracks.len(), before + 1);
    assert_eq!(studio.selected_track, Some(other));
    assert_eq!(track(&studio, other), &selected, "paste never overwrites");
    studio.paste_channel(Some(other));
    assert_eq!(studio.project.tracks.len(), before + 2);
    let copies = studio
        .project
        .tracks
        .iter()
        .filter(|t| t.name.starts_with("Demo Sine Synth copy"))
        .collect::<Vec<_>>();
    assert_eq!(copies.len(), 2);
    assert_ne!(copies[0].id, copies[1].id);
    assert_ne!(copies[0].clips[0].id, copies[1].clips[0].id);
    let ids = all_ids(&studio.project);
    assert_eq!(ids.iter().collect::<HashSet<_>>().len(), ids.len());
    // Both pasted channels keep their group and sit inside its block.
    assert!(studio.project.validate_groups().is_ok());
    assert!(copies.iter().all(|t| t.group_id == Some(other)));
    // Empty clipboard: nothing happens.
    studio.channel_clipboard = None;
    studio.paste_channel(None);
    assert_eq!(studio.project.tracks.len(), before + 2);
}

#[test]
fn group_channel_copies_as_an_empty_bus() {
    let (mut studio, source_id) = rich_studio();
    let group = track(&studio, source_id).group_id.unwrap();
    studio.duplicate_channels(&[group]);
    let copy = studio.selected_track.unwrap();
    assert_eq!(track(&studio, copy).kind, TrackKind::Group);
    assert!(
        !studio
            .project
            .tracks
            .iter()
            .any(|t| t.group_id == Some(copy))
    );
    // The new bus goes after the original group's members.
    let index = |id| {
        studio
            .project
            .tracks
            .iter()
            .position(|t| t.id == id)
            .unwrap()
    };
    assert_eq!(index(copy), index(source_id) + 1);
    assert_eq!(index(group) + 1, index(source_id));
}

#[test]
fn track_limit_stops_duplicate() {
    let (mut studio, source_id) = rich_studio();
    while studio.project.tracks.len() < MAX_TRACKS {
        let id = studio.next_id;
        studio.next_id += 1;
        studio
            .project
            .tracks
            .push(Track::new(id, "Filler", TrackKind::Audio));
    }
    studio.duplicate_channels(&[source_id]);
    assert_eq!(studio.project.tracks.len(), MAX_TRACKS);
    assert_eq!(studio.status, "track limit reached");
}

#[test]
fn ctrl_d_with_channel_focus_duplicates_channel_and_with_clip_focus_duplicates_clip() {
    let mut studio = Studio::with_sample_rate(48_000);
    let track_id = studio.project.tracks[0].id;
    let clip_id = studio.project.tracks[0].clips[0].id;
    // Clip focus: Ctrl+D duplicates the clip on the same track.
    studio.select_arrangement_clip(track_id, clip_id, false, false);
    assert_eq!(studio.edit_focus, EditFocus::Clips);
    let tracks = studio.project.tracks.len();
    studio.edit_shortcut(false, false, false, true);
    assert_eq!(studio.project.tracks.len(), tracks);
    assert_eq!(studio.project.tracks[0].clips.len(), 2);
    // Channel focus: Ctrl+D duplicates the channel.
    studio.click_track_header(track_id, false);
    assert_eq!(studio.edit_focus, EditFocus::Channel);
    studio.edit_shortcut(false, false, false, true);
    assert_eq!(studio.project.tracks.len(), tracks + 1);
    assert_eq!(studio.project.tracks[1].clips.len(), 2);
    assert_eq!(studio.project.tracks[0].clips.len(), 2);
    // Ctrl+C then Ctrl+V on the channel pastes a new channel.
    studio.edit_shortcut(true, false, false, false);
    assert!(studio.channel_clipboard.is_some());
    studio.edit_shortcut(false, true, false, false);
    assert_eq!(studio.project.tracks.len(), tracks + 2);
    // Ctrl+X on the channel does nothing.
    let project = studio.project.clone();
    studio.edit_shortcut(false, false, true, false);
    assert_eq!(studio.project, project);
}

#[test]
fn channel_duplicate_undo_and_redo() {
    let (mut studio, source_id) = rich_studio();
    studio.click_track_header(source_id, false);
    let selection = studio.editor_selection();
    studio
        .history
        .observe(&mut studio.project, selection, false);
    let before = studio.project.clone();
    studio.duplicate_channels(&[source_id]);
    let after = studio.project.clone();
    let copy_id = studio.selected_track.unwrap();
    let duplicated = studio.editor_selection();
    studio
        .history
        .observe(&mut studio.project, duplicated, false);
    studio.history_step(false);
    assert_eq!(studio.project, before, "one undo removes the copy");
    assert_eq!(studio.selected_track, Some(source_id));
    studio.history_step(true);
    assert_eq!(studio.project, after, "redo restores it with the same IDs");
    assert!(studio.project.tracks.iter().any(|t| t.id == copy_id));
    assert_eq!(studio.selected_track, Some(copy_id));
}

#[test]
fn double_click_header_selects_and_opens_channel_tab() {
    let ctx = eg_test_context();
    let mut studio = Studio::with_sample_rate(44_100);
    studio.add_audio_track();
    let target = studio.project.tracks[0].id;
    studio.selected_track = studio.project.tracks.last().map(|t| t.id);
    studio.detail = Detail::Clip;
    studio.edit_focus = EditFocus::Clips;
    let frame = |studio: &mut Studio, events: Vec<egui::Event>| {
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1100.0, 480.0))),
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| studio.studio_arrangement(ui));
            },
        );
    };
    frame(&mut studio, vec![]);
    let head = ctx
        .read_response(egui::Id::new(("arrangement_track_head", target)))
        .unwrap()
        .rect;
    // The painted MIDI tag, not a button on the header.
    let spot = head.min + Vec2::new(14.0, 25.0);
    let button = |pressed| egui::Event::PointerButton {
        pos: spot,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    frame(&mut studio, vec![egui::Event::PointerMoved(spot)]);
    for _ in 0..2 {
        frame(&mut studio, vec![button(true)]);
        frame(&mut studio, vec![button(false)]);
    }
    assert_eq!(studio.selected_track, Some(target));
    assert_eq!(studio.detail, Detail::Channel);
    assert_eq!(studio.edit_focus, EditFocus::Channel);
}

#[test]
fn channel_menu_lists_copy_duplicate_paste_before_rename() {
    let source = include_str!("studio_track_management.rs");
    let menu = source.find("channel_clipboard_menu(ui, track_id").unwrap();
    let rename = source.find("rename channel…").unwrap();
    assert!(menu < rename);
}

/// Without text on the system clipboard the window hands Ctrl+V to nobody, so
/// a copy has to leave some there, as a clip copy does.
#[test]
fn a_copied_channel_pastes_when_the_system_clipboard_was_empty() {
    for from_menu in [false, true] {
        let (mut studio, source) = rich_studio();
        let channels = studio.project.tracks.len();
        studio.click_track_header(source, false);
        let ctx = egui::Context::default();
        let mut clipboard = String::new();
        let mut frame = |studio: &mut Studio, events| {
            let input = egui::RawInput {
                events,
                ..Default::default()
            };
            let output = ctx.run(input, |ctx| studio.editor_shortcuts(ctx));
            for command in output.platform_output.commands {
                if let egui::OutputCommand::CopyText(text) = command {
                    clipboard = text;
                }
            }
            clipboard.clone()
        };
        if from_menu {
            studio.apply_track_action(TrackAction::CopyChannel(source));
            frame(&mut studio, vec![]);
        } else {
            frame(&mut studio, vec![egui::Event::Copy]);
        }
        assert!(studio.status.contains("ctrl+v pastes it"));
        let text = frame(&mut studio, vec![]);
        assert_eq!(text, "rusty channels · 1", "from the menu: {from_menu}");
        frame(&mut studio, vec![egui::Event::Paste(text)]);
        assert_eq!(studio.project.tracks.len(), channels + 1);
    }
}
