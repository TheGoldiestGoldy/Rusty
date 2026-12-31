// SPDX-License-Identifier: GPL-3.0-or-later
// Top-bar Plug-ins menu and direct plug-in insertion (maturity 6, items 2-3).
// Picking a plug-in in the Library (or the menu's picker) inspects it in the
// background and inserts it on the selected track: directly when one class
// fits, through a small class picker when several do. The offline render and
// the full plug-in tool now open in their own window from this menu.

use super::*;

/// Plug-in windows opened from the top-bar menu.
#[derive(Default)]
pub(super) struct PluginWindows {
    /// Searchable "Insert plug-in on selected track" picker.
    pub(super) picker: bool,
    picker_query: String,
    pub(super) picker_rack: Option<PluginInsertTarget>,
    /// The former bottom-panel plug-in section: bundle, classes, offline
    /// render and the track's live insert.
    pub(super) tools: bool,
    /// Track waiting for a background class inspection to finish.
    pub(super) pending_insert: Option<PluginInsertTarget>,
    /// Track that needs the user to choose one of several fitting classes.
    pub(super) class_choice: Option<PluginInsertTarget>,
    class_query: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum DeviceInsertPosition {
    Auto,
    /// An effect gap, optionally before a stable card ID. No anchor means end.
    Effect(Option<TrackEffectRef>),
}

impl DeviceInsertPosition {
    pub(super) fn before(self) -> Option<TrackEffectRef> {
        match self {
            Self::Auto => None,
            Self::Effect(before) => before,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct PluginInsertTarget {
    pub(super) track_id: u64,
    pub(super) position: DeviceInsertPosition,
    pub(super) rack: Option<RackPluginPlacement>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct RackPluginPlacement {
    pub(super) rack_uid: u64,
    pub(super) chain_uid: u64,
    pub(super) instrument: bool,
}

impl RackPluginPlacement {
    pub(super) fn chain(self, track: &Track) -> Option<&RackChain> {
        track
            .racks
            .iter()
            .find_map(|rack| rack.rack(self.rack_uid))?
            .chains
            .iter()
            .find(|chain| chain.uid == self.chain_uid)
    }
}

impl PluginInsertTarget {
    const MISSING_TRACK: &'static str = "the target track no longer exists. choose another track.";

    pub(super) fn unavailable(reason: &str) -> String {
        format!("plug-in unavailable: {reason}. open plug-ins > manager to recover.")
    }

    pub(super) fn on_track(track_id: u64) -> Self {
        Self {
            track_id,
            position: DeviceInsertPosition::Auto,
            rack: None,
        }
    }

    pub(super) fn fits(self, track: &Track, class: &PluginClass) -> bool {
        if let Some(placement) = self.rack {
            return placement.chain(track).is_some_and(|chain| {
                (!placement.instrument || matches!(chain.instrument, Some(RackInstrument::Sine)))
                    && class.supports_track(placement.instrument)
            });
        }
        if track.kind != TrackKind::Midi || self.position != DeviceInsertPosition::Auto {
            return class.supports_track(false);
        }
        class.supports_track(true) || class.explicit_effect()
    }
}

/// One folder the plug-in scan searches, with the bundle extensions it
/// looks for there.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct PluginScanRoot {
    pub(super) path: PathBuf,
    pub(super) extensions: &'static [&'static str],
    /// Added by the user in Settings > PLUG-INS.
    pub(super) user: bool,
}

/// Every bundle extension: user folders may hold any format.
pub(super) const PLUGIN_EXTENSIONS: [&str; 4] = ["clap", "vst3", "lv2", "so"];

/// The folders every plug-in scan searches: the standard CLAP/VST3/LV2/VST
/// folders, CLAP_PATH, then the user's own folders. The single list used by
/// the boot scan, Rescan and the scan report.
pub(super) fn plugin_scan_roots(user_folders: &[PathBuf]) -> Vec<PluginScanRoot> {
    plugin_scan_roots_from(
        home_directory().as_deref(),
        std::env::var_os("CLAP_PATH"),
        user_folders,
    )
}

pub(super) fn plugin_scan_roots_from(
    home: Option<&Path>,
    clap_path: Option<std::ffi::OsString>,
    user_folders: &[PathBuf],
) -> Vec<PluginScanRoot> {
    let mut roots = Vec::new();
    for (format_dir, extensions) in [
        ("clap", &["clap"][..]),
        ("vst3", &["vst3"][..]),
        ("lv2", &["lv2"][..]),
        ("vst", &["so"][..]),
    ] {
        if let Some(home) = home {
            roots.push(PluginScanRoot {
                path: home.join(format!(".{format_dir}")),
                extensions,
                user: false,
            });
        }
        for path in [
            Path::new("/usr/lib").join(format_dir),
            Path::new("/usr/local/lib").join(format_dir),
        ] {
            roots.push(PluginScanRoot {
                path,
                extensions,
                user: false,
            });
        }
    }
    if let Some(paths) = clap_path {
        roots.extend(
            std::env::split_paths(&paths)
                .filter(|p| !p.as_os_str().is_empty())
                .map(|path| PluginScanRoot {
                    path,
                    extensions: &["clap"],
                    user: false,
                }),
        );
    }
    for folder in user_folders {
        if !roots.iter().any(|root| root.path == *folder) {
            roots.push(PluginScanRoot {
                path: folder.clone(),
                extensions: &PLUGIN_EXTENSIONS,
                user: true,
            });
        }
    }
    roots
}

/// Bundles found in `roots`, sorted and without duplicates.
pub(super) fn scan_plugin_roots(roots: &[PluginScanRoot]) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for root in roots {
        for extension in root.extensions {
            discover_plugin_bundles(&root.path, extension, &mut found);
        }
    }
    found.sort();
    found.dedup();
    found
}

pub(super) fn plugin_format(path: &Path) -> Option<&'static str> {
    if path.extension().is_some_and(|ext| ext == "so") {
        Some("VST2")
    } else {
        live_plugin_format(path)
    }
}

/// Library drags, gaps and the picker all use the same live worker formats.
/// VST2 has a separate offline render path.
pub(super) fn live_plugin_format(path: &Path) -> Option<&'static str> {
    match path.extension().and_then(|ext| ext.to_str()) {
        Some("clap") => Some("CLAP"),
        Some("vst3") => Some("VST3"),
        Some("lv2") => Some("LV2"),
        _ => None,
    }
}

