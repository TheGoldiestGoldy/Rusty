// SPDX-License-Identifier: GPL-3.0-or-later
// UX19-01 transport layout diagnostics and regressions.

#[cfg(test)]
mod transport_layout_tests {
    use super::*;

    const WIDTHS: [f32; 13] = [
        980.0, 1280.0, 1459.0, 1460.0, 1485.0, 1486.0, 1499.0, 1500.0, 1639.0, 1640.0, 1665.0, 1666.0, 1920.0,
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
            ctx.set_pixels_per_point(ppp);
            let mut studio = Studio::with_project(48_000, Studio::empty_project());
            studio.view = view;
            let mut harness = Self { ctx, studio, width, ppp, time: 0.0 };
            harness.settle();
            harness
        }

        fn raw(&mut self, events: Vec<egui::Event>) -> egui::FullOutput {
            self.time += 0.016;
            self.ctx.set_pixels_per_point(self.ppp);
            self.ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(self.width, 900.0))),
                    time: Some(self.time),
                    events,
                    ..Default::default()
                },
                |ctx| self.studio.studio_transport(ctx),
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
                .data(|data| data.get_temp::<TransportBlockLayout>(egui::Id::new("ux19_01_transport_layout")))
                .expect("transport block layout was painted")
        }

        fn ids(&self) -> Vec<(TransportKeyId, egui::Id)> {
            self.ctx
                .data(|data| data.get_temp::<Vec<(TransportKeyId, egui::Id)>>(egui::Id::new("ux19_01_transport_ids")))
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

        fn hover_help_at(&mut self, pos: Pos2) -> Option<(String, String)> {
            for index in 0..4 {
                self.time += 0.2 + f64::from(index) * 0.01;
                let _ = self.ctx.run(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(self.width, 900.0))),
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
        assert!(cell.contains_rect(label), "{context}: {name} {label:?} outside {cell:?}");
        assert!(label.left() - cell.left() >= 9.0, "{context}: {name} left padding {}", label.left() - cell.left());
        assert!(cell.right() - label.right() >= 9.0, "{context}: {name} right padding {}", cell.right() - label.right());
        assert!(label.top() - cell.top() >= 4.0, "{context}: {name} top padding {}", label.top() - cell.top());
        assert!(cell.bottom() - label.bottom() >= 4.0, "{context}: {name} bottom padding {}", cell.bottom() - label.bottom());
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
            vec![TransportKeyId::Count, TransportKeyId::Punch, TransportKeyId::Auto, TransportKeyId::Click]
        } else {
            vec![TransportKeyId::Count, TransportKeyId::Auto, TransportKeyId::Punch, TransportKeyId::Loop, TransportKeyId::Click]
        }
    }

    fn assert_layout_geometry(layout: &TransportBlockLayout, view: View, context: &str) {
        assert!(close(layout.row_height, 20.0), "{context}: row height {}", layout.row_height);
        assert!(close(layout.outer.height(), 40.0), "{context}: group height {}", layout.outer.height());
        let top = layout.top_row();
        let bottom = layout.bottom_row();
        assert!(close(top.bottom(), bottom.top()), "{context}: rows do not join");
        assert!(close(top.top(), layout.outer.top()) && close(bottom.bottom(), layout.outer.bottom()));
        // Every cell touches the group boundary or a shared edge, with no gaps.
        match view {
            View::Arrangement => {
                assert!(layout.loop_key.is_none());
                assert!(close(layout.count.left(), layout.outer.left()));
                assert!(close(layout.punch.left(), layout.outer.left()));
                assert!(close(layout.count.right(), layout.auto.left()));
                assert!(close(layout.punch.right(), layout.click.left()));
                assert!(close(layout.count.right(), layout.punch.right()), "Arrangement shares its column edge");
                assert!(close(layout.auto.right(), layout.outer.right()));
                assert!(close(layout.click.right(), layout.outer.right()));
                assert!(close(layout.auto.right(), layout.click.right()), "Arrangement outer edges align");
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
                assert!(close(layout.click.right(), loop_key.right()), "Session outer edges align");
            }
        }
        for (id, rect) in layout.cells() {
            let in_top = close(rect.top(), top.top()) && close(rect.bottom(), top.bottom());
            let in_bottom = close(rect.top(), bottom.top()) && close(rect.bottom(), bottom.bottom());
            assert!(in_top || in_bottom, "{context}: {id:?} {rect:?} is outside the two rows");
            assert!(close(rect.left(), layout.outer.left()) || close(rect.right(), layout.outer.right())
                || layout.cells().iter().any(|(other, r)| *other != id && (close(r.right(), rect.left()) || close(r.left(), rect.right()))),
                "{context}: {id:?} has a free edge");
            assert!(rect.width() >= 29.0, "{context}: {id:?} too narrow: {}", rect.width());
        }
    }

    #[test]
    fn transport_block_is_contiguous_and_padded_across_views_widths_and_scales() {
        for view in [View::Arrangement, View::Session] {
            for ppp in SCALES {
                for width in WIDTHS {
                    let mut harness = TransportHarness::new(view, width, ppp);
                    harness.studio.project.count_in_bars = 4;
                    let output = harness.settle();
                    let layout = harness.layout();
                    let context = format!(
                        "{} width={width} ppp={ppp}",
                        if matches!(view, View::Arrangement) { "Arrangement" } else { "Session" }
                    );
                    assert_layout_geometry(&layout, view, &context);
                    let metrics = harness.metrics();
                    // These probe widths straddle the actual rendered compact breakpoints.
                    if width == 1485.0 {
                        assert_eq!(metrics, TopBarMetrics::for_width(1459.0), "just below compact breakpoint");
                    } else if width == 1486.0 {
                        assert_eq!(metrics, TopBarMetrics::for_width(1460.0), "just above narrow breakpoint");
                    } else if width == 1665.0 {
                        assert_eq!(metrics, TopBarMetrics::for_width(1639.0), "just below wide breakpoint");
                    } else if width == 1666.0 {
                        assert_eq!(metrics, TopBarMetrics::for_width(1640.0), "just above compact breakpoint");
                    }
                    if matches!(view, View::Arrangement) {
                        let legacy = metrics.count_key + metrics.spacing + metrics.click_key;
                        if legacy >= 125.0 {
                            // Wide Arrangement footprint keeps the existing OLED gap boundary (1864 px).
                            assert!(close(layout.outer.width(), 125.0), "{context}: wide width {}", layout.outer.width());
                        }
                        assert!(layout.outer.width() >= legacy - 0.02, "{context}: Arrangement shrank below legacy {legacy}: {}", layout.outer.width());
                        assert!(layout.outer.width() <= 125.0 + 0.02, "{context}: Arrangement footprint grew past the wide footprint: {}", layout.outer.width());
                    } else {
                        let legacy = metrics.count_key + metrics.spacing + metrics.automation_key + metrics.spacing + metrics.click_key;
                        assert!(layout.outer.width() >= legacy - 0.02, "{context}: Session shrank below legacy {legacy}: {}", layout.outer.width());
                        if legacy >= 158.0 {
                            assert!(close(layout.outer.width(), legacy), "{context}: Session footprint {} vs legacy {legacy}", layout.outer.width());
                        }
                    }
                    // Shared outer edges and painted faces tile the whole block.
                    let count = rect_shape(&output, layout.count);
                    assert_eq!(count.fill, EG_EMBER_LO, "{context}: COUNT 4 is lit");
                    assert_eq!(count.corner_radius.nw, EG_KEY_RADIUS);
                    assert_eq!(count.corner_radius.ne, 0);
                    let auto = rect_shape(&output, layout.auto);
                    assert_eq!(auto.fill, EG_CARBON);
                    assert_eq!(auto.corner_radius.ne, if matches!(view, View::Arrangement) { EG_KEY_RADIUS } else { 0 });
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
                    assert_label_fits(layout.count, label_rect(&output, "COUNT 4"), "COUNT 4", &context);
                    assert_label_fits(layout.auto, label_rect(&output, "AUTO"), "AUTO", &context);
                    assert_label_fits(layout.punch, label_rect(&output, "PUNCH"), "PUNCH", &context);
                    assert_label_fits(layout.click, label_rect(&output, "CLICK"), "CLICK", &context);
                    if let Some(loop_key) = layout.loop_key {
                        assert_label_fits(loop_key, label_rect(&output, "⟲"), "Loop", &context);
                    }
                    // Exactly one divider line per shared edge (plus the outer border).
                    let mut vertical = Vec::new();
                    let mut horizontal = Vec::new();
                    for clipped in &output.shapes {
                        if let egui::epaint::Shape::LineSegment { points, stroke } = &clipped.shape
                            && stroke.color == EG_LINE2
                            && stroke.width == 1.0
                            && layout.outer.expand(0.5).contains(points[0])
                            && layout.outer.expand(0.5).contains(points[1])
                        {
                            if close(points[0].x, points[1].x) {
                                vertical.push((points[0].x, (points[0].y - points[1].y).abs(), points[0].y.min(points[1].y), points[0].y.max(points[1].y)));
                            } else if close(points[0].y, points[1].y) {
                                horizontal.push((points[0].y, (points[0].x - points[1].x).abs(), points[0].x.min(points[1].x), points[0].x.max(points[1].x)));
                            }
                        }
                    }
                    let expected_vertical = if matches!(view, View::Arrangement) { 1 } else { 3 };
                    assert_eq!(vertical.len(), expected_vertical, "{context}: vertical dividers {vertical:?}");
                    assert_eq!(horizontal.len(), 1, "{context}: horizontal dividers {horizontal:?}");
                    for (x, _, _, _) in &vertical {
                        assert_eq!(vertical.iter().filter(|(vx, _, _, _)| close(*vx, *x)).count(), 1, "{context}: duplicate vertical divider at {x}");
                    }
                    // No other top-row label or key overlaps the block.
                    let labels = text_shapes(&output);
                    for (text, rect) in &labels {
                        if ["COUNT 4", "AUTO", "PUNCH", "CLICK", "⟲"].contains(&text.as_str()) {
                            continue;
                        }
                        assert!(!layout.outer.intersects(*rect), "{context}: neighbour label {text:?} overlaps block: {rect:?}");
                        assert!(!layout.outer.contains_rect(*rect), "{context}: neighbour label {text:?} sits inside block");
                    }
                    let ids = harness.ids();
                    assert_eq!(ids.iter().map(|(id, _)| *id).collect::<Vec<_>>(), expected_interaction_order(view), "{context}: interaction order");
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
    }

    fn snapshot(studio: &Studio) -> TransportState {
        TransportState {
            count: studio.project.count_in_bars,
            armed: studio.automation_armed,
            punch: studio.project.punch_range.filter(|range| range.is_valid()).map(|range| {
                (range.start.ticks(), range.end.ticks(), range.enabled)
            }),
            click: studio.project.metronome_enabled,
            loop_state: studio.project.arrangement_loop.filter(|range| range.is_valid()).map(|range| {
                (range.start.ticks(), range.end.ticks(), range.enabled)
            }),
            playhead: studio.playhead_frame,
            playing: studio.playing,
        }
    }

    fn check_only_target_changed(before: &TransportState, after: &TransportState, target: TransportKeyId, context: &str) {
        assert_eq!(before.playhead, after.playhead, "{context}: {target:?} moved the playhead");
        assert_eq!(before.playing, after.playing, "{context}: {target:?} changed playback");
        match target {
            TransportKeyId::Count => {
                let next = if before.count == 0 { 1 } else if before.count == 4 { 0 } else { before.count * 2 };
                assert_eq!(after.count, next, "{context}: COUNT cycle");
                assert_eq!(after.armed, before.armed, "{context}: COUNT changed AUTO");
                assert_eq!(after.punch, before.punch, "{context}: COUNT changed PUNCH");
                assert_eq!(after.click, before.click, "{context}: COUNT changed CLICK");
                assert_eq!(after.loop_state, before.loop_state, "{context}: COUNT changed Loop");
            }
            TransportKeyId::Auto => {
                assert_ne!(after.armed, before.armed, "{context}: AUTO did not arm");
                assert_eq!(after.count, before.count, "{context}: AUTO changed COUNT");
                assert_eq!(after.punch, before.punch, "{context}: AUTO changed PUNCH");
                assert_eq!(after.click, before.click, "{context}: AUTO changed CLICK");
                assert_eq!(after.loop_state, before.loop_state, "{context}: AUTO changed Loop");
            }
            TransportKeyId::Punch => {
                assert!(after.punch.is_some() && after.punch != before.punch, "{context}: PUNCH did not toggle: {before:?} -> {after:?}");
                assert_eq!(after.count, before.count, "{context}: PUNCH changed COUNT");
                assert_eq!(after.armed, before.armed, "{context}: PUNCH changed AUTO");
                assert_eq!(after.click, before.click, "{context}: PUNCH changed CLICK");
                assert_eq!(after.loop_state, before.loop_state, "{context}: PUNCH changed Loop");
            }
            TransportKeyId::Click => {
                assert_ne!(after.click, before.click, "{context}: CLICK did not toggle");
                assert_eq!(after.count, before.count, "{context}: CLICK changed COUNT");
                assert_eq!(after.armed, before.armed, "{context}: CLICK changed AUTO");
                assert_eq!(after.punch, before.punch, "{context}: CLICK changed PUNCH");
                assert_eq!(after.loop_state, before.loop_state, "{context}: CLICK changed Loop");
            }
            TransportKeyId::Loop => {
                assert!(after.loop_state.is_some() && after.loop_state != before.loop_state, "{context}: Loop did not toggle: {before:?} -> {after:?}");
                assert_eq!(after.count, before.count, "{context}: Loop changed COUNT");
                assert_eq!(after.armed, before.armed, "{context}: Loop changed AUTO");
                assert_eq!(after.punch, before.punch, "{context}: Loop changed PUNCH");
                assert_eq!(after.click, before.click, "{context}: Loop changed CLICK");
            }
        }
    }

    fn cell_at(layout: &TransportBlockLayout, pos: Pos2) -> TransportKeyId {
        let hits: Vec<_> = layout.cells().into_iter().filter(|(_, rect)| rect.contains(pos)).map(|(id, _)| id).collect();
        assert_eq!(hits.len(), 1, "point {pos:?} should hit exactly one cell, got {hits:?}");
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
                        if matches!(view, View::Arrangement) { "Arrangement" } else { "Session" }
                    );
                    let layout = harness.layout();
                    assert_layout_geometry(&layout, view, &context);
                    // Cycle COUNT off -> 1 -> 2 -> 4 -> off with real clicks at the key centre.
                    for state in [1_u8, 2, 4, 0] {
                        harness.click(layout.count.center());
                        assert_eq!(harness.studio.project.count_in_bars, state, "{context}: count cycle");
                        let output = harness.settle();
                        let label = if state == 0 { "COUNT".to_owned() } else { format!("COUNT {state}") };
                        let rect = label_rect(&output, &label);
                        assert_label_fits(layout.count, rect, &label, &context);
                        assert_eq!(harness.layout(), layout, "{context}: count label changed geometry");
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
                            assert!(rect.contains(pos), "{context}: corner {pos:?} outside {id:?} {rect:?}");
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
                        for x in [layout.count.right(), layout.auto.right(), layout.punch.right()] {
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
                    assert_layout_geometry(&layout, view, &format!("live resize {width}->{resized_width}"));
                    assert_eq!(harness.ids().iter().map(|(id, _)| *id).collect::<Vec<_>>(), expected_interaction_order(view), "live resize interaction order");
                    assert_label_fits(
                        layout.count,
                        label_rect(&output, &format!("COUNT {}", harness.studio.project.count_in_bars).replace("COUNT 0", "COUNT")),
                        "COUNT",
                        "live resize",
                    );
                    // Switching views keeps the block contiguous and interactive.
                    let other = if matches!(view, View::Arrangement) { View::Session } else { View::Arrangement };
                    let output = harness.set_view(other);
                    let layout = harness.layout();
                    assert_layout_geometry(&layout, other, "live view switch");
                    assert_eq!(harness.ids().iter().map(|(id, _)| *id).collect::<Vec<_>>(), expected_interaction_order(other), "live view switch interaction order");
                    if matches!(other, View::Session) {
                        assert_label_fits(layout.loop_key.unwrap(), label_rect(&output, "⟲"), "Loop", "live view switch");
                    }
                }
            }
        }
    }

    #[test]
    fn active_idle_recording_and_disabled_states_keep_geometry_and_actions() {
        for view in [View::Arrangement, View::Session] {
            for width in [980.0_f32, 1484.0, 1920.0] {
                let context = format!("{} width={width}", if matches!(view, View::Arrangement) { "Arrangement" } else { "Session" });
                let mut harness = TransportHarness::new(view, width, 1.0);
                let idle_layout = harness.layout();
                // Idle: all keys read as off.
                for id in [TransportKeyId::Count, TransportKeyId::Auto, TransportKeyId::Punch, TransportKeyId::Click] {
                    let shape = rect_shape(&harness.settle(), idle_layout.rect(id));
                    assert_eq!(shape.fill, EG_CARBON, "{context}: {id:?} idle fill");
                }
                // Active/armed states remain legible with the same geometry and padding.
                harness.studio.project.count_in_bars = 4;
                harness.studio.automation_armed = true;
                harness.studio.project.punch_range = Some(harness.studio.playhead_bar_range(1));
                harness.studio.project.metronome_enabled = true;
                harness.studio.project.arrangement_loop = Some(ArrangementLoop {
                    start: MusicalTime::ZERO,
                    end: MusicalTime::from_ticks(4 * PPQ),
                    enabled: true,
                });
                let output = harness.settle();
                let active_layout = harness.layout();
                assert_eq!(active_layout, idle_layout, "{context}: active state moved the block");
                assert_eq!(rect_shape(&output, active_layout.count).fill, EG_EMBER_LO, "{context}: COUNT armed");
                assert_eq!(rect_shape(&output, active_layout.auto).fill, Color32::from_rgb(52, 8, 8), "{context}: AUTO armed");
                assert_eq!(rect_shape(&output, active_layout.punch).fill, EG_EMBER_LO, "{context}: PUNCH armed");
                assert_eq!(rect_shape(&output, active_layout.click).fill, EG_EMBER_LO, "{context}: CLICK armed");
                if let Some(loop_key) = active_layout.loop_key {
                    assert_eq!(rect_shape(&output, loop_key).fill, EG_EMBER_LO, "{context}: Loop active");
                    assert_label_fits(loop_key, label_rect(&output, "⟲"), "Loop", &context);
                }
                assert_label_fits(active_layout.count, label_rect(&output, "COUNT 4"), "COUNT 4", &context);
                assert_label_fits(active_layout.auto, label_rect(&output, "AUTO"), "AUTO", &context);
                assert_label_fits(active_layout.punch, label_rect(&output, "PUNCH"), "PUNCH", &context);
                assert_label_fits(active_layout.click, label_rect(&output, "CLICK"), "CLICK", &context);
                // Recording: COUNT and PUNCH are disabled, AUTO and CLICK stay usable.
                harness.studio.midi_take = Some(MidiTake::new(1, 0, 48_000, daw_core::TempoMap::default()));
                let output = harness.settle();
                let layout = harness.layout();
                assert_eq!(layout, idle_layout);
                assert!(rect_shape(&output, layout.count).fill.a() < 255, "{context}: disabled COUNT is dimmed");
                assert!(rect_shape(&output, layout.punch).fill.a() < 255, "{context}: disabled PUNCH is dimmed");
                assert_eq!(rect_shape(&output, layout.auto).fill.a(), 255, "{context}: enabled AUTO keeps full contrast");
                let before = snapshot(&harness.studio);
                harness.click(layout.count.center());
                let after = snapshot(&harness.studio);
                assert_eq!(before, after, "{context}: disabled COUNT changed state while recording");
                harness.click(layout.punch.center());
                let after = snapshot(&harness.studio);
                assert_eq!(before, after, "{context}: disabled PUNCH changed state while recording");
                harness.click(layout.auto.center());
                let after = snapshot(&harness.studio);
                assert_ne!(after.armed, before.armed, "{context}: AUTO must stay usable while recording");
                harness.click(layout.click.center());
                let after = snapshot(&harness.studio);
                assert_ne!(after.click, before.click, "{context}: CLICK stays usable while recording");
            }
        }
        // Waiting-style disabled CLICK: the helper used with enabled=false ignores clicks.
        let ctx = eg_test_context();
        install_midnight_ember_theme(&ctx);
        let mut origin_layout: Option<TransportBlockLayout> = None;
        let mut disabled_clicked = true;
        for frame in 0..4 {
            let click_pos = origin_layout.as_ref().map(|layout| layout.click.center());
            let events = match frame {
                1 => vec![
                    egui::Event::PointerMoved(click_pos.expect("layout")),
                    egui::Event::PointerButton {
                        pos: click_pos.unwrap(),
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
                2 => vec![egui::Event::PointerButton {
                    pos: click_pos.unwrap(),
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                }],
                _ => vec![],
            };
            let output = ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1540.0, 900.0))),
                    time: Some(f64::from(frame) * 0.5),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default()
                        .show(ctx, |ui| {
                            let metrics = TopBarMetrics::for_width(1500.0);
                            let plan = plan_transport_block(ui, &metrics, View::Arrangement);
                            let (_, rect) = ui.allocate_space(plan.size());
                            let layout = plan.layout(rect);
                            origin_layout = Some(layout.clone());
                            let specs = vec![
                                TransportBlockKeySpec { id: TransportKeyId::Count, label: "COUNT".into(), on: false, style: EgKeyStyle::Toggle, enabled: false },
                                TransportBlockKeySpec { id: TransportKeyId::Punch, label: "PUNCH".into(), on: false, style: EgKeyStyle::Toggle, enabled: false },
                                TransportBlockKeySpec { id: TransportKeyId::Auto, label: "AUTO".into(), on: false, style: EgKeyStyle::Toggle, enabled: true },
                                TransportBlockKeySpec { id: TransportKeyId::Click, label: "CLICK".into(), on: false, style: EgKeyStyle::Toggle, enabled: false },
                            ];
                            let responses = transport_block_ui(ui, &layout, &specs);
                            disabled_clicked = responses.click.clicked();
                        });
                },
            );
            if frame == 3 {
                let shapes = text_shapes(&output);
                assert!(shapes.iter().any(|(text, _)| text == "CLICK"));
            }
        }
        assert!(!disabled_clicked, "disabled CLICK must ignore clicks");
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
                        if matches!(view, View::Arrangement) { "arrangement" } else { "session" },
                        metrics.mode_key,
                        metrics.transport_key,
                        metrics.spacing,
                    );
                    println!(
                        "OUTER x={:.2}..{:.2} y={:.2}..{:.2} size=({:.2},{:.2}) px=({:.2},{:.2})-({:.2},{:.2})",
                        layout.outer.left(), layout.outer.right(), layout.outer.top(), layout.outer.bottom(),
                        layout.outer.width(), layout.outer.height(),
                        layout.outer.left() * ppp, layout.outer.top() * ppp,
                        layout.outer.right() * ppp, layout.outer.bottom() * ppp,
                    );
                    for (id, rect) in layout.cells() {
                        let painted = rect_shape(&output, rect);
                        println!(
                            "HIT {id:?} x={:.2}..{:.2} y={:.2}..{:.2} px=({:.2},{:.2})-({:.2},{:.2})",
                            rect.left(), rect.right(), rect.top(), rect.bottom(),
                            rect.left() * ppp, rect.top() * ppp, rect.right() * ppp, rect.bottom() * ppp,
                        );
                        println!(
                            "PAINT {id:?} x={:.2}..{:.2} y={:.2}..{:.2} fill={:?} radius=({},{},{},{})",
                            painted.rect.left(), painted.rect.right(), painted.rect.top(), painted.rect.bottom(),
                            painted.fill, painted.corner_radius.nw, painted.corner_radius.ne,
                            painted.corner_radius.sw, painted.corner_radius.se,
                        );
                    }
                    let labels = text_shapes(&output);
                    for (text, rect) in labels {
                        if ["COUNT 4", "AUTO", "PUNCH", "CLICK", "⟲"].contains(&text.as_str()) {
                            println!(
                                "LABEL {text:?} x={:.2}..{:.2} y={:.2}..{:.2} size=({:.2},{:.2}) px=({:.2},{:.2})-({:.2},{:.2})",
                                rect.left(), rect.right(), rect.top(), rect.bottom(),
                                rect.width(), rect.height(),
                                rect.left() * ppp, rect.top() * ppp, rect.right() * ppp, rect.bottom() * ppp,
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
            let count_help = harness.hover_help_at(layout.count.center()).expect("COUNT help");
            assert_eq!(count_help, ("COUNT-IN".into(), "cycle off, one, two or four bars before recording.".into()));
            let auto_help = harness.hover_help_at(layout.auto.center()).expect("AUTO help");
            assert_eq!(auto_help.0, "AUTOMATION ARM");
            assert!(auto_help.1.contains("arm to record knob moves"));
            harness.studio.automation_armed = true;
            let _ = harness.settle();
            let auto_help = harness.hover_help_at(layout.auto.center()).expect("armed AUTO help");
            assert!(auto_help.1.contains("armed: while playing"));
            let punch_help = harness.hover_help_at(layout.punch.center()).expect("PUNCH help");
            assert_eq!(punch_help.0, "PUNCH");
            assert!(punch_help.1.contains("red ruler handles"));
            let click_help = harness.hover_help_at(layout.click.center()).expect("CLICK help");
            assert_eq!(click_help.0, "METRONOME");
            assert!(click_help.1.contains("scroll on the key for volume"));
            if let Some(loop_key) = layout.loop_key {
                let loop_help = harness.hover_help_at(loop_key.center()).expect("Loop help");
                assert_eq!(loop_help, ("LOOP".into(), "set whether the bracket repeats during arrangement playback.".into()));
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
                harness.studio.project.metronome_volume > volume && harness.studio.project.metronome_volume <= 1.0,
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
            assert!(!harness.ctx.wants_keyboard_input(), "clicking a key must not trap shortcuts");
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
            assert!(harness.studio.view != before_view, "Tab still switches views after a transport click");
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
            assert_eq!(harness.ctx.memory(|memory| memory.focused()), Some(second), "Tab focus order survives");
        }
    }
}
