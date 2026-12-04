//! Semantic search over the code index (#369): "where do we handle
//! retries?" answered by embedding similarity, beside the structural graph
//! and never in place of it.
//!
//! The units are the code index's: one per symbol and one per Markdown
//! section, read by `zorp_code_intel::Index::units` with every check that
//! crate already makes. They are embedded through `zorp_recall`'s
//! [`Embedder`], so the boundary is recall's: text goes to a loopback
//! address or it goes nowhere, with no remote provider, no flag that adds
//! one and no fallback. A unit is embedded again only when its content hash
//! changes, and the vectors live in a SQLite file of their own,
//! `code-search.db`, separate from both `code.db` and recall's conversation
//! index, because code does not belong in the conversation index.
//!
//! A hit is a location and a similarity, and nothing more. Callers, callees,
//! imports and impact are never answered from a vector: those come from the
//! graph in `zorp-code-intel`, which can say whether a link is resolved.
//! Nothing here can.

use rusqlite::{params, Connection, OptionalExtension};
use std::collections::HashMap;
use std::fmt;
use std::path::{Path, PathBuf};
use zorp_code_intel::{Index as CodeIndex, UnitKind};
pub use zorp_recall::{EmbedError, Embedder, OllamaEmbedder};

/// The most hits one search returns, whatever is asked.
pub const MAX_HITS: usize = 50;
/// Units written per transaction while embedding, so a long run that fails
/// late keeps what it already paid for.
const BATCH: usize = 100;

#[derive(Debug)]
pub enum Error {
    Sqlite(rusqlite::Error),
    Code(zorp_code_intel::Error),
    Embed(EmbedError),
    /// The index was built by another embedding model, so its vectors are
    /// not comparable with a query embedded by this one.
    OtherModel {
        built_with: String,
        asked_with: String,
    },
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Sqlite(e) => write!(f, "code search index: {e}"),
            Error::Code(e) => write!(f, "{e}"),
            Error::Embed(e) => write!(f, "{e}"),
            Error::OtherModel {
                built_with,
                asked_with,
            } => write!(
                f,
                "this workspace's semantic index was built with {built_with}, and the \
                 embedder is now {asked_with}; build it again before searching"
            ),
        }
    }
}

impl std::error::Error for Error {}

impl From<rusqlite::Error> for Error {
    fn from(e: rusqlite::Error) -> Error {
        Error::Sqlite(e)
    }
}
impl From<zorp_code_intel::Error> for Error {
    fn from(e: zorp_code_intel::Error) -> Error {
        Error::Code(e)
    }
}
impl From<EmbedError> for Error {
    fn from(e: EmbedError) -> Error {
        Error::Embed(e)
    }
}
impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Error {
        Error::Code(zorp_code_intel::Error::Io(e))
    }
}

/// What one build did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Report {
    /// Units the code index offered.
    pub units: usize,
    /// Units sent to the embedder this time: new, or their text changed.
    pub embedded: usize,
    /// Units whose hash matched, left as they were.
    pub unchanged: usize,
    /// Units no longer in the code index, removed.
    pub removed: usize,
    /// Files left out because they changed since the code index read them.
    pub stale: Vec<String>,
}

/// Progress during a build, for a status line.
#[derive(Clone, Copy, Debug)]
pub struct Progress {
    pub done: usize,
    pub total: usize,
}

/// One search result: where to look, and how similar it is. Not a fact
/// about the code's structure.
#[derive(Clone, Debug, PartialEq)]
pub struct Hit {
    pub kind: UnitKind,
    pub path: String,
    pub start_line: u32,
    pub end_line: u32,
    pub title: String,
    pub symbol_id: Option<String>,
    /// Cosine similarity, from -1 to 1.
    pub score: f32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Status {
    pub units: usize,
    pub embedder: String,
    /// Seconds since the Unix epoch.
    pub refreshed_at: i64,
}

pub struct SemanticIndex {
    conn: Connection,
    path: PathBuf,
}

impl SemanticIndex {
    pub fn open(path: &Path) -> Result<SemanticIndex, Error> {
        let conn = Connection::open(path)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS roots (
                 root         TEXT PRIMARY KEY,
                 embedder     TEXT NOT NULL,
                 refreshed_at INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS units (
                 root         TEXT NOT NULL REFERENCES roots(root) ON DELETE CASCADE,
                 key          TEXT NOT NULL,
                 kind         TEXT NOT NULL CHECK (kind IN ('symbol', 'doc')),
                 path         TEXT NOT NULL,
                 start_line   INTEGER NOT NULL,
                 end_line     INTEGER NOT NULL,
                 title        TEXT NOT NULL,
                 symbol_id    TEXT,
                 content_hash TEXT NOT NULL,
                 vector       BLOB NOT NULL,
                 PRIMARY KEY (root, key)
             );",
        )?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        Ok(SemanticIndex {
            conn,
            path: path.to_path_buf(),
        })
    }

