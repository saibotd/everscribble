// SPDX-License-Identifier: ISC

use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;

use es_core::{CanvasTool, SidebarTab};
use gtk4::prelude::*;

use crate::canvas::CanvasWidget;
use crate::dialogs::{open_area_edit_dialog, open_export_area_svg_dialog};
use crate::icons::themed_image;
use crate::state::AppState;

/// Collapsible right-hand sidebar with two tabs: **Areas** and **Timeline**.
/// Area frames render on canvas ONLY when this sidebar is open AND on the `Areas` tab.
pub struct RightSidebar {
    pub revealer: gtk4::Revealer,
    stack: gtk4::Stack,
    areas_tab_btn: gtk4::ToggleButton,
    timeline_tab_btn: gtk4::ToggleButton,

    // Areas tab widgets
    areas_list_box: gtk4::Box,
    export_all_btn: gtk4::Button,

    // Timeline tab widgets
    timeline_status_label: gtk4::Label,
    timeline_scale: gtk4::Scale,
    timeline_list_box: gtk4::Box,
    timeline_op_ids: RefCell<Vec<i64>>,

    window: gtk4::ApplicationWindow,
    canvas: CanvasWidget,
    state: Rc<RefCell<AppState>>,
    syncing: Rc<RefCell<bool>>,
    last_areas_key: RefCell<String>,
    last_timeline_key: RefCell<String>,
}

impl RightSidebar {
    pub fn build(
        window: &gtk4::ApplicationWindow,
        canvas: &CanvasWidget,
        state: Rc<RefCell<AppState>>,
    ) -> Rc<Self> {
        let initial_open = state.borrow().doc_settings.sidebar_open;
        let revealer = gtk4::Revealer::builder()
            .transition_type(gtk4::RevealerTransitionType::SlideLeft)
            .transition_duration(150)
            .reveal_child(initial_open)
            .hexpand(false)
            .hexpand_set(true)
            .vexpand(true)
            .build();

        let panel = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
        panel.add_css_class("es-sidebar");
        panel.set_size_request(272, -1);
        panel.set_hexpand(false);
        panel.set_hexpand_set(true);
        panel.set_vexpand(true);

        let syncing = Rc::new(RefCell::new(false));

        // Top tab bar: [ Areas | Timeline ]  [ Fold ]
        let tab_bar = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);

        let areas_tab_btn = gtk4::ToggleButton::with_label("Areas");
        areas_tab_btn.add_css_class("es-compact-btn");
        areas_tab_btn.set_hexpand(true);
        areas_tab_btn.set_tooltip_text(Some("Named export areas (V)"));

        let timeline_tab_btn = gtk4::ToggleButton::with_label("Timeline");
        timeline_tab_btn.add_css_class("es-compact-btn");
        timeline_tab_btn.set_hexpand(true);
        timeline_tab_btn.set_group(Some(&areas_tab_btn));
        timeline_tab_btn.set_tooltip_text(Some("Editing history timeline (T)"));

        let fold_btn = gtk4::Button::new();
        fold_btn.set_child(Some(&themed_image(
            &["go-next-symbolic", "window-close-symbolic", "go-next"],
            14,
        )));
        fold_btn.add_css_class("es-compact-btn");
        fold_btn.set_tooltip_text(Some("Fold sidebar (hides area overlays)"));

        tab_bar.append(&areas_tab_btn);
        tab_bar.append(&timeline_tab_btn);
        tab_bar.append(&fold_btn);
        panel.append(&tab_bar);

        panel.append(&gtk4::Separator::new(gtk4::Orientation::Horizontal));

        // Stack holding Areas page and Timeline page
        let stack = gtk4::Stack::new();
        stack.set_transition_type(gtk4::StackTransitionType::Crossfade);
        stack.set_transition_duration(100);
        stack.set_vexpand(true);
        stack.set_hexpand(false);

        // --- Page 1: Areas ---
        let areas_page = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
        let areas_top = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let areas_hint = gtk4::Label::new(Some("Visible on canvas only on this tab."));
        areas_hint.set_halign(gtk4::Align::Start);
        areas_hint.set_hexpand(true);
        areas_hint.set_wrap(true);
        areas_hint.set_width_chars(16);
        areas_hint.set_max_width_chars(20);
        areas_hint.set_xalign(0.0);
        areas_hint.add_css_class("es-popover-hint");

