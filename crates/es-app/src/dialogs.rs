// SPDX-License-Identifier: ISC

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use es_core::{Aabb, AreaId, BackgroundStyle, Color, Palette};
use gtk4::prelude::*;
use gtk4::{gdk, gio, glib};

use crate::bindings::{
    BindableAction, ButtonDevice, InputBinding, is_modifier_key, is_stylus_input,
};
use crate::canvas::CanvasWidget;
use crate::state::AppState;

// -----------------------------------------------------------------------------
// File Dialogs (.escr, Image/SVG Import, SVG Export)
// -----------------------------------------------------------------------------

fn open_document_filters() -> gio::ListStore {
    let filter = gtk4::FileFilter::new();
    filter.set_name(Some("Everscribble Documents (*.escr)"));
    filter.add_pattern("*.escr");

    let legacy_filter = gtk4::FileFilter::new();
    legacy_filter.set_name(Some("Legacy Doodle Documents (*.doodle)"));
    legacy_filter.add_pattern("*.doodle");

    let filters = gio::ListStore::new::<gtk4::FileFilter>();
    filters.append(&filter);
    filters.append(&legacy_filter);
    filters
}

fn save_document_filters() -> gio::ListStore {
    let filter = gtk4::FileFilter::new();
    filter.set_name(Some("Everscribble Documents (*.escr)"));
    filter.add_pattern("*.escr");
    let filters = gio::ListStore::new::<gtk4::FileFilter>();
    filters.append(&filter);
    filters
}

fn svg_file_filters() -> gio::ListStore {
    let filter = gtk4::FileFilter::new();
    filter.set_name(Some("SVG Vector Image (*.svg)"));
    filter.add_pattern("*.svg");
    let filters = gio::ListStore::new::<gtk4::FileFilter>();
    filters.append(&filter);
    filters
}

pub fn trigger_save_document(
    window: &gtk4::ApplicationWindow,
    canvas: &CanvasWidget,
    state: Rc<RefCell<AppState>>,
) {
    let result = state.borrow_mut().save_current();
    match result {
        Ok(true) => {
            canvas.notify_ui();
        }
        Ok(false) => {
            save_as_document_dialog(window, canvas, state);
        }
        Err(err) => {
            state.borrow_mut().status_message = Some(format!("Save error: {err}"));
            canvas.notify_ui();
        }
    }
}

pub fn open_document_dialog(
    window: &gtk4::ApplicationWindow,
    canvas: &CanvasWidget,
    state: Rc<RefCell<AppState>>,
) {
    let dialog = gtk4::FileDialog::builder()
        .title("Open Everscribble Document")
        .filters(&open_document_filters())
        .build();

    let canvas = canvas.clone();
    dialog.open(Some(window), None::<&gio::Cancellable>, move |res| {
        if let Ok(file) = res
            && let Some(path) = file.path()
        {
            {
                let mut st = state.borrow_mut();
                if let Err(err) = st.open_document(&path) {
                    st.status_message = Some(format!("Open error: {err}"));
                }
            }
            canvas.queue_draw();
            canvas.notify_ui();
        }
    });
}

pub fn save_as_document_dialog(
    window: &gtk4::ApplicationWindow,
    canvas: &CanvasWidget,
    state: Rc<RefCell<AppState>>,
) {
    let initial = state.borrow().store.raw_filename();
    let dialog = gtk4::FileDialog::builder()
        .title("Save Everscribble Document As")
        .initial_name(&initial)
        .filters(&save_document_filters())
        .build();

    let canvas = canvas.clone();
    dialog.save(Some(window), None::<&gio::Cancellable>, move |res| {
        if let Ok(file) = res
            && let Some(mut path) = file.path()
        {
            if path.extension().is_none() {
                path.set_extension(es_store::DOC_EXT);
            }
            {
                let mut st = state.borrow_mut();
                if let Err(err) = st.save_as(&path) {
                    st.status_message = Some(format!("Save As error: {err}"));
                }
            }
            canvas.notify_ui();
        }
    });
}

pub fn open_import_dialog(
    window: &gtk4::ApplicationWindow,
    canvas: &CanvasWidget,
    state: Rc<RefCell<AppState>>,
) {
    let filter = gtk4::FileFilter::new();
    filter.set_name(Some("Images & SVG (*.png, *.jpg, *.webp, *.svg)"));
    filter.add_pattern("*.png");
    filter.add_pattern("*.PNG");
    filter.add_pattern("*.jpg");
    filter.add_pattern("*.jpeg");
    filter.add_pattern("*.webp");
    filter.add_pattern("*.svg");
    filter.add_pattern("*.SVG");

    let filters = gio::ListStore::new::<gtk4::FileFilter>();
    filters.append(&filter);

    let dialog = gtk4::FileDialog::builder()
        .title("Import Image or SVG")
        .filters(&filters)
        .build();

    let canvas = canvas.clone();
    dialog.open(Some(window), None::<&gio::Cancellable>, move |res| {
        if let Ok(file) = res
            && let Some(path) = file.path()
        {
            let vw = canvas.width() as f64;
            let vh = canvas.height() as f64;
            {
                let mut st = state.borrow_mut();
                if let Err(err) = st.import_asset_from_path(&path, vw, vh) {
                    st.status_message = Some(format!("Import error: {err}"));
                }
            }
            canvas.queue_draw();
            canvas.notify_ui();
        }
    });
}

