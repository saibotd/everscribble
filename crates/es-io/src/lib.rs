// SPDX-License-Identifier: ISC

mod fill;

use std::fmt::Write as _;
use std::path::Path;

use base64::Engine as _;
use es_core::{Aabb, AssetKind, Element, Stroke};
use kurbo::PathEl;
use thiserror::Error;

pub use fill::{FloodFillOutcome, flood_fill_strokes};

#[derive(Debug, Error)]
pub enum IoError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("Image decode error: {0}")]
    Image(#[from] image::ImageError),
    #[error("SVG parse error: {0}")]
    Svg(#[from] resvg::usvg::Error),
    #[error("Unsupported file format: {0}")]
    UnsupportedFormat(String),
    #[error("Invalid target raster dimensions")]
    InvalidDimensions,
}

pub type Result<T> = std::result::Result<T, IoError>;

#[derive(Debug, Clone)]
pub struct ImportedAsset {
    pub kind: AssetKind,
    pub mime: String,
    pub width: f64,
    pub height: f64,
    pub data: Vec<u8>,
}

#[derive(Debug, Clone)]
pub struct RgbaBuffer {
    pub width: u32,
    pub height: u32,
    pub premultiplied: bool,
    pub bytes: Vec<u8>,
}

/// Loads and validates a PNG, JPEG, WebP, or SVG file from disk.
pub fn import_file(path: &Path) -> Result<ImportedAsset> {
    let bytes = std::fs::read(path)?;
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();

    if ext == "svg" {
        let opt = resvg::usvg::Options::default();
        let tree = resvg::usvg::Tree::from_data(&bytes, &opt)?;
        let size = tree.size();
        return Ok(ImportedAsset {
            kind: AssetKind::Svg,
            mime: "image/svg+xml".to_string(),
            width: size.width().max(1.0) as f64,
            height: size.height().max(1.0) as f64,
            data: bytes,
        });
    }

    import_raster_bytes(bytes)
}

/// Validates and wraps raw raster image bytes (PNG/JPEG/WebP, e.g. from the clipboard).
pub fn import_raster_bytes(bytes: Vec<u8>) -> Result<ImportedAsset> {
    let format = image::guess_format(&bytes)?;
    let mime = match format {
        image::ImageFormat::Png => "image/png",
        image::ImageFormat::Jpeg => "image/jpeg",
        image::ImageFormat::WebP => "image/webp",
        other => {
            return Err(IoError::UnsupportedFormat(format!("{other:?}")));
        }
    };
    let img = image::load_from_memory_with_format(&bytes, format)?;
    Ok(ImportedAsset {
        kind: AssetKind::Image,
        mime: mime.to_string(),
        width: img.width().max(1) as f64,
        height: img.height().max(1) as f64,
        data: bytes,
    })
}

/// Rasterizes a spatial chunk of strokes into a premultiplied RGBA8 tile texture
/// using `tiny-skia`. Used by the renderer's zoomed-out LOD chunk cache so
/// canvases with tens of thousands of strokes pan and zoom smoothly at 60-120fps.
pub fn rasterize_strokes_chunk(
    strokes: &[&Stroke],
    chunk_bounds: &Aabb,
    tile_px: u32,
) -> Result<RgbaBuffer> {
    use resvg::tiny_skia::{
        FillRule, Paint, PathBuilder, Pixmap, Transform,
    };

    let size = tile_px.clamp(64, 1024);
    let mut pixmap = Pixmap::new(size, size).ok_or(IoError::InvalidDimensions)?;

    let w = chunk_bounds.width().max(1e-3);
    let h = chunk_bounds.height().max(1e-3);
    let sx = size as f32 / w as f32;
    let sy = size as f32 / h as f32;
    let tx = -(chunk_bounds.min_x as f32) * sx;
    let ty = -(chunk_bounds.min_y as f32) * sy;
    let transform = Transform::from_row(sx, 0.0, 0.0, sy, tx, ty);

    let mut paint = Paint {
        anti_alias: true,
        ..Paint::default()
    };

    for stroke in strokes {
        let outline = stroke.outline();
        if outline.elements().is_empty() {
            continue;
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
            let c = stroke.style.color;
            let alpha = ((c.a as f32 / 255.0) * stroke.style.tool.opacity() * 255.0).round() as u8;
            paint.set_color_rgba8(c.r, c.g, c.b, alpha);
            pixmap.fill_path(&path, &paint, FillRule::Winding, transform, None);
        }
    }

    Ok(RgbaBuffer {
        width: size,
        height: size,
        premultiplied: true,
        bytes: pixmap.take(),
    })
}

/// Rasterizes a spatial chunk of vector elements (`Stroke` + `Fill`) into a
/// premultiplied RGBA8 tile texture using `tiny-skia` in exact z-order.
pub fn rasterize_vector_chunk(
    elements: &[&Element],
    chunk_bounds: &Aabb,
    tile_px: u32,
) -> Result<RgbaBuffer> {
    use resvg::tiny_skia::{FillRule, Paint, PathBuilder, Pixmap, Transform};

    let size = tile_px.clamp(64, 1024);
    let mut pixmap = Pixmap::new(size, size).ok_or(IoError::InvalidDimensions)?;

    let w = chunk_bounds.width().max(1e-3);
    let h = chunk_bounds.height().max(1e-3);
    let sx = size as f32 / w as f32;
    let sy = size as f32 / h as f32;
    let tx = -(chunk_bounds.min_x as f32) * sx;
    let ty = -(chunk_bounds.min_y as f32) * sy;
    let transform = Transform::from_row(sx, 0.0, 0.0, sy, tx, ty);

    let mut paint = Paint {
        anti_alias: true,
        ..Paint::default()
    };

    for elem in elements {
        let (outline, color, opacity, fill_rule) = match elem {
            Element::Stroke(stroke) => (
                stroke.outline(),
                stroke.style.color,
                stroke.style.tool.opacity(),
                FillRule::Winding,
            ),
            Element::Fill(fill) => (fill.outline(), fill.color, 1.0, FillRule::EvenOdd),
            Element::Asset(_) => continue,
        };
        if outline.elements().is_empty() {
            continue;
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
            let alpha = ((color.a as f32 / 255.0) * opacity * 255.0).round() as u8;
            paint.set_color_rgba8(color.r, color.g, color.b, alpha);
            pixmap.fill_path(&path, &paint, fill_rule, transform, None);
        }
    }

    Ok(RgbaBuffer {
        width: size,
        height: size,
        premultiplied: true,
        bytes: pixmap.take(),
    })
}

/// Decodes a raster image (PNG/JPEG/WebP) into straight RGBA8 bytes.
pub fn decode_image_rgba(bytes: &[u8]) -> Result<RgbaBuffer> {
    let img = image::load_from_memory(bytes)?.to_rgba8();
    let (width, height) = img.dimensions();
    Ok(RgbaBuffer {
        width,
        height,
        premultiplied: false,
        bytes: img.into_raw(),
    })
}

/// Rasterizes an SVG into premultiplied RGBA8 pixels at the requested resolution
/// (used for crisp zoom-matched LOD textures on the canvas).
pub fn rasterize_svg_rgba(svg_bytes: &[u8], target_w: u32, target_h: u32) -> Result<RgbaBuffer> {
    let w = target_w.clamp(1, 4096);
    let h = target_h.clamp(1, 4096);
    let opt = resvg::usvg::Options::default();
    let tree = resvg::usvg::Tree::from_data(svg_bytes, &opt)?;
    let size = tree.size();
    let sx = w as f32 / size.width().max(1e-3);
    let sy = h as f32 / size.height().max(1e-3);

    let mut pixmap = resvg::tiny_skia::Pixmap::new(w, h).ok_or(IoError::InvalidDimensions)?;
    let transform = resvg::tiny_skia::Transform::from_scale(sx, sy);
    resvg::render(&tree, transform, &mut pixmap.as_mut());

    Ok(RgbaBuffer {
        width: w,
        height: h,
        premultiplied: true,
        bytes: pixmap.take(),
    })
}

pub struct SvgExportOptions {
    /// Explicit world bounds to export (e.g. from a named Area or viewport);
    /// if `None`, exports union of all elements + `margin`.
    pub view_box: Option<Aabb>,
    pub margin: f64,
    /// When `view_box` is `Some`: if `true`, elements partially intersecting
    /// `view_box` are included; if `false`, only elements completely inside
    /// `view_box` are exported.
    pub include_partial: bool,
}

impl Default for SvgExportOptions {
    fn default() -> Self {
        Self {
            view_box: None,
            margin: 24.0,
            include_partial: true,
        }
    }
}

/// Exports canvas elements to a clean, transparent, standards-compliant SVG string.
/// Canvas backgrounds and named areas are never included as part of the exported artwork;
/// passing `view_box = Some(area.bounds)` crops the SVG cleanly to that area and omits
/// off-area elements.
pub fn export_svg<F>(
    elements: &[Element],
    options: &SvgExportOptions,
    mut resolve_asset: F,
) -> String
where
    F: FnMut(&str) -> Option<(AssetKind, String, Vec<u8>)>,
{
    let vb = options.view_box.unwrap_or_else(|| {
        let mut union = Aabb::empty();
        for e in elements {
            union = union.union(&e.bounds());
        }
        if union.is_valid() {
            union.expand(options.margin)
        } else {
            Aabb {
                min_x: 0.0,
                min_y: 0.0,
                max_x: 800.0,
                max_y: 600.0,
            }
        }
    });

    let width = vb.width().max(1.0);
    let height = vb.height().max(1.0);

    let mut svg = String::with_capacity(elements.len() * 256 + 512);
    let _ = writeln!(svg, r#"<?xml version="1.0" encoding="UTF-8"?>"#);
    let _ = writeln!(
        svg,
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="{:.2} {:.2} {:.2} {:.2}" width="{:.2}" height="{:.2}">"#,
        vb.min_x, vb.min_y, width, height, width, height
    );

    // Filter elements against the export viewBox (respecting `include_partial`).
    let mut sorted: Vec<&Element> = elements
        .iter()
        .filter(|e| {
            if options.include_partial {
                e.bounds().intersects(&vb)
            } else {
                vb.contains_aabb(&e.bounds())
            }
        })
        .collect();
    sorted.sort_by_key(|e| (e.z_order(), e.id()));

    for elem in sorted {
        match elem {
            Element::Stroke(stroke) => {
                let outline = stroke.outline();
                if outline.elements().is_empty() {
                    continue;
                }
                let d = outline.to_svg();
                let color_hex = stroke.style.color.to_hex_rgb();
                let opacity = (stroke.style.color.a as f32 / 255.0) * stroke.style.tool.opacity();
                if opacity < 0.999 {
                    let _ = writeln!(
                        svg,
                        r#"  <path d="{}" fill="{}" fill-opacity="{:.3}" />"#,
                        d, color_hex, opacity
                    );
                } else {
                    let _ = writeln!(svg, r#"  <path d="{}" fill="{}" />"#, d, color_hex);
                }
            }
            Element::Asset(asset) => {
                if let Some((_kind, mime, data)) = resolve_asset(&asset.asset_hash) {
                    let b64 = base64::engine::general_purpose::STANDARD.encode(&data);
                    if asset.rotation.abs() > 1e-6 {
                        let c = asset.center();
                        let deg = asset.rotation.to_degrees();
                        let _ = writeln!(
                            svg,
                            r#"  <image x="{:.2}" y="{:.2}" width="{:.2}" height="{:.2}" transform="rotate({:.3} {:.2} {:.2})" href="data:{};base64,{}" preserveAspectRatio="none" />"#,
                            asset.x, asset.y, asset.width, asset.height, deg, c.x, c.y, mime, b64
                        );
                    } else {
                        let _ = writeln!(
                            svg,
                            r#"  <image x="{:.2}" y="{:.2}" width="{:.2}" height="{:.2}" href="data:{};base64,{}" preserveAspectRatio="none" />"#,
                            asset.x, asset.y, asset.width, asset.height, mime, b64
                        );
                    }
                }
            }
            Element::Fill(fill) => {
                let outline = fill.outline();
                if outline.elements().is_empty() {
                    continue;
                }
                let d = outline.to_svg();
                let color_hex = fill.color.to_hex_rgb();
                let opacity = fill.color.a as f32 / 255.0;
                if opacity < 0.999 {
                    let _ = writeln!(
                        svg,
                        r#"  <path d="{}" fill="{}" fill-rule="evenodd" fill-opacity="{:.3}" />"#,
                        d, color_hex, opacity
                    );
                } else {
                    let _ = writeln!(
                        svg,
                        r#"  <path d="{}" fill="{}" fill-rule="evenodd" />"#,
                        d, color_hex
                    );
                }
            }
        }
    }

    svg.push_str("</svg>\n");
    svg
}

#[cfg(test)]
mod tests {
    use super::*;
    use es_core::{Color, ElementId, Stroke, StrokePoint, StrokeStyle};

    #[test]
    fn exported_svg_parses_cleanly_in_usvg() {
        let stroke = Stroke::new(
            ElementId(1),
            1,
            StrokeStyle::pen(Color::rgb(30, 30, 34), 4.0),
            vec![
                StrokePoint::new(0.0, 0.0, 0.4, 0),
                StrokePoint::new(40.0, 20.0, 0.9, 10),
                StrokePoint::new(80.0, 10.0, 0.3, 20),
            ],
        );
        let svg = export_svg(
            &[Element::Stroke(stroke)],
            &SvgExportOptions::default(),
            |_| None,
        );
        assert!(svg.contains("<path "));
        let tree = resvg::usvg::Tree::from_str(&svg, &resvg::usvg::Options::default());
        assert!(tree.is_ok(), "exported SVG must be valid: {svg}");
    }

    #[test]
    fn area_cropped_export_omits_background_and_outside_strokes() {
        let inside = Stroke::new(
            ElementId(1),
            1,
            StrokeStyle::pen(Color::rgb(20, 20, 20), 4.0),
            vec![
                StrokePoint::new(10.0, 10.0, 0.5, 0),
                StrokePoint::new(40.0, 40.0, 0.7, 10),
            ],
        );
        let outside = Stroke::new(
            ElementId(2),
            2,
            StrokeStyle::pen(Color::rgb(200, 0, 0), 4.0),
            vec![
                StrokePoint::new(5000.0, 5000.0, 0.5, 0),
                StrokePoint::new(5050.0, 5050.0, 0.7, 10),
            ],
        );
        let crossing = Stroke::new(
            ElementId(3),
            3,
            StrokeStyle::pen(Color::rgb(0, 0, 200), 4.0),
            vec![
                StrokePoint::new(80.0, 50.0, 0.5, 0),
                StrokePoint::new(140.0, 50.0, 0.7, 10),
            ],
        );
        let opts_partial = SvgExportOptions {
            view_box: Some(Aabb {
                min_x: 0.0,
                min_y: 0.0,
                max_x: 100.0,
                max_y: 100.0,
            }),
            margin: 0.0,
            include_partial: true,
        };
        let all = [
            Element::Stroke(inside),
            Element::Stroke(outside),
            Element::Stroke(crossing),
        ];
        let svg_partial = export_svg(&all, &opts_partial, |_| None);
        assert!(
            !svg_partial.contains("<rect"),
            "background must not be part of the SVG"
        );
        assert!(
            !svg_partial.contains("#c80000"),
            "off-area stroke must be excluded"
        );
        assert!(
            svg_partial.contains("#0000c8"),
            "crossing stroke should be included when include_partial=true"
        );

        let opts_strict = SvgExportOptions {
            include_partial: false,
            ..opts_partial
        };
        let svg_strict = export_svg(&all, &opts_strict, |_| None);
        assert!(
            !svg_strict.contains("#0000c8"),
            "crossing stroke must be excluded when include_partial=false"
        );
        assert!(
            resvg::usvg::Tree::from_str(&svg_strict, &resvg::usvg::Options::default()).is_ok(),
            "exported SVG must parse cleanly"
        );
    }

    #[test]
    fn flood_fill_vectorizes_enclosed_region_and_holes_and_exports_svg() {
        let make_box = |id: i64, min: f64, max: f64| {
            Stroke::new(
                ElementId(id),
                id,
                StrokeStyle::pen(Color::rgb(20, 20, 20), 6.0),
                vec![
                    StrokePoint::new(min, min, 0.7, 0),
                    StrokePoint::new(max, min, 0.7, 10),
                    StrokePoint::new(max, max, 0.7, 20),
                    StrokePoint::new(min, max, 0.7, 30),
                    StrokePoint::new(min, min, 0.7, 40),
                ],
            )
        };

        let outer = make_box(1, 0.0, 200.0);
        let inner = make_box(2, 70.0, 130.0);
        let search = Aabb {
            min_x: -100.0,
            min_y: -100.0,
            max_x: 300.0,
            max_y: 300.0,
        };

        // Outside the box -> Unenclosed
        let out_res = flood_fill_strokes(&[&outer, &inner], &[], [-50.0, -50.0], &search, 512, 3.0);
        assert!(matches!(out_res, FloodFillOutcome::Unenclosed));

        // Directly on the stroke edge -> HitStroke
        let stroke_res =
            flood_fill_strokes(&[&outer, &inner], &[], [100.0, 0.0], &search, 512, 3.0);
        assert!(matches!(stroke_res, FloodFillOutcome::HitStroke));

        // Inside the ring (between outer and inner box) -> Filled with 2 contours (outer + hole)
        let ring_res =
            flood_fill_strokes(&[&outer, &inner], &[], [30.0, 30.0], &search, 512, 3.0);
        let contours = match ring_res {
            FloodFillOutcome::Filled {
                contours,
                world_area,
            } => {
                assert_eq!(contours.len(), 2, "donut fill should have outer + hole contours");
                assert!(world_area > 20_000.0 && world_area < 40_000.0);
                contours
            }
            other => panic!("expected Filled, got {other:?}"),
        };

        let fill = es_core::FillShape::new(ElementId(3), 0, Color::rgb(40, 120, 220), contours);
        assert!(fill.hit_test(kurbo::Point::new(30.0, 30.0), 0.0));
        assert!(!fill.hit_test(kurbo::Point::new(100.0, 100.0), 0.0));

        let svg = export_svg(
            &[Element::Fill(fill), Element::Stroke(outer), Element::Stroke(inner)],
            &SvgExportOptions::default(),
            |_| None,
        );
        assert!(svg.contains(r#"fill-rule="evenodd""#));
        assert!(
            resvg::usvg::Tree::from_str(&svg, &resvg::usvg::Options::default()).is_ok(),
            "exported SVG with FillShape must parse cleanly: {svg}"
        );
    }

    #[test]
    fn flood_fill_overfills_under_ink_without_bleeding_and_closes_micro_gaps() {
        // Thick 12-unit wide box centered on [0..200] x [0..200] (inner ink edge ~6..194,
        // outer ink edge ~-6..206).
        let thick_box = Stroke::new(
            ElementId(1),
            1,
            StrokeStyle::pen(Color::rgb(15, 15, 15), 12.0),
            vec![
                StrokePoint::new(0.0, 0.0, 0.8, 0),
                StrokePoint::new(200.0, 0.0, 0.8, 10),
                StrokePoint::new(200.0, 200.0, 0.8, 20),
                StrokePoint::new(0.0, 200.0, 0.8, 30),
                StrokePoint::new(0.0, 0.0, 0.8, 40),
            ],
        );
        let search = Aabb {
            min_x: -50.0,
            min_y: -50.0,
            max_x: 250.0,
            max_y: 250.0,
        };
        let res = flood_fill_strokes(&[&thick_box], &[], [100.0, 100.0], &search, 600, 3.0);
        let contours = match res {
            FloodFillOutcome::Filled { contours, .. } => contours,
            other => panic!("expected Filled, got {other:?}"),
        };
        let fill = es_core::FillShape::new(ElementId(2), 0, Color::rgb(220, 80, 60), contours);
        // Overfill should tuck well past the inner ink edge (inner edge ~8.0 / 192.0 at p=0.8)
        assert!(
            fill.bounds.min_x <= 6.0 && fill.bounds.max_x >= 194.0,
            "fill should overfill under the ink edge, got bounds {:?}",
            fill.bounds
        );
        // ...while NEVER poking past the outer edge of the stroke (outer edge ~-8.0 / 208.0).
        assert!(
            fill.bounds.min_x > -6.0 && fill.bounds.max_x < 206.0,
            "fill must not bleed past outer ink edge, got bounds {:?}",
            fill.bounds
        );

        // Micro-gap test: with base_width=4.0 at p=0.8 (cap radius ~2.66), starting at
        // x=7.5 leaves a real ~2.2-unit (~4.4px) open gap at the top-left corner.
        let micro_gap_box = Stroke::new(
            ElementId(3),
            3,
            StrokeStyle::pen(Color::rgb(15, 15, 15), 4.0),
            vec![
                StrokePoint::new(7.5, 0.0, 0.8, 0),
                StrokePoint::new(200.0, 0.0, 0.8, 10),
                StrokePoint::new(200.0, 200.0, 0.8, 20),
                StrokePoint::new(0.0, 200.0, 0.8, 30),
                StrokePoint::new(0.0, 0.0, 0.8, 40),
            ],
        );
        let gap_res = flood_fill_strokes(&[&micro_gap_box], &[], [100.0, 100.0], &search, 600, 3.0);
        assert!(
            matches!(gap_res, FloodFillOutcome::Filled { .. }),
            "tiny freehand micro-gap should close cleanly, got {gap_res:?}"
        );
        // With gap_close = 0.0 (exact mode), the open micro-gap must stay Unenclosed!
        let exact_res =
            flood_fill_strokes(&[&micro_gap_box], &[], [100.0, 100.0], &search, 600, 0.0);
        assert!(
            matches!(exact_res, FloodFillOutcome::Unenclosed),
            "exact mode (gap_close=0) must not bridge open gaps"
        );

        // Wide 25-unit open gap -> must still be rejected as Unenclosed!
        let wide_gap_box = Stroke::new(
            ElementId(4),
            4,
            StrokeStyle::pen(Color::rgb(15, 15, 15), 4.0),
            vec![
                StrokePoint::new(30.0, 0.0, 0.8, 0),
                StrokePoint::new(200.0, 0.0, 0.8, 10),
                StrokePoint::new(200.0, 200.0, 0.8, 20),
                StrokePoint::new(0.0, 200.0, 0.8, 30),
                StrokePoint::new(0.0, 0.0, 0.8, 40),
            ],
        );
        let wide_res = flood_fill_strokes(&[&wide_gap_box], &[], [100.0, 100.0], &search, 600, 3.0);
        assert!(
            matches!(wide_res, FloodFillOutcome::Unenclosed),
            "wide open gap must stay Unenclosed"
        );
    }

    #[test]
    fn gap_close_prevents_overspill_into_enclosing_shape_and_respects_adjacent_fills() {
        // Big outer box [0..200]^2 containing an inner box [50..150]^2 that has a
        // 6-unit gap at its top-left corner.
        let outer = Stroke::new(
            ElementId(1),
            1,
            StrokeStyle::pen(Color::rgb(20, 20, 20), 4.0),
            vec![
                StrokePoint::new(0.0, 0.0, 0.7, 0),
                StrokePoint::new(200.0, 0.0, 0.7, 10),
                StrokePoint::new(200.0, 200.0, 0.7, 20),
                StrokePoint::new(0.0, 200.0, 0.7, 30),
                StrokePoint::new(0.0, 0.0, 0.7, 40),
            ],
        );
        let inner_gapped = Stroke::new(
            ElementId(2),
            2,
            StrokeStyle::pen(Color::rgb(20, 20, 20), 4.0),
            vec![
                StrokePoint::new(56.0, 50.0, 0.7, 0),
                StrokePoint::new(150.0, 50.0, 0.7, 10),
                StrokePoint::new(150.0, 150.0, 0.7, 20),
                StrokePoint::new(50.0, 150.0, 0.7, 30),
                StrokePoint::new(50.0, 50.0, 0.7, 40),
            ],
        );
        let search = Aabb {
            min_x: -50.0,
            min_y: -50.0,
            max_x: 250.0,
            max_y: 250.0,
        };

        // With gap_close = 8.0 world units, clicking inside inner_gapped must stay
        // strictly inside [50..150]^2 instead of spilling into the outer [0..200]^2 box!
        let closed_res = flood_fill_strokes(
            &[&outer, &inner_gapped],
            &[],
            [100.0, 100.0],
            &search,
            600,
            8.0,
        );
        let inner_fill = match closed_res {
            FloodFillOutcome::Filled { contours, .. } => {
                es_core::FillShape::new(ElementId(3), 0, Color::rgb(220, 80, 60), contours)
            }
            other => panic!("expected Filled, got {other:?}"),
        };
        assert!(inner_fill.hit_test(kurbo::Point::new(100.0, 100.0), 0.0));
        assert!(
            !inner_fill.hit_test(kurbo::Point::new(20.0, 20.0), 0.0),
            "gap_close must prevent overspill into surrounding outer region"
        );

        // With gap_close = 0.0, the same click spills through the open gap into outer.
        let open_res = flood_fill_strokes(
            &[&outer, &inner_gapped],
            &[],
            [100.0, 100.0],
            &search,
            600,
            0.0,
        );
        let spilled_fill = match open_res {
            FloodFillOutcome::Filled { contours, .. } => {
                es_core::FillShape::new(ElementId(4), 0, Color::rgb(220, 80, 60), contours)
            }
            other => panic!("expected Filled, got {other:?}"),
        };
        assert!(spilled_fill.hit_test(kurbo::Point::new(20.0, 20.0), 0.0));

        // Adjacent barrier fill test: filling right next to an existing barrier_fill
        // must NEVER overfill across the border into the existing fill.
        let left_fill = es_core::FillShape::new(
            ElementId(10),
            0,
            Color::rgb(40, 120, 220),
            vec![vec![[0.0, 0.0], [100.0, 0.0], [100.0, 200.0], [0.0, 200.0]]],
        );
        let right_res = flood_fill_strokes(
            &[&outer],
            &[&left_fill],
            [150.0, 100.0],
            &search,
            600,
            3.0,
        );
        let right_fill = match right_res {
            FloodFillOutcome::Filled { contours, .. } => {
                es_core::FillShape::new(ElementId(11), 0, Color::rgb(80, 180, 80), contours)
            }
            other => panic!("expected Filled, got {other:?}"),
        };
        assert!(right_fill.hit_test(kurbo::Point::new(150.0, 100.0), 0.0));
        assert!(
            right_fill.bounds.min_x >= 99.0,
            "new fill must not overfill across barrier_fill border at x=100, got {:?}",
            right_fill.bounds
        );
    }
}
