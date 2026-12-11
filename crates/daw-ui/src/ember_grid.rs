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
const EG_STEEL: Color32 = Color32::from_rgb(29, 29, 31);
const EG_LINE: Color32 = Color32::from_rgb(35, 35, 37);
const EG_LINE2: Color32 = Color32::from_rgb(54, 54, 58);
const EG_BONE: Color32 = Color32::from_rgb(238, 235, 228);
const EG_ASH: Color32 = Color32::from_rgb(139, 135, 128);
const EG_SMOKE: Color32 = Color32::from_rgb(79, 77, 73);
const EG_EMBER: Color32 = Color32::from_rgb(255, 90, 31);
const EG_EMBER_HI: Color32 = Color32::from_rgb(255, 143, 82);
const EG_EMBER_LO: Color32 = Color32::from_rgb(58, 20, 7);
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

fn eg_display(size: f32) -> FontId {
    FontId::new(size, egui::FontFamily::Name(EG_FONT_DISPLAY.into()))
}

fn eg_mono(size: f32) -> FontId {
    FontId::monospace(size)
}

fn eg_ui(size: f32) -> FontId {
    FontId::proportional(size)
}

/// Embed Archivo (UI + expanded display) and IBM Plex Mono (data). egui's
/// default fonts stay as fallbacks for symbols these faces lack.
fn install_ember_grid_fonts(ctx: &egui::Context) {
    use egui::{FontData, FontDefinitions, FontFamily};
    let mut fonts = FontDefinitions::default();
    let faces: [(&str, &'static [u8]); 4] = [
        (
            "archivo-medium",
            include_bytes!("../../../assets/fonts/Archivo-Medium.ttf"),
        ),
        (
            "archivo-expanded-extrabold",
            include_bytes!("../../../assets/fonts/ArchivoExpanded-ExtraBold.ttf"),
        ),
        (
            "plex-mono",
            include_bytes!("../../../assets/fonts/IBMPlexMono-Regular.ttf"),
        ),
        (
            "plex-mono-medium",
            include_bytes!("../../../assets/fonts/IBMPlexMono-Medium.ttf"),
        ),
    ];
    for (name, bytes) in faces {
        fonts
            .font_data
            .insert(name.into(), std::sync::Arc::new(FontData::from_static(bytes)));
    }
    let proportional = fonts.families.entry(FontFamily::Proportional).or_default();
    proportional.insert(0, "archivo-medium".into());
    let monospace = fonts.families.entry(FontFamily::Monospace).or_default();
    monospace.insert(0, "plex-mono".into());
    let fallback = fonts
        .families
        .get(&FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();
    let mut display = vec!["archivo-expanded-extrabold".to_string()];
    display.extend(fallback);
    fonts
        .families
        .insert(FontFamily::Name(EG_FONT_DISPLAY.into()), display);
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

/// Hardware LED. Unlit LEDs stay visible as dark dots.
fn eg_led(painter: &egui::Painter, center: Pos2, lit: bool, color: Color32) {
    if lit {
        eg_glow_circle(painter, center, 2.5, color);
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
    /// The one filled orange key (Play).
    Primary,
    /// Record: red glyph, red LED.
    Record,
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
    let painter = ui.painter_at(rect.expand(8.0));
    let pressed = response.is_pointer_button_down_on();
    let body = rect.translate(Vec2::new(0.0, if pressed { 1.0 } else { 0.0 }));
    let (fill, stroke, text) = match (style, on) {
        (EgKeyStyle::Primary, true) => (EG_EMBER, EG_EMBER_HI, EG_VOID),
        (EgKeyStyle::Primary, false) => (EG_GRAPHITE, EG_LINE2, EG_EMBER),
        _ if response.hovered() => (EG_STEEL, EG_LINE2, EG_BONE),
        _ => (EG_GRAPHITE, EG_LINE2, EG_BONE),
    };
    if style == EgKeyStyle::Primary && on {
        painter.rect_filled(body.expand(4.0), 8.0, EG_EMBER.gamma_multiply(0.10));
        painter.rect_filled(body.expand(2.0), 6.0, EG_EMBER.gamma_multiply(0.16));
    }
    if !pressed {
        painter.rect_filled(body.translate(Vec2::new(0.0, 2.0)), EG_KEY_RADIUS, EG_VOID);
    }
    painter.rect_filled(body, EG_KEY_RADIUS, fill);
    painter.rect_stroke(body, EG_KEY_RADIUS, Stroke::new(1.0_f32, stroke), egui::StrokeKind::Inside);
    // 1 px top highlight: depth from light, not from lighter fills.
    painter.line_segment(
        [
            Pos2::new(body.left() + 3.0, body.top() + 1.5),
            Pos2::new(body.right() - 3.0, body.top() + 1.5),
        ],
        Stroke::new(1.0_f32, Color32::from_white_alpha(if style == EgKeyStyle::Primary && on { 80 } else { 12 })),
    );
    let led_color = match style {
        EgKeyStyle::Record => EG_REC,
        _ => EG_EMBER,
    };
    // Small step keys (under 24 pt) have no room for an LED.
    if style != EgKeyStyle::Primary && size.x >= 24.0 {
        eg_led(&painter, Pos2::new(body.right() - 7.0, body.top() + 7.0), on, led_color);
    }
    let text_color = if style == EgKeyStyle::Record { EG_REC } else if on && style == EgKeyStyle::Toggle { EG_EMBER } else { text };
    if label == "●" {
        // Archivo has no black circle; paint it so the key never shows tofu.
        painter.circle_filled(body.center(), 6.5, text_color);
        return response;
    }
    let glyph = label.chars().count() <= 2;
    painter.text(body.center(), egui::Align2::CENTER_CENTER, label,
        if glyph { eg_ui(16.0) } else { eg_mono(11.0) }, text_color);
    response
}

// ------------------------------------------------------------- knob

/// Rotary knob: 270-degree sweep, ticks, glowing value arc. Drag vertically.
/// Returns the response; `value` is clamped to 0..=1.
fn eg_knob(ui: &mut egui::Ui, value: &mut f32, diameter: f32, light: bool) -> egui::Response {
    let (rect, mut response) =
        ui.allocate_exact_size(Vec2::splat(diameter + 6.0), Sense::click_and_drag());
    if response.dragged() {
        let delta = -response.drag_delta().y / 160.0;
        let next = (*value + delta).clamp(0.0, 1.0);
        if (next - *value).abs() > f32::EPSILON {
            *value = next;
            response.mark_changed();
        }
    }
    if !ui.is_rect_visible(rect) {
        return response;
    }
    let painter = ui.painter_at(rect.expand(4.0));
    let center = rect.center();
    let radius = diameter * 0.5 - 4.0;
    let start = -225.0_f32.to_radians();
    let end = 45.0_f32.to_radians();
    let at = |angle: f32, r: f32| center + Vec2::new(angle.cos(), angle.sin()) * r;
    let tick = if light { Color32::from_rgb(143, 140, 133) } else { EG_SMOKE };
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
        Stroke::new(2.5_f32, if light { Color32::from_rgb(201, 198, 190) } else { Color32::from_rgb(34, 34, 36) }),
    ));
    let angle = start + (end - start) * value.clamp(0.0, 1.0);
    if *value > 0.001 {
        eg_glow_path(&painter, arc(start, angle), 2.5, EG_EMBER);
    }
    let (body, outline, pointer) = if light {
        (Color32::from_rgb(244, 243, 239), Color32::from_rgb(169, 166, 159), EG_CHASSIS_INK)
    } else {
        (EG_GRAPHITE, EG_LINE2, EG_BONE)
    };
    painter.circle(center, radius - 5.0, body, Stroke::new(1.0_f32, outline));
    painter.line_segment([at(angle, 3.0), at(angle, radius - 6.0)], Stroke::new(2.0_f32, pointer));
    response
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
    let spaced: String = text
        .to_uppercase()
        .chars()
        .flat_map(|ch| [ch, '\u{2009}'])
        .collect();
    painter.text(pos, align, spaced.trim_end(), eg_mono(9.5), color)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EgGlyph {
    Square,
    Circle,
    Wave,
}

/// Group header band inside a list: spaced mono label on carbon, optional count.
fn eg_group_row(ui: &mut egui::Ui, label: &str, count: Option<usize>) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 22.0), Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 0.0, EG_CARBON);
    eg_label(&painter, rect.left_center() + Vec2::new(8.0, 0.0), egui::Align2::LEFT_CENTER, label, EG_ASH);
    if let Some(count) = count {
        painter.text(rect.right_center() - Vec2::new(8.0, 0.0), egui::Align2::RIGHT_CENTER,
            count.to_string(), eg_mono(9.5), EG_ASH);
    }
}

