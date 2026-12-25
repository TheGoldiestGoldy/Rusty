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
    studio.plugin_selected = Some(bundle.clone());
    studio.plugin_classes = vec![class("kept")];
    studio.selected_class_id = Some("kept".into());
    studio.plugin_scan_error = Some("kept error".into());
    let (_scan, receiver) = mpsc::channel();
    studio.plugin_scan_job = Some((bundle.clone(), receiver));
    let (_render, receiver) = mpsc::channel();
    studio.plugin_job = Some(receiver);

    studio.perform_new_project(NewProjectTarget::Blank);

    assert!(studio.plugin_job.is_none());
    assert_eq!(studio.plugin_paths, vec![bundle.clone()]);
    assert!(studio.plugin_identities.contains_key(&bundle));
    assert_eq!(studio.plugin_selected, Some(bundle));
    assert_eq!(studio.plugin_classes, vec![class("kept")]);
    assert_eq!(studio.selected_class_id.as_deref(), Some("kept"));
    assert_eq!(studio.plugin_scan_error.as_deref(), Some("kept error"));
    assert!(studio.plugin_scan_job.is_some());
}

#[test]
fn a_finished_inspection_chooses_the_first_class() {
    let mut studio = Studio::with_sample_rate(48_000);
    let bundle = PathBuf::from("two.clap");
    studio.plugin_selected = Some(bundle.clone());
    studio.plugin_manager.inspect_only = true;
    let (sender, receiver) = mpsc::channel();
    studio.plugin_scan_job = Some((bundle.clone(), receiver));
    studio.poll_plugin_scan();
    assert!(studio.plugin_scan_job.is_some(), "still waiting");
    assert!(sender.send(Ok(vec![class("one"), class("two")])).is_ok());
    studio.poll_plugin_scan();
    assert!(studio.plugin_scan_job.is_none());
    assert_eq!(studio.plugin_classes, vec![class("one"), class("two")]);
    assert_eq!(studio.selected_class_id.as_deref(), Some("one"));
    // Choosing the same bundle again keeps what was read.
    studio.select_plugin_bundle(bundle);
    assert_eq!(studio.plugin_classes.len(), 2);
}

#[test]
fn a_render_that_ends_without_an_answer_stays_pending() {
    let mut studio = Studio::with_sample_rate(48_000);
    let (sender, receiver) = mpsc::channel();
    studio.plugin_job = Some(receiver);
    drop(sender);
    studio.poll_plugin_job();
    assert!(studio.plugin_job.is_some());
    studio.plugin_render_start();
    assert_eq!(studio.status, "a plugin render is already running");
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
    assert!(studio.plugin_scan_job.is_none());
    assert_eq!(studio.plugin_scan_error, Some(reason.clone()));
    studio.selected_class_id = Some("org.test".into());
    studio.plugin_render_start();
    assert!(studio.plugin_job.is_none());
    assert_eq!(studio.error, Some(format!("plug-in unavailable: {reason}")));
}
