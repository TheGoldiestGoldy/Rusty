// SPDX-License-Identifier: GPL-3.0-or-later
//! Independent devices that share one memory, so a second Tines costs voices
//! and not another copy of its recordings.
use crate::instruments::Instrument;
use crate::native::tines::sample_layers;
use crate::native::{NativeKind, NativeParamHandle, NativeParamStore, build_native_instrument};
use crate::native_samples;

/// The longest block a device renders at once.
pub const BLOCK: usize = 1024;
/// Below -120 dBFS nothing is heard.
const QUIET: f32 = 1e-6;
/// Longer than LDR-3's longest echo, which can bring a sound back.
const QUIET_SECONDS: f32 = 1.5;

pub struct Device {
    kind: NativeKind,
    store: NativeParamHandle,
    values: Vec<f32>,
    instrument: Box<dyn Instrument>,
    keys: [u8; 128],
    quiet: usize,
    quiet_limit: usize,
    /// Nothing sounds, so nothing is rendered. A phone runs up to eight devices.
    asleep: bool,
    left: Vec<f32>,
    right: Vec<f32>,
}

impl Device {
    pub fn new(kind: NativeKind, preset: usize, rate: u32) -> Option<Self> {
        let values = kind.presets().get(preset)?.values.to_vec();
        let store = NativeParamStore::new(&values);
        Some(Self {
            kind,
            instrument: build_native_instrument(kind, rate, store.clone()),
            store,
            values,
            keys: [0; 128],
            quiet: 0,
            quiet_limit: (rate as f32 * QUIET_SECONDS) as usize,
            asleep: true,
            left: vec![0.; BLOCK],
            right: vec![0.; BLOCK],
        })
    }

    pub fn outputs(&self) -> (*const f32, *const f32) {
        (self.left.as_ptr(), self.right.as_ptr())
    }

    pub fn asleep(&self) -> bool {
        self.asleep
    }

    pub fn note_on(&mut self, note: u8, velocity: u8) {
        let Some(key) = self.keys.get_mut(usize::from(note)) else {
            return;
        };
        if *key == u8::MAX {
            return;
        }
        *key += 1;
        self.asleep = false;
        self.quiet = 0;
        self.instrument.note_on(note, velocity.clamp(1, 127));
    }

    /// False when the key was not down.
    pub fn note_off(&mut self, note: u8) -> bool {
        let Some(key) = self.keys.get_mut(usize::from(note)) else {
            return false;
        };
        if *key == 0 {
            return false;
        }
        *key -= 1;
        // LDR-3 counts releases itself. The other instruments release all
        // instances of the pitch together.
        if *key == 0 || self.kind == NativeKind::Ladder {
            self.instrument.note_off(note);
        }
        true
    }

    /// Let go of every key. Releases and echoes ring out.
    pub fn release_all(&mut self) {
        // An arpeggio can hold its chord after the keys are up.
        if self.kind == NativeKind::Ladder {
            self.instrument.all_notes_off();
        } else {
            for (note, &presses) in self.keys.iter().enumerate() {
                if presses > 0 {
                    self.instrument.note_off(note as u8);
                }
            }
        }
        self.keys.fill(0);
    }

    /// Stop at once and forget everything but the parameters.
    pub fn silence(&mut self) {
        self.keys.fill(0);
        self.instrument.reset();
        self.asleep = true;
        self.quiet = 0;
    }

    pub fn set_param(&mut self, param: usize, value: f32) -> bool {
        match self.values.get_mut(param) {
            Some(slot) if value.is_finite() => *slot = value.clamp(0., 1.),
            _ => return false,
        }
        self.apply();
        true
    }

    pub fn set_preset(&mut self, preset: usize) -> bool {
        let Some(preset) = self.kind.presets().get(preset) else {
            return false;
        };
        self.values.copy_from_slice(preset.values);
        self.apply();
        true
    }

    fn apply(&mut self) {
        self.store.set_values(&self.values);
        // An instrument looks for new values every 64 frames. A note that
        // starts together with a change must already hear it.
        self.instrument.set_native_automation_frame(&[]);
        if self.asleep {
            // Nothing to glide from.
            self.instrument.reset();
        }
    }

    pub fn render(&mut self, frames: usize) {
        let frames = frames.min(BLOCK);
        let (left, right) = (&mut self.left[..frames], &mut self.right[..frames]);
        if self.asleep {
            left.fill(0.);
            right.fill(0.);
            return;
        }
        self.instrument.render(left, right);
        let loud = left.iter().chain(&*right).any(|x| x.abs() > QUIET);
        if loud || self.keys.iter().any(|&key| key > 0) {
            self.quiet = 0;
        } else {
            self.quiet += frames;
            if self.quiet >= self.quiet_limit {
                self.silence();
            }
        }
    }

    /// Ask for a note's recordings without playing it.
    pub fn probe(&self, note: u8, velocity: u8) {
        if self.kind == NativeKind::Tines {
            let (zone, band, ..) = sample_layers(note, velocity, &self.values);
            native_samples::request_tines(zone, band);
            native_samples::request_tines(zone, (band + 1).min(4));
        }
    }
}

#[derive(Default)]
pub struct Rack(Vec<Option<Box<Device>>>);

impl Rack {
    pub fn add(&mut self, device: Device) -> usize {
        let id = self.0.iter().position(Option::is_none).unwrap_or_else(|| {
            self.0.push(None);
            self.0.len() - 1
        });
        self.0[id] = Some(Box::new(device));
        id
    }
    pub fn remove(&mut self, id: usize) {
        if let Some(slot) = self.0.get_mut(id) {
            *slot = None;
        }
    }
    pub fn get(&mut self, id: usize) -> Option<&mut Device> {
        self.0.get_mut(id)?.as_deref_mut()
    }
    pub fn take(&mut self, id: usize) -> Option<Box<Device>> {
        self.0.get_mut(id)?.take()
    }
    pub fn restore(&mut self, id: usize, device: Box<Device>) {
        self.0[id] = Some(device);
    }
}
