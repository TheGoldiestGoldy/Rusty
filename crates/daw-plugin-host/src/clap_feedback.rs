// SPDX-License-Identifier: GPL-3.0-or-later
//! What a CLAP plug-in moved by itself in a block or a flush, and which knob
//! the user's hand was on.
use crate::worker_link::Collected;
use clack_host::events::event_types::{
    ParamGestureBeginEvent, ParamGestureEndEvent, ParamValueEvent,
};
use clack_host::prelude::*;
use daw_engine::plugin_editor::{Notice, notice};
use daw_engine::plugin_params::PluginParamInfo;
use std::collections::HashMap;

/// Silent blocks run at most ten times a second, so more knobs than this never
/// wait for a report. One that did would be forgotten.
const MAX_FLICKED: usize = 32;

pub struct ClapFeedback {
    /// (ID, plain value) of every parameter that moved since the last report.
    pub touched: Vec<(u32, f64)>,
    /// The latest gesture, for Rusty. Touch-to-arm needs no more.
    gestures: Vec<Notice>,
    /// Parameters whose gesture has begun and not ended.
    held: Vec<u32>,
    /// Turned without a gesture, the latest last. Rusty hears of each together
    /// with its value, which comes a reply later or more. Never grows.
    flicked: Vec<u32>,
}

fn touch(id: u32) -> Notice {
    Notice {
        kind: notice::PARAM_TOUCHED,
        value: id,
    }
}

impl ClapFeedback {
    pub fn new() -> Self {
        Self {
            touched: Vec::new(),
            gestures: Vec::new(),
            held: Vec::new(),
            flicked: Vec::with_capacity(MAX_FLICKED),
        }
    }

    pub fn collect(&mut self, events: &EventBuffer) {
        for event in events.iter() {
            if let Some(change) = event.as_event::<ParamValueEvent>()
                && let Some(id) = change.param_id()
            {
                self.touched.push((id.get(), change.value()));
            }
            let gesture = if let Some(begin) = event.as_event::<ParamGestureBeginEvent>() {
                let id = begin.param_id().map(|id| id.get());
                if let Some(id) = id
                    && !self.held.contains(&id)
                {
                    self.held.push(id);
                }
                id
            } else {
                let end = event.as_event::<ParamGestureEndEvent>();
                let id = end.and_then(|end| end.param_id()).map(|id| id.get());
                self.held.retain(|&held| Some(held) != id);
                id
            };
            if let Some(id) = gesture {
                self.gestures.clear();
                self.gestures.push(touch(id));
            }
        }
    }

    /// After a block of a parked plug-in. A quick turn, a click or the wheel
    /// can begin and end between two of these blocks, and LSP's plug-ins then
    /// leave out the gesture, or send only the end of the drag before. No
    /// automation runs here, so a knob that moved alone was turned by hand,
    /// unless it follows another one that is still held.
    pub fn collect_parked(&mut self, events: &EventBuffer, infos: &HashMap<u32, PluginParamInfo>) {
        self.collect(events);
        let Some(&(id, _)) = self.touched.first() else {
            return;
        };
        if self.touched.iter().any(|&(other, _)| other != id)
            || self.gestures.iter().any(|gesture| gesture.value == id)
            || !infos.get(&id).is_some_and(PluginParamInfo::automatable)
        {
            return;
        }
        if self.held.is_empty() {
            self.flicked.retain(|&waiting| waiting != id);
            if self.flicked.len() < MAX_FLICKED {
                self.flicked.push(id);
            }
        } else if self.held == [id] {
            self.gestures.push(touch(id));
        }
    }

