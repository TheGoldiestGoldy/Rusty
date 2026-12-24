# Rusty agent report: 24 December 2026 / GitHub security alerts

> **Status:** Implemented. Alerts close after the scans run on `main`.
> **Agent:** Claude Code (Opus 5.6). Base `1a590d4d0f23`.

## 1. What I implemented

All 62 open alerts were read against the code. One pointed at a real defect.

| Alerts | Finding | Action |
| --- | --- | --- |
| CodeQL 824 | The drum kit creator's download name could add response headers if a kit manifest on disk was edited. | Fixed: the name is reduced to safe characters and content types come from a fixed table. Regression test added. |
| CodeQL 11–14 | Integer width in vendored Signalsmith code. | Not reachable: `ss_create` limits input to two channels and 384 kHz. Vendored files stay unchanged. |
| CodeQL 4, 15, 821 | `uid` read as a user ID. | It is a plug-in class ID or a rack slot number, not a secret. |
| DevSkim, Rusty's own code | Test vectors, checked C calls, local test servers, upstream SHA-1 metadata. | Reviewed inline exceptions with the reason. |
| DevSkim, vendored code | TODO comments and two bounded copies. | Reviewed exceptions in `scripts/filter-devskim-sarif.py`, limited to vendored folders. |

The two third-party workflow actions, DevSkim and the Rust toolchain installer, are pinned to commits, so a moved tag cannot change what CI runs.

## 2. Current state and real screenshots

No visible change.

## 3. Verification

The header test failed before the fix with an injected `Set-Cookie` header and passes after it. Full results are in the pull request.

## 4. Known issues and limitations

SHA-1 is still compared for downloads whose publisher offers nothing else. SHA-256 is computed and pinned for every archive.

## 5. What remains

The CodeQL findings in lines above without a code change, and two in `site/drums.js`, are dismissed on GitHub with a reason. The website file was not edited, because merging it would publish the site.

## 6. Git state

Branch `claude/security-alerts`. The pull request records the tested head.

## 7. Next-agent handoff

Fix a finding first. Use an inline `DevSkim: ignore` with a reason only when the code is already safe. Update pinned actions deliberately.
