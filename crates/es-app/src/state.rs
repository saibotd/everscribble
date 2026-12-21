// SPDX-License-Identifier: ISC

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::time::Instant;

use es_core::{
    Aabb, AreaId, AssetKind, AssetPlacement, BackgroundStyle, Camera, CanvasArea, CanvasTool,
    Color, DocumentSettings, ERASER_MAX_WIDTH, ERASER_MIN_WIDTH, ERASER_SIZE_PRESETS, Element,
    ElementId, FILL_GAP_CLOSE_PRESETS, FILL_MAX_GAP_CLOSE, FILL_MIN_GAP_CLOSE, FillShape, Palette,
    ShadeMode, SidebarTab, SpatialIndex, Stroke, StrokePoint, StrokeStabilizer, StrokeStyle,
    ToolKind, build_eraser_capsule, build_stroke_outline, carve_element_with_capsule,
    compute_stroke_bounds, shade_fills_with_outline,
};
use es_io::{
    FloodFillOutcome, SvgExportOptions, decode_image_rgba, export_svg, flood_fill_strokes,
    import_file, import_raster_bytes, rasterize_svg_rgba, rasterize_vector_chunk,
};
use es_store::{DocumentStore, HistoryDelta, NewFillSpec, TimelineEntry, UiState};
use gtk4::{gdk, glib, gsk};
use kurbo::{PathEl, Point, Vec2};

use crate::bindings::{BindableAction, InputBindings};
use crate::radial::{RadialHit, RadialMenuState};

/// World-space dimension of each zoomed-out LOD tile chunk.
pub const CHUNK_WORLD_SIZE: f64 = 1024.0;
/// Visible element threshold above which strokes render via cached LOD chunks.
pub const CHUNK_CACHE_THRESHOLD: usize = 800;

pub struct ActiveStroke {
    pub style: StrokeStyle,
    /// `None` for normal ink strokes; `Some(ShadeMode)` for Darken / Brighten brushes
    /// applied strictly to filled areas.
    pub shade_mode: Option<ShadeMode>,
    pub points: Vec<StrokePoint>,
    pub stabilizer: StrokeStabilizer,
    pub preview_path: Option<gsk::Path>,
    pub preview_bounds: Aabb,
    pub preview_dirty: bool,
}

pub struct EraseFragment {
    pub fill: FillShape,
    pub path: Option<gsk::Path>,
}

pub struct EraseSession {
    pub last_pt: Option<Point>,
    /// Maps each original element touched during this swipe to its live surviving
    /// carved vector pieces (empty Vec means completely erased).
    pub touched: HashMap<ElementId, Vec<EraseFragment>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransformKind {
    Move,
    /// 0 = TL, 1 = TR, 2 = BR, 3 = BL
    ResizeCorner(usize),
    Rotate,
}

pub struct TransformSession {
    pub kind: TransformKind,
    pub origin_bounds: Aabb,
    pub pivot: Point,
    pub start_world: Point,
    pub start_angle: f64,
    pub originals: Vec<Element>,
    pub previews: HashMap<ElementId, (Element, Option<gsk::Path>)>,
    pub changed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AreaEditMode {
    Move,
    ResizeTL,
    ResizeTR,
    ResizeBR,
    ResizeBL,
    ResizeLeft,
    ResizeRight,
    ResizeTop,
    ResizeBottom,
}

impl AreaEditMode {
    pub fn cursor_name(self) -> &'static str {
        match self {
            AreaEditMode::Move => "move",
            AreaEditMode::ResizeTL | AreaEditMode::ResizeBR => "nwse-resize",
            AreaEditMode::ResizeTR | AreaEditMode::ResizeBL => "nesw-resize",
            AreaEditMode::ResizeLeft | AreaEditMode::ResizeRight => "ew-resize",
            AreaEditMode::ResizeTop | AreaEditMode::ResizeBottom => "ns-resize",
        }
    }
}

pub struct AreaEditSession {
    pub area_id: AreaId,
    pub mode: AreaEditMode,
    pub original_bounds: Aabb,
    pub current_bounds: Aabb,
    pub start_world: Point,
    pub changed: bool,
}

pub struct AppState {
    pub store: DocumentStore,
    pub doc_settings: DocumentSettings,
    pub elements: HashMap<ElementId, Element>,
    pub areas: Vec<CanvasArea>,
    pub selected_area: Option<AreaId>,
    pub active_area_draft: Option<(Point, Point)>,
    pub area_edit_session: Option<AreaEditSession>,

    // Object selection & interactive move/resize/rotate
    pub selected_elements: HashSet<ElementId>,
    pub selection_marquee: Option<(Point, Point)>,
    pub transform_session: Option<TransformSession>,

    pub spatial: SpatialIndex,
    pub path_cache: HashMap<ElementId, gsk::Path>,
    /// Cache keyed by `(asset_hash, lod_px)` where `lod_px == 0` for raster images
    /// and a power-of-two pixel size for zoom-matched SVG rasterization.
    pub texture_cache: HashMap<(String, u32), gdk::MemoryTexture>,
    /// Zoomed-out LOD chunk tile cache keyed by `(chunk_x, chunk_y, tile_px)`.
    pub chunk_cache: HashMap<(i64, i64, u32), gdk::MemoryTexture>,

    pub palette: Palette,
    pub ui: UiState,
    pub eraser_width: f64,
    pub darken_width: f64,
    pub brighten_width: f64,
    pub fill_gap_close: f64,
    pub canvas_tool: CanvasTool,

    pub active_stroke: Option<ActiveStroke>,
    /// Timestamp of last stylus event — used strictly for touchscreen palm rejection,
    /// NEVER to block mouse / trackpad / other input devices.
    pub last_stylus_time: Option<Instant>,
    pub eraser_active: bool,
    pub erase_session: Option<EraseSession>,
    pub is_panning: bool,

    pub cursor_in_canvas: bool,
    pub cursor_screen: (f64, f64),
    pub cursor_tilt: (f32, f32),
    pub radial_menu: Option<RadialMenuState>,
    pub bindings: InputBindings,

    pub show_debug_hud: bool,
    pub last_pressure: f32,
    pub last_visible_count: usize,
    pub status_message: Option<String>,
    pub status_generation: u64,
}

impl AppState {
    pub fn load_startup(cli_path: Option<&Path>) -> Result<Self, es_store::StoreError> {
        let store = DocumentStore::open_startup(cli_path)?;
        Self::from_store(store)
    }

    fn from_store(store: DocumentStore) -> Result<Self, es_store::StoreError> {
        let palette = store.load_palette()?;
        let ui = store.load_ui_state()?;
        let eraser_width = store.load_eraser_width();
        let darken_width = store.load_darken_width();
        let brighten_width = store.load_brighten_width();
        let fill_gap_close = store.load_fill_gap_close();
        let doc_settings = store.load_document_settings()?;
        let loaded = store.load_all_active_elements()?;
        let areas = store.load_areas()?;

        let mut elements = HashMap::with_capacity(loaded.len());
        let mut spatial_entries = Vec::with_capacity(loaded.len());
        let mut path_cache = HashMap::with_capacity(loaded.len());

        for elem in loaded {
            let id = elem.id();
            let bounds = elem.bounds();
            match &elem {
                Element::Stroke(s) => {
                    if let Some(gsk_path) = bezpath_to_gsk(&s.outline()) {
                        path_cache.insert(id, gsk_path);
                    }
                }
                Element::Fill(f) => {
                    if let Some(gsk_path) = bezpath_to_gsk(&f.outline()) {
                        path_cache.insert(id, gsk_path);
                    }
                }
                Element::Asset(_) => {}
            }
            spatial_entries.push((id, bounds));
            elements.insert(id, elem);
        }

        let spatial = SpatialIndex::bulk_load(spatial_entries);
        let canvas_tool = tool_kind_to_canvas_tool(ui.active_tool);

        Ok(Self {
            store,
            doc_settings,
            elements,
            areas,
            selected_area: None,
            active_area_draft: None,
            area_edit_session: None,
            selected_elements: HashSet::new(),
            selection_marquee: None,
            transform_session: None,
            spatial,
            path_cache,
            texture_cache: HashMap::new(),
            chunk_cache: HashMap::new(),
            palette,
            ui,
            eraser_width,
            darken_width,
            brighten_width,
            fill_gap_close,
            canvas_tool,
            active_stroke: None,
            last_stylus_time: None,
            eraser_active: false,
            erase_session: None,
            is_panning: false,
            cursor_in_canvas: false,
            cursor_screen: (0.0, 0.0),
            cursor_tilt: (0.0, 0.0),
            radial_menu: None,
            bindings: InputBindings::load(),
            show_debug_hud: false,
            last_pressure: 0.0,
            last_visible_count: 0,
            status_message: None,
            status_generation: 0,
        })
    }

