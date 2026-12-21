//! Symbols and raw edges out of one parsed file.
//!
//! This is a syntax walk and nothing more. A call is recorded by the name it
//! is written with; whether that name means the function it appears to is
//! the resolver's question (#361), never this module's.

use crate::{RawEdgeKind, SymbolKind};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use tree_sitter::{Node, Parser};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Language {
    Rust,
    Python,
    /// `.ts`, `.tsx`, `.mts` and `.cts`. A `.tsx` file is read with the TSX
    /// grammar and is otherwise the same language.
    TypeScript,
    /// `.js`, `.jsx`, `.mjs` and `.cjs`.
    JavaScript,
}

impl Language {
    pub fn as_str(self) -> &'static str {
        match self {
            Language::Rust => "rust",
            Language::Python => "python",
            Language::TypeScript => "typescript",
            Language::JavaScript => "javascript",
        }
    }

    pub fn parse(s: &str) -> Language {
        match s {
            "python" => Language::Python,
            "typescript" => Language::TypeScript,
            "javascript" => Language::JavaScript,
            _ => Language::Rust,
        }
    }

    /// TypeScript and JavaScript import each other freely, so the resolver
    /// treats them as one family.
    pub(crate) fn is_js(self) -> bool {
        matches!(self, Language::TypeScript | Language::JavaScript)
    }

    /// The key a name is filed under for lookups across files.
    pub(crate) fn family(self) -> Language {
        if self.is_js() {
            Language::JavaScript
        } else {
            self
        }
    }

    pub fn from_extension(ext: &str) -> Option<Language> {
        match ext {
            "rs" => Some(Language::Rust),
            "py" => Some(Language::Python),
            "ts" | "tsx" | "mts" | "cts" => Some(Language::TypeScript),
            "js" | "jsx" | "mjs" | "cjs" => Some(Language::JavaScript),
            _ => None,
        }
    }

    fn separator(self) -> &'static str {
        match self {
            Language::Rust => "::",
            Language::Python | Language::TypeScript | Language::JavaScript => ".",
        }
    }
}

const SIGNATURE_CAP: usize = 300;
const WRITTEN_CAP: usize = 200;

pub struct Symbol {
    pub id: String,
    pub kind: SymbolKind,
    pub name: String,
    pub qualified_name: String,
    pub container: Option<String>,
    pub signature: String,
    pub start_line: u32,
    pub end_line: u32,
    pub content_hash: String,
}

pub struct Edge {
    pub from: String,
    pub kind: RawEdgeKind,
    pub target: String,
    pub written: String,
    pub line: u32,
    pub column: u32,
}

pub struct Extracted {
    pub symbols: Vec<Symbol>,
    pub edges: Vec<Edge>,
    /// Where the first syntax error is, when there is one.
    pub parse_error: Option<String>,
}

/// A symbol id: the first 32 hex characters of a sha256 over where the
/// symbol is and what it is called. The ordinal separates two symbols with
/// the same kind and qualified name in one file, such as two `impl` blocks.
pub fn symbol_id(
    root: &str,
    path: &str,
    kind: SymbolKind,
    qualified: &str,
    ordinal: u32,
) -> String {
    let mut h = Sha256::new();
    for part in [root, path, kind.as_str(), qualified, &ordinal.to_string()] {
        h.update(part.as_bytes());
        h.update([0u8]);
    }
    format!("{:x}", h.finalize())[..32].to_string()
}

pub fn extract(root: &str, path: &str, language: Language, source: &str) -> Extracted {
    let mut parser = Parser::new();
    let grammar: tree_sitter::Language = match language {
        Language::Rust => tree_sitter_rust::LANGUAGE.into(),
        Language::Python => tree_sitter_python::LANGUAGE.into(),
        Language::TypeScript if path.ends_with(".tsx") => {
            tree_sitter_typescript::LANGUAGE_TSX.into()
        }
        Language::TypeScript => tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
        Language::JavaScript => tree_sitter_javascript::LANGUAGE.into(),
    };
    parser
        .set_language(&grammar)
        .expect("a compiled-in grammar matches the tree-sitter version");
    let tree = parser
        .parse(source, None)
        .expect("parsing without a timeout or cancellation returns a tree");
    let top = tree.root_node();

    let mut w = Walker {
        root,
        path,
        language,
        src: source.as_bytes(),
        symbols: Vec::new(),
        edges: Vec::new(),
        ordinals: HashMap::new(),
    };
    let stem = path
        .rsplit('/')
        .next()
        .unwrap_or(path)
        .rsplit_once('.')
        .map(|(s, _)| s)
        .unwrap_or(path)
        .to_string();
    let module = w.push(
        SymbolKind::Module,
        &stem,
        stem.clone(),
        None,
        String::new(),
        top,
    );
    let scope = Scope {
        prefix: Vec::new(),
        container: None,
        member_of: None,
        from: module,
    };
    w.children(top, &scope);

    let parse_error = top.has_error().then(|| {
        let line = first_error(top)
            .map(|n| n.start_position().row + 1)
            .unwrap_or(1);
        format!("syntax error near line {line}; symbols after it may be missing")
    });
    Extracted {
        symbols: w.symbols,
        edges: w.edges,
        parse_error,
    }
}

