// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;

const HARDWARE_OUTPUT_OFFSET: u32 = 910_000;

#[cfg(test)]
thread_local! {
    static TEST_HARDWARE_OUTPUT_DEVICE: std::cell::RefCell<Option<(cpal::DeviceId, usize)>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
pub(super) fn set_test_hardware_output_device(device: Option<(cpal::DeviceId, usize)>) {
    TEST_HARDWARE_OUTPUT_DEVICE.with(|slot| *slot.borrow_mut() = device);
}

/// Live monitor destinations, bound to the selected device for this project
/// session. The versioned project and the offline graph keep their stereo mix.
#[derive(Default)]
pub(super) struct HardwareOutputRouting {
    pub(super) device: Option<cpal::DeviceId>,
    pub(super) master: Option<usize>,
    pub(super) tracks: HashMap<u64, usize>,
}

impl HardwareOutputRouting {
    pub(super) fn compile(
        &self,
        builder: &mut GraphBuilder,
        tracks: &HashMap<u64, Vec<u32>>,
        returns: &[(u64, u32)],
    ) -> HashMap<u32, u32> {
        builder.set_master_output_pair(self.master.unwrap_or(0));
        let mut endpoints = HashMap::new();
        let mut used_pairs = BTreeSet::new();
        for (&track, &pair) in &self.tracks {
            let destination = HARDWARE_OUTPUT_OFFSET + pair as u32;
            if let Some(nodes) = tracks.get(&track) {
                for &node in nodes {
                    endpoints.insert(node, destination);
                    used_pairs.insert(pair);
                }
            } else if let Some(&(_, node)) = returns.iter().find(|&&(id, _)| id == track) {
                endpoints.insert(node, destination);
                used_pairs.insert(pair);
            }
        }
        for pair in used_pairs {
            let destination = HARDWARE_OUTPUT_OFFSET + pair as u32;
            builder.add_node(NodeSpec::returns(destination));
            builder.add_hardware_output(pair, destination);
        }
        endpoints
    }
}

/// One stereo playback pair. The output path renders stereo pairs only;
/// individual mono output channels are not offered.
fn hardware_pair_label(pair: usize) -> String {
    format!("out {}+{}", pair * 2 + 1, pair * 2 + 2)
}

/// The first pair the picker lists. Pair 0 is folded into the default entry
/// when the default already names that same stereo pair (the master output).
fn first_listed_pair(default: &str) -> usize {
    usize::from(default.eq_ignore_ascii_case(&hardware_pair_label(0)))
}

pub(super) fn hardware_output_picker(
    ui: &mut egui::Ui,
    key: impl std::hash::Hash,
    pair: Option<usize>,
    pairs: usize,
    default: &str,
    enabled: bool,
) -> Option<Option<usize>> {
    if pairs == 0 && pair.is_none() {
        return None;
    }
    let mut picked = None;
    let label = pair.map_or_else(
        || default.to_owned(),
        |pair| {
            if pair < pairs {
                hardware_pair_label(pair)
            } else {
                "out unavailable".into()
            }
        },
    );
    ui.add_enabled_ui(enabled, |ui| {
        egui::ComboBox::from_id_salt(key).width(92.0).selected_text(label).show_ui(ui, |ui| { eg_menu_body(ui);
            if ui.selectable_label(pair.is_none(), default)
                .on_hover_text(if pairs == 1 { "one stereo pair: channels 1+2." } else { "the channel's normal route." })
                .clicked() {
                picked = Some(None);
                ui.close();
            }
            for choice in first_listed_pair(default)..pairs {
                if ui.selectable_label(pair == Some(choice), hardware_pair_label(choice))
                    .on_hover_text(format!("stereo pair: channels {}+{}.", choice * 2 + 1, choice * 2 + 2))
                    .clicked() {
                    picked = Some(Some(choice));
                    ui.close();
                }
            }
        }).response.help("LIVE OUTPUT", format!(
            "physical playback pair for this session: {pairs} stereo pair(s) of channels on this device, {} total channels. mono output routes are not offered. the saved project and wav export keep the normal stereo mix.",
            pairs * 2));
    });
    picked
}

impl Studio {
    pub(super) fn hardware_output_device(&self) -> Option<(cpal::DeviceId, usize)> {
        #[cfg(test)]
        if let Some(override_device) =
            TEST_HARDWARE_OUTPUT_DEVICE.with(|slot| slot.borrow().clone())
        {
            return Some(override_device);
        }
        let driver = self
            .driver
            .as_ref()
            .or_else(|| self.parked_driver.as_ref().map(|driver| &driver.driver))?;
        let info = driver.info();
        let id = info.device_id.parse::<cpal::DeviceId>().ok()?;
        let backend_matches = matches!(
            (self.backend, id.host()),
            (Backend::Alsa, cpal::HostId::Alsa) | (Backend::Jack, cpal::HostId::Jack)
        );
        if !backend_matches {
            return None;
        }
        let pairs = usize::from(info.physical_output_channels) / 2;
        (pairs > 0).then_some((id, pairs))
    }

    pub(super) fn set_hardware_output(&mut self, track: Option<u64>, pair: Option<usize>) {
        if self.audio_take_present()
            || self.midi_take_present()
            || self.settings.calibration_job.is_some()
        {
            self.error = Some("stop recording before changing physical outputs".into());
            return;
        }
        let before_master = self.hardware_outputs.master;
        let before_device = self.hardware_outputs.device.clone();
        let before_tracks = self.hardware_outputs.tracks.clone();
        if let Some(pair) = pair {
            let Some((device, _)) = self
                .hardware_output_device()
                .filter(|(_, pairs)| pair < *pairs)
            else {
                self.error = Some("the selected physical output pair is unavailable".into());
                return;
            };
            if self
                .hardware_outputs
                .device
                .as_ref()
                .is_some_and(|current| current != &device)
            {
                self.error = Some("restore the saved output assignments to master before choosing a different device".into());
                return;
            }
            self.hardware_outputs.device = Some(device);
        }
        match (track, pair) {
            (Some(id), Some(pair)) => {
                self.hardware_outputs.tracks.insert(id, pair);
            }
            (Some(id), None) => {
                self.hardware_outputs.tracks.remove(&id);
            }
            (None, pair) => self.hardware_outputs.master = pair,
        }
        if self.hardware_outputs.tracks.is_empty() && self.hardware_outputs.master.is_none() {
            self.hardware_outputs.device = None;
        }
        if before_master != self.hardware_outputs.master
            || before_device != self.hardware_outputs.device
            || before_tracks != self.hardware_outputs.tracks
        {
            self.note_output_clock_reconfiguration("the physical output route changed.");
        }
        // An intentional physical destination change uses the ordinary
        // stopped graph replacement, so a fade cannot leak the old pair.
        self.restart_stream();
    }
}

#[cfg(test)]
#[path = "studio_physical_channel_tests.rs"]
mod physical_channel_tests;
