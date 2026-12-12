# Rusty agent report · 12 December 2026 · public progress refresh

> **Status**: Documentation updated against main `1a967bd`. This pass changes presentation and documentation.
>
> **Agent**: Codex, 12 December 2026.

## 1. What changed

- `README.md` records the development history, current workflows and immediate priorities.
- `site/index.html` updates the public timeline and current status. `site/manual/index.html` and `docs/explainer/rusty.html` carry the same two-page supplement for web and PDF.
- `docs/ARCHITECTURE_EXPLAINER.md`, `docs/explainer/README.md` and `docs/ROADMAP.md` link the updated evidence and roadmap.

## 2. Current state

The supplement keeps its existing navigation targets and print page structure. The dated Edition 02 architecture chapters and app captures remain historical. The website update uses its existing layout and assets.

## 3. Verification

`git diff --check` and `node --check site/drums.js` passed. A local HTML check resolved all internal anchors, matched the two supplement sections across both manual sources, counted 51 page sections in each manual, and found one current website milestone.

Local Chromium could not start because its executable was missing. The browser check and PDF render are covered by the repository's Website and manual checks workflow. Rust compilation, desktop audio and hardware were outside this documentation pass.

## 4. Open work

Audio stretch and pitch, Session performance capture, and native PipeWire are tracked as open work. Beta 1 still requires recording-to-export on physical hardware, listening, reliability checks and packaging.

## 5. Next verification

Check the pull request browser and PDF results. After merge, check the Pages deployment and its generated manual PDF.

## 6. Git and files

Prepared on `docs/december-12-progress` against `1a967bd`. The update is intended for one documentation commit. The change contains public project information, with no new captures or private media.

## 7. Handoff

Use the merged requests linked in the README and the release decision when updating public claims. Keep the two manual supplements synchronized and preserve the existing navigation and PDF checks.
