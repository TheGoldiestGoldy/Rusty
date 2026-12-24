// SPDX-License-Identifier: GPL-3.0-or-later
// Ember/Grid design foundation: tokens, fonts, and the effect painters from
// the approved mockup (FX-01 .. FX-09). Everything here runs on the UI thread
// and only reads engine values that the UI already polls, so none of it can
// touch the audio callback.
//
// Colour meaning: EMBER = live (playing, selected, armed). AMBER = queued,
// loop, solo. REC = record only. BONE = content and mute. ASH/SMOKE = idle.

const EG_VOID: Color32 = Color32::from_rgb(0, 0, 0);
const EG_CARBON: Color32 = Color32::from_rgb(9, 9, 10);
const EG_GRAPHITE: Color32 = Color32::from_rgb(19, 19, 20);
// Owner, 13 Dec 2026: slightly stronger borders, so black panels keep their
// structure without grey fills.
const EG_LINE: Color32 = Color32::from_rgb(40, 40, 43);
const EG_LINE2: Color32 = Color32::from_rgb(66, 66, 71);
/// Blue from Rusty's pack (#4C7DFF, 5.7:1 on black): the accent. It marks the
/// pointer (hover and focus rings, the knob under the wheel), list brackets,
/// links, and control 1 on every device face. Orange stays primary.
const EG_COBALT: Color32 = Color32::from_rgb(76, 125, 255);
/// Cobalt seen through black glass: the tint behind a hovered or focused key.
const EG_COBALT_LO: Color32 = Color32::from_rgb(10, 18, 44);
const EG_BONE: Color32 = Color32::from_rgb(238, 235, 228);
const EG_ASH: Color32 = Color32::from_rgb(139, 135, 128);
const EG_SMOKE: Color32 = Color32::from_rgb(79, 77, 73);
const EG_EMBER: Color32 = Color32::from_rgb(255, 90, 31);
const EG_EMBER_HI: Color32 = Color32::from_rgb(255, 143, 82);
/// Orange phosphor ink for headings and primary text: the ember lifted just
/// enough to stay crisp at 13 px on true black.
const EG_PHOSPHOR: Color32 = Color32::from_rgb(255, 90, 31);
const EG_EMBER_LO: Color32 = Color32::from_rgb(58, 20, 7);
/// Owner, 13 Dec 2026: text that is a button glows like a small panel lamp,
/// a red redder than the ember (5.4:1 on black). Information text is bone.
const EG_LAMP: Color32 = Color32::from_rgb(250, 60, 50);
const EG_AMBER: Color32 = Color32::from_rgb(255, 176, 31);
const EG_REC: Color32 = Color32::from_rgb(255, 43, 43);
const EG_CHASSIS: Color32 = Color32::from_rgb(220, 218, 211);
const EG_CHASSIS_INK: Color32 = Color32::from_rgb(21, 21, 20);
/// Unlit LED / meter segment.
const EG_UNLIT: Color32 = Color32::from_rgb(26, 26, 27);

/// Grid unit. Panel edges, keys and rows snap to multiples of this.
const EG_GRID: f32 = 8.0;
const EG_KEY_RADIUS: u8 = 4;

const EG_FONT_DISPLAY: &str = "eg-display";
const EG_FONT_LABEL: &str = "eg-label";
/// Red Hat Mono Medium: legends on keys and text buttons, a step bolder than
/// the readouts so they read at 11 px.
const EG_FONT_LEGEND: &str = "eg-legend";
/// Doto is a dot-matrix face: below this size its dots blur into noise, so
/// smaller headings use the bold label face instead. Owner, 13 Dec 2026:
/// Doto only from 26 px up.
const EG_DISPLAY_MIN_DOT_SIZE: f32 = 26.0;

fn eg_display(size: f32) -> FontId {
    let family = if size >= EG_DISPLAY_MIN_DOT_SIZE {
        EG_FONT_DISPLAY
    } else {
        EG_FONT_LABEL
    };
    FontId::new(size, egui::FontFamily::Name(family.into()))
}

fn eg_mono(size: f32) -> FontId {
    FontId::monospace(size)
}

fn eg_ui(size: f32) -> FontId {
    FontId::proportional(size)
}

