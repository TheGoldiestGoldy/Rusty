// SPDX-License-Identifier: GPL-3.0-or-later
//! The part of `daw_engine::instruments::Instrument` that the native
//! instruments implement. If the engine's trait changes in a way that matters
//! to them, this crate stops compiling.
use std::fmt;

pub trait Instrument: Send + fmt::Debug {
    fn render(&mut self, left: &mut [f32], right: &mut [f32]);
    fn note_on(&mut self, note: u8, velocity: u8);
    fn note_off(&mut self, note: u8);
    fn pitch_bend(&mut self, value: u16);
    fn control_change(&mut self, controller: u8, value: u8);
    fn program_change(&mut self, program: u8);
    fn channel_pressure(&mut self, _value: u8) {}
    fn all_notes_off(&mut self);
    fn reset(&mut self);
    fn release_tail_frames(&self) -> u64 {
        0
    }
    fn reset_performance(&mut self) {}
    fn set_native_automation_frame(&mut self, _values: &[Option<f32>]) {}
    fn manual_native_parameter(&self, _param: usize) -> Option<f32> {
        None
    }
    fn midi_message(&mut self, _channel: u8, _command: u8, _data1: u8, _data2: u8) {}
}
