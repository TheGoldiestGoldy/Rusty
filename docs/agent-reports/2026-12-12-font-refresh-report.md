# Font refresh: Dot Matrix pairing with orange phosphor ink (12 Dec 2026)

## 1. What I implemented
- Replaced Archivo, Archivo Expanded, IBM Plex Mono and Courier Prime with Familjen Grotesk (UI and body), Doto (display) and Red Hat Mono (data). All three are OFL. Static instances were cut from the variable fonts because egui 0.33 (ab_glyph) renders only static weights.
- App: `ember_grid.rs` (font loading, `eg_display`, new `eg_heading` phosphor helper, `EG_PHOSPHOR`), `theme.rs` (default text is now orange phosphor), heading call sites in `studio*.rs`, boot detail string.
- Doto is used only at 22 px and up in the app and 26 px and up on the web. Smaller display text uses bold Familjen Grotesk. Doto draws `.` and `,` as plus signs, so the web `@font-face` excludes those code points and the app uses the label face for the logo dot.
- Website `site/style.css` and manual `site/manual/manual.css`: new faces, orange phosphor ink with a tight two-layer `text-shadow`, `overflow: hidden` on boxed readouts, glow disabled under `prefers-reduced-motion`.
- Fonts and OFL texts in `assets/fonts/` and `site/fonts/`; README, `THIRD_PARTY_NOTICES.md`, regenerated `THIRD_PARTY_LICENSES.txt` and `docs/DEPENDENCIES.md`, `docs/EDITORIAL_TYPOGRAPHY.md`, and the repo copy of the rusty-design skill.
- Stacks on PR 142 (sequencer demo) and PR 143 (manual).

## 2. Current state / screenshots
Real egui captures (debug build, xvfb, isolated HOME and audio) and Brave headless renders of site and manual, desktop and phone, were posted in the project thread. Owner reviewed and approved the look.

## 3. Verification
- `cargo fmt --all -- --check`: pass.
- `cargo test -p daw-ui --locked`: 609 passed, 0 failed, 32 ignored.
- `scripts/generate-third-party-notices.py --check`: ran, no output.
- `cargo clippy -p daw-ui --all-targets -- -D warnings`: fails on 9 existing lints in `daw-engine`, files this change does not touch. daw-ui itself was not reached. Not verified.
- Not run: full workspace tests, release build (storage at 38.8 GB of 60 GB, near the 40 GB stop line). No audio or mouse click-through tested.

## 4. Known issues and limitations
- `docs/explainer/` (PDF and HTML) still use the old fonts; not re-rendered.
- User-level skill copies in `~/.claude/skills/rusty-design` and `~/.agents/skills/rusty-design` were not changed.
- Light-chassis panels (drum rack, LNF-1, native devices) keep dark ink; phosphor orange does not apply on light grounds.
- Regenerating notices produced a large `THIRD_PARTY_LICENSES.txt` diff, with trailing whitespace from verbatim licence text.
- Per-glyph bloom in the app is eight faint copies per heading; cost is small but unmeasured.

## 5. What remains
Re-render the explainer; run workspace clippy once the daw-engine lints are fixed elsewhere; hands-on GUI review on the real desktop.

## 6. Git and files
Branch `claude/font-refresh`, one commit, pushed, PR opened and not merged.

## 7. Next agent
Use `eg_heading` for new orange headings, keep Doto at 22 px and up, never put Doto on `.` or `,`.