/// Pastes a raster image directly from the Wayland/X11 clipboard onto the canvas.
pub fn paste_image_from_clipboard(canvas: &CanvasWidget, state: Rc<RefCell<AppState>>) {
    let Some(display) = gdk::Display::default() else {
        return;
    };
    let clipboard = display.clipboard();
    let canvas_c = canvas.clone();
    clipboard.read_texture_async(None::<&gio::Cancellable>, move |res| match res {
        Ok(Some(texture)) => {
            let png_bytes = texture.save_to_png_bytes();
            let vw = canvas_c.width() as f64;
            let vh = canvas_c.height() as f64;
            {
                let mut st = state.borrow_mut();
                if let Err(err) =
                    st.import_image_bytes(png_bytes.to_vec(), "clipboard image", vw, vh)
                {
                    st.set_status(format!("Paste error: {err}"));
                }
            }
            canvas_c.queue_draw();
            canvas_c.notify_ui();
        }
        _ => {
            state.borrow_mut().set_status("No image on clipboard");
            canvas_c.notify_ui();
        }
    });
}

pub fn open_export_svg_dialog(
    window: &gtk4::ApplicationWindow,
    canvas: &CanvasWidget,
    state: Rc<RefCell<AppState>>,
    view_box: Option<Aabb>,
    initial_name: &str,
) {
    let dialog = gtk4::FileDialog::builder()
        .title("Export to SVG")
        .initial_name(initial_name)
        .filters(&svg_file_filters())
        .build();

    let canvas = canvas.clone();
    dialog.save(Some(window), None::<&gio::Cancellable>, move |res| {
        if let Ok(file) = res
            && let Some(mut path) = file.path()
        {
            if path.extension().is_none() {
                path.set_extension("svg");
            }
            {
                let mut st = state.borrow_mut();
                if let Err(err) = st.export_svg_to_path(&path, view_box, true) {
                    st.status_message = Some(format!("Export error: {err}"));
                }
            }
            canvas.notify_ui();
        }
    });
}

/// Opens a Save dialog to export a specific named Area to SVG, pre-selecting
/// its previously exported folder & filename if available, and remembers the
/// chosen path in the `.escr` database.
pub fn open_export_area_svg_dialog(
    window: &gtk4::ApplicationWindow,
    canvas: &CanvasWidget,
    state: Rc<RefCell<AppState>>,
    area_id: AreaId,
) {
    let (area_name, last_path) = {
        let st = state.borrow();
        let Some(area) = st.areas.iter().find(|a| a.id == area_id) else {
            return;
        };
        (area.name.clone(), area.last_export_path.clone())
    };

    let mut builder = gtk4::FileDialog::builder()
        .title(format!("Export Area \"{area_name}\" to SVG"))
        .filters(&svg_file_filters());

    if let Some(ref prev) = last_path {
        let prev_pb = PathBuf::from(prev);
        if let Some(parent) = prev_pb.parent()
            && parent.exists()
        {
            builder = builder.initial_folder(&gio::File::for_path(parent));
        }
        if let Some(fname) = prev_pb.file_name().and_then(|n| n.to_str()) {
            builder = builder.initial_name(fname);
        }
    } else {
        builder = builder.initial_name(format!("{}.svg", sanitize_filename(&area_name)));
    }

    let dialog = builder.build();
    let canvas = canvas.clone();
    dialog.save(Some(window), None::<&gio::Cancellable>, move |res| {
        if let Ok(file) = res
            && let Some(mut path) = file.path()
        {
            if path.extension().is_none() {
                path.set_extension("svg");
            }
            {
                let mut st = state.borrow_mut();
                if let Err(err) = st.export_area_svg_to_path(area_id, &path) {
                    st.status_message = Some(format!("Area export error: {err}"));
                }
            }
            canvas.notify_ui();
        }
    });
}

pub fn sanitize_filename(name: &str) -> String {
    let cleaned: String = name
        .trim()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches('-');
    if trimmed.is_empty() {
        "area".to_string()
    } else {
        trimmed.to_string()
    }
}

// -----------------------------------------------------------------------------
// Dedicated Document Settings Dialog (Background + Grid Size & Opacity)
// -----------------------------------------------------------------------------

