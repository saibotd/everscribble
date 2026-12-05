// SPDX-License-Identifier: ISC

use std::collections::HashMap;

use es_core::{Aabb, FillShape, Stroke};
use kurbo::PathEl;
use resvg::tiny_skia::{FillRule, Paint, PathBuilder, Pixmap, Transform};

/// Result of attempting a bounded vector flood-fill at a world-space seed point.
#[derive(Debug, Clone)]
pub enum FloodFillOutcome {
    /// Successfully traced an enclosed region into one or more world-space polygon
    /// contours (outer boundary plus any interior holes) rendered with `EvenOdd`.
    Filled {
        contours: Vec<Vec<[f64; 2]>>,
        world_area: f64,
    },
    /// The clicked point landed directly on solid stroke ink.
    HitStroke,
    /// The flood fill escaped to the boundary of `search_bounds` (not enclosed)
    /// or the region was too tiny to vectorize.
    Unenclosed,
}

/// Rasterizes nearby strokes (and any non-seed barrier fills, such as carved
/// stroke fragments) into a bounded mask buffer, runs a 4-connected scanline
/// flood fill (with automatic micro-gap closing fallback for tiny freehand gaps),
/// overfills/traps the flooded mask cleanly underneath the enclosing ink strokes,
/// and extracts smooth simplified sub-pixel vector contours.
pub fn flood_fill_strokes(
    strokes: &[&Stroke],
    barrier_fills: &[&FillShape],
    seed_world: [f64; 2],
    search_bounds: &Aabb,
    max_dim_px: u32,
) -> FloodFillOutcome {
    if !search_bounds.is_valid()
        || !search_bounds.contains_point(seed_world[0], seed_world[1])
    {
        return FloodFillOutcome::Unenclosed;
    }

    let bw = search_bounds.width();
    let bh = search_bounds.height();
    if bw < 1e-3 || bh < 1e-3 {
        return FloodFillOutcome::Unenclosed;
    }

    let max_dim = max_dim_px.clamp(256, 1600) as f64;
    let scale = max_dim / bw.max(bh);
    let w = ((bw * scale).ceil() as u32).clamp(16, 1600);
    let h = ((bh * scale).ceil() as u32).clamp(16, 1600);
    let sx = w as f64 / bw;
    let sy = h as f64 / bh;

    let Some(mut pixmap) = Pixmap::new(w, h) else {
        return FloodFillOutcome::Unenclosed;
    };

    let transform = Transform::from_row(
        sx as f32,
        0.0,
        0.0,
        sy as f32,
        (-search_bounds.min_x * sx) as f32,
        (-search_bounds.min_y * sy) as f32,
    );

    let mut paint = Paint {
        anti_alias: true,
        ..Paint::default()
    };
    paint.set_color_rgba8(255, 255, 255, 255);

    for stroke in strokes {
        rasterize_bezpath(&mut pixmap, &stroke.outline(), &paint, FillRule::Winding, transform);
    }
    for fill in barrier_fills {
        rasterize_bezpath(&mut pixmap, &fill.outline(), &paint, FillRule::EvenOdd, transform);
    }

    let seed_x = ((seed_world[0] - search_bounds.min_x) * sx).floor() as i64;
    let seed_y = ((seed_world[1] - search_bounds.min_y) * sy).floor() as i64;
    if seed_x <= 0 || seed_y <= 0 || seed_x >= (w as i64 - 1) || seed_y >= (h as i64 - 1) {
        return FloodFillOutcome::Unenclosed;
    }
    let sx_u = seed_x as usize;
    let sy_u = seed_y as usize;

    let w_usize = w as usize;
    let h_usize = h as usize;
    let data = pixmap.data();

    // Direct click on solid ink core -> recolor that stroke instead of flood-filling.
    if data[(sy_u * w_usize + sx_u) * 4 + 3] >= 96 {
        return FloodFillOutcome::HitStroke;
    }

    // Build binary barrier mask (alpha >= 48 catches thin strokes & anti-aliased edges cleanly).
    let mut barrier = vec![0u8; w_usize * h_usize];
    for i in 0..(w_usize * h_usize) {
        if data[i * 4 + 3] >= 48 {
            barrier[i] = 1;
        }
    }

    if barrier[sy_u * w_usize + sx_u] != 0 {
        return FloodFillOutcome::HitStroke;
    }

    // Pass 1: exact scanline flood fill on unmodified barriers.
    let mut mask = if let Some(m) = scanline_flood(&barrier, w_usize, h_usize, sx_u, sy_u) {
        m
    } else {
        // Pass 2: close tiny freehand hairline gaps (~5-6px) with a 3px barrier dilation
        // and retry flood fill. If enclosed now, expand back cleanly to the real ink walls
        // while staying bounded across the bridged gap!
        let closed = dilate_binary(&barrier, w_usize, h_usize, 3);
        if closed[sy_u * w_usize + sx_u] != 0 {
            return FloodFillOutcome::Unenclosed;
        }
        let Some(mut m) = scanline_flood(&closed, w_usize, h_usize, sx_u, sy_u) else {
            return FloodFillOutcome::Unenclosed;
        };
        // Recover the 3px margin inside `closed` without leaking past the gap bridge.
        overfill_into_barriers(&mut m, &closed, w_usize, h_usize, 3);
        m
    };

    // Overfill / trap the flooded mask up to 4 pixels deep *inside* the enclosing
    // barrier strokes (stopping before the outer skin of every stroke so color
    // NEVER pokes out the far side of thin lines, while completely eliminating
    // white anti-aliasing halos and tight-corner gaps when placed behind the ink!).
    overfill_into_barriers(&mut mask, &barrier, w_usize, h_usize, 4);

    let filled_pixels = mask.iter().filter(|&&v| v != 0).count();
    if filled_pixels < 4 {
        return FloodFillOutcome::Unenclosed;
    }

    let raw_loops = trace_mask_contours(&mask, w_usize, h_usize);
    let mut contours = Vec::with_capacity(raw_loops.len());
    for ring in raw_loops {
        let simplified = simplify_closed_ring(&ring, 0.45);
        if simplified.len() >= 3 {
            let world_ring: Vec<[f64; 2]> = simplified
                .into_iter()
                .map(|[px, py]| {
                    [
                        search_bounds.min_x + px / sx,
                        search_bounds.min_y + py / sy,
                    ]
                })
                .collect();
            contours.push(world_ring);
        }
    }

    if contours.is_empty() {
        return FloodFillOutcome::Unenclosed;
    }

    let world_area = filled_pixels as f64 / (sx * sy);
    FloodFillOutcome::Filled {
        contours,
        world_area,
    }
}

