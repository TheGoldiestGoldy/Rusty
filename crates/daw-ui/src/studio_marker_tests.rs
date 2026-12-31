// SPDX-License-Identifier: GPL-3.0-or-later
// UX19-03 song-marker layout, navigation and editing tests.

use super::*;
use std::cell::Cell;

fn marker(id: u64, tick: i64, name: &str) -> daw_core::Marker {
    daw_core::Marker {
        id,
        at: MusicalTime::from_ticks(tick),
        name: name.into(),
        color: daw_core::TimelineColor::Ember,
    }
}

fn nine_markers() -> Vec<daw_core::Marker> {
    [
        (700, 0, "Spark", daw_core::TimelineColor::Amber),
        (701, 15360, "Climb", daw_core::TimelineColor::Sky),
        (702, 30720, "Ignition", daw_core::TimelineColor::Ember),
        (703, 61440, "Switch", daw_core::TimelineColor::Amber),
        (704, 76800, "Air", daw_core::TimelineColor::Mint),
        (705, 92160, "Break", daw_core::TimelineColor::Sky),
        (706, 107520, "Rise", daw_core::TimelineColor::Amber),
        (707, 122880, "Afterburn", daw_core::TimelineColor::Ember),
        (708, 153600, "Home", daw_core::TimelineColor::Sky),
    ]
    .into_iter()
    .map(|(id, tick, name, color)| daw_core::Marker {
        id,
        at: MusicalTime::from_ticks(tick),
        name: name.into(),
        color,
    })
    .collect()
}

fn marker_studio(markers: Vec<daw_core::Marker>) -> Studio {
    let mut studio = Studio::with_sample_rate(48_000);
    studio.view = View::Arrangement;
    studio.project.markers = markers;
    studio
}

fn reset_history(studio: &mut Studio) {
    studio.history = ProjectHistory::new(&studio.project);
}

fn commit_history(studio: &mut Studio) {
    let selection = studio.editor_selection();
    studio
        .history
        .observe(&mut studio.project, selection, false);
}

struct Harness {
    ctx: egui::Context,
    time: Cell<f64>,
}

impl Harness {
    fn new() -> Self {
        Self {
            ctx: eg_test_context(),
            time: Cell::new(0.0),
        }
    }

    fn frame_dt(
        &self,
        studio: &mut Studio,
        events: Vec<egui::Event>,
        modifiers: egui::Modifiers,
        dt: f64,
        shortcuts: bool,
    ) -> egui::FullOutput {
        self.time.set(self.time.get() + dt);
        let time = self.time.get();
        self.ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1100.0, 560.0))),
                time: Some(time),
                events,
                modifiers,
                ..Default::default()
            },
            |ctx| {
                if shortcuts {
                    studio.editor_shortcuts(ctx);
                }
                studio.draw_marker_rename_window(ctx);
                egui::CentralPanel::default().show(ctx, |ui| studio.studio_arrangement(ui));
            },
        )
    }

    fn frame(
        &self,
        studio: &mut Studio,
        events: Vec<egui::Event>,
        modifiers: egui::Modifiers,
    ) -> egui::FullOutput {
        self.frame_dt(studio, events, modifiers, 0.4, true)
    }

    fn frame_probe_key(
        &self,
        studio: &mut Studio,
        events: Vec<egui::Event>,
        modifiers: egui::Modifiers,
        probe_key: egui::Key,
    ) -> (egui::FullOutput, bool) {
        self.time.set(self.time.get() + 0.4);
        let time = self.time.get();
        let mut kept = false;
        let output = self.ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1100.0, 560.0))),
                time: Some(time),
                events,
                modifiers,
                ..Default::default()
            },
            |ctx| {
                studio.editor_shortcuts(ctx);
                studio.draw_marker_rename_window(ctx);
                egui::CentralPanel::default().show(ctx, |ui| studio.studio_arrangement(ui));
                kept = ctx.input(|input| input.key_pressed(probe_key));
            },
        );
        (output, kept)
    }

    fn frame_with_text(
        &self,
        studio: &mut Studio,
        draft: &mut String,
        field_id: egui::Id,
        events: Vec<egui::Event>,
        modifiers: egui::Modifiers,
    ) -> egui::FullOutput {
        self.time.set(self.time.get() + 0.4);
        let time = self.time.get();
        self.ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1100.0, 560.0))),
                time: Some(time),
                events,
                modifiers,
                ..Default::default()
            },
            |ctx| {
                egui::Window::new("marker focus probe")
                    .id(egui::Id::new("marker_focus_probe_window"))
                    .show(ctx, |ui| {
                        ui.add(egui::TextEdit::singleline(draft).id(field_id))
                            .request_focus();
                    });
                studio.editor_shortcuts(ctx);
                studio.draw_marker_rename_window(ctx);
                egui::CentralPanel::default().show(ctx, |ui| studio.studio_arrangement(ui));
            },
        )
    }

    fn settle(&self, studio: &mut Studio) -> egui::FullOutput {
        self.frame(studio, Vec::new(), egui::Modifiers::NONE)
    }

    fn lane(&self) -> Rect {
        self.ctx
            .read_response(egui::Id::new("arrangement_markers"))
            .expect("marker lane response")
            .rect
    }

    fn pointer(pos: Pos2, pressed: bool) -> egui::Event {
        egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        }
    }

    fn secondary(pos: Pos2, pressed: bool) -> egui::Event {
        egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Secondary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        }
    }

    fn click(&self, studio: &mut Studio, pos: Pos2) {
        self.frame_dt(
            studio,
            vec![egui::Event::PointerMoved(pos)],
            egui::Modifiers::NONE,
            0.05,
            true,
        );
        self.frame_dt(
            studio,
            vec![Self::pointer(pos, true)],
            egui::Modifiers::NONE,
            0.05,
            true,
        );
        self.frame_dt(
            studio,
            vec![Self::pointer(pos, false)],
            egui::Modifiers::NONE,
            0.05,
            true,
        );
        self.frame_dt(studio, Vec::new(), egui::Modifiers::NONE, 0.4, true);
    }

    fn right_click(&self, studio: &mut Studio, pos: Pos2) -> egui::FullOutput {
        self.frame_dt(
            studio,
            vec![egui::Event::PointerMoved(pos)],
            egui::Modifiers::NONE,
            0.05,
            true,
        );
        self.frame_dt(
            studio,
            vec![Self::secondary(pos, true)],
            egui::Modifiers::NONE,
            0.05,
            true,
        );
        self.frame_dt(
            studio,
            vec![Self::secondary(pos, false)],
            egui::Modifiers::NONE,
            0.05,
            true,
        );
        self.frame_dt(studio, Vec::new(), egui::Modifiers::NONE, 0.2, true)
    }

    fn double_click(&self, studio: &mut Studio, pos: Pos2) {
        self.frame_dt(
            studio,
            vec![egui::Event::PointerMoved(pos)],
            egui::Modifiers::NONE,
            0.05,
            true,
        );
        self.frame_dt(
            studio,
            vec![Self::pointer(pos, true)],
            egui::Modifiers::NONE,
            0.05,
            true,
        );
        self.frame_dt(
            studio,
            vec![Self::pointer(pos, false)],
            egui::Modifiers::NONE,
            0.05,
            true,
        );
        self.frame_dt(
            studio,
            vec![Self::pointer(pos, true)],
            egui::Modifiers::NONE,
            0.05,
            true,
        );
        self.frame_dt(
            studio,
            vec![Self::pointer(pos, false)],
            egui::Modifiers::NONE,
            0.05,
            true,
        );
        self.frame_dt(studio, Vec::new(), egui::Modifiers::NONE, 0.2, true);
    }

    fn key_event(key: egui::Key, modifiers: egui::Modifiers) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        }
    }
}

fn shape_texts(output: &egui::FullOutput) -> Vec<(String, Rect)> {
    output
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            egui::epaint::Shape::Text(text) => Some((
                text.galley.text().replace('\u{2009}', ""),
                text.visual_bounding_rect(),
            )),
            _ => None,
        })
        .collect()
}

fn text_pos(output: &egui::FullOutput, predicate: impl Fn(&str) -> bool) -> Option<Pos2> {
    shape_texts(output)
        .into_iter()
        .find(|(text, _)| predicate(text))
        .map(|(_, rect)| rect.center())
}

fn marker_x_in_lane(lane: Rect, studio: &Studio, tick: i64) -> f32 {
    lane.left() + tick as f32 / PPQ as f32 * studio.zoom
}

#[test]
fn empty_strip_explains_how_to_add_the_first_marker() {
    let h = Harness::new();
    let mut studio = marker_studio(Vec::new());
    let output = h.settle(&mut studio);
    let texts: Vec<String> = shape_texts(&output)
        .into_iter()
        .map(|(text, _)| text)
        .collect();
    assert!(texts.iter().any(|text| text == "LOCATIONS"), "{texts:?}");
    assert!(
        texts.iter().any(|text| text.contains("no markers yet")),
        "{texts:?}"
    );
    assert!(texts.iter().any(|text| text == "MARKERS"), "{texts:?}");
    assert!(texts.iter().any(|text| text == "+ ADD"), "{texts:?}");
    assert!(texts.iter().any(|text| text == "LIST"), "{texts:?}");
    assert!(
        studio.project.markers.is_empty(),
        "a blank song is never seeded"
    );
}

