// SPDX-License-Identifier: ISC

pub mod camera;
pub mod color;
pub mod document;
pub mod element;
pub mod eraser;
pub mod spatial;
pub mod stabilizer;
pub mod stroke;

pub use camera::Camera;
pub use color::{Color, MUTED_BG, PAPER_BG, Palette, WHITE_BG};
pub use document::{
    AreaId, BackgroundStyle, CanvasArea, CanvasTool, DocumentSettings, ERASER_DEFAULT_WIDTH,
    ERASER_MAX_WIDTH, ERASER_MIN_WIDTH, ERASER_SIZE_PRESETS, SidebarTab,
};
pub use element::{Aabb, AssetKind, AssetPlacement, Element, ElementId, FillShape};
pub use eraser::{bezpath_to_contours, build_eraser_capsule, carve_element_with_capsule};
pub use spatial::SpatialIndex;
pub use stabilizer::StrokeStabilizer;
pub use stroke::{
    CALLIGRAPHY_NIB_ANGLE_DEG, Stroke, StrokePoint, StrokeStyle, ToolKind, brush_tilt_ellipse,
    build_stroke_outline, calligraphy_nib_angle_rad, pen_tilt_width_factor,
    simplify_stroke_points,
};
