// SPDX-License-Identifier: GPL-3.0-or-later
use super::SettingsSection;
use std::{collections::BTreeMap, sync::LazyLock};

const HOVER_HELP: &[(&str, &str)] =
    include!(concat!(env!("OUT_DIR"), "/hover_help_index.rs"));
const REGION_HELP: &[(&str, &str)] =
    include!(concat!(env!("OUT_DIR"), "/region_help_index.rs"));
const MANUAL: &[(&str, &str)] = include!(concat!(env!("OUT_DIR"), "/manual_index.rs"));
pub(super) const MANUAL_URL: &str = "https://thegoldiestgoldy.github.io/Rusty/manual/";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Destination {
    Setting(SettingsSection, Option<&'static str>),
    Explanation,
    Manual,
    Shortcut,
}

#[derive(Clone, Copy)]
pub(super) struct Entry {
    pub title: &'static str,
    pub body: &'static str,
    pub destination: Destination,
}

pub(super) const CONTROLS: &[(SettingsSection, &str, &str)] = {
    use SettingsSection::*;
    &[
        (Audio, "Driver", "Choose ALSA, PulseAudio or PipeWire-JACK for audio output."),
        (Audio, "Sample rate", "Choose Auto or a fixed rate: 44100, 48000, 88200 or 96000 Hz. JACK sets its own rate."),
        (Audio, "Buffer size", "Choose the audio buffer in frames. Smaller buffers lower latency but may cause dropouts (XRUNs)."),
        (Audio, "Restart audio", "Close and reopen the audio device. Your project is unchanged."),
        (Audio, "Disk streaming", "Stream long clips from disk or keep their decoded audio in RAM."),
        (Audio, "Media budget", "Choose the limit for resident audio and prepared heads."),
        (Audio, "Audio RAM", "Read the amount of shared resident audio and streaming heads."),
        (Audio, "Stream status", "Check the live backend, sample rate, buffer, output delay and dropouts (XRUNs)."),
        (Audio, "Measure latency", "Measure a recording loopback or set a manual input offset for the selected route."),
        (Devices, "Audio input", "Choose the recording input saved on the selected audio track."),
        (Devices, "Channels", "Choose the physical channels recorded on the selected audio track."),
        (Devices, "MIDI input", "Choose or disconnect the MIDI keyboard used for live input."),
        (Devices, "All notes off", "Release every held MIDI note."),
        (Devices, "Open device window", "Open the instrument editors, including SoundFont and LNF-1."),
        (Plugins, "Scan now", "Rescan configured folders for CLAP, VST3, VST2 and LV2 plug-ins."),
        (Plugins, "Add folder", "Add your own folder to the plug-in scan."),
        (Plugins, "Scan report", "Check the number of plug-ins found, by format."),
        (Plugins, "Folders searched", "See the built-in and user plug-in folders and how many plug-ins they contain."),
        (Plugins, "Remove folder", "Remove a user folder from the scan without deleting anything on disk."),
        (Arrangement, "Library menu location", "Pin the Library to the left or right edge."),
        (General, "Hover help", "Choose the top readout, floating tooltips, or both."),
        (General, "Autosave keep", "Keep 3, 5, 10 or 20 recent autosaves per project. File > Recover lists them."),
    ]
};

const SHORTCUTS: &[(&str, &str)] = &[
    ("F1 / Ctrl+/", "Open and focus Settings search."),
    ("Ctrl+, / F3", "Toggle Settings / open its Devices page."),
    ("Ctrl+S / Ctrl+O", "Save / open a project."),
    ("Ctrl+Shift+R", "Capture recent hardware MIDI into an Arrangement clip."),
    ("Ctrl+F", "Focus the Library search."),
    ("Space / Home", "Play or stop / return to the start."),
    ("Tab / Shift+Tab", "Switch Arrangement and Session / cycle the lower editor."),
    ("Ctrl+Z / Ctrl+Shift+Z / Ctrl+Y", "Undo / redo an edit."),
    ("Ctrl+C / Ctrl+V / Ctrl+X / Ctrl+D", "Copy / paste / cut / duplicate selected clips."),
    ("S / Delete / Backspace", "Split the selected Arrangement clip at the playhead / delete the selected clip or note."),
    ("Q / L / R", "Toggle Snap / toggle Arrangement loop / reverse selected audio clips."),
    ("Left / Right", "Nudge selected clips on the grid (Shift: a bar), or seek with no clip selected (Shift: a beat)."),
    ("Up / Down", "Move selected clips between tracks."),
    ("Ctrl+Up / Ctrl+Down", "Repitch selected audio clips by a semitone (Shift: an octave)."),
    ("Ctrl++ / Ctrl+- / Ctrl+0", "Zoom in / out / reset in the editor under the pointer."),
    ("Piano Roll Q / D", "Open Quantize for the selection or active clip / duplicate selected notes after their span."),
    ("Piano Roll Alt+arrows / Shift+Alt+arrows", "Move selected notes by one GRID step / one MIDI tick."),
    ("Piano Roll Ctrl+arrows", "Move selected notes by an octave. Up or Right raises pitch."),
    ("Piano Roll 1–9", "Set the selected notes to 10–90% of maximum MIDI velocity."),
    ("Piano Roll Ctrl+A / Delete", "Select all visible editable notes / delete selected notes."),
    ("[ / ]", "Change the octave of the instrument rack's typing keyboard."),
    ("Escape", "Close the startup page or cancel an open editor dialog."),
];

// Explanations for live text with no build-time string: keep project paths,
// current values, error strings and names of installed plug-ins out of the index.
const LIVE_HELP: &[(&str, &str)] = &[
    ("Mute", "Silence this track. Its clips stay in place."),
    ("Solo", "Hear only soloed tracks. Several tracks can be soloed."),
    ("Output peak", "Shows the current left and right master output peaks."),
    ("Source file", "The path to the audio clip's original media file."),
    ("Copy channel", "Copy a track's clips, devices and mixer settings to the channel clipboard."),
    ("Plug-in error", "The error message explains why the plug-in could not be activated."),
    ("Plug-in class", "One instrument or effect exposed by a plug-in bundle."),
    ("Live plug-in", "A plug-in instance on the current sound path."),
];

pub(super) static SEARCH: LazyLock<SearchIndex> = LazyLock::new(|| {
    let pages = SettingsSection::ALL.into_iter().map(|section| Entry {
        title: section.label(),
        body: section.help(),
        destination: Destination::Setting(section, None),
    });
    let controls = CONTROLS.iter().map(|&(section, title, body)| Entry {
        title,
        body,
        destination: Destination::Setting(section, Some(title)),
    });
    let manuals = MANUAL.iter().map(|&(title, body)| Entry {
        title, body, destination: Destination::Manual,
    });
    let shortcuts = SHORTCUTS.iter().map(|&(title, body)| Entry {
        title, body, destination: Destination::Shortcut,
    });
    let mut seen = std::collections::BTreeSet::new();
    let signature = super::TIME_SIGNATURE_HELP.into_iter()
        .flat_map(|(title, bodies)| bodies.into_iter().map(move |body| (title, body)));
    let hover = HOVER_HELP.iter().chain(REGION_HELP).copied().chain(signature)
        .filter(|pair| seen.insert(*pair)).map(|(title, body)| Entry {
        title, body, destination: Destination::Explanation,
    });
    let drivers = super::AUDIO_DRIVER_CHOICES.into_iter().map(|(_, title, body)| Entry {
        title, body, destination: Destination::Setting(SettingsSection::Audio, Some(title)),
    });
    let library_sides = super::LIBRARY_SIDE_CHOICES.into_iter().map(|(_, title, body)| Entry {
        title, body, destination: Destination::Setting(SettingsSection::Arrangement, Some("Library menu location")),
    });
    let hover_modes = super::HOVER_MODE_CHOICES.into_iter().map(|(_, title, body)| Entry {
        title, body, destination: Destination::Setting(SettingsSection::General, Some("Hover help")),
    });
    let eq3 = super::EQ3_BANDS.into_iter().map(|title| Entry {
        title, body: super::EQ3_BAND_HELP, destination: Destination::Explanation,
    });
    let categories = super::BROWSER_SECTIONS.into_iter().map(|(_, _, body)| Entry {
        title: "CATEGORY", body, destination: Destination::Explanation,
    });
    let pad_grids = super::PAD_SWING_GRIDS.into_iter().map(|(_, body)| Entry {
        title: "PAD SWING GRID", body, destination: Destination::Explanation,
    });
    let effects = super::BUILTIN_EFFECTS.into_iter().map(|kind| Entry {
        title: kind.label(),
        body: super::effect_description(kind),
        destination: Destination::Explanation,
    });
    let presets = super::PRESETS.iter().map(|preset| Entry {
        title: preset.name,
        body: "Select the SoundFont preset, then drag it onto a MIDI track or empty space to assign it.",
        destination: Destination::Explanation,
    });
    let lnf = daw_engine::PARAM_SPECS.iter().map(|spec| Entry {
        title: spec.name,
        body: "LNF-1 parameter. Shift: fine. Double-click resets.",
        destination: Destination::Explanation,
    });
    let live = LIVE_HELP.iter().map(|&(title, body)| Entry { title, body, destination: Destination::Explanation });
    SearchIndex::new(controls.chain(drivers).chain(library_sides).chain(hover_modes)
        .chain(pages).chain(shortcuts).chain(hover).chain(eq3).chain(categories).chain(pad_grids).chain(effects)
        .chain(presets).chain(lnf).chain(live).chain(manuals))
});

pub(super) struct SearchIndex {
    pub entries: Vec<Entry>,
    titles: Vec<String>,
    words: BTreeMap<String, Vec<(usize, u8)>>,
}

fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !c.is_alphanumeric()).filter(|word| !word.is_empty())
}

