// SPDX-License-Identifier: GPL-3.0-or-later
// Asking the user for a path without stopping playback, meters or recording.

use super::*;

pub(super) type WindowAnswered = Box<dyn FnOnce(&mut Studio, Answer)>;

pub(super) const FILE_WINDOW_OPEN: &str =
    "answer the open file window, or press esc here to cancel it";
pub(super) const COPY_MEDIA_CHOICE: &str = "copy media into this project's media folder";
pub(super) const KEEP_EXTERNAL_LINKS_CHOICE: &str = "keep external links";

/// The one open file window and what to do with its answer.
pub(super) struct OpenFileWindow {
    pub(super) window: FileWindow,
    /// The project it was opened for. An answer never reaches another one.
    pub(super) project: u64,
    pub(super) cancelled: bool,
    pub(super) answered: WindowAnswered,
}

/// The path in a chooser's output. Only the final line ending is removed: a
/// name may start or end with spaces.
fn chosen_path(output: &[u8]) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStrExt;
    let output = output.strip_suffix(b"\n").unwrap_or(output);
    (!output.is_empty()).then(|| PathBuf::from(std::ffi::OsStr::from_bytes(output)))
}

impl Studio {
    /// Open a zenity window and run `answered` when it closes.
    pub(super) fn open_file_window(
        &mut self,
        args: &[&str],
        answered: impl FnOnce(&mut Self, Answer) + 'static,
    ) {
        self.open_window_command(Command::new("zenity").args(args), answered);
    }

    fn open_window_command(
        &mut self,
        command: &mut Command,
        answered: impl FnOnce(&mut Self, Answer) + 'static,
    ) {
        if self.file_window.is_some() {
            self.status = FILE_WINDOW_OPEN.into();
            return;
        }
        match FileWindow::open(command) {
            Ok(window) => {
                self.file_window = Some(OpenFileWindow {
                    window,
                    project: self.project_generation,
                    cancelled: false,
                    answered: Box::new(answered),
                });
                self.status = FILE_WINDOW_OPEN.into();
            }
            Err(error) => {
                self.error = Some(error);
                self.file_window_abandoned();
            }
        }
    }

    /// Like [`Self::open_file_window`], for windows that return one path.
    pub(super) fn choose_path(
        &mut self,
        args: &[&str],
        chosen: impl FnOnce(&mut Self, PathBuf) + 'static,
    ) {
        self.open_file_window(args, |studio, answer| {
            studio.with_chosen_path(answer, chosen)
        });
    }

    fn with_chosen_path(&mut self, answer: Answer, chosen: impl FnOnce(&mut Self, PathBuf)) {
        match answer {
            Answer::Confirmed(output) => {
                if let Some(path) = chosen_path(&output) {
                    chosen(self, path);
                }
            }
            Answer::Cancelled => {}
            Answer::Failed(error) => self.error = Some(error),
        }
    }

    /// Only an explicit saved-media choice may start the save. Zenity uses
    /// the same cancellation status for its Cancel button and window close.
    pub(super) fn finish_copy_media_choice(&mut self, path: PathBuf, answer: Answer) {
        match answer {
            Answer::Confirmed(output) => {
                let output = output.strip_suffix(b"\n").unwrap_or(&output);
                if output == COPY_MEDIA_CHOICE.as_bytes() {
                    self.save_project_to(path, Some(true));
                } else if output == KEEP_EXTERNAL_LINKS_CHOICE.as_bytes() {
                    self.save_project_to(path, Some(false));
                } else {
                    self.status = "save cancelled: no media choice selected".into();
                }
            }
            Answer::Cancelled => {}
            Answer::Failed(error) => self.error = Some(error),
        }
    }

    pub(super) fn choose_audio_file(&mut self, chosen: impl FnOnce(&mut Self, PathBuf) + 'static) {
        self.choose_path(
            &[
                "--file-selection",
                "--title=choose an audio file",
                "--file-filter=Audio files | *.wav *.flac *.mp3 *.ogg *.m4a *.aiff",
            ],
            chosen,
        );
    }

