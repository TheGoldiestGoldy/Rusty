# Rusty Agent Report: 19 December 2026 / UX19-04 chord dictionary and voicing engine

> **Status:** Implemented and tested locally; draft PR open, independent review/CI/merge/installation/owner acceptance not yet done. This is a pure `daw-core` library change: no UI, audio, engine, schema or live-app work.
> **Workspace:** isolated worktree `/home/johnny/.codex/worktrees/ux19-04/Rustie` on branch `codex/ux19-04`
> **Agent and date:** OpenCode writer (opencode-go, model deepseek-v4.1-flash), 19 December 2026 (Lisbon = UTC)

## 1. What I implemented

| Area | Exact files | Change | Status |
| --- | --- | --- | --- |
| Local chord dictionary and voicing engine | `crates/daw-core/src/chord_dictionary.rs` (new) | Pure, deterministic, UI/audio-free module with typed musical-order `ChordSpec`: root spelling (`Root`, 12 root pitch classes, sharp/flat aliases, 17 catalog spellings), 15 `ChordQuality` families (major, minor, diminished, augmented, sus2, sus4, power, major/minor 6, dominant/major/minor/minor-major/half-diminished/diminished 7), extensions 9/11/13 with implied seventh and exact included lower degrees, `AddedTone` add9/add11/add13 distinct from extensions, `Alteration` ♭5/♯5/♭9/♯9/♯11/♭13, omissions, close/open/spread/manual voicings, inversions, explicit chord-tone and non-chord slash bass, register/octave, range-suggested `OctaveAdjustment`, actionable `ChordConflict` validation, `RecipeId`, `SpelledNote`/`SpelledPitchClass`/`Letter`/`Accidental`/`Interval`/`PitchClassSet`, `ChordResolution`, `ManualVoicing` editor (add/remove/octave/spelling edits), bounded deterministic 765-entry `ChordCatalog` with search/lookup/recognition, and `parse_symbol` round-trip parser with unsupported-symbol errors. | Working; 14 integration tests + 3 unit tests + doctest |
| Core module registration | `crates/daw-core/src/lib.rs` | Minimal one-line addition `pub mod chord_dictionary;` next to `beat_fx`; no reserved `note_tools.rs`/`model.rs` edits. | Working |
| Dedicated acceptance/regression tests | `crates/daw-core/tests/chord_dictionary.rs` (new) | 14 tests covering all seven brief examples, independent interval/spelling table for all 15 qualities, exact extension/addition/alteration/omission degrees, every root spelling and every legal inversion, enharmonic roots, alternates, boundary octaves/no clipping/octave suggestions, manual custom/named voicings and conflicts, deterministic ordering/search/recognition, catalog timing, parser round-trip and unsupported symbols, scale independence, legacy nine-shape comparison, custom JSON round-trip. | Working |
| Report | `docs/agent-reports/2026-12-19-launch-ux19-04-chord-dictionary.md` | This report. | Written |

### Shared interface and fixture location for UX19-05–07

- Pure engine entry points in `daw_core::chord_dictionary`: `ChordSpec` / `resolve(&spec) -> ChordResolution`, `resolve_manual(&ManualVoicing)`, `ChordCatalog::builtin()` (build once and retain; `search`, `search_limited`, `lookup_exact`, `find_by_id`, `recognize_pitches`), `parse_symbol(&str) -> Result<ChordSpec, SymbolError>`, and `ManualVoicing` edit methods.
- `ChordResolution` returns `recipe_id: RecipeId`, `name: Option<String>` (`None` for unnamed custom voicings), `description`, `aliases`, `spelled_notes: Vec<SpelledNote>`, `pitch_classes: PitchClassSet`, `intervals: Vec<Interval>`, `bass`, `pitches: Vec<u8>`, `validation: ValidationResult`, `suggestion: Option<OctaveAdjustment>`, `custom: bool`. `notes_in_scale`/`all_in_scale` report scale membership without altering identity or pitches.
- Shared examples and fixtures live in `crates/daw-core/tests/chord_dictionary.rs` (`acceptance_examples_match_brief`, `every_quality_matches_independent_interval_and_spelling_table`, `extensions_additions_and_alterations_have_exact_degrees`, `boundary_octaves_offer_adjustments_and_never_clip`, `manual_editor_builds_custom_and_named_voicings_with_validation`, `symbols_parse_round_trip_and_unsupported_symbols_are_rejected`) and the module rustdoc examples in `crates/daw-core/src/chord_dictionary.rs`.
- Review challenge: two recipes with the same sound retain requested name/spelling/ID — tested `C♯` vs `D♭` major/minor seventh (`C♯4 E♯4 G♯4` vs `D♭4 F4 A♭4`), `C6` vs `Am7` recognition candidates, `C7add9` vs `C9`, `C9(no7)` vs `Cadd9`; an uncommon 12-tone manual cluster and sparse voicing build without preset and resolve with custom description/`name: None`, while `recognize_pitches` returns empty when not an exact bounded catalog match.
- Brief examples observed: C4 major inv1 → E4 G4 C5 / `64 67 72`; Cm9 on C3 → C3 E♭3 G3 B♭3 D4 / `48 51 55 58 62`; Cadd9 lacks B♭ while C9 includes B♭4; Csus2 replaces E with D while Cadd9 keeps E4 and D5; C/E → `64 67 72` bass E4, D/F♯ → `66 69 74` bass F♯4, C/D → `50 60 64 67` bass D3; C7♭9 has D♭5, Cmaj7♯11 has F♯5; custom `[36,48,55,63,74]` → C2 C3 G3 E♭4 D5, exact order/both C octaves survive serde round-trip.

