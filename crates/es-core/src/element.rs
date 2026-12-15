// SPDX-License-Identifier: ISC

use kurbo::{BezPath, Point, Rect, Vec2};
use serde::{Deserialize, Serialize};

use crate::color::{Color, ShadeMode};
use crate::stroke::{Stroke, compute_stroke_bounds};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ElementId(pub i64);

/// Axis-aligned bounding box in world coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Aabb {
    pub min_x: f64,
    pub min_y: f64,
    pub max_x: f64,
    pub max_y: f64,
}

impl Aabb {
    pub fn empty() -> Self {
        Self {
            min_x: f64::INFINITY,
            min_y: f64::INFINITY,
            max_x: f64::NEG_INFINITY,
            max_y: f64::NEG_INFINITY,
        }
    }

    pub fn from_point(x: f64, y: f64, pad: f64) -> Self {
        Self {
            min_x: x - pad,
            min_y: y - pad,
            max_x: x + pad,
            max_y: y + pad,
        }
    }

    pub fn is_valid(&self) -> bool {
        self.min_x <= self.max_x && self.min_y <= self.max_y && self.min_x.is_finite()
    }

    pub fn include_point(&mut self, x: f64, y: f64) {
        if x < self.min_x {
            self.min_x = x;
        }
        if y < self.min_y {
            self.min_y = y;
        }
        if x > self.max_x {
            self.max_x = x;
        }
        if y > self.max_y {
            self.max_y = y;
        }
    }

    pub fn expand(&self, margin: f64) -> Self {
        Self {
            min_x: self.min_x - margin,
            min_y: self.min_y - margin,
            max_x: self.max_x + margin,
            max_y: self.max_y + margin,
        }
    }

    pub fn union(&self, other: &Self) -> Self {
        if !self.is_valid() {
            return *other;
        }
        if !other.is_valid() {
            return *self;
        }
        Self {
            min_x: self.min_x.min(other.min_x),
            min_y: self.min_y.min(other.min_y),
            max_x: self.max_x.max(other.max_x),
            max_y: self.max_y.max(other.max_y),
        }
    }

    pub fn intersects(&self, other: &Self) -> bool {
        self.min_x <= other.max_x
            && self.max_x >= other.min_x
            && self.min_y <= other.max_y
            && self.max_y >= other.min_y
    }

    /// Returns `true` when `other` is completely contained inside `self`.
    pub fn contains_aabb(&self, other: &Self) -> bool {
        self.is_valid()
            && other.is_valid()
            && other.min_x >= self.min_x
            && other.max_x <= self.max_x
            && other.min_y >= self.min_y
            && other.max_y <= self.max_y
    }

    pub fn contains_point(&self, x: f64, y: f64) -> bool {
        x >= self.min_x && x <= self.max_x && y >= self.min_y && y <= self.max_y
    }

    pub fn width(&self) -> f64 {
        (self.max_x - self.min_x).max(0.0)
    }

    pub fn height(&self) -> f64 {
        (self.max_y - self.min_y).max(0.0)
    }

    pub fn center(&self) -> Point {
        Point::new((self.min_x + self.max_x) * 0.5, (self.min_y + self.max_y) * 0.5)
    }

    pub fn to_kurbo_rect(&self) -> Rect {
        Rect::new(self.min_x, self.min_y, self.max_x, self.max_y)
    }

