// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;
use daw_core::content::{InstrumentDef, KitDef, KitPadDef};

#[test]
fn library_sample_async_decode_failure_reaches_the_status() {
    let ctx = eg_test_context();
    let mut studio = Studio::with_sample_rate(44_100);
    let path = PathBuf::from("/tmp/broken-preview.wav");
    studio.library_selected = Some(format!("sample:{}", path.display()));
    let (send, receive) = mpsc::channel();
    studio.factory.previewer.loading = Some((path, receive));
    send.send(Err("invalid WAV".into())).unwrap();
    studio.poll_factory(&ctx);
    assert!(
        studio.status.contains("preview unavailable: invalid WAV"),
        "{}",
        studio.status
    );
}

#[test]
fn double_clicking_factory_rows_never_changes_the_project() {
    use egui::{Event, PointerButton, RawInput};
    let ctx = eg_test_context();
    install_midnight_ember_theme(&ctx);
    let mut studio = Studio::with_sample_rate(44_100);
    studio.factory.kind = FactoryKind::All;
    studio.factory.library = Some(Arc::new(ContentLibrary {
        root: PathBuf::from("/test"),
        packs: vec![InstalledPack {
            dir: PathBuf::from("/test/p"),
            manifest: daw_core::content::PackManifest {
                id: "p".into(),
                name: "Fixture".into(),
                instruments: vec![InstrumentDef {
                    name: "Test Piano".into(),
                    sfz: "p.sfz".into(),
                    family: "Keys".into(),
                    preview_role: String::new(),
                }],
                kits: vec![KitDef {
                    name: "Test Kit".into(),
                    pads: vec![],
                    mapping: String::new(),
                    preview_role: String::new(),
                }],
                ..Default::default()
            },
            assets: vec![AssetRecord {
                id: "p:s".into(),
                name: "Test Sample".into(),
                path: "s.wav".into(),
                kind: "one-shot".into(),
                ..Default::default()
            }],
        }],
        errors: vec![],
    }));
    let before = studio.project.clone();
    let mut time = 0.0;
    for (label, expected) in [
        ("Test Piano", FactoryRow::Instrument(0, 0)),
        ("Test Kit", FactoryRow::Kit(0, 0)),
        ("Test Sample", FactoryRow::Sound(0, 0)),
    ] {
        let mut frame = |events: Vec<Event>| {
            time += 0.05;
            ctx.run(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(700.0, 900.0))),
                    time: Some(time),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| studio.factory_browser(ui, ""));
                },
            )
        };
        let output = frame(vec![]);
        let pos = output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::epaint::Shape::Text(text) if text.galley.text() == label => {
                    Some(text.pos + Vec2::new(4.0, 5.0))
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("missing factory row {label}"));
        let _ = frame(vec![Event::PointerMoved(pos)]);
        for _ in 0..2 {
            let _ = frame(vec![Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed: true,
                modifiers: Default::default(),
            }]);
            let _ = frame(vec![Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed: false,
                modifiers: Default::default(),
            }]);
        }
        assert_eq!(
            studio.factory.selected,
            Some(expected),
            "click must select {label}"
        );
        assert_eq!(
            studio.project, before,
            "double-clicking {label} must not insert content"
        );
    }
}

#[test]
fn a_preview_click_never_edits_the_project_or_compiles_a_graph() {
    let creation = eframe::CreationContext::_new_kittest(egui::Context::default());
    let mut studio = Studio::new(&creation, None);
    let before = studio.project.clone();
    let revision = studio.history.revision();
    let compiles = studio.graph_compiles;
    let dirty = studio.dirty;
    studio.start_native_preview(daw_engine::NativeKind::Poly, 0);
    assert_eq!(studio.project, before);
    assert_eq!(studio.history.revision(), revision, "no undo step");
    assert_eq!(studio.graph_compiles, compiles, "no graph rebuild");
    assert_eq!(studio.dirty, dirty, "no dirty project");
    assert!(studio.status.contains("no preview"), "{}", studio.status);
    assert!(studio.factory.previewer.error.is_some());
}

#[test]
fn preview_transport_keeps_its_item_stops_at_zero_and_loops_on_request() {
    let mut previewer = SamplePreviewer::default();
    let path = PathBuf::from("preview.ogg");
    previewer.track = Some(PreviewTrack {
        id: "native:rusty-syn-1:Mono Glide".into(),
        name: "SYN-1 · Mono Glide".into(),
        path: path.clone(),
        source_pack_root: None,
        presentation: None,
        hint: PreviewSoundHint::default(),
    });
    previewer.peaks = Some((path, Arc::from(vec![0.1_f32; 100]), 100));
    previewer.shared.playback.lock().unwrap().position = 40;
    assert_eq!(previewer.progress_fraction(), Some(0.4));
    previewer.set_loop(true);
    assert!(previewer.loop_enabled());
    previewer.stop();
    assert_eq!(previewer.shared.playback.lock().unwrap().position, 0);
    assert!(!previewer.is_playing());
    assert!(
        previewer.track().is_some(),
        "STOP keeps the item named for PLAY"
    );
}

#[test]
fn stopping_wins_over_an_in_flight_preview_callback() {
    let previewer = SamplePreviewer::default();
    let shared = &previewer.shared;
    // Hold the same guard a callback takes while it renders a block.
    let mut in_flight = shared.playback.lock().unwrap();
    in_flight.playing = true;
    in_flight.frames = Some(Arc::from(
        [StereoFrame {
            left: 1.0,
            right: 1.0,
        }; 8],
    ));
    let (stopping, started) = mpsc::channel();
    let (stopped, done) = mpsc::channel();
    std::thread::scope(|scope| {
        scope.spawn(move || {
            stopping.send(()).unwrap();
            shared.stop();
            stopped.send(()).unwrap();
        });
        started.recv().unwrap();
        let completed_before_callback = done.recv_timeout(Duration::from_millis(50));
        in_flight.position = 4;
        in_flight.playing = true;
        drop(in_flight);
        assert_eq!(
            completed_before_callback,
            Err(mpsc::RecvTimeoutError::Timeout)
        );
        done.recv().unwrap();
    });
    let mut output = [1.0; 4];
    shared.render(&mut output, 2);
    assert_eq!(output, [0.0; 4]);
    assert_eq!(shared.playback.lock().unwrap().position, 0);
    assert!(!previewer.is_playing());
}

#[test]
fn escape_cancels_a_preview_even_when_its_decode_is_ready() {
    let ctx = eg_test_context();
    let mut studio = Studio::with_sample_rate(44_100);
    let (send, receive) = mpsc::channel();
    studio.factory.previewer.loading = Some((PathBuf::from("preview.ogg"), receive));
    send.send(Ok(PreviewDecoded {
        frames: Arc::from([StereoFrame {
            left: 1.0,
            right: 1.0,
        }]),
        peaks: Arc::from(vec![1.0_f32]),
        tempo: None,
        matched: None,
    }))
    .unwrap();
    let _ = ctx.run(
        egui::RawInput {
            events: vec![egui::Event::Key {
                key: egui::Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
            ..Default::default()
        },
        |ctx| studio.poll_factory(ctx),
    );
    assert!(!studio.factory.previewer.is_active());
    assert_eq!(studio.status, "preview stopped");
}

#[test]
fn preview_block_stops_at_the_end_and_wraps_only_when_looping() {
    let frames = [
        StereoFrame {
            left: 1.0,
            right: 2.0,
        },
        StereoFrame {
            left: 3.0,
            right: 4.0,
        },
    ];
    let mut position = 0;
    let mut data = [0.0_f32; 8];
    assert!(!fill_preview_block(
        &mut data,
        2,
        &frames,
        0.5,
        false,
        &mut position
    ));
    assert_eq!(position, 2);
    assert_eq!(data, [0.5, 1.0, 1.5, 2.0, 0.0, 0.0, 0.0, 0.0]);
    let mut position = 0;
    let mut data = [0.0_f32; 8];
    assert!(fill_preview_block(
        &mut data,
        2,
        &frames,
        0.5,
        true,
        &mut position
    ));
    assert_eq!(
        position, 2,
        "two full loops leave the cursor at the loop end"
    );
    assert_eq!(data, [0.5, 1.0, 1.5, 2.0, 0.5, 1.0, 1.5, 2.0]);
    let mut position = 0;
    let mut mono = [0.0_f32; 4];
    assert!(fill_preview_block(
        &mut mono,
        1,
        &frames,
        1.0,
        true,
        &mut position
    ));
    assert_eq!(mono, [1.0, 3.0, 1.0, 3.0]);
    let mut position = 0;
    let mut empty = [0.0_f32; 2];
    assert!(!fill_preview_block(
        &mut empty,
        2,
        &[],
        1.0,
        true,
        &mut position
    ));
}

#[test]
fn a_missing_preview_is_reported_without_fake_player_state() {
    let creation = eframe::CreationContext::_new_kittest(egui::Context::default());
    let mut studio = Studio::new(&creation, None);
    let generation = studio.factory.previewer.output_generation();
    studio.start_factory_preview_with(
        "missing:id",
        "missing sound",
        None,
        None,
        PreviewSoundHint::default(),
    );
    assert!(studio.factory.previewer.track().is_none());
    assert!(!studio.factory.previewer.is_playing());
    assert!(
        studio
            .factory
            .previewer
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("no preview generated")
    );
    assert!(studio.status.contains("no preview for missing sound"));
    assert_ne!(studio.factory.previewer.output_generation().2, generation.2);
}

fn q18_plain_wav(tag: u16, channels: u16, rate: u32, bits: u16, frames: u32) -> Vec<u8> {
    let width = usize::from(bits).div_ceil(8).max(1);
    let frame_bytes = width * usize::from(channels).max(1);
    let data_bytes = frames as usize * frame_bytes;
    let mut wav = Vec::new();
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&((4 + 28 + 8 + data_bytes) as u32).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&20_u32.to_le_bytes());
    wav.extend_from_slice(&tag.to_le_bytes());
    wav.extend_from_slice(&channels.to_le_bytes());
    wav.extend_from_slice(&rate.to_le_bytes());
    wav.extend_from_slice(&(rate.saturating_mul(2)).to_le_bytes());
    wav.extend_from_slice(&((frame_bytes as u16).max(1)).to_le_bytes());
    wav.extend_from_slice(&bits.to_le_bytes());
    wav.extend_from_slice(&[0, 0, 0, 0]);
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&(data_bytes as u32).to_le_bytes());
    for frame in 0..frames {
        let sample = ((frame as f32 * 0.12).sin() * 15_000.0) as i16;
        let bytes = sample.to_le_bytes();
        for channel in 0..channels.max(1) {
            for byte in 0..width {
                wav.push(if byte < 2 {
                    bytes[byte]
                } else if channel == 0 {
                    0
                } else {
                    bytes[0]
                });
            }
        }
    }
    wav
}

fn q18_plain_stereo_24bit_wav(rate: u32, frames: u32, amplitude: f64) -> Vec<u8> {
    let data_bytes = frames as usize * 6;
    let mut wav = Vec::new();
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&((4 + 28 + 8 + data_bytes) as u32).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&20_u32.to_le_bytes());
    wav.extend_from_slice(&1_u16.to_le_bytes());
    wav.extend_from_slice(&2_u16.to_le_bytes());
    wav.extend_from_slice(&rate.to_le_bytes());
    wav.extend_from_slice(&(rate * 6).to_le_bytes());
    wav.extend_from_slice(&6_u16.to_le_bytes());
    wav.extend_from_slice(&24_u16.to_le_bytes());
    wav.extend_from_slice(&[0, 0, 0, 0]);
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&(data_bytes as u32).to_le_bytes());
    for frame in 0..frames {
        let phase = frame as f64 * 0.08;
        let left = (phase.sin() * amplitude * 8_388_607.0) as i32;
        let right = (phase.cos() * amplitude * 8_388_607.0) as i32;
        for sample in [left, right] {
            wav.extend_from_slice(&sample.to_le_bytes()[..3]);
        }
    }
    wav
}

fn q18_test_wav(path: &Path) {
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: 48_000,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut writer = hound::WavWriter::create(path, spec).unwrap();
    for frame in 0..4_800 {
        writer
            .write_sample(((frame as f32 * 0.08).sin() * 12_000.0) as i16)
            .unwrap();
    }
    writer.finalize().unwrap();
}

fn q18_temp_dir(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "rusty-q18-{label}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn q18_test_ogg(path: &Path) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let pcm: Vec<f32> = (0..4_800)
        .flat_map(|index| {
            let sample = (index as f32 * 0.08).sin() * 0.4;
            [sample, sample]
        })
        .collect();
    let ogg = daw_engine::preview_render::encode_ogg(&pcm, 48_000).unwrap();
    fs::write(path, ogg).unwrap();
}

fn q18_library(root: &Path) -> (ContentLibrary, PathBuf, PathBuf) {
    let ganjo_dir = root.join("ganjo");
    fs::create_dir_all(&ganjo_dir).unwrap();
    q18_test_wav(&ganjo_dir.join("tone.wav"));
    fs::write(
        ganjo_dir.join("ganjo.sfz"),
        "<region> sample=tone.wav key=60\n",
    )
    .unwrap();
    let kit_dir = root.join("octal-house-core");
    fs::create_dir_all(&kit_dir).unwrap();
    q18_test_wav(&kit_dir.join("kick.wav"));
    let library = ContentLibrary {
        root: root.to_path_buf(),
        packs: vec![
            InstalledPack {
                dir: ganjo_dir.clone(),
                manifest: daw_core::content::PackManifest {
                    id: "ganjo".into(),
                    name: "Ganjo".into(),
                    instruments: vec![InstrumentDef {
                        name: "ganjo".into(),
                        sfz: "ganjo.sfz".into(),
                        family: "Guitar".into(),
                        preview_role: String::new(),
                    }],
                    ..Default::default()
                },
                assets: Vec::new(),
            },
            InstalledPack {
                dir: kit_dir.clone(),
                manifest: daw_core::content::PackManifest {
                    id: "octal-house-core".into(),
                    name: "Octal".into(),
                    kits: vec![KitDef {
                        name: "Octal House 1".into(),
                        pads: vec![KitPadDef {
                            note: 36,
                            path: "kick.wav".into(),
                            role: "kick".into(),
                            choke: None,
                        }],
                        mapping: String::new(),
                        preview_role: String::new(),
                    }],
                    ..Default::default()
                },
                assets: Vec::new(),
            },
        ],
        errors: Vec::new(),
    };
    (library, ganjo_dir, kit_dir)
}

