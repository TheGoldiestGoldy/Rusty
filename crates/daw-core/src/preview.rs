// SPDX-License-Identifier: GPL-3.0-or-later
//! Factory preview manifest: roles, stable ids, fingerprints and safe paths.
//!
//! The renderer writes one Ogg Vorbis file per instrument, kit, one-shot,
//! loop and built-in preset, next to the installed content, plus a JSON
//! manifest. The Library reads the same manifest so a row can play a preview
//! without compiling the project graph or touching the project.
//!
//! The manifest contains only paths relative to the content root. Nothing in
//! it names a user's home directory, and a malformed or hostile entry is
//! ignored rather than joined to the content root.

use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

use crate::content::is_contained;

/// Folder under the content root that holds previews and the manifest.
pub const PREVIEW_DIR: &str = "previews";
/// Bump when the renderer, phrase data or codec settings change.
pub const RENDERER_VERSION: &str = "22a-render-2";
/// Version of the original demo phrases in `tools/content/demo-phrases`.
pub const PHRASE_VERSION: &str = "am100-2bar-v1";
/// Encoder identity written into every manifest record.
pub const CODEC_ID: &str = "ogg-vorbis-96k";
/// Target average bitrate for generated previews.
pub const CODEC_BITRATE: u32 = 96_000;
/// Musical demos are two 4/4 bars at 100 BPM: 4.8 seconds.
pub const MUSICAL_PREVIEW_SECONDS: f32 = 4.8;
/// One-shots are bounded; a long ambience bed is trimmed rather than loaded
/// into the preview player without a limit.
pub const MAX_SAMPLE_PREVIEW_SECONDS: f32 = 12.0;

/// What a factory item is, for choosing the demo phrase and the player label.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PreviewRole {
    /// Monophonic melody / pluck / FX.
    Lead,
    /// Chords, pads, pianos, keys, strings and other harmonic material.
    Keys,
    /// Bass line.
    Bass,
    /// Drum kit or drum rack; the beat is mapped to the kit's pads.
    Kit,
    /// A single sample played as itself.
    OneShot,
    /// A loop played as itself, trimmed to two bars.
    Loop,
    /// A manifest entry whose role this build does not know.
    #[serde(other)]
    #[default]
    Unknown,
}

/// Which stored phrase the renderer uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PreviewPhrase {
    Lead,
    Keys,
    Bass,
    Drums,
}

impl PreviewRole {
    pub fn label(self) -> &'static str {
        match self {
            Self::Lead => "lead",
            Self::Keys => "keys",
            Self::Bass => "bass",
            Self::Kit => "kit",
            Self::OneShot => "one-shot",
            Self::Loop => "loop",
            Self::Unknown => "unknown",
        }
    }

    /// Musical roles get the 4.8 s demo; sample roles use their own audio.
    pub fn phrase(self) -> Option<PreviewPhrase> {
        match self {
            Self::Lead => Some(PreviewPhrase::Lead),
            Self::Keys => Some(PreviewPhrase::Keys),
            Self::Bass => Some(PreviewPhrase::Bass),
            Self::Kit => Some(PreviewPhrase::Drums),
            Self::OneShot | Self::Loop | Self::Unknown => None,
        }
    }
}

/// Parse an explicit metadata role. Empty or unknown values return `None` so
/// callers fall back to the deterministic family/kind rule.
pub fn parse_role(value: &str) -> Option<PreviewRole> {
    match normalized_words(value).replace(' ', "-").as_str() {
        "lead" | "melody" | "fx" => Some(PreviewRole::Lead),
        "keys" | "key" | "pad" | "harmony" => Some(PreviewRole::Keys),
        "bass" => Some(PreviewRole::Bass),
        "kit" | "drum-kit" | "drums" => Some(PreviewRole::Kit),
        "one-shot" | "oneshot" | "shot" => Some(PreviewRole::OneShot),
        "loop" => Some(PreviewRole::Loop),
        _ => None,
    }
}

