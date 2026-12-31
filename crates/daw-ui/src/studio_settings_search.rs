// SPDX-License-Identifier: GPL-3.0-or-later
use super::SettingsSection;
use std::{collections::BTreeMap, sync::LazyLock};

const HOVER_HELP: &[(&str, &str)] = include!(concat!(env!("OUT_DIR"), "/hover_help_index.rs"));
const REGION_HELP: &[(&str, &str)] = include!(concat!(env!("OUT_DIR"), "/region_help_index.rs"));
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
        (
            Audio,
            "driver",
            "choose alsa, pulseaudio or pipewire-jack for audio output.",
        ),
        (
            Audio,
            "output",
            "auto follows the system default. the short list names recognizable hardware; all outputs keeps every exact pcm identity, including aliases, virtual devices and duplicate names. headphone endpoints appear only when the driver exposes them separately.",
        ),
        (
            Audio,
            "sample rate",
            "choose auto or a fixed rate: 44100, 48000, 88200 or 96000 Hz. jack sets its own rate.",
        ),
        (
            Audio,
            "buffer size",
            "choose the audio buffer in frames. smaller buffers lower latency but may cause dropouts (xruns).",
        ),
        (
            Audio,
            "restart audio",
            "close and reopen the audio device. your project is unchanged.",
        ),
        (
            Audio,
            "media budget",
            "choose the limit for resident audio and prepared heads. long clips use automatic streaming; short clips stay in ram.",
        ),
        (
            Audio,
            "audio ram",
            "read the amount of shared resident audio and streaming heads.",
        ),
        (
            Audio,
            "stream status",
            "check the live backend, rate, buffer duration, predicted output delay and dropouts (xruns). not measured round-trip latency.",
        ),
        (
            Audio,
            "measure latency",
            "measure a recording loopback or set a manual input offset for the selected route.",
        ),
        (
            Devices,
            "audio input",
            "choose the recording input saved on the selected audio track.",
        ),
        (
            Devices,
            "channels",
            "choose the physical channels recorded on the selected audio track.",
        ),
        (
            Devices,
            "midi input",
            "choose or disconnect the midi keyboard used for live input.",
        ),
        (Devices, "all notes off", "release every held midi note."),
        (
            Devices,
            "open device window",
            "open the instrument editors, including soundfont and LNF-1.",
        ),
        (
            Midi,
            "computer keyboard",
            "play the selected midi track from the computer keys: white a s d f g h j k, black w e t y u. z/x octave, c/v velocity. k turns it on, and plays the top c while it is on.",
        ),
        (
            Midi,
            "octave",
            "shift the computer keyboard one octave with z and x, or the buttons on the midi page.",
        ),
        (
            Midi,
            "velocity",
            "set the strength of new computer-key notes with c and v, or the control on the midi page.",
        ),
        (
            Midi,
            "key layout",
            "reassign which computer key plays each note for a non-us layout, or reset it.",
        ),
        (
            Midi,
            "midi learn",
            "arm a target, move a hardware control on a remote-enabled port, then unlearn or change it in the mapping list.",
        ),
        (
            Plugins,
            "scan now",
            "rescan configured folders for clap, vst3, vst2 and lv2 plug-ins.",
        ),
        (
            Plugins,
            "add folder",
            "add your own folder to the plug-in scan.",
        ),
        (
            Plugins,
            "scan report",
            "check the number of plug-ins found, by format.",
        ),
        (
            Plugins,
            "folders searched",
            "see the built-in and user plug-in folders and how many plug-ins they contain.",
        ),
        (
            Plugins,
            "remove folder",
            "remove a user folder from the scan without deleting anything on disk.",
        ),
        (
            Arrangement,
            "library menu location",
            "pin the library to the left or right edge.",
        ),
        (
            General,
            "hover help",
            "choose the top readout, floating tooltips, or both.",
        ),
        (
            General,
            "autosave keep",
            "keep 3, 5, 10 or 20 recent autosaves per project. file > recover lists them.",
        ),
        (
            General,
            "delete warnings",
            "ask before a channel is removed and before a menu deletes a clip, or delete at once. ctrl+z brings back what was deleted.",
        ),
        (
            General,
            "scale highlight colour",
            "colour of the scale highlight in the piano roll: the rows of the scale and the lamps on their keys.",
        ),
    ]
};

