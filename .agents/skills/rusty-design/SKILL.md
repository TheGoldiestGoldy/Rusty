---
name: rusty-design
description: Use when designing, building, restyling or reviewing anything a Rusty DAW user sees, including device and plug-in faces, menus, browsers, settings, dialogs, pop-ups, empty or error states, meters, icons, animation and motion, UI copy and names, or when choosing colours, type, metaphors or characters for Rusty, its website or its docs.
---

# Rusty design

Every Rusty screen is a small live drawing of one object. Colour wires each control to the part it moves. The drawing moves only when real state moves, sits on black and costs almost nothing to draw. This is the Teenage Engineering method (play, constraint, live drawings) rebuilt for Rusty's egui app and its Ember/Grid look. Copy the method, never TE's drawings, characters or names.

- **This file:** the rules every Rusty agent applies, in any harness and with any model.
- **`references/te-design-book.md`:** the full source book the owner supplied on 11 December 2026. Read the part you need; the index is at the end.
- **`references/rusty-adaptation.md`:** the egui recipe, the many-of-one pattern, how the book's specs map to Rusty, the registry of shared glyphs and characters, deviations in current code and a worked Rusty device.

## Authority

Highest first. A lower item never overrides a higher one.

1. The owner's explicit instruction for the task, and the assigned brief.
2. The safety rules in `AGENTS.md`. UI code never blocks, locks or allocates on the audio thread, and never draws fabricated state.
3. This skill.
4. Token values and painters in `crates/daw-ui/src/ember_grid.rs` and `theme.rs`. Rusty does not use the book's hex tables, fonts or pixel sizes.
5. The book, for anything this skill does not settle.

The library copy at `~/.agents/skills/rusty-design/` is a convenience. When it differs from the copy in the Rusty checkout you are working in, the checkout's copy wins.

## Where each rule applies

| Surface | Examples | Apply |
| --- | --- | --- |
| Device face | native instruments and effects (LNF-1, PNO-1, SYN-1, FM-1, EQ3, EQ8, COMP, DELAY, FILTER, reverbs, drum rack, sampler, MIDI FX), plug-in wrapper faces, rack macros | All of it: spec card, metaphor, at most four colour-wired controls per page, one small detail, physical verb, rubric |
| Menu or pop-up | library, browsers, settings, context menus, pickers, dialogs, help | Navigation stack, lists, copy, undo or hold, empty states. A metaphor is optional and quiet. |
| Dense editor | arrangement, piano roll, session grid, mixer, automation lanes | The grammar only: honest data, palette roles, motion rules, no fuzz, copy and budget. No four-control cap and no characters in the work area. The detail strip for the current selection is a device-style page. |
| Status and transport | top transport, status line, meters, audio health | Closed glyph set, segment or dot-matrix numerals, meter recipe, status colours |
| Website, docs, explainer | `site/`, PDFs, READMEs | Voice and copy, palette and no fuzz. Motion follows the CSS rules in book 5.6. |

Apply this skill fully to what you create or redesign. Leave screens outside your task alone, and never leave one screen half-converted, for example with lowercase and Title Case mixed. Record deviations you notice in your report instead. Renaming a shipped device or changing a shipped layout is the owner's call.

## Workflow

Do these in order. Steps 1–3 come before any code.

1. Classify the surface with the table above.
2. For a device face, fill in the spec card below. For a menu or pop-up, place it in the stack: mode, page, four controls, shift layer, pop-up. For a dense editor, list each colour and each motion with the state that drives it.
3. Test the metaphor. Each of the four parameters must have a visible part that moves. If one does not, try the next metaphor in the search order.
4. Draw with the Ember/Grid tokens and painters on the 8 px grid, with 4 px half steps. Snap 1 px lines to physical pixels.
5. Wire motion. Input writes state and paint reads state. The touched actor takes its new shape in the same frame; only its brightness flashes.
6. Add at most one small detail that moves with the music, locked to the tempo. It rests whenever nothing plays, and whenever the face is hidden, collapsed or bypassed, or reduced motion is on. On a device face it also rests after 60 s without input.
7. Write copy in lowercase with one-word labels, a number plus unit for values and plain verbs on anything that changes data.
8. Score the screen with the rubric. Put the score and a screenshot of the running compiled app in your agent report.

**Metaphor search order:** the literal machine (tape, spring, press, record, radio) → a toy or game object (paddles, marbles, dice, yo-yo) → a creature whose behaviour matches the process → a landscape or weather → pure geometry moved by physics. Reject any metaphor that leaves a parameter with nothing to move.

## Spec card

Fill this in before drawing a device face, and paste it in the PR or the agent report.

