// SPDX-License-Identifier: GPL-3.0-or-later
// Compact per-channel input drop-down (maturity 6, item 1.A). One small menu
// lists every physical input and its channel choices, e.g.
// "AIR 192|6 · in 1", "AIR 192|6 · in 1+2 (stereo)", plus Auto. It reads the
// cached device list only; discovery runs off the UI thread.

/// What the user picked in an input drop-down.
#[derive(Clone, Debug, PartialEq)]
enum InputChoice {
    Tap(AudioInputTap),
    /// Let Rusty pick the preferred physical input when a take starts.
    Auto,
    Source {
        id: String,
        label: String,
        channels: InputChannelMap,
    },
}

fn tap_stage_label(stage: TrackTapStage) -> &'static str {
    match stage {
        TrackTapStage::PreFx => "pre fx",
        TrackTapStage::PostFx => "post fx",
        TrackTapStage::PostMixer => "post mixer",
    }
}

fn input_tap_sources(project: &Project) -> Vec<(u64, String)> {
    project.tracks.iter()
        .filter(|track| matches!(track.kind, TrackKind::Audio | TrackKind::Midi | TrackKind::Group | TrackKind::Return))
        .map(|track| (track.id, track.name.clone()))
        .collect()
}

fn input_tap_label(tap: AudioInputTap, sources: &[(u64, String)]) -> Option<String> {
    match tap {
        AudioInputTap::Master => Some("master".into()),
        AudioInputTap::Track { track_id, stage } =>
            sources.iter().find(|(id, _)| *id == track_id)
                .map(|(_, name)| format!("{name} · {}", tap_stage_label(stage))),
    }
}

fn input_channel_short(channels: InputChannelMap) -> String {
    match channels {
        InputChannelMap::Mono(first) => format!("in {}", first + 1),
        InputChannelMap::Stereo(first) => format!("in {}+{} (stereo)", first + 1, first + 2),
    }
}

fn input_button_text(channels: InputChannelMap, auto: bool) -> String {
    if auto { return "AUTO".into(); }
    match channels {
        InputChannelMap::Mono(first) => format!("IN {}", first + 1),
        InputChannelMap::Stereo(first) => format!("{}+{}", first + 1, first + 2),
    }
}

/// Every entry of the drop-down, in order: Auto, then each input's channels.
fn input_menu_entries(devices: &[CaptureSource]) -> Vec<(String, InputChoice)> {
    let mut entries = vec![("auto (first physical input)".to_owned(), InputChoice::Auto)];
    for source in devices {
        let duplicate_label = devices
            .iter()
            .filter(|other| other.label == source.label)
            .nth(1)
            .is_some();
        let name = if duplicate_label {
            format!("{} ({})", source.label, source.id.id())
        } else {
            source.label.clone()
        };
        for channels in InputChannelMap::options(source.channels) {
            entries.push((
                format!("{name} · {}{}", input_channel_short(channels),
                    if channels.legacy().is_some() { "" } else { " (session only)" }),
                InputChoice::Source {
                    id: source.saved_id().into_owned(),
                    label: source.label.clone(),
                    channels,
                },
            ));
        }
    }
    entries
}

/// The track's saved input, as it appears in the drop-down.
struct TrackInputView {
    track_id: u64,
    tap: Option<AudioInputTap>,
    auto: bool,
    id: Option<String>,
    label: Option<String>,
    channels: InputChannelMap,
}

impl TrackInputView {
    fn of(track: &Track) -> Self {
        Self {
            track_id: track.id,
            tap: track.input_tap,
            auto: track.input_tap.is_none() && track.record_input_id.is_none() && track.record_input.is_none(),
            id: track.record_input_id.clone(),
            label: track.record_input.clone(),
            channels: track.record_input_channels.into(),
        }
    }

    fn matches(&self, choice: &InputChoice) -> bool {
        match choice {
            InputChoice::Tap(tap) => self.tap == Some(*tap),
            InputChoice::Auto => self.auto,
            InputChoice::Source { id, label, channels } => {
                self.tap.is_none() && !self.auto
                    && (self.id.as_deref() == Some(id.as_str())
                        || (self.id.is_none() && self.label.as_deref() == Some(label.as_str())))
                    && self.channels == *channels
            }
        }
    }

