// SPDX-License-Identifier: GPL-3.0-or-later
// The Library's background index, its search and the user's marks. The index
// itself lives in daw-core; this file owns the worker threads and the
// controls. Nothing here walks a folder on the UI thread, and nothing touches
// the audio thread.

use daw_core::library_index::{self as index, FileKind, Index, Length, Marks, Query};

/// Rows added to the sample and MIDI lists at a time.
const LIBRARY_PAGE: usize = 500;
/// The shortest wait between background rescans.
const LIBRARY_RESCAN: Duration = Duration::from_secs(3);

/// The six collections reuse the STEP colours, the app's one six-colour set.
const COLLECTION_NAMES: [&str; 6] = ["orange", "blue", "green", "amber", "violet", "pink"];

/// Repaints the window when a worker has news, once a window exists.
type LibraryWake = Arc<std::sync::OnceLock<egui::Context>>;

struct ScanRequest {
    number: u64,
    roots: Vec<PathBuf>,
}

struct ScanResult {
    /// The newest request this scan answers; 0 for the cached index.
    number: u64,
    index: Arc<Index>,
}

struct SearchRequest {
    generation: u64,
    index: Arc<Index>,
    marks: Arc<Marks>,
    query: Query,
    limit: usize,
}

enum LibrarySave {
    #[cfg(test)]
    Fence(mpsc::SyncSender<()>),
    SaveMarks(MarkChange, PathBuf),
    SavePlace(PlaceChange, PathBuf),
}

struct SearchResult {
    generation: u64,
    samples: Vec<PathBuf>,
    sample_total: usize,
    midi: Vec<PathBuf>,
    midi_total: usize,
}

enum SaveReply {
    Marks(Result<Marks, String>),
    Places(Result<Vec<PathBuf>, String>),
}

/// Keep lock waits off both the UI and search threads.
struct LibraryWorkers {
    scan: mpsc::Sender<ScanRequest>,
    scanned: mpsc::Receiver<ScanResult>,
    jobs: Option<mpsc::Sender<SearchRequest>>,
    found: mpsc::Receiver<SearchResult>,
    failures: mpsc::Receiver<String>,
    saves: Option<mpsc::Sender<LibrarySave>>,
    replies: mpsc::Receiver<SaveReply>,
    saver: Option<std::thread::JoinHandle<()>>,
    latest: Arc<std::sync::atomic::AtomicU64>,
    stop: Arc<AtomicBool>,
    searcher: Option<std::thread::JoinHandle<()>>,
    scanner: std::thread::JoinHandle<()>,
    wake: LibraryWake,
}

impl LibraryWorkers {
    fn spawn(cache: Option<PathBuf>, user_library: Option<PathBuf>) -> io::Result<Self> {
        let (scan, scan_requests) = mpsc::channel::<ScanRequest>();
        let (scanned_tx, scanned) = mpsc::channel();
        let (jobs, job_requests) = mpsc::channel::<SearchRequest>();
        let (found_tx, found) = mpsc::channel();
        let (saves, edits) = mpsc::channel();
        let (saved, replies) = mpsc::channel();
        let (failure_tx, failures) = mpsc::channel::<String>();
        let latest = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let wake = LibraryWake::default();

        let (scan_stop, scan_wake, scan_failures) = (stop.clone(), wake.clone(), failure_tx);
        let scanner = std::thread::Builder::new()
            .name("rusty-library-scan".into())
            .spawn(move || {
                library_scan_loop(
                    cache,
                    user_library,
                    scan_requests,
                    scanned_tx,
                    scan_failures,
                    &scan_stop,
                    &scan_wake,
                );
            })?;
        let (search_latest, search_wake) = (latest.clone(), wake.clone());
        let searcher = std::thread::Builder::new()
            .name("rusty-library-search".into())
            .spawn(move || {
                library_search_loop(job_requests, found_tx, &search_latest, &search_wake);
            })?;
        let save_wake = wake.clone();
        let saver = std::thread::Builder::new()
            .name("rusty-library-save".into())
            .spawn(move || {
                for edit in edits {
                    let reply = match edit {
                        #[cfg(test)]
                        LibrarySave::Fence(ready) => {
                            let _ = ready.send(());
                            continue;
                        }
                        LibrarySave::SaveMarks(change, path) => SaveReply::Marks(
                            save_mark_change(&path, change).map_err(|e| e.to_string())
                        ),
                        LibrarySave::SavePlace(change, path) => SaveReply::Places(save_place_change(&path, change)),
                    };
                    if saved.send(reply).is_err() {
                        return;
                    }
                    if let Some(ctx) = save_wake.get() {
                        ctx.request_repaint();
                    }
                }
            })?;
        Ok(Self {
            scan,
            scanned,
            jobs: Some(jobs),
            found,
            saves: Some(saves),
            replies,
            saver: Some(saver),
            failures,
            latest,
            stop,
            searcher: Some(searcher),
            scanner,
            wake,
        })
    }
}

impl Drop for LibraryWorkers {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        // Cancel any search, then let a queued save of the marks finish. The
        // scanner is not waited for: it stops at its next file.
        self.latest.store(u64::MAX, Ordering::Relaxed);
        self.jobs = None;
        self.saves = None;
        if let Some(saver) = self.saver.take() {
            let _ = saver.join();
        }
        if let Some(searcher) = self.searcher.take() {
            let _ = searcher.join();
        }
    }
}