        let draw_area_btn = gtk4::Button::new();
        let draw_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
        draw_box.append(&themed_image(&["list-add-symbolic", "list-add"], 14));
        draw_box.append(&gtk4::Label::new(Some("Draw")));
        draw_area_btn.set_child(Some(&draw_box));
        draw_area_btn.add_css_class("es-compact-btn");
        draw_area_btn.set_tooltip_text(Some("Activate Area tool (A) to drag a new region"));

        areas_top.append(&areas_hint);
        areas_top.append(&draw_area_btn);
        areas_page.append(&areas_top);

        let areas_list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
        let areas_scroller = gtk4::ScrolledWindow::builder()
            .vexpand(true)
            .hexpand(false)
            .propagate_natural_width(false)
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .child(&areas_list_box)
            .build();
        areas_page.append(&areas_scroller);

        let export_all_btn = gtk4::Button::with_label("Re-export All Linked SVGs");
        export_all_btn.add_css_class("es-compact-btn");
        export_all_btn.set_tooltip_text(Some(
            "Re-export every area that already remembers an SVG path",
        ));
        areas_page.append(&export_all_btn);
        stack.add_named(&areas_page, Some("areas"));

        // --- Page 2: Timeline Explorer ---
        let timeline_page = gtk4::Box::new(gtk4::Orientation::Vertical, 8);

        let tl_header = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
        let timeline_status_label = gtk4::Label::new(Some("Step 0 / 0"));
        timeline_status_label.set_halign(gtk4::Align::Start);
        timeline_status_label.set_hexpand(true);
        timeline_status_label.add_css_class("es-dialog-heading");

        let tl_undo_btn = gtk4::Button::new();
        tl_undo_btn.set_child(Some(&themed_image(&["edit-undo-symbolic", "edit-undo"], 14)));
        tl_undo_btn.add_css_class("es-compact-btn");
        tl_undo_btn.set_tooltip_text(Some("Step backward (Ctrl+Z)"));

        let tl_redo_btn = gtk4::Button::new();
        tl_redo_btn.set_child(Some(&themed_image(&["edit-redo-symbolic", "edit-redo"], 14)));
        tl_redo_btn.add_css_class("es-compact-btn");
        tl_redo_btn.set_tooltip_text(Some("Step forward (Ctrl+Shift+Z)"));

        tl_header.append(&timeline_status_label);
        tl_header.append(&tl_undo_btn);
        tl_header.append(&tl_redo_btn);
        timeline_page.append(&tl_header);

        let timeline_scale = gtk4::Scale::with_range(gtk4::Orientation::Horizontal, 0.0, 1.0, 1.0);
        timeline_scale.set_draw_value(false);
        timeline_scale.set_tooltip_text(Some("Scrub through editing history"));
        timeline_page.append(&timeline_scale);

