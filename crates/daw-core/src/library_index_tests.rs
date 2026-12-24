// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;

#[path = "../tests/support/hostile.rs"]
mod hostile;
use hostile::{damage_bytes, survive_every};

struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("rusty-index-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn file(&self, relative: &str, bytes: &[u8]) -> PathBuf {
        let path = self.0.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, bytes).unwrap();
        path
    }

    fn scan(&self, previous: &Index) -> Index {
        Index::scan(std::slice::from_ref(&self.0), previous, &|| false).unwrap()
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// A PCM WAV header for `frames` mono 16-bit frames at 48 kHz.
fn wav(frames: u32) -> Vec<u8> {
    let data = frames * 2;
    let mut out = b"RIFF".to_vec();
    out.extend((36 + data).to_le_bytes());
    out.extend(b"WAVEfmt ");
    out.extend(16_u32.to_le_bytes());
    out.extend([1, 0, 1, 0]);
    out.extend(48_000_u32.to_le_bytes());
    out.extend(96_000_u32.to_le_bytes());
    out.extend([2, 0, 16, 0]);
    out.extend(b"data");
    out.extend(data.to_le_bytes());
    out.resize(out.len() + data as usize, 0);
    out
}

fn names(index: &Index, hits: &[u32]) -> Vec<String> {
    hits.iter()
        .map(|at| {
            index.entries[*at as usize]
                .path
                .file_stem()
                .unwrap()
                .to_string_lossy()
                .into_owned()
        })
        .collect()
}

fn find(index: &Index, marks: &Marks, query: &Query) -> Vec<String> {
    names(
        index,
        &search(index, marks, FileKind::Sample, query, &|| false).unwrap(),
    )
}

fn text(text: &str) -> Query {
    Query {
        text: text.into(),
        ..Query::default()
    }
}

#[test]
fn scan_describes_files_and_skips_hidden_linked_and_foreign_ones() {
    let folder = Folder::new("describe");
    folder.file("Drums/kick 120bpm Am.wav", &wav(24_000));
    folder.file("Drums/groove.mid", b"MThd");
    folder.file("Projects/song/song.rusty", b"{}");
    folder.file("notes.txt", b"x");
    folder.file(".trash/old.wav", &wav(1));
    std::os::unix::fs::symlink(&folder.0, folder.0.join("Drums/loop")).unwrap();

    let index = folder.scan(&Index::default());
    let kinds: Vec<FileKind> = index.entries.iter().map(|e| e.kind).collect();
    assert_eq!(kinds, [FileKind::Midi, FileKind::Sample, FileKind::Project]);
    let kick = &index.entries[1];
    assert_eq!(kick.seconds, Some(0.5));
    assert_eq!((kick.channels, kick.rate), (Some(1), Some(48_000)));
    assert_eq!(kick.bpm, Some(120.0));
    assert_eq!(kick.key.as_deref(), Some("a minor"));
}

#[test]
fn scan_passes_the_old_cap_and_reports_missing_places_quietly() {
    let folder = Folder::new("cap");
    for n in 0..2_600 {
        folder.file(&format!("d{}/s{n}.wav", n % 200), b"");
    }
    let roots = [folder.0.clone(), folder.0.join("gone")];
    let index = Index::scan(&roots, &Index::default(), &|| false).unwrap();
    assert_eq!(index.entries.len(), 2_600);
    assert!(index.unreadable.is_empty() && !index.truncated);
    assert!(Index::scan(&roots, &index, &|| true).is_none());
}

#[test]
fn rescan_reuses_unchanged_files_and_sees_add_rename_delete() {
    let folder = Folder::new("rescan");
    let keep = folder.file("keep.wav", &wav(10));
    let old = folder.file("old.wav", &wav(10));
    let first = folder.scan(&Index::default());

    // A marker the file does not contain proves the entry was not re-read.
    let mut marked = first.clone();
    for entry in &mut marked.entries {
        entry.bpm = Some(99.0);
    }
    fs::rename(&old, folder.0.join("new.wav")).unwrap();
    folder.file("added.wav", &wav(10));
    let second = folder.scan(&marked);
    assert_eq!(names(&second, &[0, 1, 2]), ["added", "keep", "new"]);
    assert_eq!(second.entries[1].bpm, Some(99.0), "unchanged: reused");
    assert_eq!(second.entries[2].bpm, None, "renamed: read again");

    fs::write(&keep, wav(20)).unwrap();
    fs::remove_file(folder.0.join("added.wav")).unwrap();
    let third = folder.scan(&second);
    assert_eq!(names(&third, &[0, 1]), ["keep", "new"]);
    assert_eq!(third.entries[0].bpm, None, "changed size: read again");
}

#[test]
fn the_cache_round_trips_and_damage_is_not_fatal() {
    let folder = Folder::new("cache");
    folder.file("a.wav", &wav(10));
    folder.file("b 90bpm.wav", &wav(10));
    let index = folder.scan(&Index::default());
    let cache = folder.0.join("cache/library-index.v1.jsonl");
    index.save(&cache).unwrap();
    assert_eq!(Index::load(&cache), index);

    let mut text = fs::read_to_string(&cache).unwrap();
    text.push_str("{half a li");
    fs::write(&cache, text).unwrap();
    assert_eq!(Index::load(&cache).entries, index.entries);
    fs::write(&cache, "{\"format\":99}\n").unwrap();
    assert!(Index::load(&cache).entries.is_empty());
}

#[test]
fn marks_persist_and_an_unreadable_file_is_kept() {
    let folder = Folder::new("marks");
    let path = folder.0.join("library.json");
    let mut marks = Marks::default();
    marks.toggle_favourite("sample:/a.wav");
    marks.set_colour("fx:EQ3", Some(5));
    marks.set_colour("fx:EQ8", Some(6));
    marks.set_tags("sample:/a.wav", " Dusty, live ,dusty,");
    marks.save(&path).unwrap();
    let (loaded, warning) = Marks::load(&path);
    assert!(warning.is_none());
    assert!(loaded.favourites.contains("sample:/a.wav"));
    assert_eq!(loaded.colours.len(), 1, "a seventh colour does not exist");
    assert_eq!(loaded.tags["sample:/a.wav"], ["dusty", "live"]);

    fs::write(&path, "not json").unwrap();
    let (empty, warning) = Marks::load(&path);
    assert_eq!(empty, Marks::default());
    assert!(warning.unwrap().contains("is kept as"));
    assert!(!path.exists());
    let kept = fs::read_dir(&folder.0)
        .unwrap()
        .flatten()
        .find(|e| e.file_name().to_string_lossy().contains("unreadable"))
        .unwrap();
    assert_eq!(fs::read_to_string(kept.path()).unwrap(), "not json");
}

#[test]
fn tempo_and_key_come_only_from_clear_names() {
    assert_eq!(tempo_in_name("break 174 BPM"), Some(174.0));
    assert_eq!(tempo_in_name("break_90bpm_2"), Some(90.0));
    assert_eq!(tempo_in_name("kick 808"), None);
    assert_eq!(tempo_in_name("bpm"), None);
    assert_eq!(key_in_name("pad F#min 2").as_deref(), Some("f# minor"));
    assert_eq!(key_in_name("pad Bbmaj").as_deref(), Some("bb major"));
    assert_eq!(key_in_name("take A"), None);
    assert_eq!(key_in_name("dim hat"), None);
    assert_eq!(parse_key_filter("F# m").as_deref(), Some("f# minor"));
    assert_eq!(parse_key_filter("eb").as_deref(), Some("eb major"));
    assert_eq!(parse_key_filter("h"), None);
}

#[test]
fn search_ranks_name_hits_over_folder_and_fuzzy_hits() {
    let folder = Folder::new("rank");
    for name in [
        "808 kicks/clap.wav",
        "x/kick 808.wav",
        "x/kick808long.wav",
        "x/sub 808.wav",
        "x/snare.wav",
    ] {
        folder.file(name, b"");
    }
    let index = folder.scan(&Index::default());
    let marks = Marks::default();
    assert_eq!(
        find(&index, &marks, &text("kick 808")),
        ["kick 808", "kick808long", "clap"]
    );
    assert_eq!(find(&index, &marks, &text("snr")), ["snare"]);
    assert_eq!(find(&index, &marks, &text("x/snare.wav")), ["snare"]);
    assert!(find(&index, &marks, &text("zzz")).is_empty());
}

#[test]
fn filters_keep_unknown_tempo_and_key_and_rank_them_last() {
    let folder = Folder::new("filters");
    folder.file("a unknown.wav", &wav(96_000));
    folder.file("b 120bpm Am.wav", &wav(96_000));
    folder.file("c 90bpm Cmaj.wav", &wav(96_000));
    folder.file("d hit.wav", &wav(4_800));
    let index = folder.scan(&Index::default());
    let marks = Marks::default();
    let tempo = Query {
        bpm: Some((115.0, 125.0)),
        key: parse_key_filter("am"),
        length: Length::Loop,
        ..Query::default()
    };
    assert_eq!(find(&index, &marks, &tempo), ["b 120bpm Am", "a unknown"]);
    let short = Query {
        length: Length::OneShot,
        ..Query::default()
    };
    assert_eq!(find(&index, &marks, &short), ["d hit"]);
    folder.file("0 compressed.mp3", b"");
    folder.file("groove.mid", b"");
    let index = folder.scan(&index);
    assert_eq!(find(&index, &marks, &short), ["d hit", "0 compressed"]);
    let midi = search(&index, &marks, FileKind::Midi, &short, &|| false).unwrap();
    assert_eq!(names(&index, &midi), ["groove"]);
}

#[test]
fn marks_filter_and_tags_are_searchable() {
    let folder = Folder::new("markfilter");
    let one = folder.file("one.wav", b"");
    let two = folder.file("two.wav", b"");
    let index = folder.scan(&Index::default());
    let mut marks = Marks::default();
    marks.toggle_favourite(&format!("sample:{}", one.display()));
    marks.set_colour(&format!("sample:{}", two.display()), Some(2));
    marks.set_tags(&format!("sample:{}", two.display()), "dusty");
    let favourites = Query {
        favourites_only: true,
        ..Query::default()
    };
    assert_eq!(find(&index, &marks, &favourites), ["one"]);
    let green = Query {
        colour: Some(2),
        ..Query::default()
    };
    assert_eq!(find(&index, &marks, &green), ["two"]);
    assert_eq!(find(&index, &marks, &text("dusty")), ["two"]);
    assert!(search(&index, &marks, FileKind::Sample, &green, &|| true).is_none());
}

/// The library reads the header of every audio file in the user's folders.
#[test]
fn damaged_audio_headers_give_no_impossible_facts() {
    let chunk = |out: &mut Vec<u8>, id: &[u8], size: [u8; 4], body: &[u8]| {
        out.extend_from_slice(id);
        out.extend_from_slice(&size);
        out.extend_from_slice(body);
    };
    let mut wav = b"RIFF\0\0\0\0WAVE".to_vec();
    let fmt = [1, 0, 2, 0, 0x44, 0xAC, 0, 0, 0x10, 0xB1, 2, 0, 4, 0, 16, 0];
    chunk(&mut wav, b"fmt ", 16_u32.to_le_bytes(), &fmt);
    chunk(&mut wav, b"data", 400_u32.to_le_bytes(), &[0; 8]);
    let mut aiff = b"FORM\0\0\0\0AIFF".to_vec();
    let comm = [
        0, 2, 0, 0, 1, 0, 0, 16, 0x40, 0x0E, 0xAC, 0x44, 0, 0, 0, 0, 0, 0,
    ];
    chunk(&mut aiff, b"COMM", 18_u32.to_be_bytes(), &comm);
    let mut flac = b"fLaC\0\0\0\x22".to_vec();
    flac.extend_from_slice(&[0; 10]);
    flac.extend_from_slice(&((44_100_u64 << 44) | (1 << 41) | 4_410).to_be_bytes());
    flac.extend_from_slice(&[0; 16]);

    let folder = Folder::new("hostile");
    for base in [wav, aiff, flac] {
        let path = folder.file("sound", &base);
        assert_eq!(probe_audio(&path).unwrap().channels, 2);
        survive_every(
            4,
            "library header",
            |rng| {
                let mut bytes = base.clone();
                damage_bytes(&mut bytes, rng);
                bytes
            },
            |bytes| {
                fs::write(&path, bytes).unwrap();
                if let Some(audio) = probe_audio(&path) {
                    assert!(audio.channels > 0 && audio.rate > 0);
                    if let Some(seconds) = audio.seconds {
                        assert!(seconds.is_finite() && seconds >= 0.0);
                    }
                }
            },
        );
    }
}
