// SPDX-License-Identifier: GPL-3.0-or-later
// App-scoped policy for starting isolated plug-in workers.

const PLUGIN_POLICY_PREF: &str = "plugin-policy.json";
const PLUGIN_CRASH_LIMIT: u8 = 3;

type DisabledBundles = BTreeSet<PathBuf>;
type BlockedBundles = BTreeMap<PathBuf, String>;

#[derive(Default)]
struct PluginManager {
    open: bool,
    inspect_only: bool,
    selected: Option<PathBuf>,
    disabled: DisabledBundles,
    blocked: BlockedBundles,
    last_crashes: BTreeMap<PathBuf, String>,
    crash_counts: HashMap<PathBuf, u8>,
    scan_errors: BTreeMap<PathBuf, String>,
    scanned_classes: BTreeMap<PathBuf, Vec<PluginClass>>,
    rebuild_pending: bool,
    persist_pending: bool,
}

impl PluginManager {
    fn load(config_dir: Option<&Path>) -> Self {
        let (disabled, blocked) = read_pref(config_dir, PLUGIN_POLICY_PREF)
            .and_then(|text| serde_json::from_str::<(DisabledBundles, BlockedBundles)>(&text).ok())
            .unwrap_or_default();
        Self {
            disabled,
            blocked,
            ..Self::default()
        }
    }

    fn save(&self, config_dir: Option<&Path>) -> Result<(), String> {
        let Some(dir) = config_dir else { return Ok(()) };
        let bytes = serde_json::to_vec_pretty(&(&self.disabled, &self.blocked))
            .map_err(|error| error.to_string())?;
        fs::create_dir_all(dir).map_err(|error| error.to_string())?;
        atomic_save_project(&dir.join(PLUGIN_POLICY_PREF), &bytes)
    }

    fn key(path: &Path) -> PathBuf {
        path.canonicalize().unwrap_or_else(|_| path.to_owned())
    }

    fn blocked_reason(&self, path: &Path) -> Option<&str> {
        if self.blocked.is_empty() && self.disabled.is_empty() {
            return None;
        }
        let key = Self::key(path);
        self.blocked.get(&key).map(String::as_str).or_else(|| {
            self.disabled
                .contains(&key)
                .then_some("disabled in plug-in manager")
        })
    }

    /// Report once per failed worker, not once per missed audio block.
    fn record_crash(&mut self, path: &Path, reason: &str, during_scan: bool) -> bool {
        let key = Self::key(path);
        self.last_crashes.insert(key.clone(), reason.to_owned());
        let count = self.crash_counts.entry(key.clone()).or_default();
        *count = count.saturating_add(1);
        if !self.blocked.contains_key(&key) && (during_scan || *count >= PLUGIN_CRASH_LIMIT) {
            let reason = if during_scan {
                format!("blocked after an inspection worker failure. {reason}")
            } else {
                format!("blocked after {count} worker failures in this session. {reason}")
            };
            self.blocked.insert(key, reason);
            self.rebuild_pending = true;
            self.persist_pending = true;
            return true;
        }
        false
    }

    fn record_activation_failure(&mut self, path: &Path, failure: &PluginActivationFailure) {
        if let Some(reason) = &failure.worker_crash {
            self.record_crash(path, reason, false);
        }
    }

    fn reset_blocklist(&mut self) {
        self.blocked.clear();
        self.crash_counts.clear();
        self.rebuild_pending = true;
    }
}

impl Studio {
    fn save_plugin_policy(&mut self) {
        self.plugin_manager.persist_pending = false;
        if let Err(error) = self
            .plugin_manager
            .save(self.settings.config_dir.as_deref())
        {
            self.error = Some(format!("save plug-in preferences: {error}"));
        }
    }

    fn report_plugin_worker_failures(&mut self) {
        let mut policy_changed = false;
        for runtime in self.live_plugin_runtimes.values_mut() {
            if !runtime.failure_reported
                && let Some(reason) = runtime.failure.get()
            {
                runtime.failure_reported = true;
                if self
                    .plugin_manager
                    .record_crash(&runtime.bundle, reason, false)
                {
                    policy_changed = true;
                    self.status = format!(
                        "{} blocked after repeated worker failures. open plug-ins > manager to recover.",
                        runtime
                            .bundle
                            .file_stem()
                            .unwrap_or_default()
                            .to_string_lossy()
                    );
                }
            }
        }
        if policy_changed || self.plugin_manager.persist_pending {
            self.save_plugin_policy();
        }
    }

