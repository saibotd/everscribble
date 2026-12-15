// SPDX-License-Identifier: ISC

mod canvas;
mod dialogs;
mod icons;
mod sidebar;
mod state;
mod toolbar;

use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;

use es_core::{CanvasTool, SidebarTab};
use gtk4::prelude::*;
use gtk4::{gdk, gio, glib};

use crate::canvas::CanvasWidget;
use crate::dialogs::{
    open_doc_settings_dialog, open_document_dialog, open_export_svg_dialog, open_import_dialog,
    open_palette_editor_dialog, paste_image_from_clipboard, save_as_document_dialog,
    trigger_save_document,
};
use crate::sidebar::RightSidebar;
use crate::state::AppState;
use crate::toolbar::ToolbarHandles;

const APP_ID: &str = "io.github.saibotd.Everscribble";
const APP_ICON_SVG: &[u8] = include_bytes!("../../../assets/io.github.saibotd.Everscribble.svg");

const APP_CSS: &str = r#"
.es-menubar {
    border-bottom: 1px solid @borders;
}
.es-toolbar {
    background-color: alpha(@theme_bg_color, 0.95);
    color: @theme_fg_color;
    border: 1px solid @borders;
    border-radius: 999px;
    padding: 4px 8px;
    box-shadow: 0 6px 22px rgba(0, 0, 0, 0.28);
}
.es-pill-btn {
    border-radius: 999px;
    padding: 2px 6px;
    min-height: 26px;
    min-width: 26px;
    font-size: 13px;
    font-weight: 600;
}
.es-icon-btn {
    padding: 2px 5px;
    min-height: 26px;
    min-width: 26px;
}
.es-compact-btn {
    padding: 3px 8px;
    min-height: 24px;
    min-width: 0;
    font-size: 12px;
}
.es-compact-check {
    font-size: 12px;
}
.es-size-preset {
    border-radius: 999px;
    padding: 0 5px;
    min-height: 22px;
    min-width: 20px;
    font-size: 10px;
    font-weight: 700;
}
.es-swatch {
    border-radius: 999px;
    min-width: 24px;
    min-height: 24px;
    padding: 0;
    border: 2px solid alpha(@theme_fg_color, 0.28);
}
.es-swatch-active {
    border: 2.5px solid @theme_fg_color;
    box-shadow: 0 0 0 2px @theme_bg_color, 0 0 0 4px alpha(@theme_fg_color, 0.65);
}
.es-sidebar {
    background-color: @theme_bg_color;
    color: @theme_fg_color;
    border-left: 1px solid @borders;
    padding: 10px;
}
.es-area-card {
    background-color: @theme_base_color;
    color: @theme_fg_color;
    border: 1px solid @borders;
    border-radius: 8px;
    padding: 8px;
}
.es-timeline-row {
    background: transparent;
    color: @theme_fg_color;
    border: 1px solid transparent;
    border-radius: 6px;
    padding: 4px 7px;
    min-height: 24px;
    font-size: 12px;
}
.es-timeline-row:hover {
    background-color: alpha(@theme_fg_color, 0.08);
}
.es-timeline-current {
    background-color: alpha(@theme_selected_bg_color, 0.22);
    border: 1px solid alpha(@theme_selected_bg_color, 0.65);
    font-weight: 700;
}
.es-timeline-future {
    opacity: 0.48;
}
.es-hud {
    background-color: rgba(24, 24, 27, 0.86);
    color: #F8F5EE;
    border-radius: 10px;
    padding: 6px 10px;
    font-family: monospace;
    font-size: 12px;
}
.es-dialog-heading {
    font-weight: 700;
    font-size: 13px;
}
.es-popover-hint {
    font-size: 11px;
    opacity: 0.68;
}
/* Work around Breeze-GTK4 negative scrollbar slider margin (`6 + 10 - 18 = -2px`). */
window scrollbar slider,
window scrollbar.horizontal slider {
    margin: 0;
    border: 0;
}
"#;

fn main() -> glib::ExitCode {
    let app = gtk4::Application::builder()
        .application_id(APP_ID)
        .flags(gio::ApplicationFlags::HANDLES_OPEN)
        .build();
    app.connect_activate(|app| build_ui(app, None));
    app.connect_open(|app, files, _| {
        let first_path = files.first().and_then(|f| f.path());
        build_ui(app, first_path.as_deref());
    });
    app.run()
}

