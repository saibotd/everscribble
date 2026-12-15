// SPDX-License-Identifier: ISC

use std::cell::RefCell;
use std::rc::Rc;

use es_core::{CanvasTool, Color};
use gtk4::prelude::*;
use gtk4::{gdk, gio};

use crate::canvas::CanvasWidget;
use crate::dialogs::open_palette_editor_dialog;
use crate::icons::{
    ICON_AREA_SVG, ICON_BRIGHTEN_SVG, ICON_BRUSH_SVG, ICON_DARKEN_SVG, ICON_ERASER_SVG,
    ICON_FILL_SVG, ICON_PEN_SVG, ICON_QUILL_SVG, ICON_SELECT_SVG, themed_image, tool_image,
};
use crate::state::AppState;

/// Minimal floating bottom pill toolbar with bundled symbolic tool icons,
/// system-themed action icons, brush size slider, and 6-color palette.
pub struct ToolbarHandles {
    pub root: gtk4::Box,
    pen_btn: gtk4::ToggleButton,
    brush_btn: gtk4::ToggleButton,
    quill_btn: gtk4::ToggleButton,
    fill_btn: gtk4::ToggleButton,
    darken_btn: gtk4::ToggleButton,
    brighten_btn: gtk4::ToggleButton,
    eraser_btn: gtk4::ToggleButton,
    select_btn: gtk4::ToggleButton,
    area_btn: gtk4::ToggleButton,
    sidebar_btn: gtk4::ToggleButton,
    swatches: Vec<gtk4::Button>,
    swatch_providers: Vec<gtk4::CssProvider>,
    last_swatch_colors: RefCell<[Option<Color>; 6]>,
    last_active_slot: RefCell<Option<usize>>,
    last_tool: RefCell<Option<CanvasTool>>,
    width_scale: gtk4::Scale,
    syncing: Rc<RefCell<bool>>,
}

impl ToolbarHandles {
    pub fn build(
        window: &gtk4::ApplicationWindow,
        canvas: &CanvasWidget,
        state: Rc<RefCell<AppState>>,
    ) -> Rc<Self> {
        let root = gtk4::Box::new(gtk4::Orientation::Horizontal, 3);
        root.add_css_class("es-toolbar");
        root.set_halign(gtk4::Align::Center);
        root.set_valign(gtk4::Align::End);
        root.set_margin_bottom(14);
        root.set_margin_start(8);
        root.set_margin_end(8);

        let syncing = Rc::new(RefCell::new(false));
        let fg = window.color();

        // 1. Drawing & canvas tools (crisp bundled symbolic SVGs tinted to theme fg)
        let pen_btn = make_tool_button(ICON_PEN_SVG, "Pen (P)", None, fg);
        let brush_btn = make_tool_button(ICON_BRUSH_SVG, "Brush (B)", Some(&pen_btn), fg);
        let quill_btn =
            make_tool_button(ICON_QUILL_SVG, "Calligraphy Quill (C)", Some(&pen_btn), fg);
        let fill_btn = make_tool_button(
            ICON_FILL_SVG,
            "Fill enclosed region or recolor stroke/fill (F)",
            Some(&pen_btn),
            fg,
        );
        let darken_btn = make_tool_button(
            ICON_DARKEN_SVG,
            "Darken brush: shade filled areas (D)",
            Some(&pen_btn),
            fg,
        );
        let brighten_btn = make_tool_button(
            ICON_BRIGHTEN_SVG,
            "Brighten brush: highlight filled areas (L)",
            Some(&pen_btn),
            fg,
        );
        let eraser_btn = make_tool_button(
            ICON_ERASER_SVG,
            "Eraser: drag to erase parts of strokes and fills (E)",
            Some(&pen_btn),
            fg,
        );
        let select_btn = make_tool_button(
            ICON_SELECT_SVG,
            "Select objects: move, resize, rotate, Delete (S)",
            Some(&pen_btn),
            fg,
        );
        let area_btn = make_tool_button(
            ICON_AREA_SVG,
            "Area tool: drag empty space to create, drag corners/edges to resize, drag label to move (A)",
            Some(&pen_btn),
            fg,
        );

        root.append(&pen_btn);
        root.append(&brush_btn);
        root.append(&quill_btn);
        root.append(&fill_btn);
        root.append(&darken_btn);
        root.append(&brighten_btn);
        root.append(&eraser_btn);
        root.append(&select_btn);
        root.append(&area_btn);

        // 2. Brush width slider + compact S / M / L size presets
        let width_scale = gtk4::Scale::with_range(gtk4::Orientation::Horizontal, 1.0, 48.0, 0.5);
        width_scale.set_draw_value(false);
        width_scale.set_size_request(52, -1);
        width_scale.set_valign(gtk4::Align::Center);
        width_scale.set_tooltip_text(Some("Brush size ([ / ])"));
        root.append(&width_scale);

        let presets_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 2);
        presets_box.set_valign(gtk4::Align::Center);
        for (idx, (lbl, tip)) in [
            ("S", "Small brush size preset"),
            ("M", "Medium brush size preset"),
            ("L", "Large brush size preset"),
        ]
        .into_iter()
        .enumerate()
        {
            let pbtn = gtk4::Button::with_label(lbl);
            pbtn.add_css_class("es-size-preset");
            pbtn.set_tooltip_text(Some(tip));
            let state_c = state.clone();
            let canvas_c = canvas.clone();
            pbtn.connect_clicked(move |_| {
                let w = state_c.borrow().active_size_presets()[idx];
                state_c.borrow_mut().set_active_width(w);
                canvas_c.queue_draw();
                canvas_c.notify_ui();
            });
            presets_box.append(&pbtn);
        }
        root.append(&presets_box);

