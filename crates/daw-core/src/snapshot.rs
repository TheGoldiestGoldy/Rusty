// SPDX-License-Identifier: GPL-3.0-or-later
//! Cheap, shareable copies of a project for undo history and background
//! saves. Each track is held behind an `Arc`; taking a new snapshot reuses
//! the `Arc` of every track that did not change, so a history of many small
//! edits stores each untouched track once, and a save thread can serialize
//! the snapshot while the editor keeps working on the live project.

use crate::{ClipKind, Project, Track};
use std::{collections::HashMap, path::PathBuf, sync::Arc};

/// A structural object identified independently of its position.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SnapshotObject {
    Track(u64),
    ArrangementClip { track: u64, clip: u64 },
    SessionClip { track: u64, scene: u64 },
    Scene(u64),
}

impl ProjectSnapshot {
    /// Derive a complete structural footprint for one atomic mutation.
    ///
    /// Changes outside the representable objects, including their ordering or
    /// dependent metadata, are rejected instead of being silently omitted.
    pub fn structural_footprint(
        before: &Self,
        after: &Self,
    ) -> Result<Vec<SnapshotObject>, &'static str> {
        let mut objects = Vec::new();
        for track in &after.tracks {
            if !before.tracks.iter().any(|old| old.id == track.id) {
                objects.push(SnapshotObject::Track(track.id));
            }
        }
        let old_scenes = before
            .meta
            .session
            .as_ref()
            .map(|session| session.scenes.as_slice())
            .unwrap_or(&[]);
        let new_scenes = after
            .meta
            .session
            .as_ref()
            .map(|session| session.scenes.as_slice())
            .unwrap_or(&[]);
        for scene in old_scenes {
            if !new_scenes.contains(scene) {
                objects.push(SnapshotObject::Scene(*scene));
            }
        }
        for scene in new_scenes {
            if !old_scenes.contains(scene) {
                objects.push(SnapshotObject::Scene(*scene));
            }
        }
        for old in &before.tracks {
            let Some(new) = after.tracks.iter().find(|track| track.id == old.id) else {
                continue;
            };
            for clip in &old.clips {
                if new.clips.iter().find(|other| other.id == clip.id) != Some(clip) {
                    objects.push(SnapshotObject::ArrangementClip {
                        track: old.id,
                        clip: clip.id,
                    });
                }
            }
            for clip in &new.clips {
                if !old.clips.iter().any(|other| other.id == clip.id) {
                    objects.push(SnapshotObject::ArrangementClip {
                        track: old.id,
                        clip: clip.id,
                    });
                }
            }
            for (scene, clip) in &old.session_slots {
                if new.session_slots.get(scene) != Some(clip) {
                    objects.push(SnapshotObject::SessionClip {
                        track: old.id,
                        scene: *scene,
                    });
                }
            }
            for scene in new.session_slots.keys() {
                if !old.session_slots.contains_key(scene) {
                    objects.push(SnapshotObject::SessionClip {
                        track: old.id,
                        scene: *scene,
                    });
                }
            }
        }
        let projected = before.project_objects(before, after, &objects)?;
        if !projected.same_as(after) {
            return Err("structural footprint does not cover atomic edit");
        }
        Ok(objects)
    }
}

/// The whole project, with tracks shared between snapshots.
#[derive(Clone, Debug)]
pub struct ProjectSnapshot {
    /// Every project field except `tracks` (kept empty here).
    meta: Arc<Project>,
    tracks: Vec<Arc<Track>>,
}

