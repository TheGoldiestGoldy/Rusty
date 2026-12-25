// SPDX-License-Identifier: GPL-3.0-or-later
// Compact per-channel input drop-down (maturity 6, item 1.A). One small menu
// lists every physical input and its channel choices, e.g.
// "AIR 192|6 · in 1", "AIR 192|6 · in 1+2 (stereo)", plus Auto. It reads the
// cached device list only; discovery runs off the UI thread.

use super::*;

/// What the user picked in an input drop-down.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum InputChoice {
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

pub(super) fn input_tap_sources(project: &Project) -> Vec<(u64, String)> {
    project
        .tracks
        .iter()
        .filter(|track| {
            matches!(
                track.kind,
                TrackKind::Audio | TrackKind::Midi | TrackKind::Group | TrackKind::Return
            )
        })
        .map(|track| (track.id, track.name.clone()))
        .collect()
}

pub(super) fn input_tap_label(tap: AudioInputTap, sources: &[(u64, String)]) -> Option<String> {
    match tap {
        AudioInputTap::Master => Some("master".into()),
        AudioInputTap::Track { track_id, stage } => sources
            .iter()
            .find(|(id, _)| *id == track_id)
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
    if auto {
        return "AUTO".into();
    }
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
                format!(
                    "{name} · {}{}",
                    input_channel_short(channels),
                    if channels.legacy().is_some() {
                        ""
                    } else {
                        " (session only)"
                    }
                ),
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

/// An existing audio track and the hardware input it records from.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct InputOccupant {
    pub(super) track_id: u64,
    pub(super) name: String,
    pub(super) source: cpal::DeviceId,
    pub(super) channels: InputChannelMap,
    /// The track's open input is delivering a level right now. False means
    /// only that nothing is known, never that the input is disconnected.
    pub(super) signal: bool,
}

/// The occupants last published for the drop-downs, shared through egui.
pub(super) type InputOccupants = Arc<Vec<InputOccupant>>;

fn input_occupants_id() -> egui::Id {
    egui::Id::new("slate_input_occupants")
}

/// Whether two device identities reach the same physical inputs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum InputRelation {
    Same,
    Distinct,
    /// Aliases that cannot be told apart, such as Pulse and ALSA names.
    Unknown,
}

fn input_relation(a: &cpal::DeviceId, b: &cpal::DeviceId) -> InputRelation {
    use cpal::HostId::{Alsa, PulseAudio};
    if a == b {
        return InputRelation::Same;
    }
    match (a.host(), b.host()) {
        (Alsa, Alsa) => {
            // Only these PCM kinds name a kernel card and device directly.
            let exact = |id: &cpal::DeviceId| {
                ["hw:", "plughw:", "dsnoop:"]
                    .iter()
                    .any(|kind| id.id().starts_with(kind))
            };
            match (alsa_card(a), alsa_card(b)) {
                (Some(first), Some(second)) if first != second => InputRelation::Distinct,
                (Some(_), Some(_)) if exact(a) && exact(b) => {
                    if device_index(a) == device_index(b) {
                        InputRelation::Same
                    } else {
                        InputRelation::Distinct
                    }
                }
                _ => InputRelation::Unknown,
            }
        }
        (Alsa, PulseAudio) | (PulseAudio, Alsa) => InputRelation::Unknown,
        _ => InputRelation::Distinct,
    }
}

/// Why a new track's input has to be chosen by the user.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum AskReason {
    /// Every input of the preferred interface is taken.
    Full,
    /// Only inputs the project format cannot save are free.
    SessionOnly,
    /// These tracks may use the interface under another device name.
    Ambiguous(String),
}

/// The input a manually added audio track should start with.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum NewInputPlan {
    /// The first free mono input of the preferred interface that can be saved.
    Assign(InputChoice),
    /// No input can be assigned safely: ask before creating.
    Ask(AskReason),
    /// No hardware with a known channel count: leave the track on auto.
    Unassigned,
}

