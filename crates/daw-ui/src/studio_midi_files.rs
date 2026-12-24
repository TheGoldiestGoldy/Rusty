// SPDX-License-Identifier: GPL-3.0-or-later
// Standard MIDI File import (File menu, Library drag, drop on a track or the
// window) and export (selected clip or every MIDI track) through
// `daw_core::midi_file`. Parsing and encoding are pure and fast; file IO is a
// single read or write on the UI thread, never on the audio path.

fn is_midi_path(path: &Path) -> bool {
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
    fn pick_midi_path(save: bool, default_name: &str) -> Option<PathBuf> {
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
        let output = Command::new("zenity").args(&args).output().ok()?;
        let name = String::from_utf8_lossy(&output.stdout).trim().to_string();
        (output.status.success() && !name.is_empty()).then(|| PathBuf::from(name))
    }

    /// Import a .mid file. Each MIDI track (and channel) becomes a Rusty MIDI
    /// track with one clip. Dropped on an existing MIDI track, the first file
    /// track lands on it at the playhead's bar and the project tempo stays;
    /// otherwise new tracks start at bar 1 and the file's tempo and time
    /// signature are adopted.
    fn import_midi_file(&mut self, path: &Path, target: Option<u64>) {
        self.import_midi_file_to_scene(path, target, None);
    }

    /// A Session drop may name an empty slot. Other Session imports use the
    /// first empty slot, never replacing an existing clip.
    fn import_midi_file_to_scene(
        &mut self,
        path: &Path,
        target: Option<u64>,
        preferred_scene: Option<u64>,
    ) {
        if self.recorder.is_some() || self.midi_take.is_some() {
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
    fn midi_export_bytes(&self, all: bool) -> Result<(Vec<u8>, String), String> {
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

    fn export_midi_file(&mut self, all: bool) {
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
        let Some(mut path) = Self::pick_midi_path(true, &safe) else {
            return;
        };
        if !is_midi_path(&path) {
            path.set_extension("mid");
        }
        match fs::write(&path, bytes) {
            Ok(()) => self.status = format!("midi exported: {}", path.display()),
            Err(err) => self.error = Some(format!("midi export failed: {err}")),
        }
    }
}

#[cfg(test)]
mod midi_file_ui_tests {
    use super::*;

    fn test_delta(out: &mut Vec<u8>, mut value: u32) {
        let mut bytes = [0u8; 4];
        let mut index = 3;
        bytes[index] = (value & 0x7f) as u8;
        while {
            value >>= 7;
            value > 0
        } {
            index -= 1;
            bytes[index] = ((value & 0x7f) as u8) | 0x80;
        }
        out.extend_from_slice(&bytes[index..]);
    }

    fn test_smf(track: Vec<u8>) -> Vec<u8> {
        let mut bytes = vec![
            b'M', b'T', b'h', b'd', 0, 0, 0, 6, 0, 0, 0, 1, 0x03, 0xC0, b'M', b'T', b'r', b'k',
        ];
        bytes.extend_from_slice(&(track.len() as u32).to_be_bytes());
        bytes.extend_from_slice(&track);
        bytes
    }

    #[test]
    fn imported_discrete_expression_keeps_gesture_timing_in_arrangement_schedule() {
        let mut track = Vec::new();
        test_delta(&mut track, 0);
        track.extend_from_slice(&[0xB2, 74, 20]);
        test_delta(&mut track, 0);
        track.extend_from_slice(&[0xE2, 0x10, 0x4E]); // bend 10000
        test_delta(&mut track, 300);
        track.extend_from_slice(&[0x92, 60, 100]);
        test_delta(&mut track, 60);
        track.extend_from_slice(&[0xE2, 0x78, 0x55]); // bend 11000 at tick 360
        test_delta(&mut track, 10);
        track.extend_from_slice(&[0xB2, 74, 110]);
        test_delta(&mut track, 50);
        track.extend_from_slice(&[0x82, 60, 0]);
        test_delta(&mut track, 0);
        track.extend_from_slice(&[0xFF, 0x2F, 0x00]);
        let path =
            std::env::temp_dir().join(format!("rusty-discrete-import-{}.mid", std::process::id()));
        fs::write(&path, test_smf(track)).unwrap();
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project = Project::new("Discrete Import", Tempo::default());
        studio.view = View::Arrangement;
        studio.import_midi_file(&path, None);
        assert!(studio.error.is_none(), "{:?}", studio.error);
        let events = studio.compiled_midi_events();
        let tick_frame = |tick| studio.tick_to_frame(tick);
        let live = |frame: u64, wanted: daw_engine::live_plugin::LiveMidiMessage| {
            events.iter().any(|(at, command)| {
                *at == frame
                    && matches!(
                        command,
                        daw_engine::EngineCommand::LiveMidi {
                            channel: 2,
                            message,
                            ..
                        } if *message == wanted
                    )
            })
        };
        assert!(live(
            tick_frame(300),
            daw_engine::live_plugin::LiveMidiMessage::PitchBend(10_000)
        ));
        assert!(live(
            tick_frame(360),
            daw_engine::live_plugin::LiveMidiMessage::PitchBend(11_000)
        ));
        assert!(live(
            tick_frame(300),
            daw_engine::live_plugin::LiveMidiMessage::ControlChange(74, 20)
        ));
        assert!(live(
            tick_frame(370),
            daw_engine::live_plugin::LiveMidiMessage::ControlChange(74, 110)
        ));
        for (frame, command) in &events {
            if let daw_engine::EngineCommand::LiveMidi {
                channel: 2,
                message,
                ..
            } = command
            {
                match message {
                    daw_engine::live_plugin::LiveMidiMessage::PitchBend(value) => {
                        assert!(
                            matches!(*value, 8192 | 10_000 | 11_000),
                            "interpolated bend {value} at frame {frame}"
                        );
                    }
                    daw_engine::live_plugin::LiveMidiMessage::ControlChange(74, value) => {
                        // 20/110 are the authored discrete values; 64 is the
                        // explicit clip-end neutral timbre reset.
                        assert!(
                            matches!(*value, 20 | 64 | 110),
                            "interpolated timbre {value} at frame {frame}"
                        );
                    }
                    _ => {}
                }
            }
        }
        let clip_end = studio.project.tracks[0].clips[0].duration.ticks();
        assert!(
            live(
                studio.tick_to_frame(clip_end),
                daw_engine::live_plugin::LiveMidiMessage::ControlChange(74, 64)
            ),
            "expression-only timbre must reset at the clip end"
        );
        let _ = fs::remove_file(path);
    }

    #[test]
    fn imported_controller_only_channel_configures_bend_range_and_replay() {
        let mut track = Vec::new();
        for (controller, value) in [(101, 0), (100, 0), (6, 12), (38, 0), (101, 127), (100, 127)] {
            test_delta(&mut track, 0);
            track.extend_from_slice(&[0xB2, controller, value]);
        }
        test_delta(&mut track, 50);
        track.extend_from_slice(&[0xE2, 0x00, 0x60]); // half-up bend 12288
        test_delta(&mut track, 50);
        track.extend_from_slice(&[0x92, 60, 100]);
        test_delta(&mut track, 100);
        track.extend_from_slice(&[0x82, 60, 0]);
        test_delta(&mut track, 0);
        track.extend_from_slice(&[0xFF, 0x2F, 0x00]);
        let path =
            std::env::temp_dir().join(format!("rusty-range-import-{}.mid", std::process::id()));
        fs::write(&path, test_smf(track)).unwrap();
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project = Project::new("Range Import", Tempo::default());
        studio.view = View::Arrangement;
        studio.midi_mpe_recording = false;
        studio.import_midi_file(&path, None);
        assert!(studio.error.is_none(), "{:?}", studio.error);
        let track = &studio.project.tracks[0];
        assert_eq!(track.pitch_bend_range, 12);
        let ClipKind::Midi(midi) = &track.clips[0].kind else {
            panic!("midi clip")
        };
        assert_eq!(midi.midi_channel, Some(2));
        assert!(
            note_expression_channels(track)[2],
            "imported channel 2 must be configured"
        );
        let setup = studio.pitch_bend_range_setup();
        let node = Studio::track_midi_node(track.id).unwrap();
        for (controller, value) in daw_core::pitch_bend_range_rpn(12) {
            assert!(
                setup.iter().any(|command| matches!(
                    command,
                    daw_engine::EngineCommand::LiveMidi {
                        node: n,
                        channel: 2,
                        message: daw_engine::live_plugin::LiveMidiMessage::ControlChange(cc, v),
                    } if *n == node && *cc == controller && *v == value
                )),
                "missing channel-2 RPN {controller}={value}"
            );
        }
        let events = studio.compiled_midi_events();
        let frame = studio.tick_to_frame(50);
        assert!(events.iter().any(|(at, command)| {
            *at == frame
                && matches!(
                    command,
                    daw_engine::EngineCommand::LiveMidi {
                        channel: 2,
                        message: daw_engine::live_plugin::LiveMidiMessage::PitchBend(12_288),
                        ..
                    }
                )
        }));
        let (bytes, _) = studio.midi_export_bytes(true).unwrap();
        let exported = daw_core::import_midi(&bytes).unwrap();
        assert!(
            exported
                .tracks
                .iter()
                .any(|track| track.channel == 2 && track.pitch_bend_range == Some(12))
        );
        let _ = fs::remove_file(path);
    }

    #[test]
    fn imported_and_recorded_cc121_member_trajectories_agree() {
        use daw_core::model::NoteExpressionKind;
        let mut track = Vec::new();
        for (controller, value) in [(101, 0), (100, 0), (6, 12), (101, 127), (100, 127)] {
            test_delta(&mut track, 0);
            track.extend_from_slice(&[0xB2, controller, value]);
        }
        test_delta(&mut track, 0);
        track.extend_from_slice(&[0x92, 60, 100]);
        test_delta(&mut track, 60);
        track.extend_from_slice(&[0xE2, 0x00, 0x60]); // bend 12288
        test_delta(&mut track, 30);
        track.extend_from_slice(&[0xA2, 60, 90]); // poly pressure 90
        test_delta(&mut track, 30);
        track.extend_from_slice(&[0xB2, 121, 0]); // Reset All Controllers
        test_delta(&mut track, 120);
        track.extend_from_slice(&[0x82, 60, 0]);
        test_delta(&mut track, 60);
        track.extend_from_slice(&[0x92, 64, 100]);
        test_delta(&mut track, 120);
        track.extend_from_slice(&[0x82, 64, 0]);
        test_delta(&mut track, 0);
        track.extend_from_slice(&[0xFF, 0x2F, 0x00]);
        let path =
            std::env::temp_dir().join(format!("rusty-cc121-import-{}.mid", std::process::id()));
        fs::write(&path, test_smf(track)).unwrap();
        let mut imported_studio = Studio::with_sample_rate(48_000);
        imported_studio.project = Project::new("CC121 import", Tempo::default());
        imported_studio.view = View::Arrangement;
        imported_studio.import_midi_file(&path, None);
        assert!(
            imported_studio.error.is_none(),
            "{:?}",
            imported_studio.error
        );
        let _ = fs::remove_file(path);
        let imported_track = &imported_studio.project.tracks[0];
        assert_eq!(imported_track.pitch_bend_range, 12);
        let imported_clip = match &imported_track.clips[0].kind {
            ClipKind::Midi(midi) => midi,
            _ => panic!("imported MIDI clip"),
        };

        let mut recorded_studio = Studio::with_sample_rate(48_000);
        recorded_studio.project = Project::new("CC121 recorded", Tempo::default());
        recorded_studio
            .project
            .tracks
            .push(Track::new(1, "Keys", TrackKind::Midi));
        recorded_studio.selected_track = Some(1);
        recorded_studio.midi_mpe_recording = true;
        recorded_studio.next_id = 10;
        let mut take = MidiTake::new(1, 0, 48_000, recorded_studio.project.tempo_map.clone());
        take.mpe_enabled = true;
        recorded_studio.midi_take = Some(take);
        let node = Studio::track_midi_node(1).unwrap();
        let routed = |event| RoutedMidi {
            port: Arc::from("Port A"),
            event,
            time_ns: 0,
            node: Some(node),
            delivered: true,
            retrigger_release: None,
            delivery_id: 0,
        };
        for (tick, event) in [
            (
                0,
                MidiInputEvent::NoteOn {
                    channel: 2,
                    note: 60,
                    velocity: 100,
                },
            ),
            (
                60,
                MidiInputEvent::PitchBend {
                    channel: 2,
                    value: 12_288,
                },
            ),
            (
                90,
                MidiInputEvent::PolyPressure {
                    channel: 2,
                    note: 60,
                    value: 90,
                },
            ),
            (
                120,
                MidiInputEvent::ControlChange {
                    channel: 2,
                    controller: 121,
                    value: 0,
                },
            ),
            (
                240,
                MidiInputEvent::NoteOff {
                    channel: 2,
                    note: 60,
                },
            ),
            (
                300,
                MidiInputEvent::NoteOn {
                    channel: 2,
                    note: 64,
                    velocity: 100,
                },
            ),
            (
                420,
                MidiInputEvent::NoteOff {
                    channel: 2,
                    note: 64,
                },
            ),
        ] {
            recorded_studio.playhead_frame = recorded_studio.tick_to_frame(tick);
            recorded_studio.apply_routed_midi(routed(event));
        }
        let (_, recorded_clip, _) = recorded_studio
            .midi_take
            .take()
            .unwrap()
            .finish(recorded_studio.tick_to_frame(420));
        let value_at = |expression: &daw_core::model::NoteExpression,
                        duration: i64,
                        wanted: i64,
                        pick: fn(&NoteExpressionKind) -> Option<u16>|
         -> Option<u16> {
            let mut value = None;
            for (tick, kind) in expression.events(duration) {
                if tick > wanted {
                    break;
                }
                if let Some(picked) = pick(&kind) {
                    value = Some(picked);
                }
            }
            value
        };
        let pitch_pick = |kind: &NoteExpressionKind| match kind {
            NoteExpressionKind::Pitch(value) => Some(*value),
            _ => None,
        };
        let pressure_pick = |kind: &NoteExpressionKind| match kind {
            NoteExpressionKind::Pressure(value) => Some(u16::from(*value)),
            _ => None,
        };
        let timbre_pick = |kind: &NoteExpressionKind| match kind {
            NoteExpressionKind::Timbre(value) => Some(u16::from(*value)),
            _ => None,
        };
        let imported_first = imported_clip
            .notes
            .iter()
            .find(|note| note.pitch == 60)
            .unwrap();
        let recorded_first = recorded_clip
            .notes
            .iter()
            .find(|note| note.pitch == 60)
            .unwrap();
        let imported_expr = imported_first.expression.as_ref().unwrap();
        let recorded_expr = recorded_first.expression.as_ref().unwrap();
        for tick in [0, 60, 119, 120, 121, 239] {
            assert_eq!(
                value_at(
                    imported_expr,
                    imported_first.duration.ticks(),
                    tick,
                    pitch_pick
                ),
                value_at(
                    recorded_expr,
                    recorded_first.duration.ticks(),
                    tick,
                    pitch_pick
                ),
                "pitch trajectory differs at tick {tick}"
            );
        }
        for tick in [0, 90, 119, 120, 121, 239] {
            assert_eq!(
                value_at(
                    imported_expr,
                    imported_first.duration.ticks(),
                    tick,
                    pressure_pick
                ),
                value_at(
                    recorded_expr,
                    recorded_first.duration.ticks(),
                    tick,
                    pressure_pick
                ),
                "pressure trajectory differs at tick {tick}"
            );
        }
        for tick in [0, 120, 121, 239] {
            assert_eq!(
                value_at(
                    imported_expr,
                    imported_first.duration.ticks(),
                    tick,
                    timbre_pick
                ),
                value_at(
                    recorded_expr,
                    recorded_first.duration.ticks(),
                    tick,
                    timbre_pick
                ),
                "timbre trajectory differs at tick {tick}"
            );
        }
        assert_eq!(
            value_at(
                imported_expr,
                imported_first.duration.ticks(),
                119,
                pitch_pick
            ),
            Some(12_288)
        );
        assert_eq!(
            value_at(
                recorded_expr,
                recorded_first.duration.ticks(),
                119,
                pitch_pick
            ),
            Some(12_288)
        );
        assert_eq!(
            value_at(
                imported_expr,
                imported_first.duration.ticks(),
                120,
                pitch_pick
            ),
            Some(8192)
        );
        assert_eq!(
            value_at(
                recorded_expr,
                recorded_first.duration.ticks(),
                120,
                pitch_pick
            ),
            Some(8192)
        );
        let imported_next = imported_clip
            .notes
            .iter()
            .find(|note| note.pitch == 64)
            .unwrap();
        let recorded_next = recorded_clip
            .notes
            .iter()
            .find(|note| note.pitch == 64)
            .unwrap();
        let imported_next_expr = imported_next.expression.as_ref().unwrap();
        let recorded_next_expr = recorded_next.expression.as_ref().unwrap();
        assert_eq!(
            value_at(
                imported_next_expr,
                imported_next.duration.ticks(),
                0,
                pitch_pick
            ),
            Some(8192),
            "imported note after CC121 starts at neutral pitch"
        );
        assert_eq!(
            value_at(
                recorded_next_expr,
                recorded_next.duration.ticks(),
                0,
                pitch_pick
            ),
            Some(8192),
            "recorded note after CC121 starts at neutral pitch"
        );
        assert_eq!(
            value_at(
                imported_next_expr,
                imported_next.duration.ticks(),
                0,
                pressure_pick
            ),
            Some(0)
        );
        assert_eq!(
            value_at(
                recorded_next_expr,
                recorded_next.duration.ticks(),
                0,
                pressure_pick
            ),
            Some(0)
        );
    }

    #[test]
    fn imported_same_tick_lane_before_expression_plays_effective_bend_in_arrangement() {
        let mut track = Vec::new();
        test_delta(&mut track, 0);
        track.extend_from_slice(&[0xE2, 0x00, 0x40]); // unowned bend 8192
        test_delta(&mut track, 0);
        track.extend_from_slice(&[0x92, 60, 100]);
        test_delta(&mut track, 0);
        track.extend_from_slice(&[0xE2, 0x00, 0x60]); // held-note bend 12288
        test_delta(&mut track, 100);
        track.extend_from_slice(&[0x82, 60, 0]);
        test_delta(&mut track, 0);
        track.extend_from_slice(&[0xFF, 0x2F, 0x00]);
        let path =
            std::env::temp_dir().join(format!("rusty-same-tick-import-{}.mid", std::process::id()));
        fs::write(&path, test_smf(track)).unwrap();
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project = Project::new("Same tick", Tempo::default());
        studio.view = View::Arrangement;
        studio.import_midi_file(&path, None);
        assert!(studio.error.is_none(), "{:?}", studio.error);
        let _ = fs::remove_file(path);
        let frame = studio.tick_to_frame(0);
        let bends: Vec<u16> = studio
            .compiled_midi_events()
            .into_iter()
            .filter_map(|(at, command)| match command {
                daw_engine::EngineCommand::LiveMidi {
                    channel: 2,
                    message: daw_engine::live_plugin::LiveMidiMessage::PitchBend(value),
                    ..
                } if at == frame => Some(value),
                _ => None,
            })
            .collect();
        assert_eq!(
            bends.last().copied(),
            Some(12_288),
            "effective arrangement bend: {bends:?}"
        );
        let lane_index = bends.iter().position(|value| *value == 8192);
        let expression_index = bends.iter().rposition(|value| *value == 12_288);
        assert!(
            lane_index.is_some_and(|first| expression_index.is_some_and(|last| first < last)),
            "same-tick lane event must precede note expression: {bends:?}"
        );
    }

    #[test]
    fn session_midi_import_never_replaces_an_occupied_slot() {
        let mut studio = Studio::with_sample_rate(48_000);
        let (bytes, _) = studio.midi_export_bytes(true).unwrap();
        let path =
            std::env::temp_dir().join(format!("rusty-session-import-{}.mid", std::process::id()));
        fs::write(&path, bytes).unwrap();
        studio.view = View::Session;
        let (track, occupied, original) = studio
            .project
            .tracks
            .iter()
            .find_map(|track| {
                track
                    .session_slots
                    .iter()
                    .next()
                    .filter(|_| track.kind == TrackKind::Midi)
                    .map(|(&scene, clip)| (track.id, scene, clip.clone()))
            })
            .unwrap();
        let empty = studio.first_empty_scene(track).unwrap();
        let before = studio.project.clone();
        studio.import_midi_file_to_scene(&path, Some(track), Some(occupied));
        assert_eq!(studio.project, before);
        assert!(
            studio
                .error
                .as_deref()
                .unwrap()
                .contains("empty session slot")
        );
        studio.error = None;
        studio.import_midi_file_to_scene(&path, Some(track), Some(empty));
        let track = studio
            .project
            .tracks
            .iter()
            .find(|t| t.id == track)
            .unwrap();
        assert_eq!(track.session_slots.get(&occupied), Some(&original));
        assert_eq!(studio.selected_track, Some(track.id));
        assert_eq!(studio.selected_clip, Some(track.session_slots[&empty].id));
        let extra_tracks = &studio.project.tracks[before.tracks.len()..];
        assert!(
            !extra_tracks.is_empty(),
            "the fixture imports multiple MIDI tracks"
        );
        assert!(
            extra_tracks
                .iter()
                .all(|track| track.session_slots.contains_key(&empty))
        );
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn exported_project_imports_back_as_tracks_with_notes_and_lanes() {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.view = View::Arrangement;
        // Give the first MIDI clip a bend lane so the file carries it.
        let (track_id, clip_id) = studio
            .project
            .tracks
            .iter()
            .find_map(|t| {
                t.clips
                    .iter()
                    .find(|c| matches!(c.kind, ClipKind::Midi(_)))
                    .map(|c| (t.id, c.id))
            })
            .unwrap();
        for clip in studio.project.track_mut(track_id).unwrap().clips.iter_mut() {
            if clip.id == clip_id
                && let ClipKind::Midi(midi) = &mut clip.kind
            {
                let lane = midi.controller_mut(ControllerTarget::PitchBend);
                lane.set_point(0, 0.5, false);
                lane.set_point(PPQ, 1.0, false);
            }
        }
        let midi_tracks = studio
            .project
            .tracks
            .iter()
            .filter(|t| {
                t.kind == TrackKind::Midi
                    && t.clips.iter().any(|c| matches!(c.kind, ClipKind::Midi(_)))
            })
            .count();
        let note_total: usize = studio
            .project
            .tracks
            .iter()
            .flat_map(|t| &t.clips)
            .map(|c| match &c.kind {
                ClipKind::Midi(m) => m.notes.iter().filter(|n| !n.muted).count(),
                _ => 0,
            })
            .sum();
        let (bytes, _) = studio.midi_export_bytes(true).unwrap();
        let dir = std::env::temp_dir().join(format!("rusty-midi-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("song.mid");
        fs::write(&path, bytes).unwrap();
        let before = studio.project.tracks.len();
        studio.import_midi_file(&path, None);
        assert!(studio.error.is_none(), "{:?}", studio.error);
        let added = &studio.project.tracks[before..];
        assert_eq!(added.len(), midi_tracks);
        let imported_notes: usize = added
            .iter()
            .flat_map(|t| &t.clips)
            .map(|c| match &c.kind {
                ClipKind::Midi(m) => m.notes.len(),
                _ => 0,
            })
            .sum();
        assert_eq!(imported_notes, note_total);
        assert!(
            added
                .iter()
                .flat_map(|t| &t.clips)
                .any(|c| matches!(&c.kind,
            ClipKind::Midi(m) if m.controller(ControllerTarget::PitchBend).is_some()))
        );
        // The selected clip alone exports too.
        studio.selected_track = Some(track_id);
        studio.selected_clip = Some(clip_id);
        assert!(studio.midi_export_bytes(false).is_ok());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn imported_midi_events_keep_actual_time_and_member_channel_in_schedule() {
        fn delta(out: &mut Vec<u8>, mut value: u32) {
            let mut bytes = [0u8; 4];
            let mut index = 3;
            bytes[index] = (value & 0x7f) as u8;
            while {
                value >>= 7;
                value > 0
            } {
                index -= 1;
                bytes[index] = ((value & 0x7f) as u8) | 0x80;
            }
            out.extend_from_slice(&bytes[index..]);
        }
        let mut track = Vec::new();
        delta(&mut track, 0);
        track.extend_from_slice(&[0x92, 60, 100]);
        delta(&mut track, 240);
        track.extend_from_slice(&[0x82, 60, 0]);
        delta(&mut track, 50);
        track.extend_from_slice(&[0xE2, 0x10, 0x4E]); // pitch bend 10000 at tick 290
        delta(&mut track, 20);
        track.extend_from_slice(&[0xB2, 74, 20]); // CC74 at tick 310
        delta(&mut track, 160);
        track.extend_from_slice(&[0xD2, 30]); // channel pressure at tick 470
        delta(&mut track, 0);
        track.extend_from_slice(&[0xFF, 0x2F, 0x00]);
        let mut bytes = vec![
            b'M', b'T', b'h', b'd', 0, 0, 0, 6, 0, 0, 0, 1, 0x03, 0xC0, b'M', b'T', b'r', b'k',
        ];
        bytes.extend_from_slice(&(track.len() as u32).to_be_bytes());
        bytes.extend_from_slice(&track);
        let path =
            std::env::temp_dir().join(format!("rusty-mixed-import-{}.mid", std::process::id()));
        fs::write(&path, bytes).unwrap();
        let mut studio = Studio::with_sample_rate(48_000);
        studio.view = View::Arrangement;
        studio.import_midi_file(&path, None);
        assert!(studio.error.is_none(), "{:?}", studio.error);
        let events = studio.compiled_midi_events();
        let live = |tick: i64, wanted: daw_engine::live_plugin::LiveMidiMessage| {
            let frame = studio.tick_to_frame(tick);
            events.iter().any(|(at, command)| {
                *at == frame
                    && matches!(
                        command,
                        daw_engine::EngineCommand::LiveMidi {
                            channel: 2,
                            message,
                            ..
                        } if *message == wanted
                    )
            })
        };
        assert!(live(
            290,
            daw_engine::live_plugin::LiveMidiMessage::PitchBend(10_000)
        ));
        assert!(live(
            310,
            daw_engine::live_plugin::LiveMidiMessage::ControlChange(74, 20)
        ));
        assert!(live(
            470,
            daw_engine::live_plugin::LiveMidiMessage::ChannelPressure(30)
        ));
        assert!(
            !events.iter().any(|(at, command)| {
                studio.tick_to_frame(0) == *at
                    && matches!(
                        command,
                        daw_engine::EngineCommand::LiveMidi {
                            message: daw_engine::live_plugin::LiveMidiMessage::PitchBend(10_000),
                            ..
                        }
                    )
            }),
            "tick-290 bend was scheduled at the start of the clip"
        );
        assert!(
            events.iter().any(|(at, command)| {
                *at == studio.tick_to_frame(0)
                    && matches!(
                        command,
                        daw_engine::EngineCommand::LiveMidi {
                            channel: 2,
                            message: daw_engine::live_plugin::LiveMidiMessage::NoteOn(60, 100),
                            ..
                        }
                    )
            }),
            "imported note must play on its original channel"
        );
        let _ = fs::remove_file(path);
    }

    #[test]
    fn midi_paths_and_gm_programs_map_sensibly() {
        assert!(is_midi_path(Path::new("a/Beat.MID")));
        assert!(is_midi_path(Path::new("song.midi")));
        assert!(!is_midi_path(Path::new("kick.wav")));
        assert!(preset_for_program(0, true).is_none_or(|p| p.is_drum()));
        if let Some(piano) = preset_for_program(0, false) {
            assert!(!piano.is_drum());
        }
    }

    #[test]
    fn expression_only_clips_reset_across_arrangement_gaps_and_smf_export() {
        use daw_core::model::NoteExpressionKind;
        type Log = Arc<Mutex<Vec<(u8, u8, u8, u8)>>>;
        #[derive(Debug, Default)]
        struct Recorder {
            log: Log,
        }
        impl daw_engine::instruments::Instrument for Recorder {
            fn render(&mut self, _left: &mut [f32], _right: &mut [f32]) {}
            fn note_on(&mut self, _note: u8, _velocity: u8) {}
            fn note_off(&mut self, _note: u8) {}
            fn pitch_bend(&mut self, _value: u16) {}
            fn control_change(&mut self, _controller: u8, _value: u8) {}
            fn program_change(&mut self, _program: u8) {}
            fn all_notes_off(&mut self) {}
            fn reset(&mut self) {}
            fn midi_message(&mut self, channel: u8, command: u8, data1: u8, data2: u8) {
                self.log
                    .lock()
                    .unwrap()
                    .push((channel, command, data1, data2));
            }
        }
        // Channel-2 clip with no controller lanes: only the second note owns
        // bend 12288 and CC74=110.
        let mut track = Vec::new();
        test_delta(&mut track, 0);
        track.extend_from_slice(&[0x92, 60, 100]);
        test_delta(&mut track, 120);
        track.extend_from_slice(&[0x82, 60, 0]);
        test_delta(&mut track, 120);
        track.extend_from_slice(&[0x92, 64, 100]);
        test_delta(&mut track, 60);
        track.extend_from_slice(&[0xE2, 0x00, 0x60]);
        test_delta(&mut track, 0);
        track.extend_from_slice(&[0xB2, 74, 110]);
        test_delta(&mut track, 180);
        track.extend_from_slice(&[0x82, 64, 0]);
        test_delta(&mut track, 0);
        track.extend_from_slice(&[0xFF, 0x2F, 0x00]);
        let path =
            std::env::temp_dir().join(format!("rusty-expression-reset-{}.mid", std::process::id()));
        fs::write(&path, test_smf(track)).unwrap();
        for gap in [false, true] {
            let mut studio = Studio::with_sample_rate(48_000);
            studio.project = Project::new("Expression resets", Tempo::default());
            studio.view = View::Arrangement;
            studio.import_midi_file(&path, None);
            assert!(studio.error.is_none(), "{:?}", studio.error);
            let first = studio.project.tracks[0].clips[0].clone();
            let ClipKind::Midi(midi) = &first.kind else {
                panic!("expected imported MIDI clip")
            };
            assert!(midi.controllers.is_empty());
            assert!(midi.notes.iter().any(|note| {
                note.expression.as_ref().is_some_and(|expression| {
                    expression
                        .events(note.duration.ticks())
                        .iter()
                        .any(|(_, kind)| {
                            matches!(
                                kind,
                                NoteExpressionKind::Pitch(12_288) | NoteExpressionKind::Timbre(110)
                            )
                        })
                })
            }));
            let mut second = first.clone();
            second.id = 90;
            let duration = first.duration.ticks();
            let second_start_tick = duration + if gap { 4 * PPQ } else { 0 };
            second.start = MusicalTime::from_ticks(second_start_tick);
            studio.project.tracks[0].clips[0].start = MusicalTime::ZERO;
            studio.project.tracks[0].clips[0].duration = MusicalTime::from_ticks(duration);
            studio.project.tracks[0].clips.push(second);
            let first_end = studio.tick_to_frame(duration);
            let second_start = studio.tick_to_frame(second_start_tick);
            let events = studio.compiled_midi_events();
            let command = |frame: u64, wanted: daw_engine::live_plugin::LiveMidiMessage| {
                events.iter().any(|(at, command)| {
                    *at == frame
                        && matches!(
                            command,
                            daw_engine::EngineCommand::LiveMidi {
                                channel: 2,
                                message,
                                ..
                            } if *message == wanted
                        )
                })
            };
            assert!(command(
                first_end,
                daw_engine::live_plugin::LiveMidiMessage::PitchBend(8192)
            ));
            assert!(command(
                first_end,
                daw_engine::live_plugin::LiveMidiMessage::ControlChange(74, 64)
            ));
            let reset_timbre = events
                .iter()
                .position(|(at, command)| {
                    *at == first_end
                        && matches!(
                            command,
                            daw_engine::EngineCommand::LiveMidi {
                                channel: 2,
                                message: daw_engine::live_plugin::LiveMidiMessage::ControlChange(
                                    74, 64
                                ),
                                ..
                            }
                        )
                })
                .unwrap();
            let reset_bend = events
                .iter()
                .position(|(at, command)| {
                    *at == first_end
                        && matches!(
                            command,
                            daw_engine::EngineCommand::LiveMidi {
                                channel: 2,
                                message: daw_engine::live_plugin::LiveMidiMessage::PitchBend(8192),
                                ..
                            }
                        )
                })
                .unwrap();
            let next_note = events
                .iter()
                .position(|(at, command)| {
                    *at == second_start
                        && matches!(
                            command,
                            daw_engine::EngineCommand::LiveMidi {
                                channel: 2,
                                message: daw_engine::live_plugin::LiveMidiMessage::NoteOn(60, 100),
                                ..
                            }
                        )
                })
                .unwrap_or_else(|| panic!("second clip note missing (gap={gap})"));
            assert!(
                reset_bend < next_note && reset_timbre < next_note,
                "resets must precede next clip"
            );

            // Offline MidiRecorder destination sees the resets before the next note.
            let log = Arc::new(Mutex::new(Vec::new()));
            let track_id = studio.project.tracks[0].id;
            let node = Studio::track_midi_node(track_id).unwrap();
            let mut builder = GraphBuilder::new(48_000);
            let mut spec = NodeSpec::midi(node);
            spec.source = Source::SoundFont {
                instrument: Box::new(Recorder {
                    log: Arc::clone(&log),
                }),
            };
            builder.add_node(spec).add_node(NodeSpec::master(9));
            builder.route(node, 9, 1.0);
            let schedule = studio.compiled_arrangement_schedule();
            let mut graph = builder.build().unwrap();
            graph.set_sequencer(ArrangementSequencer::new(&schedule));
            let (mut controller, mut engine) = daw_engine::create_engine(graph);
            controller
                .immediate(EngineCommand::SetGain {
                    node: METRONOME_ID,
                    gain: 0.0,
                })
                .unwrap();
            controller.seek_arrangement(0, 1).unwrap();
            controller.immediate(EngineCommand::Play).unwrap();
            let mut block = [0.0_f32; 128 * 2];
            for _ in 0..=(second_start / 128 + 2) {
                engine.process_interleaved(&mut block, 2);
            }
            let messages = log.lock().unwrap().clone();
            let next_pos = messages
                .iter()
                .enumerate()
                .filter_map(|(index, &(channel, command, note, velocity))| {
                    (channel == 2 && command == 0x90 && note == 60 && velocity == 100)
                        .then_some(index)
                })
                .nth(1)
                .unwrap_or_else(|| panic!("offline second note missing: {messages:?}"));
            let bend_pos = messages
                .iter()
                .position(|&(channel, command, d1, d2)| {
                    channel == 2
                        && command == 0xE0
                        && (u16::from(d1) | (u16::from(d2) << 7)) == 8192
                })
                .expect("offline bend reset missing");
            let timbre_pos = messages
                .iter()
                .position(|&(channel, command, controller, value)| {
                    channel == 2 && command == 0xB0 && controller == 74 && value == 64
                })
                .expect("offline timbre reset missing");
            assert!(
                bend_pos < next_pos && timbre_pos < next_pos,
                "offline destination played second clip without resets (gap={gap}): {messages:?}"
            );

            let (bytes, _) = studio.midi_export_bytes(true).unwrap();
            let imported = daw_core::import_midi(&bytes).unwrap();
            let channel_2: Vec<_> = imported
                .tracks
                .iter()
                .filter(|track| track.channel == 2)
                .collect();
            assert!(
                channel_2
                    .iter()
                    .any(|track| track.clip.controller(ControllerTarget::Cc(74)).is_some()),
                "exported SMF lost expression-only timbre reset (gap={gap}): {imported:?}"
            );
        }
        let _ = fs::remove_file(path);
    }
    #[test]
    fn arrangement_and_smf_resets_follow_effective_note_streams() {
        use daw_core::StepPerformance;
        use daw_core::model::{NoteExpression, NoteExpressionPoint};
        let note_with = |pitch: u8,
                         start: i64,
                         duration: i64,
                         muted: bool,
                         step: StepPerformance,
                         expression: Option<NoteExpression>| {
            daw_core::MidiNote {
                expression,
                step,
                pitch,
                start: MusicalTime::from_ticks(start),
                duration: MusicalTime::from_ticks(duration),
                velocity: 100,
                muted,
            }
        };
        let bend = |value: u16| {
            Some(NoteExpression {
                channel: Some(2),
                pitch: vec![NoteExpressionPoint { tick: 0, value }],
                ..Default::default()
            })
        };
        let reset_at = |studio: &Studio, tick: i64| {
            let frame = studio.tick_to_frame(tick);
            studio.compiled_midi_events().iter().any(|(at, command)| {
                *at == frame
                    && matches!(
                        command,
                        daw_engine::EngineCommand::LiveMidi {
                            channel: 2,
                            message: daw_engine::live_plugin::LiveMidiMessage::PitchBend(8192),
                            ..
                        }
                    )
            })
        };
        let make_studio = |notes: Vec<daw_core::MidiNote>,
                           len: i64,
                           groove: Option<daw_core::groove::ClipGroove>| {
            let mut studio = Studio::with_sample_rate(48_000);
            studio.view = View::Arrangement;
            studio.project = Project::new("Effective resets", Tempo::from_bpm(120.0).unwrap());
            let mut clip = daw_core::MidiClip::new(notes);
            clip.midi_channel = Some(2);
            let mut track = Track::new(1, "Keys", TrackKind::Midi);
            track.clips.push(Clip {
                id: 10,
                start: MusicalTime::ZERO,
                duration: MusicalTime::from_ticks(len),
                kind: ClipKind::Midi(clip),
                scale_override: None,
                envelopes: Vec::new(),
                session_capture: None,
                take_id: None,
                groove,
                color: None,
            });
            studio.project.tracks.push(track);
            studio.selected_track = Some(1);
            studio.next_id = 100;
            studio
        };

        // The review reproducer: a later muted neutral curve must not hide
        // the audible first-half bend.
        let muted = make_studio(
            vec![
                note_with(60, 0, 480, false, Default::default(), bend(12_288)),
                note_with(62, 480, 240, true, Default::default(), bend(8192)),
                note_with(64, 480, 240, false, Default::default(), None),
            ],
            960,
            None,
        );
        assert!(
            reset_at(&muted, 960),
            "muted neutral curve hid the bend reset"
        );
        assert!(!muted.compiled_midi_events().iter().any(|(_, command)| {
            matches!(
                command,
                daw_engine::EngineCommand::LiveMidi {
                    channel: 2,
                    message: daw_engine::live_plugin::LiveMidiMessage::NoteOn(62, _),
                    ..
                }
            )
        }));
        let (bytes, _) = muted.midi_export_bytes(true).unwrap();
        let imported = daw_core::import_midi(&bytes).unwrap();
        let exported_track = imported
            .tracks
            .iter()
            .find(|track| track.channel == 2)
            .expect("exported channel 2");
        let has_reset =
            exported_track.clip.controllers.iter().any(|lane| {
                lane.target == ControllerTarget::PitchBend
                    && lane.points.iter().any(|point| {
                        point.time.ticks() == 960
                            && ControllerTarget::PitchBend.to_raw(point.value) == 8192
                    })
            }) || daw_core::clip_controller_events(&exported_track.clip.controllers, 961, false)
                .iter()
                .any(|event| {
                    event.tick >= 960
                        && event.target == ControllerTarget::PitchBend
                        && event.raw == 8192
                });
        assert!(
            has_reset,
            "SMF export lost the bend reset: {:?}",
            exported_track.clip.controllers
        );
        assert!(
            !exported_track
                .clip
                .notes
                .iter()
                .any(|note| note.pitch == 62),
            "muted note was exported"
        );

        // Probability-zero later neutral curve.
        let probability = make_studio(
            vec![
                note_with(60, 0, 480, false, Default::default(), bend(12_288)),
                note_with(
                    62,
                    480,
                    240,
                    false,
                    StepPerformance {
                        probability: 0,
                        ..Default::default()
                    },
                    bend(8192),
                ),
                note_with(64, 480, 240, false, Default::default(), None),
            ],
            960,
            None,
        );
        assert!(
            reset_at(&probability, 960),
            "probability-zero neutral curve hid reset"
        );
        assert!(
            !probability
                .compiled_midi_events()
                .iter()
                .any(|(_, command)| {
                    matches!(
                        command,
                        daw_engine::EngineCommand::LiveMidi {
                            channel: 2,
                            message: daw_engine::live_plugin::LiveMidiMessage::NoteOn(62, _),
                            ..
                        }
                    )
                })
        );

        // Offset displaces the expression emission while preserving its reset.
        let offset = make_studio(
            vec![note_with(
                60,
                0,
                480,
                false,
                StepPerformance {
                    offset_ticks: 120,
                    ..Default::default()
                },
                bend(12_288),
            )],
            960,
            None,
        );
        let offset_frame = offset.tick_to_frame(120);
        assert!(
            offset
                .compiled_midi_events()
                .iter()
                .any(|(frame, command)| {
                    *frame == offset_frame
                        && matches!(
                            command,
                            daw_engine::EngineCommand::LiveMidi {
                                channel: 2,
                                message: daw_engine::live_plugin::LiveMidiMessage::PitchBend(
                                    12_288
                                ),
                                ..
                            }
                        )
                })
        );
        assert!(reset_at(&offset, 960), "offset note lost its reset");

        // Groove moves the emission and still resets on the retained channel.
        let grooved = make_studio(
            vec![note_with(
                60,
                PPQ / 4,
                240,
                false,
                Default::default(),
                bend(12_288),
            )],
            960,
            Some(daw_core::groove::ClipGroove::new(
                daw_core::groove::GrooveTemplate::Swing16,
                60.0,
                0,
            )),
        );
        assert!(
            grooved
                .compiled_midi_events()
                .iter()
                .any(|(frame, command)| {
                    *frame != grooved.tick_to_frame(PPQ / 4)
                        && matches!(
                            command,
                            daw_engine::EngineCommand::LiveMidi {
                                channel: 2,
                                message: daw_engine::live_plugin::LiveMidiMessage::PitchBend(
                                    12_288
                                ),
                                ..
                            }
                        )
                }),
            "groove did not move the expression"
        );
        assert!(reset_at(&grooved, 960), "grooved note lost its reset");

        // Overlap shortening cuts the first note before its neutral endpoint;
        // the effective bend stays moved and must still reset at clip end.
        let shortened_expression = NoteExpression {
            channel: Some(2),
            pitch: vec![
                NoteExpressionPoint {
                    tick: 0,
                    value: 12_288,
                },
                NoteExpressionPoint {
                    tick: 200,
                    value: 8192,
                },
            ],
            ..Default::default()
        };
        let shortened = make_studio(
            vec![
                note_with(
                    60,
                    0,
                    480,
                    false,
                    Default::default(),
                    Some(shortened_expression),
                ),
                note_with(
                    60,
                    100,
                    200,
                    false,
                    StepPerformance {
                        offset_ticks: 1,
                        ..Default::default()
                    },
                    bend(12_288),
                ),
            ],
            960,
            None,
        );
        assert!(
            reset_at(&shortened, 960),
            "overlap-shortened note lost its reset"
        );
        let neutral_before_end = shortened
            .compiled_midi_events()
            .iter()
            .any(|(frame, command)| {
                *frame < shortened.tick_to_frame(960)
                    && matches!(
                        command,
                        daw_engine::EngineCommand::LiveMidi {
                            channel: 2,
                            message: daw_engine::live_plugin::LiveMidiMessage::PitchBend(8192),
                            ..
                        }
                    )
            });
        assert!(
            !neutral_before_end,
            "shortened note leaked a muted neutral endpoint before clip end"
        );
    }
}
