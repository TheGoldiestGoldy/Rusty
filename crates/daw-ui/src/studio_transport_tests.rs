// SPDX-License-Identifier: GPL-3.0-or-later
// UX19-01 transport layout diagnostics and regressions.

use super::*;

const WIDTHS: [f32; 13] = [
    980.0, 1280.0, 1459.0, 1460.0, 1485.0, 1486.0, 1499.0, 1500.0, 1639.0, 1640.0, 1665.0, 1666.0,
    1920.0,
];
const SCALES: [f32; 4] = [1.0, 1.25, 1.5, 2.0];
const HIT_WIDTHS: [f32; 4] = [980.0, 1486.0, 1666.0, 1920.0];

struct TransportHarness {
    ctx: egui::Context,
    studio: Studio,
    width: f32,
    ppp: f32,
    time: f64,
}

impl TransportHarness {
    fn new(view: View, width: f32, ppp: f32) -> Self {
        let ctx = eg_test_context();
        install_midnight_ember_theme(&ctx);
        // Set the initial scale before the first frame. A queued zoom change
        // rescales egui's default 10,000-point viewport on that frame.
        ctx.options_mut(|options| options.zoom_factor = ppp);
        let mut studio = Studio::with_project(48_000, Studio::empty_project());
        studio.view = view;
        let mut harness = Self {
            ctx,
            studio,
            width,
            ppp,
            time: 0.0,
        };
        harness.settle();
        harness
    }

    fn raw(&mut self, events: Vec<egui::Event>) -> egui::FullOutput {
        self.time += 0.016;
        self.ctx.set_pixels_per_point(self.ppp);
        self.ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(
                    Pos2::ZERO,
                    Vec2::new(self.width, 900.0),
                )),
                time: Some(self.time),
                events,
                ..Default::default()
            },
            |ctx| {
                self.studio.begin_hover_help(ctx);
                self.studio.studio_transport(ctx);
                self.studio.finish_hover_help(ctx);
            },
        )
    }

    fn settle(&mut self) -> egui::FullOutput {
        self.raw(vec![]);
        self.raw(vec![])
    }

    fn resize(&mut self, width: f32) -> egui::FullOutput {
        self.width = width;
        self.settle()
    }

    fn set_view(&mut self, view: View) -> egui::FullOutput {
        self.studio.view = view;
        self.settle()
    }

    fn metrics(&self) -> TopBarMetrics {
        self.ctx
            .data(|data| data.get_temp::<TopBarMetrics>(egui::Id::new("ux19_01_transport_metrics")))
            .expect("transport metrics were computed")
    }

    fn layout(&self) -> TransportBlockLayout {
        self.ctx
            .data(|data| {
                data.get_temp::<TransportBlockLayout>(egui::Id::new("ux19_01_transport_layout"))
            })
            .expect("transport block layout was painted")
    }

    fn ids(&self) -> Vec<(TransportKeyId, egui::Id)> {
        self.ctx
            .data(|data| {
                data.get_temp::<Vec<(TransportKeyId, egui::Id)>>(egui::Id::new(
                    "ux19_01_transport_ids",
                ))
            })
            .expect("transport key ids were registered")
    }

    fn click(&mut self, pos: Pos2) {
        // Keep clicks apart in time so egui never treats them as a double click.
        self.time += 0.5;
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        self.raw(vec![egui::Event::PointerMoved(pos), button(true)]);
        self.raw(vec![button(false)]);
    }

    /// A real press frame, a separate release frame and the following
    /// empty frame, returning the state after each frame. A click that
    /// fires on release must not be overwritten by the empty next frame.
    fn press_release_next(&mut self, pos: Pos2) -> [TransportState; 3] {
        self.time += 0.5;
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let _ = self.raw(vec![egui::Event::PointerMoved(pos), button(true)]);
        let after_press = snapshot(&self.studio);
        let _ = self.raw(vec![button(false)]);
        let after_release = snapshot(&self.studio);
        let _ = self.raw(vec![]);
        let after_next = snapshot(&self.studio);
        [after_press, after_release, after_next]
    }

    fn tab(&mut self, shift: bool) {
        self.time += 0.5;
        self.ctx.set_pixels_per_point(self.ppp);
        let modifiers = egui::Modifiers {
            shift,
            ..Default::default()
        };
        let width = self.width;
        let time = self.time;
        let _ = self.ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(width, 900.0))),
                time: Some(time),
                modifiers,
                events: vec![egui::Event::Key {
                    key: egui::Key::Tab,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers,
                }],
                ..Default::default()
            },
            |ctx| self.studio.studio_transport(ctx),
        );
    }

    fn hover_help_at(&mut self, pos: Pos2) -> Option<(String, String)> {
        for index in 0..4 {
            self.time += 0.2 + f64::from(index) * 0.01;
            let _ = self.ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(
                        Pos2::ZERO,
                        Vec2::new(self.width, 900.0),
                    )),
                    time: Some(self.time),
                    events: vec![egui::Event::PointerMoved(pos)],
                    ..Default::default()
                },
                |ctx| {
                    self.studio.begin_hover_help(ctx);
                    self.studio.studio_transport(ctx);
                    self.studio.finish_hover_help(ctx);
                },
            );
        }
        self.studio
            .hover_help
            .current
            .as_ref()
            .map(|help| (help.title.clone(), help.body.clone()))
    }
}

fn text_shapes(output: &egui::FullOutput) -> Vec<(String, Rect)> {
    output
        .shapes
        .iter()
        .filter_map(|clipped| match &clipped.shape {
            egui::epaint::Shape::Text(text) => {
                Some((text.galley.text().to_owned(), text.visual_bounding_rect()))
            }
            _ => None,
        })
        .collect()
}

fn label_rect(output: &egui::FullOutput, label: &str) -> Rect {
    text_shapes(output)
        .into_iter()
        .find(|(text, _)| text == label)
        .unwrap_or_else(|| panic!("missing label {label:?}"))
        .1
}

fn rect_shape(output: &egui::FullOutput, rect: Rect) -> egui::epaint::RectShape {
    output
        .shapes
        .iter()
        .find_map(|clipped| match &clipped.shape {
            egui::epaint::Shape::Rect(shape)
                if (shape.rect.min - rect.min).length() < 0.02
                    && (shape.rect.max - rect.max).length() < 0.02 =>
            {
                Some(shape.clone())
            }
            _ => None,
        })
        .unwrap_or_else(|| panic!("missing painted rect {rect:?}"))
}

fn close(a: f32, b: f32) -> bool {
    (a - b).abs() <= 0.02
}

fn assert_label_fits(cell: Rect, label: Rect, name: &str, context: &str) {
    assert!(
        cell.contains_rect(label),
        "{context}: {name} {label:?} outside {cell:?}"
    );
    assert!(
        label.left() - cell.left() >= 9.0,
        "{context}: {name} left padding {}",
        label.left() - cell.left()
    );
    assert!(
        cell.right() - label.right() >= 9.0,
        "{context}: {name} right padding {}",
        cell.right() - label.right()
    );
    assert!(
        label.top() - cell.top() >= 4.0,
        "{context}: {name} top padding {}",
        label.top() - cell.top()
    );
    assert!(
        cell.bottom() - label.bottom() >= 4.0,
        "{context}: {name} bottom padding {}",
        cell.bottom() - label.bottom()
    );
    // The solid LED sits at right - 7 with radius 2.5; the legend must clear it.
    assert!(
        label.right() <= cell.right() - 9.5 + 0.02,
        "{context}: {name} runs under the LED (label right {} cell right {})",
        label.right(),
        cell.right()
    );
}

fn expected_interaction_order(view: View) -> Vec<TransportKeyId> {
    if matches!(view, View::Arrangement) {
        vec![
            TransportKeyId::Count,
            TransportKeyId::Punch,
            TransportKeyId::Auto,
            TransportKeyId::Click,
        ]
    } else {
        vec![
            TransportKeyId::Count,
            TransportKeyId::Auto,
            TransportKeyId::Punch,
            TransportKeyId::Loop,
            TransportKeyId::Click,
        ]
    }
}

fn assert_layout_geometry(layout: &TransportBlockLayout, view: View, context: &str) {
    assert!(
        close(layout.row_height, 20.0),
        "{context}: row height {}",
        layout.row_height
    );
    assert!(
        close(layout.outer.height(), 40.0),
        "{context}: group height {}",
        layout.outer.height()
    );
    let top = layout.top_row();
    let bottom = layout.bottom_row();
    assert!(
        close(top.bottom(), bottom.top()),
        "{context}: rows do not join"
    );
    assert!(close(top.top(), layout.outer.top()) && close(bottom.bottom(), layout.outer.bottom()));
    // Every cell touches the group boundary or a shared edge, with no gaps.
    match view {
        View::Arrangement => {
            assert!(layout.loop_key.is_none());
            assert!(close(layout.count.left(), layout.outer.left()));
            assert!(close(layout.punch.left(), layout.outer.left()));
            assert!(close(layout.count.right(), layout.auto.left()));
            assert!(close(layout.punch.right(), layout.click.left()));
            assert!(
                close(layout.count.right(), layout.punch.right()),
                "Arrangement shares its column edge"
            );
            assert!(close(layout.auto.right(), layout.outer.right()));
            assert!(close(layout.click.right(), layout.outer.right()));
            assert!(
                close(layout.auto.right(), layout.click.right()),
                "Arrangement outer edges align"
            );
        }
        View::Session => {
            let loop_key = layout.loop_key.expect("Session Loop cell");
            assert!(close(layout.count.left(), layout.outer.left()));
            assert!(close(layout.punch.left(), layout.outer.left()));
            assert!(close(layout.count.right(), layout.auto.left()));
            assert!(close(layout.auto.right(), loop_key.left()));
            assert!(close(loop_key.right(), layout.outer.right()));
            assert!(close(layout.punch.right(), layout.click.left()));
            assert!(close(layout.click.right(), layout.outer.right()));
            assert!(
                close(layout.click.right(), loop_key.right()),
                "Session outer edges align"
            );
        }
    }
    for (id, rect) in layout.cells() {
        let in_top = close(rect.top(), top.top()) && close(rect.bottom(), top.bottom());
        let in_bottom = close(rect.top(), bottom.top()) && close(rect.bottom(), bottom.bottom());
        assert!(
            in_top || in_bottom,
            "{context}: {id:?} {rect:?} is outside the two rows"
        );
        assert!(
            close(rect.left(), layout.outer.left())
                || close(rect.right(), layout.outer.right())
                || layout.cells().iter().any(|(other, r)| *other != id
                    && (close(r.right(), rect.left()) || close(r.left(), rect.right()))),
            "{context}: {id:?} has a free edge"
        );
        assert!(
            rect.width() >= 29.0,
            "{context}: {id:?} too narrow: {}",
            rect.width()
        );
    }
}