/// Phosphor heading: orange text with a faint emissive bloom, like a lit OLED
/// segment. The bloom is eight low-alpha copies of the glyphs pushed a pixel
/// or two outwards, painted under the text and clipped to the parent, so it
/// can brighten but never leave its box. Dim colours get no bloom.
fn eg_heading(ui: &mut egui::Ui, text: impl Into<String>, font: FontId, color: Color32) -> egui::Response {
    let radius = (font.size * 0.09).clamp(1.0, 2.4);
    let galley = ui.painter().layout_no_wrap(text.into(), font, color);
    let (rect, response) = ui.allocate_exact_size(galley.size(), Sense::hover());
    if ui.is_rect_visible(rect) {
        let painter = ui.painter().with_clip_rect(ui.clip_rect());
        if color != EG_SMOKE && color != EG_ASH {
            let tint = color.gamma_multiply(0.09);
            let d = radius * std::f32::consts::FRAC_1_SQRT_2;
            for (dx, dy) in [
                (-radius, 0.0), (radius, 0.0), (0.0, -radius), (0.0, radius),
                (-d, -d), (d, -d), (-d, d), (d, d),
            ] {
                painter.galley_with_override_text_color(rect.min + Vec2::new(dx, dy), galley.clone(), tint);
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
fn install_ember_grid_fonts(ctx: &egui::Context) {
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
        fonts
            .font_data
            .insert(name.into(), std::sync::Arc::new(FontData::from_static(bytes)));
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
    legend.extend(fonts.families.get(&FontFamily::Monospace).cloned().unwrap_or_default());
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
fn eg_glow_line(painter: &egui::Painter, points: [Pos2; 2], width: f32, color: Color32) {
    for (scale, alpha) in [(6.0, 0.06), (3.0, 0.18)] {
        painter.line_segment(points, Stroke::new(width * scale, color.gamma_multiply(alpha)));
    }
    painter.line_segment(points, Stroke::new(width, color));
}

fn eg_glow_path(painter: &egui::Painter, points: Vec<Pos2>, width: f32, color: Color32) {
    for (scale, alpha) in [(6.0, 0.06), (3.0, 0.18)] {
        painter.add(egui::Shape::line(
            points.clone(),
            Stroke::new(width * scale, color.gamma_multiply(alpha)),
        ));
    }
    painter.add(egui::Shape::line(points, Stroke::new(width, color)));
}

fn eg_glow_circle(painter: &egui::Painter, center: Pos2, radius: f32, color: Color32) {
    painter.circle_filled(center, radius * 3.0, color.gamma_multiply(0.06));
    painter.circle_filled(center, radius * 1.8, color.gamma_multiply(0.18));
    painter.circle_filled(center, radius, color);
}

/// `color` seen through black glass: an opaque dark shade of the same hue,
/// for bodies that must hide what is under them (clips, cells).
fn eg_shade(color: Color32, strength: f32) -> Color32 {
    let k = strength.clamp(0.0, 1.0);
    Color32::from_rgb(
        (f32::from(color.r()) * k) as u8,
        (f32::from(color.g()) * k) as u8,
        (f32::from(color.b()) * k) as u8,
    )
}

/// Hardware LED. Unlit LEDs stay visible as dark dots.
fn eg_led(painter: &egui::Painter, center: Pos2, lit: bool, color: Color32) {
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
fn eg_glyph(ch: char) -> [u8; 7] {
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
fn eg_dot_matrix_width(text: &str, pitch: f32) -> f32 {
    let chars = text.chars().count() as f32;
    (chars * 6.0 - 1.0).max(0.0) * pitch
}

/// Dot-matrix readout. Unlit dots are drawn faintly so the grid reads as a
/// physical display. Returns the rect covered.
fn eg_dot_matrix(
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
    Rect::from_min_size(origin, Vec2::new(eg_dot_matrix_width(text, pitch), pitch * 7.0))
}

// ----------------------------------------------------------- FX-03 scanlines

/// Recessed LCD window: black glass, warm top glare, fine scanlines.
fn eg_lcd_backdrop(painter: &egui::Painter, rect: Rect) {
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
fn eg_selected_header(painter: &egui::Painter, rect: Rect) {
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
fn eg_scanlines(painter: &egui::Painter, rect: Rect) {
    let shade = Color32::from_black_alpha(90);
    let mut y = rect.top() + 2.0;
    while y < rect.bottom() {
        painter.line_segment(
            [Pos2::new(rect.left() + 1.0, y), Pos2::new(rect.right() - 1.0, y)],
            Stroke::new(1.0_f32, shade),
        );
        y += 3.0;
    }
}

// ------------------------------------------------------ FX-04 segment meters

/// Peak/hold ballistics for a meter, advanced once per UI frame.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct EgMeter {
    level: f32,
    peak: f32,
    peak_age: f32,
}

impl EgMeter {
    /// Hold time for the peak marker, seconds.
    const HOLD: f32 = 1.2;
    /// Time for the bar to fall from full scale to zero, seconds.
    const FALL: f32 = 0.3;

    /// `target` is a linear 0..1 display level; `dt` the frame time in seconds.
    fn update(&mut self, target: f32, dt: f32) {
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

    fn is_idle(&self) -> bool {
        self.level <= 0.0005 && self.peak <= 0.0005
    }
}

/// Map peak amplitude to a meter position (-60 dBFS .. 0 dBFS).
fn eg_meter_position(amplitude: f32) -> f32 {
    if amplitude <= 0.001 {
        return 0.0;
    }
    ((20.0 * amplitude.log10() + 60.0) / 60.0).clamp(0.0, 1.0)
}

fn eg_segment_color(fraction: f32) -> Color32 {
    if fraction > 0.92 {
        EG_REC
    } else if fraction > 0.78 {
        EG_AMBER
    } else {
        EG_EMBER
    }
}

/// LED ladder. Vertical ladders fill bottom-up, horizontal left-to-right.
fn eg_segment_meter(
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
fn eg_playhead(painter: &egui::Painter, x: f32, top: f32, bottom: f32, playing: bool, reduce_motion: bool) {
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
    eg_glow_line(painter, [Pos2::new(x, top), Pos2::new(x, bottom)], 1.5, EG_EMBER);
}

/// Downward triangle marking the playhead on the ruler.
fn eg_playhead_cap(painter: &egui::Painter, x: f32, top: f32) {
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
fn eg_dot_grid(painter: &egui::Painter, lane: Rect, beat_xs: impl Iterator<Item = f32>) {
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
fn eg_crop_marks(painter: &egui::Painter, rect: Rect, color: Color32) {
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
fn eg_hatch(painter: &egui::Painter, rect: Rect, spacing: f32, color: Color32) {
    let painter = painter.with_clip_rect(rect.intersect(painter.clip_rect()));
    let height = rect.height();
    let mut x = rect.left() - height;
    while x < rect.right() {
        painter.line_segment(
            [Pos2::new(x, rect.bottom()), Pos2::new(x + height, rect.top())],
            Stroke::new(1.0_f32, color),
        );
        x += spacing.max(2.0);
    }
}

// --------------------------------------------------------------- keys

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EgKeyStyle {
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
fn eg_legend(text: &str) -> egui::RichText {
    egui::RichText::new(text).font(eg_legend_font(11.0))
}

/// Menu and track-action keys share a larger legend on the main toolbar.
fn eg_toolbar_legend(text: &str) -> egui::RichText {
    egui::RichText::new(text).font(eg_legend_font(12.0))
}

fn eg_legend_font(size: f32) -> FontId {
    FontId::new(size, egui::FontFamily::Name(EG_FONT_LEGEND.into()))
}

/// The Rusty wordmark is always the dot-matrix face, whatever its size: it is
/// a mark, not a heading, so the 26 px reading rule does not apply.
fn eg_wordmark(size: f32) -> FontId {
    FontId::new(size, egui::FontFamily::Name(EG_FONT_DISPLAY.into()))
}

/// Inside a menu or a drop-down list every row can be pressed, so a whole
/// list in lamp red would shout. Rows are bone; the pointer row lights cobalt.
fn eg_menu_body(ui: &mut egui::Ui) {
    ui.visuals_mut().widgets.inactive.fg_stroke.color = EG_BONE;
}

/// A menu title in the chrome: a lowercase word in the bold label face.
fn eg_menu_title(text: &str) -> egui::RichText {
    egui::RichText::new(text).font(FontId::new(13.0, egui::FontFamily::Name(EG_FONT_LABEL.into())))
}

/// A tab as a key: always boxed, lamp legend when idle, lit when chosen.
fn eg_tab<V: PartialEq>(ui: &mut egui::Ui, current: &mut V, value: V, text: impl Into<egui::WidgetText>) -> egui::Response {
    let selected = *current == value;
    let mut response = ui.add(egui::Button::new(text).selected(selected).frame_when_inactive(true));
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
fn eg_key_legend_font(label: &str, size: Vec2) -> egui::FontId {
    if label.chars().any(char::is_alphanumeric) {
        eg_legend_font(11.0)
    } else {
        eg_ui(eg_key_glyph_size(size))
    }
}

/// Square hardware key. `on` lights the LED (or fills a Primary key).
fn eg_key(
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
        (EgKeyStyle::Loop, true) => (EG_AMBER.gamma_multiply(0.13),
            if hovered { EG_COBALT } else { EG_AMBER.gamma_multiply(0.75) }, EG_AMBER),
        (_, true) => (EG_EMBER_LO, if hovered { EG_COBALT } else { EG_EMBER.gamma_multiply(0.75) }, EG_BONE),
        _ if hovered => (EG_COBALT_LO, EG_COBALT, EG_BONE),
        _ => (EG_CARBON, EG_LINE2, EG_BONE),
    };
    painter.rect_filled(body, EG_KEY_RADIUS, fill);
    if style == EgKeyStyle::Primary && on {
        // Phosphor bloom on the inside of the key: brighter at the rim,
        // contained by the key's own outline.
        painter.rect_stroke(body.shrink(1.0), EG_KEY_RADIUS, Stroke::new(2.0_f32, EG_EMBER_HI.gamma_multiply(0.55)), egui::StrokeKind::Inside);
    } else if lit {
        let rim = if style == EgKeyStyle::Loop { EG_AMBER } else { EG_EMBER };
        painter.rect_stroke(body.shrink(1.0), EG_KEY_RADIUS, Stroke::new(1.0_f32, rim.gamma_multiply(0.18)), egui::StrokeKind::Inside);
    }
    painter.rect_stroke(body, EG_KEY_RADIUS, Stroke::new(1.0_f32, stroke), egui::StrokeKind::Inside);
    // 1 px top highlight: depth from light, not from lighter fills.
    painter.line_segment(
        [
            Pos2::new(body.left() + 3.0, body.top() + 1.5),
            Pos2::new(body.right() - 3.0, body.top() + 1.5),
        ],
        Stroke::new(1.0_f32, Color32::from_white_alpha(if style == EgKeyStyle::Primary && on { 80 } else { 14 })),
    );
    let led_color = match style {
        EgKeyStyle::Record => EG_REC,
        EgKeyStyle::Loop => EG_AMBER,
        _ => EG_EMBER,
    };
    // Keys under 30 pt wide (M, S, ‹, ›) have no room for an LED.
    if style != EgKeyStyle::Primary && size.x >= 30.0 {
        eg_led(&painter, Pos2::new(body.right() - 7.0, body.top() + 7.0), on, led_color);
    }
    let text_color = if style == EgKeyStyle::Record && !on { EG_REC } else if on && style == EgKeyStyle::Toggle { EG_EMBER } else { text };
    if label == "●" {
        // The UI font has no black circle; paint it so the key never shows tofu.
        painter.circle_filled(body.center(), eg_key_glyph_size(size) * 0.4, text_color);
        return response;
    }
    painter.text(body.center(), egui::Align2::CENTER_CENTER, label,
        eg_key_legend_font(label, size), text_color);
    response
}

// ------------------------------------------------------------- knob

/// Rotary knob: 270-degree sweep, ticks, glowing value arc. The value arc
/// is ember; device faces use `eg_knob_wired` so each knob carries its
/// control colour. Returns the response; `value` is clamped to 0..=1.
fn eg_knob(ui: &mut egui::Ui, value: &mut f32, diameter: f32, light: bool) -> egui::Response {
    eg_knob_wired(ui, value, diameter, light, EG_EMBER)
}

/// Control colour by position on a device face (rule 2, colour is a wire):
/// c1 cobalt, c2 amber, c3 bone, c4 ember, repeating every four controls.
fn eg_control_color(slot: usize) -> Color32 {
    [EG_COBALT, EG_AMBER, EG_BONE, EG_EMBER][slot % 4]
}

/// The control colour for the next knob laid out in `ui` this frame: the
/// first knob in a row is c1 (cobalt), the second c2 (amber) and so on, so a
/// device face gets its colour wiring from position without each call site
/// counting.
fn eg_next_control_color(ui: &egui::Ui) -> Color32 {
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
fn eg_knob_wired(ui: &mut egui::Ui, value: &mut f32, diameter: f32, light: bool, color: Color32) -> egui::Response {
    eg_knob_drawn(ui, value, diameter, light, color, false)
}

/// A knob whose arc grows from 12 o'clock both ways, for values with a
/// centre such as pan: at the centre it shows no arc at all.
fn eg_knob_bipolar(ui: &mut egui::Ui, value: &mut f32, diameter: f32, color: Color32) -> egui::Response {
    eg_knob_drawn(ui, value, diameter, false, color, true)
}

fn eg_knob_drawn(ui: &mut egui::Ui, value: &mut f32, diameter: f32, light: bool, color: Color32, bipolar: bool) -> egui::Response {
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

fn eg_paint_knob(
    ui: &egui::Ui, response: &egui::Response, value: f32, diameter: f32,
    light: bool, color: Color32, bipolar: bool,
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
        painter.line_segment([at(angle, radius + 3.0), at(angle, radius + 1.0)], Stroke::new(1.0_f32, tick));
    }
    let arc = |from: f32, to: f32| -> Vec<Pos2> {
        let steps = 32;
        (0..=steps)
            .map(|index| at(from + (to - from) * index as f32 / steps as f32, radius - 1.0))
            .collect()
    };
    painter.add(egui::Shape::line(
        arc(start, end),
        Stroke::new(2.5_f32, if light { Color32::from_rgb(201, 198, 190) } else { Color32::from_rgb(38, 38, 41) }),
    ));
    let angle = start + (end - start) * value.clamp(0.0, 1.0);
    let origin = if bipolar { (start + end) * 0.5 } else { start };
    if (angle - origin).abs() > 0.004 {
        let path = arc(origin, angle);
        for (scale, alpha) in [(2.6_f32, 0.10_f32), (1.7, 0.24)] {
            painter.add(egui::Shape::line(path.clone(), Stroke::new(2.5_f32 * scale, color.gamma_multiply(alpha))));
        }
        painter.add(egui::Shape::line(path, Stroke::new(2.5_f32, color)));
    }
    let (body, outline, pointer) = if light {
        (Color32::from_rgb(244, 243, 239), if hot { EG_COBALT } else { Color32::from_rgb(169, 166, 159) }, EG_CHASSIS_INK)
    } else {
        (EG_CARBON, if hot { EG_COBALT } else { EG_LINE2 }, EG_BONE)
    };
    let body_radius = (radius - 5.0).max(radius * 0.5);
    painter.circle(center, body_radius, body, Stroke::new(1.0_f32, outline));
    painter.line_segment([at(angle, 3.0_f32.min(body_radius * 0.5)), at(angle, body_radius - 1.0)],
        Stroke::new(2.0_f32, pointer));
}

/// Hardware fader: a thin black slot with tick marks and a black-glass cap
/// whose centre line glows in `color`, inside the cap. `value` runs over
/// `0..=max`; `unity` gets the long tick. Drag moves the cap with the
/// pointer (Shift is fine), the wheel nudges it 2% a notch, double-click
/// returns to unity. Vertical faders rise upward.
fn eg_fader(ui: &mut egui::Ui, value: &mut f32, max: f32, unity: f32, size: Vec2, vertical: bool, color: Color32) -> egui::Response {
    let (rect, mut response) = ui.allocate_exact_size(size, Sense::click_and_drag());
    let cap_len = if vertical { 14.0 } else { 12.0 };
    let travel = if vertical { rect.height() - cap_len } else { rect.width() - cap_len };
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
        let delta = if vertical { -response.drag_delta().y } else { response.drag_delta().x };
        normal += delta / travel.max(1.0) * if fine { 0.25 } else { 1.0 };
    }
    let normal = eg_wheel_nudge(ui, &response, normal).clamp(0.0, 1.0);
    if normal != start {
        *value = normal * max;
        response.mark_changed();
    }
    let response = response.on_hover_cursor(if vertical { egui::CursorIcon::ResizeVertical } else { egui::CursorIcon::ResizeHorizontal });
    if !ui.is_rect_visible(rect) {
        return response;
    }
    let painter = ui.painter_at(rect);
    let hot = response.hovered() || response.dragged();
    let normal = (*value / max).clamp(0.0, 1.0);
    let unity_normal = (unity / max).clamp(0.0, 1.0);
    let pos = |n: f32| if vertical {
        rect.bottom() - cap_len * 0.5 - n * travel
    } else {
        rect.left() + cap_len * 0.5 + n * travel
    };
    // Slot and ticks.
    let mid = if vertical { rect.center().x } else { rect.center().y };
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
            painter.line_segment([Pos2::new(mid - 4.0 - reach, at), Pos2::new(mid - 4.0, at)], Stroke::new(1.0_f32, ink));
            painter.line_segment([Pos2::new(mid + 4.0, at), Pos2::new(mid + 4.0 + reach, at)], Stroke::new(1.0_f32, ink));
        } else {
            painter.line_segment([Pos2::new(at, mid - 4.0 - reach * 0.5), Pos2::new(at, mid - 4.0)], Stroke::new(1.0_f32, ink));
        }
    }
    painter.rect_filled(slot, 2.0, EG_VOID);
    painter.rect_stroke(slot, 2.0, Stroke::new(1.0_f32, EG_LINE2), egui::StrokeKind::Inside);
    // Level fill from the bottom (or left) to the cap, in the wire colour.
    let fill = if vertical {
        Rect::from_min_max(Pos2::new(slot.left() + 1.0, pos(normal)), Pos2::new(slot.right() - 1.0, slot.bottom() - 1.0))
    } else {
        Rect::from_min_max(Pos2::new(slot.left() + 1.0, slot.top() + 1.0), Pos2::new(pos(normal), slot.bottom() - 1.0))
    };
    if fill.is_positive() {
        painter.rect_filled(fill, 1.0, color.gamma_multiply(0.55));
    }
    // Cap.
    let cap = if vertical {
        Rect::from_center_size(Pos2::new(mid, pos(normal)), Vec2::new((rect.width() - 2.0).min(28.0), cap_len))
    } else {
        Rect::from_center_size(Pos2::new(pos(normal), mid), Vec2::new(cap_len, (rect.height() - 2.0).min(18.0)))
    };
    painter.rect_filled(cap, 3.0, if hot { EG_COBALT_LO } else { EG_CARBON });
    painter.rect_stroke(cap, 3.0, Stroke::new(1.0_f32, if hot { EG_COBALT } else { EG_LINE2 }), egui::StrokeKind::Inside);
    let (a, b) = if vertical {
        (Pos2::new(cap.left() + 4.0, cap.center().y), Pos2::new(cap.right() - 4.0, cap.center().y))
    } else {
        (Pos2::new(cap.center().x, cap.top() + 4.0), Pos2::new(cap.center().x, cap.bottom() - 4.0))
    };
    let across = if vertical { Vec2::new(0.0, 1.0) } else { Vec2::new(1.0, 0.0) };
    painter.line_segment([a - across * 1.5, b - across * 1.5], Stroke::new(1.0_f32, color.gamma_multiply(0.22)));
    painter.line_segment([a + across * 1.5, b + across * 1.5], Stroke::new(1.0_f32, color.gamma_multiply(0.22)));
    painter.line_segment([a, b], Stroke::new(2.0_f32, color));
    response
}

/// Mouse wheel over a hovered control: 2% a notch (Shift 0.5%), and the
/// scroll is consumed so the panel underneath stays put.
fn eg_wheel_nudge(ui: &egui::Ui, response: &egui::Response, value: f32) -> f32 {
    eg_wheel_nudge_by(ui, response, value, EG_KNOB_WHEEL_STEP, EG_KNOB_WHEEL_FINE)
}

fn eg_wheel_nudge_by(ui: &egui::Ui, response: &egui::Response, value: f32, step: f32, fine_step: f32) -> f32 {
    if !response.hovered() {
        return value;
    }
    let fine = ui.input(|input| input.modifiers.shift);
    let wheel = ui.input(|input| input.raw_scroll_delta);
    let notches = (wheel.y + wheel.x) / EG_WHEEL_NOTCH;
    ui.ctx().input_mut(|input| {
        input.smooth_scroll_delta = Vec2::ZERO;
        input.raw_scroll_delta = Vec2::ZERO;
    });
    value + notches * if fine { fine_step } else { step }
}

/// `eg_param_knob` for a whole-number parameter such as a MIDI value or a
/// percentage. The readout is the number followed by `suffix`.
#[allow(clippy::too_many_arguments)]
fn eg_param_knob_u8(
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
    let response = eg_param_knob(ui, id_salt, &mut wide,
        f32::from(*range.start())..=f32::from(*range.end()), f32::from(default), label, &readout, false);
    let next = wide.round().clamp(f32::from(*range.start()), f32::from(*range.end())) as u8;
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
fn eg_param_knob(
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
        ui.allocate_ui_with_layout(Vec2::new(56.0, 64.0), egui::Layout::top_down(egui::Align::Center), |ui| {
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
            painter.text(Pos2::new(text_rect.center().x, text_rect.top() + 6.0), egui::Align2::CENTER_CENTER,
                label, eg_mono(9.0), if response.hovered() { EG_COBALT } else { EG_ASH });
            painter.text(Pos2::new(text_rect.center().x, text_rect.top() + 19.0), egui::Align2::CENTER_CENTER,
                readout, eg_mono(11.0), EG_BONE);
            response
        })
        .inner
    })
    .inner
}

// --------------------------------------------------------------- scope

/// Polyline oscilloscope with glow, from the newest samples of a ring.
fn eg_scope(painter: &egui::Painter, rect: Rect, samples: &[f32]) {
    painter.rect_filled(rect, 3.0, Color32::from_rgb(3, 3, 3));
    painter.rect_stroke(rect, 3.0, Stroke::new(1.0_f32, EG_LINE2), egui::StrokeKind::Inside);
    painter.line_segment(
        [Pos2::new(rect.left(), rect.center().y), Pos2::new(rect.right(), rect.center().y)],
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
            Pos2::new(rect.left() + index as f32 * step, rect.center().y - sample.clamp(-1.0, 1.0) * half)
        })
        .collect();
    eg_glow_path(painter, points, 1.2, EG_EMBER);
}

// ------------------------------------------------------- labels and panels

/// Tiny spaced uppercase label: "labels whisper, values speak".
fn eg_label(painter: &egui::Painter, pos: Pos2, align: egui::Align2, text: &str, color: Color32) -> Rect {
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
    let spaced: String = upper
        .chars()
        .flat_map(|ch| [ch, '\u{2009}'])
        .collect();
    painter.text(pos, align, spaced.trim_end(), eg_mono(9.5), color)
}

/// Rusty's closed glyph vocabulary for lists, category keys and empty states.
/// Each glyph is a few 1 px strokes inside a square; add new ones only through
/// the registry in `.agents/skills/rusty-design/references/rusty-adaptation.md`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EgGlyph {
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
    /// Mastering: a ceiling with a peak under it.
    Ceiling,
}

/// Draw one glyph centred in `rect` with 1 px strokes.
fn eg_glyph_icon(painter: &egui::Painter, rect: Rect, glyph: EgGlyph, ink: Color32) {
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
                painter.line_segment([Pos2::new(x, body.center().y), Pos2::new(x, body.bottom())], stroke);
                painter.rect_filled(
                    Rect::from_min_max(Pos2::new(x - 1.0, body.top()), Pos2::new(x + 1.0, body.center().y + 1.0)),
                    0.0,
                    ink,
                );
            }
        }
        EgGlyph::Dots => {
            for step in 0..3 {
                let t = step as f32;
                painter.circle_filled(at(0.15 + t * 0.35, 0.82 - t * 0.32), (side * 0.11).max(1.2), ink);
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
                vec![at(0.0, 0.18), at(0.38, 0.18), at(0.5, 0.32), at(1.0, 0.32), at(1.0, 0.9), at(0.0, 0.9)],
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
            painter.rect_stroke(Rect::from_min_max(at(0.0, 0.3), at(0.76, 1.0)), 1.0, stroke, egui::StrokeKind::Inside);
            painter.add(egui::Shape::line(vec![at(0.24, 0.3), at(0.24, 0.0), at(1.0, 0.0), at(1.0, 0.7), at(0.76, 0.7)], stroke));
        }
        EgGlyph::Grid => {
            for (x, y) in [(0.0, 0.0), (0.56, 0.0), (0.0, 0.56), (0.56, 0.56)] {
                painter.rect_stroke(Rect::from_min_size(at(x, y), Vec2::splat(side * 0.44)), 1.0, stroke, egui::StrokeKind::Inside);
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
        EgGlyph::Ceiling => {
            painter.line_segment([at(0.0, 0.12), at(1.0, 0.12)], stroke);
            painter.add(egui::Shape::line(
                vec![at(0.0, 0.86), at(0.22, 0.68), at(0.36, 0.82), at(0.62, 0.12), at(0.78, 0.56), at(1.0, 0.78)],
                stroke,
            ));
        }
    }
}

/// A count that fits a small key: two digits up to 99, then 1.2k style.
fn eg_compact_count(count: usize) -> String {
    match count {
        0..=99 => format!("{count:02}"),
        100..=999 => count.to_string(),
        _ if count < 10_000 => format!("{:.1}k", count as f64 / 1000.0),
        _ => format!("{}k", count / 1000),
    }
}

/// Group header inside a list: a spaced mono legend over a hairline, with an
/// optional real count on the right.
fn eg_group_row(ui: &mut egui::Ui, label: &str, count: Option<usize>) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 26.0), Sense::hover());
    let painter = ui.painter_at(rect);
    let y = rect.bottom() - 9.0;
    eg_label(&painter, Pos2::new(rect.left() + 2.0, y), egui::Align2::LEFT_CENTER, label, EG_ASH);
    if let Some(count) = count {
        painter.text(Pos2::new(rect.right() - 2.0, y), egui::Align2::RIGHT_CENTER,
            format!("{count:02}"), eg_mono(9.5), EG_ASH);
    }
    painter.line_segment(
        [Pos2::new(rect.left(), rect.bottom() - 0.5), Pos2::new(rect.right(), rect.bottom() - 0.5)],
        Stroke::new(1.0_f32, EG_LINE),
    );
}

/// What one Library row shows. `name` may hold a code and a description
/// separated by two spaces ("PNO-1  acoustic piano"): the code is drawn in
/// ink and the description in dim.
#[derive(Clone, Copy)]
struct EgRow<'a> {
    glyph: EgGlyph,
    name: &'a str,
    /// Right-hand tag. "DRAG" draws the grip instead of text.
    tag: &'a str,
    selected: bool,
    enabled: bool,
    /// Sub-rows (presets) sit one step in, on a tree line.
    nested: bool,
    /// Real playback position of an audition, 0..=1.
    progress: Option<f32>,
}

/// 28 px library row: glyph, name (truncated), tag. A click selects, a drag
/// inserts; the row grabs like a physical object.
fn eg_list_row(
    ui: &mut egui::Ui,
    glyph: EgGlyph,
    name: &str,
    tag: &str,
    selected: bool,
    enabled: bool,
) -> egui::Response {
    eg_row(ui, EgRow { glyph, name, tag, selected, enabled, nested: false, progress: None })
}

fn eg_row(ui: &mut egui::Ui, row: EgRow<'_>) -> egui::Response {
    let EgRow { glyph, name, tag, selected, enabled, nested, progress } = row;
    // Rows can be clicked (select only) or dragged onto a track to insert.
    let sense = if enabled { Sense::click_and_drag() } else { Sense::hover() };
    let height = if nested { 24.0 } else { 28.0 };
    let (rect, response) = ui.allocate_exact_size(Vec2::new(ui.available_width(), height), sense);
    response.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::SelectableLabel, enabled, selected, name.replace("  ", " ")));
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
        painter.line_segment([Pos2::new(x, rect.top()), Pos2::new(x, rect.bottom())], Stroke::new(1.0_f32, EG_LINE2));
    }
    if selected {
        // A bracket, not a fill: the row stays black like the rest.
        let left = rect.left() + inset + 1.0;
        let (top, bottom) = (rect.top() + 5.0, rect.bottom() - 5.0);
        // Cobalt bracket (c1), orange name: the list's two accents.
        let bracket = Stroke::new(2.0_f32, EG_COBALT);
        painter.line_segment([Pos2::new(left, top), Pos2::new(left, bottom)], bracket);
        painter.line_segment([Pos2::new(left, top), Pos2::new(left + 4.0, top)], bracket);
        painter.line_segment([Pos2::new(left, bottom), Pos2::new(left + 4.0, bottom)], bracket);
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
    let icon = Rect::from_center_size(rect.left_center() + Vec2::new(inset + 14.0, 0.0), Vec2::splat(if nested { 9.0 } else { 11.0 }));
    eg_glyph_icon(&painter, icon, glyph, ink);

    // Right side: the grip for draggable devices, otherwise a mono tag.
    let right = rect.right() - 6.0;
    let tag_left = if tag == "DRAG" {
        let grip = if hovered { EG_BONE } else { EG_SMOKE };
        for column in 0..2 {
            for line in 0..3 {
                painter.circle_filled(
                    Pos2::new(right - 1.0 - column as f32 * 4.0, rect.center().y - 4.0 + line as f32 * 4.0),
                    1.0,
                    grip,
                );
            }
        }
        right - 8.0
    } else if tag.is_empty() {
        right
    } else {
        painter.text(Pos2::new(right, rect.center().y), egui::Align2::RIGHT_CENTER,
            tag, eg_mono(9.5), if enabled || locked { EG_ASH } else { EG_SMOKE }).left()
    };

    let size = if nested { 11.5 } else { 12.0 };
    let name_left = rect.left() + inset + 28.0;
    let max_width = (tag_left - 8.0 - name_left).max(10.0);
    let (primary, secondary) = name.split_once("  ").unwrap_or((name, ""));
    let primary_ink = if locked { EG_ASH } else if !enabled { EG_SMOKE } else if selected || hovered { EG_BONE } else { EG_BONE.gamma_multiply(0.85) };
    let fits = |text: &str| ui.painter().layout_no_wrap(text.to_string(), eg_ui(size), EG_BONE).size().x;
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
    let drawn = painter.text(Pos2::new(name_left, rect.center().y), egui::Align2::LEFT_CENTER,
        &primary_text, eg_ui(size), primary_ink);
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
            painter.text(Pos2::new(drawn.right() + 6.0, rect.center().y), egui::Align2::LEFT_CENTER,
                text, eg_ui(size), if enabled { EG_ASH } else { EG_SMOKE });
        }
    }
    if let Some(fraction) = progress {
        // Honest audition position from the previewer, not a decoration.
        let y = rect.bottom() - 1.5;
        let x0 = name_left;
        let x1 = x0 + (tag_left - 8.0 - x0).max(0.0) * fraction.clamp(0.0, 1.0);
        painter.line_segment([Pos2::new(x0, y), Pos2::new(tag_left - 8.0, y)], Stroke::new(1.0_f32, EG_LINE));
        painter.line_segment([Pos2::new(x0, y), Pos2::new(x1, y)], Stroke::new(1.0_f32, EG_EMBER));
    }
    response
}

/// Small disclosure row under a list item: chevron, mono legend and count.
/// Returns whether its children show. `force_open` wins while searching.
fn eg_disclosure_row(ui: &mut egui::Ui, id: egui::Id, label: &str, count: usize, force_open: Option<bool>) -> bool {
    let mut open = ui.data(|data| data.get_temp::<bool>(id)).unwrap_or(false);
    let (rect, response) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 20.0), Sense::click());
    if response.clicked() {
        open = !open;
        ui.data_mut(|data| data.insert_temp(id, open));
    }
    let shown = force_open.unwrap_or(open);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::CollapsingHeader, true, label));
    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
    if ui.is_rect_visible(rect) {
        let painter = ui.painter_at(rect);
        let ink = if response.hovered() { EG_BONE } else { EG_ASH };
        let c = Pos2::new(rect.left() + 14.0, rect.center().y);
        let chevron = if shown {
            [c + Vec2::new(-3.0, -1.5), c + Vec2::new(0.0, 1.5), c + Vec2::new(3.0, -1.5)]
        } else {
            [c + Vec2::new(-1.5, -3.0), c + Vec2::new(1.5, 0.0), c + Vec2::new(-1.5, 3.0)]
        };
        painter.add(egui::Shape::line(chevron.to_vec(), Stroke::new(1.0_f32, ink)));
        let text = painter.text(Pos2::new(rect.left() + 28.0, rect.center().y), egui::Align2::LEFT_CENTER,
            label, eg_mono(9.5), ink);
        painter.text(Pos2::new(text.right() + 6.0, rect.center().y), egui::Align2::LEFT_CENTER,
            format!("{count:02}"), eg_mono(9.5), EG_ASH);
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
fn eg_window(title: &str) -> egui::Window<'static> {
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
fn eg_value_row(ui: &mut egui::Ui, name: &str, value: &str) -> egui::Response {
    let width = ui.available_width();
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, 22.0), Sense::hover());
    if ui.is_rect_visible(rect) {
        let painter = ui.painter_at(rect);
        painter.text(rect.left_center(), egui::Align2::LEFT_CENTER, name, eg_ui(12.0), EG_ASH);
        let room = (width - 96.0).max(40.0);
        let font = eg_mono(11.0);
        let mut shown = value.to_owned();
        let fits = |text: &str| painter.layout_no_wrap(text.to_owned(), font.clone(), EG_BONE).size().x <= room;
        if !fits(&shown) {
            while !shown.is_empty() && !fits(&format!("{shown}…")) {
                shown.pop();
            }
            shown.push('…');
        }
        painter.text(rect.right_center(), egui::Align2::RIGHT_CENTER, shown, font, EG_BONE);
        painter.hline(rect.x_range(), rect.bottom() - 0.5, Stroke::new(1.0_f32, EG_LINE));
    }
    response
}