    /// A saved input that the current device list does not contain.
    fn missing(&self, devices: Option<&[CaptureSource]>) -> bool {
        self.tap.is_none() && !self.auto
            && devices.is_some_and(|devices| {
                select_track_capture_source(self.id.as_deref(), self.label.as_deref(), devices)
                    .is_err()
            })
    }
}

/// The rows of the open drop-down. `rects` (tests) records each row's area.
fn input_menu_rows(
    ui: &mut egui::Ui,
    devices: &[CaptureSource],
    current: &TrackInputView,
    mut rects: Option<&mut Vec<Rect>>,
) -> Option<InputChoice> {
    let mut picked = None;
    for (label, choice) in input_menu_entries(devices) {
        let row = ui.selectable_label(current.matches(&choice), label);
        if let Some(rects) = rects.as_deref_mut() {
            rects.push(row.rect);
        }
        if row.clicked() {
            picked = Some(choice);
        }
    }
    picked
}

/// Draw the compact drop-down. Returns the user's new choice, if any.
/// `devices` is `None` until the first background discovery finishes.
fn input_dropdown(
    ui: &mut egui::Ui,
    salt: impl std::hash::Hash,
    current: &TrackInputView,
    devices: Option<&Result<Vec<CaptureSource>, String>>,
    tap_sources: &[(u64, String)],
    enabled: bool,
) -> Option<InputChoice> {
    let list = devices.and_then(|result| result.as_ref().ok()).map(Vec::as_slice);
    let tap_label = current.tap.and_then(|tap| input_tap_label(tap, tap_sources));
    let missing = current.missing(list) || (current.tap.is_some() && tap_label.is_none());
    let button = match current.tap {
        Some(AudioInputTap::Master) => "MST".to_owned(),
        Some(AudioInputTap::Track { .. }) => "TAP".to_owned(),
        None => input_button_text(current.channels, current.auto),
    };
    let text = egui::RichText::new(button)
        .font(eg_mono(9.0))
        .color(if missing { RECORDING_RED } else { EG_BONE });
    let mut picked = None;
    ui.push_id(salt, |ui| {
        ui.add_enabled_ui(enabled, |ui| {
            ui.spacing_mut().button_padding = Vec2::new(4.0, 2.0);
            let response = ui.menu_button(text, |ui| { eg_menu_body(ui);
                ui.set_min_width(220.0);
                match devices {
                    None => {
                        ui.weak("looking for inputs…");
                        ui.ctx().request_repaint_after(Duration::from_millis(100));
                    }
                    Some(Err(error)) => {
                        ui.colored_label(RECORDING_RED, format!("inputs unavailable: {error}"));
                    }
                    Some(Ok(_)) => {}
                }
                if missing && current.tap.is_none() {
                    ui.colored_label(
                        RECORDING_RED,
                        format!(
                            "saved input unavailable: {}",
                            current.label.as_deref().unwrap_or("unknown")
                        ),
                    );
                    ui.separator();
                }
                if let Some(choice) = input_menu_rows(ui, list.unwrap_or(&[]), current, None) {
                    picked = Some(choice);
                    ui.close();
                }
                ui.separator();
                if ui.selectable_label(current.tap == Some(AudioInputTap::Master), "master")
                    .help("MASTER INPUT", "record the stereo master mix. it already plays through the master output.")
                    .clicked() {
                    picked = Some(InputChoice::Tap(AudioInputTap::Master));
                    ui.close();
                }
                ui.menu_button("track inputs", |ui| { eg_menu_body(ui);
                    egui::ScrollArea::vertical().max_height(380.0).show(ui, |ui| {
                        for (id, name) in tap_sources.iter().filter(|(id, _)| *id != current.track_id) {
                            ui.push_id(id, |ui| ui.menu_button(name, |ui| { eg_menu_body(ui);
                                for stage in [TrackTapStage::PreFx, TrackTapStage::PostFx, TrackTapStage::PostMixer] {
                                    let tap = AudioInputTap::Track { track_id: *id, stage };
                                    if ui.selectable_label(current.tap == Some(tap), tap_stage_label(stage))
                                        .help("TRACK INPUT", "record this stereo signal and hear it through this track when armed.")
                                        .clicked() {
                                        picked = Some(InputChoice::Tap(tap));
                                        ui.close();
                                    }
                                }
                            }));
                        }
                    });
                });
            });
            let tip = if let Some(tap) = current.tap {
                match (tap, tap_label.as_deref()) {
                    (AudioInputTap::Master, _) => "master · records the mix. it is already audible through master.".into(),
                    (_, Some(label)) => format!("{label} · stereo. arm to monitor."),
                    (_, None) => "saved track input is unavailable. pick another input.".into(),
                }
            } else if missing {
                "the saved input is not connected. pick another one here.".to_owned()
            } else if current.auto {
                "records and monitors the first physical input. click to pick one.".to_owned()
            } else {
                format!(
                    "{} · {}. click to pick another input.",
                    current.label.as_deref().unwrap_or("input"),
                    input_channel_short(current.channels)
                )
            };
            response.response.help("INPUT", tip);
        });
    });
    picked
}

