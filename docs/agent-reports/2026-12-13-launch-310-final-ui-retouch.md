# Rusty Agent Report: 2026-12-13 / Launch 310, final UI retouch (part 1)

> **Status:** Implemented (part 1 of the retouch). Owner acceptance of the look is pending.
> **Workspace:** worktree `~/.codex/worktrees/brief310/Rustie`, branch `claude/project-thread-voq4et`, base `origin/main` `e73baf4`.
> **Agent and date:** Claude (Opus), 13 December 2026 UTC.

## 0. Scope check

The 310 card in the final pack was an acceptance sweep of eight legacy rows and did not cover a UI retouch. Owner direction (13 Dec, 03:54Z) made 310 the final retouch of all UI. I appended a binding amendment to the card (`final-optimized-manual-launch-2026-12-10/agents/310-…md`, section "Amendment 2026-12-13"): ten surface groups, slices R1–R4, standing design rules (black, no grey panels, stronger borders, glow inside its box, knobs with wheel, Doto ≥ 26 px, Familjen Grotesk, Red Hat Mono, cobalt accent). The original acceptance rows stay in force and are not lowered; they are not recorded in this pass (see section 5).

## 1. What I implemented

| Area | Files | Change | Status |
| --- | --- | --- | --- |
| Tokens | `ember_grid.rs` | `EG_LINE` 35→40, `EG_LINE2` 54→66 grey (stronger borders); `EG_COBALT_LO` tint; cobalt documented as the chrome accent; `EG_STEEL` removed (unused); Doto threshold 22→26 px; `eg_shade` opaque tint helper | Working |
| Theme | `theme.rs` | Buttons/combos black (`weak_bg_fill` = carbon), hover = cobalt ring on cobalt-tinted glass, open combo = cobalt ring, links cobalt, slider rail kept visible | Working |
| Keys | `ember_grid.rs` `eg_key` | Black glass, stronger edge, cobalt hover, lit toggles glow from inside (ember-lo fill, ember rim), Play bloom moved inside the key, paint clipped to the key; LED bloom 7.5→5 px | Working, test |
| Knobs | `ember_grid.rs` `eg_knob`, `eg_knob_wired`, `eg_knob_bipolar`, `eg_knob_input` | Mouse wheel 2%/notch, Shift 0.5%, the wheel over a knob does not scroll the panel; Shift-drag fine; cobalt ticks and ring under the pointer; glow clipped inside the knob; colour parameter; bipolar arc for pan | Working, tests |
| Colour wiring | `eg_control_color`, `eg_next_control_color`; `studio_devices.rs`, `studio_beat_fx.rs`, `studio_drum_rack.rs`, `studio_midi_fx_editor.rs`, `studio_spatial_devices.rs`, `studio_native_devices.rs`, `studio_lnf1.rs`, `studio_device_racks.rs` | Device-face knobs take c1 cobalt, c2 amber, c3 bone, c4 ember by position (design deviation 1 fixed) | Working, test |
| Sliders → knobs | `studio_views.rs` (track header vol/pan), `studio_instruments.rs` (5 tone CCs), `studio_rack_editor.rs` (chain level/pan), `studio_device_racks.rs` (chain selector), `studio_clip_tools.rs` (slice sensitivity), `studio_piano_tools.rs` (strength, swing, spread, curve, gate) | New `eg_param_knob` / `eg_param_knob_u8`: knob, one-word label, mono value in a 56 px column; double-click resets | Working |
| No grey panels | `studio_browser.rs`, `studio_automation.rs`, `studio_track_management.rs`, `studio_midi_fx_editor.rs`, `studio_instruments.rs`, `studio_native_devices.rs`, `studio_views.rs` | Graphite fills replaced by black or tinted glass; library tiles lit ember when selected, cobalt on hover; clip bodies tinted by their colour with a hairline edge | Working |
| Track palette | `eg_track_color` | Near-duplicate bone replaced by cobalt (more colour) | Working |
| Alignment | `studio_views.rs` | Output meter legend `out · peak` (was clipped at the window edge) | Working |

## 2. Screenshots

Before and after captures of the compiled app (same clicks, private Xvfb, disposable HOME, showcase project) are posted in the project thread. Local copies: scratchpad `before/` and `after/` folders of this session.

## 3. Verification

See the PR body for the exact-head results. Focused: `ember_grid_tests` 13 passed, including four new regressions (wheel turns a knob without scrolling, Shift is fine, glow stays inside knob and key, Doto from 26 px, colour wiring by position).

## 4. Known issues and limitations

- Session header volume, mixer faders, the seek and zoom bars, piano velocity, factory preview volume and stepped plug-in parameters remain sliders: they are faders or sit in rows too short for a knob.
- The bottom panel's default height clips device faces (drum rack, SYN-1); unchanged, the split is user-resizable.
- Drum rack and step sequencer layout belong to 350 (PR #141) and were left alone apart from knob colours.
- Rubric not scored by a person; the five-second test is an owner row.

## 5. What remains

- Acceptance rows 01, 01a, 01b, 02, 06, 09, 14, 22a from sections 0–8 of the card: PENDING.
- Retouch part 2: session header, mixer strip layout and fader caps, device-face default heights, Title Case and uppercase copy conversion per surface.

## 6. Git

Branch `claude/project-thread-voq4et`; PR and merge recorded in the thread.