    fn swap_store(&mut self, new_store: DocumentStore) -> Result<(), es_store::StoreError> {
        if self.store.autosave() {
            let _ = self.store.save_ui_state(&self.ui);
            let _ = self.store.checkpoint_wal();
        }

        let palette = new_store.load_palette()?;
        let ui = new_store.load_ui_state()?;
        let eraser_width = new_store.load_eraser_width();
        let darken_width = new_store.load_darken_width();
        let brighten_width = new_store.load_brighten_width();
        let fill_gap_close = new_store.load_fill_gap_close();
        let doc_settings = new_store.load_document_settings()?;
        let loaded = new_store.load_all_active_elements()?;
        let areas = new_store.load_areas()?;

        let mut elements = HashMap::with_capacity(loaded.len());
        let mut spatial_entries = Vec::with_capacity(loaded.len());
        let mut path_cache = HashMap::with_capacity(loaded.len());
        for elem in loaded {
            let id = elem.id();
            let bounds = elem.bounds();
            match &elem {
                Element::Stroke(s) => {
                    if let Some(gsk_path) = bezpath_to_gsk(&s.outline()) {
                        path_cache.insert(id, gsk_path);
                    }
                }
                Element::Fill(f) => {
                    if let Some(gsk_path) = bezpath_to_gsk(&f.outline()) {
                        path_cache.insert(id, gsk_path);
                    }
                }
                Element::Asset(_) => {}
            }
            spatial_entries.push((id, bounds));
            elements.insert(id, elem);
        }

        self.store = new_store;
        self.palette = palette;
        self.ui = ui;
        self.eraser_width = eraser_width;
        self.darken_width = darken_width;
        self.brighten_width = brighten_width;
        self.fill_gap_close = fill_gap_close;
        self.doc_settings = doc_settings;
        self.elements = elements;
        self.areas = areas;
        self.selected_area = None;
        self.active_area_draft = None;
        self.area_edit_session = None;
        self.selected_elements.clear();
        self.selection_marquee = None;
        self.transform_session = None;
        self.active_stroke = None;
        self.eraser_active = false;
        self.erase_session = None;
        self.radial_menu = None;
        self.spatial = SpatialIndex::bulk_load(spatial_entries);
        self.path_cache = path_cache;
        self.texture_cache.clear();
        self.chunk_cache.clear();
        self.canvas_tool = tool_kind_to_canvas_tool(self.ui.active_tool);
        Ok(())
    }

    pub fn set_status(&mut self, msg: impl Into<String>) {
        self.status_generation = self.status_generation.wrapping_add(1);
        self.status_message = Some(msg.into());
    }

    /// Invalidates all cached LOD chunks intersecting `bounds`.
    pub fn invalidate_chunks_for_bounds(&mut self, bounds: &Aabb) {
        if self.chunk_cache.is_empty() || !bounds.is_valid() {
            return;
        }
        let min_cx = (bounds.min_x / CHUNK_WORLD_SIZE).floor() as i64;
        let max_cx = (bounds.max_x / CHUNK_WORLD_SIZE).floor() as i64;
        let min_cy = (bounds.min_y / CHUNK_WORLD_SIZE).floor() as i64;
        let max_cy = (bounds.max_y / CHUNK_WORLD_SIZE).floor() as i64;
        self.chunk_cache
            .retain(|&(cx, cy, _), _| cx < min_cx || cx > max_cx || cy < min_cy || cy > max_cy);
    }

    /// Returns a cached (or freshly rasterized) LOD tile texture containing all
    /// strokes intersecting spatial chunk `(cx, cy)`.
    pub fn chunk_texture(&mut self, cx: i64, cy: i64, tile_px: u32) -> Option<gdk::MemoryTexture> {
        let key = (cx, cy, tile_px);
        if let Some(tex) = self.chunk_cache.get(&key) {
            return Some(tex.clone());
        }
        let bounds = Aabb {
            min_x: cx as f64 * CHUNK_WORLD_SIZE,
            min_y: cy as f64 * CHUNK_WORLD_SIZE,
            max_x: (cx + 1) as f64 * CHUNK_WORLD_SIZE,
            max_y: (cy + 1) as f64 * CHUNK_WORLD_SIZE,
        };
        let ids = self.spatial.query_rect(&bounds);
        let mut vec_elems: Vec<&Element> = ids
            .into_iter()
            .filter_map(|id| match self.elements.get(&id) {
                Some(e @ (Element::Stroke(_) | Element::Fill(_))) => Some(e),
                _ => None,
            })
            .collect();
        if vec_elems.is_empty() {
            return None;
        }
        vec_elems.sort_by_key(|e| (e.z_order(), e.id()));
        let rgba = rasterize_vector_chunk(&vec_elems, &bounds, tile_px).ok()?;
        let bytes = glib::Bytes::from_owned(rgba.bytes);
        let tex = gdk::MemoryTexture::new(
            rgba.width as i32,
            rgba.height as i32,
            gdk::MemoryFormat::R8g8b8a8Premultiplied,
            &bytes,
            (rgba.width * 4) as usize,
        );
        if self.chunk_cache.len() > 160 {
            self.chunk_cache.clear();
        }
        self.chunk_cache.insert(key, tex.clone());
        Some(tex)
    }

    /// Undoably clears all elements from the canvas.
    pub fn clear_canvas(&mut self) -> bool {
        let ids: Vec<ElementId> = self.elements.keys().copied().collect();
        if ids.is_empty() {
            return false;
        }
        self.selected_elements.clear();
        self.transform_session = None;
        match self.store.delete_elements(&ids) {
            Ok(removed) => {
                for (id, bounds) in removed {
                    self.spatial.remove(id, bounds);
                    self.elements.remove(&id);
                    self.path_cache.remove(&id);
                }
                self.chunk_cache.clear();
                self.set_status("Cleared canvas (Ctrl+Z to undo)");
                true
            }
            Err(err) => {
                self.set_status(format!("Clear canvas failed: {err}"));
                false
            }
        }
    }

    // -------------------------------------------------------------------------
    // Multi-file `.escr` Document Lifecycle & Autosave Toggle
    // -------------------------------------------------------------------------

    pub fn document_title(&self) -> String {
        format!("{} — Everscribble", self.store.display_name())
    }

    pub fn is_actively_interacting(&self) -> bool {
        self.active_stroke.is_some()
            || self.erase_session.is_some()
            || self.transform_session.is_some()
            || self.selection_marquee.is_some()
            || self.active_area_draft.is_some()
            || self.area_edit_session.is_some()
            || self.is_panning
    }

    pub fn set_autosave(&mut self, enabled: bool) -> Result<(), String> {
        self.store.set_autosave(enabled).map_err(|e| e.to_string())?;
        self.status_message = Some(if enabled {
            "Autosave enabled".into()
        } else {
            "Autosave disabled (use Ctrl+S to save)".into()
        });
        Ok(())
    }

    pub fn new_document(&mut self) -> Result<(), String> {
        let autosave = self.store.autosave();
        let fresh = DocumentStore::create_new_untitled(autosave).map_err(|e| e.to_string())?;
        self.swap_store(fresh).map_err(|e| e.to_string())?;
        self.status_message = Some("Created new untitled .escr".into());
        Ok(())
    }

    pub fn open_document(&mut self, path: &Path) -> Result<(), String> {
        let autosave = self.store.autosave();
        let store =
            DocumentStore::open_path_with_autosave(path, autosave).map_err(|e| e.to_string())?;
        store.remember_as_last_opened();
        let name = store.raw_filename();
        self.swap_store(store).map_err(|e| e.to_string())?;
        self.status_message = Some(format!("Opened {name}"));
        Ok(())
    }

    pub fn save_current(&mut self) -> Result<bool, String> {
        if self.store.is_untitled() {
            return Ok(false);
        }
        self.save_ui_state();
        self.store.save_to_disk().map_err(|e| e.to_string())?;
        self.store.remember_as_last_opened();
        self.status_message = Some(format!("Saved {}", self.store.raw_filename()));
        Ok(true)
    }

    pub fn save_as(&mut self, dest: &Path) -> Result<(), String> {
        self.save_ui_state();
        let placeholder = DocumentStore::open_in_memory().map_err(|e| e.to_string())?;
        let current = std::mem::replace(&mut self.store, placeholder);
        match current.save_as(dest) {
            Ok(saved) => {
                let name = saved.raw_filename();
                self.store = saved;
                self.status_message = Some(format!("Saved as {name}"));
                Ok(())
            }
            Err(err) => Err(err.to_string()),
        }
    }

    // -------------------------------------------------------------------------
    // Tools, Document Settings & Palette
    // -------------------------------------------------------------------------

    pub fn set_canvas_tool(&mut self, tool: CanvasTool) {
        self.canvas_tool = tool;
        if let Some(stroke_tool) = tool.as_stroke_tool() {
            self.ui.active_tool = stroke_tool;
            let _ = self.store.save_ui_state(&self.ui);
        }
        if tool != CanvasTool::Select {
            self.selected_elements.clear();
            self.selection_marquee = None;
            self.transform_session = None;
        }
        if tool == CanvasTool::Area {
            self.doc_settings.sidebar_open = true;
            self.doc_settings.sidebar_tab = SidebarTab::Areas;
            let _ = self.store.save_document_settings(&self.doc_settings);
        }
    }

    pub fn active_color(&self) -> Color {
        self.palette.get(self.ui.active_slot)
    }

    pub fn width_for_tool(&self, tool: ToolKind) -> f64 {
        match tool {
            ToolKind::Pen => self.ui.pen_width,
            ToolKind::Brush => self.ui.brush_width,
            ToolKind::Calligraphy => self.ui.calligraphy_width,
        }
    }

    pub fn active_width(&self) -> f64 {
        match self.canvas_tool {
            CanvasTool::Eraser => self.eraser_width,
            CanvasTool::Darken => self.darken_width,
            CanvasTool::Brighten => self.brighten_width,
            CanvasTool::Fill => self.fill_gap_close,
            _ => self.width_for_tool(self.ui.active_tool),
        }
    }

    pub fn active_width_range(&self) -> (f64, f64) {
        match self.canvas_tool {
            CanvasTool::Eraser => (ERASER_MIN_WIDTH, ERASER_MAX_WIDTH),
            CanvasTool::Darken | CanvasTool::Brighten => {
                (ToolKind::Brush.min_width(), ToolKind::Brush.max_width())
            }
            CanvasTool::Fill => (FILL_MIN_GAP_CLOSE, FILL_MAX_GAP_CLOSE),
            _ => {
                let t = self.ui.active_tool;
                (t.min_width(), t.max_width())
            }
        }
    }

