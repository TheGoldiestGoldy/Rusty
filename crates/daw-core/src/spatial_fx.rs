// SPDX-License-Identifier: GPL-3.0-or-later
//! Saved controls for native spatial and analysis devices.
use serde::{Deserialize, Serialize};
use std::path::{Component, Path, PathBuf};

/// Apply one batch of equivalent file relocations to effect settings.
pub fn relocate_impulse_paths(
    effects: &mut [crate::BuiltinEffect],
    rewrites: &[(PathBuf, PathBuf)],
) {
    for path in effects
        .iter_mut()
        .filter_map(|effect| effect.spatial.response.path_mut())
    {
        if let Some((_, target)) = rewrites.iter().find(|(source, _)| source == path) {
            *path = target.clone();
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FactoryIr {
    Room,
    Chamber,
    #[default]
    Plate,
    Hall,
    Spring,
}

impl FactoryIr {
    pub const ALL: [Self; 5] = [
        Self::Room,
        Self::Chamber,
        Self::Plate,
        Self::Hall,
        Self::Spring,
    ];

    pub const fn name(self) -> &'static str {
        match self {
            Self::Room => "room",
            Self::Chamber => "chamber",
            Self::Plate => "plate",
            Self::Hall => "hall",
            Self::Spring => "spring",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FdnVoice {
    #[default]
    Plate,
    Hall,
}

impl FdnVoice {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Plate => "plate",
            Self::Hall => "hall",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImpulseResponse {
    Factory(FactoryIr),
    Wav(PathBuf),
}

impl Default for ImpulseResponse {
    fn default() -> Self {
        Self::Factory(FactoryIr::default())
    }
}

impl ImpulseResponse {
    pub fn path(&self) -> Option<&Path> {
        match self {
            Self::Wav(path) => Some(path),
            Self::Factory(_) => None,
        }
    }

    pub fn path_mut(&mut self) -> Option<&mut PathBuf> {
        match self {
            Self::Wav(path) => Some(path),
            Self::Factory(_) => None,
        }
    }

    /// Check the persisted spelling before a project opens and resolves
    /// media. The hosting project must separately verify symlink containment.
    pub fn is_portable(&self) -> bool {
        self.path().is_none_or(|path| {
            path.components().next().is_some()
                && path
                    .components()
                    .all(|part| matches!(part, Component::Normal(_)))
        })
    }
}

/// One default-omitted optional group on a native effect. IR assets carry
/// only a project-relative WAV path. No decoded data or telemetry is saved.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SpatialFxParams {
    pub response: ImpulseResponse,
    pub size: f32,
    pub trim: f32,
    pub predelay_ms: f32,
    pub width: f32,
    pub voice: FdnVoice,
    pub spectrum: SpectrumSettings,
    pub eq_overlay: bool,
}

impl Default for SpatialFxParams {
    fn default() -> Self {
        Self {
            response: ImpulseResponse::default(),
            size: 1.0,
            trim: 1.0,
            predelay_ms: 0.0,
            width: 1.0,
            voice: FdnVoice::default(),
            spectrum: SpectrumSettings::default(),
            eq_overlay: false,
        }
    }
}

impl SpatialFxParams {
    pub fn is_default(&self) -> bool {
        self == &Self::default()
    }

    pub fn sanitize(&mut self) {
        self.size = finite(self.size, 1.0).clamp(0.5, 2.0);
        self.trim = finite(self.trim, 1.0).clamp(0.1, 1.0);
        self.predelay_ms = finite(self.predelay_ms, 0.0).clamp(0.0, 500.0);
        self.width = finite(self.width, 1.0).clamp(0.0, 2.0);
        self.spectrum.sanitize();
    }

    pub fn convolution_shape(&self) -> (ImpulseResponse, u32, u32) {
        (
            self.response.clone(),
            self.size.to_bits(),
            self.trim.to_bits(),
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SpectrumSettings {
    pub slope: f32,
    pub average: f32,
    pub peak_hold: bool,
}

impl Default for SpectrumSettings {
    fn default() -> Self {
        Self {
            slope: 0.0,
            average: 0.55,
            peak_hold: false,
        }
    }
}

impl SpectrumSettings {
    pub fn sanitize(&mut self) {
        self.slope = finite(self.slope, 0.0).clamp(-6.0, 6.0);
        self.average = finite(self.average, 0.55).clamp(0.0, 0.97);
    }
}

fn finite(value: f32, fallback: f32) -> f32 {
    if value.is_finite() { value } else { fallback }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spatial_optional_settings_keep_old_effect_defaults() {
        let options: SpatialFxParams = serde_json::from_str("{}").unwrap();
        assert_eq!(options, SpatialFxParams::default());
        let custom = SpatialFxParams {
            response: ImpulseResponse::Wav("media/own.wav".into()),
            size: 1.35,
            eq_overlay: true,
            ..SpatialFxParams::default()
        };
        let persisted = serde_json::to_string(&custom).unwrap();
        assert_eq!(
            serde_json::from_str::<SpatialFxParams>(&persisted).unwrap(),
            custom
        );
        assert!(custom.response.is_portable());
        assert!(!ImpulseResponse::Wav("/tmp/own.wav".into()).is_portable());
        assert!(!ImpulseResponse::Wav("media/../external.wav".into()).is_portable());
    }
}