fn assert_dividers(output: &egui::FullOutput, layout: &TransportBlockLayout, context: &str) {
    // Use the adjoining cell corners, independent of the painter's row calculations.
    let mut expected = vec![[layout.count.left_bottom(), layout.click.right_top()]];
    if let Some(loop_key) = layout.loop_key {
        expected.extend([
            [layout.auto.left_top(), layout.auto.left_bottom()],
            [loop_key.left_top(), loop_key.left_bottom()],
            [layout.click.left_top(), layout.click.left_bottom()],
        ]);
    } else {
        expected.push([layout.auto.left_top(), layout.click.left_bottom()]);
    }
    let actual: Vec<_> = output
        .shapes
        .iter()
        .filter_map(|clipped| match &clipped.shape {
            egui::epaint::Shape::LineSegment { points, stroke }
                if stroke.color == EG_LINE2
                    && stroke.width == 1.0
                    && points.iter().all(|p| layout.outer.expand(0.5).contains(*p)) =>
            {
                Some(*points)
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        actual.len(),
        expected.len(),
        "{context}: dividers {actual:?}, expected {expected:?}"
    );
    for [start, end] in expected {
        assert!(
            actual.contains(&[start, end]) || actual.contains(&[end, start]),
            "{context}: missing full divider {start:?} to {end:?} in {actual:?}"
        );
    }
}

fn assert_toolbar_bounds(
    harness: &TransportHarness,
    output: &egui::FullOutput,
    layout: &TransportBlockLayout,
    show_split: bool,
    context: &str,
) {
    assert_eq!(
        output.pixels_per_point, harness.ppp,
        "{context}: scale not applied"
    );
    for (key, id) in harness.ids() {
        let response = harness
            .ctx
            .read_response(id)
            .expect("registered transport key");
        assert_eq!(
            response.interact_rect,
            layout.rect(key),
            "{context}: {key:?} hit area"
        );
    }
    let metrics = harness.metrics();
    let painted = |width, height, inside: Pos2| {
        output
            .shapes
            .iter()
            .find_map(|clipped| match &clipped.shape {
                egui::epaint::Shape::Rect(shape)
                    if close(shape.rect.width(), width)
                        && close(shape.rect.height(), height)
                        && shape.rect.contains(inside) =>
                {
                    Some(shape.rect)
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("{context}: missing {width} x {height} face at {inside:?}"))
    };
    let tempo = harness
        .ctx
        .read_response(egui::Id::new("tempo_lcd_bpm"))
        .expect("tempo control");
    let bpm = painted(metrics.tempo_lcd, 46.0, tempo.rect.center());
    assert_eq!(tempo.interact_rect, bpm, "{context}: tempo hit area");
    assert!(eg_dot_matrix_width("300.0", metrics.tempo_pitch) + 10.0 <= bpm.width());
    let tap = painted(
        metrics.transport_key,
        40.0,
        label_rect(output, "TAP").center(),
    );
    let position = painted(
        metrics.position_lcd,
        metrics.position_lcd_height,
        Pos2::new(bpm.left() - metrics.position_lcd * 0.5, bpm.center().y),
    );
    let [bars, clock] = TopBarMetrics::readout_columns(position);
    let readouts = metrics.readouts(position, "001.1.1", "00:00.00");
    for ((origin, pitch), (column, text)) in readouts
        .into_iter()
        .zip([(bars, "001.1.1"), (clock, "00:00.00")])
    {
        let dots = Rect::from_min_size(
            origin,
            Vec2::new(eg_dot_matrix_width(text, pitch), 7.0 * pitch),
        );
        assert!(
            column.shrink(3.0).expand(0.02).contains_rect(dots),
            "{context}: {text} {dots:?} outside {column:?}"
        );
        assert!(
            pitch * output.pixels_per_point >= 1.0,
            "{context}: subpixel {text} pitch"
        );
    }
    let picker = harness
        .ctx
        .read_response(egui::Id::new("time_signature_picker"))
        .expect("time signature picker");
    let picker_face = painted(metrics.signature_block, 38.0, picker.rect.center());
    assert_eq!(
        picker.interact_rect, picker_face,
        "{context}: picker hit area"
    );
    assert!(
        harness.ctx.content_rect().contains_rect(picker_face),
        "{context}: picker outside viewport"
    );
    let (_, picker_label) = text_shapes(output)
        .into_iter()
        .find(|(text, _)| text.replace('\u{2009}', "") == "TIME SIGNATURE")
        .unwrap_or_else(|| panic!("{context}: missing time signature label"));
    assert!(picker_face.contains_rect(picker_label));
    // The optional labels are painted with their split row as their clip rect.
    let signature_row = |label: &str| {
        output
            .shapes
            .iter()
            .find_map(|clipped| match &clipped.shape {
                egui::epaint::Shape::Text(text) if text.galley.text() == label => {
                    Some(clipped.clip_rect)
                }
                _ => None,
            })
    };
    let signature = match (
        show_split,
        signature_row("BEATS/BAR"),
        signature_row("BEAT VALUE"),
    ) {
        (true, Some(beats), Some(value)) => {
            assert!(
                beats.bottom() <= value.top() && value.bottom() <= picker_face.top(),
                "{context}: split rows must be above the picker"
            );
            assert!(
                close(value.left(), picker_face.left())
                    && close(value.right(), picker_face.right())
            );
            beats.union(value).union(picker_face)
        }
        (false, None, None) => picker_face,
        (_, beats, value) => panic!("{context}: unexpected split rows {beats:?} {value:?}"),
    };
    let studio = &harness.studio;
    let mut regions = vec![
        ("transport", layout.outer),
        ("position", position),
        ("tempo", bpm),
        ("tap", tap),
        ("signature", signature),
    ];
    if let Some((_, readout)) = studio.hover_help.slot {
        regions.push(("readout", readout));
    }
    if studio.top_bar_scope_rect.is_positive() {
        regions.push(("scope", studio.top_bar_scope_rect));
    }
    if studio.top_bar_meter_rect.is_positive() {
        regions.push(("meter", studio.top_bar_meter_rect));
    }
    for (name, rect) in &regions {
        assert!(
            rect.left() >= 0.0 && rect.right() <= harness.width,
            "{context}: {name} {rect:?} outside viewport"
        );
    }
    for ((left_name, left), (right_name, right)) in regions.iter().zip(regions.iter().skip(1)) {
        assert!(
            left.right() <= right.left(),
            "{context}: {left_name} {left:?} overlaps or follows {right_name} {right:?}"
        );
    }
    if std::env::var_os("RUSTY_UX19_GEOMETRY_LOG").is_some() {
        println!("{context} toolbar bounds {regions:?}");
    }
}

#[test]
fn transport_block_is_contiguous_and_padded_across_views_widths_and_scales() {
    for (view, show_split) in [
        (View::Arrangement, false),
        (View::Arrangement, true),
        (View::Session, false),
        (View::Session, true),
    ] {
        for ppp in SCALES {
            for width in WIDTHS {
                let mut harness = TransportHarness::new(view, width, ppp);
                harness.studio.project.count_in_bars = 4;
                if show_split {
                    harness.ctx.data_mut(|data| {
                        data.insert_temp(egui::Id::new("show_split_time_signature"), true);
                    });
                }
                let output = harness.settle();
                let layout = harness.layout();
                let context = format!(
                    "{} width={width} ppp={ppp} split signature={show_split}",
                    if matches!(view, View::Arrangement) {
                        "Arrangement"
                    } else {
                        "Session"
                    }
                );
                assert_layout_geometry(&layout, view, &context);
                let metrics = harness.metrics();
                // These probe widths straddle the actual rendered compact breakpoints.
                if width == 1485.0 {
                    assert_eq!(
                        metrics,
                        TopBarMetrics::for_width(1459.0),
                        "just below compact breakpoint"
                    );
                } else if width == 1486.0 {
                    assert_eq!(
                        metrics,
                        TopBarMetrics::for_width(1460.0),
                        "just above narrow breakpoint"
                    );
                } else if width == 1665.0 {
                    assert_eq!(
                        metrics,
                        TopBarMetrics::for_width(1639.0),
                        "just below wide breakpoint"
                    );
                } else if width == 1666.0 {
                    assert_eq!(
                        metrics,
                        TopBarMetrics::for_width(1640.0),
                        "just above compact breakpoint"
                    );
                }
                if matches!(view, View::Arrangement) {
                    let legacy = metrics.count_key + metrics.spacing + metrics.click_key;
                    if legacy >= 125.0 {
                        // Wide Arrangement footprint keeps the existing OLED gap boundary (1864 px).
                        assert!(
                            close(layout.outer.width(), 125.0),
                            "{context}: wide width {}",
                            layout.outer.width()
                        );
                    }
                    assert!(
                        layout.outer.width() >= legacy - 0.02,
                        "{context}: Arrangement shrank below legacy {legacy}: {}",
                        layout.outer.width()
                    );
                    assert!(
                        layout.outer.width() <= 125.0 + 0.02,
                        "{context}: Arrangement footprint grew past the wide footprint: {}",
                        layout.outer.width()
                    );
                } else {
                    let legacy = metrics.count_key
                        + metrics.spacing
                        + metrics.automation_key
                        + metrics.spacing
                        + metrics.click_key;
                    assert!(
                        layout.outer.width() >= legacy - 0.02,
                        "{context}: Session shrank below legacy {legacy}: {}",
                        layout.outer.width()
                    );
                    if legacy >= 158.0 {
                        assert!(
                            close(layout.outer.width(), legacy),
                            "{context}: Session footprint {} vs legacy {legacy}",
                            layout.outer.width()
                        );
                    }
                }
                // Shared outer edges and painted faces tile the whole block.
                let count = rect_shape(&output, layout.count);
                assert_eq!(count.fill, EG_EMBER_LO, "{context}: COUNT 4 is lit");
                assert_eq!(count.corner_radius.nw, EG_KEY_RADIUS);
                assert_eq!(count.corner_radius.ne, 0);
                let auto = rect_shape(&output, layout.auto);
                assert_eq!(auto.fill, EG_CARBON);
                assert_eq!(
                    auto.corner_radius.ne,
                    if matches!(view, View::Arrangement) {
                        EG_KEY_RADIUS
                    } else {
                        0
                    }
                );
                let punch = rect_shape(&output, layout.punch);
                assert_eq!(punch.fill, EG_CARBON);
                assert_eq!(punch.corner_radius.sw, EG_KEY_RADIUS);
                let click = rect_shape(&output, layout.click);
                assert_eq!(click.fill, EG_CARBON);
                assert_eq!(click.corner_radius.se, EG_KEY_RADIUS);
                if let Some(loop_key) = layout.loop_key {
                    let painted = rect_shape(&output, loop_key);
                    assert_eq!(painted.fill, EG_CARBON);
                    assert_eq!(painted.corner_radius.ne, EG_KEY_RADIUS);
                }
                // Complete labels, padding and LED clearance in every cell.
                assert_label_fits(
                    layout.count,
                    label_rect(&output, "COUNT 4"),
                    "COUNT 4",
                    &context,
                );
                assert_label_fits(layout.auto, label_rect(&output, "AUTO"), "AUTO", &context);
                assert_label_fits(
                    layout.punch,
                    label_rect(&output, "PUNCH"),
                    "PUNCH",
                    &context,
                );
                assert_label_fits(
                    layout.click,
                    label_rect(&output, "CLICK"),
                    "CLICK",
                    &context,
                );
                if let Some(loop_key) = layout.loop_key {
                    assert_label_fits(loop_key, label_rect(&output, "⟲"), "Loop", &context);
                }
                assert_dividers(&output, &layout, &context);
                assert_toolbar_bounds(&harness, &output, &layout, show_split, &context);
                // No other top-row label or key overlaps the block.
                let labels = text_shapes(&output);
                for (text, rect) in &labels {
                    if ["COUNT 4", "AUTO", "PUNCH", "CLICK", "⟲"].contains(&text.as_str()) {
                        continue;
                    }
                    assert!(
                        !layout.outer.intersects(*rect),
                        "{context}: neighbour label {text:?} overlaps block: {rect:?}"
                    );
                    assert!(
                        !layout.outer.contains_rect(*rect),
                        "{context}: neighbour label {text:?} sits inside block"
                    );
                }
                let ids = harness.ids();
                assert_eq!(
                    ids.iter().map(|(id, _)| *id).collect::<Vec<_>>(),
                    expected_interaction_order(view),
                    "{context}: interaction order"
                );
            }
        }
    }
}

fn pixel_center_inside_left(left_pt: f32, ppp: f32) -> f32 {
    let left_px = left_pt * ppp;
    ((left_px - 0.5).floor() + 1.5) / ppp
}

fn pixel_center_inside_right(right_pt: f32, ppp: f32) -> f32 {
    let right_px = right_pt * ppp;
    ((right_px - 0.5).ceil() - 0.5) / ppp
}

fn pixel_center_left_of(boundary_pt: f32, ppp: f32) -> f32 {
    let boundary_px = boundary_pt * ppp;
    ((boundary_px - 0.5).ceil() - 1.0) / ppp + 0.5 / ppp
}

fn pixel_center_right_of(boundary_pt: f32, ppp: f32) -> f32 {
    let boundary_px = boundary_pt * ppp;
    ((boundary_px - 0.5).floor() + 1.0) / ppp + 0.5 / ppp
}

#[derive(Clone, Debug, PartialEq)]
struct TransportState {
    count: u8,
    armed: bool,
    punch: Option<(i64, i64, bool)>,
    click: bool,
    loop_state: Option<(i64, i64, bool)>,
    playhead: u64,
    playing: bool,
    midi_take: bool,
    status: String,
    dirty: bool,
}

fn snapshot(studio: &Studio) -> TransportState {
    TransportState {
        count: studio.project.count_in_bars,
        armed: studio.automation_armed,
        punch: studio
            .project
            .punch_range
            .filter(|range| range.is_valid())
            .map(|range| (range.start.ticks(), range.end.ticks(), range.enabled)),
        click: studio.project.metronome_enabled,
        loop_state: studio
            .project
            .arrangement_loop
            .filter(|range| range.is_valid())
            .map(|range| (range.start.ticks(), range.end.ticks(), range.enabled)),
        playhead: studio.playhead_frame,
        playing: studio.playing,
        midi_take: studio.midi_take_present(),
        status: studio.status.clone(),
        dirty: studio.dirty,
    }
}

fn describe_change(before: &TransportState, after: &TransportState) -> String {
    let mut changes = Vec::new();
    if before.count != after.count {
        changes.push(format!("count {}->{}", before.count, after.count));
    }
    if before.armed != after.armed {
        changes.push(format!("armed {}->{}", before.armed, after.armed));
    }
    if before.punch != after.punch {
        changes.push(format!("punch {:?}->{:?}", before.punch, after.punch));
    }
    if before.click != after.click {
        changes.push(format!("click {}->{}", before.click, after.click));
    }
    if before.loop_state != after.loop_state {
        changes.push(format!(
            "loop {:?}->{:?}",
            before.loop_state, after.loop_state
        ));
    }
    if before.playhead != after.playhead {
        changes.push(format!("playhead {}->{}", before.playhead, after.playhead));
    }
    if before.playing != after.playing {
        changes.push(format!("playing {}->{}", before.playing, after.playing));
    }
    if before.midi_take != after.midi_take {
        changes.push(format!(
            "midi_take {}->{}",
            before.midi_take, after.midi_take
        ));
    }
    if before.status != after.status {
        changes.push(format!("status {:?}->{:?}", before.status, after.status));
    }
    if before.dirty != after.dirty {
        changes.push(format!("dirty {}->{}", before.dirty, after.dirty));
    }
    if changes.is_empty() {
        "no tracked field changed".into()
    } else {
        changes.join(", ")
    }
}

fn check_only_target_changed(
    before: &TransportState,
    after: &TransportState,
    target: TransportKeyId,
    context: &str,
) {
    assert_eq!(
        before.playhead, after.playhead,
        "{context}: {target:?} moved the playhead"
    );
    assert_eq!(
        before.playing, after.playing,
        "{context}: {target:?} changed playback"
    );
    match target {
        TransportKeyId::Count => {
            let next = if before.count == 0 {
                1
            } else if before.count == 4 {
                0
            } else {
                before.count * 2
            };
            assert_eq!(after.count, next, "{context}: COUNT cycle");
            assert_eq!(after.armed, before.armed, "{context}: COUNT changed AUTO");
            assert_eq!(after.punch, before.punch, "{context}: COUNT changed PUNCH");
            assert_eq!(after.click, before.click, "{context}: COUNT changed CLICK");
            assert_eq!(
                after.loop_state, before.loop_state,
                "{context}: COUNT changed Loop"
            );
        }
        TransportKeyId::Auto => {
            assert_ne!(after.armed, before.armed, "{context}: AUTO did not arm");
            assert_eq!(after.count, before.count, "{context}: AUTO changed COUNT");
            assert_eq!(after.punch, before.punch, "{context}: AUTO changed PUNCH");
            assert_eq!(after.click, before.click, "{context}: AUTO changed CLICK");
            assert_eq!(
                after.loop_state, before.loop_state,
                "{context}: AUTO changed Loop"
            );
        }
        TransportKeyId::Punch => {
            assert!(
                after.punch.is_some() && after.punch != before.punch,
                "{context}: PUNCH did not toggle: {before:?} -> {after:?}"
            );
            assert_eq!(after.count, before.count, "{context}: PUNCH changed COUNT");
            assert_eq!(after.armed, before.armed, "{context}: PUNCH changed AUTO");
            assert_eq!(after.click, before.click, "{context}: PUNCH changed CLICK");
            assert_eq!(
                after.loop_state, before.loop_state,
                "{context}: PUNCH changed Loop"
            );
        }
        TransportKeyId::Click => {
            assert_ne!(after.click, before.click, "{context}: CLICK did not toggle");
            assert_eq!(after.count, before.count, "{context}: CLICK changed COUNT");
            assert_eq!(after.armed, before.armed, "{context}: CLICK changed AUTO");
            assert_eq!(after.punch, before.punch, "{context}: CLICK changed PUNCH");
            assert_eq!(
                after.loop_state, before.loop_state,
                "{context}: CLICK changed Loop"
            );
        }
        TransportKeyId::Loop => {
            assert!(
                after.loop_state.is_some() && after.loop_state != before.loop_state,
                "{context}: Loop did not toggle: {before:?} -> {after:?}"
            );
            assert_eq!(after.count, before.count, "{context}: Loop changed COUNT");
            assert_eq!(after.armed, before.armed, "{context}: Loop changed AUTO");
            assert_eq!(after.punch, before.punch, "{context}: Loop changed PUNCH");
            assert_eq!(after.click, before.click, "{context}: Loop changed CLICK");
        }
    }
}

fn cell_at(layout: &TransportBlockLayout, pos: Pos2) -> TransportKeyId {
    let hits: Vec<_> = layout
        .cells()
        .into_iter()
        .filter(|(_, rect)| rect.contains(pos))
        .map(|(id, _)| id)
        .collect();
    assert_eq!(
        hits.len(),
        1,
        "point {pos:?} should hit exactly one cell, got {hits:?}"
    );
    hits[0]
}

fn click_and_check(harness: &mut TransportHarness, pos: Pos2, context: &str) {
    let layout = harness.layout();
    let target = cell_at(&layout, pos);
    let before = snapshot(&harness.studio);
    harness.click(pos);
    let after = snapshot(&harness.studio);
    check_only_target_changed(&before, &after, target, &format!("{context} at {pos:?}"));
}

#[test]
fn count_cycles_and_hit_regions_hold_on_both_divider_sides_and_corners() {
    for view in [View::Arrangement, View::Session] {
        for ppp in SCALES {
            for width in HIT_WIDTHS {
                let mut harness = TransportHarness::new(view, width, ppp);
                let context = format!(
                    "{} width={width} ppp={ppp}",
                    if matches!(view, View::Arrangement) {
                        "Arrangement"
                    } else {
                        "Session"
                    }
                );
                let layout = harness.layout();
                assert_layout_geometry(&layout, view, &context);
                // Cycle COUNT off -> 1 -> 2 -> 4 -> off with real clicks at the key centre.
                for state in [1_u8, 2, 4, 0] {
                    harness.click(layout.count.center());
                    assert_eq!(
                        harness.studio.project.count_in_bars, state,
                        "{context}: count cycle"
                    );
                    let output = harness.settle();
                    let label = if state == 0 {
                        "COUNT".to_owned()
                    } else {
                        format!("COUNT {state}")
                    };
                    let rect = label_rect(&output, &label);
                    assert_label_fits(layout.count, rect, &label, &context);
                    assert_eq!(
                        harness.layout(),
                        layout,
                        "{context}: count label changed geometry"
                    );
                }
                // Every key's own corners and both sides of every divider.
                let cells = layout.cells();
                let mut points = Vec::new();
                for (id, rect) in &cells {
                    let left = pixel_center_inside_left(rect.left(), ppp);
                    let right = pixel_center_inside_right(rect.right(), ppp);
                    let top = pixel_center_inside_left(rect.top(), ppp);
                    let bottom = pixel_center_inside_right(rect.bottom(), ppp);
                    for (x, y) in [(left, top), (right, top), (left, bottom), (right, bottom)] {
                        let pos = Pos2::new(x, y);
                        assert!(
                            rect.contains(pos),
                            "{context}: corner {pos:?} outside {id:?} {rect:?}"
                        );
                        points.push((pos, format!("{id:?} corner")));
                    }
                }
                let top = layout.top_row();
                let bottom = layout.bottom_row();
                // Vertical dividers: pixels immediately left and right in each row.
                if layout.loop_key.is_some() {
                    for boundary in [layout.count.right(), layout.auto.right()] {
                        let left = pixel_center_left_of(boundary, ppp);
                        let right = pixel_center_right_of(boundary, ppp);
                        for y in [top.center().y, bottom.center().y] {
                            points.push((Pos2::new(left, y), "vertical divider left".into()));
                            points.push((Pos2::new(right, y), "vertical divider right".into()));
                        }
                    }
                    let boundary = layout.punch.right();
                    let left = pixel_center_left_of(boundary, ppp);
                    let right = pixel_center_right_of(boundary, ppp);
                    for y in [top.center().y, bottom.center().y] {
                        points.push((Pos2::new(left, y), "bottom divider left".into()));
                        points.push((Pos2::new(right, y), "bottom divider right".into()));
                    }
                    // Corners around each divider intersection.
                    for x in [
                        layout.count.right(),
                        layout.auto.right(),
                        layout.punch.right(),
                    ] {
                        let lx = pixel_center_left_of(x, ppp);
                        let rx = pixel_center_right_of(x, ppp);
                        let uy = pixel_center_left_of(top.bottom(), ppp);
                        let dy = pixel_center_right_of(top.bottom(), ppp);
                        for px in [lx, rx] {
                            for py in [uy, dy] {
                                points.push((Pos2::new(px, py), "divider intersection".into()));
                            }
                        }
                    }
                } else {
                    let boundary = layout.count.right();
                    let lx = pixel_center_left_of(boundary, ppp);
                    let rx = pixel_center_right_of(boundary, ppp);
                    for y in [top.center().y, bottom.center().y] {
                        points.push((Pos2::new(lx, y), "column divider left".into()));
                        points.push((Pos2::new(rx, y), "column divider right".into()));
                    }
                    let uy = pixel_center_left_of(top.bottom(), ppp);
                    let dy = pixel_center_right_of(top.bottom(), ppp);
                    for x in [layout.count.center().x, layout.auto.center().x] {
                        points.push((Pos2::new(x, uy), "row divider above".into()));
                        points.push((Pos2::new(x, dy), "row divider below".into()));
                    }
                    for px in [lx, rx] {
                        for py in [uy, dy] {
                            points.push((Pos2::new(px, py), "divider cross".into()));
                        }
                    }
                }
                // Horizontal divider sides at each cell centre column.
                for (_, rect) in &cells {
                    let x = rect.center().x;
                    let uy = pixel_center_left_of(top.bottom(), ppp);
                    let dy = pixel_center_right_of(top.bottom(), ppp);
                    points.push((Pos2::new(x, uy), "horizontal divider above".into()));
                    points.push((Pos2::new(x, dy), "horizontal divider below".into()));
                }
                for (pos, kind) in points {
                    click_and_check(&mut harness, pos, &format!("{context} {kind}"));
                }
                // Resizing live keeps the same hit regions and label padding.
                let resized_width = if width < 1484.0 { 1664.0 } else { 980.0 };
                let output = harness.resize(resized_width);
                let layout = harness.layout();
                assert_layout_geometry(
                    &layout,
                    view,
                    &format!("live resize {width}->{resized_width}"),
                );
                assert_eq!(
                    harness.ids().iter().map(|(id, _)| *id).collect::<Vec<_>>(),
                    expected_interaction_order(view),
                    "live resize interaction order"
                );
                assert_label_fits(
                    layout.count,
                    label_rect(
                        &output,
                        &format!("COUNT {}", harness.studio.project.count_in_bars)
                            .replace("COUNT 0", "COUNT"),
                    ),
                    "COUNT",
                    "live resize",
                );
                // Switching views keeps the block contiguous and interactive.
                let other = if matches!(view, View::Arrangement) {
                    View::Session
                } else {
                    View::Arrangement
                };
                let output = harness.set_view(other);
                let layout = harness.layout();
                assert_layout_geometry(&layout, other, "live view switch");
                assert_eq!(
                    harness.ids().iter().map(|(id, _)| *id).collect::<Vec<_>>(),
                    expected_interaction_order(other),
                    "live view switch interaction order"
                );
                if matches!(other, View::Session) {
                    assert_label_fits(
                        layout.loop_key.unwrap(),
                        label_rect(&output, "⟲"),
                        "Loop",
                        "live view switch",
                    );
                }
            }
        }
    }
}

fn arm_transport_keys(harness: &mut TransportHarness) {
    harness.studio.project.count_in_bars = 4;
    harness.studio.automation_armed = true;
    harness.studio.project.punch_range = Some(harness.studio.playhead_bar_range(1));
    harness.studio.project.metronome_enabled = true;
    harness.studio.project.arrangement_loop = Some(ArrangementLoop {
        start: MusicalTime::ZERO,
        end: MusicalTime::from_ticks(4 * PPQ),
        enabled: true,
    });
}

fn check_armed_press(harness: &mut TransportHarness, id: TransportKeyId, enabled: bool) {
    let layout = harness.layout();
    let rect = layout.rect(id);
    let label = match id {
        TransportKeyId::Count => "COUNT 4",
        TransportKeyId::Auto => "AUTO",
        TransportKeyId::Punch => "PUNCH",
        TransportKeyId::Click => "CLICK",
        TransportKeyId::Loop => "⟲",
    };
    let view = if harness.studio.view == View::Arrangement {
        "Arrangement"
    } else {
        "Session"
    };
    let context = format!(
        "{view} {id:?} enabled={enabled} width={} ppp={}",
        harness.width, harness.ppp
    );
    let appearance = |frame: &egui::FullOutput| {
        let face = rect_shape(frame, rect);
        let legend = label_rect(frame, label);
        assert!(rect.contains_rect(legend), "{context}: label left the cell");
        (face.fill, face.stroke, legend)
    };
    let pos = rect.center();
    let button = |pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    harness.time += 0.5;
    let before = snapshot(&harness.studio);
    // Compare against a hover at the *same* point, so hover alone cannot pass.
    let hover = appearance(&harness.raw(vec![egui::Event::PointerMoved(pos)]));
    let held = appearance(&harness.raw(vec![button(true)]));
    assert_eq!(
        snapshot(&harness.studio),
        before,
        "{context}: action on press"
    );
    assert_eq!(
        harness.layout(),
        layout,
        "{context}: press moved hit regions"
    );
    if enabled {
        assert_ne!(held, hover, "{context}: pressed key still looks hovered");
    } else {
        assert_eq!(held, hover, "{context}: disabled key shows a press");
    }
    assert_eq!(
        appearance(&harness.raw(vec![])),
        held,
        "{context}: feedback changed while held"
    );
    assert_eq!(
        snapshot(&harness.studio),
        before,
        "{context}: action before release"
    );
    // The painter runs before the click handler, so the release frame
    // should already have restored the previous unpressed appearance.
    assert_eq!(
        appearance(&harness.raw(vec![button(false)])),
        hover,
        "{context}: stuck press"
    );
    let released = snapshot(&harness.studio);
    if enabled {
        check_only_target_changed(&before, &released, id, &context);
    } else {
        assert_eq!(released, before, "{context}: disabled key acted on release");
    }
    harness.raw(vec![]);
    assert_eq!(
        snapshot(&harness.studio),
        released,
        "{context}: repeated action"
    );
    assert_eq!(
        harness.layout(),
        layout,
        "{context}: release moved hit regions"
    );
}

#[test]
fn armed_keys_show_press_feedback_only_while_held_and_act_once_on_release() {
    for view in [View::Arrangement, View::Session] {
        for ppp in SCALES {
            for width in HIT_WIDTHS {
                let mut harness = TransportHarness::new(view, width, ppp);
                arm_transport_keys(&mut harness);
                harness.settle();
                for (id, _) in harness.layout().cells() {
                    check_armed_press(&mut harness, id, true);
                }
                arm_transport_keys(&mut harness);
                harness.studio.midi_take =
                    Some(MidiTake::new(1, 0, 48_000, daw_core::TempoMap::default()));
                harness.settle();
                for id in [TransportKeyId::Count, TransportKeyId::Punch] {
                    check_armed_press(&mut harness, id, false);
                }
            }
        }
    }
}

#[test]
fn active_idle_recording_and_disabled_states_keep_geometry_and_actions() {
    for view in [View::Arrangement, View::Session] {
        for width in [980.0_f32, 1484.0, 1920.0] {
            let context = format!(
                "{} width={width}",
                if matches!(view, View::Arrangement) {
                    "Arrangement"
                } else {
                    "Session"
                }
            );
            let mut harness = TransportHarness::new(view, width, 1.0);
            let idle_layout = harness.layout();
            // Idle: all keys read as off.
            for id in [
                TransportKeyId::Count,
                TransportKeyId::Auto,
                TransportKeyId::Punch,
                TransportKeyId::Click,
            ] {
                let shape = rect_shape(&harness.settle(), idle_layout.rect(id));
                assert_eq!(shape.fill, EG_CARBON, "{context}: {id:?} idle fill");
            }
            // Active/armed states remain legible with the same geometry and padding.
            arm_transport_keys(&mut harness);
            let output = harness.settle();
            let active_layout = harness.layout();
            assert_eq!(
                active_layout, idle_layout,
                "{context}: active state moved the block"
            );
            assert_eq!(
                rect_shape(&output, active_layout.count).fill,
                EG_EMBER_LO,
                "{context}: COUNT armed"
            );
            assert_eq!(
                rect_shape(&output, active_layout.auto).fill,
                Color32::from_rgb(52, 8, 8),
                "{context}: AUTO armed"
            );
            assert_eq!(
                rect_shape(&output, active_layout.punch).fill,
                EG_EMBER_LO,
                "{context}: PUNCH armed"
            );
            assert_eq!(
                rect_shape(&output, active_layout.click).fill,
                EG_EMBER_LO,
                "{context}: CLICK armed"
            );
            if let Some(loop_key) = active_layout.loop_key {
                assert_eq!(
                    rect_shape(&output, loop_key).fill,
                    EG_EMBER_LO,
                    "{context}: Loop active"
                );
                assert_label_fits(loop_key, label_rect(&output, "⟲"), "Loop", &context);
            }
            assert_label_fits(
                active_layout.count,
                label_rect(&output, "COUNT 4"),
                "COUNT 4",
                &context,
            );
            assert_label_fits(
                active_layout.auto,
                label_rect(&output, "AUTO"),
                "AUTO",
                &context,
            );
            assert_label_fits(
                active_layout.punch,
                label_rect(&output, "PUNCH"),
                "PUNCH",
                &context,
            );
            assert_label_fits(
                active_layout.click,
                label_rect(&output, "CLICK"),
                "CLICK",
                &context,
            );
            // Recording: COUNT and PUNCH are disabled, AUTO and CLICK stay usable.
            harness.studio.midi_take =
                Some(MidiTake::new(1, 0, 48_000, daw_core::TempoMap::default()));
            let output = harness.settle();
            let layout = harness.layout();
            assert_eq!(layout, idle_layout);
            assert!(
                rect_shape(&output, layout.count).fill.a() < 255,
                "{context}: disabled COUNT is dimmed"
            );
            assert!(
                rect_shape(&output, layout.punch).fill.a() < 255,
                "{context}: disabled PUNCH is dimmed"
            );
            assert_eq!(
                rect_shape(&output, layout.auto).fill.a(),
                255,
                "{context}: enabled AUTO keeps full contrast"
            );
            let before = snapshot(&harness.studio);
            harness.click(layout.count.center());
            let after = snapshot(&harness.studio);
            assert_eq!(
                before, after,
                "{context}: disabled COUNT changed state while recording"
            );
            harness.click(layout.punch.center());
            let after = snapshot(&harness.studio);
            assert_eq!(
                before, after,
                "{context}: disabled PUNCH changed state while recording"
            );
            harness.click(layout.auto.center());
            let after = snapshot(&harness.studio);
            assert_ne!(
                after.armed, before.armed,
                "{context}: AUTO must stay usable while recording"
            );
            harness.click(layout.click.center());
            let after = snapshot(&harness.studio);
            assert_ne!(
                after.click, before.click,
                "{context}: CLICK stays usable while recording"
            );
        }
    }
}

/// A 2 pt inset point just inside every edge midpoint and corner, plus
/// physical-pixel-centre points inside each edge and corner, all inside
/// `rect`. Used to probe disabled faces near neighbours at any scale.
fn probe_points_inside(rect: Rect, ppp: f32) -> Vec<(String, Pos2)> {
    let mut points = vec![("centre".to_owned(), rect.center())];
    let inset = 2.0_f32;
    let left = rect.left() + inset;
    let right = rect.right() - inset;
    let top = rect.top() + inset;
    let bottom = rect.bottom() - inset;
    let mid_x = rect.center().x;
    let mid_y = rect.center().y;
    for (name, pos) in [
        ("2pt left edge", Pos2::new(left, mid_y)),
        ("2pt right edge", Pos2::new(right, mid_y)),
        ("2pt top edge", Pos2::new(mid_x, top)),
        ("2pt bottom edge", Pos2::new(mid_x, bottom)),
        ("2pt top-left corner", Pos2::new(left, top)),
        ("2pt top-right corner", Pos2::new(right, top)),
        ("2pt bottom-left corner", Pos2::new(left, bottom)),
        ("2pt bottom-right corner", Pos2::new(right, bottom)),
    ] {
        points.push((name.to_owned(), pos));
    }
    let px_left = pixel_center_inside_left(rect.left(), ppp);
    let px_right = pixel_center_inside_right(rect.right(), ppp);
    let px_top = pixel_center_inside_left(rect.top(), ppp);
    let px_bottom = pixel_center_inside_right(rect.bottom(), ppp);
    for (name, pos) in [
        ("pixel left edge", Pos2::new(px_left, mid_y)),
        ("pixel right edge", Pos2::new(px_right, mid_y)),
        ("pixel top edge", Pos2::new(mid_x, px_top)),
        ("pixel bottom edge", Pos2::new(mid_x, px_bottom)),
        ("pixel top-left corner", Pos2::new(px_left, px_top)),
        ("pixel top-right corner", Pos2::new(px_right, px_top)),
        ("pixel bottom-left corner", Pos2::new(px_left, px_bottom)),
        ("pixel bottom-right corner", Pos2::new(px_right, px_bottom)),
    ] {
        points.push((name.to_owned(), pos));
    }
    for (name, pos) in &points {
        assert!(rect.contains(*pos), "{name} {pos:?} is outside {rect:?}");
    }
    points
}

fn install_recording_fixture(harness: &mut TransportHarness) {
    harness.studio.midi_take = Some(MidiTake::new(1, 0, 48_000, daw_core::TempoMap::default()));
    harness.studio.automation_armed = false;
    harness.studio.project.count_in_bars = 0;
    harness.studio.project.punch_range = None;
    harness.studio.project.metronome_enabled = false;
    harness.studio.project.arrangement_loop = None;
    harness.studio.playhead_frame = 0;
    harness.studio.playing = false;
    harness.studio.dirty = false;
    harness.studio.status = "ready".into();
    let _ = harness.settle();
}

/// Finding 1 (High): while recording, COUNT and PUNCH are disabled. egui's
/// disabled hit test drops their click sense and steals a press 2 pt
/// inside their edges for AUTO, CLICK or the neighbouring RECORD key.
/// Every interior edge/corner press must leave the whole state untouched
/// on press, release and the next frame.
#[test]
fn disabled_recording_cells_do_not_click_through_to_neighbors_or_record() {
    let mut failures = Vec::new();
    for view in [View::Arrangement, View::Session] {
        for ppp in SCALES {
            for width in HIT_WIDTHS {
                let mut harness = TransportHarness::new(view, width, ppp);
                install_recording_fixture(&mut harness);
                let layout = harness.layout();
                let context = format!(
                    "{} width={width} ppp={ppp}",
                    if matches!(view, View::Arrangement) {
                        "Arrangement"
                    } else {
                        "Session"
                    }
                );
                assert!(
                    harness.studio.midi_take_present(),
                    "{context}: recording fixture active"
                );
                for disabled in [TransportKeyId::Count, TransportKeyId::Punch] {
                    let rect = layout.rect(disabled);
                    for (kind, pos) in probe_points_inside(rect, ppp) {
                        let before = snapshot(&harness.studio);
                        let [press, release, next] = harness.press_release_next(pos);
                        for (phase, after) in
                            [("press", &press), ("release", &release), ("next", &next)]
                        {
                            if *after != before {
                                failures.push(format!(
                                        "{context} disabled {disabled:?} {kind} at ({:.2},{:.2}) changed on {phase}: {}",
                                        pos.x, pos.y, describe_change(&before, after),
                                    ));
                            }
                        }
                        if press != before || release != before || next != before {
                            // Restore the recording fixture so every probe
                            // starts from the same disabled state.
                            install_recording_fixture(&mut harness);
                        }
                    }
                }
            }
        }
    }
    assert!(
        failures.is_empty(),
        "disabled cells let {} click(s) through:\n{}",
        failures.len(),
        failures
            .iter()
            .take(80)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n"),
    );
}

/// Enabled keys beside disabled cells must keep every edge and corner
/// acting on their own key, on release only, and never on the next frame.
#[test]
fn enabled_edges_and_corners_keep_their_action_beside_disabled_cells() {
    for view in [View::Arrangement, View::Session] {
        for ppp in SCALES {
            for width in HIT_WIDTHS {
                let mut harness = TransportHarness::new(view, width, ppp);
                install_recording_fixture(&mut harness);
                let layout = harness.layout();
                let context = format!(
                    "{} width={width} ppp={ppp}",
                    if matches!(view, View::Arrangement) {
                        "Arrangement"
                    } else {
                        "Session"
                    }
                );
                assert!(
                    harness.studio.midi_take_present(),
                    "{context}: recording fixture active"
                );
                let targets: Vec<TransportKeyId> = if matches!(view, View::Arrangement) {
                    vec![TransportKeyId::Auto, TransportKeyId::Click]
                } else {
                    vec![
                        TransportKeyId::Auto,
                        TransportKeyId::Loop,
                        TransportKeyId::Click,
                    ]
                };
                for target in targets {
                    let rect = layout.rect(target);
                    for (kind, pos) in probe_points_inside(rect, ppp) {
                        let before = snapshot(&harness.studio);
                        let [press, release, next] = harness.press_release_next(pos);
                        assert_eq!(
                            press, before,
                            "{context} enabled {target:?} {kind} acted on press"
                        );
                        check_only_target_changed(
                            &before,
                            &release,
                            target,
                            &format!(
                                "{context} enabled {target:?} {kind} at ({:.2},{:.2}) release",
                                pos.x, pos.y
                            ),
                        );
                        assert_eq!(
                            next, release,
                            "{context} enabled {target:?} {kind} acted again next frame"
                        );
                    }
                }
                // RECORD sits immediately left of the disabled block. Its
                // own rightmost edge and centre must still finish the take.
                let metrics = harness.metrics();
                let record = Rect::from_min_max(
                    Pos2::new(
                        layout.outer.left() - metrics.spacing - metrics.transport_key,
                        layout.outer.top(),
                    ),
                    Pos2::new(layout.outer.left() - metrics.spacing, layout.outer.bottom()),
                );
                for (kind, pos) in [
                    (
                        "right pixel edge",
                        Pos2::new(
                            pixel_center_inside_right(record.right(), ppp),
                            record.center().y,
                        ),
                    ),
                    ("centre", record.center()),
                ] {
                    install_recording_fixture(&mut harness);
                    let before = snapshot(&harness.studio);
                    let [press, release, next] = harness.press_release_next(pos);
                    assert_eq!(press, before, "{context} RECORD {kind} acted on press");
                    assert!(
                        !release.midi_take,
                        "{context} RECORD {kind} did not finish the take on release"
                    );
                    assert_eq!(
                        next, release,
                        "{context} RECORD {kind} acted again next frame"
                    );
                }
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct BlockFrameClicks {
    count: bool,
    auto: bool,
    punch: bool,
    click: bool,
    loop_key: bool,
}

impl BlockFrameClicks {
    fn union(self, other: Self) -> Self {
        Self {
            count: self.count || other.count,
            auto: self.auto || other.auto,
            punch: self.punch || other.punch,
            click: self.click || other.click,
            loop_key: self.loop_key || other.loop_key,
        }
    }

    fn names(&self) -> Vec<&'static str> {
        let mut names = Vec::new();
        if self.count {
            names.push("COUNT");
        }
        if self.auto {
            names.push("AUTO");
        }
        if self.punch {
            names.push("PUNCH");
        }
        if self.click {
            names.push("CLICK");
        }
        if self.loop_key {
            names.push("LOOP");
        }
        names
    }
}

struct WaitingBlockProbe {
    ctx: egui::Context,
    view: View,
    width: f32,
    ppp: f32,
    time: f64,
    recording: bool,
}

impl WaitingBlockProbe {
    fn new(view: View, width: f32, ppp: f32, recording: bool) -> Self {
        let ctx = eg_test_context();
        install_midnight_ember_theme(&ctx);
        ctx.set_pixels_per_point(ppp);
        let mut probe = Self {
            ctx,
            view,
            width,
            ppp,
            time: 0.0,
            recording,
        };
        let _ = probe.frame(vec![]);
        let _ = probe.frame(vec![]);
        probe
    }

    /// During count-in the take disables COUNT and PUNCH as well as CLICK.
    /// Keep the CLICK-only case as a stress test with extra enabled neighbours.
    fn frame(&mut self, events: Vec<egui::Event>) -> (TransportBlockLayout, BlockFrameClicks) {
        self.time += 0.016;
        self.ctx.set_pixels_per_point(self.ppp);
        let view = self.view;
        let width = self.width;
        let mut captured = None;
        let mut clicks = BlockFrameClicks::default();
        let _ = self.ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(width, 900.0))),
                time: Some(self.time),
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let metrics = TopBarMetrics::for_width(width);
                    let plan = plan_transport_block(ui, &metrics, view);
                    let (_, rect) = ui.allocate_space(plan.size());
                    let layout = plan.layout(rect);
                    captured = Some(layout.clone());
                    let mut specs = vec![
                        TransportBlockKeySpec {
                            id: TransportKeyId::Count,
                            label: "COUNT".into(),
                            on: false,
                            style: EgKeyStyle::Toggle,
                            enabled: !self.recording,
                        },
                        TransportBlockKeySpec {
                            id: TransportKeyId::Auto,
                            label: "AUTO".into(),
                            on: false,
                            style: EgKeyStyle::Toggle,
                            enabled: true,
                        },
                        TransportBlockKeySpec {
                            id: TransportKeyId::Punch,
                            label: "PUNCH".into(),
                            on: false,
                            style: EgKeyStyle::Toggle,
                            enabled: !self.recording,
                        },
                        TransportBlockKeySpec {
                            id: TransportKeyId::Click,
                            label: "CLICK".into(),
                            on: false,
                            style: EgKeyStyle::Toggle,
                            enabled: false,
                        },
                    ];
                    if matches!(view, View::Session) {
                        specs.push(TransportBlockKeySpec {
                            id: TransportKeyId::Loop,
                            label: "⟲".into(),
                            on: false,
                            style: EgKeyStyle::Toggle,
                            enabled: true,
                        });
                    }
                    let responses = transport_block_ui(ui, &layout, &specs);
                    clicks = BlockFrameClicks {
                        count: responses.count.clicked(),
                        auto: responses.auto.clicked(),
                        punch: responses.punch.clicked(),
                        click: responses.click.clicked(),
                        loop_key: responses.loop_key.as_ref().is_some_and(|r| r.clicked()),
                    };
                });
            },
        );
        (captured.expect("transport block layout captured"), clicks)
    }

    fn press_release_next(&mut self, pos: Pos2) -> ([BlockFrameClicks; 3], TransportBlockLayout) {
        self.time += 0.5;
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let (_, press) = self.frame(vec![egui::Event::PointerMoved(pos), button(true)]);
        let (layout, release) = self.frame(vec![button(false)]);
        let (_, next) = self.frame(vec![]);
        ([press, release, next], layout)
    }
}

/// Reproduce the combined disabled states at the widget boundary.
/// The live engine's transition into count-in is a separate driver check.
#[test]
fn waiting_count_punch_and_click_are_shielded_together() {
    for view in [View::Arrangement, View::Session] {
        for ppp in SCALES {
            for width in HIT_WIDTHS {
                let mut probe = WaitingBlockProbe::new(view, width, ppp, true);
                let (layout, _) = probe.frame(vec![]);
                for (id, rect) in layout.cells() {
                    let none = BlockFrameClicks::default();
                    let release = BlockFrameClicks {
                        auto: id == TransportKeyId::Auto,
                        loop_key: id == TransportKeyId::Loop,
                        ..none
                    };
                    for (kind, pos) in probe_points_inside(rect, ppp) {
                        let (frames, after) = probe.press_release_next(pos);
                        assert_eq!(after, layout, "{id:?}: hit regions moved during count-in");
                        assert_eq!(
                            frames,
                            [none, release, none],
                            "{} width={width} ppp={ppp} {id:?} {kind} at {pos:?}",
                            if view == View::Arrangement {
                                "Arrangement"
                            } else {
                                "Session"
                            }
                        );
                    }
                }
            }
        }
    }
}

/// Finding 1 + Finding 2: waiting-style disabled CLICK must not hand a
/// press near AUTO, PUNCH or Loop to a neighbour, and the probe must
/// accumulate release-frame clicks instead of overwriting them with the
/// empty next frame.
#[test]
fn waiting_disabled_click_blocks_neighbors_and_click_accumulates_across_frames() {
    let mut failures = Vec::new();
    for view in [View::Arrangement, View::Session] {
        for ppp in SCALES {
            for width in [980.0_f32, 1540.0, 1920.0] {
                let mut probe = WaitingBlockProbe::new(view, width, ppp, false);
                let (layout, _) = probe.frame(vec![]);
                let context = format!(
                    "{} width={width} ppp={ppp}",
                    if matches!(view, View::Arrangement) {
                        "Arrangement"
                    } else {
                        "Session"
                    }
                );
                for (kind, pos) in probe_points_inside(layout.click, ppp) {
                    let (frames, _) = probe.press_release_next(pos);
                    let accumulated = frames[0].union(frames[1]).union(frames[2]);
                    let names = accumulated.names();
                    if !names.is_empty() {
                        failures.push(format!(
                                "{context} disabled CLICK {kind} at ({:.2},{:.2}) fired {names:?}: press={:?} release={:?} next={:?}",
                                pos.x, pos.y, frames[0].names(), frames[1].names(), frames[2].names(),
                            ));
                    }
                }
                // Positive control: an enabled neighbour click is visible
                // on release, false on the empty next frame, and retained
                // only when accumulated across frames.
                let (frames, _) = probe.press_release_next(layout.auto.center());
                let accumulated = frames[0].union(frames[1]).union(frames[2]);
                assert!(
                    frames[1].auto,
                    "{context}: AUTO responds on release frame: {:?}",
                    frames[1].names()
                );
                assert!(
                    !frames[2].auto,
                    "{context}: next empty frame has no click: {:?}",
                    frames[2].names()
                );
                assert!(
                    accumulated.auto,
                    "{context}: accumulation retains release-frame AUTO click"
                );
            }
        }
    }
    assert!(
        failures.is_empty(),
        "waiting CLICK let {} neighbour click(s) through:\n{}",
        failures.len(),
        failures
            .iter()
            .take(80)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n"),
    );
}

/// Disabled shields must not add focus stops, trap shortcuts, break hover
/// help or change CLICK wheel volume while recording.
#[test]
fn disabled_shields_preserve_tab_focus_hover_wheel_and_shortcuts() {
    for view in [View::Arrangement, View::Session] {
        for ppp in SCALES {
            let mut harness = TransportHarness::new(view, 1540.0, ppp);
            install_recording_fixture(&mut harness);
            let view_name = if matches!(view, View::Arrangement) {
                "Arrangement"
            } else {
                "Session"
            };
            let layout = harness.layout();
            let ids = harness.ids();
            let enabled: Vec<egui::Id> = if matches!(view, View::Arrangement) {
                vec![ids[2].1, ids[3].1] // AUTO, CLICK
            } else {
                vec![ids[1].1, ids[3].1, ids[4].1] // AUTO, LOOP, CLICK
            };
            // Tabbing forward visits only the next enabled transport key;
            // any focusable shield would stop this sequence.
            harness
                .ctx
                .memory_mut(|memory| memory.request_focus(enabled[0]));
            for (step, expected) in enabled.iter().enumerate().skip(1) {
                harness.tab(false);
                assert_eq!(
                    harness.ctx.memory(|memory| memory.focused()),
                    Some(*expected),
                    "{view_name} ppp={ppp}: forward Tab step {step} skipped or stopped on a disabled shield",
                );
            }
            // Tabbing backward from the first enabled key must leave the
            // block (to the preceding toolbar key), never stop on a shield
            // registered over a disabled face inside the block.
            harness
                .ctx
                .memory_mut(|memory| memory.request_focus(enabled[0]));
            harness.tab(true);
            // egui applies Shift+Tab's previous-focus target on the next pass.
            let _ = harness.raw(vec![]);
            let previous = harness.ctx.memory(|memory| memory.focused());
            if let Some(id) = previous {
                let rect = harness.ctx.read_response(id).map(|response| response.rect);
                assert!(
                    rect.is_none_or(|rect| !layout.outer.contains_rect(rect)),
                    "{view_name} ppp={ppp}: Shift+Tab landed on a shield inside the disabled block: {rect:?}",
                );
            } else {
                panic!(
                    "{view_name} ppp={ppp}: Shift+Tab lost focus instead of reaching the preceding key"
                );
            }
            // Disabled faces never own keyboard focus after a click.
            harness.click(layout.count.center());
            let focused = harness.ctx.memory(|memory| memory.focused());
            assert!(
                focused.is_none_or(|id| ids.iter().any(|(_, key_id)| *key_id == id)),
                "{view_name} ppp={ppp}: disabled click focused a non-key widget",
            );
            // Hover help on enabled AUTO still works while recording.
            let help = harness
                .hover_help_at(layout.auto.center())
                .expect("AUTO help while recording");
            assert_eq!(
                help.0, "AUTOMATION ARM",
                "{view_name} ppp={ppp}: AUTO help while recording"
            );
            // CLICK remains enabled while recording; wheel volume still changes.
            harness.studio.project.metronome_volume = 0.5;
            let click = layout.click.center();
            harness.time += 0.5;
            let _ = harness.raw(vec![egui::Event::PointerMoved(click)]);
            harness.time += 0.016;
            let _ = harness.raw(vec![
                egui::Event::PointerMoved(click),
                egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: Vec2::new(0.0, 40.0),
                    modifiers: egui::Modifiers::NONE,
                },
            ]);
            assert!(
                harness.studio.project.metronome_volume > 0.5,
                "{view_name} ppp={ppp}: CLICK wheel volume {} while recording",
                harness.studio.project.metronome_volume,
            );
            // Pointer clicks never claim text focus, so Tab still switches views.
            harness.click(layout.auto.center());
            assert!(
                !harness.ctx.wants_keyboard_input(),
                "{view_name} ppp={ppp}: key click trapped shortcuts"
            );
        }
    }
}
/// Evidence dump: run with RUSTY_UX19_GEOMETRY_LOG=1 and --nocapture to log
/// painted rectangles, hit rectangles, label extents and pixel scale.
#[test]
fn transport_geometry_log_for_evidence() {
    if std::env::var_os("RUSTY_UX19_GEOMETRY_LOG").is_none() {
        return;
    }
    for view in [View::Arrangement, View::Session] {
        for ppp in SCALES {
            for width in WIDTHS {
                let mut harness = TransportHarness::new(view, width, ppp);
                harness.studio.project.count_in_bars = 4;
                let output = harness.settle();
                let layout = harness.layout();
                let metrics = harness.metrics();
                println!(
                    "=== ppp={ppp} actual_ppp={} width={width} view={} metrics=({},{}px spacing {}px)",
                    harness.ctx.pixels_per_point(),
                    if matches!(view, View::Arrangement) {
                        "arrangement"
                    } else {
                        "session"
                    },
                    metrics.mode_key,
                    metrics.transport_key,
                    metrics.spacing,
                );
                println!(
                    "OUTER x={:.2}..{:.2} y={:.2}..{:.2} size=({:.2},{:.2}) px=({:.2},{:.2})-({:.2},{:.2})",
                    layout.outer.left(),
                    layout.outer.right(),
                    layout.outer.top(),
                    layout.outer.bottom(),
                    layout.outer.width(),
                    layout.outer.height(),
                    layout.outer.left() * ppp,
                    layout.outer.top() * ppp,
                    layout.outer.right() * ppp,
                    layout.outer.bottom() * ppp,
                );
                for (id, rect) in layout.cells() {
                    let painted = rect_shape(&output, rect);
                    println!(
                        "HIT {id:?} x={:.2}..{:.2} y={:.2}..{:.2} px=({:.2},{:.2})-({:.2},{:.2})",
                        rect.left(),
                        rect.right(),
                        rect.top(),
                        rect.bottom(),
                        rect.left() * ppp,
                        rect.top() * ppp,
                        rect.right() * ppp,
                        rect.bottom() * ppp,
                    );
                    println!(
                        "PAINT {id:?} x={:.2}..{:.2} y={:.2}..{:.2} fill={:?} radius=({},{},{},{})",
                        painted.rect.left(),
                        painted.rect.right(),
                        painted.rect.top(),
                        painted.rect.bottom(),
                        painted.fill,
                        painted.corner_radius.nw,
                        painted.corner_radius.ne,
                        painted.corner_radius.sw,
                        painted.corner_radius.se,
                    );
                }
                let labels = text_shapes(&output);
                for (text, rect) in labels {
                    if ["COUNT 4", "AUTO", "PUNCH", "CLICK", "⟲"].contains(&text.as_str()) {
                        println!(
                            "LABEL {text:?} x={:.2}..{:.2} y={:.2}..{:.2} size=({:.2},{:.2}) px=({:.2},{:.2})-({:.2},{:.2})",
                            rect.left(),
                            rect.right(),
                            rect.top(),
                            rect.bottom(),
                            rect.width(),
                            rect.height(),
                            rect.left() * ppp,
                            rect.top() * ppp,
                            rect.right() * ppp,
                            rect.bottom() * ppp,
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn transport_help_wheel_and_shortcuts_stay_intact() {
    for view in [View::Arrangement, View::Session] {
        let mut harness = TransportHarness::new(view, 1540.0, 1.0);
        let layout = harness.layout();
        let count_help = harness
            .hover_help_at(layout.count.center())
            .expect("COUNT help");
        assert_eq!(
            count_help,
            (
                "COUNT-IN".into(),
                "cycle off, one, two or four bars before recording.".into()
            )
        );
        let auto_help = harness
            .hover_help_at(layout.auto.center())
            .expect("AUTO help");
        assert_eq!(auto_help.0, "AUTOMATION ARM");
        assert!(auto_help.1.contains("arm to record knob moves"));
        harness.studio.automation_armed = true;
        let _ = harness.settle();
        let auto_help = harness
            .hover_help_at(layout.auto.center())
            .expect("armed AUTO help");
        assert!(auto_help.1.contains("armed: while playing"));
        let punch_help = harness
            .hover_help_at(layout.punch.center())
            .expect("PUNCH help");
        assert_eq!(punch_help.0, "PUNCH");
        assert!(punch_help.1.contains("red ruler handles"));
        let click_help = harness
            .hover_help_at(layout.click.center())
            .expect("CLICK help");
        assert_eq!(click_help.0, "METRONOME");
        assert!(click_help.1.contains("scroll on the key for volume"));
        if let Some(loop_key) = layout.loop_key {
            let loop_help = harness.hover_help_at(loop_key.center()).expect("Loop help");
            assert_eq!(
                loop_help,
                (
                    "LOOP".into(),
                    "set whether the bracket repeats during arrangement playback.".into()
                )
            );
        }
        // Wheel over CLICK changes the click volume.
        harness.studio.project.metronome_volume = 0.5;
        let volume = harness.studio.project.metronome_volume;
        let click = layout.click.center();
        harness.time += 0.5;
        let _ = harness.raw(vec![egui::Event::PointerMoved(click)]);
        harness.time += 0.016;
        let _ = harness.raw(vec![
            egui::Event::PointerMoved(click),
            egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: Vec2::new(0.0, 40.0),
                modifiers: egui::Modifiers::NONE,
            },
        ]);
        assert!(
            harness.studio.project.metronome_volume > volume
                && harness.studio.project.metronome_volume <= 1.0,
            "click volume {} from {volume}",
            harness.studio.project.metronome_volume
        );
        // A huge wheel delta clamps at 1.0.
        harness.time += 0.016;
        let _ = harness.raw(vec![
            egui::Event::PointerMoved(click),
            egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: Vec2::new(0.0, 100_000.0),
                modifiers: egui::Modifiers::NONE,
            },
        ]);
        assert_eq!(harness.studio.project.metronome_volume, 1.0);
        // Pointer-driven key clicks never claim text keyboard focus, so shortcuts still fire.
        harness.click(layout.auto.center());
        assert!(
            !harness.ctx.wants_keyboard_input(),
            "clicking a key must not trap shortcuts"
        );
        let before_view = harness.studio.view;
        harness.time += 0.5;
        let width = harness.width;
        let time = harness.time;
        let ctx = harness.ctx.clone();
        let studio = &mut harness.studio;
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(width, 900.0))),
                time: Some(time),
                events: vec![egui::Event::Key {
                    key: egui::Key::Tab,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                }],
                ..Default::default()
            },
            |ctx| {
                studio.editor_shortcuts(ctx);
                studio.studio_transport(ctx);
            },
        );
        assert!(
            harness.studio.view != before_view,
            "Tab still switches views after a transport click"
        );
        // Tab focus order keeps the previous registration order in both views.
        let ids = harness.ids();
        let first = ids[0].1;
        let second = ids[1].1;
        harness.ctx.memory_mut(|memory| memory.request_focus(first));
        harness.time += 0.5;
        let width = harness.width;
        let time = harness.time;
        let ctx = harness.ctx.clone();
        let studio = &mut harness.studio;
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(width, 900.0))),
                time: Some(time),
                events: vec![egui::Event::Key {
                    key: egui::Key::Tab,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                }],
                ..Default::default()
            },
            |ctx| studio.studio_transport(ctx),
        );
        assert_eq!(
            harness.ctx.memory(|memory| memory.focused()),
            Some(second),
            "Tab focus order survives"
        );
    }
}

