# Rusty agent report: Settings search (launch 01b)

**Agent:** OpenCode / GPT‑6.2 Sol, 3 December 2026

**Branch:** `launch/01b-settings-search`, based on `2c395230` (merged #59)

## 1. What changed

- `studio_settings.rs`, `studio_devices.rs` and `studio_midi_input.rs`: Settings search at the top of the window, F1/Ctrl+/ focus, and navigation to a briefly highlighted control by mouse or Enter. Ctrl+, and F3 retain their existing roles.
- `help_index.rs`, `build.rs` and `studio_settings_search.rs`: embed authored hover text and manual excerpts at build time, then index words off the audio path. Title matches rank ahead of body matches, and one insertion, deletion or substitution can match a word. Settings destinations and shortcut descriptions are a small explicit table.
- `studio_views.rs` and `studio.rs`: removed the standalone Help button and the first-start tutorial. The top-bar hover readout and tooltip preference still work. Old `tutorial-seen` preference files are left untouched.
- Independent QA follow-up: keep PLAY/PAUSE titles paired with their own explanations, omit empty extraction rows, and share the driver's authored choices and the time-signature step explanations between each widget and search. Regression tests check real search results rather than counting source call sites.

The existing dependency graph already included `syn`; the build script now uses its Rust syntax visitor directly. This avoids brittle quote/parenthesis matching and keeps UI help strings next to the widgets. The manual stays in `site/manual/index.html`; its first paragraphs are embedded and the **Open manual** link only runs on click.

## 2. Current state and screenshots

The UI tests simulate shortcut input, a clicked Settings result, its flash and the top bar. A fresh-profile Xvfb run with a private PulseAudio session and X11 key events also opened the main window without a tutorial, focused search via both shortcuts, ranked **Buffer size** first, jumped to its highlighted control, and showed the expected COMP and swing explanations. Local captures: `/tmp/opencode/rusty-01b-{fresh,buffer,jump,sidechain,swing}.png`.

## 3. Verification

| Check | Command or procedure | Result |
| --- | --- | --- |
| Baseline | `main` CI run [47014671961](https://github.com/TheGoldiestGoldy/Rusty/actions/runs/47014671961) | 682 passed, 16 ignored |
| Workspace | `xvfb-run -a cargo +1.97.0 test --workspace --locked` | 689 passed, 0 failed, 17 ignored (one new opt-in timing test) |
| Static checks | `cargo +1.97.0 fmt --all -- --check`; `cargo +1.97.0 clippy --workspace --all-targets --locked -- -D warnings`; `git diff --check`; `python3 scripts/generate-third-party-notices.py --check` | Passed |
| Focused | `cargo +1.97.0 test --locked -p daw-ui settings` | 16 passed, 1 opt-in timing test |
| RT regression (first delivery) | `cargo +1.97.0 test --release --locked -p daw-engine --test rt_no_alloc` | 37 passed; QA follow-up also has no audio-path changes |
| Search timing | `cargo +1.97.0 test --release --locked -p daw-ui search_latency_for_two_thousand_entries -- --ignored --nocapture` | 800 warm lookups over 2,000 rows made by repeating shipped entries: p95 0.150 ms, sampled max 0.213 ms. Excludes initial index construction and UI rendering. |

## 4. Limits and findings

- Search is English-only. Authored text the extractor can resolve and shared metadata are indexed. Runtime-only text and unresolved expressions are not counted as coverage. Settings choices within a group jump to that group when there is no individual target; the Remove Folder result highlights the first remove button, or the folder heading when there are no user folders.
- The heading/paragraph extractor targets the repository manual’s section markup. Headings without paragraphs still get the manual link.
- No engine or project-format edits. No physical listening, Wayland acceptance, install or merge in this pass.
- Found, outside scope: virtual-display smoke reported an audio underrun and an ALSA delay query error; the UI remained responsive. No audio acceptance is inferred.

## 5. Try this

1. Check that the top row of menus has Settings and no Help button.
2. Press F1 and type `buffer`. **Buffer size** comes first; Enter takes you to the highlighted control in Audio.
3. Press Ctrl+/ and search `sidechain`. **SIDECHAIN KEY** explains what drives COMP.
4. Search `swng`. Swing explanations still appear.
5. Launch with a fresh profile. After normal loading, Arrangement opens without a tutorial prompt.

## 6. Git and files

UI and index changes are scoped to `crates/daw-ui`, with a one-line workspace lockfile update and the product documentation changes in `CHANGELOG.md` and `docs/`. Regenerating dependency notices produced no diff.

## 7. Next-agent handoff

01b requires independent re-review and owner desktop acceptance before merge. Neither the 22a Library preview nor the 07A automation worktree was edited. For manual brief 30, use headings followed by their first paragraph in `site/manual/index.html`; Cargo re-embeds the manual when it changes. Brief 30a can feed its authored tour copy through the same Settings search index when the guided tour is ready.
