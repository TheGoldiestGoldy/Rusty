// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;

fn with_effects(kind: TrackKind, effects: usize, plugin: bool) -> Track {
    let mut track = Track::new(7, "T", kind);
    for _ in 0..effects {
        track
            .effects
            .push(BuiltinEffect::new(BuiltinEffectKind::Eq8));
    }
    if plugin {
        track.live_inserts.push(ClapLiveInsert {
            uid: 0,
            bundle: PathBuf::from("/usr/lib/clap/X.clap"),
            class_id: "x".into(),
            enabled: true,
            state: None,
            last_touched: None,
            sidechain: None,
        });
    }
    track
}

#[test]
fn channel_shows_only_what_is_on_the_track() {
    assert_eq!(
        channel_device_count(&with_effects(TrackKind::Audio, 0, false)),
        0
    );
    assert_eq!(
        channel_device_count(&with_effects(TrackKind::Audio, 1, false)),
        1
    );
    assert_eq!(
        channel_device_count(&with_effects(TrackKind::Midi, 3, true)),
        4
    );
    assert_eq!(
        channel_cards(&with_effects(TrackKind::Midi, 2, true)),
        [
            ChannelCard::PluginInstrument(0),
            ChannelCard::Effect(0),
            ChannelCard::Effect(1),
        ],
        "signal order"
    );
    assert_eq!(
        channel_cards(&with_effects(TrackKind::Audio, 0, false)),
        [ChannelCard::Input]
    );
    assert_eq!(
        channel_cards(&with_effects(TrackKind::Group, 1, false)),
        [ChannelCard::Effect(0)]
    );
}

#[test]
fn channel_tab_renders_headless_for_0_1_and_4_devices() {
    let ctx = eg_test_context();
    let creation = eframe::CreationContext::_new_kittest(ctx.clone());
    let mut studio = Studio::new(&creation, None);
    studio.project.tracks.clear();
    studio.detail = Detail::Channel;
    for (kind, effects, plugin) in [
        (TrackKind::Audio, 0, false),
        (TrackKind::Audio, 1, false),
        (TrackKind::Audio, 3, true),
    ] {
        let mut track = with_effects(kind, effects, plugin);
        track.id = studio.next_id;
        studio.next_id += 1;
        studio.selected_track = Some(track.id);
        studio.project.tracks.push(track);
        let mut frame = |width, events| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(width, 940.0))),
                    events,
                    ..Default::default()
                },
                |ctx| studio.detail_panel(ctx),
            )
        };
        for width in [1280.0, 1920.0] {
            frame(width, Vec::new());
            let output = frame(width, Vec::new());
            let titles = |title| {
                output.shapes.iter().filter_map(move |clipped| {
                    if let egui::Shape::Text(text) = &clipped.shape
                        && text.galley.text() == title
                    {
                        Some(text.visual_bounding_rect().center())
                    } else {
                        None
                    }
                })
            };
            let input = titles("INPUT").next().unwrap();
            if effects > 0 {
                let eq = titles("EQ8").next().unwrap();
                assert!(
                    input.x < eq.x,
                    "input then effect at width {width}: {input:?} → {eq:?}"
                );
                assert!(
                    (input.y - eq.y).abs() < 16.0,
                    "input and effect must share a row at width {width}: {input:?} → {eq:?}"
                );
            }
        }
        if effects == 3 {
            let compact = frame(1280.0, Vec::new());
            let input = compact
                .shapes
                .iter()
                .find_map(|clipped| {
                    if let egui::Shape::Text(text) = &clipped.shape
                        && text.galley.text() == "INPUT"
                    {
                        Some(text.visual_bounding_rect().center())
                    } else {
                        None
                    }
                })
                .unwrap();
            // Over the header row, away from the faces.
            let viewport = Pos2::new(750.0, input.y);
            let wheel = |delta| {
                vec![
                    egui::Event::PointerMoved(viewport),
                    egui::Event::MouseWheel {
                        unit: egui::MouseWheelUnit::Point,
                        delta: Vec2::new(delta, 0.0),
                        modifiers: egui::Modifiers::NONE,
                    },
                ]
            };
            for _ in 0..4 {
                frame(1280.0, wheel(-800.0));
            }
            let at_end = frame(1280.0, Vec::new());
            assert!(
                at_end.shapes.iter().any(|clipped| {
                    matches!(&clipped.shape, egui::Shape::Text(text) if text.galley.text() == "X"
                        && clipped.clip_rect.contains(text.visual_bounding_rect().center()))
                }),
                "the last plug-in should be visible after horizontal trackpad input"
            );
            for _ in 0..4 {
                frame(1280.0, wheel(800.0));
            }
            let at_start = frame(1280.0, Vec::new());
            assert!(at_start.shapes.iter().any(|clipped| {
                    matches!(&clipped.shape, egui::Shape::Text(text) if text.galley.text() == "INPUT"
                        && clipped.clip_rect.contains(text.visual_bounding_rect().center()))
                }), "the first card should be reachable again");
        }
        let shown = studio
            .project
            .tracks
            .iter()
            .find(|t| Some(t.id) == studio.selected_track)
            .map(channel_device_count)
            .unwrap();
        assert_eq!(shown, effects + usize::from(plugin));
    }
}

