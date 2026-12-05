// SPDX-License-Identifier: ISC

use std::f64::consts::{FRAC_PI_2, PI};

use i_overlay::core::fill_rule::FillRule;
use i_overlay::core::overlay_rule::OverlayRule;
use i_overlay::float::single::SingleFloatOverlay;
use kurbo::{BezPath, PathEl, Point};

use crate::element::{Aabb, Element};
use crate::stroke::Stroke;

/// Builds a smooth world-space capsule (swept circle) polygon from `from` to `to`
/// with radius `radius`, plus its bounding box.
pub fn build_eraser_capsule(from: Point, to: Point, radius: f64) -> (Vec<[f64; 2]>, Aabb) {
    let r = radius.max(0.5);
    let dx = to.x - from.x;
    let dy = to.y - from.y;
    let dist = dx.hypot(dy);

    let mut ring = Vec::with_capacity(28);
    if dist < 1e-4 {
        let steps = 24usize;
        for i in 0..steps {
            let a = (i as f64 / steps as f64) * 2.0 * PI;
            ring.push([to.x + a.cos() * r, to.y + a.sin() * r]);
        }
    } else {
        let angle = dy.atan2(dx);
        let arc_steps = 12usize;
        // Forward semicircle around `to`: [angle - PI/2, angle + PI/2]
        for i in 0..=arc_steps {
            let a = angle - FRAC_PI_2 + (i as f64 / arc_steps as f64) * PI;
            ring.push([to.x + a.cos() * r, to.y + a.sin() * r]);
        }
        // Backward semicircle around `from`: [angle + PI/2, angle + 3*PI/2]
        for i in 0..=arc_steps {
            let a = angle + FRAC_PI_2 + (i as f64 / arc_steps as f64) * PI;
            ring.push([from.x + a.cos() * r, from.y + a.sin() * r]);
        }
    }

    let bounds = Aabb {
        min_x: from.x.min(to.x) - r,
        min_y: from.y.min(to.y) - r,
        max_x: from.x.max(to.x) + r,
        max_y: from.y.max(to.y) + r,
    };
    (ring, bounds)
}

/// Flattens a `kurbo::BezPath` into closed polygon contour rings with tolerance `tol`.
pub fn bezpath_to_contours(path: &BezPath, tol: f64) -> Vec<Vec<[f64; 2]>> {
    let mut contours: Vec<Vec<[f64; 2]>> = Vec::new();
    let mut current: Vec<[f64; 2]> = Vec::new();

    kurbo::flatten(path.elements().iter().copied(), tol.max(0.05), |el| match el {
        PathEl::MoveTo(p) => {
            if current.len() >= 3 {
                contours.push(std::mem::take(&mut current));
            } else {
                current.clear();
            }
            current.push([p.x, p.y]);
        }
        PathEl::LineTo(p) => {
            let pt = [p.x, p.y];
            if current.last() != Some(&pt) {
                current.push(pt);
            }
        }
        PathEl::ClosePath => {
            if current.len() >= 2 && current.first() == current.last() {
                current.pop();
            }
            if current.len() >= 3 {
                contours.push(std::mem::take(&mut current));
            } else {
                current.clear();
            }
        }
        PathEl::QuadTo(_, _) | PathEl::CurveTo(_, _, _) => {}
    });

    if current.len() >= 2 && current.first() == current.last() {
        current.pop();
    }
    if current.len() >= 3 {
        contours.push(current);
    }
    contours
}

/// Subtracts the swept eraser capsule (`from -> to`, `radius`) from `elem` using
/// exact 64-bit 2D polygon boolean difference.
///
/// - Returns `None` if the eraser does **not** touch `elem` (leave it intact).
/// - Returns `Some(vec![])` if `elem` was completely erased.
/// - Returns `Some(shapes)` where each `shape: Vec<Vec<[f64; 2]>>` is a surviving
///   connected vector piece (outer boundary + any interior holes).
pub fn carve_element_with_capsule(
    elem: &Element,
    from: Point,
    to: Point,
    radius: f64,
    capsule: &[[f64; 2]],
    capsule_bounds: &Aabb,
) -> Option<Vec<Vec<Vec<[f64; 2]>>>> {
    if capsule.len() < 3 || !elem.bounds().intersects(capsule_bounds) {
        return None;
    }

    let clip_contour: Vec<[f64; 2]> = capsule.to_vec();

    match elem {
        Element::Asset(_) => None,
        Element::Stroke(stroke) => {
            if !stroke_near_segment(stroke, from, to, radius) {
                return None;
            }
            let tol = (stroke.style.base_width * 0.035).clamp(0.08, 0.35);
            let subj = bezpath_to_contours(&stroke.outline(), tol);
            if subj.is_empty() {
                return None;
            }
            carve_contours(&subj, &clip_contour, FillRule::NonZero)
        }
        Element::Fill(fill) => {
            if fill.contours.is_empty() {
                return None;
            }
            carve_contours(&fill.contours, &clip_contour, FillRule::EvenOdd)
        }
    }
}

