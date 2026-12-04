//! Diagrams in the index: refreshed with the source, linked to code by
//! name, and read back with what the call graph says about each arrow
//! (#367).
//!
//! Two answers are kept apart on purpose. A link says a component and a
//! code name match, and it is always inferred. Code evidence says how many
//! calls and imports the graph holds between the code two linked
//! components point at, counted from `edges` when it is asked for. An arrow
//! with no code evidence is the diagram's claim alone, and says so.

use crate::diagram::{self, Format};
use crate::link::{Candidate, LinkIndex, Strength, TargetKind};
use crate::{walk, Error, Index, Problem, SymbolId};
use rusqlite::{params, OptionalExtension, Transaction};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

/// Directory names too generic to link a component to.
const GENERIC_DIRS: &[&str] = &[
    "src", "lib", "libs", "test", "tests", "bin", "pkg", "internal", "examples", "docs", "app",
];
/// File stems that name their directory rather than themselves.
const GENERIC_STEMS: &[&str] = &["mod", "lib", "main", "__init__", "__main__", "index"];

/// Read every diagram file whose hash changed, forget the ones that went.
/// Returns whether anything changed.
pub(crate) fn refresh(
    tx: &Transaction<'_>,
    root_id: i64,
    found: &[(PathBuf, String)],
    problems: &mut Vec<Problem>,
) -> Result<bool, Error> {
    let known: HashMap<String, String> = {
        let mut stmt =
            tx.prepare("SELECT path, content_hash FROM diagram_files WHERE root_id = ?1")?;
        let rows = stmt
            .query_map(params![root_id], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<_, _>>()?;
        rows
    };
    let mut changed = false;
    let mut present = HashSet::new();
    for (abs, rel) in found {
        let text = match walk::read(abs) {
            walk::Read::Text(t) => t,
            walk::Read::Problem(kind, detail) => {
                problems.push(Problem {
                    path: rel.clone(),
                    kind,
                    detail,
                });
                continue;
            }
        };
        present.insert(rel.clone());
        let hash = format!("{:x}", Sha256::digest(text.as_bytes()));
        if known.get(rel) == Some(&hash) {
            continue;
        }
        forget(tx, root_id, rel)?;
        changed = true;
        tx.execute(
            "INSERT INTO diagram_files (root_id, path, content_hash) VALUES (?1, ?2, ?3)",
            params![root_id, rel, hash],
        )?;
        for block in diagram::blocks(rel, &text) {
            let parsed = match diagram::parse(&block) {
                Ok(p) => p,
                Err(e) => {
                    tx.execute(
                        "INSERT INTO problems (root_id, path, kind, detail)
                         VALUES (?1, ?2, 'parse_error', ?3)",
                        params![
                            root_id,
                            rel,
                            format!("diagram at line {}: {e}", block.start_line)
                        ],
                    )?;
                    continue;
                }
            };
            tx.execute(
                "INSERT INTO diagrams (root_id, path, start_line, format, kind)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    root_id,
                    rel,
                    block.start_line,
                    block.format.as_str(),
                    parsed.kind
                ],
            )?;
            let id = tx.last_insert_rowid();
            for c in &parsed.components {
                tx.execute(
                    "INSERT OR IGNORE INTO diagram_components (diagram_id, key, label, line)
                     VALUES (?1, ?2, ?3, ?4)",
                    params![id, c.key, c.label, c.line],
                )?;
            }
            for a in &parsed.arrows {
                tx.execute(
                    "INSERT INTO diagram_arrows (diagram_id, from_key, to_key, label, line)
                     VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![id, a.from, a.to, a.label, a.line],
                )?;
            }
        }
    }
    for path in known.keys() {
        if !present.contains(path) {
            forget(tx, root_id, path)?;
            changed = true;
        }
    }
    Ok(changed)
}

