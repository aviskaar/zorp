//! What semantic search embeds (#369): one unit per symbol and one per
//! Markdown section, each with its location and a hash of its text.
//!
//! This only reads. The text comes from the files the index already holds,
//! each canonicalized and checked to be under the root again, the way
//! `facts` reads one, and a file that changed since it was indexed is left
//! out and named rather than read with line numbers that no longer match.
//! Embedding is somebody else's job; this crate never talks to a model.

use crate::{walk, Error, Index};
use rusqlite::params;
use std::path::Path;

/// The most lines of a symbol or section a unit carries.
pub const MAX_UNIT_LINES: usize = 60;
/// The most characters a unit carries, whatever its line count.
pub const MAX_UNIT_CHARS: usize = 3000;

/// What a unit is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnitKind {
    Symbol,
    Doc,
}

impl UnitKind {
    pub fn as_str(self) -> &'static str {
        match self {
            UnitKind::Symbol => "symbol",
            UnitKind::Doc => "doc",
        }
    }
}

/// One piece of text to embed, and where it came from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unit {
    /// Stable across refreshes for the same symbol or section: the symbol
    /// id, or `doc:` and the path and heading line.
    pub key: String,
    pub kind: UnitKind,
    pub path: String,
    pub start_line: u32,
    pub end_line: u32,
    /// A symbol's qualified name or a section's heading.
    pub title: String,
    /// The symbol id, for a symbol.
    pub symbol_id: Option<String>,
    pub text: String,
    /// sha256 of `text`: a unit is embedded again only when this changes.
    pub content_hash: String,
}

/// The units under a root, and the files left out because they changed
/// since the last refresh.
#[derive(Clone, Debug, Default)]
pub struct Units {
    pub units: Vec<Unit>,
    pub stale: Vec<String>,
}

impl Index {
    /// Every unit under `root` the index can vouch for.
    pub fn units(&self, root: &Path) -> Result<Units, Error> {
        let mut out = Units::default();
        let Some(root_id) = self.root_id(root)? else {
            return Ok(out);
        };
        let root = root.canonicalize()?;
        let read = |rel: &str, hash: &str, stale: &mut Vec<String>| -> Option<String> {
            let full = root.join(rel).canonicalize().ok()?;
            if !full.starts_with(&root) {
                return None;
            }
            match walk::read(&full) {
                walk::Read::Text(t) if crate::content_hash(&t) == hash => Some(t),
                walk::Read::Text(_) => {
                    stale.push(rel.to_string());
                    None
                }
                walk::Read::Problem(..) => None,
            }
        };

        let files: Vec<(String, String)> = {
            let mut stmt = self
                .conn
                .prepare("SELECT path, content_hash FROM files WHERE root_id = ?1 ORDER BY path")?;
            let rows = stmt
                .query_map(params![root_id], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<Result<_, _>>()?;
            rows
        };
        for (path, hash) in files {
            let Some(text) = read(&path, &hash, &mut out.stale) else {
                continue;
            };
            let lines: Vec<&str> = text.lines().collect();
            let mut stmt = self.conn.prepare_cached(
                "SELECT id, kind, qualified_name, signature, start_line, end_line FROM symbols
                 WHERE root_id = ?1 AND path = ?2
                   AND kind NOT IN ('import', 'module', 'impl')
                 ORDER BY start_line, id",
            )?;
            let rows = stmt.query_map(params![root_id, path], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, u32>(4)?,
                    r.get::<_, u32>(5)?,
                ))
            })?;
            for row in rows {
                let (id, kind, qualified, signature, start, end) = row?;
                let body = excerpt(&lines, start, end);
                let text = format!("{kind} {qualified} in {path}\n{signature}\n{body}");
                out.units.push(unit(
                    id.clone(),
                    UnitKind::Symbol,
                    &path,
                    start,
                    end,
                    qualified,
                    Some(id),
                    text,
                ));
            }
        }

        let docs: Vec<(String, String)> = {
            let mut stmt = self.conn.prepare(
                "SELECT path, content_hash FROM diagram_files
                 WHERE root_id = ?1 AND (path LIKE '%.md' OR path LIKE '%.markdown')
                 ORDER BY path",
            )?;
            let rows = stmt
                .query_map(params![root_id], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<Result<_, _>>()?;
            rows
        };
        for (path, hash) in docs {
            let Some(text) = read(&path, &hash, &mut out.stale) else {
                continue;
            };
            let lines: Vec<&str> = text.lines().collect();
            for (title, start, end) in sections(&lines) {
                let body = excerpt(&lines, start, end);
                if body.trim().is_empty() {
                    continue;
                }
                let text = format!("{title} in {path}\n{body}");
                out.units.push(unit(
                    format!("doc:{path}#{start}"),
                    UnitKind::Doc,
                    &path,
                    start,
                    end,
                    title,
                    None,
                    text,
                ));
            }
        }
        Ok(out)
    }
}