    pub fn active_size_presets(&self) -> [f64; 3] {
        match self.canvas_tool {
            CanvasTool::Eraser => ERASER_SIZE_PRESETS,
            CanvasTool::Darken | CanvasTool::Brighten => ToolKind::Brush.size_presets(),
            CanvasTool::Fill => FILL_GAP_CLOSE_PRESETS,
            _ => self.ui.active_tool.size_presets(),
        }
    }

    pub fn set_active_width(&mut self, w: f64) {
        match self.canvas_tool {
            CanvasTool::Eraser => {
                let clamped = w.clamp(ERASER_MIN_WIDTH, ERASER_MAX_WIDTH);
                self.eraser_width = clamped;
                let _ = self.store.save_eraser_width(clamped);
                return;
            }
            CanvasTool::Darken => {
                let clamped = w.clamp(ToolKind::Brush.min_width(), ToolKind::Brush.max_width());
                self.darken_width = clamped;
                let _ = self.store.save_darken_width(clamped);
                return;
            }
            CanvasTool::Brighten => {
                let clamped = w.clamp(ToolKind::Brush.min_width(), ToolKind::Brush.max_width());
                self.brighten_width = clamped;
                let _ = self.store.save_brighten_width(clamped);
                return;
            }
            CanvasTool::Fill => {
                let clamped = w.clamp(FILL_MIN_GAP_CLOSE, FILL_MAX_GAP_CLOSE);
                self.fill_gap_close = clamped;
                let _ = self.store.save_fill_gap_close(clamped);
                return;
            }
            _ => {}
        }
        let tool = self.ui.active_tool;
        let clamped = w.clamp(tool.min_width(), tool.max_width());
        match tool {
            ToolKind::Pen => self.ui.pen_width = clamped,
            ToolKind::Brush => self.ui.brush_width = clamped,
            ToolKind::Calligraphy => self.ui.calligraphy_width = clamped,
        }
        let _ = self.store.save_ui_state(&self.ui);
    }

    pub fn has_active_shade_stroke(&self) -> bool {
        self.active_stroke
            .as_ref()
            .and_then(|a| a.shade_mode)
            .is_some()
    }

    pub fn select_palette_slot(&mut self, slot: usize) {
        self.ui.active_slot = slot.min(5);
        let _ = self.store.save_ui_state(&self.ui);
    }

    pub fn open_radial_menu(&mut self, vw: f64, vh: f64) -> bool {
        let (rx, ry) = if self.cursor_in_canvas {
            self.cursor_screen
        } else {
            (vw * 0.5, vh * 0.5)
        };
        self.open_radial_menu_at(rx, ry, vw, vh)
    }

    pub fn open_radial_menu_at(&mut self, rx: f64, ry: f64, vw: f64, vh: f64) -> bool {
        if self.is_actively_interacting() {
            return false;
        }
        self.radial_menu = Some(RadialMenuState::open_at(rx, ry, vw, vh));
        true
    }

    pub fn close_radial_menu(&mut self) -> bool {
        self.radial_menu.take().is_some()
    }

    pub fn apply_radial_hit(&mut self, hit: RadialHit) -> bool {
        if let Some(tool) = hit.tool() {
            self.set_canvas_tool(tool);
            true
        } else {
            false
        }
    }

    /// Executes a non-hold `BindableAction` that operates on `AppState`.
    /// Returns `true` if handled.
    pub fn execute_bindable_action(&mut self, action: BindableAction, vw: f64, vh: f64) -> bool {
        if let Some(tool) = action.as_canvas_tool() {
            self.set_canvas_tool(tool);
            return true;
        }
        match action {
            BindableAction::BrushSmaller => {
                let w = if self.canvas_tool == CanvasTool::Fill {
                    self.active_width() - 1.0
                } else {
                    self.active_width() * 0.85
                };
                self.set_active_width(w);
                true
            }
            BindableAction::BrushLarger => {
                let w = if self.canvas_tool == CanvasTool::Fill {
                    self.active_width() + 1.0
                } else {
                    self.active_width() * 1.18
                };
                self.set_active_width(w);
                true
            }
            BindableAction::ToggleGrid => {
                let next = !self.doc_settings.grid_enabled;
                self.set_grid_enabled(next);
                true
            }
            BindableAction::ToggleAreas => {
                if self.doc_settings.sidebar_open
                    && self.doc_settings.sidebar_tab == SidebarTab::Areas
                {
                    self.set_sidebar_open(false);
                } else {
                    self.set_sidebar_tab(SidebarTab::Areas);
                }
                true
            }
            BindableAction::ToggleTimeline => {
                if self.doc_settings.sidebar_open
                    && self.doc_settings.sidebar_tab == SidebarTab::Timeline
                {
                    self.set_sidebar_open(false);
                } else {
                    self.set_sidebar_tab(SidebarTab::Timeline);
                }
                true
            }
            BindableAction::ZoomReset => {
                self.ui.camera.reset_zoom();
                self.save_ui_state();
                true
            }
            BindableAction::ZoomIn => {
                self.ui.camera.zoom_at(1.2, vw * 0.5, vh * 0.5, vw, vh);
                self.save_ui_state();
                true
            }
            BindableAction::ZoomOut => {
                self.ui
                    .camera
                    .zoom_at(1.0 / 1.2, vw * 0.5, vh * 0.5, vw, vh);
                self.save_ui_state();
                true
            }
            BindableAction::ToggleDebugHud => {
                self.show_debug_hud = !self.show_debug_hud;
                true
            }
            _ => false,
        }
    }

    pub fn edit_palette_slot(&mut self, slot: usize, color: Color) {
        if slot < 6 {
            self.palette.set(slot, color);
            let _ = self.store.update_palette_slot(slot, color);
        }
    }

    pub fn apply_palette_preset(&mut self, palette: Palette) {
        self.palette = palette.clone();
        let _ = self.store.replace_palette(&palette);
    }

    pub fn set_background(&mut self, bg: BackgroundStyle) {
        self.doc_settings.background = bg;
        let _ = self.store.save_document_settings(&self.doc_settings);
    }

    pub fn set_grid_enabled(&mut self, enabled: bool) {
        self.doc_settings.grid_enabled = enabled;
        let _ = self.store.save_document_settings(&self.doc_settings);
    }

    pub fn set_grid_size(&mut self, size: f64) {
        self.doc_settings.grid_size = size.clamp(5.0, 200.0);
        let _ = self.store.save_document_settings(&self.doc_settings);
    }

    pub fn set_grid_opacity(&mut self, opacity: f32) {
        self.doc_settings.grid_opacity = opacity.clamp(0.0, 1.0);
        let _ = self.store.save_document_settings(&self.doc_settings);
    }

    pub fn set_sidebar_open(&mut self, open: bool) {
        self.doc_settings.sidebar_open = open;
        let _ = self.store.save_document_settings(&self.doc_settings);
    }

    pub fn set_sidebar_tab(&mut self, tab: SidebarTab) {
        self.doc_settings.sidebar_tab = tab;
        self.doc_settings.sidebar_open = true;
        let _ = self.store.save_document_settings(&self.doc_settings);
    }

    pub fn save_ui_state(&self) {
        let _ = self.store.save_ui_state(&self.ui);
    }

    /// True only if a real stylus event occurred very recently (used to reject
    /// accidental touchscreen palm contact while never blocking mouse/trackpad).
    pub fn should_reject_touch_palm(&self) -> bool {
        self.last_stylus_time
            .map(|t| t.elapsed().as_millis() < 450)
            .unwrap_or(false)
    }

    // -------------------------------------------------------------------------
    // Object Selector Tool (Select, Move, Resize, Rotate, Delete)
    // -------------------------------------------------------------------------

    pub fn selection_bounds(&self) -> Option<Aabb> {
        if self.selected_elements.is_empty() {
            return None;
        }
        let mut union = Aabb::empty();
        for id in &self.selected_elements {
            if let Some(ref session) = self.transform_session
                && let Some((preview_elem, _)) = session.previews.get(id)
            {
                union = union.union(&preview_elem.bounds());
                continue;
            }
            if let Some(elem) = self.elements.get(id) {
                union = union.union(&elem.bounds());
            }
        }
        if union.is_valid() { Some(union) } else { None }
    }

    /// Screen-space position of the top rotate handle above `bounds`.
    pub fn rotate_handle_screen(
        &self,
        bounds: &Aabb,
        vw: f64,
        vh: f64,
    ) -> Point {
        let cam = self.camera();
        let top_mid = cam.world_to_screen((bounds.min_x + bounds.max_x) * 0.5, bounds.min_y, vw, vh);
        Point::new(top_mid.x, top_mid.y - 26.0)
    }

    /// Screen-space positions of the 4 corner resize handles (TL, TR, BR, BL).
    pub fn corner_handles_screen(&self, bounds: &Aabb, vw: f64, vh: f64) -> [Point; 4] {
        let cam = self.camera();
        [
            cam.world_to_screen(bounds.min_x, bounds.min_y, vw, vh),
            cam.world_to_screen(bounds.max_x, bounds.min_y, vw, vh),
            cam.world_to_screen(bounds.max_x, bounds.max_y, vw, vh),
            cam.world_to_screen(bounds.min_x, bounds.max_y, vw, vh),
        ]
    }