impl Studio {
    /// The top-bar Plug-ins menu, next to File, Edit and View.
    pub(super) fn plugins_menu(&mut self, ui: &mut egui::Ui) {
        ui.menu_button(eg_toolbar_legend("PLUGINS"), |ui| {
            eg_menu_rows(ui);
            if ui.add(EgMenuItem::new("rescan"))
                .help("RESCAN", "look again for installed clap, vst3, vst2 and lv2 plug-ins.")
                .clicked()
            {
                self.refresh_library();
                ui.close();
            }
            if ui
                .add_enabled(
                    self.selected_track.is_some(),
                    EgMenuItem::new("insert on track…"),
                )
                .help(
                    "INSERT PLUG-IN",
                    "search your plug-ins and put one on the selected track. or drag it from the library.",
                )
                .on_disabled_hover_text("select a track first.")
                .clicked()
            {
                self.plugin_windows.picker = true;
                self.plugin_windows.picker_rack = None;
                ui.close();
            }
            if ui.add(EgMenuItem::new("render clip through…"))
                .help(
                    "RENDER",
                    "process the selected clip offline in an isolated worker and keep the result as a new audio track.",
                )
                .clicked()
            {
                self.plugin_windows.tools = true;
                ui.close();
            }
            if ui
                .add_enabled(
                    self.selected_track.is_some(),
                    EgMenuItem::new("show windows"),
                )
                .help(
                    "PLUG-IN WINDOWS",
                    "open the plug-in's own window for every plug-in on the selected track.",
                )
                .on_disabled_hover_text("select a track first.")
                .clicked()
            {
                self.show_track_plugin_windows();
                ui.close();
            }
            eg_menu_rule(ui);
            if ui.add(EgMenuItem::new("folders and scan report…"))
                .help("SCAN REPORT", "opens settings > PLUG-INS: where rusty looks for plug-ins, your own folders, and what it found.")
                .clicked()
            {
                self.open_settings(SettingsSection::Plugins);
                ui.close();
            }
            if ui.add(EgMenuItem::new("manager…"))
                .help("PLUG-IN MANAGER", "inspect bundles, see worker failures and change bundle availability.")
                .clicked()
            {
                self.plugin_manager.open = true;
                ui.close();
            }
        })
        .response
        .help("PLUG-INS", "rescan, insert a plug-in, show plug-in windows, render through a plug-in, manage bundles, view scan report.");
    }

