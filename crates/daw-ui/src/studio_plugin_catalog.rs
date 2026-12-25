// SPDX-License-Identifier: GPL-3.0-or-later
// What the plug-in scan found and what the plug-in tools are pointed at.
// Nothing here starts a plug-in: `Studio` does, behind `blocked_reason`.

use super::*;

/// The receiving end of one isolated inspection.
type ScanReceiver = mpsc::Receiver<PluginScanResult>;
/// The receiving end of one offline plug-in render.
type RenderReceiver = mpsc::Receiver<Result<PathBuf, String>>;

#[derive(Default)]
pub(super) struct PluginCatalog {
    paths: Vec<PathBuf>,
    /// Canonical identity per discovered bundle, resolved once per scan so
    /// library filtering never touches the filesystem.
    identities: HashMap<PathBuf, PathBuf>,
    boot_scan: Option<BootCatalogJob>,
    selected: Option<PathBuf>,
    classes: Vec<PluginClass>,
    class_id: Option<String>,
    scan_job: Option<(PathBuf, ScanReceiver)>,
    scan_error: Option<String>,
    render_job: Option<RenderReceiver>,
}

impl PluginCatalog {
    /// A new project drops only the offline render, which would otherwise add
    /// its audio there. The scan and the inspection describe this computer.
    pub(super) fn reset_for_project(&mut self) {
        self.render_job = None;
    }

    /// Install a finished scan. `identify` resolves each canonical identity
    /// here, once.
    pub(super) fn set_scan(&mut self, paths: Vec<PathBuf>, identify: fn(&Path) -> PathBuf) {
        self.identities = paths
            .iter()
            .map(|path| (path.clone(), identify(path)))
            .collect();
        self.paths = paths;
    }

    /// Every bundle the last scan found, hidden ones included.
    pub(super) fn paths(&self) -> &[PathBuf] {
        &self.paths
    }

    pub(super) fn known_identity(&self, path: &Path) -> Option<&PathBuf> {
        self.identities.get(path)
    }

    /// Cached exact identity of a discovered bundle. Never canonicalizes.
    pub(super) fn identity<'a>(&'a self, path: &'a Path) -> &'a Path {
        self.known_identity(path).map_or(path, PathBuf::as_path)
    }

    pub(super) fn wait_for_boot_scan(&mut self, job: BootCatalogJob) {
        self.boot_scan = Some(job);
    }

    pub(super) fn cancel_boot_scan(&mut self) {
        self.boot_scan = None;
    }

    pub(super) fn poll_boot_scan(
        &mut self,
        ctx: &egui::Context,
    ) -> Result<Option<Vec<PathBuf>>, ()> {
        BootCatalogJob::poll(&mut self.boot_scan, BootStage::PluginScan, ctx)
    }

    /// The bundle the plug-in tools are pointed at.
    pub(super) fn selected(&self) -> Option<&PathBuf> {
        self.selected.as_ref()
    }

    /// Point at a bundle. The caller decides whether to inspect it.
    pub(super) fn select(&mut self, path: PathBuf) {
        self.selected = Some(path);
    }

    pub(super) fn classes(&self) -> &[PluginClass] {
        &self.classes
    }

    pub(super) fn class_id(&self) -> Option<&String> {
        self.class_id.as_ref()
    }

    pub(super) fn selected_class(&self) -> Option<&PluginClass> {
        self.classes
            .iter()
            .find(|class| Some(&class.id) == self.class_id.as_ref())
    }

    /// The class list beside the choice a picker writes.
    pub(super) fn class_choice(&mut self) -> (&[PluginClass], &mut Option<String>) {
        (&self.classes, &mut self.class_id)
    }

    pub(super) fn choose_class(&mut self, id: String) {
        self.class_id = Some(id);
    }

    /// An inspection of the selected bundle succeeded.
    pub(super) fn accept_classes(&mut self, classes: Vec<PluginClass>) {
        self.class_id = classes.first().map(|class| class.id.clone());
        self.classes = classes;
    }

    pub(super) fn forget_inspection(&mut self) {
        self.classes.clear();
        self.class_id = None;
        self.scan_error = None;
    }

    pub(super) fn scanning(&self) -> bool {
        self.scan_job.is_some()
    }

    pub(super) fn scan_started(&mut self, path: PathBuf, job: ScanReceiver) {
        self.scan_job = Some((path, job));
    }

    /// The inspection that has ended, if one has.
    pub(super) fn take_finished_scan(&mut self) -> Option<(PathBuf, PluginScanResult)> {
        let (path, job) = self.scan_job.as_ref()?;
        let result = match job.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return None,
            Err(mpsc::TryRecvError::Disconnected) => {
                Err(PluginScanFailure::error("plug-in inspection stopped."))
            }
        };
        let path = path.clone();
        self.scan_job = None;
        Some((path, result))
    }

    pub(super) fn scan_error(&self) -> Option<&str> {
        self.scan_error.as_deref()
    }

    pub(super) fn set_scan_error(&mut self, reason: String) {
        self.scan_error = Some(reason);
    }

    pub(super) fn rendering(&self) -> bool {
        self.render_job.is_some()
    }

    pub(super) fn render_started(&mut self, job: RenderReceiver) {
        self.render_job = Some(job);
    }

    /// The answer of the offline render, once. A worker that ends without an
    /// answer is a failed render.
    pub(super) fn take_finished_render(&mut self) -> Option<Result<PathBuf, String>> {
        let done = match self.render_job.as_ref()?.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return None,
            Err(mpsc::TryRecvError::Disconnected) => Err("plug-in render stopped.".into()),
        };
        self.render_job = None;
        Some(done)
    }
}

/// Direct access for tests that set up or inspect a state.
#[cfg(test)]
impl PluginCatalog {
    pub(super) fn set_paths(&mut self, paths: Vec<PathBuf>) {
        self.paths = paths;
    }

    pub(super) fn booting(&self) -> bool {
        self.boot_scan.is_some()
    }

    pub(super) fn set_classes(&mut self, classes: Vec<PluginClass>) {
        self.classes = classes;
    }

    pub(super) fn take_scan(&mut self) -> Option<(PathBuf, ScanReceiver)> {
        self.scan_job.take()
    }

    pub(super) fn take_render(&mut self) -> Option<RenderReceiver> {
        self.render_job.take()
    }
}

#[cfg(test)]
#[path = "studio_plugin_catalog_tests.rs"]
mod plugin_catalog_tests;
