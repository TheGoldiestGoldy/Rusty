# Launch 350 continuation · 13 December 2026

Writer: OpenCode (SubQ Savant 1.4). Worktree `/home/johnny/.codex/worktrees/350-drum-pads/Rustie`,
branch `launch/350-drum-pads`, draft PR #141. Base on pickup `e6677e3`; origin/main `4b0a65c`.

## 1. What I implemented

- **Integration merge `f24bb78`** with origin/main `4b0a65c` (which already includes merged
  #142). The 350 Drum Rack saved shape moved from the provisional schema 17 to **schema 19**
  because main now owns 17 (warp map) and 18 (Beats mode): `crates/daw-core/src/migrate.rs`
  (`CURRENT_SCHEMA_VERSION = 19`, `v18_to_v19` identity), regenerated
  `v19-current.slate.json` and `schema-v19-keys.txt`, and `docs/PROJECT_FORMAT.md`.
  `crates/daw-engine/src/engine.rs`, `graph.rs` and `session/clock_update.rs` now combine this
  branch's optional scene `launch` (meter-only updates) with main's external-clock generation,
  arrangement-seek revision, sequencer swap and validity checks. Main's new `MidiNote`
  literals gained `step: Default::default()` in `crates/daw-ui/src/studio_steps.rs` and
  `crates/daw-engine/tests/rt_no_alloc.rs`.
- **Slice 5 finished** (`ebbd853`): `crates/daw-ui/src/studio_steps.rs` ends a step-paint
  stroke on Escape or pointer loss as well as release, keeping one undo step.
  Test `cancel_or_losing_the_pointer_ends_the_paint_stroke`.
- **Layout and scope** (`e3eb0ac`, `7ccab38`): the pads and sound view stack
  below 700 px without shrinking pad targets (`pad_editor_sits_beside_wide_and_below_narrow`,
  mutation-checked), and the live `OUT · SCOPE` master waveform now sits in the DRUM RACK
  header, never in the STEP grid.
- **Slice 6 delivered** (`2c4b175`): in `crates/daw-ui/src/studio_drum_rack.rs`, a focusable
  pad grid with the lower-left 3x3 audition map (numeric keypad and QWERTY), printed key
  caps, Tab/Enter activation of the other seven pads, a focus ring, and text-field key
  priority. `crates/daw-ui/src/studio.rs` suppresses the conflicting global letters (S split,
  Q snap, Z zoom) while the grid owns focus. Test
  `audition_map_plays_pads_and_text_input_keeps_keys`.

## 2. Current state / screenshots

Functional changes only; no screenshot captured. The pad grid, focus ring and key caps are
drawn in the native DRUM RACK device face. Draft PR: https://github.com/TheGoldiestGoldy/Rusty/pull/141

## 3. Verification

All on the merged tree at head `2c4b175` unless noted:

- `fmt --all -- --check` and `git diff --check`: clean.
- `xvfb-run ... cargo test --workspace --locked`: 34 targets, 903 passed, 0 failed. The only
  abort was the known local debug stack overflow in
  `automation_gesture_tests::recorded_gesture_plays_and_exports_identically`; it passes with
  `RUST_MIN_STACK=33554432` (CI passes it normally).
- `cargo clippy --workspace --all-targets --locked -- -D warnings`: clean.
- `cargo test -p daw-engine --release --locked --test rt_no_alloc`: 75 passed, 1 ignored.
- `python3 -m unittest discover -s scripts/tests`: 25 passed.
- `scripts/check-license-compliance.py` and `scripts/generate-third-party-notices.py --check`: passed.
- Storage 39.82 GB / 60 GB before and after the gates; no forced cleanup.

No physical audition, listening or owner acceptance was possible here.

## 4. Known issues and honest limitations

- Four additional kits are not added. The alpha.v2 recipe settings exist in the website kit
  README, but native factory kits are in-memory synthesized `DrumKitTone` voices with no
  embedded-WAV path. Porting the creator's character to native synthesis or approving an
  embedded-asset representation is a design/content decision, and the kits need owner listening.
- No independent exact-head review and no CI run on the final head.
- The shared `rusty-cargo` target served a stale `daw-core` rlib to one `daw-ui` test build;
  touching `crates/daw-core/src/lib.rs` forced the correct rebuild. Not a source defect, but a
  hazard to remember.

## 5. What remains and next priorities

1. Owner/authorized CI and independent review of PR #141 at the final head.
2. Responsive stacking of pads and sound view.
3. Four-kit representation decision, then generation, provenance record and audition.
4. Owner checks 3-5 and the brief's five added acceptance rows.

## 6. Git and files

Branch `launch/350-drum-pads` pushed to origin: `f24bb78` (merge), `ebbd853` (slice 5),
`2c4b175` (slice 6), `6194c48` (first report), `e3eb0ac` (narrow layout), `7ccab38`
(rack header scope), plus this report update. PR #141 remains a draft and is not merged or installed.
No other worktree or branch was changed.

## 7. Instructions for the next agent

Read the live 350 handoff. Do not redo slices 5-6 unless review finds a defect. Reconcile any
further origin/main movement by merging again and keeping both migration steps. Check the
shared-target stale-artifact symptom before trusting a contradictory compile error. Obtain
independent review before merge, and leave listening rows PENDING.
