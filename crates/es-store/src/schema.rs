// SPDX-License-Identifier: ISC

use es_core::Palette;
use rusqlite::{Connection, params};

use crate::Result;

const SCHEMA_SQL: &str = r#"
PRAGMA journal_mode = WAL;
PRAGMA synchronous = NORMAL;
PRAGMA foreign_keys = ON;

CREATE TABLE IF NOT EXISTS meta (
    key TEXT PRIMARY KEY,
    value BLOB NOT NULL
);

CREATE TABLE IF NOT EXISTS palette (
    slot INTEGER PRIMARY KEY CHECK (slot BETWEEN 0 AND 5),
    rgba INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS elements (
    id INTEGER PRIMARY KEY,
    kind TEXT NOT NULL,
    z_order INTEGER NOT NULL,
    data BLOB NOT NULL,
    deleted INTEGER NOT NULL DEFAULT 0
);

CREATE INDEX IF NOT EXISTS idx_elements_active_z
    ON elements (deleted, z_order, id);

CREATE VIRTUAL TABLE IF NOT EXISTS elements_rtree USING rtree(
    id,
    min_x, max_x,
    min_y, max_y
);

CREATE TABLE IF NOT EXISTS areas (
    id INTEGER PRIMARY KEY,
    name TEXT NOT NULL,
    min_x REAL NOT NULL,
    min_y REAL NOT NULL,
    max_x REAL NOT NULL,
    max_y REAL NOT NULL,
    visible INTEGER NOT NULL DEFAULT 1,
    deleted INTEGER NOT NULL DEFAULT 0,
    last_export_path TEXT,
    include_partial INTEGER NOT NULL DEFAULT 1
);

CREATE TABLE IF NOT EXISTS assets (
    hash TEXT PRIMARY KEY,
    kind TEXT NOT NULL,
    mime TEXT NOT NULL,
    width REAL NOT NULL,
    height REAL NOT NULL,
    data BLOB NOT NULL
);

CREATE TABLE IF NOT EXISTS history_ops (
    op_id INTEGER PRIMARY KEY AUTOINCREMENT,
    created_at INTEGER NOT NULL,
    payload BLOB NOT NULL
);

CREATE TABLE IF NOT EXISTS history_state (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    cursor_op_id INTEGER NOT NULL
);
"#;

pub fn init_connection(conn: &Connection) -> Result<()> {
    conn.execute_batch(SCHEMA_SQL)?;

    // Seamless migrations for earlier `.escr` / `.doodle` files.
    let _ = conn.execute("ALTER TABLE areas ADD COLUMN last_export_path TEXT", []);
    let _ = conn.execute(
        "ALTER TABLE areas ADD COLUMN include_partial INTEGER NOT NULL DEFAULT 1",
        [],
    );

    // Seed single-row history cursor if fresh database.
    conn.execute(
        "INSERT OR IGNORE INTO history_state (id, cursor_op_id) VALUES (1, 0)",
        [],
    )?;

    // Seed default 6-color palette if fresh database.
    let defaults = Palette::default();
    for (slot, color) in defaults.slots.iter().enumerate() {
        conn.execute(
            "INSERT OR IGNORE INTO palette (slot, rgba) VALUES (?1, ?2)",
            params![slot as i64, color.to_u32() as i64],
        )?;
    }

    Ok(())
}
