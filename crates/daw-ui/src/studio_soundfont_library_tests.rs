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
    studio.soundfont_banks.clear();
    studio.soundfonts.clear();
    studio.soundfont_loads.clear();
    studio.soundfont_error = None;
    studio.soundfont_ready = false;
    studio.soundfont_rebuild_pending = false;
    studio
}

fn pending_load(studio: &mut Studio, bank: &str) -> BankSender {
    let (sender, receiver) = std::sync::mpsc::channel();
    studio.soundfont_loads.insert(bank.into(), receiver);
    sender
}

#[test]
fn installed_banks_are_merged_sorted_and_an_empty_search_says_what_to_do() {
    let mut studio = studio();
    studio.install_soundfont_banks(Vec::new());
    assert!(studio.soundfont_ready);
    assert!(
        studio
            .soundfont_error
            .as_deref()
            .is_some_and(|error| error.starts_with("No .sf2 SoundFont found."))
    );
    assert!(studio.default_bank_name().is_none());
    studio.install_soundfont_banks(vec!["/b/two.sf2".into(), "/a/one.sf2".into()]);
    studio.install_soundfont_banks(vec!["/b/two.sf2".into()]);
    assert_eq!(
        studio.soundfont_banks,
        vec![PathBuf::from("/a/one.sf2"), PathBuf::from("/b/two.sf2")]
    );
    assert!(studio.soundfont_error.is_none());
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
        .soundfonts
        .insert("kept.sf2".into(), load_sound_font(&fixture()).unwrap());
    let _pending = pending_load(&mut studio, "pending.sf2");
    studio.soundfont_error = Some("kept error".into());
    let (_boot, receiver) = std::sync::mpsc::channel();
    studio.boot_soundfont_catalog = Some(BootCatalogJob {
        started: Instant::now(),
        receiver,
    });

    studio.perform_new_project(NewProjectTarget::Blank);

    assert!(studio.soundfont_ready);
    assert_eq!(studio.soundfont_banks, vec![fixture()]);
    assert!(studio.soundfonts.contains_key("kept.sf2"));
    assert!(studio.soundfont_loads.contains_key("pending.sf2"));
    assert_eq!(studio.soundfont_error.as_deref(), Some("kept error"));
    assert!(studio.boot_soundfont_catalog.is_some());
}

#[test]
fn a_finished_load_is_kept_and_asks_for_a_rebuild() {
    let mut studio = studio();
    let sender = pending_load(&mut studio, "good.sf2");
    studio.soundfont_error = Some("old".into());
    studio.poll_soundfont_loads();
    assert!(studio.soundfont_loads.contains_key("good.sf2"), "waiting");
    assert_eq!(studio.soundfont_error.as_deref(), Some("old"));
    assert!(!studio.soundfont_rebuild_pending);
    assert!(sender.send(load_sound_font(&fixture())).is_ok());
    studio.poll_soundfont_loads();
    assert!(studio.soundfont_loads.is_empty());
    assert!(studio.soundfonts.contains_key("good.sf2"));
    assert!(studio.soundfont_error.is_none());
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
    assert!(studio.soundfont_loads.is_empty());
    assert_eq!(studio.soundfont_error.as_deref(), Some("bad bank"));
    drop(pending_load(&mut studio, "gone.sf2"));
    studio.poll_soundfont_loads();
    assert!(studio.soundfont_loads.is_empty());
    assert_eq!(
        studio.soundfont_error.as_deref(),
        Some("soundfont loader stopped: gone.sf2")
    );
    assert!(studio.soundfonts.is_empty());
    assert_eq!(studio.status, status);
    assert!(!studio.soundfont_rebuild_pending);
}

#[test]
fn a_load_starts_only_for_a_known_bank_that_is_not_already_there() {
    let mut studio = studio();
    studio.ensure_soundfont_loaded("unknown.sf2");
    assert!(studio.soundfont_loads.is_empty());
    studio.install_soundfont_banks(vec![fixture()]);
    let name = Studio::soundfont_bank_name(&fixture());
    studio
        .soundfonts
        .insert(name.clone(), load_sound_font(&fixture()).unwrap());
    studio.ensure_soundfont_loaded(&name);
    assert!(studio.soundfont_loads.is_empty());
    studio.soundfonts.clear();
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
        studio.soundfont_error.as_deref(),
        Some("missing soundfont bank: away.sf2")
    );
    assert!(studio.soundfont_loads.is_empty());
}

#[test]
fn rescan_forgets_the_old_banks_and_the_boot_search() {
    let mut studio = studio();
    let gone = PathBuf::from("/nowhere/rescan-forgets-me.sf2");
    studio.install_soundfont_banks(vec![gone.clone()]);
    let (_boot, receiver) = std::sync::mpsc::channel();
    studio.boot_soundfont_catalog = Some(BootCatalogJob {
        started: Instant::now(),
        receiver,
    });
    studio.rescan_soundfonts();
    assert!(studio.boot_soundfont_catalog.is_none());
    assert!(studio.soundfont_ready);
    assert!(!studio.soundfont_banks.contains(&gone));
}

#[test]
fn a_boot_search_that_stops_says_how_to_retry() {
    let mut studio = studio();
    let (sender, receiver) = std::sync::mpsc::channel();
    studio.boot_soundfont_catalog = Some(BootCatalogJob {
        started: Instant::now(),
        receiver,
    });
    drop(sender);
    studio.poll_boot_catalogs(&eg_test_context());
    assert!(studio.boot_soundfont_catalog.is_none());
    assert_eq!(
        studio.soundfont_error.as_deref(),
        Some("SoundFont search did not finish. use instrument rescan to retry.")
    );
    assert!(!studio.soundfont_ready);
}