#[test]
fn pure_layout_covers_empty_one_nine_duplicate_crowded_and_unicode() {
    let lane = Rect::from_min_max(Pos2::new(226.0, 50.0), Pos2::new(1026.0, 72.0));
    let measure = |text: &str| text.chars().count() as f32 * 6.0;
    assert!(layout_marker_strip(&[], lane, 226.0, 56.0, None, &measure).is_empty());

    let once = vec![marker(1, 0, "Spark")];
    let entries = layout_marker_strip(&once, lane, 226.0, 56.0, None, &measure);
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].id, 1);
    assert_eq!(entries[0].label, "Spark");
    assert!(entries[0].label_rect.left() == entries[0].x + MARKER_ANCHOR_W);

    let nine = nine_markers();
    let entries = layout_marker_strip(&nine, lane, 226.0, 8.0, None, &measure);
    assert_eq!(entries.len(), 9);
    for pair in entries.windows(2) {
        assert!(
            pair[0].label_rect.right() <= pair[1].hit_rect.left() + 0.01,
            "labels never overlap the next flag: {:?} -> {:?}",
            pair[0],
            pair[1]
        );
    }
    assert_eq!(
        entries.iter().map(|entry| entry.id).collect::<Vec<_>>(),
        vec![700, 701, 702, 703, 704, 705, 706, 707, 708]
    );
    assert_eq!(entries.last().unwrap().full_label, "Home");

    let duplicates = vec![marker(10, 0, "Verse"), marker(11, 0, "Verse")];
    let entries = layout_marker_strip(&duplicates, lane, 226.0, 56.0, None, &measure);
    assert_eq!(entries.len(), 2);
    assert_eq!((entries[0].id, entries[1].id), (10, 11));
    assert_eq!(entries[0].full_label, entries[1].full_label);
    // Exact same tick resolves deterministically by ID, not by name.
    assert_eq!(
        hit_marker_entry(&entries, Pos2::new(226.0 + 3.0, 61.0), lane),
        Some(10)
    );

    let crowded: Vec<daw_core::Marker> = (0..60_i64)
        .map(|index| {
            let name = if index % 5 == 0 {
                "長い名前のセクション — イントロダクションと展開"
            } else {
                "Verse"
            };
            marker(900 + u64::try_from(index).unwrap(), index * 240, name)
        })
        .collect();
    let entries = layout_marker_strip(&crowded, lane, 226.0, 4.0, None, &measure);
    assert_eq!(entries.len(), 60);
    for entry in &entries {
        assert!(entry.label.chars().count() <= entry.full_label.chars().count());
        assert!(entry.label_rect.width() >= 0.0);
        assert!(entry.label_width <= 0.0 || entry.label_width > 0.0 || entry.label.is_empty());
        if entry.label.ends_with('…') {
            assert!(
                entry
                    .full_label
                    .starts_with(entry.label.trim_end_matches('…'))
            );
        }
    }
    assert!(
        entries
            .iter()
            .any(|entry| entry.label.is_empty() || entry.label.ends_with('…'))
    );
    assert_eq!(
        entries[0].full_label,
        "長い名前のセクション — イントロダクションと展開"
    );
}

#[test]
fn fit_truncation_respects_unicode_and_width() {
    let measure = |text: &str| text.chars().count() as f32 * 10.0;
    assert_eq!(fit_marker_label("Hello", 100.0, &measure), "Hello");
    assert_eq!(fit_marker_label("Hello world", 80.0, &measure), "Hello w…");
    assert_eq!(fit_marker_label("長い名前", 40.0, &measure), "長い名前");
    assert_eq!(fit_marker_label("長い名前", 35.0, &measure), "長い…");
    assert_eq!(fit_marker_label("長い名前", 5.0, &measure), "");
    assert_eq!(fit_marker_label("", 100.0, &measure), "");
}

#[test]
fn long_unicode_label_hit_test_start_middle_end_and_nearby_empty_space() {
    let lane = Rect::from_min_max(Pos2::new(226.0, 50.0), Pos2::new(480.0, 72.0));
    let measure = |text: &str| text.chars().count() as f32 * 6.0;
    let markers = vec![marker(
        42,
        15360,
        "長い名前のセクション — イントロダクションと展開",
    )];
    // 8 px per quarter: the lane edge truncates the label.
    let entries = layout_marker_strip(&markers, lane, 226.0, 8.0, None, &measure);
    let entry = &entries[0];
    assert!(entry.label.ends_with('…'), "{:?}", entry);
    assert_eq!(entry.x, 226.0 + 128.0);
    assert_eq!(entry.label_rect.right(), 472.0);
    let y = lane.center().y;
    assert_eq!(
        hit_marker_entry(&entries, Pos2::new(entry.x + 2.0, y), lane),
        Some(42)
    );
    assert_eq!(
        hit_marker_entry(&entries, Pos2::new(entry.label_rect.left() + 1.0, y), lane),
        Some(42)
    );
    assert_eq!(
        hit_marker_entry(&entries, Pos2::new(entry.label_rect.center().x, y), lane),
        Some(42)
    );
    assert_eq!(
        hit_marker_entry(&entries, Pos2::new(entry.label_rect.right() - 1.0, y), lane),
        Some(42)
    );
    assert_eq!(
        hit_marker_entry(&entries, Pos2::new(entry.label_rect.right() + 2.0, y), lane),
        None
    );
    assert_eq!(
        hit_marker_entry(&entries, Pos2::new(entry.x - 8.0, y), lane),
        None
    );
    assert_eq!(
        hit_marker_entry(
            &entries,
            Pos2::new(entry.label_rect.center().x, lane.top() - 3.0),
            lane
        ),
        None
    );
    // High zoom shows the whole label and hits all of it.
    let wide_lane = Rect::from_min_max(Pos2::new(226.0, 50.0), Pos2::new(3000.0, 72.0));
    let entries = layout_marker_strip(&markers, wide_lane, 226.0, 56.0, None, &measure);
    let entry = &entries[0];
    assert_eq!(entry.label, entry.full_label);
    assert_eq!(
        hit_marker_entry(
            &entries,
            Pos2::new(entry.label_rect.left() + 1.0, y),
            wide_lane
        ),
        Some(42)
    );
    assert_eq!(
        hit_marker_entry(
            &entries,
            Pos2::new(entry.label_rect.center().x, y),
            wide_lane
        ),
        Some(42)
    );
    assert_eq!(
        hit_marker_entry(
            &entries,
            Pos2::new(entry.label_rect.right() - 1.0, y),
            wide_lane
        ),
        Some(42)
    );
    assert_eq!(
        hit_marker_entry(
            &entries,
            Pos2::new(entry.label_rect.right() + 8.0, y),
            wide_lane
        ),
        None
    );
}

#[test]
fn position_labels_follow_meter_and_tempo_maps() {
    let signature = TimeSignature::default();
    assert_eq!(marker_position_label(0, signature, &[]), "001.1.1");
    assert_eq!(marker_position_label(3840, signature, &[]), "002.1.1");
    assert_eq!(marker_position_label(15360, signature, &[]), "005.1.1");
    let changes = vec![(1, TimeSignature::new(7, 8).unwrap())];
    assert_eq!(marker_position_label(3840, signature, &changes), "002.1.1");
    assert_eq!(
        marker_position_label(3840 + 480, signature, &changes),
        "002.2.1"
    );
    let tempo = daw_core::TempoMap::new(Tempo::from_bpm(120.0).unwrap());
    assert_eq!(marker_clock_label(15360, &tempo, 48_000), "00:08.00");
    assert_eq!(
        marker_readout(15360, signature, &[], &tempo, 48_000),
        "005.1.1 · 00:08.00"
    );
    let mut faster = daw_core::TempoMap::new(Tempo::from_bpm(120.0).unwrap());
    faster
        .insert(
            MusicalTime::from_ticks(3840),
            Tempo::from_bpm(60.0).unwrap(),
        )
        .unwrap();
    // 4 beats at 120 bpm = 2 s, 4 beats at 60 bpm = 4 s.
    assert_eq!(marker_clock_label(7680, &faster, 48_000), "00:06.00");
}

#[test]
fn grid_moves_follow_bars_and_meter_changes() {
    let signature = TimeSignature::default();
    assert_eq!(
        nudge_marker_tick(0, 1, signature, &[], ArrangeGrid::Bar),
        3840
    );
    assert_eq!(
        nudge_marker_tick(3840, 1, signature, &[], ArrangeGrid::Bar),
        7680
    );
    assert_eq!(
        nudge_marker_tick(3840, -1, signature, &[], ArrangeGrid::Bar),
        0
    );
    assert_eq!(
        nudge_marker_tick(0, -1, signature, &[], ArrangeGrid::Bar),
        0
    );
    assert_eq!(
        nudge_marker_tick(1000, 1, signature, &[], ArrangeGrid::Bar),
        3840
    );
    let changes = vec![(1, TimeSignature::new(7, 8).unwrap())];
    assert_eq!(
        nudge_marker_tick(3840, 1, signature, &changes, ArrangeGrid::Bar),
        7200
    );
    assert_eq!(
        nudge_marker_tick(7200, -1, signature, &changes, ArrangeGrid::Bar),
        3840
    );
}

