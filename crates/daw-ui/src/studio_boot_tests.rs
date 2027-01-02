// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;

#[test]
fn the_main_window_stays_on_the_loading_windows_monitor() {
    let size = Vec2::new(1000.0, 600.0);
    let monitor = Some(Vec2::new(1920.0, 1080.0));
    let splash = Rect::from_center_size(Pos2::new(2880.0, 540.0), Vec2::new(400.0, 200.0));
    assert_eq!(
        main_window_position(monitor, Some(splash), size),
        Some(Pos2::new(2380.0, 240.0))
    );
    assert_eq!(
        main_window_position(monitor, None, size),
        Some(Pos2::new(460.0, 240.0))
    );
    assert_eq!(main_window_position(None, None, size), None);
}

#[test]
fn boot_honors_the_selected_alsa_rate_before_opening_the_pcm() {
    assert_eq!(
        boot_audio_rate(Backend::Alsa, Some(48_000), None, || 44_100),
        48_000
    );
    assert_eq!(
        boot_audio_rate(Backend::Alsa, None, None, || 44_100),
        44_100
    );
    assert_eq!(
        boot_audio_rate(Backend::Jack, Some(48_000), Some(96_000), || 44_100),
        96_000
    );
}

#[test]
fn no_output_boot_failure_keeps_the_stage_and_backend_reason() {
    let message =
        audio_open_failure_message("no supported audio output: JACK: server is not running");
    let now = Instant::now();
    let mut seq = BootSequence::new();
    seq.start(BootStage::AudioEngine, now);
    seq.fail(BootStage::AudioEngine, message);

    assert_eq!(
        seq.failure(),
        Some((
            BootStage::AudioEngine,
            "no supported audio output opened: JACK: server is not running",
        ))
    );
}

fn finish_work(seq: &mut BootSequence, now: Instant) {
    for stage in BootStage::ALL {
        if stage != BootStage::Ready {
            seq.start(stage, now);
            seq.finish(stage);
        }
    }
}

#[test]
fn progress_is_monotonic_and_full_only_when_ready() {
    let now = Instant::now();
    let mut seq = BootSequence::new();
    let mut last = seq.progress();
    assert_eq!(last, 0.0);
    for stage in BootStage::ALL {
        if stage == BootStage::Ready {
            continue;
        }
        seq.start(stage, now);
        seq.advance(stage, 0.5);
        let mid = seq.progress();
        assert!(mid >= last, "{stage:?} moved the bar back");
        seq.advance(stage, 0.2);
        assert!(seq.progress() >= mid, "advance must not move back");
        seq.finish(stage);
        let next = seq.progress();
        assert!(next > mid);
        assert!(next < 1.0, "bar is full before READY");
        last = next;
    }
    assert!(!seq.is_ready());
    seq.start(BootStage::Ready, now);
    seq.finish(BootStage::Ready);
    assert!(seq.is_ready());
    assert_eq!(seq.progress(), 1.0);
}

#[test]
fn ready_only_after_every_stage() {
    let now = Instant::now();
    let mut seq = BootSequence::new();
    for stage in BootStage::ALL
        .into_iter()
        .filter(|s| *s != BootStage::SoundFonts)
    {
        if stage != BootStage::Ready {
            seq.start(stage, now);
            seq.finish(stage);
        }
    }
    seq.finish(BootStage::Ready);
    assert!(!seq.is_ready(), "READY with SoundFonts still pending");
    assert_eq!(seq.current(), BootStage::SoundFonts);
    seq.start(BootStage::SoundFonts, now);
    seq.finish(BootStage::SoundFonts);
    assert!(seq.work_resolved());
    seq.finish(BootStage::Ready);
    assert!(seq.is_ready());
    assert_eq!(seq.current(), BootStage::Ready);
}

