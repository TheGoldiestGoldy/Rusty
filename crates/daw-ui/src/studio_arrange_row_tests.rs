// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;

const TIME_STEP: f64 = 0.5;

struct Rows {
    ctx: egui::Context,
    studio: Studio,
    time: f64,
    size: Vec2,
}

fn clip(id: u64, start: i64, beats: i64, kind: ClipKind) -> Clip {
    Clip {
        id,
        start: MusicalTime::from_ticks(start * PPQ),
        duration: MusicalTime::from_ticks(beats * PPQ),
        kind,
        scale_override: None,
        groove: None,
        color: None,
        envelopes: Vec::new(),
        session_capture: None,
        take_id: None,
    }
}

impl Rows {
    /// A MIDI track with one clip above an audio track with two overlapping ones.
    fn new() -> Self {
        let mut studio = Studio::with_project(48_000, Studio::empty_project());
        studio.view = View::Arrangement;
        studio.zoom = 40.0;
        studio.snap = false;
        let mut keys = Track::new(1, "Keys", TrackKind::Midi);
        keys.clips
            .push(clip(2, 0, 4, ClipKind::Midi(MidiClip::default())));
        let audio = |name: &str| ClipKind::Audio(AudioClip::new(name.into()));
        let mut vocal = Track::new(3, "Vocal", TrackKind::Audio);
        vocal.clips.push(clip(4, 0, 8, audio("first.wav")));
        vocal.clips.push(clip(5, 4, 8, audio("second.wav")));
        studio.project.tracks = vec![keys, vocal];
        studio.next_id = 100;
        studio.history = ProjectHistory::new(&studio.project);
        let mut rows = Self {
            ctx: eg_test_context(),
            studio,
            time: 0.0,
            size: Vec2::new(1100.0, 700.0),
        };
        rows.frame(vec![]);
        rows.frame(vec![]);
        rows.studio.dirty = false;
        rows
    }

    fn frame(&mut self, events: Vec<egui::Event>) -> egui::FullOutput {
        self.time += TIME_STEP;
        self.frame_now(events)
    }

    fn frame_now(&mut self, events: Vec<egui::Event>) -> egui::FullOutput {
        self.time += 0.01;
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, self.size)),
            time: Some(self.time),
            events,
            ..Default::default()
        };
        let studio = &mut self.studio;
        self.ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| studio.studio_arrangement(ui));
        })
    }

    fn head(&self, track: u64) -> Rect {
        self.ctx
            .read_response(egui::Id::new(("arrangement_track_head", track)))
            .unwrap()
            .rect
    }

    /// The middle of a control on a track header, from the header's corner.
    fn on_head(&self, track: u64, x: f32, y: f32) -> Pos2 {
        self.head(track).min + Vec2::new(x, y)
    }

    fn track(&self, id: u64) -> &Track {
        self.studio
            .project
            .tracks
            .iter()
            .find(|track| track.id == id)
            .unwrap()
    }
}

fn button(pos: Pos2, pressed: bool) -> egui::Event {
    egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    }
}

#[test]
fn the_header_body_name_and_lane_offer_actions_for_the_clicked_track() {
    for point in [(14.0, 25.0), (50.0, 18.0), (930.0, 45.0)] {
        let mut rows = Rows::new();
        rows.studio.open_channel(1);
        let pos = rows.on_head(3, point.0, point.1);
        rows.frame(vec![egui::Event::PointerMoved(pos)]);
        for pressed in [true, false] {
            rows.frame_now(vec![egui::Event::PointerButton {
                pos,
                pressed,
                button: egui::PointerButton::Secondary,
                modifiers: egui::Modifiers::NONE,
            }]);
        }
        let menu = rows.frame(vec![]);
        let rename = menu
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == "rename channel…" => {
                    Some(t.visual_bounding_rect().center())
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("no track menu at {point:?}"));
        // D013: the menu's keys act on the highlighted channel, so the channel
        // a menu opens on is highlighted. The dashboard stays.
        assert_eq!(rows.studio.selected_channels(), [3]);
        assert_eq!(rows.studio.edit_focus, EditFocus::Channel);
        assert_eq!(rows.studio.displayed_channel(), Some(1));
        rows.frame(vec![egui::Event::PointerMoved(rename)]);
        for pressed in [true, false] {
            rows.frame_now(vec![button(rename, pressed)]);
        }
        assert_eq!(rows.studio.track_rename, Some((3, "Vocal".to_owned())));
        assert_eq!(rows.studio.selected_channels(), [3]);
        assert_eq!(rows.studio.displayed_channel(), Some(1));
    }
}