    /// Start inserting `path` on the selected track. Inspection runs in the
    /// background; the insert lands when it finishes.
    pub(super) fn request_plugin_insert(&mut self, path: PathBuf) {
        self.request_plugin_insert_at(path, DeviceInsertPosition::Auto);
    }

    // Recording can start while an inspection or the class picker is open.
    pub(super) fn plugin_insert_blocked(&mut self) -> bool {
        if self.plugin_graph_editable() {
            return false;
        }
        self.status = "finish the take before changing plug-ins".into();
        true
    }

    pub(super) fn request_plugin_insert_at(
        &mut self,
        path: PathBuf,
        position: DeviceInsertPosition,
    ) {
        if self.master_selected() {
            self.status =
                "the master takes built-in effects. put plug-ins on a return or group.".into();
            return;
        }
        let Some(track_id) = self.selected_track.filter(|id| {
            self.project.tracks.iter().any(|track| {
                track.id == *id
                    && matches!(
                        track.kind,
                        TrackKind::Audio | TrackKind::Group | TrackKind::Midi | TrackKind::Return
                    )
            })
        }) else {
            self.status = "select a track to put the plug-in on".into();
            return;
        };
        self.request_plugin_at(
            path,
            PluginInsertTarget {
                position,
                ..PluginInsertTarget::on_track(track_id)
            },
        );
    }

    fn request_plugin_at(&mut self, path: PathBuf, target: PluginInsertTarget) {
        if self.plugin_insert_blocked() {
            return;
        }
        if let Some(reason) = self.plugin_manager.blocked_reason(&path) {
            self.status = PluginInsertTarget::unavailable(reason);
            return;
        }
        if live_plugin_format(&path).is_none() {
            if target.rack.is_none() && plugin_format(&path) == Some("VST2") {
                // VST2 bundles only render offline: open that tool for it.
                self.select_plugin_bundle(path);
                self.plugin_windows.tools = true;
                self.status = "vst2 plug-ins render clips offline: choose a clip and render".into();
            } else {
                self.status = "this plug-in format cannot be loaded".into();
            }
            return;
        }
        self.plugin_manager.inspect_only = false;
        self.plugin_windows.pending_insert = Some(target);
        self.plugin_windows.class_choice = None;
        let already_inspected = self.plugin_catalog.selected() == Some(&path)
            && !self.plugin_catalog.scanning()
            && !self.plugin_catalog.classes().is_empty();
        if already_inspected {
            self.finish_pending_plugin_insert();
        } else {
            self.plugin_catalog.select(path);
            self.status = "inspecting plug-in…".into();
            self.inspect_plugin_bundle();
        }
    }

    /// Called when a class inspection finishes. Use the original track and
    /// optional card anchor, even if the user has selected a different track.
    pub(super) fn finish_pending_plugin_insert(&mut self) {
        let Some(target) = self.plugin_windows.pending_insert.take() else {
            return;
        };
        if self.plugin_insert_blocked() {
            return;
        }
        let Some(track) = self
            .project
            .tracks
            .iter()
            .find(|track| track.id == target.track_id)
        else {
            self.status = PluginInsertTarget::MISSING_TRACK.into();
            return;
        };
        let Some(bundle) = self.plugin_catalog.selected().cloned() else {
            return;
        };
        let fits: Vec<_> = self
            .plugin_catalog
            .classes()
            .iter()
            .filter(|class| target.fits(track, class))
            .cloned()
            .collect();
        match fits.as_slice() {
            [] => {
                self.status = "this plug-in has no compatible class for this chain position".into()
            }
            [class] => self.insert_plugin_class(target, bundle, class),
            _ => {
                self.plugin_windows.class_query.clear();
                self.plugin_windows.class_choice = Some(target);
                self.status = "choose which part of the plug-in to insert".into();
            }
        }
    }

