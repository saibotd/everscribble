// SPDX-License-Identifier: ISC

use std::f64::consts::{FRAC_PI_2, TAU};

use es_core::CanvasTool;
use gtk4::prelude::*;
use gtk4::{gdk, graphene, gsk};

use crate::canvas::CanvasWidget;
use crate::icons::{
    ICON_AREA_SVG, ICON_BRIGHTEN_SVG, ICON_BRUSH_SVG, ICON_DARKEN_SVG, ICON_ERASER_SVG,
    ICON_FILL_SVG, ICON_PEN_SVG, ICON_QUILL_SVG, ICON_SELECT_SVG, tool_texture,
};
use crate::state::AppState;

/// Center deadzone radius (px).
pub const HUB_RADIUS: f64 = 32.0;
/// Tool ring inner & outer radii (px).
pub const TOOL_INNER_R: f64 = 36.0;
pub const TOOL_OUTER_R: f64 = 96.0;
/// Outer hit-test threshold when in click/tap mode (trigger not held).
pub const OUTER_DISMISS_R: f64 = 112.0;

#[derive(Debug, Clone, Copy)]
pub struct RadialToolEntry {
    pub tool: CanvasTool,
    pub label: &'static str,
    pub svg: &'static str,
}

pub const RADIAL_TOOLS: [RadialToolEntry; 9] = [
    RadialToolEntry {
        tool: CanvasTool::Pen,
        label: "Pen",
        svg: ICON_PEN_SVG,
    },
    RadialToolEntry {
        tool: CanvasTool::Brush,
        label: "Brush",
        svg: ICON_BRUSH_SVG,
    },
    RadialToolEntry {
        tool: CanvasTool::Calligraphy,
        label: "Quill",
        svg: ICON_QUILL_SVG,
    },
    RadialToolEntry {
        tool: CanvasTool::Fill,
        label: "Fill",
        svg: ICON_FILL_SVG,
    },
    RadialToolEntry {
        tool: CanvasTool::Darken,
        label: "Darken",
        svg: ICON_DARKEN_SVG,
    },
    RadialToolEntry {
        tool: CanvasTool::Brighten,
        label: "Brighten",
        svg: ICON_BRIGHTEN_SVG,
    },
    RadialToolEntry {
        tool: CanvasTool::Eraser,
        label: "Eraser",
        svg: ICON_ERASER_SVG,
    },
    RadialToolEntry {
        tool: CanvasTool::Select,
        label: "Select",
        svg: ICON_SELECT_SVG,
    },
    RadialToolEntry {
        tool: CanvasTool::Area,
        label: "Area",
        svg: ICON_AREA_SVG,
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RadialHit {
    Center,
    Tool(CanvasTool),
    Outside,
}

impl RadialHit {
    pub fn tool(self) -> Option<CanvasTool> {
        match self {
            RadialHit::Tool(t) => Some(t),
            RadialHit::Center | RadialHit::Outside => None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct RadialMenuState {
    pub center: (f64, f64),
    pub hovered: RadialHit,
    /// True while the trigger that opened the menu (Space or 2nd pen button) is
    /// still held down. Releasing while hovering a tool selects it and closes;
    /// releasing in the center deadzone keeps the menu open for clicking/tapping.
    pub trigger_held: bool,
}

impl RadialMenuState {
    pub fn open_at(raw_x: f64, raw_y: f64, vw: f64, vh: f64) -> Self {
        let margin = 108.0;

        let cx = if vw <= margin * 2.0 {
            vw * 0.5
        } else {
            raw_x.clamp(margin, vw - margin)
        };
        let cy = if vh <= margin * 2.0 {
            vh * 0.5
        } else {
            raw_y.clamp(margin, vh - margin)
        };

        Self {
            center: (cx, cy),
            hovered: RadialHit::Center,
            trigger_held: true,
        }
    }

    pub fn hit_test(&self, x: f64, y: f64) -> RadialHit {
        let (cx, cy) = self.center;
        let dx = x - cx;
        let dy = y - cy;
        let dist = dx.hypot(dy);

        if dist <= HUB_RADIUS {
            return RadialHit::Center;
        }

        if dist <= OUTER_DISMISS_R || self.trigger_held {
            let angle = dy.atan2(dx);
            let idx = sector_index(angle, RADIAL_TOOLS.len());
            return RadialHit::Tool(RADIAL_TOOLS[idx].tool);
        }

        RadialHit::Outside
    }

    pub fn update_hover(&mut self, x: f64, y: f64) -> bool {
        let next = self.hit_test(x, y);
        if next != self.hovered {
            self.hovered = next;
            true
        } else {
            false
        }
    }
}

/// Cached rasterized SVG textures for the 9 radial tool icons.
#[derive(Default)]
pub struct RadialIconCache {
    textures: Vec<Option<gdk::MemoryTexture>>,
}

impl RadialIconCache {
    pub fn ensure_loaded(&mut self) {
        if !self.textures.is_empty() {
            return;
        }
        let icon_fg = gdk::RGBA::new(0.95, 0.96, 0.98, 1.0);
        self.textures = RADIAL_TOOLS
            .iter()
            .map(|entry| tool_texture(entry.svg, 20, icon_fg))
            .collect();
    }

    fn get(&self, idx: usize) -> Option<&gdk::MemoryTexture> {
        self.textures.get(idx).and_then(|o| o.as_ref())
    }
}

fn sector_index(angle: f64, count: usize) -> usize {
    let step = TAU / count as f64;
    let rel = (angle + FRAC_PI_2 + step * 0.5).rem_euclid(TAU);
    ((rel / step).floor() as usize) % count
}

fn build_annular_wedge(
    cx: f64,
    cy: f64,
    r_inner: f64,
    r_outer: f64,
    start_angle: f64,
    end_angle: f64,
    steps: usize,
) -> gsk::Path {
    let pb = gsk::PathBuilder::new();
    let n = steps.max(4);
    for i in 0..=n {
        let t = i as f64 / n as f64;
        let a = start_angle + (end_angle - start_angle) * t;
        let x = (cx + r_outer * a.cos()) as f32;
        let y = (cy + r_outer * a.sin()) as f32;
        if i == 0 {
            pb.move_to(x, y);
        } else {
            pb.line_to(x, y);
        }
    }
    for i in (0..=n).rev() {
        let t = i as f64 / n as f64;
        let a = start_angle + (end_angle - start_angle) * t;
        let x = (cx + r_inner * a.cos()) as f32;
        let y = (cy + r_inner * a.sin()) as f32;
        pb.line_to(x, y);
    }
    pb.close();
    pb.to_path()
}

fn tool_label(tool: CanvasTool) -> &'static str {
    RADIAL_TOOLS
        .iter()
        .find(|e| e.tool == tool)
        .map(|e| e.label)
        .unwrap_or("Hand")
}

pub fn draw_radial_menu(
    widget: &CanvasWidget,
    snapshot: &gtk4::Snapshot,
    state: &AppState,
    menu: &RadialMenuState,
    icons: &mut RadialIconCache,
) {
    icons.ensure_loaded();

    let (cx, cy) = menu.center;
    let cxf = cx as f32;
    let cyf = cy as f32;

    // 1. Soft ambient backdrop disc behind the wheel for depth & contrast.
    {
        let bg_pb = gsk::PathBuilder::new();
        bg_pb.add_circle(
            &graphene::Point::new(cxf, cyf + 3.0),
            (TOOL_OUTER_R + 7.0) as f32,
        );
        snapshot.append_fill(
            &bg_pb.to_path(),
            gsk::FillRule::Winding,
            &gdk::RGBA::new(0.0, 0.0, 0.0, 0.22),
        );

        let plate_pb = gsk::PathBuilder::new();
        plate_pb.add_circle(&graphene::Point::new(cxf, cyf), (TOOL_OUTER_R + 4.0) as f32);
        let plate_path = plate_pb.to_path();
        snapshot.append_fill(
            &plate_path,
            gsk::FillRule::Winding,
            &gdk::RGBA::new(0.10, 0.11, 0.14, 0.62),
        );
        snapshot.append_stroke(
            &plate_path,
            &gsk::Stroke::new(1.0),
            &gdk::RGBA::new(1.0, 1.0, 1.0, 0.10),
        );
    }

    // 2. 9 Tool Wedges.
    let tool_step = TAU / RADIAL_TOOLS.len() as f64;
    let tool_gap = 0.042; // ~2.4 degrees between wedges
    for (idx, entry) in RADIAL_TOOLS.iter().enumerate() {
        let mid_angle = -FRAC_PI_2 + idx as f64 * tool_step;
        let a0 = mid_angle - tool_step * 0.5 + tool_gap * 0.5;
        let a1 = mid_angle + tool_step * 0.5 - tool_gap * 0.5;

        let is_active = state.canvas_tool == entry.tool;
        let is_hovered = menu.hovered == RadialHit::Tool(entry.tool);

        let r_out = if is_hovered {
            TOOL_OUTER_R + 4.5
        } else {
            TOOL_OUTER_R
        };
        let wedge = build_annular_wedge(cx, cy, TOOL_INNER_R, r_out, a0, a1, 16);

        let fill = if is_active && is_hovered {
            gdk::RGBA::new(0.24, 0.56, 0.96, 0.96)
        } else if is_active {
            gdk::RGBA::new(0.18, 0.48, 0.88, 0.92)
        } else if is_hovered {
            gdk::RGBA::new(0.26, 0.29, 0.36, 0.96)
        } else {
            gdk::RGBA::new(0.13, 0.14, 0.18, 0.92)
        };
        snapshot.append_fill(&wedge, gsk::FillRule::Winding, &fill);

        let border = if is_hovered {
            gdk::RGBA::new(1.0, 1.0, 1.0, 0.55)
        } else if is_active {
            gdk::RGBA::new(0.75, 0.88, 1.0, 0.65)
        } else {
            gdk::RGBA::new(1.0, 1.0, 1.0, 0.14)
        };
        snapshot.append_stroke(
            &wedge,
            &gsk::Stroke::new(if is_hovered || is_active { 1.5 } else { 1.0 }),
            &border,
        );

        // Centered tool icon inside the wedge.
        if let Some(tex) = icons.get(idx) {
            let icon_r = (TOOL_INNER_R + r_out) * 0.5;
            let ix = cx + icon_r * mid_angle.cos();
            let iy = cy + icon_r * mid_angle.sin();
            let icon_size = if is_hovered { 21.0_f32 } else { 19.0_f32 };
            let rect = graphene::Rect::new(
                ix as f32 - icon_size * 0.5,
                iy as f32 - icon_size * 0.5,
                icon_size,
                icon_size,
            );
            snapshot.append_texture(tex, &rect);
        }
    }

    // 3. Center Hub: live hovered tool name (or active tool name in deadzone).
    {
        let hub_pb = gsk::PathBuilder::new();
        hub_pb.add_circle(&graphene::Point::new(cxf, cyf), HUB_RADIUS as f32);
        let hub_path = hub_pb.to_path();
        snapshot.append_fill(
            &hub_path,
            gsk::FillRule::Winding,
            &gdk::RGBA::new(0.11, 0.12, 0.16, 0.95),
        );
        snapshot.append_stroke(
            &hub_path,
            &gsk::Stroke::new(1.2),
            &gdk::RGBA::new(1.0, 1.0, 1.0, 0.18),
        );

        let hub_text = match menu.hovered {
            RadialHit::Tool(t) => tool_label(t),
            RadialHit::Center | RadialHit::Outside => tool_label(state.canvas_tool),
        };
        draw_centered_label(
            widget,
            snapshot,
            hub_text,
            cxf,
            cyf,
            9.5,
            true,
            gdk::RGBA::new(0.96, 0.96, 0.98, 0.96),
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_centered_label(
    widget: &CanvasWidget,
    snapshot: &gtk4::Snapshot,
    text: &str,
    cx: f32,
    cy: f32,
    pt_size: f64,
    bold: bool,
    color: gdk::RGBA,
) {
    let layout = widget.create_pango_layout(Some(text));
    let mut desc = layout.context().font_description().unwrap_or_default();
    desc.set_size((pt_size * gtk4::pango::SCALE as f64) as i32);
    if bold {
        desc.set_weight(gtk4::pango::Weight::Bold);
    }
    layout.set_font_description(Some(&desc));
    let (tw, th) = layout.pixel_size();
    snapshot.save();
    snapshot.translate(&graphene::Point::new(
        cx - tw as f32 * 0.5,
        cy - th as f32 * 0.5,
    ));
    snapshot.append_layout(&layout, &color);
    snapshot.restore();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn radial_menu_clamps_inside_viewport() {
        let m = RadialMenuState::open_at(10.0, 10.0, 1000.0, 800.0);
        assert!(m.center.0 >= 108.0);
        assert!(m.center.1 >= 108.0);

        let m2 = RadialMenuState::open_at(995.0, 795.0, 1000.0, 800.0);
        assert!(m2.center.0 <= 1000.0 - 108.0);
        assert!(m2.center.1 <= 800.0 - 108.0);
    }

    #[test]
    fn radial_hit_test_covers_center_tools_and_outside() {
        let mut m = RadialMenuState::open_at(500.0, 400.0, 1000.0, 800.0);
        assert_eq!(m.hit_test(500.0, 400.0), RadialHit::Center);

        // Straight up -> Pen (tool 0)
        assert_eq!(
            m.hit_test(500.0, 400.0 - 65.0),
            RadialHit::Tool(CanvasTool::Pen)
        );

        // While trigger is held, flicking far past outer ring still selects tool
        assert_eq!(
            m.hit_test(500.0, 400.0 - 220.0),
            RadialHit::Tool(CanvasTool::Pen)
        );

        // Once trigger is released (click-mode), clicking outside dismisses
        m.trigger_held = false;
        assert_eq!(m.hit_test(500.0, 400.0 - 220.0), RadialHit::Outside);
    }
}
