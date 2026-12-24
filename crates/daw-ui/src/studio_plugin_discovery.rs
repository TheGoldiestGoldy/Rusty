// SPDX-License-Identifier: GPL-3.0-or-later
// Metadata is supplied by the existing isolated host, never by loading a library in egui.

use super::*;

#[derive(Clone, Debug, PartialEq)]
pub(super) struct PluginClass {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) vendor: String,
    pub(super) version: String,
    pub(super) category: String,
}

impl PluginClass {
    pub(super) fn explicit_effect(&self) -> bool {
        self.category
            .split([',', '|'])
            .map(str::trim)
            .any(|tag| tag.eq_ignore_ascii_case("audio-effect") || tag.eq_ignore_ascii_case("fx"))
    }

    // Unknown categories remain selectable in the track's legacy role.
    pub(super) fn supports_track(&self, midi: bool) -> bool {
        let instrument = self
            .category
            .split([',', '|'])
            .map(str::trim)
            .any(|tag| tag.eq_ignore_ascii_case("instrument"));
        if midi {
            instrument || !self.explicit_effect()
        } else {
            self.explicit_effect() || !instrument
        }
    }

    pub(super) fn parse(line: &str) -> Option<Self> {
        let fields: HashMap<_, _> = line
            .split('\t')
            .filter_map(|field| field.split_once('='))
            .collect();
        let (id_key, category_key) = match *fields.get("format")? {
            "clap" => ("id", "features"),
            "vst3" => ("uid", "category"),
            "lv2" => ("id", "class"),
            _ => return None,
        };
        let id = *fields.get(id_key)?;
        if id.is_empty() {
            return None;
        }
        Some(Self {
            id: id.into(),
            name: fields
                .get("name")
                .copied()
                .filter(|s| !s.is_empty())
                .unwrap_or(id)
                .into(),
            vendor: fields.get("vendor").copied().unwrap_or_default().into(),
            version: fields.get("version").copied().unwrap_or_default().into(),
            category: fields.get(category_key).copied().unwrap_or_default().into(),
        })
    }
}

pub(super) struct PluginScanFailure {
    pub(super) reason: String,
    worker_failed: bool,
    /// The inspection ran with limits on.
    limited: bool,
}

impl PluginScanFailure {
    pub(super) fn error(reason: impl Into<String>) -> Self {
        Self {
            reason: reason.into(),
            worker_failed: false,
            limited: false,
        }
    }

    pub(super) fn exit(status: std::process::ExitStatus, stderr: &[u8]) -> Self {
        use std::os::unix::process::ExitStatusExt;
        let reason = String::from_utf8_lossy(stderr)
            .trim()
            .chars()
            .take(400)
            .collect::<String>();
        Self {
            reason: format!("inspection failed ({status}). {reason}"),
            // GNU timeout reports a deadline as 124 and a child signal as
            // 128 + signal. Missing helpers and ordinary exit 1 are errors,
            // but neither proves the plug-in crashed.
            worker_failed: status.signal().is_some()
                || matches!(status.code(), Some(124 | 129..=192)),
            limited: false,
        }
    }
}

impl Studio {
    pub(super) fn select_plugin_bundle(&mut self, path: PathBuf) {
        if self.plugin_selected.as_ref() != Some(&path) {
            self.plugin_windows.pending_insert = None;
            self.plugin_windows.class_choice = None;
            self.plugin_manager.inspect_only = false;
            self.plugin_selected = Some(path);
            self.inspect_plugin_bundle();
        }
    }