```text
device: <short lowercase noun>     code: <2-3 letters + number, e.g. LNF-1; never OP, PO, EP, TX, TP, OB, CM or KO>
job: <five words>
metaphor: <one object a child knows>
page 1 <name> (control -> param id -> what moves on the stage)
  c1 cobalt -> ... -> ...
  c2 amber  -> ... -> ...
  c3 bone   -> ... -> ...
  c4 ember  -> ... -> ...
shift layer / pages 2-4: <name - job - up to four params each, or "none">
signal layer: <the engine telemetry that drives it, or "none: omitted, not faked">
detail: <the one small thing that moves with the music, or "none">
trigger: <what a note or transient does, in frames>
physical verb: <press, drag, flick, crank, grab, tap or hold, and its effect>
bypass look / collapsed look / empty or error look:
help lines: <four, one per colour>
joke: <one; build it only if the brief or the owner allows>
budget: <physics bodies, sprites, repaint rule>
```

## The sixteen rules

When two rules conflict, the lower number wins. Book Part 2 has the evidence and a test for each.

1. **One job, four controls.** A page has at most four primary controls. A second set of four goes on page 2 or behind the shift layer. *Test:* the job fits in five words.
2. **Colour is a wire.** Control n's colour appears only on what control n moves, its value pop-up and its knob. Colours bind to positions, not meanings. *Test:* hide the labels; you can still tell which control moves which shape.
3. **Every graphic is a live readout.** Each moving part encodes a parameter, a signal or a state. *Test:* name the variable behind every animated element.
4. **One metaphor per module.** Controls become parts of one concrete object. *Test:* describe the screen as a noun a child knows.
5. **Motion explains cause.** Allow only causal motion, and one small detail while the music plays. Nothing moves by itself while Rusty is idle (owner, 28 December 2026). *Test:* stop the transport and let go of the mouse; once the meters have fallen, everything stands still.
6. **Shallow depth, fast return.** Any function is at most two actions away, and the opener is the closer.
7. **Many small tools.** A module that needs an internal mode switch becomes two modules.
8. **Swap the block, keep the rest.** Replacing one device keeps its neighbours' settings.
9. **A physical verb.** Each product area has at least one interaction named by a physical verb, with cartoon physics behind it. "Click" and "select" do not count.
10. **Serious function, silly surface.** Humour lives in names, small details, empty states and hidden toys. It never sits on an action that changes or loses data. *Test:* remove every joke and the screen still reads clearly.
11. **No fuzz.** Use lines, circles, arcs, dots and rectangles with zero or full radius. No gradients for depth, shadows, glass, textures or blur.
12. **Restraint.** Use colour only where it carries meaning, and at most six hues on a screen.
13. **Honest data.** Draw real waveforms, levels, positions and counts. Never show an indeterminate spinner when progress is known, and never animate from a source that does not exist.
14. **Explorers get rewarded.** Each product area gets one hidden thing and each release one small new toy, but a core function never lives only in a hidden place. Propose it in the spec card; build it only within the brief or with the owner's approval.
15. **One grammar.** Every device shares the same frame, control positions, colours, type and transitions. Variation lives in the metaphor.
16. **Lowercase, plain, a little cheeky.** See *Voice and copy*.

## Palette

Values live in `ember_grid.rs`. Use the constants, never new colour literals.

| Role | Token | Use |
| --- | --- | --- |
| ground | `EG_VOID` | stage and display background, true black |
| panels | `EG_CARBON`, `EG_GRAPHITE`, `EG_STEEL` | chrome around stages |
| ink | `EG_BONE` at about 85% | stage lines and primary text. Full strength only for the touched actor and the playhead. |
| dim | `EG_ASH` | secondary text and labels (5.9:1 on black) |
| faint | `EG_SMOKE`, `EG_UNLIT`, `EG_LINE` | guides, unlit segments, off states. Never text: `EG_SMOKE` is 2.5:1. |
| alert | `EG_REC` | recording, clipping and destructive confirmation only |
| live (chrome) | `EG_EMBER` | playing, selected, armed |
| queued (chrome) | `EG_AMBER` | queued, loop, solo |

Device-face controls are bound to position. The owner chose this set on 11 December 2026:

| Control | Token | Value |
| --- | --- | --- |
| c1 | `EG_COBALT` | `Color32::from_rgb(76, 125, 255)`, #4C7DFF, 5.7:1 on black. Also the chrome accent since 13 Dec 2026 (owner): hover and focus rings, list brackets, links. |
| c2 | `EG_AMBER` | existing |
| c3 | `EG_BONE` | existing |
| c4 | `EG_EMBER` | existing |

- `EG_COBALT` is the one exception to the brief rule "no new colours or widget styles". Any other new colour needs the owner.
- Inside a device stage, c1–c4 belong to the controls. The device's power, bypass and record indicators sit outside the stage in chrome colours. `EG_REC` is never a control colour.
- Track and clip colours that the user picks are content, not chrome. Chrome never borrows them.
- Pair each colour with a position. Control n sits in zone n, counted from the left or top-left, on every device.

