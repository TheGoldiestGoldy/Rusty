// SPDX-License-Identifier: GPL-3.0-or-later
//! Local, deterministic chord dictionary and voicing engine.
//!
//! One pure calculation produces the requested recipe identity, spelled notes,
//! pitch-class set, intervals, bass and exact ordered MIDI pitches. There is no
//! UI, audio, IO, network, scale snapping or saved project schema in this module.
//! Existing legacy chord stamping in `note_tools` is intentionally unchanged.
//!
//! # Musical model
//!
//! A [`ChordSpec`] is a typed musical description in order: root spelling,
//! quality, optional extension, added tones, alterations, omissions, inversion,
//! explicit slash bass, octave register and voicing style. Written degrees and
//! accidentals are kept separate from sounding MIDI pitches. Compound upper
//! degrees use their real intervals above the root (9th = 14 semitones, 11th =
//! 17, 13th = 21), so accidental spellings such as E♯ or B𝄫 survive.
//!
//! # Recipe degrees
//!
//! Base qualities use these written degrees (exact semitone offsets above the
//! root in parentheses):
//!
//! - major 1 3 5 (0 4 7); minor 1 ♭3 5 (0 3 7); diminished 1 ♭3 ♭5 (0 3 6);
//!   augmented 1 3 ♯5 (0 4 8); sus2 1 2 5 (0 2 7); sus4 1 4 5 (0 5 7); power 1 5 (0 7)
//! - major 6 1 3 5 6 (0 4 7 9); minor 6 1 ♭3 5 6 (0 3 7 9); 6/9 and m6/9 add 9
//! - dominant 7 1 3 5 ♭7 (0 4 7 10); major 7 1 3 5 7 (0 4 7 11); minor 7
//!   1 ♭3 5 ♭7 (0 3 7 10); minor-major 7 1 ♭3 5 7 (0 3 7 11); half-diminished 7
//!   1 ♭3 ♭5 ♭7 (0 3 6 10); diminished 7 1 ♭3 ♭5 𝄫7 (0 3 6 9)
//!
//! Extensions 9, 11 and 13 require a seventh (implied as major 7 for a major
//! triad and minor 7 for a minor triad, or taken from the selected seventh
//! quality) and include all lower natural extensions: 9 adds 9 (compound +14
//! semitones), 11 adds 9 and 11 (+14, +17), and 13 adds 9, 11 and 13 (+14,
//! +17, +21). Triads that have no seventh (diminished, augmented, sus2, sus4,
//! power), sixth chords and any other quality without a seventh return an
//! actionable conflict for 9/11/13 extensions. Added tones (`add9`, `add11`,
//! `add13`) add only that upper degree without implying a seventh; `Cadd9`
//! therefore has no B♭ while `C9` does. A seventh quality plus `add9` keeps a
//! distinct requested name/ID (`C7add9`) even when it shares pitches with `C9`.
//!
//! Alterations are ♭5, ♯5, ♭9, ♯9, ♯11 and ♭13. They change their degree when
//! present or introduce the altered upper degree otherwise (so `C7♭9` has D♭
//! and `Cmaj7♯11` has F♯). Conflicting pairs on one degree, alterations of an
//! already altered fifth, alterations of omitted degrees, additions clashing
//! with extensions/alterations/omissions, enharmonic duplicate sounding pitch
//! classes, omitting the root or an absent degree, and out-of-range inversions
//! all return actionable conflicts; no settings are silently replaced.
//!
//! # Voicings, register and bass
//!
//! - `Close` stacks the recipe ascending from the chosen root octave (C4 =
//!   middle C = MIDI 60). A 9th, 11th or 13th stays a compound interval.
//! - `Open` keeps the lowest voice (bass) fixed and raises every odd-indexed
//!   upper voice by one octave, then sorts ascending (C4 E4 G4 → C4 G4 E5).
//! - `Spread` keeps the bass fixed and raises every other voice by one octave
//!   (C4 E4 G4 → C4 E5 G5).
//! - `Manual(ManualVoicing)` uses the exact stored spelled notes and octave
//!   doubles; it must contain every recipe pitch class, no foreign pitch
//!   classes, and a bass matching the declared inversion/slash bass/root. An
//!   explicitly requested non-chord slash bass pitch class (for example D in
//!   manual `C/D` with D3 C4 E4 G4) is allowed as the added bass tone.
//!
//! An inversion rotates the first `k` base voices up one octave and sorts
//! (C4 major first inversion is E4 G4 C5, MIDI 64 67 72). An explicit slash
//! bass and inversion are mutually exclusive: `with_bass` clears inversion
//! and `with_inversion` clears the slash bass; a raw spec setting both returns
//! an `ExplicitBassWithInversion` conflict. A chord-tone slash bass (C/E)
//! rotates exactly like that chord tone's inversion. A non-chord slash bass
//! (C/D) is placed in the highest octave strictly below the root's close
//! voicing while the chord tones stay in their requested register (C4 root →
//! D3 C4 E4 G4, MIDI 50 60 64 67). A slash bass equal to the root pitch class
//! is rejected as redundant.
//!
//! # Identity, range and scale
//!
//! [`ChordResolution`] returns a stable [`RecipeId`] (requested root spelling,
//! quality, extension, additions, alterations, omissions, inversion and slash
//! bass, independent of octave, voicing style and scale), primary name
//! (`None` for unnamed custom voicings), readable description, searchable
//! aliases, spelled notes, pitch-class set, intervals, bass, ordered MIDI
//! pitches, a typed validation result and an optional octave adjustment.
//! Enharmonic recipes such as C♯ major and D♭ major sound alike but keep their
//! requested spelling, name and ID. Scale membership is informational through
//! [`ChordResolution::notes_in_scale`] / `all_in_scale`; it never rewrites
//! identity or quantizes pitches. The engine never wraps pitches, collapses
//! octave doubles, clips at MIDI 127 or substitutes another chord: an
//! out-of-range voicing returns an invalid result (empty pitches) plus a valid
//! nearest [`OctaveAdjustment`] when one exists. Arbitrary manual voicings can
//! be built note by note with [`ManualVoicing`] (`add_midi`, `add_spelled`,
//! `remove_at`, `remove_midi`, `octave_up`, `octave_down`, `set_octave`),
//! always rejecting duplicates and edits that would leave MIDI 0..=127
//! instead of clipping. Unnamed or microtonal sets resolve with a custom
//! description and `name: None`; [`ChordCatalog::recognize_pitches`] returns
//! only exact bounded catalog matches and stays empty when uncertain.
//!
//! # Shared interface for UX19-05, UX19-06 and UX19-07
//!
//! `ChordSpec`/`resolve` are the single source for the browser, audition,
//! insertion and analysis; `ChordCatalog::builtin()` is the bounded catalog
//! (17 root spellings × fixed templates, at most [`MAX_CATALOG_ENTRIES`]).
//! Build the catalog once and retain it: search, lookup, recognition and
//! resolve never rebuild it and never enumerate subsets. Extended, altered,
//! omitted, slash-bass and custom combinations are generated on demand with
//! `ChordSpec`, `parse_symbol` and `ManualVoicing`. The seven brief examples
//! and independent interval tables are in
//! `crates/daw-core/tests/chord_dictionary.rs`.
//!
//! # Examples
//!
//! ```
//! use daw_core::chord_dictionary::{
//!     ChordExtension, ChordQuality, ChordSpec, Letter, ManualVoicing, Root, resolve,
//!     resolve_manual,
//! };
//!
//! let c = Root::natural(Letter::C);
//! let first_inversion = ChordSpec::new(c, ChordQuality::Major).with_inversion(1);
//! let chord = resolve(&first_inversion);
//! assert_eq!(chord.pitches, vec![64, 67, 72]);
//! assert_eq!(chord.bass.unwrap().display_name(), "E4");
//!
//! let cm9 = resolve(
//!     &ChordSpec::new(c, ChordQuality::MinorSeventh)
//!         .with_extension(Some(ChordExtension::Ninth))
//!         .with_octave(3),
//! );
//! assert_eq!(cm9.pitches, vec![48, 51, 55, 58, 62]);
//! assert_eq!(cm9.name.as_deref(), Some("Cm9"));
//!
//! let custom = resolve_manual(&ManualVoicing::from_midis(&[36, 48, 55, 63, 74]));
//! assert!(custom.is_valid());
//! assert_eq!(custom.pitches, vec![36, 48, 55, 63, 74]);
//! assert_eq!(custom.spelled_notes[3].display_name(), "E♭4");
//! assert_eq!(custom.name, None);
//! ```
//!
//! The shared acceptance fixtures live in `crates/daw-core/tests/chord_dictionary.rs`.
//! The bounded searchable catalog is [`ChordCatalog::builtin`]; extended and
//! custom combinations are resolved on demand through [`resolve`],
//! [`parse_symbol`] and [`resolve_manual`].

use std::collections::{BTreeMap, BTreeSet, btree_map::Entry};
use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::scales::{PitchClass, ScaleDefinition};

// ---------------------------------------------------------------------------
// Spelling primitives
// ---------------------------------------------------------------------------

/// Diatonic note letter without an accidental.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Letter {
    C,
    D,
    E,
    F,
    G,
    A,
    B,
}

impl Letter {
    pub const ALL: [Self; 7] = [
        Self::C,
        Self::D,
        Self::E,
        Self::F,
        Self::G,
        Self::A,
        Self::B,
    ];

    pub const fn index(self) -> u8 {
        match self {
            Self::C => 0,
            Self::D => 1,
            Self::E => 2,
            Self::F => 3,
            Self::G => 4,
            Self::A => 5,
            Self::B => 6,
        }
    }

    /// Natural semitone above C within an octave.
    pub const fn natural_semitone(self) -> u8 {
        match self {
            Self::C => 0,
            Self::D => 2,
            Self::E => 4,
            Self::F => 5,
            Self::G => 7,
            Self::A => 9,
            Self::B => 11,
        }
    }

    pub const fn ascii_name(self) -> &'static str {
        match self {
            Self::C => "C",
            Self::D => "D",
            Self::E => "E",
            Self::F => "F",
            Self::G => "G",
            Self::A => "A",
            Self::B => "B",
        }
    }

    pub const fn name(self) -> &'static str {
        self.ascii_name()
    }

    pub fn from_char(character: char) -> Option<Self> {
        match character.to_ascii_uppercase() {
            'C' => Some(Self::C),
            'D' => Some(Self::D),
            'E' => Some(Self::E),
            'F' => Some(Self::F),
            'G' => Some(Self::G),
            'A' => Some(Self::A),
            'B' => Some(Self::B),
            _ => None,
        }
    }
}

/// Chromatic accidental attached to a written letter or interval degree.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Accidental {
    DoubleFlat,
    Flat,
    Natural,
    Sharp,
    DoubleSharp,
}

impl Accidental {
    pub const ALL: [Self; 5] = [
        Self::DoubleFlat,
        Self::Flat,
        Self::Natural,
        Self::Sharp,
        Self::DoubleSharp,
    ];

    pub const fn offset(self) -> i8 {
        match self {
            Self::DoubleFlat => -2,
            Self::Flat => -1,
            Self::Natural => 0,
            Self::Sharp => 1,
            Self::DoubleSharp => 2,
        }
    }

    /// Typographic accidental symbol used in primary names.
    pub const fn symbol(self) -> &'static str {
        match self {
            Self::DoubleFlat => "𝄫",
            Self::Flat => "♭",
            Self::Natural => "",
            Self::Sharp => "♯",
            Self::DoubleSharp => "𝄪",
        }
    }

    /// ASCII accidental spelling used in stable IDs and aliases.
    pub const fn ascii(self) -> &'static str {
        match self {
            Self::DoubleFlat => "bb",
            Self::Flat => "b",
            Self::Natural => "",
            Self::Sharp => "#",
            Self::DoubleSharp => "##",
        }
    }

    pub const fn from_offset(offset: i8) -> Option<Self> {
        match offset {
            -2 => Some(Self::DoubleFlat),
            -1 => Some(Self::Flat),
            0 => Some(Self::Natural),
            1 => Some(Self::Sharp),
            2 => Some(Self::DoubleSharp),
            _ => None,
        }
    }
}

/// A spelled pitch class (letter + accidental) with its sounding pitch class.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct SpelledPitchClass {
    letter: Letter,
    accidental: Accidental,
}

impl SpelledPitchClass {
    pub const fn new(letter: Letter, accidental: Accidental) -> Self {
        Self { letter, accidental }
    }

    pub const fn natural(letter: Letter) -> Self {
        Self::new(letter, Accidental::Natural)
    }

    pub const fn letter(self) -> Letter {
        self.letter
    }

    pub const fn accidental(self) -> Accidental {
        self.accidental
    }

    pub fn pitch_class(self) -> PitchClass {
        let semitone = (i16::from(self.letter.natural_semitone())
            + i16::from(self.accidental.offset()))
        .rem_euclid(12) as u8;
        PitchClass::from_midi(semitone)
    }

    /// Primary typographic name, e.g. `E♭` or `F♯`.
    pub fn name(self) -> String {
        format!("{}{}", self.letter.ascii_name(), self.accidental.symbol())
    }

    /// ASCII searchable spelling, e.g. `Eb` or `F#`.
    pub fn ascii_name(self) -> String {
        format!("{}{}", self.letter.ascii_name(), self.accidental.ascii())
    }

    pub fn parse(text: &str) -> Option<Self> {
        let root = Root::parse(text)?;
        Some(Self::new(root.letter(), root.accidental()))
    }
}

impl fmt::Display for SpelledPitchClass {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}", self.name())
    }
}

/// How a bare MIDI pitch picks a spelling for its black keys.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AccidentalStyle {
    #[default]
    Flats,
    Sharps,
}

/// A fully spelled note with a scientific octave (C4 = middle C = MIDI 60).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SpelledNote {
    letter: Letter,
    accidental: Accidental,
    octave: i16,
}

impl SpelledNote {
    pub fn new(letter: Letter, accidental: Accidental, octave: i16) -> Option<Self> {
        let note = Self {
            letter,
            accidental,
            octave,
        };
        note.checked_midi().map(|_| note)
    }

    pub const fn letter(self) -> Letter {
        self.letter
    }

    pub const fn accidental(self) -> Accidental {
        self.accidental
    }

    pub const fn octave(self) -> i16 {
        self.octave
    }

    pub fn spelled_pitch_class(self) -> SpelledPitchClass {
        SpelledPitchClass::new(self.letter, self.accidental)
    }

    /// Sounding MIDI pitch (may be outside 0..=127 for a raw layout trial).
    pub fn midi(self) -> i32 {
        12 * (i32::from(self.octave) + 1)
            + i32::from(self.letter.natural_semitone())
            + i32::from(self.accidental.offset())
    }

    /// Sounding MIDI pitch when it fits the valid MIDI range 0..=127.
    pub fn checked_midi(self) -> Option<u8> {
        let midi = self.midi();
        (0..=127).contains(&midi).then_some(midi as u8)
    }

    pub fn display_name(self) -> String {
        format!(
            "{}{}{}",
            self.letter.ascii_name(),
            self.accidental.symbol(),
            self.octave
        )
    }

    pub fn name(self) -> String {
        self.display_name()
    }

    pub fn ascii_name(self) -> String {
        format!(
            "{}{}{}",
            self.letter.ascii_name(),
            self.accidental.ascii(),
            self.octave
        )
    }