fn right_click(rows: &mut Rows, pos: Pos2) {
    rows.frame(vec![egui::Event::PointerMoved(pos)]);
    for pressed in [true, false] {
        rows.frame_now(vec![secondary(pos, pressed)]);
    }
}

/// A right-click highlights what it opens on, so the key beside a row means
/// that thing. Neither the dashboard nor the playhead moves.
#[test]
fn a_right_click_highlights_the_clip_and_leaves_the_dashboard() {
    let mut rows = Rows::new();
    rows.studio.open_channel(1);
    rows.studio.select_arrangement_clip(1, 2, false, false);
    rows.studio.open_channel(1);
    let playhead = rows.studio.playhead_frame;
    let on_clip = rows.on_head(3, 300.0, 45.0);
    right_click(&mut rows, on_clip);
    assert_eq!(rows.studio.selected_clip, Some(4));
    assert_eq!(rows.studio.edit_focus, EditFocus::Clips);
    assert_eq!(rows.studio.displayed_channel(), Some(1));
    assert_eq!(rows.studio.detail, Detail::Channel);
    assert_eq!(rows.studio.playhead_frame, playhead);
}

#[test]
fn a_right_click_inside_a_selection_of_several_keeps_all_of_it() {
    let mut rows = Rows::new();
    rows.studio.select_arrangement_clip(1, 2, false, false);
    rows.studio.select_arrangement_clip(3, 4, true, false);
    let on_clip = rows.on_head(3, 300.0, 45.0);
    right_click(&mut rows, on_clip);
    let clips: Vec<_> = rows
        .studio
        .selected_arrangement_clips()
        .map(|(_, clip)| clip.id)
        .collect();
    assert_eq!(clips, [2, 4]);

    let mut rows = Rows::new();
    rows.studio.click_track_header(1, false);
    rows.studio.click_track_header(3, true);
    let head = rows.on_head(1, 14.0, 25.0);
    right_click(&mut rows, head);
    assert_eq!(rows.studio.selected_channels(), [1, 3]);
    // Outside the selection it is replaced.
    let mut rows = Rows::new();
    rows.studio.click_track_header(1, false);
    let head = rows.on_head(3, 14.0, 25.0);
    right_click(&mut rows, head);
    assert_eq!(rows.studio.selected_channels(), [3]);
}

/// The mixer strip's name is a channel too.
#[test]
fn a_right_click_on_a_mixer_name_highlights_its_channel() {
    let mut rows = Rows::new();
    rows.studio.click_track_header(1, false);
    rows.studio.detail = Detail::Mixer;
    let name = rows.studio.project.tracks[1].name.clone();
    let id = rows.studio.project.tracks[1].id;
    let ctx = eg_test_context();
    let draw = |studio: &mut Studio, events: Vec<egui::Event>| {
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1400.0, 600.0))),
            events,
            ..Default::default()
        };
        ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| studio.mixer_editor(ui));
        })
    };
    draw(&mut rows.studio, vec![]);
    let output = draw(&mut rows.studio, vec![]);
    let pos = output
        .shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            egui::epaint::Shape::Text(text) if text.galley.text() == name => {
                Some(text.visual_bounding_rect().center())
            }
            _ => None,
        })
        .expect("the strip's name");
    draw(&mut rows.studio, vec![egui::Event::PointerMoved(pos)]);
    for pressed in [true, false] {
        draw(&mut rows.studio, vec![secondary(pos, pressed)]);
    }
    assert_eq!(rows.studio.selected_channels(), [id]);
    assert_eq!(rows.studio.edit_focus, EditFocus::Channel);
    assert_eq!(rows.studio.detail, Detail::Mixer);
}