#[test]
fn failure_offers_retry_and_continue_without_losing_progress() {
    let now = Instant::now();
    let mut seq = BootSequence::new();
    seq.start(BootStage::Fonts, now);
    seq.finish(BootStage::Fonts);
    seq.start(BootStage::AudioEngine, now);
    seq.advance(BootStage::AudioEngine, 0.6);
    let before = seq.progress();
    seq.fail(BootStage::AudioEngine, "No audio output: device busy");
    assert_eq!(
        seq.failure(),
        Some((BootStage::AudioEngine, "No audio output: device busy"))
    );
    assert_eq!(
        seq.progress(),
        before,
        "a failure must not move the bar back"
    );
    // RETRY makes the stage pending again; the bar holds.
    assert_eq!(seq.retry(), Some(BootStage::AudioEngine));
    assert!(seq.is_pending(BootStage::AudioEngine));
    assert!(seq.failure().is_none());
    assert_eq!(seq.progress(), before);
    // Fail again and CONTINUE: the stage counts as resolved.
    seq.start(BootStage::AudioEngine, now);
    seq.fail(BootStage::AudioEngine, "still busy");
    let (stage, message) = seq.skip().expect("a failure to skip");
    assert_eq!(stage, BootStage::AudioEngine);
    assert_eq!(message, "still busy");
    assert!(seq.resolved(BootStage::AudioEngine));
    finish_work(&mut seq, now);
    seq.finish(BootStage::Ready);
    assert!(seq.is_ready());
}

#[test]
fn running_stages_time_out_into_a_failure() {
    let now = Instant::now();
    let mut seq = BootSequence::new();
    seq.start(BootStage::Library, now);
    seq.expire(now + Duration::from_secs(1));
    assert!(seq.failure().is_none());
    seq.expire(now + BootStage::Library.timeout() + Duration::from_secs(1));
    let (stage, message) = seq.failure().expect("timed out");
    assert_eq!(stage, BootStage::Library);
    assert!(message.contains("did not finish"), "{message}");
    // Done stages never expire.
    seq.start(BootStage::Fonts, now);
    seq.finish(BootStage::Fonts);
    seq.expire(now + Duration::from_secs(3600));
    assert!(seq.resolved(BootStage::Fonts));
}

#[test]
fn saved_window_size_is_clamped() {
    assert_eq!(
        parse_window_size("1600 1000", None),
        Some(Vec2::new(1600.0, 1000.0))
    );
    assert_eq!(parse_window_size("200 100", None), Some(MAIN_WINDOW_MIN));
    assert_eq!(
        parse_window_size("4000 3000", Some(Vec2::new(1920.0, 1080.0))),
        Some(Vec2::new(1920.0, 1080.0))
    );
    assert_eq!(parse_window_size("wide", None), None);
    assert_eq!(parse_window_size("NaN 900", None), None);
}

#[test]
fn main_window_clears_the_loading_maximum_before_raising_the_minimum() {
    let ctx = egui::Context::default();
    let output = ctx.run(egui::RawInput::default(), open_main_window);
    let commands = &output.viewport_output[&egui::ViewportId::ROOT].commands;
    let position = |wanted: fn(&egui::ViewportCommand) -> bool| {
        commands.iter().position(wanted).expect("command sent")
    };
    let clear_max =
        position(|c| matches!(c, egui::ViewportCommand::MaxInnerSize(s) if *s == Vec2::INFINITY));
    let resizable = position(|c| matches!(c, egui::ViewportCommand::Resizable(true)));
    let min = position(|c| matches!(c, egui::ViewportCommand::MinInnerSize(_)));
    // Wayland rejects min > max; the loading window left max at 420x140.
    assert!(clear_max < resizable && clear_max < min, "{commands:?}");
}

#[test]
fn boot_project_loader_reports_bad_files() {
    let dir = std::env::temp_dir().join(format!("rusty-boot-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let bad = dir.join("broken.rusty");
    fs::write(&bad, b"{ not json").unwrap();
    let counter = BootCounter::default();
    let error = load_project_for_boot(bad, 48_000, true, &counter)
        .err()
        .expect("broken file is an error");
    assert!(error.contains("broken.rusty"), "{error}");

    let good = dir.join("starter.rusty");
    let studio = Studio::with_sample_rate(48_000);
    fs::write(&good, serde_json::to_vec(&studio.project).unwrap()).unwrap();
    let loaded = load_project_for_boot(good, 48_000, true, &counter).expect("valid project");
    assert_eq!(loaded.project.tracks.len(), studio.project.tracks.len());
    assert!(loaded.missing.is_empty());
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn boot_window_paints_every_stage_and_the_failure() {
    let ctx = eg_test_context();
    for (index, stage) in BootStage::ALL.into_iter().enumerate() {
        let failure = (index == 1).then_some("No audio output: no device");
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                paint_boot_window(
                    ui.painter(),
                    Rect::from_min_size(Pos2::ZERO, BOOT_WINDOW_SIZE),
                    &BootView {
                        progress: index as f32 / 7.0,
                        stage,
                        detail: "DETAIL",
                        failure,
                        resolved: [false; 7],
                    },
                );
            });
        });
    }
}