impl ProjectSnapshot {
    /// Project object changes from snapshots bracketing one atomic mutation.
    /// Conflicts and unrepresentable dependent metadata are rejected atomically.
    pub fn project_objects(
        &self,
        before: &Self,
        after: &Self,
        objects: &[SnapshotObject],
    ) -> Result<Self, &'static str> {
        use std::collections::HashSet;
        let mut selected = HashSet::new();
        if objects.iter().any(|o| !selected.insert(*o)) {
            return Err("duplicate projected object");
        }
        let get = |s: &Self, id| s.tracks.iter().find(|t| t.id == id).cloned();
        let launch = |s: &Self, id| s.meta.session.as_ref().and_then(|v| v.launch(id)).cloned();
        let mut result = self.clone();
        for object in objects {
            if let SnapshotObject::Track(id) = *object {
                if get(before, id).is_some() || get(&result, id).is_some() {
                    return Err("track baseline differs");
                }
                let added = get(after, id).ok_or("missing created track")?;
                if added.clips.iter().any(|clip| {
                    !matches!(
                        (added.kind, &clip.kind),
                        (crate::TrackKind::Midi, ClipKind::Midi(_))
                            | (crate::TrackKind::Audio, ClipKind::Audio(_))
                    )
                }) {
                    return Err("invalid seed clip kind");
                }
                for clip in added.session_slots.values() {
                    if launch(before, clip.id) != launch(after, clip.id)
                        || launch(before, clip.id) != launch(&result, clip.id)
                    {
                        return Err("dependent launch settings differ");
                    }
                }
                let pos = after.tracks.iter().position(|t| t.id == id).unwrap();
                let insert = after.tracks[pos + 1..]
                    .iter()
                    .find_map(|t| result.tracks.iter().position(|r| r.id == t.id))
                    .unwrap_or(result.tracks.len());
                result.tracks.insert(insert, added);
            }
        }
        for object in objects {
            if let SnapshotObject::Scene(id) = *object {
                let old = before
                    .meta
                    .session
                    .as_ref()
                    .ok_or("missing Session baseline")?;
                let new = after
                    .meta
                    .session
                    .as_ref()
                    .ok_or("missing Session result")?;
                let current = result
                    .meta
                    .session
                    .as_ref()
                    .ok_or("missing Session parent")?;
                if old.scenes.contains(&id) != current.scenes.contains(&id)
                    || old.scene_setting(id) != current.scene_setting(id)
                    || old.scene_setting(id) != new.scene_setting(id)
                {
                    return Err("scene baseline or settings differ");
                }
                let old_pos = old.scenes.iter().position(|s| *s == id);
                let new_pos = new.scenes.iter().position(|s| *s == id);
                if new_pos.is_none() && old.scene_setting(id).is_some() {
                    return Err("scene removal has dependent settings");
                }
                let session = Arc::make_mut(&mut result.meta).session.as_mut().unwrap();
                match (old_pos, new_pos) {
                    (None, Some(pos)) => {
                        let insert = new.scenes[pos + 1..]
                            .iter()
                            .find_map(|s| session.scenes.iter().position(|v| v == s))
                            .unwrap_or(session.scenes.len());
                        session.scenes.insert(insert, id);
                    }
                    (Some(_), None) => session.scenes.retain(|s| *s != id),
                    (Some(a), Some(b)) if a == b && old.scenes == new.scenes => {}
                    _ => return Err("scene reorder or missing scene"),
                }
            }
        }
        for object in objects {
            match *object {
                SnapshotObject::ArrangementClip { track: id, clip } => {
                    let old_track = get(before, id);
                    let new_track = get(after, id).ok_or("missing result track")?;
                    let current = get(&result, id).ok_or("missing parent track")?;
                    let old = old_track
                        .as_ref()
                        .and_then(|t| t.clips.iter().find(|c| c.id == clip));
                    let new = new_track.clips.iter().find(|c| c.id == clip);
                    let have = current.clips.iter().find(|c| c.id == clip);
                    if old_track.is_none() && selected.contains(&SnapshotObject::Track(id)) {
                        if new.is_none() || have != new {
                            return Err("seed clip differs");
                        }
                        continue;
                    }
                    let baseline = old_track.as_ref().ok_or("missing baseline track")?;
                    if baseline.kind != current.kind
                        || baseline.kind != new_track.kind
                        || old != have
                    {
                        return Err("clip baseline differs");
                    }
                    // Inserting or removing neighbors shifts positions; only a
                    // change of order among surviving clips is a reorder.
                    let rank = |list: &[crate::Clip], other: &[crate::Clip]| {
                        let survivors: std::collections::BTreeSet<u64> =
                            other.iter().map(|c| c.id).collect();
                        list.iter()
                            .filter(|c| survivors.contains(&c.id))
                            .position(|c| c.id == clip)
                    };
                    if old.is_some()
                        && new.is_some()
                        && rank(&baseline.clips, &new_track.clips)
                            != rank(&new_track.clips, &baseline.clips)
                    {
                        return Err("clip reorder is not representable");
                    }
                    if old != new
                        && (before.meta.session_mixes != after.meta.session_mixes
                            || result
                                .meta
                                .session_mixes
                                .iter()
                                .any(|mix| mix.clips.contains(&clip)))
                    {
                        return Err("clip has dependent session mix");
                    }
                    if new.is_some_and(|value| {
                        !matches!(
                            (current.kind, &value.kind),
                            (crate::TrackKind::Midi, ClipKind::Midi(_))
                                | (crate::TrackKind::Audio, ClipKind::Audio(_))
                        )
                    }) {
                        return Err("invalid arrangement clip kind");
                    }
                    let target = result.track_mut(id).unwrap();
                    match (old, new) {
                        (Some(_), Some(value)) => {
                            *target.clips.iter_mut().find(|c| c.id == clip).unwrap() =
                                value.clone();
                        }
                        (Some(_), None) => target.clips.retain(|c| c.id != clip),
                        (None, Some(value)) => {
                            let pos = new_track.clips.iter().position(|c| c.id == clip).unwrap();
                            let insert = new_track.clips[pos + 1..]
                                .iter()
                                .find_map(|c| target.clips.iter().position(|v| v.id == c.id))
                                .unwrap_or(target.clips.len());
                            target.clips.insert(insert, value.clone());
                        }
                        _ => return Err("missing clip transition"),
                    }
                }
                SnapshotObject::SessionClip { track: id, scene } => {
                    let old_track = get(before, id);
                    let new_track = get(after, id).ok_or("missing result track")?;
                    let current = get(&result, id).ok_or("missing parent track")?;
                    let old = old_track.as_ref().and_then(|t| t.session_slots.get(&scene));
                    let new = new_track.session_slots.get(&scene);
                    let have = current.session_slots.get(&scene);
                    if old_track.is_none() && selected.contains(&SnapshotObject::Track(id)) {
                        if new.is_none() || have != new {
                            return Err("seed slot differs");
                        }
                        continue;
                    }
                    let baseline = old_track.as_ref().ok_or("missing baseline track")?;
                    if baseline.kind != current.kind
                        || baseline.kind != new_track.kind
                        || old != have
                    {
                        return Err("slot baseline differs");
                    }
                    if old.is_none() && new.is_none() {
                        return Err("missing slot transition");
                    }
                    for clip in old.into_iter().chain(new) {
                        if launch(before, clip.id) != launch(after, clip.id)
                            || launch(before, clip.id) != launch(&result, clip.id)
                            || (new.is_none() && launch(&result, clip.id).is_some())
                        {
                            return Err("dependent launch settings differ");
                        }
                    }
                    let target = result.track_mut(id).unwrap();
                    if let Some(value) = new {
                        target.session_slots.insert(scene, value.clone());
                    } else {
                        target.session_slots.remove(&scene);
                    }
                }
                _ => {}
            }
        }
        if let Some(session) = &result.meta.session {
            let scenes: HashSet<_> = session.scenes.iter().copied().collect();
            if scenes.len() != session.scenes.len() || scenes.is_empty() {
                return Err("invalid projected scenes");
            }
        }
        let mut ids = HashSet::new();
        for track in &result.tracks {
            if !ids.insert(track.id)
                || !track.all_clips().all(|c| ids.insert(c.id))
                || !track.take_ids().all(|id| ids.insert(id))
            {
                return Err("projected object ID collision");
            }
            for (scene, clip) in &track.session_slots {
                if !result
                    .meta
                    .session
                    .as_ref()
                    .is_some_and(|s| s.scenes.contains(scene))
                    || !matches!(
                        (track.kind, &clip.kind),
                        (crate::TrackKind::Midi, ClipKind::Midi(_))
                            | (crate::TrackKind::Audio, ClipKind::Audio(_))
                    )
                {
                    return Err("invalid Session slot");
                }
            }
        }
        Ok(result)
    }

    /// A first snapshot: copies the whole project once.
    pub fn new(project: &Project) -> Self {
        let mut meta = project.clone();
        let tracks = std::mem::take(&mut meta.tracks)
            .into_iter()
            .map(Arc::new)
            .collect();
        Self {
            meta: Arc::new(meta),
            tracks,
        }
    }

    /// This snapshot with the values that only a file carries.
    pub fn with_pending_plugin_values(
        mut self,
        values: Vec<crate::plugin_state::PendingPluginValues>,
    ) -> Self {
        if self.meta.pending_plugin_values != values {
            Arc::make_mut(&mut self.meta).pending_plugin_values = values;
        }
        self
    }

    /// Snapshot `project`, reusing every part of `self` that is unchanged.
    /// Returns `None` when nothing changed. Compares by value but allocates
    /// only for tracks (and project settings) that differ.
    pub fn next(&self, project: &mut Project) -> Option<Self> {
        let tracks = std::mem::take(&mut project.tracks);
        let meta_same = *self.meta == *project;
        let meta = if meta_same {
            self.meta.clone()
        } else {
            Arc::new(project.clone())
        };
        project.tracks = tracks;
        let mut changed = !meta_same || self.tracks.len() != project.tracks.len();
        let shared = project
            .tracks
            .iter()
            .enumerate()
            .map(|(index, track)| {
                // Same position first (the common case), then by id so a
                // reorder or a deletion above still shares the track.
                let previous = self
                    .tracks
                    .get(index)
                    .filter(|t| t.id == track.id)
                    .or_else(|| self.tracks.iter().find(|t| t.id == track.id));
                match previous {
                    Some(previous) if **previous == *track => {
                        if !self
                            .tracks
                            .get(index)
                            .is_some_and(|t| Arc::ptr_eq(t, previous))
                        {
                            changed = true;
                        }
                        previous.clone()
                    }
                    _ => {
                        changed = true;
                        Arc::new(track.clone())
                    }
                }
            })
            .collect();
        changed.then_some(Self {
            meta,
            tracks: shared,
        })
    }

    /// Turn `project` (which currently equals `current`) into this
    /// snapshot. Tracks shared with `current` are kept in place without
    /// copying; only tracks that differ are cloned out of the snapshot.
    pub fn restore_into(&self, project: &mut Project, current: &Self) {
        let mut live: Vec<Option<Track>> = std::mem::take(&mut project.tracks)
            .into_iter()
            .map(Some)
            .collect();
        let tracks = self
            .tracks
            .iter()
            .map(|wanted| {
                current
                    .tracks
                    .iter()
                    .position(|have| Arc::ptr_eq(have, wanted))
                    .and_then(|index| live.get_mut(index).and_then(Option::take))
                    .unwrap_or_else(|| (**wanted).clone())
            })
            .collect();
        if !Arc::ptr_eq(&self.meta, &current.meta) {
            *project = (*self.meta).clone();
        }
        project.tracks = tracks;
    }

    /// True when both snapshots hold the same project. Shared parts compare
    /// by pointer, so this is cheap for neighbouring history entries.
    pub fn same_as(&self, other: &Self) -> bool {
        (Arc::ptr_eq(&self.meta, &other.meta) || self.meta == other.meta)
            && self.tracks.len() == other.tracks.len()
            && self
                .tracks
                .iter()
                .zip(&other.tracks)
                .all(|(a, b)| Arc::ptr_eq(a, b) || a == b)
    }

    /// Inspect channels without materializing a project during gesture history.
    pub fn tracks(&self) -> impl Iterator<Item = &Track> {
        self.tracks.iter().map(Arc::as_ref)
    }

    /// The master channel from this revision.
    pub fn master(&self) -> &crate::MasterChannel {
        &self.meta.master
    }

    /// Rebase a concurrent edit on one track while sharing untouched tracks
    /// with older history entries and in-flight saves.
    pub fn track_mut(&mut self, id: u64) -> Option<&mut Track> {
        self.tracks
            .iter_mut()
            .find(|track| track.id == id)
            .map(Arc::make_mut)
    }

    /// As for [`Self::track_mut`], but copy only the project metadata.
    pub fn master_mut(&mut self) -> &mut crate::MasterChannel {
        &mut Arc::make_mut(&mut self.meta).master
    }

    /// A full project copy (for tests and the rare caller that needs one).
    pub fn to_project(&self) -> Project {
        let mut project = (*self.meta).clone();
        project.tracks = self.tracks.iter().map(|t| (**t).clone()).collect();
        project
    }

    /// Store media under the destination directory using portable paths.
    pub fn relativize_frozen_renders(&mut self, directory: &std::path::Path) {
        for track in &mut self.tracks {
            if let Some(frozen) = &track.frozen
                && let Ok(relative) = frozen.path.strip_prefix(directory)
            {
                let relative = relative.to_path_buf();
                Arc::make_mut(track).frozen.as_mut().unwrap().path = relative;
            }
        }
    }

    /// Keep a relocated impulse's identity across a group of shared snapshots.
    /// Each changed track or settings record gets one replacement Arc.
    pub fn relocate_impulses<'a>(
        snapshots: impl IntoIterator<Item = &'a mut Self>,
        rewrites: &[(PathBuf, PathBuf)],
    ) {
        let needs_relocation = |effects: &[crate::BuiltinEffect]| {
            effects.iter().any(|effect| {
                effect
                    .spatial
                    .response
                    .path()
                    .is_some_and(|path| rewrites.iter().any(|(source, _)| source == path))
            })
        };
        let mut tracks = HashMap::new();
        let mut settings = HashMap::new();
        for snapshot in snapshots {
            if needs_relocation(&snapshot.meta.master.effects) {
                let replacement =
                    settings
                        .entry(Arc::as_ptr(&snapshot.meta))
                        .or_insert_with(|| {
                            let mut meta = (*snapshot.meta).clone();
                            crate::spatial_fx::relocate_impulse_paths(
                                &mut meta.master.effects,
                                rewrites,
                            );
                            Arc::new(meta)
                        });
                snapshot.meta = Arc::clone(replacement);
            }
            for track in &mut snapshot.tracks {
                let mut needs = needs_relocation(&track.effects);
                for rack in &track.racks {
                    rack.visit_audio_effects(&mut |effect| {
                        needs |= needs_relocation(std::slice::from_ref(effect));
                    });
                }
                if needs {
                    let replacement = tracks.entry(Arc::as_ptr(track)).or_insert_with(|| {
                        let mut track = (**track).clone();
                        crate::spatial_fx::relocate_impulse_paths(&mut track.effects, rewrites);
                        for rack in &mut track.racks {
                            rack.visit_audio_effects_mut(&mut |effect| {
                                crate::spatial_fx::relocate_impulse_paths(
                                    std::slice::from_mut(effect),
                                    rewrites,
                                );
                            });
                        }
                        Arc::new(track)
                    });
                    *track = Arc::clone(replacement);
                }
            }
        }
    }

    /// Serialize with the current schema version. Safe to call on a
    /// background thread: the snapshot never changes.
    pub fn to_json(&self, pretty: bool) -> Result<Vec<u8>, String> {
        self.tracks.iter().try_for_each(|track| {
            track.validate_warp_maps()?;
            track.validate_note_expression()
        })?;
        crate::device_rack::validate_project_racks(
            self.tracks.iter().map(Arc::as_ref),
            &self.meta.master,
        )
        .map_err(str::to_owned)?;
        crate::sampler::validate_tracks_samplers(self.tracks.iter().map(Arc::as_ref))?;
        // Only the small settings part goes through a JSON tree; tracks
        // stream straight into the output.
        let meta = serde_json::to_value(&*self.meta).map_err(|error| error.to_string())?;
        let serde_json::Value::Object(mut fields) =
            crate::migrate::versioned_value(meta).map_err(|error| error.to_string())?
        else {
            unreachable!("versioned_value returns an object")
        };
        fields.remove("tracks");
        let document = Document {
            fields: &fields,
            tracks: &self.tracks,
        };
        let bytes = if pretty {
            serde_json::to_vec_pretty(&document)
        } else {
            serde_json::to_vec(&document)
        }
        .map_err(|error| error.to_string())?;
        crate::migrate::check_readable(&bytes)?;
        Ok(bytes)
    }

    /// Approximate heap bytes this snapshot holds that `other` does not
    /// share. Used to bound undo history by memory instead of by count.
    pub fn unshared_bytes(&self, other: Option<&Self>) -> usize {
        let shared = |track: &Arc<Track>| {
            other.is_some_and(|other| other.tracks.iter().any(|t| Arc::ptr_eq(t, track)))
        };
        let meta = if other.is_some_and(|other| Arc::ptr_eq(&other.meta, &self.meta)) {
            0
        } else {
            use crate::session_capture::{CapturedSessionMix, CapturedSessionMixerEvent};
            std::mem::size_of::<Project>()
                + 512
                + self
                    .meta
                    .session_mixes
                    .iter()
                    .map(|mix| {
                        std::mem::size_of::<CapturedSessionMix>()
                            + mix.events.len() * std::mem::size_of::<CapturedSessionMixerEvent>()
                            + mix.clips.len() * std::mem::size_of::<u64>()
                    })
                    .sum::<usize>()
        };
        // A changed track still shares the plug-in states that did not change.
        let mut states = std::collections::HashSet::new();
        for track in other.iter().flat_map(|other| &other.tracks) {
            new_state_bytes(track, &mut states);
        }
        meta + self
            .tracks
            .iter()
            .filter(|track| !shared(track))
            .map(|track| track_bytes(track) + new_state_bytes(track, &mut states))
            .sum::<usize>()
    }

    pub fn track_count(&self) -> usize {
        self.tracks.len()
    }

    /// A short human label for the edit that turned `self` into `after`
    /// ("Move 3 notes", "Add DELAY"). It compares shared parts by pointer and
    /// only inspects tracks that really changed, so it is cheap enough to run
    /// once per committed history step. When nothing recognisable differs it
    /// falls back to "Edit project".
    pub fn change_label(&self, after: &Self) -> String {
        if self.tracks.len() != after.tracks.len() {
            let added = after.tracks.len() > self.tracks.len();
            let changed = self.tracks.len().abs_diff(after.tracks.len());
            return if changed == 1 {
                if added { "Add track" } else { "Remove track" }.to_string()
            } else if added {
                format!("Add {changed} tracks")
            } else {
                format!("Remove {changed} tracks")
            };
        }
        if !Arc::ptr_eq(&self.meta, &after.meta) && self.meta != after.meta {
            return meta_change_label(&self.meta, &after.meta);
        }
        for (before, after) in self.tracks.iter().zip(&after.tracks) {
            if Arc::ptr_eq(before, after) || **before == **after {
                continue;
            }
            if before.id != after.id {
                return "Reorder tracks".into();
            }
            return track_change_label(before, after);
        }
        "Edit project".into()
    }
}