fn tempo_lcd_center(harness: &TransportHarness) -> Pos2 {
    harness
        .ctx
        .read_response(egui::Id::new("tempo_lcd_bpm"))
        .expect("tempo LCD is visible")
        .rect
        .center()
}

fn tempo_wheel_at(
    harness: &mut TransportHarness,
    pos: Pos2,
    unit: egui::MouseWheelUnit,
    amount: f32,
    shift: bool,
) {
    let modifiers = egui::Modifiers {
        shift,
        ..Default::default()
    };
    harness.raw(vec![egui::Event::PointerMoved(pos)]);
    harness.time += 0.016;
    let _ = harness.ctx.run(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(
                Pos2::ZERO,
                Vec2::new(harness.width, 900.0),
            )),
            time: Some(harness.time),
            modifiers,
            events: vec![
                egui::Event::PointerMoved(pos),
                egui::Event::MouseWheel {
                    unit,
                    delta: Vec2::new(0.0, amount),
                    modifiers,
                },
            ],
            ..Default::default()
        },
        |ctx| harness.studio.studio_transport(ctx),
    );
}

fn finish_tempo_wheel(harness: &mut TransportHarness) {
    harness.time += 0.3;
    harness.raw(vec![]);
}

fn opening_bpm(harness: &TransportHarness) -> f64 {
    harness
        .studio
        .project
        .tempo_map
        .tempo_at(MusicalTime::ZERO)
        .unwrap()
        .bpm()
}

