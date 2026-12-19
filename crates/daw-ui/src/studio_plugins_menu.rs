// SPDX-License-Identifier: GPL-3.0-or-later
// Top-bar Plug-ins menu and direct plug-in insertion (maturity 6, items 2-3).
// Picking a plug-in in the Library (or the menu's picker) inspects it in the
// background and inserts it on the selected track: directly when one class
// fits, through a small class picker when several do. The offline render and
// the full plug-in tool now open in their own window from this menu.

/// Plug-in windows opened from the top-bar menu.
#[derive(Default)]
struct PluginWindows {
    /// Searchable "Insert plug-in on selected track" picker.
    picker: bool,
    picker_query: String,
    picker_rack: Option<PluginInsertTarget>,
    /// The former bottom-panel plug-in section: bundle, classes, offline
    /// render and the track's live insert.
    tools: bool,
    /// Track waiting for a background class inspection to finish.
    pending_insert: Option<PluginInsertTarget>,
    /// Track that needs the user to choose one of several fitting classes.
    class_choice: Option<PluginInsertTarget>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DeviceInsertPosition {
    Auto,
    /// An effect gap, optionally before a stable card ID. No anchor means end.
    Effect(Option<TrackEffectRef>),
}

impl DeviceInsertPosition {
    fn before(self) -> Option<TrackEffectRef> {
        match self {
            Self::Auto => None,
            Self::Effect(before) => before,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PluginInsertTarget {
    track_id: u64,
    position: DeviceInsertPosition,
    rack: Option<RackPluginPlacement>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct RackPluginPlacement {
    rack_uid: u64,
    chain_uid: u64,
    instrument: bool,
}

impl RackPluginPlacement {
    fn chain(self, track: &Track) -> Option<&RackChain> {
        track.racks.iter().find_map(|rack| rack.rack(self.rack_uid))?
            .chains.iter().find(|chain| chain.uid == self.chain_uid)
    }
}

impl PluginInsertTarget {
    const MISSING_TRACK: &'static str = "the target track no longer exists. choose another track.";

    fn unavailable(reason: &str) -> String {
        format!("plug-in unavailable: {reason}. open plug-ins > manager to recover.")
    }

    fn on_track(track_id: u64) -> Self {
        Self { track_id, position: DeviceInsertPosition::Auto, rack: None }
    }

    fn fits(self, track: &Track, class: &PluginClass) -> bool {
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
struct PluginScanRoot {
    path: PathBuf,
    extensions: &'static [&'static str],
    /// Added by the user in Settings > PLUG-INS.
    user: bool,
}

/// Every bundle extension: user folders may hold any format.
const PLUGIN_EXTENSIONS: [&str; 4] = ["clap", "vst3", "lv2", "so"];

/// The folders every plug-in scan searches: the standard CLAP/VST3/LV2/VST
/// folders, CLAP_PATH, then the user's own folders. The single list used by
/// the boot scan, Rescan and the scan report.
fn plugin_scan_roots(user_folders: &[PathBuf]) -> Vec<PluginScanRoot> {
    plugin_scan_roots_from(home_directory().as_deref(), std::env::var_os("CLAP_PATH"), user_folders)
}

fn plugin_scan_roots_from(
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
            roots.push(PluginScanRoot { path: home.join(format!(".{format_dir}")), extensions, user: false });
        }
        for path in [
            Path::new("/usr/lib").join(format_dir),
            Path::new("/usr/local/lib").join(format_dir),
        ] {
            roots.push(PluginScanRoot { path, extensions, user: false });
        }
    }
    if let Some(paths) = clap_path {
        roots.extend(
            std::env::split_paths(&paths)
                .filter(|p| !p.as_os_str().is_empty())
                .map(|path| PluginScanRoot { path, extensions: &["clap"], user: false }),
        );
    }
    for folder in user_folders {
        if !roots.iter().any(|root| root.path == *folder) {
            roots.push(PluginScanRoot { path: folder.clone(), extensions: &PLUGIN_EXTENSIONS, user: true });
        }
    }
    roots
}

/// Bundles found in `roots`, sorted and without duplicates.
fn scan_plugin_roots(roots: &[PluginScanRoot]) -> Vec<PathBuf> {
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

fn plugin_format(path: &Path) -> Option<&'static str> {
    if path.extension().is_some_and(|ext| ext == "so") {
        Some("VST2")
    } else {
        live_plugin_format(path)
    }
}

/// Library drags, gaps and the picker all use the same live worker formats.
/// VST2 has a separate offline render path.
fn live_plugin_format(path: &Path) -> Option<&'static str> {
    match path.extension().and_then(|ext| ext.to_str()) {
        Some("clap") => Some("CLAP"),
        Some("vst3") => Some("VST3"),
        Some("lv2") => Some("LV2"),
        _ => None,
    }
}

impl Studio {
    /// The top-bar Plug-ins menu, next to File, Edit and View.
    fn plugins_menu(&mut self, ui: &mut egui::Ui) {
        ui.menu_button(eg_toolbar_legend("PLUGINS"), |ui| { eg_menu_body(ui);
            if ui
                .button("rescan")
                .help("RESCAN", "look again for installed clap, vst3, vst2 and lv2 plug-ins.")
                .clicked()
            {
                self.refresh_library();
                ui.close();
            }
            if ui
                .add_enabled(
                    self.selected_track.is_some(),
                    egui::Button::new("insert on track…"),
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
            if ui
                .button("render clip through…")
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
                    egui::Button::new("show windows"),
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
            ui.separator();
            if ui
                .button("folders and scan report…")
                .help("SCAN REPORT", "opens settings > PLUG-INS: where rusty looks for plug-ins, your own folders, and what it found.")
                .clicked()
            {
                self.open_settings(SettingsSection::Plugins);
                ui.close();
            }
            if ui.button("manager…")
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
    fn request_plugin_insert(&mut self, path: PathBuf) {
        self.request_plugin_insert_at(path, DeviceInsertPosition::Auto);
    }

    // Recording can start while an inspection or the class picker is open.
    fn plugin_insert_blocked(&mut self) -> bool {
        if self.plugin_graph_editable() {
            return false;
        }
        self.status = "finish the take before changing plug-ins".into();
        true
    }

    fn request_plugin_insert_at(&mut self, path: PathBuf, position: DeviceInsertPosition) {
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
        self.request_plugin_at(path, PluginInsertTarget { position, ..PluginInsertTarget::on_track(track_id) });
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
        let already_inspected = self.plugin_selected.as_ref() == Some(&path)
            && self.plugin_scan_job.is_none()
            && !self.plugin_classes.is_empty();
        if already_inspected {
            self.finish_pending_plugin_insert();
        } else {
            self.plugin_selected = Some(path);
            self.status = "inspecting plug-in…".into();
            self.inspect_plugin_bundle();
        }
    }

    /// Called when a class inspection finishes. Use the original track and
    /// optional card anchor, even if the user has selected a different track.
    fn finish_pending_plugin_insert(&mut self) {
        let Some(target) = self.plugin_windows.pending_insert.take() else { return };
        if self.plugin_insert_blocked() {
            return;
        }
        let Some(track) = self.project.tracks.iter().find(|track| track.id == target.track_id) else {
            self.status = PluginInsertTarget::MISSING_TRACK.into();
            return;
        };
        let Some(bundle) = self.plugin_selected.clone() else { return };
        let fits: Vec<_> = self.plugin_classes.iter().filter(|class| target.fits(track, class)).cloned().collect();
        match fits.as_slice() {
            [] => self.status = "this plug-in has no compatible class for this chain position".into(),
            [class] => self.insert_plugin_class(target, bundle, class),
            _ => {
                self.plugin_windows.class_choice = Some(target);
                self.status = "choose which part of the plug-in to insert".into();
            }
        }
    }

    fn insert_plugin_class(&mut self, target: PluginInsertTarget, bundle: PathBuf, class: &PluginClass) {
        if self.plugin_insert_blocked() {
            return;
        }
        if let Some(reason) = self.plugin_manager.blocked_reason(&bundle) {
            self.status = PluginInsertTarget::unavailable(reason);
            return;
        }
        let Some(track) = self.project.tracks.iter().find(|track| track.id == target.track_id) else {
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
                target.track_id, placement.rack_uid, placement.chain_uid, insert, placement.instrument,
            ) {
                Ok(_) => {
                    self.capture_live_plugin_state(target.track_id);
                    self.selected_class_id = Some(class.id.clone());
                    self.presets.current.remove(&PresetTarget::Rack { track: target.track_id, uid: placement.rack_uid }.key());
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
        let instrument = track.kind == TrackKind::Midi && class.supports_track(true)
            && target.position == DeviceInsertPosition::Auto;
        let replaced = instrument.then(|| track.live_instrument_index()).flatten();
        let before = target.position.before();
        let explicit = track.device_chain.is_some() || before.is_some()
            || (track.kind == TrackKind::Midi && !instrument && track.live_instrument_index().is_none());
        let mut chain = explicit.then(|| track.resolved_device_chain());
        if let Some(before) = before
            && !chain.as_ref().is_some_and(|chain| chain.effects.contains(&before))
        {
            self.status = "the target card moved out of this chain during inspection".into();
            return;
        }
        self.capture_live_plugin_states(Some(target.track_id));
        self.selected_class_id = Some(class.id.clone());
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
        let Some(track) = self.project.track_mut(target.track_id) else { return };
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
        self.live_plugin_errors.retain(|(track, _), _| *track != target.track_id);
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
    fn plugin_windows_ui(&mut self, ctx: &egui::Context) {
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
                    let target = rack_target.map(|target| target.track_id).or(self.selected_track)
                        .and_then(|id| self.project.tracks.iter().find(|track| track.id == id))
                        .map_or_else(|| "no track selected".into(), |track| {
                            rack_target.and_then(|target| target.rack)
                                .and_then(|placement| placement.chain(track))
                                .map_or_else(|| track.name.clone(), |chain| format!("{} / {}", track.name, chain.name))
                        });
                    ui.label(target);
                    ui.add(
                        egui::TextEdit::singleline(&mut self.plugin_windows.picker_query).text_color(EG_BONE)
                            .hint_text("search plug-ins")
                            .desired_width(f32::INFINITY),
                    )
                    .request_focus();
                    let query = self.plugin_windows.picker_query.trim().to_lowercase();
                    egui::ScrollArea::vertical().max_height(300.0).show(ui, |ui| {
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
            let Some(track) = self.project.tracks.iter().find(|track| track.id == target.track_id) else {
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
                    for class in self.plugin_classes.iter().filter(|class| target.fits(track, class)) {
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
            if let Some(class) = chosen
                && let Some(bundle) = self.plugin_selected.clone()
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
mod plugins_menu_tests {
    use super::*;

    fn studio_with_tracks() -> (Studio, u64, u64) {
        let ctx = eg_test_context();
        let creation = eframe::CreationContext::_new_kittest(ctx);
        let mut studio = Studio::new(&creation, None);
        studio.project.tracks.clear();
        studio.add_audio_track();
        let audio = studio.selected_track.unwrap();
        studio.add_midi_track();
        let midi = studio.selected_track.unwrap();
        (studio, audio, midi)
    }

    fn class(id: &str, instrument: bool) -> PluginClass {
        PluginClass {
            id: id.into(),
            name: format!("{id} name"),
            vendor: "Vendor".into(),
            version: "1.0".into(),
            category: if instrument { "instrument" } else { "audio-effect" }.into(),
        }
    }

    fn start_session_capture(studio: &mut Studio) {
        studio.view = View::Session;
        studio.playback_view = View::Session;
        let (control, _) = daw_engine::create_engine(studio.compiled_graph().unwrap());
        studio.playing = true;
        studio.dirty = false;
        studio.session_performance = Some(SessionPerformanceCapture {
            ticket: 1,
            telemetry: Arc::clone(control.telemetry()),
            graph_swaps: 0,
            awaiting_fresh_graph: false,
            interrupted_end: None,
            tracks: Vec::new(),
            mix: None,
            ending: false,
            return_to_arrangement: false,
            failure: None,
        });
    }

    fn assert_capture_unchanged(studio: &Studio, before: &[u8]) {
        assert!(studio.project.tracks[0].live_inserts.is_empty(),
            "insert committed during capture, restart error: {:?}", studio.error);
        assert_eq!(daw_core::project_to_json(&studio.project, false).unwrap(), before);
        assert!(!studio.dirty && studio.error.is_none());
        assert!(studio.playing && studio.session_performance.is_some());
        assert!(studio.plugin_windows.pending_insert.is_none() && studio.plugin_windows.class_choice.is_none());
        assert!(studio.status.contains("finish the take"), "{}", studio.status);
    }

    #[test]
    fn end_gap_only_offers_effect_classes_on_a_midi_track() {
        let mut studio = Studio::with_sample_rate(48_000);
        let mut track = Track::new(1, "MIDI", TrackKind::Midi);
        track.instrument = Some(BuiltinInstrument::new(daw_core::SYN1_BANK, "Init"));
        studio.project.tracks = vec![track];
        studio.selected_track = Some(1);
        let bundle = PathBuf::from("mixed.clap");
        studio.plugin_selected = Some(bundle.clone());
        studio.plugin_classes = [
            "format=clap\tid=synth\tname=Synth\tfeatures=instrument",
            "format=clap\tid=fx\tname=FX\tfeatures=audio-effect",
        ].into_iter().map(|class| PluginClass::parse(class).unwrap()).collect();
        studio.apply_library_drop_at(Some(1), LibraryItem::Plugin(bundle), DeviceInsertPosition::Effect(None));
        let track = &studio.project.tracks[0];
        assert!(studio.plugin_windows.class_choice.is_none());
        assert_eq!(track.live_instrument_index(), None);
        assert_eq!(track.live_inserts[0].class_id, "fx");
        assert_eq!(channel_cards(track), [ChannelCard::Instrument, ChannelCard::Plugin(0)]);
    }

    #[test]
    fn lv2_capture_rejects_direct_library_drop_before_mutation() {
        let (mut studio, audio, midi) = studio_with_tracks();
        let bundle = PathBuf::from("balance.lv2");
        studio.plugin_selected = Some(bundle.clone());
        studio.plugin_classes = vec![class("balance", false)];
        start_session_capture(&mut studio);
        let before = daw_core::project_to_json(&studio.project, false).unwrap();
        studio.apply_library_drop(Some(audio), LibraryItem::Plugin(bundle));
        assert_capture_unchanged(&studio, &before);
        assert_eq!(studio.selected_track, Some(midi));
    }

    #[test]
    fn lv2_capture_rejects_deferred_inspection_before_mutation() {
        let (mut studio, audio, _) = studio_with_tracks();
        let bundle = PathBuf::from("balance.lv2");
        let (sender, receiver) = mpsc::channel();
        studio.plugin_scan_job = Some((bundle.clone(), receiver));
        studio.apply_library_drop(Some(audio), LibraryItem::Plugin(bundle));
        assert!(studio.plugin_windows.pending_insert.is_some());
        start_session_capture(&mut studio);
        let before = daw_core::project_to_json(&studio.project, false).unwrap();
        sender.send(Ok(vec![class("balance", false)])).unwrap();
        studio.poll_plugin_scan();
        assert_capture_unchanged(&studio, &before);
        studio.session_performance = None;
        studio.playing = false;
        studio.finish_pending_plugin_insert();
        assert!(studio.project.tracks[0].live_inserts.is_empty());
        studio.request_plugin_insert("balance.lv2".into());
        assert_eq!(studio.project.tracks[0].live_inserts.len(), 1);
    }

    #[test]
    fn lv2_capture_blocks_picker_requests_and_deferred_class_choices() {
        let (mut studio, audio, _) = studio_with_tracks();
        let bundle = PathBuf::from("suite.lv2");
        let (sender, receiver) = mpsc::channel();
        studio.plugin_scan_job = Some((bundle.clone(), receiver));
        studio.apply_library_drop(Some(audio), LibraryItem::Plugin(bundle.clone()));
        start_session_capture(&mut studio);
        let before = daw_core::project_to_json(&studio.project, false).unwrap();
        sender.send(Ok(vec![class("one", false), class("two", false)])).unwrap();
        studio.poll_plugin_scan();
        assert_capture_unchanged(&studio, &before);
        studio.request_plugin_insert(bundle);
        assert_capture_unchanged(&studio, &before);
    }

    #[test]
    fn lv2_capture_rejects_class_confirmation_after_record_starts() {
        let (mut studio, audio, _) = studio_with_tracks();
        let bundle = PathBuf::from("suite.lv2");
        studio.plugin_selected = Some(bundle.clone());
        studio.plugin_classes = vec![class("one", false), class("two", false)];
        studio.apply_library_drop(Some(audio), LibraryItem::Plugin(bundle.clone()));
        let target = studio.plugin_windows.class_choice.take().unwrap();
        start_session_capture(&mut studio);
        let before = daw_core::project_to_json(&studio.project, false).unwrap();
        studio.insert_plugin_class(target, bundle, &class("two", false));
        assert_capture_unchanged(&studio, &before);
    }

    #[test]
    fn lv2_queued_disabled_bundle_reports_recovery_and_allows_retry() {
        let (mut studio, audio, _) = studio_with_tracks();
        let bundle = PathBuf::from("balance.lv2");
        let (sender, receiver) = mpsc::channel();
        studio.plugin_scan_job = Some(("earlier.clap".into(), receiver));
        studio.apply_library_drop(Some(audio), LibraryItem::Plugin(bundle.clone()));
        assert!(studio.plugin_windows.pending_insert.is_some());
        studio.plugin_manager.disabled.insert(bundle.clone());
        sender.send(Ok(vec![class("earlier", false)])).unwrap();
        studio.poll_plugin_scan();
        assert!(studio.plugin_windows.pending_insert.is_none() && studio.plugin_scan_job.is_none());
        assert!(studio.project.tracks[0].live_inserts.is_empty());
        assert_eq!(studio.plugin_scan_error.as_deref(), Some("disabled in plug-in manager"));
        assert!(studio.status.contains("disabled") && studio.status.contains("recover"), "{}", studio.status);
        studio.plugin_manager.disabled.remove(&bundle);
        let (sender, receiver) = mpsc::channel();
        studio.plugin_scan_job = Some((bundle.clone(), receiver));
        studio.request_plugin_insert(bundle);
        sender.send(Ok(vec![class("balance", false)])).unwrap();
        studio.poll_plugin_scan();
        assert_eq!(studio.project.tracks[0].live_inserts.len(), 1);
    }

    #[test]
    fn lv2_project_install_dismisses_picker_even_with_matching_rack_ids() {
        let (mut studio, audio, _) = studio_with_tracks();
        let rack_uid = studio.project.insert_rack_preset(audio, &DeviceRack {
            uid: 10, kind: RackKind::Audio, selector: 0,
            chains: vec![RackChain::new(11)], macros: Default::default(),
        }).unwrap();
        let chain = studio.project.tracks[0].racks[0].chains[0].uid;
        studio.apply_rack_edit(audio, rack_uid, RackEdit::ChoosePlugin { chain, instrument: false }).unwrap();
        let target = studio.plugin_windows.picker_rack.unwrap();
        assert!(studio.plugin_windows.picker);
        let copy = studio.project.clone();
        studio.install_project("copy.rusty".into(), copy, HashMap::new(), Vec::new());
        assert!(target.rack.unwrap().chain(&studio.project.tracks[0]).is_some());
        assert!(!studio.plugin_windows.picker && studio.plugin_windows.picker_rack.is_none());
    }

    #[test]
    fn ordinary_lv2_library_drop_inserts_one_effect_card() {
        let (mut studio, audio, _) = studio_with_tracks();
        let bundle = PathBuf::from("balance.lv2");
        studio.plugin_selected = Some(bundle.clone());
        studio.plugin_classes = vec![class("balance", false), class("synth", true)];
        studio.apply_library_drop(Some(audio), LibraryItem::Plugin(bundle));
        let track = &studio.project.tracks[0];
        assert_eq!(
            channel_cards(track),
            [ChannelCard::Input, ChannelCard::Plugin(0)],
            "{}", studio.status
        );
        assert_eq!(track.live_inserts[0].class_id, "balance");
        assert_eq!(studio.detail, Detail::Channel);
    }

    #[test]
    fn lv2_inspection_keeps_the_drop_track_and_gap_and_consumes_one_request() {
        let (mut studio, audio, midi) = studio_with_tracks();
        let eq = BuiltinEffect::new(BuiltinEffectKind::Eq3);
        let before = TrackEffectRef::Builtin(eq.uid);
        studio.project.track_mut(audio).unwrap().effects.push(eq);
        let bundle = PathBuf::from("balance.lv2");
        let (sender, receiver) = mpsc::channel();
        studio.plugin_scan_job = Some((bundle.clone(), receiver));
        studio.apply_library_drop_at(Some(audio), LibraryItem::Plugin(bundle), DeviceInsertPosition::Effect(Some(before)));
        studio.selected_track = Some(midi);
        sender.send(Ok(vec![class("balance", false)])).unwrap();
        studio.poll_plugin_scan();
        studio.finish_pending_plugin_insert();
        let track = &studio.project.tracks[0];
        assert_eq!(channel_cards(track), [ChannelCard::Input, ChannelCard::Plugin(0), ChannelCard::Effect(0)]);
        assert_eq!(studio.selected_track, Some(midi));
        assert!(studio.project.tracks[1].live_inserts.is_empty());
    }

    #[test]
    fn lv2_inspection_reports_deleted_target_and_failed_scan_without_redirecting() {
        let (mut studio, audio, midi) = studio_with_tracks();
        let bundle = PathBuf::from("suite.lv2");
        let (sender, receiver) = mpsc::channel();
        studio.plugin_scan_job = Some((bundle.clone(), receiver));
        studio.apply_library_drop(Some(audio), LibraryItem::Plugin(bundle.clone()));
        studio.project.tracks.retain(|t| t.id != audio);
        studio.selected_track = Some(midi);
        sender.send(Ok(vec![class("effect", false)])).unwrap();
        studio.poll_plugin_scan();
        assert!(studio.status.contains("track no longer exists"));
        assert!(studio.plugin_windows.pending_insert.is_none());

        let (sender, receiver) = mpsc::channel();
        studio.plugin_scan_job = Some((bundle.clone(), receiver));
        studio.request_plugin_insert(bundle.clone());
        sender.send(Err(PluginScanFailure::error("broken fixture"))).unwrap();
        studio.poll_plugin_scan();
        assert!(studio.status.contains("broken fixture"));
        assert!(studio.plugin_windows.pending_insert.is_none());
        assert!(studio.plugin_windows.class_choice.is_none());
        assert!(studio.project.tracks[0].live_inserts.is_empty());

        let (sender, receiver) = mpsc::channel();
        studio.plugin_scan_job = Some((bundle.clone(), receiver));
        studio.request_plugin_insert(bundle);
        sender.send(Ok(vec![class("one", false), class("two", false)])).unwrap();
        studio.poll_plugin_scan();
        assert_eq!(studio.plugin_windows.class_choice, Some(PluginInsertTarget::on_track(midi)));
        assert!(studio.project.tracks[0].live_inserts.is_empty());
    }

    #[test]
    fn lv2_class_choice_rechecks_anchor_and_bundle_policy() {
        let (mut studio, audio, _) = studio_with_tracks();
        let eq = BuiltinEffect::new(BuiltinEffectKind::Eq3);
        let before = TrackEffectRef::Builtin(eq.uid);
        studio.project.track_mut(audio).unwrap().effects.push(eq);
        let bundle = PathBuf::from("suite.lv2");
        studio.plugin_selected = Some(bundle.clone());
        studio.plugin_classes = vec![class("one", false), class("two", false)];
        studio.apply_library_drop_at(Some(audio), LibraryItem::Plugin(bundle.clone()), DeviceInsertPosition::Effect(Some(before)));
        let target = studio.plugin_windows.class_choice.take().unwrap();
        studio.project.track_mut(audio).unwrap().effects.clear();
        studio.insert_plugin_class(target, bundle.clone(), &class("two", false));
        assert!(studio.status.contains("target card"));
        studio.plugin_manager.disabled.insert(bundle.clone());
        studio.request_plugin_insert(bundle);
        assert!(studio.status.contains("disabled"));
        assert!(studio.project.tracks[0].live_inserts.is_empty());
    }

    #[test]
    fn a_single_fitting_class_is_inserted_directly() {
        let (mut studio, audio, _) = studio_with_tracks();
        studio.selected_track = Some(audio);
        let bundle = PathBuf::from("/usr/lib/clap/Comp.clap");
        studio.plugin_selected = Some(bundle.clone());
        studio.plugin_classes = vec![class("org.comp", false), class("org.synth", true)];
        studio.request_plugin_insert(bundle.clone());
        let insert = studio.project.tracks.iter().find(|t| t.id == audio).unwrap()
            .live_clap().cloned().expect("inserted in one click");
        assert_eq!(insert.bundle, bundle);
        assert_eq!(insert.class_id, "org.comp");
        assert!(studio.plugin_windows.class_choice.is_none());
    }

    #[test]
    fn audio_tracks_chain_plugins_in_order_and_midi_tracks_keep_one_instrument() {
        let (mut studio, audio, midi) = studio_with_tracks();
        for (name, class_id) in [("A", "org.a"), ("B", "org.b")] {
            studio.insert_plugin_class(
                PluginInsertTarget::on_track(audio),
                PathBuf::from(format!("/usr/lib/clap/{name}.clap")),
                &class(class_id, false),
            );
        }
        let ids: Vec<_> = studio.project.tracks.iter().find(|t| t.id == audio).unwrap()
            .live_inserts.iter().map(|i| i.class_id.clone()).collect();
        assert_eq!(ids, ["org.a", "org.b"]);
        for class_id in ["org.s1", "org.s2"] {
            studio.insert_plugin_class(PluginInsertTarget::on_track(midi), PathBuf::from("/usr/lib/clap/S.clap"), &class(class_id, true));
        }
        let synth = studio.project.tracks.iter().find(|t| t.id == midi).unwrap();
        assert_eq!(synth.live_inserts.len(), 1, "a second instrument replaces the first");
        assert_eq!(synth.live_inserts[0].class_id, "org.s2");
    }

    #[test]
    fn several_fitting_classes_ask_which_one() {
        let (mut studio, _, midi) = studio_with_tracks();
        studio.selected_track = Some(midi);
        let bundle = PathBuf::from("/usr/lib/clap/Suite.clap");
        studio.plugin_selected = Some(bundle.clone());
        studio.plugin_classes = vec![class("org.a", true), class("org.b", true)];
        studio.request_plugin_insert(bundle);
        assert_eq!(studio.plugin_windows.class_choice, Some(PluginInsertTarget::on_track(midi)));
        assert!(studio.project.tracks.iter().find(|t| t.id == midi).unwrap().live_inserts.is_empty());
    }

    #[test]
    fn inspection_result_completes_a_pending_insert() {
        let (mut studio, audio, _) = studio_with_tracks();
        studio.selected_track = Some(audio);
        let bundle = PathBuf::from("/usr/lib/clap/Delay.clap");
        let (sender, receiver) = mpsc::channel();
        studio.plugin_selected = Some(bundle.clone());
        studio.plugin_scan_job = Some((bundle.clone(), receiver));
        studio.plugin_windows.pending_insert = Some(PluginInsertTarget::on_track(audio));
        sender.send(Ok(vec![class("org.delay", false)])).unwrap();
        studio.poll_plugin_scan();
        let insert = studio.project.tracks.iter().find(|t| t.id == audio).unwrap()
            .live_clap().cloned().expect("inserted once inspection finished");
        assert_eq!(insert.class_id, "org.delay");
    }
}