fn meta_change_label(before: &Project, after: &Project) -> String {
    if before.name != after.name {
        return "Rename project".into();
    }
    if before.tempo_map != after.tempo_map {
        return "Change tempo".into();
    }
    if before.time_signature != after.time_signature || before.meter_changes != after.meter_changes
    {
        return "Change meter".into();
    }
    if before.markers != after.markers {
        return "Edit markers".into();
    }
    if before.session != after.session {
        return "Edit Session".into();
    }
    if before.groove != after.groove {
        return "Change swing".into();
    }
    if before.master != after.master {
        return "Edit master".into();
    }
    if before.arrangement_loop != after.arrangement_loop || before.punch_range != after.punch_range
    {
        return "Change loop".into();
    }
    if before.metronome_enabled != after.metronome_enabled
        || before.metronome_volume != after.metronome_volume
    {
        return "Change metronome".into();
    }
    if before.global_scale != after.global_scale {
        return "Change scale".into();
    }
    if before.midi_mappings != after.midi_mappings {
        return "Change MIDI mapping".into();
    }
    if before.ab_sides != after.ab_sides {
        return "Compare devices".into();
    }
    "Edit project".into()
}

/// A rack appears either because existing devices were grouped into it, or
/// because a whole rack was inserted (new instrument rack or a recalled
/// preset). Grouping moves devices, so the chain does not grow; an inserted
/// rack adds a reference or fills the instrument position.
fn added_rack_label(before: &Track, after: &Track) -> &'static str {
    let refs = |track: &Track| track.device_chain.as_ref().map_or(0, |c| c.effects.len());
    let instrument_rack =
        |track: &Track| track.device_chain.as_ref().and_then(|c| c.instrument_rack);
    if instrument_rack(before).is_none() && instrument_rack(after).is_some() {
        "Add instrument rack"
    } else if refs(after) > refs(before) {
        "Insert rack"
    } else {
        "Group devices"
    }
}