pub fn open_doc_settings_dialog(
    parent: &gtk4::ApplicationWindow,
    canvas: &CanvasWidget,
    state: Rc<RefCell<AppState>>,
) {
    let win = gtk4::Window::builder()
        .title("Document Settings")
        .transient_for(parent)
        .modal(false)
        .resizable(false)
        .default_width(360)
        .build();

    let vbox = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
    vbox.set_margin_top(16);
    vbox.set_margin_bottom(16);
    vbox.set_margin_start(16);
    vbox.set_margin_end(16);

    // Background section
    let bg_title = gtk4::Label::new(Some("Canvas Background"));
    bg_title.set_halign(gtk4::Align::Start);
    bg_title.add_css_class("es-dialog-heading");
    vbox.append(&bg_title);

    let current_settings = state.borrow().doc_settings.clone();
    let initial_bg_color = current_settings.background.base_color();
    let syncing_bg = Rc::new(RefCell::new(false));

    // Custom color picker + hex entry controls (kept in sync with preset toggles).
    let custom_btn = gtk4::ToggleButton::with_label("Custom");
    let bg_color_dialog = gtk4::ColorDialog::builder()
        .title("Choose Canvas Background Color")
        .with_alpha(false)
        .build();
    let bg_color_btn = gtk4::ColorDialogButton::new(Some(bg_color_dialog));
    let [ir, ig, ib, _] = initial_bg_color.to_rgba_f32();
    bg_color_btn.set_rgba(&gdk::RGBA::new(ir, ig, ib, 1.0));

    let bg_hex_entry = gtk4::Entry::new();
    bg_hex_entry.set_text(&initial_bg_color.to_hex_rgb());
    bg_hex_entry.set_hexpand(true);
    bg_hex_entry.set_width_chars(9);
    bg_hex_entry.set_placeholder_text(Some("#RRGGBB"));

    // Row 1: Preset buttons (Warm Paper | Pure White | Muted)
    let bg_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let mut first_btn: Option<gtk4::ToggleButton> = None;
    for bg in BackgroundStyle::PRESETS {
        let btn = gtk4::ToggleButton::with_label(&bg.label());
        btn.set_hexpand(true);
        if let Some(ref first) = first_btn {
            btn.set_group(Some(first));
        } else {
            first_btn = Some(btn.clone());
        }
        if bg == current_settings.background {
            btn.set_active(true);
        }
        let state = state.clone();
        let canvas = canvas.clone();
        let color_btn_c = bg_color_btn.clone();
        let hex_c = bg_hex_entry.clone();
        let syncing_c = syncing_bg.clone();
        btn.connect_toggled(move |b| {
            if !b.is_active() || *syncing_c.borrow() {
                return;
            }
            let c = bg.base_color();
            let [r, g, bl, _] = c.to_rgba_f32();
            *syncing_c.borrow_mut() = true;
            color_btn_c.set_rgba(&gdk::RGBA::new(r, g, bl, 1.0));
            hex_c.set_text(&c.to_hex_rgb());
            *syncing_c.borrow_mut() = false;

            state.borrow_mut().set_background(bg);
            canvas.queue_draw();
            canvas.notify_ui();
        });
        bg_row.append(&btn);
    }
    vbox.append(&bg_row);

    // Row 2: Custom color toggle + native GTK4 ColorDialogButton + #RRGGBB entry
    if let Some(ref first) = first_btn {
        custom_btn.set_group(Some(first));
    }
    if matches!(current_settings.background, BackgroundStyle::Custom(_)) {
        custom_btn.set_active(true);
    }

    {
        let state = state.clone();
        let canvas = canvas.clone();
        let color_btn_c = bg_color_btn.clone();
        let syncing_c = syncing_bg.clone();
        custom_btn.connect_toggled(move |b| {
            if !b.is_active() || *syncing_c.borrow() {
                return;
            }
            let rgba = color_btn_c.rgba();
            let c = Color::from_rgba_f32(rgba.red(), rgba.green(), rgba.blue(), 1.0);
            state.borrow_mut().set_background(BackgroundStyle::Custom(c));
            canvas.queue_draw();
            canvas.notify_ui();
        });
    }

    {
        let state = state.clone();
        let canvas = canvas.clone();
        let custom_btn_c = custom_btn.clone();
        let hex_c = bg_hex_entry.clone();
        let syncing_c = syncing_bg.clone();
        bg_color_btn.connect_rgba_notify(move |btn| {
            if *syncing_c.borrow() {
                return;
            }
            let rgba = btn.rgba();
            let c = Color::from_rgba_f32(rgba.red(), rgba.green(), rgba.blue(), 1.0);
            *syncing_c.borrow_mut() = true;
            hex_c.set_text(&c.to_hex_rgb());
            custom_btn_c.set_active(true);
            *syncing_c.borrow_mut() = false;

            state.borrow_mut().set_background(BackgroundStyle::Custom(c));
            canvas.queue_draw();
            canvas.notify_ui();
        });
    }

    let apply_bg_hex = {
        let state = state.clone();
        let canvas = canvas.clone();
        let color_btn_c = bg_color_btn.clone();
        let custom_btn_c = custom_btn.clone();
        let syncing_c = syncing_bg.clone();
        move |entry: &gtk4::Entry| {
            if *syncing_c.borrow() {
                return;
            }
            if let Some(parsed) = Color::from_hex(&entry.text()) {
                let opaque = parsed.with_alpha(255);
                let [r, g, b, _] = opaque.to_rgba_f32();
                *syncing_c.borrow_mut() = true;
                color_btn_c.set_rgba(&gdk::RGBA::new(r, g, b, 1.0));
                entry.set_text(&opaque.to_hex_rgb());
                custom_btn_c.set_active(true);
                *syncing_c.borrow_mut() = false;

                state
                    .borrow_mut()
                    .set_background(BackgroundStyle::Custom(opaque));
                canvas.queue_draw();
                canvas.notify_ui();
            } else {
                let current = state.borrow().doc_settings.background.base_color();
                *syncing_c.borrow_mut() = true;
                entry.set_text(&current.to_hex_rgb());
                *syncing_c.borrow_mut() = false;
            }
        }
    };
    {
        let apply_c = apply_bg_hex.clone();
        bg_hex_entry.connect_activate(apply_c);
    }
    {
        let apply_c = apply_bg_hex;
        let focus_ctrl = gtk4::EventControllerFocus::new();
        let hex_c = bg_hex_entry.clone();
        focus_ctrl.connect_leave(move |_| apply_c(&hex_c));
        bg_hex_entry.add_controller(focus_ctrl);
    }

    let custom_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    custom_row.append(&custom_btn);
    custom_row.append(&bg_color_btn);
    custom_row.append(&bg_hex_entry);
    vbox.append(&custom_row);

    let bg_note = gtk4::Label::new(Some(
        "Background and grid are guides only and are never included in SVG exports.",
    ));
    bg_note.set_wrap(true);
    bg_note.set_halign(gtk4::Align::Start);
    bg_note.add_css_class("es-popover-hint");
    vbox.append(&bg_note);

    vbox.append(&gtk4::Separator::new(gtk4::Orientation::Horizontal));

    // Grid section
    let grid_title = gtk4::Label::new(Some("Grid"));
    grid_title.set_halign(gtk4::Align::Start);
    grid_title.add_css_class("es-dialog-heading");
    vbox.append(&grid_title);

    let grid_toggle = gtk4::CheckButton::with_label("Show guide grid (G)");
    grid_toggle.set_active(current_settings.grid_enabled);
    vbox.append(&grid_toggle);

    // Grid size row
    let size_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    let size_label = gtk4::Label::new(Some("Grid size (px)"));
    size_label.set_halign(gtk4::Align::Start);
    size_label.set_hexpand(true);
    let size_spin = gtk4::SpinButton::with_range(5.0, 200.0, 5.0);
    size_spin.set_value(current_settings.grid_size);
    size_row.append(&size_label);
    size_row.append(&size_spin);
    vbox.append(&size_row);

    // Grid opacity row
    let op_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    let op_label = gtk4::Label::new(Some("Grid opacity"));
    op_label.set_halign(gtk4::Align::Start);
    let op_val_label = gtk4::Label::new(Some(&format!(
        "{:.0}%",
        current_settings.grid_opacity * 100.0
    )));
    op_val_label.set_width_chars(4);
    let op_scale = gtk4::Scale::with_range(gtk4::Orientation::Horizontal, 0.0, 100.0, 1.0);
    op_scale.set_draw_value(false);
    op_scale.set_hexpand(true);
    op_scale.set_value((current_settings.grid_opacity * 100.0) as f64);
    op_row.append(&op_label);
    op_row.append(&op_scale);
    op_row.append(&op_val_label);
    vbox.append(&op_row);

    size_spin.set_sensitive(current_settings.grid_enabled);
    op_scale.set_sensitive(current_settings.grid_enabled);

    {
        let state = state.clone();
        let canvas = canvas.clone();
        let size_spin_c = size_spin.clone();
        let op_scale_c = op_scale.clone();
        grid_toggle.connect_toggled(move |chk| {
            let enabled = chk.is_active();
            size_spin_c.set_sensitive(enabled);
            op_scale_c.set_sensitive(enabled);
            state.borrow_mut().set_grid_enabled(enabled);
            canvas.queue_draw();
            canvas.notify_ui();
        });
    }
    {
        let state = state.clone();
        let canvas = canvas.clone();
        size_spin.connect_value_changed(move |spin| {
            state.borrow_mut().set_grid_size(spin.value());
            canvas.queue_draw();
            canvas.notify_ui();
        });
    }
    {
        let state = state.clone();
        let canvas = canvas.clone();
        let op_val_label = op_val_label.clone();
        op_scale.connect_value_changed(move |scale| {
            let pct = scale.value();
            op_val_label.set_text(&format!("{pct:.0}%"));
            state.borrow_mut().set_grid_opacity((pct / 100.0) as f32);
            canvas.queue_draw();
        });
    }

    let close_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    close_row.set_halign(gtk4::Align::End);
    let close_btn = gtk4::Button::with_label("Close");
    {
        let win_c = win.clone();
        close_btn.connect_clicked(move |_| win_c.close());
    }
    close_row.append(&close_btn);
    vbox.append(&close_row);

    win.set_child(Some(&vbox));
    win.present();
}

