// SPDX-License-Identifier: GPL-3.0-or-later
//! One Arrangement row: its header, lane and clips, and what lies on or under
//! the rows: crossfades, automation and take lanes, and lane gestures.
//!
//! Nothing here changes the project. Edits are reported in
//! [`ArrangementActions`] and stored once the scroll area has closed. A control
//! that changes a value draws the new one from its own response, so the screen
//! never lags behind the hand.

use super::*;

/// Two nearby clicks on the same row target constitute one double-click.
pub(super) const ROW_DOUBLE_CLICK_DISTANCE: f32 = 6.0;

/// One drawn overlap fade: (clip id, x0, x1, handle x, top, bottom, ticks, ms).
type CrossfadeDraw = (u64, f32, f32, f32, f32, f32, i64, Option<u32>);

/// An automation lane's name and, for a device control, its range.
pub(super) type LaneLabel = (String, Option<daw_core::params::DeviceParamInfo>);

/// What the rows read from the frame being drawn.
pub(super) struct RowFrame<'a> {
    pub(super) project: &'a Project,
    pub(super) canvas: Rect,
    pub(super) viewport: Rect,
    /// Height of the pinned ruler above the first row.
    pub(super) timeline_height: f32,
    /// Each visible track's index and its depth inside groups.
    pub(super) visible_tracks: &'a [(usize, usize)],
    /// Height of all visible rows with the lanes under them.
    pub(super) track_height: f32,
    pub(super) zoom: f32,
    pub(super) sample_rate: u32,
    pub(super) seconds_per_beat: f64,
    pub(super) frames_per_tick: f64,
    pub(super) play_tick: i64,
    pub(super) bars: &'a [RulerBar],
    /// Every how many bars the bar line is brighter.
    pub(super) bright_every: u64,
    pub(super) grid_dots: &'a [i64],
    pub(super) grid: ArrangeGrid,
    pub(super) snap: bool,
    pub(super) recording: bool,
    pub(super) read_only: bool,
    pub(super) plain_click: bool,
    pub(super) next_id: u64,
    pub(super) history_revision: u64,
    pub(super) midi_drag_identity: u64,
    pub(super) midi_drag_prefix: u64,
    /// How far the selected clips have been dragged, in points.
    pub(super) move_preview: f32,
    pub(super) selected_track: Option<u64>,
    pub(super) selected_tracks: &'a [u64],
    pub(super) selected_clip: Option<u64>,
    pub(super) arrangement_selection: &'a [u64],
    /// The highlighted channels and clips when there are several.
    pub(super) several_channels: &'a [u64],
    pub(super) several_clips: &'a [u64],
    pub(super) folded_groups: &'a HashSet<u64>,
    pub(super) groups: &'a [GroupMenuEntry],
    pub(super) can_paste: bool,
    /// A performance is recording a routed drum mix, so mute is refused.
    pub(super) mute_locked: bool,
    pub(super) media: &'a HashMap<PathBuf, PreparedAudio>,
    pub(super) meters: &'a studio_meters::MeterState,
    pub(super) takes: &'a [RecordingTrackDisplay],
    pub(super) input_meters: &'a [InputMeterDisplay],
    pub(super) input_monitors: &'a InputMonitors,
    pub(super) input_devices: Option<&'a Result<Vec<CaptureSource>, String>>,
    pub(super) input_editable: bool,
    pub(super) session_input_channels: &'a HashMap<u64, InputChannelMap>,
    pub(super) tap_sources: &'a [(u64, String)],
    pub(super) live_plugin_runtimes: &'a HashMap<u64, LivePluginRuntime>,
    pub(super) live_plugin_controls: &'a HashMap<(u64, u64), u64>,
    pub(super) automation_returns: &'a [(u64, String)],
    /// Lane names by track index; the master's come last.
    pub(super) lane_labels: &'a [Vec<LaneLabel>],
    pub(super) reveal_lane: Option<(u64, AutomationTarget)>,
    pub(super) automation_selected: &'a [(u64, usize, usize)],
}

/// The state the rows change while they draw.
pub(super) struct RowState<'a> {
    pub(super) arrange_drag: &'a mut ArrangeDrag,
    pub(super) pending_seek: &'a mut Option<PendingEmptyLaneSeek>,
    pub(super) error: &'a mut Option<String>,
}

/// Where the rows and clips were drawn.
#[derive(Default)]
pub(super) struct RowPlaces {
    /// Track id, top and bottom of each row with the lanes under it.
    pub(super) row_spans: Vec<(u64, f32, f32)>,
    /// Track id, clip id and rectangle, scrolled out of view or not.
    clip_rects: Vec<(u64, u64, Rect)>,
    /// Below the last row.
    pub(super) bottom: f32,
}

/// One track's row.
#[derive(Clone, Copy)]
struct Row<'a> {
    track: &'a Track,
    index: usize,
    depth: usize,
    rect: Rect,
    height: f32,
}

impl Row<'_> {
    fn head(&self) -> Rect {
        Rect::from_min_size(self.rect.min, Vec2::new(TRACK_HEADER_W, self.height))
    }

    fn selected(&self, frame: &RowFrame<'_>) -> bool {
        frame.selected_track == Some(self.track.id)
            || frame.selected_tracks.contains(&self.track.id)
    }
}

/// Draw every visible track's header, lane and clips.
pub(super) fn draw_rows(
    ui: &mut egui::Ui,
    painter: &egui::Painter,
    frame: &RowFrame<'_>,
    state: &mut RowState<'_>,
    actions: &mut ArrangementActions,
) -> RowPlaces {
    let &RowFrame {
        project,
        canvas,
        zoom,
        ..
    } = frame;
    let mut places = RowPlaces::default();
    let mut next_row_y = canvas.top() + frame.timeline_height;
    for &(index, depth) in frame.visible_tracks {
        let track = &project.tracks[index];
        let row_y = next_row_y;
        let row_h = arrangement_track_height(track);
        next_row_y += row_h + under_track_height(track);
        let row = Row {
            track,
            index,
            depth,
            rect: Rect::from_min_size(
                Pos2::new(canvas.left(), row_y),
                Vec2::new(canvas.width(), row_h),
            ),
            height: row_h,
        };
        // A row scrolled out of view gets no widgets or paint,
        // only its span and clip rectangles for band selection.
        let row_seen = Rect::from_min_size(
            row.rect.min,
            Vec2::new(canvas.width(), row_h + under_track_height(track)),
        );
        places.row_spans.push((track.id, row_y, row_seen.bottom()));
        if !ui.is_rect_visible(row_seen)
            && !ui
                .ctx()
                .is_being_dragged(egui::Id::new(("arrangement_track_head", track.id)))
        {
            for clip in &track.clips {
                let start = clip.start.ticks() as f32 / PPQ as f32;
                let duration = clip.duration.ticks() as f32 / PPQ as f32;
                let x = canvas.left() + TRACK_HEADER_W + start * zoom;
                places.clip_rects.push((
                    track.id,
                    clip.id,
                    Rect::from_min_size(
                        Pos2::new(x, row_y + 6.0),
                        Vec2::new((duration * zoom).max(14.0), row_h - 12.0),
                    ),
                ));
            }
            continue;
        }
        let head = draw_row_ground(ui, painter, frame, state, row, actions);
        draw_row_lane(ui, frame, state, row, actions);
        let muted = draw_row_header(ui, painter, frame, row, head, actions);
        note_file_drop_zone(ui, row_seen, Some(track.id), None);
        if let Some(item) = library_drop_on(ui, row.rect, Some(track.kind)) {
            actions.library_drop = Some((Some(track.id), item));
        }
        draw_row_clips(
            ui,
            painter,
            frame,
            state,
            row,
            muted,
            actions,
            &mut places.clip_rects,
        );
        draw_row_hint_and_take(painter, frame, row);
    }
    places.bottom = next_row_y;
    places
}

