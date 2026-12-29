// SPDX-License-Identifier: GPL-3.0-or-later

use std::collections::HashMap;
use std::fmt::Write as _;
use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{self, Read, Seek, Write};
use std::num::NonZeroU32;
use std::os::unix::fs::{FileExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};

use daw_core::preview::Sha256;

use crate::audio_file::{AudioLoadError, MAX_FRAMES, decode_open_file_to_chunks, decode_to_source};
use crate::graph::{Source, StereoFrame};

use super::pcm::{BlockingReader, CheckedPcm, FRAME_BYTES, FileVersion, decode_frame};
use super::{AssetId, FinalizedRecording, PeakFile, ResidentAsset, peaks};

const HEAD_SECONDS: u64 = 2;
const RESIDENT_SECONDS: u32 = 30;

/// One-run override of the saved streaming preference: unset follows the
/// saved setting, `0` keeps everything resident and `1` forces streaming.
fn streaming_choice(setting_enabled: bool, override_value: Option<&std::ffi::OsStr>) -> bool {
    match override_value {
        Some(value) if value == "0" => false,
        Some(value) if value == "1" => true,
        _ => setting_enabled,
    }
}
pub(super) const IO_BYTES: usize = 64 * 1024;
const MANIFEST_MAGIC: &[u8; 4] = b"RMC3";
const MANIFEST_BYTES: usize = 112;

#[derive(Debug)]
pub enum AudioAsset {
    Resident(Arc<ResidentAsset>),
    Streamed(Arc<StreamedAsset>),
}

impl AudioAsset {
    pub fn id(&self) -> AssetId {
        match self {
            Self::Resident(asset) => asset.id,
            Self::Streamed(asset) => asset.id,
        }
    }

    pub fn frame_count(&self) -> u64 {
        match self {
            Self::Resident(asset) => asset.frames.len() as u64,
            Self::Streamed(asset) => asset.frames,
        }
    }

    /// Retained PCM for this shared asset, including its live prepared windows.
    /// Call from the control thread. Peaks live on disk and are counted separately.
    pub fn retained_pcm_bytes(&self) -> io::Result<usize> {
        match self {
            Self::Resident(asset) => Ok(std::mem::size_of_val(asset.frames.as_ref())),
            Self::Streamed(asset) => asset.retained_pcm_bytes(),
        }
    }
}

#[derive(Debug)]
pub struct StreamedAsset {
    pub id: AssetId,
    frames: u64,
    pcm: Arc<CheckedPcm>,
    publication: Option<CacheVersions>,
    head: Arc<SampleWindow>,
    peaks: PeakFile,
}

#[derive(Debug)]
struct PreparedWindows {
    windows: Mutex<HashMap<u64, Weak<SampleWindow>>>,
}

/// A prepared immutable span of stereo PCM. The buffer drops with the last
/// strong handle even when a sharing table still retains a weak entry.
#[derive(Debug)]
pub struct SampleWindow {
    frames: Box<[StereoFrame]>,
    // Each live window keeps its per-asset index discoverable across reloads.
    // The index holds only weak references back to the windows.
    prepared: Arc<PreparedWindows>,
}

impl SampleWindow {
    pub fn frames(&self) -> &[StereoFrame] {
        &self.frames
    }
}

impl std::ops::Deref for SampleWindow {
    type Target = [StereoFrame];

    fn deref(&self) -> &[StereoFrame] {
        self.frames()
    }
}

impl StreamedAsset {
    /// Total decoded frames of the source at the session rate.
    pub fn source_frame_count(&self) -> u64 {
        self.frames
    }
}

impl StreamedAsset {
    fn new(
        id: AssetId,
        frames: u64,
        pcm: CheckedPcm,
        peaks: PeakFile,
        publication: Option<CacheVersions>,
    ) -> io::Result<Arc<Self>> {
        // File descriptors belong to the app, even during a graph build.
        // Only prepared sample windows and the voice ring cross the fork.
        crate::process::app_only(|| {
            let pcm = Arc::new(pcm);
            let prepared = PreparedWindows::for_asset(id)?;
            let head = prepared.window(&pcm, frames, 0, id.sample_rate)?;
            Ok(Arc::new(Self {
                id,
                frames,
                pcm,
                publication,
                head,
                peaks,
            }))
        })
    }

    pub fn head(&self) -> &Arc<SampleWindow> {
        &self.head
    }

