// SPDX-License-Identifier: ISC

use std::collections::{BTreeMap, HashMap, HashSet};

use i_overlay::core::fill_rule::FillRule;
use i_overlay::core::overlay_rule::OverlayRule;
use i_overlay::float::single::SingleFloatOverlay;
use kurbo::BezPath;

use crate::color::{Color, ShadeMode};
use crate::element::{Aabb, ElementId, FillShade, FillShape, compute_contours_bounds};
use crate::eraser::bezpath_to_contours;

type Shape = Vec<Vec<[f64; 2]>>;
type ShadeKey = (Color, Option<FillShade>);

/// A single clipped vector fill region produced by applying Darken or Brighten
/// to existing `FillShape` regions.
#[derive(Debug, Clone, PartialEq)]
pub struct ShadedFillPiece {
    pub color: Color,
    pub contours: Vec<Vec<[f64; 2]>>,
    pub z_order: i64,
    pub shade: Option<FillShade>,
}

/// Result of applying a Darken or Brighten brush outline to candidate filled areas.
#[derive(Debug, Clone, Default)]
pub struct ShadeOutcome {
    /// Existing fills that were carved, replaced, or unified into `added_pieces`.
    pub replaced_ids: Vec<ElementId>,
    /// Resulting non-overlapping, unified vector fill pieces ordered bottom-to-top
    /// so sequential ID allocation preserves exact stacking order.
    pub added_pieces: Vec<ShadedFillPiece>,
}

impl ShadeOutcome {
    pub fn is_empty(&self) -> bool {
        self.replaced_ids.is_empty() && self.added_pieces.is_empty()
    }
}

