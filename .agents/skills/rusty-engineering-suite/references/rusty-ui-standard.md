# UI and UX standards

Review or implement Rusty DAW interface consistency, usability, responsiveness, accessibility and design-token compliance.

## Workflow
1. Inspect the actual UI stack, existing screenshots, component definitions and brand tokens. Do not assume React, web CSS, or a specific Rust toolkit. Prefer current documented tokens; treat orange/dark as a proposed direction if not confirmed in code.
2. Map DAW workflows: transport, arrangement, mixer, editing, routing, plugin controls and settings. Prioritize readable hierarchy, dense but uncluttered controls, predictable keyboard focus/shortcuts, discoverable state and undo.
3. Specify reusable tokens for semantic color, spacing, text, control sizes, state and motion. Check contrast, scaling, clipping, focus and non-color state cues. Preserve native audio behavior and avoid UI work on realtime threads.
4. Propose before/after screenshots or layout specs and component-level changes; keep style changes isolated from engine changes. Validate at representative window sizes and scale factors, including compact view.
5. Report concrete issues with screenshots/files, severity and acceptance criteria. Confirm rendering and interactions on Linux when available; mark untested paths.