/// The row's black lane, its grid and the draggable body of its header.
fn draw_row_ground(
    ui: &mut egui::Ui,
    painter: &egui::Painter,
    frame: &RowFrame<'_>,
    state: &mut RowState<'_>,
    row: Row<'_>,
    actions: &mut ArrangementActions,
) -> egui::Response {
    let &RowFrame {
        canvas,
        zoom,
        bars,
        bright_every,
        grid_dots,
        ..
    } = frame;
    let Row {
        track,
        rect: row_rect,
        ..
    } = row;
    let (row_y, row_h) = (row_rect.top(), row.height);
    // Pure black lanes; grid steps are dots, bars are lines.
    painter.rect_filled(row_rect, 0.0, EG_VOID);
    let lane_dots = Rect::from_min_max(
        Pos2::new(canvas.left() + TRACK_HEADER_W, row_y),
        Pos2::new(canvas.right(), row_y + row_h),
    );
    eg_dot_grid(
        painter,
        lane_dots,
        grid_dots
            .iter()
            .map(|&tick| canvas.left() + TRACK_HEADER_W + tick as f32 / PPQ as f32 * zoom),
    );
    for &(bar, start, _) in bars {
        let x = canvas.left() + TRACK_HEADER_W + start as f32 / PPQ as f32 * zoom;
        painter.line_segment(
            [Pos2::new(x, row_y), Pos2::new(x, row_y + row_h)],
            Stroke::new(
                1.0_f32,
                if bar % bright_every == 0 {
                    EG_LINE2
                } else {
                    EG_LINE
                },
            ),
        );
    }
    let head_rect = row.head();
    painter.rect_filled(head_rect, 0.0, EG_CARBON);
    if row.selected(frame) {
        eg_selected_header(painter, head_rect);
    }
    // The header body: click selects (Shift/Ctrl adds), drag
    // moves the selected tracks. Buttons and sliders added
    // after this sit on top of it and keep working.
    let head_response = ui
        .interact(
            head_rect,
            egui::Id::new(("arrangement_track_head", track.id)),
            Sense::click_and_drag(),
        )
        .on_hover_cursor(egui::CursorIcon::Grab);
    help_at(
        ui,
        head_rect,
        "TRACK",
        "click selects, shift adds, drag reorders. double-click opens the channel. right-click for actions.",
    );
    if head_response.drag_started_by(egui::PointerButton::Primary) {
        *state.pending_seek = None;
        actions.header_drag = Some(track.id);
    }
    painter.line_segment(
        [
            Pos2::new(row_rect.left(), row_rect.bottom() - 0.5),
            Pos2::new(row_rect.right(), row_rect.bottom() - 0.5),
        ],
        Stroke::new(1.0_f32, EG_LINE2),
    );
    painter.line_segment(
        [
            Pos2::new(head_rect.right() - 0.5, row_y),
            Pos2::new(head_rect.right() - 0.5, row_y + row_h),
        ],
        Stroke::new(1.0_f32, EG_LINE2),
    );
    head_response
}

/// The timeline lane: seeking, MIDI clip creation, band select and its menu.
fn draw_row_lane(
    ui: &mut egui::Ui,
    frame: &RowFrame<'_>,
    state: &mut RowState<'_>,
    row: Row<'_>,
    actions: &mut ArrangementActions,
) {
    let &RowFrame {
        project,
        canvas,
        viewport,
        zoom,
        recording,
        plain_click,
        move_preview,
        midi_drag_prefix,
        ..
    } = frame;
    let Row {
        track,
        rect: row_rect,
        ..
    } = row;
    let (row_y, row_h) = (row_rect.top(), row.height);
    // The timeline *lane* belongs to this track, including
    // empty spaces between clips. Right-click anywhere here
    // must show this track's actions, not "create new track".
    let lane = Rect::from_min_size(
        Pos2::new(canvas.left() + TRACK_HEADER_W, row_y),
        Vec2::new(
            (canvas.right() - canvas.left() - TRACK_HEADER_W).max(1.0),
            row_h,
        ),
    );
    let lane_response = ui.interact(
        lane,
        egui::Id::new(("arrangement_track_lane", track.id)),
        Sense::click_and_drag(),
    );
    let id = track.id;
    let kind = track.kind;
    if lane_response.drag_started_by(egui::PointerButton::Primary) {
        *state.pending_seek = None;
        let press = ui.input(|input| input.pointer.press_origin());
        let plain_drag = state.arrange_drag.plain_press()
            && ui.input(|input| {
                !input.modifiers.shift && !input.modifiers.command && !input.modifiers.alt
            });
        let over_clip_at_press = press.is_some_and(|press| {
            lane_pointer_over_clip(
                track,
                press,
                canvas.left(),
                row_y,
                row_h,
                zoom,
                frame.selected_clip,
                frame.arrangement_selection,
                move_preview,
                state.arrange_drag.resize_preview(),
                state.arrange_drag.resize_edge(),
            )
        });
        if kind == TrackKind::Midi
            && plain_drag
            && !over_clip_at_press
            && let Some(press) = press
        {
            let scale = zoom.max(f32::EPSILON);
            let origin_raw_tick = ((press.x - (canvas.left() + TRACK_HEADER_W)) / scale
                * PPQ as f32)
                .round()
                .max(0.0) as i64;
            let drag = MidiLaneClipDrag {
                track: id,
                origin: press,
                origin_raw_tick,
                lane_top: row_y,
                lane_bottom: row_y + row_h,
                snap: EditGestureSnap {
                    grid: frame.grid,
                    enabled: frame.snap,
                    px_per_quarter: zoom,
                    scroll_x: viewport.min.x,
                    time_origin_x: canvas.left() + TRACK_HEADER_W,
                },
                signature: project.time_signature,
                meters: project.meter_changes.clone(),
                project_token: midi_lane_track_token(midi_drag_prefix, track),
                band_fallback: false,
            };
            store_midi_lane_drag_state(ui.ctx(), drag);
        } else {
            actions.band_start = press;
        }
    }
    help_at(
        ui,
        lane,
        "LANE",
        if recording {
            "drag to select clips. no seeking while recording."
        } else if kind == TrackKind::Midi {
            "click seeks. double-click or drag creates a midi clip; shift-drag selects; right-click opens lane actions. ctrl+i creates one at the playhead."
        } else {
            "click to seek, drag to select. right-click: actions."
        },
    );
    if lane_response.secondary_clicked() {
        actions.menu_open = Some((id, None));
        *state.pending_seek = None;
        if let Some(pos) = lane_response.interact_pointer_pos() {
            ui.ctx().data_mut(|data| {
                data.insert_temp(
                    midi_lane_menu_x_id(id),
                    pos.x - (canvas.left() + TRACK_HEADER_W),
                );
            });
        }
    }
    let target = ChannelMenuTarget::new(track, frame.several_channels);
    let (what, who) = target.head();
    eg_context_menu(&lane_response, what, &who, |ui| {
        if kind == TrackKind::Midi {
            let remembered = ui
                .ctx()
                .data(|data| data.get_temp::<f32>(midi_lane_menu_x_id(id)));
            if let Some(x_offset) = remembered.or_else(|| {
                ui.ctx()
                    .input(|input| input.pointer.latest_pos())
                    .map(|pos| pos.x - (canvas.left() + TRACK_HEADER_W))
            }) {
                if ui
                    .add(
                        EgMenuItem::new("create midi clip here"),
                    )
                    .help(
                        "CREATE MIDI CLIP",
                        "add one empty bar at this spot on this midi track. ctrl+i does the same at the playhead.",
                    )
                    .clicked()
                {
                    actions.midi_clip_request = Some((id, x_offset));
                    ui.close();
                }
                eg_menu_rule(ui);
            }
        }
        track_context_menu(
            ui,
            target,
            frame.groups,
            frame.can_paste,
            &mut actions.track_action,
        );
        grid_menu(ui, frame.grid, frame.snap, &mut actions.grid_choice);
    });
    if lane_response.clicked() {
        actions.selected_track = Some(id);
        // shortcut: one new clip per frame. Keep a list when two double-clicks
        // in one slow frame ever matter here.
        for pos in clicks_on(&lane_response) {
            // The clip owns selection and seeking inside its body.
            // Keep the lane fallback out of clip and trim hit targets.
            let over_clip = lane_pointer_over_clip(
                track,
                pos,
                canvas.left(),
                row_y,
                row_h,
                zoom,
                frame.selected_clip,
                frame.arrangement_selection,
                move_preview,
                state.arrange_drag.resize_preview(),
                state.arrange_drag.resize_edge(),
            );
            if !over_clip {
                actions.clicked_empty_lane = true;
                let now = ui.ctx().input(|input| input.time);
                // The seek that waits is the first click: on this
                // lane, a moment ago and near this one.
                let create_clip = kind == TrackKind::Midi
                    && state.pending_seek.is_some_and(|pending| {
                        pending.track == id
                            && repaint::second_click_in_time(ui.ctx(), pending.deadline)
                            && pending.position.distance(pos) <= ROW_DOUBLE_CLICK_DISTANCE
                    });
                if !plain_click {
                    *state.pending_seek = None;
                } else if create_clip {
                    *state.pending_seek = None;
                    if recording {
                        *state.error =
                            Some("stop the current take before adding a midi clip.".into());
                    } else {
                        actions.midi_clip_request =
                            Some((id, pos.x - (canvas.left() + TRACK_HEADER_W)));
                    }
                } else if kind == TrackKind::Midi || !second_click(ui.ctx(), lane_response.id, pos)
                {
                    let frame = timeline_seek_frame(
                        pos.x,
                        canvas.left(),
                        zoom,
                        &project.tempo_map,
                        frame.sample_rate,
                    );
                    if kind == TrackKind::Midi {
                        // A pending click is already a new transport
                        // intent: cancel any queued auto-take now so
                        // it cannot start before the double-click
                        // deadline resolves or a finalizer finishes.
                        actions.pending_seek_transport_change = true;
                        *state.pending_seek = Some(PendingEmptyLaneSeek {
                            frame,
                            deadline: now + MIDI_LANE_DOUBLE_CLICK_DELAY,
                            track: id,
                            position: pos,
                        });
                        repaint::after(
                            ui.ctx(),
                            Duration::from_secs_f64(MIDI_LANE_DOUBLE_CLICK_DELAY),
                        );
                        repaint::await_second_click(ui.ctx());
                    } else {
                        actions.seek_to = Some(frame);
                    }
                }
            }
        }
    }
}

