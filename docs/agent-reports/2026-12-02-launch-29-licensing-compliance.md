# Rusty Agent Report: 2 December 2026 / Launch 29 licensing and compliance, first pass

> **Status:** Partial — **READY FOR REVIEW, BLOCKED ON EXCEPTION**. The guard and evidence are implemented and reproducible; the release gate still depends on owner decisions about the Ubuntu Font Licence, four unmaintained-advisory ignores and the opt-in `assert_no_alloc` crate.
> **Workspace:** `/home/johnny/Projects/Rustie-wt/29-licensing-and-compliance`
> **Agent and date:** DeepSeek Flash V4.1-1017, 2 December 2026 UTC

## 1. What I implemented

| Area | Exact files | Change | Status |
| --- | --- | --- | --- |
| SPDX headers | 104 tracked `.rs` files under `crates/` plus `scripts`-independent examples/tests | Added `// SPDX-License-Identifier: GPL-3.0-or-later`; no other line changed. The four mda ports keep their Paul Kellett/MIT notice. | Working |
| Dependency gate | `deny.toml`, `.github/workflows/ci.yml` | Explicit GPL-compatible allowlist, duplicate-version warnings, registry/Git source denial, RustSec advisories with `unmaintained = "all"`, and one crate/version-pinned UFL exception. Every ignore/exception is labelled `OWNER REVIEW REQUIRED`. CI now runs cargo-deny 0.22.2 against the default feature graph. | Working, conditional |
| Source/content guard | `scripts/check-license-compliance.py` | Requires SPDX in every tracked `.rs`, preserves original attribution on the mda ports, validates the download/content register, rejects NC/proprietary/SSPL/BUSL terms, and fails on uncovered or duplicate content, unresolved metadata paths and malformed JSON. | Working |
| Guard fixture tests | `scripts/tests/test_license_compliance.py` | 12 new fixture tests: valid registry and credited port pass; uncovered/duplicate content, unsupported licence, missing SPDX, lost port notice, missing source file, malformed metadata, missing release/port notice all fail. CI runs all `scripts/tests`. | Working |
| Content provenance | `CONTENT_SOURCES.json`, `FACTORY_CONTENT_LICENSES.md` | Added 4 `repository_content` entries covering 88 tracked audio/table/SoundFont files: mda tables (MIT), original drum kits, original showcase audio (GPL-3.0-or-later) and the generated QA SoundFont (GPL-3.0-or-later). | Working |
| Notices | `scripts/generate-third-party-notices.py`, `THIRD_PARTY_LICENSES.txt`, `docs/DEPENDENCIES.md` | Added a non-Cargo register for mda, ALSA, PulseAudio, JACK, X11, Wayland, libxkbcommon, OpenGL, glibc and libgcc_s; regenerated both outputs. | Working |
| Security fix | `Cargo.lock` | `url` 2.5.8 → 2.5.9 and `form_urlencoded` 1.2.2 → 1.2.3 for RUSTSEC-2026-0592; `pin-project-lite` 0.2.17 → 0.2.19 (yanked). No dependency added or removed. | Working |
| Documents | `docs/LICENSING_COMPLIANCE.md`, `docs/CONTRIBUTOR_RIGHTS.md`, `docs/KNOWN_LIMITATIONS.md`, `docs/GITHUB_RELEASE_CHECKLIST.md`, `docs/LEGAL_REVIEW.md`, `README.md`, `SECURITY.md`, `CHANGELOG.md` | Recorded exceptions with upstream links and revisit triggers, the corrected UFL/BSD-1-Clause facts, release obligations, and the reproduced evidence. | Working |
| Hygiene | `.gitignore` | Ignore Python bytecode created by the new tests. | Working |

No project schema, audio-engine behaviour, plug-in contract, package name or extension changed. No release, website or Flathub communication was made. No test was deleted, ignored or weakened.

## 2. Current state and evidence

- Tracked Rust files with SPDX: **140 / 140**.
- Repository content files matched exactly once: **88** across **4** entries (mda tables 2, drum-kit media 80, showcase audio 5, QA SoundFont 1).
- Download-source records passing metadata/evidence-field validation: **15**. The optional packs themselves (~15 GB) were **not** downloaded or content-audited in this pass; only repository content was matched file-by-file.
- `cargo metadata --locked`: resolves `url 2.5.9`; RustSec database at commit `9f3c50a` (2026-12-02).
- `cargo-deny 0.22.2` default graph: `advisories ok, bans ok, licenses ok, sources ok`. This is **conditional** on the exceptions below.
- Raw failure evidence without the proposed exceptions:
  - `licenses` without the UFL exception: **FAILED** on `Ubuntu-font-1.0` for `epaint_default_fonts 0.33.3`.
  - `advisories` with `unmaintained = "all"` and no ignores: **FAILED** on `RUSTSEC-2026-0192/0370/0371/0372`.
  - `--all-features`: **FAILED** on `assert_no_alloc 1.1.2` (`BSD-1-Clause`, dev/opt-in `rt-guard`). CI therefore checks the default feature graph, matching `deny.toml`.
- `ldd target/release/daw-ui` resolves `libasound`, `libc`, `libm`, `libgcc_s` and the dynamic loader; these are now in the non-Cargo register.

## 3. Verification

