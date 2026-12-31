// SPDX-License-Identifier: GPL-3.0-or-later
// Arrangement loop bracket and automation lanes (Ember/Grid mockup).
//
// Both are compiled into the arrangement schedule on the control thread. The
// engine wraps its project clock at the loop end; automation becomes one gain
// or pan ramp per segment plus a chase at every play, seek and loop start.

use super::*;

/// Height of one automation lane under its track row.
pub(super) const AUTOMATION_LANE_H: f32 = 56.0;
/// Height of the loop zone at the top of the ruler.
pub(super) const LOOP_ZONE_H: f32 = 11.0;
/// Pointer distance that grabs an automation point or loop edge.
const GRAB_PX: f32 = 6.0;
pub(super) const REVEAL_AUTOMATION_LANE: &str = "reveal_automation_lane";

pub(super) fn note_expression_channels(track: &Track) -> [bool; 16] {
    let mut channels = [false; 16];
    for clip in track
        .all_clips()
        .chain(track.take_lanes.iter().map(|lane| &lane.take))
    {
        if let ClipKind::Midi(midi) = &clip.kind {
            for note in &midi.notes {
                if let Some(expression) = &note.expression {
                    let channel = expression.channel.unwrap_or(0);
                    if channel < 16 {
                        channels[usize::from(channel)] = true;
                    }
                }
            }
            if let Some(channel) = midi.midi_channel.filter(|channel| *channel < 16) {
                channels[usize::from(channel)] = true;
            }
        }
    }
    channels
}

pub(super) fn automation_lanes_height(track: &Track) -> f32 {
    track.automation.len() as f32 * AUTOMATION_LANE_H
}