fn rasterize_bezpath(
    pixmap: &mut Pixmap,
    outline: &kurbo::BezPath,
    paint: &Paint<'_>,
    rule: FillRule,
    transform: Transform,
) {
    if outline.elements().is_empty() {
        return;
    }
    let mut pb = PathBuilder::new();
    for el in outline.elements() {
        match *el {
            PathEl::MoveTo(p) => pb.move_to(p.x as f32, p.y as f32),
            PathEl::LineTo(p) => pb.line_to(p.x as f32, p.y as f32),
            PathEl::QuadTo(p1, p2) => {
                pb.quad_to(p1.x as f32, p1.y as f32, p2.x as f32, p2.y as f32)
            }
            PathEl::CurveTo(p1, p2, p3) => pb.cubic_to(
                p1.x as f32,
                p1.y as f32,
                p2.x as f32,
                p2.y as f32,
                p3.x as f32,
                p3.y as f32,
            ),
            PathEl::ClosePath => pb.close(),
        }
    }
    if let Some(path) = pb.finish() {
        pixmap.fill_path(&path, paint, rule, transform, None);
    }
}

/// 4-connected scanline flood fill starting at `(seed_x, seed_y)`.
/// Returns `None` if the fill escapes to the outer 1px border (not enclosed).
fn scanline_flood(
    barrier: &[u8],
    w: usize,
    h: usize,
    seed_x: usize,
    seed_y: usize,
) -> Option<Vec<u8>> {
    let mut mask = vec![0u8; w * h];
    let mut stack: Vec<(usize, usize)> = Vec::with_capacity(4096);
    stack.push((seed_x, seed_y));

    while let Some((x, y)) = stack.pop() {
        let row_off = y * w;
        if mask[row_off + x] != 0 || barrier[row_off + x] != 0 {
            continue;
        }

        let mut left = x;
        while left > 0 && mask[row_off + left - 1] == 0 && barrier[row_off + left - 1] == 0 {
            left -= 1;
        }
        let mut right = x;
        while right + 1 < w && mask[row_off + right + 1] == 0 && barrier[row_off + right + 1] == 0 {
            right += 1;
        }

        if left == 0 || right == w - 1 || y == 0 || y == h - 1 {
            return None;
        }

        let mut above_run = false;
        let mut below_run = false;
        for cx in left..=right {
            mask[row_off + cx] = 1;

            let up_open = mask[(y - 1) * w + cx] == 0 && barrier[(y - 1) * w + cx] == 0;
            if up_open && !above_run {
                stack.push((cx, y - 1));
                above_run = true;
            } else if !up_open {
                above_run = false;
            }

            let down_open = mask[(y + 1) * w + cx] == 0 && barrier[(y + 1) * w + cx] == 0;
            if down_open && !below_run {
                stack.push((cx, y + 1));
                below_run = true;
            } else if !down_open {
                below_run = false;
            }
        }
    }

    Some(mask)
}

