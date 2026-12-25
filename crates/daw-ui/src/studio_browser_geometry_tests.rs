// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;

#[test]
fn discovery_finds_vendor_bundles_and_stops_at_bundle_boundaries() {
    let folder = std::env::temp_dir().join(format!(
        "rustie-test-discovery-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let bundle = folder.join("vendor/Delay.vst3");
    fs::create_dir_all(bundle.join("Contents/Inner.vst3")).unwrap();
    std::os::unix::fs::symlink(&folder, folder.join("vendor/loop")).unwrap();
    let mut paths = Vec::new();
    discover_plugin_bundles(&folder, "vst3", &mut paths);
    fs::remove_dir_all(folder).unwrap();
    assert_eq!(paths, vec![bundle]);
}

#[test]
fn ctrl_f_focuses_the_library_search_field() {
    use egui::{Event, RawInput};
    let ctx = eg_test_context();
    let mut studio = Studio::with_sample_rate(48_000);
    studio.browser_ready = true;
    let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(420.0, 720.0));
    let modifiers = egui::Modifiers {
        command: true,
        ctrl: true,
        ..Default::default()
    };
    let _ = ctx.run(
        RawInput {
            screen_rect: Some(screen),
            modifiers,
            events: vec![Event::Key {
                key: egui::Key::F,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers,
            }],
            ..Default::default()
        },
        |ctx| {
            studio.editor_shortcuts(ctx);
            studio.studio_browser(ctx);
        },
    );
    assert!(ctx.memory(|memory| memory.has_focus(egui::Id::new("source_search"))));
    let _ = ctx.run(
        RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        },
        |ctx| {
            studio.studio_browser(ctx);
            assert!(
                ctx.memory(|memory| memory.has_focus(egui::Id::new("source_search"))),
                "the browser draws and keeps the focused search field"
            );
        },
    );
}

#[test]
fn browser_focus_enables_arrow_navigation_in_the_library() {
    use egui::{Event, RawInput};
    let ctx = eg_test_context();
    let mut studio = Studio::with_sample_rate(48_000);
    studio.browser_ready = true;
    studio.browser_section = BrowserSection::Samples;
    studio.library.auto_preview = false;
    studio.sample_paths = vec![PathBuf::from("/tmp/kick.wav")];
    studio.library.focus_requested = true;
    let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(420.0, 720.0));
    let _ = ctx.run(
        RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        },
        |ctx| {
            studio.studio_browser(ctx);
        },
    );
    assert!(ctx.memory(|memory| memory.has_focus(library_keyboard_id())));
    assert_eq!(
        studio.library.visible.len(),
        1,
        "the sample row is navigable: {:?}",
        studio.library.visible
    );
    let _ = ctx.run(
        RawInput {
            screen_rect: Some(screen),
            events: vec![Event::Key {
                key: egui::Key::ArrowDown,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
            ..Default::default()
        },
        |ctx| {
            studio.studio_browser(ctx);
            assert!(
                !ctx.input(|input| input.key_pressed(egui::Key::ArrowDown)),
                "the focused Library consumes the arrow"
            );
        },
    );
    assert_eq!(
        studio.library_selected.as_deref(),
        Some("sample:/tmp/kick.wav")
    );
    // The widget is drawn each frame, so focus survives the next frame.
    let _ = ctx.run(
        RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        },
        |ctx| {
            studio.studio_browser(ctx);
        },
    );
    assert!(ctx.memory(|memory| memory.has_focus(library_keyboard_id())));
}