    /// Parse a note such as `C4`, `E♭4`, `Eb4`, `F#5`, `C-1` or `B𝄫3`.
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        let mut chars = text.chars();
        let letter = Letter::from_char(chars.next()?)?;
        let rest: String = chars.collect();
        let (accidental, rest) = parse_accidental_prefix(&rest)?;
        let octave = rest.parse::<i16>().ok()?;
        Self::new(letter, accidental, octave)
    }

    /// Spell a MIDI pitch using flats for black keys (63 -> E♭4).
    pub fn from_midi(midi: u8) -> Self {
        Self::from_midi_with(midi, AccidentalStyle::Flats)
    }

    /// Spell a MIDI pitch with the requested black-key convention.
    pub fn from_midi_with(midi: u8, style: AccidentalStyle) -> Self {
        let octave = i16::from(midi / 12) - 1;
        let (letter, accidental) = match (midi % 12, style) {
            (0, _) => (Letter::C, Accidental::Natural),
            (1, AccidentalStyle::Flats) => (Letter::D, Accidental::Flat),
            (1, AccidentalStyle::Sharps) => (Letter::C, Accidental::Sharp),
            (2, _) => (Letter::D, Accidental::Natural),
            (3, AccidentalStyle::Flats) => (Letter::E, Accidental::Flat),
            (3, AccidentalStyle::Sharps) => (Letter::D, Accidental::Sharp),
            (4, _) => (Letter::E, Accidental::Natural),
            (5, _) => (Letter::F, Accidental::Natural),
            (6, AccidentalStyle::Flats) => (Letter::G, Accidental::Flat),
            (6, AccidentalStyle::Sharps) => (Letter::F, Accidental::Sharp),
            (7, _) => (Letter::G, Accidental::Natural),
            (8, AccidentalStyle::Flats) => (Letter::A, Accidental::Flat),
            (8, AccidentalStyle::Sharps) => (Letter::G, Accidental::Sharp),
            (9, _) => (Letter::A, Accidental::Natural),
            (10, AccidentalStyle::Flats) => (Letter::B, Accidental::Flat),
            (10, AccidentalStyle::Sharps) => (Letter::A, Accidental::Sharp),
            _ => (Letter::B, Accidental::Natural),
        };
        Self {
            letter,
            accidental,
            octave,
        }
    }
}

impl fmt::Display for SpelledNote {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}", self.display_name())
    }
}

impl FromStr for SpelledNote {
    type Err = SymbolError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        Self::parse(text).ok_or_else(|| {
            SymbolError::new(
                symbol_position_hint(text),
                format!("Unsupported note '{text}'; use A-G with optional ♭ or ♯ and an octave."),
            )
        })
    }
}

fn parse_accidental_prefix(text: &str) -> Option<(Accidental, &str)> {
    for (prefix, accidental) in [
        ("𝄫", Accidental::DoubleFlat),
        ("bb", Accidental::DoubleFlat),
        ("𝄪", Accidental::DoubleSharp),
        ("##", Accidental::DoubleSharp),
        ("♭", Accidental::Flat),
        ("b", Accidental::Flat),
        ("♯", Accidental::Sharp),
        ("#", Accidental::Sharp),
    ] {
        if let Some(rest) = text.strip_prefix(prefix) {
            return Some((accidental, rest));
        }
    }
    Some((Accidental::Natural, text))
}

// ---------------------------------------------------------------------------
// Root
// ---------------------------------------------------------------------------

/// Spelled chord root. Enharmonic spellings are distinct roots so that written
/// notes follow the requested name (C♯ major spells E♯, D♭ major spells F).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Root {
    letter: Letter,
    accidental: Accidental,
}

impl Root {
    pub const C: Self = Self::new(Letter::C, Accidental::Natural);
    pub const D: Self = Self::new(Letter::D, Accidental::Natural);
    pub const E: Self = Self::new(Letter::E, Accidental::Natural);
    pub const F: Self = Self::new(Letter::F, Accidental::Natural);
    pub const G: Self = Self::new(Letter::G, Accidental::Natural);
    pub const A: Self = Self::new(Letter::A, Accidental::Natural);
    pub const B: Self = Self::new(Letter::B, Accidental::Natural);

    /// Conventional mixed chromatic spellings (C, D♭, D, E♭, E, F, F♯, G, A♭, A, B♭, B).
    pub const ALL: [Self; 12] = [
        Self::C,
        Self::new(Letter::D, Accidental::Flat),
        Self::D,
        Self::new(Letter::E, Accidental::Flat),
        Self::E,
        Self::F,
        Self::new(Letter::F, Accidental::Sharp),
        Self::G,
        Self::new(Letter::A, Accidental::Flat),
        Self::A,
        Self::new(Letter::B, Accidental::Flat),
        Self::B,
    ];

    pub const ALL_SHARP: [Self; 12] = [
        Self::C,
        Self::new(Letter::C, Accidental::Sharp),
        Self::D,
        Self::new(Letter::D, Accidental::Sharp),
        Self::E,
        Self::F,
        Self::new(Letter::F, Accidental::Sharp),
        Self::G,
        Self::new(Letter::G, Accidental::Sharp),
        Self::A,
        Self::new(Letter::A, Accidental::Sharp),
        Self::B,
    ];

    pub const ALL_FLAT: [Self; 12] = [
        Self::C,
        Self::new(Letter::D, Accidental::Flat),
        Self::D,
        Self::new(Letter::E, Accidental::Flat),
        Self::E,
        Self::F,
        Self::new(Letter::G, Accidental::Flat),
        Self::G,
        Self::new(Letter::A, Accidental::Flat),
        Self::A,
        Self::new(Letter::B, Accidental::Flat),
        Self::B,
    ];

    /// All 7 natural and 10 sharp/flat black-key root spellings.
    pub const ALL_SPELLED: [Self; 17] = [
        Self::C,
        Self::new(Letter::C, Accidental::Sharp),
        Self::new(Letter::D, Accidental::Flat),
        Self::D,
        Self::new(Letter::D, Accidental::Sharp),
        Self::new(Letter::E, Accidental::Flat),
        Self::E,
        Self::F,
        Self::new(Letter::F, Accidental::Sharp),
        Self::new(Letter::G, Accidental::Flat),
        Self::G,
        Self::new(Letter::G, Accidental::Sharp),
        Self::new(Letter::A, Accidental::Flat),
        Self::A,
        Self::new(Letter::A, Accidental::Sharp),
        Self::new(Letter::B, Accidental::Flat),
        Self::B,
    ];

    pub const fn new(letter: Letter, accidental: Accidental) -> Self {
        Self { letter, accidental }
    }

    pub const fn natural(letter: Letter) -> Self {
        Self::new(letter, Accidental::Natural)
    }

    pub const fn letter(self) -> Letter {
        self.letter
    }

    pub const fn accidental(self) -> Accidental {
        self.accidental
    }

    pub fn pitch_class(self) -> PitchClass {
        SpelledPitchClass::new(self.letter, self.accidental).pitch_class()
    }

    /// Preferred sharp spelling for a pitch class (C, C♯, D, D♯, E, F, F♯, G, G♯, A, A♯, B).
    pub const fn sharp(pitch_class: PitchClass) -> Self {
        match pitch_class.semitone() {
            0 => Self::C,
            1 => Self::new(Letter::C, Accidental::Sharp),
            2 => Self::D,
            3 => Self::new(Letter::D, Accidental::Sharp),
            4 => Self::E,
            5 => Self::F,
            6 => Self::new(Letter::F, Accidental::Sharp),
            7 => Self::G,
            8 => Self::new(Letter::G, Accidental::Sharp),
            9 => Self::A,
            10 => Self::new(Letter::A, Accidental::Sharp),
            _ => Self::B,
        }
    }

    /// Preferred flat spelling for a pitch class (C, D♭, D, E♭, E, F, G♭, G, A♭, A, B♭, B).
    pub const fn flat(pitch_class: PitchClass) -> Self {
        match pitch_class.semitone() {
            0 => Self::C,
            1 => Self::new(Letter::D, Accidental::Flat),
            2 => Self::D,
            3 => Self::new(Letter::E, Accidental::Flat),
            4 => Self::E,
            5 => Self::F,
            6 => Self::new(Letter::G, Accidental::Flat),
            7 => Self::G,
            8 => Self::new(Letter::A, Accidental::Flat),
            9 => Self::A,
            10 => Self::new(Letter::B, Accidental::Flat),
            _ => Self::B,
        }
    }

    /// Alternate spelling for a sharp/flat black-key root; `None` for naturals.
    pub fn enharmonic(self) -> Option<Self> {
        let pitch_class = self.pitch_class();
        match self.accidental {
            Accidental::Sharp => Some(Self::flat(pitch_class)),
            Accidental::Flat => Some(Self::sharp(pitch_class)),
            _ => None,
        }
    }

    pub fn name(self) -> String {
        format!("{}{}", self.letter.ascii_name(), self.accidental.symbol())
    }

    pub fn ascii_name(self) -> String {
        format!("{}{}", self.letter.ascii_name(), self.accidental.ascii())
    }

    /// Parse an A-G root with optional `#`, `♯`, `b` or `♭` (case-insensitive letter).
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        let mut chars = text.chars();
        let letter = Letter::from_char(chars.next()?)?;
        let rest: String = chars.collect();
        let accidental = match rest.as_str() {
            "" => Accidental::Natural,
            "#" | "♯" => Accidental::Sharp,
            "b" | "♭" => Accidental::Flat,
            _ => return None,
        };
        Some(Self::new(letter, accidental))
    }
}

impl fmt::Display for Root {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "{}{}",
            self.letter.ascii_name(),
            self.accidental.symbol()
        )
    }
}

impl FromStr for Root {
    type Err = SymbolError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        Self::parse(text).ok_or_else(|| {
            SymbolError::new(
                symbol_position_hint(text),
                format!("Unsupported chord root '{text}'; use A-G with optional ♭ or ♯."),
            )
        })
    }
}

fn symbol_position_hint(text: &str) -> Option<usize> {
    (!text.trim().is_empty()).then_some(0)
}

// ---------------------------------------------------------------------------
// Pitch-class set and intervals
// ---------------------------------------------------------------------------

/// A 12-bit pitch-class set (C = bit 0 … B = bit 11).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct PitchClassSet(u16);

impl PitchClassSet {
    pub const fn empty() -> Self {
        Self(0)
    }

    pub const fn from_mask(mask: u16) -> Self {
        Self(mask & 0x0FFF)
    }

    pub fn from_pitches(pitches: impl IntoIterator<Item = PitchClass>) -> Self {
        let mut set = Self::empty();
        for pitch in pitches {
            set.insert(pitch);
        }
        set
    }

    pub fn from_midi(pitches: impl IntoIterator<Item = u8>) -> Self {
        let mut set = Self::empty();
        for pitch in pitches {
            set.insert(PitchClass::from_midi(pitch));
        }
        set
    }

    pub fn insert(&mut self, pitch: PitchClass) {
        self.0 |= 1 << pitch.semitone();
    }

    pub fn remove(&mut self, pitch: PitchClass) {
        self.0 &= !(1 << pitch.semitone());
    }

    pub const fn bits(self) -> u16 {
        self.0
    }

    pub const fn contains(self, pitch: PitchClass) -> bool {
        self.0 & (1 << pitch.semitone()) != 0
    }

    pub const fn len(self) -> u32 {
        self.0.count_ones()
    }

    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// Iterate pitch classes in ascending C..B order.
    pub fn iter(self) -> impl Iterator<Item = PitchClass> {
        (0_u8..12).filter_map(move |pc| {
            self.contains(PitchClass::from_midi(pc))
                .then_some(PitchClass::from_midi(pc))
        })
    }

    /// Sorted pitch-class semitones (0..=11).
    pub fn semitones(self) -> Vec<u8> {
        self.iter().map(PitchClass::semitone).collect()
    }
}

/// Diatonic/chord degree names used by recipes and omissions.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Degree {
    Root,
    Second,
    Third,
    Fourth,
    Fifth,
    Sixth,
    Seventh,
    Ninth,
    Eleventh,
    Thirteenth,
}

/// Alias documenting the omission control's type.
pub type Omission = Degree;

impl Degree {
    pub const ALL: [Self; 10] = [
        Self::Root,
        Self::Second,
        Self::Third,
        Self::Fourth,
        Self::Fifth,
        Self::Sixth,
        Self::Seventh,
        Self::Ninth,
        Self::Eleventh,
        Self::Thirteenth,
    ];

    pub const fn number(self) -> u8 {
        match self {
            Self::Root => 1,
            Self::Second => 2,
            Self::Third => 3,
            Self::Fourth => 4,
            Self::Fifth => 5,
            Self::Sixth => 6,
            Self::Seventh => 7,
            Self::Ninth => 9,
            Self::Eleventh => 11,
            Self::Thirteenth => 13,
        }
    }

    /// Letter steps above the root's letter (compound degrees include the octave).
    pub const fn diatonic_steps(self) -> i16 {
        match self {
            Self::Root => 0,
            Self::Second => 1,
            Self::Third => 2,
            Self::Fourth => 3,
            Self::Fifth => 4,
            Self::Sixth => 5,
            Self::Seventh => 6,
            Self::Ninth => 8,
            Self::Eleventh => 10,
            Self::Thirteenth => 12,
        }
    }

    /// Natural major/perfect semitones above the root, preserving compound intervals.
    pub const fn base_semitones(self) -> i16 {
        match self {
            Self::Root => 0,
            Self::Second => 2,
            Self::Third => 4,
            Self::Fourth => 5,
            Self::Fifth => 7,
            Self::Sixth => 9,
            Self::Seventh => 11,
            Self::Ninth => 14,
            Self::Eleventh => 17,
            Self::Thirteenth => 21,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Root => "1",
            Self::Second => "2",
            Self::Third => "3",
            Self::Fourth => "4",
            Self::Fifth => "5",
            Self::Sixth => "6",
            Self::Seventh => "7",
            Self::Ninth => "9",
            Self::Eleventh => "11",
            Self::Thirteenth => "13",
        }
    }

    pub const fn phrase(self) -> &'static str {
        match self {
            Self::Root => "root",
            Self::Second => "second",
            Self::Third => "third",
            Self::Fourth => "fourth",
            Self::Fifth => "fifth",
            Self::Sixth => "sixth",
            Self::Seventh => "seventh",
            Self::Ninth => "ninth",
            Self::Eleventh => "eleventh",
            Self::Thirteenth => "thirteenth",
        }
    }
}

/// A spelled interval: semitones and diatonic steps above a reference note.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Interval {
    pub semitones: i16,
    pub steps: i16,
}

impl Interval {
    pub const fn new(semitones: i16, steps: i16) -> Self {
        Self { semitones, steps }
    }

    pub fn from_degree(degree: Degree, accidental: Accidental) -> Self {
        Self {
            semitones: degree.base_semitones() + i16::from(accidental.offset()),
            steps: degree.diatonic_steps(),
        }
    }

    /// Natural major/perfect semitones for any non-negative diatonic step count.
    pub fn natural_semitones(steps: i16) -> i16 {
        let octaves = steps.div_euclid(7);
        let within = steps.rem_euclid(7);
        let offset = match within {
            0 => 0,
            1 => 2,
            2 => 4,
            3 => 5,
            4 => 7,
            5 => 9,
            _ => 11,
        };
        octaves * 12 + offset
    }

    /// Accidental displacement in semitones from the natural interval quality.
    pub fn accidental_offset(self) -> i16 {
        self.semitones - Self::natural_semitones(self.steps)
    }

    /// Generic interval degree number (1 = unison, 3 = third, 9 = ninth …).
    pub fn degree_number(self) -> i16 {
        self.steps + 1
    }

    /// Short notation such as `1`, `♭3`, `5`, `♭7`, `9`, `♯11`, `♭13`.
    pub fn label(self) -> String {
        let offset = self.accidental_offset();
        let prefix = match offset {
            -2 => "𝄫".to_owned(),
            -1 => "♭".to_owned(),
            0 => String::new(),
            1 => "♯".to_owned(),
            2 => "𝄪".to_owned(),
            other => format!("{other:+}"),
        };
        format!("{prefix}{}", self.degree_number())
    }

    /// Spelled interval from `low` to `high`.
    pub fn between(low: SpelledNote, high: SpelledNote) -> Self {
        let low_letter = i32::from(low.octave()) * 7 + i32::from(low.letter().index());
        let high_letter = i32::from(high.octave()) * 7 + i32::from(high.letter().index());
        let steps = (high_letter - low_letter) as i16;
        let semitones = (high.midi() - low.midi()) as i16;
        Self { semitones, steps }
    }
}