## 2. Current state and real screenshots

Non-UI work: no user-visible screen or app launch was needed or performed; therefore no screenshots exist. Observable outputs are the local gate logs and catalog timing in `/home/johnny/Desktop/Rustie-launch-plan/final-optimized-manual-launch-2026-12-10/master-plan-75-2026-12-19/ux19-04/evidence/` (`pickup.log`, `core-tests.log`, `test10.log`, `catalog-timing.log`, `gate-*.log`, `gates-driver.log`, `final-gates-driver.log`, `storage-before-final-gates.log`, `storage-after-final-gates.log`, `gate-summary.txt`).

## 3. Verification

| Check | Exact command or procedure | Observed result |
| --- | --- | --- |
| Rust format | `420-cargo +1.97.0 fmt --all -- --check` | Passed (exit 0, 2026-12-19T18:21:01Z–18:22:01Z) |
| Strict Clippy | `420-cargo +1.97.0 clippy --workspace --all-targets --locked -- -D warnings` | Passed (exit 0) |
| Workspace tests | `xvfb-run -a -e "$OUT/xvfb-errors.log" 420-cargo +1.97.0 test --workspace --locked` with private XDG, private null ALSA (`pcm.!default { type null }`, `ctl.!default { type null }`, `seq.default { type hw }`), private no-Pulse/JACK, `RUST_MIN_STACK=16777216` | **1954 passed / 0 failed / 52 ignored** across 40 test result lines (baseline 1936 passed / 52 ignored before this PR; +18 = 14 integration + 3 unit + 1 doctest). Core: 256 unit passed, 14 `chord_dictionary` integration passed, 2 dynamics passed, 29 project fixtures passed / 1 ignored, 1 doctest passed. `daw-ui` suite 903 passed / 35 ignored. |
| Dedicated focused tests | `420-cargo +1.97.0 test --locked -p daw-core --test chord_dictionary -- --nocapture` | 14 passed / 0 failed |
| Catalog timing (debug profile) | `catalog_is_bounded_deterministic_searchable_and_recognizes_only_matches` | entries=765; cold catalog build `15.447882ms`; 10,000 `lookup_exact` `3.338585ms`; 2,000 `search` `990.289969ms` (final `catalog-timing.log`; bounded ≤2048 entries, no rebuild per lookup/search) |
| Legacy nine-shape comparison | `legacy_nine_shapes_stamp_and_names_are_preserved_and_compared` | All nine `ChordKind` shapes match our root-position/inversion pitches at C and selected roots; legacy `chord_name` strings match; legacy high-root shifting remains untouched while dictionary returns invalid + valid octave suggestion instead of clipping. |
| Scripts / licence / notices / diff | `python3 -m unittest discover -s scripts/tests -v`; `python3 scripts/check-license-compliance.py`; `python3 scripts/generate-third-party-notices.py --check`; `git diff --check` | 25 script tests OK; compliance passed; notices check exit 0; diff check exit 0 |
| Storage guard | `python3 /home/johnny/Desktop/Rustie-launch-plan/storage-guard.py --check` | Before final gates 46.75 GB / 60 GB; after final gates 46.64 GB / 60 GB (growth bounded, no cleanup, hard stop respected; target shared locked) |
| App launch / physical audio / listening / GUI | Not performed; pure core, no UI/audio changes | Not applicable / not tested |
| Independent review / hosted CI / merge / install | Not performed by writer; supervisor to commission sole read-only reviewer | Pending |

No real-time allocation, engine, plugin-host, project schema, `note_tools.rs`, `model.rs`, audio-device or UI code was changed; `rt_no_alloc` and engine/UI release requirements were not applicable beyond workspace suite coverage.

## 4. Known issues and limitations