/// The header's controls. Returns whether the track is muted after them.
fn draw_row_header(
    ui: &mut egui::Ui,
    painter: &egui::Painter,
    frame: &RowFrame<'_>,
    row: Row<'_>,
    head: egui::Response,
    actions: &mut ArrangementActions,
) -> bool {
    let Row {
        track,
        index: track_idx,
        depth,
        rect: row_rect,
        ..
    } = row;
    let head_rect = row.head();
    let track_selected = row.selected(frame);
    let (row_y, row_h) = (row_rect.top(), row.height);
    let recording = frame.recording;
    let color = row_color(row);
    painter.rect_filled(
        Rect::from_min_size(row_rect.min, Vec2::new(3.0, row_h)),
        0.0,
        if track.muted { EG_SMOKE } else { color },
    );
    let track_tag = match track.kind {
        TrackKind::Midi => "MIDI",
        TrackKind::Group => "GRP",
        TrackKind::Return => "RET",
        _ => "AUD",
    };
    painter.text(
        Pos2::new(row_rect.left() + 12.0, row_y + 13.0),
        egui::Align2::LEFT_CENTER,
        format!("{:02}", track_idx + 1),
        eg_mono(10.0),
        if frame.selected_track == Some(track.id) {
            EG_EMBER
        } else {
            EG_ASH
        },
    );
    painter.text(
        Pos2::new(row_rect.left() + 12.0, row_y + 25.0),
        egui::Align2::LEFT_CENTER,
        track_tag,
        eg_mono(7.5),
        EG_SMOKE,
    );
    let indent = depth.min(3) as f32 * 6.0;
    let group_button_width = if track.kind == TrackKind::Group {
        19.0
    } else {
        0.0
    };
    if track.kind == TrackKind::Group {
        let folded = frame.folded_groups.contains(&track.id);
        let rect = Rect::from_min_size(
            row_rect.min + Vec2::new(37.0 + indent, 8.0),
            Vec2::new(17.0, 20.0),
        );
        let fold_button = ui.put(rect, |ui: &mut egui::Ui| {
            ui.spacing_mut().button_padding = Vec2::new(2.0, 0.0);
            ui.add(egui::Button::new(if folded { "+" } else { "-" }).small())
        });
        if fold_button
            .help(
                "GROUP FOLD",
                "show or hide this group’s tracks in arrangement.",
            )
            .clicked()
        {
            actions.fold_toggle = Some(track.id);
        }
    }
    let track_name = track.name.clone();
    let recordable = matches!(track.kind, TrackKind::Audio | TrackKind::Midi);
    let title_width = match track.kind {
        TrackKind::Audio => 62.0,
        _ if recordable => 95.0,
        _ => 121.0,
    };
    let title_rect = Rect::from_min_size(
        row_rect.min + Vec2::new(38.0 + indent + group_button_width, 7.0),
        Vec2::new(title_width - indent - group_button_width, 24.0),
    );
    let title_response = ui.put(title_rect, |ui: &mut egui::Ui| {
        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
            ui.add(
                egui::Label::new(
                    egui::RichText::new(track_name)
                        .color(if track_selected { EG_EMBER } else { EG_BONE })
                        .font(eg_display(13.5)),
                )
                .sense(Sense::click())
                .truncate(),
            )
        })
        .inner
    });
    let title_response = title_response.help(
        "TRACK NAME",
        "click selects, double-click opens its channel. right-click to copy, rename or group.",
    );
    // One menu for the whole header. The controls above the body keep their own hits.
    let header = head.union(title_response);
    if header.clicked() {
        actions.header_click = Some((
            track.id,
            ui.input(|input| input.modifiers.shift || input.modifiers.command),
        ));
    }
    if double_clicked(&header) {
        actions.open_channel = Some(track.id);
    }
    if header.secondary_clicked() {
        actions.menu_open = Some((track.id, None));
    }
    let target = ChannelMenuTarget::new(track, frame.several_channels);
    let (what, who) = target.head();
    eg_context_menu(&header, what, &who, |ui| {
        track_print_menu(ui, track, target.several, &mut actions.track_action);
        track_context_menu(
            ui,
            target,
            frame.groups,
            frame.can_paste,
            &mut actions.track_action,
        );
    });
    if track.kind == TrackKind::Audio {
        // Small input drop-down right on the track (1.A).
        let mut view = TrackInputView::of(track);
        if let Some(&channels) = frame.session_input_channels.get(&track.id) {
            view.channels = channels;
        }
        let id = track.id;
        let picked = ui.put(
            Rect::from_min_size(
                Pos2::new(row_rect.left() + 102.0, row_y + 7.0),
                Vec2::new(33.0, 22.0),
            ),
            |ui: &mut egui::Ui| {
                let picked = input_dropdown(
                    ui,
                    ("arrange-input", id),
                    &view,
                    frame.input_devices,
                    frame.tap_sources,
                    frame.input_editable,
                );
                if let Some(choice) = picked {
                    actions.input_pick = Some((id, choice));
                }
                ui.allocate_response(Vec2::ZERO, Sense::hover())
            },
        );
        let _ = picked;
    }
    let key_track = track.id;
    if recordable {
        let rect = Rect::from_min_size(
            Pos2::new(row_rect.left() + 137.0, row_y + 7.0),
            Vec2::splat(22.0),
        );
        let armed = track.armed;
        if ui.put(rect, |ui: &mut egui::Ui| eg_key(ui, ("arm", key_track),
            Vec2::splat(22.0), "●", armed,
            if armed { EgKeyStyle::Record } else { EgKeyStyle::Toggle }))
            .help("ARM", match (armed, track.kind) {
                (true, TrackKind::Audio) => "armed: rec records this input. click to disarm. mon is the switch for hearing it.",
                (false, TrackKind::Audio) => "arm this track so rec records its input. mon is the switch for hearing it.",
                (true, _) => "armed: rec records into this track. click to disarm.",
                (false, _) => "arm this track so rec records into it.",
            }).clicked() {
            actions.arm_toggle = Some(track.id);
        }
    }
    let mut btn = |label: &str, x: f32, on: bool, title: &str, body: &str| {
        let rect = Rect::from_min_size(
            Pos2::new(row_rect.left() + x, row_y + 7.0),
            Vec2::new(22.0, 22.0),
        );
        ui.put(rect, |ui: &mut egui::Ui| {
            eg_key(
                ui,
                (label, key_track),
                Vec2::splat(22.0),
                label,
                on,
                EgKeyStyle::Toggle,
            )
        })
        .help(title, body)
        .clicked()
    };
    let mut muted = track.muted;
    if btn(
        "M",
        163.0,
        muted,
        "MUTE",
        "silence this track. its clips stay in place.",
    ) {
        if !frame.mute_locked {
            muted = !muted;
        }
        actions.mute_click = Some(track.id);
        actions.changed_tracks.push(track.id);
    }
    if btn(
        "S",
        189.0,
        track.solo,
        "SOLO",
        "solo this channel. ctrl-click adds or removes it from the solo set.",
    ) {
        actions.solo_click = Some((track.id, ui.input(|input| input.modifiers.ctrl)));
        actions.changed_tracks.push(track.id);
    }
    // Two Rusty knobs, volume and pan: drag, Shift-drag for
    // fine, the mouse wheel, double-click resets. Each knob
    // has its label and value beside it in one 88 px cell.
    let knob_cell = |ui: &mut egui::Ui,
                     x: f32,
                     id: egui::Id,
                     normal: &mut f32,
                     color: Color32,
                     bipolar: bool| {
        ui.put(
            Rect::from_min_size(
                Pos2::new(row_rect.left() + x, row_y + 36.0),
                Vec2::splat(34.0),
            ),
            |ui: &mut egui::Ui| {
                ui.push_id(id, |ui| {
                    if bipolar {
                        eg_knob_bipolar(ui, normal, 28.0, color)
                    } else {
                        eg_knob_wired(ui, normal, 28.0, false, color)
                    }
                })
                .inner
            },
        )
    };
    let mut volume = track.volume;
    let mut volume_normal = (track.volume / 1.5).clamp(0.0, 1.0);
    let volume_response = knob_cell(
        ui,
        8.0,
        egui::Id::new(("head-vol", track.id)),
        &mut volume_normal,
        EG_EMBER,
        false,
    )
    .help(
        "VOLUME",
        format!(
            "track level, now {:.0}%. 100% is unity gain. wheel or drag; double-click resets.",
            track.volume * 100.0
        ),
    );
    let volume_changed = if volume_response.double_clicked() {
        volume = 1.0;
        true
    } else if volume_response.changed() {
        volume = volume_normal * 1.5;
        true
    } else {
        false
    };
    if volume_changed {
        actions.changed_tracks.push(track.id);
        actions
            .automation_changes
            .push((track.id, AutomationTarget::Volume, volume));
    }
    painter.text(
        Pos2::new(row_rect.left() + 46.0, row_y + 46.0),
        egui::Align2::LEFT_CENTER,
        "VOL",
        eg_mono(9.0),
        if volume_response.hovered() {
            EG_COBALT
        } else {
            EG_ASH
        },
    );
    painter.text(
        Pos2::new(row_rect.left() + 46.0, row_y + 61.0),
        egui::Align2::LEFT_CENTER,
        format!("{:.0}%", volume * 100.0),
        eg_mono(11.0),
        EG_BONE,
    );
    let mut pan = track.pan;
    let mut pan_normal = ((track.pan + 1.0) * 0.5).clamp(0.0, 1.0);
    let pan_response = knob_cell(
        ui,
        100.0,
        egui::Id::new(("head-pan", track.id)),
        &mut pan_normal,
        EG_COBALT,
        true,
    )
    .help(
        "PAN",
        "place the track between the left and right speakers. wheel or drag; double-click centres.",
    );
    let pan_changed = if pan_response.double_clicked() {
        pan = 0.0;
        true
    } else if pan_response.changed() {
        pan = pan_normal * 2.0 - 1.0;
        true
    } else {
        false
    };
    if pan_changed {
        actions.changed_tracks.push(track.id);
        actions
            .automation_changes
            .push((track.id, AutomationTarget::Pan, pan));
    }
    painter.text(
        Pos2::new(row_rect.left() + 138.0, row_y + 46.0),
        egui::Align2::LEFT_CENTER,
        "PAN",
        eg_mono(9.0),
        if pan_response.hovered() {
            EG_COBALT
        } else {
            EG_ASH
        },
    );
    painter.text(
        Pos2::new(row_rect.left() + 138.0, row_y + 61.0),
        egui::Align2::LEFT_CENTER,
        if pan.abs() < 0.02 {
            "C".into()
        } else if pan < 0.0 {
            format!("L{:.0}", pan.abs() * 100.0)
        } else {
            format!("R{:.0}", pan * 100.0)
        },
        eg_mono(11.0),
        EG_BONE,
    );
    // Real post-fader level of this track's graph nodes.
    let meter_rect = Rect::from_min_max(
        Pos2::new(head_rect.right() - 10.0, row_y + 36.0),
        Pos2::new(head_rect.right() - 6.0, row_y + row_h - 8.0),
    );
    eg_segment_meter(painter, meter_rect, frame.meters.track(track.id), 12, true);
    help_at(
        ui,
        meter_rect.expand2(Vec2::new(3.0, 0.0)),
        "TRACK METER",
        "level of this track after its fader.",
    );
    let picker = Rect::from_min_size(
        row_rect.min + Vec2::new(12.0, row_h - 21.0),
        Vec2::new(145.0, 18.0),
    );
    if !recording {
        ui.scope_builder(
            egui::UiBuilder::new()
                .id_salt(("automation-picker", track.id))
                .max_rect(picker),
            |ui| {
                if let Some(target) =
                    automation_track_picker(ui, track, frame.automation_returns, |index| {
                        let runtime = running_insert(
                            frame.live_plugin_runtimes,
                            frame.live_plugin_controls,
                            track.id,
                            track.live_inserts.get(index)?,
                        )?;
                        (!runtime.bridge.is_finished()).then(|| runtime.control.clone())
                    })
                {
                    actions.automation_target = Some((track.id, target));
                }
            },
        );
    }
    let active_take = active_take(frame, track.id);
    if track.kind == TrackKind::Audio {
        let meter_rect = Rect::from_min_size(
            row_rect.min + Vec2::new(12.0, 77.0),
            Vec2::new(TRACK_HEADER_W - 66.0, 17.0),
        );
        let monitor_rect = Rect::from_min_size(
            Pos2::new(meter_rect.right() + 4.0, meter_rect.top()),
            Vec2::new(36.0, 17.0),
        );
        let on = frame.input_monitors.live(track);
        if ui
            .scope_builder(egui::UiBuilder::new().max_rect(monitor_rect), |ui| {
                input_monitor_key(ui, "arrange-monitor", track, on, monitor_rect.size())
            })
            .inner
        {
            actions.monitor_toggle = Some(track.id);
        }
        paint_input_meter(
            ui,
            meter_rect,
            track.id,
            lane_input_meter(frame.input_meters, track.id),
            active_take.map(|take| take.elapsed.as_str()),
        );
    }
    muted
}

