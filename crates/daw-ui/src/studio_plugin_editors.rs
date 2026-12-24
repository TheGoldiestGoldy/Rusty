// SPDX-License-Identifier: GPL-3.0-or-later
// Plug-in editor windows (launch 03A). The editor runs in the insert's
// isolated worker, in an X11 window that worker owns; Rusty only asks for it
// to open or close and hears back. Which editors are open is app-session
// state kept here, never in the project. A graph rebuild starts new workers:
// editors that were open open again on the new worker.

use super::*;

/// An editor Rusty wants open, and what it last saw of it.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct EditorWish {
    /// The worker the open command went to (see `LivePluginControl::worker_id`).
    pub(super) worker: Option<usize>,
    /// Whether that worker reported the window open.
    seen_open: bool,
}

impl Studio {
    /// `"<track> · <plug-in>"`.
    fn plugin_editor_title(&self, track_id: u64, index: usize) -> String {
        let Some(track) = self
            .project
            .tracks
            .iter()
            .find(|track| track.id == track_id)
        else {
            return "plug-in".into();
        };
        let plugin = track
            .live_inserts
            .get(index)
            .and_then(|insert| insert.bundle.file_stem())
            .map(|stem| stem.to_string_lossy().into_owned())
            .unwrap_or_else(|| "plug-in".into());
        format!("{} · {plugin}", track.name)
    }

    fn plugin_editor_wanted(&self, track_id: u64, index: usize) -> bool {
        self.project
            .tracks
            .iter()
            .find(|track| track.id == track_id)
            .and_then(|track| track.live_inserts.get(index))
            .is_some_and(|insert| {
                insert.uid != 0 && self.plugin_editors.contains_key(&(track_id, insert.uid))
            })
    }

    /// EDIT key / double-click: open the editor, or close it when open.
    pub(super) fn toggle_plugin_editor(&mut self, track_id: u64, index: usize) {
        self.project.ensure_insert_uids();
        let Some(uid) = self
            .project
            .tracks
            .iter()
            .find(|track| track.id == track_id)
            .and_then(|track| track.live_inserts.get(index))
            .map(|insert| insert.uid)
        else {
            return;
        };
        if self.plugin_editors.remove(&(track_id, uid)).is_some() {
            if let Some(control) = self.plugin_control(track_id, index) {
                control.close_editor();
            }
            return;
        }
        self.open_plugin_editor(track_id, index);
    }

    fn open_plugin_editor(&mut self, track_id: u64, index: usize) {
        self.project.ensure_insert_uids();
        let Some(insert) = self
            .project
            .tracks
            .iter()
            .find(|track| track.id == track_id)
            .and_then(|track| track.live_inserts.get(index))
        else {
            return;
        };
        if insert.bundle.extension().is_some_and(|ext| ext == "lv2") {
            // Rusty does not host LV2 plug-in windows (ui:X11UI needs a UI
            // library the app does not ship). The generic parameter card is the
            // editor; say so instead of pretending a window is opening.
            self.status = "this lv2 plug-in has no rusty window; use its parameter card".into();
            return;
        }
        let Some(uid) = Some(insert.uid) else {
            return;
        };
        self.plugin_editors
            .insert((track_id, uid), EditorWish::default());
        if self.plugin_control(track_id, index).is_none() && !self.playing {
            // The editor lives in the running plug-in: start the idle engine
            // the way a MIDI keyboard would.
            self.start_monitor_driver();
        }
        self.sync_plugin_editors();
    }

    /// Plug-ins menu: open every plug-in window of the selected track.
    pub(super) fn show_track_plugin_windows(&mut self) {
        let Some(track_id) = self.selected_track else {
            return;
        };
        let count = self
            .project
            .tracks
            .iter()
            .find(|track| track.id == track_id)
            .map_or(0, |track| track.live_inserts.len());
        let mut opened = 0;
        for index in 0..count {
            let enabled = self
                .project
                .tracks
                .iter()
                .find(|track| track.id == track_id)
                .and_then(|track| track.live_inserts.get(index))
                .is_some_and(|insert| insert.enabled);
            if enabled && !self.plugin_editor_wanted(track_id, index) {
                self.open_plugin_editor(track_id, index);
                opened += 1;
            }
        }
        self.status = match (count, opened) {
            (0, _) => "this track has no plug-ins".into(),
            (_, 0) => "plug-in windows are already open".into(),
            (_, n) => format!("opening {n} plug-in window(s)"),
        };
    }