- No chord panel, audition, drag/insertion, scale badges or next-chord suggestions: owned by UX19-05/06/07 and not implemented here.
- `ChordCatalog::search` is linear over the bounded 765 entries; debug-profile measurement is about 0.5 ms per search. Callers must retain one catalog; search does not rebuild, but it is not an indexed index for per-keystroke latency work in UI.
- Unnamed manual custom voicings return `name: None` with custom description; recognition is exact pitch-class matching against the bounded catalog and returns multiple enharmonic/shared-set candidates or empty, never a forced name.
- Theoretical spellings with double accidentals are supported (e.g., Cdim7 B𝄫4), but roots outside single accidental/12-root aliases are not part of the built-in catalog; on-demand root construction accepts `Letter` + `Accidental`.
- Slash bass equal to the root pitch class is rejected as redundant even when enharmonically spelled differently (e.g., F/E♯); non-chord slash bass is placed in the highest octave strictly below the root's close voicing, not an arbitrary manual octave (use manual voicing for exact bass octave).
- Legacy `chord_stamp` high-register octave-shift behavior is preserved unchanged; the dictionary intentionally does not reproduce clipping and returns `VoicingOutOfRange` + `OctaveAdjustment` instead.
- Catalog search normalizes case; ambiguous legacy aliases that would collide (`CM7` vs `Cm7`) are not emitted. Full names/symbols remain searchable.
- Independent review, hosted CI, merge, installation and owner acceptance remain open; no approval is claimed.

**Found, not fixed:** none outside scope; legacy `chord_stamp` high-root shifting behavior observed and intentionally preserved.

## 5. What remains: next priorities

1. **P0 (supervisor):** commission one fresh independent read-only reviewer on draft PR #210/tested head; resolve any findings, recheck gates/CI on the same PR without launching a concurrent reviewer or self-approving.
2. **P1 (after 04 accepted):** UX19-05 panel consumes `ChordSpec`/`resolve`/`ManualVoicing`/`parse_symbol` and holds one `ChordCatalog`; use shared fixtures for preview/insertion parity and undo ownership.
3. **P1:** UX19-06 scale awareness uses `notes_in_scale`/`all_in_scale` without rewriting requested identity; UX19-07 continuations use resolved catalog/spec search and reasons; keep dictionary pure and free of UI/audio side effects.
4. **P2:** if panel typing needs faster search, add a caller-owned bounded index over the existing catalog entries rather than rebuilding or enumerating subsets; never weaken validation/range/spelling guarantees.

## 6. Git state and deliverables

- Branch and HEAD at tested source commit: `codex/ux19-04`, commit `b05b4912f3d13293e155417fb9bf4ec6810b200b`, tree `04f74cd2d59cf05a783e1d89671931048d261f89`; base `a25ab6548b3c31e1e625335c1f4ef97d5af6ac6f`; pushed to `origin/codex/ux19-04`; draft PR https://github.com/TheGoldiestGoldy/Rusty/pull/210 (report commit follows as docs-only on the same branch).
- Committed: yes (source/tests); pushed: yes; merged/installed/published: no.
- Changed files: new `crates/daw-core/src/chord_dictionary.rs`, new `crates/daw-core/tests/chord_dictionary.rs`, modified `crates/daw-core/src/lib.rs` (+1 line), new `docs/agent-reports/2026-12-19-launch-ux19-04-chord-dictionary.md`. No `AGENTS.md`, changelog, chart, profile, personal media, live app or other writer files changed.
- Evidence artifacts: `/home/johnny/Desktop/Rustie-launch-plan/final-optimized-manual-launch-2026-12-10/master-plan-75-2026-12-19/ux19-04/evidence/` and handoff `.../ux19-04/HANDOFF.md`; selected card `ux19-composition/04-dictionary.md` updated.
- Secret/privacy checks: only source, generated private temp env under `/tmp/opencode/ux19-04/env`, and plan evidence/prose touched; no credentials, personal projects, normal user profile or audio configuration changed.
- Chart check at pickup: `/home/johnny/Desktop/Rustie-launch-plan/progress-chart/publish.py check` reported known drift on `420-qualify-clock-sync-link-and-mpe.md`, `owner-sequence-2026-12-18/05-chains.md` (UX18-05), and `400-D-sfz-compatibility-handoff.md`; reported, no chart edits made.

## 7. Next-agent handoff

Read `crates/daw-core/src/chord_dictionary.rs` rustdoc + `crates/daw-core/tests/chord_dictionary.rs`, then this PR's checks. Supervisor should commission the independent read-only reviewer on the tested head; writer handoff state is in `.../ux19-04/HANDOFF.md` and the selected card. Do not edit reserved `note_tools.rs`/`model.rs`/UI files, do not merge/install, and do not claim review or physical acceptance. If a repair is needed, add focused regressions in `crates/daw-core/tests/chord_dictionary.rs`, keep the bounded catalog and zero-clipping/no-substitution contracts, rerun the scoped and final gates via the shared `420-cargo` wrapper, and refresh the exact-head handoff.
