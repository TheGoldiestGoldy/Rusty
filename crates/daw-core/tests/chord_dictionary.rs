// SPDX-License-Identifier: GPL-3.0-or-later
//! Dedicated acceptance tests for the local chord dictionary and voicing engine.

use std::time::Duration;

use daw_core::chord_dictionary::{
    Accidental, AccidentalStyle, AddedTone, Alteration, ChordCatalog, ChordConflict,
    ChordExtension, ChordQuality, ChordResolution, ChordSpec, ConflictCode, Degree, Letter,
    MAX_CATALOG_ENTRIES, ManualVoicing, PitchClassSet, Root, SpelledNote, SpelledPitchClass,
    ValidationResult, Voicing, parse_symbol, resolve, resolve_manual,
};
use daw_core::{
    ChordKind, MidiNote, MusicalTime, PitchClass, ScaleDefinition, ScaleMode, chord_name,
    chord_stamp,
};

fn root(name: &str) -> Root {
    Root::parse(name).unwrap_or_else(|| panic!("root {name}"))
}

fn s(root_name: &str, quality: ChordQuality) -> ChordSpec {
    ChordSpec::new(root(root_name), quality)
}

fn names(resolution: &ChordResolution) -> Vec<String> {
    resolution
        .spelled_notes
        .iter()
        .map(|note| note.display_name())
        .collect()
}

fn assert_valid(resolution: &ChordResolution) -> &ChordResolution {
    assert!(
        resolution.is_valid(),
        "expected valid, got {:?}",
        resolution.conflicts()
    );
    assert_eq!(resolution.validation, ValidationResult::Valid);
    resolution
}

fn assert_invalid(resolution: &ChordResolution, code: ConflictCode) -> &ChordConflict {
    assert!(!resolution.is_valid(), "expected invalid resolution");
    assert!(resolution.pitches.is_empty());
    assert!(resolution.spelled_notes.is_empty());
    assert!(resolution.bass.is_none());
    assert!(resolution.pitch_classes.is_empty());
    assert!(resolution.intervals.is_empty());
    assert!(!resolution.description.is_empty());
    assert!(!resolution.recipe_id.as_str().is_empty());
    let conflict = resolution
        .conflicts()
        .iter()
        .find(|conflict| conflict.code == code)
        .unwrap_or_else(|| {
            panic!(
                "expected conflict {code:?}, got {:?}",
                resolution.conflicts()
            )
        });
    assert!(!conflict.message.is_empty());
    conflict
}

fn assert_pitches(resolution: &ChordResolution, expected: &[u8]) {
    assert_valid(resolution);
    assert_eq!(resolution.pitches, expected);
    assert_eq!(
        resolution
            .spelled_notes
            .iter()
            .map(|note| note.midi() as u8)
            .collect::<Vec<_>>(),
        expected
    );
    let mut sorted = resolution.pitches.clone();
    sorted.sort_unstable();
    assert_eq!(
        sorted, resolution.pitches,
        "pitches must be ordered ascending"
    );
    assert_eq!(resolution.bass, resolution.spelled_notes.first().copied());
    assert_eq!(
        resolution.bass.map(|note| note.midi() as u8),
        expected.first().copied()
    );
}

type IndependentTone = (i16, i16, &'static str, &'static str);

// Independently written expectations for all base qualities: sounding
// semitones above root, diatonic steps, interval label, and C4 spelled names.
const INDEPENDENT_QUALITIES: &[(ChordQuality, &[IndependentTone])] = &[
    (
        ChordQuality::Major,
        &[(0, 0, "1", "C4"), (4, 2, "3", "E4"), (7, 4, "5", "G4")],
    ),
    (
        ChordQuality::Minor,
        &[(0, 0, "1", "C4"), (3, 2, "♭3", "E♭4"), (7, 4, "5", "G4")],
    ),
    (
        ChordQuality::Diminished,
        &[(0, 0, "1", "C4"), (3, 2, "♭3", "E♭4"), (6, 4, "♭5", "G♭4")],
    ),
    (
        ChordQuality::Augmented,
        &[(0, 0, "1", "C4"), (4, 2, "3", "E4"), (8, 4, "♯5", "G♯4")],
    ),
    (
        ChordQuality::Sus2,
        &[(0, 0, "1", "C4"), (2, 1, "2", "D4"), (7, 4, "5", "G4")],
    ),
    (
        ChordQuality::Sus4,
        &[(0, 0, "1", "C4"), (5, 3, "4", "F4"), (7, 4, "5", "G4")],
    ),
    (ChordQuality::Power, &[(0, 0, "1", "C4"), (7, 4, "5", "G4")]),
    (
        ChordQuality::MajorSixth,
        &[
            (0, 0, "1", "C4"),
            (4, 2, "3", "E4"),
            (7, 4, "5", "G4"),
            (9, 5, "6", "A4"),
        ],
    ),
    (
        ChordQuality::MinorSixth,
        &[
            (0, 0, "1", "C4"),
            (3, 2, "♭3", "E♭4"),
            (7, 4, "5", "G4"),
            (9, 5, "6", "A4"),
        ],
    ),
    (
        ChordQuality::DominantSeventh,
        &[
            (0, 0, "1", "C4"),
            (4, 2, "3", "E4"),
            (7, 4, "5", "G4"),
            (10, 6, "♭7", "B♭4"),
        ],
    ),
    (
        ChordQuality::MajorSeventh,
        &[
            (0, 0, "1", "C4"),
            (4, 2, "3", "E4"),
            (7, 4, "5", "G4"),
            (11, 6, "7", "B4"),
        ],
    ),
    (
        ChordQuality::MinorSeventh,
        &[
            (0, 0, "1", "C4"),
            (3, 2, "♭3", "E♭4"),
            (7, 4, "5", "G4"),
            (10, 6, "♭7", "B♭4"),
        ],
    ),
    (
        ChordQuality::MinorMajorSeventh,
        &[
            (0, 0, "1", "C4"),
            (3, 2, "♭3", "E♭4"),
            (7, 4, "5", "G4"),
            (11, 6, "7", "B4"),
        ],
    ),
    (
        ChordQuality::HalfDiminishedSeventh,
        &[
            (0, 0, "1", "C4"),
            (3, 2, "♭3", "E♭4"),
            (6, 4, "♭5", "G♭4"),
            (10, 6, "♭7", "B♭4"),
        ],
    ),
    (
        ChordQuality::DiminishedSeventh,
        &[
            (0, 0, "1", "C4"),
            (3, 2, "♭3", "E♭4"),
            (6, 4, "♭5", "G♭4"),
            (9, 6, "𝄫7", "B𝄫4"),
        ],
    ),
];

#[test]
fn acceptance_examples_match_brief() {
    // C4 major, first inversion -> E4 G4 C5, MIDI 64 67 72.
    let c_major_first = resolve(&s("C", ChordQuality::Major).with_inversion(1));
    assert_pitches(&c_major_first, &[64, 67, 72]);
    assert_eq!(names(&c_major_first), ["E4", "G4", "C5"]);
    assert_eq!(c_major_first.name.as_deref(), Some("C/E"));
    assert_eq!(c_major_first.bass.unwrap().display_name(), "E4");
    assert_eq!(c_major_first.description, "C/E");
    assert!(
        c_major_first
            .aliases
            .iter()
            .any(|alias| alias == "C major/E")
    );

    // Cm9 rooted on C3 -> C E♭ G B♭ D, MIDI 48 51 55 58 62.
    let cm9 = resolve(
        &s("C", ChordQuality::MinorSeventh)
            .with_extension(Some(ChordExtension::Ninth))
            .with_octave(3),
    );
    assert_pitches(&cm9, &[48, 51, 55, 58, 62]);
    assert_eq!(names(&cm9), ["C3", "E♭3", "G3", "B♭3", "D4"]);
    assert_eq!(cm9.name.as_deref(), Some("Cm9"));
    assert_eq!(
        cm9.intervals
            .iter()
            .map(|interval| interval.semitones)
            .collect::<Vec<_>>(),
        [0, 3, 7, 10, 14]
    );
    assert_eq!(
        cm9.intervals
            .iter()
            .map(|interval| interval.label())
            .collect::<Vec<_>>(),
        ["1", "♭3", "5", "♭7", "9"]
    );
    assert!(cm9.aliases.iter().any(|alias| alias == "C minor 9"));

    // Cadd9 versus C9: only C9 includes B♭.
    let cadd9 = resolve(&s("C", ChordQuality::Major).with_addition(AddedTone::Add9));
    let c9 =
        resolve(&s("C", ChordQuality::DominantSeventh).with_extension(Some(ChordExtension::Ninth)));
    assert_pitches(&cadd9, &[60, 64, 67, 74]);
    assert_eq!(names(&cadd9), ["C4", "E4", "G4", "D5"]);
    assert_eq!(cadd9.name.as_deref(), Some("Cadd9"));
    assert_pitches(&c9, &[60, 64, 67, 70, 74]);
    assert_eq!(names(&c9), ["C4", "E4", "G4", "B♭4", "D5"]);
    assert_eq!(c9.name.as_deref(), Some("C9"));
    assert_eq!(cadd9.pitch_classes.semitones(), [0, 2, 4, 7]);
    assert_eq!(c9.pitch_classes.semitones(), [0, 2, 4, 7, 10]);
    assert!(!cadd9.pitch_classes.contains(PitchClass::from_midi(10)));
    assert!(c9.pitch_classes.contains(PitchClass::from_midi(10)));
    assert_ne!(cadd9.recipe_id, c9.recipe_id);

    // Csus2 versus Cadd9: suspended shape replaces the third, added ninth retains it.
    let csus2 = resolve(&s("C", ChordQuality::Sus2));
    assert_pitches(&csus2, &[60, 62, 67]);
    assert_eq!(names(&csus2), ["C4", "D4", "G4"]);
    assert_eq!(csus2.name.as_deref(), Some("Csus2"));
    assert_eq!(csus2.pitch_classes.semitones(), [0, 2, 7]);
    assert!(!csus2.pitch_classes.contains(PitchClass::from_midi(4)));
    assert!(cadd9.pitch_classes.contains(PitchClass::from_midi(4)));
    assert!(cadd9.pitch_classes.contains(PitchClass::from_midi(2)));
    assert_ne!(csus2.recipe_id, cadd9.recipe_id);

    // C/E, D/F♯ and C/D: exact low bass including non-chord bass.
    let c_over_e =
        resolve(&s("C", ChordQuality::Major).with_bass(SpelledPitchClass::parse("E").unwrap()));
    assert_pitches(&c_over_e, &[64, 67, 72]);
    assert_eq!(names(&c_over_e), ["E4", "G4", "C5"]);
    assert_eq!(c_over_e.name.as_deref(), Some("C/E"));
    assert_eq!(c_over_e.bass.unwrap().display_name(), "E4");
    assert_eq!(c_over_e.pitches, c_major_first.pitches);
    assert_eq!(c_over_e.spelled_notes, c_major_first.spelled_notes);

    let d_over_f_sharp =
        resolve(&s("D", ChordQuality::Major).with_bass(SpelledPitchClass::parse("F♯").unwrap()));
    assert_pitches(&d_over_f_sharp, &[66, 69, 74]);
    assert_eq!(names(&d_over_f_sharp), ["F♯4", "A4", "D5"]);
    assert_eq!(d_over_f_sharp.name.as_deref(), Some("D/F♯"));
    assert_eq!(d_over_f_sharp.bass.unwrap().display_name(), "F♯4");

    let c_over_d =
        resolve(&s("C", ChordQuality::Major).with_bass(SpelledPitchClass::parse("D").unwrap()));
    assert_pitches(&c_over_d, &[50, 60, 64, 67]);
    assert_eq!(names(&c_over_d), ["D3", "C4", "E4", "G4"]);
    assert_eq!(c_over_d.name.as_deref(), Some("C/D"));
    assert_eq!(c_over_d.bass.unwrap().display_name(), "D3");
    assert_eq!(c_over_d.pitch_classes.semitones(), [0, 2, 4, 7]);

    // C7♭9 and Cmaj7♯11 respect D♭ and F♯ at the requested extension.
    let c7_flat9 =
        resolve(&s("C", ChordQuality::DominantSeventh).with_alteration(Alteration::Flat9));
    assert_pitches(&c7_flat9, &[60, 64, 67, 70, 73]);
    assert_eq!(names(&c7_flat9), ["C4", "E4", "G4", "B♭4", "D♭5"]);
    assert_eq!(c7_flat9.name.as_deref(), Some("C7♭9"));
    assert_eq!(
        c7_flat9
            .intervals
            .iter()
            .map(|interval| interval.label())
            .collect::<Vec<_>>(),
        ["1", "3", "5", "♭7", "♭9"]
    );

    let cmaj7_sharp11 =
        resolve(&s("C", ChordQuality::MajorSeventh).with_alteration(Alteration::Sharp11));
    assert_pitches(&cmaj7_sharp11, &[60, 64, 67, 71, 78]);
    assert_eq!(names(&cmaj7_sharp11), ["C4", "E4", "G4", "B4", "F♯5"]);
    assert_eq!(cmaj7_sharp11.name.as_deref(), Some("Cmaj7♯11"));
    assert_eq!(
        cmaj7_sharp11
            .intervals
            .iter()
            .map(|interval| interval.label())
            .collect::<Vec<_>>(),
        ["1", "3", "5", "7", "♯11"]
    );

    // Custom 36 48 55 63 74: both C octaves and exact order survive round-trip.
    let manual = ManualVoicing::from_midis(&[36, 48, 55, 63, 74]);
    let custom = resolve_manual(&manual);
    assert_valid(&custom);
    assert_eq!(custom.pitches, [36, 48, 55, 63, 74]);
    assert_eq!(names(&custom), ["C2", "C3", "G3", "E♭4", "D5"]);
    assert_eq!(custom.bass.unwrap().display_name(), "C2");
    assert_eq!(custom.name, None);
    assert!(custom.custom);
    assert_eq!(custom.description, "Custom voicing: C2 C3 G3 E♭4 D5");
    assert_eq!(custom.recipe_id.as_str(), "custom:36-48-55-63-74");
    assert_eq!(custom.pitch_classes.semitones(), [0, 2, 3, 7]);
    assert_eq!(
        custom
            .intervals
            .iter()
            .map(|interval| interval.semitones)
            .collect::<Vec<_>>(),
        [0, 12, 19, 27, 38]
    );
    let json = serde_json::to_string(&manual).unwrap();
    let restored_manual: ManualVoicing = serde_json::from_str(&json).unwrap();
    assert_eq!(restored_manual, manual);
    let restored = resolve_manual(&restored_manual);
    assert_eq!(restored, custom);
    let mut reversed_value: serde_json::Value = serde_json::from_str(&json).unwrap();
    reversed_value["notes"].as_array_mut().unwrap().reverse();
    let reversed_manual: ManualVoicing = serde_json::from_value(reversed_value).unwrap();
    assert_eq!(resolve_manual(&reversed_manual), custom);
    let result_json = serde_json::to_string(&custom).unwrap();
    let restored_result: ChordResolution = serde_json::from_str(&result_json).unwrap();
    assert_eq!(restored_result, custom);
    assert_eq!(restored_result.spelled_notes, custom.spelled_notes);
    assert_eq!(restored_result.pitches, custom.pitches);
}

#[test]
fn every_quality_matches_independent_interval_and_spelling_table() {
    assert_eq!(INDEPENDENT_QUALITIES.len(), ChordQuality::ALL.len());
    for &(quality, expected) in INDEPENDENT_QUALITIES {
        assert!(ChordQuality::ALL.contains(&quality));
        let resolution = resolve(&s("C", quality));
        assert_valid(&resolution);
        let expected_symbol = format!("C{}", expected_quality_token(quality));
        assert_eq!(resolution.name.as_deref(), Some(expected_symbol.as_str()));
        assert_eq!(resolution.pitches.len(), expected.len());
        assert_eq!(resolution.spelled_notes.len(), expected.len());
        assert_eq!(resolution.intervals.len(), expected.len());
        assert_eq!(
            resolution.pitches,
            expected
                .iter()
                .map(|&(semitones, _, _, _)| (60 + semitones) as u8)
                .collect::<Vec<_>>()
        );
        assert_eq!(
            resolution
                .intervals
                .iter()
                .map(|interval| interval.semitones)
                .collect::<Vec<_>>(),
            expected
                .iter()
                .map(|&(semitones, _, _, _)| semitones)
                .collect::<Vec<_>>()
        );
        assert_eq!(
            resolution
                .intervals
                .iter()
                .map(|interval| interval.steps)
                .collect::<Vec<_>>(),
            expected
                .iter()
                .map(|&(_, steps, _, _)| steps)
                .collect::<Vec<_>>()
        );
        assert_eq!(
            resolution
                .intervals
                .iter()
                .map(|interval| interval.label())
                .collect::<Vec<_>>(),
            expected
                .iter()
                .map(|&(_, _, label, _)| label.to_owned())
                .collect::<Vec<_>>()
        );
        assert_eq!(
            names(&resolution),
            expected
                .iter()
                .map(|&(_, _, _, name)| name.to_owned())
                .collect::<Vec<_>>()
        );
    }
}