        root.append(&gtk4::Separator::new(gtk4::Orientation::Vertical));

        // 3. Per-document 6-color palette + Palette Editor trigger (themed icon)
        let mut swatches = Vec::with_capacity(6);
        let mut swatch_providers = Vec::with_capacity(6);
        let swatch_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
        swatch_box.set_valign(gtk4::Align::Center);
        for slot in 0..6 {
            let btn = gtk4::Button::new();
            btn.add_css_class("es-swatch");
            btn.set_valign(gtk4::Align::Center);
            btn.set_halign(gtk4::Align::Center);
            btn.set_size_request(22, 22);
            btn.set_tooltip_text(Some(&format!(
                "Color {} (left-click: select, right-click: edit)",
                slot + 1
            )));
            let provider = gtk4::CssProvider::new();
            #[allow(deprecated)]
            btn.style_context()
                .add_provider(&provider, gtk4::STYLE_PROVIDER_PRIORITY_USER);
            swatch_box.append(&btn);
            swatches.push(btn);
            swatch_providers.push(provider);
        }
        root.append(&swatch_box);

        let palette_edit_btn = gtk4::Button::new();
        palette_edit_btn.set_child(Some(&themed_image(
            &["document-edit-symbolic", "document-edit", "preferences-color"],
            15,
        )));
        palette_edit_btn.set_tooltip_text(Some("Open Color Palette Editor"));
        palette_edit_btn.add_css_class("es-pill-btn");
        palette_edit_btn.add_css_class("es-icon-btn");
        root.append(&palette_edit_btn);

        root.append(&gtk4::Separator::new(gtk4::Orientation::Vertical));

        // 4. Right Sidebar toggle (symbolic icon auto-recolors in dark mode)
        let sidebar_btn = gtk4::ToggleButton::new();
        sidebar_btn.set_child(Some(&themed_image(
            &[
                "sidebar-show-right-symbolic",
                "view-right-new-symbolic",
                "view-sidebar-end-symbolic",
                "sidebar-expand-right",
            ],
            16,
        )));
        sidebar_btn.set_tooltip_text(Some("Toggle Areas / Timeline sidebar (V / T)"));
        sidebar_btn.add_css_class("es-pill-btn");
        sidebar_btn.add_css_class("es-icon-btn");