    pub fn peaks(&self) -> &PeakFile {
        &self.peaks
    }

    /// Prepare a window for a source offset or loop start. Requests at or
    /// beyond EOF return `None`. Share the buffer for repeated live requests.
    pub fn prepare_window(&self, start: u64) -> io::Result<Option<Arc<SampleWindow>>> {
        if start >= self.frames {
            return Ok(None);
        }
        self.pcm.verify_version()?;
        self.head
            .prepared
            .window(&self.pcm, self.frames, start, self.id.sample_rate)
            .map(Some)
    }

    fn retained_pcm_bytes(&self) -> io::Result<usize> {
        let windows = self
            .head
            .prepared
            .windows
            .lock()
            .map_err(|_| io::Error::other("poisoned media windows"))?;
        windows
            .values()
            .filter_map(Weak::upgrade)
            .try_fold(0usize, |total, window| {
                total
                    .checked_add(std::mem::size_of_val(window.frames()))
                    .ok_or_else(|| io::Error::other("media window size overflow"))
            })
    }

    /// Materialize PCM for existing resident-only callers on a control or
    /// offline thread. Keep the same size limit as the resident decoder.
    pub fn read_resident_frames(&self) -> Result<Arc<[StereoFrame]>, AudioLoadError> {
        let count = usize::try_from(self.frames)
            .ok()
            .filter(|&count| count <= MAX_FRAMES)
            .ok_or(AudioLoadError::TooLong)?;
        let mut pcm = Vec::new();
        pcm.try_reserve_exact(count).map_err(io::Error::other)?;
        pcm.resize(count, StereoFrame::ZERO);
        if self.blocking_reader()?.read_at(0, &mut pcm)? != count {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "short media cache").into());
        }
        Ok(crate::process::shared(|| pcm.into()))
    }

    /// Open an independent blocking reader for offline/control use. The file
    /// descriptor continues to refer to the validated PCM after cache replacement.
    pub fn blocking_reader(&self) -> io::Result<BlockingReader> {
        self.pcm.verify_version()?;
        Ok(BlockingReader::new(Arc::clone(&self.pcm)))
    }
}

impl PreparedWindows {
    fn for_asset(id: AssetId) -> io::Result<Arc<Self>> {
        static PREPARED: OnceLock<Mutex<HashMap<AssetId, Weak<PreparedWindows>>>> = OnceLock::new();
        let mut prepared = PREPARED
            .get_or_init(Mutex::default)
            .lock()
            .map_err(|_| io::Error::other("poisoned shared media windows"))?;
        if let Some(index) = prepared.get(&id).and_then(Weak::upgrade) {
            return Ok(index);
        }
        prepared.retain(|_, entry| entry.strong_count() > 0);
        let index = crate::process::shared(|| {
            Arc::new(Self {
                windows: Mutex::default(),
            })
        });
        prepared.insert(id, Arc::downgrade(&index));
        Ok(index)
    }

    fn window(
        self: &Arc<Self>,
        pcm: &Arc<CheckedPcm>,
        frames: u64,
        start: u64,
        sample_rate: NonZeroU32,
    ) -> io::Result<Arc<SampleWindow>> {
        let _shared = crate::process::shared_scope();
        let mut windows = self
            .windows
            .lock()
            .map_err(|_| io::Error::other("poisoned media windows"))?;
        if let Some(window) = windows.get(&start).and_then(Weak::upgrade) {
            return Ok(window);
        }
        windows.retain(|_, window| window.strong_count() > 0);
        let count = frames
            .saturating_sub(start)
            .min(HEAD_SECONDS * u64::from(sample_rate.get()));
        let count = usize::try_from(count)
            .map_err(|_| invalid_cache("media window exceeds address space"))?;
        let mut frames = vec![StereoFrame::ZERO; count];
        BlockingReader::new(Arc::clone(pcm)).read_at(start, &mut frames)?;
        let window = Arc::new(SampleWindow {
            frames: frames.into_boxed_slice(),
            prepared: Arc::clone(self),
        });
        windows.insert(start, Arc::downgrade(&window));
        Ok(window)
    }
}

