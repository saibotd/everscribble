// SPDX-License-Identifier: ISC

mod schema;

use std::cell::Cell;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use es_core::{
    Aabb, AreaId, AssetKind, AssetPlacement, Camera, CanvasArea, Color, DocumentSettings,
    ERASER_DEFAULT_WIDTH, ERASER_MAX_WIDTH, ERASER_MIN_WIDTH, Element, ElementId,
    FILL_DEFAULT_GAP_CLOSE, FILL_MAX_GAP_CLOSE, FILL_MIN_GAP_CLOSE, FillShade, FillShape, Palette,
    Stroke, StrokePoint, StrokeStyle, ToolKind,
};
use directories::ProjectDirs;
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde::{Deserialize, Serialize};
use thiserror::Error;

pub const DOC_EXT: &str = "escr";
pub const LEGACY_DOODLE_EXT: &str = "doodle";

/// Maximum number of undoable history entries (atomic ops + checkpoints) retained per document.
pub const MAX_HISTORY_OPS: usize = 500;
/// Maximum combined byte size of serialized `history_ops` payloads retained per document
/// (prevents `.escr` bloat from large `ReplaceElements` transforms).
pub const MAX_HISTORY_BYTES: usize = 16 * 1024 * 1024;
/// Minimum number of most-recent entries always preserved even if their combined
/// payload exceeds `MAX_HISTORY_BYTES`.
pub const MIN_GUARANTEED_HISTORY_OPS: usize = 25;
/// Number of most-recent operations kept at 1:1 full resolution before staggered coalescing.
pub const RECENT_FULL_RES_OPS: usize = 100;
/// Number of 1-step ops merged into a medium-resolution checkpoint.
pub const MEDIUM_TIER_GROUP: usize = 10;
/// Number of medium-resolution checkpoints kept before merging into deep checkpoints.
pub const MEDIUM_TIER_BUCKETS: usize = 40;
/// Number of medium-resolution checkpoints merged into one deep checkpoint (5 × 10 = 50 steps).
pub const DEEP_TIER_GROUP: usize = 5;

static WORKING_SEQ: AtomicU64 = AtomicU64::new(0);

/// Returns `true` if `path` has the native `.escr` extension (or the legacy `.doodle` extension).
pub fn is_document_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| e.eq_ignore_ascii_case(DOC_EXT) || e.eq_ignore_ascii_case(LEGACY_DOODLE_EXT))
        .unwrap_or(false)
}

#[derive(Debug, Error)]
pub enum StoreError {
    #[error("SQLite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("Serialization error: {0}")]
    Codec(#[from] postcard::Error),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

pub type Result<T> = std::result::Result<T, StoreError>;

/// Persisted UI/camera preferences restored per `.escr` document.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UiState {
    pub camera: Camera,
    pub active_tool: ToolKind,
    pub active_slot: usize,
    pub pen_width: f64,
    pub brush_width: f64,
    pub calligraphy_width: f64,
}

impl Default for UiState {
    fn default() -> Self {
        Self {
            camera: Camera::default(),
            active_tool: ToolKind::Pen,
            active_slot: 0,
            pen_width: ToolKind::Pen.default_width(),
            brush_width: ToolKind::Brush.default_width(),
            calligraphy_width: ToolKind::Calligraphy.default_width(),
        }
    }
}

/// Content-addressed imported asset stored in SQLite.
#[derive(Debug, Clone)]
pub struct StoredAsset {
    pub hash: String,
    pub kind: AssetKind,
    pub mime: String,
    pub width: f64,
    pub height: f64,
    pub data: Vec<u8>,
}

/// Specification for a newly created fill piece in `apply_erase_carve` or `apply_shade_fills`.
#[derive(Debug, Clone)]
pub struct NewFillSpec {
    pub color: Color,
    pub contours: Vec<Vec<[f64; 2]>>,
    pub z_order: i64,
    pub shade: Option<FillShade>,
}

/// Result returned by `DocumentStore::apply_erase_carve`.
#[derive(Debug, Clone)]
pub struct EraseCarveResult {
    pub removed: Vec<(ElementId, Aabb)>,
    pub added: Vec<Element>,
}

/// Summary row for the Timeline Explorer sidebar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimelineEntry {
    pub op_id: i64,
    pub created_at_ms: i64,
    pub label: String,
    pub is_current: bool,
    pub is_future: bool,
}

/// Persistent undo/redo operation recorded in `history_ops`.
#[derive(Debug, Clone, Serialize, Deserialize)]
enum HistoryOp {
    AddElement {
        id: ElementId,
    },
    DeleteElements {
        ids: Vec<ElementId>,
    },
    TransformAsset {
        id: ElementId,
        old_rect: [f64; 4],
        new_rect: [f64; 4],
    },
    UpdatePalette {
        slot: u8,
        old_rgba: u32,
        new_rgba: u32,
    },
    ReplacePalette {
        old_slots: [u32; 6],
        new_slots: [u32; 6],
    },
    AddArea {
        id: AreaId,
    },
    DeleteArea {
        id: AreaId,
    },
    RenameArea {
        id: AreaId,
        old_name: String,
        new_name: String,
    },
    UpdateAreaBounds {
        id: AreaId,
        old_rect: [f64; 4],
        new_rect: [f64; 4],
    },
    ReplaceElements {
        before: Vec<Element>,
        after: Vec<Element>,
    },
    /// Atomic real-life eraser carve: soft-deletes `removed_ids` and activates
    /// the surviving carved vector `added_ids`.
    EraseCarve {
        removed_ids: Vec<ElementId>,
        added_ids: Vec<ElementId>,
    },
    /// Atomic Darken / Brighten brush application onto existing filled regions.
    ShadeFills {
        darken: bool,
        removed_ids: Vec<ElementId>,
        added_ids: Vec<ElementId>,
    },
    /// Staggered-resolution checkpoint coalescing multiple older consecutive ops.
    /// Appended at the end of the enum for full postcard backwards-compatibility.
    Batch {
        step_count: u32,
        ops: Vec<HistoryOp>,
    },
}

/// Incremental change emitted after `undo()`, `redo()`, or `jump_to_op()` so
/// the UI/renderer updates in place without reloading the entire canvas.
#[derive(Debug, Clone)]
pub enum HistoryDelta {
    UpsertElements(Vec<Element>),
    RemoveElements(Vec<(ElementId, Aabb)>),
    PatchElements {
        removed: Vec<(ElementId, Aabb)>,
        upserted: Vec<Element>,
    },
    PaletteUpdated { slot: usize, color: Color },
    PaletteReplaced(Palette),
    UpsertArea(CanvasArea),
    RemoveArea(AreaId),
    Batch(Vec<HistoryDelta>),
}

pub struct DocumentStore {
    conn: Connection,
    /// Target user `.escr` path on disk (or untitled scratch path).
    db_path: Option<PathBuf>,
    /// Cached working copy in `~/.cache/everscribble/working/` where SQLite runs
    /// in WAL mode so `-wal` and `-shm` sidecars never clutter the user's folder.
    working_path: Option<PathBuf>,
    is_untitled: bool,
    autosave: bool,
    /// Unsaved user edits when `autosave == false` (controls `*` in title bar).
    dirty: bool,
    /// Whether `working_path` has changes not yet flushed to `db_path`.
    pending_flush: Cell<bool>,
}

impl Drop for DocumentStore {
    fn drop(&mut self) {
        if self.autosave && self.pending_flush.get() {
            let _ = self.flush_to_target();
        }
        // Close the working-copy SQLite handle before removing its temp files.
        if let Ok(dummy) = Connection::open_in_memory() {
            let old = std::mem::replace(&mut self.conn, dummy);
            drop(old);
        }
        if let Some(ref wp) = self.working_path {
            let _ = std::fs::remove_file(wp);
            let _ = std::fs::remove_file(wal_sidecar(wp, "-wal"));
            let _ = std::fs::remove_file(wal_sidecar(wp, "-shm"));
        }
    }
}

impl DocumentStore {
    pub fn open_startup(cli_path: Option<&Path>) -> Result<Self> {
        let autosave = load_autosave_pref();
        let mut store = if let Some(p) = cli_path {
            let s = Self::open_path(p)?;
            remember_last_opened(p);
            s
        } else if let Some(last) = load_last_opened()
            && last.exists()
        {
            let s = Self::open_path(&last)?;
            remember_last_opened(&last);
            s
        } else {
            let dir = data_dir();
            std::fs::create_dir_all(&dir)?;
            let untitled = dir.join(format!("untitled.{DOC_EXT}"));
            if !untitled.exists() {
                let legacy_candidates = [
                    Some(dir.join(format!("untitled.{LEGACY_DOODLE_EXT}"))),
                    legacy_data_dir().map(|d| d.join(format!("untitled.{LEGACY_DOODLE_EXT}"))),
                ];
                if let Some(legacy) = legacy_candidates
                    .into_iter()
                    .flatten()
                    .find(|p| p.exists())
                {
                    let _ = std::fs::copy(&legacy, &untitled);
                }
            }
            let mut s = Self::open_path(&untitled)?;
            s.is_untitled = true;
            s
        };
        if !autosave {
            store.set_autosave(false)?;
        }
        Ok(store)
    }

    pub fn create_new_untitled(autosave: bool) -> Result<Self> {
        let dir = data_dir().join("scratch");
        std::fs::create_dir_all(&dir)?;
        let path = dir.join(format!("untitled-{}.{DOC_EXT}", now_ms()));
        let mut store = Self::open_path(&path)?;
        store.is_untitled = true;
        if !autosave {
            store.set_autosave(false)?;
        }
        Ok(store)
    }

    pub fn open_path(path: impl AsRef<Path>) -> Result<Self> {
        Self::open_path_with_autosave(path, true)
    }

    pub fn open_path_with_autosave(path: impl AsRef<Path>, autosave: bool) -> Result<Self> {
        let path = path.as_ref().to_path_buf();
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }

        let (working_path, existed) = prepare_working_copy(&path)?;
        let conn = match Connection::open(&working_path) {
            Ok(c) => c,
            Err(err) => {
                let _ = std::fs::remove_file(&working_path);
                return Err(err.into());
            }
        };
        if let Err(err) = schema::init_connection(&conn) {
            drop(conn);
            let _ = std::fs::remove_file(&working_path);
            let _ = std::fs::remove_file(wal_sidecar(&working_path, "-wal"));
            let _ = std::fs::remove_file(wal_sidecar(&working_path, "-shm"));
            return Err(err);
        }

        if !existed {
            // Create the clean single-file `.escr` on disk immediately (no -wal/-shm).
            vacuum_into_atomic(&conn, &path)?;
        }