/// Stable role rule for factory instrument families. Unknown or ambiguous
/// families get the melody, which is a safe way to audition any instrument
/// without inventing a category.
pub fn role_for_family(family: &str) -> PreviewRole {
    let normalized = normalized_words(family);
    if normalized.contains("bass") {
        PreviewRole::Bass
    } else if normalized.contains("drum")
        || normalized.contains("percussion")
        || normalized.contains("mallet")
    {
        PreviewRole::Kit
    } else if normalized.contains("piano")
        || normalized.contains("key")
        || normalized.contains("organ")
        || normalized.contains("pad")
        || normalized.contains("string")
        || normalized.contains("choir")
        || normalized.contains("vocal")
    {
        PreviewRole::Keys
    } else {
        PreviewRole::Lead
    }
}

/// Stable role rule for built-in PNO-1/EPN-1/SYN-1/FM-1 presets. The synth
/// patch name carries its intent; unknown names audition as a lead.
pub fn role_for_native_preset(bank: &str, preset: &str) -> PreviewRole {
    if bank == crate::DRUM_RACK_BANK {
        return PreviewRole::Kit;
    }
    if bank == crate::TINES73_BANK
        || bank == crate::PNO1_BANK
        || bank == crate::EPN1_BANK
        || bank == crate::LNF1_BANK
    {
        return PreviewRole::Keys;
    }
    let name = normalized_words(preset);
    if name.contains("bass") {
        PreviewRole::Bass
    } else if name.contains("pad")
        || name.contains("string")
        || name.contains("choir")
        || name.contains("organ")
        || name.contains("key")
        || name.contains("piano")
        || name.contains("bell")
        || name.contains("chime")
        || name.contains("backing")
        || name.contains("brass")
    {
        PreviewRole::Keys
    } else {
        PreviewRole::Lead
    }
}

/// Role for a factory asset kind. Multisample zones are not auditioned on
/// their own; their instrument row is.
pub fn role_for_asset(kind: &str) -> Option<PreviewRole> {
    match kind {
        "one-shot" => Some(PreviewRole::OneShot),
        "loop" => Some(PreviewRole::Loop),
        _ => None,
    }
}

fn normalized_words(text: &str) -> String {
    text.chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() {
                ch.to_ascii_lowercase()
            } else {
                ' '
            }
        })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// `pack:instrument:<sfz path>` for a MULTI-SAMPLER instrument.
pub fn instrument_id(pack: &str, sfz: &str) -> String {
    format!("{pack}:instrument:{sfz}")
}

/// `pack:kit:<kit name>` for a factory drum kit.
pub fn kit_id(pack: &str, kit: &str) -> String {
    format!("{pack}:kit:{kit}")
}

/// `native:<bank>:<preset>` for a built-in instrument preset.
pub fn native_preset_id(bank: &str, preset: &str) -> String {
    format!("native:{bank}:{preset}")
}

/// `native<drum-rack bank>:<kit>` for a synthesized built-in drum kit.
pub fn native_kit_id(kit: &str) -> String {
    format!("native:{}:{kit}", crate::DRUM_RACK_BANK)
}

/// A manifest record. All fields are optional on read so a manifest written
/// by a newer build still resolves the entries this build understands.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PreviewItem {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub role: PreviewRole,
    /// `instrument`, `kit`, `one-shot`, `loop` or `native-preset`.
    #[serde(default)]
    pub kind: String,
    /// Installed pack id, or empty for a built-in preset.
    #[serde(default)]
    pub pack: String,
    /// Source identity inside the pack (SFZ path, asset path, preset name).
    #[serde(default)]
    pub source: String,
    /// Path relative to the content root. Never absolute.
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub duration_s: f32,
    /// Measured peak of the normalized PCM. Silent previews store -120.
    #[serde(default)]
    pub peak_dbfs: f32,
    #[serde(default)]
    pub silent: bool,
    /// Hash of every input that can change the rendered result.
    #[serde(default)]
    pub fingerprint: String,
    /// Hash of the normalized PCM before encoding, for reproducibility checks.
    #[serde(default)]
    pub pcm_sha256: String,
    #[serde(default)]
    pub bytes: u64,
}