fn track_change_label(before: &Track, after: &Track) -> String {
    if before.name != after.name {
        return "Rename track".into();
    }
    if before.kind != after.kind {
        return "Change track type".into();
    }
    if before.volume != after.volume {
        return "Move fader".into();
    }
    if before.pan != after.pan {
        return "Pan track".into();
    }
    if before.muted != after.muted {
        return if after.muted {
            "Mute track"
        } else {
            "Unmute track"
        }
        .into();
    }
    if before.solo != after.solo {
        return if after.solo {
            "Solo track"
        } else {
            "Unsolo track"
        }
        .into();
    }
    if before.armed != after.armed {
        return if after.armed {
            "Arm track"
        } else {
            "Disarm track"
        }
        .into();
    }
    if before.color != after.color {
        return "Colour track".into();
    }
    if before.group_id != after.group_id || before.sends != after.sends {
        return "Route track".into();
    }
    if before.racks != after.racks {
        if before.racks.len() < after.racks.len() {
            return added_rack_label(before, after).into();
        }
        if before.racks.len() > after.racks.len() {
            return "Ungroup devices".into();
        }
        return "Edit rack".into();
    }
    let devices_changed = before.effects != after.effects
        || before.midi_effects != after.midi_effects
        || before.instrument != after.instrument
        || before.device_chain != after.device_chain
        || before.live_inserts != after.live_inserts;
    if devices_changed {
        if let Some(label) = added_effect_label(before, after) {
            return label;
        }
        if let Some(label) = removed_effect_label(before, after) {
            return label;
        }
        return "Edit devices".into();
    }
    if before.automation != after.automation {
        return "Edit automation".into();
    }
    if before.clips != after.clips {
        return clips_change_label(&before.clips, &after.clips);
    }
    if before.session_slots != after.session_slots {
        let before: Vec<_> = before.session_slots.values().cloned().collect();
        let after: Vec<_> = after.session_slots.values().cloned().collect();
        return clips_change_label(&before, &after);
    }
    if before.take_lanes != after.take_lanes {
        return "Edit takes".into();
    }
    if before.frozen != after.frozen {
        return if after.frozen.is_some() {
            "Freeze track"
        } else {
            "Unfreeze track"
        }
        .into();
    }
    if before.record_input != after.record_input
        || before.record_input_id != after.record_input_id
        || before.input_tap != after.input_tap
    {
        return "Change input".into();
    }
    if before.midi_input != after.midi_input || before.midi_out != after.midi_out {
        return "Change MIDI routing".into();
    }
    "Edit track".into()
}