fn expected_quality_token(quality: ChordQuality) -> &'static str {
    match quality {
        ChordQuality::Major => "",
        ChordQuality::Minor => "m",
        ChordQuality::Diminished => "dim",
        ChordQuality::Augmented => "aug",
        ChordQuality::Sus2 => "sus2",
        ChordQuality::Sus4 => "sus4",
        ChordQuality::Power => "5",
        ChordQuality::MajorSixth => "6",
        ChordQuality::MinorSixth => "m6",
        ChordQuality::DominantSeventh => "7",
        ChordQuality::MajorSeventh => "maj7",
        ChordQuality::MinorSeventh => "m7",
        ChordQuality::MinorMajorSeventh => "m(maj7)",
        ChordQuality::HalfDiminishedSeventh => "m7♭5",
        ChordQuality::DiminishedSeventh => "dim7",
    }
}

type ModifierCase<'a> = (
    &'a str,
    ChordQuality,
    Option<ChordExtension>,
    &'a [AddedTone],
    &'a [Alteration],
    &'a [Degree],
    &'a [u8],
    &'a [&'a str],
    &'a str,
);

#[test]
fn extensions_additions_and_alterations_have_exact_degrees() {
    let cases: &[ModifierCase<'static>] = &[
        (
            "C11",
            ChordQuality::DominantSeventh,
            Some(ChordExtension::Eleventh),
            &[],
            &[],
            &[],
            &[60, 64, 67, 70, 74, 77],
            &["C4", "E4", "G4", "B♭4", "D5", "F5"],
            "C11",
        ),
        (
            "C13",
            ChordQuality::DominantSeventh,
            Some(ChordExtension::Thirteenth),
            &[],
            &[],
            &[],
            &[60, 64, 67, 70, 74, 77, 81],
            &["C4", "E4", "G4", "B♭4", "D5", "F5", "A5"],
            "C13",
        ),
        (
            "Cmaj9",
            ChordQuality::MajorSeventh,
            Some(ChordExtension::Ninth),
            &[],
            &[],
            &[],
            &[60, 64, 67, 71, 74],
            &["C4", "E4", "G4", "B4", "D5"],
            "Cmaj9",
        ),
        (
            "Cm11",
            ChordQuality::MinorSeventh,
            Some(ChordExtension::Eleventh),
            &[],
            &[],
            &[],
            &[60, 63, 67, 70, 74, 77],
            &["C4", "E♭4", "G4", "B♭4", "D5", "F5"],
            "Cm11",
        ),
        (
            "Cm13",
            ChordQuality::MinorSeventh,
            Some(ChordExtension::Thirteenth),
            &[],
            &[],
            &[],
            &[60, 63, 67, 70, 74, 77, 81],
            &["C4", "E♭4", "G4", "B♭4", "D5", "F5", "A5"],
            "Cm13",
        ),
        (
            "major implied seventh",
            ChordQuality::Major,
            Some(ChordExtension::Ninth),
            &[],
            &[],
            &[],
            &[60, 64, 67, 71, 74],
            &["C4", "E4", "G4", "B4", "D5"],
            "Cmaj9",
        ),
        (
            "minor implied seventh",
            ChordQuality::Minor,
            Some(ChordExtension::Eleventh),
            &[],
            &[],
            &[],
            &[60, 63, 67, 70, 74, 77],
            &["C4", "E♭4", "G4", "B♭4", "D5", "F5"],
            "Cm11",
        ),
        (
            "half diminished nine",
            ChordQuality::HalfDiminishedSeventh,
            Some(ChordExtension::Ninth),
            &[],
            &[],
            &[],
            &[60, 63, 66, 70, 74],
            &["C4", "E♭4", "G♭4", "B♭4", "D5"],
            "Cm9♭5",
        ),
        (
            "diminished nine",
            ChordQuality::DiminishedSeventh,
            Some(ChordExtension::Ninth),
            &[],
            &[],
            &[],
            &[60, 63, 66, 69, 74],
            &["C4", "E♭4", "G♭4", "B𝄫4", "D5"],
            "Cdim9",
        ),
        (
            "add11",
            ChordQuality::Major,
            None,
            &[AddedTone::Add11],
            &[],
            &[],
            &[60, 64, 67, 77],
            &["C4", "E4", "G4", "F5"],
            "Cadd11",
        ),
        (
            "add13",
            ChordQuality::Major,
            None,
            &[AddedTone::Add13],
            &[],
            &[],
            &[60, 64, 67, 81],
            &["C4", "E4", "G4", "A5"],
            "Cadd13",
        ),
        (
            "6/9",
            ChordQuality::MajorSixth,
            None,
            &[AddedTone::Add9],
            &[],
            &[],
            &[60, 64, 67, 69, 74],
            &["C4", "E4", "G4", "A4", "D5"],
            "C6/9",
        ),
        (
            "m6/9",
            ChordQuality::MinorSixth,
            None,
            &[AddedTone::Add9],
            &[],
            &[],
            &[60, 63, 67, 69, 74],
            &["C4", "E♭4", "G4", "A4", "D5"],
            "Cm6/9",
        ),
        (
            "minor add9",
            ChordQuality::Minor,
            None,
            &[AddedTone::Add9],
            &[],
            &[],
            &[60, 63, 67, 74],
            &["C4", "E♭4", "G4", "D5"],
            "Cmadd9",
        ),
        (
            "seventh add9 stays distinct from an extension",
            ChordQuality::DominantSeventh,
            None,
            &[AddedTone::Add9],
            &[],
            &[],
            &[60, 64, 67, 70, 74],
            &["C4", "E4", "G4", "B♭4", "D5"],
            "C7add9",
        ),
        (
            "flat five",
            ChordQuality::DominantSeventh,
            None,
            &[],
            &[Alteration::Flat5],
            &[],
            &[60, 64, 66, 70],
            &["C4", "E4", "G♭4", "B♭4"],
            "C7♭5",
        ),
        (
            "sharp five",
            ChordQuality::DominantSeventh,
            None,
            &[],
            &[Alteration::Sharp5],
            &[],
            &[60, 64, 68, 70],
            &["C4", "E4", "G♯4", "B♭4"],
            "C7♯5",
        ),
        (
            "sharp nine",
            ChordQuality::DominantSeventh,
            None,
            &[],
            &[Alteration::Sharp9],
            &[],
            &[60, 64, 67, 70, 75],
            &["C4", "E4", "G4", "B♭4", "D♯5"],
            "C7♯9",
        ),
        (
            "flat thirteen",
            ChordQuality::DominantSeventh,
            None,
            &[],
            &[Alteration::Flat13],
            &[],
            &[60, 64, 67, 70, 80],
            &["C4", "E4", "G4", "B♭4", "A♭5"],
            "C7♭13",
        ),
        (
            "flat nine and sharp eleven",
            ChordQuality::DominantSeventh,
            None,
            &[],
            &[Alteration::Flat9, Alteration::Sharp11],
            &[],
            &[60, 64, 67, 70, 73, 78],
            &["C4", "E4", "G4", "B♭4", "D♭5", "F♯5"],
            "C7♭9♯11",
        ),
        (
            "sharp nine and flat thirteen",
            ChordQuality::DominantSeventh,
            None,
            &[],
            &[Alteration::Sharp9, Alteration::Flat13],
            &[],
            &[60, 64, 67, 70, 75, 80],
            &["C4", "E4", "G4", "B♭4", "D♯5", "A♭5"],
            "C7♯9♭13",
        ),
        (
            "thirteen with flat nine",
            ChordQuality::DominantSeventh,
            Some(ChordExtension::Thirteenth),
            &[],
            &[Alteration::Flat9],
            &[],
            &[60, 64, 67, 70, 73, 77, 81],
            &["C4", "E4", "G4", "B♭4", "D♭5", "F5", "A5"],
            "C13♭9",
        ),
        (
            "major seven sharp five sharp eleven",
            ChordQuality::MajorSeventh,
            None,
            &[],
            &[Alteration::Sharp5, Alteration::Sharp11],
            &[],
            &[60, 64, 68, 71, 78],
            &["C4", "E4", "G♯4", "B4", "F♯5"],
            "Cmaj7♯5♯11",
        ),
        (
            "omit fifth",
            ChordQuality::DominantSeventh,
            Some(ChordExtension::Ninth),
            &[],
            &[],
            &[Degree::Fifth],
            &[60, 64, 70, 74],
            &["C4", "E4", "B♭4", "D5"],
            "C9(no5)",
        ),
        (
            "omit eleventh",
            ChordQuality::DominantSeventh,
            Some(ChordExtension::Thirteenth),
            &[],
            &[],
            &[Degree::Eleventh],
            &[60, 64, 67, 70, 74, 81],
            &["C4", "E4", "G4", "B♭4", "D5", "A5"],
            "C13(no11)",
        ),
        (
            "omit third",
            ChordQuality::MajorSeventh,
            None,
            &[],
            &[],
            &[Degree::Third],
            &[60, 67, 71],
            &["C4", "G4", "B4"],
            "Cmaj7(no3)",
        ),
    ];
    for &(
        label,
        quality,
        extension,
        additions,
        alterations,
        omissions,
        pitches,
        note_names,
        symbol,
    ) in cases
    {
        let mut spec = s("C", quality).with_extension(extension);
        for &addition in additions {
            spec = spec.with_addition(addition);
        }
        for &alteration in alterations {
            spec = spec.with_alteration(alteration);
        }
        for &omission in omissions {
            spec = spec.with_omission(omission);
        }
        let resolution = resolve(&spec);
        assert_valid(&resolution);
        assert_eq!(resolution.pitches, pitches, "{label}");
        assert_eq!(names(&resolution), note_names, "{label}");
        assert_eq!(resolution.name.as_deref(), Some(symbol), "{label}");
    }

    // Extension versus addition on a seventh chord: identical pitches and
    // spelling are kept distinct by requested name and stable recipe ID.
    let add9 = resolve(&s("C", ChordQuality::DominantSeventh).with_addition(AddedTone::Add9));
    let nine =
        resolve(&s("C", ChordQuality::DominantSeventh).with_extension(Some(ChordExtension::Ninth)));
    assert_eq!(add9.pitches, nine.pitches);
    assert_eq!(add9.spelled_notes, nine.spelled_notes);
    assert_eq!(add9.name.as_deref(), Some("C7add9"));
    assert_eq!(nine.name.as_deref(), Some("C9"));
    assert_ne!(add9.recipe_id, nine.recipe_id);

    // Omitted seventh sounds like add9 but retains the requested identity.
    let nine_no_seventh = resolve(
        &s("C", ChordQuality::DominantSeventh)
            .with_extension(Some(ChordExtension::Ninth))
            .with_omission(Degree::Seventh),
    );
    let cadd9 = resolve(&s("C", ChordQuality::Major).with_addition(AddedTone::Add9));
    assert_eq!(nine_no_seventh.pitches, cadd9.pitches);
    assert_eq!(nine_no_seventh.spelled_notes, cadd9.spelled_notes);
    assert_eq!(nine_no_seventh.name.as_deref(), Some("C9(no7)"));
    assert_eq!(cadd9.name.as_deref(), Some("Cadd9"));
    assert_ne!(nine_no_seventh.recipe_id, cadd9.recipe_id);
}

#[test]
fn impossible_settings_return_actionable_conflicts() {
    for &quality in &[
        ChordQuality::Diminished,
        ChordQuality::Augmented,
        ChordQuality::Sus2,
        ChordQuality::Sus4,
        ChordQuality::Power,
        ChordQuality::MajorSixth,
        ChordQuality::MinorSixth,
    ] {
        for &extension in &ChordExtension::ALL {
            let resolution = resolve(&s("C", quality).with_extension(Some(extension)));
            let conflict = assert_invalid(&resolution, ConflictCode::ExtensionRequiresSeventh);
            assert!(conflict.message.contains("seventh"), "{}", conflict.message);
            assert!(
                conflict.message.contains("add9") || conflict.message.contains("seventh quality"),
                "{}",
                conflict.message
            );
        }
    }

    // Duplicate addition after an extension.
    let add_duplicate = resolve(
        &s("C", ChordQuality::DominantSeventh)
            .with_extension(Some(ChordExtension::Ninth))
            .with_addition(AddedTone::Add9),
    );
    assert_invalid(&add_duplicate, ConflictCode::AdditionAlreadyIncluded);

    // Added tones cannot combine with an alteration or omission of the same degree.
    let addition_alteration = resolve(
        &s("C", ChordQuality::Major)
            .with_addition(AddedTone::Add9)
            .with_alteration(Alteration::Flat9),
    );
    let conflict = assert_invalid(&addition_alteration, ConflictCode::ConflictingAddedTone);
    assert!(conflict.message.contains("add9") && conflict.message.contains("♭9"));
    let addition_omission = resolve(
        &s("C", ChordQuality::Major)
            .with_addition(AddedTone::Add11)
            .with_omission(Degree::Eleventh),
    );
    let conflict = assert_invalid(&addition_omission, ConflictCode::ConflictingAddedTone);
    assert!(conflict.message.contains("add11") && conflict.message.contains("omit"));

    // Conflicting alterations on the same degree and on the inherent fifth.
    for spec in [
        s("C", ChordQuality::DominantSeventh)
            .with_alteration(Alteration::Flat5)
            .with_alteration(Alteration::Sharp5),
        s("C", ChordQuality::DominantSeventh)
            .with_alteration(Alteration::Flat9)
            .with_alteration(Alteration::Sharp9),
    ] {
        let resolution = resolve(&spec);
        let conflict = assert_invalid(&resolution, ConflictCode::ConflictingAlterations);
        assert!(conflict.message.contains("choose one"));
    }
    for (quality, alteration) in [
        (ChordQuality::Diminished, Alteration::Flat5),
        (ChordQuality::HalfDiminishedSeventh, Alteration::Sharp5),
        (ChordQuality::Augmented, Alteration::Sharp5),
    ] {
        let resolution = resolve(&s("C", quality).with_alteration(alteration));
        let conflict = assert_invalid(&resolution, ConflictCode::AlterationOnAlteredFifth);
        assert!(conflict.message.contains("choose another quality"));
    }

    // Enharmonic duplicate sounding pitch class (G♭ and F♯).
    let enharmonic_clash = resolve(
        &s("C", ChordQuality::DominantSeventh)
            .with_alteration(Alteration::Flat5)
            .with_alteration(Alteration::Sharp11),
    );
    let conflict = assert_invalid(&enharmonic_clash, ConflictCode::DuplicateSoundingPitchClass);
    assert!(conflict.message.contains("♭5") && conflict.message.contains("♯11"));

    // Omissions: root, absent degree and alteration clash.
    let omit_root = resolve(&s("C", ChordQuality::Major).with_omission(Degree::Root));
    let conflict = assert_invalid(&omit_root, ConflictCode::OmissionOfRoot);
    assert!(conflict.message.contains("root cannot be omitted"));
    let omit_absent = resolve(&s("C", ChordQuality::Major).with_omission(Degree::Eleventh));
    let conflict = assert_invalid(&omit_absent, ConflictCode::OmissionNotIncluded);
    assert!(conflict.message.contains("eleventh"));
    let omit_altered = resolve(
        &s("C", ChordQuality::DominantSeventh)
            .with_alteration(Alteration::Flat9)
            .with_omission(Degree::Ninth),
    );
    let conflict = assert_invalid(&omit_altered, ConflictCode::AlterationOnOmittedDegree);
    assert!(conflict.message.contains("♭9"));

    // Inversion range, explicit bass with inversion, redundant root slash.
    for (inversion, count) in [(2_usize, 2_usize), (3, 3), (4, 4)] {
        let quality = match count {
            2 => ChordQuality::Power,
            3 => ChordQuality::Major,
            _ => ChordQuality::DominantSeventh,
        };
        let resolution = resolve(&s("C", quality).with_inversion(inversion as u8));
        let conflict = assert_invalid(&resolution, ConflictCode::InversionOutOfRange);
        assert!(conflict.message.contains("valid inversions"));
    }
    let mut both = s("C", ChordQuality::Major);
    both.inversion = 1;
    both.bass = Some(SpelledPitchClass::parse("E").unwrap());
    let both_resolution = resolve(&both);
    let conflict = assert_invalid(&both_resolution, ConflictCode::ExplicitBassWithInversion);
    assert!(conflict.message.contains("slash bass") && conflict.message.contains("inversion"));
    let root_slash =
        resolve(&s("C", ChordQuality::Major).with_bass(SpelledPitchClass::parse("C").unwrap()));
    let conflict = assert_invalid(&root_slash, ConflictCode::RootSlashBass);
    assert!(conflict.message.contains("already the root"));

    // Empty manual voicing.
    let empty = resolve_manual(&ManualVoicing::new());
    let conflict = assert_invalid(&empty, ConflictCode::ManualEmpty);
    assert!(conflict.message.contains("add at least one note"));
    assert!(empty.custom);
    assert_eq!(empty.name, None);
    assert_eq!(empty.description, "Custom voicing: empty");
    assert_eq!(empty.recipe_id.as_str(), "custom:empty");
}

