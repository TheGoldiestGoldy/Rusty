// SPDX-License-Identifier: GPL-3.0-or-later
//! Which value counts as set by hand when a knob is turned in a plug-in's own
//! window. The worker tells of a gesture at once and of a value one reply
//! later, so the two rarely arrive together.
use super::*;

const KNOB: u32 = 5;

fn value(value: f64) -> PluginParamValue {
    PluginParamValue {
        id: KNOB,
        value,
        text: String::new(),
    }
}

/// A running plug-in whose knob stands at 0.25.
fn plugin() -> (LivePluginEffect, LivePluginControl) {
    let (bridge, worker) = live_plugin_pair();
    let control = worker.control();
    let info = PluginParamInfo {
        id: KNOB,
        name: "Knob".into(),
        module: String::new(),
        min: 0.0,
        max: 1.0,
        default: 0.5,
        flags: crate::plugin_params::flags::AUTOMATABLE,
        steps: 0,
    };
    control.load_params(vec![(info, value(0.25))]);
    (bridge, control)
}

fn set_by_hand(control: &LivePluginControl) -> Option<f64> {
    let values = control.manual_parameter_values().unwrap();
    let knob = values.iter().find(|(id, _)| *id == KNOB);
    knob.map(|&(_, value)| value)
}

#[test]
fn the_last_value_of_a_drag_is_the_one_set_by_hand() {
    let (_bridge, control) = plugin();
    // The gesture begins. Its values follow, each a reply after its block.
    control.mark_param_touched(KNOB, &[]);
    for level in [0.4, 0.6, 0.8] {
        control.report_params(&[value(level)]);
    }
    // It ends in a block of its own, so nothing is reported with it.
    control.mark_param_touched(KNOB, &[]);
    assert_eq!(set_by_hand(&control), Some(0.8));
}

#[test]
fn a_value_that_arrives_after_the_end_of_its_drag_is_set_by_hand() {
    let (_bridge, control) = plugin();
    control.mark_param_touched(KNOB, &[]);
    control.report_params(&[value(0.4)]);
    // The last block held a value and the end of the gesture. The reply that
    // tells of the end carries the value of the block before.
    control.report_params(&[value(0.6)]);
    control.mark_param_touched(KNOB, &[value(0.6)]);
    control.report_params(&[value(0.8)]);
    assert_eq!(set_by_hand(&control), Some(0.8));
}

#[test]
fn a_late_report_from_the_window_does_not_undo_rustys_own_knob() {
    let (_bridge, control) = plugin();
    control.mark_param_touched(KNOB, &[]);
    control.report_params(&[value(0.4)]);
    assert_eq!(set_by_hand(&control), Some(0.4));
    // He lets go of the knob in the window and turns the same one on
    // Rusty's card. The window's last value is still on its way.
    assert!(control.set_param(KNOB, 0.7));
    control.report_params(&[value(0.5)]);
    assert_eq!(set_by_hand(&control), Some(0.7));
    // The next touch in the window counts again.
    control.mark_param_touched(KNOB, &[]);
    control.report_params(&[value(0.6)]);
    assert_eq!(set_by_hand(&control), Some(0.6));
}

#[test]
fn automation_of_another_knob_leaves_the_rest_of_a_drag_alone() {
    let (mut bridge, control) = plugin();
    control.mark_param_touched(KNOB, &[]);
    control.report_params(&[value(0.4)]);
    bridge.automate(KNOB + 1, 1.0, 0);
    bridge.retain_automation(|_| false);
    control.report_params(&[value(0.8)]);
    assert_eq!(set_by_hand(&control), Some(0.8));
}

#[test]
fn another_knob_of_rustys_leaves_the_touch_in_the_window_alone() {
    let (_bridge, control) = plugin();
    control.mark_param_touched(KNOB, &[]);
    assert!(control.set_param(KNOB + 1, 0.7));
    control.report_params(&[value(0.5)]);
    assert_eq!(set_by_hand(&control), Some(0.5));
}

#[test]
fn a_drag_on_an_automated_knob_sets_nothing_by_hand() {
    let (mut bridge, control) = plugin();
    bridge.automate(KNOB, 1.0, 0);
    control.mark_param_touched(KNOB, &[]);
    for level in [0.4, 0.6, 0.8] {
        control.report_params(&[value(level)]);
    }
    control.mark_param_touched(KNOB, &[]);
    assert_eq!(set_by_hand(&control), Some(0.25));
}

#[test]
fn automation_that_takes_over_a_turned_knob_sets_nothing_by_hand() {
    let (mut bridge, control) = plugin();
    control.mark_param_touched(KNOB, &[]);
    control.report_params(&[value(0.4)]);
    bridge.automate(KNOB, 1.0, 0);
    control.report_params(&[value(1.0)]);
    assert_eq!(set_by_hand(&control), Some(0.4));
}
