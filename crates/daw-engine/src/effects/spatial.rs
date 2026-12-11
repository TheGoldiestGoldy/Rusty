// SPDX-License-Identifier: GPL-3.0-or-later
use super::{BuiltinEffect, BuiltinEffectKind, GLIDE_S, P, StereoFrame, Values, glide_frames};
use crate::spatial::{
    ConvolutionControls, ConvolutionReverb, FactoryIr, FdnVoice, IrError, IrSource, PlateHall,
    PreparedIr, ReverbControl, SpatialMemory, convolution_memory,
};
use daw_core::spatial_fx::{self, ImpulseResponse};

#[derive(Debug)]
pub(super) enum SpatialUnit {
    Convolution(Box<ConvolutionReverb>),
    FailedConvolution(IrError),
    PlateHall(Box<PlateHall>),
    Spectrum,
    Tuner,
}

fn convolution_source(response: &ImpulseResponse) -> IrSource<'_> {
    match response {
        ImpulseResponse::Factory(kind) => IrSource::Factory(match kind {
            spatial_fx::FactoryIr::Room => FactoryIr::Room,
            spatial_fx::FactoryIr::Chamber => FactoryIr::Chamber,
            spatial_fx::FactoryIr::Plate => FactoryIr::Plate,
            spatial_fx::FactoryIr::Hall => FactoryIr::Hall,
            spatial_fx::FactoryIr::Spring => FactoryIr::Spring,
        }),
        ImpulseResponse::Wav(path) => IrSource::Wav(path),
    }
}

pub(super) fn convolution_workload_bound(spec: &BuiltinEffect, rate: u32) -> u64 {
    if spec.enabled && spec.kind == BuiltinEffectKind::Convolution {
        crate::spatial::convolution_workload_bound(
            convolution_source(&spec.spatial.response),
            rate,
            spec.spatial.size,
            spec.spatial.trim,
        )
    } else {
        0
    }
}

pub(super) fn estimate(spec: &BuiltinEffect, rate: u32) -> SpatialMemory {
    if !spec.enabled {
        return SpatialMemory::default();
    }
    match spec.kind {
        BuiltinEffectKind::Convolution => convolution_memory(
            convolution_source(&spec.spatial.response),
            rate,
            spec.spatial.size,
            spec.spatial.trim,
        )
        .unwrap_or_default(),
        BuiltinEffectKind::PlateHall => SpatialMemory {
            resident: rate as usize * 2 + 4096,
            transient: 0,
        },
        BuiltinEffectKind::Spectrum | BuiltinEffectKind::Tuner => SpatialMemory {
            resident: 256 * 1024,
            transient: 0,
        },
        BuiltinEffectKind::Eq8 if spec.spatial.eq_overlay => SpatialMemory {
            resident: 256 * 1024,
            transient: 0,
        },
        _ => SpatialMemory::default(),
    }
}

impl SpatialUnit {
    pub fn prepare(spec: &BuiltinEffect, rate: u32) -> Self {
        match spec.kind {
            BuiltinEffectKind::Convolution => {
                let source = convolution_source(&spec.spatial.response);
                match PreparedIr::load(source, rate, spec.spatial.size, spec.spatial.trim) {
                    Ok(ir) => Self::Convolution(Box::new(ConvolutionReverb::new(
                        &ir,
                        rate,
                        ConvolutionControls {
                            mix: spec.wet,
                            damping: spec.tone,
                            width: spec.spatial.width,
                            predelay_ms: spec.spatial.predelay_ms,
                        },
                    ))),
                    Err(error) => Self::FailedConvolution(error),
                }
            }
            BuiltinEffectKind::PlateHall => Self::PlateHall(Box::new(PlateHall::new(
                match spec.spatial.voice {
                    spatial_fx::FdnVoice::Plate => FdnVoice::Plate,
                    spatial_fx::FdnVoice::Hall => FdnVoice::Hall,
                },
                rate,
                spec.wet,
                spec.decay_s,
                spec.tone,
                spec.spatial.width,
            ))),
            BuiltinEffectKind::Spectrum => Self::Spectrum,
            BuiltinEffectKind::Tuner => Self::Tuner,
            _ => unreachable!("spatial devices are registered by kind"),
        }
    }