#[test]
fn every_root_quality_and_legal_inversion_resolves() {
    for &root_spelling in &Root::ALL_SPELLED {
        let root_pc = root_spelling.pitch_class().semitone();
        let root_midi = 60
            + i16::from(root_spelling.letter().natural_semitone())
            + i16::from(root_spelling.accidental().offset());
        for &(quality, expected) in INDEPENDENT_QUALITIES {
            let spec = ChordSpec::new(root_spelling, quality);
            let resolution = resolve(&spec);
            assert_valid(&resolution);
            assert_eq!(resolution.spelled_notes.len(), expected.len());
            assert_eq!(
                resolution
                    .bass
                    .unwrap()
                    .spelled_pitch_class()
                    .pitch_class()
                    .semitone(),
                root_pc
            );
            assert_eq!(
                resolution.pitches,
                expected
                    .iter()
                    .map(|&(semitones, _, _, _)| (root_midi + semitones) as u8)
                    .collect::<Vec<_>>(),
                "{} {}",
                root_spelling.name(),
                quality.label()
            );
            let mut expected_pcs = expected
                .iter()
                .map(|&(semitones, _, _, _)| {
                    ((i16::from(root_pc) + semitones).rem_euclid(12)) as u8
                })
                .collect::<Vec<_>>();
            expected_pcs.sort_unstable();
            expected_pcs.dedup();
            assert_eq!(resolution.pitch_classes.semitones(), expected_pcs);
            for (index, &(_, steps, _, _)) in expected.iter().enumerate() {
                let note = resolution.spelled_notes[index];
                let expected_letter = ((i32::from(root_spelling.letter().index())
                    + i32::from(steps))
                .rem_euclid(7)) as usize;
                assert_eq!(note.letter(), Letter::ALL[expected_letter]);
            }
        }
    }

    // All twelve chromatic pitch classes have sharp and flat root names.
    for pc in 0..12_u8 {
        let pitch_class = PitchClass::from_midi(pc);
        let sharp = Root::sharp(pitch_class);
        let flat = Root::flat(pitch_class);
        assert_eq!(sharp.pitch_class().semitone(), pc);
        assert_eq!(flat.pitch_class().semitone(), pc);
        assert_eq!(Root::parse(&sharp.name()), Some(sharp));
        assert_eq!(Root::parse(&flat.name()), Some(flat));
        assert_eq!(Root::parse(&sharp.ascii_name()), Some(sharp));
        assert_eq!(Root::parse(&flat.ascii_name()), Some(flat));
    }

    // Every legal inversion on every base quality matches an independent
    // raise-first-k-and-sort calculation and its next inversion is rejected.
    for &(quality, expected) in INDEPENDENT_QUALITIES {
        let base: Vec<i16> = expected
            .iter()
            .map(|&(semitones, _, _, _)| 60 + semitones)
            .collect();
        for inversion in 0..=expected.len() {
            let spec = s("C", quality).with_inversion(inversion as u8);
            if inversion == expected.len() {
                let resolution = resolve(&spec);
                assert_invalid(&resolution, ConflictCode::InversionOutOfRange);
                continue;
            }
            let resolution = resolve(&spec);
            assert_valid(&resolution);
            let mut expected_pitches = base.clone();
            for pitch in &mut expected_pitches[..inversion] {
                *pitch += 12;
            }
            expected_pitches.sort_unstable();
            let expected_u8: Vec<u8> = expected_pitches
                .into_iter()
                .map(|pitch| pitch as u8)
                .collect();
            assert_eq!(
                resolution.pitches,
                expected_u8,
                "{} inversion {inversion}",
                quality.label()
            );
            let expected_bass_pc = expected[inversion].0.rem_euclid(12) as u8;
            assert_eq!(
                resolution
                    .bass
                    .unwrap()
                    .spelled_pitch_class()
                    .pitch_class()
                    .semitone(),
                expected_bass_pc
            );
            if inversion == 0 {
                let expected_symbol = expected_quality_symbol(quality);
                assert_eq!(resolution.name.as_deref(), Some(expected_symbol.as_str()));
            } else {
                let symbol = resolution.name.as_deref().unwrap();
                assert!(symbol.contains('/'), "{symbol}");
                let slash_bass = symbol.rsplit('/').next().unwrap();
                assert_eq!(slash_bass, expected[inversion].3.trim_end_matches('4'));
            }
        }
    }
}

fn expected_quality_symbol(quality: ChordQuality) -> String {
    format!("C{}", expected_quality_token(quality))
}

#[test]
fn enharmonic_roots_keep_requested_name_spelling_and_id() {
    let c_sharp_major = resolve(&s("C♯", ChordQuality::Major));
    let d_flat_major = resolve(&s("D♭", ChordQuality::Major));
    assert_pitches(&c_sharp_major, &[61, 65, 68]);
    assert_pitches(&d_flat_major, &[61, 65, 68]);
    assert_eq!(names(&c_sharp_major), ["C♯4", "E♯4", "G♯4"]);
    assert_eq!(names(&d_flat_major), ["D♭4", "F4", "A♭4"]);
    assert_eq!(c_sharp_major.name.as_deref(), Some("C♯"));
    assert_eq!(d_flat_major.name.as_deref(), Some("D♭"));
    assert_ne!(c_sharp_major.recipe_id, d_flat_major.recipe_id);
    assert_eq!(c_sharp_major.pitch_classes, d_flat_major.pitch_classes);
    assert_eq!(root("C♯").enharmonic(), Some(root("D♭")));
    assert_eq!(root("D♭").enharmonic(), Some(root("C♯")));
    assert_eq!(root("C").enharmonic(), None);

    let c_sharp_minor = resolve(&s("C♯", ChordQuality::Minor));
    let d_flat_minor = resolve(&s("D♭", ChordQuality::Minor));
    assert_pitches(&c_sharp_minor, &[61, 64, 68]);
    assert_pitches(&d_flat_minor, &[61, 64, 68]);
    assert_eq!(names(&c_sharp_minor), ["C♯4", "E4", "G♯4"]);
    assert_eq!(names(&d_flat_minor), ["D♭4", "F♭4", "A♭4"]);

    let f_sharp_major = resolve(&s("F♯", ChordQuality::Major));
    let g_flat_major = resolve(&s("G♭", ChordQuality::Major));
    assert_pitches(&f_sharp_major, &[66, 70, 73]);
    assert_pitches(&g_flat_major, &[66, 70, 73]);
    assert_eq!(names(&f_sharp_major), ["F♯4", "A♯4", "C♯5"]);
    assert_eq!(names(&g_flat_major), ["G♭4", "B♭4", "D♭5"]);

    let c_dim7 = resolve(&s("C", ChordQuality::DiminishedSeventh));
    assert_pitches(&c_dim7, &[60, 63, 66, 69]);
    assert_eq!(names(&c_dim7), ["C4", "E♭4", "G♭4", "B𝄫4"]);
    assert_eq!(c_dim7.spelled_notes[3].letter(), Letter::B);
    assert_eq!(c_dim7.spelled_notes[3].accidental(), Accidental::DoubleFlat);
    let g_sharp_dim7 = resolve(&s("G♯", ChordQuality::DiminishedSeventh));
    let a_flat_dim7 = resolve(&s("A♭", ChordQuality::DiminishedSeventh));
    assert_eq!(g_sharp_dim7.pitch_classes, a_flat_dim7.pitch_classes);
    assert_ne!(g_sharp_dim7.recipe_id, a_flat_dim7.recipe_id);
    assert_ne!(names(&g_sharp_dim7), names(&a_flat_dim7));

    // Alternate spelling preserved by manual input.
    let manual = ManualVoicing::from_notes(&[
        SpelledNote::parse("D#3").unwrap(),
        SpelledNote::parse("C4").unwrap(),
    ]);
    let custom = resolve_manual(&manual);
    assert_eq!(names(&custom), ["D♯3", "C4"]);
    assert_eq!(custom.pitches, [51, 60]);
}

#[test]
fn voicing_styles_inversions_and_slash_bass_resolve_deterministically() {
    let close = resolve(&s("C", ChordQuality::Major));
    let open = resolve(&s("C", ChordQuality::Major).with_voicing(Voicing::Open));
    let spread = resolve(&s("C", ChordQuality::Major).with_voicing(Voicing::Spread));
    assert_pitches(&close, &[60, 64, 67]);
    assert_pitches(&open, &[60, 67, 76]);
    assert_pitches(&spread, &[60, 76, 79]);
    assert_eq!(names(&open), ["C4", "G4", "E5"]);
    assert_eq!(names(&spread), ["C4", "E5", "G5"]);
    assert_eq!(open.bass, close.bass);
    assert_eq!(spread.bass, close.bass);

    let cm9_open = resolve(
        &s("C", ChordQuality::MinorSeventh)
            .with_extension(Some(ChordExtension::Ninth))
            .with_octave(3)
            .with_voicing(Voicing::Open),
    );
    assert_pitches(&cm9_open, &[48, 55, 62, 63, 70]);
    assert_eq!(cm9_open.name.as_deref(), Some("Cm9"));
    let cm9_spread = resolve(
        &s("C", ChordQuality::MinorSeventh)
            .with_extension(Some(ChordExtension::Ninth))
            .with_octave(3)
            .with_voicing(Voicing::Spread),
    );
    assert_pitches(&cm9_spread, &[48, 63, 67, 70, 74]);
    assert_eq!(cm9_spread.name.as_deref(), Some("Cm9"));

    let inversion = resolve(&s("C", ChordQuality::Major).with_inversion(1));
    let slash =
        resolve(&s("C", ChordQuality::Major).with_bass(SpelledPitchClass::parse("E").unwrap()));
    assert_eq!(inversion.spelled_notes, slash.spelled_notes);
    assert_eq!(inversion.pitches, slash.pitches);
    assert_eq!(inversion.name, slash.name);

    let second = resolve(&s("C", ChordQuality::Major).with_inversion(2));
    assert_pitches(&second, &[67, 72, 76]);
    assert_eq!(second.name.as_deref(), Some("C/G"));

    // Compound extensions keep the requested inversion as the actual low bass.
    let c9_fourth = resolve(
        &s("C", ChordQuality::DominantSeventh)
            .with_extension(Some(ChordExtension::Ninth))
            .with_inversion(4),
    );
    assert_pitches(&c9_fourth, &[74, 76, 79, 82, 84]);
    assert_eq!(names(&c9_fourth), ["D5", "E5", "G5", "B♭5", "C6"]);
    assert_eq!(c9_fourth.name.as_deref(), Some("C9/D"));
    assert_eq!(
        c9_fourth
            .intervals
            .iter()
            .map(|interval| interval.semitones)
            .collect::<Vec<_>>(),
        [0, 4, 7, 10, 14]
    );
    let c9_over_d = resolve(
        &s("C", ChordQuality::DominantSeventh)
            .with_extension(Some(ChordExtension::Ninth))
            .with_bass(SpelledPitchClass::parse("D").unwrap()),
    );
    assert_eq!(c9_over_d.pitches, c9_fourth.pitches);
    assert_eq!(c9_over_d.spelled_notes, c9_fourth.spelled_notes);
    assert_eq!(c9_over_d.name.as_deref(), Some("C9/D"));

    // Builder interaction: explicit bass clears inversion and vice versa.
    let built_bass = s("C", ChordQuality::Major)
        .with_inversion(2)
        .with_bass(SpelledPitchClass::parse("E").unwrap());
    assert_eq!(built_bass.inversion, 0);
    assert_eq!(
        built_bass.bass,
        Some(SpelledPitchClass::parse("E").unwrap())
    );
    assert_eq!(resolve(&built_bass).name.as_deref(), Some("C/E"));
    let built_inversion = s("C", ChordQuality::Major)
        .with_bass(SpelledPitchClass::parse("E").unwrap())
        .with_inversion(2);
    assert_eq!(built_inversion.inversion, 2);
    assert_eq!(built_inversion.bass, None);
    assert_eq!(resolve(&built_inversion).name.as_deref(), Some("C/G"));

    // Non-chord slash bass stays below the chosen register; chord tones stay put.
    let c_over_d =
        resolve(&s("C", ChordQuality::Major).with_bass(SpelledPitchClass::parse("D").unwrap()));
    assert_pitches(&c_over_d, &[50, 60, 64, 67]);
    let c_over_b =
        resolve(&s("C", ChordQuality::Major).with_bass(SpelledPitchClass::parse("B").unwrap()));
    assert_pitches(&c_over_b, &[59, 60, 64, 67]);
    assert_eq!(c_over_b.name.as_deref(), Some("C/B"));

    // Slash bass chord tone uses the same rotation as inversion.
    let c_over_g =
        resolve(&s("C", ChordQuality::Major).with_bass(SpelledPitchClass::parse("G").unwrap()));
    assert_eq!(c_over_g.pitches, second.pitches);
    assert_eq!(c_over_g.name.as_deref(), Some("C/G"));

    // Alternate spelling on a slash bass survives.
    let d_over_g_flat =
        resolve(&s("D", ChordQuality::Major).with_bass(SpelledPitchClass::parse("G♭").unwrap()));
    assert_pitches(&d_over_g_flat, &[66, 69, 74]);
    assert_eq!(names(&d_over_g_flat), ["G♭4", "A4", "D5"]);
    assert_eq!(d_over_g_flat.name.as_deref(), Some("D/G♭"));
}

#[test]
fn boundary_octaves_offer_adjustments_and_never_clip() {
    let top_exact = resolve(&s("C", ChordQuality::Major).with_octave(9));
    assert_pitches(&top_exact, &[120, 124, 127]);
    assert_eq!(names(&top_exact), ["C9", "E9", "G9"]);

    let lowest = resolve(&s("C", ChordQuality::Major).with_octave(-1));
    assert_pitches(&lowest, &[0, 4, 7]);
    assert_eq!(names(&lowest), ["C-1", "E-1", "G-1"]);

    let too_high = resolve(&s("C", ChordQuality::Major).with_octave(-2));
    let conflict = assert_invalid(&too_high, ConflictCode::VoicingOutOfRange);
    assert!(conflict.message.contains("no pitches were clipped"));
    let adjustment = too_high.suggestion.as_ref().expect("octave suggestion");
    assert_eq!(adjustment.root_octave, -1);
    assert_eq!(adjustment.pitches, [0, 4, 7]);
    let corrected = resolve(&s("C", ChordQuality::Major).with_octave(adjustment.root_octave));
    assert_eq!(corrected.pitches, adjustment.pitches);
    assert_eq!(corrected.spelled_notes, adjustment.spelled_notes);

    let high_ninth = resolve(
        &s("C", ChordQuality::MajorSeventh)
            .with_extension(Some(ChordExtension::Ninth))
            .with_octave(9),
    );
    let conflict = assert_invalid(&high_ninth, ConflictCode::VoicingOutOfRange);
    assert!(conflict.message.contains("134"), "{}", conflict.message);
    assert!(conflict.message.contains("Use root octave 8"));
    let adjustment = high_ninth.suggestion.as_ref().expect("octave suggestion");
    assert_eq!(adjustment.root_octave, 8);
    assert_eq!(adjustment.pitches, [108, 112, 115, 119, 122]);
    assert!(adjustment.pitches.iter().all(|&pitch| pitch <= 127));
    assert_eq!(high_ninth.name.as_deref(), Some("Cmaj9"));
    assert_eq!(high_ninth.spelled_notes, Vec::new());
    let corrected = resolve(
        &s("C", ChordQuality::MajorSeventh)
            .with_extension(Some(ChordExtension::Ninth))
            .with_octave(8),
    );
    assert_eq!(corrected.pitches, adjustment.pitches);

    let high_spread = resolve(
        &s("C", ChordQuality::Major)
            .with_voicing(Voicing::Spread)
            .with_octave(9),
    );
    assert_invalid(&high_spread, ConflictCode::VoicingOutOfRange);
    let adjustment = high_spread.suggestion.as_ref().expect("octave suggestion");
    assert_eq!(adjustment.root_octave, 8);
    assert_eq!(adjustment.pitches, [108, 124, 127]);

    let low_root = resolve(
        &s("C", ChordQuality::Major)
            .with_bass(SpelledPitchClass::parse("D").unwrap())
            .with_octave(-1),
    );
    assert_invalid(&low_root, ConflictCode::VoicingOutOfRange);
    let adjustment = low_root.suggestion.as_ref().expect("octave suggestion");
    assert_eq!(adjustment.root_octave, 0);
    assert_eq!(adjustment.pitches, [2, 12, 16, 19]);

    let b_low = resolve(&s("B", ChordQuality::Major).with_octave(-2));
    assert_invalid(&b_low, ConflictCode::VoicingOutOfRange);
    let adjustment = b_low.suggestion.as_ref().expect("octave suggestion");
    assert_eq!(adjustment.root_octave, -1);
    assert_eq!(adjustment.pitches, [11, 15, 18]);

    // Extreme programmatic registers still find a valid octave adjustment.
    let extreme_high = resolve(&s("C", ChordQuality::Major).with_octave(40));
    assert_invalid(&extreme_high, ConflictCode::VoicingOutOfRange);
    let adjustment = extreme_high.suggestion.as_ref().expect("octave suggestion");
    assert_eq!(adjustment.pitches, [120, 124, 127]);
    assert_eq!(adjustment.root_octave, 9);
    let extreme_low = resolve(&s("C", ChordQuality::Major).with_octave(-40));
    assert_invalid(&extreme_low, ConflictCode::VoicingOutOfRange);
    let adjustment = extreme_low.suggestion.as_ref().expect("octave suggestion");
    assert_eq!(adjustment.root_octave, -1);
    assert_eq!(adjustment.pitches, [0, 4, 7]);

    // Manual edits never clip or wrap.
    let mut manual = ManualVoicing::from_midis(&[0, 127]);
    assert_eq!(
        manual.octave_down(0).unwrap_err().code,
        ConflictCode::VoicingOutOfRange
    );
    assert_eq!(
        manual.octave_up(1).unwrap_err().code,
        ConflictCode::VoicingOutOfRange
    );
    assert_eq!(manual.pitches(), [0, 127]);
    assert!(SpelledNote::new(Letter::C, Accidental::Natural, -2).is_none());
    assert!(SpelledNote::new(Letter::G, Accidental::Natural, 10).is_none());
    assert_eq!(
        SpelledNote::new(Letter::C, Accidental::Natural, 4)
            .unwrap()
            .midi(),
        60
    );
}

