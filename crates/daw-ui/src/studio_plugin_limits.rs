// SPDX-License-Identifier: GPL-3.0-or-later
//! The user's choice to limit what plug-ins can reach. It belongs to this
//! computer and is read only from Rusty's own settings, so no project or preset
//! can change it. `daw_engine::plugin_sandbox` holds the limits themselves.

use super::*;
use daw_engine::plugin_sandbox;

const PLUGIN_LIMITS_PREF: &str = "plugin-limits";
const CANNOT_LIMIT: &str =
    "plug-in limits are on, but this system cannot apply them. see plug-ins > manager";

/// One value for the whole app: workers start on threads of their own, and
/// none of them may miss it.
static LIMITS_ON: AtomicBool = AtomicBool::new(false);

pub(super) fn plugin_limits_on() -> bool {
    LIMITS_ON.load(Ordering::Acquire)
}

/// Off when never chosen. Only "0" turns a saved choice off, so a damaged file
/// does not.
fn saved_plugin_limits(config_dir: Option<&Path>) -> bool {
    let Some(dir) = config_dir else { return false };
    match fs::read(dir.join(PLUGIN_LIMITS_PREF)) {
        Ok(text) => text.trim_ascii() != b"0",
        Err(error) => error.kind() != std::io::ErrorKind::NotFound,
    }
}

pub(super) fn load_plugin_limits(config_dir: Option<&Path>) {
    LIMITS_ON.store(saved_plugin_limits(config_dir), Ordering::Release);
}

/// Tell a plug-in worker whether to limit itself. Every command that starts
/// one goes through here. The caller reads the choice before it hands the start
/// to another thread, so a later change cannot reach a start made for this one.
pub(super) fn limit_plugin_worker(command: &mut Command, limited: bool) {
    if limited {
        command.env(plugin_sandbox::LIMITS_ENV, "1");
    } else {
        command.env_remove(plugin_sandbox::LIMITS_ENV);
    }
}

fn limits_supported() -> bool {
    static SUPPORTED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *SUPPORTED.get_or_init(plugin_sandbox::supported)
}

/// Why no plug-in may start, when limits are wanted but impossible.
pub(super) fn plugin_limits_problem() -> Option<&'static str> {
    limits_problem(plugin_limits_on(), limits_supported())
}

fn limits_problem(on: bool, supported: bool) -> Option<&'static str> {
    (on && !supported).then_some(CANNOT_LIMIT)
}

impl Studio {
    pub(super) fn set_plugin_limits(&mut self, on: bool) {
        if !self.plugin_graph_editable() || on == plugin_limits_on() {
            return;
        }
        if let Err(error) = self
            .settings
            .save(PLUGIN_LIMITS_PREF, if on { "1" } else { "0" })
        {
            self.error = Some(format!("plug-in limits not changed: {error}"));
            return;
        }
        // Running workers keep the limits they started with, so replace them.
        self.capture_live_plugin_states(None);
        LIMITS_ON.store(on, Ordering::Release);
        self.plugin_manager.forget_limited_failures();
        self.plugin_manager.rebuild_pending = true;
        self.status = if on {
            "plug-in limits on".into()
        } else {
            "plug-in limits off".into()
        };
    }

    pub(super) fn plugin_limits_row(&mut self, ui: &mut egui::Ui) {
        self.plugin_limits_controls(ui, limits_supported());
    }

    fn plugin_limits_controls(&mut self, ui: &mut egui::Ui, supported: bool) {
        let mut on = plugin_limits_on();
        // Without support it can still be turned off, never on.
        let usable = self.plugin_graph_editable() && (supported || on);
        if ui
            .add_enabled(usable, egui::Checkbox::new(&mut on, "limit plug-ins"))
            .help("LIMITS", "plug-ins cannot read common places for keys, passwords and browser data, change your projects and documents, or open ordinary tcp connections. this contains mistakes, not a hostile plug-in.")
            .changed()
        {
            self.set_plugin_limits(on);
        }
        if !supported {
            ui.colored_label(
                SUNSET,
                "this system cannot limit plug-ins. it needs linux 6.7 or newer with landlock turned on.",
            );
        } else if plugin_limits_on() {
            ui.weak("if a plug-in cannot activate, save or start, turn this off and set it up once. blocks made while limits were on are then cleared.");
        }
    }
}

#[cfg(test)]
#[path = "studio_plugin_limits_tests.rs"]
mod plugin_limits_tests;
