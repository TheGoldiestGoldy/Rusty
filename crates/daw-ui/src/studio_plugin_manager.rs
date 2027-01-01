// SPDX-License-Identifier: GPL-3.0-or-later
// App-scoped policy for starting isolated plug-in workers.

use super::*;

const PLUGIN_POLICY_PREF: &str = "plugin-policy.json";
/// Visibility is its own preference so an older build rolling back still
/// reads the exact `[disabled, blocked]` pair it expects.
const PLUGIN_VISIBILITY_PREF: &str = "plugin-visibility.json";
/// Bundles outside every plug-in folder that the user allowed to start.
const PLUGIN_ALLOWED_PREF: &str = "plugin-allowed.json";
const PLUGIN_NOT_ALLOWED: &str = "outside your plug-in folders and not allowed yet";
const PLUGIN_CRASH_LIMIT: u8 = 3;

pub(super) type DisabledBundles = BTreeSet<PathBuf>;
pub(super) type BlockedBundles = BTreeMap<PathBuf, String>;
/// Bundles left out of the Library and every plug-in picker. A hidden bundle
/// is still fully usable by an existing project and can be shown again.
pub(super) type HiddenBundles = BTreeSet<PathBuf>;

/// Saved visibility choices: bundles the user hid, and bundles the user
/// showed despite the owner-directed default.
#[derive(Default)]
pub(super) struct VisibilityChoices {
    pub(super) hidden: HiddenBundles,
    pub(super) shown: HiddenBundles,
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
pub(super) fn home_directory() -> Option<PathBuf> {
    home_path(std::env::var_os("HOME").as_deref())
}

#[derive(Default)]
pub(super) struct PluginManager {
    pub(super) open: bool,
    pub(super) inspect_only: bool,
    pub(super) selected: Option<PathBuf>,
    pub(super) disabled: DisabledBundles,
    pub(super) blocked: BlockedBundles,
    /// User-hidden and user-shown bundles, persisted apart from the
    /// blocklist so an older build can still read `plugin-policy.json`.
    pub(super) hidden: HiddenBundles,
    pub(super) shown: HiddenBundles,
    /// Home resolved once at load. Scan-time identity uses this same value.
    pub(super) home: Option<PathBuf>,
    /// Exact identity of the separate expansion's bundle, refreshed from
    /// each installed scan so aliases and later installs stay consistent.
    separate_identity: Option<PathBuf>,
    /// The scanned plug-in folders, as given and resolved. A project or
    /// preset file can name any path, so only bundles in these folders or in
    /// `allowed` may start. `None` skips the check.
    pub(super) folders: Option<Vec<PathBuf>>,
    pub(super) allowed: BTreeSet<PathBuf>,
    /// Bundles that a preset asked for and that need permission first.
    pub(super) refused: BTreeSet<PathBuf>,
    last_crashes: BTreeMap<PathBuf, String>,
    crash_counts: HashMap<PathBuf, u8>,
    /// Failures of workers that had limits, and the blocks they led to. The
    /// limits may be the cause, so these end when the choice changes and are
    /// never saved.
    limited_crash_counts: HashMap<PathBuf, u8>,
    limited_blocks: BTreeSet<PathBuf>,
    pub(super) scan_errors: BTreeMap<PathBuf, String>,
    pub(super) scanned_classes: BTreeMap<PathBuf, Vec<PluginClass>>,
    pub(super) rebuild_pending: bool,
    persist_pending: bool,
}

impl PluginManager {
    pub(super) fn load(config_dir: Option<&Path>) -> Self {
        load_plugin_limits(config_dir);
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

    pub(super) fn save(&self, config_dir: Option<&Path>) -> Result<(), String> {
        let Some(dir) = config_dir else { return Ok(()) };
        let blocked: BTreeMap<_, _> = self
            .blocked
            .iter()
            .filter(|(key, _)| !self.limited_blocks.contains(*key))
            .collect();
        let bytes = serde_json::to_vec_pretty(&(&self.disabled, &blocked))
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
        let Some(folders) = &self.folders else {
            return true;
        };
        !path
            .components()
            .any(|part| part == std::path::Component::ParentDir)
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
    pub(super) fn visible(&self, identity: &Path) -> bool {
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

    pub(super) fn key(path: &Path) -> PathBuf {
        path.canonicalize().unwrap_or_else(|_| path.to_owned())
    }

    /// The name that the scan found for this plug-in, or that of its file.
    pub(super) fn scanned_name<'a>(
        &'a self,
        insert: &'a ClapLiveInsert,
    ) -> std::borrow::Cow<'a, str> {
        let classes = self.scanned_classes.get(&Self::key(&insert.bundle));
        let mut classes = classes.into_iter().flatten();
        match classes.find(|class| class.id.eq_ignore_ascii_case(&insert.class_id)) {
            Some(class) => class.name.as_str().into(),
            None => plugin_name(insert),
        }
    }

    pub(super) fn blocked_reason(&self, path: &Path) -> Option<&str> {
        if let Some(reason) = plugin_limits_problem() {
            return Some(reason);
        }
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

    pub(super) fn check_replay(&self, bundle: &Path) -> Result<(), String> {
        match self.blocked_reason(bundle) {
            Some(reason) => Err(reason.to_owned()),
            None => Ok(()),
        }
    }

    /// Report once per failed worker, not once per missed audio block.
    /// `limited` says whether that worker ran with limits.
    pub(super) fn record_crash(
        &mut self,
        path: &Path,
        reason: &str,
        during_scan: bool,
        limited: bool,
    ) -> bool {
        let key = Self::key(path);
        self.last_crashes.insert(key.clone(), reason.to_owned());
        if limited && !plugin_limits_on() {
            // The limits it ran with are gone, and so is what it showed.
            return false;
        }
        let counts = if limited {
            &mut self.limited_crash_counts
        } else {
            &mut self.crash_counts
        };
        let count = counts.entry(key.clone()).or_default();
        *count = count.saturating_add(1);
        let blocked =
            self.blocked.contains_key(&key) && (limited || !self.limited_blocks.contains(&key));
        if !blocked && (during_scan || *count >= PLUGIN_CRASH_LIMIT) {
            if limited {
                self.limited_blocks.insert(key.clone());
            } else {
                self.limited_blocks.remove(&key);
            }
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

    pub(super) fn record_activation_failure(
        &mut self,
        path: &Path,
        failure: &PluginActivationFailure,
    ) {
        if let Some(reason) = &failure.worker_crash {
            self.record_crash(path, reason, false, plugin_limits_on());
        }
    }

    /// The choice about limits changed: what failed with them may work now.
    pub(super) fn forget_limited_failures(&mut self) {
        self.limited_crash_counts.clear();
        for key in std::mem::take(&mut self.limited_blocks) {
            self.blocked.remove(&key);
            self.scan_errors.remove(&key);
        }
    }

    fn reset_blocklist(&mut self) {
        self.blocked.clear();
        self.crash_counts.clear();
        self.limited_crash_counts.clear();
        self.limited_blocks.clear();
        self.rebuild_pending = true;
    }
}

impl Studio {
    /// Install a finished plug-in scan. Canonical identities are resolved
    /// here, once, so filtering a redraw never touches the filesystem.
    pub(super) fn install_plugin_scan(&mut self, paths: Vec<PathBuf>) {
        self.plugin_catalog.set_scan(paths, PluginManager::key);
        // The separate bundle's identity follows the same aliases as the
        // scan, from the home resolved at load, so a bundle installed later
        // in this run is still excluded.
        self.plugin_manager.separate_identity = self
            .plugin_manager
            .home
            .clone()
            .map(|home| home.join(".clap").join("Autonatural.clap"))
            .map(|installed| {
                self.plugin_catalog
                    .known_identity(&installed)
                    .cloned()
                    .unwrap_or_else(|| PluginManager::key(&installed))
            });
    }

    /// Discovered bundles that appear in the Library and the plug-in
    /// pickers. Hidden bundles stay in the catalog for the manager and for
    /// projects that already use them.
    pub(super) fn visible_plugin_paths(&self) -> impl Iterator<Item = &PathBuf> {
        self.plugin_catalog.paths().iter().filter(|path| {
            self.plugin_manager
                .visible(self.plugin_catalog.identity(path))
        })
    }

    /// Every bundle the manager can act on: the installed scan, bundles a
    /// project references, and the blocklist's own entries. Visibility
    /// choices add no row by themselves, so an uninstalled bundle is never
    /// presented as installed.
    fn plugin_manager_bundles(&self) -> BTreeMap<PathBuf, PathBuf> {
        let mut bundles = BTreeMap::new();
        for path in self.plugin_catalog.paths() {
            bundles
                .entry(self.plugin_catalog.identity(path).to_owned())
                .or_insert_with(|| path.clone());
        }
        for path in self.project_plugin_bundles() {
            bundles
                .entry(PluginManager::key(path))
                .or_insert_with(|| path.clone());
        }
        for key in self
            .plugin_manager
            .disabled
            .iter()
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
    pub(super) fn refresh_trusted_plugin_folders(&mut self) {
        let roots = plugin_scan_roots(&self.settings.plugin_folders);
        self.plugin_manager
            .set_folders(roots.into_iter().map(|root| root.path));
    }

    /// Name the project's bundles that will stay off until the user allows them.
    pub(super) fn plugin_permission_notice(&self) -> Option<String> {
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
    pub(super) fn refuse_unallowed_plugin(&mut self, bundle: &Path) -> Option<String> {
        let reason = self.plugin_manager.blocked_reason(bundle)?.to_owned();
        if self.plugin_manager.needs_permission(bundle) {
            self.plugin_manager
                .refused
                .insert(PluginManager::key(bundle));
        }
        Some(reason)
    }

    fn allow_plugin_bundle(&mut self, path: &Path, allowed: bool) {
        if !self.plugin_graph_editable() {
            return;
        }
        self.plugin_manager.set_allowed(path, allowed);
        if let Err(error) = self
            .plugin_manager
            .save_allowed(self.settings.config_dir.as_deref())
        {
            self.error = Some(format!("save plug-in permissions: {error}"));
        }
        self.plugin_manager.rebuild_pending = true;
    }

    pub(super) fn save_plugin_policy(&mut self) {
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

    pub(super) fn report_plugin_worker_failures(&mut self) {
        let mut policy_changed = false;
        for runtime in self.live_plugin_runtimes.values_mut() {
            if !runtime.failure_reported
                && let Some(reason) = runtime.failure.get()
            {
                runtime.failure_reported = true;
                if self
                    .plugin_manager
                    .record_crash(&runtime.bundle, reason, false, runtime.limited)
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

    pub(super) fn update_plugin_manager(&mut self, ctx: &egui::Context) {
        self.report_plugin_worker_failures();
        if self.plugin_manager.rebuild_pending && self.plugin_graph_editable() {
            self.plugin_manager.rebuild_pending = false;
            self.restart_for_edit();
        }
        if !self.live_plugin_runtimes.is_empty() || self.plugin_catalog.scanning() {
            repaint::poll(ctx, Duration::from_millis(250));
        }
    }

    pub(super) fn plugin_graph_editable(&self) -> bool {
        !self.audio_take_present()
            && !self.midi_take_present()
            && self.session_performance.is_none()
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

    pub(super) fn reload_plugin_bundle(&mut self, path: &Path) {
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

    pub(super) fn plugin_manager_window(&mut self, ctx: &egui::Context) {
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
                self.plugin_limits_row(ui);
                ui.separator();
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
                        egui::ScrollArea::vertical()
                            .id_salt("plugin_manager_classes")
                            .max_height(160.0)
                            .show(ui, |ui| {
                                for class in classes {
                                    ui.label([class.name.as_str(), &class.vendor, &class.version].into_iter()
                                        .filter(|value| !value.is_empty()).collect::<Vec<_>>().join(" · "));
                                }
                            });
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
                        let can_inspect = unblocked && !self.plugin_catalog.scanning()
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
                                .help("ALLOW", "this bundle is outside your plug-in folders. a plug-in can reach your files, also with limits on, so allow it only if you trust where it came from.")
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
            self.plugin_catalog.select(path);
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
#[path = "studio_plugin_manager_tests.rs"]
mod plugin_manager_tests;