/// 8-connected binary dilation by `steps` pixels (used for tiny micro-gap closing).
fn dilate_binary(src: &[u8], w: usize, h: usize, steps: usize) -> Vec<u8> {
    let mut cur = src.to_vec();
    let mut next = vec![0u8; w * h];
    for _ in 0..steps {
        next.copy_from_slice(&cur);
        for y in 1..(h - 1) {
            let row = y * w;
            for x in 1..(w - 1) {
                if cur[row + x] != 0 {
                    next[row - w + x - 1] = 1;
                    next[row - w + x] = 1;
                    next[row - w + x + 1] = 1;
                    next[row + x - 1] = 1;
                    next[row + x + 1] = 1;
                    next[row + w + x - 1] = 1;
                    next[row + w + x] = 1;
                    next[row + w + x + 1] = 1;
                }
            }
        }
        std::mem::swap(&mut cur, &mut next);
    }
    cur
}

/// Expands `mask` up to `max_grow` pixels deep into `barrier` pixels using a
/// simultaneous inside-vs-outside Voronoi wavefront.
///
/// Because unfilled exterior pixels (`owner = 2`) claim the outer skin of every
/// stroke first on wave 1, the overfill tucks neatly underneath both thin and
/// thick strokes (up to their centerline or `max_grow` pixels) without ever
/// bleeding past the far side of any stroke.
fn overfill_into_barriers(
    mask: &mut [u8],
    barrier: &[u8],
    w: usize,
    h: usize,
    max_grow: usize,
) {
    if max_grow == 0 {
        return;
    }

    // 0 = unclaimed barrier pixel, 1 = inside / overfill, 2 = outside / protected outer skin
    let mut owner = vec![0u8; w * h];
    for i in 0..(w * h) {
        if mask[i] != 0 {
            owner[i] = 1;
        } else if barrier[i] == 0 {
            owner[i] = 2;
        }
    }

    let mut inside_frontier: Vec<(usize, usize)> = Vec::new();
    let mut outside_frontier: Vec<(usize, usize)> = Vec::new();

    for y in 1..(h - 1) {
        let row = y * w;
        for x in 1..(w - 1) {
            let idx = row + x;
            if owner[idx] != 0 {
                continue;
            }
            let nbs = [idx - 1, idx + 1, idx - w, idx + w];
            let touches_out = nbs.iter().any(|&n| owner[n] == 2);
            let touches_in = nbs.iter().any(|&n| owner[n] == 1);
            if touches_out {
                outside_frontier.push((x, y));
            } else if touches_in {
                inside_frontier.push((x, y));
            }
        }
    }

    for &(x, y) in &outside_frontier {
        owner[y * w + x] = 2;
    }
    for &(x, y) in &inside_frontier {
        let idx = y * w + x;
        if owner[idx] == 0 {
            owner[idx] = 1;
            mask[idx] = 1;
        }
    }

    for _step in 1..max_grow {
        if inside_frontier.is_empty() {
            break;
        }
        let mut next_out = Vec::new();
        for &(x, y) in &outside_frontier {
            for (nx, ny) in [(x - 1, y), (x + 1, y), (x, y - 1), (x, y + 1)] {
                if nx == 0 || ny == 0 || nx >= w - 1 || ny >= h - 1 {
                    continue;
                }
                let nidx = ny * w + nx;
                if owner[nidx] == 0 {
                    owner[nidx] = 2;
                    next_out.push((nx, ny));
                }
            }
        }
        let mut next_in = Vec::new();
        for &(x, y) in &inside_frontier {
            for (nx, ny) in [(x - 1, y), (x + 1, y), (x, y - 1), (x, y + 1)] {
                if nx == 0 || ny == 0 || nx >= w - 1 || ny >= h - 1 {
                    continue;
                }
                let nidx = ny * w + nx;
                if owner[nidx] == 0 {
                    owner[nidx] = 1;
                    mask[nidx] = 1;
                    next_in.push((nx, ny));
                }
            }
        }
        outside_frontier = next_out;
        inside_frontier = next_in;
    }
}