fn forget(tx: &Transaction<'_>, root_id: i64, path: &str) -> Result<(), Error> {
    // Components, arrows and links go with their diagram (ON DELETE CASCADE).
    for table in ["diagram_files", "diagrams"] {
        tx.execute(
            &format!("DELETE FROM {table} WHERE root_id = ?1 AND path = ?2"),
            params![root_id, path],
        )?;
    }
    tx.execute(
        "DELETE FROM problems WHERE root_id = ?1 AND path = ?2",
        params![root_id, path],
    )?;
    Ok(())
}

/// Every name in the root a component could be linked to.
fn candidates(tx: &Transaction<'_>, root_id: i64) -> Result<Vec<Candidate>, Error> {
    let mut out = Vec::new();
    let mut stmt = tx.prepare(
        "SELECT id, name, kind, path FROM symbols
         WHERE root_id = ?1
           AND (kind IN ('struct', 'enum', 'trait', 'class')
                -- An inline module or namespace. A file's own module row has
                -- no signature, and `mod shapes;` is one line naming the file
                -- that is already a candidate, with none of its code inside.
                OR (kind = 'module' AND signature != '' AND end_line > start_line))
         ORDER BY path, start_line",
    )?;
    let rows = stmt.query_map(params![root_id], |r| {
        Ok(Candidate {
            kind: TargetKind::Symbol,
            target: r.get(0)?,
            name: r.get(1)?,
            aliases: Vec::new(),
            what: r.get(2)?,
            path: r.get(3)?,
        })
    })?;
    for row in rows {
        out.push(row?);
    }
    let paths: Vec<String> = {
        let mut stmt = tx.prepare("SELECT path FROM files WHERE root_id = ?1 ORDER BY path")?;
        let rows = stmt
            .query_map(params![root_id], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        rows
    };
    let mut dirs = HashSet::new();
    for path in &paths {
        let file = path.rsplit('/').next().unwrap_or(path);
        let stem = file.split('.').next().unwrap_or(file);
        // A generic stem such as `index` or `mod` names its directory, but
        // the full name `index.js` still names this file.
        let (name, aliases) = if GENERIC_STEMS.contains(&stem) {
            (file.to_string(), Vec::new())
        } else {
            (stem.to_string(), vec![file.to_string()])
        };
        out.push(Candidate {
            kind: TargetKind::File,
            target: path.clone(),
            name,
            aliases,
            what: "file".into(),
            path: path.clone(),
        });
        let mut dir = path.as_str();
        while let Some((parent, _)) = dir.rsplit_once('/') {
            dirs.insert(parent.to_string());
            dir = parent;
        }
    }
    let crates: Vec<(String, String)> = {
        let mut stmt = tx.prepare(
            "SELECT dir, name FROM crates WHERE root_id = ?1 AND name IS NOT NULL ORDER BY dir",
        )?;
        let rows = stmt
            .query_map(params![root_id], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<_, _>>()?;
        rows
    };
    let mut dirs: Vec<String> = dirs.into_iter().collect();
    dirs.sort();
    for d in dirs {
        let name = d.rsplit('/').next().unwrap_or(&d);
        // A crate's directory is offered once, as the crate.
        if GENERIC_DIRS.contains(&name) || crates.iter().any(|(dir, _)| *dir == d) {
            continue;
        }
        out.push(Candidate {
            kind: TargetKind::Directory,
            target: d.clone(),
            name: name.to_string(),
            aliases: Vec::new(),
            what: "directory".into(),
            path: format!("{d}/"),
        });
    }
    for (dir, name) in crates {
        out.push(Candidate {
            kind: TargetKind::Crate,
            target: dir.clone(),
            name,
            aliases: Vec::new(),
            what: "crate".into(),
            path: if dir.is_empty() {
                "./".into()
            } else {
                format!("{dir}/")
            },
        });
    }
    Ok(out)
}

/// Link every component in the root again. Cheap next to resolution, and
/// a changed file anywhere can add or remove a name a component matches.
pub(crate) fn relink(tx: &Transaction<'_>, root_id: i64) -> Result<(), Error> {
    tx.execute(
        "DELETE FROM diagram_links
         WHERE diagram_id IN (SELECT id FROM diagrams WHERE root_id = ?1)",
        params![root_id],
    )?;
    let cands = candidates(tx, root_id)?;
    let index = LinkIndex::new(&cands);
    let components: Vec<(i64, String, String, String)> = {
        let mut stmt = tx.prepare(
            "SELECT c.diagram_id, c.key, c.label, d.path FROM diagram_components c
             JOIN diagrams d ON d.id = c.diagram_id WHERE d.root_id = ?1",
        )?;
        let rows = stmt
            .query_map(params![root_id], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })?
            .collect::<Result<_, _>>()?;
        rows
    };
    let mut ins = tx.prepare_cached(
        "INSERT INTO diagram_links (diagram_id, component_key, target_kind, target,
             target_path, target_name, strength, matched, evidence)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
    )?;
    for (diagram_id, key, label, near) in components {
        for f in index.link(&key, &label, &near) {
            let c = &cands[f.candidate];
            ins.execute(params![
                diagram_id,
                key,
                c.kind.as_str(),
                c.target,
                c.path,
                c.name,
                f.strength.as_str(),
                f.matched,
                f.evidence
            ])?;
        }
    }
    Ok(())
}

