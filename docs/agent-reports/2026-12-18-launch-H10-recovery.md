# H10 · Startup recovery · 18 December 2026

## Implementation

The startup list in `studio_persistence.rs` uses the approved H08 v1 Recover Session composition. Select a row to inspect the available actions. A live session offers its existing saved project read-only when available. The list identifies an older usable autosave if a newer one failed validation. It reuses the startup scan and existing actions. No extra autosave reads during painting.

After a successful open the dialog closes so the recovered project is immediately accessible. Other sessions retain their locks. Cancellation and failed opens leave the selected row available. Recover & Save As checks the normalized folder destination before switching projects, including when that destination is the currently open read-only file. An existing file or symlink is rejected. This check is a preflight and cannot prevent a competing process creating a file later during the background save.

Newer-format files can open read-only even when they cannot be saved. Recovery distinguishes viewing from a failed load, retains the newer-version warning and avoids an automatic lossy save. The loader in `studio.rs` exposes the viewing result while preserving the original writability check for other callers.

## Screens and checks

Private captures compare the original dialog and the compiled four-row view at 1280 × 800, 1540 × 940 and 1920 × 1080. The dialog uses the native palette, type and keys, 62-point rows and a focus outline. Rows scroll and actions wrap at narrow widths. A private profile exercised live ownership, damaged and missing files, cancellation, recovery, Dismiss and Discard. Save As produced a separate project with the copied WAV, verified from its project folder. Tests in `studio_backup_tests.rs` exercise the visible fallback, keyboard selection, Escape, focus and unchanged lock and file bytes. See the local H10 handoff for revision-specific checks, screenshots and review.

## Limits and handoff

The repeat after Dismiss is intentional. The trigger in the owner's original project is unconfirmed. Dirty projects, autosave rotation, session lock policy, project format, File → Recover Autosave, audio engine and plug-in hosting are outside this presentation change. The demo content and timestamps in H08 were examples. Rusty displays real session data. Use the H11 installed-build replay for integrated evidence. Physical audio and owner acceptance remain separate.