    /// Add the gestures to the reply that is being put together.
    pub fn tell(&mut self, reply: &mut Collected) {
        reply.notices.append(&mut self.gestures);
        self.flicked.retain(|&id| {
            let waits = !reply.report.iter().any(|value| value.id == id);
            if !waits {
                reply.notices.push(touch(id));
            }
            waits
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clack_host::events::Pckn;
    use clack_host::utils::ClapId;
    use daw_engine::plugin_params::{PluginParamValue, flags};

    const A: u32 = 1;
    const B: u32 = 2;

    enum Did {
        Begin(u32),
        Value(u32),
        End(u32),
    }
    use Did::*;

    /// One exchange after another: what a parked block held, and the report
    /// that came back with it. Returns what Rusty was told he touched.
    fn exchanges(all: &[(&[Did], &[u32])]) -> Vec<Vec<u32>> {
        let infos = [A, B].map(|id| {
            let info = PluginParamInfo {
                id,
                name: String::new(),
                module: String::new(),
                min: 0.0,
                max: 1.0,
                default: 0.0,
                flags: flags::AUTOMATABLE,
                steps: 0,
            };
            (id, info)
        });
        let infos = HashMap::from(infos);
        let mut feedback = ClapFeedback::new();
        let told = all.iter().map(|(block, report)| {
            let mut events = EventBuffer::new();
            for did in *block {
                let (Begin(id) | Value(id) | End(id)) = did;
                let id = ClapId::new(*id);
                match did {
                    Begin(_) => events.push(&ParamGestureBeginEvent::new(0, id)),
                    Value(_) => {
                        events.push(&ParamValueEvent::new(0, id, Pckn::match_all(), 0.5));
                    }
                    End(_) => events.push(&ParamGestureEndEvent::new(0, id)),
                }
            }
            feedback.touched.clear();
            feedback.collect_parked(&events, &infos);
            let mut reply = Collected::default();
            for &id in *report {
                reply.report.push(PluginParamValue {
                    id,
                    value: 0.5,
                    text: String::new(),
                });
            }
            feedback.tell(&mut reply);
            reply.notices.iter().map(|notice| notice.value).collect()
        });
        told.collect()
    }

    /// Blocks whose values are reported in the same exchange.
    fn touches(blocks: &[&[Did]]) -> Vec<Vec<u32>> {
        let all: Vec<(&[Did], &[u32])> = blocks.iter().map(|block| (*block, &[A, B][..])).collect();
        exchanges(&all)
    }

    #[test]
    fn a_click_that_comes_with_the_end_of_a_drag_is_a_touch_of_its_own() {
        assert_eq!(
            touches(&[&[Begin(A), Value(A)], &[End(A), Value(B)]]),
            [vec![A], vec![A, B]]
        );
        assert_eq!(touches(&[&[Value(B)]]), [vec![B]]);
    }

    #[test]
    fn a_knob_that_follows_a_drag_was_not_touched() {
        assert_eq!(
            touches(&[
                &[Begin(A), Value(A), Value(B)],
                &[Value(B)],
                &[Value(A)],
                &[Value(A), Value(B), End(A)],
            ]),
            [vec![A], vec![], vec![A], vec![A]]
        );
    }

    #[test]
    fn several_knobs_that_move_together_were_not_touched() {
        assert_eq!(touches(&[&[Value(A), Value(B)]]), [Vec::<u32>::new()]);
    }

    #[test]
    fn a_touch_without_a_gesture_waits_for_its_value() {
        let none = Vec::<u32>::new();
        // Another block may run before the report of the one that moved it.
        assert_eq!(
            exchanges(&[(&[Value(B)], &[]), (&[], &[]), (&[], &[B]), (&[], &[B])]),
            [none.clone(), none.clone(), vec![B], none.clone()]
        );
        assert_eq!(
            exchanges(&[(&[Value(A)], &[]), (&[Value(B)], &[A]), (&[], &[B])]),
            [none.clone(), vec![A], vec![B]]
        );
        // The one he touched last comes last.
        assert_eq!(
            exchanges(&[
                (&[Value(A)], &[]),
                (&[Value(B)], &[]),
                (&[Value(A)], &[]),
                (&[], &[A, B]),
            ]),
            [none.clone(), none.clone(), none, vec![B, A]]
        );
    }
}