/// The same in Session, where the dashboard shows the selected channel.
#[test]
fn a_right_click_in_session_highlights_and_leaves_the_dashboard() {
    let mut rows = Rows::new();
    let mut slot = clip(50, 0, 4, ClipKind::Midi(MidiClip::default()));
    slot.session_capture = None;
    rows.studio.project.session = Some(daw_core::session::Session {
        scenes: vec![30],
        ..Default::default()
    });
    rows.studio.project.tracks[0].session_slots.insert(30, slot);
    rows.studio.change_view(View::Session);
    let draw = |rows: &mut Rows, events: Vec<egui::Event>| {
        rows.time += TIME_STEP;
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, rows.size)),
            time: Some(rows.time),
            events,
            ..Default::default()
        };
        let studio = &mut rows.studio;
        rows.ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| studio.studio_session(ui));
        })
    };
    draw(&mut rows, vec![]);
    draw(&mut rows, vec![]);
    let place = |rows: &Rows, id: egui::Id| {
        let rect = rows.ctx.read_response(id).unwrap().rect;
        rect.left_top() + Vec2::new(8.0, 8.0)
    };
    for (id, clip) in [
        (egui::Id::new(("session_track_header", 1_u64)), None),
        (egui::Id::new(("session_select", 50_u64)), Some(50)),
    ] {
        rows.studio.selected_clip = None;
        rows.studio.click_track_header(3, false);
        rows.studio.detail = Detail::Channel;
        assert_eq!(rows.studio.displayed_channel(), Some(3));
        let pos = place(&rows, id);
        for event in [
            vec![egui::Event::PointerMoved(pos)],
            vec![secondary(pos, true)],
            vec![secondary(pos, false)],
        ] {
            draw(&mut rows, event);
        }
        assert_eq!(rows.studio.selected_track, Some(1));
        if clip.is_some() {
            assert_eq!(rows.studio.selected_clip, clip);
            assert_eq!(rows.studio.edit_focus, EditFocus::Clips);
        } else {
            assert_eq!(rows.studio.selected_channels(), [1]);
            assert_eq!(rows.studio.edit_focus, EditFocus::Channel);
        }
        assert_eq!(rows.studio.detail, Detail::Channel);
        assert_eq!(rows.studio.displayed_channel(), Some(3), "{clip:?}");
        // Close the menu.
        egui::Popup::close_all(&rows.ctx);
        draw(&mut rows, vec![]);
    }
}

fn secondary(pos: Pos2, pressed: bool) -> egui::Event {
    egui::Event::PointerButton {
        pos,
        pressed,
        button: egui::PointerButton::Secondary,
        modifiers: egui::Modifiers::NONE,
    }
}

#[test]
fn only_a_double_click_on_the_same_header_changes_the_open_channel() {
    for point in [(14.0, 25.0), (50.0, 18.0)] {
        let mut rows = Rows::new();
        rows.studio.open_channel(1);
        let target = rows.on_head(3, point.0, point.1);
        for at in [
            rows.on_head(3, 930.0, 45.0),
            rows.on_head(3, 60.0, 55.0),
            target,
        ] {
            rows.frame(vec![egui::Event::PointerMoved(at)]);
            assert_eq!(rows.studio.selected_track, Some(1));
            assert_eq!(rows.studio.displayed_channel(), Some(1));
        }
        for pressed in [true, false] {
            rows.frame_now(vec![button(target, pressed)]);
        }
        assert_eq!(rows.studio.selected_track, Some(3));
        assert_eq!(rows.studio.selected_channels(), [3]);
        assert_eq!(rows.studio.displayed_channel(), Some(1));
        for pressed in [true, false] {
            rows.frame_now(vec![button(target, pressed)]);
        }
        assert_eq!(rows.studio.displayed_channel(), Some(3));
        assert_eq!(rows.studio.detail, Detail::Channel);
    }
}

#[test]
fn quick_clicks_on_different_rows_do_not_open_a_channel() {
    let mut rows = Rows::new();
    rows.studio.detail = Detail::Clip;
    for id in [1, 3] {
        let pos = rows.on_head(id, 14.0, 25.0);
        rows.frame_now(vec![egui::Event::PointerMoved(pos)]);
        for pressed in [true, false] {
            rows.frame_now(vec![button(pos, pressed)]);
        }
        assert_eq!(rows.studio.selected_track, Some(id));
        assert_eq!(rows.studio.detail, Detail::Clip);
    }
}

#[test]
fn a_clip_or_lane_click_edits_the_row_without_replacing_the_open_channel() {
    let mut rows = Rows::new();
    rows.studio.open_channel(1);
    for (x, clip) in [(300.0, Some(4)), (930.0, None)] {
        let pos = rows.on_head(3, x, 45.0);
        rows.frame(vec![egui::Event::PointerMoved(pos)]);
        for pressed in [true, false] {
            rows.frame_now(vec![button(pos, pressed)]);
        }
        assert_eq!(rows.studio.selected_track, Some(3));
        assert_eq!(rows.studio.selected_clip, clip);
        assert_eq!(rows.studio.displayed_channel(), Some(1));
        assert_eq!(rows.studio.edit_focus, EditFocus::Clips);
    }
    rows.studio.select_detail_tab(Detail::Channel, true);
    assert_eq!(rows.studio.displayed_channel(), Some(3));
}

