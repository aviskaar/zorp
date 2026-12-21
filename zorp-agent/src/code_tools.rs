//! Read-only tools over the code index (#363, ADR 0154).
//!
//! `code_symbols`, `code_callers`, `code_callees` and `code_impact` let a
//! model use structure code already computed while it answers. They read
//! `code.db` and nothing else, and none of them can start, refresh or delete
//! an index: a person does that, from the Code view or the route behind it.
//! `no_tool_starts_a_code_index` in `agent.rs` says so.
//!
//! Every row a tool returns is code-derived: a symbol's name, kind, file and
//! lines, and for a link the file and line it is written at and whether code
//! settled it. An unresolved link is printed with its reason and as
//! "possibly", so the model can say "possibly called from" rather than
//! "called from". Every list is bounded, so a hub function cannot flood the
//! context. The cached model readings in the `explanations` table are never
//! read here: model text does not come back to a model as a fact.
//!
//! A tool answers about the workspace the agent runs in, `Context::repo_root`,
//! and a symbol id from another workspace's index is not found here. An id
//! is a lookup key, checked for its format, and never joined onto a path.

use crate::tools::{Context, Tool, ToolError, ToolOutput, ToolResult};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use zorp_code_intel::{Edge, Impact, Index, Link, SymbolId, SymbolKind, SymbolQuery, SymbolRow};

/// The most rows any one call returns, whatever is asked.
pub const MAX_ROWS: usize = 50;
/// The rows a call returns when it does not ask.
pub const DEFAULT_ROWS: usize = 20;
/// The deepest impact a tool walks. Lower than the route's, because every
/// path is context the model has to read.
pub const MAX_TOOL_DEPTH: usize = 3;

/// The four tool names, for registration and the reviewer allow-list.
pub const NAMES: [&str; 4] = [
    "code_symbols",
    "code_callers",
    "code_callees",
    "code_impact",
];

const NOT_INDEXED: &str = "this workspace has no code index yet. Indexing is something a person \
     starts from the Code view; no tool can start it. Answer without it, or say that it would help.";

fn open(db: &Path) -> Result<Index, ToolError> {
    // A read never creates the file. `Index::open` would.
    if !db.exists() {
        return Err(ToolError::new(NOT_INDEXED));
    }
    Index::open(db).map_err(|e| ToolError::new(format!("code index: {e}")))
}

fn limit(args: &Value) -> usize {
    args.get("limit")
        .and_then(Value::as_u64)
        .map(|n| n as usize)
        .unwrap_or(DEFAULT_ROWS)
        .clamp(1, MAX_ROWS)
}

fn id_arg(args: &Value) -> Result<SymbolId, ToolError> {
    let raw = args
        .get("id")
        .and_then(Value::as_str)
        .map(str::trim)
        .ok_or_else(|| ToolError::new("'id' is required: a symbol id from code_symbols"))?;
    SymbolId::parse(raw).map_err(|_| {
        ToolError::new("'id' is not a symbol id; ids are 32 hex characters from code_symbols")
    })
}

fn symbol_line(s: &SymbolRow) -> String {
    let mut line = format!(
        "{} {} at {}:{}-{} id={}",
        s.kind.as_str(),
        s.qualified_name,
        s.path,
        s.start_line,
        s.end_line,
        s.id.as_str()
    );
    if !s.signature.is_empty() {
        line.push_str(&format!("\n    {}", s.signature));
    }
    line
}

fn settled(e: &Edge) -> String {
    match e.reason {
        None => "resolved".to_string(),
        Some(r) => format!("unresolved ({}), possibly", r.as_str()),
    }
}

fn link_line(l: &Link) -> String {
    let who = match &l.symbol {
        Some(s) => format!(
            "{} {} id={}",
            s.kind.as_str(),
            s.qualified_name,
            s.id.as_str()
        ),
        None => format!("`{}` (not a symbol in this index)", l.edge.written),
    };
    format!(
        "- {who}, written at {}:{}, {}",
        l.edge.path,
        l.edge.line,
        settled(&l.edge)
    )
}

