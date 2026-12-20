// SPDX-License-Identifier: GPL-3.0-or-later
// Drag and drop from the Library onto tracks, the FX chain tab and mixer
// strips. A single click only selects a Library row (samples also audition);
// insertion/import happens when the row is dropped on a valid target.

/// Something dragged out of the Library.
#[derive(Clone, Debug, PartialEq)]
enum LibraryItem {
    Instrument(InstrumentPreset),
    /// A Rusty built-in instrument and the factory preset to start from.
    Device(daw_engine::NativeKind, usize),
    /// A native device by its `NATIVE_DEVICES` sentinel bank.
    Native(&'static str),
    Effect(BuiltinEffectKind),
    MidiEffect(MidiEffectKind),
    Plugin(PathBuf),
    Sample(PathBuf),
    /// A Standard MIDI File.
    Midi(PathBuf),
    /// A factory pack sound: pack id, path in the pack, resolved file.
    FactorySample(String, String, PathBuf),
    /// A factory multisample instrument: pack id, SFZ path, display name.
    FactoryInstrument(String, String, String),
    /// A factory drum kit: pack id and kit index.
    FactoryKit(String, usize),
    /// A one-drop mastering or bus chain from the Mixing/Mastering Library.
    MasteringRecipe(daw_core::MasteringRecipe),
}

impl LibraryItem {
    fn label(&self) -> String {
        let file = |path: &PathBuf| path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        match self {
            Self::Instrument(preset) => preset.name.to_string(),
            Self::Device(kind, preset) => {
                format!("{} {}", kind.code(), kind.presets().get(*preset).map_or("", |p| p.name))
            }
            Self::Native(bank) => daw_core::native_device(bank)
                .map_or_else(|| (*bank).to_string(), |device| device.name.to_string()),
            Self::Effect(kind) => kind.label().to_string(),
            Self::MidiEffect(kind) => kind.label().to_string(),
            Self::Plugin(path) | Self::Sample(path) | Self::Midi(path) => file(path),
            Self::FactorySample(_, _, path) => file(path),
            Self::FactoryInstrument(_, _, name) => name.clone(),
            Self::FactoryKit(pack, kit) => format!("{pack} kit {}", kit + 1),
            Self::MasteringRecipe(recipe) => format!(
                "{} → {}",
                recipe.def().name,
                recipe.destination().label()
            ),
        }
    }
}

/// Where a Library item may go. `None` is empty Arrangement space, which
/// creates a fitting new track.
fn library_item_accepts(item: &LibraryItem, kind: Option<TrackKind>) -> bool {
    match (item, kind) {
        (LibraryItem::Instrument(_), Some(TrackKind::Midi) | None) => true,
        (LibraryItem::Instrument(_), _) => false,
        (LibraryItem::Native(_), Some(TrackKind::Midi) | None) => true,
        (LibraryItem::Native(_), _) => false,
        (LibraryItem::Device(..), Some(TrackKind::Midi) | None) => true,
        (LibraryItem::Device(..), _) => false,
        // The master takes built-in effects only.
        (LibraryItem::Plugin(_), Some(TrackKind::Master)) => false,
        (LibraryItem::Effect(_) | LibraryItem::Plugin(_), Some(_)) => true,
        (LibraryItem::Effect(_) | LibraryItem::Plugin(_), None) => false,
        (LibraryItem::MidiEffect(_), Some(TrackKind::Midi) | None) => true,
        (LibraryItem::MidiEffect(_), _) => false,
        (LibraryItem::Sample(_), Some(TrackKind::Audio) | None) => true,
        (LibraryItem::Sample(_), _) => false,
        (LibraryItem::Midi(_), Some(TrackKind::Midi) | None) => true,
        (LibraryItem::Midi(_), _) => false,
        (LibraryItem::FactorySample(..), Some(TrackKind::Audio) | None) => true,
        (LibraryItem::FactorySample(..), _) => false,
        (LibraryItem::FactoryInstrument(..) | LibraryItem::FactoryKit(..), Some(TrackKind::Midi) | None) => true,
        (LibraryItem::FactoryInstrument(..) | LibraryItem::FactoryKit(..), _) => false,
        (LibraryItem::MasteringRecipe(recipe), Some(kind)) => recipe.destination().accepts(kind),
        (LibraryItem::MasteringRecipe(_), None) => false,
    }
}

/// Drop target helper: while a Library item hovers `rect`, outline it (ember
/// when it fits, smoke when it does not). Returns the item on release.
fn library_drop_on(ui: &egui::Ui, rect: Rect, kind: Option<TrackKind>) -> Option<LibraryItem> {
    library_drop_on_target(ui, rect, kind, true)
}

fn library_drop_on_target(
    ui: &egui::Ui, rect: Rect, kind: Option<TrackKind>, accepts_clip: bool,
) -> Option<LibraryItem> {
    let ctx = ui.ctx();
    let item = egui::DragAndDrop::payload::<LibraryItem>(ctx)?;
    let fits = library_item_accepts(&item, kind)
        && (accepts_clip || !matches!(&*item,
            LibraryItem::Sample(_) | LibraryItem::FactorySample(..) | LibraryItem::Midi(_)));
    library_drop_payload_on(ui, rect, &item, fits)
}

fn library_drop_payload_on(ui: &egui::Ui, rect: Rect, item: &LibraryItem, fits: bool) -> Option<LibraryItem> {
    let ctx = ui.ctx();
    let pointer = ctx.input(|input| input.pointer.latest_pos())?;
    if !rect.contains(pointer) || !ui.clip_rect().contains(pointer) {
        return None;
    }
    ui.painter().rect_stroke(rect.shrink(1.0), 2.0,
        Stroke::new(1.5_f32, if fits { EG_EMBER } else { EG_SMOKE }), egui::StrokeKind::Inside);
    if ctx.input(|input| input.pointer.any_released()) {
        egui::DragAndDrop::take_payload::<LibraryItem>(ctx);
        return Some(item.clone());
    }
    None
}

/// A narrow slot between cards gets the drop before the whole channel does.
fn library_effect_drop_on(ui: &egui::Ui, rect: Rect) -> Option<Result<LibraryItem, &'static str>> {
    let item = egui::DragAndDrop::payload::<LibraryItem>(ui.ctx())?;
    // These items use the enclosing track target even when released over an audio effect gap.
    if matches!(&*item,
        LibraryItem::MidiEffect(_) | LibraryItem::Midi(_) | LibraryItem::Sample(_) | LibraryItem::FactorySample(..))
        || matches!(&*item, LibraryItem::MasteringRecipe(_))
    {
        return None;
    }
    let fits = matches!(&*item, LibraryItem::Effect(_))
        || matches!(&*item, LibraryItem::MasteringRecipe(recipe) if recipe.destination().accepts(TrackKind::Master))
        || matches!(&*item, LibraryItem::Plugin(path) if live_plugin_format(path).is_some());
    let item = library_drop_payload_on(ui, rect, &item, fits)?;
    // A rejection belongs to the gap as well. Don't forward it to the
    // broader channel target, where an instrument drop could replace a synth.
    Some(if fits { Ok(item) } else { Err("drop an audio effect in the gap") })
}

