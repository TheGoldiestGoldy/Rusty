// SPDX-License-Identifier: GPL-3.0-or-later
//! Saved state for the native SAMPLER device: one sample played across the
//! keyboard with start/end, loop, ADSR, a low-pass filter and glide.
//!
//! Data only; `daw-engine` turns it into realtime voices. Every field has a
//! serde default so the format can grow without breaking saved projects.

use serde::{Deserialize, Serialize};

use crate::drum_rack::SampleRef;

fn root() -> u8 {
    60
}
fn one() -> f32 {
    1.0
}
fn attack() -> f32 {
    0.002
}
fn decay() -> f32 {
    0.3
}
fn release() -> f32 {
    0.25
}
fn cutoff() -> f32 {
    20_000.0
}
fn velocity() -> f32 {
    0.8
}
fn loop_start() -> f32 {
    0.25
}
fn key_high() -> u8 {
    127
}
fn vel_high() -> u8 {
    127
}
fn seq_position() -> u8 {
    1
}

/// How zones sharing a round-robin group are chosen.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RoundRobinMode {
    /// Take the next zone in order.
    #[default]
    Cycle,
    /// Take a seeded random zone.
    Random,
}

/// One editable key/velocity zone of the SAMPLER.
///
/// Bounds are inclusive. Zones with the same non-zero `group` and different
/// `seq_position` form a round robin; overlapping key/velocity ranges layer.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SamplerZone {
    pub sample: SampleRef,
    /// Lowest/highest MIDI key this zone answers, inclusive.
    #[serde(default)]
    pub key_low: u8,
    #[serde(default = "key_high")]
    pub key_high: u8,
    /// Lowest/highest velocity this zone answers, inclusive.
    #[serde(default)]
    pub vel_low: u8,
    #[serde(default = "vel_high")]
    pub vel_high: u8,
    /// MIDI note that plays this zone's sample at its recorded pitch.
    #[serde(default = "root")]
    pub root_note: u8,
    /// Linear gain for this zone, 0..=2.
    #[serde(default = "one")]
    pub gain: f32,
    /// Coarse tune in semitones, -24..=24.
    #[serde(default)]
    pub tune_st: f32,
    /// Round-robin group; 0 means no round robin.
    #[serde(default)]
    pub group: u8,
    /// 1-based position inside `group`.
    #[serde(default = "seq_position")]
    pub seq_position: u8,
}

impl SamplerZone {
    /// Reject ranges that can never match. Bounds are inclusive.
    pub fn validate(&self) -> Result<(), String> {
        if self.key_low > self.key_high || self.key_high > 127 {
            return Err(format!(
                "key range {}..={} is not a valid inclusive MIDI range",
                self.key_low, self.key_high
            ));
        }
        if self.vel_low > self.vel_high || self.vel_high > 127 {
            return Err(format!(
                "velocity range {}..={} is not a valid inclusive range",
                self.vel_low, self.vel_high
            ));
        }
        if self.root_note > 127 {
            return Err(format!("root note {} is above MIDI 127", self.root_note));
        }
        if self.seq_position == 0 {
            return Err("round-robin position is 1-based".into());
        }
        if !self.gain.is_finite() || !(0.0..=2.0).contains(&self.gain) {
            return Err(format!("gain {} is outside 0..=2", self.gain));
        }
        if !self.tune_st.is_finite() || !(-24.0..=24.0).contains(&self.tune_st) {
            return Err(format!("tune {} is outside -24..=24", self.tune_st));
        }
        Ok(())
    }
}

fn slice_key() -> u8 {
    36
}
fn lfo_rate() -> f32 {
    1.0
}

/// Filter shape of the SAMPLER.
#[repr(u8)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SamplerFilterType {
    #[default]
    Lowpass,
    Highpass,
    Bandpass,
    Notch,
}

