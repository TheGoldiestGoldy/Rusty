// SPDX-License-Identifier: GPL-3.0-or-later
// What the parameter cards remember between frames, and what a new project
// forgets.

use super::plugin_param_tests::fixture_insert;
use super::*;

fn two_inserts() -> Project {
    let mut project = Project::new("cards", Tempo::default());
    let mut track = Track::new(1, "Cards", TrackKind::Audio);
    for (uid, param) in [(11, 3), (22, 5)] {
        let mut insert = fixture_insert(PathBuf::from("/nowhere/cards.clap"));
        insert.uid = uid;
        insert.last_touched = Some(param);
        track.live_inserts.push(insert);
    }
    project.tracks = vec![track];
    project
}

#[test]
fn a_late_touch_notice_from_the_same_device_is_ignored() {
    let mut studio = Studio::with_sample_rate(48_000);
    studio.project = two_inserts();
    studio.record_plugin_touch(1, 0, 2, 13);
    studio.dirty = false;
    studio.record_plugin_touch(1, 0, 1, 7);
    assert_eq!(
        studio.project.tracks[0].live_inserts[0].last_touched,
        Some(13)
    );
    assert!(!studio.dirty);
}

#[test]
fn a_new_project_forgets_which_parameter_moved_last() {
    let mut studio = Studio::with_sample_rate(48_000);
    studio.project = two_inserts();
    studio.record_plugin_touch(1, 0, 1, 13);
    assert!(studio.install_project_at(None, two_inserts(), HashMap::new(), Vec::new()));
    studio.add_last_touched_automation(1);
    assert!(studio.status.contains("move a plug-in parameter"));
    assert!(studio.project.tracks[0].automation.is_empty());
}

#[test]
fn a_new_project_keeps_the_automated_filter_and_the_load_attempts() {
    let mut studio = Studio::with_sample_rate(48_000);
    studio.plugin_params.automated_only = true;
    studio.plugin_params.autoload = true;
    studio.plugin_params.autoload_tried.insert((1, 0));
    assert!(studio.install_project_at(None, two_inserts(), HashMap::new(), Vec::new()));
    assert!(studio.plugin_params.automated_only);
    assert!(studio.plugin_params.autoload);
    assert!(studio.plugin_params.autoload_tried.contains(&(1, 0)));
}
