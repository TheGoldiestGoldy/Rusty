# Rusty agent report: 24 December 2026 / Plug-in trust and safer saving

> **Status:** Implemented and tested with fixtures.
> **Agent:** Claude Code (Opus 5.6). Base `1a590d4d0f23`.

## 1. What I implemented

A `.rusty` project or a rack preset stores the full path of each plug-in. Rusty used to start that file with the user's full access as soon as the project opened, so a shared project folder could carry a program.

- `PluginManager::blocked_reason`, the one gate in front of every plug-in start, now refuses a bundle outside the scanned plug-in folders unless the user allowed it. Links are resolved, and `..` or relative paths are never trusted.
- Opening such a project names the plug-ins that stay off. Plug-ins → manager shows them as "not allowed" with an **allow** button. The choice is stored in `plugin-allowed.json`.
- `atomic_save_project` syncs the parent folder after the rename.

## 2. Current state and real screenshots

The manager gains one label and one button in the existing style. Not checked by eye in the running app.

## 3. Verification

New tests: bundles inside, outside, linked, allowed and no longer allowed; and a project that names an outside bundle, which starts no worker until it is allowed. Results are in the pull request. Test builds skip the check at start-up, because many existing tests use made-up plug-in paths; the permission tests turn it on themselves.

## 4. Known issues and limitations

This is a question about where a plug-in comes from, not a sandbox. An allowed or installed plug-in still has the user's full file access. Replacing the file at an allowed path keeps the permission.

## 5. What remains

The owner should try one project with a plug-in outside the usual folders.

## 6. Git state

Branch `claude/plugin-trust-durable-save`. The pull request records the tested head.

## 7. Next-agent handoff

Route any new way of starting a plug-in through `blocked_reason`. Do not add a second check.
