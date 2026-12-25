// SPDX-License-Identifier: GPL-3.0-or-later
// Standard MIDI File import (File menu, Library drag, drop on a track or the
// window) and export (selected clip or every MIDI track) through
// `daw_core::midi_file`. Parsing and encoding are pure and fast; file IO is a
// single read or write on the UI thread, never on the audio path.

use super::*;

pub(super) fn is_midi_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| matches!(e.to_ascii_lowercase().as_str(), "mid" | "midi"))
}

/// GM program -> the curated preset that plays it (same program, else the
/// first preset of the same GM family of eight).
fn preset_for_program(program: u8, drums: bool) -> Option<InstrumentPreset> {
    if drums {
        return PRESETS.iter().copied().find(|p| p.is_drum());
    }
    PRESETS
        .iter()
        .copied()
        .find(|p| !p.is_drum() && p.program == program)
        .or_else(|| {
            PRESETS
                .iter()
                .copied()
                .find(|p| !p.is_drum() && p.program / 8 == program / 8)
        })
}

impl Studio {
    pub(super) fn choose_midi_file(
        &mut self,
        save: bool,
        default_name: &str,
        chosen: impl FnOnce(&mut Self, PathBuf) + 'static,
    ) {
        let filename = format!("--filename={default_name}");
        let mut args = vec![
            "--file-selection",
            "--title",
            if save {
                "export midi file"
            } else {
                "import a midi file"
            },
        ];
        if save {
            args.extend(["--save", "--confirm-overwrite", filename.as_str()]);
        }
        args.push("--file-filter=midi files | *.mid *.midi *.mid");
        self.choose_path(&args, chosen);
    }

    /// Import a .mid file. Each MIDI track (and channel) becomes a Rusty MIDI
    /// track with one clip. Dropped on an existing MIDI track, the first file
    /// track lands on it at the playhead's bar and the project tempo stays;
    /// otherwise new tracks start at bar 1 and the file's tempo and time
    /// signature are adopted.
    pub(super) fn import_midi_file(&mut self, path: &Path, target: Option<u64>) {
        self.import_midi_file_to_scene(path, target, None);
    }

