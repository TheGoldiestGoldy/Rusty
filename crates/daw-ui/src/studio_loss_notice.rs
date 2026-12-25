// SPDX-License-Identifier: GPL-3.0-or-later
// What the user reads after an audio device vanished: which one, what
// stopped, what was kept and what to do next. Display only. The technical
// error stays in `Studio::error`, where queued recording still checks it.

use super::*;

#[derive(Debug)]
pub(super) struct LossNotice {
    pub(super) device: String,
    /// Saved id of the lost input. None: the playback output was lost.
    pub(super) input: Option<String>,
    pub(super) had_take: bool,
    pub(super) at: Instant,
    /// Audio files each track used before the take was closed.
    pub(super) before: HashMap<u64, HashSet<PathBuf>>,
    /// Track names and seconds kept, once the take has left the recorder.
    pub(super) kept: Option<Vec<(String, f64)>>,
    /// The technical message that belongs to this loss.
    pub(super) detail: Option<String>,
}

pub(super) fn track_audio_sources(track: &Track) -> HashSet<PathBuf> {
    track
        .clips
        .iter()
        .chain(track.session_slots.values())
        .chain(track.take_lanes.iter().map(|lane| &lane.take))
        .filter_map(|clip| match &clip.kind {
            ClipKind::Audio(audio) => Some(audio.source.clone()),
            ClipKind::Midi(_) => None,
        })
        .collect()
}

fn kept_audio_text(kept: &[(String, f64)]) -> String {
    let Some((_, first)) = kept.first() else {
        return "no audio was kept from this take.".into();
    };
    if kept
        .iter()
        .all(|(_, seconds)| (seconds - first).abs() < 0.05)
    {
        let names: Vec<_> = kept.iter().map(|(name, _)| name.as_str()).collect();
        return format!("kept: {first:.1} s on {}.", join_track_names(&names));
    }
    let lanes: Vec<_> = kept
        .iter()
        .map(|(name, seconds)| format!("{seconds:.1} s on {name}"))
        .collect();
    let lanes: Vec<_> = lanes.iter().map(String::as_str).collect();
    format!("kept: {}.", join_track_names(&lanes))
}

impl Studio {
    /// Note an input lost during the current take, before the take is closed.
    pub(super) fn note_input_loss(&mut self) {
        let Some(track_id) = self.recorder.as_ref().map(|recording| recording.track_id) else {
            return;
        };
        let resolved = self
            .track_capture_settings(Some(track_id))
            .ok()
            .map(|(source, _)| (source.saved_id().into_owned(), source.label.clone()));
        let saved = self
            .project
            .tracks
            .iter()
            .find(|track| track.id == track_id)
            .and_then(|track| {
                let label = track.record_input.clone()?;
                Some((track.record_input_id.clone().unwrap_or_default(), label))
            });
        let armed = self
            .auto_inputs
            .get(&track_id)
            .map(|(id, label)| (id.id().to_owned(), label.clone()));
        let (id, label) = resolved
            .or(saved)
            .or(armed)
            .unwrap_or_else(|| (String::new(), "the input".into()));
        self.set_loss_notice(label, Some(id), true);
    }

    pub(super) fn note_output_loss(&mut self, label: String, had_take: bool) {
        self.set_loss_notice(label, None, had_take);
    }

    fn set_loss_notice(&mut self, device: String, input: Option<String>, had_take: bool) {
        // A list requested before the loss could still name the device.
        self.capture_refresh = None;
        self.audio_health.loss = Some(LossNotice {
            device,
            input,
            had_take,
            at: Instant::now(),
            before: self
                .project
                .tracks
                .iter()
                .map(|track| (track.id, track_audio_sources(track)))
                .collect(),
            kept: None,
            detail: None,
        });
    }

    /// The current error is the technical side of the loss just noted. Any
    /// later error is about something else and stays in the status bar.
    pub(super) fn name_loss_detail(&mut self) {
        if let Some(notice) = &mut self.audio_health.loss {
            notice.detail = self.error.clone();
        }
    }

    /// Publishing the take adds its outcome to the technical error, which then
    /// still belongs to the loss.
    pub(super) fn is_loss_detail(&self, error: Option<&str>) -> bool {
        let detail = self.audio_health.loss.as_ref();
        error.is_some() && detail.is_some_and(|notice| notice.detail.as_deref() == error)
    }

    /// Fill in what was kept once the take is published. An explicit Record
    /// or Play ends the notice.
    pub(super) fn update_loss_notice(&mut self) {
        let Some(notice) = &self.audio_health.loss else {
            return;
        };
        if self.playing || self.audio_capture_active() {
            self.audio_health.loss = None;
            return;
        }
        if notice.kept.is_some() || self.audio_take_present() {
            return;
        }
        let kept = self
            .project
            .tracks
            .iter()
            .filter_map(|track| {
                let empty = HashSet::new();
                let before = notice.before.get(&track.id).unwrap_or(&empty);
                let seconds: f64 = track_audio_sources(track)
                    .difference(before)
                    .filter_map(|source| self.media.get(source))
                    .map(|media| media.frames() as f64 / f64::from(self.sample_rate))
                    .sum();
                (seconds > 0.0).then(|| (track.name.clone(), seconds))
            })
            .collect();
        if let Some(notice) = &mut self.audio_health.loss {
            notice.kept = Some(kept);
        }
    }