        Ok(Self {
            conn,
            db_path: Some(path),
            working_path: Some(working_path),
            is_untitled: false,
            autosave,
            dirty: false,
            pending_flush: Cell::new(false),
        })
    }

    pub fn open_in_memory() -> Result<Self> {
        let conn = Connection::open_in_memory()?;
        schema::init_connection(&conn)?;
        Ok(Self {
            conn,
            db_path: None,
            working_path: None,
            is_untitled: true,
            autosave: true,
            dirty: false,
            pending_flush: Cell::new(false),
        })
    }

    pub fn db_path(&self) -> Option<&Path> {
        self.db_path.as_deref()
    }

    pub fn is_untitled(&self) -> bool {
        self.is_untitled
    }

    pub fn autosave(&self) -> bool {
        self.autosave
    }

    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    pub fn display_name(&self) -> String {
        let base = if self.is_untitled {
            "Untitled.escr".to_string()
        } else {
            self.db_path
                .as_deref()
                .and_then(|p| p.file_name())
                .and_then(|n| n.to_str())
                .unwrap_or("Untitled.escr")
                .to_string()
        };
        if self.dirty {
            format!("*{base}")
        } else {
            base
        }
    }

    pub fn raw_filename(&self) -> String {
        if self.is_untitled {
            "Untitled.escr".to_string()
        } else {
            self.db_path
                .as_deref()
                .and_then(|p| p.file_name())
                .and_then(|n| n.to_str())
                .unwrap_or("Untitled.escr")
                .to_string()
        }
    }

    /// Returns `true` when Autosave is enabled and the cached working copy has
    /// changes waiting to be flushed to the target `.escr` file.
    pub fn needs_autosave_flush(&self) -> bool {
        self.autosave && self.pending_flush.get() && self.db_path.is_some()
    }

    /// Toggles live autosave ON/OFF.
    /// All sessions operate on a cached WAL working copy in `~/.cache/everscribble/working/`
    /// so `-wal` and `-shm` sidecars never appear in the user's folder.
    /// - Turning OFF: flushes any pending autosaved edits into `db_path` first, then
    ///   stops automatic flushing until explicit `Save`.
    /// - Turning ON: flushes any pending working-copy changes into `db_path` and
    ///   resumes automatic flushing.
    pub fn set_autosave(&mut self, enabled: bool) -> Result<()> {
        save_autosave_pref(enabled);
        if self.autosave == enabled {
            return Ok(());
        }
        if !enabled {
            if self.pending_flush.get() {
                self.flush_to_target()?;
            }
            self.autosave = false;
            self.dirty = false;
        } else {
            if self.dirty || self.pending_flush.get() {
                self.flush_to_target()?;
            }
            self.autosave = true;
            self.dirty = false;
        }
        Ok(())
    }

    /// Atomically flushes the cached working copy into the target `.escr` file
    /// as a clean single-file SQLite database (no `-wal` or `-shm` sidecars).
    fn flush_to_target(&self) -> Result<()> {
        if let Some(ref target) = self.db_path
            && self.working_path.is_some()
        {
            vacuum_into_atomic(&self.conn, target)?;
        }
        self.pending_flush.set(false);
        Ok(())
    }

    /// Flushes pending working-copy changes to `db_path` if Autosave is enabled.
    /// Returns `Ok(true)` if a flush was performed.
    pub fn flush_if_autosave(&self) -> Result<bool> {
        if !self.needs_autosave_flush() {
            return Ok(false);
        }
        self.flush_to_target()?;
        Ok(true)
    }

    /// Persists changes to the backing `.escr` file via an atomic `VACUUM INTO`.
    pub fn save_to_disk(&mut self) -> Result<()> {
        self.flush_to_target()?;
        self.dirty = false;
        Ok(())
    }

    /// Checkpoints the working-copy WAL and, when Autosave is enabled, flushes
    /// any pending changes cleanly to the target `.escr` file.
    pub fn checkpoint_wal(&self) -> Result<()> {
        self.conn
            .execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")?;
        if self.needs_autosave_flush() {
            self.flush_to_target()?;
        }
        Ok(())
    }

    /// Atomically saves a clean, compacted copy of this database to `dest_path`
    /// using SQLite `VACUUM INTO`, then returns a `DocumentStore` pointing at `dest_path`
    /// (preserving the current `autosave` setting).
    pub fn save_as(mut self, dest_path: impl AsRef<Path>) -> Result<Self> {
        let mut dest = dest_path.as_ref().to_path_buf();
        if dest.extension().is_none() {
            dest.set_extension(DOC_EXT);
        }
        if let Some(parent) = dest.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }

        if self.db_path.as_deref() == Some(dest.as_path()) {
            self.save_to_disk()?;
            remember_last_opened(&dest);
            self.is_untitled = false;
            return Ok(self);
        }

        vacuum_into_atomic(&self.conn, &dest)?;
        remember_last_opened(&dest);

        if self.working_path.is_none() {
            let autosave = self.autosave;
            drop(self);
            return Self::open_path_with_autosave(dest, autosave);
        }

        self.db_path = Some(dest);
        self.is_untitled = false;
        self.dirty = false;
        self.pending_flush.set(false);
        Ok(self)
    }

    pub fn remember_as_last_opened(&self) {
        if !self.is_untitled
            && let Some(p) = self.db_path.as_deref()
        {
            remember_last_opened(p);
        }
    }

    fn mark_mutated(&mut self) {
        self.pending_flush.set(true);
        if !self.autosave {
            self.dirty = true;
        }
    }

    // -------------------------------------------------------------------------
    // Palette & Document Settings
    // -------------------------------------------------------------------------

    pub fn load_palette(&self) -> Result<Palette> {
        let mut palette = Palette::default();
        let mut stmt = self
            .conn
            .prepare("SELECT slot, rgba FROM palette ORDER BY slot ASC")?;
        let rows = stmt.query_map([], |row| {
            let slot: i64 = row.get(0)?;
            let rgba: i64 = row.get(1)?;
            Ok((slot as usize, Color::from_u32(rgba as u32)))
        })?;
        for r in rows {
            let (slot, color) = r?;
            palette.set(slot, color);
        }
        Ok(palette)
    }

    pub fn load_document_settings(&self) -> Result<DocumentSettings> {
        let blob: Option<Vec<u8>> = self
            .conn
            .query_row(
                "SELECT value FROM meta WHERE key = 'doc_settings'",
                [],
                |r| r.get(0),
            )
            .optional()?;
        match blob {
            Some(bytes) => Ok(postcard::from_bytes(&bytes).unwrap_or_default()),
            None => Ok(DocumentSettings::default()),
        }
    }

    pub fn save_document_settings(&mut self, settings: &DocumentSettings) -> Result<()> {
        let bytes = postcard::to_allocvec(settings)?;
        self.conn.execute(
            "INSERT INTO meta (key, value) VALUES ('doc_settings', ?1)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![bytes],
        )?;
        self.mark_mutated();
        Ok(())
    }

    pub fn load_ui_state(&self) -> Result<UiState> {
        let blob: Option<Vec<u8>> = self
            .conn
            .query_row("SELECT value FROM meta WHERE key = 'ui_state'", [], |r| {
                r.get(0)
            })
            .optional()?;
        match blob {
            Some(bytes) => Ok(postcard::from_bytes(&bytes).unwrap_or_default()),
            None => Ok(UiState::default()),
        }
    }

    pub fn save_ui_state(&self, state: &UiState) -> Result<()> {
        let bytes = postcard::to_allocvec(state)?;
        self.conn.execute(
            "INSERT INTO meta (key, value) VALUES ('ui_state', ?1)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![bytes],
        )?;
        self.pending_flush.set(true);
        Ok(())
    }

    /// Loads the persisted eraser width from `meta` (stored separately from `ui_state`
    /// to remain 100% backwards-compatible with existing `.escr` files).
    pub fn load_eraser_width(&self) -> f64 {
        let blob: Option<Vec<u8>> = self
            .conn
            .query_row(
                "SELECT value FROM meta WHERE key = 'eraser_width'",
                [],
                |r| r.get(0),
            )
            .optional()
            .ok()
            .flatten();
        match blob {
            Some(bytes) => postcard::from_bytes::<f64>(&bytes)
                .map(|w| w.clamp(ERASER_MIN_WIDTH, ERASER_MAX_WIDTH))
                .unwrap_or(ERASER_DEFAULT_WIDTH),
            None => ERASER_DEFAULT_WIDTH,
        }
    }

    pub fn save_eraser_width(&self, width: f64) -> Result<()> {
        let clamped = width.clamp(ERASER_MIN_WIDTH, ERASER_MAX_WIDTH);
        let bytes = postcard::to_allocvec(&clamped)?;
        self.conn.execute(
            "INSERT INTO meta (key, value) VALUES ('eraser_width', ?1)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![bytes],
        )?;
        self.pending_flush.set(true);
        Ok(())
    }

    pub fn load_darken_width(&self) -> f64 {
        self.load_brush_meta_width("darken_width")
    }

    pub fn save_darken_width(&self, width: f64) -> Result<()> {
        self.save_brush_meta_width("darken_width", width)
    }

    pub fn load_brighten_width(&self) -> f64 {
        self.load_brush_meta_width("brighten_width")
    }

    pub fn save_brighten_width(&self, width: f64) -> Result<()> {
        self.save_brush_meta_width("brighten_width", width)
    }

    pub fn load_fill_gap_close(&self) -> f64 {
        let blob: Option<Vec<u8>> = self
            .conn
            .query_row(
                "SELECT value FROM meta WHERE key = 'fill_gap_close'",
                [],
                |r| r.get(0),
            )
            .optional()
            .ok()
            .flatten();
        match blob {
            Some(bytes) => postcard::from_bytes::<f64>(&bytes)
                .map(|w| w.clamp(FILL_MIN_GAP_CLOSE, FILL_MAX_GAP_CLOSE))
                .unwrap_or(FILL_DEFAULT_GAP_CLOSE),
            None => FILL_DEFAULT_GAP_CLOSE,
        }
    }

    pub fn save_fill_gap_close(&self, gap_close: f64) -> Result<()> {
        let clamped = gap_close.clamp(FILL_MIN_GAP_CLOSE, FILL_MAX_GAP_CLOSE);
        let bytes = postcard::to_allocvec(&clamped)?;
        self.conn.execute(
            "INSERT INTO meta (key, value) VALUES ('fill_gap_close', ?1)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![bytes],
        )?;
        self.pending_flush.set(true);
        Ok(())
    }

    fn load_brush_meta_width(&self, key: &str) -> f64 {
        let blob: Option<Vec<u8>> = self
            .conn
            .query_row("SELECT value FROM meta WHERE key = ?1", params![key], |r| {
                r.get(0)
            })
            .optional()
            .ok()
            .flatten();
        match blob {
            Some(bytes) => postcard::from_bytes::<f64>(&bytes)
                .map(|w| w.clamp(ToolKind::Brush.min_width(), ToolKind::Brush.max_width()))
                .unwrap_or_else(|_| ToolKind::Brush.default_width()),
            None => ToolKind::Brush.default_width(),
        }
    }

    fn save_brush_meta_width(&self, key: &str, width: f64) -> Result<()> {
        let clamped = width.clamp(ToolKind::Brush.min_width(), ToolKind::Brush.max_width());
        let bytes = postcard::to_allocvec(&clamped)?;
        self.conn.execute(
            "INSERT INTO meta (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, bytes],
        )?;
        self.pending_flush.set(true);
        Ok(())
    }

    pub fn update_palette_slot(&mut self, slot: usize, color: Color) -> Result<()> {
        if slot >= 6 {
            return Ok(());
        }
        let tx = self.conn.transaction()?;
        let old_rgba: i64 = tx.query_row(
            "SELECT rgba FROM palette WHERE slot = ?1",
            params![slot as i64],
            |r| r.get(0),
        )?;
        let new_rgba = color.to_u32();
        if old_rgba as u32 == new_rgba {
            return Ok(());
        }
        tx.execute(
            "UPDATE palette SET rgba = ?1 WHERE slot = ?2",
            params![new_rgba as i64, slot as i64],
        )?;
        truncate_redo_tail(&tx)?;
        push_history_op(
            &tx,
            &HistoryOp::UpdatePalette {
                slot: slot as u8,
                old_rgba: old_rgba as u32,
                new_rgba,
            },
        )?;
        tx.commit()?;
        self.mark_mutated();
        Ok(())
    }

    pub fn replace_palette(&mut self, new_palette: &Palette) -> Result<()> {
        let old_palette = self.load_palette()?;
        if old_palette == *new_palette {
            return Ok(());
        }
        let tx = self.conn.transaction()?;
        let mut old_slots = [0u32; 6];
        let mut new_slots = [0u32; 6];
        for i in 0..6 {
            old_slots[i] = old_palette.slots[i].to_u32();
            new_slots[i] = new_palette.slots[i].to_u32();
            tx.execute(
                "UPDATE palette SET rgba = ?1 WHERE slot = ?2",
                params![new_slots[i] as i64, i as i64],
            )?;
        }
        truncate_redo_tail(&tx)?;
        push_history_op(
            &tx,
            &HistoryOp::ReplacePalette {
                old_slots,
                new_slots,
            },
        )?;
        tx.commit()?;
        self.mark_mutated();
        Ok(())
    }

    // -------------------------------------------------------------------------
    // Elements & Assets
    // -------------------------------------------------------------------------

    pub fn load_all_active_elements(&self) -> Result<Vec<Element>> {
        let mut stmt = self.conn.prepare(
            "SELECT data FROM elements WHERE deleted = 0 ORDER BY z_order ASC, id ASC",
        )?;
        let rows = stmt.query_map([], |row| row.get::<_, Vec<u8>>(0))?;
        let mut out = Vec::new();
        for row in rows {
            let bytes = row?;
            let elem: Element = postcard::from_bytes(&bytes)?;
            out.push(elem);
        }
        Ok(out)
    }

    pub fn query_visible_elements(&self, bounds: &Aabb) -> Result<Vec<Element>> {
        let mut stmt = self.conn.prepare(
            "SELECT e.data
             FROM elements e
             INNER JOIN elements_rtree r ON e.id = r.id
             WHERE e.deleted = 0
               AND r.max_x >= ?1 AND r.min_x <= ?2
               AND r.max_y >= ?3 AND r.min_y <= ?4
             ORDER BY e.z_order ASC, e.id ASC",
        )?;
        let rows = stmt.query_map(
            params![bounds.min_x, bounds.max_x, bounds.min_y, bounds.max_y],
            |row| row.get::<_, Vec<u8>>(0),
        )?;
        let mut out = Vec::new();
        for row in rows {
            let elem: Element = postcard::from_bytes(&row?)?;
            out.push(elem);
        }
        Ok(out)
    }

    pub fn put_asset(
        &self,
        kind: AssetKind,
        mime: &str,
        width: f64,
        height: f64,
        data: &[u8],
    ) -> Result<String> {
        let hash = blake3::hash(data).to_hex().to_string();
        let kind_str = match kind {
            AssetKind::Image => "image",
            AssetKind::Svg => "svg",
        };
        self.conn.execute(
            "INSERT OR IGNORE INTO assets (hash, kind, mime, width, height, data)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![hash, kind_str, mime, width, height, data],
        )?;
        self.pending_flush.set(true);
        Ok(hash)
    }

    pub fn get_asset(&self, hash: &str) -> Result<Option<StoredAsset>> {
        self.conn
            .query_row(
                "SELECT hash, kind, mime, width, height, data FROM assets WHERE hash = ?1",
                params![hash],
                |row| {
                    let kind_str: String = row.get(1)?;
                    let kind = if kind_str == "svg" {
                        AssetKind::Svg
                    } else {
                        AssetKind::Image
                    };
                    Ok(StoredAsset {
                        hash: row.get(0)?,
                        kind,
                        mime: row.get(2)?,
                        width: row.get(3)?,
                        height: row.get(4)?,
                        data: row.get(5)?,
                    })
                },
            )
            .optional()
            .map_err(Into::into)
    }

    pub fn add_stroke(&mut self, style: StrokeStyle, points: Vec<StrokePoint>) -> Result<Stroke> {
        let tx = self.conn.transaction()?;
        truncate_redo_tail(&tx)?;
        let (id, z_order) = allocate_id_and_z(&tx)?;
        let stroke = Stroke::new(id, z_order, style, points);
        let elem = Element::Stroke(stroke.clone());
        insert_element_tx(&tx, &elem)?;
        push_history_op(&tx, &HistoryOp::AddElement { id })?;
        tx.commit()?;
        self.mark_mutated();
        Ok(stroke)
    }

    /// Inserts a vectorized filled region, optionally at an explicit `z_order`
    /// (e.g. just beneath the enclosing ink strokes so outlines stay crisp on top).
    pub fn add_fill(
        &mut self,
        color: Color,
        contours: Vec<Vec<[f64; 2]>>,
        z_order: Option<i64>,
    ) -> Result<FillShape> {
        let tx = self.conn.transaction()?;
        truncate_redo_tail(&tx)?;
        let (id, default_z) = allocate_id_and_z(&tx)?;
        let z = z_order.unwrap_or(default_z);
        let fill = FillShape::new(id, z, color, contours);
        let elem = Element::Fill(fill.clone());
        insert_element_tx(&tx, &elem)?;
        push_history_op(&tx, &HistoryOp::AddElement { id })?;
        tx.commit()?;
        self.mark_mutated();
        Ok(fill)
    }

    pub fn add_asset_placement(
        &mut self,
        asset_hash: String,
        kind: AssetKind,
        x: f64,
        y: f64,
        width: f64,
        height: f64,
    ) -> Result<AssetPlacement> {
        let tx = self.conn.transaction()?;
        truncate_redo_tail(&tx)?;
        let (id, z_order) = allocate_id_and_z(&tx)?;
        let placement = AssetPlacement {
            id,
            z_order,
            asset_hash,
            kind,
            x,
            y,
            width,
            height,
            rotation: 0.0,
        };
        let elem = Element::Asset(placement.clone());
        insert_element_tx(&tx, &elem)?;
        push_history_op(&tx, &HistoryOp::AddElement { id })?;
        tx.commit()?;
        self.mark_mutated();
        Ok(placement)
    }

    pub fn delete_elements(&mut self, ids: &[ElementId]) -> Result<Vec<(ElementId, Aabb)>> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let tx = self.conn.transaction()?;
        let mut removed = Vec::new();
        let mut actual_ids = Vec::new();
        for &id in ids {
            if let Some((elem, deleted)) = load_element_raw_tx(&tx, id)?
                && !deleted
            {
                mark_element_deleted_tx(&tx, id, true, &elem.bounds())?;
                removed.push((id, elem.bounds()));
                actual_ids.push(id);
            }
        }
        if !actual_ids.is_empty() {
            truncate_redo_tail(&tx)?;
            push_history_op(&tx, &HistoryOp::DeleteElements { ids: actual_ids })?;
        }
        tx.commit()?;
        if !removed.is_empty() {
            self.mark_mutated();
        }
        Ok(removed)
    }

    /// Atomically updates a batch of transformed elements (from the Select tool's
    /// move / resize / rotate) and records a single undoable history op.
    pub fn replace_elements(&mut self, before: Vec<Element>, after: Vec<Element>) -> Result<()> {
        if after.is_empty() {
            return Ok(());
        }
        let tx = self.conn.transaction()?;
        for elem in &after {
            update_element_tx(&tx, elem)?;
        }
        truncate_redo_tail(&tx)?;
        push_history_op(&tx, &HistoryOp::ReplaceElements { before, after })?;
        tx.commit()?;
        self.mark_mutated();
        Ok(())
    }

    /// Atomically commits a real-life eraser carve swipe: soft-deletes every
    /// original touched element in `removed_ids` and inserts all surviving carved
    /// `FillShape` pieces under one undoable op.
    pub fn apply_erase_carve(
        &mut self,
        removed_ids: &[ElementId],
        new_fills: Vec<NewFillSpec>,
    ) -> Result<EraseCarveResult> {
        if removed_ids.is_empty() && new_fills.is_empty() {
            return Ok(EraseCarveResult {
                removed: Vec::new(),
                added: Vec::new(),
            });
        }
        let tx = self.conn.transaction()?;
        let mut removed = Vec::new();
        let mut actual_removed_ids = Vec::new();
        for &id in removed_ids {
            if let Some((elem, deleted)) = load_element_raw_tx(&tx, id)?
                && !deleted
            {
                let b = elem.bounds();
                mark_element_deleted_tx(&tx, id, true, &b)?;
                removed.push((id, b));
                actual_removed_ids.push(id);
            }
        }

        let mut added = Vec::with_capacity(new_fills.len());
        let mut added_ids = Vec::with_capacity(new_fills.len());
        for spec in new_fills {
            if spec.contours.is_empty() {
                continue;
            }
            let (id, _) = allocate_id_and_z(&tx)?;
            let fill = FillShape::new_with_shade(id, spec.z_order, spec.color, spec.contours, spec.shade);
            let elem = Element::Fill(fill);
            insert_element_tx(&tx, &elem)?;
            added_ids.push(id);
            added.push(elem);
        }

        if !actual_removed_ids.is_empty() || !added_ids.is_empty() {
            truncate_redo_tail(&tx)?;
            push_history_op(
                &tx,
                &HistoryOp::EraseCarve {
                    removed_ids: actual_removed_ids,
                    added_ids,
                },
            )?;
        }
        tx.commit()?;
        if !removed.is_empty() || !added.is_empty() {
            self.mark_mutated();
        }
        Ok(EraseCarveResult { removed, added })
    }

    /// Atomically commits a Darken or Brighten brush stroke applied to filled areas:
    /// soft-deletes any fully covered fills in `removed_ids` and inserts all newly
    /// clipped shaded `FillShape` pieces under one undoable op.
    pub fn apply_shade_fills(
        &mut self,
        darken: bool,
        removed_ids: &[ElementId],
        new_fills: Vec<NewFillSpec>,
    ) -> Result<EraseCarveResult> {
        if removed_ids.is_empty() && new_fills.is_empty() {
            return Ok(EraseCarveResult {
                removed: Vec::new(),
                added: Vec::new(),
            });
        }
        let tx = self.conn.transaction()?;
        let mut removed = Vec::new();
        let mut actual_removed_ids = Vec::new();
        for &id in removed_ids {
            if let Some((elem, deleted)) = load_element_raw_tx(&tx, id)?
                && !deleted
            {
                let b = elem.bounds();
                mark_element_deleted_tx(&tx, id, true, &b)?;
                removed.push((id, b));
                actual_removed_ids.push(id);
            }
        }

        let mut added = Vec::with_capacity(new_fills.len());
        let mut added_ids = Vec::with_capacity(new_fills.len());
        for spec in new_fills {
            if spec.contours.is_empty() {
                continue;
            }
            let (id, _) = allocate_id_and_z(&tx)?;
            let fill = FillShape::new_with_shade(id, spec.z_order, spec.color, spec.contours, spec.shade);
            let elem = Element::Fill(fill);
            insert_element_tx(&tx, &elem)?;
            added_ids.push(id);
            added.push(elem);
        }

        if !actual_removed_ids.is_empty() || !added_ids.is_empty() {
            truncate_redo_tail(&tx)?;
            push_history_op(
                &tx,
                &HistoryOp::ShadeFills {
                    darken,
                    removed_ids: actual_removed_ids,
                    added_ids,
                },
            )?;
        }
        tx.commit()?;
        if !removed.is_empty() || !added.is_empty() {
            self.mark_mutated();
        }
        Ok(EraseCarveResult { removed, added })
    }

    // -------------------------------------------------------------------------
    // Named Canvas Areas
    // -------------------------------------------------------------------------

    pub fn load_areas(&self) -> Result<Vec<CanvasArea>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, name, min_x, min_y, max_x, max_y, visible, last_export_path, include_partial
             FROM areas WHERE deleted = 0 ORDER BY id ASC",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok(CanvasArea {
                id: AreaId(row.get(0)?),
                name: row.get(1)?,
                bounds: Aabb {
                    min_x: row.get(2)?,
                    min_y: row.get(3)?,
                    max_x: row.get(4)?,
                    max_y: row.get(5)?,
                },
                visible: row.get::<_, i64>(6)? != 0,
                last_export_path: row.get(7)?,
                include_partial: row.get::<_, i64>(8)? != 0,
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn add_area(&mut self, name: String, bounds: Aabb) -> Result<CanvasArea> {
        let tx = self.conn.transaction()?;
        truncate_redo_tail(&tx)?;
        let next_id: i64 = tx.query_row("SELECT COALESCE(MAX(id), 0) + 1 FROM areas", [], |r| {
            r.get(0)
        })?;
        let area = CanvasArea::normalized(
            AreaId(next_id),
            name,
            bounds.min_x,
            bounds.min_y,
            bounds.max_x,
            bounds.max_y,
        );
        tx.execute(
            "INSERT INTO areas (id, name, min_x, min_y, max_x, max_y, visible, deleted, include_partial)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, 1, 0, 1)",
            params![
                area.id.0,
                area.name,
                area.bounds.min_x,
                area.bounds.min_y,
                area.bounds.max_x,
                area.bounds.max_y
            ],
        )?;
        push_history_op(&tx, &HistoryOp::AddArea { id: area.id })?;
        tx.commit()?;
        self.mark_mutated();
        Ok(area)
    }

    pub fn rename_area(&mut self, id: AreaId, new_name: String) -> Result<Option<CanvasArea>> {
        let tx = self.conn.transaction()?;
        let Some((mut area, false)) = load_area_raw_tx(&tx, id)? else {
            return Ok(None);
        };
        if area.name == new_name {
            return Ok(Some(area));
        }
        let old_name = area.name.clone();
        area.name = new_name.clone();
        tx.execute(
            "UPDATE areas SET name = ?1 WHERE id = ?2",
            params![new_name, id.0],
        )?;
        truncate_redo_tail(&tx)?;
        push_history_op(
            &tx,
            &HistoryOp::RenameArea {
                id,
                old_name,
                new_name,
            },
        )?;
        tx.commit()?;
        self.mark_mutated();
        Ok(Some(area))
    }

    pub fn set_area_visible(&mut self, id: AreaId, visible: bool) -> Result<Option<CanvasArea>> {
        let tx = self.conn.transaction()?;
        let Some((mut area, false)) = load_area_raw_tx(&tx, id)? else {
            return Ok(None);
        };
        area.visible = visible;
        tx.execute(
            "UPDATE areas SET visible = ?1 WHERE id = ?2",
            params![if visible { 1 } else { 0 }, id.0],
        )?;
        tx.commit()?;
        self.mark_mutated();
        Ok(Some(area))
    }

    pub fn set_area_include_partial(
        &mut self,
        id: AreaId,
        include_partial: bool,
    ) -> Result<Option<CanvasArea>> {
        let tx = self.conn.transaction()?;
        let Some((mut area, false)) = load_area_raw_tx(&tx, id)? else {
            return Ok(None);
        };
        area.include_partial = include_partial;
        tx.execute(
            "UPDATE areas SET include_partial = ?1 WHERE id = ?2",
            params![if include_partial { 1 } else { 0 }, id.0],
        )?;
        tx.commit()?;
        self.mark_mutated();
        Ok(Some(area))
    }

    pub fn set_area_last_export_path(
        &mut self,
        id: AreaId,
        path: &str,
    ) -> Result<Option<CanvasArea>> {
        let tx = self.conn.transaction()?;
        let Some((mut area, false)) = load_area_raw_tx(&tx, id)? else {
            return Ok(None);
        };
        area.last_export_path = Some(path.to_string());
        tx.execute(
            "UPDATE areas SET last_export_path = ?1 WHERE id = ?2",
            params![path, id.0],
        )?;
        tx.commit()?;
        self.mark_mutated();
        Ok(Some(area))
    }

    pub fn update_area_bounds(
        &mut self,
        id: AreaId,
        new_bounds: Aabb,
    ) -> Result<Option<CanvasArea>> {
        let tx = self.conn.transaction()?;
        let Some((mut area, false)) = load_area_raw_tx(&tx, id)? else {
            return Ok(None);
        };
        let old_rect = [
            area.bounds.min_x,
            area.bounds.min_y,
            area.bounds.max_x,
            area.bounds.max_y,
        ];
        let norm = Aabb {
            min_x: new_bounds.min_x.min(new_bounds.max_x),
            min_y: new_bounds.min_y.min(new_bounds.max_y),
            max_x: new_bounds.min_x.max(new_bounds.max_x),
            max_y: new_bounds.min_y.max(new_bounds.max_y),
        };
        let new_rect = [norm.min_x, norm.min_y, norm.max_x, norm.max_y];
        if old_rect == new_rect {
            return Ok(Some(area));
        }
        area.bounds = norm;
        tx.execute(
            "UPDATE areas SET min_x = ?1, min_y = ?2, max_x = ?3, max_y = ?4 WHERE id = ?5",
            params![norm.min_x, norm.min_y, norm.max_x, norm.max_y, id.0],
        )?;
        truncate_redo_tail(&tx)?;
        push_history_op(
            &tx,
            &HistoryOp::UpdateAreaBounds {
                id,
                old_rect,
                new_rect,
            },
        )?;
        tx.commit()?;
        self.mark_mutated();
        Ok(Some(area))
    }

    pub fn delete_area(&mut self, id: AreaId) -> Result<bool> {
        let tx = self.conn.transaction()?;
        let Some((_, false)) = load_area_raw_tx(&tx, id)? else {
            return Ok(false);
        };
        tx.execute("UPDATE areas SET deleted = 1 WHERE id = ?1", params![id.0])?;
        truncate_redo_tail(&tx)?;
        push_history_op(&tx, &HistoryOp::DeleteArea { id })?;
        tx.commit()?;
        self.mark_mutated();
        Ok(true)
    }

    // -------------------------------------------------------------------------
    // Persistent Undo / Redo & Timeline Explorer
    // -------------------------------------------------------------------------

    pub fn history_cursor(&self) -> Result<i64> {
        self.conn
            .query_row("SELECT cursor_op_id FROM history_state WHERE id = 1", [], |r| {
                r.get(0)
            })
            .map_err(Into::into)
    }

    /// Lists all operations in `history_ops` with human-readable descriptions
    /// and current/future status for the Timeline Explorer.
    pub fn list_timeline(&self) -> Result<(i64, Vec<TimelineEntry>)> {
        let cursor = self.history_cursor()?;
        let mut stmt = self
            .conn
            .prepare("SELECT op_id, created_at, payload FROM history_ops ORDER BY op_id ASC")?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, Vec<u8>>(2)?,
            ))
        })?;

        let mut entries = Vec::new();
        for r in rows {
            let (op_id, created_at_ms, bytes) = r?;
            let label = match postcard::from_bytes::<HistoryOp>(&bytes) {
                Ok(op) => describe_op(&self.conn, &op),
                Err(_) => "Edit".to_string(),
            };
            entries.push(TimelineEntry {
                op_id,
                created_at_ms,
                label,
                is_current: op_id == cursor,
                is_future: op_id > cursor,
            });
        }
        Ok((cursor, entries))
    }

    /// Steps undo/redo cleanly until `cursor_op_id == target_op_id` (`0` = blank start).
    pub fn jump_to_op(&mut self, target_op_id: i64) -> Result<Vec<HistoryDelta>> {
        let mut deltas = Vec::new();
        let mut cursor = self.history_cursor()?;
        while cursor > target_op_id {
            match self.undo()? {
                Some(d) => deltas.push(d),
                None => break,
            }
            let next = self.history_cursor()?;
            if next == cursor {
                break;
            }
            cursor = next;
        }
        while cursor < target_op_id {
            match self.redo()? {
                Some(d) => deltas.push(d),
                None => break,
            }
            let next = self.history_cursor()?;
            if next == cursor {
                break;
            }
            cursor = next;
        }
        Ok(deltas)
    }

    pub fn undo(&mut self) -> Result<Option<HistoryDelta>> {
        let tx = self.conn.transaction()?;
        let cursor: i64 =
            tx.query_row("SELECT cursor_op_id FROM history_state WHERE id = 1", [], |r| {
                r.get(0)
            })?;
        if cursor <= 0 {
            return Ok(None);
        }

        let payload: Option<Vec<u8>> = tx
            .query_row(
                "SELECT payload FROM history_ops WHERE op_id = ?1",
                params![cursor],
                |r| r.get(0),
            )
            .optional()?;
        let Some(bytes) = payload else {
            return Ok(None);
        };
        let op: HistoryOp = postcard::from_bytes(&bytes)?;

        let delta = apply_op_inverse(&tx, op)?;

        let prev_cursor: i64 = tx.query_row(
            "SELECT COALESCE(MAX(op_id), 0) FROM history_ops WHERE op_id < ?1",
            params![cursor],
            |r| r.get(0),
        )?;
        tx.execute(
            "UPDATE history_state SET cursor_op_id = ?1 WHERE id = 1",
            params![prev_cursor],
        )?;
        tx.commit()?;
        self.mark_mutated();
        Ok(Some(delta))
    }

    pub fn redo(&mut self) -> Result<Option<HistoryDelta>> {
        let tx = self.conn.transaction()?;
        let cursor: i64 =
            tx.query_row("SELECT cursor_op_id FROM history_state WHERE id = 1", [], |r| {
                r.get(0)
            })?;
        let next: Option<(i64, Vec<u8>)> = tx
            .query_row(
                "SELECT op_id, payload FROM history_ops WHERE op_id > ?1 ORDER BY op_id ASC LIMIT 1",
                params![cursor],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let Some((next_op_id, bytes)) = next else {
            return Ok(None);
        };
        let op: HistoryOp = postcard::from_bytes(&bytes)?;

        let delta = apply_op_forward(&tx, op)?;

        tx.execute(
            "UPDATE history_state SET cursor_op_id = ?1 WHERE id = 1",
            params![next_op_id],
        )?;
        tx.commit()?;
        self.mark_mutated();
        Ok(Some(delta))
    }
}