fn library_scan_loop(
    cache: Option<PathBuf>,
    user_library: Option<PathBuf>,
    requests: mpsc::Receiver<ScanRequest>,
    scanned: mpsc::Sender<ScanResult>,
    failures: mpsc::Sender<String>,
    stop: &AtomicBool,
    wake: &LibraryWake,
) {
    let repaint = || {
        if let Some(ctx) = wake.get() {
            ctx.request_repaint();
        }
    };
    if let Some(root) = &user_library {
        for name in ["Samples", "Presets", "Projects", "Templates"] {
            if let Err(error) = fs::create_dir_all(root.join(name)) {
                let _ = failures.send(format!("could not create the user library: {error}"));
                break;
            }
        }
    }
    let mut current = Arc::new(cache.as_deref().map(Index::load).unwrap_or_default());
    if scanned.send(ScanResult { number: 0, index: current.clone() }).is_err() {
        return;
    }
    repaint();
    let Ok(mut request) = requests.recv() else {
        return;
    };
    let mut asked = true;
    let mut cache_failed = false;
    loop {
        while let Ok(newer) = requests.try_recv() {
            request = newer;
            asked = true;
        }
        let started = Instant::now();
        let Some(next) = Index::scan(&request.roots, &current, &|| stop.load(Ordering::Relaxed))
        else {
            return;
        };
        let elapsed = started.elapsed();
        let changed = next != *current;
        if changed {
            current = Arc::new(next);
            if let Some(path) = &cache {
                match current.save(path) {
                    Ok(()) => cache_failed = false,
                    Err(error) if !cache_failed => {
                        cache_failed = true;
                        let _ = failures.send(format!("could not save the library index: {error}"));
                    }
                    Err(_) => {}
                }
            }
        }
        if changed || asked {
            let result = ScanResult { number: request.number, index: current.clone() };
            if scanned.send(result).is_err() {
                return;
            }
            repaint();
        }
        asked = false;
        // A library that takes long to walk is walked less often.
        match requests.recv_timeout(LIBRARY_RESCAN.max(elapsed * 20)) {
            Ok(newer) => {
                request = newer;
                asked = true;
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => return,
        }
    }
}

fn library_search_loop(
    jobs: mpsc::Receiver<SearchRequest>,
    found: mpsc::Sender<SearchResult>,
    latest: &std::sync::atomic::AtomicU64,
    wake: &LibraryWake,
) {
    for request in jobs {
        let cancelled = || latest.load(Ordering::Relaxed) != request.generation;
        if cancelled() {
            continue;
        }
        let page = |kind| {
            let hits = index::search(&request.index, &request.marks, kind, &request.query, &cancelled)?;
            let paths: Vec<PathBuf> = hits
                .iter()
                .take(request.limit)
                .map(|at| request.index.entries[*at as usize].path.clone())
                .collect();
            Some((paths, hits.len()))
        };
        let (Some((samples, sample_total)), Some((midi, midi_total))) =
            (page(FileKind::Sample), page(FileKind::Midi))
        else {
            continue;
        };
        let result = SearchResult {
            generation: request.generation,
            samples,
            sample_total,
            midi,
            midi_total,
        };
        if found.send(result).is_err() {
            return;
        }
        if let Some(ctx) = wake.get() {
            ctx.request_repaint();
        }
    }
}

/// What the filter controls hold.
#[derive(Clone, Debug, Default, PartialEq)]
struct LibraryFilter {
    favourites: bool,
    colour: Option<u8>,
    length: Length,
    bpm: String,
    key: String,
}

impl LibraryFilter {
    /// Devices and plug-ins only have marks to filter by.
    fn marks_only(&self) -> bool {
        self.favourites || self.colour.is_some()
    }

    fn query(&self, text: &str) -> Query {
        Query {
            text: text.to_owned(),
            length: self.length,
            bpm: parse_bpm_range(&self.bpm),
            key: index::parse_key_filter(&self.key),
            favourites_only: self.favourites,
            colour: self.colour,
        }
    }
}

/// `120`, or `90-140`.
fn parse_bpm_range(text: &str) -> Option<(f32, f32)> {
    let number = |part: &str| part.trim().parse::<f32>().ok().filter(|n| n.is_finite());
    match text.split_once('-') {
        Some((low, high)) => {
            let (low, high) = (number(low)?, number(high)?);
            Some((low.min(high), low.max(high)))
        }
        None => number(text).map(|bpm| (bpm - 0.5, bpm + 0.5)),
    }
}

/// One edit of the marks, safe to apply twice.
#[derive(Clone)]
enum MarkChange {
    Favourite(String, bool),
    Colour(String, Option<u8>),
    Tags(String, String),
}

impl MarkChange {
    fn apply(&self, marks: &mut Marks) {
        match self {
            Self::Favourite(id, on) => {
                if marks.favourites.contains(id) != *on {
                    marks.toggle_favourite(id);
                }
            }
            Self::Colour(id, colour) => marks.set_colour(id, *colour),
            Self::Tags(id, text) => marks.set_tags(id, text),
        }
    }
}

/// The sidecar stays put across atomic replacements. Bound contention because
/// closing a window drains this worker before exit.
fn lock_beside(path: &Path) -> io::Result<fs::File> {
    fs::create_dir_all(path.parent().ok_or_else(|| io::Error::other("missing directory"))?)?;
    let file = fs::OpenOptions::new().create(true).truncate(false).write(true).open(path.with_extension("lock"))?;
    let deadline = Instant::now() + Duration::from_secs(1);
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(fs::TryLockError::WouldBlock) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(error) => return Err(error.into()),
        }
    }
}

fn save_mark_change(path: &Path, change: MarkChange) -> io::Result<Marks> {
    let _lock = lock_beside(path)?;
    let mut marks = Marks::read(path)?;
    change.apply(&mut marks);
    marks.save(path)?;
    Ok(marks)
}

enum PlaceChange {
    Add(PathBuf),
    Remove(PathBuf),
}

fn save_place_change(path: &Path, change: PlaceChange) -> Result<Vec<PathBuf>, String> {
    let _lock = lock_beside(path).map_err(|e| e.to_string())?;
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound && !path.is_symlink() => String::new(),
        Err(e) => return Err(e.to_string()),
    };
    let mut places: Vec<_> = text.lines().map(str::trim).filter(|s| !s.is_empty()).map(PathBuf::from).collect();
    match change {
        PlaceChange::Add(folder) => {
            if places.contains(&folder) {
                return Ok(places);
            }
            if folder.to_str().is_none_or(|s| s.contains(['\n', '\r']) || s.trim() != s) {
                return Err("unsupported folder name".into());
            }
            places.push(folder);
        }
        PlaceChange::Remove(folder) => places.retain(|p| p != &folder),
    }
    let contents: String = places.iter().map(|p| format!("{}\n", p.display())).collect();
    atomic_save_project(path, contents.as_bytes())?;
    Ok(places)
}

/// A change to the marks, chosen in a row menu.
enum MarkAction {
    Favourite(String),
    Colour(String, Option<u8>),
    EditTags(String),
}

/// Where a Library click or Enter should swap in place while hot-swap arms.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HotSwapTarget {
    /// Replace one DRUM RACK pad's sample.
    Pad { track: u64, bank: daw_core::drum_rack::DrumBank, pad: usize },
    /// Replace the instrument on one MIDI track.
    Instrument { track: u64 },
    /// Replace one built-in effect on a track or the master.
    Effect { owner: u64, uid: u64 },
}

/// Focusable keyboard context for the Library list. It is not a text field;
/// while it owns keyboard focus the browser consumes arrows, Enter, Space and
/// Escape itself instead of the global arrangement shortcut map.
fn library_keyboard_id() -> egui::Id {
    egui::Id::new("library_keyboard")
}

