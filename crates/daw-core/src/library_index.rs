// SPDX-License-Identifier: GPL-3.0-or-later
//! The user library index: what audio, MIDI, preset and project files sit in
//! the user's folders, plus the marks (favourites, colours, tags) on them.
//!
//! The index is a disposable cache of JSON lines. It holds paths and facts
//! about files, never media. The marks are the user's own data and live in
//! a separate file that is never overwritten when it cannot be read.
//!
//! Everything here blocks on the file system: call it from a worker thread.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use serde::{Deserialize, Serialize};

const INDEX_FORMAT: u32 = 1;
const MARKS_FORMAT: u32 = 1;
/// Folder depth below a place. Deep enough for sample packs, shallow enough
/// that a stray home folder ends.
const MAX_DEPTH: usize = 12;
/// A place with more files than this is cut off, and says so.
pub const MAX_ENTRIES: usize = 200_000;
/// Shorter than this is a one-shot, anything else a loop.
pub const ONE_SHOT_SECONDS: f32 = 2.0;
/// Number of colour collections.
pub const COLOURS: u8 = 6;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FileKind {
    Sample,
    Midi,
    Preset,
    Project,
}

impl FileKind {
    fn of(path: &Path) -> Option<Self> {
        let ext = path.extension()?.to_str()?.to_ascii_lowercase();
        Some(match ext.as_str() {
            "wav" | "aif" | "aiff" | "flac" | "mp3" | "ogg" | "m4a" => Self::Sample,
            "mid" | "midi" => Self::Midi,
            "rustypreset" => Self::Preset,
            "rusty" => Self::Project,
            _ => return None,
        })
    }
}

/// One indexed file. A value that could not be established stays `None`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    pub path: PathBuf,
    pub kind: FileKind,
    pub size: u64,
    /// Nanoseconds since the Unix epoch.
    pub mtime: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seconds: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channels: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rate: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bpm: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct Header {
    format: u32,
}

/// The indexed files, sorted by path.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Index {
    pub entries: Vec<Entry>,
    /// Places that could not be read in the last scan.
    pub unreadable: Vec<PathBuf>,
    /// The last scan stopped at [`MAX_ENTRIES`].
    pub truncated: bool,
}

impl Index {
    /// Read a cached index. A missing, foreign or damaged file gives an empty
    /// index or skips the bad lines: the next scan rebuilds it.
    pub fn load(path: &Path) -> Self {
        let mut index = Self::default();
        let Ok(file) = File::open(path) else {
            return index;
        };
        let mut lines = BufReader::new(file).lines();
        let format = lines
            .next()
            .and_then(Result::ok)
            .and_then(|line| serde_json::from_str::<Header>(&line).ok());
        if format.is_none_or(|header| header.format != INDEX_FORMAT) {
            return index;
        }
        index.entries = lines
            .map_while(Result::ok)
            .filter_map(|line| serde_json::from_str(&line).ok())
            .collect();
        index
            .entries
            .sort_by(|a: &Entry, b: &Entry| a.path.cmp(&b.path));
        index
    }

    /// Replace the cache atomically.
    pub fn save(&self, path: &Path) -> io::Result<()> {
        write_atomically(path, |out| {
            serde_json::to_writer(
                &mut *out,
                &Header {
                    format: INDEX_FORMAT,
                },
            )?;
            out.write_all(b"\n")?;
            for entry in &self.entries {
                // A path that is not valid UTF-8 cannot be cached. It is
                // still found by every scan.
                let Ok(line) = serde_json::to_vec(entry) else {
                    continue;
                };
                out.write_all(&line)?;
                out.write_all(b"\n")?;
            }
            Ok(())
        })
    }

