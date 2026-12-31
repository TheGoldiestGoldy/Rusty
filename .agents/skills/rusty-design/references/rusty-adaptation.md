# Rusty adaptation of the design book

`SKILL.md` holds the rules. This file holds the detail that is specific to Rusty: the egui recipe, the many-of-one pattern, how the book's specs map to Rusty, the shared registry, deviations observed in the code and one worked device. File and line references were observed at `origin/main` `5918770` on 11 December 2026. Re-check them before you rely on a line number.

## 1. The egui recipe (book R1, R2 and the repaint rule)

This is the core pattern every device face uses: input writes the parameter in the same frame, the actor is drawn from the value, only brightness flashes, one value pop-up shows and fades, and the face requests repaints only while something moves.

The code below compiled and passed one headless frame test against egui 0.33.3 (the version `daw-ui` uses), with `cargo clippy --all-targets -- -D warnings` clean, in a scratch crate on 11 December 2026. It has not been run inside Rusty. Use the real `EG_*` constants from `ember_grid.rs` rather than the copies at the top.

```rust
use std::time::Duration;

use egui::{Color32, Rect, Vec2};

// Tokens from crates/daw-ui/src/ember_grid.rs. EG_COBALT is added there with
// the first device face that uses it.
const EG_VOID: Color32 = Color32::from_rgb(0, 0, 0);
const EG_BONE: Color32 = Color32::from_rgb(238, 235, 228);
const EG_AMBER: Color32 = Color32::from_rgb(255, 176, 31);
const EG_EMBER: Color32 = Color32::from_rgb(255, 90, 31);
const EG_COBALT: Color32 = Color32::from_rgb(76, 125, 255);

/// Control n owns colour n on every device face.
const CONTROL: [Color32; 4] = [EG_COBALT, EG_AMBER, EG_BONE, EG_EMBER];
const FLASH: f64 = 0.080; // seconds
const HOLD: f64 = 0.700;
const FADE: f64 = 0.160;

/// UI-thread state of one face. Parameter values live in the project and its
/// lock-free parameter store, not here.
#[derive(Default)]
pub struct FaceTouch {
    touched_at: [f64; 4],
    last: Option<usize>,
}

/// Input writes state: a gesture on control `n` changes parameter `n` in this
/// frame. Drag is coarse, Shift + drag is fine and double-click resets, as
/// everywhere else in Rusty. Returns true when the value changed.
pub fn drive(
    ui: &egui::Ui,
    response: &egui::Response,
    n: usize,
    value: &mut f32,
    default: f32,
    touch: &mut FaceTouch,
) -> bool {
    let before = *value;
    if response.double_clicked() {
        *value = default;
    } else if response.dragged() {
        let per_point = if ui.input(|i| i.modifiers.shift) { 1.0 / 800.0 } else { 1.0 / 160.0 };
        *value = (*value - response.drag_delta().y * per_point).clamp(0.0, 1.0);
    }
    if response.dragged() || response.double_clicked() {
        touch.touched_at[n] = ui.input(|i| i.time);
        touch.last = Some(n);
    }
    *value != before
}

/// Paint reads state. The device supplies `draw_actor` (its drawing of part
/// `n` inside zone `n`) and `readout` (for example "time 340 ms").
pub fn paint(
    ui: &egui::Ui,
    stage: Rect,
    values: [f32; 4],
    touch: &FaceTouch,
    signal_moving: bool,
    draw_actor: impl Fn(&egui::Painter, Rect, usize, f32, Color32),
    readout: impl Fn(usize) -> String,
) {
    let now = ui.input(|i| i.time);
    let painter = ui.painter_at(stage);
    painter.rect_filled(stage, 0.0, EG_VOID);
    let zone = Vec2::new(stage.width() / 4.0, stage.height());
    for n in 0..4 {
        let rect = Rect::from_min_size(stage.min + Vec2::new(zone.x * n as f32, 0.0), zone);
        // R1: the shape follows the value exactly; only brightness animates.
        let strength = if now - touch.touched_at[n] < FLASH { 1.0 } else { 0.85 };
        draw_actor(&painter, rect, n, values[n], CONTROL[n].gamma_multiply(strength));
    }
    // R2: one value pop-up at a time, in the touched control's colour.
    let mut wake_in = None;
    if let Some(n) = touch.last {
        let age = now - touch.touched_at[n];
        if age < HOLD + FADE {
            let alpha = if age < HOLD { 1.0 } else { 1.0 - ((age - HOLD) / FADE) as f32 };
            painter.text(
                stage.left_top() + Vec2::splat(8.0),
                egui::Align2::LEFT_TOP,
                readout(n),
                egui::FontId::monospace(12.0),
                CONTROL[n].gamma_multiply(alpha),
            );
            // Sleep until the flash ends, then until the fade starts, then
            // animate the fade frame by frame.
            wake_in = Some(if age < FLASH {
                FLASH - age
            } else if age < HOLD {
                HOLD - age
            } else {
                0.0
            });
        }
    }
    // Repaint only while something moves; a still face costs nothing.
    if signal_moving {
        ui.ctx().request_repaint();
    } else if let Some(wait) = wake_in {
        ui.ctx().request_repaint_after(Duration::from_secs_f64(wait));
    }
}
```