/// One diagram, listed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiagramSummary {
    pub id: i64,
    pub path: String,
    pub start_line: u32,
    pub format: Format,
    pub kind: String,
    pub components: usize,
    pub arrows: usize,
    /// Components with at least one link.
    pub linked: usize,
}

/// A component linked to code by name. Always inferred.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiagramLink {
    pub target_kind: TargetKind,
    /// A symbol id, a file or directory path, or a crate's directory.
    pub target: String,
    pub target_path: String,
    pub target_name: String,
    pub strength: Strength,
    /// The component's name that matched, its key or its label.
    pub matched: String,
    /// The match in words, written by code.
    pub evidence: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiagramComponent {
    pub key: String,
    pub label: String,
    pub line: u32,
    pub links: Vec<DiagramLink>,
}

/// Calls and imports between the code two components are linked to, in
/// one direction. Counted from `edges`; an unresolved edge is counted
/// apart and never as a resolved one.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CodeEvidence {
    pub resolved: usize,
    pub unresolved: usize,
    /// Where the first such edge is written: resolved if there is one.
    pub example: Option<(String, u32)>,
}

/// What the code says about an arrow, read from the graph.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArrowSupport {
    /// At least one resolved call or import between the two, either way.
    Found,
    /// Only unresolved edges, which may or may not be the connection.
    Possible,
    /// Both ends are linked and the graph holds no call or import between
    /// them either way: the arrow is the diagram's claim alone.
    None,
    /// An end of the arrow is linked to no code, so the graph cannot be
    /// asked.
    Unlinked,
}