#[test]
fn drag_snap_readout_and_escape_cancel() {
    let h = Harness::new();
    let markers = vec![marker(1, 3 * 3840, "Lift"), marker(2, 5 * 3840, "Climb")];
    let mut studio = marker_studio(markers);
    studio.zoom = 56.0;
    studio.grid = ArrangeGrid::Bar;
    studio.snap = true;
    reset_history(&mut studio);
    h.settle(&mut studio);
    let lane = h.lane();
    let y = lane.center().y;
    let start_x = marker_x_in_lane(lane, &studio, 3 * 3840) + 3.0;
    let start = Pos2::new(start_x, y);
    let end_tick = 4 * 3840;
    let end = Pos2::new(marker_x_in_lane(lane, &studio, end_tick) + 3.0, y);
    h.frame_dt(
        &mut studio,
        vec![egui::Event::PointerMoved(start)],
        egui::Modifiers::NONE,
        0.05,
        true,
    );
    h.frame_dt(
        &mut studio,
        vec![Harness::pointer(start, true)],
        egui::Modifiers::NONE,
        0.05,
        true,
    );
    h.frame_dt(
        &mut studio,
        vec![egui::Event::PointerMoved(Pos2::new(start.x + 20.0, y))],
        egui::Modifiers::NONE,
        0.05,
        true,
    );
    // Preview remains uncommitted while the drag is live.
    assert_eq!(studio.project.markers[0].at.ticks(), 3 * 3840);
    h.frame_dt(
        &mut studio,
        vec![egui::Event::PointerMoved(end)],
        egui::Modifiers::NONE,
        0.05,
        true,
    );
    let preview = h.frame_dt(
        &mut studio,
        vec![egui::Event::PointerMoved(end)],
        egui::Modifiers::NONE,
        0.05,
        true,
    );
    let texts: Vec<String> = shape_texts(&preview)
        .into_iter()
        .map(|(text, _)| text)
        .collect();
    assert!(
        texts.iter().any(|text| text.contains("Lift")
            && text.contains("005.1.1")
            && text.contains("00:08.00")),
        "drag readout missing: {texts:?}"
    );
    h.frame_dt(
        &mut studio,
        vec![Harness::pointer(end, false)],
        egui::Modifiers::NONE,
        0.05,
        true,
    );
    assert_eq!(studio.project.markers[0].id, 1);
    assert_eq!(studio.project.markers[0].at.ticks(), end_tick);
    assert_eq!(
        studio.project.markers[1].at.ticks(),
        5 * 3840,
        "other markers stay by ID"
    );
    commit_history(&mut studio);
    assert_eq!(studio.history.undo_len(), 1);
    let selection = studio.editor_selection();
    studio.history.undo(&mut studio.project, selection).unwrap();
    assert_eq!(studio.project.markers[0].at.ticks(), 3 * 3840);
    assert_eq!(studio.project.markers[0].name, "Lift");
    assert_eq!(studio.project.markers[1].at.ticks(), 5 * 3840);

    // Escape cancels a live drag without touching the project or history.
    reset_history(&mut studio);
    h.settle(&mut studio);
    let lane = h.lane();
    let start = Pos2::new(
        marker_x_in_lane(lane, &studio, 3 * 3840) + 3.0,
        lane.center().y,
    );
    let end = Pos2::new(marker_x_in_lane(lane, &studio, 8 * 3840), lane.center().y);
    h.frame_dt(
        &mut studio,
        vec![egui::Event::PointerMoved(start)],
        egui::Modifiers::NONE,
        0.05,
        true,
    );
    h.frame_dt(
        &mut studio,
        vec![Harness::pointer(start, true)],
        egui::Modifiers::NONE,
        0.05,
        true,
    );
    h.frame_dt(
        &mut studio,
        vec![egui::Event::PointerMoved(end)],
        egui::Modifiers::NONE,
        0.05,
        true,
    );
    h.frame_dt(
        &mut studio,
        vec![Harness::key_event(egui::Key::Escape, egui::Modifiers::NONE)],
        egui::Modifiers::NONE,
        0.05,
        true,
    );
    h.frame_dt(
        &mut studio,
        vec![Harness::pointer(end, false)],
        egui::Modifiers::NONE,
        0.05,
        true,
    );
    h.settle(&mut studio);
    assert_eq!(studio.project.markers[0].at.ticks(), 3 * 3840);
    assert_eq!(studio.history.undo_len(), 0);
}

#[test]
fn single_click_label_jumps_double_click_renames_and_editing_does_not_seek_or_add() {
    let h = Harness::new();
    let mut studio = marker_studio(vec![marker(1, 3840, "Climb")]);
    studio.zoom = 56.0;
    reset_history(&mut studio);
    h.settle(&mut studio);
    let lane = h.lane();
    let x = marker_x_in_lane(lane, &studio, 3840);
    let label_pos = Pos2::new(x + 22.0, lane.center().y);

    // Single-click readable label jumps.
    h.click(&mut studio, label_pos);
    assert_eq!(studio.tick_at_frame(studio.playhead_frame), 3840);
    assert_eq!(MarkerUiState::load(&h.ctx).selected, Some(1));

    // Double-click opens rename without seeking on that double click.
    studio.playhead_frame = 0;
    h.double_click(&mut studio, label_pos);
    let rename_open = studio.marker_rename.is_some();
    assert!(rename_open, "double-click must open rename");
    assert_eq!(
        studio.playhead_frame, 0,
        "rename double-click must not seek"
    );

    // Field is focused next frame; typing M , . must not add or seek.
    let before_markers = studio.project.markers.clone();
    h.frame_dt(&mut studio, Vec::new(), egui::Modifiers::NONE, 0.1, true);
    for key in [egui::Key::M, egui::Key::Comma, egui::Key::Period] {
        h.frame_dt(
            &mut studio,
            vec![Harness::key_event(key, egui::Modifiers::NONE)],
            egui::Modifiers::NONE,
            0.1,
            true,
        );
    }
    assert_eq!(studio.project.markers, before_markers);
    assert_eq!(studio.playhead_frame, 0);
    h.frame_dt(
        &mut studio,
        vec![egui::Event::Text("  Summit  ".into())],
        egui::Modifiers::NONE,
        0.1,
        true,
    );
    let enter = egui::Event::Key {
        key: egui::Key::Enter,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    };
    h.frame_dt(&mut studio, vec![enter], egui::Modifiers::NONE, 0.1, true);
    h.frame_dt(&mut studio, Vec::new(), egui::Modifiers::NONE, 0.4, true);
    assert_eq!(studio.project.markers[0].id, 1);
    assert_eq!(studio.project.markers[0].name, "Summit");
    commit_history(&mut studio);
    assert_eq!(studio.history.undo_len(), 1);
    let selection = studio.editor_selection();
    studio.history.undo(&mut studio.project, selection).unwrap();
    assert_eq!(studio.project.markers[0].name, "Climb");

    // Escape cancels without changing the name.
    studio.marker_rename = Some((1, "Climb".into()));
    h.frame_dt(&mut studio, Vec::new(), egui::Modifiers::NONE, 0.1, true);
    h.frame_dt(
        &mut studio,
        vec![Harness::key_event(egui::Key::Escape, egui::Modifiers::NONE)],
        egui::Modifiers::NONE,
        0.1,
        true,
    );
    h.frame_dt(&mut studio, Vec::new(), egui::Modifiers::NONE, 0.4, true);
    assert!(studio.marker_rename.is_none());
    assert_eq!(studio.project.markers[0].name, "Climb");
}