#[test]
fn picking_a_visible_device_after_a_lane_click_edits_its_owner_only() {
    let mut rows = Rows::new();
    for track in &mut rows.studio.project.tracks {
        track
            .effects
            .push(BuiltinEffect::new(BuiltinEffectKind::Eq3));
    }
    rows.studio.project.ensure_insert_uids();
    rows.studio.open_channel(1);
    let at = rows.on_head(3, 930.0, 45.0);
    rows.frame(vec![egui::Event::PointerMoved(at)]);
    for pressed in [true, false] {
        rows.frame_now(vec![button(at, pressed)]);
    }
    let effect = TrackEffectRef::Builtin(rows.track(1).effects[0].uid);
    rows.studio
        .select_device(&rows.ctx, 1, StripDevice::Insert(effect), &[effect], false);
    rows.studio.delete_edit_selection(&rows.ctx);
    assert!(rows.track(1).effects.is_empty());
    assert_eq!(rows.track(3).effects.len(), 1);
    assert_eq!(rows.studio.selected_track, Some(1));
}

/// The text drawn on the left at `at`.
fn text_at(output: &egui::FullOutput, at: Pos2) -> String {
    output
        .shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            egui::epaint::Shape::Text(text)
                if text.visual_bounding_rect().expand(2.0).contains(at) =>
            {
                Some(text.galley.text().to_owned())
            }
            _ => None,
        })
        .unwrap_or_else(|| panic!("no text at {at:?}"))
}

fn filled(output: &egui::FullOutput, rect: Rect) -> Vec<Color32> {
    output
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            egui::epaint::Shape::Rect(drawn) if drawn.rect == rect => Some(drawn.fill),
            _ => None,
        })
        .collect()
}

const VOLUME_KNOB: Vec2 = Vec2::new(25.0, 53.0);
const VOLUME_TEXT: Vec2 = Vec2::new(50.0, 61.0);
const PAN_KNOB: Vec2 = Vec2::new(117.0, 53.0);
const PAN_TEXT: Vec2 = Vec2::new(142.0, 61.0);
const MUTE: Vec2 = Vec2::new(174.0, 18.0);

fn volume_text(track: &Track) -> String {
    format!("{:.0}%", track.volume * 100.0)
}

fn pan_text(track: &Track) -> String {
    if track.pan.abs() < 0.02 {
        "C".into()
    } else if track.pan < 0.0 {
        format!("L{:.0}", track.pan.abs() * 100.0)
    } else {
        format!("R{:.0}", track.pan * 100.0)
    }
}

/// Every frame of a drag shows the value that same frame stores.
#[test]
fn a_header_knob_shows_the_value_it_stores_in_the_same_frame() {
    type Read = fn(&Track) -> String;
    let knobs: [(Vec2, Vec2, Read); 2] = [
        (VOLUME_KNOB, VOLUME_TEXT, volume_text),
        (PAN_KNOB, PAN_TEXT, pan_text),
    ];
    for track in [1, 3] {
        for (knob, text, read) in knobs {
            let mut rows = Rows::new();
            let at = rows.on_head(track, knob.x, knob.y);
            let text = rows.on_head(track, text.x, text.y);
            rows.frame(vec![egui::Event::PointerMoved(at)]);
            rows.frame(vec![button(at, true)]);
            let mut last = read(rows.track(track));
            for step in 1..=4 {
                // Leaves the knob after a while: the drag must stay its own.
                let to = at + Vec2::new(0.0, 12.0 * step as f32);
                let output = rows.frame(vec![egui::Event::PointerMoved(to)]);
                let now = read(rows.track(track));
                assert_ne!(now, last, "track {track}, step {step}");
                assert_eq!(text_at(&output, text), now, "track {track}, step {step}");
                assert!(rows.studio.dirty);
                last = now;
            }
            let to = at + Vec2::new(0.0, 48.0);
            rows.frame(vec![button(to, false)]);
            assert_eq!(read(rows.track(track)), last);
            assert!(!rows.studio.arrange_drag.is_dragging());
        }
    }
}

#[test]
fn a_double_click_resets_a_header_knob_and_shows_it_at_once() {
    let mut rows = Rows::new();
    rows.studio.project.tracks[0].volume = 0.4;
    rows.studio.project.tracks[0].pan = -0.6;
    for (knob, text, shown) in [
        (VOLUME_KNOB, VOLUME_TEXT, "100%"),
        (PAN_KNOB, PAN_TEXT, "C"),
    ] {
        let at = rows.on_head(1, knob.x, knob.y);
        let text = rows.on_head(1, text.x, text.y);
        // Apart from the last knob's clicks, or egui counts a triple click.
        rows.frame(vec![]);
        rows.frame(vec![egui::Event::PointerMoved(at)]);
        rows.frame_now(vec![button(at, true)]);
        rows.frame_now(vec![button(at, false)]);
        rows.frame_now(vec![button(at, true)]);
        let output = rows.frame_now(vec![button(at, false)]);
        assert_eq!(text_at(&output, text), shown);
    }
    assert_eq!((rows.track(1).volume, rows.track(1).pan), (1.0, 0.0));
    assert!(rows.studio.dirty);
}

