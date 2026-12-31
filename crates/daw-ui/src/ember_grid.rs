// SPDX-License-Identifier: GPL-3.0-or-later
// Ember/Grid design foundation: tokens, fonts, and the effect painters from
// the approved mockup (FX-01 .. FX-09). Everything here runs on the UI thread
// and only reads engine values that the UI already polls, so none of it can
// touch the audio callback.
//
// Colour meaning: EMBER = live (playing, selected, armed). AMBER = queued,
// loop, solo. REC = record only. BONE = content and mute. ASH/SMOKE = idle.

use super::*;

pub(super) const EG_VOID: Color32 = Color32::from_rgb(0, 0, 0);
pub(super) const EG_CARBON: Color32 = Color32::from_rgb(9, 9, 10);
pub(super) const EG_GRAPHITE: Color32 = Color32::from_rgb(19, 19, 20);
// Owner, 13 Dec 2026: slightly stronger borders, so black panels keep their
// structure without grey fills.
pub(super) const EG_LINE: Color32 = Color32::from_rgb(40, 40, 43);
pub(super) const EG_LINE2: Color32 = Color32::from_rgb(66, 66, 71);
/// Blue from Rusty's pack (#4C7DFF, 5.7:1 on black): the accent. It marks the
/// pointer (hover and focus rings, the knob under the wheel), list brackets,
/// links, and control 1 on every device face. Orange stays primary.
pub(super) const EG_COBALT: Color32 = Color32::from_rgb(76, 125, 255);
/// Cobalt seen through black glass: the tint behind a hovered or focused key.
pub(super) const EG_COBALT_LO: Color32 = Color32::from_rgb(10, 18, 44);
pub(super) const EG_BONE: Color32 = Color32::from_rgb(238, 235, 228);
pub(super) const EG_ASH: Color32 = Color32::from_rgb(139, 135, 128);
pub(super) const EG_SMOKE: Color32 = Color32::from_rgb(79, 77, 73);
pub(super) const EG_EMBER: Color32 = Color32::from_rgb(255, 90, 31);
pub(super) const EG_EMBER_HI: Color32 = Color32::from_rgb(255, 143, 82);
/// Orange phosphor ink for headings and primary text: the ember lifted just
/// enough to stay crisp at 13 px on true black.
pub(super) const EG_PHOSPHOR: Color32 = Color32::from_rgb(255, 90, 31);
pub(super) const EG_EMBER_LO: Color32 = Color32::from_rgb(58, 20, 7);
/// Owner, 13 Dec 2026: text that is a button glows like a small panel lamp,
/// a red redder than the ember (5.4:1 on black). Information text is bone.
pub(super) const EG_LAMP: Color32 = Color32::from_rgb(250, 60, 50);
pub(super) const EG_AMBER: Color32 = Color32::from_rgb(255, 176, 31);
pub(super) const EG_REC: Color32 = Color32::from_rgb(255, 43, 43);
pub(super) const EG_CHASSIS: Color32 = Color32::from_rgb(220, 218, 211);
pub(super) const EG_CHASSIS_INK: Color32 = Color32::from_rgb(21, 21, 20);
/// Unlit LED / meter segment.
pub(super) const EG_UNLIT: Color32 = Color32::from_rgb(26, 26, 27);

/// Grid unit. Panel edges, keys and rows snap to multiples of this.
pub(super) const EG_GRID: f32 = 8.0;
pub(super) const EG_KEY_RADIUS: u8 = 4;

pub(super) const EG_FONT_DISPLAY: &str = "eg-display";
pub(super) const EG_FONT_LABEL: &str = "eg-label";
/// Red Hat Mono Medium: legends on keys and text buttons, a step bolder than
/// the readouts so they read at 11 px.
const EG_FONT_LEGEND: &str = "eg-legend";
/// Doto is a dot-matrix face: below this size its dots blur into noise, so
/// smaller headings use the bold label face instead. Owner, 13 Dec 2026:
/// Doto only from 26 px up.
pub(super) const EG_DISPLAY_MIN_DOT_SIZE: f32 = 26.0;

pub(super) fn eg_display(size: f32) -> FontId {
    let family = if size >= EG_DISPLAY_MIN_DOT_SIZE {
        EG_FONT_DISPLAY
    } else {
        EG_FONT_LABEL
    };
    FontId::new(size, egui::FontFamily::Name(family.into()))
}

pub(super) fn eg_mono(size: f32) -> FontId {
    FontId::monospace(size)
}

pub(super) fn eg_ui(size: f32) -> FontId {
    FontId::proportional(size)
}

/// Phosphor heading: orange text with a faint emissive bloom, like a lit OLED
/// segment. The bloom is eight low-alpha copies of the glyphs pushed a pixel
/// or two outwards, painted under the text and clipped to the parent, so it
/// can brighten but never leave its box. Dim colours get no bloom.
pub(super) fn eg_heading(
    ui: &mut egui::Ui,
    text: impl Into<String>,
    font: FontId,
    color: Color32,
) -> egui::Response {
    let radius = (font.size * 0.09).clamp(1.0, 2.4);
    let galley = ui.painter().layout_no_wrap(text.into(), font, color);
    let (rect, response) = ui.allocate_exact_size(galley.size(), Sense::hover());
    if ui.is_rect_visible(rect) {
        let painter = ui.painter().with_clip_rect(ui.clip_rect());
        if color != EG_SMOKE && color != EG_ASH {
            let tint = color.gamma_multiply(0.09);
            let d = radius * std::f32::consts::FRAC_1_SQRT_2;
            for (dx, dy) in [
                (-radius, 0.0),
                (radius, 0.0),
                (0.0, -radius),
                (0.0, radius),
                (-d, -d),
                (d, -d),
                (-d, d),
                (d, d),
            ] {
                painter.galley_with_override_text_color(
                    rect.min + Vec2::new(dx, dy),
                    galley.clone(),
                    tint,
                );
            }
        }
        painter.galley(rect.min, galley, color);
    }
    response
}

/// Embed Familjen Grotesk (UI and small headings), Doto (large dot-matrix
/// display) and Red Hat Mono (data). egui's default fonts stay as fallbacks
/// for symbols these faces lack. egui draws static faces only, so each file
/// is a fixed-weight instance cut from the variable original.
pub(super) fn install_ember_grid_fonts(ctx: &egui::Context) {
    use egui::{FontData, FontDefinitions, FontFamily};
    let mut fonts = FontDefinitions::default();
    let faces: [(&str, &'static [u8]); 5] = [
        (
            "familjen-medium",
            include_bytes!("../../../assets/fonts/FamiljenGrotesk-Medium.ttf"),
        ),
        (
            "familjen-bold",
            include_bytes!("../../../assets/fonts/FamiljenGrotesk-Bold.ttf"),
        ),
        (
            "doto-black",
            include_bytes!("../../../assets/fonts/Doto-Black.ttf"),
        ),
        (
            "red-hat-mono",
            include_bytes!("../../../assets/fonts/RedHatMono-Regular.ttf"),
        ),
        (
            "red-hat-mono-medium",
            include_bytes!("../../../assets/fonts/RedHatMono-Medium.ttf"),
        ),
    ];
    for (name, bytes) in faces {
        fonts.font_data.insert(
            name.into(),
            std::sync::Arc::new(FontData::from_static(bytes)),
        );
    }
    let proportional = fonts.families.entry(FontFamily::Proportional).or_default();
    proportional.insert(0, "familjen-medium".into());
    let monospace = fonts.families.entry(FontFamily::Monospace).or_default();
    monospace.insert(0, "red-hat-mono".into());
    let fallback = fonts
        .families
        .get(&FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();
    let mut display = vec!["doto-black".to_string()];
    display.extend(fallback.clone());
    fonts
        .families
        .insert(FontFamily::Name(EG_FONT_DISPLAY.into()), display);
    let mut legend = vec!["red-hat-mono-medium".to_string()];
    legend.extend(
        fonts
            .families
            .get(&FontFamily::Monospace)
            .cloned()
            .unwrap_or_default(),
    );
    fonts
        .families
        .insert(FontFamily::Name(EG_FONT_LEGEND.into()), legend);
    let mut label = vec!["familjen-bold".to_string()];
    label.extend(fallback);
    fonts
        .families
        .insert(FontFamily::Name(EG_FONT_LABEL.into()), label);
    ctx.set_fonts(fonts);
}

// ---------------------------------------------------------------- FX-01 glow

/// Soft bloom: three stacked strokes at decreasing alpha. No shader needed.
pub(super) fn eg_glow_line(painter: &egui::Painter, points: [Pos2; 2], width: f32, color: Color32) {
    for (scale, alpha) in [(6.0, 0.06), (3.0, 0.18)] {
        painter.line_segment(
            points,
            Stroke::new(width * scale, color.gamma_multiply(alpha)),
        );
    }
    painter.line_segment(points, Stroke::new(width, color));
}

pub(super) fn eg_glow_path(painter: &egui::Painter, points: Vec<Pos2>, width: f32, color: Color32) {
    for (scale, alpha) in [(6.0, 0.06), (3.0, 0.18)] {
        painter.add(egui::Shape::line(
            points.clone(),
            Stroke::new(width * scale, color.gamma_multiply(alpha)),
        ));
    }
    painter.add(egui::Shape::line(points, Stroke::new(width, color)));
}

pub(super) fn eg_glow_circle(painter: &egui::Painter, center: Pos2, radius: f32, color: Color32) {
    painter.circle_filled(center, radius * 3.0, color.gamma_multiply(0.06));
    painter.circle_filled(center, radius * 1.8, color.gamma_multiply(0.18));
    painter.circle_filled(center, radius, color);
}

/// `color` seen through black glass: an opaque dark shade of the same hue,
/// for bodies that must hide what is under them (clips, cells).
pub(super) fn eg_shade(color: Color32, strength: f32) -> Color32 {
    let k = strength.clamp(0.0, 1.0);
    Color32::from_rgb(
        (f32::from(color.r()) * k) as u8,
        (f32::from(color.g()) * k) as u8,
        (f32::from(color.b()) * k) as u8,
    )
}

/// Hardware LED. Unlit LEDs stay visible as dark dots.
pub(super) fn eg_led(painter: &egui::Painter, center: Pos2, lit: bool, color: Color32) {
    if lit {
        // A tight bloom (5 px) so an LED 7 px from a key's edge never glows
        // past the key.
        painter.circle_filled(center, 5.0, color.gamma_multiply(0.10));
        painter.circle_filled(center, 3.6, color.gamma_multiply(0.22));
        painter.circle_filled(center, 2.5, color);
    } else {
        painter.circle_filled(center, 2.5, Color32::from_rgb(42, 42, 43));
    }
}

// ---------------------------------------------------------- FX-02 dot matrix

/// 5x7 glyphs, one row per byte, bit 4 = leftmost column.
pub(super) fn eg_glyph(ch: char) -> [u8; 7] {
    match ch.to_ascii_uppercase() {
        '0' => [0x0E, 0x11, 0x13, 0x15, 0x19, 0x11, 0x0E],
        '1' => [0x04, 0x0C, 0x04, 0x04, 0x04, 0x04, 0x0E],
        '2' => [0x0E, 0x11, 0x01, 0x02, 0x04, 0x08, 0x1F],
        '3' => [0x1F, 0x02, 0x04, 0x02, 0x01, 0x11, 0x0E],
        '4' => [0x02, 0x06, 0x0A, 0x12, 0x1F, 0x02, 0x02],
        '5' => [0x1F, 0x10, 0x1E, 0x01, 0x01, 0x11, 0x0E],
        '6' => [0x06, 0x08, 0x10, 0x1E, 0x11, 0x11, 0x0E],
        '7' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x08, 0x08],
        '8' => [0x0E, 0x11, 0x11, 0x0E, 0x11, 0x11, 0x0E],
        '9' => [0x0E, 0x11, 0x11, 0x0F, 0x01, 0x02, 0x0C],
        '.' => [0, 0, 0, 0, 0, 0x0C, 0x0C],
        ':' => [0, 0x0C, 0x0C, 0, 0x0C, 0x0C, 0],
        '-' => [0, 0, 0, 0x1F, 0, 0, 0],
        '+' => [0, 0x04, 0x04, 0x1F, 0x04, 0x04, 0],
        '/' => [0x01, 0x01, 0x02, 0x04, 0x08, 0x10, 0x10],
        '%' => [0x18, 0x19, 0x02, 0x04, 0x08, 0x13, 0x03],
        '[' | '(' => [0x06, 0x04, 0x04, 0x04, 0x04, 0x04, 0x06],
        ']' | ')' => [0x0C, 0x04, 0x04, 0x04, 0x04, 0x04, 0x0C],
        '\'' => [0x04, 0x04, 0x08, 0, 0, 0, 0],
        'A' => [0x0E, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        'B' => [0x1E, 0x11, 0x11, 0x1E, 0x11, 0x11, 0x1E],
        'C' => [0x0E, 0x11, 0x10, 0x10, 0x10, 0x11, 0x0E],
        'D' => [0x1C, 0x12, 0x11, 0x11, 0x11, 0x12, 0x1C],
        'E' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x1F],
        'F' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x10],
        'G' => [0x0E, 0x11, 0x10, 0x17, 0x11, 0x11, 0x0F],
        'H' => [0x11, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        'I' => [0x0E, 0x04, 0x04, 0x04, 0x04, 0x04, 0x0E],
        'J' => [0x07, 0x02, 0x02, 0x02, 0x02, 0x12, 0x0C],
        'K' => [0x11, 0x12, 0x14, 0x18, 0x14, 0x12, 0x11],
        'L' => [0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x1F],
        'M' => [0x11, 0x1B, 0x15, 0x15, 0x11, 0x11, 0x11],
        'N' => [0x11, 0x19, 0x15, 0x13, 0x11, 0x11, 0x11],
        'O' => [0x0E, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        'P' => [0x1E, 0x11, 0x11, 0x1E, 0x10, 0x10, 0x10],
        'Q' => [0x0E, 0x11, 0x11, 0x11, 0x15, 0x12, 0x0D],
        'R' => [0x1E, 0x11, 0x11, 0x1E, 0x14, 0x12, 0x11],
        'S' => [0x0F, 0x10, 0x10, 0x0E, 0x01, 0x01, 0x1E],
        'T' => [0x1F, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04],
        'U' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        'V' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x0A, 0x04],
        'W' => [0x11, 0x11, 0x11, 0x15, 0x15, 0x15, 0x0A],
        'X' => [0x11, 0x11, 0x0A, 0x04, 0x0A, 0x11, 0x11],
        'Y' => [0x11, 0x11, 0x0A, 0x04, 0x04, 0x04, 0x04],
        'Z' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x10, 0x1F],
        _ => [0; 7],
    }
}

