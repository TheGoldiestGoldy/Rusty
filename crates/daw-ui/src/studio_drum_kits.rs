// SPDX-License-Identifier: GPL-3.0-or-later
// Drum kits: the menu that the DRUM RACK and the STEP grid share, and what
// loading a kit does to a bank of pads.

use super::*;
use daw_core::content::{ContentLibrary, KitDef};
use daw_engine::drum_mix::{kit_gains, mix_kit};
use daw_engine::drum_synth::{FactoryKit, factory_kit_summary, factory_kits, factory_voice_is_hat};

/// One line of the kit menu.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum KitChoice {
    /// Clear the bank.
    Empty,
    Factory(&'static FactoryKit),
    /// A kit of an installed content pack, by pack id.
    Pack(String, KitDef),
}

/// A rack loaded with a factory kit. Each voice goes to the pad whose note
/// matches its General MIDI note (so GM drum parts play the right sound);
/// voices outside the 16 pads fill the first free pad. Hi-hats share choke
/// group 1 so an open hat is cut by a closed one.
pub(super) fn drum_rack_from_kit(kit: &FactoryKit) -> DrumRackState {
    let sounds = kit.voices.iter().map(|&(voice, note)| {
        let sample = SampleRef::Factory {
            kit: kit.name.to_string(),
            voice: voice.to_string(),
        };
        (note, sample, default_choke_for_factory_voice(voice))
    });
    mixed_rack(kit.name, sounds)
}

/// The drum rack a content pack's kit describes, laid out the same way.
pub(super) fn drum_rack_from_content_kit(pack: &str, kit: &KitDef) -> DrumRackState {
    let sounds = kit.pads.iter().map(|pad| {
        let sample = SampleRef::Content {
            pack: pack.to_string(),
            path: pad.path.clone(),
        };
        (pad.note, sample, pad.choke)
    });
    mixed_rack(&kit.name, sounds)
}

fn mixed_rack(
    name: &str,
    sounds: impl Iterator<Item = (u8, SampleRef, Option<u8>)>,
) -> DrumRackState {
    let mut rack = DrumRackState {
        kit: Some(name.to_string()),
        ..DrumRackState::default()
    };
    let mut pending = Vec::new();
    for (note, sample, choke) in sounds {
        match rack.pad_for_note(note) {
            Some(index) if rack.pads[index].sample.is_none() => {
                rack.pads[index].sample = Some(sample);
                rack.pads[index].choke = choke;
            }
            _ => pending.push((sample, choke)),
        }
    }
    for (sample, choke) in pending {
        if let Some(free) = rack.pads.iter_mut().find(|pad| pad.sample.is_none()) {
            free.sample = Some(sample);
            free.choke = choke;
        }
    }
    mix_kit(&mut rack.pads);
    rack
}

/// Default choke group for a factory voice: every hi-hat (closed, pedal,
/// open) shares group 1.
pub(super) fn default_choke_for_factory_voice(voice: &str) -> Option<u8> {
    factory_voice_is_hat(voice).then_some(1)
}

/// The rack a new DRUM RACK starts with: the first factory kit, or empty.
pub(super) fn default_drum_rack() -> DrumRackState {
    factory_kits()
        .first()
        .map(drum_rack_from_kit)
        .unwrap_or_default()
}

/// The volume a pad's reset returns to: its place in the kit's mix, or unity
/// for a sound that belongs to no kit.
pub(super) fn pad_reset_gain(pads: &[DrumPad], slot: usize) -> f32 {
    kit_gains(pads).get(slot).copied().flatten().unwrap_or(1.0)
}

