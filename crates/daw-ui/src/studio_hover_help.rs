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

use super::*;

const HOVER_HELP_MIN_W: f32 = 168.0;
pub(super) const HOVER_HELP_MAX_W: f32 = 320.0;
const HOVER_HELP_H: f32 = 40.0;
const HOVER_HELP_HINT: &str = "point at anything for help.";
/// Delay before a floating tooltip appears in BOTH mode, like egui's own.
const HOVER_HELP_TOOLTIP_DELAY: f64 = 0.5;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum HoverHelpMode {
    /// Readout only; floating tooltips appear only when the text does not fit.
    #[default]
    Readout,
    /// Classic floating tooltips; the readout is hidden.
    Tooltips,
    /// Readout plus floating tooltips after a short rest.
    Both,
}

impl HoverHelpMode {
    pub(super) const ALL: [Self; 3] = [Self::Readout, Self::Tooltips, Self::Both];

    pub(super) fn key(self) -> &'static str {
        match self {
            Self::Readout => "readout",
            Self::Tooltips => "tooltips",
            Self::Both => "both",
        }
    }

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Readout => "readout",
            Self::Tooltips => "tooltips",
            Self::Both => "readout and tooltips",
        }
    }

    pub(super) fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|mode| mode.key() == text.trim())
    }

    pub(super) fn shows_readout(self) -> bool {
        self != Self::Tooltips
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct HelpText {
    pub(super) title: String,
    pub(super) body: String,
}

/// One candidate offered during a pass. `area` ranks specificity.
#[derive(Clone, Debug)]
pub(super) struct HelpCandidate {
    pub(super) text: HelpText,
    pub(super) area: f32,
}

/// Per-pass scratch in egui temp memory, so any `Response` can offer help
/// without a handle to the Studio.
#[derive(Clone, Debug, Default)]
pub(super) struct HoverHelpPass {
    pub(super) explicit: Option<HelpCandidate>,
    pub(super) region: Option<(&'static str, f32)>,
}

pub(super) fn hover_help_pass_id() -> egui::Id {
    egui::Id::new("rusty_hover_help_pass")
}

/// Keep the smaller (more specific) candidate; on a tie the later one wins,
/// because later widgets paint on top.
fn hover_help_offer(slot: &mut Option<HelpCandidate>, candidate: HelpCandidate) {
    if slot
        .as_ref()
        .is_none_or(|current| candidate.area <= current.area)
    {
        *slot = Some(candidate);
    }
}

pub(super) fn hover_help_record(ctx: &egui::Context, title: &str, body: &str, rect: Rect) {
    let candidate = HelpCandidate {
        text: HelpText {
            title: title.to_uppercase(),
            body: body.to_owned(),
        },
        area: rect.area().max(1.0),
    };
    ctx.data_mut(|data| {
        let pass = data.get_temp_mut_or_default::<HoverHelpPass>(hover_help_pass_id());
        hover_help_offer(&mut pass.explicit, candidate);
    });
}

pub(super) trait HoverHelpExt {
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
pub(super) fn help_at(ui: &egui::Ui, rect: Rect, title: &str, body: impl AsRef<str>) {
    if ui.rect_contains_pointer(rect) {
        hover_help_record(ui.ctx(), title, body.as_ref(), rect);
    }
}

/// Names the panel under the pointer. Plain tooltips inside it use this as
/// their readout title.
pub(super) fn help_region(ui: &egui::Ui, rect: Rect, title: &'static str) {
    // Plain geometry: a popup or tooltip over the panel still belongs to it.
    let rect = ui.clip_rect().intersect(rect);
    if !ui
        .ctx()
        .pointer_hover_pos()
        .is_some_and(|pos| rect.contains(pos))
    {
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
                let area = pass
                    .widgets
                    .get(*owner)
                    .map_or(f32::MAX, |widget| widget.rect.area().max(1.0));
                (0..state.tooltip_count).map(move |index| {
                    (
                        egui::LayerId::new(
                            egui::Order::Tooltip,
                            egui::Tooltip::tooltip_id(*owner, index),
                        ),
                        area,
                    )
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
            list.all_entries()
                .for_each(|clipped| collect(&clipped.shape, &mut out));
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
            .filter(|widget| {
                widget.enabled && widget.sense.senses_click() && widget.rect.area() < 24_000.0
            })
            .min_by(|a, b| a.rect.area().total_cmp(&b.rect.area()))
            .map(|widget| (widget.layer_id, widget.rect))
    })?;
    let mut label = String::new();
    ctx.graphics(|graphics| {
        let Some(list) = graphics.get(layer) else {
            return;
        };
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
pub(super) struct HoverHelp {
    pub(super) mode: HoverHelpMode,
    pub(super) current: Option<HelpText>,
    /// Hover fingerprint when `current` was captured.
    pub(super) key: u64,
    pub(super) misses: u8,
    /// When `current` last changed (input time, seconds).
    changed_at: f64,
    /// The last painted body did not fit in two lines.
    elided: bool,
    /// Where the readout sits this pass (layer of the top bar, rect).
    pub(super) slot: Option<(egui::LayerId, Rect)>,
    style_applied: Option<HoverHelpMode>,
    pub(super) loaded: bool,
}

impl HoverHelp {
    /// Settle one pass. A candidate replaces the text at once. With nothing
    /// offered, the text holds while the same widget is hovered or a drag is
    /// in progress (egui hides tooltips after a click and while dragging),
    /// and clears on the second empty pass, so moving between widgets never
    /// flashes the hint for a single frame. Returns true when one more pass
    /// is needed to settle.
    pub(super) fn resolve(
        &mut self,
        candidate: Option<HelpText>,
        key: u64,
        holding: bool,
        now: f64,
    ) -> bool {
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

    pub(super) fn set_mode(&mut self, mode: HoverHelpMode) {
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
    eg_led(
        painter,
        Pos2::new(rect.right() - 7.0, rect.top() + 7.0),
        text.is_some(),
        EG_EMBER,
    );
    eg_scanlines(painter, rect);
    elided
}

impl Studio {
    /// Start of every pass: clear the scratch, apply the tooltip style for
    /// the mode once.
    pub(super) fn begin_hover_help(&mut self, ctx: &egui::Context) {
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
    pub(super) fn hover_help_slot(&mut self, ui: &mut egui::Ui) {
        if !self.hover_help.mode.shows_readout() {
            return;
        }
        let Some(width) = hover_help_width(ui.available_width() - ui.spacing().item_spacing.x)
        else {
            return;
        };
        let (rect, response) =
            ui.allocate_exact_size(Vec2::new(width, HOVER_HELP_H), Sense::click());
        self.hover_help.slot = Some((ui.layer_id(), rect));
        let response = response.help(
            "HOVER HELP",
            "explains what the pointer is over. right-click: mode.",
        );
        response.context_menu(|ui| {
            eg_menu_body(ui);
            self.hover_help_mode_menu(ui);
        });
    }

    pub(super) fn hover_help_mode_menu(&mut self, ui: &mut egui::Ui) {
        ui.label(
            egui::RichText::new("hover help")
                .font(eg_mono(9.5))
                .color(EG_ASH),
        );
        for mode in HoverHelpMode::ALL {
            if ui
                .radio(self.hover_help.mode == mode, mode.label())
                .clicked()
            {
                self.hover_help.set_mode(mode);
                ui.close();
            }
        }
    }

    /// End of every pass: pick the most specific help, paint the readout and
    /// decide whether floating tooltips stay visible.
    pub(super) fn finish_hover_help(&mut self, ctx: &egui::Context) {
        let pass = ctx
            .data_mut(|data| data.remove_temp::<HoverHelpPass>(hover_help_pass_id()))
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
            hover_help_offer(
                &mut best,
                HelpCandidate {
                    text: HelpText { title, body },
                    area,
                },
            );
        }
        let now = ctx.input(|input| input.time);
        let holding = ctx.dragged_id().is_some() || ctx.input(|input| input.pointer.any_down());
        let key = hover_help_hover_key(ctx);
        if self
            .hover_help
            .resolve(best.map(|best| best.text), key, holding, now)
        {
            ctx.request_repaint();
        }
        let mode = self.hover_help.mode;
        if let Some((layer, rect)) = self.hover_help.slot {
            let painter = ctx.layer_painter(layer).with_clip_rect(rect.expand(1.0));
            self.hover_help.elided =
                paint_hover_help(&painter, rect, self.hover_help.current.as_ref());
        }
        // Floating tooltips. Readout mode keeps one only when the readout
        // cannot show the whole text (or is hidden for width); BOTH always
        // does. Either way it appears after a short rest, like egui's delay.
        let rested = now - self.hover_help.changed_at;
        let after_rest = || {
            if rested < HOVER_HELP_TOOLTIP_DELAY && !layers.is_empty() {
                repaint::after(
                    ctx,
                    Duration::from_secs_f64(HOVER_HELP_TOOLTIP_DELAY - rested),
                );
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
#[path = "studio_hover_help_tests.rs"]
mod hover_help_tests;
