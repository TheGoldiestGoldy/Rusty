// SPDX-License-Identifier: GPL-3.0-or-later
// Missing-media inventory, checksum search and relink. The audio callback
// never sees these files; all work happens on the control thread or a worker.

use super::*;

/// One recursive checksum search. The cancel flag stops a long scan promptly.
/// The searched file is identified by path, never by list position, so a Skip
/// or Locate on another row cannot redirect the finished search.
struct MediaSearchJob {
    missing: PathBuf,
    cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
    rx: std::sync::mpsc::Receiver<Result<Vec<PathBuf>, String>>,
}

enum MissingAction {
    Search(PathBuf),
    CancelSearch,
    Locate(PathBuf),
    Skip(PathBuf),
    Relink(PathBuf, PathBuf),
}

/// The files the open project could not load, and the search for them.
#[derive(Default)]
pub(super) struct MissingMediaState {
    /// Files that failed to decode on open. Their references stay untouched
    /// until the user relinks a checksum-verified candidate or skips them.
    files: Vec<crate::project_media::MissingMedia>,
    open: bool,
    /// A recursive search for one missing file, on a worker thread.
    search_job: Option<MediaSearchJob>,
    /// Verified candidates offered after a search (missing path, candidate).
    results: Vec<(PathBuf, PathBuf)>,
}

impl MissingMediaState {
    /// Take the list of a newly installed project. The outgoing search and its
    /// matches are dropped, so an old result cannot reach the new project.
    pub(super) fn load(&mut self, files: Vec<crate::project_media::MissingMedia>) {
        self.files = files;
        self.open = !self.files.is_empty();
        self.search_job = None;
        self.results.clear();
    }

    pub(super) fn files(&self) -> &[crate::project_media::MissingMedia] {
        &self.files
    }

    /// Whether the window was asked for and not yet closed.
    pub(super) fn is_open(&self) -> bool {
        self.open
    }

    fn find(&self, missing: &Path) -> Option<&crate::project_media::MissingMedia> {
        self.files.iter().find(|entry| entry.path == missing)
    }