/// On-disk manifest. `items` is sorted by id before writing.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PreviewManifest {
    #[serde(default)]
    pub format: u32,
    #[serde(default)]
    pub renderer: String,
    #[serde(default)]
    pub phrase: String,
    #[serde(default)]
    pub codec: String,
    #[serde(default)]
    pub items: Vec<PreviewItem>,
}

impl PreviewManifest {
    pub fn item(&self, id: &str) -> Option<&PreviewItem> {
        self.items.iter().find(|item| item.id == id)
    }

    /// Resolve a record's file, rejecting absolute and `..` paths. This is
    /// the only place the Library turns a manifest path into a filesystem
    /// path.
    pub fn item_path(&self, root: &Path, item: &PreviewItem) -> Option<PathBuf> {
        if !safe_relative(&item.path) {
            return None;
        }
        Some(root.join(&item.path))
    }

    /// Load and validate a manifest. Unsafe or duplicate entries are dropped;
    /// a missing file is an error so callers can show "not generated yet".
    pub fn load(root: &Path) -> Result<Self, String> {
        let path = manifest_path(root);
        let text = fs::read_to_string(&path)
            .map_err(|error| format!("Read {}: {error}", path.display()))?;
        let mut manifest: Self = serde_json::from_str(&text)
            .map_err(|error| format!("Parse {}: {error}", path.display()))?;
        let mut seen = BTreeSet::new();
        manifest.items.retain(|item| {
            !item.id.is_empty()
                && safe_relative(&item.path)
                && item.fingerprint.len() >= 8
                && seen.insert(item.id.clone())
        });
        Ok(manifest)
    }

    /// Canonical on-disk JSON used by `save` and transaction journals.
    pub fn serialized(&self) -> Result<String, String> {
        let mut copy = self.clone();
        copy.format = 1;
        copy.renderer = RENDERER_VERSION.into();
        copy.phrase = PHRASE_VERSION.into();
        copy.codec = CODEC_ID.into();
        copy.items.sort_by(|a, b| a.id.cmp(&b.id));
        serde_json::to_string_pretty(&copy).map_err(|error| format!("Serialise manifest: {error}"))
    }

    /// Atomically replace the manifest through an exclusively created fresh
    /// temporary file in the same directory. A pre-existing temporary path,
    /// symlink or hard link is never opened or truncated.
    pub fn save(&self, root: &Path) -> Result<(), String> {
        static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

        let directory = root.join(PREVIEW_DIR);
        fs::create_dir_all(&directory)
            .map_err(|error| format!("Create {}: {error}", directory.display()))?;
        let path = directory.join("manifest.json");
        let json = self.serialized()?;
        let (temporary, mut file) = {
            let mut created = None;
            for _ in 0..1024 {
                let sequence = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
                let candidate = directory.join(format!(
                    "manifest.json.tmp-{}-{sequence}",
                    std::process::id()
                ));
                match fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&candidate)
                {
                    Ok(file) => {
                        created = Some((candidate, file));
                        break;
                    }
                    Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                    Err(error) => {
                        return Err(format!("Create {}: {error}", candidate.display()));
                    }
                }
            }
            created.ok_or_else(|| {
                format!(
                    "Create temporary manifest in {}: no free temporary name",
                    directory.display()
                )
            })?
        };
        let result = (|| -> Result<(), String> {
            file.write_all(json.as_bytes())
                .map_err(|error| format!("Write {}: {error}", temporary.display()))?;
            file.sync_all()
                .map_err(|error| format!("Sync {}: {error}", temporary.display()))?;
            drop(file);
            fs::rename(&temporary, &path)
                .map_err(|error| format!("Replace {}: {error}", path.display()))?;
            let directory_handle = fs::File::open(&directory)
                .map_err(|error| format!("Open {}: {error}", directory.display()))?;
            directory_handle
                .sync_all()
                .map_err(|error| format!("Sync {}: {error}", directory.display()))
        })();
        if result.is_err() {
            let _ = fs::remove_file(&temporary);
        }
        result
    }
}