#[test]
fn focused_device_grip_reorders_without_moving_an_arrangement_clip_or_switching_views() {
    let ctx = eg_test_context();
    let mut studio = Studio::with_sample_rate(48_000);
    studio.project.tracks.clear();
    studio.view = View::Arrangement;
    studio.add_midi_track();
    let track = studio.selected_track.unwrap();
    let clip = studio.selected_clip.unwrap();
    studio.add_midi_track();
    studio.select_arrangement_clip(track, clip, false, false);
    let first = BuiltinEffect::new(BuiltinEffectKind::Eq3);
    let second = BuiltinEffect::new(BuiltinEffectKind::Utility);
    let expected = [
        TrackEffectRef::Builtin(second.uid),
        TrackEffectRef::Builtin(first.uid),
    ];
    studio
        .project
        .track_mut(track)
        .unwrap()
        .effects
        .extend([first, second]);
    studio.select_detail_tab(Detail::Channel, true);

    let frame = |studio: &mut Studio, events| {
        ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1490.0, 900.0))),
                events,
                ..Default::default()
            },
            |ctx| {
                studio.editor_shortcuts(ctx);
                studio.detail_panel(ctx);
            },
        )
    };
    frame(&mut studio, Vec::new());
    frame(&mut studio, Vec::new());
    let id = egui::Id::new(("grip", expected[1]));
    let grip = ctx.data(|data| data.get_temp::<Rect>(id)).unwrap().center();
    let button = |pressed| egui::Event::PointerButton {
        pos: grip,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    frame(
        &mut studio,
        vec![egui::Event::PointerMoved(grip), button(true)],
    );
    frame(&mut studio, vec![button(false)]);
    assert!(ctx.wants_keyboard_input());
    let key = |key| egui::Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    };
    frame(&mut studio, vec![key(egui::Key::ArrowDown)]);
    assert_eq!(
        studio
            .selected_clip_pair()
            .map(|(track, clip)| (track.id, clip.id)),
        Some((track, clip))
    );
    frame(&mut studio, vec![key(egui::Key::ArrowRight)]);
    assert_eq!(
        studio
            .project
            .track_mut(track)
            .unwrap()
            .resolved_device_chain()
            .effects,
        expected
    );
    frame(&mut studio, Vec::new());
    assert!(
        ctx.wants_keyboard_input(),
        "reordering should retain the same grip's focus"
    );
    frame(&mut studio, vec![key(egui::Key::ArrowLeft)]);
    assert_eq!(
        studio
            .project
            .track_mut(track)
            .unwrap()
            .resolved_device_chain()
            .effects,
        [expected[1], expected[0]]
    );
    frame(&mut studio, Vec::new());
    frame(&mut studio, vec![key(egui::Key::Tab)]);
    assert!(studio.view == View::Arrangement);
}

