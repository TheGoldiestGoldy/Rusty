# Rusty agent report · 2026-12-10 · Brief 201 freeze and bounce follow-up

> Status: implementation with focused regression coverage. The independent review, hosted checks, merged revision, installation and owner acceptance are tracked separately in the numbered launch handoff.

## 1. What changed

- Arrangement editing and recording reject frozen tracks before clip moves, record-arm changes, capture and MIDI publication. An audio take finalized after its target becomes frozen stays available as a WAV. Session slot editing remains available.
- Project Open and boot prepare frozen WAVs with other audio sources. Project-relative references take precedence. Earlier project-prefixed paths can fall back to their matching local media path within the project.
- Whole-track and group bounce starts include audio positioned before the nominal clip tick by signed calibration. Explicit selection and loop bounds retain their authored positions.

## 2. Observable behavior

The acceptance fixtures use generated clips and WAVs with known first-sample placement. They check the pending render range, published clip placement, decoded PCM, and Open/boot diagnostics. No visual styling changed.

## 3. Verification

The six test-first cases reproduce the reported paths at base `3a97dc1ee7d15f0d044744e6d2e12ad9bdec9e49`. The repaired fixture set uses the normal editing, recording, project load and track print entry points. Run `rusty-cargo +1.97.0 test --locked -p daw-ui brief201 -- --test-threads=1` from the implementation checkout. See the exact-head CI and brief 201 evidence for final qualification results.

## 4. Owner acceptance

The installed-app smoke and automated PCM checks are separate from physical listening, a live keyboard check and measured CPU behavior on the owner’s setup.

## 5. Remaining verification

Follow the brief 201 launch handoff for independent exact-head review, required CI, merged-main paired installation and any outstanding owner gates.

## 6. Source delivery

The scoped patch changes the studio loader, Arrangement move guard, audio and MIDI recording entry points, MIDI capture, and the track print planner, plus the regression tests. Fixtures contain only generated test data.

## 7. Handoff

Use the numbered brief 201 resume handoff for the current candidate, verification and evidence. The 260 launch decision is separate.
