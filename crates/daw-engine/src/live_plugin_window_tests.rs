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

fn follower(value: f64) -> PluginParamValue {
    PluginParamValue {
        id: KNOB + 1,
        value,
        text: String::new(),
    }
}

/// `plugin` with a second knob that stands at 0.5.
fn plugin_with_follower() -> (LivePluginEffect, LivePluginControl) {
    let (bridge, control) = plugin();
    let info = |id| PluginParamInfo {
        id,
        name: "Knob".into(),
        module: String::new(),
        min: 0.0,
        max: 1.0,
        default: 0.5,
        flags: crate::plugin_params::flags::AUTOMATABLE,
        steps: 0,
    };
    control.load_params(vec![
        (info(KNOB), value(0.25)),
        (info(KNOB + 1), follower(0.5)),
    ]);
    (bridge, control)
}

#[test]
fn a_value_the_plugin_moved_without_a_touch_counts_as_moved() {
    let (_bridge, control) = plugin_with_follower();
    assert!(!control.take_moved_notice());
    // The same values again tell nothing.
    control.report_params(&[value(0.25), follower(0.5)]);
    assert!(!control.take_moved_notice());
    // A preset: two knobs at once, nobody touched either.
    control.report_params(&[value(0.6), follower(0.1)]);
    assert!(control.take_moved_notice());
    assert!(!control.take_moved_notice(), "told once");
    // VST3 tells of a preset with a touch of one of its knobs.
    control.report_params(&[value(0.7), follower(0.2)]);
    control.mark_param_touched(KNOB, &[value(0.7), follower(0.2)]);
    assert!(control.take_moved_notice());
}

#[test]
fn a_touched_knob_does_not_count_as_moved() {
    let (_bridge, control) = plugin_with_follower();
    // The gesture first, its value a reply later.
    control.mark_param_touched(KNOB, &[]);
    control.report_params(&[value(0.4)]);
    assert!(!control.take_moved_notice());
    // Another one, told of together with its value.
    control.report_params(&[follower(0.9)]);
    control.mark_param_touched(KNOB + 1, &[follower(0.9)]);
    assert!(!control.take_moved_notice());
    assert_eq!(
        control.manual_parameter_values().unwrap(),
        [(KNOB, 0.4), (KNOB + 1, 0.9)]
    );
}

/// A click on one control and a whole drag of another before Rusty hears of
/// either: the touch of the click is told last, and the value of the drag
/// comes after that.
#[test]
fn a_value_of_a_drag_that_another_touch_hides_counts_as_moved() {
    let (_bridge, control) = plugin_with_follower();
    control.report_params(&[follower(0.9)]);
    control.mark_param_touched(KNOB, &[follower(0.9)]);
    control.mark_param_touched(KNOB + 1, &[follower(0.9)]);
    assert!(!control.take_moved_notice());
    control.report_params(&[value(0.8)]);
    assert_eq!(set_by_hand(&control), Some(0.25), "it may be anything");
    assert!(control.take_moved_notice());
    // The end of a drag says nothing new, so it does not take the move back.
    control.report_params(&[value(0.85)]);
    control.mark_param_touched(KNOB, &[]);
    assert!(control.take_moved_notice());
}

#[test]
fn automation_and_its_late_echo_count_as_nothing_moved() {
    let (mut bridge, control) = plugin_with_follower();
    bridge.automate(KNOB, 1.0, 0);
    // What the plug-in moves along with it is not news either.
    control.report_params(&[value(1.0), follower(0.0)]);
    assert!(!control.take_moved_notice());
    bridge.retain_automation(|_| false);
    control.report_params(&[value(0.9), follower(0.1)]);
    assert!(!control.take_moved_notice(), "a late echo");
}

#[test]
fn automation_that_ended_before_its_first_report_counts_as_nothing_moved() {
    let (mut bridge, control) = plugin_with_follower();
    bridge.automate(KNOB, 1.0, 0);
    bridge.retain_automation(|_| false);
    control.report_params(&[value(1.0)]);
    assert!(!control.take_moved_notice());
    // It owned that knob alone.
    std::thread::sleep(plugin_moves::ECHO);
    control.report_params(&[follower(0.1)]);
    assert!(control.take_moved_notice());
}

#[test]
fn automation_may_come_back_to_a_knob_as_often_as_it_likes() {
    let (mut bridge, control) = plugin_with_follower();
    // More knobs than there are places for the ones that automation owns.
    for round in 0..3 {
        for id in 0..LIVE_PARAM_CAPACITY as u32 {
            bridge.automate(id + round, 1.0, 0);
            assert!(control.is_automated(id + round), "{round} {id}");
        }
        bridge.retain_automation(|_| false);
        assert!(!control.is_automated(KNOB));
    }
}

#[test]
fn the_echo_of_rustys_own_knob_counts_as_nothing_moved() {
    let (_bridge, control) = plugin_with_follower();
    assert!(control.set_param(KNOB, 0.7));
    // The plug-in rounds the value and moves another knob along with it. On a
    // busy computer that takes a while.
    std::thread::sleep(plugin_moves::ECHO);
    control.report_params(&[value(0.69), follower(0.3)]);
    assert!(!control.take_moved_notice());
    control.report_params(&[value(0.7), follower(0.31)]);
    assert!(!control.take_moved_notice(), "more of it");
    // Then a preset in the window.
    std::thread::sleep(plugin_moves::ECHO);
    control.report_params(&[value(0.2), follower(0.9)]);
    assert!(control.take_moved_notice());
}

#[test]
fn a_meter_and_a_knob_that_cannot_be_automated_count_as_nothing_moved() {
    let (_bridge, control) = plugin();
    let info = |id, flags| PluginParamInfo {
        id,
        name: "Meter".into(),
        module: String::new(),
        min: 0.0,
        max: 1.0,
        default: 0.0,
        flags,
        steps: 0,
    };
    use crate::plugin_params::flags::{AUTOMATABLE, READ_ONLY};
    control.load_params(vec![
        (info(KNOB, AUTOMATABLE | READ_ONLY), value(0.0)),
        (info(KNOB + 1, 0), follower(0.0)),
    ]);
    control.report_params(&[value(0.5), follower(0.5)]);
    assert!(!control.take_moved_notice());
}
