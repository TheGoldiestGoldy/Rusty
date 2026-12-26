# Rusty Agent Report: 26 December 2026 / Cold multisampler gain

## 1. Change
Initialize the multisampler gain smoother from saved gain and default volume/expression. Later smoothing still uses the existing render path. No source audio, SFZ or gain table edits.

## 2. Observable behavior
With the Q18 gain already loaded, the installed Growlybass Excessive note-on reached full scale for about 2 ms. An isolated constant-sample regression measured the first block at 0.498 instead of the expected 0.036.

## 3. Verification
The focused multisample suite passed 19 tests after the change, with no failures. Format, source layout, license and whitespace checks passed.

## 4. Limits
The fixed first-block regression is not hardware listening or a whole-catalogue peak guarantee. Existing random-layer cases remain separate.

## 5. Remaining verification
Run final CI and release RT checks, repeat the cold/warm control, and obtain independent review before integration.

## 6. Deliverables
Constructor change, first-block regression, changelog, and this report.

## 7. Handoff
Preserve the current installed pair until the reviewed replacement passes all gates. Confirm normal launcher, paired checksums, and a cold first note on the new install.