impl ArrowSupport {
    pub fn as_str(self) -> &'static str {
        match self {
            ArrowSupport::Found => "found",
            ArrowSupport::Possible => "possible",
            ArrowSupport::None => "none",
            ArrowSupport::Unlinked => "unlinked",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiagramArrow {
    pub from: String,
    pub to: String,
    pub label: String,
    pub line: u32,
    /// Edges from what `from` links to into what `to` links to.
    pub forward: CodeEvidence,
    /// And the other way, since an arrow may be drawn either way round.
    pub backward: CodeEvidence,
    pub support: ArrowSupport,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagram {
    pub summary: DiagramSummary,
    pub components: Vec<DiagramComponent>,
    pub arrows: Vec<DiagramArrow>,
}

/// A component that links to a symbol or the file it is in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiagramMention {
    pub diagram: DiagramSummary,
    pub component_key: String,
    pub component_label: String,
    pub line: u32,
    pub link: DiagramLink,
}

/// The code a link points at, as an SQL condition on a symbol `s`.
enum Scope {
    /// A symbol's own lines, and for a type the methods filed under its
    /// name in the same file, since a Rust type's code is in its `impl`.
    Symbol {
        path: String,
        start: u32,
        end: u32,
        name: String,
    },
    File(String),
    Prefix(String),
}

const SUMMARY_SELECT: &str = "SELECT d.id, d.path, d.start_line, d.format, d.kind,
        (SELECT COUNT(*) FROM diagram_components c WHERE c.diagram_id = d.id),
        (SELECT COUNT(*) FROM diagram_arrows a WHERE a.diagram_id = d.id),
        (SELECT COUNT(DISTINCT l.component_key) FROM diagram_links l WHERE l.diagram_id = d.id)
     FROM diagrams d";

fn summary_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<DiagramSummary> {
    Ok(DiagramSummary {
        id: r.get(0)?,
        path: r.get(1)?,
        start_line: r.get(2)?,
        format: Format::parse(&r.get::<_, String>(3)?).unwrap_or(Format::Mermaid),
        kind: r.get(4)?,
        components: r.get::<_, i64>(5)? as usize,
        arrows: r.get::<_, i64>(6)? as usize,
        linked: r.get::<_, i64>(7)? as usize,
    })
}

const LINK_COLUMNS: &str =
    "target_kind, target, target_path, target_name, strength, matched, evidence";

fn link_row(r: &rusqlite::Row<'_>, at: usize) -> rusqlite::Result<DiagramLink> {
    Ok(DiagramLink {
        target_kind: TargetKind::parse(&r.get::<_, String>(at)?).unwrap_or(TargetKind::Symbol),
        target: r.get(at + 1)?,
        target_path: r.get(at + 2)?,
        target_name: r.get(at + 3)?,
        strength: Strength::parse(&r.get::<_, String>(at + 4)?).unwrap_or(Strength::Partial),
        matched: r.get(at + 5)?,
        evidence: r.get(at + 6)?,
    })
}

fn like_escape(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_")
}

impl Index {
    /// Every diagram in the root, in path and line order.
    pub fn diagrams(&self, root: &Path) -> Result<Vec<DiagramSummary>, Error> {
        let Some(root_id) = self.root_id(root)? else {
            return Ok(Vec::new());
        };
        let mut stmt = self.conn.prepare(&format!(
            "{SUMMARY_SELECT} WHERE d.root_id = ?1 ORDER BY d.path, d.start_line"
        ))?;
        let rows = stmt
            .query_map(params![root_id], summary_row)?
            .collect::<Result<_, _>>()?;
        Ok(rows)
    }

    /// One diagram with its components, their links, and what the call
    /// graph holds between the two ends of each arrow. `None` when the id
    /// is not a diagram in this root.
    pub fn diagram(&self, root: &Path, id: i64) -> Result<Option<Diagram>, Error> {
        let Some(root_id) = self.root_id(root)? else {
            return Ok(None);
        };
        let Some(summary) = self
            .conn
            .query_row(
                &format!("{SUMMARY_SELECT} WHERE d.root_id = ?1 AND d.id = ?2"),
                params![root_id, id],
                summary_row,
            )
            .optional()?
        else {
            return Ok(None);
        };
        let mut components: Vec<DiagramComponent> = {
            let mut stmt = self.conn.prepare(
                "SELECT key, label, line FROM diagram_components
                 WHERE diagram_id = ?1 ORDER BY line, key",
            )?;
            let rows = stmt
                .query_map(params![id], |r| {
                    Ok(DiagramComponent {
                        key: r.get(0)?,
                        label: r.get(1)?,
                        line: r.get(2)?,
                        links: Vec::new(),
                    })
                })?
                .collect::<Result<_, _>>()?;
            rows
        };
        {
            let mut stmt = self.conn.prepare(&format!(
                "SELECT component_key, {LINK_COLUMNS} FROM diagram_links
                 WHERE diagram_id = ?1 ORDER BY component_key, target_path, target_name"
            ))?;
            let rows = stmt.query_map(params![id], |r| {
                Ok((r.get::<_, String>(0)?, link_row(r, 1)?))
            })?;
            for row in rows {
                let (key, link) = row?;
                if let Some(c) = components.iter_mut().find(|c| c.key == key) {
                    c.links.push(link);
                }
            }
        }
        let raw_arrows: Vec<(String, String, String, u32)> = {
            let mut stmt = self.conn.prepare(
                "SELECT from_key, to_key, label, line FROM diagram_arrows
                 WHERE diagram_id = ?1 ORDER BY line, rowid",
            )?;
            let rows = stmt
                .query_map(params![id], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
                })?
                .collect::<Result<_, _>>()?;
            rows
        };
        let mut scopes: HashMap<String, Vec<Scope>> = HashMap::new();
        for c in &components {
            scopes.insert(c.key.clone(), self.scopes(&c.links)?);
        }
        let mut arrows = Vec::new();
        for (from, to, label, line) in raw_arrows {
            let empty = Vec::new();
            let a = scopes.get(&from).unwrap_or(&empty);
            let b = scopes.get(&to).unwrap_or(&empty);
            let (forward, backward, support) = if a.is_empty() || b.is_empty() {
                (
                    CodeEvidence::default(),
                    CodeEvidence::default(),
                    ArrowSupport::Unlinked,
                )
            } else {
                let f = self.evidence(root_id, a, b)?;
                let k = self.evidence(root_id, b, a)?;
                let support = if f.resolved + k.resolved > 0 {
                    ArrowSupport::Found
                } else if f.unresolved + k.unresolved > 0 {
                    ArrowSupport::Possible
                } else {
                    ArrowSupport::None
                };
                (f, k, support)
            };
            arrows.push(DiagramArrow {
                from,
                to,
                label,
                line,
                forward,
                backward,
                support,
            });
        }
        Ok(Some(Diagram {
            summary,
            components,
            arrows,
        }))
    }

    /// The content hash recorded for a diagram file the index read, so the
    /// viewer can open it and say whether it changed since. `None` for any
    /// path that is not one, which is how the viewer stays limited to what
    /// the index already holds.
    pub fn diagram_file_hash(&self, root: &Path, path: &str) -> Result<Option<String>, Error> {
        let Some(root_id) = self.root_id(root)? else {
            return Ok(None);
        };
        Ok(self
            .conn
            .query_row(
                "SELECT content_hash FROM diagram_files WHERE root_id = ?1 AND path = ?2",
                params![root_id, path],
                |r| r.get(0),
            )
            .optional()?)
    }

    /// Components linked to this symbol, or to the file it is in.
    pub fn diagram_mentions(
        &self,
        root: &Path,
        id: &SymbolId,
    ) -> Result<Vec<DiagramMention>, Error> {
        let Some(root_id) = self.root_id(root)? else {
            return Ok(Vec::new());
        };
        let Some(symbol) = self.symbol_in(root, id)? else {
            return Ok(Vec::new());
        };
        let mut stmt = self.conn.prepare(&format!(
            "SELECT l.diagram_id, c.key, c.label, c.line, {cols}
             FROM diagram_links l
             JOIN diagrams d ON d.id = l.diagram_id
             JOIN diagram_components c ON c.diagram_id = l.diagram_id AND c.key = l.component_key
             WHERE d.root_id = ?1
               AND ((l.target_kind = 'symbol' AND l.target = ?2)
                    OR (l.target_kind = 'file' AND l.target = ?3))
             ORDER BY d.path, d.start_line, c.line",
            cols = LINK_COLUMNS
                .split(", ")
                .map(|c| format!("l.{c}"))
                .collect::<Vec<_>>()
                .join(", ")
        ))?;
        let rows: Vec<(i64, String, String, u32, DiagramLink)> = stmt
            .query_map(params![root_id, id.as_str(), symbol.path], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, link_row(r, 4)?))
            })?
            .collect::<Result<_, _>>()?;
        let mut out = Vec::new();
        for (diagram_id, key, label, line, link) in rows {
            let summary = self.conn.query_row(
                &format!("{SUMMARY_SELECT} WHERE d.id = ?1"),
                params![diagram_id],
                summary_row,
            )?;
            out.push(DiagramMention {
                diagram: summary,
                component_key: key,
                component_label: label,
                line,
                link,
            });
        }
        Ok(out)
    }

    fn scopes(&self, links: &[DiagramLink]) -> Result<Vec<Scope>, Error> {
        let mut out = Vec::new();
        for l in links {
            match l.target_kind {
                TargetKind::Symbol => {
                    let row: Option<(String, u32, u32, String)> = self
                        .conn
                        .query_row(
                            "SELECT path, start_line, end_line, name FROM symbols WHERE id = ?1",
                            params![l.target],
                            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                        )
                        .optional()?;
                    if let Some((path, start, end, name)) = row {
                        out.push(Scope::Symbol {
                            path,
                            start,
                            end,
                            name,
                        });
                    }
                }
                TargetKind::File => out.push(Scope::File(l.target.clone())),
                TargetKind::Directory => out.push(Scope::Prefix(format!("{}/", l.target))),
                // A crate at the root would be everything, and everything
                // calls everything else; it says nothing about one arrow.
                TargetKind::Crate if l.target.is_empty() => {}
                TargetKind::Crate => out.push(Scope::Prefix(format!("{}/", l.target))),
            }
        }
        Ok(out)
    }

    fn evidence(&self, root_id: i64, from: &[Scope], to: &[Scope]) -> Result<CodeEvidence, Error> {
        let mut args: Vec<rusqlite::types::Value> = vec![root_id.into()];
        let cond = |alias: &str, scopes: &[Scope], args: &mut Vec<rusqlite::types::Value>| {
            let parts: Vec<String> = scopes
                .iter()
                .map(|s| match s {
                    Scope::Symbol {
                        path,
                        start,
                        end,
                        name,
                    } => {
                        args.push(path.clone().into());
                        args.push((*start as i64).into());
                        args.push((*end as i64).into());
                        args.push(name.clone().into());
                        let n = args.len();
                        format!(
                            "({alias}.path = ?{p} AND (({alias}.start_line >= ?{s} \
                             AND {alias}.end_line <= ?{e}) OR {alias}.container IS ?{c}))",
                            p = n - 3,
                            s = n - 2,
                            e = n - 1,
                            c = n
                        )
                    }
                    Scope::File(p) => {
                        args.push(p.clone().into());
                        format!("{alias}.path = ?{}", args.len())
                    }
                    Scope::Prefix(p) => {
                        args.push(format!("{}%", like_escape(p)).into());
                        format!("{alias}.path LIKE ?{} ESCAPE '\\'", args.len())
                    }
                })
                .collect();
            format!("({})", parts.join(" OR "))
        };
        // `IS` rather than `=` above: a free function's container is NULL,
        // and `NOT (x OR NULL)` is NULL, which would drop the row.
        // An edge counts when it leaves code that is only the first box's
        // for code that is only the second's. Where the two boxes' code
        // overlaps (a type and the file it is in, a type and its crate), a
        // call inside the shared part would otherwise back any arrow
        // between them, and say nothing about it.
        let f_in_from = cond("f", from, &mut args);
        let f_in_to = cond("f", to, &mut args);
        let t_in_to = cond("t", to, &mut args);
        let t_in_from = cond("t", from, &mut args);
        let sql = format!(
            "SELECT e.resolution, e.path, e.line FROM edges e
             JOIN symbols f ON f.id = e.from_symbol
             JOIN symbols t ON t.id = e.to_symbol
             WHERE e.root_id = ?1 AND {f_in_from} AND NOT {f_in_to}
               AND {t_in_to} AND NOT {t_in_from}
             ORDER BY e.resolution = 'resolved' DESC, e.path, e.line"
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(args), |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, u32>(2)?,
            ))
        })?;
        let mut ev = CodeEvidence::default();
        for row in rows {
            let (resolution, path, line) = row?;
            if resolution == "resolved" {
                ev.resolved += 1;
            } else {
                ev.unresolved += 1;
            }
            if ev.example.is_none() {
                ev.example = Some((path, line));
            }
        }
        Ok(ev)
    }
}