    pub(super) fn insert_plugin_class(
        &mut self,
        target: PluginInsertTarget,
        bundle: PathBuf,
        class: &PluginClass,
    ) {
        if self.plugin_insert_blocked() {
            return;
        }
        if let Some(reason) = self.plugin_manager.blocked_reason(&bundle) {
            self.status = PluginInsertTarget::unavailable(reason);
            return;
        }
        let Some(track) = self
            .project
            .tracks
            .iter()
            .find(|track| track.id == target.track_id)
        else {
            self.status = PluginInsertTarget::MISSING_TRACK.into();
            return;
        };
        if self.view == View::Arrangement && track.frozen.is_some() {
            self.status = "unfreeze the track before changing arrangement devices".into();
            return;
        }
        if !target.fits(track, class) {
            self.status = "the target plug-in chain changed during inspection".into();
            return;
        }
        if let Some(placement) = target.rack {
            let insert = ClapLiveInsert {
                uid: 0,
                bundle,
                class_id: class.id.clone(),
                enabled: true,
                state: None,
                last_touched: None,
                sidechain: None,
            };
            match self.project.insert_rack_plugin(
                target.track_id,
                placement.rack_uid,
                placement.chain_uid,
                insert,
                placement.instrument,
            ) {
                Ok(_) => {
                    self.capture_live_plugin_state(target.track_id);
                    self.plugin_catalog.choose_class(class.id.clone());
                    self.presets.current.remove(
                        &PresetTarget::Rack {
                            track: target.track_id,
                            uid: placement.rack_uid,
                        }
                        .key(),
                    );
                    self.dirty = true;
                    self.fx_rebuild_pending = true;
                    self.detail = Detail::Channel;
                    self.status = format!("{} inserted in the rack", class.name);
                }
                Err(error) => self.error = Some(error.into()),
            }
            return;
        }
        if !track.racks.is_empty() {
            self.status = "add the plug-in from the rack branch".into();
            return;
        }
        let instrument = track.kind == TrackKind::Midi
            && class.supports_track(true)
            && target.position == DeviceInsertPosition::Auto;
        let replaced = instrument.then(|| track.live_instrument_index()).flatten();
        let before = target.position.before();
        let explicit = track.device_chain.is_some()
            || before.is_some()
            || (track.kind == TrackKind::Midi
                && !instrument
                && track.live_instrument_index().is_none());
        let mut chain = explicit.then(|| track.resolved_device_chain());
        if let Some(before) = before
            && !chain
                .as_ref()
                .is_some_and(|chain| chain.effects.contains(&before))
        {
            self.status = "the target card moved out of this chain during inspection".into();
            return;
        }
        self.capture_live_plugin_states(Some(target.track_id));
        self.plugin_catalog.choose_class(class.id.clone());
        let uid = daw_core::model::fresh_effect_uid();
        let insert = ClapLiveInsert {
            uid,
            bundle,
            class_id: class.id.clone(),
            enabled: true,
            state: None,
            last_touched: None,
            sidechain: None,
        };
        let Some(track) = self.project.track_mut(target.track_id) else {
            return;
        };
        if let Some(index) = replaced {
            track.live_inserts[index] = insert;
        } else {
            track.live_inserts.push(insert);
        }
        if let Some(chain) = &mut chain {
            if instrument {
                chain.instrument = Some(uid);
            } else {
                chain.insert_effect(TrackEffectRef::Plugin(uid), before);
            }
        }
        track.device_chain = chain;
        self.live_plugin_errors
            .retain(|(track, _), _| *track != target.track_id);
        self.dirty = true;
        self.detail = Detail::Channel;
        self.status = if replaced.is_some() {
            format!("{} replaced the track's instrument", class.name)
        } else {
            format!("{} inserted on the track", class.name)
        };
        self.restart_for_edit();
    }