#[test]
fn the_loading_window_shows_the_whole_reason_above_its_keys() {
    let ctx = eg_test_context();
    let message = audio_open_failure_message(
        "AIR 192 6 is used by pulseaudio, for all programs. rusty left it alone. \
         choose pulseaudio in OUTPUT.",
    );
    let _ = ctx.run(egui::RawInput::default(), |_| {});
    let mut rect = Rect::NOTHING;
    let output = ctx.run(egui::RawInput::default(), |ctx| {
        rect = Rect::from_min_size(Pos2::ZERO, boot_failure_size(ctx, &message));
        egui::CentralPanel::default().show(ctx, |ui| {
            paint_boot_window(
                ui.painter(),
                rect,
                &BootView {
                    progress: 0.7,
                    stage: BootStage::AudioEngine,
                    detail: "",
                    failure: Some(&message),
                    resolved: [false; 7],
                },
            );
        });
    });
    let (clip, text) = output
        .shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            egui::epaint::Shape::Text(text) if text.galley.text() == message => Some((
                shape.clip_rect,
                text.galley.rect.translate(text.pos.to_vec2()),
            )),
            _ => None,
        })
        .expect("the reason is not painted");
    assert!(clip.contains_rect(text), "cut off: {text:?} in {clip:?}");
    let keys_top = rect.bottom() - 16.0 - 24.0;
    assert!(text.bottom() <= keys_top, "behind the keys: {text:?}");
}

#[test]
fn closing_the_loading_window_offers_nothing_to_recover() {
    let dir = std::env::temp_dir().join(format!("rusty-boot-close-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let song = dir.join("Song.rusty");
    let project = Project::new("Song", Tempo::default());
    fs::write(&song, daw_core::project_to_json(&project, true).unwrap()).unwrap();
    let mut studio = Studio::with_sample_rate(48_000);
    studio.recovery.set_state_root(dir.join("state"));
    // The loader installs a song once the SoundFont list is known.
    studio.install_soundfont_banks(Vec::new());
    let mut boot = Boot {
        seq: BootSequence::new(),
        studio: Box::new(studio),
        initial_project: Some(song.clone()),
        initial_demo: false,
        open_audio_settings_on_handoff: false,
        details: vec![String::new(); BootStage::ALL.len()],
        frames: 0,
        rate: Some(48_000),
        audio_rx: None,
        second_buffer_deadline: None,
        plugin_rx: None,
        soundfont_rx: None,
        soundfont_requested: None,
        project_rx: None,
        project_counter: Arc::default(),
        project_waiting: None,
        ready_painted: false,
        shown_at: None,
    };
    let deadline = Instant::now() + Duration::from_secs(10);
    while boot.studio.project_path.is_none() {
        assert!(Instant::now() < deadline, "{:?}", boot.seq.failure());
        std::thread::sleep(Duration::from_millis(2));
        boot.pump_project(Instant::now());
    }
    let folder = boot.studio.autosave_dir();
    let lock = folder.join("session.lock");
    assert!(lock.is_file(), "a second window could open the song too");
    // An autosave from days ago is not work to rescue.
    let bytes = fs::read(&song).unwrap();
    write_autosave(&folder, &bytes, 100, 5).unwrap();
    let mut app = RustyApp {
        phase: AppPhase::Loading(Box::new(boot)),
        last_size: None,
        startup: StartupTrace::new(Instant::now()),
    };
    eframe::App::on_exit(&mut app, None);
    assert!(!lock.exists());
    fs::remove_dir_all(dir).unwrap();
}
