# Rusty agent report · 26 December 2026 · Channel arrow scrolling

## 1. Change

The compact Channel arrows now send their scroll request after the device controls finish drawing. A nested egui scroll area previously consumed the pending horizontal request before the enclosing strip could use it. The change touches the timing of the existing request in `studio_channel.rs`. The current wheel, reveal, drag and device-order paths still apply. The test in `studio_channel_tests.rs` opens a compact Channel with nested device controls and clicks both painted arrow buttons.

## 2. Desktop observation

On installed 3a61706e77e3 at 1280×800, the right arrow’s tooltip appeared under the measured pointer but clicking left the same cards visible. Shift+wheel over the same strip revealed LSP and Balance. To repeat the check, open a track with Input, Utility, LSP and Balance in Channel, then narrow the window until Balance is hidden. Click the right arrow, click the left arrow, and scroll horizontally over the strip. The original machine captures are kept in the local handoff and are unavailable from this repository. With shorter 100 ms button presses, the baseline repeated the failure. The matched release candidate 6e8f187b45f4 revealed LSP and Balance using the right arrow. The left arrow returned to Input and Utility, and Shift+wheel still revealed Balance. The measured pointer was x979, y382. A first, too-long press was discarded because it exceeded the egui click duration.

## 3. Verification

The new regression failed on the original code at the right-arrow assertion. The command `python3 scripts/test-local.py -p daw-ui -- channel_tests` reported 12 passed and zero failed across the matching test names, including both arrow directions and the prior horizontal-wheel case. Format, source layout, license compliance, 85 script tests and diff whitespace checks passed. The release replay uses the ordinary Channel on an isolated screen with a disposable project. Its audio is outside this scope.

## 4. Limits

This check covers the compact track Channel strip. Owner desktop judgments, hardware playback and remaining plug-in and preview qualification still belong to their respective briefs.

## 5. Next acceptance step

Use the paired build through the normal delivery process. Open the Channel at a width that hides a later device, click the right arrow to reveal it, click the left arrow to return, and check horizontal wheel scrolling separately.

## 6. Deliverables

Branch `codex/q19-channel-arrow`. Product candidate `6e8f187b45f49f8a9bd12ba4d85edd436685a08a`. The code, regression, changelog and this report are included. Discardable projects, screenshots, build logs and machine paths stay in the local evidence directory.

## 7. Handoff

Use the Queue 19 matrix to keep this defect separate from the Session Loop shortcut scope, the OLED breakpoint and existing wheel persistence. Keep the rack Add decision with the owner. Preserve the running install until the tested replacement is authorized.