/// Regression from the 2026-11-18 screencast: the LIBRARY boundary moved
/// right despite no click/resize. Never let text/layout persist a larger
/// panel width between frames when the user has not requested resizing.
#[test]
fn browser_does_not_grow_over_idle_frames() {
    let ctx = eg_test_context();
    let creation = eframe::CreationContext::_new_kittest(ctx.clone());
    let mut studio = Studio::new(&creation, None);
    studio.browser_ready = true;
    studio.plugin_catalog.set_paths(vec![PathBuf::from(format!(
        "{}.clap",
        "LongBundleName".repeat(16)
    ))]);
    studio.sample_paths = vec![PathBuf::from(format!("{}.wav", "Loop".repeat(35)))];
    studio.browser_section = BrowserSection::All;
    for (side, width, height) in [
        (LibrarySide::Left, 980.0, 640.0),
        (LibrarySide::Left, 1540.0, 940.0),
        (LibrarySide::Right, 980.0, 640.0),
        (LibrarySide::Right, 1540.0, 940.0),
    ] {
        studio.settings.library_side = side;
        let mut first = None;
        for _ in 0..120 {
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(width, height))),
                    ..Default::default()
                },
                |ctx| {
                    studio.studio_browser(ctx);
                    // The Library takes the chosen edge; the free area
                    // starts right after its inner boundary.
                    let free = ctx.available_rect();
                    let boundary = if side == LibrarySide::Left {
                        free.left()
                    } else {
                        free.right()
                    };
                    let expected = if side == LibrarySide::Left {
                        studio.browser_width
                    } else {
                        width - studio.browser_width
                    };
                    assert!(
                        (expected - boundary).abs() <= 2.0,
                        "{side:?} sidebar edge {boundary}"
                    );
                    assert_eq!(*first.get_or_insert(boundary), boundary);
                },
            );
        }
    }
}

/// Settings > ARRANGEMENT: LEFT by default, and switching to RIGHT moves
/// the panel on the very next frame without a restart.
#[test]
fn library_renders_on_the_chosen_side_and_switches_live() {
    let ctx = eg_test_context();
    let mut studio = Studio::with_sample_rate(48_000);
    studio.browser_ready = true;
    assert_eq!(
        studio.settings.library_side,
        LibrarySide::Left,
        "LEFT is the default"
    );
    let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, 800.0));
    let frame = |studio: &mut Studio| {
        let mut panel = None;
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ctx| {
                studio.studio_browser(ctx);
                panel = Some(ctx.available_rect());
            },
        );
        panel.unwrap()
    };
    let free = frame(&mut studio);
    assert!(
        (free.left() - studio.browser_width).abs() <= 2.0,
        "Library on the left: {free:?}"
    );
    assert!((free.right() - screen.right()).abs() <= 1.0);
    studio.set_library_side(LibrarySide::Right);
    let free = frame(&mut studio);
    assert!(
        (free.right() - (screen.right() - studio.browser_width)).abs() <= 2.0,
        "Library on the right: {free:?}"
    );
    assert!(free.left().abs() <= 1.0);
}

#[test]
fn library_row_selection_is_ui_only() {
    let mut studio = Studio::with_sample_rate(48_000);
    let before = studio.project.clone();
    let undo_before = studio.history.can_undo();
    studio.select_library_row("fx:EQ3".into());
    assert_eq!(studio.library_selected.as_deref(), Some("fx:EQ3"));
    assert_eq!(studio.project, before, "selection never edits the project");
    assert_eq!(
        studio.history.can_undo(),
        undo_before,
        "selection is not an undo step"
    );
}

/// Brief 170: the eighth Library tile and its seven devices must be
/// reachable. The merged candidate rendered only seven tiles, so no MIDI
/// effect could be dragged onto a track.
#[test]
fn every_library_category_has_its_own_glyph_and_a_lowercase_name() {
    let glyphs: Vec<EgGlyph> = BROWSER_SECTIONS
        .iter()
        .map(|(section, _, _)| browser_section_glyph(*section))
        .collect();
    for (index, glyph) in glyphs.iter().enumerate() {
        assert!(
            !glyphs[index + 1..].contains(glyph),
            "duplicate glyph {glyph:?}"
        );
    }
    for (_, name, _) in BROWSER_SECTIONS {
        assert_eq!(name, name.to_lowercase(), "category names are lowercase");
        assert!(
            name.chars().count() <= 10,
            "{name} is longer than one short label"
        );
    }
}

