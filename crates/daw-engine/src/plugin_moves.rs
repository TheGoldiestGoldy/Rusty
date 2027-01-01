// SPDX-License-Identifier: GPL-3.0-or-later
//! Values that a plug-in moved by itself.
//!
//! A preset, the mouse wheel, a double-click, a button or a menu in a plug-in's
//! own window often reaches Rusty as new values alone: no gesture, and no word
//! that the state changed. Such a value is known only to the plug-in. What
//! Rusty's own knob or automation moves comes back the same way and is no news,
//! nor is what the plug-in moves along with it.

use super::{LET_GO, LivePluginControl};
use crate::plugin_params::{PluginParamTable, PluginParamValue};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// More reports of what Rusty moved can follow for this long.
pub(super) const ECHO: Duration = Duration::from_millis(250);

/// A parameter that Rusty moved.
struct ByRusty {
    at: Instant,
    /// The value of Rusty's own knob has not come back yet, however long ago.
    due: bool,
}

#[derive(Default)]
pub(super) struct Moves {
    by_rusty: BTreeMap<u32, ByRusty>,
    moved: BTreeSet<u32>,
}

impl Moves {
    /// Rusty's own knob sets this parameter. That is newer than any move of the
    /// plug-in's.
    pub(super) fn knob_moved(&mut self, id: u32) {
        let at = Instant::now();
        self.by_rusty.insert(id, ByRusty { at, due: true });
        self.moved.remove(&id);
    }

    /// Automation moves this parameter.
    fn automated(&mut self, id: u32) {
        let at = Instant::now();
        self.by_rusty.insert(id, ByRusty { at, due: false });
    }

    /// The plug-in told of these values, and `changed` are new.
    fn reported(&mut self, report: &[PluginParamValue], changed: Vec<u32>) {
        let mut echo = false;
        for value in report {
            if let Some(ours) = self.by_rusty.get_mut(&value.id)
                && (ours.due || ours.at.elapsed() < ECHO)
            {
                echo = true;
                if std::mem::take(&mut ours.due) {
                    ours.at = Instant::now();
                }
            }
        }
        if !echo {
            self.moved.extend(changed);
        }
    }

    /// The value the plug-in has now counts as set by hand.
    pub(super) fn touched(&mut self, id: u32) {
        self.moved.remove(&id);
    }
}

/// The parameters in `report` whose value is new to `table`, as far as a hand
/// can have moved them: no meters and nothing that Rusty could not set.
pub(super) fn changed(table: &PluginParamTable, report: &[PluginParamValue]) -> Vec<u32> {
    let changed = report.iter().filter(|value| {
        table
            .get(value.id)
            .is_some_and(|param| param.info.automatable() && param.value != value.value)
    });
    changed.map(|value| value.id).collect()
}

impl LivePluginControl {
    /// Whether automation has owned this parameter since the worker started.
    fn was_automated(&self, id: u32) -> bool {
        let encoded = u64::from(id) + 1;
        self.automation_ids
            .iter()
            .any(|slot| slot.load(Ordering::SeqCst) & !LET_GO == encoded)
    }

    /// Whether automation has owned any parameter since the worker started.
    pub fn has_automation(&self) -> bool {
        self.automation_ids
            .iter()
            .any(|slot| slot.load(Ordering::Acquire) != 0)
    }

    /// Whether a value moved that nobody touched and no automation moved.
    pub fn take_moved_notice(&self) -> bool {
        let Ok(mut moves) = self.moves.lock() else {
            return false;
        };
        !std::mem::take(&mut moves.moved).is_empty()
    }

    /// Whether the plug-in changed by itself and nobody has taken the notice.
    pub fn notice_waiting(&self) -> bool {
        self.dirty_notice.load(Ordering::Acquire) || self.move_waiting()
    }

    /// Whether a value moved by itself and nobody has taken the notice.
    pub fn move_waiting(&self) -> bool {
        self.moves.lock().is_ok_and(|moves| !moves.moved.is_empty())
    }

    pub(super) fn note_moves(&self, report: &[PluginParamValue], mut changed: Vec<u32>) {
        let Ok(mut moves) = self.moves.lock() else {
            return;
        };
        for id in report.iter().map(|value| value.id) {
            if self.was_automated(id) {
                // The first report can come after automation has let go of it.
                if self.is_automated(id) || !moves.by_rusty.contains_key(&id) {
                    moves.automated(id);
                }
                changed.retain(|&other| other != id);
            }
        }
        moves.reported(report, changed);
    }

    /// Where the audio callback notes that automation owns `id` from now on:
    /// its own place from before, an empty one, or that of another parameter
    /// that automation has let go of.
    pub(super) fn place_for_automation_of(&self, id: u32) -> Option<&AtomicU64> {
        let before = (u64::from(id) + 1) | LET_GO;
        let find = |wanted: &dyn Fn(u64) -> bool| {
            let mut slots = self.automation_ids.iter();
            slots.find(|slot| wanted(slot.load(Ordering::Relaxed)))
        };
        find(&|owner| owner == before)
            .or_else(|| find(&|owner| owner == 0))
            .or_else(|| find(&|owner| owner & LET_GO != 0))
    }
}
