// SPDX-License-Identifier: ISC

use std::f64::consts::PI;

/// Single-axis One-Euro filter: smooth at low speeds, ultra-low latency at high speeds.
#[derive(Debug, Clone)]
struct OneEuro1D {
    min_cutoff: f64,
    beta: f64,
    d_cutoff: f64,
    prev_x: Option<f64>,
    prev_dx: f64,
}

impl OneEuro1D {
    fn new(min_cutoff: f64, beta: f64, d_cutoff: f64) -> Self {
        Self {
            min_cutoff,
            beta,
            d_cutoff,
            prev_x: None,
            prev_dx: 0.0,
        }
    }

    fn alpha(cutoff: f64, dt: f64) -> f64 {
        let tau = 1.0 / (2.0 * PI * cutoff);
        1.0 / (1.0 + tau / dt)
    }

    fn filter(&mut self, x: f64, dt: f64) -> f64 {
        let Some(prev_x) = self.prev_x else {
            self.prev_x = Some(x);
            self.prev_dx = 0.0;
            return x;
        };

        let dt = dt.max(1e-4);
        let dx = (x - prev_x) / dt;
        let a_d = Self::alpha(self.d_cutoff, dt);
        let ed_x = a_d * dx + (1.0 - a_d) * self.prev_dx;

        let cutoff = self.min_cutoff + self.beta * ed_x.abs();
        let a = Self::alpha(cutoff, dt);
        let filtered = a * x + (1.0 - a) * prev_x;

        self.prev_x = Some(filtered);
        self.prev_dx = ed_x;
        filtered
    }

    fn reset(&mut self) {
        self.prev_x = None;
        self.prev_dx = 0.0;
    }
}

/// Real-time stylus input stabilizer combining One-Euro position filtering with
/// gentle pressure smoothing.
#[derive(Debug, Clone)]
pub struct StrokeStabilizer {
    fx: OneEuro1D,
    fy: OneEuro1D,
    fp: OneEuro1D,
    last_time_ms: Option<u64>,
}

impl Default for StrokeStabilizer {
    fn default() -> Self {
        Self::new(1.8, 0.012)
    }
}

impl StrokeStabilizer {
    /// `min_cutoff`: lower = smoother slow lines (Hz).
    /// `beta`: higher = less lag during fast strokes.
    pub fn new(min_cutoff: f64, beta: f64) -> Self {
        Self {
            fx: OneEuro1D::new(min_cutoff, beta, 1.0),
            fy: OneEuro1D::new(min_cutoff, beta, 1.0),
            fp: OneEuro1D::new(14.0, 0.12, 1.0),
            last_time_ms: None,
        }
    }

    pub fn reset(&mut self) {
        self.fx.reset();
        self.fy.reset();
        self.fp.reset();
        self.last_time_ms = None;
    }

    pub fn filter(&mut self, x: f64, y: f64, pressure: f64, time_ms: u64) -> (f64, f64, f64) {
        let dt = match self.last_time_ms {
            Some(prev) => ((time_ms.saturating_sub(prev)) as f64 / 1000.0).clamp(0.001, 0.1),
            None => 0.008,
        };
        self.last_time_ms = Some(time_ms);

        let sx = self.fx.filter(x, dt);
        let sy = self.fy.filter(y, dt);
        let sp = self.fp.filter(pressure.clamp(0.0, 1.0), dt).clamp(0.0, 1.0);
        (sx, sy, sp)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stabilizer_converges_without_nan() {
        let mut stab = StrokeStabilizer::default();
        let mut last = (0.0, 0.0, 0.0);
        for i in 0..40 {
            let jitter = if i % 2 == 0 { 0.3 } else { -0.3 };
            last = stab.filter(100.0 + jitter, 50.0 - jitter, 0.5, i * 8);
            assert!(last.0.is_finite() && last.1.is_finite() && last.2.is_finite());
        }
        assert!((last.0 - 100.0).abs() < 0.3);
        assert!((last.1 - 50.0).abs() < 0.3);
    }
}