/// Label that follows the pointer while a Library item is dragged.
fn paint_library_drag_ghost(ctx: &egui::Context) {
    let Some(item) = egui::DragAndDrop::payload::<LibraryItem>(ctx) else { return };
    let Some(pointer) = ctx.input(|input| input.pointer.latest_pos()) else { return };
    let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Tooltip,
        egui::Id::new("library_drag_ghost")));
    let text = format!("+ {}", item.label().to_uppercase());
    let galley = painter.layout_no_wrap(text, eg_mono(10.0), EG_VOID);
    let rect = Rect::from_min_size(pointer + Vec2::new(14.0, 10.0),
        galley.size() + Vec2::new(12.0, 8.0));
    painter.rect_filled(rect, 2.0, EG_EMBER);
    painter.galley(rect.min + Vec2::new(6.0, 4.0), galley, EG_VOID);
}

/// Sample backing a Library sample row, for cue-loaded pad/sampler targets.
fn library_item_sample_ref(item: &LibraryItem) -> Option<SampleRef> {
    match item {
        LibraryItem::Sample(path) => Some(SampleRef::File { path: path.clone() }),
        LibraryItem::FactorySample(pack, path, _) => Some(SampleRef::Content {
            pack: pack.clone(),
            path: path.clone(),
        }),
        _ => None,
    }
}

impl Studio {
    /// Apply a dropped Library item to `target` (a track id), or to a new
    /// track when dropped on empty Arrangement space.
    fn apply_library_drop(&mut self, target: Option<u64>, item: LibraryItem) {
        self.apply_library_drop_at(target, item, DeviceInsertPosition::Auto);
    }

    /// The browser toolbar swap key: arm in-place replacement for the
    /// selected DRUM RACK pad or MIDI track's instrument, or turn it off.
    fn toggle_hot_swap_target(&mut self) {
        if self.library.hot_swap.is_some() {
            self.library.hot_swap = None;
            self.status = "hot-swap off".into();
            return;
        }
        let Some(track_id) = self.selected_track else {
            self.status = "select a midi track or drum pad, then arm swap".into();
            return;
        };
        let Some(track) = self.project.tracks.iter().find(|track| track.id == track_id) else {
            self.status = "select a midi track or drum pad, then arm swap".into();
            return;
        };
        if track.kind != TrackKind::Midi {
            self.status = "hot-swap targets a midi track or drum pad".into();
            return;
        }
        let is_drum = track
            .instrument
            .as_ref()
            .is_some_and(|instrument| instrument.bank == DRUM_RACK_BANK);
        if is_drum {
            let (bank, pad) = if self.drum_ui.track == Some(track_id) {
                (self.drum_ui.bank, self.drum_ui.selected_pad.min(DRUM_PADS - 1))
            } else {
                (daw_core::drum_rack::DrumBank::A, 0)
            };
            self.library.hot_swap = Some(HotSwapTarget::Pad { track: track_id, bank, pad });
            self.status = format!(
                "hot-swap on: pad {:02} · click a library sound to replace it in place",
                pad + 1
            );
        } else {
            self.library.hot_swap = Some(HotSwapTarget::Instrument { track: track_id });
            self.status = "hot-swap on: selected instrument · click a library synth or preset to swap it".into();
        }
    }

