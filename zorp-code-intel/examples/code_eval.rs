//! Measure the code index instead of assuming (#371, ADR 0154).
//!
//! `cargo run --release -p zorp-code-intel --example code_eval -- accuracy <fixtures>`
//! `cargo run --release -p zorp-code-intel --example code_eval -- perf <root> [<edit-file>]`
//!
//! `accuracy` reads every fixture directory under `<fixtures>`: source files
//! plus an `expected.txt` of hand-labelled calls, one per line,
//!
//! ```text
//! <caller path> <caller qualified name> -> <callee path> <callee qualified name>
//! ```
//!
//! and compares them with the callers the index reports. A resolved edge
//! that matches a label is a true positive, a resolved edge that matches
//! none is a false positive, and a label no resolved edge matches is a
//! false negative. Unresolved edges are counted on their own and never
//! scored as found: an unresolved candidate that happens to be right is
//! reported as "possible", because that is all the index claims for it.
//!
//! A fixture may also hold a `diagrams.txt`, which labels what each box in
//! its diagrams is in the code and what each arrow's support should be (the
//! format is in `rust-shop/diagrams.txt`). Links are scored like calls, and
//! arrows by whether the index reports the labelled support, with a column
//! of its own for an arrow reported `found` that was not labelled so: that
//! would be a diagram's claim shown as backed by code that does not back it.
//!
//! `perf` copies `<root>` into a temporary directory, so the tree it times
//! is never the one a person is working in, and reports a full index, a
//! refresh with nothing changed, a refresh after appending one line to
//! `<edit-file>` (a path relative to the root), peak resident memory, and
//! whether the copy is byte identical before and after indexing.
//!
//! `diagrams` indexes a copy of `<root>` and prints every diagram it found,
//! what each box was linked to and what the graph says about each arrow, so
//! the links on a real tree can be read by hand.
//!
//! Gates nothing, like `bench`: it prints a table and the numbers go in the
//! ADR by hand.

use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::Instant;
use zorp_code_intel::{Index, Resolution, SymbolQuery};

type Call = (String, String, String, String);

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("accuracy") if args.len() == 2 => accuracy(Path::new(&args[1])),
        Some("diagrams") if args.len() == 2 => list_diagrams(Path::new(&args[1])),
        Some("perf") if args.len() >= 2 => {
            perf(Path::new(&args[1]), args.get(2).map(String::as_str))
        }
        _ => {
            eprintln!(
                "usage: code_eval accuracy <fixtures> | code_eval perf <root> [<edit-file>] \
                 | code_eval diagrams <root>"
            );
            std::process::exit(2);
        }
    }
}

fn read_expected(path: &Path) -> BTreeSet<Call> {
    let text = std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let mut out = BTreeSet::new();
    for (n, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (from, to) = line
            .split_once("->")
            .unwrap_or_else(|| panic!("{}:{}: no ->", path.display(), n + 1));
        let mut f = from.split_whitespace();
        let mut t = to.split_whitespace();
        let call = (
            f.next().expect("caller path").to_string(),
            f.next().expect("caller name").to_string(),
            t.next().expect("callee path").to_string(),
            t.next().expect("callee name").to_string(),
        );
        out.insert(call);
    }
    out
}

#[derive(Default)]
struct Score {
    tp: usize,
    fp: usize,
    fn_: usize,
    unresolved: usize,
    possible: usize,
}

impl Score {
    fn precision(&self) -> f64 {
        ratio(self.tp, self.tp + self.fp)
    }
    fn recall(&self) -> f64 {
        ratio(self.tp, self.tp + self.fn_)
    }
}

fn ratio(a: usize, b: usize) -> f64 {
    if b == 0 {
        f64::NAN
    } else {
        a as f64 / b as f64
    }
}

