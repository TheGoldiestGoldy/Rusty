// SPDX-License-Identifier: GPL-3.0-or-later

const HARDWARE_OUTPUT_OFFSET: u32 = 910_000;

/// Live monitor destinations, bound to the selected device for this project
/// session. The versioned project and the offline graph keep their stereo mix.
#[derive(Default)]
struct HardwareOutputRouting {
    device: Option<cpal::DeviceId>,
    master: Option<usize>,
    tracks: HashMap<u64, usize>,
}

impl HardwareOutputRouting {
    fn compile(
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

fn hardware_pair_label(pair: usize) -> String {
    format!("Out {}–{}", pair * 2 + 1, pair * 2 + 2)
}

fn hardware_output_picker(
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
    let label = pair.map_or_else(|| default.to_owned(), |pair| {
        if pair < pairs { hardware_pair_label(pair) } else { "Out unavailable".into() }
    });
    ui.add_enabled_ui(enabled, |ui| {
        egui::ComboBox::from_id_salt(key).width(92.0).selected_text(label).show_ui(ui, |ui| {
            if ui.selectable_label(pair.is_none(), default).clicked() {
                picked = Some(None);
            }
            let first = usize::from(default == "Out 1–2");
            for choice in first..pairs {
                if ui.selectable_label(pair == Some(choice), hardware_pair_label(choice)).clicked() {
                    picked = Some(Some(choice));
                }
            }
        }).response.help("LIVE OUTPUT", "Physical playback pair for this session. The saved project and WAV export keep the normal stereo mix.");
    });
    picked
}

impl Studio {
    fn hardware_output_device(&self) -> Option<(cpal::DeviceId, usize)> {
        let driver = self.driver.as_ref().or_else(|| self.parked_driver.as_ref().map(|driver| &driver.driver))?;
        let info = driver.info();
        let id = info.device_id.parse::<cpal::DeviceId>().ok()?;
        let backend_matches = matches!((self.backend, id.host()),
            (Backend::Alsa, cpal::HostId::Alsa) | (Backend::Jack, cpal::HostId::Jack));
        if !backend_matches { return None; }
        let pairs = usize::from(info.physical_output_channels) / 2;
        (pairs > 0).then_some((id, pairs))
    }

    fn set_hardware_output(&mut self, track: Option<u64>, pair: Option<usize>) {
        if self.recorder.is_some() || self.midi_take.is_some() || self.settings.calibration_job.is_some() {
            self.error = Some("Stop recording before changing physical outputs".into());
            return;
        }
        if let Some(pair) = pair {
            let Some((device, _)) = self.hardware_output_device().filter(|(_, pairs)| pair < *pairs) else {
                self.error = Some("The selected physical output pair is unavailable".into());
                return;
            };
            if self.hardware_outputs.device.as_ref().is_some_and(|current| current != &device) {
                self.error = Some("Restore the saved output assignments to Master before choosing a different device".into());
                return;
            }
            self.hardware_outputs.device = Some(device);
        }
        match (track, pair) {
            (Some(id), Some(pair)) => { self.hardware_outputs.tracks.insert(id, pair); }
            (Some(id), None) => { self.hardware_outputs.tracks.remove(&id); }
            (None, pair) => self.hardware_outputs.master = pair,
        }
        if self.hardware_outputs.tracks.is_empty() && self.hardware_outputs.master.is_none() {
            self.hardware_outputs.device = None;
        }
        // An intentional physical destination change uses the ordinary
        // stopped graph replacement, so a fade cannot leak the old pair.
        self.restart_stream();
    }
}