#[test]
fn mute_greys_the_tracks_clips_in_the_frame_that_mutes_it() {
    let mut rows = Rows::new();
    let body = rows
        .ctx
        .read_response(egui::Id::new(("slate-clip", 2_u64)))
        .unwrap()
        .rect;
    let grey = eg_shade(EG_SMOKE, 0.13);
    let at = rows.on_head(1, MUTE.x, MUTE.y);
    for muted in [true, false] {
        rows.studio.dirty = false;
        rows.frame(vec![egui::Event::PointerMoved(at)]);
        let output = rows.frame(vec![button(at, true)]);
        assert_eq!(filled(&output, body).contains(&grey), !muted);
        let output = rows.frame(vec![button(at, false)]);
        assert_eq!(rows.track(1).muted, muted);
        assert_eq!(filled(&output, body).contains(&grey), muted);
        assert!(rows.studio.dirty);
        assert!(!rows.track(3).muted);
    }
}

#[test]
fn a_routed_drum_mix_refuses_mute_while_a_performance_records() {
    let mut rows = Rows::new();
    let (control, _) = daw_engine::create_engine(rows.studio.compiled_graph().unwrap());
    rows.studio.session_performance = Some(SessionPerformanceCapture {
        ticket: 1,
        telemetry: Arc::clone(control.telemetry()),
        graph_swaps: 0,
        awaiting_fresh_graph: false,
        interrupted_end: None,
        tracks: Vec::new(),
        mix: None,
        ending: false,
        return_to_arrangement: false,
        failure: None,
    });
    rows.studio.live_pad_routes = vec![LivePadRoute {
        from: 0,
        pad: 0,
        source: 1,
        destination: 3,
        audible: true,
    }];
    let body = rows
        .ctx
        .read_response(egui::Id::new(("slate-clip", 2_u64)))
        .unwrap()
        .rect;
    let at = rows.on_head(1, MUTE.x, MUTE.y);
    rows.frame(vec![egui::Event::PointerMoved(at)]);
    rows.frame(vec![button(at, true)]);
    let output = rows.frame(vec![button(at, false)]);
    assert!(!rows.track(1).muted);
    assert!(!filled(&output, body).contains(&eg_shade(EG_SMOKE, 0.13)));
    assert_eq!(
        rows.studio.status,
        "end arrangement recording before changing mute on a routed drum mix"
    );
}

#[test]
fn a_crossfade_drag_stores_its_length_in_every_frame() {
    let mut rows = Rows::new();
    let handle = rows
        .ctx
        .read_response(egui::Id::new(("arrangement_crossfade", 5_u64)))
        .unwrap()
        .rect
        .center();
    let fade = |rows: &Rows| match &rows.track(3).clips[1].kind {
        ClipKind::Audio(audio) => audio.crossfade_in_ms,
        ClipKind::Midi(_) => unreachable!(),
    };
    assert_eq!(fade(&rows), None);
    rows.frame(vec![egui::Event::PointerMoved(handle)]);
    rows.frame(vec![button(handle, true)]);
    // The overlap is four beats of 40 points, at half a second a beat.
    for (dx, ms) in [(40.0, 1_500), (80.0, 1_000), (120.0, 500)] {
        rows.studio.dirty = false;
        rows.frame(vec![egui::Event::PointerMoved(handle + Vec2::new(dx, 0.0))]);
        assert_eq!(fade(&rows), Some(ms));
        assert!(rows.studio.dirty && rows.studio.arrange_drag.is_dragging());
    }
    rows.frame(vec![button(handle + Vec2::new(120.0, 0.0), false)]);
    assert_eq!(fade(&rows), Some(500));
    assert!(!rows.studio.arrange_drag.is_dragging());
}

/// Whether the menu row `name` in this frame shows a key.
fn row_has_key(output: &egui::FullOutput, name: &str) -> bool {
    let texts = output.shapes.iter().filter_map(|shape| match &shape.shape {
        egui::Shape::Text(text) => Some((
            text.galley.text().to_owned(),
            text.visual_bounding_rect().center().y,
        )),
        _ => None,
    });
    let texts: Vec<_> = texts.collect();
    let row = texts.iter().find(|(text, _)| text == name);
    let row = row.unwrap_or_else(|| panic!("no {name}: {texts:?}")).1;
    texts
        .iter()
        .any(|(text, y)| text == "CTRL" && (y - row).abs() < 8.0)
}