fn assert_bpm(harness: &TransportHarness, expected: f64) {
    assert!(
        (opening_bpm(harness) - expected).abs() < 1e-5,
        "{} opening BPM, expected {expected}",
        opening_bpm(harness)
    );
}

#[test]
fn tempo_lcd_wheel_steps_clamps_and_undoes_in_both_views() {
    for view in [View::Arrangement, View::Session] {
        let mut h = TransportHarness::new(view, 1540.0, 1.0);
        let at = MusicalTime::from_ticks(4 * PPQ);
        h.studio
            .project
            .tempo_map
            .insert(at, Tempo::from_bpm(98.0).unwrap())
            .unwrap();
        h.studio.playhead_frame = 10 * 48_000;
        let original = h.studio.project.clone();
        h.studio.history = ProjectHistory::new(&original);
        h.settle();
        let pos = tempo_lcd_center(&h);
        let selection = EditorSelection::default();
        tempo_wheel_at(&mut h, pos, egui::MouseWheelUnit::Line, 1.0, false);
        assert_eq!(h.ctx.input(|i| i.raw_scroll_delta), Vec2::ZERO);
        finish_tempo_wheel(&mut h);
        assert_bpm(&h, 121.0);
        h.studio
            .history
            .observe(&mut h.studio.project, selection.clone(), false);
        tempo_wheel_at(&mut h, pos, egui::MouseWheelUnit::Point, -40.0, false);
        finish_tempo_wheel(&mut h);
        assert_bpm(&h, 120.0);
        h.studio
            .history
            .observe(&mut h.studio.project, selection.clone(), false);
        tempo_wheel_at(&mut h, pos, egui::MouseWheelUnit::Line, 1.0, true);
        finish_tempo_wheel(&mut h);
        assert_bpm(&h, 120.1);
        h.studio
            .history
            .observe(&mut h.studio.project, selection.clone(), false);
        tempo_wheel_at(&mut h, pos, egui::MouseWheelUnit::Line, -1.0, true);
        finish_tempo_wheel(&mut h);
        assert_bpm(&h, 120.0);
        h.studio
            .history
            .observe(&mut h.studio.project, selection.clone(), false);
        assert_eq!(h.studio.project.tempo_map.tempo_at(at).unwrap().bpm(), 98.0);
        assert_eq!(h.studio.history.undo_len(), 4);
        h.studio
            .history
            .undo(&mut h.studio.project, selection.clone());
        assert_bpm(&h, 120.1);
        h.studio.history.redo(&mut h.studio.project, selection);
        assert_bpm(&h, 120.0);
        tempo_wheel_at(&mut h, pos, egui::MouseWheelUnit::Line, 1000.0, false);
        finish_tempo_wheel(&mut h);
        assert_bpm(&h, 300.0);
        tempo_wheel_at(&mut h, pos, egui::MouseWheelUnit::Line, -1000.0, false);
        finish_tempo_wheel(&mut h);
        assert_bpm(&h, 20.0);
    }
}