// -----------------------------------------------------------------------------
// Settings -> Input Bindings Dialog (Keyboard, Mouse & Pen Buttons)
// -----------------------------------------------------------------------------

pub fn open_input_bindings_dialog(
    window: &gtk4::ApplicationWindow,
    canvas: &CanvasWidget,
    state: Rc<RefCell<AppState>>,
) {
    let win = gtk4::Window::builder()
        .title("Input Bindings")
        .transient_for(window)
        .modal(true)
        .default_width(660)
        .default_height(540)
        .build();

    let vbox = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    vbox.set_margin_top(14);
    vbox.set_margin_bottom(14);
    vbox.set_margin_start(16);
    vbox.set_margin_end(16);

    let hint = gtk4::Label::new(Some(
        "Click a slot, then press any key, mouse button, or pen barrel button. Click × to unbind, or press Esc to cancel.",
    ));
    hint.set_halign(gtk4::Align::Start);
    hint.set_wrap(true);
    hint.add_css_class("es-popover-hint");
    vbox.append(&hint);

    let status_lbl = gtk4::Label::new(Some(""));
    status_lbl.set_halign(gtk4::Align::Start);
    status_lbl.add_css_class("es-dialog-heading");
    status_lbl.set_visible(false);
    vbox.append(&status_lbl);

    // Header row
    let header_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let h_act = gtk4::Label::new(Some("Action"));
    h_act.set_halign(gtk4::Align::Start);
    h_act.set_hexpand(true);
    h_act.add_css_class("es-dialog-heading");
    let h_pri = gtk4::Label::new(Some("Primary"));
    h_pri.set_size_request(192, -1);
    h_pri.add_css_class("es-dialog-heading");
    let h_sec = gtk4::Label::new(Some("Secondary"));
    h_sec.set_size_request(192, -1);
    h_sec.add_css_class("es-dialog-heading");
    header_row.append(&h_act);
    header_row.append(&h_pri);
    header_row.append(&h_sec);
    vbox.append(&header_row);

    let scrolled = gtk4::ScrolledWindow::new();
    scrolled.set_vexpand(true);
    scrolled.set_hexpand(true);
    scrolled.set_policy(gtk4::PolicyType::Never, gtk4::PolicyType::Automatic);

    let list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    list_box.set_margin_top(4);
    list_box.set_margin_bottom(6);
    list_box.set_margin_end(8);

    struct SlotWidgets {
        action: BindableAction,
        slot: usize,
        bind_btn: gtk4::Button,
        clear_btn: gtk4::Button,
    }

    let recording: Rc<RefCell<Option<(BindableAction, usize)>>> = Rc::new(RefCell::new(None));
    let slot_buttons: Rc<RefCell<Vec<SlotWidgets>>> = Rc::new(RefCell::new(Vec::new()));

    let refresh_labels = {
        let state = state.clone();
        let recording = recording.clone();
        let slot_buttons = slot_buttons.clone();
        Rc::new(move || {
            let st = state.borrow();
            let rec = *recording.borrow();
            for sw in slot_buttons.borrow().iter() {
                let bound = st.bindings.get(sw.action)[sw.slot];
                sw.clear_btn.set_sensitive(bound.is_some());
                if rec == Some((sw.action, sw.slot)) {
                    sw.bind_btn.set_label("Press input…");
                    sw.bind_btn.add_css_class("suggested-action");
                } else {
                    sw.bind_btn.remove_css_class("suggested-action");
                    let label = bound
                        .map(|b| b.display_label())
                        .unwrap_or_else(|| "—".to_string());
                    sw.bind_btn.set_label(&label);
                }
            }
        })
    };

    let mut current_category: Option<&'static str> = None;
    for &action in BindableAction::ALL {
        let cat = action.category();
        if current_category != Some(cat) {
            if current_category.is_some() {
                let sep = gtk4::Separator::new(gtk4::Orientation::Horizontal);
                sep.set_margin_top(4);
                sep.set_margin_bottom(2);
                list_box.append(&sep);
            }
            let cat_lbl = gtk4::Label::new(Some(cat));
            cat_lbl.set_halign(gtk4::Align::Start);
            cat_lbl.add_css_class("es-dialog-heading");
            list_box.append(&cat_lbl);
            current_category = Some(cat);
        }

        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        let name_lbl = gtk4::Label::new(Some(action.label()));
        name_lbl.set_halign(gtk4::Align::Start);
        name_lbl.set_hexpand(true);
        row.append(&name_lbl);

        for slot in 0..2 {
            let slot_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
            slot_box.add_css_class("linked");

            let btn = gtk4::Button::new();
            btn.set_size_request(164, -1);
            btn.add_css_class("es-compact-btn");
            btn.set_tooltip_text(Some(
                "Click to rebind (key, mouse, or pen button)",
            ));

            // Left-click: toggle recording for this (action, slot).
            {
                let recording = recording.clone();
                let refresh_labels = refresh_labels.clone();
                let status_lbl = status_lbl.clone();
                btn.connect_clicked(move |_| {
                    let mut rec = recording.borrow_mut();
                    if *rec == Some((action, slot)) {
                        *rec = None;
                        status_lbl.set_visible(false);
                    } else {
                        *rec = Some((action, slot));
                        let slot_name = if slot == 0 { "Primary" } else { "Secondary" };
                        status_lbl.set_text(&format!(
                            "Listening for {} ({slot_name}) — press a key, mouse button, or pen barrel button…",
                            action.label()
                        ));
                        status_lbl.set_visible(true);
                    }
                    drop(rec);
                    refresh_labels();
                });
            }

            // Right-click (when not recording): clear this slot.
            let right_click = gtk4::GestureClick::new();
            right_click.set_button(3);
            {
                let state = state.clone();
                let recording = recording.clone();
                let refresh_labels = refresh_labels.clone();
                let status_lbl = status_lbl.clone();
                right_click.connect_pressed(move |_, _, _, _| {
                    if recording.borrow().is_some() {
                        return;
                    }
                    {
                        let mut st = state.borrow_mut();
                        st.bindings.set(action, slot, None);
                        let _ = st.bindings.save();
                    }
                    status_lbl.set_text(&format!("Unbound {}", action.label()));
                    status_lbl.set_visible(true);
                    refresh_labels();
                });
            }
            btn.add_controller(right_click);

            // Explicit Unbind (×) button right beside the slot.
            let clear_btn = gtk4::Button::with_label("×");
            clear_btn.set_size_request(28, -1);
            clear_btn.add_css_class("es-compact-btn");
            clear_btn.set_tooltip_text(Some("Unbind"));
            {
                let state = state.clone();
                let canvas = canvas.clone();
                let recording = recording.clone();
                let refresh_labels = refresh_labels.clone();
                let status_lbl = status_lbl.clone();
                clear_btn.connect_clicked(move |_| {
                    if *recording.borrow() == Some((action, slot)) {
                        *recording.borrow_mut() = None;
                    }
                    {
                        let mut st = state.borrow_mut();
                        st.bindings.set(action, slot, None);
                        let _ = st.bindings.save();
                    }
                    status_lbl.set_text(&format!("Unbound {}", action.label()));
                    status_lbl.set_visible(true);
                    refresh_labels();
                    canvas.notify_ui();
                });
            }

            slot_box.append(&btn);
            slot_box.append(&clear_btn);
            slot_buttons.borrow_mut().push(SlotWidgets {
                action,
                slot,
                bind_btn: btn,
                clear_btn,
            });
            row.append(&slot_box);
        }

        list_box.append(&row);
    }

    refresh_labels();
    scrolled.set_child(Some(&list_box));
    vbox.append(&scrolled);

    // Live raw event capture controller (Capture phase) for keys, mouse buttons, AND pen barrel buttons.
    let capture_ctrl = gtk4::EventControllerLegacy::new();
    capture_ctrl.set_propagation_phase(gtk4::PropagationPhase::Capture);
    {
        let state = state.clone();
        let canvas = canvas.clone();
        let recording = recording.clone();
        let refresh_labels = refresh_labels.clone();
        let status_lbl = status_lbl.clone();
        capture_ctrl.connect_event(move |_, event| {
            let Some((action, slot)) = *recording.borrow() else {
                return glib::Propagation::Proceed;
            };

            match event.event_type() {
                gdk::EventType::KeyPress => {
                    let Some(ke) = event.downcast_ref::<gdk::KeyEvent>() else {
                        return glib::Propagation::Proceed;
                    };
                    let key = ke.keyval();
                    if is_modifier_key(key) {
                        return glib::Propagation::Stop;
                    }
                    if key == gdk::Key::Escape {
                        *recording.borrow_mut() = None;
                        status_lbl.set_visible(false);
                        refresh_labels();
                        return glib::Propagation::Stop;
                    }
                    if key == gdk::Key::BackSpace {
                        {
                            let mut st = state.borrow_mut();
                            st.bindings.set(action, slot, None);
                            let _ = st.bindings.save();
                        }
                        *recording.borrow_mut() = None;
                        status_lbl.set_text(&format!("Cleared {}", action.label()));
                        status_lbl.set_visible(true);
                        refresh_labels();
                        return glib::Propagation::Stop;
                    }
                    let binding = InputBinding::key_with_mods(key, ke.modifier_state());
                    {
                        let mut st = state.borrow_mut();
                        st.bindings.set(action, slot, Some(binding));
                        let _ = st.bindings.save();
                    }
                    *recording.borrow_mut() = None;
                    status_lbl.set_text(&format!(
                        "Bound {} → {}",
                        action.label(),
                        binding.display_label()
                    ));
                    status_lbl.set_visible(true);
                    refresh_labels();
                    canvas.notify_ui();
                    glib::Propagation::Stop
                }
                gdk::EventType::ButtonPress => {
                    let Some(be) = event.downcast_ref::<gdk::ButtonEvent>() else {
                        return glib::Propagation::Proceed;
                    };
                    let btn = be.button();
                    if btn < 2 {
                        // Allow normal left-click (e.g. clicking another slot or Close).
                        return glib::Propagation::Proceed;
                    }
                    let is_stylus = is_stylus_input(Some(event), event.device().as_ref());
                    let device = if is_stylus {
                        ButtonDevice::Pen
                    } else {
                        ButtonDevice::Any
                    };
                    let binding = InputBinding::button(btn, device);
                    {
                        let mut st = state.borrow_mut();
                        st.bindings.set(action, slot, Some(binding));
                        let _ = st.bindings.save();
                    }
                    *recording.borrow_mut() = None;
                    status_lbl.set_text(&format!(
                        "Bound {} → {}",
                        action.label(),
                        binding.display_label()
                    ));
                    status_lbl.set_visible(true);
                    refresh_labels();
                    canvas.notify_ui();
                    glib::Propagation::Stop
                }
                _ => glib::Propagation::Proceed,
            }
        });
    }
    win.add_controller(capture_ctrl);

    // Footer buttons: Reset Defaults + Close
    let footer = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let reset_btn = gtk4::Button::with_label("Reset Defaults");
    {
        let state = state.clone();
        let canvas = canvas.clone();
        let recording = recording.clone();
        let refresh_labels = refresh_labels.clone();
        let status_lbl = status_lbl.clone();
        reset_btn.connect_clicked(move |_| {
            *recording.borrow_mut() = None;
            {
                let mut st = state.borrow_mut();
                st.bindings.reset_defaults();
                let _ = st.bindings.save();
            }
            status_lbl.set_text("Reset all input bindings to defaults");
            status_lbl.set_visible(true);
            refresh_labels();
            canvas.notify_ui();
        });
    }

    let spacer = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    spacer.set_hexpand(true);

    let close_btn = gtk4::Button::with_label("Close");
    {
        let win_c = win.clone();
        close_btn.connect_clicked(move |_| win_c.close());
    }

    footer.append(&reset_btn);
    footer.append(&spacer);
    footer.append(&close_btn);
    vbox.append(&footer);

    win.set_child(Some(&vbox));
    win.present();
}