impl SamplerFilterType {
    pub fn from_index(value: u8) -> Self {
        match value {
            1 => Self::Highpass,
            2 => Self::Bandpass,
            3 => Self::Notch,
            _ => Self::Lowpass,
        }
    }
}

/// Filter steepness.
#[repr(u8)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FilterSlope {
    #[default]
    Twelve,
    TwentyFour,
}

impl FilterSlope {
    pub fn from_index(value: u8) -> Self {
        match value {
            1 => Self::TwentyFour,
            _ => Self::Twelve,
        }
    }
}

/// What the LFO modulates.
#[repr(u8)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LfoTarget {
    #[default]
    Off,
    Pitch,
    Filter,
    Amp,
}

impl LfoTarget {
    pub fn from_index(value: u8) -> Self {
        match value {
            1 => Self::Pitch,
            2 => Self::Filter,
            3 => Self::Amp,
            _ => Self::Off,
        }
    }
}

/// One slice of the SAMPLER's sample, mapped to a key.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SamplerSlice {
    /// Start/end as fractions of the decoded sample.
    #[serde(default)]
    pub start: f32,
    #[serde(default = "one")]
    pub end: f32,
    /// MIDI key that plays this slice.
    #[serde(default = "slice_key")]
    pub key: u8,
    /// Hold the slice to its end after a key press (one-shot) or follow the
    /// key (gate).
    #[serde(default)]
    pub one_shot: bool,
    /// Linear gain, 0..=2.
    #[serde(default = "one")]
    pub gain: f32,
    /// Pitch in semitones, -24..=24.
    #[serde(default)]
    pub pitch_st: f32,
}

impl SamplerSlice {
    pub fn validate(&self) -> Result<(), String> {
        if !self.start.is_finite()
            || !self.end.is_finite()
            || !(0.0..1.0).contains(&self.start)
            || !(0.0..=1.0).contains(&self.end)
            || self.end <= self.start
        {
            return Err(format!(
                "slice region {}..{} is not inside the sample",
                self.start, self.end
            ));
        }
        if self.key > 127 {
            return Err(format!("slice key {} is above MIDI 127", self.key));
        }
        if !self.gain.is_finite() || !(0.0..=2.0).contains(&self.gain) {
            return Err(format!("slice gain {} is outside 0..=2", self.gain));
        }
        if !self.pitch_st.is_finite() || !(-24.0..=24.0).contains(&self.pitch_st) {
            return Err(format!("slice pitch {} is outside -24..=24", self.pitch_st));
        }
        Ok(())
    }
}