/// 28 px library row: glyph, name (truncated), mono tag on the right.
fn eg_list_row(
    ui: &mut egui::Ui,
    glyph: EgGlyph,
    name: &str,
    tag: &str,
    selected: bool,
    enabled: bool,
) -> egui::Response {
    // Rows can be clicked (select only) or dragged onto a track to insert.
    let sense = if enabled { Sense::click_and_drag() } else { Sense::hover() };
    let (rect, response) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 28.0), sense);
    if !ui.is_rect_visible(rect) {
        return response;
    }
    let painter = ui.painter_at(rect);
    if selected {
        painter.rect_filled(rect, 0.0, EG_GRAPHITE);
        painter.rect_filled(Rect::from_min_size(rect.min, Vec2::new(2.0, rect.height())), 0.0, EG_EMBER);
    } else if response.hovered() && enabled {
        painter.rect_filled(rect, 0.0, EG_CARBON);
    }
    painter.line_segment([rect.left_bottom(), rect.right_bottom()], Stroke::new(1.0_f32, Color32::from_rgb(15, 15, 16)));
    let ink = if !enabled { EG_SMOKE } else if selected { EG_EMBER } else { EG_ASH };
    let icon = Rect::from_center_size(rect.left_center() + Vec2::new(14.0, 0.0), Vec2::splat(11.0));
    match glyph {
        EgGlyph::Square => {
            painter.rect_stroke(icon, 2.0, Stroke::new(1.2_f32, ink), egui::StrokeKind::Inside);
        }
        EgGlyph::Circle => {
            painter.circle_stroke(icon.center(), 5.5, Stroke::new(1.2_f32, ink));
        }
        EgGlyph::Wave => {
            let points = (0..=10)
                .map(|step| {
                    let x = icon.left() + step as f32 * icon.width() / 10.0;
                    let y = icon.center().y + (step as f32 * 1.7).sin() * 4.0 * (1.0 - step as f32 / 12.0);
                    Pos2::new(x, y)
                })
                .collect();
            painter.add(egui::Shape::line(points, Stroke::new(1.2_f32, ink)));
        }
    }
    let tag_rect = painter.text(rect.right_center() - Vec2::new(8.0, 0.0), egui::Align2::RIGHT_CENTER,
        tag, eg_mono(9.5), if enabled { EG_ASH } else { EG_SMOKE });
    let name_left = rect.left() + 28.0;
    let max_width = (tag_rect.left() - 8.0 - name_left).max(10.0);
    let galley = ui.painter().layout(
        name.to_string(),
        eg_ui(12.0),
        if enabled { EG_BONE } else { EG_SMOKE },
        f32::INFINITY,
    );
    let text = if galley.size().x > max_width {
        // Truncate with an ellipsis to the space left of the tag.
        let mut cut = name.to_string();
        while !cut.is_empty() && ui.painter().layout_no_wrap(format!("{cut}…"), eg_ui(12.0), EG_BONE).size().x > max_width {
            cut.pop();
        }
        format!("{cut}…")
    } else {
        name.to_string()
    };
    painter.text(Pos2::new(name_left, rect.center().y), egui::Align2::LEFT_CENTER, text,
        eg_ui(12.0), if enabled { EG_BONE } else { EG_SMOKE });
    response
}

/// Track colour from the Ember/Grid palette: warm tones only, cycled by row.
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

fn eg_track_color(kind: TrackKind, index: usize) -> Color32 {
    const PALETTE: [Color32; 5] = [
        EG_BONE,
        EG_EMBER,
        EG_AMBER,
        Color32::from_rgb(201, 196, 186),
        EG_EMBER_HI,
    ];
    match kind {
        TrackKind::Group | TrackKind::Return => EG_ASH,
        _ => PALETTE[index % PALETTE.len()],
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
        .stroke(Stroke::new(1.0_f32, EG_LINE))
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
                eg_list_row(ui, EgGlyph::Square, "Reverb", "FX", true, true);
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