    /// Each frame: send open commands to new workers, and forget editors the
    /// user closed in their own title bar.
    pub(super) fn sync_plugin_editors(&mut self) {
        if self.plugin_editors.is_empty() {
            return;
        }
        let keys: Vec<(u64, u64)> = self.plugin_editors.keys().copied().collect();
        let mut forget = Vec::new();
        let mut failed = None;
        for (track_id, uid) in keys {
            let index = self
                .project
                .tracks
                .iter()
                .find(|track| track.id == track_id)
                .and_then(|track| {
                    track
                        .live_inserts
                        .iter()
                        .position(|insert| insert.uid == uid && insert.enabled)
                });
            let Some(index) = index else {
                forget.push((track_id, uid));
                continue;
            };
            let Some(control) = self.plugin_control(track_id, index) else {
                continue;
            };
            let title = self.plugin_editor_title(track_id, index);
            let Some(wish) = self.plugin_editors.get_mut(&(track_id, uid)) else {
                continue;
            };
            if wish.worker != Some(control.worker_id()) {
                // A new worker (first open, or after a graph rebuild).
                control.open_editor(title);
                *wish = EditorWish {
                    worker: Some(control.worker_id()),
                    seen_open: false,
                };
                continue;
            }
            match control.editor_state() {
                EditorState::Open => wish.seen_open = true,
                EditorState::Closed if wish.seen_open && !control.editor_command_pending() => {
                    // Closed in its own title bar.
                    forget.push((track_id, uid));
                }
                EditorState::Failed => {
                    failed = control.editor_failure();
                    forget.push((track_id, uid));
                }
                EditorState::Closed | EditorState::Opening => {}
            }
        }
        for key in forget {
            self.plugin_editors.remove(&key);
        }
        if let Some(failure) = failed {
            self.status = failure.message().into();
        }
    }

    /// The card's editor row: EDIT, the window's state, and CRASHED + RELOAD
    /// when the worker died.
    pub(super) fn plugin_editor_row(
        &mut self,
        ui: &mut egui::Ui,
        track_id: u64,
        index: usize,
        enabled: bool,
    ) {
        if !enabled {
            return;
        }
        let crashed = self.driver.is_some() && self.plugin_worker_crashed(track_id, index);
        let wanted = self.plugin_editor_wanted(track_id, index);
        let state = self
            .plugin_control(track_id, index)
            .map(|control| (control.editor_state(), control.editor_failure()));
        ui.horizontal(|ui| {
            if crashed {
                ui.label(
                    egui::RichText::new("CRASHED")
                        .font(eg_mono(10.0))
                        .color(RECORDING_RED),
                )
                .help(
                    "CRASHED",
                    "the plug-in stopped working. its track plays on without it (dry audio or silence) until you reload.",
                );
                if eg_key(
                    ui,
                    ("plugin-reload", track_id, index),
                    Vec2::new(64.0, 22.0),
                    "RELOAD",
                    false,
                    EgKeyStyle::Toggle,
                )
                .help("RELOAD", "start the plug-in again with its last saved settings.")
                .clicked()
                {
                    self.reload_plugin_workers();
                }
                return;
            }
            if eg_key(
                ui,
                ("plugin-edit", track_id, index),
                Vec2::new(52.0, 22.0),
                "EDIT",
                wanted,
                EgKeyStyle::Toggle,
            )
            .help(
                "EDIT",
                "open or close the plug-in's own window. double-click the plug-in's name does the same.",
            )
            .clicked()
            {
                self.toggle_plugin_editor(track_id, index);
            }
            let text = match state {
                Some((EditorState::Open, _)) => "window open",
                Some((EditorState::Opening, _)) => "opening window…",
                Some((EditorState::Failed, Some(EditorFailure::NoEditor))) => "no editor window",
                Some((EditorState::Failed, _)) => "window failed to open",
                _ if wanted => "starting plug-in…",
                _ => "",
            };
            if !text.is_empty() {
                ui.label(egui::RichText::new(text).font(eg_mono(9.0)).color(EG_ASH));
            }
        });
        if wanted {
            ui.ctx().request_repaint_after(Duration::from_millis(100));
        }
    }

    /// Whether an enabled insert's worker started and then stopped.
    fn plugin_worker_crashed(&self, track_id: u64, index: usize) -> bool {
        let Some(key) = self.live_clap_controls.get(&(track_id, index)) else {
            return false;
        };
        self.live_plugin_runtimes
            .get(key)
            .is_some_and(|runtime| runtime.bridge.is_finished())
    }

    /// RELOAD: build the graph again, which starts fresh plug-in workers.
    fn reload_plugin_workers(&mut self) {
        if self.playing {
            self.restart_stream();
        } else {
            let _ = self.park_driver();
            self.start_monitor_driver();
        }
        self.status = "plug-in reloaded".into();
    }
}

#[cfg(test)]
#[path = "studio_plugin_editor_tests.rs"]
mod plugin_editor_tests;
