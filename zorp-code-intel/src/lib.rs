//! A read-only code index: tree-sitter symbols and raw edges in SQLite.
//!
//! This crate walks a directory, parses Rust and Python with tree-sitter,
//! and stores what it found: files, symbols and the raw call and import
//! edges, as written. Resolving those edges into a graph is a separate step
//! (#361). Everything is decided in code; no model is involved.
//!
//! Three rules hold the whole thing up (ADR 0154):
//!
//! - **It reads and nothing else.** No process is spawned, no build tool is
//!   run, nothing is fetched. The grammars are compiled in. Nothing in the
//!   indexed tree is written, moved or deleted, and the index file may not
//!   sit inside the root it indexes.
//! - **Nothing is dropped silently.** A file that is too large, unreadable,
//!   not UTF-8, a symlink leaving the root, or that parses with errors is
//!   recorded as a problem with its path. A parse error does not stop the
//!   walk.
//! - **A symbol id is a lookup key.** It is checked for its format before a
//!   query runs and it is never joined onto a path.
//!
//! The crate depends on no other workspace member and knows nothing about
//! agents, tools or HTTP. Its caller chooses where the index file lives and
//! has already checked the root.

mod extract;
mod schema;
mod walk;

use rusqlite::{params, Connection, OptionalExtension};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

pub use extract::Language;

/// Files over this size are skipped and recorded, never parsed.
pub const MAX_FILE_BYTES: u64 = 1024 * 1024;

/// The most rows a listing returns before it says it was truncated.
pub const DEFAULT_LIMIT: usize = 200;

#[derive(Debug)]
pub enum Error {
    Io(std::io::Error),
    Sqlite(rusqlite::Error),
    /// The index file would sit inside the root being indexed, which would
    /// make indexing write into the workspace.
    IndexInsideRoot {
        index: PathBuf,
        root: PathBuf,
    },
    NotADirectory(PathBuf),
    BadSymbolId,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Io(e) => write!(f, "{e}"),
            Error::Sqlite(e) => write!(f, "code index database: {e}"),
            Error::IndexInsideRoot { index, root } => write!(
                f,
                "the code index {} is inside {}, and indexing never writes into the tree it reads",
                index.display(),
                root.display()
            ),
            Error::NotADirectory(p) => write!(f, "{} is not a directory", p.display()),
            Error::BadSymbolId => write!(f, "not a symbol id"),
        }
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error::Io(e)
    }
}

impl From<rusqlite::Error> for Error {
    fn from(e: rusqlite::Error) -> Self {
        Error::Sqlite(e)
    }
}

/// A symbol id: 32 lowercase hex characters. Anything else is refused
/// before a query runs, and an id is never used to build a path.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct SymbolId(String);