    pub(super) fn choose_project_to_open(
        &mut self,
        chosen: impl FnOnce(&mut Self, PathBuf) + 'static,
    ) {
        self.choose_path(
            &[
                "--file-selection",
                "--title=open rusty project",
                "--file-filter=rusty projects | *.rusty",
            ],
            chosen,
        );
    }

    pub(super) fn choose_project_to_save(
        &mut self,
        chosen: impl FnOnce(&mut Self, PathBuf) + 'static,
    ) {
        self.choose_path(
            &[
                "--file-selection",
                "--title=save rusty project",
                "--file-filter=rusty projects | *.rusty",
                "--save",
                "--confirm-overwrite",
                "--filename=untitled.rusty",
            ],
            chosen,
        );
    }

    pub(super) fn choose_folder(
        &mut self,
        title: &str,
        chosen: impl FnOnce(&mut Self, PathBuf) + 'static,
    ) {
        self.choose_path(
            &[
                "--file-selection",
                "--directory",
                &format!("--title={title}"),
            ],
            |studio, path| {
                if path.is_dir() {
                    chosen(studio, path);
                }
            },
        );
    }

    /// While a window is open the interface keeps drawing but takes no new
    /// input, so an answer always finds the project, selection and dialog it
    /// was asked for. Escape closes the window. Releases pass, or a held key
    /// or button would stay down.
    pub(super) fn hold_input_for_file_window(&mut self, input: &mut egui::RawInput) {
        if self.file_window.is_some() {
            input.dropped_files.clear();
            input.hovered_files.clear();
            self.hold_events_for_file_window(&mut input.events);
        }
    }

    pub(super) fn hold_events_for_file_window(&mut self, events: &mut Vec<egui::Event>) {
        let Some(open) = &mut self.file_window else {
            return;
        };
        events.retain(|event| match event {
            egui::Event::Key {
                key: egui::Key::Escape,
                pressed: true,
                ..
            } => {
                open.cancelled = true;
                false
            }
            egui::Event::Key { pressed, .. } | egui::Event::PointerButton { pressed, .. } => {
                !pressed
            }
            egui::Event::PointerMoved(_)
            | egui::Event::PointerGone
            | egui::Event::WindowFocused(_) => true,
            _ => false,
        });
    }

    /// Run the answer of a window that has closed, once a frame. True when
    /// an answer ran.
    pub(super) fn poll_file_window(&mut self, ctx: &egui::Context) -> bool {
        let Some(open) = &mut self.file_window else {
            return false;
        };
        let answer = if open.cancelled {
            Some(Answer::Cancelled)
        } else {
            open.window.poll()
        };
        let answered = answer.is_some();
        if let Some(answer) = answer {
            let open = self.file_window.take().expect("checked above");
            if self.status == FILE_WINDOW_OPEN {
                self.status.clear();
            }
            if open.project == self.project_generation {
                (open.answered)(self, answer);
            } else if matches!(answer, Answer::Confirmed(_)) {
                self.status = "another project opened meanwhile. choose the file again.".into();
            }
            if self.file_window.is_none() {
                self.file_window_abandoned();
            }
            ctx.request_repaint();
        }
        if self.file_window.is_some() {
            repaint::poll(ctx, Duration::from_millis(50));
            // Quitting now would drop a save that is still asking.
            if ctx.input(|input| input.viewport().close_requested()) {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                self.status = FILE_WINDOW_OPEN.into();
            }
        }
        answered
    }

    /// A New Project that waits for a save must not start after a later,
    /// unrelated save if this one was cancelled or refused.
    fn file_window_abandoned(&mut self) {
        if self.save_job.is_none() {
            self.pending_after_save = None;
        }
    }
}

#[cfg(test)]
mod file_window_tests {
    use super::*;