    /// Walk the places. Files whose size and modification time are unchanged
    /// keep their entry from `previous` without being opened. Returns `None`
    /// when `cancelled` turns true.
    pub fn scan(roots: &[PathBuf], previous: &Self, cancelled: &dyn Fn() -> bool) -> Option<Self> {
        let known: HashMap<&Path, &Entry> = previous
            .entries
            .iter()
            .map(|entry| (entry.path.as_path(), entry))
            .collect();
        let mut index = Self::default();
        let mut seen_dirs = HashSet::new();
        let mut pending: Vec<(PathBuf, usize)> = Vec::new();
        for root in roots {
            // A place may be a link the user chose; links below it are not
            // followed, so there are no cycles.
            if fs::read_dir(root).is_ok() {
                pending.push((root.clone(), 0));
            } else if root.exists() {
                index.unreadable.push(root.clone());
            }
        }
        while let Some((dir, depth)) = pending.pop() {
            if !seen_dirs.insert(dir.clone()) {
                continue;
            }
            let Ok(children) = fs::read_dir(&dir) else {
                continue;
            };
            for child in children.flatten() {
                if cancelled() {
                    return None;
                }
                let Ok(kind) = child.file_type() else {
                    continue;
                };
                if child.file_name().as_encoded_bytes().starts_with(b".") {
                    continue;
                }
                let path = child.path();
                if kind.is_dir() {
                    if depth < MAX_DEPTH {
                        pending.push((path, depth + 1));
                    }
                    continue;
                }
                if !kind.is_file() {
                    continue;
                }
                let Some(file_kind) = FileKind::of(&path) else {
                    continue;
                };
                if index.entries.len() >= MAX_ENTRIES {
                    index.truncated = true;
                    pending.clear();
                    break;
                }
                let Ok(meta) = child.metadata() else {
                    continue;
                };
                let mtime = meta
                    .modified()
                    .ok()
                    .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
                    .map_or(0, |age| age.as_nanos() as u64);
                match known.get(path.as_path()) {
                    Some(old) if old.size == meta.len() && old.mtime == mtime => {
                        index.entries.push((*old).clone());
                    }
                    _ => index
                        .entries
                        .push(describe(path, file_kind, meta.len(), mtime)),
                }
            }
        }
        index.entries.sort_by(|a, b| a.path.cmp(&b.path));
        index.entries.dedup_by(|a, b| a.path == b.path);
        Some(index)
    }
}