/// The clips on one lane. `muted` is the track's state after its header drew.
#[allow(clippy::too_many_arguments)]
fn draw_row_clips(
    ui: &mut egui::Ui,
    painter: &egui::Painter,
    frame: &RowFrame<'_>,
    state: &mut RowState<'_>,
    row: Row<'_>,
    muted: bool,
    actions: &mut ArrangementActions,
    clip_rects: &mut Vec<(u64, u64, Rect)>,
) {
    let &RowFrame {
        project,
        canvas,
        viewport,
        zoom,
        frames_per_tick,
        recording,
        plain_click,
        move_preview,
        ..
    } = frame;
    let Row {
        track,
        rect: row_rect,
        ..
    } = row;
    let (row_y, row_h) = (row_rect.top(), row.height);
    let (id, kind, parent) = (track.id, track.kind, track.group_id);
    let color = row_color(row);
    let is_clip_selected = |id| {
        frame.selected_clip == Some(id)
            || (frame.arrangement_selection.last().copied() == frame.selected_clip
                && frame.arrangement_selection.contains(&id))
    };
    for clip in &track.clips {
        let start = clip.start.ticks() as f32 / PPQ as f32;
        let duration = clip.duration.ticks() as f32 / PPQ as f32;
        let start_x = canvas.left() + TRACK_HEADER_W + start * zoom;
        let full_width = (duration * zoom).max(14.0);
        let is_selected = is_clip_selected(clip.id);
        let preview_delta = if is_selected { move_preview } else { 0.0 };
        let trim_preview = state.arrange_drag.trim_preview_for(clip.id);
        let (preview_left, shown_width) =
            clip_preview_bounds(start_x, full_width, preview_delta, trim_preview, 14.0);
        let x = preview_left.max(canvas.left() + TRACK_HEADER_W);
        let clip_rect = Rect::from_min_size(
            Pos2::new(x, row_y + 6.0),
            Vec2::new(shown_width, row_h - 12.0),
        );
        clip_rects.push((track.id, clip.id, clip_rect));
        // Off-screen clips are neither painted nor given
        // widgets: 4,000 clips cost what the visible ones cost.
        // A selected or dragged clip keeps its widget so a
        // drag that leaves the view still ends normally.
        if !is_selected
            && !ui.is_rect_visible(clip_rect)
            && !ui
                .ctx()
                .is_being_dragged(egui::Id::new(("slate-clip", clip.id)))
        {
            continue;
        }
        // Content is anchored to the timeline: a move drags it
        // along, an edge drag only changes the visible window.
        let content_x = if trim_preview.is_some() {
            start_x
        } else {
            start_x + preview_delta
        };
        // Ember/Grid clip: dark body tinted by the track colour
        // (or the clip's own override), a solid header band,
        // black mono name, hairline edge.
        let clip_color = clip.color.map(eg_timeline_color).unwrap_or(color);
        let tone = if muted {
            EG_SMOKE
        } else if is_selected {
            EG_EMBER
        } else {
            clip_color
        };
        let ink = if muted { EG_ASH } else { tone };
        painter.rect_filled(clip_rect, 2.0, eg_shade(tone, 0.13));
        painter.rect_stroke(
            clip_rect,
            2.0,
            Stroke::new(
                1.0_f32,
                tone.gamma_multiply(if is_selected { 0.9 } else { 0.45 }),
            ),
            egui::StrokeKind::Inside,
        );
        let band = Rect::from_min_size(clip_rect.min, Vec2::new(clip_rect.width(), 14.0));
        painter.rect_filled(
            band,
            egui::CornerRadius {
                nw: 2,
                ne: 2,
                sw: 0,
                se: 0,
            },
            if is_selected {
                tone
            } else {
                tone.gamma_multiply(0.9)
            },
        );
        if muted {
            eg_hatch(
                painter,
                Rect::from_min_max(band.left_bottom(), clip_rect.max),
                7.0,
                Color32::from_white_alpha(14),
            );
        }
        let clip_title = match &clip.kind {
            ClipKind::Audio(a) => a
                .source
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .to_string(),
            ClipKind::Midi(_) => track.name.clone(),
        };
        painter
            .with_clip_rect(band.intersect(painter.clip_rect()))
            .text(
                band.left_center() + Vec2::new(6.0, 0.5),
                egui::Align2::LEFT_CENTER,
                clip_title.to_uppercase(),
                eg_mono(9.5),
                EG_VOID,
            );
        let warp_note = match &clip.kind {
            ClipKind::Audio(a) if warp_unavailable(frame.media, a) => {
                Some("warp not available for this clip".to_string())
            }
            _ => None,
        };
        let clip_tag = match &clip.kind {
            ClipKind::Audio(a) => audio_clip_tag(a),
            ClipKind::Midi(_) => None,
        };
        let tag = [clip_tag, warp_note]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join("  ");
        if !tag.is_empty() {
            painter
                .with_clip_rect(band.intersect(painter.clip_rect()))
                .text(
                    band.right_center() - Vec2::new(6.0, -0.5),
                    egui::Align2::RIGHT_CENTER,
                    tag,
                    eg_mono(9.0),
                    EG_VOID,
                );
        }
        match &clip.kind {
            ClipKind::Audio(a) => {
                if let Some(audio) = frame.media.get(&a.source) {
                    let middle_y = clip_rect.center().y + 9.0;
                    let usable_h = clip_rect.height() * 0.28;
                    let frames_per_pixel =
                        frames_per_tick * PPQ as f64 / f64::from(zoom.max(f32::EPSILON));
                    let length_frames = (clip.duration.ticks() as f64 * frames_per_tick)
                        .round()
                        .max(1.0) as u64;
                    let f_in = u64::from(a.fade_in_ms) * u64::from(frame.sample_rate) / 1000;
                    let f_out = u64::from(a.fade_out_ms) * u64::from(frame.sample_rate) / 1000;
                    let columns = arrangement_waveform_columns(
                        audio,
                        clip,
                        a,
                        &project.tempo_map,
                        frame.sample_rate,
                        frames_per_tick,
                        clip_rect.left()..clip_rect.right(),
                        painter.clip_rect().left()..painter.clip_rect().right(),
                        WaveformViewport {
                            visible: 0.0..0.0,
                            clip_x: content_x,
                            frames_per_pixel,
                            length_frames,
                        },
                    );
                    for (sample_x, source_peak) in columns {
                        // Fades follow the committed clip until the trim is released.
                        let relative =
                            (f64::from(sample_x - content_x) * frames_per_pixel).floor() as i64;
                        let fade = if (0..length_frames as i64).contains(&relative) {
                            let relative = relative as u64;
                            let fade_in = if f_in == 0 {
                                1.0
                            } else {
                                (relative as f32 / f_in as f32).min(1.0)
                            };
                            let fade_out = if f_out == 0 {
                                1.0
                            } else {
                                (length_frames.saturating_sub(relative) as f32 / f_out as f32)
                                    .min(1.0)
                            };
                            fade_in.min(fade_out)
                        } else {
                            1.0
                        };
                        let amp = (source_peak.min(1.0) * a.gain * fade).min(1.0);
                        painter.line_segment(
                            [
                                Pos2::new(sample_x, middle_y - amp * usable_h),
                                Pos2::new(sample_x, middle_y + amp * usable_h),
                            ],
                            Stroke::new(1.25_f32, ink),
                        );
                    }
                } else {
                    missing_media_body(painter, clip_rect, band.bottom());
                }
            }
            ClipKind::Midi(midi) => {
                // The window the (possibly previewed) clip shows,
                // so notes appear and vanish live during a trim.
                let (window_lo, window_hi) = clip_preview_tick_window(
                    clip.duration.ticks(),
                    trim_preview.is_some(),
                    content_x,
                    preview_left,
                    shown_width,
                    zoom,
                );
                let clip_painter = painter.with_clip_rect(clip_rect);
                for note in &midi.notes {
                    if note.muted {
                        continue;
                    }
                    // Like playback: a note shows when it starts
                    // inside the window, cut at the window end.
                    let begin = note.start.ticks();
                    if !(window_lo..window_hi).contains(&begin) {
                        continue;
                    }
                    let end = begin.saturating_add(note.duration.ticks()).min(window_hi);
                    let rel_x = begin as f32 / PPQ as f32 * zoom;
                    let note_w = ((end - begin) as f32 / PPQ as f32 * zoom).max(2.0);
                    let note_y = (88.0 - note.pitch as f32).clamp(0.0, 38.0) * 0.55;
                    let note_rect = Rect::from_min_size(
                        Pos2::new(content_x + rel_x, row_y + 26.0 + note_y),
                        Vec2::new(note_w.min(clip_rect.width()), 3.0),
                    );
                    clip_painter.rect_filled(note_rect, 0.0, ink);
                }
            }
        }
        painter.rect_stroke(
            clip_rect,
            2.0,
            Stroke::new(1.0_f32, EG_LINE2),
            egui::StrokeKind::Inside,
        );
        if is_selected {
            eg_crop_marks(painter, clip_rect, EG_EMBER);
        }
        let response = ui
            .interact(
                clip_rect,
                egui::Id::new(("slate-clip", clip.id)),
                Sense::click_and_drag(),
            )
            .help(
                if matches!(clip.kind, ClipKind::Midi(_)) {
                    "MIDI CLIP"
                } else {
                    "AUDIO CLIP"
                },
                if recording {
                    "click selects, drag moves. no seeking while recording."
                } else {
                    "click selects and seeks. drag moves. right-click: actions."
                },
            );
        let pointer = response.interact_pointer_pos();
        let edge_width = (clip_rect.width() / 3.0).min(12.0);
        for edge in [
            Rect::from_min_max(
                clip_rect.min,
                Pos2::new(clip_rect.left() + edge_width, clip_rect.bottom()),
            ),
            Rect::from_min_max(
                Pos2::new(clip_rect.right() - edge_width, clip_rect.top()),
                clip_rect.max,
            ),
        ] {
            help_at(
                ui,
                edge,
                "CLIP EDGE",
                "drag to trim or extend. content stays in place; trimmed parts come back when you drag out again.",
            );
        }
        if response.hover_pos().is_some_and(|pos| {
            (pos.x - clip_rect.left())
                .abs()
                .min((pos.x - clip_rect.right()).abs())
                <= edge_width
        }) {
            ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
        }
        if response.clicked() {
            actions.clip_click = Some((track.id, clip.id, ui.input(|input| input.modifiers.shift)));
            // egui resolves clicked on release and rejects a drag.
            // Trim edges remain selection-only, even without movement.
            if plain_click
                && let Some(pos) = pointer
                && pos.x > clip_rect.left() + edge_width
                && pos.x < clip_rect.right() - edge_width
                && ui
                    .input(|input| input.pointer.press_origin())
                    .is_none_or(|press| {
                        press.x > clip_rect.left() + edge_width
                            && press.x < clip_rect.right() - edge_width
                    })
            {
                actions.seek_to = Some(timeline_seek_frame(
                    pos.x,
                    canvas.left(),
                    zoom,
                    &project.tempo_map,
                    frame.sample_rate,
                ));
            }
        }
        if response.drag_started_by(egui::PointerButton::Primary) {
            // `interact_pointer_pos` is the current drag position.
            // Reconstruct the press position, not an intermediate position.
            if let Some(pos) = pointer {
                let delta = response.total_drag_delta().map_or(0.0, |d| d.x);
                let press_x = pos.x - delta;
                let snap = EditGestureSnap {
                    grid: frame.grid,
                    enabled: frame.snap,
                    px_per_quarter: zoom,
                    scroll_x: viewport.min.x,
                    time_origin_x: canvas.left() + TRACK_HEADER_W,
                };
                let dl = (press_x - clip_rect.left()).abs();
                let dr = (press_x - clip_rect.right()).abs();
                let edge = (dl.min(dr) <= edge_width).then_some({
                    if dl <= dr {
                        ClipTrimEdge::Left
                    } else {
                        ClipTrimEdge::Right
                    }
                });
                state.arrange_drag.start_clip(press_x, snap, edge);
            }
            actions.drag_selection = Some((
                track.id,
                clip.id,
                state.arrange_drag.resize_edge().is_none() && is_selected,
            ));
        }
        if response.dragged_by(egui::PointerButton::Primary) {
            let delta = response.total_drag_delta().map_or(0.0, |d| d.x);
            state.arrange_drag.drag_clip(clip.id, delta);
        }
        if response.drag_stopped_by(egui::PointerButton::Primary) {
            match state
                .arrange_drag
                .release_clip(clip.id, pointer.map(|pos| pos.x))
            {
                ClipRelease::Trim(trim) => actions.drop_trim = trim,
                ClipRelease::Move(moved) => actions.drop_move = moved,
            }
        }
        if response.secondary_clicked() {
            actions.menu_open = Some((track.id, Some(clip.id)));
        }
        // The clip itself covers most of the lane. Give it
        // the same track menu without swallowing left drags.
        let several = several_with(frame.several_clips, clip.id);
        let (what, who) = menu_subject("clip", &track.name, several);
        eg_context_menu(&response, what, &who, |ui| {
            clip_context_menu(
                ui,
                ClipMenuTarget {
                    track: id,
                    clip: clip.id,
                    name: &track.name,
                    several,
                    kind,
                    parent,
                    can_split: true,
                    can_paste_channel: frame.can_paste,
                    audio_reversed: audio_reversed(&clip.kind),
                    color: clip.color,
                    crossfade_curve: match &clip.kind {
                        ClipKind::Audio(audio) => Some(audio.crossfade_curve),
                        ClipKind::Midi(_) => None,
                    },
                    session: false,
                },
                frame.groups,
                &mut actions.track_action,
                &mut actions.clip_action,
            );
            grid_menu(ui, frame.grid, frame.snap, &mut actions.grid_choice);
        });
    }
}