pub(super) fn read_pcm(
    pcm: &File,
    frames: u64,
    start: u64,
    output: &mut [StereoFrame],
    scratch: &mut [u8],
) -> io::Result<usize> {
    let count = frames.saturating_sub(start).min(output.len() as u64) as usize;
    if count == 0 {
        return Ok(0);
    }
    let mut offset = pcm_bytes(start)?;
    for batch in output[..count].chunks_mut(scratch.len() / FRAME_BYTES) {
        let encoded = &mut scratch[..batch.len() * FRAME_BYTES];
        pcm.read_exact_at(encoded, offset)?;
        for (frame, bytes) in batch.iter_mut().zip(encoded.chunks_exact(FRAME_BYTES)) {
            *frame = decode_frame(bytes);
        }
        offset += encoded.len() as u64;
    }
    Ok(count)
}

/// A control-thread loader and sharing table. A new loader can reuse completed
/// cache files from earlier sessions without invoking the decoder.
pub struct MediaLoader {
    cache_dir: PathBuf,
    streaming: bool,
    resident_seconds: u32,
    assets: HashMap<AssetId, Weak<AudioAsset>>,
    decoder_calls: u64,
    largest_candidate_pcm: usize,
}

impl MediaLoader {
    pub fn new(cache_dir: PathBuf, streaming: bool) -> Self {
        Self {
            cache_dir,
            streaming,
            resident_seconds: RESIDENT_SECONDS,
            assets: HashMap::new(),
            decoder_calls: 0,
            largest_candidate_pcm: 0,
        }
    }