fn carve_contours(
    subj: &[Vec<[f64; 2]>],
    clip: &[[f64; 2]],
    fill_rule: FillRule,
) -> Option<Vec<Vec<Vec<[f64; 2]>>>> {
    let subj_vec: Vec<Vec<[f64; 2]>> = subj.to_vec();
    let clip_vec: Vec<[f64; 2]> = clip.to_vec();

    // Only modify the element if the eraser actually overlaps its solid area.
    let inter = subj_vec.overlay_as::<i64>(&clip_vec, OverlayRule::Intersect, fill_rule);
    if shapes_total_area(&inter) < 1e-3 {
        return None;
    }

    let diff = subj_vec.overlay_as::<i64>(&clip_vec, OverlayRule::Difference, fill_rule);
    let mut surviving = Vec::with_capacity(diff.len());
    for shape in diff {
        let cleaned: Vec<Vec<[f64; 2]>> = shape
            .into_iter()
            .filter(|ring| ring.len() >= 3 && ring_abs_area(ring) >= 0.25)
            .collect();
        if !cleaned.is_empty() && shape_net_area(&cleaned) >= 0.5 {
            surviving.push(cleaned);
        }
    }
    Some(surviving)
}

fn stroke_near_segment(stroke: &Stroke, from: Point, to: Point, radius: f64) -> bool {
    if stroke.points.is_empty() {
        return false;
    }
    let pad_mult = match stroke.style.tool {
        crate::stroke::ToolKind::Brush => 1.7,
        crate::stroke::ToolKind::Calligraphy => 1.15,
        crate::stroke::ToolKind::Pen => 1.0,
    };
    let thresh = stroke.style.base_width * pad_mult + radius + 1.5;
    let thresh_sq = thresh * thresh;

    if stroke.points.len() == 1 {
        return dist_sq_pt_to_seg(stroke.points[0].point(), from, to) <= thresh_sq;
    }
    for w in stroke.points.windows(2) {
        if dist_sq_seg_to_seg(w[0].point(), w[1].point(), from, to) <= thresh_sq {
            return true;
        }
    }
    false
}

fn dist_sq_pt_to_seg(p: Point, a: Point, b: Point) -> f64 {
    let ab = b - a;
    let len_sq = ab.hypot2();
    if len_sq < 1e-12 {
        return p.distance_squared(a);
    }
    let t = ((p - a).dot(ab) / len_sq).clamp(0.0, 1.0);
    p.distance_squared(a + ab * t)
}

fn dist_sq_seg_to_seg(a0: Point, a1: Point, b0: Point, b1: Point) -> f64 {
    if segments_intersect(a0, a1, b0, b1) {
        return 0.0;
    }
    dist_sq_pt_to_seg(a0, b0, b1)
        .min(dist_sq_pt_to_seg(a1, b0, b1))
        .min(dist_sq_pt_to_seg(b0, a0, a1))
        .min(dist_sq_pt_to_seg(b1, a0, a1))
}

fn segments_intersect(a0: Point, a1: Point, b0: Point, b1: Point) -> bool {
    let cross = |o: Point, p: Point, q: Point| (p.x - o.x) * (q.y - o.y) - (p.y - o.y) * (q.x - o.x);
    let d1 = cross(a0, a1, b0);
    let d2 = cross(a0, a1, b1);
    let d3 = cross(b0, b1, a0);
    let d4 = cross(b0, b1, a1);
    ((d1 > 0.0 && d2 < 0.0) || (d1 < 0.0 && d2 > 0.0))
        && ((d3 > 0.0 && d4 < 0.0) || (d3 < 0.0 && d4 > 0.0))
}