    pub(super) fn inspect_plugin_bundle(&mut self) {
        self.plugin_classes.clear();
        self.selected_class_id = None;
        self.plugin_scan_error = None;
        // Keep at most one host process in flight. Polling starts the newest
        // selection after an older inspection finishes.
        if self.plugin_scan_job.is_some() {
            return;
        }
        let Some(path) = self.plugin_selected.clone() else {
            return;
        };
        if let Some(reason) = self.plugin_manager.blocked_reason(&path) {
            if self.plugin_windows.pending_insert.take().is_some() {
                self.status = PluginInsertTarget::unavailable(reason);
            }
            self.plugin_scan_error = Some(reason.to_owned());
            return;
        }
        let command = match path.extension().and_then(|ext| ext.to_str()) {
            Some("clap") => "inspect-clap",
            Some("vst3") => "inspect-vst3",
            Some("lv2") => "inspect-lv2",
            _ => return,
        };
        let worker = match crate::plugin_worker_path() {
            Ok(worker) if worker.is_file() => worker,
            Ok(_) => {
                self.record_plugin_scan_failure(
                    &path,
                    PluginScanFailure::error("the plug-in inspection helper is missing."),
                    true,
                );
                return;
            }
            Err(error) => {
                self.record_plugin_scan_failure(&path, PluginScanFailure::error(error), true);
                return;
            }
        };
        let (tx, rx) = mpsc::channel();
        let scan_path = path.clone();
        let limited = plugin_limits_on();
        let start = std::thread::Builder::new().spawn(move || {
            let mut inspection = Command::new("timeout");
            limit_plugin_worker(&mut inspection, limited);
            let result = inspection
                .args(["-k", "2s", "15s"])
                .arg(worker)
                .arg(command)
                .arg(path)
                .output()
                .map_err(|error| {
                    PluginScanFailure::error(format!(
                        "could not start plug-in inspection ({error})"
                    ))
                })
                .and_then(|output| {
                    if !output.status.success() {
                        return Err(PluginScanFailure::exit(output.status, &output.stderr));
                    }
                    let classes = String::from_utf8_lossy(&output.stdout)
                        .lines()
                        .filter_map(PluginClass::parse)
                        .collect::<Vec<_>>();
                    if classes.is_empty() {
                        Err(PluginScanFailure::error(
                            "the host reported no usable classes.",
                        ))
                    } else {
                        Ok(classes)
                    }
                });
            let _ = tx.send(result.map_err(|error| PluginScanFailure { limited, ..error }));
        });
        match start {
            Ok(_) => self.plugin_scan_job = Some((scan_path, rx)),
            Err(error) => self.record_plugin_scan_failure(
                &scan_path,
                PluginScanFailure::error(format!("could not start inspection: {error}")),
                true,
            ),
        }
    }

    /// Keep a freshly inspected plug-in actionable instead of leaving its
    /// assign button disabled only because the previously selected track has
    /// the opposite role (instrument versus effect).
    pub(super) fn select_compatible_track_for_plugin(&mut self) {
        let Some(class) = self
            .plugin_classes
            .iter()
            .find(|class| Some(&class.id) == self.selected_class_id.as_ref())
        else {
            return;
        };
        let supported_track = |track: &&daw_core::Track| {
            matches!(
                track.kind,
                TrackKind::Audio | TrackKind::Group | TrackKind::Midi | TrackKind::Return
            ) && (PluginInsertTarget::on_track(track.id)).fits(track, class)
        };
        if self
            .selected_track
            .and_then(|id| self.project.tracks.iter().find(|track| track.id == id))
            .as_ref()
            .is_some_and(supported_track)
        {
            return;
        }
        let compatible = self
            .project
            .tracks
            .iter()
            .find(supported_track)
            .map(|track| (track.id, track.name.clone()));
        if let Some((id, name)) = compatible {
            self.selected_track = Some(id);
            self.selected_clip = None;
            self.status = format!("plug-in target: {name}");
        }
    }

    pub(super) fn record_plugin_scan_failure(
        &mut self,
        path: &Path,
        error: PluginScanFailure,
        is_current: bool,
    ) {
        let key = PluginManager::key(path);
        self.plugin_manager.scanned_classes.remove(&key);
        self.plugin_manager
            .scan_errors
            .insert(key, error.reason.clone());
        if error.worker_failed
            && self
                .plugin_manager
                .record_crash(path, &error.reason, true, error.limited)
        {
            self.save_plugin_policy();
        }
        if is_current {
            if self.plugin_windows.pending_insert.take().is_some() {
                self.status = format!("plug-in not inserted: {}", error.reason);
            }
            self.plugin_scan_error = Some(error.reason);
            self.plugin_manager.inspect_only = false;
        }
    }

    pub(super) fn poll_plugin_scan(&mut self) {
        let Some((path, job)) = &self.plugin_scan_job else {
            return;
        };
        let result = match job.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => {
                Err(PluginScanFailure::error("plug-in inspection stopped."))
            }
        };
        let path = path.clone();
        let is_current = self.plugin_selected.as_ref() == Some(&path);
        self.plugin_scan_job = None;
        match result {
            Ok(classes) => {
                let key = PluginManager::key(&path);
                self.plugin_manager.scan_errors.remove(&key);
                self.plugin_manager
                    .scanned_classes
                    .insert(key, classes.clone());
                if is_current {
                    self.selected_class_id = classes.first().map(|class| class.id.clone());
                    self.plugin_classes = classes;
                    if self.plugin_windows.pending_insert.is_some() {
                        self.finish_pending_plugin_insert();
                    } else if !self.plugin_manager.inspect_only {
                        self.select_compatible_track_for_plugin();
                    }
                    self.plugin_manager.inspect_only = false;
                }
            }
            Err(error) => self.record_plugin_scan_failure(&path, error, is_current),
        }
        if !is_current {
            self.inspect_plugin_bundle();
        }
    }
}

