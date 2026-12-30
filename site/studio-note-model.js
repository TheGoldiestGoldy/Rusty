// SPDX-License-Identifier: GPL-3.0-or-later
import { swingTick } from "./studio-model.js";

// Match ScaleMode::ALL and semitone_offsets in crates/daw-core/src/scales.rs.
export const SCALE_MODES = {
  Major: { label: "major", offsets: [0, 2, 4, 5, 7, 9, 11] },
  NaturalMinor: { label: "natural minor", offsets: [0, 2, 3, 5, 7, 8, 10] },
  HarmonicMinor: { label: "harmonic minor", offsets: [0, 2, 3, 5, 7, 8, 11] },
  MelodicMinor: { label: "melodic minor ↑", offsets: [0, 2, 3, 5, 7, 9, 11] },
  Dorian: { label: "dorian", offsets: [0, 2, 3, 5, 7, 9, 10] },
  Phrygian: { label: "phrygian", offsets: [0, 1, 3, 5, 7, 8, 10] },
  Lydian: { label: "lydian", offsets: [0, 2, 4, 6, 7, 9, 11] },
  Mixolydian: { label: "mixolydian", offsets: [0, 2, 4, 5, 7, 9, 10] },
  Locrian: { label: "locrian", offsets: [0, 1, 3, 5, 6, 8, 10] },
  MajorPentatonic: { label: "major pentatonic", offsets: [0, 2, 4, 7, 9], letters: [0, 1, 2, 4, 5] },
  MinorPentatonic: { label: "minor pentatonic", offsets: [0, 3, 5, 7, 10], letters: [0, 2, 3, 4, 6] },
  Blues: { label: "blues", offsets: [0, 3, 5, 6, 7, 10], letters: [0, 2, 3, 4, 4, 6] },
};

export const PITCH_NAMES = ["C", "C♯", "D", "D♯", "E", "F", "F♯", "G", "G♯", "A", "A♯", "B"];
export const ROOT_NAMES = ["C", "D♭", "D", "E♭", "E", "F", "F♯", "G", "A♭", "A", "B♭", "B"];
const LETTERS = ["C", "D", "E", "F", "G", "A", "B"];
const NATURAL = [0, 2, 4, 5, 7, 9, 11];

const TRIADS = [
  [[0, 4, 7], "", "major"],
  [[0, 3, 7], "m", "minor"],
  [[0, 3, 6], "dim", "diminished"],
  [[0, 4, 8], "aug", "augmented"],
  [[0, 2, 7], "sus2", "suspended second"],
  [[0, 5, 7], "sus4", "suspended fourth"],
];
const SEVENTHS = [
  [[0, 4, 7, 11], "maj7", "major seventh"],
  [[0, 4, 7, 10], "7", "dominant seventh"],
  [[0, 3, 7, 10], "m7", "minor seventh"],
  [[0, 3, 7, 11], "m(maj7)", "minor major seventh"],
  [[0, 3, 6, 10], "m7♭5", "half-diminished seventh"],
  [[0, 3, 6, 9], "dim7", "diminished seventh"],
  [[0, 4, 8, 11], "aug(maj7)", "augmented major seventh"],
  [[0, 4, 8, 10], "aug7", "augmented seventh"],
  [[0, 5, 7, 10], "7sus4", "dominant seventh suspended fourth"],
];

export function noteInScale(pitch, root, mode) {
  return Number.isInteger(pitch) && pitch >= 0 && pitch <= 127 &&
    (SCALE_MODES[mode]?.offsets.includes((pitch + 12 - root) % 12) ?? false);
}

function degreeName(root, offset, degree) {
  const letter = (LETTERS.indexOf(ROOT_NAMES[root][0]) + degree) % 7;
  const accidental = (root + offset - NATURAL[letter] + 18) % 12 - 6;
  return LETTERS[letter] + (accidental < 0 ? "♭" : "♯").repeat(Math.abs(accidental));
}

export function scaleChords(key, mode, seventh) {
  const scale = SCALE_MODES[mode];
  if (!scale) return [];
  const { offsets, letters } = scale;
  const qualities = seventh ? SEVENTHS : TRIADS;
  return offsets.flatMap((offset, index) => {
    let quality;
    if (offsets.length === 7) {
      const degrees = seventh ? [0, 2, 4, 6] : [0, 2, 4];
      const intervals = degrees.map((degree) => (offsets[(index + degree) % 7] + 12 - offset) % 12);
      quality = qualities.find(([recipe]) => recipe.every((interval, i) => interval === intervals[i]));
    } else {
      // Only offer familiar shapes whose actual pitches belong to the scale.
      quality = qualities.find(([recipe]) => recipe.every((interval) => offsets.includes((offset + interval) % 12)));
    }
    if (!quality) return [];
    const [intervals, suffix, name] = quality;
    const root = (key + offset) % 12;
    const spelling = degreeName(key, offset, letters?.[index] ?? index);
    return [{ root, intervals, label: spelling + suffix, name: `${spelling} ${name}` }];
  });
}

export function chordVoicing(chord, first) {
  // Keep the voicing in the strip being edited. Invert only the tones that
  // would otherwise fall above its last row.
  const root = first + chord.root;
  const ceiling = Math.min(127, first + 12);
  return chord.intervals.map((interval) => {
    const note = root + interval;
    return note > ceiling ? note - 12 : note;
  }).sort((a, b) => a - b);
}

export function noteGrid(map, resolution) {
  const count = resolution === "sixteenth" ? map.ticks / 2 : Number(resolution);
  const stride = map.ticks / count;
  return Array.from({ length: count + 1 }, (_, step) =>
    step === count ? map.ticks : swingTick(step * stride, { ...map, tick: 1 }));
}

export function chordPlacement(clip, bar, map, start, end, pitches) {
  // A linked edit repeats in each occurrence. Check sustained notes across
  // their bar lines too, so another note-on never cuts an existing tone short.
  const finish = Math.min(end, map.ticks);
  if (start < 0 || finish <= start) return [];
  // Shortening the meter can leave a tail across the loop boundary.
  // Check each destination in this pass and the next against the original note.
  const cycle = clip.bars.length * map.ticks;
  const anchors = clip.bars.flatMap((item, index) =>
    item === clip.bars[bar] ? [index * map.ticks, cycle + index * map.ticks] : []);
  const sounding = clip.bars.flatMap(({ notes }, index) => notes
    .filter((note) => note.start < map.ticks)
    .map((note) => ({ pitch: note.pitch, start: index * map.ticks + note.start, duration: note.duration })));
  const epsilon = 1e-8;
  return [...new Set(pitches)].filter((pitch) => Number.isInteger(pitch) && pitch >= 0 && pitch <= 127 &&
    !sounding.some((note) => note.pitch === pitch && anchors.some((anchor) =>
      note.start < anchor + finish - epsilon && anchor + start < note.start + note.duration - epsilon)))
    .map((pitch) => ({ pitch, start, duration: finish - start, velocity: 100 }));
}