fn describe_op(conn: &Connection, op: &HistoryOp) -> String {
    match op {
        HistoryOp::AddElement { id } => {
            let elem: Option<Vec<u8>> = conn
                .query_row(
                    "SELECT data FROM elements WHERE id = ?1",
                    params![id.0],
                    |r| r.get(0),
                )
                .optional()
                .ok()
                .flatten();
            if let Some(bytes) = elem
                && let Ok(parsed) = postcard::from_bytes::<Element>(&bytes)
            {
                return match parsed {
                    Element::Stroke(s) => match s.style.tool {
                        ToolKind::Pen => "Pen stroke".into(),
                        ToolKind::Brush => "Brush stroke".into(),
                        ToolKind::Calligraphy => "Quill stroke".into(),
                    },
                    Element::Asset(a) => match a.kind {
                        AssetKind::Image => "Imported image".into(),
                        AssetKind::Svg => "Imported SVG".into(),
                    },
                    Element::Fill(_) => "Fill shape".into(),
                };
            }
            "Added item".into()
        }
        HistoryOp::DeleteElements { ids } => {
            if ids.len() == 1 {
                "Deleted 1 item".into()
            } else {
                format!("Deleted {} items", ids.len())
            }
        }
        HistoryOp::TransformAsset { .. } => "Moved asset".into(),
        HistoryOp::ReplaceElements { before, after } => {
            if before.len() == 1 && after.len() == 1 {
                match (&before[0], &after[0]) {
                    (Element::Fill(a), Element::Fill(b))
                        if a.contours == b.contours && a.color != b.color =>
                    {
                        return "Recolored fill".into();
                    }
                    (Element::Stroke(a), Element::Stroke(b))
                        if a.points == b.points && a.style.color != b.style.color =>
                    {
                        return "Recolored stroke".into();
                    }
                    _ => {}
                }
            }
            if after.len() == 1 {
                "Transformed 1 item".into()
            } else {
                format!("Transformed {} items", after.len())
            }
        }
        HistoryOp::UpdatePalette { slot, .. } => format!("Edited color {}", slot + 1),
        HistoryOp::ReplacePalette { .. } => "Changed color scheme".into(),
        HistoryOp::AddArea { id } => {
            let name: Option<String> = conn
                .query_row("SELECT name FROM areas WHERE id = ?1", params![id.0], |r| {
                    r.get(0)
                })
                .optional()
                .ok()
                .flatten();
            match name {
                Some(n) => format!("Created area \"{n}\""),
                None => "Created area".into(),
            }
        }
        HistoryOp::DeleteArea { .. } => "Deleted area".into(),
        HistoryOp::RenameArea { new_name, .. } => format!("Renamed area → \"{new_name}\""),
        HistoryOp::UpdateAreaBounds { .. } => "Resized area".into(),
        HistoryOp::EraseCarve { removed_ids, .. } => {
            if removed_ids.len() <= 1 {
                "Erased artwork".into()
            } else {
                format!("Erased {} items", removed_ids.len())
            }
        }
        HistoryOp::ShadeFills {
            darken, added_ids, ..
        } => {
            let verb = if *darken { "Darkened" } else { "Brightened" };
            if added_ids.len() <= 1 {
                format!("{verb} fill")
            } else {
                format!("{verb} {} fills", added_ids.len())
            }
        }
        HistoryOp::Batch { step_count, .. } => format!("Checkpoint ({step_count} steps)"),
    }
}