    /// A Session drop may name an empty slot. Other Session imports use the
    /// first empty slot, never replacing an existing clip.
    pub(super) fn import_midi_file_to_scene(
        &mut self,
        path: &Path,
        target: Option<u64>,
        preferred_scene: Option<u64>,
    ) {
        if self.audio_take_present() || self.midi_take_present() {
            self.status = "finish the take before importing midi".into();
            return;
        }
        if !self.arrangement_tracks_editable(target) {
            return;
        }
        let imported = match fs::read(path)
            .map_err(|e| format!("{}: {e}", path.display()))
            .and_then(|bytes| daw_core::import_midi(&bytes))
        {
            Ok(imported) => imported,
            Err(err) => {
                self.error = Some(format!("midi import failed: {err}"));
                return;
            }
        };
        let target = target.filter(|id| {
            self.project
                .tracks
                .iter()
                .any(|t| t.id == *id && t.kind == TrackKind::Midi)
        });
        let target_scene = if self.view == View::Session
            && let Some(id) = target
        {
            let scene = preferred_scene.or_else(|| self.first_empty_scene(id));
            let valid = scene.is_some_and(|scene| {
                self.project
                    .session
                    .as_ref()
                    .is_some_and(|session| session.scenes.contains(&scene))
                    && self
                        .project
                        .tracks
                        .iter()
                        .find(|track| track.id == id)
                        .is_some_and(|track| !track.session_slots.contains_key(&scene))
            });
            if !valid {
                self.error = Some("choose an empty session slot before importing midi".into());
                return;
            }
            scene
        } else {
            None
        };
        let scene = (self.view == View::Session)
            .then(|| {
                target_scene.or_else(|| {
                    self.project
                        .session
                        .as_ref()
                        .and_then(|session| session.scenes.first().copied())
                })
            })
            .flatten();
        let room = self
            .visible_clip_limit()
            .saturating_sub(self.visible_clip_count())
            .min(
                MAX_TRACKS.saturating_sub(self.project.tracks.len())
                    + usize::from(target.is_some()),
            );
        if room == 0 {
            self.error = Some(format!(
                "limit: at most {} clips and {MAX_TRACKS} tracks",
                self.visible_clip_limit()
            ));
            return;
        }
        let bar = self.bar_ticks().max(1);
        let start = if target.is_some() {
            (self.tick_at_frame(self.playhead_frame).max(0) / bar) * bar
        } else {
            if let Ok(tempo) = Tempo::from_bpm(imported.bpm.clamp(20.0, 999.0)) {
                self.project.tempo_map = daw_core::TempoMap::new(tempo);
            }
            if let Some((numerator, denominator)) = imported.time_signature
                && let Ok(signature) = TimeSignature::new(numerator, denominator)
            {
                self.project.time_signature = signature;
            }
            0
        };
        let bar = self.bar_ticks().max(1);
        let skipped = imported.tracks.len().saturating_sub(room);
        let mut first_selection = None;
        for (n, file_track) in imported.tracks.into_iter().take(room).enumerate() {
            let length = ((file_track.length_ticks.max(1) + bar - 1) / bar * bar).max(bar);
            let clip_id = self.next_id;
            self.next_id += 1;
            let clip = Clip {
                id: clip_id,
                start: MusicalTime::from_ticks(start),
                duration: MusicalTime::from_ticks(length),
                kind: ClipKind::Midi(file_track.clip.clone()),
                scale_override: None,
                envelopes: Vec::new(),
                session_capture: None,
                take_id: None,
                groove: None,
                color: None,
            };
            let track_id = match target.filter(|_| n == 0) {
                Some(id) => id,
                None => {
                    let id = self.next_id;
                    self.next_id += 1;
                    let mut track = Track::new(id, file_track.name.clone(), TrackKind::Midi);
                    track.instrument = self.instrument_for_file_track(&file_track);
                    self.project.tracks.push(track);
                    id
                }
            };
            first_selection.get_or_insert((track_id, clip_id));
            if let Some(track) = self.project.track_mut(track_id) {
                if let Some(range) = file_track.pitch_bend_range {
                    track.pitch_bend_range = range;
                }
                if let Some(scene) = scene {
                    track.session_slots.insert(scene, clip);
                } else {
                    track.clips.push(clip);
                }
            }
        }
        if let Some(bank) = self.default_bank_name() {
            self.ensure_soundfont_loaded(&bank);
        }
        if let Some((track, clip)) = first_selection {
            self.selected_track = Some(track);
            self.selected_clip = Some(clip);
        }
        self.detail = Detail::Clip;
        self.dirty = true;
        self.soundfont_rebuild_pending = true;
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        self.status = if skipped > 0 {
            format!("imported {name}; {skipped} tracks skipped (clip limit)")
        } else if target.is_some() {
            format!("imported {name} onto the track")
        } else {
            format!("imported {name} at {:.1} bpm", imported.bpm)
        };
        self.restart_for_edit();
    }

    /// A fitting instrument for an imported track: GM drums or the GM
    /// program's preset when a SoundFont is installed, the DRUM RACK for drums
    /// without one, otherwise the track's default voice.
    fn instrument_for_file_track(
        &self,
        track: &daw_core::ImportedMidiTrack,
    ) -> Option<BuiltinInstrument> {
        if let Some(bank) = self.default_bank_name()
            && let Some(preset) = preset_for_program(track.program.unwrap_or(0), track.is_drums())
        {
            return Some(BuiltinInstrument::new(&bank, preset.name));
        }
        track
            .is_drums()
            .then(|| BuiltinInstrument::drum_rack(default_drum_rack()))
    }