/// Width in points of `text` drawn by `eg_dot_matrix` at `pitch`.
pub(super) fn eg_dot_matrix_width(text: &str, pitch: f32) -> f32 {
    let chars = text.chars().count() as f32;
    (chars * 6.0 - 1.0).max(0.0) * pitch
}

/// Dot-matrix readout. Unlit dots are drawn faintly so the grid reads as a
/// physical display. Returns the rect covered.
pub(super) fn eg_dot_matrix(
    painter: &egui::Painter,
    origin: Pos2,
    text: &str,
    pitch: f32,
    color: Color32,
    glow: bool,
) -> Rect {
    let radius = pitch * 0.36;
    let unlit = color.gamma_multiply(0.08);
    let halo = color.gamma_multiply(0.16);
    let mut x = origin.x;
    for ch in text.chars() {
        let rows = eg_glyph(ch);
        for (row, bits) in rows.iter().enumerate() {
            for col in 0..5 {
                let center = Pos2::new(
                    x + col as f32 * pitch + pitch * 0.5,
                    origin.y + row as f32 * pitch + pitch * 0.5,
                );
                if bits & (0x10 >> col) != 0 {
                    if glow {
                        painter.circle_filled(center, radius * 2.1, halo);
                    }
                    painter.circle_filled(center, radius, color);
                } else {
                    painter.circle_filled(center, radius * 0.9, unlit);
                }
            }
        }
        x += pitch * 6.0;
    }
    Rect::from_min_size(
        origin,
        Vec2::new(eg_dot_matrix_width(text, pitch), pitch * 7.0),
    )
}

// ----------------------------------------------------------- FX-03 scanlines

/// Recessed LCD window: black glass, warm top glare, fine scanlines.
pub(super) fn eg_lcd_backdrop(painter: &egui::Painter, rect: Rect) {
    painter.rect_filled(rect, 4.0, Color32::from_rgb(3, 3, 3));
    painter.rect_stroke(
        rect,
        4.0,
        Stroke::new(1.0_f32, EG_LINE2),
        egui::StrokeKind::Inside,
    );
    // Warm glare: vertex-coloured quad fading downwards.
    let glare = Rect::from_min_max(rect.min, Pos2::new(rect.max.x, rect.center().y));
    let top = Color32::from_rgba_unmultiplied(255, 120, 60, 18);
    let bottom = Color32::from_rgba_unmultiplied(255, 120, 60, 0);
    let mut mesh = egui::Mesh::default();
    mesh.colored_vertex(glare.left_top(), top);
    mesh.colored_vertex(glare.right_top(), top);
    mesh.colored_vertex(glare.right_bottom(), bottom);
    mesh.colored_vertex(glare.left_bottom(), bottom);
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(0, 2, 3);
    painter.add(egui::Shape::mesh(mesh));
}

/// Selected channel header: an ember tint fading from left to right
/// (`rgba(255,90,31,.08)` to transparent). Paint it over the header's fill.
pub(super) fn eg_selected_header(painter: &egui::Painter, rect: Rect) {
    let warm = EG_EMBER.gamma_multiply(0.08);
    let clear = Color32::TRANSPARENT;
    let mut mesh = egui::Mesh::default();
    mesh.colored_vertex(rect.left_top(), warm);
    mesh.colored_vertex(rect.right_top(), clear);
    mesh.colored_vertex(rect.right_bottom(), clear);
    mesh.colored_vertex(rect.left_bottom(), warm);
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(0, 2, 3);
    painter.add(egui::Shape::mesh(mesh));
}

/// Draw after the LCD content so the lines sit on top of the dots.
pub(super) fn eg_scanlines(painter: &egui::Painter, rect: Rect) {
    let shade = Color32::from_black_alpha(90);
    let mut y = rect.top() + 2.0;
    while y < rect.bottom() {
        painter.line_segment(
            [
                Pos2::new(rect.left() + 1.0, y),
                Pos2::new(rect.right() - 1.0, y),
            ],
            Stroke::new(1.0_f32, shade),
        );
        y += 3.0;
    }
}

// ------------------------------------------------------ FX-04 segment meters

/// Peak/hold ballistics for a meter, advanced once per UI frame.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct EgMeter {
    pub(super) level: f32,
    pub(super) peak: f32,
    pub(super) peak_age: f32,
}

impl EgMeter {
    /// Hold time for the peak marker, seconds.
    const HOLD: f32 = 1.2;
    /// Time for the bar to fall from full scale to zero, seconds.
    const FALL: f32 = 0.3;

    /// `target` is a linear 0..1 display level; `dt` the frame time in seconds.
    pub(super) fn update(&mut self, target: f32, dt: f32) {
        let target = target.clamp(0.0, 1.0);
        let dt = dt.clamp(0.0, 0.25);
        if target >= self.level {
            self.level = target;
        } else {
            self.level = (self.level - dt / Self::FALL).max(target);
        }
        if self.level >= self.peak {
            self.peak = self.level;
            self.peak_age = 0.0;
        } else {
            self.peak_age += dt;
            if self.peak_age > Self::HOLD {
                self.peak = (self.peak - dt / Self::FALL).max(self.level);
            }
        }
    }

    pub(super) fn is_idle(&self) -> bool {
        self.level <= 0.0005 && self.peak <= 0.0005
    }
}

/// Map peak amplitude to a meter position (-60 dBFS .. 0 dBFS).
pub(super) fn eg_meter_position(amplitude: f32) -> f32 {
    if amplitude <= 0.001 {
        return 0.0;
    }
    ((20.0 * amplitude.log10() + 60.0) / 60.0).clamp(0.0, 1.0)
}

pub(super) fn eg_segment_color(fraction: f32) -> Color32 {
    if fraction > 0.92 {
        EG_REC
    } else if fraction > 0.78 {
        EG_AMBER
    } else {
        EG_EMBER
    }
}

/// LED ladder. Vertical ladders fill bottom-up, horizontal left-to-right.
pub(super) fn eg_segment_meter(
    painter: &egui::Painter,
    rect: Rect,
    meter: EgMeter,
    segments: usize,
    vertical: bool,
) {
    let segments = segments.max(1);
    let gap = 1.5;
    for index in 0..segments {
        let fraction = index as f32 / segments as f32;
        let lit = fraction < meter.level;
        let is_peak = meter.peak > 0.0
            && (fraction - meter.peak).abs() < 1.0 / segments as f32
            && fraction < meter.peak;
        let segment = if vertical {
            let height = rect.height() / segments as f32;
            let bottom = rect.bottom() - index as f32 * height;
            Rect::from_min_max(
                Pos2::new(rect.left(), bottom - height + gap),
                Pos2::new(rect.right(), bottom),
            )
        } else {
            let width = rect.width() / segments as f32;
            let left = rect.left() + index as f32 * width;
            Rect::from_min_max(
                Pos2::new(left, rect.top()),
                Pos2::new(left + width - gap, rect.bottom()),
            )
        };
        let color = eg_segment_color(fraction);
        if lit || is_peak {
            painter.rect_filled(segment.expand(1.0), 1.0, color.gamma_multiply(0.15));
            painter.rect_filled(segment, 0.5, color);
        } else {
            painter.rect_filled(segment, 0.5, EG_UNLIT);
        }
    }
}

// --------------------------------------------------------- FX-05 playhead

/// Playhead with glow and, while playing, a short fading wake behind it.
pub(super) fn eg_playhead(
    painter: &egui::Painter,
    x: f32,
    top: f32,
    bottom: f32,
    playing: bool,
    reduce_motion: bool,
) {
    if playing && !reduce_motion {
        let wake = Rect::from_min_max(Pos2::new(x - 90.0, top), Pos2::new(x, bottom));
        let clear = Color32::from_rgba_unmultiplied(255, 90, 31, 0);
        let warm = Color32::from_rgba_unmultiplied(255, 90, 31, 22);
        let mut mesh = egui::Mesh::default();
        mesh.colored_vertex(wake.left_top(), clear);
        mesh.colored_vertex(wake.right_top(), warm);
        mesh.colored_vertex(wake.right_bottom(), warm);
        mesh.colored_vertex(wake.left_bottom(), clear);
        mesh.add_triangle(0, 1, 2);
        mesh.add_triangle(0, 2, 3);
        painter.add(egui::Shape::mesh(mesh));
    }
    eg_glow_line(
        painter,
        [Pos2::new(x, top), Pos2::new(x, bottom)],
        1.5,
        EG_EMBER,
    );
}