fn accuracy(fixtures: &Path) {
    let mut by_language: BTreeMap<String, Score> = BTreeMap::new();
    let mut diagrams = DiagramScore::default();
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(fixtures)
        .unwrap_or_else(|e| panic!("{}: {e}", fixtures.display()))
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.join("expected.txt").is_file())
        .collect();
    dirs.sort();
    assert!(
        !dirs.is_empty(),
        "no fixture with an expected.txt under {}",
        fixtures.display()
    );
    for dir in dirs {
        let language = dir
            .file_name()
            .unwrap()
            .to_string_lossy()
            .split('-')
            .next()
            .unwrap()
            .to_string();
        let expected = read_expected(&dir.join("expected.txt"));
        let state = tempfile_dir();
        let db = state.join("code.db");
        let before = tree_hash(&dir);
        let mut index = Index::open(&db).unwrap();
        index.refresh(&dir, |_| {}).unwrap();

        let mut resolved: BTreeSet<Call> = BTreeSet::new();
        let mut unresolved: BTreeSet<Call> = BTreeSet::new();
        let all = index
            .symbols(
                &dir,
                &SymbolQuery {
                    limit: Some(100_000),
                    ..Default::default()
                },
            )
            .unwrap();
        for callee in &all.rows {
            let callers = index.callers(&callee.id, Some(100_000)).unwrap();
            for link in callers.rows {
                if link.edge.kind.as_str() == "import" {
                    continue;
                }
                let Some(from) = index.symbol(&link.edge.from).unwrap() else {
                    continue;
                };
                let call = (
                    from.path.clone(),
                    from.qualified_name.clone(),
                    callee.path.clone(),
                    callee.qualified_name.clone(),
                );
                match link.edge.resolution {
                    Resolution::Resolved => resolved.insert(call),
                    Resolution::Unresolved => unresolved.insert(call),
                };
            }
        }
        let diagram_misses = if dir.join("diagrams.txt").is_file() {
            score_diagrams(&index, &dir, &mut diagrams)
        } else {
            Vec::new()
        };
        // Indexing and every query above are the flow; none may write here.
        assert_eq!(
            tree_hash(&dir),
            before,
            "{} changed while indexing or reading",
            dir.display()
        );
        let score = by_language.entry(language).or_default();
        let mut misses = Vec::new();
        for call in &resolved {
            if expected.contains(call) {
                score.tp += 1;
            } else {
                score.fp += 1;
                misses.push(format!("  false positive: {call:?}"));
            }
        }
        for call in &expected {
            if !resolved.contains(call) {
                score.fn_ += 1;
                let note = if unresolved.contains(call) {
                    " (present as unresolved)"
                } else {
                    ""
                };
                misses.push(format!("  false negative{note}: {call:?}"));
            }
        }
        score.unresolved += unresolved.len();
        score.possible += unresolved.iter().filter(|c| expected.contains(*c)).count();
        println!("{}", dir.display());
        for m in misses.into_iter().chain(diagram_misses) {
            println!("{m}");
        }
        let _ = std::fs::remove_dir_all(&state);
    }
    println!();
    println!("| language | resolved TP | FP | FN | precision | recall | unresolved candidates | of which right |");
    println!("|---|---|---|---|---|---|---|---|");
    for (language, s) in &by_language {
        println!(
            "| {language} | {} | {} | {} | {:.2} | {:.2} | {} | {} |",
            s.tp,
            s.fp,
            s.fn_,
            s.precision(),
            s.recall(),
            s.unresolved,
            s.possible
        );
    }
    if diagrams.arrows + diagrams.link_tp + diagrams.link_fn > 0 {
        let d = &diagrams;
        println!();
        println!("| diagram links right | wrong | missed | precision | recall | arrows agreeing | found when labelled found | found when not |");
        println!("|---|---|---|---|---|---|---|---|");
        println!(
            "| {} | {} | {} | {:.2} | {:.2} | {} of {} | {} of {} | {} |",
            d.link_tp,
            d.link_fp,
            d.link_fn,
            ratio(d.link_tp, d.link_tp + d.link_fp),
            ratio(d.link_tp, d.link_tp + d.link_fn),
            d.arrows_agree,
            d.arrows,
            d.found_right,
            d.found_labelled,
            d.found_wrong,
        );
    }
}

/// Diagram links and arrows against `diagrams.txt` (#367).
#[derive(Default)]
struct DiagramScore {
    link_tp: usize,
    link_fp: usize,
    link_fn: usize,
    arrows: usize,
    arrows_agree: usize,
    /// Arrows labelled `found` that the index called `found`.
    found_right: usize,
    found_labelled: usize,
    /// Arrows the index called `found` that were not labelled `found`. The
    /// one number that would mean a diagram claim was shown as backed when
    /// the code does not back it.
    found_wrong: usize,
}

