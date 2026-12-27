# D-Bus dependency update · 27 December 2026 · Codex

## 1. Change

[The dependency check](https://github.com/TheGoldiestGoldy/Rusty/actions/runs/52127262157/job/161185590496) identified zbus 5.19.0 on the shared main lockfile. [RUSTSEC-2026-0724](https://rustsec.org/advisories/RUSTSEC-2026-0724) describes interrupted D-Bus service. [Upstream #2251](https://github.com/z-galaxy/zbus/pull/2251) and the 6.9.0 release notes document the fix. The release declares Rust 1.89, matching the workspace minimum.

The dependency-only build failed at both removed blocking API imports. The RTKit system-bus fallback and ALSA session-bus reservation now drive the native zbus futures with its default block_on. The direct scheduler path, priority clamp, method arguments, two-second reservation method timeout, card ownership checks and callback code are unchanged. The zbus runtime provides a helper for a live reservation between calls.

## 2. Observations

The private bus holder yielded a card, refused others and reclaimed one after release. A short-lived thread reserved synthetic card 95 through reserve(). After joining it, a separate client received the Held refusal to RequestRelease and confirmed the name was still owned. Dropping the last handle on the receiving thread cleared ownership within the bounded observation period. No application thread was driving the creator's runtime during the probe.

The private RTKit service exercised the production request_rtkit helper directly. Expected arguments returned GrantedRtkit or an AccessDenied refusal mapped to NotGranted. A separate test process with an absent private socket returned NotGranted. No scheduler invocation or test-thread environment mutation. The runner sets the bus addresses before starting each test process and imposes 30-second and 15-second limits after compilation.

## 3. Author verification

Used Rust 1.97.0 and cargo update -p zbus@5.19.0 --precise 6.9.0. The pinned cargo-deny 0.22.2 archive matched the CI checksum. All four checks passed against advisory database a2b2d223778c83426a56eee2f20ae3eb3127c50e, including the new advisory. Dropped obsolete 0370, 0371 and 0372 ignores with their dependencies. The existing ttf-parser mitigation and licensing policy remain. Regenerated notices and dependency inventory with the repository generator.

The original candidate passed cargo check --locked -p daw-engine, scripts/test-alsa-reservation.sh (4 passed), cargo test -p daw-engine --release --locked --test rt_no_alloc (99 passed, one ignored), cargo clippy --workspace --all-targets --locked -- -D warnings, formatting, notice verification, source layout, licence checks, diff whitespace and 92 script tests.

After review, scripts/test-alsa-reservation.sh passed six private-session tests and one separate offline test in each of three runs. Workspace Clippy passed again and the release rt_no_alloc rerun passed 99 with one ignored. The new cases supersede the copied-expression probe. cargo tree --locked --workspace -e features -i zbus confirmed default-rt and no tokio feature. The pinned dependency gate, formatting, layout, licence and whitespace checks passed again.

## 4. Limits

No hostile traffic, real scheduling grant, hardware, owner desktop, listening, installed build or full workspace test run. No evidence of exploitation is inferred. The existing lockfile still triggers yanked warnings for owned_ttf_parser 0.25.1 and serde, serde_core and serde_derive 1.0.229. Duplicate versions and unused licence allowances also warn.

## 5. Next checks

Review the isolated upgrade, then run hosted CI if approved. Recheck dependent branches against integrated main after coordinator action.

## 6. Git state

Local candidate codex/zbus-2026-0724 from 8b653f53036a72bc332fb828e3ce1bac4331f603. No Queue 19 changes included.

## 7. Handoff

Independent review pending. Integration remains with the existing coordinator.