#[test]
fn tempo_lcd_wheel_keeps_pointer_off_and_recording_locked() {
    for view in [View::Arrangement, View::Session] {
        let mut h = TransportHarness::new(view, 1540.0, 1.0);
        let pos = tempo_lcd_center(&h);
        let off = Pos2::new(pos.x, 700.0);
        tempo_wheel_at(&mut h, off, egui::MouseWheelUnit::Line, 1.0, false);
        assert_bpm(&h, 120.0);
        assert_ne!(h.ctx.input(|i| i.raw_scroll_delta), Vec2::ZERO);
        install_recording_fixture(&mut h);
        let locked_pos = tempo_lcd_center(&h);
        tempo_wheel_at(&mut h, locked_pos, egui::MouseWheelUnit::Line, 3.0, true);
        assert_bpm(&h, 120.0);
        assert!(h.studio.midi_take_present());
        assert!(!h.studio.dirty);
        h.studio.midi_take = None;
        h.settle();
        tempo_wheel_at(&mut h, pos, egui::MouseWheelUnit::Line, 1.0, false);
        finish_tempo_wheel(&mut h);
        assert_bpm(&h, 121.0);
    }
}

#[test]
fn tempo_lcd_wheel_does_not_interfere_with_held_pointer_or_tap() {
    for view in [View::Arrangement, View::Session] {
        let mut h = TransportHarness::new(view, 1540.0, 1.0);
        let pos = tempo_lcd_center(&h);
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        h.raw(vec![egui::Event::PointerMoved(pos), button(true)]);
        tempo_wheel_at(&mut h, pos, egui::MouseWheelUnit::Line, 1.0, false);
        finish_tempo_wheel(&mut h);
        assert_bpm(&h, 120.0);
        h.raw(vec![button(false)]);
        h.studio.history = ProjectHistory::new(&h.studio.project);
        let selection = EditorSelection::default();
        let now = Instant::now() + Duration::from_secs(3600);
        h.studio.tap_tempo(now - Duration::from_millis(600));
        assert!(h.studio.tap_tempo(now));
        assert_bpm(&h, 100.0);
        h.studio
            .history
            .observe(&mut h.studio.project, selection.clone(), true);
        let prior_tap_count = h.studio.tap.taps.len();
        tempo_wheel_at(&mut h, pos, egui::MouseWheelUnit::Line, 1.0, false);
        finish_tempo_wheel(&mut h);
        assert_bpm(&h, 101.0);
        assert_eq!(h.studio.tap.taps.len(), prior_tap_count);
        assert!(h.studio.tap.burst_active(Instant::now()));
        h.studio
            .history
            .observe(&mut h.studio.project, selection.clone(), true);
        assert_eq!(h.studio.history.undo_len(), 0, "held TAP not committed");
        h.studio.tap.taps.clear();
        h.studio
            .history
            .observe(&mut h.studio.project, selection.clone(), false);
        assert_eq!(h.studio.history.undo_len(), 1);
        h.studio.history.undo(&mut h.studio.project, selection);
        assert_bpm(&h, 120.0);
    }
}

