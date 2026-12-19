// SPDX-License-Identifier: ISC

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Instant;

use es_core::{Aabb, CALLIGRAPHY_NIB_ANGLE_DEG, CanvasArea, CanvasTool, Element, ShadeMode};
use gtk4::glib::translate::IntoGlib;
use gtk4::prelude::*;
use gtk4::subclass::prelude::*;
use gtk4::{gdk, gio, glib, graphene, gsk};

use crate::bindings::{BindableAction, is_stylus_input};
use crate::radial::{RadialIconCache, draw_radial_menu};
use crate::state::{AppState, CHUNK_CACHE_THRESHOLD, CHUNK_WORLD_SIZE};

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct CanvasWidget {
        pub state: RefCell<Option<Rc<RefCell<AppState>>>>,
        pub drag_last: Cell<(f64, f64)>,
        /// 0 = none, 1 = pan, 2 = pointer-draw, 3 = area-draft, 4 = select, 5 = pointer-erase, 6 = radial-hold
        pub drag_mode: Cell<u8>,
        /// Stylus pan last screen coordinate (Hand tool or pen barrel button).
        pub stylus_pan_last: Cell<Option<(f64, f64)>>,
        pub stylus_selecting: Cell<bool>,
        pub pinch_start_zoom: Cell<f64>,
        pub last_cursor: Cell<Option<&'static str>>,
        pub ui_callback: RefCell<Option<Box<dyn Fn()>>>,
        pub camera_save_timer: RefCell<Option<glib::SourceId>>,
        pub pan_anim: RefCell<Option<gtk4::TickCallbackId>>,
        pub radial_icons: RefCell<RadialIconCache>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for CanvasWidget {
        const NAME: &'static str = "EsCanvasWidget";
        type Type = super::CanvasWidget;
        type ParentType = gtk4::Widget;
    }

    impl ObjectImpl for CanvasWidget {
        fn constructed(&self) {
            self.parent_constructed();
            let obj = self.obj();
            obj.set_focusable(true);
            obj.set_hexpand(true);
            obj.set_vexpand(true);
            obj.set_overflow(gtk4::Overflow::Hidden);
        }
    }

    impl WidgetImpl for CanvasWidget {
        fn snapshot(&self, snapshot: &gtk4::Snapshot) {
            let widget = self.obj();
            let vw = widget.width() as f64;
            let vh = widget.height() as f64;
            if vw <= 0.0 || vh <= 0.0 {
                return;
            }

            let Some(state_rc) = self.state.borrow().clone() else {
                return;
            };
            let mut state = state_rc.borrow_mut();

            let full_rect = graphene::Rect::new(0.0, 0.0, vw as f32, vh as f32);
            let settings = state.doc_settings.clone();
            let cam = state.camera();
            let visible_bounds = cam.visible_world_bounds(vw, vh, 64.0);

            // 1. Clean flat canvas surface.
            let [pr, pg, pb, pa] = settings.background.base_color().to_rgba_f32();
            snapshot.append_color(&gdk::RGBA::new(pr, pg, pb, pa), &full_rect);

            // 2. Configurable document grid.
            if settings.grid_enabled && settings.grid_opacity > 0.005 {
                draw_grid(
                    snapshot,
                    &cam,
                    vw,
                    vh,
                    settings.grid_size,
                    settings.grid_opacity,
                    settings.background.base_color(),
                );
            }

            // 3. Camera-transformed vector & image artwork layer.
            snapshot.save();
            snapshot.translate(&graphene::Point::new((vw * 0.5) as f32, (vh * 0.5) as f32));
            snapshot.scale(cam.zoom as f32, cam.zoom as f32);
            snapshot.translate(&graphene::Point::new(
                -cam.center_x as f32,
                -cam.center_y as f32,
            ));

            // Smart rendering: query only elements intersecting visible viewport
            // (plus any currently transforming selected elements so they never pop out).
            let mut visible_ids = state.spatial.query_rect(&visible_bounds);
            if let Some(ref session) = state.transform_session {
                for id in session.previews.keys() {
                    if !visible_ids.contains(id) {
                        visible_ids.push(*id);
                    }
                }
            }
            let mut visible_order: Vec<(i64, es_core::ElementId)> = visible_ids
                .into_iter()
                .filter_map(|id| state.elements.get(&id).map(|e| (e.z_order(), id)))
                .collect();
            visible_order.sort_unstable();
            state.last_visible_count = visible_order.len();

            let scale_factor = widget.scale_factor().max(1) as f64;
            let use_chunk_lod = visible_order.len() > CHUNK_CACHE_THRESHOLD
                && state.transform_session.is_none()
                && state.erase_session.is_none()
                && !state.has_active_shade_stroke();

            // Rebuild live active stroke preview at most once per display frame.
            state.ensure_active_stroke_preview();
            let active_shade: Option<(ShadeMode, gsk::Path, Aabb)> = state
                .active_stroke
                .as_ref()
                .and_then(|active| {
                    let mode = active.shade_mode?;
                    let path = active.preview_path.clone()?;
                    Some((mode, path, active.preview_bounds))
                });

            if use_chunk_lod {
                // Zoomed-out LOD path: render dense stroke regions from cached
                // spatial chunks (1024x1024 world units) for smooth 60-120fps navigation.
                let min_cx = (visible_bounds.min_x / CHUNK_WORLD_SIZE).floor() as i64;
                let max_cx = (visible_bounds.max_x / CHUNK_WORLD_SIZE).floor() as i64;
                let min_cy = (visible_bounds.min_y / CHUNK_WORLD_SIZE).floor() as i64;
                let max_cy = (visible_bounds.max_y / CHUNK_WORLD_SIZE).floor() as i64;
                let tile_px = ((CHUNK_WORLD_SIZE * cam.zoom * scale_factor).ceil() as u32)
                    .clamp(128, 512)
                    .next_power_of_two()
                    .min(512);

                // Render imported assets first, then stroke chunks on top.
                for (_, id) in &visible_order {
                    if let Some(Element::Asset(asset)) = state.elements.get(id).cloned() {
                        let screen_extent = asset.width.max(asset.height) * cam.zoom * scale_factor;
                        if let Some(tex) = state.texture_for_asset(&asset, screen_extent) {
                            let rect = graphene::Rect::new(
                                asset.x as f32,
                                asset.y as f32,
                                asset.width as f32,
                                asset.height as f32,
                            );
                            if asset.rotation.abs() > 1e-6 {
                                let c = asset.center();
                                snapshot.save();
                                snapshot.translate(&graphene::Point::new(c.x as f32, c.y as f32));
                                snapshot.rotate(asset.rotation.to_degrees() as f32);
                                snapshot.translate(&graphene::Point::new(-c.x as f32, -c.y as f32));
                                snapshot.append_texture(&tex, &rect);
                                snapshot.restore();
                            } else {
                                snapshot.append_texture(&tex, &rect);
                            }
                        }
                    }
                }

                for cy in min_cy..=max_cy {
                    for cx in min_cx..=max_cx {
                        if let Some(tex) = state.chunk_texture(cx, cy, tile_px) {
                            let rect = graphene::Rect::new(
                                (cx as f64 * CHUNK_WORLD_SIZE) as f32,
                                (cy as f64 * CHUNK_WORLD_SIZE) as f32,
                                CHUNK_WORLD_SIZE as f32,
                                CHUNK_WORLD_SIZE as f32,
                            );
                            snapshot.append_texture(&tex, &rect);
                        }
                    }
                }
            } else {
                for (_, id) in visible_order {
                    if let Some(ref erase_sess) = state.erase_session
                        && let Some(frags) = erase_sess.touched.get(&id)
                    {
                        for frag in frags {
                            if let Some(ref path) = frag.path {
                                let [r, g, b, a] = frag.fill.color.to_rgba_f32();
                                snapshot.append_fill(
                                    path,
                                    gsk::FillRule::EvenOdd,
                                    &gdk::RGBA::new(r, g, b, a),
                                );
                            }
                        }
                        continue;
                    }

                    let preview = state
                        .transform_session
                        .as_ref()
                        .and_then(|s| s.previews.get(&id))
                        .map(|(e, p)| (e.clone(), p.clone()));

                    let (elem, prebuilt_path) = match preview {
                        Some((e, p)) => (e, p),
                        None => match state.elements.get(&id).cloned() {
                            Some(e) => (e, None),
                            None => continue,
                        },
                    };

                    match elem {
                        Element::Asset(asset) => {
                            let screen_extent =
                                asset.width.max(asset.height) * cam.zoom * scale_factor;
                            if let Some(tex) = state.texture_for_asset(&asset, screen_extent) {
                                let rect = graphene::Rect::new(
                                    asset.x as f32,
                                    asset.y as f32,
                                    asset.width as f32,
                                    asset.height as f32,
                                );
                                if asset.rotation.abs() > 1e-6 {
                                    let c = asset.center();
                                    snapshot.save();
                                    snapshot
                                        .translate(&graphene::Point::new(c.x as f32, c.y as f32));
                                    snapshot.rotate(asset.rotation.to_degrees() as f32);
                                    snapshot
                                        .translate(&graphene::Point::new(-c.x as f32, -c.y as f32));
                                    snapshot.append_texture(&tex, &rect);
                                    snapshot.restore();
                                } else {
                                    snapshot.append_texture(&tex, &rect);
                                }
                            }
                        }
                        Element::Stroke(stroke) => {
                            let path = prebuilt_path.or_else(|| state.stroke_path(&stroke));
                            if let Some(path) = path {
                                let [r, g, b, a] = stroke.style.color.to_rgba_f32();
                                let alpha = a * stroke.style.tool.opacity();
                                snapshot.append_fill(
                                    &path,
                                    gsk::FillRule::Winding,
                                    &gdk::RGBA::new(r, g, b, alpha),
                                );
                            }
                        }
                        Element::Fill(fill) => {
                            let path = prebuilt_path.or_else(|| state.fill_path(&fill));
                            if let Some(path) = path {
                                let [r, g, b, a] = fill.color.to_rgba_f32();
                                snapshot.append_fill(
                                    &path,
                                    gsk::FillRule::EvenOdd,
                                    &gdk::RGBA::new(r, g, b, a),
                                );
                                if let Some((mode, ref brush_path, ref brush_bounds)) = active_shade
                                    && fill.bounds.intersects(brush_bounds)
                                    && let Some((shaded, _)) = fill.next_shade_state(mode)
                                {
                                    let [sr, sg, sb, sa] = shaded.to_rgba_f32();
                                    snapshot.push_fill(&path, gsk::FillRule::EvenOdd);
                                    snapshot.append_fill(
                                        brush_path,
                                        gsk::FillRule::Winding,
                                        &gdk::RGBA::new(sr, sg, sb, sa),
                                    );
                                    snapshot.pop();
                                }
                            }
                        }
                    }
                }
            }

            // Live active stroke overlay for standard ink tools (Darken/Brighten
            // previews are clipped inline onto each filled area above).
            if let Some(ref active) = state.active_stroke
                && active.shade_mode.is_none()
                && let Some(ref path) = active.preview_path
            {
                let [r, g, b, a] = active.style.color.to_rgba_f32();
                let alpha = a * active.style.tool.opacity();
                snapshot.append_fill(
                    path,
                    gsk::FillRule::Winding,
                    &gdk::RGBA::new(r, g, b, alpha),
                );
            }

            snapshot.restore();

            // 4. Non-printing named Area overlays: shown ONLY when the right
            //    sidebar is open AND on the `Areas` tab.
            if settings.shows_areas_on_canvas() {
                let selected = state.selected_area;
                let show_handles = state.canvas_tool == CanvasTool::Area;
                let areas_snapshot: Vec<(CanvasArea, Aabb)> = state
                    .areas
                    .iter()
                    .filter(|a| a.visible)
                    .map(|a| (a.clone(), state.effective_area_bounds(a)))
                    .filter(|(_, b)| b.intersects(&visible_bounds))
                    .collect();
                for (area, eff_bounds) in &areas_snapshot {
                    draw_area_overlay(
                        &widget,
                        snapshot,
                        &cam,
                        vw,
                        vh,
                        eff_bounds,
                        Some(&area.name),
                        selected == Some(area.id),
                        show_handles,
                    );
                }
            }
            if let Some((a, b)) = state.active_area_draft {
                let draft_bounds = Aabb {
                    min_x: a.x.min(b.x),
                    min_y: a.y.min(b.y),
                    max_x: a.x.max(b.x),
                    max_y: a.y.max(b.y),
                };
                draw_area_overlay(
                    &widget,
                    snapshot,
                    &cam,
                    vw,
                    vh,
                    &draft_bounds,
                    Some("New Area"),
                    true,
                    false,
                );
            }

            // 5. Object Selector overlay (selection frame + resize/rotate handles + marquee).
            if let Some(bounds) = state.selection_bounds() {
                draw_selection_overlay(snapshot, &state, &bounds, vw, vh);
            }
            if let Some((a, b)) = state.selection_marquee {
                let tl = cam.world_to_screen(a.x.min(b.x), a.y.min(b.y), vw, vh);
                let br = cam.world_to_screen(a.x.max(b.x), a.y.max(b.y), vw, vh);
                let rect = graphene::Rect::new(
                    tl.x as f32,
                    tl.y as f32,
                    (br.x - tl.x).max(1.0) as f32,
                    (br.y - tl.y).max(1.0) as f32,
                );
                snapshot.append_color(&gdk::RGBA::new(0.16, 0.48, 0.88, 0.10), &rect);
                let pb = gsk::PathBuilder::new();
                pb.add_rect(&rect);
                let st = gsk::Stroke::new(1.2);
                st.set_dash(&[4.0, 3.0]);
                snapshot.append_stroke(
                    &pb.to_path(),
                    &st,
                    &gdk::RGBA::new(0.16, 0.48, 0.88, 0.88),
                );
            }

            // 6. Live zoom-accurate brush-size cursor overlay (or Space radial menu).
            if let Some(ref menu) = state.radial_menu {
                draw_radial_menu(
                    &widget,
                    snapshot,
                    &state,
                    menu,
                    &mut self.radial_icons.borrow_mut(),
                );
            } else if state.cursor_in_canvas {
                draw_brush_cursor(snapshot, &state, &cam);
            }
        }
    }
}