fn added_effect_label(before: &Track, after: &Track) -> Option<String> {
    let kind = after
        .effects
        .iter()
        .find(|effect| !before.effects.iter().any(|old| old.uid == effect.uid))?
        .kind;
    Some(format!("Add {}", kind.label().to_uppercase()))
}

fn removed_effect_label(before: &Track, after: &Track) -> Option<String> {
    let kind = before
        .effects
        .iter()
        .find(|effect| !after.effects.iter().any(|new| new.uid == effect.uid))?
        .kind;
    Some(format!("Remove {}", kind.label().to_uppercase()))
}

fn clips_change_label(before: &[crate::model::Clip], after: &[crate::model::Clip]) -> String {
    use crate::model::ClipKind;
    if before.len() != after.len() {
        let added = after.len() > before.len();
        let changed = before.len().abs_diff(after.len());
        return if changed == 1 {
            if added { "Add clip" } else { "Remove clip" }.to_string()
        } else if added {
            format!("Add {changed} clips")
        } else {
            format!("Remove {changed} clips")
        };
    }
    for (before, after) in before.iter().zip(after) {
        if before == after {
            continue;
        }
        if before.id != after.id {
            return "Replace clip".into();
        }
        if std::mem::discriminant(&before.kind) != std::mem::discriminant(&after.kind) {
            return "Change clip type".into();
        }
        match (&before.kind, &after.kind) {
            (ClipKind::Midi(before), ClipKind::Midi(after)) => {
                if before.notes != after.notes {
                    return notes_change_label(&before.notes, &after.notes);
                }
                if before.controllers != after.controllers {
                    return "Edit clip automation".into();
                }
                if before.step_view != after.step_view {
                    return "Change clip view".into();
                }
            }
            (ClipKind::Audio(before), ClipKind::Audio(after)) => {
                if before.source != after.source {
                    return "Relink clip".into();
                }
                if before.gain != after.gain {
                    return "Change clip gain".into();
                }
                if before.fade_in_ms != after.fade_in_ms || before.fade_out_ms != after.fade_out_ms
                {
                    return "Change fades".into();
                }
                if before.warped != after.warped
                    || before.pitch_semitones != after.pitch_semitones
                    || before.fine_cents != after.fine_cents
                    || before.reversed != after.reversed
                    || before.crossfade_in_ms != after.crossfade_in_ms
                    || before.crossfade_curve != after.crossfade_curve
                {
                    return "Stretch clip".into();
                }
            }
            _ => {}
        }
        if before.start != after.start {
            return "Move clip".into();
        }
        if before.duration != after.duration {
            return "Trim clip".into();
        }
        if before.groove != after.groove {
            return "Change groove".into();
        }
        if before.color != after.color {
            return "Colour clip".into();
        }
        if before.take_id != after.take_id {
            return "Edit takes".into();
        }
        if before.scale_override != after.scale_override {
            return "Change clip scale".into();
        }
        return "Edit clip".into();
    }
    "Edit project".into()
}