    pub fn hit_test_topmost_element(&self, world_pt: Point) -> Option<ElementId> {
        let tol = (8.0 / self.ui.camera.zoom).max(2.5);
        let candidates = self.spatial.query_point(world_pt.x, world_pt.y, tol);
        let mut hits: Vec<(i64, ElementId)> = candidates
            .into_iter()
            .filter_map(|id| {
                let elem = self.elements.get(&id)?;
                if elem.hit_test(world_pt, tol) {
                    Some((elem.z_order(), id))
                } else {
                    None
                }
            })
            .collect();
        hits.sort_unstable();
        hits.last().map(|(_, id)| *id)
    }

    /// Handles pointer/stylus down in `CanvasTool::Select`.
    pub fn select_pointer_down(
        &mut self,
        sx: f64,
        sy: f64,
        vw: f64,
        vh: f64,
        shift: bool,
    ) {
        let world_pt = self.camera().screen_to_world(sx, sy, vw, vh);
        let screen_pt = Point::new(sx, sy);

        // 1. Check active selection handles first (Rotate, then 4 Resize corners, then body Move).
        if let Some(bounds) = self.selection_bounds() {
            let rot_h = self.rotate_handle_screen(&bounds, vw, vh);
            if screen_pt.distance(rot_h) <= 12.0 {
                self.start_transform(TransformKind::Rotate, bounds, bounds.center(), world_pt);
                return;
            }
            let corners = self.corner_handles_screen(&bounds, vw, vh);
            for (idx, corner) in corners.iter().enumerate() {
                if screen_pt.distance(*corner) <= 11.0 {
                    let opposite = match idx {
                        0 => Point::new(bounds.max_x, bounds.max_y),
                        1 => Point::new(bounds.min_x, bounds.max_y),
                        2 => Point::new(bounds.min_x, bounds.min_y),
                        _ => Point::new(bounds.max_x, bounds.min_y),
                    };
                    self.start_transform(
                        TransformKind::ResizeCorner(idx),
                        bounds,
                        opposite,
                        world_pt,
                    );
                    return;
                }
            }
            if !shift && bounds.contains_point(world_pt.x, world_pt.y) {
                self.start_transform(TransformKind::Move, bounds, bounds.center(), world_pt);
                return;
            }
        }

        // 2. Hit-test topmost object underneath pointer.
        if let Some(hit_id) = self.hit_test_topmost_element(world_pt) {
            if shift {
                if !self.selected_elements.remove(&hit_id) {
                    self.selected_elements.insert(hit_id);
                }
            } else {
                if !self.selected_elements.contains(&hit_id) {
                    self.selected_elements.clear();
                    self.selected_elements.insert(hit_id);
                }
                if let Some(bounds) = self.selection_bounds() {
                    self.start_transform(TransformKind::Move, bounds, bounds.center(), world_pt);
                }
            }
        } else {
            // 3. Empty canvas -> start marquee selection box.
            if !shift {
                self.selected_elements.clear();
            }
            self.selection_marquee = Some((world_pt, world_pt));
        }
    }

    fn start_transform(
        &mut self,
        kind: TransformKind,
        origin_bounds: Aabb,
        pivot: Point,
        start_world: Point,
    ) {
        let originals: Vec<Element> = self
            .selected_elements
            .iter()
            .filter_map(|id| self.elements.get(id).cloned())
            .collect();
        if originals.is_empty() {
            return;
        }
        let start_angle = (start_world.y - pivot.y).atan2(start_world.x - pivot.x);
        self.transform_session = Some(TransformSession {
            kind,
            origin_bounds,
            pivot,
            start_world,
            start_angle,
            originals,
            previews: HashMap::new(),
            changed: false,
        });
    }

    pub fn select_pointer_move(&mut self, world_pt: Point, free_aspect: bool) {
        if let Some(mut session) = self.transform_session.take() {
            let (translate, scale_x, scale_y, rot) = match session.kind {
                TransformKind::Move => (
                    Vec2::new(
                        world_pt.x - session.start_world.x,
                        world_pt.y - session.start_world.y,
                    ),
                    1.0,
                    1.0,
                    0.0,
                ),
                TransformKind::ResizeCorner(_) => {
                    let dx0 = session.start_world.x - session.pivot.x;
                    let dy0 = session.start_world.y - session.pivot.y;
                    let dx1 = world_pt.x - session.pivot.x;
                    let dy1 = world_pt.y - session.pivot.y;
                    let sx = if dx0.abs() > 1e-3 {
                        (dx1 / dx0).clamp(0.08, 25.0)
                    } else {
                        1.0
                    };
                    let sy = if dy0.abs() > 1e-3 {
                        (dy1 / dy0).clamp(0.08, 25.0)
                    } else {
                        1.0
                    };
                    if free_aspect {
                        (Vec2::ZERO, sx, sy, 0.0)
                    } else {
                        let d0 = dx0.hypot(dy0).max(1e-3);
                        let d1 = dx1.hypot(dy1);
                        let s = (d1 / d0).clamp(0.08, 25.0);
                        (Vec2::ZERO, s, s, 0.0)
                    }
                }
                TransformKind::Rotate => {
                    let ang = (world_pt.y - session.pivot.y).atan2(world_pt.x - session.pivot.x);
                    let mut delta = ang - session.start_angle;
                    if free_aspect {
                        // Holding Shift snaps rotation to 15-degree increments.
                        let step = 15.0_f64.to_radians();
                        delta = (delta / step).round() * step;
                    }
                    (Vec2::ZERO, 1.0, 1.0, delta)
                }
            };

            session.previews.clear();
            for orig in &session.originals {
                let xformed = orig.transformed(session.pivot, translate, scale_x, scale_y, rot);
                let preview_path = match &xformed {
                    Element::Stroke(s) => bezpath_to_gsk(&s.outline()),
                    Element::Fill(f) => bezpath_to_gsk(&f.outline()),
                    Element::Asset(_) => None,
                };
                session
                    .previews
                    .insert(orig.id(), (xformed, preview_path));
            }
            session.changed = true;
            self.transform_session = Some(session);
            return;
        }

        if let Some((start, _)) = self.selection_marquee {
            self.selection_marquee = Some((start, world_pt));
        }
    }

    pub fn select_pointer_up(&mut self) {
        if let Some(session) = self.transform_session.take() {
            if session.changed && !session.previews.is_empty() {
                let mut before = Vec::with_capacity(session.originals.len());
                let mut after = Vec::with_capacity(session.originals.len());
                for orig in session.originals {
                    if let Some((updated, preview_path)) = session.previews.get(&orig.id()) {
                        before.push(orig.clone());
                        after.push(updated.clone());
                        let id = orig.id();
                        let old_b = orig.bounds();
                        let new_b = updated.bounds();
                        self.spatial.remove(id, old_b);
                        self.spatial.insert(id, new_b);
                        self.invalidate_chunks_for_bounds(&old_b);
                        self.invalidate_chunks_for_bounds(&new_b);
                        if let Some(p) = preview_path {
                            self.path_cache.insert(id, p.clone());
                        }
                        self.elements.insert(id, updated.clone());
                    }
                }
                if let Err(err) = self.store.replace_elements(before, after) {
                    self.status_message = Some(format!("Transform failed: {err}"));
                }
            }
            return;
        }

        if let Some((a, b)) = self.selection_marquee.take() {
            let rect = Aabb {
                min_x: a.x.min(b.x),
                min_y: a.y.min(b.y),
                max_x: a.x.max(b.x),
                max_y: a.y.max(b.y),
            };
            if rect.width() > 2.0 / self.ui.camera.zoom || rect.height() > 2.0 / self.ui.camera.zoom
            {
                for id in self.spatial.query_rect(&rect) {
                    self.selected_elements.insert(id);
                }
            }
        }
    }

    pub fn delete_selected_elements(&mut self) -> bool {
        if self.selected_elements.is_empty() {
            return false;
        }
        let ids: Vec<ElementId> = self.selected_elements.drain().collect();
        self.transform_session = None;
        match self.store.delete_elements(&ids) {
            Ok(removed) => {
                for (id, bounds) in removed {
                    self.spatial.remove(id, bounds);
                    self.elements.remove(&id);
                    self.path_cache.remove(&id);
                    self.invalidate_chunks_for_bounds(&bounds);
                }
                true
            }
            Err(err) => {
                self.status_message = Some(format!("Delete failed: {err}"));
                false
            }
        }
    }

    // -------------------------------------------------------------------------
    // Strokes & Eraser
    // -------------------------------------------------------------------------

    pub fn begin_stroke(
        &mut self,
        world_pt: Point,
        pressure: f32,
        tilt_x: f32,
        tilt_y: f32,
        time_ms: u64,
    ) {
        let shade_mode = self.canvas_tool.shade_mode();
        let (tool, base_width) = if shade_mode.is_some() {
            (ToolKind::Brush, self.active_width())
        } else {
            let t = self
                .canvas_tool
                .as_stroke_tool()
                .unwrap_or(self.ui.active_tool);
            (t, self.width_for_tool(t))
        };
        let style = StrokeStyle {
            tool,
            color: self.active_color(),
            base_width,
        };
        let mut stabilizer = match style.tool {
            ToolKind::Pen => StrokeStabilizer::new(14.0, 0.12),
            ToolKind::Brush => StrokeStabilizer::new(10.0, 0.09),
            ToolKind::Calligraphy => StrokeStabilizer::new(12.0, 0.10),
        };
        let (sx, sy, sp) = stabilizer.filter(world_pt.x, world_pt.y, pressure as f64, time_ms);
        let pt = StrokePoint {
            x: sx,
            y: sy,
            pressure: sp as f32,
            tilt_x,
            tilt_y,
            time_ms,
        };
        let points = vec![pt];
        let preview_bounds = compute_stroke_bounds(&style, &points);
        self.last_pressure = pressure;
        self.active_stroke = Some(ActiveStroke {
            style,
            shade_mode,
            points,
            stabilizer,
            preview_path: None,
            preview_bounds,
            preview_dirty: true,
        });
    }

