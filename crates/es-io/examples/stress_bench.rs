// SPDX-License-Identifier: ISC

//! Synthetic 20,000-stroke stress benchmark verifying:
//! 1. Ramer-Douglas-Peucker simplification + variable-width outline generation
//! 2. `rstar` SpatialIndex bulk-load & viewport culling query latency
//! 3. `tiny-skia` zoomed-out LOD chunk tile rasterization latency
//!
//! Run with: `cargo run --release -p es-io --example stress_bench`

use std::f64::consts::PI;
use std::time::Instant;

use es_core::{
    Aabb, ElementId, Palette, SpatialIndex, Stroke, StrokePoint, StrokeStyle, ToolKind,
    simplify_stroke_points,
};
use es_io::rasterize_strokes_chunk;

fn main() {
    const STROKE_COUNT: usize = 20_000;
    const POINTS_PER_STROKE: usize = 40;
    const WORLD_SPAN: f64 = 20_000.0;

    let palette = Palette::default();
    let tools = [ToolKind::Pen, ToolKind::Brush, ToolKind::Calligraphy];

    let t_gen = Instant::now();
    let mut strokes = Vec::with_capacity(STROKE_COUNT);
    let mut raw_point_total = 0usize;
    let mut simplified_point_total = 0usize;

    for i in 0..STROKE_COUNT {
        // Deterministic pseudo-random spread across 20,000 x 20,000 world space.
        let mut h = (i as u64).wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        let ox = ((h >> 16) % (WORLD_SPAN as u64)) as f64 - WORLD_SPAN * 0.5;
        h = h.wrapping_mul(6364136223846793005).wrapping_add(1);
        let oy = ((h >> 16) % (WORLD_SPAN as u64)) as f64 - WORLD_SPAN * 0.5;

        let tool = tools[i % tools.len()];
        let color = palette.get(i % 6);
        let style = StrokeStyle {
            tool,
            color,
            base_width: tool.default_width(),
        };

        let mut pts = Vec::with_capacity(POINTS_PER_STROKE);
        for j in 0..POINTS_PER_STROKE {
            let t = j as f64 / (POINTS_PER_STROKE - 1) as f64;
            let x = ox + t * 140.0;
            let y = oy + (t * PI * 2.0).sin() * 24.0;
            let p = (0.25 + 0.65 * (t * PI).sin()) as f32;
            pts.push(StrokePoint::new(x, y, p, (j * 5) as u64));
        }
        raw_point_total += pts.len();
        let eps = (style.base_width * 0.035).clamp(0.12, 0.85);
        simplified_point_total += simplify_stroke_points(&pts, eps).len();

        strokes.push(Stroke::new(ElementId(i as i64 + 1), i as i64 + 1, style, pts));
    }
    let gen_ms = t_gen.elapsed().as_secs_f64() * 1000.0;

    // 1. Spatial index bulk load & 1,000 viewport culling queries
    let t_idx = Instant::now();
    let spatial = SpatialIndex::bulk_load(strokes.iter().map(|s| (s.id, s.bounds)));
    let idx_ms = t_idx.elapsed().as_secs_f64() * 1000.0;

    let t_query = Instant::now();
    let mut total_hits = 0usize;
    for q in 0..1_000 {
        let cx = ((q * 317) % 16_000) as f64 - 8_000.0;
        let cy = ((q * 521) % 16_000) as f64 - 8_000.0;
        let vp = Aabb {
            min_x: cx - 640.0,
            min_y: cy - 400.0,
            max_x: cx + 640.0,
            max_y: cy + 400.0,
        };
        total_hits += spatial.query_rect(&vp).len();
    }
    let query_us = (t_query.elapsed().as_secs_f64() * 1_000_000.0) / 1_000.0;

    // 2. Outline generation throughput (1,000 strokes)
    let t_outline = Instant::now();
    let mut path_elements = 0usize;
    for s in strokes.iter().take(1_000) {
        path_elements += s.outline().elements().len();
    }
    let outline_ms = t_outline.elapsed().as_secs_f64() * 1000.0;

    // 3. Zoomed-out LOD chunk rasterization (1024x1024 chunk at 256px tile)
    let chunk_bounds = Aabb {
        min_x: -512.0,
        min_y: -512.0,
        max_x: 512.0,
        max_y: 512.0,
    };
    let chunk_ids = spatial.query_rect(&chunk_bounds);
    let chunk_strokes: Vec<&Stroke> = chunk_ids
        .iter()
        .filter_map(|id| strokes.get((id.0 - 1) as usize))
        .collect();
    let t_chunk = Instant::now();
    let tile = rasterize_strokes_chunk(&chunk_strokes, &chunk_bounds, 256).unwrap();
    let chunk_ms = t_chunk.elapsed().as_secs_f64() * 1000.0;

    println!("=== Everscribble Stress Benchmark ({STROKE_COUNT} strokes) ===");
    println!(
        "Generation + RDP stats : {gen_ms:.1} ms ({raw_point_total} raw pts -> {simplified_point_total} simplified pts, {:.1}% reduction)",
        (1.0 - simplified_point_total as f64 / raw_point_total as f64) * 100.0
    );
    println!("SpatialIndex bulk_load : {idx_ms:.2} ms ({} indexed)", spatial.len());
    println!(
        "Viewport R-tree query  : {query_us:.1} us avg (avg {:.1} visible strokes/frame)",
        total_hits as f64 / 1_000.0
    );
    println!(
        "Outline build (1k)     : {outline_ms:.2} ms ({path_elements} BezPath els)"
    );
    println!(
        "LOD chunk raster (256) : {chunk_ms:.2} ms ({} strokes -> {}x{} RGBA tile)",
        chunk_strokes.len(),
        tile.width,
        tile.height
    );
}
