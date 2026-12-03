//! The resolved graph over fixtures whose callers are known by hand. The
//! Rust and Python files are the ones the ADR 0154 spike ran two MCP servers
//! against, so these sets are the answer those servers got wrong.

use std::fs;
use std::path::{Path, PathBuf};
use zorp_code_intel::{
    Certainty, Index, Link, Reason, Resolution, SymbolQuery, SymbolRow, MAX_IMPACT_DEPTH,
};

const CARGO: &str = "[package]\nname = \"fixture\"\nversion = \"0.1.0\"\nedition = \"2021\"\n";

const LIB_RS: &str = r#"mod shapes;
use shapes::{Circle, Shape};

pub fn helper(s: &str) -> String {
    normalize(s)
}

fn normalize(s: &str) -> String {
    s.trim().to_lowercase()
}

pub fn parse(s: &str) -> String {
    helper(s)
}

pub fn parse_all(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| helper(s)).collect()
}

pub fn total_area(shapes: &[Box<dyn Shape>]) -> f64 {
    shapes.iter().map(|s| s.area()).sum()
}

pub fn one_circle() -> f64 {
    Circle { r: 1.0 }.area()
}
"#;

const SHAPES_RS: &str = r#"pub trait Shape {
    fn area(&self) -> f64;
}

pub struct Circle {
    pub r: f64,
}

impl Shape for Circle {
    fn area(&self) -> f64 {
        3.14 * self.r * self.r
    }
}
"#;

const CLI_PY: &str = r#"from pkg.core import parse, Runner


def main():
    parse("y")
    Runner().run("go")
"#;

const CORE_PY: &str = r#"def helper(s):
    return normalize(s)


def normalize(s):
    return s.strip().lower()


def parse(s):
    return helper(s)


class Runner:
    def run(self, name):
        return getattr(self, name)()

    def go(self):
        return parse("x")
"#;

/// A call chain with a cycle in it: a -> b -> c -> d -> a, e -> a and d,
/// f -> e.
const CHAIN_RS: &str = r#"pub fn a() {
    b()
}
pub fn b() {
    c()
}
pub fn c() {
    d()
}
pub fn d() {
    a()
}
pub fn e() {
    a();
    d()
}
pub fn f() {
    e()
}
"#;

struct Fixture {
    _dir: tempfile::TempDir,
    root: PathBuf,
    index: Index,
}

fn write(root: &Path, rel: &str, body: &str) {
    let p = root.join(rel);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, body).unwrap();
}

fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("repo");
    write(&root, "rs/Cargo.toml", CARGO);
    write(&root, "rs/src/lib.rs", LIB_RS);
    write(&root, "rs/src/shapes.rs", SHAPES_RS);
    write(&root, "py/pkg/__init__.py", "");
    write(&root, "py/pkg/cli.py", CLI_PY);
    write(&root, "py/pkg/core.py", CORE_PY);
    write(&root, "chain/src/lib.rs", CHAIN_RS);
    let mut index = Index::open(&dir.path().join("code.db")).unwrap();
    index.refresh(&root, |_| {}).unwrap();
    Fixture {
        root,
        index,
        _dir: dir,
    }
}

impl Fixture {
    fn sym(&self, path: &str, qualified: &str) -> SymbolRow {
        self.index
            .symbols(
                &self.root,
                &SymbolQuery {
                    path: Some(path.to_string()),
                    ..Default::default()
                },
            )
            .unwrap()
            .rows
            .into_iter()
            .find(|s| s.qualified_name == qualified && s.kind.as_str() != "import")
            .unwrap_or_else(|| panic!("no {qualified} in {path}"))
    }

    fn module(&self, path: &str) -> SymbolRow {
        self.index
            .symbols(
                &self.root,
                &SymbolQuery {
                    path: Some(path.to_string()),
                    ..Default::default()
                },
            )
            .unwrap()
            .rows
            .into_iter()
            .find(|s| s.kind.as_str() == "module" && s.start_line == 1 && s.signature.is_empty())
            .unwrap()
    }
}

fn row(link: &Link) -> (String, &'static str, &'static str, u32) {
    (
        link.symbol
            .as_ref()
            .map(|s| s.qualified_name.clone())
            .unwrap_or_else(|| "-".to_string()),
        link.edge.resolution.as_str(),
        link.edge.reason.map(Reason::as_str).unwrap_or(""),
        link.edge.line,
    )
}

fn rows(links: &[Link]) -> Vec<(String, &'static str, &'static str, u32)> {
    let mut v: Vec<_> = links.iter().map(row).collect();
    v.sort();
    v
}

