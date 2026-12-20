# DevSkim alert cleanup, 20 December 2026

## 1. What I implemented

The DevSkim workflow now runs a filter before uploading code-scanning results. The filter recognizes reviewed matches against specific provenance fields, public license permalinks, and LV2 and SVG identifiers. It checks the source line and the scanner's reported match before omitting a result.

| File | Change |
| --- | --- |
| `.github/workflows/devskim.yml` | Tests the filter and uploads its SARIF output. |
| `scripts/filter-devskim-sarif.py` | Filters matches by rule, exact path and source context. |
| `scripts/tests/test_filter_devskim_sarif.py` | Checks that the filter preserves findings in unapproved fields, for different tools and rules, and on an HTTP request with the same host as a namespace. |

## 2. Current state

| Reviewed finding | Omitted results |
| --- | ---: |
| Revision IDs and checksums flagged as credentials | 704 |
| LV2, SVG and test identifiers flagged as insecure URLs | 42 |
| Public GitHub license permalinks flagged as credentials | 2 |
| **Total** | **748** |

The baseline and the final raw DevSkim scans reported the same 802 findings. The filtered SARIF retains 54. This pass changes the CI reporting and has no end-user interface change.

## 3. Verification

| Check | Result |
| --- | --- |
| DevSkim CLI 1.0.90 with the CI workflow's scan scope and ignore globs | Both raw scans contain the same 802 results by rule, file and line. |
| `python3 scripts/filter-devskim-sarif.py <raw.sarif> <filtered.sarif>` | 748 reviewed matches omitted and 54 original results retained. |
| `python3 -m unittest discover -s scripts/tests` | 28 tests passed, including three filter tests. |
| `python3 -m unittest discover -s tools/content` | 33 tests passed. |
| Workflow YAML and `git diff --check` | Upload input matches the filter output. No whitespace errors. |

This change affects only CI reporting. Rust builds, GUI behavior and physical audio were outside the verification scope.

## 4. Known limitations

GitHub returned HTTP 403 for the authenticated code-scanning alerts API. The local DevSkim comparison cannot establish the number that GitHub will close after a default-branch scan. The CodeQL configuration is unaffected and its results were outside this pass.

## 5. Remaining work

The 54 DevSkim results include 22 comment warnings, 10 warnings about legacy hash references in the content tools, 13 C and C++ API warnings, three digest test vectors, and six findings across the site and shell scripts. Check the flags in the plug-in host and stretch shim first to see which call sites need code changes and regression coverage.

## 6. Git state and deliverables

- Worktree `/workspace/scratch/rusty-alert-cleanup` on `codex/security-alert-quick-wins`, based on `6bb1ebafd07676a10a50ce539af79162ba01cb7d`.
- Changes are local and uncommitted. No push, pull request or GitHub alert dismissal was made.
- Raw and filtered local scan files are in `/workspace/scratch/rusty-scan/`. Only aggregate scan counts and reviewed public literals are included in this report and patch.

## 7. Handoff

Use `filtered-after.sarif` to investigate the remaining local results. Keep exceptions tied to reviewed source context. Once the workflow runs on the default branch, confirm that GitHub updated the corresponding DevSkim alert states and check the CodeQL count separately.
