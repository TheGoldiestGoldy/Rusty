// SPDX-License-Identifier: GPL-3.0-or-later
use crate::studio::*;

fn class(id: &str) -> PluginClass {
    PluginClass::parse(&format!("format=clap\tid={id}\tfeatures=audio-effect")).unwrap()
}

#[test]
fn a_new_project_drops_the_render_and_keeps_the_scan_and_the_inspection() {
    let mut studio = Studio::with_sample_rate(48_000);
    let bundle = PathBuf::from("kept.clap");
    studio.install_plugin_scan(vec![bundle.clone()]);
    studio.plugin_catalog.select(bundle.clone());
    studio.plugin_catalog.set_classes(vec![class("kept")]);
    studio.plugin_catalog.choose_class("kept".into());
    studio.plugin_catalog.set_scan_error("kept error".into());
    let (_scan, receiver) = mpsc::channel();
    studio.plugin_catalog.scan_started(bundle.clone(), receiver);
    let (_render, receiver) = mpsc::channel();
    studio.plugin_catalog.render_started(receiver);

    studio.perform_new_project(NewProjectTarget::Blank);

    assert!(!studio.plugin_catalog.rendering());
    assert_eq!(studio.plugin_catalog.paths(), vec![bundle.clone()]);
    assert!(studio.plugin_catalog.known_identity(&bundle).is_some());
    assert_eq!(studio.plugin_catalog.selected(), Some(&bundle));
    assert_eq!(studio.plugin_catalog.classes(), vec![class("kept")]);
    assert_eq!(
        studio.plugin_catalog.class_id().map(String::as_str),
        Some("kept")
    );
    assert_eq!(studio.plugin_catalog.scan_error(), Some("kept error"));
    assert!(studio.plugin_catalog.scanning());
}

#[test]
fn a_finished_inspection_chooses_the_first_class() {
    let mut studio = Studio::with_sample_rate(48_000);
    let bundle = PathBuf::from("two.clap");
    studio.plugin_catalog.select(bundle.clone());
    studio.plugin_manager.inspect_only = true;
    let (sender, receiver) = mpsc::channel();
    studio.plugin_catalog.scan_started(bundle.clone(), receiver);
    studio.poll_plugin_scan();
    assert!(studio.plugin_catalog.scanning(), "still waiting");
    assert!(sender.send(Ok(vec![class("one"), class("two")])).is_ok());
    studio.poll_plugin_scan();
    assert!(!studio.plugin_catalog.scanning());
    assert_eq!(
        studio.plugin_catalog.classes(),
        vec![class("one"), class("two")]
    );
    assert_eq!(
        studio.plugin_catalog.class_id().map(String::as_str),
        Some("one")
    );
    // Choosing the same bundle again keeps what was read.
    studio.select_plugin_bundle(bundle);
    assert_eq!(studio.plugin_catalog.classes().len(), 2);
}

#[test]
fn a_render_that_ends_without_an_answer_fails_and_is_cleared() {
    let mut studio = Studio::with_sample_rate(48_000);
    let (sender, receiver) = mpsc::channel();
    studio.plugin_catalog.render_started(receiver);
    studio.poll_plugin_job();
    assert!(studio.plugin_catalog.rendering(), "still waiting");
    drop(sender);
    studio.poll_plugin_job();
    assert!(!studio.plugin_catalog.rendering());
    assert_eq!(studio.error.as_deref(), Some("plug-in render stopped."));
    assert_eq!(
        studio.status,
        "plug-in render failed; original clips untouched"
    );
    studio.plugin_render_start();
    assert_eq!(
        studio.error.as_deref(),
        Some("select a native linux clap, vst2 or vst3 plugin first")
    );
}

#[test]
fn a_blocked_bundle_is_neither_inspected_nor_rendered() {
    let mut studio = Studio::with_sample_rate(48_000);
    let bundle = PathBuf::from("off.clap");
    studio
        .plugin_manager
        .disabled
        .insert(PluginManager::key(&bundle));
    let reason = studio
        .plugin_manager
        .blocked_reason(&bundle)
        .unwrap()
        .to_owned();
    studio.select_plugin_bundle(bundle);
    assert!(!studio.plugin_catalog.scanning());
    assert_eq!(
        studio.plugin_catalog.scan_error(),
        Some(reason.clone().as_str())
    );
    studio.plugin_catalog.choose_class("org.test".into());
    studio.plugin_render_start();
    assert!(!studio.plugin_catalog.rendering());
    assert_eq!(studio.error, Some(format!("plug-in unavailable: {reason}")));
}
