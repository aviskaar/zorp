//! The facts about one symbol, assembled in code, and the cache of model
//! readings over them (#364).
//!
//! An explanation is two things kept apart. The facts are this module's:
//! the symbol's own source, its signature and place, its callers, callees,
//! importers and impact, every row with its file, line and resolution, all
//! read from the index and the file. The reading is a model's, written over
//! those facts and nothing else, and it is model-authored text wherever it
//! goes. This crate stores it, in `explanations.reading_model_authored`,
//! and never reads it to decide anything: it is handed back to whoever
//! asked, keyed on the hashes of what it was written about, so an edit to
//! the symbol or to anything in its facts makes the cached one stop
//! matching.

use crate::{Error, Impact, Index, Link, Page, SymbolId, SymbolRow};
use rusqlite::{params, OptionalExtension};
use sha2::{Digest, Sha256};
use std::path::Path;

/// The most lines of a symbol's own source the facts carry.
pub const FACT_SOURCE_LINES: usize = 400;
/// The most callers, callees or importers the facts carry, each.
pub const FACT_LINKS: usize = 50;
/// How far impact goes in the facts.
pub const FACT_IMPACT_DEPTH: usize = 2;

/// Everything code knows about one symbol, for a model to word.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Facts {
    pub symbol: SymbolRow,
    /// The symbol's lines, read from the file it was indexed from.
    pub source: String,
    /// True when `FACT_SOURCE_LINES` cut the source short.
    pub source_truncated: bool,
    pub callers: Page<Link>,
    pub callees: Page<Link>,
    /// Only for a module; empty otherwise.
    pub importers: Page<Link>,
    pub impact: Impact,
}

/// A model's reading of a symbol, as it was stored.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CachedReading {
    /// The model's JSON, verbatim as the caller stored it. Model-authored.
    pub reading_model_authored: String,
    pub host: String,
    pub created_at: i64,
}

fn link_line(l: &Link) -> String {
    let who = match &l.symbol {
        Some(s) => format!("{} ({})", s.qualified_name, s.kind.as_str()),
        None => format!(
            "`{}`, not a symbol in this repository's index",
            l.edge.written
        ),
    };
    let how = match l.edge.reason {
        None => "resolved".to_string(),
        Some(r) => format!("unresolved: {}", r.as_str()),
    };
    format!("- {who} at {}:{}, {how}", l.edge.path, l.edge.line)
}

fn links_block(out: &mut String, title: &str, page: &Page<Link>) {
    out.push_str(&format!("{title} ({}", page.rows.len()));
    if page.truncated {
        out.push_str(", more not shown");
    }
    out.push_str("):\n");
    if page.rows.is_empty() {
        out.push_str("- none found\n");
    }
    for l in &page.rows {
        out.push_str(&link_line(l));
        out.push('\n');
    }
    out.push('\n');
}

impl Facts {
    /// The facts as the text a model is handed, and as the page shows them.
    /// Deterministic: the same index and file give the same bytes, which is
    /// what the cache key is computed over.
    pub fn render(&self) -> String {
        let s = &self.symbol;
        let mut out = String::new();
        out.push_str(&format!(
            "symbol: {} {}\nlanguage: {}\nfile: {} lines {} to {}\n",
            s.kind.as_str(),
            s.qualified_name,
            s.language.as_str(),
            s.path,
            s.start_line,
            s.end_line
        ));
        if !s.signature.is_empty() {
            out.push_str(&format!("signature: {}\n", s.signature));
        }
        out.push('\n');
        out.push_str("source");
        if self.source_truncated {
            out.push_str(&format!(" (first {FACT_SOURCE_LINES} lines only)"));
        }
        out.push_str(":\n");
        out.push_str(&self.source);
        if !self.source.ends_with('\n') {
            out.push('\n');
        }
        out.push('\n');
        links_block(&mut out, "callers", &self.callers);
        links_block(&mut out, "callees", &self.callees);
        if s.kind == crate::SymbolKind::Module {
            links_block(&mut out, "importers", &self.importers);
        }
        out.push_str(&format!(
            "impact, callers of callers to depth {} ({}",
            self.impact.depth,
            self.impact.paths.len()
        ));
        if self.impact.truncated {
            out.push_str(", more not shown");
        }
        out.push_str("):\n");
        if self.impact.paths.is_empty() {
            out.push_str("- none found\n");
        }
        for p in &self.impact.paths {
            let chain: Vec<&str> = p
                .hops
                .iter()
                .map(|h| h.symbol.qualified_name.as_str())
                .collect();
            out.push_str(&format!(
                "- {} <- {} ({})\n",
                s.qualified_name,
                chain.join(" <- "),
                p.certainty.as_str()
            ));
        }
        out
    }