struct LibraryState {
    workers: Option<LibraryWorkers>,
    index: Arc<Index>,
    marks: Arc<Marks>,
    marks_path: Option<PathBuf>,
    pending_saves: usize,
    pending_marks: std::collections::VecDeque<MarkChange>,
    confirmed_marks: Option<Arc<Marks>>,
    close_after_save: bool,
    save_failed: bool,
    save_errors: Vec<String>,
    /// Counts of the whole index, for the category tiles.
    samples_indexed: usize,
    /// Matches of the current search, of which `sample_paths` is one page.
    sample_total: usize,
    midi_total: usize,
    filter: LibraryFilter,
    limit: usize,
    scan_asked: u64,
    scan_answered: u64,
    index_revision: u64,
    marks_revision: u64,
    /// What the newest search request was for.
    searched: Option<(String, LibraryFilter, usize, u64, u64)>,
    generation: u64,
    answered: u64,
    /// The row whose tags are being typed, and the text.
    tag_edit: Option<(String, String)>,
    /// Where the panel was last drawn, so Space can preview under the pointer.
    panel: Rect,
    /// Rows drawn in the last browser frame, in display order, for keyboard
    /// navigation and Enter. UI only; never saved.
    visible: Vec<(String, LibraryItem)>,
    /// A row click asks the Library keyboard context for focus.
    focus_requested: bool,
    /// An arrow key moved the selection; the next draw scrolls it into view.
    scroll_to_selected: bool,
    /// Hot-swap armed from the Library toolbar (clicking rows replaces the
    /// target in place, one undo step each). Session only.
    hot_swap: Option<HotSwapTarget>,
    /// Effects the armed effect swap took out, oldest first. Undo brings them
    /// back, and the swap key follows.
    swapped_effects: Vec<u64>,
    /// Single bounded worker for hot-swap pad sample validation/decoding.
    pad_load: PadLoadManager,
    /// Clicking a row previews it. Off: click selects only; Space previews.
    auto_preview: bool,
}

impl Default for LibraryState {
    fn default() -> Self {
        Self {
            workers: None,
            index: Arc::default(),
            marks: Arc::default(),
            marks_path: None,
            pending_saves: 0,
            pending_marks: Default::default(),
            confirmed_marks: None,
            close_after_save: false,
            save_failed: false,
            save_errors: Vec::new(),
            samples_indexed: 0,
            sample_total: 0,
            midi_total: 0,
            filter: LibraryFilter::default(),
            limit: LIBRARY_PAGE,
            scan_asked: 0,
            scan_answered: 0,
            index_revision: 0,
            marks_revision: 0,
            searched: None,
            generation: 0,
            answered: 0,
            tag_edit: None,
            panel: Rect::NOTHING,
            visible: Vec::new(),
            focus_requested: false,
            scroll_to_selected: false,
            hot_swap: None,
            swapped_effects: Vec::new(),
            pad_load: PadLoadManager::default(),
            auto_preview: true,
        }
    }
}

/// `$XDG_CACHE_HOME/rusty/library-index.v1.jsonl`, else `~/.cache/rusty/…`.
/// None in unit tests so they never touch the user's cache.
fn library_cache_path() -> Option<PathBuf> {
    if cfg!(test) {
        return None;
    }
    std::env::var_os("XDG_CACHE_HOME")
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".cache")))
        .map(|cache| cache.join("rusty/library-index.v1.jsonl"))
}

/// `library.json` beside the factory content: `~/.local/share/rusty/`.
fn library_marks_path() -> Option<PathBuf> {
    if cfg!(test) {
        return None;
    }
    content_root().and_then(|root| Some(root.parent()?.join("library.json")))
}

/// `~/Music/Rusty/User Library`, the parent of the templates folder.
fn user_library_root() -> Option<PathBuf> {
    default_templates_root().and_then(|templates| templates.parent().map(Path::to_owned))
}

fn paint_row_marks(ui: &egui::Ui, row: &egui::Response, marks: &Marks, id: &str) {
    if let Some(colour) = marks.colours.get(id) {
        let at = Pos2::new(row.rect.left() + 4.0, row.rect.center().y);
        ui.painter().circle_filled(at, 2.5, step_bar_color(u64::from(*colour)));
    }
}

fn marked_name<'a>(marks: &Marks, id: &str, name: &'a str) -> std::borrow::Cow<'a, str> {
    if marks.favourites.contains(id) {
        format!("★ {name}").into()
    } else {
        name.into()
    }
}

/// The favourite, colour and tag entries of a row's context menu.
/// Presets keep their own favourites, so they pass `star` as false.
fn mark_menu(ui: &mut egui::Ui, marks: &Marks, id: &str, star: bool, action: &mut Option<MarkAction>) {
    let starred = marks.favourites.contains(id);
    if star && ui.button(if starred { "★ unfavourite" } else { "★ favourite" }).clicked() {
        *action = Some(MarkAction::Favourite(id.to_owned()));
        ui.close();
    }
    let current = marks.colours.get(id).copied();
    ui.horizontal(|ui| {
        for colour in 0..index::COLOURS {
            if colour_swatch(ui, colour, current == Some(colour)).clicked() {
                let chosen = (current != Some(colour)).then_some(colour);
                *action = Some(MarkAction::Colour(id.to_owned(), chosen));
                ui.close();
            }
        }
    });
    if ui.button("tags…").clicked() {
        *action = Some(MarkAction::EditTags(id.to_owned()));
        ui.close();
    }
}

fn colour_swatch(ui: &mut egui::Ui, colour: u8, chosen: bool) -> egui::Response {
    let name = COLLECTION_NAMES[usize::from(colour) % COLLECTION_NAMES.len()];
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(18.0), Sense::click());
    response.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::Checkbox, true, chosen, name));
    ui.painter().circle_filled(rect.center(), 5.0, step_bar_color(u64::from(colour)));
    if chosen {
        ui.painter().circle_stroke(rect.center(), 7.5, Stroke::new(1.0_f32, EG_BONE));
    } else if response.hovered() {
        ui.painter().circle_stroke(rect.center(), 7.5, Stroke::new(1.0_f32, EG_COBALT));
    }
    response.on_hover_text(format!("{name} collection"))
}

impl Studio {
    /// The folders in the Library: the built-in ones, then the user's places.
    fn library_roots(&self) -> Vec<PathBuf> {
        let mut roots = self.sample_roots.clone();
        for place in &self.settings.library_places {
            if !roots.contains(place) {
                roots.push(place.clone());
            }
        }
        roots
    }