    /// Capture the process override and configured setting at construction.
    /// RUSTIE_STREAMING=0 keeps everything resident and =1 forces streaming
    /// for one run, which is the documented way back from an older saved
    /// resident preference.
    pub fn for_session(setting_enabled: bool) -> io::Result<Self> {
        let streaming = streaming_choice(
            setting_enabled,
            std::env::var_os("RUSTIE_STREAMING").as_deref(),
        );
        if !streaming {
            return Ok(Self::new(PathBuf::new(), false));
        }
        let cache_dir = std::env::var_os("XDG_CACHE_HOME")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".cache")))
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no home cache directory"))?;
        Ok(Self::new(cache_dir.join("rusty/media"), streaming))
    }

    pub fn with_resident_threshold(mut self, seconds: u32) -> Self {
        if self.resident_seconds != seconds {
            self.assets.clear();
        }
        self.resident_seconds = seconds;
        self
    }

    pub fn decoder_calls(&self) -> u64 {
        self.decoder_calls
    }

    /// Build a fresh loader with the same cache/residency policy for a
    /// background recording finalizer. Assets loaded by the worker are
    /// returned to the control thread and merged after generation validation.
    pub fn worker_clone(&self) -> Self {
        Self {
            cache_dir: self.cache_dir.clone(),
            streaming: self.streaming,
            resident_seconds: self.resident_seconds,
            assets: HashMap::new(),
            decoder_calls: 0,
            largest_candidate_pcm: 0,
        }
    }

    /// Absorb a worker loader's sharing table and counters after the control
    /// thread accepts its prepared recordings.
    pub fn merge_worker(&mut self, worker: Self) {
        self.decoder_calls = self.decoder_calls.saturating_add(worker.decoder_calls);
        self.largest_candidate_pcm = self.largest_candidate_pcm.max(worker.largest_candidate_pcm);
        for (id, weak) in worker.assets {
            if weak.strong_count() > 0 {
                self.assets.insert(id, weak);
            }
        }
    }

    pub fn streaming_enabled(&self) -> bool {
        self.streaming
    }

    /// Reopen a known resident source as a disk asset. Use the same verified
    /// cache and decode path as an ordinary streamed import.
    pub fn demote(
        &mut self,
        path: &Path,
        resident: &ResidentAsset,
    ) -> Result<Arc<AudioAsset>, AudioLoadError> {
        if !self.streaming || resident.frames.is_empty() {
            return Err(invalid_cache("media is not eligible for streaming").into());
        }
        let mut source = SourceFile::open(path, resident.id.sample_rate)?;
        if source.id != resident.id {
            return Err(invalid_cache("source changed before media budget demotion").into());
        }
        let asset = Arc::new(self.load_enabled(&mut source, path, 0)?);
        if asset.frame_count() != resident.frames.len() as u64 {
            return Err(invalid_cache("source frame count changed before demotion").into());
        }
        Ok(asset)
    }

    /// Share a demotion only after the control thread accepts its graph budget.
    /// Dropping an unaccepted candidate must leave the resident alias intact.
    pub fn remember_demotion(&mut self, asset: &Arc<AudioAsset>) {
        if let AudioAsset::Streamed(streamed) = asset.as_ref()
            && streamed.publication.is_some()
        {
            self.assets.insert(streamed.id, Arc::downgrade(asset));
        }
    }

    /// High-water capacity of PCM collected while classifying a source.
    /// Codec/SRC buffers, fixed I/O workspaces and the legacy fallback are separate.
    pub fn largest_candidate_pcm(&self) -> usize {
        self.largest_candidate_pcm
    }

    /// Play a completed session-rate float WAV from its writer-owned file.
    /// Other modes keep the usual loader and whole-file cache identity.
    pub fn load_recording(
        &mut self,
        path: &Path,
        sample_rate: u32,
        take: FinalizedRecording,
    ) -> Result<Arc<AudioAsset>, AudioLoadError> {
        let frames = take.frames();
        let threshold = u64::from(sample_rate) * u64::from(self.resident_seconds);
        if self.streaming && take.rate() == sample_rate && frames >= threshold && frames > 0 {
            let (id, pcm, peaks) = take.readers(path)?;
            let asset = StreamedAsset::new(id, frames, pcm, peaks, None)?;
            return Ok(Arc::new(AudioAsset::Streamed(asset)));
        }
        take.verify_path(path)?;
        let asset = self.load(path, sample_rate)?;
        take.verify_path(path)?;
        Ok(asset)
    }

    pub fn load(
        &mut self,
        path: &Path,
        sample_rate: u32,
    ) -> Result<Arc<AudioAsset>, AudioLoadError> {
        let sample_rate = NonZeroU32::new(sample_rate).ok_or(AudioLoadError::InvalidSampleRate)?;
        let mut source = SourceFile::open(path, sample_rate)?;
        if let Some(asset) = self.assets.get(&source.id).and_then(Weak::upgrade) {
            let reusable = match asset.as_ref() {
                AudioAsset::Resident(_) => true,
                AudioAsset::Streamed(stream) => CachePaths::new(&self.cache_dir, source.id)
                    .versions()
                    .is_ok_and(|current| stream.publication.as_ref() == Some(&current)),
            };
            if reusable {
                return Ok(asset);
            }
            self.assets.remove(&source.id);
        }
        let asset = if self.streaming {
            let threshold = u64::from(sample_rate.get()) * u64::from(self.resident_seconds);
            self.load_enabled(&mut source, path, threshold)?
        } else {
            self.decoder_calls += 1;
            let Source::Samples { frames, .. } = decode_to_source(path, sample_rate.get(), 0)?
            else {
                unreachable!("legacy decoder only returns resident samples");
            };
            source.verify(path)?;
            AudioAsset::Resident(ResidentAsset::from_decoded(source.id, frames))
        };
        let asset = Arc::new(asset);
        self.assets.retain(|_, asset| asset.strong_count() > 0);
        self.assets.insert(source.id, Arc::downgrade(&asset));
        Ok(asset)
    }

    fn load_enabled(
        &mut self,
        source: &mut SourceFile,
        path: &Path,
        threshold: u64,
    ) -> Result<AudioAsset, AudioLoadError> {
        fs::create_dir_all(&self.cache_dir)?;
        let files = CachePaths::new(&self.cache_dir, source.id);
        let _lock = files.lock()?;
        match files.open(source.id, 0) {
            Ok(Some(streamed)) => {
                source.verify_metadata(path)?;
                if streamed.frames < threshold {
                    // This cache was produced by an earlier demotion. Reuse its
                    // decoded PCM while applying the current residency policy.
                    let frames = streamed.read_resident_frames()?;
                    source.verify_metadata(path)?;
                    return Ok(AudioAsset::Resident(ResidentAsset::from_decoded(
                        source.id, frames,
                    )));
                }
                return Ok(AudioAsset::Streamed(streamed));
            }
            Ok(None) => {}
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound
                        | io::ErrorKind::InvalidData
                        | io::ErrorKind::UnexpectedEof
                ) => {}
            Err(error) => return Err(error.into()),
        }

        self.decoder_calls += 1;
        let mut candidate = Vec::new();
        let mut pending = None::<CacheWriter>;
        let frames = decode_open_file_to_chunks(
            source.file.try_clone()?,
            path,
            source.id.sample_rate.get(),
            |chunk| {
                if pending.is_none()
                    && (candidate.len() as u64).saturating_add(chunk.len() as u64) >= threshold
                {
                    let mut writer = CacheWriter::new(&files)?;
                    writer.write(&candidate)?;
                    drop(std::mem::take(&mut candidate));
                    pending = Some(writer);
                }
                if let Some(writer) = pending.as_mut() {
                    writer.write(chunk)?;
                } else {
                    candidate.extend_from_slice(chunk);
                    self.largest_candidate_pcm = self
                        .largest_candidate_pcm
                        .max(candidate.capacity() * std::mem::size_of::<StereoFrame>());
                }
                Ok(())
            },
        )?;
        source.verify(path)?;
        let Some(pending) = pending else {
            return Ok(AudioAsset::Resident(ResidentAsset::from_decoded(
                source.id,
                crate::process::shared(|| candidate.into()),
            )));
        };
        Ok(AudioAsset::Streamed(
            pending.finish(frames, source, path, &files)?,
        ))
    }
}