/// Ctrl+I creates a clip at the playhead, not where the menu opened.
#[test]
fn a_clip_made_here_shows_no_key_that_makes_one_elsewhere() {
    let mut rows = Rows::new();
    let lane = rows.on_head(1, 930.0, 45.0);
    right_click(&mut rows, lane);
    let menu = rows.frame(vec![]);
    assert!(!row_has_key(&menu, "create midi clip here"));
    assert!(row_has_key(&menu, "copy channel"));
}

/// Ctrl+C copies only selected points, so the row shows it only then. The
/// right-click makes the points what the keys act on.
#[test]
fn an_automation_menu_shows_keys_only_for_selected_points() {
    for selected in [false, true] {
        let mut rows = Rows::new();
        let mut lane = AutomationLane::new(daw_core::AutomationTarget::Volume);
        lane.set_point(MusicalTime::from_ticks(PPQ), 0.5);
        rows.studio.project.tracks[0].automation.push(lane);
        if selected {
            rows.studio.automation_selected.push((1, 0, 0));
        }
        rows.studio.selected_track = Some(1);
        rows.studio.edit_focus = EditFocus::Channel;
        rows.frame(vec![]);
        let output = rows.frame(vec![]);
        let dots = output.shapes.iter().find_map(|shape| match &shape.shape {
            egui::Shape::Text(text) if text.galley.text() == "…" => {
                Some(text.visual_bounding_rect().center())
            }
            _ => None,
        });
        right_click(&mut rows, dots.expect("the lane's menu"));
        let menu = rows.frame(vec![]);
        for name in ["copy points", "paste at playhead"] {
            assert_eq!(row_has_key(&menu, name), selected, "{name}");
        }
        assert_eq!(rows.studio.edit_focus == EditFocus::Automation, selected);
        assert_eq!(rows.studio.automation_selected.len(), usize::from(selected));
    }
}

fn shown_texts(output: &egui::FullOutput) -> Vec<String> {
    let texts = output.shapes.iter().filter_map(|shape| match &shape.shape {
        egui::Shape::Text(text) => Some(text.galley.text().to_owned()),
        _ => None,
    });
    texts.collect()
}

/// The head says how many things the rows act on, and a row that can mean only
/// one of them says which.
#[test]
fn a_menu_on_several_things_says_so() {
    let mut rows = Rows::new();
    rows.studio.select_arrangement_clip(1, 2, false, false);
    rows.studio.select_arrangement_clip(3, 4, true, false);
    let on_clip = rows.on_head(3, 300.0, 45.0);
    right_click(&mut rows, on_clip);
    let menu = shown_texts(&rows.frame(vec![]));
    assert!(menu.contains(&"2 clips".to_owned()), "{menu:?}");
    assert!(menu.contains(&"channel ‘Vocal’".to_owned()), "{menu:?}");

    let mut rows = Rows::new();
    rows.studio.click_track_header(1, false);
    rows.studio.click_track_header(3, true);
    let head = rows.on_head(1, 14.0, 25.0);
    right_click(&mut rows, head);
    let menu = shown_texts(&rows.frame(vec![]));
    for text in [
        "2 channels",
        "copy channels",
        "duplicate channels",
        "delete channels",
        "group these channels into new bus",
        "rename ‘Keys’…",
        "render ‘Keys’",
    ] {
        assert!(menu.contains(&text.to_owned()), "{text}: {menu:?}");
    }

    let mut rows = Rows::new();
    let head = rows.on_head(1, 14.0, 25.0);
    right_click(&mut rows, head);
    let menu = shown_texts(&rows.frame(vec![]));
    assert!(menu.contains(&"channel".to_owned()) && menu.contains(&"rename channel…".to_owned()));
}

impl Rows {
    /// Press and let go at `pos`, `seconds` after the last frame.
    fn quick_click(&mut self, pos: Pos2, seconds: f64) {
        self.time += seconds - 0.01;
        self.frame_now(vec![egui::Event::PointerMoved(pos), button(pos, true)]);
        self.time += 0.02;
        self.frame_now(vec![button(pos, false)]);
    }

    /// A double-click that begins 0.1 s after a click at `before`.
    fn click_then_double_click(&mut self, before: Pos2, pos: Pos2) {
        self.frame(vec![]);
        for (pos, seconds) in [(before, 1.0), (pos, 0.1), (pos, 0.1)] {
            self.quick_click(pos, seconds);
        }
        self.frame(vec![]);
    }

    /// Both clicks of a double-click arrive after one slow frame.
    fn double_click_in_one_frame(&mut self, pos: Pos2) {
        let mut events = vec![egui::Event::PointerMoved(pos)];
        for pressed in [true, false, true, false] {
            events.push(button(pos, pressed));
        }
        self.frame(events);
        self.frame(vec![]);
    }
}