const SHORTCUTS: &[(&str, &str)] = &[
    ("F1 / ctrl+/", "open and focus settings search."),
    ("ctrl+, / F3", "toggle settings / open its devices page."),
    ("ctrl+s / ctrl+o", "save / open a project."),
    (
        "ctrl+shift+r",
        "capture recent hardware midi into an arrangement clip.",
    ),
    ("ctrl+f", "focus the library search."),
    ("space / home", "play or stop / return to the start."),
    (
        "tab / shift+tab",
        "switch arrangement and session / cycle the lower editor.",
    ),
    ("ctrl+z / ctrl+shift+z / ctrl+y", "undo / redo an edit."),
    (
        "ctrl+c / ctrl+v / ctrl+x / ctrl+d",
        "copy / paste / cut / duplicate selected clips.",
    ),
    (
        "S / Delete / Backspace",
        "split the selected arrangement clip at the playhead / delete what is selected: clips, notes, automation points, devices or channels.",
    ),
    (
        "Q / L / R",
        "toggle snap / toggle arrangement loop / reverse selected audio clips.",
    ),
    (
        "left / right",
        "nudge selected clips on the grid (shift: a bar), or seek with no clip selected (shift: a beat).",
    ),
    ("up / down", "move selected clips between tracks."),
    (
        "ctrl+up / ctrl+down",
        "repitch selected audio clips by a semitone (shift: an octave).",
    ),
    (
        "ctrl++ / ctrl+- / ctrl+0",
        "zoom in / out / reset in the editor under the pointer.",
    ),
    (
        "piano roll q / d",
        "open quantize for the selection or active clip / duplicate selected notes after their span.",
    ),
    (
        "piano roll alt+arrows / shift+alt+arrows",
        "move selected notes by one grid step / one midi tick.",
    ),
    (
        "piano roll ctrl+arrows",
        "move selected notes by an octave. up or right raises pitch.",
    ),
    (
        "piano roll 1–9",
        "set the selected notes to 10–90% of maximum midi velocity.",
    ),
    (
        "piano roll ctrl+a / delete",
        "select all visible editable notes / delete selected notes.",
    ),
    (
        "[ / ]",
        "change the octave of the instrument rack's typing keyboard.",
    ),
    (
        "k / z x / c v",
        "computer midi keyboard: turn it on (k) / octave / velocity while it is on.",
    ),
    (
        "escape",
        "close the startup page or cancel an open editor dialog.",
    ),
];

