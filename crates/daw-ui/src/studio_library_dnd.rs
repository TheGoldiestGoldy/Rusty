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

impl Studio {
    /// Apply a dropped Library item to `target` (a track id), or to a new
    /// track when dropped on empty Arrangement space.
    fn apply_library_drop(&mut self, target: Option<u64>, item: LibraryItem) {
        self.apply_library_drop_at(target, item, DeviceInsertPosition::Auto);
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