/// Applies a Darken or Brighten brush stroke outline (`BezPath`, rendered with
/// `NonZero` winding like `ToolKind::Brush`) strictly to existing `FillShape` regions.
///
/// Design invariants:
/// - Strokes and empty canvas outside filled areas are completely untouched.
/// - Self-overlapping loops within a single brush stroke are normalized with
///   `FillRule::NonZero` first so one continuous stroke never punches an `EvenOdd`
///   hole where it crosses itself.
/// - **Single uniform shade:** brushing Darken over an already-darkened fill (or
///   Brighten over an already-brightened fill) never double-shades; brushing with
///   the opposite tool restores the exact original base color.
/// - **No overlapping shapes:** shaded regions are cleanly carved out of the base
///   fills (`F \ B` and `F ∩ B`) rather than stacked on top of them.
/// - **Unified regions:** touching or overlapping pieces at the same `(z_order, color, shade)`
///   are boolean-unioned into a single seamless `FillShape` (bridging shared boundaries
///   to avoid floating-point sliver gaps).
pub fn shade_fills_with_outline(
    brush_outline: &BezPath,
    brush_base_width: f64,
    mode: ShadeMode,
    candidate_fills: &[&FillShape],
) -> ShadeOutcome {
    if candidate_fills.is_empty() || brush_outline.elements().is_empty() {
        return ShadeOutcome::default();
    }

    let tol = (brush_base_width * 0.035).clamp(0.08, 0.35);
    let raw_brush = bezpath_to_contours(brush_outline, tol);
    if raw_brush.is_empty() {
        return ShadeOutcome::default();
    }

    // Normalize any self-intersections in the brush outline using NonZero winding
    // (matching how `ToolKind::Brush` renders) so subsequent EvenOdd boolean ops
    // with `FillShape` contours never create XOR holes inside self-crossing strokes.
    let empty_clip: Vec<Vec<[f64; 2]>> = Vec::new();
    let normalized = raw_brush.overlay_as::<i64>(&empty_clip, OverlayRule::Subject, FillRule::NonZero);
    let mut remaining_brush = flatten_clean_shapes(normalized);
    if remaining_brush.is_empty() {
        return ShadeOutcome::default();
    }

    let mut remaining_bounds = compute_contours_bounds(&remaining_brush);
    if !remaining_bounds.is_valid() {
        return ShadeOutcome::default();
    }

    // Group non-empty candidate fills by z_order; process highest z_order first.
    let mut by_z: BTreeMap<i64, Vec<&FillShape>> = BTreeMap::new();
    for &fill in candidate_fills {
        if !fill.contours.is_empty() {
            by_z.entry(fill.z_order).or_default().push(fill);
        }
    }

    let mut replaced_ids: Vec<ElementId> = Vec::new();
    let mut added_by_z_top_down: Vec<Vec<ShadedFillPiece>> = Vec::new();

    for (z_order, mut fills_at_z) in by_z.into_iter().rev() {
        if remaining_brush.is_empty() {
            break;
        }
        // Sort topmost first within this z_order.
        fills_at_z.sort_by(|a, b| b.id.cmp(&a.id));

        let entry_brush = remaining_brush.clone();
        let entry_bounds = remaining_bounds;
        let mut layer_brush = remaining_brush;
        let mut layer_bounds = remaining_bounds;

        let mut replaced_here: HashSet<ElementId> = HashSet::new();
        let mut group_order: Vec<ShadeKey> = Vec::new();
        let mut group_shapes: HashMap<ShadeKey, Vec<Shape>> = HashMap::new();
        let mut converted_sources: HashMap<ShadeKey, Vec<Vec<[f64; 2]>>> = HashMap::new();
        let mut converted_source_ids: HashMap<ShadeKey, HashSet<ElementId>> = HashMap::new();

        // Pass 1: Carve converting fills and occlude lower fills beneath opaque ones.
        for &fill in &fills_at_z {
            if layer_brush.is_empty() {
                break;
            }
            if !fill.bounds.intersects(&layer_bounds) {
                continue;
            }

            let inter = fill
                .contours
                .overlay_as::<i64>(&layer_brush, OverlayRule::Intersect, FillRule::EvenOdd);
            let clean_inter = filter_clean_shapes(inter);
            if clean_inter.is_empty() {
                continue;
            }

            if let Some((target_color, target_shade)) = fill.next_shade_state(mode) {
                replaced_here.insert(fill.id);

                let rem = fill.contours.overlay_as::<i64>(
                    &layer_brush,
                    OverlayRule::Difference,
                    FillRule::EvenOdd,
                );
                let clean_rem = filter_clean_shapes(rem);
                if !clean_rem.is_empty() {
                    let base_key = (fill.color, fill.shade);
                    push_group_shapes(&mut group_order, &mut group_shapes, base_key, clean_rem);
                }

                let target_key = (target_color, target_shade);
                push_group_shapes(&mut group_order, &mut group_shapes, target_key, clean_inter);
                converted_sources
                    .entry(target_key)
                    .or_default()
                    .extend(fill.contours.iter().cloned());
                converted_source_ids
                    .entry(target_key)
                    .or_default()
                    .insert(fill.id);
            }

            if fill.color.a == 255 {
                let next = layer_brush.overlay_as::<i64>(
                    &fill.contours,
                    OverlayRule::Difference,
                    FillRule::EvenOdd,
                );
                layer_brush = flatten_clean_shapes(next);
                if layer_brush.is_empty() {
                    layer_bounds = Aabb::empty();
                } else {
                    layer_bounds = compute_contours_bounds(&layer_brush);
                    if !layer_bounds.is_valid() {
                        layer_brush.clear();
                    }
                }
            }
        }

        if replaced_here.is_empty() {
            remaining_brush = layer_brush;
            remaining_bounds = layer_bounds;
            continue;
        }

        // Pass 2: Unify touching/overlapping pieces sharing `(z_order, color, shade)`,
        // including any adjacent untouched fills already in that same shade state.
        let mut z_pieces: Vec<ShadedFillPiece> = Vec::new();
        for key in group_order {
            let Some(raw_shapes) = group_shapes.remove(&key) else {
                continue;
            };
            let mut merged = union_shapes(raw_shapes);
            if merged.is_empty() {
                continue;
            }

            // Iteratively absorb any untouched sibling fills at this `z_order` that
            // share `key` and touch/overlap our merged region.
            loop {
                let merged_bounds = compute_shapes_bounds(&merged);
                if !merged_bounds.is_valid() {
                    break;
                }
                let probe = merged_bounds.expand(1.0);
                let mut absorbed_any = false;

                for &sibling in &fills_at_z {
                    if replaced_here.contains(&sibling.id)
                        || (sibling.color, sibling.shade) != key
                        || !sibling.bounds.intersects(&probe)
                    {
                        continue;
                    }

                    let sibling_shapes = normalize_evenodd_shapes(&sibling.contours);
                    if sibling_shapes.is_empty() {
                        continue;
                    }

                    let mut candidate_union = union_two_shape_sets(&merged, &sibling_shapes);

                    // If the brush crossed directly between `sibling` (already at `key`)
                    // and a converting fill `f` (converting into `key`), bridge the shared
                    // boundary using `(sibling ∪ f) ∩ brush_for_key` so diagonal cuts never
                    // leave a sub-pixel floating-point crack.
                    if sibling.bounds.intersects(&entry_bounds)
                        && let Some(src_contours) = converted_sources.get(&key)
                        && !src_contours.is_empty()
                    {
                        let src_ids = converted_source_ids.get(&key);
                        let mut brush_for_key = entry_brush.clone();
                        for &other in &fills_at_z {
                            if other.id == sibling.id
                                || src_ids.map(|s| s.contains(&other.id)).unwrap_or(false)
                                || other.color.a != 255
                            {
                                continue;
                            }
                            if other.bounds.intersects(&entry_bounds) {
                                let cut = brush_for_key.overlay_as::<i64>(
                                    &other.contours,
                                    OverlayRule::Difference,
                                    FillRule::EvenOdd,
                                );
                                brush_for_key = flatten_clean_shapes(cut);
                                if brush_for_key.is_empty() {
                                    break;
                                }
                            }
                        }

                        if !brush_for_key.is_empty() {
                            let src_shapes = normalize_evenodd_shapes(src_contours);
                            let domain = union_two_shape_sets(&sibling_shapes, &src_shapes);
                            let domain_flat = flatten_shapes(&domain);
                            let bridge = filter_clean_shapes(domain_flat.overlay_as::<i64>(
                                &brush_for_key,
                                OverlayRule::Intersect,
                                FillRule::EvenOdd,
                            ));
                            if !bridge.is_empty() {
                                candidate_union = union_two_shape_sets(&candidate_union, &bridge);
                            }
                        }
                    }

                    if candidate_union.len() < merged.len() + sibling_shapes.len() {
                        replaced_here.insert(sibling.id);
                        merged = candidate_union;
                        absorbed_any = true;
                        break;
                    }
                }

                if !absorbed_any {
                    break;
                }
            }

            let (color, shade) = key;
            for contours in merged {
                z_pieces.push(ShadedFillPiece {
                    color,
                    contours,
                    z_order,
                    shade,
                });
            }
        }

        let mut layer_replaced: Vec<ElementId> = replaced_here.into_iter().collect();
        layer_replaced.sort_unstable();
        replaced_ids.extend(layer_replaced);
        added_by_z_top_down.push(z_pieces);

        remaining_brush = layer_brush;
        remaining_bounds = layer_bounds;
    }

    // Emit pieces from lowest z_order to highest so sequential ID allocation preserves stacking.
    let mut added_pieces = Vec::new();
    for z_pieces in added_by_z_top_down.into_iter().rev() {
        added_pieces.extend(z_pieces);
    }

    ShadeOutcome {
        replaced_ids,
        added_pieces,
    }
}