    /// The sha256 of `render`, which is what a cached reading is keyed on.
    pub fn hash(&self) -> String {
        format!("{:x}", Sha256::digest(self.render().as_bytes()))
    }
}

impl Index {
    /// Assemble the facts for one symbol under `root`.
    ///
    /// `None` when the symbol is not in this root's index. The file is the
    /// one the index row names, canonicalized and checked to be under the
    /// root again before it is read, never a path built from the id. A file
    /// that changed since it was indexed is refused with `Error::Stale`,
    /// because its line numbers no longer match the graph's.
    pub fn facts(&self, root: &Path, id: &SymbolId) -> Result<Option<Facts>, Error> {
        let Some(symbol) = self.symbol_in(root, id)? else {
            return Ok(None);
        };
        let root = root.canonicalize()?;
        let full = root.join(&symbol.path).canonicalize()?;
        if !full.starts_with(&root) {
            return Err(Error::Stale(symbol.path.clone()));
        }
        let text = std::fs::read_to_string(&full)?;
        let indexed = self
            .file(&root, &symbol.path)?
            .map(|f| f.content_hash)
            .unwrap_or_default();
        if crate::content_hash(&text) != indexed {
            return Err(Error::Stale(symbol.path.clone()));
        }
        let lines: Vec<&str> = text
            .lines()
            .skip(symbol.start_line.saturating_sub(1) as usize)
            .take((symbol.end_line + 1).saturating_sub(symbol.start_line) as usize)
            .collect();
        let source_truncated = lines.len() > FACT_SOURCE_LINES;
        let source = lines
            .into_iter()
            .take(FACT_SOURCE_LINES)
            .collect::<Vec<_>>()
            .join("\n");
        let callers = self.callers(id, Some(FACT_LINKS))?;
        let callees = self.callees(id, Some(FACT_LINKS))?;
        let importers = if symbol.kind == crate::SymbolKind::Module {
            self.importers(id, Some(FACT_LINKS))?
        } else {
            Page {
                rows: Vec::new(),
                truncated: false,
            }
        };
        let impact = self.impact(id, Some(FACT_IMPACT_DEPTH))?;
        Ok(Some(Facts {
            symbol,
            source,
            source_truncated,
            callers,
            callees,
            importers,
            impact,
        }))
    }

    /// A stored reading, only if it was written about exactly these facts
    /// by exactly this model.
    pub fn cached_reading(
        &self,
        root: &Path,
        id: &SymbolId,
        facts: &Facts,
        model: &str,
    ) -> Result<Option<CachedReading>, Error> {
        let Some(root_id) = self.root_id(root)? else {
            return Ok(None);
        };
        Ok(self
            .conn
            .query_row(
                "SELECT reading_model_authored, host, created_at FROM explanations
                 WHERE root_id = ?5 AND symbol_id = ?1 AND model = ?2
                   AND symbol_hash = ?3 AND facts_hash = ?4",
                params![
                    id.as_str(),
                    model,
                    facts.symbol.content_hash,
                    facts.hash(),
                    root_id
                ],
                |r| {
                    Ok(CachedReading {
                        reading_model_authored: r.get(0)?,
                        host: r.get(1)?,
                        created_at: r.get(2)?,
                    })
                },
            )
            .optional()?)
    }

    /// Keep a model's reading, replacing any earlier one by the same model.
    pub fn store_reading(
        &self,
        root: &Path,
        id: &SymbolId,
        facts: &Facts,
        model: &str,
        host: &str,
        reading_model_authored: &str,
    ) -> Result<i64, Error> {
        let Some(root_id) = self.root_id(root)? else {
            return Err(Error::Stale(facts.symbol.path.clone()));
        };
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        self.conn.execute(
            "INSERT OR REPLACE INTO explanations
                 (root_id, symbol_id, model, symbol_hash, facts_hash, host, created_at,
                  reading_model_authored)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                root_id,
                id.as_str(),
                model,
                facts.symbol.content_hash,
                facts.hash(),
                host,
                now,
                reading_model_authored
            ],
        )?;
        Ok(now)
    }
}