impl fmt::Display for Interval {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}", self.label())
    }
}

// ---------------------------------------------------------------------------
// Chord qualities, extensions, additions, alterations
// ---------------------------------------------------------------------------

/// Built-in chord quality families. All 15 are explicit; the nine legacy
/// `ChordKind` shapes map directly onto major, minor, diminished, augmented,
/// sus2, sus4, major seventh, minor seventh and dominant seventh.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum ChordQuality {
    Major,
    Minor,
    Diminished,
    Augmented,
    Sus2,
    Sus4,
    Power,
    MajorSixth,
    MinorSixth,
    DominantSeventh,
    MajorSeventh,
    MinorSeventh,
    MinorMajorSeventh,
    HalfDiminishedSeventh,
    DiminishedSeventh,
}

impl ChordQuality {
    pub const ALL: [Self; 15] = [
        Self::Major,
        Self::Minor,
        Self::Diminished,
        Self::Augmented,
        Self::Sus2,
        Self::Sus4,
        Self::Power,
        Self::MajorSixth,
        Self::MinorSixth,
        Self::DominantSeventh,
        Self::MajorSeventh,
        Self::MinorSeventh,
        Self::MinorMajorSeventh,
        Self::HalfDiminishedSeventh,
        Self::DiminishedSeventh,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Major => "major",
            Self::Minor => "minor",
            Self::Diminished => "diminished",
            Self::Augmented => "augmented",
            Self::Sus2 => "sus2",
            Self::Sus4 => "sus4",
            Self::Power => "power",
            Self::MajorSixth => "major 6",
            Self::MinorSixth => "minor 6",
            Self::DominantSeventh => "dominant 7",
            Self::MajorSeventh => "major 7",
            Self::MinorSeventh => "minor 7",
            Self::MinorMajorSeventh => "minor-major 7",
            Self::HalfDiminishedSeventh => "half-diminished 7",
            Self::DiminishedSeventh => "diminished 7",
        }
    }

    pub const fn slug(self) -> &'static str {
        match self {
            Self::Major => "major",
            Self::Minor => "minor",
            Self::Diminished => "dim",
            Self::Augmented => "aug",
            Self::Sus2 => "sus2",
            Self::Sus4 => "sus4",
            Self::Power => "5",
            Self::MajorSixth => "6",
            Self::MinorSixth => "m6",
            Self::DominantSeventh => "7",
            Self::MajorSeventh => "maj7",
            Self::MinorSeventh => "m7",
            Self::MinorMajorSeventh => "mmaj7",
            Self::HalfDiminishedSeventh => "m7b5",
            Self::DiminishedSeventh => "dim7",
        }
    }

    /// Seventh degree implied when a triad quality is extended to 9/11/13, or
    /// the seventh already present in a seventh quality. `None` means the
    /// quality does not accept 9/11/13 extensions without changing quality.
    pub const fn implicit_seventh(self) -> Option<(Degree, Accidental)> {
        match self {
            Self::Major => Some((Degree::Seventh, Accidental::Natural)),
            Self::Minor => Some((Degree::Seventh, Accidental::Flat)),
            Self::DominantSeventh => Some((Degree::Seventh, Accidental::Flat)),
            Self::MajorSeventh => Some((Degree::Seventh, Accidental::Natural)),
            Self::MinorSeventh => Some((Degree::Seventh, Accidental::Flat)),
            Self::MinorMajorSeventh => Some((Degree::Seventh, Accidental::Natural)),
            Self::HalfDiminishedSeventh => Some((Degree::Seventh, Accidental::Flat)),
            Self::DiminishedSeventh => Some((Degree::Seventh, Accidental::DoubleFlat)),
            Self::Diminished
            | Self::Augmented
            | Self::Sus2
            | Self::Sus4
            | Self::Power
            | Self::MajorSixth
            | Self::MinorSixth => None,
        }
    }

    /// Exact base recipe degrees and written accidentals.
    pub const fn base_tones(self) -> &'static [(Degree, Accidental)] {
        use Accidental::{DoubleFlat, Flat, Natural, Sharp};
        use Degree::{Fifth, Fourth, Root, Second, Seventh, Sixth, Third};
        match self {
            Self::Major => &[(Root, Natural), (Third, Natural), (Fifth, Natural)],
            Self::Minor => &[(Root, Natural), (Third, Flat), (Fifth, Natural)],
            Self::Diminished => &[(Root, Natural), (Third, Flat), (Fifth, Flat)],
            Self::Augmented => &[(Root, Natural), (Third, Natural), (Fifth, Sharp)],
            Self::Sus2 => &[(Root, Natural), (Second, Natural), (Fifth, Natural)],
            Self::Sus4 => &[(Root, Natural), (Fourth, Natural), (Fifth, Natural)],
            Self::Power => &[(Root, Natural), (Fifth, Natural)],
            Self::MajorSixth => &[
                (Root, Natural),
                (Third, Natural),
                (Fifth, Natural),
                (Sixth, Natural),
            ],
            Self::MinorSixth => &[
                (Root, Natural),
                (Third, Flat),
                (Fifth, Natural),
                (Sixth, Natural),
            ],
            Self::DominantSeventh => &[
                (Root, Natural),
                (Third, Natural),
                (Fifth, Natural),
                (Seventh, Flat),
            ],
            Self::MajorSeventh => &[
                (Root, Natural),
                (Third, Natural),
                (Fifth, Natural),
                (Seventh, Natural),
            ],
            Self::MinorSeventh => &[
                (Root, Natural),
                (Third, Flat),
                (Fifth, Natural),
                (Seventh, Flat),
            ],
            Self::MinorMajorSeventh => &[
                (Root, Natural),
                (Third, Flat),
                (Fifth, Natural),
                (Seventh, Natural),
            ],
            Self::HalfDiminishedSeventh => &[
                (Root, Natural),
                (Third, Flat),
                (Fifth, Flat),
                (Seventh, Flat),
            ],
            Self::DiminishedSeventh => &[
                (Root, Natural),
                (Third, Flat),
                (Fifth, Flat),
                (Seventh, DoubleFlat),
            ],
        }
    }

    /// Written accidental of the base fifth; used to reject ambiguous fifth edits.
    pub const fn base_fifth(self) -> Accidental {
        match self {
            Self::Diminished | Self::HalfDiminishedSeventh => Accidental::Flat,
            Self::Augmented => Accidental::Sharp,
            _ => Accidental::Natural,
        }
    }
}

/// Upper chord extension; includes its seventh and all lower extensions.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum ChordExtension {
    Ninth,
    Eleventh,
    Thirteenth,
}

impl ChordExtension {
    pub const ALL: [Self; 3] = [Self::Ninth, Self::Eleventh, Self::Thirteenth];

    pub const fn number(self) -> u8 {
        match self {
            Self::Ninth => 9,
            Self::Eleventh => 11,
            Self::Thirteenth => 13,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Ninth => "9",
            Self::Eleventh => "11",
            Self::Thirteenth => "13",
        }
    }

    pub const fn degrees(self) -> &'static [Degree] {
        match self {
            Self::Ninth => &[Degree::Ninth],
            Self::Eleventh => &[Degree::Ninth, Degree::Eleventh],
            Self::Thirteenth => &[Degree::Ninth, Degree::Eleventh, Degree::Thirteenth],
        }
    }
}

/// Upper degree added without implying a seventh.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum AddedTone {
    Add9,
    Add11,
    Add13,
}

impl AddedTone {
    pub const ALL: [Self; 3] = [Self::Add9, Self::Add11, Self::Add13];

    pub const fn degree(self) -> Degree {
        match self {
            Self::Add9 => Degree::Ninth,
            Self::Add11 => Degree::Eleventh,
            Self::Add13 => Degree::Thirteenth,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Add9 => "add9",
            Self::Add11 => "add11",
            Self::Add13 => "add13",
        }
    }
}

/// Supported chord-tone alterations.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Alteration {
    Flat5,
    Sharp5,
    Flat9,
    Sharp9,
    Sharp11,
    Flat13,
}

impl Alteration {
    pub const ALL: [Self; 6] = [
        Self::Flat5,
        Self::Sharp5,
        Self::Flat9,
        Self::Sharp9,
        Self::Sharp11,
        Self::Flat13,
    ];

    pub const fn degree(self) -> Degree {
        match self {
            Self::Flat5 | Self::Sharp5 => Degree::Fifth,
            Self::Flat9 | Self::Sharp9 => Degree::Ninth,
            Self::Sharp11 => Degree::Eleventh,
            Self::Flat13 => Degree::Thirteenth,
        }
    }

    pub const fn accidental(self) -> Accidental {
        match self {
            Self::Flat5 | Self::Flat9 | Self::Flat13 => Accidental::Flat,
            Self::Sharp5 | Self::Sharp9 | Self::Sharp11 => Accidental::Sharp,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Flat5 => "♭5",
            Self::Sharp5 => "♯5",
            Self::Flat9 => "♭9",
            Self::Sharp9 => "♯9",
            Self::Sharp11 => "♯11",
            Self::Flat13 => "♭13",
        }
    }

    pub const fn ascii(self) -> &'static str {
        match self {
            Self::Flat5 => "b5",
            Self::Sharp5 => "#5",
            Self::Flat9 => "b9",
            Self::Sharp9 => "#9",
            Self::Sharp11 => "#11",
            Self::Flat13 => "b13",
        }
    }

    pub fn words(self) -> String {
        format!(
            "{} {}",
            match self.accidental() {
                Accidental::Flat => "flat",
                Accidental::Sharp => "sharp",
                _ => "",
            },
            self.degree().number()
        )
    }
}

// ---------------------------------------------------------------------------
// Conflicts, validation, recipes
// ---------------------------------------------------------------------------

/// Stable reason codes for invalid chord requests and manual edits.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ConflictCode {
    ExtensionRequiresSeventh,
    AdditionAlreadyIncluded,
    ConflictingAddedTone,
    ConflictingAlterations,
    AlterationOnAlteredFifth,
    AlterationOnOmittedDegree,
    OmissionOfRoot,
    OmissionNotIncluded,
    DuplicateSoundingPitchClass,
    InversionOutOfRange,
    ExplicitBassWithInversion,
    RootSlashBass,
    VoicingOutOfRange,
    UnspellablePitch,
    ManualEmpty,
    ManualInvalidPitch,
    ManualDuplicatePitch,
    ManualMissingTone,
    ManualExtraTone,
    ManualBassMismatch,
    ManualIndexOutOfRange,
    ManualPitchNotFound,
}

/// One actionable problem in a chord request or manual voicing edit.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChordConflict {
    pub code: ConflictCode,
    pub message: String,
}

impl ChordConflict {
    pub fn new(code: ConflictCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

impl fmt::Display for ChordConflict {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}", self.message)
    }
}

impl std::error::Error for ChordConflict {}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ValidationResult {
    Valid,
    Invalid(Vec<ChordConflict>),
}

impl ValidationResult {
    pub fn is_valid(&self) -> bool {
        matches!(self, Self::Valid)
    }

    pub fn conflicts(&self) -> &[ChordConflict] {
        match self {
            Self::Valid => &[],
            Self::Invalid(conflicts) => conflicts,
        }
    }

