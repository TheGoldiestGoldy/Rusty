// SPDX-License-Identifier: GPL-3.0-or-later
// App-scoped policy for starting isolated plug-in workers.

const PLUGIN_POLICY_PREF: &str = "plugin-policy.json";
/// Visibility is its own preference so an older build rolling back still
/// reads the exact `[disabled, blocked]` pair it expects.
const PLUGIN_VISIBILITY_PREF: &str = "plugin-visibility.json";
/// Bundles outside every plug-in folder that the user allowed to start.
const PLUGIN_ALLOWED_PREF: &str = "plugin-allowed.json";
const PLUGIN_NOT_ALLOWED: &str = "outside your plug-in folders and not allowed yet";
const PLUGIN_CRASH_LIMIT: u8 = 3;

type DisabledBundles = BTreeSet<PathBuf>;
type BlockedBundles = BTreeMap<PathBuf, String>;
/// Bundles left out of the Library and every plug-in picker. A hidden bundle
/// is still fully usable by an existing project and can be shown again.
type HiddenBundles = BTreeSet<PathBuf>;

/// Saved visibility choices: bundles the user hid, and bundles the user
/// showed despite the owner-directed default.
#[derive(Default)]
struct VisibilityChoices {
    hidden: HiddenBundles,
    shown: HiddenBundles,
}

/// Owner direction, 18 December 2026: the separate Auto Natural expansion is
/// not part of Rusty's offering. Its locally installed bundle is excluded
/// from normal discovery by an exact identity predicate, never a name match,
/// and the user can show it again from Plug-ins > manager.
fn separate_bundle_identity(home: &Path) -> PathBuf {
    PluginManager::key(&home.join(".clap").join("Autonatural.clap"))
}

/// A home directory value: always absolute, or absent. A missing, empty or
/// relative HOME must never make `.clap` relative to the current directory.
fn home_path(value: Option<&std::ffi::OsStr>) -> Option<PathBuf> {
    let home = PathBuf::from(value?);
    home.is_absolute().then_some(home)
}

/// The one home resolution shared by plug-in policy, scan roots and rescan.
fn home_directory() -> Option<PathBuf> {
    home_path(std::env::var_os("HOME").as_deref())
}

#[derive(Default)]
struct PluginManager {
    open: bool,
    inspect_only: bool,
    selected: Option<PathBuf>,
    disabled: DisabledBundles,
    blocked: BlockedBundles,
    /// User-hidden and user-shown bundles, persisted apart from the
    /// blocklist so an older build can still read `plugin-policy.json`.
    hidden: HiddenBundles,
    shown: HiddenBundles,
    /// Home resolved once at load. Scan-time identity uses this same value.
    home: Option<PathBuf>,
    /// Exact identity of the separate expansion's bundle, refreshed from
    /// each installed scan so aliases and later installs stay consistent.
    separate_identity: Option<PathBuf>,
    /// The scanned plug-in folders, as given and resolved. A project or
    /// preset file can name any path, so only bundles in these folders or in
    /// `allowed` may start. `None` skips the check.
    folders: Option<Vec<PathBuf>>,
    allowed: BTreeSet<PathBuf>,
    /// Bundles that a preset asked for and that need permission first.
    refused: BTreeSet<PathBuf>,
    last_crashes: BTreeMap<PathBuf, String>,
    crash_counts: HashMap<PathBuf, u8>,
    scan_errors: BTreeMap<PathBuf, String>,
    scanned_classes: BTreeMap<PathBuf, Vec<PluginClass>>,
    rebuild_pending: bool,
    persist_pending: bool,
}

impl PluginManager {
    fn load(config_dir: Option<&Path>) -> Self {
        Self::load_for(config_dir, home_directory().as_deref())
    }