    /// Bring `root`'s vectors up to date with the code index: embed what is
    /// new or changed, keep what is not, drop what went. The code index
    /// must already hold the root; this reads it and never refreshes it.
    pub fn refresh(
        &mut self,
        code: &CodeIndex,
        root: &Path,
        embedder: &dyn Embedder,
        mut progress: impl FnMut(Progress),
    ) -> Result<Report, Error> {
        let root = root.canonicalize()?;
        zorp_code_intel::check_location(&self.path, &root)?;
        let key = root.to_string_lossy().to_string();
        let identity = embedder.identity();
        let units = code.units(&root)?;
        let mut report = Report {
            units: units.units.len(),
            stale: units.stale.clone(),
            ..Default::default()
        };

        // Vectors from another model mean nothing next to this one's.
        let built_with: Option<String> = self
            .conn
            .query_row(
                "SELECT embedder FROM roots WHERE root = ?1",
                params![key],
                |r| r.get(0),
            )
            .optional()?;
        if built_with.as_deref() != Some(identity.as_str()) {
            self.conn
                .execute("DELETE FROM roots WHERE root = ?1", params![key])?;
        }
        self.conn.execute(
            "INSERT INTO roots (root, embedder, refreshed_at) VALUES (?1, ?2, ?3)
             ON CONFLICT(root) DO UPDATE SET embedder = excluded.embedder",
            params![key, identity, now()],
        )?;

        let known: HashMap<String, (String, String)> = {
            let mut stmt = self
                .conn
                .prepare("SELECT key, content_hash, path FROM units WHERE root = ?1")?;
            let rows = stmt
                .query_map(params![key], |r| Ok((r.get(0)?, (r.get(1)?, r.get(2)?))))?
                .collect::<Result<_, _>>()?;
            rows
        };
        // A unit in a stale file is neither embedded again nor dropped: its
        // file changed under the code index, so the last vector stands
        // until a refresh of both says what it is now.
        let present: std::collections::HashSet<&str> =
            units.units.iter().map(|u| u.key.as_str()).collect();
        let gone: Vec<String> = known
            .iter()
            .filter(|(k, (_, path))| !present.contains(k.as_str()) && !units.stale.contains(path))
            .map(|(k, _)| k.clone())
            .collect();

        let todo: Vec<&zorp_code_intel::Unit> = units
            .units
            .iter()
            .filter(|u| known.get(&u.key).map(|(h, _)| h) != Some(&u.content_hash))
            .collect();
        report.unchanged = units.units.len() - todo.len();
        let total = todo.len();
        progress(Progress { done: 0, total });
        for batch in todo.chunks(BATCH) {
            let mut vectors = Vec::with_capacity(batch.len());
            for u in batch {
                let v = embedder.embed(&u.text)?;
                if v.is_empty() || v.iter().any(|x| !x.is_finite()) {
                    return Err(Error::Embed(EmbedError::Malformed {
                        message: "an empty or non-finite vector".into(),
                    }));
                }
                vectors.push(v);
            }
            let tx = self.conn.transaction()?;
            {
                let mut ins = tx.prepare_cached(
                    "INSERT INTO units (root, key, kind, path, start_line, end_line, title,
                         symbol_id, content_hash, vector)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
                     ON CONFLICT(root, key) DO UPDATE SET
                         kind = excluded.kind, path = excluded.path,
                         start_line = excluded.start_line, end_line = excluded.end_line,
                         title = excluded.title, symbol_id = excluded.symbol_id,
                         content_hash = excluded.content_hash, vector = excluded.vector",
                )?;
                for (u, v) in batch.iter().zip(&vectors) {
                    ins.execute(params![
                        key,
                        u.key,
                        u.kind.as_str(),
                        u.path,
                        u.start_line,
                        u.end_line,
                        u.title,
                        u.symbol_id,
                        u.content_hash,
                        to_blob(v)
                    ])?;
                }
            }
            tx.commit()?;
            report.embedded += batch.len();
            progress(Progress {
                done: report.embedded,
                total,
            });
        }
        // Units that did not change can still have moved: a line added
        // above a function shifts it without touching its text.
        {
            let tx = self.conn.transaction()?;
            {
                let mut moved = tx.prepare_cached(
                    "UPDATE units SET start_line = ?3, end_line = ?4, path = ?5
                     WHERE root = ?1 AND key = ?2",
                )?;
                for u in &units.units {
                    moved.execute(params![key, u.key, u.start_line, u.end_line, u.path])?;
                }
                let mut del =
                    tx.prepare_cached("DELETE FROM units WHERE root = ?1 AND key = ?2")?;
                for k in &gone {
                    del.execute(params![key, k])?;
                }
                tx.execute(
                    "UPDATE roots SET refreshed_at = ?2 WHERE root = ?1",
                    params![key, now()],
                )?;
            }
            tx.commit()?;
        }
        report.removed = gone.len();
        Ok(report)
    }

