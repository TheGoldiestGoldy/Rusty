# Rusty agent report · 26 December 2026 · CI tooling

> **Status:** Implemented and locally checked. Hosted checks and review are tracked on the draft PR.
> **Workspace:** `codex/ci-tooling` from `0dd20617abb862127a1f5b8c6571bdfb5ef422bd`
> **Agent and date:** Codex · 26 December 2026 UTC

## 1. What changed

| Area | Files | Change |
| --- | --- | --- |
| Workflow revisions | `.github/workflows/`, `scripts/check-action-pins.rb` | Resolved the existing action tags to their upstream commits. The required Rust check rejects floating action and reusable-workflow references. Docker actions require a digest. |
| Workflow lint | `.github/workflows/ci.yml`, `.github/actionlint.yaml` | The Rust check runs actionlint 1.7.12 from a checksum-verified release archive. The existing disabled API scan has one file-specific exception for its constant-false job. |
| Maintenance and concurrency | `.github/dependabot.yml`, `.github/workflows/{ci,devskim,site-checks}.yml` | Weekly GitHub Actions updates group minor and patch versions. New Rust, DevSkim and website check runs supersede older runs of the same workflow for the same PR. Main pushes, scheduled scans and manual Rust checks each have their own concurrency group. Website checks keep their path filter. |
| Website accessibility | `.github/workflows/site-checks.yml`, `scripts/site-checks/`, `scripts/test-site-accessibility.py` | Playwright and axe-core 4.14.1 scan the homepage and manual at mobile and desktop widths. The axe dependency is test-only and locked by version and integrity. |
| Browser fixes | `site/fx.js`, `site/manual/index.html`, `site/manual/manual.css`, `CHANGELOG.md` | Effect power buttons expose both printed states in a stable accessible name. Manual chapter numbers use the higher-contrast ash token. Wide command examples and the keyboard table can receive keyboard focus for scrolling. |

## 2. Observed behavior

On Chromium 157, axe reported zero new violations on each page at 1280 × 900 and 390 × 844. It reported nine known drum-pad name mismatches at each homepage viewport and none in the manual. The same check before the accessibility fixes failed with 40 unbaselined findings across those four combinations.

The browser fixture constructs its URL from the bound loopback socket and the assigned ephemeral port. The DevSkim alert on the original URL literal prompted that change.

## 3. Verification

| Check | Result |
| --- | --- |
| `git diff --check` | Passed. |
| CI lint step and `ruby scripts/check-action-pins.rb` | Passed. A fixture accepted pinned actions, a local action, a Docker digest and a pinned reusable workflow. Floating tags failed. |
| `python3 -m unittest discover -s scripts/tests` | 91 passed. |
| `python3 scripts/check-source-layout.py` and `python3 scripts/check-license-compliance.py` | Passed. |
| `node scripts/test-site-fx.mjs`, `python scripts/test-site-effects.py` and `python scripts/test-site-mobile.py` | Passed. |
| `npm ci` and `python scripts/test-site-accessibility.py <axe.min.js>` | Passed using the committed lockfile and Playwright 1.56.0. |
| Native build, app launch, hardware and listening | Not tested in this worktree. |

## 4. Limitations

The homepage test tolerates one axe rule on nine exact pre-existing drum-pad selectors. It reports findings on other nodes and rules. Axe checks selected WCAG 2.0 and 2.1 A/AA rules. Keyboard and assistive-technology testing still provide additional coverage. The pin check reads references in this repository's workflow files.

## 5. Remaining verification

Use the draft PR for the independent review and hosted checks. Record the separate cache benchmark and its decision before adding a permanent cache step.

## 6. Deliverables

The draft PR contains the workflow changes, locked website test dependency, accessibility checks and fixtures described above. No native build or audio artifacts belong to this change.

## 7. Handoff

To run the accessibility check locally, install the locked package with `npm ci --prefix scripts/site-checks --ignore-scripts`, use the existing Playwright Python environment, and run `CHROME_BIN=<chromium> python scripts/test-site-accessibility.py scripts/site-checks/node_modules/axe-core/axe.min.js`. Revisit the nine pad selectors when the rack labels are updated.