/// The prompt's heading for the current plan.
fn audio_add_heading(plan: &NewInputPlan) -> String {
    match plan {
        NewInputPlan::Ask(AskReason::Full) => "all inputs in use · choose one to share".into(),
        NewInputPlan::Ask(AskReason::SessionOnly) => {
            "inputs 1 and 2 are in use · share one or choose a session only input".into()
        }
        NewInputPlan::Ask(AskReason::Ambiguous(names)) => {
            format!("this interface may already be in use by {names} · choose an input")
        }
        // An input became free, or the hardware changed, while asking.
        NewInputPlan::Assign(_) | NewInputPlan::Unassigned => {
            "choose an input for the new track".into()
        }
    }
}

/// A manual Add Audio that has not created its track yet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct PendingAudioAdd {
    pub(super) group: Option<u64>,
    /// False while the first device discovery is running. Once true, only an
    /// explicit pick creates the track.
    pub(super) asking: bool,
}

fn input_channel_members(channels: InputChannelMap) -> std::ops::Range<usize> {
    match channels {
        InputChannelMap::Mono(first) => first..first + 1,
        InputChannelMap::Stereo(first) => first..first + 2,
    }
}

/// Whether a new track may be given this source without being asked for it:
/// real hardware, not a monitor or loopback, with a known channel count.
fn assignable_input_source(source: &CaptureSource) -> bool {
    let id = source.id.id();
    let loopback = [id, source.label.as_str()]
        .iter()
        .any(|text| text.to_ascii_lowercase().contains("loopback"));
    // Discovery reports two placeholder channels for a JACK graph without
    // numbered ports, and for an ALSA default PCM it could not query.
    let placeholder = source.saved_id() == ALSA_DEFAULT_INPUT
        || (source.saved_id() == JACK_DEFAULT_INPUT
            && source.channels == 2
            && source.label == "JACK capture");
    source.channels > 0
        && !loopback
        && !placeholder
        && is_physical_capture_source(id, &source.label)
}

/// Every audio track that records from hardware. An assigned track counts armed
/// or not; an auto track counts only while armed, because until then it has no
/// input of its own (every imported clip's track is on auto). Taps, missing
/// devices and channels the device does not have occupy nothing.
fn input_occupants(
    tracks: &[Track],
    session_channels: &HashMap<u64, InputChannelMap>,
    devices: &[CaptureSource],
) -> Vec<InputOccupant> {
    let alsa_listed = devices
        .iter()
        .any(|source| source.id.host() == cpal::HostId::Alsa);
    tracks
        .iter()
        .filter(|track| {
            track.kind == TrackKind::Audio
                && track.input_tap.is_none()
                && (track.armed || track.record_input_id.is_some() || track.record_input.is_some())
        })
        .filter_map(|track| {
            let channels = session_channels
                .get(&track.id)
                .copied()
                .unwrap_or_else(|| track.record_input_channels.into());
            let (source, channels) = match select_track_capture_source(
                track.record_input_id.as_deref(),
                track.record_input.as_deref(),
                devices,
            ) {
                Ok(source) => {
                    let channels = channels.for_source(source.channels);
                    if !channels.supported_by(source.channels) {
                        return None;
                    }
                    (source.id.clone(), channels)
                }
                // Other drivers do not list ALSA devices, so a saved ALSA
                // route is unlisted there rather than known to be gone.
                Err(_) if !alsa_listed => {
                    let id = track.record_input_id.as_deref()?.strip_prefix("alsa:")?;
                    (cpal::DeviceId::new(cpal::HostId::Alsa, id), channels)
                }
                Err(_) => return None,
            };
            Some(InputOccupant {
                track_id: track.id,
                name: track.name.clone(),
                source,
                channels,
                signal: false,
            })
        })
        .collect()
}

/// Up to three track names, then how many more there are.
pub(super) fn join_track_names(names: &[&str]) -> String {
    let shown = names[..names.len().min(3)].join(", ");
    if names.len() > 3 {
        format!("{shown} +{}", names.len() - 3)
    } else {
        shown
    }
}

