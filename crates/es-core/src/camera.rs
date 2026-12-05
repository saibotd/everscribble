// SPDX-License-Identifier: ISC

use kurbo::Point;
use serde::{Deserialize, Serialize};

use crate::element::Aabb;

/// Infinite-canvas camera using 64-bit world coordinates so panning far from
/// the origin never suffers f32 jitter.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Camera {
    /// World X coordinate at the center of the viewport.
    pub center_x: f64,
    /// World Y coordinate at the center of the viewport.
    pub center_y: f64,
    /// Pixels per world unit (`1.0` = 100%).
    pub zoom: f64,
}

impl Default for Camera {
    fn default() -> Self {
        Self {
            center_x: 0.0,
            center_y: 0.0,
            zoom: 1.0,
        }
    }
}

impl Camera {
    pub const MIN_ZOOM: f64 = 0.02;
    pub const MAX_ZOOM: f64 = 64.0;

    pub fn screen_to_world(&self, sx: f64, sy: f64, viewport_w: f64, viewport_h: f64) -> Point {
        let wx = self.center_x + (sx - viewport_w * 0.5) / self.zoom;
        let wy = self.center_y + (sy - viewport_h * 0.5) / self.zoom;
        Point::new(wx, wy)
    }

    pub fn world_to_screen(&self, wx: f64, wy: f64, viewport_w: f64, viewport_h: f64) -> Point {
        let sx = (wx - self.center_x) * self.zoom + viewport_w * 0.5;
        let sy = (wy - self.center_y) * self.zoom + viewport_h * 0.5;
        Point::new(sx, sy)
    }

    /// Pan the camera by a delta in screen pixels (dragging the paper).
    pub fn pan_screen(&mut self, dx_screen: f64, dy_screen: f64) {
        self.center_x -= dx_screen / self.zoom;
        self.center_y -= dy_screen / self.zoom;
    }

    /// Zoom multiplicatively around a screen-space anchor point so the world
    /// point beneath the cursor/pinch remains fixed.
    pub fn zoom_at(
        &mut self,
        factor: f64,
        anchor_sx: f64,
        anchor_sy: f64,
        viewport_w: f64,
        viewport_h: f64,
    ) {
        let world_before = self.screen_to_world(anchor_sx, anchor_sy, viewport_w, viewport_h);
        self.zoom = (self.zoom * factor).clamp(Self::MIN_ZOOM, Self::MAX_ZOOM);
        self.center_x = world_before.x - (anchor_sx - viewport_w * 0.5) / self.zoom;
        self.center_y = world_before.y - (anchor_sy - viewport_h * 0.5) / self.zoom;
    }

    pub fn reset_zoom(&mut self) {
        self.zoom = 1.0;
    }

    /// World-space bounding box currently visible in the viewport, expanded by
    /// `padding_screen_px` on each side for smooth culling during fast pans.
    pub fn visible_world_bounds(
        &self,
        viewport_w: f64,
        viewport_h: f64,
        padding_screen_px: f64,
    ) -> Aabb {
        let half_w = (viewport_w * 0.5 + padding_screen_px) / self.zoom;
        let half_h = (viewport_h * 0.5 + padding_screen_px) / self.zoom;
        Aabb {
            min_x: self.center_x - half_w,
            min_y: self.center_y - half_h,
            max_x: self.center_x + half_w,
            max_y: self.center_y + half_h,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zoom_at_keeps_anchor_fixed() {
        let mut cam = Camera {
            center_x: 120.0,
            center_y: -45.0,
            zoom: 1.5,
        };
        let (vw, vh) = (1280.0, 800.0);
        let (sx, sy) = (320.0, 610.0);
        let before = cam.screen_to_world(sx, sy, vw, vh);
        cam.zoom_at(2.2, sx, sy, vw, vh);
        let after = cam.screen_to_world(sx, sy, vw, vh);
        assert!((before.x - after.x).abs() < 1e-9);
        assert!((before.y - after.y).abs() < 1e-9);
    }
}