fn prepare_working_copy(source: &Path) -> Result<(PathBuf, bool)> {
    let dir = working_dir();
    std::fs::create_dir_all(&dir)?;
    let seq = WORKING_SEQ.fetch_add(1, Ordering::Relaxed);
    let working = dir.join(format!(
        "working-{}-{}-{seq}.{DOC_EXT}",
        std::process::id(),
        now_ms()
    ));

    if source.exists() {
        // If an older version left WAL/SHM sidecars next to the user's file,
        // checkpoint and switch the on-disk file out of WAL mode so sidecars
        // are merged and removed cleanly before copying to cache.
        let wal = wal_sidecar(source, "-wal");
        let shm = wal_sidecar(source, "-shm");
        if wal.exists() || shm.exists() {
            let merged = Connection::open(source)
                .and_then(|c| {
                    c.execute_batch(
                        "PRAGMA wal_checkpoint(TRUNCATE); PRAGMA journal_mode = DELETE;",
                    )
                })
                .is_ok();
            if merged {
                let _ = std::fs::remove_file(&wal);
                let _ = std::fs::remove_file(&shm);
            }
        }
        std::fs::copy(source, &working)?;
        Ok((working, true))
    } else {
        Ok((working, false))
    }
}

fn vacuum_into_atomic(conn: &Connection, dest: &Path) -> Result<()> {
    if let Some(parent) = dest.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }

    // Run `VACUUM INTO` inside the local cache working directory first so
    // SQLite never relies on POSIX locking over FUSE/portal mounts (such as
    // Flatpak's xdg-document-portal) or network shares.
    let stage_dir = working_dir();
    std::fs::create_dir_all(&stage_dir)?;
    let seq = WORKING_SEQ.fetch_add(1, Ordering::Relaxed);
    let staged = stage_dir.join(format!("vacuum-{}-{seq}.{DOC_EXT}", std::process::id()));
    let _ = std::fs::remove_file(&staged);
    let staged_str = staged.to_string_lossy().to_string();
    if let Err(err) = conn.execute("VACUUM INTO ?1", params![staged_str]) {
        let _ = std::fs::remove_file(&staged);
        return Err(err.into());
    }

    let _ = std::fs::remove_file(wal_sidecar(dest, "-wal"));
    let _ = std::fs::remove_file(wal_sidecar(dest, "-shm"));

    // Fast path: same filesystem -> direct atomic rename.
    if std::fs::rename(&staged, dest).is_ok() {
        return Ok(());
    }

    // Cross-filesystem / portal path: copy to a hidden sibling dotfile and
    // atomically rename onto `dest` (falling back to direct copy if the portal
    // mount only allows writing the granted file path).
    let file_name = dest
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("document.escr");
    let tmp_name = format!(".{file_name}.everscribble-tmp-{}-{seq}", std::process::id());
    let tmp_dest = match dest.parent() {
        Some(p) if !p.as_os_str().is_empty() => p.join(tmp_name),
        _ => PathBuf::from(tmp_name),
    };
    let res = match std::fs::copy(&staged, &tmp_dest) {
        Ok(_) => match std::fs::rename(&tmp_dest, dest) {
            Ok(()) => Ok(()),
            Err(_) => {
                let _ = std::fs::remove_file(&tmp_dest);
                std::fs::copy(&staged, dest).map(|_| ())
            }
        },
        Err(_) => {
            let _ = std::fs::remove_file(&tmp_dest);
            std::fs::copy(&staged, dest).map(|_| ())
        }
    };
    let _ = std::fs::remove_file(&staged);
    res?;
    Ok(())
}

pub fn app_data_dir() -> PathBuf {
    data_dir()
}

pub fn app_config_dir() -> PathBuf {
    config_dir()
}

fn cache_dir() -> PathBuf {
    if let Some(proj) = ProjectDirs::from("org", "everscribble", "everscribble") {
        proj.cache_dir().to_path_buf()
    } else {
        std::env::temp_dir().join("everscribble-cache")
    }
}

fn working_dir() -> PathBuf {
    cache_dir().join("working")
}

fn data_dir() -> PathBuf {
    if let Some(proj) = ProjectDirs::from("org", "everscribble", "everscribble") {
        proj.data_local_dir().to_path_buf()
    } else {
        PathBuf::from(".everscribble")
    }
}

fn config_dir() -> PathBuf {
    if let Some(proj) = ProjectDirs::from("org", "everscribble", "everscribble") {
        proj.config_dir().to_path_buf()
    } else {
        PathBuf::from(".everscribble")
    }
}

fn legacy_data_dir() -> Option<PathBuf> {
    ProjectDirs::from("org", "bathroom-wall", "bathroom-wall")
        .map(|proj| proj.data_local_dir().to_path_buf())
}

fn legacy_config_dir() -> Option<PathBuf> {
    ProjectDirs::from("org", "bathroom-wall", "bathroom-wall")
        .map(|proj| proj.config_dir().to_path_buf())
}

fn remember_last_opened(path: &Path) {
    let abs = std::fs::canonicalize(path).unwrap_or_else(|_| {
        if path.is_absolute() {
            path.to_path_buf()
        } else {
            std::env::current_dir()
                .map(|cwd| cwd.join(path))
                .unwrap_or_else(|_| path.to_path_buf())
        }
    });
    let marker = config_dir().join("last_file.txt");
    if let Some(parent) = marker.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(marker, abs.to_string_lossy().as_bytes());
}

fn read_last_file_marker(dir: &Path) -> Option<PathBuf> {
    let text = std::fs::read_to_string(dir.join("last_file.txt")).ok()?;
    let trimmed = text.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(PathBuf::from(trimmed))
    }
}

fn load_last_opened() -> Option<PathBuf> {
    if let Some(p) = read_last_file_marker(&config_dir())
        && p.exists()
    {
        return Some(p);
    }
    if let Some(legacy_dir) = legacy_config_dir()
        && let Some(p) = read_last_file_marker(&legacy_dir)
        && p.exists()
    {
        return Some(p);
    }
    None
}

fn save_autosave_pref(enabled: bool) {
    let marker = config_dir().join("autosave.txt");
    if let Some(parent) = marker.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(marker, if enabled { "1" } else { "0" });
}

fn load_autosave_pref() -> bool {
    match std::fs::read_to_string(config_dir().join("autosave.txt")) {
        Ok(s) => s.trim() != "0",
        Err(_) => true,
    }
}