    /// Start the workers if needed and ask for a scan of the current places.
    fn rescan_library(&mut self) {
        if self.library.workers.is_none() {
            let marks_path = library_marks_path();
            if let Some(path) = &marks_path {
                match Marks::read(path) {
                    Ok(marks) => self.library.marks = Arc::new(marks),
                    Err(error) => self.error = Some(format!("can't read library marks ({error}). check library.json.")),
                }
                self.library.marks_path = marks_path;
            }
            match LibraryWorkers::spawn(library_cache_path(), user_library_root()) {
                Ok(workers) => self.library.workers = Some(workers),
                Err(error) => {
                    self.error = Some(format!("could not start the library index: {error}"));
                    return;
                }
            }
        }
        self.library.scan_asked += 1;
        let request = ScanRequest { number: self.library.scan_asked, roots: self.library_roots() };
        if self.library.workers.as_ref().is_some_and(|w| w.scan.send(request).is_err()) {
            self.error = Some("the library index stopped; restart rusty to scan again.".into());
        }
    }

    /// Take what the workers have sent, then ask again if the search, the
    /// filters, the marks or the index changed. Cheap enough for every frame.
    fn pump_library_index(&mut self) {
        let Some(workers) = &self.library.workers else { return };
        let mut places = None;
        let mut marks_changed = false;
        let failures = &mut self.library.save_errors;
        while self.library.pending_saves != 0 {
            let reply = match workers.replies.try_recv() {
                Ok(reply) => reply,
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.library.pending_saves = 0;
                    self.library.pending_marks.clear();
                    if let Some(marks) = self.library.confirmed_marks.take() {
                        self.library.marks = marks;
                        self.library.marks_revision += 1;
                    }
                    self.library.save_failed = true;
                    failures.push("can't confirm library saves. restart rusty and check your changes.".into());
                    break;
                }
            };
            self.library.pending_saves -= 1;
            match reply {
                SaveReply::Places(Ok(saved)) => places = Some(saved),
                SaveReply::Places(Err(error)) => {
                    self.library.save_failed = true;
                    failures.push(format!("can't save library folders ({error}). check library-places and retry."));
                }
                SaveReply::Marks(result) => {
                    self.library.pending_marks.pop_front();
                    match result {
                        Ok(marks) => self.library.confirmed_marks = Some(Arc::new(marks)),
                        Err(error) => {
                            self.library.save_failed = true;
                            failures.push(format!("can't save library marks ({error}). check library.json and retry."));
                        }
                    }
                    marks_changed = true;
                }
            }
        }
        if self.library.save_failed && !failures.is_empty() {
            // Keep both kinds of error even when one batch spans multiple frames.
            failures.sort_unstable();
            failures.dedup();
            self.error = Some(failures.join(" · "));
        } else if let Ok(error) = workers.failures.try_recv() {
            self.error = Some(error);
        }
        // Rebase newer menu edits just once per batch of save replies.
        if marks_changed && let Some(mut marks) = self.library.confirmed_marks.clone() {
            for edit in &self.library.pending_marks {
                edit.apply(Arc::make_mut(&mut marks));
            }
            self.library.marks = marks;
            self.library.marks_revision += 1;
            if self.library.pending_marks.is_empty() {
                self.library.confirmed_marks = None;
            }
        }
        if let Some(places) = places {
            self.settings.library_places = places;
            self.rescan_library();
        }
        let Some(workers) = &self.library.workers else { return };
        let mut newest = None;
        while let Ok(result) = workers.scanned.try_recv() {
            newest = Some(result);
        }
        if let Some(result) = newest {
            self.library.scan_answered = self.library.scan_answered.max(result.number);
            self.library.samples_indexed = result
                .index
                .entries
                .iter()
                .filter(|entry| entry.kind == FileKind::Sample)
                .count();
            self.library.index = result.index;
            self.library.index_revision += 1;
        }
        let mut found = None;
        while let Ok(result) = workers.found.try_recv() {
            found = Some(result);
        }
        // A superseded answer is dropped, so old matches never come back.
        if let Some(result) = found
            && result.generation == self.library.generation
        {
            self.library.answered = result.generation;
            self.sample_paths = result.samples;
            self.midi_paths = result.midi;
            self.library.sample_total = result.sample_total;
            self.library.midi_total = result.midi_total;
        }
        let key = (
            self.search.trim().to_lowercase(),
            self.library.filter.clone(),
            self.library.limit,
            self.library.index_revision,
            self.library.marks_revision,
        );
        if self.library.searched.as_ref() == Some(&key) {
            return;
        }
        // New words or filters start at the first page.
        if self
            .library
            .searched
            .as_ref()
            .is_some_and(|old| old.0 != key.0 || old.1 != key.1)
        {
            self.library.limit = LIBRARY_PAGE;
        }
        self.library.generation += 1;
        workers.latest.store(self.library.generation, Ordering::Relaxed);
        let request = SearchRequest {
            generation: self.library.generation,
            index: self.library.index.clone(),
            marks: self.library.marks.clone(),
            query: self.library.filter.query(&key.0),
            limit: self.library.limit,
        };
        if let Some(jobs) = &workers.jobs {
            let _ = jobs.send(request);
        }
        self.library.searched = Some((key.0, key.1, self.library.limit, key.3, key.4));
    }

    /// Nothing is known yet because the first walk is still running.
    fn library_indexing(&self) -> bool {
        self.library.workers.is_some()
            && self.library.scan_answered == 0
            && self.library.samples_indexed == 0
    }

    fn sample_count(&self) -> usize {
        if self.library.workers.is_some() {
            self.library.samples_indexed
        } else {
            self.sample_paths.len()
        }
    }

    fn library_shows_colour(&self, id: &str) -> bool {
        self.library.filter.colour.is_none_or(|c| self.library.marks.colours.get(id) == Some(&c))
    }

    /// Whether a row without a file passes the ★ and colour filters.
    fn library_shows(&self, id: &str) -> bool {
        let filter = &self.library.filter;
        (!filter.favourites || self.library.marks.favourites.contains(id))
            && self.library_shows_colour(id)
    }

    /// Whether `text` or one of the row's tags contains the search.
    fn library_text_matches(&self, id: &str, text: &str, query: &str) -> bool {
        text.to_lowercase().contains(query)
            || self
                .library
                .marks
                .tags
                .get(id)
                .is_some_and(|tags| tags.iter().any(|tag| tag.contains(query)))
    }

    /// The search and the ★ and colour filters together.
    fn library_matches(&self, id: &str, text: &str, query: &str) -> bool {
        self.library_shows(id) && self.library_text_matches(id, text, query)
    }

    fn apply_mark(&mut self, action: MarkAction) {
        let change = match action {
            MarkAction::EditTags(id) => {
                let text = self.library.marks.tags.get(&id).map(|t| t.join(", ")).unwrap_or_default();
                self.library.tag_edit = Some((id, text));
                return;
            }
            MarkAction::Favourite(id) => {
                let on = !self.library.marks.favourites.contains(&id);
                MarkChange::Favourite(id, on)
            }
            MarkAction::Colour(id, colour) => MarkChange::Colour(id, colour),
        };
        self.change_marks(change);
    }

    fn change_marks(&mut self, change: MarkChange) {
        if let Some(path) = self.library.marks_path.clone() {
            if !self.queue_library_save(LibrarySave::SaveMarks(change.clone(), path)) {
                return;
            }
            if self.library.pending_marks.is_empty() {
                self.library.confirmed_marks = Some(self.library.marks.clone());
            }
            self.library.pending_marks.push_back(change.clone());
        } else {
            self.library.save_failed = true;
            self.error = Some("can't save library marks. check your data directory.".into());
            return;
        }
        change.apply(Arc::make_mut(&mut self.library.marks));
        self.library.marks_revision += 1;
    }

    fn queue_library_save(&mut self, job: LibrarySave) -> bool {
        let saves = self.library.workers.as_ref().and_then(|workers| workers.saves.as_ref());
        if saves.is_none_or(|tx| tx.send(job).is_err()) {
            self.library.save_failed = true;
            self.error = Some("can't save library changes. restart rusty and retry.".into());
            return false;
        }
        if self.library.pending_saves == 0 {
            self.library.save_errors.clear();
        }
        self.library.pending_saves += 1;
        true
    }

    fn finish_library_close(&mut self, ctx: &egui::Context) {
        let closing = ctx.input(|i| i.viewport().close_requested());
        if closing && (self.library.pending_saves != 0 || self.library.save_failed) {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.library.close_after_save = true;
        }
        if std::mem::take(&mut self.library.save_failed) {
            self.library.close_after_save = false;
            ctx.request_repaint();
        } else if self.library.close_after_save && self.library.pending_saves == 0 {
            self.library.close_after_save = false;
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }

    /// The tag editor. A small window, because a menu closes on a click in it.
    fn library_tag_editor(&mut self, ctx: &egui::Context) {
        let Some((id, mut text)) = self.library.tag_edit.take() else {
            return;
        };
        let mut save = false;
        let mut open = true;
        egui::Window::new("tags")
            .id(egui::Id::new("library_tags"))
            .collapsible(false)
            .resizable(false)
            .open(&mut open)
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                ui.label(egui::RichText::new("separate tags with commas").color(EG_ASH));
                let field = ui.add(egui::TextEdit::singleline(&mut text).text_color(EG_BONE).desired_width(240.0));
                if !field.has_focus() && !field.lost_focus() {
                    field.request_focus();
                }
                save = (field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)))
                    || ui.button("save").clicked();
            });
        if save {
            self.change_marks(MarkChange::Tags(id, text));
        } else if open && !ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.library.tag_edit = Some((id, text));
        }
    }

    /// ★ and the six collections for every list; length, tempo and key where
    /// there are samples to filter.
    fn library_filter_controls(&mut self, ui: &mut egui::Ui, samples: bool) {
        let filter = &mut self.library.filter;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            if eg_key(ui, "library-favourites", Vec2::new(28.0, 20.0), "★", filter.favourites, EgKeyStyle::Toggle)
                .help("FAVOURITES", "show only favourites. right-click a row to add one.")
                .clicked()
            {
                filter.favourites = !filter.favourites;
            }
            for colour in 0..index::COLOURS {
                if colour_swatch(ui, colour, filter.colour == Some(colour)).clicked() {
                    filter.colour = (filter.colour != Some(colour)).then_some(colour);
                }
            }
        });
        if !samples {
            return;
        }
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            for (length, label, help) in [
                (Length::OneShot, "one-shot", "samples shorter than two seconds."),
                (Length::Loop, "loop", "samples of two seconds or longer."),
            ] {
                let on = filter.length == length;
                if eg_key(ui, label, Vec2::new(58.0, 20.0), label, on, EgKeyStyle::Toggle)
                    .help("LENGTH", help)
                    .clicked()
                {
                    filter.length = if on { Length::Any } else { length };
                }
            }
            let width = ((ui.available_width() - 4.0) / 2.0 - 8.0).max(32.0);
            ui.add(egui::TextEdit::singleline(&mut filter.bpm).text_color(EG_BONE)
                .hint_text(egui::RichText::new("bpm").color(EG_ASH)).desired_width(width))
                .help("TEMPO", "a tempo like 120, or a range like 90-140. unknown tempos are listed last.");
            ui.add(egui::TextEdit::singleline(&mut filter.key).text_color(EG_BONE)
                .hint_text(egui::RichText::new("key").color(EG_ASH)).desired_width(width))
                .help("KEY", "a key like am or f#. unknown keys are listed last.");
        });
    }

    /// Space auditions the selected sample while the pointer is over the
    /// Library and that sample is listed. Anywhere else, and whenever the song
    /// is playing or a take is running, it stays the transport key.
    fn library_space_preview(&mut self, ctx: &egui::Context) -> bool {
        let over = ctx
            .input(|input| input.pointer.hover_pos())
            .is_some_and(|at| self.library.panel.contains(at));
        let Some(path) = self
            .library_selected
            .as_deref()
            .and_then(|id| id.strip_prefix("sample:"))
            .map(PathBuf::from)
            .filter(|path| {
                over && !self.playing
                    && self.recorder.is_none()
                    && self.midi_take.is_none()
                    && matches!(self.browser_section, BrowserSection::All | BrowserSection::Samples)
                    && self.sample_paths.contains(path)
            })
        else {
            return false;
        };
        let id = format!("sample:{}", path.display());
        if self.factory.previewer.is_active()
            && self.factory.previewer.track().is_some_and(|track| track.id == id)
        {
            self.factory.previewer.stop();
            self.status = "preview stopped".into();
        } else {
            self.audition_library_sample(path);
        }
        true
    }

    fn audition_library_sample(&mut self, path: PathBuf) {
        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let id = format!("sample:{}", path.display());
        // User samples carry no metadata tempo: while the transport plays
        // the decode thread decides a loop from duration and detected tempo.
        let hint = PreviewSoundHint::default();
        let tempo_match = self.preview_tempo_request_for(hint);
        self.factory.previewer.set_volume(self.factory.volume);
        self.factory.previewer.play_track(path, None, id, name, tempo_match, hint, None);
    }

    /// Toggle the cue for the selected Library sample, factory row or
    /// built-in instrument preset while the Library owns keyboard focus
    /// (Space does not reach transport then). The cue is separate from the
    /// transport, so auditioning never stops running playback.
    fn toggle_library_selected_preview(&mut self, ctx: &egui::Context) -> bool {
        if matches!(self.browser_section, BrowserSection::Factory) {
            if let Some(row) = self.factory.selected {
                return self.toggle_factory_row_preview(row);
            }
            return false;
        }
        let Some(selected) = self.library_selected.clone() else {
            return false;
        };
        if let Some(path) = selected.strip_prefix("sample:").map(PathBuf::from) {
            let id = format!("sample:{}", path.display());
            if self.factory.previewer.is_active()
                && self.factory.previewer.track().is_some_and(|track| track.id == id)
            {
                self.factory.previewer.stop();
                self.status = "preview stopped".into();
            } else {
                self.audition_library_sample(path);
            }
            ctx.request_repaint();
            return true;
        }
        let item = self
            .library
            .visible
            .iter()
            .find(|(id, _)| id == &selected)
            .map(|(_, item)| item.clone());
        if let Some(LibraryItem::Device(kind, preset)) = item {
            let toggled = self.toggle_native_preview(kind, preset);
            if toggled {
                ctx.request_repaint();
            }
            return toggled;
        }
        // Fall back to the visible row id formats when the last frame's row
        // list is not present (for example right after a focus change).
        if let Some(rest) = selected.strip_prefix("native-preset:")
            && let Some((bank, name)) = rest.split_once(':')
            && let Some(kind) = daw_engine::NativeKind::from_bank(bank)
            && let Some(index) = kind.presets().iter().position(|preset| preset.name == name)
        {
            let toggled = self.toggle_native_preview(kind, index);
            if toggled {
                ctx.request_repaint();
            }
            return toggled;
        }
        if let Some(bank) = selected.strip_prefix("native-device:")
            && let Some(kind) = daw_engine::NativeKind::from_bank(bank)
        {
            let toggled = self.toggle_native_preview(kind, 0);
            if toggled {
                ctx.request_repaint();
            }
            return toggled;
        }
        false
    }

    /// Wait for the workers to answer the newest scan and search.
    #[cfg(test)]
    fn library_settle(&mut self) {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            self.pump_library_index();
            if self.library.scan_answered == self.library.scan_asked
                && self.library.answered == self.library.generation
            {
                return;
            }
            assert!(Instant::now() < deadline, "the library index never answered");
            std::thread::sleep(Duration::from_millis(2));
        }
    }
}