type DiagramLinkLabel = (String, String, String, String, String);

fn score_diagrams(index: &Index, dir: &Path, score: &mut DiagramScore) -> Vec<String> {
    let path = dir.join("diagrams.txt");
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let mut links: BTreeSet<DiagramLinkLabel> = BTreeSet::new();
    let mut arrows: BTreeMap<(String, String, String), String> = BTreeMap::new();
    for (n, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let w: Vec<&str> = line.split_whitespace().collect();
        let at = || format!("{}:{}", path.display(), n + 1);
        match w.as_slice() {
            ["link", file, key, kind, target, rest @ ..] if rest.len() <= 1 => {
                links.insert((
                    file.to_string(),
                    key.to_string(),
                    kind.to_string(),
                    target.to_string(),
                    rest.first().map(|s| s.to_string()).unwrap_or_default(),
                ));
            }
            ["none", _, _] => {}
            ["arrow", file, from, to, support] => {
                arrows.insert(
                    (file.to_string(), from.to_string(), to.to_string()),
                    support.to_string(),
                );
            }
            _ => panic!("{}: not a link, none or arrow line", at()),
        }
    }
    let mut got_links: BTreeSet<DiagramLinkLabel> = BTreeSet::new();
    let mut got_arrows: BTreeMap<(String, String, String), String> = BTreeMap::new();
    for summary in index.diagrams(dir).unwrap() {
        let d = index.diagram(dir, summary.id).unwrap().unwrap();
        for c in &d.components {
            for l in &c.links {
                let kind = l.target_kind.as_str();
                let name = if kind == "symbol" {
                    l.target_name.clone()
                } else {
                    String::new()
                };
                let target = l.target_path.trim_end_matches('/').to_string();
                got_links.insert((
                    d.summary.path.clone(),
                    c.key.clone(),
                    kind.into(),
                    target,
                    name,
                ));
            }
        }
        for a in &d.arrows {
            got_arrows.insert(
                (d.summary.path.clone(), a.from.clone(), a.to.clone()),
                a.support.as_str().to_string(),
            );
        }
    }
    let mut misses = Vec::new();
    for l in &got_links {
        if links.contains(l) {
            score.link_tp += 1;
        } else {
            score.link_fp += 1;
            misses.push(format!("  diagram link false positive: {l:?}"));
        }
    }
    for l in &links {
        if !got_links.contains(l) {
            score.link_fn += 1;
            misses.push(format!("  diagram link false negative: {l:?}"));
        }
    }
    for (key, want) in &arrows {
        let got = got_arrows.get(key).map(String::as_str).unwrap_or("missing");
        score.arrows += 1;
        if got == want {
            score.arrows_agree += 1;
        } else {
            misses.push(format!(
                "  arrow {key:?}: labelled {want}, index says {got}"
            ));
        }
        if want == "found" {
            score.found_labelled += 1;
            if got == "found" {
                score.found_right += 1;
            }
        } else if got == "found" {
            score.found_wrong += 1;
        }
    }
    misses
}

fn list_diagrams(root: &Path) {
    let state = tempfile_dir();
    let copy = state.join("tree");
    copy_tree(root, &copy);
    let mut index = Index::open(&state.join("code.db")).unwrap();
    index.refresh(&copy, |_| {}).unwrap();
    for summary in index.diagrams(&copy).unwrap() {
        let d = index.diagram(&copy, summary.id).unwrap().unwrap();
        println!(
            "{}:{} {} {}",
            d.summary.path,
            d.summary.start_line,
            d.summary.format.as_str(),
            d.summary.kind
        );
        for c in &d.components {
            let links: Vec<String> = c
                .links
                .iter()
                .map(|l| {
                    format!(
                        "{} {} {} ({})",
                        l.target_kind.as_str(),
                        l.target_name,
                        l.target_path,
                        l.strength.as_str()
                    )
                })
                .collect();
            println!(
                "  box {:?} -> {}",
                c.label,
                if links.is_empty() {
                    "nothing".into()
                } else {
                    links.join("; ")
                }
            );
        }
        for a in &d.arrows {
            println!(
                "  arrow {} -> {}: {} (resolved {}+{}, unresolved {}+{})",
                a.from,
                a.to,
                a.support.as_str(),
                a.forward.resolved,
                a.backward.resolved,
                a.forward.unresolved,
                a.backward.unresolved
            );
        }
    }
    let _ = std::fs::remove_dir_all(&state);
}

