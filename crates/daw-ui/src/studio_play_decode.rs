// SPDX-License-Identifier: GPL-3.0-or-later
//! Decode missing audio before a transport start, away from the interface
//! thread.
//!
//! Play, Record and the monitor graph compile every audio clip. A file that is
//! not in the media cache yet, as after a sample rate change, used to be decoded
//! inside that compile. Those requests now wait in the same place as for
//! plug-ins (`studio_plugin_start.rs`), so Stop, Pause, a project switch and a
//! second press behave alike for both.
//!
//! What holds:
//! - A decoded file only fills the media cache. The waiting request compiles
//!   the project as it is when it runs, so no edit is lost.
//! - The files still needed are worked out again every frame.
//! - A result for another project or sample rate is never used.
//! - A file that fails to decode is not tried again by the compile that follows,
//!   and its clips are silent. The next Play tries it again.
//! - A file that does not exist is not waited for: it fails at once.

use super::*;

pub(super) const LOADING: &str = "loading audio…";

struct Decoded {
    path: PathBuf,
    result: Result<PreparedAudio, String>,
    /// Comes with the last file, so no frame can use every file and miss it.
    loader: Option<Box<MediaLoader>>,
}

struct DecodeJob {
    receiver: Receiver<Decoded>,
    cancel: Arc<AtomicBool>,
    project: u64,
    rate: u32,
    paths: Vec<PathBuf>,
}

impl Drop for DecodeJob {
    /// The worker stops after the file it is on.
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
    }
}

#[derive(Default)]
pub(super) struct PlayDecode {
    job: Option<DecodeJob>,
    /// Files that would not decode, with the reason.
    pub(super) failed: HashMap<PathBuf, String>,
}

impl PlayDecode {
    pub(super) fn working(&self) -> bool {
        self.job.is_some()
    }
}

fn spawn_decode(
    loader: MediaLoader,
    paths: Vec<PathBuf>,
    project: u64,
    rate: u32,
) -> Option<DecodeJob> {
    let (sender, receiver) = mpsc::channel();
    let cancel = Arc::new(AtomicBool::new(false));
    let cancelled = Arc::clone(&cancel);
    let work = paths.clone();
    std::thread::Builder::new()
        .name("rusty-play-decode".into())
        .spawn(move || {
            let mut loader = loader;
            let mut work = work.into_iter().peekable();
            while let Some(path) = work.next() {
                if cancelled.load(Ordering::Acquire) {
                    return;
                }
                #[cfg(test)]
                wait_test_media_prep_gate(&path);
                let result = Studio::prepare_audio_file(&mut loader, &path, rate);
                let last = work.peek().is_none();
                let done = last.then(|| {
                    let empty = loader.worker_clone();
                    Box::new(std::mem::replace(&mut loader, empty))
                });
                let decoded = Decoded {
                    path,
                    result,
                    loader: done,
                };
                if sender.send(decoded).is_err() {
                    return;
                }
            }
        })
        .ok()?;
    Some(DecodeJob {
        receiver,
        cancel,
        project,
        rate,
        paths,
    })
}

impl Studio {
    /// The audio files a compile of `view` would have to decode.
    fn undecoded_media(&self, view: View, failed: &HashMap<PathBuf, String>) -> Vec<PathBuf> {
        // A prepared publication graph brings its own media.
        if self.prepared_live_media_override.is_some() {
            return Vec::new();
        }
        let session = view == View::Session;
        let mut paths = Vec::new();
        for track in &self.project.tracks {
            if !session && let Some(frozen) = &track.frozen {
                // Its render plays instead of its clips.
                paths.push(self.frozen_media_path(frozen));
                continue;
            }
            for clip in track.playback_clips(session) {
                if let ClipKind::Audio(audio) = &clip.kind {
                    paths.push(audio.source.clone());
                }
            }
        }
        paths.sort_unstable();
        paths.dedup();
        paths.retain(|path| {
            !failed.contains_key(path)
                && self
                    .media
                    .get(path)
                    .is_none_or(|media| media.asset.id().sample_rate.get() != self.sample_rate)
                && path.is_file()
        });
        paths
    }

    /// Take what the worker has finished.
    fn receive_decoded_media(&mut self, decode: &mut PlayDecode) {
        let Some(job) = decode.job.take() else {
            return;
        };
        if job.project != self.project_generation || job.rate != self.sample_rate {
            return;
        }
        loop {
            match job.receiver.try_recv() {
                Ok(Decoded {
                    path,
                    result,
                    loader,
                }) => {
                    match result {
                        Ok(prepared) => self.commit_decoded(&path, prepared),
                        Err(reason) => {
                            decode.failed.insert(path, reason);
                        }
                    }
                    if let Some(loader) = loader {
                        self.media_loader.merge_worker(*loader);
                        return;
                    }
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    for path in &job.paths {
                        if !self.media.contains_key(path) {
                            decode
                                .failed
                                .entry(path.clone())
                                .or_insert_with(|| "the audio load stopped".into());
                        }
                    }
                    return;
                }
            }
        }
        decode.job = Some(job);
    }

    /// True when a compile of `view` has no audio left to decode. Otherwise
    /// the missing files are being loaded.
    pub(super) fn media_ready(&mut self, view: View, decode: &mut PlayDecode) -> bool {
        self.receive_decoded_media(decode);
        let missing = self.undecoded_media(view, &decode.failed);
        if missing.is_empty() {
            decode.job = None;
            return true;
        }
        if decode.job.is_none() {
            decode.job = spawn_decode(
                self.media_loader.worker_clone(),
                missing,
                self.project_generation,
                self.sample_rate,
            );
        }
        // Without a worker the compile decodes, as before.
        decode.job.is_none()
    }

    /// Say which clips the started transport leaves silent.
    pub(super) fn report_undecoded_media(&mut self, failed: &HashMap<PathBuf, String>) {
        let Some(reason) = failed.values().min() else {
            return;
        };
        if self.error.is_none() {
            self.error = Some(format!(
                "could not load {} audio file(s), their clips are silent. {reason}",
                failed.len()
            ));
        }
    }
}

#[cfg(test)]
#[path = "studio_play_decode_tests.rs"]
mod play_decode_tests;