struct SourceFile {
    file: File,
    id: AssetId,
    initial: Metadata,
}

impl SourceFile {
    fn open(path: &Path, sample_rate: NonZeroU32) -> io::Result<Self> {
        let mut file = File::open(path)?;
        let initial = file.metadata()?;
        let content_digest = digest(&mut file)?;
        let source = Self {
            file,
            id: AssetId {
                content_digest,
                sample_rate,
            },
            initial,
        };
        source.verify_metadata(path)?;
        Ok(source)
    }

    fn verify_metadata(&self, path: &Path) -> io::Result<()> {
        if !same_file(&self.initial, &self.file.metadata()?)
            || !same_file(&self.initial, &fs::metadata(path)?)
        {
            return Err(io::Error::other("source changed while loading audio"));
        }
        Ok(())
    }

    fn verify(&mut self, path: &Path) -> io::Result<()> {
        if digest(&mut self.file)? != self.id.content_digest {
            return Err(io::Error::other(
                "source contents changed while loading audio",
            ));
        }
        self.verify_metadata(path)
    }
}

fn same_file(a: &Metadata, b: &Metadata) -> bool {
    (
        a.dev(),
        a.ino(),
        a.len(),
        a.mtime(),
        a.mtime_nsec(),
        a.ctime(),
        a.ctime_nsec(),
    ) == (
        b.dev(),
        b.ino(),
        b.len(),
        b.mtime(),
        b.mtime_nsec(),
        b.ctime(),
        b.ctime_nsec(),
    )
}

fn digest(file: &mut File) -> io::Result<[u8; 32]> {
    file.rewind()?;
    let mut hash = Sha256::new();
    let mut bytes = vec![0; IO_BYTES];
    loop {
        let count = file.read(&mut bytes)?;
        if count == 0 {
            break;
        }
        hash.update(&bytes[..count]);
    }
    file.rewind()?;
    Ok(hash.finish())
}

#[derive(Debug, PartialEq, Eq)]
struct CacheVersions {
    manifest: FileVersion,
    pcm: FileVersion,
    checksums: FileVersion,
    peaks: FileVersion,
}

struct CachePaths {
    root: PathBuf,
    pcm: PathBuf,
    checksums: PathBuf,
    peaks: PathBuf,
    manifest: PathBuf,
    lock: PathBuf,
}

impl CachePaths {
    fn new(root: &Path, id: AssetId) -> Self {
        let mut stem = String::new();
        for byte in id.content_digest {
            write!(&mut stem, "{byte:02x}").expect("writing to String cannot fail");
        }
        write!(&mut stem, "-{}", id.sample_rate).expect("writing to String cannot fail");
        let base = root.join(stem);
        Self {
            root: root.to_owned(),
            pcm: base.with_extension("f32"),
            checksums: base.with_extension("blocks"),
            peaks: base.with_extension("peaks"),
            manifest: base.with_extension("meta"),
            lock: base.with_extension("lock"),
        }
    }

    // A live handle can outlast replacement of any of the published files.
    // Compare the directory entries as well as detecting in-place writes.
    fn versions(&self) -> io::Result<CacheVersions> {
        Ok(CacheVersions {
            manifest: fs::metadata(&self.manifest)?.into(),
            pcm: fs::metadata(&self.pcm)?.into(),
            checksums: fs::metadata(&self.checksums)?.into(),
            peaks: fs::metadata(&self.peaks)?.into(),
        })
    }