impl SymbolId {
    pub fn parse(s: &str) -> Result<SymbolId, Error> {
        if s.len() == 32
            && s.bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            Ok(SymbolId(s.to_string()))
        } else {
            Err(Error::BadSymbolId)
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for SymbolId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// Why a file was not indexed, or was indexed with a caveat.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProblemKind {
    TooLarge,
    SymlinkOutside,
    Unreadable,
    NotUtf8,
    ParseError,
}

impl ProblemKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ProblemKind::TooLarge => "too_large",
            ProblemKind::SymlinkOutside => "symlink_outside",
            ProblemKind::Unreadable => "unreadable",
            ProblemKind::NotUtf8 => "not_utf8",
            ProblemKind::ParseError => "parse_error",
        }
    }

    fn parse(s: &str) -> ProblemKind {
        match s {
            "too_large" => ProblemKind::TooLarge,
            "symlink_outside" => ProblemKind::SymlinkOutside,
            "unreadable" => ProblemKind::Unreadable,
            "not_utf8" => ProblemKind::NotUtf8,
            _ => ProblemKind::ParseError,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Problem {
    pub path: String,
    pub kind: ProblemKind,
    pub detail: String,
}

/// What a refresh did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Report {
    /// Source files the walk found and could read.
    pub seen: usize,
    /// Files parsed this time, because they were new or had changed.
    pub indexed: usize,
    /// Files whose content hash matched, left untouched.
    pub unchanged: usize,
    /// Files no longer present, whose rows were removed.
    pub removed: usize,
    /// Problems recorded across the root after this refresh.
    pub problems: usize,
}

/// Progress during a refresh, for a status line.
#[derive(Clone, Copy, Debug)]
pub struct Progress {
    pub seen: usize,
    pub indexed: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Status {
    pub root: PathBuf,
    /// Seconds since the Unix epoch.
    pub refreshed_at: i64,
    pub files: usize,
    pub symbols: usize,
    pub raw_edges: usize,
    pub problems: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileRow {
    /// Relative to the root, with forward slashes.
    pub path: String,
    pub language: Language,
    pub content_hash: String,
    pub size: u64,
    pub has_parse_errors: bool,
    /// Which refresh last parsed this file. Unchanged files keep theirs.
    pub generation: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SymbolKind {
    Module,
    Function,
    Method,
    Struct,
    Enum,
    Trait,
    Impl,
    Class,
    Import,
}

impl SymbolKind {
    pub fn as_str(self) -> &'static str {
        match self {
            SymbolKind::Module => "module",
            SymbolKind::Function => "function",
            SymbolKind::Method => "method",
            SymbolKind::Struct => "struct",
            SymbolKind::Enum => "enum",
            SymbolKind::Trait => "trait",
            SymbolKind::Impl => "impl",
            SymbolKind::Class => "class",
            SymbolKind::Import => "import",
        }
    }

    pub fn parse(s: &str) -> Option<SymbolKind> {
        Some(match s {
            "module" => SymbolKind::Module,
            "function" => SymbolKind::Function,
            "method" => SymbolKind::Method,
            "struct" => SymbolKind::Struct,
            "enum" => SymbolKind::Enum,
            "trait" => SymbolKind::Trait,
            "impl" => SymbolKind::Impl,
            "class" => SymbolKind::Class,
            "import" => SymbolKind::Import,
            _ => return None,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SymbolRow {
    pub id: SymbolId,
    pub path: String,
    pub language: Language,
    pub kind: SymbolKind,
    pub name: String,
    /// Containers and name, joined with `::` for Rust and `.` for Python.
    pub qualified_name: String,
    /// The enclosing type, impl or class, if any.
    pub container: Option<String>,
    pub signature: String,
    /// 1-based, inclusive.
    pub start_line: u32,
    pub end_line: u32,
    /// sha256 of the symbol's own source text.
    pub content_hash: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RawEdgeKind {
    /// `f()`, `a::b()`.
    Call,
    /// `x.f()`.
    MethodCall,
    /// `println!()`.
    Macro,
    /// `use`, `import`, `from ... import`.
    Import,
}

impl RawEdgeKind {
    pub fn as_str(self) -> &'static str {
        match self {
            RawEdgeKind::Call => "call",
            RawEdgeKind::MethodCall => "method_call",
            RawEdgeKind::Macro => "macro",
            RawEdgeKind::Import => "import",
        }
    }

    fn parse(s: &str) -> RawEdgeKind {
        match s {
            "method_call" => RawEdgeKind::MethodCall,
            "macro" => RawEdgeKind::Macro,
            "import" => RawEdgeKind::Import,
            _ => RawEdgeKind::Call,
        }
    }
}

/// An edge as written in the source, before any resolution.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RawEdge {
    /// The innermost enclosing function, method or file module.
    pub from: SymbolId,
    pub kind: RawEdgeKind,
    /// The name being called or imported: the last segment for a call, the
    /// module path for an import. Empty when the source names nothing
    /// static, as in `obj[name]()`.
    pub target: String,
    /// The callee or import exactly as written.
    pub written: String,
    pub path: String,
    pub line: u32,
    pub column: u32,
}

#[derive(Clone, Debug, Default)]
pub struct SymbolQuery {
    /// Substring of the name, case-insensitive.
    pub name: Option<String>,
    /// Only symbols in this file.
    pub path: Option<String>,
    pub kind: Option<SymbolKind>,
    pub limit: Option<usize>,
}

/// A bounded answer. `truncated` is set whenever rows were left out, so a
/// bound never passes for a complete answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Page<T> {
    pub rows: Vec<T>,
    pub truncated: bool,
}

/// An open code index.
pub struct Index {
    conn: Connection,
    path: PathBuf,
}

impl Index {
    /// Open or create the index file.
    pub fn open(db: &Path) -> Result<Index, Error> {
        let conn = Connection::open(db)?;
        schema::migrate(&conn)?;
        Ok(Index {
            conn,
            path: db.to_path_buf(),
        })
    }

    /// The canonical form of a root, as rows are keyed.
    fn canonical_root(root: &Path) -> Result<PathBuf, Error> {
        let canonical = root.canonicalize()?;
        if !canonical.is_dir() {
            return Err(Error::NotADirectory(canonical));
        }
        Ok(canonical)
    }

    fn root_id(&self, root: &Path) -> Result<Option<i64>, Error> {
        let root = Self::canonical_root(root)?;
        Ok(self
            .conn
            .query_row(
                "SELECT id FROM roots WHERE path = ?1",
                params![root.to_string_lossy()],
                |r| r.get(0),
            )
            .optional()?)
    }

    /// Refuse when the index file is inside `root`. The file may not exist
    /// yet, so its directory is what gets canonicalized.
    fn refuse_index_inside(&self, root: &Path) -> Result<(), Error> {
        let dir = self
            .path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let dir = dir.canonicalize()?;
        if dir.starts_with(root) {
            return Err(Error::IndexInsideRoot {
                index: self.path.clone(),
                root: root.to_path_buf(),
            });
        }
        Ok(())
    }

    /// Walk `root` and bring its rows up to date: new and changed files are
    /// parsed, unchanged ones are left alone, missing ones are removed. The
    /// whole refresh is one transaction, so a failure leaves the previous
    /// index as it was.
    pub fn refresh(
        &mut self,
        root: &Path,
        mut progress: impl FnMut(Progress),
    ) -> Result<Report, Error> {
        let root = Self::canonical_root(root)?;
        self.refuse_index_inside(&root)?;
        let root_str = root.to_string_lossy().to_string();
        let walked = walk::walk(&root);

        let tx = self.conn.transaction()?;
        tx.execute(
            "INSERT OR IGNORE INTO roots (path) VALUES (?1)",
            params![root_str],
        )?;
        let (root_id, generation): (i64, i64) = tx.query_row(
            "SELECT id, generation + 1 FROM roots WHERE path = ?1",
            params![root_str],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let known: HashMap<String, String> = {
            let mut stmt = tx.prepare("SELECT path, content_hash FROM files WHERE root_id = ?1")?;
            let rows = stmt
                .query_map(params![root_id], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<Result<_, _>>()?;
            rows
        };
        // Problems the walk finds are recomputed every time. A parse error
        // belongs to its file's rows and goes when they go.
        tx.execute(
            "DELETE FROM problems WHERE root_id = ?1 AND kind != 'parse_error'",
            params![root_id],
        )?;

        let mut report = Report::default();
        let mut present: HashSet<String> = HashSet::new();
        let mut walk_problems = walked.problems;
        for found in &walked.files {
            let text = match walk::read(&found.abs) {
                walk::Read::Text(t) => t,
                walk::Read::Problem(kind, detail) => {
                    walk_problems.push(Problem {
                        path: found.rel.clone(),
                        kind,
                        detail,
                    });
                    continue;
                }
            };
            present.insert(found.rel.clone());
            report.seen += 1;
            let hash = format!("{:x}", Sha256::digest(text.as_bytes()));
            if known.get(&found.rel) == Some(&hash) {
                report.unchanged += 1;
            } else {
                forget_file(&tx, root_id, &found.rel)?;
                let out = extract::extract(&root_str, &found.rel, found.language, &text);
                tx.execute(
                    "INSERT INTO files (root_id, path, language, content_hash, size,
                                        has_parse_errors, generation)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                    params![
                        root_id,
                        found.rel,
                        found.language.as_str(),
                        hash,
                        text.len() as i64,
                        out.parse_error.is_some() as i64,
                        generation
                    ],
                )?;
                {
                    let mut ins = tx.prepare_cached(
                        "INSERT INTO symbols (id, root_id, path, language, kind, name,
                             qualified_name, container, signature, start_line, end_line,
                             content_hash)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
                    )?;
                    for s in &out.symbols {
                        ins.execute(params![
                            s.id,
                            root_id,
                            found.rel,
                            found.language.as_str(),
                            s.kind.as_str(),
                            s.name,
                            s.qualified_name,
                            s.container,
                            s.signature,
                            s.start_line,
                            s.end_line,
                            s.content_hash
                        ])?;
                    }
                    let mut ins = tx.prepare_cached(
                        "INSERT INTO raw_edges (root_id, from_symbol, kind, target, written,
                             path, line, col)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                    )?;
                    for e in &out.edges {
                        ins.execute(params![
                            root_id,
                            e.from,
                            e.kind.as_str(),
                            e.target,
                            e.written,
                            found.rel,
                            e.line,
                            e.column
                        ])?;
                    }
                }
                if let Some(detail) = out.parse_error {
                    tx.execute(
                        "INSERT INTO problems (root_id, path, kind, detail)
                         VALUES (?1, ?2, 'parse_error', ?3)",
                        params![root_id, found.rel, detail],
                    )?;
                }
                report.indexed += 1;
            }
            progress(Progress {
                seen: report.seen,
                indexed: report.indexed,
            });
        }

        for path in known.keys() {
            if !present.contains(path) {
                forget_file(&tx, root_id, path)?;
                report.removed += 1;
            }
        }
        for p in &walk_problems {
            tx.execute(
                "INSERT INTO problems (root_id, path, kind, detail) VALUES (?1, ?2, ?3, ?4)",
                params![root_id, p.path, p.kind.as_str(), p.detail],
            )?;
        }
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        tx.execute(
            "UPDATE roots SET refreshed_at = ?1, generation = ?2 WHERE id = ?3",
            params![now, generation, root_id],
        )?;
        report.problems = tx.query_row(
            "SELECT COUNT(*) FROM problems WHERE root_id = ?1",
            params![root_id],
            |r| r.get::<_, i64>(0),
        )? as usize;
        tx.commit()?;
        Ok(report)
    }

    pub fn status(&self, root: &Path) -> Result<Option<Status>, Error> {
        let Some(root_id) = self.root_id(root)? else {
            return Ok(None);
        };
        let count = |table: &str| -> Result<usize, Error> {
            let n: i64 = self.conn.query_row(
                &format!("SELECT COUNT(*) FROM {table} WHERE root_id = ?1"),
                params![root_id],
                |r| r.get(0),
            )?;
            Ok(n as usize)
        };
        let refreshed_at: i64 = self.conn.query_row(
            "SELECT refreshed_at FROM roots WHERE id = ?1",
            params![root_id],
            |r| r.get(0),
        )?;
        Ok(Some(Status {
            root: Self::canonical_root(root)?,
            refreshed_at,
            files: count("files")?,
            symbols: count("symbols")?,
            raw_edges: count("raw_edges")?,
            problems: count("problems")?,
        }))
    }

    pub fn files(&self, root: &Path) -> Result<Vec<FileRow>, Error> {
        let Some(root_id) = self.root_id(root)? else {
            return Ok(Vec::new());
        };
        let mut stmt = self.conn.prepare(
            "SELECT path, language, content_hash, size, has_parse_errors, generation
             FROM files WHERE root_id = ?1 ORDER BY path",
        )?;
        let rows = stmt
            .query_map(params![root_id], |r| {
                Ok(FileRow {
                    path: r.get(0)?,
                    language: Language::parse(&r.get::<_, String>(1)?),
                    content_hash: r.get(2)?,
                    size: r.get::<_, i64>(3)? as u64,
                    has_parse_errors: r.get::<_, i64>(4)? != 0,
                    generation: r.get(5)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn problems(&self, root: &Path) -> Result<Vec<Problem>, Error> {
        let Some(root_id) = self.root_id(root)? else {
            return Ok(Vec::new());
        };
        let mut stmt = self.conn.prepare(
            "SELECT path, kind, detail FROM problems WHERE root_id = ?1 ORDER BY path, kind",
        )?;
        let rows = stmt
            .query_map(params![root_id], |r| {
                Ok(Problem {
                    path: r.get(0)?,
                    kind: ProblemKind::parse(&r.get::<_, String>(1)?),
                    detail: r.get(2)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn symbols(&self, root: &Path, query: &SymbolQuery) -> Result<Page<SymbolRow>, Error> {
        let Some(root_id) = self.root_id(root)? else {
            return Ok(Page {
                rows: Vec::new(),
                truncated: false,
            });
        };
        let limit = query.limit.unwrap_or(DEFAULT_LIMIT).max(1);
        let name = query
            .name
            .as_deref()
            // `%` and `_` are LIKE wildcards; a name holds them literally.
            .map(|n| {
                let escaped = n
                    .replace('\\', "\\\\")
                    .replace('%', "\\%")
                    .replace('_', "\\_");
                format!("%{escaped}%")
            });
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {SYMBOL_COLUMNS} FROM symbols
             WHERE root_id = ?1
               AND (?2 IS NULL OR name LIKE ?2 ESCAPE '\\')
               AND (?3 IS NULL OR path = ?3)
               AND (?4 IS NULL OR kind = ?4)
             ORDER BY path, start_line, name
             LIMIT ?5"
        ))?;
        let mut rows = stmt
            .query_map(
                params![
                    root_id,
                    name,
                    query.path,
                    query.kind.map(SymbolKind::as_str),
                    (limit + 1) as i64
                ],
                symbol_row,
            )?
            .collect::<Result<Vec<_>, _>>()?;
        let truncated = rows.len() > limit;
        rows.truncate(limit);
        Ok(Page { rows, truncated })
    }

    pub fn symbol(&self, id: &SymbolId) -> Result<Option<SymbolRow>, Error> {
        Ok(self
            .conn
            .query_row(
                &format!("SELECT {SYMBOL_COLUMNS} FROM symbols WHERE id = ?1"),
                params![id.as_str()],
                symbol_row,
            )
            .optional()?)
    }

    /// The raw edges leaving one symbol, in source order.
    pub fn raw_edges_from(&self, id: &SymbolId) -> Result<Vec<RawEdge>, Error> {
        let mut stmt = self.conn.prepare(
            "SELECT from_symbol, kind, target, written, path, line, col
             FROM raw_edges WHERE from_symbol = ?1 ORDER BY line, col, rowid",
        )?;
        let rows = stmt
            .query_map(params![id.as_str()], raw_edge_row)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Every raw edge under a root. For the resolver.
    pub fn raw_edges(&self, root: &Path) -> Result<Vec<RawEdge>, Error> {
        let Some(root_id) = self.root_id(root)? else {
            return Ok(Vec::new());
        };
        let mut stmt = self.conn.prepare(
            "SELECT from_symbol, kind, target, written, path, line, col
             FROM raw_edges WHERE root_id = ?1 ORDER BY path, line, col, rowid",
        )?;
        let rows = stmt
            .query_map(params![root_id], raw_edge_row)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// The underlying connection, for the resolver in this crate.
    #[allow(dead_code)]
    pub(crate) fn conn(&self) -> &Connection {
        &self.conn
    }
}

/// Remove every row one file contributed.
fn forget_file(tx: &rusqlite::Transaction<'_>, root_id: i64, path: &str) -> Result<(), Error> {
    for table in ["files", "symbols", "raw_edges", "problems"] {
        tx.execute(
            &format!("DELETE FROM {table} WHERE root_id = ?1 AND path = ?2"),
            params![root_id, path],
        )?;
    }
    Ok(())
}

const SYMBOL_COLUMNS: &str = "id, path, language, kind, name, qualified_name, container, \
     signature, start_line, end_line, content_hash";

fn symbol_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<SymbolRow> {
    Ok(SymbolRow {
        id: SymbolId(r.get(0)?),
        path: r.get(1)?,
        language: Language::parse(&r.get::<_, String>(2)?),
        kind: SymbolKind::parse(&r.get::<_, String>(3)?).unwrap_or(SymbolKind::Function),
        name: r.get(4)?,
        qualified_name: r.get(5)?,
        container: r.get(6)?,
        signature: r.get(7)?,
        start_line: r.get::<_, i64>(8)? as u32,
        end_line: r.get::<_, i64>(9)? as u32,
        content_hash: r.get(10)?,
    })
}

fn raw_edge_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<RawEdge> {
    Ok(RawEdge {
        from: SymbolId(r.get(0)?),
        kind: RawEdgeKind::parse(&r.get::<_, String>(1)?),
        target: r.get(2)?,
        written: r.get(3)?,
        path: r.get(4)?,
        line: r.get::<_, i64>(5)? as u32,
        column: r.get::<_, i64>(6)? as u32,
    })
}