/// Downward triangle marking the playhead on the ruler.
pub(super) fn eg_playhead_cap(painter: &egui::Painter, x: f32, top: f32) {
    let points = vec![
        Pos2::new(x - 6.0, top),
        Pos2::new(x + 6.0, top),
        Pos2::new(x, top + 10.0),
    ];
    painter.add(egui::Shape::convex_polygon(
        points,
        EG_EMBER,
        Stroke::new(3.0_f32, EG_EMBER.gamma_multiply(0.2)),
    ));
}

// ----------------------------------------------------------- FX-06 dot grid

/// Beat dots along the top and bottom edge of a lane.
pub(super) fn eg_dot_grid(painter: &egui::Painter, lane: Rect, beat_xs: impl Iterator<Item = f32>) {
    for x in beat_xs {
        if x < lane.left() || x > lane.right() {
            continue;
        }
        painter.circle_filled(Pos2::new(x, lane.top() + 2.0), 0.9, EG_SMOKE);
        painter.circle_filled(Pos2::new(x, lane.bottom() - 2.0), 0.9, EG_SMOKE);
    }
}

// ------------------------------------------------- FX-07 crop marks + hatch

/// Orange corner brackets with glow instead of a thick selection border.
pub(super) fn eg_crop_marks(painter: &egui::Painter, rect: Rect, color: Color32) {
    let arm = 9.0_f32.min(rect.width() / 3.0).min(rect.height() / 3.0);
    let inset = 3.0;
    for (corner, sx, sy) in [
        (rect.left_top(), 1.0, 1.0),
        (rect.right_top(), -1.0, 1.0),
        (rect.left_bottom(), 1.0, -1.0),
        (rect.right_bottom(), -1.0, -1.0),
    ] {
        let elbow = Pos2::new(corner.x - sx * inset, corner.y - sy * inset);
        let points = vec![
            Pos2::new(elbow.x, elbow.y + sy * (arm + inset)),
            elbow,
            Pos2::new(elbow.x + sx * (arm + inset), elbow.y),
        ];
        eg_glow_path(painter, points, 2.0, color);
    }
}

/// Diagonal hatch, used for long held notes and pads.
pub(super) fn eg_hatch(painter: &egui::Painter, rect: Rect, spacing: f32, color: Color32) {
    let painter = painter.with_clip_rect(rect.intersect(painter.clip_rect()));
    let height = rect.height();
    let mut x = rect.left() - height;
    while x < rect.right() {
        painter.line_segment(
            [
                Pos2::new(x, rect.bottom()),
                Pos2::new(x + height, rect.top()),
            ],
            Stroke::new(1.0_f32, color),
        );
        x += spacing.max(2.0);
    }
}

// --------------------------------------------------------------- keys

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum EgKeyStyle {
    /// Toggle with an LED in the corner.
    Toggle,
    /// Amber toggle for the Arrangement range.
    Loop,
    /// The one filled orange key (Play).
    Primary,
    /// Record: red glyph, red LED.
    Record,
}

/// Legend for an egui button that acts as a hardware key: the same mono
/// face and size as `eg_key`, so every key in the chrome reads alike.
pub(super) fn eg_legend(text: &str) -> egui::RichText {
    egui::RichText::new(text).font(eg_legend_font(11.0))
}

/// Menu and track-action keys share a larger legend on the main toolbar.
pub(super) fn eg_toolbar_legend(text: &str) -> egui::RichText {
    egui::RichText::new(text).font(eg_legend_font(12.0))
}

fn eg_legend_font(size: f32) -> FontId {
    FontId::new(size, egui::FontFamily::Name(EG_FONT_LEGEND.into()))
}

/// The Rusty wordmark is always the dot-matrix face, whatever its size: it is
/// a mark, not a heading, so the 26 px reading rule does not apply.
pub(super) fn eg_wordmark(size: f32) -> FontId {
    FontId::new(size, egui::FontFamily::Name(EG_FONT_DISPLAY.into()))
}

/// Inside a menu or a drop-down list every row can be pressed, so a whole
/// list in lamp red would shout. Rows are bone; the pointer row lights cobalt.
pub(super) fn eg_menu_body(ui: &mut egui::Ui) {
    ui.visuals_mut().widgets.inactive.fg_stroke.color = EG_BONE;
}

/// A menu title in the chrome: a lowercase word in the bold label face.
pub(super) fn eg_menu_title(text: &str) -> egui::RichText {
    egui::RichText::new(text).font(FontId::new(
        13.0,
        egui::FontFamily::Name(EG_FONT_LABEL.into()),
    ))
}

/// What a menu acts on: one dim word above its rows.
pub(super) fn eg_menu_header(ui: &mut egui::Ui, text: &str) {
    let padding = ui.spacing().button_padding.x;
    ui.horizontal(|ui| {
        ui.add_space(padding);
        ui.label(egui::RichText::new(text).font(eg_mono(10.0)).color(EG_ASH));
    });
    ui.separator();
}

/// Height of a key cap, and the space between two caps.
const EG_KEYCAP_H: f32 = 16.0;
const EG_KEYCAP_GAP: f32 = 3.0;
/// Room in front of a menu row's name for its mark: a radio dot or a colour.
const EG_MENU_MARK_W: f32 = 18.0;

/// The legends of a shortcut such as `ctrl+shift+z`, one per key, in capitals
/// like the keys of a keyboard.
fn eg_keycap_legends(keys: &str) -> impl Iterator<Item = String> + '_ {
    keys.split('+')
        .filter(|key| !key.is_empty())
        .map(str::to_uppercase)
}

fn eg_keycap_text(
    painter: &egui::Painter,
    legend: String,
    ink: Color32,
) -> std::sync::Arc<egui::Galley> {
    painter.layout_no_wrap(legend, eg_mono(10.0), ink)
}

fn eg_keycap_width(text: &egui::Galley) -> f32 {
    (text.size().x + 8.0).ceil().max(EG_KEYCAP_H)
}

/// Width of the caps that `eg_keycaps` draws for a shortcut.
pub(super) fn eg_keycaps_width(painter: &egui::Painter, keys: &str) -> f32 {
    let caps: f32 = eg_keycap_legends(keys)
        .map(|legend| {
            eg_keycap_width(&eg_keycap_text(painter, legend, Color32::PLACEHOLDER)) + EG_KEYCAP_GAP
        })
        .sum();
    (caps - EG_KEYCAP_GAP).max(0.0)
}

/// A shortcut as key caps that end at `right`: one cap for each key. `touched`
/// lights them together with the row under the pointer.
pub(super) fn eg_keycaps(painter: &egui::Painter, right: Pos2, keys: &str, touched: bool) {
    let (line, ink) = if touched {
        (EG_ASH, EG_BONE)
    } else {
        (EG_LINE2, EG_ASH)
    };
    let mut left = (right.x - eg_keycaps_width(painter, keys)).round();
    let top = (right.y - EG_KEYCAP_H * 0.5).round();
    for legend in eg_keycap_legends(keys) {
        let text = eg_keycap_text(painter, legend, ink);
        let cap = Rect::from_min_size(
            Pos2::new(left, top),
            Vec2::new(eg_keycap_width(&text), EG_KEYCAP_H),
        );
        painter.rect(
            cap,
            3.0,
            EG_GRAPHITE,
            Stroke::new(1.0_f32, line),
            egui::StrokeKind::Inside,
        );
        painter.galley(cap.center() - text.size() * 0.5, text, ink);
        left = cap.right() + EG_KEYCAP_GAP;
    }
}

/// A row in a menu, or a button in a question: its name and, when a key does
/// the same job, that key as caps at the right end. Every menu that names a
/// shortcut uses this row, so keys look the same everywhere.
#[must_use = "add it to a ui with ui.add"]
pub(super) struct EgMenuItem<'a> {
    label: &'a str,
    keys: &'a str,
    value: Option<(&'a str, bool)>,
    selected: bool,
    radio: Option<bool>,
    swatch: Option<Option<Color32>>,
    framed: bool,
}

impl<'a> EgMenuItem<'a> {
    pub(super) fn new(label: &'a str) -> Self {
        Self {
            label,
            keys: "",
            value: None,
            selected: false,
            radio: None,
            swatch: None,
            framed: false,
        }
    }

    /// The shortcut that does the same, written like `ctrl+shift+z`.
    pub(super) fn keys(mut self, keys: &'a str) -> Self {
        self.keys = keys;
        self
    }

    /// The state of a switch at the right end, such as `on`; `lit` while on.
    pub(super) fn value(mut self, value: &'a str, lit: bool) -> Self {
        self.value = Some((value, lit));
        self
    }

    /// This row is the current choice of its list.
    pub(super) fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }

    /// A radio dot in front of the name, filled when this row is the choice.
    pub(super) fn radio(mut self, on: bool) -> Self {
        self.radio = Some(on);
        self
    }

    /// A square in front of the name for a row that chooses a colour: filled
    /// with the colour, or an empty outline for "no colour of its own".
    pub(super) fn swatch(mut self, color: Option<Color32>) -> Self {
        self.swatch = Some(color);
        self
    }

    /// Boxed like a key even when idle: for the buttons of a question.
    pub(super) fn framed(mut self) -> Self {
        self.framed = true;
        self
    }
}

impl egui::Widget for EgMenuItem<'_> {
    fn ui(self, ui: &mut egui::Ui) -> egui::Response {
        let Self {
            label,
            keys,
            value,
            selected,
            radio,
            swatch,
            framed,
        } = self;
        let padding = ui.spacing().button_padding;
        let font = egui::TextStyle::Button.resolve(ui.style());
        let name = ui
            .painter()
            .layout_no_wrap(label.to_owned(), font, Color32::PLACEHOLDER);
        let state = value.map(|(text, lit)| {
            let color = if lit { EG_EMBER } else { EG_ASH };
            ui.painter()
                .layout_no_wrap(text.to_owned(), eg_mono(11.0), color)
        });
        let lead = if radio.is_some() || swatch.is_some() {
            EG_MENU_MARK_W
        } else {
            0.0
        };
        let tail = eg_keycaps_width(ui.painter(), keys)
            + state.as_ref().map_or(0.0, |text| text.size().x);
        let gap = if tail > 0.0 { EG_GRID * 2.0 } else { 0.0 };
        let desired = Vec2::new(
            padding.x * 2.0 + lead + name.size().x + gap + tail,
            (name.size().y + padding.y * 2.0).max(ui.spacing().interact_size.y),
        );
        let (rect, response) = ui.allocate_at_least(desired, Sense::click());
        let chosen = selected || radio == Some(true);
        let enabled = ui.is_enabled();
        response.widget_info(|| {
            egui::WidgetInfo::selected(egui::WidgetType::Button, enabled, chosen, label)
        });
        if !ui.is_rect_visible(rect) {
            return response;
        }
        let visuals = ui.style().interact_selectable(&response, selected);
        let touched =
            response.hovered() || response.is_pointer_button_down_on() || response.has_focus();
        let painter = ui.painter();
        if framed || selected || touched {
            painter.rect(
                rect.expand(visuals.expansion),
                visuals.corner_radius,
                visuals.weak_bg_fill,
                visuals.bg_stroke,
                egui::StrokeKind::Inside,
            );
        }
        let ink = visuals.text_color();
        let middle = rect.center().y;
        let left = rect.left() + padding.x;
        if let Some(on) = radio {
            let center = Pos2::new(left + 6.0, middle);
            painter.circle(center, 6.0, visuals.bg_fill, visuals.bg_stroke);
            if on {
                painter.circle_filled(center, 3.0, ink);
            }
        }
        if let Some(color) = swatch {
            let square = Rect::from_center_size(Pos2::new(left + 5.0, middle), Vec2::splat(10.0));
            match color {
                Some(color) => {
                    painter.rect_filled(square, 0.0, color);
                }
                None => {
                    painter.rect_stroke(
                        square,
                        0.0,
                        Stroke::new(1.0_f32, EG_ASH),
                        egui::StrokeKind::Inside,
                    );
                }
            }
        }
        painter.galley(
            Pos2::new(left + lead, middle - name.size().y * 0.5),
            name,
            ink,
        );
        let right = Pos2::new(rect.right() - padding.x, middle);
        eg_keycaps(painter, right, keys, touched);
        if let Some(text) = state {
            let at = Pos2::new(right.x - text.size().x, middle - text.size().y * 0.5);
            painter.galley(at, text, EG_ASH);
        }
        response
    }
}