pub fn manifest_path(root: &Path) -> PathBuf {
    root.join(PREVIEW_DIR).join("manifest.json")
}

/// True when `path` is a normal relative path with no root, drive or `..`.
pub fn safe_relative(path: &str) -> bool {
    is_contained(path) && !path.starts_with('/') && !path.starts_with('\\')
}

/// Path under `previews/` for one item. The fingerprint suffix makes a
/// changed input produce a new file instead of overwriting the old one; the
/// manifest replacement is what makes the new file visible.
pub fn preview_rel_path(kind: &str, pack: &str, name: &str, fingerprint: &str) -> String {
    let pack = if pack.is_empty() {
        "native".to_string()
    } else {
        safe_component(pack)
    };
    let kind = safe_component(kind);
    let name = safe_component(name);
    let suffix = fingerprint.get(..12).unwrap_or(fingerprint);
    format!("{PREVIEW_DIR}/{pack}/{kind}-{name}-{suffix}.ogg")
}

/// ASCII-only filename component. Non-ASCII names get a stable dash rather
/// than a locale-dependent path.
pub fn safe_component(text: &str) -> String {
    let mut out = String::with_capacity(text.len().min(48));
    let mut last_dash = false;
    for ch in text.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            last_dash = false;
        } else if !last_dash && !out.is_empty() {
            out.push('-');
            last_dash = true;
        }
        if out.len() >= 48 {
            break;
        }
    }
    let trimmed = out.trim_matches('-');
    if trimmed.is_empty() {
        "item".into()
    } else {
        trimmed.to_string()
    }
}

/// Deterministic hash of labelled inputs. Length prefixes keep two adjacent
/// fields from being ambiguous.
pub fn fingerprint(parts: &[&str]) -> String {
    let mut input = String::new();
    for part in parts {
        input.push_str(&part.len().to_string());
        input.push(':');
        input.push_str(part);
        input.push('\n');
    }
    sha256_hex(input.as_bytes())
}

// ------------------------------------------------------------------ SHA-256

/// Small self-contained SHA-256. The project already verifies content hashes
/// with SHA-256 in Python; the renderer needs the same identity in Rust
/// without adding a hashing dependency.
#[derive(Clone, Debug)]
pub struct Sha256 {
    state: [u32; 8],
    buffer: [u8; 64],
    buffered: usize,
    length: u64,
}

impl Default for Sha256 {
    fn default() -> Self {
        Self::new()
    }
}

impl Sha256 {
    pub fn new() -> Self {
        Self {
            state: [
                0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
                0x5be0cd19,
            ],
            buffer: [0; 64],
            buffered: 0,
            length: 0,
        }
    }

    pub fn update(&mut self, mut data: &[u8]) {
        self.length = self.length.wrapping_add(data.len() as u64);
        if self.buffered > 0 {
            let take = (64 - self.buffered).min(data.len());
            self.buffer[self.buffered..self.buffered + take].copy_from_slice(&data[..take]);
            self.buffered += take;
            data = &data[take..];
            if self.buffered == 64 {
                let block = self.buffer;
                self.compress(&block);
                self.buffered = 0;
            }
        }
        while data.len() >= 64 {
            let mut block = [0_u8; 64];
            block.copy_from_slice(&data[..64]);
            self.compress(&block);
            data = &data[64..];
        }
        if !data.is_empty() {
            self.buffer[..data.len()].copy_from_slice(data);
            self.buffered = data.len();
        }
    }