/// The kit name a bank shows. Only bank A stores one; the others are named
/// when every sound comes from one factory kit.
fn bank_kit_name(rack: &DrumRackState, bank: DrumBank, pads: &[DrumPad]) -> String {
    if bank == DrumBank::A
        && let Some(kit) = &rack.kit
    {
        return kit.clone();
    }
    let mut sounds = pads.iter().filter_map(DrumPad::audible_sample).peekable();
    if sounds.peek().is_none() {
        return "empty".into();
    }
    let kits: BTreeSet<_> = sounds
        .map(|sample| match sample {
            SampleRef::Factory { kit, .. } => Some(kit.as_str()),
            _ => None,
        })
        .collect();
    match kits.first() {
        Some(Some(kit)) if kits.len() == 1 => (*kit).to_string(),
        _ => "custom kit".into(),
    }
}

/// The kit menu. Returns the kit the user picked in this frame.
pub(super) fn drum_kit_picker(
    ui: &mut egui::Ui,
    id: impl std::hash::Hash,
    rack: &DrumRackState,
    bank: DrumBank,
    pads: &[DrumPad],
    library: Option<&ContentLibrary>,
) -> Option<KitChoice> {
    let current = bank_kit_name(rack, bank, pads);
    let mut chosen = None;
    egui::ComboBox::from_id_salt(id)
        .width(150.0)
        .height(380.0)
        .selected_text(&current)
        .show_ui(ui, |ui| {
            eg_menu_body(ui);
            for (recorded, title) in [(true, "recorded"), (false, "rusty synths")] {
                eg_group_row(ui, title, None);
                for kit in factory_kits().iter().filter(|kit| kit.recorded == recorded) {
                    if ui
                        .selectable_label(current == kit.name, kit.name)
                        .on_hover_text(factory_kit_summary(kit.name).unwrap_or_default())
                        .clicked()
                    {
                        chosen = Some(KitChoice::Factory(kit));
                    }
                }
            }
            for pack in library.iter().flat_map(|library| &library.packs) {
                if pack.manifest.kits.is_empty() {
                    continue;
                }
                eg_group_row(ui, &pack.manifest.name.to_lowercase(), None);
                for kit in &pack.manifest.kits {
                    if ui
                        .selectable_label(current == kit.name, &kit.name)
                        .clicked()
                    {
                        chosen = Some(KitChoice::Pack(pack.manifest.id.clone(), kit.clone()));
                    }
                }
            }
            ui.separator();
            if ui
                .selectable_label(false, "empty")
                .on_hover_text(format!("clear the 16 pads in bank {bank:?}."))
                .clicked()
            {
                chosen = Some(KitChoice::Empty);
            }
        })
        .response
        .help(
            "DRUM KIT",
            "choose the sounds on this bank's pads. your steps stay, and each drum starts at its mixed volume.",
        );
    chosen
}

impl Studio {
    /// Put a kit on one bank of a rack. Notes, other banks and pad outputs
    /// stay as they are.
    pub(super) fn load_drum_kit(&mut self, track_id: u64, bank: DrumBank, choice: &KitChoice) {
        if self.audio_take_present() || self.midi_take_present() {
            self.status = "finish the take before changing kits".into();
            return;
        }
        let state = match choice {
            KitChoice::Empty => DrumRackState::default(),
            KitChoice::Factory(kit) => drum_rack_from_kit(kit),
            KitChoice::Pack(pack, kit) => drum_rack_from_content_kit(pack, kit),
        };
        self.native_samples.retry_failed();
        self.status = state.kit.as_ref().map_or_else(
            || format!("bank {bank:?} cleared"),
            |kit| format!("drum kit loaded: {kit}"),
        );
        self.edit_drum_rack(track_id, true, |rack| {
            if bank == DrumBank::A {
                rack.pads = state.pads;
                rack.kit = state.kit;
                return;
            }
            for (slot, pad) in state.pads.into_iter().enumerate() {
                if let (Some(dest), Some(note)) = (rack.pad_mut(bank, slot), bank.note(slot)) {
                    *dest = DrumPad { note, ..pad };
                }
            }
        });
    }
}

#[cfg(test)]
#[path = "studio_drum_kits_tests.rs"]
mod drum_kits_tests;