        root.append(&sidebar_btn);

        let handles = Rc::new(Self {
            root,
            pen_btn,
            brush_btn,
            quill_btn,
            fill_btn,
            darken_btn,
            brighten_btn,
            eraser_btn,
            select_btn,
            area_btn,
            sidebar_btn,
            swatches,
            swatch_providers,
            last_swatch_colors: RefCell::new([None; 6]),
            last_active_slot: RefCell::new(None),
            last_tool: RefCell::new(None),
            width_scale,
            syncing,
        });

        // Wire tool buttons
        for (btn, tool) in [
            (&handles.pen_btn, CanvasTool::Pen),
            (&handles.brush_btn, CanvasTool::Brush),
            (&handles.quill_btn, CanvasTool::Calligraphy),
            (&handles.fill_btn, CanvasTool::Fill),
            (&handles.darken_btn, CanvasTool::Darken),
            (&handles.brighten_btn, CanvasTool::Brighten),
            (&handles.eraser_btn, CanvasTool::Eraser),
            (&handles.select_btn, CanvasTool::Select),
            (&handles.area_btn, CanvasTool::Area),
        ] {
            let state = state.clone();
            let handles_c = handles.clone();
            let canvas = canvas.clone();
            btn.connect_toggled(move |b| {
                if *handles_c.syncing.borrow() || !b.is_active() {
                    return;
                }
                state.borrow_mut().set_canvas_tool(tool);
                canvas.queue_draw();
                canvas.notify_ui();
            });
        }

        // Wire brush width slider
        {
            let state = state.clone();
            let handles_c = handles.clone();
            let canvas = canvas.clone();
            handles.width_scale.connect_value_changed(move |scale| {
                if *handles_c.syncing.borrow() {
                    return;
                }
                state.borrow_mut().set_active_width(scale.value());
                canvas.queue_draw();
                canvas.notify_ui();
            });
        }

        // Wire 6 editable swatches
        for (slot, btn) in handles.swatches.iter().enumerate() {
            {
                let state = state.clone();
                let canvas = canvas.clone();
                btn.connect_clicked(move |_| {
                    state.borrow_mut().select_palette_slot(slot);
                    canvas.queue_draw();
                    canvas.notify_ui();
                });
            }

            let right_click = gtk4::GestureClick::new();
            right_click.set_button(3);
            {
                let state = state.clone();
                let window = window.clone();
                let canvas = canvas.clone();
                right_click.connect_released(move |_, _, _, _| {
                    let current = state.borrow().palette.get(slot);
                    let [r, g, b, a] = current.to_rgba_f32();
                    let initial = gdk::RGBA::new(r, g, b, a);
                    let dialog = gtk4::ColorDialog::builder()
                        .title(format!("Edit Palette Color {}", slot + 1))
                        .with_alpha(false)
                        .build();

                    let state = state.clone();
                    let canvas = canvas.clone();
                    dialog.choose_rgba(
                        Some(&window),
                        Some(&initial),
                        None::<&gio::Cancellable>,
                        move |res| {
                            if let Ok(rgba) = res {
                                let new_color = Color::from_rgba_f32(
                                    rgba.red(),
                                    rgba.green(),
                                    rgba.blue(),
                                    1.0,
                                );
                                {
                                    let mut st = state.borrow_mut();
                                    st.edit_palette_slot(slot, new_color);
                                    st.select_palette_slot(slot);
                                }
                                canvas.queue_draw();
                                canvas.notify_ui();
                            }
                        },
                    );
                });
            }
            btn.add_controller(right_click);
        }

        // Wire Palette Editor button
        {
            let window = window.clone();
            let canvas = canvas.clone();
            let state = state.clone();
            palette_edit_btn.connect_clicked(move |_| {
                open_palette_editor_dialog(&window, &canvas, state.clone());
            });
        }