    /// The units most similar to `query`, best first. The query is embedded
    /// by the same kind of embedder that built the index, or this refuses.
    pub fn search(
        &self,
        root: &Path,
        query: &str,
        embedder: &dyn Embedder,
        limit: usize,
    ) -> Result<Vec<Hit>, Error> {
        let root = root.canonicalize()?;
        let key = root.to_string_lossy().to_string();
        let Some(built_with): Option<String> = self
            .conn
            .query_row(
                "SELECT embedder FROM roots WHERE root = ?1",
                params![key],
                |r| r.get(0),
            )
            .optional()?
        else {
            return Ok(Vec::new());
        };
        let identity = embedder.identity();
        if built_with != identity {
            return Err(Error::OtherModel {
                built_with,
                asked_with: identity,
            });
        }
        let q = embedder.embed(query)?;
        let q_norm = norm(&q);
        let mut stmt = self.conn.prepare(
            "SELECT kind, path, start_line, end_line, title, symbol_id, vector
             FROM units WHERE root = ?1",
        )?;
        let rows = stmt.query_map(params![key], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, u32>(2)?,
                r.get::<_, u32>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, Option<String>>(5)?,
                r.get::<_, Vec<u8>>(6)?,
            ))
        })?;
        let mut hits = Vec::new();
        for row in rows {
            let (kind, path, start_line, end_line, title, symbol_id, blob) = row?;
            let v = from_blob(&blob);
            if v.len() != q.len() {
                continue;
            }
            let denom = q_norm * norm(&v);
            if denom == 0.0 {
                continue;
            }
            let score = dot(&q, &v) / denom;
            hits.push(Hit {
                kind: if kind == "doc" {
                    UnitKind::Doc
                } else {
                    UnitKind::Symbol
                },
                path,
                start_line,
                end_line,
                title,
                symbol_id,
                score,
            });
        }
        hits.sort_by(|a, b| {
            b.score
                .partial_cmp(&a.score)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.path.cmp(&b.path))
                .then_with(|| a.start_line.cmp(&b.start_line))
        });
        hits.truncate(limit.clamp(1, MAX_HITS));
        Ok(hits)
    }

    pub fn status(&self, root: &Path) -> Result<Option<Status>, Error> {
        let root = root.canonicalize()?;
        let key = root.to_string_lossy().to_string();
        let row: Option<(String, i64)> = self
            .conn
            .query_row(
                "SELECT embedder, refreshed_at FROM roots WHERE root = ?1",
                params![key],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let Some((embedder, refreshed_at)) = row else {
            return Ok(None);
        };
        let units: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM units WHERE root = ?1",
            params![key],
            |r| r.get(0),
        )?;
        Ok(Some(Status {
            units: units as usize,
            embedder,
            refreshed_at,
        }))
    }
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn to_blob(v: &[f32]) -> Vec<u8> {
    v.iter().flat_map(|x| x.to_le_bytes()).collect()
}

fn from_blob(b: &[u8]) -> Vec<f32> {
    b.chunks_exact(4)
        .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
        .collect()
}

fn dot(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

fn norm(a: &[f32]) -> f32 {
    dot(a, a).sqrt()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_vector_round_trips_through_its_blob() {
        let v = vec![0.5, -1.25, 3.0e-7, f32::MAX];
        assert_eq!(from_blob(&to_blob(&v)), v);
    }
}