/// Directed unit-grid edge represented by start corner `(x, y)` and direction:
/// `0 = East (+x)`, `1 = South (+y)`, `2 = West (-x)`, `3 = North (-y)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct GridEdge {
    x: u32,
    y: u32,
    dir: u8,
}

impl GridEdge {
    fn end(self) -> (u32, u32) {
        match self.dir {
            0 => (self.x + 1, self.y),
            1 => (self.x, self.y + 1),
            2 => (self.x - 1, self.y),
            _ => (self.x, self.y - 1),
        }
    }

    fn midpoint(self) -> [f64; 2] {
        let (ex, ey) = self.end();
        [(self.x as f64 + ex as f64) * 0.5, (self.y as f64 + ey as f64) * 0.5]
    }
}

/// Extracts all closed boundary loops (outer boundary + interior holes) from a
/// binary mask whose outer 1px border is guaranteed zero. Taking the midpoints
/// of unit boundary edges matches Marching Squares at isolevel 0.5, eliminating
/// diagonal pixel staircasing while preserving crisp corners.
fn trace_mask_contours(mask: &[u8], w: usize, h: usize) -> Vec<Vec<[f64; 2]>> {
    // At any grid corner, at most 2 outgoing boundary edges can exist.
    let mut outgoing: HashMap<(u32, u32), Vec<u8>> = HashMap::new();

    for y in 1..(h - 1) {
        let row = y * w;
        for x in 1..(w - 1) {
            if mask[row + x] == 0 {
                continue;
            }
            let xu = x as u32;
            let yu = y as u32;
            // Filled pixel is always to the RIGHT of each directed boundary edge.
            if mask[row - w + x] == 0 {
                outgoing.entry((xu, yu)).or_default().push(0); // East
            }
            if mask[row + x + 1] == 0 {
                outgoing.entry((xu + 1, yu)).or_default().push(1); // South
            }
            if mask[row + w + x] == 0 {
                outgoing.entry((xu + 1, yu + 1)).or_default().push(2); // West
            }
            if mask[row + x - 1] == 0 {
                outgoing.entry((xu, yu + 1)).or_default().push(3); // North
            }
        }
    }

    let mut loops = Vec::new();
    let mut keys: Vec<(u32, u32)> = outgoing.keys().copied().collect();
    keys.sort_unstable();

    for start_pt in keys {
        loop {
            let Some(first_dir) = outgoing.get_mut(&start_pt).and_then(|v| v.pop()) else {
                break;
            };
            let mut ring = Vec::new();
            let mut cur_edge = GridEdge {
                x: start_pt.0,
                y: start_pt.1,
                dir: first_dir,
            };

            loop {
                ring.push(cur_edge.midpoint());
                let next_pt = cur_edge.end();
                if next_pt == start_pt {
                    break;
                }
                let Some(candidates) = outgoing.get_mut(&next_pt) else {
                    break;
                };
                if candidates.is_empty() {
                    break;
                }
                // Prefer sharpest right turn at saddle points so loops never cross.
                let pref = [
                    (cur_edge.dir + 1) & 3,
                    cur_edge.dir,
                    (cur_edge.dir + 3) & 3,
                    (cur_edge.dir + 2) & 3,
                ];
                let chosen_idx = pref
                    .iter()
                    .find_map(|&d| candidates.iter().position(|&c| c == d))
                    .unwrap_or(0);
                let next_dir = candidates.swap_remove(chosen_idx);
                cur_edge = GridEdge {
                    x: next_pt.0,
                    y: next_pt.1,
                    dir: next_dir,
                };
            }

            if ring.len() >= 3 {
                loops.push(ring);
            }
        }
    }

    loops
}

