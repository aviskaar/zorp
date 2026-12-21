//! Semantic search over a fixture workspace, against a stand-in Ollama on
//! loopback (#369).
//!
//! Every embedding request in this file goes to a socket this file opened,
//! and the ones that must not happen are counted at a canary rather than
//! inferred from an error, because a failed request and a request never
//! made look the same from the caller's side.

use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;
use zorp_code_intel::{Index, UnitKind};
use zorp_code_search::{EmbedError, Error, OllamaEmbedder, SemanticIndex};

// ------------------------------------------------------------ fixture

const LIB_RS: &str = r#"mod net;

/// Read the settings file.
pub fn parse_config(text: &str) -> Vec<String> {
    text.lines().map(str::to_string).collect()
}
"#;

const NET_RS: &str = r#"/// Send again after a pause when the server says it is busy.
pub fn retry_with_backoff(attempts: u32) -> u32 {
    let mut waited = 0;
    for attempt in 0..attempts {
        waited += backoff_delay(attempt);
    }
    waited
}

fn backoff_delay(attempt: u32) -> u32 {
    2u32.pow(attempt)
}
"#;

const README: &str =
    "# Shop\n\nA small service.\n\n## Retries\n\nBusy servers are retried with backoff.\n";

struct Fixture {
    dir: tempfile::TempDir,
    code: Index,
}

impl Fixture {
    fn root(&self) -> PathBuf {
        self.dir.path().join("repo")
    }
    fn db(&self) -> PathBuf {
        self.dir.path().join("code-search.db")
    }
    fn reindex(&mut self) {
        let root = self.root();
        self.code.refresh(&root, |_| {}).unwrap();
    }
}

fn write(root: &Path, rel: &str, body: &str) {
    let p = root.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, body).unwrap();
}

fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("repo");
    write(&root, "Cargo.toml", "[package]\nname = \"shop\"\n");
    write(&root, "src/lib.rs", LIB_RS);
    write(&root, "src/net.rs", NET_RS);
    write(&root, "README.md", README);
    let mut code = Index::open(&dir.path().join("code.db")).unwrap();
    code.refresh(&root, |_| {}).unwrap();
    Fixture { dir, code }
}

fn tree_hash(root: &Path) -> BTreeMap<PathBuf, String> {
    let mut out = BTreeMap::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for e in std::fs::read_dir(&dir).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                stack.push(p);
            } else {
                let h = format!("{:x}", Sha256::digest(std::fs::read(&p).unwrap()));
                out.insert(p, h);
            }
        }
    }
    out
}

// ------------------------------------------------------------ stand-ins

/// An Ollama on loopback that embeds by hashing words into buckets, so text
/// that shares words is similar, and counts every request it answers.
struct FakeOllama {
    base: String,
    requests: Arc<AtomicUsize>,
    prompts: Arc<Mutex<Vec<String>>>,
}

const DIMS: usize = 64;

fn bag_of_words(text: &str) -> Vec<f32> {
    let mut v = vec![0.0f32; DIMS];
    for word in text
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.len() > 2)
    {
        let w = word.to_lowercase();
        // Crude stemming so "retries" and "retry" meet.
        let w = w.trim_end_matches("ies").trim_end_matches('s').to_string();
        let h = Sha256::digest(w.as_bytes());
        v[h[0] as usize % DIMS] += 1.0;
    }
    v
}

impl FakeOllama {
    fn start() -> FakeOllama {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let requests = Arc::new(AtomicUsize::new(0));
        let prompts = Arc::new(Mutex::new(Vec::new()));
        let (count, seen) = (Arc::clone(&requests), Arc::clone(&prompts));
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut stream = stream;
                let body = read_body(&mut stream);
                let prompt = serde_json::from_str::<serde_json::Value>(&body)
                    .ok()
                    .and_then(|v| v["prompt"].as_str().map(str::to_string))
                    .unwrap_or_default();
                count.fetch_add(1, Ordering::SeqCst);
                seen.lock().unwrap().push(prompt.clone());
                let out = serde_json::json!({"embedding": bag_of_words(&prompt)}).to_string();
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{out}",
                    out.len()
                );
                let _ = stream.write_all(response.as_bytes());
                let _ = stream.shutdown(std::net::Shutdown::Write);
            }
        });
        FakeOllama {
            base,
            requests,
            prompts,
        }
    }

    fn embedder(&self, model: &str) -> OllamaEmbedder {
        OllamaEmbedder::at(&self.base, model).unwrap()
    }

    fn requests(&self) -> usize {
        self.requests.load(Ordering::SeqCst)
    }
}

/// A socket that must never be connected to.
struct Canary {
    base: String,
    hits: Arc<AtomicUsize>,
}