#[test]
fn a_double_click_counts_whatever_was_clicked_just_before() {
    for one_frame in [false, true] {
        let double_click = |rows: &mut Rows, before: Pos2, pos: Pos2| {
            if one_frame {
                rows.double_click_in_one_frame(pos);
            } else {
                rows.click_then_double_click(before, pos);
            }
        };
        // A header opens its channel.
        let mut rows = Rows::new();
        rows.studio.open_channel(1);
        let other = rows.on_head(1, 14.0, 25.0);
        let header = rows.on_head(3, 14.0, 25.0);
        double_click(&mut rows, other, header);
        assert_eq!(rows.studio.displayed_channel(), Some(3), "{one_frame}");
        // An empty MIDI lane gets a clip, one undo step and no seek.
        let other = rows.on_head(3, 14.0, 25.0);
        let lane = rows.on_head(1, 700.0, 45.0);
        double_click(&mut rows, other, lane);
        assert_eq!(rows.track(1).clips.len(), 2, "{one_frame}");
        assert_eq!(rows.studio.playhead_frame, 0);
        assert!(rows.studio.pending_empty_lane_seek.is_none());
    }
}

/// A click on an audio lane moves the playhead, also right after another one.
#[test]
fn an_audio_lane_click_seeks_right_after_a_click_elsewhere() {
    let mut rows = Rows::new();
    let header = rows.on_head(1, 14.0, 25.0);
    let lane = rows.on_head(3, 930.0, 45.0);
    rows.quick_click(header, 1.0);
    rows.quick_click(lane, 0.1);
    assert!(rows.studio.playhead_frame > 0);
}

/// The same on a channel's name in the mixer and in Session.
#[test]
fn a_double_click_opens_the_channel_in_the_mixer_and_in_session() {
    for session in [false, true] {
        let mut rows = Rows::new();
        rows.studio.open_channel(1);
        if session {
            rows.studio.change_view(View::Session);
        }
        rows.studio.detail = Detail::Mixer;
        let draw = |rows: &mut Rows, seconds: f64, events: Vec<egui::Event>| {
            rows.time += seconds;
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1400.0, 600.0))),
                time: Some(rows.time),
                events,
                ..Default::default()
            };
            let studio = &mut rows.studio;
            rows.ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    if session {
                        studio.studio_session(ui);
                    } else {
                        studio.mixer_editor(ui);
                    }
                });
            })
        };
        draw(&mut rows, 1.0, vec![]);
        let output = draw(&mut rows, 1.0, vec![]);
        let [other, name] = ["Keys", "Vocal"].map(|name| {
            let text = output.shapes.iter().find_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.text() == name => {
                    Some(text.visual_bounding_rect().center())
                }
                _ => None,
            });
            text.expect("the name of the channel")
        });
        for pos in [other, name, name] {
            assert_eq!(rows.studio.detail, Detail::Mixer, "one click only selects");
            draw(
                &mut rows,
                0.07,
                vec![egui::Event::PointerMoved(pos), button(pos, true)],
            );
            draw(&mut rows, 0.03, vec![button(pos, false)]);
        }
        assert_eq!(rows.studio.displayed_channel(), Some(3), "{session}");
        assert_eq!(rows.studio.detail, Detail::Channel, "{session}");
    }
}

impl Rows {
    /// A frame as the app starts it, with something that moves.
    fn live_frame(&mut self, seconds: f64, events: Vec<egui::Event>) {
        self.time += seconds;
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, self.size)),
            time: Some(self.time),
            focused: true,
            events,
            ..Default::default()
        };
        let studio = &mut self.studio;
        let _ = self.ctx.run(input, |ctx| {
            repaint::begin_frame(ctx, true, false, false);
            egui::CentralPanel::default().show(ctx, |ui| studio.studio_arrangement(ui));
        });
    }
}

/// The program stands still between the two clicks on an empty lane.
#[test]
fn a_frame_that_takes_long_between_two_clicks_does_not_cost_the_clip() {
    let mut rows = Rows::new();
    let lane = rows.on_head(1, 700.0, 45.0);
    rows.live_frame(0.03, vec![egui::Event::PointerMoved(lane)]);
    rows.live_frame(0.02, vec![button(lane, true)]);
    rows.live_frame(0.03, vec![button(lane, false)]);
    rows.live_frame(0.45, vec![button(lane, true)]);
    rows.live_frame(0.03, vec![button(lane, false)]);
    rows.live_frame(0.02, vec![]);
    assert_eq!(rows.track(1).clips.len(), 2);
    assert_eq!(rows.studio.playhead_frame, 0, "and the playhead stays");
}