fn build_ui(app: &gtk4::Application, cli_path: Option<&Path>) {
    if let Some(display) = gdk::Display::default() {
        register_app_icon(&display);
        let provider = gtk4::CssProvider::new();
        provider.load_from_string(APP_CSS);
        gtk4::style_context_add_provider_for_display(
            &display,
            &provider,
            gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
    }

    gtk4::Window::set_default_icon_name(APP_ID);

    let app_state = match AppState::load_startup(cli_path) {
        Ok(s) => Rc::new(RefCell::new(s)),
        Err(err) => {
            eprintln!("Failed to open .escr document: {err}");
            return;
        }
    };

    let initial_title = app_state.borrow().document_title();
    let window = gtk4::ApplicationWindow::builder()
        .application(app)
        .title(&initial_title)
        .icon_name(APP_ID)
        .default_width(1340)
        .default_height(840)
        .build();

    let hud_label = gtk4::Label::new(None);
    hud_label.add_css_class("es-hud");
    hud_label.set_halign(gtk4::Align::Start);
    hud_label.set_valign(gtk4::Align::Start);
    hud_label.set_margin_top(14);
    hud_label.set_margin_start(14);
    hud_label.set_visible(false);

    let toolbar_slot: Rc<RefCell<Option<Rc<ToolbarHandles>>>> = Rc::new(RefCell::new(None));
    let sidebar_slot: Rc<RefCell<Option<Rc<RightSidebar>>>> = Rc::new(RefCell::new(None));
    let last_toast_text: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
    let toast_gen: Rc<RefCell<u64>> = Rc::new(RefCell::new(0));

    let state_for_ui = app_state.clone();
    let hud_for_cb = hud_label.clone();
    let toolbar_for_cb = toolbar_slot.clone();
    let sidebar_for_cb = sidebar_slot.clone();
    let window_for_cb = window.clone();
    let update_ui = move || {
        let st = state_for_ui.borrow();
        window_for_cb.set_title(Some(&st.document_title()));
        if let Some(ref tb) = *toolbar_for_cb.borrow() {
            tb.sync_from_state(&st);
        }
        if let Some(ref sb) = *sidebar_for_cb.borrow() {
            sb.sync_from_state(&st);
        }

        // Auto-dismiss transient status toast messages after 3 seconds.
        if st.status_message != *last_toast_text.borrow() {
            *last_toast_text.borrow_mut() = st.status_message.clone();
            if st.status_message.is_some() {
                let next_gen = {
                    let mut g = toast_gen.borrow_mut();
                    *g = g.wrapping_add(1);
                    *g
                };
                let state_c = state_for_ui.clone();
                let hud_c = hud_for_cb.clone();
                let toast_gen_c = toast_gen.clone();
                let last_toast_c = last_toast_text.clone();
                glib::timeout_add_local_once(std::time::Duration::from_secs(3), move || {
                    if *toast_gen_c.borrow() == next_gen {
                        let mut s = state_c.borrow_mut();
                        s.status_message = None;
                        *last_toast_c.borrow_mut() = None;
                        if !s.show_debug_hud {
                            hud_c.set_visible(false);
                        }
                    }
                });
            }
        }

        if st.show_debug_hud {
            let cam = st.camera();
            hud_for_cb.set_text(&format!(
                "{:?} ({:.1}px) | {} | autosave {} | zoom {:.0}% | ({:.0}, {:.0}) | visible {}/{} | chunks {} | sel {} | p={:.2}{}",
                st.canvas_tool,
                st.active_width(),
                st.doc_settings.background.label(),
                if st.store.autosave() { "on" } else { "off" },
                cam.zoom * 100.0,
                cam.center_x,
                cam.center_y,
                st.last_visible_count,
                st.elements.len(),
                st.chunk_cache.len(),
                st.selected_elements.len(),
                st.last_pressure,
                st.status_message
                    .as_deref()
                    .map(|m| format!(" | {m}"))
                    .unwrap_or_default()
            ));
            hud_for_cb.set_visible(true);
        } else if let Some(ref msg) = st.status_message {
            hud_for_cb.set_text(msg);
            hud_for_cb.set_visible(true);
        } else {
            hud_for_cb.set_visible(false);
        }
    };

    let canvas = CanvasWidget::new(app_state.clone(), update_ui);
    let toolbar = ToolbarHandles::build(&window, &canvas, app_state.clone());
    *toolbar_slot.borrow_mut() = Some(toolbar.clone());

    let right_sidebar = RightSidebar::build(&window, &canvas, app_state.clone());
    *sidebar_slot.borrow_mut() = Some(right_sidebar.clone());

    let menubar = gtk4::PopoverMenuBar::from_model(Some(&build_menubar_model()));
    menubar.add_css_class("es-menubar");
    register_window_actions(app, &window, &canvas, &toolbar, &menubar, app_state.clone());

    let overlay = gtk4::Overlay::new();
    overlay.set_hexpand(true);
    overlay.set_vexpand(true);
    overlay.set_overflow(gtk4::Overflow::Hidden);
    overlay.set_child(Some(&canvas));
    overlay.add_overlay(&toolbar.root);
    overlay.add_overlay(&hud_label);

    let content_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    content_row.set_hexpand(true);
    content_row.set_vexpand(true);
    content_row.append(&overlay);
    content_row.append(&right_sidebar.revealer);

    let root_vbox = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    root_vbox.append(&menubar);
    root_vbox.append(&content_row);
    window.set_child(Some(&root_vbox));

    // Keyboard shortcuts (ignored while typing inside a text Entry/SpinButton)
    let key_ctrl = gtk4::EventControllerKey::new();
    {
        let state = app_state.clone();
        let canvas = canvas.clone();
        let toolbar = toolbar.clone();
        let window = window.clone();
        key_ctrl.connect_key_pressed(move |_, key, _keycode, mods| {
            let typing_in_entry = gtk4::prelude::GtkWindowExt::focus(&window)
                .map(|w| {
                    w.is::<gtk4::Entry>() || w.is::<gtk4::Text>() || w.is::<gtk4::SpinButton>()
                })
                .unwrap_or(false);
            if typing_in_entry {
                return glib::Propagation::Proceed;
            }

            let ctrl = mods.contains(gdk::ModifierType::CONTROL_MASK);
            let shift = mods.contains(gdk::ModifierType::SHIFT_MASK);

            if ctrl {
                match key {
                    gdk::Key::z | gdk::Key::Z if shift => {
                        if state.borrow_mut().redo() {
                            canvas.queue_draw();
                            canvas.notify_ui();
                        }
                        return glib::Propagation::Stop;
                    }
                    gdk::Key::z => {
                        if state.borrow_mut().undo() {
                            canvas.queue_draw();
                            canvas.notify_ui();
                        }
                        return glib::Propagation::Stop;
                    }
                    gdk::Key::y => {
                        if state.borrow_mut().redo() {
                            canvas.queue_draw();
                            canvas.notify_ui();
                        }
                        return glib::Propagation::Stop;
                    }
                    gdk::Key::v | gdk::Key::V => {
                        paste_image_from_clipboard(&canvas, state.clone());
                        return glib::Propagation::Stop;
                    }
                    _ => {}
                }
            } else {
                match key {
                    gdk::Key::p | gdk::Key::P => {
                        state.borrow_mut().set_canvas_tool(CanvasTool::Pen);
                        canvas.queue_draw();
                        canvas.notify_ui();
                        return glib::Propagation::Stop;
                    }
                    gdk::Key::b | gdk::Key::B => {
                        state.borrow_mut().set_canvas_tool(CanvasTool::Brush);
                        canvas.queue_draw();
                        canvas.notify_ui();
                        return glib::Propagation::Stop;
                    }
                    gdk::Key::c | gdk::Key::C => {
                        state.borrow_mut().set_canvas_tool(CanvasTool::Calligraphy);
                        canvas.queue_draw();
                        canvas.notify_ui();
                        return glib::Propagation::Stop;
                    }
                    gdk::Key::f | gdk::Key::F => {
                        state.borrow_mut().set_canvas_tool(CanvasTool::Fill);
                        canvas.queue_draw();
                        canvas.notify_ui();
                        return glib::Propagation::Stop;
                    }
                    gdk::Key::d | gdk::Key::D => {
                        state.borrow_mut().set_canvas_tool(CanvasTool::Darken);
                        canvas.queue_draw();
                        canvas.notify_ui();
                        return glib::Propagation::Stop;
                    }
                    gdk::Key::l | gdk::Key::L => {
                        state.borrow_mut().set_canvas_tool(CanvasTool::Brighten);
                        canvas.queue_draw();
                        canvas.notify_ui();
                        return glib::Propagation::Stop;
                    }
                    gdk::Key::e | gdk::Key::E => {
                        state.borrow_mut().set_canvas_tool(CanvasTool::Eraser);
                        canvas.queue_draw();
                        canvas.notify_ui();
                        return glib::Propagation::Stop;
                    }
                    gdk::Key::s | gdk::Key::S => {
                        state.borrow_mut().set_canvas_tool(CanvasTool::Select);
                        canvas.queue_draw();
                        canvas.notify_ui();
                        return glib::Propagation::Stop;
                    }
                    gdk::Key::h | gdk::Key::H => {
                        state.borrow_mut().set_canvas_tool(CanvasTool::Hand);
                        canvas.queue_draw();
                        canvas.notify_ui();
                        return glib::Propagation::Stop;
                    }
                    gdk::Key::a | gdk::Key::A => {
                        state.borrow_mut().set_canvas_tool(CanvasTool::Area);
                        canvas.queue_draw();
                        canvas.notify_ui();
                        return glib::Propagation::Stop;
                    }
                    gdk::Key::Delete | gdk::Key::BackSpace => {
                        if state.borrow_mut().delete_selected_elements() {
                            canvas.queue_draw();
                            canvas.notify_ui();
                            return glib::Propagation::Stop;
                        }
                    }
                    gdk::Key::Escape => {
                        let had_sel = !state.borrow().selected_elements.is_empty();
                        if had_sel {
                            state.borrow_mut().selected_elements.clear();
                            canvas.queue_draw();
                            canvas.notify_ui();
                            return glib::Propagation::Stop;
                        }
                        if window.is_fullscreen() {
                            window.unfullscreen();
                            return glib::Propagation::Stop;
                        }
                    }
                    gdk::Key::v | gdk::Key::V => {
                        let (open, tab) = {
                            let s = state.borrow();
                            (s.doc_settings.sidebar_open, s.doc_settings.sidebar_tab)
                        };
                        if open && tab == SidebarTab::Areas {
                            state.borrow_mut().set_sidebar_open(false);
                        } else {
                            state.borrow_mut().set_sidebar_tab(SidebarTab::Areas);
                        }
                        canvas.queue_draw();
                        canvas.notify_ui();
                        return glib::Propagation::Stop;
                    }
                    gdk::Key::t | gdk::Key::T => {
                        let (open, tab) = {
                            let s = state.borrow();
                            (s.doc_settings.sidebar_open, s.doc_settings.sidebar_tab)
                        };
                        if open && tab == SidebarTab::Timeline {
                            state.borrow_mut().set_sidebar_open(false);
                        } else {
                            state.borrow_mut().set_sidebar_tab(SidebarTab::Timeline);
                        }
                        canvas.queue_draw();
                        canvas.notify_ui();
                        return glib::Propagation::Stop;
                    }
                    gdk::Key::g | gdk::Key::G => {
                        let next = !state.borrow().doc_settings.grid_enabled;
                        state.borrow_mut().set_grid_enabled(next);
                        canvas.queue_draw();
                        canvas.notify_ui();
                        return glib::Propagation::Stop;
                    }
                    gdk::Key::_1 => select_slot(&state, &canvas, 0),
                    gdk::Key::_2 => select_slot(&state, &canvas, 1),
                    gdk::Key::_3 => select_slot(&state, &canvas, 2),
                    gdk::Key::_4 => select_slot(&state, &canvas, 3),
                    gdk::Key::_5 => select_slot(&state, &canvas, 4),
                    gdk::Key::_6 => select_slot(&state, &canvas, 5),
                    gdk::Key::bracketleft => {
                        let w = {
                            let st = state.borrow();
                            if st.canvas_tool == CanvasTool::Fill {
                                st.active_width() - 1.0
                            } else {
                                st.active_width() * 0.85
                            }
                        };
                        state.borrow_mut().set_active_width(w);
                        canvas.queue_draw();
                        canvas.notify_ui();
                        return glib::Propagation::Stop;
                    }
                    gdk::Key::bracketright => {
                        let w = {
                            let st = state.borrow();
                            if st.canvas_tool == CanvasTool::Fill {
                                st.active_width() + 1.0
                            } else {
                                st.active_width() * 1.18
                            }
                        };
                        state.borrow_mut().set_active_width(w);
                        canvas.queue_draw();
                        canvas.notify_ui();
                        return glib::Propagation::Stop;
                    }
                    gdk::Key::_0 => {
                        {
                            let mut st = state.borrow_mut();
                            st.ui.camera.reset_zoom();
                            st.save_ui_state();
                        }
                        canvas.queue_draw();
                        canvas.notify_ui();
                        return glib::Propagation::Stop;
                    }
                    gdk::Key::plus | gdk::Key::equal => {
                        let vw = canvas.width() as f64;
                        let vh = canvas.height() as f64;
                        {
                            let mut st = state.borrow_mut();
                            st.ui.camera.zoom_at(1.2, vw * 0.5, vh * 0.5, vw, vh);
                            st.save_ui_state();
                        }
                        canvas.queue_draw();
                        canvas.notify_ui();
                        return glib::Propagation::Stop;
                    }
                    gdk::Key::minus => {
                        let vw = canvas.width() as f64;
                        let vh = canvas.height() as f64;
                        {
                            let mut st = state.borrow_mut();
                            st.ui.camera.zoom_at(1.0 / 1.2, vw * 0.5, vh * 0.5, vw, vh);
                            st.save_ui_state();
                        }
                        canvas.queue_draw();
                        canvas.notify_ui();
                        return glib::Propagation::Stop;
                    }
                    gdk::Key::Tab => {
                        let vis = !toolbar.root.is_visible();
                        toolbar.root.set_visible(vis);
                        return glib::Propagation::Stop;
                    }
                    gdk::Key::F3 => {
                        let mut st = state.borrow_mut();
                        st.show_debug_hud = !st.show_debug_hud;
                        drop(st);
                        canvas.notify_ui();
                        return glib::Propagation::Stop;
                    }
                    _ => {}
                }
            }
            glib::Propagation::Proceed
        });
    }
    window.add_controller(key_ctrl);

    // Periodically flush autosave changes from the cached WAL working copy to
    // the target `.escr` file while idle, keeping the user's folder free of
    // `-wal` / `-shm` sidecar files.
    {
        let state = app_state.clone();
        let win_weak = window.downgrade();
        glib::timeout_add_local(std::time::Duration::from_millis(1200), move || {
            if win_weak.upgrade().is_none() {
                return glib::ControlFlow::Break;
            }
            if let Ok(st) = state.try_borrow()
                && st.store.needs_autosave_flush()
                && !st.is_actively_interacting()
            {
                let _ = st.store.flush_if_autosave();
            }
            glib::ControlFlow::Continue
        });
    }

    // On clean exit: only flush to disk if Autosave is enabled (if Autosave is
    // OFF, unsaved edits remain solely in the discarded cached working copy!).
    {
        let state = app_state.clone();
        window.connect_close_request(move |_| {
            let st = state.borrow();
            st.store.remember_as_last_opened();
            if st.store.autosave() {
                st.save_ui_state();
                let _ = st.store.checkpoint_wal();
            }
            glib::Propagation::Proceed
        });
    }

    window.connect_realize(|win| {
        apply_window_icon_buffers(win);
    });
    window.connect_map(|win| {
        apply_window_icon_buffers(win);
    });

    window.present();
    canvas.grab_focus();
}

fn build_menubar_model() -> gio::Menu {
    let root = gio::Menu::new();

    // File menu
    let file_menu = gio::Menu::new();
    let file_doc = gio::Menu::new();
    file_doc.append(Some("New .escr"), Some("win.file-new"));
    file_doc.append(Some("Open .escr…"), Some("win.file-open"));
    file_doc.append(Some("Save"), Some("win.file-save"));
    file_doc.append(Some("Save As…"), Some("win.file-save-as"));
    file_doc.append(Some("Autosave"), Some("win.file-autosave"));
    file_menu.append_section(None, &file_doc);

    let file_io = gio::Menu::new();
    file_io.append(Some("Import Image / SVG…"), Some("win.file-import"));
    file_io.append(Some("Export Full Canvas to SVG…"), Some("win.file-export-all"));
    file_io.append(Some("Export Current View to SVG…"), Some("win.file-export-view"));
    file_menu.append_section(None, &file_io);

    let file_quit = gio::Menu::new();
    file_quit.append(Some("Quit"), Some("win.file-quit"));
    file_menu.append_section(None, &file_quit);
    root.append_submenu(Some("_File"), &file_menu);

    // Edit menu
    let edit_menu = gio::Menu::new();
    edit_menu.append(Some("Undo"), Some("win.edit-undo"));
    edit_menu.append(Some("Redo"), Some("win.edit-redo"));
    edit_menu.append(Some("Paste Image (Ctrl+V)"), Some("win.edit-paste"));
    edit_menu.append(Some("Delete Selected"), Some("win.edit-delete"));
    root.append_submenu(Some("_Edit"), &edit_menu);

    // Document menu
    let doc_menu = gio::Menu::new();
    doc_menu.append(Some("Document Settings…"), Some("win.doc-settings"));
    doc_menu.append(Some("Color Palette Editor…"), Some("win.doc-palette"));
    doc_menu.append(Some("Clear Canvas"), Some("win.doc-clear"));
    root.append_submenu(Some("_Document"), &doc_menu);

    // View menu
    let view_menu = gio::Menu::new();
    let view_panels = gio::Menu::new();
    view_panels.append(Some("Export Areas Sidebar (V)"), Some("win.view-areas"));
    view_panels.append(Some("Timeline Explorer (T)"), Some("win.view-timeline"));
    view_panels.append(Some("Toggle Grid (G)"), Some("win.view-grid"));
    view_panels.append(Some("Toggle Floating Toolbar (Tab)"), Some("win.view-toolbar"));
    view_panels.append(Some("Fullscreen"), Some("win.view-fullscreen"));
    view_panels.append(Some("Toggle Debug HUD (F3)"), Some("win.view-hud"));
    view_menu.append_section(None, &view_panels);

    let view_zoom = gio::Menu::new();
    view_zoom.append(Some("Zoom In"), Some("win.view-zoom-in"));
    view_zoom.append(Some("Zoom Out"), Some("win.view-zoom-out"));
    view_zoom.append(Some("Reset Zoom (100%)"), Some("win.view-zoom-reset"));
    view_menu.append_section(None, &view_zoom);
    root.append_submenu(Some("_View"), &view_menu);

    root
}

fn register_window_actions(
    app: &gtk4::Application,
    window: &gtk4::ApplicationWindow,
    canvas: &CanvasWidget,
    toolbar: &Rc<ToolbarHandles>,
    menubar: &gtk4::PopoverMenuBar,
    state: Rc<RefCell<AppState>>,
) {
    app.set_accels_for_action("win.file-new", &["<Primary>n"]);
    app.set_accels_for_action("win.file-open", &["<Primary>o"]);
    app.set_accels_for_action("win.file-save", &["<Primary>s"]);
    app.set_accels_for_action("win.file-save-as", &["<Primary><Shift>s"]);
    app.set_accels_for_action("win.file-import", &["<Primary>i"]);
    app.set_accels_for_action("win.file-export-all", &["<Primary>e"]);
    app.set_accels_for_action("win.file-quit", &["<Primary>q"]);
    app.set_accels_for_action("win.doc-settings", &["<Primary>comma"]);
    app.set_accels_for_action("win.view-fullscreen", &["F11"]);

    // Stateful File -> Autosave toggle
    let initial_autosave = state.borrow().store.autosave();
    let autosave_action =
        gio::SimpleAction::new_stateful("file-autosave", None, &initial_autosave.to_variant());
    {
        let state = state.clone();
        let canvas = canvas.clone();
        autosave_action.connect_activate(move |action, _| {
            let current = action
                .state()
                .and_then(|v| v.get::<bool>())
                .unwrap_or(true);
            let next = !current;
            let res = state.borrow_mut().set_autosave(next);
            match res {
                Ok(()) => action.set_state(&next.to_variant()),
                Err(err) => {
                    state.borrow_mut().status_message = Some(format!("Autosave toggle error: {err}"));
                }
            }
            canvas.notify_ui();
        });
    }
    window.add_action(&autosave_action);

    add_action(window, "file-new", {
        let state = state.clone();
        let canvas = canvas.clone();
        move || {
            {
                let mut st = state.borrow_mut();
                if let Err(err) = st.new_document() {
                    st.status_message = Some(format!("New failed: {err}"));
                }
            }
            canvas.queue_draw();
            canvas.notify_ui();
        }
    });

    add_action(window, "file-open", {
        let window = window.clone();
        let canvas = canvas.clone();
        let state = state.clone();
        move || open_document_dialog(&window, &canvas, state.clone())
    });

    add_action(window, "file-save", {
        let window = window.clone();
        let canvas = canvas.clone();
        let state = state.clone();
        move || trigger_save_document(&window, &canvas, state.clone())
    });

    add_action(window, "file-save-as", {
        let window = window.clone();
        let canvas = canvas.clone();
        let state = state.clone();
        move || save_as_document_dialog(&window, &canvas, state.clone())
    });

    add_action(window, "file-import", {
        let window = window.clone();
        let canvas = canvas.clone();
        let state = state.clone();
        move || open_import_dialog(&window, &canvas, state.clone())
    });

    add_action(window, "file-export-all", {
        let window = window.clone();
        let canvas = canvas.clone();
        let state = state.clone();
        move || open_export_svg_dialog(&window, &canvas, state.clone(), None, "drawing.svg")
    });

    add_action(window, "file-export-view", {
        let window = window.clone();
        let canvas = canvas.clone();
        let state = state.clone();
        move || {
            let vw = canvas.width() as f64;
            let vh = canvas.height() as f64;
            let vb = state.borrow().camera().visible_world_bounds(vw, vh, 0.0);
            open_export_svg_dialog(&window, &canvas, state.clone(), Some(vb), "viewport.svg");
        }
    });

    add_action(window, "file-quit", {
        let window = window.clone();
        move || window.close()
    });

    add_action(window, "edit-undo", {
        let state = state.clone();
        let canvas = canvas.clone();
        move || {
            if state.borrow_mut().undo() {
                canvas.queue_draw();
                canvas.notify_ui();
            }
        }
    });

    add_action(window, "edit-redo", {
        let state = state.clone();
        let canvas = canvas.clone();
        move || {
            if state.borrow_mut().redo() {
                canvas.queue_draw();
                canvas.notify_ui();
            }
        }
    });

    add_action(window, "edit-paste", {
        let canvas = canvas.clone();
        let state = state.clone();
        move || paste_image_from_clipboard(&canvas, state.clone())
    });

    add_action(window, "edit-delete", {
        let state = state.clone();
        let canvas = canvas.clone();
        move || {
            if state.borrow_mut().delete_selected_elements() {
                canvas.queue_draw();
                canvas.notify_ui();
            }
        }
    });

    add_action(window, "doc-settings", {
        let window = window.clone();
        let canvas = canvas.clone();
        let state = state.clone();
        move || open_doc_settings_dialog(&window, &canvas, state.clone())
    });

    add_action(window, "doc-palette", {
        let window = window.clone();
        let canvas = canvas.clone();
        let state = state.clone();
        move || open_palette_editor_dialog(&window, &canvas, state.clone())
    });

    add_action(window, "doc-clear", {
        let state = state.clone();
        let canvas = canvas.clone();
        move || {
            if state.borrow_mut().clear_canvas() {
                canvas.queue_draw();
                canvas.notify_ui();
            }
        }
    });

    add_action(window, "view-areas", {
        let state = state.clone();
        let canvas = canvas.clone();
        move || {
            let (open, tab) = {
                let s = state.borrow();
                (s.doc_settings.sidebar_open, s.doc_settings.sidebar_tab)
            };
            if open && tab == SidebarTab::Areas {
                state.borrow_mut().set_sidebar_open(false);
            } else {
                state.borrow_mut().set_sidebar_tab(SidebarTab::Areas);
            }
            canvas.queue_draw();
            canvas.notify_ui();
        }
    });

    add_action(window, "view-timeline", {
        let state = state.clone();
        let canvas = canvas.clone();
        move || {
            let (open, tab) = {
                let s = state.borrow();
                (s.doc_settings.sidebar_open, s.doc_settings.sidebar_tab)
            };
            if open && tab == SidebarTab::Timeline {
                state.borrow_mut().set_sidebar_open(false);
            } else {
                state.borrow_mut().set_sidebar_tab(SidebarTab::Timeline);
            }
            canvas.queue_draw();
            canvas.notify_ui();
        }
    });

    add_action(window, "view-grid", {
        let state = state.clone();
        let canvas = canvas.clone();
        move || {
            let next = !state.borrow().doc_settings.grid_enabled;
            state.borrow_mut().set_grid_enabled(next);
            canvas.queue_draw();
            canvas.notify_ui();
        }
    });

    add_action(window, "view-toolbar", {
        let toolbar = toolbar.clone();
        move || {
            let vis = !toolbar.root.is_visible();
            toolbar.root.set_visible(vis);
        }
    });

    // Stateful View -> Fullscreen toggle (F11 / Esc), synced with compositor state.
    let fullscreen_action =
        gio::SimpleAction::new_stateful("view-fullscreen", None, &false.to_variant());
    {
        let window = window.clone();
        fullscreen_action.connect_activate(move |_, _| {
            if window.is_fullscreen() {
                window.unfullscreen();
            } else {
                window.fullscreen();
            }
        });
    }
    window.add_action(&fullscreen_action);
    {
        let menubar = menubar.clone();
        let state = state.clone();
        let canvas = canvas.clone();
        let action = fullscreen_action.clone();
        window.connect_fullscreened_notify(move |win| {
            let is_fs = win.is_fullscreen();
            action.set_state(&is_fs.to_variant());
            menubar.set_visible(!is_fs);
            if is_fs {
                state
                    .borrow_mut()
                    .set_status("Fullscreen (F11 or Esc to exit)");
                canvas.notify_ui();
            }
        });
    }

    add_action(window, "view-hud", {
        let state = state.clone();
        let canvas = canvas.clone();
        move || {
            let mut st = state.borrow_mut();
            st.show_debug_hud = !st.show_debug_hud;
            drop(st);
            canvas.notify_ui();
        }
    });

    add_action(window, "view-zoom-in", {
        let state = state.clone();
        let canvas = canvas.clone();
        move || {
            let vw = canvas.width() as f64;
            let vh = canvas.height() as f64;
            {
                let mut st = state.borrow_mut();
                st.ui.camera.zoom_at(1.2, vw * 0.5, vh * 0.5, vw, vh);
                st.save_ui_state();
            }
            canvas.queue_draw();
            canvas.notify_ui();
        }
    });

    add_action(window, "view-zoom-out", {
        let state = state.clone();
        let canvas = canvas.clone();
        move || {
            let vw = canvas.width() as f64;
            let vh = canvas.height() as f64;
            {
                let mut st = state.borrow_mut();
                st.ui.camera.zoom_at(1.0 / 1.2, vw * 0.5, vh * 0.5, vw, vh);
                st.save_ui_state();
            }
            canvas.queue_draw();
            canvas.notify_ui();
        }
    });

    add_action(window, "view-zoom-reset", {
        let state = state.clone();
        let canvas = canvas.clone();
        move || {
            {
                let mut st = state.borrow_mut();
                st.ui.camera.reset_zoom();
                st.save_ui_state();
            }
            canvas.queue_draw();
            canvas.notify_ui();
        }
    });
}

fn add_action(window: &gtk4::ApplicationWindow, name: &str, handler: impl Fn() + 'static) {
    let action = gio::SimpleAction::new(name, None);
    action.connect_activate(move |_, _| handler());
    window.add_action(&action);
}

fn select_slot(state: &Rc<RefCell<AppState>>, canvas: &CanvasWidget, slot: usize) {
    state.borrow_mut().select_palette_slot(slot);
    canvas.queue_draw();
    canvas.notify_ui();
}

/// Ensures the bundled SVG app icon is discoverable by GTK4's `IconTheme`
/// (even when running directly from `cargo run` without a system install) so
/// Wayland (`xdg_toplevel_icon_v1`) and X11 window decorations display it.
fn register_app_icon(display: &gdk::Display) {
    let icons_root = es_store::app_data_dir().join("icons");
    let hicolor_apps = icons_root.join("hicolor/scalable/apps");
    let _ = std::fs::create_dir_all(&hicolor_apps);

    for dest in [
        hicolor_apps.join(format!("{APP_ID}.svg")),
        icons_root.join(format!("{APP_ID}.svg")),
    ] {
        let needs_write = std::fs::read(&dest)
            .map(|existing| existing != APP_ICON_SVG)
            .unwrap_or(true);
        if needs_write {
            let _ = std::fs::write(&dest, APP_ICON_SVG);
        }
    }

    let theme = gtk4::IconTheme::for_display(display);
    theme.add_search_path(&icons_root);
}

/// Pushes crisp rasterized icon buffers (32px, 64px, 128px) directly to the
/// Wayland (`xdg_toplevel_icon_v1`) / X11 toplevel surface so the window icon
/// appears immediately even when running uninstalled via `cargo run`.
fn apply_window_icon_buffers(window: &gtk4::ApplicationWindow) {
    let Some(surface) = window.surface() else {
        return;
    };
    let Ok(toplevel) = surface.downcast::<gdk::Toplevel>() else {
        return;
    };
    let mut textures: Vec<gdk::Texture> = Vec::new();
    for size in [32u32, 64, 128] {
        if let Ok(rgba) = es_io::rasterize_svg_rgba(APP_ICON_SVG, size, size) {
            let format = if rgba.premultiplied {
                gdk::MemoryFormat::R8g8b8a8Premultiplied
            } else {
                gdk::MemoryFormat::R8g8b8a8
            };
            let bytes = glib::Bytes::from_owned(rgba.bytes);
            let tex = gdk::MemoryTexture::new(
                rgba.width as i32,
                rgba.height as i32,
                format,
                &bytes,
                (rgba.width * 4) as usize,
            );
            textures.push(tex.upcast());
        }
    }
    if !textures.is_empty() {
        toplevel.set_icon_list(&textures);
    }
}