    pub fn from_conflicts(conflicts: Vec<ChordConflict>) -> Self {
        if conflicts.is_empty() {
            Self::Valid
        } else {
            Self::Invalid(conflicts)
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct RecipeTone {
    degree: Degree,
    accidental: Accidental,
}

impl RecipeTone {
    fn semitones(self) -> i16 {
        self.degree.base_semitones() + i16::from(self.accidental.offset())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Recipe {
    tones: Vec<RecipeTone>,
    pitch_classes: PitchClassSet,
}

fn build_recipe(spec: &ChordSpec) -> Result<Recipe, Vec<ChordConflict>> {
    let mut conflicts = Vec::new();
    let mut tones: BTreeMap<Degree, Accidental> = BTreeMap::new();
    for &(degree, accidental) in spec.quality.base_tones() {
        tones.insert(degree, accidental);
    }
    if let Some(extension) = spec.extension {
        if let Some((seventh, accidental)) = spec.quality.implicit_seventh() {
            tones.entry(seventh).or_insert(accidental);
            for &degree in extension.degrees() {
                tones.insert(degree, Accidental::Natural);
            }
        } else {
            conflicts.push(ChordConflict::new(
                ConflictCode::ExtensionRequiresSeventh,
                format!(
                    "Extensions 9, 11 and 13 need a seventh, but {} has no seventh. Choose a seventh quality or use add9, add11 or add13.",
                    spec.quality.label()
                ),
            ));
        }
    }
    for &addition in &spec.additions {
        let degree = addition.degree();
        match tones.entry(degree) {
            Entry::Vacant(entry) => {
                entry.insert(Accidental::Natural);
            }
            Entry::Occupied(_) => {
                conflicts.push(ChordConflict::new(
                    ConflictCode::AdditionAlreadyIncluded,
                    format!(
                        "The {} is already included by the chord or extension; remove {} or the extension.",
                        degree.phrase(),
                        addition.label()
                    ),
                ));
            }
        }
    }
    let addition_degrees: BTreeSet<Degree> = spec
        .additions
        .iter()
        .map(|addition| addition.degree())
        .collect();
    for &addition in &spec.additions {
        let degree = addition.degree();
        if let Some(alteration) = spec
            .alterations
            .iter()
            .find(|alteration| alteration.degree() == degree)
        {
            conflicts.push(ChordConflict::new(
                ConflictCode::ConflictingAddedTone,
                format!(
                    "Cannot combine {} with {} on the {}; choose an added tone or an alteration.",
                    addition.label(),
                    alteration.label(),
                    degree.phrase()
                ),
            ));
        }
        if spec.omissions.contains(&degree) {
            conflicts.push(ChordConflict::new(
                ConflictCode::ConflictingAddedTone,
                format!(
                    "Cannot omit the {} while {} adds it; remove one of them.",
                    degree.phrase(),
                    addition.label()
                ),
            ));
        }
    }

    let has_flat5 = spec.alterations.contains(&Alteration::Flat5);
    let has_sharp5 = spec.alterations.contains(&Alteration::Sharp5);
    let has_flat9 = spec.alterations.contains(&Alteration::Flat9);
    let has_sharp9 = spec.alterations.contains(&Alteration::Sharp9);
    if has_flat5 && has_sharp5 {
        conflicts.push(ChordConflict::new(
            ConflictCode::ConflictingAlterations,
            "Cannot apply both ♭5 and ♯5 to the fifth; choose one.",
        ));
    }
    if has_flat9 && has_sharp9 {
        conflicts.push(ChordConflict::new(
            ConflictCode::ConflictingAlterations,
            "Cannot apply both ♭9 and ♯9 to the ninth; choose one.",
        ));
    }
    let base_fifth = spec.quality.base_fifth();
    if base_fifth != Accidental::Natural && (has_flat5 || has_sharp5) {
        conflicts.push(ChordConflict::new(
            ConflictCode::AlterationOnAlteredFifth,
            format!(
                "The fifth of {} is already {}; choose another quality instead of ♭5 or ♯5.",
                spec.quality.label(),
                match base_fifth {
                    Accidental::Flat => "flat",
                    Accidental::Sharp => "sharp",
                    _ => "altered",
                }
            ),
        ));
    }
    for &alteration in &spec.alterations {
        let fifth_conflict = (alteration == Alteration::Flat5 || alteration == Alteration::Sharp5)
            && (base_fifth != Accidental::Natural || (has_flat5 && has_sharp5));
        let ninth_conflict = (alteration == Alteration::Flat9 || alteration == Alteration::Sharp9)
            && has_flat9
            && has_sharp9;
        if fifth_conflict || ninth_conflict || addition_degrees.contains(&alteration.degree()) {
            continue;
        }
        tones.insert(alteration.degree(), alteration.accidental());
    }
    for &omission in &spec.omissions {
        if omission == Degree::Root {
            conflicts.push(ChordConflict::new(
                ConflictCode::OmissionOfRoot,
                "The root cannot be omitted; choose another root or use an inversion or slash bass.",
            ));
            continue;
        }
        if addition_degrees.contains(&omission) {
            continue;
        }
        if !tones.contains_key(&omission) {
            conflicts.push(ChordConflict::new(
                ConflictCode::OmissionNotIncluded,
                format!(
                    "Cannot omit the {} because {} {} does not include it.",
                    omission.phrase(),
                    spec.root.name(),
                    spec.quality.label()
                ),
            ));
            continue;
        }
        if let Some(alteration) = spec
            .alterations
            .iter()
            .find(|alteration| alteration.degree() == omission)
        {
            conflicts.push(ChordConflict::new(
                ConflictCode::AlterationOnOmittedDegree,
                format!(
                    "Cannot omit the {} while applying {}; remove one of them.",
                    omission.phrase(),
                    alteration.label()
                ),
            ));
            continue;
        }
        tones.remove(&omission);
    }

    let root_pc = spec.root.pitch_class().semitone();
    let mut by_pitch_class: BTreeMap<u8, Vec<(Degree, Accidental)>> = BTreeMap::new();
    for (&degree, &accidental) in &tones {
        let semitone = degree.base_semitones() + i16::from(accidental.offset());
        let pc = (i16::from(root_pc) + semitone).rem_euclid(12) as u8;
        by_pitch_class
            .entry(pc)
            .or_default()
            .push((degree, accidental));
    }
    for (&pc, entries) in &by_pitch_class {
        if entries.len() > 1 {
            let names = entries
                .iter()
                .map(|&(degree, accidental)| format!("{}{}", accidental.symbol(), degree.number()))
                .collect::<Vec<_>>()
                .join(" and ");
            conflicts.push(ChordConflict::new(
                ConflictCode::DuplicateSoundingPitchClass,
                format!(
                    "{names} both sound as pitch class {}; remove or adjust one.",
                    pitch_class_label(pc)
                ),
            ));
        }
    }
    if !conflicts.is_empty() {
        return Err(conflicts);
    }

    let mut recipe_tones: Vec<RecipeTone> = tones
        .into_iter()
        .map(|(degree, accidental)| RecipeTone { degree, accidental })
        .collect();
    recipe_tones.sort_by_key(|tone| (tone.semitones(), tone.degree.number()));
    let mut pitch_classes = PitchClassSet::empty();
    for tone in &recipe_tones {
        let pc = (i16::from(root_pc) + tone.semitones()).rem_euclid(12) as u8;
        pitch_classes.insert(PitchClass::from_midi(pc));
    }
    Ok(Recipe {
        tones: recipe_tones,
        pitch_classes,
    })
}

fn pitch_class_label(pc: u8) -> String {
    Root::flat(PitchClass::from_midi(pc)).name()
}

// ---------------------------------------------------------------------------
// Manual voicing and voicing style
// ---------------------------------------------------------------------------

/// An explicit, editable MIDI voicing. Notes stay sorted by sounding pitch;
/// octave doubles survive because pitches are never collapsed by pitch class.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManualVoicing {
    notes: Vec<SpelledNote>,
}

impl ManualVoicing {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn from_midis(pitches: &[u8]) -> Self {
        let mut voicing = Self {
            notes: pitches
                .iter()
                .map(|&midi| SpelledNote::from_midi(midi))
                .collect(),
        };
        voicing.sort_notes();
        voicing
    }

    pub fn from_notes(notes: &[SpelledNote]) -> Self {
        let mut voicing = Self {
            notes: notes.to_vec(),
        };
        voicing.sort_notes();
        voicing
    }

    fn sort_notes(&mut self) {
        self.notes.sort_by_key(|note| {
            (
                note.midi(),
                note.letter().index(),
                note.accidental().offset(),
                note.octave(),
            )
        });
    }

    pub fn notes(&self) -> &[SpelledNote] {
        &self.notes
    }

    pub fn len(&self) -> usize {
        self.notes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.notes.is_empty()
    }

    pub fn clear(&mut self) {
        self.notes.clear();
    }

    pub fn pitches(&self) -> Vec<u8> {
        self.notes
            .iter()
            .filter_map(|note| note.checked_midi())
            .collect()
    }

    pub fn add_midi(&mut self, midi: u8) -> Result<(), ChordConflict> {
        self.add_midi_with(midi, AccidentalStyle::Flats)
    }

    pub fn add_midi_with(&mut self, midi: u8, style: AccidentalStyle) -> Result<(), ChordConflict> {
        self.add_spelled(SpelledNote::from_midi_with(midi, style))
    }

    pub fn add_spelled(&mut self, note: SpelledNote) -> Result<(), ChordConflict> {
        let Some(midi) = note.checked_midi() else {
            return Err(ChordConflict::new(
                ConflictCode::ManualInvalidPitch,
                format!(
                    "Note {} is outside MIDI 0..=127; choose a valid octave.",
                    note.display_name()
                ),
            ));
        };
        if let Some(existing) = self
            .notes
            .iter()
            .find(|existing| existing.checked_midi() == Some(midi))
        {
            return Err(ChordConflict::new(
                ConflictCode::ManualDuplicatePitch,
                format!(
                    "Pitch {midi} is already in the voicing as {}; edit that note or choose another pitch.",
                    existing.display_name()
                ),
            ));
        }
        self.notes.push(note);
        self.sort_notes();
        Ok(())
    }

    pub fn remove_at(&mut self, index: usize) -> Result<SpelledNote, ChordConflict> {
        if index >= self.notes.len() {
            return Err(ChordConflict::new(
                ConflictCode::ManualIndexOutOfRange,
                format!(
                    "Index {index} is out of range for a voicing with {} notes.",
                    self.notes.len()
                ),
            ));
        }
        Ok(self.notes.remove(index))
    }

    pub fn remove_midi(&mut self, midi: u8) -> Result<SpelledNote, ChordConflict> {
        let Some(index) = self
            .notes
            .iter()
            .position(|note| note.checked_midi() == Some(midi))
        else {
            return Err(ChordConflict::new(
                ConflictCode::ManualPitchNotFound,
                format!("Pitch {midi} is not in the voicing."),
            ));
        };
        Ok(self.notes.remove(index))
    }

    pub fn octave_up(&mut self, index: usize) -> Result<(), ChordConflict> {
        self.shift_octave(index, 1)
    }

    pub fn octave_down(&mut self, index: usize) -> Result<(), ChordConflict> {
        self.shift_octave(index, -1)
    }

    fn shift_octave(&mut self, index: usize, delta: i16) -> Result<(), ChordConflict> {
        let Some(note) = self.notes.get(index).copied() else {
            return Err(ChordConflict::new(
                ConflictCode::ManualIndexOutOfRange,
                format!(
                    "Index {index} is out of range for a voicing with {} notes.",
                    self.notes.len()
                ),
            ));
        };
        let Some(new_octave) = note.octave().checked_add(delta) else {
            return Err(ChordConflict::new(
                ConflictCode::VoicingOutOfRange,
                format!(
                    "Cannot move {} beyond the octave range; no note was clipped.",
                    note.display_name()
                ),
            ));
        };
        self.set_octave(index, new_octave)
    }

    pub fn set_octave(&mut self, index: usize, octave: i16) -> Result<(), ChordConflict> {
        let Some(note) = self.notes.get(index).copied() else {
            return Err(ChordConflict::new(
                ConflictCode::ManualIndexOutOfRange,
                format!(
                    "Index {index} is out of range for a voicing with {} notes.",
                    self.notes.len()
                ),
            ));
        };
        let new_note = SpelledNote {
            letter: note.letter(),
            accidental: note.accidental(),
            octave,
        };
        let Some(new_midi) = new_note.checked_midi() else {
            return Err(ChordConflict::new(
                ConflictCode::VoicingOutOfRange,
                format!(
                    "Moving {} to octave {octave} would leave MIDI 0..=127; no note was clipped or wrapped.",
                    note.display_name()
                ),
            ));
        };
        if let Some((_, other)) = self.notes.iter().enumerate().find(|(other_index, other)| {
            *other_index != index && other.checked_midi() == Some(new_midi)
        }) {
            return Err(ChordConflict::new(
                ConflictCode::ManualDuplicatePitch,
                format!(
                    "Pitch {new_midi} is already in the voicing as {}; choose another octave.",
                    other.display_name()
                ),
            ));
        }
        self.notes[index] = new_note;
        self.sort_notes();
        Ok(())
    }

    /// Change the written spelling of an existing note while keeping its pitch.
    pub fn set_spelling(
        &mut self,
        index: usize,
        pitch: SpelledPitchClass,
    ) -> Result<(), ChordConflict> {
        let Some(note) = self.notes.get(index).copied() else {
            return Err(ChordConflict::new(
                ConflictCode::ManualIndexOutOfRange,
                format!(
                    "Index {index} is out of range for a voicing with {} notes.",
                    self.notes.len()
                ),
            ));
        };
        let midi = note.midi();
        let Some(spelled) = spelled_pitch_at_midi(pitch, midi) else {
            return Err(ChordConflict::new(
                ConflictCode::UnspellablePitch,
                format!(
                    "{} does not spell MIDI pitch {midi} ({}); choose a spelling with the same pitch class.",
                    pitch.name(),
                    note.display_name()
                ),
            ));
        };
        self.notes[index] = spelled;
        self.sort_notes();
        Ok(())
    }
}

/// Requested voicing layout for a generated recipe.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Voicing {
    #[default]
    Close,
    Open,
    Spread,
    Manual(ManualVoicing),
}

// ---------------------------------------------------------------------------
// ChordSpec
// ---------------------------------------------------------------------------

/// Typed chord request in musical order.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChordSpec {
    pub root: Root,
    pub quality: ChordQuality,
    pub extension: Option<ChordExtension>,
    pub additions: BTreeSet<AddedTone>,
    pub alterations: BTreeSet<Alteration>,
    pub omissions: BTreeSet<Degree>,
    pub inversion: u8,
    pub bass: Option<SpelledPitchClass>,
    pub octave: i8,
    pub voicing: Voicing,
}

impl ChordSpec {
    /// Root-position close voicing at octave 4 with no modifiers.
    pub fn new(root: Root, quality: ChordQuality) -> Self {
        Self {
            root,
            quality,
            extension: None,
            additions: BTreeSet::new(),
            alterations: BTreeSet::new(),
            omissions: BTreeSet::new(),
            inversion: 0,
            bass: None,
            octave: 4,
            voicing: Voicing::Close,
        }
    }

    pub fn with_extension(mut self, extension: Option<ChordExtension>) -> Self {
        self.extension = extension;
        self
    }

    pub fn with_addition(mut self, addition: AddedTone) -> Self {
        self.additions.insert(addition);
        self
    }

    pub fn with_alteration(mut self, alteration: Alteration) -> Self {
        self.alterations.insert(alteration);
        self
    }

    pub fn with_omission(mut self, degree: Degree) -> Self {
        self.omissions.insert(degree);
        self
    }

    /// Set inversion and clear any explicit slash bass (they are mutually exclusive).
    pub fn with_inversion(mut self, inversion: u8) -> Self {
        self.inversion = inversion;
        self.bass = None;
        self
    }

    /// Set an explicit slash bass and return to root-position inversion 0.
    pub fn with_bass(mut self, bass: SpelledPitchClass) -> Self {
        self.bass = Some(bass);
        self.inversion = 0;
        self
    }

    pub fn without_bass(mut self) -> Self {
        self.bass = None;
        self
    }

    pub fn with_octave(mut self, octave: i8) -> Self {
        self.octave = octave;
        self
    }

    pub fn with_voicing(mut self, voicing: Voicing) -> Self {
        self.voicing = voicing;
        self
    }

    pub fn recipe_id(&self) -> RecipeId {
        RecipeId::builtin(self)
    }

    pub fn resolve(&self) -> ChordResolution {
        resolve(self)
    }
}

// ---------------------------------------------------------------------------
// Resolution output
// ---------------------------------------------------------------------------

/// Stable recipe identity. Built-in IDs encode the requested root spelling and
/// harmonic recipe (including inversion/slash bass), independent of octave,
/// voicing style and scale membership. Custom voicings use `custom:<pitches>`.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct RecipeId(String);

impl RecipeId {
    pub fn as_str(&self) -> &str {
        &self.0
    }

    fn builtin(spec: &ChordSpec) -> Self {
        let mut id = format!(
            "chord:{}:{}:ext={}",
            spec.root.ascii_name(),
            spec.quality.slug(),
            spec.extension.map_or("none", ChordExtension::label)
        );
        if !spec.additions.is_empty() {
            let additions = spec
                .additions
                .iter()
                .map(|addition| addition.label())
                .collect::<Vec<_>>()
                .join("+");
            id.push_str(&format!(":add={additions}"));
        }
        if !spec.alterations.is_empty() {
            let alterations = spec
                .alterations
                .iter()
                .map(|alteration| alteration.ascii())
                .collect::<Vec<_>>()
                .join("+");
            id.push_str(&format!(":alt={alterations}"));
        }
        if !spec.omissions.is_empty() {
            let omissions = spec
                .omissions
                .iter()
                .map(|degree| format!("no{}", degree.number()))
                .collect::<Vec<_>>()
                .join("+");
            id.push_str(&format!(":omit={omissions}"));
        }
        id.push_str(&format!(":inv={}", spec.inversion));
        if let Some(bass) = spec.bass {
            id.push_str(&format!(":bass={}", bass.ascii_name()));
        }
        Self(id)
    }

    fn custom(pitches: &[u8]) -> Self {
        if pitches.is_empty() {
            Self("custom:empty".to_owned())
        } else {
            let list = pitches
                .iter()
                .map(u8::to_string)
                .collect::<Vec<_>>()
                .join("-");
            Self(format!("custom:{list}"))
        }
    }
}

impl fmt::Display for RecipeId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}", self.0)
    }
}

/// A valid octave adjustment offered when a voicing leaves the MIDI range.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OctaveAdjustment {
    pub root_octave: i8,
    pub spelled_notes: Vec<SpelledNote>,
    pub pitches: Vec<u8>,
}

/// Complete result of resolving a recipe or custom manual voicing.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChordResolution {
    pub recipe_id: RecipeId,
    /// Primary symbol for a named recipe; `None` for an unnamed custom voicing.
    pub name: Option<String>,
    /// Readable name, or the custom voicing description with spelled notes.
    pub description: String,
    /// Searchable aliases (symbolic forms, readable names, enharmonic search
    /// forms). Symbolic aliases without whitespace parse with [`parse_symbol`];
    /// readable phrase aliases are search-only descriptions.
    pub aliases: Vec<String>,
    pub spelled_notes: Vec<SpelledNote>,
    pub pitch_classes: PitchClassSet,
    pub intervals: Vec<Interval>,
    pub bass: Option<SpelledNote>,
    pub pitches: Vec<u8>,
    pub validation: ValidationResult,
    pub suggestion: Option<OctaveAdjustment>,
    pub custom: bool,
}

impl ChordResolution {
    pub fn is_valid(&self) -> bool {
        self.validation.is_valid()
    }

    pub fn conflicts(&self) -> &[ChordConflict] {
        self.validation.conflicts()
    }

    pub fn display_name(&self) -> &str {
        self.name.as_deref().unwrap_or(&self.description)
    }

    pub fn bass_pitch_class(&self) -> Option<PitchClass> {
        self.bass
            .map(|note| note.spelled_pitch_class().pitch_class())
    }

    /// Per-note scale membership; never changes the requested identity or pitches.
    pub fn notes_in_scale(&self, scale: ScaleDefinition) -> Vec<bool> {
        self.spelled_notes
            .iter()
            .map(|note| {
                note.checked_midi()
                    .is_some_and(|midi| scale.contains_midi_note(midi))
            })
            .collect()
    }