impl Canary {
    fn new() -> Canary {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let hits = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&hits);
        thread::spawn(move || {
            for stream in listener.incoming() {
                counter.fetch_add(1, Ordering::SeqCst);
                if let Ok(s) = stream {
                    let _ = s.shutdown(std::net::Shutdown::Both);
                }
            }
        });
        Canary { base, hits }
    }

    fn hits(&self) -> usize {
        thread::sleep(Duration::from_millis(150));
        self.hits.load(Ordering::SeqCst)
    }
}

/// A loopback server that answers every request with a redirect.
fn redirector(location: &str) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let response = format!(
        "HTTP/1.1 302 Found\r\nLocation: {location}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
    );
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut stream = stream;
            read_body(&mut stream);
            let _ = stream.write_all(response.as_bytes());
            let _ = stream.shutdown(std::net::Shutdown::Write);
        }
    });
    base
}

fn read_body(stream: &mut TcpStream) -> String {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        let n = stream.read(&mut chunk).unwrap_or(0);
        if n == 0 {
            return String::new();
        }
        buf.extend_from_slice(&chunk[..n]);
        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&buf[..i]).to_string();
            let len = head
                .lines()
                .find_map(|l| {
                    let (k, v) = l.split_once(':')?;
                    k.trim()
                        .eq_ignore_ascii_case("content-length")
                        .then(|| v.trim().parse::<usize>().ok())
                        .flatten()
                })
                .unwrap_or(0);
            while buf.len() < i + 4 + len {
                let n = stream.read(&mut chunk).unwrap_or(0);
                if n == 0 {
                    break;
                }
                buf.extend_from_slice(&chunk[..n]);
            }
            return String::from_utf8_lossy(&buf[i + 4..]).to_string();
        }
    }
}

// ------------------------------------------------------------ tests

#[test]
fn units_are_symbols_and_doc_sections() {
    let f = fixture();
    let units = f.code.units(&f.root()).unwrap();
    let mut got: Vec<(&str, &str, &str)> = units
        .units
        .iter()
        .map(|u| (u.kind.as_str(), u.path.as_str(), u.title.as_str()))
        .collect();
    got.sort();
    assert_eq!(
        got,
        vec![
            ("doc", "README.md", "Retries"),
            ("doc", "README.md", "Shop"),
            ("symbol", "src/lib.rs", "parse_config"),
            ("symbol", "src/net.rs", "backoff_delay"),
            ("symbol", "src/net.rs", "retry_with_backoff"),
        ]
    );
    let retry = units
        .units
        .iter()
        .find(|u| u.title == "retry_with_backoff")
        .unwrap();
    assert!(retry.symbol_id.is_some());
    assert_eq!((retry.start_line, retry.end_line), (2, 8));
    assert!(retry.text.contains("waited += backoff_delay(attempt);"));
}

#[test]
fn a_search_finds_the_code_by_meaning_and_says_only_where() {
    let f = fixture();
    let ollama = FakeOllama::start();
    let embedder = ollama.embedder("nomic-embed-text");
    let mut index = SemanticIndex::open(&f.db()).unwrap();
    index
        .refresh(&f.code, &f.root(), &embedder, |_| {})
        .unwrap();

    let hits = index
        .search(&f.root(), "where do we retry with backoff?", &embedder, 3)
        .unwrap();
    assert_eq!(hits.len(), 3);
    let best = &hits[0];
    assert_eq!(best.title, "retry_with_backoff", "{hits:?}");
    assert_eq!(best.kind, UnitKind::Symbol);
    assert_eq!((best.path.as_str(), best.start_line), ("src/net.rs", 2));
    assert!(hits.windows(2).all(|w| w[0].score >= w[1].score));
    // The doc section about retries is found as a doc, with no symbol.
    let doc = hits.iter().find(|h| h.kind == UnitKind::Doc).unwrap();
    assert_eq!(doc.title, "Retries");
    assert_eq!(doc.symbol_id, None);
}