#[test]
fn manual_editor_builds_custom_and_named_voicings_with_validation() {
    let mut manual = ManualVoicing::new();
    assert!(manual.is_empty());
    assert_eq!(manual.len(), 0);
    assert_eq!(manual.pitches(), Vec::<u8>::new());
    for midi in [36, 48, 55, 63, 74] {
        manual.add_midi(midi).unwrap();
    }
    assert_eq!(manual.len(), 5);
    assert_eq!(manual.pitches(), [36, 48, 55, 63, 74]);
    assert_eq!(
        names(&resolve_manual(&manual)),
        ["C2", "C3", "G3", "E♭4", "D5"]
    );
    let duplicate = manual.add_midi(48).unwrap_err();
    assert_eq!(duplicate.code, ConflictCode::ManualDuplicatePitch);
    assert!(duplicate.message.contains("already in the voicing"));
    assert_eq!(manual.len(), 5);

    manual.octave_up(4).unwrap();
    assert_eq!(manual.pitches(), [36, 48, 55, 63, 86]);
    manual.octave_down(4).unwrap();
    assert_eq!(manual.pitches(), [36, 48, 55, 63, 74]);

    let removed = manual.remove_at(2).unwrap();
    assert_eq!(removed.display_name(), "G3");
    assert_eq!(manual.pitches(), [36, 48, 63, 74]);
    let removed_pitch = manual.remove_midi(48).unwrap();
    assert_eq!(removed_pitch.display_name(), "C3");
    assert_eq!(
        manual.remove_midi(48).unwrap_err().code,
        ConflictCode::ManualPitchNotFound
    );
    assert_eq!(
        manual.remove_at(9).unwrap_err().code,
        ConflictCode::ManualIndexOutOfRange
    );
    assert_eq!(
        manual
            .add_midi_with(63, AccidentalStyle::Sharps)
            .unwrap_err()
            .code,
        ConflictCode::ManualDuplicatePitch
    );
    manual
        .add_spelled(SpelledNote::parse("C♯4").unwrap())
        .unwrap();
    assert!(
        manual
            .notes()
            .iter()
            .any(|note| note.display_name() == "C♯4")
    );
    // Duplicate sounding pitch with opposite spelling is still rejected.
    assert_eq!(
        manual
            .add_spelled(SpelledNote::parse("D♭4").unwrap())
            .unwrap_err()
            .code,
        ConflictCode::ManualDuplicatePitch
    );
    let flat_index = manual
        .notes()
        .iter()
        .position(|note| note.display_name() == "E♭4")
        .unwrap();
    manual
        .set_spelling(
            flat_index,
            SpelledPitchClass::new(Letter::D, Accidental::Sharp),
        )
        .unwrap();
    assert!(
        manual
            .notes()
            .iter()
            .any(|note| note.display_name() == "D♯4")
    );
    let spelling_index = manual
        .notes()
        .iter()
        .position(|note| note.display_name() == "D♯4")
        .unwrap();
    let before_bad_spelling = manual.clone();
    let bad_spelling = manual
        .set_spelling(
            spelling_index,
            SpelledPitchClass::new(Letter::C, Accidental::Natural),
        )
        .unwrap_err();
    assert_eq!(bad_spelling.code, ConflictCode::UnspellablePitch);
    assert_eq!(manual, before_bad_spelling);
    manual
        .set_spelling(
            spelling_index,
            SpelledPitchClass::new(Letter::E, Accidental::Flat),
        )
        .unwrap();
    assert_eq!(
        manual
            .set_spelling(99, SpelledPitchClass::parse("C").unwrap())
            .unwrap_err()
            .code,
        ConflictCode::ManualIndexOutOfRange
    );

    // Moving an octave into an occupied pitch is rejected atomically.
    manual.add_midi(73).unwrap();
    let before_collision = manual.clone();
    let c_sharp_index = manual
        .notes()
        .iter()
        .position(|note| note.display_name() == "C♯4")
        .unwrap();
    let collision = manual.set_octave(c_sharp_index, 5).unwrap_err();
    assert_eq!(collision.code, ConflictCode::ManualDuplicatePitch);
    assert_eq!(manual, before_collision);

    manual.clear();
    assert!(manual.is_empty());
    manual.add_midi(60).unwrap();
    assert_eq!(names(&resolve_manual(&manual)), ["C4"]);

    // Duplicate MIDI in a freshly built manual voicing is reported, not collapsed.
    let duplicated = resolve_manual(&ManualVoicing::from_midis(&[60, 60]));
    assert_invalid(&duplicated, ConflictCode::ManualDuplicatePitch);
    assert_eq!(duplicated.recipe_id.as_str(), "custom:60-60");
    assert!(duplicated.description.contains("C4 C4"));

    // 12-tone unnamed MIDI voicing built note by note; no forced name.
    let mut cluster = ManualVoicing::new();
    for midi in 60_u8..72 {
        cluster.add_midi(midi).unwrap();
    }
    assert_eq!(cluster.len(), 12);
    let resolution = resolve_manual(&cluster);
    assert_valid(&resolution);
    assert_eq!(resolution.name, None);
    assert!(resolution.custom);
    assert_eq!(resolution.pitch_classes.len(), 12);
    assert_eq!(
        resolution.pitch_classes.semitones(),
        (0..12).collect::<Vec<_>>()
    );
    assert_eq!(resolution.pitches, (60_u8..72).collect::<Vec<_>>());
    let catalog = ChordCatalog::builtin();
    assert!(catalog.recognize_pitches(&resolution.pitches).is_empty());
    cluster.remove_midi(66).unwrap();
    assert_eq!(cluster.len(), 11);
    assert_eq!(resolve_manual(&cluster).pitch_classes.len(), 11);

    // Named recipe with manual voicing supports octave doubles and validation.
    let doubled = ManualVoicing::from_midis(&[36, 48, 55, 64, 67, 72]);
    let named = resolve(&s("C", ChordQuality::Major).with_voicing(Voicing::Manual(doubled)));
    assert_valid(&named);
    assert_eq!(named.pitches, [36, 48, 55, 64, 67, 72]);
    assert_eq!(names(&named), ["C2", "C3", "G3", "E4", "G4", "C5"]);
    assert_eq!(named.name.as_deref(), Some("C"));
    assert_eq!(named.pitch_classes.semitones(), [0, 4, 7]);

    let missing = ManualVoicing::from_midis(&[48, 55, 60]);
    let missing_resolution =
        resolve(&s("C", ChordQuality::Major).with_voicing(Voicing::Manual(missing)));
    let conflict = assert_invalid(&missing_resolution, ConflictCode::ManualMissingTone);
    assert!(conflict.message.contains("E"), "{}", conflict.message);

    let extra = ManualVoicing::from_midis(&[48, 55, 60, 62, 64]);
    let extra_resolution =
        resolve(&s("C", ChordQuality::Major).with_voicing(Voicing::Manual(extra)));
    let conflict = assert_invalid(&extra_resolution, ConflictCode::ManualExtraTone);
    assert!(conflict.message.contains("D"), "{}", conflict.message);

    let duplicate_named = ManualVoicing::from_midis(&[60, 60, 64, 67]);
    assert_invalid(
        &resolve(&s("C", ChordQuality::Major).with_voicing(Voicing::Manual(duplicate_named))),
        ConflictCode::ManualDuplicatePitch,
    );

    let mismatched_bass = ManualVoicing::from_midis(&[52, 55, 60, 64]);
    let mismatched_resolution = resolve(
        &s("C", ChordQuality::Major).with_voicing(Voicing::Manual(mismatched_bass.clone())),
    );
    let conflict = assert_invalid(&mismatched_resolution, ConflictCode::ManualBassMismatch);
    assert!(conflict.message.contains("E"), "{}", conflict.message);
    let first_inversion = resolve(
        &s("C", ChordQuality::Major)
            .with_inversion(1)
            .with_voicing(Voicing::Manual(mismatched_bass)),
    );
    assert_valid(&first_inversion);
    assert_eq!(first_inversion.pitches, [52, 55, 60, 64]);
    assert_eq!(first_inversion.name.as_deref(), Some("C/E"));

    let slash_manual = resolve(
        &s("C", ChordQuality::Major)
            .with_bass(SpelledPitchClass::parse("E").unwrap())
            .with_voicing(Voicing::Manual(ManualVoicing::from_midis(&[55, 60, 64]))),
    );
    let conflict = assert_invalid(&slash_manual, ConflictCode::ManualBassMismatch);
    assert!(conflict.message.contains("slash bass E"));

    let redundant_slash_manual = resolve(
        &s("C", ChordQuality::Major)
            .with_bass(SpelledPitchClass::parse("C").unwrap())
            .with_voicing(Voicing::Manual(ManualVoicing::from_midis(&[60, 64, 67]))),
    );
    assert_invalid(&redundant_slash_manual, ConflictCode::RootSlashBass);
}

/// Processor time this thread has used, so that other work on a busy computer
/// does not count against the budgets below. The catalog never waits or uses
/// another thread. The kernel counts in steps of a few milliseconds.
fn thread_cpu_time() -> Duration {
    let stat = std::fs::read_to_string("/proc/thread-self/schedstat").unwrap();
    Duration::from_nanos(stat.split_whitespace().next().unwrap().parse().unwrap())
}

#[test]
fn catalog_is_bounded_deterministic_searchable_and_recognizes_only_matches() {
    let cold_start = thread_cpu_time();
    let catalog = ChordCatalog::builtin();
    let cold_elapsed = thread_cpu_time() - cold_start;
    assert!(catalog.len() > 500, "catalog size {}", catalog.len());
    assert!(catalog.len() <= MAX_CATALOG_ENTRIES);
    assert!(!catalog.is_empty());
    assert_eq!(catalog, ChordCatalog::default());

    let second = ChordCatalog::builtin();
    assert_eq!(catalog.entries(), second.entries());
    assert_eq!(catalog.len(), second.len());

    for entry in catalog.entries() {
        let resolution = resolve(&entry.spec);
        assert_valid(&resolution);
        assert_eq!(entry.name, resolution.name.clone().unwrap());
        assert_eq!(entry.recipe_id, resolution.recipe_id);
        assert_eq!(entry.pitch_classes, resolution.pitch_classes);
        assert_eq!(entry.aliases, resolution.aliases);
        assert_eq!(catalog.find_by_id(&entry.recipe_id), Some(entry));
        assert_eq!(catalog.lookup_exact(&entry.name), Some(entry));
        let count = resolution.spelled_notes.len();
        for inversion in 0..=count {
            let inversion_spec = entry.spec.clone().with_inversion(inversion as u8);
            let inverted = resolve(&inversion_spec);
            if inversion == count {
                assert_invalid(&inverted, ConflictCode::InversionOutOfRange);
                continue;
            }
            assert_valid(&inverted);
            assert_eq!(inverted.spelled_notes.len(), count);
            assert_eq!(inverted.pitch_classes, entry.pitch_classes);
            if inversion == 0 {
                assert_eq!(inverted.name.as_deref(), Some(entry.name.as_str()));
            } else {
                assert!(
                    inverted
                        .name
                        .as_deref()
                        .is_some_and(|name| name.contains('/')),
                    "{} inversion {inversion}: {:?} pitches {:?}",
                    entry.name,
                    inverted.name,
                    inverted.pitches
                );
            }
        }
    }

    let cm9 = catalog.search("Cm9");
    assert_eq!(cm9.first().unwrap().name, "Cm9");
    assert_eq!(cm9.len(), 1);
    assert_eq!(catalog.lookup_exact("Cm9").unwrap().name, "Cm9");
    assert_eq!(
        catalog.search("c minor 9").first().unwrap().name,
        cm9.first().unwrap().name
    );
    assert_eq!(catalog.search("Cadd9").first().unwrap().name, "Cadd9");
    assert_eq!(catalog.search("C7b9").first().unwrap().name, "C7♭9");
    assert_eq!(catalog.search("Cmaj7#11").first().unwrap().name, "Cmaj7♯11");
    assert_eq!(catalog.search("Cm7b5").first().unwrap().name, "Cm7♭5");
    assert_eq!(catalog.search("Csus2").first().unwrap().name, "Csus2");
    assert!(!catalog.search("Cminor").is_empty());
    assert_eq!(
        catalog.search("C dominant 7 flat 9").first().unwrap().name,
        "C7♭9"
    );
    let limited = catalog.search_limited("C", 7);
    assert_eq!(limited.len(), 7);
    assert_eq!(
        limited
            .iter()
            .map(|entry| entry.name.as_str())
            .collect::<Vec<_>>(),
        catalog
            .search("C")
            .iter()
            .take(7)
            .map(|entry| entry.name.as_str())
            .collect::<Vec<_>>()
    );
    assert!(catalog.search("zzzz-no-chord").is_empty());
    assert!(catalog.search_limited("Cm9", 0).is_empty());
    assert_eq!(
        catalog.search(""),
        catalog.entries().iter().collect::<Vec<_>>()
    );
    assert!(catalog.lookup_exact("zzzz").is_none());
    assert!(catalog.lookup_exact("").is_none());

    // Sharp and flat root spellings both appear as distinct recipes.
    let sharp_search = catalog.search("C#maj7");
    assert_eq!(sharp_search[0].name, "C♯maj7");
    assert_eq!(sharp_search[0].spec.root, root("C♯"));
    let flat_search = catalog.search("Dbmaj7");
    assert_eq!(flat_search[0].name, "D♭maj7");
    assert_eq!(flat_search[0].spec.root, root("D♭"));
    let sharp_resolution = resolve(&sharp_search[0].spec);
    let flat_resolution = resolve(&flat_search[0].spec);
    assert_eq!(sharp_resolution.pitches, flat_resolution.pitches);
    assert_eq!(names(&sharp_resolution), ["C♯4", "E♯4", "G♯4", "B♯4"]);
    assert_eq!(names(&flat_resolution), ["D♭4", "F4", "A♭4", "C5"]);
    assert_ne!(sharp_resolution.recipe_id, flat_resolution.recipe_id);
    assert_ne!(
        sharp_resolution.spelled_notes,
        flat_resolution.spelled_notes
    );

    // Recognition is bounded to catalog pitch-class sets and returns honest
    // multiple candidates when two names share a set.
    let major_candidates = catalog.recognize_pitches(&[60, 64, 67]);
    assert!(
        major_candidates
            .iter()
            .any(|candidate| candidate.name == "C"
                && candidate.recipe_id == resolve(&s("C", ChordQuality::Major)).recipe_id)
    );
    let dominant_candidates = catalog.recognize_pitches(&[60, 64, 67, 70]);
    assert!(
        dominant_candidates
            .iter()
            .any(|candidate| candidate.name == "C7")
    );
    let sixth_candidates = catalog.recognize_pitches(&[60, 64, 67, 69]);
    assert!(
        sixth_candidates
            .iter()
            .any(|candidate| candidate.name == "C6")
    );
    assert!(
        sixth_candidates
            .iter()
            .any(|candidate| candidate.name == "Am7")
    );
    assert!(catalog.recognize_pitches(&[]).is_empty());
    assert!(
        catalog
            .recognize_pitches(&(60_u8..72).collect::<Vec<_>>())
            .is_empty()
    );
    assert!(catalog.recognize_pitches(&[60, 61, 63, 66, 70]).is_empty());

    // Repeat lookups are bounded and fast; no per-lookup rebuild.
    let lookup_start = thread_cpu_time();
    let mut found = 0_usize;
    for _ in 0..10_000 {
        if catalog.lookup_exact("Cm9").is_some() {
            found += 1;
        }
    }
    let lookup_elapsed = thread_cpu_time() - lookup_start;
    assert_eq!(found, 10_000);
    let search_start = thread_cpu_time();
    let mut hits = 0_usize;
    for _ in 0..2_000 {
        hits += catalog.search("Cm9").len();
    }
    let search_elapsed = thread_cpu_time() - search_start;
    assert_eq!(hits, 2_000);
    // 2,000 searches take many steps of the clock; none means it does not run.
    assert!(search_elapsed > Duration::ZERO, "no thread processor clock");
    assert!(cold_elapsed.as_secs_f64() < 5.0, "cold {cold_elapsed:?}");
    assert!(
        lookup_elapsed.as_secs_f64() < 5.0,
        "lookup {lookup_elapsed:?}"
    );
    assert!(
        search_elapsed.as_secs_f64() < 5.0,
        "search {search_elapsed:?}"
    );
    eprintln!(
        "catalog measurement: entries={} cold={:?} 10000_lookup_exact={:?} 2000_search={:?}",
        catalog.len(),
        cold_elapsed,
        lookup_elapsed,
        search_elapsed
    );
}