/// The hint on an empty MIDI lane and the take being recorded.
fn draw_row_hint_and_take(painter: &egui::Painter, frame: &RowFrame<'_>, row: Row<'_>) {
    let &RowFrame {
        canvas,
        zoom,
        seconds_per_beat,
        recording,
        ..
    } = frame;
    let Row {
        track,
        rect: row_rect,
        ..
    } = row;
    let (row_y, row_h) = (row_rect.top(), row.height);
    let active_take = active_take(frame, track.id);
    if track.kind == TrackKind::Midi && track.clips.is_empty() && !recording {
        let lane_clip = Rect::from_min_max(
            Pos2::new(canvas.left() + TRACK_HEADER_W, row_y),
            Pos2::new(canvas.right(), row_y + row_h),
        )
        .intersect(painter.clip_rect());
        if lane_clip.width() > 220.0 {
            painter.with_clip_rect(lane_clip).text(
                Pos2::new(lane_clip.left() + 10.0, row_y + row_h * 0.5),
                egui::Align2::LEFT_CENTER,
                "double-click, drag or right-click to add a midi clip",
                eg_mono(9.0),
                EG_ASH,
            );
        }
    }
    if let Some(take) = active_take {
        let pixels_per_frame = zoom / (seconds_per_beat * f64::from(frame.sample_rate)) as f32;
        let x = (canvas.left() + TRACK_HEADER_W) + take.start_frame as f32 * pixels_per_frame;
        let preview = Rect::from_min_size(
            Pos2::new(x, row_y + 6.0),
            Vec2::new(
                (take.frames as f32 * pixels_per_frame).max(2.0),
                row_h - 12.0,
            ),
        );
        if painter.clip_rect().intersects(preview) {
            painter.rect_filled(preview, 6.0, RECORDING_FILL);
            painter.rect_stroke(
                preview,
                6.0,
                Stroke::new(1.0_f32, RECORDING_RED),
                egui::StrokeKind::Inside,
            );
            paint_recording_waveform(painter, preview, take, pixels_per_frame);
        }
    }
}