fn draw_selection_overlay(
    snapshot: &gtk4::Snapshot,
    state: &AppState,
    bounds: &Aabb,
    vw: f64,
    vh: f64,
) {
    let cam = state.camera();
    let tl = cam.world_to_screen(bounds.min_x, bounds.min_y, vw, vh);
    let br = cam.world_to_screen(bounds.max_x, bounds.max_y, vw, vh);
    let x = tl.x as f32;
    let y = tl.y as f32;
    let w = (br.x - tl.x).max(2.0) as f32;
    let h = (br.y - tl.y).max(2.0) as f32;

    let accent = gdk::RGBA::new(0.14, 0.46, 0.88, 0.95);
    let white = gdk::RGBA::new(1.0, 1.0, 1.0, 0.98);

    // Selection bounding box
    let pb = gsk::PathBuilder::new();
    pb.add_rect(&graphene::Rect::new(x, y, w, h));
    snapshot.append_stroke(&pb.to_path(), &gsk::Stroke::new(1.5), &accent);

    // Rotate handle stem + circle above top-center
    let top_mid_x = x + w * 0.5;
    let rot_pt = state.rotate_handle_screen(bounds, vw, vh);
    let stem_pb = gsk::PathBuilder::new();
    stem_pb.move_to(top_mid_x, y);
    stem_pb.line_to(rot_pt.x as f32, rot_pt.y as f32);
    snapshot.append_stroke(&stem_pb.to_path(), &gsk::Stroke::new(1.4), &accent);

    let rot_pb = gsk::PathBuilder::new();
    rot_pb.add_circle(&graphene::Point::new(rot_pt.x as f32, rot_pt.y as f32), 6.0);
    let rot_path = rot_pb.to_path();
    snapshot.append_fill(&rot_path, gsk::FillRule::Winding, &white);
    snapshot.append_stroke(&rot_path, &gsk::Stroke::new(1.8), &accent);

    // 4 corner resize handles
    for corner in state.corner_handles_screen(bounds, vw, vh) {
        let r = graphene::Rect::new(corner.x as f32 - 4.5, corner.y as f32 - 4.5, 9.0, 9.0);
        let cpb = gsk::PathBuilder::new();
        cpb.add_rect(&r);
        let cpath = cpb.to_path();
        snapshot.append_fill(&cpath, gsk::FillRule::Winding, &white);
        snapshot.append_stroke(&cpath, &gsk::Stroke::new(1.6), &accent);
    }
}