fn owned(
    v: &[(&str, &'static str, &'static str, u32)],
) -> Vec<(String, &'static str, &'static str, u32)> {
    let mut v: Vec<_> = v
        .iter()
        .map(|(a, b, c, d)| (a.to_string(), *b, *c, *d))
        .collect();
    v.sort();
    v
}

#[test]
fn rust_callers_are_exact() {
    let f = fixture();
    let callers = |p: &str, q: &str| rows(&f.index.callers(&f.sym(p, q).id, None).unwrap().rows);
    assert_eq!(
        callers("rs/src/lib.rs", "helper"),
        owned(&[
            ("parse", "resolved", "", 13),
            ("parse_all", "resolved", "", 17)
        ])
    );
    assert_eq!(
        callers("rs/src/lib.rs", "normalize"),
        owned(&[("helper", "resolved", "", 5)])
    );
    // The literal's type is known, so its call is resolved; the call through
    // `dyn Shape` could reach any implementation and stays unresolved.
    assert_eq!(
        callers("rs/src/shapes.rs", "Circle::area"),
        owned(&[
            ("one_circle", "resolved", "", 25),
            ("total_area", "unresolved", "trait_object", 21)
        ])
    );
    assert_eq!(
        callers("rs/src/shapes.rs", "Shape::area"),
        owned(&[("total_area", "unresolved", "trait_object", 21)])
    );
    assert_eq!(callers("rs/src/lib.rs", "total_area"), owned(&[]));
}

#[test]
fn rust_callees_say_what_they_could_not_resolve() {
    let f = fixture();
    let got = rows(
        &f.index
            .callees(&f.sym("rs/src/lib.rs", "total_area").id, None)
            .unwrap()
            .rows,
    );
    assert_eq!(
        got,
        owned(&[
            ("-", "unresolved", "external", 21),
            ("-", "unresolved", "external", 21),
            ("-", "unresolved", "external", 21),
            ("Circle::area", "unresolved", "trait_object", 21),
            ("Shape::area", "unresolved", "trait_object", 21),
        ])
    );
}

#[test]
fn rust_importers() {
    let f = fixture();
    let got = rows(
        &f.index
            .importers(&f.module("rs/src/shapes.rs").id, None)
            .unwrap()
            .rows,
    );
    assert_eq!(got, owned(&[("lib", "resolved", "", 2)]));
}

#[test]
fn python_callers_are_exact() {
    let f = fixture();
    let callers = |p: &str, q: &str| rows(&f.index.callers(&f.sym(p, q).id, None).unwrap().rows);
    assert_eq!(
        callers("py/pkg/core.py", "helper"),
        owned(&[("parse", "resolved", "", 10)])
    );
    assert_eq!(
        callers("py/pkg/core.py", "parse"),
        owned(&[
            ("Runner.go", "resolved", "", 18),
            ("main", "resolved", "", 5)
        ])
    );
    assert_eq!(
        callers("py/pkg/core.py", "Runner.run"),
        owned(&[("main", "resolved", "", 6)])
    );
    // `getattr(self, name)()` may well call `go`, and nothing static says
    // so. It is not reported as a caller.
    assert_eq!(callers("py/pkg/core.py", "Runner.go"), owned(&[]));
}

#[test]
fn python_dynamic_call_is_unresolved() {
    let f = fixture();
    let got = rows(
        &f.index
            .callees(&f.sym("py/pkg/core.py", "Runner.run").id, None)
            .unwrap()
            .rows,
    );
    assert_eq!(
        got,
        owned(&[
            ("-", "unresolved", "dynamic", 15),
            ("-", "unresolved", "external", 15),
        ])
    );
}

#[test]
fn python_importers() {
    let f = fixture();
    let got = rows(
        &f.index
            .importers(&f.module("py/pkg/core.py").id, None)
            .unwrap()
            .rows,
    );
    assert_eq!(got, owned(&[("cli", "resolved", "", 1)]));
}

