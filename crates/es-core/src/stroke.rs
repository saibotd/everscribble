// SPDX-License-Identifier: ISC

use std::f64::consts::PI;

use kurbo::{BezPath, Point, Vec2};
use serde::{Deserialize, Serialize};

use crate::color::Color;
use crate::element::{Aabb, ElementId};

/// Default italic calligraphy quill nib angle in degrees (-38 deg = classic
/// bottom-left to top-right steel nib orientation).
pub const CALLIGRAPHY_NIB_ANGLE_DEG: f64 = -38.0;

/// Drawing stroke tools.
/// Note: Variant order keeps `Pen = 0`, `Brush = 1`, `Calligraphy = 2` so any
/// earlier `.escr` files remain safely deserializable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ToolKind {
    /// Crisp, responsive fineliner / technical ink pen.
    Pen,
    /// Expressive soft ink brush with wide pressure range & velocity tapering.
    Brush,
    /// Quill-like angled broad-edge calligraphy nib with directional thick/thin contrast.
    Calligraphy,
}

impl ToolKind {
    pub fn default_width(self) -> f64 {
        match self {
            ToolKind::Pen => 3.5,
            ToolKind::Brush => 14.0,
            ToolKind::Calligraphy => 12.0,
        }
    }

    pub fn min_width(self) -> f64 {
        match self {
            ToolKind::Pen => 0.8,
            ToolKind::Brush => 2.0,
            ToolKind::Calligraphy => 2.0,
        }
    }

    pub fn max_width(self) -> f64 {
        match self {
            ToolKind::Pen => 24.0,
            ToolKind::Brush => 72.0,
            ToolKind::Calligraphy => 48.0,
        }
    }

    /// Small / Medium / Large quick size presets for each drawing tool.
    pub fn size_presets(self) -> [f64; 3] {
        match self {
            ToolKind::Pen => [2.0, 4.0, 8.0],
            ToolKind::Brush => [8.0, 16.0, 32.0],
            ToolKind::Calligraphy => [7.0, 13.0, 24.0],
        }
    }