#[cfg(test)]
mod plugin_discovery_tests {
    use super::*;
    #[test]
    fn finished_inspection_cannot_replace_a_newer_bundle_selection() {
        let creation = eframe::CreationContext::_new_kittest(egui::Context::default());
        let mut studio = Studio::new(&creation, None);
        let previous = PathBuf::from("previous.clap");
        let next = PathBuf::from("next.so");
        let (sender, receiver) = mpsc::channel();
        studio.plugin_selected = Some(previous.clone());
        studio.plugin_scan_job = Some((previous, receiver));

        studio.select_plugin_bundle(next.clone());
        assert!(studio.plugin_scan_job.is_some());
        sender
            .send(Err(PluginScanFailure::error("Previous plug-in failed")))
            .unwrap();
        studio.poll_plugin_scan();

        assert_eq!(studio.plugin_selected, Some(next));
        assert!(studio.plugin_classes.is_empty());
        assert!(studio.plugin_scan_error.is_none());
        assert!(studio.plugin_scan_job.is_none());
    }

    #[test]
    fn uses_host_identity_and_metadata_for_each_format() {
        let clap = PluginClass::parse(
            "format=clap\tid=org.test\tname=Tone\tvendor=Test\tfeatures=instrument,synthesizer",
        )
        .unwrap();
        assert_eq!(
            (
                clap.id.as_str(),
                clap.vendor.as_str(),
                clap.category.as_str()
            ),
            ("org.test", "Test", "instrument,synthesizer")
        );
        let vst = PluginClass::parse("format=vst3\tuid=123\tname=Echo\tcategory=Fx|Delay").unwrap();
        assert_eq!(
            (vst.id.as_str(), vst.name.as_str(), vst.category.as_str()),
            ("123", "Echo", "Fx|Delay")
        );
        assert!(clap.supports_track(true));
        assert!(!clap.supports_track(false));
        assert!(vst.supports_track(false));
        assert!(!vst.supports_track(true));
        let lv2 = PluginClass::parse(
            "format=lv2\tid=urn:test:reverb\tname=Room\tvendor=LV2 Dev\tclass=audio-effect",
        )
        .unwrap();
        assert_eq!(
            (lv2.id.as_str(), lv2.category.as_str()),
            ("urn:test:reverb", "audio-effect")
        );
        assert!(lv2.supports_track(false));
        assert!(!lv2.supports_track(true));
        assert!(PluginClass::parse("format=clap\tid=\tname=bad").is_none());
    }

    #[test]
    fn inspected_plugin_selects_an_existing_compatible_track() {
        let creation = eframe::CreationContext::_new_kittest(egui::Context::default());
        let mut studio = Studio::new(&creation, None);
        studio.add_audio_track();
        let audio_id = studio.selected_track.unwrap();

        studio.plugin_classes = vec![PluginClass {
            id: "instrument".into(),
            name: "Instrument".into(),
            vendor: String::new(),
            version: String::new(),
            category: "instrument".into(),
        }];
        studio.selected_class_id = Some("instrument".into());
        studio.select_compatible_track_for_plugin();
        let midi_id = studio.selected_track.unwrap();
        assert_ne!(midi_id, audio_id);
        assert!(
            studio
                .project
                .tracks
                .iter()
                .any(|track| track.id == midi_id && track.kind == TrackKind::Midi)
        );

        studio.plugin_classes = vec![PluginClass {
            id: "effect".into(),
            name: "Effect".into(),
            vendor: String::new(),
            version: String::new(),
            category: "audio-effect".into(),
        }];
        studio.selected_class_id = Some("effect".into());
        studio.select_compatible_track_for_plugin();
        assert_eq!(
            studio.selected_track,
            Some(midi_id),
            "MIDI accepts effects after its instrument"
        );
        studio.selected_track = Some(audio_id);
        studio.select_compatible_track_for_plugin();
        assert_eq!(studio.selected_track, Some(audio_id));
    }
}