/// The tracks using any of these channels, other than `except`.
fn input_use_note(
    source: &cpal::DeviceId,
    channels: InputChannelMap,
    occupants: &[InputOccupant],
    except: Option<u64>,
) -> Option<String> {
    let wanted = input_channel_members(channels);
    let names = |relation| {
        occupants
            .iter()
            .filter(|occupant| {
                let taken = input_channel_members(occupant.channels);
                Some(occupant.track_id) != except
                    && wanted.start < taken.end
                    && taken.start < wanted.end
                    && input_relation(&occupant.source, source) == relation
            })
            .map(|occupant| occupant.name.as_str())
            .collect::<Vec<_>>()
    };
    let notes: Vec<_> = [
        (InputRelation::Same, "in use by"),
        (InputRelation::Unknown, "may be in use by"),
    ]
    .into_iter()
    .filter_map(|(relation, text)| {
        let names = names(relation);
        (!names.is_empty()).then(|| format!("{text} {}", join_track_names(&names)))
    })
    .collect();
    (!notes.is_empty()).then(|| notes.join(" · "))
}

/// `label` with the tracks that already use this menu entry's input.
fn input_entry_label(
    label: String,
    choice: &InputChoice,
    devices: &[CaptureSource],
    occupants: &[InputOccupant],
    except: Option<u64>,
) -> String {
    let InputChoice::Source { id, channels, .. } = choice else {
        return label;
    };
    let Some(source) = devices
        .iter()
        .find(|source| source.saved_id() == id.as_str())
    else {
        return label;
    };
    let mut label = label;
    if occupants.iter().any(|occupant| {
        occupant.signal && occupant.source == source.id && occupant.channels == *channels
    }) {
        label.push_str(" · signal");
    }
    if let Some(note) = input_use_note(&source.id, *channels, occupants, except) {
        label.push_str(&format!(" · {note}"));
    }
    label
}

/// Pick the first free mono input on the interface auto would use, if the
/// project can save it. It never moves on to another interface by itself, and
/// never guesses when another track may use this one under a different name.
fn plan_new_track_input(candidates: &[CaptureSource], occupants: &[InputOccupant]) -> NewInputPlan {
    let Ok(source) = select_capture_source(None, candidates) else {
        return NewInputPlan::Unassigned;
    };
    let taken = |channel: usize| {
        occupants.iter().any(|occupant| {
            input_channel_members(occupant.channels).contains(&channel)
                && input_relation(&occupant.source, &source.id) == InputRelation::Same
        })
    };
    if (0..source.channels).all(&taken) {
        return NewInputPlan::Ask(AskReason::Full);
    }
    let unknown: Vec<_> = occupants
        .iter()
        .filter(|occupant| input_relation(&occupant.source, &source.id) == InputRelation::Unknown)
        .map(|occupant| occupant.name.as_str())
        .collect();
    if !unknown.is_empty() {
        return NewInputPlan::Ask(AskReason::Ambiguous(join_track_names(&unknown)));
    }
    (0..source.channels)
        .find(|channel| !taken(*channel) && InputChannelMap::Mono(*channel).legacy().is_some())
        .map_or(NewInputPlan::Ask(AskReason::SessionOnly), |channel| {
            NewInputPlan::Assign(InputChoice::Source {
                id: source.saved_id().into_owned(),
                label: source.label.clone(),
                channels: InputChannelMap::Mono(channel),
            })
        })
}

/// The prompt's rows: the normal input menu without auto, naming the tracks
/// that already use each input.
fn shared_input_entries(
    candidates: &[CaptureSource],
    occupants: &[InputOccupant],
) -> Vec<(String, InputChoice)> {
    input_menu_entries(candidates)
        .into_iter()
        .filter(|(_, choice)| matches!(choice, InputChoice::Source { .. }))
        .map(|(label, choice)| {
            (
                input_entry_label(label, &choice, candidates, occupants, None),
                choice,
            )
        })
        .collect()
}

/// The track's saved input, as it appears in the drop-down.
pub(super) struct TrackInputView {
    pub(super) track_id: u64,
    pub(super) tap: Option<AudioInputTap>,
    pub(super) auto: bool,
    pub(super) id: Option<String>,
    pub(super) label: Option<String>,
    pub(super) channels: InputChannelMap,
}