fn notes_change_label(
    before: &[crate::model::MidiNote],
    after: &[crate::model::MidiNote],
) -> String {
    if before.len() != after.len() {
        let added = after.len() > before.len();
        let changed = before.len().abs_diff(after.len());
        return if changed == 1 {
            if added { "Add note" } else { "Remove note" }.to_string()
        } else if added {
            format!("Add {changed} notes")
        } else {
            format!("Remove {changed} notes")
        };
    }
    let changed: Vec<(&crate::model::MidiNote, &crate::model::MidiNote)> = before
        .iter()
        .zip(after)
        .filter(|(before, after)| before != after)
        .collect();
    if changed.is_empty() {
        return "Edit notes".into();
    }
    let mut moved = 0;
    let mut resized = 0;
    let mut velocity = 0;
    let mut pitch = 0;
    for (before, after) in &changed {
        if before.start != after.start {
            moved += 1;
        } else if before.duration != after.duration {
            resized += 1;
        } else if before.velocity != after.velocity {
            velocity += 1;
        } else if before.pitch != after.pitch {
            pitch += 1;
        }
    }
    let count = changed.len();
    if moved == count {
        return format!("Move {count} note{}", if count == 1 { "" } else { "s" });
    }
    if resized == count {
        return format!("Resize {count} note{}", if count == 1 { "" } else { "s" });
    }
    if velocity == count {
        return "Set velocity".into();
    }
    if pitch == count {
        return format!(
            "Transpose {count} note{}",
            if count == 1 { "" } else { "s" }
        );
    }
    format!("Edit {count} note{}", if count == 1 { "" } else { "s" })
}

/// The project document: settings fields in key order, then `tracks`.
struct Document<'a> {
    fields: &'a serde_json::Map<String, serde_json::Value>,
    tracks: &'a [Arc<Track>],
}

impl serde::Serialize for Document<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        let mut map = serializer.serialize_map(Some(self.fields.len() + 1))?;
        let mut tracks_written = false;
        for (key, value) in self.fields {
            if !tracks_written && key.as_str() > "tracks" {
                map.serialize_entry("tracks", &TrackList(self.tracks))?;
                tracks_written = true;
            }
            map.serialize_entry(key, value)?;
        }
        if !tracks_written {
            map.serialize_entry("tracks", &TrackList(self.tracks))?;
        }
        map.end()
    }
}

struct TrackList<'a>(&'a [Arc<Track>]);

impl serde::Serialize for TrackList<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(self.0.iter().map(|track| &**track))
    }
}

/// Every plug-in of a track, in its chain and in its racks.
fn each_plugin<'a>(track: &'a Track, mut visit: impl FnMut(&'a crate::model::ClapLiveInsert)) {
    track.live_inserts.iter().for_each(&mut visit);
    for rack in &track.racks {
        rack.visit_plugins(&mut |insert, _instrument| visit(insert));
    }
}

/// Bytes of the plug-in states in `track` that are not in `seen` yet.
fn new_state_bytes(track: &Track, seen: &mut std::collections::HashSet<*const u8>) -> usize {
    let mut bytes = 0;
    each_plugin(track, |insert| {
        if let Some(state) = &insert.state
            && seen.insert(state.data_hex.as_ptr())
        {
            bytes += state.data_hex.len();
        }
    });
    bytes
}

/// Rough heap size of a rack and the racks inside it, without plug-in states.
fn rack_bytes(rack: &crate::device_rack::DeviceRack) -> usize {
    use crate::device_rack::{DeviceRack, MacroMapping, RackChain, RackInstrument};
    use std::mem::size_of;
    size_of::<DeviceRack>()
        + rack
            .macros
            .iter()
            .map(|control| control.mappings.len() * size_of::<MacroMapping>())
            .sum::<usize>()
        + rack
            .chains
            .iter()
            .map(|chain| {
                let instrument = match &chain.instrument {
                    Some(RackInstrument::Native(_)) => 4096,
                    _ => 0,
                };
                size_of::<RackChain>() + chain.name.len() + chain.devices.len() * 256 + instrument
            })
            .sum::<usize>()
        + rack.nested_racks().map(rack_bytes).sum::<usize>()
}