impl Studio {
    fn live_input_channels(&self, track: &Track) -> InputChannelMap {
        self.session_input_channels.get(&track.id).copied()
            .unwrap_or_else(|| track.record_input_channels.into())
    }

    fn track_input_view(&self, track: &Track) -> TrackInputView {
        let mut view = TrackInputView::of(track);
        view.channels = self.live_input_channels(track);
        view
    }

    /// Non-blocking snapshot of the known inputs for drawing a drop-down.
    fn input_devices_snapshot(&mut self) -> Option<Result<Vec<CaptureSource>, String>> {
        self.capture_device_cache().cloned()
    }

    /// Write a drop-down choice to the track, exactly as the Devices window
    /// does: input id, label and channel selection.
    fn apply_track_input(&mut self, track_id: u64, choice: InputChoice) {
        if self.recorder.is_some() {
            self.status = "stop the take before changing inputs".into();
            return;
        }
        let tap = match &choice {
            InputChoice::Tap(tap) => Some(*tap),
            _ => None,
        };
        let sources = input_tap_sources(&self.project);
        let tap_label = tap.and_then(|tap| input_tap_label(tap, &sources));
        if let Some(AudioInputTap::Track { track_id: source, .. }) = tap {
            let keys: Vec<_> = resolved_sidechains(&self.project).into_iter()
                .map(|(keyed, _, source)| (source, keyed)).collect();
            if tap_label.is_none() || self.project.routing_reaches(track_id, source, &keys) {
                self.error = Some("that input is unavailable or would feed back into its source.".into());
                return;
            }
        }
        let Some(track) = self.project.track_mut(track_id) else {
            return;
        };
        if track.kind != TrackKind::Audio {
            return;
        }
        let routing_changed = track.input_tap != tap;
        track.input_tap = tap;
        self.session_input_channels.remove(&track_id);
        match choice {
            InputChoice::Tap(_) => {
                self.status = format!("{} · {}", track.name, tap_label.unwrap_or_default());
            }
            InputChoice::Auto => {
                track.record_input = None;
                track.record_input_id = None;
                track.record_input_channels = RecordInputChannels::default();
                self.status = format!("{} • input: auto", track.name);
            }
            InputChoice::Source { id, label, channels } => {
                self.status = format!("{} • {label} · {}", track.name, channels.menu_label());
                track.record_input = Some(label);
                track.record_input_id = Some(id);
                if let Some(legacy) = channels.legacy() {
                    track.record_input_channels = legacy;
                } else {
                    self.session_input_channels.insert(track_id, channels);
                }
            }
        }
        self.dirty = true;
        // The open input (if any) reopens on the new source at the next poll.
        self.input_probes.remove(&track_id);
        self.clear_track_capture_recovery(track_id);
        #[cfg(feature = "native-pipewire")]
        let routing_changed = routing_changed || self.backend == Backend::PipeWire;
        if routing_changed {
            self.restart_for_edit();
        }
    }

    /// The drop-down for one audio track, applying the choice at once.
    fn track_input_dropdown(&mut self, ui: &mut egui::Ui, track_id: u64) {
        let Some(view) = self
            .project
            .tracks
            .iter()
            .find(|track| track.id == track_id && track.kind == TrackKind::Audio)
            .map(|track| self.track_input_view(track))
        else {
            return;
        };
        let devices = self.input_devices_snapshot();
        let tap_sources = input_tap_sources(&self.project);
        if let Some(choice) =
            input_dropdown(ui, ("track-input", track_id), &view, devices.as_ref(), &tap_sources, self.recorder.is_none())
        {
            self.apply_track_input(track_id, choice);
        }
    }
}

#[cfg(test)]
mod input_picker_tests {
    use super::*;