fn perf(root: &Path, edit: Option<&str>) {
    let state = tempfile_dir();
    let copy = state.join("tree");
    copy_tree(root, &copy);
    let db = state.join("code.db");
    let before = tree_hash(&copy);

    let t = Instant::now();
    let mut index = Index::open(&db).unwrap();
    let full = index.refresh(&copy, |_| {}).unwrap();
    let full_s = t.elapsed().as_secs_f64();
    let t = Instant::now();
    let again = index.refresh(&copy, |_| {}).unwrap();
    let again_s = t.elapsed().as_secs_f64();
    let untouched = tree_hash(&copy) == before;

    let mut edit_s = None;
    if let Some(rel) = edit {
        let file = copy.join(rel);
        let mut text = std::fs::read_to_string(&file).unwrap_or_else(|e| panic!("{rel}: {e}"));
        text.push_str("\n// edited by code_eval\n");
        std::fs::write(&file, text).unwrap();
        let t = Instant::now();
        let report = index.refresh(&copy, |_| {}).unwrap();
        assert_eq!(
            report.indexed, 1,
            "the one-file edit reindexed {}",
            report.indexed
        );
        edit_s = Some(t.elapsed().as_secs_f64());
    }
    let status = index.status(&copy).unwrap().unwrap();
    println!("| tree | files | symbols | edges | diagrams | full index | unchanged | one-file edit | peak RSS | tree untouched |");
    println!("|---|---|---|---|---|---|---|---|---|---|");
    println!(
        "| {} | {} | {} | {} | {} | {:.2} s | {:.3} s | {} | {} | {} |",
        root.file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default(),
        status.files,
        status.symbols,
        status.edges,
        status.diagrams,
        full_s,
        again_s,
        edit_s
            .map(|s| format!("{s:.2} s"))
            .unwrap_or_else(|| "not run".into()),
        peak_rss().unwrap_or_else(|| "unknown".into()),
        if untouched { "yes" } else { "NO" },
    );
    let _ = (full, again);
    let _ = std::fs::remove_dir_all(&state);
}

/// `VmHWM` from `/proc/self/status`, the peak resident set. Linux only.
fn peak_rss() -> Option<String> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let line = status.lines().find(|l| l.starts_with("VmHWM:"))?;
    let kb: f64 = line.split_whitespace().nth(1)?.parse().ok()?;
    Some(format!("{:.0} MB", kb / 1024.0))
}

fn tempfile_dir() -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "zorp-code-eval-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Copy the files a walk would see. Symlinks are not followed, and `.git`
/// and `target` are skipped because they are large and never indexed.
fn copy_tree(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let name = entry.file_name();
        if [".git", "target", "node_modules"]
            .iter()
            .any(|s| name == *s)
        {
            continue;
        }
        let kind = entry.file_type().unwrap();
        let (src, dst) = (entry.path(), to.join(&name));
        if kind.is_dir() {
            copy_tree(&src, &dst);
        } else if kind.is_file() {
            std::fs::copy(&src, &dst).unwrap();
        }
    }
}

fn tree_hash(root: &Path) -> BTreeMap<PathBuf, String> {
    let mut out = BTreeMap::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for e in std::fs::read_dir(&dir).unwrap() {
            let e = e.unwrap();
            let p = e.path();
            let kind = e.file_type().unwrap();
            if kind.is_dir() {
                stack.push(p.clone());
                out.insert(p, "dir".into());
            } else if kind.is_symlink() {
                out.insert(p.clone(), format!("link {:?}", std::fs::read_link(&p).ok()));
            } else {
                out.insert(
                    p.clone(),
                    format!("{:x}", Sha256::digest(std::fs::read(&p).unwrap())),
                );
            }
        }
    }
    out
}
