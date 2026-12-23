# Owner-approved Rusty storage policy (2026-12-08)

60 GB decimal active development budget (owner-approved increase for this instance), including worktrees, plan runtime, Rusty-specific build caches and installed versions. Shared Cargo registry, personal projects, separately managed libraries and permanent external backups are outside this budget. Do not move artifacts outside measured roots to evade it.

Before any agent launch, build, review, installation or archive, run `python3 ~/Desktop/Rustie-launch-plan/storage-guard.py --check`. At 24 GB plan reuse; at 32 GB inventory and reclaim verified reproducible artifacts before further growth; at 40 GB stop new builds and report. Check again after each build and before handoff. This is a preflight gate, not a filesystem quota. Estimate peak build growth and serialize builds if needed.

Use one controlled target per compatible toolchain/profile, default `$HOME/.cache/rusty-build/target` for ordinary local builds; use Cargo locking and one build at a time when sharing it. Set CARGO_INCREMENTAL=0 for routine builds unless justified. Do not change release or QA requirements. Independent read-only review sandboxes retain isolated scratch; account for it and clean only verified generated scratch after evidence retention and writer exit. Never bypass sandbox isolation. Do not install global compiler wrappers without verification.

Never delete dirty, untracked, ignored unique files, detached commits, unmerged branches, recordings, evidence, installed active versions or archives. Before retiring a worktree verify ownership, no live writers, clean status including untracked files, inspect ignored files, verify exact commit reachability from a durable retained ref and integration or explicit preservation. Never force-remove. Preserve evidence and report exact paths and SHAs. Cleanup only confirmed reproducible Cargo outputs after checking no tracked or unique content and no live users. No automatic deletion.

Archive tracked source from an exact commit using git archive; preserve history separately with a verified git bundle, and separately inventory and preserve dirty/untracked/ignored unique work and assets. Never archive target trees, scratch builds or nested backups as source. Verify restoration and checksums before retiring anything. Keep existing archives until audited.

Completion requires storage before/after, build target, retained evidence, Git state and cleanup disposition in the numbered handoff. No new automatic agent dispatch; owner-directed manual launch remains authoritative.