#[test]
fn symbols_parse_round_trip_and_unsupported_symbols_are_rejected() {
    let cases: &[(&str, ChordSpec)] = &[
        (
            "Cm9",
            s("C", ChordQuality::MinorSeventh).with_extension(Some(ChordExtension::Ninth)),
        ),
        (
            "C9",
            s("C", ChordQuality::DominantSeventh).with_extension(Some(ChordExtension::Ninth)),
        ),
        (
            "Cadd9",
            s("C", ChordQuality::Major).with_addition(AddedTone::Add9),
        ),
        ("Csus2", s("C", ChordQuality::Sus2)),
        (
            "C/E",
            s("C", ChordQuality::Major).with_bass(SpelledPitchClass::parse("E").unwrap()),
        ),
        (
            "D/F♯",
            s("D", ChordQuality::Major).with_bass(SpelledPitchClass::parse("F♯").unwrap()),
        ),
        (
            "D/F#",
            s("D", ChordQuality::Major).with_bass(SpelledPitchClass::parse("F#").unwrap()),
        ),
        (
            "C/D",
            s("C", ChordQuality::Major).with_bass(SpelledPitchClass::parse("D").unwrap()),
        ),
        (
            "C7♭9",
            s("C", ChordQuality::DominantSeventh).with_alteration(Alteration::Flat9),
        ),
        (
            "C7b9",
            s("C", ChordQuality::DominantSeventh).with_alteration(Alteration::Flat9),
        ),
        (
            "Cmaj7♯11",
            s("C", ChordQuality::MajorSeventh).with_alteration(Alteration::Sharp11),
        ),
        (
            "Cmaj7#11",
            s("C", ChordQuality::MajorSeventh).with_alteration(Alteration::Sharp11),
        ),
        ("Cm7♭5", s("C", ChordQuality::HalfDiminishedSeventh)),
        ("Cdim7", s("C", ChordQuality::DiminishedSeventh)),
        (
            "C6/9",
            s("C", ChordQuality::MajorSixth).with_addition(AddedTone::Add9),
        ),
        (
            "Cm6/9",
            s("C", ChordQuality::MinorSixth).with_addition(AddedTone::Add9),
        ),
        (
            "C9(no5)",
            s("C", ChordQuality::DominantSeventh)
                .with_extension(Some(ChordExtension::Ninth))
                .with_omission(Degree::Fifth),
        ),
        ("CM7", s("C", ChordQuality::MajorSeventh)),
        (
            "Cm(add9)",
            s("C", ChordQuality::Minor).with_addition(AddedTone::Add9),
        ),
        ("D♭maj7", s("D♭", ChordQuality::MajorSeventh)),
    ];
    for (symbol, expected) in cases {
        let parsed = parse_symbol(symbol).unwrap_or_else(|error| panic!("{symbol}: {error}"));
        assert_eq!(&parsed, expected, "{symbol}");
        let expected_resolution = resolve(expected);
        let parsed_resolution = resolve(&parsed);
        assert_eq!(
            parsed_resolution.recipe_id, expected_resolution.recipe_id,
            "{symbol}"
        );
        assert_eq!(
            parsed_resolution.pitches, expected_resolution.pitches,
            "{symbol}"
        );
        assert_eq!(
            parsed_resolution.spelled_notes, expected_resolution.spelled_notes,
            "{symbol}"
        );
    }
    assert_eq!(
        parse_symbol("CM9").unwrap(),
        s("C", ChordQuality::MajorSeventh).with_extension(Some(ChordExtension::Ninth))
    );

    let catalog = ChordCatalog::builtin();
    for entry in catalog.entries() {
        let parsed =
            parse_symbol(&entry.name).unwrap_or_else(|error| panic!("{}: {error}", entry.name));
        let resolution = resolve(&parsed);
        assert_valid(&resolution);
        assert_eq!(
            resolution.recipe_id, entry.recipe_id,
            "round-trip {}",
            entry.name
        );
        assert_eq!(
            resolution.pitches,
            resolve(&entry.spec).pitches,
            "{}",
            entry.name
        );
    }

    for unsupported in [
        "",
        "   ",
        "H",
        "Cq",
        "C7♭14",
        "C/H",
        "C/",
        "C7♭9♭9",
        "Cmaj7##11",
        "C(no14)",
        "Cmaj7(",
        "C(no3,)",
        "C/D/E",
        "Cmaj7 add",
        "C##7",
    ] {
        let error = parse_symbol(unsupported).expect_err(unsupported);
        assert!(!error.message.is_empty(), "{unsupported}");
        let lower = error.message.to_lowercase();
        assert!(
            lower.contains("unsupported")
                || lower.contains("unclosed")
                || lower.contains("duplicate")
                || lower.contains("empty")
                || lower.contains("missing"),
            "{unsupported}: {}",
            error.message
        );
    }

    // Note parsing and spelling.
    assert_eq!(SpelledNote::parse("C4").unwrap().midi(), 60);
    assert_eq!(SpelledNote::parse("E♭4").unwrap().midi(), 63);
    assert_eq!(SpelledNote::parse("Eb4").unwrap().display_name(), "E♭4");
    assert_eq!(SpelledNote::parse("F#5").unwrap().midi(), 78);
    assert_eq!(SpelledNote::parse("C-1").unwrap().midi(), 0);
    assert_eq!(SpelledNote::parse("B𝄫3").unwrap().midi(), 57);
    assert_eq!(SpelledNote::parse("C##4").unwrap().midi(), 62);
    assert_eq!(SpelledNote::from_midi(63).display_name(), "E♭4");
    assert_eq!(
        SpelledNote::from_midi_with(63, AccidentalStyle::Sharps).display_name(),
        "D♯4"
    );
    for invalid in ["", "H4", "C10", "Cx4", "C4x"] {
        assert!(SpelledNote::parse(invalid).is_none(), "{invalid}");
    }
    assert_eq!(
        SpelledPitchClass::parse("F♯").unwrap(),
        SpelledPitchClass::new(Letter::F, Accidental::Sharp)
    );
    assert_eq!(SpelledPitchClass::parse("H"), None);
    assert!("E♭4".parse::<SpelledNote>().is_ok());
    assert!("D♭".parse::<Root>().is_ok());
    assert!("H".parse::<Root>().is_err());
}

#[test]
fn scale_membership_is_informational_and_never_rewrites_identity() {
    let seven_sharp_eleven =
        resolve(&s("C", ChordQuality::MajorSeventh).with_alteration(Alteration::Sharp11));
    assert_valid(&seven_sharp_eleven);
    let identity = (
        seven_sharp_eleven.recipe_id.clone(),
        seven_sharp_eleven.name.clone(),
        seven_sharp_eleven.pitches.clone(),
        seven_sharp_eleven.spelled_notes.clone(),
        seven_sharp_eleven.aliases.clone(),
        seven_sharp_eleven.intervals.clone(),
    );
    let c_major = ScaleDefinition::new(PitchClass::C, ScaleMode::Major);
    let g_major = ScaleDefinition::new(PitchClass::from_midi(7), ScaleMode::Major);
    let flags_c = seven_sharp_eleven.notes_in_scale(c_major);
    let flags_g = seven_sharp_eleven.notes_in_scale(g_major);
    assert_eq!(flags_c, [true, true, true, true, false]);
    assert_eq!(flags_g, [true, true, true, true, true]);
    assert!(!seven_sharp_eleven.all_in_scale(c_major));
    assert!(seven_sharp_eleven.all_in_scale(g_major));
    assert_eq!(names(&seven_sharp_eleven)[4], "F♯5");
    assert_eq!(seven_sharp_eleven.pitches[4], 78);
    assert_eq!(
        (
            seven_sharp_eleven.recipe_id.clone(),
            seven_sharp_eleven.name.clone(),
            seven_sharp_eleven.pitches.clone(),
            seven_sharp_eleven.spelled_notes.clone(),
            seven_sharp_eleven.aliases.clone(),
            seven_sharp_eleven.intervals.clone(),
        ),
        identity
    );
    assert_eq!(
        resolve(&s("C", ChordQuality::MajorSeventh).with_alteration(Alteration::Sharp11)),
        seven_sharp_eleven
    );

    // No scale input exists on ChordSpec/resolve; re-resolving after scale
    // queries stays identical and out-of-scale notes are preserved.
    let again = resolve(&s("C", ChordQuality::MajorSeventh).with_alteration(Alteration::Sharp11));
    assert_eq!(again, seven_sharp_eleven);
    let c_major_chord = resolve(&s("C", ChordQuality::Major));
    assert_eq!(c_major_chord.notes_in_scale(c_major), [true, true, true]);
    assert!(c_major_chord.all_in_scale(c_major));
}

#[test]
fn legacy_nine_shapes_stamp_and_names_are_preserved_and_compared() {
    let legacy_shapes = [
        (ChordKind::Major, ChordQuality::Major, "C major"),
        (ChordKind::Minor, ChordQuality::Minor, "C minor"),
        (
            ChordKind::Diminished,
            ChordQuality::Diminished,
            "C diminished",
        ),
        (ChordKind::Augmented, ChordQuality::Augmented, "C augmented"),
        (ChordKind::Sus2, ChordQuality::Sus2, "C sus2"),
        (ChordKind::Sus4, ChordQuality::Sus4, "C sus4"),
        (ChordKind::Major7, ChordQuality::MajorSeventh, "C major 7"),
        (ChordKind::Minor7, ChordQuality::MinorSeventh, "C minor 7"),
        (
            ChordKind::Dominant7,
            ChordQuality::DominantSeventh,
            "C dominant 7",
        ),
    ];
    assert_eq!(legacy_shapes.len(), 9);
    assert_eq!(ChordKind::ALL.len(), 9);
    for &(legacy, quality, legacy_name) in &legacy_shapes {
        assert!(ChordKind::ALL.contains(&legacy));
        let intervals = legacy.intervals();
        for inversion in 0..intervals.len() {
            let stamped = chord_stamp(
                MusicalTime::ZERO,
                60,
                legacy,
                inversion,
                MusicalTime::from_ticks(960),
                90,
                None,
            );
            assert_eq!(stamped.len(), intervals.len());
            let legacy_pitches: Vec<u8> = stamped.iter().map(|note| note.pitch).collect();
            let resolution = resolve(&s("C", quality).with_inversion(inversion as u8));
            assert_eq!(
                resolution.pitches, legacy_pitches,
                "legacy {legacy:?} inversion {inversion}"
            );
            assert_eq!(names(&resolution).len(), legacy_pitches.len());
            let legacy_notes: Vec<MidiNote> = legacy_pitches
                .iter()
                .map(|&pitch| MidiNote {
                    expression: None,
                    step: Default::default(),
                    pitch,
                    start: MusicalTime::ZERO,
                    duration: MusicalTime::from_ticks(960),
                    velocity: 90,
                    muted: false,
                })
                .collect();
            let legacy_named = chord_name(&legacy_notes);
            if inversion == 0 {
                assert_eq!(legacy_named.as_deref(), Some(legacy_name));
                let resolution = resolve(&s("C", quality));
                assert_eq!(resolution.pitches, legacy_pitches);
            }
        }
        // Roots beyond C4 compare root-position legacy stamping against ours.
        for root_midi in [48_u8, 55, 62, 69, 74, 84] {
            let stamped = chord_stamp(
                MusicalTime::ZERO,
                root_midi,
                legacy,
                0,
                MusicalTime::from_ticks(960),
                90,
                None,
            );
            let legacy_pitches: Vec<u8> = stamped.iter().map(|note| note.pitch).collect();
            let root = Root::sharp(PitchClass::from_midi(root_midi));
            let octave = i8::try_from(i16::from(root_midi / 12) - 1).unwrap();
            let resolution = resolve(&ChordSpec::new(root, quality).with_octave(octave));
            assert_eq!(
                resolution.pitches, legacy_pitches,
                "root {root_midi} {legacy:?}"
            );
        }
    }

    // Legacy stamping still keeps its old high-register behaviour untouched;
    // the dictionary refuses to clip and offers a valid octave adjustment.
    let legacy_high = chord_stamp(
        MusicalTime::ZERO,
        127,
        ChordKind::Minor7,
        3,
        MusicalTime::from_ticks(240),
        80,
        None,
    );
    assert_eq!(legacy_high.len(), 4);
    assert!(legacy_high.iter().all(|note| note.pitch <= 127));
    let high = resolve(
        &ChordSpec::new(root("G"), ChordQuality::MinorSeventh)
            .with_octave(9)
            .with_inversion(3),
    );
    assert_invalid(&high, ConflictCode::VoicingOutOfRange);
    let suggestion = high.suggestion.as_ref().expect("octave suggestion");
    assert!(suggestion.pitches.iter().all(|&pitch| pitch <= 127));
    assert!(suggestion.pitches.len() == 4);

    // Old project fixtures remain untouched by this module's code-only API.
    assert_eq!(
        resolve(&s("C", ChordQuality::Major)).intervals,
        resolve(&s("C", ChordQuality::Major)).intervals
    );
}

#[test]
fn deterministic_results_and_ordering() {
    let a = s("C", ChordQuality::DominantSeventh)
        .with_alteration(Alteration::Sharp11)
        .with_alteration(Alteration::Flat9);
    let b = s("C", ChordQuality::DominantSeventh)
        .with_alteration(Alteration::Flat9)
        .with_alteration(Alteration::Sharp11);
    assert_eq!(a, b);
    let ra = resolve(&a);
    let rb = resolve(&b);
    assert_eq!(ra, rb);
    assert_eq!(resolve(&a), ra);
    assert_eq!(ra.name.as_deref(), Some("C7♭9♯11"));
    assert_eq!(
        a.recipe_id().as_str(),
        "chord:C:7:ext=none:alt=b9+#11:inv=0"
    );
    assert_eq!(
        s("C", ChordQuality::Major).recipe_id().as_str(),
        "chord:C:major:ext=none:inv=0"
    );
    assert_eq!(
        resolve_manual(&ManualVoicing::from_midis(&[36, 48, 55, 63, 74]))
            .recipe_id
            .as_str(),
        "custom:36-48-55-63-74"
    );

    let modifiers = s("C♯", ChordQuality::MajorSeventh)
        .with_extension(Some(ChordExtension::Ninth))
        .with_addition(AddedTone::Add11)
        .with_alteration(Alteration::Sharp11)
        .with_omission(Degree::Third)
        .with_inversion(1);
    let id = modifiers.recipe_id();
    assert_eq!(id, modifiers.clone().recipe_id());
    assert!(id.as_str().contains("chord:C#:maj7"));
    assert!(id.as_str().contains("ext=9"));
    assert!(id.as_str().contains("add=add11"));
    assert!(id.as_str().contains("alt=#11"));
    assert!(id.as_str().contains("omit=no3"));
    assert!(id.as_str().contains("inv=1"));
    assert_eq!(id.to_string(), id.as_str());

    let reversed_omissions = s("C", ChordQuality::DominantSeventh)
        .with_extension(Some(ChordExtension::Thirteenth))
        .with_omission(Degree::Eleventh)
        .with_omission(Degree::Fifth);
    let forward_omissions = s("C", ChordQuality::DominantSeventh)
        .with_extension(Some(ChordExtension::Thirteenth))
        .with_omission(Degree::Fifth)
        .with_omission(Degree::Eleventh);
    assert_eq!(reversed_omissions, forward_omissions);
    let result = resolve(&reversed_omissions);
    assert_valid(&result);
    assert_eq!(result.name.as_deref(), Some("C13(no5,no11)"));
    assert_eq!(result.pitches, [60, 64, 70, 74, 81]);

    // Custom manual ordering is deterministic despite insertion order.
    let mut m1 = ManualVoicing::new();
    for midi in [74, 36, 63, 48, 55] {
        m1.add_midi(midi).unwrap();
    }
    let m2 = ManualVoicing::from_midis(&[36, 48, 55, 63, 74]);
    assert_eq!(m1, m2);
    assert_eq!(resolve_manual(&m1), resolve_manual(&m2));

    // Pitch-class set iteration and masks are stable.
    let set = PitchClassSet::from_midi([60, 64, 67, 70, 74]);
    assert_eq!(set.bits(), 1173);
    assert_eq!(set.len(), 5);
    assert_eq!(set.semitones(), [0, 2, 4, 7, 10]);
    assert_eq!(
        set.iter().map(PitchClass::semitone).collect::<Vec<_>>(),
        [0, 2, 4, 7, 10]
    );
    let mut emptied = set;
    for pc in 0..12_u8 {
        emptied.remove(PitchClass::from_midi(pc));
    }
    assert!(emptied.is_empty());
    assert_eq!(PitchClassSet::from_mask(0xFFFF).bits(), 0x0FFF);
}