    /// Headline, what was kept, and what to do next.
    pub(super) fn loss_notice_text(&self) -> Option<[String; 3]> {
        let notice = self.audio_health.loss.as_ref()?;
        let device = &notice.device;
        // Only a list made after the loss says anything about the device.
        let listed = self
            .capture_devices
            .as_ref()
            .filter(|(checked, _)| *checked > notice.at)
            .and_then(|(_, result)| result.as_ref().ok());
        let present = match &notice.input {
            None => Some(self.audio_health.lost_device.is_none()),
            Some(id) => listed.map(|sources| {
                sources
                    .iter()
                    .any(|source| source.saved_id() == id.as_str())
            }),
        };
        let stopped = if notice.had_take {
            "recording stopped"
        } else {
            "playback stopped"
        };
        let headline = match present {
            Some(true) => format!("{device} is available again. nothing restarted by itself."),
            Some(false) => format!("{device} is disconnected. {stopped}."),
            None => format!("{device} stopped sending audio. {stopped}."),
        };
        let kept = match &notice.kept {
            _ if !notice.had_take => String::new(),
            None => "saving what was recorded…".into(),
            Some(kept) => kept_audio_text(kept),
        };
        // The same device can return in another mode with fewer inputs.
        let channels_changed = notice.input.is_some()
            && self.project.tracks.iter().any(|track| {
                track.input_tap.is_none()
                    && track.record_input_id.is_some()
                    && track.record_input_id == notice.input
                    && self.track_capture_settings(Some(track.id)).is_err()
            });
        let act = if notice.had_take {
            "press record for a new take"
        } else {
            "press play"
        };
        let next = match (present, channels_changed) {
            (Some(true), true) => format!(
                "next: it no longer has every input this song uses. check the inputs, then {act}."
            ),
            (Some(true), false) => format!("next: {act}. mon stays off until you press it."),
            _ => format!("next: reconnect {device}, then {act}."),
        };
        Some([headline, kept, next])
    }

    /// Whether the status bar would only repeat the notice in technical words.
    pub(super) fn loss_notice_covers_error(&self) -> bool {
        self.is_loss_detail(self.error.as_deref())
    }

    /// The notice, directly above the status bar.
    pub(super) fn loss_notice_panel(&mut self, ctx: &egui::Context) {
        self.update_loss_notice();
        if self
            .audio_health
            .loss
            .as_ref()
            .is_some_and(|notice| notice.input.is_some())
        {
            // Look for the device even when no track keeps an input open.
            self.capture_device_cache();
            ctx.request_repaint_after(Duration::from_millis(250));
        }
        let Some([headline, kept, next]) = self.loss_notice_text() else {
            return;
        };
        let back = headline.contains(" is available again.");
        let detail = self
            .audio_health
            .loss
            .as_ref()
            .and_then(|notice| notice.detail.clone());
        let mut dismissed = false;
        egui::TopBottomPanel::bottom("audio_loss_notice").show(ctx, |ui| {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.set_max_width((ui.available_width() - 96.0).max(200.0));
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(headline)
                                .font(eg_ui(17.0))
                                .color(if back { EG_BONE } else { EG_AMBER }),
                        )
                        .wrap(),
                    );
                    let body = if kept.is_empty() {
                        next
                    } else {
                        format!("{kept}  {next}")
                    };
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(body).font(eg_ui(13.0)).color(EG_BONE),
                        )
                        .wrap(),
                    );
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let key = eg_key(
                        ui,
                        "loss-notice-close",
                        Vec2::new(64.0, 24.0),
                        "CLOSE",
                        false,
                        EgKeyStyle::Toggle,
                    );
                    dismissed = key
                        .help(
                            "CLOSE",
                            detail
                                .as_deref()
                                .unwrap_or("hide this message. the kept audio stays in the song."),
                        )
                        .clicked();
                });
            });
            ui.add_space(4.0);
        });
        if dismissed {
            self.audio_health.loss = None;
        }
    }
}

#[cfg(test)]
mod loss_notice_tests {
    use super::*;

    #[test]
    fn only_the_error_of_the_loss_itself_moves_into_the_notice() {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.note_output_loss("Interface".into(), true);
        studio.error = Some("the stream stopped".into());
        studio.name_loss_detail();
        studio.update_loss_notice();
        assert!(studio.loss_notice_covers_error());
        studio.note_output_loss("Interface".into(), true);
        studio.error = Some("the stream stopped".into());
        studio.name_loss_detail();
        studio.error = Some("autosave warning: the disk is full".into());
        studio.update_loss_notice();
        assert!(studio.audio_health.loss.as_ref().unwrap().kept.is_some());
        assert!(!studio.loss_notice_covers_error());
    }
}
