// SPDX-License-Identifier: GPL-3.0-or-later
// Asking the user for a path without stopping playback, meters or recording.
use crate::file_window::{Answer, FileWindow};

type WindowAnswered = Box<dyn FnOnce(&mut Studio, Answer)>;

/// The one open file window and what to do with its answer.
struct OpenFileWindow {
    window: FileWindow,
    /// The project it was opened for. An answer never reaches another one.
    project: u64,
    answered: WindowAnswered,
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
    fn open_file_window(&mut self, args: &[&str], answered: impl FnOnce(&mut Self, Answer) + 'static) {
        self.open_window_command(Command::new("zenity").args(args), answered);
    }

    fn open_window_command(&mut self, command: &mut Command, answered: impl FnOnce(&mut Self, Answer) + 'static) {
        if self.file_window.is_some() {
            self.status = "finish the open file window first".into();
            return;
        }
        match FileWindow::open(command) {
            Ok(window) => {
                self.file_window = Some(OpenFileWindow {
                    window,
                    project: self.project_generation,
                    answered: Box::new(answered),
                });
            }
            Err(error) => {
                self.error = Some(error);
                self.file_window_abandoned();
            }
        }
    }

    /// Like [`Self::open_file_window`], for windows that return one path.
    fn choose_path(&mut self, args: &[&str], chosen: impl FnOnce(&mut Self, PathBuf) + 'static) {
        self.open_file_window(args, |studio, answer| studio.with_chosen_path(answer, chosen));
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

    fn choose_audio_file(&mut self, chosen: impl FnOnce(&mut Self, PathBuf) + 'static) {
        self.choose_path(
            &[
                "--file-selection",
                "--title=choose an audio file",
                "--file-filter=Audio files | *.wav *.flac *.mp3 *.ogg *.m4a *.aiff",
            ],
            chosen,
        );
    }

    fn choose_project_to_open(&mut self, chosen: impl FnOnce(&mut Self, PathBuf) + 'static) {
        self.choose_path(
            &["--file-selection", "--title=open rusty project", "--file-filter=rusty projects | *.rusty"],
            chosen,
        );
    }

    fn choose_project_to_save(&mut self, chosen: impl FnOnce(&mut Self, PathBuf) + 'static) {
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

    fn choose_folder(&mut self, title: &str, chosen: impl FnOnce(&mut Self, PathBuf) + 'static) {
        self.choose_path(
            &["--file-selection", "--directory", &format!("--title={title}")],
            |studio, path| {
                if path.is_dir() {
                    chosen(studio, path);
                }
            },
        );
    }

    /// Run the answer of a window that has closed. Called once a frame,
    /// between gestures.
    fn poll_file_window(&mut self, ctx: &egui::Context) {
        let Some(open) = &mut self.file_window else { return };
        let Some(answer) = open.window.poll() else {
            ctx.request_repaint_after(Duration::from_millis(50));
            return;
        };
        let open = self.file_window.take().expect("checked above");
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
            studio.with_chosen_path(answer, |studio, path| studio.status = format!("chose {}", path.display()));
        });
    }

    #[test]
    fn the_interface_keeps_running_until_the_path_arrives() {
        let mut studio = Studio::with_sample_rate(48_000);
        ask(&mut studio, "sleep 0.2; echo '/music/ take .wav'");
        studio.poll_file_window(&egui::Context::default());
        assert!(studio.file_window.is_some());
        ask(&mut studio, "echo /music/second.wav");
        assert_eq!(studio.status, "finish the open file window first");
        answer(&mut studio);
        assert_eq!(studio.status, "chose /music/ take .wav");
    }

    #[test]
    fn a_path_chosen_for_a_replaced_project_is_not_used() {
        let mut studio = Studio::with_sample_rate(48_000);
        ask(&mut studio, "echo /music/old.wav");
        assert!(studio.install_unsaved_project(Studio::empty_project()));
        answer(&mut studio);
        assert!(studio.status.starts_with("another project opened"), "{}", studio.status);
    }

    #[test]
    fn a_cancelled_save_also_cancels_the_new_project_waiting_for_it() {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.pending_after_save = Some(NewProjectTarget::Blank);
        ask(&mut studio, "exit 1");
        assert!(studio.pending_after_save.is_some(), "the save window is still open");
        answer(&mut studio);
        assert_eq!(studio.pending_after_save, None);
        assert_eq!(studio.error, None);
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
        assert!(studio.error.as_deref().is_some_and(|error| error.contains("already contains")));
        fs::remove_dir_all(root).unwrap();
    }
}