fn settle_raw_preview(studio: &mut Studio) {
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while studio.factory.previewer.is_resolving_raw() {
        studio.poll_preview_fallback();
        if !studio.factory.previewer.is_resolving_raw() {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "raw fallback resolution timed out"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn settle_preview_decode(studio: &mut Studio, ctx: &egui::Context) {
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while studio.factory.previewer.is_loading() {
        studio.poll_factory(ctx);
        if !studio.factory.previewer.is_loading() {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "preview decode worker completion timed out"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn load_preview_manifest_distinguishes_missing_and_corrupt_manifest() {
    let root = q18_temp_dir("manifest");
    let (missing, error) = load_preview_manifest(&root);
    assert!(missing.items.is_empty());
    assert!(
        error.is_none(),
        "an absent previews folder is not a broken manifest"
    );
    fs::create_dir_all(root.join("previews")).unwrap();
    fs::write(root.join("previews/manifest.json"), "{not json").unwrap();
    let (corrupt, error) = load_preview_manifest(&root);
    assert!(corrupt.items.is_empty());
    assert!(
        error.as_deref().unwrap_or_default().contains("Parse"),
        "{error:?}"
    );
    let link_root = q18_temp_dir("manifest-link");
    fs::create_dir_all(link_root.join("previews")).unwrap();
    std::os::unix::fs::symlink(
        link_root.join("defaults-to-missing-target"),
        link_root.join("previews/manifest.json"),
    )
    .unwrap();
    let (broken_link, error) = load_preview_manifest(&link_root);
    assert!(broken_link.items.is_empty());
    assert!(
        error.as_deref().unwrap_or_default().contains("Read"),
        "an existing broken manifest link must not look absent: {error:?}"
    );
    let _ = fs::remove_dir_all(&root);
    let _ = fs::remove_dir_all(&link_root);
}

#[test]
fn accepted_instrument_and_kit_rows_fall_back_to_raw_source_when_previews_are_missing() {
    let root = q18_temp_dir("raw-fallback");
    let (library, ganjo_dir, kit_dir) = q18_library(&root);
    let mut studio = Studio::with_sample_rate(48_000);
    studio.factory.library = Some(Arc::new(library));
    studio.factory.previews = Some(Arc::new(PreviewManifest::default()));
    studio.preview_factory_row(FactoryRow::Instrument(0, 0));
    assert!(
        studio.factory.previewer.is_resolving_raw(),
        "raw lookup must run off the UI thread first"
    );
    settle_raw_preview(&mut studio);
    let track = studio
        .factory
        .previewer
        .track()
        .expect("accepted instrument fallback");
    assert_eq!(track.id, "ganjo:instrument:ganjo.sfz");
    assert_eq!(
        track.path,
        ganjo_dir.join("tone.wav").canonicalize().unwrap()
    );
    assert_eq!(
        track.source_pack_root,
        Some(ganjo_dir.canonicalize().unwrap())
    );
    assert!(
        studio.status.contains("no generated preview"),
        "{}",
        studio.status
    );
    studio.preview_factory_row(FactoryRow::Kit(1, 0));
    settle_raw_preview(&mut studio);
    let track = studio
        .factory
        .previewer
        .track()
        .expect("kit raw pad fallback");
    assert_eq!(track.id, "octal-house-core:kit:Octal House 1");
    assert_eq!(track.path, kit_dir.join("kick.wav").canonicalize().unwrap());
    assert_eq!(
        track.source_pack_root,
        Some(kit_dir.canonicalize().unwrap())
    );
    assert!(
        studio.status.contains("no generated preview"),
        "{}",
        studio.status
    );
    drop(studio);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn rejected_instrument_row_gets_no_generated_or_raw_audio_and_stops_prior_preview() {
    let rejected = RecordedCatalogue::embedded()
        .patches()
        .iter()
        .find(|patch| !patch.accepted)
        .expect("a non-accepted catalogue row")
        .clone();
    let root = q18_temp_dir("rejected-row");
    let dir = root.join(&rejected.pack_id);
    fs::create_dir_all(&dir).unwrap();
    let rejected_id = instrument_id(&rejected.pack_id, &rejected.sfz_path);
    let stale_rel = "previews/rejected-stale.ogg";
    fs::create_dir_all(root.join("previews")).unwrap();
    fs::write(root.join(stale_rel), b"legacy preview audio").unwrap();
    let library = ContentLibrary {
        root: root.clone(),
        packs: vec![InstalledPack {
            dir: dir.clone(),
            manifest: daw_core::content::PackManifest {
                id: rejected.pack_id.clone(),
                name: "Unaccepted".into(),
                instruments: vec![InstrumentDef {
                    name: "unaccepted".into(),
                    sfz: rejected.sfz_path.clone(),
                    family: "Keys".into(),
                    preview_role: String::new(),
                }],
                ..Default::default()
            },
            assets: Vec::new(),
        }],
        errors: Vec::new(),
    };
    let mut studio = Studio::with_sample_rate(48_000);
    studio.factory.library = Some(Arc::new(library));
    studio.factory.previews = Some(Arc::new(PreviewManifest {
        items: vec![PreviewItem {
            id: rejected_id.clone(),
            path: stale_rel.into(),
            fingerprint: "0123456789abcdef".into(),
            ..Default::default()
        }],
        ..Default::default()
    }));
    studio.factory.previewer.track = Some(PreviewTrack {
        id: "previous".into(),
        name: "Previous".into(),
        path: root.join("previous.ogg"),
        source_pack_root: None,
        presentation: None,
        hint: PreviewSoundHint::default(),
    });
    studio
        .factory
        .previewer
        .shared
        .playback
        .lock()
        .unwrap()
        .playing = true;
    studio.preview_factory_row(FactoryRow::Instrument(0, 0));
    assert!(
        studio.factory.previewer.track().is_none(),
        "rejected row must clear the previous audition"
    );
    assert!(!studio.factory.previewer.is_playing());
    assert!(!studio.factory.previewer.is_resolving_raw());
    assert!(
        studio
            .factory
            .previewer
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("not an accepted recorded patch"),
        "{:?}",
        studio.factory.previewer.error
    );
    assert!(
        studio.status.contains("no preview for"),
        "{}",
        studio.status
    );
    drop(studio);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn generated_preview_is_used_before_the_instrument_raw_fallback() {
    let root = q18_temp_dir("precedence");
    let (library, ganjo_dir, _kit_dir) = q18_library(&root);
    let generated = root.join("previews/ganjo-custom.wav");
    fs::create_dir_all(generated.parent().unwrap()).unwrap();
    q18_test_wav(&generated);
    // An unavailable raw mapping must not be consulted when the generated
    // preview is already ready.
    fs::remove_file(ganjo_dir.join("ganjo.sfz")).unwrap();
    let mut studio = Studio::with_sample_rate(48_000);
    studio.factory.library = Some(Arc::new(library));
    studio.factory.previews = Some(Arc::new(PreviewManifest {
        items: vec![PreviewItem {
            id: "ganjo:instrument:ganjo.sfz".into(),
            path: "previews/ganjo-custom.wav".into(),
            fingerprint: "0123456789abcdef".into(),
            ..Default::default()
        }],
        ..Default::default()
    }));
    studio.factory.previewer.test_stream_ready = true;
    studio.preview_factory_row(FactoryRow::Instrument(0, 0));
    let track = studio.factory.previewer.track().expect("generated preview");
    assert_eq!(track.id, "ganjo:instrument:ganjo.sfz");
    assert_eq!(track.path, generated);
    assert!(
        studio.status.contains("loading preview"),
        "{}",
        studio.status
    );
    assert!(!studio.status.contains("playing"), "{}", studio.status);
    assert!(!studio.factory.previewer.is_resolving_raw());
    assert!(studio.factory.previewer.raw_worker.is_none());
    drop(studio);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn raw_fallback_resolution_cancels_and_keeps_the_newest_request() {
    let root = q18_temp_dir("raw-async");
    let (library, _ganjo_dir, kit_dir) = q18_library(&root);
    let mut studio = Studio::with_sample_rate(48_000);
    studio.factory.library = Some(Arc::new(library));
    studio.factory.previews = Some(Arc::new(PreviewManifest::default()));
    studio.preview_factory_row(FactoryRow::Instrument(0, 0));
    assert!(studio.factory.previewer.is_resolving_raw());
    studio.preview_factory_row(FactoryRow::Kit(1, 0));
    settle_raw_preview(&mut studio);
    let track = studio
        .factory
        .previewer
        .track()
        .expect("newest raw resolution");
    assert_eq!(track.id, "octal-house-core:kit:Octal House 1");
    assert_eq!(track.path, kit_dir.join("kick.wav").canonicalize().unwrap());
    studio.preview_factory_row(FactoryRow::Instrument(0, 0));
    studio.factory.previewer.stop();
    assert!(!studio.factory.previewer.is_resolving_raw());
    assert!(!studio.poll_preview_fallback());
    assert!(
        studio.factory.previewer.track().is_none(),
        "cancelled raw resolution never lands"
    );
    drop(studio);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn raw_fallback_rejects_escapes_unreadable_mappings_and_missing_includes() {
    let root = q18_temp_dir("source-errors");
    let pack_dir = root.join("ganjo");
    fs::create_dir_all(&pack_dir).unwrap();
    let outside = root.join("outside.wav");
    q18_test_wav(&outside);
    std::os::unix::fs::symlink(&outside, pack_dir.join("escape.wav")).unwrap();
    fs::write(
        pack_dir.join("ganjo.sfz"),
        "<region> sample=escape.wav key=60\n",
    )
    .unwrap();
    let inst = InstrumentDef {
        name: "ganjo".into(),
        sfz: "ganjo.sfz".into(),
        family: "Guitar".into(),
        preview_role: String::new(),
    };
    let installed = InstalledPack {
        dir: pack_dir.clone(),
        manifest: daw_core::content::PackManifest {
            id: "ganjo".into(),
            name: "Ganjo".into(),
            instruments: vec![inst.clone()],
            ..Default::default()
        },
        assets: Vec::new(),
    };
    let never = PreviewAtomicBool::new(false);
    let result = resolve_instrument_raw_fallback(&installed, &inst, &never);
    assert!(
        matches!(&result, RawFallbackResult::Error(message) if message.contains("is outside its pack")),
        "{result:?}"
    );
    fs::write(pack_dir.join("ganjo.sfz"), [0xff_u8, 0xfe, 0xfd]).unwrap();
    let result = resolve_instrument_raw_fallback(&installed, &inst, &never);
    assert!(
        matches!(&result, RawFallbackResult::Error(message) if message.contains("cannot read instrument mapping")),
        "{result:?}"
    );
    q18_test_wav(&pack_dir.join("tone.wav"));
    fs::write(
        pack_dir.join("ganjo.sfz"),
        "#include \"missing.inc\"\n<region> sample=tone.wav key=60\n",
    )
    .unwrap();
    let result = resolve_instrument_raw_fallback(&installed, &inst, &never);
    assert!(
        matches!(&result, RawFallbackResult::Error(message) if message.contains("include is unavailable") && message.contains("missing include")),
        "{result:?}"
    );
    let outside_include = root.join("outside.inc");
    fs::write(&outside_include, "<region> sample=tone.wav key=60\n").unwrap();
    std::os::unix::fs::symlink(&outside_include, pack_dir.join("escape.inc")).unwrap();
    fs::write(
        pack_dir.join("ganjo.sfz"),
        "#include \"escape.inc\"\n<region> sample=tone.wav key=60\n",
    )
    .unwrap();
    let result = resolve_instrument_raw_fallback(&installed, &inst, &never);
    assert!(
        matches!(&result, RawFallbackResult::Error(message) if message.contains("include is outside its pack")),
        "{result:?}"
    );
    let kit_dir = root.join("octal-house-core");
    fs::create_dir_all(&kit_dir).unwrap();
    std::os::unix::fs::symlink(&outside, kit_dir.join("escape.wav")).unwrap();
    let kit = KitDef {
        name: "Kit".into(),
        pads: vec![KitPadDef {
            note: 36,
            path: "escape.wav".into(),
            role: "kick".into(),
            choke: None,
        }],
        mapping: String::new(),
        preview_role: String::new(),
    };
    let kit_pack = InstalledPack {
        dir: kit_dir,
        manifest: daw_core::content::PackManifest {
            id: "octal-house-core".into(),
            name: "Octal".into(),
            kits: vec![kit.clone()],
            ..Default::default()
        },
        assets: Vec::new(),
    };
    let result = resolve_kit_raw_fallback(&kit_pack, &kit, &never);
    assert!(
        matches!(&result, RawFallbackResult::Error(message) if message.contains("kit pad is outside its pack")),
        "{result:?}"
    );
    // In-pack symlink is validated and delivered as its canonical path.
    let inside_link = pack_dir.join("link.wav");
    std::os::unix::fs::symlink(pack_dir.join("tone.wav"), &inside_link).unwrap();
    fs::write(
        pack_dir.join("ganjo.sfz"),
        "<region> sample=link.wav key=60\n",
    )
    .unwrap();
    let result = resolve_instrument_raw_fallback(&installed, &inst, &never);
    let expected = pack_dir.join("tone.wav").canonicalize().unwrap();
    let pack_root = pack_dir.canonicalize().unwrap();
    assert!(
        matches!(&result, RawFallbackResult::Audio(audio) if audio.path == expected && audio.pack_root == pack_root),
        "{result:?}"
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn plain_wav_with_20_byte_fmt_chunk_decodes_audible_preview_frames() {
    let root = q18_temp_dir("fmt20-wav");
    let path = root.join("ball-whistle.wav");
    let frames = 4_800_u32;
    let data_bytes = frames * 2;
    let mut wav = Vec::new();
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(4 + 28 + 8 + data_bytes).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&20_u32.to_le_bytes()); // length Symphonia rejects
    wav.extend_from_slice(&1_u16.to_le_bytes()); // PCM
    wav.extend_from_slice(&1_u16.to_le_bytes()); // mono
    wav.extend_from_slice(&44_100_u32.to_le_bytes());
    wav.extend_from_slice(&88_200_u32.to_le_bytes());
    wav.extend_from_slice(&2_u16.to_le_bytes());
    wav.extend_from_slice(&16_u16.to_le_bytes());
    wav.extend_from_slice(&[0, 0, 0, 0]);
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_bytes.to_le_bytes());
    for frame in 0..frames {
        let sample = ((frame as f32 * 0.12).sin() * 15_000.0) as i16;
        wav.extend_from_slice(&sample.to_le_bytes());
    }
    fs::write(&path, wav).unwrap();
    let decoded = decode_preview(&path, 48_000, None).expect("20-byte fmt WAV decodes");
    assert!(decoded.frames.len() > 4_000, "{}", decoded.frames.len());
    let peak = decoded.frames.iter().fold(0.0_f32, |peak, frame| {
        peak.max(frame.left.abs().max(frame.right.abs()))
    });
    assert!(peak > 0.1, "peak {peak}");
    assert!(decoded.peaks.iter().any(|peak| *peak > 0.1));
    let cancel = PreviewAtomicBool::new(true);
    let cancelled = decode_preview_job(&path, 48_000, None, &cancel);
    assert!(matches!(cancelled, Err(PreviewFailure::Cancelled)));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn plain_wav_fallback_rejects_unbounded_formats_and_cancels_during_resampling() {
    let root = q18_temp_dir("fmt20-bounds");
    // Unsupported channel count is rejected before allocating a frame buffer.
    let channels = root.join("channels.wav");
    fs::write(&channels, q18_plain_wav(1, 3, 48_000, 16, 120)).unwrap();
    let error = match decode_preview(&channels, 48_000, None) {
        Err(error) => error,
        Ok(_) => panic!("unsupported channel count must fail"),
    };
    assert!(error.contains("unsupported channel count"), "{error}");
    // Unsupported sample width is rejected before conversion.
    let width = root.join("width.wav");
    fs::write(&width, q18_plain_wav(1, 1, 48_000, 12, 120)).unwrap();
    let error = match decode_preview(&width, 48_000, None) {
        Err(error) => error,
        Ok(_) => panic!("unsupported sample width must fail"),
    };
    assert!(error.contains("unsupported sample format"), "{error}");
    // Malformed rate ratio fails through the existing workspace guard.
    let ratio = root.join("ratio.wav");
    fs::write(&ratio, q18_plain_wav(1, 1, 1, 16, 120)).unwrap();
    let error = match decode_preview(&ratio, 48_000, None) {
        Err(error) => error,
        Ok(_) => panic!("malformed sample-rate ratio must fail"),
    };
    assert!(error.contains("sample rate"), "{error}");
    // Mid-conversion cancellation stops a long 20-byte-fmt resampling job.
    let long = root.join("long-resample.wav");
    fs::write(&long, q18_plain_wav(1, 1, 44_100, 16, 20_000)).unwrap();
    let cancel = PreviewAtomicBool::new(false);
    let mut chunks = 0_usize;
    let mut delivered_frames = 0_usize;
    let mut consume = |frames: &[StereoFrame]| -> Result<(), daw_engine::AudioLoadError> {
        chunks += 1;
        delivered_frames += frames.len();
        cancel.store(true, Ordering::Release);
        Ok(())
    };
    let result = decode_plain_wav_preview(
        std::fs::File::open(&long).unwrap(),
        48_000,
        &cancel,
        &mut consume,
    );
    let error = result.expect_err("cancellation during conversion must stop the fallback");
    assert!(error.to_string().contains("preview cancelled"), "{error}");
    assert_eq!(
        chunks, 1,
        "the first converted chunk requested cancellation"
    );
    assert!(delivered_frames > 0);
    // Control: the same file without cancellation exceeds one chunk and decodes.
    let mut decoded = 0_usize;
    let never = PreviewAtomicBool::new(false);
    let mut consume = |frames: &[StereoFrame]| -> Result<(), daw_engine::AudioLoadError> {
        decoded += frames.len();
        Ok(())
    };
    decode_plain_wav_preview(
        std::fs::File::open(&long).unwrap(),
        48_000,
        &never,
        &mut consume,
    )
    .unwrap();
    assert!(decoded > delivered_frames);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn open_file_identity_survives_replacement_between_decoder_attempts() {
    let root = q18_temp_dir("open-identity");
    let in_pack = root.join("in-pack.wav");
    let external = root.join("external.wav");
    fs::write(&in_pack, q18_plain_stereo_24bit_wav(44_100, 4_800, 0.25)).unwrap();
    fs::write(&external, q18_plain_wav(1, 1, 48_000, 16, 2_400)).unwrap();
    let file = std::fs::File::open(&in_pack).unwrap();
    let cancel = PreviewAtomicBool::new(false);
    let replaced = std::cell::Cell::new(false);
    let decoded = decode_preview_file_with(&file, &in_pack, 48_000, None, &cancel, || {
        fs::remove_file(&in_pack).unwrap();
        std::os::unix::fs::symlink(&external, &in_pack).unwrap();
        replaced.set(true);
    })
    .expect("fallback must decode the originally opened in-pack descriptor");
    assert!(
        replaced.get(),
        "the decoder attempts were split by replacement"
    );
    assert!(
        decoded.frames.len() > 4_000,
        "original 44.1k source resampled to {} frames",
        decoded.frames.len()
    );
    let external_decoded = decode_preview(&in_pack, 48_000, None).unwrap();
    assert!(
        external_decoded.frames.len() < 3_000,
        "replacement external source is shorter ({} frames)",
        external_decoded.frames.len()
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn named_pipe_mapping_does_not_block_superseding_raw_lookup() {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    let root = q18_temp_dir("mapping-fifo");
    let (library, ganjo_dir, _kit_dir) = q18_library(&root);
    let sfz = ganjo_dir.join("ganjo.sfz");
    fs::remove_file(&sfz).unwrap();
    let c_path = CString::new(sfz.as_os_str().as_bytes()).unwrap();
    let created = unsafe { libc::mkfifo(c_path.as_ptr(), 0o600) };
    assert_eq!(created, 0, "mkfifo for test mapping");
    let mut studio = Studio::with_sample_rate(48_000);
    studio.factory.library = Some(Arc::new(library));
    studio.factory.previews = Some(Arc::new(PreviewManifest::default()));
    let (opened_tx, opened_rx) = mpsc::channel();
    set_text_read_hook(sfz.clone(), opened_tx);
    studio.preview_factory_row(FactoryRow::Instrument(0, 0));
    opened_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("first lookup must actually attempt to open the FIFO mapping");
    clear_text_read_hook();
    studio.preview_factory_row(FactoryRow::Kit(1, 0));
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    while studio.factory.previewer.is_resolving_raw() && std::time::Instant::now() < deadline {
        studio.poll_preview_fallback();
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(
        !studio.factory.previewer.is_resolving_raw(),
        "superseding valid lookup must finish after non-regular mapping is rejected"
    );
    let track = studio
        .factory
        .previewer
        .track()
        .expect("superseding kit lookup delivered");
    assert_eq!(track.id, "octal-house-core:kit:Octal House 1");
    drop(studio);
    fs::remove_file(&sfz).unwrap();

    // Oversized mapping files are rejected before reading unbounded content.
    let (library, ganjo_dir, _kit_dir) = q18_library(&root);
    let installed = &library.packs[0];
    let inst = &installed.manifest.instruments[0];
    let sfz = ganjo_dir.join("ganjo.sfz");
    let oversized = std::fs::File::create(&sfz).unwrap();
    oversized.set_len(MAX_SFZ_READ_BYTES as u64 + 1).unwrap();
    let never = PreviewAtomicBool::new(false);
    let result = resolve_instrument_raw_fallback(installed, inst, &never);
    assert!(
        matches!(&result, RawFallbackResult::Error(message) if message.contains("exceeds")),
        "{result:?}"
    );
    drop(oversized);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn mapping_and_include_open_validate_the_actual_descriptor_boundary() {
    let root = q18_temp_dir("mapping-descriptor-swap");
    let pack = root.join("pack");
    fs::create_dir_all(pack.join("sub")).unwrap();
    let outside = root.join("outside.sfz");
    fs::write(&outside, "<region> sample=external.wav key=60\n").unwrap();
    let mapping = pack.join("mapping.sfz");
    fs::write(&mapping, "<region> sample=internal.wav key=60\n").unwrap();
    let include = pack.join("sub/inc.sfz");
    fs::write(&include, "<region> sample=internal.wav key=60\n").unwrap();
    let pack_root = pack.canonicalize().unwrap();
    let never = PreviewAtomicBool::new(false);
    let mut budget = MAX_SFZ_READ_BYTES * 4;
    assert!(
        read_regular_text_bounded(
            &mapping,
            &pack_root,
            MAX_SFZ_READ_BYTES,
            &mut budget,
            &never
        )
        .unwrap()
        .contains("internal.wav")
    );

    // Simulate a path replaced after canonical validation: mapping and
    // include opens must verify the actual descriptor, never consume the
    // outside file.
    fs::remove_file(&mapping).unwrap();
    std::os::unix::fs::symlink(&outside, &mapping).unwrap();
    let mut budget = MAX_SFZ_READ_BYTES * 4;
    let error = read_regular_text_bounded(
        &mapping,
        &pack_root,
        MAX_SFZ_READ_BYTES,
        &mut budget,
        &never,
    )
    .unwrap_err();
    assert!(error.contains("is outside its pack"), "{error}");

    let outside_dir = root.join("outside-dir");
    fs::create_dir_all(&outside_dir).unwrap();
    fs::write(
        outside_dir.join("inc.sfz"),
        "<region> sample=external.wav key=60\n",
    )
    .unwrap();
    fs::remove_dir_all(pack.join("sub")).unwrap();
    std::os::unix::fs::symlink(&outside_dir, pack.join("sub")).unwrap();
    let mut budget = MAX_SFZ_READ_BYTES * 4;
    let error = read_regular_text_bounded(
        &include,
        &pack_root,
        MAX_SFZ_READ_BYTES,
        &mut budget,
        &never,
    )
    .unwrap_err();
    assert!(error.contains("is outside its pack"), "{error}");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn raw_fallback_replay_revalidates_pack_boundary_off_ui_thread() {
    let root = q18_temp_dir("raw-boundary-replay");
    let pack = root.join("pack");
    fs::create_dir_all(&pack).unwrap();
    let sample = pack.join("tone.wav");
    q18_test_wav(&sample);
    let outside = root.join("outside.wav");
    q18_test_wav(&outside);
    let installed = InstalledPack {
        dir: pack.clone(),
        manifest: daw_core::content::PackManifest {
            id: "ganjo".into(),
            name: "Ganjo".into(),
            ..Default::default()
        },
        assets: Vec::new(),
    };
    let inst = InstrumentDef {
        name: "ganjo".into(),
        sfz: "ganjo.sfz".into(),
        family: "Guitar".into(),
        preview_role: String::new(),
    };
    fs::write(pack.join("ganjo.sfz"), "<region> sample=tone.wav key=60\n").unwrap();
    let never = PreviewAtomicBool::new(false);
    let RawFallbackResult::Audio(audio) =
        resolve_instrument_raw_fallback(&installed, &inst, &never)
    else {
        panic!("accepted raw fallback must resolve");
    };
    assert_eq!(audio.path, sample.canonicalize().unwrap());
    assert_eq!(audio.pack_root, pack.canonicalize().unwrap());
    let make_job = |path: PathBuf, pack_root: PathBuf| {
        let (sender, receiver) = mpsc::channel();
        (
            PreviewJob {
                path,
                source_pack_root: Some(pack_root),
                rate: 48_000,
                tempo_match: None,
                cancel: Arc::new(PreviewAtomicBool::new(false)),
                result: sender,
            },
            receiver,
        )
    };
    // Control: the resolved in-pack source decodes through the worker.
    let (job, receiver) = make_job(audio.path.clone(), audio.pack_root.clone());
    execute_preview_job(&job);
    assert!(receiver.try_recv().unwrap().is_ok());
    // Stop then replace the canonical in-pack sample with an external symlink.
    fs::remove_file(&audio.path).unwrap();
    std::os::unix::fs::symlink(&outside, &audio.path).unwrap();
    let (job, receiver) = make_job(audio.path.clone(), audio.pack_root.clone());
    execute_preview_job(&job);
    let error = match receiver.try_recv().unwrap() {
        Err(error) => error,
        Ok(_) => panic!("external symlink must be rejected"),
    };
    assert!(
        error.contains("sound file is not a regular file") || error.contains("is outside its pack"),
        "{error}"
    );
    assert!(outside.is_file(), "external source remains untouched");
    // A symlinked parent directory escaping the pack is also rejected.
    fs::remove_file(&audio.path).unwrap();
    let outside_pack = root.join("outside-pack");
    fs::create_dir_all(&outside_pack).unwrap();
    q18_test_wav(&outside_pack.join("tone.wav"));
    fs::remove_file(pack.join("ganjo.sfz")).unwrap();
    fs::remove_dir(&pack).unwrap();
    std::os::unix::fs::symlink(&outside_pack, &pack).unwrap();
    let (job, receiver) = make_job(audio.path.clone(), audio.pack_root.clone());
    execute_preview_job(&job);
    let error = match receiver.try_recv().unwrap() {
        Err(error) => error,
        Ok(_) => panic!("escaping parent symlink must be rejected"),
    };
    assert!(error.contains("is outside its pack"), "{error}");
    fs::remove_file(&pack).unwrap();
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn raw_preview_status_distinguishes_loading_playback_and_terminal_failure() {
    let ctx = eg_test_context();
    let root = q18_temp_dir("raw-status");
    let (library, ganjo_dir, _kit_dir) = q18_library(&root);
    let manifest = PreviewManifest {
        items: vec![PreviewItem {
            id: "ganjo:instrument:ganjo.sfz".into(),
            path: "previews/missing-ganjo.ogg".into(),
            fingerprint: "0123456789abcdef".into(),
            ..Default::default()
        }],
        ..Default::default()
    };
    let mut studio = Studio::with_sample_rate(48_000);
    studio.factory.library = Some(Arc::new(library.clone()));
    studio.factory.previews = Some(Arc::new(manifest.clone()));
    studio.factory.previewer.test_stream_ready = true;

    // Initial mapping delivery is loading, not claimed playback. The
    // actual decode worker then promotes it to playing on success.
    studio.preview_factory_row(FactoryRow::Instrument(0, 0));
    settle_raw_preview(&mut studio);
    let track = studio.factory.previewer.track().cloned().expect("track");
    let presentation = track.presentation.clone().expect("raw presentation");
    assert!(
        presentation.loading_status.contains("loading raw preview")
            && presentation.loading_status.contains("preview file missing"),
        "{}",
        presentation.loading_status
    );
    assert!(
        !studio.status.contains("playing raw source")
            && !studio.status.contains("auditioning")
            && studio.status.contains("loading raw preview"),
        "{}",
        studio.status
    );
    settle_preview_decode(&mut studio, &ctx);
    assert!(
        studio.status.contains("playing raw preview")
            && studio.status.contains("preview file missing"),
        "{}",
        studio.status
    );
    assert!(!studio.status.contains("loading"), "{}", studio.status);

    // Actually decode an undecodable raw WAV through the worker; its
    // terminal failure reaches Studio.status with generated diagnostics.
    let tone = ganjo_dir.join("tone.wav");
    fs::write(&tone, b"not a decodable wav").unwrap();
    let mut failure_studio = Studio::with_sample_rate(48_000);
    failure_studio.factory.library = Some(Arc::new(library));
    failure_studio.factory.previews = Some(Arc::new(manifest));
    failure_studio.factory.previewer.test_stream_ready = true;
    failure_studio.preview_factory_row(FactoryRow::Instrument(0, 0));
    settle_raw_preview(&mut failure_studio);
    assert!(
        failure_studio.status.contains("loading raw preview"),
        "{}",
        failure_studio.status
    );
    settle_preview_decode(&mut failure_studio, &ctx);
    assert!(
        failure_studio.status.contains("raw preview failed"),
        "{}",
        failure_studio.status
    );
    assert!(
        failure_studio.status.contains("preview file is missing"),
        "{}",
        failure_studio.status
    );
    assert!(
        !failure_studio.status.contains("playing") && !failure_studio.status.contains("loading"),
        "{}",
        failure_studio.status
    );
    let error = failure_studio
        .factory
        .previewer
        .error
        .clone()
        .unwrap_or_default();
    assert!(error.contains("preview file is missing"), "{error}");
    assert!(
        error.contains("audio input") || error.contains("audio decoder"),
        "{error}"
    );
    drop(studio);
    drop(failure_studio);
    let _ = fs::remove_dir_all(&root);
}

fn fmt20_wav(rate: u32, declared_frames: u32, present_frames: u32) -> Vec<u8> {
    let declared_data = declared_frames * 2;
    let mut wav = Vec::new();
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(4 + 28 + 8 + declared_data).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&20_u32.to_le_bytes());
    wav.extend_from_slice(&1_u16.to_le_bytes());
    wav.extend_from_slice(&1_u16.to_le_bytes());
    wav.extend_from_slice(&rate.to_le_bytes());
    wav.extend_from_slice(&(rate * 2).to_le_bytes());
    wav.extend_from_slice(&2_u16.to_le_bytes());
    wav.extend_from_slice(&16_u16.to_le_bytes());
    wav.extend_from_slice(&[0, 0, 0, 0]);
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&declared_data.to_le_bytes());
    for frame in 0..present_frames {
        let sample = ((frame as f32 * 0.08).sin() * 15_000.0) as i16;
        wav.extend_from_slice(&sample.to_le_bytes());
    }
    wav
}

#[test]
fn plain_wav_fallback_rejects_truncated_data_but_keeps_prefix_completion() {
    let root = q18_temp_dir("wav-truncated");
    // Declared data extends beyond the file after a complete initial chunk.
    let truncated = root.join("truncated.wav");
    fs::write(&truncated, fmt20_wav(8_000, 100_000, 5_000)).unwrap();
    let error = match decode_preview(&truncated, 48_000, None) {
        Err(error) => error,
        Ok(_) => panic!("truncated WAV must fail decoding"),
    };
    assert!(error.contains("truncated data chunk"), "{error}");

    // Control: the same declared length is accepted when the file really
    // contains all declared audio.
    let complete = root.join("complete.wav");
    fs::write(&complete, fmt20_wav(8_000, 5_000, 5_000)).unwrap();
    assert!(decode_preview(&complete, 48_000, None).is_ok());

    // Intentional 60-second prefix completion stops before a later
    // truncated tail only because the preview limit was reached. The file
    // contains exactly the needed prefix frames (no overread beyond it).
    let never = PreviewAtomicBool::new(false);
    let prefix = root.join("prefix-exact.wav");
    fs::write(&prefix, fmt20_wav(8_000, 600_000, 480_000)).unwrap();
    let mut decoded = 0_usize;
    let mut consume = |frames: &[StereoFrame]| -> Result<(), daw_engine::AudioLoadError> {
        decoded += frames.len();
        Ok(())
    };
    decode_plain_wav_preview(
        std::fs::File::open(&prefix).unwrap(),
        8_000,
        &never,
        &mut consume,
    )
    .unwrap();
    assert_eq!(decoded, 8_000 * MAX_PREVIEW_SECONDS);

    // One frame short of the needed prefix is a terminal truncation.
    let short = root.join("prefix-short.wav");
    fs::write(&short, fmt20_wav(8_000, 600_000, 479_999)).unwrap();
    let mut consume =
        |_frames: &[StereoFrame]| -> Result<(), daw_engine::AudioLoadError> { Ok(()) };
    let error = decode_plain_wav_preview(
        std::fs::File::open(&short).unwrap(),
        8_000,
        &never,
        &mut consume,
    )
    .unwrap_err();
    assert!(
        error.to_string().contains("truncated data chunk"),
        "{error}"
    );

    // Resampled exact prefix and one-frame-short controls. 661,500 input
    // frames at 11,025 Hz produce exactly 480,000 frames at 8,000 Hz.
    let resampled_exact = root.join("resampled-exact.wav");
    fs::write(&resampled_exact, fmt20_wav(11_025, 700_000, 661_500)).unwrap();
    let mut decoded = 0_usize;
    let mut consume = |frames: &[StereoFrame]| -> Result<(), daw_engine::AudioLoadError> {
        decoded += frames.len();
        Ok(())
    };
    decode_plain_wav_preview(
        std::fs::File::open(&resampled_exact).unwrap(),
        8_000,
        &never,
        &mut consume,
    )
    .unwrap();
    assert_eq!(decoded, 8_000 * MAX_PREVIEW_SECONDS);
    let resampled_short = root.join("resampled-short.wav");
    fs::write(&resampled_short, fmt20_wav(11_025, 700_000, 661_499)).unwrap();
    let mut consume =
        |_frames: &[StereoFrame]| -> Result<(), daw_engine::AudioLoadError> { Ok(()) };
    let error = decode_plain_wav_preview(
        std::fs::File::open(&resampled_short).unwrap(),
        8_000,
        &never,
        &mut consume,
    )
    .unwrap_err();
    assert!(
        error.to_string().contains("truncated data chunk"),
        "{error}"
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn generated_and_ordinary_factory_auditions_report_actual_worker_and_stream_failures() {
    let ctx = eg_test_context();

    // An existing but undecodable generated preview must not remain
    // "previewing" after the real decode worker fails.
    let generated_root = q18_temp_dir("generated-bad-worker");
    let bad_ogg = generated_root.join("previews/ganjo/bad.ogg");
    fs::create_dir_all(bad_ogg.parent().unwrap()).unwrap();
    fs::write(&bad_ogg, b"not an Ogg Vorbis preview").unwrap();
    let generated_id = "ganjo:instrument:ganjo.sfz";
    let mut generated = Studio::with_sample_rate(48_000);
    generated.factory.library = Some(Arc::new(ContentLibrary {
        root: generated_root.clone(),
        packs: Vec::new(),
        errors: Vec::new(),
    }));
    generated.factory.previews = Some(Arc::new(PreviewManifest {
        items: vec![PreviewItem {
            id: generated_id.into(),
            path: "previews/ganjo/bad.ogg".into(),
            fingerprint: "0123456789abcdef".into(),
            ..Default::default()
        }],
        ..Default::default()
    }));
    generated.factory.previewer.test_stream_ready = true;
    generated.start_factory_preview_with(
        generated_id,
        "Ganjo",
        None,
        None,
        PreviewSoundHint::default(),
    );
    assert!(
        generated.status.contains("loading preview")
            && !generated.status.contains("previewing")
            && !generated.status.contains("playing"),
        "{}",
        generated.status
    );
    settle_preview_decode(&mut generated, &ctx);
    assert!(
        generated.status.contains("preview playback failed")
            && !generated.status.contains("playing")
            && !generated.status.contains("loading"),
        "{}",
        generated.status
    );
    let error = generated
        .factory
        .previewer
        .error
        .clone()
        .unwrap_or_default();
    assert!(
        error.contains("audio input") || error.contains("audio decoder"),
        "{error}"
    );

    // An ordinary factory one-shot with a missing generated preview and
    // an existing but undecodable raw file follows the same status path.
    let sound_root = q18_temp_dir("sound-bad-worker");
    let pack_dir = sound_root.join("p");
    fs::create_dir_all(&pack_dir).unwrap();
    fs::write(pack_dir.join("bad.wav"), b"not a decodable wav").unwrap();
    let asset_id = "p:bad";
    let mut sound = Studio::with_sample_rate(48_000);
    sound.factory.library = Some(Arc::new(ContentLibrary {
        root: sound_root.clone(),
        packs: vec![InstalledPack {
            dir: pack_dir,
            manifest: daw_core::content::PackManifest {
                id: "p".into(),
                name: "Fixture".into(),
                ..Default::default()
            },
            assets: vec![AssetRecord {
                id: asset_id.into(),
                name: "Bad One Shot".into(),
                path: "bad.wav".into(),
                kind: "one-shot".into(),
                ..Default::default()
            }],
        }],
        errors: Vec::new(),
    }));
    sound.factory.previews = Some(Arc::new(PreviewManifest {
        items: vec![PreviewItem {
            id: asset_id.into(),
            path: "previews/p/missing.ogg".into(),
            fingerprint: "0123456789abcdef".into(),
            ..Default::default()
        }],
        ..Default::default()
    }));
    sound.factory.previewer.test_stream_ready = true;
    sound.preview_factory_row(FactoryRow::Sound(0, 0));
    assert!(
        sound.status.contains("loading raw preview")
            && sound.status.contains("preview file missing")
            && !sound.status.contains("auditioning")
            && !sound.status.contains("playing"),
        "{}",
        sound.status
    );
    settle_preview_decode(&mut sound, &ctx);
    assert!(
        sound.status.contains("raw preview failed")
            && sound.status.contains("preview file missing")
            && !sound.status.contains("playing")
            && !sound.status.contains("loading"),
        "{}",
        sound.status
    );
    let error = sound.factory.previewer.error.clone().unwrap_or_default();
    assert!(error.contains("preview file is missing"), "{error}");
    assert!(
        error.contains("audio input") || error.contains("audio decoder"),
        "{error}"
    );

    // A stream error while a raw audition is still loading reaches the
    // same failure presentation instead of leaving a stale claim.
    let stream_root = q18_temp_dir("stream-error-worker");
    let (library, _ganjo_dir, _kit_dir) = q18_library(&stream_root);
    let mut interrupted = Studio::with_sample_rate(48_000);
    interrupted.factory.library = Some(Arc::new(library));
    interrupted.factory.previews = Some(Arc::new(PreviewManifest::default()));
    interrupted.factory.previewer.test_stream_ready = true;
    interrupted.preview_factory_row(FactoryRow::Instrument(0, 0));
    settle_raw_preview(&mut interrupted);
    assert!(
        interrupted.status.contains("loading raw preview"),
        "{}",
        interrupted.status
    );
    interrupted.factory.previewer.stream_error.store(
        interrupted.factory.previewer.stream_generation + 1,
        Ordering::Release,
    );
    interrupted.poll_factory(&ctx);
    assert!(
        interrupted.status.contains("raw preview failed")
            && interrupted.status.contains("audio output stopped")
            && !interrupted.status.contains("playing")
            && !interrupted.status.contains("loading"),
        "{}",
        interrupted.status
    );

    // Starting a newer factory audition clears the older completion and
    // reports only the new request's loading/playing state.
    let supersede_root = q18_temp_dir("supersede-preview");
    let (library, ganjo_dir, _kit_dir) = q18_library(&supersede_root);
    let second_ogg = supersede_root.join("previews/second.ogg");
    q18_test_ogg(&second_ogg);
    let mut superseding = Studio::with_sample_rate(48_000);
    superseding.factory.library = Some(Arc::new(library));
    superseding.factory.previews = Some(Arc::new(PreviewManifest {
        items: vec![PreviewItem {
            id: "fixture:second".into(),
            path: "previews/second.ogg".into(),
            fingerprint: "0123456789abcdef".into(),
            ..Default::default()
        }],
        ..Default::default()
    }));
    superseding.factory.previewer.test_stream_ready = true;
    superseding.start_factory_preview_with(
        "fixture:first",
        "First Sound",
        Some(ganjo_dir.join("tone.wav")),
        Some(ganjo_dir.canonicalize().unwrap()),
        PreviewSoundHint::default(),
    );
    assert!(
        superseding.status.contains("loading raw preview"),
        "{}",
        superseding.status
    );
    superseding.start_factory_preview_with(
        "fixture:second",
        "Second Sound",
        None,
        None,
        PreviewSoundHint::default(),
    );
    assert!(
        superseding
            .status
            .contains("loading preview for Second Sound")
            && !superseding.status.contains("First Sound"),
        "{}",
        superseding.status
    );
    settle_preview_decode(&mut superseding, &ctx);
    assert!(
        superseding
            .status
            .contains("playing preview for Second Sound")
            && !superseding.status.contains("failed"),
        "{}",
        superseding.status
    );
    assert!(
        superseding
            .factory
            .previewer
            .track()
            .is_some_and(|track| track.id == "fixture:second")
    );

    drop(second_ogg);
    drop(generated);
    drop(sound);
    drop(interrupted);
    drop(superseding);
    let _ = fs::remove_dir_all(&generated_root);
    let _ = fs::remove_dir_all(&sound_root);
    let _ = fs::remove_dir_all(&stream_root);
    let _ = fs::remove_dir_all(&supersede_root);
}

#[test]
fn ordinary_raw_factory_audio_uses_verified_nonblocking_open() {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    let ctx = eg_test_context();
    let root = q18_temp_dir("ordinary-raw-open");
    let pack_dir = root.join("p");
    fs::create_dir_all(&pack_dir).unwrap();
    let raw = pack_dir.join("raw.wav");
    q18_test_wav(&raw);
    let outside = root.join("outside.wav");
    q18_test_wav(&outside);
    let pack_root = pack_dir.canonicalize().unwrap();
    let asset = AssetRecord {
        id: "p:raw".into(),
        name: "Raw One Shot".into(),
        path: "raw.wav".into(),
        kind: "one-shot".into(),
        ..Default::default()
    };
    let make_studio = || {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.factory.library = Some(Arc::new(ContentLibrary {
            root: root.clone(),
            packs: vec![InstalledPack {
                dir: pack_dir.clone(),
                manifest: daw_core::content::PackManifest {
                    id: "p".into(),
                    name: "Fixture".into(),
                    ..Default::default()
                },
                assets: vec![asset.clone()],
            }],
            errors: Vec::new(),
        }));
        studio.factory.previews = Some(Arc::new(PreviewManifest::default()));
        studio.factory.previewer.test_stream_ready = true;
        studio
    };

    // A normal ordinary raw one-shot retains its canonical pack boundary
    // through playback/replay.
    let mut valid = make_studio();
    valid.preview_factory_row(FactoryRow::Sound(0, 0));
    let track = valid.factory.previewer.track().cloned().expect("raw track");
    assert_eq!(track.source_pack_root, Some(pack_root.clone()));
    assert!(
        valid.status.contains("loading raw preview"),
        "{}",
        valid.status
    );
    settle_preview_decode(&mut valid, &ctx);
    assert!(
        valid.status.contains("playing raw preview"),
        "{}",
        valid.status
    );
    // Replay reopens through the same canonical pack boundary.
    valid.factory.previewer.replay(None);
    settle_preview_decode(&mut valid, &ctx);
    assert!(
        valid.status.contains("playing raw preview"),
        "{}",
        valid.status
    );

    // A raw asset symlinked outside its pack must not be opened.
    fs::remove_file(&raw).unwrap();
    std::os::unix::fs::symlink(&outside, &raw).unwrap();
    let mut escaped = make_studio();
    escaped.preview_factory_row(FactoryRow::Sound(0, 0));
    settle_preview_decode(&mut escaped, &ctx);
    assert!(
        escaped.status.contains("raw preview failed")
            && !escaped.status.contains("playing raw preview"),
        "{}",
        escaped.status
    );
    let error = escaped.factory.previewer.error.clone().unwrap_or_default();
    assert!(
        error.contains("not a regular file") || error.contains("is outside its pack"),
        "{error}"
    );
    drop(escaped);

    // A FIFO substituted at the validated audio path must not block the
    // sole decode worker.
    fs::remove_file(&raw).unwrap();
    let c_path = CString::new(raw.as_os_str().as_bytes()).unwrap();
    // SAFETY: c_path is a NUL-terminated path that outlives the call.
    assert_eq!(unsafe { libc::mkfifo(c_path.as_ptr(), 0o600) }, 0);
    let (sender, receiver) = mpsc::channel();
    let job = PreviewJob {
        path: raw.clone(),
        source_pack_root: Some(pack_root.clone()),
        rate: 48_000,
        tempo_match: None,
        cancel: Arc::new(PreviewAtomicBool::new(false)),
        result: sender,
    };
    let started = std::time::Instant::now();
    execute_preview_job(&job);
    assert!(
        started.elapsed() < Duration::from_millis(500),
        "FIFO audio open must be nonblocking"
    );
    let error = match receiver.try_recv().unwrap() {
        Err(error) => error,
        Ok(_) => panic!("FIFO must not decode as audio"),
    };
    assert!(error.contains("not a regular file"), "{error}");

    // Deterministic substitution between pathname validation and the
    // actual open: the descriptor open itself must remain nonblocking.
    fs::remove_file(&raw).unwrap();
    q18_test_wav(&raw);
    let (sender, _receiver) = mpsc::channel();
    let job = PreviewJob {
        path: raw.clone(),
        source_pack_root: Some(pack_root.clone()),
        rate: 48_000,
        tempo_match: None,
        cancel: Arc::new(PreviewAtomicBool::new(false)),
        result: sender,
    };
    let started = std::time::Instant::now();
    let error = open_preview_source_before(&job, || {
        fs::remove_file(&raw).unwrap();
        let c_path = CString::new(raw.as_os_str().as_bytes()).unwrap();
        // SAFETY: c_path is a NUL-terminated path that outlives the call.
        assert_eq!(unsafe { libc::mkfifo(c_path.as_ptr(), 0o600) }, 0);
    })
    .unwrap_err();
    assert!(
        started.elapsed() < Duration::from_millis(500),
        "open-time FIFO substitution must not block"
    );
    assert!(error.contains("not a regular file"), "{error}");
    // The replay path retains the pack boundary and rejects a symlink
    // swapped in after the initial audition.
    fs::remove_file(&raw).unwrap();
    std::os::unix::fs::symlink(&outside, &raw).unwrap();
    let mut replay = valid;
    replay.factory.previewer.replay(None);
    settle_preview_decode(&mut replay, &ctx);
    assert!(
        !replay.status.contains("playing raw preview")
            && replay
                .factory
                .previewer
                .track()
                .is_some_and(|track| track.source_pack_root.as_ref() == Some(&pack_root)),
        "{}",
        replay.status
    );
    drop(replay);
    let _ = fs::remove_dir_all(&root);
}

/// People keep samples elsewhere and link them in. Only packs refuse links.
#[test]
fn a_linked_sample_of_the_user_still_previews() {
    let root = q18_temp_dir("linked-sample");
    let real = root.join("real.wav");
    q18_test_wav(&real);
    let linked = root.join("linked.wav");
    std::os::unix::fs::symlink(&real, &linked).unwrap();
    let play = |source_pack_root| {
        let (sender, receiver) = mpsc::channel();
        execute_preview_job(&PreviewJob {
            path: linked.clone(),
            source_pack_root,
            rate: 48_000,
            tempo_match: None,
            cancel: Arc::new(PreviewAtomicBool::new(false)),
            result: sender,
        });
        receiver.try_recv().unwrap().map(|sound| sound.frames.len())
    };
    assert_eq!(play(None), Ok(4_800));
    assert!(play(Some(root.canonicalize().unwrap())).is_err());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn stale_stream_error_and_raw_worker_start_failure_do_not_poison_new_audition() {
    let ctx = eg_test_context();
    let root = q18_temp_dir("stream-generation");
    let (library, _ganjo_dir, _kit_dir) = q18_library(&root);
    let mut studio = Studio::with_sample_rate(48_000);
    studio.factory.library = Some(Arc::new(library.clone()));
    studio.factory.previews = Some(Arc::new(PreviewManifest::default()));
    studio.factory.previewer.test_stream_ready = true;
    studio.preview_factory_row(FactoryRow::Instrument(0, 0));
    settle_raw_preview(&mut studio);
    assert!(
        studio.status.contains("loading raw preview"),
        "{}",
        studio.status
    );
    let first_generation = studio.factory.previewer.stream_generation;
    assert!(first_generation > 0);
    // Audition A's output callback failed before the next poll.
    studio
        .factory
        .previewer
        .stream_error
        .store(first_generation + 1, Ordering::Release);
    // Selecting audition B before polling must clear A's pending failure
    // and create a fresh stream generation.
    studio.preview_factory_row(FactoryRow::Kit(1, 0));
    // A late callback from A arrives while B is still resolving its raw
    // mapping and before B creates its pool stream; polling must ignore it.
    studio
        .factory
        .previewer
        .stream_error
        .store(first_generation + 1, Ordering::Release);
    studio.factory.previewer.poll();
    assert!(
        studio.status.contains("resolving raw source")
            && !studio.status.contains("failed")
            && !studio.status.contains("audio output stopped"),
        "{}",
        studio.status
    );
    settle_raw_preview(&mut studio);
    assert!(
        studio.factory.previewer.stream_generation > first_generation
            && studio.status.contains("loading raw preview")
            && !studio.status.contains("failed"),
        "{}",
        studio.status
    );
    // A very late callback from A's old stream must not fail B.
    studio
        .factory
        .previewer
        .stream_error
        .store(first_generation + 1, Ordering::Release);
    studio.poll_factory(&ctx);
    assert!(
        !studio.status.contains("failed") && !studio.status.contains("audio output stopped"),
        "{}",
        studio.status
    );
    settle_preview_decode(&mut studio, &ctx);
    assert!(
        studio.status.contains("playing raw preview"),
        "{}",
        studio.status
    );
    // A genuine failure of B's current stream still reaches status.
    let current_generation = studio.factory.previewer.stream_generation;
    studio
        .factory
        .previewer
        .stream_error
        .store(current_generation + 1, Ordering::Release);
    studio.poll_factory(&ctx);
    assert!(
        studio.status.contains("raw preview failed")
            && studio.status.contains("audio output stopped"),
        "{}",
        studio.status
    );
    drop(studio);

    // Immediate raw fallback worker startup failure must not leave a
    // permanent "resolving raw source" status.
    let mut failed_start = Studio::with_sample_rate(48_000);
    failed_start.factory.library = Some(Arc::new(library));
    failed_start.factory.previews = Some(Arc::new(PreviewManifest::default()));
    failed_start.factory.previewer.test_stream_ready = true;
    failed_start.factory.previewer.fail_raw_worker_spawn = true;
    failed_start.preview_factory_row(FactoryRow::Instrument(0, 0));
    assert!(!failed_start.factory.previewer.is_resolving_raw());
    assert!(
        failed_start.status.contains("raw preview lookup failed")
            && failed_start.status.contains("preview worker failed")
            && !failed_start.status.contains("resolving raw source"),
        "{}",
        failed_start.status
    );
    assert!(
        failed_start
            .factory
            .previewer
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("preview worker failed")
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn generated_preview_arriving_before_missing_source_delivery_wins() {
    let root = q18_temp_dir("late-generated");
    let (library, ganjo_dir, _) = q18_library(&root);
    fs::remove_file(ganjo_dir.join("ganjo.sfz")).unwrap();
    let id = "ganjo:instrument:ganjo.sfz";
    let relative = "previews/ganjo.ogg";
    let mut studio = Studio::with_sample_rate(48_000);
    studio.factory.library = Some(Arc::new(library));
    studio.factory.previews = Some(Arc::new(PreviewManifest {
        items: vec![PreviewItem {
            id: id.into(),
            path: relative.into(),
            fingerprint: "0123456789abcdef".into(),
            ..Default::default()
        }],
        ..Default::default()
    }));
    studio.factory.previewer.test_stream_ready = true;
    studio.preview_factory_row(FactoryRow::Instrument(0, 0));
    assert!(studio.factory.previewer.is_resolving_raw_id(id));

    // Keep the SFZ missing. Only the generated file appears before the
    // first UI poll, regardless of when the raw worker finishes.
    let generated = root.join(relative);
    q18_test_ogg(&generated);
    settle_raw_preview(&mut studio);
    let track = studio
        .factory
        .previewer
        .track()
        .expect("late generated preview");
    assert_eq!(track.id, id);
    assert_eq!(track.path, generated);
    assert_eq!(studio.status, "loading preview for Ganjo ganjo");
    settle_preview_decode(&mut studio, &eg_test_context());
    assert_eq!(studio.status, "playing preview for Ganjo ganjo");
    assert!(studio.factory.previewer.error.is_none());
    drop(studio);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn missing_mapping_outcome_stays_terminal_if_source_appears_before_delivery() {
    let root = q18_temp_dir("missing-terminal");
    let (library, ganjo_dir, _kit_dir) = q18_library(&root);
    let sfz = ganjo_dir.join("ganjo.sfz");
    fs::remove_file(&sfz).unwrap();
    let mut studio = Studio::with_sample_rate(48_000);
    studio.factory.library = Some(Arc::new(library));
    studio.factory.previews = Some(Arc::new(PreviewManifest::default()));
    let (sender, receiver) = mpsc::channel();
    sender
        .send(RawFallbackResult::MissingSource(sfz.clone()))
        .unwrap();
    studio.factory.previewer.raw_fallback = Some(RawFallbackPending {
        id: "ganjo:instrument:ganjo.sfz".into(),
        name: "Ganjo ganjo".into(),
        hint: PreviewSoundHint {
            loop_kind: Some(true),
            bpm: None,
        },
        receiver,
        cancel: Arc::new(PreviewAtomicBool::new(false)),
    });
    // The source appears after resolution but before the UI consumes it.
    fs::write(&sfz, "<region> sample=tone.wav key=60\n").unwrap();
    assert!(sfz.is_file());
    assert!(studio.poll_preview_fallback());
    assert!(
        studio.factory.previewer.track().is_none(),
        "missing mapping must stay terminal, not become raw audio"
    );
    assert!(
        studio
            .factory
            .previewer
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("source file is missing"),
        "{:?}",
        studio.factory.previewer.error
    );
    assert!(
        studio.status.contains("source file is missing"),
        "{}",
        studio.status
    );
    drop(studio);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn missing_raw_source_uses_ready_generated_preview() {
    let root = q18_temp_dir("missing-source-generated");
    let (library, ganjo_dir, _kit_dir) = q18_library(&root);
    let generated = root.join("previews/ganjo-custom.wav");
    fs::create_dir_all(generated.parent().unwrap()).unwrap();
    q18_test_wav(&generated);
    let sfz = ganjo_dir.join("ganjo.sfz");
    fs::remove_file(&sfz).unwrap();

    let mut studio = Studio::with_sample_rate(48_000);
    studio.factory.library = Some(Arc::new(library));
    studio.factory.previews = Some(Arc::new(PreviewManifest {
        items: vec![PreviewItem {
            id: "ganjo:instrument:ganjo.sfz".into(),
            path: "previews/ganjo-custom.wav".into(),
            fingerprint: "0123456789abcdef".into(),
            ..Default::default()
        }],
        ..Default::default()
    }));
    studio.factory.previewer.test_stream_ready = true;
    let (sender, receiver) = mpsc::channel();
    sender.send(RawFallbackResult::MissingSource(sfz)).unwrap();
    studio.factory.previewer.raw_fallback = Some(RawFallbackPending {
        id: "ganjo:instrument:ganjo.sfz".into(),
        name: "Ganjo ganjo".into(),
        hint: PreviewSoundHint {
            loop_kind: Some(true),
            bpm: None,
        },
        receiver,
        cancel: Arc::new(PreviewAtomicBool::new(false)),
    });

    assert!(studio.poll_preview_fallback());
    let track = studio.factory.previewer.track().expect("generated preview");
    assert_eq!(track.id, "ganjo:instrument:ganjo.sfz");
    assert_eq!(track.path, generated);
    assert!(studio.factory.previewer.error.is_none());
    assert!(
        studio.status.contains("loading preview"),
        "{}",
        studio.status
    );
    drop(studio);
    let _ = fs::remove_dir_all(&root);
}
#[test]
fn broken_generated_preview_diagnostic_survives_raw_mapping_error() {
    let root = q18_temp_dir("combined-diagnostics");
    let (library, ganjo_dir, _kit_dir) = q18_library(&root);
    fs::write(ganjo_dir.join("ganjo.sfz"), [0xff_u8, 0xfe, 0xfd]).unwrap();
    let mut studio = Studio::with_sample_rate(48_000);
    studio.factory.library = Some(Arc::new(library));
    studio.factory.previews = Some(Arc::new(PreviewManifest {
        items: vec![PreviewItem {
            id: "ganjo:instrument:ganjo.sfz".into(),
            path: "previews/missing-ganjo.ogg".into(),
            fingerprint: "0123456789abcdef".into(),
            ..Default::default()
        }],
        ..Default::default()
    }));
    studio.preview_factory_row(FactoryRow::Instrument(0, 0));
    settle_raw_preview(&mut studio);
    assert!(studio.factory.previewer.track().is_none());
    let error = studio.factory.previewer.error.clone().unwrap_or_default();
    assert!(error.contains("preview file is missing"), "{error}");
    assert!(error.contains("cannot read instrument mapping"), "{error}");
    assert!(
        studio.status.contains("preview file missing"),
        "{}",
        studio.status
    );
    assert!(
        studio.status.contains("source mapping failed"),
        "{}",
        studio.status
    );
    drop(studio);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn broken_preview_path_and_missing_source_asset_are_reported_distinctly() {
    let creation = eframe::CreationContext::_new_kittest(egui::Context::default());
    let mut studio = Studio::new(&creation, None);
    let root = q18_temp_dir("failure-paths");
    let raw = root.join("raw.wav");
    q18_test_wav(&raw);
    studio.factory.library = Some(Arc::new(ContentLibrary {
        root: root.clone(),
        packs: Vec::new(),
        errors: Vec::new(),
    }));
    studio.factory.previews = Some(Arc::new(PreviewManifest {
        items: vec![PreviewItem {
            id: "fixture:broken-preview".into(),
            path: "previews/missing-preview.ogg".into(),
            fingerprint: "0123456789abcdef".into(),
            ..Default::default()
        }],
        ..Default::default()
    }));
    studio.start_factory_preview_with(
        "fixture:broken-preview",
        "Broken Preview",
        None,
        None,
        PreviewSoundHint::default(),
    );
    assert!(studio.factory.previewer.track().is_none());
    assert_eq!(studio.status, "preview file missing for Broken Preview");
    assert!(
        studio
            .factory
            .previewer
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("preview file is missing"),
        "{:?}",
        studio.factory.previewer.error
    );
    studio.start_factory_preview_with(
        "fixture:missing-source",
        "Missing Source",
        Some(PathBuf::from("/definitely/not/installed/rusty-source.wav")),
        None,
        PreviewSoundHint::default(),
    );
    assert!(studio.factory.previewer.track().is_none());
    assert_eq!(studio.status, "Missing Source: source file is missing");
    assert!(
        studio
            .factory
            .previewer
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("source file is missing"),
        "{:?}",
        studio.factory.previewer.error
    );
    studio.factory.preview_error = Some("Parse manifest.json: expected value".into());
    studio.start_factory_preview_with(
        "fixture:no-manifest",
        "Unreadable Manifest",
        None,
        None,
        PreviewSoundHint::default(),
    );
    assert_eq!(
        studio.status,
        "preview manifest unreadable for Unreadable Manifest"
    );
    assert!(
        studio
            .factory
            .previewer
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("unreadable"),
        "{:?}",
        studio.factory.previewer.error
    );
    studio.start_factory_preview_with(
        "fixture:manifest-and-missing-source",
        "Broken Source",
        Some(root.join("missing.wav")),
        None,
        PreviewSoundHint::default(),
    );
    assert!(studio.factory.previewer.track().is_none());
    assert!(
        studio.status.contains("preview manifest unreadable")
            && studio.status.contains("source file is missing"),
        "{}",
        studio.status
    );
    let error = studio.factory.previewer.error.clone().unwrap_or_default();
    assert!(
        error.contains("preview manifest is unreadable")
            && error.contains("source file is missing"),
        "{error}"
    );
    studio.start_factory_preview_with(
        "fixture:manifest-raw-play",
        "Raw Still Plays",
        Some(raw.clone()),
        Some(root.canonicalize().unwrap()),
        PreviewSoundHint::default(),
    );
    let track = studio
        .factory
        .previewer
        .track()
        .expect("raw fallback plays");
    assert_eq!(track.path, raw);
    assert!(
        studio.status.contains("preview manifest unreadable"),
        "{}",
        studio.status
    );
    assert!(
        studio
            .factory
            .previewer
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("preview manifest is unreadable"),
        "{:?}",
        studio.factory.previewer.error
    );
    drop(studio);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn content_kits_fill_gm_pads_and_keep_chokes() {
    let kit = KitDef {
        name: "Test".into(),
        pads: vec![
            KitPadDef {
                note: 36,
                path: "k.wav".into(),
                role: "kick".into(),
                choke: None,
            },
            KitPadDef {
                note: 42,
                path: "ch.wav".into(),
                role: "closed hat".into(),
                choke: Some(1),
            },
            KitPadDef {
                note: 70,
                path: "x.wav".into(),
                role: "perc".into(),
                choke: None,
            },
        ],
        mapping: String::new(),
        preview_role: String::new(),
    };
    let rack = drum_rack_from_content_kit("pack", &kit);
    assert_eq!(
        rack.pads[0].sample,
        Some(SampleRef::Content {
            pack: "pack".into(),
            path: "k.wav".into()
        })
    );
    assert_eq!(rack.pads[6].choke, Some(1));
    assert!(
        rack.pads.iter().any(|p| p.sample
            == Some(SampleRef::Content {
                pack: "pack".into(),
                path: "x.wav".into()
            })),
        "a note outside the pads still gets a pad"
    );
}

#[test]
fn licence_filter_separates_families() {
    assert!(FactoryLicence::Cc0.accepts("CC0-1.0"));
    assert!(FactoryLicence::By.accepts("CC-BY-4.0"));
    assert!(!FactoryLicence::By.accepts("CC-BY-SA-3.0"));
    assert!(FactoryLicence::BySa.accepts("CC-BY-SA-3.0"));
}

#[test]
fn search_over_twenty_thousand_sounds_is_fast() {
    let assets: Vec<AssetRecord> = (0..20_000)
        .map(|i| AssetRecord {
            id: format!("p:{i}"),
            path: format!("Drums/kick-{i}.wav"),
            name: format!("Kick {i}"),
            kind: if i % 3 == 0 {
                "loop".into()
            } else {
                "one-shot".into()
            },
            family: "Drums".into(),
            tags: vec!["kick".into(), "punchy".into()],
            ..Default::default()
        })
        .collect();
    let library = ContentLibrary {
        root: PathBuf::from("/c"),
        packs: vec![InstalledPack {
            dir: PathBuf::from("/c/p"),
            manifest: daw_core::content::PackManifest {
                id: "p".into(),
                name: "P".into(),
                ..Default::default()
            },
            assets,
        }],
        errors: Vec::new(),
    };
    let mut ui = FactoryUi {
        library: Some(Arc::new(library)),
        ..FactoryUi {
            kind: FactoryKind::All,
            ..FactoryUi::default()
        }
    };
    let started = crate::studio::test_cpu::thread_cpu_time();
    ui.refresh_rows("kick 19");
    let elapsed = crate::studio::test_cpu::thread_cpu_time() - started;
    let expected = (0..20_000).filter(|i| i.to_string().contains("19")).count();
    assert_eq!(ui.rows.len(), expected);
    ui.kind = FactoryKind::Loops;
    ui.refresh_rows("");
    assert_eq!(ui.rows.len(), 6_667);
    assert!(
        elapsed < Duration::from_millis(250),
        "search took {elapsed:?}"
    );
}

#[test]
fn project_credits_name_each_pack_and_sharealike() {
    let mut project = Project::new("t", Tempo::from_bpm(120.0).unwrap());
    let mut track = Track::new(1, "Kit", TrackKind::Midi);
    let mut rack = DrumRackState::default();
    rack.pads[0].sample = Some(SampleRef::Content {
        pack: "sa".into(),
        path: "k.wav".into(),
    });
    track.instrument = Some(BuiltinInstrument::drum_rack(rack));
    project.tracks.push(track);
    let library = ContentLibrary {
        root: PathBuf::from("/c"),
        packs: vec![InstalledPack {
            dir: PathBuf::from("/c/sa"),
            manifest: daw_core::content::PackManifest {
                id: "sa".into(),
                name: "Share Kit".into(),
                attribution: "Share Kit by Someone, CC BY-SA 3.0.".into(),
                license: daw_core::content::PackLicense {
                    id: "CC-BY-SA-3.0".into(),
                    sharealike: true,
                    attribution_required: true,
                    url: String::new(),
                },
                ..Default::default()
            },
            assets: Vec::new(),
        }],
        errors: Vec::new(),
    };
    let text = project_credits(&project, &library);
    assert!(text.contains("Share Kit by Someone"), "{text}");
    assert!(text.contains("ShareAlike"), "{text}");
}

// ---------------------------------------------------------- 400-B load budget

fn wav_bytes(frames: usize) -> Vec<u8> {
    let data = (frames * 2) as u32;
    let mut out = Vec::new();
    out.extend(b"RIFF");
    out.extend((36 + data).to_le_bytes());
    out.extend(b"WAVEfmt ");
    out.extend(16u32.to_le_bytes());
    out.extend(1u16.to_le_bytes());
    out.extend(1u16.to_le_bytes());
    out.extend(44_100u32.to_le_bytes());
    out.extend(88_200u32.to_le_bytes());
    out.extend(2u16.to_le_bytes());
    out.extend(16u16.to_le_bytes());
    out.extend(b"data");
    out.extend(data.to_le_bytes());
    out.extend((0..frames).flat_map(|i| (((i % 50) as i16 - 25) * 300).to_le_bytes()));
    out
}

/// A one-sample instrument whose decoded size is exactly 1000 bytes.
fn fixture_instrument(dir: &Path, name: &str) -> SampleRef {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(dir.join(format!("{name}.wav")), wav_bytes(500)).unwrap();
    let sfz = dir.join(format!("{name}.sfz"));
    std::fs::write(&sfz, format!("<region> sample={name}.wav key=60\n")).unwrap();
    SampleRef::File { path: sfz }
}

fn fixture_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("rusty-400b-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

fn settle_all(cache: &mut MultiSampleCache) {
    while cache
        .slots
        .values()
        .any(|s| matches!(s, MultiSlot::Queued | MultiSlot::Loading(..)))
    {
        cache.wait_loading();
    }
}

#[test]
fn over_budget_load_fails_before_decoding_and_holds_no_memory() {
    let dir = fixture_dir("over");
    let big = fixture_instrument(&dir, "big");
    let mut cache = MultiSampleCache::with_budget(LoadBudget::new(500));
    assert!(cache.get(&big, true).is_none());
    let MultiStatus::Failed(error) = cache.status(&big) else {
        panic!("expected failure")
    };
    assert!(error.contains("nothing was loaded"), "{error}");
    assert_eq!(cache.budget_use().0, 0);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn aggregate_over_budget_refuses_the_second_and_keeps_the_first_playing() {
    let dir = fixture_dir("aggregate");
    let (a, b) = (fixture_instrument(&dir, "a"), fixture_instrument(&dir, "b"));
    let mut cache = MultiSampleCache::with_budget(LoadBudget::new(1500));
    assert!(cache.get(&a, true).is_some());
    assert_eq!(
        cache.budget_use().0,
        1000,
        "the estimate is replaced by the measured size"
    );
    assert!(cache.get(&b, true).is_none());
    assert!(matches!(cache.status(&b), MultiStatus::Failed(_)));
    assert!(
        matches!(cache.status(&a), MultiStatus::Ready(_)),
        "an active set is never evicted"
    );
    assert_eq!(cache.budget_use().0, 1000);
    // Freeing the first makes room for the second.
    cache.retain(&[]);
    assert_eq!(cache.budget_use().0, 0);
    assert!(cache.get(&b, true).is_some());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn loads_run_one_at_a_time_in_request_order() {
    let dir = fixture_dir("serial");
    let (a, b) = (fixture_instrument(&dir, "a"), fixture_instrument(&dir, "b"));
    let mut cache = MultiSampleCache::with_budget(LoadBudget::new(1 << 20));
    cache.request(&a);
    cache.request(&b);
    let loading = cache
        .slots
        .values()
        .filter(|s| matches!(s, MultiSlot::Loading(..)))
        .count();
    assert_eq!(loading, 1);
    assert!(matches!(cache.slots.get(&b), Some(MultiSlot::Queued)));
    settle_all(&mut cache);
    assert!(matches!(cache.status(&a), MultiStatus::Ready(_)));
    assert!(matches!(cache.status(&b), MultiStatus::Ready(_)));
    assert_eq!(cache.budget_use().0, 2000);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_choice_that_is_dropped_never_lands_and_frees_its_reservation() {
    let dir = fixture_dir("stale");
    let (a, b) = (fixture_instrument(&dir, "a"), fixture_instrument(&dir, "b"));
    let mut cache = MultiSampleCache::with_budget(LoadBudget::new(1 << 20));
    cache.request(&a);
    cache.request(&b);
    cache.retain(std::slice::from_ref(&b)); // the track moved on from a while it decodes
    settle_all(&mut cache);
    assert!(
        !cache.slots.contains_key(&a),
        "the stale result is discarded"
    );
    assert!(matches!(cache.status(&b), MultiStatus::Ready(_)));
    assert_eq!(cache.budget_use().0, 1000);
    let c = fixture_instrument(&dir, "c");
    let d = fixture_instrument(&dir, "d");
    cache.request(&c); // starts decoding at once
    cache.request(&d); // waits behind it
    cache.retain(std::slice::from_ref(&b));
    assert!(
        !cache.slots.contains_key(&d),
        "a queued request that is dropped never starts"
    );
    settle_all(&mut cache);
    assert!(
        !cache.slots.contains_key(&c),
        "the running one is discarded on arrival"
    );
    assert_eq!(cache.budget_use().0, 1000);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_failed_load_releases_its_reservation() {
    let missing = SampleRef::File {
        path: PathBuf::from("/nonexistent/rusty-400b/none.sfz"),
    };
    let mut cache = MultiSampleCache::with_budget(LoadBudget::new(1 << 20));
    assert!(cache.get(&missing, true).is_none());
    assert!(matches!(cache.status(&missing), MultiStatus::Failed(_)));
    assert_eq!(cache.budget_use().0, 0);
}

fn library_with(instruments: Vec<(&str, &str, &str)>) -> ContentLibrary {
    let mut by_pack: Vec<(String, Vec<InstrumentDef>)> = Vec::new();
    for (pack, name, sfz) in instruments {
        let def = InstrumentDef {
            name: name.into(),
            sfz: sfz.into(),
            family: "Piano".into(),
            preview_role: String::new(),
        };
        match by_pack.iter_mut().find(|(id, _)| id == pack) {
            Some((_, list)) => list.push(def),
            None => by_pack.push((pack.into(), vec![def])),
        }
    }
    ContentLibrary {
        root: PathBuf::from("/c"),
        packs: by_pack
            .into_iter()
            .map(|(id, instruments)| InstalledPack {
                dir: PathBuf::from(format!("/c/{id}")),
                manifest: daw_core::content::PackManifest {
                    id: id.clone(),
                    name: id,
                    instruments,
                    ..Default::default()
                },
                assets: Vec::new(),
            })
            .collect(),
        errors: Vec::new(),
    }
}

#[test]
fn real_mode_lists_only_accepted_catalogued_patches_and_filters_by_family() {
    let rejected = RecordedCatalogue::embedded()
        .patches()
        .iter()
        .find(|p| !p.accepted)
        .expect("a rejected patch");
    let library = library_with(vec![
        ("ganjo", "ganjo", "ganjo.sfz"),
        ("ganjo", "not catalogued", "other.sfz"),
        (
            rejected.pack_id.as_str(),
            "rejected",
            rejected.sfz_path.as_str(),
        ),
    ]);
    let mut ui = FactoryUi {
        library: Some(Arc::new(library)),
        ..FactoryUi::default()
    };
    assert_eq!(
        ui.kind,
        FactoryKind::Real,
        "the flagship browser opens on REAL"
    );
    ui.refresh_rows("");
    assert_eq!(ui.rows.len(), 1, "{:?}", ui.rows);
    ui.family = Some("guitars".into());
    ui.refresh_rows("");
    assert_eq!(ui.rows.len(), 1);
    ui.family = Some("brass".into());
    ui.refresh_rows("");
    assert!(ui.rows.is_empty());
    ui.family = None;
    ui.kind = FactoryKind::All;
    ui.refresh_rows("");
    assert!(
        ui.rows.len() > 1,
        "ALL still shows what the catalogue does not list"
    );
}

#[test]
fn loading_a_real_patch_is_one_undoable_assignment() {
    let mut studio = Studio::with_sample_rate(48_000);
    studio
        .project
        .tracks
        .push(Track::new(1, "Keys", TrackKind::Midi));
    studio.selected_track = Some(1);
    let selection = studio.editor_selection();
    studio
        .history
        .observe(&mut studio.project, selection, false);
    let before = studio.project.clone();
    studio.load_factory_instrument(Some(1), "ganjo", "ganjo.sfz", "Ganjo");
    let after = studio.project.clone();
    let selection = studio.editor_selection();
    studio
        .history
        .observe(&mut studio.project, selection, false);
    studio.history_step(false);
    assert_eq!(
        studio.project, before,
        "one undo restores the previous instrument"
    );
    studio.history_step(true);
    assert_eq!(studio.project, after, "redo brings the patch back");
    let loaded = studio
        .project
        .track_mut(1)
        .and_then(|t| t.instrument.clone())
        .and_then(|i| i.multisampler);
    let state = loaded.expect("a MULTI-SAMPLER was assigned");
    assert_eq!(
        state.sfz,
        Some(SampleRef::Content {
            pack: "ganjo".into(),
            path: "ganjo.sfz".into()
        })
    );
    assert_eq!(state.name, "Ganjo");
}

#[test]
fn a_missing_pack_names_the_pack_size_and_install_command() {
    let notice = missing_pack_notice("ganjo", "ganjo.sfz");
    assert!(notice.contains("\"ganjo\" is not installed"), "{notice}");
    assert!(notice.contains("MB of audio"), "{notice}");
    assert!(notice.contains("rusty_content.py build ganjo"), "{notice}");
    assert!(!missing_pack_notice("unknown-pack", "x.sfz").contains("MB of audio"));
}

// ---------------------------------------------------------- 460 cue preview

const PREVIEW_RATE: u32 = 48_000;

fn preview_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "rusty-460-preview-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// Decaying sine bursts on every beat at `bpm`, so both onset spacing and
/// pitch can be measured from the stretched preview.
fn beat_bursts(
    rate: u32,
    bpm: f64,
    beats: usize,
    burst_hz: f32,
    burst_frames: usize,
) -> Arc<[StereoFrame]> {
    let beat_frames = (rate as f64 * 60.0 / bpm).round() as usize;
    let mut frames = vec![StereoFrame::ZERO; beat_frames * beats];
    for beat in 0..beats {
        let start = beat * beat_frames;
        for offset in 0..burst_frames.min(beat_frames) {
            let env = (1.0 - offset as f32 / burst_frames as f32).max(0.0);
            let sample =
                (std::f32::consts::TAU * burst_hz * offset as f32 / rate as f32).sin() * 0.8 * env;
            frames[start + offset] = StereoFrame {
                left: sample,
                right: sample,
            };
        }
    }
    frames.into()
}

fn burst_onsets(frames: &[StereoFrame], threshold: f32, min_gap: usize) -> Vec<usize> {
    let mut onsets = Vec::new();
    let mut last: Option<usize> = None;
    let mut index = 0;
    while index < frames.len() {
        if frames[index].left.abs() > threshold
            && last.is_none_or(|previous| index >= previous + min_gap)
        {
            onsets.push(index);
            last = Some(index);
            index += min_gap;
        } else {
            index += 1;
        }
    }
    onsets
}

#[test]
fn tempo_match_scales_a_loop_to_the_playing_project_and_keeps_pitch() {
    let source = beat_bursts(PREVIEW_RATE, 90.0, 8, 1_000.0, 1_500);
    let request = TempoMatchRequest {
        project_bpm: 120.0,
        source_bpm: Some(90.0),
        loop_kind: Some(true),
    };
    let (matched, tempo, info) =
        prepare_preview_frames(source.clone(), PREVIEW_RATE, Some(&request));
    let info = info.expect("the loop matched the project tempo");
    assert_eq!(info.source_bpm, 90.0);
    assert_eq!(info.target_bpm, 120.0);
    assert!((info.speed - 4.0 / 3.0).abs() < 1.0e-6);
    assert!(tempo.is_some(), "tempo is measured for the player label");
    let expected = (source.len() as f64 / info.speed).round() as usize;
    assert!(
        matched.len().abs_diff(expected) <= 64,
        "stretched length {} vs expected {expected}",
        matched.len()
    );
    // 90 -> 120 BPM shortens every beat from 0.667 s to 0.5 s (24,000 frames).
    let onsets = burst_onsets(&matched, 0.08, 12_000);
    assert!(onsets.len() >= 6, "detected onsets: {onsets:?}");
    let span = (onsets[onsets.len() - 1] - onsets[0]) as f64;
    let mean_gap = span / (onsets.len() - 1) as f64;
    assert!(
        (mean_gap - 24_000.0).abs() <= 128.0,
        "mean beat gap {mean_gap:.1} frames, onsets {onsets:?}"
    );
    for pair in onsets.windows(2) {
        let gap = pair[1] - pair[0];
        assert!((gap as i64 - 24_000).abs() <= 512, "beat gap {gap} frames");
    }
    // The 1 kHz burst stays at 1 kHz; plain resampling to 1.333x would
    // move it to about 1.33 kHz. Measure zero crossings inside one burst.
    let second = onsets[1];
    let window = &matched[second + 200..second + 800];
    let crossings = window
        .windows(2)
        .filter(|pair| (pair[0].left >= 0.0) != (pair[1].left >= 0.0))
        .count();
    let seconds = (window.len() - 1) as f32 / PREVIEW_RATE as f32;
    let hz = crossings as f32 / (2.0 * seconds);
    assert!(
        (850.0..=1_150.0).contains(&hz),
        "stretched burst pitch {hz:.0} Hz"
    );

    // One-shots and already-matching tempos stay raw; unknown/out-of-range
    // ratios are left plain rather than failing the audition.
    let one_shot = TempoMatchRequest {
        loop_kind: Some(false),
        ..request.clone()
    };
    let (plain, _, info) = prepare_preview_frames(source.clone(), PREVIEW_RATE, Some(&one_shot));
    assert!(info.is_none());
    assert_eq!(plain.len(), source.len());
    let same = TempoMatchRequest {
        project_bpm: 90.0,
        ..request.clone()
    };
    let (plain, _, info) = prepare_preview_frames(source.clone(), PREVIEW_RATE, Some(&same));
    assert!(info.is_none());
    assert_eq!(plain.len(), source.len());
    let extreme = TempoMatchRequest {
        project_bpm: 400.0,
        ..request
    };
    let (plain, _, info) = prepare_preview_frames(source.clone(), PREVIEW_RATE, Some(&extreme));
    assert!(info.is_none());
    assert_eq!(plain.len(), source.len());
    // Stopped transport sends no request at all.
    assert_eq!(
        preview_tempo_request(false, 120.0, PreviewSoundHint::default()),
        None
    );
    assert_eq!(
        preview_tempo_request(
            true,
            120.0,
            PreviewSoundHint {
                loop_kind: Some(true),
                bpm: Some(90.0)
            }
        ),
        Some(TempoMatchRequest {
            project_bpm: 120.0,
            source_bpm: Some(90.0),
            loop_kind: Some(true)
        })
    );
}

fn write_preview_wav(path: &Path, rate: u32, frames: usize, hz: f32) {
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate: rate,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let mut writer = hound::WavWriter::create(path, spec).unwrap();
    for index in 0..frames {
        let sample = (std::f32::consts::TAU * hz * index as f32 / rate as f32).sin() * 0.4;
        writer.write_sample(sample).unwrap();
        writer.write_sample(sample).unwrap();
    }
    writer.finalize().unwrap();
}

#[test]
fn preview_tempo_follows_the_playhead_across_a_tempo_change() {
    let mut studio = Studio::with_sample_rate(PREVIEW_RATE);
    let mut map = daw_core::TempoMap::new(Tempo::from_bpm(120.0).unwrap());
    let change_tick = 4 * PPQ;
    map.insert(
        MusicalTime::from_ticks(change_tick),
        Tempo::from_bpm(90.0).unwrap(),
    )
    .unwrap();
    studio.project.tempo_map = map;
    studio.playing = true;
    studio.playhead_frame = 0;
    assert!((studio.preview_project_bpm() - 120.0).abs() < 1.0e-9);
    let change_frame = studio
        .project
        .tempo_map
        .sample_frame_at(MusicalTime::from_ticks(change_tick), PREVIEW_RATE)
        .unwrap();
    studio.playhead_frame = change_frame + PREVIEW_RATE as u64;
    let bpm = studio.preview_project_bpm();
    assert!(
        (bpm - 90.0).abs() < 1.0e-6,
        "the preview must follow the playhead tempo after the change, got {bpm}"
    );
    let request = studio
        .preview_tempo_request_for(PreviewSoundHint {
            loop_kind: Some(true),
            bpm: Some(90.0),
        })
        .expect("playing sends a tempo request");
    assert!((request.project_bpm - 90.0).abs() < 1.0e-6, "{request:?}");
}

#[test]
fn replay_recomputes_the_tempo_match_at_the_current_playhead() {
    let mut studio = Studio::with_sample_rate(PREVIEW_RATE);
    let mut map = daw_core::TempoMap::new(Tempo::from_bpm(120.0).unwrap());
    let change_tick = 4 * PPQ;
    map.insert(
        MusicalTime::from_ticks(change_tick),
        Tempo::from_bpm(90.0).unwrap(),
    )
    .unwrap();
    studio.project.tempo_map = map;
    studio.playing = true;
    studio.factory.previewer.track = Some(PreviewTrack {
        id: "p:loop".into(),
        name: "Loop".into(),
        path: PathBuf::from("loop.wav"),
        source_pack_root: None,
        presentation: None,
        hint: PreviewSoundHint {
            loop_kind: Some(true),
            bpm: None,
        },
    });
    studio.playhead_frame = 0;
    let first = studio
        .replay_preview_request()
        .expect("playing sends a request");
    assert!((first.project_bpm - 120.0).abs() < 1.0e-6);
    let change_frame = studio
        .project
        .tempo_map
        .sample_frame_at(MusicalTime::from_ticks(change_tick), PREVIEW_RATE)
        .unwrap();
    studio.playhead_frame = change_frame + PREVIEW_RATE as u64;
    let replay = studio
        .replay_preview_request()
        .expect("playing sends a request");
    assert!(
        (replay.project_bpm - 90.0).abs() < 1.0e-6,
        "replay must follow the current playhead tempo, got {replay:?}"
    );
    assert_eq!(replay.source_bpm, None);
    assert_eq!(replay.loop_kind, Some(true));
}

fn write_sparse_long_wav(dir: &Path, name: &str, rate: u32, minutes: usize) -> PathBuf {
    use std::io::Write as _;
    let path = dir.join(name);
    let input_frames = minutes * 60 * rate as usize;
    let data_len = (input_frames * 2) as u32;
    let mut header = Vec::new();
    header.extend(b"RIFF");
    header.extend((36 + data_len).to_le_bytes());
    header.extend(b"WAVEfmt ");
    header.extend(16u32.to_le_bytes());
    header.extend(1u16.to_le_bytes());
    header.extend(1u16.to_le_bytes());
    header.extend(rate.to_le_bytes());
    header.extend((rate * 2).to_le_bytes());
    header.extend(2u16.to_le_bytes());
    header.extend(16u16.to_le_bytes());
    header.extend(b"data");
    header.extend(data_len.to_le_bytes());
    let mut file = fs::File::create(&path).unwrap();
    file.write_all(&header).unwrap();
    file.set_len(header.len() as u64 + u64::from(data_len))
        .unwrap();
    path
}

fn preview_job_for_test(
    path: &Path,
    cancel: Arc<PreviewAtomicBool>,
) -> (PreviewJob, mpsc::Receiver<Result<PreviewDecoded, String>>) {
    let (sender, receiver) = mpsc::channel();
    (
        PreviewJob {
            path: path.to_owned(),
            source_pack_root: None,
            rate: PREVIEW_RATE,
            tempo_match: None,
            cancel,
            result: sender,
        },
        receiver,
    )
}

#[test]
fn long_preview_decodes_a_bounded_prefix_before_any_analysis() {
    let dir = preview_dir("long-prefix");
    let wav = write_sparse_long_wav(&dir, "thirty-minutes.wav", 8_000, 30);
    let input_frames = 30 * 60 * 8_000;
    // The decoder reads through duplicates of this handle, which share its
    // position, so the position afterwards is how far into the file it went.
    let file = fs::File::open(&wav).unwrap();
    let never = PreviewAtomicBool::new(false);
    let Ok(decoded) = decode_preview_job_from_file(&file, &wav, PREVIEW_RATE, None, &never) else {
        panic!("the long preview decodes");
    };
    let bytes_read = std::io::Seek::stream_position(&mut &file).unwrap();
    println!(
        "460 long preview: {bytes_read} bytes read of {input_frames} input frames for {} preview frames",
        decoded.frames.len()
    );
    assert_eq!(
        decoded.frames.len(),
        PREVIEW_RATE as usize * MAX_PREVIEW_SECONDS,
        "the preview keeps the bounded sixty-second prefix"
    );
    // Sixty seconds of mono 16-bit audio, and at most as much again read ahead.
    let prefix_bytes = MAX_PREVIEW_SECONDS as u64 * 8_000 * 2;
    assert!(
        (prefix_bytes..2 * prefix_bytes).contains(&bytes_read),
        "a long source must not be fully decoded before trimming: read {bytes_read} bytes for a {prefix_bytes}-byte prefix"
    );
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn cancelled_long_preview_stops_promptly_and_never_delivers_a_result() {
    let dir = preview_dir("cancel-long");
    let wav = write_sparse_long_wav(&dir, "thirty-minutes.wav", 8_000, 30);
    let cancel = Arc::new(PreviewAtomicBool::new(false));
    let (job, receiver) = preview_job_for_test(&wav, Arc::clone(&cancel));
    let (worker, stats) = PreviewWorker::spawn_with(execute_preview_job).unwrap();
    worker.queue.submit(job);
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    while stats.started.load(Ordering::Acquire) == 0 && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(
        stats.started.load(Ordering::Acquire),
        1,
        "the long decode started"
    );
    let cancelled_at = std::time::Instant::now();
    worker.queue.cancel_current();
    let deadline = cancelled_at + Duration::from_secs(3);
    while stats.cancelled.load(Ordering::Acquire) == 0 && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(2));
    }
    let stop_latency = cancelled_at.elapsed();
    println!("460 cancellation latency: {stop_latency:?} for a 30-minute source");
    assert_eq!(
        stats.cancelled.load(Ordering::Acquire),
        1,
        "cancelled job observed"
    );
    assert_eq!(
        stats.finished.load(Ordering::Acquire),
        0,
        "cancelled job is not a finished result"
    );
    assert!(
        stop_latency < Duration::from_millis(1_500),
        "cancellation latency {stop_latency:?}"
    );
    assert!(
        receiver.try_recv().is_err(),
        "a cancelled preview never delivers audio to the UI"
    );
    drop(worker);
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn a_pre_cancelled_preview_job_does_no_decode_or_analysis() {
    let cancel = PreviewAtomicBool::new(true);
    let started = std::time::Instant::now();
    let result = decode_preview_job(
        Path::new("/nonexistent/rusty-460-pre-cancelled.wav"),
        PREVIEW_RATE,
        None,
        &cancel,
    );
    assert!(matches!(result, Err(PreviewFailure::Cancelled)));
    assert!(started.elapsed() < Duration::from_millis(100));
}

#[test]
fn tempo_warp_checks_cancellation_while_rendering() {
    // 30 seconds of 1 kHz beat bursts: long enough for a real offline warp.
    let source = beat_bursts(PREVIEW_RATE, 90.0, 45, 1_000.0, 1_500);
    let cancel = Arc::new(PreviewAtomicBool::new(false));
    let canceller = Arc::clone(&cancel);
    let handle = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(5));
        canceller.store(true, Ordering::Release);
    });
    let started = std::time::Instant::now();
    let result = tempo_match_frames_cancellable(source, PREVIEW_RATE, 4.0 / 3.0, &cancel);
    let elapsed = started.elapsed();
    handle.join().unwrap();
    println!("460 warp cancellation latency: {elapsed:?}");
    assert!(
        matches!(result, Err(PreviewFailure::Cancelled)),
        "cancellation must stop the offline warp and discard its output"
    );
    assert!(
        elapsed < Duration::from_secs(2),
        "warp cancellation latency {elapsed:?}"
    );
}

#[test]
fn rapid_preview_requests_coalesce_to_one_pending_job_and_cancel_the_rest() {
    let queue = PreviewQueue::new();
    let mut receivers = Vec::new();
    let mut tokens = Vec::new();
    for index in 0..=50 {
        let token = Arc::new(PreviewAtomicBool::new(false));
        let (job, receiver) =
            preview_job_for_test(Path::new(&format!("rapid-{index}.wav")), Arc::clone(&token));
        queue.submit(job);
        receivers.push(receiver);
        tokens.push(token);
    }
    {
        let state = queue.state.lock().unwrap();
        assert_eq!(
            state.pending.as_ref().map(|job| job.path.clone()),
            Some(PathBuf::from("rapid-50.wav"))
        );
    }
    for index in 0..50 {
        assert!(
            tokens[index].load(Ordering::Acquire),
            "superseded request {index} cancelled"
        );
        assert!(
            matches!(receivers[index].try_recv(), Err(TryRecvError::Disconnected)),
            "superseded request {index} sender dropped"
        );
    }
    assert!(
        !tokens[50].load(Ordering::Acquire),
        "newest request stays live"
    );
    let job = queue.next_job().expect("newest job runs");
    assert_eq!(job.path, PathBuf::from("rapid-50.wav"));
    queue.cancel_current();
    assert!(
        tokens[50].load(Ordering::Acquire),
        "stop cancels the running job"
    );
    queue.shutdown();
    assert!(queue.next_job().is_none());
}

#[test]
fn preview_worker_runs_one_job_at_a_time_and_cancels_superseded_work() {
    let (entered, entered_rx) = mpsc::channel::<PathBuf>();
    let (worker, stats) = PreviewWorker::spawn_with(move |job| {
        entered.send(job.path.clone()).unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !preview_cancelled(&job.cancel) && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(1));
        }
    })
    .unwrap();
    let first_cancel = Arc::new(PreviewAtomicBool::new(false));
    let (first, _first_rx) =
        preview_job_for_test(Path::new("first.wav"), Arc::clone(&first_cancel));
    worker.queue.submit(first);
    assert_eq!(
        entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
        PathBuf::from("first.wav")
    );
    let second_cancel = Arc::new(PreviewAtomicBool::new(false));
    let (second, _second_rx) =
        preview_job_for_test(Path::new("second.wav"), Arc::clone(&second_cancel));
    worker.queue.submit(second);
    assert_eq!(
        entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
        PathBuf::from("second.wav")
    );
    assert_eq!(
        stats.started.load(Ordering::Acquire),
        2,
        "both requests ran, in order"
    );
    assert_eq!(
        stats.active.load(Ordering::Acquire),
        1,
        "only the newer request is active"
    );
    assert_eq!(
        stats.max_active.load(Ordering::Acquire),
        1,
        "never more than one job active"
    );
    assert!(
        first_cancel.load(Ordering::Acquire),
        "running request cancelled"
    );
    assert!(
        !second_cancel.load(Ordering::Acquire),
        "new request stays live"
    );
    worker.queue.cancel_current();
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    while stats.active.load(Ordering::Acquire) != 0 && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(stats.active.load(Ordering::Acquire), 0);
    assert_eq!(
        stats.cancelled.load(Ordering::Acquire),
        2,
        "both superseded jobs observed cancellation"
    );
    println!(
        "460 rapid supersession: started {} max_active {} cancelled {}",
        stats.started.load(Ordering::Acquire),
        stats.max_active.load(Ordering::Acquire),
        stats.cancelled.load(Ordering::Acquire)
    );
    drop(worker);
}

#[test]
fn previewer_teardown_does_not_wait_for_a_blocked_file_read() {
    let (read_started_tx, read_started_rx) = mpsc::channel::<()>();
    let (release_read_tx, release_read_rx) = mpsc::channel::<()>();
    // Inject a read that blocks inside the real job pipeline until this
    // test releases it, like File::open/read on a stalled removable or
    // network library mount.
    let (worker, stats) = PreviewWorker::spawn_with(move |job| {
        execute_preview_job_with(job, |_path, _rate, _tempo_match, _cancel| {
            let _ = read_started_tx.send(());
            let _ = release_read_rx.recv();
            Err(PreviewFailure::Message("blocked read returned".into()))
        });
    })
    .unwrap();
    let (current_job, current_rx) = preview_job_for_test(
        Path::new("stalled-removable.wav"),
        Arc::new(PreviewAtomicBool::new(false)),
    );
    let current_cancel = Arc::clone(&current_job.cancel);
    let (pending_job, pending_rx) = preview_job_for_test(
        Path::new("queued-after-stall.wav"),
        Arc::new(PreviewAtomicBool::new(false)),
    );
    let pending_cancel = Arc::clone(&pending_job.cancel);
    worker.queue.submit(current_job);
    read_started_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("the injected blocked read entered");
    worker.queue.submit(pending_job);

    let mut previewer = SamplePreviewer::default();
    previewer.loading = Some((PathBuf::from("stalled-removable.wav"), current_rx));
    previewer.current_cancel = Some(Arc::clone(&current_cancel));
    previewer.worker = Some(worker);

    let (teardown_tx, teardown_rx) = mpsc::channel::<Duration>();
    let teardown = std::thread::spawn(move || {
        let started = std::time::Instant::now();
        drop(previewer);
        let _ = teardown_tx.send(started.elapsed());
    });
    let elapsed = match teardown_rx.recv_timeout(Duration::from_millis(1_000)) {
        Ok(elapsed) => elapsed,
        Err(_) => {
            // Release the stalled read so a joining implementation fails
            // cleanly instead of hanging the test or leaking its thread.
            let _ = release_read_tx.send(());
            let _ = teardown.join();
            panic!("SamplePreviewer teardown waited for the blocked file read");
        }
    };
    teardown.join().unwrap();
    println!("460 blocked-read teardown latency: {elapsed:?}");
    assert!(
        elapsed < Duration::from_millis(250),
        "UI teardown must not wait for blocked I/O: {elapsed:?}"
    );
    assert!(
        current_cancel.load(Ordering::Acquire),
        "running read cancelled"
    );
    assert!(
        pending_cancel.load(Ordering::Acquire),
        "queued preview cancelled"
    );
    assert_eq!(stats.started.load(Ordering::Acquire), 1);
    assert_eq!(
        stats.active.load(Ordering::Acquire),
        1,
        "worker is still blocked in the read"
    );
    assert_eq!(
        stats.exited.load(Ordering::Acquire),
        0,
        "teardown must not join the blocked worker"
    );
    assert!(
        matches!(pending_rx.try_recv(), Err(TryRecvError::Disconnected)),
        "the queued preview's sender is dropped on shutdown"
    );

    // Let the stalled syscall return: the single detached worker must
    // observe shutdown/cancellation, exit once, and never start the
    // queued job.
    release_read_tx.send(()).unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    while stats.exited.load(Ordering::Acquire) == 0 && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(
        stats.exited.load(Ordering::Acquire),
        1,
        "worker exits after the blocked read returns"
    );
    assert_eq!(
        stats.started.load(Ordering::Acquire),
        1,
        "queued job never starts after teardown"
    );
    assert_eq!(
        stats.finished.load(Ordering::Acquire),
        0,
        "no finished result after teardown"
    );
    assert_eq!(
        stats.cancelled.load(Ordering::Acquire),
        1,
        "blocked job observed cancellation"
    );
    assert!(matches!(
        pending_rx.try_recv(),
        Err(TryRecvError::Disconnected)
    ));
}

#[test]
fn repeated_previewer_teardown_exits_each_worker_without_accumulating_threads() {
    for index in 0..16 {
        let (worker, stats) = PreviewWorker::spawn_with(execute_preview_job).unwrap();
        let (job, _receiver) = preview_job_for_test(
            Path::new(&format!("missing-teardown-{index}.wav")),
            Arc::new(PreviewAtomicBool::new(false)),
        );
        worker.queue.submit(job);
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while stats.finished.load(Ordering::Acquire) == 0
            && stats.cancelled.load(Ordering::Acquire) == 0
            && std::time::Instant::now() < deadline
        {
            std::thread::sleep(Duration::from_millis(1));
        }
        let mut previewer = SamplePreviewer::default();
        previewer.worker = Some(worker);
        let started = std::time::Instant::now();
        drop(previewer);
        assert!(
            started.elapsed() < Duration::from_millis(100),
            "teardown {index} stalled: {:?}",
            started.elapsed()
        );
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while stats.exited.load(Ordering::Acquire) == 0 && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(
            stats.exited.load(Ordering::Acquire),
            1,
            "worker {index} exited"
        );
    }
}

#[test]
fn preview_callback_never_blocks_when_the_playback_lock_is_held() {
    let previewer = SamplePreviewer::default();
    let guard = previewer.shared.playback.lock().unwrap();
    let started = std::time::Instant::now();
    let mut output = [1.0_f32; 8];
    previewer.shared.render(&mut output, 2);
    assert_eq!(output, [0.0; 8], "a contended callback renders silence");
    assert!(
        started.elapsed() < Duration::from_millis(50),
        "the callback must not wait"
    );
    drop(guard);
}

#[test]
fn decoding_a_loop_measures_tempo_and_computes_waveform_peaks_off_thread() {
    let dir = preview_dir("decode");
    let wav = dir.join("loop90.wav");
    // 8 beats at 90 BPM = 5.333 s.
    write_preview_wav(&wav, PREVIEW_RATE, 256_000, 440.0);
    let request = TempoMatchRequest {
        project_bpm: 120.0,
        source_bpm: Some(90.0),
        loop_kind: Some(true),
    };
    let decoded = decode_preview(&wav, PREVIEW_RATE, Some(&request)).unwrap();
    assert!(!decoded.frames.is_empty());
    assert!(
        decoded.frames.len() < 256_000,
        "tempo match shortened the loop"
    );
    assert!(decoded.matched.is_some());
    assert!(!decoded.peaks.is_empty() && decoded.peaks.len() <= 384);
    let loudest = decoded.peaks.iter().copied().fold(0.0_f32, f32::max);
    assert!(
        loudest > 0.1,
        "waveform peaks reflect the real audio: {loudest}"
    );
    assert!(decoded.tempo.is_some());
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn cue_level_scales_only_the_dedicated_preview_output() {
    let shared = PreviewShared::default();
    shared
        .volume_bits
        .store(0.7_f32.to_bits(), Ordering::Relaxed);
    let frames: Arc<[StereoFrame]> = Arc::from([
        StereoFrame {
            left: 1.0,
            right: -2.0,
        },
        StereoFrame {
            left: 0.5,
            right: 0.25,
        },
    ]);
    *shared.playback.lock().unwrap() = PreviewPlayback {
        frames: Some(frames),
        position: 0,
        playing: true,
    };
    let mut block = [0.0_f32; 8];
    shared.render(&mut block, 2);
    assert_eq!(&block[..4], &[0.7, -1.4, 0.35, 0.175]);
    shared
        .volume_bits
        .store(0.25_f32.to_bits(), Ordering::Relaxed);
    shared.stop();
    *shared.playback.lock().unwrap() = PreviewPlayback {
        frames: Some(Arc::from([StereoFrame {
            left: 1.0,
            right: 1.0,
        }])),
        position: 0,
        playing: true,
    };
    let mut block = [0.0_f32; 2];
    shared.render(&mut block, 2);
    assert_eq!(
        block,
        [0.25, 0.25],
        "cue level is the only gain on the cue path"
    );
}

#[test]
fn cue_audio_never_reaches_an_exported_stem() {
    let dir = preview_dir("cue-stem");
    let evidence = std::env::var_os("RUSTY_460_EVIDENCE").map(PathBuf::from);
    let out_dir = evidence.unwrap_or_else(|| dir.clone());
    fs::create_dir_all(&out_dir).unwrap();
    let loop_wav = dir.join("stem-source.wav");
    write_preview_wav(&loop_wav, PREVIEW_RATE, PREVIEW_RATE as usize, 220.0);
    let mut studio = Studio::with_sample_rate(PREVIEW_RATE);
    studio.view = View::Arrangement;
    studio.project = Project::new("cue-proof", Tempo::from_bpm(120.0).unwrap());
    studio.decode_cached(&loop_wav).unwrap();
    let mut track = Track::new(91, "TONE", TrackKind::Audio);
    let ticks = PPQ * 2;
    track.clips.push(Clip {
        id: 700,
        start: MusicalTime::ZERO,
        duration: MusicalTime::from_ticks(ticks),
        kind: ClipKind::Audio(AudioClip::new(loop_wav.clone())),
        scale_override: None,
        envelopes: Vec::new(),
        session_capture: None,
        take_id: None,
        groove: None,
        color: None,
    });
    studio.project.tracks.push(track);
    studio.next_id = 1_000;
    let frames = studio.tick_to_frame(ticks);
    assert!(frames > 0);
    let before_project = studio.project.clone();

    let base_path = out_dir.join("stem-before-cue.wav");
    let schedule = studio.compiled_arrangement_schedule();
    let graph = studio.compiled_graph_with_live(false).unwrap();
    let peak = render_mix_to_wav(graph, &schedule, frames, &base_path, PREVIEW_RATE).unwrap();
    assert!(peak > 0.01, "the synthetic stem has real signal: {peak}");
    let bytes_before = fs::read(&base_path).unwrap();

    // A loud 1 kHz cue voice in the separate preview stream, playing at
    // 70% while the stem renders again.
    let cue_frames: Arc<[StereoFrame]> = (0..PREVIEW_RATE as usize)
        .map(|index| {
            let sample =
                (std::f32::consts::TAU * 1_000.0 * index as f32 / PREVIEW_RATE as f32).sin() * 0.5;
            StereoFrame {
                left: sample,
                right: sample,
            }
        })
        .collect::<Vec<_>>()
        .into();
    studio.factory.volume = 0.7;
    studio.factory.previewer.set_volume(0.7);
    studio.factory.previewer.track = Some(PreviewTrack {
        id: "cue:proof".into(),
        name: "cue proof tone".into(),
        path: loop_wav.clone(),
        source_pack_root: None,
        presentation: None,
        hint: PreviewSoundHint::default(),
    });
    studio.factory.previewer.peaks = Some((
        loop_wav.clone(),
        native_sample_peaks(&cue_frames),
        cue_frames.len(),
    ));
    *studio.factory.previewer.shared.playback.lock().unwrap() = PreviewPlayback {
        frames: Some(Arc::clone(&cue_frames)),
        position: 0,
        playing: true,
    };
    assert!(studio.factory.previewer.is_playing());
    let mut cue_block = vec![0.0_f32; 512 * 2];
    studio.factory.previewer.shared.render(&mut cue_block, 2);
    let cue_peak = cue_block
        .iter()
        .fold(0.0_f32, |peak, sample| peak.max(sample.abs()));
    assert!(
        cue_peak > 0.2,
        "the cue stream is audibly active: {cue_peak}"
    );

    let with_cue_path = out_dir.join("stem-with-cue.wav");
    let schedule = studio.compiled_arrangement_schedule();
    let graph = studio.compiled_graph_with_live(false).unwrap();
    render_mix_to_wav(graph, &schedule, frames, &with_cue_path, PREVIEW_RATE).unwrap();
    let bytes_after = fs::read(&with_cue_path).unwrap();
    assert_eq!(
        bytes_before, bytes_after,
        "cue audio must not reach a rendered stem"
    );
    assert_eq!(
        studio.project, before_project,
        "previewing never edits the project"
    );
    assert!(
        studio.factory.previewer.is_playing(),
        "the cue stayed active through the export"
    );

    // Save a short cue capture next to the stem pair as synthetic audio
    // evidence (private temp only unless the evidence directory is set).
    let cue_path = out_dir.join("cue-output.wav");
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate: PREVIEW_RATE,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let mut writer = hound::WavWriter::create(&cue_path, spec).unwrap();
    let mut rendered = Vec::new();
    let mut block = vec![0.0_f32; 480 * 2];
    for _ in 0..10 {
        studio.factory.previewer.shared.render(&mut block, 2);
        rendered.extend_from_slice(&block);
    }
    let cue_render_peak = rendered
        .iter()
        .fold(0.0_f32, |peak, sample| peak.max(sample.abs()));
    assert!(cue_render_peak > 0.2);
    for sample in &rendered {
        writer.write_sample(*sample).unwrap();
    }
    writer.finalize().unwrap();
    println!(
        "460 cue proof: stem {frames} frames peak {peak:.4}, cue block peak {cue_peak:.4}, cue capture peak {cue_render_peak:.4}, bytes equal {}",
        bytes_before.len()
    );
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn auto_preview_off_keeps_rows_selectable_and_changes_no_project_state() {
    use egui::{Event, PointerButton, RawInput};
    let ctx = eg_test_context();
    install_midnight_ember_theme(&ctx);
    let mut studio = Studio::with_sample_rate(44_100);
    studio.library.auto_preview = false;
    studio.factory.kind = FactoryKind::All;
    studio.factory.library = Some(Arc::new(ContentLibrary {
        root: PathBuf::from("/test"),
        packs: vec![InstalledPack {
            dir: PathBuf::from("/test/p"),
            manifest: daw_core::content::PackManifest {
                id: "p".into(),
                name: "Fixture".into(),
                ..Default::default()
            },
            assets: vec![AssetRecord {
                id: "p:s".into(),
                name: "Test Sample".into(),
                path: "s.wav".into(),
                kind: "one-shot".into(),
                ..Default::default()
            }],
        }],
        errors: vec![],
    }));
    let before = studio.project.clone();
    let mut time = 0.0;
    let mut frame = |events: Vec<Event>| {
        time += 0.05;
        ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(700.0, 900.0))),
                time: Some(time),
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| studio.factory_browser(ui, ""));
            },
        )
    };
    let output = frame(vec![]);
    let pos = output
        .shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            egui::epaint::Shape::Text(text) if text.galley.text() == "Test Sample" => {
                Some(text.pos + Vec2::new(4.0, 5.0))
            }
            _ => None,
        })
        .expect("fixture row is drawn");
    let _ = frame(vec![Event::PointerMoved(pos)]);
    for _ in 0..2 {
        let _ = frame(vec![Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed: true,
            modifiers: Default::default(),
        }]);
        let _ = frame(vec![Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed: false,
            modifiers: Default::default(),
        }]);
    }
    assert_eq!(studio.factory.selected, Some(FactoryRow::Sound(0, 0)));
    assert!(
        studio.factory.previewer.track().is_none(),
        "click only selects when auto-preview is off"
    );
    assert!(!studio.factory.previewer.is_loading());
    assert!(studio.factory.previewer.error.is_none());
    assert_eq!(studio.project, before);
}

#[test]
fn preview_player_draws_the_real_waveform_and_matched_tempo() {
    let ctx = eg_test_context();
    let mut studio = Studio::with_sample_rate(48_000);
    let wav = PathBuf::from("matched.wav");
    let peaks: Arc<[f32]> = Arc::from(vec![0.1_f32, 0.8, 0.4, 0.2, 0.9, 0.05, 0.3, 0.6]);
    studio.factory.volume = 0.7;
    studio.factory.previewer.set_volume(0.7);
    studio.factory.previewer.track = Some(PreviewTrack {
        id: "p:loop".into(),
        name: "Test Loop".into(),
        path: wav.clone(),
        source_pack_root: None,
        presentation: None,
        hint: PreviewSoundHint::default(),
    });
    studio.factory.previewer.peaks = Some((wav, Arc::clone(&peaks), 48_000));
    studio.factory.previewer.tempo_match = Some(PreviewTempoMatch {
        source_bpm: 90.0,
        target_bpm: 120.0,
        speed: 4.0 / 3.0,
    });
    *studio.factory.previewer.shared.playback.lock().unwrap() = PreviewPlayback {
        frames: Some(Arc::from(vec![
            StereoFrame {
                left: 0.5,
                right: 0.5
            };
            48_000
        ])),
        position: 12_000,
        playing: true,
    };
    let output = ctx.run(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(300.0, 120.0))),
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| studio.factory_preview_player(ui));
        },
    );
    let mut labels = Vec::new();
    fn collect(shape: &egui::epaint::Shape, labels: &mut Vec<String>, segments: &mut usize) {
        match shape {
            egui::epaint::Shape::Text(text) => labels.push(text.galley.text().to_string()),
            egui::epaint::Shape::LineSegment { .. } => *segments += 1,
            egui::epaint::Shape::Vec(shapes) => {
                for shape in shapes {
                    collect(shape, labels, segments);
                }
            }
            _ => {}
        }
    }
    let mut segments = 0usize;
    for shape in &output.shapes {
        collect(&shape.shape, &mut labels, &mut segments);
    }
    assert!(labels.iter().any(|label| label == "120 bpm"), "{labels:?}");
    assert!(
        labels.iter().any(|label| label == "Test Loop"),
        "{labels:?}"
    );
    assert!(
        segments >= peaks.len(),
        "waveform bars are drawn from the peaks: {segments}"
    );
}

fn run_production_stems_job(studio: &mut Studio, destination: &Path) -> Vec<Vec<u8>> {
    let stage = destination.join(".stage");
    fs::create_dir_all(&stage).unwrap();
    studio.export_job = Some(ArrangementExportJob {
        options: ExportOptions {
            content: ExportContent::Stems,
            until_silence: false,
            ..ExportOptions::default()
        },
        project: studio.project.clone(),
        rate: 48_000,
        project_path: None,
        start: 0,
        end: 4_000,
        outputs: [1, 2]
            .into_iter()
            .map(|id| ExportOutput {
                channel: Some(id),
                name: format!("stem-{id}.wav"),
            })
            .collect(),
        rendered: Vec::new(),
        completed: Vec::new(),
        stage,
        destination: destination.to_path_buf(),
        cancel: Arc::new(AtomicBool::new(false)),
        progress: Arc::new(std::sync::atomic::AtomicU64::new(0)),
        result: None,
        free: free_space,
    });
    studio.poll_arrangement_export();
    let deadline = std::time::Instant::now() + Duration::from_secs(15);
    while studio.export_job.is_some() {
        assert!(
            std::time::Instant::now() < deadline,
            "stems export timed out"
        );
        studio.poll_arrangement_export();
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(studio.error.is_none(), "{:?}", studio.error);
    (1..=2)
        .map(|id| fs::read(destination.join(format!("stem-{id}.wav"))).unwrap())
        .collect()
}

fn stem_fixture(dir: &Path, name: &str, hz: f32, amplitude: f32) -> PathBuf {
    let path = dir.join(name);
    let mut interleaved = Vec::with_capacity(9_600);
    for index in 0..4_800 {
        let sample = (std::f32::consts::TAU * hz * index as f32 / 48_000.0).sin() * amplitude;
        interleaved.push(sample);
        interleaved.push(sample);
    }
    write_export_wav(
        &path,
        48_000,
        None,
        DitherMode::Truncation,
        std::iter::once(Ok(interleaved)),
    )
    .unwrap();
    path
}

/// Decode the exported float WAV and report left-channel first-4000-frame
/// RMS, peak and zero crossings so silence or identical fixtures fail.
fn stem_pcm_stats(bytes: &[u8]) -> (f32, f32, usize) {
    let mut reader = hound::WavReader::new(std::io::Cursor::new(bytes)).unwrap();
    assert_eq!(reader.spec().channels, 2);
    assert_eq!(reader.spec().sample_rate, 48_000);
    let left: Vec<f32> = reader
        .samples::<f32>()
        .map(|sample| sample.unwrap())
        .collect::<Vec<_>>()
        .chunks_exact(2)
        .map(|channels| channels[0])
        .take(4_000)
        .collect();
    assert_eq!(left.len(), 4_000);
    let peak = left
        .iter()
        .fold(0.0_f32, |peak, sample| peak.max(sample.abs()));
    let rms = (left.iter().map(|sample| sample * sample).sum::<f32>() / left.len() as f32).sqrt();
    let crossings = left
        .windows(2)
        .filter(|pair| pair[0].is_sign_positive() != pair[1].is_sign_positive())
        .count();
    (rms, peak, crossings)
}

#[test]
fn production_per_channel_stems_are_isolated_from_an_active_cue() {
    let dir = preview_dir("production-stems-cue");
    let low = stem_fixture(&dir, "track-low-220.wav", 220.0, 0.4);
    let high = stem_fixture(&dir, "track-high-660.wav", 660.0, 0.15);
    let mut studio = Studio::with_sample_rate(48_000);
    studio.view = View::Arrangement;
    studio.project = Project::new("stems cue proof", Tempo::from_bpm(120.0).unwrap());
    for (track_id, wav) in [(1, low.clone()), (2, high.clone())] {
        let mut track = Track::new(track_id, format!("Track {track_id}"), TrackKind::Audio);
        track
            .clips
            .push(printed_clip(track_id + 10, wav.clone(), 0, PPQ * 2));
        studio.project.tracks.push(track);
    }
    let before_project = studio.project.clone();
    let baseline_dir = dir.join("baseline");
    let cue_dir = dir.join("with-cue");
    fs::create_dir_all(&baseline_dir).unwrap();
    fs::create_dir_all(&cue_dir).unwrap();
    let baseline = run_production_stems_job(&mut studio, &baseline_dir);
    assert_ne!(
        baseline[0], baseline[1],
        "the two tracks carry distinct exported PCM"
    );
    let (low_rms, low_peak, low_crossings) = stem_pcm_stats(&baseline[0]);
    let (high_rms, high_peak, high_crossings) = stem_pcm_stats(&baseline[1]);
    assert!(
        low_peak > 0.15 && low_rms > 0.15 && high_peak > 0.05 && high_rms > 0.05,
        "decoded PCM must be non-silent (low peak {low_peak}, rms {low_rms}; high peak {high_peak}, rms {high_rms})"
    );
    assert!(
        low_rms > high_rms * 2.0,
        "distinct fixture levels survive export: low rms {low_rms}, high rms {high_rms}"
    );
    assert!(
        high_crossings > low_crossings * 2 && low_crossings > 10,
        "distinct fixture pitches survive export: low {low_crossings}, high {high_crossings} crossings"
    );

    // A loud cue tone on the dedicated preview output while the production
    // per-channel stem job renders and publishes each requested stem.
    let cue_frames: Arc<[StereoFrame]> = (0..48_000)
        .map(|index| {
            let sample = (std::f32::consts::TAU * 1_000.0 * index as f32 / 48_000.0).sin() * 0.5;
            StereoFrame {
                left: sample,
                right: sample,
            }
        })
        .collect::<Vec<_>>()
        .into();
    studio.factory.volume = 0.7;
    studio.factory.previewer.set_volume(0.7);
    studio.factory.previewer.track = Some(PreviewTrack {
        id: "cue:stem-proof".into(),
        name: "cue proof tone".into(),
        path: low,
        source_pack_root: None,
        presentation: None,
        hint: PreviewSoundHint::default(),
    });
    *studio.factory.previewer.shared.playback.lock().unwrap() = PreviewPlayback {
        frames: Some(Arc::clone(&cue_frames)),
        position: 0,
        playing: true,
    };
    let mut cue_block = vec![0.0_f32; 512 * 2];
    studio.factory.previewer.shared.render(&mut cue_block, 2);
    let cue_peak = cue_block
        .iter()
        .fold(0.0_f32, |peak, sample| peak.max(sample.abs()));
    assert!(cue_peak > 0.2, "the cue output is active: {cue_peak}");

    studio.export_summary = None;
    studio.error = None;
    let with_cue = run_production_stems_job(&mut studio, &cue_dir);
    assert_eq!(
        baseline, with_cue,
        "per-channel stems must be bit-identical with an active cue"
    );
    let (cue_low_rms, _, _) = stem_pcm_stats(&with_cue[0]);
    let (cue_high_rms, _, _) = stem_pcm_stats(&with_cue[1]);
    assert!((cue_low_rms - low_rms).abs() < 1.0e-6 && (cue_high_rms - high_rms).abs() < 1.0e-6);
    assert_eq!(
        studio.project, before_project,
        "rendering stems with a cue never edits the project"
    );
    assert!(
        studio.factory.previewer.is_playing(),
        "the cue stays active through stem export"
    );
    assert!(
        studio
            .export_summary
            .as_ref()
            .is_some_and(|summary| summary.len() == 2),
        "both production stems were published"
    );
    let _ = fs::remove_dir_all(dir);
}

/// The fallback preview reader takes WAV files the main decoder rejects.
/// Whatever is in one, only finite audio may reach the audition player.
#[test]
fn a_plain_wav_preview_with_nan_and_infinity_is_finite() {
    let mut data = Vec::new();
    for sample in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 0.5] {
        data.extend_from_slice(&sample.to_le_bytes());
    }
    let mut bytes = b"RIFF\0\0\0\0WAVEfmt ".to_vec();
    bytes.extend_from_slice(&16_u32.to_le_bytes());
    for field in [3_u16, 1] {
        bytes.extend_from_slice(&field.to_le_bytes());
    }
    for field in [48_000_u32, 192_000] {
        bytes.extend_from_slice(&field.to_le_bytes());
    }
    for field in [4_u16, 32] {
        bytes.extend_from_slice(&field.to_le_bytes());
    }
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&(data.len() as u32).to_le_bytes());
    bytes.extend_from_slice(&data);
    let path = std::env::temp_dir().join(format!("rusty-preview-nan-{}.wav", std::process::id()));
    fs::write(&path, bytes).unwrap();
    let file = std::fs::File::open(&path).unwrap();
    let mut heard = Vec::new();
    decode_plain_wav_preview(
        file,
        48_000,
        &PreviewAtomicBool::new(false),
        &mut |frames| {
            heard.extend_from_slice(frames);
            Ok(())
        },
    )
    .unwrap();
    let _ = fs::remove_file(&path);
    assert_eq!(heard.len(), 4);
    assert!(
        heard
            .iter()
            .all(|f| f.left.is_finite() && f.right.is_finite())
    );
    assert_eq!(heard[3].left, 0.5);
}

#[test]
fn factory_load_seeds_measured_gain_only_for_the_exact_patch() {
    let mut studio = Studio::with_sample_rate(48_000);
    studio
        .project
        .tracks
        .push(Track::new(1, "Keys", TrackKind::Midi));

    for (pack, sfz, expected) in [
        ("karoryfer-growlybass", "growlybass_excessive.sfz", 0.072),
        (
            "different-pack",
            "growlybass_excessive.sfz",
            daw_core::multisampler::DEFAULT_GAIN,
        ),
        ("ganjo", "ganjo.sfz", daw_core::multisampler::DEFAULT_GAIN),
    ] {
        studio.load_factory_instrument(Some(1), pack, sfz, "Recorded patch");
        let state = studio.project.tracks[0]
            .instrument
            .as_ref()
            .unwrap()
            .multisampler
            .as_ref()
            .unwrap();
        assert_eq!(state.gain, expected, "{pack}/{sfz}");
    }
}

/// Play the audition buffer to its end, as the output callback does.
fn play_preview_out(studio: &Studio) {
    let shared = &studio.factory.previewer.shared;
    let frames = shared
        .playback
        .lock()
        .unwrap()
        .frames
        .as_ref()
        .unwrap()
        .len();
    shared.render(&mut vec![0.0; (frames + 1) * 2], 2);
    assert!(!studio.factory.previewer.is_playing());
}

#[test]
fn a_finished_preview_no_longer_says_that_it_plays() {
    let ctx = eg_test_context();
    let root = q18_temp_dir("preview-ended");
    let (library, _, _) = q18_library(&root);
    let mut studio = Studio::with_sample_rate(48_000);
    studio.factory.library = Some(Arc::new(library));
    studio.factory.previews = Some(Arc::new(PreviewManifest::default()));
    studio.factory.previewer.test_stream_ready = true;
    let start = |studio: &mut Studio| {
        studio.preview_factory_row(FactoryRow::Instrument(0, 0));
        settle_raw_preview(studio);
        settle_preview_decode(studio, &ctx);
        studio.poll_factory(&ctx);
        assert!(
            studio.status.starts_with("playing raw preview"),
            "{}",
            studio.status
        );
    };
    start(&mut studio);
    play_preview_out(&studio);
    studio.poll_factory(&ctx);
    assert_eq!(studio.status, "preview ended");

    // A message that arrived in the meantime stays.
    start(&mut studio);
    studio.status = "saved.".into();
    play_preview_out(&studio);
    studio.poll_factory(&ctx);
    assert_eq!(studio.status, "saved.");

    // A looping preview has no end.
    studio.factory.previewer.set_loop(true);
    start(&mut studio);
    let shared = &studio.factory.previewer.shared;
    shared.render(&mut vec![0.0; 48_000], 2);
    studio.poll_factory(&ctx);
    assert!(studio.status.starts_with("playing raw preview"));
    drop(studio);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn a_finished_sample_says_what_to_do_with_it() {
    let ctx = eg_test_context();
    let root = q18_temp_dir("sample-ended");
    let path = root.join("mine.wav");
    q18_test_wav(&path);
    let mut studio = Studio::with_sample_rate(48_000);
    audition_own_sample(&mut studio, &ctx, path);
    play_preview_out(&studio);
    studio.poll_factory(&ctx);
    assert_eq!(
        studio.status,
        "sample selected · drag it onto an audio track or pad to place it"
    );
    drop(studio);
    let _ = fs::remove_dir_all(&root);
}

/// Audition a sample of the user until it plays.
fn audition_own_sample(studio: &mut Studio, ctx: &egui::Context, path: PathBuf) {
    studio.factory.previewer.test_stream_ready = true;
    studio.library_selected = Some(format!("sample:{}", path.display()));
    studio.audition_library_sample(path);
    settle_preview_decode(studio, ctx);
    studio.poll_factory(ctx);
    assert!(
        studio.status.starts_with("auditioning sample"),
        "{}",
        studio.status
    );
}

#[test]
fn losing_the_output_during_a_sample_is_not_its_end() {
    let ctx = eg_test_context();
    let root = q18_temp_dir("sample-output-lost");
    let path = root.join("mine.wav");
    q18_test_wav(&path);
    let mut studio = Studio::with_sample_rate(48_000);
    audition_own_sample(&mut studio, &ctx, path);
    let previewer = &studio.factory.previewer;
    previewer
        .stream_error
        .store(previewer.stream_generation + 1, Ordering::Release);
    studio.poll_factory(&ctx);
    assert_eq!(
        studio.status,
        "sample selected · preview unavailable: audio output stopped; press play to retry"
    );
    drop(studio);
    let _ = fs::remove_dir_all(&root);
}

/// Click a key of the preview player by its label.
fn click_preview_player(studio: &mut Studio, ctx: &egui::Context, label: &str) {
    let mut frame = |events: Vec<egui::Event>| {
        ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(400.0, 200.0))),
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| studio.factory_preview_player(ui));
            },
        )
    };
    let output = frame(vec![]);
    let pos = output
        .shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            egui::epaint::Shape::Text(text) if text.galley.text() == label => {
                Some(text.pos + Vec2::new(4.0, 5.0))
            }
            _ => None,
        })
        .unwrap_or_else(|| panic!("no {label} key"));
    let _ = frame(vec![egui::Event::PointerMoved(pos)]);
    for pressed in [true, false] {
        let _ = frame(vec![egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        }]);
    }
}

#[test]
fn the_stop_key_says_that_the_preview_was_stopped() {
    let ctx = eg_test_context();
    install_midnight_ember_theme(&ctx);
    let root = q18_temp_dir("stop-key");
    let path = root.join("mine.wav");
    q18_test_wav(&path);
    let mut studio = Studio::with_sample_rate(48_000);
    audition_own_sample(&mut studio, &ctx, path.clone());
    click_preview_player(&mut studio, &ctx, "■ STOP");
    studio.poll_factory(&ctx);
    assert_eq!(studio.status, "preview stopped");

    // Also before the sound has loaded.
    let (_sender, receiver) = mpsc::channel();
    studio.factory.previewer.loading = Some((path, receiver));
    studio.status = "loading preview for mine".into();
    click_preview_player(&mut studio, &ctx, "… LOADING");
    studio.poll_factory(&ctx);
    assert_eq!(studio.status, "preview stopped");
    drop(studio);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn adv_q39_guided_playback_rejects_output_lost_during_takeover() {
    let mut previewer = SamplePreviewer::default();
    previewer.test_stream_ready = true;
    previewer.ensure_stream().unwrap();
    let rate = previewer.rate;
    previewer
        .stream_error
        .store(previewer.stream_generation + 1, Ordering::Release);
    let pcm: Arc<[StereoFrame]> = vec![
        StereoFrame {
            left: 0.1,
            right: -0.1
        };
        16
    ]
    .into();
    assert!(previewer.play_guided_frames(pcm, rate).is_err());
    assert!(!previewer.is_playing());
    assert!(!previewer.guided_playback);
}

#[test]
fn adv_q39_raw_library_request_invalidates_comparison_before_opening_a_stream() {
    let root = q18_temp_dir("q39-raw-handoff");
    let (library, _, _) = q18_library(&root);
    let mut previewer = SamplePreviewer::default();
    let generation = previewer.output_generation();
    let stream = previewer.stream_generation;
    let project = previewer.clear_generation;
    previewer
        .start_raw_fallback(
            Arc::new(library),
            RawFallbackTarget::Instrument { pack: 0, index: 0 },
            "new-preview".into(),
            "library".into(),
            PreviewSoundHint::default(),
        )
        .unwrap();
    assert_eq!(previewer.stream_generation, stream);
    assert_eq!(previewer.clear_generation, project);
    assert_ne!(previewer.output_generation(), generation);
    previewer.stop();
    let _ = fs::remove_dir_all(&root);
}