#[cfg(test)]
mod library_index_ui_tests {
    use super::*;

    struct Place(PathBuf);

    impl Place {
        fn new(name: &str) -> Self {
            let path = std::env::temp_dir().join(format!("rusty-ui-library-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }
        fn file(&self, name: &str) {
            fs::write(self.0.join(name), b"").unwrap();
        }
    }

    impl Drop for Place {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn studio_on(place: &Place) -> Studio {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.sample_roots = vec![place.0.clone()];
        studio.rescan_library();
        studio.library_settle();
        studio
    }

    fn names(paths: &[PathBuf]) -> Vec<String> {
        paths.iter().map(|p| p.file_stem().unwrap().to_string_lossy().into_owned()).collect()
    }

    fn search_for(studio: &mut Studio, text: &str) -> Vec<String> {
        studio.search = text.into();
        studio.library_settle();
        names(&studio.sample_paths)
    }

    #[test]
    fn added_renamed_and_deleted_files_reach_the_search_results() {
        let place = Place::new("live");
        place.file("kick.wav");
        let mut studio = studio_on(&place);
        assert_eq!(search_for(&mut studio, "kick"), ["kick"]);

        place.file("kick two.wav");
        studio.rescan_library();
        studio.library_settle();
        assert_eq!(names(&studio.sample_paths), ["kick", "kick two"]);

        fs::rename(place.0.join("kick.wav"), place.0.join("big kick.wav")).unwrap();
        fs::remove_file(place.0.join("kick two.wav")).unwrap();
        // No request: the periodic rescan has to notice by itself.
        let seen = studio.library.index_revision;
        let deadline = Instant::now() + Duration::from_secs(20);
        while studio.library.index_revision == seen {
            assert!(Instant::now() < deadline, "no background rescan");
            std::thread::sleep(Duration::from_millis(20));
            studio.pump_library_index();
        }
        studio.library_settle();
        assert_eq!(names(&studio.sample_paths), ["big kick"]);
    }

    #[test]
    fn the_list_pages_past_the_old_cap_and_a_new_search_starts_over() {
        let place = Place::new("pages");
        for n in 0..2_500 {
            place.file(&format!("hit {n:04}.wav"));
        }
        let mut studio = studio_on(&place);
        assert_eq!(studio.sample_count(), 2_500);
        assert_eq!(studio.library.sample_total, 2_500);
        assert_eq!(studio.sample_paths.len(), LIBRARY_PAGE);
        studio.library.limit += LIBRARY_PAGE;
        studio.library_settle();
        assert_eq!(studio.sample_paths.len(), 2 * LIBRARY_PAGE);
        assert_eq!(search_for(&mut studio, "hit").len(), LIBRARY_PAGE);
        // Two searches in a row: only the newer one may land.
        studio.search = "0007".into();
        studio.pump_library_index();
        assert_eq!(search_for(&mut studio, "0008"), ["hit 0008"]);
    }

    #[test]
    fn favourites_and_tags_filter_the_list() {
        let place = Place::new("marks");
        for name in ["snare one.wav", "snare two.wav", "hat.wav"] {
            place.file(name);
        }
        let mut studio = studio_on(&place);
        let id = format!("sample:{}", place.0.join("snare two.wav").display());
        studio.library.marks_path = Some(place.0.join("library.json"));
        studio.apply_mark(MarkAction::Favourite(id.clone()));
        studio.library.filter.favourites = true;
        studio.library_settle();
        assert_eq!(names(&studio.sample_paths), ["snare two"]);
        assert!(studio.library_shows(&id) && !studio.library_shows("fx:EQ3"));
        studio.library.filter.favourites = false;
        studio.change_marks(MarkChange::Tags("fx:EQ3".into(), "vocal chain".into()));
        assert!(studio.library_matches("fx:EQ3", "EQ3", "vocal"));
    }

    fn save_window(config: &Place) -> Studio {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.settings = AppSettings::load(Some(config.0.clone()));
        studio.sample_roots.clear();
        studio.rescan_library();
        studio.library.marks_path = Some(config.0.join("library.json"));
        studio
    }

    #[test]
    fn concurrent_folder_add_add_and_add_remove_survive_restart() {
        let config = Place::new("concurrent-places");
        let path = config.0.join("library-places");
        let first = config.0.join("first");
        let second = config.0.join("second");
        let mut a = save_window(&config);
        let mut b = save_window(&config);
        // Keep both requests outstanding. Neither UI call may wait on the lock.
        let guard = lock_beside(&path).unwrap();
        a.add_library_place(first.clone());
        b.add_library_place(second.clone());
        assert!(!path.exists());
        drop(guard);
        drop((a, b));
        let mut a = save_window(&config);
        let mut b = save_window(&config);
        let mut saved = a.settings.library_places.clone();
        saved.sort();
        assert_eq!(saved, [first.clone(), second.clone()]);

        let guard = lock_beside(&path).unwrap();
        a.remove_library_place(&first);
        b.add_library_place(config.0.join("third"));
        drop(guard);
        drop((a, b));
        assert_eq!(save_window(&config).settings.library_places, [second, config.0.join("third")]);
    }

    #[test]
    fn concurrent_marks_merge_fields_after_lock_release() {
        let config = Place::new("concurrent-marks");
        let path = config.0.join("library.json");
        let mut a = save_window(&config);
        let mut b = save_window(&config);
        let guard = lock_beside(&path).unwrap();
        a.change_marks(MarkChange::Tags("item".into(), "kick".into()));
        b.change_marks(MarkChange::Colour("item".into(), Some(2)));
        let mut earlier = Marks::default();
        earlier.toggle_favourite("item");
        earlier.save(&path).unwrap();
        drop(guard);
        drop((a, b));
        let marks = Marks::read(&path).unwrap();
        assert!(marks.favourites.contains("item"));
        assert_eq!(marks.tags["item"], ["kick"]);
        assert_eq!(marks.colours["item"], 2);
    }

    fn expect_save_error(studio: &mut Studio, what: &str) {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            studio.pump_library_index();
            if let Some(error) = studio.error.take() {
                assert!(error.contains(what), "{error}");
                return;
            }
            assert!(Instant::now() < deadline, "missing save error");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    fn failed_lock_or_read_preserves_data_and_reports_both_errors() {
        for failed_lock in [true, false] {
            let config = Place::new("save-failure");
            let path = config.0.join("library.json");
            let places = config.0.join("library-places");
            let mut studio = save_window(&config);
            if failed_lock {
                fs::create_dir(path.with_extension("lock")).unwrap();
                fs::create_dir(places.with_extension("lock")).unwrap();
                Marks::default().save(&path).unwrap();
                fs::write(&places, "original\n").unwrap();
            } else {
                fs::write(&path, "invalid json").unwrap();
                fs::write(&places, [0xff]).unwrap();
            }
            let before = (fs::read(&path).unwrap(), fs::read(&places).unwrap());
            for _ in 0..2 {
                studio.change_marks(MarkChange::Favourite("item".into(), true));
                expect_save_error(&mut studio, "save library marks");
                studio.add_library_place(config.0.join("new"));
                expect_save_error(&mut studio, "save library folders");
            }
            assert_eq!(before, (fs::read(path).unwrap(), fs::read(places).unwrap()));
        }
    }

    #[test]
    fn failed_favourite_can_be_retried_from_the_menu() {
        let config = Place::new("retry-star");
        let mut studio = save_window(&config);
        let path = config.0.join("library.json");
        let lock = path.with_extension("lock");
        fs::create_dir(&lock).unwrap();
        studio.apply_mark(MarkAction::Favourite("item".into()));
        expect_save_error(&mut studio, "save library marks");
        fs::remove_dir(lock).unwrap();
        studio.apply_mark(MarkAction::Favourite("item".into()));
        drop(studio);
        assert!(Marks::read(&path).unwrap().favourites.contains("item"));
    }

    // A rendezvous holds the worker between edits without relying on lock timing.
    fn save_fence(studio: &Studio) -> mpsc::Receiver<()> {
        let (ready, wait) = mpsc::sync_channel(0);
        let workers = studio.library.workers.as_ref().unwrap();
        workers.saves.as_ref().unwrap().send(LibrarySave::Fence(ready)).unwrap();
        wait
    }

    #[test]
    fn mixed_save_failures_reach_the_same_frame_in_either_order() {
        for folder_first in [true, false] {
            let config = Place::new("mixed-failure");
            let mut studio = save_window(&config);
            fs::create_dir(config.0.join("library.lock")).unwrap();
            fs::create_dir(config.0.join("library-places.lock")).unwrap();
            for folder in [folder_first, !folder_first] {
                if folder {
                    studio.add_library_place(config.0.join("new"));
                } else {
                    studio.apply_mark(MarkAction::Favourite("item".into()));
                }
            }
            save_fence(&studio).recv_timeout(Duration::from_secs(5)).unwrap();
            studio.pump_library_index();
            assert_eq!(studio.library.pending_saves, 0);
            let error = studio.error.as_deref().unwrap();
            assert!(error.contains("library folders") && error.contains("marks"), "{error}");
        }
    }

    #[test]
    fn immediate_close_waits_for_folder_save_without_blocking_search() {
        for fail in [true, false] {
            let config = Place::new("close-save");
            let mut studio = save_window(&config);
            let path = config.0.join("library-places");
            if fail {
                fs::create_dir(path.with_extension("lock")).unwrap();
            }
            // Drop this receiver before Studio even if an assertion fails.
            let release = save_fence(&studio);
            studio.add_library_place(config.0.join("new"));
            let ctx = eg_test_context();
            let mut input = egui::RawInput::default();
            input.viewports.get_mut(&egui::ViewportId::ROOT).unwrap().events.push(egui::ViewportEvent::Close);
            let output = ctx.run(input, |ctx| studio.studio_browser(ctx));
            assert!(output.viewport_output[&egui::ViewportId::ROOT].commands.iter()
                .any(|cmd| matches!(cmd, egui::ViewportCommand::CancelClose)));
            studio.search = "kick".into();
            studio.library_settle();
            assert!(studio.error.is_none());
            release.recv_timeout(Duration::from_secs(5)).unwrap();
            save_fence(&studio).recv_timeout(Duration::from_secs(5)).unwrap();
            let output = ctx.run(Default::default(), |ctx| studio.studio_browser(ctx));
            let closed = output.viewport_output[&egui::ViewportId::ROOT].commands.iter()
                .any(|cmd| matches!(cmd, egui::ViewportCommand::Close));
            assert_eq!(closed, !fail);
            assert_eq!(path.exists(), !fail);
            if fail {
                assert!(studio.error.as_deref().unwrap().contains("save library folders"));
                let next = ctx.run(Default::default(), |ctx| studio.studio_browser(ctx));
                assert!(!next.viewport_output[&egui::ViewportId::ROOT].commands.iter()
                    .any(|cmd| matches!(cmd, egui::ViewportCommand::Close)));
            }
        }
    }

    #[test]
    fn a_cold_restart_restores_added_folders_and_tags() {
        let place = Place::new("restart");
        place.file("dusty.wav");
        place.file("other.wav");
        let config = Place::new("restart-config");
        let marks_path = config.0.join("library.json");
        let id = format!("sample:{}", place.0.join("dusty.wav").display());
        let open = || {
            let mut studio = Studio::with_sample_rate(48_000);
            studio.settings = AppSettings::load(Some(config.0.clone()));
            studio.sample_roots.clear();
            studio.rescan_library();
            studio.library.marks = Arc::new(Marks::load(&marks_path).0);
            studio.library.marks_path = Some(marks_path.clone());
            studio
        };
        let mut studio = open();
        studio.add_library_place(place.0.clone());
        studio.change_marks(MarkChange::Tags(id.clone(), "lofi".into()));
        // A second window that loaded before the tag was written.
        let mut other = open();
        other.library.marks = Arc::default();
        other.change_marks(MarkChange::Favourite("fx:EQ3".into(), true));
        // Closing the app waits for the save.
        drop(studio);
        drop(other);

        let mut fresh = open();
        fresh.library_settle();
        assert_eq!(fresh.settings.library_places, std::slice::from_ref(&place.0));
        assert_eq!(search_for(&mut fresh, "lofi"), ["dusty"]);
        assert!(fresh.library.marks.favourites.contains("fx:EQ3"));
    }

    #[test]
    fn space_previews_only_a_listed_sample_under_the_pointer_while_stopped() {
        let ctx = egui::Context::default();
        let mut studio = Studio::with_sample_rate(48_000);
        studio.library.panel = Rect::from_min_size(Pos2::ZERO, Vec2::new(250.0, 600.0));
        studio.library_selected = Some("sample:/nowhere/kick.wav".into());
        studio.sample_paths = vec![PathBuf::from("/nowhere/kick.wav")];
        studio.browser_section = BrowserSection::Samples;
        let press = |studio: &mut Studio, at: Pos2| {
            let mut taken = false;
            let input = egui::RawInput {
                events: vec![egui::Event::PointerMoved(at)],
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| taken = studio.library_space_preview(ctx));
            taken
        };
        let inside = Pos2::new(100.0, 100.0);
        assert!(!press(&mut studio, Pos2::new(600.0, 100.0)));
        assert!(press(&mut studio, inside));
        studio.playing = true;
        assert!(!press(&mut studio, inside), "transport keeps the key while playing");
        studio.playing = false;
        studio.browser_section = BrowserSection::Effects;
        assert!(!press(&mut studio, inside), "the sample is not on screen");
        studio.browser_section = BrowserSection::All;
        studio.sample_paths.clear();
        assert!(!press(&mut studio, inside), "the sample is filtered out");
    }

    #[test]
    fn tempo_fields_accept_a_tempo_or_a_range() {
        assert_eq!(parse_bpm_range("120"), Some((119.5, 120.5)));
        assert_eq!(parse_bpm_range(" 140 - 90 "), Some((90.0, 140.0)));
        assert_eq!(parse_bpm_range("90-"), None);
        assert_eq!(parse_bpm_range("nan"), None);
    }

    #[test]
    fn a_library_with_filters_draws_without_growing() {
        let ctx = eg_test_context();
        let place = Place::new("draw");
        place.file("kick 808.wav");
        let mut studio = studio_on(&place);
        studio.browser_ready = true;
        studio.browser_section = BrowserSection::Samples;
        for _ in 0..3 {
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(980.0, 640.0))),
                    ..Default::default()
                },
                |ctx| {
                    studio.studio_browser(ctx);
                    let free = ctx.available_rect();
                    assert!((free.left() - studio.browser_width).abs() <= 2.0, "{free:?}");
                },
            );
        }
        assert!(studio.library.panel.width() > 0.0);
    }

