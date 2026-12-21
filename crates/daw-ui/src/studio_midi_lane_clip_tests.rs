// SPDX-License-Identifier: GPL-3.0-or-later
// UX19-02 focused tests for empty MIDI lane creation gestures.

#[cfg(test)]
mod midi_lane_clip_tests {
    use super::*;

    fn lane_studio(tag: &str, meter: TimeSignature) -> Studio {
        let root =
            std::env::temp_dir().join(format!("rusty-midi-lane-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let mut studio = Studio::with_project(48_000, Studio::empty_project());
        studio.state_root = Some(root);
        studio.view = View::Arrangement;
        studio.project.time_signature = meter;
        studio.project.meter_changes.clear();
        studio
            .project
            .tracks
            .push(Track::new(1, "Keys", TrackKind::Midi));
        studio.selected_track = Some(1);
        studio.zoom = 56.0;
        studio.grid = ArrangeGrid::Quarter;
        studio.arrange_grid_mode = EditorGridMode::Fixed;
        studio.snap = true;
        studio.next_id = 2;
        studio.history = ProjectHistory::new(&studio.project);
        studio
    }

    fn frame_modifiers(events: &[egui::Event]) -> egui::Modifiers {
        events
            .iter()
            .rev()
            .find_map(|event| match event {
                egui::Event::Key { modifiers, .. }
                | egui::Event::PointerButton { modifiers, .. } => Some(*modifiers),
                _ => None,
            })
            .unwrap_or_default()
    }

    fn timed_frame(
        ctx: &egui::Context,
        studio: &mut Studio,
        events: Vec<egui::Event>,
        time: f64,
    ) -> egui::FullOutput {
        let modifiers = frame_modifiers(&events);
        ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1100.0, 760.0))),
                time: Some(time),
                modifiers,
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| studio.studio_arrangement(ui));
            },
        )
    }

    fn button(pos: Pos2, pressed: bool, modifiers: egui::Modifiers) -> egui::Event {
        egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers,
        }
    }

    fn secondary_button(pos: Pos2, pressed: bool) -> egui::Event {
        egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Secondary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        }
    }

    fn key_event(key: egui::Key, pressed: bool, modifiers: egui::Modifiers) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers,
        }
    }

    fn lane_rect(ctx: &egui::Context, track: u64) -> Rect {
        ctx.read_response(egui::Id::new(("arrangement_track_lane", track)))
            .unwrap()
            .rect
    }

    fn lane_click(
        ctx: &egui::Context,
        studio: &mut Studio,
        pos: Pos2,
        press_time: f64,
        release_time: f64,
        release_modifiers: egui::Modifiers,
    ) {
        timed_frame(
            ctx,
            studio,
            vec![
                egui::Event::PointerMoved(pos),
                button(pos, true, egui::Modifiers::NONE),
            ],
            press_time,
        );
        timed_frame(
            ctx,
            studio,
            vec![button(pos, false, release_modifiers)],
            release_time,
        );
    }

    fn double_click_lane(
        ctx: &egui::Context,
        studio: &mut Studio,
        pos: Pos2,
        first_press: f64,
        first_release: f64,
        second_press: f64,
        second_release: f64,
    ) {
        timed_frame(ctx, studio, vec![], first_press - 0.05);
        lane_click(
            ctx,
            studio,
            pos,
            first_press,
            first_release,
            egui::Modifiers::NONE,
        );
        lane_click(
            ctx,
            studio,
            pos,
            second_press,
            second_release,
            egui::Modifiers::NONE,
        );
    }

    fn output_text(output: &egui::FullOutput) -> Vec<String> {
        output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::epaint::Shape::Text(text) => Some(text.galley.text().to_owned()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn double_click_window_threshold_and_tremor_boundaries() {
        // 298 ms between releases: one clip and no seek.
        let ctx = eg_test_context();
        let mut studio = lane_studio("threshold-in", TimeSignature::default());
        timed_frame(&ctx, &mut studio, vec![], 0.0);
        let lane = lane_rect(&ctx, 1);
        let pos = Pos2::new(lane.left() + 120.0, lane.center().y);
        double_click_lane(&ctx, &mut studio, pos, 0.10, 0.15, 0.44, 0.448);
        let clips = &studio.project.tracks[0].clips;
        assert_eq!(clips.len(), 1, "298 ms double click creates one clip");
        assert_eq!(studio.selected_clip, Some(clips[0].id));
        assert_eq!(studio.playhead_frame, 0);
        assert!(studio.pending_empty_lane_seek.is_none());
        assert_eq!(studio.arrangement_seek_revision, 0);

        // 301 ms between releases: no clip; the single click seeks once.
        let ctx = eg_test_context();
        let mut studio = lane_studio("threshold-out", TimeSignature::default());
        timed_frame(&ctx, &mut studio, vec![], 0.0);
        let lane = lane_rect(&ctx, 1);
        let pos = Pos2::new(lane.left() + 120.0, lane.center().y);
        lane_click(&ctx, &mut studio, pos, 0.10, 0.15, egui::Modifiers::NONE);
        assert!(studio.pending_empty_lane_seek.is_some());
        timed_frame(&ctx, &mut studio, vec![], 0.449);
        assert_eq!(studio.playhead_frame, 0, "not expired at 299 ms");
        // Second click just past the window still must not create a clip.
        lane_click(&ctx, &mut studio, pos, 0.44, 0.451, egui::Modifiers::NONE);
        assert!(studio.project.tracks[0].clips.is_empty());
        timed_frame(&ctx, &mut studio, vec![], 0.90);
        assert!(studio.project.tracks[0].clips.is_empty());
        assert!(
            studio.playhead_frame > 0,
            "the click seeks after the window"
        );
        let once = studio.playhead_frame;
        timed_frame(&ctx, &mut studio, vec![], 1.20);
        assert_eq!(studio.playhead_frame, once, "only one seek is emitted");
        assert!(studio.pending_empty_lane_seek.is_none());

        // Slight tremor (4.5 px) stays a double click.
        let ctx = eg_test_context();
        let mut studio = lane_studio("tremor-in", TimeSignature::default());
        timed_frame(&ctx, &mut studio, vec![], 0.0);
        let lane = lane_rect(&ctx, 1);
        let pos = Pos2::new(lane.left() + 120.0, lane.center().y);
        let tremor = pos + Vec2::new(4.0, 2.0);
        timed_frame(
            &ctx,
            &mut studio,
            vec![
                egui::Event::PointerMoved(pos),
                button(pos, true, egui::Modifiers::NONE),
            ],
            0.10,
        );
        timed_frame(
            &ctx,
            &mut studio,
            vec![egui::Event::PointerMoved(tremor)],
            0.12,
        );
        timed_frame(
            &ctx,
            &mut studio,
            vec![button(tremor, false, egui::Modifiers::NONE)],
            0.15,
        );
        timed_frame(
            &ctx,
            &mut studio,
            vec![
                egui::Event::PointerMoved(tremor),
                button(tremor, true, egui::Modifiers::NONE),
            ],
            0.30,
        );
        timed_frame(
            &ctx,
            &mut studio,
            vec![button(tremor, false, egui::Modifiers::NONE)],
            0.34,
        );
        assert_eq!(
            studio.project.tracks[0].clips.len(),
            1,
            "4.5 px tremor creates"
        );

        // 7 px between click points is outside the same-spot tolerance.
        let ctx = eg_test_context();
        let mut studio = lane_studio("tremor-out", TimeSignature::default());
        timed_frame(&ctx, &mut studio, vec![], 0.0);
        let lane = lane_rect(&ctx, 1);
        let pos = Pos2::new(lane.left() + 120.0, lane.center().y);
        let far = pos + Vec2::new(7.0, 0.0);
        lane_click(&ctx, &mut studio, pos, 0.10, 0.15, egui::Modifiers::NONE);
        lane_click(&ctx, &mut studio, far, 0.30, 0.34, egui::Modifiers::NONE);
        assert!(
            studio.project.tracks[0].clips.is_empty(),
            "7 px apart is not a double click"
        );
        assert!(studio.pending_empty_lane_seek.is_some());
    }

    #[test]
    fn third_click_does_not_duplicate_and_creation_has_no_pending_seek() {
        let ctx = eg_test_context();
        let mut studio = lane_studio("third-click", TimeSignature::default());
        timed_frame(&ctx, &mut studio, vec![], 0.0);
        let lane = lane_rect(&ctx, 1);
        let pos = Pos2::new(lane.left() + 120.0, lane.center().y);
        double_click_lane(&ctx, &mut studio, pos, 0.10, 0.15, 0.20, 0.25);
        assert_eq!(studio.project.tracks[0].clips.len(), 1);
        let id = studio.selected_clip.unwrap();
        assert!(studio.pending_empty_lane_seek.is_none());
        lane_click(&ctx, &mut studio, pos, 0.28, 0.33, egui::Modifiers::NONE);
        timed_frame(&ctx, &mut studio, vec![], 0.90);
        assert_eq!(
            studio.project.tracks[0].clips.len(),
            1,
            "a third click never duplicates"
        );
        assert_eq!(studio.project.tracks[0].clips[0].id, id);
        assert_eq!(studio.selected_clip, Some(id));
        assert!(
            studio.pending_empty_lane_seek.is_none(),
            "no deferred seek remains"
        );
    }

    #[test]
    fn drag_creates_custom_span_with_snapped_preview_reverse_and_escape() {
        let ctx = eg_test_context();
        let mut studio = lane_studio("drag-span", TimeSignature::default());
        timed_frame(&ctx, &mut studio, vec![], 0.0);
        let lane = lane_rect(&ctx, 1);
        let y = lane.center().y;
        let start = Pos2::new(lane.left() + 224.0, y);
        let end = Pos2::new(lane.left() + 672.0, y);
        timed_frame(
            &ctx,
            &mut studio,
            vec![
                egui::Event::PointerMoved(start),
                button(start, true, egui::Modifiers::NONE),
            ],
            0.10,
        );
        // Several moves trigger egui drag detection and paint the live preview.
        let mid = start + (end - start) * 0.5;
        timed_frame(
            &ctx,
            &mut studio,
            vec![egui::Event::PointerMoved(mid)],
            0.12,
        );
        let preview = timed_frame(
            &ctx,
            &mut studio,
            vec![egui::Event::PointerMoved(end)],
            0.14,
        );
        assert!(midi_lane_drag_state(&ctx).is_some());
        assert!(
            studio.project.tracks[0].clips.is_empty(),
            "preview never edits the project"
        );
        let texts = output_text(&preview);
        assert!(
            texts.iter().any(|text| text == "bar 2 → bar 4 · 2 bars"),
            "preview must show snapped start, end and duration: {texts:?}"
        );
        timed_frame(
            &ctx,
            &mut studio,
            vec![button(end, false, egui::Modifiers::NONE)],
            0.18,
        );
        let clips = &studio.project.tracks[0].clips;
        assert_eq!(clips.len(), 1);
        assert_eq!(clips[0].start.ticks(), 4 * PPQ);
        assert_eq!(clips[0].duration.ticks(), 8 * PPQ);
        assert_eq!(studio.selected_clip, Some(clips[0].id));
        assert_eq!(studio.detail, Detail::Clip);
        assert!(studio.piano_keyboard_focus && studio.piano_note_owned);
        assert!(midi_lane_drag_state(&ctx).is_none());
        let selection = studio.editor_selection();
        studio
            .history
            .observe(&mut studio.project, selection, false);
        assert_eq!(studio.history.undo_len(), 1, "one drag is one undo step");
        let selection = studio.editor_selection();
        studio.history.undo(&mut studio.project, selection);
        assert!(studio.project.tracks[0].clips.is_empty());
        let selection = studio.editor_selection();
        studio.history.redo(&mut studio.project, selection);
        let restored = &studio.project.tracks[0].clips[0];
        assert_eq!(
            (restored.start.ticks(), restored.duration.ticks()),
            (4 * PPQ, 8 * PPQ)
        );

        // Reverse drag normalizes to the same range.
        let ctx = eg_test_context();
        let mut studio = lane_studio("drag-reverse", TimeSignature::default());
        timed_frame(&ctx, &mut studio, vec![], 0.0);
        let lane = lane_rect(&ctx, 1);
        let y = lane.center().y;
        let right = Pos2::new(lane.left() + 672.0, y);
        let left = Pos2::new(lane.left() + 224.0, y);
        timed_frame(
            &ctx,
            &mut studio,
            vec![
                egui::Event::PointerMoved(right),
                button(right, true, egui::Modifiers::NONE),
            ],
            0.10,
        );
        timed_frame(
            &ctx,
            &mut studio,
            vec![egui::Event::PointerMoved(left + Vec2::new(60.0, 0.0))],
            0.12,
        );
        let output = timed_frame(
            &ctx,
            &mut studio,
            vec![egui::Event::PointerMoved(left)],
            0.14,
        );
        assert!(
            output_text(&output)
                .iter()
                .any(|t| t == "bar 2 → bar 4 · 2 bars")
        );
        timed_frame(
            &ctx,
            &mut studio,
            vec![button(left, false, egui::Modifiers::NONE)],
            0.18,
        );
        let clip = &studio.project.tracks[0].clips[0];
        assert_eq!(
            (clip.start.ticks(), clip.duration.ticks()),
            (4 * PPQ, 8 * PPQ)
        );

        // Escape cancels a deliberate drag and leaves the project untouched.
        let ctx = eg_test_context();
        let mut studio = lane_studio("drag-escape", TimeSignature::default());
        timed_frame(&ctx, &mut studio, vec![], 0.0);
        let lane = lane_rect(&ctx, 1);
        let y = lane.center().y;
        let start = Pos2::new(lane.left() + 224.0, y);
        let end = Pos2::new(lane.left() + 672.0, y);
        timed_frame(
            &ctx,
            &mut studio,
            vec![
                egui::Event::PointerMoved(start),
                button(start, true, egui::Modifiers::NONE),
            ],
            0.10,
        );
        timed_frame(
            &ctx,
            &mut studio,
            vec![egui::Event::PointerMoved(end)],
            0.12,
        );
        timed_frame(
            &ctx,
            &mut studio,
            vec![key_event(egui::Key::Escape, true, egui::Modifiers::NONE)],
            0.14,
        );
        assert!(midi_lane_drag_state(&ctx).is_none());
        timed_frame(
            &ctx,
            &mut studio,
            vec![button(end, false, egui::Modifiers::NONE)],
            0.18,
        );
        assert!(studio.project.tracks[0].clips.is_empty());
        assert!(studio.error.is_none());

        // Zero-length snap is rejected with an explanation.
        let ctx = eg_test_context();
        let mut studio = lane_studio("drag-zero", TimeSignature::default());
        studio.grid = ArrangeGrid::Bar;
        studio.snap = true;
        timed_frame(&ctx, &mut studio, vec![], 0.0);
        let lane = lane_rect(&ctx, 1);
        let y = lane.center().y;
        let start = Pos2::new(lane.left() + 224.0, y);
        let tiny = start + Vec2::new(16.0, 0.0);
        timed_frame(
            &ctx,
            &mut studio,
            vec![
                egui::Event::PointerMoved(start),
                button(start, true, egui::Modifiers::NONE),
            ],
            0.10,
        );
        timed_frame(
            &ctx,
            &mut studio,
            vec![egui::Event::PointerMoved(tiny)],
            0.12,
        );
        timed_frame(
            &ctx,
            &mut studio,
            vec![button(tiny, false, egui::Modifiers::NONE)],
            0.18,
        );
        assert!(studio.project.tracks[0].clips.is_empty());
        assert!(
            studio
                .error
                .as_deref()
                .unwrap_or("")
                .contains("drag further"),
            "zero length must explain how to continue: {:?}",
            studio.error
        );
    }

    #[test]
    fn drag_marquee_and_clip_gestures_stay_distinct() {
        // Crossing rows falls back to the marquee and selects tracks.
        let ctx = eg_test_context();
        let mut studio = lane_studio("drag-band", TimeSignature::default());
        studio
            .project
            .tracks
            .push(Track::new(2, "Other", TrackKind::Midi));
        studio
            .project
            .tracks
            .push(Track::new(3, "Third", TrackKind::Midi));
        studio.project.tracks[1].clips.push(Clip {
            id: 50,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(4 * PPQ),
            kind: ClipKind::Midi(MidiClip::default()),
            scale_override: None,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
            groove: None,
            color: None,
        });
        timed_frame(&ctx, &mut studio, vec![], 0.0);
        let first = lane_rect(&ctx, 1);
        let third = lane_rect(&ctx, 3);
        let from = Pos2::new(first.left() + 800.0, first.center().y);
        let to = Pos2::new(first.left() + 700.0, third.center().y);
        timed_frame(
            &ctx,
            &mut studio,
            vec![
                egui::Event::PointerMoved(from),
                button(from, true, egui::Modifiers::NONE),
            ],
            0.10,
        );
        timed_frame(
            &ctx,
            &mut studio,
            vec![egui::Event::PointerMoved(from + Vec2::new(-40.0, 20.0))],
            0.12,
        );
        timed_frame(&ctx, &mut studio, vec![egui::Event::PointerMoved(to)], 0.14);
        timed_frame(
            &ctx,
            &mut studio,
            vec![button(to, false, egui::Modifiers::NONE)],
            0.18,
        );
        assert!(
            studio.project.tracks[0].clips.is_empty(),
            "cross-row drag is marquee, not clip"
        );
        assert!(studio.selected_tracks.contains(&1));
        assert!(studio.selected_tracks.contains(&3));

        // Shift-drag inside one MIDI lane is additive marquee selection.
        let ctx = eg_test_context();
        let mut studio = lane_studio("drag-shift-band", TimeSignature::default());
        timed_frame(&ctx, &mut studio, vec![], 0.0);
        let lane = lane_rect(&ctx, 1);
        let from = Pos2::new(lane.left() + 300.0, lane.center().y);
        let to = Pos2::new(lane.left() + 500.0, lane.center().y);
        let shift = egui::Modifiers::SHIFT;
        timed_frame(
            &ctx,
            &mut studio,
            vec![egui::Event::PointerMoved(from), button(from, true, shift)],
            0.10,
        );
        timed_frame(&ctx, &mut studio, vec![egui::Event::PointerMoved(to)], 0.12);
        timed_frame(&ctx, &mut studio, vec![button(to, false, shift)], 0.18);
        assert!(studio.project.tracks[0].clips.is_empty());
        assert!(studio.selected_tracks.contains(&1));

        // Dragging the body of an existing clip still moves it, never creates.
        let ctx = eg_test_context();
        let mut studio = lane_studio("drag-existing-clip", TimeSignature::default());
        studio.create_midi_clip_span(1, 2 * PPQ, 6 * PPQ);
        timed_frame(&ctx, &mut studio, vec![], 0.0);
        let clip_pos = ctx
            .read_response(egui::Id::new(("slate-clip", 2_u64)))
            .unwrap()
            .rect
            .center();
        let target = clip_pos + Vec2::new(56.0, 0.0);
        timed_frame(
            &ctx,
            &mut studio,
            vec![
                egui::Event::PointerMoved(clip_pos),
                button(clip_pos, true, egui::Modifiers::NONE),
            ],
            0.10,
        );
        timed_frame(
            &ctx,
            &mut studio,
            vec![egui::Event::PointerMoved(clip_pos + Vec2::new(20.0, 0.0))],
            0.12,
        );
        timed_frame(
            &ctx,
            &mut studio,
            vec![egui::Event::PointerMoved(target)],
            0.14,
        );
        timed_frame(
            &ctx,
            &mut studio,
            vec![button(target, false, egui::Modifiers::NONE)],
            0.18,
        );
        assert_eq!(studio.project.tracks[0].clips.len(), 1);
        assert_eq!(studio.project.tracks[0].clips[0].start.ticks(), 3 * PPQ);
    }

    #[test]
    fn menu_and_keyboard_create_through_the_validated_path() {
        // Right-click menu at the clicked location.
        let ctx = eg_test_context();
        let mut studio = lane_studio("menu-create", TimeSignature::default());
        timed_frame(&ctx, &mut studio, vec![], 0.0);
        let lane = lane_rect(&ctx, 1);
        let pos = Pos2::new(lane.left() + 224.0, lane.center().y);
        timed_frame(
            &ctx,
            &mut studio,
            vec![egui::Event::PointerMoved(pos), secondary_button(pos, true)],
            0.10,
        );
        timed_frame(&ctx, &mut studio, vec![secondary_button(pos, false)], 0.12);
        let output = timed_frame(&ctx, &mut studio, vec![], 0.16);
        let label = output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::epaint::Shape::Text(text)
                    if text.galley.text() == "create midi clip here" =>
                {
                    Some(text.pos + text.galley.size() * 0.5)
                }
                _ => None,
            })
            .expect("midi lane menu offers create midi clip here");
        timed_frame(
            &ctx,
            &mut studio,
            vec![
                egui::Event::PointerMoved(label),
                button(label, true, egui::Modifiers::NONE),
            ],
            0.20,
        );
        timed_frame(
            &ctx,
            &mut studio,
            vec![button(label, false, egui::Modifiers::NONE)],
            0.24,
        );
        let clips = &studio.project.tracks[0].clips;
        assert_eq!(clips.len(), 1);
        assert_eq!(clips[0].start.ticks(), 4 * PPQ);
        assert_eq!(clips[0].duration.ticks(), 4 * PPQ);
        assert_eq!(studio.selected_clip, Some(clips[0].id));
        let selection = studio.editor_selection();
        studio
            .history
            .observe(&mut studio.project, selection, false);
        assert_eq!(studio.history.undo_len(), 1);
        let selection = studio.editor_selection();
        studio.history.undo(&mut studio.project, selection);
        assert!(studio.project.tracks[0].clips.is_empty());
        let selection = studio.editor_selection();
        studio.history.redo(&mut studio.project, selection);
        assert_eq!(studio.project.tracks[0].clips[0].start.ticks(), 4 * PPQ);

        // Ctrl+I at the playhead works with computer MIDI typing enabled.
        let ctx = eg_test_context();
        let mut studio = lane_studio("keyboard-create", TimeSignature::default());
        studio.computer_keyboard = true;
        studio.playhead_frame = studio.tick_to_frame(2 * PPQ);
        studio.pending_empty_lane_seek = Some(PendingEmptyLaneSeek {
            frame: 1234,
            deadline: 99.0,
            track: 1,
            position: Pos2::ZERO,
        });
        timed_frame(&ctx, &mut studio, vec![], 0.0);
        timed_frame(
            &ctx,
            &mut studio,
            vec![key_event(egui::Key::I, true, egui::Modifiers::COMMAND)],
            0.05,
        );
        let clips = &studio.project.tracks[0].clips;
        assert_eq!(clips.len(), 1);
        assert_eq!(clips[0].start.ticks(), 2 * PPQ);
        assert_eq!(clips[0].duration.ticks(), 4 * PPQ);
        assert!(studio.pending_empty_lane_seek.is_none());
        assert_eq!(studio.playhead_frame, studio.tick_to_frame(2 * PPQ));

        // Wrong selected track explains the refusal.
        let ctx = eg_test_context();
        let mut studio = lane_studio("keyboard-wrong-track", TimeSignature::default());
        studio
            .project
            .tracks
            .push(Track::new(2, "Audio", TrackKind::Audio));
        studio.selected_track = Some(2);
        timed_frame(&ctx, &mut studio, vec![], 0.0);
        timed_frame(
            &ctx,
            &mut studio,
            vec![key_event(egui::Key::I, true, egui::Modifiers::COMMAND)],
            0.05,
        );
        assert!(studio.project.tracks[0].clips.is_empty());
        assert!(
            studio
                .error
                .as_deref()
                .unwrap_or("")
                .contains("select a midi track"),
            "{:?}",
            studio.error
        );
    }

    #[test]
    fn creation_preflight_explains_read_only_frozen_recording_limits_and_overlap() {
        // Read-only.
        let mut studio = lane_studio("preflight-ro", TimeSignature::default());
        studio.read_only = Some("newer".into());
        assert!(!studio.create_midi_clip_from_lane(1, 0.0));
        assert!(studio.error.as_deref().unwrap().contains("read-only"));
        assert!(!studio.create_midi_clip_span(1, 0, 4 * PPQ));
        assert!(studio.error.as_deref().unwrap().contains("read-only"));
        assert!(studio.project.tracks[0].clips.is_empty());

        // Frozen.
        let mut studio = lane_studio("preflight-frozen", TimeSignature::default());
        studio.project.tracks[0].frozen = Some(daw_core::FrozenRender {
            path: "frozen.wav".into(),
            frames: 48_000,
        });
        assert!(!studio.create_midi_clip_from_lane(1, 0.0));
        assert!(studio.error.as_deref().unwrap().contains("unfreeze"));
        assert!(!studio.create_midi_clip_span(1, 0, 4 * PPQ));
        assert!(studio.error.as_deref().unwrap().contains("unfreeze"));
        assert!(studio.project.tracks[0].clips.is_empty());

        // Recording.
        let mut studio = lane_studio("preflight-recording", TimeSignature::default());
        studio.midi_take = Some(MidiTake::new(1, 0, 48_000, daw_core::TempoMap::default()));
        assert!(!studio.create_midi_clip_from_lane(1, 0.0));
        assert!(
            studio
                .error
                .as_deref()
                .unwrap()
                .contains("stop the current take")
        );
        assert!(!studio.create_midi_clip_span(1, 0, 4 * PPQ));
        assert!(
            studio
                .error
                .as_deref()
                .unwrap()
                .contains("stop the current take")
        );
        assert!(studio.project.tracks[0].clips.is_empty());

        // Wrong track kind.
        let mut studio = lane_studio("preflight-wrong", TimeSignature::default());
        studio
            .project
            .tracks
            .push(Track::new(2, "Audio", TrackKind::Audio));
        assert!(!studio.create_midi_clip_from_lane(2, 0.0));
        assert!(studio.error.as_deref().unwrap().contains("midi lanes"));
        assert!(!studio.create_midi_clip_span(2, 0, 4 * PPQ));
        assert!(studio.error.as_deref().unwrap().contains("midi lanes"));
        assert!(!studio.create_midi_clip_span(99, 0, 4 * PPQ));
        assert!(
            studio
                .error
                .as_deref()
                .unwrap()
                .contains("no longer available")
        );

        // Exhausted ids.
        let mut studio = lane_studio("preflight-id", TimeSignature::default());
        studio.next_id = u64::MAX;
        assert!(!studio.create_midi_clip_span(1, 0, 4 * PPQ));
        assert!(studio.error.as_deref().unwrap().contains("no clip ids"));
        assert!(studio.project.tracks[0].clips.is_empty());

        // Maximum clip count.
        let mut studio = lane_studio("preflight-max", TimeSignature::default());
        for i in 0..MAX_CLIPS {
            studio.project.tracks[0].clips.push(Clip {
                id: 100 + i as u64,
                start: MusicalTime::ZERO,
                duration: MusicalTime::ZERO,
                kind: ClipKind::Midi(MidiClip::default()),
                scale_override: None,
                envelopes: Vec::new(),
                session_capture: None,
                take_id: None,
                groove: None,
                color: None,
            });
        }
        studio.next_id = 100_000;
        assert!(!studio.create_midi_clip_span(1, 0, PPQ));
        assert!(studio.error.as_deref().unwrap().contains("maximum"));
        assert_eq!(studio.project.tracks[0].clips.len(), MAX_CLIPS);

        // Overlap refusal names the conflict and the next free full bar, and
        // leaves existing clip content exactly as it was.
        let mut studio = lane_studio("preflight-overlap", TimeSignature::default());
        studio.project.tracks[0].clips.push(Clip {
            id: 7,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(4 * PPQ),
            kind: ClipKind::Midi(MidiClip::new(vec![MidiNote {
                expression: None,
                step: Default::default(),
                pitch: 60,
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
        });
        studio.next_id = 8;
        let before = studio.project.clone();
        assert!(!studio.create_midi_clip_span(1, PPQ, 5 * PPQ));
        let error = studio.error.as_deref().unwrap();
        assert!(error.contains("clip 7"), "{error}");
        assert!(error.contains("next free bar is bar 2"), "{error}");
        assert_eq!(studio.project, before);
        assert!(!studio.create_midi_clip_from_lane(1, 0.0));
        let error = studio.error.as_deref().unwrap();
        assert!(
            error.contains("clip 7") && error.contains("next free bar is bar 2"),
            "{error}"
        );
        assert_eq!(studio.project, before);
    }

    #[test]
    fn creation_reveals_a_collapsed_editor_and_a_useful_pitch_range() {
        let ctx = eg_test_context();
        let mut studio = lane_studio("reveal", TimeSignature::default());
        studio.detail = Detail::Channel;
        studio.detail_height = DETAIL_MIN_HEIGHT;
        studio.selected_clip = None;
        // Use the lane wrapper shared by double-click, menu and keyboard.
        assert!(studio.create_midi_clip_from_lane(1, 0.0));
        let clip = &studio.project.tracks[0].clips[0];
        assert!(matches!(clip.kind, ClipKind::Midi(_)));
        assert_eq!(studio.detail, Detail::Clip);
        assert_eq!(studio.displayed_detail(), Detail::Clip);
        assert_eq!(studio.detail_height, DETAIL_DEFAULT_HEIGHT);
        assert!(studio.piano_keyboard_focus);
        assert!(studio.piano_note_owned);
        assert_eq!(studio.edit_focus, EditFocus::Clips);
        assert!(studio.piano_scroll_clip.is_none());
        assert_eq!(studio.pending_piano_scroll, Some(0.0));

        // The Piano Roll paints keys around C4, not a blank collapsed strip.
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1100.0, 820.0))),
                ..Default::default()
            },
            |ctx| studio.detail_panel(ctx),
        );
        let texts = output_text(&output);
        assert!(
            texts.iter().any(|text| text == "C4"),
            "C4 key visible: {texts:?}"
        );
        assert!(
            texts.iter().any(|text| text == "B3" || text == "D4"),
            "neighbor keys visible: {texts:?}"
        );

        // A user-chosen non-collapsed height is preserved.
        let mut studio = lane_studio("reveal-kept", TimeSignature::default());
        studio.detail_height = 300.0;
        assert!(studio.create_midi_clip_from_lane(1, 0.0));
        assert_eq!(studio.detail_height, 300.0);

        // Missing instrument/unavailable output does not block creation.
        let mut studio = lane_studio("reveal-missing-instrument", TimeSignature::default());
        studio.project.tracks[0].instrument =
            Some(daw_core::BuiltinInstrument::new("missing.sf2", "Piano"));
        assert!(studio.create_midi_clip_from_lane(1, 0.0));
        assert_eq!(studio.project.tracks[0].clips.len(), 1);
    }

    #[test]
    fn drag_creation_respects_snap_meters_and_meter_changes() {
        for (meter, grid, start_x, drag_px, expected_start, expected_duration) in [
            (
                TimeSignature::new(4, 4).unwrap(),
                ArrangeGrid::Quarter,
                224.0,
                448.0,
                4 * PPQ,
                8 * PPQ,
            ),
            (
                TimeSignature::new(3, 4).unwrap(),
                ArrangeGrid::Quarter,
                168.0,
                336.0,
                3 * PPQ,
                6 * PPQ,
            ),
            (
                TimeSignature::new(7, 8).unwrap(),
                ArrangeGrid::Eighth,
                28.0,
                196.0,
                PPQ / 2,
                7 * PPQ / 2,
            ),
        ] {
            let ctx = eg_test_context();
            let mut studio = lane_studio("meters", meter);
            studio.grid = grid;
            timed_frame(&ctx, &mut studio, vec![], 0.0);
            let lane = lane_rect(&ctx, 1);
            let y = lane.center().y;
            let start = Pos2::new(lane.left() + start_x, y);
            let end = Pos2::new(start.x + drag_px, y);
            timed_frame(
                &ctx,
                &mut studio,
                vec![
                    egui::Event::PointerMoved(start),
                    button(start, true, egui::Modifiers::NONE),
                ],
                0.10,
            );
            timed_frame(
                &ctx,
                &mut studio,
                vec![egui::Event::PointerMoved(Pos2::new(
                    (start.x + end.x) * 0.5,
                    y,
                ))],
                0.12,
            );
            timed_frame(
                &ctx,
                &mut studio,
                vec![egui::Event::PointerMoved(end)],
                0.14,
            );
            timed_frame(
                &ctx,
                &mut studio,
                vec![button(end, false, egui::Modifiers::NONE)],
                0.18,
            );
            let clip = &studio.project.tracks[0].clips[0];
            assert_eq!(clip.start.ticks(), expected_start, "{meter:?}");
            assert_eq!(clip.duration.ticks(), expected_duration, "{meter:?}");
        }

        // A meter change at bar 2 changes the snapped one-bar start/length
        // and the preview label uses the local meter.
        let meters = vec![(1, TimeSignature::new(3, 4).unwrap())];
        let signature = TimeSignature::new(4, 4).unwrap();
        let bar_two = daw_core::meter::bar_start_tick(&meters, signature, 1);
        assert_eq!(bar_two, 4 * PPQ);
        assert!(
            midi_clip_range_label(&meters, signature, bar_two, bar_two + 3 * PPQ)
                .contains("bar 2 → bar 3 · 1 bar")
        );
        let mut studio = lane_studio("meter-change", signature);
        studio.project.meter_changes = meters;
        assert!(studio.create_midi_clip_span(1, bar_two, bar_two + 3 * PPQ));
        let clip = &studio.project.tracks[0].clips[0];
        assert_eq!(
            (clip.start.ticks(), clip.duration.ticks()),
            (4 * PPQ, 3 * PPQ)
        );

        // Snap off keeps the exact rounded ticks.
        let mut free = lane_studio("snap-off", TimeSignature::default());
        free.snap = false;
        assert!(free.create_midi_clip_span(1, 100, 500));
        let clip = &free.project.tracks[0].clips[0];
        assert_eq!((clip.start.ticks(), clip.duration.ticks()), (100, 400));
    }

    #[test]
    fn stale_drag_and_menu_cannot_target_another_project_or_lane() {
        // A drag started in one project is discarded after replacing the project.
        let ctx = eg_test_context();
        let mut studio = lane_studio("stale-drag", TimeSignature::default());
        timed_frame(&ctx, &mut studio, vec![], 0.0);
        let lane = lane_rect(&ctx, 1);
        let y = lane.center().y;
        let start = Pos2::new(lane.left() + 224.0, y);
        let end = Pos2::new(lane.left() + 672.0, y);
        timed_frame(
            &ctx,
            &mut studio,
            vec![
                egui::Event::PointerMoved(start),
                button(start, true, egui::Modifiers::NONE),
            ],
            0.10,
        );
        timed_frame(
            &ctx,
            &mut studio,
            vec![egui::Event::PointerMoved(end)],
            0.12,
        );
        assert!(midi_lane_drag_state(&ctx).is_some());
        // Swap to another project with the same track ID while the button is held.
        let mut replacement = Studio::empty_project();
        replacement
            .tracks
            .push(Track::new(1, "Other Keys", TrackKind::Midi));
        let mut new_studio = Studio::with_project(48_000, replacement);
        new_studio.view = View::Arrangement;
        new_studio.selected_track = Some(1);
        new_studio.zoom = 56.0;
        new_studio.grid = ArrangeGrid::Quarter;
        new_studio.arrange_grid_mode = EditorGridMode::Fixed;
        new_studio.snap = true;
        new_studio.next_id = 2;
        new_studio.history = ProjectHistory::new(&new_studio.project);
        timed_frame(
            &ctx,
            &mut new_studio,
            vec![egui::Event::PointerMoved(end)],
            0.16,
        );
        timed_frame(
            &ctx,
            &mut new_studio,
            vec![button(end, false, egui::Modifiers::NONE)],
            0.18,
        );
        assert!(new_studio.project.tracks[0].clips.is_empty());
        assert!(midi_lane_drag_state(&ctx).is_none());

        // Menu memory is keyed per lane; a second lane's menu creates there only.
        let ctx = eg_test_context();
        let mut studio = lane_studio("stale-menu", TimeSignature::default());
        studio
            .project
            .tracks
            .push(Track::new(2, "Other", TrackKind::Midi));
        studio.next_id = 3;
        timed_frame(&ctx, &mut studio, vec![], 0.0);
        let lane_one = lane_rect(&ctx, 1);
        let lane_two = lane_rect(&ctx, 2);
        let pos_one = Pos2::new(lane_one.left() + 224.0, lane_one.center().y);
        timed_frame(
            &ctx,
            &mut studio,
            vec![
                egui::Event::PointerMoved(pos_one),
                secondary_button(pos_one, true),
            ],
            0.10,
        );
        timed_frame(
            &ctx,
            &mut studio,
            vec![secondary_button(pos_one, false)],
            0.12,
        );
        timed_frame(
            &ctx,
            &mut studio,
            vec![key_event(egui::Key::Escape, true, egui::Modifiers::NONE)],
            0.16,
        );
        timed_frame(
            &ctx,
            &mut studio,
            vec![key_event(egui::Key::Escape, false, egui::Modifiers::NONE)],
            0.18,
        );
        let pos_two = Pos2::new(lane_two.left() + 448.0, lane_two.center().y);
        timed_frame(
            &ctx,
            &mut studio,
            vec![
                egui::Event::PointerMoved(pos_two),
                secondary_button(pos_two, true),
            ],
            0.20,
        );
        timed_frame(
            &ctx,
            &mut studio,
            vec![secondary_button(pos_two, false)],
            0.22,
        );
        let output = timed_frame(&ctx, &mut studio, vec![], 0.26);
        let label = output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::epaint::Shape::Text(text)
                    if text.galley.text() == "create midi clip here" =>
                {
                    Some(text.pos + text.galley.size() * 0.5)
                }
                _ => None,
            })
            .expect("menu open on second lane");
        timed_frame(
            &ctx,
            &mut studio,
            vec![
                egui::Event::PointerMoved(label),
                button(label, true, egui::Modifiers::NONE),
            ],
            0.30,
        );
        timed_frame(
            &ctx,
            &mut studio,
            vec![button(label, false, egui::Modifiers::NONE)],
            0.34,
        );
        assert!(
            studio.project.tracks[0].clips.is_empty(),
            "stale menu must not target lane one"
        );
        assert_eq!(studio.project.tracks[1].clips.len(), 1);
        assert_eq!(studio.project.tracks[1].clips[0].start.ticks(), 8 * PPQ);
        assert_eq!(studio.selected_track, Some(2));
    }

    #[test]
    fn created_clip_is_editable_saves_reopens_and_recreates_after_delete() {
        let ctx = eg_test_context();
        let mut studio = lane_studio("lifecycle", TimeSignature::default());
        timed_frame(&ctx, &mut studio, vec![], 0.0);
        let lane = lane_rect(&ctx, 1);
        let y = lane.center().y;
        let start = Pos2::new(lane.left() + 224.0, y);
        let end = Pos2::new(lane.left() + 672.0, y);
        timed_frame(
            &ctx,
            &mut studio,
            vec![
                egui::Event::PointerMoved(start),
                button(start, true, egui::Modifiers::NONE),
            ],
            0.10,
        );
        timed_frame(
            &ctx,
            &mut studio,
            vec![egui::Event::PointerMoved(end)],
            0.12,
        );
        timed_frame(
            &ctx,
            &mut studio,
            vec![button(end, false, egui::Modifiers::NONE)],
            0.18,
        );
        let clip = studio.project.tracks[0].clips[0].clone();
        let clip_id = clip.id;
        assert_eq!(
            (clip.start.ticks(), clip.duration.ticks()),
            (4 * PPQ, 8 * PPQ)
        );
        // Resize still works and enters notes.
        studio.apply_clip_trim(clip_id, ClipTrimEdge::Right, -PPQ);
        assert_eq!(studio.project.tracks[0].clips[0].duration.ticks(), 7 * PPQ);
        let scale = studio.piano_scale(&studio.project.tracks[0].clips[0]);
        for (pitch, tick) in [(60, 0), (64, 0), (67, 0), (62, PPQ)] {
            let clip_now = studio.project.tracks[0].clips[0].clone();
            let edit = studio.draw_or_stamp_note(&clip_now, scale, pitch, tick);
            let roll = studio.piano_roll(&clip_now);
            studio.apply_piano_edit(&roll, edit);
        }
        let ClipKind::Midi(midi) = &studio.project.tracks[0].clips[0].kind else {
            panic!("midi clip");
        };
        assert_eq!(midi.notes.len(), 4);
        let notes_before: Vec<_> = midi
            .notes
            .iter()
            .map(|note| (note.pitch, note.start.ticks(), note.duration.ticks()))
            .collect();
        let bytes = daw_core::project_to_json(&studio.project, false).unwrap();
        let reopened = daw_core::load_project_bytes(&bytes).unwrap().project;
        assert_eq!(reopened, studio.project);
        let ClipKind::Midi(reopened_midi) = &reopened.tracks[0].clips[0].kind else {
            panic!("midi clip");
        };
        let notes_after: Vec<_> = reopened_midi
            .notes
            .iter()
            .map(|note| (note.pitch, note.start.ticks(), note.duration.ticks()))
            .collect();
        assert_eq!(notes_after, notes_before);

        // Delete and recreate gives a fresh id and one undo step per action.
        studio.selected_clip = Some(clip_id);
        studio.arrangement_selection = vec![clip_id];
        let selection = studio.editor_selection();
        studio
            .history
            .observe(&mut studio.project, selection, false);
        studio.delete_selected_clip();
        let selection = studio.editor_selection();
        studio
            .history
            .observe(&mut studio.project, selection, false);
        assert!(studio.project.tracks[0].clips.is_empty());
        assert!(studio.create_midi_clip_from_lane(1, 224.0));
        let recreated = studio.project.tracks[0].clips[0].id;
        assert_ne!(recreated, clip_id);
        let selection = studio.editor_selection();
        studio
            .history
            .observe(&mut studio.project, selection, false);
        let selection = studio.editor_selection();
        studio.history.undo(&mut studio.project, selection);
        assert!(studio.project.tracks[0].clips.is_empty());
        let selection = studio.editor_selection();
        studio.history.redo(&mut studio.project, selection);
        assert_eq!(studio.project.tracks[0].clips[0].id, recreated);
    }

    #[test]
    fn scrolled_and_zoomed_lanes_use_the_local_clicked_point() {
        for zoom in [36.0_f32, 104.0_f32] {
            let ctx = eg_test_context();
            let mut studio = lane_studio("scrolled", TimeSignature::default());
            studio.zoom = zoom;
            timed_frame(&ctx, &mut studio, vec![], 0.0);
            let mouse = Pos2::new(800.0, 300.0);
            timed_frame(
                &ctx,
                &mut studio,
                vec![
                    egui::Event::PointerMoved(mouse),
                    egui::Event::MouseWheel {
                        unit: egui::MouseWheelUnit::Point,
                        delta: Vec2::new(-120.0, 0.0),
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
                0.05,
            );
            for step in 0..24 {
                timed_frame(&ctx, &mut studio, vec![], 0.10 + step as f64 * 0.016);
            }
            let ruler = ctx
                .read_response(egui::Id::new("arrangement_seek_ruler"))
                .unwrap()
                .rect;
            let lane = lane_rect(&ctx, 1);
            let pos = Pos2::new(900.0, lane.center().y);
            let raw_tick = ((pos.x - ruler.left()) / zoom * PPQ as f32)
                .round()
                .max(0.0) as i64;
            let snapped = snap_timeline_tick(
                studio.project.time_signature,
                &studio.project.meter_changes,
                studio.grid,
                studio.snap,
                raw_tick,
            );
            double_click_lane(&ctx, &mut studio, pos, 0.60, 0.65, 0.70, 0.75);
            let clip = &studio.project.tracks[0].clips[0];
            assert_eq!(clip.start.ticks(), snapped, "zoom {zoom} click at {pos:?}");
            assert_eq!(clip.duration.ticks(), 4 * PPQ);

            // A drag after scroll/zoom uses the same local origin.
            studio.project.tracks[0].clips.clear();
            studio.selected_clip = None;
            studio.arrangement_selection.clear();
            for step in 0..3 {
                timed_frame(&ctx, &mut studio, vec![], 0.80 + step as f64 * 0.016);
            }
            let ruler = ctx
                .read_response(egui::Id::new("arrangement_seek_ruler"))
                .unwrap()
                .rect;
            let from = Pos2::new(760.0, lane.center().y);
            let to = Pos2::new(980.0, lane.center().y);
            let raw_from = ((from.x - ruler.left()) / zoom * PPQ as f32)
                .round()
                .max(0.0) as i64;
            let raw_to = ((to.x - ruler.left()) / zoom * PPQ as f32).round().max(0.0) as i64;
            let snap_tick = |tick| {
                snap_timeline_tick(
                    studio.project.time_signature,
                    &studio.project.meter_changes,
                    studio.grid,
                    studio.snap,
                    tick,
                )
            };
            let expected = (
                snap_tick(raw_from).min(snap_tick(raw_to)),
                snap_tick(raw_from).max(snap_tick(raw_to)),
            );
            timed_frame(
                &ctx,
                &mut studio,
                vec![
                    egui::Event::PointerMoved(from),
                    button(from, true, egui::Modifiers::NONE),
                ],
                0.90,
            );
            timed_frame(
                &ctx,
                &mut studio,
                vec![egui::Event::PointerMoved(Pos2::new(
                    (from.x + to.x) * 0.5,
                    from.y,
                ))],
                0.92,
            );
            timed_frame(&ctx, &mut studio, vec![egui::Event::PointerMoved(to)], 0.94);
            timed_frame(
                &ctx,
                &mut studio,
                vec![button(to, false, egui::Modifiers::NONE)],
                0.98,
            );
            let clip = &studio.project.tracks[0].clips[0];
            assert_eq!(
                (
                    clip.start.ticks(),
                    clip.start.ticks() + clip.duration.ticks()
                ),
                expected,
                "zoom {zoom} drag"
            );
        }
    }

    /// Exhausted-ID fixture with an existing clip in bar 3. `select_existing`
    /// seeds a non-default selection so refusals can be checked against it;
    /// double-click uses an unselected lane because its first click is a
    /// normal empty-lane click that deselects before creation is decided.
    fn seeded_exhausted_studio(tag: &str, select_existing: bool) -> Studio {
        let mut studio = lane_studio(tag, TimeSignature::default());
        studio.project.tracks[0].clips.push(Clip {
            id: 5,
            start: MusicalTime::from_ticks(8 * PPQ),
            duration: MusicalTime::from_ticks(4 * PPQ),
            kind: ClipKind::Midi(MidiClip::default()),
            scale_override: None,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
            groove: None,
            color: None,
        });
        studio.next_id = u64::MAX;
        studio.selected_track = Some(1);
        if select_existing {
            studio.selected_clip = Some(5);
            studio.arrangement_selection = vec![5];
        } else {
            studio.selected_clip = None;
            studio.arrangement_selection.clear();
        }
        studio.dirty = false;
        studio.history = ProjectHistory::new(&studio.project);
        studio
    }

    fn assert_exhausted_id_refusal(
        studio: &Studio,
        before: &daw_core::Project,
        before_playhead: u64,
        expected_selected: Option<u64>,
    ) {
        assert_eq!(
            studio.next_id,
            u64::MAX,
            "the exhausted id counter must neither panic nor wrap"
        );
        assert_eq!(
            &studio.project, before,
            "a refused creation must not insert or alter any clip"
        );
        assert!(!studio.dirty, "a refusal must not dirty the project");
        assert_eq!(
            studio.history.revision(),
            0,
            "a refusal must not record a history edit"
        );
        assert_eq!(studio.history.undo_len(), 0);
        assert_eq!(studio.selected_track, Some(1));
        assert_eq!(
            studio.selected_clip, expected_selected,
            "a refusal must not change the selection"
        );
        let expected_selection: Vec<u64> = expected_selected.into_iter().collect();
        assert_eq!(studio.arrangement_selection, expected_selection);
        assert_eq!(
            studio.playhead_frame, before_playhead,
            "a refused creation must not trigger a late single-click seek"
        );
        assert_eq!(studio.arrangement_seek_revision, 0);
        assert!(studio.pending_empty_lane_seek.is_none());
        assert_eq!(
            studio.error.as_deref(),
            Some("no clip ids available"),
            "one-bar creation must refuse with the same message as drag creation"
        );
    }

    #[test]
    fn exhausted_ids_wrapper_preflight_preserves_selection_and_allows_last_safe_id() {
        let mut studio = seeded_exhausted_studio("exhaust-wrapper", true);
        let before = studio.project.clone();
        assert!(!studio.create_midi_clip_from_lane(1, 224.0));
        assert_exhausted_id_refusal(&studio, &before, 0, Some(5));

        // One safe id remains: the validated wrapper allocates it, consumes the
        // counter to u64::MAX and clears the stale refusal state.
        studio.next_id = u64::MAX - 1;
        assert!(studio.create_midi_clip_from_lane(1, 224.0));
        assert_eq!(studio.project.tracks[0].clips.len(), 2);
        let created = studio.project.tracks[0]
            .clips
            .iter()
            .find(|clip| clip.id != 5)
            .expect("last safe id creates a clip");
        assert_eq!(created.id, u64::MAX - 1);
        assert_eq!(
            (created.start.ticks(), created.duration.ticks()),
            (4 * PPQ, 4 * PPQ)
        );
        assert_eq!(studio.next_id, u64::MAX);
        assert!(studio.dirty);
        assert_eq!(studio.selected_clip, Some(u64::MAX - 1));
        assert_eq!(studio.arrangement_selection, vec![u64::MAX - 1]);
        assert!(
            studio.error.is_none(),
            "a successful allocation clears the refusal: {:?}",
            studio.error
        );
        let selection = studio.editor_selection();
        studio
            .history
            .observe(&mut studio.project, selection, false);
        assert_eq!(studio.history.undo_len(), 1);
        // Exhausted again: the wrapper still refuses without touching the clip.
        let before_again = studio.project.clone();
        studio.dirty = false;
        studio.history = ProjectHistory::new(&studio.project);
        assert!(!studio.create_midi_clip_from_lane(1, 672.0));
        assert_eq!(studio.next_id, u64::MAX);
        assert_eq!(studio.project, before_again);
        assert!(!studio.dirty);
        assert_eq!(studio.error.as_deref(), Some("no clip ids available"));
        assert_eq!(studio.selected_clip, Some(u64::MAX - 1));
    }

    #[test]
    fn exhausted_ids_refuse_double_click_and_the_last_safe_id_still_allocates() {
        let ctx = eg_test_context();
        let mut studio = seeded_exhausted_studio("exhaust-double", false);
        let before = studio.project.clone();
        timed_frame(&ctx, &mut studio, vec![], 0.0);
        let lane = lane_rect(&ctx, 1);
        let pos = Pos2::new(lane.left() + 224.0, lane.center().y);
        double_click_lane(&ctx, &mut studio, pos, 0.10, 0.15, 0.20, 0.25);
        // Advance well past the single-click deadline: no deferred seek may fire.
        timed_frame(&ctx, &mut studio, vec![], 0.60);
        timed_frame(&ctx, &mut studio, vec![], 1.20);
        assert_exhausted_id_refusal(&studio, &before, 0, None);

        // One safe id remains: the same gesture succeeds, consumes that id and
        // clears the stale refusal message.
        studio.next_id = u64::MAX - 1;
        let ctx = eg_test_context();
        timed_frame(&ctx, &mut studio, vec![], 0.0);
        let lane = lane_rect(&ctx, 1);
        let pos = Pos2::new(lane.left() + 224.0, lane.center().y);
        double_click_lane(&ctx, &mut studio, pos, 0.10, 0.15, 0.20, 0.25);
        let created = studio.project.tracks[0]
            .clips
            .iter()
            .find(|clip| clip.id != 5)
            .expect("double-click allocates the last safe id");
        assert_eq!(created.id, u64::MAX - 1);
        assert_eq!(
            (created.start.ticks(), created.duration.ticks()),
            (4 * PPQ, 4 * PPQ)
        );
        assert_eq!(studio.next_id, u64::MAX);
        assert!(studio.dirty);
        assert_eq!(studio.selected_clip, Some(u64::MAX - 1));
        assert_eq!(studio.arrangement_selection, vec![u64::MAX - 1]);
        assert!(
            studio.error.is_none(),
            "a successful allocation clears the refusal: {:?}",
            studio.error
        );
        assert!(studio.pending_empty_lane_seek.is_none());
        let selection = studio.editor_selection();
        studio
            .history
            .observe(&mut studio.project, selection, false);
        assert_eq!(studio.history.undo_len(), 1);
        // The next double-click has no id left and leaves this created clip alone.
        let before_again = studio.project.clone();
        studio.dirty = false;
        studio.history = ProjectHistory::new(&studio.project);
        studio.selected_clip = None;
        studio.arrangement_selection.clear();
        let ctx = eg_test_context();
        timed_frame(&ctx, &mut studio, vec![], 0.0);
        let lane = lane_rect(&ctx, 1);
        let pos = Pos2::new(lane.left() + 728.0, lane.center().y);
        double_click_lane(&ctx, &mut studio, pos, 0.10, 0.15, 0.20, 0.25);
        timed_frame(&ctx, &mut studio, vec![], 1.20);
        assert_eq!(studio.next_id, u64::MAX);
        assert_eq!(studio.project, before_again);
        assert!(!studio.dirty);
        assert_eq!(studio.error.as_deref(), Some("no clip ids available"));
        assert_eq!(studio.selected_clip, None);
        assert!(studio.pending_empty_lane_seek.is_none());
        assert_eq!(studio.arrangement_seek_revision, 0);
    }

    #[test]
    fn exhausted_ids_refuse_menu_and_keyboard_without_side_effects() {
        // Right-click lane menu creation.
        let ctx = eg_test_context();
        let mut studio = seeded_exhausted_studio("exhaust-menu", true);
        let before = studio.project.clone();
        timed_frame(&ctx, &mut studio, vec![], 0.0);
        let lane = lane_rect(&ctx, 1);
        let pos = Pos2::new(lane.left() + 224.0, lane.center().y);
        timed_frame(
            &ctx,
            &mut studio,
            vec![egui::Event::PointerMoved(pos), secondary_button(pos, true)],
            0.10,
        );
        timed_frame(&ctx, &mut studio, vec![secondary_button(pos, false)], 0.12);
        let output = timed_frame(&ctx, &mut studio, vec![], 0.16);
        let label = output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::epaint::Shape::Text(text)
                    if text.galley.text() == "create midi clip here" =>
                {
                    Some(text.pos + text.galley.size() * 0.5)
                }
                _ => None,
            })
            .expect("midi lane menu offers create midi clip here");
        timed_frame(
            &ctx,
            &mut studio,
            vec![
                egui::Event::PointerMoved(label),
                button(label, true, egui::Modifiers::NONE),
            ],
            0.20,
        );
        timed_frame(
            &ctx,
            &mut studio,
            vec![button(label, false, egui::Modifiers::NONE)],
            0.24,
        );
        timed_frame(&ctx, &mut studio, vec![], 1.20);
        assert_exhausted_id_refusal(&studio, &before, 0, Some(5));

        // The same menu still allocates the one remaining safe id later.
        studio.next_id = u64::MAX - 1;
        let ctx = eg_test_context();
        timed_frame(&ctx, &mut studio, vec![], 0.0);
        let lane = lane_rect(&ctx, 1);
        let pos = Pos2::new(lane.left() + 224.0, lane.center().y);
        timed_frame(
            &ctx,
            &mut studio,
            vec![egui::Event::PointerMoved(pos), secondary_button(pos, true)],
            0.10,
        );
        timed_frame(&ctx, &mut studio, vec![secondary_button(pos, false)], 0.12);
        let output = timed_frame(&ctx, &mut studio, vec![], 0.16);
        let label = output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::epaint::Shape::Text(text)
                    if text.galley.text() == "create midi clip here" =>
                {
                    Some(text.pos + text.galley.size() * 0.5)
                }
                _ => None,
            })
            .expect("midi lane menu offers create midi clip here");
        timed_frame(
            &ctx,
            &mut studio,
            vec![
                egui::Event::PointerMoved(label),
                button(label, true, egui::Modifiers::NONE),
            ],
            0.20,
        );
        timed_frame(
            &ctx,
            &mut studio,
            vec![button(label, false, egui::Modifiers::NONE)],
            0.24,
        );
        let created = studio.project.tracks[0]
            .clips
            .iter()
            .find(|clip| clip.id != 5)
            .expect("menu allocates the last safe id");
        assert_eq!(created.id, u64::MAX - 1);
        assert_eq!(
            (created.start.ticks(), created.duration.ticks()),
            (4 * PPQ, 4 * PPQ)
        );
        assert_eq!(studio.next_id, u64::MAX);
        assert!(studio.error.is_none(), "{:?}", studio.error);
        assert_eq!(studio.selected_clip, Some(u64::MAX - 1));

        // Ctrl+I at the playhead (with a stale pending seek that must be dropped).
        let ctx = eg_test_context();
        let mut studio = seeded_exhausted_studio("exhaust-keyboard", true);
        let before = studio.project.clone();
        studio.playhead_frame = studio.tick_to_frame(2 * PPQ);
        let before_playhead = studio.playhead_frame;
        studio.pending_empty_lane_seek = Some(PendingEmptyLaneSeek {
            frame: 1234,
            deadline: 99.0,
            track: 1,
            position: Pos2::ZERO,
        });
        timed_frame(&ctx, &mut studio, vec![], 0.0);
        timed_frame(
            &ctx,
            &mut studio,
            vec![key_event(egui::Key::I, true, egui::Modifiers::COMMAND)],
            0.05,
        );
        timed_frame(&ctx, &mut studio, vec![], 1.20);
        assert_exhausted_id_refusal(&studio, &before, before_playhead, Some(5));

        // The last safe id still allocates through Ctrl+I and clears the error.
        studio.next_id = u64::MAX - 1;
        timed_frame(
            &ctx,
            &mut studio,
            vec![key_event(egui::Key::I, true, egui::Modifiers::COMMAND)],
            0.30,
        );
        let created = studio.project.tracks[0]
            .clips
            .iter()
            .find(|clip| clip.id != 5)
            .expect("ctrl+i allocates the last safe id");
        assert_eq!(created.id, u64::MAX - 1);
        assert_eq!(
            (created.start.ticks(), created.duration.ticks()),
            (2 * PPQ, 4 * PPQ)
        );
        assert_eq!(studio.next_id, u64::MAX);
        assert!(
            studio.error.is_none(),
            "ctrl+i clears the stale refusal: {:?}",
            studio.error
        );
        assert!(studio.pending_empty_lane_seek.is_none());
        assert_eq!(studio.selected_clip, Some(u64::MAX - 1));
    }

    #[test]
    fn exhausted_ids_refuse_drag_span_and_the_last_safe_span_still_allocates() {
        // The guarded drag path refuses at the exhausted boundary.
        let ctx = eg_test_context();
        let mut studio = seeded_exhausted_studio("exhaust-drag", true);
        let before = studio.project.clone();
        timed_frame(&ctx, &mut studio, vec![], 0.20);
        let lane = lane_rect(&ctx, 1);
        let y = lane.center().y;
        let start = Pos2::new(lane.left() + 224.0, y);
        let end = Pos2::new(lane.left() + 448.0, y);
        timed_frame(
            &ctx,
            &mut studio,
            vec![
                egui::Event::PointerMoved(start),
                button(start, true, egui::Modifiers::NONE),
            ],
            0.30,
        );
        timed_frame(
            &ctx,
            &mut studio,
            vec![egui::Event::PointerMoved(end)],
            0.34,
        );
        timed_frame(
            &ctx,
            &mut studio,
            vec![button(end, false, egui::Modifiers::NONE)],
            0.38,
        );
        timed_frame(&ctx, &mut studio, vec![], 1.20);
        assert_exhausted_id_refusal(&studio, &before, 0, Some(5));

        // The last safe id still creates a custom-length drag clip and clears
        // the stale refusal.
        studio.next_id = u64::MAX - 1;
        let ctx = eg_test_context();
        timed_frame(&ctx, &mut studio, vec![], 0.0);
        let lane = lane_rect(&ctx, 1);
        let y = lane.center().y;
        let start = Pos2::new(lane.left() + 224.0, y);
        let end = Pos2::new(lane.left() + 448.0, y);
        timed_frame(
            &ctx,
            &mut studio,
            vec![
                egui::Event::PointerMoved(start),
                button(start, true, egui::Modifiers::NONE),
            ],
            0.10,
        );
        timed_frame(
            &ctx,
            &mut studio,
            vec![egui::Event::PointerMoved(end)],
            0.14,
        );
        timed_frame(
            &ctx,
            &mut studio,
            vec![button(end, false, egui::Modifiers::NONE)],
            0.18,
        );
        let created = studio.project.tracks[0]
            .clips
            .iter()
            .find(|clip| clip.id != 5)
            .expect("drag span allocates the last safe id");
        assert_eq!(created.id, u64::MAX - 1);
        assert_eq!(
            (created.start.ticks(), created.duration.ticks()),
            (4 * PPQ, 4 * PPQ)
        );
        assert_eq!(studio.next_id, u64::MAX);
        assert!(
            studio.error.is_none(),
            "drag creation clears the stale refusal: {:?}",
            studio.error
        );
        assert_eq!(studio.selected_clip, Some(u64::MAX - 1));
        assert!(studio.dirty);
        let selection = studio.editor_selection();
        studio
            .history
            .observe(&mut studio.project, selection, false);
        assert_eq!(studio.history.undo_len(), 1);
        // The next drag refuses without wrapping or inserting.
        let before_again = studio.project.clone();
        studio.dirty = false;
        studio.history = ProjectHistory::new(&studio.project);
        studio.selected_clip = None;
        studio.arrangement_selection.clear();
        let start = Pos2::new(lane.left() + 728.0, y);
        let end = Pos2::new(lane.left() + 840.0, y);
        timed_frame(
            &ctx,
            &mut studio,
            vec![
                egui::Event::PointerMoved(start),
                button(start, true, egui::Modifiers::NONE),
            ],
            0.30,
        );
        timed_frame(
            &ctx,
            &mut studio,
            vec![egui::Event::PointerMoved(end)],
            0.34,
        );
        timed_frame(
            &ctx,
            &mut studio,
            vec![button(end, false, egui::Modifiers::NONE)],
            0.38,
        );
        timed_frame(&ctx, &mut studio, vec![], 1.20);
        assert_eq!(studio.next_id, u64::MAX);
        assert_eq!(studio.project, before_again);
        assert!(!studio.dirty);
        assert_eq!(studio.error.as_deref(), Some("no clip ids available"));
        assert_eq!(studio.selected_clip, None);
    }

    #[test]
    fn formatting_helpers_cover_meter_positions_and_durations() {
        let sig = TimeSignature::new(4, 4).unwrap();
        assert_eq!(
            midi_clip_range_label(&[], sig, 0, 4 * PPQ),
            "bar 1 → bar 2 · 1 bar"
        );
        assert_eq!(
            midi_clip_range_label(&[], sig, PPQ, 3 * PPQ),
            "bar 1 beat 2 → bar 1 beat 4 · 2 beats"
        );
        let sig34 = TimeSignature::new(3, 4).unwrap();
        assert_eq!(
            midi_clip_range_label(&[], sig34, 0, 3 * PPQ),
            "bar 1 → bar 2 · 1 bar"
        );
        let sig78 = TimeSignature::new(7, 8).unwrap();
        assert_eq!(
            midi_clip_range_label(&[], sig78, 0, 7 * PPQ / 2),
            "bar 1 → bar 2 · 1 bar"
        );
        assert_eq!(midi_clip_duration_label(&[], sig, 0, 0), "0 ticks");
        assert_eq!(midi_clip_duration_label(&[], sig, 0, 120), "120 ticks");
    }
}
