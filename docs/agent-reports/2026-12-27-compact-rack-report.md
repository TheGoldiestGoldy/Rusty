# Queue 19 — Close only unmatched desktop and hardening cases

Partial · Codex · 27 December 2026 UTC · isolated Rusty cloud checkout

## 1. What I implemented

Bound the existing rack add effect popup to 60% of the egui content height and allow vertical scrolling in studio_rack_editor.rs. The plug-in option, effect order and dispatch are unchanged. Added coverage in studio_rack_structural_editor_tests.rs and studio_channel_tests.rs and updated CHANGELOG.md. The private matrix was unavailable. The 26 December Channel report reserves the rack Add decision for the owner. This fixes access to existing choices only.

## 2. Current state and real screenshots

The author tested a local debug build, separate from the paired installed build. Built with cargo build --locked -p daw-ui on the product diff over 8b653f53 (the title shows the base). Debug binary SHA256 c0f3ebd312a0e6e80c06421e3d7fe94a34bcbf6b04f85f699a0db0c4bc4bdb0d. In Xvfb 1280×800, launch daw-ui --project with an empty audio track containing a two-chain audio rack. Open Channel, expand Second, scroll the card, open add effect and wheel down. Click tuner once. Edit → Undo removed it and Edit → Redo restored it. Save wrote one Tuner. On restart dismiss recovery and expand Second to see it again. Screens in the private evidence package are q19-{menu,added,undo,redo,reopened}.png.

On a separate empty track with EQ8, Gate, Delay and Utility, right (979,382) revealed Delay, left (948,382) restored Input, and Shift+wheel over the header after window focus revealed Utility. See q19-{start,right,left,wheel}.png. An initial unfocused Shift attempt did not move.

## 3. Author verification

Before the popup patch, the compiled egui pointer test failed with missing rack text "tuner" at 640×400 logical points after wheel input. Afterward the test exercises 1280×800 at 1× and 2×, disabled menus, chain identity, one history entry, Undo, Redo and JSON reopen. The Channel test also checks unchanged device order. Source layout, license compliance, formatting, diff whitespace and 92 script tests passed. scripts/test-local.py could not create the bubblewrap UID map or /dev/snd mount. Direct Cargo tests used a cloud machine without /dev/snd.

Workspace Clippy passed with --all-targets --locked -- -D warnings. I extracted Debian lv2-dev headers to disposable storage and linked the existing system liblilv for the build only. Eight worker failures fell to one after cargo build --locked -p daw-plugin-host. Rebuilding the stale sidechain fixture with cargo build --locked -p rusty-test-clap cleared the last failure. Final cargo test -p daw-ui --locked -- channel_tests rack_ discovery passed 217, failed 0, ignored 5. cargo test -p daw-engine --release --locked --test rt_no_alloc passed 99, failed 0, ignored 1.

After review, the author reran cargo test --locked -p daw-ui -- compact_rack_add compact_channel_arrows (2 passed), workspace Clippy, format, source layout, license and diff checks. At both scales the test also scrolls from Tuner back to the first plug-in choice, checks ChoosePlugin for chain 3 with instrument false and confirms the menu closes. No plug-in is launched.

## 4. Known issues and limitations

Debug startup overflowed the default audio boot thread stack. Retried with RUST_MIN_STACK=33554432 and a 64 MiB process stack. A virtual Pulse sink showed a stopped callback warning. No sound or hardware conclusion. Automated discovery tests cover compatible selection and stale inspection, not owner discovery. Disabled editor coverage is not a recording session. Full workspace tests, vendor Surge XT, physical I/O, listening, owner Add preference and Queue 11/18 acceptance remain unverified.

## 5. Next priorities

Independent review, CI and authorized integration. Repeat on the paired installed build and resolve the private matrix with the owner. Keep the published 50% unchanged. Reassess 75% only after substantial merged coverage is verified.

## 6. Git state and deliverables

Branch codex/q19-remaining-desktop-2026-12-27. Base 8b653f53036a72bc332fb828e3ce1bac4331f603. Product and test commit d70ac157b18cb748711f14cd592b81e769bf6875, tree f82bf331e4c19decef3129ecea7717d211bfcf3f. Report follows separately. Local commits only. No installation or merge. Cloud filesystem 32 GB, about 18 GB free, isolated checkout target about 21 GB including preloaded cache.

## 7. Next-agent handoff

The independent reviewer approved the narrow product and test changes at 68a1f7bacec926d08e16ae51d29dad82e64b97ce (tree 56b4ca77774cfa56b57fd263558dc33fe9414c87) by read-only inspection. The author ran the tests. The reviewer requested report corrections and a plug-in menu regression. The existing coordinator retains integration authority. The private matrix and the owner’s rack Add product decision remain open.