fn push_group_shapes(
    order: &mut Vec<ShadeKey>,
    map: &mut HashMap<ShadeKey, Vec<Shape>>,
    key: ShadeKey,
    shapes: Vec<Shape>,
) {
    if shapes.is_empty() {
        return;
    }
    if !map.contains_key(&key) {
        order.push(key);
    }
    map.entry(key).or_default().extend(shapes);
}

fn normalize_evenodd_shapes(contours: &[Vec<[f64; 2]>]) -> Vec<Shape> {
    if contours.is_empty() {
        return Vec::new();
    }
    let empty: Vec<Vec<[f64; 2]>> = Vec::new();
    let subj: Vec<Vec<[f64; 2]>> = contours.to_vec();
    filter_clean_shapes(subj.overlay_as::<i64>(&empty, OverlayRule::Subject, FillRule::EvenOdd))
}

fn union_shapes(shapes: Vec<Shape>) -> Vec<Shape> {
    let mut acc: Vec<Shape> = Vec::new();
    for shape in shapes {
        if shape.is_empty() {
            continue;
        }
        if acc.is_empty() {
            acc.push(shape);
        } else {
            let acc_flat = flatten_shapes(&acc);
            let merged = acc_flat.overlay_as::<i64>(&shape, OverlayRule::Union, FillRule::EvenOdd);
            acc = filter_clean_shapes(merged);
        }
    }
    acc
}

