//! Diagram components linked to code by name (#367).
//!
//! A link is a claim that a box in a diagram and a thing in the code have
//! the same name. It is computed here, in code, from the component's key
//! and label and the names the index already holds, and it carries the
//! evidence: which name matched which, and how strongly. It is never a
//! dependency. Whether the code really connects two linked components is a
//! separate question, answered from the call and import graph
//! (`Index::diagram`), and shown separately.

/// How closely a component's name matches a code name.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Strength {
    /// One word of a multi-word component name is missing from the code
    /// name, or the reverse: `Session Store` and `SessionStoreImpl`.
    Partial,
    /// The same words once case and separators are ignored:
    /// `Session Store` and `session_store`.
    Normalized,
    /// Character for character the same: `SessionStore` and `SessionStore`.
    Exact,
}

impl Strength {
    pub fn as_str(self) -> &'static str {
        match self {
            Strength::Exact => "exact",
            Strength::Normalized => "normalized",
            Strength::Partial => "partial",
        }
    }

    pub fn parse(s: &str) -> Option<Strength> {
        match s {
            "exact" => Some(Strength::Exact),
            "normalized" => Some(Strength::Normalized),
            "partial" => Some(Strength::Partial),
            _ => None,
        }
    }
}

/// What a component can be linked to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TargetKind {
    /// A type, trait, class or module symbol.
    Symbol,
    /// A source file.
    File,
    /// A directory holding source files.
    Directory,
    /// A Rust crate, by its package name.
    Crate,
}

impl TargetKind {
    pub fn as_str(self) -> &'static str {
        match self {
            TargetKind::Symbol => "symbol",
            TargetKind::File => "file",
            TargetKind::Directory => "directory",
            TargetKind::Crate => "crate",
        }
    }

    pub fn parse(s: &str) -> Option<TargetKind> {
        match s {
            "symbol" => Some(TargetKind::Symbol),
            "file" => Some(TargetKind::File),
            "directory" => Some(TargetKind::Directory),
            "crate" => Some(TargetKind::Crate),
            _ => None,
        }
    }
}

/// A name in the code a component might be linked to.
pub struct Candidate {
    pub kind: TargetKind,
    /// A symbol id for a symbol, else the path or crate directory.
    pub target: String,
    /// The name that is matched: a type's name, a file's stem, a
    /// directory's last part, a crate's package name.
    pub name: String,
    /// Other names it answers to, matched the same way: a file's full name
    /// with its extension, so a box labelled `dep1.js` finds `dep1.js`.
    pub aliases: Vec<String>,
    /// What the candidate is, for the evidence line: `struct`, `file`.
    pub what: String,
    /// Where it is, for the evidence line.
    pub path: String,
}

/// The most links one component keeps. Only the strongest strength
/// present is kept, so a component with an exact match is not also shown
/// beside weaker ones.
pub const MAX_LINKS_PER_COMPONENT: usize = 8;

/// The words in a name: split at separators and at lower-to-upper case
/// changes, lowercased. `SessionStore`, `session_store` and `Session Store`
/// all give `session`, `store`.
pub fn words(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut prev: Option<char> = None;
    for c in s.chars() {
        if !c.is_alphanumeric() {
            if !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
            }
            prev = None;
            continue;
        }
        if let Some(p) = prev {
            let boundary = (p.is_lowercase() && c.is_uppercase())
                || (p.is_alphabetic() && c.is_numeric())
                || (p.is_numeric() && c.is_alphabetic());
            if boundary && !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
            }
        }
        cur.extend(c.to_lowercase());
        prev = Some(c);
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn joined(w: &[String]) -> String {
    w.join(" ")
}

/// `w` with each word left out in turn, order kept.
fn minus_one(w: &[String]) -> Vec<String> {
    (0..w.len())
        .map(|i| {
            let mut v = w.to_vec();
            v.remove(i);
            joined(&v)
        })
        .collect()
}