fn describe(path: PathBuf, kind: FileKind, size: u64, mtime: u64) -> Entry {
    let stem = path
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_default();
    let audio = (kind == FileKind::Sample)
        .then(|| probe_audio(&path))
        .flatten();
    let musical = matches!(kind, FileKind::Sample | FileKind::Midi);
    Entry {
        kind,
        size,
        mtime,
        seconds: audio.and_then(|a| a.seconds),
        channels: audio.map(|a| a.channels),
        rate: audio.map(|a| a.rate),
        bpm: musical.then(|| tempo_in_name(&stem)).flatten(),
        key: musical.then(|| key_in_name(&stem)).flatten(),
        path,
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Audio {
    seconds: Option<f32>,
    channels: u16,
    rate: u32,
}

/// Length, channels and rate from the header of a WAV, AIFF or FLAC file.
/// Other formats stay unknown: decoding them would stall a large scan.
fn probe_audio(path: &Path) -> Option<Audio> {
    let mut file = File::open(path).ok()?;
    let mut magic = [0_u8; 12];
    file.read_exact(&mut magic).ok()?;
    let audio = match (&magic[0..4], &magic[8..12]) {
        (b"RIFF", b"WAVE") => probe_wav(&mut file),
        (b"FORM", b"AIFF") | (b"FORM", b"AIFC") => probe_aiff(&mut file),
        (b"fLaC", _) => probe_flac(&mut file),
        _ => None,
    }?;
    (audio.channels > 0 && audio.rate > 0).then_some(audio)
}

/// The next chunk's id and length, or `None` at the end.
fn chunk(file: &mut File, big_endian: bool) -> Option<([u8; 4], u32)> {
    let mut head = [0_u8; 8];
    file.read_exact(&mut head).ok()?;
    let id = head[0..4].try_into().ok()?;
    let size = head[4..8].try_into().ok()?;
    let size = if big_endian {
        u32::from_be_bytes(size)
    } else {
        u32::from_le_bytes(size)
    };
    Some((id, size))
}

fn probe_wav(file: &mut File) -> Option<Audio> {
    let (mut channels, mut rate, mut align) = (0, 0, 0_u16);
    // A real file has a handful of chunks; the bound stops a damaged one.
    for _ in 0..64 {
        let (id, size) = chunk(file, false)?;
        let mut skip = i64::from(size) + i64::from(size & 1);
        if &id == b"fmt " && size >= 16 {
            let mut fmt = [0_u8; 16];
            file.read_exact(&mut fmt).ok()?;
            channels = u16::from_le_bytes([fmt[2], fmt[3]]);
            rate = u32::from_le_bytes([fmt[4], fmt[5], fmt[6], fmt[7]]);
            align = u16::from_le_bytes([fmt[12], fmt[13]]);
            skip -= 16;
        } else if &id == b"data" {
            let seconds = (align > 0 && rate > 0 && size != u32::MAX)
                .then(|| (f64::from(size / u32::from(align)) / f64::from(rate)) as f32);
            return Some(Audio {
                seconds,
                channels,
                rate,
            });
        }
        file.seek(SeekFrom::Current(skip)).ok()?;
    }
    None
}

fn probe_aiff(file: &mut File) -> Option<Audio> {
    for _ in 0..64 {
        let (id, size) = chunk(file, true)?;
        if &id == b"COMM" && size >= 18 {
            let mut comm = [0_u8; 18];
            file.read_exact(&mut comm).ok()?;
            let channels = u16::from_be_bytes([comm[0], comm[1]]);
            let frames = u32::from_be_bytes([comm[2], comm[3], comm[4], comm[5]]);
            // The rate is an 80-bit float.
            let exponent = i32::from(u16::from_be_bytes([comm[8], comm[9]]) & 0x7fff);
            let mantissa = u64::from_be_bytes(comm[10..18].try_into().ok()?);
            let rate = (mantissa as f64) * 2f64.powi(exponent - 16383 - 63);
            if !(1.0..=4_000_000.0).contains(&rate) {
                return None;
            }
            return Some(Audio {
                seconds: Some((f64::from(frames) / rate) as f32),
                channels,
                rate: rate.round() as u32,
            });
        }
        file.seek(SeekFrom::Current(i64::from(size) + i64::from(size & 1)))
            .ok()?;
    }
    None
}

fn probe_flac(file: &mut File) -> Option<Audio> {
    // STREAMINFO is always the first block, after the 4-byte marker.
    file.seek(SeekFrom::Start(4)).ok()?;
    let mut block = [0_u8; 4 + 34];
    file.read_exact(&mut block).ok()?;
    if block[0] & 0x7f != 0 {
        return None;
    }
    let packed = u64::from_be_bytes(block[14..22].try_into().ok()?);
    let rate = (packed >> 44) as u32;
    let channels = ((packed >> 41) & 7) as u16 + 1;
    let frames = packed & 0xf_ffff_ffff;
    Some(Audio {
        seconds: (frames > 0 && rate > 0).then(|| (frames as f64 / f64::from(rate)) as f32),
        channels,
        rate,
    })
}

fn name_tokens(name: &str) -> Vec<&str> {
    name.split(|c: char| !(c.is_alphanumeric() || c == '#' || c == '.'))
        .filter(|token| !token.is_empty())
        .collect()
}

/// A tempo written in a file name as `120bpm` or `120 bpm`. A bare number is
/// not a tempo: `kick 808` must stay unknown.
pub fn tempo_in_name(name: &str) -> Option<f32> {
    let lower = name.to_lowercase();
    let tokens = name_tokens(&lower);
    tokens.iter().enumerate().find_map(|(at, token)| {
        let number = match token.strip_suffix("bpm") {
            Some("") => tokens.get(at.checked_sub(1)?).copied()?,
            Some(number) => number,
            None => token.strip_prefix("bpm")?,
        };
        number
            .parse::<f32>()
            .ok()
            .filter(|bpm| (30.0..=300.0).contains(bpm))
    })
}

/// A key written in a file name, such as `Am`, `F#min` or `Bbmaj`, as
/// `"a minor"`. A lone letter is not a key: it is as likely a take label.
pub fn key_in_name(name: &str) -> Option<String> {
    name_tokens(name).into_iter().find_map(parse_key_token)
}

fn parse_key_token(token: &str) -> Option<String> {
    let mut chars = token.chars();
    let note = chars.next()?;
    if !('A'..='G').contains(&note) {
        return None;
    }
    let rest = chars.as_str();
    let (accidental, rest) = match rest.chars().next() {
        Some('#') => ("#", &rest[1..]),
        Some('b') => ("b", &rest[1..]),
        _ => ("", rest),
    };
    let mode = match rest {
        "m" | "min" | "minor" | "Min" | "Minor" => "minor",
        "maj" | "major" | "Maj" | "Major" => "major",
        _ => return None,
    };
    Some(format!("{}{accidental} {mode}", note.to_ascii_lowercase()))
}

/// Read a key typed into the filter: `am`, `F# minor`, `c major`, `eb`.
/// A note with no mode means major.
pub fn parse_key_filter(text: &str) -> Option<String> {
    let text = text.trim().to_lowercase().replace(' ', "");
    let mut chars = text.chars();
    let note = chars.next().filter(|c| ('a'..='g').contains(c))?;
    let rest = chars.as_str();
    let (accidental, rest) = match rest.chars().next() {
        Some('#') => ("#", &rest[1..]),
        Some('b') => ("b", &rest[1..]),
        _ => ("", rest),
    };
    let mode = match rest {
        "" | "maj" | "major" => "major",
        "m" | "min" | "minor" => "minor",
        _ => return None,
    };
    Some(format!("{note}{accidental} {mode}"))
}

/// The user's marks on library items, keyed by the Library row id
/// (`sample:<path>`, `fx:EQ3`, `plugin:<path>`, a preset id, ...).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Marks {
    #[serde(default)]
    pub format: u32,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub favourites: BTreeSet<String>,
    /// Colour collection, `0..COLOURS`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub colours: BTreeMap<String, u8>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub tags: BTreeMap<String, Vec<String>>,
}

impl Marks {
    /// Read the marks. A file that exists but cannot be read is moved aside,
    /// so the next save cannot destroy it, and the reason is returned.
    pub fn load(path: &Path) -> (Self, Option<String>) {
        match Self::read(path) {
            Ok(marks) => (marks, None),
            Err(error) => (Self::default(), Some(set_aside(path, &error.to_string()))),
        }
    }

    /// Non-destructive read for concurrent windows. Only absence starts a new library.
    pub fn read(path: &Path) -> io::Result<Self> {
        let text = match fs::read_to_string(path) {
            Ok(text) => text,
            Err(error) if error.kind() == io::ErrorKind::NotFound && !path.is_symlink() => {
                return Ok(Self::default());
            }
            Err(error) => return Err(error),
        };
        let marks: Self = serde_json::from_str(&text)?;
        if marks.format > MARKS_FORMAT {
            return Err(io::Error::other("written by a newer rusty"));
        }
        Ok(marks)
    }

    pub fn save(&self, path: &Path) -> io::Result<()> {
        let marks = Self {
            format: MARKS_FORMAT,
            ..self.clone()
        };
        write_atomically(path, |out| Ok(serde_json::to_writer_pretty(out, &marks)?))
    }

    pub fn toggle_favourite(&mut self, id: &str) {
        if !self.favourites.remove(id) {
            self.favourites.insert(id.to_owned());
        }
    }

    /// Put `id` in a colour collection, or take it out with `None`.
    pub fn set_colour(&mut self, id: &str, colour: Option<u8>) {
        match colour.filter(|c| *c < COLOURS) {
            Some(colour) => {
                self.colours.insert(id.to_owned(), colour);
            }
            None => {
                self.colours.remove(id);
            }
        }
    }

    /// Replace the tags of `id` from comma-separated text.
    pub fn set_tags(&mut self, id: &str, text: &str) {
        let mut tags: Vec<String> = text
            .split(',')
            .map(|tag| tag.trim().to_lowercase())
            .filter(|tag| !tag.is_empty())
            .collect();
        tags.sort();
        tags.dedup();
        if tags.is_empty() {
            self.tags.remove(id);
        } else {
            self.tags.insert(id.to_owned(), tags);
        }
    }
}

fn set_aside(path: &Path, why: &str) -> String {
    let stamp = std::time::SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |age| age.as_secs());
    let aside = path.with_extension(format!("unreadable-{stamp}.json"));
    match fs::rename(path, &aside) {
        Ok(()) => format!(
            "library marks could not be read ({why}). the old file is kept as {}",
            aside.display()
        ),
        Err(error) => format!("library marks could not be read ({why}) or moved ({error})"),
    }
}

