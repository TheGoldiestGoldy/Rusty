// SPDX-License-Identifier: GPL-3.0-or-later
// A part inside a device that Delete removes by itself: the lit pad of the
// drum rack, or a chain, a chain's instrument or a device in a chain of a
// rack. While a part is the target only the part is lit, never its box.

use super::*;

/// What a click inside a device can highlight instead of the device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum DevicePart {
    /// The pad the drum rack shows as selected. It is looked up when the key
    /// is pressed, so the lit pad and the pad that is emptied can't differ.
    Pad,
    Rack(RackPart),
}

/// A part by what it is in the project.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PartRef {
    Pad { bank: DrumBank, slot: usize },
    Rack(RackPart),
}

/// A press in this pass that landed on a part, for the strip that drew it.
#[derive(Clone, Copy)]
struct PartPress {
    pass: u64,
    owner: u64,
    part: DevicePart,
}

impl DevicePart {
    fn press_id() -> egui::Id {
        egui::Id::new("device part press")
    }

    /// The face of a device says that the pointer went for this part of it.
    pub(super) fn pressed(self, ctx: &egui::Context, owner: u64) {
        let press = PartPress {
            pass: ctx.cumulative_pass_nr(),
            owner,
            part: self,
        };
        ctx.data_mut(|data| data.insert_temp(Self::press_id(), press));
    }

    /// The part of `owner` that the pointer went for in this pass.
    pub(super) fn press_of(ctx: &egui::Context, owner: u64) -> Option<Self> {
        let pass = ctx.cumulative_pass_nr();
        ctx.data(|data| data.get_temp::<PartPress>(Self::press_id()))
            .filter(|press| press.pass == pass && press.owner == owner)
            .map(|press| press.part)
    }
}

/// Whether the main button went down, or a click with it ended, inside `rect`
/// of `ui`, and not on a menu or a window in front of it.
pub(super) fn pointed_in(ui: &egui::Ui, rect: Rect) -> bool {
    let at = ui.input(|input| {
        let pointer = &input.pointer;
        let went = pointer.primary_pressed() || pointer.primary_clicked();
        went.then(|| pointer.interact_pos()).flatten()
    });
    at.is_some_and(|at| {
        rect.intersect(ui.clip_rect()).contains(from_screen(ui, at))
            && ui.ctx().layer_id_at(at) == Some(ui.layer_id())
    })
}

/// The name of a rack part as Rusty writes it in a sentence.
fn rack_part_name(rack: &DeviceRack, part: RackPart) -> Option<String> {
    rack.chains.iter().find_map(|chain| match part {
        RackPart::Chain(uid) if chain.uid == uid => {
            let name = chain.name.to_lowercase();
            Some(if name.starts_with("chain ") {
                name
            } else {
                format!("chain ‘{}’", chain.name)
            })
        }
        RackPart::Instrument(uid) if chain.uid == uid => Some("the instrument".into()),
        RackPart::Device(uid) => chain.devices.iter().find_map(|device| match device {
            RackDevice::Builtin(effect) if effect.uid == uid => Some(effect.kind.label().into()),
            RackDevice::Plugin(insert) if insert.uid == uid => {
                let name = insert.bundle.file_stem().unwrap_or_default();
                Some(name.to_string_lossy().into_owned())
            }
            RackDevice::Rack(rack) if rack.uid == uid => Some("the rack".into()),
            _ => None,
        }),
        _ => None,
    })
}

impl Studio {
    /// Make a part of a device on `owner` what Delete removes. Its box is no
    /// longer the target, so it is no longer orange.
    pub(super) fn highlight_part(&mut self, ctx: &egui::Context, owner: u64, part: DevicePart) {
        RackCardSelection::default().write(ctx, owner);
        self.focus_detail();
        self.edit_focus = EditFocus::Part { owner, part };
    }

    /// The rack part of `owner` that is lit: the target of Delete.
    pub(super) fn lit_rack_part(&self, owner: u64) -> Option<RackPart> {
        match self.edit_focus {
            EditFocus::Part {
                owner: lit,
                part: DevicePart::Rack(part),
            } if lit == owner => Some(part),
            _ => None,
        }
    }

    /// What Delete removes while a part is highlighted. None while its channel
    /// is not on screen or the part is gone, so that nothing out of sight goes.
    pub(super) fn part_target(&self) -> Option<(u64, PartRef)> {
        let EditFocus::Part { owner, part } = self.edit_focus else {
            return None;
        };
        if self.detail != Detail::Channel || self.displayed_channel() != Some(owner) {
            return None;
        }
        let part = match part {
            DevicePart::Pad => {
                let slot = self.drum_ui.selected_pad.min(DRUM_PADS - 1);
                let bank = self.drum_ui.bank;
                self.drum_rack(owner)
                    .filter(|_| self.drum_ui.track == Some(owner))?;
                PartRef::Pad { bank, slot }
            }
            DevicePart::Rack(part) => {
                let track = self.project.tracks.iter().find(|track| track.id == owner)?;
                track.racks.iter().find(|rack| rack.holds_part(part))?;
                PartRef::Rack(part)
            }
        };
        Some((owner, part))
    }

