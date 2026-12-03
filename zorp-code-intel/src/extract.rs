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
}

impl Language {
    pub fn as_str(self) -> &'static str {
        match self {
            Language::Rust => "rust",
            Language::Python => "python",
        }
    }

    pub fn parse(s: &str) -> Language {
        if s == "python" {
            Language::Python
        } else {
            Language::Rust
        }
    }

    pub fn from_extension(ext: &str) -> Option<Language> {
        match ext {
            "rs" => Some(Language::Rust),
            "py" => Some(Language::Python),
            _ => None,
        }
    }

    fn separator(self) -> &'static str {
        match self {
            Language::Rust => "::",
            Language::Python => ".",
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