How a device uses it:

1. Allocate the stage, for example 320 × 160 points (2:1, like the book's canvas) on the 8 px grid, and one response per control or per zone.
2. Call `drive` for each control before painting, so the drawing never lags the hand.
3. Write the changed value through the device's existing path: the project model for undo and persistence, and the lock-free parameter store for the audio thread. Never write from the UI into audio-thread memory directly.
4. Call `paint` with the device's own `draw_actor` and `readout`.
5. Pass `signal_moving = true` only while engine telemetry for this device is actually changing, for example a gain-reduction value that moved by more than 0.1 dB since the last frame.

**Small detail.** Drive it from the transport's musical position (one beat or one bar per cycle), or from `ui.input(|i| i.time)` (2–4 s per cycle). Ask `repaint::lively(ui.ctx())` first: it is true only while the playhead or a meter moves, and Rusty has the focus or a plug-in window is open. The owner decided on 28 December 2026 that nothing moves by itself while Rusty is idle, so a stopped face shows one still pose and requests no frame. Also skip the detail when reduced motion is on (`ctx.style().animation_time <= 0.0`), when the face is hidden, collapsed or bypassed, or after 60 s without input.

**Measuring paint time.** Wrap the stage painter in `std::time::Instant` inside a test that renders a frame with `eg_test_context()` (`ember_grid.rs:746`), or time it in a debug build. Report the number with the machine it was measured on. The budget is 1 ms per face, 2 ms in the worst case.

## 2. Many of one kind

Some devices have more than four parameters of one kind: EQ8's eight fixed bands (`crates/daw-core/src/params.rs:216-225`), drum pads, sampler zones. Do not give each its own colour.

- The stage draws all of them in ink at 85%.
- c1 (cobalt) chooses which one is current; a cobalt bracket or cursor marks it.
- c2–c4 edit the current one, and each colours its own part of the current item.
- Dragging any item directly on the stage still edits it and makes it current.

This is the book's browser rule (7.3, "control 1 picks the category, control 2 picks the item") applied to parameters.

## 3. How the book's specs map to Rusty

| Book | Rusty |
| --- | --- |
| Logical canvas 320 × 160, unit 4, margin 8 (6.1) | `EG_GRID` = 8 px with 4 px half steps. A 2:1 stage is recommended for device faces. |
| Integer scaling with nearest-neighbour (6.1) | egui may run at a fractional `pixels_per_point`. Snap 1 px strokes to physical pixels instead of promising integer scaling. |
| Classic, Field and Mono hex palettes (6.2) | Not used. The palette roles in `SKILL.md` map each book role to an Ember/Grid token. |
| Type sizes 7 / 9 / 14 / 24–32 (6.3) | 10 / 12–13 / 17 / about 28 in egui points, at most three per screen |
| "−12 db" (10.2) versus "dB" (6.3) | The book disagrees with itself. Rusty writes standard unit symbols: dB, Hz, kHz, ms, s, %, st, bpm. |
| Two-letter codes such as `dl-1` (10.2) | Rusty already ships uppercase codes with two or three letters (LNF-1, PNO-1, EPN-1, SYN-1, FM-1). Keep that form and avoid TE's prefixes. |
| No modal dialogs for destruction (7.5) | Existing confirmations stay until their surface is redesigned. New designs use undo or hold-to-confirm. |
| Shift for the second layer (7.2) | Rusty already uses Shift + drag for fine adjustment. The shift layer uses page 2 or an on-screen shift key. |
| One idle animation on every screen (P5, R6, 12.3) | The owner decided on 28 December 2026 that nothing moves by itself while Rusty is idle. One small detail may move with the music. |
| OLED pixel shift, dimming and brightness (6.6) | Rusty runs on desktop monitors. Keep the small lit area and a still picture while nothing plays, but do not shift pixels or dim the whole screen. |
| Canvas 2D, DOM/CSS and WebGL guidance (9.2) | egui painter for the app. CSS rules (5.6, 9.2) apply to `site/`. No GPU post-processing glow. |
| A hidden toy per release (P14) | Propose it in the spec card. Building it is scope, so it needs the brief or the owner. |

## 4. Registry: Rusty's closed vocabulary

Reuse these before drawing anything new. To add a glyph, character or painter, propose it in the spec card, build it once in `ember_grid.rs` and add a row here in the same change. Characters (creatures and mascots) also need the owner's approval, because they become part of Rusty's identity.

| Painter (`ember_grid.rs` unless noted) | Use |
| --- | --- |
| `eg_glow_line`, `eg_glow_path`, `eg_glow_circle` (95) | glow on the one bright moving thing |
| `eg_led` (119) | on/off state as a dot; unlit stays visible |
| `eg_dot_matrix` (189) | dot-matrix numerals and short words |
| `eg_lcd_backdrop`, `eg_scanlines` (227, 265) | approved LCD identity mark; nothing readable goes under the scanlines unless it is already there |
| `eg_selected_header` (251) | approved selected-channel tint |
| `eg_segment_meter` (337) | stepped level meters (book R7) |
| `eg_playhead` (380) | playhead, already honours reduced motion |
| `eg_dot_grid` (414) | beat dots in lanes |
| `eg_crop_marks`, `eg_hatch` (427, 447) | selection marks and disabled or empty regions |
| `eg_key` (473) | hardware-style square key |
| `eg_knob` (537) | rotary control; see deviation 1 |
| `eg_scope` (589) | honest waveform polyline (book R10) |
| `eg_list_row` (643) | list row |
| `eg_context_menu`, `eg_submenu`, `EgMenuItem` in `studio_menu.rs` | The one right-click menu. Open every one with `eg_context_menu`: a head with a dim word for the kind of thing and its name, flat rows of 24 px named in lowercase Red Hat Mono Medium 12 (`menu_row_font`), a cobalt bar on the row under the pointer, ember for the current choice, switches written as `on` / `off`. The key that does the same job is drawn as caps on the right, one cap per key, in capitals; there is no other way of writing a shortcut in a menu. A right-click also highlights the thing it opens on, so the key means that thing. A menu on one of several highlighted things acts on all of them and its head counts them (`menu_subject`); a row that fits only one names it. A menu inside the menu of something else shows no keys (`eg_menu_without_keys`). `EgMenuItem::framed` is the button of a question. |
| `ScaleTint`, `scale_row_fill`, `paint_scale_row_lines`, `paint_scale_key_mark` in `studio_scale_tint.rs` | The piano roll's scale highlight: filled rows with a line of one physical pixel at the top and bottom, in yellow (the default), blue or teal of the same brightness, and a 6 px lamp in a dark socket on each key of the scale. Never orange: the root row, its lines and its tall key mark stay ember, as the active ones. |
| `eg_glyph_icon` `EgGlyph::Sliders` / `EgGlyph::Ceiling` (1066) | Library category glyphs added 19 Dec 2026: mixing (three fader lanes) and mastering (a ceiling rail above a peak trace), built on the same 1 px geometry as the earlier glyphs. |
| `EgGlyph::Close` with `device_close` in `studio_device_strip.rs` | the X that removes a device, at the top right of its box |
| `device_box`, selected | ember edge of 2 px on an ember-low header band. It means that Delete removes this device, so use it for nothing else. |
| `EgGlyph::Grip` and `EgGlyph::Lock` | Mastering and mixing rows use a six-dot grip when draggable and a padlock while recording or read-only. |
| `paint_fx_stage` in `studio_effect_faces.rs` | EQ3 elevator cars show band gains. The COMP press shows threshold, ratio and timing. The LIMITER ball, bar and runout show gain, sample ceiling and release. |
| `studio_ladder.rs` | LDR-3 only, approved 27 Dec 2026. A square climber rides the resonant peak. Cutoff positions the green ladder, contour moves the white arrow and tracking raises the amber steps. Walnut sides, silver caps and the green/orange colour order belong to this device. |
| `Panel::sunset` in `studio_june.rs` | On JUNE-6 drift changes the saw ridges, drive lifts the sun, air raises the clouds and width opens the waves. The sun blinks while the song plays and opens its mouth for held audition keys. |
| `paint_bitcrusher`, `paint_utility`, `paint_chorus` in `studio_effect_stages.rs` | BITCRUSH creature: block size shows bits, step length shows downsampling, the arrow shows wet. UTILITY seesaw: lift, tilt, distance and foot show gain, pan, width and bass mono; the square twin is the left channel and the round one the right, and a swap exchanges them. CHORUS choir: singers, height, steps and bow ties show voices, depth, delay and ensemble; the wave shows rate and feedback; the lamps show spread and mix. The owner asked for these on 26 Dec 2026. |
| `paint_tines` in `studio_tines.rs` | Rusty Tines 73 shows a piano action, damper, amp cabinet and two speakers with a spring. The hammer and damper rise with a key press. The other shapes show the four control values on each page. |
| `eg_gain_reduction_vu` (`studio_devices.rs:1097`) | gain-reduction needle from real telemetry |
| `studio_oled.rs::oled_scene` | H09 toolbar only, 64 × 24. Beat cat, fern, tunnel, orbit, paper fan, ripple, loom, moon, staircase, spirograph, comet, kite, dominoes, kaleidoscope, jump rope, seed pod, folded cube, pendulums, fireflies and vinyl. The cat is a scene, with no mascot role. |

Characters: the owner asked for the BITCRUSH, UTILITY and CHORUS figures on 26 Dec 2026, for those three pictures only. There is no mascot. Until the owner approves one, empty states use a quiet object (an empty crate, a resting reel) rather than a new mascot on each screen.

## 5. Deviations observed in the current code

These are facts about the code as observed, not bugs to fix in an unrelated task. Fix each one when a brief redesigns that surface, or when the owner asks.

1. Fixed 13 Dec 2026 (brief 310): `eg_knob_wired` takes the control colour and the shared device knob helpers pick it by position with `eg_next_control_color`. Plain `eg_knob` stays ember for chrome knobs (sends, plug-in parameters, groove).
2. The LNF-1 face has five pages: tune, env, tone, fx and room (`studio_lnf1.rs:114-118`). The book's limit is four.
3. `eg_lcd_backdrop` paints a warm glare gradient, `eg_selected_header` paints an ember gradient and `eg_scanlines` adds a texture (`ember_grid.rs:227-275`). Rule 11 forbids all three on new work. They are approved Ember/Grid mockup effects, so they stay as identity marks until the owner decides.
4. The FX-01 glow draws halos at 6× and 3× the stroke width (`ember_grid.rs:95-117`), wider than the book's 1 px halo at 20%. Use it only on the one bright moving thing.
5. Chrome copy is in Title Case and on uppercase keys, for example `Open project…` (`studio_views.rs:844`), `+ AUDIO` (`:931`) and `SAVE` (`:968`). Device page names are already lowercase (`1 tune`). Convert a whole surface when you redesign it.
6. Effect display names mix styles: `EQ3`, `Vocal Reverb`, `COMP`, `DELAY`, `BITCRUSH` (`crates/daw-core/src/model.rs:1706-1715`). Names may appear in saved projects and documentation, so renaming is the owner's call.
7. COMP has eight parameters (`params.rs:231-240`) and FILTER has nine (`params.rs:250-260`). A redesigned face must split them into pages or a shift layer of at most four each.
8. `AGENTS.md` priority 9 allows "optional GPU blur/glow". This skill forbids blur; `AGENTS.md` now points here.

## 6. Worked example: COMP as "the press"

This shows the method on a real device. It is not an approved redesign; the existing COMP face stays until a brief covers it. Parameter ids come from `params.rs:231-240`, and the telemetry is `node_gain_reduction` (`crates/daw-engine/src/engine.rs:319`), which the UI already reads through `track_gain_reduction_db` (`studio_devices.rs:1055`).

```text
device: press                 code: CMP-1 (proposal; renaming COMP is the owner's call)
job: squeeze loud parts evenly
metaphor: a plate resting on a spring
page 1 press
  c1 cobalt -> 11 threshold -> a horizontal line the plate must reach before the spring takes weight
  c2 amber  -> 12 ratio     -> number of coils; a higher ratio draws fewer, stiffer coils
  c3 bone   -> 13 attack    -> how fast the plate falls when pushed (after-images while falling)
                shift: 14 release -> how fast it springs back
  c4 ember  -> 15 makeup    -> a stack of blocks on the plate, one per 3 dB
page 2 key: shape what the press hears
  c1 cobalt -> 16 key gain -> a weight hanging under the spring
  c2 amber  -> 17 key HPF  -> a sieve in front of the spring; finer mesh = higher cutoff
  c3 bone   -> 18 listen   -> an ear glyph, lit when on
  c4 ember  -> (none)
signal layer: node_gain_reduction pushes the plate down by the real reduction in dB; hover shows "gr -6.2 dB"
idle: when the gain reduction is zero, one coil wobbles 1 px once per bar (every 4 s when stopped)
trigger: no fake trigger; the plate moves only with real gain reduction
physical verb: press - drag the plate down to set the threshold where you let go
bypass look: the plate lifts off the spring, the stage goes faint, sleep glyph in the header
collapsed look: four dots in c1-c4, brightness = value
empty or error look: n/a for a native effect
help lines:
  cobalt: threshold - where the press starts
  amber:  ratio - how hard it pushes back
  bone:   attack - how fast it lands (shift: release)
  ember:  makeup - level added after
joke: at 20:1 the spring flattens into a brick
budget: no physics bodies, no sprites; repaint at 60 fps only while the gain reduction moves by more than 0.1 dB or a control is touched
```

Self-check against the rubric: every parameter has a moving part, the only signal is real telemetry, the job fits in five words, page 2 has one job and the joke sits on a value, not on an action.
