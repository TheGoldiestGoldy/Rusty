// SPDX-License-Identifier: GPL-3.0-or-later
//! Factory content packs: third-party sample libraries installed outside the
//! project, each in its own folder under the content root.
//!
//! A pack folder holds `pack.json` (name, licence, kits, instruments),
//! `index.json` (one record per audio file), `LICENSE`, `ATTRIBUTION.md` and
//! the audio itself at its upstream relative paths. Packs are made by
//! `tools/content/rusty_content.py`. Projects refer to pack audio as
//! `SampleRef::Content { pack, path }`, never by an absolute path, so a
//! project opens on another machine or after the content folder moves.

use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Overrides the content folder (useful for tests and relocated libraries).
pub const CONTENT_DIR_ENV: &str = "RUSTY_CONTENT_DIR";

/// Where factory packs live: `$RUSTY_CONTENT_DIR`, else
/// `$XDG_DATA_HOME/rusty/content`, else `~/.local/share/rusty/content`.
pub fn content_root() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os(CONTENT_DIR_ENV).filter(|dir| !dir.is_empty()) {
        return Some(PathBuf::from(dir));
    }
    if let Some(data) = std::env::var_os("XDG_DATA_HOME").filter(|dir| !dir.is_empty()) {
        return Some(PathBuf::from(data).join("rusty/content"));
    }
    std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share/rusty/content"))
}

/// True when `relative` stays inside the folder it is joined to: no root,
/// no drive prefix and no `..`.
pub fn is_contained(relative: &str) -> bool {
    !relative.is_empty()
        && Path::new(relative)
            .components()
            .all(|part| matches!(part, Component::Normal(_) | Component::CurDir))
}

/// Absolute path of a pack file under `root`, or `None` for an unsafe pack
/// id or path.
pub fn resolve_in(root: &Path, pack: &str, path: &str) -> Option<PathBuf> {
    (is_contained(pack) && !pack.contains('/') && is_contained(path))
        .then(|| root.join(pack).join(path))
}

/// Absolute path of a pack file under the default content root.
pub fn resolve_content_path(pack: &str, path: &str) -> Option<PathBuf> {
    resolve_in(&content_root()?, pack, path)
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PackLicense {
    /// SPDX id, e.g. `CC0-1.0`, `CC-BY-4.0`, `CC-BY-SA-3.0`.
    pub id: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub attribution_required: bool,
    #[serde(default)]
    pub sharealike: bool,
}

impl PackLicense {
    /// Short label for badges: CC0, CC BY 4.0, CC BY-SA 3.0.
    pub fn short(&self) -> String {
        match self.id.as_str() {
            "CC0-1.0" => "CC0".into(),
            other => other
                .strip_prefix("CC-")
                .map(|rest| {
                    let (kind, version) = rest.rsplit_once('-').unwrap_or((rest, ""));
                    format!("CC {kind} {version}").trim().to_string()
                })
                .unwrap_or_else(|| other.to_string()),
        }
    }
}

/// One pad of a factory drum kit.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct KitPadDef {
    pub note: u8,
    /// Audio file, relative to the pack folder.
    pub path: String,
    #[serde(default)]
    pub role: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub choke: Option<u8>,
}

/// A ready-to-play DRUM RACK preset.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct KitDef {
    pub name: String,
    pub pads: Vec<KitPadDef>,
    /// How the pad layout was decided (source-supplied or inferred).
    #[serde(default)]
    pub mapping: String,
    /// Optional explicit preview role (`kit`, `lead`, `keys`, `bass`); empty
    /// means the preview renderer's deterministic kind/family rule.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub preview_role: String,
}

/// A playable multisampled instrument, defined by an SFZ file in the pack.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct InstrumentDef {
    pub name: String,
    /// SFZ file, relative to the pack folder.
    pub sfz: String,
    #[serde(default)]
    pub family: String,
    /// Optional explicit preview role; empty uses the family rule.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub preview_role: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PackManifest {
    #[serde(default)]
    pub format: u32,
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub category: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub publisher: String,
    #[serde(default)]
    pub homepage: String,
    #[serde(default)]
    pub license: PackLicense,
    #[serde(default)]
    pub attribution: String,
    #[serde(default)]
    pub installed_bytes: u64,
    #[serde(default)]
    pub asset_count: usize,
    #[serde(default)]
    pub kits: Vec<KitDef>,
    #[serde(default)]
    pub instruments: Vec<InstrumentDef>,
}

/// One audio file in a pack. Fields the tool could not establish are absent;
/// `*_source` says where a musical value came from (`filename`, `file`, ...).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct AssetRecord {
    pub id: String,
    pub path: String,
    pub name: String,
    /// `one-shot`, `loop` or `zone` (a multisample zone of an instrument).
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub family: String,
    #[serde(default)]
    pub sha256: String,
    #[serde(default)]
    pub bytes: u64,
    #[serde(default)]
    pub sample_rate: Option<u32>,
    #[serde(default)]
    pub bit_depth: Option<u32>,
    #[serde(default)]
    pub channels: Option<u32>,
    #[serde(default)]
    pub duration_s: Option<f32>,
    #[serde(default)]
    pub bpm: Option<f32>,
    #[serde(default)]
    pub bpm_source: Option<String>,
    #[serde(default)]
    pub key: Option<String>,
    #[serde(default)]
    pub key_source: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub modified: bool,
    #[serde(default)]
    pub processing: Option<String>,
    #[serde(default)]
    pub duplicate_of: Option<String>,
    /// Optional explicit preview role; empty uses the asset-kind rule.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub preview_role: String,
}