    /// Brief 450 measurement: a 20,000-file library. Scans must finish within
    /// ten seconds; the printed numbers go in the handoff. Frame times are
    /// bounded only in release, where they mean something.
    #[test]
    fn twenty_thousand_files_index_quickly_and_leave_the_window_responsive() {
        let place = Place::new("scale");
        for folder in 0..200 {
            fs::create_dir_all(place.0.join(format!("pack {folder:03}"))).unwrap();
        }
        for n in 0..20_000 {
            place.file(&format!("pack {:03}/kick {n:05} 120bpm Am.wav", n % 200));
        }
        let mut studio = Studio::with_sample_rate(48_000);
        studio.sample_roots = vec![place.0.clone()];
        let started = Instant::now();
        studio.rescan_library();
        studio.library_settle();
        let build = started.elapsed();
        let started = Instant::now();
        studio.rescan_library();
        studio.library_settle();
        let rescan = started.elapsed();
        assert_eq!(studio.sample_count(), 20_000);

        let ctx = eg_test_context();
        studio.browser_ready = true;
        studio.browser_section = BrowserSection::Samples;
        let frame = |studio: &mut Studio| {
            let started = Instant::now();
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1540.0, 940.0))),
                    ..Default::default()
                },
                |ctx| studio.studio_browser(ctx),
            );
            started.elapsed()
        };
        // The first frames build fonts and layout.
        for _ in 0..3 {
            frame(&mut studio);
        }
        let mut frames = Vec::new();
        let mut queries = Vec::new();
        for text in ["k", "ki", "kic", "kick", "kick 1", "kick 19", "kick 199"] {
            studio.search = text.into();
            let started = Instant::now();
            frames.push(frame(&mut studio));
            studio.library_settle();
            queries.push(started.elapsed());
            frames.push(frame(&mut studio));
        }
        // The frame that takes a changed 20,000-file index.
        place.file("pack 000/late.wav");
        studio.rescan_library();
        std::thread::sleep(Duration::from_secs(1));
        frames.push(frame(&mut studio));
        studio.library_settle();
        assert_eq!(studio.sample_count(), 20_001);
        let worst_frame = frames.iter().max().copied().unwrap_or_default();
        let worst_query = queries.iter().max().copied().unwrap_or_default();
        println!(
            "450: build {build:?}, rescan {rescan:?}, worst query {worst_query:?}, worst frame {worst_frame:?}"
        );
        assert!(build < Duration::from_secs(10), "{build:?}");
        assert!(rescan < Duration::from_secs(10), "{rescan:?}");
        if !cfg!(debug_assertions) {
            assert!(worst_frame < Duration::from_millis(4), "{worst_frame:?}");
        }
    }
}