#[test]
fn add_key_rename_move_delete_readonly_and_reopen_by_id() {
    let h = Harness::new();
    let mut studio = marker_studio(vec![marker(700, 0, "Verse"), marker(701, 15360, "Verse")]);
    studio.zoom = 56.0;
    studio.grid = ArrangeGrid::Bar;
    studio.snap = true;
    studio.playhead_frame = studio.tick_to_frame(2 * 3840);
    reset_history(&mut studio);
    let output = h.settle(&mut studio);
    let add_pos = text_pos(&output, |text| text == "+ ADD").expect("+ ADD key");
    h.click(&mut studio, add_pos);
    assert_eq!(studio.project.markers.len(), 3);
    let added = studio.project.markers.last().unwrap().clone();
    assert_eq!(
        added.id, 702,
        "new marker ids never collide with loaded marker ids"
    );
    assert_eq!(added.at.ticks(), 2 * 3840);
    assert_eq!(added.name, "marker 3");
    assert_eq!(added.color, daw_core::TimelineColor::Amber);
    commit_history(&mut studio);
    assert_eq!(studio.history.undo_len(), 1);

    // Duplicate names still edit the exact ID.
    assert!(
        !studio.rename_marker(701, "Verse"),
        "an unchanged name is not an edit"
    );
    assert!(studio.rename_marker(701, "Chorus"));
    commit_history(&mut studio);
    let second = studio.project.markers.iter().find(|m| m.id == 701).unwrap();
    assert_eq!(second.name, "Chorus");
    assert_eq!(
        studio
            .project
            .markers
            .iter()
            .find(|m| m.id == 700)
            .unwrap()
            .name,
        "Verse"
    );
    assert!(studio.move_marker(701, 6 * 3840));
    assert_eq!(
        studio
            .project
            .markers
            .iter()
            .find(|m| m.id == 701)
            .unwrap()
            .at
            .ticks(),
        6 * 3840
    );
    commit_history(&mut studio);
    assert!(studio.delete_marker(700));
    assert!(studio.project.markers.iter().all(|m| m.id != 700));
    assert_eq!(
        studio
            .project
            .markers
            .iter()
            .find(|m| m.id == 701)
            .map(|m| m.name.as_str()),
        Some("Chorus")
    );
    commit_history(&mut studio);
    assert!(studio.delete_marker(701));
    commit_history(&mut studio);
    let selection = studio.editor_selection();
    studio
        .history
        .undo(&mut studio.project, selection.clone())
        .unwrap();
    let restored = studio.project.markers.iter().find(|m| m.id == 701).unwrap();
    assert_eq!(
        (restored.name.as_str(), restored.at.ticks()),
        ("Chorus", 6 * 3840)
    );
    studio
        .history
        .undo(&mut studio.project, selection.clone())
        .unwrap();
    assert!(
        studio
            .project
            .markers
            .iter()
            .any(|m| m.id == 700 && m.name == "Verse")
    );
    studio
        .history
        .undo(&mut studio.project, selection.clone())
        .unwrap();
    assert_eq!(
        studio
            .project
            .markers
            .iter()
            .find(|m| m.id == 701)
            .unwrap()
            .at
            .ticks(),
        15360
    );
    studio
        .history
        .undo(&mut studio.project, selection.clone())
        .unwrap();
    assert_eq!(
        studio
            .project
            .markers
            .iter()
            .find(|m| m.id == 701)
            .unwrap()
            .name,
        "Verse"
    );

    // Serialize/reopen preserves IDs, names and ticks exactly.
    let saved = serde_json::to_string(&studio.project).unwrap();
    let reopened: Project = serde_json::from_str(&saved).unwrap();
    assert_eq!(reopened.markers, studio.project.markers);
    assert_eq!(reopened, studio.project);
    assert_eq!(
        reopened.markers.iter().map(|m| m.id).collect::<Vec<_>>(),
        vec![700, 701, added.id]
    );

    // Read-only: jumping works, data edits are refused without mutation.
    studio.read_only = Some("Saved by a newer Rusty".into());
    studio.playhead_frame = 0;
    studio.jump_to_marker_tick(15360);
    assert_eq!(studio.tick_at_frame(studio.playhead_frame), 15360);
    let frozen = studio.project.markers.clone();
    studio.playhead_frame = studio.tick_to_frame(3840);
    studio.add_marker_at_playhead();
    assert_eq!(studio.project.markers, frozen);
    assert!(studio.error.as_deref().unwrap_or("").contains("read-only"));
    studio.error = None;
    assert!(!studio.rename_marker(700, "No"));
    assert!(studio.error.as_deref().unwrap_or("").contains("read-only"));
    studio.error = None;
    assert!(!studio.move_marker(700, 9 * 3840));
    assert!(!studio.delete_marker(700));
    assert_eq!(studio.project.markers, frozen);
}

#[test]
fn keyboard_only_navigation_rename_move_delete_list_and_visibility() {
    let h = Harness::new();
    let mut studio = marker_studio(vec![marker(100, 3840, "Verse"), marker(101, 7680, "Verse")]);
    studio.zoom = 56.0;
    studio.grid = ArrangeGrid::Bar;
    studio.snap = true;
    studio.next_id = 500;
    reset_history(&mut studio);
    h.settle(&mut studio);
    let none = egui::Modifiers::NONE;

    // Period jumps strictly forward and highlights the reached marker.
    h.frame(
        &mut studio,
        vec![Harness::key_event(egui::Key::Period, none)],
        none,
    );
    h.settle(&mut studio);
    assert_eq!(studio.tick_at_frame(studio.playhead_frame), 3840);
    assert_eq!(MarkerUiState::load(&h.ctx).selected, Some(100));

    // M adds at playhead and auto-selects the new marker.
    h.frame(
        &mut studio,
        vec![Harness::key_event(egui::Key::M, none)],
        none,
    );
    h.settle(&mut studio);
    assert_eq!(studio.project.markers.len(), 3);
    let added = studio.project.markers.last().unwrap().clone();
    assert_eq!(added.at.ticks(), 3840);
    assert_eq!(MarkerUiState::load(&h.ctx).selected, Some(added.id));

    // F2 opens rename; text entry and Enter save one undo step.
    h.frame(
        &mut studio,
        vec![Harness::key_event(egui::Key::F2, none)],
        none,
    );
    h.frame_dt(&mut studio, Vec::new(), none, 0.1, true);
    assert!(studio.marker_rename.is_some());
    h.frame_dt(
        &mut studio,
        vec![egui::Event::Text("Hook".into())],
        none,
        0.1,
        true,
    );
    h.frame_dt(
        &mut studio,
        vec![Harness::key_event(egui::Key::Enter, none)],
        none,
        0.1,
        true,
    );
    h.settle(&mut studio);
    assert_eq!(
        studio
            .project
            .markers
            .iter()
            .find(|m| m.id == added.id)
            .unwrap()
            .name,
        "Hook"
    );
    commit_history(&mut studio);
    assert_eq!(studio.history.undo_len(), 1);

    // Ctrl+Right / Ctrl+Left move one grid step; Ctrl+Delete removes.
    let ctrl = egui::Modifiers {
        ctrl: true,
        command: true,
        ..Default::default()
    };
    h.frame(
        &mut studio,
        vec![Harness::key_event(egui::Key::ArrowRight, ctrl)],
        ctrl,
    );
    assert_eq!(
        studio
            .project
            .markers
            .iter()
            .find(|m| m.id == added.id)
            .unwrap()
            .at
            .ticks(),
        7680
    );
    h.frame(
        &mut studio,
        vec![Harness::key_event(egui::Key::ArrowLeft, ctrl)],
        ctrl,
    );
    assert_eq!(
        studio
            .project
            .markers
            .iter()
            .find(|m| m.id == added.id)
            .unwrap()
            .at
            .ticks(),
        3840
    );
    h.frame(
        &mut studio,
        vec![Harness::key_event(egui::Key::Delete, ctrl)],
        ctrl,
    );
    assert!(studio.project.markers.iter().all(|m| m.id != added.id));
    let selection = studio.editor_selection();
    studio.history.undo(&mut studio.project, selection).unwrap();
    assert_eq!(
        studio
            .project
            .markers
            .iter()
            .find(|m| m.id == added.id)
            .unwrap()
            .name,
        "Hook"
    );

    // F4 opens the accessible list; F6 hides and shows without mutation.
    h.frame(
        &mut studio,
        vec![Harness::key_event(egui::Key::F4, none)],
        none,
    );
    let output = h.settle(&mut studio);
    let texts: Vec<String> = shape_texts(&output)
        .into_iter()
        .map(|(text, _)| text)
        .collect();
    assert!(
        texts
            .iter()
            .any(|text| text.contains("named locations in the song")),
        "{texts:?}"
    );
    assert!(texts.iter().any(|text| text.contains("Verse")), "{texts:?}");
    let before = studio.project.clone();
    h.frame(
        &mut studio,
        vec![Harness::key_event(egui::Key::F6, none)],
        none,
    );
    assert!(!MarkerUiState::load(&h.ctx).show);
    assert_eq!(studio.project, before);
    h.frame(
        &mut studio,
        vec![Harness::key_event(egui::Key::F6, none)],
        none,
    );
    assert!(MarkerUiState::load(&h.ctx).show);
    assert_eq!(studio.project, before);
}

#[test]
fn right_click_menu_actions_target_the_clicked_id() {
    let h = Harness::new();
    let mut studio = marker_studio(vec![marker(10, 3840, "Verse"), marker(11, 7680, "Verse")]);
    studio.zoom = 56.0;
    reset_history(&mut studio);
    h.settle(&mut studio);
    let lane = h.lane();
    let target = Pos2::new(marker_x_in_lane(lane, &studio, 7680) + 3.0, lane.center().y);
    let output = h.right_click(&mut studio, target);
    let texts: Vec<String> = shape_texts(&output)
        .into_iter()
        .map(|(text, _)| text)
        .collect();
    assert!(
        texts.iter().any(|text| text.contains("Verse · 003.1.1")),
        "{texts:?}"
    );
    assert!(
        texts.iter().any(|text| text.contains("rename “Verse”")),
        "{texts:?}"
    );
    assert!(
        texts
            .iter()
            .any(|text| text.contains("move “Verse” to playhead")),
        "{texts:?}"
    );
    assert!(
        texts.iter().any(|text| text.contains("delete “Verse”")),
        "{texts:?}"
    );
    assert!(
        texts.iter().any(|text| text == "add marker at playhead"),
        "{texts:?}"
    );
    assert!(
        texts.iter().any(|text| text == "loop between markers"),
        "{texts:?}"
    );
    assert!(texts.iter().any(|text| text == "marker list"), "{texts:?}");
    let delete_pos = text_pos(&output, |text| text == "delete “Verse”").expect("delete item");
    h.click(&mut studio, delete_pos);
    assert_eq!(
        studio
            .project
            .markers
            .iter()
            .map(|m| m.id)
            .collect::<Vec<_>>(),
        vec![10]
    );
    assert_eq!(
        studio.project.markers[0].at.ticks(),
        3840,
        "the other same-name ID survives"
    );
}

