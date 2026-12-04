//! TypeScript and JavaScript (#370): symbols, imports and exports in both
//! module systems, and callers known by hand. The dynamic cases are the
//! point: `obj[name]()` is recorded as dynamic, a re-export through a barrel
//! file is followed to the function it names, and a method called through
//! an interface stays unresolved rather than picking an implementation.

use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use zorp_code_intel::{Index, Link, Reason, SymbolQuery, SymbolRow};

const UTIL_TS: &str = r#"export function trim(s: string): string {
  return s.trim();
}

export const shout = (s: string): string => trim(s).toUpperCase();

export default function greet(name: string): string {
  return "hi " + shout(name);
}
"#;

const SHAPES_TS: &str = r#"export interface Shape {
  area(): number;
}

export class Circle implements Shape {
  constructor(public r: number) {}

  area(): number {
    return this.scale() * this.r * this.r;
  }

  scale(): number {
    return 3.14;
  }
}

export enum Unit {
  Metre,
  Foot,
}
"#;

const INDEX_TS: &str = r#"export * from "./util";
export { Circle } from "./shapes";
"#;

const APP_TS: &str = r#"import greet, { trim } from "./util";
import * as u from "./util";
import { Circle, shout as yell } from "./index";
import type { Shape } from "./shapes";
import { readFileSync } from "fs";

export function run(name: string, shape: Shape, table: Record<string, () => void>, key: string) {
  greet(name);
  trim(name);
  u.trim(name);
  yell(name);
  new Circle(1).area();
  shape.area();
  table[key]();
  readFileSync("x");
}
"#;

const STORE_JS: &str = r#"const path = require("path");
const { log } = require("./log");
const logger = require("./log");

function save(x) {
  log("save");
  logger.log("again");
  return path.join("a", x);
}

class Store {
  put(x) {
    return this.write(x);
  }

  write(x) {
    return save(x);
  }
}

const handlers = {};

function dispatch(name, x) {
  return handlers[name](x);
}

module.exports = { save, Store, dispatch };
"#;

const LOG_JS: &str = r#"function log(m) {
  console.log(m);
}

module.exports = { log };
"#;

const WIDGET_TSX: &str = r#"import { trim } from "../src/util";

export function Widget(props: { label: string }) {
  return <b>{trim(props.label)}</b>;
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

fn hash_tree(root: &Path) -> BTreeMap<PathBuf, String> {
    let mut out = BTreeMap::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for e in fs::read_dir(&dir).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                stack.push(p);
            } else {
                out.insert(
                    p.clone(),
                    format!("{:x}", Sha256::digest(fs::read(&p).unwrap())),
                );
            }
        }
    }
    out
}

fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("repo");
    write(&root, "ts/src/util.ts", UTIL_TS);
    write(&root, "ts/src/shapes.ts", SHAPES_TS);
    write(&root, "ts/src/index.ts", INDEX_TS);
    write(&root, "ts/src/app.ts", APP_TS);
    write(&root, "ts/ui/widget.tsx", WIDGET_TSX);
    write(&root, "js/lib/store.js", STORE_JS);
    write(&root, "js/lib/log.js", LOG_JS);
    let before = hash_tree(&root);
    let mut index = Index::open(&dir.path().join("code.db")).unwrap();
    index.refresh(&root, |_| {}).unwrap();
    assert_eq!(hash_tree(&root), before, "indexing changed the tree");
    Fixture {
        root,
        index,
        _dir: dir,
    }
}

impl Fixture {
    fn all(&self, path: &str) -> Vec<SymbolRow> {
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
    }

    fn sym(&self, path: &str, qualified: &str) -> SymbolRow {
        self.all(path)
            .into_iter()
            .find(|s| s.qualified_name == qualified && s.kind.as_str() != "import")
            .unwrap_or_else(|| panic!("no {qualified} in {path}"))
    }

    fn callees(
        &self,
        path: &str,
        qualified: &str,
    ) -> Vec<(String, &'static str, &'static str, u32)> {
        let s = self.sym(path, qualified);
        rows(&self.index.callees(&s.id, Some(100)).unwrap().rows)
    }
}

