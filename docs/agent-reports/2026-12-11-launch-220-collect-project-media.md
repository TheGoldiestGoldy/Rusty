# Rustie Agent Report: 11 December 2026 / brief 220 project media collection and relink

> **Status:** Implemented and locally verified; independent review, merge, installation and owner file/listening acceptance pending.
> **Workspace:** `/home/johnny/.codex/worktrees/brief220-collect-project-media/Rustie`
> **Agent and date:** OpenCode (DeepSeek V4.1 Flash), 11 December 2026

## 1. What I implemented

| Area | Exact files | Change | Status |
| --- | --- | --- | --- |
| Media identity | `crates/daw-ui/src/project_media.rs` | Manifest v1 with relative path, byte size, xxh3-64 quick hash and xxh3-128 full digest; atomic manifest publication; unknown-field rejection | Working |
| Collection | `crates/daw-ui/src/project_media.rs`, `crates/daw-ui/src/studio_persistence.rs` | Collect All copies audio, frozen renders and sampler/drum-rack/SFZ files into `media/`, deduplicates by full hash, verifies bytes, never overwrites unrelated files and never changes sources | Working |
| Portable paths | `crates/daw-ui/src/project_media.rs`, `crates/daw-ui/src/studio.rs` | Relative references inside the project, absolute outside; parent-directory and symlink escapes rejected before decoding | Working |
| Save As layout | `crates/daw-ui/src/studio.rs`, `crates/daw-ui/src/studio_persistence.rs` | `<Name>/<Name>.rusty` folder and `media/`; optional copy-media prompt; `.rusty` and read-only guards retained | Working |
| Missing media | `crates/daw-ui/src/studio_missing_media.rs`, `crates/daw-ui/src/studio.rs`, `crates/daw-ui/src/studio_boot.rs` | MISSING MEDIA window with Search folder, Locate, Skip and cancel; worker-thread recursive search; project stays editable | Working, UI not visually captured |
| Silent missing clips | `crates/daw-ui/src/studio.rs`, `crates/daw-ui/src/studio_media.rs`, `crates/daw-ui/src/studio_session.rs`, `crates/daw-ui/src/studio_views.rs` | Missing audio/frozen media keeps its reference, plays silence and paints a red MISSING body instead of failing graph build | Working |
| Relink | `crates/daw-ui/src/studio_missing_media.rs`, `crates/daw-ui/src/project_media.rs` | Only size + quick + full checksum matches are accepted; stale manifest paths are pruned on the next save | Working |
| Dependency and notices | `crates/daw-ui/Cargo.toml`, `Cargo.lock`, `THIRD_PARTY_LICENSES.txt`, `docs/DEPENDENCIES.md` | `xxhash-rust 0.8.21` (BSL-1.0), owner-approved | Working |
| Documentation | `docs/PROJECT_FORMAT.md`, `docs/FEATURE_MATRIX.md`, `docs/KNOWN_LIMITATIONS.md`, `CHANGELOG.md` | Manifest shape, layout, relink rules and limits | Updated |
| Review fixes | `project_media.rs`, `studio_persistence.rs`, `studio_missing_media.rs` | Collect saves around unrecorded missing files; Save As carries missing checksums; foreign manifests never block a save; search/relink keyed by path | Working |
| Schema 10 merge | `project_media.rs`, `studio_persistence.rs` | Take-lane audio sources are collected, rewritten and relinked; tests record the new optional `take_id` | Working |

## 2. Current state and real screenshots

No screenshot is claimed. The missing-media window was not visually captured under Xvfb; it is exercised at the data layer and compiled into the normal File → Missing media path. The owner file/listening pass below is the visible acceptance step.

## 3. Verification

| Check | Exact command or procedure | Observed result |
| --- | --- | --- |
| Rust format | `rusty-cargo +1.97.0 fmt --all -- --check` | Passed |
| Rust tests | `xvfb-run -a rusty-cargo +1.97.0 test --workspace --locked` | 1,173 passed, 0 failed, 37 ignored (daw-ui 500 passed) |
| Clippy | `rusty-cargo +1.97.0 clippy --workspace --all-targets --locked -- -D warnings` | Passed |
| Notices | `python3 scripts/generate-third-party-notices.py --check` | Passed |
| Release | not run | Not required for this UI/persistence change |
| App launch/UI | not captured | Not tested |
| Audio output | offline render comparison only | Heard output not tested |
| Focused regressions | project_media, missing_media and persistence tests | 12 media + 1 relink UI + 3 persistence tests passed |