    /// Replace the armed pad or instrument in place with a clicked Library
    /// item. Returns true when the item belongs to the swap target (applied
    /// or refused with a status), false for unrelated row types.
    fn apply_hot_swap_item(&mut self, item: &LibraryItem) -> bool {
        let Some(target) = self.library.hot_swap else { return false; };
        match target {
            HotSwapTarget::Pad { track, bank, pad } => {
                let Some(sample) = library_item_sample_ref(item) else { return false; };
                if self.swap_drum_pad_sample(track, bank, pad, sample) {
                    self.status = format!(
                        "hot-swapped pad {:02} · undo restores the previous sample",
                        pad + 1
                    );
                } else if !self.project.tracks.iter().any(|candidate| candidate.id == track) {
                    self.library.hot_swap = None;
                    self.status = "hot-swap target is gone; swap off".into();
                }
                true
            }
            HotSwapTarget::Instrument { track } => {
                let compatible = matches!(
                    item,
                    LibraryItem::Instrument(_)
                        | LibraryItem::Device(..)
                        | LibraryItem::Native(_)
                        | LibraryItem::FactoryInstrument(..)
                        | LibraryItem::FactoryKit(..)
                );
                if !compatible {
                    return false;
                }
                let is_midi = self.project.tracks.iter().any(|candidate| {
                    candidate.id == track && candidate.kind == TrackKind::Midi
                });
                if !is_midi {
                    self.library.hot_swap = None;
                    self.status = "hot-swap target is gone; swap off".into();
                    return true;
                }
                if self.recorder.is_some() || self.midi_take.is_some() {
                    self.status = "finish the take before swapping instruments".into();
                    return true;
                }
                let prior = self.selected_track;
                self.selected_track = Some(track);
                let applied = match item {
                    LibraryItem::Instrument(preset) => {
                        self.assign_preset_to_selected_or_new(*preset);
                        true
                    }
                    LibraryItem::Device(kind, preset) => {
                        self.assign_native_device(*kind, *preset);
                        true
                    }
                    LibraryItem::Native(bank) => {
                        self.load_native_device(Some(track), bank);
                        true
                    }
                    LibraryItem::FactoryInstrument(pack, sfz, name) => {
                        self.load_factory_instrument(Some(track), pack, sfz, name);
                        true
                    }
                    LibraryItem::FactoryKit(pack, index) => {
                        let kit = self
                            .factory
                            .library
                            .as_ref()
                            .and_then(|library| library.pack(pack))
                            .and_then(|pack| pack.manifest.kits.get(*index))
                            .cloned();
                        if let Some(kit) = kit {
                            self.load_factory_kit(Some(track), pack, &kit);
                            true
                        } else {
                            false
                        }
                    }
                    _ => false,
                };
                if !applied {
                    self.selected_track = prior;
                    return true;
                }
                self.status = format!(
                    "hot-swapped the instrument on track {track} · undo restores the previous device"
                );
                true
            }
        }
    }

    /// Replace one DRUM RACK pad's sample in place as a single project edit.
    /// Used by hot-swap clicks, focused Enter and OS file drops onto a pad.
    fn swap_drum_pad_sample(
        &mut self,
        track_id: u64,
        bank: daw_core::drum_rack::DrumBank,
        pad: usize,
        sample: SampleRef,
    ) -> bool {
        if self.recorder.is_some() || self.midi_take.is_some() {
            self.status = "finish the take before changing pad samples".into();
            return false;
        }
        let valid = self
            .project
            .tracks
            .iter()
            .find(|track| track.id == track_id)
            .is_some_and(|track| {
                track.kind == TrackKind::Midi
                    && track
                        .instrument
                        .as_ref()
                        .is_some_and(|instrument| instrument.bank == DRUM_RACK_BANK)
            });
        if !valid || bank.note(pad).is_none() {
            self.status = "hot-swap needs a drum rack pad".into();
            return false;
        }
        self.native_samples.retry_failed();
        self.native_samples.request(&sample);
        let updated = {
            let Some(instrument) = self
                .project
                .track_mut(track_id)
                .and_then(|track| track.instrument.as_mut())
            else {
                return false;
            };
            let uid = instrument.uid;
            let rack = instrument.drum_rack.get_or_insert_with(DrumRackState::default);
            let Some(slot) = rack.pad_mut(bank, pad) else { return false; };
            slot.sample = Some(sample);
            slot.layers = None;
            slot.region = None;
            slot.fade_in_ms = 0;
            slot.fade_out_ms = 0;
            slot.reversed = false;
            if bank == daw_core::drum_rack::DrumBank::A {
                rack.kit = None;
            }
            (uid, daw_engine::DrumRackParams::from_state(rack))
        };
        if let Some(handle) = self.drum_rack_handles.get(&(track_id, updated.0)) {
            handle.set_params(updated.1);
        }
        self.dirty = true;
        self.soundfont_rebuild_pending = true;
        true
    }

    /// Enter in the focused Library: load the selected item to the chosen
    /// target. An armed hot-swap always wins; else a sample goes to the
    /// selected drum pad or sampler, otherwise the selected track decides.
    fn activate_library_item(&mut self, item: LibraryItem) {
        if self.library.hot_swap.is_some() && self.apply_hot_swap_item(&item) {
            return;
        }
        if let Some(track) = self.selected_track {
            if let Some(sample) = library_item_sample_ref(&item) {
                let instrument = self
                    .project
                    .tracks
                    .iter()
                    .find(|candidate| candidate.id == track)
                    .and_then(|track| track.instrument.as_ref());
                if instrument.is_some_and(|instrument| instrument.bank == DRUM_RACK_BANK) {
                    let pad = self.drum_ui.selected_pad.min(DRUM_PADS - 1);
                    let bank = if self.drum_ui.track == Some(track) {
                        self.drum_ui.bank
                    } else {
                        daw_core::drum_rack::DrumBank::A
                    };
                    if self.swap_drum_pad_sample(track, bank, pad, sample) {
                        self.status = format!(
                            "loaded into pad {:02} · undo restores the previous sample",
                            pad + 1
                        );
                    }
                    return;
                }
                if instrument.is_some_and(|instrument| instrument.bank == SAMPLER_BANK) {
                    self.set_sampler_sample(track, sample);
                    self.status = "loaded into the sampler · undo restores the previous sample".into();
                    return;
                }
            }
            self.apply_library_drop(Some(track), item);
        } else {
            self.apply_library_drop(None, item);
        }
    }