    pub fn extend_stroke(
        &mut self,
        world_pt: Point,
        pressure: f32,
        tilt_x: f32,
        tilt_y: f32,
        time_ms: u64,
    ) {
        self.last_pressure = pressure;
        let Some(active) = self.active_stroke.as_mut() else {
            return;
        };
        let had_pressure_seed = active.stabilizer.has_pressure_seed();
        let (sx, sy, sp) = active
            .stabilizer
            .filter(world_pt.x, world_pt.y, pressure as f64, time_ms);
        let sp = sp as f32;
        if !had_pressure_seed && active.stabilizer.has_pressure_seed() {
            // Backfill leading zero/near-zero touchdown samples with the first real pressure.
            for pt in &mut active.points {
                if pt.pressure <= 0.01 {
                    pt.pressure = sp;
                }
            }
        }
        active.points.push(StrokePoint {
            x: sx,
            y: sy,
            pressure: sp,
            tilt_x,
            tilt_y,
            time_ms,
        });
        active.preview_dirty = true;
    }

    /// Rebuilds the live GPU preview path at most once per display frame right
    /// before rendering (instead of per high-frequency backlog sample).
    pub fn ensure_active_stroke_preview(&mut self) {
        if let Some(active) = self.active_stroke.as_mut()
            && active.preview_dirty
        {
            active.preview_path =
                bezpath_to_gsk(&build_stroke_outline(&active.style, &active.points));
            active.preview_bounds = compute_stroke_bounds(&active.style, &active.points);
            active.preview_dirty = false;
        }
    }

    pub fn finish_stroke(&mut self) {
        let Some(active) = self.active_stroke.take() else {
            return;
        };
        if active.points.is_empty() {
            return;
        }
        if let Some(mode) = active.shade_mode {
            let outline = build_stroke_outline(&active.style, &active.points);
            let stroke_bounds = compute_stroke_bounds(&active.style, &active.points);
            if !stroke_bounds.is_valid() || outline.elements().is_empty() {
                return;
            }
            let candidate_ids = self.spatial.query_rect(&stroke_bounds.expand(2.0));
            let candidate_fills: Vec<&FillShape> = candidate_ids
                .iter()
                .filter_map(|id| match self.elements.get(id) {
                    Some(Element::Fill(f)) => Some(f),
                    _ => None,
                })
                .collect();
            let outcome =
                shade_fills_with_outline(&outline, active.style.base_width, mode, &candidate_fills);
            if outcome.is_empty() {
                return;
            }
            let new_fills: Vec<NewFillSpec> = outcome
                .added_pieces
                .into_iter()
                .map(|p| NewFillSpec {
                    color: p.color,
                    contours: p.contours,
                    z_order: p.z_order,
                    shade: p.shade,
                })
                .collect();
            match self.store.apply_shade_fills(
                mode == ShadeMode::Darken,
                &outcome.replaced_ids,
                new_fills,
            ) {
                Ok(res) => {
                    for (id, bounds) in res.removed {
                        self.spatial.remove(id, bounds);
                        self.elements.remove(&id);
                        self.path_cache.remove(&id);
                        self.selected_elements.remove(&id);
                        self.invalidate_chunks_for_bounds(&bounds);
                    }
                    for elem in res.added {
                        let id = elem.id();
                        let bounds = elem.bounds();
                        if let Element::Fill(ref f) = elem
                            && let Some(path) = bezpath_to_gsk(&f.outline())
                        {
                            self.path_cache.insert(id, path);
                        }
                        self.spatial.insert(id, bounds);
                        self.elements.insert(id, elem);
                        self.invalidate_chunks_for_bounds(&bounds);
                    }
                }
                Err(err) => {
                    self.set_status(format!("Shade stroke failed: {err}"));
                }
            }
            return;
        }
        match self.store.add_stroke(active.style, active.points) {
            Ok(stroke) => {
                let id = stroke.id;
                let bounds = stroke.bounds;
                if let Some(gsk_path) = bezpath_to_gsk(&stroke.outline()) {
                    self.path_cache.insert(id, gsk_path);
                }
                self.spatial.insert(id, bounds);
                self.elements.insert(id, Element::Stroke(stroke));
                self.invalidate_chunks_for_bounds(&bounds);
            }
            Err(err) => {
                self.status_message = Some(format!("Save stroke failed: {err}"));
            }
        }
    }

    pub fn begin_eraser(&mut self) {
        self.eraser_active = true;
        self.erase_session = Some(EraseSession {
            last_pt: None,
            touched: HashMap::new(),
        });
    }

    pub fn erase_at(&mut self, world_pt: Point) -> bool {
        let radius = (self.eraser_width * 0.5).max(3.0 / self.ui.camera.zoom);
        if self.erase_session.is_none() {
            self.begin_eraser();
        }
        let mut session = match self.erase_session.take() {
            Some(s) => s,
            None => return false,
        };

        let from = session.last_pt.unwrap_or(world_pt);
        session.last_pt = Some(world_pt);
        let (capsule, capsule_bounds) = build_eraser_capsule(from, world_pt, radius);
        let mut modified = false;

        // 1. Re-carve any already-touched surviving fragments intersecting this capsule.
        for frags in session.touched.values_mut() {
            if frags.is_empty() {
                continue;
            }
            let any_hit = frags.iter().any(|f| f.fill.bounds.intersects(&capsule_bounds));
            if !any_hit {
                continue;
            }
            let mut next_frags = Vec::with_capacity(frags.len());
            for frag in frags.drain(..) {
                if !frag.fill.bounds.intersects(&capsule_bounds) {
                    next_frags.push(frag);
                    continue;
                }
                let color = frag.fill.color;
                let z_order = frag.fill.z_order;
                let id = frag.fill.id;
                let shade = frag.fill.shade;
                let elem = Element::Fill(frag.fill);
                match carve_element_with_capsule(
                    &elem,
                    from,
                    world_pt,
                    radius,
                    &capsule,
                    &capsule_bounds,
                ) {
                    None => {
                        if let Element::Fill(fill) = elem {
                            next_frags.push(EraseFragment {
                                fill,
                                path: frag.path,
                            });
                        }
                    }
                    Some(shapes) => {
                        modified = true;
                        for contours in shapes {
                            let fill = FillShape::new_with_shade(id, z_order, color, contours, shade);
                            let path = bezpath_to_gsk(&fill.outline());
                            next_frags.push(EraseFragment { fill, path });
                        }
                    }
                }
            }
            *frags = next_frags;
        }

        // 2. Check untouched strokes/fills in the spatial R-tree intersecting this capsule.
        let candidates = self.spatial.query_rect(&capsule_bounds);
        for id in candidates {
            if session.touched.contains_key(&id) {
                continue;
            }
            let Some(elem) = self.elements.get(&id) else {
                continue;
            };
            let (color, z_order, shade) = match elem {
                Element::Stroke(s) => (s.style.color, s.z_order, None),
                Element::Fill(f) => (f.color, f.z_order, f.shade),
                Element::Asset(_) => continue,
            };
            if let Some(shapes) = carve_element_with_capsule(
                elem,
                from,
                world_pt,
                radius,
                &capsule,
                &capsule_bounds,
            ) {
                modified = true;
                let mut frags = Vec::with_capacity(shapes.len());
                for contours in shapes {
                    let fill = FillShape::new_with_shade(id, z_order, color, contours, shade);
                    let path = bezpath_to_gsk(&fill.outline());
                    frags.push(EraseFragment { fill, path });
                }
                session.touched.insert(id, frags);
            }
        }

        self.erase_session = Some(session);
        modified
    }

    pub fn finish_eraser(&mut self) {
        self.eraser_active = false;
        let Some(session) = self.erase_session.take() else {
            return;
        };
        if session.touched.is_empty() {
            return;
        }

        let removed_ids: Vec<ElementId> = session.touched.keys().copied().collect();
        let mut new_fills = Vec::new();
        for frags in session.touched.into_values() {
            for frag in frags {
                if !frag.fill.contours.is_empty() {
                    new_fills.push(NewFillSpec {
                        color: frag.fill.color,
                        contours: frag.fill.contours,
                        z_order: frag.fill.z_order,
                        shade: frag.fill.shade,
                    });
                }
            }
        }

        match self.store.apply_erase_carve(&removed_ids, new_fills) {
            Ok(carve) => {
                for (id, bounds) in carve.removed {
                    self.spatial.remove(id, bounds);
                    self.elements.remove(&id);
                    self.path_cache.remove(&id);
                    self.selected_elements.remove(&id);
                    self.invalidate_chunks_for_bounds(&bounds);
                }
                for elem in carve.added {
                    let id = elem.id();
                    let bounds = elem.bounds();
                    if let Element::Fill(ref f) = elem
                        && let Some(path) = bezpath_to_gsk(&f.outline())
                    {
                        self.path_cache.insert(id, path);
                    }
                    self.spatial.insert(id, bounds);
                    self.elements.insert(id, elem);
                    self.invalidate_chunks_for_bounds(&bounds);
                }
            }
            Err(err) => {
                self.set_status(format!("Erase failed: {err}"));
            }
        }
    }

