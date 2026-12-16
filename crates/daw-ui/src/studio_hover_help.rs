// SPDX-License-Identifier: GPL-3.0-or-later
// Hover-help readout: a small LCD in the top bar that describes whatever the
// pointer is over.
//
// Sources, most specific first:
// 1. `Response::help(TITLE, body)` and `help_at(ui, rect, TITLE, body)`:
//    explicit copy with a short uppercase title.
// 2. Any plain `.on_hover_text(...)`: the tooltip egui lays out this pass is
//    read back from its paint layer, so panels written with ordinary tooltips
//    show up without changes. Their title comes from the panel region
//    (`help_region`) the pointer is in.
// The smallest hovered widget wins. Everything runs on the UI thread and only
// allocates for the one hovered widget.

const HOVER_HELP_MIN_W: f32 = 168.0;
const HOVER_HELP_MAX_W: f32 = 320.0;
const HOVER_HELP_H: f32 = 40.0;
const HOVER_HELP_HINT: &str = "point at anything for help.";
/// Delay before a floating tooltip appears in BOTH mode, like egui's own.
const HOVER_HELP_TOOLTIP_DELAY: f64 = 0.5;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum HoverHelpMode {
    /// Readout only; floating tooltips appear only when the text does not fit.
    #[default]
    Readout,
    /// Classic floating tooltips; the readout is hidden.
    Tooltips,
    /// Readout plus floating tooltips after a short rest.
    Both,
}

impl HoverHelpMode {
    const ALL: [Self; 3] = [Self::Readout, Self::Tooltips, Self::Both];