    fn answer(studio: &mut Studio) {
        let ctx = egui::Context::default();
        let started = Instant::now();
        while studio.file_window.is_some() {
            assert!(started.elapsed() < Duration::from_secs(10));
            studio.poll_file_window(&ctx);
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn ask(studio: &mut Studio, script: &str) {
        studio.open_window_command(Command::new("sh").args(["-c", script]), |studio, answer| {
            studio.with_chosen_path(answer, |studio, path| {
                studio.status = format!("chose {}", path.display())
            });
        });
    }

    #[test]
    fn the_interface_keeps_running_until_the_path_arrives() {
        let mut studio = Studio::with_sample_rate(48_000);
        ask(&mut studio, "sleep 0.2; echo '/music/ take .wav'");
        studio.poll_file_window(&egui::Context::default());
        assert!(studio.file_window.is_some());
        ask(&mut studio, "echo /music/second.wav");
        assert_eq!(studio.status, FILE_WINDOW_OPEN);
        answer(&mut studio);
        assert_eq!(studio.status, "chose /music/ take .wav");
    }

    #[test]
    fn a_path_chosen_for_a_replaced_project_is_not_used() {
        let mut studio = Studio::with_sample_rate(48_000);
        ask(&mut studio, "echo /music/old.wav");
        assert!(studio.install_unsaved_project(Studio::empty_project()));
        answer(&mut studio);
        assert!(
            studio.status.starts_with("another project opened"),
            "{}",
            studio.status
        );
    }

    #[test]
    fn input_waits_for_the_window_and_escape_cancels_it() {
        let mut studio = Studio::with_sample_rate(48_000);
        ask(&mut studio, "sleep 30");
        let key = |key, pressed| egui::Event::Key {
            key,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        let mut input = egui::RawInput {
            events: vec![
                key(egui::Key::Delete, true),
                key(egui::Key::A, false),
                egui::Event::Text("x".into()),
            ],
            dropped_files: vec![egui::DroppedFile::default()],
            ..Default::default()
        };
        studio.hold_input_for_file_window(&mut input);
        assert_eq!(input.events, [key(egui::Key::A, false)]);
        assert!(input.dropped_files.is_empty());
        let ctx = egui::Context::default();
        assert!(!studio.poll_file_window(&ctx));
        input.events = vec![key(egui::Key::Escape, true)];
        studio.hold_input_for_file_window(&mut input);
        assert!(studio.poll_file_window(&ctx));
        assert!(studio.file_window.is_none());
        input.events = vec![key(egui::Key::Delete, true)];
        studio.hold_input_for_file_window(&mut input);
        assert_eq!(input.events.len(), 1);
    }

    #[test]
    fn an_answer_arrives_while_a_control_has_keyboard_focus() {
        let ctx = eg_test_context();
        let mut studio = Studio::with_sample_rate(48_000);
        ask(&mut studio, "echo /music/focused.wav");
        let started = Instant::now();
        while studio.file_window.is_some() {
            assert!(started.elapsed() < Duration::from_secs(20));
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                ctx.memory_mut(|memory| memory.request_focus(egui::Id::new("focused control")));
                studio.update_with_drop_release(ctx, None);
            });
        }
        assert_eq!(studio.status, "chose /music/focused.wav");
    }

    #[test]
    fn the_hint_shows_even_when_an_older_message_is_still_there() {
        let ctx = eg_test_context();
        let mut studio = Studio::with_sample_rate(48_000);
        studio.error = Some("a plug-in is off".into());
        ask(&mut studio, "sleep 30");
        let shown = |studio: &mut Studio| {
            let output = ctx.run(egui::RawInput::default(), |ctx| studio.status_bar(ctx));
            let texts = output
                .shapes
                .iter()
                .filter_map(|clipped| match &clipped.shape {
                    egui::Shape::Text(text) => Some(text.galley.text().to_owned()),
                    _ => None,
                });
            texts.collect::<Vec<_>>().join("|")
        };
        let text = shown(&mut studio);
        assert!(
            text.contains(FILE_WINDOW_OPEN) && text.contains("a plug-in is off"),
            "{text}"
        );
        studio.file_window = None;
        assert!(!shown(&mut studio).contains(FILE_WINDOW_OPEN));
    }

    #[test]
    fn a_waiting_track_is_not_added_under_an_open_window() {
        let ctx = eg_test_context();
        let mut studio = Studio::with_sample_rate(48_000);
        studio.capture_devices = None;
        studio.pending_audio_add = Some(PendingAudioAdd {
            group: Some(u64::MAX),
            asking: false,
        });
        ask(&mut studio, "sleep 30");
        let draw = |studio: &mut Studio| {
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                studio.draw_audio_input_prompt(ctx)
            });
        };
        draw(&mut studio);
        assert!(studio.pending_audio_add.is_some());
        studio.file_window = None;
        draw(&mut studio);
        assert!(studio.pending_audio_add.is_none(), "its group is gone");
    }

    #[test]
    fn rusty_stays_open_while_a_save_is_still_asking() {
        let ctx = egui::Context::default();
        let mut studio = Studio::with_sample_rate(48_000);
        ask(&mut studio, "sleep 30");
        let mut input = egui::RawInput::default();
        input
            .viewports
            .entry(egui::ViewportId::ROOT)
            .or_default()
            .events
            .push(egui::ViewportEvent::Close);
        let output = ctx.run(input, |ctx| {
            studio.poll_file_window(ctx);
        });
        let commands = &output.viewport_output[&egui::ViewportId::ROOT].commands;
        assert!(
            commands.contains(&egui::ViewportCommand::CancelClose),
            "{commands:?}"
        );
    }

    #[test]
    fn a_cancelled_save_also_cancels_the_new_project_waiting_for_it() {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.pending_after_save = Some(NewProjectTarget::Blank);
        ask(&mut studio, "exit 1");
        assert!(
            studio.pending_after_save.is_some(),
            "the save window is still open"
        );
        answer(&mut studio);
        assert_eq!(studio.pending_after_save, None);
        assert_eq!(studio.error, None);
    }

    #[test]
    fn copy_media_cancel_failure_and_unselected_answer_do_not_save() {
        let root = std::env::temp_dir().join(format!("rusty-media-cancel-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        for (index, script) in ["exit 1", "exit 5", "exit 0", "sleep 30"]
            .iter()
            .enumerate()
        {
            let path = root.join(format!("project-{index}.rusty"));
            let mut studio = Studio::with_sample_rate(48_000);
            studio.pending_after_save = Some(NewProjectTarget::Blank);
            let target = path.clone();
            studio.open_window_command(
                Command::new("sh").args(["-c", *script]),
                move |studio, answer| studio.finish_copy_media_choice(target, answer),
            );
            if *script == "sleep 30" {
                let mut input = egui::RawInput {
                    events: vec![egui::Event::Key {
                        key: egui::Key::Escape,
                        physical_key: None,
                        pressed: true,
                        repeat: false,
                        modifiers: egui::Modifiers::NONE,
                    }],
                    ..Default::default()
                };
                studio.hold_input_for_file_window(&mut input);
            }
            answer(&mut studio);
            assert!(studio.save_job.is_none());
            assert!(studio.project_path.is_none());
            assert!(studio.pending_after_save.is_none());
            assert!(!path.exists());
            if *script == "exit 5" {
                assert!(studio.error.is_some());
            }
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn both_explicit_media_choices_start_a_save() {
        let root = std::env::temp_dir().join(format!("rusty-media-choice-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        for (index, choice) in [COPY_MEDIA_CHOICE, KEEP_EXTERNAL_LINKS_CHOICE]
            .iter()
            .enumerate()
        {
            let path = root.join(format!("project-{index}.rusty"));
            let mut studio = Studio::with_sample_rate(48_000);
            let output = format!("{choice}\n").into_bytes();
            studio.finish_copy_media_choice(path.clone(), Answer::Confirmed(output));
            studio.wait_for_save();
            assert_eq!(studio.error, None);
            assert_eq!(studio.project_path, Some(path.clone()));
            assert!(path.exists());
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_first_save_asks_about_media_and_then_saves() {
        let root = std::env::temp_dir().join(format!("rusty-first-save-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let mut studio = Studio::with_sample_rate(48_000);
        studio.save_project_to(root.join("song/song.rusty"), Some(false));
        studio.wait_for_save();
        assert_eq!(studio.error, None);
        assert_eq!(studio.project_path, Some(root.join("song/song.rusty")));
        // A project that appeared while the window was open is not replaced.
        fs::write(root.join("taken.rusty"), b"{}").unwrap();
        studio.save_project_to(root.join("taken.rusty"), Some(false));
        assert!(studio.save_job.is_none());
        assert!(
            studio
                .error
                .as_deref()
                .is_some_and(|error| error.contains("already contains"))
        );
        fs::remove_dir_all(root).unwrap();
    }
}