| Check | Exact command or procedure | Observed result |
| --- | --- | --- |
| Guard fixture tests | `python3 -m unittest discover -s scripts/tests -v` | **18 passed**, 0 failed (12 new compliance tests + 6 existing desktop-entry tests) |
| Source/content guard | `python3 scripts/check-license-compliance.py` | **PASS** |
| Notices bundle | `python3 scripts/generate-third-party-notices.py --check` | **PASS** |
| Rust format | `cargo fmt --all -- --check` | **PASS** |
| Clippy | `cargo clippy --workspace --all-targets --locked -- -D warnings` | **PASS** |
| Rust tests | `cargo test --workspace --locked` | **668 passed, 0 failed, 16 ignored** |
| RT allocation guard | `cargo test -p daw-engine --release --locked --test rt_no_alloc` | **37 passed, 0 failed**, run even though this branch changes no engine semantics |
| Dependency gate | `cargo-deny 0.22.2 --manifest-path ./Cargo.toml check` | **PASS with exceptions**, see above |
| GitHub Actions | PR #58 run [46961454164](https://github.com/TheGoldiestGoldy/Rusty/actions/runs/46961454164) | **PASS**: cargo-deny 0.22.2, 18 fixture tests, full workspace (668 passed), 37 RT tests, notices check |
| Whitespace | `git diff --check` | **PASS** |
| Toolchain | `rustc --version` | **1.100.0**, while CI pins **1.97.0**; no 1.97.0 toolchain is installed locally, so results are from 1.100.0 |

The 16 ignored tests are pre-existing conditional hardware/plug-in/benchmark cases (LSP/Surge fixtures, private PulseAudio, stress timings, fixture regeneration, resample speed); this branch adds no ignored Rust test and changes no Rust test body.

## 4. Known issues and limitations

- **UFL exception is not approved.** `epaint_default_fonts 0.33.3` includes Ubuntu Light under `Ubuntu-font-1.0`. The crate/version-scoped exception is explicitly `OWNER REVIEW REQUIRED`.
- **Four unmaintained-advisory ignores are not approved.** `RUSTSEC-2026-0192/0370/0371/0372` have no patched releases; each ignore has an upstream link and removal trigger.
- **`assert_no_alloc 1.1.2` is BSD-1-Clause**, outside the owner-approved allowlist. It is a dev-dependency and opt-in `rt-guard` feature, not in the default shipped graph. If `rt-guard` is ever shipped, the owner must approve BSD-1-Clause or replace it.
- No acoustic, GUI, packaging or release-artifact verification was performed; none is claimed.
- The local Rust workspace version and CI-pinned version differ (1.100.0 vs 1.97.0); CI itself ran on the pinned toolchain and passed.
- The first-pass CI proves the default-graph gate, not release acceptance; the owner exceptions remain unapproved.

## 5. What remains: next priorities

- **P0:** owner/coordinator decide UFL, the four advisory ignores and the `assert_no_alloc` policy; do not represent the current green line as release clearance.
- **P0:** coordinator reviews the dependency-lock diff and runs independent CI/QA before merge.
- **P1:** agent 34 second pass must refresh the advisory database and all counts, re-run the raw checks, and remove every ignore whose remediation landed.
- **P1:** packaging (agent 28) must prove `LICENSE`, `THIRD_PARTY_NOTICES.md` and `THIRD_PARTY_LICENSES.txt` are present in the built AppImage/Flatpak under `/usr/share/licenses/rusty/`, and attach the CycloneDX SBOM.
- **P2:** owner-led professional trademark search; the name search here is a collision search, not clearance.
- **P2:** if desired, migrate device recovery to zbus 6 and egui font parsing to a maintained parser to retire the advisory ignores.

## 6. Git state and deliverables

- Branch: `launch/29-licensing-and-compliance`.
- Base: `1e9bc355c62033f48b57c3f8fe5ee92b310396c5` (current `origin/main` at start).
- Committed: yes. Head before this report update: `0692e3649509ec0817229470fc6515f629fb0b5a`; the report update is the next fast-forward commit.
- Pushed: yes, fast-forward to `origin/launch/29-licensing-and-compliance`; PR [#58](https://github.com/TheGoldiestGoldy/Rusty/pull/58). No force-push.
- CI: [run 46961454164](https://github.com/TheGoldiestGoldy/Rusty/actions/runs/46961454164) passed all jobs.
- Changed/untracked files: 104 SPDX-only `.rs` edits, `Cargo.lock`, `Cargo.toml` comment, `CONTENT_SOURCES.json`, notices outputs, CI, docs and the three new guard/test files plus `deny.toml`.
- Private checkpoint preserved outside the source tree at `/home/johnny/Projects/Rustie-launch-plan/coordinator-runs/29-flash-checkpoint-20261202/` (SHA, status, binary diff, untracked copies).
- Secret/privacy check: no home paths, credentials, private recordings or secrets added; `git diff` scanned before commit.

## 7. Next-agent handoff

Read `docs/LICENSING_COMPLIANCE.md` first, then `deny.toml` and `scripts/check-license-compliance.py`. Reproduce the gates with:

```sh
export CARGO_HOME=/tmp/rusty29-cargo-home
export CARGO_TARGET_DIR="$PWD/target"
python3 -m unittest discover -s scripts/tests -v
python3 scripts/check-license-compliance.py
python3 scripts/generate-third-party-notices.py --check
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo test -p daw-engine --release --locked --test rt_no_alloc
```

Do not add UFL, BSD-1-Clause or any advisory ID to the general allowlist. Do not mark the first pass complete while the exceptions remain unapproved. No release or publication action belongs to this brief.
