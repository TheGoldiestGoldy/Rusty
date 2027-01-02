// SPDX-License-Identifier: GPL-3.0-or-later
//! What a render sounds like. An export, a bounce and a freeze work on a copy of
//! the song. It gets what each plug-in is set to now: the state the plug-in has,
//! also while the song is stopped, and the values from Rusty's card that no state
//! holds yet. The open song, its undo steps and what counts as unsaved stay.
//!
//! A bounce or a freeze goes into the song when it is done, unless the song was
//! edited meanwhile. `PrintSounds` tells an edit from a sound that the song only
//! took over from a plug-in, as it does at Play.

use super::*;
use daw_core::plugin_state::{PendingPluginValues, PluginStateBlob};

/// Track and insert uid.
type InsertAt = (u64, u64);

/// The plug-in sounds of a bounce or a freeze, and which of them the song has
/// taken over since it began.
pub(super) struct PrintSounds {
    /// The states that the render was made from.
    had: HashMap<InsertAt, Option<PluginStateBlob>>,
    /// Plug-ins that he has set since, as far as Rusty knows.
    set: HashSet<InsertAt>,
    stored: HashMap<InsertAt, StoredSound>,
}

struct StoredSound {
    before: Option<PluginStateBlob>,
    after: Option<PluginStateBlob>,
    class_id: String,
}

impl PrintSounds {
    pub(super) fn new(render: &Project) -> Self {
        let mut had = HashMap::new();
        for track in &render.tracks {
            visit_inserts(track, |insert| {
                had.insert((track.id, insert.uid), insert.state.clone());
            });
        }
        Self {
            had,
            set: HashSet::new(),
            stored: HashMap::new(),
        }
    }

    /// He has set something in this plug-in, or it may be so.
    pub(super) fn set(&mut self, at: InsertAt) {
        self.set.insert(at);
    }

    /// The song has taken over what a plug-in sounds like. That is an edit only if
    /// he has set the plug-in since, and the render has another sound of it.
    pub(super) fn stored(
        &mut self,
        at: InsertAt,
        before: &Option<PluginStateBlob>,
        insert: &ClapLiveInsert,
    ) {
        if self.set.contains(&at) && self.had.get(&at).is_some_and(|had| *had != insert.state) {
            return;
        }
        let stored = self.stored.entry(at).or_insert_with(|| StoredSound {
            before: before.clone(),
            after: before.clone(),
            class_id: String::new(),
        });
        // Otherwise undo or a preset of Rusty's own came between.
        if stored.after == *before {
            stored.after.clone_from(&insert.state);
            stored.class_id.clone_from(&insert.class_id);
        }
    }

    /// Bring `song`, a copy from when the render began, up to date with what was
    /// taken over. What still differs from it is an edit.
    pub(super) fn follow(&self, song: &mut Project) {
        for track in &mut song.tracks {
            let id = track.id;
            let mut each = |insert: &mut ClapLiveInsert| {
                if let Some(stored) = self.stored.get(&(id, insert.uid))
                    && stored.before == insert.state
                {
                    insert.state.clone_from(&stored.after);
                    insert.class_id.clone_from(&stored.class_id);
                }
            };
            track.live_inserts.iter_mut().for_each(&mut each);
            for rack in &mut track.racks {
                rack.visit_plugins_mut(&mut |insert, _instrument| each(insert));
            }
        }
    }
}

impl Studio {
    /// Ask the plug-ins of the `heard` channels and store their sound in `render`.
    /// One that does not answer is named, and the render must not start: without
    /// its settings the file would have an older sound. With a plug-in that stays
    /// silent the window waits for `STATE_TIMEOUT`, as a save does. `job` is the
    /// verb for the render: "export", say.
    pub(super) fn take_plugin_sounds(
        &mut self,
        render: &mut Project,
        heard: &HashSet<u64>,
        job: &str,
    ) -> Result<(), String> {
        if self.plugin_starts.closing.is_some() || self.plugin_starts.removals.waiting() {
            return Err(format!(
                "can't {job} yet: rusty is still keeping your plug-in settings. try again in a moment."
            ));
        }
        // Play may be asking the same plug-ins.
        self.plugin_starts.asking.pause();
        let runs = self.current_audio_driver().is_some();
        let streams = self.running_callback().is_some();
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
                if let Some(runtime) = self.running_insert(id, insert)
                    && runs
                    && self.plugin_starts.speaks_for(insert, runtime, streams)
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
                        // Its name as it stands on its box.
                        let plugin = self.plugin_manager.scanned_name(insert);
                        silent.push(format!("{plugin} on {name}"));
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
        let names = match silent.as_slice() {
            [] => None,
            [one] => Some(one.clone()),
            [first, second, third, more @ ..] if !more.is_empty() => Some(format!(
                "{first}, {second}, {third} and {} more",
                more.len()
            )),
            [first @ .., last] => Some(format!("{} and {last}", first.join(", "))),
        };
        if let Some(names) = names {
            let them = if silent.len() == 1 { "it" } else { "them" };
            return Err(format!(
                "can't {job}: {names} did not answer. press play and try again, or turn {them} off."
            ));
        }
        render.pending_plugin_values = pending;
        Ok(())
    }

    /// Before a freeze: the running plug-ins of the channel end with it, and
    /// unfreeze brings them back from the song. Store what they sound like now, but
    /// nothing that was undone. Parked ones stay, and the next Play asks them.
    pub(super) fn keep_sounds_for_unfreeze(&mut self, id: u64) -> Result<(), String> {
        let callback = self.running_callback();
        let Some(track) = self.project.track_mut(id).filter(|_| callback.is_some()) else {
            return Ok(());
        };
        let rate = self.sample_rate;
        let unkept = capture_track(
            track,
            &self.live_plugin_runtimes,
            &self.live_plugin_controls,
            |insert, runtime| {
                let starts = &mut self.plugin_starts;
                if !starts.speaks_for(insert, runtime, callback.is_some()) {
                    return Ok(());
                }
                let manager = Some(&self.plugin_manager);
                capture_insert(starts, insert, rate, runtime, callback, manager)
            },
        );
        if unkept.is_empty() {
            Ok(())
        } else {
            Err(unkept.join("; "))
        }
    }
}