fn row_color(row: Row<'_>) -> Color32 {
    if row.track.frozen.is_some() {
        EG_BONE
    } else {
        eg_track_color_of(row.track, row.index)
    }
}

fn active_take<'a>(frame: &RowFrame<'a>, track: u64) -> Option<&'a RecordingTrackDisplay> {
    frame.takes.iter().find(|take| take.track_id == track)
}

/// Crossfades between overlapping audio clips on each track.
pub(super) fn draw_crossfades(
    ui: &mut egui::Ui,
    painter: &egui::Painter,
    frame: &RowFrame<'_>,
    arrange_drag: &mut ArrangeDrag,
    row_spans: &[(u64, f32, f32)],
    actions: &mut ArrangementActions,
) {
    let &RowFrame {
        project,
        canvas,
        zoom,
        frames_per_tick,
        visible_tracks,
        ..
    } = frame;
    let mut crossfades: Vec<CrossfadeDraw> = Vec::new();
    for &(track_idx, _) in visible_tracks {
        let track = &project.tracks[track_idx];
        let Some((_, row_top, _)) = row_spans.iter().find(|(id, _, _)| *id == track.id).copied()
        else {
            continue;
        };
        let top = row_top + 9.0;
        let bottom = row_top + arrangement_track_height(track) - 9.0;
        let mut audio: Vec<_> = track
            .clips
            .iter()
            .filter(|clip| matches!(clip.kind, ClipKind::Audio(_)))
            .collect();
        audio.sort_by_key(|clip| clip.start.ticks());
        for pair in audio.windows(2) {
            let (first, second) = (pair[0], pair[1]);
            let first_end = first.start.ticks() + first.duration.ticks();
            let second_end = second.start.ticks() + second.duration.ticks();
            let overlap_end = first_end.min(second_end);
            let overlap = overlap_end - second.start.ticks();
            if overlap <= 0 {
                continue;
            }
            let ClipKind::Audio(audio) = &second.kind else {
                continue;
            };
            let fade_ms = audio.crossfade_in_ms;
            let fade_ticks = match fade_ms {
                None | Some(0) => overlap,
                Some(ms) => ((f64::from(ms) / 1000.0 * f64::from(frame.sample_rate)
                    / frames_per_tick)
                    .round() as i64)
                    .clamp(1, overlap),
            };
            let lanes_x = canvas.left() + TRACK_HEADER_W;
            let x0 = lanes_x + second.start.ticks() as f32 / PPQ as f32 * zoom;
            let x1 = lanes_x + overlap_end as f32 / PPQ as f32 * zoom;
            let handle = x1 - fade_ticks as f32 / PPQ as f32 * zoom;
            crossfades.push((second.id, x0, x1, handle, top, bottom, overlap, fade_ms));
        }
    }
    for (clip_id, x0, x1, handle, top, bottom, overlap, fade_ms) in &crossfades {
        let enabled = fade_ms.is_some();
        let stroke = Stroke::new(
            1.0_f32,
            Color32::from_rgba_unmultiplied(255, 143, 82, if enabled { 150 } else { 55 }),
        );
        painter.line_segment([Pos2::new(*x0, *top), Pos2::new(*x1, *bottom)], stroke);
        painter.line_segment([Pos2::new(*x0, *bottom), Pos2::new(*x1, *top)], stroke);
        painter.line_segment(
            [Pos2::new(*handle, *top), Pos2::new(*handle, *bottom)],
            Stroke::new(1.5_f32, if enabled { EG_EMBER } else { EG_SMOKE }),
        );
        painter.circle_filled(
            Pos2::new(*handle, (*top + *bottom) / 2.0),
            3.5,
            if enabled { EG_EMBER } else { EG_SMOKE },
        );
        let handle_rect = Rect::from_center_size(
            Pos2::new(*handle, (*top + *bottom) / 2.0),
            Vec2::new(14.0, 22.0),
        );
        let response = ui
            .interact(
                handle_rect,
                egui::Id::new(("arrangement_crossfade", *clip_id)),
                Sense::drag(),
            )
            .on_hover_cursor(egui::CursorIcon::ResizeHorizontal)
            .help(
                "CROSSFADE",
                "drag to set or change the crossfade length. it ends at the overlap's end.",
            );
        if response.drag_started_by(egui::PointerButton::Primary) {
            arrange_drag.start_crossfade(*clip_id);
        }
        if response.dragged_by(egui::PointerButton::Primary)
            && let Some(pos) = response.interact_pointer_pos()
        {
            let ticks = ((*x1 - pos.x) / zoom * PPQ as f32)
                .round()
                .clamp(0.0, *overlap as f32) as i64;
            let ms = if ticks >= *overlap {
                Some(0)
            } else {
                Some(
                    (ticks as f64 * frames_per_tick / f64::from(frame.sample_rate) * 1000.0)
                        .round()
                        .max(1.0) as u32,
                )
            };
            actions.crossfade_edit = Some((*clip_id, ms));
        }
        if response.drag_stopped_by(egui::PointerButton::Primary) {
            arrange_drag.end_crossfade();
            actions.crossfade_commit = true;
        }
    }
}