// -----------------------------------------------------------------------------
// Edit Export Area Dialog
// -----------------------------------------------------------------------------

pub fn open_area_edit_dialog(
    window: &gtk4::ApplicationWindow,
    canvas: &CanvasWidget,
    state: Rc<RefCell<AppState>>,
    area_id: AreaId,
) {
    let Some(area) = state
        .borrow()
        .areas
        .iter()
        .find(|a| a.id == area_id)
        .cloned()
    else {
        return;
    };

    let win = gtk4::Window::builder()
        .title("Edit Export Area")
        .transient_for(window)
        .modal(true)
        .resizable(false)
        .default_width(380)
        .build();

    let vbox = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    vbox.set_margin_top(14);
    vbox.set_margin_bottom(14);
    vbox.set_margin_start(16);
    vbox.set_margin_end(16);

    // 1. Area Name
    let name_lbl = gtk4::Label::new(Some("Name"));
    name_lbl.set_halign(gtk4::Align::Start);
    name_lbl.add_css_class("es-dialog-heading");
    vbox.append(&name_lbl);

    let name_entry = gtk4::Entry::new();
    name_entry.set_text(&area.name);
    name_entry.set_hexpand(true);
    vbox.append(&name_entry);

    // 2. Options (Include partial objects)
    let partial_chk = gtk4::CheckButton::with_label("Include partial objects in export");
    partial_chk.set_active(area.include_partial);
    partial_chk.set_tooltip_text(Some(
        "When unchecked, only objects completely inside this area are exported to SVG",
    ));
    {
        let state = state.clone();
        let canvas = canvas.clone();
        partial_chk.connect_toggled(move |chk| {
            state
                .borrow_mut()
                .set_area_include_partial(area_id, chk.is_active());
            canvas.notify_ui();
        });
    }
    vbox.append(&partial_chk);

    vbox.append(&gtk4::Separator::new(gtk4::Orientation::Horizontal));

    // 3. Export SVG section
    let exp_title = gtk4::Label::new(Some("SVG Export"));
    exp_title.set_halign(gtk4::Align::Start);
    exp_title.add_css_class("es-dialog-heading");
    vbox.append(&exp_title);

    let path_text = area
        .last_export_path
        .as_deref()
        .unwrap_or("Not exported yet");
    let path_lbl = gtk4::Label::new(Some(path_text));
    path_lbl.set_halign(gtk4::Align::Start);
    path_lbl.set_ellipsize(gtk4::pango::EllipsizeMode::Middle);
    path_lbl.set_tooltip_text(Some(path_text));
    path_lbl.add_css_class("es-popover-hint");
    vbox.append(&path_lbl);

    let exp_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let has_saved_path = area.last_export_path.is_some();
    let export_btn = gtk4::Button::with_label(if has_saved_path {
        "Re-export SVG"
    } else {
        "Export SVG…"
    });
    {
        let state = state.clone();
        let window = window.clone();
        let canvas = canvas.clone();
        let win_c = win.clone();
        export_btn.connect_clicked(move |_| {
            let res = state.borrow_mut().quick_export_area(area_id);
            match res {
                Ok(true) => {
                    canvas.notify_ui();
                    win_c.close();
                }
                Ok(false) => {
                    win_c.close();
                    open_export_area_svg_dialog(&window, &canvas, state.clone(), area_id);
                }
                Err(err) => {
                    state.borrow_mut().status_message = Some(format!("Export error: {err}"));
                    canvas.notify_ui();
                }
            }
        });
    }
    exp_row.append(&export_btn);

    if has_saved_path {
        let export_as_btn = gtk4::Button::with_label("Export As…");
        let state = state.clone();
        let window = window.clone();
        let canvas = canvas.clone();
        let win_c = win.clone();
        export_as_btn.connect_clicked(move |_| {
            win_c.close();
            open_export_area_svg_dialog(&window, &canvas, state.clone(), area_id);
        });
        exp_row.append(&export_as_btn);
    }
    vbox.append(&exp_row);

    vbox.append(&gtk4::Separator::new(gtk4::Orientation::Horizontal));

    // Commit name helper
    let commit_name = {
        let state = state.clone();
        let canvas = canvas.clone();
        let name_entry = name_entry.clone();
        Rc::new(move || {
            let text = name_entry.text().to_string();
            state.borrow_mut().rename_area(area_id, text);
            canvas.queue_draw();
            canvas.notify_ui();
        })
    };

    {
        let commit_name = commit_name.clone();
        let win_c = win.clone();
        name_entry.connect_activate(move |_| {
            commit_name();
            win_c.close();
        });
    }

    // 4. Footer: Delete | spacer | Done
    let footer = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let del_btn = gtk4::Button::with_label("Delete");
    del_btn.add_css_class("destructive-action");
    {
        let state = state.clone();
        let canvas = canvas.clone();
        let win_c = win.clone();
        del_btn.connect_clicked(move |_| {
            state.borrow_mut().delete_area(area_id);
            canvas.queue_draw();
            canvas.notify_ui();
            win_c.close();
        });
    }

    let spacer = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    spacer.set_hexpand(true);

    let done_btn = gtk4::Button::with_label("Done");
    done_btn.add_css_class("suggested-action");
    {
        let commit_name = commit_name.clone();
        let win_c = win.clone();
        done_btn.connect_clicked(move |_| {
            commit_name();
            win_c.close();
        });
    }

    footer.append(&del_btn);
    footer.append(&spacer);
    footer.append(&done_btn);
    vbox.append(&footer);

    // Return keyboard focus to the canvas when closed.
    {
        let canvas = canvas.clone();
        win.connect_close_request(move |_| {
            canvas.grab_focus();
            glib::Propagation::Proceed
        });
    }

    win.set_child(Some(&vbox));
    win.present();
    name_entry.grab_focus();
    name_entry.select_region(0, -1);
}