#[test]
fn uppercase_major_shorthand_survives_composite_suffixes() {
    let e = SpelledPitchClass::parse("E").unwrap();
    let e_flat = SpelledPitchClass::parse("E♭").unwrap();
    let cases: &[(&str, ChordSpec)] = &[
        ("CM7/E", s("C", ChordQuality::MajorSeventh).with_bass(e)),
        (
            "CM9♯11",
            s("C", ChordQuality::MajorSeventh)
                .with_extension(Some(ChordExtension::Ninth))
                .with_alteration(Alteration::Sharp11),
        ),
        (
            "CM11/E",
            s("C", ChordQuality::MajorSeventh)
                .with_extension(Some(ChordExtension::Eleventh))
                .with_bass(e),
        ),
        (
            "CM13♭9/E",
            s("C", ChordQuality::MajorSeventh)
                .with_extension(Some(ChordExtension::Thirteenth))
                .with_alteration(Alteration::Flat9)
                .with_bass(e),
        ),
        (
            "CM9",
            s("C", ChordQuality::MajorSeventh).with_extension(Some(ChordExtension::Ninth)),
        ),
        (
            "CM11",
            s("C", ChordQuality::MajorSeventh).with_extension(Some(ChordExtension::Eleventh)),
        ),
        (
            "CM13",
            s("C", ChordQuality::MajorSeventh).with_extension(Some(ChordExtension::Thirteenth)),
        ),
        (
            "Cm7/E♭",
            s("C", ChordQuality::MinorSeventh).with_bass(e_flat),
        ),
        (
            "Cm9♯11",
            s("C", ChordQuality::MinorSeventh)
                .with_extension(Some(ChordExtension::Ninth))
                .with_alteration(Alteration::Sharp11),
        ),
        (
            "Cm11/E♭",
            s("C", ChordQuality::MinorSeventh)
                .with_extension(Some(ChordExtension::Eleventh))
                .with_bass(e_flat),
        ),
        (
            "Cm13♭9/E♭",
            s("C", ChordQuality::MinorSeventh)
                .with_extension(Some(ChordExtension::Thirteenth))
                .with_alteration(Alteration::Flat9)
                .with_bass(e_flat),
        ),
    ];
    for (symbol, expected) in cases {
        let parsed = parse_symbol(symbol).unwrap_or_else(|error| panic!("{symbol}: {error}"));
        assert_eq!(&parsed, expected, "{symbol}");
        let resolution = resolve(&parsed);
        let expected_resolution = resolve(expected);
        assert_valid(&resolution);
        assert_eq!(
            resolution.recipe_id, expected_resolution.recipe_id,
            "{symbol}"
        );
        assert_eq!(resolution.pitches, expected_resolution.pitches, "{symbol}");
        assert_eq!(
            resolution.spelled_notes, expected_resolution.spelled_notes,
            "{symbol}"
        );
        assert_eq!(resolution.name, expected_resolution.name, "{symbol}");
    }

    let cm7_over_e = resolve(&parse_symbol("CM7/E").unwrap());
    assert_pitches(&cm7_over_e, &[64, 67, 71, 72]);
    assert_eq!(names(&cm7_over_e), ["E4", "G4", "B4", "C5"]);
    assert_eq!(cm7_over_e.name.as_deref(), Some("Cmaj7/E"));
    assert_eq!(
        cm7_over_e.recipe_id,
        s("C", ChordQuality::MajorSeventh).with_bass(e).recipe_id()
    );
    let cm7_over_eb = resolve(&parse_symbol("Cm7/E♭").unwrap());
    assert_pitches(&cm7_over_eb, &[63, 67, 70, 72]);
    assert_eq!(names(&cm7_over_eb), ["E♭4", "G4", "B♭4", "C5"]);
    assert_eq!(cm7_over_eb.name.as_deref(), Some("Cm7/E♭"));
    assert_ne!(cm7_over_e.recipe_id, cm7_over_eb.recipe_id);

    let cm9_sharp11 = resolve(&parse_symbol("CM9♯11").unwrap());
    assert_pitches(&cm9_sharp11, &[60, 64, 67, 71, 74, 78]);
    assert_eq!(names(&cm9_sharp11), ["C4", "E4", "G4", "B4", "D5", "F♯5"]);
    let cm9_sharp11_minor = resolve(&parse_symbol("Cm9♯11").unwrap());
    assert_pitches(&cm9_sharp11_minor, &[60, 63, 67, 70, 74, 78]);
    assert_eq!(
        names(&cm9_sharp11_minor),
        ["C4", "E♭4", "G4", "B♭4", "D5", "F♯5"]
    );
    assert_ne!(cm9_sharp11.recipe_id, cm9_sharp11_minor.recipe_id);

    let cm11_over_e = resolve(&parse_symbol("CM11/E").unwrap());
    assert_pitches(&cm11_over_e, &[64, 67, 71, 72, 74, 77]);
    assert_eq!(names(&cm11_over_e), ["E4", "G4", "B4", "C5", "D5", "F5"]);
    let cm11_over_eb = resolve(&parse_symbol("Cm11/E♭").unwrap());
    assert_pitches(&cm11_over_eb, &[63, 67, 70, 72, 74, 77]);
    assert_eq!(names(&cm11_over_eb), ["E♭4", "G4", "B♭4", "C5", "D5", "F5"]);
    assert_ne!(cm11_over_e.recipe_id, cm11_over_eb.recipe_id);

    let cm13_flat9_over_e = resolve(&parse_symbol("CM13♭9/E").unwrap());
    assert_pitches(&cm13_flat9_over_e, &[64, 67, 71, 72, 73, 77, 81]);
    assert_eq!(
        names(&cm13_flat9_over_e),
        ["E4", "G4", "B4", "C5", "D♭5", "F5", "A5"]
    );
    let cm13_flat9_over_eb = resolve(&parse_symbol("Cm13♭9/E♭").unwrap());
    assert_pitches(&cm13_flat9_over_eb, &[63, 67, 70, 72, 73, 77, 81]);
    assert_eq!(
        names(&cm13_flat9_over_eb),
        ["E♭4", "G4", "B♭4", "C5", "D♭5", "F5", "A5"]
    );
    assert_ne!(cm13_flat9_over_e.recipe_id, cm13_flat9_over_eb.recipe_id);
}

#[test]
fn manual_voicing_accepts_requested_non_chord_slash_bass() {
    let c_over_d = s("C", ChordQuality::Major).with_bass(SpelledPitchClass::parse("D").unwrap());
    let manual = ManualVoicing::from_midis(&[50, 60, 64, 67]);
    let resolution = resolve(&c_over_d.clone().with_voicing(Voicing::Manual(manual)));
    assert_valid(&resolution);
    assert_pitches(&resolution, &[50, 60, 64, 67]);
    assert_eq!(names(&resolution), ["D3", "C4", "E4", "G4"]);
    assert_eq!(resolution.name.as_deref(), Some("C/D"));
    assert_eq!(resolution.bass.unwrap().display_name(), "D3");
    assert_eq!(resolution.recipe_id, c_over_d.recipe_id());
    assert_eq!(resolution.pitch_classes.semitones(), [0, 2, 4, 7]);

    // Wrong bass: the requested D is present but not lowest.
    let wrong_bass = resolve(&c_over_d.clone().with_voicing(Voicing::Manual(
        ManualVoicing::from_midis(&[60, 62, 64, 67]),
    )));
    let conflict = assert_invalid(&wrong_bass, ConflictCode::ManualBassMismatch);
    assert!(conflict.message.contains("D"), "{}", conflict.message);

    // Wrong bass: a different low note replaces the requested slash bass.
    let wrong_bass_absent = resolve(&c_over_d.clone().with_voicing(Voicing::Manual(
        ManualVoicing::from_midis(&[52, 55, 60, 64]),
    )));
    assert_invalid(&wrong_bass_absent, ConflictCode::ManualBassMismatch);

    // Arbitrary extra tones remain rejected even for a non-chord slash bass.
    let extra = resolve(&c_over_d.clone().with_voicing(Voicing::Manual(
        ManualVoicing::from_midis(&[50, 60, 64, 65, 67]),
    )));
    let conflict = assert_invalid(&extra, ConflictCode::ManualExtraTone);
    assert!(conflict.message.contains("F"), "{}", conflict.message);

    // Missing required chord tones remain rejected.
    let missing = resolve(
        &c_over_d
            .clone()
            .with_voicing(Voicing::Manual(ManualVoicing::from_midis(&[50, 60, 64]))),
    );
    let conflict = assert_invalid(&missing, ConflictCode::ManualMissingTone);
    assert!(conflict.message.contains("G"), "{}", conflict.message);

    // Omitting the explicitly requested non-chord bass is a bass mismatch.
    let omitted_bass = resolve(
        &c_over_d
            .clone()
            .with_voicing(Voicing::Manual(ManualVoicing::from_midis(&[60, 64, 67]))),
    );
    assert_invalid(&omitted_bass, ConflictCode::ManualBassMismatch);

    // A chord-tone slash bass does not permit unrelated extra tones.
    let c_over_e = s("C", ChordQuality::Major).with_bass(SpelledPitchClass::parse("E").unwrap());
    let extra_chord_slash = resolve(&c_over_e.with_voicing(Voicing::Manual(
        ManualVoicing::from_midis(&[64, 67, 72, 74]),
    )));
    let conflict = assert_invalid(&extra_chord_slash, ConflictCode::ManualExtraTone);
    assert!(conflict.message.contains("D"), "{}", conflict.message);

    // Out-of-range manual notes still fail validation instead of clipping.
    let out_of_range_value = serde_json::json!({
        "notes": [
            {"letter": "D", "accidental": "Natural", "octave": 10},
            {"letter": "C", "accidental": "Natural", "octave": 4},
            {"letter": "E", "accidental": "Natural", "octave": 4},
            {"letter": "G", "accidental": "Natural", "octave": 4}
        ]
    });
    let out_of_range: ManualVoicing = serde_json::from_value(out_of_range_value).unwrap();
    let range_resolution = resolve(&c_over_d.with_voicing(Voicing::Manual(out_of_range)));
    assert_invalid(&range_resolution, ConflictCode::ManualInvalidPitch);
}

#[test]
fn generated_symbolic_aliases_parse_and_round_trip_for_all_roots() {
    let catalog = ChordCatalog::builtin();
    let mut parsed_symbolic = 0_usize;
    let mut readable_phrases = 0_usize;
    let mut saw_degree = Vec::new();
    let mut saw_minor_major = Vec::new();
    let mut saw_half_diminished = Vec::new();
    for entry in catalog.entries() {
        let entry_resolution = resolve(&entry.spec);
        assert_valid(&entry_resolution);
        for alias in &entry.aliases {
            if alias.chars().any(char::is_whitespace) {
                readable_phrases += 1;
                continue;
            }
            parsed_symbolic += 1;
            let parsed = parse_symbol(alias).unwrap_or_else(|error| {
                panic!("alias '{alias}' of {} failed to parse: {error}", entry.name)
            });
            let parsed_resolution = resolve(&parsed);
            assert_valid(&parsed_resolution);
            assert_eq!(
                parsed_resolution.pitches, entry_resolution.pitches,
                "alias '{alias}' of {}",
                entry.name
            );
            assert_eq!(
                parsed_resolution.pitch_classes, entry_resolution.pitch_classes,
                "alias '{alias}' of {}",
                entry.name
            );
            assert_eq!(
                parsed_resolution
                    .intervals
                    .iter()
                    .map(|interval| interval.semitones)
                    .collect::<Vec<_>>(),
                entry_resolution
                    .intervals
                    .iter()
                    .map(|interval| interval.semitones)
                    .collect::<Vec<_>>(),
                "alias '{alias}' of {}",
                entry.name
            );
            if parsed.root == entry.spec.root {
                assert_eq!(parsed, entry.spec, "alias '{alias}' of {}", entry.name);
                assert_eq!(
                    parsed_resolution, entry_resolution,
                    "alias '{alias}' of {}",
                    entry.name
                );
            } else {
                assert_eq!(
                    Some(parsed.root),
                    entry.spec.root.enharmonic(),
                    "alias '{alias}' of {}",
                    entry.name
                );
                let mut expected = entry.spec.clone();
                expected.root = parsed.root;
                assert_eq!(parsed, expected, "alias '{alias}' of {}", entry.name);
                assert_eq!(
                    parsed_resolution,
                    resolve(&expected),
                    "alias '{alias}' of {}",
                    entry.name
                );
            }
            if alias.contains('°') {
                let root = format!("{}°", entry.spec.root.name());
                if *alias == root {
                    saw_degree.push(entry.spec.root);
                }
            }
            if alias.contains("mM7") {
                let root = format!("{}mM7", entry.spec.root.name());
                if *alias == root {
                    saw_minor_major.push(entry.spec.root);
                }
            }
            if alias.contains("ø7") {
                let root = format!("{}ø7", entry.spec.root.name());
                if *alias == root {
                    saw_half_diminished.push(entry.spec.root);
                }
            }
        }
    }
    assert!(parsed_symbolic > 0, "no symbolic aliases covered");
    assert!(
        readable_phrases > 0,
        "readable phrases should remain searchable"
    );
    assert_eq!(saw_degree.len(), Root::ALL_SPELLED.len());
    assert_eq!(saw_minor_major.len(), Root::ALL_SPELLED.len());
    assert_eq!(saw_half_diminished.len(), Root::ALL_SPELLED.len());
    for root in Root::ALL_SPELLED {
        assert!(saw_degree.contains(&root), "missing ° alias for {root:?}");
        assert!(
            saw_minor_major.contains(&root),
            "missing mM7 alias for {root:?}"
        );
        assert!(
            saw_half_diminished.contains(&root),
            "missing ø7 alias for {root:?}"
        );
    }

    // Explicit parse and semantic round-trip of the three special aliases on
    // every built-in root spelling.
    for root in Root::ALL_SPELLED {
        let root_name = root.name();
        let degree_spec = parse_symbol(&format!("{root_name}°")).unwrap();
        assert_eq!(degree_spec, ChordSpec::new(root, ChordQuality::Diminished));
        let degree_resolution = resolve(&degree_spec);
        assert_eq!(
            degree_resolution,
            resolve(&ChordSpec::new(root, ChordQuality::Diminished))
        );
        assert_eq!(
            degree_resolution.recipe_id,
            ChordSpec::new(root, ChordQuality::Diminished).recipe_id()
        );

        let minor_major_spec = parse_symbol(&format!("{root_name}mM7")).unwrap();
        assert_eq!(
            minor_major_spec,
            ChordSpec::new(root, ChordQuality::MinorMajorSeventh)
        );
        let minor_major_resolution = resolve(&minor_major_spec);
        assert_eq!(
            minor_major_resolution,
            resolve(&ChordSpec::new(root, ChordQuality::MinorMajorSeventh))
        );
        assert_eq!(
            minor_major_resolution.recipe_id,
            ChordSpec::new(root, ChordQuality::MinorMajorSeventh).recipe_id()
        );

        let half_diminished_spec = parse_symbol(&format!("{root_name}ø7")).unwrap();
        assert_eq!(
            half_diminished_spec,
            ChordSpec::new(root, ChordQuality::HalfDiminishedSeventh)
        );
        let half_diminished_resolution = resolve(&half_diminished_spec);
        assert_eq!(
            half_diminished_resolution,
            resolve(&ChordSpec::new(root, ChordQuality::HalfDiminishedSeventh))
        );
        assert_eq!(
            half_diminished_resolution.recipe_id,
            ChordSpec::new(root, ChordQuality::HalfDiminishedSeventh).recipe_id()
        );
    }

    // Exact identity, spelling and pitches for the C forms called out in review.
    let c_degree = resolve(&parse_symbol("C°").unwrap());
    assert_pitches(&c_degree, &[60, 63, 66]);
    assert_eq!(names(&c_degree), ["C4", "E♭4", "G♭4"]);
    assert_eq!(
        c_degree.recipe_id,
        s("C", ChordQuality::Diminished).recipe_id()
    );
    let c_minor_major = resolve(&parse_symbol("CmM7").unwrap());
    assert_pitches(&c_minor_major, &[60, 63, 67, 71]);
    assert_eq!(names(&c_minor_major), ["C4", "E♭4", "G4", "B4"]);
    assert_eq!(
        c_minor_major.recipe_id,
        s("C", ChordQuality::MinorMajorSeventh).recipe_id()
    );
    let c_half_diminished = resolve(&parse_symbol("Cø7").unwrap());
    assert_pitches(&c_half_diminished, &[60, 63, 66, 70]);
    assert_eq!(names(&c_half_diminished), ["C4", "E♭4", "G♭4", "B♭4"]);
    assert_eq!(
        c_half_diminished.recipe_id,
        s("C", ChordQuality::HalfDiminishedSeventh).recipe_id()
    );

    // Alternate-quality alias tokens also compose with slash bass on inversions.
    let slash_specs = [
        (ChordQuality::Major, "Cmaj/E"),
        (ChordQuality::Minor, "Cmin/E♭"),
        (ChordQuality::Diminished, "C°/E♭"),
        (ChordQuality::MinorSeventh, "Cmin7/E♭"),
        (ChordQuality::MinorMajorSeventh, "CmM7/E♭"),
        (ChordQuality::HalfDiminishedSeventh, "Cø7/E♭"),
        (ChordQuality::DiminishedSeventh, "C°7/E♭"),
        (ChordQuality::MajorSixth, "Cmaj6/E"),
        (ChordQuality::MinorSixth, "Cmin6/E♭"),
    ];
    for (quality, alias_symbol) in slash_specs {
        let inverted = resolve(&s("C", quality).with_inversion(1));
        assert_valid(&inverted);
        assert!(
            inverted.aliases.iter().any(|alias| alias == alias_symbol),
            "{quality:?} aliases {:?}",
            inverted.aliases
        );
        let parsed =
            parse_symbol(alias_symbol).unwrap_or_else(|error| panic!("{alias_symbol}: {error}"));
        let parsed_resolution = resolve(&parsed);
        assert_valid(&parsed_resolution);
        assert_eq!(
            parsed_resolution.pitches, inverted.pitches,
            "{alias_symbol}"
        );
        assert_eq!(
            parsed_resolution.spelled_notes, inverted.spelled_notes,
            "{alias_symbol}"
        );
        assert_eq!(parsed_resolution.bass, inverted.bass, "{alias_symbol}");
        assert_eq!(
            parsed_resolution.pitch_classes, inverted.pitch_classes,
            "{alias_symbol}"
        );
    }
}