    pub fn from_kurbo_rect(r: Rect) -> Self {
        Self {
            min_x: r.x0,
            min_y: r.y0,
            max_x: r.x1,
            max_y: r.y1,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AssetKind {
    Image,
    Svg,
}

/// An imported raster image or SVG placed on the infinite canvas.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AssetPlacement {
    pub id: ElementId,
    pub z_order: i64,
    /// Content-addressed BLAKE3 hash into the `assets` table.
    pub asset_hash: String,
    pub kind: AssetKind,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    /// Clockwise rotation in radians around the asset's center.
    #[serde(default)]
    pub rotation: f64,
}

impl AssetPlacement {
    pub fn center(&self) -> Point {
        Point::new(self.x + self.width * 0.5, self.y + self.height * 0.5)
    }

    pub fn bounds(&self) -> Aabb {
        if self.rotation.abs() < 1e-6 {
            return Aabb {
                min_x: self.x,
                min_y: self.y,
                max_x: self.x + self.width,
                max_y: self.y + self.height,
            };
        }
        let c = self.center();
        let hw = self.width * 0.5;
        let hh = self.height * 0.5;
        let (sin, cos) = self.rotation.sin_cos();
        let mut aabb = Aabb::empty();
        for (lx, ly) in [(-hw, -hh), (hw, -hh), (hw, hh), (-hw, hh)] {
            let wx = c.x + lx * cos - ly * sin;
            let wy = c.y + lx * sin + ly * cos;
            aabb.include_point(wx, wy);
        }
        aabb
    }

    pub fn hit_test(&self, world_pt: Point, tolerance: f64) -> bool {
        let c = self.center();
        let dx = world_pt.x - c.x;
        let dy = world_pt.y - c.y;
        let (sin, cos) = (-self.rotation).sin_cos();
        let lx = dx * cos - dy * sin;
        let ly = dx * sin + dy * cos;
        lx.abs() <= self.width * 0.5 + tolerance && ly.abs() <= self.height * 0.5 + tolerance
    }
}

/// Shade provenance for a `FillShape` produced by the Darken or Brighten brush.
/// Tracks the direction and original base color so repeated Darken/Brighten strokes
/// unify into a single uniform shade without double-shading, while the opposite
/// brush restores the exact original base color.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct FillShade {
    pub mode: ShadeMode,
    pub base_color: Color,
}

/// A closed vector filled region created by the Fill (paint bucket) tool.
/// Stored as one or more world-space polygon contours rendered with the
/// `EvenOdd` fill rule so interior holes stay transparent.
#[derive(Debug, Clone, PartialEq)]
pub struct FillShape {
    pub id: ElementId,
    pub z_order: i64,
    pub color: Color,
    /// Outer boundary and any interior hole contours in world coordinates.
    pub contours: Vec<Vec<[f64; 2]>>,
    pub bounds: Aabb,
    /// `Some` when this fill region was darkened or brightened from `base_color`.
    pub shade: Option<FillShade>,
}

impl FillShape {
    pub fn new(id: ElementId, z_order: i64, color: Color, contours: Vec<Vec<[f64; 2]>>) -> Self {
        Self::new_with_shade(id, z_order, color, contours, None)
    }

    pub fn new_with_shade(
        id: ElementId,
        z_order: i64,
        color: Color,
        contours: Vec<Vec<[f64; 2]>>,
        shade: Option<FillShade>,
    ) -> Self {
        let bounds = compute_contours_bounds(&contours);
        Self {
            id,
            z_order,
            color,
            contours,
            bounds,
            shade,
        }
    }

    /// Computes the target `(color, shade)` when applying `mode` to this fill.
    ///
    /// - Base fill (`shade == None`): transitions to `Darkened` or `Brightened`.
    /// - Already shaded in `mode`'s direction: returns `None` (uniform shade, no double-shading).
    /// - Shaded in the opposite direction: restores cleanly to the original `base_color` (`None`).
    pub fn next_shade_state(&self, mode: ShadeMode) -> Option<(Color, Option<FillShade>)> {
        match self.shade {
            None => {
                let new_color = self.color.shaded(mode);
                if new_color == self.color {
                    None
                } else {
                    Some((
                        new_color,
                        Some(FillShade {
                            mode,
                            base_color: self.color,
                        }),
                    ))
                }
            }
            Some(existing) if existing.mode == mode => None,
            Some(existing) => {
                if existing.base_color == self.color {
                    None
                } else {
                    Some((existing.base_color, None))
                }
            }
        }
    }

