# Repository rulesets

`protect-main.json` is the ruleset for the default branch. GitHub keeps rulesets in its settings, not in the repo, so this file is the reviewed copy. To apply it: **Settings → Rules → Rulesets → New ruleset → Import a ruleset**, pick this file, then **Create**.

What it enforces on `main`, for everyone (no bypass, owner included):

| Rule | Why |
| --- | --- |
| No deletion | `main` can't be deleted by mistake |
| No force push | history on `main` can't be rewritten |
| Changes go through a pull request (0 approvals) | every change is visible and revertible; 0 approvals because the owner's account opens the agents' PRs and GitHub never lets an author approve their own PR |
| Required check `check` (the last job of the "Rust checks" workflow, which passes only when every other job did: fmt, strict Clippy, all tests, release allocation guard, licence bundle) | nothing merges unless the full suite passes |
| Merge or squash only | keeps merge history readable |

Pages and CodeQL are unaffected: they don't push to `main`.