    /// The plug-in windows opened from the top-bar menu and the Library.
    pub(super) fn plugin_windows_ui(&mut self, ctx: &egui::Context) {
        if self.plugin_windows.tools {
            let mut open = true;
            eg_window("plug-in tools")
                .id(egui::Id::new("plugin_tools_window"))
                .default_width(460.0)
                .open(&mut open)
                .show(ctx, |ui| {
                    help_region(ui, ui.max_rect(), "PLUG-INS");
                    self.plugin_device_ui(ui);
                });
            self.plugin_windows.tools &= open;
        }
        if self.plugin_windows.picker {
            let mut open = true;
            let mut chosen = None;
            eg_window("insert plug-in")
                .id(egui::Id::new("plugin_picker_window"))
                .default_width(360.0)
                .default_height(380.0)
                .open(&mut open)
                .show(ctx, |ui| {
                    let rack_target = self.plugin_windows.picker_rack;
                    let target = rack_target
                        .map(|target| target.track_id)
                        .or(self.selected_track)
                        .and_then(|id| self.project.tracks.iter().find(|track| track.id == id))
                        .map_or_else(
                            || "no track selected".into(),
                            |track| {
                                rack_target
                                    .and_then(|target| target.rack)
                                    .and_then(|placement| placement.chain(track))
                                    .map_or_else(
                                        || track.name.clone(),
                                        |chain| format!("{} / {}", track.name, chain.name),
                                    )
                            },
                        );
                    ui.label(target);
                    ui.add(
                        egui::TextEdit::singleline(&mut self.plugin_windows.picker_query)
                            .text_color(EG_BONE)
                            .hint_text("search plug-ins")
                            .desired_width(f32::INFINITY),
                    )
                    .request_focus();
                    let query = self.plugin_windows.picker_query.trim().to_lowercase();
                    egui::ScrollArea::vertical()
                        .max_height(300.0)
                        .show(ui, |ui| {
                            for path in self.visible_plugin_paths().filter(|path| {
                                live_plugin_format(path).is_some()
                                    && path
                                        .file_stem()
                                        .unwrap_or_default()
                                        .to_string_lossy()
                                        .to_lowercase()
                                        .contains(&query)
                            }) {
                                let label = format!(
                                    "{}  ·  {}",
                                    path.file_stem().unwrap_or_default().to_string_lossy(),
                                    plugin_format(path).unwrap_or_default()
                                );
                                if ui.selectable_label(false, label).clicked() {
                                    chosen = Some(path.clone());
                                }
                            }
                        });
                });
            if let Some(path) = chosen {
                if let Some(target) = self.plugin_windows.picker_rack {
                    self.request_plugin_at(path, target);
                } else {
                    self.request_plugin_insert(path);
                }
                open = false;
            }
            self.plugin_windows.picker &= open;
            if !open {
                self.plugin_windows.picker_rack = None;
            }
        }
        if let Some(target) = self.plugin_windows.class_choice {
            let mut open = true;
            let mut chosen = None;
            let Some(track) = self
                .project
                .tracks
                .iter()
                .find(|track| track.id == target.track_id)
            else {
                self.plugin_windows.class_choice = None;
                self.status = PluginInsertTarget::MISSING_TRACK.into();
                return;
            };
            eg_window("choose plug-in class")
                .id(egui::Id::new("plugin_class_window"))
                .collapsible(false)
                .resizable(false)
                .open(&mut open)
                .show(ctx, |ui| {
                    ui.label("this plug-in has several parts. which one goes on the track?");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.plugin_windows.class_query)
                            .text_color(EG_BONE)
                            .hint_text("search parts")
                            .desired_width(f32::INFINITY),
                    )
                    .help("SEARCH", "type part of a name or kind to narrow the list.")
                    .request_focus();
                    let query = self.plugin_windows.class_query.trim().to_lowercase();
                    let mut matches = self
                        .plugin_catalog
                        .classes()
                        .iter()
                        .filter(|class| {
                            target.fits(track, class)
                                && (class.name.to_lowercase().contains(&query)
                                    || class.category.to_lowercase().contains(&query))
                        })
                        .peekable();
                    if matches.peek().is_none() {
                        ui.weak("no part matches. try a shorter search.");
                    }
                    // Seven rows, and a long name is cut short, never wrapped.
                    let row = ui.spacing().interact_size.y + ui.spacing().item_spacing.y;
                    egui::ScrollArea::vertical()
                        .max_height(7.0 * row)
                        .show(ui, |ui| {
                            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
                            for class in matches {
                                let detail = [class.vendor.as_str(), class.category.as_str()]
                                    .into_iter()
                                    .filter(|field| !field.is_empty())
                                    .collect::<Vec<_>>()
                                    .join(" · ");
                                if ui
                                    .selectable_label(false, &class.name)
                                    .help("CLASS", detail)
                                    .clicked()
                                {
                                    chosen = Some(class.clone());
                                }
                            }
                        });
                });
            if let Some(class) = chosen
                && let Some(bundle) = self.plugin_catalog.selected().cloned()
            {
                self.insert_plugin_class(target, bundle, &class);
                open = false;
            }
            if !open {
                self.plugin_windows.class_choice = None;
            }
        }
    }
}

#[cfg(test)]
#[path = "studio_plugins_menu_tests.rs"]
mod plugins_menu_tests;