/// How a component name matches a code name, if it does. A partial match
/// is one name with a single word dropped from the other, in order, and
/// needs two words left, so `Store` alone links to no `*Store`. This is the
/// rule [`LinkIndex`] implements by lookup; a test holds the two together.
#[cfg(test)]
pub fn strength(component: &str, code: &str) -> Option<Strength> {
    if component.trim().is_empty() || code.is_empty() {
        return None;
    }
    if component.trim() == code {
        return Some(Strength::Exact);
    }
    let a = words(component);
    let b = words(code);
    if a.is_empty() || b.is_empty() {
        return None;
    }
    if a == b {
        return Some(Strength::Normalized);
    }
    let partial = |short: &[String], long: &[String]| {
        short.len() >= 2
            && long.len() == short.len() + 1
            && minus_one(long).contains(&joined(short))
    };
    if partial(&a, &b) || partial(&b, &a) {
        return Some(Strength::Partial);
    }
    None
}

/// One link from a component to a candidate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub candidate: usize,
    pub strength: Strength,
    /// Which of the component's names matched: its key or its label.
    pub matched: String,
    pub evidence: String,
}

/// The candidates, filed by name so a component is linked by lookup rather
/// than by comparing it with every type in the tree.
pub struct LinkIndex<'a> {
    candidates: &'a [Candidate],
    /// Each entry is a candidate and which of its names was filed there.
    exact: std::collections::HashMap<&'a str, Vec<(usize, &'a str)>>,
    normalized: std::collections::HashMap<String, Vec<(usize, &'a str)>>,
    /// A candidate of three or more words, under each of its names with
    /// one word dropped.
    shorter: std::collections::HashMap<String, Vec<(usize, &'a str)>>,
}

/// How many leading directories two paths share. A candidate is a file
/// path, or a directory or crate path ending in `/`; the diagram is a file.
fn shared_dirs(diagram: &str, candidate: &str) -> usize {
    let dirs = |p: &str| -> Vec<String> {
        let mut parts: Vec<String> = p.split('/').map(str::to_string).collect();
        parts.pop();
        parts
    };
    dirs(diagram)
        .iter()
        .zip(dirs(candidate).iter())
        .take_while(|(a, b)| a == b)
        .count()
}

impl<'a> LinkIndex<'a> {
    pub fn new(candidates: &'a [Candidate]) -> LinkIndex<'a> {
        let mut index = LinkIndex {
            candidates,
            exact: Default::default(),
            normalized: Default::default(),
            shorter: Default::default(),
        };
        for (i, c) in candidates.iter().enumerate() {
            for name in std::iter::once(&c.name).chain(c.aliases.iter()) {
                let name = name.as_str();
                index.exact.entry(name).or_default().push((i, name));
                let w = words(name);
                if w.is_empty() {
                    continue;
                }
                index
                    .normalized
                    .entry(joined(&w))
                    .or_default()
                    .push((i, name));
                if w.len() >= 3 {
                    for k in minus_one(&w) {
                        index.shorter.entry(k).or_default().push((i, name));
                    }
                }
            }
        }
        index
    }

    /// Link one component, drawn in the diagram file `near`. The names a
    /// person reads on the box are tried in order, and the first that
    /// matches anything wins: the label's first line (a Mermaid box is
    /// often a name over a line of description), the whole label, and only
    /// then the key, because a short key such as `api` would otherwise
    /// outrank the label `API Server` and link the box to a file instead of
    /// the type it names.
    pub fn link(&self, key: &str, label: &str, near: &str) -> Vec<Found> {
        let first = label.lines().next().unwrap_or("").trim();
        let whole = label.split_whitespace().collect::<Vec<_>>().join(" ");
        let mut tried: Vec<&str> = Vec::new();
        for name in [first, whole.as_str(), key.trim()] {
            if name.is_empty() || tried.contains(&name) {
                continue;
            }
            tried.push(name);
            let found = self.link_name(name, near);
            if !found.is_empty() {
                return found;
            }
        }
        Vec::new()
    }

    fn link_name(&self, name: &str, near: &str) -> Vec<Found> {
        let mut best: std::collections::HashMap<usize, (Strength, &'a str)> = Default::default();
        let mut offer = |hits: Option<&Vec<(usize, &'a str)>>, s: Strength| {
            for &(i, code) in hits.into_iter().flatten() {
                let e = best.entry(i).or_insert((s, code));
                if s > e.0 {
                    *e = (s, code);
                }
            }
        };
        offer(self.exact.get(name), Strength::Exact);
        let w = words(name);
        if !w.is_empty() {
            offer(self.normalized.get(&joined(&w)), Strength::Normalized);
            if w.len() >= 2 {
                offer(self.shorter.get(&joined(&w)), Strength::Partial);
            }
            if w.len() >= 3 {
                for k in minus_one(&w) {
                    offer(self.normalized.get(&k), Strength::Partial);
                }
            }
        }
        let Some(top) = best.values().map(|(s, _)| *s).max() else {
            return Vec::new();
        };
        let tied: Vec<(usize, &str)> = best
            .into_iter()
            .filter(|(_, (s, _))| *s == top)
            .map(|(i, (_, code))| (i, code))
            .collect();
        // Among equally strong matches, the ones nearest the diagram: a box
        // in `fixtures/cyclic/README.md` labelled `dep1.js` means the file
        // beside it, not one of the same name across the tree. The rule is
        // code and the evidence says when it set anything aside.
        let depth = |i: usize| shared_dirs(near, &self.candidates[i].path);
        let nearest = tied.iter().map(|&(i, _)| depth(i)).max().unwrap_or(0);
        let set_aside = tied.iter().filter(|&&(i, _)| depth(i) < nearest).count();
        let how = match top {
            Strength::Exact => "is spelled the same as",
            Strength::Normalized => "has the same words as",
            Strength::Partial => "differs by one word from",
        };
        let mut found: Vec<Found> = tied
            .into_iter()
            .filter(|&(i, _)| depth(i) == nearest)
            .map(|(i, code)| {
                let c = &self.candidates[i];
                let mut evidence = format!(
                    "the diagram's \"{name}\" {how} {} {code} in {}",
                    c.what, c.path
                );
                if set_aside > 0 {
                    let s = if set_aside == 1 { "" } else { "es" };
                    evidence.push_str(&format!(
                        "; nearest the diagram, {set_aside} farther match{s} set aside"
                    ));
                }
                Found {
                    candidate: i,
                    strength: top,
                    matched: name.to_string(),
                    evidence,
                }
            })
            .collect();
        found.sort_by(|a, b| {
            let (x, y) = (&self.candidates[a.candidate], &self.candidates[b.candidate]);
            x.path
                .cmp(&y.path)
                .then(x.name.cmp(&y.name))
                .then(a.candidate.cmp(&b.candidate))
        });
        found.truncate(MAX_LINKS_PER_COMPONENT);
        found
    }
}

/// Link one component against a list, without keeping an index.
#[cfg(test)]
pub fn link(key: &str, label: &str, candidates: &[Candidate]) -> Vec<Found> {
    LinkIndex::new(candidates).link(key, label, "")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_split_case_and_separators_alike() {
        for s in [
            "SessionStore",
            "session_store",
            "Session Store",
            "session-store",
        ] {
            assert_eq!(words(s), vec!["session", "store"], "{s}");
        }
        assert_eq!(words("HTTPServer"), vec!["httpserver"]);
        assert_eq!(words("v2Api"), vec!["v", "2", "api"]);
    }

    #[test]
    fn strength_is_exact_normalized_partial_or_none() {
        assert_eq!(
            strength("SessionStore", "SessionStore"),
            Some(Strength::Exact)
        );
        assert_eq!(
            strength("Session Store", "session_store"),
            Some(Strength::Normalized)
        );
        assert_eq!(
            strength("Session Store", "SessionStoreImpl"),
            Some(Strength::Partial)
        );
        assert_eq!(
            strength("Web Session Store", "SessionStore"),
            Some(Strength::Partial)
        );
        // Order counts: these are not one dropped word apart.
        assert_eq!(strength("Store Session", "SessionStoreImpl"), None);
        // One word is not enough for a partial match.
        assert_eq!(strength("Store", "SessionStore"), None);
        assert_eq!(strength("Billing", "SessionStore"), None);
        assert_eq!(strength("", "x"), None);
    }

    /// The index finds exactly what comparing every pair with `strength`
    /// finds, so the lookup cannot drift from the rule.
    #[test]
    fn the_index_agrees_with_the_rule_pair_by_pair() {
        let names = [
            "SessionStore",
            "session_store",
            "SessionStoreImpl",
            "WebSessionStore",
            "Store",
            "store",
            "Session",
            "billing",
            "BillingService",
            "billing_service_v2",
            "Web UI",
            "web_ui",
            "WebUi",
            "UI",
        ];
        let cands: Vec<Candidate> = names
            .iter()
            .map(|n| Candidate {
                kind: TargetKind::Symbol,
                target: n.to_string(),
                name: n.to_string(),
                aliases: Vec::new(),
                what: "struct".into(),
                path: "x.rs".into(),
            })
            .collect();
        let index = LinkIndex::new(&cands);
        for comp in names
            .iter()
            .chain(["Session Store", "Billing Service", "Web"].iter())
        {
            let got: Vec<(usize, Strength)> = index
                .link(comp, comp, "")
                .into_iter()
                .map(|f| (f.candidate, f.strength))
                .collect();
            let all: Vec<(usize, Strength)> = cands
                .iter()
                .enumerate()
                .filter_map(|(i, c)| strength(comp, &c.name).map(|s| (i, s)))
                .collect();
            let top = all.iter().map(|(_, s)| *s).max();
            let mut want: Vec<(usize, Strength)> =
                all.into_iter().filter(|(_, s)| Some(*s) == top).collect();
            want.sort();
            let mut got_sorted = got.clone();
            got_sorted.sort();
            assert_eq!(got_sorted, want, "{comp}");
        }
    }

    fn cand(kind: TargetKind, name: &str, path: &str) -> Candidate {
        Candidate {
            kind,
            target: path.to_string(),
            name: name.to_string(),
            aliases: Vec::new(),
            what: kind.as_str().into(),
            path: path.into(),
        }
    }

    #[test]
    fn a_multi_line_label_is_named_by_its_first_line() {
        let cands = vec![
            cand(TargetKind::Crate, "zorp-agent", "zorp-agent/"),
            cand(TargetKind::Symbol, "Tool", "zorp-agent/src/tools.rs"),
        ];
        let got = LinkIndex::new(&cands).link("AGENT", "zorp-agent\ntools, approvals", "README.md");
        assert_eq!(got.len(), 1, "{got:?}");
        assert_eq!(got[0].candidate, 0);
        assert_eq!(got[0].strength, Strength::Exact);
        assert_eq!(got[0].matched, "zorp-agent");
    }

    #[test]
    fn a_file_named_in_full_matches_that_file() {
        let mut file = cand(TargetKind::File, "dep1", "fx/dep1.js");
        file.aliases.push("dep1.js".into());
        let cands = vec![file];
        let got = LinkIndex::new(&cands).link("B", "dep1.js", "fx/README.md");
        assert_eq!(got.len(), 1, "{got:?}");
        assert_eq!(got[0].strength, Strength::Exact);
        assert!(got[0].evidence.contains("dep1.js"), "{}", got[0].evidence);
    }

    #[test]
    fn among_equal_matches_the_ones_nearest_the_diagram_are_kept_and_it_says_so() {
        let cands = vec![
            cand(TargetKind::File, "dep1", "elsewhere/dep1.js"),
            cand(TargetKind::File, "dep1", "fx/cyclic/t1/dep1.js"),
            cand(TargetKind::File, "dep1", "fx/cyclic/t2/dep1.js"),
        ];
        let got = LinkIndex::new(&cands).link("B", "dep1", "fx/cyclic/README.md");
        let mut ids: Vec<usize> = got.iter().map(|f| f.candidate).collect();
        ids.sort();
        assert_eq!(ids, vec![1, 2]);
        assert!(
            got[0].evidence.contains("1 farther match set aside"),
            "{}",
            got[0].evidence
        );
        // At the root nothing is nearer than anything else, so all stay.
        assert_eq!(
            LinkIndex::new(&cands).link("B", "dep1", "README.md").len(),
            3
        );
    }

    #[test]
    fn only_the_strongest_matches_are_kept() {
        let c = |name: &str, path: &str| Candidate {
            kind: TargetKind::Symbol,
            target: name.to_string(),
            name: name.to_string(),
            aliases: Vec::new(),
            what: "struct".into(),
            path: path.into(),
        };
        let cands = vec![
            c("SessionStoreImpl", "a.rs"),
            c("session_store", "b.rs"),
            c("Unrelated", "c.rs"),
        ];
        let got = link("store", "Session Store", &cands);
        // The key is not consulted while the label matches something.
        assert!(link("session_store", "Billing", &cands).len() == 1);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].candidate, 1);
        assert_eq!(got[0].strength, Strength::Normalized);
        assert!(
            got[0].evidence.contains("\"Session Store\""),
            "{}",
            got[0].evidence
        );
        assert!(
            got[0].evidence.contains("session_store in b.rs"),
            "{}",
            got[0].evidence
        );
    }
}
