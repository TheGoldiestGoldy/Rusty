// SPDX-License-Identifier: GPL-3.0-or-later
use crate::studio::*;

type BankSender = std::sync::mpsc::Sender<Result<SoundFontBank, String>>;

fn fixture() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../daw-engine/tests/fixtures/qa-two-programs.sf2")
}

/// Keep discovery from the real folders of this computer out of the test.
fn studio() -> Studio {
    let mut studio = Studio::with_sample_rate(48_000);
    studio.soundfont_library.clear();
    studio.soundfont_rebuild_pending = false;
    studio
}

fn pending_load(studio: &mut Studio, bank: &str) -> BankSender {
    let (sender, receiver) = std::sync::mpsc::channel();
    studio.soundfont_library.insert_load(bank, receiver);
    sender
}

#[test]
fn installed_banks_are_merged_sorted_and_an_empty_search_says_what_to_do() {
    let mut studio = studio();
    studio.install_soundfont_banks(Vec::new());
    assert!(studio.soundfont_library.ready());
    assert!(
        studio
            .soundfont_library
            .error()
            .map(String::as_str)
            .is_some_and(|error| error.starts_with("No .sf2 SoundFont found."))
    );
    assert!(studio.default_bank_name().is_none());
    studio.install_soundfont_banks(vec!["/b/two.sf2".into(), "/a/one.sf2".into()]);
    studio.install_soundfont_banks(vec!["/b/two.sf2".into()]);
    assert_eq!(
        studio.soundfont_library.banks(),
        vec![PathBuf::from("/a/one.sf2"), PathBuf::from("/b/two.sf2")]
    );
    assert!(studio.soundfont_library.error().is_none());
    assert_eq!(studio.default_bank_name().as_deref(), Some("one.sf2"));
    assert_eq!(
        studio.soundfont_path("two.sf2"),
        Some(PathBuf::from("/b/two.sf2"))
    );
    assert!(studio.soundfont_path("three.sf2").is_none());
}

#[test]
fn a_new_project_keeps_the_banks_the_loads_and_the_message() {
    let mut studio = studio();
    studio.install_soundfont_banks(vec![fixture()]);
    studio
        .soundfont_library
        .insert_loaded("kept.sf2", load_sound_font(&fixture()).unwrap());
    let _pending = pending_load(&mut studio, "pending.sf2");
    studio.soundfont_library.set_error("kept error".into());
    let (_boot, receiver) = std::sync::mpsc::channel();
    studio
        .soundfont_library
        .wait_for_boot_search(BootCatalogJob {
            started: Instant::now(),
            receiver,
        });

    studio.perform_new_project(NewProjectTarget::Blank);

    assert!(studio.soundfont_library.ready());
    assert_eq!(studio.soundfont_library.banks(), vec![fixture()]);
    assert!(studio.soundfont_library.is_loaded("kept.sf2"));
    assert!(studio.soundfont_library.is_loading("pending.sf2"));
    assert_eq!(
        studio.soundfont_library.error().map(String::as_str),
        Some("kept error")
    );
    assert!(studio.soundfont_library.booting());
}

#[test]
fn a_finished_load_is_kept_and_asks_for_a_rebuild() {
    let mut studio = studio();
    let sender = pending_load(&mut studio, "good.sf2");
    studio.soundfont_library.set_error("old".into());
    studio.poll_soundfont_loads();
    assert!(studio.soundfont_library.is_loading("good.sf2"), "waiting");
    assert_eq!(
        studio.soundfont_library.error().map(String::as_str),
        Some("old")
    );
    assert!(!studio.soundfont_rebuild_pending);
    assert!(sender.send(load_sound_font(&fixture())).is_ok());
    studio.poll_soundfont_loads();
    assert!(!studio.soundfont_library.loading());
    assert!(studio.soundfont_library.is_loaded("good.sf2"));
    assert!(studio.soundfont_library.error().is_none());
    assert_eq!(studio.status, "soundfont bank loaded");
    assert!(studio.soundfont_rebuild_pending);
}