/// Rough heap size of one track: enough to bound memory, not exact. Plug-in
/// states are left out, because copies of a track share them.
pub fn track_bytes(track: &Track) -> usize {
    use std::mem::size_of;
    let clip_bytes = |clip: &crate::Clip| {
        size_of::<crate::Clip>()
            + clip
                .envelopes
                .iter()
                .map(|envelope| {
                    size_of::<crate::ClipEnvelope>()
                        + envelope.lane.points.len() * size_of::<crate::AutomationPoint>()
                })
                .sum::<usize>()
            + match &clip.kind {
                ClipKind::Midi(midi) => {
                    midi.notes.len() * size_of::<crate::MidiNote>()
                        + midi
                            .notes
                            .iter()
                            .filter_map(|note| note.expression.as_ref())
                            .map(|expression| {
                                (expression.pitch.len()
                                    + expression.pressure.len()
                                    + expression.timbre.len())
                                    * size_of::<crate::model::NoteExpressionPoint>()
                            })
                            .sum::<usize>()
                        + midi
                            .controllers
                            .iter()
                            .map(|lane| 64 + lane.points.len() * 24)
                            .sum::<usize>()
                }
                ClipKind::Audio(audio) => audio.source.as_os_str().len() + 64,
            }
    };
    size_of::<Track>()
        + track.name.len()
        + track.clips.iter().map(clip_bytes).sum::<usize>()
        + track.session_slots.values().map(clip_bytes).sum::<usize>()
        + track
            .take_lanes
            .iter()
            .map(|lane| clip_bytes(&lane.take))
            .sum::<usize>()
        + track
            .automation
            .iter()
            .map(|lane| 64 + lane.points.len() * 24)
            .sum::<usize>()
        + track.effects.len() * 256
        + track.sends.len() * size_of::<crate::TrackSend>()
        + track.instrument.as_ref().map_or(0, |_| 4096)
        + track.live_inserts.len() * size_of::<crate::model::ClapLiveInsert>()
        + track.racks.iter().map(rack_bytes).sum::<usize>()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Tempo, TrackKind};

    fn midi_clip(id: u64) -> crate::Clip {
        crate::Clip {
            id,
            start: crate::MusicalTime::ZERO,
            duration: crate::MusicalTime::from_ticks(960),
            kind: ClipKind::Midi(crate::MidiClip::default()),
            scale_override: None,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
            groove: None,
            color: None,
        }
    }

    #[test]
    fn structural_footprint_covers_all_created_objects() {
        let mut baseline = project();
        baseline.session = Some(crate::session::Session::default());
        let before = ProjectSnapshot::new(&baseline);
        let mut edited = baseline;
        edited.session.as_mut().unwrap().scenes.push(9);
        edited.tracks[0].clips.push(midi_clip(20));
        edited.tracks[1].session_slots.insert(9, midi_clip(21));
        let mut track = Track::new(30, "Seed", TrackKind::Midi);
        track.clips.push(midi_clip(31));
        edited.tracks.push(track);
        let after = ProjectSnapshot::new(&edited);
        let footprint = ProjectSnapshot::structural_footprint(&before, &after).unwrap();
        assert!(footprint.contains(&SnapshotObject::Track(30)));
        assert!(footprint.contains(&SnapshotObject::Scene(9)));
        assert!(footprint.contains(&SnapshotObject::ArrangementClip { track: 1, clip: 20 }));
        assert!(footprint.contains(&SnapshotObject::SessionClip { track: 2, scene: 9 }));
        assert!(
            before
                .project_objects(&before, &after, &footprint)
                .unwrap()
                .same_as(&after)
        );
    }

    #[test]
    fn inserts_between_existing_clips_are_not_a_reorder() {
        let mut baseline = project();
        baseline.tracks[0].clips = vec![midi_clip(20), midi_clip(21)];
        let before = ProjectSnapshot::new(&baseline);
        // What splitting both clips on one track leaves behind: each original
        // shortened, its right half inserted after it.
        baseline.tracks[0].clips = vec![midi_clip(20), midi_clip(22), midi_clip(21), midi_clip(23)];
        for original in [0, 2] {
            baseline.tracks[0].clips[original].duration = crate::MusicalTime::from_ticks(480);
        }
        let after = ProjectSnapshot::new(&baseline);
        let footprint = ProjectSnapshot::structural_footprint(&before, &after).unwrap();
        assert!(
            before
                .project_objects(&before, &after, &footprint)
                .unwrap()
                .same_as(&after)
        );
    }

    #[test]
    fn structural_footprint_rejects_uncovered_changes() {
        let mut baseline = project();
        baseline.session = Some(crate::session::Session::default());
        let before = ProjectSnapshot::new(&baseline);
        let check = |edited: &Project| {
            assert!(
                ProjectSnapshot::structural_footprint(&before, &ProjectSnapshot::new(edited))
                    .is_err()
            );
        };

        let mut edited = baseline.clone();
        edited.tracks[0].clips.push(midi_clip(20));
        edited.name = "Uncovered project edit".into();
        check(&edited);

        edited = baseline.clone();
        edited.tracks[0].clips.push(midi_clip(20));
        edited.tracks[1].name = "Uncovered track edit".into();
        check(&edited);

        edited = baseline.clone();
        edited.tracks[0].clips.push(midi_clip(20));
        edited.session.as_mut().unwrap().follow_seed = Some(42);
        check(&edited);

        edited = baseline.clone();
        edited.tracks.remove(0);
        check(&edited);

        edited = baseline.clone();
        edited.tracks.swap(0, 1);
        check(&edited);

        edited = baseline;
        edited.session.as_mut().unwrap().scenes.swap(0, 1);
        check(&edited);
    }

    #[test]
    fn project_created_clips_preserves_unrelated_changes() {
        let mut baseline = project();
        baseline.session = Some(crate::session::Session::default());
        let before = ProjectSnapshot::new(&baseline);
        let mut edited = baseline.clone();
        edited.tracks[0].clips.push(midi_clip(20));
        edited.tracks[1].session_slots.insert(2, midi_clip(21));
        let after = ProjectSnapshot::new(&edited);
        baseline.tracks[2].name = "Pending name".into();
        baseline.tempo_map = Project::new("other", Tempo::from_bpm(98.0).unwrap()).tempo_map;
        let target = ProjectSnapshot::new(&baseline);
        let projected = target
            .project_objects(
                &before,
                &after,
                &[
                    SnapshotObject::ArrangementClip { track: 1, clip: 20 },
                    SnapshotObject::SessionClip { track: 2, scene: 2 },
                ],
            )
            .unwrap()
            .to_project();
        assert_eq!(projected.tracks[0].clips, edited.tracks[0].clips);
        assert_eq!(
            projected.tracks[1].session_slots,
            edited.tracks[1].session_slots
        );
        assert_eq!(projected.tracks[2].name, "Pending name");
        assert_eq!(projected.tempo_map, baseline.tempo_map);
    }

    #[test]
    fn project_new_scene_and_seed_track_in_any_order() {
        let mut baseline = project();
        baseline.session = Some(crate::session::Session::default());
        let before = ProjectSnapshot::new(&baseline);
        let mut edited = baseline.clone();
        edited.session.as_mut().unwrap().scenes.push(9);
        let mut track = Track::new(30, "Seed", TrackKind::Midi);
        track.clips.push(midi_clip(31));
        track.session_slots.insert(9, midi_clip(32));
        edited.tracks.push(track);
        let after = ProjectSnapshot::new(&edited);
        let result = before
            .project_objects(
                &before,
                &after,
                &[
                    SnapshotObject::SessionClip {
                        track: 30,
                        scene: 9,
                    },
                    SnapshotObject::ArrangementClip {
                        track: 30,
                        clip: 31,
                    },
                    SnapshotObject::Scene(9),
                    SnapshotObject::Track(30),
                ],
            )
            .unwrap();
        assert_eq!(result.to_project(), edited);
    }

    #[test]
    fn projection_rejects_wrong_kind_and_missing_scene() {
        let mut baseline = project();
        baseline.session = Some(crate::session::Session::default());
        let before = ProjectSnapshot::new(&baseline);
        let mut edited = baseline.clone();
        edited.tracks[0].kind = TrackKind::Group;
        edited.tracks[0].session_slots.insert(9, midi_clip(20));
        let after = ProjectSnapshot::new(&edited);
        assert!(
            before
                .project_objects(
                    &before,
                    &after,
                    &[SnapshotObject::SessionClip { track: 1, scene: 9 },]
                )
                .is_err()
        );
        edited.tracks[0].kind = TrackKind::Midi;
        let after = ProjectSnapshot::new(&edited);
        assert!(
            before
                .project_objects(
                    &before,
                    &after,
                    &[SnapshotObject::SessionClip { track: 1, scene: 9 },]
                )
                .is_err()
        );
    }

    #[test]
    fn projection_rejects_conflict_and_collisions_atomically() {
        let baseline = project();
        let before = ProjectSnapshot::new(&baseline);
        let mut edited = baseline.clone();
        edited.tracks[0].clips.push(midi_clip(20));
        edited.tracks[1].clips.push(midi_clip(21));
        let after = ProjectSnapshot::new(&edited);
        let mut pending = baseline.clone();
        pending.tracks[1].clips.push(midi_clip(21));
        pending.tracks[1].clips[0].duration = crate::MusicalTime::from_ticks(480);
        let target = ProjectSnapshot::new(&pending);
        assert!(
            target
                .project_objects(
                    &before,
                    &after,
                    &[
                        SnapshotObject::ArrangementClip { track: 1, clip: 20 },
                        SnapshotObject::ArrangementClip { track: 2, clip: 21 },
                    ]
                )
                .is_err()
        );
        assert_eq!(target.to_project(), pending);
        pending.tracks[1].clips.clear();
        pending.tracks[2].clips.push(midi_clip(20));
        let target = ProjectSnapshot::new(&pending);
        assert!(
            target
                .project_objects(
                    &before,
                    &after,
                    &[SnapshotObject::ArrangementClip { track: 1, clip: 20 },]
                )
                .is_err()
        );
        assert_eq!(target.to_project(), pending);
    }

    fn project() -> Project {
        let mut project = Project::new("Snap", Tempo::default());
        for id in 1..=4 {
            project
                .tracks
                .push(Track::new(id, format!("T{id}"), TrackKind::Midi));
        }
        project
    }

    #[test]
    fn unchanged_projects_make_no_snapshot_and_changes_share_the_rest() {
        let mut live = project();
        let first = ProjectSnapshot::new(&live);
        assert!(first.next(&mut live).is_none());
        live.tracks[2].volume = 0.5;
        let second = first.next(&mut live).unwrap();
        assert!(Arc::ptr_eq(&first.tracks[0], &second.tracks[0]));
        assert!(!Arc::ptr_eq(&first.tracks[2], &second.tracks[2]));
        assert!(Arc::ptr_eq(&first.meta, &second.meta));
        assert_eq!(second.to_project(), live);
        assert!(second.unshared_bytes(Some(&first)) < first.unshared_bytes(None) / 2);
    }

    #[test]
    fn restore_reuses_live_tracks_and_handles_deletes_and_reorders() {
        let mut live = project();
        let original = ProjectSnapshot::new(&live);
        let before = live.clone();
        live.tracks.remove(1);
        live.tracks.swap(0, 2);
        live.name = "Renamed".into();
        let edited = original.next(&mut live).unwrap();
        assert!(
            Arc::ptr_eq(&edited.tracks[1], &original.tracks[2]),
            "moved tracks stay shared"
        );
        original.restore_into(&mut live, &edited);
        assert_eq!(live, before);
        edited.restore_into(&mut live, &original);
        assert_eq!(live, edited.to_project());
    }

    #[test]
    fn snapshot_json_matches_a_direct_save() {
        let mut live = project();
        live.tracks[0].name = "Lead".into();
        let snapshot = ProjectSnapshot::new(&live);
        let parse = |bytes: Vec<u8>| serde_json::from_slice::<serde_json::Value>(&bytes).unwrap();
        assert_eq!(
            parse(snapshot.to_json(true).unwrap()),
            parse(crate::project_to_json(&live, true).unwrap())
        );
        let reopened = crate::load_project_bytes(&snapshot.to_json(false).unwrap()).unwrap();
        assert_eq!(reopened.project, live);
    }

    #[test]
    fn snapshot_bytes_count_note_expression_points() {
        let mut live = project();
        let clip = crate::Clip {
            id: 7,
            start: crate::MusicalTime::ZERO,
            duration: crate::MusicalTime::from_ticks(960),
            kind: ClipKind::Midi(crate::MidiClip::new(vec![crate::MidiNote {
                expression: Some(crate::model::NoteExpression {
                    channel: Some(2),
                    pitch: vec![crate::model::NoteExpressionPoint {
                        tick: 0,
                        value: 8192,
                    }],
                    pressure: vec![
                        crate::model::NoteExpressionPoint { tick: 0, value: 10 },
                        crate::model::NoteExpressionPoint {
                            tick: 480,
                            value: 90,
                        },
                    ],
                    timbre: vec![crate::model::NoteExpressionPoint { tick: 0, value: 64 }],
                }),
                step: Default::default(),
                pitch: 60,
                start: crate::MusicalTime::ZERO,
                duration: crate::MusicalTime::from_ticks(960),
                velocity: 100,
                muted: false,
            }])),
            scale_override: None,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
            groove: None,
            color: None,
        };
        let without_expression = {
            let mut plain = clip.clone();
            if let ClipKind::Midi(midi) = &mut plain.kind {
                midi.notes[0].expression = None;
            }
            live.tracks[0].clips = vec![plain];
            track_bytes(&live.tracks[0])
        };
        live.tracks[0].clips = vec![clip];
        let with_expression = track_bytes(&live.tracks[0]);
        assert!(
            with_expression
                >= without_expression
                    + 4 * std::mem::size_of::<crate::model::NoteExpressionPoint>()
        );
    }

    #[test]
    fn undo_memory_counts_each_plugin_state_once_and_finds_it_in_racks() {
        use crate::device_rack::{DeviceRack, RackChain, RackDevice, RackKind};
        let insert = |uid| crate::model::ClapLiveInsert {
            uid,
            bundle: "fixture.clap".into(),
            class_id: "fixture".into(),
            enabled: true,
            state: Some(
                crate::plugin_state::PluginStateBlob::from_bytes(
                    "clap",
                    "fixture",
                    48_000,
                    &[7; 50_000],
                )
                .unwrap(),
            ),
            last_touched: None,
            sidechain: None,
        };
        let mut live = project();
        live.tracks[0].live_inserts.push(insert(11));
        let mut chain = RackChain::new(21);
        chain.devices.push(RackDevice::Plugin(Box::new(insert(22))));
        live.tracks[0].racks.push(DeviceRack {
            uid: 20,
            kind: RackKind::Audio,
            selector: 0,
            chains: vec![chain],
            macros: Default::default(),
        });
        let first = ProjectSnapshot::new(&live);
        assert!(first.unshared_bytes(None) > 200_000, "both states count");
        live.tracks[0].volume = 0.5;
        let second = first.next(&mut live).unwrap();
        let added = second.unshared_bytes(Some(&first));
        assert!(added < 50_000, "an edit shares both states, not {added}");
    }
}