        let timeline_list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 3);
        let timeline_scroller = gtk4::ScrolledWindow::builder()
            .vexpand(true)
            .hexpand(false)
            .propagate_natural_width(false)
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .child(&timeline_list_box)
            .build();
        timeline_page.append(&timeline_scroller);

        stack.add_named(&timeline_page, Some("timeline"));
        panel.append(&stack);

        revealer.set_child(Some(&panel));

        let sidebar = Rc::new(Self {
            revealer,
            stack,
            areas_tab_btn,
            timeline_tab_btn,
            areas_list_box,
            export_all_btn,
            timeline_status_label,
            timeline_scale,
            timeline_list_box,
            timeline_op_ids: RefCell::new(vec![0]),
            window: window.clone(),
            canvas: canvas.clone(),
            state: state.clone(),
            syncing,
            last_areas_key: RefCell::new(String::new()),
            last_timeline_key: RefCell::new(String::new()),
        });

        // Wire tab switches
        {
            let state = state.clone();
            let canvas = canvas.clone();
            let sb = sidebar.clone();
            sidebar.areas_tab_btn.connect_toggled(move |b| {
                if *sb.syncing.borrow() || !b.is_active() {
                    return;
                }
                state.borrow_mut().set_sidebar_tab(SidebarTab::Areas);
                canvas.queue_draw();
                canvas.notify_ui();
            });
        }
        {
            let state = state.clone();
            let canvas = canvas.clone();
            let sb = sidebar.clone();
            sidebar.timeline_tab_btn.connect_toggled(move |b| {
                if *sb.syncing.borrow() || !b.is_active() {
                    return;
                }
                state.borrow_mut().set_sidebar_tab(SidebarTab::Timeline);
                canvas.queue_draw();
                canvas.notify_ui();
            });
        }
        {
            let state = state.clone();
            let canvas = canvas.clone();
            fold_btn.connect_clicked(move |_| {
                state.borrow_mut().set_sidebar_open(false);
                canvas.queue_draw();
                canvas.notify_ui();
            });
        }

        // Wire Areas header buttons
        {
            let state = state.clone();
            let canvas = canvas.clone();
            draw_area_btn.connect_clicked(move |_| {
                state.borrow_mut().set_canvas_tool(CanvasTool::Area);
                canvas.queue_draw();
                canvas.notify_ui();
            });
        }
        {
            let state = state.clone();
            let canvas = canvas.clone();
            sidebar.export_all_btn.connect_clicked(move |_| {
                let ids: Vec<_> = state
                    .borrow()
                    .areas
                    .iter()
                    .filter(|a| a.last_export_path.is_some())
                    .map(|a| a.id)
                    .collect();
                let mut exported = 0usize;
                let mut last_err: Option<String> = None;
                for id in ids {
                    let res = state.borrow_mut().quick_export_area(id);
                    match res {
                        Ok(true) => exported += 1,
                        Ok(false) => {}
                        Err(e) => last_err = Some(e),
                    }
                }
                {
                    let mut st = state.borrow_mut();
                    st.status_message = match last_err {
                        Some(err) => Some(format!("Exported {exported}, error: {err}")),
                        None => Some(format!("Re-exported {exported} area SVG(s)")),
                    };
                }
                canvas.notify_ui();
            });
        }

        // Wire Timeline undo/redo & scrubber
        {
            let state = state.clone();
            let canvas = canvas.clone();
            tl_undo_btn.connect_clicked(move |_| {
                if state.borrow_mut().undo() {
                    canvas.queue_draw();
                    canvas.notify_ui();
                }
            });
        }
        {
            let state = state.clone();
            let canvas = canvas.clone();
            tl_redo_btn.connect_clicked(move |_| {
                if state.borrow_mut().redo() {
                    canvas.queue_draw();
                    canvas.notify_ui();
                }
            });
        }
        {
            let state = state.clone();
            let canvas = canvas.clone();
            let sb = sidebar.clone();
            sidebar.timeline_scale.connect_value_changed(move |scale| {
                if *sb.syncing.borrow() {
                    return;
                }
                let idx = scale.value().round() as usize;
                let target_op = sb.timeline_op_ids.borrow().get(idx).copied();
                if let Some(op_id) = target_op
                    && state.borrow_mut().jump_to_op(op_id)
                {
                    canvas.queue_draw();
                    canvas.notify_ui();
                }
            });
        }

        sidebar.sync_from_state(&state.borrow());
        sidebar
    }

    pub fn sync_from_state(self: &Rc<Self>, state: &AppState) {
        *self.syncing.borrow_mut() = true;

        let open = state.doc_settings.sidebar_open;
        if self.revealer.reveals_child() != open {
            self.revealer.set_reveal_child(open);
        }

        if !open {
            *self.syncing.borrow_mut() = false;
            return;
        }

        match state.doc_settings.sidebar_tab {
            SidebarTab::Areas => {
                if !self.areas_tab_btn.is_active() {
                    self.areas_tab_btn.set_active(true);
                }
                if self.stack.visible_child_name().as_deref() != Some("areas") {
                    self.stack.set_visible_child_name("areas");
                }
                // Rebuild Areas list only when area metadata changes.
                let mut areas_key = String::new();
                for a in &state.areas {
                    areas_key.push_str(&format!(
                        "{}:{}:{}:{}:{:?};",
                        a.id.0, a.name, a.visible, a.include_partial, a.last_export_path
                    ));
                }
                if *self.last_areas_key.borrow() != areas_key {
                    *self.last_areas_key.borrow_mut() = areas_key;
                    self.rebuild_areas_list(state);
                }
            }
            SidebarTab::Timeline => {
                if !self.timeline_tab_btn.is_active() {
                    self.timeline_tab_btn.set_active(true);
                }
                if self.stack.visible_child_name().as_deref() != Some("timeline") {
                    self.stack.set_visible_child_name("timeline");
                }
                // Rebuild Timeline list only when visible and history actually changed.
                let (cursor, entries) = state.list_timeline();
                let tl_key = format!(
                    "{}:{}:{}",
                    cursor,
                    entries.len(),
                    entries.last().map(|e| e.op_id).unwrap_or(0)
                );
                if *self.last_timeline_key.borrow() != tl_key {
                    *self.last_timeline_key.borrow_mut() = tl_key;
                    self.rebuild_timeline(cursor, &entries);
                }
            }
        }

        *self.syncing.borrow_mut() = false;
    }

    fn rebuild_areas_list(self: &Rc<Self>, state: &AppState) {
        while let Some(child) = self.areas_list_box.first_child() {
            self.areas_list_box.remove(&child);
        }

        let linked_count = state
            .areas
            .iter()
            .filter(|a| a.last_export_path.is_some())
            .count();
        self.export_all_btn.set_visible(linked_count > 0);

        if state.areas.is_empty() {
            let empty = gtk4::Label::new(Some(
                "No areas yet.\nClick \"Draw\" (or press A) and drag on the canvas.",
            ));
            empty.set_wrap(true);
            empty.set_width_chars(24);
            empty.set_max_width_chars(26);
            empty.set_xalign(0.0);
            empty.add_css_class("es-popover-hint");
            self.areas_list_box.append(&empty);
            return;
        }

        for area in &state.areas {
            let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
            row.add_css_class("es-area-card");

            let area_id = area.id;
            let has_saved_path = area.last_export_path.is_some();

            // Minimal clickable area title -> focuses (centers & zooms) this area.
            let name_btn = gtk4::Button::new();
            name_btn.add_css_class("flat");
            name_btn.add_css_class("es-compact-btn");
            name_btn.set_hexpand(true);
            name_btn.set_focus_on_click(false);

            let name_lbl = gtk4::Label::new(Some(&area.name));
            name_lbl.set_halign(gtk4::Align::Start);
            name_lbl.set_hexpand(true);
            name_lbl.set_ellipsize(gtk4::pango::EllipsizeMode::End);
            name_btn.set_child(Some(&name_lbl));

            let tip = match area.last_export_path.as_deref() {
                Some(p) => {
                    let short = Path::new(p)
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or(p);
                    format!("Click to focus area · Linked to {short}")
                }
                None => "Click to focus area".to_string(),
            };
            name_btn.set_tooltip_text(Some(&tip));
            {
                let state_rc = self.state.clone();
                let canvas = self.canvas.clone();
                name_btn.connect_clicked(move |_| {
                    let target = state_rc.borrow_mut().area_focus_target(area_id);
                    if let Some((tx, ty)) = target {
                        canvas.animate_pan_to(tx, ty);
                    }
                    canvas.notify_ui();
                    canvas.grab_focus();
                });
            }

            let settings_btn = gtk4::Button::new();
            settings_btn.set_child(Some(&themed_image(
                &[
                    "emblem-system-symbolic",
                    "preferences-system-symbolic",
                    "preferences-other-symbolic",
                    "document-edit-symbolic",
                ],
                14,
            )));
            settings_btn.add_css_class("flat");
            settings_btn.add_css_class("es-compact-btn");
            settings_btn.set_focus_on_click(false);
            settings_btn.set_tooltip_text(Some("Edit area settings"));
            {
                let state_rc = self.state.clone();
                let window = self.window.clone();
                let canvas = self.canvas.clone();
                settings_btn.connect_clicked(move |_| {
                    open_area_edit_dialog(&window, &canvas, state_rc.clone(), area_id);
                });
            }

            let export_btn = gtk4::Button::new();
            export_btn.set_child(Some(&themed_image(
                &[
                    "document-save-symbolic",
                    "document-send-symbolic",
                    "document-export",
                ],
                14,
            )));
            export_btn.add_css_class("flat");
            export_btn.add_css_class("es-compact-btn");
            export_btn.set_focus_on_click(false);
            export_btn.set_tooltip_text(Some(if has_saved_path {
                "Re-export directly to remembered SVG file"
            } else {
                "Export area to SVG…"
            }));
            {
                let state_rc = self.state.clone();
                let window = self.window.clone();
                let canvas = self.canvas.clone();
                export_btn.connect_clicked(move |_| {
                    let quick_res = state_rc.borrow_mut().quick_export_area(area_id);
                    match quick_res {
                        Ok(true) => canvas.notify_ui(),
                        Ok(false) => open_export_area_svg_dialog(
                            &window,
                            &canvas,
                            state_rc.clone(),
                            area_id,
                        ),
                        Err(err) => {
                            state_rc.borrow_mut().status_message =
                                Some(format!("Export error: {err}"));
                            canvas.notify_ui();
                        }
                    }
                    canvas.grab_focus();
                });
            }

            row.append(&name_btn);
            row.append(&settings_btn);
            row.append(&export_btn);
            self.areas_list_box.append(&row);
        }
    }

    fn rebuild_timeline(
        self: &Rc<Self>,
        cursor: i64,
        entries: &[es_store::TimelineEntry],
    ) {
        while let Some(child) = self.timeline_list_box.first_child() {
            self.timeline_list_box.remove(&child);
        }

        let mut op_ids = Vec::with_capacity(entries.len() + 1);
        op_ids.push(0);
        let mut current_idx = 0usize;
        for (i, e) in entries.iter().enumerate() {
            op_ids.push(e.op_id);
            if e.op_id == cursor {
                current_idx = i + 1;
            }
        }
        *self.timeline_op_ids.borrow_mut() = op_ids;

        self.timeline_status_label
            .set_text(&format!("Step {} / {}", current_idx, entries.len()));

        let max_val = entries.len().max(1) as f64;
        self.timeline_scale.set_range(0.0, max_val);
        self.timeline_scale.set_sensitive(!entries.is_empty());
        self.timeline_scale.set_value(current_idx as f64);

        // Render newest at top so recent actions are immediately visible without scrolling.
        for (idx, entry) in entries.iter().enumerate().rev() {
            let op_id = entry.op_id;
            let btn = gtk4::Button::new();
            btn.add_css_class("es-timeline-row");
            if entry.is_current {
                btn.add_css_class("es-timeline-current");
            } else if entry.is_future {
                btn.add_css_class("es-timeline-future");
            }

            let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
            let num = gtk4::Label::new(Some(&format!("{}.", idx + 1)));
            num.set_width_chars(3);
            num.set_xalign(1.0);
            num.add_css_class("es-popover-hint");

            let lbl = gtk4::Label::new(Some(&entry.label));
            lbl.set_hexpand(true);
            lbl.set_xalign(0.0);
            lbl.set_ellipsize(gtk4::pango::EllipsizeMode::End);

            let time_lbl = gtk4::Label::new(Some(&format_time_short(entry.created_at_ms)));
            time_lbl.add_css_class("es-popover-hint");

            row.append(&num);
            row.append(&lbl);
            row.append(&time_lbl);
            btn.set_child(Some(&row));

            let state_rc = self.state.clone();
            let canvas = self.canvas.clone();
            btn.connect_clicked(move |_| {
                if state_rc.borrow_mut().jump_to_op(op_id) {
                    canvas.queue_draw();
                    canvas.notify_ui();
                }
            });

            self.timeline_list_box.append(&btn);
        }

        // Initial blank canvas entry at bottom.
        let start_btn = gtk4::Button::new();
        start_btn.add_css_class("es-timeline-row");
        if cursor == 0 {
            start_btn.add_css_class("es-timeline-current");
        }
        let pruned_earlier = entries.first().map(|e| e.op_id > 1).unwrap_or(false);
        let start_text = if pruned_earlier {
            "0. Earliest kept state"
        } else {
            "0. Initial empty canvas"
        };
        let start_lbl = gtk4::Label::new(Some(start_text));
        start_lbl.set_xalign(0.0);
        start_btn.set_child(Some(&start_lbl));
        {
            let state_rc = self.state.clone();
            let canvas = self.canvas.clone();
            start_btn.connect_clicked(move |_| {
                if state_rc.borrow_mut().jump_to_op(0) {
                    canvas.queue_draw();
                    canvas.notify_ui();
                }
            });
        }
        self.timeline_list_box.append(&start_btn);
    }
}

fn format_time_short(epoch_ms: i64) -> String {
    let total_secs = (epoch_ms / 1000).rem_euclid(86_400);
    let h = total_secs / 3600;
    let m = (total_secs % 3600) / 60;
    let s = total_secs % 60;
    format!("{h:02}:{m:02}:{s:02}")
}
