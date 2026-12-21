//! Index a directory and print what it took.
//!
//! `cargo run --release -p zorp-code-intel --example index_tree -- <root> <index.db>`
//!
//! Runs a full refresh, then a second one that should find nothing changed.

use std::path::PathBuf;
use std::time::Instant;
use zorp_code_intel::Index;

fn main() {
    let mut args = std::env::args().skip(1);
    let (Some(root), Some(db)) = (args.next(), args.next()) else {
        eprintln!("usage: index_tree <root> <index.db>");
        std::process::exit(2);
    };
    let (root, db) = (PathBuf::from(root), PathBuf::from(db));
    let mut index = Index::open(&db).unwrap_or_else(|e| panic!("{e}"));
    for pass in ["first", "second"] {
        let t = Instant::now();
        let report = index
            .refresh(&root, |_| {})
            .unwrap_or_else(|e| panic!("{e}"));
        println!("{pass}: {:?} in {:.3}s", report, t.elapsed().as_secs_f64());
    }
    let status = index.status(&root).unwrap().unwrap();
    println!(
        "files {} symbols {} raw edges {} edges {} problems {}",
        status.files, status.symbols, status.raw_edges, status.edges, status.problems
    );
}
