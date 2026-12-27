// SPDX-License-Identifier: GPL-3.0-or-later
// The SoundFont banks found on this computer and the ones read so far.
// A new project keeps all of it: it describes this computer, not the song.

use super::*;

/// The receiving end of one bank being parsed.
type LoadReceiver = std::sync::mpsc::Receiver<Result<SoundFontBank, String>>;

#[derive(Default)]
pub(super) struct SoundFontLibrary {
    banks: Vec<PathBuf>,
    /// Parsed banks by file name.
    loaded: HashMap<String, SoundFontBank>,
    loads: HashMap<String, LoadReceiver>,
    error: Option<String>,
    /// A search has finished and `banks` is its answer.
    ready: bool,
    boot_search: Option<BootCatalogJob>,
}

impl SoundFontLibrary {
    pub(super) fn ready(&self) -> bool {
        self.ready
    }

    /// Add the result of a search to the banks already known.
    pub(super) fn install(&mut self, banks: Vec<PathBuf>) {
        self.ready = true;
        self.banks.extend(banks);
        self.banks.sort();
        self.banks.dedup();
        if self.banks.is_empty() {
            self.error = Some(
                "No .sf2 SoundFont found. Drop an open-license bank into assets/soundfonts/ \
                 (see its README), then restart or press Rescan."
                    .into(),
            );
        } else {
            self.error = None;
        }
    }

    /// Forget the bank list before searching again. Parsed banks stay.
    pub(super) fn forget_banks(&mut self) {
        self.boot_search = None;
        self.ready = false;
        self.banks.clear();
    }

    pub(super) fn banks(&self) -> &[PathBuf] {
        &self.banks
    }

    pub(super) fn path(&self, bank: &str) -> Option<PathBuf> {
        self.banks
            .iter()
            .find(|path| Studio::soundfont_bank_name(path) == bank)
            .cloned()
    }

    pub(super) fn default_bank_name(&self) -> Option<String> {
        self.banks
            .first()
            .map(|path| Studio::soundfont_bank_name(path))
    }

    /// Parse a known `.sf2` on a background thread, once. `poll_loads` stores
    /// it; the audio path never reads it from here.
    pub(super) fn ensure_loaded(&mut self, bank: &str) {
        if self.loaded.contains_key(bank) || self.loads.contains_key(bank) {
            return;
        }
        let Some(path) = self.path(bank) else {
            return;
        };
        let (sender, receiver) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = sender.send(load_sound_font(&path));
        });
        self.loads.insert(bank.to_string(), receiver);
    }

    /// Take in every finished load. True when a bank arrived.
    pub(super) fn poll_loads(&mut self) -> bool {
        let mut finished = Vec::new();
        let mut loaded_any = false;
        for (bank, receiver) in &self.loads {
            match receiver.try_recv() {
                Ok(Ok(sound_font)) => {
                    finished.push(bank.clone());
                    self.loaded.insert(bank.clone(), sound_font);
                    loaded_any = true;
                    self.error = None;
                }
                Ok(Err(error)) => {
                    finished.push(bank.clone());
                    self.error = Some(error);
                }
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => {
                    finished.push(bank.clone());
                    self.error = Some(format!("soundfont loader stopped: {bank}"));
                }
            }
        }
        for bank in finished {
            self.loads.remove(&bank);
        }
        loaded_any
    }

    pub(super) fn loading(&self) -> bool {
        !self.loads.is_empty()
    }

    /// Drop half-finished loads so the banks are parsed again.
    pub(super) fn cancel_loads(&mut self) {
        self.loads.clear();
    }

    pub(super) fn loaded(&self) -> &HashMap<String, SoundFontBank> {
        &self.loaded
    }

    pub(super) fn is_loaded(&self, bank: &str) -> bool {
        self.loaded.contains_key(bank)
    }

    /// Capture the exact parsed banks needed by an offline worker. Missing or
    /// still-loading banks are an error: verification must not omit audio.
    pub(super) fn snapshot_required(
        &self,
        required: &std::collections::BTreeSet<String>,
    ) -> Result<HashMap<String, SoundFontBank>, String> {
        required
            .iter()
            .map(|name| {
                self.loaded
                    .get(name)
                    .cloned()
                    .map(|bank| (name.clone(), bank))
                    .ok_or_else(|| format!("soundfont bank is not loaded: {name}"))
            })
            .collect()
    }

    /// Install captured banks in a disposable offline context.
    pub(super) fn restore_snapshot(&mut self, banks: HashMap<String, SoundFontBank>) {
        self.loaded = banks;
    }

    /// The parsed banks beside the message a graph build writes.
    pub(super) fn build_sources(
        &mut self,
    ) -> (&HashMap<String, SoundFontBank>, &mut Option<String>) {
        (&self.loaded, &mut self.error)
    }

    pub(super) fn error(&self) -> Option<&String> {
        self.error.as_ref()
    }

    pub(super) fn set_error(&mut self, error: String) {
        self.error = Some(error);
    }

    pub(super) fn wait_for_boot_search(&mut self, job: BootCatalogJob) {
        self.boot_search = Some(job);
    }

    pub(super) fn poll_boot_search(
        &mut self,
        ctx: &egui::Context,
    ) -> Result<Option<Vec<PathBuf>>, ()> {
        BootCatalogJob::poll(&mut self.boot_search, BootStage::SoundFonts, ctx)
    }
}

#[cfg(test)]
impl SoundFontLibrary {
    /// An empty library that has not searched yet.
    pub(super) fn clear(&mut self) {
        *self = Self::default();
    }

    pub(super) fn add_bank(&mut self, path: PathBuf) {
        self.banks.push(path);
    }

    pub(super) fn insert_loaded(&mut self, name: impl Into<String>, bank: SoundFontBank) {
        self.loaded.insert(name.into(), bank);
    }

    pub(super) fn clear_loaded(&mut self) {
        self.loaded.clear();
    }

    pub(super) fn insert_load(&mut self, name: impl Into<String>, receiver: LoadReceiver) {
        self.loads.insert(name.into(), receiver);
    }

    pub(super) fn is_loading(&self, bank: &str) -> bool {
        self.loads.contains_key(bank)
    }

    pub(super) fn booting(&self) -> bool {
        self.boot_search.is_some()
    }
}

#[cfg(test)]
#[path = "studio_soundfont_library_tests.rs"]
mod soundfont_library_tests;