fn wal_sidecar(path: &Path, suffix: &str) -> PathBuf {
    let mut os = path.as_os_str().to_os_string();
    os.push(suffix);
    PathBuf::from(os)
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn allocate_id_and_z(tx: &Transaction<'_>) -> Result<(ElementId, i64)> {
    let next_id: i64 =
        tx.query_row("SELECT COALESCE(MAX(id), 0) + 1 FROM elements", [], |r| {
            r.get(0)
        })?;
    let next_z: i64 = tx.query_row(
        "SELECT COALESCE(MAX(z_order), 0) + 1 FROM elements",
        [],
        |r| r.get(0),
    )?;
    Ok((ElementId(next_id), next_z))
}

fn insert_element_tx(tx: &Transaction<'_>, elem: &Element) -> Result<()> {
    let kind = match elem {
        Element::Stroke(_) => "stroke",
        Element::Asset(_) => "asset",
        Element::Fill(_) => "fill",
    };
    let data = postcard::to_allocvec(elem)?;
    let b = elem.bounds();
    tx.execute(
        "INSERT INTO elements (id, kind, z_order, data, deleted) VALUES (?1, ?2, ?3, ?4, 0)",
        params![elem.id().0, kind, elem.z_order(), data],
    )?;
    if b.is_valid() {
        tx.execute(
            "INSERT INTO elements_rtree (id, min_x, max_x, min_y, max_y)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![elem.id().0, b.min_x, b.max_x, b.min_y, b.max_y],
        )?;
    }
    Ok(())
}

fn update_element_tx(tx: &Transaction<'_>, elem: &Element) -> Result<()> {
    let data = postcard::to_allocvec(elem)?;
    let b = elem.bounds();
    tx.execute(
        "UPDATE elements SET data = ?1 WHERE id = ?2",
        params![data, elem.id().0],
    )?;
    tx.execute(
        "DELETE FROM elements_rtree WHERE id = ?1",
        params![elem.id().0],
    )?;
    if b.is_valid() {
        tx.execute(
            "INSERT INTO elements_rtree (id, min_x, max_x, min_y, max_y)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![elem.id().0, b.min_x, b.max_x, b.min_y, b.max_y],
        )?;
    }
    Ok(())
}

fn load_element_raw_tx(tx: &Transaction<'_>, id: ElementId) -> Result<Option<(Element, bool)>> {
    let row: Option<(Vec<u8>, i64)> = tx
        .query_row(
            "SELECT data, deleted FROM elements WHERE id = ?1",
            params![id.0],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    match row {
        Some((bytes, deleted)) => {
            let elem: Element = postcard::from_bytes(&bytes)?;
            Ok(Some((elem, deleted != 0)))
        }
        None => Ok(None),
    }
}

fn load_area_raw_tx(tx: &Transaction<'_>, id: AreaId) -> Result<Option<(CanvasArea, bool)>> {
    tx.query_row(
        "SELECT id, name, min_x, min_y, max_x, max_y, visible, deleted, last_export_path, include_partial
         FROM areas WHERE id = ?1",
        params![id.0],
        |row| {
            let area = CanvasArea {
                id: AreaId(row.get(0)?),
                name: row.get(1)?,
                bounds: Aabb {
                    min_x: row.get(2)?,
                    min_y: row.get(3)?,
                    max_x: row.get(4)?,
                    max_y: row.get(5)?,
                },
                visible: row.get::<_, i64>(6)? != 0,
                last_export_path: row.get(8)?,
                include_partial: row.get::<_, i64>(9)? != 0,
            };
            let deleted = row.get::<_, i64>(7)? != 0;
            Ok((area, deleted))
        },
    )
    .optional()
    .map_err(Into::into)
}

fn mark_element_deleted_tx(
    tx: &Transaction<'_>,
    id: ElementId,
    deleted: bool,
    bounds: &Aabb,
) -> Result<()> {
    tx.execute(
        "UPDATE elements SET deleted = ?1 WHERE id = ?2",
        params![if deleted { 1 } else { 0 }, id.0],
    )?;
    tx.execute("DELETE FROM elements_rtree WHERE id = ?1", params![id.0])?;
    if !deleted && bounds.is_valid() {
        tx.execute(
            "INSERT INTO elements_rtree (id, min_x, max_x, min_y, max_y)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![id.0, bounds.min_x, bounds.max_x, bounds.min_y, bounds.max_y],
        )?;
    }
    Ok(())
}

fn truncate_redo_tail(tx: &Transaction<'_>) -> Result<()> {
    let cursor: i64 =
        tx.query_row("SELECT cursor_op_id FROM history_state WHERE id = 1", [], |r| {
            r.get(0)
        })?;
    let mut dropped_elems = HashSet::new();
    let mut dropped_areas = HashSet::new();
    {
        let mut stmt = tx.prepare("SELECT payload FROM history_ops WHERE op_id > ?1")?;
        let rows = stmt.query_map(params![cursor], |r| r.get::<_, Vec<u8>>(0))?;
        for r in rows {
            if let Ok(op) = postcard::from_bytes::<HistoryOp>(&r?) {
                op.collect_referenced_ids(&mut dropped_elems, &mut dropped_areas);
            }
        }
    }
    let deleted = tx.execute("DELETE FROM history_ops WHERE op_id > ?1", params![cursor])?;
    if deleted > 0 {
        gc_unreachable_soft_deleted(tx, &dropped_elems, &dropped_areas)?;
    }
    Ok(())
}

fn push_history_op(tx: &Transaction<'_>, op: &HistoryOp) -> Result<()> {
    let payload = postcard::to_allocvec(op)?;
    tx.execute(
        "INSERT INTO history_ops (created_at, payload) VALUES (?1, ?2)",
        params![now_ms(), payload],
    )?;
    let op_id = tx.last_insert_rowid();
    tx.execute(
        "UPDATE history_state SET cursor_op_id = ?1 WHERE id = 1",
        params![op_id],
    )?;
    coalesce_staggered_history_with_limits(
        tx,
        RECENT_FULL_RES_OPS,
        MEDIUM_TIER_GROUP,
        MEDIUM_TIER_BUCKETS,
        DEEP_TIER_GROUP,
    )?;
    prune_history_with_limits(
        tx,
        MAX_HISTORY_OPS,
        MAX_HISTORY_BYTES,
        MIN_GUARANTEED_HISTORY_OPS,
    )?;
    Ok(())
}

impl HistoryOp {
    fn step_count(&self) -> u32 {
        match self {
            HistoryOp::Batch { step_count, .. } => (*step_count).max(1),
            _ => 1,
        }
    }

    fn collect_referenced_ids(
        &self,
        elem_ids: &mut HashSet<ElementId>,
        area_ids: &mut HashSet<AreaId>,
    ) {
        match self {
            HistoryOp::AddElement { id } | HistoryOp::TransformAsset { id, .. } => {
                elem_ids.insert(*id);
            }
            HistoryOp::DeleteElements { ids } => {
                elem_ids.extend(ids.iter().copied());
            }
            HistoryOp::ReplaceElements { before, after } => {
                elem_ids.extend(before.iter().chain(after.iter()).map(|e| e.id()));
            }
            HistoryOp::EraseCarve {
                removed_ids,
                added_ids,
            }
            | HistoryOp::ShadeFills {
                removed_ids,
                added_ids,
                ..
            } => {
                elem_ids.extend(removed_ids.iter().chain(added_ids.iter()).copied());
            }
            HistoryOp::AddArea { id }
            | HistoryOp::DeleteArea { id }
            | HistoryOp::RenameArea { id, .. }
            | HistoryOp::UpdateAreaBounds { id, .. } => {
                area_ids.insert(*id);
            }
            HistoryOp::UpdatePalette { .. } | HistoryOp::ReplacePalette { .. } => {}
            HistoryOp::Batch { ops, .. } => {
                for inner in ops {
                    inner.collect_referenced_ids(elem_ids, area_ids);
                }
            }
        }
    }
}

/// Staggered history compaction:
/// - Newest `recent_full_res` rows stay at 1:1 full resolution.
/// - Older 1-step ops are squashed in contiguous groups of `medium_group` into medium checkpoints.
/// - Once more than `medium_buckets + deep_group - 1` medium checkpoints exist, the oldest
///   contiguous `deep_group` medium checkpoints are squashed into a deep checkpoint.
fn coalesce_staggered_history_with_limits(
    tx: &Transaction<'_>,
    recent_full_res: usize,
    medium_group: usize,
    medium_buckets: usize,
    deep_group: usize,
) -> Result<usize> {
    if medium_group < 2 {
        return Ok(0);
    }

    let total_rows: usize = tx
        .query_row("SELECT COUNT(*) FROM history_ops", [], |r| {
            r.get::<_, i64>(0)
        })?
        .max(0) as usize;
    if total_rows < recent_full_res + medium_group {
        return Ok(0);
    }

    let older_count = total_rows - recent_full_res;
    let mut older_rows: Vec<(i64, HistoryOp)> = Vec::with_capacity(older_count);
    {
        let mut stmt = tx.prepare(
            "SELECT op_id, payload FROM history_ops ORDER BY op_id ASC LIMIT ?1",
        )?;
        let rows = stmt.query_map(params![older_count as i64], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, Vec<u8>>(1)?))
        })?;
        for r in rows {
            let (op_id, bytes) = r?;
            if let Ok(op) = postcard::from_bytes::<HistoryOp>(&bytes) {
                older_rows.push((op_id, op));
            }
        }
    }

    let mut total_squashed = 0usize;

    // Pass 1: Squash any contiguous run of `medium_group` fine (1-step) ops in the older prefix.
    let mut i = 0usize;
    while i < older_rows.len() {
        if older_rows[i].1.step_count() == 1 {
            let start = i;
            while i < older_rows.len() && older_rows[i].1.step_count() == 1 {
                i += 1;
            }
            let mut pos = start;
            while pos + medium_group <= i {
                let slice = &older_rows[pos..pos + medium_group];
                squash_history_slice(tx, slice)?;
                total_squashed += medium_group - 1;
                pos += medium_group;
            }
        } else {
            i += 1;
        }
    }

    // Reload older prefix if Pass 1 mutated it and check Pass 2 (Medium -> Deep).
    if deep_group >= 2 {
        let deep_threshold = (medium_group * deep_group) as u32;
        let current_total: usize = tx
            .query_row("SELECT COUNT(*) FROM history_ops", [], |r| {
                r.get::<_, i64>(0)
            })?
            .max(0) as usize;
        if current_total > recent_full_res {
            let older_len = current_total - recent_full_res;
            let mut older: Vec<(i64, HistoryOp)> = Vec::with_capacity(older_len);
            {
                let mut stmt = tx.prepare(
                    "SELECT op_id, payload FROM history_ops ORDER BY op_id ASC LIMIT ?1",
                )?;
                let rows = stmt.query_map(params![older_len as i64], |r| {
                    Ok((r.get::<_, i64>(0)?, r.get::<_, Vec<u8>>(1)?))
                })?;
                for r in rows {
                    let (op_id, bytes) = r?;
                    if let Ok(op) = postcard::from_bytes::<HistoryOp>(&bytes) {
                        older.push((op_id, op));
                    }
                }
            }

            let medium_indices: Vec<usize> = older
                .iter()
                .enumerate()
                .filter_map(|(idx, (_, op))| {
                    let sc = op.step_count();
                    if sc > 1 && sc < deep_threshold {
                        Some(idx)
                    } else {
                        None
                    }
                })
                .collect();

            if medium_indices.len() >= medium_buckets + deep_group {
                // Find the oldest contiguous run of `deep_group` medium checkpoints.
                let mut run_start = None;
                let mut run_len = 0usize;
                for (idx, (_, op)) in older.iter().enumerate() {
                    let sc = op.step_count();
                    if sc > 1 && sc < deep_threshold {
                        if run_start.is_none() {
                            run_start = Some(idx);
                        }
                        run_len += 1;
                        if run_len == deep_group {
                            let start = run_start.unwrap();
                            squash_history_slice(tx, &older[start..start + deep_group])?;
                            total_squashed += deep_group - 1;
                            break;
                        }
                    } else {
                        run_start = None;
                        run_len = 0;
                    }
                }
            }
        }
    }

    Ok(total_squashed)
}

fn squash_history_slice(tx: &Transaction<'_>, slice: &[(i64, HistoryOp)]) -> Result<()> {
    if slice.len() < 2 {
        return Ok(());
    }
    let first_id = slice[0].0;
    let last_id = slice[slice.len() - 1].0;
    let total_steps: u32 = slice
        .iter()
        .map(|(_, op)| op.step_count())
        .fold(0u32, |acc, s| acc.saturating_add(s));

    let raw_ops: Vec<HistoryOp> = slice.iter().map(|(_, op)| op.clone()).collect();
    let (compacted, ephemeral_elems) = compact_batch_ops(raw_ops);

    if compacted.is_empty() {
        tx.execute(
            "DELETE FROM history_ops WHERE op_id >= ?1 AND op_id <= ?2",
            params![first_id, last_id],
        )?;
    } else {
        let batch = HistoryOp::Batch {
            step_count: total_steps.max(1),
            ops: compacted,
        };
        let payload = postcard::to_allocvec(&batch)?;
        tx.execute(
            "UPDATE history_ops SET payload = ?1 WHERE op_id = ?2",
            params![payload, last_id],
        )?;
        tx.execute(
            "DELETE FROM history_ops WHERE op_id >= ?1 AND op_id < ?2",
            params![first_id, last_id],
        )?;
    }

    if !ephemeral_elems.is_empty() {
        gc_unreachable_soft_deleted(tx, &ephemeral_elems, &HashSet::new())?;
    }
    Ok(())
}