    pub fn finish(mut self) -> [u8; 32] {
        let bit_length = self.length.wrapping_mul(8);
        let mut padding = [0_u8; 128];
        padding[0] = 0x80;
        let pad_len = if self.buffered < 56 {
            56 - self.buffered
        } else {
            120 - self.buffered
        };
        self.update(&padding[..pad_len]);
        self.update(&bit_length.to_be_bytes());
        debug_assert_eq!(self.buffered, 0);
        let mut out = [0_u8; 32];
        for (index, word) in self.state.iter().enumerate() {
            out[index * 4..index * 4 + 4].copy_from_slice(&word.to_be_bytes());
        }
        out
    }

    fn compress(&mut self, block: &[u8; 64]) {
        const K: [u32; 64] = [
            0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
            0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
            0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
            0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
            0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
            0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
            0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
            0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
            0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
            0xc67178f2,
        ];
        let mut w = [0_u32; 64];
        for index in 0..16 {
            w[index] = u32::from_be_bytes([
                block[index * 4],
                block[index * 4 + 1],
                block[index * 4 + 2],
                block[index * 4 + 3],
            ]);
        }
        for index in 16..64 {
            let s0 = w[index - 15].rotate_right(7)
                ^ w[index - 15].rotate_right(18)
                ^ (w[index - 15] >> 3);
            let s1 = w[index - 2].rotate_right(17)
                ^ w[index - 2].rotate_right(19)
                ^ (w[index - 2] >> 10);
            w[index] = w[index - 16]
                .wrapping_add(s0)
                .wrapping_add(w[index - 7])
                .wrapping_add(s1);
        }
        let mut a = self.state[0];
        let mut b = self.state[1];
        let mut c = self.state[2];
        let mut d = self.state[3];
        let mut e = self.state[4];
        let mut f = self.state[5];
        let mut g = self.state[6];
        let mut h = self.state[7];
        for index in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[index])
                .wrapping_add(w[index]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);
            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        self.state[0] = self.state[0].wrapping_add(a);
        self.state[1] = self.state[1].wrapping_add(b);
        self.state[2] = self.state[2].wrapping_add(c);
        self.state[3] = self.state[3].wrapping_add(d);
        self.state[4] = self.state[4].wrapping_add(e);
        self.state[5] = self.state[5].wrapping_add(f);
        self.state[6] = self.state[6].wrapping_add(g);
        self.state[7] = self.state[7].wrapping_add(h);
    }
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    to_hex(&hasher.finish())
}

pub fn sha256_file(path: &Path) -> io::Result<String> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(to_hex(&hasher.finish()))
}