    pub fn all_in_scale(&self, scale: ScaleDefinition) -> bool {
        self.is_valid()
            && self.spelled_notes.iter().all(|note| {
                note.checked_midi()
                    .is_some_and(|midi| scale.contains_midi_note(midi))
            })
    }
}

// ---------------------------------------------------------------------------
// Layout and resolution
// ---------------------------------------------------------------------------

fn root_midi(root: Root, octave: i8) -> i32 {
    12 * (i32::from(octave) + 1)
        + i32::from(root.letter().natural_semitone())
        + i32::from(root.accidental().offset())
}

fn spell_tone(root: Root, root_octave: i8, tone: RecipeTone) -> Option<SpelledNote> {
    let root_letter = i32::from(root_octave) * 7 + i32::from(root.letter().index());
    let letter_abs = root_letter + i32::from(tone.degree.diatonic_steps());
    let letter = Letter::ALL[letter_abs.rem_euclid(7) as usize];
    let octave = i16::try_from(letter_abs.div_euclid(7)).ok()?;
    let sounding = root_midi(root, root_octave) + i32::from(tone.semitones());
    let natural = 12 * (i32::from(octave) + 1) + i32::from(letter.natural_semitone());
    let accidental = Accidental::from_offset(i8::try_from(sounding - natural).ok()?)?;
    Some(SpelledNote {
        letter,
        accidental,
        octave,
    })
}

fn spelled_pitch_at_midi(pitch: SpelledPitchClass, midi: i32) -> Option<SpelledNote> {
    let natural =
        i32::from(pitch.letter().natural_semitone()) + i32::from(pitch.accidental().offset());
    let diff = midi - natural;
    if diff.rem_euclid(12) != 0 {
        return None;
    }
    let octave = i16::try_from(diff / 12 - 1).ok()?;
    Some(SpelledNote {
        letter: pitch.letter(),
        accidental: pitch.accidental(),
        octave,
    })
}

fn place_bass_below(pitch: SpelledPitchClass, upper_midi: i32) -> Option<SpelledNote> {
    let natural =
        i32::from(pitch.letter().natural_semitone()) + i32::from(pitch.accidental().offset());
    let octave_plus_one = (upper_midi - 1 - natural).div_euclid(12);
    let octave = i16::try_from(octave_plus_one - 1).ok()?;
    Some(SpelledNote {
        letter: pitch.letter(),
        accidental: pitch.accidental(),
        octave,
    })
}

fn shift_octave(note: SpelledNote, delta: i16) -> SpelledNote {
    SpelledNote {
        letter: note.letter(),
        accidental: note.accidental(),
        octave: note.octave().saturating_add(delta),
    }
}

fn rotate_to_bass(base_notes: &[SpelledNote], bass_index: usize) -> Vec<SpelledNote> {
    let bass_midi = base_notes[bass_index].midi();
    let mut rotated = base_notes.to_vec();
    for note in &mut rotated[..bass_index] {
        while note.midi() <= bass_midi {
            *note = shift_octave(*note, 1);
        }
    }
    sort_spelled(&mut rotated);
    rotated
}

fn sort_spelled(notes: &mut [SpelledNote]) {
    notes.sort_by_key(|note| {
        (
            note.midi(),
            note.letter().index(),
            note.accidental().offset(),
            note.octave(),
        )
    });
}

fn build_layout(spec: &ChordSpec, recipe: &Recipe) -> Result<Vec<SpelledNote>, Vec<ChordConflict>> {
    let voice_count = recipe.tones.len();
    let mut base_notes = Vec::with_capacity(voice_count);
    for tone in &recipe.tones {
        let Some(note) = spell_tone(spec.root, spec.octave, *tone) else {
            return Err(vec![ChordConflict::new(
                ConflictCode::UnspellablePitch,
                "The written spelling cannot be represented at this octave.",
            )]);
        };
        base_notes.push(note);
    }
    let mut conflicts = Vec::new();
    if usize::from(spec.inversion) >= voice_count {
        conflicts.push(ChordConflict::new(
            ConflictCode::InversionOutOfRange,
            format!(
                "Inversion {} is out of range for a chord with {voice_count} chord tones; valid inversions are 0 to {}.",
                spec.inversion,
                voice_count - 1
            ),
        ));
    }
    if spec.bass.is_some() && spec.inversion != 0 {
        conflicts.push(ChordConflict::new(
            ConflictCode::ExplicitBassWithInversion,
            "An explicit slash bass chooses the lowest note; set inversion to 0 or clear the slash bass.",
        ));
    }
    if let Some(bass) = spec.bass
        && bass.pitch_class() == spec.root.pitch_class()
    {
        conflicts.push(ChordConflict::new(
            ConflictCode::RootSlashBass,
            format!(
                "Slash bass {} is already the root; remove the slash bass for root position.",
                bass.name()
            ),
        ));
    }

    if let Voicing::Manual(manual) = &spec.voicing {
        validate_manual_for_recipe(spec, recipe, manual, &base_notes, &mut conflicts);
        if !conflicts.is_empty() {
            return Err(conflicts);
        }
        let mut notes = manual.notes().to_vec();
        sort_spelled(&mut notes);
        return Ok(notes);
    }
    if !conflicts.is_empty() {
        return Err(conflicts);
    }

    let mut notes = if let Some(bass) = spec.bass {
        let bass_pc = bass.pitch_class().semitone();
        if let Some(index) = base_notes
            .iter()
            .position(|note| note.spelled_pitch_class().pitch_class().semitone() == bass_pc)
        {
            let target_midi = base_notes[index].midi();
            let Some(bass_note) = spelled_pitch_at_midi(bass, target_midi) else {
                return Err(vec![ChordConflict::new(
                    ConflictCode::UnspellablePitch,
                    "The explicit slash bass cannot be spelled at this pitch.",
                )]);
            };
            let mut rotated = rotate_to_bass(&base_notes, index);
            rotated[0] = bass_note;
            rotated
        } else {
            let Some(bass_note) = place_bass_below(bass, base_notes[0].midi()) else {
                return Err(vec![ChordConflict::new(
                    ConflictCode::UnspellablePitch,
                    "The explicit slash bass cannot be placed below the chord.",
                )]);
            };
            let mut with_bass = base_notes.clone();
            with_bass.push(bass_note);
            sort_spelled(&mut with_bass);
            with_bass
        }
    } else {
        let inversion = usize::from(spec.inversion);
        rotate_to_bass(&base_notes, inversion)
    };

    match &spec.voicing {
        Voicing::Close => {}
        Voicing::Open => {
            for (index, note) in notes.iter_mut().enumerate() {
                if index % 2 == 1 {
                    *note = shift_octave(*note, 1);
                }
            }
            sort_spelled(&mut notes);
        }
        Voicing::Spread => {
            for note in notes.iter_mut().skip(1) {
                *note = shift_octave(*note, 1);
            }
            sort_spelled(&mut notes);
        }
        Voicing::Manual(_) => {}
    }
    Ok(notes)
}

fn validate_manual_for_recipe(
    spec: &ChordSpec,
    recipe: &Recipe,
    manual: &ManualVoicing,
    base_notes: &[SpelledNote],
    conflicts: &mut Vec<ChordConflict>,
) {
    let notes = manual.notes();
    if notes.is_empty() {
        conflicts.push(ChordConflict::new(
            ConflictCode::ManualEmpty,
            "Manual voicing is empty; add at least one note.",
        ));
        return;
    }
    let mut seen: BTreeMap<u8, Vec<SpelledNote>> = BTreeMap::new();
    let mut manual_set = PitchClassSet::empty();
    for note in notes {
        let Some(midi) = note.checked_midi() else {
            conflicts.push(ChordConflict::new(
                ConflictCode::ManualInvalidPitch,
                format!(
                    "Note {} is outside MIDI 0..=127; choose a valid octave.",
                    note.display_name()
                ),
            ));
            continue;
        };
        seen.entry(midi).or_default().push(*note);
        manual_set.insert(PitchClass::from_midi(midi));
    }
    for (midi, duplicates) in &seen {
        if duplicates.len() > 1 {
            conflicts.push(ChordConflict::new(
                ConflictCode::ManualDuplicatePitch,
                format!(
                    "Pitch {midi} appears more than once in the manual voicing; keep one note."
                ),
            ));
        }
    }
    let mut expected_spelling: BTreeMap<u8, String> = BTreeMap::new();
    for note in base_notes {
        expected_spelling.insert(
            note.spelled_pitch_class().pitch_class().semitone(),
            note.spelled_pitch_class().name(),
        );
    }
    let missing = recipe
        .pitch_classes
        .iter()
        .filter(|pitch| !manual_set.contains(*pitch))
        .map(|pitch| {
            expected_spelling
                .get(&pitch.semitone())
                .cloned()
                .unwrap_or_else(|| pitch_class_label(pitch.semitone()))
        })
        .collect::<Vec<_>>();
    if !missing.is_empty() {
        conflicts.push(ChordConflict::new(
            ConflictCode::ManualMissingTone,
            format!(
                "Manual voicing for {} {} is missing {}; add the missing note or adjust the recipe.",
                spec.root.name(),
                spec.quality.label(),
                missing.join(", ")
            ),
        ));
    }
    let allowed_non_chord_bass = spec
        .bass
        .map(|bass| bass.pitch_class())
        .filter(|pitch| !recipe.pitch_classes.contains(*pitch));
    let mut extra_names = Vec::new();
    for note in notes {
        if let Some(midi) = note.checked_midi() {
            let pc = PitchClass::from_midi(midi);
            if !recipe.pitch_classes.contains(pc) && allowed_non_chord_bass != Some(pc) {
                let name = note.spelled_pitch_class().name();
                if !extra_names.contains(&name) {
                    extra_names.push(name);
                }
            }
        }
    }
    if !extra_names.is_empty() {
        conflicts.push(ChordConflict::new(
            ConflictCode::ManualExtraTone,
            format!(
                "Manual voicing for {} {} contains {}, which is not a chord tone; remove it or edit the recipe.",
                spec.root.name(),
                spec.quality.label(),
                extra_names.join(", ")
            ),
        ));
    }
    let lowest = notes
        .iter()
        .filter_map(|note| note.checked_midi().map(|midi| (midi, *note)))
        .min_by_key(|&(midi, note)| (midi, note.letter().index(), note.accidental().offset()));
    if let Some((_, lowest)) = lowest
        && !conflicts
            .iter()
            .any(|conflict| conflict.code == ConflictCode::InversionOutOfRange)
        && !conflicts
            .iter()
            .any(|conflict| conflict.code == ConflictCode::ExplicitBassWithInversion)
        && let Some(expected_pc) = expected_bass_pitch_class(spec, base_notes)
    {
        let actual_pc = lowest.spelled_pitch_class().pitch_class();
        if actual_pc != expected_pc {
            let expected_name = expected_spelling
                .get(&expected_pc.semitone())
                .cloned()
                .unwrap_or_else(|| pitch_class_label(expected_pc.semitone()));
            let requirement = if let Some(bass) = spec.bass {
                format!("slash bass {}", bass.name())
            } else if spec.inversion == 0 {
                "root position".to_owned()
            } else {
                format!("inversion {}", spec.inversion)
            };
            conflicts.push(ChordConflict::new(
                ConflictCode::ManualBassMismatch,
                format!(
                    "Manual voicing puts {} in the bass but {requirement} requires {expected_name}; reorder the voicing or change the inversion/slash bass.",
                    lowest.spelled_pitch_class().name()
                ),
            ));
        }
    }
}

fn expected_bass_pitch_class(spec: &ChordSpec, base_notes: &[SpelledNote]) -> Option<PitchClass> {
    if let Some(bass) = spec.bass {
        return Some(bass.pitch_class());
    }
    let index = usize::from(spec.inversion);
    base_notes
        .get(index)
        .map(|note| note.spelled_pitch_class().pitch_class())
}

fn natural_extension_number(spec: &ChordSpec, recipe: &Recipe) -> Option<u8> {
    let extension = spec.extension?;
    let degrees = extension.degrees();
    degrees.iter().rev().find_map(|&degree| {
        let natural = recipe
            .tones
            .iter()
            .any(|tone| tone.degree == degree && tone.accidental == Accidental::Natural);
        natural.then_some(degree.number())
    })
}

fn is_six_nine(spec: &ChordSpec) -> bool {
    matches!(
        spec.quality,
        ChordQuality::MajorSixth | ChordQuality::MinorSixth
    ) && spec.additions.len() == 1
        && spec.additions.contains(&AddedTone::Add9)
}

fn quality_suffix(spec: &ChordSpec, recipe: &Recipe) -> String {
    let natural_ext = natural_extension_number(spec, recipe);
    let six_nine = is_six_nine(spec);
    match spec.quality {
        ChordQuality::Major => {
            if let Some(number) = natural_ext {
                format!("maj{number}")
            } else if spec.extension.is_some() {
                "maj7".to_owned()
            } else {
                String::new()
            }
        }
        ChordQuality::Minor => {
            if let Some(number) = natural_ext {
                format!("m{number}")
            } else if spec.extension.is_some() {
                "m7".to_owned()
            } else {
                "m".to_owned()
            }
        }
        ChordQuality::Diminished => "dim".to_owned(),
        ChordQuality::Augmented => "aug".to_owned(),
        ChordQuality::Sus2 => "sus2".to_owned(),
        ChordQuality::Sus4 => "sus4".to_owned(),
        ChordQuality::Power => "5".to_owned(),
        ChordQuality::MajorSixth => {
            if six_nine {
                "6/9".to_owned()
            } else {
                "6".to_owned()
            }
        }
        ChordQuality::MinorSixth => {
            if six_nine {
                "m6/9".to_owned()
            } else {
                "m6".to_owned()
            }
        }
        ChordQuality::DominantSeventh => {
            natural_ext.map_or_else(|| "7".to_owned(), |n| n.to_string())
        }
        ChordQuality::MajorSeventh => {
            natural_ext.map_or_else(|| "maj7".to_owned(), |n| format!("maj{n}"))
        }
        ChordQuality::MinorSeventh => {
            natural_ext.map_or_else(|| "m7".to_owned(), |n| format!("m{n}"))
        }
        ChordQuality::MinorMajorSeventh => {
            natural_ext.map_or_else(|| "m(maj7)".to_owned(), |n| format!("m(maj{n})"))
        }
        ChordQuality::HalfDiminishedSeventh => {
            natural_ext.map_or_else(|| "m7♭5".to_owned(), |n| format!("m{n}♭5"))
        }
        ChordQuality::DiminishedSeventh => {
            natural_ext.map_or_else(|| "dim7".to_owned(), |n| format!("dim{n}"))
        }
    }
}

fn symbol_suffix(spec: &ChordSpec, recipe: &Recipe, parenthesize_additions: bool) -> String {
    let mut suffix = quality_suffix(spec, recipe);
    for alteration in &spec.alterations {
        suffix.push_str(alteration.label());
    }
    let skip_add9 = is_six_nine(spec);
    let additions = spec
        .additions
        .iter()
        .filter(|addition| !(skip_add9 && **addition == AddedTone::Add9))
        .map(|addition| addition.label().to_owned())
        .collect::<Vec<_>>();
    if !additions.is_empty() {
        if parenthesize_additions {
            suffix.push('(');
            suffix.push_str(&additions.join(","));
            suffix.push(')');
        } else {
            for addition in additions {
                suffix.push_str(&addition);
            }
        }
    }
    if !spec.omissions.is_empty() {
        let omitted = spec
            .omissions
            .iter()
            .filter(|degree| **degree != Degree::Root)
            .map(|degree| format!("no{}", degree.number()))
            .collect::<Vec<_>>()
            .join(",");
        if !omitted.is_empty() {
            suffix.push('(');
            suffix.push_str(&omitted);
            suffix.push(')');
        }
    }
    suffix
}