// Explanations for live text with no build-time string: keep project paths,
// current values, error strings and names of installed plug-ins out of the index.
const LIVE_HELP: &[(&str, &str)] = &[
    ("mute", "silence this track. its clips stay in place."),
    (
        "solo",
        "hear only soloed tracks. several tracks can be soloed.",
    ),
    (
        "output peak",
        "shows the current left and right master output peaks.",
    ),
    (
        "source file",
        "the path to the audio clip's original media file.",
    ),
    (
        "copy channel",
        "copy a track's clips, devices and mixer settings to the channel clipboard.",
    ),
    (
        "plug-in error",
        "the error message explains why the plug-in could not be activated.",
    ),
    (
        "plug-in class",
        "one instrument or effect exposed by a plug-in bundle.",
    ),
    (
        "live plug-in",
        "a plug-in instance on the current sound path.",
    ),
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
        title,
        body,
        destination: Destination::Manual,
    });
    let shortcuts = SHORTCUTS.iter().map(|&(title, body)| Entry {
        title,
        body,
        destination: Destination::Shortcut,
    });
    let mut seen = std::collections::BTreeSet::new();
    let signature = super::TIME_SIGNATURE_HELP
        .into_iter()
        .flat_map(|(title, bodies)| bodies.into_iter().map(move |body| (title, body)));
    let hover = HOVER_HELP
        .iter()
        .chain(REGION_HELP)
        .copied()
        .chain(signature)
        .filter(|pair| seen.insert(*pair))
        .map(|(title, body)| Entry {
            title,
            body,
            destination: Destination::Explanation,
        });
    let drivers = super::AUDIO_DRIVER_CHOICES
        .into_iter()
        .map(|(_, title, body)| Entry {
            title,
            body,
            destination: Destination::Setting(SettingsSection::Audio, Some(title)),
        });
    let library_sides = super::LIBRARY_SIDE_CHOICES
        .into_iter()
        .map(|(_, title, body)| Entry {
            title,
            body,
            destination: Destination::Setting(
                SettingsSection::Arrangement,
                Some("library menu location"),
            ),
        });
    let hover_modes = super::HOVER_MODE_CHOICES
        .into_iter()
        .map(|(_, title, body)| Entry {
            title,
            body,
            destination: Destination::Setting(SettingsSection::General, Some("hover help")),
        });
    let eq3 = super::EQ3_BANDS.into_iter().map(|title| Entry {
        title,
        body: super::EQ3_BAND_HELP,
        destination: Destination::Explanation,
    });
    let categories = super::BROWSER_SECTIONS
        .into_iter()
        .map(|(_, _, body)| Entry {
            title: "CATEGORY",
            body,
            destination: Destination::Explanation,
        });
    let pad_grids = super::PAD_SWING_GRIDS.into_iter().map(|(_, body)| Entry {
        title: "PAD SWING GRID",
        body,
        destination: Destination::Explanation,
    });
    let effects = super::BUILTIN_EFFECTS.into_iter().map(|kind| Entry {
        title: kind.label(),
        body: super::effect_description(kind),
        destination: Destination::Explanation,
    });
    let presets = super::PRESETS.iter().map(|preset| Entry {
        title: preset.name,
        body: "select the soundfont preset, then drag it onto a midi track or empty space to assign it.",
        destination: Destination::Explanation,
    });
    let lnf = daw_engine::PARAM_SPECS.iter().map(|spec| Entry {
        title: spec.name,
        body: "LNF-1 parameter. shift: fine. double-click resets.",
        destination: Destination::Explanation,
    });
    let live = LIVE_HELP.iter().map(|&(title, body)| Entry {
        title,
        body,
        destination: Destination::Explanation,
    });
    SearchIndex::new(
        controls
            .chain(drivers)
            .chain(library_sides)
            .chain(hover_modes)
            .chain(pages)
            .chain(shortcuts)
            .chain(hover)
            .chain(eq3)
            .chain(categories)
            .chain(pad_grids)
            .chain(effects)
            .chain(presets)
            .chain(lnf)
            .chain(live)
            .chain(manuals),
    )
});

pub(super) struct SearchIndex {
    pub entries: Vec<Entry>,
    titles: Vec<String>,
    words: BTreeMap<String, Vec<(usize, u8)>>,
}

fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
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
        Self {
            entries,
            titles,
            words: word_index,
        }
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
                } else if term.len() >= 3
                    && word.len().abs_diff(term.len()) <= 4
                    && one_edit(word, term)
                {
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
            .filter(|&i| {
                (hits[i] == terms.len() && !terms.is_empty()) || self.titles[i].contains(&query)
            })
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
        assert!(
            HOVER_HELP
                .iter()
                .chain(REGION_HELP)
                .all(|(title, body)| !title.trim().is_empty() && !body.trim().is_empty())
        );
        assert!(
            SEARCH
                .entries
                .iter()
                .filter(|entry| entry.destination == Destination::Explanation)
                .all(|entry| !entry.title.is_empty() && !entry.body.is_empty())
        );
    }

    #[test]
    fn settings_search_preserves_transport_help_pairs() {
        for (title, body) in [
            ("PLAY", "play from the playhead. key: space."),
            ("PAUSE", "pause here. key: space."),
        ] {
            let explanations: Vec<_> = SEARCH
                .entries
                .iter()
                .filter(|entry| entry.title == title)
                .map(|entry| entry.body)
                .collect();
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
        assert_eq!(
            driver.destination,
            Destination::Setting(SettingsSection::Audio, Some("ALSA"))
        );
        assert!(driver.body.contains("card must be free"));
    }

    #[test]
    fn settings_search_indexes_each_loop_bound_eq3_band() {
        let results = SEARCH.find("0 dB is flat");
        for title in ["LOW", "MID", "HIGH"] {
            assert!(
                results.iter().any(|&i| {
                    let entry = SEARCH.entries[i];
                    entry.title == title && entry.body == "0 dB is flat. double-click resets."
                }),
                "missing EQ3 help for {title}"
            );
        }
    }

    #[test]
    fn settings_search_indexes_loop_bound_setting_help_with_its_destination() {
        for (query, title, section, target) in [
            (
                "beside the track names",
                "LEFT",
                SettingsSection::Arrangement,
                "library menu location",
            ),
            ("short rest", "BOTH", SettingsSection::General, "hover help"),
        ] {
            assert!(
                SEARCH.find(query).iter().any(|&i| {
                    let entry = SEARCH.entries[i];
                    entry.title == title
                        && entry.destination == Destination::Setting(section, Some(target))
                }),
                "missing authored help for {title}"
            );
        }
    }

    #[test]
    fn settings_search_indexes_concrete_loop_bound_help_instead_of_placeholders() {
        for (query, title, expected) in [
            (
                "factory sound library",
                "CATEGORY",
                "show the factory sound library in the list below.",
            ),
            (
                "1/16 grid",
                "PAD SWING GRID",
                "swing this pad on the 1/16 grid: every second 1/16 note is delayed.",
            ),
            (
                "1/8 grid",
                "PAD SWING GRID",
                "swing this pad on the 1/8 grid: every second 1/8 note is delayed.",
            ),
        ] {
            assert!(
                SEARCH.find(query).iter().any(|&i| {
                    let entry = SEARCH.entries[i];
                    entry.title == title && entry.body == expected
                }),
                "missing concrete help for {query}"
            );
        }
    }

    #[test]
    fn streaming_is_described_without_the_removed_switch() {
        assert!(
            !SEARCH
                .entries
                .iter()
                .any(|entry| entry.title == "disk streaming")
        );
        assert!(SEARCH.find("streaming").iter().any(|&i| {
            let entry = SEARCH.entries[i];
            entry.title == "media budget"
                && entry.destination
                    == Destination::Setting(SettingsSection::Audio, Some("media budget"))
        }));
    }

    #[test]
    fn settings_search_finds_the_midi_computer_keyboard_page() {
        let entry = SEARCH.entries[SEARCH.find("computer keyboard")[0]];
        assert_eq!(
            entry.destination,
            Destination::Setting(SettingsSection::Midi, Some("computer keyboard"))
        );
        let layout = SEARCH.entries[SEARCH.find("key layout")[0]];
        assert_eq!(
            layout.destination,
            Destination::Setting(SettingsSection::Midi, Some("key layout"))
        );
    }

    #[test]
    fn settings_search_ranks_titles_and_matches_a_one_edit_typo() {
        let first = SEARCH.entries[SEARCH.find("buffer size")[0]];
        assert_eq!(first.title, "buffer size");
        assert_eq!(
            first.destination,
            Destination::Setting(SettingsSection::Audio, Some("buffer size"))
        );
        assert!(
            SEARCH
                .find("sidechain")
                .iter()
                .any(|&i| SEARCH.entries[i].title == "SIDECHAIN KEY"
                    && SEARCH.entries[i].body.contains("COMP"))
        );
        assert!(
            SEARCH
                .find("swng")
                .iter()
                .any(|&i| SEARCH.entries[i].title.contains("SWING"))
        );
        assert!(
            SEARCH
                .find("graph swaps")
                .iter()
                .any(|&i| SEARCH.entries[i].destination == Destination::Manual
                    && !SEARCH.entries[i].body.is_empty())
        );
        assert_eq!(
            SEARCH.entries[SEARCH.find("F1 / ctrl+/")[0]].destination,
            Destination::Shortcut
        );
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
        let queries = [
            "b",
            "bu",
            "buf",
            "buffer",
            "swng",
            "sidechain",
            "audio buffer",
            "playback sample rate",
        ];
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
        eprintln!(
            "2,000 rows (repeated shipped entries), 800 warm lookups: p95={p95:?}, sample max={:?}",
            measurements.last().unwrap()
        );
        assert!(p95 < std::time::Duration::from_millis(5));
    }
}