fn one_edit(a: &str, b: &str) -> bool {
    // UTF-8 comparison by scalar, so editing one accented letter counts
    // once. The common ASCII path also avoids any temporary buffers.
    let mut a = a.chars().peekable();
    let mut b = b.chars().peekable();
    while a.peek() == b.peek() {
        if a.next().is_none() {
            return true;
        }
        b.next();
    }
    let mut a_after = a.clone();
    let mut b_after = b.clone();
    a_after.next();
    b_after.next();
    a_after.clone().eq(b.clone()) || a.eq(b_after.clone()) || a_after.eq(b_after)
}

impl SearchIndex {
    fn new(entries: impl IntoIterator<Item = Entry>) -> Self {
        let entries: Vec<_> = entries.into_iter().collect();
        let mut word_index = BTreeMap::<String, Vec<(usize, u8)>>::new();
        let mut titles = Vec::with_capacity(entries.len());
        for (index, entry) in entries.iter().enumerate() {
            let title = entry.title.to_lowercase();
            titles.push(title.clone());
            for (text, weight) in [(title, 8), (entry.body.to_lowercase(), 3)] {
                for word in words(&text) {
                    let postings = word_index.entry(word.to_owned()).or_default();
                    if postings.last().is_none_or(|(last, _)| *last != index) {
                        postings.push((index, weight));
                    }
                }
            }
        }
        Self { entries, titles, words: word_index }
    }