fn render_symbol_with_root(
    spec: &ChordSpec,
    recipe: &Recipe,
    root: Root,
    bass: SpelledPitchClass,
    parenthesize_additions: bool,
) -> String {
    let mut symbol = format!(
        "{}{}",
        root.name(),
        symbol_suffix(spec, recipe, parenthesize_additions)
    );
    if bass.pitch_class() != root.pitch_class() {
        symbol.push('/');
        symbol.push_str(&bass.name());
    }
    symbol
}

fn ascii_symbol(symbol: &str) -> String {
    symbol
        .replace('𝄫', "bb")
        .replace('𝄪', "##")
        .replace('♭', "b")
        .replace('♯', "#")
}

fn quality_words(spec: &ChordSpec, recipe: &Recipe) -> String {
    let natural_ext = natural_extension_number(spec, recipe);
    if is_six_nine(spec) {
        return match spec.quality {
            ChordQuality::MinorSixth => "minor 6/9".to_owned(),
            _ => "major 6/9".to_owned(),
        };
    }
    match spec.quality {
        ChordQuality::Major => {
            if let Some(number) = natural_ext {
                format!("major {number}")
            } else if spec.extension.is_some() {
                "major 7".to_owned()
            } else {
                "major".to_owned()
            }
        }
        ChordQuality::Minor => {
            if let Some(number) = natural_ext {
                format!("minor {number}")
            } else if spec.extension.is_some() {
                "minor 7".to_owned()
            } else {
                "minor".to_owned()
            }
        }
        ChordQuality::DominantSeventh => natural_ext.map_or_else(
            || "dominant 7".to_owned(),
            |number| format!("dominant {number}"),
        ),
        ChordQuality::MajorSeventh => {
            natural_ext.map_or_else(|| "major 7".to_owned(), |number| format!("major {number}"))
        }
        ChordQuality::MinorSeventh => {
            natural_ext.map_or_else(|| "minor 7".to_owned(), |number| format!("minor {number}"))
        }
        ChordQuality::MinorMajorSeventh => natural_ext.map_or_else(
            || "minor-major 7".to_owned(),
            |number| format!("minor-major {number}"),
        ),
        ChordQuality::HalfDiminishedSeventh => natural_ext.map_or_else(
            || "half-diminished 7".to_owned(),
            |number| format!("half-diminished {number}"),
        ),
        ChordQuality::DiminishedSeventh => natural_ext.map_or_else(
            || "diminished 7".to_owned(),
            |number| format!("diminished {number}"),
        ),
        ChordQuality::Diminished => "diminished".to_owned(),
        ChordQuality::Augmented => "augmented".to_owned(),
        ChordQuality::Sus2 => "sus2".to_owned(),
        ChordQuality::Sus4 => "sus4".to_owned(),
        ChordQuality::Power => "power".to_owned(),
        ChordQuality::MajorSixth => "major 6".to_owned(),
        ChordQuality::MinorSixth => "minor 6".to_owned(),
    }
}

fn readable_name(
    spec: &ChordSpec,
    recipe: &Recipe,
    root: Root,
    bass: SpelledPitchClass,
    ascii: bool,
) -> String {
    let mut text = format!(
        "{} {}",
        if ascii {
            root.ascii_name()
        } else {
            root.name()
        },
        quality_words(spec, recipe)
    );
    for alteration in &spec.alterations {
        text.push(' ');
        text.push_str(&alteration.words());
    }
    let skip_add9 = is_six_nine(spec);
    for addition in &spec.additions {
        if skip_add9 && *addition == AddedTone::Add9 {
            continue;
        }
        text.push_str(match addition {
            AddedTone::Add9 => " add 9",
            AddedTone::Add11 => " add 11",
            AddedTone::Add13 => " add 13",
        });
    }
    for degree in &spec.omissions {
        if *degree == Degree::Root {
            continue;
        }
        text.push_str(&format!(" omit {}", degree.number()));
    }
    if bass.pitch_class() != root.pitch_class() {
        text.push_str(&format!(
            "/{}",
            if ascii {
                bass.ascii_name()
            } else {
                bass.name()
            }
        ));
    }
    text
}

fn alternate_quality_suffix(spec: &ChordSpec) -> Option<&'static str> {
    if spec.extension.is_some()
        || !spec.additions.is_empty()
        || !spec.alterations.is_empty()
        || !spec.omissions.is_empty()
    {
        return None;
    }
    match spec.quality {
        ChordQuality::Major => Some("maj"),
        ChordQuality::Minor => Some("min"),
        ChordQuality::Diminished => Some("°"),
        ChordQuality::Augmented => Some("+"),
        ChordQuality::Sus4 => Some("sus"),
        ChordQuality::DominantSeventh => Some("dom7"),
        ChordQuality::MinorSeventh => Some("min7"),
        ChordQuality::MinorMajorSeventh => Some("mM7"),
        ChordQuality::HalfDiminishedSeventh => Some("ø7"),
        ChordQuality::DiminishedSeventh => Some("°7"),
        ChordQuality::MajorSixth => Some("maj6"),
        ChordQuality::MinorSixth => Some("min6"),
        ChordQuality::MajorSeventh | ChordQuality::Sus2 | ChordQuality::Power => None,
    }
}

fn build_names(
    spec: &ChordSpec,
    recipe: &Recipe,
    bass: SpelledPitchClass,
) -> (String, Vec<String>) {
    let symbol = render_symbol_with_root(spec, recipe, spec.root, bass, false);
    let mut aliases = Vec::new();
    let push = |candidate: String, aliases: &mut Vec<String>| {
        if !candidate.is_empty() && candidate != symbol && !aliases.contains(&candidate) {
            aliases.push(candidate);
        }
    };
    push(ascii_symbol(&symbol), &mut aliases);
    push(
        readable_name(spec, recipe, spec.root, bass, false),
        &mut aliases,
    );
    push(
        readable_name(spec, recipe, spec.root, bass, true),
        &mut aliases,
    );
    if let Some(alternate) = alternate_quality_suffix(spec) {
        let slash = if bass.pitch_class() != spec.root.pitch_class() {
            format!("/{}", bass.name())
        } else {
            String::new()
        };
        let alt_unicode = format!("{}{}{}", spec.root.name(), alternate, slash);
        let alt_ascii = ascii_symbol(&alt_unicode);
        push(alt_unicode, &mut aliases);
        push(alt_ascii, &mut aliases);
    }
    if spec.extension.is_none()
        && !spec.additions.is_empty()
        && spec.alterations.is_empty()
        && spec.omissions.is_empty()
        && !is_six_nine(spec)
    {
        let parenthesized = render_symbol_with_root(spec, recipe, spec.root, bass, true);
        push(parenthesized, &mut aliases);
    }
    if let Some(enharmonic) = spec.root.enharmonic() {
        push(
            render_symbol_with_root(spec, recipe, enharmonic, bass, false),
            &mut aliases,
        );
        let enh_symbol = render_symbol_with_root(spec, recipe, enharmonic, bass, false);
        push(ascii_symbol(&enh_symbol), &mut aliases);
        push(
            readable_name(spec, recipe, enharmonic, bass, false),
            &mut aliases,
        );
        push(
            readable_name(spec, recipe, enharmonic, bass, true),
            &mut aliases,
        );
    }
    (symbol, aliases)
}

fn invalid_resolution(
    recipe_id: RecipeId,
    description: String,
    conflicts: Vec<ChordConflict>,
) -> ChordResolution {
    ChordResolution {
        recipe_id,
        name: None,
        description,
        aliases: Vec::new(),
        spelled_notes: Vec::new(),
        pitch_classes: PitchClassSet::empty(),
        intervals: Vec::new(),
        bass: None,
        pitches: Vec::new(),
        validation: ValidationResult::Invalid(conflicts),
        suggestion: None,
        custom: false,
    }
}

fn find_octave_suggestion(
    spec: &ChordSpec,
    recipe: &Recipe,
    notes: &[SpelledNote],
) -> Option<OctaveAdjustment> {
    if matches!(spec.voicing, Voicing::Manual(_)) {
        return None;
    }
    let min_midi = notes.first()?.midi();
    let max_midi = notes.last()?.midi();
    let low = -min_midi;
    let d_min = low.div_euclid(12) + i32::from(low.rem_euclid(12) != 0);
    let d_max = (127 - max_midi).div_euclid(12);
    if d_min > d_max {
        return None;
    }
    let mut shifts: Vec<i32> = (d_min..=d_max).collect();
    shifts.sort_by_key(|shift| (shift.abs(), *shift));
    let original = i32::from(spec.octave);
    for shift in shifts {
        let Ok(candidate_octave) = i8::try_from(original + shift) else {
            continue;
        };
        let mut trial = spec.clone();
        trial.octave = candidate_octave;
        let Ok(trial_notes) = build_layout(&trial, recipe) else {
            continue;
        };
        let Some(pitches) = trial_notes
            .iter()
            .map(|note| note.checked_midi())
            .collect::<Option<Vec<u8>>>()
        else {
            continue;
        };
        return Some(OctaveAdjustment {
            root_octave: candidate_octave,
            spelled_notes: trial_notes,
            pitches,
        });
    }
    None
}

/// Resolve a typed chord recipe into its shared musical result.
pub fn resolve(spec: &ChordSpec) -> ChordResolution {
    let recipe_id = RecipeId::builtin(spec);
    let fallback_description = format!("{} {}", spec.root.name(), spec.quality.label());
    let recipe = match build_recipe(spec) {
        Ok(recipe) => recipe,
        Err(conflicts) => return invalid_resolution(recipe_id, fallback_description, conflicts),
    };
    let notes = match build_layout(spec, &recipe) {
        Ok(notes) => notes,
        Err(conflicts) => return invalid_resolution(recipe_id, fallback_description, conflicts),
    };
    let bass_note = notes.first().copied();
    let Some(bass_pitch) = bass_note.map(SpelledNote::spelled_pitch_class) else {
        return invalid_resolution(
            recipe_id,
            fallback_description,
            vec![ChordConflict::new(
                ConflictCode::ManualEmpty,
                "The voicing produced no notes; add at least one note.",
            )],
        );
    };
    let (name, aliases) = build_names(spec, &recipe, bass_pitch);
    let out_of_range = notes
        .iter()
        .find(|note| note.checked_midi().is_none())
        .copied();
    if let Some(offending) = out_of_range {
        let low = notes.first().map_or(0, |note| note.midi());
        let high = notes.last().map_or(0, |note| note.midi());
        let suggestion = if matches!(spec.voicing, Voicing::Manual(_)) {
            None
        } else {
            find_octave_suggestion(spec, &recipe, &notes)
        };
        let mut message = format!(
            "Voicing reaches MIDI {low}..={high} (for example {} at MIDI {}), outside 0..=127; no pitches were clipped or wrapped.",
            offending.display_name(),
            offending.midi()
        );
        if let Some(adjustment) = &suggestion {
            let names = adjustment
                .spelled_notes
                .iter()
                .map(|note| note.display_name())
                .collect::<Vec<_>>()
                .join(" ");
            message.push_str(&format!(
                " Use root octave {} instead ({names}).",
                adjustment.root_octave
            ));
        } else {
            message.push_str(" Adjust the octave edits so every note fits 0..=127.");
        }
        return ChordResolution {
            recipe_id,
            name: Some(name.clone()),
            description: name,
            aliases,
            spelled_notes: Vec::new(),
            pitch_classes: PitchClassSet::empty(),
            intervals: Vec::new(),
            bass: None,
            pitches: Vec::new(),
            validation: ValidationResult::Invalid(vec![ChordConflict::new(
                ConflictCode::VoicingOutOfRange,
                message,
            )]),
            suggestion,
            custom: false,
        };
    }
    let pitches: Vec<u8> = notes
        .iter()
        .filter_map(|note| note.checked_midi())
        .collect();
    let intervals = recipe
        .tones
        .iter()
        .map(|tone| Interval::from_degree(tone.degree, tone.accidental))
        .collect();
    let pitch_classes = PitchClassSet::from_midi(pitches.iter().copied());
    ChordResolution {
        recipe_id,
        name: Some(name.clone()),
        description: name,
        aliases,
        spelled_notes: notes,
        pitch_classes,
        intervals,
        bass: bass_note,
        pitches,
        validation: ValidationResult::Valid,
        suggestion: None,
        custom: false,
    }
}

/// Resolve an arbitrary manual voicing without requiring a named recipe.
pub fn resolve_manual(voicing: &ManualVoicing) -> ChordResolution {
    let mut original = voicing.notes().to_vec();
    sort_spelled(&mut original);
    let notes = original.as_slice();
    let pitches_for_id: Vec<u8> = notes
        .iter()
        .filter_map(|note| note.checked_midi())
        .collect();
    let recipe_id = RecipeId::custom(&pitches_for_id);
    if notes.is_empty() {
        let description = "Custom voicing: empty".to_owned();
        return ChordResolution {
            recipe_id,
            name: None,
            description,
            aliases: Vec::new(),
            spelled_notes: Vec::new(),
            pitch_classes: PitchClassSet::empty(),
            intervals: Vec::new(),
            bass: None,
            pitches: Vec::new(),
            validation: ValidationResult::Invalid(vec![ChordConflict::new(
                ConflictCode::ManualEmpty,
                "Custom voicing is empty; add at least one note.",
            )]),
            suggestion: None,
            custom: true,
        };
    }
    let mut conflicts = Vec::new();
    let mut seen: BTreeMap<u8, usize> = BTreeMap::new();
    for note in notes {
        let Some(midi) = note.checked_midi() else {
            conflicts.push(ChordConflict::new(
                ConflictCode::ManualInvalidPitch,
                format!(
                    "Note {} is outside MIDI 0..=127; choose a valid octave.",
                    note.display_name()
                ),
            ));
            continue;
        };
        *seen.entry(midi).or_insert(0) += 1;
    }
    for (midi, count) in seen {
        if count > 1 {
            conflicts.push(ChordConflict::new(
                ConflictCode::ManualDuplicatePitch,
                format!(
                    "Pitch {midi} appears {count} times in the custom voicing; keep one note or move the copy an octave."
                ),
            ));
        }
    }
    let description = format!(
        "Custom voicing: {}",
        notes
            .iter()
            .map(|note| note.display_name())
            .collect::<Vec<_>>()
            .join(" ")
    );
    let ascii_description = format!(
        "Custom voicing: {}",
        notes
            .iter()
            .map(|note| note.ascii_name())
            .collect::<Vec<_>>()
            .join(" ")
    );
    if !conflicts.is_empty() {
        return ChordResolution {
            recipe_id,
            name: None,
            description,
            aliases: vec![ascii_description],
            spelled_notes: Vec::new(),
            pitch_classes: PitchClassSet::empty(),
            intervals: Vec::new(),
            bass: None,
            pitches: Vec::new(),
            validation: ValidationResult::Invalid(conflicts),
            suggestion: None,
            custom: true,
        };
    }
    let mut sorted = notes.to_vec();
    sort_spelled(&mut sorted);
    let pitches: Vec<u8> = sorted
        .iter()
        .filter_map(|note| note.checked_midi())
        .collect();
    let pitch_classes = PitchClassSet::from_midi(pitches.iter().copied());
    let bass = sorted[0];
    let intervals = sorted
        .iter()
        .map(|note| Interval::between(bass, *note))
        .collect();
    let mut aliases = vec![ascii_description];
    let note_names = sorted
        .iter()
        .map(|note| note.display_name())
        .collect::<Vec<_>>()
        .join(" ");
    aliases.push(note_names);
    ChordResolution {
        recipe_id,
        name: None,
        description,
        aliases,
        spelled_notes: sorted,
        pitch_classes,
        intervals,
        bass: Some(bass),
        pitches,
        validation: ValidationResult::Valid,
        suggestion: None,
        custom: true,
    }
}

// ---------------------------------------------------------------------------
// Bounded catalog and search
// ---------------------------------------------------------------------------

/// Upper bound on built-in catalog entries (17 root spellings × templates).
pub const MAX_CATALOG_ENTRIES: usize = 2048;

