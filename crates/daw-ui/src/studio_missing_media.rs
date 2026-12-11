// SPDX-License-Identifier: GPL-3.0-or-later
// Missing-media inventory, checksum search and relink. The audio callback
// never sees these files; all work happens on the control thread or a worker.

/// One recursive checksum search. The cancel flag stops a long scan promptly.
struct MediaSearchJob {
    missing: usize,
    cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
    rx: std::sync::mpsc::Receiver<Result<Vec<PathBuf>, String>>,
}

enum MissingAction {
    Search(usize),
    CancelSearch,
    Locate(usize),
    Skip(usize),
    Relink(usize, PathBuf),
}

impl Studio {
    fn missing_media_window(&mut self, ctx: &egui::Context) {
        self.poll_media_search(ctx);
        if !self.show_missing_media || self.missing_media.is_empty() {
            return;
        }
        let mut open = true;
        let mut action = None;
        egui::Window::new("MISSING MEDIA")
            .open(&mut open)
            .collapsible(false)
            .resizable(true)
            .default_width(640.0)
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                ui.label(
                    egui::RichText::new(
                        "The project stays editable. Search a folder by size and checksum, locate one file, or skip to keep the clip silent.",
                    )
                    .font(eg_mono(10.0))
                    .color(EG_ASH),
                );
                ui.add_space(6.0);
                egui::ScrollArea::vertical().max_height(280.0).show(ui, |ui| {
                    for (index, missing) in self.missing_media.iter().enumerate() {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(
                                egui::RichText::new(missing.path.display().to_string())
                                    .font(eg_mono(10.0))
                                    .color(EG_ASH),
                            );
                            if ui
                                .button("Search folder…")
                                .help(
                                    "SEARCH MEDIA",
                                    "Scan a folder recursively for a file with the recorded size and checksums.",
                                )
                                .clicked()
                            {
                                action = Some(MissingAction::Search(index));
                            }
                            if ui
                                .add_enabled(
                                    missing.expected.is_some(),
                                    egui::Button::new("Locate…"),
                                )
                                .on_hover_text(if missing.expected.is_some() {
                                    "Choose one file and verify it against the recorded checksum."
                                } else {
                                    "No checksum was recorded; reimport this file instead."
                                })
                                .clicked()
                            {
                                action = Some(MissingAction::Locate(index));
                            }
                            if ui
                                .button("Skip")
                                .help(
                                    "SKIP MEDIA",
                                    "Keep the reference. The clip shows MISSING and plays silence.",
                                )
                                .clicked()
                            {
                                action = Some(MissingAction::Skip(index));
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
                if let Some(job) = &self.media_search_job {
                    ui.separator();
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(
                            egui::RichText::new(format!(
                                "SEARCHING FOR {}",
                                self.missing_media
                                    .get(job.missing)
                                    .map_or("MEDIA", |missing| missing.path.file_name().and_then(|name| name.to_str()).unwrap_or("MEDIA"))
                            ))
                            .font(eg_mono(10.0))
                            .color(EG_ASH),
                        );
                        if ui.button("Cancel search").clicked() {
                            action = Some(MissingAction::CancelSearch);
                        }
                    });
                }
                if !self.media_search_results.is_empty() {
                    ui.separator();
                    ui.label(
                        egui::RichText::new("VERIFIED MATCHES")
                            .font(eg_mono(10.0))
                            .color(EG_EMBER),
                    );
                    let results = self.media_search_results.clone();
                    for (index, path) in results {
                        if ui.button(path.display().to_string()).clicked() {
                            action = Some(MissingAction::Relink(index, path));
                        }
                    }
                }
                if self
                    .missing_media
                    .iter()
                    .all(|missing| missing.expected.is_none())
                {
                    ui.add_space(4.0);
                    ui.label(
                        egui::RichText::new(
                            "No checksums were recorded for these files. Skip them and reimport the audio.",
                        )
                        .font(eg_mono(9.0))
                        .color(EG_SMOKE),
                    );
                }
            });
        match action {
            Some(MissingAction::Search(index)) => self.search_missing_media(index),
            Some(MissingAction::CancelSearch) => {
                self.cancel_media_search();
                self.status = "Media search cancelled".into();
            }
            Some(MissingAction::Locate(index)) => {
                if let Some(path) = Self::pick_path(false, true) {
                    self.relink_missing_media(index, path);
                }
            }
            Some(MissingAction::Skip(index)) => self.skip_missing_media(index),
            Some(MissingAction::Relink(index, path)) => {
                self.relink_missing_media(index, path)
            }
            None => {}
        }
        if !open {
            self.show_missing_media = false;
            self.cancel_media_search();
        }
    }