// -----------------------------------------------------------------------------
// Dedicated Color Palette Editor Dialog (Per-Document 6-Color Scheme)
// -----------------------------------------------------------------------------

pub fn open_palette_editor_dialog(
    parent: &gtk4::ApplicationWindow,
    canvas: &CanvasWidget,
    state: Rc<RefCell<AppState>>,
) {
    let win = gtk4::Window::builder()
        .title("Color Palette Editor")
        .transient_for(parent)
        .modal(false)
        .resizable(false)
        .default_width(360)
        .build();

    let vbox = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    vbox.set_margin_top(16);
    vbox.set_margin_bottom(16);
    vbox.set_margin_start(16);
    vbox.set_margin_end(16);

    let title = gtk4::Label::new(Some("Document Color Palette (6 Slots)"));
    title.set_halign(gtk4::Align::Start);
    title.add_css_class("es-dialog-heading");
    vbox.append(&title);

    let syncing = Rc::new(RefCell::new(false));
    let mut color_btns: Vec<gtk4::ColorDialogButton> = Vec::with_capacity(6);
    let mut hex_entries: Vec<gtk4::Entry> = Vec::with_capacity(6);

    let initial_palette = state.borrow().palette.clone();

    for slot in 0..6 {
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);

        let slot_lbl = gtk4::Label::new(Some(&format!("Slot {}", slot + 1)));
        slot_lbl.set_width_chars(6);
        slot_lbl.set_halign(gtk4::Align::Start);

        let color_dialog = gtk4::ColorDialog::builder()
            .title(format!("Choose Color for Slot {}", slot + 1))
            .with_alpha(false)
            .build();
        let color_btn = gtk4::ColorDialogButton::new(Some(color_dialog));
        let c = initial_palette.get(slot);
        let [r, g, b, _] = c.to_rgba_f32();
        color_btn.set_rgba(&gdk::RGBA::new(r, g, b, 1.0));

        let hex_entry = gtk4::Entry::new();
        hex_entry.set_text(&c.to_hex_rgb());
        hex_entry.set_hexpand(true);
        hex_entry.set_width_chars(9);
        hex_entry.set_placeholder_text(Some("#RRGGBB"));

        let use_btn = gtk4::Button::with_label("Use");
        use_btn.set_tooltip_text(Some("Select this swatch as active color"));

        // Color picker -> state + hex entry
        {
            let state = state.clone();
            let canvas = canvas.clone();
            let hex_c = hex_entry.clone();
            let syncing_c = syncing.clone();
            color_btn.connect_rgba_notify(move |btn| {
                if *syncing_c.borrow() {
                    return;
                }
                let rgba = btn.rgba();
                let new_color = Color::from_rgba_f32(rgba.red(), rgba.green(), rgba.blue(), 1.0);
                *syncing_c.borrow_mut() = true;
                hex_c.set_text(&new_color.to_hex_rgb());
                *syncing_c.borrow_mut() = false;

                state.borrow_mut().edit_palette_slot(slot, new_color);
                canvas.queue_draw();
                canvas.notify_ui();
            });
        }

        // Hex entry -> state + color picker
        let apply_hex = {
            let state = state.clone();
            let canvas = canvas.clone();
            let color_btn_c = color_btn.clone();
            let syncing_c = syncing.clone();
            move |entry: &gtk4::Entry| {
                if *syncing_c.borrow() {
                    return;
                }
                if let Some(parsed) = Color::from_hex(&entry.text()) {
                    let opaque = parsed.with_alpha(255);
                    let [r, g, b, _] = opaque.to_rgba_f32();
                    *syncing_c.borrow_mut() = true;
                    color_btn_c.set_rgba(&gdk::RGBA::new(r, g, b, 1.0));
                    entry.set_text(&opaque.to_hex_rgb());
                    *syncing_c.borrow_mut() = false;

                    state.borrow_mut().edit_palette_slot(slot, opaque);
                    canvas.queue_draw();
                    canvas.notify_ui();
                } else {
                    let current = state.borrow().palette.get(slot);
                    *syncing_c.borrow_mut() = true;
                    entry.set_text(&current.to_hex_rgb());
                    *syncing_c.borrow_mut() = false;
                }
            }
        };
        {
            let apply_hex_c = apply_hex.clone();
            hex_entry.connect_activate(apply_hex_c);
        }
        {
            let apply_hex_c = apply_hex;
            let focus_ctrl = gtk4::EventControllerFocus::new();
            let hex_c = hex_entry.clone();
            focus_ctrl.connect_leave(move |_| apply_hex_c(&hex_c));
            hex_entry.add_controller(focus_ctrl);
        }

        {
            let state = state.clone();
            let canvas = canvas.clone();
            use_btn.connect_clicked(move |_| {
                state.borrow_mut().select_palette_slot(slot);
                canvas.queue_draw();
                canvas.notify_ui();
            });
        }

        row.append(&slot_lbl);
        row.append(&color_btn);
        row.append(&hex_entry);
        row.append(&use_btn);
        vbox.append(&row);

        color_btns.push(color_btn);
        hex_entries.push(hex_entry);
    }

    vbox.append(&gtk4::Separator::new(gtk4::Orientation::Horizontal));

    let preset_title = gtk4::Label::new(Some("Presets"));
    preset_title.set_halign(gtk4::Align::Start);
    preset_title.add_css_class("es-dialog-heading");
    vbox.append(&preset_title);

    let preset_grid = gtk4::FlowBox::new();
    preset_grid.set_max_children_per_line(2);
    preset_grid.set_selection_mode(gtk4::SelectionMode::None);
    preset_grid.set_row_spacing(6);
    preset_grid.set_column_spacing(6);

    let color_btns = Rc::new(color_btns);
    let hex_entries = Rc::new(hex_entries);

    for (name, preset) in Palette::presets() {
        let btn = gtk4::Button::with_label(name);
        let state = state.clone();
        let canvas = canvas.clone();
        let syncing = syncing.clone();
        let color_btns = color_btns.clone();
        let hex_entries = hex_entries.clone();
        btn.connect_clicked(move |_| {
            state.borrow_mut().apply_palette_preset(preset.clone());
            *syncing.borrow_mut() = true;
            for slot in 0..6 {
                let c = preset.get(slot);
                let [r, g, b, _] = c.to_rgba_f32();
                color_btns[slot].set_rgba(&gdk::RGBA::new(r, g, b, 1.0));
                hex_entries[slot].set_text(&c.to_hex_rgb());
            }
            *syncing.borrow_mut() = false;
            canvas.queue_draw();
            canvas.notify_ui();
        });
        preset_grid.insert(&btn, -1);
    }
    vbox.append(&preset_grid);

    let close_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    close_row.set_halign(gtk4::Align::End);
    let close_btn = gtk4::Button::with_label("Close");
    {
        let win_c = win.clone();
        close_btn.connect_clicked(move |_| win_c.close());
    }
    close_row.append(&close_btn);
    vbox.append(&close_row);

    win.set_child(Some(&vbox));
    win.present();
}