#[test]
fn tempo_lcd_drag_still_edits_opening_tempo() {
    for view in [View::Arrangement, View::Session] {
        let mut h = TransportHarness::new(view, 1540.0, 1.0);
        let at = MusicalTime::from_ticks(4 * PPQ);
        h.studio
            .project
            .tempo_map
            .insert(at, Tempo::from_bpm(98.0).unwrap())
            .unwrap();
        let pos = tempo_lcd_center(&h);
        let button = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        h.raw(vec![egui::Event::PointerMoved(pos), button(pos, true)]);
        let next = pos - Vec2::new(0.0, 16.0);
        h.raw(vec![egui::Event::PointerMoved(next)]);
        h.raw(vec![button(next, false)]);
        assert_bpm(&h, 124.0);
        assert_eq!(h.studio.project.tempo_map.tempo_at(at).unwrap().bpm(), 98.0);
    }
}

#[test]
fn tempo_lcd_wheel_burst_retains_tiny_fine_points_until_one_commit() {
    let mut h = TransportHarness::new(View::Arrangement, 1540.0, 1.0);
    let pos = tempo_lcd_center(&h);
    let selection = EditorSelection::default();
    h.studio.history = ProjectHistory::new(&h.studio.project);
    for _ in 0..40 {
        tempo_wheel_at(&mut h, pos, egui::MouseWheelUnit::Point, 1.0, true);
        assert_bpm(&h, 120.0);
        h.studio
            .history
            .observe(&mut h.studio.project, selection.clone(), false);
    }
    assert_eq!(h.studio.history.undo_len(), 0);
    h.time += 0.3;
    h.raw(vec![]);
    assert_bpm(&h, 120.1);
    h.studio
        .history
        .observe(&mut h.studio.project, selection.clone(), false);
    assert_eq!(h.studio.history.undo_len(), 1);
    h.studio.history.undo(&mut h.studio.project, selection);
    assert_bpm(&h, 120.0);
}