impl TrackInputView {
    pub(super) fn of(track: &Track) -> Self {
        Self {
            track_id: track.id,
            tap: track.input_tap,
            auto: track.input_tap.is_none()
                && track.record_input_id.is_none()
                && track.record_input.is_none(),
            id: track.record_input_id.clone(),
            label: track.record_input.clone(),
            channels: track.record_input_channels.into(),
        }
    }

    pub(super) fn matches(&self, choice: &InputChoice) -> bool {
        match choice {
            InputChoice::Tap(tap) => self.tap == Some(*tap),
            InputChoice::Auto => self.auto,
            InputChoice::Source {
                id,
                label,
                channels,
            } => {
                self.tap.is_none()
                    && !self.auto
                    && (self.id.as_deref() == Some(id.as_str())
                        || (self.id.is_none() && self.label.as_deref() == Some(label.as_str())))
                    && self.channels == *channels
            }
        }
    }

    /// A saved input that the current device list does not contain.
    pub(super) fn missing(&self, devices: Option<&[CaptureSource]>) -> bool {
        self.tap.is_none()
            && !self.auto
            && devices.is_some_and(|devices| {
                select_track_capture_source(self.id.as_deref(), self.label.as_deref(), devices)
                    .is_err()
            })
    }

    /// The other tracks recording from this track's input, if any.
    fn sharing(&self, devices: &[CaptureSource], occupants: &[InputOccupant]) -> Option<String> {
        // An unarmed auto track has no input of its own yet, so it shares none.
        if !occupants
            .iter()
            .any(|occupant| occupant.track_id == self.track_id)
        {
            return None;
        }
        let source =
            select_track_capture_source(self.id.as_deref(), self.label.as_deref(), devices).ok()?;
        input_use_note(
            &source.id,
            self.channels.for_source(source.channels),
            occupants,
            Some(self.track_id),
        )
    }
}

/// The rows of the open drop-down. `rects` (tests) records each row's area.
fn input_menu_rows(
    ui: &mut egui::Ui,
    devices: &[CaptureSource],
    current: &TrackInputView,
    occupants: &[InputOccupant],
    mut rects: Option<&mut Vec<Rect>>,
) -> Option<InputChoice> {
    let mut picked = None;
    for (label, choice) in input_menu_entries(devices) {
        let label = input_entry_label(label, &choice, devices, occupants, Some(current.track_id));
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
pub(super) fn input_dropdown(
    ui: &mut egui::Ui,
    salt: impl std::hash::Hash,
    current: &TrackInputView,
    devices: Option<&Result<Vec<CaptureSource>, String>>,
    tap_sources: &[(u64, String)],
    enabled: bool,
) -> Option<InputChoice> {
    let list = devices
        .and_then(|result| result.as_ref().ok())
        .map(Vec::as_slice);
    let tap_label = current
        .tap
        .and_then(|tap| input_tap_label(tap, tap_sources));
    let missing = current.missing(list) || (current.tap.is_some() && tap_label.is_none());
    let button = match current.tap {
        Some(AudioInputTap::Master) => "MST".to_owned(),
        Some(AudioInputTap::Track { .. }) => "TAP".to_owned(),
        None => input_button_text(current.channels, current.auto),
    };
    let occupants = ui
        .ctx()
        .data(|data| data.get_temp::<InputOccupants>(input_occupants_id()))
        .unwrap_or_default();
    let sharing = current.sharing(list.unwrap_or(&[]), &occupants);
    let mut text = egui::RichText::new(button)
        .font(eg_mono(9.0))
        .color(if missing { RECORDING_RED } else { EG_BONE });
    // The key has no room for a word; the tip and the menu name the tracks.
    if sharing.is_some() {
        text = text.underline();
    }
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
                            "reconnect {}, or pick another input",
                            current.label.as_deref().unwrap_or("the saved input")
                        ),
                    );
                    ui.separator();
                }
                if let Some(note) = &sharing {
                    ui.weak(format!("shared · {note}"));
                    ui.separator();
                }
                if let Some(choice) = input_menu_rows(ui, list.unwrap_or(&[]), current, &occupants, None) {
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
                                        .help("TRACK INPUT", "record this stereo signal and hear it through this track with mon on.")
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
            let mut tip: String = if let Some(tap) = current.tap {
                match (tap, tap_label.as_deref()) {
                    (AudioInputTap::Master, _) => "master · records the mix. it is already audible through master.".into(),
                    (_, Some(label)) => format!("{label} · stereo. press mon to hear it."),
                    (_, None) => "saved track input is unavailable. pick another input.".into(),
                }
            } else if missing {
                format!("reconnect {}, or pick another input here. nothing is recorded from other hardware.",
                    current.label.as_deref().unwrap_or("the saved input"))
            } else if current.auto {
                "records the first physical input. click to pick one.".to_owned()
            } else {
                format!(
                    "{} · {}. click to pick another input.",
                    current.label.as_deref().unwrap_or("input"),
                    input_channel_short(current.channels)
                )
            };
            if let Some(note) = &sharing {
                tip.push_str(&format!(" shared · {note}."));
            }
            response.response.help("INPUT", tip);
        });
    });
    picked
}