#[test]
fn an_unresolved_edge_never_reports_as_resolved() {
    let f = fixture();
    let all = f
        .index
        .symbols(
            &f.root,
            &SymbolQuery {
                limit: Some(10_000),
                ..Default::default()
            },
        )
        .unwrap();
    let mut unresolved = 0;
    for s in &all.rows {
        for link in f.index.callees(&s.id, Some(10_000)).unwrap().rows {
            match link.edge.resolution {
                Resolution::Resolved => {
                    assert!(link.edge.reason.is_none(), "{link:?}");
                    assert!(link.edge.to.is_some(), "{link:?}");
                }
                Resolution::Unresolved => {
                    assert!(link.edge.reason.is_some(), "{link:?}");
                    unresolved += 1;
                }
            }
        }
    }
    assert!(unresolved > 0);

    // The database itself refuses the two shapes that would let one through.
    let conn = rusqlite::Connection::open(f._dir.path().join("code.db")).unwrap();
    let from = f.sym("rs/src/lib.rs", "total_area").id;
    let to = f.sym("rs/src/shapes.rs", "Circle::area").id;
    for (resolution, reason, to) in [
        ("resolved", Some("trait_object"), Some(to.as_str())),
        ("resolved", None, None),
        ("unresolved", None, Some(to.as_str())),
        ("maybe", None, Some(to.as_str())),
    ] {
        let r = conn.execute(
            "INSERT INTO edges (root_id, from_symbol, to_symbol, kind, resolution, reason,
                                written, path, line, col)
             VALUES (1, ?1, ?2, 'method_call', ?3, ?4, 'x', 'p', 1, 1)",
            rusqlite::params![from.as_str(), to, resolution, reason],
        );
        assert!(r.is_err(), "{resolution} {reason:?} {to:?} was accepted");
    }
}

#[test]
fn impact_marks_a_path_through_an_unresolved_edge_as_possible() {
    let f = fixture();
    let impact = f
        .index
        .impact(&f.sym("rs/src/shapes.rs", "Circle::area").id, None)
        .unwrap();
    let got: Vec<(Vec<String>, Certainty)> = impact
        .paths
        .iter()
        .map(|p| {
            (
                p.hops
                    .iter()
                    .map(|h| h.symbol.qualified_name.clone())
                    .collect(),
                p.certainty,
            )
        })
        .collect();
    assert_eq!(
        got,
        vec![
            (vec!["one_circle".to_string()], Certainty::Certain),
            (vec!["total_area".to_string()], Certainty::Possible),
        ]
    );
}

fn chain(f: &Fixture, q: &str, depth: Option<usize>) -> (Vec<String>, bool) {
    let impact = f
        .index
        .impact(&f.sym("chain/src/lib.rs", q).id, depth)
        .unwrap();
    let mut v: Vec<String> = impact
        .paths
        .iter()
        .map(|p| {
            assert_eq!(p.certainty, Certainty::Certain);
            p.hops
                .iter()
                .map(|h| h.symbol.qualified_name.as_str())
                .collect::<Vec<_>>()
                .join("<")
        })
        .collect();
    v.sort();
    (v, impact.truncated)
}

#[test]
fn impact_is_bounded_by_depth() {
    let f = fixture();
    assert_eq!(chain(&f, "d", Some(1)).0, vec!["c", "e"]);
    assert_eq!(chain(&f, "d", Some(2)).0, vec!["c", "c<b", "e", "e<f"]);
    assert_eq!(
        chain(&f, "d", None).0,
        vec!["c", "c<b", "c<b<a", "e", "e<f"]
    );
}

#[test]
fn impact_survives_a_cycle_and_clamps_the_depth() {
    let f = fixture();
    // a's callers are d and e; d's chain leads back to a, which stops it.
    let (paths, _) = chain(&f, "a", Some(100));
    assert_eq!(paths, vec!["d", "d<c", "d<c<b", "d<e", "d<e<f", "e", "e<f"]);
    let deep = f
        .index
        .impact(&f.sym("chain/src/lib.rs", "a").id, Some(100))
        .unwrap();
    assert_eq!(deep.depth, MAX_IMPACT_DEPTH);
}

#[test]
fn the_graph_follows_an_edit_and_is_left_alone_without_one() {
    let mut f = fixture();
    let before = f.index.status(&f.root).unwrap().unwrap().edges;
    let again = f.index.refresh(&f.root, |_| {}).unwrap();
    assert!(!again.resolved, "{again:?}");
    assert_eq!(f.index.status(&f.root).unwrap().unwrap().edges, before);

    // A new caller of `helper` in another file shows up once it is saved.
    write(
        &f.root,
        "rs/src/more.rs",
        "pub fn more() -> String {\n    crate::helper(\"z\")\n}\n",
    );
    let report = f.index.refresh(&f.root, |_| {}).unwrap();
    assert!(report.resolved);
    let helper = f.sym("rs/src/lib.rs", "helper");
    let callers = rows(&f.index.callers(&helper.id, None).unwrap().rows);
    assert!(
        callers.contains(&("more".to_string(), "resolved", "", 2)),
        "{callers:?}"
    );

    // And leaves when the file does.
    fs::remove_file(f.root.join("rs/src/more.rs")).unwrap();
    f.index.refresh(&f.root, |_| {}).unwrap();
    let callers = rows(&f.index.callers(&helper.id, None).unwrap().rows);
    assert!(!callers.iter().any(|c| c.0 == "more"), "{callers:?}");
}
