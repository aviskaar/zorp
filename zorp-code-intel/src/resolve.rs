//! Raw edges into a graph, in code.
//!
//! Every raw edge becomes one or more rows in `edges`, each either
//! `resolved`, naming exactly one target, or `unresolved` with a reason.
//! Resolution only ever follows what the source says: a path, a `use` or
//! `import`, a type the source names at the call. When it cannot, the edge
//! stays unresolved, and where some symbols in the index carry the called
//! name they are kept as candidates so a reader can see what it might reach.
//! An unresolved row is never turned into a resolved one, and the table has
//! a CHECK constraint that refuses a row claiming both.
//!
//! The reasons:
//!
//! - `name_only`: the name matches symbols in the index, but nothing in the
//!   source says which one, or whether it is one of them at all.
//! - `trait_object`: a method declared in a trait, called on a value whose
//!   type is not known here, so any implementation could answer.
//! - `dynamic`: what is called is computed, as in `getattr(o, n)()`, or is a
//!   parameter holding a function.
//! - `external`: not defined in this repository, such as the standard library.
//! - `macro`: a macro invocation. Its expansion is not read.

use crate::extract::{decode_js_import, JsBinding, Language};
use crate::{Error, RawEdgeKind, Reason, SymbolKind};
use rusqlite::{params, Transaction};
use std::collections::{HashMap, HashSet};

/// More candidates than this and an unresolved edge names none of them.
const CANDIDATE_CAP: usize = 8;
/// How far one alias may lead to another before resolution gives up.
const ALIAS_DEPTH: usize = 8;

pub struct Manifest<'a> {
    pub dir: &'a str,
    pub name: &'a str,
}

struct Sym {
    id: String,
    path: String,
    lang: Language,
    kind: SymbolKind,
    name: String,
    qname: String,
    container: Option<String>,
    signature: String,
}

impl Sym {
    /// The symbol a file is: its module, with no text of its own.
    fn is_file_module(&self) -> bool {
        self.kind == SymbolKind::Module && self.signature.is_empty()
    }
}

struct FileCtx {
    krate: String,
    modpath: Vec<String>,
}

#[derive(Default)]
struct Imports {
    aliases: HashMap<String, Vec<String>>,
    globs: Vec<Vec<String>>,
    /// TypeScript and JavaScript only: what a module exports under a name
    /// it did not define, through `export { a } from`, `export { a }` of an
    /// import, or `export default name`.
    exports: HashMap<String, Vec<String>>,
    /// `export * from` in a TypeScript or JavaScript module.
    export_globs: Vec<Vec<String>>,
}

/// The first segment of a TypeScript or JavaScript path when an import names
/// a package rather than a file in this repository.
const JS_EXTERNAL: &str = "\u{0}external";
/// The first segment when a relative import names no file the index read,
/// such as a stylesheet or a JSON file.
const JS_MISSING: &str = "\u{0}missing";
/// Extensions a TypeScript or JavaScript specifier may leave off, in the
/// order a bundler tries them.
const JS_EXTENSIONS: &[&str] = &[".ts", ".tsx", ".mts", ".cts", ".js", ".jsx", ".mjs", ".cjs"];

enum Lookup {
    Found(Vec<usize>),
    External,
    Missing,
}

struct Ctx<'a> {
    lang: Language,
    krate: &'a str,
    file: &'a str,
    scopes: Vec<Vec<String>>,
    container: Option<&'a str>,
    params: Vec<(String, Option<String>)>,
}

impl Ctx<'_> {
    fn module_scope(&self) -> Vec<String> {
        self.scopes.last().cloned().unwrap_or_default()
    }

    fn param_type(&self, name: &str) -> Option<Option<&str>> {
        self.params
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, t)| t.as_deref())
    }
}

type Resolved = Vec<(Option<usize>, Option<Reason>)>;

struct Graph {
    syms: Vec<Sym>,
    by_id: HashMap<String, usize>,
    files: HashMap<String, FileCtx>,
    paths: HashMap<(String, Vec<String>), Vec<usize>>,
    callables: HashMap<(Language, String), Vec<usize>>,
    method_names: HashMap<(Language, String), Vec<usize>>,
    methods: HashMap<(String, String, String), Vec<usize>>,
    traits: HashSet<(String, String)>,
    trait_methods: HashSet<String>,
    crate_names: HashMap<String, String>,
    imports: HashMap<String, Imports>,
    top_packages: HashSet<String>,
    /// A TypeScript or JavaScript module key, the path without its
    /// extension, to the file it is.
    js_modules: HashMap<String, String>,
}