/// Saved SAMPLER parameters. Fractions (`start`, `end`, `loop_*`) are of the
/// decoded sample's length, so they survive a project sample-rate change.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SamplerState {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sample: Option<SampleRef>,
    /// MIDI note that plays the sample at its recorded pitch.
    #[serde(default = "root")]
    pub root_note: u8,
    /// Coarse tune in semitones, -24..=24.
    #[serde(default)]
    pub tune_st: f32,
    /// Fine tune in cents, -100..=100.
    #[serde(default)]
    pub fine_ct: f32,
    /// Play region start, 0..1 of the sample.
    #[serde(default)]
    pub start: f32,
    /// Play region end, 0..1 of the sample (greater than `start`).
    #[serde(default = "one")]
    pub end: f32,
    #[serde(default)]
    pub loop_on: bool,
    #[serde(default = "loop_start")]
    pub loop_start: f32,
    #[serde(default = "one")]
    pub loop_end: f32,
    /// Envelope attack, decay and release in seconds; sustain is 0..=1.
    #[serde(default = "attack")]
    pub attack_s: f32,
    #[serde(default = "decay")]
    pub decay_s: f32,
    #[serde(default = "one")]
    pub sustain: f32,
    #[serde(default = "release")]
    pub release_s: f32,
    /// Low-pass cutoff in Hz, 20..=20000 (20000 is fully open).
    #[serde(default = "cutoff")]
    pub cutoff_hz: f32,
    /// Filter resonance, 0..=1.
    #[serde(default)]
    pub resonance: f32,
    /// How much velocity changes level, 0 (none) ..= 1 (full).
    #[serde(default = "velocity")]
    pub velocity_sens: f32,
    /// One voice with legato and glide instead of 16-voice polyphony.
    #[serde(default)]
    pub mono: bool,
    /// Glide time in seconds (mono only).
    #[serde(default)]
    pub glide_s: f32,
    /// Output gain, linear 0..=2.
    #[serde(default = "one")]
    pub gain: f32,
    /// Editable key/velocity zones. Empty keeps the single-sample legacy path.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub zones: Vec<SamplerZone>,
    /// Slices of `sample`, each mapped to a key. Non-empty enables slice mode.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub slices: Vec<SamplerSlice>,
    /// How zones sharing a round-robin group are chosen.
    #[serde(default)]
    pub round_robin: RoundRobinMode,
    /// Seed for random round robin, so a saved performance renders the same.
    #[serde(default)]
    pub round_robin_seed: u32,
    /// Filter shape and steepness.
    #[serde(default)]
    pub filter_type: SamplerFilterType,
    #[serde(default)]
    pub filter_slope: FilterSlope,
    /// How far the filter envelope opens the cutoff, 0..=1.
    #[serde(default)]
    pub filter_env_amount: f32,
    /// Second ADSR, routed to the filter.
    #[serde(default = "attack")]
    pub filter_env_attack_s: f32,
    #[serde(default = "decay")]
    pub filter_env_decay_s: f32,
    #[serde(default = "one")]
    pub filter_env_sustain: f32,
    #[serde(default = "release")]
    pub filter_env_release_s: f32,
    /// LFO destination, rate and depth.
    #[serde(default)]
    pub lfo_target: LfoTarget,
    #[serde(default = "lfo_rate")]
    pub lfo_rate_hz: f32,
    #[serde(default)]
    pub lfo_depth: f32,
}

impl Default for SamplerState {
    fn default() -> Self {
        Self {
            sample: None,
            root_note: root(),
            tune_st: 0.0,
            fine_ct: 0.0,
            start: 0.0,
            end: 1.0,
            loop_on: false,
            loop_start: loop_start(),
            loop_end: 1.0,
            attack_s: attack(),
            decay_s: decay(),
            sustain: 1.0,
            release_s: release(),
            cutoff_hz: cutoff(),
            resonance: 0.0,
            velocity_sens: velocity(),
            mono: false,
            glide_s: 0.0,
            gain: 1.0,
            zones: Vec::new(),
            slices: Vec::new(),
            round_robin: RoundRobinMode::Cycle,
            round_robin_seed: 0,
            filter_type: SamplerFilterType::Lowpass,
            filter_slope: FilterSlope::Twelve,
            filter_env_amount: 0.0,
            filter_env_attack_s: attack(),
            filter_env_decay_s: decay(),
            filter_env_sustain: 1.0,
            filter_env_release_s: release(),
            lfo_target: LfoTarget::Off,
            lfo_rate_hz: lfo_rate(),
            lfo_depth: 0.0,
        }
    }
}

impl SamplerState {
    /// A sampler that plays `sample` with default settings.
    pub fn with_sample(sample: SampleRef) -> Self {
        Self {
            sample: Some(sample),
            ..Self::default()
        }
    }

    /// Validate every editable zone and slice; a state that fails is not saved.
    pub fn validate(&self) -> Result<(), String> {
        for (index, zone) in self.zones.iter().enumerate() {
            zone.validate()
                .map_err(|error| format!("zone {}: {error}", index + 1))?;
        }
        for (index, slice) in self.slices.iter().enumerate() {
            slice
                .validate()
                .map_err(|error| format!("slice {}: {error}", index + 1))?;
        }
        Ok(())
    }
}