#[test]
fn only_what_changed_is_embedded_again() {
    let mut f = fixture();
    let ollama = FakeOllama::start();
    let embedder = ollama.embedder("nomic-embed-text");
    let mut index = SemanticIndex::open(&f.db()).unwrap();

    let first = index
        .refresh(&f.code, &f.root(), &embedder, |_| {})
        .unwrap();
    assert_eq!((first.units, first.embedded, first.unchanged), (5, 5, 0));
    assert_eq!(ollama.requests(), 5);

    let again = index
        .refresh(&f.code, &f.root(), &embedder, |_| {})
        .unwrap();
    assert_eq!((again.embedded, again.unchanged, again.removed), (0, 5, 0));
    assert_eq!(ollama.requests(), 5, "an unchanged unit was sent again");

    // A line added above every function moves them all and changes none.
    write(&f.root(), "src/net.rs", &format!("// moved\n{NET_RS}"));
    f.reindex();
    let moved = index
        .refresh(&f.code, &f.root(), &embedder, |_| {})
        .unwrap();
    assert_eq!(moved.embedded, 0);
    assert_eq!(ollama.requests(), 5);
    let hit = index
        .search(&f.root(), "retry backoff", &embedder, 10)
        .unwrap()
        .into_iter()
        .find(|h| h.title == "retry_with_backoff")
        .unwrap();
    assert_eq!(hit.start_line, 3, "the moved function kept its old line");

    // One body edited: that unit, and only that one.
    let edited = format!("// moved\n{NET_RS}").replace("2u32.pow(attempt)", "3u32.pow(attempt)");
    write(&f.root(), "src/net.rs", &edited);
    f.reindex();
    let before = ollama.requests();
    let one = index
        .refresh(&f.code, &f.root(), &embedder, |_| {})
        .unwrap();
    assert_eq!((one.embedded, one.unchanged), (1, 4));
    assert_eq!(ollama.requests(), before + 1);
    let prompts = ollama.prompts.lock().unwrap();
    assert!(prompts.last().unwrap().contains("3u32.pow(attempt)"));
    drop(prompts);

    // A function deleted is a unit removed.
    write(&f.root(), "src/lib.rs", "mod net;\n");
    f.reindex();
    let gone = index
        .refresh(&f.code, &f.root(), &embedder, |_| {})
        .unwrap();
    assert_eq!((gone.removed, gone.embedded), (1, 0));
    assert_eq!(index.status(&f.root()).unwrap().unwrap().units, 4);
}

#[test]
fn another_model_rebuilds_and_a_query_from_the_wrong_one_is_refused() {
    let f = fixture();
    let ollama = FakeOllama::start();
    let mut index = SemanticIndex::open(&f.db()).unwrap();
    index
        .refresh(&f.code, &f.root(), &ollama.embedder("model-a"), |_| {})
        .unwrap();
    let err = index
        .search(&f.root(), "retry", &ollama.embedder("model-b"), 5)
        .unwrap_err();
    assert!(matches!(err, Error::OtherModel { .. }), "{err:?}");
    let rebuilt = index
        .refresh(&f.code, &f.root(), &ollama.embedder("model-b"), |_| {})
        .unwrap();
    assert_eq!(rebuilt.embedded, 5);
}

#[test]
fn code_text_is_not_sent_off_this_machine_through_a_redirect() {
    let f = fixture();
    let canary = Canary::new();
    let base = redirector(&format!("{}/api/embeddings", canary.base));
    let embedder = OllamaEmbedder::at(&base, "nomic-embed-text").unwrap();
    let mut index = SemanticIndex::open(&f.db()).unwrap();
    let err = index
        .refresh(&f.code, &f.root(), &embedder, |_| {})
        .unwrap_err();
    assert_eq!(canary.hits(), 0, "the redirect target was contacted");
    assert!(
        matches!(err, Error::Embed(EmbedError::Redirected { .. })),
        "{err:?}"
    );
    assert_eq!(index.status(&f.root()).unwrap().unwrap().units, 0);
}

#[test]
fn an_embedder_off_this_machine_is_refused_before_anything_is_sent() {
    for url in [
        "http://example.com:11434",
        "https://api.openai.com/v1",
        "http://10.0.0.8:11434",
    ] {
        let err = OllamaEmbedder::at(url, "nomic-embed-text").unwrap_err();
        assert!(matches!(err, EmbedError::OffDevice(_)), "{url}: {err:?}");
    }
}

#[test]
fn building_and_searching_leave_the_tree_as_it_was() {
    let f = fixture();
    let before = tree_hash(&f.root());
    let ollama = FakeOllama::start();
    let embedder = ollama.embedder("nomic-embed-text");
    let mut index = SemanticIndex::open(&f.db()).unwrap();
    index
        .refresh(&f.code, &f.root(), &embedder, |_| {})
        .unwrap();
    index.search(&f.root(), "config", &embedder, 5).unwrap();
    assert_eq!(before, tree_hash(&f.root()));
}

/// A backstop: the route checks the location before the file is made, and
/// this holds if a caller forgets. Opening the file here has already
/// written into the tree, which is why the route's check comes first.
#[test]
fn nothing_is_embedded_for_a_workspace_that_holds_the_index_file() {
    let f = fixture();
    let ollama = FakeOllama::start();
    let inside = f.root().join("code-search.db");
    let mut index = SemanticIndex::open(&inside).unwrap();
    let err = index
        .refresh(&f.code, &f.root(), &ollama.embedder("m"), |_| {})
        .unwrap_err();
    assert!(err.to_string().contains("inside"), "{err}");
    assert_eq!(ollama.requests(), 0);
}
