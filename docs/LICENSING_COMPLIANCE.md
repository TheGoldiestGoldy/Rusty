# Licensing and compliance audit — first pass

**Checked 2 December 2026. Engineering evidence, not legal advice.** This pass does not grant rights, change Rusty's GPL-3.0-or-later obligations or clear a trademark. Owner/coordinator review remains required before release or any licensing decision.

## Automated boundary

- `deny.toml` permits only the owner-approved GPL-compatible SPDX list, warns on duplicate crate versions, denies unknown registries/Git sources and checks RustSec advisories (including unmaintained advisories across the whole graph).
- `scripts/check-license-compliance.py` requires a GPL-3.0-or-later SPDX header in every tracked `.rs`, keeps the original MIT/Paul Kellett credit on each mda port, validates pinned/approved download sources against `allowed_licenses`, validates repository content against the separate explicit `allowed_repository_licenses` list (CC0-1.0, GPL-3.0-or-later, MIT), rejects NC/proprietary/SSPL/BUSL markers and requires every repository factory/demo audio file in Rusty's supported formats (including FLAC), embedded instrument table and SoundFont fixture to have exactly one provenance entry. It also fails cleanly on missing patterns, duplicate matches, unresolved metadata paths and malformed registry JSON.
- `scripts/tests/test_license_compliance.py` proves the positive path and the required negative paths (missing asset, duplicate match, unsupported licence, missing SPDX header, lost port notice, missing metadata path, malformed metadata, missing release notice). CI runs these fixture tests before the guard.
- `scripts/generate-third-party-notices.py` records shipped Rust crates, vendored mda source/tables and dynamically linked Linux system interfaces. It regenerates `THIRD_PARTY_LICENSES.txt` and `docs/DEPENDENCIES.md`.

## Follow-up, 3 December 2026

Independent review of merged PR #58 reproduced two guard holes. Both are fixed on `launch/29-licensing-followup` and covered by negative fixture tests; no licence exception, advisory ignore or release clearance is approved by this follow-up.

| Hole | Reproduced failure | Fix | Regression test |
|---|---|---|---|
| Repository-content licences were not checked against an allowlist | A `repository_content` entry declaring `license: "Unspecified"` passed | `CONTENT_SOURCES.json` now declares `allowed_repository_licenses` (`CC0-1.0`, `GPL-3.0-or-later`, `MIT`); every entry must match it, and the list itself is rejected if it contains NC/proprietary/SSPL/BUSL terms | `test_unspecified_repository_licence_fails`, `test_repository_licence_outside_explicit_allowlist_fails`, `test_missing_repository_licence_allowlist_fails`, `test_rejected_licence_in_repository_allowlist_fails` |
| `.flac` was absent from the content suffix inventory | An unregistered `.flac` in `crates/daw-engine/assets` passed | The scan now covers every supported content format (`.aif`, `.aiff`, `.flac`, `.i16`, `.m4a`, `.mid`, `.midi`, `.mp3`, `.ogg`, `.sf2`, `.sfz`, `.wav`) and includes the top-level `assets/` root | `test_unregistered_flac_fails`, `test_all_supported_content_suffixes_are_audited` |

The independent-review reproduction now reports `repository content test has non-allowed licence: Unspecified` and `content file has no CONTENT_SOURCES.json entry: crates/daw-engine/assets/unregistered.flac`.

Verification on 3 December 2026 in `worktree 29-licensing-followup` at base `5f67737`, with Rust 1.97.0:

| Check | Command | Observed result |
|---|---|---|
| Guard fixture tests | `python3 -m unittest discover -s scripts/tests -v` | **24 passed**, 0 failed |
| Source/content guard | `python3 scripts/check-license-compliance.py` | **PASS** |
| Notices bundle | `python3 scripts/generate-third-party-notices.py --check` | **PASS** |
| Rust format | `cargo +1.97.0 fmt --all -- --check` | **PASS** |
| Strict Clippy | `cargo +1.97.0 clippy --workspace --all-targets --locked -- -D warnings` | **PASS** |
| Rust tests | `cargo +1.97.0 test --workspace --locked` | **668 passed**, 0 failed, 16 ignored |
| RT allocation guard | `cargo +1.97.0 test -p daw-engine --release --locked --test rt_no_alloc` | **37 passed**, 0 failed |
| Dependency gate | `cargo-deny 0.22.2 --manifest-path ./Cargo.toml check` | **PASS with the existing unapproved exceptions** (see below) |

The 24 fixture tests are 18 first-pass tests plus 6 follow-up regressions. The dependency gate result above is still conditional on the unchanged owner-review exceptions and is not release clearance.

## Reproduced evidence, 2 December 2026

These are commands actually run in `worktree 29-licensing-and-compliance` at base `1e9bc355`; they are engineering evidence, not release acceptance.

