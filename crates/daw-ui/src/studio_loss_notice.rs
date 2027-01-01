// SPDX-License-Identifier: GPL-3.0-or-later
// What the user reads after an audio device vanished: which one, what
// stopped, what was kept and what to do next. Display only. The technical
// error stays in `Studio::error`, where queued recording still checks it.

use super::*;
use daw_engine::OutputLoss;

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
    jack: Option<JackLoss>,
}

/// What happened to an output on JACK, how often in a row, and when last.
#[derive(Clone, Copy, Debug)]
struct JackLoss {
    loss: OutputLoss,
    times: u32,
    last: Instant,
}

impl LossNotice {
    /// The port behind this loss does not stay, so pressing Play is no help.
    pub(super) fn keeps_leaving(&self) -> bool {
        self.jack
            .is_some_and(|jack| jack.times > 1 && jack.last.elapsed() <= LEAVES_AGAIN)
    }

    /// The port behind this loss never left.
    pub(super) fn link_was_cut(&self) -> bool {
        self.jack
            .is_some_and(|jack| jack.loss == OutputLoss::LinkCut)
    }
}

/// A port that left JACK, to notice when it keeps doing so.
pub(super) struct LeavingPort {
    device: String,
    times: u32,
    last: Instant,
}

/// A port that leaves again within this time has not come back to stay.
const LEAVES_AGAIN: Duration = Duration::from_secs(30);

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

    /// An output on JACK went away. `device` names what left.
    pub(super) fn note_jack_loss(
        &mut self,
        device: String,
        loss: OutputLoss,
        had_take: bool,
        now: Instant,
    ) {
        let mut times = 1;
        if matches!(loss, OutputLoss::LinkLost | OutputLoss::LinkCut) {
            if let Some(port) = &self.audio_health.leaving_port
                && port.device == device
                && now.saturating_duration_since(port.last) <= LEAVES_AGAIN
            {
                times += port.times;
            }
            self.audio_health.leaving_port = Some(LeavingPort {
                device: device.clone(),
                times,
                last: now,
            });
        }
        self.set_loss_notice(device, None, had_take);
        if let Some(notice) = &mut self.audio_health.loss {
            notice.jack = Some(JackLoss {
                loss,
                times,
                last: now,
            });
        }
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
            jack: None,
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
        let back = present == Some(true);
        let and_back = if back { " and is back" } else { "" };
        let jack = notice.jack.map(|jack| (jack.loss, jack.times));
        let keeps = notice.keeps_leaving();
        let often = match jack {
            Some((_, times @ 2..)) => format!(" {times} times"),
            _ => String::new(),
        };
        let headline = match (jack, present) {
            (Some((OutputLoss::LinkLost, _)), _) if keeps => {
                format!("\"{device}\" keeps leaving JACK,{often} now. {stopped}.")
            }
            (Some((OutputLoss::LinkLost, _)), _) => {
                format!("\"{device}\" left JACK{often}{and_back}. {stopped}.")
            }
            (Some((OutputLoss::LinkCut, _)), _) if keeps => {
                format!("the link to \"{device}\" keeps breaking,{often} now. {stopped}.")
            }
            (Some((OutputLoss::LinkCut, _)), _) => {
                format!("the link to \"{device}\" was cut{often}. {stopped}.")
            }
            (Some((OutputLoss::RateChanged, _)), _) => {
                format!("JACK changed its sample rate. {stopped}.")
            }
            (Some((OutputLoss::ConnectionClosed, _)), _) => {
                format!("JACK closed its connection to rusty. {stopped}.")
            }
            (_, Some(true)) => {
                format!("{device} is available again. nothing restarted by itself.")
            }
            (_, Some(false)) => format!("{device} is disconnected. {stopped}."),
            (_, None) => format!("{device} stopped sending audio. {stopped}."),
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
        let next = match (jack, present, channels_changed) {
            _ if keeps => {
                "next: choose pulseaudio in OUTPUT, or restart the program behind that port.".into()
            }
            (Some((OutputLoss::RateChanged, _)), ..) => {
                let to = if notice.had_take { "" } else { " to go on" };
                format!("next: {act}{to} at the new rate.")
            }
            (_, Some(true), true) => format!(
                "next: it no longer has every input this song uses. check the inputs, then {act}."
            ),
            (Some((_, 2..)), Some(true), _) => {
                format!("next: {act}. if it happens again, choose pulseaudio in OUTPUT.")
            }
            (Some((OutputLoss::LinkCut, _)), ..) => format!("next: {act}. that links it again."),
            (_, Some(true), false) => format!("next: {act}. mon stays off until you press it."),
            (Some((OutputLoss::LinkLost, _)), ..) => format!("next: {act} when it is back."),
            (Some((OutputLoss::ConnectionClosed, _)), ..) => {
                format!("next: start JACK again, then {act}.")
            }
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
            repaint::poll(ctx, Duration::from_millis(250));
        }
        let Some([headline, kept, next]) = self.loss_notice_text() else {
            return;
        };
        let notice = self.audio_health.loss.as_ref();
        let keeps = notice.is_some_and(LossNotice::keeps_leaving);
        let back = headline.contains(" is available again.")
            || (!keeps
                && self.audio_health.lost_device.is_none()
                && notice.is_some_and(|notice| notice.jack.is_some()));
        if keeps {
            // It may have come back to stay. Then the words change.
            repaint::after(ctx, LEAVES_AGAIN);
        }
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

    const BRIDGE: &str = "M-Audio AIR PulseAudio Output";

    fn lose(studio: &mut Studio, device: &str, loss: OutputLoss, at: Instant) -> [String; 3] {
        studio.note_jack_loss(device.into(), loss, false, at);
        studio.audio_health.lost_device = Some(LostOutput {
            id: None,
            label: device.into(),
            backend: Backend::Jack,
            jack_route: None,
        });
        studio.update_loss_notice();
        studio.loss_notice_text().unwrap()
    }

    #[test]
    fn a_jack_link_that_went_away_is_named() {
        let mut studio = Studio::with_sample_rate(48_000);
        assert_eq!(
            lose(&mut studio, BRIDGE, OutputLoss::LinkLost, Instant::now()),
            [
                "\"M-Audio AIR PulseAudio Output\" left JACK. playback stopped.",
                "",
                "next: press play when it is back.",
            ]
        );
        studio.audio_health.lost_device = None;
        assert_eq!(
            studio.loss_notice_text().unwrap(),
            [
                "\"M-Audio AIR PulseAudio Output\" left JACK and is back. playback stopped.",
                "",
                "next: press play. mon stays off until you press it.",
            ]
        );
    }

    #[test]
    fn a_jack_port_that_keeps_leaving_names_the_way_out() {
        let mut studio = Studio::with_sample_rate(48_000);
        let start = Instant::now();
        let after = |seconds| start + Duration::from_secs(seconds);
        let link = OutputLoss::LinkLost;
        lose(&mut studio, BRIDGE, link, start);
        lose(&mut studio, BRIDGE, link, after(29));
        let third = [
            "\"M-Audio AIR PulseAudio Output\" keeps leaving JACK, 3 times now. playback stopped.",
            "",
            "next: choose pulseaudio in OUTPUT, or restart the program behind that port.",
        ];
        assert_eq!(lose(&mut studio, BRIDGE, link, after(58)), third);
        // Such a port is back at once. Play alone would only stop again.
        studio.audio_health.lost_device = None;
        assert_eq!(studio.loss_notice_text().unwrap(), third);
        assert_eq!(
            lose(&mut studio, BRIDGE, OutputLoss::LinkCut, after(58))[0],
            "the link to \"M-Audio AIR PulseAudio Output\" keeps breaking, 4 times now. \
             playback stopped."
        );

        let once = |text: [String; 3]| {
            assert!(
                text[0].ends_with("left JACK. playback stopped."),
                "{text:?}"
            );
            assert_eq!(text[2], "next: press play when it is back.");
        };
        once(lose(&mut studio, BRIDGE, link, after(58 + 31)));
        once(lose(&mut studio, "Speakers", link, after(90)));
        studio.clear_device_recovery();
        once(lose(&mut studio, "Speakers", link, after(91)));
    }

    #[test]
    fn a_port_that_came_back_to_stay_no_longer_keeps_leaving() {
        let mut studio = Studio::with_sample_rate(48_000);
        let ago = |seconds| Instant::now() - Duration::from_secs(seconds);
        lose(&mut studio, BRIDGE, OutputLoss::LinkLost, ago(50));
        let away = lose(&mut studio, BRIDGE, OutputLoss::LinkLost, ago(31));
        assert_eq!(
            away[0],
            "\"M-Audio AIR PulseAudio Output\" left JACK 2 times. playback stopped."
        );
        assert_eq!(away[2], "next: press play when it is back.");
        studio.audio_health.lost_device = None;
        let back = studio.loss_notice_text().unwrap();
        assert_eq!(
            back[0],
            "\"M-Audio AIR PulseAudio Output\" left JACK 2 times and is back. playback stopped."
        );
        assert_eq!(
            back[2],
            "next: press play. if it happens again, choose pulseaudio in OUTPUT."
        );
    }

    #[test]
    fn a_jack_rate_change_and_a_stopped_server_are_not_called_disconnected() {
        let mut studio = Studio::with_sample_rate(48_000);
        let now = Instant::now();
        let rate = lose(&mut studio, "JACK Output", OutputLoss::RateChanged, now);
        assert_eq!(rate[0], "JACK changed its sample rate. playback stopped.");
        assert_eq!(rate[2], "next: press play to go on at the new rate.");
        studio.audio_health.lost_device = None;
        assert_eq!(studio.loss_notice_text().unwrap(), rate);

        let server = lose(
            &mut studio,
            "JACK Output",
            OutputLoss::ConnectionClosed,
            now,
        );
        // The same signal when the server ends and when it throws out only Rusty.
        assert_eq!(
            server[0],
            "JACK closed its connection to rusty. playback stopped."
        );
        assert_eq!(server[2], "next: start JACK again, then press play.");
        studio.audio_health.lost_device = None;
        let back = studio.loss_notice_text().unwrap();
        assert_eq!(back[0], server[0]);
        assert_eq!(
            back[2],
            "next: press play. mon stays off until you press it."
        );

        studio.note_jack_loss("JACK Output".into(), OutputLoss::RateChanged, true, now);
        let take = studio.loss_notice_text().unwrap();
        assert_eq!(take[0], "JACK changed its sample rate. recording stopped.");
        assert_eq!(
            take[2],
            "next: press record for a new take at the new rate."
        );
    }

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