/// Automation and take lanes: a track's sit under its clip row, the master's
/// below all tracks.
pub(super) fn draw_under_lanes(
    ui: &mut egui::Ui,
    painter: &egui::Painter,
    frame: &RowFrame<'_>,
    automation_drag: &mut Option<(u64, usize, usize)>,
    actions: &mut ArrangementActions,
) {
    let &RowFrame {
        project,
        canvas,
        zoom,
        timeline_height,
        track_height,
        visible_tracks,
        lane_labels,
        reveal_lane,
        play_tick,
        ..
    } = frame;
    let mut lane_y = canvas.top() + timeline_height;
    let master_index = project.tracks.len();
    let owners = visible_tracks
        .iter()
        .map(|&(index, _)| {
            let track = &project.tracks[index];
            (
                track.id,
                arrangement_track_height(track),
                track.automation.as_slice(),
                index,
            )
        })
        .chain(std::iter::once((
            MASTER_CHANNEL_KEY,
            TRACK_ROW_H + (track_height.max(TRACK_ROW_H) - track_height),
            project.master.automation.as_slice(),
            master_index,
        )));
    for (owner, row_height, lanes, index) in owners {
        lane_y += row_height;
        for (lane_index, (lane, (label, parameter))) in
            lanes.iter().zip(&lane_labels[index]).enumerate()
        {
            let rect = Rect::from_min_size(
                Pos2::new(canvas.left(), lane_y),
                Vec2::new(canvas.width(), AUTOMATION_LANE_H),
            );
            lane_y += AUTOMATION_LANE_H;
            if reveal_lane == Some((owner, lane.target)) {
                let x = ui.clip_rect().center().x;
                ui.scroll_to_rect(
                    Rect::from_min_max(Pos2::new(x, rect.top()), Pos2::new(x, rect.bottom())),
                    None,
                );
            }
            if !ui.is_rect_visible(rect) {
                continue;
            }
            let selected_points: Vec<usize> = frame
                .automation_selected
                .iter()
                .filter(|(owner_id, lane_id, _)| *owner_id == owner && *lane_id == lane_index)
                .map(|(_, _, point)| *point)
                .collect();
            if let Some(edit) = automation_lane_ui(
                ui,
                painter,
                owner,
                lane,
                label,
                lane_index,
                rect,
                canvas.left() + TRACK_HEADER_W,
                zoom,
                frame.snap,
                automation_drag,
                *parameter,
                &selected_points,
                play_tick,
            ) {
                actions.automation_edit = Some(edit);
            }
        }
        // Loop-recorded take lanes follow the automation lanes.
        if index < master_index {
            let (tempo_map, rate) = (&project.tempo_map, frame.sample_rate);
            let tick_to_frame = |tick: i64| {
                tempo_map
                    .sample_frame_at(MusicalTime::from_ticks(tick.max(0)), rate)
                    .unwrap_or(0)
            };
            let (signature, meters, grid, snap) = (
                project.time_signature,
                &project.meter_changes,
                frame.grid,
                frame.snap,
            );
            let snap = |tick| snap_timeline_tick(signature, meters, grid, snap, tick);
            let geometry = TakeLaneGeometry {
                left: canvas.left(),
                right: canvas.right(),
                zoom,
                tick_to_frame: &tick_to_frame,
                snap: &snap,
            };
            if let Some((take, start, end)) = take_lanes_ui(
                ui,
                painter,
                &project.tracks[index],
                frame.media,
                &geometry,
                &mut lane_y,
            ) {
                actions.take_comp = Some((owner, take, start, end));
            }
        }
    }
}