/// A tab as a key: always boxed, lamp legend when idle, lit when chosen.
pub(super) fn eg_tab<V: PartialEq>(
    ui: &mut egui::Ui,
    current: &mut V,
    value: V,
    text: impl Into<egui::WidgetText>,
) -> egui::Response {
    let selected = *current == value;
    let mut response = ui.add(
        egui::Button::new(text)
            .selected(selected)
            .frame_when_inactive(true),
    );
    if response.clicked() && !selected {
        *current = value;
        response.mark_changed();
    }
    response
}

/// Point size of a symbol legend: about half the key's short side, so a
/// glyph never crowds its key. 22 px keys get 11 pt, 40 px keys get 16 pt.
fn eg_key_glyph_size(size: Vec2) -> f32 {
    (size.min_elem() * 0.5).clamp(9.0, 16.0)
}

/// Every lettered legend (M, S, TAP, SAVE) is the same mono 11 face; only a
/// symbol legend (▶ ■ ‹ › ↻) is drawn in the interface face, scaled to fit.
pub(super) fn eg_key_legend_font(label: &str, size: Vec2) -> egui::FontId {
    if label.chars().any(char::is_alphanumeric) {
        eg_legend_font(11.0)
    } else {
        eg_ui(eg_key_glyph_size(size))
    }
}

/// Square hardware key. `on` lights the LED (or fills a Primary key).
pub(super) fn eg_key(
    ui: &mut egui::Ui,
    id_salt: impl std::hash::Hash,
    size: Vec2,
    label: &str,
    on: bool,
    style: EgKeyStyle,
) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
    let _ = id_salt;
    if !ui.is_rect_visible(rect) {
        return response;
    }
    // Clipped to the key plus the 2 px it travels when pressed: nothing a
    // key draws, glow included, leaves its own box.
    let painter = ui.painter_at(rect.expand2(Vec2::new(0.0, 2.0)));
    let pressed = response.is_pointer_button_down_on();
    let hovered = response.hovered() || pressed;
    let body = rect.translate(Vec2::new(0.0, if pressed { 1.0 } else { 0.0 }));
    let lit = on && style != EgKeyStyle::Primary;
    // Black keys with a stronger edge; orange when live, cobalt under the
    // pointer. Fills are black glass tinted by the state, never grey.
    let (fill, stroke, text) = match (style, on) {
        (EgKeyStyle::Primary, true) => (EG_EMBER, EG_EMBER_HI, EG_VOID),
        (EgKeyStyle::Primary, false) if hovered => (EG_COBALT_LO, EG_COBALT, EG_EMBER),
        (EgKeyStyle::Primary, false) => (EG_CARBON, EG_LINE2, EG_EMBER),
        (EgKeyStyle::Record, true) => (Color32::from_rgb(52, 8, 8), EG_REC, EG_BONE),
        (EgKeyStyle::Loop, true) => (
            EG_AMBER.gamma_multiply(0.13),
            if hovered {
                EG_COBALT
            } else {
                EG_AMBER.gamma_multiply(0.75)
            },
            EG_AMBER,
        ),
        (_, true) => (
            EG_EMBER_LO,
            if hovered {
                EG_COBALT
            } else {
                EG_EMBER.gamma_multiply(0.75)
            },
            EG_BONE,
        ),
        _ if hovered => (EG_COBALT_LO, EG_COBALT, EG_BONE),
        _ => (EG_CARBON, EG_LINE2, EG_BONE),
    };
    painter.rect_filled(body, EG_KEY_RADIUS, fill);
    if style == EgKeyStyle::Primary && on {
        // Phosphor bloom on the inside of the key: brighter at the rim,
        // contained by the key's own outline.
        painter.rect_stroke(
            body.shrink(1.0),
            EG_KEY_RADIUS,
            Stroke::new(2.0_f32, EG_EMBER_HI.gamma_multiply(0.55)),
            egui::StrokeKind::Inside,
        );
    } else if lit {
        let rim = if style == EgKeyStyle::Loop {
            EG_AMBER
        } else {
            EG_EMBER
        };
        painter.rect_stroke(
            body.shrink(1.0),
            EG_KEY_RADIUS,
            Stroke::new(1.0_f32, rim.gamma_multiply(0.18)),
            egui::StrokeKind::Inside,
        );
    }
    painter.rect_stroke(
        body,
        EG_KEY_RADIUS,
        Stroke::new(1.0_f32, stroke),
        egui::StrokeKind::Inside,
    );
    // 1 px top highlight: depth from light, not from lighter fills.
    painter.line_segment(
        [
            Pos2::new(body.left() + 3.0, body.top() + 1.5),
            Pos2::new(body.right() - 3.0, body.top() + 1.5),
        ],
        Stroke::new(
            1.0_f32,
            Color32::from_white_alpha(if style == EgKeyStyle::Primary && on {
                80
            } else {
                14
            }),
        ),
    );
    let led_color = match style {
        EgKeyStyle::Record => EG_REC,
        EgKeyStyle::Loop => EG_AMBER,
        _ => EG_EMBER,
    };
    // Keys under 30 pt wide (M, S, ‹, ›) have no room for an LED.
    if style != EgKeyStyle::Primary && size.x >= 30.0 {
        eg_led(
            &painter,
            Pos2::new(body.right() - 7.0, body.top() + 7.0),
            on,
            led_color,
        );
    }
    let text_color = if style == EgKeyStyle::Record && !on {
        EG_REC
    } else if on && style == EgKeyStyle::Toggle {
        EG_EMBER
    } else {
        text
    };
    if label == "●" {
        // The UI font has no black circle; paint it so the key never shows tofu.
        painter.circle_filled(body.center(), eg_key_glyph_size(size) * 0.4, text_color);
        return response;
    }
    painter.text(
        body.center(),
        egui::Align2::CENTER_CENTER,
        label,
        eg_key_legend_font(label, size),
        text_color,
    );
    response
}

// ------------------------------------------------------------- knob

/// Rotary knob: 270-degree sweep, ticks, glowing value arc. The value arc
/// is ember; device faces use `eg_knob_wired` so each knob carries its
/// control colour. Returns the response; `value` is clamped to 0..=1.
pub(super) fn eg_knob(
    ui: &mut egui::Ui,
    value: &mut f32,
    diameter: f32,
    light: bool,
) -> egui::Response {
    eg_knob_wired(ui, value, diameter, light, EG_EMBER)
}

/// Control colour by position on a device face (rule 2, colour is a wire):
/// c1 cobalt, c2 amber, c3 bone, c4 ember, repeating every four controls.
pub(super) fn eg_control_color(slot: usize) -> Color32 {
    [EG_COBALT, EG_AMBER, EG_BONE, EG_EMBER][slot % 4]
}

/// The control colour for the next knob laid out in `ui` this frame: the
/// first knob in a row is c1 (cobalt), the second c2 (amber) and so on, so a
/// device face gets its colour wiring from position without each call site
/// counting.
pub(super) fn eg_next_control_color(ui: &egui::Ui) -> Color32 {
    let key = ui.id().with("eg-control-slot");
    let pass = ui.ctx().cumulative_pass_nr();
    let slot = ui.ctx().data_mut(|data| {
        let entry = data.get_temp_mut_or_insert_with(key, || (pass, 0_usize));
        if entry.0 != pass {
            *entry = (pass, 0);
        }
        let slot = entry.1;
        entry.1 += 1;
        slot
    });
    eg_control_color(slot)
}

/// One mouse-wheel notch moves a knob 2% of its travel; with Shift, 0.5%.
const EG_KNOB_WHEEL_STEP: f32 = 0.02;
const EG_KNOB_WHEEL_FINE: f32 = 0.005;
/// Points of wheel delta egui reports for one notch of a line-based wheel
/// (`InputOptions::line_scroll_speed` on native).
const EG_WHEEL_NOTCH: f32 = 40.0;

/// Knob input on its own so tests can drive it: vertical drag (Shift is
/// fine) and the mouse wheel while the pointer is over the knob. A wheel turn
/// over a knob turns the knob and does not also scroll the panel under it.
fn eg_knob_input(ui: &egui::Ui, response: &egui::Response, value: f32) -> f32 {
    let mut next = value;
    if response.dragged() {
        let fine = ui.input(|input| input.modifiers.shift);
        let per_pixel = if fine { 1.0 / 640.0 } else { 1.0 / 160.0 };
        next -= response.drag_delta().y * per_pixel;
    }
    eg_wheel_nudge(ui, response, next).clamp(0.0, 1.0)
}

/// `eg_knob` with its value arc in `color`. Everything it draws, the glow
/// included, stays inside the knob's own square.
pub(super) fn eg_knob_wired(
    ui: &mut egui::Ui,
    value: &mut f32,
    diameter: f32,
    light: bool,
    color: Color32,
) -> egui::Response {
    eg_knob_drawn(ui, value, diameter, light, color, false)
}

/// A knob whose arc grows from 12 o'clock both ways, for values with a
/// centre such as pan: at the centre it shows no arc at all.
pub(super) fn eg_knob_bipolar(
    ui: &mut egui::Ui,
    value: &mut f32,
    diameter: f32,
    color: Color32,
) -> egui::Response {
    eg_knob_drawn(ui, value, diameter, false, color, true)
}

fn eg_knob_drawn(
    ui: &mut egui::Ui,
    value: &mut f32,
    diameter: f32,
    light: bool,
    color: Color32,
    bipolar: bool,
) -> egui::Response {
    let (_, mut response) =
        ui.allocate_exact_size(Vec2::splat(diameter + 6.0), Sense::click_and_drag());
    let next = eg_knob_input(ui, &response, *value);
    if (next - *value).abs() > f32::EPSILON {
        *value = next;
        response.mark_changed();
    }
    let response = response.on_hover_cursor(egui::CursorIcon::ResizeVertical);
    eg_paint_knob(ui, &response, *value, diameter, light, color, bipolar);
    response
}