/// Closed-loop Ramer-Douglas-Peucker simplification in pixel space.
fn simplify_closed_ring(ring: &[[f64; 2]], epsilon: f64) -> Vec<[f64; 2]> {
    let n = ring.len();
    if n <= 4 {
        return ring.to_vec();
    }

    // Split ring at index 0 and the vertex farthest from ring[0].
    let p0 = ring[0];
    let mut split = 1usize;
    let mut max_d2 = -1.0_f64;
    for (i, &p) in ring.iter().enumerate().skip(1) {
        let dx = p[0] - p0[0];
        let dy = p[1] - p0[1];
        let d2 = dx * dx + dy * dy;
        if d2 > max_d2 {
            max_d2 = d2;
            split = i;
        }
    }
    if max_d2 < 1e-6 {
        return Vec::new();
    }

    let eps_sq = epsilon * epsilon;
    let mut first_half = Vec::new();
    rdp_open(&ring[0..=split], eps_sq, &mut first_half);

    let mut second_slice = Vec::with_capacity(n - split + 1);
    second_slice.extend_from_slice(&ring[split..]);
    second_slice.push(ring[0]);
    let mut second_half = Vec::new();
    rdp_open(&second_slice, eps_sq, &mut second_half);

    let mut out = Vec::with_capacity(first_half.len() + second_half.len());
    out.extend_from_slice(&first_half);
    if second_half.len() > 2 {
        out.extend_from_slice(&second_half[1..second_half.len() - 1]);
    }
    out
}

fn rdp_open(pts: &[[f64; 2]], eps_sq: f64, out: &mut Vec<[f64; 2]>) {
    if pts.len() <= 2 {
        out.extend_from_slice(pts);
        return;
    }

    let a = pts[0];
    let b = pts[pts.len() - 1];
    let mut max_dist_sq = -1.0_f64;
    let mut max_idx = 0usize;

    for (i, &p) in pts.iter().enumerate().take(pts.len() - 1).skip(1) {
        let d2 = point_segment_dist_sq(p, a, b);
        if d2 > max_dist_sq {
            max_dist_sq = d2;
            max_idx = i;
        }
    }

    if max_dist_sq > eps_sq && max_idx > 0 && max_idx < pts.len() - 1 {
        let mut left = Vec::new();
        let mut right = Vec::new();
        rdp_open(&pts[..=max_idx], eps_sq, &mut left);
        rdp_open(&pts[max_idx..], eps_sq, &mut right);
        out.extend_from_slice(&left);
        out.extend_from_slice(&right[1..]);
    } else {
        out.push(a);
        out.push(b);
    }
}

fn point_segment_dist_sq(p: [f64; 2], a: [f64; 2], b: [f64; 2]) -> f64 {
    let dx = b[0] - a[0];
    let dy = b[1] - a[1];
    let len_sq = dx * dx + dy * dy;
    if len_sq < 1e-12 {
        let ex = p[0] - a[0];
        let ey = p[1] - a[1];
        return ex * ex + ey * ey;
    }
    let t = (((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / len_sq).clamp(0.0, 1.0);
    let cx = a[0] + t * dx;
    let cy = a[1] + t * dy;
    let ex = p[0] - cx;
    let ey = p[1] - cy;
    ex * ex + ey * ey
}