    /// Paint-bucket vector fill at `world_pt`:
    /// - Clicking inside an enclosed region bounded by strokes vectorizes the region
    ///   (including interior holes) and inserts a `FillShape` beneath the enclosing strokes.
    /// - Clicking an existing fill (not newly subdivided by strokes) recolors it in place.
    /// - Clicking directly on a stroke recolors that stroke in place.
    /// - Clicking an unenclosed empty area shows a status hint without flooding.
    pub fn fill_at(&mut self, world_pt: Point, vw: f64, vh: f64) -> bool {
        let cam = self.camera();
        let vis = cam.visible_world_bounds(vw.max(64.0), vh.max(64.0), 0.0);
        let pad = vis.width().max(vis.height()) * 0.25;
        let mut search_bounds = vis.expand(pad);
        search_bounds.include_point(world_pt.x - 16.0, world_pt.y - 16.0);
        search_bounds.include_point(world_pt.x + 16.0, world_pt.y + 16.0);

        let candidate_ids = self.spatial.query_rect(&search_bounds);
        let strokes: Vec<&Stroke> = candidate_ids
            .iter()
            .filter_map(|id| match self.elements.get(id) {
                Some(Element::Stroke(s)) => Some(s),
                _ => None,
            })
            .collect();
        // Treat non-containing FillShapes (including partially erased stroke fragments)
        // as solid flood-fill barriers while allowing clicks inside a fill to recolor it.
        let barrier_fills: Vec<&FillShape> = candidate_ids
            .iter()
            .filter_map(|id| match self.elements.get(id) {
                Some(Element::Fill(f)) if !f.hit_test(world_pt, 0.0) => Some(f),
                _ => None,
            })
            .collect();

        let active_color = self.active_color();
        let gap_close_world = self.fill_gap_close / cam.zoom.max(1e-4);

        match flood_fill_strokes(
            &strokes,
            &barrier_fills,
            [world_pt.x, world_pt.y],
            &search_bounds,
            1536,
            gap_close_world,
        ) {
            FloodFillOutcome::HitStroke => {
                let tol = (2.0 / cam.zoom).max(0.5);
                if let Some(stroke_id) = self.hit_test_topmost_stroke(world_pt, tol) {
                    return self.recolor_element(stroke_id, active_color);
                }
                if let Some((fill_id, _, _)) = self.hit_test_topmost_fill(world_pt) {
                    return self.recolor_element(fill_id, active_color);
                }
                false
            }
            FloodFillOutcome::Filled {
                contours,
                world_area,
            } => {
                let existing_fill = self.hit_test_topmost_fill(world_pt);
                if let Some((fill_id, existing_area, _existing_z)) = existing_fill
                    && world_area >= existing_area * 0.85
                {
                    return self.recolor_element(fill_id, active_color);
                }

                // Place the new fill directly *behind* the enclosing ink strokes that
                // actually border its contour (so overfilled edges tuck cleanly under
                // the ink, while inner details like eyes stay on top of background fills).
                let fill_bounds = es_core::element::compute_contours_bounds(&contours);
                let edge_tol = (6.0 / cam.zoom).max(2.5);
                let probe = fill_bounds.expand(edge_tol);

                let min_enclosing_stroke_z = strokes
                    .iter()
                    .filter(|s| {
                        s.bounds.intersects(&probe)
                            && contours.iter().any(|ring| {
                                ring.iter().any(|&[x, y]| s.hit_test(Point::new(x, y), edge_tol))
                            })
                    })
                    .map(|s| s.z_order)
                    .min();

                let min_enclosing_z = min_enclosing_stroke_z
                    .or_else(|| {
                        barrier_fills
                            .iter()
                            .filter(|f| {
                                f.bounds.intersects(&probe)
                                    && contours.iter().any(|ring| {
                                        ring.iter()
                                            .any(|&[x, y]| f.hit_test(Point::new(x, y), edge_tol))
                                    })
                            })
                            .map(|f| f.z_order)
                            .min()
                    })
                    .unwrap_or(1);

                let mut target_z = min_enclosing_z - 1;
                if let Some((_, _, existing_z)) = existing_fill
                    && existing_z < min_enclosing_z
                {
                    target_z = target_z.max(existing_z);
                }

                match self.store.add_fill(active_color, contours, Some(target_z)) {
                    Ok(fill) => {
                        let id = fill.id;
                        let bounds = fill.bounds;
                        if let Some(gsk_path) = bezpath_to_gsk(&fill.outline()) {
                            self.path_cache.insert(id, gsk_path);
                        }
                        self.spatial.insert(id, bounds);
                        self.elements.insert(id, Element::Fill(fill));
                        self.invalidate_chunks_for_bounds(&bounds);
                        true
                    }
                    Err(err) => {
                        self.set_status(format!("Fill failed: {err}"));
                        false
                    }
                }
            }
            FloodFillOutcome::Unenclosed => {
                // If the user clicked a standalone FillShape (e.g. after erasing its outline),
                // recolor it in place!
                if let Some((fill_id, _, _)) = self.hit_test_topmost_fill(world_pt) {
                    return self.recolor_element(fill_id, active_color);
                }
                self.set_status("Area is not enclosed");
                false
            }
        }
    }

    fn hit_test_topmost_fill(&self, world_pt: Point) -> Option<(ElementId, f64, i64)> {
        let candidates = self.spatial.query_point(world_pt.x, world_pt.y, 0.5);
        let mut hits: Vec<(i64, ElementId, f64)> = candidates
            .into_iter()
            .filter_map(|id| match self.elements.get(&id) {
                Some(Element::Fill(f)) if f.hit_test(world_pt, 0.0) => {
                    Some((f.z_order, id, f.approx_area()))
                }
                _ => None,
            })
            .collect();
        hits.sort_by_key(|&(z, id, _)| (z, id));
        hits.last().map(|&(z, id, area)| (id, area, z))
    }

    fn hit_test_topmost_stroke(&self, world_pt: Point, tol: f64) -> Option<ElementId> {
        let candidates = self.spatial.query_point(world_pt.x, world_pt.y, tol);
        let mut hits: Vec<(i64, ElementId)> = candidates
            .into_iter()
            .filter_map(|id| match self.elements.get(&id) {
                Some(Element::Stroke(s)) if s.hit_test(world_pt, tol) => Some((s.z_order, id)),
                _ => None,
            })
            .collect();
        hits.sort_unstable();
        hits.last().map(|&(_, id)| id)
    }

    fn recolor_element(&mut self, id: ElementId, color: Color) -> bool {
        let Some(orig) = self.elements.get(&id).cloned() else {
            return false;
        };
        let mut updated = orig.clone();
        match &mut updated {
            Element::Fill(f) => {
                if f.color == color && f.shade.is_none() {
                    return false;
                }
                f.color = color;
                f.shade = None;
            }
            Element::Stroke(s) => {
                if s.style.color == color {
                    return false;
                }
                s.style.color = color;
            }
            Element::Asset(_) => return false,
        }
        let bounds = updated.bounds();
        match self.store.replace_elements(vec![orig], vec![updated.clone()]) {
            Ok(()) => {
                self.elements.insert(id, updated);
                self.invalidate_chunks_for_bounds(&bounds);
                true
            }
            Err(err) => {
                self.set_status(format!("Recolor failed: {err}"));
                false
            }
        }
    }

    // -------------------------------------------------------------------------
    // Named Export Areas (Draw, Move, Resize)
    // -------------------------------------------------------------------------

    /// Hit-tests visible area corners, edges, and header pills in screen space.
    pub fn hit_test_area_handle(
        &self,
        sx: f64,
        sy: f64,
        vw: f64,
        vh: f64,
    ) -> Option<(AreaId, AreaEditMode)> {
        if !self.doc_settings.shows_areas_on_canvas() {
            return None;
        }
        let cam = self.camera();
        let pt = Point::new(sx, sy);

        // Prioritize the currently selected area first, then reverse list order.
        let mut order: Vec<&CanvasArea> = self.areas.iter().filter(|a| a.visible).collect();
        order.reverse();
        if let Some(sel) = self.selected_area
            && let Some(pos) = order.iter().position(|a| a.id == sel)
        {
            let chosen = order.remove(pos);
            order.insert(0, chosen);
        }

        let corner_tol = 11.0;
        let edge_tol = 7.5;

        for area in order {
            let b = self.effective_area_bounds(area);
            let tl = cam.world_to_screen(b.min_x, b.min_y, vw, vh);
            let br = cam.world_to_screen(b.max_x, b.max_y, vw, vh);
            let tr = Point::new(br.x, tl.y);
            let bl = Point::new(tl.x, br.y);

            // 1. Corners
            if pt.distance(tl) <= corner_tol {
                return Some((area.id, AreaEditMode::ResizeTL));
            }
            if pt.distance(tr) <= corner_tol {
                return Some((area.id, AreaEditMode::ResizeTR));
            }
            if pt.distance(br) <= corner_tol {
                return Some((area.id, AreaEditMode::ResizeBR));
            }
            if pt.distance(bl) <= corner_tol {
                return Some((area.id, AreaEditMode::ResizeBL));
            }

            // 2. Top-left name pill (drag to move the area)
            let pill_w = (area.name.len() as f64 * 8.5 + 20.0).clamp(52.0, 220.0);
            let pill_h = 24.0;
            let pill_y = (tl.y - pill_h - 4.0).max(4.0);
            if sx >= tl.x - 2.0
                && sx <= tl.x + pill_w
                && sy >= pill_y - 2.0
                && sy <= pill_y + pill_h + 2.0
            {
                return Some((area.id, AreaEditMode::Move));
            }

            // 3. Edges
            let within_x = sx >= tl.x - edge_tol && sx <= br.x + edge_tol;
            let within_y = sy >= tl.y - edge_tol && sy <= br.y + edge_tol;
            if within_y && (sx - tl.x).abs() <= edge_tol {
                return Some((area.id, AreaEditMode::ResizeLeft));
            }
            if within_y && (sx - br.x).abs() <= edge_tol {
                return Some((area.id, AreaEditMode::ResizeRight));
            }
            if within_x && (sy - tl.y).abs() <= edge_tol {
                return Some((area.id, AreaEditMode::ResizeTop));
            }
            if within_x && (sy - br.y).abs() <= edge_tol {
                return Some((area.id, AreaEditMode::ResizeBottom));
            }
        }
        None
    }