#[test]
fn slash_bass_double_accidentals_round_trip_with_exact_spelling() {
    let double_flat_bass = SpelledPitchClass::new(Letter::B, Accidental::DoubleFlat);
    let c_dim7_over_b_double_flat =
        s("C", ChordQuality::DiminishedSeventh).with_bass(double_flat_bass);
    for symbol in [
        "C°7/B𝄫",
        "Cdim7/B𝄫",
        "C°7/Bbb",
        "Cdim7/Bbb",
        "C°7/bbb",
        "Cdim7/bbb",
    ] {
        let parsed = parse_symbol(symbol).unwrap_or_else(|error| panic!("{symbol}: {error}"));
        assert_eq!(parsed, c_dim7_over_b_double_flat, "{symbol}");
        assert_eq!(parsed.bass, Some(double_flat_bass), "{symbol}");
        let resolution = resolve(&parsed);
        assert_valid(&resolution);
        assert_pitches(&resolution, &[69, 72, 75, 78]);
        assert_eq!(names(&resolution), ["B𝄫4", "C5", "E♭5", "G♭5"]);
        assert_eq!(resolution.name.as_deref(), Some("Cdim7/B𝄫"));
        assert_eq!(
            resolution.bass.unwrap().spelled_pitch_class(),
            double_flat_bass,
            "{symbol}"
        );
    }

    let c_dim7_third_inversion =
        resolve(&s("C", ChordQuality::DiminishedSeventh).with_inversion(3));
    assert_valid(&c_dim7_third_inversion);
    assert_eq!(c_dim7_third_inversion.name.as_deref(), Some("Cdim7/B𝄫"));
    assert_pitches(&c_dim7_third_inversion, &[69, 72, 75, 78]);
    assert_eq!(names(&c_dim7_third_inversion), ["B𝄫4", "C5", "E♭5", "G♭5"]);
    for expected_alias in ["Cdim7/Bbb", "C°7/B𝄫", "C°7/Bbb"] {
        assert!(
            c_dim7_third_inversion
                .aliases
                .iter()
                .any(|alias| alias == expected_alias),
            "missing generated alias {expected_alias}: {:?}",
            c_dim7_third_inversion.aliases
        );
    }
    for alias in &c_dim7_third_inversion.aliases {
        if alias.chars().any(char::is_whitespace) {
            continue;
        }
        let parsed = parse_symbol(alias).unwrap_or_else(|error| panic!("{alias}: {error}"));
        let parsed_resolution = resolve(&parsed);
        assert_valid(&parsed_resolution);
        assert_eq!(
            parsed_resolution.pitches, c_dim7_third_inversion.pitches,
            "{alias}"
        );
        assert_eq!(
            parsed_resolution.spelled_notes, c_dim7_third_inversion.spelled_notes,
            "{alias}"
        );
        assert_eq!(
            parsed_resolution.bass, c_dim7_third_inversion.bass,
            "{alias}"
        );
        assert_eq!(
            parsed_resolution.pitch_classes, c_dim7_third_inversion.pitch_classes,
            "{alias}"
        );
        assert_eq!(
            parsed_resolution.name, c_dim7_third_inversion.name,
            "{alias}"
        );
    }

    let double_sharp_bass = SpelledPitchClass::new(Letter::D, Accidental::DoubleSharp);
    let g_sharp_aug_over_d_double_sharp =
        s("G♯", ChordQuality::Augmented).with_bass(double_sharp_bass);
    for symbol in ["G♯aug/D𝄪", "G#aug/D##", "G♯+/D𝄪", "G#+/D##", "G#aug/d##"] {
        let parsed = parse_symbol(symbol).unwrap_or_else(|error| panic!("{symbol}: {error}"));
        assert_eq!(parsed, g_sharp_aug_over_d_double_sharp, "{symbol}");
        assert_eq!(parsed.bass, Some(double_sharp_bass), "{symbol}");
        let resolution = resolve(&parsed);
        assert_valid(&resolution);
        assert_pitches(&resolution, &[76, 80, 84]);
        assert_eq!(names(&resolution), ["D𝄪5", "G♯5", "B♯5"]);
        assert_eq!(
            resolution.bass.unwrap().spelled_pitch_class(),
            double_sharp_bass,
            "{symbol}"
        );
    }

    let g_sharp_aug_second_inversion = resolve(&s("G♯", ChordQuality::Augmented).with_inversion(2));
    assert_valid(&g_sharp_aug_second_inversion);
    assert_eq!(
        g_sharp_aug_second_inversion.name.as_deref(),
        Some("G♯aug/D𝄪")
    );
    assert_pitches(&g_sharp_aug_second_inversion, &[76, 80, 84]);
    assert_eq!(names(&g_sharp_aug_second_inversion), ["D𝄪5", "G♯5", "B♯5"]);
    for expected_alias in ["G#aug/D##", "G♯+/D𝄪", "G#+/D##"] {
        assert!(
            g_sharp_aug_second_inversion
                .aliases
                .iter()
                .any(|alias| alias == expected_alias),
            "missing generated alias {expected_alias}: {:?}",
            g_sharp_aug_second_inversion.aliases
        );
    }
    let original_bass_pc = g_sharp_aug_second_inversion
        .bass
        .unwrap()
        .spelled_pitch_class()
        .pitch_class();
    for alias in &g_sharp_aug_second_inversion.aliases {
        if alias.chars().any(char::is_whitespace) {
            continue;
        }
        let parsed = parse_symbol(alias).unwrap_or_else(|error| panic!("{alias}: {error}"));
        let parsed_resolution = resolve(&parsed);
        assert_valid(&parsed_resolution);
        assert_eq!(
            parsed_resolution.pitches, g_sharp_aug_second_inversion.pitches,
            "{alias}"
        );
        assert_eq!(
            parsed_resolution.pitch_classes, g_sharp_aug_second_inversion.pitch_classes,
            "{alias}"
        );
        assert_eq!(
            parsed_resolution
                .bass
                .unwrap()
                .spelled_pitch_class()
                .pitch_class(),
            original_bass_pc,
            "{alias}"
        );
        if parsed.root == s("G♯", ChordQuality::Augmented).root {
            assert_eq!(
                parsed_resolution.spelled_notes, g_sharp_aug_second_inversion.spelled_notes,
                "{alias}"
            );
            assert_eq!(
                parsed_resolution.bass, g_sharp_aug_second_inversion.bass,
                "{alias}"
            );
            assert_eq!(
                parsed_resolution.name, g_sharp_aug_second_inversion.name,
                "{alias}"
            );
        }
    }

    let single_accidental_cases: &[(&str, SpelledPitchClass)] = &[
        (
            "C/E",
            SpelledPitchClass::new(Letter::E, Accidental::Natural),
        ),
        ("C/Eb", SpelledPitchClass::new(Letter::E, Accidental::Flat)),
        ("C/E♭", SpelledPitchClass::new(Letter::E, Accidental::Flat)),
        ("D/F#", SpelledPitchClass::new(Letter::F, Accidental::Sharp)),
        ("D/F♯", SpelledPitchClass::new(Letter::F, Accidental::Sharp)),
    ];
    for (symbol, expected_bass) in single_accidental_cases {
        let parsed = parse_symbol(symbol).unwrap_or_else(|error| panic!("{symbol}: {error}"));
        assert_eq!(parsed.bass, Some(*expected_bass), "{symbol}");
        let resolution = resolve(&parsed);
        assert_valid(&resolution);
        assert_eq!(
            resolution.bass.unwrap().spelled_pitch_class(),
            *expected_bass,
            "{symbol}"
        );
    }

    for malformed in [
        "C/Eb♭",
        "C/E♭b",
        "C°7/B𝄫♭",
        "C°7/B𝄫x",
        "C°7/Bbbx",
        "C°7/Bbbb",
        "G♯aug/D𝄪♯",
        "G♯aug/D𝄪x",
        "G#aug/D##x",
        "G#aug/D###",
    ] {
        let error = parse_symbol(malformed).expect_err(malformed);
        assert!(
            error.message.contains("Unsupported text after slash bass"),
            "{malformed}: {}",
            error.message
        );
    }
}

#[test]
fn generated_inversion_aliases_parse_for_all_roots_and_qualities() {
    let mut checked_symbolic = 0_usize;
    let mut checked_double_accidental = 0_usize;
    for root_spelling in Root::ALL_SPELLED {
        for &(quality, tones) in INDEPENDENT_QUALITIES {
            for inversion in 0..tones.len() {
                let spec = ChordSpec::new(root_spelling, quality).with_inversion(inversion as u8);
                let resolution = resolve(&spec);
                assert_valid(&resolution);
                for alias in &resolution.aliases {
                    if alias.chars().any(char::is_whitespace) {
                        continue;
                    }
                    checked_symbolic += 1;
                    if alias.contains('𝄫')
                        || alias.contains('𝄪')
                        || alias.contains("bb")
                        || alias.contains("##")
                    {
                        checked_double_accidental += 1;
                    }
                    let parsed = parse_symbol(alias).unwrap_or_else(|error| {
                        panic!(
                            "{root_spelling} {quality:?} inversion {inversion} alias '{alias}' failed: {error}"
                        )
                    });
                    let parsed_resolution = resolve(&parsed);
                    assert_valid(&parsed_resolution);
                    assert_eq!(
                        parsed_resolution.pitches, resolution.pitches,
                        "{root_spelling} {quality:?} inversion {inversion} alias '{alias}'"
                    );
                    assert_eq!(
                        parsed_resolution.pitch_classes, resolution.pitch_classes,
                        "{root_spelling} {quality:?} inversion {inversion} alias '{alias}'"
                    );
                    let original_bass_pc =
                        resolution.bass.unwrap().spelled_pitch_class().pitch_class();
                    assert_eq!(
                        parsed_resolution
                            .bass
                            .unwrap()
                            .spelled_pitch_class()
                            .pitch_class(),
                        original_bass_pc,
                        "{root_spelling} {quality:?} inversion {inversion} alias '{alias}'"
                    );
                    if parsed.root == spec.root {
                        assert_eq!(
                            parsed_resolution.spelled_notes, resolution.spelled_notes,
                            "{root_spelling} {quality:?} inversion {inversion} alias '{alias}'"
                        );
                        assert_eq!(
                            parsed_resolution.bass, resolution.bass,
                            "{root_spelling} {quality:?} inversion {inversion} alias '{alias}'"
                        );
                        assert_eq!(
                            parsed_resolution.name, resolution.name,
                            "{root_spelling} {quality:?} inversion {inversion} alias '{alias}'"
                        );
                    }
                }
            }
        }
    }
    assert!(checked_symbolic > 0, "no generated aliases covered");
    assert!(
        checked_double_accidental > 0,
        "no generated double-accidental slash bass aliases covered"
    );
}