    /// Draw the window and report what the user asked for.
    fn window(&self, ctx: &egui::Context, open: &mut bool) -> Option<MissingAction> {
        let mut action = None;
        eg_window("missing media")
            .open(open)
            .collapsible(false)
            .resizable(true)
            .default_width(640.0)
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                ui.label(
                    egui::RichText::new(
                        "the project stays editable. search a folder by size and checksum, or skip to keep the clip silent.",
                    )
                    .font(eg_mono(10.0))
                    .color(EG_ASH),
                );
                ui.add_space(6.0);
                egui::ScrollArea::vertical().max_height(280.0).show(ui, |ui| {
                    for missing in &self.files {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(
                                egui::RichText::new(missing.path.display().to_string())
                                    .font(eg_mono(10.0))
                                    .color(EG_ASH),
                            );
                            if ui
                                .button("search folder…")
                                .help(
                                    "SEARCH MEDIA",
                                    "scan a folder recursively for a file with the recorded size and checksums.",
                                )
                                .clicked()
                            {
                                action = Some(MissingAction::Search(missing.path.clone()));
                            }
                            if ui
                                .add_enabled(
                                    missing.expected.is_some(),
                                    egui::Button::new("locate…"),
                                )
                                .on_hover_text(if missing.expected.is_some() {
                                    "choose one file and verify it against the recorded checksum."
                                } else {
                                    "no checksum recorded. reimport this file."
                                })
                                .clicked()
                            {
                                action = Some(MissingAction::Locate(missing.path.clone()));
                            }
                            if ui
                                .button("skip")
                                .help(
                                    "SKIP MEDIA",
                                    "keep the reference. the clip shows missing and plays silence.",
                                )
                                .clicked()
                            {
                                action = Some(MissingAction::Skip(missing.path.clone()));
                            }
                        });
                        ui.label(
                            egui::RichText::new(&missing.reason)
                                .font(eg_mono(9.0))
                                .color(EG_SMOKE),
                        );
                        ui.add_space(2.0);
                    }
                });
                if let Some(job) = &self.search_job {
                    ui.separator();
                    ui.horizontal(|ui| {
                        ui.label(
                            egui::RichText::new(format!(
                                "SEARCHING FOR {}",
                                job.missing
                                    .file_name()
                                    .and_then(|name| name.to_str())
                                    .unwrap_or("MEDIA")
                            ))
                            .font(eg_mono(10.0))
                            .color(EG_ASH),
                        );
                        if ui.button("stop search").clicked() {
                            action = Some(MissingAction::CancelSearch);
                        }
                    });
                }
                if !self.results.is_empty() {
                    ui.separator();
                    ui.label(
                        egui::RichText::new("matches")
                            .font(eg_mono(10.0))
                            .color(EG_EMBER),
                    );
                    let results = self.results.clone();
                    for (missing, path) in results {
                        if ui.button(path.display().to_string()).clicked() {
                            action = Some(MissingAction::Relink(missing, path));
                        }
                    }
                }
                if self
                    .files
                    .iter()
                    .all(|missing| missing.expected.is_none())
                {
                    ui.add_space(4.0);
                    ui.label(
                        egui::RichText::new(
                            "no checksums recorded. skip and reimport these files.",
                        )
                        .font(eg_mono(9.0))
                        .color(EG_SMOKE),
                    );
                }
            });
        action
    }

    /// Search `root` for `expected` on a worker thread, replacing any search.
    /// Returns why the worker could not start.
    fn start_search(
        &mut self,
        missing: PathBuf,
        expected: crate::project_media::MediaAsset,
        root: PathBuf,
    ) -> Option<String> {
        self.cancel_search();
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let worker_cancel = std::sync::Arc::clone(&cancel);
        let (tx, rx) = std::sync::mpsc::channel();
        let started = std::thread::Builder::new()
            .name("rusty-media-search".into())
            .spawn(move || {
                let result = crate::project_media::find_matches(&root, &expected, || {
                    worker_cancel.load(std::sync::atomic::Ordering::Relaxed)
                });
                let _ = tx.send(result);
            });
        self.search_job = Some(MediaSearchJob {
            missing,
            cancel,
            rx,
        });
        started
            .err()
            .map(|error| format!("start media search: {error}"))
    }

    /// Collect a finished search. A single verified match is returned as
    /// (missing path, candidate) for the caller to relink.
    fn poll_search(
        &mut self,
        ctx: &egui::Context,
        status: &mut String,
        error: &mut Option<String>,
    ) -> Option<(PathBuf, PathBuf)> {
        let job = self.search_job.as_ref()?;
        match job.rx.try_recv() {
            Ok(Ok(matches)) => {
                let missing = job.missing.clone();
                self.search_job = None;
                if self.find(&missing).is_none() {
                    *status = "the missing list changed. search discarded.".into();
                    return None;
                }
                match matches.as_slice() {
                    [] => {
                        *error = Some("no verified match in that folder.".into());
                    }
                    [path] => return Some((missing, path.clone())),
                    _ => {
                        self.results = matches
                            .into_iter()
                            .map(|path| (missing.clone(), path))
                            .collect();
                        *status = "several matches. choose one.".into();
                    }
                }
            }
            Ok(Err(failed)) => {
                self.search_job = None;
                *error = Some(failed);
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                ctx.request_repaint_after(std::time::Duration::from_millis(100));
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.search_job = None;
                *error = Some("the media search stopped unexpectedly.".into());
            }
        }
        None
    }

    fn cancel_search(&mut self) {
        if let Some(job) = self.search_job.take() {
            job.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        }
    }

    fn close(&mut self) {
        self.open = false;
        self.cancel_search();
    }

    /// Take one file off the list. Offered matches are cleared, and the window
    /// closes with the last file.
    fn remove(&mut self, missing: &Path) -> Option<crate::project_media::MissingMedia> {
        let index = self.files.iter().position(|entry| entry.path == missing)?;
        let removed = self.files.remove(index);
        self.results.clear();
        if self.files.is_empty() {
            self.close();
        }
        Some(removed)
    }
}