fn to_hex(bytes: &[u8; 32]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(64);
    for byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_matches_published_vectors() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855" // DevSkim: ignore DS173237 - published SHA-256 test vector
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad" // DevSkim: ignore DS173237 - published SHA-256 test vector
        );
        let long = vec![b'a'; 1_000_000];
        assert_eq!(
            sha256_hex(&long),
            "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0" // DevSkim: ignore DS173237 - published SHA-256 test vector
        );
    }

    #[test]
    fn roles_are_deterministic_and_conservative() {
        assert_eq!(role_for_family("Bass"), PreviewRole::Bass);
        assert_eq!(role_for_family("Drums"), PreviewRole::Kit);
        assert_eq!(role_for_family("Mallets & Percussion"), PreviewRole::Kit);
        assert_eq!(role_for_family("Piano"), PreviewRole::Keys);
        assert_eq!(role_for_family("Strings"), PreviewRole::Keys);
        assert_eq!(role_for_family("Guitar"), PreviewRole::Lead);
        assert_eq!(
            role_for_family(""),
            PreviewRole::Lead,
            "unknown family auditions safely"
        );
        assert_eq!(
            role_for_native_preset(crate::PNO1_BANK, "Concert Piano"),
            PreviewRole::Keys
        );
        assert_eq!(
            role_for_native_preset(crate::SYN1_BANK, "303 Saw Bass"),
            PreviewRole::Bass
        );
        assert_eq!(
            role_for_native_preset(crate::SYN1_BANK, "Solid Backing"),
            PreviewRole::Keys
        );
        assert_eq!(
            role_for_native_preset(crate::SYN1_BANK, "Mono Glide"),
            PreviewRole::Lead
        );
        assert_eq!(
            role_for_native_preset(crate::DRUM_RACK_BANK, "Boom Kit"),
            PreviewRole::Kit
        );
        assert_eq!(role_for_asset("one-shot"), Some(PreviewRole::OneShot));
        assert_eq!(role_for_asset("loop"), Some(PreviewRole::Loop));
        assert_eq!(role_for_asset("zone"), None);
    }

    #[test]
    fn paths_are_relative_and_safe_components_are_ascii() {
        assert!(safe_relative("previews/ganjo/lead-ganjo-abcdef123456.ogg"));
        assert!(!safe_relative("/home/johnny/secret.ogg"));
        assert!(!safe_relative("../escape.ogg"));
        assert!(!safe_relative("previews/../../escape.ogg"));
        assert!(!safe_relative(""));
        assert_eq!(safe_component("Boom Kit / 808"), "boom-kit-808");
        assert_eq!(safe_component("A#3"), "a-3");
        assert_eq!(safe_component(""), "item");
        let path = preview_rel_path("lead", "pack", "My Sound", "0123456789abcdef");
        assert_eq!(path, "previews/pack/lead-my-sound-0123456789ab.ogg");
    }

    #[test]
    fn manifest_save_uses_exclusive_fresh_temporary_file() {
        let directory =
            std::env::temp_dir().join(format!("rusty-preview-save-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&directory);
        fs::create_dir_all(directory.join(PREVIEW_DIR)).unwrap();
        let sentinel = directory.join("outside-sentinel.json");
        fs::write(&sentinel, b"do not truncate").unwrap();
        let legacy_temp = directory.join(PREVIEW_DIR).join("manifest.json.tmp");
        fs::hard_link(&sentinel, &legacy_temp).unwrap();
        let manifest = PreviewManifest {
            items: vec![PreviewItem {
                id: "a".into(),
                path: "previews/a.ogg".into(),
                fingerprint: "0123456789abcdef".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        manifest.save(&directory).unwrap();
        assert_eq!(fs::read(&sentinel).unwrap(), b"do not truncate");
        assert_eq!(fs::read(&legacy_temp).unwrap(), b"do not truncate");
        assert!(manifest_path(&directory).is_file());
        assert_eq!(PreviewManifest::load(&directory).unwrap().items.len(), 1);
        let _ = fs::remove_dir_all(&directory);
    }

    #[test]
    fn manifest_drops_unsafe_and_duplicate_entries() {
        let manifest = PreviewManifest {
            format: 1,
            items: vec![
                PreviewItem {
                    id: "a".into(),
                    path: "previews/a.ogg".into(),
                    fingerprint: "0123456789abcdef".into(),
                    ..Default::default()
                },
                PreviewItem {
                    id: "a".into(),
                    path: "previews/other.ogg".into(),
                    fingerprint: "0123456789abcdef".into(),
                    ..Default::default()
                },
                PreviewItem {
                    id: "b".into(),
                    path: "../escape.ogg".into(),
                    fingerprint: "0123456789abcdef".into(),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        // The same retain predicate is used by load; exercise it directly
        // through a round trip.
        let directory =
            std::env::temp_dir().join(format!("rusty-preview-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&directory);
        fs::create_dir_all(&directory).unwrap();
        manifest.save(&directory).unwrap();
        let loaded = PreviewManifest::load(&directory).unwrap();
        assert_eq!(loaded.items.len(), 1);
        assert_eq!(loaded.items[0].id, "a");
        assert_eq!(loaded.items[0].path, "previews/a.ogg");
        let _ = fs::remove_dir_all(&directory);
    }
}
