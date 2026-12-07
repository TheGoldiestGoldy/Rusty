# Rustie Agent Report: 3 December 2026 / Launch 29 licensing and compliance follow-up

> **Status:** Implemented, ready for owner review. This is an engineering check, not legal advice. It does not approve the existing Ubuntu Font Licence, RustSec advisory or BSD-1-Clause items, and it is not release clearance.
> **Workspace:** `/home/johnny/Projects/Rustie-wt/29-licensing-followup`
> **Agent and date:** OpenCode (DeepSeek V4.1 Flash 1017), 3 December 2026 UTC

## 1. What I implemented

The independent review of merged PR #58 reproduced two holes in the first-pass guard:

1. A `repository_content` entry declaring `license: "Unspecified"` passed because repository entries were never checked against a licence allowlist.
2. An unregistered `.flac` file in `crates/daw-engine/assets` passed because `.flac` was absent from the suffix inventory.

Both are fixed.

| Area | Exact files | Change | Status |
| --- | --- | --- | --- |
| Repository-content allowlist | `CONTENT_SOURCES.json`, `scripts/check-license-compliance.py` | Added `allowed_repository_licenses` (`CC0-1.0`, `GPL-3.0-or-later`, `MIT`) and require every repository entry's `license` to match it exactly. The allowlist itself is rejected if it contains NC, proprietary, SSPL or BUSL terms. | Working |
| Content format inventory | `scripts/check-license-compliance.py` | Added `.aif`, `.aiff`, `.flac`, `.m4a` to the existing `.i16`, `.mid`, `.midi`, `.mp3`, `.ogg`, `.sf2`, `.sfz`, `.wav` set, matching `tools/content/rusty_content.py` and the UI file picker. Added the top-level `assets/` root to the scan. | Working |
| Negative fixture tests | `scripts/tests/test_license_compliance.py` | Six new tests: unspecified repository licence, licence outside the explicit list, missing repository allowlist, rejected term inside the allowlist, unregistered FLAC, and every supported suffix (including uppercase `.FLAC`) being audited. Suite grows from 18 to 24 tests. | Working |
| Documentation | `docs/LICENSING_COMPLIANCE.md`, `FACTORY_CONTENT_LICENSES.md`, `CHANGELOG.md` | Recorded the two reproduced holes, the exact fix, the reproduction output and the follow-up verification. | Working |

No Rust code, dependency, Cargo lockfile, project format or audio behaviour changed.

## 2. Current state and evidence

The independent review's reproduction script now fails as intended:

```text
unspecified license: ['repository content test has non-allowed licence: Unspecified']
unregistered flac: ['content file has no CONTENT_SOURCES.json entry: crates/daw-engine/assets/unregistered.flac']
```

The real repository registry passes: all four repository entries use `MIT` or `GPL-3.0-or-later`, both on the allowlist, and all 88 tracked content files are still covered exactly once.

## 3. Verification

Run in `/home/johnny/Projects/Rustie-wt/29-licensing-followup` at code/docs commit `891360a383ba0d2d626449158d8421d362a40fe6`, Rust 1.97.0, `CARGO_TARGET_DIR=$PWD/target`.

| Check | Exact command or procedure | Observed result |
| --- | --- | --- |
| Guard fixture tests | `python3 -m unittest discover -s scripts/tests -v` | **24 passed**, 0 failed |
| Source/content guard | `python3 scripts/check-license-compliance.py` | **PASS** |
| Notices bundle | `python3 scripts/generate-third-party-notices.py --check` | **PASS** |
| Rust format | `cargo +1.97.0 fmt --all -- --check` | **PASS** |
| Clippy | `cargo +1.97.0 clippy --workspace --all-targets --locked -- -D warnings` | **PASS** |
| Rust tests | `cargo +1.97.0 test --workspace --locked` | **668 passed, 0 failed, 16 ignored** (unchanged count) |
| RT allocation guard | `cargo +1.97.0 test -p daw-engine --release --locked --test rt_no_alloc` | **37 passed, 0 failed** |
| Dependency gate | `/tmp/rusty29-cargo-tools-0.22.2/cargo-deny -L warn --manifest-path ./Cargo.toml check` | `advisories ok, bans ok, licenses ok, sources ok`, still conditional on the existing unapproved exceptions |
| Whitespace | `git diff --check` | **PASS** |

The 16 ignored tests are the pre-existing conditional hardware/plug-in/benchmark cases. This branch adds no ignored test and changes no Rust test.

## 4. Known issues and limitations

- The Ubuntu Font Licence exception for `epaint_default_fonts 0.33.3`, the four unmaintained-advisory ignores (`RUSTSEC-2026-0192`, `-0370`, `-0371`, `-0372`) and the opt-in `assert_no_alloc` BSD-1-Clause question remain **unapproved owner-review items**. The default-graph `cargo deny` green line is not release clearance.
- The guard scans tracked repository content roots only. Downloaded packs live outside the repository; their provenance is covered by the `sources` registry and `license_evidence`, and the optional packs were still not downloaded or file-by-file audited in this pass.
- No `.flac` file currently ships in the repository. The FLAC negative test is a fixture; it proves the scanner, not the presence of FLAC factory content.
- The name search remains a collision search, not trademark clearance.
- No GUI, audio, packaging or release-artifact verification was performed; none is claimed.

## 5. What remains: next priorities

- **P0 owner:** decide the UFL exception, the four advisory ignores and the `assert_no_alloc`/BSD-1-Clause policy before agent 34's release candidate.
- **P1 agent 34:** refresh the RustSec database and all counts, remove retired ignores, rerun the raw dependency checks.
- **P1 agent 28:** prove `LICENSE`, `THIRD_PARTY_NOTICES.md` and `THIRD_PARTY_LICENSES.txt` in AppImage/Flatpak under `/usr/share/licenses/rusty/`, and attach the CycloneDX SBOM.
- **P2:** when factory packs are installed or staged in CI, add their roots to the provenance scan or extend `tools/content/rusty_content.py` to emit a verified manifest for the guard.

## 6. Git state and deliverables

- Branch: `launch/29-licensing-followup`, based on `origin/main` `5f677372a706b51cc421e22d9d70f7328bbe54c0`.
- Code and docs commit: `891360a383ba0d2d626449158d8421d362a40fe6`.
- This report is committed immediately after that commit on the same branch.
- Pushed: yes (fast-forward, no force-push).
- Changed files: `CONTENT_SOURCES.json`, `scripts/check-license-compliance.py`, `scripts/tests/test_license_compliance.py`, `docs/LICENSING_COMPLIANCE.md`, `FACTORY_CONTENT_LICENSES.md`, `CHANGELOG.md`, this report.
- Secret/privacy check: reviewed the diff; no home paths, credentials, private recordings or secrets added.

## 7. Next-agent handoff

Read `docs/LICENSING_COMPLIANCE.md`, then `CONTENT_SOURCES.json` and `scripts/check-license-compliance.py`. Reproduce with:

```sh
python3 -m unittest discover -s scripts/tests -v
python3 scripts/check-license-compliance.py
python3 scripts/generate-third-party-notices.py --check
```

Do not add `Unspecified`, NC, proprietary, SSPL, BUSL or unclear licences to `allowed_repository_licenses`. Do not merge this PR as licence clearance; the owner-review exceptions above remain open.