#[test]
fn effect_gap_rejects_instruments_and_preserves_track_drops() {
    let ctx = eg_test_context();
    let gap = Rect::from_min_size(Pos2::new(60.0, 40.0), Vec2::new(20.0, 200.0));
    let drop_at = |position, kind, item: LibraryItem| {
        let mut drop = None;
        let mut draw = |events| {
            let _ = ctx.run(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        drop = library_effect_drop_on(ui, gap)
                            .or_else(|| library_drop_on(ui, ui.max_rect(), Some(kind)).map(Ok));
                    });
                },
            );
        };
        let button = |pressed| egui::Event::PointerButton {
            pos: position,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        draw(vec![egui::Event::PointerMoved(position), button(true)]);
        egui::DragAndDrop::set_payload(&ctx, item.clone());
        draw(vec![button(false)]);
        drop
    };
    let instrument = LibraryItem::Native(DRUM_RACK_BANK);
    assert_eq!(
        drop_at(gap.center(), TrackKind::Midi, instrument.clone()),
        Some(Err("drop an audio effect in the gap"))
    );
    assert_eq!(
        drop_at(Pos2::new(125.0, 100.0), TrackKind::Midi, instrument.clone()),
        Some(Ok(instrument))
    );

    for (kind, item) in [
        (
            TrackKind::Midi,
            LibraryItem::MidiEffect(MidiEffectKind::Pitch),
        ),
        (TrackKind::Midi, LibraryItem::Midi("notes.mid".into())),
        (TrackKind::Audio, LibraryItem::Sample("kick.wav".into())),
    ] {
        assert_eq!(drop_at(gap.center(), kind, item.clone()), Some(Ok(item)));
    }
}

#[test]
fn the_add_device_rack_and_plugin_section_are_gone_from_the_bottom_panel() {
    let devices = include_str!("studio_devices.rs");
    let detail = include_str!("studio.rs");
    assert!(!devices.contains(concat!("\"ADD ", "DEVICE\"")));
    assert!(!detail.contains(concat!("PLUG-IN INSERT ", "(CLAP / VST3)")));
    assert!(!detail.contains(concat!("Detail::", "Fx")));
}

#[test]
fn compact_channel_arrows_scroll_the_strip_past_nested_device_controls() {
    let ctx = eg_test_context();
    let mut studio = Studio::with_sample_rate(48_000);
    let mut track = with_effects(TrackKind::Audio, 4, true);
    track.id = studio.next_id;
    studio.selected_track = Some(track.id);
    let strip_id = ChannelStrip::id(track.id);
    studio.project.tracks = vec![track];
    studio.select_detail_tab(Detail::Channel, true);

    let mut time = 0.0;
    let mut frame = |events| {
        time += 0.05;
        ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0))),
                time: Some(time),
                events,
                ..Default::default()
            },
            |ctx| studio.detail_panel(ctx),
        )
    };
    let strip = || {
        ctx.data(|data| data.get_temp::<ChannelStrip>(strip_id))
            .unwrap()
    };
    let arrow = |output: &egui::FullOutput, label| {
        output
            .shapes
            .iter()
            .find_map(|clipped| {
                if let egui::Shape::Text(text) = &clipped.shape
                    && text.galley.text() == label
                {
                    Some(text.visual_bounding_rect().center())
                } else {
                    None
                }
            })
            .unwrap()
    };
    let click = |pos, pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };

    frame(Vec::new());
    let start = frame(Vec::new());
    assert!(strip().max_offset > 0.0);
    assert_eq!(strip().offset, 0.0);
    let original_devices = strip().devices;
    let right = arrow(&start, "›");
    frame(vec![egui::Event::PointerMoved(right), click(right, true)]);
    frame(vec![click(right, false)]);
    let mut moved = frame(Vec::new());
    for _ in 0..8 {
        moved = frame(Vec::new());
    }
    assert!(
        strip().offset > 0.0,
        "right arrow must reveal later devices"
    );

    let left = arrow(&moved, "‹");
    frame(vec![egui::Event::PointerMoved(left), click(left, true)]);
    frame(vec![click(left, false)]);
    for _ in 0..8 {
        frame(Vec::new());
    }
    assert_eq!(
        strip().offset,
        0.0,
        "left arrow must reveal the first device"
    );

    let header = arrow(&start, "INPUT");
    frame(vec![
        egui::Event::PointerMoved(Pos2::new(750.0, header.y)),
        egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: Vec2::new(0.0, -800.0),
            modifiers: egui::Modifiers::SHIFT,
        },
    ]);
    for _ in 0..8 {
        frame(Vec::new());
    }
    assert!(
        strip().offset > 0.0,
        "Shift+wheel must still scroll after both arrows"
    );
    assert_eq!(strip().devices, original_devices);
}