/// Find the symbol and check it belongs to this workspace.
fn known(index: &Index, root: &Path, id: &SymbolId) -> Result<SymbolRow, ToolError> {
    index
        .symbol_in(root, id)
        .map_err(|e| ToolError::new(format!("code index: {e}")))?
        .ok_or_else(|| {
            ToolError::new(
                "no symbol with that id in this workspace's index; find it with code_symbols",
            )
        })
}

fn id_schema(extra: Value) -> Value {
    let mut props = json!({
        "id": {"type": "string", "description": "a symbol id from code_symbols"},
    });
    if let (Some(p), Some(e)) = (props.as_object_mut(), extra.as_object()) {
        p.extend(e.clone());
    }
    json!({"type": "object", "properties": props, "required": ["id"]})
}

/// `code_symbols`: find symbols by name, or list one file's.
pub struct CodeSymbols {
    db: PathBuf,
}

/// `code_callers` and `code_callees`: links into or out of one symbol.
pub struct CodeLinks {
    db: PathBuf,
    callers: bool,
}

/// `code_impact`: callers of callers, as paths.
pub struct CodeImpact {
    db: PathBuf,
}

/// The four tools, reading the index at `db`.
pub fn tools(db: PathBuf) -> Vec<Box<dyn Tool>> {
    vec![
        Box::new(CodeSymbols { db: db.clone() }),
        Box::new(CodeLinks {
            db: db.clone(),
            callers: true,
        }),
        Box::new(CodeLinks {
            db: db.clone(),
            callers: false,
        }),
        Box::new(CodeImpact { db }),
    ]
}

impl Tool for CodeSymbols {
    fn name(&self) -> &str {
        "code_symbols"
    }

    fn description(&self) -> &str {
        "Find functions, methods, types and modules in this workspace's code index by name, \
         or list the symbols in one file. Read only. Returns each symbol's kind, file, lines \
         and id; pass the id to code_callers, code_callees or code_impact."
    }

    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "name": {"type": "string", "description": "a name or part of one"},
                "path": {"type": "string", "description": "a file path relative to the workspace"},
                "kind": {"type": "string", "description": "function, method, struct, enum, trait, impl, class, module or import"},
                "limit": {"type": "integer", "description": "at most 50"}
            }
        })
    }

    fn guideline(&self) -> Option<&str> {
        Some(
            "The code_* tools answer from an index code built: a link marked unresolved is a guess \
             by name, so say \"possibly\" when you rely on one.",
        )
    }

    fn run(&self, args: &Value, cx: &mut Context) -> ToolResult {
        let text = |k: &str| {
            args.get(k)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        };
        let kind = match text("kind") {
            Some(k) => Some(
                SymbolKind::parse(&k)
                    .ok_or_else(|| ToolError::new(format!("'{k}' is not a symbol kind")))?,
            ),
            None => None,
        };
        let query = SymbolQuery {
            name: text("name"),
            path: text("path"),
            kind,
            limit: Some(limit(args)),
        };
        if query.name.is_none() && query.path.is_none() {
            return Err(ToolError::new("give a 'name' or a 'path'"));
        }
        let index = open(&self.db)?;
        let page = index
            .symbols(&cx.repo_root, &query)
            .map_err(|e| ToolError::new(format!("code index: {e}")))?;
        let mut out = format!("{} symbols", page.rows.len());
        if page.truncated {
            out.push_str(", more not shown");
        }
        out.push_str(":\n");
        for s in &page.rows {
            out.push_str(&symbol_line(s));
            out.push('\n');
        }
        Ok(ToolOutput::new(out, format!("{} symbols", page.rows.len())))
    }
}

impl Tool for CodeLinks {
    fn name(&self) -> &str {
        if self.callers {
            "code_callers"
        } else {
            "code_callees"
        }
    }