pub(super) fn eg_paint_knob(
    ui: &egui::Ui,
    response: &egui::Response,
    value: f32,
    diameter: f32,
    light: bool,
    color: Color32,
    bipolar: bool,
) {
    let rect = response.rect;
    if !ui.is_rect_visible(rect) {
        return;
    }
    let painter = ui.painter_at(rect);
    let hot = response.hovered() || response.dragged() || response.has_focus();
    let center = rect.center();
    let radius = (diameter * 0.5 - 4.0).max(4.0);
    let start = -225.0_f32.to_radians();
    let end = 45.0_f32.to_radians();
    let at = |angle: f32, r: f32| center + Vec2::new(angle.cos(), angle.sin()) * r;
    let tick = if hot {
        EG_COBALT
    } else if light {
        Color32::from_rgb(143, 140, 133)
    } else {
        EG_SMOKE
    };
    for step in 0..=10 {
        let angle = start + (end - start) * step as f32 / 10.0;
        painter.line_segment(
            [at(angle, radius + 3.0), at(angle, radius + 1.0)],
            Stroke::new(1.0_f32, tick),
        );
    }
    let arc = |from: f32, to: f32| -> Vec<Pos2> {
        let steps = 32;
        (0..=steps)
            .map(|index| {
                at(
                    from + (to - from) * index as f32 / steps as f32,
                    radius - 1.0,
                )
            })
            .collect()
    };
    painter.add(egui::Shape::line(
        arc(start, end),
        Stroke::new(
            2.5_f32,
            if light {
                Color32::from_rgb(201, 198, 190)
            } else {
                Color32::from_rgb(38, 38, 41)
            },
        ),
    ));
    let angle = start + (end - start) * value.clamp(0.0, 1.0);
    let origin = if bipolar { (start + end) * 0.5 } else { start };
    if (angle - origin).abs() > 0.004 {
        let path = arc(origin, angle);
        for (scale, alpha) in [(2.6_f32, 0.10_f32), (1.7, 0.24)] {
            painter.add(egui::Shape::line(
                path.clone(),
                Stroke::new(2.5_f32 * scale, color.gamma_multiply(alpha)),
            ));
        }
        painter.add(egui::Shape::line(path, Stroke::new(2.5_f32, color)));
    }
    let (body, outline, pointer) = if light {
        (
            Color32::from_rgb(244, 243, 239),
            if hot {
                EG_COBALT
            } else {
                Color32::from_rgb(169, 166, 159)
            },
            EG_CHASSIS_INK,
        )
    } else {
        (EG_CARBON, if hot { EG_COBALT } else { EG_LINE2 }, EG_BONE)
    };
    let body_radius = (radius - 5.0).max(radius * 0.5);
    painter.circle(center, body_radius, body, Stroke::new(1.0_f32, outline));
    painter.line_segment(
        [
            at(angle, 3.0_f32.min(body_radius * 0.5)),
            at(angle, body_radius - 1.0),
        ],
        Stroke::new(2.0_f32, pointer),
    );
}

/// Hardware fader: a thin black slot with tick marks and a black-glass cap
/// whose centre line glows in `color`, inside the cap. `value` runs over
/// `0..=max`; `unity` gets the long tick. Drag moves the cap with the
/// pointer (Shift is fine), the wheel nudges it 2% a notch, double-click
/// returns to unity. Vertical faders rise upward.
pub(super) fn eg_fader(
    ui: &mut egui::Ui,
    value: &mut f32,
    max: f32,
    unity: f32,
    size: Vec2,
    vertical: bool,
    color: Color32,
) -> egui::Response {
    let (rect, mut response) = ui.allocate_exact_size(size, Sense::click_and_drag());
    let cap_len = if vertical { 14.0 } else { 12.0 };
    let travel = if vertical {
        rect.height() - cap_len
    } else {
        rect.width() - cap_len
    };
    let max = max.max(f32::EPSILON);
    // The value is only written back when the user moved the fader, so a
    // value that does not survive the round trip through `normal` exactly
    // never reads as an edit.
    let start = (*value / max).clamp(0.0, 1.0);
    let mut normal = start;
    if response.double_clicked() {
        normal = (unity / max).clamp(0.0, 1.0);
    } else if response.dragged() {
        let fine = ui.input(|input| input.modifiers.shift);
        let delta = if vertical {
            -response.drag_delta().y
        } else {
            response.drag_delta().x
        };
        normal += delta / travel.max(1.0) * if fine { 0.25 } else { 1.0 };
    }
    let normal = eg_wheel_nudge(ui, &response, normal).clamp(0.0, 1.0);
    if normal != start {
        *value = normal * max;
        response.mark_changed();
    }
    let response = response.on_hover_cursor(if vertical {
        egui::CursorIcon::ResizeVertical
    } else {
        egui::CursorIcon::ResizeHorizontal
    });
    if !ui.is_rect_visible(rect) {
        return response;
    }
    let painter = ui.painter_at(rect);
    let hot = response.hovered() || response.dragged();
    let normal = (*value / max).clamp(0.0, 1.0);
    let unity_normal = (unity / max).clamp(0.0, 1.0);
    let pos = |n: f32| {
        if vertical {
            rect.bottom() - cap_len * 0.5 - n * travel
        } else {
            rect.left() + cap_len * 0.5 + n * travel
        }
    };
    // Slot and ticks.
    let mid = if vertical {
        rect.center().x
    } else {
        rect.center().y
    };
    let slot = if vertical {
        Rect::from_center_size(Pos2::new(mid, rect.center().y), Vec2::new(4.0, travel))
    } else {
        Rect::from_center_size(Pos2::new(rect.center().x, mid), Vec2::new(travel, 4.0))
    };
    // Ten short ticks, and one long tick exactly at unity.
    for step in 0..=11 {
        let (at, reach, ink) = if step == 11 {
            (pos(unity_normal), 8.0, EG_ASH)
        } else {
            (pos(step as f32 / 10.0), 4.0, EG_SMOKE)
        };
        if vertical {
            painter.line_segment(
                [Pos2::new(mid - 4.0 - reach, at), Pos2::new(mid - 4.0, at)],
                Stroke::new(1.0_f32, ink),
            );
            painter.line_segment(
                [Pos2::new(mid + 4.0, at), Pos2::new(mid + 4.0 + reach, at)],
                Stroke::new(1.0_f32, ink),
            );
        } else {
            painter.line_segment(
                [
                    Pos2::new(at, mid - 4.0 - reach * 0.5),
                    Pos2::new(at, mid - 4.0),
                ],
                Stroke::new(1.0_f32, ink),
            );
        }
    }
    painter.rect_filled(slot, 2.0, EG_VOID);
    painter.rect_stroke(
        slot,
        2.0,
        Stroke::new(1.0_f32, EG_LINE2),
        egui::StrokeKind::Inside,
    );
    // Level fill from the bottom (or left) to the cap, in the wire colour.
    let fill = if vertical {
        Rect::from_min_max(
            Pos2::new(slot.left() + 1.0, pos(normal)),
            Pos2::new(slot.right() - 1.0, slot.bottom() - 1.0),
        )
    } else {
        Rect::from_min_max(
            Pos2::new(slot.left() + 1.0, slot.top() + 1.0),
            Pos2::new(pos(normal), slot.bottom() - 1.0),
        )
    };
    if fill.is_positive() {
        painter.rect_filled(fill, 1.0, color.gamma_multiply(0.55));
    }
    // Cap.
    let cap = if vertical {
        Rect::from_center_size(
            Pos2::new(mid, pos(normal)),
            Vec2::new((rect.width() - 2.0).min(28.0), cap_len),
        )
    } else {
        Rect::from_center_size(
            Pos2::new(pos(normal), mid),
            Vec2::new(cap_len, (rect.height() - 2.0).min(18.0)),
        )
    };
    painter.rect_filled(cap, 3.0, if hot { EG_COBALT_LO } else { EG_CARBON });
    painter.rect_stroke(
        cap,
        3.0,
        Stroke::new(1.0_f32, if hot { EG_COBALT } else { EG_LINE2 }),
        egui::StrokeKind::Inside,
    );
    let (a, b) = if vertical {
        (
            Pos2::new(cap.left() + 4.0, cap.center().y),
            Pos2::new(cap.right() - 4.0, cap.center().y),
        )
    } else {
        (
            Pos2::new(cap.center().x, cap.top() + 4.0),
            Pos2::new(cap.center().x, cap.bottom() - 4.0),
        )
    };
    let across = if vertical {
        Vec2::new(0.0, 1.0)
    } else {
        Vec2::new(1.0, 0.0)
    };
    painter.line_segment(
        [a - across * 1.5, b - across * 1.5],
        Stroke::new(1.0_f32, color.gamma_multiply(0.22)),
    );
    painter.line_segment(
        [a + across * 1.5, b + across * 1.5],
        Stroke::new(1.0_f32, color.gamma_multiply(0.22)),
    );
    painter.line_segment([a, b], Stroke::new(2.0_f32, color));
    response
}

/// Mouse wheel over a hovered control: 2% a notch (Shift 0.5%), and the
/// scroll is consumed so the panel underneath stays put.
fn eg_wheel_nudge(ui: &egui::Ui, response: &egui::Response, value: f32) -> f32 {
    eg_wheel_nudge_by(ui, response, value, EG_KNOB_WHEEL_STEP, EG_KNOB_WHEEL_FINE)
}

pub(super) fn eg_wheel_nudge_by(
    ui: &egui::Ui,
    response: &egui::Response,
    value: f32,
    step: f32,
    fine_step: f32,
) -> f32 {
    if !response.hovered() {
        return value;
    }
    let ctx = ui.ctx();
    let pass = ctx.cumulative_pass_nr();
    let consumed = egui::Id::new("eg-wheel-consumed-pass");
    if ctx.data(|data| data.get_temp::<u64>(consumed)) == Some(pass) {
        return value;
    }
    let options = ctx.options(|options| options.input_options);
    let (edit, zoom, saw_wheel) = ui.input(|input| {
        let mut edit = None;
        let mut total = Vec2::ZERO;
        let mut zoom = Vec2::ZERO;
        let mut saw_wheel = false;
        let mut saw_zoom = false;
        // Egui's raw delta also includes Ctrl/Cmd zoom events. Use each
        // event's modifiers, rather than the modifiers at the end of the
        // frame, so ordinary Shift wheel and zoom can coexist in one frame.
        for event in &input.events {
            let egui::Event::MouseWheel {
                unit,
                delta,
                modifiers,
            } = event
            else {
                continue;
            };
            saw_wheel = true;
            let mut delta = *delta
                * match unit {
                    egui::MouseWheelUnit::Point => 1.0,
                    egui::MouseWheelUnit::Line => options.line_scroll_speed,
                    egui::MouseWheelUnit::Page => input.viewport_rect().height(),
                };
            // Match egui's unit/axis conversion for both kinds of event.
            let horizontal = modifiers.matches_any(options.horizontal_scroll_modifier);
            let vertical = modifiers.matches_any(options.vertical_scroll_modifier);
            if horizontal && !vertical {
                delta = Vec2::new(delta.x + delta.y, 0.0);
            } else if vertical && !horizontal {
                delta = Vec2::new(0.0, delta.x + delta.y);
            }
            total += delta;
            if modifiers.matches_any(options.zoom_modifier) {
                saw_zoom = true;
                zoom += delta;
            } else {
                *edit.get_or_insert(0.0) += (delta.x + delta.y) / EG_WHEEL_NOTCH
                    * if modifiers.shift { fine_step } else { step };
            }
        }
        if input.raw_scroll_delta != total {
            // An earlier widget may have consumed some/all of the raw input
            // without removing its events. Never resurrect their delta. For
            // ordinary wheel preserve the old remaining-raw behavior. After
            // a mixed/zoom change, attribution is ambiguous: leave it alone.
            // Compare vectors, not their sums: mixed Shift and Ctrl can have
            // opposite magnitudes on different axes without being consumed.
            if saw_zoom {
                return (None, input.raw_scroll_delta, saw_wheel);
            }
            let raw = input.raw_scroll_delta;
            let remaining = (raw.x + raw.y) / EG_WHEEL_NOTCH
                * if input.modifiers.shift {
                    fine_step
                } else {
                    step
                };
            return (Some(remaining), Vec2::ZERO, saw_wheel);
        }
        (edit, zoom, saw_wheel)
    });
    if saw_wheel && edit.is_none() {
        return value; // Zoom belongs to the canvas, not the hovered control.
    }
    if saw_wheel {
        // Preserve the reserved raw portion, but let at most one hovered
        // control own the ordinary wheel events in this pass, even if they
        // cancel the zoom's raw sum. Existing smooth panel scroll is consumed.
        ctx.data_mut(|data| data.insert_temp(consumed, pass));
    }
    ctx.input_mut(|input| {
        input.smooth_scroll_delta = Vec2::ZERO;
        input.raw_scroll_delta = zoom;
    });
    value + edit.unwrap_or(0.0)
}

