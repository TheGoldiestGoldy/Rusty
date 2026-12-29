# Working on Rusty

Rusty is a native Linux digital audio workstation in Rust, with an egui interface. The goal is a dependable, low-latency tool for making music. Never lose a user's work, never block the audio thread, and never show a control that does nothing.

This page holds only current rules. Put dated results in `docs/agent-reports/`, not here. Older notes are in [the archive](docs/history/AGENTS-through-2026-12-20.md) and don't give instructions.

## Start

1. Use your own branch and worktree from current `main`. Check `git status --short --branch`. Leave edits you didn't make alone; other agents may own them.
2. On the owner's computer, run `python3 ~/Desktop/Rustie-launch-plan/storage-guard.py --check` before you launch or build, and again before you hand off. Read `STORAGE-POLICY.md`, `PR-WORKFLOW.md` and `cube-sprint/orchestration/OPERATING-POLICY.md` in that folder too.
3. Read the [codebase map](docs/CODEBASE_MAP.md) and the source you will change. Reproduce a bug before you fix it.
4. For anything a user sees, read the [rusty-design skill](.agents/skills/rusty-design/SKILL.md) first. It overrides older design notes. Owner instructions and audio-thread safety come before it.

### If your branch started before 24 December 2026

The interface files became real modules that day, so an ordinary merge gives false conflicts. Commit your work, then run this from your clean worktree:

```bash
git fetch origin
python3 scripts/ui_modules.py port origin/main
```

If your branch has no such script, get it with `git show origin/main:scripts/ui_modules.py > /tmp/ui_modules.py` and run that copy. It converts your side the same way and merges main. Only real conflicts remain, marked as after `git merge`. Nothing is committed for you.

## Rules for code

CI checks the first three with `scripts/check-source-layout.py`.

- **Modules.** Declare files with `mod`. Never paste Rust source with `include!`. A new part of the interface gets its own `studio_<part>.rs` and `studio_<part>_tests.rs`.
- **Size.** A file has a limit of 2,500 lines, and a test file 4,500. Longer files have their own limit. Don't raise it; move code out. CI fails a change that raises any limit in `scripts/check-source-layout.py`; only the owner adds the `limits-approved` label.
- **No waiting on the interface thread.** Don't run a program, read a large file or open a network connection there. Use a thread with a channel. File dialogs go through `FileWindow`, which also holds other input until the user answers.
- **Visibility.** Keep items private. Use `pub(super)` only when another file needs the name.
- **Audio thread.** No allocation, locks, logging, files or unbounded work in a callback. Cover changes in `rt_no_alloc`. A panic must stay inside the node that caused it.
- **Plug-ins.** Every start of a plug-in goes through `blocked_reason`. Never add a second path. A project or preset must not start a program the user hasn't allowed.
- **Network tests and fixtures.** Bind only to a typed loopback address on port zero. Read the assigned port from `local_addr()`. Avoid literal endpoints and wildcard binds. Check DevSkim findings on the PR and fix regressions without suppressing the rule.
- **Project files.** Treat every file as damaged or hostile. Load through `load_project_bytes`. Write to a temporary file, sync it and its folder, then rename. Saved numbers must be finite. Extend `crates/daw-core/tests/hostile_files.rs` when the format grows, and keep old projects opening.
- **Unsafe code** needs a `// SAFETY:` comment that says why it is sound. `check-source-layout.py` fails for an unsafe block, impl, trait or extern block without one nearby, and allows only the exact counts still open.
- **New source files** start with `// SPDX-License-Identifier: GPL-3.0-or-later`. A new dependency needs a compatible licence.
- **New controls** need `.help("TITLE", "plain sentence.")`.

## Keep changes small

Adapted from [Ponytail](https://github.com/DietrichGebert/ponytail) at `c018488` ([MIT](third_party/ponytail/LICENSE)). Every other rule on this page, and every owner instruction, comes before these. They never justify skipping a test, review, report or safety check.

Read the task and the code it touches first. List what the change must reach (callers, tests, fixtures, config) and what it could break. Then take the first option that fully works:

1. Skip features, options and flexibility nobody asked for, and say what you skipped.
2. Reuse what the codebase already has, the way the surrounding code does.
3. Use the standard library or a platform feature, unless the project has its own.
4. Use an installed dependency. Don't add one for a few lines.
5. Otherwise, write the least code that works and stays readable.

- Finish every part the task needs. The smallest diff wins only after that.
- No abstraction, wrapper or "for later" code. Prefer deleting to adding.
- Fix a bug at its root, in the shared code, after checking every caller.
- Moved or merged code keeps its error handling and validation.
- Mark a shortcut that has a known limit: `shortcut: <the limit>, <when to upgrade>`.

Never cut validation at trust boundaries, protection against data loss, security, accessibility, hardware calibration, or anything the owner asked for.

## Check

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
python3 scripts/test-local.py
cargo test -p daw-engine --release --locked --test rt_no_alloc
python3 -m unittest discover -s scripts/tests
python3 scripts/check-source-layout.py
python3 scripts/check-license-compliance.py
```

`test-local.py` hides sound devices, because some tests behave differently on a computer with a real sound card. While you work, run one part: `python3 scripts/test-local.py -p daw-ui -- midi`. On the owner's computer, run other cargo commands through `~/Desktop/Rustie-launch-plan/rusty-cargo`; the worktrees share one build folder.

Write the test first and see it fail. Don't delete, weaken or ignore a test to make a change pass. Look at the running app when you change what a user sees.

## Deliver

- Review before GitHub: get an independent read-only review of the exact local commit, fix what it finds, and have the new commit rechecked until it is approved. Then push and open one draft pull request per branch. Hosted checks start again after every push to a pull request, so send fixes together. You may push a branch without a pull request to save unfinished work. Merge only with an approval, green CI and authority to merge. Never force push.
- Install only from merged `main`, in a clean worktree, with `scripts/install-rusty-local.sh`. Then check `rusty --version` and open the app once.
- Don't change the computer's sound settings, spend money, publish, or touch user projects without the owner's permission.
- Never copy another product's artwork, sounds, code or trade dress. Check files and reports for private details and secrets before you push them.
- Add user-visible changes to `CHANGELOG.md`.
- Write `docs/agent-reports/YYYY-MM-DD-short-task-report.md` from [the template](docs/AGENT_REPORT_TEMPLATE.md), with all seven sections.

Say exactly what you checked. Compiling, automated tests, a look at the running app, hardware and listening are different evidence. Only the owner can accept how something sounds or feels. Say **not tested** where that is true.

## Rusty launch bar chart

For the Rusty bar chart and new launch work, use the [Launch Queue](docs/launch-progress/README.md) and its [162-brief roster](docs/launch-progress/roster.json). Report current assignments as **Queue NN** plus the exact title, including the word Queue (for example, **Queue 01**). Earlier IDs are historical references, not assignments or transferable scores. Do not select work or clear holds from the chart. Report dated evidence and distinguish merge, installed verification, and owner acceptance.