#[test]
fn a_failed_or_stopped_load_is_dropped_with_a_message() {
    let mut studio = studio();
    let status = studio.status.clone();
    let sender = pending_load(&mut studio, "bad.sf2");
    assert!(sender.send(Err("bad bank".into())).is_ok());
    studio.poll_soundfont_loads();
    assert!(!studio.soundfont_library.loading());
    assert_eq!(
        studio.soundfont_library.error().map(String::as_str),
        Some("bad bank")
    );
    drop(pending_load(&mut studio, "gone.sf2"));
    studio.poll_soundfont_loads();
    assert!(!studio.soundfont_library.loading());
    assert_eq!(
        studio.soundfont_library.error().map(String::as_str),
        Some("soundfont loader stopped: gone.sf2")
    );
    assert!(studio.soundfont_library.loaded().is_empty());
    assert_eq!(studio.status, status);
    assert!(!studio.soundfont_rebuild_pending);
}

#[test]
fn a_load_starts_only_for_a_known_bank_that_is_not_already_there() {
    let mut studio = studio();
    studio.ensure_soundfont_loaded("unknown.sf2");
    assert!(!studio.soundfont_library.loading());
    studio.install_soundfont_banks(vec![fixture()]);
    let name = Studio::soundfont_bank_name(&fixture());
    studio
        .soundfont_library
        .insert_loaded(name.clone(), load_sound_font(&fixture()).unwrap());
    studio.ensure_soundfont_loaded(&name);
    assert!(!studio.soundfont_library.loading());
    studio.soundfont_library.clear_loaded();
    let sender = pending_load(&mut studio, &name);
    studio.ensure_soundfont_loaded(&name);
    assert!(sender.send(Err("first".into())).is_ok(), "not replaced");
}

#[test]
fn a_project_bank_that_is_not_on_this_computer_is_named() {
    let mut studio = studio();
    let mut track = Track::new(9, "Keys", TrackKind::Midi);
    track.instrument = Some(daw_core::BuiltinInstrument::new("away.sf2", "Piano"));
    studio.project.tracks.push(track);
    studio.load_project_soundfonts();
    assert_eq!(
        studio.soundfont_library.error().map(String::as_str),
        Some("missing soundfont bank: away.sf2")
    );
    assert!(!studio.soundfont_library.loading());
}

#[test]
fn rescan_forgets_the_old_banks_and_the_boot_search() {
    let mut studio = studio();
    let gone = PathBuf::from("/nowhere/rescan-forgets-me.sf2");
    studio.install_soundfont_banks(vec![gone.clone()]);
    let (_boot, receiver) = std::sync::mpsc::channel();
    studio
        .soundfont_library
        .wait_for_boot_search(BootCatalogJob {
            started: Instant::now(),
            receiver,
        });
    studio.rescan_soundfonts();
    assert!(!studio.soundfont_library.booting());
    assert!(studio.soundfont_library.ready());
    assert!(!studio.soundfont_library.banks().contains(&gone));
}

#[test]
fn a_boot_search_that_stops_says_how_to_retry() {
    let mut studio = studio();
    let (sender, receiver) = std::sync::mpsc::channel();
    studio
        .soundfont_library
        .wait_for_boot_search(BootCatalogJob {
            started: Instant::now(),
            receiver,
        });
    drop(sender);
    studio.poll_boot_catalogs(&eg_test_context());
    assert!(!studio.soundfont_library.booting());
    assert_eq!(
        studio.soundfont_library.error().map(String::as_str),
        Some("SoundFont search did not finish. use instrument rescan to retry.")
    );
    assert!(!studio.soundfont_library.ready());
}

#[test]
fn offline_bank_snapshot_shares_exact_loaded_bank_and_refuses_missing() {
    let mut studio = studio();
    let bank = load_sound_font(&fixture()).unwrap();
    studio
        .soundfont_library
        .insert_loaded("kept.sf2", bank.clone());
    let required = ["kept.sf2".to_owned()].into_iter().collect();
    let snapshot = studio
        .soundfont_library
        .snapshot_required(&required)
        .unwrap();
    assert!(std::sync::Arc::ptr_eq(&snapshot["kept.sf2"], &bank));
    studio.soundfont_library.clear_loaded();
    assert!(std::sync::Arc::ptr_eq(&snapshot["kept.sf2"], &bank));
    assert!(
        studio
            .soundfont_library
            .snapshot_required(&required)
            .is_err()
    );
    assert!(
        studio
            .soundfont_library
            .snapshot_required(&Default::default())
            .unwrap()
            .is_empty()
    );
}