fn union_two_shape_sets(a: &[Shape], b: &[Shape]) -> Vec<Shape> {
    if a.is_empty() {
        return b.to_vec();
    }
    if b.is_empty() {
        return a.to_vec();
    }
    let a_flat = flatten_shapes(a);
    let b_flat = flatten_shapes(b);
    filter_clean_shapes(a_flat.overlay_as::<i64>(&b_flat, OverlayRule::Union, FillRule::EvenOdd))
}

fn compute_shapes_bounds(shapes: &[Shape]) -> Aabb {
    let mut aabb = Aabb::empty();
    for shape in shapes {
        for ring in shape {
            for &[x, y] in ring {
                aabb.include_point(x, y);
            }
        }
    }
    aabb
}

fn flatten_shapes(shapes: &[Shape]) -> Vec<Vec<[f64; 2]>> {
    let mut flat = Vec::new();
    for shape in shapes {
        flat.extend(shape.iter().cloned());
    }
    flat
}

fn filter_clean_shapes(shapes: Vec<Shape>) -> Vec<Shape> {
    let mut out = Vec::with_capacity(shapes.len());
    for shape in shapes {
        let cleaned: Vec<Vec<[f64; 2]>> = shape
            .into_iter()
            .filter(|ring| ring.len() >= 3 && ring_abs_area(ring) >= 0.25)
            .collect();
        if !cleaned.is_empty() && shape_net_area(&cleaned) >= 0.5 {
            out.push(cleaned);
        }
    }
    out
}