fn write_atomically(
    path: &Path,
    write: impl FnOnce(&mut BufWriter<File>) -> io::Result<()>,
) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let temporary = path.with_extension(format!("tmp-{}", std::process::id()));
    let result = (|| {
        let mut out = BufWriter::new(File::create(&temporary)?);
        write(&mut out)?;
        out.into_inner()?.sync_all()?;
        fs::rename(&temporary, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

/// Which lengths to show.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Length {
    #[default]
    Any,
    OneShot,
    Loop,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Query {
    /// Words that must all match the name, a tag or the folder.
    pub text: String,
    pub length: Length,
    /// Inclusive tempo range.
    pub bpm: Option<(f32, f32)>,
    /// A key as written by [`parse_key_filter`].
    pub key: Option<String>,
    pub favourites_only: bool,
    pub colour: Option<u8>,
}

/// How well one word matches, or `None`.
fn word_score(word: &str, name: &str, tags: &[String], folder: &str) -> Option<u32> {
    let tokens = name_tokens(name);
    if tokens.contains(&word) {
        return Some(100);
    }
    if tags.iter().any(|tag| tag == word) {
        return Some(80);
    }
    if tokens.iter().any(|token| token.starts_with(word)) {
        return Some(60);
    }
    if name.contains(word) {
        return Some(40);
    }
    if tags.iter().any(|tag| tag.contains(word)) {
        return Some(30);
    }
    if folder.contains(word) {
        return Some(20);
    }
    // Fuzzy: the letters appear in order, as in `snr` for snare.
    let mut letters = name.chars();
    (word.chars().count() >= 3 && word.chars().all(|c| letters.any(|l| l == c))).then_some(5)
}

/// Positions in `index.entries` of the files of `kind` that match, best
/// first. A file whose length, tempo or key is unknown is not ruled out by that
/// filter; it ranks below the files known to match. `None` when cancelled.
pub fn search(
    index: &Index,
    marks: &Marks,
    kind: FileKind,
    query: &Query,
    cancelled: &dyn Fn() -> bool,
) -> Option<Vec<u32>> {
    let words: Vec<String> = query
        .text
        .to_lowercase()
        .split_whitespace()
        .map(str::to_owned)
        .collect();
    let id_prefix = match kind {
        FileKind::Sample => "sample:",
        FileKind::Midi => "midi:",
        FileKind::Preset => "preset-file:",
        FileKind::Project => "project:",
    };
    let marked = query.favourites_only || query.colour.is_some() || !marks.tags.is_empty();
    let mut id = String::new();
    let mut hits: Vec<(u32, u32, String, u32)> = Vec::new();
    for (at, entry) in index.entries.iter().enumerate() {
        if at % 1024 == 0 && cancelled() {
            return None;
        }
        if entry.kind != kind {
            continue;
        }
        if marked {
            id.clear();
            id.push_str(id_prefix);
            id.push_str(&entry.path.to_string_lossy());
        }
        if (query.favourites_only && !marks.favourites.contains(&id))
            || query
                .colour
                .is_some_and(|c| marks.colours.get(&id) != Some(&c))
        {
            continue;
        }
        let mut unknown = 0;
        // MIDI files have no audio length, so the length keys leave them be.
        if kind != FileKind::Midi {
            match (query.length, entry.seconds) {
                (Length::OneShot, Some(s)) if s >= ONE_SHOT_SECONDS => continue,
                (Length::Loop, Some(s)) if s < ONE_SHOT_SECONDS => continue,
                (Length::OneShot | Length::Loop, None) => unknown += 1,
                _ => {}
            }
        }
        match (query.bpm, entry.bpm) {
            (Some((low, high)), Some(bpm)) if bpm < low || bpm > high => continue,
            (Some(_), None) => unknown += 1,
            _ => {}
        }
        match (&query.key, &entry.key) {
            (Some(wanted), Some(key)) if wanted != key => continue,
            (Some(_), None) => unknown += 1,
            _ => {}
        }
        let name = entry
            .path
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .to_lowercase();
        let mut score = 0;
        if !words.is_empty() {
            // The whole path, so `drums/kick` and `.flac` still match.
            let folder = entry.path.to_string_lossy().to_lowercase();
            let tags = marks.tags.get(&id).map_or(&[][..], Vec::as_slice);
            let total: Option<u32> = words
                .iter()
                .map(|word| word_score(word, &name, tags, &folder))
                .sum();
            let Some(total) = total else { continue };
            score = total;
        }
        hits.push((unknown, u32::MAX - score, name, at as u32));
    }
    hits.sort_unstable();
    Some(hits.into_iter().map(|hit| hit.3).collect())
}

#[cfg(test)]
#[path = "library_index_tests.rs"]
mod tests;