    /// Load both preferences for an explicit home directory, so a
    /// disposable profile is testable without changing the process.
    fn load_for(config_dir: Option<&Path>, home: Option<&Path>) -> Self {
        let (disabled, blocked) = read_pref(config_dir, PLUGIN_POLICY_PREF)
            .and_then(|text| serde_json::from_str::<(DisabledBundles, BlockedBundles)>(&text).ok())
            .unwrap_or_default();
        let VisibilityChoices { hidden, shown } = read_pref(config_dir, PLUGIN_VISIBILITY_PREF)
            .and_then(|text| serde_json::from_str::<(HiddenBundles, HiddenBundles)>(&text).ok())
            .map(|(hidden, shown)| VisibilityChoices { hidden, shown })
            .unwrap_or_default();
        let allowed = read_pref(config_dir, PLUGIN_ALLOWED_PREF)
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default();
        Self {
            allowed,
            disabled,
            blocked,
            hidden,
            shown,
            home: home.map(Path::to_owned),
            separate_identity: home.map(separate_bundle_identity),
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

    fn save_visibility(&self, config_dir: Option<&Path>) -> Result<(), String> {
        let Some(dir) = config_dir else { return Ok(()) };
        let bytes = serde_json::to_vec_pretty(&(&self.hidden, &self.shown))
            .map_err(|error| error.to_string())?;
        fs::create_dir_all(dir).map_err(|error| error.to_string())?;
        atomic_save_project(&dir.join(PLUGIN_VISIBILITY_PREF), &bytes)
    }

    fn save_allowed(&self, config_dir: Option<&Path>) -> Result<(), String> {
        let Some(dir) = config_dir else { return Ok(()) };
        let bytes = serde_json::to_vec_pretty(&self.allowed).map_err(|error| error.to_string())?;
        fs::create_dir_all(dir).map_err(|error| error.to_string())?;
        atomic_save_project(&dir.join(PLUGIN_ALLOWED_PREF), &bytes)
    }

    /// Restrict workers to bundles in these folders. Relative folders would
    /// follow the working directory, so they are never trusted.
    fn set_folders(&mut self, folders: impl IntoIterator<Item = PathBuf>) {
        let mut trusted = BTreeSet::new();
        for folder in folders.into_iter().filter(|folder| folder.is_absolute()) {
            trusted.insert(Self::key(&folder));
            trusted.insert(folder);
        }
        self.folders = Some(trusted.into_iter().collect());
    }

    fn in_plugin_folder(&self, path: &Path) -> bool {
        let Some(folders) = &self.folders else { return true };
        !path.components().any(|part| part == std::path::Component::ParentDir)
            && folders.iter().any(|folder| path.starts_with(folder))
    }

    /// The bundle path is checked first, so an installed bundle needs no
    /// filesystem access here.
    fn needs_permission(&self, path: &Path) -> bool {
        if self.in_plugin_folder(path) {
            return false;
        }
        let key = Self::key(path);
        !self.in_plugin_folder(&key) && !self.allowed.contains(&key)
    }

    fn set_allowed(&mut self, path: &Path, allowed: bool) {
        let key = Self::key(path);
        if allowed {
            self.allowed.insert(key);
        } else {
            self.allowed.remove(&key);
        }
    }

    /// Whether a bundle appears in the Library and the plug-in pickers.
    /// `identity` is the bundle's exact canonical identity; a similar name
    /// never hides an unrelated bundle, and this does no filesystem I/O.
    fn visible(&self, identity: &Path) -> bool {
        if self.hidden.contains(identity) {
            return false;
        }
        if self.shown.contains(identity) {
            return true;
        }
        self.separate_identity.as_deref() != Some(identity)
    }

    fn is_hidden(&self, identity: &Path) -> bool {
        !self.visible(identity)
    }

    /// Hide or show one bundle. Showing a bundle that the owner default
    /// excludes records an explicit exception.
    fn set_hidden(&mut self, identity: &Path, hidden: bool) {
        if hidden {
            self.shown.remove(identity);
            self.hidden.insert(identity.to_owned());
        } else {
            self.hidden.remove(identity);
            if self.separate_identity.as_deref() == Some(identity) {
                self.shown.insert(identity.to_owned());
            }
        }
    }

    fn key(path: &Path) -> PathBuf {
        path.canonicalize().unwrap_or_else(|_| path.to_owned())
    }

    fn blocked_reason(&self, path: &Path) -> Option<&str> {
        if self.needs_permission(path) {
            return Some(PLUGIN_NOT_ALLOWED);
        }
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
    /// Install a finished plug-in scan. Canonical identities are resolved
    /// here, once, so filtering a redraw never touches the filesystem.
    fn install_plugin_scan(&mut self, paths: Vec<PathBuf>) {
        self.plugin_identities = paths
            .iter()
            .map(|path| (path.clone(), PluginManager::key(path)))
            .collect();
        self.plugin_paths = paths;
        // The separate bundle's identity follows the same aliases as the
        // scan, from the home resolved at load, so a bundle installed later
        // in this run is still excluded.
        self.plugin_manager.separate_identity = self
            .plugin_manager
            .home
            .clone()
            .map(|home| home.join(".clap").join("Autonatural.clap"))
            .map(|installed| {
                self.plugin_identities
                    .get(&installed)
                    .cloned()
                    .unwrap_or_else(|| PluginManager::key(&installed))
            });
    }

    /// Cached exact identity of a discovered bundle. Never canonicalizes.
    fn plugin_identity<'a>(&'a self, path: &'a Path) -> &'a Path {
        self.plugin_identities.get(path).map_or(path, PathBuf::as_path)
    }

    /// Discovered bundles that appear in the Library and the plug-in
    /// pickers. Hidden bundles stay in `plugin_paths` for the manager and for
    /// projects that already use them.
    fn visible_plugin_paths(&self) -> impl Iterator<Item = &PathBuf> {
        self.plugin_paths
            .iter()
            .filter(|path| self.plugin_manager.visible(self.plugin_identity(path)))
    }

    /// Every bundle the manager can act on: the installed scan, bundles a
    /// project references, and the blocklist's own entries. Visibility
    /// choices add no row by themselves, so an uninstalled bundle is never
    /// presented as installed.
    fn plugin_manager_bundles(&self) -> BTreeMap<PathBuf, PathBuf> {
        let mut bundles = BTreeMap::new();
        for path in &self.plugin_paths {
            bundles
                .entry(self.plugin_identity(path).to_owned())
                .or_insert_with(|| path.clone());
        }
        for path in self.project_plugin_bundles() {
            bundles.entry(PluginManager::key(path)).or_insert_with(|| path.clone());
        }
        for key in self.plugin_manager.disabled.iter()
            .chain(self.plugin_manager.blocked.keys())
            .chain(self.plugin_manager.scan_errors.keys())
            .chain(self.plugin_manager.last_crashes.keys())
            .chain(&self.plugin_manager.allowed)
            .chain(&self.plugin_manager.refused)
        {
            bundles.entry(key.clone()).or_insert_with(|| key.clone());
        }
        bundles
    }

    /// Every bundle the project names, including those inside racks.
    fn project_plugin_bundles(&self) -> BTreeSet<&PathBuf> {
        let mut bundles = BTreeSet::new();
        for track in &self.project.tracks {
            bundles.extend(track.live_inserts.iter().map(|insert| &insert.bundle));
            for rack in &track.racks {
                rack.visit_plugins(&mut |insert, _instrument| {
                    bundles.insert(&insert.bundle);
                });
            }
        }
        bundles
    }

    /// Use the scan's folders as the places plug-ins may start from.
    fn refresh_trusted_plugin_folders(&mut self) {
        let roots = plugin_scan_roots(&self.settings.plugin_folders);
        self.plugin_manager.set_folders(roots.into_iter().map(|root| root.path));
    }

    /// Name the project's bundles that will stay off until the user allows them.
    fn plugin_permission_notice(&self) -> Option<String> {
        let waiting: Vec<_> = self
            .project_plugin_bundles()
            .into_iter()
            .filter(|bundle| self.plugin_manager.needs_permission(bundle))
            .map(|bundle| bundle.file_stem().unwrap_or_default().to_string_lossy())
            .collect();
        (!waiting.is_empty()).then(|| {
            format!(
                "plug-ins kept off because they are outside your plug-in folders: {}. if you trust them, allow them in plug-ins > manager.",
                waiting.join(", ")
            )
        })
    }

    /// Why `bundle` cannot start. One that only needs permission is then
    /// listed in the manager, where the user can give it.
    fn refuse_unallowed_plugin(&mut self, bundle: &Path) -> Option<String> {
        let reason = self.plugin_manager.blocked_reason(bundle)?.to_owned();
        if self.plugin_manager.needs_permission(bundle) {
            self.plugin_manager.refused.insert(PluginManager::key(bundle));
        }
        Some(reason)
    }

    fn allow_plugin_bundle(&mut self, path: &Path, allowed: bool) {
        if !self.plugin_graph_editable() {
            return;
        }
        self.plugin_manager.set_allowed(path, allowed);
        if let Err(error) = self.plugin_manager.save_allowed(self.settings.config_dir.as_deref()) {
            self.error = Some(format!("save plug-in permissions: {error}"));
        }
        self.plugin_manager.rebuild_pending = true;
    }

    fn save_plugin_policy(&mut self) {
        self.plugin_manager.persist_pending = false;
        if let Err(error) = self
            .plugin_manager
            .save(self.settings.config_dir.as_deref())
        {
            self.error = Some(format!("save plug-in preferences: {error}"));
        }
    }

    fn save_plugin_visibility(&mut self) {
        if let Err(error) = self
            .plugin_manager
            .save_visibility(self.settings.config_dir.as_deref())
        {
            self.error = Some(format!("save plug-in visibility: {error}"));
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
                || self.any_audio_input_wanted()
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
        let mut set_hidden = None;
        let mut set_allowed = None;
        let mut reload = None;
        let mut reset = false;
        let editable = self.plugin_graph_editable();
        eg_window("plug-in manager")
            .id(egui::Id::new("plugin_manager_window"))
            .default_width(630.0)
            .open(&mut open)
            .show(ctx, |ui| {
                let bundles = self.plugin_manager_bundles();
                if bundles.is_empty() {
                    ui.weak("no plug-in bundles found. use plug-ins > rescan plug-ins to search again.");
                }
                egui::ScrollArea::vertical().max_height(280.0).show(ui, |ui| {
                    for (key, bundle) in &bundles {
                        let name = bundle.file_stem().unwrap_or_default().to_string_lossy();
                        let format = plugin_format(bundle).unwrap_or("unknown format");
                        let label = if self.plugin_manager.blocked.contains_key(key) {
                            format!("{name} · {format} · blocked")
                        } else if self.plugin_manager.needs_permission(bundle) {
                            format!("{name} · {format} · not allowed")
                        } else if self.plugin_manager.is_hidden(key) {
                            format!("{name} · {format} · hidden")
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
                        let hidden = self.plugin_manager.is_hidden(selected);
                        if ui.button(if hidden { "show in library" } else { "hide from library" })
                            .help("VISIBILITY", "leave this bundle out of the library and the plug-in pickers. projects that already use it still load it, and this is reversible.")
                            .clicked()
                        {
                            set_hidden = Some((selected.clone(), !hidden));
                        }
                        let waiting = self.plugin_manager.needs_permission(bundle);
                        if (waiting || self.plugin_manager.allowed.contains(selected))
                            && ui.add_enabled(editable, egui::Button::new(if waiting { "allow" } else { "stop allowing" }))
                                .help("ALLOW", "this bundle is outside your plug-in folders. a plug-in runs with full access to your files, so allow it only if you trust where it came from.")
                                .clicked()
                        {
                            set_allowed = Some((bundle.clone(), waiting));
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
        if let Some((path, allowed)) = set_allowed {
            self.allow_plugin_bundle(&path, allowed);
        }
        if let Some((path, hidden)) = set_hidden {
            self.plugin_manager.set_hidden(&path, hidden);
            self.save_plugin_visibility();
            self.status = if hidden {
                "plug-in hidden from the library. existing projects can still load it.".into()
            } else {
                "plug-in shown in the library again".into()
            };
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
    fn only_bundles_in_plugin_folders_or_allowed_by_the_user_may_start() {
        let root = std::env::temp_dir().join(format!("rusty-plugin-trust-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let folder = root.join("clap");
        let downloads = root.join("downloads");
        fs::create_dir_all(&folder).unwrap();
        fs::create_dir_all(&downloads).unwrap();
        for path in [folder.join("Good.clap"), downloads.join("Song.clap"), downloads.join("Linked.clap")] {
            fs::write(path, b"fixture").unwrap();
        }
        // An installed link is the user's own choice; a link elsewhere that
        // points into the folder still names an installed bundle.
        std::os::unix::fs::symlink(downloads.join("Linked.clap"), folder.join("Linked.clap")).unwrap();
        std::os::unix::fs::symlink(folder.join("Good.clap"), downloads.join("Alias.clap")).unwrap();
        let song = downloads.join("Song.clap");
        let mut manager = PluginManager::load_for(Some(&root), None);
        manager.set_folders([folder.clone(), PathBuf::from("relative")]);
        for path in [folder.join("Good.clap"), folder.join("Linked.clap"), downloads.join("Alias.clap")] {
            assert_eq!(manager.blocked_reason(&path), None, "{}", path.display());
        }
        for path in [
            song.clone(),
            folder.join("../downloads/Song.clap"),
            folder.join("../downloads/Missing.clap"),
            PathBuf::from("relative/Song.clap"),
            root.join("clap-extra/Song.clap"),
        ] {
            assert_eq!(manager.blocked_reason(&path), Some(PLUGIN_NOT_ALLOWED), "{}", path.display());
        }
        manager.set_allowed(&song, true);
        assert_eq!(manager.blocked_reason(&song), None);
        manager.save_allowed(Some(&root)).unwrap();
        let mut restored = PluginManager::load_for(Some(&root), None);
        restored.set_folders([folder]);
        assert_eq!(restored.blocked_reason(&song), None);
        restored.set_allowed(&song, false);
        assert_eq!(restored.blocked_reason(&song), Some(PLUGIN_NOT_ALLOWED));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn opening_a_project_does_not_start_a_plugin_from_outside_the_plugin_folders() {
        let root = std::env::temp_dir().join(format!("rusty-project-trust-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let bundle = root.join("Payload.clap");
        fs::write(&bundle, b"fixture").unwrap();
        let mut project = Project::new("shared song", Tempo::from_bpm(120.0).unwrap());
        let mut track = Track::new(1, "Audio", TrackKind::Audio);
        track.live_inserts.push(super::plugin_param_tests::fixture_insert(bundle.clone()));
        project.tracks.push(track);
        let path = root.join("song.rusty");
        fs::write(&path, serde_json::to_vec(&project).unwrap()).unwrap();

        let mut studio = Studio::with_sample_rate(48_000);
        studio.settings.config_dir = None;
        studio.refresh_trusted_plugin_folders();
        assert!(studio.load_project_path(path), "{:?}", studio.error);
        let notice = studio.error.clone().unwrap();
        assert!(notice.contains("Payload"), "{notice}");
        studio.compiled_graph_with_plugins(PluginGraphMode::Realtime, false).unwrap();
        assert!(studio.live_plugin_runtimes.is_empty());
        assert!(studio.live_plugin_errors.is_empty(), "the worker must not have been tried");
        studio.compiled_graph_with_plugins(PluginGraphMode::Offline, false).unwrap();
        assert!(studio.live_plugin_runtimes.is_empty(), "nor an export worker");

        // A preset's plug-in is listed too, so it can be allowed.
        let preset = root.join("Preset.clap");
        fs::write(&preset, b"fixture").unwrap();
        assert!(studio.refuse_unallowed_plugin(&preset).is_some());
        assert!(studio.plugin_manager_bundles().contains_key(&PluginManager::key(&preset)));

        // Allowing it reaches the worker, which rejects this fixture.
        studio.allow_plugin_bundle(&bundle, true);
        studio.compiled_graph_with_plugins(PluginGraphMode::Realtime, false).unwrap();
        assert!(!studio.live_plugin_errors.is_empty());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn disposable_profile_defaults_hide_the_exact_identity_and_show_restores_it() {
        // The child reruns this exact test with a disposable HOME (itself a
        // symlink, so identities exercise the alias case), so no assertion
        // depends on the real profile and the real separate bundle is never
        // loaded: the fixtures are empty files.
        const CHILD: &str = "RUSTY_UX18_03_PROFILE";
        if let Some(root) = std::env::var_os(CHILD) {
            let root = PathBuf::from(root);
            let home = root.join("home");
            let config = root.join("config");
            let separate = home.join(".clap/Autonatural.clap");
            let similar = home.join(".clap/Autonatural Companion.clap");
            let other = home.join(".vst3/Room.vst3");
            let open = |config: &Path| {
                let mut studio = Studio::with_sample_rate(48_000);
                studio.sample_roots.clear();
                studio.settings.config_dir = Some(config.to_owned());
                // A fresh process reads the policy from this profile.
                studio.plugin_manager = PluginManager::load_for(Some(config), Some(&home));
                studio.refresh_library();
                studio
            };
            let visible = |studio: &Studio| studio.visible_plugin_paths().cloned().collect::<Vec<_>>();
            let mut studio = open(&config);
            // A fresh profile discovers all three, but normal discovery
            // leaves out exactly the separate identity.
            for path in [&separate, &similar, &other] {
                assert!(studio.plugin_paths.contains(path), "scan keeps {}", path.display());
            }
            assert!(!visible(&studio).contains(&separate));
            assert!(visible(&studio).contains(&similar), "no name matching");
            assert!(visible(&studio).contains(&other));
            studio.refresh_library();
            assert!(!visible(&studio).contains(&separate), "rescan keeps the split");
            // With the separate bundle absent nothing else disappears and the
            // manager lists no phantom row for it.
            fs::remove_file(&separate).unwrap();
            studio.refresh_library();
            assert!(!studio.plugin_paths.contains(&separate));
            assert!(visible(&studio).contains(&similar));
            assert!(visible(&studio).contains(&other));
            assert!(!studio.plugin_manager_bundles().values().any(|path| path == &separate),
                "an uninstalled bundle is never shown as installed");
            // Installed later in the same run, it is excluded again after a
            // rescan even though HOME is an alias.
            fs::write(&separate, b"fixture").unwrap();
            studio.refresh_library();
            assert!(!visible(&studio).contains(&separate), "late install stays excluded");
            // Show then Hide persist across a restart.
            let identity = studio.plugin_identity(&separate).to_owned();
            studio.plugin_manager.set_hidden(&identity, false);
            studio.save_plugin_visibility();
            let mut restarted = open(&config);
            assert!(visible(&restarted).contains(&separate), "Show survives a restart");
            let identity = restarted.plugin_identity(&separate).to_owned();
            restarted.plugin_manager.set_hidden(&identity, true);
            restarted.save_plugin_visibility();
            let hidden_again = open(&config);
            assert!(!visible(&hidden_again).contains(&separate), "Hide survives a restart");
            assert!(visible(&hidden_again).contains(&similar));
            return;
        }
        let root = std::env::temp_dir().join(format!("rusty-ux18-03-profile-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let real_home = root.join("real-home");
        fs::create_dir_all(real_home.join(".clap")).unwrap();
        fs::create_dir_all(real_home.join(".vst3")).unwrap();
        for name in ["Autonatural.clap", "Autonatural Companion.clap"] {
            fs::write(real_home.join(".clap").join(name), b"fixture").unwrap();
        }
        fs::write(real_home.join(".vst3").join("Room.vst3"), b"fixture").unwrap();
        std::os::unix::fs::symlink(&real_home, root.join("home")).unwrap();
        let result = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "--nocapture", "studio::plugin_manager_tests::disposable_profile_defaults_hide_the_exact_identity_and_show_restores_it"])
            .env(CHILD, &root)
            .env("HOME", root.join("home"))
            .env("XDG_CONFIG_HOME", root.join("xdg-config"))
            .env("XDG_CACHE_HOME", root.join("xdg-cache"))
            .env("XDG_DATA_HOME", root.join("xdg-data"))
            .env_remove("CLAP_PATH")
            .output().unwrap();
        assert!(
            result.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        );
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn default_visibility_is_the_exact_separate_identity_not_a_name_match() {
        let home = Path::new("/home/someone");
        let mut manager = PluginManager {
            separate_identity: Some(separate_bundle_identity(home)),
            ..Default::default()
        };
        let separate = home.join(".clap/Autonatural.clap");
        assert!(!manager.visible(&separate));
        assert!(manager.visible(&home.join(".clap/Autonatural Companion.clap")));
        assert!(manager.visible(&home.join(".clap/Room.vst3")));
        manager.set_hidden(&separate, false);
        assert!(manager.visible(&separate), "Show is reversible");
        manager.set_hidden(&separate, true);
        assert!(!manager.visible(&separate));
    }

    #[test]
    fn no_home_keeps_plugin_paths_absolute_and_excludes_nothing() {
        use std::ffi::OsStr;
        // Unset, empty and relative HOME values are not a home.
        assert_eq!(home_path(None), None);
        assert_eq!(home_path(Some(OsStr::new(""))), None);
        assert_eq!(home_path(Some(OsStr::new("relative/home"))), None);
        assert_eq!(home_path(Some(OsStr::new("/home/someone"))), Some(PathBuf::from("/home/someone")));
        // The standard folders are skipped, while CLAP_PATH still scans and
        // no root ever becomes relative to the current directory.
        let roots = plugin_scan_roots_from(None, Some("/private/clap".into()), &[]);
        assert!(roots.iter().all(|root| root.path.is_absolute()), "{roots:?}");
        assert!(roots.iter().any(|root| root.path == Path::new("/private/clap")));
        // No default exclusion is invented from the current directory.
        let manager = PluginManager::load_for(None, None);
        assert!(manager.visible(Path::new("/private/clap/Anything.clap")));
    }

    #[test]
    fn hiding_keeps_the_rollback_policy_readable_and_is_reversible() {
        let root = std::env::temp_dir().join(format!("rusty-plugin-visibility-prefs-{}", std::process::id()));
        let home = root.join("home");
        fs::create_dir_all(&home).unwrap();
        let disabled = root.join("Old.vst3");
        let crashed = root.join("Old.clap");
        // What the installed predecessor wrote: exactly [disabled, blocked].
        let pair = serde_json::to_vec_pretty(&(
            [disabled.clone()].into_iter().collect::<DisabledBundles>(),
            [(crashed.clone(), "worker exited".to_owned())].into_iter().collect::<BlockedBundles>(),
        )).unwrap();
        fs::write(root.join(PLUGIN_POLICY_PREF), &pair).unwrap();
        let mut manager = PluginManager::load_for(Some(&root), Some(&home));
        let separate = home.join(".clap/Autonatural.clap");
        assert!(!manager.visible(&separate), "excluded by default");
        manager.set_hidden(&separate, false);
        manager.save_visibility(Some(&root)).unwrap();
        // A rollback to the previous build still reads its own pair.
        let text = fs::read_to_string(root.join(PLUGIN_POLICY_PREF)).unwrap();
        let (rollback_disabled, rollback_blocked) =
            serde_json::from_str::<(DisabledBundles, BlockedBundles)>(&text).unwrap();
        assert_eq!(rollback_disabled, [disabled].into_iter().collect::<DisabledBundles>());
        assert_eq!(rollback_blocked.get(&crashed).map(String::as_str), Some("worker exited"));
        // Show and Hide both persist.
        let mut restored = PluginManager::load_for(Some(&root), Some(&home));
        assert!(restored.visible(&separate));
        restored.set_hidden(&separate, true);
        restored.save_visibility(Some(&root)).unwrap();
        assert!(!PluginManager::load_for(Some(&root), Some(&home)).visible(&separate));
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn hiding_a_bundle_keeps_its_neighbours_and_its_saved_projects() {
        let root = std::env::temp_dir().join(format!("rusty-plugin-visibility-{}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        let separate = root.join("Autonatural.clap");
        let similar_name = root.join("Autonatural Companion.clap");
        let unrelated = root.join("Room.vst3");
        for path in [&separate, &similar_name, &unrelated] {
            fs::write(path, b"fixture").unwrap();
        }
        let mut studio = Studio::with_sample_rate(48_000);
        studio.install_plugin_scan(vec![separate.clone(), similar_name.clone(), unrelated.clone()]);
        let identity = studio.plugin_identity(&separate).to_owned();
        studio.plugin_manager.set_hidden(&identity, true);
        // Exclusion is the exact bundle identity, never a name substring.
        assert_eq!(
            studio.visible_plugin_paths().cloned().collect::<Vec<_>>(),
            [similar_name.clone(), unrelated.clone()]
        );
        // A project that already uses the hidden bundle still opens and
        // keeps its insert, so older sessions are not broken.
        let mut track = Track::new(1, "Vocal", TrackKind::Audio);
        track.live_inserts.push(ClapLiveInsert {
            uid: 1,
            bundle: separate.clone(),
            class_id: "org.example.separate".into(),
            enabled: true,
            state: None,
            last_touched: None,
            sidechain: None,
        });
        studio.project.tracks = vec![track];
        let path = root.join("song.rusty");
        fs::write(&path, daw_core::project_to_json(&studio.project, false).unwrap()).unwrap();
        let mut reopened = Studio::with_sample_rate(48_000);
        reopened.plugin_manager.set_hidden(&identity, true);
        assert!(reopened.load_project_path(path), "{:?}", reopened.error);
        assert_eq!(reopened.project.tracks[0].live_inserts.len(), 1);
        assert_eq!(reopened.project.tracks[0].live_inserts[0].bundle, separate);
        studio.plugin_manager.set_hidden(&identity, false);
        assert_eq!(studio.visible_plugin_paths().count(), 3);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn installed_scan_identities_are_cached_and_survive_a_removed_alias() {
        let root = std::env::temp_dir().join(format!("rusty-plugin-identity-{}", std::process::id()));
        let real = root.join("real");
        fs::create_dir_all(real.join(".clap")).unwrap();
        fs::write(real.join(".clap/Autonatural.clap"), b"fixture").unwrap();
        fs::write(real.join(".clap/Other.clap"), b"fixture").unwrap();
        std::os::unix::fs::symlink(&real, root.join("link")).unwrap();
        let via_link = root.join("link/.clap");
        let mut studio = Studio::with_sample_rate(48_000);
        studio.install_plugin_scan(vec![via_link.join("Autonatural.clap"), via_link.join("Other.clap")]);
        let identity = real.join(".clap/Autonatural.clap").canonicalize().unwrap();
        assert_eq!(studio.plugin_identity(&via_link.join("Autonatural.clap")), identity);
        studio.plugin_manager.hidden.insert(identity);
        // The filter uses the identity cached at scan time: after the alias
        // disappears a redraw must not canonicalize again.
        fs::remove_file(root.join("link")).unwrap();
        assert!(!via_link.exists());
        assert_eq!(
            studio.visible_plugin_paths().cloned().collect::<Vec<_>>(),
            [via_link.join("Other.clap")]
        );
        fs::remove_dir_all(&root).unwrap();
    }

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