    /// Pointer pad target for an OS file drop onto the open DRUM RACK.
    #[cfg_attr(not(test), allow(dead_code))]
    fn os_drop_pad_at(&self, ctx: &egui::Context) -> Option<(u64, daw_core::drum_rack::DrumBank, usize)> {
        if self.detail != Detail::Channel {
            return None;
        }
        let pointer = ctx.input(|input| input.pointer.latest_pos())?;
        let track = self.selected_track?;
        if self.drum_ui.track != Some(track) || self.native_kind(track) != Some(NativeKind::DrumRack) {
            return None;
        }
        let pad = self.drum_ui.pad_rects.iter().position(|rect| {
            rect.width() > 0.0 && rect.height() > 0.0 && rect.contains(pointer)
        })?;
        Some((track, self.drum_ui.bank, pad))
    }

    /// OS file-manager drops (paths from egui/winit `text/uri-list` parsing).
    /// Folders dropped on the Library join the user's places; audio/MIDI
    /// dropped on a DRUM RACK pad replaces that pad's sample; a MIDI file or
    /// audio file otherwise follows the existing import route onto tracks.
    /// Wired from `Studio::update` by the reserved `studio.rs` drop loop.
    #[cfg_attr(not(test), allow(dead_code))]
    fn handle_os_drop(&mut self, ctx: &egui::Context, paths: Vec<PathBuf>) {
        let pointer = ctx.input(|input| input.pointer.latest_pos());
        let over_library = pointer.is_some_and(|at| self.library.panel.contains(at));
        for path in paths {
            if path.is_dir() {
                if over_library {
                    self.add_library_place(path.clone());
                    self.status = format!("added folder to the library: {}", path.display());
                } else {
                    self.status = "drop a folder onto the library to add it to your places".into();
                }
                continue;
            }
            if is_midi_path(&path) {
                self.import_midi_file(&path, None);
                continue;
            }
            if self.take_sampler_file_drop(ctx, &path) {
                continue;
            }
            if let Some((track, bank, pad)) = self.os_drop_pad_at(ctx) {
                let name = path
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned();
                if self.swap_drum_pad_sample(track, bank, pad, SampleRef::File { path: path.clone() }) {
                    self.drum_ui.selected_pad = pad;
                    self.status = format!(
                        "pad {:02} now plays {name} · undo restores the previous sample",
                        pad + 1
                    );
                }
                continue;
            }
            self.import_audio(path);
        }
    }

    fn apply_library_drop_at(&mut self, target: Option<u64>, item: LibraryItem, position: DeviceInsertPosition) {
        if matches!(&item, LibraryItem::Plugin(_)) && self.plugin_insert_blocked() {
            return;
        }
        if self.recorder.is_some() || self.midi_take.is_some() {
            self.status = "finish the take before changing devices".into();
            return;
        }
        let track = target.and_then(|id| self.project.tracks.iter().find(|track| track.id == id));
        if target.is_some() && track.is_none() {
            return;
        }
        if self.view == View::Arrangement && track.is_some_and(|track| track.frozen.is_some()) {
            self.error = Some("unfreeze the track before changing arrangement media or devices".into());
            return;
        }
        let kind = track.map(|track| track.kind);
        if !library_item_accepts(&item, kind) {
            self.status = match item {
                LibraryItem::Instrument(_) | LibraryItem::Native(_) | LibraryItem::Device(..)
                | LibraryItem::FactoryInstrument(..) | LibraryItem::FactoryKit(..) => {
                    "instruments go on midi tracks".into()
                }
                LibraryItem::Sample(_) | LibraryItem::FactorySample(..) => "audio files go on audio tracks".into(),
                LibraryItem::Midi(_) => "midi files go on midi tracks or empty space".into(),
                LibraryItem::MidiEffect(_) => "midi effects go on midi tracks".into(),
                LibraryItem::Plugin(_) if kind == Some(TrackKind::Master) => {
                    "the master takes built-in effects. put plug-ins on a return or group.".into()
                }
                LibraryItem::MasteringRecipe(recipe) => match recipe.destination() {
                    daw_core::RecipeDestination::Master => {
                        "master chains go on the master strip or its channel. select MASTER first.".into()
                    }
                    daw_core::RecipeDestination::Bus => {
                        "bus chains go on an audio, midi or group bus track".into()
                    }
                },
                _ => "drop effects onto a track, the fx chain or a mixer strip".into(),
            };
            return;
        }
        if let Some(id) = target {
            // Offline VST2 rendering acts on an existing clip. Keep that
            // selection only when the clip belongs to the target track.
            let keep_clip = matches!(&item, LibraryItem::Plugin(path) if plugin_format(path) == Some("VST2"))
                && self.selected_clip.is_some_and(|clip| self.project.tracks.iter()
                    .find(|track| track.id == id)
                    .is_some_and(|track| track.all_clips().any(|candidate| candidate.id == clip)));
            self.selected_track = Some(id);
            self.master_focus = None;
            if !keep_clip { self.selected_clip = None; }
        }
        match item {
            LibraryItem::Instrument(preset) => {
                if target.is_none() {
                    // Empty space: a new MIDI track gets the instrument.
                    self.selected_track = None;
                }
                self.assign_preset_to_selected_or_new(preset);
            }
            LibraryItem::Device(kind, preset) => {
                if target.is_none() {
                    self.selected_track = None;
                }
                self.assign_native_device(kind, preset);
            }
            LibraryItem::Native(bank) => {
                self.load_native_device(target, bank);
            }
            LibraryItem::Effect(kind) => {
                self.add_builtin_effect_at(kind, position);
            }
            LibraryItem::MidiEffect(kind) => {
                self.add_midi_effect(kind);
            }
            LibraryItem::Plugin(path) => self.request_plugin_insert_at(path, position),
            LibraryItem::Sample(path) => {
                if target.is_none() {
                    self.selected_track = None;
                }
                self.import_audio(path);
            }
            LibraryItem::Midi(path) => self.import_midi_file(&path, target),
            LibraryItem::FactorySample(pack, rel, path) => {
                if target.is_none() {
                    self.selected_track = None;
                }
                self.import_audio(path);
                if let Some(asset) = self.factory.library.as_ref().and_then(|l| l.pack(&pack))
                    .and_then(|p| p.assets.iter().find(|a| a.path == rel)).map(|a| a.id.clone())
                {
                    self.factory.remember(&asset);
                }
            }
            LibraryItem::FactoryInstrument(pack, sfz, name) => {
                self.load_factory_instrument(target, &pack, &sfz, &name);
            }
            LibraryItem::FactoryKit(pack, index) => {
                let kit = self.factory.library.as_ref().and_then(|l| l.pack(&pack))
                    .and_then(|p| p.manifest.kits.get(index)).cloned();
                if let Some(kit) = kit {
                    self.load_factory_kit(target, &pack, &kit);
                }
            }
            LibraryItem::MasteringRecipe(recipe) => {
                let target = target.map(daw_core::RecipeTarget::Track);
                self.request_recipe(recipe, target);
            }
        }
    }
}

