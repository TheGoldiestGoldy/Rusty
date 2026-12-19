# Rustie Agent Report: 2026-12-19 / 400-D slice 1 - SFZ CC conditions, set_cc and amp/pan

> **Status:** Implemented (slice 1). The full 400-D modulation framework is not done.
> **Workspace:** `/home/johnny/.codex/worktrees/rusty75-400d/Rustie` (branch `launch/400d-sfz-compat`, base `a5939ab8e21d`)
> **Agent and date:** OpenCode SubQ Savant 1.4 Free, 19 December 2026 (Lisbon morning)

## 1. What I implemented

Bounded slice 1 of 400-D: the MIDI-controller foundation. The SFZ parser now
understands the numbered CC families instead of reporting them as unsupported,
and the MULTI-SAMPLER keeps controller state and applies it.

| Area | Exact files | Change | Status |
| --- | --- | --- | --- |
| CC conditions | `crates/daw-core/src/sfz.rs` | `loccN`/`hiccN` for any controller 0-127 become `SfzRegion.cc_conditions` (controller, low, high), merged with the SFZ defaults 0/127. Replaces the CC64-only `locc64`/`hicc64` fields. | Working |
| CC defaults | `crates/daw-core/src/sfz.rs` | `set_ccN` is instrument-wide wherever it appears and is kept in `SfzInstrument::set_cc` (last value wins). | Working |
| CC modulation | `crates/daw-core/src/sfz.rs` | `amplitude_onccN`/`pan_onccN` become `SfzRegion.amplitude_oncc`/`pan_oncc`, clamped to the documented -100..100 range. | Working |
| Family support | `crates/daw-core/src/sfz.rs` | `is_supported_opcode` covers the exact list plus the numbered families; a family name with an invalid controller number stays unsupported and is reported. The never-set `approximate` flag and its warning were removed. | Working |
| Controller state | `crates/daw-engine/src/multisample.rs` | Fixed `[u8; 128]` state seeded from `set_ccN`; CC7/CC11 keep the previous unity defaults and CC10 stays centred when the file does not set them. `reset` restores the state, and the pedal state, volume and expression follow it. | Working |
| Condition gating | `crates/daw-engine/src/multisample.rs` | `region_matches` checks every `loccN`/`hiccN` range at note-on. | Working |
| Amp/pan | `crates/daw-engine/src/multisample.rs` | Per block: amplitude sources multiply (`controller/127 * percent/100`, sfizz's multiplicative amplitude target) and pan sources add to the region pan then clamp (sfizz's additive pan target). Unmodulated zones keep the precomputed gains. | Working |
| Preview filter | `crates/daw-engine/src/preview_render.rs` | Keeps the old intent (skip regions that cannot play at the default articulation) with the general conditions and `set_ccN` defaults. | Working |
| Static catalogue scan | `tools/content/rusty_catalogue.py` | Mirrors the numbered families so the catalogue does not report them as unsupported. | Working |

No project schema, saved file, dependency, content pack or sample changed:
`set_ccN` is re-read from the SFZ at load time.

## 2. Current state and real evidence

No UI changed, so there is no screenshot. Observable evidence from the rebuilt
checker (`rusty-sfz-check` at `9798f20`) on the installed Karoryfer Pastabass
`combo_platter.sfz`:

```
regions      640
samples      256 (rates {44100})
missing      0
memory       136.3 MB decoded
unsupported  none
FAILED: the test phrase was silent
```

That is the honest mapped result: every region is gated by `locc91=1`/`locc92=1`
and scaled by `amplitude_oncc91/92`, and neither the phrase nor a `set_ccN`
brings those controllers above 0. Before this change Rusty ignored the gate and
played the patch.

## 3. Verification