    /// The drum rack that is the instrument of `track`.
    fn drum_rack(&self, track: u64) -> Option<&DrumRackState> {
        let track = self.project.tracks.iter().find(|t| t.id == track)?;
        let instrument = track.instrument.as_ref()?;
        let rack = instrument.drum_rack.as_ref();
        rack.filter(|_| instrument.bank == DRUM_RACK_BANK)
    }

    /// The part as Rusty names it in the status line.
    pub(super) fn part_name(&self, owner: u64, part: PartRef) -> Option<String> {
        match part {
            PartRef::Pad { slot, .. } => {
                self.drum_rack(owner)?;
                Some(format!("pad {:02}", slot + 1))
            }
            PartRef::Rack(part) => {
                let track = self.project.tracks.iter().find(|track| track.id == owner)?;
                let mut racks = track.racks.iter();
                racks.find_map(|rack| rack_part_name(rack, part))
            }
        }
    }

    /// Why the part has to stay for now.
    fn part_lock(&self, owner: u64, part: PartRef) -> Option<&'static str> {
        match part {
            // The rack would take the new volume at once but keep the old sound.
            PartRef::Pad { .. } => self
                .audio_take_active()
                .then_some("finish the take before changing pad samples"),
            PartRef::Rack(_) if self.audio_take_present() || self.midi_take_present() => {
                Some("finish the take before changing the rack")
            }
            PartRef::Rack(_) => self.device_lock(owner),
        }
    }

    /// Remove a part in one undo step. A part that holds plug-ins waits until
    /// they have said what they sound like, as a device does.
    pub(super) fn remove_part(&mut self, owner: u64, part: PartRef) {
        if let Some(reason) = self.part_lock(owner, part) {
            self.status = reason.into();
            return;
        }
        let what = Removal::Part(owner, part);
        if !what.plugins(&self.project).is_empty() {
            self.remove(what, &[owner]);
        } else if !self.follows(&what) {
            self.take_out_part(owner, part);
        }
    }

    pub(super) fn take_out_part(&mut self, owner: u64, part: PartRef) {
        match part {
            PartRef::Pad { bank, slot } => self.empty_pad(owner, bank, slot),
            PartRef::Rack(part) => self.take_out_rack_part(owner, part),
        }
    }

    /// Empty a pad, as its CLEAR key does: the sound, its layers and its trim
    /// go; what the pad's knobs are set to stays.
    fn empty_pad(&mut self, owner: u64, bank: DrumBank, slot: usize) {
        let Some(rack) = self.drum_rack(owner) else {
            return;
        };
        let place = slot + 1;
        // A bank that was never used has no pads yet.
        let sound = rack.pad(bank, slot);
        let Some(pad) = sound.filter(|pad| pad_has_sound(pad)) else {
            self.status = format!("pad {place:02} is empty.");
            return;
        };
        let name = pad_display_name(pad, slot).to_lowercase();
        self.edit_drum_rack(owner, true, |rack| {
            replace_pad_sound(rack, bank, slot, None);
        });
        self.status = format!("cleared pad {place:02} {name}. ctrl+z brings it back.");
    }

    fn take_out_rack_part(&mut self, owner: u64, part: RackPart) {
        // A part that waited its turn can have gone with its channel or its
        // rack. There is nothing to remove then, and nothing to say.
        let Some(name) = self.part_name(owner, PartRef::Rack(part)) else {
            return;
        };
        let going = Removal::Part(owner, PartRef::Rack(part)).plugins(&self.project);
        let track = match self.project.without_rack_part(owner, part) {
            Ok(track) => track,
            Err(reason) => {
                self.status = reason.into();
                return;
            }
        };
        let rack = self.project.tracks.iter().find(|t| t.id == owner);
        let rack = rack.and_then(|track| track.racks.iter().find(|rack| rack.holds_part(part)));
        if let Some(uid) = rack.map(|rack| rack.uid) {
            // The rack no longer is what its preset holds.
            let preset = PresetTarget::Rack { track: owner, uid };
            self.presets.current.remove(&preset.key());
        }
        self.edit_project(|project| {
            if let Some(place) = project.track_mut(owner) {
                *place = track;
            }
        });
        for plugin in &going {
            self.live_plugin_errors.remove(plugin);
        }
        if going.is_empty() {
            self.fx_rebuild_pending = true;
        } else {
            self.restart_for_edit();
        }
        self.status = format!("removed {name}. ctrl+z brings it back.");
    }
}

#[cfg(test)]
#[path = "studio_device_parts_tests.rs"]
mod device_parts_tests;
