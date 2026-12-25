// SPDX-License-Identifier: GPL-3.0-or-later
// Groove and swing controls: the per-clip GROOVE section of the piano roll
// (with the project swing of older songs) and COMMIT GROOVE. The timing itself lives
// in daw_core::groove and is applied when playback, Session voices and export
// are compiled, so stored notes stay where the user drew them.

use super::*;

/// Swing of a drum rack track's swung pads, or None when the track has no
/// drum rack or every pad is straight.
pub(super) fn track_pad_grooves(track: &Track) -> Option<PitchGrooves> {
    track
        .instrument
        .as_ref()?
        .drum_rack
        .as_ref()
        .and_then(PitchGrooves::from_drum_rack)
}

/// Starting amount when a template is first picked for a clip.
fn default_template_amount(template: GrooveTemplate) -> f32 {
    match template {
        GrooveTemplate::Swing8 | GrooveTemplate::Swing16 | GrooveTemplate::Humanize => 50.0,
        _ => 100.0,
    }
}

/// Name of the PROJECT groove choice: "PROJECT · STRAIGHT" while the song
/// has no project swing.
fn project_groove_label(groove: &GrooveSettings) -> &'static str {
    if groove.is_straight() {
        "PROJECT · STRAIGHT"
    } else {
        "PROJECT"
    }
}

impl Studio {
    /// The groove a clip plays with, or None for exactly-as-stored timing.
    pub(super) fn clip_groove_plan(&self, clip: &Clip) -> Option<GroovePlan> {
        GroovePlan::resolve(&self.project.groove, clip.groove.as_ref())
    }

    /// Drum-pad swing of the track that holds `clip_id`.
    pub(super) fn clip_pad_grooves(&self, clip_id: u64) -> Option<PitchGrooves> {
        self.project
            .tracks
            .iter()
            .find(|track| track.all_clips().any(|clip| clip.id == clip_id))
            .and_then(track_pad_grooves)
    }

    /// Song-grid position the clip's groove is measured from: Session clips
    /// swing on their own bar grid, Arrangement clips on the song's.
    fn groove_origin(&self, clip_id: u64) -> i64 {
        self.project
            .tracks
            .iter()
            .find_map(|track| track.clips.iter().find(|clip| clip.id == clip_id))
            .map_or(0, |clip| clip.start.ticks())
    }

    /// Played (start, end) of every note in clip ticks, by note index, when
    /// the groove moves it. Used for the piano roll's ghost markers.
    pub(super) fn groove_ghosts(&self, clip: &Clip) -> Vec<Option<(i64, i64)>> {
        let ClipKind::Midi(midi) = &clip.kind else {
            return Vec::new();
        };
        let mut ghosts = vec![None; midi.notes.len()];
        let plan = self.clip_groove_plan(clip);
        let pads = self.clip_pad_grooves(clip.id);
        if plan.is_none()
            && pads.is_none()
            && midi.notes.iter().all(|note| note.step.offset_ticks == 0)
        {
            return ghosts;
        }
        for played in daw_core::groove_clip_notes(
            &midi.notes,
            clip.duration.ticks(),
            self.groove_origin(clip.id),
            plan.as_ref(),
            pads.as_ref(),
            &self.project.tempo_map,
            None,
        ) {
            if played.start != midi.notes[played.index].start.ticks() {
                ghosts[played.index] = Some((played.start, played.end));
            }
        }
        ghosts
    }

    /// Make a groove edit audible now. Arrangement re-chases the running
    /// schedule without a gap; Session rebuilds its voices.
    pub(super) fn groove_changed(&mut self) {
        self.dirty = true;
        if !self.playing {
            return;
        }
        if self.playback_view == View::Arrangement {
            self.refresh_arrangement_schedule();
        } else if !self.audio_take_present() && !self.midi_take_present() {
            self.restart_for_edit();
        }
    }