fn check_sampler_device(
    device: &crate::instruments::BuiltinInstrument,
    track: &str,
) -> Result<(), String> {
    match &device.sampler {
        Some(state) => state
            .validate()
            .map_err(|error| format!("track \"{track}\" SAMPLER: {error}")),
        None => Ok(()),
    }
}

/// Validate the persisted SAMPLER state of one track, including native
/// devices inside its racks.
///
/// A zone whose key or velocity bounds are reversed can never match a note,
/// so it must not reach the engine or the project file as a silently dead
/// mapping. Returns the first problem with the track that owns it.
pub fn validate_track_samplers(track: &crate::model::Track) -> Result<(), String> {
    let mut failure = None;
    let mut check = |device: &crate::instruments::BuiltinInstrument| {
        if failure.is_none() {
            failure = check_sampler_device(device, &track.name).err();
        }
    };
    if let Some(device) = &track.instrument {
        check(device);
    }
    for rack in &track.racks {
        rack.visit_native_instruments(&mut check);
    }
    match failure {
        Some(error) => Err(error),
        None => Ok(()),
    }
}

/// Validate every persisted SAMPLER zone and slice in a set of tracks.
pub fn validate_tracks_samplers<'a>(
    tracks: impl IntoIterator<Item = &'a crate::model::Track>,
) -> Result<(), String> {
    tracks.into_iter().try_for_each(validate_track_samplers)
}

impl crate::model::Project {
    /// Refuse a project whose SAMPLER zones or slices can never match, on
    /// both load and save, instead of persisting a silent mapping.
    pub fn validate_samplers(&self) -> Result<(), String> {
        validate_tracks_samplers(&self.tracks)
    }

    /// Drop persisted SAMPLER zones and slices that can never play, naming the
    /// track that owned each one.
    ///
    /// Loading repairs instead of refusing: a file written by an older or
    /// externally edited build stays openable, while saving still validates so
    /// a dead mapping never becomes permanent. The file on disk is not
    /// modified here.
    pub fn repair_samplers(&mut self) -> Vec<String> {
        let mut notes = Vec::new();
        for track in &mut self.tracks {
            let mut dropped = Vec::new();
            if let Some(device) = track.instrument.as_mut() {
                repair_sampler_device(device, &mut dropped);
            }
            for rack in &mut track.racks {
                let _ = rack.try_visit_native_instruments_mut(&mut |device| {
                    repair_sampler_device(device, &mut dropped);
                    Ok::<(), ()>(())
                });
            }
            if !dropped.is_empty() {
                notes.push(format!(
                    "track \"{}\" SAMPLER: {}",
                    track.name,
                    dropped.join("; ")
                ));
            }
        }
        notes
    }
}

fn repair_sampler_device(
    device: &mut crate::instruments::BuiltinInstrument,
    dropped: &mut Vec<String>,
) {
    if let Some(state) = device.sampler.as_mut() {
        dropped.extend(state.drop_invalid());
    }
}