#[test]
fn list_jumps_to_duplicate_names_by_row_id_and_lists_crowded_markers() {
    let h = Harness::new();
    let mut studio = marker_studio(nine_markers());
    studio.zoom = 56.0;
    h.settle(&mut studio);
    let output = h.settle(&mut studio);
    let list_pos = text_pos(&output, |text| text == "LIST").expect("LIST key");
    h.click(&mut studio, list_pos);
    // List window opens on the following frame.
    let output = h.settle(&mut studio);
    let texts: Vec<String> = shape_texts(&output)
        .into_iter()
        .map(|(text, _)| text)
        .collect();
    for name in [
        "Spark",
        "Climb",
        "Ignition",
        "Switch",
        "Air",
        "Break",
        "Rise",
        "Afterburn",
        "Home",
    ] {
        assert!(
            texts.iter().any(|text| text.contains(name)),
            "missing {name}: {texts:?}"
        );
    }
    assert!(
        texts.iter().any(|text| text.contains("9 locations")),
        "{texts:?}"
    );
    let climb = text_pos(&output, |text| {
        text.starts_with("02") && text.contains("Climb")
    })
    .expect("Climb row");
    h.click(&mut studio, climb);
    assert_eq!(studio.tick_at_frame(studio.playhead_frame), 15360);
    assert_eq!(MarkerUiState::load(&h.ctx).selected, Some(701));

    let mut crowded = marker_studio(
        (0..40_i64)
            .map(|index| {
                let name = if index % 2 == 0 { "Verse" } else { "Chorus" };
                marker(500 + u64::try_from(index).unwrap(), index * 480, name)
            })
            .collect(),
    );
    crowded.zoom = 8.0;
    let h2 = Harness::new();
    let output = h2.settle(&mut crowded);
    let list_pos = text_pos(&output, |text| text == "LIST").expect("LIST key");
    h2.click(&mut crowded, list_pos);
    let output = h2.settle(&mut crowded);
    let texts: Vec<String> = shape_texts(&output)
        .into_iter()
        .map(|(text, _)| text)
        .collect();
    assert!(
        texts.iter().any(|text| text.contains("40 locations")),
        "{texts:?}"
    );
    assert!(
        texts.iter().any(|text| text.contains("001.1.1")),
        "{texts:?}"
    );
}

#[test]
fn hide_show_twice_reclaims_height_preserves_data_and_never_intercepts_pointer() {
    let h = Harness::new();
    let mut studio = marker_studio(nine_markers());
    studio.zoom = 56.0;
    studio.project.arrangement_loop = Some(daw_core::ArrangementLoop {
        start: MusicalTime::from_ticks(3840),
        end: MusicalTime::from_ticks(15360),
        enabled: true,
    });
    studio.project.punch_range = Some(daw_core::ArrangementLoop {
        start: MusicalTime::from_ticks(3840),
        end: MusicalTime::from_ticks(7680),
        enabled: false,
    });
    reset_history(&mut studio);
    let output = h.settle(&mut studio);
    let before = studio.project.clone();
    let lane = h.lane();
    let track_id = studio.project.tracks.first().unwrap().id;
    let track_top = h
        .ctx
        .read_response(egui::Id::new(("arrangement_track_head", track_id)))
        .expect("track head")
        .rect
        .top();
    let old_label = Pos2::new(
        marker_x_in_lane(lane, &studio, 15360) + 22.0,
        lane.center().y,
    );
    let toggle_pos = text_pos(&output, |text| text == "MARKERS").expect("MARKERS key");

    // Hide with the visible ruler control.
    h.click(&mut studio, toggle_pos);
    assert!(!MarkerUiState::load(&h.ctx).show);
    let hidden = h.settle(&mut studio);
    let texts: Vec<String> = shape_texts(&hidden)
        .into_iter()
        .map(|(text, _)| text)
        .collect();
    assert!(
        !texts.iter().any(|text| text == "Climb"),
        "hidden labels must not paint: {texts:?}"
    );
    assert!(!texts.iter().any(|text| text == "LOCATIONS"), "{texts:?}");
    assert!(
        texts.iter().any(|text| text == "MARKERS"),
        "toggle stays reachable: {texts:?}"
    );
    assert!(
        h.ctx
            .read_response(egui::Id::new("arrangement_markers"))
            .is_none(),
        "hidden marker lane registers no pointer region"
    );
    let hidden_track_top = h
        .ctx
        .read_response(egui::Id::new(("arrangement_track_head", track_id)))
        .expect("track head after hide")
        .rect
        .top();
    assert!(
        (track_top - hidden_track_top - MARKER_STRIP_H).abs() < 0.01,
        "content reclaims the hidden row: {track_top} -> {hidden_track_top}"
    );

    // A click at the old label position cannot seek to that hidden marker.
    studio.playhead_frame = 0;
    h.click(&mut studio, old_label);
    assert_ne!(studio.tick_at_frame(studio.playhead_frame), 15360);
    assert_eq!(
        studio.project, before,
        "hide/show and clicks leave project data, loop and punch intact"
    );
    assert_eq!(studio.history.undo_len(), 0);

    // The same MARKERS key shows the row again.
    let output = h.settle(&mut studio);
    let toggle_pos = text_pos(&output, |text| text == "MARKERS").expect("MARKERS key");
    h.click(&mut studio, toggle_pos);
    assert!(MarkerUiState::load(&h.ctx).show);
    let shown = h.settle(&mut studio);
    let texts: Vec<String> = shape_texts(&shown)
        .into_iter()
        .map(|(text, _)| text)
        .collect();
    assert!(texts.iter().any(|text| text == "Climb"), "{texts:?}");
    assert_eq!(
        h.lane().top(),
        lane.top(),
        "showing restores the exact strip geometry"
    );
    assert_eq!(h.lane().height(), lane.height());
    let shown_track_top = h
        .ctx
        .read_response(egui::Id::new(("arrangement_track_head", track_id)))
        .expect("track head after show")
        .rect
        .top();
    assert!((shown_track_top - track_top).abs() < 0.01);
    assert_eq!(studio.project, before);
    // Second hide/show cycle mutates nothing.
    h.click(&mut studio, toggle_pos);
    let output = h.settle(&mut studio);
    let toggle_pos = text_pos(&output, |text| text == "MARKERS").expect("MARKERS key");
    assert!(!MarkerUiState::load(&h.ctx).show);
    h.click(&mut studio, toggle_pos);
    assert!(MarkerUiState::load(&h.ctx).show);
    assert_eq!(studio.project, before);
    assert_eq!(studio.history.undo_len(), 0);
}

#[test]
fn long_unicode_label_paints_truncation_shows_full_name_and_hits_visible_text() {
    let h = Harness::new();
    let long = "長い名前のセクション — イントロダクションと展開";
    let lane_fixture = marker_studio(vec![marker(1, 15360, long)]);
    let lane_rect = Rect::from_min_max(Pos2::new(226.0, 50.0), Pos2::new(460.0, 72.0));
    let measure = |text: &str| text.chars().count() as f32 * 6.0;
    let entries = layout_marker_strip(
        &lane_fixture.project.markers,
        lane_rect,
        226.0,
        8.0,
        None,
        &measure,
    );
    assert!(entries[0].label.ends_with('…'));
    let mut studio = marker_studio(vec![
        marker(1, 15360, long),
        marker(2, 15360 + 12 * 960, "Next"),
    ]);
    studio.zoom = 8.0;
    reset_history(&mut studio);
    let output = h.settle(&mut studio);
    let texts = shape_texts(&output);
    let (truncated, rect) = texts
        .iter()
        .find(|(text, _)| text.ends_with('…'))
        .cloned()
        .expect("truncated label painted");
    assert!(long.starts_with(truncated.trim_end_matches('…')));
    // Hover shows the full Unicode name in a callout.
    h.frame_dt(
        &mut studio,
        vec![egui::Event::PointerMoved(rect.center())],
        egui::Modifiers::NONE,
        0.1,
        true,
    );
    let hovered = h.frame_dt(
        &mut studio,
        vec![egui::Event::PointerMoved(rect.center())],
        egui::Modifiers::NONE,
        0.1,
        true,
    );
    let texts = shape_texts(&hovered);
    assert!(
        texts.iter().any(|(text, _)| text.contains(long)),
        "full name callout missing: {texts:?}"
    );

    // Beginning, middle and end of the visible label all jump.
    for pos in [
        Pos2::new(rect.left() + 1.0, rect.center().y),
        rect.center(),
        Pos2::new(rect.right() - 1.0, rect.center().y),
    ] {
        studio.playhead_frame = 0;
        h.click(&mut studio, pos);
        assert_eq!(
            studio.tick_at_frame(studio.playhead_frame),
            15360,
            "hit at {pos:?}"
        );
        // Focus keeps the full name readable after the pointer leaves.
        let away = h.frame_dt(
            &mut studio,
            vec![egui::Event::PointerMoved(Pos2::new(1080.0, 520.0))],
            egui::Modifiers::NONE,
            0.1,
            true,
        );
        let focused = shape_texts(&away);
        assert!(
            focused.iter().any(|(text, _)| text.contains(long)),
            "focused full name callout missing: {focused:?}"
        );
    }
    // Nearby empty marker lane space (before the flag/label) does not jump.
    studio.playhead_frame = 0;
    let lane = h.lane();
    h.click(&mut studio, Pos2::new(lane.left() + 4.0, lane.center().y));
    assert_eq!(studio.playhead_frame, 0);
    commit_history(&mut studio);
    assert_eq!(
        studio.history.undo_len(),
        0,
        "viewing and hovering never edit"
    );
}