    fn description(&self) -> &str {
        if self.callers {
            "Who calls one symbol, from this workspace's code index. Read only. Each row gives the \
             caller, the file and line of the call, and whether code resolved it or matched it \
             only by name. Resolved rows come first."
        } else {
            "What one symbol calls or imports, from this workspace's code index. Read only. Each row \
             gives the target, the file and line of the call, and whether code resolved it or \
             matched it only by name. Resolved rows come first."
        }
    }

    fn schema(&self) -> Value {
        id_schema(json!({"limit": {"type": "integer", "description": "at most 50"}}))
    }

    fn run(&self, args: &Value, cx: &mut Context) -> ToolResult {
        let id = id_arg(args)?;
        let index = open(&self.db)?;
        let symbol = known(&index, &cx.repo_root, &id)?;
        let n = limit(args);
        let page = if self.callers {
            index.callers(&id, Some(n))
        } else {
            index.callees(&id, Some(n))
        }
        .map_err(|e| ToolError::new(format!("code index: {e}")))?;
        let what = if self.callers { "callers" } else { "callees" };
        let mut out = format!(
            "{what} of {} {} ({}",
            symbol.kind.as_str(),
            symbol.qualified_name,
            page.rows.len()
        );
        if page.truncated {
            out.push_str(", more not shown");
        }
        out.push_str("):\n");
        if page.rows.is_empty() {
            out.push_str("- none found in the index\n");
        }
        for l in &page.rows {
            out.push_str(&link_line(l));
            out.push('\n');
        }
        Ok(ToolOutput::new(out, format!("{} {what}", page.rows.len())))
    }
}

fn impact_text(symbol: &SymbolRow, impact: &Impact) -> String {
    let mut out = format!(
        "impact of {} {}: callers of callers to depth {} ({} paths",
        symbol.kind.as_str(),
        symbol.qualified_name,
        impact.depth,
        impact.paths.len()
    );
    if impact.truncated {
        out.push_str(", more not shown");
    }
    out.push_str("):\n");
    if impact.paths.is_empty() {
        out.push_str("- nothing in the index reaches it\n");
    }
    for p in &impact.paths {
        let hops: Vec<String> = p
            .hops
            .iter()
            .map(|h| {
                format!(
                    "{} ({}:{}, {})",
                    h.symbol.qualified_name,
                    h.edge.path,
                    h.edge.line,
                    settled(&h.edge)
                )
            })
            .collect();
        out.push_str(&format!(
            "- {}: {}\n",
            p.certainty.as_str(),
            hops.join(" <- ")
        ));
    }
    out
}

impl Tool for CodeImpact {
    fn name(&self) -> &str {
        "code_impact"
    }

    fn description(&self) -> &str {
        "What a change to one symbol could reach: chains of callers of callers, from this \
         workspace's code index. Read only. A path through any unresolved link is marked possible."
    }

    fn schema(&self) -> Value {
        id_schema(json!({
            "depth": {"type": "integer", "description": "1 to 3, default 2"},
            "limit": {"type": "integer", "description": "paths to show, at most 50"}
        }))
    }

    fn run(&self, args: &Value, cx: &mut Context) -> ToolResult {
        let id = id_arg(args)?;
        let depth = args
            .get("depth")
            .and_then(Value::as_u64)
            .map(|d| d as usize)
            .unwrap_or(2)
            .clamp(1, MAX_TOOL_DEPTH);
        let index = open(&self.db)?;
        let symbol = known(&index, &cx.repo_root, &id)?;
        let mut impact = index
            .impact(&id, Some(depth))
            .map_err(|e| ToolError::new(format!("code index: {e}")))?;
        let n = limit(args);
        if impact.paths.len() > n {
            impact.paths.truncate(n);
            impact.truncated = true;
        }
        Ok(ToolOutput::new(
            impact_text(&symbol, &impact),
            format!("{} impact paths", impact.paths.len()),
        ))
    }
}