#[allow(clippy::too_many_arguments)]
fn unit(
    key: String,
    kind: UnitKind,
    path: &str,
    start_line: u32,
    end_line: u32,
    title: String,
    symbol_id: Option<String>,
    text: String,
) -> Unit {
    let content_hash = crate::content_hash(&text);
    Unit {
        key,
        kind,
        path: path.to_string(),
        start_line,
        end_line,
        title,
        symbol_id,
        text,
        content_hash,
    }
}

/// Lines `start..=end` (1-based), capped by line count and characters.
fn excerpt(lines: &[&str], start: u32, end: u32) -> String {
    let from = start.saturating_sub(1) as usize;
    let to = (end as usize).min(lines.len());
    let mut out = String::new();
    for line in lines
        .get(from..to)
        .unwrap_or(&[])
        .iter()
        .take(MAX_UNIT_LINES)
    {
        if out.len() + line.len() + 1 > MAX_UNIT_CHARS {
            break;
        }
        out.push_str(line);
        out.push('\n');
    }
    out
}

/// Markdown sections: each ATX heading to the line before the next, and
/// the text before the first heading as a section named after nothing but
/// the file. Headings inside fenced code are not headings.
fn sections(lines: &[&str]) -> Vec<(String, u32, u32)> {
    let mut heads: Vec<(String, u32)> = Vec::new();
    let mut fence: Option<&str> = None;
    for (i, line) in lines.iter().enumerate() {
        let t = line.trim_start();
        let marker = if t.starts_with("```") {
            Some("```")
        } else if t.starts_with("~~~") {
            Some("~~~")
        } else {
            None
        };
        if let Some(m) = marker {
            match fence {
                None => fence = Some(m),
                Some(open) if open == m => fence = None,
                Some(_) => {}
            }
            continue;
        }
        if fence.is_some() {
            continue;
        }
        let hashes = t.chars().take_while(|c| *c == '#').count();
        if (1..=6).contains(&hashes) && t[hashes..].starts_with(' ') {
            heads.push((
                t[hashes..].trim().trim_end_matches('#').trim().to_string(),
                i as u32 + 1,
            ));
        }
    }
    let total = lines.len() as u32;
    let mut out = Vec::new();
    let first = heads.first().map(|h| h.1).unwrap_or(total + 1);
    if first > 1 {
        out.push((String::new(), 1, first - 1));
    }
    for (n, (title, start)) in heads.iter().enumerate() {
        let end = heads.get(n + 1).map(|h| h.1 - 1).unwrap_or(total);
        out.push((title.clone(), *start, end));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sections_split_at_headings_outside_fences() {
        let md = "intro\n\n# One\na\n```\n# not a heading\n```\n## Two\nb\n";
        let lines: Vec<&str> = md.lines().collect();
        assert_eq!(
            sections(&lines),
            vec![
                (String::new(), 1, 2),
                ("One".to_string(), 3, 7),
                ("Two".to_string(), 8, 9),
            ]
        );
    }

    #[test]
    fn an_excerpt_is_capped() {
        let long = "x".repeat(MAX_UNIT_CHARS);
        let lines = vec!["short", long.as_str(), "after"];
        assert_eq!(excerpt(&lines, 1, 3), "short\n");
        let many: Vec<String> = (0..200).map(|i| i.to_string()).collect();
        let refs: Vec<&str> = many.iter().map(String::as_str).collect();
        assert_eq!(excerpt(&refs, 1, 200).lines().count(), MAX_UNIT_LINES);
    }
}