#[test]
fn nine_markers_render_in_order_and_zoom_changes_reveal_full_labels() {
    let h = Harness::new();
    let mut studio = marker_studio(nine_markers());
    studio.zoom = 8.0;
    h.settle(&mut studio);
    let output = h.settle(&mut studio);
    let texts: Vec<String> = shape_texts(&output)
        .into_iter()
        .map(|(text, _)| text)
        .collect();
    for name in ["Spark", "Climb", "Ignition", "Switch", "Air", "Break"] {
        assert!(
            texts.iter().any(|text| text == name),
            "missing {name}: {texts:?}"
        );
    }
    // Zoom changes preserve ordering and full labels when there is room.
    studio.zoom = 16.0;
    let output = h.settle(&mut studio);
    let texts: Vec<String> = shape_texts(&output)
        .into_iter()
        .map(|(text, _)| text)
        .collect();
    assert!(texts.iter().any(|text| text == "Climb"), "{texts:?}");
    // Crowded markers truncate instead of overlapping; the list keeps full names.
    let mut crowded = marker_studio(
        (0..8_i64)
            .map(|index| marker(900 + u64::try_from(index).unwrap(), index * 480, "Verse"))
            .collect(),
    );
    crowded.zoom = 8.0;
    let h2 = Harness::new();
    let output = h2.settle(&mut crowded);
    let texts: Vec<String> = shape_texts(&output)
        .into_iter()
        .map(|(text, _)| text)
        .collect();
    assert!(
        texts.iter().filter(|text| *text == "Verse").count() < 8,
        "crowded labels must truncate or hide: {texts:?}"
    );
}

#[test]
fn horizontal_scroll_keeps_ruler_control_and_marker_hits_aligned() {
    let h = Harness::new();
    let mut studio = marker_studio(nine_markers());
    studio.zoom = 8.0;
    h.settle(&mut studio);
    let before = h.settle(&mut studio);
    let before_texts = shape_texts(&before);
    let toggle_before = before_texts
        .iter()
        .find(|(text, _)| text == "MARKERS")
        .map(|(_, rect)| rect.center())
        .expect("MARKERS key visible before scroll");
    studio.pending_arrange_scroll = Some(180.0);
    h.settle(&mut studio);
    let output = h.settle(&mut studio);
    let texts = shape_texts(&output);
    let toggle_after = texts
        .iter()
        .find(|(text, _)| text == "MARKERS")
        .map(|(_, rect)| rect.center())
        .expect("MARKERS key stays reachable after scroll");
    assert!(
        (toggle_after.x - toggle_before.x).abs() < 0.01,
        "ruler control stays in place while scrolling: {toggle_before:?} -> {toggle_after:?}"
    );
    assert!((toggle_after.y - toggle_before.y).abs() < 0.01);
    let (name, rect) = texts
        .iter()
        .find(|(text, _)| text == "Ignition")
        .cloned()
        .expect("a scrolled marker label is painted");
    assert_eq!(name, "Ignition");
    let tick = 30720;
    let before_frame = studio.playhead_frame;
    h.click(&mut studio, rect.center());
    assert_ne!(
        studio.playhead_frame, before_frame,
        "click after scroll jumps"
    );
    assert_eq!(studio.tick_at_frame(studio.playhead_frame), tick);
    assert_eq!(MarkerUiState::load(&h.ctx).selected, Some(702));
}

#[test]
fn hide_show_keeps_ruler_punch_loop_and_clips_aligned() {
    let h = Harness::new();
    let mut studio = marker_studio(nine_markers());
    studio.zoom = 56.0;
    studio.project.arrangement_loop = Some(daw_core::ArrangementLoop {
        start: MusicalTime::from_ticks(0),
        end: MusicalTime::from_ticks(7680),
        enabled: true,
    });
    studio.project.punch_range = Some(daw_core::ArrangementLoop {
        start: MusicalTime::from_ticks(3840),
        end: MusicalTime::from_ticks(7680),
        enabled: true,
    });
    reset_history(&mut studio);
    let output = h.settle(&mut studio);
    let toggle_pos = text_pos(&output, |text| text == "MARKERS").expect("MARKERS key");
    let loop_zone = h
        .ctx
        .read_response(egui::Id::new("arrangement_loop_zone"))
        .expect("loop zone")
        .rect;
    let punch_zone = h
        .ctx
        .read_response(egui::Id::new("arrangement_punch_zone"))
        .expect("punch zone")
        .rect;
    let clip_id = studio.project.tracks[0].clips[0].id;
    let clip_rect = h
        .ctx
        .read_response(egui::Id::new(("slate-clip", clip_id)))
        .expect("clip response")
        .rect;
    let lane = h.lane();
    let bar_y = shape_texts(&output)
        .into_iter()
        .find(|(text, _)| text == "04")
        .map(|(_, rect)| rect.center().y)
        .expect("ruler bar 04");
    let before = studio.project.clone();
    h.click(&mut studio, toggle_pos);
    assert!(!MarkerUiState::load(&h.ctx).show);
    let hidden = h.settle(&mut studio);
    assert_eq!(
        h.ctx
            .read_response(egui::Id::new("arrangement_loop_zone"))
            .expect("loop zone")
            .rect,
        loop_zone,
        "punch/loop handles do not move when marker row hides"
    );
    assert_eq!(
        h.ctx
            .read_response(egui::Id::new("arrangement_punch_zone"))
            .expect("punch zone")
            .rect,
        punch_zone
    );
    let hidden_bar_y = shape_texts(&hidden)
        .into_iter()
        .find(|(text, _)| text == "04")
        .map(|(_, rect)| rect.center().y)
        .expect("ruler bar 04 hidden");
    assert!((hidden_bar_y - bar_y).abs() < 0.01, "ruler stays in place");
    let hidden_clip = h
        .ctx
        .read_response(egui::Id::new(("slate-clip", clip_id)))
        .expect("clip after hide")
        .rect;
    assert!(
        (clip_rect.top() - hidden_clip.top() - MARKER_STRIP_H).abs() < 0.01,
        "clips shift up with the reclaimed row"
    );
    assert_eq!(
        (clip_rect.left(), clip_rect.width(), clip_rect.height()),
        (
            hidden_clip.left(),
            hidden_clip.width(),
            hidden_clip.height()
        )
    );
    assert_eq!(
        studio.project, before,
        "loop, punch and clips are untouched"
    );
    assert!(
        h.ctx
            .read_response(egui::Id::new("arrangement_markers"))
            .is_none()
    );
    assert_eq!(studio.history.undo_len(), 0);
    let _ = lane;
}

#[test]
fn read_only_ui_jumps_and_hides_but_refuses_add_rename_and_drag() {
    let h = Harness::new();
    let mut studio = marker_studio(vec![marker(1, 3840, "Verse")]);
    studio.zoom = 56.0;
    studio.next_id = 100;
    studio.read_only = Some("Opened read-only".into());
    reset_history(&mut studio);
    h.settle(&mut studio);
    let lane = h.lane();
    let label = Pos2::new(
        marker_x_in_lane(lane, &studio, 3840) + 22.0,
        lane.center().y,
    );
    h.click(&mut studio, label);
    assert_eq!(
        studio.tick_at_frame(studio.playhead_frame),
        3840,
        "jumping works read-only"
    );
    let frozen = studio.project.markers.clone();
    studio.playhead_frame = 0;
    h.double_click(&mut studio, label);
    assert!(studio.marker_rename.is_none(), "read-only cannot rename");
    assert!(studio.error.as_deref().unwrap_or("").contains("read-only"));
    // Drag attempt does not move the marker.
    let start = Pos2::new(marker_x_in_lane(lane, &studio, 3840) + 3.0, lane.center().y);
    let end = Pos2::new(marker_x_in_lane(lane, &studio, 8 * 3840), lane.center().y);
    h.frame_dt(
        &mut studio,
        vec![egui::Event::PointerMoved(start)],
        egui::Modifiers::NONE,
        0.05,
        true,
    );
    h.frame_dt(
        &mut studio,
        vec![Harness::pointer(start, true)],
        egui::Modifiers::NONE,
        0.05,
        true,
    );
    h.frame_dt(
        &mut studio,
        vec![egui::Event::PointerMoved(end)],
        egui::Modifiers::NONE,
        0.05,
        true,
    );
    h.frame_dt(
        &mut studio,
        vec![Harness::pointer(end, false)],
        egui::Modifiers::NONE,
        0.05,
        true,
    );
    let output = h.settle(&mut studio);
    assert_eq!(studio.project.markers, frozen);
    // Disabled + ADD key does nothing.
    let add = text_pos(&output, |text| text == "+ ADD").expect("+ ADD key");
    h.click(&mut studio, add);
    assert_eq!(studio.project.markers, frozen);
    // Hide/show still works with no project mutation or history step.
    let output = h.settle(&mut studio);
    let toggle = text_pos(&output, |text| text == "MARKERS").expect("MARKERS key");
    h.click(&mut studio, toggle);
    assert!(!MarkerUiState::load(&h.ctx).show);
    let output = h.settle(&mut studio);
    let toggle = text_pos(&output, |text| text == "MARKERS").expect("MARKERS key");
    h.click(&mut studio, toggle);
    assert!(MarkerUiState::load(&h.ctx).show);
    assert_eq!(studio.project.markers, frozen);
    assert_eq!(studio.history.undo_len(), 0);
}