/// `eg_param_knob` for a whole-number parameter such as a MIDI value or a
/// percentage. The readout is the number followed by `suffix`.
#[allow(clippy::too_many_arguments)]
pub(super) fn eg_param_knob_u8(
    ui: &mut egui::Ui,
    id_salt: impl std::hash::Hash,
    value: &mut u8,
    range: std::ops::RangeInclusive<u8>,
    default: u8,
    label: &str,
    suffix: &str,
) -> egui::Response {
    let mut wide = f32::from(*value);
    let readout = format!("{value}{suffix}");
    let response = eg_param_knob(
        ui,
        id_salt,
        &mut wide,
        f32::from(*range.start())..=f32::from(*range.end()),
        f32::from(default),
        label,
        &readout,
        false,
    );
    let next = wide
        .round()
        .clamp(f32::from(*range.start()), f32::from(*range.end())) as u8;
    if next != *value {
        *value = next;
    }
    response
}

/// A labelled knob for one parameter in a 56 px column: knob, one-word label
/// in dim mono, value in ink mono. Rows of these line up on the 8 px grid.
/// Drag, Shift-drag (fine), the wheel and double-click (reset to `default`)
/// all work. `value` is in `range`; `log` maps the travel logarithmically.
#[allow(clippy::too_many_arguments)]
pub(super) fn eg_param_knob(
    ui: &mut egui::Ui,
    id_salt: impl std::hash::Hash,
    value: &mut f32,
    range: std::ops::RangeInclusive<f32>,
    default: f32,
    label: &str,
    readout: &str,
    log: bool,
) -> egui::Response {
    let (lo, hi) = (*range.start(), *range.end());
    let to_normal = |v: f32| {
        if log && lo > 0.0 {
            ((v.max(lo) / lo).ln() / (hi / lo).ln()).clamp(0.0, 1.0)
        } else if hi > lo {
            ((v - lo) / (hi - lo)).clamp(0.0, 1.0)
        } else {
            0.0
        }
    };
    let from_normal = |n: f32| {
        if log && lo > 0.0 {
            lo * (hi / lo).powf(n)
        } else {
            lo + (hi - lo) * n
        }
    };
    ui.push_id(id_salt, |ui| {
        ui.allocate_ui_with_layout(
            Vec2::new(56.0, 64.0),
            egui::Layout::top_down(egui::Align::Center),
            |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                let mut normal = to_normal(*value);
                let mut response = eg_knob_wired(ui, &mut normal, 30.0, false, EG_EMBER);
                if response.double_clicked() {
                    *value = default.clamp(lo, hi);
                    response.mark_changed();
                } else if response.changed() {
                    *value = from_normal(normal);
                }
                let (text_rect, _) = ui.allocate_exact_size(Vec2::new(56.0, 26.0), Sense::hover());
                let painter = ui.painter();
                painter.text(
                    Pos2::new(text_rect.center().x, text_rect.top() + 6.0),
                    egui::Align2::CENTER_CENTER,
                    label,
                    eg_mono(9.0),
                    if response.hovered() {
                        EG_COBALT
                    } else {
                        EG_ASH
                    },
                );
                painter.text(
                    Pos2::new(text_rect.center().x, text_rect.top() + 19.0),
                    egui::Align2::CENTER_CENTER,
                    readout,
                    eg_mono(11.0),
                    EG_BONE,
                );
                response
            },
        )
        .inner
    })
    .inner
}

// --------------------------------------------------------------- scope

/// Polyline oscilloscope with glow, from the newest samples of a ring.
pub(super) fn eg_scope(painter: &egui::Painter, rect: Rect, samples: &[f32]) {
    painter.rect_filled(rect, 3.0, Color32::from_rgb(3, 3, 3));
    painter.rect_stroke(
        rect,
        3.0,
        Stroke::new(1.0_f32, EG_LINE2),
        egui::StrokeKind::Inside,
    );
    painter.line_segment(
        [
            Pos2::new(rect.left(), rect.center().y),
            Pos2::new(rect.right(), rect.center().y),
        ],
        Stroke::new(1.0_f32, EG_LINE),
    );
    if samples.len() < 2 {
        return;
    }
    let half = rect.height() * 0.5 - 3.0;
    let step = rect.width() / (samples.len() - 1) as f32;
    let points = samples
        .iter()
        .enumerate()
        .map(|(index, sample)| {
            Pos2::new(
                rect.left() + index as f32 * step,
                rect.center().y - sample.clamp(-1.0, 1.0) * half,
            )
        })
        .collect();
    eg_glow_path(painter, points, 1.2, EG_EMBER);
}

// ------------------------------------------------------- labels and panels

/// Tiny spaced uppercase label: "labels whisper, values speak".
pub(super) fn eg_label(
    painter: &egui::Painter,
    pos: Pos2,
    align: egui::Align2,
    text: &str,
    color: Color32,
) -> Rect {
    // Silkscreen is uppercase, but unit symbols keep their standard case.
    let upper: String = text
        .split(' ')
        .map(|word| match word {
            "dB" | "db" | "DB" => "dB".to_string(),
            "Hz" | "hz" | "HZ" => "Hz".to_string(),
            "kHz" | "khz" | "KHZ" => "kHz".to_string(),
            "ms" | "MS" => "ms".to_string(),
            _ => word.to_uppercase(),
        })
        .collect::<Vec<_>>()
        .join(" ");
    let spaced: String = upper.chars().flat_map(|ch| [ch, '\u{2009}']).collect();
    painter.text(pos, align, spaced.trim_end(), eg_mono(9.5), color)
}

/// Rusty's closed glyph vocabulary for lists, category keys and empty states.
/// Each glyph is a few 1 px strokes inside a square; add new ones only through
/// the registry in `.agents/skills/rusty-design/references/rusty-adaptation.md`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum EgGlyph {
    /// An audio effect: a knob with its pointer.
    Circle,
    /// Audio: a decaying wave.
    Wave,
    /// An instrument: three keys.
    Keys,
    /// A MIDI effect: rising event dots.
    Dots,
    /// A plug-in: a socket with two pins.
    Plug,
    /// A folder on disk.
    Folder,
    /// A MIDI file: a note head and stem.
    Note,
    /// The factory library: a crate.
    Crate,
    /// Everything: four cells.
    Grid,
    /// Saved settings: two stacked cards.
    Stack,
    /// Mixing: three fader lanes.
    Sliders,
    Grip,
    Lock,
    /// Remove: two crossed lines.
    Close,
    /// Mastering: a ceiling with a peak under it.
    Ceiling,
}

/// Draw one glyph centred in `rect` with 1 px strokes.
pub(super) fn eg_glyph_icon(painter: &egui::Painter, rect: Rect, glyph: EgGlyph, ink: Color32) {
    let stroke = Stroke::new(1.0_f32, ink);
    let side = rect.width().min(rect.height());
    let r = Rect::from_center_size(rect.center(), Vec2::splat(side));
    let c = r.center();
    let at = |x: f32, y: f32| Pos2::new(r.left() + x * side, r.top() + y * side);
    match glyph {
        EgGlyph::Circle => {
            painter.circle_stroke(c, side * 0.45, stroke);
            painter.line_segment([c, c + Vec2::angled(-2.3) * side * 0.32], stroke);
        }
        EgGlyph::Wave => {
            let points = (0..=12)
                .map(|step| {
                    let t = step as f32 / 12.0;
                    at(t, 0.5 + (t * 9.5).sin() * 0.36 * (1.0 - t * 0.8))
                })
                .collect();
            painter.add(egui::Shape::line(points, stroke));
        }
        EgGlyph::Keys => {
            let body = Rect::from_min_max(at(0.0, 0.12), at(1.0, 0.88));
            painter.rect_stroke(body, 1.0, stroke, egui::StrokeKind::Inside);
            for third in [1.0 / 3.0, 2.0 / 3.0] {
                let x = body.left() + body.width() * third;
                painter.line_segment(
                    [Pos2::new(x, body.center().y), Pos2::new(x, body.bottom())],
                    stroke,
                );
                painter.rect_filled(
                    Rect::from_min_max(
                        Pos2::new(x - 1.0, body.top()),
                        Pos2::new(x + 1.0, body.center().y + 1.0),
                    ),
                    0.0,
                    ink,
                );
            }
        }
        EgGlyph::Dots => {
            for step in 0..3 {
                let t = step as f32;
                painter.circle_filled(
                    at(0.15 + t * 0.35, 0.82 - t * 0.32),
                    (side * 0.11).max(1.2),
                    ink,
                );
            }
        }
        EgGlyph::Plug => {
            let body = Rect::from_min_max(at(0.1, 0.42), at(0.9, 0.98));
            painter.rect_stroke(body, 2.0, stroke, egui::StrokeKind::Inside);
            for x in [0.34, 0.66] {
                painter.line_segment([at(x, 0.05), at(x, 0.42)], stroke);
            }
        }
        EgGlyph::Folder => {
            painter.add(egui::Shape::closed_line(
                vec![
                    at(0.0, 0.18),
                    at(0.38, 0.18),
                    at(0.5, 0.32),
                    at(1.0, 0.32),
                    at(1.0, 0.9),
                    at(0.0, 0.9),
                ],
                stroke,
            ));
        }
        EgGlyph::Note => {
            painter.circle_filled(at(0.36, 0.76), side * 0.17, ink);
            painter.line_segment([at(0.53, 0.76), at(0.53, 0.06)], stroke);
            painter.line_segment([at(0.53, 0.06), at(0.88, 0.3)], stroke);
        }
        EgGlyph::Crate => {
            painter.add(egui::Shape::line(
                vec![at(0.0, 0.2), at(0.0, 0.94), at(1.0, 0.94), at(1.0, 0.2)],
                stroke,
            ));
            painter.line_segment([at(0.0, 0.57), at(1.0, 0.57)], stroke);
        }
        EgGlyph::Stack => {
            painter.rect_stroke(
                Rect::from_min_max(at(0.0, 0.3), at(0.76, 1.0)),
                1.0,
                stroke,
                egui::StrokeKind::Inside,
            );
            painter.add(egui::Shape::line(
                vec![
                    at(0.24, 0.3),
                    at(0.24, 0.0),
                    at(1.0, 0.0),
                    at(1.0, 0.7),
                    at(0.76, 0.7),
                ],
                stroke,
            ));
        }
        EgGlyph::Grid => {
            for (x, y) in [(0.0, 0.0), (0.56, 0.0), (0.0, 0.56), (0.56, 0.56)] {
                painter.rect_stroke(
                    Rect::from_min_size(at(x, y), Vec2::splat(side * 0.44)),
                    1.0,
                    stroke,
                    egui::StrokeKind::Inside,
                );
            }
        }
        EgGlyph::Sliders => {
            for (row, knob) in [(0.22, 0.34), (0.5, 0.68), (0.78, 0.44)] {
                painter.line_segment([at(0.0, row), at(1.0, row)], stroke);
                painter.rect_filled(
                    Rect::from_center_size(at(knob, row), Vec2::splat(side * 0.16)),
                    0.0,
                    ink,
                );
            }
        }
        EgGlyph::Grip => {
            for x in [0.3, 0.7] {
                for y in [0.1, 0.5, 0.9] {
                    painter.circle_filled(at(x, y), 1.0, ink);
                }
            }
        }
        EgGlyph::Lock => {
            painter.circle_stroke(at(0.5, 0.35), side * 0.27, stroke);
            painter.rect_filled(Rect::from_min_max(at(0.1, 0.4), at(0.9, 0.97)), 0.0, ink);
            painter.circle_filled(at(0.5, 0.64), 1.0, EG_VOID);
        }
        EgGlyph::Close => {
            painter.line_segment([at(0.0, 0.0), at(1.0, 1.0)], stroke);
            painter.line_segment([at(1.0, 0.0), at(0.0, 1.0)], stroke);
        }
        EgGlyph::Ceiling => {
            painter.line_segment([at(0.0, 0.12), at(1.0, 0.12)], stroke);
            painter.add(egui::Shape::line(
                vec![
                    at(0.0, 0.86),
                    at(0.22, 0.68),
                    at(0.36, 0.82),
                    at(0.62, 0.12),
                    at(0.78, 0.56),
                    at(1.0, 0.78),
                ],
                stroke,
            ));
        }
    }
}