    fn lock(&self) -> io::Result<File> {
        let file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .open(&self.lock)?;
        file.lock()?;
        Ok(file)
    }

    fn open(&self, id: AssetId, threshold: u64) -> io::Result<Option<Arc<StreamedAsset>>> {
        let publication = self.versions()?;
        let mut manifest = File::open(&self.manifest)?;
        let mut bytes = [0; MANIFEST_BYTES];
        if manifest.metadata()?.len() != MANIFEST_BYTES as u64 {
            return Err(invalid_cache("invalid media manifest length"));
        }
        manifest.read_exact(&mut bytes)?;
        if &bytes[..4] != MANIFEST_MAGIC
            || bytes[4..8] != id.sample_rate.get().to_le_bytes()
            || bytes[16..48] != id.content_digest
        {
            return Err(invalid_cache(
                "media cache identity or format version differs",
            ));
        }
        let frames = u64::from_le_bytes(bytes[8..16].try_into().expect("eight-byte frame count"));
        if frames == 0 {
            return Err(invalid_cache("empty media cache"));
        }
        if frames < threshold {
            return Ok(None);
        }
        let pcm = File::open(&self.pcm)?;
        let mut checksums = File::open(&self.checksums)?;
        if digest(&mut checksums)? != bytes[48..80] {
            return Err(invalid_cache(
                "media checksum payload is incomplete or corrupt",
            ));
        }
        let pcm = CheckedPcm::new(pcm, checksums, frames)?;
        pcm.verify_all()?;
        let mut peaks = File::open(&self.peaks)?;
        if digest(&mut peaks)? != bytes[80..] {
            return Err(invalid_cache("media peak payload is incomplete or corrupt"));
        }
        let peaks = PeakFile::open(peaks, frames)?;
        if self.versions()? != publication {
            return Err(invalid_cache("media cache changed during validation"));
        }
        StreamedAsset::new(id, frames, pcm, peaks, Some(publication)).map(Some)
    }
}

struct CacheWriter {
    pcm: TempFile,
    checksums: TempFile,
    scratch: Vec<u8>,
    hash: Sha256,
    block_bytes: usize,
}

impl CacheWriter {
    fn new(files: &CachePaths) -> io::Result<Self> {
        Ok(Self {
            pcm: TempFile::new(&files.pcm)?,
            checksums: TempFile::new(&files.checksums)?,
            scratch: vec![0; IO_BYTES],
            hash: Sha256::new(),
            block_bytes: 0,
        })
    }

    fn write(&mut self, frames: &[StereoFrame]) -> io::Result<()> {
        for batch in frames.chunks(self.scratch.len() / FRAME_BYTES) {
            let encoded = &mut self.scratch[..batch.len() * FRAME_BYTES];
            for (frame, bytes) in batch.iter().zip(encoded.chunks_exact_mut(FRAME_BYTES)) {
                bytes[..4].copy_from_slice(&frame.left.to_le_bytes());
                bytes[4..].copy_from_slice(&frame.right.to_le_bytes());
            }
            self.pcm.file.write_all(encoded)?;
            let mut remaining = &encoded[..];
            while !remaining.is_empty() {
                let count = (IO_BYTES - self.block_bytes).min(remaining.len());
                self.hash.update(&remaining[..count]);
                self.block_bytes += count;
                if self.block_bytes == IO_BYTES {
                    self.checksums
                        .file
                        .write_all(&std::mem::take(&mut self.hash).finish())?;
                    self.block_bytes = 0;
                }
                remaining = &remaining[count..];
            }
        }
        Ok(())
    }

