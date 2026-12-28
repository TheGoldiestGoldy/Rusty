// SPDX-License-Identifier: GPL-3.0-or-later
//! What the seven native instruments play for the website's 62 presets.
//!
//! The website runs the same instrument code as WebAssembly
//! (`crates/daw-web-instruments`). `scripts/test-site-instruments.mjs` compares
//! that build with the committed result in
//! `scripts/fixtures/site-instruments-reference.json`, and this test compares
//! the file with the engine as it is now. The file also holds the catalogue the
//! website shows, so names, bank positions and readouts come from the engine.
//!
//! If this test fails, an instrument changed. Build the website's copy again:
//!
//! ```text
//! python3 scripts/build-site-instruments.py
//! ```
use daw_core::native_params::{june, ladder};
use daw_engine::native::{NativeKind as Kind, NativeParamStore, build_native_instrument};
use serde_json::{Value, json};
use std::path::Path;

const RATE: u32 = 48_000;
const SECONDS: f64 = 2.4;
/// Every `STEP`th frame is compared.
const STEP: usize = 1201;
/// When a control case turns its knob. The engine looks for new values every
/// 64 frames and the website applies them at once, so use a frame where both
/// happen together.
const TURN: usize = 64 * 760 - 1;
/// Seconds, note, velocity. Low, chord, repeated high and held notes. Zero
/// velocity lets go.
const PHRASE: [(f64, u8, u8); 14] = [
    (0.0, 40, 100),
    (0.2, 40, 0),
    (0.22, 60, 70),
    (0.22, 64, 70),
    (0.22, 67, 70),
    (0.55, 60, 0),
    (0.55, 64, 0),
    (0.55, 67, 0),
    (0.6, 84, 120),
    (0.7, 84, 0),
    (0.72, 84, 45),
    (0.85, 84, 0),
    (0.9, 52, 100),
    (1.9, 52, 0),
];

struct Control {
    id: &'static str,
    label: &'static str,
    unit: &'static str,
    /// The value at either end of the native knob, in this unit, and one step.
    range: (f64, f64, f64),
    param: usize,
}
struct Device {
    id: &'static str,
    kind: Kind,
    /// Bank positions from zero. The first sound comes first.
    presets: Vec<usize>,
    first: usize,
    controls: [Control; 4],
}