// ------------------------------------------------------------ code_search (#369)

/// Makes the embedder a search uses: the local Ollama from the environment
/// in a real run, a stand-in in a test.
pub type MakeEmbedder = Box<
    dyn Fn() -> Result<Box<dyn zorp_code_search::Embedder>, zorp_code_search::EmbedError>
        + Send
        + Sync,
>;

const NOT_BUILT: &str = "this workspace has no semantic code index yet. Building one is something \
     a person starts from the Code view; no tool can start it. Use code_symbols to find code by \
     name instead.";

/// Search the semantic index (#369). It reads `code-search.db` and sends the
/// query to the local embedder, which `zorp_recall` holds to a loopback
/// address, and never creates, builds or refreshes anything.
pub struct CodeSearch {
    db: PathBuf,
    make: MakeEmbedder,
}

/// The tool, embedding queries through the local Ollama the environment
/// names (`ZORP_EMBED_URL`, `ZORP_EMBED_MODEL`), refused if it is not on this
/// machine.
pub fn search_tool(db: PathBuf) -> Box<dyn Tool> {
    search_tool_with(
        db,
        Box::new(|| {
            zorp_code_search::OllamaEmbedder::from_env()
                .map(|e| Box::new(e) as Box<dyn zorp_code_search::Embedder>)
        }),
    )
}

pub fn search_tool_with(db: PathBuf, make: MakeEmbedder) -> Box<dyn Tool> {
    Box::new(CodeSearch { db, make })
}

impl Tool for CodeSearch {
    fn name(&self) -> &str {
        "code_search"
    }

    fn description(&self) -> &str {
        "Find code and docs in this workspace by meaning, such as \"where do we handle \
         retries?\", from a semantic index embedded on this machine. Read only. Returns places \
         to look, ranked by similarity: for who calls what, use code_callers, code_callees or \
         code_impact, never this."
    }

    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "query": {"type": "string", "description": "what you are looking for, in words"},
                "limit": {"type": "integer", "description": "at most 50, default 20"}
            },
            "required": ["query"]
        })
    }

    fn run(&self, args: &Value, cx: &mut Context) -> ToolResult {
        let query = args
            .get("query")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|q| !q.is_empty())
            .ok_or_else(|| ToolError::new("'query' is required"))?;
        if query.chars().count() > 500 {
            return Err(ToolError::new("'query' is over 500 characters"));
        }
        // A read never creates the file.
        if !self.db.exists() {
            return Err(ToolError::new(NOT_BUILT));
        }
        let index = zorp_code_search::SemanticIndex::open(&self.db)
            .map_err(|e| ToolError::new(format!("code search index: {e}")))?;
        let built = index
            .status(&cx.repo_root)
            .map_err(|e| ToolError::new(format!("code search index: {e}")))?;
        if built.is_none() {
            return Err(ToolError::new(NOT_BUILT));
        }
        let embedder = (self.make)().map_err(|e| ToolError::new(e.to_string()))?;
        let hits = index
            .search(&cx.repo_root, query, embedder.as_ref(), limit(args))
            .map_err(|e| ToolError::new(e.to_string()))?;
        let mut out = format!(
            "{} places by meaning (embedding similarity, computed on this machine). These are \
             places to look, not facts about structure: a high score says the text is similar, \
             not that the code is called or connected.\n",
            hits.len()
        );
        for h in &hits {
            out.push_str(&format!(
                "{}:{}-{} {} {} similarity {:.2}",
                h.path,
                h.start_line,
                h.end_line,
                h.kind.as_str(),
                if h.title.is_empty() {
                    "(untitled)"
                } else {
                    &h.title
                },
                h.score
            ));
            if let Some(id) = &h.symbol_id {
                out.push_str(&format!(" id {id}"));
            }
            out.push('\n');
        }
        Ok(ToolOutput::new(
            out,
            format!("{} places by meaning", hits.len()),
        ))
    }
}
