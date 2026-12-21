//! Code Intelligence routes, with the `code` feature (#362, ADR 0154).
//!
//! What matters most here is what the routes must never do: write into the
//! workspace, serve a file outside it, or take a symbol id as a path.
#![cfg(feature = "code")]

use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use zorp_web::state::AppState;

/// `ZORP_CODE_DB` is process-wide, so these take turns.
static ENV: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

const LIB_RS: &str = "mod shapes;\nuse shapes::Circle;\n\npub fn helper() -> f64 {\n    area()\n}\n\npub fn area() -> f64 {\n    Circle { r: 1.0 }.area()\n}\n";
const SHAPES_RS: &str =
    "pub struct Circle {\n    pub r: f64,\n}\n\nimpl Circle {\n    pub fn area(&self) -> f64 {\n        self.r\n    }\n}\n";

const ARCH_MD: &str = "# Design\n\n```mermaid\nflowchart LR\n    s[Shapes] -->|draws| c[Circle]\n    c --> db[(Database)]\n```\n";

struct Fixture {
    dir: tempfile::TempDir,
    addr: SocketAddr,
}

impl Fixture {
    fn root(&self) -> PathBuf {
        self.dir.path().join("workspace")
    }
    fn db(&self) -> PathBuf {
        self.dir.path().join("state/code.db")
    }
    fn url(&self, path: &str) -> String {
        format!("http://{}{path}", self.addr)
    }
}

async fn fixture() -> Fixture {
    fixture_with_db(None).await
}

/// A workspace with a small crate in it, a secret beside it that nothing
/// served from it may reach, and a symlink pointing at that secret.
async fn fixture_with_db(db: Option<&str>) -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("workspace");
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(root.join("Cargo.toml"), "[package]\nname = \"w\"\n").unwrap();
    std::fs::write(root.join("src/lib.rs"), LIB_RS).unwrap();
    std::fs::write(root.join("src/shapes.rs"), SHAPES_RS).unwrap();
    std::fs::write(root.join("secret.env"), "TOKEN=hunter2\n").unwrap();
    std::fs::create_dir_all(root.join("docs")).unwrap();
    std::fs::write(root.join("docs/arch.md"), ARCH_MD).unwrap();
    std::fs::write(dir.path().join("outside.rs"), "fn outside() {}\n").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(dir.path().join("outside.rs"), root.join("src/escape.rs")).unwrap();
    std::fs::create_dir_all(dir.path().join("state")).unwrap();
    let db = match db {
        Some(rel) => root.join(rel),
        None => dir.path().join("state/code.db"),
    };
    std::env::set_var("ZORP_CODE_DB", &db);
    std::env::set_var(
        "ZORP_CODE_SEARCH_DB",
        dir.path().join("state/code-search.db"),
    );
    std::env::remove_var("ZORP_EMBED_URL");
    let addr = spawn(Some(&root)).await;
    Fixture { dir, addr }
}

async fn spawn(root: Option<&Path>) -> SocketAddr {
    std::env::remove_var("ZORP_WORKSPACE");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let mut state = AppState::with_token(None);
    if let Some(root) = root {
        state = state.with_workspace(root.to_path_buf());
    }
    tokio::spawn(async move {
        axum::serve(listener, zorp_web::api::router_with_state(state))
            .await
            .unwrap();
    });
    addr
}

async fn call(method: &'static str, url: String) -> (u16, String) {
    tokio::task::spawn_blocking(move || {
        match ureq::AgentBuilder::new()
            .redirects(0)
            .build()
            .request(method, &url)
            .call()
        {
            Ok(r) => (r.status(), r.into_string().unwrap_or_default()),
            Err(ureq::Error::Status(code, r)) => (code, r.into_string().unwrap_or_default()),
            Err(e) => panic!("{method} {url}: {e}"),
        }
    })
    .await
    .unwrap()
}