/// Unit, lowest and highest value, step.
type Unit = (&'static str, f64, f64, f64);
const PERCENT: Unit = ("%", 0., 100., 1.);
const OFFSET: Unit = ("", -50., 50., 1.);

fn device(
    id: &'static str,
    kind: Kind,
    first: usize,
    presets: impl IntoIterator<Item = usize>,
    controls: [(&'static str, &'static str, Unit, usize); 4],
) -> Device {
    Device {
        id,
        kind,
        presets: presets.into_iter().collect(),
        first,
        controls: controls.map(|(id, label, (unit, low, high, step), param)| Control {
            id,
            label,
            unit,
            range: (low, high, step),
            param,
        }),
    }
}

fn devices() -> [Device; 7] {
    [
        device(
            "piano",
            Kind::Piano,
            5,
            [5, 4, 1],
            [
                ("hardness", "hardness", OFFSET, 2),
                ("muffle", "muffle", PERCENT, 4),
                ("release", "release", PERCENT, 1),
                ("stereo", "stereo", PERCENT, 7),
            ],
        ),
        device(
            "epiano",
            Kind::EPiano,
            2,
            [2, 1, 4],
            [
                ("hardness", "hardness", OFFSET, 2),
                ("treble", "treble", OFFSET, 3),
                ("modulation", "pan / trem", ("", -100., 100., 2.), 4),
                ("drive", "drive", PERCENT, 11),
            ],
        ),
        device(
            "tines",
            Kind::Tines,
            0,
            [0, 1, 3, 4],
            [
                ("bark", "bark", PERCENT, 1),
                ("tone", "tone", PERCENT, 7),
                ("tremolo", "tremolo", PERCENT, 12),
                ("spring", "spring", PERCENT, 15),
            ],
        ),
        device(
            "syn",
            Kind::Poly,
            0,
            [0, 6, 17],
            [
                ("cutoff", "cutoff", PERCENT, 6),
                ("resonance", "resonance", PERCENT, 7),
                ("contour", "contour", OFFSET, 8),
                ("release", "release", PERCENT, 18),
            ],
        ),
        device(
            "fm",
            Kind::Fm,
            4,
            [4, 6, 10],
            [
                ("brightness", "brightness", PERCENT, 5),
                ("sustain", "mod sustain", PERCENT, 7),
                ("wave", "wave", PERCENT, 13),
                ("release", "release", PERCENT, 2),
            ],
        ),
        device(
            "june",
            Kind::June,
            3,
            0..june::PRESETS.len(),
            [
                ("drift", "drift", ("ct", 0., 8., 0.1), june::DRIFT),
                ("drive", "drive", ("dB", 0., 12., 0.1), june::DRIVE),
                ("air", "air", PERCENT, june::AIR),
                ("width", "width", ("%", 0., 180., 1.), june::WIDTH),
            ],
        ),
        device(
            "ladder",
            Kind::Ladder,
            37,
            0..ladder::PRESETS.len(),
            [
                ("cutoff", "cutoff", PERCENT, 0),
                ("resonance", "resonance", PERCENT, 1),
                ("contour", "contour", ("st", -48., 48., 1.), 2),
                ("tracking", "tracking", PERCENT, 3),
            ],
        ),
    ]
}

/// Whether a knob does anything in this preset. The website leaves out the
/// others, and scripts/test-site-instruments.mjs listens for both kinds.
fn audible(kind: Kind, control: &Control, values: &[f32]) -> bool {
    match (kind, control.param) {
        // Width spreads the chorus.
        (Kind::June, june::WIDTH) => june::step(values[june::CHORUS], 2) > 0,
        // Tracking scales the filter's sweep, from the contour or the LFO.
        (Kind::Ladder, 3) => {
            values[2] != 0.5 || (values[34] > 0. && ladder::choice(values[35], 2) == 0)
        }
        _ => true,
    }
}

impl Control {
    /// A native value from 0 to 1 in this control's unit.
    fn shown(&self, value: f32) -> f64 {
        let (low, high, _) = self.range;
        let value: f64 = value.to_string().parse().expect("a decimal");
        ((low + value * (high - low)) * 1e6).round() / 1e6
    }

    fn json(&self, d: &Device) -> Value {
        let spec = &d.kind.specs()[self.param];
        let (low, high, step) = self.range;
        let steps = ((high - low) / step).round() as usize;
        let read = |i: usize| (spec.format)((i as f64 / steps as f64) as f32);
        // A factory value can fall between two steps.
        let exact: serde_json::Map<_, _> = d
            .presets
            .iter()
            .map(|&i| d.kind.presets()[i].values[self.param])
            .map(|v| (self.shown(v), v))
            .filter(|(shown, _)| {
                let at = (shown - low) / step;
                (at - at.round()).abs() > 1e-6
            })
            .map(|(shown, v)| (shown.to_string(), json!((spec.format)(v))))
            .collect();
        json!({
            "id": self.id, "label": self.label, "unit": self.unit, "param": self.param,
            "min": low, "max": high, "step": step,
            "name": spec.name, "help": spec.help,
            "readouts": (0..=steps).map(read).collect::<Vec<_>>(), "exact": exact,
        })
    }
}

fn catalog(devices: &[Device]) -> Value {
    devices
        .iter()
        .map(|d| {
            let bank = d.kind.presets();
            let preset = |&i: &usize| {
                let values: serde_json::Map<_, _> = d
                    .controls
                    .iter()
                    .filter(|c| audible(d.kind, c, bank[i].values))
                    .map(|c| (c.id.to_string(), json!(c.shown(bank[i].values[c.param]))))
                    .collect();
                json!({"id": i.to_string(), "label": bank[i].name, "values": values})
            };
            let credit = d.kind.credit();
            json!({
                "id": d.id,
                "label": d.kind.code(),
                "role": d.kind.role(),
                "kind": Kind::ALL.iter().position(|kind| *kind == d.kind),
                "firstPreset": d.first.to_string(),
                "credit": {
                    "upstream": credit.upstream,
                    "authors": credit.authors,
                    "licence": credit.licence,
                },
                "presets": d.presets.iter().map(preset).collect::<Vec<_>>(),
                "controls": d.controls.iter().map(|c| c.json(d)).collect::<Vec<_>>(),
            })
        })
        .collect()
}

/// How alike neighbouring Tines velocity layers are. The engine measures this
/// when it is built; see `daw_tines_pcm`.
fn tines_correlations() -> Vec<f32> {
    daw_tines_pcm::PCM[75 * 8..75 * 12]
        .as_chunks::<4>()
        .0
        .iter()
        .map(|bytes| f32::from_le_bytes(*bytes))
        .collect()
}

struct Case {
    name: String,
    kind: Kind,
    preset: usize,
    rate: u32,
    turn: Option<(usize, f32)>,
}

fn cases(devices: &[Device]) -> Vec<Case> {
    let mut cases = Vec::new();
    for d in devices {
        let case = |name: String, preset, rate, turn| Case {
            name,
            kind: d.kind,
            preset,
            rate,
            turn,
        };
        for &preset in &d.presets {
            cases.push(case(format!("{}/{preset}", d.id), preset, RATE, None));
        }
        let first = d.first;
        cases.push(case(
            format!("{}/{first} at 44100", d.id),
            first,
            44_100,
            None,
        ));
        for control in &d.controls {
            for value in [0.15, 0.85] {
                cases.push(case(
                    format!("{}/{first} {} {value}", d.id, control.id),
                    first,
                    RATE,
                    Some((control.param, value)),
                ));
            }
        }
    }
    cases
}

/// One frame at a time, as the app's graph renders.
fn render(case: &Case) -> Vec<f32> {
    let mut values = case.kind.presets()[case.preset].values.to_vec();
    let store = NativeParamStore::new(&values);
    let mut instrument = build_native_instrument(case.kind, case.rate, store.clone());
    let at = |seconds: f64| (seconds * f64::from(case.rate)).round() as usize;
    let mut events = PHRASE.iter().peekable();
    let (mut l, mut r) = ([0.], [0.]);
    let mut out = Vec::new();
    for frame in 0..at(SECONDS) {
        if let Some((param, value)) = case.turn.filter(|_| frame == TURN) {
            values[param] = value;
            store.set_values(&values);
        }
        while let Some(&(_, note, velocity)) = events.next_if(|event| at(event.0) == frame) {
            match velocity {
                0 => instrument.note_off(note),
                _ => instrument.note_on(note, velocity),
            }
        }
        instrument.render(&mut l, &mut r);
        out.extend([l[0], r[0]]);
    }
    out
}

/// Every case, a few at a time.
fn render_all(cases: &[Case]) -> Vec<Vec<f32>> {
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get().min(8));
    let mut done = vec![Vec::new(); cases.len()];
    std::thread::scope(|scope| {
        let workers: Vec<_> = (0..threads)
            .map(|first| {
                scope.spawn(move || {
                    (first..cases.len())
                        .step_by(threads)
                        .map(|i| (i, render(&cases[i])))
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        for worker in workers {
            for (i, samples) in worker.join().expect("a rendered case") {
                done[i] = samples;
            }
        }
    });
    done
}

fn sparse(samples: &[f32]) -> impl Iterator<Item = &f32> {
    samples.chunks(2).step_by(STEP).flatten()
}

#[test]
fn the_website_is_compared_with_the_instruments_as_they_are_now() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../scripts/fixtures/site-instruments-reference.json");
    let devices = devices();
    let cases = cases(&devices);
    let audio = render_all(&cases);
    let phrase = json!(PHRASE);
    let correlations = tines_correlations();
    if std::env::var_os("RUSTY_WRITE_SITE_INSTRUMENTS").is_some() {
        let mut text = format!(
            "{{\"rate\":{RATE},\"seconds\":{SECONDS},\"step\":{STEP},\"turn\":{TURN},\n\"phrase\":{phrase},\n\"catalog\":{},\n\"tinesCorrelations\":{},\n\"cases\":{{\n",
            catalog(&devices),
            json!(
                correlations
                    .iter()
                    .copied()
                    .map(f64::from)
                    .collect::<Vec<_>>()
            )
        );
        for (i, (case, samples)) in cases.iter().zip(&audio).enumerate() {
            let samples: Vec<_> = sparse(samples).map(|v| format!("{v:.6}")).collect();
            let comma = if i + 1 < cases.len() { "," } else { "" };
            text += &format!("\"{}\":[{}]{comma}\n", case.name, samples.join(","));
        }
        std::fs::write(&path, text + "}}\n").expect("write the reference");
        // Every sample, for a closer comparison than the committed one.
        if let Some(folder) = std::env::var_os("RUSTY_SITE_INSTRUMENTS_AUDIO") {
            for (case, samples) in cases.iter().zip(&audio) {
                let bytes: Vec<u8> = samples.iter().flat_map(|v| v.to_le_bytes()).collect();
                let name = case.name.replace('/', "-") + ".f32";
                std::fs::write(Path::new(&folder).join(name), bytes).expect("write the audio");
            }
        }
        return;
    }
    let text = std::fs::read_to_string(path).expect("read the reference");
    let committed: Value = serde_json::from_str(&text).expect("parse the reference");
    // The JavaScript test reads these, so a wrong one would skip samples.
    for (key, value) in [("rate", RATE as usize), ("step", STEP), ("turn", TURN)] {
        assert_eq!(committed[key].as_u64(), Some(value as u64), "{key}");
    }
    assert_eq!(committed["seconds"].as_f64(), Some(SECONDS));
    assert_eq!(committed["phrase"], phrase);
    assert_eq!(committed["catalog"], catalog(&devices));
    // The sample-bank coefficients are stored as f32. JSON parsing can round
    // the same decimal to either adjacent f64 without changing that f32.
    let committed_correlations: Vec<f32> =
        serde_json::from_value(committed["tinesCorrelations"].clone()).expect("Tines correlations");
    assert_eq!(committed_correlations, correlations);
    assert_eq!(
        committed["cases"].as_object().map(|object| object.len()),
        Some(cases.len())
    );
    for (case, samples) in cases.iter().zip(&audio) {
        let name = &case.name;
        let want = committed["cases"][name]
            .as_array()
            .expect("a committed case");
        assert_eq!(want.len(), sparse(samples).count(), "{name}");
        for (i, (want, &got)) in want.iter().zip(sparse(samples)).enumerate() {
            let want = want.as_f64().expect("a number") as f32;
            assert!(
                (want - got).abs() < 1e-4,
                "{name}: sample {i} is {got}, the website was checked against {want}. \
                 See the top of this file."
            );
        }
    }
}

#[test]
fn the_website_offers_the_approved_62_presets() {
    let names: Vec<(&str, Vec<&str>)> = devices()
        .iter()
        .map(|d| {
            assert!(d.presets.contains(&d.first), "{}", d.id);
            let bank = d.kind.presets();
            (d.id, d.presets.iter().map(|&i| bank[i].name).collect())
        })
        .collect();
    assert_eq!(
        names
            .iter()
            .map(|(_, presets)| presets.len())
            .sum::<usize>(),
        62
    );
    for (id, want) in [
        ("piano", vec!["Dark Piano", "Concert Piano", "Plain Piano"]),
        ("epiano", vec!["Mellow", "Bright", "Tremolo"]),
        (
            "tines",
            vec![
                "1977 Original",
                "Midnight Jazz",
                "Suitcase Stereo",
                "Funk Bark",
            ],
        ),
        (
            "syn",
            vec!["5th Sweep Pad", "808 State Lead", "Analog Bass"],
        ),
        ("fm", vec!["Soft Chimes", "Funk Clav", "Space Pad"]),
    ] {
        assert!(names.contains(&(id, want)), "{id}");
    }
    let first: Vec<_> = devices()
        .iter()
        .map(|d| d.kind.presets()[d.first].name)
        .collect();
    assert_eq!(
        first,
        [
            "Dark Piano",
            "Mellow",
            "1977 Original",
            "5th Sweep Pad",
            "Soft Chimes",
            "Velvet Dusk",
            "walnut bass"
        ]
    );
}