    /// Per-clip GROOVE section in the piano roll toolbar.
    pub(super) fn clip_groove_section(&mut self, ui: &mut egui::Ui, clip: &Clip) {
        let current = clip.groove;
        ui.label(
            egui::RichText::new("GROOVE")
                .font(eg_mono(9.0))
                .color(EG_ASH),
        );
        let project_label = project_groove_label(&self.project.groove);
        let selected = current.map_or(project_label, |g| g.template.label());
        let mut pick: Option<Option<GrooveTemplate>> = None;
        egui::ComboBox::from_id_salt(("clip_groove", clip.id))
            .selected_text(egui::RichText::new(selected).font(eg_mono(11.0)))
            .width(if current.is_none() { 132.0 } else { 92.0 })
            .show_ui(ui, |ui| { eg_menu_body(ui);
                if ui.selectable_label(current.is_none(), project_label)
                    .on_hover_text("follow the project swing saved with this song.").clicked() {
                    pick = Some(None);
                }
                for template in GrooveTemplate::ALL {
                    let on = current.is_some_and(|g| g.template == template);
                    if ui.selectable_label(on, template.label())
                        .on_hover_text(template.description()).clicked() {
                        pick = Some(Some(template));
                    }
                }
            })
            .response
            .on_hover_text("groove template for this clip. project follows the song's project swing; any other choice overrides it.");
        let mut changed = None;
        let mut commit_now = false;
        if let Some(choice) = pick
            && choice != current.map(|g| g.template)
        {
            changed = Some(choice.map(|template| {
                ClipGroove::new(template, default_template_amount(template), clip.id as u32)
            }));
        }
        if let Some(groove) = current.filter(|g| g.template != GrooveTemplate::Straight) {
            let mut amount = groove.amount_percent.clamp(0.0, 100.0) / 100.0;
            let response = eg_knob(ui, &mut amount, 28.0, false)
                .on_hover_cursor(egui::CursorIcon::ResizeVertical)
                .on_hover_text("groove amount for this clip: drag up for more. double-click resets to the default.");
            let mut next = groove;
            if response.changed() {
                next.amount_percent = (amount * 100.0).round();
            }
            if response.double_clicked() {
                next.amount_percent = default_template_amount(groove.template);
            }
            if next != groove {
                self.set_clip_groove(clip.id, Some(next), false);
            }
            if response.drag_stopped() || response.double_clicked() {
                self.groove_changed();
            }
            let readout = match groove.template {
                GrooveTemplate::Swing8 | GrooveTemplate::Swing16 => format!(
                    "{:.0}% = SWING {:.0}%",
                    next.amount_percent,
                    next.swing_equivalent()
                ),
                GrooveTemplate::Humanize => format!(
                    "{:.0}% ±{:.0} MS",
                    next.amount_percent,
                    daw_core::groove::HUMANIZE_MAX_MS * next.amount_percent / 100.0
                ),
                _ => format!("{:.0}%", next.amount_percent),
            };
            ui.label(
                egui::RichText::new(readout)
                    .font(eg_mono(10.5))
                    .color(EG_EMBER),
            )
            .on_hover_text("how strongly this clip's groove template is applied.");
            if groove.template == GrooveTemplate::Humanize
                && eg_key(
                    ui,
                    "groove_seed",
                    Vec2::new(64.0, 24.0),
                    &format!("SEED {}", groove.seed % 1000),
                    false,
                    EgKeyStyle::Toggle,
                )
                .on_hover_text(
                    "roll a new humanize seed. the same seed always plays the same timing.",
                )
                .clicked()
            {
                changed = Some(Some(ClipGroove {
                    seed: groove.seed.wrapping_add(1),
                    ..groove
                }));
            }
        } else if current.is_none() && !self.project.groove.is_straight() {
            let swing = self.project.groove.swing();
            ui.label(
                egui::RichText::new(format!(
                    "SWING {swing:.0}% {}",
                    self.project.groove.grid.label()
                ))
                .font(eg_mono(10.5))
                .color(EG_ASH),
            )
            .on_hover_text(
                "this song has a project swing, saved with it. clips set to project play with it.",
            );
            if eg_key(
                ui,
                "project_swing_reset",
                Vec2::new(58.0, 24.0),
                "RESET",
                false,
                EgKeyStyle::Toggle,
            )
            .help(
                "RESET SWING",
                "set the project swing back to straight. ctrl+z undoes it.",
            )
            .clicked()
            {
                self.reset_project_swing();
            }
        }
        let can_commit = self.clip_groove_plan(clip).is_some()
            && matches!(&clip.kind, ClipKind::Midi(midi) if !midi.notes.is_empty());
        ui.add_enabled_ui(can_commit, |ui| {
            if eg_key(ui, "groove_commit", Vec2::new(112.0, 24.0), "COMMIT GROOVE", false,
                EgKeyStyle::Toggle)
                .on_hover_text("write the groove into the notes and set this clip to straight so it is not applied twice. swung drum pads keep their own swing. ctrl+z undoes it.")
                .clicked() {
                commit_now = true;
            }
        });
        if let Some(groove) = changed {
            self.set_clip_groove(clip.id, groove, true);
        }
        if commit_now {
            self.commit_clip_groove(clip.id);
        }
    }

    /// RESET next to the project swing readout: straight timing again.
    fn reset_project_swing(&mut self) {
        if self.project.groove != GrooveSettings::default() {
            self.project.groove = GrooveSettings::default();
            self.groove_changed();
        }
    }

    fn set_clip_groove(&mut self, clip_id: u64, groove: Option<ClipGroove>, apply: bool) {
        let Some(target) = self
            .project
            .tracks
            .iter_mut()
            .flat_map(|track| track.all_clips_mut())
            .find(|clip| clip.id == clip_id)
        else {
            return;
        };
        if target.groove == groove {
            return;
        }
        target.groove = groove;
        self.dirty = true;
        if apply {
            self.groove_changed();
        }
    }

    /// COMMIT GROOVE: move the stored notes to where they play, then set the
    /// clip to STRAIGHT. One undo step through the project history.
    fn commit_clip_groove(&mut self, clip_id: u64) -> bool {
        let origin = self.groove_origin(clip_id);
        let pads = self.clip_pad_grooves(clip_id);
        let tempo = self.project.tempo_map.clone();
        let project_groove = self.project.groove;
        let Some(clip) = self
            .project
            .tracks
            .iter_mut()
            .flat_map(|track| track.all_clips_mut())
            .find(|clip| clip.id == clip_id)
        else {
            return false;
        };
        let Some(plan) = GroovePlan::resolve(&project_groove, clip.groove.as_ref()) else {
            return false;
        };
        let duration = clip.duration.ticks();
        let ClipKind::Midi(midi) = &mut clip.kind else {
            return false;
        };
        midi.notes =
            daw_core::commit_groove(&midi.notes, duration, origin, &plan, pads.as_ref(), &tempo);
        clip.groove = Some(ClipGroove::new(GrooveTemplate::Straight, 100.0, 0));
        self.dirty = true;
        self.groove_changed();
        true
    }
}

#[cfg(test)]
#[path = "studio_groove_ui_tests.rs"]
mod groove_ui_tests;