fn first_error(node: Node<'_>) -> Option<Node<'_>> {
    if node.is_error() || node.is_missing() {
        return Some(node);
    }
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        if child.has_error() {
            if let Some(n) = first_error(child) {
                return Some(n);
            }
        }
    }
    None
}

#[derive(Clone)]
struct Scope {
    /// Names the qualified name is built from.
    prefix: Vec<String>,
    /// The enclosing type, trait, impl or class.
    container: Option<String>,
    /// Set inside an impl, trait or class body, where a function is a method.
    member_of: Option<String>,
    /// The symbol an edge found here leaves from.
    from: String,
}

struct Walker<'a> {
    root: &'a str,
    path: &'a str,
    language: Language,
    src: &'a [u8],
    symbols: Vec<Symbol>,
    edges: Vec<Edge>,
    ordinals: HashMap<(SymbolKind, String), u32>,
}

impl<'a> Walker<'a> {
    fn text(&self, node: Node<'_>) -> &'a str {
        node.utf8_text(self.src).unwrap_or("")
    }

    fn field_text(&self, node: Node<'_>, field: &str) -> Option<&'a str> {
        node.child_by_field_name(field).map(|n| self.text(n))
    }

    fn qualify(&self, scope: &Scope, name: &str) -> String {
        let mut parts = scope.prefix.clone();
        parts.push(name.to_string());
        parts.join(self.language.separator())
    }

    fn push(
        &mut self,
        kind: SymbolKind,
        name: &str,
        qualified_name: String,
        container: Option<String>,
        signature: String,
        node: Node<'_>,
    ) -> String {
        let n = self
            .ordinals
            .entry((kind, qualified_name.clone()))
            .or_insert(0);
        let ordinal = *n;
        *n += 1;
        let id = symbol_id(self.root, self.path, kind, &qualified_name, ordinal);
        let span = &self.src[node.start_byte()..node.end_byte()];
        let end = node.end_position();
        // A node ending at column 0 ends on the line before.
        let end_line = if end.column == 0 && end.row > node.start_position().row {
            end.row
        } else {
            end.row + 1
        };
        self.symbols.push(Symbol {
            id: id.clone(),
            kind,
            name: name.to_string(),
            qualified_name,
            container,
            signature,
            start_line: node.start_position().row as u32 + 1,
            end_line: end_line as u32,
            content_hash: format!("{:x}", Sha256::digest(span)),
        });
        id
    }

    /// The text of a definition up to its body, on one line.
    fn signature(&self, node: Node<'_>) -> String {
        let end = node
            .child_by_field_name("body")
            .map(|b| b.start_byte())
            .unwrap_or(node.end_byte());
        let raw = String::from_utf8_lossy(&self.src[node.start_byte()..end]);
        let mut s = collapse(&raw);
        while s.ends_with(';') || s.ends_with(':') || s.ends_with('{') {
            s.pop();
            s = s.trim_end().to_string();
        }
        cap(s, SIGNATURE_CAP)
    }

    fn edge(
        &mut self,
        scope: &Scope,
        kind: RawEdgeKind,
        target: &str,
        written: &str,
        at: Node<'_>,
    ) {
        let p = at.start_position();
        self.edges.push(Edge {
            from: scope.from.clone(),
            kind,
            target: target.to_string(),
            written: cap(collapse(written), WRITTEN_CAP),
            line: p.row as u32 + 1,
            column: p.column as u32 + 1,
        });
    }

    fn children(&mut self, node: Node<'_>, scope: &Scope) {
        let mut cursor = node.walk();
        let kids: Vec<Node<'_>> = node.children(&mut cursor).collect();
        for child in kids {
            match self.language {
                Language::Rust => self.rust(child, scope),
                Language::Python => self.python(child, scope),
                Language::TypeScript | Language::JavaScript => self.js(child, scope),
            }
        }
    }

    fn rust(&mut self, node: Node<'_>, scope: &Scope) {
        match node.kind() {
            "function_item" | "function_signature_item" => {
                let Some(name) = self.field_text(node, "name") else {
                    return self.children(node, scope);
                };
                let kind = if scope.member_of.is_some() {
                    SymbolKind::Method
                } else {
                    SymbolKind::Function
                };
                let q = self.qualify(scope, name);
                let sig = self.signature(node);
                let id = self.push(kind, name, q, scope.container.clone(), sig, node);
                let mut inner = scope.clone();
                inner.prefix.push(name.to_string());
                inner.member_of = None;
                inner.container = None;
                inner.from = id;
                self.children(node, &inner);
            }
            "struct_item" | "enum_item" | "union_item" => {
                if let Some(name) = self.field_text(node, "name") {
                    let kind = if node.kind() == "enum_item" {
                        SymbolKind::Enum
                    } else {
                        SymbolKind::Struct
                    };
                    let q = self.qualify(scope, name);
                    let sig = self.signature(node);
                    self.push(kind, name, q, scope.container.clone(), sig, node);
                }
                self.children(node, scope);
            }
            "trait_item" => {
                let Some(name) = self.field_text(node, "name") else {
                    return self.children(node, scope);
                };
                let q = self.qualify(scope, name);
                let sig = self.signature(node);
                self.push(
                    SymbolKind::Trait,
                    name,
                    q,
                    scope.container.clone(),
                    sig,
                    node,
                );
                let mut inner = scope.clone();
                inner.prefix.push(name.to_string());
                inner.container = Some(name.to_string());
                inner.member_of = Some(name.to_string());
                self.children(node, &inner);
            }
            "impl_item" => {
                let ty = node
                    .child_by_field_name("type")
                    .map(|t| self.type_name(t))
                    .unwrap_or_default();
                if ty.is_empty() {
                    return self.children(node, scope);
                }
                let q = self.qualify(scope, &ty);
                let sig = self.signature(node);
                self.push(SymbolKind::Impl, &ty, q, scope.container.clone(), sig, node);
                let mut inner = scope.clone();
                inner.prefix.push(ty.clone());
                inner.container = Some(ty.clone());
                inner.member_of = Some(ty);
                self.children(node, &inner);
            }
            "mod_item" => {
                let Some(name) = self.field_text(node, "name") else {
                    return self.children(node, scope);
                };
                let q = self.qualify(scope, name);
                let sig = self.signature(node);
                self.push(SymbolKind::Module, name, q, None, sig, node);
                let mut inner = scope.clone();
                inner.prefix.push(name.to_string());
                inner.container = None;
                inner.member_of = None;
                self.children(node, &inner);
            }
            "use_declaration" => {
                if let Some(arg) = node.child_by_field_name("argument") {
                    let written = collapse(self.text(arg));
                    let q = written.clone();
                    self.push(
                        SymbolKind::Import,
                        &written,
                        q,
                        None,
                        self.signature(node),
                        node,
                    );
                    self.edge(scope, RawEdgeKind::Import, &written, &written, node);
                }
            }
            "call_expression" => {
                if let Some(f) = node.child_by_field_name("function") {
                    let f = unwrap_generic(f);
                    let (kind, target) = match f.kind() {
                        "identifier" => (RawEdgeKind::Call, self.text(f).to_string()),
                        "scoped_identifier" => (
                            RawEdgeKind::Call,
                            self.field_text(f, "name").unwrap_or("").to_string(),
                        ),
                        "field_expression" => (
                            RawEdgeKind::MethodCall,
                            self.field_text(f, "field").unwrap_or("").to_string(),
                        ),
                        _ => (RawEdgeKind::Call, String::new()),
                    };
                    let written = self.text(f);
                    self.edge(scope, kind, &target, written, node);
                }
                self.children(node, scope);
            }
            "macro_invocation" => {
                if let Some(m) = node.child_by_field_name("macro") {
                    let target = match m.kind() {
                        "scoped_identifier" => self.field_text(m, "name").unwrap_or(""),
                        _ => self.text(m),
                    };
                    let written = self.text(m);
                    self.edge(scope, RawEdgeKind::Macro, target, written, node);
                }
                self.children(node, scope);
            }
            _ => self.children(node, scope),
        }
    }

    /// `Foo`, `Foo<T>` and `a::Foo<T>` all name `Foo`.
    fn type_name(&self, node: Node<'_>) -> String {
        match node.kind() {
            "generic_type" => node
                .child_by_field_name("type")
                .map(|t| self.type_name(t))
                .unwrap_or_default(),
            "scoped_type_identifier" => self.field_text(node, "name").unwrap_or("").to_string(),
            _ => collapse(self.text(node)),
        }
    }

    fn python(&mut self, node: Node<'_>, scope: &Scope) {
        match node.kind() {
            "function_definition" => {
                let Some(name) = self.field_text(node, "name") else {
                    return self.children(node, scope);
                };
                let kind = if scope.member_of.is_some() {
                    SymbolKind::Method
                } else {
                    SymbolKind::Function
                };
                let q = self.qualify(scope, name);
                let sig = self.signature(node);
                let id = self.push(kind, name, q, scope.container.clone(), sig, node);
                let mut inner = scope.clone();
                inner.prefix.push(name.to_string());
                inner.member_of = None;
                inner.container = None;
                inner.from = id;
                self.children(node, &inner);
            }
            "class_definition" => {
                let Some(name) = self.field_text(node, "name") else {
                    return self.children(node, scope);
                };
                let q = self.qualify(scope, name);
                let sig = self.signature(node);
                self.push(
                    SymbolKind::Class,
                    name,
                    q,
                    scope.container.clone(),
                    sig,
                    node,
                );
                let mut inner = scope.clone();
                inner.prefix.push(name.to_string());
                inner.container = Some(name.to_string());
                inner.member_of = Some(name.to_string());
                self.children(node, &inner);
            }
            "import_statement" => {
                let mut cursor = node.walk();
                let names: Vec<Node<'_>> =
                    node.children_by_field_name("name", &mut cursor).collect();
                for n in names {
                    let module = if n.kind() == "aliased_import" {
                        self.field_text(n, "name").unwrap_or("")
                    } else {
                        self.text(n)
                    };
                    self.python_import(scope, module, node);
                }
            }
            "import_from_statement" => {
                if let Some(module) = self.field_text(node, "module_name") {
                    self.python_import(scope, module, node);
                }
            }
            "call" => {
                if let Some(f) = node.child_by_field_name("function") {
                    let (kind, target) = match f.kind() {
                        "identifier" => (RawEdgeKind::Call, self.text(f).to_string()),
                        "attribute" => (
                            RawEdgeKind::MethodCall,
                            self.field_text(f, "attribute").unwrap_or("").to_string(),
                        ),
                        _ => (RawEdgeKind::Call, String::new()),
                    };
                    let written = self.text(f);
                    self.edge(scope, kind, &target, written, node);
                }
                self.children(node, scope);
            }
            _ => self.children(node, scope),
        }
    }

    fn python_import(&mut self, scope: &Scope, module: &str, node: Node<'_>) {
        let module = collapse(module);
        if module.is_empty() {
            return;
        }
        let sig = self.signature(node);
        self.push(SymbolKind::Import, &module, module.clone(), None, sig, node);
        self.edge(scope, RawEdgeKind::Import, &module, &module, node);
    }
}

fn unwrap_generic(node: Node<'_>) -> Node<'_> {
    if node.kind() == "generic_function" {
        if let Some(f) = node.child_by_field_name("function") {
            return f;
        }
    }
    node
}

fn collapse(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn cap(mut s: String, max: usize) -> String {
    if s.len() > max {
        let mut end = max;
        while !s.is_char_boundary(end) {
            end -= 1;
        }
        s.truncate(end);
        s.push('…');
    }
    s
}

/// One name a TypeScript or JavaScript import or export statement binds.
///
/// The walk reads these from the syntax tree and the resolver needs them
/// whole, so they travel in a raw import edge's `target` rather than being
/// read back out of a signature, which is capped and could cut a list in
/// half.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum JsBinding {
    /// `import "./x"`: the module and nothing from it.
    Side,
    /// `import local from "./x"`.
    Default { local: String },
    /// `import * as local from "./x"`, `const local = require("./x")`, or
    /// TypeScript's `import local = require("./x")`.
    Namespace { local: String },
    /// `import { imported as local } from "./x"`, or
    /// `const { imported: local } = require("./x")`.
    Named { local: String, imported: String },
    /// `export { imported as exported } from "./x"`.
    ReExport { exported: String, imported: String },
    /// `export * from "./x"`.
    ReExportAll,
    /// `export * as exported from "./x"`.
    ReExportNamespace { exported: String },
    /// `export { local as exported }`, with no module.
    ExportLocal { exported: String, local: String },
    /// `export default name`, or a named declaration after `export default`.
    ExportDefault { local: String },
}

const JS_SPEC: char = '\u{1}';
const JS_ITEM: char = '\u{2}';
const JS_PART: char = '\u{3}';

impl JsBinding {
    fn encode(&self) -> String {
        let parts: Vec<&str> = match self {
            JsBinding::Side => vec!["side"],
            JsBinding::Default { local } => vec!["default", local],
            JsBinding::Namespace { local } => vec!["ns", local],
            JsBinding::Named { local, imported } => vec!["named", local, imported],
            JsBinding::ReExport { exported, imported } => vec!["reexport", exported, imported],
            JsBinding::ReExportAll => vec!["reexport_all"],
            JsBinding::ReExportNamespace { exported } => vec!["reexport_ns", exported],
            JsBinding::ExportLocal { exported, local } => vec!["export_local", exported, local],
            JsBinding::ExportDefault { local } => vec!["export_default", local],
        };
        parts.join(&JS_PART.to_string())
    }

    fn decode(s: &str) -> Option<JsBinding> {
        let p: Vec<String> = s.split(JS_PART).map(str::to_string).collect();
        let get = |i: usize| p.get(i).cloned();
        Some(match p.first()?.as_str() {
            "side" => JsBinding::Side,
            "default" => JsBinding::Default { local: get(1)? },
            "ns" => JsBinding::Namespace { local: get(1)? },
            "named" => JsBinding::Named {
                local: get(1)?,
                imported: get(2)?,
            },
            "reexport" => JsBinding::ReExport {
                exported: get(1)?,
                imported: get(2)?,
            },
            "reexport_all" => JsBinding::ReExportAll,
            "reexport_ns" => JsBinding::ReExportNamespace { exported: get(1)? },
            "export_local" => JsBinding::ExportLocal {
                exported: get(1)?,
                local: get(2)?,
            },
            "export_default" => JsBinding::ExportDefault { local: get(1)? },
            _ => return None,
        })
    }
}

/// A raw import edge's target for a statement: the module specifier as
/// written, empty for an export that names no module, then its bindings.
pub(crate) fn encode_js_import(spec: &str, bindings: &[JsBinding]) -> String {
    let items: Vec<String> = bindings.iter().map(JsBinding::encode).collect();
    format!("{spec}{JS_SPEC}{}", items.join(&JS_ITEM.to_string()))
}

/// The reverse of [`encode_js_import`]. A target with no separator is a
/// specifier alone.
pub(crate) fn decode_js_import(target: &str) -> (String, Vec<JsBinding>) {
    match target.split_once(JS_SPEC) {
        Some((spec, rest)) => (
            spec.to_string(),
            rest.split(JS_ITEM)
                .filter(|s| !s.is_empty())
                .filter_map(JsBinding::decode)
                .collect(),
        ),
        None => (target.to_string(), Vec::new()),
    }
}

/// The text of a string literal node, without its quotes.
fn js_string(w: &Walker<'_>, node: Node<'_>) -> Option<String> {
    if !matches!(node.kind(), "string" | "template_string") {
        return None;
    }
    let raw = w.text(node);
    let inner = raw
        .strip_prefix(['"', '\'', '`'])
        .and_then(|r| r.strip_suffix(['"', '\'', '`']))?;
    if inner.contains("${") {
        return None;
    }
    Some(inner.to_string())
}

impl<'a> Walker<'a> {
    fn js(&mut self, node: Node<'_>, scope: &Scope) {
        match node.kind() {
            "function_declaration"
            | "generator_function_declaration"
            | "function_signature"
            | "function_expression"
            | "generator_function"
                if node.child_by_field_name("name").is_some() =>
            {
                let name = self.field_text(node, "name").unwrap_or("");
                let q = self.qualify(scope, name);
                let sig = self.signature(node);
                let id = self.push(
                    SymbolKind::Function,
                    name,
                    q,
                    scope.container.clone(),
                    sig,
                    node,
                );
                self.js_body(node, scope, name, id);
            }
            "class_declaration" | "abstract_class_declaration" | "class"
                if node.child_by_field_name("name").is_some() =>
            {
                let name = self.field_text(node, "name").unwrap_or("");
                self.js_type(node, scope, name, SymbolKind::Class);
            }
            "interface_declaration" => {
                let Some(name) = self.field_text(node, "name") else {
                    return self.children(node, scope);
                };
                self.js_type(node, scope, name, SymbolKind::Trait);
            }
            "enum_declaration" => {
                if let Some(name) = self.field_text(node, "name") {
                    let q = self.qualify(scope, name);
                    let sig = self.signature(node);
                    self.push(
                        SymbolKind::Enum,
                        name,
                        q,
                        scope.container.clone(),
                        sig,
                        node,
                    );
                }
            }
            "internal_module" | "module" => {
                let Some(name) = node
                    .child_by_field_name("name")
                    .filter(|n| n.kind() == "identifier" || n.kind() == "nested_identifier")
                    .map(|n| self.text(n))
                else {
                    return self.children(node, scope);
                };
                let q = self.qualify(scope, name);
                let sig = self.signature(node);
                self.push(SymbolKind::Module, name, q, None, sig, node);
                let mut inner = scope.clone();
                inner.prefix.push(name.to_string());
                inner.container = None;
                inner.member_of = None;
                self.children(node, &inner);
            }
            "method_definition" | "method_signature" | "abstract_method_signature" => {
                let Some(name) = node
                    .child_by_field_name("name")
                    .filter(|n| n.kind() != "computed_property_name")
                    .map(|n| self.text(n))
                else {
                    return self.children(node, scope);
                };
                let q = self.qualify(scope, name);
                let sig = self.signature(node);
                let id = self.push(
                    SymbolKind::Method,
                    name,
                    q,
                    scope.member_of.clone(),
                    sig,
                    node,
                );
                self.js_body(node, scope, name, id);
            }
            "public_field_definition" | "field_definition" => {
                let name = node
                    .child_by_field_name("name")
                    .or_else(|| node.child_by_field_name("property"))
                    .filter(|n| n.kind() != "computed_property_name")
                    .map(|n| self.text(n));
                match (name, node.child_by_field_name("value")) {
                    (Some(name), Some(value)) if is_js_function(value) => {
                        let q = self.qualify(scope, name);
                        let sig = self.signature_before(node, value);
                        let id = self.push(
                            SymbolKind::Method,
                            name,
                            q,
                            scope.member_of.clone(),
                            sig,
                            node,
                        );
                        self.js_body(value, scope, name, id);
                    }
                    _ => self.children(node, scope),
                }
            }
            "lexical_declaration" | "variable_declaration" => {
                let mut cursor = node.walk();
                let decls: Vec<Node<'_>> = node
                    .children(&mut cursor)
                    .filter(|c| c.kind() == "variable_declarator")
                    .collect();
                for d in decls {
                    self.js_declarator(d, node, scope);
                }
            }
            "import_statement" => self.js_import(node, scope),
            "export_statement" => self.js_export(node, scope),
            "call_expression" => {
                if let Some(f) = node.child_by_field_name("function") {
                    match f.kind() {
                        "identifier" if self.text(f) == "require" => {
                            if let Some(spec) = self.js_require(node) {
                                self.js_import_edge(scope, node, &spec, vec![JsBinding::Side]);
                            }
                        }
                        "identifier" => {
                            let name = self.text(f);
                            self.edge(scope, RawEdgeKind::Call, name, name, node);
                        }
                        "member_expression" => {
                            let target = self.field_text(f, "property").unwrap_or("");
                            let written = self.text(f);
                            self.edge(scope, RawEdgeKind::MethodCall, target, written, node);
                        }
                        // `table[key]()`, `f()()`, `(cond ? a : b)()`, `import(x)`
                        // and `super(...)`: what is called is not a name.
                        _ => {
                            let written = self.text(f);
                            self.edge(scope, RawEdgeKind::Call, "", written, node);
                        }
                    }
                }
                self.children(node, scope);
            }
            "new_expression" => {
                if let Some(c) = node.child_by_field_name("constructor") {
                    let written = self.text(c);
                    let target = match c.kind() {
                        "identifier" => written,
                        "member_expression" => self.field_text(c, "property").unwrap_or(""),
                        _ => "",
                    };
                    self.edge(scope, RawEdgeKind::Call, target, written, node);
                }
                self.children(node, scope);
            }
            _ => self.children(node, scope),
        }
    }

    /// Walk a function's body as its own scope.
    fn js_body(&mut self, node: Node<'_>, scope: &Scope, name: &str, id: String) {
        let mut inner = scope.clone();
        inner.prefix.push(name.to_string());
        inner.member_of = None;
        inner.container = None;
        inner.from = id;
        self.children(node, &inner);
    }

    /// A class or interface, whose body holds methods.
    fn js_type(&mut self, node: Node<'_>, scope: &Scope, name: &str, kind: SymbolKind) {
        let q = self.qualify(scope, name);
        let sig = self.signature(node);
        self.push(kind, name, q, scope.container.clone(), sig, node);
        let mut inner = scope.clone();
        inner.prefix.push(name.to_string());
        inner.container = Some(name.to_string());
        inner.member_of = Some(name.to_string());
        self.children(node, &inner);
    }

    /// The text of `node` up to where `value`'s body starts, on one line:
    /// `export const shout = (s: string): string =>`.
    fn signature_before(&self, node: Node<'_>, value: Node<'_>) -> String {
        let end = value
            .child_by_field_name("body")
            .map(|b| b.start_byte())
            .unwrap_or(value.end_byte());
        let raw = String::from_utf8_lossy(&self.src[node.start_byte()..end]);
        let mut s = collapse(&raw);
        while s.ends_with('{') || s.ends_with(';') {
            s.pop();
            s = s.trim_end().to_string();
        }
        cap(s, SIGNATURE_CAP)
    }

    fn js_declarator(&mut self, d: Node<'_>, decl: Node<'_>, scope: &Scope) {
        let name_node = d.child_by_field_name("name");
        let value = d.child_by_field_name("value");
        let (Some(name_node), Some(value)) = (name_node, value) else {
            return self.children(d, scope);
        };
        // `const x = require("./x")` and `const { a, b: c } = require("./x")`.
        if value.kind() == "call_expression"
            && value
                .child_by_field_name("function")
                .is_some_and(|f| self.text(f) == "require")
        {
            if let Some(spec) = self.js_require(value) {
                let bindings = self.js_pattern(name_node);
                let sig = self.signature_before(decl, value) + " " + &collapse(self.text(value));
                self.push(
                    SymbolKind::Import,
                    &spec,
                    spec.clone(),
                    None,
                    cap(sig, SIGNATURE_CAP),
                    decl,
                );
                self.js_import_edge(scope, decl, &spec, bindings);
                return;
            }
        }
        if name_node.kind() == "identifier" && is_js_function(value) {
            let name = self.text(name_node);
            let q = self.qualify(scope, name);
            let sig = self.signature_before(decl, value);
            let id = self.push(
                SymbolKind::Function,
                name,
                q,
                scope.container.clone(),
                sig,
                d,
            );
            return self.js_body(value, scope, name, id);
        }
        if name_node.kind() == "identifier" && value.kind() == "class" {
            let name = self.text(name_node);
            return self.js_type(value, scope, name, SymbolKind::Class);
        }
        self.children(d, scope);
    }

    /// The names a `require` result is bound to.
    fn js_pattern(&self, pattern: Node<'_>) -> Vec<JsBinding> {
        match pattern.kind() {
            "identifier" => vec![JsBinding::Namespace {
                local: self.text(pattern).to_string(),
            }],
            "object_pattern" => {
                let mut out = Vec::new();
                let mut cursor = pattern.walk();
                for p in pattern.named_children(&mut cursor) {
                    match p.kind() {
                        "shorthand_property_identifier_pattern" => {
                            let n = self.text(p).to_string();
                            out.push(JsBinding::Named {
                                local: n.clone(),
                                imported: n,
                            });
                        }
                        "pair_pattern" => {
                            let key = self.field_text(p, "key");
                            let value = p
                                .child_by_field_name("value")
                                .filter(|v| v.kind() == "identifier")
                                .map(|v| self.text(v));
                            if let (Some(k), Some(v)) = (key, value) {
                                out.push(JsBinding::Named {
                                    local: v.to_string(),
                                    imported: k.to_string(),
                                });
                            }
                        }
                        _ => {}
                    }
                }
                if out.is_empty() {
                    out.push(JsBinding::Side);
                }
                out
            }
            _ => vec![JsBinding::Side],
        }
    }

    /// The module a `require("x")` call names, when it is a plain string.
    fn js_require(&self, call: Node<'_>) -> Option<String> {
        let args = call.child_by_field_name("arguments")?;
        let mut cursor = args.walk();
        let named: Vec<Node<'_>> = args.named_children(&mut cursor).collect();
        match named.as_slice() {
            [one] => js_string(self, *one),
            _ => None,
        }
    }

    fn js_import_edge(&mut self, scope: &Scope, at: Node<'_>, spec: &str, b: Vec<JsBinding>) {
        let target = encode_js_import(spec, &b);
        let written = if spec.is_empty() {
            collapse(self.text(at))
        } else {
            spec.to_string()
        };
        self.edge(scope, RawEdgeKind::Import, &target, &written, at);
    }

    fn js_import(&mut self, node: Node<'_>, scope: &Scope) {
        let Some(spec) = node
            .child_by_field_name("source")
            .and_then(|s| js_string(self, s))
        else {
            return;
        };
        let mut bindings = Vec::new();
        let mut cursor = node.walk();
        let kids: Vec<Node<'_>> = node.named_children(&mut cursor).collect();
        for kid in kids {
            match kid.kind() {
                "import_clause" => {
                    let mut c = kid.walk();
                    for part in kid.named_children(&mut c) {
                        match part.kind() {
                            "identifier" => bindings.push(JsBinding::Default {
                                local: self.text(part).to_string(),
                            }),
                            "namespace_import" => {
                                let mut c2 = part.walk();
                                let id = part
                                    .named_children(&mut c2)
                                    .find(|n| n.kind() == "identifier");
                                if let Some(id) = id {
                                    bindings.push(JsBinding::Namespace {
                                        local: self.text(id).to_string(),
                                    });
                                }
                            }
                            "named_imports" => {
                                let mut c2 = part.walk();
                                for spec_node in part.named_children(&mut c2) {
                                    if spec_node.kind() != "import_specifier" {
                                        continue;
                                    }
                                    let Some(imported) = self.field_text(spec_node, "name") else {
                                        continue;
                                    };
                                    let local =
                                        self.field_text(spec_node, "alias").unwrap_or(imported);
                                    bindings.push(JsBinding::Named {
                                        local: local.to_string(),
                                        imported: unquote(imported),
                                    });
                                }
                            }
                            _ => {}
                        }
                    }
                }
                "import_require_clause" => {
                    let mut c = kid.walk();
                    let id = kid
                        .named_children(&mut c)
                        .find(|n| n.kind() == "identifier");
                    if let Some(id) = id {
                        bindings.push(JsBinding::Namespace {
                            local: self.text(id).to_string(),
                        });
                    }
                }
                _ => {}
            }
        }
        if bindings.is_empty() {
            bindings.push(JsBinding::Side);
        }
        let sig = self.signature(node);
        self.push(SymbolKind::Import, &spec, spec.clone(), None, sig, node);
        self.js_import_edge(scope, node, &spec, bindings);
    }

    fn js_export(&mut self, node: Node<'_>, scope: &Scope) {
        let mut cursor = node.walk();
        let is_default = node.children(&mut cursor).any(|c| c.kind() == "default");
        if let Some(spec) = node
            .child_by_field_name("source")
            .and_then(|s| js_string(self, s))
        {
            let mut bindings = Vec::new();
            let mut cursor = node.walk();
            let kids: Vec<Node<'_>> = node.children(&mut cursor).collect();
            for kid in &kids {
                match kid.kind() {
                    "namespace_export" => {
                        let mut c = kid.walk();
                        let id = kid.named_children(&mut c).last();
                        if let Some(id) = id {
                            bindings.push(JsBinding::ReExportNamespace {
                                exported: unquote(self.text(id)),
                            });
                        }
                    }
                    "export_clause" => {
                        for (exported, imported) in self.js_export_clause(*kid) {
                            bindings.push(JsBinding::ReExport { exported, imported });
                        }
                    }
                    _ => {}
                }
            }
            if bindings.is_empty() && kids.iter().any(|k| k.kind() == "*") {
                bindings.push(JsBinding::ReExportAll);
            }
            if bindings.is_empty() {
                bindings.push(JsBinding::Side);
            }
            let sig = self.signature(node);
            self.push(SymbolKind::Import, &spec, spec.clone(), None, sig, node);
            self.js_import_edge(scope, node, &spec, bindings);
            return;
        }
        if let Some(decl) = node.child_by_field_name("declaration") {
            if is_default {
                if let Some(name) = self.field_text(decl, "name") {
                    let local = name.to_string();
                    self.js_import_edge(scope, node, "", vec![JsBinding::ExportDefault { local }]);
                }
            }
            return self.js(decl, scope);
        }
        if let Some(value) = node.child_by_field_name("value") {
            if is_default && value.kind() == "identifier" {
                let local = self.text(value).to_string();
                self.js_import_edge(scope, node, "", vec![JsBinding::ExportDefault { local }]);
                return;
            }
            if is_default && is_js_function(value) && value.child_by_field_name("name").is_none() {
                let sig = self.signature(value);
                let q = self.qualify(scope, "default");
                let id = self.push(
                    SymbolKind::Function,
                    "default",
                    q,
                    scope.container.clone(),
                    sig,
                    value,
                );
                return self.js_body(value, scope, "default", id);
            }
            if is_default {
                if let Some(name) = self.field_text(value, "name") {
                    let local = name.to_string();
                    self.js_import_edge(scope, node, "", vec![JsBinding::ExportDefault { local }]);
                }
            }
            return self.js(value, scope);
        }
        let mut cursor = node.walk();
        let clauses: Vec<Node<'_>> = node
            .children(&mut cursor)
            .filter(|c| c.kind() == "export_clause")
            .collect();
        let mut bindings = Vec::new();
        for clause in clauses {
            for (exported, local) in self.js_export_clause(clause) {
                bindings.push(JsBinding::ExportLocal { exported, local });
            }
        }
        if !bindings.is_empty() {
            self.js_import_edge(scope, node, "", bindings);
        }
    }

    /// `{ a, b as c }` as (exported, local) pairs.
    fn js_export_clause(&self, clause: Node<'_>) -> Vec<(String, String)> {
        let mut out = Vec::new();
        let mut cursor = clause.walk();
        for s in clause.named_children(&mut cursor) {
            if s.kind() != "export_specifier" {
                continue;
            }
            let Some(name) = self.field_text(s, "name") else {
                continue;
            };
            let exported = self.field_text(s, "alias").unwrap_or(name);
            out.push((unquote(exported), unquote(name)));
        }
        out
    }
}

fn is_js_function(node: Node<'_>) -> bool {
    matches!(
        node.kind(),
        "arrow_function" | "function_expression" | "function" | "generator_function"
    )
}

/// `"a-b"` in `export { x as "a-b" }` is a name, not a string.
fn unquote(s: &str) -> String {
    s.trim_matches(['"', '\'']).to_string()
}