/// Flattens nested batches, cancels elements that were both created and deleted within
/// the batch, and collapses adjacent repeated edits on the same target.
fn compact_batch_ops(ops: Vec<HistoryOp>) -> (Vec<HistoryOp>, HashSet<ElementId>) {
    // 1. Flatten nested batches.
    let mut flat = Vec::with_capacity(ops.len());
    for op in ops {
        match op {
            HistoryOp::Batch { ops: inner, .. } => flat.extend(inner),
            other => flat.push(other),
        }
    }

    // 2. Identify ephemeral elements (created AND deleted within this batch).
    let mut created = HashSet::new();
    let mut deleted = HashSet::new();
    for op in &flat {
        match op {
            HistoryOp::AddElement { id } => {
                created.insert(*id);
            }
            HistoryOp::DeleteElements { ids } => {
                deleted.extend(ids.iter().copied());
            }
            HistoryOp::EraseCarve {
                removed_ids,
                added_ids,
            }
            | HistoryOp::ShadeFills {
                removed_ids,
                added_ids,
                ..
            } => {
                created.extend(added_ids.iter().copied());
                deleted.extend(removed_ids.iter().copied());
            }
            _ => {}
        }
    }
    let ephemeral: HashSet<ElementId> = created.intersection(&deleted).copied().collect();

    // 3. Strip ephemeral elements from all ops, dropping empty ops.
    let mut cleaned = Vec::with_capacity(flat.len());
    for op in flat {
        if ephemeral.is_empty() {
            cleaned.push(op);
            continue;
        }
        match op {
            HistoryOp::AddElement { id } => {
                if !ephemeral.contains(&id) {
                    cleaned.push(HistoryOp::AddElement { id });
                }
            }
            HistoryOp::DeleteElements { mut ids } => {
                ids.retain(|id| !ephemeral.contains(id));
                if !ids.is_empty() {
                    cleaned.push(HistoryOp::DeleteElements { ids });
                }
            }
            HistoryOp::TransformAsset {
                id,
                old_rect,
                new_rect,
            } => {
                if !ephemeral.contains(&id) {
                    cleaned.push(HistoryOp::TransformAsset {
                        id,
                        old_rect,
                        new_rect,
                    });
                }
            }
            HistoryOp::ReplaceElements {
                mut before,
                mut after,
            } => {
                before.retain(|e| !ephemeral.contains(&e.id()));
                after.retain(|e| !ephemeral.contains(&e.id()));
                if !before.is_empty() || !after.is_empty() {
                    cleaned.push(HistoryOp::ReplaceElements { before, after });
                }
            }
            HistoryOp::EraseCarve {
                mut removed_ids,
                mut added_ids,
            } => {
                removed_ids.retain(|id| !ephemeral.contains(id));
                added_ids.retain(|id| !ephemeral.contains(id));
                if !removed_ids.is_empty() || !added_ids.is_empty() {
                    cleaned.push(HistoryOp::EraseCarve {
                        removed_ids,
                        added_ids,
                    });
                }
            }
            HistoryOp::ShadeFills {
                darken,
                mut removed_ids,
                mut added_ids,
            } => {
                removed_ids.retain(|id| !ephemeral.contains(id));
                added_ids.retain(|id| !ephemeral.contains(id));
                if !removed_ids.is_empty() || !added_ids.is_empty() {
                    cleaned.push(HistoryOp::ShadeFills {
                        darken,
                        removed_ids,
                        added_ids,
                    });
                }
            }
            other => cleaned.push(other),
        }
    }

    // 4. Collapse adjacent repeated edits on the exact same target.
    let mut collapsed: Vec<HistoryOp> = Vec::with_capacity(cleaned.len());
    for op in cleaned {
        match (collapsed.last_mut(), op) {
            (
                Some(HistoryOp::TransformAsset {
                    id: prev_id,
                    new_rect: prev_new,
                    ..
                }),
                HistoryOp::TransformAsset { id, new_rect, .. },
            ) if *prev_id == id => {
                *prev_new = new_rect;
            }
            (
                Some(HistoryOp::UpdatePalette {
                    slot: prev_slot,
                    new_rgba: prev_new,
                    ..
                }),
                HistoryOp::UpdatePalette { slot, new_rgba, .. },
            ) if *prev_slot == slot => {
                *prev_new = new_rgba;
            }
            (
                Some(HistoryOp::RenameArea {
                    id: prev_id,
                    new_name: prev_new,
                    ..
                }),
                HistoryOp::RenameArea { id, new_name, .. },
            ) if *prev_id == id => {
                *prev_new = new_name;
            }
            (
                Some(HistoryOp::UpdateAreaBounds {
                    id: prev_id,
                    new_rect: prev_new,
                    ..
                }),
                HistoryOp::UpdateAreaBounds { id, new_rect, .. },
            ) if *prev_id == id => {
                *prev_new = new_rect;
            }
            (
                Some(HistoryOp::ReplaceElements {
                    after: prev_after, ..
                }),
                HistoryOp::ReplaceElements { before, after },
            ) if same_element_id_set(prev_after, &before) => {
                *prev_after = after;
            }
            (_, op) => collapsed.push(op),
        }
    }

    (collapsed, ephemeral)
}

fn same_element_id_set(a: &[Element], b: &[Element]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let set_a: HashSet<ElementId> = a.iter().map(|e| e.id()).collect();
    b.iter().all(|e| set_a.contains(&e.id()))
}

/// Prunes the oldest `history_ops` rows exceeding either `max_ops` or `max_bytes`,
/// while always preserving at least `min_ops` most-recent entries. Also garbage-collects
/// soft-deleted elements, areas, and assets that are no longer reachable from any
/// remaining history operation.
fn prune_history_with_limits(
    tx: &Transaction<'_>,
    max_ops: usize,
    max_bytes: usize,
    min_ops: usize,
) -> Result<usize> {
    let cutoff_op_id: Option<i64> = {
        let mut stmt =
            tx.prepare("SELECT op_id, LENGTH(payload) FROM history_ops ORDER BY op_id DESC")?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)))?;
        let mut kept_count = 0usize;
        let mut kept_bytes = 0usize;
        let mut cutoff = None;
        for r in rows {
            let (op_id, len) = r?;
            let len = len.max(0) as usize;
            let within_budget =
                kept_count < min_ops || (kept_count < max_ops && kept_bytes + len <= max_bytes);
            if within_budget {
                kept_count += 1;
                kept_bytes = kept_bytes.saturating_add(len);
            } else {
                cutoff = Some(op_id);
                break;
            }
        }
        cutoff
    };

    let Some(cutoff) = cutoff_op_id else {
        return Ok(0);
    };

    let mut dropped_elems = HashSet::new();
    let mut dropped_areas = HashSet::new();
    {
        let mut stmt = tx.prepare("SELECT payload FROM history_ops WHERE op_id <= ?1")?;
        let rows = stmt.query_map(params![cutoff], |r| r.get::<_, Vec<u8>>(0))?;
        for r in rows {
            if let Ok(op) = postcard::from_bytes::<HistoryOp>(&r?) {
                op.collect_referenced_ids(&mut dropped_elems, &mut dropped_areas);
            }
        }
    }

    let pruned = tx.execute("DELETE FROM history_ops WHERE op_id <= ?1", params![cutoff])?;
    if pruned > 0 {
        gc_unreachable_soft_deleted(tx, &dropped_elems, &dropped_areas)?;
    }
    Ok(pruned)
}

fn gc_unreachable_soft_deleted(
    tx: &Transaction<'_>,
    candidate_elems: &HashSet<ElementId>,
    candidate_areas: &HashSet<AreaId>,
) -> Result<()> {
    if candidate_elems.is_empty() && candidate_areas.is_empty() {
        return Ok(());
    }

    let mut live_elems = HashSet::new();
    let mut live_areas = HashSet::new();
    {
        let mut stmt = tx.prepare("SELECT payload FROM history_ops")?;
        let rows = stmt.query_map([], |r| r.get::<_, Vec<u8>>(0))?;
        for r in rows {
            if let Ok(op) = postcard::from_bytes::<HistoryOp>(&r?) {
                op.collect_referenced_ids(&mut live_elems, &mut live_areas);
            }
        }
    }

    let mut purged_any_element = false;
    for id in candidate_elems {
        if !live_elems.contains(id) {
            let n = tx.execute(
                "DELETE FROM elements WHERE id = ?1 AND deleted = 1",
                params![id.0],
            )?;
            if n > 0 {
                tx.execute("DELETE FROM elements_rtree WHERE id = ?1", params![id.0])?;
                purged_any_element = true;
            }
        }
    }

    for id in candidate_areas {
        if !live_areas.contains(id) {
            tx.execute(
                "DELETE FROM areas WHERE id = ?1 AND deleted = 1",
                params![id.0],
            )?;
        }
    }

    if purged_any_element {
        gc_orphaned_assets(tx)?;
    }

    Ok(())
}

fn gc_orphaned_assets(tx: &Transaction<'_>) -> Result<()> {
    let mut used_hashes = HashSet::new();
    {
        let mut stmt = tx.prepare("SELECT data FROM elements WHERE kind = 'asset'")?;
        let rows = stmt.query_map([], |r| r.get::<_, Vec<u8>>(0))?;
        for r in rows {
            if let Ok(Element::Asset(a)) = postcard::from_bytes::<Element>(&r?) {
                used_hashes.insert(a.asset_hash);
            }
        }
    }

    let all_hashes: Vec<String> = {
        let mut stmt = tx.prepare("SELECT hash FROM assets")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        rows.collect::<std::result::Result<Vec<_>, _>>()?
    };

    for hash in all_hashes {
        if !used_hashes.contains(&hash) {
            tx.execute("DELETE FROM assets WHERE hash = ?1", params![hash])?;
        }
    }
    Ok(())
}

fn palette_from_u32s(slots: [u32; 6]) -> Palette {
    let mut p = Palette::default();
    for (i, rgba) in slots.into_iter().enumerate() {
        p.slots[i] = Color::from_u32(rgba);
    }
    p
}

fn apply_op_inverse(tx: &Transaction<'_>, op: HistoryOp) -> Result<HistoryDelta> {
    match op {
        HistoryOp::AddElement { id } => {
            let mut removed = Vec::new();
            if let Some((elem, _)) = load_element_raw_tx(tx, id)? {
                let b = elem.bounds();
                mark_element_deleted_tx(tx, id, true, &b)?;
                removed.push((id, b));
            }
            Ok(HistoryDelta::RemoveElements(removed))
        }
        HistoryOp::DeleteElements { ids } => {
            let mut restored = Vec::new();
            for id in ids {
                if let Some((elem, _)) = load_element_raw_tx(tx, id)? {
                    mark_element_deleted_tx(tx, id, false, &elem.bounds())?;
                    restored.push(elem);
                }
            }
            Ok(HistoryDelta::UpsertElements(restored))
        }
        HistoryOp::TransformAsset { id, old_rect, .. } => {
            let mut updated = Vec::new();
            if let Some((Element::Asset(mut asset), _)) = load_element_raw_tx(tx, id)? {
                asset.x = old_rect[0];
                asset.y = old_rect[1];
                asset.width = old_rect[2];
                asset.height = old_rect[3];
                let elem = Element::Asset(asset);
                update_element_tx(tx, &elem)?;
                updated.push(elem);
            }
            Ok(HistoryDelta::UpsertElements(updated))
        }
        HistoryOp::ReplaceElements { before, .. } => {
            for elem in &before {
                update_element_tx(tx, elem)?;
            }
            Ok(HistoryDelta::UpsertElements(before))
        }
        HistoryOp::EraseCarve {
            removed_ids,
            added_ids,
        }
        | HistoryOp::ShadeFills {
            removed_ids,
            added_ids,
            ..
        } => {
            let mut removed = Vec::new();
            for id in added_ids {
                if let Some((elem, _)) = load_element_raw_tx(tx, id)? {
                    let b = elem.bounds();
                    mark_element_deleted_tx(tx, id, true, &b)?;
                    removed.push((id, b));
                }
            }
            let mut upserted = Vec::new();
            for id in removed_ids {
                if let Some((elem, _)) = load_element_raw_tx(tx, id)? {
                    mark_element_deleted_tx(tx, id, false, &elem.bounds())?;
                    upserted.push(elem);
                }
            }
            Ok(HistoryDelta::PatchElements { removed, upserted })
        }
        HistoryOp::UpdatePalette { slot, old_rgba, .. } => {
            tx.execute(
                "UPDATE palette SET rgba = ?1 WHERE slot = ?2",
                params![old_rgba as i64, slot as i64],
            )?;
            Ok(HistoryDelta::PaletteUpdated {
                slot: slot as usize,
                color: Color::from_u32(old_rgba),
            })
        }
        HistoryOp::ReplacePalette { old_slots, .. } => {
            for (i, rgba) in old_slots.into_iter().enumerate() {
                tx.execute(
                    "UPDATE palette SET rgba = ?1 WHERE slot = ?2",
                    params![rgba as i64, i as i64],
                )?;
            }
            Ok(HistoryDelta::PaletteReplaced(palette_from_u32s(old_slots)))
        }
        HistoryOp::AddArea { id } => {
            tx.execute("UPDATE areas SET deleted = 1 WHERE id = ?1", params![id.0])?;
            Ok(HistoryDelta::RemoveArea(id))
        }
        HistoryOp::DeleteArea { id } => {
            tx.execute("UPDATE areas SET deleted = 0 WHERE id = ?1", params![id.0])?;
            let area = load_area_raw_tx(tx, id)?.map(|(a, _)| a);
            match area {
                Some(a) => Ok(HistoryDelta::UpsertArea(a)),
                None => Ok(HistoryDelta::RemoveArea(id)),
            }
        }
        HistoryOp::RenameArea { id, old_name, .. } => {
            tx.execute(
                "UPDATE areas SET name = ?1 WHERE id = ?2",
                params![old_name, id.0],
            )?;
            let area = load_area_raw_tx(tx, id)?.map(|(a, _)| a);
            match area {
                Some(a) => Ok(HistoryDelta::UpsertArea(a)),
                None => Ok(HistoryDelta::RemoveArea(id)),
            }
        }
        HistoryOp::UpdateAreaBounds { id, old_rect, .. } => {
            tx.execute(
                "UPDATE areas SET min_x = ?1, min_y = ?2, max_x = ?3, max_y = ?4 WHERE id = ?5",
                params![old_rect[0], old_rect[1], old_rect[2], old_rect[3], id.0],
            )?;
            let area = load_area_raw_tx(tx, id)?.map(|(a, _)| a);
            match area {
                Some(a) => Ok(HistoryDelta::UpsertArea(a)),
                None => Ok(HistoryDelta::RemoveArea(id)),
            }
        }
        HistoryOp::Batch { ops, .. } => {
            let mut deltas = Vec::with_capacity(ops.len());
            for inner in ops.into_iter().rev() {
                deltas.push(apply_op_inverse(tx, inner)?);
            }
            Ok(HistoryDelta::Batch(deltas))
        }
    }
}