fn draw_grid(
    snapshot: &gtk4::Snapshot,
    cam: &es_core::Camera,
    vw: f64,
    vh: f64,
    base_size: f64,
    opacity: f32,
    bg_color: es_core::Color,
) {
    let mut minor = base_size.clamp(5.0, 200.0);
    while minor * cam.zoom < 8.0 {
        minor *= 5.0;
    }

    let world_left = cam.center_x - (vw * 0.5) / cam.zoom;
    let world_right = cam.center_x + (vw * 0.5) / cam.zoom;
    let world_top = cam.center_y - (vh * 0.5) / cam.zoom;
    let world_bottom = cam.center_y + (vh * 0.5) / cam.zoom;

    let minor_builder = gsk::PathBuilder::new();
    let major_builder = gsk::PathBuilder::new();

    let start_ix = (world_left / minor).floor() as i64;
    let end_ix = (world_right / minor).ceil() as i64;
    for ix in start_ix..=end_ix {
        let wx = ix as f64 * minor;
        let sx = ((wx - cam.center_x) * cam.zoom + vw * 0.5) as f32;
        let target = if ix.rem_euclid(5) == 0 {
            &major_builder
        } else {
            &minor_builder
        };
        target.move_to(sx, 0.0);
        target.line_to(sx, vh as f32);
    }

    let start_iy = (world_top / minor).floor() as i64;
    let end_iy = (world_bottom / minor).ceil() as i64;
    for iy in start_iy..=end_iy {
        let wy = iy as f64 * minor;
        let sy = ((wy - cam.center_y) * cam.zoom + vh * 0.5) as f32;
        let target = if iy.rem_euclid(5) == 0 {
            &major_builder
        } else {
            &minor_builder
        };
        target.move_to(0.0, sy);
        target.line_to(vw as f32, sy);
    }

    let luma = bg_color.luma();
    let (minor_rgba, major_rgba) = if luma < 128.0 {
        let minor_alpha = (opacity * 0.38).clamp(0.0, 1.0);
        let major_alpha = (opacity * 0.68).clamp(0.0, 1.0);
        (
            gdk::RGBA::new(0.72, 0.80, 0.90, minor_alpha),
            gdk::RGBA::new(0.80, 0.88, 0.98, major_alpha),
        )
    } else if luma < 200.0 {
        // Mid-tone / muted canvas: use crisp dark slate lines for clean contrast.
        let minor_alpha = (opacity * 0.45).clamp(0.0, 1.0);
        let major_alpha = (opacity * 0.80).clamp(0.0, 1.0);
        (
            gdk::RGBA::new(0.20, 0.23, 0.28, minor_alpha),
            gdk::RGBA::new(0.14, 0.17, 0.22, major_alpha),
        )
    } else {
        let minor_alpha = (opacity * 0.65).clamp(0.0, 1.0);
        let major_alpha = (opacity * 1.15).clamp(0.0, 1.0);
        (
            gdk::RGBA::new(0.45, 0.56, 0.68, minor_alpha),
            gdk::RGBA::new(0.35, 0.47, 0.60, major_alpha),
        )
    };
    snapshot.append_stroke(
        &minor_builder.to_path(),
        &gsk::Stroke::new(0.85),
        &minor_rgba,
    );
    snapshot.append_stroke(
        &major_builder.to_path(),
        &gsk::Stroke::new(1.1),
        &major_rgba,
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_area_overlay(
    widget: &CanvasWidget,
    snapshot: &gtk4::Snapshot,
    cam: &es_core::Camera,
    vw: f64,
    vh: f64,
    bounds: &Aabb,
    label: Option<&str>,
    selected: bool,
    show_handles: bool,
) {
    let tl = cam.world_to_screen(bounds.min_x, bounds.min_y, vw, vh);
    let br = cam.world_to_screen(bounds.max_x, bounds.max_y, vw, vh);
    let x = tl.x as f32;
    let y = tl.y as f32;
    let w = (br.x - tl.x).max(1.0) as f32;
    let h = (br.y - tl.y).max(1.0) as f32;

    let rect = graphene::Rect::new(x, y, w, h);

    let fill = if selected {
        gdk::RGBA::new(0.16, 0.44, 0.78, 0.07)
    } else {
        gdk::RGBA::new(0.16, 0.44, 0.78, 0.03)
    };
    snapshot.append_color(&fill, &rect);

    let pb = gsk::PathBuilder::new();
    pb.add_rect(&rect);
    let path = pb.to_path();
    let stroke = gsk::Stroke::new(if selected { 1.8 } else { 1.3 });
    stroke.set_dash(&[6.0, 4.0]);
    let border_color = if selected {
        gdk::RGBA::new(0.14, 0.40, 0.78, 0.90)
    } else {
        gdk::RGBA::new(0.20, 0.44, 0.74, 0.65)
    };
    snapshot.append_stroke(&path, &stroke, &border_color);

    // Draw corner resize handles when the Area tool is active
    if show_handles {
        let white = gdk::RGBA::new(1.0, 1.0, 1.0, 0.96);
        for (hx, hy) in [(x, y), (x + w, y), (x + w, y + h), (x, y + h)] {
            let hr = graphene::Rect::new(hx - 4.0, hy - 4.0, 8.0, 8.0);
            let hpb = gsk::PathBuilder::new();
            hpb.add_rect(&hr);
            let hpath = hpb.to_path();
            snapshot.append_fill(&hpath, gsk::FillRule::Winding, &white);
            snapshot.append_stroke(&hpath, &gsk::Stroke::new(1.5), &border_color);
        }
    }

    if let Some(name) = label {
        let layout = widget.create_pango_layout(Some(name));
        let (tw, th) = layout.pixel_size();
        let pad_x = 7.0_f32;
        let pad_y = 2.0_f32;
        let pill_w = tw as f32 + pad_x * 2.0;
        let pill_h = th as f32 + pad_y * 2.0;
        let pill_y = (y - pill_h - 4.0).max(4.0);
        let pill_rect = graphene::Rect::new(x, pill_y, pill_w, pill_h);
        let rounded = gsk::RoundedRect::from_rect(pill_rect, 6.0);
        snapshot.push_rounded_clip(&rounded);
        let pill_bg = if selected {
            gdk::RGBA::new(0.14, 0.40, 0.78, 0.92)
        } else {
            gdk::RGBA::new(0.18, 0.24, 0.34, 0.78)
        };
        snapshot.append_color(&pill_bg, &pill_rect);
        snapshot.pop();

        snapshot.save();
        snapshot.translate(&graphene::Point::new(x + pad_x, pill_y + pad_y));
        snapshot.append_layout(&layout, &gdk::RGBA::new(0.98, 0.98, 0.97, 1.0));
        snapshot.restore();
    }
}

fn draw_brush_cursor(snapshot: &gtk4::Snapshot, state: &AppState, cam: &es_core::Camera) {
    if state.is_panning {
        return;
    }
    let (cx, cy) = state.cursor_screen;
    let cx = cx as f32;
    let cy = cy as f32;

    if state.eraser_active || state.canvas_tool == CanvasTool::Eraser {
        let radius = ((state.eraser_width * 0.5 * cam.zoom) as f32).clamp(3.0, 320.0);
        let pb = gsk::PathBuilder::new();
        pb.add_circle(&graphene::Point::new(cx, cy), radius);
        let p = pb.to_path();
        snapshot.append_fill(
            &p,
            gsk::FillRule::Winding,
            &gdk::RGBA::new(0.86, 0.24, 0.24, 0.10),
        );
        snapshot.append_stroke(
            &p,
            &gsk::Stroke::new(2.4),
            &gdk::RGBA::new(1.0, 1.0, 1.0, 0.85),
        );
        snapshot.append_stroke(
            &p,
            &gsk::Stroke::new(1.3),
            &gdk::RGBA::new(0.82, 0.22, 0.22, 0.92),
        );
        return;
    }

    let [r, g, b, _] = state.active_color().to_rgba_f32();

    match state.canvas_tool {
        CanvasTool::Pen => {
            let radius = ((state.ui.pen_width * 0.5 * cam.zoom) as f32).clamp(1.5, 256.0);
            let pb = gsk::PathBuilder::new();
            pb.add_circle(&graphene::Point::new(cx, cy), radius);
            let ring = pb.to_path();

            if radius >= 5.0 {
                snapshot.append_fill(
                    &ring,
                    gsk::FillRule::Winding,
                    &gdk::RGBA::new(r, g, b, 0.12),
                );
            }
            snapshot.append_stroke(
                &ring,
                &gsk::Stroke::new(2.2),
                &gdk::RGBA::new(1.0, 1.0, 1.0, 0.82),
            );
            snapshot.append_stroke(
                &ring,
                &gsk::Stroke::new(1.1),
                &gdk::RGBA::new(0.10, 0.10, 0.12, 0.88),
            );

            if radius < 4.5 {
                let dot_pb = gsk::PathBuilder::new();
                dot_pb.add_circle(&graphene::Point::new(cx, cy), 1.4);
                snapshot.append_fill(
                    &dot_pb.to_path(),
                    gsk::FillRule::Winding,
                    &gdk::RGBA::new(r, g, b, 0.95),
                );
            }
        }
        CanvasTool::Brush => {
            let outer_r = ((state.ui.brush_width * 0.55 * cam.zoom) as f32).clamp(2.5, 320.0);
            let inner_r = (outer_r * 0.36).max(1.6);

            let outer_pb = gsk::PathBuilder::new();
            outer_pb.add_circle(&graphene::Point::new(cx, cy), outer_r);
            let outer_ring = outer_pb.to_path();

            snapshot.append_fill(
                &outer_ring,
                gsk::FillRule::Winding,
                &gdk::RGBA::new(r, g, b, 0.10),
            );
            snapshot.append_stroke(
                &outer_ring,
                &gsk::Stroke::new(2.2),
                &gdk::RGBA::new(1.0, 1.0, 1.0, 0.82),
            );
            snapshot.append_stroke(
                &outer_ring,
                &gsk::Stroke::new(1.1),
                &gdk::RGBA::new(0.10, 0.10, 0.12, 0.86),
            );

            let inner_pb = gsk::PathBuilder::new();
            inner_pb.add_circle(&graphene::Point::new(cx, cy), inner_r);
            snapshot.append_fill(
                &inner_pb.to_path(),
                gsk::FillRule::Winding,
                &gdk::RGBA::new(r, g, b, 0.45),
            );
        }
        CanvasTool::Calligraphy => {
            let major = ((state.ui.calligraphy_width * cam.zoom) as f32).clamp(5.0, 384.0);
            let minor = (major * 0.16).max(2.0);
            let angle_deg = CALLIGRAPHY_NIB_ANGLE_DEG as f32;

            let nib_rect = graphene::Rect::new(-major * 0.5, -minor * 0.5, major, minor);
            let rounded = gsk::RoundedRect::from_rect(nib_rect, (minor * 0.45).min(3.0));
            let pb = gsk::PathBuilder::new();
            pb.add_rounded_rect(&rounded);
            let nib_path = pb.to_path();

            snapshot.save();
            snapshot.translate(&graphene::Point::new(cx, cy));
            snapshot.rotate(angle_deg);

            snapshot.append_fill(
                &nib_path,
                gsk::FillRule::Winding,
                &gdk::RGBA::new(r, g, b, 0.40),
            );
            snapshot.append_stroke(
                &nib_path,
                &gsk::Stroke::new(2.2),
                &gdk::RGBA::new(1.0, 1.0, 1.0, 0.85),
            );
            snapshot.append_stroke(
                &nib_path,
                &gsk::Stroke::new(1.1),
                &gdk::RGBA::new(0.10, 0.10, 0.12, 0.92),
            );
            snapshot.restore();
        }
        CanvasTool::Fill => {
            if state.fill_gap_close > 0.5 {
                let gap_r = ((state.fill_gap_close * 0.5) as f32).clamp(1.5, 48.0);
                let ring_pb = gsk::PathBuilder::new();
                ring_pb.add_circle(&graphene::Point::new(cx, cy), gap_r);
                let ring = ring_pb.to_path();
                let halo = gsk::Stroke::new(2.0);
                halo.set_dash(&[3.0, 2.5]);
                snapshot.append_stroke(&ring, &halo, &gdk::RGBA::new(1.0, 1.0, 1.0, 0.80));
                let dash = gsk::Stroke::new(1.1);
                dash.set_dash(&[3.0, 2.5]);
                snapshot.append_stroke(&ring, &dash, &gdk::RGBA::new(0.10, 0.10, 0.12, 0.85));
            }
            let dot_pb = gsk::PathBuilder::new();
            dot_pb.add_circle(&graphene::Point::new(cx + 12.0, cy + 12.0), 5.5);
            let dot = dot_pb.to_path();
            snapshot.append_fill(
                &dot,
                gsk::FillRule::Winding,
                &gdk::RGBA::new(r, g, b, 0.95),
            );
            snapshot.append_stroke(
                &dot,
                &gsk::Stroke::new(2.2),
                &gdk::RGBA::new(1.0, 1.0, 1.0, 0.90),
            );
            snapshot.append_stroke(
                &dot,
                &gsk::Stroke::new(1.0),
                &gdk::RGBA::new(0.10, 0.10, 0.12, 0.85),
            );
        }
        CanvasTool::Darken | CanvasTool::Brighten => {
            let width = state.active_width();
            let outer_r = ((width * 0.55 * cam.zoom) as f32).clamp(2.5, 320.0);
            let inner_r = (outer_r * 0.36).max(1.6);

            let outer_pb = gsk::PathBuilder::new();
            outer_pb.add_circle(&graphene::Point::new(cx, cy), outer_r);
            let outer_ring = outer_pb.to_path();

            let is_darken = state.canvas_tool == CanvasTool::Darken;
            let fill_rgba = if is_darken {
                gdk::RGBA::new(0.06, 0.06, 0.08, 0.14)
            } else {
                gdk::RGBA::new(1.0, 0.99, 0.94, 0.18)
            };
            snapshot.append_fill(&outer_ring, gsk::FillRule::Winding, &fill_rgba);
            snapshot.append_stroke(
                &outer_ring,
                &gsk::Stroke::new(2.2),
                &gdk::RGBA::new(1.0, 1.0, 1.0, 0.85),
            );
            snapshot.append_stroke(
                &outer_ring,
                &gsk::Stroke::new(1.1),
                &gdk::RGBA::new(0.10, 0.10, 0.12, 0.88),
            );

            let inner_pb = gsk::PathBuilder::new();
            inner_pb.add_circle(&graphene::Point::new(cx, cy), inner_r);
            let inner_ring = inner_pb.to_path();
            if is_darken {
                snapshot.append_fill(
                    &inner_ring,
                    gsk::FillRule::Winding,
                    &gdk::RGBA::new(0.08, 0.08, 0.10, 0.58),
                );
            } else {
                snapshot.append_fill(
                    &inner_ring,
                    gsk::FillRule::Winding,
                    &gdk::RGBA::new(1.0, 1.0, 1.0, 0.72),
                );
                snapshot.append_stroke(
                    &inner_ring,
                    &gsk::Stroke::new(1.0),
                    &gdk::RGBA::new(0.12, 0.12, 0.14, 0.65),
                );
            }
        }
        CanvasTool::Eraser | CanvasTool::Select | CanvasTool::Hand | CanvasTool::Area => {}
    }
}

glib::wrapper! {
    pub struct CanvasWidget(ObjectSubclass<imp::CanvasWidget>)
        @extends gtk4::Widget,
        @implements gtk4::Accessible, gtk4::Buildable, gtk4::ConstraintTarget;
}

impl CanvasWidget {
    pub fn new(state: Rc<RefCell<AppState>>, on_ui_update: impl Fn() + 'static) -> Self {
        let obj: Self = glib::Object::builder().build();
        *obj.imp().state.borrow_mut() = Some(state.clone());
        *obj.imp().ui_callback.borrow_mut() = Some(Box::new(on_ui_update));
        obj.setup_controllers(state);
        obj.refresh_cursor();
        obj
    }

    pub fn notify_ui(&self) {
        self.refresh_cursor();
        if let Some(ref cb) = *self.imp().ui_callback.borrow() {
            cb();
        }
    }

    /// Debounces camera viewport persistence (400ms after the last scroll/pinch/pan
    /// event) so rapid zooming never performs per-frame SQLite writes.
    pub fn schedule_camera_save(&self) {
        if let Some(prev) = self.imp().camera_save_timer.borrow_mut().take() {
            prev.remove();
        }
        let Some(state_rc) = self.imp().state.borrow().clone() else {
            return;
        };
        let canvas = self.clone();
        let src_id = glib::timeout_add_local_once(
            std::time::Duration::from_millis(400),
            move || {
                canvas.imp().camera_save_timer.borrow_mut().take();
                state_rc.borrow().save_ui_state();
            },
        );
        *self.imp().camera_save_timer.borrow_mut() = Some(src_id);
    }

    /// Smoothly animates the camera center to `(target_x, target_y)` in world space
    /// without changing the current zoom level.
    pub fn animate_pan_to(&self, target_x: f64, target_y: f64) {
        if let Some(prev) = self.imp().pan_anim.borrow_mut().take() {
            prev.remove();
        }
        let Some(state_rc) = self.imp().state.borrow().clone() else {
            return;
        };
        let (start_x, start_y) = {
            let st = state_rc.borrow();
            (st.ui.camera.center_x, st.ui.camera.center_y)
        };
        if (target_x - start_x).hypot(target_y - start_y) < 0.5 {
            self.queue_draw();
            return;
        }

        let start_time = Instant::now();
        let duration_secs = 0.26_f64;
        let state_c = state_rc.clone();
        let tick_id = self.add_tick_callback(move |canvas, _clock| {
            let mut st = state_c.borrow_mut();
            if st.is_panning {
                drop(st);
                canvas.imp().pan_anim.borrow_mut().take();
                return glib::ControlFlow::Break;
            }
            let t = (start_time.elapsed().as_secs_f64() / duration_secs).clamp(0.0, 1.0);
            let eased = 1.0 - (1.0 - t).powi(3);
            st.ui.camera.center_x = start_x + (target_x - start_x) * eased;
            st.ui.camera.center_y = start_y + (target_y - start_y) * eased;
            let hud = st.show_debug_hud;
            drop(st);

            canvas.queue_draw();
            if t >= 1.0 {
                canvas.imp().pan_anim.borrow_mut().take();
                canvas.schedule_camera_save();
                canvas.notify_ui();
                glib::ControlFlow::Break
            } else {
                if hud {
                    canvas.notify_ui();
                }
                glib::ControlFlow::Continue
            }
        });
        *self.imp().pan_anim.borrow_mut() = Some(tick_id);
    }

    pub fn refresh_cursor(&self) {
        let Some(state_rc) = self.imp().state.borrow().clone() else {
            return;
        };
        let st = state_rc.borrow();
        let cursor_name = if st.radial_menu.is_some() {
            "default"
        } else if st.is_panning {
            "grabbing"
        } else if st.eraser_active {
            "none"
        } else {
            match st.canvas_tool {
                CanvasTool::Pen
                | CanvasTool::Brush
                | CanvasTool::Calligraphy
                | CanvasTool::Darken
                | CanvasTool::Brighten
                | CanvasTool::Eraser => "none",
                CanvasTool::Fill => "crosshair",
                CanvasTool::Select => "default",
                CanvasTool::Hand => "grab",
                CanvasTool::Area => {
                    if let Some(ref sess) = st.area_edit_session {
                        sess.mode.cursor_name()
                    } else if st.cursor_in_canvas {
                        let (sx, sy) = st.cursor_screen;
                        let vw = self.width() as f64;
                        let vh = self.height() as f64;
                        st.hit_test_area_handle(sx, sy, vw, vh)
                            .map(|(_, m)| m.cursor_name())
                            .unwrap_or("crosshair")
                    } else {
                        "crosshair"
                    }
                }
            }
        };
        if self.imp().last_cursor.get() == Some(cursor_name) {
            return;
        }
        self.imp().last_cursor.set(Some(cursor_name));
        let cursor = gdk::Cursor::from_name(cursor_name, None);
        self.set_cursor(cursor.as_ref());
    }

    fn setup_controllers(&self, state: Rc<RefCell<AppState>>) {
        let motion_ctrl = gtk4::EventControllerMotion::new();
        {
            let state = state.clone();
            let canvas = self.clone();
            motion_ctrl.connect_enter(move |_, x, y| {
                {
                    let mut st = state.borrow_mut();
                    st.cursor_in_canvas = true;
                    st.cursor_screen = (x, y);
                    if let Some(ref mut menu) = st.radial_menu {
                        menu.update_hover(x, y);
                    }
                }
                canvas.refresh_cursor();
                canvas.queue_draw();
            });
        }
        {
            let state = state.clone();
            let canvas = self.clone();
            motion_ctrl.connect_motion(move |_, x, y| {
                let (needs_draw, is_area_tool) = {
                    let mut st = state.borrow_mut();
                    st.cursor_in_canvas = true;
                    st.cursor_screen = (x, y);
                    if let Some(ref mut menu) = st.radial_menu {
                        (menu.update_hover(x, y), false)
                    } else {
                        (
                            st.eraser_active
                                || st.canvas_tool.as_stroke_tool().is_some()
                                || matches!(
                                    st.canvas_tool,
                                    CanvasTool::Eraser
                                        | CanvasTool::Fill
                                        | CanvasTool::Darken
                                        | CanvasTool::Brighten
                                ),
                            st.canvas_tool == CanvasTool::Area,
                        )
                    }
                };
                if is_area_tool {
                    canvas.refresh_cursor();
                }
                if needs_draw {
                    canvas.queue_draw();
                }
            });
        }
        {
            let state = state.clone();
            let canvas = self.clone();
            motion_ctrl.connect_leave(move |_| {
                state.borrow_mut().cursor_in_canvas = false;
                canvas.queue_draw();
            });
        }
        self.add_controller(motion_ctrl);

        // 1. Primary Graphics Tablet Input: GtkGestureStylus (pressure, tilt,
        //    eraser tip, 200Hz+ backlog, plus barrel-button pan & Select/Hand/Area).
        let stylus = gtk4::GestureStylus::new();
        stylus.set_stylus_only(true);
        {
            let state = state.clone();
            let canvas = self.clone();
            stylus.connect_proximity(move |gesture, x, y| {
                let mut st = state.borrow_mut();
                st.last_stylus_time = Some(Instant::now());
                st.cursor_in_canvas = true;
                st.cursor_screen = (x, y);
                let tx = gesture.axis(gdk::AxisUse::Xtilt).unwrap_or(0.0) as f32;
                let ty = gesture.axis(gdk::AxisUse::Ytilt).unwrap_or(0.0) as f32;
                st.cursor_tilt = (tx, ty);
                if let Some(ref mut menu) = st.radial_menu {
                    menu.update_hover(x, y);
                }
                drop(st);
                canvas.queue_draw();
            });
        }
        {
            let state = state.clone();
            let canvas = self.clone();
            stylus.connect_down(move |gesture, x, y| {
                canvas.grab_focus();
                let mut st = state.borrow_mut();
                st.last_stylus_time = Some(Instant::now());
                st.cursor_in_canvas = true;
                st.cursor_screen = (x, y);

                let button = gesture.current_button();
                // Non-tip pen barrel buttons (2, 3, 8, ...) are owned by GestureDrag so
                // user-configured pen bindings (Pan, Radial Menu, Tools) work identically
                // whether hovering or touching. Deny in GestureStylus so GestureDrag always
                // receives the event cleanly on Wayland and X11.
                if button != 1 {
                    gesture.set_state(gtk4::EventSequenceState::Denied);
                    st.active_stroke = None;
                    return;
                }
                if let Some(menu) = st.radial_menu.take() {
                    let hit = menu.hit_test(x, y);
                    st.apply_radial_hit(hit);
                    drop(st);
                    canvas.queue_draw();
                    canvas.notify_ui();
                    return;
                }
                let mods = gesture.current_event_state();
                let barrel_mask = mods.intersects(st.bindings.stylus_pan_button_mask());

                // If GestureDrag currently owns a pan (1) or radial hold (6), never start a stroke.
                if matches!(canvas.imp().drag_mode.get(), 1 | 6) {
                    st.active_stroke = None;
                    drop(st);
                    canvas.queue_draw();
                    return;
                }

                let is_eraser = gesture
                    .device_tool()
                    .map(|t| t.tool_type() == gdk::DeviceToolType::Eraser)
                    .unwrap_or(false);

                let vw = canvas.width() as f64;
                let vh = canvas.height() as f64;
                let world_pt = st.camera().screen_to_world(x, y, vw, vh);

                if barrel_mask || st.is_panning {
                    st.active_stroke = None;
                    st.is_panning = true;
                    canvas.imp().stylus_pan_last.set(Some((x, y)));
                } else if is_eraser {
                    st.begin_eraser();
                    st.erase_at(world_pt);
                } else {
                    match st.canvas_tool {
                        CanvasTool::Hand => {
                            st.is_panning = true;
                            canvas.imp().stylus_pan_last.set(Some((x, y)));
                        }
                        CanvasTool::Area => {
                            st.area_pointer_down(x, y, vw, vh);
                        }
                        CanvasTool::Select => {
                            let shift = mods.contains(gdk::ModifierType::SHIFT_MASK);
                            st.select_pointer_down(x, y, vw, vh, shift);
                            canvas.imp().stylus_selecting.set(true);
                        }
                        CanvasTool::Eraser => {
                            st.begin_eraser();
                            st.erase_at(world_pt);
                        }
                        CanvasTool::Fill => {
                            st.fill_at(world_pt, vw, vh);
                        }
                        CanvasTool::Pen
                        | CanvasTool::Brush
                        | CanvasTool::Calligraphy
                        | CanvasTool::Darken
                        | CanvasTool::Brighten => {
                            let pressure =
                                gesture.axis(gdk::AxisUse::Pressure).unwrap_or(0.5) as f32;
                            let tilt_x = gesture.axis(gdk::AxisUse::Xtilt).unwrap_or(0.0) as f32;
                            let tilt_y = gesture.axis(gdk::AxisUse::Ytilt).unwrap_or(0.0) as f32;
                            st.cursor_tilt = (tilt_x, tilt_y);
                            let time_ms = gesture.current_event_time() as u64;
                            st.begin_stroke(world_pt, pressure, tilt_x, tilt_y, time_ms);
                        }
                    }
                }
                drop(st);
                canvas.queue_draw();
                canvas.notify_ui();
            });
        }
        {
            let state = state.clone();
            let canvas = self.clone();
            stylus.connect_motion(move |gesture, x, y| {
                // If GestureDrag owns a barrel-button pan or radial-menu hold, don't double-pan or draw here.
                if matches!(canvas.imp().drag_mode.get(), 1 | 6) {
                    let mut st = state.borrow_mut();
                    st.last_stylus_time = Some(Instant::now());
                    st.active_stroke = None;
                    return;
                }

                let mut st = state.borrow_mut();
                st.last_stylus_time = Some(Instant::now());
                st.cursor_in_canvas = true;
                st.cursor_screen = (x, y);
                let vw = canvas.width() as f64;
                let vh = canvas.height() as f64;
                let cam = st.camera();

                // If a pan barrel button became held right after touch-down, cancel any tiny stray dot
                // and transition smoothly to panning.
                let barrel_mask = gesture
                    .current_event_state()
                    .intersects(st.bindings.stylus_pan_button_mask());
                if barrel_mask && !st.is_panning {
                    if st
                        .active_stroke
                        .as_ref()
                        .map(|a| a.points.len() <= 4)
                        .unwrap_or(false)
                    {
                        st.active_stroke = None;
                    }
                    st.is_panning = true;
                    canvas.imp().stylus_pan_last.set(Some((x, y)));
                }

                if st.eraser_active {
                    if let Some(backlog) = gesture.backlog() {
                        let ix = gdk::AxisUse::X.into_glib() as usize;
                        let iy = gdk::AxisUse::Y.into_glib() as usize;
                        for tc in backlog {
                            if tc.flags().contains(gdk::AxisFlags::X | gdk::AxisFlags::Y) {
                                let axes = tc.axes();
                                let wpt = cam.screen_to_world(axes[ix], axes[iy], vw, vh);
                                st.erase_at(wpt);
                            }
                        }
                    }
                    let world_pt = cam.screen_to_world(x, y, vw, vh);
                    st.erase_at(world_pt);
                    drop(st);
                    canvas.queue_draw();
                    return;
                }

                if st.is_panning {
                    if let Some((lx, ly)) = canvas.imp().stylus_pan_last.get() {
                        st.ui.camera.pan_screen(x - lx, y - ly);
                    }
                    canvas.imp().stylus_pan_last.set(Some((x, y)));
                    let hud = st.show_debug_hud;
                    drop(st);
                    canvas.queue_draw();
                    if hud {
                        canvas.notify_ui();
                    }
                    return;
                }

                if canvas.imp().stylus_selecting.get() {
                    let world_pt = cam.screen_to_world(x, y, vw, vh);
                    let shift = gesture
                        .current_event_state()
                        .contains(gdk::ModifierType::SHIFT_MASK);
                    st.select_pointer_move(world_pt, shift);
                    drop(st);
                    canvas.queue_draw();
                    return;
                }

                if st.active_area_draft.is_some() || st.area_edit_session.is_some() {
                    let world_pt = cam.screen_to_world(x, y, vw, vh);
                    st.area_pointer_move(world_pt);
                    drop(st);
                    canvas.queue_draw();
                    return;
                }

                if st.active_stroke.is_none() {
                    drop(st);
                    canvas.queue_draw();
                    return;
                }

                if let Some(backlog) = gesture.backlog() {
                    let ix = gdk::AxisUse::X.into_glib() as usize;
                    let iy = gdk::AxisUse::Y.into_glib() as usize;
                    let ip = gdk::AxisUse::Pressure.into_glib() as usize;
                    let itx = gdk::AxisUse::Xtilt.into_glib() as usize;
                    let ity = gdk::AxisUse::Ytilt.into_glib() as usize;

                    for tc in backlog {
                        let flags = tc.flags();
                        if !flags.contains(gdk::AxisFlags::X | gdk::AxisFlags::Y) {
                            continue;
                        }
                        let axes = tc.axes();
                        let bx = axes[ix];
                        let by = axes[iy];
                        let pressure = if flags.contains(gdk::AxisFlags::PRESSURE) {
                            axes[ip] as f32
                        } else {
                            0.5
                        };
                        let tx = if flags.contains(gdk::AxisFlags::XTILT) {
                            axes[itx] as f32
                        } else {
                            0.0
                        };
                        let ty = if flags.contains(gdk::AxisFlags::YTILT) {
                            axes[ity] as f32
                        } else {
                            0.0
                        };
                        let wpt = cam.screen_to_world(bx, by, vw, vh);
                        st.extend_stroke(wpt, pressure, tx, ty, tc.time() as u64);
                    }
                }

                let pressure = gesture.axis(gdk::AxisUse::Pressure).unwrap_or(0.5) as f32;
                let tilt_x = gesture.axis(gdk::AxisUse::Xtilt).unwrap_or(0.0) as f32;
                let tilt_y = gesture.axis(gdk::AxisUse::Ytilt).unwrap_or(0.0) as f32;
                st.cursor_tilt = (tilt_x, tilt_y);
                let time_ms = gesture.current_event_time() as u64;
                let world_pt = cam.screen_to_world(x, y, vw, vh);
                st.extend_stroke(world_pt, pressure, tilt_x, tilt_y, time_ms);
                let hud = st.show_debug_hud;
                drop(st);
                canvas.queue_draw();
                if hud {
                    canvas.notify_ui();
                }
            });
        }
        {
            let state = state.clone();
            let canvas = self.clone();
            stylus.connect_up(move |_, _x, _y| {
                let was_stylus_pan = canvas.imp().stylus_pan_last.take().is_some();
                let was_selecting = canvas.imp().stylus_selecting.replace(false);
                let mut st = state.borrow_mut();
                st.last_stylus_time = Some(Instant::now());
                if st.eraser_active {
                    st.finish_eraser();
                } else if was_stylus_pan {
                    st.is_panning = false;
                    drop(st);
                    canvas.schedule_camera_save();
                    canvas.queue_draw();
                    canvas.notify_ui();
                    return;
                } else if matches!(canvas.imp().drag_mode.get(), 1 | 6) || st.is_panning {
                    // Drag controller owns this barrel-button pan or radial hold; never commit a stray dot.
                    st.active_stroke = None;
                } else if was_selecting {
                    st.select_pointer_up();
                } else if st.active_area_draft.is_some() || st.area_edit_session.is_some() {
                    st.area_pointer_up();
                } else {
                    st.finish_stroke();
                }
                drop(st);
                canvas.queue_draw();
                canvas.notify_ui();
            });
        }
        self.add_controller(stylus);

        // 2. Universal Pointer Drag Controller:
        //    - Pen barrel buttons (button 2 / button 3 while hovering OR touching) -> PAN!
        //    - Mouse / trackpad / other pointers -> ALWAYS allowed to draw / select / pan!
        //    - Palm rejection ONLY applies to Touchscreen events within 450ms of stylus use.
        let drag = gtk4::GestureDrag::new();
        drag.set_button(0);
        {
            let state = state.clone();
            let canvas = self.clone();
            drag.connect_drag_begin(move |gesture, start_x, start_y| {
                canvas.grab_focus();
                let button = gesture.current_button();
                let event = gesture.current_event();
                let device = gesture.current_event_device();
                let source = device.as_ref().map(|d| d.source());

                // For stylus pen tip (button 1), GestureStylus owns high-frequency
                // pressure & tilt input. For pen barrel buttons (2, 3, 8, ...), fall
                // through here so user-configured bindings work consistently.
                let is_stylus_event = is_stylus_input(event.as_ref(), device.as_ref());
                if is_stylus_event && button == 1 {
                    canvas.imp().drag_mode.set(0);
                    return;
                }

                let mut st = state.borrow_mut();
                if source == Some(gdk::InputSource::Touchscreen) && st.should_reject_touch_palm() {
                    canvas.imp().drag_mode.set(0);
                    return;
                }

                st.cursor_in_canvas = true;
                st.cursor_screen = (start_x, start_y);
                canvas.imp().drag_last.set((0.0, 0.0));

                // 1. Check user-bound Radial Tool Menu trigger button.
                if button >= 2
                    && st
                        .bindings
                        .matches_action_button(BindableAction::RadialMenu, button, is_stylus_event)
                {
                    if st.close_radial_menu() {
                        canvas.imp().drag_mode.set(0);
                    } else {
                        let vw = canvas.width() as f64;
                        let vh = canvas.height() as f64;
                        if st.open_radial_menu_at(start_x, start_y, vw, vh) {
                            st.active_stroke = None;
                            canvas.imp().drag_mode.set(6);
                        } else {
                            canvas.imp().drag_mode.set(0);
                        }
                    }
                    drop(st);
                    canvas.queue_draw();
                    canvas.notify_ui();
                    return;
                }

                // 2. If radial menu is already open, button 1 selects hovered tool; other buttons dismiss.
                if let Some(menu) = st.radial_menu.take() {
                    canvas.imp().drag_mode.set(0);
                    if button == 1 {
                        let hit = menu.hit_test(start_x, start_y);
                        st.apply_radial_hit(hit);
                    }
                    drop(st);
                    canvas.queue_draw();
                    canvas.notify_ui();
                    return;
                }

                // 3. Check user-bound non-hold actions (e.g. pen button bound to Eraser / Brush / etc.).
                if button >= 2
                    && let Some(action) = st.bindings.find_button_action(button, is_stylus_event)
                {
                    canvas.imp().drag_mode.set(0);
                    let vw = canvas.width() as f64;
                    let vh = canvas.height() as f64;
                    st.execute_bindable_action(action, vw, vh);
                    drop(st);
                    canvas.queue_draw();
                    canvas.notify_ui();
                    return;
                }

                let tool = st.canvas_tool;
                let is_pan_button = button >= 2
                    && st
                        .bindings
                        .matches_action_button(BindableAction::PanCanvas, button, is_stylus_event);
                if is_pan_button || (button == 1 && tool == CanvasTool::Hand) {
                    canvas.imp().drag_mode.set(1);
                    // Discard any accidental 1-point stroke started by a simultaneous pen press.
                    st.active_stroke = None;
                    st.is_panning = true;
                    drop(st);
                    canvas.queue_draw();
                    canvas.notify_ui();
                } else if button == 1 && tool == CanvasTool::Area {
                    canvas.imp().drag_mode.set(3);
                    let vw = canvas.width() as f64;
                    let vh = canvas.height() as f64;
                    st.area_pointer_down(start_x, start_y, vw, vh);
                    drop(st);
                    canvas.queue_draw();
                    canvas.notify_ui();
                } else if button == 1 && tool == CanvasTool::Select {
                    canvas.imp().drag_mode.set(4);
                    let vw = canvas.width() as f64;
                    let vh = canvas.height() as f64;
                    let shift = gesture
                        .current_event_state()
                        .contains(gdk::ModifierType::SHIFT_MASK);
                    st.select_pointer_down(start_x, start_y, vw, vh, shift);
                    drop(st);
                    canvas.queue_draw();
                    canvas.notify_ui();
                } else if button == 1 && tool == CanvasTool::Eraser {
                    canvas.imp().drag_mode.set(5);
                    let vw = canvas.width() as f64;
                    let vh = canvas.height() as f64;
                    let wpt = st.camera().screen_to_world(start_x, start_y, vw, vh);
                    st.begin_eraser();
                    st.erase_at(wpt);
                    drop(st);
                    canvas.queue_draw();
                    canvas.notify_ui();
                } else if button == 1 && tool == CanvasTool::Fill {
                    canvas.imp().drag_mode.set(0);
                    let vw = canvas.width() as f64;
                    let vh = canvas.height() as f64;
                    let wpt = st.camera().screen_to_world(start_x, start_y, vw, vh);
                    st.fill_at(wpt, vw, vh);
                    drop(st);
                    canvas.queue_draw();
                    canvas.notify_ui();
                } else if button == 1 {
                    canvas.imp().drag_mode.set(2);
                    let vw = canvas.width() as f64;
                    let vh = canvas.height() as f64;
                    let wpt = st.camera().screen_to_world(start_x, start_y, vw, vh);
                    let time_ms = gesture.current_event_time() as u64;
                    st.begin_stroke(wpt, 0.65, 0.0, 0.0, time_ms);
                    drop(st);
                    canvas.queue_draw();
                }
            });
        }
        {
            let state = state.clone();
            let canvas = self.clone();
            drag.connect_drag_update(move |gesture, offset_x, offset_y| {
                let mode = canvas.imp().drag_mode.get();
                if mode == 0 {
                    return;
                }
                let (prev_x, prev_y) = canvas.imp().drag_last.get();
                let dx = offset_x - prev_x;
                let dy = offset_y - prev_y;
                canvas.imp().drag_last.set((offset_x, offset_y));

                let mut st = state.borrow_mut();
                if let Some((sx, sy)) = gesture.start_point() {
                    st.cursor_screen = (sx + offset_x, sy + offset_y);
                }

                match mode {
                    1 => {
                        st.ui.camera.pan_screen(dx, dy);
                        let hud = st.show_debug_hud;
                        drop(st);
                        canvas.queue_draw();
                        if hud {
                            canvas.notify_ui();
                        }
                    }
                    2 => {
                        if let Some((sx, sy)) = gesture.start_point() {
                            let vw = canvas.width() as f64;
                            let vh = canvas.height() as f64;
                            let wpt =
                                st.camera()
                                    .screen_to_world(sx + offset_x, sy + offset_y, vw, vh);
                            let time_ms = gesture.current_event_time() as u64;
                            st.extend_stroke(wpt, 0.65, 0.0, 0.0, time_ms);
                            drop(st);
                            canvas.queue_draw();
                        }
                    }
                    3 => {
                        if let Some((sx, sy)) = gesture.start_point() {
                            let vw = canvas.width() as f64;
                            let vh = canvas.height() as f64;
                            let wpt =
                                st.camera()
                                    .screen_to_world(sx + offset_x, sy + offset_y, vw, vh);
                            st.area_pointer_move(wpt);
                            drop(st);
                            canvas.queue_draw();
                        }
                    }
                    4 => {
                        if let Some((sx, sy)) = gesture.start_point() {
                            let vw = canvas.width() as f64;
                            let vh = canvas.height() as f64;
                            let wpt =
                                st.camera()
                                    .screen_to_world(sx + offset_x, sy + offset_y, vw, vh);
                            let shift = gesture
                                .current_event_state()
                                .contains(gdk::ModifierType::SHIFT_MASK);
                            st.select_pointer_move(wpt, shift);
                            drop(st);
                            canvas.queue_draw();
                        }
                    }
                    5 => {
                        if let Some((sx, sy)) = gesture.start_point() {
                            let vw = canvas.width() as f64;
                            let vh = canvas.height() as f64;
                            let wpt =
                                st.camera()
                                    .screen_to_world(sx + offset_x, sy + offset_y, vw, vh);
                            st.erase_at(wpt);
                            drop(st);
                            canvas.queue_draw();
                        }
                    }
                    6 => {
                        if let Some((sx, sy)) = gesture.start_point() {
                            let cx = sx + offset_x;
                            let cy = sy + offset_y;
                            if let Some(ref mut menu) = st.radial_menu
                                && menu.update_hover(cx, cy)
                            {
                                drop(st);
                                canvas.queue_draw();
                            }
                        }
                    }
                    _ => {}
                }
            });
        }
        {
            let state = state.clone();
            let canvas = self.clone();
            drag.connect_drag_end(move |_, _, _| {
                let mode = canvas.imp().drag_mode.replace(0);
                let mut st = state.borrow_mut();
                match mode {
                    1 => {
                        st.is_panning = false;
                        drop(st);
                        canvas.schedule_camera_save();
                        canvas.refresh_cursor();
                        canvas.queue_draw();
                    }
                    2 => {
                        st.finish_stroke();
                        drop(st);
                        canvas.queue_draw();
                        canvas.notify_ui();
                    }
                    3 => {
                        st.area_pointer_up();
                        drop(st);
                        canvas.queue_draw();
                        canvas.notify_ui();
                    }
                    4 => {
                        st.select_pointer_up();
                        drop(st);
                        canvas.queue_draw();
                        canvas.notify_ui();
                    }
                    5 => {
                        st.finish_eraser();
                        drop(st);
                        canvas.queue_draw();
                        canvas.notify_ui();
                    }
                    6 => {
                        if let Some(ref mut menu) = st.radial_menu {
                            menu.trigger_held = false;
                            let hovered = menu.hovered;
                            if hovered.tool().is_some() {
                                st.radial_menu = None;
                                st.apply_radial_hit(hovered);
                            }
                        }
                        drop(st);
                        canvas.queue_draw();
                        canvas.notify_ui();
                    }
                    _ => {}
                }
            });
        }
        self.add_controller(drag);

        // 3. Scroll Controller: scroll wheel ALWAYS zooms to cursor (no Ctrl required).
        let scroll = gtk4::EventControllerScroll::new(gtk4::EventControllerScrollFlags::VERTICAL);
        {
            let state = state.clone();
            let canvas = self.clone();
            scroll.connect_scroll(move |_, _dx, dy| {
                let mut st = state.borrow_mut();
                if st.radial_menu.is_some() {
                    return glib::Propagation::Stop;
                }
                let (cx, cy) = st.cursor_screen;
                let vw = canvas.width() as f64;
                let vh = canvas.height() as f64;
                let factor = 1.12_f64.powf(-dy);
                st.ui.camera.zoom_at(factor, cx, cy, vw, vh);
                let hud = st.show_debug_hud;
                drop(st);
                canvas.schedule_camera_save();
                canvas.queue_draw();
                if hud {
                    canvas.notify_ui();
                }
                glib::Propagation::Stop
            });
        }
        self.add_controller(scroll);

        // 4. Touchpad Pinch-to-Zoom
        let zoom_gesture = gtk4::GestureZoom::new();
        {
            let state = state.clone();
            let canvas = self.clone();
            zoom_gesture.connect_begin(move |_, _| {
                canvas
                    .imp()
                    .pinch_start_zoom
                    .set(state.borrow().ui.camera.zoom);
            });
        }
        {
            let state = state.clone();
            let canvas = self.clone();
            zoom_gesture.connect_scale_changed(move |gesture, scale| {
                let base_zoom = canvas.imp().pinch_start_zoom.get();
                let mut st = state.borrow_mut();
                let target_zoom = (base_zoom * scale)
                    .clamp(es_core::Camera::MIN_ZOOM, es_core::Camera::MAX_ZOOM);
                let factor = target_zoom / st.ui.camera.zoom;
                let (cx, cy) = gesture
                    .bounding_box_center()
                    .unwrap_or_else(|| (canvas.width() as f64 * 0.5, canvas.height() as f64 * 0.5));
                let vw = canvas.width() as f64;
                let vh = canvas.height() as f64;
                st.ui.camera.zoom_at(factor, cx, cy, vw, vh);
                let hud = st.show_debug_hud;
                drop(st);
                canvas.schedule_camera_save();
                canvas.queue_draw();
                if hud {
                    canvas.notify_ui();
                }
            });
        }
        self.add_controller(zoom_gesture);

        // 5. Drag-and-drop image / SVG / `.escr` files directly onto canvas
        let drop_target = gtk4::DropTarget::new(gio::File::static_type(), gdk::DragAction::COPY);
        {
            let state = state.clone();
            let canvas = self.clone();
            drop_target.connect_drop(move |_, value, _x, _y| {
                if let Ok(file) = value.get::<gio::File>()
                    && let Some(path) = file.path()
                {
                    let res = if es_store::is_document_path(&path) {
                        state.borrow_mut().open_document(&path)
                    } else {
                        let vw = canvas.width() as f64;
                        let vh = canvas.height() as f64;
                        state
                            .borrow_mut()
                            .import_asset_from_path(&path, vw, vh)
                            .map(|_| ())
                    };
                    canvas.queue_draw();
                    canvas.notify_ui();
                    return res.is_ok();
                }
                false
            });
        }
        self.add_controller(drop_target);
    }
}
