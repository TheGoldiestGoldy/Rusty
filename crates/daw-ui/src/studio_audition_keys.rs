// SPDX-License-Identifier: GPL-3.0-or-later
//! The note a mouse holds on an on-screen keyboard.
//!
//! The Channel and the Devices window can show the same keyboard at once, so a
//! keyboard must not release the note just because the pointer is not on it.
//! The one under the pointer claims the note every frame, and a note nobody
//! claimed is released when the frame ends.
use super::*;

#[cfg(test)]
#[path = "studio_audition_keys_tests.rs"]
mod tests;

fn claim() -> egui::Id {
    egui::Id::new("audition-key-claim")
}

impl Studio {
    /// A keyboard calls this while the pointer is down on one of its keys.
    pub(super) fn hold_audition_key(&mut self, ctx: &egui::Context, note: u8, velocity: u8) {
        if !ctx.input(|input| input.focused) {
            return;
        }
        let Some(track) = self.displayed_channel() else {
            return;
        };
        let pass = ctx.cumulative_pass_nr();
        ctx.data_mut(|data| data.insert_temp(claim(), pass));
        if self.keyboard_mouse_note != Self::track_midi_node(track).ok().map(|node| (node, note)) {
            self.release_audition_key();
            self.keyboard_mouse_note = self.start_audition_note_velocity(track, note, velocity);
        }
    }

    /// Run after every view has drawn.
    pub(super) fn release_unclaimed_audition_key(&mut self, ctx: &egui::Context) {
        let pass = ctx.cumulative_pass_nr();
        if ctx.data(|data| data.get_temp::<u64>(claim())) != Some(pass) {
            self.release_audition_key();
        }
    }

    fn release_audition_key(&mut self) {
        if let Some(note) = self.keyboard_mouse_note.take() {
            self.stop_audition_note(note);
        }
    }
}