    fn update_plugin_manager(&mut self, ctx: &egui::Context) {
        self.report_plugin_worker_failures();
        if self.plugin_manager.rebuild_pending && self.plugin_graph_editable() {
            self.plugin_manager.rebuild_pending = false;
            self.restart_for_edit();
        }
        if !self.live_plugin_runtimes.is_empty() || self.plugin_scan_job.is_some() {
            ctx.request_repaint_after(Duration::from_millis(250));
        }
    }

    fn plugin_graph_editable(&self) -> bool {
        self.recorder.is_none() && self.midi_take.is_none() && self.session_performance.is_none()
    }

    fn set_plugin_bundle_enabled(&mut self, path: &Path, enabled: bool) {
        if !self.plugin_graph_editable() {
            return;
        }
        if enabled {
            self.plugin_manager.disabled.remove(path);
        } else {
            if self.project.tracks.iter().any(|track| {
                track
                    .live_inserts
                    .iter()
                    .any(|insert| PluginManager::key(&insert.bundle) == path)
            }) {
                self.capture_live_plugin_states(None);
            }
            self.plugin_manager.disabled.insert(path.to_owned());
        }
        self.save_plugin_policy();
        self.plugin_manager.rebuild_pending = true;
    }

    fn reload_plugin_bundle(&mut self, path: &Path) {
        if self.plugin_graph_editable() && self.plugin_manager.blocked_reason(path).is_none() {
            self.plugin_manager.rebuild_pending = true;
            self.status = if self.playing
                || !self.midi_connections.is_empty()
                || self.any_audio_armed()
                || !self.plugin_editors.is_empty()
            {
                "reloading isolated plug-in worker…".into()
            } else {
                "the plug-in will reload when playback starts".into()
            };
        }
    }