    /// The MIDI channel each exported track plays on: drum racks and GM
    /// drum presets on channel 10, the rest on 1..16 in order, skipping 10.
    fn export_channels(&self, tracks: &[&Track]) -> Vec<u8> {
        let mut next = 0_u8;
        tracks
            .iter()
            .map(|track| {
                let drums = track.instrument.as_ref().is_some_and(|i| {
                    i.bank == DRUM_RACK_BANK
                        || (i.native_device().is_none() && i.resolve().is_drum())
                });
                if drums {
                    return daw_core::midi_file::GM_DRUM_CHANNEL;
                }
                let channel = next;
                next = (next + 1) % 16;
                if next == daw_core::midi_file::GM_DRUM_CHANNEL {
                    next += 1;
                }
                channel
            })
            .collect()
    }

    /// Bytes of a Type 1 file with the selected MIDI clip (at bar 1) or every
    /// MIDI track's Arrangement clips (at their song positions).
    pub(super) fn midi_export_bytes(&self, all: bool) -> Result<(Vec<u8>, String), String> {
        let bpm = self
            .project
            .tempo_map
            .tempo_at(MusicalTime::ZERO)
            .map_or(120.0, |t| t.bpm());
        let signature = (
            self.project.time_signature.numerator,
            self.project.time_signature.denominator,
        );
        if all {
            let tracks: Vec<&Track> = self
                .project
                .tracks
                .iter()
                .filter(|t| t.kind == TrackKind::Midi)
                .collect();
            let channels = self.export_channels(&tracks);
            let export: Vec<daw_core::ExportMidiTrack> = tracks
                .iter()
                .zip(channels)
                .map(|(track, channel)| daw_core::ExportMidiTrack {
                    name: &track.name,
                    channel,
                    pitch_bend_range: track.pitch_bend_range,
                    clips: track
                        .clips
                        .iter()
                        .filter_map(|clip| match &clip.kind {
                            ClipKind::Midi(midi) => {
                                Some((clip.start.ticks(), clip.duration.ticks(), midi))
                            }
                            ClipKind::Audio(_) => None,
                        })
                        .collect(),
                })
                .filter(|t| !t.clips.is_empty())
                .collect();
            if export.is_empty() {
                return Err("there are no midi clips in the arrangement to export".into());
            }
            let name = format!("{}.mid", self.project.name);
            Ok((daw_core::export_midi(bpm, signature, &export)?, name))
        } else {
            let Some((track, clip)) = self.selected_clip_pair() else {
                return Err("select a midi clip to export".into());
            };
            let ClipKind::Midi(midi) = &clip.kind else {
                return Err("select a midi clip to export".into());
            };
            let channel = self.export_channels(&[track])[0];
            let export = [daw_core::ExportMidiTrack {
                name: &track.name,
                channel,
                pitch_bend_range: track.pitch_bend_range,
                clips: vec![(0, clip.duration.ticks(), midi)],
            }];
            Ok((
                daw_core::export_midi(bpm, signature, &export)?,
                format!("{}.mid", track.name),
            ))
        }
    }

    pub(super) fn export_midi_file(&mut self, all: bool) {
        let (bytes, name) = match self.midi_export_bytes(all) {
            Ok(result) => result,
            Err(err) => {
                self.error = Some(err);
                return;
            }
        };
        let safe: String = name
            .chars()
            .map(|c| if c == '/' { '-' } else { c })
            .collect();
        self.choose_midi_file(true, &safe, move |studio, mut path| {
            if !is_midi_path(&path) {
                path.set_extension("mid");
            }
            match fs::write(&path, bytes) {
                Ok(()) => studio.status = format!("midi exported: {}", path.display()),
                Err(err) => studio.error = Some(format!("midi export failed: {err}")),
            }
        });
    }
}

#[cfg(test)]
#[path = "studio_midi_file_ui_tests.rs"]
mod midi_file_ui_tests;