#[derive(Clone, Copy)]
struct Template {
    quality: ChordQuality,
    extension: Option<ChordExtension>,
    additions: &'static [AddedTone],
    alterations: &'static [Alteration],
    omissions: &'static [Degree],
}

const TEMPLATES: &[Template] = &[
    Template {
        quality: ChordQuality::Major,
        extension: None,
        additions: &[],
        alterations: &[],
        omissions: &[],
    },
    Template {
        quality: ChordQuality::Minor,
        extension: None,
        additions: &[],
        alterations: &[],
        omissions: &[],
    },
    Template {
        quality: ChordQuality::Diminished,
        extension: None,
        additions: &[],
        alterations: &[],
        omissions: &[],
    },
    Template {
        quality: ChordQuality::Augmented,
        extension: None,
        additions: &[],
        alterations: &[],
        omissions: &[],
    },
    Template {
        quality: ChordQuality::Sus2,
        extension: None,
        additions: &[],
        alterations: &[],
        omissions: &[],
    },
    Template {
        quality: ChordQuality::Sus4,
        extension: None,
        additions: &[],
        alterations: &[],
        omissions: &[],
    },
    Template {
        quality: ChordQuality::Power,
        extension: None,
        additions: &[],
        alterations: &[],
        omissions: &[],
    },
    Template {
        quality: ChordQuality::MajorSixth,
        extension: None,
        additions: &[],
        alterations: &[],
        omissions: &[],
    },
    Template {
        quality: ChordQuality::MajorSixth,
        extension: None,
        additions: &[AddedTone::Add9],
        alterations: &[],
        omissions: &[],
    },
    Template {
        quality: ChordQuality::MinorSixth,
        extension: None,
        additions: &[],
        alterations: &[],
        omissions: &[],
    },
    Template {
        quality: ChordQuality::MinorSixth,
        extension: None,
        additions: &[AddedTone::Add9],
        alterations: &[],
        omissions: &[],
    },
    Template {
        quality: ChordQuality::DominantSeventh,
        extension: None,
        additions: &[],
        alterations: &[],
        omissions: &[],
    },
    Template {
        quality: ChordQuality::MajorSeventh,
        extension: None,
        additions: &[],
        alterations: &[],
        omissions: &[],
    },
    Template {
        quality: ChordQuality::MinorSeventh,
        extension: None,
        additions: &[],
        alterations: &[],
        omissions: &[],
    },
    Template {
        quality: ChordQuality::MinorMajorSeventh,
        extension: None,
        additions: &[],
        alterations: &[],
        omissions: &[],
    },
    Template {
        quality: ChordQuality::HalfDiminishedSeventh,
        extension: None,
        additions: &[],
        alterations: &[],
        omissions: &[],
    },
    Template {
        quality: ChordQuality::DiminishedSeventh,
        extension: None,
        additions: &[],
        alterations: &[],
        omissions: &[],
    },
    Template {
        quality: ChordQuality::DominantSeventh,
        extension: Some(ChordExtension::Ninth),
        additions: &[],
        alterations: &[],
        omissions: &[],
    },
    Template {
        quality: ChordQuality::DominantSeventh,
        extension: Some(ChordExtension::Eleventh),
        additions: &[],
        alterations: &[],
        omissions: &[],
    },
    Template {
        quality: ChordQuality::DominantSeventh,
        extension: Some(ChordExtension::Thirteenth),
        additions: &[],
        alterations: &[],
        omissions: &[],
    },
    Template {
        quality: ChordQuality::MajorSeventh,
        extension: Some(ChordExtension::Ninth),
        additions: &[],
        alterations: &[],
        omissions: &[],
    },
    Template {
        quality: ChordQuality::MajorSeventh,
        extension: Some(ChordExtension::Eleventh),
        additions: &[],
        alterations: &[],
        omissions: &[],
    },
    Template {
        quality: ChordQuality::MajorSeventh,
        extension: Some(ChordExtension::Thirteenth),
        additions: &[],
        alterations: &[],
        omissions: &[],
    },
    Template {
        quality: ChordQuality::MinorSeventh,
        extension: Some(ChordExtension::Ninth),
        additions: &[],
        alterations: &[],
        omissions: &[],
    },
    Template {
        quality: ChordQuality::MinorSeventh,
        extension: Some(ChordExtension::Eleventh),
        additions: &[],
        alterations: &[],
        omissions: &[],
    },
    Template {
        quality: ChordQuality::MinorSeventh,
        extension: Some(ChordExtension::Thirteenth),
        additions: &[],
        alterations: &[],
        omissions: &[],
    },
    Template {
        quality: ChordQuality::MinorMajorSeventh,
        extension: Some(ChordExtension::Ninth),
        additions: &[],
        alterations: &[],
        omissions: &[],
    },
    Template {
        quality: ChordQuality::Major,
        extension: None,
        additions: &[AddedTone::Add9],
        alterations: &[],
        omissions: &[],
    },
    Template {
        quality: ChordQuality::Major,
        extension: None,
        additions: &[AddedTone::Add11],
        alterations: &[],
        omissions: &[],
    },
    Template {
        quality: ChordQuality::Major,
        extension: None,
        additions: &[AddedTone::Add13],
        alterations: &[],
        omissions: &[],
    },
    Template {
        quality: ChordQuality::Minor,
        extension: None,
        additions: &[AddedTone::Add9],
        alterations: &[],
        omissions: &[],
    },
    Template {
        quality: ChordQuality::DominantSeventh,
        extension: None,
        additions: &[],
        alterations: &[Alteration::Flat9],
        omissions: &[],
    },
    Template {
        quality: ChordQuality::DominantSeventh,
        extension: None,
        additions: &[],
        alterations: &[Alteration::Sharp9],
        omissions: &[],
    },
    Template {
        quality: ChordQuality::DominantSeventh,
        extension: None,
        additions: &[],
        alterations: &[Alteration::Flat5],
        omissions: &[],
    },
    Template {
        quality: ChordQuality::DominantSeventh,
        extension: None,
        additions: &[],
        alterations: &[Alteration::Sharp5],
        omissions: &[],
    },
    Template {
        quality: ChordQuality::DominantSeventh,
        extension: None,
        additions: &[],
        alterations: &[Alteration::Sharp11],
        omissions: &[],
    },
    Template {
        quality: ChordQuality::DominantSeventh,
        extension: None,
        additions: &[],
        alterations: &[Alteration::Flat13],
        omissions: &[],
    },
    Template {
        quality: ChordQuality::DominantSeventh,
        extension: None,
        additions: &[],
        alterations: &[Alteration::Flat9, Alteration::Sharp11],
        omissions: &[],
    },
    Template {
        quality: ChordQuality::DominantSeventh,
        extension: None,
        additions: &[],
        alterations: &[Alteration::Sharp9, Alteration::Flat13],
        omissions: &[],
    },
    Template {
        quality: ChordQuality::MajorSeventh,
        extension: None,
        additions: &[],
        alterations: &[Alteration::Sharp11],
        omissions: &[],
    },
    Template {
        quality: ChordQuality::MajorSeventh,
        extension: None,
        additions: &[],
        alterations: &[Alteration::Sharp5],
        omissions: &[],
    },
    Template {
        quality: ChordQuality::MinorSeventh,
        extension: None,
        additions: &[],
        alterations: &[Alteration::Sharp5],
        omissions: &[],
    },
    Template {
        quality: ChordQuality::DominantSeventh,
        extension: Some(ChordExtension::Ninth),
        additions: &[],
        alterations: &[],
        omissions: &[Degree::Fifth],
    },
    Template {
        quality: ChordQuality::DominantSeventh,
        extension: Some(ChordExtension::Thirteenth),
        additions: &[],
        alterations: &[],
        omissions: &[Degree::Eleventh],
    },
    Template {
        quality: ChordQuality::DominantSeventh,
        extension: Some(ChordExtension::Thirteenth),
        additions: &[],
        alterations: &[Alteration::Flat9],
        omissions: &[Degree::Eleventh],
    },
];

/// One catalog entry with its typed spec, stable ID, searchable names and
/// precomputed pitch-class set.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CatalogEntry {
    pub spec: ChordSpec,
    pub recipe_id: RecipeId,
    pub name: String,
    pub aliases: Vec<String>,
    pub pitch_classes: PitchClassSet,
    search_keys: Vec<String>,
    normalized_name: String,
}

impl CatalogEntry {
    fn matches(&self, normalized_query: &str) -> bool {
        self.search_keys
            .iter()
            .any(|key| key.contains(normalized_query))
    }

    fn exact_match(&self, normalized_query: &str) -> bool {
        self.search_keys.iter().any(|key| key == normalized_query)
    }

    fn primary_match(&self, normalized_query: &str) -> bool {
        self.normalized_name == normalized_query
    }
}

/// Deterministic search hit used by analysis helpers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Recognition {
    pub recipe_id: RecipeId,
    pub name: String,
    pub root: Root,
    pub quality: ChordQuality,
    pub extension: Option<ChordExtension>,
}

/// Bounded searchable catalog. Built once; search and lookup never rebuild it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChordCatalog {
    entries: Vec<CatalogEntry>,
}

impl Default for ChordCatalog {
    fn default() -> Self {
        Self::builtin()
    }
}

impl ChordCatalog {
    /// Build the bounded built-in catalog (17 root spellings × recipe templates).
    /// Build it once and retain it; search, lookup, recognition and resolve
    /// never rebuild the catalog or enumerate subsets.
    pub fn builtin() -> Self {
        let mut entries = Vec::with_capacity(Root::ALL_SPELLED.len() * TEMPLATES.len());
        for root in Root::ALL_SPELLED {
            for template in TEMPLATES {
                let mut spec = ChordSpec::new(root, template.quality);
                spec.extension = template.extension;
                spec.additions = template.additions.iter().copied().collect();
                spec.alterations = template.alterations.iter().copied().collect();
                spec.omissions = template.omissions.iter().copied().collect();
                let resolution = resolve(&spec);
                let name = resolution
                    .name
                    .clone()
                    .unwrap_or_else(|| resolution.description.clone());
                let mut search_keys = Vec::new();
                let push_key = |text: &str, keys: &mut Vec<String>| {
                    let key = normalize_search(text);
                    if !key.is_empty() && !keys.contains(&key) {
                        keys.push(key);
                    }
                };
                push_key(&name, &mut search_keys);
                for alias in &resolution.aliases {
                    push_key(alias, &mut search_keys);
                }
                let normalized_name = normalize_search(&name);
                entries.push(CatalogEntry {
                    spec,
                    recipe_id: resolution.recipe_id,
                    name,
                    aliases: resolution.aliases,
                    pitch_classes: resolution.pitch_classes,
                    search_keys,
                    normalized_name,
                });
            }
        }
        debug_assert!(entries.len() <= MAX_CATALOG_ENTRIES);
        Self { entries }
    }

    pub fn entries(&self) -> &[CatalogEntry] {
        &self.entries
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn find_by_id(&self, id: &RecipeId) -> Option<&CatalogEntry> {
        self.entries.iter().find(|entry| &entry.recipe_id == id)
    }

    pub fn lookup_exact(&self, query: &str) -> Option<&CatalogEntry> {
        let normalized = normalize_search(query);
        if normalized.is_empty() {
            return None;
        }
        self.entries
            .iter()
            .find(|entry| entry.primary_match(&normalized))
            .or_else(|| {
                self.entries
                    .iter()
                    .find(|entry| entry.exact_match(&normalized))
            })
    }

    /// Bounded deterministic substring search; exact matches rank first, then
    /// prefix matches, then catalog order.
    pub fn search(&self, query: &str) -> Vec<&CatalogEntry> {
        if query.trim().is_empty() {
            return self.entries.iter().collect();
        }
        let normalized = normalize_search(query);
        if normalized.is_empty() {
            return Vec::new();
        }
        let mut ranked: Vec<(u8, usize, &CatalogEntry)> = self
            .entries
            .iter()
            .enumerate()
            .filter_map(|(index, entry)| {
                let rank = if entry.primary_match(&normalized) {
                    0
                } else if entry.exact_match(&normalized) {
                    1
                } else if entry
                    .search_keys
                    .iter()
                    .any(|key| key.starts_with(&normalized))
                {
                    2
                } else if entry.matches(&normalized) {
                    3
                } else {
                    return None;
                };
                Some((rank, index, entry))
            })
            .collect();
        ranked.sort_by_key(|&(rank, index, _)| (rank, index));
        ranked.into_iter().map(|(_, _, entry)| entry).collect()
    }

    pub fn search_limited(&self, query: &str, limit: usize) -> Vec<&CatalogEntry> {
        self.search(query).into_iter().take(limit).collect()
    }

    /// Bounded exact pitch-class recognition from catalog entries. Unknown,
    /// ambiguous or microtonal sets return an empty list rather than a guess.
    pub fn recognize_pitches(&self, pitches: &[u8]) -> Vec<Recognition> {
        if pitches.is_empty() {
            return Vec::new();
        }
        let set = PitchClassSet::from_midi(pitches.iter().copied());
        self.entries
            .iter()
            .filter(|entry| entry.pitch_classes == set)
            .map(|entry| Recognition {
                recipe_id: entry.recipe_id.clone(),
                name: entry.name.clone(),
                root: entry.spec.root,
                quality: entry.spec.quality,
                extension: entry.spec.extension,
            })
            .collect()
    }
}

// ---------------------------------------------------------------------------
// Symbol parsing
// ---------------------------------------------------------------------------

/// Unsupported or malformed chord symbol; never silently substituted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SymbolError {
    pub message: String,
    pub position: Option<usize>,
}

impl SymbolError {
    pub fn new(position: Option<usize>, message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            position,
        }
    }
}

impl fmt::Display for SymbolError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}", self.message)
    }
}

impl std::error::Error for SymbolError {}

fn normalize_search(text: &str) -> String {
    let mut normalized = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '♭' => normalized.push('b'),
            '♯' => normalized.push('#'),
            '𝄫' => normalized.push_str("bb"),
            '𝄪' => normalized.push_str("##"),
            'ø' | '°' => normalized.push('o'),
            character
                if character.is_ascii_alphanumeric()
                    || matches!(character, '#' | '+' | '/' | 'o') =>
            {
                normalized.push(character.to_ascii_lowercase());
            }
            _ => {}
        }
    }
    normalized
}

fn parse_spelled_pitch_prefix(text: &str) -> Option<(SpelledPitchClass, usize)> {
    let mut chars = text.chars();
    let first = chars.next()?;
    let letter = Letter::from_char(first)?;
    let letter_len = first.len_utf8();
    let rest = &text[letter_len..];
    let (accidental, trailing) = match rest.strip_prefix('♭') {
        Some(trailing) => (Accidental::Flat, trailing),
        None => match rest.strip_prefix('♯') {
            Some(trailing) => (Accidental::Sharp, trailing),
            None => match rest.strip_prefix('b') {
                Some(trailing) => (Accidental::Flat, trailing),
                None => match rest.strip_prefix('#') {
                    Some(trailing) => (Accidental::Sharp, trailing),
                    None => (Accidental::Natural, rest),
                },
            },
        },
    };
    let consumed = text.len() - trailing.len();
    Some((SpelledPitchClass::new(letter, accidental), consumed))
}

fn degree_from_number(number: u8) -> Option<Degree> {
    match number {
        1 => Some(Degree::Root),
        2 => Some(Degree::Second),
        3 => Some(Degree::Third),
        4 => Some(Degree::Fourth),
        5 => Some(Degree::Fifth),
        6 => Some(Degree::Sixth),
        7 => Some(Degree::Seventh),
        9 => Some(Degree::Ninth),
        11 => Some(Degree::Eleventh),
        13 => Some(Degree::Thirteenth),
        _ => None,
    }
}