impl Studio {
    pub(super) fn missing_media_window(&mut self, ctx: &egui::Context) {
        self.poll_media_search(ctx);
        if !self.missing_media.is_open() || self.missing_media.files().is_empty() {
            return;
        }
        let mut open = true;
        let action = self.missing_media.window(ctx, &mut open);
        match action {
            Some(MissingAction::Search(missing)) => self.search_missing_media(missing),
            Some(MissingAction::CancelSearch) => {
                self.missing_media.cancel_search();
                self.status = "media search cancelled".into();
            }
            Some(MissingAction::Locate(missing)) => {
                self.choose_audio_file(move |studio, path| {
                    studio.relink_missing_media(&missing, path)
                });
            }
            Some(MissingAction::Skip(missing)) => self.skip_missing_media(&missing),
            Some(MissingAction::Relink(missing, path)) => self.relink_missing_media(&missing, path),
            None => {}
        }
        if !open {
            self.missing_media.close();
        }
    }

    fn search_missing_media(&mut self, missing: PathBuf) {
        if self.missing_media_checksum(&missing).is_some() {
            self.choose_folder("search for missing media", move |studio, root| {
                studio.search_missing_media_in(missing, root);
            });
        }
    }

    fn missing_media_checksum(
        &mut self,
        missing: &Path,
    ) -> Option<crate::project_media::MediaAsset> {
        let expected = self
            .missing_media
            .find(missing)
            .and_then(|entry| entry.expected.clone());
        if expected.is_none() {
            self.error = Some("no checksum recorded. skip and reimport this file.".into());
        }
        expected
    }

    fn search_missing_media_in(&mut self, missing: PathBuf, root: PathBuf) {
        let Some(expected) = self.missing_media_checksum(&missing) else {
            return;
        };
        let searching = format!("searching {}…", root.display());
        if let Some(error) = self.missing_media.start_search(missing, expected, root) {
            self.error = Some(error);
        }
        self.status = searching;
    }

    fn poll_media_search(&mut self, ctx: &egui::Context) {
        let found = self
            .missing_media
            .poll_search(ctx, &mut self.status, &mut self.error);
        if let Some((missing, path)) = found {
            self.relink_missing_media(&missing, path);
        }
    }

    fn skip_missing_media(&mut self, missing: &Path) {
        let Some(missing) = self.missing_media.remove(missing) else {
            return;
        };
        self.status = format!("skipped {}", missing.path.display());
        if self.missing_media.files().is_empty() {
            self.error = None;
        }
    }

    pub(super) fn relink_missing_media(&mut self, missing: &Path, candidate: PathBuf) {
        let Some(missing) = self.missing_media.find(missing).cloned() else {
            return;
        };
        let Some(expected) = missing.expected.as_ref() else {
            self.error = Some("no checksum recorded. skip and reimport this file.".into());
            return;
        };
        if let Err(error) = crate::project_media::verify_candidate(&candidate, expected) {
            self.error = Some(error);
            return;
        }
        let impulse =
            crate::project_media::impulse_paths(&self.project).any(|path| path == missing.path);
        let candidate = if impulse {
            let Some(project) = &self.project_path else {
                self.error = Some("save the project before relinking its impulse response".into());
                return;
            };
            let staged = crate::project_media::stage_impulse_response(project, &candidate)
                .and_then(|path| {
                    crate::project_media::verify_candidate(&path, expected)?;
                    Ok(path)
                });
            let Some(path) = self.apply_error(staged) else {
                return;
            };
            path
        } else {
            candidate
        };
        if !impulse && let Err(error) = self.decode_cached(&candidate) {
            self.error = Some(error);
            return;
        }
        if !crate::project_media::replace_project_reference(
            &mut self.project,
            &missing.path,
            &candidate,
        ) {
            self.error = Some("the project no longer references this file.".into());
            return;
        }
        self.missing_media.remove(&missing.path);
        self.dirty = true;
        self.fx_rebuild_pending = true;
        self.status = format!("relinked {}", candidate.display());
        if self.missing_media.files().is_empty() {
            self.error = None;
        }
    }
}

#[cfg(test)]
mod missing_media_tests {
    use super::*;