impl SamplerState {
    /// Remove every zone and slice that fails validation, returning one
    /// reason per removed entry. Used only when opening a project.
    pub fn drop_invalid(&mut self) -> Vec<String> {
        let mut dropped = Vec::new();
        let zones = std::mem::take(&mut self.zones);
        self.zones = zones
            .into_iter()
            .enumerate()
            .filter_map(|(index, zone)| match zone.validate() {
                Ok(()) => Some(zone),
                Err(error) => {
                    dropped.push(format!("zone {}: {error}", index + 1));
                    None
                }
            })
            .collect();
        let slices = std::mem::take(&mut self.slices);
        self.slices = slices
            .into_iter()
            .enumerate()
            .filter_map(|(index, slice)| match slice.validate() {
                Ok(()) => Some(slice),
                Err(error) => {
                    dropped.push(format!("slice {}: {error}", index + 1));
                    None
                }
            })
            .collect();
        dropped
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sampler_round_trips_and_missing_fields_use_defaults() {
        let mut state = SamplerState::with_sample(SampleRef::File {
            path: "pad.wav".into(),
        });
        state.loop_on = true;
        state.mono = true;
        state.cutoff_hz = 1_200.0;
        let text = serde_json::to_string(&state).unwrap();
        assert_eq!(serde_json::from_str::<SamplerState>(&text).unwrap(), state);
        assert_eq!(
            serde_json::from_str::<SamplerState>("{}").unwrap(),
            SamplerState::default()
        );
        assert!(
            !serde_json::to_string(&SamplerState::default())
                .unwrap()
                .contains("sample\"")
        );
    }

    #[test]
    fn sampler_zones_round_trip_and_reject_invalid_ranges() {
        let zone = SamplerZone {
            sample: SampleRef::File {
                path: "c4.wav".into(),
            },
            key_low: 60,
            key_high: 60,
            vel_low: 0,
            vel_high: 63,
            root_note: 60,
            gain: 0.8,
            tune_st: -2.0,
            group: 1,
            seq_position: 1,
        };
        let mut state = SamplerState::with_sample(SampleRef::File {
            path: "keys.wav".into(),
        });
        state.zones = vec![zone];
        state.round_robin = RoundRobinMode::Random;
        state.round_robin_seed = 7;
        state.validate().unwrap();
        let text = serde_json::to_string(&state).unwrap();
        assert_eq!(serde_json::from_str::<SamplerState>(&text).unwrap(), state);
        // Old projects have no zone fields and keep the single-sample path.
        let legacy = serde_json::from_str::<SamplerState>("{}").unwrap();
        assert!(legacy.zones.is_empty());
        assert_eq!(legacy.round_robin, RoundRobinMode::Cycle);
        assert_eq!(legacy.round_robin_seed, 0);
        // Adjacent inclusive bounds are valid, not off by one.
        let mut adjacent = state.clone();
        adjacent.zones[0].key_low = 59;
        adjacent.zones[0].key_high = 60;
        adjacent.zones[0].vel_low = 63;
        adjacent.zones[0].vel_high = 64;
        adjacent.validate().unwrap();
        // Reversed ranges would silently never match, so they are rejected.
        let mut reversed_key = state.clone();
        reversed_key.zones[0].key_low = 61;
        assert!(reversed_key.validate().is_err());
        let mut reversed_velocity = state.clone();
        reversed_velocity.zones[0].vel_low = 65;
        reversed_velocity.zones[0].vel_high = 64;
        assert!(reversed_velocity.validate().is_err());
        let mut bad_position = state.clone();
        bad_position.zones[0].seq_position = 0;
        assert!(bad_position.validate().is_err());
    }

    #[test]
    fn sampler_slices_round_trip_and_reject_invalid_regions() {
        let mut state = SamplerState::with_sample(SampleRef::File {
            path: "break.wav".into(),
        });
        state.slices = vec![
            SamplerSlice {
                start: 0.0,
                end: 0.25,
                key: 36,
                one_shot: true,
                gain: 1.0,
                pitch_st: 0.0,
            },
            SamplerSlice {
                start: 0.25,
                end: 0.5,
                key: 37,
                one_shot: false,
                gain: 0.8,
                pitch_st: 2.0,
            },
        ];
        state.validate().unwrap();
        let text = serde_json::to_string(&state).unwrap();
        assert_eq!(serde_json::from_str::<SamplerState>(&text).unwrap(), state);
        assert!(
            serde_json::from_str::<SamplerState>("{}")
                .unwrap()
                .slices
                .is_empty()
        );
        let mut empty = state.clone();
        empty.slices[0].end = 0.0;
        assert!(empty.validate().is_err());
        let mut reversed = state.clone();
        reversed.slices[0].start = 0.3;
        assert!(reversed.validate().is_err());
        let mut bad_key = state.clone();
        bad_key.slices[0].key = 200;
        assert!(bad_key.validate().is_err());
    }

    fn zone_with(key_low: u8, key_high: u8) -> SamplerZone {
        SamplerZone {
            sample: SampleRef::File {
                path: "keys.wav".into(),
            },
            key_low,
            key_high,
            vel_low: 0,
            vel_high: 127,
            root_note: 60,
            gain: 1.0,
            tune_st: 0.0,
            group: 1,
            seq_position: 1,
        }
    }

    /// A reversed zone range is refused on save, while a file that already
    /// contains one still opens: the dead zone is dropped, the warning names
    /// the track and the exact range, and the repaired project saves again.
    #[test]
    fn invalid_persisted_sampler_zones_are_dropped_on_load_and_refused_on_save() {
        use crate::instruments::BuiltinInstrument;
        use crate::model::{Project, Track, TrackKind};
        use crate::time::Tempo;

        let mut project = Project::new("Zones", Tempo::default());
        let mut track = Track::new(1, "Keys", TrackKind::Midi);
        let state = SamplerState {
            zones: vec![zone_with(60, 72)],
            ..Default::default()
        };
        track.instrument = Some(BuiltinInstrument::sampler(state.clone()));
        project.tracks.push(track);

        // Valid state: saves and reloads without a repair warning.
        let bytes = crate::project_to_json(&project, false).unwrap();
        let loaded = crate::load_project_bytes(&bytes).unwrap();
        assert!(
            loaded.warnings.is_empty(),
            "a valid project opens clean: {:?}",
            loaded.warnings
        );
        assert_eq!(
            loaded.project.tracks[0].instrument,
            project.tracks[0].instrument
        );

        // Reversed key bounds: refused before a save can persist silence.
        let mut broken = state.clone();
        broken.zones[0].key_low = 80;
        project.tracks[0].instrument = Some(BuiltinInstrument::sampler(broken));
        let error = crate::project_to_json(&project, false).unwrap_err();
        assert!(error.contains("Keys"), "the error names the track: {error}");
        assert!(error.contains("key range 80..=72"), "exact reason: {error}");

        // The same damage already in a file keeps the project openable: the
        // dead zone is dropped and the warning says so.
        let mut value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        value["tracks"][0]["instrument"]["sampler"]["zones"][0]["key_low"] = 80.into();
        let damaged = serde_json::to_vec(&value).unwrap();
        let loaded = crate::load_project_bytes(&damaged).unwrap();
        assert_eq!(
            loaded.warnings.len(),
            1,
            "one warning covers the repaired project"
        );
        let warning = &loaded.warnings[0];
        assert!(
            warning.contains("Keys"),
            "the warning names the track: {warning}"
        );
        assert!(
            warning.contains("key range 80..=72"),
            "the warning gives the exact range: {warning}"
        );
        let sampler = loaded.project.tracks[0]
            .instrument
            .as_ref()
            .and_then(|device| device.sampler.as_ref())
            .expect("the SAMPLER device stays");
        assert!(sampler.zones.is_empty(), "the dead zone was dropped");
        // The repaired project saves, so the user can recover in the app.
        crate::project_to_json(&loaded.project, false).unwrap();
    }

    /// Slices share the same load/save guarantee.
    #[test]
    fn invalid_persisted_sampler_slices_are_refused_on_save() {
        use crate::instruments::BuiltinInstrument;
        use crate::model::{Project, Track, TrackKind};
        use crate::time::Tempo;

        let mut project = Project::new("Slices", Tempo::default());
        let mut track = Track::new(1, "Break", TrackKind::Midi);
        let mut state = SamplerState::with_sample(SampleRef::File {
            path: "break.wav".into(),
        });
        state.slices = vec![SamplerSlice {
            start: 0.5,
            end: 0.25,
            key: 36,
            one_shot: true,
            gain: 1.0,
            pitch_st: 0.0,
        }];
        track.instrument = Some(BuiltinInstrument::sampler(state));
        project.tracks.push(track);
        let error = crate::project_to_json(&project, false).unwrap_err();
        assert!(
            error.contains("Break"),
            "the error names the track: {error}"
        );
    }
}
