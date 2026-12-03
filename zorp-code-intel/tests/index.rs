//! The index over small fixtures whose symbols and edges are known by hand.

use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use zorp_code_intel::{
    Error, Index, Language, ProblemKind, RawEdgeKind, SymbolId, SymbolKind, SymbolQuery,
};

const RUST: &str = r#"use std::fmt;

pub struct Parser {
    depth: usize,
}

pub trait Shape {
    fn area(&self) -> f64;
}

impl Parser {
    pub fn parse(&self, s: &str) -> usize {
        helper(s) + self.depth
    }
}

pub fn helper(s: &str) -> usize {
    println!("{}", s);
    s.len()
}

pub fn parse_all(items: &[&str], shape: &dyn Shape) -> f64 {
    for i in items {
        helper(i);
    }
    shape.area()
}

mod inner {
    pub fn deep() {
        crate::helper("x");
    }
}
"#;

const PYTHON: &str = r#"import os
from collections import OrderedDict


class Parser:
    def parse(self, s):
        return helper(s)


def helper(s):
    return len(s)


def dynamic(obj, name):
    return getattr(obj, name)()
"#;

struct Fixture {
    _dir: tempfile::TempDir,
    root: PathBuf,
    db: PathBuf,
}

fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("repo");
    fs::create_dir_all(root.join("src")).unwrap();
    fs::create_dir_all(root.join("py")).unwrap();
    fs::write(root.join("src/lib.rs"), RUST).unwrap();
    fs::write(root.join("py/mod.py"), PYTHON).unwrap();
    fs::write(root.join("README.md"), "not code\n").unwrap();
    let db = dir.path().join("state/code.db");
    fs::create_dir_all(db.parent().unwrap()).unwrap();
    Fixture {
        root,
        db,
        _dir: dir,
    }
}

fn names(index: &Index, root: &Path, path: &str) -> Vec<(String, String, u32)> {
    index
        .symbols(
            root,
            &SymbolQuery {
                path: Some(path.to_string()),
                ..Default::default()
            },
        )
        .unwrap()
        .rows
        .into_iter()
        .map(|s| (s.kind.as_str().to_string(), s.qualified_name, s.start_line))
        .collect()
}

fn find(index: &Index, root: &Path, qualified: &str) -> zorp_code_intel::SymbolRow {
    index
        .symbols(root, &SymbolQuery::default())
        .unwrap()
        .rows
        .into_iter()
        .find(|s| s.qualified_name == qualified)
        .unwrap_or_else(|| panic!("no symbol {qualified}"))
}

fn find_in(index: &Index, root: &Path, path: &str, qualified: &str) -> zorp_code_intel::SymbolRow {
    index
        .symbols(
            root,
            &SymbolQuery {
                path: Some(path.to_string()),
                ..Default::default()
            },
        )
        .unwrap()
        .rows
        .into_iter()
        .find(|s| s.qualified_name == qualified)
        .unwrap_or_else(|| panic!("no symbol {qualified} in {path}"))
}