async fn json(method: &'static str, url: String) -> Value {
    let (status, body) = call(method, url.clone()).await;
    assert!(status < 300, "{method} {url} answered {status}: {body}");
    serde_json::from_str(&body).unwrap_or_else(|e| panic!("{url}: {e}: {body}"))
}

/// Press Index and wait for it to finish.
async fn index(f: &Fixture) -> Value {
    let (status, body) = call("POST", f.url("/api/code/index")).await;
    assert_eq!(status, 202, "{body}");
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let s = json("GET", f.url("/api/code/index/status")).await;
        if s["running"] == false && !s["last"].is_null() {
            return s;
        }
        assert!(Instant::now() < deadline, "indexing never finished: {s}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

fn tree_hash(root: &Path) -> BTreeMap<PathBuf, String> {
    fn walk(dir: &Path, out: &mut BTreeMap<PathBuf, String>) {
        let mut entries: Vec<_> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap())
            .collect();
        entries.sort_by_key(|e| e.path());
        for e in entries {
            let p = e.path();
            let meta = std::fs::symlink_metadata(&p).unwrap();
            if meta.is_dir() {
                out.insert(p.clone(), "dir".into());
                walk(&p, out);
            } else if meta.file_type().is_symlink() {
                out.insert(
                    p.clone(),
                    format!("link {}", std::fs::read_link(&p).unwrap().display()),
                );
            } else {
                out.insert(
                    p.clone(),
                    format!("{:x}", Sha256::digest(std::fs::read(&p).unwrap())),
                );
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(root, &mut out);
    out
}

async fn symbol_id(f: &Fixture, name: &str, path: &str) -> String {
    let v = json(
        "GET",
        f.url(&format!("/api/code/symbols?q={name}&path={path}")),
    )
    .await;
    v["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["name"] == name)
        .unwrap_or_else(|| panic!("no {name} in {v}"))["id"]
        .as_str()
        .unwrap()
        .to_string()
}

#[tokio::test]
async fn indexing_through_the_route_leaves_the_workspace_byte_identical() {
    let _env = ENV.lock().await;
    let f = fixture().await;
    let before = tree_hash(&f.root());
    let status = index(&f).await;
    assert_eq!(status["last"]["error"], Value::Null, "{status}");
    assert_eq!(status["index"]["files"], 2, "{status}");
    // Pressing it again refreshes, and still writes nothing in the tree.
    let again = index(&f).await;
    assert_eq!(again["last"]["report"]["unchanged"], 2, "{again}");
    json("GET", f.url("/api/code/files")).await;
    json("GET", f.url("/api/code/file?path=src/lib.rs")).await;
    assert_eq!(before, tree_hash(&f.root()));
    assert!(f.db().exists());
}

#[tokio::test]
async fn every_route_answers() {
    let _env = ENV.lock().await;
    let f = fixture().await;
    index(&f).await;

    let files = json("GET", f.url("/api/code/files")).await;
    let paths: Vec<&str> = files["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["path"].as_str().unwrap())
        .collect();
    assert_eq!(paths, vec!["src/lib.rs", "src/shapes.rs"]);
    // The escaping symlink is a problem the page can show, not a file.
    assert!(files["problems"]
        .as_array()
        .unwrap()
        .iter()
        .any(|p| p["path"] == "src/escape.rs" && p["kind"] == "symlink_outside"));

    let file = json("GET", f.url("/api/code/file?path=src/lib.rs")).await;
    assert_eq!(file["text"], LIB_RS);
    assert_eq!(file["stale"], false);

    let area = symbol_id(&f, "area", "src/shapes.rs").await;
    let one = json("GET", f.url(&format!("/api/code/symbols/{area}"))).await;
    assert_eq!(one["qualified_name"], "Circle::area");
    assert_eq!(one["kind"], "method");

    let callers = json("GET", f.url(&format!("/api/code/symbols/{area}/callers"))).await;
    let rows = callers["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "{callers}");
    assert_eq!(rows[0]["symbol"]["qualified_name"], "area");
    assert_eq!(rows[0]["edge"]["resolution"], "resolved");
    assert_eq!(rows[0]["edge"]["path"], "src/lib.rs");
    assert_eq!(rows[0]["edge"]["line"], 9);
    assert_eq!(callers["truncated"], false);

    let lib_area = symbol_id(&f, "area", "src/lib.rs").await;
    let callees = json(
        "GET",
        f.url(&format!("/api/code/symbols/{lib_area}/callees")),
    )
    .await;
    assert_eq!(
        callees["rows"][0]["symbol"]["qualified_name"],
        "Circle::area"
    );

    let impact = json(
        "GET",
        f.url(&format!("/api/code/symbols/{area}/impact?depth=2")),
    )
    .await;
    assert_eq!(impact["depth"], 2);
    let paths: Vec<Vec<&str>> = impact["paths"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| {
            assert_eq!(p["certainty"], "certain");
            p["hops"]
                .as_array()
                .unwrap()
                .iter()
                .map(|h| h["symbol"]["qualified_name"].as_str().unwrap())
                .collect()
        })
        .collect();
    assert_eq!(paths, vec![vec!["area"], vec!["area", "helper"]]);

    let shapes = json(
        "GET",
        f.url("/api/code/symbols?kind=module&path=src/shapes.rs"),
    )
    .await;
    let module = shapes["rows"][0]["id"].as_str().unwrap().to_string();
    let importers = json(
        "GET",
        f.url(&format!("/api/code/symbols/{module}/importers")),
    )
    .await;
    assert_eq!(importers["rows"][0]["symbol"]["qualified_name"], "lib");

    let limited = json("GET", f.url("/api/code/symbols?limit=1")).await;
    assert_eq!(limited["rows"].as_array().unwrap().len(), 1);
    assert_eq!(limited["truncated"], true);
}

#[tokio::test]
async fn paths_out_of_the_workspace_are_refused() {
    let _env = ENV.lock().await;
    let f = fixture().await;
    index(&f).await;
    let abs = f.dir.path().join("outside.rs").display().to_string();
    for (path, want) in [
        ("../outside.rs", 403),
        ("src/../../outside.rs", 403),
        (abs.as_str(), 403),
        ("src/escape.rs", 403),
        // Inside the workspace, but not source the index read.
        ("secret.env", 404),
        ("Cargo.toml", 404),
        ("src/missing.rs", 404),
        ("", 400),
    ] {
        let (status, body) = call(
            "GET",
            f.url(&format!("/api/code/file?path={}", urlencode(path))),
        )
        .await;
        assert_eq!(status, want, "{path:?} answered {status}: {body}");
        assert!(
            !body.contains("hunter2") && !body.contains("fn outside"),
            "{body}"
        );
    }
}

fn urlencode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'/' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

#[tokio::test]
async fn a_malformed_symbol_id_is_refused_before_anything_reads_it() {
    let _env = ENV.lock().await;
    let f = fixture().await;
    index(&f).await;
    for bad in [
        "..%2F..%2Fetc%2Fpasswd",
        "ABCDEF0123456789abcdef0123456789",
        "123",
        "0123456789abcdef0123456789abcdeg",
    ] {
        for tail in [
            "",
            "/callers",
            "/callees",
            "/importers",
            "/impact",
            "/diagrams",
        ] {
            let (status, body) =
                call("GET", f.url(&format!("/api/code/symbols/{bad}{tail}"))).await;
            assert_eq!(status, 400, "{bad}{tail}: {body}");
        }
    }
    let unknown = "0".repeat(32);
    let (status, _) = call("GET", f.url(&format!("/api/code/symbols/{unknown}"))).await;
    assert_eq!(status, 404);
    let (status, _) = call("GET", f.url("/api/code/symbols?kind=spaceship")).await;
    assert_eq!(status, 400);
}

#[tokio::test]
async fn with_no_workspace_every_route_says_so() {
    let _env = ENV.lock().await;
    let dir = tempfile::tempdir().unwrap();
    std::env::set_var("ZORP_CODE_DB", dir.path().join("code.db"));
    let addr = spawn(None).await;
    let id = "0".repeat(32);
    for (method, path) in [
        ("POST", "/api/code/index".to_string()),
        ("GET", "/api/code/index/status".to_string()),
        ("GET", "/api/code/files".to_string()),
        ("GET", "/api/code/file?path=src/lib.rs".to_string()),
        ("GET", "/api/code/symbols?q=a".to_string()),
        ("GET", format!("/api/code/symbols/{id}")),
        ("GET", format!("/api/code/symbols/{id}/callers")),
        ("GET", format!("/api/code/symbols/{id}/callees")),
        ("GET", format!("/api/code/symbols/{id}/importers")),
        ("GET", format!("/api/code/symbols/{id}/impact")),
        ("GET", format!("/api/code/symbols/{id}/diagrams")),
        ("GET", "/api/code/diagrams".to_string()),
        ("GET", "/api/code/diagrams/1".to_string()),
        ("GET", "/api/code/search?q=retries".to_string()),
        ("POST", "/api/code/search/index".to_string()),
        ("GET", "/api/code/search/status".to_string()),
    ] {
        let (status, body) = call(method, format!("http://{addr}{path}")).await;
        assert_eq!(status, 409, "{method} {path}: {body}");
        assert_eq!(body, "no workspace chosen");
    }
}

#[tokio::test]
async fn an_index_file_inside_the_workspace_is_refused_before_it_is_made() {
    let _env = ENV.lock().await;
    let f = fixture_with_db(Some(".zorp/code.db")).await;
    let before = tree_hash(&f.root());
    let (status, body) = call("POST", f.url("/api/code/index")).await;
    assert_eq!(status, 409, "{body}");
    assert!(body.contains("inside"), "{body}");
    assert_eq!(before, tree_hash(&f.root()));
    assert!(!f.root().join(".zorp").exists());
}

#[tokio::test]
async fn before_an_index_exists_the_routes_say_so_and_create_nothing() {
    let _env = ENV.lock().await;
    let f = fixture().await;
    let status = json("GET", f.url("/api/code/index/status")).await;
    assert_eq!(status["index"], Value::Null);
    assert_eq!(status["running"], false);
    let (code, body) = call("GET", f.url("/api/code/files")).await;
    assert_eq!(code, 404, "{body}");
    assert!(body.contains("Index"), "{body}");
    assert!(!f.db().exists(), "a read created the index file");
}

#[tokio::test]
async fn the_index_is_listed_with_the_data_and_deleted_on_request() {
    let _env = ENV.lock().await;
    let f = fixture().await;
    index(&f).await;
    let data = json("GET", f.url("/api/data")).await;
    let code = data["files"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["label"] == "code index")
        .unwrap_or_else(|| panic!("{data}"))
        .clone();
    assert_eq!(code["exists"], true);
    assert_eq!(code["env_var"], "ZORP_CODE_DB");
    let before = tree_hash(&f.root());
    let deleted = json("DELETE", f.url("/api/code/index")).await;
    assert!(
        !deleted["removed"].as_array().unwrap().is_empty(),
        "{deleted}"
    );
    assert!(!f.db().exists());
    assert_eq!(before, tree_hash(&f.root()));
}

#[tokio::test]
async fn capabilities_report_code_on() {
    let _env = ENV.lock().await;
    let f = fixture().await;
    let caps = json("GET", f.url("/api/capabilities")).await;
    assert_eq!(caps["code"]["available"], true, "{caps}");
}

#[tokio::test]
async fn diagrams_are_listed_linked_and_say_what_the_code_backs() {
    let _env = ENV.lock().await;
    let f = fixture().await;
    let before = tree_hash(&f.root());
    index(&f).await;

    let list = json("GET", f.url("/api/code/diagrams")).await;
    let rows = list["diagrams"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "{list}");
    let d = &rows[0];
    assert_eq!(d["path"], "docs/arch.md");
    assert_eq!(d["format"], "mermaid");
    assert_eq!(d["start_line"], 4);
    let id = d["id"].as_i64().unwrap();

    let one = json("GET", f.url(&format!("/api/code/diagrams/{id}"))).await;
    let comps = one["components"].as_array().unwrap();
    let circle = comps.iter().find(|c| c["key"] == "c").unwrap();
    assert_eq!(circle["label"], "Circle");
    let link = &circle["links"][0];
    assert_eq!(link["target_kind"], "symbol");
    assert_eq!(link["target_name"], "Circle");
    assert_eq!(link["target_path"], "src/shapes.rs");
    assert_eq!(link["strength"], "exact");
    // Every link is a name match, and the payload says so.
    assert_eq!(link["inferred"], true);
    assert!(link["evidence"].as_str().unwrap().contains("Circle"));
    let shapes = comps.iter().find(|c| c["key"] == "s").unwrap();
    // The file, and not the one-line `mod shapes;` that names it.
    let links = shapes["links"].as_array().unwrap();
    assert_eq!(links.len(), 1, "{shapes}");
    assert_eq!(links[0]["target_kind"], "file");
    assert_eq!(links[0]["target_path"], "src/shapes.rs");
    let db = comps.iter().find(|c| c["key"] == "db").unwrap();
    assert!(db["links"].as_array().unwrap().is_empty());

    let arrows = one["arrows"].as_array().unwrap();
    let draws = arrows.iter().find(|a| a["label"] == "draws").unwrap();
    assert_eq!(draws["support"], "none", "{draws}");
    assert_eq!(draws["forward"]["resolved"], 0);
    let to_db = arrows.iter().find(|a| a["to"] == "db").unwrap();
    assert_eq!(to_db["support"], "unlinked");

    let circle_id = symbol_id(&f, "Circle", "src/shapes.rs").await;
    let mentions = json(
        "GET",
        f.url(&format!("/api/code/symbols/{circle_id}/diagrams")),
    )
    .await;
    let m = mentions["rows"].as_array().unwrap();
    assert!(
        m.iter()
            .any(|r| r["component_key"] == "c" && r["diagram"]["id"] == id),
        "{mentions}"
    );
    assert!(m.iter().all(|r| r["link"]["inferred"] == true));

    // The box can be opened where it is written.
    let source = json("GET", f.url("/api/code/file?path=docs/arch.md")).await;
    assert_eq!(source["text"], ARCH_MD);
    assert_eq!(source["language"], "diagram");
    assert_eq!(source["stale"], false);

    for (bad, want) in [
        ("abc", 400),
        ("..%2Fetc", 400),
        ("-1", 404),
        ("999999", 404),
    ] {
        let (status, body) = call("GET", f.url(&format!("/api/code/diagrams/{bad}"))).await;
        assert_eq!(status, want, "{bad}: {body}");
    }
    assert_eq!(before, tree_hash(&f.root()));
}

// ------------------------------------------------------------ semantic search (#369)

/// An Ollama on loopback that embeds by hashing words, and counts requests.
fn fake_ollama() -> (String, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let count = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counter = count.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut stream = stream;
            let mut buf = Vec::new();
            let mut chunk = [0u8; 4096];
            let body = loop {
                let n = stream.read(&mut chunk).unwrap_or(0);
                if n == 0 {
                    break String::new();
                }
                buf.extend_from_slice(&chunk[..n]);
                if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    let head = String::from_utf8_lossy(&buf[..i]).to_lowercase();
                    let len: usize = head
                        .lines()
                        .find_map(|l| l.strip_prefix("content-length:"))
                        .and_then(|v| v.trim().parse().ok())
                        .unwrap_or(0);
                    while buf.len() < i + 4 + len {
                        let n = stream.read(&mut chunk).unwrap_or(0);
                        if n == 0 {
                            break;
                        }
                        buf.extend_from_slice(&chunk[..n]);
                    }
                    break String::from_utf8_lossy(&buf[i + 4..]).to_string();
                }
            };
            counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let prompt = serde_json::from_str::<Value>(&body)
                .ok()
                .and_then(|v| v["prompt"].as_str().map(str::to_string))
                .unwrap_or_default();
            let mut v = vec![0.0f32; 32];
            for w in prompt
                .split(|c: char| !c.is_alphanumeric())
                .filter(|w| w.len() > 2)
            {
                let h = Sha256::digest(w.to_lowercase().as_bytes());
                v[h[0] as usize % 32] += 1.0;
            }
            let out = serde_json::json!({"embedding": v}).to_string();
            let _ = stream.write_all(
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{out}",
                    out.len()
                )
                .as_bytes(),
            );
        }
    });
    (base, count)
}

/// Press Build and wait for it to finish.
async fn build_semantic(f: &Fixture) -> Value {
    let (status, body) = call("POST", f.url("/api/code/search/index")).await;
    assert_eq!(status, 202, "{body}");
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let s = json("GET", f.url("/api/code/search/status")).await;
        if s["running"] == false && !s["last"].is_null() {
            return s;
        }
        assert!(Instant::now() < deadline, "the build never finished: {s}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn semantic_search_is_built_by_a_person_and_answers_with_places() {
    let _env = ENV.lock().await;
    let f = fixture().await;
    let (base, requests) = fake_ollama();
    std::env::set_var("ZORP_EMBED_URL", &base);
    std::env::set_var("ZORP_EMBED_MODEL", "test-embed");
    let before = tree_hash(&f.root());

    // Nothing to search before a person builds it, and nothing made.
    index(&f).await;
    let (status, body) = call("GET", f.url("/api/code/search?q=area")).await;
    assert_eq!(status, 404, "{body}");
    assert!(!f.dir.path().join("state/code-search.db").exists());
    assert_eq!(requests.load(std::sync::atomic::Ordering::SeqCst), 0);

    let status = build_semantic(&f).await;
    assert_eq!(status["last"]["error"], Value::Null, "{status}");
    let embedded = status["last"]["report"]["embedded"].as_u64().unwrap();
    assert!(embedded > 0, "{status}");
    assert_eq!(status["index"]["embedder"], "ollama/test-embed");
    assert_eq!(status["index"]["units"].as_u64().unwrap(), embedded);

    // A second press with nothing changed sends nothing.
    let sent = requests.load(std::sync::atomic::Ordering::SeqCst);
    let again = build_semantic(&f).await;
    assert_eq!(again["last"]["report"]["embedded"], 0, "{again}");
    assert_eq!(requests.load(std::sync::atomic::Ordering::SeqCst), sent);

    let found = json("GET", f.url("/api/code/search?q=circle%20area&limit=2")).await;
    assert!(
        found["note"]
            .as_str()
            .unwrap()
            .contains("not facts about what calls what"),
        "{found}"
    );
    let rows = found["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 2, "{found}");
    for r in rows {
        assert!(r["path"].as_str().unwrap().starts_with("src/"), "{r}");
        assert!(r["start_line"].as_u64().unwrap() >= 1);
        assert!(r.get("callers").is_none() && r.get("edge").is_none(), "{r}");
    }
    let (status, _) = call("GET", f.url("/api/code/search?q=")).await;
    assert_eq!(status, 400);

    assert_eq!(before, tree_hash(&f.root()));
    std::env::remove_var("ZORP_EMBED_URL");
    std::env::remove_var("ZORP_EMBED_MODEL");
}

#[tokio::test]
async fn an_embedder_off_this_machine_is_refused_before_anything_is_made() {
    let _env = ENV.lock().await;
    let f = fixture().await;
    index(&f).await;
    std::env::set_var("ZORP_EMBED_URL", "http://example.com:11434");
    let (status, body) = call("POST", f.url("/api/code/search/index")).await;
    assert_eq!(status, 409, "{body}");
    assert!(!f.dir.path().join("state/code-search.db").exists());
    let (status, body) = call("GET", f.url("/api/code/search?q=area")).await;
    assert_eq!(status, 409, "{body}");
    std::env::remove_var("ZORP_EMBED_URL");
}