/// One size for every card in a device chain (the default voice, a drop
/// socket), so a chain reads as a row of equal modules.
const EG_CARD_SIZE: Vec2 = Vec2::new(360.0, 64.0);

/// An empty socket in a chain: a dashed outline the size of a device card
/// and one line. It brightens while a Library row is being dragged.
fn eg_drop_slot(ui: &mut egui::Ui, line: &str) {
    let width = ui.available_width().clamp(120.0, EG_CARD_SIZE.x);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, EG_CARD_SIZE.y), Sense::hover());
    if !ui.is_rect_visible(rect) {
        return;
    }
    let dragging = egui::DragAndDrop::has_any_payload(ui.ctx());
    let ink = if dragging { EG_EMBER } else { EG_LINE2 };
    let painter = ui.painter_at(rect.expand(1.0));
    let r = rect.shrink(0.5);
    let corners = [r.left_top(), r.right_top(), r.right_bottom(), r.left_bottom(), r.left_top()];
    for pair in corners.windows(2) {
        painter.add(egui::Shape::dashed_line(&[pair[0], pair[1]], Stroke::new(1.0_f32, ink), 4.0, 4.0));
    }
    let plus = Pos2::new(rect.center().x, rect.center().y - 9.0);
    painter.line_segment([plus - Vec2::new(5.0, 0.0), plus + Vec2::new(5.0, 0.0)], Stroke::new(1.0_f32, ink));
    painter.line_segment([plus - Vec2::new(0.0, 5.0), plus + Vec2::new(0.0, 5.0)], Stroke::new(1.0_f32, ink));
    painter.text(Pos2::new(rect.center().x, rect.center().y + 12.0), egui::Align2::CENTER_CENTER,
        line, eg_ui(11.0), if dragging { EG_BONE } else { EG_ASH });
}