/// A count that fits a small key: two digits up to 99, then 1.2k style.
pub(super) fn eg_compact_count(count: usize) -> String {
    match count {
        0..=99 => format!("{count:02}"),
        100..=999 => count.to_string(),
        _ if count < 10_000 => format!("{:.1}k", count as f64 / 1000.0),
        _ => format!("{}k", count / 1000),
    }
}

/// Group header inside a list: a spaced mono legend over a hairline, with an
/// optional real count on the right.
pub(super) fn eg_group_row(ui: &mut egui::Ui, label: &str, count: Option<usize>) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 26.0), Sense::hover());
    let painter = ui.painter_at(rect);
    let y = rect.bottom() - 9.0;
    eg_label(
        &painter,
        Pos2::new(rect.left() + 2.0, y),
        egui::Align2::LEFT_CENTER,
        label,
        EG_ASH,
    );
    if let Some(count) = count {
        painter.text(
            Pos2::new(rect.right() - 2.0, y),
            egui::Align2::RIGHT_CENTER,
            format!("{count:02}"),
            eg_mono(9.5),
            EG_ASH,
        );
    }
    painter.line_segment(
        [
            Pos2::new(rect.left(), rect.bottom() - 0.5),
            Pos2::new(rect.right(), rect.bottom() - 0.5),
        ],
        Stroke::new(1.0_f32, EG_LINE),
    );
}

/// What one Library row shows. `name` may hold a code and a description
/// separated by two spaces ("PNO-1  acoustic piano"): the code is drawn in
/// ink and the description in dim.
#[derive(Clone, Copy)]
pub(super) struct EgRow<'a> {
    pub(super) glyph: EgGlyph,
    pub(super) name: &'a str,
    /// Right-hand tag. "DRAG" draws the grip instead of text.
    pub(super) tag: &'a str,
    pub(super) selected: bool,
    pub(super) enabled: bool,
    /// Sub-rows (presets) sit one step in, on a tree line.
    pub(super) nested: bool,
    /// Real playback position of an audition, 0..=1.
    pub(super) progress: Option<f32>,
}

/// 28 px library row: glyph, name (truncated), tag. A click selects, a drag
/// inserts; the row grabs like a physical object.
pub(super) fn eg_list_row(
    ui: &mut egui::Ui,
    glyph: EgGlyph,
    name: &str,
    tag: &str,
    selected: bool,
    enabled: bool,
) -> egui::Response {
    eg_row(
        ui,
        EgRow {
            glyph,
            name,
            tag,
            selected,
            enabled,
            nested: false,
            progress: None,
        },
    )
}

pub(super) fn eg_row(ui: &mut egui::Ui, row: EgRow<'_>) -> egui::Response {
    let EgRow {
        glyph,
        name,
        tag,
        selected,
        enabled,
        nested,
        progress,
    } = row;
    // Rows can be clicked (select only) or dragged onto a track to insert.
    let sense = if enabled {
        Sense::click_and_drag()
    } else {
        Sense::hover()
    };
    let height = if nested { 24.0 } else { 28.0 };
    let (rect, response) = ui.allocate_exact_size(Vec2::new(ui.available_width(), height), sense);
    response.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::WidgetType::SelectableLabel,
            enabled,
            selected,
            name.replace("  ", " "),
        )
    });
    let response = if enabled {
        response.on_hover_cursor(egui::CursorIcon::Grab)
    } else {
        response
    };
    if response.dragged() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
    }
    if !ui.is_rect_visible(rect) {
        return response;
    }
    let painter = ui.painter_at(rect);
    let hovered = enabled && (response.hovered() || response.dragged());
    let inset = if nested { 18.0 } else { 0.0 };
    if nested {
        let x = rect.left() + 14.0;
        painter.line_segment(
            [Pos2::new(x, rect.top()), Pos2::new(x, rect.bottom())],
            Stroke::new(1.0_f32, EG_LINE2),
        );
    }
    if selected {
        // A bracket, not a fill: the row stays black like the rest.
        let left = rect.left() + inset + 1.0;
        let (top, bottom) = (rect.top() + 5.0, rect.bottom() - 5.0);
        // Cobalt bracket (c1), orange name: the list's two accents.
        let bracket = Stroke::new(2.0_f32, EG_COBALT);
        painter.line_segment([Pos2::new(left, top), Pos2::new(left, bottom)], bracket);
        painter.line_segment([Pos2::new(left, top), Pos2::new(left + 4.0, top)], bracket);
        painter.line_segment(
            [Pos2::new(left, bottom), Pos2::new(left + 4.0, bottom)],
            bracket,
        );
    }
    let locked = matches!(glyph, EgGlyph::Lock);
    let ink = if locked {
        EG_AMBER
    } else if !enabled {
        EG_SMOKE
    } else if selected || progress.is_some() {
        EG_EMBER
    } else if hovered {
        EG_BONE
    } else {
        EG_ASH
    };
    let icon = Rect::from_center_size(
        rect.left_center() + Vec2::new(inset + 14.0, 0.0),
        Vec2::splat(if nested { 9.0 } else { 11.0 }),
    );
    eg_glyph_icon(&painter, icon, glyph, ink);

    // Right side: the grip for draggable devices, otherwise a mono tag.
    let right = rect.right() - 6.0;
    let tag_left = if tag == "DRAG" {
        let grip = if hovered { EG_BONE } else { EG_SMOKE };
        for column in 0..2 {
            for line in 0..3 {
                painter.circle_filled(
                    Pos2::new(
                        right - 1.0 - column as f32 * 4.0,
                        rect.center().y - 4.0 + line as f32 * 4.0,
                    ),
                    1.0,
                    grip,
                );
            }
        }
        right - 8.0
    } else if tag.is_empty() {
        right
    } else {
        painter
            .text(
                Pos2::new(right, rect.center().y),
                egui::Align2::RIGHT_CENTER,
                tag,
                eg_mono(9.5),
                if enabled || locked { EG_ASH } else { EG_SMOKE },
            )
            .left()
    };

    let size = if nested { 11.5 } else { 12.0 };
    let name_left = rect.left() + inset + 28.0;
    let max_width = (tag_left - 8.0 - name_left).max(10.0);
    let (primary, secondary) = name.split_once("  ").unwrap_or((name, ""));
    let primary_ink = if locked {
        EG_ASH
    } else if !enabled {
        EG_SMOKE
    } else if selected || hovered {
        EG_BONE
    } else {
        EG_BONE.gamma_multiply(0.85)
    };
    let fits = |text: &str| {
        ui.painter()
            .layout_no_wrap(text.to_string(), eg_ui(size), EG_BONE)
            .size()
            .x
    };
    let primary_text = if fits(primary) > max_width {
        // Truncate with an ellipsis to the space left of the tag.
        let mut cut = primary.to_string();
        while !cut.is_empty() && fits(&format!("{cut}…")) > max_width {
            cut.pop();
        }
        format!("{cut}…")
    } else {
        primary.to_string()
    };
    let drawn = painter.text(
        Pos2::new(name_left, rect.center().y),
        egui::Align2::LEFT_CENTER,
        &primary_text,
        eg_ui(size),
        primary_ink,
    );
    if !secondary.is_empty() && primary_text == primary {
        let room = max_width - drawn.width() - 6.0;
        if room > 24.0 {
            let mut text = secondary.to_string();
            while !text.is_empty() && fits(&text) > room {
                text.pop();
                if fits(&format!("{text}…")) <= room {
                    text.push('…');
                    break;
                }
            }
            painter.text(
                Pos2::new(drawn.right() + 6.0, rect.center().y),
                egui::Align2::LEFT_CENTER,
                text,
                eg_ui(size),
                if enabled { EG_ASH } else { EG_SMOKE },
            );
        }
    }
    if let Some(fraction) = progress {
        // Honest audition position from the previewer, not a decoration.
        let y = rect.bottom() - 1.5;
        let x0 = name_left;
        let x1 = x0 + (tag_left - 8.0 - x0).max(0.0) * fraction.clamp(0.0, 1.0);
        painter.line_segment(
            [Pos2::new(x0, y), Pos2::new(tag_left - 8.0, y)],
            Stroke::new(1.0_f32, EG_LINE),
        );
        painter.line_segment(
            [Pos2::new(x0, y), Pos2::new(x1, y)],
            Stroke::new(1.0_f32, EG_EMBER),
        );
    }
    response
}