    fn key(self) -> &'static str {
        match self {
            Self::Readout => "readout",
            Self::Tooltips => "tooltips",
            Self::Both => "both",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Readout => "readout",
            Self::Tooltips => "tooltips",
            Self::Both => "readout and tooltips",
        }
    }

    fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|mode| mode.key() == text.trim())
    }

    fn shows_readout(self) -> bool {
        self != Self::Tooltips
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct HelpText {
    title: String,
    body: String,
}

/// One candidate offered during a pass. `area` ranks specificity.
#[derive(Clone, Debug)]
struct HelpCandidate {
    text: HelpText,
    area: f32,
}

/// Per-pass scratch in egui temp memory, so any `Response` can offer help
/// without a handle to the Studio.
#[derive(Clone, Debug, Default)]
struct HoverHelpPass {
    explicit: Option<HelpCandidate>,
    region: Option<(&'static str, f32)>,
}

fn hover_help_pass_id() -> egui::Id {
    egui::Id::new("rusty_hover_help_pass")
}

/// Keep the smaller (more specific) candidate; on a tie the later one wins,
/// because later widgets paint on top.
fn hover_help_offer(slot: &mut Option<HelpCandidate>, candidate: HelpCandidate) {
    if slot.as_ref().is_none_or(|current| candidate.area <= current.area) {
        *slot = Some(candidate);
    }
}

fn hover_help_record(ctx: &egui::Context, title: &str, body: &str, rect: Rect) {
    let candidate = HelpCandidate {
        text: HelpText { title: title.to_uppercase(), body: body.to_owned() },
        area: rect.area().max(1.0),
    };
    ctx.data_mut(|data| {
        let pass = data.get_temp_mut_or_default::<HoverHelpPass>(hover_help_pass_id());
        hover_help_offer(&mut pass.explicit, candidate);
    });
}

trait HoverHelpExt {
    /// Tooltip plus readout text. `title` is a short uppercase name, `body`
    /// one or two plain sentences.
    fn help(self, title: &str, body: impl AsRef<str>) -> Self;
}

impl HoverHelpExt for egui::Response {
    fn help(self, title: &str, body: impl AsRef<str>) -> Self {
        let body = body.as_ref();
        if self.hovered() || self.dragged() {
            hover_help_record(&self.ctx, title, body, self.rect);
        }
        self.on_hover_text(body)
    }
}

/// Readout text for a painted region that is not its own widget (parts of a
/// canvas, ruler bands, clip bodies). No floating tooltip.
fn help_at(ui: &egui::Ui, rect: Rect, title: &str, body: impl AsRef<str>) {
    if ui.rect_contains_pointer(rect) {
        hover_help_record(ui.ctx(), title, body.as_ref(), rect);
    }
}

/// Names the panel under the pointer. Plain tooltips inside it use this as
/// their readout title.
fn help_region(ui: &egui::Ui, rect: Rect, title: &'static str) {
    // Plain geometry: a popup or tooltip over the panel still belongs to it.
    let rect = ui.clip_rect().intersect(rect);
    if !ui.ctx().pointer_hover_pos().is_some_and(|pos| rect.contains(pos)) {
        return;
    }
    let area = rect.area();
    ui.ctx().data_mut(|data| {
        let pass = data.get_temp_mut_or_default::<HoverHelpPass>(hover_help_pass_id());
        if pass.region.is_none_or(|(_, current)| area <= current) {
            pass.region = Some((title, area));
        }
    });
}

/// Text of the tooltips egui laid out this pass, with the owning widget's
/// area. Reads only the tooltip layers, so it costs nothing when none is open.
fn hover_help_tooltip_layers(ctx: &egui::Context) -> Vec<(egui::LayerId, f32)> {
    ctx.viewport(|viewport| {
        let pass = &viewport.this_pass;
        pass.tooltips
            .widget_tooltips
            .iter()
            .flat_map(|(owner, state)| {
                let area = pass.widgets.get(*owner).map_or(f32::MAX, |widget| widget.rect.area().max(1.0));
                (0..state.tooltip_count).map(move |index| {
                    (egui::LayerId::new(egui::Order::Tooltip, egui::Tooltip::tooltip_id(*owner, index)), area)
                })
            })
            .collect()
    })
}

fn hover_help_layer_text(ctx: &egui::Context, layer: egui::LayerId) -> String {
    fn collect(shape: &egui::Shape, out: &mut String) {
        match shape {
            egui::Shape::Text(text) => {
                let text = text.galley.text().trim();
                if !text.is_empty() {
                    if !out.is_empty() {
                        out.push(' ');
                    }
                    out.push_str(text);
                }
            }
            egui::Shape::Vec(shapes) => shapes.iter().for_each(|shape| collect(shape, out)),
            _ => {}
        }
    }
    let mut out = String::new();
    ctx.graphics(|graphics| {
        if let Some(list) = graphics.get(layer) {
            list.all_entries().for_each(|clipped| collect(&clipped.shape, &mut out));
        }
    });
    out
}

fn hover_help_clear_layer(ctx: &egui::Context, layer: egui::LayerId) {
    ctx.graphics_mut(|graphics| {
        if let Some(list) = graphics.get_mut(layer) {
            for index in 0..list.next_idx().0 {
                list.reset_shape(egui::layers::ShapeIdx(index));
            }
        }
    });
}

/// Fallback for a hovered clickable widget with no help at all: the text it
/// paints inside its own rect (a button or menu item label). Small widgets
/// only, so a canvas never reads out every clip name.
fn hover_help_widget_label(ctx: &egui::Context) -> Option<(String, f32)> {
    let (layer, rect) = ctx.viewport(|viewport| {
        viewport
            .interact_widgets
            .hovered
            .iter()
            .filter_map(|id| viewport.this_pass.widgets.get(*id))
            .filter(|widget| widget.enabled && widget.sense.senses_click() && widget.rect.area() < 24_000.0)
            .min_by(|a, b| a.rect.area().total_cmp(&b.rect.area()))
            .map(|widget| (widget.layer_id, widget.rect))
    })?;
    let mut label = String::new();
    ctx.graphics(|graphics| {
        let Some(list) = graphics.get(layer) else { return };
        for clipped in list.all_entries() {
            if let egui::Shape::Text(text) = &clipped.shape
                && rect.expand(1.0).contains_rect(text.visual_bounding_rect())
            {
                let text = text.galley.text().trim();
                if text.chars().any(char::is_alphanumeric) && label.len() < 80 {
                    if !label.is_empty() {
                        label.push(' ');
                    }
                    label.push_str(text);
                }
            }
        }
    });
    (!label.is_empty()).then(|| (label, rect.area().max(1.0)))
}

/// Fingerprint of the widgets under the pointer (0 = none).
fn hover_help_hover_key(ctx: &egui::Context) -> u64 {
    ctx.viewport(|viewport| {
        viewport
            .interact_widgets
            .hovered
            .iter()
            .fold(0_u64, |key, id| key ^ id.value().rotate_left(17))
    })
}

/// What the readout shows, held steady between passes.
#[derive(Clone, Debug, Default)]
struct HoverHelp {
    mode: HoverHelpMode,
    current: Option<HelpText>,
    /// Hover fingerprint when `current` was captured.
    key: u64,
    misses: u8,
    /// When `current` last changed (input time, seconds).
    changed_at: f64,
    /// The last painted body did not fit in two lines.
    elided: bool,
    /// Where the readout sits this pass (layer of the top bar, rect).
    slot: Option<(egui::LayerId, Rect)>,
    style_applied: Option<HoverHelpMode>,
    loaded: bool,
}

impl HoverHelp {
    /// Settle one pass. A candidate replaces the text at once. With nothing
    /// offered, the text holds while the same widget is hovered or a drag is
    /// in progress (egui hides tooltips after a click and while dragging),
    /// and clears on the second empty pass, so moving between widgets never
    /// flashes the hint for a single frame. Returns true when one more pass
    /// is needed to settle.
    fn resolve(&mut self, candidate: Option<HelpText>, key: u64, holding: bool, now: f64) -> bool {
        if let Some(text) = candidate {
            if self.current.as_ref() != Some(&text) {
                self.current = Some(text);
                self.changed_at = now;
            }
            self.key = key;
            self.misses = 0;
            return false;
        }
        if self.current.is_none() || holding || (key != 0 && key == self.key) {
            self.misses = 0;
            return false;
        }
        self.misses += 1;
        if self.misses >= 2 {
            self.current = None;
            self.changed_at = now;
            self.misses = 0;
            false
        } else {
            true
        }
    }

    fn config_path() -> PathBuf {
        std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_default()
            .join(".config/rustie/hover-help")
    }

    fn set_mode(&mut self, mode: HoverHelpMode) {
        if self.mode == mode {
            return;
        }
        self.mode = mode;
        let path = Self::config_path();
        if !cfg!(test)
            && let Some(parent) = path.parent()
            && std::fs::create_dir_all(parent).is_ok()
        {
            let _ = std::fs::write(path, mode.key());
        }
    }
}

/// Layout and paint of the readout. Title and body share two wrapped mono
/// lines; anything longer ends in an ellipsis.
fn hover_help_job(text: Option<&HelpText>, width: f32) -> egui::text::LayoutJob {
    let mut job = egui::text::LayoutJob {
        wrap: egui::text::TextWrapping {
            max_width: width,
            max_rows: 2,
            break_anywhere: false,
            overflow_character: Some('…'),
        },
        ..Default::default()
    };
    let title_format = |color| egui::TextFormat {
        font_id: eg_mono(8.5),
        color,
        extra_letter_spacing: 0.8,
        line_height: Some(13.0),
        valign: egui::Align::Center,
        ..Default::default()
    };
    let body_format = |color| egui::TextFormat {
        font_id: eg_mono(9.5),
        color,
        line_height: Some(13.0),
        valign: egui::Align::Center,
        ..Default::default()
    };
    match text {
        Some(text) => {
            job.append(&text.title, 0.0, title_format(EG_EMBER));
            job.append(&text.body, 8.0, body_format(EG_BONE));
        }
        None => {
            job.append("HELP", 0.0, title_format(EG_EMBER.gamma_multiply(0.45)));
            job.append(HOVER_HELP_HINT, 8.0, body_format(EG_SMOKE));
        }
    }
    job
}

/// Width the readout takes from `available` points, or None when it would be
/// narrower than its minimum. Called after the scope and meter, so the
/// readout is always the first thing to give way.
fn hover_help_width(available: f32) -> Option<f32> {
    let width = available.min(HOVER_HELP_MAX_W).floor();
    (width >= HOVER_HELP_MIN_W).then_some(width)
}

/// Paint the readout. Returns true if the text was elided.
fn paint_hover_help(painter: &egui::Painter, rect: Rect, text: Option<&HelpText>) -> bool {
    eg_lcd_backdrop(painter, rect);
    let inner = rect.shrink2(Vec2::new(9.0, 4.0));
    let galley = painter.layout_job(hover_help_job(text, inner.width() - 8.0));
    let top = rect.center().y - galley.size().y * 0.5;
    let elided = galley.elided;
    painter.galley(Pos2::new(inner.left(), top), galley, EG_BONE);
    eg_led(painter, Pos2::new(rect.right() - 7.0, rect.top() + 7.0), text.is_some(), EG_EMBER);
    eg_scanlines(painter, rect);
    elided
}

impl Studio {
    /// Start of every pass: clear the scratch, apply the tooltip style for
    /// the mode once.
    fn begin_hover_help(&mut self, ctx: &egui::Context) {
        if !self.hover_help.loaded {
            self.hover_help.loaded = true;
            if !cfg!(test)
                && let Some(mode) = std::fs::read_to_string(HoverHelp::config_path())
                    .ok()
                    .and_then(|text| HoverHelpMode::parse(&text))
            {
                self.hover_help.mode = mode;
            }
        }
        if self.hover_help.style_applied != Some(self.hover_help.mode) {
            self.hover_help.style_applied = Some(self.hover_help.mode);
            let classic = self.hover_help.mode == HoverHelpMode::Tooltips;
            ctx.all_styles_mut(|style| {
                // The readout needs the tooltip text at once; BOTH applies
                // its own delay to the floating copy.
                style.interaction.tooltip_delay = if classic { 0.5 } else { 0.0 };
                style.interaction.show_tooltips_only_when_still = classic;
            });
        }
        ctx.data_mut(|data| data.insert_temp(hover_help_pass_id(), HoverHelpPass::default()));
        self.hover_help.slot = None;
    }

    /// Reserve the readout in the top bar's right-to-left run.
    fn hover_help_slot(&mut self, ui: &mut egui::Ui) {
        if !self.hover_help.mode.shows_readout() {
            return;
        }
        let Some(width) = hover_help_width(ui.available_width() - ui.spacing().item_spacing.x) else {
            return;
        };
        let (rect, response) = ui.allocate_exact_size(Vec2::new(width, HOVER_HELP_H), Sense::click());
        self.hover_help.slot = Some((ui.layer_id(), rect));
        let response = response.help("HOVER HELP",
            "explains what the pointer is over. right-click: mode.");
        response.context_menu(|ui| { eg_menu_body(ui);
            self.hover_help_mode_menu(ui);
        });
    }

    fn hover_help_mode_menu(&mut self, ui: &mut egui::Ui) {
        ui.label(egui::RichText::new("hover help").font(eg_mono(9.5)).color(EG_ASH));
        for mode in HoverHelpMode::ALL {
            if ui.radio(self.hover_help.mode == mode, mode.label()).clicked() {
                self.hover_help.set_mode(mode);
                ui.close();
            }
        }
    }

    /// End of every pass: pick the most specific help, paint the readout and
    /// decide whether floating tooltips stay visible.
    fn finish_hover_help(&mut self, ctx: &egui::Context) {
        let pass = ctx.data_mut(|data| data.remove_temp::<HoverHelpPass>(hover_help_pass_id()))
            .unwrap_or_default();
        if self.hover_help.mode == HoverHelpMode::Tooltips {
            // Classic tooltips: egui shows them; nothing to read or paint.
            self.hover_help.current = None;
            return;
        }
        let layers = hover_help_tooltip_layers(ctx);
        let mut best = pass.explicit;
        let mut generic: Option<(String, f32)> = None;
        for (layer, area) in &layers {
            if best.as_ref().is_some_and(|best| best.area <= *area)
                || generic.as_ref().is_some_and(|(_, best)| *best <= *area)
            {
                continue;
            }
            let body = hover_help_layer_text(ctx, *layer);
            if !body.is_empty() {
                generic = Some((body, *area));
            }
        }
        if best.is_none() && generic.is_none() {
            generic = hover_help_widget_label(ctx);
        }
        if let Some((body, area)) = generic {
            let title = pass.region.map_or("INFO", |(title, _)| title).to_owned();
            hover_help_offer(&mut best, HelpCandidate { text: HelpText { title, body }, area });
        }
        let now = ctx.input(|input| input.time);
        let holding = ctx.dragged_id().is_some() || ctx.input(|input| input.pointer.any_down());
        let key = hover_help_hover_key(ctx);
        if self.hover_help.resolve(best.map(|best| best.text), key, holding, now) {
            ctx.request_repaint();
        }
        let mode = self.hover_help.mode;
        if let Some((layer, rect)) = self.hover_help.slot {
            let painter = ctx.layer_painter(layer).with_clip_rect(rect.expand(1.0));
            self.hover_help.elided = paint_hover_help(&painter, rect, self.hover_help.current.as_ref());
        }
        // Floating tooltips. Readout mode keeps one only when the readout
        // cannot show the whole text (or is hidden for width); BOTH always
        // does. Either way it appears after a short rest, like egui's delay.
        let rested = now - self.hover_help.changed_at;
        let after_rest = || {
            if rested < HOVER_HELP_TOOLTIP_DELAY && !layers.is_empty() {
                ctx.request_repaint_after_secs((HOVER_HELP_TOOLTIP_DELAY - rested) as f32);
            }
            rested >= HOVER_HELP_TOOLTIP_DELAY
        };
        let keep_floating = match (mode, self.hover_help.slot) {
            (HoverHelpMode::Readout, Some(_)) => self.hover_help.elided && after_rest(),
            _ => after_rest(),
        };
        if !keep_floating {
            for (layer, _) in &layers {
                hover_help_clear_layer(ctx, *layer);
            }
        }
    }
}

#[cfg(test)]
mod hover_help_tests {
    use super::*;

    fn text(title: &str, body: &str) -> HelpText {
        HelpText { title: title.into(), body: body.into() }
    }

    #[test]
    fn store_keeps_latest_hovered_text_and_clears_when_nothing_is_hovered() {
        let mut help = HoverHelp::default();
        assert!(!help.resolve(Some(text("PLAY", "Start playback.")), 1, false, 0.0));
        assert_eq!(help.current, Some(text("PLAY", "Start playback.")));
        // A newer widget replaces it in the same pass it is offered.
        help.resolve(Some(text("STOP", "Stop playback.")), 2, false, 0.1);
        assert_eq!(help.current, Some(text("STOP", "Stop playback.")));
        // Same widget still hovered (egui hid its tooltip after a click): hold.
        help.resolve(None, 2, false, 0.2);
        assert_eq!(help.current, Some(text("STOP", "Stop playback.")));
        // Dragging: hold even though the hover set is empty.
        help.resolve(None, 0, true, 0.3);
        assert_eq!(help.current, Some(text("STOP", "Stop playback.")));
        // Nothing hovered: one settling pass, then cleared.
        assert!(help.resolve(None, 0, false, 0.4));
        assert!(help.current.is_some());
        assert!(!help.resolve(None, 0, false, 0.5));
        assert_eq!(help.current, None);
        assert_eq!(help.changed_at, 0.5);
    }

    #[test]
    fn the_smallest_hovered_widget_wins_and_ties_go_to_the_later_one() {
        let mut slot = None;
        hover_help_offer(&mut slot, HelpCandidate { text: text("LANE", "Lane."), area: 5000.0 });
        hover_help_offer(&mut slot, HelpCandidate { text: text("CLIP", "Clip."), area: 800.0 });
        hover_help_offer(&mut slot, HelpCandidate { text: text("PANEL", "Panel."), area: 90_000.0 });
        assert_eq!(slot.as_ref().map(|c| c.text.title.as_str()), Some("CLIP"));
        hover_help_offer(&mut slot, HelpCandidate { text: text("EDGE", "Edge."), area: 800.0 });
        assert_eq!(slot.map(|c| c.text.title), Some("EDGE".to_owned()));
    }

    #[test]
    fn mode_round_trips_through_its_config_text() {
        for mode in HoverHelpMode::ALL {
            assert_eq!(HoverHelpMode::parse(&format!("{}\n", mode.key())), Some(mode));
        }
        assert_eq!(HoverHelpMode::parse("loud"), None);
        assert_eq!(hover_help_width(500.0), Some(HOVER_HELP_MAX_W));
        assert_eq!(hover_help_width(200.4), Some(200.0));
        assert_eq!(hover_help_width(HOVER_HELP_MIN_W - 1.0), None);
    }

    /// One frame of a small panel: a plain tooltip button, a `.help` button,
    /// a button with neither, and the readout slot. Returns the text left in
    /// floating tooltip layers and the three button rects.
    fn help_frame(ctx: &egui::Context, studio: &mut Studio, pointer: Option<Pos2>) -> (String, [Rect; 3]) {
        let events = pointer.map(egui::Event::PointerMoved).into_iter().collect();
        let mut floating = String::new();
        let mut rects = [Rect::NOTHING; 3];
        let _ = ctx.run(egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 300.0))),
            events,
            ..Default::default()
        }, |ctx| {
            studio.begin_hover_help(ctx);
            egui::CentralPanel::default().show(ctx, |ui| {
                help_region(ui, ui.max_rect(), "DEVICE");
                rects[0] = ui.button("Plain").on_hover_text("A plain tooltip sentence.").rect;
                rects[1] = ui.button("Titled").help("titled", "Explicit help.").rect;
                rects[2] = ui.button("Bare label").rect;
                let (rect, _) = ui.allocate_exact_size(Vec2::new(300.0, HOVER_HELP_H), Sense::hover());
                studio.hover_help.slot = Some((ui.layer_id(), rect));
            });
            studio.finish_hover_help(ctx);
            for (layer, _) in hover_help_tooltip_layers(ctx) {
                floating.push_str(&hover_help_layer_text(ctx, layer));
            }
        });
        (floating, rects)
    }

    /// Plain `.on_hover_text` widgets, `.help` widgets and bare buttons all
    /// reach the readout, and the floating copy is removed in readout mode.
    #[test]
    fn plain_tooltips_help_and_labels_reach_the_readout() {
        let ctx = eg_test_context();
        let creation = eframe::CreationContext::_new_kittest(ctx.clone());
        let mut studio = Studio::new(&creation, None);
        let (_, [plain, titled, bare]) = help_frame(&ctx, &mut studio, None);
        assert_eq!(studio.hover_help.current, None);
        // Two passes: egui lays out a brand-new tooltip area invisibly first.
        help_frame(&ctx, &mut studio, Some(plain.center()));
        let (floating, _) = help_frame(&ctx, &mut studio, Some(plain.center()));
        assert_eq!(studio.hover_help.current, Some(text("DEVICE", "A plain tooltip sentence.")));
        assert!(floating.is_empty(), "readout mode removes the floating tooltip: {floating}");
        // The previous widget's (hidden) tooltip area can cover the next
        // widget for one pass; the readout holds its text through it and
        // asks for the extra pass.
        help_frame(&ctx, &mut studio, Some(titled.center()));
        assert!(studio.hover_help.current.is_some());
        help_frame(&ctx, &mut studio, Some(titled.center()));
        assert_eq!(studio.hover_help.current, Some(text("TITLED", "Explicit help.")));
        help_frame(&ctx, &mut studio, Some(bare.center()));
        help_frame(&ctx, &mut studio, Some(bare.center()));
        assert_eq!(studio.hover_help.current, Some(text("DEVICE", "Bare label")));
        // Off every widget: cleared within two passes.
        help_frame(&ctx, &mut studio, Some(Pos2::new(700.0, 250.0)));
        help_frame(&ctx, &mut studio, Some(Pos2::new(700.0, 250.0)));
        assert_eq!(studio.hover_help.current, None);
        // Classic tooltip mode keeps egui's floating tooltip.
        studio.hover_help.set_mode(HoverHelpMode::Tooltips);
        for _ in 0..3 {
            help_frame(&ctx, &mut studio, Some(plain.center()));
        }
        assert!(studio.hover_help.slot.is_none() || !studio.hover_help.mode.shows_readout());
    }

    /// The readout sits between the tempo LCD and the scope, never overlaps
    /// either, keeps the scope's height, and gives way before anything else.
    #[test]
    fn readout_fits_the_top_bar_from_1280_px_up_and_hides_when_too_narrow() {
        let ctx = eg_test_context();
        let creation = eframe::CreationContext::_new_kittest(ctx.clone());
        let mut studio = Studio::new(&creation, None);
        let mut widths = Vec::new();
        for width in [1280.0, 1366.0, 1540.0, 1920.0, 1100.0, 1499.0, 1500.0] {
            for _ in 0..2 {
                let _ = ctx.run(egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(width, 900.0))),
                    ..Default::default()
                }, |ctx| {
                    studio.begin_hover_help(ctx);
                    studio.studio_transport(ctx);
                    studio.finish_hover_help(ctx);
                });
            }
            let scope = studio.top_bar_scope_rect;
            assert!(scope.right() <= width, "{width}: scope {scope:?} off screen");
            assert!(studio.top_bar_left_end < scope.left(), "{width}: left controls run into the scope");
            let help_left = studio.hover_help.slot.map_or(scope.left(), |(_, rect)| rect.left());
            eprintln!("{width:.0}: left end {:.1}, help left {:.1}, scope left {:.1}, meter left {:.1}, clear before help or scope {:.1}, help visible {}",
                studio.top_bar_left_end, help_left, scope.left(), studio.top_bar_meter_rect.left(),
                help_left - studio.top_bar_left_end, studio.hover_help.slot.is_some());
            match studio.hover_help.slot {
                Some((_, readout)) => {
                    assert!(readout.left() >= studio.top_bar_left_end, "{width}: readout {readout:?} overlaps the LCDs");
                    assert!(readout.right() < scope.left(), "{width}: readout {readout:?} overlaps the scope {scope:?}");
                    assert_eq!(readout.height(), scope.height());
                    assert!((readout.center().y - scope.center().y).abs() < 0.5);
                    assert!((HOVER_HELP_MIN_W..=HOVER_HELP_MAX_W).contains(&readout.width()));
                    widths.push((width, readout.width()));
                }
                None => widths.push((width, 0.0)),
            }
        }
        // Shown at 1280 and wider; it grows with the window up to its cap.
        assert!(widths.iter().filter(|(w, _)| *w >= 1280.0).all(|(_, r)| *r >= HOVER_HELP_MIN_W), "{widths:?}");
        assert!(widths[2].1 >= 230.0, "readout at 1540 px is only {:?}", widths[2]);
        assert_eq!(widths[3].1, HOVER_HELP_MAX_W);
        // Too narrow for a useful readout: hidden, and nothing overlaps.
        assert_eq!(widths[4].1, 0.0, "{widths:?}");
    }

    /// The top bar's output meter is two ladders, labelled L and R, and its
    /// help names both channels.
    #[test]
    fn top_bar_meter_shows_left_and_right() {
        let ctx = eg_test_context();
        let creation = eframe::CreationContext::_new_kittest(ctx.clone());
        let mut studio = Studio::new(&creation, None);
        let frame = |studio: &mut Studio, pointer: Option<Pos2>| ctx.run(egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 900.0))),
            events: pointer.map(egui::Event::PointerMoved).into_iter().collect(),
            ..Default::default()
        }, |ctx| {
            studio.begin_hover_help(ctx);
            studio.studio_transport(ctx);
            studio.finish_hover_help(ctx);
        });
        frame(&mut studio, None);
        let output = frame(&mut studio, None);
        let meter = studio.top_bar_meter_rect;
        assert!(meter.is_positive(), "meter shown at 1280 px");
        assert!(meter.left() >= studio.top_bar_scope_rect.right(), "meter sits right of the scope");
        let letters: Vec<String> = output.shapes.iter().filter_map(|clipped| match &clipped.shape {
            egui::Shape::Text(text) if meter.expand(2.0).contains(text.pos) => Some(text.galley.text().to_owned()),
            _ => None,
        }).filter(|text| text == "L" || text == "R").collect();
        assert_eq!(letters, ["L", "R"]);
        for _ in 0..3 {
            frame(&mut studio, Some(meter.center()));
        }
        assert_eq!(studio.hover_help.current,
            Some(text("OUTPUT PEAK", "master output peak, left and right: silent.")));
        assert_eq!(master_peak_help(0.5, 0.25),
            "master output peak, left and right: l -6.0 dBFS, r -12.0 dBFS.");
        assert_eq!(master_peak_help(0.5, 0.0),
            "master output peak, left and right: l -6.0 dBFS, r silent.");
        // Without a driver both meters stay idle and the scope is flat.
        assert!(studio.master_meters_idle());
        assert!(studio.scope_samples.is_empty());
        studio.master_meter_right.update(0.7, 0.016);
        assert_eq!(studio.master_meter_mono(), studio.master_meter_right);
    }
}