    fn air() -> Vec<CaptureSource> {
        vec![CaptureSource {
            id: cpal::DeviceId::new(cpal::HostId::PulseAudio, "alsa_input.usb-AIR_192_6"),
            label: "AIR 192|6".into(),
            channels: 2,
        }]
    }

    #[test]
    fn menu_lists_auto_and_each_channel_of_each_input() {
        let labels: Vec<_> = input_menu_entries(&air()).into_iter().map(|(l, _)| l).collect();
        assert_eq!(
            labels,
            [
                "auto (first physical input)",
                "AIR 192|6 · in 1",
                "AIR 192|6 · in 2",
                "AIR 192|6 · in 1+2 (stereo)",
            ]
        );
    }

    #[test]
    fn picking_in_2_in_the_header_dropdown_writes_the_track_and_round_trips() {
        let ctx = eg_test_context();
        let creation = eframe::CreationContext::_new_kittest(ctx.clone());
        let mut studio = Studio::new(&creation, None);
        studio.project.tracks.clear();
        studio.add_audio_track();
        let id = studio.selected_track.unwrap();
        studio.capture_devices = Some((Instant::now(), Ok(air())));
        let view = TrackInputView::of(studio.project.tracks.iter().find(|t| t.id == id).unwrap());
        assert!(view.auto);
        // Click the "AIR 192|6 · In 2" row of the drop-down's menu.
        let devices = air();
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 600.0));
        let mut rects = Vec::new();
        let mut picked = None;
        let frame = |events: Vec<egui::Event>, rects: &mut Vec<Rect>| {
            let mut result = None;
            let _ = ctx.run(
                egui::RawInput { screen_rect: Some(screen), events, ..Default::default() },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        rects.clear();
                        result = input_menu_rows(ui, &devices, &view, Some(rects));
                    });
                },
            );
            result
        };
        let _ = frame(vec![], &mut rects);
        assert_eq!(rects.len(), 4);
        let pos = rects[2].center();
        for pressed in [true, false] {
            let mut events = vec![egui::Event::PointerMoved(pos)];
            events.push(egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            });
            if let Some(choice) = frame(events, &mut rects) {
                picked = Some(choice);
            }
        }
        let choice = picked.expect("clicked In 2 in the drop-down");
        studio.apply_track_input(id, choice);
        let track = studio.project.tracks.iter().find(|t| t.id == id).unwrap();
        assert_eq!(track.record_input_id.as_deref(), Some("alsa_input.usb-AIR_192_6"));
        assert_eq!(track.record_input_channels, RecordInputChannels::Mono2);
        let json = serde_json::to_string(&studio.project).unwrap();
        let reopened: daw_core::Project = serde_json::from_str(&json).unwrap();
        let track = reopened.tracks.iter().find(|t| t.id == id).unwrap();
        assert_eq!(track.record_input_id.as_deref(), Some("alsa_input.usb-AIR_192_6"));
        assert_eq!(track.record_input_channels, RecordInputChannels::Mono2);
        assert_eq!(track.record_input.as_deref(), Some("AIR 192|6"));
    }

    #[test]
    fn picking_track_taps_prevents_feedback_and_switches_back_to_hardware() {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project.tracks = vec![
            Track::new(1, "Source", TrackKind::Audio),
            Track::new(2, "Destination", TrackKind::Audio),
        ];
        let tap = |track_id| AudioInputTap::Track { track_id, stage: TrackTapStage::PostMixer };
        studio.apply_track_input(2, InputChoice::Tap(tap(1)));
        assert_eq!(studio.project.tracks[1].input_tap, Some(tap(1)));
        studio.apply_track_input(1, InputChoice::Tap(tap(2)));
        assert_eq!(studio.project.tracks[0].input_tap, None);
        assert!(studio.error.as_deref().unwrap().contains("feed back"));
        studio.apply_track_input(2, InputChoice::Auto);
        assert!(TrackInputView::of(&studio.project.tracks[1]).auto);
    }

    #[test]
    fn a_missing_saved_input_is_flagged() {
        let mut track = Track::new(1, "Vox", TrackKind::Audio);
        track.record_input = Some("Old USB mic".into());
        track.record_input_id = Some("alsa_input.gone".into());
        let view = TrackInputView::of(&track);
        assert!(view.missing(Some(&air())));
        assert!(!view.missing(None), "unknown until discovery finishes");
        assert!(!TrackInputView::of(&Track::new(2, "A", TrackKind::Audio)).missing(Some(&air())));
    }
}