/// Empty state: a small object, one plain line and an optional key. The crate
/// has the screen's one idle detail, a dust mote that drifts down while the
/// user is around (never with reduced motion).
fn eg_empty_state(ui: &mut egui::Ui, glyph: EgGlyph, line: &str, key: Option<&str>) -> Option<egui::Response> {
    let mut pressed = None;
    ui.add_space(4.0);
    ui.horizontal_top(|ui| {
        // Same column and size as a list row's glyph, so the note sits in
        // the list instead of beside it.
        let (icon, _) = ui.allocate_exact_size(Vec2::new(28.0, 18.0), Sense::hover());
        let object = Rect::from_center_size(icon.center(), Vec2::splat(11.0));
        eg_glyph_icon(ui.painter(), object, glyph, EG_ASH);
        let (time, quiet) = ui.input(|input| (input.time, input.pointer.time_since_last_movement()));
        let still = ui.ctx().style().animation_time <= 0.0;
        if glyph == EgGlyph::Crate && !still && quiet < 60.0 {
            let phase = (time % 3.0 / 3.0) as f32;
            let mote = Pos2::new(object.center().x + 2.0, object.top() + 2.0 + phase * (object.height() * 0.5));
            ui.painter().circle_filled(mote, 1.0, EG_ASH.gamma_multiply(1.0 - phase * 0.6));
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(33));
        }
        ui.vertical(|ui| {
            ui.add_space(1.0);
            ui.add(egui::Label::new(egui::RichText::new(line).font(eg_ui(11.5)).color(EG_ASH)).wrap());
            if let Some(key) = key {
                ui.add_space(4.0);
                let width = ui.painter().layout_no_wrap(key.to_string(), eg_mono(11.0), EG_BONE).size().x + 20.0;
                pressed = Some(eg_key(ui, key, Vec2::new(width.max(56.0), 20.0), key, false, EgKeyStyle::Toggle));
            }
        });
    });
    ui.add_space(4.0);
    pressed
}