    pub fn effective_area_bounds(&self, area: &CanvasArea) -> Aabb {
        if let Some(ref sess) = self.area_edit_session
            && sess.area_id == area.id
        {
            return sess.current_bounds;
        }
        area.bounds
    }

    pub fn area_pointer_down(&mut self, sx: f64, sy: f64, vw: f64, vh: f64) {
        let world_pt = self.camera().screen_to_world(sx, sy, vw, vh);
        if let Some((area_id, mode)) = self.hit_test_area_handle(sx, sy, vw, vh)
            && let Some(area) = self.areas.iter().find(|a| a.id == area_id).cloned()
        {
            self.selected_area = Some(area_id);
            self.area_edit_session = Some(AreaEditSession {
                area_id,
                mode,
                original_bounds: area.bounds,
                current_bounds: area.bounds,
                start_world: world_pt,
                changed: false,
            });
            return;
        }
        self.begin_area_draft(world_pt);
    }

    pub fn area_pointer_move(&mut self, world_pt: Point) {
        if let Some(ref mut sess) = self.area_edit_session {
            let dx = world_pt.x - sess.start_world.x;
            let dy = world_pt.y - sess.start_world.y;
            let orig = sess.original_bounds;
            let min_size = (12.0 / self.ui.camera.zoom).max(4.0);
            let mut b = orig;
            match sess.mode {
                AreaEditMode::Move => {
                    b.min_x = orig.min_x + dx;
                    b.max_x = orig.max_x + dx;
                    b.min_y = orig.min_y + dy;
                    b.max_y = orig.max_y + dy;
                }
                AreaEditMode::ResizeTL => {
                    b.min_x = (orig.min_x + dx).min(orig.max_x - min_size);
                    b.min_y = (orig.min_y + dy).min(orig.max_y - min_size);
                }
                AreaEditMode::ResizeTR => {
                    b.max_x = (orig.max_x + dx).max(orig.min_x + min_size);
                    b.min_y = (orig.min_y + dy).min(orig.max_y - min_size);
                }
                AreaEditMode::ResizeBR => {
                    b.max_x = (orig.max_x + dx).max(orig.min_x + min_size);
                    b.max_y = (orig.max_y + dy).max(orig.min_y + min_size);
                }
                AreaEditMode::ResizeBL => {
                    b.min_x = (orig.min_x + dx).min(orig.max_x - min_size);
                    b.max_y = (orig.max_y + dy).max(orig.min_y + min_size);
                }
                AreaEditMode::ResizeLeft => {
                    b.min_x = (orig.min_x + dx).min(orig.max_x - min_size);
                }
                AreaEditMode::ResizeRight => {
                    b.max_x = (orig.max_x + dx).max(orig.min_x + min_size);
                }
                AreaEditMode::ResizeTop => {
                    b.min_y = (orig.min_y + dy).min(orig.max_y - min_size);
                }
                AreaEditMode::ResizeBottom => {
                    b.max_y = (orig.max_y + dy).max(orig.min_y + min_size);
                }
            }
            sess.current_bounds = b;
            sess.changed = true;
            return;
        }
        self.update_area_draft(world_pt);
    }

    pub fn area_pointer_up(&mut self) {
        if let Some(sess) = self.area_edit_session.take() {
            if sess.changed && sess.current_bounds != sess.original_bounds {
                match self
                    .store
                    .update_area_bounds(sess.area_id, sess.current_bounds)
                {
                    Ok(Some(updated)) => {
                        self.upsert_area_local(updated);
                    }
                    Ok(None) => {}
                    Err(err) => {
                        self.set_status(format!("Resize area failed: {err}"));
                    }
                }
            }
            return;
        }
        self.finish_area_draft();
    }

    pub fn begin_area_draft(&mut self, world_pt: Point) {
        self.active_area_draft = Some((world_pt, world_pt));
    }

    pub fn update_area_draft(&mut self, world_pt: Point) {
        if let Some((start, _)) = self.active_area_draft {
            self.active_area_draft = Some((start, world_pt));
        }
    }

    pub fn finish_area_draft(&mut self) -> Option<CanvasArea> {
        let (a, b) = self.active_area_draft.take()?;
        let bounds = Aabb {
            min_x: a.x.min(b.x),
            min_y: a.y.min(b.y),
            max_x: a.x.max(b.x),
            max_y: a.y.max(b.y),
        };
        let min_world = 10.0 / self.ui.camera.zoom;
        if bounds.width() < min_world || bounds.height() < min_world {
            return None;
        }
        let default_name = format!("Area {}", self.areas.len() + 1);
        match self.store.add_area(default_name, bounds) {
            Ok(area) => {
                self.selected_area = Some(area.id);
                self.doc_settings.sidebar_open = true;
                self.doc_settings.sidebar_tab = SidebarTab::Areas;
                let _ = self.store.save_document_settings(&self.doc_settings);
                self.status_message = Some(format!("Created {}", area.name));
                self.areas.push(area.clone());
                Some(area)
            }
            Err(err) => {
                self.status_message = Some(format!("Failed to create area: {err}"));
                None
            }
        }
    }

    pub fn rename_area(&mut self, id: AreaId, new_name: String) {
        let trimmed = new_name.trim().to_string();
        if trimmed.is_empty() {
            return;
        }
        if let Ok(Some(updated)) = self.store.rename_area(id, trimmed) {
            self.upsert_area_local(updated);
        }
    }

    pub fn toggle_area_visible(&mut self, id: AreaId) {
        let next = self
            .areas
            .iter()
            .find(|a| a.id == id)
            .map(|a| !a.visible)
            .unwrap_or(true);
        if let Ok(Some(updated)) = self.store.set_area_visible(id, next) {
            self.upsert_area_local(updated);
        }
    }

    pub fn set_area_include_partial(&mut self, id: AreaId, include_partial: bool) {
        if let Ok(Some(updated)) = self.store.set_area_include_partial(id, include_partial) {
            self.upsert_area_local(updated);
        }
    }

    pub fn delete_area(&mut self, id: AreaId) {
        if let Ok(true) = self.store.delete_area(id) {
            self.areas.retain(|a| a.id != id);
            if self.selected_area == Some(id) {
                self.selected_area = None;
            }
        }
    }

    /// Selects `id` and returns its world-space center for animated panning
    /// (preserving the current zoom level).
    pub fn area_focus_target(&mut self, id: AreaId) -> Option<(f64, f64)> {
        let area = self.areas.iter().find(|a| a.id == id)?;
        self.selected_area = Some(id);
        Some((
            (area.bounds.min_x + area.bounds.max_x) * 0.5,
            (area.bounds.min_y + area.bounds.max_y) * 0.5,
        ))
    }

    pub fn export_area_svg_to_path(&mut self, id: AreaId, path: &Path) -> Result<(), String> {
        let Some(area) = self.areas.iter().find(|a| a.id == id).cloned() else {
            return Err("Area not found".into());
        };
        self.export_svg_to_path(path, Some(area.bounds), area.include_partial)?;
        let path_str = path.to_string_lossy().to_string();
        if let Ok(Some(updated)) = self.store.set_area_last_export_path(id, &path_str) {
            self.upsert_area_local(updated);
        }
        self.status_message = Some(format!(
            "Exported \"{}\" → {}",
            area.name,
            path.file_name()
                .and_then(|n| n.to_str())
                .unwrap_or(&path_str)
        ));
        Ok(())
    }

    pub fn quick_export_area(&mut self, id: AreaId) -> Result<bool, String> {
        let saved = self
            .areas
            .iter()
            .find(|a| a.id == id)
            .and_then(|a| a.last_export_path.clone());
        let Some(path_str) = saved else {
            return Ok(false);
        };
        self.export_area_svg_to_path(id, Path::new(&path_str))?;
        Ok(true)
    }

    fn upsert_area_local(&mut self, area: CanvasArea) {
        if let Some(existing) = self.areas.iter_mut().find(|a| a.id == area.id) {
            *existing = area;
        } else {
            self.areas.push(area);
        }
    }

    // -------------------------------------------------------------------------
    // Undo / Redo & Timeline Explorer
    // -------------------------------------------------------------------------

    pub fn list_timeline(&self) -> (i64, Vec<TimelineEntry>) {
        self.store.list_timeline().unwrap_or((0, Vec::new()))
    }

    pub fn jump_to_op(&mut self, target_op_id: i64) -> bool {
        self.selected_elements.clear();
        self.transform_session = None;
        match self.store.jump_to_op(target_op_id) {
            Ok(deltas) => {
                if deltas.is_empty() {
                    return false;
                }
                for d in deltas {
                    self.apply_history_delta(d);
                }
                true
            }
            Err(err) => {
                self.status_message = Some(format!("Timeline jump failed: {err}"));
                false
            }
        }
    }

    pub fn undo(&mut self) -> bool {
        self.selected_elements.clear();
        self.transform_session = None;
        match self.store.undo() {
            Ok(Some(delta)) => {
                self.apply_history_delta(delta);
                true
            }
            Ok(None) => false,
            Err(err) => {
                self.status_message = Some(format!("Undo failed: {err}"));
                false
            }
        }
    }

    pub fn redo(&mut self) -> bool {
        self.selected_elements.clear();
        self.transform_session = None;
        match self.store.redo() {
            Ok(Some(delta)) => {
                self.apply_history_delta(delta);
                true
            }
            Ok(None) => false,
            Err(err) => {
                self.status_message = Some(format!("Redo failed: {err}"));
                false
            }
        }
    }