#[cfg(test)]
mod library_dnd_tests {
    use super::*;

    /// Record a committed project state the way one app frame does.
    fn observe_swap(studio: &mut Studio) {
        let selection = studio.editor_selection();
        studio.history.observe(&mut studio.project, selection, false);
    }

    /// One MIDI track carrying a DRUM RACK with two named pads and a clean
    /// history baseline.
    fn drum_rack_studio(tag: &str) -> (Studio, u64, PathBuf) {
        let dir = std::env::temp_dir().join(format!("rusty-460-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project = Project::new("hot-swap", Tempo::from_bpm(120.0).unwrap());
        let track_id = 1;
        studio.project.tracks.push(Track::new(track_id, "KIT", TrackKind::Midi));
        studio.selected_track = Some(track_id);
        studio.load_native_device(Some(track_id), DRUM_RACK_BANK);
        if let Some(rack) = studio
            .project
            .track_mut(track_id)
            .and_then(|track| track.instrument.as_mut())
            .and_then(|instrument| instrument.drum_rack.as_mut())
        {
            rack.pads[3].sample = Some(SampleRef::File { path: dir.join("old-kick.wav") });
            rack.pads[5].sample = Some(SampleRef::File { path: dir.join("old-hit.wav") });
            rack.kit = Some("Old Kit".into());
        }
        studio.drum_ui.track = Some(track_id);
        studio.drum_ui.selected_pad = 3;
        studio.dirty = false;
        studio.soundfont_rebuild_pending = false;
        studio.history = ProjectHistory::new(&studio.project);
        (studio, track_id, dir)
    }

    fn pad_sample(studio: &Studio, track: u64, pad: usize) -> Option<SampleRef> {
        studio
            .project
            .tracks
            .iter()
            .find(|candidate| candidate.id == track)
            .and_then(|track| track.instrument.as_ref())
            .and_then(|instrument| instrument.drum_rack.as_ref())
            .and_then(|rack| rack.pads.get(pad))
            .and_then(|pad| pad.sample.clone())
    }

    #[test]
    fn hot_swap_on_a_pad_is_one_undo_step_and_undo_restores_the_previous_sample() {
        let (mut studio, track, dir) = drum_rack_studio("pad-swap");
        let before = studio.project.clone();
        let new_sample = dir.join("new-kick.wav");
        studio.library.hot_swap = Some(HotSwapTarget::Pad {
            track,
            bank: daw_core::drum_rack::DrumBank::A,
            pad: 3,
        });
        assert!(studio.apply_hot_swap_item(&LibraryItem::Sample(new_sample.clone())));
        assert_eq!(
            pad_sample(&studio, track, 3),
            Some(SampleRef::File { path: new_sample.clone() })
        );
        assert_eq!(pad_sample(&studio, track, 5), Some(SampleRef::File { path: dir.join("old-hit.wav") }));
        assert!(studio.soundfont_rebuild_pending);
        observe_swap(&mut studio);
        assert_eq!(studio.history.undo_len(), 1, "one click is one undo step");
        // Wrong row types are left to normal selection/audition, never a swap.
        assert!(!studio.apply_hot_swap_item(&LibraryItem::Effect(BuiltinEffectKind::Eq3)));
        assert_eq!(pad_sample(&studio, track, 3), Some(SampleRef::File { path: new_sample }));
        // Still armed until toggled off or replaced.
        assert!(studio.library.hot_swap.is_some());
        studio.toggle_hot_swap_target();
        assert!(studio.library.hot_swap.is_none());

        studio.history_step(false);
        assert_eq!(studio.project, before, "undo restores the previous pad sample in one step");
        studio.history_step(true);
        assert_eq!(pad_sample(&studio, track, 3), Some(SampleRef::File { path: dir.join("new-kick.wav") }));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    #[ignore = "blocked on reserved studio.rs install_project_at hook (420): clear self.library.hot_swap = None; remove ignore when the hook lands"]
    fn hot_swap_does_not_survive_project_replacement_with_reused_track_ids() {
        let (mut studio, track, dir) = drum_rack_studio("swap-project");
        let path = dir.join("same-id-reopen.rusty");
        studio.library.hot_swap = Some(HotSwapTarget::Pad {
            track,
            bank: daw_core::drum_rack::DrumBank::A,
            pad: 3,
        });
        let replacement = studio.project.clone();
        studio.install_project_at(Some(path), replacement, HashMap::new(), Vec::new());
        assert!(
            studio.library.hot_swap.is_none(),
            "replacing the project, including same-ID reopen/new project, must disarm hot-swap"
        );
        let before = studio.project.clone();
        let new_sample = dir.join("after-reopen.wav");
        assert!(
            !studio.apply_hot_swap_item(&LibraryItem::Sample(new_sample)),
            "a stale target must not replace a same-ID pad in the new project"
        );
        assert_eq!(studio.project, before);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn hot_swap_on_a_midi_track_replaces_its_instrument_in_one_undo_step() {
        let (mut studio, track, dir) = drum_rack_studio("instrument-swap");
        let before = studio.project.clone();
        studio.library.hot_swap = Some(HotSwapTarget::Instrument { track });
        let item = LibraryItem::FactoryInstrument(
            "fixture-pack".into(),
            "piano.sfz".into(),
            "Fixture Piano".into(),
        );
        assert!(studio.apply_hot_swap_item(&item));
        let loaded = studio
            .project
            .tracks
            .iter()
            .find(|candidate| candidate.id == track)
            .and_then(|track| track.instrument.as_ref())
            .and_then(|instrument| instrument.multisampler.clone())
            .expect("the MIDI track now carries the clicked factory instrument");
        assert_eq!(loaded.sfz, Some(SampleRef::Content {
            pack: "fixture-pack".into(),
            path: "piano.sfz".into(),
        }));
        observe_swap(&mut studio);
        assert_eq!(studio.history.undo_len(), 1);
        // A sample does not replace an instrument target; normal audition wins.
        assert!(!studio.apply_hot_swap_item(&LibraryItem::Sample(dir.join("x.wav"))));
        studio.history_step(false);
        assert_eq!(studio.project, before, "undo restores the drum rack instrument");
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn enter_activates_a_library_sample_into_the_selected_drum_pad() {
        let (mut studio, track, dir) = drum_rack_studio("enter-pad");
        let before = studio.project.clone();
        studio.drum_ui.selected_pad = 5;
        let path = dir.join("via-enter.wav");
        studio.activate_library_item(LibraryItem::Sample(path.clone()));
        assert_eq!(pad_sample(&studio, track, 5), Some(SampleRef::File { path }));
        assert_eq!(pad_sample(&studio, track, 3), Some(SampleRef::File { path: dir.join("old-kick.wav") }));
        observe_swap(&mut studio);
        assert_eq!(studio.history.undo_len(), 1);
        studio.history_step(false);
        assert_eq!(studio.project, before);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn focused_library_arrows_move_selection_and_enter_loads_without_global_keys() {
        let ctx = eg_test_context();
        let (mut studio, track, dir) = drum_rack_studio("keyboard");
        let path = dir.join("arrow-load.wav");
        studio.library.visible = vec![
            ("fx:EQ3".into(), LibraryItem::Effect(BuiltinEffectKind::Eq3)),
            (format!("sample:{}", path.display()), LibraryItem::Sample(path.clone())),
        ];
        let press = |studio: &mut Studio, key: egui::Key, focused: bool| {
            let _ = ctx.run(egui::RawInput {
                events: vec![egui::Event::Key {
                    key,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                }],
                ..Default::default()
            }, |ctx| {
                if focused {
                    // In the app the Library's focusable widget is drawn every
                    // frame before this handler; mirror that ownership here.
                    ctx.memory_mut(|memory| memory.request_focus(library_keyboard_id()));
                }
                studio.library_keyboard(ctx);
                assert_eq!(
                    !ctx.input(|input| input.key_pressed(key)),
                    focused,
                    "library key consumption for {key:?}"
                );
            });
        };
        // Without the Library keyboard context the browser ignores the keys.
        press(&mut studio, egui::Key::ArrowDown, false);
        assert_eq!(studio.library_selected, None);
        press(&mut studio, egui::Key::ArrowDown, true);
        assert_eq!(studio.library_selected.as_deref(), Some("fx:EQ3"));
        press(&mut studio, egui::Key::ArrowDown, true);
        assert_eq!(
            studio.library_selected,
            Some(format!("sample:{}", path.display()))
        );
        press(&mut studio, egui::Key::ArrowUp, true);
        assert_eq!(studio.library_selected.as_deref(), Some("fx:EQ3"));
        press(&mut studio, egui::Key::ArrowDown, true);
        press(&mut studio, egui::Key::Enter, true);
        assert_eq!(
            pad_sample(&studio, track, 3),
            Some(SampleRef::File { path: path.clone() }),
            "Enter loads the selected sample into the selected pad"
        );
        observe_swap(&mut studio);
        assert_eq!(studio.history.undo_len(), 1);
        let _ = fs::remove_dir_all(dir);
    }

    fn write_test_wav(path: &Path, frames: usize, rate: u32) {
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: rate,
            bits_per_sample: 32,
            sample_format: hound::SampleFormat::Float,
        };
        let mut writer = hound::WavWriter::create(path, spec).unwrap();
        for i in 0..frames {
            let sample = (std::f32::consts::TAU * 440.0 * i as f32 / rate as f32).sin() * 0.2;
            writer.write_sample(sample).unwrap();
        }
        writer.finalize().unwrap();
    }

    #[test]
    fn os_folder_drop_on_the_library_adds_a_place_without_touching_the_project() {
        let ctx = eg_test_context();
        let dir = std::env::temp_dir().join(format!("rusty-460-os-folder-{}", std::process::id()));
        let config = std::env::temp_dir().join(format!("rusty-460-os-config-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_dir_all(&config);
        fs::create_dir_all(dir.join("nested")).unwrap();
        fs::create_dir_all(&config).unwrap();
        let mut studio = Studio::with_sample_rate(48_000);
        studio.settings = AppSettings::load(Some(config.clone()));
        studio.sample_roots.clear();
        studio.rescan_library();
        studio.library.panel = Rect::from_min_size(Pos2::ZERO, Vec2::new(260.0, 600.0));
        let before = studio.project.clone();
        let _ = ctx.run(egui::RawInput {
            events: vec![egui::Event::PointerMoved(Pos2::new(100.0, 100.0))],
            ..Default::default()
        }, |ctx| studio.handle_os_drop(ctx, vec![dir.clone()]));
        assert_eq!(studio.project, before, "a folder drop never imports audio");
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            studio.pump_library_index();
            if studio.library.pending_saves == 0 && studio.settings.library_places.contains(&dir) {
                break;
            }
            assert!(std::time::Instant::now() < deadline, "folder place was not saved/confirmed");
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(studio.settings.library_places, vec![dir.clone()]);
        assert!(studio.settings.library_places.len() == 1);
        let _ = ctx.run(egui::RawInput {
            events: vec![egui::Event::PointerMoved(Pos2::new(900.0, 100.0))],
            ..Default::default()
        }, |ctx| studio.handle_os_drop(ctx, vec![dir.clone()]));
        assert_eq!(studio.settings.library_places, vec![dir.clone()], "a folder dropped elsewhere does not add a place");
        let _ = fs::remove_dir_all(dir);
        let _ = fs::remove_dir_all(config);
    }

    #[test]
    fn os_audio_drop_lands_on_the_selected_audio_track_and_on_a_drum_pad() {
        let ctx = eg_test_context();
        let dir = std::env::temp_dir().join(format!("rusty-460-os-audio-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let wav = dir.join("drop.wav");
        write_test_wav(&wav, 4_800, 48_000);

        // 1. Selected audio track receives the dropped file as a clip.
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project = Project::new("drop", Tempo::from_bpm(120.0).unwrap());
        studio.add_audio_track();
        let audio_track = studio.selected_track.unwrap();
        studio.library.panel = Rect::from_min_size(Pos2::new(600.0, 0.0), Vec2::new(260.0, 600.0));
        let _ = ctx.run(egui::RawInput {
            events: vec![egui::Event::PointerMoved(Pos2::new(900.0, 300.0))],
            ..Default::default()
        }, |ctx| studio.handle_os_drop(ctx, vec![wav.clone()]));
        let track = studio.project.tracks.iter().find(|track| track.id == audio_track).unwrap();
        assert_eq!(track.clips.len(), 1, "drop on the selected audio track");
        assert_eq!(studio.project.tracks.len(), 1, "no extra track created");

        // 2. Drop on an open DRUM RACK pad replaces that pad's sample.
        let (mut studio, drum_track, drum_dir) = drum_rack_studio("os-pad");
        studio.detail = Detail::Channel;
        studio.drum_ui.track = Some(drum_track);
        studio.drum_ui.bank = daw_core::drum_rack::DrumBank::A;
        studio.drum_ui.pad_rects[2] = Rect::from_min_size(Pos2::new(10.0, 10.0), Vec2::new(60.0, 30.0));
        studio.library.panel = Rect::from_min_size(Pos2::new(600.0, 0.0), Vec2::new(260.0, 600.0));
        let tracks_before = studio.project.tracks.len();
        let _ = ctx.run(egui::RawInput {
            events: vec![egui::Event::PointerMoved(Pos2::new(30.0, 20.0))],
            ..Default::default()
        }, |ctx| studio.handle_os_drop(ctx, vec![wav.clone()]));
        assert_eq!(
            pad_sample(&studio, drum_track, 2),
            Some(SampleRef::File { path: wav.clone() }),
            "dropped WAV replaces the pad under the pointer"
        );
        assert_eq!(pad_sample(&studio, drum_track, 3), Some(SampleRef::File { path: drum_dir.join("old-kick.wav") }));
        assert_eq!(studio.project.tracks.len(), tracks_before, "pad drop does not import a new audio track");
        observe_swap(&mut studio);
        assert_eq!(studio.history.undo_len(), 1);
        let _ = fs::remove_dir_all(dir);
        let _ = fs::remove_dir_all(drum_dir);
    }

    #[test]
    fn a_live_plugin_gap_consumes_the_release_before_the_channel() {
        for extension in ["lv2", "clap", "vst3"] {
            let ctx = eg_test_context();
            let pos = Pos2::new(30.0, 30.0);
            let item = LibraryItem::Plugin(format!("bundle.{extension}").into());
            let mut drops = Vec::new();
            for pressed in [true, false] {
                let input = egui::RawInput {
                    events: vec![egui::Event::PointerButton {
                        pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default(),
                    }],
                    ..Default::default()
                };
                let _ = ctx.run(input, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        if pressed {
                            egui::DragAndDrop::set_payload(ctx, item.clone());
                        }
                        let gap = Rect::from_center_size(pos, Vec2::new(20.0, 16.0));
                        drops.extend(library_effect_drop_on(ui, gap));
                        assert!(library_drop_on(ui, ui.max_rect(), Some(TrackKind::Audio)).is_none());
                    });
                });
            }
            assert_eq!(drops, [Ok(item)]);
        }
        assert!(live_plugin_format(Path::new("offline.so")).is_none());
    }

    #[test]
    fn library_items_only_drop_where_they_fit() {
        let piano = PRESETS[0];
        let fx = LibraryItem::Effect(BuiltinEffectKind::Eq3);
        assert!(library_item_accepts(&LibraryItem::Instrument(piano), Some(TrackKind::Midi)));
        assert!(library_item_accepts(&LibraryItem::Instrument(piano), None), "new MIDI track");
        assert!(!library_item_accepts(&LibraryItem::Instrument(piano), Some(TrackKind::Audio)));
        for kind in [TrackKind::Audio, TrackKind::Midi, TrackKind::Group] {
            assert!(library_item_accepts(&fx, Some(kind)));
        }
        assert!(!library_item_accepts(&fx, None));
        let rack = LibraryItem::Native(DRUM_RACK_BANK);
        assert!(library_item_accepts(&rack, Some(TrackKind::Midi)));
        assert!(library_item_accepts(&rack, None), "new MIDI track");
        assert!(!library_item_accepts(&rack, Some(TrackKind::Audio)));
        let song = LibraryItem::Midi("song.mid".into());
        assert!(library_item_accepts(&song, Some(TrackKind::Midi)));
        assert!(library_item_accepts(&song, None), "new tracks");
        assert!(!library_item_accepts(&song, Some(TrackKind::Audio)));
        let wav = LibraryItem::Sample("kick.wav".into());
        assert!(library_item_accepts(&wav, Some(TrackKind::Audio)));
        assert!(!library_item_accepts(&wav, Some(TrackKind::Midi)));
    }

    #[test]
    fn dropping_an_effect_on_a_track_adds_it_to_that_track() {
        let creation = eframe::CreationContext::_new_kittest(egui::Context::default());
        let mut studio = Studio::new(&creation, None);
        let target = studio.project.tracks[1].id;
        studio.selected_track = Some(studio.project.tracks[0].id);
        studio.apply_library_drop(Some(target), LibraryItem::Effect(BuiltinEffectKind::Compressor));
        let track = studio.project.tracks.iter().find(|t| t.id == target).unwrap();
        assert_eq!(track.effects.len(), 1);
        assert_eq!(track.effects[0].kind, BuiltinEffectKind::Compressor);
        assert_eq!(studio.selected_track, Some(target));
        assert_eq!(studio.detail, Detail::Channel, "the CHANNEL tab shows the new device");
        assert!(studio.project.tracks[0].effects.is_empty(), "not the previously selected track");
    }

    #[test]
    fn vst2_drop_keeps_the_target_tracks_selected_clip_for_offline_render() {
        let mut studio = Studio::with_sample_rate(44_100);
        let (track, clip) = studio.project.tracks.iter().find_map(|track|
            track.all_clips().next().map(|clip| (track.id, clip.id))).unwrap();
        studio.selected_track = Some(track);
        studio.selected_clip = Some(clip);
        studio.apply_library_drop(Some(track), LibraryItem::Plugin(PathBuf::from("/tmp/test-vst2.so")));
        assert_eq!(studio.selected_clip, Some(clip));
        assert!(studio.plugin_windows.tools);
    }

    #[test]
    fn an_instrument_dropped_on_an_audio_track_is_refused() {
        let creation = eframe::CreationContext::_new_kittest(egui::Context::default());
        let mut studio = Studio::new(&creation, None);
        studio.add_audio_track();
        let audio = studio.selected_track.unwrap();
        let before = studio.project.clone();
        studio.apply_library_drop(Some(audio), LibraryItem::Instrument(PRESETS[0]));
        assert_eq!(studio.project, before);
        assert!(studio.status.contains("midi"));
    }

    /// Full pointer path: press on a Library row, drag over a drop zone and
    /// release; the payload arrives exactly once.
    #[test]
    fn a_dragged_library_row_is_delivered_to_the_drop_zone() {
        use egui::{Event, PointerButton, RawInput};
        let ctx = eg_test_context();
        let source = Rect::from_min_size(Pos2::new(10.0, 10.0), Vec2::new(200.0, 28.0));
        let zone = Rect::from_min_size(Pos2::new(400.0, 200.0), Vec2::new(300.0, 80.0));
        let mut delivered = Vec::new();
        let frame = |events: Vec<Event>, delivered: &mut Vec<LibraryItem>| {
            let _ = ctx.run(RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1000.0, 600.0))),
                events, ..Default::default()
            }, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let row = ui.put(source, |ui: &mut egui::Ui| eg_list_row(ui,
                        EgGlyph::Circle, "EQ3", "DRAG", false, true));
                    row.dnd_set_drag_payload(LibraryItem::Effect(BuiltinEffectKind::Eq3));
                    if let Some(item) = library_drop_on(ui, zone, Some(TrackKind::Audio)) {
                        delivered.push(item);
                    }
                });
            });
        };
        let press = source.center();
        frame(vec![Event::PointerMoved(press)], &mut delivered);
        frame(vec![Event::PointerButton { pos: press, button: PointerButton::Primary,
            pressed: true, modifiers: Default::default() }], &mut delivered);
        for step in 1..=6 {
            let pos = press + (zone.center() - press) * (step as f32 / 6.0);
            frame(vec![Event::PointerMoved(pos)], &mut delivered);
        }
        frame(vec![Event::PointerButton { pos: zone.center(), button: PointerButton::Primary,
            pressed: false, modifiers: Default::default() }], &mut delivered);
        frame(vec![], &mut delivered);
        assert_eq!(delivered, vec![LibraryItem::Effect(BuiltinEffectKind::Eq3)]);
    }
}
