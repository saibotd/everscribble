// SPDX-License-Identifier: ISC

use serde::{Deserialize, Serialize};

use crate::color::{Color, MUTED_BG, PAPER_BG, ShadeMode, WHITE_BG};
use crate::element::Aabb;
use crate::stroke::ToolKind;

/// Active interactive canvas tool.
/// NOTE: Append new variants at the end to preserve `postcard` compatibility.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum CanvasTool {
    #[default]
    Pen,
    Brush,
    Calligraphy,
    Select,
    Hand,
    Area,
    Fill,
    Eraser,
    Darken,
    Brighten,
}

pub const ERASER_MIN_WIDTH: f64 = 4.0;
pub const ERASER_MAX_WIDTH: f64 = 80.0;
pub const ERASER_DEFAULT_WIDTH: f64 = 20.0;
pub const ERASER_SIZE_PRESETS: [f64; 3] = [10.0, 22.0, 44.0];

pub const FILL_MIN_GAP_CLOSE: f64 = 0.0;
pub const FILL_MAX_GAP_CLOSE: f64 = 24.0;
pub const FILL_DEFAULT_GAP_CLOSE: f64 = 6.0;
pub const FILL_GAP_CLOSE_PRESETS: [f64; 3] = [0.0, 6.0, 14.0];

impl CanvasTool {
    pub fn as_stroke_tool(self) -> Option<ToolKind> {
        match self {
            CanvasTool::Pen => Some(ToolKind::Pen),
            CanvasTool::Brush => Some(ToolKind::Brush),
            CanvasTool::Calligraphy => Some(ToolKind::Calligraphy),
            CanvasTool::Select
            | CanvasTool::Hand
            | CanvasTool::Area
            | CanvasTool::Fill
            | CanvasTool::Eraser
            | CanvasTool::Darken
            | CanvasTool::Brighten => None,
        }
    }

    pub fn shade_mode(self) -> Option<ShadeMode> {
        match self {
            CanvasTool::Darken => Some(ShadeMode::Darken),
            CanvasTool::Brighten => Some(ShadeMode::Brighten),
            _ => None,
        }
    }
}

/// Active tab inside the collapsible right-hand sidebar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum SidebarTab {
    #[default]
    Areas,
    Timeline,
}

/// Per-document flat background color tone (no artificial texture overlay).
/// Note: Variant order keeps `Paper = 0`, `White = 1` so earlier `.escr` files
/// remain safely deserializable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum BackgroundStyle {
    #[default]
    Paper,
    White,
    Muted,
    Custom(Color),
}

impl BackgroundStyle {
    pub const PRESETS: [BackgroundStyle; 3] = [
        BackgroundStyle::Paper,
        BackgroundStyle::White,
        BackgroundStyle::Muted,
    ];

    pub fn label(self) -> String {
        match self {
            BackgroundStyle::Paper => "Warm Paper".to_string(),
            BackgroundStyle::White => "Pure White".to_string(),
            BackgroundStyle::Muted => "Muted".to_string(),
            BackgroundStyle::Custom(c) => format!("Custom ({})", c.to_hex_rgb()),
        }
    }

    pub fn base_color(self) -> Color {
        match self {
            BackgroundStyle::Paper => PAPER_BG,
            BackgroundStyle::White => WHITE_BG,
            BackgroundStyle::Muted => MUTED_BG,
            BackgroundStyle::Custom(c) => c.with_alpha(255),
        }
    }

    pub fn is_dark(self) -> bool {
        self.base_color().is_dark()
    }
}

/// Per-document settings stored inside each `.escr` SQLite database.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DocumentSettings {
    pub background: BackgroundStyle,
    /// Whether the background guide grid is rendered on the canvas (never exported to SVG).
    pub grid_enabled: bool,
    /// Spacing of minor grid lines in world units (`5.0..=200.0`).
    pub grid_size: f64,
    /// Grid line opacity (`0.0..=1.0`).
    pub grid_opacity: f32,
    /// Whether the collapsible right sidebar (`Areas` | `Timeline`) is open.
    pub sidebar_open: bool,
    /// Active tab in the right sidebar. Area overlays render on canvas only when
    /// `sidebar_open && sidebar_tab == SidebarTab::Areas`.
    pub sidebar_tab: SidebarTab,
}

impl Default for DocumentSettings {
    fn default() -> Self {
        Self {
            background: BackgroundStyle::Paper,
            grid_enabled: false,
            grid_size: 25.0,
            grid_opacity: 0.35,
            sidebar_open: false,
            sidebar_tab: SidebarTab::Areas,
        }
    }
}

impl DocumentSettings {
    /// Area frames are visible on canvas only when the right sidebar is open
    /// AND showing the `Areas` tab.
    pub fn shows_areas_on_canvas(&self) -> bool {
        self.sidebar_open && self.sidebar_tab == SidebarTab::Areas
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct AreaId(pub i64);

/// A named rectangular region on the infinite canvas used to organize sections
/// and export specific slices to SVG. Areas are non-printing and never exported
/// as part of the drawing.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CanvasArea {
    pub id: AreaId,
    pub name: String,
    pub bounds: Aabb,
    pub visible: bool,
    /// Last `.svg` file path this area was exported to (for 1-click re-export).
    pub last_export_path: Option<String>,
    /// If `true`, elements intersecting the area edge are included in SVG export.
    /// If `false`, only elements fully contained inside `bounds` are exported.
    pub include_partial: bool,
}

impl CanvasArea {
    pub fn normalized(id: AreaId, name: String, x0: f64, y0: f64, x1: f64, y1: f64) -> Self {
        Self {
            id,
            name,
            bounds: Aabb {
                min_x: x0.min(x1),
                min_y: y0.min(y1),
                max_x: x0.max(x1),
                max_y: y0.max(y1),
            },
            visible: true,
            last_export_path: None,
            include_partial: true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canvas_area_normalizes_reversed_corners() {
        let a = CanvasArea::normalized(AreaId(1), "Panel 1".into(), 200.0, 300.0, -50.0, 20.0);
        assert_eq!(a.bounds.min_x, -50.0);
        assert_eq!(a.bounds.min_y, 20.0);
        assert_eq!(a.bounds.max_x, 200.0);
        assert_eq!(a.bounds.max_y, 300.0);
        assert!(a.visible);
        assert!(a.include_partial);
        assert!(a.last_export_path.is_none());
    }

    #[test]
    fn background_styles_report_expected_colors_and_darkness() {
        assert!(!BackgroundStyle::Paper.is_dark());
        assert!(!BackgroundStyle::White.is_dark());
        assert!(!BackgroundStyle::Muted.is_dark());
        assert_eq!(BackgroundStyle::Muted.base_color(), MUTED_BG);
        assert_eq!(BackgroundStyle::Muted.label(), "Muted");

        let custom_dark = BackgroundStyle::Custom(Color::rgb(0x10, 0x20, 0x30));
        assert!(custom_dark.is_dark());
        assert_eq!(custom_dark.label(), "Custom (#102030)");

        let custom_light = BackgroundStyle::Custom(Color::rgb(0xE8, 0xF4, 0xEA));
        assert!(!custom_light.is_dark());
        assert_eq!(custom_light.base_color(), Color::rgb(0xE8, 0xF4, 0xEA));
    }
}