    #[test]
    fn relink_rejects_a_file_that_does_not_match_the_recorded_checksum() {
        let temp = std::env::temp_dir().join(format!(
            "rusty-relink-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&temp).unwrap();
        let good = temp.join("good.wav");
        std::fs::write(&good, b"verified media").unwrap();
        let fingerprint = crate::project_media::fingerprint(&good).unwrap();
        let expected = crate::project_media::MediaAsset {
            path: PathBuf::from("media/good.wav"),
            size_bytes: fingerprint.size_bytes,
            quick_xxh3: fingerprint.quick_xxh3.clone(),
            full_xxh3_128: fingerprint.full_xxh3_128.clone(),
        };
        assert!(crate::project_media::verify_candidate(&good, &expected).is_ok());
        let wrong = temp.join("wrong.wav");
        std::fs::write(&wrong, b"different media").unwrap();
        assert!(crate::project_media::verify_candidate(&wrong, &expected).is_err());
        let _ = std::fs::remove_dir_all(&temp);
    }

    #[test]
    fn an_old_search_result_never_lands_in_a_newly_installed_project() {
        let dir = std::env::temp_dir().join(format!("rusty-stale-search-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let source = dir.join("gone.wav");
        let candidate = dir.join("found.wav");
        let mut wav = hound::WavWriter::create(
            &candidate,
            hound::WavSpec {
                channels: 1,
                sample_rate: 48_000,
                bits_per_sample: 32,
                sample_format: hound::SampleFormat::Float,
            },
        )
        .unwrap();
        for _ in 0..64 {
            wav.write_sample(0.25_f32).unwrap();
        }
        wav.finalize().unwrap();
        let fingerprint = crate::project_media::fingerprint(&candidate).unwrap();
        let missing = crate::project_media::MissingMedia {
            path: source.clone(),
            reason: "gone".into(),
            expected: Some(crate::project_media::MediaAsset {
                path: source.clone(),
                size_bytes: fingerprint.size_bytes,
                quick_xxh3: fingerprint.quick_xxh3,
                full_xxh3_128: fingerprint.full_xxh3_128,
            }),
        };
        // Both projects reference the same missing file, so a stale result
        // would pass every check in relink if it survived the install.
        let mut project = Project::new("Song", daw_core::time::Tempo::default());
        let mut track = daw_core::Track::new(1, "Audio", daw_core::TrackKind::Audio);
        track.clips.push(daw_core::Clip {
            id: 2,
            start: daw_core::time::MusicalTime::ZERO,
            duration: daw_core::time::MusicalTime::from_ticks(daw_core::time::PPQ),
            kind: ClipKind::Audio(daw_core::AudioClip::new(source.clone())),
            scale_override: None,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
            groove: None,
            color: None,
        });
        project.tracks.push(track);

        let mut studio = Studio::with_sample_rate(48_000);
        assert!(studio.install_project_at(
            None,
            project.clone(),
            HashMap::new(),
            vec![missing.clone()]
        ));
        // A finished search waiting to be polled, and matches from before it.
        let (tx, rx) = std::sync::mpsc::channel();
        tx.send(Ok(vec![candidate.clone()])).unwrap();
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        studio.missing_media.search_job = Some(MediaSearchJob {
            missing: source.clone(),
            cancel: std::sync::Arc::clone(&cancel),
            rx,
        });
        studio.missing_media.results = vec![(source.clone(), candidate.clone())];

        assert!(!cancel.load(std::sync::atomic::Ordering::Relaxed));
        assert!(studio.install_project_at(None, project, HashMap::new(), vec![missing]));
        assert!(cancel.load(std::sync::atomic::Ordering::Relaxed));
        assert!(studio.missing_media.results.is_empty());
        studio.poll_media_search(&egui::Context::default());

        assert!(matches!(
            &studio.project.tracks[0].clips[0].kind,
            ClipKind::Audio(audio) if audio.source == source
        ));
        assert_eq!(studio.missing_media.files().len(), 1);
        assert!(studio.missing_media.search_job.is_none());
        assert!(!studio.dirty);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