#[test]
fn tempo_lcd_wheel_burst_does_not_restart_playback_per_wheel_frame() {
    let mut h = TransportHarness::new(View::Arrangement, 1540.0, 1.0);
    h.studio.backend = Backend::Alsa;
    h.studio.playing = true;
    h.studio.playback_view = View::Arrangement;
    let instance = h.studio.playback_instance;
    let pos = tempo_lcd_center(&h);
    for _ in 0..3 {
        tempo_wheel_at(&mut h, pos, egui::MouseWheelUnit::Line, 1.0, false);
        assert_eq!(h.studio.playback_instance, instance, "no restart mid-burst");
        assert_bpm(&h, 120.0);
    }
    h.time += 0.3;
    h.raw(vec![]);
    assert_bpm(&h, 123.0);
    assert_eq!(
        h.studio.playback_instance,
        instance + 1,
        "one restart for completed burst"
    );
    h.time += 0.3;
    h.raw(vec![]);
    assert_eq!(
        h.studio.playback_instance,
        instance + 1,
        "no repeated restart"
    );
    h.studio.stop_playback();
}

#[test]
fn tempo_lcd_wheel_burst_external_record_keeps_committed_clock() {
    let mut h = TransportHarness::new(View::Arrangement, 1540.0, 1.0);
    let mut track = Track::new(1, "Keys", TrackKind::Midi);
    track.armed = true;
    h.studio.project.tracks.push(track);
    h.studio.selected_track = Some(1);
    h.studio.computer_keyboard = true;
    h.studio.project.count_in_bars = 0;
    h.studio.playing = true;
    h.studio.playback_view = View::Arrangement;
    let pos = tempo_lcd_center(&h);
    tempo_wheel_at(&mut h, pos, egui::MouseWheelUnit::Line, 1.0, false);
    assert_bpm(&h, 120.0);
    // Use the real mapped transport action with the existing synthetic-clock
    // test guard, rather than a physical MIDI port or an invented take.
    let previous = TEST_TRANSPORT_ENABLED.with(|enabled| enabled.replace(true));
    h.studio.midi_transport_action(TransportAction::Record);
    TEST_TRANSPORT_ENABLED.with(|enabled| enabled.set(previous));
    let take = h
        .studio
        .midi_take
        .as_ref()
        .expect("mapped Record starts a MIDI take");
    assert_eq!(
        take.tempo_map.tempo_at(MusicalTime::ZERO).unwrap().bpm(),
        120.0
    );
    h.time += 0.3;
    h.raw(vec![]);
    assert_bpm(&h, 120.0);
    assert!(h.studio.midi_take_present());
}