    fn finish(
        mut self,
        frames: u64,
        source: &SourceFile,
        path: &Path,
        files: &CachePaths,
    ) -> io::Result<Arc<StreamedAsset>> {
        if self.pcm.file.metadata()?.len() != pcm_bytes(frames)? {
            return Err(invalid_cache("decoder frame count differs from PCM length"));
        }
        if self.block_bytes != 0 {
            self.checksums.file.write_all(&self.hash.finish())?;
        }
        let checksum_digest = digest(&mut self.checksums.file)?;
        let mut peaks = TempFile::new(&files.peaks)?;
        peaks::build(&self.pcm.file, frames, &peaks.file)?;
        let peak_digest = digest(&mut peaks.file)?;
        let id = source.id;
        let peak_file = PeakFile::open(peaks.file.try_clone()?, frames)?;
        let pcm_file = self.pcm.file.try_clone()?;
        let checksum_file = self.checksums.file.try_clone()?;

        let mut manifest = TempFile::new(&files.manifest)?;
        manifest.file.write_all(MANIFEST_MAGIC)?;
        manifest
            .file
            .write_all(&id.sample_rate.get().to_le_bytes())?;
        manifest.file.write_all(&frames.to_le_bytes())?;
        manifest.file.write_all(&id.content_digest)?;
        manifest.file.write_all(&checksum_digest)?;
        manifest.file.write_all(&peak_digest)?;

        // The per-key lock covers validation and publication. If interrupted,
        // a missing marker or a payload with another digest cannot open.
        source.verify_metadata(path)?;
        self.pcm.publish(&files.pcm)?;
        self.checksums.publish(&files.checksums)?;
        peaks.publish(&files.peaks)?;
        manifest.publish(&files.manifest)?;
        File::open(&files.root)?.sync_all()?;
        StreamedAsset::new(
            id,
            frames,
            CheckedPcm::new(pcm_file, checksum_file, frames)?,
            peak_file,
            Some(files.versions()?),
        )
    }
}

struct TempFile {
    path: PathBuf,
    file: File,
    published: bool,
}

impl TempFile {
    fn new(destination: &Path) -> io::Result<Self> {
        static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);
        loop {
            let mut path = destination.as_os_str().to_owned();
            path.push(format!(
                ".tmp-{}-{}",
                std::process::id(),
                NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
            ));
            let path = PathBuf::from(path);
            match OpenOptions::new()
                .read(true)
                .write(true)
                .create_new(true)
                .open(&path)
            {
                Ok(file) => {
                    return Ok(Self {
                        path,
                        file,
                        published: false,
                    });
                }
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error),
            }
        }
    }

    fn publish(mut self, destination: &Path) -> io::Result<()> {
        self.file.sync_all()?;
        fs::rename(&self.path, destination)?;
        self.published = true;
        Ok(())
    }
}

impl Drop for TempFile {
    fn drop(&mut self) {
        if !self.published {
            let _ = fs::remove_file(&self.path);
        }
    }
}

pub(super) fn pcm_bytes(frames: u64) -> io::Result<u64> {
    frames
        .checked_mul(FRAME_BYTES as u64)
        .ok_or_else(|| invalid_cache("PCM length overflow"))
}

pub(super) fn invalid_cache(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn streaming_follows_the_saved_setting_unless_a_run_override_is_set() {
        use std::ffi::OsStr;
        // A saved automatic setting is the default.
        assert!(streaming_choice(true, None));
        // An older saved resident preference stays respected.
        assert!(!streaming_choice(false, None));
        // Troubleshooting overrides apply for one run in either direction.
        assert!(!streaming_choice(true, Some(OsStr::new("0"))));
        assert!(streaming_choice(false, Some(OsStr::new("1"))));
        // Unrelated values are ignored rather than guessed at.
        assert!(streaming_choice(true, Some(OsStr::new("yes"))));
        assert!(!streaming_choice(false, Some(OsStr::new(""))));
    }

    #[test]
    fn media_source_replacement_prevents_cache_publication_and_cleans_temps() {
        let root =
            std::env::temp_dir().join(format!("rusty-media-source-change-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let path = root.join("source.wav");
        fs::write(&path, b"original bytes").unwrap();
        let source = SourceFile::open(&path, NonZeroU32::new(48_000).unwrap()).unwrap();
        let paths = CachePaths::new(&root, source.id);
        let mut writer = CacheWriter::new(&paths).unwrap();
        writer.write(&[StereoFrame::ZERO; 257]).unwrap();

        let replacement = root.join("replacement.wav");
        fs::write(&replacement, b"changed bytes").unwrap();
        fs::rename(&replacement, &path).unwrap();
        let result = writer.finish(257, &source, &path, &paths);
        let cache_paths: Vec<_> = fs::read_dir(&root)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect();
        fs::remove_dir_all(&root).unwrap();

        assert!(result.unwrap_err().to_string().contains("source changed"));
        assert_eq!(cache_paths, [path]);
    }
}
