// SPDX-License-Identifier: GPL-3.0-or-later
//! The one graph type the native instruments' drum voices return.

#[derive(Debug, Clone, Copy)]
pub struct StereoFrame {
    pub left: f32,
    pub right: f32,
}