    pub fn recompute_bounds(&mut self) {
        self.bounds = compute_contours_bounds(&self.contours);
    }

    /// Builds a closed `kurbo::BezPath` containing all contours for GPU fill and SVG export.
    pub fn outline(&self) -> BezPath {
        let mut path = BezPath::new();
        for ring in &self.contours {
            if ring.len() < 3 {
                continue;
            }
            path.move_to(Point::new(ring[0][0], ring[0][1]));
            for p in &ring[1..] {
                path.line_to(Point::new(p[0], p[1]));
            }
            path.close_path();
        }
        path
    }

    /// Approximate unsigned world-space area (even-odd difference between outer and hole rings).
    pub fn approx_area(&self) -> f64 {
        let mut areas: Vec<f64> = self
            .contours
            .iter()
            .filter(|r| r.len() >= 3)
            .map(|r| polygon_abs_area(r))
            .collect();
        if areas.is_empty() {
            return 0.0;
        }
        areas.sort_by(|a, b| b.total_cmp(a));
        let mut total = areas[0];
        for hole in &areas[1..] {
            total = (total - *hole).max(0.0);
        }
        total
    }

    /// Exact even-odd point-in-polygon check plus optional edge tolerance for
    /// easy selection/erasing of narrow filled regions.
    pub fn hit_test(&self, world_pt: Point, tolerance: f64) -> bool {
        if !self.bounds.is_valid()
            || !self
                .bounds
                .expand(tolerance)
                .contains_point(world_pt.x, world_pt.y)
        {
            return false;
        }
        if point_in_contours_even_odd(&self.contours, world_pt) {
            return true;
        }
        if tolerance <= 0.0 {
            return false;
        }
        let tol_sq = tolerance * tolerance;
        for ring in &self.contours {
            let n = ring.len();
            if n < 2 {
                continue;
            }
            for i in 0..n {
                let a = ring[i];
                let b = ring[(i + 1) % n];
                if dist_sq_to_segment(world_pt.x, world_pt.y, a[0], a[1], b[0], b[1]) <= tol_sq {
                    return true;
                }
            }
        }
        false
    }
}

pub fn compute_contours_bounds(contours: &[Vec<[f64; 2]>]) -> Aabb {
    let mut aabb = Aabb::empty();
    for ring in contours {
        for &[x, y] in ring {
            aabb.include_point(x, y);
        }
    }
    aabb
}

fn polygon_abs_area(ring: &[[f64; 2]]) -> f64 {
    let n = ring.len();
    if n < 3 {
        return 0.0;
    }
    let mut sum = 0.0;
    for i in 0..n {
        let a = ring[i];
        let b = ring[(i + 1) % n];
        sum += a[0] * b[1] - b[0] * a[1];
    }
    (sum * 0.5).abs()
}

fn point_in_contours_even_odd(contours: &[Vec<[f64; 2]>], pt: Point) -> bool {
    let mut inside = false;
    for ring in contours {
        let n = ring.len();
        if n < 3 {
            continue;
        }
        let mut j = n - 1;
        for i in 0..n {
            let xi = ring[i][0];
            let yi = ring[i][1];
            let xj = ring[j][0];
            let yj = ring[j][1];
            let intersects = ((yi > pt.y) != (yj > pt.y))
                && (pt.x < (xj - xi) * (pt.y - yi) / (yj - yi) + xi);
            if intersects {
                inside = !inside;
            }
            j = i;
        }
    }
    inside
}

fn dist_sq_to_segment(px: f64, py: f64, ax: f64, ay: f64, bx: f64, by: f64) -> f64 {
    let dx = bx - ax;
    let dy = by - ay;
    let len_sq = dx * dx + dy * dy;
    if len_sq < 1e-12 {
        let ex = px - ax;
        let ey = py - ay;
        return ex * ex + ey * ey;
    }
    let t = (((px - ax) * dx + (py - ay) * dy) / len_sq).clamp(0.0, 1.0);
    let cx = ax + t * dx;
    let cy = ay + t * dy;
    let ex = px - cx;
    let ey = py - cy;
    ex * ex + ey * ey
}

/// Unified canvas element stored in SQLite and indexed in the spatial R-tree.
/// Serialized via `ElementWire` so unshaded fills stay byte-identical to v1 `.escr`
/// files while shaded fills persist their `FillShade` metadata compatibly.
#[derive(Debug, Clone, PartialEq)]
pub enum Element {
    Stroke(Stroke),
    Asset(AssetPlacement),
    Fill(FillShape),
}

#[derive(Serialize, Deserialize)]
struct FillShapeWireV1 {
    id: ElementId,
    z_order: i64,
    color: Color,
    contours: Vec<Vec<[f64; 2]>>,
    bounds: Aabb,
}

/// Wire format for `Element`.
/// NOTE: Append new variants at the end to preserve `postcard` compatibility.
#[derive(Serialize, Deserialize)]
enum ElementWire {
    Stroke(Stroke),
    Asset(AssetPlacement),
    Fill(FillShapeWireV1),
    ShadedFill(FillShapeWireV1, FillShade),
}

impl Serialize for Element {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let wire = match self {
            Element::Stroke(s) => ElementWire::Stroke(s.clone()),
            Element::Asset(a) => ElementWire::Asset(a.clone()),
            Element::Fill(f) => {
                let v1 = FillShapeWireV1 {
                    id: f.id,
                    z_order: f.z_order,
                    color: f.color,
                    contours: f.contours.clone(),
                    bounds: f.bounds,
                };
                match f.shade {
                    None => ElementWire::Fill(v1),
                    Some(shade) => ElementWire::ShadedFill(v1, shade),
                }
            }
        };
        wire.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for Element {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let wire = ElementWire::deserialize(deserializer)?;
        Ok(match wire {
            ElementWire::Stroke(s) => Element::Stroke(s),
            ElementWire::Asset(a) => Element::Asset(a),
            ElementWire::Fill(v1) => Element::Fill(FillShape {
                id: v1.id,
                z_order: v1.z_order,
                color: v1.color,
                contours: v1.contours,
                bounds: v1.bounds,
                shade: None,
            }),
            ElementWire::ShadedFill(v1, shade) => Element::Fill(FillShape {
                id: v1.id,
                z_order: v1.z_order,
                color: v1.color,
                contours: v1.contours,
                bounds: v1.bounds,
                shade: Some(shade),
            }),
        })
    }
}

impl Element {
    pub fn id(&self) -> ElementId {
        match self {
            Element::Stroke(s) => s.id,
            Element::Asset(a) => a.id,
            Element::Fill(f) => f.id,
        }
    }