fn row(link: &Link) -> (String, &'static str, &'static str, u32) {
    (
        link.symbol
            .as_ref()
            .map(|s| format!("{} {}", s.path, s.qualified_name))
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
fn typescript_and_javascript_files_are_read_with_their_symbols() {
    let f = fixture();
    let kinds = |path: &str| -> Vec<(String, String)> {
        let mut v: Vec<_> = f
            .all(path)
            .into_iter()
            .map(|s| (s.kind.as_str().to_string(), s.qualified_name))
            .collect();
        v.sort();
        v
    };
    let util = kinds("ts/src/util.ts");
    for want in [
        ("function", "trim"),
        ("function", "shout"),
        ("function", "greet"),
        ("module", "util"),
    ] {
        assert!(
            util.contains(&(want.0.to_string(), want.1.to_string())),
            "{want:?} missing from {util:?}"
        );
    }
    let shapes = kinds("ts/src/shapes.ts");
    for want in [
        ("trait", "Shape"),
        ("method", "Shape.area"),
        ("class", "Circle"),
        ("method", "Circle.constructor"),
        ("method", "Circle.area"),
        ("method", "Circle.scale"),
        ("enum", "Unit"),
    ] {
        assert!(
            shapes.contains(&(want.0.to_string(), want.1.to_string())),
            "{want:?} missing from {shapes:?}"
        );
    }
    let store = kinds("js/lib/store.js");
    for want in [
        ("function", "save"),
        ("class", "Store"),
        ("method", "Store.put"),
        ("method", "Store.write"),
        ("function", "dispatch"),
    ] {
        assert!(
            store.contains(&(want.0.to_string(), want.1.to_string())),
            "{want:?} missing from {store:?}"
        );
    }
    assert_eq!(
        f.sym("ts/src/util.ts", "trim").language.as_str(),
        "typescript"
    );
    assert_eq!(
        f.sym("js/lib/store.js", "save").language.as_str(),
        "javascript"
    );
    assert_eq!(
        f.sym("ts/ui/widget.tsx", "Widget").language.as_str(),
        "typescript"
    );
    let shout = f.sym("ts/src/util.ts", "shout");
    assert_eq!(shout.start_line, 5);
    assert!(
        shout.signature.contains("(s: string)"),
        "{}",
        shout.signature
    );
}

#[test]
fn esm_imports_default_named_namespace_and_barrel_reexports_resolve() {
    let f = fixture();
    let got = f.callees("ts/src/app.ts", "run");
    let want = owned(&[
        ("ts/src/util.ts greet", "resolved", "", 8),
        ("ts/src/util.ts trim", "resolved", "", 9),
        ("ts/src/util.ts trim", "resolved", "", 10),
        // `shout as yell` through `export * from "./util"` in the barrel.
        ("ts/src/util.ts shout", "resolved", "", 11),
        // `new Circle(1)` through `export { Circle } from "./shapes"`.
        ("ts/src/shapes.ts Circle", "resolved", "", 12),
        // A method on the value `new Circle(1)` makes.
        ("ts/src/shapes.ts Circle.area", "resolved", "", 12),
        // `shape: Shape` is an interface: any implementation could answer.
        (
            "ts/src/shapes.ts Circle.area",
            "unresolved",
            "trait_object",
            13,
        ),
        (
            "ts/src/shapes.ts Shape.area",
            "unresolved",
            "trait_object",
            13,
        ),
        // `table[key]()` computes what it calls.
        ("-", "unresolved", "dynamic", 14),
        // `fs` is not in this repository.
        ("-", "unresolved", "external", 15),
    ]);
    assert_eq!(got, want);
}

/// Every import row in `path`: (line, file it reaches or "-", resolution,
/// reason), read straight from the database.
fn import_rows(db: &Path, path: &str) -> Vec<(u32, String, String, String)> {
    let conn = rusqlite::Connection::open(db).unwrap();
    let mut stmt = conn
        .prepare(
            "SELECT e.line, COALESCE(s.path, '-'), e.resolution, COALESCE(e.reason, '')
             FROM edges e LEFT JOIN symbols s ON s.id = e.to_symbol
             WHERE e.kind = 'import' AND e.path = ?1 ORDER BY e.line, s.path",
        )
        .unwrap();
    stmt.query_map([path], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

fn owned_imports(v: &[(u32, &str, &str, &str)]) -> Vec<(u32, String, String, String)> {
    v.iter()
        .map(|(a, b, c, d)| (*a, b.to_string(), c.to_string(), d.to_string()))
        .collect()
}

#[test]
fn imports_point_at_the_files_they_name() {
    let f = fixture();
    let db = f._dir.path().join("code.db");
    // One row a statement, never one per name it binds. `import type`
    // still names a file. A package is external.
    assert_eq!(
        import_rows(&db, "ts/src/app.ts"),
        owned_imports(&[
            (1, "ts/src/util.ts", "resolved", ""),
            (2, "ts/src/util.ts", "resolved", ""),
            (3, "ts/src/index.ts", "resolved", ""),
            (4, "ts/src/shapes.ts", "resolved", ""),
            (5, "-", "unresolved", "external"),
        ])
    );
    // A barrel's re-exports are imports of what it re-exports.
    assert_eq!(
        import_rows(&db, "ts/src/index.ts"),
        owned_imports(&[
            (1, "ts/src/util.ts", "resolved", ""),
            (2, "ts/src/shapes.ts", "resolved", ""),
        ])
    );
    // `require` is an import too, and `module.exports = {...}` is not.
    assert_eq!(
        import_rows(&db, "js/lib/store.js"),
        owned_imports(&[
            (1, "-", "unresolved", "external"),
            (2, "js/lib/log.js", "resolved", ""),
            (3, "js/lib/log.js", "resolved", ""),
        ])
    );
    let util = f
        .all("ts/src/util.ts")
        .into_iter()
        .find(|s| s.kind.as_str() == "module" && s.signature.is_empty())
        .unwrap();
    let mut importers: Vec<String> = f
        .index
        .importers(&util.id, Some(100))
        .unwrap()
        .rows
        .iter()
        .map(|l| format!("{}:{}", l.edge.path, l.edge.line))
        .collect();
    importers.sort();
    assert_eq!(
        importers,
        vec![
            "ts/src/app.ts:1",
            "ts/src/app.ts:2",
            "ts/src/index.ts:1",
            "ts/ui/widget.tsx:1"
        ]
    );
}

#[test]
fn commonjs_require_and_this_calls_resolve() {
    let f = fixture();
    assert_eq!(
        f.callees("js/lib/store.js", "save"),
        owned(&[
            ("js/lib/log.js log", "resolved", "", 6),
            ("js/lib/log.js log", "resolved", "", 7),
            ("-", "unresolved", "external", 8),
        ])
    );
    assert_eq!(
        f.callees("js/lib/store.js", "Store.put"),
        owned(&[("js/lib/store.js Store.write", "resolved", "", 13)])
    );
    assert_eq!(
        f.callees("js/lib/store.js", "Store.write"),
        owned(&[("js/lib/store.js save", "resolved", "", 17)])
    );
    assert_eq!(
        f.callees("js/lib/store.js", "dispatch"),
        owned(&[("-", "unresolved", "dynamic", 24)])
    );
}

#[test]
fn a_tsx_file_and_a_relative_import_up_a_directory_resolve() {
    let f = fixture();
    assert_eq!(
        f.callees("ts/ui/widget.tsx", "Widget"),
        owned(&[("ts/src/util.ts trim", "resolved", "", 4)])
    );
}

#[test]
fn callers_cross_module_systems_and_files() {
    let f = fixture();
    let trim = f.sym("ts/src/util.ts", "trim");
    let callers = rows(&f.index.callers(&trim.id, Some(100)).unwrap().rows);
    assert_eq!(
        callers,
        owned(&[
            ("ts/src/app.ts run", "resolved", "", 9),
            ("ts/src/app.ts run", "resolved", "", 10),
            ("ts/src/util.ts shout", "resolved", "", 5),
            ("ts/ui/widget.tsx Widget", "resolved", "", 4),
        ])
    );
}

/// `web/` is this repository's own TypeScript. Indexing it is the smoke
/// test #370 asks for: it parses, finds symbols in every file, resolves
/// most of its relative imports, and leaves the tree as it found it.
#[test]
fn the_repositorys_own_web_sources_index_as_a_smoke_test() {
    let web = Path::new(env!("CARGO_MANIFEST_DIR")).join("../web/src");
    let web = web.canonicalize().expect("web/src is in this repository");
    let before = hash_tree(&web);
    let dir = tempfile::tempdir().unwrap();
    let mut index = Index::open(&dir.path().join("code.db")).unwrap();
    let report = index.refresh(&web, |_| {}).unwrap();
    assert!(report.indexed > 20, "only {} files indexed", report.indexed);
    let status = index.status(&web).unwrap().unwrap();
    assert!(status.symbols > 500, "only {} symbols", status.symbols);
    assert_eq!(status.problems, 0, "web/src has parse problems");
    assert_eq!(hash_tree(&web), before, "indexing web/src changed it");

    // main.ts imports a dozen of its neighbours by relative path; every one
    // of them is a file in the index, so none may come back unresolved.
    let rows = import_rows(&dir.path().join("code.db"), "main.ts");
    let relative: Vec<_> = rows
        .iter()
        .filter(|(_, _, res, reason)| !(res == "unresolved" && reason == "external"))
        .collect();
    assert!(
        relative.len() > 10,
        "{} relative imports from main.ts",
        relative.len()
    );
    let unresolved: Vec<_> = relative
        .iter()
        .filter(|(_, _, res, _)| res != "resolved")
        .collect();
    assert!(unresolved.is_empty(), "{unresolved:?}");
}