/// Every file under `root` mapped to the sha256 of its bytes.
fn tree_hash(root: &Path) -> BTreeMap<PathBuf, String> {
    fn walk(dir: &Path, out: &mut BTreeMap<PathBuf, String>) {
        let mut entries: Vec<_> = fs::read_dir(dir).unwrap().map(|e| e.unwrap()).collect();
        entries.sort_by_key(|e| e.path());
        for e in entries {
            let p = e.path();
            let meta = fs::symlink_metadata(&p).unwrap();
            if meta.is_dir() {
                walk(&p, out);
            } else if meta.file_type().is_symlink() {
                out.insert(
                    p.clone(),
                    format!("link:{}", fs::read_link(&p).unwrap().display()),
                );
            } else {
                out.insert(
                    p.clone(),
                    format!("{:x}", Sha256::digest(fs::read(&p).unwrap())),
                );
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(root, &mut out);
    out
}

#[test]
fn rust_symbols_are_extracted_with_kinds_and_lines() {
    let f = fixture();
    let mut index = Index::open(&f.db).unwrap();
    let report = index.refresh(&f.root, |_| {}).unwrap();
    assert_eq!(report.seen, 2, "{report:?}");
    assert_eq!(report.indexed, 2);

    let got = names(&index, &f.root, "src/lib.rs");
    let want: Vec<(String, String, u32)> = [
        ("module", "lib", 1),
        ("import", "std::fmt", 1),
        ("struct", "Parser", 3),
        ("trait", "Shape", 7),
        ("method", "Shape::area", 8),
        ("impl", "Parser", 11),
        ("method", "Parser::parse", 12),
        ("function", "helper", 17),
        ("function", "parse_all", 22),
        ("module", "inner", 29),
        ("function", "inner::deep", 30),
    ]
    .iter()
    .map(|(k, n, l)| (k.to_string(), n.to_string(), *l))
    .collect();
    assert_eq!(got, want);

    let parse = find(&index, &f.root, "Parser::parse");
    assert_eq!(parse.language, Language::Rust);
    assert_eq!(parse.kind, SymbolKind::Method);
    assert_eq!(parse.container.as_deref(), Some("Parser"));
    assert_eq!(parse.end_line, 14);
    assert_eq!(parse.signature, "pub fn parse(&self, s: &str) -> usize");
}

#[test]
fn rust_raw_edges_are_recorded_as_written() {
    let f = fixture();
    let mut index = Index::open(&f.db).unwrap();
    index.refresh(&f.root, |_| {}).unwrap();

    let edges = |q: &str| -> Vec<(RawEdgeKind, String, String, u32)> {
        let s = find_in(&index, &f.root, "src/lib.rs", q);
        index
            .raw_edges_from(&s.id)
            .unwrap()
            .into_iter()
            .map(|e| (e.kind, e.target, e.written, e.line))
            .collect()
    };
    assert_eq!(
        edges("Parser::parse"),
        vec![(RawEdgeKind::Call, "helper".into(), "helper".into(), 13)]
    );
    assert_eq!(
        edges("helper"),
        vec![
            (RawEdgeKind::Macro, "println".into(), "println".into(), 18),
            (RawEdgeKind::MethodCall, "len".into(), "s.len".into(), 19),
        ]
    );
    assert_eq!(
        edges("parse_all"),
        vec![
            (RawEdgeKind::Call, "helper".into(), "helper".into(), 24),
            (
                RawEdgeKind::MethodCall,
                "area".into(),
                "shape.area".into(),
                26
            ),
        ]
    );
    assert_eq!(
        edges("inner::deep"),
        vec![(
            RawEdgeKind::Call,
            "helper".into(),
            "crate::helper".into(),
            31
        )]
    );
    // The `use` belongs to the file module.
    assert_eq!(
        edges("lib"),
        vec![(RawEdgeKind::Import, "std::fmt".into(), "std::fmt".into(), 1)]
    );
}

#[test]
fn python_symbols_and_edges() {
    let f = fixture();
    let mut index = Index::open(&f.db).unwrap();
    index.refresh(&f.root, |_| {}).unwrap();

    let got = names(&index, &f.root, "py/mod.py");
    let want: Vec<(String, String, u32)> = [
        ("module", "mod", 1),
        ("import", "os", 1),
        ("import", "collections", 2),
        ("class", "Parser", 5),
        ("method", "Parser.parse", 6),
        ("function", "helper", 10),
        ("function", "dynamic", 14),
    ]
    .iter()
    .map(|(k, n, l)| (k.to_string(), n.to_string(), *l))
    .collect();
    assert_eq!(got, want);

    let parse = find(&index, &f.root, "Parser.parse");
    assert_eq!(parse.language, Language::Python);
    assert_eq!(parse.container.as_deref(), Some("Parser"));
    let e: Vec<_> = index
        .raw_edges_from(&parse.id)
        .unwrap()
        .into_iter()
        .map(|e| (e.kind, e.target, e.line))
        .collect();
    assert_eq!(e, vec![(RawEdgeKind::Call, "helper".to_string(), 7)]);

    // `getattr(obj, name)()` calls something no static name says.
    let dynamic = find(&index, &f.root, "dynamic");
    let e: Vec<_> = index
        .raw_edges_from(&dynamic.id)
        .unwrap()
        .into_iter()
        .map(|e| (e.kind, e.target, e.line))
        .collect();
    assert_eq!(
        e,
        vec![
            (RawEdgeKind::Call, String::new(), 15),
            (RawEdgeKind::Call, "getattr".to_string(), 15),
        ]
    );
}

#[test]
fn an_edit_reindexes_only_that_file() {
    let f = fixture();
    let mut index = Index::open(&f.db).unwrap();
    index.refresh(&f.root, |_| {}).unwrap();
    let before: BTreeMap<_, _> = index
        .files(&f.root)
        .unwrap()
        .into_iter()
        .map(|r| (r.path.clone(), r))
        .collect();

    let again = index.refresh(&f.root, |_| {}).unwrap();
    assert_eq!((again.indexed, again.unchanged), (0, 2), "{again:?}");

    fs::write(
        f.root.join("py/mod.py"),
        format!("{PYTHON}\n\ndef added():\n    pass\n"),
    )
    .unwrap();
    let report = index.refresh(&f.root, |_| {}).unwrap();
    assert_eq!((report.indexed, report.unchanged), (1, 1), "{report:?}");

    let after: BTreeMap<_, _> = index
        .files(&f.root)
        .unwrap()
        .into_iter()
        .map(|r| (r.path.clone(), r))
        .collect();
    assert_eq!(after["src/lib.rs"], before["src/lib.rs"]);
    assert!(after["py/mod.py"].generation > before["py/mod.py"].generation);
    assert_ne!(
        after["py/mod.py"].content_hash,
        before["py/mod.py"].content_hash
    );
    find(&index, &f.root, "added");
}

#[test]
fn a_deleted_file_loses_its_rows() {
    let f = fixture();
    let mut index = Index::open(&f.db).unwrap();
    index.refresh(&f.root, |_| {}).unwrap();
    fs::remove_file(f.root.join("py/mod.py")).unwrap();
    let report = index.refresh(&f.root, |_| {}).unwrap();
    assert_eq!(report.removed, 1);
    assert!(names(&index, &f.root, "py/mod.py").is_empty());
    let status = index.status(&f.root).unwrap().unwrap();
    assert_eq!(status.files, 1);
    let edges = index.raw_edges(&f.root).unwrap();
    assert!(edges.iter().all(|e| e.path == "src/lib.rs"));
}

#[test]
fn a_parse_error_is_reported_and_the_walk_goes_on() {
    let f = fixture();
    fs::write(f.root.join("src/broken.rs"), "fn ok() {}\nfn broken( {\n").unwrap();
    let mut index = Index::open(&f.db).unwrap();
    let report = index.refresh(&f.root, |_| {}).unwrap();
    assert_eq!(report.seen, 3);
    let problems = index.problems(&f.root).unwrap();
    assert!(
        problems
            .iter()
            .any(|p| p.path == "src/broken.rs" && p.kind == ProblemKind::ParseError),
        "{problems:?}"
    );
    let file = index
        .files(&f.root)
        .unwrap()
        .into_iter()
        .find(|r| r.path == "src/broken.rs")
        .unwrap();
    assert!(file.has_parse_errors);
    find(&index, &f.root, "ok");
    find(&index, &f.root, "helper");

    // Unchanged on the next refresh, the problem is still reported.
    index.refresh(&f.root, |_| {}).unwrap();
    assert!(index
        .problems(&f.root)
        .unwrap()
        .iter()
        .any(|p| p.kind == ProblemKind::ParseError));
}

#[test]
fn large_and_non_utf8_files_are_reported_not_parsed() {
    let f = fixture();
    let big = "// x\n".repeat((zorp_code_intel::MAX_FILE_BYTES as usize / 5) + 10);
    fs::write(f.root.join("src/big.rs"), big).unwrap();
    fs::write(f.root.join("src/latin.rs"), b"fn caf\xe9() {}\n").unwrap();
    let mut index = Index::open(&f.db).unwrap();
    index.refresh(&f.root, |_| {}).unwrap();
    let problems: Vec<_> = index
        .problems(&f.root)
        .unwrap()
        .into_iter()
        .map(|p| (p.path, p.kind))
        .collect();
    assert!(problems.contains(&("src/big.rs".into(), ProblemKind::TooLarge)));
    assert!(problems.contains(&("src/latin.rs".into(), ProblemKind::NotUtf8)));
    let files: Vec<_> = index
        .files(&f.root)
        .unwrap()
        .into_iter()
        .map(|r| r.path)
        .collect();
    assert_eq!(files, vec!["py/mod.py", "src/lib.rs"]);
}

#[test]
fn gitignored_and_build_directories_are_skipped() {
    let f = fixture();
    fs::write(f.root.join(".gitignore"), "generated/\n").unwrap();
    for d in [
        "generated",
        "target/debug",
        "node_modules/x",
        ".venv/lib",
        ".hidden",
    ] {
        fs::create_dir_all(f.root.join(d)).unwrap();
        fs::write(f.root.join(d).join("a.rs"), "fn skipped() {}\n").unwrap();
        fs::write(f.root.join(d).join("a.py"), "def skipped(): pass\n").unwrap();
    }
    let mut index = Index::open(&f.db).unwrap();
    index.refresh(&f.root, |_| {}).unwrap();
    let files: Vec<_> = index
        .files(&f.root)
        .unwrap()
        .into_iter()
        .map(|r| r.path)
        .collect();
    assert_eq!(files, vec!["py/mod.py", "src/lib.rs"]);
}

#[cfg(unix)]
#[test]
fn a_symlink_leaving_the_root_is_skipped_and_reported() {
    let f = fixture();
    let outside = f.root.parent().unwrap().join("outside");
    fs::create_dir_all(&outside).unwrap();
    fs::write(outside.join("secret.rs"), "fn secret() {}\n").unwrap();
    std::os::unix::fs::symlink(outside.join("secret.rs"), f.root.join("src/link.rs")).unwrap();
    std::os::unix::fs::symlink(&outside, f.root.join("linkdir")).unwrap();
    // A link that stays inside is skipped quietly: its target is indexed
    // under its own path already.
    std::os::unix::fs::symlink(f.root.join("src/lib.rs"), f.root.join("src/alias.rs")).unwrap();

    let mut index = Index::open(&f.db).unwrap();
    index.refresh(&f.root, |_| {}).unwrap();
    let problems: Vec<_> = index
        .problems(&f.root)
        .unwrap()
        .into_iter()
        .map(|p| (p.path, p.kind))
        .collect();
    assert!(problems.contains(&("src/link.rs".into(), ProblemKind::SymlinkOutside)));
    assert!(problems.contains(&("linkdir".into(), ProblemKind::SymlinkOutside)));
    assert!(!problems.iter().any(|(p, _)| p == "src/alias.rs"));
    let all = index
        .symbols(&f.root, &SymbolQuery::default())
        .unwrap()
        .rows;
    assert!(!all.iter().any(|s| s.name == "secret"));
}

#[test]
fn an_index_inside_the_root_is_refused() {
    let f = fixture();
    let inside = f.root.join(".zorp/code.db");
    fs::create_dir_all(inside.parent().unwrap()).unwrap();
    let mut index = Index::open(&inside).unwrap_or_else(|e| panic!("{e}"));
    let err = index.refresh(&f.root, |_| {}).unwrap_err();
    assert!(matches!(err, Error::IndexInsideRoot { .. }), "{err}");
}

#[test]
fn indexing_leaves_the_tree_byte_identical() {
    let f = fixture();
    fs::write(f.root.join("src/broken.rs"), "fn broken( {\n").unwrap();
    let before = tree_hash(&f.root);
    let mut index = Index::open(&f.db).unwrap();
    index.refresh(&f.root, |_| {}).unwrap();
    index.refresh(&f.root, |_| {}).unwrap();
    index.symbols(&f.root, &SymbolQuery::default()).unwrap();
    index.status(&f.root).unwrap();
    assert_eq!(before, tree_hash(&f.root));
}

#[test]
fn a_symbol_id_is_checked_before_it_is_used() {
    for bad in [
        "",
        "../etc/passwd",
        "ABCDEF0123456789abcdef0123456789",
        "a".repeat(33).as_str(),
        "0123456789abcdef0123456789abcdeg",
    ] {
        assert!(
            matches!(SymbolId::parse(bad), Err(Error::BadSymbolId)),
            "{bad}"
        );
    }
    let f = fixture();
    let mut index = Index::open(&f.db).unwrap();
    index.refresh(&f.root, |_| {}).unwrap();
    let helper = find(&index, &f.root, "helper");
    let id = SymbolId::parse(helper.id.as_str()).unwrap();
    assert_eq!(index.symbol(&id).unwrap().unwrap().name, "helper");
    let missing = SymbolId::parse(&"0".repeat(32)).unwrap();
    assert!(index.symbol(&missing).unwrap().is_none());
}

#[test]
fn ids_are_stable_across_refreshes_and_indexes() {
    let f = fixture();
    let mut a = Index::open(&f.db).unwrap();
    a.refresh(&f.root, |_| {}).unwrap();
    let other = f.db.with_file_name("other.db");
    let mut b = Index::open(&other).unwrap();
    b.refresh(&f.root, |_| {}).unwrap();
    assert_eq!(
        find(&a, &f.root, "helper").id,
        find(&b, &f.root, "helper").id
    );
}

#[test]
fn two_roots_share_one_file_without_touching_each_other() {
    let f = fixture();
    let g = fixture();
    let mut index = Index::open(&f.db).unwrap();
    index.refresh(&f.root, |_| {}).unwrap();
    index.refresh(&g.root, |_| {}).unwrap();
    fs::remove_file(g.root.join("src/lib.rs")).unwrap();
    index.refresh(&g.root, |_| {}).unwrap();
    assert_eq!(index.status(&f.root).unwrap().unwrap().files, 2);
    assert_eq!(index.status(&g.root).unwrap().unwrap().files, 1);
}

#[test]
fn listings_say_when_they_were_cut() {
    let f = fixture();
    let mut index = Index::open(&f.db).unwrap();
    index.refresh(&f.root, |_| {}).unwrap();
    let page = index
        .symbols(
            &f.root,
            &SymbolQuery {
                limit: Some(3),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(page.rows.len(), 3);
    assert!(page.truncated);
    let page = index
        .symbols(
            &f.root,
            &SymbolQuery {
                name: Some("HELP".into()),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(page.rows.len(), 2);
    assert!(!page.truncated);
    let page = index
        .symbols(
            &f.root,
            &SymbolQuery {
                kind: Some(SymbolKind::Class),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(page.rows.len(), 1);
}

#[test]
fn the_location_check_runs_before_anything_exists() {
    let f = fixture();
    // Not yet created, two directories deep inside the root.
    let inside = f.root.join("deep/er/code.db");
    let err = zorp_code_intel::check_location(&inside, &f.root).unwrap_err();
    assert!(matches!(err, Error::IndexInsideRoot { .. }), "{err}");
    assert!(!f.root.join("deep").exists());
    zorp_code_intel::check_location(&f.db, &f.root).unwrap();
}

#[test]
fn a_symbol_from_another_root_is_not_this_roots() {
    let f = fixture();
    let g = fixture();
    let mut index = Index::open(&f.db).unwrap();
    index.refresh(&f.root, |_| {}).unwrap();
    index.refresh(&g.root, |_| {}).unwrap();
    let theirs = find(&index, &g.root, "Parser::parse");
    assert!(index.symbol_in(&g.root, &theirs.id).unwrap().is_some());
    assert!(index.symbol_in(&f.root, &theirs.id).unwrap().is_none());
}

#[test]
fn the_content_hash_matches_what_was_indexed() {
    let f = fixture();
    let mut index = Index::open(&f.db).unwrap();
    index.refresh(&f.root, |_| {}).unwrap();
    let row = index.file(&f.root, "src/lib.rs").unwrap().unwrap();
    assert_eq!(row.content_hash, zorp_code_intel::content_hash(RUST));
    assert!(index.file(&f.root, "nope.rs").unwrap().is_none());
}

/// `_` and `%` in a name are literal characters, not wildcards. Stripping
/// them made every snake_case search come back empty.
#[test]
fn a_name_search_takes_underscores_and_percents_literally() {
    let f = fixture();
    let mut index = Index::open(&f.db).unwrap();
    index.refresh(&f.root, |_| {}).unwrap();
    let search = |name: &str| -> Vec<String> {
        index
            .symbols(
                &f.root,
                &SymbolQuery {
                    name: Some(name.into()),
                    ..Default::default()
                },
            )
            .unwrap()
            .rows
            .into_iter()
            .map(|s| s.name)
            .collect()
    };
    assert_eq!(search("parse_all"), vec!["parse_all"]);
    assert_eq!(search("e_a"), vec!["parse_all"]);
    // As wildcards, `_` would match any one character and `%` anything.
    assert!(
        search("_").iter().all(|n| n.contains('_')),
        "{:?}",
        search("_")
    );
    assert!(search("%").is_empty(), "{:?}", search("%"));
}