/// Small disclosure row under a list item: chevron, mono legend and count.
/// Returns whether its children show. `force_open` wins while searching.
pub(super) fn eg_disclosure_row(
    ui: &mut egui::Ui,
    id: egui::Id,
    label: &str,
    count: usize,
    force_open: Option<bool>,
) -> bool {
    let mut open = ui.data(|data| data.get_temp::<bool>(id)).unwrap_or(false);
    let (rect, response) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), 20.0), Sense::click());
    if response.clicked() {
        open = !open;
        ui.data_mut(|data| data.insert_temp(id, open));
    }
    let shown = force_open.unwrap_or(open);
    response
        .widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::CollapsingHeader, true, label));
    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
    if ui.is_rect_visible(rect) {
        let painter = ui.painter_at(rect);
        let ink = if response.hovered() { EG_BONE } else { EG_ASH };
        let c = Pos2::new(rect.left() + 14.0, rect.center().y);
        let chevron = if shown {
            [
                c + Vec2::new(-3.0, -1.5),
                c + Vec2::new(0.0, 1.5),
                c + Vec2::new(3.0, -1.5),
            ]
        } else {
            [
                c + Vec2::new(-1.5, -3.0),
                c + Vec2::new(1.5, 0.0),
                c + Vec2::new(-1.5, 3.0),
            ]
        };
        painter.add(egui::Shape::line(
            chevron.to_vec(),
            Stroke::new(1.0_f32, ink),
        ));
        let text = painter.text(
            Pos2::new(rect.left() + 28.0, rect.center().y),
            egui::Align2::LEFT_CENTER,
            label,
            eg_mono(9.5),
            ink,
        );
        painter.text(
            Pos2::new(text.right() + 6.0, rect.center().y),
            egui::Align2::LEFT_CENTER,
            format!("{count:02}"),
            eg_mono(9.5),
            EG_ASH,
        );
    }
    shown
}

/// Every floating window: black ground and smoke outline (from the theme),
/// and the title as an uppercase display legend like ARRANGEMENT or SESSION.
/// The id comes from the title as written, so callers keep lowercase copy.
///
/// First-open position steps by a small offset taken from the title, so two
/// windows opened together do not land exactly on top of each other. Once a
/// window is shown egui remembers where the user moved it.
pub(super) fn eg_window(title: &str) -> egui::Window<'static> {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    title.hash(&mut hasher);
    let step = (hasher.finish() % 6) as f32 * 28.0;
    egui::Window::new(egui::RichText::new(title.to_uppercase()))
        .id(egui::Id::new(("eg_window", title.to_owned())))
        // No collapse arrow on any window.
        .collapsible(false)
        .default_pos(Pos2::new(380.0 + step, 140.0 + step))
}

/// A settings line: `name …… value`, the name dim on the left and the
/// value right-aligned in mono. Long values are cut, never wrapped; the full
/// text is in the hover.
pub(super) fn eg_value_row(ui: &mut egui::Ui, name: &str, value: &str) -> egui::Response {
    let width = ui.available_width();
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, 22.0), Sense::hover());
    if ui.is_rect_visible(rect) {
        let painter = ui.painter_at(rect);
        painter.text(
            rect.left_center(),
            egui::Align2::LEFT_CENTER,
            name,
            eg_ui(12.0),
            EG_ASH,
        );
        let room = (width - 96.0).max(40.0);
        let font = eg_mono(11.0);
        let mut shown = value.to_owned();
        let fits = |text: &str| {
            painter
                .layout_no_wrap(text.to_owned(), font.clone(), EG_BONE)
                .size()
                .x
                <= room
        };
        if !fits(&shown) {
            while !shown.is_empty() && !fits(&format!("{shown}…")) {
                shown.pop();
            }
            shown.push('…');
        }
        painter.text(
            rect.right_center(),
            egui::Align2::RIGHT_CENTER,
            shown,
            font,
            EG_BONE,
        );
        painter.hline(
            rect.x_range(),
            rect.bottom() - 0.5,
            Stroke::new(1.0_f32, EG_LINE),
        );
    }
    response
}

/// An empty socket in a device strip: a dashed outline the size of a box and
/// one line. It brightens while a Library row is being dragged.
pub(super) fn eg_drop_slot(ui: &mut egui::Ui, size: Vec2, line: &str) {
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    if !ui.is_rect_visible(rect) {
        return;
    }
    let dragging = egui::DragAndDrop::has_any_payload(ui.ctx());
    let ink = if dragging { EG_EMBER } else { EG_LINE2 };
    let painter = ui.painter_at(rect.expand(1.0));
    let r = rect.shrink(0.5);
    let corners = [
        r.left_top(),
        r.right_top(),
        r.right_bottom(),
        r.left_bottom(),
        r.left_top(),
    ];
    for pair in corners.windows(2) {
        painter.add(egui::Shape::dashed_line(
            &[pair[0], pair[1]],
            Stroke::new(1.0_f32, ink),
            4.0,
            4.0,
        ));
    }
    let plus = Pos2::new(rect.center().x, rect.center().y - 9.0);
    painter.line_segment(
        [plus - Vec2::new(5.0, 0.0), plus + Vec2::new(5.0, 0.0)],
        Stroke::new(1.0_f32, ink),
    );
    painter.line_segment(
        [plus - Vec2::new(0.0, 5.0), plus + Vec2::new(0.0, 5.0)],
        Stroke::new(1.0_f32, ink),
    );
    painter.text(
        Pos2::new(rect.center().x, rect.center().y + 12.0),
        egui::Align2::CENTER_CENTER,
        line,
        eg_ui(11.0),
        if dragging { EG_BONE } else { EG_ASH },
    );
}

/// Empty state: a small object, one plain line and an optional key. The crate
/// has the screen's one small detail, a dust mote that drifts down while a song
/// plays and the user is around (never with reduced motion).
pub(super) fn eg_empty_state(
    ui: &mut egui::Ui,
    glyph: EgGlyph,
    line: &str,
    key: Option<&str>,
) -> Option<egui::Response> {
    let mut pressed = None;
    ui.add_space(4.0);
    ui.horizontal_top(|ui| {
        // Same column and size as a list row's glyph, so the note sits in
        // the list instead of beside it.
        let (icon, _) = ui.allocate_exact_size(Vec2::new(28.0, 18.0), Sense::hover());
        let object = Rect::from_center_size(icon.center(), Vec2::splat(11.0));
        eg_glyph_icon(ui.painter(), object, glyph, EG_ASH);
        let (time, quiet) =
            ui.input(|input| (input.time, input.pointer.time_since_last_movement()));
        let still = ui.ctx().style().animation_time <= 0.0;
        if glyph == EgGlyph::Crate && !still && quiet < 60.0 && repaint::lively(ui.ctx()) {
            let phase = (time % 3.0 / 3.0) as f32;
            let mote = Pos2::new(
                object.center().x + 2.0,
                object.top() + 2.0 + phase * (object.height() * 0.5),
            );
            ui.painter()
                .circle_filled(mote, 1.0, EG_ASH.gamma_multiply(1.0 - phase * 0.6));
        }
        ui.vertical(|ui| {
            ui.add_space(1.0);
            ui.add(
                egui::Label::new(egui::RichText::new(line).font(eg_ui(11.5)).color(EG_ASH)).wrap(),
            );
            if let Some(key) = key {
                ui.add_space(4.0);
                let width = ui
                    .painter()
                    .layout_no_wrap(key.to_string(), eg_mono(11.0), EG_BONE)
                    .size()
                    .x
                    + 20.0;
                pressed = Some(eg_key(
                    ui,
                    key,
                    Vec2::new(width.max(56.0), 20.0),
                    key,
                    false,
                    EgKeyStyle::Toggle,
                ));
            }
        });
    });
    ui.add_space(4.0);
    pressed
}

/// Track colour from the Ember/Grid palette, cycled by row: bone, ember,
/// amber, cobalt, hot ember.
/// Colours offered for markers and per-clip overrides.
pub(super) fn eg_timeline_color(color: daw_core::TimelineColor) -> Color32 {
    match color {
        daw_core::TimelineColor::Ember => EG_EMBER,
        daw_core::TimelineColor::Amber => EG_AMBER,
        daw_core::TimelineColor::Sky => Color32::from_rgb(86, 170, 255),
        daw_core::TimelineColor::Mint => Color32::from_rgb(95, 211, 165),
        daw_core::TimelineColor::Rose => Color32::from_rgb(232, 105, 141),
    }
}

/// How many shades each of the five track colours has. Five colours times six
/// shades gives thirty different default colours before any repeats.
const EG_TRACK_SHADES: usize = 6;

/// Default colour of the track at `index` (group and return buses are ash).
///
/// Owner, 13 Dec 2026: every colour needs at least four variations, so a
/// session with thirty channels still shows different colours. The five
/// colours (bone, ember, amber, cobalt, hot ember) cycle fastest, so
/// neighbouring tracks always differ in colour, and the shade changes each
/// time the cycle comes round. The first five tracks keep the base colours.
pub(super) fn eg_track_color(kind: TrackKind, index: usize) -> Color32 {
    const fn c(r: u8, g: u8, b: u8) -> Color32 {
        Color32::from_rgb(r, g, b)
    }
    const PALETTE: [[Color32; EG_TRACK_SHADES]; 5] = [
        // Bone: base, parchment, ice, ash, sand, graphite.
        [
            c(238, 235, 228),
            c(255, 248, 200),
            c(206, 220, 236),
            c(178, 176, 170),
            c(226, 206, 176),
            c(136, 132, 124),
        ],
        // Ember: base, blush, burnt, signal, orange, clay.
        [
            c(255, 90, 31),
            c(255, 172, 143),
            c(204, 72, 25),
            c(255, 38, 31),
            c(255, 128, 32),
            c(214, 138, 111),
        ],
        // Amber: base, pale gold, dark amber, tangerine, yellow, brass.
        [
            c(255, 176, 31),
            c(255, 216, 143),
            c(204, 141, 25),
            c(255, 150, 0),
            c(255, 234, 80),
            c(214, 178, 111),
        ],
        // Cobalt: base, light, deep, sky, indigo, steel.
        [
            c(76, 125, 255),
            c(166, 190, 255),
            c(61, 100, 204),
            c(76, 167, 255),
            c(120, 105, 255),
            c(132, 154, 214),
        ],
        // Hot ember: base, peach, rust, coral, brick, tan.
        [
            c(255, 143, 82),
            c(255, 199, 168),
            c(204, 114, 66),
            c(230, 125, 100),
            c(176, 100, 84),
            c(214, 162, 134),
        ],
    ];
    match kind {
        TrackKind::Group | TrackKind::Return => EG_ASH,
        _ => PALETTE[index % PALETTE.len()][(index / PALETTE.len()) % EG_TRACK_SHADES],
    }
}

/// A track's saved colour override, or the kind/position palette default.
pub(super) fn eg_track_color_of(track: &daw_core::Track, index: usize) -> Color32 {
    track
        .color
        .map(eg_timeline_color)
        .unwrap_or_else(|| eg_track_color(track.kind, index))
}

/// Panel surface: black with a hairline, no grey fill soup.
pub(super) fn eg_panel_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(EG_VOID)
        .stroke(Stroke::new(1.0_f32, EG_LINE2))
        .inner_margin(egui::Margin::same(EG_GRID as i8))
}

/// A context with the Ember/Grid fonts installed, for UI tests.
#[cfg(test)]
pub(super) fn eg_test_context() -> egui::Context {
    let ctx = egui::Context::default();
    install_ember_grid_fonts(&ctx);
    ctx
}

#[cfg(test)]
#[path = "studio_ember_grid_tests.rs"]
mod ember_grid_tests;
