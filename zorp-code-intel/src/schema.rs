//! The index file's tables. One file holds every indexed root, keyed by its
//! canonical path, so indexing a second workspace leaves the first intact.
//! Every table here is reproducible from the source alone.

use rusqlite::Connection;

pub const VERSION: i64 = 1;

pub fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "PRAGMA foreign_keys = ON;
         CREATE TABLE IF NOT EXISTS meta (
             key   TEXT PRIMARY KEY,
             value TEXT NOT NULL
         );
         CREATE TABLE IF NOT EXISTS roots (
             id           INTEGER PRIMARY KEY,
             path         TEXT NOT NULL UNIQUE,
             refreshed_at INTEGER NOT NULL DEFAULT 0,
             generation   INTEGER NOT NULL DEFAULT 0
         );
         CREATE TABLE IF NOT EXISTS files (
             root_id          INTEGER NOT NULL REFERENCES roots(id) ON DELETE CASCADE,
             path             TEXT NOT NULL,
             language         TEXT NOT NULL,
             content_hash     TEXT NOT NULL,
             size             INTEGER NOT NULL,
             has_parse_errors INTEGER NOT NULL,
             generation       INTEGER NOT NULL,
             PRIMARY KEY (root_id, path)
         );
         CREATE TABLE IF NOT EXISTS problems (
             root_id INTEGER NOT NULL REFERENCES roots(id) ON DELETE CASCADE,
             path    TEXT NOT NULL,
             kind    TEXT NOT NULL,
             detail  TEXT NOT NULL
         );
         CREATE INDEX IF NOT EXISTS problems_by_path ON problems(root_id, path);
         CREATE TABLE IF NOT EXISTS symbols (
             id             TEXT PRIMARY KEY,
             root_id        INTEGER NOT NULL REFERENCES roots(id) ON DELETE CASCADE,
             path           TEXT NOT NULL,
             language       TEXT NOT NULL,
             kind           TEXT NOT NULL,
             name           TEXT NOT NULL,
             qualified_name TEXT NOT NULL,
             container      TEXT,
             signature      TEXT NOT NULL,
             start_line     INTEGER NOT NULL,
             end_line       INTEGER NOT NULL,
             content_hash   TEXT NOT NULL
         );
         CREATE INDEX IF NOT EXISTS symbols_by_path ON symbols(root_id, path);
         CREATE INDEX IF NOT EXISTS symbols_by_name ON symbols(root_id, name);
         CREATE TABLE IF NOT EXISTS raw_edges (
             root_id     INTEGER NOT NULL REFERENCES roots(id) ON DELETE CASCADE,
             from_symbol TEXT NOT NULL,
             kind        TEXT NOT NULL,
             target      TEXT NOT NULL,
             written     TEXT NOT NULL,
             path        TEXT NOT NULL,
             line        INTEGER NOT NULL,
             col         INTEGER NOT NULL
         );
         CREATE INDEX IF NOT EXISTS raw_edges_by_path ON raw_edges(root_id, path);
         CREATE INDEX IF NOT EXISTS raw_edges_by_from ON raw_edges(from_symbol);
         CREATE TABLE IF NOT EXISTS crates (
             root_id INTEGER NOT NULL REFERENCES roots(id) ON DELETE CASCADE,
             dir     TEXT NOT NULL,
             name    TEXT
         );
         CREATE TABLE IF NOT EXISTS edges (
             root_id     INTEGER NOT NULL REFERENCES roots(id) ON DELETE CASCADE,
             from_symbol TEXT NOT NULL,
             to_symbol   TEXT,
             kind        TEXT NOT NULL,
             resolution  TEXT NOT NULL,
             reason      TEXT,
             written     TEXT NOT NULL,
             path        TEXT NOT NULL,
             line        INTEGER NOT NULL,
             col         INTEGER NOT NULL,
             -- A resolved edge names its target and gives no reason. An
             -- unresolved one always says why. Nothing can store a row that
             -- is both, so nothing can read one back as resolved. A CHECK
             -- that evaluates to NULL passes, hence the explicit IS NOT NULL.
             CHECK (
                 (resolution = 'resolved' AND reason IS NULL AND to_symbol IS NOT NULL)
                 OR (resolution = 'unresolved'
                     AND reason IS NOT NULL
                     AND reason IN ('name_only', 'trait_object', 'dynamic', 'external', 'macro'))
             )
         );
         CREATE INDEX IF NOT EXISTS edges_by_from ON edges(from_symbol);
         CREATE INDEX IF NOT EXISTS edges_by_to ON edges(to_symbol);
         -- A model's reading of one symbol, written over a facts block code
         -- assembled. Model-authored, and the column says so in its name.
         -- Nothing in this crate reads it to decide anything; it is handed
         -- back only when both hashes still match what it was written about.
         CREATE TABLE IF NOT EXISTS explanations (
             root_id     INTEGER NOT NULL REFERENCES roots(id) ON DELETE CASCADE,
             symbol_id   TEXT NOT NULL,
             model       TEXT NOT NULL,
             symbol_hash TEXT NOT NULL,
             facts_hash  TEXT NOT NULL,
             host        TEXT NOT NULL,
             created_at  INTEGER NOT NULL,
             reading_model_authored TEXT NOT NULL,
             PRIMARY KEY (root_id, symbol_id, model)
         );
         -- Diagrams in the repository (#367): Mermaid and PlantUML read as
         -- text. A file's hash decides whether it is read again.
         CREATE TABLE IF NOT EXISTS diagram_files (
             root_id      INTEGER NOT NULL REFERENCES roots(id) ON DELETE CASCADE,
             path         TEXT NOT NULL,
             content_hash TEXT NOT NULL,
             PRIMARY KEY (root_id, path)
         );
         -- AUTOINCREMENT so an id is never reused: a page holding the id of
         -- a diagram that was edited away must get nothing back, not
         -- whichever diagram took its number.
         CREATE TABLE IF NOT EXISTS diagrams (
             id         INTEGER PRIMARY KEY AUTOINCREMENT,
             root_id    INTEGER NOT NULL REFERENCES roots(id) ON DELETE CASCADE,
             path       TEXT NOT NULL,
             start_line INTEGER NOT NULL,
             format     TEXT NOT NULL CHECK (format IN ('mermaid', 'plantuml')),
             kind       TEXT NOT NULL
         );
         CREATE INDEX IF NOT EXISTS diagrams_by_path ON diagrams(root_id, path);
         CREATE TABLE IF NOT EXISTS diagram_components (
             diagram_id INTEGER NOT NULL REFERENCES diagrams(id) ON DELETE CASCADE,
             key        TEXT NOT NULL,
             label      TEXT NOT NULL,
             line       INTEGER NOT NULL,
             PRIMARY KEY (diagram_id, key)
         );
         CREATE TABLE IF NOT EXISTS diagram_arrows (
             diagram_id INTEGER NOT NULL REFERENCES diagrams(id) ON DELETE CASCADE,
             from_key   TEXT NOT NULL,
             to_key     TEXT NOT NULL,
             label      TEXT NOT NULL,
             line       INTEGER NOT NULL
         );
         -- A component linked to code because the names match. There is no
         -- column that could call a link verified: what the code connects
         -- is read from `edges` when it is asked for, and kept apart.
         CREATE TABLE IF NOT EXISTS diagram_links (
             diagram_id    INTEGER NOT NULL REFERENCES diagrams(id) ON DELETE CASCADE,
             component_key TEXT NOT NULL,
             target_kind   TEXT NOT NULL
                 CHECK (target_kind IN ('symbol', 'file', 'directory', 'crate')),
             target        TEXT NOT NULL,
             target_path   TEXT NOT NULL,
             target_name   TEXT NOT NULL,
             strength      TEXT NOT NULL CHECK (strength IN ('exact', 'normalized', 'partial')),
             matched       TEXT NOT NULL,
             evidence      TEXT NOT NULL
         );
         CREATE INDEX IF NOT EXISTS diagram_links_by_diagram ON diagram_links(diagram_id);
         CREATE INDEX IF NOT EXISTS diagram_links_by_target ON diagram_links(target);",
    )?;
    conn.execute(
        "INSERT OR IGNORE INTO meta (key, value) VALUES ('schema_version', ?1)",
        [VERSION.to_string()],
    )?;
    Ok(())
}