    pub fn kind(&self) -> BuiltinEffectKind {
        match self {
            Self::Convolution(_) | Self::FailedConvolution(_) => BuiltinEffectKind::Convolution,
            Self::PlateHall(_) => BuiltinEffectKind::PlateHall,
            Self::Spectrum => BuiltinEffectKind::Spectrum,
            Self::Tuner => BuiltinEffectKind::Tuner,
        }
    }

    pub fn kind_tag(&self) -> u8 {
        match self {
            Self::Convolution(_) | Self::FailedConvolution(_) => 13,
            Self::PlateHall(_) => 14,
            Self::Spectrum => 15,
            Self::Tuner => 16,
        }
    }

    pub fn process(&mut self, input: StereoFrame) -> StereoFrame {
        match self {
            Self::Convolution(unit) => unit.process(input),
            Self::PlateHall(unit) => unit.process(input),
            Self::FailedConvolution(_) | Self::Spectrum | Self::Tuner => input,
        }
    }

    pub fn reset(&mut self) {
        match self {
            Self::Convolution(unit) => unit.reset(),
            Self::PlateHall(unit) => unit.reset(),
            _ => {}
        }
    }

    pub fn retarget(&mut self, values: &Values, rate: u32) {
        let frames = glide_frames(GLIDE_S, rate);
        for id in [
            P::Wet,
            P::Tone,
            P::Decay,
            P::SpatialPredelay,
            P::SpatialWidth,
        ] {
            self.set_control(id as u16, values[id.index()], frames, false);
        }
    }

    pub fn set_control(&mut self, id: u16, value: f32, frames: u32, automation: bool) {
        let control = match id {
            x if x == P::Wet as u16 => ReverbControl::Mix,
            x if x == P::Tone as u16 => ReverbControl::Damping,
            x if x == P::Decay as u16 => ReverbControl::Decay,
            x if x == P::SpatialPredelay as u16 => ReverbControl::Predelay,
            x if x == P::SpatialWidth as u16 => ReverbControl::Width,
            _ => return,
        };
        match self {
            Self::Convolution(unit) => unit.set_control(control, value, frames, automation),
            Self::PlateHall(unit) => unit.set_control(control, value, frames, automation),
            _ => {}
        }
    }

    pub fn clear_automation(&mut self) {
        match self {
            Self::Convolution(unit) => unit.clear_automation(),
            Self::PlateHall(unit) => unit.clear_automation(),
            _ => {}
        }
    }

    pub fn adopt(&mut self, old: &mut Self) -> bool {
        match (self, old) {
            (Self::Convolution(current), Self::Convolution(previous)) => current.adopt(previous),
            _ => false,
        }
    }

    pub fn finish_overlap(&mut self, old: &mut Self) {
        if let (Self::Convolution(current), Self::Convolution(previous)) = (self, old) {
            current.finish_overlap(previous);
        }
    }

    pub fn copy_small_state_from(&mut self, old: &Self) -> bool {
        match (self, old) {
            (Self::PlateHall(current), Self::PlateHall(previous)) => {
                current.copy_state_from(previous)
            }
            _ => false,
        }
    }

    pub fn tail(&self) -> u64 {
        match self {
            Self::Convolution(unit) => unit.tail_frames(),
            Self::PlateHall(unit) => unit.tail_frames(),
            _ => 0,
        }
    }

    pub fn workload_frames(&self) -> u64 {
        match self {
            Self::Convolution(unit) => unit.frames() as u64,
            _ => 0,
        }
    }

    pub fn error(&self) -> Option<&IrError> {
        match self {
            Self::FailedConvolution(error) => Some(error),
            _ => None,
        }
    }
}