    fn plugin_manager_window(&mut self, ctx: &egui::Context) {
        if !self.plugin_manager.open {
            return;
        }
        let mut open = true;
        let mut inspect = None;
        let mut set_enabled = None;
        let mut reload = None;
        let mut reset = false;
        let editable = self.plugin_graph_editable();
        eg_window("plug-in manager")
            .id(egui::Id::new("plugin_manager_window"))
            .default_width(630.0)
            .open(&mut open)
            .show(ctx, |ui| {
                let mut bundles = BTreeMap::new();
                for path in self.plugin_paths.iter().chain(self.project.tracks.iter().flat_map(|track| {
                    track.live_inserts.iter().map(|insert| &insert.bundle)
                })) {
                    bundles.entry(PluginManager::key(path)).or_insert(path.clone());
                }
                for key in self.plugin_manager.disabled.iter()
                    .chain(self.plugin_manager.blocked.keys())
                    .chain(self.plugin_manager.scan_errors.keys())
                    .chain(self.plugin_manager.last_crashes.keys())
                {
                    bundles.entry(key.clone()).or_insert_with(|| key.clone());
                }
                if bundles.is_empty() {
                    ui.weak("no plug-in bundles found. use plug-ins > rescan plug-ins to search again.");
                }
                egui::ScrollArea::vertical().max_height(280.0).show(ui, |ui| {
                    for (key, bundle) in &bundles {
                        let name = bundle.file_stem().unwrap_or_default().to_string_lossy();
                        let format = plugin_format(bundle).unwrap_or("unknown format");
                        let label = if self.plugin_manager.blocked.contains_key(key) {
                            format!("{name} · {format} · blocked")
                        } else if self.plugin_manager.disabled.contains(key) {
                            format!("{name} · {format} · disabled")
                        } else {
                            format!("{name} · {format} · enabled")
                        };
                        if ui.selectable_label(self.plugin_manager.selected.as_ref() == Some(key), label)
                            .help("BUNDLE", bundle.display().to_string()).clicked()
                        {
                            self.plugin_manager.selected = Some(key.clone());
                        }
                    }
                });
                if let Some(selected) = self.plugin_manager.selected.as_ref() {
                    ui.separator();
                    let bundle = bundles.get(selected).unwrap_or(selected);
                    ui.label(bundle.display().to_string());
                    if let Some(classes) = self.plugin_manager.scanned_classes.get(selected) {
                        for class in classes {
                            ui.label([class.name.as_str(), &class.vendor, &class.version].into_iter()
                                .filter(|value| !value.is_empty()).collect::<Vec<_>>().join(" · "));
                        }
                    }
                    if let Some(error) = self.plugin_manager.scan_errors.get(selected) {
                        ui.colored_label(SUNSET, format!("scan error: {error}"));
                    }
                    if let Some(error) = self.plugin_manager.last_crashes.get(selected)
                        .or_else(|| self.plugin_manager.blocked.get(selected))
                    {
                        ui.colored_label(SUNSET, format!("last crash: {error}"));
                    }
                    if let Some(reason) = self.plugin_manager.blocked.get(selected) {
                        ui.colored_label(SUNSET, reason);
                    }
                    ui.horizontal_wrapped(|ui| {
                        let enabled = !self.plugin_manager.disabled.contains(selected);
                        let unblocked = self.plugin_manager.blocked_reason(selected).is_none();
                        let can_inspect = unblocked && self.plugin_scan_job.is_none()
                            && matches!(plugin_format(bundle), Some("CLAP" | "VST3"));
                        if ui.add_enabled(can_inspect, egui::Button::new("inspect"))
                            .help("INSPECT", "read the bundle’s metadata in the isolated worker.").clicked()
                        {
                            inspect = Some(bundle.clone());
                        }
                        if ui.add_enabled(editable, egui::Button::new(if enabled { "disable" } else { "enable" }))
                            .help("ENABLE", "set whether rusty can start this bundle across all projects.").clicked()
                        {
                            set_enabled = Some((selected.clone(), !enabled));
                        }
                        let failed = self.live_plugin_runtimes.values().any(|runtime| {
                            runtime.failure.get().is_some() && PluginManager::key(&runtime.bundle) == *selected
                        });
                        if ui.add_enabled(editable && unblocked && failed, egui::Button::new("reload worker"))
                            .help("RELOAD", "restart a failed isolated worker with its last saved state.").clicked()
                        {
                            reload = Some(selected.clone());
                        }
                    });
                }
                if ui.add_enabled(editable && !self.plugin_manager.blocked.is_empty(), egui::Button::new("reset blocklist"))
                    .help("RESET BLOCKLIST", "allow bundles blocked by a worker failure to load again. manually disabled bundles stay disabled.").clicked()
                {
                    reset = true;
                }
            });
        self.plugin_manager.open = open;
        if let Some(path) = inspect {
            self.plugin_selected = Some(path);
            self.plugin_windows.pending_insert = None;
            self.plugin_windows.class_choice = None;
            self.plugin_manager.inspect_only = true;
            self.inspect_plugin_bundle();
        }
        if let Some((path, enabled)) = set_enabled {
            self.set_plugin_bundle_enabled(&path, enabled);
        }
        if let Some(path) = reload {
            self.reload_plugin_bundle(&path);
        }
        if reset {
            self.plugin_manager.reset_blocklist();
            self.save_plugin_policy();
            self.status = "plug-in blocklist reset".into();
        }
    }
}

#[cfg(test)]
mod plugin_manager_tests {
    use super::*;

    #[test]
    fn blocklist_persists_but_reset_preserves_manual_disable_and_last_crash() {
        let root = std::env::temp_dir().join(format!("rusty-plugin-policy-{}", std::process::id()));
        let crashed = root.join("Crashed.clap");
        let disabled = root.join("Disabled.vst3");
        let mut manager = PluginManager::default();
        manager.disabled.insert(disabled.clone());
        assert!(!manager.record_crash(&crashed, "worker exited", false));
        assert!(!manager.record_crash(&crashed, "worker exited", false));
        assert!(manager.blocked_reason(&crashed).is_none());
        assert!(manager.record_crash(&crashed, "worker exited again", false));
        assert!(
            manager
                .blocked_reason(&crashed)
                .unwrap()
                .contains("3 worker failures")
        );
        assert_eq!(manager.last_crashes[&crashed], "worker exited again");
        manager.save(Some(&root)).unwrap();
        let mut restarted = PluginManager::load(Some(&root));
        assert!(restarted.blocked_reason(&crashed).is_some());
        assert!(restarted.blocked_reason(&disabled).is_some());
        manager.reset_blocklist();
        assert!(manager.blocked_reason(&crashed).is_none());
        assert_eq!(manager.last_crashes[&crashed], "worker exited again");
        restarted.reset_blocklist();
        restarted.save(Some(&root)).unwrap();
        let restored = PluginManager::load(Some(&root));
        assert!(restored.blocked_reason(&crashed).is_none());
        assert!(restored.blocked_reason(&disabled).is_some());
        fs::remove_file(root.join(PLUGIN_POLICY_PREF)).unwrap();
        fs::remove_dir(root).unwrap();
    }