#[derive(Deserialize)]
struct IndexFile {
    #[serde(default)]
    assets: Vec<AssetRecord>,
}

/// A pack found on disk.
#[derive(Clone, Debug)]
pub struct InstalledPack {
    pub dir: PathBuf,
    pub manifest: PackManifest,
    pub assets: Vec<AssetRecord>,
}

impl InstalledPack {
    pub fn file(&self, path: &str) -> Option<PathBuf> {
        is_contained(path).then(|| self.dir.join(path))
    }
}

/// Every pack under a content root. Loading reads two small JSON files per
/// pack and never walks the audio folders, so it stays fast with tens of
/// thousands of sounds.
#[derive(Clone, Debug, Default)]
pub struct ContentLibrary {
    pub root: PathBuf,
    pub packs: Vec<InstalledPack>,
    /// Packs that could not be read, as `(folder, reason)`.
    pub errors: Vec<(PathBuf, String)>,
}

impl ContentLibrary {
    pub fn load(root: &Path) -> Self {
        let mut library = Self {
            root: root.to_path_buf(),
            ..Self::default()
        };
        let Ok(entries) = std::fs::read_dir(root) else {
            return library;
        };
        let mut dirs: Vec<PathBuf> = entries
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.join("pack.json").is_file())
            .collect();
        dirs.sort();
        for dir in dirs {
            match load_pack(&dir) {
                Ok(pack) => library.packs.push(pack),
                Err(error) => library.errors.push((dir, error)),
            }
        }
        library
    }

    pub fn pack(&self, id: &str) -> Option<&InstalledPack> {
        self.packs.iter().find(|pack| pack.manifest.id == id)
    }

    pub fn asset_count(&self) -> usize {
        self.packs.iter().map(|pack| pack.assets.len()).sum()
    }
}

fn load_pack(dir: &Path) -> Result<InstalledPack, String> {
    let read = |name: &str| {
        std::fs::read_to_string(dir.join(name)).map_err(|error| format!("{name}: {error}"))
    };
    let manifest: PackManifest =
        serde_json::from_str(&read("pack.json")?).map_err(|error| format!("pack.json: {error}"))?;
    if !is_contained(&manifest.id) || manifest.id.contains('/') {
        return Err(format!("unsafe pack id {:?}", manifest.id));
    }
    let assets = match read("index.json") {
        Ok(text) => {
            serde_json::from_str::<IndexFile>(&text)
                .map_err(|error| format!("index.json: {error}"))?
                .assets
        }
        Err(_) => Vec::new(),
    };
    let assets = assets
        .into_iter()
        .filter(|asset| is_contained(&asset.path))
        .collect();
    Ok(InstalledPack {
        dir: dir.to_path_buf(),
        manifest,
        assets,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn content_paths_cannot_escape_the_pack() {
        let root = Path::new("/content");
        assert_eq!(
            resolve_in(root, "kit", "Drums/kick.wav"),
            Some(PathBuf::from("/content/kit/Drums/kick.wav"))
        );
        assert_eq!(resolve_in(root, "kit", "../other/kick.wav"), None);
        assert_eq!(resolve_in(root, "kit", "/etc/passwd"), None);
        assert_eq!(resolve_in(root, "../kit", "kick.wav"), None);
        assert_eq!(resolve_in(root, "a/b", "kick.wav"), None);
        assert_eq!(resolve_in(root, "kit", ""), None);
    }

    #[test]
    fn licence_labels_are_short() {
        let label = |id: &str| {
            PackLicense {
                id: id.into(),
                ..Default::default()
            }
            .short()
        };
        assert_eq!(label("CC0-1.0"), "CC0");
        assert_eq!(label("CC-BY-4.0"), "CC BY 4.0");
        assert_eq!(label("CC-BY-SA-3.0"), "CC BY-SA 3.0");
    }

    #[test]
    fn library_loads_packs_and_skips_broken_ones() {
        let root = std::env::temp_dir().join(format!("rusty-content-test-{}", std::process::id()));
        let good = root.join("good");
        std::fs::create_dir_all(&good).unwrap();
        std::fs::write(
            good.join("pack.json"),
            r#"{"id":"good","name":"Good","license":{"id":"CC0-1.0"},
                "kits":[{"name":"K","pads":[{"note":36,"path":"k.wav"}]}]}"#,
        )
        .unwrap();
        std::fs::write(
            good.join("index.json"),
            r#"{"assets":[{"id":"good:k.wav","path":"k.wav","name":"k","bpm":120},
                          {"id":"bad","path":"../x.wav","name":"x"}]}"#,
        )
        .unwrap();
        let bad = root.join("bad");
        std::fs::create_dir_all(&bad).unwrap();
        std::fs::write(bad.join("pack.json"), "{not json").unwrap();
        let library = ContentLibrary::load(&root);
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(library.packs.len(), 1);
        assert_eq!(library.errors.len(), 1);
        let pack = library.pack("good").unwrap();
        assert_eq!(pack.assets.len(), 1, "escaping asset path is dropped");
        assert_eq!(pack.assets[0].bpm, Some(120.0));
        assert_eq!(pack.manifest.kits[0].pads[0].note, 36);
    }
}
