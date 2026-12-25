// SPDX-License-Identifier: GPL-3.0-or-later
// Which drums the STEP grid shows. A bank has 16 pads, far more than most
// beats use, so the grid starts with the eight drums of a classic kit and the
// user can ask for more.

use super::*;

/// Pads of a General MIDI kit, most used first: kick, snare, closed hat, open
/// hat, high tom, low tom, crash and ride, then the extras.
const CLASSIC_ORDER: [usize; DRUM_PADS] = [0, 2, 6, 10, 9, 5, 13, 15, 3, 7, 1, 8, 11, 12, 14, 4];

/// How many drums the grid shows. Remembered between sessions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct StepDrumCount(usize);

impl Default for StepDrumCount {
    fn default() -> Self {
        Self(8)
    }
}

impl StepDrumCount {
    pub(super) const FILE: &str = "drum-step-lanes";
    const CHOICES: [usize; 7] = [4, 6, 8, 10, 12, 14, 16];
    #[cfg(test)]
    pub(super) const ALL_PADS: Self = Self(DRUM_PADS);

    pub(super) fn load(settings: &AppSettings) -> Self {
        read_pref(settings.config_dir.as_deref(), Self::FILE)
            .and_then(|text| text.trim().parse().ok())
            .filter(|count| Self::CHOICES.contains(count))
            .map_or_else(Self::default, Self)
    }

    pub(super) fn save(self, settings: &AppSettings) -> Result<(), String> {
        settings.save(Self::FILE, &self.0.to_string())
    }

    fn label(self) -> String {
        format!("{} drums", self.0)
    }
}

/// The drums on screen, as pad slots from the top row down.
#[derive(Debug, Default)]
pub(super) struct StepLanes {
    pub(super) count: StepDrumCount,
    slots: Vec<usize>,
    /// Drums past `count` that have steps in this clip and bank. They stay
    /// after the last step is cleared, so a row never leaves under the pointer.
    revealed: Vec<usize>,
    shown_for: Option<(u64, DrumBank)>,
}

impl StepLanes {
    pub(super) fn with_count(count: StepDrumCount) -> Self {
        Self {
            count,
            ..Self::default()
        }
    }

    /// The drums to draw. `editing` keeps the rows still during a gesture.
    pub(super) fn update(
        &mut self,
        clip: u64,
        bank: DrumBank,
        pads: &[DrumPad],
        notes: &[MidiNote],
        editing: bool,
    ) -> &[usize] {
        if self.shown_for != Some((clip, bank)) {
            self.shown_for = Some((clip, bank));
            self.revealed.clear();
        } else if editing {
            return &self.slots;
        }
        let order = drum_order(bank, pads);
        let (first, rest) = order.split_at(self.count.0.min(order.len()));
        self.revealed.retain(|slot| !first.contains(slot));
        for &slot in rest {
            if !self.revealed.contains(&slot)
                && notes.iter().any(|note| note.pitch == pads[slot].note)
            {
                self.revealed.push(slot);
            }
        }
        self.slots.clear();
        self.slots.extend(first.iter().chain(&self.revealed));
        &self.slots
    }

    /// The menu that sets how many drums the grid shows.
    pub(super) fn picker(&mut self, ui: &mut egui::Ui) -> bool {
        let before = self.count;
        egui::ComboBox::from_id_salt("step-drum-count")
            .width(92.0)
            .height(280.0)
            .selected_text(self.count.label())
            .show_ui(ui, |ui| {
                eg_menu_body(ui);
                for count in StepDrumCount::CHOICES.map(StepDrumCount) {
                    ui.selectable_value(&mut self.count, count, count.label());
                }
            })
            .response
            .help(
                "DRUMS SHOWN",
                "choose how many drums the grid shows. a drum with steps in this clip always stays in view.",
            );
        self.count != before
    }
}

/// Every pad of the bank, most useful first. Pads with a sound come before
/// empty ones. Kits have the same layout in every bank. Slices of one loop
/// keep their playing order, and so do a user's own samples past bank A.
fn drum_order(bank: DrumBank, pads: &[DrumPad]) -> Vec<usize> {
    let mut sounds = pads.iter().filter(|pad| pad.audible_sample().is_some());
    let sliced = sounds.next().is_some_and(|first| {
        let mut others = sounds.peekable();
        first.region.is_some()
            && others.peek().is_some()
            && others.all(|pad| pad.region.is_some() && pad.sample == first.sample)
    });
    let kit = bank == DrumBank::A
        || pads
            .iter()
            .filter_map(DrumPad::audible_sample)
            .any(|sample| !matches!(sample, SampleRef::File { .. }));
    let mut order: Vec<usize> = if kit && !sliced && pads.len() == DRUM_PADS {
        CLASSIC_ORDER.to_vec()
    } else {
        (0..pads.len()).collect()
    };
    order.sort_by_key(|&slot| pads[slot].audible_sample().is_none());
    order
}

#[cfg(test)]
#[path = "studio_step_lanes_tests.rs"]
mod step_lanes_tests;