fn apply_op_forward(tx: &Transaction<'_>, op: HistoryOp) -> Result<HistoryDelta> {
    match op {
        HistoryOp::AddElement { id } => {
            let mut restored = Vec::new();
            if let Some((elem, _)) = load_element_raw_tx(tx, id)? {
                mark_element_deleted_tx(tx, id, false, &elem.bounds())?;
                restored.push(elem);
            }
            Ok(HistoryDelta::UpsertElements(restored))
        }
        HistoryOp::DeleteElements { ids } => {
            let mut removed = Vec::new();
            for id in ids {
                if let Some((elem, _)) = load_element_raw_tx(tx, id)? {
                    let b = elem.bounds();
                    mark_element_deleted_tx(tx, id, true, &b)?;
                    removed.push((id, b));
                }
            }
            Ok(HistoryDelta::RemoveElements(removed))
        }
        HistoryOp::TransformAsset { id, new_rect, .. } => {
            let mut updated = Vec::new();
            if let Some((Element::Asset(mut asset), _)) = load_element_raw_tx(tx, id)? {
                asset.x = new_rect[0];
                asset.y = new_rect[1];
                asset.width = new_rect[2];
                asset.height = new_rect[3];
                let elem = Element::Asset(asset);
                update_element_tx(tx, &elem)?;
                updated.push(elem);
            }
            Ok(HistoryDelta::UpsertElements(updated))
        }
        HistoryOp::ReplaceElements { after, .. } => {
            for elem in &after {
                update_element_tx(tx, elem)?;
            }
            Ok(HistoryDelta::UpsertElements(after))
        }
        HistoryOp::EraseCarve {
            removed_ids,
            added_ids,
        }
        | HistoryOp::ShadeFills {
            removed_ids,
            added_ids,
            ..
        } => {
            let mut removed = Vec::new();
            for id in removed_ids {
                if let Some((elem, _)) = load_element_raw_tx(tx, id)? {
                    let b = elem.bounds();
                    mark_element_deleted_tx(tx, id, true, &b)?;
                    removed.push((id, b));
                }
            }
            let mut upserted = Vec::new();
            for id in added_ids {
                if let Some((elem, _)) = load_element_raw_tx(tx, id)? {
                    mark_element_deleted_tx(tx, id, false, &elem.bounds())?;
                    upserted.push(elem);
                }
            }
            Ok(HistoryDelta::PatchElements { removed, upserted })
        }
        HistoryOp::UpdatePalette { slot, new_rgba, .. } => {
            tx.execute(
                "UPDATE palette SET rgba = ?1 WHERE slot = ?2",
                params![new_rgba as i64, slot as i64],
            )?;
            Ok(HistoryDelta::PaletteUpdated {
                slot: slot as usize,
                color: Color::from_u32(new_rgba),
            })
        }
        HistoryOp::ReplacePalette { new_slots, .. } => {
            for (i, rgba) in new_slots.into_iter().enumerate() {
                tx.execute(
                    "UPDATE palette SET rgba = ?1 WHERE slot = ?2",
                    params![rgba as i64, i as i64],
                )?;
            }
            Ok(HistoryDelta::PaletteReplaced(palette_from_u32s(new_slots)))
        }
        HistoryOp::AddArea { id } => {
            tx.execute("UPDATE areas SET deleted = 0 WHERE id = ?1", params![id.0])?;
            let area = load_area_raw_tx(tx, id)?.map(|(a, _)| a);
            match area {
                Some(a) => Ok(HistoryDelta::UpsertArea(a)),
                None => Ok(HistoryDelta::RemoveArea(id)),
            }
        }
        HistoryOp::DeleteArea { id } => {
            tx.execute("UPDATE areas SET deleted = 1 WHERE id = ?1", params![id.0])?;
            Ok(HistoryDelta::RemoveArea(id))
        }
        HistoryOp::RenameArea { id, new_name, .. } => {
            tx.execute(
                "UPDATE areas SET name = ?1 WHERE id = ?2",
                params![new_name, id.0],
            )?;
            let area = load_area_raw_tx(tx, id)?.map(|(a, _)| a);
            match area {
                Some(a) => Ok(HistoryDelta::UpsertArea(a)),
                None => Ok(HistoryDelta::RemoveArea(id)),
            }
        }
        HistoryOp::UpdateAreaBounds { id, new_rect, .. } => {
            tx.execute(
                "UPDATE areas SET min_x = ?1, min_y = ?2, max_x = ?3, max_y = ?4 WHERE id = ?5",
                params![new_rect[0], new_rect[1], new_rect[2], new_rect[3], id.0],
            )?;
            let area = load_area_raw_tx(tx, id)?.map(|(a, _)| a);
            match area {
                Some(a) => Ok(HistoryDelta::UpsertArea(a)),
                None => Ok(HistoryDelta::RemoveArea(id)),
            }
        }
        HistoryOp::Batch { ops, .. } => {
            let mut deltas = Vec::with_capacity(ops.len());
            for inner in ops {
                deltas.push(apply_op_forward(tx, inner)?);
            }
            Ok(HistoryDelta::Batch(deltas))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use es_core::{BackgroundStyle, SidebarTab};

    #[test]
    fn autosave_undo_redo_and_rtree_work_across_reopen() {
        let tmp = std::env::temp_dir().join(format!(
            "everscribble-test-{}.escr",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&tmp);

        let s1_id;
        {
            let mut store = DocumentStore::open_path(&tmp).unwrap();
            let s1 = store
                .add_stroke(
                    StrokeStyle::pen(Color::rgb(10, 10, 10), 4.0),
                    vec![
                        StrokePoint::new(0.0, 0.0, 0.5, 0),
                        StrokePoint::new(50.0, 20.0, 0.8, 10),
                    ],
                )
                .unwrap();
            s1_id = s1.id;

            let _s2 = store
                .add_stroke(
                    StrokeStyle::brush(Color::rgb(200, 40, 40), 16.0),
                    vec![
                        StrokePoint::new(5000.0, 5000.0, 0.7, 0),
                        StrokePoint::new(5050.0, 5020.0, 0.7, 10),
                    ],
                )
                .unwrap();

            let near_origin = store
                .query_visible_elements(&Aabb {
                    min_x: -100.0,
                    min_y: -100.0,
                    max_x: 100.0,
                    max_y: 100.0,
                })
                .unwrap();
            assert_eq!(near_origin.len(), 1);
            assert_eq!(near_origin[0].id(), s1_id);

            store.update_palette_slot(2, Color::rgb(1, 2, 3)).unwrap();
        }

        {
            let mut store = DocumentStore::open_path(&tmp).unwrap();
            assert_eq!(store.load_all_active_elements().unwrap().len(), 2);
            assert_eq!(store.load_palette().unwrap().get(2), Color::rgb(1, 2, 3));

            let (cursor, timeline) = store.list_timeline().unwrap();
            assert_eq!(timeline.len(), 3);
            assert_eq!(cursor, timeline[2].op_id);

            // Jump back to first stroke only!
            store.jump_to_op(timeline[0].op_id).unwrap();
            assert_eq!(store.load_all_active_elements().unwrap().len(), 1);

            // Jump forward to end!
            store.jump_to_op(timeline[2].op_id).unwrap();
            assert_eq!(store.load_all_active_elements().unwrap().len(), 2);
        }

        let _ = std::fs::remove_file(&tmp);
        let _ = std::fs::remove_file(wal_sidecar(&tmp, "-wal"));
        let _ = std::fs::remove_file(wal_sidecar(&tmp, "-shm"));
    }

    #[test]
    fn save_as_areas_and_doc_settings_roundtrip() {
        let src = std::env::temp_dir().join(format!(
            "everscribble-src-{}.escr",
            std::process::id()
        ));
        let dst = std::env::temp_dir().join(format!(
            "everscribble-dst-{}.escr",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&src);
        let _ = std::fs::remove_file(&dst);

        let mut store = DocumentStore::open_path(&src).unwrap();
        store
            .save_document_settings(&DocumentSettings {
                background: BackgroundStyle::White,
                grid_enabled: true,
                grid_size: 40.0,
                grid_opacity: 0.55,
                sidebar_open: true,
                sidebar_tab: SidebarTab::Timeline,
            })
            .unwrap();
        let area = store
            .add_area(
                "Hero Panel".into(),
                Aabb {
                    min_x: 10.0,
                    min_y: 20.0,
                    max_x: 410.0,
                    max_y: 320.0,
                },
            )
            .unwrap();
        store.rename_area(area.id, "Intro Panel".into()).unwrap();
        store
            .set_area_last_export_path(area.id, "/tmp/intro-panel.svg")
            .unwrap();
        store.set_area_include_partial(area.id, false).unwrap();

        let mut saved = store.save_as(&dst).unwrap();
        assert_eq!(saved.db_path(), Some(dst.as_path()));
        let settings = saved.load_document_settings().unwrap();
        assert_eq!(settings.background, BackgroundStyle::White);
        assert!(settings.grid_enabled);
        assert_eq!(settings.sidebar_tab, SidebarTab::Timeline);

        // Verify Muted and Custom background variants persist cleanly too.
        saved
            .save_document_settings(&DocumentSettings {
                background: BackgroundStyle::Muted,
                ..settings.clone()
            })
            .unwrap();
        assert_eq!(
            saved.load_document_settings().unwrap().background,
            BackgroundStyle::Muted
        );

        let custom_bg = BackgroundStyle::Custom(Color::rgb(0x12, 0x24, 0x36));
        saved
            .save_document_settings(&DocumentSettings {
                background: custom_bg,
                ..settings
            })
            .unwrap();
        assert_eq!(saved.load_document_settings().unwrap().background, custom_bg);

        let areas = saved.load_areas().unwrap();
        assert_eq!(areas.len(), 1);
        assert_eq!(areas[0].name, "Intro Panel");
        assert!(!areas[0].include_partial);
        assert_eq!(
            areas[0].last_export_path.as_deref(),
            Some("/tmp/intro-panel.svg")
        );

        assert!(saved.undo().unwrap().is_some());
        assert_eq!(saved.load_areas().unwrap()[0].name, "Hero Panel");

        drop(saved);
        for p in [&src, &dst] {
            let _ = std::fs::remove_file(p);
            let _ = std::fs::remove_file(wal_sidecar(p, "-wal"));
            let _ = std::fs::remove_file(wal_sidecar(p, "-shm"));
        }
    }

    #[test]
    fn fill_shape_and_eraser_width_roundtrip_with_undo_redo() {
        let mut store = DocumentStore::open_in_memory().unwrap();
        assert_eq!(store.load_eraser_width(), ERASER_DEFAULT_WIDTH);
        store.save_eraser_width(36.0).unwrap();
        assert_eq!(store.load_eraser_width(), 36.0);
        assert_eq!(store.load_fill_gap_close(), FILL_DEFAULT_GAP_CLOSE);
        store.save_fill_gap_close(12.0).unwrap();
        assert_eq!(store.load_fill_gap_close(), 12.0);

        let stroke = store
            .add_stroke(
                StrokeStyle::pen(Color::rgb(20, 20, 20), 4.0),
                vec![
                    StrokePoint::new(0.0, 0.0, 0.5, 0),
                    StrokePoint::new(100.0, 0.0, 0.5, 10),
                ],
            )
            .unwrap();
        let fill = store
            .add_fill(
                Color::rgb(60, 140, 220),
                vec![vec![[10.0, 10.0], [90.0, 10.0], [90.0, 90.0], [10.0, 90.0]]],
                Some(stroke.z_order - 1),
            )
            .unwrap();
        assert_eq!(fill.z_order, stroke.z_order - 1);

        let all = store.load_all_active_elements().unwrap();
        assert_eq!(all.len(), 2);
        // Fill should sort before the enclosing stroke.
        assert_eq!(all[0].id(), fill.id);
        assert_eq!(all[1].id(), stroke.id);

        assert!(store.undo().unwrap().is_some());
        assert_eq!(store.load_all_active_elements().unwrap().len(), 1);
        assert!(store.redo().unwrap().is_some());
        assert_eq!(store.load_all_active_elements().unwrap().len(), 2);

        // Atomic erase carve: replace 1 stroke with 2 carved fill fragments
        let carve = store
            .apply_erase_carve(
                &[stroke.id],
                vec![
                    NewFillSpec {
                        color: Color::rgb(20, 20, 20),
                        contours: vec![vec![[0.0, 0.0], [30.0, 0.0], [30.0, 4.0], [0.0, 4.0]]],
                        z_order: stroke.z_order,
                        shade: None,
                    },
                    NewFillSpec {
                        color: Color::rgb(20, 20, 20),
                        contours: vec![vec![[70.0, 0.0], [100.0, 0.0], [100.0, 4.0], [70.0, 4.0]]],
                        z_order: stroke.z_order,
                        shade: None,
                    },
                ],
            )
            .unwrap();
        assert_eq!(carve.removed.len(), 1);
        assert_eq!(carve.added.len(), 2);
        assert_eq!(store.load_all_active_elements().unwrap().len(), 3);

        // Undo restores original stroke and removes both carved fragments
        assert!(store.undo().unwrap().is_some());
        assert_eq!(store.load_all_active_elements().unwrap().len(), 2);
        // Redo re-applies the carve
        assert!(store.redo().unwrap().is_some());
        assert_eq!(store.load_all_active_elements().unwrap().len(), 3);
    }

    #[test]
    fn shade_fills_and_shade_widths_roundtrip_with_undo_redo_and_timeline() {
        let mut store = DocumentStore::open_in_memory().unwrap();
        assert_eq!(store.load_darken_width(), ToolKind::Brush.default_width());
        assert_eq!(store.load_brighten_width(), ToolKind::Brush.default_width());
        store.save_darken_width(28.0).unwrap();
        store.save_brighten_width(42.0).unwrap();
        assert_eq!(store.load_darken_width(), 28.0);
        assert_eq!(store.load_brighten_width(), 42.0);

        let base_color = Color::rgb(60, 140, 220);
        let base_fill = store
            .add_fill(
                base_color,
                vec![vec![[0.0, 0.0], [100.0, 0.0], [100.0, 100.0], [0.0, 100.0]]],
                Some(5),
            )
            .unwrap();

        let dark_shade = FillShade {
            mode: es_core::ShadeMode::Darken,
            base_color,
        };
        // 1. Darken carves base_fill into two non-overlapping pieces (left base + right darkened)
        let dark_res = store
            .apply_shade_fills(
                true,
                &[base_fill.id],
                vec![
                    NewFillSpec {
                        color: base_color,
                        contours: vec![vec![[0.0, 0.0], [50.0, 0.0], [50.0, 100.0], [0.0, 100.0]]],
                        z_order: base_fill.z_order,
                        shade: None,
                    },
                    NewFillSpec {
                        color: base_color.shaded(es_core::ShadeMode::Darken),
                        contours: vec![vec![[50.0, 0.0], [100.0, 0.0], [100.0, 100.0], [50.0, 100.0]]],
                        z_order: base_fill.z_order,
                        shade: Some(dark_shade),
                    },
                ],
            )
            .unwrap();
        assert_eq!(dark_res.removed.len(), 1);
        assert_eq!(dark_res.added.len(), 2);
        let active_after_dark = store.load_all_active_elements().unwrap();
        assert_eq!(active_after_dark.len(), 2);
        let loaded_dark = active_after_dark
            .iter()
            .find_map(|e| match e {
                Element::Fill(f) if f.shade == Some(dark_shade) => Some(f),
                _ => None,
            })
            .expect("FillShade metadata must persist through SQLite");
        let dark_id = loaded_dark.id;
        let left_id = dark_res.added[0].id();

        // 2. Brighten restores darkened piece and unifies it back with left base fill
        let bright_res = store
            .apply_shade_fills(
                false,
                &[left_id, dark_id],
                vec![NewFillSpec {
                    color: base_color,
                    contours: vec![vec![[0.0, 0.0], [100.0, 0.0], [100.0, 100.0], [0.0, 100.0]]],
                    z_order: base_fill.z_order,
                    shade: None,
                }],
            )
            .unwrap();
        assert_eq!(bright_res.removed.len(), 2);
        assert_eq!(bright_res.added.len(), 1);
        assert_eq!(store.load_all_active_elements().unwrap().len(), 1);

        let (_cursor, timeline) = store.list_timeline().unwrap();
        let labels: Vec<&str> = timeline.iter().map(|e| e.label.as_str()).collect();
        assert_eq!(labels, vec!["Fill shape", "Darkened 2 fills", "Brightened fill"]);

        // Undo Brighten -> restores both carved pieces including dark_id with shade metadata
        assert!(store.undo().unwrap().is_some());
        let active_after_undo1 = store.load_all_active_elements().unwrap();
        assert_eq!(active_after_undo1.len(), 2);
        assert!(active_after_undo1.iter().any(|e| e.id() == dark_id));

        // Undo Darken -> back to original uncarved base_fill
        assert!(store.undo().unwrap().is_some());
        let active_after_undo2 = store.load_all_active_elements().unwrap();
        assert_eq!(active_after_undo2.len(), 1);
        assert_eq!(active_after_undo2[0].id(), base_fill.id);

        // Redo Darken + Brighten -> unified back cleanly
        assert!(store.redo().unwrap().is_some());
        assert!(store.redo().unwrap().is_some());
        let active_after_redo = store.load_all_active_elements().unwrap();
        assert_eq!(active_after_redo.len(), 1);
        assert_eq!(active_after_redo[0].id(), bright_res.added[0].id());
    }

    #[test]
    fn document_folder_stays_free_of_wal_and_shm_sidecars() {
        let dir = std::env::temp_dir().join(format!(
            "everscribble-clean-dir-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let doc = dir.join("sketch.escr");

        {
            let mut store = DocumentStore::open_path(&doc).unwrap();
            store
                .add_stroke(
                    StrokeStyle::pen(Color::rgb(15, 15, 15), 3.0),
                    vec![
                        StrokePoint::new(0.0, 0.0, 0.5, 0),
                        StrokePoint::new(40.0, 10.0, 0.7, 10),
                    ],
                )
                .unwrap();

            // Even while the store is open and actively mutated, no -wal or -shm
            // files may exist in the document's folder.
            assert!(!wal_sidecar(&doc, "-wal").exists());
            assert!(!wal_sidecar(&doc, "-shm").exists());

            assert!(store.flush_if_autosave().unwrap());
            assert!(!wal_sidecar(&doc, "-wal").exists());
            assert!(!wal_sidecar(&doc, "-shm").exists());
        }

        // Only the clean `.escr` file should be present in the folder.
        let entries: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(entries, vec!["sketch.escr".to_string()]);

        // Reopening preserves the stroke and still creates no sidecars.
        {
            let store = DocumentStore::open_path(&doc).unwrap();
            assert_eq!(store.load_all_active_elements().unwrap().len(), 1);
            assert!(!wal_sidecar(&doc, "-wal").exists());
            assert!(!wal_sidecar(&doc, "-shm").exists());
        }

        // Simulate a legacy WAL-mode file with uncheckpointed data in `-wal`.
        {
            let legacy = Connection::open(&doc).unwrap();
            schema::init_connection(&legacy).unwrap();
            legacy
                .execute(
                    "INSERT INTO meta (key, value) VALUES ('legacy_wal_marker', ?1)",
                    params![b"ok".as_slice()],
                )
                .unwrap();
            // Do NOT close/checkpoint before asserting sidecar exists.
            assert!(wal_sidecar(&doc, "-wal").exists());
        }
        // Re-open legacy DB and leave WAL mode active on disk, then open via DocumentStore.
        {
            let store = DocumentStore::open_path(&doc).unwrap();
            assert!(!wal_sidecar(&doc, "-wal").exists());
            assert!(!wal_sidecar(&doc, "-shm").exists());
            let marker: Vec<u8> = store
                .conn
                .query_row(
                    "SELECT value FROM meta WHERE key = 'legacy_wal_marker'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(marker, b"ok");
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn smart_history_pruning_enforces_count_and_byte_limits_and_gcs_deleted_rows() {
        let mut store = DocumentStore::open_in_memory().unwrap();
        let style = StrokeStyle::pen(Color::rgb(20, 20, 20), 3.0);
        let pts = vec![
            StrokePoint::new(0.0, 0.0, 0.5, 0),
            StrokePoint::new(20.0, 15.0, 0.7, 10),
        ];

        // Add a stroke and immediately delete it (op 1 = add, op 2 = delete).
        let deleted_elem = store.add_stroke(style, pts.clone()).unwrap();
        store.delete_elements(&[deleted_elem.id]).unwrap();

        // Add 10 more active strokes (ops 3..=12).
        for _ in 0..10 {
            store.add_stroke(style, pts.clone()).unwrap();
        }
        assert_eq!(store.list_timeline().unwrap().1.len(), 12);

        // Soft-deleted element still exists while its delete op is in history.
        let raw_deleted_before: i64 = store
            .conn
            .query_row(
                "SELECT COUNT(*) FROM elements WHERE id = ?1",
                params![deleted_elem.id.0],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(raw_deleted_before, 1);

        // Prune with max_ops = 5 -> drops ops 1..=7, keeping ops 8..=12.
        {
            let tx = store.conn.transaction().unwrap();
            let pruned = prune_history_with_limits(&tx, 5, MAX_HISTORY_BYTES, 2).unwrap();
            tx.commit().unwrap();
            assert_eq!(pruned, 7);
        }

        // Only 5 history ops remain, all 10 active strokes are still intact,
        // and the unreachable soft-deleted stroke has been garbage-collected!
        assert_eq!(store.list_timeline().unwrap().1.len(), 5);
        assert_eq!(store.load_all_active_elements().unwrap().len(), 10);
        let raw_deleted_after: i64 = store
            .conn
            .query_row(
                "SELECT COUNT(*) FROM elements WHERE id = ?1",
                params![deleted_elem.id.0],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(raw_deleted_after, 0);

        // Byte-budget pruning still respects the min_ops safety floor (e.g. min_ops = 3 with tiny 1-byte cap).
        {
            let tx = store.conn.transaction().unwrap();
            let pruned = prune_history_with_limits(&tx, 100, 1, 3).unwrap();
            tx.commit().unwrap();
            assert_eq!(pruned, 2);
        }
        assert_eq!(store.list_timeline().unwrap().1.len(), 3);
    }

    #[test]
    fn redo_tail_truncation_gcs_unreachable_undone_strokes() {
        let mut store = DocumentStore::open_in_memory().unwrap();
        let style = StrokeStyle::pen(Color::rgb(20, 20, 20), 3.0);
        let pts = vec![
            StrokePoint::new(0.0, 0.0, 0.5, 0),
            StrokePoint::new(30.0, 10.0, 0.7, 10),
        ];

        let _s1 = store.add_stroke(style, pts.clone()).unwrap();
        let _s2 = store.add_stroke(style, pts.clone()).unwrap();
        assert!(store.undo().unwrap().is_some()); // s2 is now soft-deleted in redo tail

        // Inserting s3 truncates the redo tail (dropping s2's AddElement op) and GCs s2.
        let _s3 = store.add_stroke(style, pts).unwrap();

        let total_rows: i64 = store
            .conn
            .query_row("SELECT COUNT(*) FROM elements", [], |r| r.get(0))
            .unwrap();
        let deleted_rows: i64 = store
            .conn
            .query_row(
                "SELECT COUNT(*) FROM elements WHERE deleted = 1",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(total_rows, 2);
        assert_eq!(deleted_rows, 0);
    }

    #[test]
    fn staggered_coalescing_squashes_medium_and_deep_tiers_and_roundtrips_undo_redo() {
        let mut store = DocumentStore::open_in_memory().unwrap();
        let style = StrokeStyle::pen(Color::rgb(20, 20, 20), 3.0);
        let pts = vec![
            StrokePoint::new(0.0, 0.0, 0.5, 0),
            StrokePoint::new(25.0, 10.0, 0.7, 10),
        ];

        // Add 20 strokes (ops 1..=20).
        for _ in 0..20 {
            store.add_stroke(style, pts.clone()).unwrap();
        }
        assert_eq!(store.load_all_active_elements().unwrap().len(), 20);

        // Coalesce with recent=4, medium_group=4, medium_buckets=1, deep_group=2:
        // Older prefix has 16 fine ops -> 4 medium checkpoints (4 steps each),
        // then oldest 2 medium checkpoints merge into 1 deep checkpoint (8 steps)!
        // Resulting rows: [8-step deep, 4-step med, 4-step med, 1, 1, 1, 1] = 7 rows.
        {
            let tx = store.conn.transaction().unwrap();
            let squashed = coalesce_staggered_history_with_limits(&tx, 4, 4, 1, 2).unwrap();
            tx.commit().unwrap();
            assert!(squashed > 0);
        }

        let (_, entries) = store.list_timeline().unwrap();
        assert_eq!(entries.len(), 7);
        assert_eq!(entries[0].label, "Checkpoint (8 steps)");
        assert_eq!(entries[1].label, "Checkpoint (4 steps)");
        assert_eq!(entries[2].label, "Checkpoint (4 steps)");
        assert_eq!(entries[3].label, "Pen stroke");

        // Undo the 4 fine steps one by one -> 16 active elements remain.
        for expected in (16..20).rev() {
            assert!(store.undo().unwrap().is_some());
            assert_eq!(store.load_all_active_elements().unwrap().len(), expected);
        }
        // Undo 1st medium checkpoint (4 steps) -> 12 active.
        assert!(store.undo().unwrap().is_some());
        assert_eq!(store.load_all_active_elements().unwrap().len(), 12);
        // Undo 2nd medium checkpoint (4 steps) -> 8 active.
        assert!(store.undo().unwrap().is_some());
        assert_eq!(store.load_all_active_elements().unwrap().len(), 8);
        // Undo deep checkpoint (8 steps) -> 0 active!
        assert!(store.undo().unwrap().is_some());
        assert_eq!(store.load_all_active_elements().unwrap().len(), 0);
        assert!(store.undo().unwrap().is_none());

        // Redo all 7 entries back to 20 active elements!
        for _ in 0..7 {
            assert!(store.redo().unwrap().is_some());
        }
        assert_eq!(store.load_all_active_elements().unwrap().len(), 20);
        assert!(store.redo().unwrap().is_none());
    }

    #[test]
    fn batch_compaction_cancels_ephemeral_elements_and_gcs_them() {
        let mut store = DocumentStore::open_in_memory().unwrap();
        let style = StrokeStyle::pen(Color::rgb(20, 20, 20), 3.0);
        let pts = vec![
            StrokePoint::new(0.0, 0.0, 0.5, 0),
            StrokePoint::new(25.0, 10.0, 0.7, 10),
        ];

        // Ops 1..=2: create + delete an ephemeral stroke. Ops 3..=4: two keeper strokes.
        let ephemeral = store.add_stroke(style, pts.clone()).unwrap();
        store.delete_elements(&[ephemeral.id]).unwrap();
        store.add_stroke(style, pts.clone()).unwrap();
        store.add_stroke(style, pts.clone()).unwrap();
        // Plus 2 recent strokes so ops 1..=4 fall into the older prefix.
        store.add_stroke(style, pts.clone()).unwrap();
        store.add_stroke(style, pts).unwrap();

        {
            let tx = store.conn.transaction().unwrap();
            coalesce_staggered_history_with_limits(&tx, 2, 4, 10, 5).unwrap();
            tx.commit().unwrap();
        }

        // Ephemeral stroke was cancelled out of the checkpoint AND garbage-collected!
        let eph_count: i64 = store
            .conn
            .query_row(
                "SELECT COUNT(*) FROM elements WHERE id = ?1",
                params![ephemeral.id.0],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(eph_count, 0);
        assert_eq!(store.load_all_active_elements().unwrap().len(), 4);

        // Undoing everything still cleanly reaches 0 active elements and redoing reaches 4.
        while store.undo().unwrap().is_some() {}
        assert_eq!(store.load_all_active_elements().unwrap().len(), 0);
        while store.redo().unwrap().is_some() {}
        assert_eq!(store.load_all_active_elements().unwrap().len(), 4);
    }
}