| Check | Command | Observed result |
|---|---|---|
| Guard fixture tests | `python3 -m unittest discover -s scripts/tests -v` | **18 passed**, 0 failed |
| Source/content guard | `python3 scripts/check-license-compliance.py` | **PASS**: 140 tracked Rust files carry SPDX; 88 repository content files are each matched by exactly one of 4 repository entries; 15 download-source records pass metadata/evidence-field validation (the optional packs were not downloaded or content-audited in this pass) |
| Notices bundle | `python3 scripts/generate-third-party-notices.py --check` | **PASS**, no stale output |
| Dependency gate with proposed exceptions | `cargo-deny 0.22.2` (the CI action version): `cargo-deny --manifest-path ./Cargo.toml --all-features check` / `check` | `--all-features` **FAILED** on `assert_no_alloc 1.1.2` (`BSD-1-Clause`, dev/opt-in); the default graph **PASSED**: `advisories ok, bans ok, licenses ok, sources ok` — **conditional only**; see the raw checks below |
| Dependency gate without the Ubuntu exception | `cargo-deny 0.22.2 -L error --config <temporary deny.toml with exceptions = []> check licenses` | **FAILED**: `Ubuntu-font-1.0` rejected for `epaint_default_fonts 0.33.3` |
| Dependency gate without advisory ignores | `cargo-deny 0.22.2 -L error --config <temporary deny.toml: unmaintained = all, ignore = []> check advisories` | **FAILED**: four unmaintained advisories, `RUSTSEC-2026-0192/0370/0371/0372` |
| Locked advisory state | `cargo metadata --locked` plus RustSec database commit `9f3c50a` (2026-12-02) | `url` 2.5.9 resolved; `RUSTSEC-2026-0592` no longer applies |
| PR CI | [run 46961454164](https://github.com/TheGoldiestGoldy/Rusty/actions/runs/46961454164) on `launch/29-licensing-and-compliance` | **PASS**: cargo-deny 0.22.2, 18 fixture tests, full workspace 668 passed / 16 ignored, 37 RT tests, notices check |

The `url` vulnerability is confirmed against the official RustSec record, not model memory: **RUSTSEC-2026-0592**, “Stack overflow in `Url::origin()` on nested `blob:` URLs”, affected functions `<= 2.5.8`, patched `>= 2.5.9` ([rustsec.org](https://rustsec.org/advisories/RUSTSEC-2026-0592), [upstream fix](https://github.com/servo/rust-url/pull/1186)). The lockfile now resolves `url 2.5.9` and `form_urlencoded 1.2.3`; no ignore remains for it. `pin-project-lite` 0.2.17 was also yanked and is now 0.2.19.

`ldd target/release/daw-ui` resolves `libasound`, `libc`, `libm`, `libgcc_s` and the dynamic loader; the non-Cargo register and generated notices cover those and the runtime-loaded PulseAudio/JACK/X11/Wayland/OpenGL interfaces.

**The current default-graph `cargo deny check` green line depends on four unapproved advisory ignores and one unapproved licence exception. It also excludes the dev/opt-in `assert_no_alloc` guard crate by configuration. It is not a release clearance and must not be reported as one.**

## Findings requiring review or remediation

Every row below is an engineering proposal. `OWNER REVIEW REQUIRED` means no approval exists; `FIXED` means the change is in this branch and still needs normal QA.

| Item | Scope | Why proposed | Upstream evidence | Remediation / revisit trigger | Status |
|---|---|---|---|---|---|
| `epaint_default_fonts 0.33.3` / Ubuntu Light | Exactly `epaint_default_fonts@0.33.3`; not added to the general allowlist | Crate expression is `(MIT OR Apache-2.0) AND OFL-1.1 AND Ubuntu-font-1.0`; egui `default_fonts` is already enabled and shipped | [Ubuntu Font Licence 1.0](https://ubuntu.com/legal/font-licence) | Owner accepts UFL for the font bundle, or a UI-owned change disables egui default fonts and verifies text/emoji fallback. Revisit before 34 and on any egui upgrade. | **OWNER REVIEW REQUIRED** |
| `ttf-parser 0.25.1`, RUSTSEC-2026-0192 | Build through egui/ab_glyph; not a runtime bug being waived | Upstream declares the crate unmaintained and no patched release exists | [RUSTSEC-2026-0192](https://rustsec.org/advisories/RUSTSEC-2026-0192), [upstream issue](https://github.com/harfbuzz/ttf-parser/issues/217) | Remove the ID-specific ignore when egui migrates to `skrifa` or another maintained parser. Revisit on any egui upgrade and before 34. | **OWNER REVIEW REQUIRED** |
| `zvariant 5.15.1`, RUSTSEC-2026-0370 | Isolated non-realtime device-recovery path via zbus 5 | Standalone crate merged into zbus 6; current zbus 5 still pulls it | [RUSTSEC-2026-0370](https://rustsec.org/advisories/RUSTSEC-2026-0370), [zbus issue](https://github.com/z-galaxy/zbus/issues/2043) | Migrate device recovery to zbus 6, test unplug/recovery, then remove all three related ignores. Revisit before 34. | **OWNER REVIEW REQUIRED** |
| `zbus_names 4.3.5`, RUSTSEC-2026-0371 | Same zbus 5 device-recovery path | Standalone crate no longer maintained | [RUSTSEC-2026-0371](https://rustsec.org/advisories/RUSTSEC-2026-0371) | Same zbus 6 migration. Revisit before 34. | **OWNER REVIEW REQUIRED** |
| `zvariant_derive 5.15.1`, RUSTSEC-2026-0372 | Same zbus 5 device-recovery path | Standalone derive crate no longer maintained | [RUSTSEC-2026-0372](https://rustsec.org/advisories/RUSTSEC-2026-0372) | Same zbus 6 migration. Revisit before 34. | **OWNER REVIEW REQUIRED** |
| `url 2.5.8` → 2.5.9, RUSTSEC-2026-0592 | Locked dependency graph | Stack overflow in `Url::origin()` for nested `blob:` URLs; patch is minimal and compatible | [RUSTSEC-2026-0592](https://rustsec.org/advisories/RUSTSEC-2026-0592) | Keep `cargo deny check` mandatory; do not downgrade. | **FIXED IN BRANCH** |
| `pin-project-lite 0.2.17` | Locked dependency graph | Locked release was yanked | [crates.io](https://crates.io/crates/pin-project-lite) | No further action unless a new advisory appears. | **FIXED IN BRANCH** |
| `assert_no_alloc 1.1.2` | Dev-dependency and opt-in `rt-guard` feature only; excluded from the default feature graph CI checks | Crate declares `BSD-1-Clause`, outside the owner-approved allowlist; not compiled into default release binaries | [crates.io](https://crates.io/crates/assert_no_alloc) | Do not add a general allowlist entry. If `rt-guard` is ever enabled in a shipped build, the owner must approve BSD-1-Clause or replace the guard. Revisit before 34. | **NOT SHIPPED IN DEFAULT BUILD / OWNER REVIEW REQUIRED IF ENABLED** |
| Octal `samples/cymbals/**` | Downloadable content policy, not the Cargo gate | Derived from an Unlicense kit, outside the stricter factory-audio content policy | `CONTENT_SOURCES.json` | Keep excluded unless the owner changes content policy after a rights review. Nothing is removed in this pass. | **OWNER REVIEW REQUIRED (policy choice)** |
| Historical `Rustie` identifiers | Old content category strings, local paths and compatibility scripts | Preserved so old projects and existing installs keep working | `docs/CONTRIBUTOR_RIGHTS.md` | Rename only under the staged C3 compatibility plan; never rewrite third-party names or historical attribution. | **NO ACTION THIS PASS** |

No CC-BY-NC, CC-ND, GPL-2.0-only, SSPL, BUSL, proprietary or missing-licence Cargo package was accepted by the guard. Downloadable factory packs remain limited to the explicit CC0/CC BY/CC BY-SA content policy.

All exceptions and ignores above are scheduled for a documented revisit before agent 34 and on any dependency refresh; they are not permanent allowlist entries.

## Rusty / Rusty DAW name search

This is a collision search, not a trademark-register search or legal clearance.

| Registry/site checked | Observed result | Risk note |
|---|---|---|
| GitHub | The older [RustyDAW ecosystem](https://github.com/fwcd/meadowlark/blob/main/MVP_DESIGN_DOC.md) calls Meadowlark its flagship and uses repositories such as [`rusty-daw-audio-graph`](https://github.com/PoopAudio/rusty-daw-audio-graph). | Direct audio-software field overlap; **Rusty DAW** is closer to this pre-existing name than plain Rusty. Material owner-review item. |
| GitHub | [`rusty-amp`](https://github.com/danylokravchenko/rusty-amp) is an audio-interface guitar rig with plug-in support. | Same leading word and adjacent audio market, though the full names/products differ. |
| KVR Audio | [Rusty Piano](https://www.kvraudio.com/product/rusty-piano-by-samplescience) is an existing instrument/plugin/soundware product. | Same word in current audio product naming; not an exact DAW match. |
| AUR | Search on 2 December returned `rusty-amp-bin`, `rusty-pipes` and other non-DAW Rusty-prefixed packages, but no exact `rusty` or `rusty-daw` package. [Repeat the AUR search](https://aur.archlinux.org/packages?O=0&K=rusty). | Package-name availability is not trademark clearance and can change before launch. |
| Flathub | Search on 2 December returned no indexed Rusty/Rusty DAW app. [Repeat the Flathub search](https://flathub.org/apps/search?q=rusty). | Availability is provisional; reserve/check the final app ID during packaging. |

The owner's C3 decision (public brand **Rusty**, fallback **Rusty DAW**) is unchanged. Before release, proposed remediation is an owner-led professional trademark search in intended jurisdictions and a written accept/rebrand decision. Because of the pre-existing RustyDAW project, the fallback should not be treated as automatically safer.

## GPL release obligations and packaging handoff

Every release artifact must include the unmodified `LICENSE`, `THIRD_PARTY_NOTICES.md` and `THIRD_PARTY_LICENSES.txt`. AppImage/Flatpak staging must place these under `/usr/share/licenses/rusty/` and test the built artifact. The corresponding source for a binary release is the same repository release tag. Agent 28's release workflow must attach a CycloneDX JSON SBOM generated from the final locked graph; this pass documents that contract but does not claim an absent packaging workflow is verified.

The factory library is separately licensed content. Installed packs must retain their own `LICENSE` and `ATTRIBUTION.md`; ShareAlike markings and per-project credit output remain required.