    pub fn find(&self, query: &str) -> Vec<usize> {
        let query = query.trim().to_lowercase();
        if query.is_empty() {
            return Vec::new();
        }
        let terms: Vec<_> = words(&query).collect();
        let count = self.entries.len();
        let mut scores = vec![0_u32; count];
        let mut hits = vec![0; count];
        let mut weights = vec![0; count];
        for term in &terms {
            weights.fill(0);
            for (word, postings) in &self.words {
                let penalty = if word == term {
                    0
                } else if word.starts_with(term) {
                    1
                } else if term.len() >= 3 && word.len().abs_diff(term.len()) <= 4 && one_edit(word, term) {
                    2
                } else {
                    continue;
                };
                for &(index, weight) in postings {
                    weights[index] = weights[index].max(weight - penalty);
                }
            }
            for (index, &weight) in weights.iter().enumerate() {
                scores[index] += u32::from(weight);
                hits[index] += usize::from(weight > 0);
            }
        }
        let mut results: Vec<_> = (0..count)
            .filter(|&i| (hits[i] == terms.len() && !terms.is_empty()) || self.titles[i].contains(&query))
            .collect();
        results.sort_by_key(|&i| {
            let title = &self.titles[i];
            let setting = matches!(self.entries[i].destination, Destination::Setting(..));
            std::cmp::Reverse((
                title == &query,
                title.starts_with(&query),
                title.contains(&query),
                scores[i],
                setting,
            ))
        });
        results
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_hover_explanations_have_titles_and_bodies() {
        assert!(HOVER_HELP.iter().chain(REGION_HELP)
            .all(|(title, body)| !title.trim().is_empty() && !body.trim().is_empty()));
        assert!(SEARCH.entries.iter()
            .filter(|entry| entry.destination == Destination::Explanation)
            .all(|entry| !entry.title.is_empty() && !entry.body.is_empty()));
    }

    #[test]
    fn settings_search_preserves_transport_help_pairs() {
        for (title, body) in [
            ("PLAY", "Play from the playhead. Key: Space."),
            ("PAUSE", "Pause here. Key: Space."),
        ] {
            let explanations: Vec<_> = SEARCH.entries.iter().filter(|entry| entry.title == title)
                .map(|entry| entry.body).collect();
            assert_eq!(explanations, [body]);
        }
    }

    #[test]
    fn settings_search_finds_authored_beat_and_driver_help() {
        assert!(SEARCH.find("longer beat").into_iter().any(|i| {
            let entry = SEARCH.entries[i];
            entry.title == "BEAT VALUE" && entry.body == "Longer beat: 1/8 to 1/4."
        }));
        let driver = SEARCH.entries[SEARCH.find("alsa")[0]];
        assert_eq!(driver.destination, Destination::Setting(SettingsSection::Audio, Some("ALSA")));
        assert!(driver.body.contains("card must be free"));
    }

    #[test]
    fn settings_search_indexes_each_loop_bound_eq3_band() {
        let results = SEARCH.find("0 dB is flat");
        for title in ["LOW", "MID", "HIGH"] {
            assert!(results.iter().any(|&i| {
                let entry = SEARCH.entries[i];
                entry.title == title && entry.body == "0 dB is flat. Double-click resets."
            }), "missing EQ3 help for {title}");
        }
    }

    #[test]
    fn settings_search_indexes_loop_bound_setting_help_with_its_destination() {
        for (query, title, section, target) in [
            ("beside the track names", "LEFT", SettingsSection::Arrangement, "Library menu location"),
            ("short rest", "BOTH", SettingsSection::General, "Hover help"),
        ] {
            assert!(SEARCH.find(query).iter().any(|&i| {
                let entry = SEARCH.entries[i];
                entry.title == title && entry.destination == Destination::Setting(section, Some(target))
            }), "missing authored help for {title}");
        }
    }

    #[test]
    fn settings_search_indexes_concrete_loop_bound_help_instead_of_placeholders() {
        for (query, title, expected) in [
            ("factory sound library", "CATEGORY", "Show the factory sound library in the list below."),
            ("1/16 grid", "PAD SWING GRID", "Swing this pad on the 1/16 grid: every second 1/16 note is delayed."),
            ("1/8 grid", "PAD SWING GRID", "Swing this pad on the 1/8 grid: every second 1/8 note is delayed."),
        ] {
            assert!(SEARCH.find(query).iter().any(|&i| {
                let entry = SEARCH.entries[i];
                entry.title == title && entry.body == expected
            }), "missing concrete help for {query}");
        }
    }

    #[test]
    fn settings_search_ranks_titles_and_matches_a_one_edit_typo() {
        let first = SEARCH.entries[SEARCH.find("buffer size")[0]];
        assert_eq!(first.title, "Buffer size");
        assert_eq!(first.destination, Destination::Setting(SettingsSection::Audio, Some("Buffer size")));
        assert!(SEARCH.find("sidechain").iter().any(|&i| SEARCH.entries[i].title == "SIDECHAIN KEY"
            && SEARCH.entries[i].body.contains("COMP")));
        assert!(SEARCH.find("swng").iter().any(|&i| SEARCH.entries[i].title.contains("SWING")));
        assert!(SEARCH.find("graph swaps").iter().any(|&i| SEARCH.entries[i].destination == Destination::Manual
            && !SEARCH.entries[i].body.is_empty()));
        assert_eq!(SEARCH.entries[SEARCH.find("F1 / Ctrl+/")[0]].destination, Destination::Shortcut);
        assert!(one_edit("swng", "swing"));
        assert!(one_edit("swang", "swing"));
        assert!(one_edit("swings", "swing"));
        assert!(!one_edit("swangy", "swing"));
    }

    // Run explicitly for timing: CI scheduling can preempt this test.
    #[test]
    #[ignore = "timing measurement; run explicitly in release mode"]
    fn search_latency_for_two_thousand_entries() {
        let index = SearchIndex::new(SEARCH.entries.iter().copied().cycle().take(2_000));
        let queries = ["b", "bu", "buf", "buffer", "swng", "sidechain", "audio buffer", "playback sample rate"];
        let mut measurements = Vec::new();
        for _ in 0..100 {
            for query in queries {
                let started = std::time::Instant::now();
                std::hint::black_box(index.find(std::hint::black_box(query)));
                measurements.push(started.elapsed());
            }
        }
        measurements.sort_unstable();
        let p95 = measurements[measurements.len() * 95 / 100];
        eprintln!("2,000 rows (repeated shipped entries), 800 warm lookups: p95={p95:?}, sample max={:?}", measurements.last().unwrap());
        assert!(p95 < std::time::Duration::from_millis(5));
    }
}