#[test]
fn library_exposes_the_midi_fx_category_and_all_seven_devices() {
    assert_eq!(BROWSER_SECTIONS.len(), 11, "eleven Library category tiles");
    let index = |section: BrowserSection| {
        BROWSER_SECTIONS
            .iter()
            .position(|(candidate, _, _)| *candidate == section)
            .expect("category tile")
    };
    assert!(index(BrowserSection::Mixing) < index(BrowserSection::Mastering));
    assert!(index(BrowserSection::Mastering) < index(BrowserSection::MidiFx));
    assert_eq!(BROWSER_SECTIONS[index(BrowserSection::MidiFx)].1, "midi fx");
    assert_eq!(BROWSER_SECTIONS[index(BrowserSection::Mixing)].1, "mixing");
    assert_eq!(
        BROWSER_SECTIONS[index(BrowserSection::Mastering)].1,
        "mastering"
    );
    assert_eq!(
        BROWSER_SECTIONS[index(BrowserSection::Presets)].1,
        "presets"
    );
    assert_eq!(MIDI_FX_DEVICES.len(), 7);

    let ctx = eg_test_context();
    let mut studio = Studio::with_sample_rate(48_000);
    studio.browser_ready = true;
    studio.browser_section = BrowserSection::MidiFx;
    let output = ctx.run(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, 800.0))),
            ..Default::default()
        },
        |ctx| studio.studio_browser(ctx),
    );
    let labels: Vec<String> = output
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            // Group headings are letter-spaced with thin spaces.
            egui::epaint::Shape::Text(text) => Some(text.galley.text().replace('\u{2009}', "")),
            _ => None,
        })
        .collect();
    assert!(labels.iter().any(|text| text == "MIDI FX"), "{labels:?}");
    for kind in MIDI_FX_DEVICES {
        assert!(
            labels.iter().any(|text| text == kind.label()),
            "{} missing from the MIDI FX list: {labels:?}",
            kind.label()
        );
    }
}

#[test]
fn space_on_a_focused_built_in_preset_previews_while_playback_keeps_running() {
    use egui::{Event, RawInput};
    let ctx = eg_test_context();
    let dir = std::env::temp_dir().join(format!(
        "rusty-460-native-space-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(dir.join("previews")).unwrap();
    let preview_path = dir.join("previews/native-synth.wav");
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate: 48_000,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let mut writer = hound::WavWriter::create(&preview_path, spec).unwrap();
    for _ in 0..4_800 {
        writer.write_sample(0.25_f32).unwrap();
        writer.write_sample(0.25_f32).unwrap();
    }
    writer.finalize().unwrap();
    let kind = daw_engine::NativeKind::Poly;
    let preset = 0;
    let name = kind.presets()[preset].name;
    let id = native_preset_id(kind.bank(), name);
    let row_id = format!("native-preset:{}:{}", kind.bank(), name);

    let mut studio = Studio::with_sample_rate(48_000);
    studio.browser_ready = true;
    studio.playing = true;
    studio.browser_section = BrowserSection::Instruments;
    studio.library_selected = Some(row_id.clone());
    studio.factory.library = Some(Arc::new(ContentLibrary {
        root: dir.clone(),
        packs: vec![],
        errors: vec![],
    }));
    studio.factory.previews = Some(Arc::new(PreviewManifest {
        items: vec![PreviewItem {
            id: id.clone(),
            name: name.to_string(),
            path: "previews/native-synth.wav".into(),
            silent: false,
            ..Default::default()
        }],
        ..Default::default()
    }));
    let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(420.0, 720.0));
    let _ = ctx.run(
        RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        },
        |ctx| {
            studio.studio_browser(ctx);
        },
    );
    studio.library.visible = vec![(row_id.clone(), LibraryItem::Device(kind, preset))];
    studio.library.focus_requested = true;
    let _ = ctx.run(
        RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        },
        |ctx| {
            studio.studio_browser(ctx);
        },
    );
    assert!(ctx.memory(|memory| memory.has_focus(library_keyboard_id())));
    let _ = ctx.run(
        RawInput {
            screen_rect: Some(screen),
            events: vec![Event::Key {
                key: egui::Key::Space,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
            ..Default::default()
        },
        |ctx| {
            studio.studio_browser(ctx);
        },
    );
    assert!(
        studio.playing,
        "space on a focused built-in preset must not stop playback: {}",
        studio.status
    );
    assert_eq!(
        studio
            .factory
            .previewer
            .track()
            .map(|track| track.id.clone()),
        Some(id),
        "the focused preset must be routed to the audition player: {}",
        studio.status
    );
    drop(studio);
    let _ = fs::remove_dir_all(dir);
}
