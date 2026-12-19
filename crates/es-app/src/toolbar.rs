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
    ICON_FILL_SVG, ICON_PEN_SVG, ICON_QUILL_SVG, ICON_SELECT_SVG, themed_image, tool_texture,
};
use crate::state::AppState;

/// Minimal floating bottom pill toolbar showing the active tool label,
/// a wide brush-size slider with live readout + S/M/L presets, 6-color palette,
/// and right sidebar toggle.
pub struct ToolbarHandles {
    pub root: gtk4::Box,
    tool_icon: gtk4::Image,
    tool_label: gtk4::Label,
    tool_fg: gdk::RGBA,
    width_scale: gtk4::Scale,
    width_value_label: gtk4::Label,
    sidebar_btn: gtk4::ToggleButton,
    swatches: Vec<gtk4::Button>,
    swatch_providers: Vec<gtk4::CssProvider>,
    last_swatch_colors: RefCell<[Option<Color>; 6]>,
    last_active_slot: RefCell<Option<usize>>,
    last_tool: RefCell<Option<CanvasTool>>,
    last_width_text: RefCell<String>,
    syncing: Rc<RefCell<bool>>,
}

impl ToolbarHandles {
    pub fn build(
        window: &gtk4::ApplicationWindow,
        canvas: &CanvasWidget,
        state: Rc<RefCell<AppState>>,
    ) -> Rc<Self> {
        let root = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        root.add_css_class("es-toolbar");
        root.set_halign(gtk4::Align::Center);
        root.set_valign(gtk4::Align::End);
        root.set_margin_bottom(14);
        root.set_margin_start(8);
        root.set_margin_end(8);

        let syncing = Rc::new(RefCell::new(false));
        let fg = window.color();

        // 1. Current tool indicator (icon + name; switch tools via radial menu or shortcuts)
        let tool_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        tool_box.set_valign(gtk4::Align::Center);
        tool_box.set_margin_start(6);
        tool_box.set_margin_end(2);
        tool_box.set_tooltip_text(Some("Active tool (press Space or pen button for radial menu)"));

        let tool_icon = gtk4::Image::new();
        tool_icon.set_pixel_size(16);
        let tool_label = gtk4::Label::new(Some("Pen"));
        tool_label.add_css_class("es-dialog-heading");
        tool_label.set_xalign(0.0);
        tool_label.set_width_chars(8);

        tool_box.append(&tool_icon);
        tool_box.append(&tool_label);
        root.append(&tool_box);

        root.append(&gtk4::Separator::new(gtk4::Orientation::Vertical));

        // 2. Wide brush size slider + numeric readout + S / M / L presets
        let width_scale = gtk4::Scale::with_range(gtk4::Orientation::Horizontal, 1.0, 48.0, 0.5);
        width_scale.set_draw_value(false);
        width_scale.set_size_request(132, -1);
        width_scale.set_valign(gtk4::Align::Center);
        width_scale.set_tooltip_text(Some("Brush size ([ / ])"));
        root.append(&width_scale);

        let width_value_label = gtk4::Label::new(Some("4.0px"));
        width_value_label.set_valign(gtk4::Align::Center);
        width_value_label.set_xalign(1.0);
        width_value_label.set_width_chars(5);
        width_value_label.add_css_class("es-popover-hint");
        root.append(&width_value_label);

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
            pbtn.set_focus_on_click(false);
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
            btn.set_focus_on_click(false);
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
        palette_edit_btn.set_focus_on_click(false);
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
        sidebar_btn.set_focus_on_click(false);
        sidebar_btn.set_tooltip_text(Some("Toggle Areas / Timeline sidebar (V / T)"));
        sidebar_btn.add_css_class("es-pill-btn");
        sidebar_btn.add_css_class("es-icon-btn");

        root.append(&sidebar_btn);

        let handles = Rc::new(Self {
            root,
            tool_icon,
            tool_label,
            tool_fg: fg,
            width_scale,
            width_value_label,
            sidebar_btn,
            swatches,
            swatch_providers,
            last_swatch_colors: RefCell::new([None; 6]),
            last_active_slot: RefCell::new(None),
            last_tool: RefCell::new(None),
            last_width_text: RefCell::new(String::new()),
            syncing,
        });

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
            let (name, svg) = tool_meta(state.canvas_tool);
            self.tool_label.set_text(name);
            if let Some(svg) = svg
                && let Some(tex) = tool_texture(svg, 16, self.tool_fg)
            {
                self.tool_icon.set_paintable(Some(&tex));
                self.tool_icon.set_visible(true);
            } else {
                self.tool_icon.set_visible(false);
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
        let width_text = format_width_label(target_w);
        if *self.last_width_text.borrow() != width_text {
            self.width_value_label.set_text(&width_text);
            *self.last_width_text.borrow_mut() = width_text;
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

fn tool_meta(tool: CanvasTool) -> (&'static str, Option<&'static str>) {
    match tool {
        CanvasTool::Pen => ("Pen", Some(ICON_PEN_SVG)),
        CanvasTool::Brush => ("Brush", Some(ICON_BRUSH_SVG)),
        CanvasTool::Calligraphy => ("Quill", Some(ICON_QUILL_SVG)),
        CanvasTool::Fill => ("Fill", Some(ICON_FILL_SVG)),
        CanvasTool::Darken => ("Darken", Some(ICON_DARKEN_SVG)),
        CanvasTool::Brighten => ("Brighten", Some(ICON_BRIGHTEN_SVG)),
        CanvasTool::Eraser => ("Eraser", Some(ICON_ERASER_SVG)),
        CanvasTool::Select => ("Select", Some(ICON_SELECT_SVG)),
        CanvasTool::Area => ("Area", Some(ICON_AREA_SVG)),
        CanvasTool::Hand => ("Hand", None),
    }
}

fn format_width_label(w: f64) -> String {
    if w >= 10.0 {
        format!("{w:.0}px")
    } else {
        format!("{w:.1}px")
    }
}
