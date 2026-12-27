// SPDX-License-Identifier: GPL-3.0-or-later

//! Interface map for the mixing and mastering tools (MF01).
//!
//! Later tools extend the services listed here. They do not add a second
//! planner, renderer, rack inserter or apply path. This module adds no surface.
//!
//! Located:
//! - recipe planning: `plan_recipe` in `daw-core/src/mastering.rs`
//! - recipe apply: `apply_recipe` in the same file
//! - guarded insert: `apply_mastering_assist_chain` in
//!   `studio_mastering_assist.rs`. The `mix_mf01_` tests in
//!   `studio_mastering_assist_mix_tests.rs` exercise an unverified result, a
//!   repeated apply, one undo, a result made stale by that undo, and a
//!   native save and reopen of the project. A repeated apply is refused because a
//!   successful apply clears the stored result.
//! - manual recipe apply: `apply_recipe_now` in `studio_mastering.rs`, owned by
//!   the mastering UI. It checks `insert_lock_reason`, then applies to the open
//!   project through `mix_plan::apply`
//! - test-only apply: the `mastered_studio` helper in the
//!   `master_export_guard_tests` module of `studio_export_dialog.rs`. It changes
//!   a new test project
//!
//! Also covered by `mix_mf01_` tests: a direct project edit that history has
//! observed makes a result stale, and a fresh scan of the edited project can be
//! applied. `apply_mastering_assist_chain` syncs history before it compares
//! fingerprints, so an edit that history had not yet observed is refused too.
//! Setting a reference changes neither the project nor its history.
//!
//! `daw-core/src/mix_plan.rs` holds:
//! - the registry of 20 tool IDs; every ID is incomplete and hidden
//! - `Edit`, one proposed change, and `apply` for a change that needs no scan.
//!   Recipe planning delegates to `plan_recipe`
//! - `Plan`, a previewed `Edit` with its `ScanKey`. `Plan::apply` compares the
//!   current key, replans and compares the preview before it changes anything
//!
//! The assistant's insert builds both `ScanKey`s with `master_scan_key` and
//! applies through `Plan`. `mastering_assist_fingerprint` covers history
//! revision, project generation, region and sample rate, and stays the only
//! content fingerprint. Manual recipes use `mix_plan::apply`.
//!
//! Services later writers reuse, in `daw-ui/src`:
//! - undo history: `ProjectHistory::sync` captures the start of a change.
//!   `observe` commits it when the gesture ends. `history_step` restores one
//!   recorded change at a time (`studio_history.rs`).
//! - raw keyboard inserts: `insert_effect_from_library_keyboard` in
//!   `studio_mastering.rs` requires a selected track or master and checks
//!   `insert_lock_reason`. It delegates to `add_builtin_effect` in
//!   `studio_devices.rs`. Its `add_builtin_effect_at` checks the lock and
//!   available slots. A successful single-device change uses normal project
//!   history. This route cannot plan or confirm a multi-device recipe.
//! - saved master variations: `request_master_variation` in `studio_mastering.rs`
//!   checks `mastering_capture_active` and read-only state, validates with
//!   `master_variation_effects`, and asks for confirmation on a nonempty rack.
//!   `apply_variation_now` rechecks the guards before `apply_master_variation`.
//!   One history step undoes the applied preset. A pending request alone does
//!   not change the rack. See `mix_mf01_master_variation_waits_until_the_take_ends`.
//! - cancellation: `cancel_mastering_assist` in `studio_mastering_assist.rs`
//!   calls `AssistState::cancel` to signal the scan and verification jobs,
//!   detach the receiver and clear audition state. This does not edit the
//!   project or consume an undo step. Reference measurement has its own cancel.
//! - local file measurement, for a reference or an output file:
//!   `start_assist_measurement` and `cancel_mastering_assist_reference`
//!   (`studio_mastering_assist.rs`)
//! - master drop entry point: `apply_master_drop` (`studio_sends.rs`). A
//!   mastering chain goes to `request_recipe`, which either holds a pending
//!   confirmation or calls `apply_recipe_now` (`studio_mastering.rs`), and
//!   that applies through `mix_plan::apply`
//! - export rendering: `render_offline_observed` and
//!   `render_offline_aligned_observed` from `daw_engine::offline`, called in
//!   `studio_export.rs`; the WAV bounce functions there are
//!   `render_mix_to_wav` and `render_mix_to_wav_compensated`
//! - decoded bounce: the upstream test
//!   `mastered_export_matches_playback_and_the_final_file_is_measured_after_resampling_dither`
//!   decodes a resampled, dithered WAV. `mix_mf01_reopened_apply_bounces_identically`
//!   compares decoded float samples after reloading project bytes in a fresh
//!   Studio. It does not exercise the file dialog.
//! - matched loudness before and after audio: `audition_pcm`
//!   (`studio_mastering_assist.rs`)
//! - history observation before a scan: `start_mastering_assist_range`
//!   calls `history.sync` before it fingerprints the project
//!
//! Open gaps:
//! - `registry()` grants no destination: every tool ships incomplete, so none
//!   is displayed or admitted. `Tool::intended` records the access and targets
//!   of each ID. Its finer limits, such as bass only, are not checked there
//!
//! Contracts (symbol; unit; fixture; limit):
//! - `mix_plan::Scope`; a stable `RecipeTarget` and an optional region as (first
//!   frame, frame count); `mix_mf01_master_scan_key_changes_with_each_input`;
//!   refuses empty and overflowing regions, but does not compare a region with
//!   the project length
//! - `mix_plan::ScanKey`; `content` is an opaque fingerprint and `sample_rate`
//!   is in Hz. ScanKey::new rejects zero Hz. The caller must supply the current
//!   values when checking an earlier scan.
//! - `mix_plan::Plan`; one edit and its previewed `RecipePlan`;
//!   `mix_plan_tests.rs`; recipe edits only
//! - `apply_mastering_assist_chain`; the master chain of one verified scan;
//!   `mix_mf01_unobserved_edit_refuses_stale_apply` and
//!   `mix_mf01_take_refusal_ignores_pending_edit`; requires the assistant's own
//!   verification, then inserts through a `Plan` created at apply time, so the
//!   `ScanKey` comparison, not the preview, detects drift since the scan; not
//!   run on hardware or checked by listening
//! - `Studio::apply_master_drop`; a library item dropped on the master; lock and
//!   take refusals are reported in `status`; a recipe goes through
//!   `request_recipe`, which reports a planner refusal in `error`; later writers
//!   reuse this handler
//!
//! Layout: the brief names `studio_mix/bindings.rs`. This flat file follows the
//! `studio_<part>.rs` rule and the permitted module declaration form.

use daw_core::RecipeTarget;
use daw_core::mix_plan::{Refusal, ScanKey, Scope};

/// The key of a master-chain scan. `content` is the assistant's own fingerprint.
pub(super) fn master_scan_key(
    content: u64,
    region: Option<(u64, u64)>,
    sample_rate: u32,
) -> Result<ScanKey, Refusal> {
    ScanKey::new(
        Scope::new(RecipeTarget::Master, region)?,
        content,
        sample_rate,
    )
}

#[cfg(test)]
#[path = "studio_mix_bindings_tests.rs"]
mod tests;