    fn search_missing_media(&mut self, index: usize) {
        let Some(missing) = self.missing_media.get(index) else {
            return;
        };
        let Some(expected) = missing.expected.clone() else {
            self.error = Some(
                "No checksum is recorded for this file. Skip it and reimport the audio.".into(),
            );
            return;
        };
        let Some(root) = pick_folder("Search for missing media") else {
            return;
        };
        self.cancel_media_search();
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let worker_cancel = std::sync::Arc::clone(&cancel);
        let searched = root.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::Builder::new()
            .name("rusty-media-search".into())
            .spawn(move || {
                let result = crate::project_media::find_matches(&searched, &expected, || {
                    worker_cancel.load(std::sync::atomic::Ordering::Relaxed)
                });
                let _ = tx.send(result);
            })
            .map_err(|error| {
                self.error = Some(format!("Start media search: {error}"));
            })
            .ok();
        self.media_search_job = Some(MediaSearchJob {
            missing: index,
            cancel,
            rx,
        });
        self.status = format!("Searching {}…", root.display());
    }

    fn poll_media_search(&mut self, ctx: &egui::Context) {
        let Some(job) = &self.media_search_job else {
            return;
        };
        match job.rx.try_recv() {
            Ok(Ok(matches)) => {
                let index = job.missing;
                self.media_search_job = None;
                match matches.as_slice() {
                    [] => {
                        self.error = Some(
                            "No checksum-verified match was found in that folder.".into(),
                        );
                    }
                    [path] => self.relink_missing_media(index, path.clone()),
                    _ => {
                        self.media_search_results = matches
                            .into_iter()
                            .map(|path| (index, path))
                            .collect();
                        self.status = "Several verified matches; choose one".into();
                    }
                }
            }
            Ok(Err(error)) => {
                self.media_search_job = None;
                self.error = Some(error);
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                ctx.request_repaint_after(std::time::Duration::from_millis(100));
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.media_search_job = None;
                self.error = Some("The media search stopped unexpectedly.".into());
            }
        }
    }

    fn cancel_media_search(&mut self) {
        if let Some(job) = self.media_search_job.take() {
            job.cancel
                .store(true, std::sync::atomic::Ordering::Relaxed);
        }
    }

    fn skip_missing_media(&mut self, index: usize) {
        if index >= self.missing_media.len() {
            return;
        }
        let missing = self.missing_media.remove(index);
        self.media_search_results.clear();
        self.status = format!("Skipped {}", missing.path.display());
        if self.missing_media.is_empty() {
            self.show_missing_media = false;
            self.cancel_media_search();
            self.error = None;
        }
    }

    fn relink_missing_media(&mut self, index: usize, candidate: PathBuf) {
        let Some(missing) = self.missing_media.get(index).cloned() else {
            return;
        };
        let Some(expected) = missing.expected.as_ref() else {
            self.error = Some(
                "No checksum is recorded for this file. Skip it and reimport the audio.".into(),
            );
            return;
        };
        if let Err(error) = crate::project_media::verify_candidate(&candidate, expected) {
            self.error = Some(error);
            return;
        }
        if let Err(error) = self.decode_cached(&candidate) {
            self.error = Some(error);
            return;
        }
        if !crate::project_media::replace_project_reference(
            &mut self.project,
            &missing.path,
            &candidate,
        ) {
            self.error = Some("The project no longer references this file.".into());
            return;
        }
        self.missing_media.remove(index);
        self.media_search_results.clear();
        self.dirty = true;
        self.fx_rebuild_pending = true;
        self.status = format!("Relinked {}", candidate.display());
        if self.missing_media.is_empty() {
            self.show_missing_media = false;
            self.cancel_media_search();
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
}
