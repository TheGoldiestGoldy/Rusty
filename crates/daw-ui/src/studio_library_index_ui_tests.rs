// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;

struct Place(PathBuf);

impl Place {
    fn new(name: &str) -> Self {
        let path =
            std::env::temp_dir().join(format!("rusty-ui-library-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }
    fn file(&self, name: &str) {
        fs::write(self.0.join(name), b"").unwrap();
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn studio_on(place: &Place) -> Studio {
    let mut studio = Studio::with_sample_rate(48_000);
    studio.sample_roots = vec![place.0.clone()];
    studio.rescan_library();
    studio.library_settle();
    studio
}

fn names(paths: &[PathBuf]) -> Vec<String> {
    paths
        .iter()
        .map(|p| p.file_stem().unwrap().to_string_lossy().into_owned())
        .collect()
}

fn search_for(studio: &mut Studio, text: &str) -> Vec<String> {
    studio.search = text.into();
    studio.library_settle();
    names(&studio.sample_paths)
}

#[test]
fn added_renamed_and_deleted_files_reach_the_search_results() {
    let place = Place::new("live");
    place.file("kick.wav");
    let mut studio = studio_on(&place);
    assert_eq!(search_for(&mut studio, "kick"), ["kick"]);

    place.file("kick two.wav");
    studio.rescan_library();
    studio.library_settle();
    assert_eq!(names(&studio.sample_paths), ["kick", "kick two"]);

    fs::rename(place.0.join("kick.wav"), place.0.join("big kick.wav")).unwrap();
    fs::remove_file(place.0.join("kick two.wav")).unwrap();
    // No request: the periodic rescan has to notice by itself.
    let seen = studio.library.index_revision;
    let deadline = Instant::now() + Duration::from_secs(20);
    while studio.library.index_revision == seen {
        assert!(Instant::now() < deadline, "no background rescan");
        std::thread::sleep(Duration::from_millis(20));
        studio.pump_library_index();
    }
    studio.library_settle();
    assert_eq!(names(&studio.sample_paths), ["big kick"]);
}

#[test]
fn the_list_pages_past_the_old_cap_and_a_new_search_starts_over() {
    let place = Place::new("pages");
    for n in 0..2_500 {
        place.file(&format!("hit {n:04}.wav"));
    }
    let mut studio = studio_on(&place);
    assert_eq!(studio.sample_count(), 2_500);
    assert_eq!(studio.library.sample_total, 2_500);
    assert_eq!(studio.sample_paths.len(), LIBRARY_PAGE);
    studio.library.limit += LIBRARY_PAGE;
    studio.library_settle();
    assert_eq!(studio.sample_paths.len(), 2 * LIBRARY_PAGE);
    assert_eq!(search_for(&mut studio, "hit").len(), LIBRARY_PAGE);
    // Two searches in a row: only the newer one may land.
    studio.search = "0007".into();
    studio.pump_library_index();
    assert_eq!(search_for(&mut studio, "0008"), ["hit 0008"]);
}

#[test]
fn favourites_and_tags_filter_the_list() {
    let place = Place::new("marks");
    for name in ["snare one.wav", "snare two.wav", "hat.wav"] {
        place.file(name);
    }
    let mut studio = studio_on(&place);
    let id = format!("sample:{}", place.0.join("snare two.wav").display());
    studio.library.marks_path = Some(place.0.join("library.json"));
    studio.apply_mark(MarkAction::Favourite(id.clone()));
    studio.library.filter.favourites = true;
    studio.library_settle();
    assert_eq!(names(&studio.sample_paths), ["snare two"]);
    assert!(studio.library_shows(&id) && !studio.library_shows("fx:EQ3"));
    studio.library.filter.favourites = false;
    studio.change_marks(MarkChange::Tags("fx:EQ3".into(), "vocal chain".into()));
    assert!(studio.library_matches("fx:EQ3", "EQ3", "vocal"));
}

fn save_window(config: &Place) -> Studio {
    let mut studio = Studio::with_sample_rate(48_000);
    studio.settings = AppSettings::load(Some(config.0.clone()));
    studio.sample_roots.clear();
    studio.rescan_library();
    studio.library.marks_path = Some(config.0.join("library.json"));
    studio
}

#[test]
fn concurrent_folder_add_add_and_add_remove_survive_restart() {
    let config = Place::new("concurrent-places");
    let path = config.0.join("library-places");
    let first = config.0.join("first");
    let second = config.0.join("second");
    let mut a = save_window(&config);
    let mut b = save_window(&config);
    // Keep both requests outstanding. Neither UI call may wait on the lock.
    let guard = lock_beside(&path).unwrap();
    a.add_library_place(first.clone());
    b.add_library_place(second.clone());
    assert!(!path.exists());
    drop(guard);
    drop((a, b));
    let mut a = save_window(&config);
    let mut b = save_window(&config);
    let mut saved = a.settings.library_places.clone();
    saved.sort();
    assert_eq!(saved, [first.clone(), second.clone()]);

    let guard = lock_beside(&path).unwrap();
    a.remove_library_place(&first);
    b.add_library_place(config.0.join("third"));
    drop(guard);
    drop((a, b));
    assert_eq!(
        save_window(&config).settings.library_places,
        [second, config.0.join("third")]
    );
}

#[test]
fn concurrent_marks_merge_fields_after_lock_release() {
    let config = Place::new("concurrent-marks");
    let path = config.0.join("library.json");
    let mut a = save_window(&config);
    let mut b = save_window(&config);
    let guard = lock_beside(&path).unwrap();
    a.change_marks(MarkChange::Tags("item".into(), "kick".into()));
    b.change_marks(MarkChange::Colour("item".into(), Some(2)));
    let mut earlier = Marks::default();
    earlier.toggle_favourite("item");
    earlier.save(&path).unwrap();
    drop(guard);
    drop((a, b));
    let marks = Marks::read(&path).unwrap();
    assert!(marks.favourites.contains("item"));
    assert_eq!(marks.tags["item"], ["kick"]);
    assert_eq!(marks.colours["item"], 2);
}

fn expect_save_error(studio: &mut Studio, what: &str) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        studio.pump_library_index();
        if let Some(error) = studio.error.take() {
            assert!(error.contains(what), "{error}");
            return;
        }
        assert!(Instant::now() < deadline, "missing save error");
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn failed_lock_or_read_preserves_data_and_reports_both_errors() {
    for failed_lock in [true, false] {
        let config = Place::new("save-failure");
        let path = config.0.join("library.json");
        let places = config.0.join("library-places");
        let mut studio = save_window(&config);
        if failed_lock {
            fs::create_dir(path.with_extension("lock")).unwrap();
            fs::create_dir(places.with_extension("lock")).unwrap();
            Marks::default().save(&path).unwrap();
            fs::write(&places, "original\n").unwrap();
        } else {
            fs::write(&path, "invalid json").unwrap();
            fs::write(&places, [0xff]).unwrap();
        }
        let before = (fs::read(&path).unwrap(), fs::read(&places).unwrap());
        for _ in 0..2 {
            studio.change_marks(MarkChange::Favourite("item".into(), true));
            expect_save_error(&mut studio, "save library marks");
            studio.add_library_place(config.0.join("new"));
            expect_save_error(&mut studio, "save library folders");
        }
        assert_eq!(before, (fs::read(path).unwrap(), fs::read(places).unwrap()));
    }
}

#[test]
fn failed_favourite_can_be_retried_from_the_menu() {
    let config = Place::new("retry-star");
    let mut studio = save_window(&config);
    let path = config.0.join("library.json");
    let lock = path.with_extension("lock");
    fs::create_dir(&lock).unwrap();
    studio.apply_mark(MarkAction::Favourite("item".into()));
    expect_save_error(&mut studio, "save library marks");
    fs::remove_dir(lock).unwrap();
    studio.apply_mark(MarkAction::Favourite("item".into()));
    drop(studio);
    assert!(Marks::read(&path).unwrap().favourites.contains("item"));
}

// A rendezvous holds the worker between edits without relying on lock timing.
fn save_fence(studio: &Studio) -> mpsc::Receiver<()> {
    let (ready, wait) = mpsc::sync_channel(0);
    let workers = studio.library.workers.as_ref().unwrap();
    workers
        .saves
        .as_ref()
        .unwrap()
        .send(LibrarySave::Fence(ready))
        .unwrap();
    wait
}

#[test]
fn mixed_save_failures_reach_the_same_frame_in_either_order() {
    for folder_first in [true, false] {
        let config = Place::new("mixed-failure");
        let mut studio = save_window(&config);
        fs::create_dir(config.0.join("library.lock")).unwrap();
        fs::create_dir(config.0.join("library-places.lock")).unwrap();
        for folder in [folder_first, !folder_first] {
            if folder {
                studio.add_library_place(config.0.join("new"));
            } else {
                studio.apply_mark(MarkAction::Favourite("item".into()));
            }
        }
        save_fence(&studio)
            .recv_timeout(Duration::from_secs(5))
            .unwrap();
        studio.pump_library_index();
        assert_eq!(studio.library.pending_saves, 0);
        let error = studio.error.as_deref().unwrap();
        assert!(
            error.contains("library folders") && error.contains("marks"),
            "{error}"
        );
    }
}

#[test]
fn immediate_close_waits_for_folder_save_without_blocking_search() {
    for fail in [true, false] {
        let config = Place::new("close-save");
        let mut studio = save_window(&config);
        let path = config.0.join("library-places");
        if fail {
            fs::create_dir(path.with_extension("lock")).unwrap();
        }
        // Drop this receiver before Studio even if an assertion fails.
        let release = save_fence(&studio);
        studio.add_library_place(config.0.join("new"));
        let ctx = eg_test_context();
        let mut input = egui::RawInput::default();
        input
            .viewports
            .get_mut(&egui::ViewportId::ROOT)
            .unwrap()
            .events
            .push(egui::ViewportEvent::Close);
        let output = ctx.run(input, |ctx| studio.studio_browser(ctx));
        assert!(
            output.viewport_output[&egui::ViewportId::ROOT]
                .commands
                .iter()
                .any(|cmd| matches!(cmd, egui::ViewportCommand::CancelClose))
        );
        studio.search = "kick".into();
        studio.library_settle();
        assert!(studio.error.is_none());
        release.recv_timeout(Duration::from_secs(5)).unwrap();
        save_fence(&studio)
            .recv_timeout(Duration::from_secs(5))
            .unwrap();
        let output = ctx.run(Default::default(), |ctx| studio.studio_browser(ctx));
        let closed = output.viewport_output[&egui::ViewportId::ROOT]
            .commands
            .iter()
            .any(|cmd| matches!(cmd, egui::ViewportCommand::Close));
        assert_eq!(closed, !fail);
        assert_eq!(path.exists(), !fail);
        if fail {
            assert!(
                studio
                    .error
                    .as_deref()
                    .unwrap()
                    .contains("save library folders")
            );
            let next = ctx.run(Default::default(), |ctx| studio.studio_browser(ctx));
            assert!(
                !next.viewport_output[&egui::ViewportId::ROOT]
                    .commands
                    .iter()
                    .any(|cmd| matches!(cmd, egui::ViewportCommand::Close))
            );
        }
    }
}

#[test]
fn a_cold_restart_restores_added_folders_and_tags() {
    let place = Place::new("restart");
    place.file("dusty.wav");
    place.file("other.wav");
    let config = Place::new("restart-config");
    let marks_path = config.0.join("library.json");
    let id = format!("sample:{}", place.0.join("dusty.wav").display());
    let open = || {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.settings = AppSettings::load(Some(config.0.clone()));
        studio.sample_roots.clear();
        studio.rescan_library();
        studio.library.marks = Arc::new(Marks::load(&marks_path).0);
        studio.library.marks_path = Some(marks_path.clone());
        studio
    };
    let mut studio = open();
    studio.add_library_place(place.0.clone());
    studio.change_marks(MarkChange::Tags(id.clone(), "lofi".into()));
    // A second window that loaded before the tag was written.
    let mut other = open();
    other.library.marks = Arc::default();
    other.change_marks(MarkChange::Favourite("fx:EQ3".into(), true));
    // Closing the app waits for the save.
    drop(studio);
    drop(other);

    let mut fresh = open();
    fresh.library_settle();
    assert_eq!(
        fresh.settings.library_places,
        std::slice::from_ref(&place.0)
    );
    assert_eq!(search_for(&mut fresh, "lofi"), ["dusty"]);
    assert!(fresh.library.marks.favourites.contains("fx:EQ3"));
}

#[test]
fn space_previews_only_a_listed_sample_under_the_pointer_while_stopped() {
    let ctx = egui::Context::default();
    let mut studio = Studio::with_sample_rate(48_000);
    studio.library.panel = Rect::from_min_size(Pos2::ZERO, Vec2::new(250.0, 600.0));
    studio.library_selected = Some("sample:/nowhere/kick.wav".into());
    studio.sample_paths = vec![PathBuf::from("/nowhere/kick.wav")];
    studio.browser_section = BrowserSection::Samples;
    let press = |studio: &mut Studio, at: Pos2| {
        let mut taken = false;
        let input = egui::RawInput {
            events: vec![egui::Event::PointerMoved(at)],
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| taken = studio.library_space_preview(ctx));
        taken
    };
    let inside = Pos2::new(100.0, 100.0);
    assert!(!press(&mut studio, Pos2::new(600.0, 100.0)));
    assert!(press(&mut studio, inside));
    studio.playing = true;
    assert!(
        !press(&mut studio, inside),
        "transport keeps the key while playing"
    );
    studio.playing = false;
    studio.browser_section = BrowserSection::Effects;
    assert!(!press(&mut studio, inside), "the sample is not on screen");
    studio.browser_section = BrowserSection::All;
    studio.sample_paths.clear();
    assert!(!press(&mut studio, inside), "the sample is filtered out");
}

#[test]
fn tempo_fields_accept_a_tempo_or_a_range() {
    assert_eq!(parse_bpm_range("120"), Some((119.5, 120.5)));
    assert_eq!(parse_bpm_range(" 140 - 90 "), Some((90.0, 140.0)));
    assert_eq!(parse_bpm_range("90-"), None);
    assert_eq!(parse_bpm_range("nan"), None);
}

#[test]
fn a_library_with_filters_draws_without_growing() {
    let ctx = eg_test_context();
    let place = Place::new("draw");
    place.file("kick 808.wav");
    let mut studio = studio_on(&place);
    studio.browser_ready = true;
    studio.browser_section = BrowserSection::Samples;
    for _ in 0..3 {
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(980.0, 640.0))),
                ..Default::default()
            },
            |ctx| {
                studio.studio_browser(ctx);
                let free = ctx.available_rect();
                assert!(
                    (free.left() - studio.browser_width).abs() <= 2.0,
                    "{free:?}"
                );
            },
        );
    }
    assert!(studio.library.panel.width() > 0.0);
}

/// Brief 450 measurement: a 20,000-file library. Scans must finish within
/// ten seconds; the printed numbers go in the handoff. Frame times are
/// bounded only in release, where they mean something.
#[test]
fn twenty_thousand_files_index_quickly_and_leave_the_window_responsive() {
    let place = Place::new("scale");
    for folder in 0..200 {
        fs::create_dir_all(place.0.join(format!("pack {folder:03}"))).unwrap();
    }
    for n in 0..20_000 {
        place.file(&format!("pack {:03}/kick {n:05} 120bpm Am.wav", n % 200));
    }
    let mut studio = Studio::with_sample_rate(48_000);
    studio.sample_roots = vec![place.0.clone()];
    let started = Instant::now();
    studio.rescan_library();
    studio.library_settle();
    let build = started.elapsed();
    let started = Instant::now();
    studio.rescan_library();
    studio.library_settle();
    let rescan = started.elapsed();
    assert_eq!(studio.sample_count(), 20_000);

    let ctx = eg_test_context();
    studio.browser_ready = true;
    studio.browser_section = BrowserSection::Samples;
    let frame = |studio: &mut Studio| {
        let started = Instant::now();
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1540.0, 940.0))),
                ..Default::default()
            },
            |ctx| studio.studio_browser(ctx),
        );
        started.elapsed()
    };
    // The first frames build fonts and layout.
    for _ in 0..3 {
        frame(&mut studio);
    }
    let mut frames = Vec::new();
    let mut queries = Vec::new();
    for text in ["k", "ki", "kic", "kick", "kick 1", "kick 19", "kick 199"] {
        studio.search = text.into();
        let started = Instant::now();
        frames.push(frame(&mut studio));
        studio.library_settle();
        queries.push(started.elapsed());
        frames.push(frame(&mut studio));
    }
    // The frame that takes a changed 20,000-file index.
    place.file("pack 000/late.wav");
    studio.rescan_library();
    std::thread::sleep(Duration::from_secs(1));
    frames.push(frame(&mut studio));
    studio.library_settle();
    assert_eq!(studio.sample_count(), 20_001);
    let worst_frame = frames.iter().max().copied().unwrap_or_default();
    let worst_query = queries.iter().max().copied().unwrap_or_default();
    println!(
        "450: build {build:?}, rescan {rescan:?}, worst query {worst_query:?}, worst frame {worst_frame:?}"
    );
    assert!(build < Duration::from_secs(10), "{build:?}");
    assert!(rescan < Duration::from_secs(10), "{rescan:?}");
    if !cfg!(debug_assertions) {
        assert!(worst_frame < Duration::from_millis(4), "{worst_frame:?}");
    }
}