#[test]
fn tempo_lcd_wheel_burst_does_not_leak_into_replaced_project() {
    let mut h = TransportHarness::new(View::Arrangement, 1540.0, 1.0);
    let pos = tempo_lcd_center(&h);
    tempo_wheel_at(&mut h, pos, egui::MouseWheelUnit::Line, 2.0, false);
    assert_bpm(&h, 120.0);
    let replacement = Project::new("replacement", Tempo::from_bpm(90.0).unwrap());
    assert!(
        h.studio
            .install_project_at(None, replacement, HashMap::new(), Vec::new())
    );
    h.time += 0.3;
    h.raw(vec![]);
    assert_bpm(&h, 90.0);
    assert!(!h.studio.dirty);
}

fn click_transport_before_wheel_idle(h: &mut TransportHarness, label: &str) {
    let output = h.raw(vec![]);
    let pos = if label == "●" {
        // Record is a painted circle, not text in the UI font.
        let block = h.layout().outer;
        let metrics = h.metrics();
        let center = Pos2::new(
            block.left() - metrics.spacing - metrics.transport_key * 0.5,
            block.center().y,
        );
        assert!(output.shapes.iter().any(|shape| matches!(
            &shape.shape, egui::epaint::Shape::Circle(circle) if circle.center.distance(center) < 1.0
        )), "painted Record circle at {center:?}");
        center
    } else {
        label_rect(&output, label).center()
    };
    let button = |pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    h.raw(vec![egui::Event::PointerMoved(pos), button(true)]);
    h.raw(vec![button(false)]);
}

#[test]
fn tempo_lcd_wheel_burst_local_play_stop_commit_once_and_preview_is_visible() {
    let mut h = TransportHarness::new(View::Arrangement, 1540.0, 1.0);
    h.studio.backend = Backend::Alsa;
    let pos = tempo_lcd_center(&h);
    let instance = h.studio.playback_instance;
    tempo_wheel_at(&mut h, pos, egui::MouseWheelUnit::Line, 2.0, false);
    assert_bpm(&h, 120.0);
    let output = h.raw(vec![]);
    let preview_label = label_rect(
        &output,
        "O\u{2009}P\u{2009}E\u{2009}N\u{2009}I\u{2009}N\u{2009}G",
    );
    let lcd = h
        .ctx
        .read_response(egui::Id::new("tempo_lcd_bpm"))
        .unwrap()
        .rect;
    assert!(
        lcd.contains_rect(preview_label),
        "opening preview label fits LCD"
    );
    click_transport_before_wheel_idle(&mut h, "▶");
    assert_bpm(&h, 122.0);
    assert_eq!(h.studio.playback_instance, instance + 1);
    finish_tempo_wheel(&mut h);
    assert_eq!(h.studio.playback_instance, instance + 1);
    // The test can model playback even if the private output backend could
    // not open. Stop must apply the pending edit, not restart twice.
    h.studio.playing = true;
    h.studio.playback_view = View::Arrangement;
    tempo_wheel_at(&mut h, pos, egui::MouseWheelUnit::Line, 1.0, false);
    assert_bpm(&h, 122.0);
    click_transport_before_wheel_idle(&mut h, "■");
    assert_bpm(&h, 123.0);
    assert!(!h.studio.playing);
    assert_eq!(h.studio.playback_instance, instance + 2);
    finish_tempo_wheel(&mut h);
    assert_eq!(h.studio.playback_instance, instance + 2);
}

#[test]
fn tempo_lcd_wheel_burst_local_record_cancels_preview_before_take() {
    let mut h = TransportHarness::new(View::Arrangement, 1540.0, 1.0);
    let mut track = Track::new(1, "Keys", TrackKind::Midi);
    track.armed = true;
    h.studio.project.tracks.push(track);
    h.studio.selected_track = Some(1);
    h.studio.computer_keyboard = true;
    h.studio.project.count_in_bars = 0;
    h.studio.playing = true;
    h.studio.playback_view = View::Arrangement;
    let pos = tempo_lcd_center(&h);
    tempo_wheel_at(&mut h, pos, egui::MouseWheelUnit::Line, 1.0, false);
    assert_bpm(&h, 120.0);
    let previous = TEST_TRANSPORT_ENABLED.with(|enabled| enabled.replace(true));
    click_transport_before_wheel_idle(&mut h, "●");
    TEST_TRANSPORT_ENABLED.with(|enabled| enabled.set(previous));
    let take = h
        .studio
        .midi_take
        .as_ref()
        .expect("local Record starts a MIDI take");
    assert_eq!(
        take.tempo_map.tempo_at(MusicalTime::ZERO).unwrap().bpm(),
        120.0
    );
    assert!(h.studio.status.contains("tempo scroll preview canceled"));
    finish_tempo_wheel(&mut h);
    assert_bpm(&h, 120.0);
}

#[test]
fn tempo_lcd_wheel_burst_external_play_stop_cancel_stale_preview() {
    let mut h = TransportHarness::new(View::Arrangement, 1540.0, 1.0);
    h.studio.backend = Backend::Alsa;
    let pos = tempo_lcd_center(&h);
    let instance = h.studio.playback_instance;
    tempo_wheel_at(&mut h, pos, egui::MouseWheelUnit::Line, 1.0, false);
    h.studio.midi_transport_action(TransportAction::Play);
    finish_tempo_wheel(&mut h);
    assert_bpm(&h, 120.0);
    assert_eq!(h.studio.playback_instance, instance + 1);
    assert!(h.studio.status.contains("tempo scroll preview canceled"));
    h.studio.playing = true;
    h.studio.playback_view = View::Arrangement;
    tempo_wheel_at(&mut h, pos, egui::MouseWheelUnit::Line, 1.0, false);
    h.studio.midi_transport_action(TransportAction::Stop);
    finish_tempo_wheel(&mut h);
    assert_bpm(&h, 120.0);
    assert_eq!(h.studio.playback_instance, instance + 2);
    assert!(h.studio.status.contains("tempo scroll preview canceled"));
}

#[test]
fn take_presence_questions_follow_the_take_fields() {
    let mut h = TransportHarness::new(View::Arrangement, 1540.0, 1.0);
    assert!(!h.studio.audio_take_present());
    assert!(!h.studio.midi_take_present());
    install_recording_fixture(&mut h);
    assert!(h.studio.midi_take_present());
    assert_eq!(h.studio.midi_take_present(), h.studio.midi_take.is_some());
    h.studio.midi_take = None;
    assert!(!h.studio.midi_take_present());
}

fn tempo_drag_by(harness: &mut TransportHarness, up: f32, shift: bool) {
    let pos = tempo_lcd_center(harness);
    let modifiers = egui::Modifiers {
        shift,
        ..Default::default()
    };
    let button = |pos, pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers,
    };
    let end = pos - Vec2::new(0.0, up);
    for events in [
        vec![egui::Event::PointerMoved(pos), button(pos, true)],
        vec![egui::Event::PointerMoved(end)],
        vec![button(end, false)],
    ] {
        harness.time += 0.016;
        let _ = harness.ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(
                    Pos2::ZERO,
                    Vec2::new(harness.width, 900.0),
                )),
                time: Some(harness.time),
                modifiers,
                events,
                ..Default::default()
            },
            |ctx| harness.studio.studio_transport(ctx),
        );
    }
    // Keep the next press from counting as a double click.
    harness.time += 1.0;
    harness.raw(vec![]);
}

fn set_opening_bpm(harness: &mut TransportHarness, bpm: f64) {
    harness
        .studio
        .project
        .tempo_map
        .insert(MusicalTime::ZERO, Tempo::from_bpm(bpm).unwrap())
        .unwrap();
    harness.studio.dirty = false;
    harness.settle();
}

#[test]
fn tempo_lcd_drag_steps_and_clamps_in_both_views() {
    for view in [View::Arrangement, View::Session] {
        let mut h = TransportHarness::new(view, 1540.0, 1.0);
        set_opening_bpm(&mut h, 120.0);
        tempo_drag_by(&mut h, 16.0, false);
        assert_bpm(&h, 124.0);
        tempo_drag_by(&mut h, -16.0, false);
        assert_bpm(&h, 120.0);
        // Shift drag keeps 0.05 BPM steps.
        tempo_drag_by(&mut h, 7.0, true);
        assert_bpm(&h, 120.35);
        set_opening_bpm(&mut h, 298.0);
        tempo_drag_by(&mut h, 40.0, false);
        assert_bpm(&h, 300.0);
        set_opening_bpm(&mut h, 22.0);
        tempo_drag_by(&mut h, -40.0, false);
        assert_bpm(&h, 20.0);
    }
}

/// MIDI import allows up to 999 BPM and a tempo point can be typed wider
/// still, so the LCD must not snap such a tempo into 20-300 the wrong way.
#[test]
fn tempo_lcd_never_moves_an_out_of_range_tempo_against_the_gesture() {
    for view in [View::Arrangement, View::Session] {
        for (start, toward_range) in [(400.0, -1.0_f32), (10.0, 1.0), (333.333_333, -1.0)] {
            let mut h = TransportHarness::new(view, 1540.0, 1.0);
            set_opening_bpm(&mut h, start);
            let pos = tempo_lcd_center(&h);
            let line = egui::MouseWheelUnit::Line;
            tempo_wheel_at(&mut h, pos, line, -toward_range, false);
            finish_tempo_wheel(&mut h);
            assert_bpm(&h, start);
            assert!(!h.studio.dirty, "a clamped notch changes nothing");
            tempo_drag_by(&mut h, -toward_range * 16.0, false);
            assert_bpm(&h, start);
            assert!(!h.studio.dirty, "a clamped drag changes nothing");
            let stepped = start + f64::from(toward_range);
            tempo_wheel_at(&mut h, pos, line, toward_range, false);
            finish_tempo_wheel(&mut h);
            assert!(
                (opening_bpm(&h) - stepped).abs() < 0.05,
                "one notch from {start} gave {}",
                opening_bpm(&h)
            );
            let before = opening_bpm(&h);
            tempo_drag_by(&mut h, toward_range * 16.0, false);
            assert!((opening_bpm(&h) - before - 4.0 * f64::from(toward_range)).abs() < 0.05);
        }
    }
}

#[test]
fn tempo_lcd_shows_one_decimal() {
    for (bpm, text) in [
        (20.0, "020.0"),
        (120.1, "120.1"),
        (120.35000001, "120.4"),
        (300.0, "300.0"),
        (999.0, "999.0"),
    ] {
        assert_eq!(tempo_lcd_text(bpm), text);
    }
}

#[test]
fn tempo_lcd_edits_survive_reopen_in_both_views() {
    for view in [View::Arrangement, View::Session] {
        let mut h = TransportHarness::new(view, 1540.0, 1.0);
        let later = MusicalTime::from_ticks(4 * PPQ);
        set_opening_bpm(&mut h, 120.0);
        h.studio
            .project
            .tempo_map
            .insert(later, Tempo::from_bpm(98.0).unwrap())
            .unwrap();
        let pos = tempo_lcd_center(&h);
        tempo_wheel_at(&mut h, pos, egui::MouseWheelUnit::Line, 1.0, false);
        finish_tempo_wheel(&mut h);
        tempo_drag_by(&mut h, 7.0, true);
        assert_bpm(&h, 121.35);
        let bytes = daw_core::project_to_json(&h.studio.project, true).unwrap();
        let loaded = daw_core::load_project_bytes(&bytes).unwrap().project;
        let mut reopened = TransportHarness::new(view, 1540.0, 1.0);
        reopened.studio.project = loaded;
        reopened.settle();
        assert_bpm(&reopened, 121.35);
        assert_eq!(
            reopened
                .studio
                .project
                .tempo_map
                .tempo_at(later)
                .unwrap()
                .bpm(),
            98.0
        );
    }
}