/// Track colour from the Ember/Grid palette, cycled by row: bone, ember,
/// amber, cobalt, hot ember.
/// Colours offered for markers and per-clip overrides.
fn eg_timeline_color(color: daw_core::TimelineColor) -> Color32 {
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
fn eg_track_color(kind: TrackKind, index: usize) -> Color32 {
    const fn c(r: u8, g: u8, b: u8) -> Color32 {
        Color32::from_rgb(r, g, b)
    }
    const PALETTE: [[Color32; EG_TRACK_SHADES]; 5] = [
        // Bone: base, parchment, ice, ash, sand, graphite.
        [c(238, 235, 228), c(255, 248, 200), c(206, 220, 236), c(178, 176, 170), c(226, 206, 176), c(136, 132, 124)],
        // Ember: base, blush, burnt, signal, orange, clay.
        [c(255, 90, 31), c(255, 172, 143), c(204, 72, 25), c(255, 38, 31), c(255, 128, 32), c(214, 138, 111)],
        // Amber: base, pale gold, dark amber, tangerine, yellow, brass.
        [c(255, 176, 31), c(255, 216, 143), c(204, 141, 25), c(255, 150, 0), c(255, 234, 80), c(214, 178, 111)],
        // Cobalt: base, light, deep, sky, indigo, steel.
        [c(76, 125, 255), c(166, 190, 255), c(61, 100, 204), c(76, 167, 255), c(120, 105, 255), c(132, 154, 214)],
        // Hot ember: base, peach, rust, coral, brick, tan.
        [c(255, 143, 82), c(255, 199, 168), c(204, 114, 66), c(230, 125, 100), c(176, 100, 84), c(214, 162, 134)],
    ];
    match kind {
        TrackKind::Group | TrackKind::Return => EG_ASH,
        _ => PALETTE[index % PALETTE.len()][(index / PALETTE.len()) % EG_TRACK_SHADES],
    }
}

/// A track's saved colour override, or the kind/position palette default.
fn eg_track_color_of(track: &daw_core::Track, index: usize) -> Color32 {
    track
        .color
        .map(eg_timeline_color)
        .unwrap_or_else(|| eg_track_color(track.kind, index))
}

/// Panel surface: black with a hairline, no grey fill soup.
fn eg_panel_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(EG_VOID)
        .stroke(Stroke::new(1.0_f32, EG_LINE2))
        .inner_margin(egui::Margin::same(EG_GRID as i8))
}