fn base_token_table() -> &'static [(&'static str, ChordQuality, Option<ChordExtension>)] {
    use ChordExtension::{Eleventh, Ninth, Thirteenth};
    use ChordQuality::*;
    &[
        ("m(maj13)", MinorMajorSeventh, Some(Thirteenth)),
        ("m(maj11)", MinorMajorSeventh, Some(Eleventh)),
        ("m(maj9)", MinorMajorSeventh, Some(Ninth)),
        ("m(maj7)", MinorMajorSeventh, None),
        ("mmaj13", MinorMajorSeventh, Some(Thirteenth)),
        ("mmaj11", MinorMajorSeventh, Some(Eleventh)),
        ("mmaj9", MinorMajorSeventh, Some(Ninth)),
        ("mmaj7", MinorMajorSeventh, None),
        ("m13b5", HalfDiminishedSeventh, Some(Thirteenth)),
        ("m13♭5", HalfDiminishedSeventh, Some(Thirteenth)),
        ("m11b5", HalfDiminishedSeventh, Some(Eleventh)),
        ("m11♭5", HalfDiminishedSeventh, Some(Eleventh)),
        ("m9b5", HalfDiminishedSeventh, Some(Ninth)),
        ("m9♭5", HalfDiminishedSeventh, Some(Ninth)),
        ("m7b5", HalfDiminishedSeventh, None),
        ("m7♭5", HalfDiminishedSeventh, None),
        ("dim13", DiminishedSeventh, Some(Thirteenth)),
        ("dim11", DiminishedSeventh, Some(Eleventh)),
        ("dim9", DiminishedSeventh, Some(Ninth)),
        ("dim7", DiminishedSeventh, None),
        ("°7", DiminishedSeventh, None),
        ("maj13", MajorSeventh, Some(Thirteenth)),
        ("maj11", MajorSeventh, Some(Eleventh)),
        ("maj9", MajorSeventh, Some(Ninth)),
        ("maj7", MajorSeventh, None),
        ("maj6", MajorSixth, None),
        ("maj", Major, None),
        ("min13", MinorSeventh, Some(Thirteenth)),
        ("min11", MinorSeventh, Some(Eleventh)),
        ("min9", MinorSeventh, Some(Ninth)),
        ("min7", MinorSeventh, None),
        ("min6", MinorSixth, None),
        ("min", Minor, None),
        ("m13", MinorSeventh, Some(Thirteenth)),
        ("m11", MinorSeventh, Some(Eleventh)),
        ("m9", MinorSeventh, Some(Ninth)),
        ("m7", MinorSeventh, None),
        ("m6/9", MinorSixth, None),
        ("m6", MinorSixth, None),
        ("6/9", MajorSixth, None),
        ("6", MajorSixth, None),
        ("dim", Diminished, None),
        ("°", Diminished, None),
        ("ø7", HalfDiminishedSeventh, None),
        ("aug", Augmented, None),
        ("sus2", Sus2, None),
        ("sus4", Sus4, None),
        ("sus", Sus4, None),
        ("dom7", DominantSeventh, None),
        ("m", Minor, None),
        ("+", Augmented, None),
        ("5", Power, None),
        ("7", DominantSeventh, None),
        ("9", DominantSeventh, Some(Ninth)),
        ("11", DominantSeventh, Some(Eleventh)),
        ("13", DominantSeventh, Some(Thirteenth)),
    ]
}

/// Lowercase a suffix for token matching while preserving uppercase major
/// shorthand (`M7`/`M9`/`M11`/`M13`) and `mM7`/`mM9`/`mM11`/`mM13` even when
/// alterations, omissions or slash bass follow them.
fn normalize_symbol_suffix(remainder: &str) -> String {
    for (prefix, replacement) in [
        ("mM13", "mmaj13"),
        ("mM11", "mmaj11"),
        ("mM9", "mmaj9"),
        ("mM7", "mmaj7"),
        ("M13", "maj13"),
        ("M11", "maj11"),
        ("M9", "maj9"),
        ("M7", "maj7"),
    ] {
        if let Some(rest) = remainder.strip_prefix(prefix) {
            return format!("{replacement}{}", rest.to_ascii_lowercase());
        }
    }
    remainder.to_ascii_lowercase()
}

/// Parse a chord symbol into a typed [`ChordSpec`].
///
/// Supports root spellings with `♯`/`♭` or ASCII `#`/`b`, primary quality and
/// extension symbols, additions, alterations, `(no…)` omissions and slash
/// bass. Uppercase major shorthand `M7`/`M9`/`M11`/`M13` stays major in
/// composite suffixes with alterations, omissions or slash bass (for example
/// `CM7/E` and `CM9♯11`, contrasting `Cm7/E♭` and `Cm9♯11`), as does `mM7` for
/// minor-major. Symbolic aliases such as `min`, `min7`, `maj6`, `min6`, `°`,
/// `°7`, `mM7` and `ø7` parse in every root spelling; readable alias phrases
/// containing whitespace are search-only. Unsupported symbols return an
/// actionable [`SymbolError`].
pub fn parse_symbol(symbol: &str) -> Result<ChordSpec, SymbolError> {
    let trimmed = symbol.trim();
    if trimmed.is_empty() {
        return Err(SymbolError::new(
            Some(0),
            "Chord symbol is empty; enter a root such as C, F♯ or B♭.",
        ));
    }
    let mut chars = trimmed.chars();
    let root_char = chars.next().unwrap_or('?');
    let Some(letter) = Letter::from_char(root_char) else {
        return Err(SymbolError::new(
            Some(0),
            format!("Unsupported chord root '{root_char}'; use A to G with optional ♭ or ♯."),
        ));
    };
    let mut root_len = root_char.len_utf8();
    let mut root_accidental = Accidental::Natural;
    if let Some(next) = chars.next() {
        match next {
            '#' | '♯' => {
                root_accidental = Accidental::Sharp;
                root_len += next.len_utf8();
            }
            'b' | '♭' => {
                root_accidental = Accidental::Flat;
                root_len += next.len_utf8();
            }
            _ => {}
        }
    }
    let root = Root::new(letter, root_accidental);
    let remainder = &trimmed[root_len..];
    if remainder.is_empty() {
        return Ok(ChordSpec::new(root, ChordQuality::Major));
    }
    if remainder.starts_with(['#', '♯', 'b', '♭']) {
        return Err(SymbolError::new(
            Some(root_len),
            format!(
                "Unsupported chord root near '{remainder}'; roots support one accidental (♭ or ♯)."
            ),
        ));
    }
    let suffix_lower = normalize_symbol_suffix(remainder);
    let mut rest: &str = &suffix_lower;
    let mut spec = ChordSpec::new(root, ChordQuality::Major);
    let mut matched = false;
    for &(token, quality, extension) in base_token_table() {
        if let Some(after) = rest.strip_prefix(token) {
            spec.quality = quality;
            spec.extension = extension;
            if matches!(token, "6/9" | "m6/9") {
                spec.additions.insert(AddedTone::Add9);
            }
            rest = after;
            matched = true;
            break;
        }
    }
    if !matched {
        let starts_modifier = rest.starts_with('(')
            || rest.starts_with('/')
            || rest.starts_with("add")
            || rest.starts_with("no")
            || rest.starts_with("omit")
            || rest.starts_with(['♭', '♯', 'b', '#']);
        if !starts_modifier {
            return Err(SymbolError::new(
                Some(1),
                format!(
                    "Unsupported chord symbol '{trimmed}'; supported qualities include major, minor, dim, aug, sus2, sus4, 5, 6, m6, 7, maj7, m7, m(maj7), m7♭5, dim7 and extensions 9/11/13."
                ),
            ));
        }
    }
    while !rest.is_empty() {
        let consumed_before = suffix_lower.len() - rest.len();
        if let Some(after_slash) = rest.strip_prefix('/') {
            if after_slash.is_empty() || after_slash.starts_with('/') {
                return Err(SymbolError::new(
                    Some(consumed_before),
                    "Slash bass is missing a note name; use a bass such as /E or /F♯.",
                ));
            }
            let after_lower = after_slash.to_ascii_lowercase();
            let Some((bass, used)) = parse_spelled_pitch_prefix(&after_lower) else {
                return Err(SymbolError::new(
                    Some(consumed_before),
                    format!(
                        "Unsupported slash bass '{after_slash}'; use a note name A-G with optional ♭ or ♯."
                    ),
                ));
            };
            if used != after_slash.len() {
                return Err(SymbolError::new(
                    Some(consumed_before + used),
                    format!(
                        "Unsupported text after slash bass in '{trimmed}'; the slash bass ends the symbol."
                    ),
                ));
            }
            spec.bass = Some(bass);
            rest = "";
            continue;
        }
        if let Some(after_open) = rest.strip_prefix('(') {
            let Some(close) = after_open.find(')') else {
                return Err(SymbolError::new(
                    Some(consumed_before),
                    "Unclosed parenthesis in chord symbol; close the modifier list.",
                ));
            };
            let inner = &after_open[..close];
            if inner.is_empty() {
                return Err(SymbolError::new(
                    Some(consumed_before),
                    "Empty modifier group '()' in chord symbol.",
                ));
            }
            for token in inner.split(',') {
                let token = token.trim();
                let lowered = token.to_ascii_lowercase();
                if let Some(number_text) = lowered
                    .strip_prefix("no")
                    .or_else(|| lowered.strip_prefix("omit"))
                {
                    let Ok(number) = number_text.parse::<u8>() else {
                        return Err(SymbolError::new(
                            Some(consumed_before),
                            format!(
                                "Unsupported omission '{token}'; use no2, no3, no4, no5, no6, no7, no9, no11 or no13."
                            ),
                        ));
                    };
                    let Some(degree) = degree_from_number(number) else {
                        return Err(SymbolError::new(
                            Some(consumed_before),
                            format!(
                                "Unsupported omission '{token}'; use degree 2, 3, 4, 5, 6, 7, 9, 11 or 13."
                            ),
                        ));
                    };
                    if !spec.omissions.insert(degree) {
                        return Err(SymbolError::new(
                            Some(consumed_before),
                            format!("Duplicate omission 'no{number}' in chord symbol."),
                        ));
                    }
                } else if let Some(addition) = parse_addition_token(&lowered) {
                    if !spec.additions.insert(addition) {
                        return Err(SymbolError::new(
                            Some(consumed_before),
                            format!("Duplicate addition '{}' in chord symbol.", addition.label()),
                        ));
                    }
                } else {
                    return Err(SymbolError::new(
                        Some(consumed_before),
                        format!(
                            "Unsupported modifier group '({token})' in chord symbol; use no3/no5 or add9/add11/add13."
                        ),
                    ));
                }
            }
            rest = &after_open[close + 1..];
            continue;
        }
        let lowered = rest.to_ascii_lowercase();
        if let Some((addition, length)) = parse_addition_prefix(&lowered) {
            if !spec.additions.insert(addition) {
                return Err(SymbolError::new(
                    Some(consumed_before),
                    format!("Duplicate addition '{}' in chord symbol.", addition.label()),
                ));
            }
            rest = &rest[length..];
            continue;
        }
        if let Some((alteration, length)) = parse_alteration_prefix(&lowered) {
            if !spec.alterations.insert(alteration) {
                return Err(SymbolError::new(
                    Some(consumed_before),
                    format!(
                        "Duplicate alteration '{}' in chord symbol.",
                        alteration.label()
                    ),
                ));
            }
            rest = &rest[length..];
            continue;
        }
        if let Some(after_no) = lowered
            .strip_prefix("no")
            .or_else(|| lowered.strip_prefix("omit"))
        {
            let digits: String = after_no
                .chars()
                .take_while(|character| character.is_ascii_digit())
                .collect();
            if !digits.is_empty()
                && let Ok(number) = digits.parse::<u8>()
                && let Some(degree) = degree_from_number(number)
            {
                if !spec.omissions.insert(degree) {
                    return Err(SymbolError::new(
                        Some(consumed_before),
                        format!("Duplicate omission 'no{number}' in chord symbol."),
                    ));
                }
                let consumed = lowered.len() - after_no.len() + digits.len();
                rest = &rest[consumed..];
                continue;
            }
        }
        return Err(SymbolError::new(
            Some(consumed_before),
            format!(
                "Unsupported chord symbol near '{rest}'; supported additions are add9/add11/add13, alterations ♭5/♯5/♭9/♯9/♯11/♭13, omissions (no3) and slash bass /E."
            ),
        ));
    }
    Ok(spec)
}

fn parse_addition_token(token: &str) -> Option<AddedTone> {
    match token {
        "add9" => Some(AddedTone::Add9),
        "add11" => Some(AddedTone::Add11),
        "add13" => Some(AddedTone::Add13),
        _ => None,
    }
}

fn parse_addition_prefix(text: &str) -> Option<(AddedTone, usize)> {
    for token in ["add13", "add11", "add9"] {
        if text.starts_with(token) {
            return parse_addition_token(token).map(|addition| (addition, token.len()));
        }
    }
    None
}

fn parse_alteration_prefix(text: &str) -> Option<(Alteration, usize)> {
    for (token, alteration) in [
        ("♭13", Alteration::Flat13),
        ("b13", Alteration::Flat13),
        ("♯11", Alteration::Sharp11),
        ("#11", Alteration::Sharp11),
        ("♭9", Alteration::Flat9),
        ("b9", Alteration::Flat9),
        ("♯9", Alteration::Sharp9),
        ("#9", Alteration::Sharp9),
        ("♭5", Alteration::Flat5),
        ("b5", Alteration::Flat5),
        ("♯5", Alteration::Sharp5),
        ("#5", Alteration::Sharp5),
    ] {
        if text.starts_with(token) {
            return Some((alteration, token.len()));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interval_labels_cover_compound_spellings() {
        assert_eq!(
            Interval::from_degree(Degree::Third, Accidental::Flat).label(),
            "♭3"
        );
        assert_eq!(
            Interval::from_degree(Degree::Ninth, Accidental::Flat).label(),
            "♭9"
        );
        assert_eq!(
            Interval::from_degree(Degree::Eleventh, Accidental::Sharp).label(),
            "♯11"
        );
        assert_eq!(
            Interval::from_degree(Degree::Seventh, Accidental::DoubleFlat).label(),
            "𝄫7"
        );
        assert_eq!(Interval::new(12, 7).label(), "8");
        assert_eq!(
            Interval::between(
                SpelledNote::parse("C2").unwrap(),
                SpelledNote::parse("E♭4").unwrap()
            )
            .label(),
            "♭17"
        );
    }

    #[test]
    fn root_parsing_accepts_sharp_and_flat_aliases() {
        for text in ["C#", "C♯", "Db", "D♭"] {
            let root = Root::parse(text).expect(text);
            assert_eq!(root.pitch_class().semitone(), 1);
        }
        for root in Root::ALL {
            assert_eq!(Root::parse(&root.name()), Some(root));
            assert_eq!(Root::parse(&root.ascii_name()), Some(root));
        }
        assert_eq!(Root::parse("H"), None);
        assert_eq!(Root::parse("C##"), None);
    }

    #[test]
    fn manual_edits_reject_conflicts_without_mutating() {
        let mut manual = ManualVoicing::new();
        manual.add_midi(60).unwrap();
        let duplicate = manual.add_midi(60).unwrap_err();
        assert_eq!(duplicate.code, ConflictCode::ManualDuplicatePitch);
        assert_eq!(manual.len(), 1);
        manual.add_midi(127).unwrap();
        let high = manual.octave_up(1).unwrap_err();
        assert_eq!(high.code, ConflictCode::VoicingOutOfRange);
        assert_eq!(manual.pitches(), vec![60, 127]);
        let low = manual.set_octave(0, -2).unwrap_err();
        assert_eq!(low.code, ConflictCode::VoicingOutOfRange);
        assert_eq!(
            manual.remove_at(9).unwrap_err().code,
            ConflictCode::ManualIndexOutOfRange
        );
        assert_eq!(
            manual.remove_midi(61).unwrap_err().code,
            ConflictCode::ManualPitchNotFound
        );
    }
}