fn ring_abs_area(ring: &[[f64; 2]]) -> f64 {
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

fn shape_net_area(contours: &[Vec<[f64; 2]>]) -> f64 {
    if contours.is_empty() {
        return 0.0;
    }
    let mut outer = ring_abs_area(&contours[0]);
    for hole in &contours[1..] {
        outer = (outer - ring_abs_area(hole)).max(0.0);
    }
    outer
}

fn shapes_total_area(shapes: &[Vec<Vec<[f64; 2]>>]) -> f64 {
    shapes.iter().map(|s| shape_net_area(s)).sum()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::color::Color;
    use crate::element::{ElementId, FillShape};
    use crate::stroke::{StrokePoint, StrokeStyle};

    #[test]
    fn eraser_splits_stroke_in_half_and_leaves_untouched_ends() {
        let stroke = Stroke::new(
            ElementId(1),
            1,
            StrokeStyle::pen(Color::rgb(20, 20, 20), 8.0),
            vec![
                StrokePoint::new(0.0, 0.0, 0.8, 0),
                StrokePoint::new(100.0, 0.0, 0.8, 20),
                StrokePoint::new(200.0, 0.0, 0.8, 40),
            ],
        );
        let elem = Element::Stroke(stroke);

        // Far away -> untouched (None)
        let (far_cap, far_bb) =
            build_eraser_capsule(Point::new(100.0, 60.0), Point::new(100.0, 80.0), 10.0);
        assert!(carve_element_with_capsule(
            &elem,
            Point::new(100.0, 60.0),
            Point::new(100.0, 80.0),
            10.0,
            &far_cap,
            &far_bb
        )
        .is_none());

        // Slice vertically right across the middle (x = 100) -> 2 pieces!
        let (cut_cap, cut_bb) =
            build_eraser_capsule(Point::new(100.0, -30.0), Point::new(100.0, 30.0), 15.0);
        let pieces = carve_element_with_capsule(
            &elem,
            Point::new(100.0, -30.0),
            Point::new(100.0, 30.0),
            15.0,
            &cut_cap,
            &cut_bb,
        )
        .expect("stroke should be carved");
        assert_eq!(pieces.len(), 2, "slicing middle of stroke must yield 2 halves");

        // Verify left half covers x=20 and right half covers x=180, while x=100 is empty.
        let fills: Vec<FillShape> = pieces
            .into_iter()
            .enumerate()
            .map(|(i, c)| FillShape::new(ElementId(10 + i as i64), 1, Color::rgb(20, 20, 20), c))
            .collect();
        assert!(fills.iter().any(|f| f.hit_test(Point::new(20.0, 0.0), 0.0)));
        assert!(fills.iter().any(|f| f.hit_test(Point::new(180.0, 0.0), 0.0)));
        assert!(!fills.iter().any(|f| f.hit_test(Point::new(100.0, 0.0), 0.0)));
    }

    #[test]
    fn eraser_punches_hole_through_fill_shape_and_can_erase_entirely() {
        let square = FillShape::new(
            ElementId(2),
            0,
            Color::rgb(50, 120, 210),
            vec![vec![[0.0, 0.0], [100.0, 0.0], [100.0, 100.0], [0.0, 100.0]]],
        );
        let elem = Element::Fill(square);

        // Punch a circle right in the center -> 1 shape with 2 contours (outer + hole)
        let (hole_cap, hole_bb) =
            build_eraser_capsule(Point::new(50.0, 50.0), Point::new(50.0, 50.0), 15.0);
        let pieces = carve_element_with_capsule(
            &elem,
            Point::new(50.0, 50.0),
            Point::new(50.0, 50.0),
            15.0,
            &hole_cap,
            &hole_bb,
        )
        .expect("fill should be carved");
        assert_eq!(pieces.len(), 1);
        assert_eq!(pieces[0].len(), 2, "must have outer boundary + punched hole");
        let carved = FillShape::new(ElementId(3), 0, Color::rgb(50, 120, 210), pieces.into_iter().next().unwrap());
        assert!(carved.hit_test(Point::new(10.0, 10.0), 0.0));
        assert!(!carved.hit_test(Point::new(50.0, 50.0), 0.0));

        // Giant eraser covering entire square -> completely erased (empty Vec)
        let (big_cap, big_bb) =
            build_eraser_capsule(Point::new(50.0, 50.0), Point::new(50.0, 50.0), 120.0);
        let gone = carve_element_with_capsule(
            &elem,
            Point::new(50.0, 50.0),
            Point::new(50.0, 50.0),
            120.0,
            &big_cap,
            &big_bb,
        )
        .expect("fill should be completely erased");
        assert!(gone.is_empty());
    }
}
