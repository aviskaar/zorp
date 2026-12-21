//! Which files a refresh looks at, and which it records as problems.
//!
//! The walk honours `.gitignore` and `.ignore` files whether or not the root
//! is a git repository, skips hidden entries and the usual build and
//! environment directories, and never follows a symbolic link. A link whose
//! target leaves the root is recorded as a problem; one that stays inside is
//! skipped quietly, because its target is indexed under its own path.

use crate::{Language, Problem, ProblemKind, MAX_FILE_BYTES};
use std::path::{Path, PathBuf};

/// Directory names never descended into, wherever they sit.
const SKIPPED_DIRS: &[&str] = &[
    "target",
    "node_modules",
    "vendor",
    ".venv",
    "venv",
    "__pycache__",
];

/// One source file the walk found.
pub struct Found {
    pub abs: PathBuf,
    pub rel: String,
    pub language: Language,
}

/// A Rust crate found by reading a `Cargo.toml` as text.
pub struct Manifest {
    /// The directory holding it, relative to the root; empty for the root.
    pub dir: String,
    /// `[package] name`, or `None` for a workspace manifest with no package.
    pub name: Option<String>,
}

pub struct Walked {
    pub files: Vec<Found>,
    /// Files that can hold diagrams: `.mmd`, `.puml`, Markdown (#367).
    pub diagrams: Vec<(PathBuf, String)>,
    pub problems: Vec<Problem>,
    pub manifests: Vec<Manifest>,
}

pub fn walk(root: &Path) -> Walked {
    let mut files = Vec::new();
    let mut problems = Vec::new();
    let mut manifests = Vec::new();
    let mut diagrams = Vec::new();
    let walker = ignore::WalkBuilder::new(root)
        .hidden(true)
        .git_ignore(true)
        .git_exclude(true)
        .git_global(false)
        .require_git(false)
        .follow_links(false)
        .filter_entry(|e| {
            !(e.file_type().is_some_and(|t| t.is_dir())
                && e.file_name()
                    .to_str()
                    .is_some_and(|n| SKIPPED_DIRS.contains(&n)))
        })
        .build();
    for entry in walker {
        let entry = match entry {
            Ok(e) => e,
            Err(e) => {
                if let Some(path) = error_path(&e) {
                    problems.push(Problem {
                        path: relative(root, &path),
                        kind: ProblemKind::Unreadable,
                        detail: e.to_string(),
                    });
                }
                continue;
            }
        };
        if entry.depth() == 0 {
            continue;
        }
        let path = entry.path();
        let Some(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_symlink() {
            match path.canonicalize() {
                Ok(target) if target.starts_with(root) => {}
                Ok(_) => problems.push(Problem {
                    path: relative(root, path),
                    kind: ProblemKind::SymlinkOutside,
                    detail: "a symbolic link whose target is outside the root; not followed"
                        .to_string(),
                }),
                Err(e) => problems.push(Problem {
                    path: relative(root, path),
                    kind: ProblemKind::Unreadable,
                    detail: format!("a symbolic link that does not resolve: {e}"),
                }),
            }
            continue;
        }
        if !file_type.is_file() {
            continue;
        }
        if entry.file_name() == "Cargo.toml" {
            if let Read::Text(text) = read(path) {
                let dir = path.parent().map(|d| relative(root, d)).unwrap_or_default();
                manifests.push(Manifest {
                    dir,
                    name: package_name(&text),
                });
            }
            continue;
        }
        if entry
            .file_name()
            .to_str()
            .is_some_and(crate::diagram::is_diagram_file)
        {
            diagrams.push((path.to_path_buf(), relative(root, path)));
            continue;
        }
        let Some(language) = path
            .extension()
            .and_then(|e| e.to_str())
            .and_then(Language::from_extension)
        else {
            continue;
        };
        files.push(Found {
            abs: path.to_path_buf(),
            rel: relative(root, path),
            language,
        });
    }
    files.sort_by(|a, b| a.rel.cmp(&b.rel));
    problems.sort_by(|a, b| a.path.cmp(&b.path));
    manifests.sort_by(|a, b| a.dir.cmp(&b.dir));
    diagrams.sort_by(|a, b| a.1.cmp(&b.1));
    Walked {
        files,
        diagrams,
        problems,
        manifests,
    }
}

/// `name` under `[package]`, read as text. Nothing is run: not cargo, not
/// a build script, not a TOML parser that could be asked to do more.
pub fn package_name(text: &str) -> Option<String> {
    let mut in_package = false;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_package = line == "[package]";
            continue;
        }
        if !in_package {
            continue;
        }
        let Some(rest) = line.strip_prefix("name") else {
            continue;
        };
        let Some(value) = rest.trim_start().strip_prefix('=') else {
            continue;
        };
        let value = value.trim().trim_matches('"').trim_matches('\'');
        if !value.is_empty()
            && value
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        {
            return Some(value.to_string());
        }
    }
    None
}

/// What reading one found file gave.
pub enum Read {
    Text(String),
    Problem(ProblemKind, String),
}

pub fn read(path: &Path) -> Read {
    match std::fs::symlink_metadata(path) {
        Ok(m) if m.len() > MAX_FILE_BYTES => {
            return Read::Problem(
                ProblemKind::TooLarge,
                format!(
                    "{} bytes, over the {MAX_FILE_BYTES} byte limit; not parsed",
                    m.len()
                ),
            )
        }
        Ok(_) => {}
        Err(e) => return Read::Problem(ProblemKind::Unreadable, e.to_string()),
    }
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) => return Read::Problem(ProblemKind::Unreadable, e.to_string()),
    };
    match String::from_utf8(bytes) {
        Ok(s) => Read::Text(s),
        Err(_) => Read::Problem(ProblemKind::NotUtf8, "not valid UTF-8; not parsed".into()),
    }
}

/// A path relative to the root, with forward slashes.
pub fn relative(root: &Path, path: &Path) -> String {
    let rel = path.strip_prefix(root).unwrap_or(path);
    rel.components()
        .map(|c| c.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

fn error_path(e: &ignore::Error) -> Option<PathBuf> {
    match e {
        ignore::Error::WithPath { path, .. } => Some(path.clone()),
        ignore::Error::WithDepth { err, .. } => error_path(err),
        ignore::Error::WithLineNumber { err, .. } => error_path(err),
        _ => None,
    }
}