/// Every frame comes late. Two clicks two seconds apart make no clip, and the
/// first one moves the playhead without waiting for the second.
#[test]
fn slow_clicks_make_no_clip_however_slow_the_frames_are() {
    for frame in [0.11, 0.15, 0.3, 0.5] {
        let mut rows = Rows::new();
        let lane = rows.on_head(1, 700.0, 45.0);
        for _ in 0..4 {
            rows.live_frame(frame, vec![egui::Event::PointerMoved(lane)]);
        }
        rows.live_frame(frame, vec![button(lane, true)]);
        rows.live_frame(frame, vec![button(lane, false)]);
        let clicked = rows.time;
        while rows.studio.playhead_frame == 0 {
            rows.live_frame(frame, vec![]);
            let waited = rows.time - clicked;
            assert!(waited < 0.6 + frame, "{frame} s a frame: waits {waited} s");
        }
        while rows.time < clicked + 2.0 {
            rows.live_frame(frame, vec![]);
        }
        rows.live_frame(frame, vec![button(lane, true)]);
        rows.live_frame(frame, vec![button(lane, false)]);
        rows.live_frame(frame, vec![]);
        assert_eq!(rows.track(1).clips.len(), 1, "{frame} s a frame");
    }
}

impl Rows {
    /// A double-click whose hand leaves for `away` with the button of the
    /// second click still down. `at_once` puts all of it in one frame.
    fn leaving(&mut self, pos: Pos2, away: Vec2, at_once: bool) {
        self.live_frame(0.5, vec![egui::Event::PointerMoved(pos)]);
        self.live_frame(0.02, vec![button(pos, true)]);
        self.live_frame(0.03, vec![button(pos, false)]);
        self.live_frame(0.06, vec![]);
        let way = [0.25, 0.5, 1.0].map(|part| egui::Event::PointerMoved(pos + away * part));
        if at_once {
            let mut events = vec![button(pos, true)];
            events.extend(way);
            events.push(button(pos + away, false));
            self.live_frame(0.016, events);
        } else {
            self.live_frame(0.016, vec![button(pos, true)]);
            for step in way {
                self.live_frame(0.016, vec![step]);
            }
            self.live_frame(0.018, vec![button(pos + away, false)]);
        }
        for _ in 0..3 {
            self.live_frame(0.1, vec![]);
        }
    }
}

#[test]
fn a_fast_hand_on_an_empty_midi_lane_makes_its_clip() {
    for away in [
        Vec2::new(8.0, 0.0),
        Vec2::new(20.0, 8.0),
        Vec2::new(86.0, 48.0),
    ] {
        for at_once in [false, true] {
            let mut rows = Rows::new();
            let lane = rows.on_head(1, 700.0, 45.0);
            rows.leaving(lane, away, at_once);
            assert_eq!(rows.track(1).clips.len(), 2, "{away:?}, {at_once}");
            assert_eq!(rows.studio.playhead_frame, 0, "{away:?}, {at_once}");
        }
    }
}

/// A clip that he draws, begun on the spot that he has just clicked: it starts
/// when the button has been down too long for a click.
#[test]
fn a_slow_drag_right_after_a_click_on_a_lane_still_draws_a_clip() {
    let mut rows = Rows::new();
    let lane = rows.on_head(1, 500.0, 45.0);
    rows.live_frame(0.5, vec![egui::Event::PointerMoved(lane)]);
    rows.live_frame(0.02, vec![button(lane, true)]);
    rows.live_frame(0.03, vec![button(lane, false)]);
    rows.live_frame(0.06, vec![button(lane, true)]);
    for step in 1..=20 {
        let at = lane + Vec2::new(16.0 * step as f32, 0.0);
        rows.live_frame(0.025, vec![egui::Event::PointerMoved(at)]);
    }
    rows.live_frame(0.02, vec![button(lane + Vec2::new(320.0, 0.0), false)]);
    rows.live_frame(0.02, vec![]);
    let clips = &rows.track(1).clips;
    assert_eq!(clips.len(), 2);
    // 320 points at 40 points a beat.
    assert_eq!(clips[1].duration.ticks(), 8 * PPQ);
}

#[test]
fn a_fast_hand_on_a_channel_name_opens_the_channel() {
    for at_once in [false, true] {
        let mut rows = Rows::new();
        rows.studio.detail = Detail::Clip;
        let name = rows.on_head(3, 60.0, 19.0);
        rows.leaving(name, Vec2::new(30.0, -90.0), at_once);
        assert_eq!(rows.studio.displayed_channel(), Some(3), "{at_once}");
        assert_eq!(rows.studio.detail, Detail::Channel, "{at_once}");
        let order: Vec<_> = rows.studio.project.tracks.iter().map(|t| t.id).collect();
        assert_eq!(order, [1, 3], "{at_once}: the channel was not dragged");
    }
}