pub fn resolve(
    tx: &Transaction<'_>,
    root_id: i64,
    manifests: &[Manifest<'_>],
) -> Result<(), Error> {
    let syms: Vec<Sym> = {
        let mut stmt = tx.prepare(
            "SELECT id, path, language, kind, name, qualified_name, container, signature
             FROM symbols WHERE root_id = ?1 ORDER BY path, start_line, rowid",
        )?;
        let rows = stmt
            .query_map(params![root_id], |r| {
                Ok(Sym {
                    id: r.get(0)?,
                    path: r.get(1)?,
                    lang: Language::parse(&r.get::<_, String>(2)?),
                    kind: SymbolKind::parse(&r.get::<_, String>(3)?)
                        .unwrap_or(SymbolKind::Function),
                    name: r.get(4)?,
                    qname: r.get(5)?,
                    container: r.get(6)?,
                    signature: r.get(7)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        rows
    };
    let files: Vec<(String, Language)> = {
        let mut stmt = tx.prepare("SELECT path, language FROM files WHERE root_id = ?1")?;
        let rows = stmt
            .query_map(params![root_id], |r| {
                Ok((r.get(0)?, Language::parse(&r.get::<_, String>(1)?)))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        rows
    };
    let raw: Vec<(String, RawEdgeKind, String, String, String, i64, i64)> = {
        let mut stmt = tx.prepare(
            "SELECT from_symbol, kind, target, written, path, line, col
             FROM raw_edges WHERE root_id = ?1 ORDER BY path, line, col, rowid",
        )?;
        let rows = stmt
            .query_map(params![root_id], |r| {
                Ok((
                    r.get(0)?,
                    crate::RawEdgeKind::parse(&r.get::<_, String>(1)?),
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        rows
    };

    let graph = Graph::build(syms, &files, manifests, &raw);

    tx.execute("DELETE FROM edges WHERE root_id = ?1", params![root_id])?;
    let mut ins = tx.prepare_cached(
        "INSERT INTO edges (root_id, from_symbol, to_symbol, kind, resolution, reason,
                            written, path, line, col)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
    )?;
    let mut scopes_cache: HashMap<usize, Vec<Vec<String>>> = HashMap::new();
    for (from, kind, target, written, path, line, col) in &raw {
        let Some(&from_idx) = graph.by_id.get(from) else {
            continue;
        };
        let scopes = scopes_cache
            .entry(from_idx)
            .or_insert_with(|| graph.scopes(from_idx))
            .clone();
        let s = &graph.syms[from_idx];
        let Some(fctx) = graph.files.get(&s.path) else {
            continue;
        };
        let ctx = Ctx {
            lang: s.lang,
            krate: &fctx.krate,
            file: &s.path,
            scopes,
            container: s.container.as_deref(),
            params: if matches!(s.kind, SymbolKind::Function | SymbolKind::Method) {
                params_of(&s.signature, s.lang)
            } else {
                Vec::new()
            },
        };
        let results = graph.edge(&ctx, *kind, target, written);
        let mut seen = HashSet::new();
        for (to, reason) in results {
            if !seen.insert((to, reason)) {
                continue;
            }
            let resolution = if reason.is_none() {
                "resolved"
            } else {
                "unresolved"
            };
            ins.execute(params![
                root_id,
                from,
                to.map(|i| graph.syms[i].id.as_str()),
                kind.as_str(),
                resolution,
                reason.map(Reason::as_str),
                written,
                path,
                line,
                col
            ])?;
        }
    }
    Ok(())
}

impl Graph {
    fn build(
        syms: Vec<Sym>,
        files: &[(String, Language)],
        manifests: &[Manifest<'_>],
        raw: &[(String, RawEdgeKind, String, String, String, i64, i64)],
    ) -> Graph {
        let init_dirs: HashSet<String> = files
            .iter()
            .filter(|(p, l)| {
                *l == Language::Python && (p == "__init__.py" || p.ends_with("/__init__.py"))
            })
            .map(|(p, _)| parent(p).to_string())
            .collect();
        let mut file_ctx = HashMap::new();
        let mut top_packages = HashSet::new();
        for (path, lang) in files {
            let ctx = match lang {
                Language::Rust => rust_file(path, manifests),
                Language::Python => {
                    let ctx = python_file(path, &init_dirs);
                    if let Some(first) = ctx.modpath.first() {
                        top_packages.insert(first.clone());
                    }
                    ctx
                }
                Language::TypeScript | Language::JavaScript => js_file(path),
            };
            file_ctx.insert(path.clone(), ctx);
        }
        let mut js_modules = HashMap::new();
        let mut js_paths: Vec<&String> = files
            .iter()
            .filter(|(_, l)| l.is_js())
            .map(|(p, _)| p)
            .collect();
        // `a.ts` beside `a.js` is usually the source of a build output; the
        // first extension in `JS_EXTENSIONS` order wins the key.
        js_paths.sort_by_key(|p| (js_extension_rank(p), (*p).clone()));
        for p in js_paths {
            js_modules.entry(js_key(p)).or_insert_with(|| p.clone());
        }
        let crate_names = manifests
            .iter()
            .map(|m| (m.name.replace('-', "_"), format!("rs:{}", m.dir)))
            .collect();

        let mut g = Graph {
            by_id: HashMap::new(),
            files: file_ctx,
            paths: HashMap::new(),
            callables: HashMap::new(),
            method_names: HashMap::new(),
            methods: HashMap::new(),
            traits: HashSet::new(),
            trait_methods: HashSet::new(),
            crate_names,
            imports: HashMap::new(),
            top_packages,
            js_modules,
            syms: Vec::new(),
        };
        for (i, s) in syms.iter().enumerate() {
            g.by_id.insert(s.id.clone(), i);
            let Some(f) = g.files.get(&s.path) else {
                continue;
            };
            if s.kind == SymbolKind::Trait {
                g.traits.insert((f.krate.clone(), s.name.clone()));
            }
            // A method in an object literal has no class to be found under,
            // and filing it under its bare name would shadow a function.
            let loose_js_method =
                s.lang.is_js() && s.kind == SymbolKind::Method && s.container.is_none();
            if !matches!(s.kind, SymbolKind::Import | SymbolKind::Impl) && !loose_js_method {
                let mut full = f.modpath.clone();
                if !s.is_file_module() {
                    full.extend(split_path(&s.qname, s.lang));
                }
                g.paths.entry((f.krate.clone(), full)).or_default().push(i);
            }
            match s.kind {
                SymbolKind::Function
                | SymbolKind::Struct
                | SymbolKind::Enum
                | SymbolKind::Class => {
                    g.callables
                        .entry((s.lang.family(), s.name.clone()))
                        .or_default()
                        .push(i);
                }
                SymbolKind::Method => {
                    g.method_names
                        .entry((s.lang.family(), s.name.clone()))
                        .or_default()
                        .push(i);
                    if let Some(c) = &s.container {
                        let scope = match s.lang {
                            Language::Rust => f.krate.clone(),
                            _ => s.path.clone(),
                        };
                        g.methods
                            .entry((scope, c.clone(), s.name.clone()))
                            .or_default()
                            .push(i);
                    }
                }
                _ => {}
            }
        }
        for s in &syms {
            if s.kind == SymbolKind::Method && s.lang == Language::Rust {
                if let (Some(c), Some(f)) = (&s.container, g.files.get(&s.path)) {
                    if g.traits.contains(&(f.krate.clone(), c.clone())) {
                        g.trait_methods.insert(s.name.clone());
                    }
                }
            }
        }

        // What each file's `use` and `import` statements bring into scope.
        let mut seen_py: HashSet<(String, String)> = HashSet::new();
        for s in &syms {
            if s.kind != SymbolKind::Import || s.lang != Language::Python {
                continue;
            }
            if !seen_py.insert((s.path.clone(), s.signature.clone())) {
                continue;
            }
            let Some(f) = g.files.get(&s.path) else {
                continue;
            };
            let is_init = s.path.ends_with("__init__.py");
            let imports = g.imports.entry(s.path.clone()).or_default();
            python_import(&s.signature, &f.modpath, is_init, imports);
        }
        for (from, kind, _, written, path, _, _) in raw {
            if *kind != RawEdgeKind::Import {
                continue;
            }
            let Some(&i) = g.by_id.get(from) else {
                continue;
            };
            if syms[i].lang != Language::Rust {
                continue;
            }
            let imports = g.imports.entry(path.clone()).or_default();
            for (alias, segs, glob) in use_tree(written) {
                if glob {
                    imports.globs.push(segs);
                } else if let Some(a) = alias {
                    if a != "_" {
                        imports.aliases.insert(a, segs);
                    }
                }
            }
        }
        for (from, kind, target, _, path, _, _) in raw {
            if *kind != RawEdgeKind::Import {
                continue;
            }
            let Some(&i) = g.by_id.get(from) else {
                continue;
            };
            if !syms[i].lang.is_js() {
                continue;
            }
            let (spec, bindings) = decode_js_import(target);
            let module = g.js_module(path, &spec);
            let own = vec![format!("/{}", js_key(path))];
            let imports = g.imports.entry(path.clone()).or_default();
            let with = |base: &[String], name: &str| {
                let mut p = base.to_vec();
                p.push(name.to_string());
                p
            };
            for b in bindings {
                match b {
                    JsBinding::Side => {}
                    JsBinding::Default { local } => {
                        imports.aliases.insert(local, with(&module, "default"));
                    }
                    JsBinding::Namespace { local } => {
                        imports.aliases.insert(local, module.clone());
                    }
                    JsBinding::Named { local, imported } => {
                        imports.aliases.insert(local, with(&module, &imported));
                    }
                    JsBinding::ReExport { exported, imported } => {
                        imports.exports.insert(exported, with(&module, &imported));
                    }
                    JsBinding::ReExportAll => imports.export_globs.push(module.clone()),
                    JsBinding::ReExportNamespace { exported } => {
                        imports.exports.insert(exported, module.clone());
                    }
                    // Settled below, once every import in the file is known.
                    JsBinding::ExportLocal { exported, local } => {
                        imports
                            .exports
                            .insert(exported, with(&own, &format!("\u{0}{local}")));
                    }
                    JsBinding::ExportDefault { local } => {
                        imports
                            .exports
                            .insert("default".to_string(), with(&own, &format!("\u{0}{local}")));
                    }
                }
            }
        }
        // `export { a }` and `export default a` name something in scope in
        // that file: an import if it is one, else its own definition.
        for imports in g.imports.values_mut() {
            let aliases = imports.aliases.clone();
            for target in imports.exports.values_mut() {
                let Some(local) = target.last().and_then(|l| l.strip_prefix('\u{0}')) else {
                    continue;
                };
                let local = local.to_string();
                *target = match aliases.get(&local) {
                    Some(a) => a.clone(),
                    None => {
                        let mut t = target[..target.len() - 1].to_vec();
                        t.push(local);
                        t
                    }
                };
            }
        }
        g.syms = syms;
        g
    }

    /// The module a TypeScript or JavaScript specifier names, as the first
    /// segment of a path: a module key, or a marker for a package or a file
    /// the index did not read.
    fn js_module(&self, from: &str, spec: &str) -> Vec<String> {
        if spec.is_empty() {
            return vec![format!("/{}", js_key(from))];
        }
        if !(spec.starts_with("./") || spec.starts_with("../") || spec == "." || spec == "..") {
            return vec![JS_EXTERNAL.to_string()];
        }
        let Some(joined) = normalize_join(parent(from), spec) else {
            return vec![JS_MISSING.to_string()];
        };
        let bare = js_key(&joined);
        for key in [bare.clone(), joined.clone(), format!("{joined}/index")] {
            let key = key.trim_start_matches('/').to_string();
            if self.js_modules.contains_key(&key) {
                return vec![format!("/{key}")];
            }
        }
        vec![JS_MISSING.to_string()]
    }

    /// The scopes a name used inside symbol `i` is looked up in, innermost
    /// first, ending with the module that holds it. Type, impl and class
    /// bodies are not scopes for a bare name, in either language.
    fn scopes(&self, i: usize) -> Vec<Vec<String>> {
        let s = &self.syms[i];
        let Some(f) = self.files.get(&s.path) else {
            return Vec::new();
        };
        if s.is_file_module() {
            return vec![f.modpath.clone()];
        }
        let segs = split_path(&s.qname, s.lang);
        let mut out = Vec::new();
        for k in (0..=segs.len()).rev() {
            let mut prefix = f.modpath.clone();
            prefix.extend(segs[..k].iter().cloned());
            if k == 0 {
                out.push(prefix);
                break;
            }
            let kinds: Vec<SymbolKind> = self
                .paths
                .get(&(f.krate.clone(), prefix.clone()))
                .map(|v| v.iter().map(|&j| self.syms[j].kind).collect())
                .unwrap_or_default();
            if kinds.contains(&SymbolKind::Module) {
                out.push(prefix);
                break;
            }
            if kinds
                .iter()
                .any(|k| matches!(k, SymbolKind::Function | SymbolKind::Method))
            {
                out.push(prefix);
            }
        }
        out
    }

    fn prefer_files(&self, mut cands: Vec<usize>) -> Vec<usize> {
        if cands.len() > 1 && cands.iter().any(|&c| self.syms[c].is_file_module()) {
            cands.retain(|&c| self.syms[c].is_file_module());
        }
        cands
    }

    fn at(&self, krate: &str, path: &[String]) -> Option<Vec<usize>> {
        self.paths
            .get(&(krate.to_string(), path.to_vec()))
            .map(|v| self.prefer_files(v.clone()))
    }

    fn absolute(&self, krate: &str, path: &[String]) -> Lookup {
        if let Some(c) = self.at(krate, path) {
            return Lookup::Found(c);
        }
        if path.len() >= 2 {
            let (owner, last) = path.split_at(path.len() - 1);
            if let Some(types) = self.at(krate, owner) {
                for t in types {
                    let t = &self.syms[t];
                    if matches!(
                        t.kind,
                        SymbolKind::Struct
                            | SymbolKind::Enum
                            | SymbolKind::Trait
                            | SymbolKind::Class
                    ) {
                        if let Some(m) = self.member(t, &last[0]) {
                            return Lookup::Found(m);
                        }
                    }
                }
            }
        }
        Lookup::Missing
    }

    /// Methods named `name` declared for type `t`, wherever its impls are.
    fn member(&self, t: &Sym, name: &str) -> Option<Vec<usize>> {
        let scope = match t.lang {
            Language::Rust => self.files.get(&t.path)?.krate.clone(),
            _ => t.path.clone(),
        };
        self.methods
            .get(&(scope, t.name.clone(), name.to_string()))
            .cloned()
    }

    fn lookup_name(&self, ctx: &Ctx<'_>, name: &str, depth: usize) -> Lookup {
        for scope in &ctx.scopes {
            let mut p = scope.clone();
            p.push(name.to_string());
            if let Some(c) = self.at(ctx.krate, &p) {
                return Lookup::Found(c);
            }
        }
        if let Some(imports) = self.imports.get(ctx.file) {
            if let Some(path) = imports.aliases.get(name) {
                return self.resolve_path(ctx, path, depth + 1);
            }
            for glob in &imports.globs {
                let mut p = glob.clone();
                p.push(name.to_string());
                if let Lookup::Found(c) = self.resolve_path(ctx, &p, depth + 1) {
                    return Lookup::Found(c);
                }
            }
        }
        if ctx.lang == Language::Rust {
            if let Some(k) = self.crate_names.get(name) {
                if let Some(c) = self.at(k, &[]) {
                    return Lookup::Found(c);
                }
            }
        }
        Lookup::Missing
    }

    fn resolve_path(&self, ctx: &Ctx<'_>, segs: &[String], depth: usize) -> Lookup {
        if depth > ALIAS_DEPTH || segs.is_empty() {
            return Lookup::Missing;
        }
        match ctx.lang {
            Language::Rust => self.resolve_rust(ctx, segs, depth),
            Language::Python => self.resolve_python(ctx, segs, depth),
            Language::TypeScript | Language::JavaScript => self.resolve_js(ctx, segs, depth),
        }
    }

    fn resolve_js(&self, ctx: &Ctx<'_>, segs: &[String], depth: usize) -> Lookup {
        if depth > ALIAS_DEPTH {
            return Lookup::Missing;
        }
        let first = segs[0].as_str();
        if first == JS_EXTERNAL {
            return Lookup::External;
        }
        if first == JS_MISSING {
            return Lookup::Missing;
        }
        if let Some(key) = first.strip_prefix('/') {
            return self.js_member(ctx, key, &segs[1..], depth);
        }
        if segs.len() == 1 {
            return self.lookup_name(ctx, first, depth);
        }
        if let Some(path) = self
            .imports
            .get(ctx.file)
            .and_then(|i| i.aliases.get(first))
        {
            let mut p = path.clone();
            p.extend(segs[1..].iter().cloned());
            return self.resolve_js(ctx, &p, depth + 1);
        }
        for scope in &ctx.scopes {
            let mut p = scope.clone();
            p.extend(segs.iter().cloned());
            if let Lookup::Found(c) = self.absolute("js", &p) {
                return Lookup::Found(c);
            }
        }
        Lookup::Missing
    }

    /// `rest` inside the module `key`: defined there, or exported from it
    /// under a name it took from somewhere else.
    fn js_member(&self, ctx: &Ctx<'_>, key: &str, rest: &[String], depth: usize) -> Lookup {
        if depth > ALIAS_DEPTH {
            return Lookup::Missing;
        }
        let mut p = vec![format!("/{key}")];
        p.extend(rest.iter().cloned());
        if rest.is_empty() {
            return match self.at("js", &p) {
                Some(c) => Lookup::Found(c),
                None => Lookup::Missing,
            };
        }
        if let Lookup::Found(c) = self.absolute("js", &p) {
            return Lookup::Found(c);
        }
        let Some(file) = self.js_modules.get(key) else {
            return Lookup::Missing;
        };
        let Some(imports) = self.imports.get(file) else {
            return Lookup::Missing;
        };
        if let Some(target) = imports.exports.get(&rest[0]) {
            let mut t = target.clone();
            t.extend(rest[1..].iter().cloned());
            return self.resolve_js(ctx, &t, depth + 1);
        }
        if rest[0] != "default" {
            for glob in &imports.export_globs {
                let mut t = glob.clone();
                t.extend(rest.iter().cloned());
                if let Lookup::Found(c) = self.resolve_js(ctx, &t, depth + 1) {
                    return Lookup::Found(c);
                }
            }
        }
        Lookup::Missing
    }

    fn resolve_rust(&self, ctx: &Ctx<'_>, segs: &[String], depth: usize) -> Lookup {
        let first = segs[0].as_str();
        let rest = &segs[1..];
        match first {
            "crate" => return self.absolute(ctx.krate, rest),
            "self" => {
                let mut p = ctx.module_scope();
                p.extend(rest.iter().cloned());
                return self.absolute(ctx.krate, &p);
            }
            "super" => {
                let mut p = ctx.module_scope();
                let mut i = 0;
                while segs.get(i).map(String::as_str) == Some("super") {
                    p.pop();
                    i += 1;
                }
                p.extend(segs[i..].iter().cloned());
                return self.absolute(ctx.krate, &p);
            }
            "Self" => {
                let Some(c) = ctx.container else {
                    return Lookup::Missing;
                };
                return match rest {
                    [name] => self
                        .methods
                        .get(&(ctx.krate.to_string(), c.to_string(), name.clone()))
                        .map(|m| Lookup::Found(m.clone()))
                        .unwrap_or(Lookup::Missing),
                    _ => Lookup::Missing,
                };
            }
            _ => {}
        }
        if rest.is_empty() {
            return self.lookup_name(ctx, first, depth);
        }
        if let Some(path) = self
            .imports
            .get(ctx.file)
            .and_then(|i| i.aliases.get(first))
        {
            let mut p = path.clone();
            p.extend(rest.iter().cloned());
            return self.resolve_path(ctx, &p, depth + 1);
        }
        for scope in &ctx.scopes {
            let mut head = scope.clone();
            head.push(first.to_string());
            if self.paths.contains_key(&(ctx.krate.to_string(), head)) {
                let mut p = scope.clone();
                p.extend(segs.iter().cloned());
                return self.absolute(ctx.krate, &p);
            }
        }
        if let Some(k) = self.crate_names.get(first) {
            return self.absolute(k, rest);
        }
        Lookup::External
    }

    fn resolve_python(&self, ctx: &Ctx<'_>, segs: &[String], depth: usize) -> Lookup {
        if segs.len() == 1 {
            return match self.lookup_name(ctx, &segs[0], depth) {
                Lookup::Missing => match self.at("py", segs) {
                    Some(c) => Lookup::Found(c),
                    None if self.top_packages.contains(&segs[0]) => Lookup::Missing,
                    None => Lookup::External,
                },
                other => other,
            };
        }
        if let Some(c) = self.at("py", segs) {
            return Lookup::Found(c);
        }
        if let Some(path) = self
            .imports
            .get(ctx.file)
            .and_then(|i| i.aliases.get(&segs[0]))
        {
            let mut p = path.clone();
            p.extend(segs[1..].iter().cloned());
            return self.resolve_path(ctx, &p, depth + 1);
        }
        for scope in &ctx.scopes {
            let mut p = scope.clone();
            p.extend(segs.iter().cloned());
            if let Lookup::Found(c) = self.absolute("py", &p) {
                return Lookup::Found(c);
            }
        }
        if self.top_packages.contains(&segs[0]) {
            Lookup::Missing
        } else {
            Lookup::External
        }
    }

    fn edge(&self, ctx: &Ctx<'_>, kind: RawEdgeKind, target: &str, written: &str) -> Resolved {
        match kind {
            RawEdgeKind::Macro => vec![(None, Some(Reason::Macro))],
            RawEdgeKind::Import if ctx.lang.is_js() => self.js_import(ctx, target),
            RawEdgeKind::Import => self.import(ctx, target, written),
            RawEdgeKind::Call => self.call(ctx, target, written),
            RawEdgeKind::MethodCall => self.method_call(ctx, target, written),
        }
    }

    fn found(&self, cands: Vec<usize>) -> Resolved {
        if cands.len() == 1 {
            vec![(Some(cands[0]), None)]
        } else {
            unresolved(cands, Reason::NameOnly)
        }
    }

    fn call(&self, ctx: &Ctx<'_>, target: &str, written: &str) -> Resolved {
        if target.is_empty() {
            return vec![(None, Some(Reason::Dynamic))];
        }
        let segs = match ctx.lang {
            Language::Rust => split_path(&strip_generics(written), Language::Rust),
            Language::Python => split_path(written, Language::Python),
            Language::TypeScript | Language::JavaScript => {
                split_path(&js_written(written), ctx.lang)
            }
        };
        if segs.len() == 1 && ctx.param_type(&segs[0]).is_some() {
            return vec![(None, Some(Reason::Dynamic))];
        }
        match self.resolve_path(ctx, &segs, 0) {
            Lookup::Found(c) => self.found(c),
            Lookup::External => vec![(None, Some(Reason::External))],
            Lookup::Missing => {
                let cands = self
                    .callables
                    .get(&(ctx.lang.family(), target.to_string()))
                    .cloned()
                    .unwrap_or_default();
                if cands.is_empty() {
                    vec![(None, Some(Reason::External))]
                } else {
                    unresolved(cands, Reason::NameOnly)
                }
            }
        }
    }

    /// A method whose receiver's type is not known here.
    fn unknown_receiver(&self, lang: Language, target: &str) -> Resolved {
        let cands = self
            .method_names
            .get(&(lang.family(), target.to_string()))
            .cloned()
            .unwrap_or_default();
        if lang == Language::Rust && self.trait_methods.contains(target) {
            unresolved(cands, Reason::TraitObject)
        } else if cands.is_empty() {
            vec![(None, Some(Reason::External))]
        } else {
            unresolved(cands, Reason::NameOnly)
        }
    }

    fn on_type(&self, ctx: &Ctx<'_>, types: Vec<usize>, target: &str) -> Resolved {
        // A TypeScript interface: whatever implements it answers the call.
        if ctx.lang.is_js()
            && types
                .iter()
                .all(|&t| self.syms[t].kind == SymbolKind::Trait)
            && !types.is_empty()
        {
            let cands = self
                .method_names
                .get(&(ctx.lang.family(), target.to_string()))
                .cloned()
                .unwrap_or_default();
            return unresolved(cands, Reason::TraitObject);
        }
        for t in types {
            let t = &self.syms[t];
            if matches!(
                t.kind,
                SymbolKind::Struct | SymbolKind::Enum | SymbolKind::Class
            ) {
                if let Some(m) = self.member(t, target) {
                    return self.found(m);
                }
            }
        }
        self.unknown_receiver(ctx.lang, target)
    }

    fn method_call(&self, ctx: &Ctx<'_>, target: &str, written: &str) -> Resolved {
        if ctx.lang.is_js() {
            return self.js_method_call(ctx, target, &js_written(written));
        }
        let receiver = written
            .rsplit_once('.')
            .map(|(r, _)| r.trim())
            .unwrap_or("");
        if receiver == "self" || (ctx.lang == Language::Python && receiver == "cls") {
            let Some(c) = ctx.container else {
                return self.unknown_receiver(ctx.lang, target);
            };
            if ctx.lang == Language::Rust
                && self
                    .traits
                    .contains(&(ctx.krate.to_string(), c.to_string()))
            {
                return self.unknown_receiver(ctx.lang, target);
            }
            let scope = match ctx.lang {
                Language::Rust => ctx.krate.to_string(),
                _ => ctx.file.to_string(),
            };
            return match self
                .methods
                .get(&(scope, c.to_string(), target.to_string()))
            {
                Some(m) => self.found(m.clone()),
                None => self.unknown_receiver(ctx.lang, target),
            };
        }
        if let Some(ty) = ctx.param_type(receiver) {
            let Some(ty) = ty else {
                return self.unknown_receiver(ctx.lang, target);
            };
            if is_trait_object(ty) {
                let cands = self
                    .method_names
                    .get(&(ctx.lang, target.to_string()))
                    .cloned()
                    .unwrap_or_default();
                return unresolved(cands, Reason::TraitObject);
            }
            return self.typed(ctx, &type_head(ty), target);
        }
        match ctx.lang {
            Language::Rust => {
                // `T { .. }.m()`: a struct literal says its own type.
                if receiver.ends_with('}') {
                    if let Some((head, _)) = receiver.split_once('{') {
                        let head = head.trim();
                        if is_path(head) {
                            return self.typed(ctx, head, target);
                        }
                    }
                }
                self.unknown_receiver(ctx.lang, target)
            }
            _ => {
                // `C(...).m()`: calling a class makes an instance of it.
                if receiver.ends_with(')') {
                    if let Some((head, _)) = receiver.split_once('(') {
                        if is_path(head.trim()) {
                            return self.typed(ctx, head.trim(), target);
                        }
                    }
                    return self.unknown_receiver(ctx.lang, target);
                }
                if !is_path(receiver) {
                    return self.unknown_receiver(ctx.lang, target);
                }
                let mut segs = split_path(receiver, Language::Python);
                segs.push(target.to_string());
                match self.resolve_path(ctx, &segs, 0) {
                    Lookup::Found(c) => self.found(c),
                    Lookup::External
                        if self
                            .imports
                            .get(ctx.file)
                            .is_some_and(|i| i.aliases.contains_key(&segs[0])) =>
                    {
                        vec![(None, Some(Reason::External))]
                    }
                    _ => self.unknown_receiver(ctx.lang, target),
                }
            }
        }
    }

    fn js_method_call(&self, ctx: &Ctx<'_>, target: &str, written: &str) -> Resolved {
        let receiver = written
            .rsplit_once('.')
            .map(|(r, _)| r.trim())
            .unwrap_or("");
        if receiver == "this" {
            return match ctx.container.and_then(|c| {
                self.methods
                    .get(&(ctx.file.to_string(), c.to_string(), target.to_string()))
            }) {
                Some(m) => self.found(m.clone()),
                None => self.unknown_receiver(ctx.lang, target),
            };
        }
        if let Some(ty) = ctx.param_type(receiver) {
            return match ty.and_then(js_type_head) {
                Some(head) => self.typed(ctx, &head, target),
                None => self.unknown_receiver(ctx.lang, target),
            };
        }
        // `new C(...).m()`: constructing a class says the value's type.
        if let Some(rest) = receiver.strip_prefix("new ") {
            if receiver.ends_with(')') {
                if let Some((head, _)) = rest.split_once('(') {
                    if is_path(head.trim()) {
                        return self.typed(ctx, head.trim(), target);
                    }
                }
            }
            return self.unknown_receiver(ctx.lang, target);
        }
        if !is_path(receiver) {
            return self.unknown_receiver(ctx.lang, target);
        }
        let mut segs = split_path(receiver, ctx.lang);
        segs.push(target.to_string());
        match self.resolve_path(ctx, &segs, 0) {
            Lookup::Found(c) => self.found(c),
            Lookup::External => vec![(None, Some(Reason::External))],
            Lookup::Missing => self.unknown_receiver(ctx.lang, target),
        }
    }

    /// A TypeScript or JavaScript import statement, pointed at the file it
    /// names. An export that names no module makes no row.
    fn js_import(&self, ctx: &Ctx<'_>, target: &str) -> Resolved {
        let (spec, _) = decode_js_import(target);
        if spec.is_empty() {
            return Vec::new();
        }
        let module = self.js_module(ctx.file, &spec);
        match module[0].as_str() {
            JS_EXTERNAL => vec![(None, Some(Reason::External))],
            JS_MISSING => vec![(None, Some(Reason::NameOnly))],
            _ => match self.at("js", &module) {
                Some(c) => self.found(c),
                None => vec![(None, Some(Reason::NameOnly))],
            },
        }
    }

    /// A method on a value whose type the source names as `ty`.
    fn typed(&self, ctx: &Ctx<'_>, ty: &str, target: &str) -> Resolved {
        if ty == "Self" {
            if let Some(c) = ctx.container {
                if let Some(m) =
                    self.methods
                        .get(&(ctx.krate.to_string(), c.to_string(), target.to_string()))
                {
                    return self.found(m.clone());
                }
            }
            return self.unknown_receiver(ctx.lang, target);
        }
        match self.resolve_path(ctx, &split_path(ty, ctx.lang), 0) {
            Lookup::Found(types) => self.on_type(ctx, types, target),
            _ => self.unknown_receiver(ctx.lang, target),
        }
    }

    fn import(&self, ctx: &Ctx<'_>, target: &str, written: &str) -> Resolved {
        let mut out = Vec::new();
        let mut any_external = false;
        let paths: Vec<Vec<String>> = match ctx.lang {
            Language::Rust => use_tree(written).into_iter().map(|(_, p, _)| p).collect(),
            Language::TypeScript | Language::JavaScript => return self.js_import(ctx, target),
            Language::Python => {
                let f = &self.files[ctx.file];
                let is_init = ctx.file.ends_with("__init__.py");
                vec![python_module(target, &f.modpath, is_init)]
            }
        };
        for path in paths {
            let mut hit = false;
            for k in (1..=path.len()).rev() {
                match self.resolve_path(ctx, &path[..k], 0) {
                    Lookup::Found(c) => {
                        let modules: Vec<usize> = c
                            .into_iter()
                            .filter(|&i| self.syms[i].kind == SymbolKind::Module)
                            .collect();
                        if !modules.is_empty() {
                            out.extend(self.found(modules));
                            hit = true;
                            break;
                        }
                    }
                    Lookup::External => {
                        any_external = true;
                        break;
                    }
                    Lookup::Missing => {}
                }
            }
            if !hit && path.is_empty() {
                any_external = true;
            }
        }
        if out.is_empty() {
            let reason = if any_external {
                Reason::External
            } else {
                Reason::NameOnly
            };
            out.push((None, Some(reason)));
        }
        out
    }
}

fn unresolved(cands: Vec<usize>, reason: Reason) -> Resolved {
    if cands.is_empty() || cands.len() > CANDIDATE_CAP {
        vec![(None, Some(reason))]
    } else {
        cands.into_iter().map(|c| (Some(c), Some(reason))).collect()
    }
}

fn parent(path: &str) -> &str {
    path.rsplit_once('/').map(|(d, _)| d).unwrap_or("")
}

/// Which crate a Rust file belongs to and its module path in it. A file
/// under a crate's `src/` (but not `src/bin/`) is in that crate's tree;
/// anything else, a test or an example, is a crate root of its own. With no
/// `Cargo.toml` covering it, the directory above the nearest `src/` is
/// taken as the crate.
fn rust_file(path: &str, manifests: &[Manifest<'_>]) -> FileCtx {
    let dir = manifests
        .iter()
        .filter(|m| m.dir.is_empty() || path.starts_with(&format!("{}/", m.dir)))
        .max_by_key(|m| m.dir.len())
        .map(|m| m.dir.to_string())
        .or_else(|| {
            if path.starts_with("src/") {
                Some(String::new())
            } else {
                path.find("/src/").map(|i| path[..i].to_string())
            }
        });
    if let Some(dir) = dir {
        let within = if dir.is_empty() {
            path
        } else {
            &path[dir.len() + 1..]
        };
        if let Some(src) = within.strip_prefix("src/") {
            if !src.starts_with("bin/") {
                return FileCtx {
                    krate: format!("rs:{dir}"),
                    modpath: module_segments(src),
                };
            }
        }
    }
    FileCtx {
        krate: format!("rs:{path}"),
        modpath: Vec::new(),
    }
}

fn module_segments(src: &str) -> Vec<String> {
    let stem = src.strip_suffix(".rs").unwrap_or(src);
    let mut segs: Vec<String> = stem.split('/').map(str::to_string).collect();
    if segs.last().map(String::as_str) == Some("mod") {
        segs.pop();
    }
    if segs.len() == 1 && (segs[0] == "lib" || segs[0] == "main") {
        segs.clear();
    }
    segs
}

/// A Python file's dotted module path: the packages above it, each a
/// directory with an `__init__.py`, then its own name.
fn python_file(path: &str, init_dirs: &HashSet<String>) -> FileCtx {
    let mut segs = Vec::new();
    let file = path.rsplit('/').next().unwrap_or(path);
    let stem = file.strip_suffix(".py").unwrap_or(file);
    if stem != "__init__" {
        segs.push(stem.to_string());
    }
    let mut dir = parent(path);
    while !dir.is_empty() && init_dirs.contains(dir) {
        segs.push(dir.rsplit('/').next().unwrap_or(dir).to_string());
        dir = parent(dir);
    }
    segs.reverse();
    FileCtx {
        krate: "py".to_string(),
        modpath: segs,
    }
}

/// A module named in a Python import, made absolute. Leading dots count up
/// from the importing file's package.
fn python_module(module: &str, modpath: &[String], is_init: bool) -> Vec<String> {
    let dots = module.chars().take_while(|&c| c == '.').count();
    let rest = &module[dots..];
    let mut out: Vec<String> = if dots == 0 {
        Vec::new()
    } else {
        let mut base = modpath.to_vec();
        if !is_init {
            base.pop();
        }
        for _ in 1..dots {
            base.pop();
        }
        base
    };
    out.extend(
        rest.split('.')
            .filter(|s| !s.is_empty())
            .map(str::to_string),
    );
    out
}

/// The names one Python import statement binds, read from its text.
fn python_import(stmt: &str, modpath: &[String], is_init: bool, into: &mut Imports) {
    let stmt = stmt.trim();
    if let Some(rest) = stmt.strip_prefix("from ") {
        let Some((module, names)) = rest.split_once(" import ") else {
            return;
        };
        let base = python_module(module.trim(), modpath, is_init);
        let names = names.trim().trim_start_matches('(').trim_end_matches(')');
        for item in names.split(',') {
            let item = item.trim();
            if item.is_empty() {
                continue;
            }
            if item == "*" {
                into.globs.push(base.clone());
                continue;
            }
            let (name, alias) = match item.split_once(" as ") {
                Some((n, a)) => (n.trim(), a.trim()),
                None => (item, item),
            };
            let mut p = base.clone();
            p.push(name.to_string());
            into.aliases.insert(alias.to_string(), p);
        }
    } else if let Some(rest) = stmt.strip_prefix("import ") {
        for item in rest.split(',') {
            let item = item.trim();
            match item.split_once(" as ") {
                Some((n, a)) => {
                    into.aliases
                        .insert(a.trim().to_string(), split_path(n.trim(), Language::Python));
                }
                None => {
                    if let Some(first) = item.split('.').next().filter(|s| !s.is_empty()) {
                        into.aliases
                            .insert(first.to_string(), vec![first.to_string()]);
                    }
                }
            }
        }
    }
}

/// A Rust `use` tree as written, flattened to (name bound, path, is glob).
pub(crate) fn use_tree(s: &str) -> Vec<(Option<String>, Vec<String>, bool)> {
    let mut out = Vec::new();
    use_tree_into(&[], s, &mut out);
    out
}

fn use_tree_into(prefix: &[String], s: &str, out: &mut Vec<(Option<String>, Vec<String>, bool)>) {
    let s = s.trim();
    if s.is_empty() {
        return;
    }
    if let Some(open) = s.find('{') {
        if s.ends_with('}') {
            let head = s[..open].trim().trim_end_matches("::");
            let mut p = prefix.to_vec();
            p.extend(split_path(head, Language::Rust));
            for item in split_top(&s[open + 1..s.len() - 1], ',') {
                use_tree_into(&p, item, out);
            }
            return;
        }
    }
    if s == "*" {
        out.push((None, prefix.to_vec(), true));
        return;
    }
    if let Some(head) = s.strip_suffix("::*") {
        let mut p = prefix.to_vec();
        p.extend(split_path(head, Language::Rust));
        out.push((None, p, true));
        return;
    }
    let (path, alias) = match s.split_once(" as ") {
        Some((p, a)) => (p.trim(), Some(a.trim().to_string())),
        None => (s, None),
    };
    let mut p = prefix.to_vec();
    p.extend(split_path(path, Language::Rust));
    if p.last().map(String::as_str) == Some("self") {
        p.pop();
    }
    let alias = alias.or_else(|| p.last().cloned());
    out.push((alias, p, false));
}

fn split_top(s: &str, sep: char) -> Vec<&str> {
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut start = 0;
    for (i, c) in s.char_indices() {
        match c {
            '{' | '(' | '[' | '<' => depth += 1,
            '}' | ')' | ']' | '>' => depth -= 1,
            c if c == sep && depth == 0 => {
                out.push(&s[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    out.push(&s[start..]);
    out
}

fn split_path(s: &str, lang: Language) -> Vec<String> {
    let sep = match lang {
        Language::Rust => "::",
        _ => ".",
    };
    s.split(sep)
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(str::to_string)
        .collect()
}

/// `Vec::<u8>::new` names `Vec::new`.
fn strip_generics(s: &str) -> String {
    let mut out = String::new();
    let mut depth = 0;
    for c in s.chars() {
        match c {
            '<' => depth += 1,
            '>' if depth > 0 => depth -= 1,
            _ if depth == 0 => out.push(c),
            _ => {}
        }
    }
    out.replace("::::", "::")
}

/// Which file of a TypeScript or JavaScript module key a file is: its path
/// without the extension.
fn js_key(path: &str) -> String {
    for ext in JS_EXTENSIONS {
        if let Some(stem) = path.strip_suffix(ext) {
            return stem.to_string();
        }
    }
    path.to_string()
}

fn js_extension_rank(path: &str) -> usize {
    JS_EXTENSIONS
        .iter()
        .position(|e| path.ends_with(e))
        .unwrap_or(JS_EXTENSIONS.len())
}

fn js_file(path: &str) -> FileCtx {
    FileCtx {
        krate: "js".to_string(),
        modpath: vec![format!("/{}", js_key(path))],
    }
}

/// `dir` joined with a relative specifier, `.` and `..` folded. `None`
/// when it climbs above the root.
fn normalize_join(dir: &str, spec: &str) -> Option<String> {
    let mut parts: Vec<&str> = dir.split('/').filter(|p| !p.is_empty()).collect();
    for seg in spec.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            s => parts.push(s),
        }
    }
    Some(parts.join("/"))
}

/// A call as written, with optional chaining and type arguments read as a
/// plain path: `a?.b<T>` is `a.b`.
fn js_written(s: &str) -> String {
    let mut out = String::new();
    let mut depth = 0;
    for c in s.replace("?.", ".").chars() {
        match c {
            '<' => depth += 1,
            '>' if depth > 0 => depth -= 1,
            _ if depth == 0 => out.push(c),
            _ => {}
        }
    }
    out
}

/// The class or interface a TypeScript parameter type names, or `None` for
/// a type that is not one named thing: a union, an array, an object type.
fn js_type_head(ty: &str) -> Option<String> {
    let t = ty.trim();
    let end = t.find('<').unwrap_or(t.len());
    let head = t[..end].trim();
    (is_path(head)
        && head
            .chars()
            .next()
            .is_some_and(|c| c.is_alphabetic() || c == '_'))
    .then(|| head.to_string())
}

fn is_path(s: &str) -> bool {
    !s.is_empty()
        && s.chars()
            .all(|c| c.is_alphanumeric() || c == '_' || c == ':' || c == '.')
}

/// Whether a parameter's type is itself a trait object or an opaque
/// `impl Trait`, through references and the common owning pointers. A slice
/// or `Vec` of them is not: its own methods are known.
fn is_trait_object(ty: &str) -> bool {
    let mut t = ty.trim();
    loop {
        let before = t;
        t = t.trim_start_matches('&').trim();
        t = t.strip_prefix("mut ").unwrap_or(t).trim();
        if t.starts_with('\'') {
            t = t.split_once(' ').map(|(_, r)| r).unwrap_or("").trim();
        }
        for wrapper in ["Box<", "Rc<", "Arc<"] {
            if let Some(inner) = t.strip_prefix(wrapper) {
                t = inner.strip_suffix('>').unwrap_or(inner).trim();
            }
        }
        if t == before {
            break;
        }
    }
    t.starts_with("dyn ") || t.starts_with("impl ")
}

/// The named type in a parameter's type: `&mut a::Foo<T>` is `a::Foo`.
fn type_head(ty: &str) -> String {
    let ty = ty.trim().trim_start_matches('&').trim();
    let ty = ty.strip_prefix("mut ").unwrap_or(ty).trim();
    let end = ty.find('<').unwrap_or(ty.len());
    ty[..end].trim().to_string()
}

/// Parameter names and their written types, read from a signature.
fn params_of(signature: &str, lang: Language) -> Vec<(String, Option<String>)> {
    let mut depth = 0i32;
    let mut open = None;
    for (i, c) in signature.char_indices() {
        match c {
            '<' => depth += 1,
            '>' => depth -= 1,
            '(' if depth == 0 => {
                open = Some(i);
                break;
            }
            _ => {}
        }
    }
    let Some(open) = open else {
        return Vec::new();
    };
    let mut level = 0i32;
    let mut close = signature.len();
    for (i, c) in signature[open..].char_indices() {
        match c {
            '(' => level += 1,
            ')' => {
                level -= 1;
                if level == 0 {
                    close = open + i;
                    break;
                }
            }
            _ => {}
        }
    }
    let inner = &signature[open + 1..close.max(open + 1)];
    let mut out = Vec::new();
    for p in split_top(inner, ',') {
        let p = p.trim();
        if p.is_empty() {
            continue;
        }
        let (name, ty) = match lang {
            Language::Rust => match p.split_once(':') {
                Some((n, t)) => (n, Some(t.trim().to_string())),
                None => (p, None),
            },
            Language::Python => {
                let p = p.split_once('=').map(|(n, _)| n).unwrap_or(p);
                match p.split_once(':') {
                    Some((n, t)) => (n, Some(t.trim().to_string())),
                    None => (p, None),
                }
            }
            Language::TypeScript | Language::JavaScript => {
                let p = split_top(p, '=')[0];
                let (n, t) = match split_top(p, ':').as_slice() {
                    [n, t, ..] => (*n, Some(t.trim().to_string())),
                    _ => (p, None),
                };
                let mut n = n.trim().trim_start_matches("...").trim_end_matches('?');
                for modifier in [
                    "public ",
                    "private ",
                    "protected ",
                    "readonly ",
                    "override ",
                ] {
                    n = n.trim_start_matches(modifier).trim();
                }
                (n, t)
            }
        };
        let name = name
            .trim()
            .trim_start_matches('*')
            .trim_start_matches('&')
            .trim();
        let name = name.strip_prefix("mut ").unwrap_or(name).trim();
        if name.is_empty() || name == "self" || name == "cls" || name.contains(char::is_whitespace)
        {
            continue;
        }
        out.push((name.to_string(), ty));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree(s: &str) -> Vec<(Option<String>, String, bool)> {
        use_tree(s)
            .into_iter()
            .map(|(a, p, g)| (a, p.join("::"), g))
            .collect()
    }

    #[test]
    fn use_trees_flatten() {
        assert_eq!(
            tree("shapes::{Circle, Shape}"),
            vec![
                (Some("Circle".into()), "shapes::Circle".into(), false),
                (Some("Shape".into()), "shapes::Shape".into(), false)
            ]
        );
        assert_eq!(
            tree("crate::a::{self, b as c, d::*}"),
            vec![
                (Some("a".into()), "crate::a".into(), false),
                (Some("c".into()), "crate::a::b".into(), false),
                (None, "crate::a::d".into(), true)
            ]
        );
        assert_eq!(tree("super::*"), vec![(None, "super".into(), true)]);
    }

    #[test]
    fn module_paths() {
        assert_eq!(module_segments("lib.rs"), Vec::<String>::new());
        assert_eq!(module_segments("a/mod.rs"), vec!["a"]);
        assert_eq!(module_segments("a/b.rs"), vec!["a", "b"]);
        let m = [Manifest {
            dir: "crates/x",
            name: "x",
        }];
        assert_eq!(rust_file("crates/x/src/a.rs", &m).krate, "rs:crates/x");
        assert_eq!(
            rust_file("crates/x/tests/t.rs", &m).krate,
            "rs:crates/x/tests/t.rs"
        );
        assert_eq!(rust_file("chain/src/lib.rs", &[]).krate, "rs:chain");
    }

    #[test]
    fn python_relative_imports() {
        let mp = vec!["pkg".to_string(), "core".to_string()];
        assert_eq!(python_module(".util", &mp, false), vec!["pkg", "util"]);
        assert_eq!(python_module("..x", &mp, false), vec!["x"]);
        assert_eq!(python_module("os.path", &mp, false), vec!["os", "path"]);
        assert_eq!(python_module(".", &["pkg".to_string()], true), vec!["pkg"]);
    }

    #[test]
    fn trait_objects_are_told_apart_from_collections_of_them() {
        assert!(is_trait_object("&dyn Shape"));
        assert!(is_trait_object("Box<dyn Shape>"));
        assert!(is_trait_object("&'a mut dyn Shape"));
        assert!(is_trait_object("impl Shape"));
        assert!(!is_trait_object("&[Box<dyn Shape>]"));
        assert!(!is_trait_object("Vec<Box<dyn Shape>>"));
        assert!(!is_trait_object("&Circle"));
    }

    #[test]
    fn params_are_read_from_signatures() {
        assert_eq!(
            params_of(
                "pub fn f<T: Fn()>(&self, mut a: &[u8], s: &dyn Shape) -> u8",
                Language::Rust
            ),
            vec![
                ("a".to_string(), Some("&[u8]".to_string())),
                ("s".to_string(), Some("&dyn Shape".to_string()))
            ]
        );
        assert_eq!(
            params_of(
                "def run(self, name, *args, k: int = 3, **kw)",
                Language::Python
            ),
            vec![
                ("name".to_string(), None),
                ("args".to_string(), None),
                ("k".to_string(), Some("int".to_string())),
                ("kw".to_string(), None)
            ]
        );
    }
}
