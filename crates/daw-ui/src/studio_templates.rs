// SPDX-License-Identifier: GPL-3.0-or-later
// The user's templates and the dialog that saves or opens one. None of this
// belongs to a project, so installing one leaves it alone.

use super::*;

pub(super) struct TemplateState {
    /// User template folder. None in unit tests.
    root: Option<PathBuf>,
    /// Known templates, refreshed when a dialog or Settings needs them.
    entries: Vec<TemplateEntry>,
    /// How many times the template folder was scanned (tests assert it).
    scans: usize,
    /// File → Save as Template / New from Template dialog.
    dialog: Option<TemplateUi>,
}

impl Default for TemplateState {
    fn default() -> Self {
        Self {
            root: default_templates_root(),
            entries: Vec::new(),
            scans: 0,
            dialog: None,
        }
    }
}

impl TemplateState {
    pub(super) fn root(&self) -> Option<&Path> {
        self.root.as_deref()
    }

    pub(super) fn entries(&self) -> &[TemplateEntry] {
        &self.entries
    }

    pub(super) fn by_slug(&self, slug: &str) -> Option<TemplateEntry> {
        self.entries
            .iter()
            .find(|entry| entry.slug == slug)
            .cloned()
    }

    pub(super) fn refresh(&mut self) {
        self.scans += 1;
        self.entries = self.root.as_deref().map(list_templates).unwrap_or_default();
    }

    pub(super) fn dialog_open(&self) -> bool {
        self.dialog.is_some()
    }

    /// The dialog as the last frame left it.
    pub(super) fn dialog(&self) -> Option<TemplateUi> {
        self.dialog.clone()
    }

    pub(super) fn keep_dialog(&mut self, dialog: TemplateUi) {
        self.dialog = Some(dialog);
    }

    pub(super) fn close_dialog(&mut self) {
        self.dialog = None;
    }

    pub(super) fn open_save(&mut self, project_name: &str) {
        self.dialog = Some(TemplateUi {
            mode: TemplateMode::Save,
            name: format!("{project_name} template"),
            entries: Vec::new(),
            selected: None,
            error: None,
        });
    }

    pub(super) fn open_new(&mut self) {
        self.refresh();
        self.dialog = Some(TemplateUi {
            mode: TemplateMode::New,
            name: String::new(),
            entries: self.entries.clone(),
            selected: None,
            error: None,
        });
    }
}

/// What tests outside this module set up or look at.
#[cfg(test)]
impl TemplateState {
    pub(super) fn set_root(&mut self, root: PathBuf) {
        self.root = Some(root);
    }
    pub(super) fn scans(&self) -> usize {
        self.scans
    }
}