Focused acceptance tests:

- `collect_preserves_source_and_deduplicates_verified_bytes` — sources intact, duplicate content stored once, full digest verified.
- `collect_reopen_resolves_all_media_kinds_after_moving_the_project` — audio clip, frozen render, drum-rack, sampler and SFZ references survive a project-folder move; plugin state and SoundFont bank preserved.
- `relink_rejects_mismatched_hash_and_path_escape` — same-size wrong bytes rejected; parent-directory escape rejected.
- `failed_or_cancelled_collection_removes_only_its_temporary_files` — interrupted copy leaves the project and media folder untouched apart from owned temporary cleanup.
- `collection_never_overwrites_an_unrelated_destination_file` — existing `media/take.wav` preserved, new file gets a numbered name.
- `invalid_existing_manifest_is_never_overwritten` — malformed manifest rejected without touching project or manifest.
- `collect_all_and_save_copies_media_and_matches_export_after_reopen` — collect, cold reopen and byte-identical WAV export.
- `missing_external_media_relinks_by_hash_or_skips_silently` — rename, reopen, missing entry, silent skip, checksum relink and identical export.
- `collect_skips_an_unrecorded_missing_source_and_keeps_saving` — an old project with a skipped clip still collects and saves the rest.
- `save_as_keeps_the_checksum_of_a_missing_file` — Save As into a new folder preserves the missing file's quick and full hashes.
- `a_foreign_manifest_does_not_block_the_project_save` — another tool's `manifest.json` is left byte-identical and the project still saves with a warning.

## 4. Known issues and limitations

- Independent persistence/media review has not happened.
- One `manifest.json` belongs to a folder; multiple projects in one folder overwrite each other's identity.
- A project saved before this format has no checksum until its next save; an already-missing file must be skipped and reimported.
- Sampler, drum-rack and SFZ missing files keep references and show device-level failure, but are not in the checksum relink window yet.
- Autosaves remain in `~/.local/share/rustie/autosaves`; `backups/` is created but not used.
- Every manual save re-hashes media; xxh3 is fast but large libraries add I/O time.
- Missing clips deliberately render silence; this is a product decision from the brief, not a decode success.

## 5. What remains: next priorities

P0 — independent exact-head review of `14b6b8b` for media identity, path containment, save ordering and missing-media behavior. The requested subagent review could not run (provider returned "Insufficient Balance"); Gitar's independent automated review approved the same head with no open findings. A human persistence review is still the stronger owner gate.

P1 — install from clean merged main, verify app/worker manifest, then run owner checks: Collect All on an old project, rename a samples folder, Search folder, Skip, cold reopen and export comparison.

P2 — extend checksum relink to sampler/drum-rack/SFZ device samples and decide whether project autosaves should move into `backups/`.

## 6. Git state and deliverables

- Branch: `launch/220-collect-project-media`. Tested merge head: `14b6b8bda9002b65fabca9018c641fe8f00a2267` (current main d35041b merged).
- Committed: Yes. Pushed: Yes. PR: https://github.com/TheGoldiestGoldy/Rusty/pull/113
- Changed files: listed in section 1; `studio_missing_media.rs` is new.
- New artifacts: none beyond source and documentation.
- Secret/privacy checks: no keys or credentials added; the manifest stores local file paths and hashes only.

## 7. Next-agent handoff

Read the live 220 brief handoff and PR #113. Recheck `git status --short --branch`, `git rev-parse HEAD` and `gh pr checks 113` before acting. Do not reuse the shared Cargo target blindly: another worktree (210 loop takes) was building a `Clip.take_id` change during this session and briefly left a stale `daw-core` artifact that made this branch appear not to compile; touching `crates/daw-core/src/lib.rs` and rebuilding fixed it. Always confirm the compiler is reading this worktree's source before diagnosing a failure.