/// Clip row plus its automation lanes.
pub(super) fn arrangement_row_total_height(track: &Track) -> f32 {
    arrangement_track_height(track) + under_track_height(track)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum LoopDragKind {
    /// Drawing a new bracket from an anchor beat.
    Create {
        anchor: f32,
    },
    Start,
    End,
    /// Moving the whole bracket; `grab` is the pointer beat minus start beat.
    Move {
        grab: f32,
    },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct LoopDrag {
    pub(super) kind: LoopDragKind,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum AutomationEdit {
    /// The keys act on the selected points from now on.
    Focus,
    /// `hold` keeps dragging the new point (it was dropped by a drag).
    Add {
        track: u64,
        lane: usize,
        tick: i64,
        value: f32,
        hold: bool,
    },
    Move {
        track: u64,
        lane: usize,
        point: usize,
        tick: i64,
        value: f32,
    },
    Remove {
        track: u64,
        lane: usize,
        point: usize,
    },
    Segment {
        track: u64,
        lane: usize,
        point: usize,
        shape: AutomationSegment,
        commit: bool,
    },
    ToggleLane {
        track: u64,
        lane: usize,
    },
    RemoveLane {
        track: u64,
        lane: usize,
    },
    /// Replace the point selection of one lane (box select, select all).
    Select {
        track: u64,
        lane: usize,
        points: Vec<usize>,
    },
    /// Delete only the selected points of one lane.
    DeleteSelection {
        track: u64,
        lane: usize,
    },
    /// Remove every point of a lane (the lane itself stays).
    ClearLane {
        track: u64,
        lane: usize,
    },
    /// Drop points the current curve can imply within 0.5% of range.
    Simplify {
        track: u64,
        lane: usize,
    },
    /// Copy the selected points (or every point) into the automation clipboard.
    CopyPoints {
        track: u64,
        lane: usize,
    },
    /// Paste the clipboard into a lane at the playhead tick.
    PastePoints {
        track: u64,
        lane: usize,
        tick: i64,
    },
    /// A drag ended: refresh playback once rather than every frame.
    Commit,
}

fn automation_value_to_y(target: AutomationTarget, value: f32, rect: Rect) -> f32 {
    let (lo, hi) = target.range();
    let norm = ((value - lo) / (hi - lo)).clamp(0.0, 1.0);
    rect.bottom() - 6.0 - norm * (rect.height() - 12.0)
}

fn automation_y_to_value(target: AutomationTarget, y: f32, rect: Rect) -> f32 {
    let (lo, hi) = target.range();
    let norm = ((rect.bottom() - 6.0 - y) / (rect.height() - 12.0).max(1.0)).clamp(0.0, 1.0);
    target.clamp(lo + norm * (hi - lo))
}

fn automation_value_text(target: AutomationTarget, value: f32) -> String {
    match target {
        AutomationTarget::Volume | AutomationTarget::MasterVolume => {
            if value <= 0.0001 {
                "-INF DB".into()
            } else {
                format!("{:+.1} DB", 20.0 * value.log10())
            }
        }
        AutomationTarget::Pan => {
            if value.abs() < 0.005 {
                "C".into()
            } else if value < 0.0 {
                format!("{:.0}L", -value * 100.0)
            } else {
                format!("{:.0}R", value * 100.0)
            }
        }
        _ => format!("{:.0}%", value * 100.0),
    }
}

pub(super) fn automation_device_value_text(
    info: daw_core::params::DeviceParamInfo,
    normalized: f32,
) -> String {
    use daw_core::params::ParamUnit;
    let value = info.denormalize(normalized);
    match info.unit {
        ParamUnit::Percent => format!("{:.1}%", value * 100.0),
        ParamUnit::PercentPoints => format!("{value:.1}%"),
        ParamUnit::Decibels => format!("{value:+.1} dB"),
        ParamUnit::Seconds => format!("{value:.2} s"),
        ParamUnit::Milliseconds => format!("{value:.1} ms"),
        ParamUnit::Hertz => format!("{value:.1} Hz"),
        ParamUnit::Ratio => format!("{value:.2}:1"),
        ParamUnit::Boolean => if value > 0.0 { "on" } else { "off" }.into(),
        ParamUnit::Choice => format!("{value:.0}"),
        ParamUnit::Bits => format!("{value:.0} bit"),
        ParamUnit::Multiplier => format!("×{value:.2}"),
        ParamUnit::Cents => format!("{value:+.0} ct"),
        ParamUnit::Semitones => format!("{value:+.0} st"),
        ParamUnit::Unitless => format!("{value:.2}"),
    }
}

/// Draw one automation lane and turn pointer input into an edit.
/// `lane_left` is the x of beat zero; the header occupies the TRACK_HEADER_W
/// columns to its left.
#[allow(clippy::too_many_arguments)]
pub(super) fn automation_lane_ui(
    ui: &mut egui::Ui,
    painter: &egui::Painter,
    owner: u64,
    lane: &AutomationLane,
    label: &str,
    lane_index: usize,
    rect: Rect,
    lane_left: f32,
    zoom: f32,
    snap: bool,
    drag: &mut Option<(u64, usize, usize)>,
    parameter: Option<daw_core::params::DeviceParamInfo>,
    selected: &[usize],
    playhead_tick: i64,
) -> Option<AutomationEdit> {
    let header = Rect::from_min_max(rect.min, Pos2::new(lane_left, rect.bottom()));
    let body = Rect::from_min_max(Pos2::new(lane_left, rect.top()), rect.max);
    painter.rect_filled(rect, 0.0, EG_VOID);
    painter.rect_filled(header, 0.0, EG_CARBON);
    painter.line_segment(
        [
            rect.left_bottom() - Vec2::new(0.0, 0.5),
            rect.right_bottom() - Vec2::new(0.0, 0.5),
        ],
        Stroke::new(1.0_f32, EG_LINE),
    );
    painter.line_segment(
        [
            Pos2::new(lane_left - 0.5, rect.top()),
            Pos2::new(lane_left - 0.5, rect.bottom()),
        ],
        Stroke::new(1.0_f32, EG_LINE),
    );
    // Indent under the track so the lane reads as part of it.
    painter.rect_filled(
        Rect::from_min_size(
            rect.min + Vec2::new(30.0, 0.0),
            Vec2::new(1.0, rect.height()),
        ),
        0.0,
        EG_LINE2,
    );
    let accent = if lane.enabled { EG_EMBER } else { EG_SMOKE };
    eg_label(
        painter,
        rect.min + Vec2::new(40.0, 14.0),
        egui::Align2::LEFT_CENTER,
        &format!("AUTO · {label}"),
        if lane.enabled { EG_ASH } else { EG_SMOKE },
    );
    painter.text(
        rect.min + Vec2::new(40.0, 32.0),
        egui::Align2::LEFT_CENTER,
        format!("{:02} PTS", lane.points.len()),
        eg_mono(9.0),
        EG_SMOKE,
    );

    let mut edit = None;
    // Header keys: ON toggles playback of the lane, … edits its points, X
    // removes it.
    let menu_rect = Rect::from_min_size(
        Pos2::new(header.right() - 92.0, rect.top() + 18.0),
        Vec2::new(20.0, 18.0),
    );
    let on_rect = Rect::from_min_size(
        Pos2::new(header.right() - 64.0, rect.top() + 18.0),
        Vec2::new(28.0, 18.0),
    );
    let x_rect = Rect::from_min_size(
        Pos2::new(header.right() - 30.0, rect.top() + 18.0),
        Vec2::new(20.0, 18.0),
    );
    let menu = ui
        .interact(
            menu_rect,
            egui::Id::new(("automation-menu", owner, lane_index)),
            Sense::click(),
        )
        .help(
            "AUTOMATION POINTS",
            "select, copy, paste, clear or simplify this lane's points.",
        );
    painter.rect_filled(
        menu_rect,
        2.0,
        if menu.hovered() {
            EG_COBALT_LO
        } else {
            EG_CARBON
        },
    );
    painter.rect_stroke(
        menu_rect,
        2.0,
        Stroke::new(1.0_f32, EG_LINE2),
        egui::StrokeKind::Inside,
    );
    painter.text(
        menu_rect.center(),
        egui::Align2::CENTER_CENTER,
        "…",
        eg_mono(11.0),
        EG_ASH,
    );
    if menu.secondary_clicked() && !selected.is_empty() {
        edit = Some(AutomationEdit::Focus);
    }
    eg_context_menu(&menu, "automation", label, |ui| {
        if ui
            .add(EgMenuItem::new("select all points"))
            .help("BOX SELECT", "select every point of this lane.")
            .clicked()
        {
            edit = Some(AutomationEdit::Select {
                track: owner,
                lane: lane_index,
                points: (0..lane.points.len()).collect(),
            });
            ui.close();
        }
        if ui
            .add(EgMenuItem::new("clear lane"))
            .help(
                "CLEAR LANE",
                "delete every point. the lane stays and keeps playing the manual value.",
            )
            .clicked()
        {
            edit = Some(AutomationEdit::ClearLane {
                track: owner,
                lane: lane_index,
            });
            ui.close();
        }
        if ui
            .add(EgMenuItem::new("simplify"))
            .help(
                "SIMPLIFY",
                "drop points the curve can imply within 0.5% of the parameter range.",
            )
            .clicked()
        {
            edit = Some(AutomationEdit::Simplify {
                track: owner,
                lane: lane_index,
            });
            ui.close();
        }
        if ui
            .add(EgMenuItem::new("copy points").keys(if selected.is_empty() {
                ""
            } else {
                "ctrl+c"
            }))
            .help(
                "COPY POINTS",
                "copy the selected points, or the whole lane when nothing is selected.",
            )
            .clicked()
        {
            edit = Some(AutomationEdit::CopyPoints {
                track: owner,
                lane: lane_index,
            });
            ui.close();
        }
        if ui
            .add(
                EgMenuItem::new("paste at playhead").keys(if selected.is_empty() {
                    ""
                } else {
                    "ctrl+v"
                }),
            )
            .help(
                "PASTE POINTS",
                "paste the copied points starting at the playhead.",
            )
            .clicked()
        {
            edit = Some(AutomationEdit::PastePoints {
                track: owner,
                lane: lane_index,
                tick: playhead_tick,
            });
            ui.close();
        }
        if !selected.is_empty()
            && ui
                .add(EgMenuItem::new("delete selected points").keys("del"))
                .clicked()
        {
            edit = Some(AutomationEdit::DeleteSelection {
                track: owner,
                lane: lane_index,
            });
            ui.close();
        }
    });
    for (key_rect, label, lit, salt) in [
        (on_rect, "ON", lane.enabled, "on"),
        (x_rect, "X", false, "x"),
    ] {
        let response = ui
            .interact(
                key_rect,
                egui::Id::new(("automation-key", owner, lane_index, salt)),
                Sense::click(),
            )
            .help(
                if salt == "on" {
                    "AUTOMATION ON"
                } else {
                    "REMOVE LANE"
                },
                if salt == "on" {
                    "play this automation lane. off restores the manual setting."
                } else {
                    "remove this automation lane and its points."
                },
            );
        let fill = if response.hovered() {
            EG_COBALT_LO
        } else {
            EG_CARBON
        };
        painter.rect_filled(key_rect, 2.0, fill);
        painter.rect_stroke(
            key_rect,
            2.0,
            Stroke::new(1.0_f32, if lit { EG_EMBER } else { EG_LINE2 }),
            egui::StrokeKind::Inside,
        );
        painter.text(
            key_rect.center(),
            egui::Align2::CENTER_CENTER,
            label,
            eg_mono(9.0),
            if lit { EG_EMBER } else { EG_ASH },
        );
        if response.clicked() {
            edit = Some(if salt == "on" {
                AutomationEdit::ToggleLane {
                    track: owner,
                    lane: lane_index,
                }
            } else {
                AutomationEdit::RemoveLane {
                    track: owner,
                    lane: lane_index,
                }
            });
        }
    }

    let x_of = |tick: i64| lane_left + tick as f32 / PPQ as f32 * zoom;
    let tick_of = |x: f32| {
        let raw = ((x - lane_left) / zoom.max(1.0) * PPQ as f32).round() as i64;
        let raw = raw.max(0);
        if snap {
            let grid = PPQ / 4;
            ((raw + grid / 2) / grid) * grid
        } else {
            raw
        }
    };
    let points: Vec<Pos2> = lane
        .points
        .iter()
        .map(|p| {
            Pos2::new(
                x_of(p.time.ticks()),
                automation_value_to_y(lane.target, p.value, rect),
            )
        })
        .collect();
    // Neutral reference: unity gain or centre pan (none for a plug-in).
    let neutral = match lane.target {
        AutomationTarget::Volume => Some(1.0),
        AutomationTarget::Pan => Some(0.0),
        _ => None,
    };
    if let Some(neutral) = neutral {
        let neutral_y = automation_value_to_y(lane.target, neutral, rect);
        painter.line_segment(
            [
                Pos2::new(body.left(), neutral_y),
                Pos2::new(body.right(), neutral_y),
            ],
            Stroke::new(1.0_f32, EG_LINE),
        );
    }
    if let (Some(first), Some(last)) = (points.first(), points.last()) {
        let mut path = Vec::with_capacity(points.len() + 2);
        path.push(Pos2::new(body.left(), first.y));
        path.push(*first);
        for (index, pair) in points.windows(2).enumerate() {
            let (left, right) = (pair[0], pair[1]);
            match lane.points[index].segment {
                AutomationSegment::Linear => {}
                AutomationSegment::Hold => path.push(Pos2::new(right.x, left.y)),
                shape @ AutomationSegment::Curve { .. }
                    if left.x <= painter.clip_rect().right()
                        && right.x >= painter.clip_rect().left() =>
                {
                    for step in 1..16 {
                        let fraction = step as f32 / 16.0;
                        let value = shape.interpolate(
                            lane.points[index].value,
                            lane.points[index + 1].value,
                            fraction,
                        );
                        path.push(Pos2::new(
                            egui::lerp(left.x..=right.x, fraction),
                            automation_value_to_y(lane.target, value, rect),
                        ));
                    }
                }
                AutomationSegment::Curve { .. } => {}
            }
            path.push(right);
        }
        path.push(Pos2::new(body.right(), last.y));
        let clipped = painter.with_clip_rect(body.intersect(painter.clip_rect()));
        if lane.enabled {
            eg_glow_path(&clipped, path, 1.5, accent);
        } else {
            clipped.add(egui::Shape::line(path, Stroke::new(1.2_f32, accent)));
        }
    } else {
        eg_label(
            painter,
            Pos2::new(body.left() + 12.0, rect.center().y),
            egui::Align2::LEFT_CENTER,
            "CLICK TO ADD A POINT",
            EG_SMOKE,
        );
    }

    let response = ui.interact(
        body,
        egui::Id::new(("automation-lane", owner, lane_index)),
        Sense::click_and_drag(),
    );
    help_at(
        ui,
        header,
        "AUTOMATION",
        format!("{label} changes over time in the arrangement."),
    );
    help_at(
        ui,
        body,
        "AUTOMATION",
        "click adds a point. drag to move it. alt-drag a segment to bend it. right-click a segment to select hold or linear, or right-click a point to remove it.",
    );
    let bend_key = response.id.with("bend-drag");
    let box_key = response.id.with("point-box");
    let menu_key = response.id.with("segment-menu");
    let segment_at = |x: f32| {
        let next = points.partition_point(|point| point.x <= x);
        if next < points.len() {
            next.checked_sub(1)
        } else {
            None
        }
    };
    let pointer = response.interact_pointer_pos().or(response.hover_pos());
    let hit = pointer.and_then(|pos| points.iter().position(|p| p.distance(pos) <= GRAB_PX));
    let dragging = drag
        .filter(|(t, l, _)| *t == owner && *l == lane_index)
        .map(|(_, _, p)| p);
    for (index, point) in points.iter().enumerate() {
        let active = Some(index) == dragging || (Some(index) == hit && response.hovered());
        let is_selected = selected.contains(&index);
        let size = if active { 4.5 } else { 3.0 };
        let square = Rect::from_center_size(*point, Vec2::splat(size * 2.0));
        if active || is_selected {
            painter.rect_filled(
                square.expand(3.0),
                1.0,
                if is_selected { EG_AMBER } else { accent }.gamma_multiply(0.18),
            );
        }
        painter.rect_filled(square, 0.0, EG_VOID);
        painter.rect_stroke(
            square,
            0.0,
            Stroke::new(1.2_f32, if is_selected { EG_AMBER } else { accent }),
            egui::StrokeKind::Inside,
        );
    }
    if let Some(index) = dragging.or(hit.filter(|_| response.hovered()))
        && let Some(p) = lane.points.get(index)
        && let Some(screen) = points.get(index)
    {
        let value = parameter.map_or_else(
            || automation_value_text(lane.target, p.value),
            |info| automation_device_value_text(info, p.value),
        );
        painter.text(
            *screen + Vec2::new(8.0, -9.0),
            egui::Align2::LEFT_CENTER,
            value,
            eg_mono(9.0),
            EG_BONE,
        );
    }

    if response.drag_started() {
        // egui reports a drag after the pointer has moved past its
        // threshold; grab whatever was under the press, not the pointer now.
        let origin = ui.input(|i| i.pointer.press_origin()).or(pointer);
        if ui.input(|input| input.modifiers.shift) {
            // Shift-drag from the lane body box-selects points.
            if let Some(origin) = origin {
                ui.data_mut(|data| data.insert_temp(box_key, origin));
                *drag = None;
                return edit;
            }
        }
        if ui.input(|input| input.modifiers.alt) {
            if let Some(index) = origin.and_then(|pos| segment_at(pos.x)) {
                let initial = match lane.points[index].segment {
                    AutomationSegment::Curve { bend } => f32::from(bend),
                    _ => 0.0,
                };
                ui.data_mut(|data| data.insert_temp(bend_key, initial));
                *drag = Some((owner, lane_index, index));
                let bend = (initial - response.total_drag_delta().unwrap_or_default().y / 55.0)
                    .clamp(-1.0, 1.0);
                return Some(AutomationEdit::Segment {
                    track: owner,
                    lane: lane_index,
                    point: index,
                    shape: AutomationSegment::Curve {
                        bend: bend.try_into().expect("finite pointer delta"),
                    },
                    commit: false,
                });
            }
            return edit;
        }
        let grabbed = origin.and_then(|pos| points.iter().position(|p| p.distance(pos) <= GRAB_PX));
        *drag = grabbed.map(|index| (owner, lane_index, index));
        if drag.is_none()
            && let Some(pos) = origin
        {
            // Dragging from empty space drops a new point and keeps hold of it.
            edit = Some(AutomationEdit::Add {
                track: owner,
                lane: lane_index,
                tick: tick_of(pos.x),
                value: automation_y_to_value(lane.target, pos.y, rect),
                hold: true,
            });
        }
    } else if response.dragged()
        && let Some(origin) = ui.data(|data| data.get_temp::<Pos2>(box_key))
        && let Some(pos) = pointer
    {
        // Draw the selection marquee while the shift-drag is in progress.
        let marquee = Rect::from_two_pos(origin, pos);
        painter.rect_filled(marquee, 0.0, EG_EMBER.gamma_multiply(0.10));
        painter.rect_stroke(
            marquee,
            0.0,
            Stroke::new(1.0_f32, EG_EMBER),
            egui::StrokeKind::Inside,
        );
    } else if response.dragged()
        && let Some(index) = dragging
        && let Some(pos) = pointer
    {
        if let Some(initial) = ui.data(|data| data.get_temp::<f32>(bend_key)) {
            let bend = (initial - response.total_drag_delta().unwrap_or_default().y / 55.0)
                .clamp(-1.0, 1.0);
            return Some(AutomationEdit::Segment {
                track: owner,
                lane: lane_index,
                point: index,
                shape: AutomationSegment::Curve {
                    bend: bend.try_into().expect("finite pointer delta"),
                },
                commit: false,
            });
        }
        // Keep the point between its neighbours so its index stays stable.
        let lo = index
            .checked_sub(1)
            .and_then(|i| lane.points.get(i))
            .map_or(0, |p| p.time.ticks() + 1);
        let hi = lane
            .points
            .get(index + 1)
            .map_or(i64::MAX, |p| p.time.ticks() - 1);
        edit = Some(AutomationEdit::Move {
            track: owner,
            lane: lane_index,
            point: index,
            tick: tick_of(pos.x).clamp(lo, hi.max(lo)),
            value: automation_y_to_value(lane.target, pos.y, rect),
        });
    }
    if response.drag_stopped() {
        *drag = None;
        ui.data_mut(|data| data.remove::<f32>(bend_key));
        if let Some(origin) = ui.data(|data| data.get_temp::<Pos2>(box_key)) {
            ui.data_mut(|data| data.remove::<Pos2>(box_key));
            if let Some(pos) = pointer {
                let marquee = Rect::from_two_pos(origin, pos);
                let inside = points
                    .iter()
                    .enumerate()
                    .filter(|(_, point)| marquee.contains(**point))
                    .map(|(index, _)| index)
                    .collect();
                return Some(AutomationEdit::Select {
                    track: owner,
                    lane: lane_index,
                    points: inside,
                });
            }
        }
        edit = Some(AutomationEdit::Commit);
    }
    if response.secondary_clicked() {
        let index = if hit.is_none() {
            pointer.and_then(|pos| segment_at(pos.x))
        } else {
            None
        };
        ui.data_mut(|data| data.insert_temp(menu_key, index));
    }
    if let Some(Some(index)) = ui.data(|data| data.get_temp::<Option<usize>>(menu_key)) {
        eg_context_menu(&response, "automation curve", "", |ui| {
            for (label, shape) in [
                ("linear", AutomationSegment::Linear),
                ("hold", AutomationSegment::Hold),
            ] {
                let chosen = lane
                    .points
                    .get(index)
                    .is_some_and(|point| point.segment == shape);
                if ui.add(EgMenuItem::new(label).radio(chosen)).clicked() {
                    edit = Some(AutomationEdit::Segment {
                        track: owner,
                        lane: lane_index,
                        point: index,
                        shape,
                        commit: true,
                    });
                    ui.close();
                }
            }
        });
    }
    if response.double_clicked() || response.secondary_clicked() {
        if let Some(index) = hit {
            edit = Some(AutomationEdit::Remove {
                track: owner,
                lane: lane_index,
                point: index,
            });
        }
    } else if response.clicked()
        && hit.is_none()
        && let Some(pos) = pointer
    {
        edit = Some(AutomationEdit::Add {
            track: owner,
            lane: lane_index,
            tick: tick_of(pos.x),
            value: automation_y_to_value(lane.target, pos.y, rect),
            hold: false,
        });
    }
    edit
}

/// Paint the loop bracket in the ruler and handle drawing, moving and
/// resizing it in the loop zone. Returns the new loop when it changed and
/// whether the gesture has finished.
#[allow(clippy::too_many_arguments)]
pub(super) fn loop_bracket_ui(
    ui: &mut egui::Ui,
    painter: &egui::Painter,
    current: Option<ArrangementLoop>,
    ruler: Rect,
    lane_left: f32,
    zoom: f32,
    snap_beat: impl Fn(f32) -> f32,
    adjacent_beat: impl Fn(f32, i64) -> f32,
    drag: &mut Option<LoopDrag>,
    punch: bool,
    editable: bool,
) -> (Option<Option<ArrangementLoop>>, bool) {
    let beat_x = |beat: f32| lane_left + beat * zoom;
    let to_beat = |x: f32| ((x - lane_left) / zoom.max(1.0)).max(0.0);
    let beats = |t: MusicalTime| t.ticks() as f32 / PPQ as f32;
    let zone = Rect::from_min_max(
        Pos2::new(lane_left, ruler.top()),
        Pos2::new(ruler.right(), ruler.top() + LOOP_ZONE_H),
    );
    if let Some(range) = current.filter(|r| r.is_valid()) {
        let color = if !range.enabled {
            EG_SMOKE
        } else if punch {
            EG_REC
        } else {
            EG_AMBER
        };
        let (x0, x1) = (beat_x(beats(range.start)), beat_x(beats(range.end)));
        let band = Rect::from_min_max(Pos2::new(x0, ruler.top()), Pos2::new(x1, ruler.top() + 6.0));
        painter.rect_filled(band, 0.0, color.gamma_multiply(0.18));
        painter.rect_filled(
            Rect::from_min_max(band.min, Pos2::new(x1, ruler.top() + 2.0)),
            0.0,
            color,
        );
        for x in [x0, x1 - 2.0] {
            painter.rect_filled(
                Rect::from_min_size(Pos2::new(x, ruler.top()), Vec2::new(2.0, 10.0)),
                0.0,
                color,
            );
        }
    }
    if !editable {
        return (None, false);
    }
    let (id, name, help) = if punch {
        (
            "arrangement_punch_zone",
            "PUNCH BRACKET",
            "drag to set the punch-in and punch-out points. double-click to enable or disable.",
        )
    } else {
        (
            "arrangement_loop_zone",
            "LOOP BRACKET",
            "drag to draw or move the loop. double-click: on/off.",
        )
    };
    let response = ui
        .interact(zone, egui::Id::new(id), Sense::click_and_drag())
        .help(name, help);
    let pointer = response.interact_pointer_pos().or(response.hover_pos());
    let edge_hit = |pos: Pos2| -> Option<LoopDragKind> {
        let range = current.filter(|r| r.is_valid())?;
        let (x0, x1) = (beat_x(beats(range.start)), beat_x(beats(range.end)));
        if (pos.x - x0).abs() <= GRAB_PX {
            Some(LoopDragKind::Start)
        } else if (pos.x - x1).abs() <= GRAB_PX {
            Some(LoopDragKind::End)
        } else if pos.x > x0 && pos.x < x1 {
            Some(LoopDragKind::Move {
                grab: to_beat(pos.x) - beats(range.start),
            })
        } else {
            None
        }
    };
    if let Some(pos) = pointer
        && response.hovered()
    {
        let icon = match edge_hit(pos) {
            Some(LoopDragKind::Start | LoopDragKind::End) => egui::CursorIcon::ResizeHorizontal,
            Some(LoopDragKind::Move { .. }) => egui::CursorIcon::Grab,
            _ => egui::CursorIcon::Crosshair,
        };
        ui.ctx().set_cursor_icon(icon);
    }
    if response.drag_started()
        && let Some(pos) = ui.input(|i| i.pointer.press_origin()).or(pointer)
    {
        *drag = Some(LoopDrag {
            kind: edge_hit(pos).unwrap_or(LoopDragKind::Create {
                anchor: snap_beat(to_beat(pos.x)),
            }),
        });
    }
    let ticks = |beat: f32| MusicalTime::from_ticks((beat.max(0.0) * PPQ as f32).round() as i64);
    let mut next = None;
    if response.dragged()
        && let (Some(active), Some(pos)) = (*drag, pointer)
    {
        let at = snap_beat(to_beat(pos.x));
        let enabled =
            current.is_none_or(|r| r.enabled) || matches!(active.kind, LoopDragKind::Create { .. });
        let (start, end) = match (active.kind, current) {
            (LoopDragKind::Create { anchor }, _) => {
                if at >= anchor {
                    (anchor, at.max(adjacent_beat(anchor, 1)))
                } else {
                    (at, anchor)
                }
            }
            (LoopDragKind::Start, Some(r)) => {
                (at.min(adjacent_beat(beats(r.end), -1)), beats(r.end))
            }
            (LoopDragKind::End, Some(r)) => {
                (beats(r.start), at.max(adjacent_beat(beats(r.start), 1)))
            }
            (LoopDragKind::Move { grab }, Some(r)) => {
                let len = beats(r.end) - beats(r.start);
                let start = snap_beat(to_beat(pos.x) - grab).max(0.0);
                (start, start + len)
            }
            _ => return (None, false),
        };
        let candidate = ArrangementLoop {
            start: ticks(start),
            end: ticks(end),
            enabled,
        };
        if candidate.is_valid() && Some(candidate) != current {
            next = Some(Some(candidate));
        }
    }
    let finished = response.drag_stopped();
    if finished {
        *drag = None;
    }
    if response.double_clicked()
        && let Some(range) = current
    {
        next = Some(Some(ArrangementLoop {
            enabled: !range.enabled,
            ..range
        }));
        return (next, true);
    }
    (next, finished)
}

pub(super) fn automation_effect_picker(
    ui: &mut egui::Ui,
    effects: &[BuiltinEffect],
    master: bool,
) -> Option<AutomationTarget> {
    let mut selected = None;
    if effects.iter().any(|effect| effect.enabled) {
        ui.menu_button("effects", |ui| {
            eg_menu_body(ui);
            for (slot, effect) in effects
                .iter()
                .enumerate()
                .filter(|(_, effect)| effect.enabled)
            {
                ui.menu_button(format!("{}  {}", slot + 1, effect.kind.label()), |ui| {
                    eg_menu_body(ui);
                    for info in daw_core::params::effect_param_infos(effect.kind).filter(|info| {
                        daw_engine::effects::supports_native_effect_automation(
                            effect.kind,
                            info.index,
                        ) && (effect.kind == BuiltinEffectKind::DeEss
                            || effect.sidechain.is_some()
                            || !(daw_core::EffectParam::KeyGain as u16
                                ..=daw_core::EffectParam::KeyListen as u16)
                                .contains(&info.index))
                    }) {
                        if ui.button(info.name).clicked() {
                            let (device_uid, param) = (effect.uid, info.index);
                            selected = Some(if master {
                                AutomationTarget::MasterDevice { device_uid, param }
                            } else {
                                AutomationTarget::DeviceParam { device_uid, param }
                            });
                            ui.close();
                        }
                    }
                });
            }
        });
    }
    selected
}

fn automation_instrument_picker(
    ui: &mut egui::Ui,
    instrument: &daw_core::BuiltinInstrument,
) -> Option<u16> {
    let mut selected = None;
    if instrument.bank == daw_core::DRUM_RACK_BANK {
        use daw_core::rack_params::DrumField;
        for pad in 0..daw_core::DRUM_PADS {
            ui.menu_button(format!("pad {}", pad + 1), |ui| {
                eg_menu_body(ui);
                for field in DrumField::ALL {
                    if let Some(info) = field.info(pad)
                        && ui.button(info.name).clicked()
                    {
                        selected = Some(info.index);
                        ui.close();
                    }
                }
            });
        }
    } else if instrument.bank == daw_core::LDR3_BANK {
        use daw_core::native_params::ladder::{PAGES, SPECS};
        for page in PAGES {
            ui.menu_button(page.label, |ui| {
                eg_menu_body(ui);
                for &index in page.params {
                    let spec = &SPECS[index];
                    if ui.button(spec.name).help(spec.name, spec.help).clicked() {
                        selected = Some(index as u16);
                        ui.close();
                    }
                }
            })
            .response
            .help("LDR-3", "Choose a control on this page to automate.");
        }
    } else {
        for info in (0..=u16::MAX)
            .map_while(|param| daw_core::params::instrument_param_info(instrument, param))
        {
            if ui.button(info.name).clicked() {
                selected = Some(info.index);
                ui.close();
            }
        }
    }
    selected
}

pub(super) fn automation_track_picker(
    ui: &mut egui::Ui,
    track: &Track,
    returns: &[(u64, String)],
    plugin_control: impl Fn(usize) -> Option<LivePluginControl>,
) -> Option<AutomationTarget> {
    let mut selected = None;
    ui.menu_button(eg_legend("+ AUTOMATION"), |ui| {
        eg_menu_body(ui);
        ui.menu_button("mixer", |ui| {
            eg_menu_body(ui);
            for target in [AutomationTarget::Volume, AutomationTarget::Pan] {
                if ui.button(target.label()).clicked() {
                    selected = Some(target);
                    ui.close();
                }
            }
        });
        if let Some(target) = automation_effect_picker(ui, &track.effects, false) {
            selected = Some(target);
        }
        for rack in &track.racks {
            let title = match rack.kind {
                RackKind::Audio => "rack",
                RackKind::Instrument => "instrument rack",
            };
            ui.push_id(rack.uid, |ui| {
                ui.menu_button(title, |ui| {
                    eg_menu_body(ui);
                    for param in 0..=SELECTOR_PARAM {
                        let Some(info) = daw_core::params::rack_control_info(param) else {
                            continue;
                        };
                        if rack.has_mapping(MacroTarget::Native {
                            uid: rack.uid,
                            param,
                        }) {
                            continue;
                        }
                        if ui.button(info.name).clicked() {
                            selected = Some(AutomationTarget::DeviceParam {
                                device_uid: rack.uid,
                                param,
                            });
                            ui.close();
                        }
                    }
                })
            });
        }
        if track.kind == TrackKind::Midi && track.midi_effects.iter().any(|effect| effect.enabled) {
            ui.menu_button(eg_legend("MIDI FX"), |ui| {
                eg_menu_body(ui);
                for (slot, effect) in track
                    .midi_effects
                    .iter()
                    .enumerate()
                    .filter(|(_, effect)| effect.enabled)
                {
                    ui.menu_button(format!("{}  {}", slot + 1, effect.kind.label()), |ui| {
                        eg_menu_body(ui);
                        for &(param, name, _, _) in
                            daw_core::params::midi_effect_params(effect.kind)
                        {
                            if ui.button(name).clicked() {
                                selected = Some(AutomationTarget::DeviceParam {
                                    device_uid: effect.uid,
                                    param,
                                });
                                ui.close();
                            }
                        }
                    });
                }
            });
        }
        if let Some(instrument) = track
            .instrument
            .as_ref()
            .filter(|instrument| instrument.native_device().is_some())
        {
            ui.menu_button("instrument", |ui| {
                eg_menu_body(ui);
                if let Some(param) = automation_instrument_picker(ui, instrument) {
                    selected = Some(AutomationTarget::DeviceParam {
                        device_uid: instrument.uid,
                        param,
                    });
                }
            });
        }
        if sends_to_returns(track.kind) && !returns.is_empty() {
            ui.menu_button("sends", |ui| {
                eg_menu_body(ui);
                for (return_id, name) in returns {
                    if ui.button(name).clicked() {
                        selected = Some(AutomationTarget::Send {
                            return_id: *return_id,
                        });
                        ui.close();
                    }
                }
            });
        }
        if Studio::plugin_node(track).is_some()
            && track.live_inserts.iter().any(|insert| insert.enabled)
        {
            ui.menu_button("plug-ins", |ui| {
                eg_menu_body(ui);
                for (slot, insert) in track
                    .live_inserts
                    .iter()
                    .enumerate()
                    .filter(|(_, insert)| insert.enabled)
                {
                    let name = insert
                        .bundle
                        .file_stem()
                        .and_then(|name| name.to_str())
                        .unwrap_or(&insert.class_id);
                    ui.menu_button(format!("{}  {name}", slot + 1), |ui| {
                        eg_menu_body(ui);
                        let Some(control) = plugin_control(slot) else {
                            ui.label("open the plug-in to discover its parameters.");
                            return;
                        };
                        let _ = control.with_params(|table| {
                            egui::ScrollArea::vertical()
                                .max_height(280.0)
                                .show(ui, |ui| {
                                    for param in table.params.iter().filter(|param| {
                                        param.info.automatable() && !param.info.hidden()
                                    }) {
                                        if ui.button(&param.info.name).clicked() {
                                            selected = Some(AutomationTarget::PluginParam {
                                                insert_uid: insert.uid,
                                                param_id: param.info.id,
                                            });
                                            ui.close();
                                        }
                                    }
                                });
                        });
                    });
                }
            });
        }
    });
    selected
}

// The sequencer remembers one held gate per node, channel and pitch. Keep
// overlapping clip notes in that form, including during seek and loop chase.
// Live MIDI remains free to send several NoteOns before the matching NoteOffs.
fn ladder_arrangement_notes(
    commands: Vec<(u64, EngineCommand)>,
    owners: &HashSet<u32>,
    end: Option<u64>,
) -> Vec<(u64, EngineCommand)> {
    use daw_engine::live_plugin::LiveMidiMessage::{NoteOff, NoteOn};
    if owners.is_empty() {
        return commands;
    }
    let mut notes = Vec::with_capacity(commands.len());
    let mut held = HashMap::<_, (usize, usize)>::new();
    for (frame, command) in commands {
        let (node, channel, pitch, on) = match command {
            EngineCommand::NoteOn { node, note, .. }
            | EngineCommand::MidiFxNoteOn { node, note, .. } => (node, 0, note, true),
            EngineCommand::NoteOff { node, note } => (node, 0, note, false),
            EngineCommand::MidiFxMemberNoteOn {
                node,
                channel,
                note,
                ..
            }
            | EngineCommand::LiveMidi {
                node,
                channel,
                message: NoteOn(note, _),
            } => (node, channel, note, true),
            EngineCommand::LiveMidi {
                node,
                channel,
                message: NoteOff(note),
            } => (node, channel, note, false),
            _ => {
                notes.push((frame, command));
                continue;
            }
        };
        if !owners.contains(&node) {
            notes.push((frame, command));
            continue;
        }
        // The end of the print is exclusive. A new onset there could reset
        // Hold after the boundary release, which sorts ahead of note starts.
        if on && end.is_some_and(|end| frame >= end) {
            continue;
        }
        let key = (node, channel, pitch);
        if !on {
            if let Some((count, _)) = held.get_mut(&key) {
                *count -= 1;
                if *count > 0 {
                    continue;
                }
                held.remove(&key);
            }
        } else {
            let (count, previous) = held.entry(key).or_insert((0, 0));
            *count += 1;
            if *count > 1 {
                if notes[*previous].0 == frame {
                    notes[*previous].1 = command;
                    continue;
                }
                // Retrigger while keeping exactly one outstanding gate.
                notes.push((
                    frame,
                    EngineCommand::LiveMidi {
                        node,
                        channel,
                        message: NoteOff(pitch),
                    },
                ));
            }
            *previous = notes.len();
        }
        notes.push((frame, command));
    }
    notes
}

impl Studio {
    pub(super) fn show_automation_target(
        &mut self,
        ctx: &egui::Context,
        owner: u64,
        target: AutomationTarget,
    ) {
        match target {
            AutomationTarget::DeviceParam { device_uid, .. }
                if self
                    .rack_control_owner(device_uid)
                    .is_some_and(|track| track.id == owner) =>
            {
                self.add_automation_lane(owner, target);
                self.change_view(View::Arrangement);
                self.detail = Detail::Channel;
                ctx.data_mut(|data| {
                    data.insert_temp(egui::Id::new(REVEAL_AUTOMATION_LANE), (owner, target))
                });
            }
            AutomationTarget::DeviceParam { device_uid, param }
                if self
                    .project
                    .tracks
                    .iter()
                    .find(|track| track.id == owner)
                    .is_some_and(|track| {
                        track
                            .midi_effects
                            .iter()
                            .any(|effect| effect.uid == device_uid)
                    }) =>
            {
                self.show_midi_effect_lane(ctx, owner, device_uid, param)
            }
            AutomationTarget::DeviceParam { device_uid, param }
                if self
                    .project
                    .tracks
                    .iter()
                    .find(|track| track.id == owner)
                    .and_then(|track| track.instrument.as_ref())
                    .is_some_and(|instrument| instrument.uid == device_uid) =>
            {
                self.show_native_instrument_lane(ctx, owner, device_uid, param)
            }
            AutomationTarget::DeviceParam { device_uid, param }
            | AutomationTarget::MasterDevice { device_uid, param } => {
                self.show_native_effect_lane_index(ctx, owner, device_uid, param)
            }
            _ => {
                self.add_automation_lane(owner, target);
                ctx.data_mut(|data| {
                    data.insert_temp(egui::Id::new(REVEAL_AUTOMATION_LANE), (owner, target))
                });
            }
        }
    }

    pub(super) fn device_automation_info(
        &self,
        owner: u64,
        target: AutomationTarget,
    ) -> Option<daw_core::params::DeviceParamInfo> {
        daw_core::params::automation_device_param_info(
            &self.project,
            (owner != MASTER_CHANNEL_KEY).then_some(owner),
            target,
        )
    }

    pub(super) fn automation_lanes_mut(&mut self, owner: u64) -> Option<&mut Vec<AutomationLane>> {
        if owner == MASTER_CHANNEL_KEY {
            Some(&mut self.project.master.automation)
        } else {
            Some(&mut self.project.track_mut(owner)?.automation)
        }
    }

    #[cfg(test)]
    pub(super) fn show_native_effect_lane(
        &mut self,
        ctx: &egui::Context,
        owner: u64,
        device_uid: u64,
        param: daw_core::EffectParam,
    ) {
        self.show_native_effect_lane_index(ctx, owner, device_uid, param as u16);
    }

    pub(super) fn show_native_effect_lane_index(
        &mut self,
        ctx: &egui::Context,
        owner: u64,
        device_uid: u64,
        param: u16,
    ) {
        if self.audio_take_present() || self.midi_take_present() {
            return;
        }
        let target = if owner == MASTER_CHANNEL_KEY {
            AutomationTarget::MasterDevice { device_uid, param }
        } else {
            AutomationTarget::DeviceParam { device_uid, param }
        };
        let Some(info) = self.device_automation_info(owner, target) else {
            return;
        };
        let Some(effect) = self.effect_chain(owner).and_then(|chain| {
            chain.iter().find(|effect| {
                effect.uid == device_uid
                    && daw_engine::effects::supports_native_effect_automation(effect.kind, param)
            })
        }) else {
            return;
        };
        if effect.kind != BuiltinEffectKind::DeEss
            && (daw_core::EffectParam::KeyGain as u16..=daw_core::EffectParam::KeyListen as u16)
                .contains(&param)
            && effect.sidechain.is_none()
        {
            return;
        }
        let Some(raw) = effect.param_values().get(usize::from(param)).copied() else {
            return;
        };
        let value = info.normalize(raw);
        let tick = self.tick_at_frame(self.playhead_frame).max(0);
        let Some(lanes) = self.automation_lanes_mut(owner) else {
            return;
        };
        if !lanes.iter().any(|lane| lane.target == target) {
            let mut lane = AutomationLane::new(target);
            lane.set_point(MusicalTime::from_ticks(tick), value);
            lanes.push(lane);
            self.dirty = true;
            self.refresh_arrangement_schedule();
        }
        self.change_view(View::Arrangement);
        self.detail = Detail::Channel;
        self.status = format!(
            "{} automation · click to add points, drag to move",
            info.name
        );
        ctx.data_mut(|data| {
            data.insert_temp(egui::Id::new(REVEAL_AUTOMATION_LANE), (owner, target));
        });
    }

    pub(super) fn show_midi_effect_lane(
        &mut self,
        ctx: &egui::Context,
        owner: u64,
        device_uid: u64,
        param: u16,
    ) {
        if self.audio_take_present() || self.midi_take_present() {
            return;
        }
        let target = AutomationTarget::DeviceParam { device_uid, param };
        let Some(info) = self.device_automation_info(owner, target) else {
            return;
        };
        let Some(effect) = self
            .project
            .tracks
            .iter()
            .find(|track| track.id == owner)
            .and_then(|track| {
                track
                    .midi_effects
                    .iter()
                    .find(|effect| effect.uid == device_uid)
            })
        else {
            return;
        };
        let value = info.normalize(effect.value(usize::from(param)));
        let tick = self.tick_at_frame(self.playhead_frame).max(0);
        let Some(lanes) = self.automation_lanes_mut(owner) else {
            return;
        };
        if !lanes.iter().any(|lane| lane.target == target) {
            let mut lane = AutomationLane::new(target);
            lane.set_point(MusicalTime::from_ticks(tick), value);
            lanes.push(lane);
            self.dirty = true;
            self.refresh_arrangement_schedule();
        }
        self.change_view(View::Arrangement);
        self.detail = Detail::Channel;
        self.status = format!(
            "{} automation · click to add points, drag to move",
            info.name
        );
        ctx.data_mut(|data| {
            data.insert_temp(egui::Id::new(REVEAL_AUTOMATION_LANE), (owner, target));
        });
    }

    /// One shared picker for the existing native instrument device panels.
    /// Pad parameters stay grouped by pad, instead of a 112-item flat menu.
    pub(super) fn native_instrument_automation_menu(&mut self, ui: &mut egui::Ui, owner: u64) {
        let Some(instrument) = self
            .project
            .tracks
            .iter()
            .find(|track| track.id == owner)
            .and_then(|track| track.instrument.as_ref())
            .filter(|instrument| instrument.native_device().is_some())
        else {
            return;
        };
        let uid = instrument.uid;
        let selected = ui.menu_button("instrument automation", |ui| {
            eg_menu_body(ui);
            automation_instrument_picker(ui, instrument)
        });
        selected.response.help(
            "INSTRUMENT AUTOMATION",
            "show a parameter lane at its current manual value.",
        );
        let selected = selected.inner.flatten();
        if let Some(param) = selected {
            self.show_native_instrument_lane(ui.ctx(), owner, uid, param);
        }
    }

    pub(super) fn show_native_instrument_lane(
        &mut self,
        ctx: &egui::Context,
        owner: u64,
        device_uid: u64,
        param: u16,
    ) {
        if self.audio_take_present() || self.midi_take_present() {
            return;
        }
        let target = AutomationTarget::DeviceParam { device_uid, param };
        let Some(info) = self.device_automation_info(owner, target) else {
            return;
        };
        let Some(raw) = self
            .project
            .tracks
            .iter()
            .find(|track| track.id == owner)
            .and_then(|track| track.instrument.as_ref())
            .filter(|instrument| instrument.uid == device_uid)
            .and_then(|instrument| daw_core::params::instrument_param_value(instrument, param))
        else {
            return;
        };
        let tick = self.tick_at_frame(self.playhead_frame).max(0);
        let Some(lanes) = self.automation_lanes_mut(owner) else {
            return;
        };
        if !lanes.iter().any(|lane| lane.target == target) {
            let mut lane = AutomationLane::new(target);
            lane.set_point(MusicalTime::from_ticks(tick), info.normalize(raw));
            lanes.push(lane);
            self.dirty = true;
            self.refresh_arrangement_schedule();
        }
        self.change_view(View::Arrangement);
        self.detail = Detail::Channel;
        self.status = format!("{} automation", info.name);
        ctx.data_mut(|data| {
            data.insert_temp(egui::Id::new(REVEAL_AUTOMATION_LANE), (owner, target));
        });
    }

    /// Loop bracket in project frames for the running Arrangement playback.
    /// Takes never loop: recording across a wrap would overwrite the take.
    pub(super) fn playback_loop_frames(&self) -> Option<(u64, u64)> {
        if let Some(pass) = self.active_loop_pass() {
            return Some(pass);
        }
        if self.playback_view != View::Arrangement
            || self.audio_take_present()
            || self.midi_take_present()
        {
            return None;
        }
        let range = self.project.arrangement_loop.filter(|r| r.active())?;
        let start = self.playback_frame_at(range.start.ticks());
        let end = self.playback_frame_at(range.end.ticks());
        (end > start).then_some((start, end))
    }

    pub(super) fn arrangement_loop_command(&self) -> EngineCommand {
        let (start, end) = self.playback_loop_frames().unwrap_or((0, 0));
        EngineCommand::SetArrangementLoop {
            start,
            end,
            enabled: end > start,
        }
    }

    pub(super) fn compiled_arrangement_schedule(&self) -> ArrangementSchedule {
        self.arrangement_schedule_with_routes(&self.live_routes)
    }

    pub(super) fn compiled_playback_schedule(&mut self) -> ArrangementSchedule {
        let visible = self.view;
        self.view = self.playback_view;
        let schedule =
            self.with_playback_tempo_map(|studio| studio.compiled_arrangement_schedule());
        self.view = visible;
        schedule
    }

    pub(super) fn arrangement_schedule_with_routes(
        &self,
        routes: &[LiveRoute],
    ) -> ArrangementSchedule {
        self.schedule_with_end(routes, None)
    }

    pub(super) fn export_schedule_ending_at(&self, end: u64) -> ArrangementSchedule {
        self.schedule_with_end(&self.offline_routes, Some(end))
    }

    fn schedule_with_end(&self, routes: &[LiveRoute], end: Option<u64>) -> ArrangementSchedule {
        if self.view == View::Session {
            return ArrangementSchedule::default();
        }
        let mut curves = self.compiled_automation_curves();
        curves.extend(routes.iter().filter_map(|route| {
            let lane = route.send_lane(&self.project)?;
            Some(self.compile_automation_lane(
                lane,
                route.from,
                AutomationParam::Send { to: route.to },
            ))
        }));
        let commands = self.compiled_midi_events();
        let mut ladder_owners = HashSet::new();
        let mut releases = Vec::new();
        for track in &self.project.tracks {
            if track.kind != TrackKind::Midi || track.frozen.is_some() {
                continue;
            }
            let Ok(owner) = Self::track_midi_node(track.id) else {
                continue;
            };
            let mut ladder_target = |node| {
                ladder_owners.insert(owner);
                if let Some(end) = end {
                    releases.push((end, EngineCommand::AllNotesOff { node }));
                }
            };
            if track
                .instrument
                .as_ref()
                .is_some_and(|i| i.bank == daw_core::LDR3_BANK)
            {
                ladder_target(owner);
            }
            for rack in &track.racks {
                rack.visit_native_instruments(&mut |i| {
                    if i.bank == daw_core::LDR3_BANK {
                        // Only the ladder branch needs its held chord cleared.
                        ladder_target(GraphBuilder::rack_insert_node(owner, i.uid));
                    }
                });
            }
        }
        let mut commands = ladder_arrangement_notes(commands, &ladder_owners, end);
        commands.extend(self.performance_mixer_commands(routes));
        commands.extend(releases);
        ArrangementSchedule::new(commands, curves).with_setup(self.pitch_bend_range_setup())
    }

    /// RPN 0 for every MIDI track whose bend range is not the MIDI default,
    /// repeated at each play start so SoundFont preset swaps keep it.
    pub(super) fn pitch_bend_range_setup(&self) -> Vec<EngineCommand> {
        let mut out = Vec::new();
        for track in &self.project.tracks {
            if track.kind != TrackKind::Midi || track.frozen.is_some() {
                continue;
            }
            let Ok(node) = Self::track_midi_node(track.id) else {
                continue;
            };
            let mut channels = note_expression_channels(track);
            if track.pitch_bend_range != daw_core::DEFAULT_PITCH_BEND_RANGE {
                channels[0] = true;
            }
            if self.midi_mpe_recording {
                channels[1..].fill(true);
            }
            for (channel, enabled) in channels.into_iter().enumerate() {
                if !enabled {
                    continue;
                }
                for (controller, value) in daw_core::pitch_bend_range_rpn(track.pitch_bend_range) {
                    out.push(EngineCommand::LiveMidi {
                        node,
                        channel: channel as u8,
                        message: LiveMidiMessage::ControlChange(controller, value),
                    });
                }
            }
        }
        out
    }

    /// Graph nodes that carry a track's fader gain and pan in Arrangement.
    pub(super) fn automation_nodes(track: &Track) -> Vec<u32> {
        match track.kind {
            TrackKind::Audio | TrackKind::Midi => Self::track_mix_nodes(track, false),
            TrackKind::Group => Self::group_node(track.id).ok().into_iter().collect(),
            TrackKind::Return => Self::return_node(track.id).ok().into_iter().collect(),
            TrackKind::Master => Vec::new(),
        }
    }

    pub(super) fn compiled_automation_curves(&self) -> Vec<AutomationCurve> {
        let mut curves = Vec::new();
        if let Some(lane) = self.project.master.automation.iter().find(|lane| {
            lane.enabled && lane.target == AutomationTarget::MasterVolume && !lane.points.is_empty()
        }) {
            curves.push(self.compile_automation_lane(lane, MASTER_ID, AutomationParam::Gain));
        }
        for lane in &self.project.master.automation {
            self.compile_native_effect_lane(
                lane,
                None,
                &self.project.master.effects,
                [MASTER_ID],
                &mut curves,
            );
        }
        for track in &self.project.tracks {
            for lane in track
                .automation
                .iter()
                .filter(|l| l.enabled && !l.points.is_empty())
            {
                let param = match lane.target {
                    AutomationTarget::Volume => {
                        // A muted (or soloed-out) track stays silent.
                        if !self.project.track_audible(track) {
                            continue;
                        }
                        AutomationParam::Gain
                    }
                    AutomationTarget::Pan => AutomationParam::Pan,
                    AutomationTarget::PluginParam {
                        insert_uid,
                        param_id,
                    } => {
                        // The lane drives the insert's running bridge on the
                        // node that carries the track's plug-ins.
                        if track.frozen.is_some()
                            || !track
                                .live_inserts
                                .iter()
                                .any(|i| i.uid == insert_uid && i.enabled)
                        {
                            continue;
                        }
                        let Some(node) = Self::plugin_node(track) else {
                            continue;
                        };
                        curves.push(self.compile_automation_lane(
                            lane,
                            node,
                            AutomationParam::Plugin {
                                insert: insert_uid,
                                param: param_id,
                            },
                        ));
                        continue;
                    }
                    AutomationTarget::DeviceParam { .. } => {
                        if track.frozen.is_some() {
                            continue;
                        }
                        if !track.racks.is_empty()
                            && let AutomationTarget::DeviceParam { device_uid, param } = lane.target
                        {
                            let nodes =
                                Self::rack_native_automation_nodes(track, device_uid, param);
                            curves.extend(nodes.into_iter().map(|node| {
                                self.compile_automation_lane(
                                    lane,
                                    node,
                                    AutomationParam::NativeEffect {
                                        device: device_uid,
                                        param,
                                    },
                                )
                            }));
                            continue;
                        }
                        let nodes =
                            if track.kind == TrackKind::Audio && !track.has_interleaved_effects() {
                                [
                                    Self::track_audio_node(track.id),
                                    Self::monitor_node(track.id),
                                ]
                                .into_iter()
                                .filter_map(Result::ok)
                                .collect()
                            } else {
                                Self::automation_nodes(track)
                            };
                        let AutomationTarget::DeviceParam { device_uid, param } = lane.target
                        else {
                            unreachable!()
                        };
                        if track
                            .midi_effects
                            .iter()
                            .any(|effect| effect.uid == device_uid)
                        {
                            self.compile_midi_effect_lane(
                                lane,
                                track.id,
                                &track.midi_effects,
                                nodes,
                                &mut curves,
                            );
                        } else if track.kind == TrackKind::Midi
                            && track.instrument.as_ref().is_some_and(|instrument| {
                                instrument.uid == device_uid && instrument.native_device().is_some()
                            })
                            && self.device_automation_info(track.id, lane.target).is_some()
                        {
                            curves.extend(nodes.into_iter().map(|node| {
                                self.compile_automation_lane(
                                    lane,
                                    node,
                                    AutomationParam::NativeEffect {
                                        device: device_uid,
                                        param,
                                    },
                                )
                            }));
                        } else {
                            self.compile_native_effect_lane(
                                lane,
                                Some(track.id),
                                &track.effects,
                                nodes,
                                &mut curves,
                            );
                        }
                        continue;
                    }
                    // Send curves use the graph's routed endpoints.
                    _ => continue,
                };
                curves.extend(
                    Self::automation_nodes(track)
                        .into_iter()
                        .map(|node| self.compile_automation_lane(lane, node, param)),
                );
            }
        }
        curves
    }

    fn compile_native_effect_lane(
        &self,
        lane: &AutomationLane,
        owner: Option<u64>,
        effects: &[BuiltinEffect],
        nodes: impl IntoIterator<Item = u32>,
        curves: &mut Vec<AutomationCurve>,
    ) {
        let (device, param) = match (owner, lane.target) {
            (Some(_), AutomationTarget::DeviceParam { device_uid, param })
            | (None, AutomationTarget::MasterDevice { device_uid, param }) => (device_uid, param),
            _ => return,
        };
        if !lane.enabled
            || lane.points.is_empty()
            || !effects.iter().any(|effect| {
                effect.uid == device
                    && effect.enabled
                    && daw_engine::effects::supports_native_effect_automation(effect.kind, param)
                    && (effect.kind == BuiltinEffectKind::DeEss
                        || !(daw_core::EffectParam::KeyGain as u16
                            ..=daw_core::EffectParam::KeyListen as u16)
                            .contains(&param)
                        || effect.sidechain.is_some())
            })
            || daw_core::params::automation_device_param_info(&self.project, owner, lane.target)
                .is_none()
        {
            return;
        }
        curves.extend(nodes.into_iter().map(|node| {
            self.compile_automation_lane(
                lane,
                node,
                AutomationParam::NativeEffect { device, param },
            )
        }));
    }

    fn compile_automation_lane(
        &self,
        lane: &AutomationLane,
        node: u32,
        param: AutomationParam,
    ) -> AutomationCurve {
        let shaped_points = lane
            .points
            .iter()
            .rposition(|point| point.segment != AutomationSegment::Linear)
            .map_or(0, |index| index + 1);
        AutomationCurve {
            node,
            param,
            points: lane
                .points
                .iter()
                .map(|point| {
                    (
                        self.tick_to_frame(point.time.ticks()),
                        lane.target.clamp(point.value),
                    )
                })
                .collect(),
            segments: lane.points[..shaped_points]
                .iter()
                .map(|point| point.segment)
                .collect(),
        }
    }

    fn compile_midi_effect_lane(
        &self,
        lane: &AutomationLane,
        track_id: u64,
        effects: &[MidiEffect],
        nodes: impl IntoIterator<Item = u32>,
        curves: &mut Vec<AutomationCurve>,
    ) {
        let AutomationTarget::DeviceParam { device_uid, param } = lane.target else {
            return;
        };
        if !lane.enabled
            || lane.points.is_empty()
            || !effects.iter().any(|effect| {
                effect.uid == device_uid
                    && effect.enabled
                    && daw_core::params::midi_effect_param_info(effect.kind, param).is_some()
            })
            || daw_core::params::automation_device_param_info(
                &self.project,
                Some(track_id),
                lane.target,
            )
            .is_none()
        {
            return;
        }
        curves.extend(nodes.into_iter().map(|node| {
            self.compile_automation_lane(
                lane,
                node,
                AutomationParam::NativeEffect {
                    device: device_uid,
                    param,
                },
            )
        }));
    }

    /// Value an enabled lane gives `target` at the playhead, for fader
    /// changes while automation is playing.
    pub(super) fn automation_value_now(
        &self,
        track: &Track,
        target: AutomationTarget,
    ) -> Option<f32> {
        if !self.playing || self.playback_view != View::Arrangement {
            return None;
        }
        let tick = self.tick_at_frame(self.playhead_frame);
        track
            .automation
            .iter()
            .find(|lane| lane.enabled && lane.target == target)
            .and_then(|lane| lane.value_at(MusicalTime::from_ticks(tick)))
    }

    /// Bring the running Arrangement up to date after the loop, automation
    /// or groove changed. A changed schedule goes to the engine's sequencer
    /// without rebuilding the graph (held notes it keeps keep sounding); a
    /// changed loop bracket also re-seeks at the playhead so the playhead
    /// display stays on the engine's clock. Stopped playback picks the
    /// change up on Play.
    pub(super) fn refresh_arrangement_schedule(&mut self) {
        if !self.playing || self.playback_view != View::Arrangement {
            return;
        }
        if self.audio_take_present() || self.midi_take_present() {
            return;
        }
        self.observe_clock_adoption();
        if self.external_clock.pending.is_some() {
            self.schedule_refresh_pending = true;
            return;
        }
        if self.playback_loop_frames() != self.display_loop
            && self.project.tracks.iter().flat_map(|track| &track.clips).any(|clip| {
                matches!(&clip.kind, ClipKind::Audio(audio) if self.media.get(&audio.source)
                    .is_some_and(|prepared| matches!(prepared.asset.as_ref(), AudioAsset::Streamed(_))))
            })
        {
            // The new loop's off-thread PCM windows travel with the graph.
            self.restart_for_edit();
            return;
        }
        let schedule = self.compiled_playback_schedule();
        if schedule != self.schedule {
            let sequencer = self.arrangement_sequencer(&schedule);
            let sent = self
                .driver
                .as_mut()
                .is_some_and(|driver| driver.controller().replace_sequencer(sequencer).is_ok());
            if !sent {
                // Replacement queue full: a live graph swap carries it.
                self.restart_for_edit();
                return;
            }
            self.schedule = schedule;
            self.update_mixer_faders();
            self.push_mixer_routes();
        }
        let command = self.arrangement_loop_command();
        if let Some(driver) = self.driver.as_mut() {
            let _ = driver.controller().immediate(command);
        }
        if self.playback_loop_frames() != self.display_loop {
            let frame = self.playhead_frame;
            self.seek_to_frame(frame);
        }
    }

    pub(super) fn set_arrangement_loop(&mut self, range: Option<ArrangementLoop>, refresh: bool) {
        if self.project.arrangement_loop != range {
            self.project.arrangement_loop = range;
            self.dirty = true;
            self.note_recording_plan_changed();
        }
        if refresh {
            self.refresh_arrangement_schedule();
        }
    }

    pub(super) fn playhead_bar_range(&self, bars: u64) -> ArrangementLoop {
        let changes = &self.project.meter_changes;
        let initial_meter = self.project.time_signature;
        let tick = self.tick_at_frame(self.playhead_frame);
        let (bar, offset) = daw_core::meter::bar_and_offset_of_tick(changes, initial_meter, tick);
        ArrangementLoop {
            start: MusicalTime::from_ticks(tick - offset),
            end: MusicalTime::from_ticks(daw_core::meter::bar_start_tick(
                changes,
                initial_meter,
                bar + bars,
            )),
            enabled: true,
        }
    }

    /// Transport LOOP key: switch the bracket on or off, creating a
    /// four-bar loop at the playhead's bar when there is none yet.
    pub(super) fn toggle_arrangement_loop(&mut self) {
        let range = match self.project.arrangement_loop.filter(|r| r.is_valid()) {
            Some(range) => ArrangementLoop {
                enabled: !range.enabled,
                ..range
            },
            None => self.playhead_bar_range(4),
        };
        self.set_arrangement_loop(Some(range), true);
        self.status = if range.enabled {
            format!("loop on: {}", self.loop_label())
        } else {
            "loop off".into()
        };
    }

    /// "02 → 10" style bar label for the loop key and toolbar.
    pub(super) fn loop_label(&self) -> String {
        let changes = &self.project.meter_changes;
        let initial_meter = self.project.time_signature;
        match self.project.arrangement_loop.filter(|r| r.is_valid()) {
            Some(range) => {
                let fmt = |t: MusicalTime| {
                    let (bar, offset) =
                        daw_core::meter::bar_and_offset_of_tick(changes, initial_meter, t.ticks());
                    if offset == 0 {
                        format!("{:02}", bar + 1)
                    } else {
                        let meter = daw_core::meter::meter_at(changes, initial_meter, bar);
                        let fraction = offset as f64 / daw_core::meter::bar_ticks(meter) as f64;
                        format!("{:.2}", bar as f64 + fraction + 1.0)
                    }
                };
                format!("{} → {}", fmt(range.start), fmt(range.end))
            }
            None => "OFF".into(),
        }
    }

    pub(super) fn add_automation_lane(&mut self, track_id: u64, target: AutomationTarget) {
        if self.audio_take_present() || self.midi_take_present() {
            return;
        }
        let playhead = self.tick_at_frame(self.playhead_frame);
        if let AutomationTarget::Send { return_id } = target
            && !self.project.returns().any(|track| track.id == return_id)
        {
            return;
        }
        if target == AutomationTarget::MasterVolume && track_id == MASTER_CHANNEL_KEY {
            let master = &mut self.project.master;
            if !master.automation.iter().any(|lane| lane.target == target) {
                let mut lane = AutomationLane::new(target);
                lane.set_point(MusicalTime::from_ticks(playhead.max(0)), master.volume);
                master.automation.push(lane);
                self.dirty = true;
                self.refresh_arrangement_schedule();
            }
            return;
        }
        let plugin_value = match target {
            AutomationTarget::PluginParam {
                insert_uid,
                param_id,
            } => self
                .plugin_param_now(track_id, insert_uid, param_id)
                .map(|param| param.value as f32),
            _ => None,
        };
        let Some(track) = self.project.track_mut(track_id) else {
            return;
        };
        if track.automation.iter().any(|lane| lane.target == target) {
            return;
        }
        let mut lane = AutomationLane::new(target);
        // Start flat at the current fader so adding a lane changes nothing.
        let value = match target {
            AutomationTarget::Volume => track.volume,
            AutomationTarget::Pan => track.pan,
            AutomationTarget::PluginParam { .. } => plugin_value.unwrap_or(0.5),
            AutomationTarget::DeviceParam { device_uid, param } => {
                if track.racks.iter().any(|rack| {
                    rack.has_mapping(MacroTarget::Native {
                        uid: device_uid,
                        param,
                    })
                }) {
                    return;
                }
                let Some(value) = Self::rack_control_value(track, device_uid, param) else {
                    return;
                };
                value
            }
            AutomationTarget::Send { return_id } if sends_to_returns(track.kind) => track
                .sends
                .iter()
                .find(|send| send.return_id == return_id)
                .map_or(0.0, |send| send.clamped_level()),
            _ => return,
        };
        lane.set_point(MusicalTime::from_ticks(playhead.max(0)), value);
        track.automation.push(lane);
        self.selected_track = Some(track_id);
        self.dirty = true;
        self.status = format!(
            "added {} automation",
            self.automation_lane_label(track_id, target).to_lowercase()
        );
        self.refresh_arrangement_schedule();
    }

    pub(super) fn apply_automation_edit(&mut self, edit: AutomationEdit) {
        let editing_envelope =
            self.view == View::Session && self.show_clip_envelopes && self.detail == Detail::Clip;
        // Any lane interaction makes automation the edit focus, so Delete and
        // the clipboard shortcuts act on points until a clip or channel is
        // selected again.
        if !matches!(edit, AutomationEdit::Commit) {
            self.edit_focus = EditFocus::Automation;
        }
        let refresh = match edit {
            AutomationEdit::Commit => true,
            AutomationEdit::Focus => false,
            AutomationEdit::Add {
                track,
                lane,
                tick,
                value,
                hold,
            } => {
                // Inserting a point can shift every index after it.
                self.automation_selected.clear();
                let tick = self
                    .selected_envelope(track, lane)
                    .map_or(tick, |(clip, envelope)| {
                        tick.min(envelope.length(clip.duration.ticks()) - 1)
                    });
                if let Some(l) = self.automation_edit_lane_mut(track, lane) {
                    let index = l.set_point(MusicalTime::from_ticks(tick), value);
                    if hold {
                        self.automation_drag = Some((track, lane, index));
                    }
                }
                !hold
            }
            AutomationEdit::Move {
                track,
                lane,
                point,
                tick,
                value,
            } => {
                let length = self
                    .selected_envelope(track, lane)
                    .map_or(i64::MAX, |(clip, envelope)| {
                        envelope.length(clip.duration.ticks()) - 1
                    });
                let tick = tick.min(length);
                // Dragging a selected point moves the whole selection; the
                // grabbed point follows the pointer exactly.
                let selection: Vec<usize> = self
                    .automation_selected
                    .iter()
                    .filter(|(t, l, _)| *t == track && *l == lane)
                    .map(|(_, _, index)| *index)
                    .collect();
                let multi = selection.len() > 1 && selection.contains(&point);
                if let Some(l) = self.automation_edit_lane_mut(track, lane) {
                    let target = l.target;
                    if let Some(origin) = l.points.get(point).copied() {
                        let tick_delta = tick - origin.time.ticks();
                        let value_delta = value - origin.value;
                        if multi {
                            for &index in &selection {
                                if index == point {
                                    continue;
                                }
                                let lo = index
                                    .checked_sub(1)
                                    .and_then(|i| l.points.get(i))
                                    .map_or(0, |p| p.time.ticks() + 1);
                                let hi = l
                                    .points
                                    .get(index + 1)
                                    .map_or(length, |p| (p.time.ticks() - 1).min(length));
                                let Some(other) = l.points.get_mut(index) else {
                                    continue;
                                };
                                other.time = MusicalTime::from_ticks(
                                    other
                                        .time
                                        .ticks()
                                        .saturating_add(tick_delta)
                                        .clamp(lo, hi.max(lo)),
                                );
                                other.value = target.clamp(other.value + value_delta);
                            }
                        }
                    }
                    if let Some(p) = l.points.get_mut(point) {
                        p.time = MusicalTime::from_ticks(tick.max(0));
                        p.value = target.clamp(value);
                    }
                }
                false
            }
            AutomationEdit::Segment {
                track,
                lane,
                point,
                shape,
                commit,
            } => {
                if let Some(lane) = self.automation_edit_lane_mut(track, lane)
                    && point + 1 < lane.points.len()
                {
                    lane.points[point].segment = shape;
                }
                commit
            }
            AutomationEdit::Remove { track, lane, point } => {
                if let Some(l) = self.automation_edit_lane_mut(track, lane)
                    && point < l.points.len()
                {
                    l.points.remove(point);
                }
                self.automation_selected
                    .retain(|(t, l, _)| *t != track || *l != lane);
                true
            }
            AutomationEdit::ToggleLane { track, lane } => {
                if let Some(l) = self.automation_edit_lane_mut(track, lane) {
                    l.enabled = !l.enabled;
                }
                true
            }
            AutomationEdit::RemoveLane { track, lane } => {
                if let Some(clip) = self.session_envelope_clip_mut(track) {
                    if lane < clip.envelopes.len() {
                        clip.envelopes.remove(lane);
                    }
                } else if let Some(lanes) = self.automation_lanes_mut(track)
                    && lane < lanes.len()
                {
                    lanes.remove(lane);
                }
                self.automation_selected.clear();
                self.automation_drag = None;
                true
            }
            AutomationEdit::Select {
                track,
                lane,
                points,
            } => {
                self.automation_selected.clear();
                self.automation_selected
                    .extend(points.into_iter().map(|point| (track, lane, point)));
                let count = self.automation_selected.len();
                self.status = format!("{count} automation point(s) selected");
                false
            }
            AutomationEdit::DeleteSelection { track, lane } => {
                let mut indices: Vec<usize> = self
                    .automation_selected
                    .iter()
                    .filter(|(t, l, _)| *t == track && *l == lane)
                    .map(|(_, _, index)| *index)
                    .collect();
                indices.sort_unstable();
                indices.dedup();
                if let Some(l) = self.automation_edit_lane_mut(track, lane) {
                    for index in indices.into_iter().rev() {
                        if index < l.points.len() {
                            l.points.remove(index);
                        }
                    }
                }
                self.automation_selected
                    .retain(|(t, l, _)| *t != track || *l != lane);
                true
            }
            AutomationEdit::ClearLane { track, lane } => {
                if let Some(l) = self.automation_edit_lane_mut(track, lane) {
                    l.points.clear();
                }
                self.automation_selected
                    .retain(|(t, l, _)| *t != track || *l != lane);
                true
            }
            AutomationEdit::Simplify { track, lane } => {
                if let Some(l) = self.automation_edit_lane_mut(track, lane) {
                    let samples: Vec<(i64, f32)> = l
                        .points
                        .iter()
                        .map(|point| (point.time.ticks(), point.value))
                        .collect();
                    let (lo, hi) = l.target.range();
                    let tolerance = 0.005 * (hi - lo).max(f32::EPSILON);
                    let thinned = daw_core::thinned_envelope_points(&samples, 1, tolerance);
                    let before = l.points.len();
                    if thinned != samples {
                        // Keep the original shapes on the surviving points
                        // where a point still exists.
                        let mut points = Vec::with_capacity(thinned.len());
                        for &(tick, value) in &thinned {
                            let segment = l
                                .points
                                .iter()
                                .find(|point| point.time.ticks() == tick)
                                .map_or(AutomationSegment::Linear, |point| point.segment);
                            points.push(daw_core::AutomationPoint {
                                time: MusicalTime::from_ticks(tick),
                                value,
                                segment,
                            });
                        }
                        l.points = points;
                    }
                    self.status = format!(
                        "simplified automation from {before} to {} points",
                        l.points.len()
                    );
                }
                self.automation_selected
                    .retain(|(t, l, _)| *t != track || *l != lane);
                true
            }
            AutomationEdit::CopyPoints { track, lane } => {
                let selection: Vec<usize> = self
                    .automation_selected
                    .iter()
                    .filter(|(t, l, _)| *t == track && *l == lane)
                    .map(|(_, _, index)| *index)
                    .collect();
                if let Some(l) = self.automation_edit_lane_mut(track, lane) {
                    let mut chosen: Vec<usize> = if selection.is_empty() {
                        (0..l.points.len()).collect()
                    } else {
                        selection
                    };
                    chosen.sort_unstable();
                    chosen.dedup();
                    let points: Vec<(i64, f32, AutomationSegment)> = chosen
                        .iter()
                        .filter_map(|&index| l.points.get(index))
                        .map(|point| (point.time.ticks(), point.value, point.segment))
                        .collect();
                    if !points.is_empty() {
                        self.automation_clipboard = Some(AutomationClipboard {
                            target: l.target,
                            points,
                        });
                        self.status = format!(
                            "copied {} automation point(s)",
                            self.automation_clipboard
                                .as_ref()
                                .map_or(0, |c| c.points.len())
                        );
                    }
                }
                false
            }
            AutomationEdit::PastePoints { track, lane, tick } => {
                // Sorting the pasted points reorders the lane's indices.
                self.automation_selected.clear();
                let Some(clipboard) = self.automation_clipboard.clone() else {
                    self.status = "copy automation points first".into();
                    return;
                };
                let length = self
                    .selected_envelope(track, lane)
                    .map_or(i64::MAX, |(clip, envelope)| {
                        envelope.length(clip.duration.ticks())
                    });
                let Some(l) = self.automation_edit_lane_mut(track, lane) else {
                    return;
                };
                if l.target != clipboard.target {
                    self.status = "copied points target a different parameter".into();
                    return;
                }
                let anchor = clipboard.points.first().map_or(0, |point| point.0);
                for &(at, value, segment) in &clipboard.points {
                    let time = tick.saturating_add(at.saturating_sub(anchor)).max(0);
                    if time >= length {
                        continue;
                    }
                    let time = MusicalTime::from_ticks(time);
                    if let Some(existing) = l.points.iter_mut().find(|point| point.time == time) {
                        existing.value = l.target.clamp(value);
                        existing.segment = segment;
                    } else {
                        l.points.push(daw_core::AutomationPoint {
                            time,
                            value: l.target.clamp(value),
                            segment,
                        });
                    }
                }
                l.sort();
                self.status = format!("pasted {} automation point(s)", clipboard.points.len());
                true
            }
        };
        self.dirty = true;
        if refresh {
            if editing_envelope {
                if let Some(clip) = self.selected_clip {
                    self.session_envelope_changed(clip);
                }
            } else {
                self.refresh_arrangement_schedule();
            }
        }
    }
}

#[cfg(test)]
#[path = "studio_automation_and_loop_tests.rs"]
mod automation_and_loop_tests;