## Type, lines and shapes

- **Fonts.** Familjen Grotesk (`eg_ui`) for labels; Red Hat Mono (`eg_mono`) for every changing number; `eg_display` for the device name or one hero number, which is Doto (dot matrix) at 26 px and up and bold Familjen Grotesk below that, because Doto's dots blur at small sizes. `eg_dot_matrix` and segment numerals suit tempo, time and counters.
- **Sizes.** At most three per screen. Start from 10 for labels, 12–13 for values, 17 for a title and about 28 for one hero number.
- **Case.** Labels, page names, messages and device names are lowercase. Uppercase is only for device codes (LNF-1, PNO-1) and legends on hardware-style keys. Units use their standard symbols: dB, Hz, kHz, ms, s, %, st and bpm.
- **Strokes.** 1 px for the stage and 2 px for actors, with round caps. No other widths.
- **Fill.** Filled means on, selected or playing; outlined means empty or off.
- **Glow.** `eg_glow_*` goes only on the one bright moving thing: the playhead, a lit LED, a signal trace or the touched actor. Never on static chrome or text.
- **Approved texture.** Gradients, scanlines and hatching exist only as identity marks in the approved Ember/Grid painters. Do not add new ones, and never put them behind content the user has to read.
- **Lit area.** Keep a device stage under about 15% lit pixels. Draw static frames and headers in dim or faint.

## Motion

- egui is immediate mode, which is the book's `draw(state, t)` already. Inputs write state (the project, parameter atomics); paint reads it every frame. Never keep a stored tween that can drift from the real value.
- An actor follows its control in the same frame. Never ease an actor's shape. Use `ctx.animate_value_with_time` only for brightness, pop-up fades, needles and reel speed.
- Repaint only while something moves, through `studio_repaint.rs`: `repaint::motion` while a drag or the signal is moving. A small detail never asks for a frame. It moves only while `repaint::lively` says that the playhead or a meter moves, on the frames these draw anyway. Make no request when the face is hidden, collapsed, bypassed or still.
- Read time from `ui.input(|i| i.time)`, and musical phase from the transport position the engine reports, so loops stay in time. Read meters and telemetry from the existing lock-free snapshots.
- Reduced motion is `ctx.style().animation_time <= 0.0`, as in `studio_views.rs`. Keep causal motion; drop small details, wipes and bounces. A stopped object must also show a stop glyph or label.
- Never flash more than three times a second, and never flash a large area.

| Token | ms | Use |
| --- | --- | --- |
| respond | ≤ 1 frame | input to visible change |
| flash | 80 | touched actor at full strength |
| snap | 120 | pop-up in, toggle flip |
| settle | 220 | needle or value spring |
| hold | 700 | pop-up stays after the last input |
| fade | 160 | pop-up out |
| release | 300 | meter fall; peak holds 1000 |
| scene | ≤ 100 | view or page change: a hard cut, or a 4–6 frame wipe |
| blink | 2 frames every 3–7 s | eyes, while the music plays. The cursor in a text field does not blink |
| detail | 1 beat, 1 bar, or 2–4 s | breathing, bobbing, while the music plays |

Use five motion characters only:

- **mechanical (linear):** reels, playheads and drums
- **stepped (2–8 frames):** sprites, blinks and digit rolls
- **springy:** needles and pop-ups
- **ballistic (gravity and bounce):** anything that falls
- **decay (exponential):** meters and glows

Book Part 5 gives recipes R1–R10 with code, and `references/rusty-adaptation.md` gives the egui version.

## Navigation and menus

- **Stack.** Mode (Arrangement, Session; always visible) → page (at most four per device) → four controls → shift layer → pop-up or browser. Pages are siblings, never parents.
- **Depth.** Any function is at most two actions away. The key or click that opened something closes it, and Esc closes it too.
- **Memory.** Each mode remembers its page and each page its cursor. Controls never move between pages.
- **Drag conventions.** Keep Rusty's existing ones: drag is coarse, Shift + drag is fine and double-click resets. The shift layer therefore never uses Shift; use page 2 or an on-screen shift key.
- **Lists.** One column, 5–7 rows. The selected row is in ink with a c1 bracket and the rest are dim. No row fills or zebra stripes. The row under the cursor auditions live and confirming commits it. Names over 12 characters are truncated, never wrapped.
- **Settings.** One `name …… value` list per page, with values right-aligned in mono and toggles written as `on` / `off`. At most four pages, all in Settings.
- **Destructive actions.** Prefer undo (`studio_history.rs`) with a 2 s `undo` pop-up. Otherwise, hold for 600 ms while an `EG_REC` ring fills. Add no new confirmation dialogs.
- **Help.** The page's hover help gives four lines, one per colour. A first run gets at most one overlay of eight steps.
- **Empty and loading.** An empty module shows a small object or character pose and one line saying what to do. Known progress shows a real bar or count. Unknown progress shows a small moving mark of its own, drawn with `repaint::poll` only while the work runs. Never use a generic spinner, or the detail that moves with the music.

