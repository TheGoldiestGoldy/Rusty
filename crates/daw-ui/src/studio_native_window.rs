// SPDX-License-Identifier: GPL-3.0-or-later

use super::egui::Vec2;

/// Shared logical-point sizing policy for native instrument editors.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct NativeWindowGeometry {
    pub(super) design: Vec2,
    pub(super) chrome: Vec2,
    pub(super) inset: f32,
    pub(super) min_scale: f32,
}

impl NativeWindowGeometry {
    pub(super) const fn new(design: Vec2, chrome: Vec2, min_scale: f32) -> Self {
        Self {
            design,
            chrome,
            inset: 12.0,
            min_scale,
        }
    }

    pub(super) fn preferred_outer(self, scale: f32) -> Vec2 {
        self.chrome + self.design * scale + Vec2::splat(self.inset * 2.0)
    }

    pub(super) fn fit_scale(self, available: Vec2) -> f32 {
        let usable = (available - self.chrome - Vec2::splat(self.inset * 2.0)).max(Vec2::ZERO);
        (usable.x / self.design.x)
            .min(usable.y / self.design.y)
            .clamp(self.min_scale, 1.0)
    }

    #[cfg(test)]
    pub(super) fn body_size(self, available: Vec2) -> Vec2 {
        self.design * self.fit_scale(available)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn geometry_uses_logical_points_and_keeps_a_minimum_scale() {
        let geometry =
            NativeWindowGeometry::new(Vec2::new(1432.0, 568.0), Vec2::new(0.0, 48.0), 0.68);
        assert_eq!(geometry.fit_scale(Vec2::new(1600.0, 1000.0)), 1.0);
        let compact = geometry.fit_scale(Vec2::new(1024.0, 640.0));
        assert!((compact - (1000.0 / 1432.0)).abs() < 0.0001);
        assert_eq!(geometry.fit_scale(Vec2::new(900.0, 640.0)), 0.68);
        let body = geometry.body_size(Vec2::new(1024.0, 640.0));
        assert!((body.x - 1000.0).abs() < 0.01);
        assert!((body.y - 396.64804).abs() < 0.01);
    }

    #[test]
    fn preferred_size_is_independent_of_physical_dpi() {
        let geometry = NativeWindowGeometry::new(Vec2::new(800.0, 270.0), Vec2::ZERO, 0.85);
        assert_eq!(geometry.preferred_outer(1.0), Vec2::new(824.0, 294.0));
        assert_eq!(geometry.preferred_outer(0.5), Vec2::new(424.0, 159.0));
    }
}
