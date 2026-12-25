// SPDX-License-Identifier: GPL-3.0-or-later
// The two ways to change the open project.
// Undo sees either kind, because it compares snapshots of the project.

use super::*;

impl Studio {
    /// Change the project for the user: the song is now unsaved. Check first
    /// that there is something to change.
    pub(super) fn edit_project<T>(&mut self, change: impl FnOnce(&mut Project) -> T) -> T {
        let result = change(&mut self.project);
        self.dirty = true;
        result
    }

    /// Change the project without marking it unsaved: housekeeping such as
    /// ordering, or a temporary swap.
    pub(super) fn maintain_project<T>(&mut self, change: impl FnOnce(&mut Project) -> T) -> T {
        change(&mut self.project)
    }
}

#[cfg(test)]
#[path = "studio_document_tests.rs"]
mod document_tests;