## Voice and copy

| Situation | Write | Not |
| --- | --- | --- |
| value pop-up | `time 340 ms` | `Delay Time: 340.000 Milliseconds` |
| save | `saved to slot 3.` | `Success! Your preset has been saved!` |
| destructive | `hold to erase pattern` | `Are you sure you want to delete?` |
| empty list | `no presets yet. save one with ctrl+s.` | `No items found.` |
| error | `can't record: disk full. free some space first.` | `Error 0x1F: operation failed` |
| new device name | `press CMP-1` | `Stereo Compressor Pro` |

- **Names** are a short playful noun plus a code.
- **Actions** are plain verbs: save, load, record, erase, bounce, undo.
- **Labels** are one word of at most 10 characters.
- **Messages** are one line with no exclamation mark. Errors say what happened, then what to do, with no joke.
- **Themes** may decorate names and art, but the label a user acts on stays plain.

## Rubric

Score each applicable row from 0 to 2. Ship at 83% or more of the applicable points (20/24 for a device face), with no zero on rows 1–4. Dense editors mark rows 4, 5 and 7 as n/a. Book 12.1 describes scores 0 and 1.

| # | Criterion | A 2 means |
| --- | --- | --- |
| 1 | colour wiring | each control colour appears only on what it moves |
| 2 | live readout | every moving part has a named driver |
| 3 | one-frame response | the actor tracks input on the next frame |
| 4 | four controls, one job | at most four primaries, job in five words |
| 5 | metaphor | a concrete object with all four parameters visible on it |
| 6 | shallow navigation | at most two actions everywhere; the opener closes |
| 7 | at rest | nothing moves by itself; one small detail follows the music and yields to input |
| 8 | no fuzz | ruler and compass only |
| 9 | palette | the roles above, at most six hues, colour only with meaning |
| 10 | type and copy | lowercase, one-word labels, units on values |
| 11 | performance | stage paint ≤ 1 ms; no repaint while idle |
| 12 | delight | one joke, never on the critical path |

Before handoff, also test reduced motion, test with labels hidden and measure paint time. The five-second test (book 12.4) needs a person, so list it as owner acceptance, not as passed.

## Red flags

Stop and fix the design if you catch yourself doing one of these:

| You are about to… | Instead |
| --- | --- |
| sprinkle orange and mono on an ordinary egui form | start from the metaphor and its four actors |
| animate a signal layer from a timer or a random source because telemetry is missing | omit the layer and say so in the spec card |
| call `request_repaint()` on every frame unconditionally | repaint only while something moves |
| let a face blink, sway or drift while nothing plays | ask `repaint::lively` first and draw a still pose otherwise |
| ease an actor toward its control value | set it this frame and flash only the brightness |
| put a fifth control on a page or add an "advanced" drawer | use page 2 or the shift layer, or split the device |
| add a new colour, gradient, shadow or blur | use the palette roles; ask the owner for anything new |
| mix Title Case and lowercase on one screen | convert the whole surface or leave it as it is |
| put a joke on erase, delete, overwrite or an error | use plain verbs; jokes go in names and empty states |
| copy a TE drawing, character (the drummers, the lottery drum), product name or page layout, or an Ableton asset | invent Rusty's own object and add it to the registry |
| claim the rubric passed without a screenshot of the running app | capture the compiled app, or mark the screen not verified |

## Legal

Teenage Engineering owns its characters, artwork, marks, product names and layouts; Ableton owns its own. Rusty takes the method and invents its own objects and creatures. Never claim an affiliation, and never put "Teenage Engineering" or a TE product name in the app. Record every new glyph or character in the registry in `references/rusty-adaptation.md`.

## Book index

| Need | Book part |
| --- | --- |
| why people love TE; the ten mechanisms | Part 1 |
| P1–P16 with evidence and tests | Part 2 |
| sixteen products as design decisions | Part 3 |
| OP-1 page anatomy (five layers) and module map | Part 4 |
| motion: time model, timing, easing, recipes R1–R10, code | Part 5 |
| visual language and OLED rules | Part 6 |
| navigation, lists, settings, help, empty states | Part 7 |
| plug-in anatomy, lifecycle states, worked delay, reverb, compressor, filter, crate and toolbox | Part 8 |
| performance budget and cheap tricks | Part 9 |
| voice and naming | Part 10 |
| anti-patterns | Part 11 |
| rubric and checklists | Part 12 |
| sources and confidence notes | end of the book |