| Check | Exact command or procedure | Observed result |
| --- | --- | --- |
| Rust format | `rusty-cargo +1.97.0 fmt --all -- --check` | Passed |
| Rust tests | `RUST_MIN_STACK=16777216 xvfb-run -a rusty-cargo +1.97.0 test --workspace --locked` | 1903 passed / 0 failed across 39 test binaries (ignored opt-in tests excluded) |
| Clippy | `rusty-cargo +1.97.0 clippy --workspace --all-targets --locked -- -D warnings` | Passed |
| Release rt guard | `rusty-cargo +1.97.0 test -p daw-engine --release --locked --test rt_no_alloc` | 79 passed / 0 failed / 1 ignored |
| Scripts | `python3 -m unittest discover -s scripts/tests` | 25 passed |
| Content tools | `python3 -I -m unittest discover -s tools/content -p 'test_*.py'` | 33 passed |
| Licence | `python3 scripts/check-license-compliance.py` | Passed |
| Notices | `python3 scripts/generate-third-party-notices.py --check` | Passed |
| Diff hygiene | `git diff --check` | Clean |
| Checker rerun | `run_sfz_checks.py` over the 379-patch catalogue with the same phrase | 371 ok / 8 failed (was 374/5) |
| Acceptance | `rusty_acceptance.py --check` | `acceptance matches` |
| Catalogue | `rusty_catalogue.py --lock ... --check` | `catalogue matches` |
| App launch/UI | not changed by this slice | Not tested |
| Audio output (real device) | no access to a live DAW or devices this session | Not tested |

Focused tests added and passing: parser `cc_conditions_cover_every_controller`,
`set_cc_and_amplitude_pan_modulation`; engine
`cc_conditions_gate_regions_by_controller`,
`set_cc_gives_controllers_their_starting_value`,
`amplitude_and_pan_follow_controllers`;
`rt_no_alloc::multisampler_cc_conditions_and_modulation_are_allocation_free`.

## 4. Known issues and limitations

- This is opcode support, not audible fidelity. Nobody listened to any patch;
  non-silence is not quality.
- No patch was recovered. Acceptance moved from 290 candidate / 61 needs_review /
  28 rejected to 290 / 58 / 31. The only patches whose entire unsupported list was
  this family (`combo_platter`, `spaghetti_combo`) are controller-gated and now
  correctly render silent with the fixed phrase; `Ixox Flute` likewise.
- The checker phrase was deliberately not changed. It sends only the sustain
  pedal, so any CC-gated patch is silent unless the SFZ initialises the
  controller with `set_ccN`. Changing the phrase would change the fixed audition
  basis for every patch and is an owner/Codex decision, not part of this slice.
- Amplitude CC semantics follow sfizz (sources multiply; a controller at 0
  silences the zone). ARIA's closed implementation could not be checked.
  `*_curveccN`, `*_smoothccN`, `*_stepccN` and every other modulation target
  remain unsupported and reported.
- CC modulation is applied at block boundaries without smoothing, so a large CC
  jump can step the gain/pan.
- Only `amplitude_onccN`/`pan_onccN` are implemented; LFO, velocity curves,
  filters, envelopes, EQ and the rest of the 400-D ranking remain.

## 5. What remains: next priorities

1. **P0 - decide the checker phrase policy.** Either accept that controller-gated
   patches stay out of the candidate pool, or extend the phrase (with a full
   rerun and a documented basis) to engage the controllers a patch references.
   This changes qualification and needs the owner/Codex decision.
2. **P1 - slice 2, region `delay`** (`multisample.rs`), independent and small.
3. **P1 - slice 3, named velocity curves** (`<curve>`, `vNNN`, `curve_index`)
   reusing the existing `amp_velcurve` path; 33 patches touch them.
4. **P2 - LFO framework** on top of this CC state (53 patches), then filter and
   filter envelope with `sampler.rs` reuse.

## 6. Git state and deliverables

- Branch and HEAD: `launch/400d-sfz-compat`; implementation `9798f20`,
  evidence/docs `42c23bd`, report commit after the gates.
- Committed: Yes. Pushed: Yes (branch).
- Changed files: `crates/daw-core/src/sfz.rs`,
  `crates/daw-engine/src/multisample.rs`,
  `crates/daw-engine/src/preview_render.rs`,
  `crates/daw-engine/tests/rt_no_alloc.rs`, `tools/content/rusty_catalogue.py`,
  `docs/catalogue/recorded-catalogue-v1.json`,
  `docs/catalogue/recorded-acceptance-v1.json`,
  `docs/catalogue/sfz-check-evidence.json`, `docs/catalogue/RECORDED_EXPANSION.md`,
  `docs/RECORDED_CATALOGUE_AUDIT.md`, `docs/SFZ_COMPATIBILITY.md`, `CHANGELOG.md`,
  this report.
- Secret/privacy checks: the evidence scrubs the content root to `<content>`;
  no host paths or profiles are added.

## 7. Next-agent handoff

Read the 400-D handoff entries for this session and the catalogue HANDOFF. The
checker revision in the evidence is `9798f20`; rerun with the shared wrapper if
the parser changes again. Do not claim any patch audible without a listening pass.