impl Studio {
    pub(super) fn live_input_channels(&self, track: &Track) -> InputChannelMap {
        self.session_input_channels
            .get(&track.id)
            .copied()
            .unwrap_or_else(|| track.record_input_channels.into())
    }

    fn track_input_view(&self, track: &Track) -> TrackInputView {
        let mut view = TrackInputView::of(track);
        view.channels = self.live_input_channels(track);
        view
    }

    /// Non-blocking snapshot of the known inputs for drawing a drop-down.
    pub(super) fn input_devices_snapshot(&mut self) -> Option<Result<Vec<CaptureSource>, String>> {
        self.capture_device_cache().cloned()
    }

    /// Write a drop-down choice to the track, exactly as the Devices window
    /// does: input id, label and channel selection.
    pub(super) fn apply_track_input(&mut self, track_id: u64, choice: InputChoice) {
        if self.audio_take_present() {
            self.status = "stop to change input".into();
            return;
        }
        let tap = match &choice {
            InputChoice::Tap(tap) => Some(*tap),
            _ => None,
        };
        let sources = input_tap_sources(&self.project);
        let tap_label = tap.and_then(|tap| input_tap_label(tap, &sources));
        if let Some(AudioInputTap::Track {
            track_id: source, ..
        }) = tap
        {
            let keys: Vec<_> = resolved_sidechains(&self.project)
                .into_iter()
                .map(|(keyed, _, source)| (source, keyed))
                .collect();
            if tap_label.is_none() || self.project.routing_reaches(track_id, source, &keys) {
                self.error =
                    Some("that input is unavailable or would feed back into its source.".into());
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
            InputChoice::Source {
                id,
                label,
                channels,
            } => {
                self.store_source_input(track_id, id, label, channels);
            }
        }
        self.dirty = true;
        // The open input (if any) reopens on the new source at the next poll.
        self.input_probes.remove(&track_id);
        self.clear_input_monitor(track_id);
        self.clear_track_capture_recovery(track_id);
        #[cfg(feature = "native-pipewire")]
        let routing_changed = routing_changed || self.backend == Backend::PipeWire;
        if routing_changed {
            self.restart_for_edit();
        }
    }

    /// Save a hardware input on a track. Channels the project format cannot
    /// represent stay in the session map and are never written to the project.
    fn store_source_input(
        &mut self,
        track_id: u64,
        id: String,
        label: String,
        channels: InputChannelMap,
    ) {
        let Some(track) = self.project.track_mut(track_id) else {
            return;
        };
        self.status = format!("{} • {label} · {}", track.name, channels.menu_label());
        track.record_input = Some(label);
        track.record_input_id = Some(id);
        if let Some(legacy) = channels.legacy() {
            track.record_input_channels = legacy;
            self.session_input_channels.remove(&track_id);
        } else {
            self.session_input_channels.insert(track_id, channels);
        }
    }

    /// The occupants of the last known inputs. Never starts a discovery.
    fn known_input_occupants(&self) -> Vec<InputOccupant> {
        self.occupants_on(self.known_input_devices())
    }

    /// Input occupants with the levels their already open inputs report.
    fn occupants_on(&self, devices: &[CaptureSource]) -> Vec<InputOccupant> {
        let mut occupants =
            input_occupants(&self.project.tracks, &self.session_input_channels, devices);
        for occupant in &mut occupants {
            occupant.signal = matches!(self.track_input_status(occupant.track_id),
                TrackInputStatus::Ready { peak } if peak > 0.001);
        }
        occupants
    }

    fn known_input_devices(&self) -> &[CaptureSource] {
        self.capture_devices
            .as_ref()
            .and_then(|(_, result)| result.as_ref().ok())
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    /// Manual Add Audio, optionally into a group. The track gets the first free
    /// input the project can save; otherwise nothing changes until the user picks.
    pub(super) fn request_audio_track(&mut self, group: Option<u64>) {
        if self.project.tracks.len() >= MAX_TRACKS {
            self.pending_audio_add = None;
            self.add_audio_track(); // Reports the limit; adds nothing.
            return;
        }
        self.pending_audio_add = Some(PendingAudioAdd {
            group,
            asking: false,
        });
        self.advance_audio_add();
    }

    /// Assignable inputs and the tracks already using hardware. `None` until
    /// the first discovery finishes; a failed discovery has no inputs.
    fn new_track_inputs(&mut self) -> Option<(Vec<CaptureSource>, Vec<InputOccupant>)> {
        let mut devices = self.input_devices_snapshot()?.unwrap_or_default();
        // The native endpoint opens one configured input; a track naming any
        // other source would be unavailable there.
        #[cfg(feature = "native-pipewire")]
        if self.backend == Backend::PipeWire {
            devices.retain(|source| {
                self.pipewire.input.as_deref() == Some(source.saved_id().as_ref())
            });
        }
        let occupants = self.occupants_on(&devices);
        devices.retain(assignable_input_source);
        Some((devices, occupants))
    }

    /// Create the waiting track if its input is clear, or start asking.
    fn advance_audio_add(&mut self) {
        // A new track would take the selection an open file window was asked for.
        if self.file_window.is_some() {
            return;
        }
        let Some(pending) = self.pending_audio_add else {
            return;
        };
        if pending.group.is_some_and(|group| {
            !self
                .project
                .tracks
                .iter()
                .any(|track| track.id == group && track.kind == TrackKind::Group)
        }) {
            self.pending_audio_add = None;
            return;
        }
        if pending.asking {
            return;
        }
        let Some((candidates, occupants)) = self.new_track_inputs() else {
            return;
        };
        match plan_new_track_input(&candidates, &occupants) {
            NewInputPlan::Assign(choice) => self.finish_audio_add(Some(choice)),
            NewInputPlan::Unassigned => {
                let before = self.project.tracks.len();
                self.finish_audio_add(None);
                if self.project.tracks.len() > before {
                    self.status = "audio track created • connect an interface to record".into();
                }
            }
            NewInputPlan::Ask(_) => {
                self.pending_audio_add = Some(PendingAudioAdd {
                    asking: true,
                    ..pending
                });
            }
        }
    }

    /// Create the waiting track with `choice`, or on auto when there is none.
    fn finish_audio_add(&mut self, choice: Option<InputChoice>) {
        let Some(pending) = self.pending_audio_add.take() else {
            return;
        };
        let before = self.project.tracks.len();
        self.add_audio_track();
        if self.project.tracks.len() == before {
            return;
        }
        let Some(id) = self.selected_track else {
            return;
        };
        // The new track is not part of any running take, so unlike
        // `apply_track_input` this needs no recorder check.
        if let Some(InputChoice::Source {
            id: source,
            label,
            channels,
        }) = choice
        {
            self.store_source_input(id, source, label, channels);
            let sharing = self
                .project
                .tracks
                .iter()
                .find(|track| track.id == id)
                .and_then(|track| {
                    self.track_input_view(track)
                        .sharing(self.known_input_devices(), &self.known_input_occupants())
                });
            if let Some(note) = sharing {
                self.status.push_str(&format!(" · also {note}"));
            }
            #[cfg(feature = "native-pipewire")]
            if self.backend == Backend::PipeWire {
                self.restart_for_edit();
            }
        }
        if pending.group.is_some() {
            self.assign_group(id, pending.group);
        }
    }

    /// The window for an Add Audio waiting on discovery or on a shared input.
    pub(super) fn draw_audio_input_prompt(&mut self, ctx: &egui::Context) {
        self.advance_audio_add();
        // This runs every frame, so the track drop-downs can name sharers
        // without each of their callers passing the occupants along.
        let known: InputOccupants = Arc::new(self.known_input_occupants());
        ctx.data_mut(|data| data.insert_temp(input_occupants_id(), known));
        let Some(pending) = self.pending_audio_add else {
            return;
        };
        let (heading, entries) = if pending.asking {
            self.new_track_inputs()
                .map(|(candidates, occupants)| {
                    (
                        audio_add_heading(&plan_new_track_input(&candidates, &occupants)),
                        shared_input_entries(&candidates, &occupants),
                    )
                })
                .unwrap_or_default()
        } else {
            ctx.request_repaint_after(Duration::from_millis(100));
            Default::default()
        };
        let session_only = entries.iter().any(|(_, choice)|
            matches!(choice, InputChoice::Source { channels, .. } if channels.legacy().is_none()));
        let mut picked = None;
        let mut cancelled = false;
        eg_window("new audio track input")
            .id(egui::Id::new("slate_new_audio_input"))
            .collapsible(false)
            .resizable(false)
            .show(ctx, |ui| {
                if !pending.asking {
                    ui.weak("looking for inputs…");
                } else if entries.is_empty() {
                    ui.colored_label(RECORDING_RED, "connect an interface.");
                } else {
                    ui.label(heading);
                    if session_only {
                        ui.weak("session only inputs are not saved with the project.");
                    }
                    ui.weak("cancel to add no track.");
                    egui::ScrollArea::vertical()
                        .max_height(300.0)
                        .show(ui, |ui| {
                            for (label, choice) in entries {
                                if ui.button(label).clicked() {
                                    picked = Some(choice);
                                }
                            }
                        });
                }
                ui.separator();
                if ui.button("cancel").clicked() {
                    cancelled = true;
                }
                if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                    cancelled = true;
                }
            });
        if cancelled {
            self.pending_audio_add = None;
        } else if picked.is_some() {
            self.finish_audio_add(picked);
        }
    }

    /// The drop-down for one audio track, applying the choice at once.
    pub(super) fn track_input_dropdown(&mut self, ui: &mut egui::Ui, track_id: u64) {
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
        if let Some(choice) = input_dropdown(
            ui,
            ("track-input", track_id),
            &view,
            devices.as_ref(),
            &tap_sources,
            !self.audio_take_present(),
        ) {
            self.apply_track_input(track_id, choice);
        }
    }
}

#[cfg(test)]
#[path = "studio_new_track_input_tests.rs"]
mod new_track_input_tests;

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
        let labels: Vec<_> = input_menu_entries(&air())
            .into_iter()
            .map(|(l, _)| l)
            .collect();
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
                egui::RawInput {
                    screen_rect: Some(screen),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        rects.clear();
                        result = input_menu_rows(ui, &devices, &view, &[], Some(rects));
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
        assert_eq!(
            track.record_input_id.as_deref(),
            Some("alsa_input.usb-AIR_192_6")
        );
        assert_eq!(track.record_input_channels, RecordInputChannels::Mono2);
        let json = serde_json::to_string(&studio.project).unwrap();
        let reopened: daw_core::Project = serde_json::from_str(&json).unwrap();
        let track = reopened.tracks.iter().find(|t| t.id == id).unwrap();
        assert_eq!(
            track.record_input_id.as_deref(),
            Some("alsa_input.usb-AIR_192_6")
        );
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
        let tap = |track_id| AudioInputTap::Track {
            track_id,
            stage: TrackTapStage::PostMixer,
        };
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