#[test]
fn unfocused_hidden_or_clip_focus_never_mutates_selected_marker() {
    let h = Harness::new();
    let mut studio = marker_studio(vec![marker(1, 3840, "Verse"), marker(2, 15360, "Chorus")]);
    studio.zoom = 56.0;
    studio.grid = ArrangeGrid::Bar;
    studio.snap = true;
    reset_history(&mut studio);
    h.settle(&mut studio);
    let lane = h.lane();
    let label = Pos2::new(
        marker_x_in_lane(lane, &studio, 3840) + 22.0,
        lane.center().y,
    );
    h.click(&mut studio, label);
    assert_eq!(MarkerUiState::load(&h.ctx).selected, Some(1));
    assert_eq!(MarkerUiState::load(&h.ctx).focused, Some(1));
    let frozen = studio.project.markers.clone();
    let none = egui::Modifiers::NONE;
    let ctrl = egui::Modifiers {
        ctrl: true,
        command: true,
        ..Default::default()
    };

    // Hiding the lane must end marker keyboard ownership.
    h.frame(
        &mut studio,
        vec![Harness::key_event(egui::Key::F6, none)],
        none,
    );
    assert!(!MarkerUiState::load(&h.ctx).show);
    assert_eq!(MarkerUiState::load(&h.ctx).focused, None);
    for key in [
        egui::Key::ArrowRight,
        egui::Key::ArrowLeft,
        egui::Key::Delete,
    ] {
        let (_, kept) =
            h.frame_probe_key(&mut studio, vec![Harness::key_event(key, ctrl)], ctrl, key);
        assert!(kept, "unfocused hidden marker must not consume {key:?}");
    }
    let (_, kept) = h.frame_probe_key(
        &mut studio,
        vec![Harness::key_event(egui::Key::F2, none)],
        none,
        egui::Key::F2,
    );
    assert!(kept, "unfocused hidden marker must not consume F2");
    h.settle(&mut studio);
    assert_eq!(
        studio.project.markers, frozen,
        "hidden lane must not edit a marker"
    );
    assert!(studio.marker_rename.is_none());

    // Showing the lane again does not restore stale focus without a new interaction.
    h.frame(
        &mut studio,
        vec![Harness::key_event(egui::Key::F6, none)],
        none,
    );
    assert!(MarkerUiState::load(&h.ctx).show);
    assert_eq!(MarkerUiState::load(&h.ctx).focused, None);
    h.settle(&mut studio);
    for key in [
        egui::Key::ArrowRight,
        egui::Key::ArrowLeft,
        egui::Key::Delete,
    ] {
        let (_, kept) =
            h.frame_probe_key(&mut studio, vec![Harness::key_event(key, ctrl)], ctrl, key);
        assert!(
            kept,
            "shown lane must not consume {key:?} without new focus"
        );
    }
    h.settle(&mut studio);
    assert_eq!(
        studio.project.markers, frozen,
        "shown lane must not use stale focus"
    );

    // A deliberate click after show restores explicit focus.
    h.click(&mut studio, label);
    assert_eq!(MarkerUiState::load(&h.ctx).focused, Some(1));

    // Clicking a clip transfers focus away from the marker lane.
    let clip_id = studio.project.tracks[0].clips[0].id;
    let clip_rect = h
        .ctx
        .read_response(egui::Id::new(("slate-clip", clip_id)))
        .expect("clip response")
        .rect;
    h.click(&mut studio, clip_rect.center());
    assert_eq!(studio.selected_clip, Some(clip_id));
    assert_eq!(MarkerUiState::load(&h.ctx).focused, None);
    assert_eq!(MarkerUiState::load(&h.ctx).selected, None);
    for key in [
        egui::Key::ArrowRight,
        egui::Key::ArrowLeft,
        egui::Key::Delete,
    ] {
        let (_, kept) =
            h.frame_probe_key(&mut studio, vec![Harness::key_event(key, ctrl)], ctrl, key);
        assert!(kept, "clip focus must not consume {key:?}");
    }
    let (_, kept) = h.frame_probe_key(
        &mut studio,
        vec![Harness::key_event(egui::Key::F2, none)],
        none,
        egui::Key::F2,
    );
    assert!(kept, "clip focus must not consume F2");
    h.settle(&mut studio);
    assert_eq!(
        studio.project.markers, frozen,
        "clip focus must not edit a marker"
    );
    assert!(studio.marker_rename.is_none());
    assert_eq!(studio.history.undo_len(), 0);
}

#[test]
fn marker_press_focuses_and_track_press_transfers_focus_without_consuming_keys() {
    let h = Harness::new();
    let mut studio = marker_studio(vec![marker(1, 3840, "Verse"), marker(2, 15360, "Chorus")]);
    studio.zoom = 56.0;
    studio.grid = ArrangeGrid::Bar;
    studio.snap = true;
    reset_history(&mut studio);
    h.settle(&mut studio);
    let lane = h.lane();
    let label = Pos2::new(
        marker_x_in_lane(lane, &studio, 3840) + 22.0,
        lane.center().y,
    );
    let none = egui::Modifiers::NONE;
    let ctrl = egui::Modifiers {
        ctrl: true,
        command: true,
        ..Default::default()
    };

    // Real press/release: the marker takes focus on press and keeps it on release.
    h.frame_dt(
        &mut studio,
        vec![egui::Event::PointerMoved(label)],
        none,
        0.05,
        true,
    );
    h.frame_dt(
        &mut studio,
        vec![Harness::pointer(label, true)],
        none,
        0.05,
        true,
    );
    let pressed = MarkerUiState::load(&h.ctx);
    assert_eq!(pressed.selected, Some(1));
    assert_eq!(pressed.focused, Some(1));
    h.frame_dt(
        &mut studio,
        vec![Harness::pointer(label, false)],
        none,
        0.05,
        true,
    );
    h.frame_dt(&mut studio, Vec::new(), none, 0.4, true);
    assert_eq!(MarkerUiState::load(&h.ctx).focused, Some(1));
    let (_, kept) = h.frame_probe_key(
        &mut studio,
        vec![Harness::key_event(egui::Key::ArrowRight, ctrl)],
        ctrl,
        egui::Key::ArrowRight,
    );
    assert!(!kept, "focused marker owns its consumed shortcut");
    assert_eq!(studio.project.markers[0].at.ticks(), 7680);
    commit_history(&mut studio);
    assert_eq!(studio.history.undo_len(), 1);
    let selection = studio.editor_selection();
    studio.history.undo(&mut studio.project, selection).unwrap();
    assert_eq!(studio.project.markers[0].at.ticks(), 3840);

    // A real press on the track header transfers ownership immediately.
    let track_id = studio.project.tracks[0].id;
    let head = h
        .ctx
        .read_response(egui::Id::new(("arrangement_track_head", track_id)))
        .expect("track head")
        .rect;
    let target = Pos2::new(head.left() + 70.0, head.top() + 19.0);
    h.frame_dt(
        &mut studio,
        vec![egui::Event::PointerMoved(target)],
        none,
        0.05,
        true,
    );
    h.frame_dt(
        &mut studio,
        vec![Harness::pointer(target, true)],
        none,
        0.05,
        true,
    );
    assert_eq!(MarkerUiState::load(&h.ctx).focused, None);
    assert_eq!(MarkerUiState::load(&h.ctx).selected, None);
    h.frame_dt(
        &mut studio,
        vec![Harness::pointer(target, false)],
        none,
        0.05,
        true,
    );
    h.frame_dt(&mut studio, Vec::new(), none, 0.4, true);
    assert_eq!(studio.selected_track, Some(track_id));
    assert_eq!(studio.edit_focus, EditFocus::Channel);
    let frozen = studio.project.markers.clone();
    let (_, kept) = h.frame_probe_key(
        &mut studio,
        vec![Harness::key_event(egui::Key::Delete, ctrl)],
        ctrl,
        egui::Key::Delete,
    );
    assert!(kept, "track press must release the marker shortcut");
    assert_eq!(
        studio.project.markers, frozen,
        "track focus must not delete a marker"
    );
    assert_eq!(studio.history.undo_len(), 0);
}