    #[test]
    fn scan_exit_records_a_bundle_failure_and_only_blocks_a_crash_or_timeout() {
        use std::os::unix::process::ExitStatusExt;
        let mut studio = Studio::with_sample_rate(48_000);
        let ordinary = PathBuf::from("unsupported.vst3");
        let crashed = PathBuf::from("crashed.clap");
        let timed_out = PathBuf::from("timed-out.clap");
        for (path, status) in [(&ordinary, 1 << 8), (&crashed, 11), (&timed_out, 124 << 8)] {
            studio.record_plugin_scan_failure(
                path,
                PluginScanFailure::exit(std::process::ExitStatus::from_raw(status), b"fixture"),
                false,
            );
            assert!(studio.plugin_manager.scan_errors.contains_key(path));
        }
        assert!(studio.plugin_manager.blocked_reason(&ordinary).is_none());
        assert!(studio.plugin_manager.blocked_reason(&crashed).is_some());
        assert!(studio.plugin_manager.blocked_reason(&timed_out).is_some());
        assert!(
            studio.plugin_scan_error.is_none(),
            "a stale scan leaves the current selection alone"
        );
    }

    #[test]
    #[ignore = "requires the isolated CLAP worker and fixture binaries from the workspace tests"]
    fn three_isolated_worker_exits_block_the_bundle_and_reset_reloads_it() {
        super::plugin_param_tests::with_fixture(|bundle| {
            let mut studio = Studio::with_sample_rate(48_000);
            studio.project.tracks.clear();
            let mut track = Track::new(1, "Crash fixture", TrackKind::Audio);
            track
                .live_inserts
                .push(super::plugin_param_tests::fixture_insert(bundle.clone()));
            studio.project.tracks.push(track);
            let prior_project = studio.project.clone();
            for attempts in 1..=PLUGIN_CRASH_LIMIT {
                let graph = studio
                    .compiled_graph_with_plugins(PluginGraphMode::Realtime, false)
                    .unwrap();
                let runtime = studio.live_plugin_runtimes.values().next().unwrap();
                let pid = runtime.pid.load(Ordering::Relaxed);
                assert_ne!(pid, 0);
                // SAFETY: this PID belongs to the isolated worker just started by this test.
                assert_eq!(unsafe { libc::kill(pid as i32, libc::SIGKILL) }, 0);
                let deadline = Instant::now() + Duration::from_secs(2);
                while !runtime.bridge.is_finished() && Instant::now() < deadline {
                    std::thread::sleep(Duration::from_millis(5));
                }
                assert!(
                    runtime.bridge.is_finished(),
                    "worker exit was detected and reaped"
                );
                studio.report_plugin_worker_failures();
                studio.report_plugin_worker_failures();
                assert_eq!(
                    studio.plugin_manager.crash_counts[&PluginManager::key(&bundle)],
                    attempts
                );
                assert_eq!(
                    studio.plugin_manager.blocked_reason(&bundle).is_some(),
                    attempts == PLUGIN_CRASH_LIMIT
                );
                drop(graph);
            }
            let dry_graph = studio
                .compiled_graph_with_plugins(PluginGraphMode::Realtime, false)
                .unwrap();
            assert!(
                studio.live_plugin_runtimes.is_empty(),
                "block must prevent a fresh child process"
            );
            assert_eq!(
                studio.project.tracks[0].live_inserts[0].enabled,
                prior_project.tracks[0].live_inserts[0].enabled
            );
            drop(dry_graph);
            studio.plugin_manager.reset_blocklist();
            let graph = studio
                .compiled_graph_with_plugins(PluginGraphMode::Realtime, false)
                .unwrap();
            let runtime = studio
                .live_plugin_runtimes
                .values()
                .next()
                .expect("known-good worker reloads after reset");
            assert!(!runtime.bridge.is_finished());
            assert_eq!(runtime.class_id, "org.rusty.test.dc-param");
            drop(graph);
        });
    }
}