        // Wire Sidebar toggle
        {
            let state = state.clone();
            let handles_c = handles.clone();
            let canvas = canvas.clone();
            handles.sidebar_btn.connect_toggled(move |btn| {
                if *handles_c.syncing.borrow() {
                    return;
                }
                state.borrow_mut().set_sidebar_open(btn.is_active());
                canvas.queue_draw();
                canvas.notify_ui();
            });
        }

        handles.sync_from_state(&state.borrow());
        handles
    }

    pub fn sync_from_state(&self, state: &AppState) {
        *self.syncing.borrow_mut() = true;

        let tool_changed = *self.last_tool.borrow() != Some(state.canvas_tool);
        if tool_changed {
            *self.last_tool.borrow_mut() = Some(state.canvas_tool);
            match state.canvas_tool {
                CanvasTool::Pen => self.pen_btn.set_active(true),
                CanvasTool::Brush => self.brush_btn.set_active(true),
                CanvasTool::Calligraphy => self.quill_btn.set_active(true),
                CanvasTool::Fill => self.fill_btn.set_active(true),
                CanvasTool::Darken => self.darken_btn.set_active(true),
                CanvasTool::Brighten => self.brighten_btn.set_active(true),
                CanvasTool::Eraser => self.eraser_btn.set_active(true),
                CanvasTool::Select => self.select_btn.set_active(true),
                CanvasTool::Area => self.area_btn.set_active(true),
                CanvasTool::Hand => {}
            }
            let (min_w, max_w) = state.active_width_range();
            self.width_scale.set_range(min_w, max_w);
            self.width_scale.set_tooltip_text(Some(match state.canvas_tool {
                CanvasTool::Eraser => "Eraser size ([ / ])",
                CanvasTool::Darken => "Darken brush size ([ / ])",
                CanvasTool::Brighten => "Brighten brush size ([ / ])",
                CanvasTool::Fill => "Fill gap closing ([ / ])",
                _ => "Brush size ([ / ])",
            }));
        }

        let target_w = state.active_width();
        if (self.width_scale.value() - target_w).abs() > 1e-3 {
            self.width_scale.set_value(target_w);
        }

        let mut last_colors = self.last_swatch_colors.borrow_mut();
        let active_changed = *self.last_active_slot.borrow() != Some(state.ui.active_slot);
        if active_changed {
            *self.last_active_slot.borrow_mut() = Some(state.ui.active_slot);
        }
        for (slot, btn) in self.swatches.iter().enumerate() {
            let color = state.palette.get(slot);
            if last_colors[slot] != Some(color) {
                last_colors[slot] = Some(color);
                let css = format!(
                    "button.es-swatch {{ background: {}; background-image: none; }}",
                    color.to_hex_rgb()
                );
                self.swatch_providers[slot].load_from_string(&css);
            }
            if active_changed {
                if slot == state.ui.active_slot {
                    btn.add_css_class("es-swatch-active");
                } else {
                    btn.remove_css_class("es-swatch-active");
                }
            }
        }
        drop(last_colors);

        if self.sidebar_btn.is_active() != state.doc_settings.sidebar_open {
            self.sidebar_btn
                .set_active(state.doc_settings.sidebar_open);
        }

        *self.syncing.borrow_mut() = false;
    }
}

fn make_tool_button(
    svg: &str,
    tooltip: &str,
    group: Option<&gtk4::ToggleButton>,
    fg: gdk::RGBA,
) -> gtk4::ToggleButton {
    let btn = gtk4::ToggleButton::new();
    btn.set_child(Some(&tool_image(svg, 17, fg)));
    btn.set_tooltip_text(Some(tooltip));
    btn.add_css_class("es-pill-btn");
    btn.add_css_class("es-icon-btn");
    if let Some(g) = group {
        btn.set_group(Some(g));
    }
    btn
}