fn flatten_clean_shapes(shapes: Vec<Shape>) -> Vec<Vec<[f64; 2]>> {
    let mut flat = Vec::new();
    for shape in filter_clean_shapes(shapes) {
        flat.extend(shape);
    }
    flat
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stroke::{StrokePoint, StrokeStyle, build_stroke_outline};
    use kurbo::Point;

    fn make_brush_outline(pts: &[(f64, f64)], width: f64) -> BezPath {
        let style = StrokeStyle::brush(Color::rgb(0, 0, 0), width);
        let stroke_pts: Vec<StrokePoint> = pts
            .iter()
            .enumerate()
            .map(|(i, &(x, y))| StrokePoint::new(x, y, 0.85, i as u64 * 16))
            .collect();
        build_stroke_outline(&style, &stroke_pts)
    }

    fn apply_outcome_to_vec(
        fills: &mut Vec<FillShape>,
        next_id: &mut i64,
        outcome: ShadeOutcome,
    ) {
        fills.retain(|f| !outcome.replaced_ids.contains(&f.id));
        for p in outcome.added_pieces {
            let id = ElementId(*next_id);
            *next_id += 1;
            fills.push(FillShape::new_with_shade(
                id, p.z_order, p.color, p.contours, p.shade,
            ));
        }
    }

    fn assert_pairwise_disjoint(fills: &[FillShape]) {
        for i in 0..fills.len() {
            for j in (i + 1)..fills.len() {
                if fills[i].z_order != fills[j].z_order {
                    continue;
                }
                let inter = fills[i].contours.overlay_as::<i64>(
                    &fills[j].contours,
                    OverlayRule::Intersect,
                    FillRule::EvenOdd,
                );
                let overlap_area: f64 = filter_clean_shapes(inter)
                    .iter()
                    .map(|s| shape_net_area(s))
                    .sum();
                assert!(
                    overlap_area < 0.5,
                    "fills {:?} and {:?} must not overlap (overlap area = {overlap_area})",
                    fills[i].id,
                    fills[j].id
                );
            }
        }
    }

    #[test]
    fn shade_carves_base_fill_without_overlap_and_respects_holes() {
        let outer = vec![[0.0, 0.0], [200.0, 0.0], [200.0, 200.0], [0.0, 200.0]];
        let hole = vec![[70.0, 70.0], [130.0, 70.0], [130.0, 130.0], [70.0, 130.0]];
        let base_color = Color::rgb(60, 120, 200);
        let fill = FillShape::new(ElementId(10), 5, base_color, vec![outer, hole]);

        // Stroke completely outside the fill -> empty outcome
        let outside_brush = make_brush_outline(&[(-120.0, 50.0), (-60.0, 50.0)], 24.0);
        let miss = shade_fills_with_outline(&outside_brush, 24.0, ShadeMode::Darken, &[&fill]);
        assert!(miss.is_empty(), "stroke outside fills must produce no edits");

        // Horizontal brush sweeping across the donut and hole
        let across = make_brush_outline(
            &[(-40.0, 100.0), (50.0, 100.0), (150.0, 100.0), (240.0, 100.0)],
            28.0,
        );
        let outcome = shade_fills_with_outline(&across, 28.0, ShadeMode::Darken, &[&fill]);
        assert_eq!(outcome.replaced_ids, vec![ElementId(10)]);

        let mut fills = vec![fill];
        let mut next_id = 100;
        apply_outcome_to_vec(&mut fills, &mut next_id, outcome);

        assert_pairwise_disjoint(&fills);

        let dark_color = base_color.shaded(ShadeMode::Darken);
        let dark_fills: Vec<&FillShape> = fills.iter().filter(|f| f.color == dark_color).collect();
        let base_fills: Vec<&FillShape> = fills.iter().filter(|f| f.color == base_color).collect();
        assert_eq!(dark_fills.len(), 2, "left and right shaded sides of donut");
        assert!(!base_fills.is_empty(), "top and bottom remain base color");

        // Shaded points hit ONLY dark_fills (not base_fills!)
        assert!(dark_fills.iter().any(|f| f.hit_test(Point::new(35.0, 100.0), 0.0)));
        assert!(!base_fills.iter().any(|f| f.hit_test(Point::new(35.0, 100.0), 0.0)));
        assert!(dark_fills.iter().any(|f| f.hit_test(Point::new(165.0, 100.0), 0.0)));
        assert!(!base_fills.iter().any(|f| f.hit_test(Point::new(165.0, 100.0), 0.0)));
        // Unshaded region stays base
        assert!(base_fills.iter().any(|f| f.hit_test(Point::new(100.0, 20.0), 0.0)));
        // Outside and interior hole remain empty
        assert!(!fills.iter().any(|f| f.hit_test(Point::new(-20.0, 100.0), 0.0)));
        assert!(!fills.iter().any(|f| f.hit_test(Point::new(100.0, 100.0), 0.0)));
        assert!(!fills.iter().any(|f| f.hit_test(Point::new(220.0, 100.0), 0.0)));
    }

    #[test]
    fn repeated_darken_strokes_unify_without_double_darkening_or_overlap() {
        let base_color = Color::rgb(60, 120, 200);
        let dark_color = base_color.shaded(ShadeMode::Darken);
        let mut fills = vec![FillShape::new(
            ElementId(1),
            5,
            base_color,
            vec![vec![[0.0, 0.0], [200.0, 0.0], [200.0, 200.0], [0.0, 200.0]]],
        )];
        let mut next_id = 10;

        // Stroke 1: darken left-to-center strip
        let b1 = make_brush_outline(&[(20.0, 100.0), (100.0, 100.0)], 34.0);
        let refs: Vec<&FillShape> = fills.iter().collect();
        let out1 = shade_fills_with_outline(&b1, 34.0, ShadeMode::Darken, &refs);
        apply_outcome_to_vec(&mut fills, &mut next_id, out1);
        assert_pairwise_disjoint(&fills);
        assert_eq!(fills.iter().filter(|f| f.color == dark_color).count(), 1);

        // Stroke 2: overlapping center-to-right strip -> MUST unify into 1 single dark shape
        // with NO double-darkened overlap color!
        let b2 = make_brush_outline(&[(70.0, 100.0), (180.0, 100.0)], 34.0);
        let refs: Vec<&FillShape> = fills.iter().collect();
        let out2 = shade_fills_with_outline(&b2, 34.0, ShadeMode::Darken, &refs);
        apply_outcome_to_vec(&mut fills, &mut next_id, out2);
        assert_pairwise_disjoint(&fills);

        let dark_fills: Vec<&FillShape> = fills.iter().filter(|f| f.color == dark_color).collect();
        assert_eq!(
            dark_fills.len(),
            1,
            "overlapping darken strokes must unify into a single FillShape"
        );
        // Every color on the canvas must be strictly base_color or dark_color (no doubly-dark!)
        assert!(fills.iter().all(|f| f.color == base_color || f.color == dark_color));
        // Both stroke centers AND their overlap region are inside the single unified dark shape
        assert!(dark_fills[0].hit_test(Point::new(50.0, 100.0), 0.0));
        assert!(dark_fills[0].hit_test(Point::new(85.0, 100.0), 0.0));
        assert!(dark_fills[0].hit_test(Point::new(150.0, 100.0), 0.0));

        // Stroke 3: darken purely inside the already-darkened area -> complete no-op!
        let b3 = make_brush_outline(&[(75.0, 100.0), (125.0, 100.0)], 14.0);
        let refs: Vec<&FillShape> = fills.iter().collect();
        let out3 = shade_fills_with_outline(&b3, 14.0, ShadeMode::Darken, &refs);
        assert!(
            out3.is_empty(),
            "darkening inside an already-darkened region must be a no-op"
        );
    }

    #[test]
    fn brighten_over_darkened_area_restores_exact_base_and_unifies_back() {
        let base_color = Color::rgb(60, 120, 200);
        let dark_color = base_color.shaded(ShadeMode::Darken);
        let mut fills = vec![FillShape::new(
            ElementId(1),
            5,
            base_color,
            vec![vec![[0.0, 0.0], [200.0, 0.0], [200.0, 200.0], [0.0, 200.0]]],
        )];
        let mut next_id = 10;

        // Darken a central strip
        let b_dark = make_brush_outline(&[(40.0, 100.0), (160.0, 100.0)], 30.0);
        let refs: Vec<&FillShape> = fills.iter().collect();
        let out_d = shade_fills_with_outline(&b_dark, 30.0, ShadeMode::Darken, &refs);
        apply_outcome_to_vec(&mut fills, &mut next_id, out_d);
        assert_eq!(fills.iter().filter(|f| f.color == dark_color).count(), 1);

        // Brighten right across the middle of the darkened strip -> restores base_color
        // and merges cleanly back with the surrounding base_color fill!
        let b_bright = make_brush_outline(&[(100.0, 95.0), (100.0, 105.0)], 22.0);
        let refs: Vec<&FillShape> = fills.iter().collect();
        let out_b = shade_fills_with_outline(&b_bright, 22.0, ShadeMode::Brighten, &refs);
        apply_outcome_to_vec(&mut fills, &mut next_id, out_b);
        assert_pairwise_disjoint(&fills);

        // Center (100, 100) is restored back to exact base_color with shade == None!
        let center_fill = fills
            .iter()
            .find(|f| f.hit_test(Point::new(100.0, 100.0), 0.0))
            .expect("center must still be filled");
        assert_eq!(center_fill.color, base_color);
        assert_eq!(center_fill.shade, None);
    }

    #[test]
    fn shade_overlapping_fills_respects_z_order_and_occludes_lower_fill() {
        let bg_color = Color::rgb(100, 140, 200);
        let fg_color = Color::rgb(200, 80, 60);
        let bg = FillShape::new(
            ElementId(1),
            3,
            bg_color,
            vec![vec![[0.0, 0.0], [200.0, 0.0], [200.0, 200.0], [0.0, 200.0]]],
        );
        let fg = FillShape::new(
            ElementId(2),
            7,
            fg_color,
            vec![vec![[60.0, 60.0], [140.0, 60.0], [140.0, 140.0], [60.0, 140.0]]],
        );

        let brush = make_brush_outline(&[(10.0, 100.0), (100.0, 100.0), (190.0, 100.0)], 26.0);
        let outcome = shade_fills_with_outline(&brush, 26.0, ShadeMode::Brighten, &[&bg, &fg]);

        // Output is ordered bottom-to-top: z=3 pieces first, then z=7 pieces last.
        assert_eq!(outcome.added_pieces.first().unwrap().z_order, 3);
        assert_eq!(outcome.added_pieces.last().unwrap().z_order, 7);

        let mut fills = vec![bg, fg];
        let mut next_id = 10;
        apply_outcome_to_vec(&mut fills, &mut next_id, outcome);
        assert_pairwise_disjoint(&fills);

        let bg_bright = bg_color.shaded(ShadeMode::Brighten);
        let fg_bright = fg_color.shaded(ShadeMode::Brighten);
        let bg_patches: Vec<&FillShape> = fills
            .iter()
            .filter(|f| f.z_order == 3 && f.color == bg_bright)
            .collect();
        let fg_patches: Vec<&FillShape> = fills
            .iter()
            .filter(|f| f.z_order == 7 && f.color == fg_bright)
            .collect();

        // Point inside fg is ONLY in fg_patches, NOT in bg_patches (occluded cleanly)
        assert!(fg_patches.iter().any(|f| f.hit_test(Point::new(100.0, 100.0), 0.0)));
        assert!(!bg_patches.iter().any(|f| f.hit_test(Point::new(100.0, 100.0), 0.0)));
        // Points on visible bg flanking fg are in bg_patches
        assert!(bg_patches.iter().any(|f| f.hit_test(Point::new(30.0, 100.0), 0.0)));
        assert!(bg_patches.iter().any(|f| f.hit_test(Point::new(170.0, 100.0), 0.0)));
    }

    #[test]
    fn self_crossing_brush_and_full_coverage_work_cleanly() {
        let base_color = Color::rgb(180, 120, 60);
        let small = FillShape::new(
            ElementId(5),
            2,
            base_color,
            vec![vec![[45.0, 45.0], [55.0, 45.0], [55.0, 55.0], [45.0, 55.0]]],
        );
        let huge = make_brush_outline(&[(0.0, 50.0), (50.0, 50.0), (100.0, 50.0)], 64.0);
        let full = shade_fills_with_outline(&huge, 64.0, ShadeMode::Darken, &[&small]);
        assert_eq!(full.replaced_ids, vec![ElementId(5)]);
        assert_eq!(full.added_pieces.len(), 1);
        assert_eq!(full.added_pieces[0].color, base_color.shaded(ShadeMode::Darken));

        // Self-crossing X brush over a large fill must NOT punch an EvenOdd hole at the crossing!
        let large = FillShape::new(
            ElementId(6),
            2,
            base_color,
            vec![vec![[0.0, 0.0], [200.0, 0.0], [200.0, 200.0], [0.0, 200.0]]],
        );
        let loop_brush = make_brush_outline(
            &[
                (40.0, 40.0),
                (100.0, 100.0),
                (160.0, 160.0),
                (160.0, 40.0),
                (100.0, 100.0),
                (40.0, 160.0),
            ],
            24.0,
        );
        let crossed = shade_fills_with_outline(&loop_brush, 24.0, ShadeMode::Darken, &[&large]);
        let mut fills = vec![large];
        let mut next_id = 50;
        apply_outcome_to_vec(&mut fills, &mut next_id, crossed);
        assert_pairwise_disjoint(&fills);

        let dark_color = base_color.shaded(ShadeMode::Darken);
        assert!(
            fills
                .iter()
                .any(|f| f.color == dark_color && f.hit_test(Point::new(100.0, 100.0), 0.0)),
            "self-crossing center (100, 100) must remain solidly shaded"
        );
    }

    #[test]
    fn pure_black_fill_is_not_re_emitted_on_darken_but_still_occludes_below() {
        let below = FillShape::new(
            ElementId(1),
            1,
            Color::rgb(200, 200, 200),
            vec![vec![[0.0, 0.0], [100.0, 0.0], [100.0, 100.0], [0.0, 100.0]]],
        );
        let top_black = FillShape::new(
            ElementId(2),
            5,
            Color::rgb(0, 0, 0),
            vec![vec![[0.0, 0.0], [100.0, 0.0], [100.0, 100.0], [0.0, 100.0]]],
        );
        let brush = make_brush_outline(&[(20.0, 50.0), (80.0, 50.0)], 24.0);
        let out = shade_fills_with_outline(&brush, 24.0, ShadeMode::Darken, &[&below, &top_black]);
        assert!(
            out.is_empty(),
            "opaque pure-black fill cannot darken further and must shield the fill behind it"
        );
    }
}