    fn apply_history_delta(&mut self, delta: HistoryDelta) {
        match delta {
            HistoryDelta::UpsertElements(elems) => {
                for elem in elems {
                    let id = elem.id();
                    if let Some(old) = self.elements.get(&id) {
                        let old_b = old.bounds();
                        self.spatial.remove(id, old_b);
                        self.invalidate_chunks_for_bounds(&old_b);
                    }
                    let bounds = elem.bounds();
                    match &elem {
                        Element::Stroke(s) => {
                            if let Some(path) = bezpath_to_gsk(&s.outline()) {
                                self.path_cache.insert(id, path);
                            }
                        }
                        Element::Fill(f) => {
                            if let Some(path) = bezpath_to_gsk(&f.outline()) {
                                self.path_cache.insert(id, path);
                            }
                        }
                        Element::Asset(_) => {}
                    }
                    self.spatial.insert(id, bounds);
                    self.invalidate_chunks_for_bounds(&bounds);
                    self.elements.insert(id, elem);
                }
            }
            HistoryDelta::RemoveElements(removed) => {
                for (id, bounds) in removed {
                    self.spatial.remove(id, bounds);
                    self.elements.remove(&id);
                    self.path_cache.remove(&id);
                    self.selected_elements.remove(&id);
                    self.invalidate_chunks_for_bounds(&bounds);
                }
            }
            HistoryDelta::PatchElements { removed, upserted } => {
                for (id, bounds) in removed {
                    self.spatial.remove(id, bounds);
                    self.elements.remove(&id);
                    self.path_cache.remove(&id);
                    self.selected_elements.remove(&id);
                    self.invalidate_chunks_for_bounds(&bounds);
                }
                for elem in upserted {
                    let id = elem.id();
                    if let Some(old) = self.elements.get(&id) {
                        let old_b = old.bounds();
                        self.spatial.remove(id, old_b);
                        self.invalidate_chunks_for_bounds(&old_b);
                    }
                    let bounds = elem.bounds();
                    match &elem {
                        Element::Stroke(s) => {
                            if let Some(path) = bezpath_to_gsk(&s.outline()) {
                                self.path_cache.insert(id, path);
                            }
                        }
                        Element::Fill(f) => {
                            if let Some(path) = bezpath_to_gsk(&f.outline()) {
                                self.path_cache.insert(id, path);
                            }
                        }
                        Element::Asset(_) => {}
                    }
                    self.spatial.insert(id, bounds);
                    self.invalidate_chunks_for_bounds(&bounds);
                    self.elements.insert(id, elem);
                }
            }
            HistoryDelta::PaletteUpdated { slot, color } => {
                self.palette.set(slot, color);
            }
            HistoryDelta::PaletteReplaced(palette) => {
                self.palette = palette;
            }
            HistoryDelta::UpsertArea(area) => {
                self.upsert_area_local(area);
            }
            HistoryDelta::RemoveArea(id) => {
                self.areas.retain(|a| a.id != id);
                if self.selected_area == Some(id) {
                    self.selected_area = None;
                }
            }
            HistoryDelta::Batch(deltas) => {
                for d in deltas {
                    self.apply_history_delta(d);
                }
            }
        }
    }

    // -------------------------------------------------------------------------
    // Asset Import & SVG Export
    // -------------------------------------------------------------------------

    pub fn import_asset_from_path(
        &mut self,
        path: &Path,
        viewport_w: f64,
        viewport_h: f64,
    ) -> Result<AssetPlacement, String> {
        let imported = import_file(path).map_err(|e| e.to_string())?;
        let label = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("asset");
        self.place_imported_asset(imported, label, viewport_w, viewport_h)
    }

    /// Imports raw raster image bytes (e.g. PNG bytes pasted from the Wayland clipboard).
    pub fn import_image_bytes(
        &mut self,
        bytes: Vec<u8>,
        label: &str,
        viewport_w: f64,
        viewport_h: f64,
    ) -> Result<AssetPlacement, String> {
        let imported = import_raster_bytes(bytes).map_err(|e| e.to_string())?;
        self.place_imported_asset(imported, label, viewport_w, viewport_h)
    }

    fn place_imported_asset(
        &mut self,
        imported: es_io::ImportedAsset,
        label: &str,
        viewport_w: f64,
        viewport_h: f64,
    ) -> Result<AssetPlacement, String> {
        let hash = self
            .store
            .put_asset(
                imported.kind,
                &imported.mime,
                imported.width,
                imported.height,
                &imported.data,
            )
            .map_err(|e| e.to_string())?;

        let max_world_w = (viewport_w * 0.55 / self.ui.camera.zoom).max(64.0);
        let max_world_h = (viewport_h * 0.55 / self.ui.camera.zoom).max(64.0);
        let scale = (max_world_w / imported.width)
            .min(max_world_h / imported.height)
            .min(1.0 / self.ui.camera.zoom.max(0.1))
            .max(0.05);
        let w = imported.width * scale;
        let h = imported.height * scale;
        let x = self.ui.camera.center_x - w * 0.5;
        let y = self.ui.camera.center_y - h * 0.5;

        let placement = self
            .store
            .add_asset_placement(hash, imported.kind, x, y, w, h)
            .map_err(|e| e.to_string())?;
        let elem = Element::Asset(placement.clone());
        self.spatial.insert(placement.id, placement.bounds());
        self.elements.insert(placement.id, elem);
        self.set_status(format!("Imported {label}"));
        Ok(placement)
    }

    /// Exports transparent SVG artwork (no background, no grid, no area boxes).
    pub fn export_svg_to_path(
        &mut self,
        path: &Path,
        view_box: Option<Aabb>,
        include_partial: bool,
    ) -> Result<(), String> {
        let elements: Vec<Element> = self.elements.values().cloned().collect();
        let options = SvgExportOptions {
            view_box,
            margin: 24.0,
            include_partial,
        };
        let store = &self.store;
        let svg = export_svg(&elements, &options, |hash| {
            store
                .get_asset(hash)
                .ok()
                .flatten()
                .map(|a| (a.kind, a.mime, a.data))
        });
        std::fs::write(path, svg).map_err(|e| e.to_string())?;
        self.status_message = Some(format!(
            "Exported SVG to {}",
            path.file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("drawing.svg")
        ));
        Ok(())
    }

    pub fn texture_for_asset(
        &mut self,
        asset: &AssetPlacement,
        screen_px_extent: f64,
    ) -> Option<gdk::MemoryTexture> {
        let lod = match asset.kind {
            AssetKind::Image => 0,
            AssetKind::Svg => {
                let desired = (screen_px_extent.ceil() as u32).clamp(256, 2048);
                desired.next_power_of_two().min(2048)
            }
        };

        let key = (asset.asset_hash.clone(), lod);
        if let Some(tex) = self.texture_cache.get(&key) {
            return Some(tex.clone());
        }

        let stored = self.store.get_asset(&asset.asset_hash).ok()??;
        let rgba = match stored.kind {
            AssetKind::Image => decode_image_rgba(&stored.data).ok()?,
            AssetKind::Svg => {
                let aspect = (stored.height / stored.width.max(1.0)).clamp(0.05, 20.0);
                let (tw, th) = if aspect >= 1.0 {
                    (((lod as f64) / aspect).round() as u32, lod)
                } else {
                    (lod, ((lod as f64) * aspect).round() as u32)
                };
                rasterize_svg_rgba(&stored.data, tw.max(1), th.max(1)).ok()?
            }
        };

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
        self.texture_cache.insert(key, tex.clone());
        Some(tex)
    }

    pub fn stroke_path(&mut self, stroke: &Stroke) -> Option<gsk::Path> {
        if let Some(p) = self.path_cache.get(&stroke.id) {
            return Some(p.clone());
        }
        let path = bezpath_to_gsk(&stroke.outline())?;
        self.path_cache.insert(stroke.id, path.clone());
        Some(path)
    }

    pub fn fill_path(&mut self, fill: &FillShape) -> Option<gsk::Path> {
        if let Some(p) = self.path_cache.get(&fill.id) {
            return Some(p.clone());
        }
        let path = bezpath_to_gsk(&fill.outline())?;
        self.path_cache.insert(fill.id, path.clone());
        Some(path)
    }

    pub fn camera(&self) -> Camera {
        self.ui.camera
    }
}

fn tool_kind_to_canvas_tool(kind: ToolKind) -> CanvasTool {
    match kind {
        ToolKind::Pen => CanvasTool::Pen,
        ToolKind::Brush => CanvasTool::Brush,
        ToolKind::Calligraphy => CanvasTool::Calligraphy,
    }
}

pub fn bezpath_to_gsk(bez: &kurbo::BezPath) -> Option<gsk::Path> {
    if bez.elements().is_empty() {
        return None;
    }
    let builder = gsk::PathBuilder::new();
    for el in bez.elements() {
        match *el {
            PathEl::MoveTo(p) => builder.move_to(p.x as f32, p.y as f32),
            PathEl::LineTo(p) => builder.line_to(p.x as f32, p.y as f32),
            PathEl::QuadTo(p1, p2) => {
                builder.quad_to(p1.x as f32, p1.y as f32, p2.x as f32, p2.y as f32)
            }
            PathEl::CurveTo(p1, p2, p3) => builder.cubic_to(
                p1.x as f32,
                p1.y as f32,
                p2.x as f32,
                p2.y as f32,
                p3.x as f32,
                p3.y as f32,
            ),
            PathEl::ClosePath => builder.close(),
        }
    }
    Some(builder.to_path())
}
