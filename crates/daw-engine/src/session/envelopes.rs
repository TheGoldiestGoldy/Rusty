// SPDX-License-Identifier: GPL-3.0-or-later
use super::SessionClock;
use crate::arrangement_schedule::{ArrangementAction, AutomationParam, AutomationSpan};
use crate::engine::EngineCommand;
use daw_core::{AutomationSegment, ClipEnvelope};

#[derive(Clone, Copy, Debug)]
pub(crate) enum SessionFaderValue {
    Fixed(f32),
    Curve { span: AutomationSpan, start: u64 },
}

impl SessionFaderValue {
    pub(crate) fn at(self, frame: u64) -> f32 {
        match self {
            Self::Fixed(value) => value,
            Self::Curve { span, start } => span.value_at(frame.saturating_sub(start)),
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) enum SessionEnvelopeAction {
    Fader {
        node: u32,
        pan: bool,
        value: Option<SessionFaderValue>,
    },
    Send {
        from: u32,
        to: u32,
        value: Option<SessionFaderValue>,
    },
    Arrangement(ArrangementAction),
}

/// An authored clip-local curve and one resolved graph endpoint. Clip editing
/// and graph construction run on the control thread. The engine submits the
/// same copyable automation actions used by the Arrangement sequencer.
#[derive(Clone, Debug)]
pub struct SessionEnvelope {
    node: u32,
    param: AutomationParam,
    envelope: ClipEnvelope,
}

impl SessionEnvelope {
    pub fn new(node: u32, param: AutomationParam, mut envelope: ClipEnvelope) -> Self {
        envelope.lane.sort();
        Self {
            node,
            param,
            envelope,
        }
    }

    fn mixer(&self, value: Option<SessionFaderValue>) -> Option<SessionEnvelopeAction> {
        match self.param {
            AutomationParam::Gain | AutomationParam::Pan => Some(SessionEnvelopeAction::Fader {
                node: self.node,
                pan: self.param == AutomationParam::Pan,
                value,
            }),
            AutomationParam::Send { to } => Some(SessionEnvelopeAction::Send {
                from: self.node,
                to,
                value,
            }),
            _ => None,
        }
    }

    pub(super) fn reset(&self) -> SessionEnvelopeAction {
        if let Some(action) = self.mixer(None) {
            return action;
        }
        let command = match self.param {
            AutomationParam::Plugin { insert, param } => EngineCommand::ReleasePluginParam {
                node: self.node,
                insert,
                param,
            },
            AutomationParam::NativeEffect { device, param } => EngineCommand::ReleaseNativeEffect {
                node: self.node,
                device,
                param,
            },
            _ => unreachable!("mixer targets have their own overlay"),
        };
        SessionEnvelopeAction::Arrangement(command.into())
    }

    /// Chase the in-progress segment and report the first sample where its
    /// ownership or shape needs to be evaluated again.
    pub(super) fn chase(
        &self,
        frame: u64,
        clock: &SessionClock,
        linked_anchor: i64,
        launch_anchor: i64,
        clip_ticks: i64,
        mut use_action: impl FnMut(SessionEnvelopeAction),
    ) -> u64 {
        let lane = &self.envelope.lane;
        let points = &lane.points;
        if !lane.enabled || points.is_empty() {
            return u64::MAX;
        }
        let length = self.envelope.length(clip_ticks);
        let anchor = if self.envelope.loop_ticks.is_none() {
            linked_anchor
        } else {
            let at = clock.tick(frame as f64).round() as i64;
            let loops = at.saturating_sub(launch_anchor).max(0) / length;
            let candidate = launch_anchor.saturating_add(loops.saturating_mul(length));
            if loops > 0 && clock.frame(candidate) > frame {
                candidate.saturating_sub(length)
            } else {
                candidate
            }
        };
        let at_point = |point: &daw_core::AutomationPoint| {
            clock.frame(anchor.saturating_add(point.time.ticks().max(0)))
        };
        let next = points.partition_point(|point| at_point(point) <= frame);
        let mut cut = clock
            .frame(anchor.saturating_add(length))
            .max(frame.saturating_add(1));
        let current = &points[next.saturating_sub(1)];
        let value = lane.target.clamp(current.value);
        if let Some(after) = points.get(next) {
            let after_frame = at_point(after);
            cut = cut.min(after_frame);
            let start = at_point(current);
            if next != 0 && start < after_frame && current.segment != AutomationSegment::Hold {
                let span = AutomationSpan::new(
                    value,
                    lane.target.clamp(after.value),
                    current.segment,
                    after_frame - start,
                    frame.saturating_sub(start),
                );
                if let Some(action) =
                    self.mixer(Some(SessionFaderValue::Curve { span, start: frame }))
                {
                    use_action(action);
                } else {
                    use_action(SessionEnvelopeAction::Arrangement(
                        self.param.set_command(self.node, span.value_at(0)).into(),
                    ));
                    use_action(SessionEnvelopeAction::Arrangement(
                        ArrangementAction::Curve {
                            node: self.node,
                            param: self.param,
                            span,
                        },
                    ));
                }
                return cut;
            }
        }
        use_action(
            self.mixer(Some(SessionFaderValue::Fixed(value)))
                .unwrap_or_else(|| {
                    SessionEnvelopeAction::Arrangement(
                        self.param.set_command(self.node, value).into(),
                    )
                }),
        );
        cut
    }

    pub(super) fn hash(&self, hash: &mut impl std::hash::Hasher) {
        use std::hash::Hash;
        self.node.hash(hash);
        self.param.hash(hash);
        self.envelope.loop_ticks.hash(hash);
        self.envelope.lane.enabled.hash(hash);
        for point in &self.envelope.lane.points {
            point.time.ticks().hash(hash);
            point.value.to_bits().hash(hash);
            match point.segment {
                AutomationSegment::Linear => 0_u8.hash(hash),
                AutomationSegment::Hold => 1_u8.hash(hash),
                AutomationSegment::Curve { bend } => {
                    2_u8.hash(hash);
                    f32::from(bend).to_bits().hash(hash);
                }
            }
        }
    }
}