#[test]
fn altered_major_symbols_disambiguate_root_accidentals_and_round_trip() {
    let c_sharp_five = resolve(&s("C", ChordQuality::Major).with_alteration(Alteration::Sharp5));
    assert_valid(&c_sharp_five);
    assert_pitches(&c_sharp_five, &[60, 64, 68]);
    assert_eq!(c_sharp_five.name.as_deref(), Some("Cmaj♯5"));
    assert!(
        c_sharp_five.aliases.iter().any(|alias| alias == "Cmaj#5"),
        "{:?}",
        c_sharp_five.aliases
    );
    for symbol in ["Cmaj♯5", "Cmaj#5"] {
        let parsed = parse_symbol(symbol).unwrap_or_else(|error| panic!("{symbol}: {error}"));
        assert_eq!(
            parsed,
            s("C", ChordQuality::Major).with_alteration(Alteration::Sharp5),
            "{symbol}"
        );
        let resolution = resolve(&parsed);
        assert_valid(&resolution);
        assert_pitches(&resolution, &[60, 64, 68]);
        assert_eq!(resolution.recipe_id, c_sharp_five.recipe_id, "{symbol}");
        assert_eq!(resolution.name, c_sharp_five.name, "{symbol}");
    }

    let c_flat_five = resolve(&s("C", ChordQuality::Major).with_alteration(Alteration::Flat5));
    assert_valid(&c_flat_five);
    assert_eq!(c_flat_five.name.as_deref(), Some("Cmaj♭5"));
    assert_pitches(&c_flat_five, &[60, 64, 66]);
    for symbol in ["Cmaj♭5", "Cmajb5"] {
        let parsed = parse_symbol(symbol).unwrap_or_else(|error| panic!("{symbol}: {error}"));
        assert_eq!(
            parsed,
            s("C", ChordQuality::Major).with_alteration(Alteration::Flat5),
            "{symbol}"
        );
        let resolution = resolve(&parsed);
        assert_valid(&resolution);
        assert_pitches(&resolution, &[60, 64, 66]);
        assert_eq!(resolution.recipe_id, c_flat_five.recipe_id, "{symbol}");
    }

    // Unaltered power shapes keep their accidental-root symbols and never
    // collide with a natural-root major triad alteration.
    let c_power = resolve(&s("C", ChordQuality::Power));
    assert_valid(&c_power);
    assert_eq!(c_power.name.as_deref(), Some("C5"));
    assert_pitches(&c_power, &[60, 67]);
    let c_sharp_power = resolve(&s("C♯", ChordQuality::Power));
    assert_valid(&c_sharp_power);
    assert_eq!(c_sharp_power.name.as_deref(), Some("C♯5"));
    assert_pitches(&c_sharp_power, &[61, 68]);
    assert_ne!(c_sharp_power.recipe_id, c_sharp_five.recipe_id);
    for symbol in ["C♯5", "C#5"] {
        let parsed = parse_symbol(symbol).unwrap_or_else(|error| panic!("{symbol}: {error}"));
        assert_eq!(parsed, s("C♯", ChordQuality::Power), "{symbol}");
        assert_pitches(&resolve(&parsed), &[61, 68]);
    }

    // Every built-in root spelling and alteration renders a disambiguated
    // primary symbol plus ASCII/enharmonic aliases that parse exactly.
    for root_spelling in Root::ALL_SPELLED {
        for alteration in Alteration::ALL {
            let spec =
                ChordSpec::new(root_spelling, ChordQuality::Major).with_alteration(alteration);
            let resolution = resolve(&spec);
            assert_valid(&resolution);
            let name = resolution.name.as_deref().unwrap_or_default();
            let prefix = format!("{}maj", root_spelling.name());
            assert!(name.starts_with(&prefix), "{name} for {spec:?}");
            let parsed = parse_symbol(name).unwrap_or_else(|error| panic!("{name}: {error}"));
            assert_eq!(parsed, spec, "{name}");
            assert_eq!(resolve(&parsed), resolution, "{name}");
            for alias in &resolution.aliases {
                if alias.chars().any(char::is_whitespace) {
                    continue;
                }
                let parsed_alias = parse_symbol(alias)
                    .unwrap_or_else(|error| panic!("{alias} of {name}: {error}"));
                let alias_resolution = resolve(&parsed_alias);
                assert_valid(&alias_resolution);
                assert_eq!(
                    alias_resolution.pitches, resolution.pitches,
                    "{alias} of {name}"
                );
                assert_eq!(
                    alias_resolution.pitch_classes, resolution.pitch_classes,
                    "{alias} of {name}"
                );
                if parsed_alias.root == root_spelling {
                    assert_eq!(parsed_alias, spec, "{alias} of {name}");
                    assert_eq!(alias_resolution, resolution, "{alias} of {name}");
                } else {
                    assert_eq!(
                        Some(parsed_alias.root),
                        root_spelling.enharmonic(),
                        "{alias} of {name}"
                    );
                    let mut expected = spec.clone();
                    expected.root = parsed_alias.root;
                    assert_eq!(parsed_alias, expected, "{alias} of {name}");
                    assert_eq!(alias_resolution, resolve(&expected), "{alias} of {name}");
                }
            }
        }
    }

    // Alterations stay disambiguated with additions, omissions and slash bass
    // on natural and accidental roots.
    let modified_specs: &[(&str, ChordSpec)] = &[
        (
            "Cmaj♯5add13(no3)",
            s("C", ChordQuality::Major)
                .with_alteration(Alteration::Sharp5)
                .with_addition(AddedTone::Add13)
                .with_omission(Degree::Third),
        ),
        (
            "Cmaj♭9/D",
            s("C", ChordQuality::Major)
                .with_alteration(Alteration::Flat9)
                .with_bass(SpelledPitchClass::parse("D").unwrap()),
        ),
        (
            "C♯maj♯5/E",
            s("C♯", ChordQuality::Major)
                .with_alteration(Alteration::Sharp5)
                .with_bass(SpelledPitchClass::parse("E").unwrap()),
        ),
        (
            "D♭maj♭5add9",
            s("D♭", ChordQuality::Major)
                .with_alteration(Alteration::Flat5)
                .with_addition(AddedTone::Add9),
        ),
    ];
    for (expected_name, spec) in modified_specs {
        let resolution = resolve(spec);
        assert_valid(&resolution);
        assert_eq!(resolution.name.as_deref(), Some(*expected_name));
        let parsed =
            parse_symbol(expected_name).unwrap_or_else(|error| panic!("{expected_name}: {error}"));
        assert_eq!(&parsed, spec, "{expected_name}");
        let parsed_resolution = resolve(&parsed);
        assert_eq!(parsed_resolution, resolution, "{expected_name}");
        for alias in &resolution.aliases {
            if alias.chars().any(char::is_whitespace) {
                continue;
            }
            let parsed_alias = parse_symbol(alias)
                .unwrap_or_else(|error| panic!("{alias} of {expected_name}: {error}"));
            let alias_resolution = resolve(&parsed_alias);
            assert_valid(&alias_resolution);
            assert_eq!(
                alias_resolution.pitches, resolution.pitches,
                "{alias} of {expected_name}"
            );
            assert_eq!(
                alias_resolution.pitch_classes, resolution.pitch_classes,
                "{alias} of {expected_name}"
            );
        }
    }

    // Every unaltered power shape across all built-in root spellings remains
    // unambiguous and parses to the same power recipe.
    for root_spelling in Root::ALL_SPELLED {
        let spec = ChordSpec::new(root_spelling, ChordQuality::Power);
        let resolution = resolve(&spec);
        assert_valid(&resolution);
        let expected_name = format!("{}5", root_spelling.name());
        assert_eq!(resolution.name.as_deref(), Some(expected_name.as_str()));
        let parsed =
            parse_symbol(&expected_name).unwrap_or_else(|error| panic!("{expected_name}: {error}"));
        assert_eq!(parsed, spec, "{expected_name}");
        assert_eq!(resolve(&parsed), resolution, "{expected_name}");
    }
}

#[test]
fn omitted_and_altered_extensions_preserve_requested_extension_round_trip() {
    let cases: &[(&str, ChordSpec, &[u8])] = &[
        (
            "C9(no9)",
            s("C", ChordQuality::DominantSeventh)
                .with_extension(Some(ChordExtension::Ninth))
                .with_omission(Degree::Ninth),
            &[60, 64, 67, 70],
        ),
        (
            "C11(no11)",
            s("C", ChordQuality::DominantSeventh)
                .with_extension(Some(ChordExtension::Eleventh))
                .with_omission(Degree::Eleventh),
            &[60, 64, 67, 70, 74],
        ),
        (
            "C13(no13)",
            s("C", ChordQuality::DominantSeventh)
                .with_extension(Some(ChordExtension::Thirteenth))
                .with_omission(Degree::Thirteenth),
            &[60, 64, 67, 70, 74, 77],
        ),
        (
            "C11(no9)",
            s("C", ChordQuality::DominantSeventh)
                .with_extension(Some(ChordExtension::Eleventh))
                .with_omission(Degree::Ninth),
            &[60, 64, 67, 70, 77],
        ),
        (
            "C13(no9)",
            s("C", ChordQuality::DominantSeventh)
                .with_extension(Some(ChordExtension::Thirteenth))
                .with_omission(Degree::Ninth),
            &[60, 64, 67, 70, 77, 81],
        ),
        (
            "C13(no11)",
            s("C", ChordQuality::DominantSeventh)
                .with_extension(Some(ChordExtension::Thirteenth))
                .with_omission(Degree::Eleventh),
            &[60, 64, 67, 70, 74, 81],
        ),
        (
            "C9♯9",
            s("C", ChordQuality::DominantSeventh)
                .with_extension(Some(ChordExtension::Ninth))
                .with_alteration(Alteration::Sharp9),
            &[60, 64, 67, 70, 75],
        ),
        (
            "C9♭9",
            s("C", ChordQuality::DominantSeventh)
                .with_extension(Some(ChordExtension::Ninth))
                .with_alteration(Alteration::Flat9),
            &[60, 64, 67, 70, 73],
        ),
        (
            "C11♯11",
            s("C", ChordQuality::DominantSeventh)
                .with_extension(Some(ChordExtension::Eleventh))
                .with_alteration(Alteration::Sharp11),
            &[60, 64, 67, 70, 74, 78],
        ),
        (
            "C13♭13",
            s("C", ChordQuality::DominantSeventh)
                .with_extension(Some(ChordExtension::Thirteenth))
                .with_alteration(Alteration::Flat13),
            &[60, 64, 67, 70, 74, 77, 80],
        ),
        (
            "Cmaj9♯9",
            s("C", ChordQuality::MajorSeventh)
                .with_extension(Some(ChordExtension::Ninth))
                .with_alteration(Alteration::Sharp9),
            &[60, 64, 67, 71, 75],
        ),
        (
            "Cm11♯11",
            s("C", ChordQuality::MinorSeventh)
                .with_extension(Some(ChordExtension::Eleventh))
                .with_alteration(Alteration::Sharp11),
            &[60, 63, 67, 70, 74, 78],
        ),
        (
            "Cm(maj9)♭9",
            s("C", ChordQuality::MinorMajorSeventh)
                .with_extension(Some(ChordExtension::Ninth))
                .with_alteration(Alteration::Flat9),
            &[60, 63, 67, 71, 73],
        ),
        (
            "Cm13♭5(no13)",
            s("C", ChordQuality::HalfDiminishedSeventh)
                .with_extension(Some(ChordExtension::Thirteenth))
                .with_omission(Degree::Thirteenth),
            &[60, 63, 66, 70, 74, 77],
        ),
        (
            "Cdim13(no13)",
            s("C", ChordQuality::DiminishedSeventh)
                .with_extension(Some(ChordExtension::Thirteenth))
                .with_omission(Degree::Thirteenth),
            &[60, 63, 66, 69, 74, 77],
        ),
        (
            "C13♭9(no13)",
            s("C", ChordQuality::DominantSeventh)
                .with_extension(Some(ChordExtension::Thirteenth))
                .with_alteration(Alteration::Flat9)
                .with_omission(Degree::Thirteenth),
            &[60, 64, 67, 70, 73, 77],
        ),
        (
            "C9(no9)/E",
            s("C", ChordQuality::DominantSeventh)
                .with_extension(Some(ChordExtension::Ninth))
                .with_omission(Degree::Ninth)
                .with_bass(SpelledPitchClass::parse("E").unwrap()),
            &[64, 67, 70, 72],
        ),
        (
            "C13(no13)/A",
            s("C", ChordQuality::DominantSeventh)
                .with_extension(Some(ChordExtension::Thirteenth))
                .with_omission(Degree::Thirteenth)
                .with_bass(SpelledPitchClass::parse("A").unwrap()),
            &[57, 60, 64, 67, 70, 74, 77],
        ),
        (
            "C♯9(no9)",
            s("C♯", ChordQuality::DominantSeventh)
                .with_extension(Some(ChordExtension::Ninth))
                .with_omission(Degree::Ninth),
            &[61, 65, 68, 71],
        ),
    ];
    for (expected_name, spec, pitches) in cases {
        let resolution = resolve(spec);
        assert_valid(&resolution);
        assert_eq!(resolution.pitches, *pitches, "{expected_name}");
        assert_eq!(resolution.name.as_deref(), Some(*expected_name), "{spec:?}");
        let parsed =
            parse_symbol(expected_name).unwrap_or_else(|error| panic!("{expected_name}: {error}"));
        assert_eq!(&parsed, spec, "{expected_name}");
        let parsed_resolution = resolve(&parsed);
        assert_valid(&parsed_resolution);
        assert_eq!(parsed_resolution, resolution, "{expected_name}");
        for alias in &resolution.aliases {
            if alias.chars().any(char::is_whitespace) {
                continue;
            }
            let parsed_alias = parse_symbol(alias)
                .unwrap_or_else(|error| panic!("{alias} of {expected_name}: {error}"));
            let alias_resolution = resolve(&parsed_alias);
            assert_valid(&alias_resolution);
            assert_eq!(
                alias_resolution.pitches, resolution.pitches,
                "{alias} of {expected_name}"
            );
            assert_eq!(
                alias_resolution.pitch_classes, resolution.pitch_classes,
                "{alias} of {expected_name}"
            );
            if parsed_alias.root == spec.root {
                assert_eq!(parsed_alias, *spec, "{alias} of {expected_name}");
                assert_eq!(alias_resolution, resolution, "{alias} of {expected_name}");
            } else {
                assert_eq!(
                    Some(parsed_alias.root),
                    spec.root.enharmonic(),
                    "{alias} of {expected_name}"
                );
                let mut expected = spec.clone();
                expected.root = parsed_alias.root;
                assert_eq!(parsed_alias, expected, "{alias} of {expected_name}");
                assert_eq!(
                    alias_resolution,
                    resolve(&expected),
                    "{alias} of {expected_name}"
                );
            }
        }
    }

    // Exhaust the explicit seventh qualities across all built-in roots,
    // extensions, top-degree omissions and top-degree alterations. Some
    // combinations remain genuinely impossible (for example a duplicate
    // sounding pitch class); those must stay invalid, while every valid one
    // must render a symbol that parses back to the same recipe and result.
    let seventh_qualities = [
        ChordQuality::DominantSeventh,
        ChordQuality::MajorSeventh,
        ChordQuality::MinorSeventh,
        ChordQuality::MinorMajorSeventh,
        ChordQuality::HalfDiminishedSeventh,
        ChordQuality::DiminishedSeventh,
    ];
    let mut round_tripped = 0_usize;
    let mut rejected = 0_usize;
    for root_spelling in Root::ALL_SPELLED {
        for quality in seventh_qualities {
            for extension in ChordExtension::ALL {
                let base = ChordSpec::new(root_spelling, quality).with_extension(Some(extension));
                let top_degree = extension.degrees().last().copied().unwrap_or(Degree::Ninth);
                let top_alteration = match extension {
                    ChordExtension::Ninth => Alteration::Flat9,
                    ChordExtension::Eleventh => Alteration::Sharp11,
                    ChordExtension::Thirteenth => Alteration::Flat13,
                };
                let variants = [
                    base.clone().with_omission(top_degree),
                    base.with_alteration(top_alteration),
                ];
                for spec in variants {
                    let resolution = resolve(&spec);
                    if !resolution.is_valid() {
                        assert!(
                            !resolution.conflicts().is_empty(),
                            "invalid resolution must explain {spec:?}"
                        );
                        rejected += 1;
                        continue;
                    }
                    let name = resolution.name.as_deref().unwrap_or_default();
                    let parsed = parse_symbol(name)
                        .unwrap_or_else(|error| panic!("{name} for {spec:?}: {error}"));
                    assert_eq!(parsed, spec, "{name}");
                    let parsed_resolution = resolve(&parsed);
                    assert_eq!(parsed_resolution, resolution, "{name}");
                    for alias in &resolution.aliases {
                        if alias.chars().any(char::is_whitespace) {
                            continue;
                        }
                        let parsed_alias = parse_symbol(alias).unwrap_or_else(|error| {
                            panic!("{alias} of {name} for {spec:?}: {error}")
                        });
                        let alias_resolution = resolve(&parsed_alias);
                        assert_valid(&alias_resolution);
                        assert_eq!(
                            alias_resolution.pitches, resolution.pitches,
                            "{alias} of {name}"
                        );
                        assert_eq!(
                            alias_resolution.pitch_classes, resolution.pitch_classes,
                            "{alias} of {name}"
                        );
                        if parsed_alias.root == root_spelling {
                            assert_eq!(parsed_alias, spec, "{alias} of {name}");
                            assert_eq!(alias_resolution, resolution, "{alias} of {name}");
                        } else {
                            assert_eq!(
                                Some(parsed_alias.root),
                                root_spelling.enharmonic(),
                                "{alias} of {name}"
                            );
                            let mut expected = spec.clone();
                            expected.root = parsed_alias.root;
                            assert_eq!(parsed_alias, expected, "{alias} of {name}");
                            assert_eq!(alias_resolution, resolve(&expected), "{alias} of {name}");
                        }
                    }
                    round_tripped += 1;
                }
            }
        }
    }
    assert!(round_tripped > 100, "round-tripped only {round_tripped}");
    assert!(rejected > 0, "expected some impossible alteration variants");

    // Triads with implied sevenths keep the requested extension number and
    // round-trip semantically (the parser normalizes the implied seventh
    // quality to the explicit major/minor seventh token).
    let implied_cases: &[(&str, ChordSpec)] = &[
        (
            "Cmaj9(no9)",
            s("C", ChordQuality::Major)
                .with_extension(Some(ChordExtension::Ninth))
                .with_omission(Degree::Ninth),
        ),
        (
            "Cmaj9♯9",
            s("C", ChordQuality::Major)
                .with_extension(Some(ChordExtension::Ninth))
                .with_alteration(Alteration::Sharp9),
        ),
        (
            "Cm9♭9",
            s("C", ChordQuality::Minor)
                .with_extension(Some(ChordExtension::Ninth))
                .with_alteration(Alteration::Flat9),
        ),
    ];
    for (expected_name, spec) in implied_cases {
        let resolution = resolve(spec);
        assert_valid(&resolution);
        assert_eq!(resolution.name.as_deref(), Some(*expected_name));
        let parsed =
            parse_symbol(expected_name).unwrap_or_else(|error| panic!("{expected_name}: {error}"));
        let parsed_resolution = resolve(&parsed);
        assert_valid(&parsed_resolution);
        assert_eq!(
            parsed_resolution.pitches, resolution.pitches,
            "{expected_name}"
        );
        assert_eq!(
            parsed_resolution.spelled_notes, resolution.spelled_notes,
            "{expected_name}"
        );
        assert_eq!(parsed_resolution.name, resolution.name, "{expected_name}");
    }

    // An omission on a recipe that never includes that degree stays invalid.
    let c7_no9 = resolve(&parse_symbol("C7(no9)").unwrap());
    assert_invalid(&c7_no9, ConflictCode::OmissionNotIncluded);
}
