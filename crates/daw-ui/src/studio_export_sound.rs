// SPDX-License-Identifier: GPL-3.0-or-later
//! What a render sounds like. An export, a bounce and a freeze work on a copy of
//! the song. It gets what each plug-in is set to now: the state the plug-in has,
//! also while the song is stopped, and the values from Rusty's card that no state
//! holds yet. The open song, its undo steps and what counts as unsaved stay.

use super::*;
use daw_core::plugin_state::PendingPluginValues;

impl Studio {
    /// Ask the plug-ins of the `heard` channels and store their sound in `render`.
    /// One that does not answer is named, and the render must not start: without
    /// its settings the file would have an older sound. With a plug-in that stays
    /// silent the window waits for `STATE_TIMEOUT`, as a save does.
    pub(super) fn take_plugin_sounds(
        &mut self,
        render: &mut Project,
        heard: &HashSet<u64>,
    ) -> Result<(), String> {
        if self.plugin_starts.closing.is_some() || self.plugin_starts.removals.waiting() {
            return Err(
                "rusty is still keeping your plug-in settings. try again in a moment.".into(),
            );
        }
        // Play may be asking the same plug-ins.
        self.plugin_starts.asking.pause();
        let runs = self.current_audio_driver().is_some();
        let mut silent = Vec::new();
        let mut pending = Vec::new();
        for track in &mut render.tracks {
            if !heard.contains(&track.id) || track.frozen.is_some() {
                continue;
            }
            let (id, name) = (track.id, &track.name);
            let mut each = |insert: &mut ClapLiveInsert| {
                if !insert.enabled {
                    return;
                }
                let mut values = self.unsaved_plugin_values(id, insert);
                // One that continues from another state still has what undo or a
                // preset of Rusty's own has replaced.
                if let Some(runtime) = self.running_insert(id, insert)
                    && runs
                    && *runtime.continues.borrow() == insert.state
                {
                    let untaken = runtime.control.untaken_params();
                    let held = insert.state.is_some();
                    let asked = capture_for_copy(
                        insert,
                        self.sample_rate,
                        runtime,
                        Some(&self.plugin_manager),
                    );
                    if asked.is_err() || held && insert.state.is_none() {
                        silent.push(format!("{} on {name}", plugin_name(insert)));
                        return;
                    }
                    if insert.state.is_some() {
                        values.retain(|(id, _)| untaken.contains(id));
                    }
                }
                if !values.is_empty() {
                    pending.push(PendingPluginValues {
                        track: id,
                        insert: insert.uid,
                        bundle: insert.bundle.clone(),
                        class_id: insert.class_id.clone(),
                        values,
                    });
                }
            };
            track.live_inserts.iter_mut().for_each(&mut each);
            for rack in &mut track.racks {
                rack.visit_plugins_mut(&mut |insert, _instrument| each(insert));
            }
        }
        if !silent.is_empty() {
            return Err(format!(
                "nothing was rendered: {} did not hand over the latest settings. press play, check the sound, then try again.",
                silent.join(" and ")
            ));
        }
        render.pending_plugin_values = pending;
        Ok(())
    }
}