/// A context with the Ember/Grid fonts installed, for UI tests.
#[cfg(test)]
fn eg_test_context() -> egui::Context {
    let ctx = egui::Context::default();
    install_ember_grid_fonts(&ctx);
    ctx
}

#[cfg(test)]
mod ember_grid_tests {
    use super::*;

    /// Runs one frame of a scroll area holding a single knob, with `events`.
    fn knob_frame(ctx: &egui::Context, value: &mut f32, pointer: Pos2, events: Vec<egui::Event>) -> (Rect, f32) {
        let mut input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(400.0, 300.0))),
            ..Default::default()
        };
        input.events.push(egui::Event::PointerMoved(pointer));
        // A held Shift shows in the frame's modifiers as well as on the event.
        input.modifiers.shift = events.iter().any(|event| matches!(event,
            egui::Event::MouseWheel { modifiers, .. } if modifiers.shift));
        input.events.extend(events);
        let mut knob = Rect::NOTHING;
        let mut offset = 0.0;
        let _ = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let output = egui::ScrollArea::vertical().id_salt("knob-scroll").show(ui, |ui| {
                    knob = eg_knob(ui, value, 36.0, false).rect;
                    ui.add_space(900.0);
                });
                offset = output.state.offset.y;
            });
        });
        (knob, offset)
    }

    fn wheel(notches: f32, shift: bool) -> egui::Event {
        egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: Vec2::new(0.0, notches),
            modifiers: egui::Modifiers { shift, ..Default::default() },
        }
    }

    #[test]
    fn mouse_wheel_turns_a_knob_without_scrolling_the_panel() {
        let ctx = eg_test_context();
        let mut value = 0.5;
        let (knob, _) = knob_frame(&ctx, &mut value, Pos2::new(390.0, 290.0), vec![]);
        knob_frame(&ctx, &mut value, knob.center(), vec![]);
        let (_, offset) = knob_frame(&ctx, &mut value, knob.center(), vec![wheel(3.0, false)]);
        for _ in 0..10 {
            knob_frame(&ctx, &mut value, knob.center(), vec![]);
        }
        let (_, settled) = knob_frame(&ctx, &mut value, knob.center(), vec![]);
        assert!((value - (0.5 + 3.0 * EG_KNOB_WHEEL_STEP)).abs() < 1e-4, "three notches up: {value}");
        assert_eq!(offset, 0.0);
        assert_eq!(settled, 0.0, "the wheel over a knob must not scroll the panel");

        knob_frame(&ctx, &mut value, knob.center(), vec![wheel(-2.0, true)]);
        assert!((value - (0.5 + 3.0 * EG_KNOB_WHEEL_STEP - 2.0 * EG_KNOB_WHEEL_FINE)).abs() < 1e-4,
            "shift makes the wheel fine: {value}");

        // Away from the knob the wheel scrolls the panel as before.
        let before = value;
        let away = Pos2::new(20.0, 200.0);
        knob_frame(&ctx, &mut value, away, vec![wheel(-3.0, false)]);
        let mut scrolled = 0.0;
        for _ in 0..20 {
            scrolled = knob_frame(&ctx, &mut value, away, vec![]).1;
        }
        assert_eq!(value, before);
        assert!(scrolled > 0.0, "panel should scroll when the pointer is not on a knob");
    }

    #[test]
    fn knob_and_lit_key_glow_stay_inside_their_boxes() {
        let ctx = eg_test_context();
        let mut knob = Rect::NOTHING;
        let mut key = Rect::NOTHING;
        // A bare area, so the only shapes are the knob's and the key's. A new
        // area is measured on its first frame and painted on the second.
        let mut output = None;
        for _ in 0..2 {
        output = Some(ctx.run(egui::RawInput::default(), |ctx| {
            egui::Area::new(egui::Id::new("glow-boxes")).fixed_pos(Pos2::new(40.0, 40.0)).show(ctx, |ui| {
                let mut value = 1.0;
                knob = eg_knob_wired(ui, &mut value, 36.0, false, EG_COBALT).rect;
                ui.add_space(24.0);
                key = eg_key(ui, "play", Vec2::new(40.0, 32.0), "▶", true, EgKeyStyle::Primary).rect;
            });
        }));
        }
        let output = output.expect("two frames ran");
        let mut checked = 0;
        for clipped in &output.shapes {
            let bounds = clipped.shape.visual_bounding_rect().intersect(clipped.clip_rect);
            if !bounds.is_positive() {
                continue;
            }
            if knob.intersects(bounds) {
                assert!(knob.contains_rect(bounds), "knob paint {bounds:?} leaves {knob:?}");
                checked += 1;
            } else if key.expand2(Vec2::new(0.0, 2.0)).intersects(bounds) {
                assert!(key.expand2(Vec2::new(0.0, 2.0)).contains_rect(bounds), "key paint {bounds:?} leaves {key:?}");
                checked += 1;
            }
        }
        assert!(checked > 6, "expected knob and key shapes, saw {checked}");
    }

    fn fader_frame(ctx: &egui::Context, value: &mut f32, pointer: Pos2, events: Vec<egui::Event>) -> (Rect, egui::FullOutput) {
        let mut input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(400.0, 300.0))),
            ..Default::default()
        };
        input.events.push(egui::Event::PointerMoved(pointer));
        input.events.extend(events);
        let mut fader = Rect::NOTHING;
        let output = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                fader = eg_fader(ui, value, 1.5, 1.0, Vec2::new(34.0, 160.0), true, EG_EMBER).rect;
            });
        });
        (fader, output)
    }

    #[test]
    fn fader_takes_the_wheel_resets_to_unity_and_paints_inside_its_slot() {
        let ctx = eg_test_context();
        let mut value = 0.3;
        let (fader, _) = fader_frame(&ctx, &mut value, Pos2::new(390.0, 290.0), vec![]);
        let (_, output) = fader_frame(&ctx, &mut value, fader.center(), vec![]);
        let mut checked = 0;
        for clipped in &output.shapes {
            let bounds = clipped.shape.visual_bounding_rect().intersect(clipped.clip_rect);
            // The panel's own background covers the whole window: skip it.
            if bounds.is_positive() && fader.expand(8.0).intersects(bounds) && !bounds.contains_rect(fader.expand(8.0)) {
                assert!(fader.contains_rect(bounds), "fader paint {bounds:?} leaves {fader:?}");
                checked += 1;
            }
        }
        assert!(checked > 10, "expected slot, ticks and cap, saw {checked}");

        // An idle frame never rewrites or reports the value.
        let mut odd = 1.31_f32;
        fader_frame(&ctx, &mut odd, Pos2::new(390.0, 290.0), vec![]);
        assert_eq!(odd.to_bits(), 1.31_f32.to_bits());

        fader_frame(&ctx, &mut value, fader.center(), vec![wheel(2.0, false)]);
        assert!((value - (0.3 + 2.0 * EG_KNOB_WHEEL_STEP * 1.5)).abs() < 1e-4, "two notches up: {value}");

        let click = |pressed| egui::Event::PointerButton {
            pos: fader.center(), button: egui::PointerButton::Primary, pressed, modifiers: Default::default(),
        };
        fader_frame(&ctx, &mut value, fader.center(), vec![click(true), click(false)]);
        fader_frame(&ctx, &mut value, fader.center(), vec![click(true), click(false)]);
        assert!((value - 1.0).abs() < 1e-4, "double-click returns to unity: {value}");

        // Dragging up the whole travel reaches the top of the range.
        let top = Pos2::new(fader.center().x, fader.top() - 40.0);
        fader_frame(&ctx, &mut value, fader.center(), vec![egui::Event::PointerButton {
            pos: fader.center(), button: egui::PointerButton::Primary, pressed: true, modifiers: Default::default(),
        }]);
        fader_frame(&ctx, &mut value, top, vec![]);
        fader_frame(&ctx, &mut value, top, vec![]);
        assert!((value - 1.5).abs() < 1e-4, "dragged to the top: {value}");
    }

    #[test]
    fn dot_matrix_display_face_starts_at_26_px() {
        let label = egui::FontFamily::Name(EG_FONT_LABEL.into());
        let display = egui::FontFamily::Name(EG_FONT_DISPLAY.into());
        assert_eq!(eg_display(17.0).family, label);
        assert_eq!(eg_display(22.0).family, label);
        assert_eq!(eg_display(25.9).family, label);
        assert_eq!(eg_display(26.0).family, display);
        assert_eq!(eg_display(28.0).family, display);
    }

    #[test]
    fn thirty_default_track_colours_are_all_different() {
        // Five colours, six shades each: thirty channels, thirty colours.
        let colours: Vec<Color32> = (0..30).map(|i| eg_track_color(TrackKind::Midi, i)).collect();
        for (i, a) in colours.iter().enumerate() {
            for (j, b) in colours.iter().enumerate().skip(i + 1) {
                let d = |x: u8, y: u8| (f32::from(x) - f32::from(y)).powi(2);
                let dist = (d(a.r(), b.r()) + d(a.g(), b.g()) + d(a.b(), b.b())).sqrt();
                assert!(dist >= 22.0, "tracks {i} and {j} are too alike ({dist:.0})");
            }
            // Clip names are black on a band of the track colour: keep it readable.
            let lin = |u: u8| {
                let u = f32::from(u) / 255.0;
                if u <= 0.04045 { u / 12.92 } else { ((u + 0.055) / 1.055).powf(2.4) }
            };
            let lum = 0.2126 * lin(a.r()) + 0.7152 * lin(a.g()) + 0.0722 * lin(a.b());
            assert!(lum >= 0.14, "track {i} is too dark for black text ({lum:.2})");
        }
        // The first five keep the base colours, and the cycle repeats only at thirty.
        assert_eq!(colours[0], EG_BONE);
        assert_eq!(colours[1], EG_EMBER);
        assert_eq!(colours[3], EG_COBALT);
        assert_eq!(colours[4], EG_EMBER_HI);
        assert_eq!(eg_track_color(TrackKind::Midi, 30), colours[0]);
        // Neighbours always differ, and buses stay ash.
        assert!(colours.windows(2).all(|w| w[0] != w[1]));
        assert_eq!(eg_track_color(TrackKind::Return, 7), EG_ASH);
    }

    #[test]
    fn device_face_controls_are_wired_by_position() {
        assert_eq!(eg_control_color(0), EG_COBALT);
        assert_eq!(eg_control_color(1), EG_AMBER);
        assert_eq!(eg_control_color(2), EG_BONE);
        assert_eq!(eg_control_color(3), EG_EMBER);
        assert_eq!(eg_control_color(4), EG_COBALT);
        let ctx = eg_test_context();
        let mut seen = Vec::new();
        for _ in 0..2 {
            seen.clear();
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    ui.horizontal(|ui| {
                        for _ in 0..5 {
                            seen.push(eg_next_control_color(ui));
                        }
                    });
                });
            });
        }
        assert_eq!(seen, vec![EG_COBALT, EG_AMBER, EG_BONE, EG_EMBER, EG_COBALT], "the count restarts every frame");
    }

    fn contrast_ratio(a: Color32, b: Color32) -> f64 {
        fn luminance(color: Color32) -> f64 {
            let linear = |channel: u8| {
                let value = f64::from(channel) / 255.0;
                if value <= 0.04045 { value / 12.92 } else { ((value + 0.055) / 1.055).powf(2.4) }
            };
            0.2126 * linear(color.r()) + 0.7152 * linear(color.g()) + 0.0722 * linear(color.b())
        }
        let a = luminance(a);
        let b = luminance(b);
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    #[test]
    fn library_secondary_text_meets_small_text_contrast() {
        let ctx = eg_test_context();
        let output = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                eg_group_row(ui, "Audio effects", Some(37));
                eg_list_row(ui, EgGlyph::Keys, "Reverb", "FX", true, true);
                eg_list_row(ui, EgGlyph::Circle, "Unavailable", "OFF", false, false);
            });
        });
        let text_color = |label| {
            output
                .shapes
                .iter()
                .find_map(|clipped| match &clipped.shape {
                    egui::Shape::Text(text) if text.galley.text() == label => {
                        Some(text.galley.job.sections[0].format.color)
                    }
                    _ => None,
                })
                .unwrap_or_else(|| panic!("missing library label {label}"))
        };

        assert!(contrast_ratio(text_color("37"), EG_CARBON) >= 4.5);
        for background in [EG_VOID, EG_CARBON, EG_GRAPHITE] {
            let ratio = contrast_ratio(text_color("FX"), background);
            assert!(ratio >= 4.5, "enabled tag contrast: {ratio:.2}:1");
        }
        assert_eq!(text_color("OFF"), EG_SMOKE);
    }

    /// Every non-ASCII character in a UI string literal must exist in the
    /// body and mono faces, or it draws as an empty box (tofu).
    #[test]
    fn every_ui_glyph_exists_in_the_interface_fonts() {
        let ctx = eg_test_context();
        let _ = ctx.run(egui::RawInput::default(), |_| {});
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut missing = std::collections::BTreeMap::<char, String>::new();
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            if !name.starts_with("studio") || !name.ends_with(".rs") || name.ends_with("_tests.rs") {
                continue;
            }
            let source = std::fs::read_to_string(&path).unwrap();
            let source = source.split("#[cfg(test)]\nmod").next().unwrap_or_default();
            for line in source.lines().filter(|line| !line.trim_start().starts_with("//")) {
                let code = line.split(" // ").next().unwrap_or_default();
                for (index, literal) in code.split('"').enumerate() {
                    // `eg_key` paints a lone "●" itself (record and arm keys).
                    if index % 2 == 0 || literal == "●" {
                        continue;
                    }
                    for c in literal.chars().filter(|c| !c.is_ascii()) {
                        let drawable = ctx.fonts_mut(|fonts| {
                            fonts.has_glyph(&eg_ui(12.0), c) && fonts.has_glyph(&eg_mono(11.0), c)
                        });
                        if !drawable {
                            missing.entry(c).or_insert_with(|| format!("{name}: {}", literal.trim()));
                        }
                    }
                }
            }
        }
        assert!(missing.is_empty(), "characters without a glyph: {missing:#?}");
    }

    #[test]
    fn compact_counts_fit_a_category_key() {
        assert_eq!(eg_compact_count(0), "00");
        assert_eq!(eg_compact_count(7), "07");
        assert_eq!(eg_compact_count(107), "107");
        assert_eq!(eg_compact_count(1_873), "1.9k");
        assert_eq!(eg_compact_count(11_873), "11k");
    }

    #[test]
    fn a_selected_library_row_is_bracketed_not_filled() {
        let ctx = eg_test_context();
        let output = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                eg_list_row(ui, EgGlyph::Keys, "PNO-1  piano", "DRAG", true, true);
            });
        });
        let shapes: Vec<_> = output.shapes.iter().map(|clipped| &clipped.shape).collect();
        // No row-wide fill: lists stay black, selection is a bracket.
        assert!(!shapes.iter().any(|shape| matches!(shape,
            egui::Shape::Rect(rect) if rect.fill != Color32::TRANSPARENT
                && rect.rect.width() > 100.0 && rect.rect.height() <= 28.0)));
        assert!(shapes.iter().any(|shape| matches!(shape,
            egui::Shape::LineSegment { stroke, .. } if stroke.color == EG_EMBER)));
        // "DRAG" becomes a grip, never text; the code and the description
        // are drawn as two runs.
        let texts: Vec<String> = shapes.iter().filter_map(|shape| match shape {
            egui::Shape::Text(text) => Some(text.galley.text().to_string()),
            _ => None,
        }).collect();
        assert!(!texts.iter().any(|text| text == "DRAG"), "{texts:?}");
        assert!(texts.iter().any(|text| text == "PNO-1") && texts.iter().any(|text| text == "piano"), "{texts:?}");
    }

    #[test]
    fn meter_rises_instantly_holds_peak_then_falls() {
        let mut meter = EgMeter::default();
        meter.update(0.8, 1.0 / 60.0);
        assert_eq!(meter.level, 0.8);
        assert_eq!(meter.peak, 0.8);
        // Silence: the bar falls one full scale per 300 ms, the peak holds.
        for _ in 0..6 {
            meter.update(0.0, 1.0 / 60.0);
        }
        assert!((meter.level - (0.8 - 0.1 / 0.3)).abs() < 1e-4, "{}", meter.level);
        assert_eq!(meter.peak, 0.8);
        // After the 1.2 s hold, the peak decays too and both reach zero.
        for _ in 0..120 {
            meter.update(0.0, 1.0 / 60.0);
        }
        assert!(meter.is_idle(), "{meter:?}");
    }

    #[test]
    fn meter_position_maps_dbfs_linearly() {
        assert_eq!(eg_meter_position(0.0), 0.0);
        assert!((eg_meter_position(1.0) - 1.0).abs() < 1e-6);
        // -6 dBFS = 0.5012 amplitude -> 54/60.
        assert!((eg_meter_position(0.501_187) - 0.9).abs() < 1e-3);
        assert!((eg_meter_position(2.0) - 1.0).abs() < 1e-6, "clips at full scale");
    }

    #[test]
    fn every_readout_character_has_a_glyph() {
        for ch in "0123456789.:-+/%[]()'ABCDEFGHIJKLMNOPQRSTUVWXYZ".chars() {
            assert!(eg_glyph(ch).iter().any(|row| *row != 0), "{ch}");
        }
        assert_eq!(eg_glyph(' '), [0; 7]);
        assert!((eg_dot_matrix_width("001.1.1", 3.0) - (7.0 * 6.0 - 1.0) * 3.0).abs() < 1e-4);
    }

    #[test]
    fn segment_colours_follow_the_meaning_rules() {
        assert_eq!(eg_segment_color(0.5), EG_EMBER);
        assert_eq!(eg_segment_color(0.85), EG_AMBER);
        assert_eq!(eg_segment_color(0.95), EG_REC);
    }

    #[test]
    fn embedded_fonts_load_and_cover_interface_text() {
        let ctx = egui::Context::default();
        install_ember_grid_fonts(&ctx);
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.label(egui::RichText::new("RUSTY. EQ8").font(eg_display(24.0)));
                ui.label(egui::RichText::new("-6.2 dB · 1/16 · 44.1k").font(eg_mono(12.0)));
            });
        });
        ctx.fonts_mut(|fonts| {
            assert!(fonts.has_glyphs(&eg_display(24.0), "RUSTY EQ8"));
            assert!(fonts.has_glyphs(&eg_mono(12.0), "-6.2 dB 1/16 44.1k"));
            // Note names use '#', which every embedded face covers.
            assert!(fonts.has_glyphs(&eg_ui(12.0), "C#4 D#4"));
            assert!(fonts.has_glyphs(&eg_mono(12.0), "C#4 D#4"));
        });
    }
}