#[test]
fn rename_and_external_text_input_own_shortcuts_without_marker_mutation() {
    let h = Harness::new();
    let mut studio = marker_studio(vec![marker(1, 3840, "Verse")]);
    studio.zoom = 56.0;
    reset_history(&mut studio);
    h.settle(&mut studio);
    let lane = h.lane();
    let label = Pos2::new(
        marker_x_in_lane(lane, &studio, 3840) + 22.0,
        lane.center().y,
    );
    let none = egui::Modifiers::NONE;
    let ctrl = egui::Modifiers {
        ctrl: true,
        command: true,
        ..Default::default()
    };
    let frozen = studio.project.markers.clone();

    h.double_click(&mut studio, label);
    assert!(studio.marker_rename.is_some());
    assert_eq!(MarkerUiState::load(&h.ctx).focused, Some(1));
    // Field focus owns the keyboard; marker edits must not run underneath.
    h.frame_dt(&mut studio, Vec::new(), none, 0.1, true);
    for key in [
        egui::Key::ArrowRight,
        egui::Key::ArrowLeft,
        egui::Key::Delete,
    ] {
        h.frame_dt(
            &mut studio,
            vec![Harness::key_event(key, ctrl)],
            ctrl,
            0.1,
            true,
        );
    }
    h.frame_dt(
        &mut studio,
        vec![Harness::key_event(egui::Key::F2, none)],
        none,
        0.1,
        true,
    );
    h.settle(&mut studio);
    assert_eq!(studio.project.markers, frozen, "rename field owns its keys");
    assert!(
        studio.marker_rename.is_some(),
        "shortcut keys leave rename open"
    );
    h.frame_dt(
        &mut studio,
        vec![Harness::key_event(egui::Key::Escape, none)],
        none,
        0.1,
        true,
    );
    h.settle(&mut studio);
    assert!(studio.marker_rename.is_none());
    assert_eq!(MarkerUiState::load(&h.ctx).focused, Some(1));
    assert_eq!(studio.project.markers, frozen);

    // A normal text field elsewhere takes keyboard ownership and clears marker focus.
    let mut draft = "keep".to_string();
    let field_id = egui::Id::new("marker_focus_probe_text");
    h.frame_with_text(&mut studio, &mut draft, field_id, Vec::new(), none);
    h.frame_with_text(&mut studio, &mut draft, field_id, Vec::new(), none);
    assert!(
        h.ctx.wants_keyboard_input(),
        "probe text field owns the keyboard"
    );
    assert_eq!(MarkerUiState::load(&h.ctx).focused, None);
    assert_eq!(MarkerUiState::load(&h.ctx).selected, None);
    for key in [
        egui::Key::ArrowRight,
        egui::Key::ArrowLeft,
        egui::Key::Delete,
    ] {
        h.frame_with_text(
            &mut studio,
            &mut draft,
            field_id,
            vec![Harness::key_event(key, ctrl)],
            ctrl,
        );
    }
    h.frame_with_text(
        &mut studio,
        &mut draft,
        field_id,
        vec![Harness::key_event(egui::Key::F2, none)],
        none,
    );
    h.frame_with_text(&mut studio, &mut draft, field_id, Vec::new(), none);
    assert_eq!(
        studio.project.markers, frozen,
        "text field focus never edits markers"
    );
    assert!(studio.marker_rename.is_none());
    assert_eq!(studio.history.undo_len(), 0);
}

#[test]
fn project_switch_clears_marker_focus_and_reused_ids_never_use_stale_focus() {
    let h = Harness::new();
    let mut studio = marker_studio(vec![marker(1, 3840, "Verse"), marker(2, 15360, "Chorus")]);
    studio.zoom = 56.0;
    studio.grid = ArrangeGrid::Bar;
    studio.snap = true;
    reset_history(&mut studio);
    h.settle(&mut studio);
    let lane = h.lane();
    let label = Pos2::new(
        marker_x_in_lane(lane, &studio, 3840) + 22.0,
        lane.center().y,
    );
    h.click(&mut studio, label);
    assert_eq!(MarkerUiState::load(&h.ctx).focused, Some(1));

    let mut replacement = Project::new("Other Song", Tempo::default());
    replacement.markers = vec![
        marker(1, 3840, "Other Verse"),
        marker(2, 15360, "Other Chorus"),
    ];
    studio.install_project_at(None, replacement, HashMap::new(), vec![]);
    let fresh = studio.project.markers.clone();
    h.settle(&mut studio);
    let state = MarkerUiState::load(&h.ctx);
    assert_eq!(state.selected, None);
    assert_eq!(state.focused, None);
    let none = egui::Modifiers::NONE;
    let ctrl = egui::Modifiers {
        ctrl: true,
        command: true,
        ..Default::default()
    };
    for key in [
        egui::Key::ArrowRight,
        egui::Key::ArrowLeft,
        egui::Key::Delete,
    ] {
        let (_, kept) =
            h.frame_probe_key(&mut studio, vec![Harness::key_event(key, ctrl)], ctrl, key);
        assert!(
            kept,
            "project switch must not consume {key:?} without focus"
        );
    }
    h.frame_probe_key(
        &mut studio,
        vec![Harness::key_event(egui::Key::F2, none)],
        none,
        egui::Key::F2,
    );
    h.settle(&mut studio);
    assert_eq!(
        studio.project.markers, fresh,
        "reused marker IDs stay untouched"
    );
    assert!(studio.marker_rename.is_none());

    // Deliberate marker interaction in the replacement project works once.
    let lane = h.lane();
    let label = Pos2::new(
        marker_x_in_lane(lane, &studio, 3840) + 22.0,
        lane.center().y,
    );
    h.click(&mut studio, label);
    assert_eq!(MarkerUiState::load(&h.ctx).focused, Some(1));
    h.frame(
        &mut studio,
        vec![Harness::key_event(egui::Key::ArrowRight, ctrl)],
        ctrl,
    );
    assert_eq!(studio.project.markers[0].at.ticks(), 7680);
    assert_eq!(studio.project.markers[1].at.ticks(), 15360);
    assert_eq!(MarkerUiState::load(&h.ctx).focused, Some(1));
    commit_history(&mut studio);
    let selection = studio.editor_selection();
    studio.history.undo(&mut studio.project, selection).unwrap();
    assert_eq!(studio.project.markers[0].at.ticks(), 3840);
}

#[test]
fn new_project_never_seeds_afterburn_labels_and_history_label_is_markers() {
    let studio = Studio::with_sample_rate(48_000);
    assert!(studio.project.markers.is_empty());
    let mut project = Project::new("Blank", Tempo::from_bpm(120.0).unwrap());
    project.markers = nine_markers();
    let snapshot = daw_core::ProjectSnapshot::new(&project);
    let mut edited = project.clone();
    edited.markers[0].name = "Start".into();
    let label = snapshot.change_label(&daw_core::ProjectSnapshot::new(&edited));
    assert_eq!(label, "Edit markers");
}

/// A highlighted marker is what Delete and Backspace remove, never the clip
/// or the channel that was selected before it.
#[test]
fn delete_and_backspace_remove_the_highlighted_marker_and_nothing_behind_it() {
    let none = egui::Modifiers::NONE;
    for key in [egui::Key::Delete, egui::Key::Backspace] {
        for behind_is_a_channel in [false, true] {
            for from_list in [false, true] {
                let h = Harness::new();
                let mut studio =
                    marker_studio(vec![marker(10, 3840, "Verse"), marker(11, 7680, "Hook")]);
                studio.set_delete_warnings(false);
                studio.zoom = 56.0;
                let track = studio.project.tracks[0].id;
                let clip = studio.project.tracks[0].clips.first().map(|clip| clip.id);
                if behind_is_a_channel {
                    studio.click_track_header(track, false);
                } else if let Some(clip) = clip {
                    studio.select_arrangement_clip(track, clip, false, false);
                }
                reset_history(&mut studio);
                h.settle(&mut studio);
                if from_list {
                    h.frame(
                        &mut studio,
                        vec![Harness::key_event(egui::Key::F4, none)],
                        none,
                    );
                    h.settle(&mut studio);
                    let list = h.settle(&mut studio);
                    let row = text_pos(&list, |text| {
                        text.starts_with("02") && text.contains("Hook")
                    })
                    .expect("the list row");
                    h.click(&mut studio, row);
                } else {
                    let lane = h.lane();
                    let x = marker_x_in_lane(lane, &studio, 7680) + 3.0;
                    h.click(&mut studio, Pos2::new(x, lane.center().y));
                }
                let before = studio.project.clone();
                h.frame(&mut studio, vec![Harness::key_event(key, none)], none);
                let left: Vec<_> = studio.project.markers.iter().map(|m| m.id).collect();
                assert_eq!(left, [10], "{key:?}, list {from_list}");
                assert!(studio.project.tracks == before.tracks);
                studio.history_step(false);
                assert!(studio.project == before, "one undo brings it back");
            }
        }
    }
}