    pub fn z_order(&self) -> i64 {
        match self {
            Element::Stroke(s) => s.z_order,
            Element::Asset(a) => a.z_order,
            Element::Fill(f) => f.z_order,
        }
    }

    pub fn bounds(&self) -> Aabb {
        match self {
            Element::Stroke(s) => s.bounds,
            Element::Asset(a) => a.bounds(),
            Element::Fill(f) => f.bounds,
        }
    }

    pub fn hit_test(&self, world_pt: Point, tolerance: f64) -> bool {
        match self {
            Element::Stroke(s) => s.hit_test(world_pt, tolerance),
            Element::Asset(a) => a.hit_test(world_pt, tolerance),
            Element::Fill(f) => f.hit_test(world_pt, tolerance),
        }
    }

    /// Returns a copy of this element transformed around `pivot` by scale,
    /// rotation (radians), and translation in world coordinates.
    pub fn transformed(
        &self,
        pivot: Point,
        translate: Vec2,
        scale_x: f64,
        scale_y: f64,
        rotation_rad: f64,
    ) -> Self {
        let (sin, cos) = rotation_rad.sin_cos();
        let xform_pt = |p: Point| -> Point {
            let rx = (p.x - pivot.x) * scale_x;
            let ry = (p.y - pivot.y) * scale_y;
            Point::new(
                pivot.x + rx * cos - ry * sin + translate.x,
                pivot.y + rx * sin + ry * cos + translate.y,
            )
        };

        match self {
            Element::Stroke(s) => {
                let mut out = s.clone();
                let width_scale = ((scale_x.abs() + scale_y.abs()) * 0.5).clamp(0.05, 50.0);
                out.style.base_width = (out.style.base_width * width_scale).clamp(0.4, 256.0);
                for pt in &mut out.points {
                    let np = xform_pt(Point::new(pt.x, pt.y));
                    pt.x = np.x;
                    pt.y = np.y;
                }
                out.bounds = compute_stroke_bounds(&out.style, &out.points);
                Element::Stroke(out)
            }
            Element::Asset(a) => {
                let mut out = a.clone();
                let new_c = xform_pt(a.center());
                out.width = (a.width * scale_x.abs()).max(8.0);
                out.height = (a.height * scale_y.abs()).max(8.0);
                out.x = new_c.x - out.width * 0.5;
                out.y = new_c.y - out.height * 0.5;
                out.rotation = a.rotation + rotation_rad;
                Element::Asset(out)
            }
            Element::Fill(f) => {
                let mut out = f.clone();
                for ring in &mut out.contours {
                    for pt in ring {
                        let np = xform_pt(Point::new(pt[0], pt[1]));
                        pt[0] = np.x;
                        pt[1] = np.y;
                    }
                }
                out.recompute_bounds();
                Element::Fill(out)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::color::Color;
    use crate::stroke::{StrokePoint, StrokeStyle};

    #[test]
    fn element_transform_moves_rotates_and_scales_stroke() {
        let s = Stroke::new(
            ElementId(1),
            1,
            StrokeStyle::pen(Color::rgb(0, 0, 0), 4.0),
            vec![
                StrokePoint::new(0.0, 0.0, 0.5, 0),
                StrokePoint::new(10.0, 0.0, 0.5, 10),
            ],
        );
        let elem = Element::Stroke(s);
        let moved = elem.transformed(
            Point::new(0.0, 0.0),
            Vec2::new(50.0, 20.0),
            2.0,
            2.0,
            std::f64::consts::FRAC_PI_2,
        );
        if let Element::Stroke(st) = moved {
            assert!((st.style.base_width - 8.0).abs() < 1e-6);
            assert!((st.points[1].x - 50.0).abs() < 1e-6);
            assert!((st.points[1].y - 40.0).abs() < 1e-6);
        } else {
            panic!("expected stroke");
        }
    }

    #[test]
    fn fill_shape_hit_test_respects_even_odd_holes_and_transforms() {
        let outer = vec![[0.0, 0.0], [100.0, 0.0], [100.0, 100.0], [0.0, 100.0]];
        let hole = vec![[30.0, 30.0], [70.0, 30.0], [70.0, 70.0], [30.0, 70.0]];
        let fill = FillShape::new(ElementId(7), 0, Color::rgb(200, 50, 40), vec![outer, hole]);

        assert!(fill.hit_test(Point::new(10.0, 10.0), 0.0));
        assert!(!fill.hit_test(Point::new(50.0, 50.0), 0.0));
        assert!(!fill.hit_test(Point::new(120.0, 50.0), 0.0));
        assert!((fill.approx_area() - (10000.0 - 1600.0)).abs() < 1e-3);

        let moved = Element::Fill(fill).transformed(
            Point::new(0.0, 0.0),
            Vec2::new(200.0, 100.0),
            1.0,
            1.0,
            0.0,
        );
        assert!(moved.hit_test(Point::new(210.0, 110.0), 0.0));
        assert!(!moved.hit_test(Point::new(250.0, 150.0), 0.0));
    }
}
