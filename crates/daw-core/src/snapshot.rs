// SPDX-License-Identifier: GPL-3.0-or-later
//! Cheap, shareable copies of a project for undo history and background
//! saves. Each track is held behind an `Arc`; taking a new snapshot reuses
//! the `Arc` of every track that did not change, so a history of many small
//! edits stores each untouched track once, and a save thread can serialize
//! the snapshot while the editor keeps working on the live project.

use crate::{ClipKind, Project, Track};
use std::sync::Arc;

/// The whole project, with tracks shared between snapshots.
#[derive(Clone, Debug)]
pub struct ProjectSnapshot {
    /// Every project field except `tracks` (kept empty here).
    meta: Arc<Project>,
    tracks: Vec<Arc<Track>>,
}

impl ProjectSnapshot {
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

    /// Serialize with the current schema version. Safe to call on a
    /// background thread: the snapshot never changes.
    pub fn to_json(&self, pretty: bool) -> Result<Vec<u8>, String> {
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
        if pretty {
            serde_json::to_vec_pretty(&document)
        } else {
            serde_json::to_vec(&document)
        }
        .map_err(|error| error.to_string())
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
            std::mem::size_of::<Project>() + 512
        };
        meta + self
            .tracks
            .iter()
            .filter(|track| !shared(track))
            .map(|track| track_bytes(track))
            .sum::<usize>()
    }

    pub fn track_count(&self) -> usize {
        self.tracks.len()
    }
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

/// Rough heap size of one track: enough to bound memory, not exact.
pub fn track_bytes(track: &Track) -> usize {
    use std::mem::size_of;
    let clip_bytes = |clip: &crate::Clip| {
        size_of::<crate::Clip>()
            + match &clip.kind {
                ClipKind::Midi(midi) => {
                    midi.notes.len() * size_of::<crate::MidiNote>()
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
            .automation
            .iter()
            .map(|lane| 64 + lane.points.len() * 24)
            .sum::<usize>()
        + track.effects.len() * 256
        + track.sends.len() * size_of::<crate::TrackSend>()
        + track.instrument.as_ref().map_or(0, |_| 4096)
        + track
            .live_inserts
            .iter()
            .filter_map(|insert| insert.state.as_ref())
            .map(|state| state.data_hex.len() + 128)
            .sum::<usize>()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Tempo, TrackKind};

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
}