    pub fn opacity(self) -> f32 {
        match self {
            ToolKind::Pen | ToolKind::Brush | ToolKind::Calligraphy => 1.0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct StrokeStyle {
    pub tool: ToolKind,
    pub color: Color,
    pub base_width: f64,
}

impl StrokeStyle {
    pub fn pen(color: Color, width: f64) -> Self {
        Self {
            tool: ToolKind::Pen,
            color,
            base_width: width,
        }
    }

    pub fn brush(color: Color, width: f64) -> Self {
        Self {
            tool: ToolKind::Brush,
            color,
            base_width: width,
        }
    }

    pub fn calligraphy(color: Color, width: f64) -> Self {
        Self {
            tool: ToolKind::Calligraphy,
            color,
            base_width: width,
        }
    }
}

/// Raw (stabilized) stylus sample stored in world coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct StrokePoint {
    pub x: f64,
    pub y: f64,
    /// Normalized stylus pressure in `0.0..=1.0`.
    pub pressure: f32,
    /// Stylus X tilt in `-1.0..=1.0` (0.0 if unsupported).
    pub tilt_x: f32,
    /// Stylus Y tilt in `-1.0..=1.0` (0.0 if unsupported).
    pub tilt_y: f32,
    /// Timestamp in milliseconds.
    pub time_ms: u64,
}

impl StrokePoint {
    pub fn new(x: f64, y: f64, pressure: f32, time_ms: u64) -> Self {
        Self {
            x,
            y,
            pressure: pressure.clamp(0.0, 1.0),
            tilt_x: 0.0,
            tilt_y: 0.0,
            time_ms,
        }
    }

    pub fn point(&self) -> Point {
        Point::new(self.x, self.y)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Stroke {
    pub id: ElementId,
    pub z_order: i64,
    pub style: StrokeStyle,
    pub points: Vec<StrokePoint>,
    pub bounds: Aabb,
}

impl Stroke {
    pub fn new(id: ElementId, z_order: i64, style: StrokeStyle, points: Vec<StrokePoint>) -> Self {
        let bounds = compute_stroke_bounds(&style, &points);
        Self {
            id,
            z_order,
            style,
            points,
            bounds,
        }
    }

    pub fn outline(&self) -> BezPath {
        build_stroke_outline(&self.style, &self.points)
    }

    /// Distance-based hit test against stroke segments (used by eraser).
    pub fn hit_test(&self, world_pt: Point, extra_tolerance: f64) -> bool {
        if !self.bounds.expand(extra_tolerance).intersects(&Aabb::from_point(
            world_pt.x,
            world_pt.y,
            0.0,
        )) {
            return false;
        }
        let thresh = self.style.base_width * 0.55 + extra_tolerance;
        let thresh_sq = thresh * thresh;
        if self.points.is_empty() {
            return false;
        }
        if self.points.len() == 1 {
            return self.points[0].point().distance_squared(world_pt) <= thresh_sq;
        }
        for seg in self.points.windows(2) {
            let a = seg[0].point();
            let b = seg[1].point();
            if dist_sq_to_segment(world_pt, a, b) <= thresh_sq {
                return true;
            }
        }
        false
    }
}

pub fn compute_stroke_bounds(style: &StrokeStyle, points: &[StrokePoint]) -> Aabb {
    let mut aabb = Aabb::empty();
    for p in points {
        aabb.include_point(p.x, p.y);
    }
    if aabb.is_valid() {
        let pad_mult = match style.tool {
            ToolKind::Brush => 1.7,
            ToolKind::Calligraphy => 1.15,
            ToolKind::Pen => 1.0,
        };
        aabb.expand(style.base_width * pad_mult + 1.5)
    } else {
        aabb
    }
}

/// Computes the effective calligraphy quill nib angle (in radians) from stylus
/// tilt `(tilt_x, tilt_y)`.
///
/// Holding a stylus naturally (right-handed barrel tilted toward bottom-right
/// `+x, +y` around `+45°`) places the perpendicular flat nib edge at `-45°`,
/// matching the default `-38°` italic nib and rotating 1:1 as you tilt the pen.
pub fn calligraphy_nib_angle_rad(tilt_x: f32, tilt_y: f32) -> f64 {
    let default_angle = CALLIGRAPHY_NIB_ANGLE_DEG.to_radians();
    let tilt_mag = ((tilt_x as f64).hypot(tilt_y as f64)).min(1.0);
    // Smoothstep ramp between tilt 0.12 (upright / no tilt) and 0.50 (full control).
    let t = ((tilt_mag - 0.12) / (0.50 - 0.12)).clamp(0.0, 1.0);
    let weight = t * t * (3.0 - 2.0 * t);
    if weight <= 1e-4 {
        return default_angle;
    }

    // Flat nib edge is perpendicular to the pen barrel direction.
    let target = (tilt_y as f64).atan2(tilt_x as f64) - PI * 0.5;
    // Shortest angular difference mod PI (a symmetric nib edge has 180° periodicity,
    // so flipping across ±90° never causes a sudden 180° spin).
    let mut diff = target - default_angle;
    while diff > PI * 0.5 {
        diff -= PI;
    }
    while diff < -PI * 0.5 {
        diff += PI;
    }
    default_angle + diff * weight
}

/// Computes the tilt-driven brush footprint `(major_dir, minor_dir, major_r, minor_r)`.
/// Upright (`tilt_mag <= 0.18`) is a pure circle `(r, r)`; laying the stylus flat
/// elongates the brush along the tilt direction up to ~2.1x for broad shading.
pub fn brush_tilt_ellipse(tilt_x: f32, tilt_y: f32, base_radius: f64) -> (Vec2, Vec2, f64, f64) {
    let tilt_mag = ((tilt_x as f64).hypot(tilt_y as f64)).min(1.0);
    let t = ((tilt_mag - 0.18) / (0.85 - 0.18)).clamp(0.0, 1.0);
    let smooth = t * t * (3.0 - 2.0 * t);
    if smooth <= 1e-4 {
        return (
            Vec2::new(1.0, 0.0),
            Vec2::new(0.0, 1.0),
            base_radius,
            base_radius,
        );
    }

    let angle = (tilt_y as f64).atan2(tilt_x as f64);
    let major_dir = Vec2::new(angle.cos(), angle.sin());
    let minor_dir = Vec2::new(-major_dir.y, major_dir.x);
    let major_r = base_radius * (1.0 + 1.15 * smooth);
    let minor_r = base_radius * (1.0 + 0.15 * smooth);
    (major_dir, minor_dir, major_r, minor_r)
}

/// Subtle tilt broadening multiplier for Pen (only engages on steep tilt > 0.35).
pub fn pen_tilt_width_factor(tilt_x: f32, tilt_y: f32) -> f64 {
    let tilt_mag = ((tilt_x as f64).hypot(tilt_y as f64)).min(1.0);
    let t = ((tilt_mag - 0.35) / (0.95 - 0.35)).clamp(0.0, 1.0);
    1.0 + 0.35 * (t * t)
}

/// Builds a smooth, closed variable-width outline `kurbo::BezPath` from stylus
/// samples for **Pen**, **Brush**, and **Calligraphy (Quill)**.
pub fn build_stroke_outline(style: &StrokeStyle, raw_points: &[StrokePoint]) -> BezPath {
    if raw_points.is_empty() {
        return BezPath::new();
    }

    // Filter out near-coincident duplicates so tangents stay well-defined.
    // Merge higher pressure into the kept point so an initial zero-pressure
    // tablet touchdown sample doesn't starve the stroke start.
    let mut pts: Vec<StrokePoint> = Vec::with_capacity(raw_points.len());
    let min_dist = (style.base_width * 0.06).clamp(0.15, 1.4);
    let min_dist_sq = min_dist * min_dist;
    for &p in raw_points {
        if let Some(last) = pts.last_mut() {
            let dx = p.x - last.x;
            let dy = p.y - last.y;
            if dx * dx + dy * dy < min_dist_sq {
                if p.pressure > last.pressure {
                    last.pressure = p.pressure;
                }
                continue;
            }
        }
        pts.push(p);
    }

    if pts.len() == 1 {
        return build_dot_path(style, pts[0]);
    }

    // Light pressure-aware Ramer-Douglas-Peucker simplification keeps paths compact
    // without rounding off crisp corners or subtle curve nuances.
    let eps = (style.base_width * 0.02).clamp(0.08, 0.35);
    let pts = simplify_stroke_points(&pts, eps);

    match style.tool {
        ToolKind::Calligraphy => build_calligraphy_outline(style, &pts),
        ToolKind::Pen | ToolKind::Brush => build_round_nib_outline(style, &pts),
    }
}

/// Pressure-aware Ramer-Douglas-Peucker simplification for stylus strokes.
/// Preserves points where either spatial deviation exceeds `epsilon` OR
/// pressure changes noticeably from the interpolated chord.
pub fn simplify_stroke_points(points: &[StrokePoint], epsilon: f64) -> Vec<StrokePoint> {
    if points.len() <= 3 || epsilon <= 0.0 {
        return points.to_vec();
    }
    let mut keep = vec![false; points.len()];
    keep[0] = true;
    keep[points.len() - 1] = true;
    rdp_mark(points, 0, points.len() - 1, epsilon * epsilon, &mut keep);
    points
        .iter()
        .zip(keep.iter())
        .filter_map(|(&pt, &k)| k.then_some(pt))
        .collect()
}

fn rdp_mark(pts: &[StrokePoint], start: usize, end: usize, eps_sq: f64, keep: &mut [bool]) {
    if end <= start + 1 {
        return;
    }
    let a = pts[start].point();
    let b = pts[end].point();
    let ab = b - a;
    let ab_len_sq = ab.hypot2();
    let p_start = pts[start].pressure as f64;
    let p_end = pts[end].pressure as f64;

    let mut max_score = 0.0_f64;
    let mut best_idx = start;

    for (i, pt) in pts.iter().enumerate().take(end).skip(start + 1) {
        let p = pt.point();
        let (dist_sq, t) = if ab_len_sq < 1e-9 {
            (p.distance_squared(a), 0.5)
        } else {
            let t = ((p - a).dot(ab) / ab_len_sq).clamp(0.0, 1.0);
            let proj = a + ab * t;
            (p.distance_squared(proj), t)
        };
        let expected_pressure = p_start + (p_end - p_start) * t;
        let pressure_diff = (pt.pressure as f64 - expected_pressure).abs();
        // Treat a 0.10 pressure deviation as equivalent to exceeding `epsilon`.
        let pressure_score = (pressure_diff / 0.10).powi(2) * eps_sq;
        let score = dist_sq.max(pressure_score);
        if score > max_score {
            max_score = score;
            best_idx = i;
        }
    }

    if max_score > eps_sq && best_idx > start && best_idx < end {
        keep[best_idx] = true;
        rdp_mark(pts, start, best_idx, eps_sq, keep);
        rdp_mark(pts, best_idx, end, eps_sq, keep);
    }
}

/// Pen & Brush variable-width outline builder (inspired by `perfect-freehand`,
/// extended with velocity-sensitive tapering for expressive ink brush strokes).
fn build_round_nib_outline(style: &StrokeStyle, pts: &[StrokePoint]) -> BezPath {
    let mut cum_len = Vec::with_capacity(pts.len());
    let mut speeds = Vec::with_capacity(pts.len());
    cum_len.push(0.0_f64);
    speeds.push(0.0_f64);

    let mut smooth_speed = 0.0_f64;
    for i in 1..pts.len() {
        let d = pts[i].point().distance(pts[i - 1].point());
        cum_len.push(cum_len[i - 1] + d);
        let dt = (pts[i].time_ms.saturating_sub(pts[i - 1].time_ms)).max(2) as f64;
        let inst_speed = (d / dt).min(6.0); // world units per ms
        smooth_speed = smooth_speed * 0.65 + inst_speed * 0.35;
        speeds.push(smooth_speed);
    }
    let total_len = *cum_len.last().unwrap_or(&0.0);
    if total_len < 1e-4 {
        return build_dot_path(style, pts[0]);
    }

    let (taper_start, taper_end) = match style.tool {
        // Solid, rounded start and end driven by stylus pressure & velocity
        // rather than an artificial distance taper that retroactively swells while drawing.
        ToolKind::Pen | ToolKind::Brush => (0.0, 0.0),
        ToolKind::Calligraphy => unreachable!(),
    };

    let mut left_pts: Vec<Point> = Vec::with_capacity(pts.len());
    let mut right_pts: Vec<Point> = Vec::with_capacity(pts.len());
    let mut radii: Vec<f64> = Vec::with_capacity(pts.len());
    let mut prev_dir = Vec2::new(1.0, 0.0);

    for i in 0..pts.len() {
        let curr = pts[i].point();
        let radius = compute_round_radius(
            style,
            &pts[i],
            speeds[i],
            cum_len[i],
            total_len,
            taper_start,
            taper_end,
        );
        radii.push(radius);

        let offset_for = |normal: Vec2| -> Vec2 {
            match style.tool {
                ToolKind::Brush => {
                    let (u, v, a, b) = brush_tilt_ellipse(pts[i].tilt_x, pts[i].tilt_y, radius);
                    ellipse_support(normal, u, v, a, b)
                }
                _ => normal * radius,
            }
        };

        // On sharp bends (> ~56°, e.g. 90° corners) with real leg lengths, emit a
        // crisp round nib join on the outer side and a tight crease on the inner side.
        // Ignore sub-radius micro-jitter segments so heavy-pressure slow strokes never
        // shoot normals out at wild angles.
        if i > 0 && i + 1 < pts.len() {
            let seg1 = curr - pts[i - 1].point();
            let seg2 = pts[i + 1].point() - curr;
            let len1 = seg1.hypot();
            let len2 = seg2.hypot();
            let corner_min_len = (radius * 0.65).max(1.5);
            if len1 >= corner_min_len && len2 >= corner_min_len {
                let v1 = seg1 / len1;
                let v2 = seg2 / len2;
                if v1.dot(v2) < 0.55 {
                    let n1 = Vec2::new(-v1.y, v1.x);
                    let n2 = Vec2::new(-v2.y, v2.x);
                    // For near-180° reversals where n1 + n2 cancels, sweep outward along v1.
                    let mid_n = normalize_or(n1 + n2, v1);
                    let cross = v1.x * v2.y - v1.y * v2.x;
                    if cross < 0.0 {
                        left_pts.push(curr + offset_for(n1));
                        left_pts.push(curr + offset_for(mid_n));
                        left_pts.push(curr + offset_for(n2));
                        right_pts.push(curr - offset_for(mid_n));
                    } else {
                        left_pts.push(curr + offset_for(mid_n));
                        right_pts.push(curr - offset_for(n1));
                        right_pts.push(curr - offset_for(mid_n));
                        right_pts.push(curr - offset_for(n2));
                    }
                    prev_dir = v2;
                    continue;
                }
            }
        }

        let tangent_span = (radius * 0.45).clamp(1.0, 4.0);
        let dir = chord_tangent(pts, i, prev_dir, tangent_span);
        prev_dir = dir;
        let normal = Vec2::new(-dir.y, dir.x);
        let offset = offset_for(normal);

        left_pts.push(curr + offset);
        right_pts.push(curr - offset);
    }

    let mut contour: Vec<Point> = Vec::with_capacity(left_pts.len() + right_pts.len() + 12);
    let start_span = (radii[0] * 0.5).clamp(1.0, 4.0);
    let start_dir = chord_tangent(pts, 0, Vec2::new(1.0, 0.0), start_span);
    add_cap_arc(
        &mut contour,
        pts[0].point(),
        right_pts[0],
        left_pts[0],
        -start_dir,
        5,
    );
    contour.extend_from_slice(&left_pts);
    let last_pt = pts.len() - 1;
    let end_span = (radii[last_pt] * 0.5).clamp(1.0, 4.0);
    let end_dir = chord_tangent(pts, last_pt, prev_dir, end_span);
    add_cap_arc(
        &mut contour,
        pts[last_pt].point(),
        *left_pts.last().unwrap(),
        *right_pts.last().unwrap(),
        end_dir,
        5,
    );
    for &p in right_pts.iter().rev() {
        contour.push(p);
    }

    let max_fillet = (style.base_width * 0.5).clamp(1.0, 4.5);
    smooth_closed_contour(&contour, max_fillet)
}

/// Quill-like Calligraphy outline using the exact Minkowski support function of
/// a narrow slanted italic nib ellipse. Produces crisp thick/thin directional
/// contrast and sharp diagonal quill terminals with zero self-intersection on reversals.
fn build_calligraphy_outline(style: &StrokeStyle, pts: &[StrokePoint]) -> BezPath {
    let mut cum_len = Vec::with_capacity(pts.len());
    cum_len.push(0.0_f64);
    for i in 1..pts.len() {
        cum_len.push(cum_len[i - 1] + pts[i].point().distance(pts[i - 1].point()));
    }
    let total_len = *cum_len.last().unwrap_or(&0.0);
    if total_len < 1e-4 {
        return build_dot_path(style, pts[0]);
    }

    let taper_start = (style.base_width * 0.55).min(total_len * 0.18);
    let taper_end = (style.base_width * 0.95).min(total_len * 0.25);

    let mut left_pts: Vec<Point> = Vec::with_capacity(pts.len());
    let mut right_pts: Vec<Point> = Vec::with_capacity(pts.len());
    let mut prev_dir = Vec2::new(1.0, 0.0);

    for i in 0..pts.len() {
        let curr = pts[i].point();
        let dir = smoothed_tangent(pts, i, prev_dir);
        prev_dir = dir;
        let normal = Vec2::new(-dir.y, dir.x);

        let (nib_dir, nib_perp, a, b) = quill_nib_axes(
            style,
            &pts[i],
            cum_len[i],
            total_len,
            taper_start,
            taper_end,
        );
        let support = ellipse_support(normal, nib_dir, nib_perp, a, b);
        left_pts.push(curr + support);
        right_pts.push(curr - support);
    }

    // Add crisp slanted quill terminals at the start and end of the stroke
    // by evaluating the nib ellipse support along backward (-dir_start) and
    // forward (+dir_end) directions!
    let mut contour: Vec<Point> = Vec::with_capacity(pts.len() * 2 + 8);

    let start_dir = smoothed_tangent(pts, 0, Vec2::new(1.0, 0.0));
    let (s_u, s_v, s_a, s_b) = quill_nib_axes(style, &pts[0], 0.0, total_len, taper_start, taper_end);
    let start_back = ellipse_support(-start_dir, s_u, s_v, s_a, s_b);
    contour.push(pts[0].point() + start_back);

    contour.extend_from_slice(&left_pts);

    let last = pts.len() - 1;
    let end_dir = smoothed_tangent(pts, last, prev_dir);
    let (e_u, e_v, e_a, e_b) =
        quill_nib_axes(style, &pts[last], total_len, total_len, taper_start, taper_end);
    let end_fwd = ellipse_support(end_dir, e_u, e_v, e_a, e_b);
    contour.push(pts[last].point() + end_fwd);

    for &p in right_pts.iter().rev() {
        contour.push(p);
    }

    let max_fillet = (style.base_width * 0.45).clamp(1.0, 4.0);
    smooth_closed_contour(&contour, max_fillet)
}

fn quill_nib_axes(
    style: &StrokeStyle,
    pt: &StrokePoint,
    dist_from_start: f64,
    total_len: f64,
    taper_start: f64,
    taper_end: f64,
) -> (Vec2, Vec2, f64, f64) {
    let p = (pt.pressure as f64).clamp(0.05, 1.0);
    let dist_from_end = (total_len - dist_from_start).max(0.0);
    let s_fac = if taper_start > 1e-4 {
        (dist_from_start / taper_start).clamp(0.45, 1.0)
    } else {
        1.0
    };
    let e_fac = if taper_end > 1e-4 {
        (dist_from_end / taper_end).clamp(0.32, 1.0)
    } else {
        1.0
    };
    let taper = s_fac.min(e_fac);

    // Subtle nib-flex response to pressure + slight broadening when tilted flatter.
    let flex = 0.55 + 0.85 * p.powf(0.9);
    let tilt_mag = ((pt.tilt_x as f64).hypot(pt.tilt_y as f64)).min(1.0);
    let tilt_broaden = 1.0 + 0.25 * ((tilt_mag - 0.30) / 0.70).clamp(0.0, 1.0);
    let a = (style.base_width * 0.5 * flex * tilt_broaden * taper).max(0.6);
    // Razor-thin minor edge (~14% of major width) for crisp calligraphic hairlines.
    let b = (a * 0.14).max(0.28);

    let angle = calligraphy_nib_angle_rad(pt.tilt_x, pt.tilt_y);
    let nib_dir = Vec2::new(angle.cos(), angle.sin());
    let nib_perp = Vec2::new(-nib_dir.y, nib_dir.x);
    (nib_dir, nib_perp, a, b)
}

/// Exact Minkowski support vector of an ellipse with axes `(nib_dir * a, nib_perp * b)`
/// in outward direction `dir`.
fn ellipse_support(dir: Vec2, nib_dir: Vec2, nib_perp: Vec2, a: f64, b: f64) -> Vec2 {
    let nu = dir.dot(nib_dir);
    let nv = dir.dot(nib_perp);
    let denom = ((a * nu).hypot(b * nv)).max(1e-6);
    nib_dir * ((a * a * nu) / denom) + nib_perp * ((b * b * nv) / denom)
}

fn compute_round_radius(
    style: &StrokeStyle,
    pt: &StrokePoint,
    speed: f64,
    dist_from_start: f64,
    total_len: f64,
    taper_start: f64,
    taper_end: f64,
) -> f64 {
    let p = (pt.pressure as f64).clamp(0.03, 1.0);
    let dist_from_end = (total_len - dist_from_start).max(0.0);

    let (start_min, end_min) = match style.tool {
        ToolKind::Pen | ToolKind::Brush => (1.0, 1.0),
        ToolKind::Calligraphy => (0.4, 0.3),
    };

    let start_factor = if taper_start > 1e-4 {
        (dist_from_start / taper_start).clamp(start_min, 1.0)
    } else {
        1.0
    };
    let end_factor = if taper_end > 1e-4 {
        (dist_from_end / taper_end).clamp(end_min, 1.0)
    } else {
        1.0
    };
    let taper = start_factor.min(end_factor);

    match style.tool {
        ToolKind::Pen => {
            // Expressive ink pen: solid round start (no artificial taper) with
            // clear, responsive stylus pressure width modulation (~0.45x..1.56x).
            let pressure_curve = 0.38 + 1.18 * p.powf(0.95);
            let tilt_factor = pen_tilt_width_factor(pt.tilt_x, pt.tilt_y);
            (style.base_width * 0.5 * pressure_curve * tilt_factor * taper).max(0.35)
        }
        ToolKind::Brush => {
            // Expressive sumi/ink brush: light touch stays whisper-thin, firm press
            // blooms richly, and fast flicks naturally thin out.
            let pressure_curve = 0.12 + 1.48 * p.powf(1.15);
            let velocity_factor = (1.06 - speed * 0.14).clamp(0.72, 1.06);
            (style.base_width * 0.5 * pressure_curve * velocity_factor * taper).max(0.22)
        }
        ToolKind::Calligraphy => unreachable!(),
    }
}

fn build_dot_path(style: &StrokeStyle, pt: StrokePoint) -> BezPath {
    let p = (pt.pressure as f64).clamp(0.15, 1.0);
    let c = pt.point();
    let mut path = BezPath::new();

    match style.tool {
        ToolKind::Calligraphy => {
            let (u, v, a, b) = quill_nib_axes(style, &pt, 1.0, 2.0, 0.0, 0.0);
            let steps = 14;
            for i in 0..steps {
                let t = (i as f64 / steps as f64) * 2.0 * PI;
                let offset = u * (t.cos() * a) + v * (t.sin() * b);
                let q = c + offset;
                if i == 0 {
                    path.move_to(q);
                } else {
                    path.line_to(q);
                }
            }
            path.close_path();
        }
        ToolKind::Pen | ToolKind::Brush => {
            let r = match style.tool {
                ToolKind::Pen => {
                    let tilt_factor = pen_tilt_width_factor(pt.tilt_x, pt.tilt_y);
                    (style.base_width * 0.5 * (0.38 + 1.18 * p.powf(0.95)) * tilt_factor).max(0.4)
                }
                ToolKind::Brush => (style.base_width * 0.5 * (0.15 + 1.35 * p.powf(1.15))).max(0.4),
                ToolKind::Calligraphy => unreachable!(),
            };
            let steps = 12;
            for i in 0..steps {
                let a = (i as f64 / steps as f64) * 2.0 * PI;
                let q = Point::new(c.x + a.cos() * r, c.y + a.sin() * r);
                if i == 0 {
                    path.move_to(q);
                } else {
                    path.line_to(q);
                }
            }
            path.close_path();
        }
    }
    path
}

fn smoothed_tangent(pts: &[StrokePoint], i: usize, prev_dir: Vec2) -> Vec2 {
    let curr = pts[i].point();
    if i == 0 {
        normalize_or(pts[1].point() - curr, prev_dir)
    } else if i + 1 == pts.len() {
        normalize_or(curr - pts[i - 1].point(), prev_dir)
    } else {
        let v1 = normalize_or(curr - pts[i - 1].point(), prev_dir);
        let v2 = normalize_or(pts[i + 1].point() - curr, v1);
        normalize_or(v1 + v2, v2)
    }
}

/// Computes a noise-resistant tangent at `pts[i]` by looking backward and forward
/// until the chord distance reaches at least `span`.
fn chord_tangent(pts: &[StrokePoint], i: usize, prev_dir: Vec2, span: f64) -> Vec2 {
    let curr = pts[i].point();
    let span_sq = span * span;

    let mut b = i;
    while b > 0 && pts[b].point().distance_squared(curr) < span_sq {
        b -= 1;
    }
    let mut f = i;
    while f + 1 < pts.len() && pts[f].point().distance_squared(curr) < span_sq {
        f += 1;
    }

    if b == i && f == i {
        return prev_dir;
    }
    if b == i {
        normalize_or(pts[f].point() - curr, prev_dir)
    } else if f == i {
        normalize_or(curr - pts[b].point(), prev_dir)
    } else {
        let v1 = normalize_or(curr - pts[b].point(), prev_dir);
        let v2 = normalize_or(pts[f].point() - curr, v1);
        normalize_or(v1 + v2, v2)
    }
}

/// Builds a corner-preserving smooth closed `BezPath` from `contour`.
/// Gentle curve segments use clamped quadratic Bézier fillets (capped at `max_fillet`
/// so long straight segments never bow or melt away from corners), while sharp turns
/// (`> ~48°`, such as 90° corners) stay crisp.
fn smooth_closed_contour(contour: &[Point], max_fillet: f64) -> BezPath {
    let mut path = BezPath::new();
    let n = contour.len();
    if n < 3 {
        return path;
    }

    let mut started = false;
    for i in 0..n {
        let prev = contour[(i + n - 1) % n];
        let curr = contour[i];
        let next = contour[(i + 1) % n];

        let vin = curr - prev;
        let vout = next - curr;
        let len_in = vin.hypot();
        let len_out = vout.hypot();
        if len_in < 1e-6 || len_out < 1e-6 {
            continue;
        }
        let d_in = vin / len_in;
        let d_out = vout / len_out;
        let cos_turn = d_in.dot(d_out);

        if cos_turn < 0.68 {
            // Sharp corner: preserve the exact vertex without cutting/rounding it off.
            if !started {
                path.move_to(curr);
                started = true;
            } else {
                path.line_to(curr);
            }
        } else {
            // Gentle curve: clamp quadratic fillet inset so long straight runs stay straight.
            let in_off = (len_in * 0.48).min(max_fillet);
            let out_off = (len_out * 0.48).min(max_fillet);
            let p_in = curr - d_in * in_off;
            let p_out = curr + d_out * out_off;
            if !started {
                path.move_to(p_in);
                started = true;
            } else {
                path.line_to(p_in);
            }
            path.quad_to(curr, p_out);
        }
    }
    if started {
        path.close_path();
    }
    path
}

fn add_cap_arc(
    out: &mut Vec<Point>,
    center: Point,
    from: Point,
    to: Point,
    outward_dir: Vec2,
    steps: usize,
) {
    let v_from = from - center;
    let v_to = to - center;
    let r = (v_from.hypot() + v_to.hypot()) * 0.5;
    if r < 1e-4 {
        return;
    }
    let a0 = v_from.y.atan2(v_from.x);
    let mut da = v_to.y.atan2(v_to.x) - a0;
    while da <= -PI {
        da += 2.0 * PI;
    }
    while da > PI {
        da -= 2.0 * PI;
    }
    // Always sweep *outward* away from the stroke body so caps never fold inward
    // and create self-intersecting white holes at stroke start/end.
    let mid_a = a0 + da * 0.5;
    let mid_dir = Vec2::new(mid_a.cos(), mid_a.sin());
    if mid_dir.dot(outward_dir) < 0.0 {
        da = if da >= 0.0 { da - 2.0 * PI } else { da + 2.0 * PI };
    }
    for s in 1..steps {
        let t = s as f64 / steps as f64;
        let a = a0 + da * t;
        out.push(Point::new(center.x + a.cos() * r, center.y + a.sin() * r));
    }
}

fn normalize_or(v: Vec2, fallback: Vec2) -> Vec2 {
    let len = v.hypot();
    if len > 1e-6 { v / len } else { fallback }
}

fn dist_sq_to_segment(p: Point, a: Point, b: Point) -> f64 {
    let ab = b - a;
    let len_sq = ab.hypot2();
    if len_sq < 1e-9 {
        return p.distance_squared(a);
    }
    let t = ((p - a).dot(ab) / len_sq).clamp(0.0, 1.0);
    let proj = a + ab * t;
    p.distance_squared(proj)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pen_brush_and_calligraphy_outlines_are_non_empty() {
        let pts = vec![
            StrokePoint::new(0.0, 0.0, 0.3, 0),
            StrokePoint::new(10.0, 4.0, 0.6, 8),
            StrokePoint::new(22.0, 12.0, 0.9, 16),
            StrokePoint::new(35.0, 16.0, 0.4, 24),
        ];
        let pen_path = build_stroke_outline(&StrokeStyle::pen(Color::rgb(0, 0, 0), 4.0), &pts);
        assert!(pen_path.elements().len() > 6);

        let brush_path =
            build_stroke_outline(&StrokeStyle::brush(Color::rgb(20, 40, 80), 16.0), &pts);
        assert!(brush_path.elements().len() > 6);

        let quill_path = build_stroke_outline(
            &StrokeStyle::calligraphy(Color::rgb(120, 30, 30), 14.0),
            &pts,
        );
        assert!(quill_path.elements().len() > 6);
    }

    #[test]
    fn single_point_stroke_builds_dot() {
        let pts = vec![StrokePoint::new(15.0, 25.0, 0.7, 0)];
        let pen_dot = build_stroke_outline(&StrokeStyle::pen(Color::rgb(0, 0, 0), 4.0), &pts);
        assert!(pen_dot.elements().len() >= 12);

        let quill_dot =
            build_stroke_outline(&StrokeStyle::calligraphy(Color::rgb(0, 0, 0), 12.0), &pts);
        assert!(quill_dot.elements().len() >= 14);
    }

    #[test]
    fn tilt_modulates_quill_angle_brush_ellipse_and_pen_width() {
        // Upright stylus uses default quill angle, round brush, and 1.0x pen width.
        let default_ang = CALLIGRAPHY_NIB_ANGLE_DEG.to_radians();
        assert!((calligraphy_nib_angle_rad(0.0, 0.0) - default_ang).abs() < 1e-6);
        let (_, _, br_a, br_b) = brush_tilt_ellipse(0.0, 0.0, 10.0);
        assert!((br_a - 10.0).abs() < 1e-6 && (br_b - 10.0).abs() < 1e-6);
        assert!((pen_tilt_width_factor(0.0, 0.0) - 1.0).abs() < 1e-6);

        // Strong tilt rotates quill nib, elongates brush into an oval, and gently widens pen.
        let tilted_ang = calligraphy_nib_angle_rad(0.8, 0.0);
        assert!((tilted_ang - default_ang).abs() > 0.2);
        let (_, _, tb_a, tb_b) = brush_tilt_ellipse(0.8, 0.2, 10.0);
        assert!(tb_a > tb_b * 1.5);
        assert!(pen_tilt_width_factor(0.8, 0.2) > 1.15);
    }

    #[test]
    fn rdp_simplification_reduces_dense_collinear_points_and_preserves_pressure_peaks() {
        let mut pts = Vec::new();
        for i in 0..100 {
            let pressure = if i == 50 { 0.95 } else { 0.5 };
            pts.push(StrokePoint::new(i as f64 * 2.0, 10.0, pressure, i * 4));
        }
        let simplified = simplify_stroke_points(&pts, 0.25);
        assert!(simplified.len() < 12, "got {} points", simplified.len());
        assert!(
            simplified.iter().any(|p| (p.pressure - 0.95).abs() < 1e-4),
            "must preserve sharp pressure peak"
        );
    }

    #[test]
    fn pen_stroke_starts_solid_and_responds_strongly_to_pressure() {
        let style = StrokeStyle::pen(Color::rgb(20, 20, 20), 8.0);
        let light_pt = StrokePoint::new(0.0, 0.0, 0.10, 0);
        let firm_pt = StrokePoint::new(50.0, 0.0, 0.95, 20);
        let r_light = compute_round_radius(&style, &light_pt, 0.0, 0.0, 100.0, 0.0, 0.0);
        let r_firm = compute_round_radius(&style, &firm_pt, 0.0, 50.0, 100.0, 0.0, 0.0);
        assert!(
            r_light >= style.base_width * 0.22,
            "pen start radius should stay solid (>= 44% width), got {r_light}"
        );
        assert!(
            r_firm > r_light * 2.5,
            "firm pressure ({r_firm}) must be clearly thicker than light pressure ({r_light})"
        );

        // Verify start and end caps bow *outward* past (0, 0) and (100, 0), never folding inward.
        let outline = build_stroke_outline(
            &style,
            &[
                StrokePoint::new(0.0, 0.0, 0.7, 0),
                StrokePoint::new(100.0, 0.0, 0.7, 20),
            ],
        );
        let bbox = kurbo::Shape::bounding_box(&outline);
        assert!(bbox.x0 < -2.5, "start cap must bow outward past x=0, got {}", bbox.x0);
        assert!(bbox.x1 > 102.5, "end cap must bow outward past x=100, got {}", bbox.x1);
    }

    #[test]
    fn ninety_degree_corner_stays_crisp_instead_of_rounding_into_large_arc() {
        let style = StrokeStyle::pen(Color::rgb(20, 20, 20), 4.0);
        let outline = build_stroke_outline(
            &style,
            &[
                StrokePoint::new(0.0, 0.0, 0.6, 0),
                StrokePoint::new(100.0, 0.0, 0.6, 20),
                StrokePoint::new(100.0, 100.0, 0.6, 40),
            ],
        );
        // The outline must reach right up to the (100, 0) corner (within ~2.5 units of (100, 0)),
        // NOT melt inward into a 50-unit rounded arc!
        let mut min_dist_to_corner = f64::INFINITY;
        kurbo::flatten(outline.elements().iter().copied(), 0.25, |el| {
            let p = match el {
                kurbo::PathEl::MoveTo(p) | kurbo::PathEl::LineTo(p) => p,
                _ => return,
            };
            let d = p.distance(Point::new(100.0, 0.0));
            if d < min_dist_to_corner {
                min_dist_to_corner = d;
            }
        });
        assert!(
            min_dist_to_corner < 3.0,
            "90-deg corner must stay crisp near (100, 0), closest outline point was {min_dist_to_corner}"
        );
    }

    #[test]
    fn brush_stroke_has_no_artificial_start_or_end_taper() {
        let style = StrokeStyle::brush(Color::rgb(20, 20, 20), 16.0);
        let pt = StrokePoint::new(0.0, 0.0, 0.65, 0);
        let r_start = compute_round_radius(&style, &pt, 0.0, 0.0, 100.0, 0.0, 0.0);
        let r_mid = compute_round_radius(&style, &pt, 0.0, 50.0, 100.0, 0.0, 0.0);
        let r_end = compute_round_radius(&style, &pt, 0.0, 100.0, 100.0, 0.0, 0.0);
        assert!(
            (r_start - r_mid).abs() < 1e-6 && (r_end - r_mid).abs() < 1e-6,
            "brush radius must not artificially taper at start/end: start={r_start}, mid={r_mid}, end={r_end}"
        );

        let short_outline = build_stroke_outline(
            &style,
            &[
                StrokePoint::new(0.0, 0.0, 0.65, 0),
                StrokePoint::new(20.0, 0.0, 0.65, 20),
            ],
        );
        let long_outline = build_stroke_outline(
            &style,
            &[
                StrokePoint::new(0.0, 0.0, 0.65, 0),
                StrokePoint::new(20.0, 0.0, 0.65, 20),
                StrokePoint::new(200.0, 0.0, 0.65, 200),
            ],
        );
        let short_bbox = kurbo::Shape::bounding_box(&short_outline);
        let long_bbox = kurbo::Shape::bounding_box(&long_outline);
        assert!(
            short_bbox.x0 < -5.0 && short_bbox.x1 > 25.0,
            "brush caps must stay full-width and bow outward, got x0={}, x1={}",
            short_bbox.x0,
            short_bbox.x1
        );
        assert!(
            (short_bbox.y0 - long_bbox.y0).abs() < 1.5 && (short_bbox.y1 - long_bbox.y1).abs() < 1.5,
            "extending brush stroke must not retroactively fatten earlier segment: short=({}, {}), long=({}, {})",
            short_bbox.y0,
            short_bbox.y1,
            long_bbox.y0,
            long_bbox.y1
        );
    }

    #[test]
    fn heavy_pressure_jitter_does_not_spike_or_twist_outline() {
        let style = StrokeStyle::brush(Color::rgb(20, 20, 20), 8.0);
        // Simulate slow heavy-pressure motion with sub-radius micro-wiggles and a tiny lift-off twitch.
        let mut pts = Vec::new();
        for i in 0..30 {
            let x = i as f64 * 0.6;
            let y = if i % 2 == 0 { 0.25 } else { -0.25 };
            pts.push(StrokePoint::new(x, y, 0.9, i * 8));
        }
        pts.push(StrokePoint::new(17.42, -0.35, 0.5, 248));

        let outline = build_stroke_outline(&style, &pts);
        let bbox = kurbo::Shape::bounding_box(&outline);
        let max_expected_r = style.base_width * 0.5 * (0.12 + 1.48 * 0.9_f64.powf(1.15)) * 1.06;
        assert!(
            bbox.y0 >= -(max_expected_r + 0.6) && bbox.y1 <= max_expected_r + 0.6,
            "heavy-pressure jitter must stay bounded around ±{max_expected_r:.2}, got y=({:.2}, {:.2})",
            bbox.y0,
            bbox.y1
        );
        assert!(
            bbox.x0 >= -(max_expected_r + 0.6) && bbox.x1 <= 17.4 + max_expected_r + 0.6,
            "end caps must not shoot out obliquely, got x=({:.2}, {:.2})",
            bbox.x0,
            bbox.x1
        );
    }
}