/// The track move rule, the rubber band and the MIDI clip being drawn.
pub(super) fn draw_lane_gestures(
    ui: &mut egui::Ui,
    painter: &egui::Painter,
    frame: &RowFrame<'_>,
    gesture: Option<&ArrangeGesture>,
    status: &mut String,
    places: &RowPlaces,
    actions: &mut ArrangementActions,
) {
    let &RowFrame {
        project,
        canvas,
        timeline_height,
        visible_tracks,
        recording,
        midi_drag_identity,
        next_id,
        history_revision,
        read_only,
        ..
    } = frame;
    let RowPlaces {
        row_spans,
        clip_rects,
        ..
    } = places;
    let pointer = ui.input(|input| input.pointer.latest_pos());
    let released = ui.input(|input| input.pointer.primary_released());
    match (gesture, pointer) {
        (Some(ArrangeGesture::MoveTracks(ids)), Some(pos)) if !row_spans.is_empty() => {
            let index = track_insertion_index(row_spans, pos.y);
            let y = if index == 0 {
                row_spans[0].1
            } else {
                row_spans[index - 1].2
            };
            painter.line_segment(
                [Pos2::new(canvas.left(), y), Pos2::new(canvas.right(), y)],
                Stroke::new(2.0_f32, EG_EMBER),
            );
            if released {
                let insert_before = visible_tracks
                    .get(index)
                    .map_or(project.tracks.len(), |&(track_index, _)| track_index);
                actions.gesture_done = Some(GestureDone::Move(ids.clone(), insert_before));
            }
        }
        (Some(ArrangeGesture::Band(origin)), Some(pos)) => {
            let band = Rect::from_two_pos(*origin, pos);
            painter.rect_filled(band, 0.0, EG_EMBER.gamma_multiply(0.08));
            painter.rect_stroke(
                band,
                0.0,
                Stroke::new(1.0_f32, EG_EMBER),
                egui::StrokeKind::Inside,
            );
            if released {
                let clips = clip_rects
                    .iter()
                    .filter(|(_, _, rect)| rect.intersects(band))
                    .map(|(track, clip, _)| (*track, *clip))
                    .collect();
                actions.gesture_done = Some(GestureDone::Band(
                    tracks_in_band(row_spans, band.top(), band.bottom()),
                    clips,
                ));
            }
        }
        _ => {}
    }
    // Empty MIDI lane drag: create a custom-length clip, or fall
    // back to the marquee once the pointer leaves the origin row.
    if let Some(mut drag) = midi_lane_drag_state(ui.ctx()) {
        let pointer_now = ui.input(|input| input.pointer.latest_pos());
        let primary_down = ui.input(|input| input.pointer.primary_down());
        let escape_now = ui.input(|input| input.key_pressed(egui::Key::Escape));
        let stale = midi_lane_drag_token(
            midi_drag_identity,
            &project.name,
            project.time_signature,
            &project.meter_changes,
            next_id,
            history_revision,
            &project.tracks,
            drag.track,
        ) != drag.project_token;
        if stale || escape_now || pointer_now.is_none() || (!primary_down && !released) {
            clear_midi_lane_drag_state(ui.ctx());
            if escape_now {
                ui.ctx().stop_dragging();
                *status = "clip creation canceled".into();
            }
        } else if let Some(pointer_now) = pointer_now {
            let stored_h = (drag.lane_bottom - drag.lane_top).max(1.0);
            let (row_top, row_h) = row_spans
                .iter()
                .find(|(id, _, _)| *id == drag.track)
                .map(|(_, top, _)| (*top, stored_h))
                .unwrap_or((drag.lane_top, stored_h));
            if drag.band_fallback || pointer_now.y < row_top || pointer_now.y > row_top + row_h {
                drag.band_fallback = true;
                let band = Rect::from_two_pos(drag.origin, pointer_now);
                painter.rect_filled(band, 0.0, EG_EMBER.gamma_multiply(0.08));
                painter.rect_stroke(
                    band,
                    0.0,
                    Stroke::new(1.0_f32, EG_EMBER),
                    egui::StrokeKind::Inside,
                );
                if released {
                    let clips = clip_rects
                        .iter()
                        .filter(|(_, _, rect)| rect.intersects(band))
                        .map(|(track, clip, _)| (*track, *clip))
                        .collect();
                    actions.gesture_done = Some(GestureDone::Band(
                        tracks_in_band(row_spans, band.top(), band.bottom()),
                        clips,
                    ));
                    clear_midi_lane_drag_state(ui.ctx());
                } else {
                    store_midi_lane_drag_state(ui.ctx(), drag);
                }
            } else {
                let (start, end) = midi_lane_drag_range(&drag, pointer_now.x);
                let problem = midi_lane_span_problem_for(
                    &project.tracks,
                    project.time_signature,
                    &project.meter_changes,
                    read_only,
                    recording,
                    next_id,
                    drag.track,
                    start,
                    end,
                );
                let label = midi_clip_range_label(&drag.meters, drag.signature, start, end);
                let lanes_left = canvas.left() + TRACK_HEADER_W;
                let lane_clip = Rect::from_min_max(
                    Pos2::new(lanes_left, canvas.top() + timeline_height),
                    Pos2::new(canvas.right(), canvas.bottom()),
                )
                .intersect(ui.clip_rect());
                paint_midi_lane_drag_preview(
                    painter,
                    lanes_left,
                    row_top,
                    row_h,
                    drag.snap.px_per_quarter,
                    lane_clip,
                    start,
                    end,
                    &label,
                    problem.is_none(),
                );
                if released {
                    actions.midi_clip_span_request = Some((drag.track, start, end));
                    clear_midi_lane_drag_state(ui.ctx());
                } else {
                    store_midi_lane_drag_state(ui.ctx(), drag);
                }
            }
        }
    }
}

#[cfg(test)]
#[path = "studio_arrange_row_tests.rs"]
mod tests;
