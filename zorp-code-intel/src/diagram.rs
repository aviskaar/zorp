//! Architecture diagrams found in the repository, read as text (#367).
//!
//! Mermaid is parsed with `merman-core`, the parser zorp already ships for
//! rendering, and PlantUML's component and sequence subset with a line
//! reader here. Neither runs anything: a diagram is text, and the parsers
//! only read it. What comes out is the components a diagram draws and the
//! arrows between them, each with the line it is first written on.
//!
//! A diagram says what its author believed the architecture is. Linking a
//! component to code (`link.rs`) is a name match and is labelled inferred,
//! and nothing here is ever reported as a dependency the code has.

use serde_json::Value;

/// A diagram larger than this is recorded as a problem and not parsed, so
/// one generated file cannot stall a refresh.
pub const MAX_DIAGRAM_BYTES: usize = 64 * 1024;
/// The most diagrams one file contributes.
pub const MAX_DIAGRAMS_PER_FILE: usize = 50;
/// The most components or arrows one diagram contributes.
pub const MAX_PARTS: usize = 500;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Mermaid,
    PlantUml,
}

impl Format {
    pub fn as_str(self) -> &'static str {
        match self {
            Format::Mermaid => "mermaid",
            Format::PlantUml => "plantuml",
        }
    }

    pub fn parse(s: &str) -> Option<Format> {
        match s {
            "mermaid" => Some(Format::Mermaid),
            "plantuml" => Some(Format::PlantUml),
            _ => None,
        }
    }
}

/// Whether a file can hold diagrams, by its name.
pub fn is_diagram_file(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    [
        ".mmd",
        ".mermaid",
        ".puml",
        ".plantuml",
        ".pu",
        ".iuml",
        ".md",
        ".markdown",
    ]
    .iter()
    .any(|e| lower.ends_with(e))
}

/// One diagram's source inside a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block {
    pub format: Format,
    /// The 1-based line of the file the diagram's first line is on.
    pub start_line: u32,
    pub body: String,
}

/// The diagrams in a file: the whole of a `.mmd`, each `@startuml` block of
/// a PlantUML file, and each `mermaid` or `plantuml` fence in Markdown.
pub fn blocks(path: &str, text: &str) -> Vec<Block> {
    let lower = path.to_ascii_lowercase();
    let mut out = if lower.ends_with(".md") || lower.ends_with(".markdown") {
        fences(text)
    } else if lower.ends_with(".mmd") || lower.ends_with(".mermaid") {
        vec![Block {
            format: Format::Mermaid,
            start_line: 1,
            body: text.to_string(),
        }]
    } else {
        uml_blocks(text, 0)
    };
    out.truncate(MAX_DIAGRAMS_PER_FILE);
    out
}

fn fences(text: &str) -> Vec<Block> {
    let mut out = Vec::new();
    let mut open: Option<(Format, u32, String, Vec<&str>)> = None;
    for (i, line) in text.lines().enumerate() {
        let trimmed = line.trim_start();
        match &mut open {
            None => {
                let marker = if trimmed.starts_with("```") {
                    "```"
                } else if trimmed.starts_with("~~~") {
                    "~~~"
                } else {
                    continue;
                };
                let info = trimmed.trim_start_matches(marker.chars().next().unwrap());
                let lang = info
                    .trim()
                    .split(|c: char| c.is_whitespace() || c == '{')
                    .next()
                    .unwrap_or("")
                    .to_ascii_lowercase();
                let format = match lang.as_str() {
                    "mermaid" => Format::Mermaid,
                    "plantuml" | "puml" | "uml" => Format::PlantUml,
                    _ => {
                        // Any other fence is skipped whole, so a diagram
                        // quoted inside a code sample is not read as one.
                        open = Some((Format::Mermaid, 0, marker.to_string(), Vec::new()));
                        continue;
                    }
                };
                open = Some((format, i as u32 + 2, marker.to_string(), Vec::new()));
            }
            Some((format, start, marker, lines)) => {
                if trimmed.starts_with(marker.as_str())
                    && trimmed
                        .trim_matches(|c| c == '`' || c == '~')
                        .trim()
                        .is_empty()
                {
                    if *start > 0 {
                        let body = lines.join("\n");
                        match format {
                            Format::Mermaid => out.push(Block {
                                format: Format::Mermaid,
                                start_line: *start,
                                body,
                            }),
                            Format::PlantUml => {
                                let found = uml_blocks(&body, *start - 1);
                                if found.is_empty() {
                                    out.push(Block {
                                        format: Format::PlantUml,
                                        start_line: *start,
                                        body,
                                    });
                                } else {
                                    out.extend(found);
                                }
                            }
                        }
                    }
                    open = None;
                } else {
                    lines.push(line);
                }
            }
        }
    }
    out
}

/// `@startuml ... @enduml` blocks; `offset` is the line before the text.
fn uml_blocks(text: &str, offset: u32) -> Vec<Block> {
    let mut out = Vec::new();
    let mut open: Option<(u32, Vec<&str>)> = None;
    for (i, line) in text.lines().enumerate() {
        let t = line.trim();
        if t.starts_with("@startuml") {
            open = Some((offset + i as u32 + 2, Vec::new()));
        } else if t.starts_with("@enduml") {
            if let Some((start, lines)) = open.take() {
                out.push(Block {
                    format: Format::PlantUml,
                    start_line: start,
                    body: lines.join("\n"),
                });
            }
        } else if let Some((_, lines)) = &mut open {
            lines.push(line);
        }
    }
    out
}

/// A box, actor or participant the diagram draws.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Component {
    /// The name the diagram's arrows use for it.
    pub key: String,
    /// What it is labelled, which is the key when it has no label.
    pub label: String,
    /// The file line it is first written on.
    pub line: u32,
}

/// An arrow between two components.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Arrow {
    pub from: String,
    pub to: String,
    pub label: String,
    pub line: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Parsed {
    /// The diagram type: `flowchart`, `sequence`, `class`, `component` and
    /// so on, or the parser's own name for one this does not link.
    pub kind: String,
    pub components: Vec<Component>,
    pub arrows: Vec<Arrow>,
}

/// Read one diagram. An error is the parser's message, recorded as a
/// problem on the file.
pub fn parse(block: &Block) -> Result<Parsed, String> {
    if block.body.len() > MAX_DIAGRAM_BYTES {
        return Err(format!(
            "diagram is {} bytes, over the {} byte limit",
            block.body.len(),
            MAX_DIAGRAM_BYTES
        ));
    }
    let mut parsed = match block.format {
        Format::Mermaid => mermaid(&block.body)?,
        Format::PlantUml => plantuml(&block.body),
    };
    parsed.components.truncate(MAX_PARTS);
    parsed.arrows.truncate(MAX_PARTS);
    // Lines are found in the text, not taken from the parser, which does
    // not report them: the first line that names a component.
    for c in &mut parsed.components {
        c.line = block.start_line + first_mention(&block.body, &[&c.key, &c.label]);
    }
    for a in &mut parsed.arrows {
        a.line = block.start_line + first_mention_both(&block.body, &a.from, &a.to);
    }
    Ok(parsed)
}

fn mentions(line: &str, word: &str) -> bool {
    if word.is_empty() {
        return false;
    }
    let mut start = 0;
    while let Some(i) = line[start..].find(word) {
        let a = start + i;
        let b = a + word.len();
        let before = line[..a].chars().next_back();
        let after = line[b..].chars().next();
        let edge = |c: Option<char>| c.is_none_or(|c| !(c.is_alphanumeric() || c == '_'));
        if edge(before) && edge(after) {
            return true;
        }
        start = b;
    }
    false
}

fn first_mention(body: &str, words: &[&str]) -> u32 {
    body.lines()
        .position(|l| words.iter().any(|w| mentions(l, w)))
        .unwrap_or(0) as u32
}

fn first_mention_both(body: &str, a: &str, b: &str) -> u32 {
    body.lines()
        .position(|l| mentions(l, a) && mentions(l, b))
        .or_else(|| body.lines().position(|l| mentions(l, a)))
        .unwrap_or(0) as u32
}

fn text(v: &Value) -> Option<String> {
    v.as_str()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn push_component(out: &mut Vec<Component>, key: String, label: Option<String>) {
    if key.is_empty() || out.iter().any(|c| c.key == key) {
        return;
    }
    let label = label.unwrap_or_else(|| key.clone());
    out.push(Component {
        key,
        label: clean_label(&label),
        line: 0,
    });
}

/// Mermaid labels can carry markup: `<br/>`, quotes, `fa:` icons. A line
/// break is kept as one, because the first line of a box is usually its
/// name and the rest a description; any other tag is a space.
fn clean_label(s: &str) -> String {
    let mut out = String::new();
    let mut tag: Option<String> = None;
    for c in s.chars() {
        match (&mut tag, c) {
            (None, '<') => tag = Some(String::new()),
            (Some(t), '>') => {
                let name = t.trim().trim_end_matches('/').trim().to_ascii_lowercase();
                out.push(if name == "br" { '\n' } else { ' ' });
                tag = None;
            }
            (Some(t), c) => t.push(c),
            (None, '"' | '`') => {}
            (None, c) => out.push(c),
        }
    }
    out.lines()
        .map(|l| l.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

fn mermaid(body: &str) -> Result<Parsed, String> {
    let engine = merman_core::Engine::new();
    let parsed = engine
        .parse_diagram_sync(body, merman_core::ParseOptions::strict())
        .map_err(|e| format!("mermaid: {e}"))?
        .ok_or_else(|| "mermaid: no diagram found".to_string())?;
    let kind_raw = parsed.meta.diagram_type.clone();
    let m = &parsed.model;
    let mut components = Vec::new();
    let mut arrows = Vec::new();
    let kind = if kind_raw.starts_with("flowchart") || kind_raw == "graph" {
        for n in m["nodes"].as_array().into_iter().flatten() {
            if let Some(id) = text(&n["id"]) {
                push_component(&mut components, id, text(&n["label"]));
            }
        }
        for e in m["edges"].as_array().into_iter().flatten() {
            if let (Some(a), Some(b)) = (text(&e["from"]), text(&e["to"])) {
                arrows.push(Arrow {
                    from: a,
                    to: b,
                    label: text(&e["label"])
                        .map(|t| clean_label(&t))
                        .unwrap_or_default(),
                    line: 0,
                });
            }
        }
        "flowchart"
    } else if kind_raw.starts_with("sequence") {
        let actors: Vec<&Value> = match &m["actors"] {
            Value::Array(a) => a.iter().collect(),
            Value::Object(o) => o.values().collect(),
            _ => Vec::new(),
        };
        for a in actors {
            if let Some(name) = text(&a["name"]) {
                push_component(&mut components, name, text(&a["description"]));
            }
        }
        for msg in m["messages"].as_array().into_iter().flatten() {
            if let (Some(a), Some(b)) = (text(&msg["from"]), text(&msg["to"])) {
                arrows.push(Arrow {
                    from: a,
                    to: b,
                    label: text(&msg["message"]).unwrap_or_default(),
                    line: 0,
                });
            }
        }
        "sequence"
    } else if kind_raw.starts_with("architecture") {
        for s in m["services"].as_array().into_iter().flatten() {
            if let Some(id) = text(&s["id"]) {
                push_component(&mut components, id, text(&s["title"]));
            }
        }
        for e in m["edges"].as_array().into_iter().flatten() {
            if let (Some(a), Some(b)) = (text(&e["lhsId"]), text(&e["rhsId"])) {
                arrows.push(Arrow {
                    from: a,
                    to: b,
                    label: text(&e["title"]).unwrap_or_default(),
                    line: 0,
                });
            }
        }
        "architecture"
    } else if kind_raw.starts_with("class") {
        if let Some(classes) = m["classes"].as_object() {
            for (k, c) in classes {
                push_component(&mut components, k.clone(), text(&c["label"]));
            }
        }
        for r in m["relations"].as_array().into_iter().flatten() {
            if let (Some(a), Some(b)) = (text(&r["id1"]), text(&r["id2"])) {
                arrows.push(Arrow {
                    from: a,
                    to: b,
                    label: text(&r["title"]).unwrap_or_default(),
                    line: 0,
                });
            }
        }
        "class"
    } else {
        // A type with no boxes and arrows to link, such as a pie chart or a
        // Gantt chart. It is still a diagram in the repository.
        return Ok(Parsed {
            kind: kind_raw,
            components,
            arrows,
        });
    };
    Ok(Parsed {
        kind: kind.to_string(),
        components,
        arrows,
    })
}

const UML_ELEMENTS: &[&str] = &[
    "component",
    "node",
    "database",
    "interface",
    "package",
    "rectangle",
    "cloud",
    "folder",
    "frame",
    "queue",
    "storage",
    "artifact",
    "actor",
    "participant",
    "boundary",
    "control",
    "entity",
    "collections",
];

/// PlantUML's component and sequence subset: declarations such as
/// `component "Session Store" as store`, `[Store]` and `participant API`,
/// and arrows such as `api --> store : reads` and `[A] -> [B]`.
fn plantuml(body: &str) -> Parsed {
    let mut components: Vec<Component> = Vec::new();
    let mut arrows = Vec::new();
    let mut sequence = false;
    for raw in body.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('\'') || line.starts_with("skinparam") {
            continue;
        }
        let first = line.split_whitespace().next().unwrap_or("");
        if UML_ELEMENTS.contains(&first) {
            if matches!(
                first,
                "participant" | "actor" | "boundary" | "control" | "entity" | "collections"
            ) {
                sequence = true;
            }
            let rest = line[first.len()..].trim();
            let rest = rest.trim_end_matches('{').trim();
            let rest = rest.split(" <<").next().unwrap_or(rest).trim();
            let rest = rest.split(" #").next().unwrap_or(rest).trim();
            let (name, alias) = match rest.split_once(" as ") {
                Some((n, a)) => (n.trim(), Some(a.trim())),
                None => (rest, None),
            };
            let name = uml_name(name);
            let (key, label) = match alias {
                Some(a) => (uml_name(a), name),
                None => (name.clone(), name),
            };
            push_component(&mut components, key, Some(label));
            continue;
        }
        if let Some((left, right, label)) = uml_arrow(line) {
            let a = uml_name(&left);
            let b = uml_name(&right);
            if a.is_empty() || b.is_empty() {
                continue;
            }
            push_component(&mut components, a.clone(), None);
            push_component(&mut components, b.clone(), None);
            arrows.push(Arrow {
                from: a,
                to: b,
                label,
                line: 0,
            });
            continue;
        }
        // A bare `[Name]` on its own line declares a component.
        if line.starts_with('[') && line.contains(']') {
            let end = line.find(']').unwrap();
            let inner = &line[..=end];
            let alias = line[end + 1..].trim().strip_prefix("as ").map(str::trim);
            let name = uml_name(inner);
            match alias {
                Some(a) => push_component(&mut components, uml_name(a), Some(name)),
                None => push_component(&mut components, name, None),
            }
        }
    }
    Parsed {
        kind: if sequence { "sequence" } else { "component" }.to_string(),
        components,
        arrows,
    }
}

/// `[Name]`, `"Name"`, `:Name:` and `Name` all name `Name`.
fn uml_name(s: &str) -> String {
    let s = s.trim();
    let s = s
        .strip_prefix('[')
        .and_then(|r| r.strip_suffix(']'))
        .or_else(|| s.strip_prefix('"').and_then(|r| r.strip_suffix('"')))
        .or_else(|| s.strip_prefix(':').and_then(|r| r.strip_suffix(':')))
        .unwrap_or(s);
    s.trim().to_string()
}

/// `A --> B : label`, `A <- B`, `[A] ..> [B]`, `A -up-> B`,
/// `A -[#red]-> B`: the two ends in the direction the arrow points, and its
/// label.
fn uml_arrow(line: &str) -> Option<(String, String, String)> {
    let (body, label) = split_label(line);
    let chars: Vec<char> = body.chars().collect();
    let mut quoted = false;
    let mut bracket = false;
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '"' {
            quoted = !quoted;
        } else if !quoted && c == '[' && (i == 0 || chars[i - 1].is_whitespace()) {
            bracket = true;
        } else if bracket && c == ']' {
            bracket = false;
        } else if !quoted && !bracket && matches!(c, '-' | '.' | '<') {
            let end = arrow_end(&chars, i);
            let arrow: String = chars[i..end].iter().collect();
            let lines = arrow.chars().filter(|c| matches!(c, '-' | '.')).count();
            if lines >= 1 && arrow.len() >= 2 {
                let left: String = chars[..i].iter().collect();
                let right: String = chars[end..].iter().collect();
                let (left, right) = (left.trim().to_string(), right.trim().to_string());
                if left.is_empty() || right.is_empty() {
                    return None;
                }
                let back = arrow.starts_with('<') && !arrow.ends_with('>');
                return Some(if back {
                    (right, left, label)
                } else {
                    (left, right, label)
                });
            }
            i = end.max(i + 1);
            continue;
        }
        i += 1;
    }
    None
}

/// Everything after the first `:` outside quotes is the arrow's label.
fn split_label(line: &str) -> (&str, String) {
    let mut quoted = false;
    for (i, c) in line.char_indices() {
        match c {
            '"' => quoted = !quoted,
            ':' if !quoted => return (line[..i].trim(), line[i + 1..].trim().to_string()),
            _ => {}
        }
    }
    (line.trim(), String::new())
}

/// Where an arrow that starts at `i` ends: a run of `-`, `.`, `<`, `>`,
/// `|`, `*`, `o` and `x` heads, a `[#colour]` and a direction word between
/// dashes.
fn arrow_end(chars: &[char], start: usize) -> usize {
    let mut j = start;
    while j < chars.len() {
        let c = chars[j];
        if matches!(c, '-' | '.' | '<' | '>' | '|' | '*') {
            j += 1;
        } else if c == '[' && j > start {
            match chars[j..].iter().position(|&c| c == ']') {
                Some(k) => j += k + 1,
                None => break,
            }
        } else if c.is_ascii_alphabetic() && j > start && matches!(chars[j - 1], '-' | '.') {
            // `-up->`, `-left-`: a word followed by more arrow. `o` and `x`
            // heads at the very end are part of the arrow too.
            let k = chars[j..]
                .iter()
                .position(|c| !c.is_ascii_alphabetic())
                .map(|k| j + k)
                .unwrap_or(chars.len());
            if k < chars.len() && matches!(chars[k], '-' | '.' | '>') {
                j = k;
            } else {
                break;
            }
        } else {
            break;
        }
    }
    j
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markdown_fences_give_each_diagram_its_own_start_line() {
        let md = "# Title\n\n```mermaid\nflowchart LR\n  a --> b\n```\n\n```rust\n```mermaid\n```\n\n~~~plantuml\n@startuml\nA -> B\n@enduml\n~~~\n";
        let b = blocks("docs/a.md", md);
        assert_eq!(b.len(), 2, "{b:?}");
        assert_eq!(b[0].format, Format::Mermaid);
        assert_eq!(b[0].start_line, 4);
        assert_eq!(b[0].body, "flowchart LR\n  a --> b");
        assert_eq!(b[1].format, Format::PlantUml);
        assert_eq!(b[1].start_line, 14);
        assert_eq!(b[1].body, "A -> B");
    }

    #[test]
    fn plantuml_components_aliases_and_arrows() {
        let p = plantuml(
            "component \"Session Store\" as store\n[Web UI] as ui\ndatabase Postgres\nui --> store : reads\nstore ..> Postgres\nApi <- ui\n",
        );
        assert_eq!(p.kind, "component");
        let keys: Vec<(&str, &str)> = p
            .components
            .iter()
            .map(|c| (c.key.as_str(), c.label.as_str()))
            .collect();
        assert_eq!(
            keys,
            vec![
                ("store", "Session Store"),
                ("ui", "Web UI"),
                ("Postgres", "Postgres"),
                ("Api", "Api"),
            ]
        );
        let arrows: Vec<(&str, &str, &str)> = p
            .arrows
            .iter()
            .map(|a| (a.from.as_str(), a.to.as_str(), a.label.as_str()))
            .collect();
        assert_eq!(
            arrows,
            vec![
                ("ui", "store", "reads"),
                ("store", "Postgres", ""),
                ("ui", "Api", "")
            ]
        );
    }

    #[test]
    fn plantuml_sequence_participants() {
        let p = plantuml("participant Browser\nparticipant \"Web Server\" as web\nBrowser -> web : GET /\nweb --> Browser\n");
        assert_eq!(p.kind, "sequence");
        assert_eq!(p.components.len(), 2);
        assert_eq!(p.components[1].label, "Web Server");
        assert_eq!(p.arrows.len(), 2);
        assert_eq!(p.arrows[0].label, "GET /");
    }

    #[test]
    fn a_line_is_the_first_one_that_names_the_component() {
        let block = Block {
            format: Format::PlantUml,
            start_line: 10,
            body: "' comment\ncomponent store\n\nui --> store\n".into(),
        };
        let p = parse(&block).unwrap();
        let store = p.components.iter().find(|c| c.key == "store").unwrap();
        assert_eq!(store.line, 11);
        assert_eq!(p.arrows[0].line, 13);
    }

    fn mermaid_of(body: &str) -> Parsed {
        parse(&Block {
            format: Format::Mermaid,
            start_line: 1,
            body: body.to_string(),
        })
        .unwrap()
    }

    /// Component keys and labels, and arrow ends, as plain pairs.
    type Pairs = Vec<(String, String)>;

    fn summary(p: &Parsed) -> (Pairs, Pairs) {
        (
            p.components
                .iter()
                .map(|c| (c.key.clone(), c.label.clone()))
                .collect(),
            p.arrows
                .iter()
                .map(|a| (a.from.clone(), a.to.clone()))
                .collect(),
        )
    }

    fn pairs(v: &[(&str, &str)]) -> Vec<(String, String)> {
        v.iter()
            .map(|(a, b)| (a.to_string(), b.to_string()))
            .collect()
    }

    #[test]
    fn a_line_break_in_a_label_is_kept_as_one() {
        assert_eq!(
            clean_label("zorp-agent<br/>tools,  approvals<BR>sandbox"),
            "zorp-agent\ntools, approvals\nsandbox"
        );
        assert_eq!(clean_label("<b>Bold</b> name"), "Bold name");
    }

    #[test]
    fn mermaid_flowchart_nodes_labels_and_edges() {
        let p = mermaid_of("flowchart LR\n  ui[Web UI] --> api(API Server)\n  api -->|reads| store[(Session Store)]\n");
        assert_eq!(p.kind, "flowchart");
        let (c, a) = summary(&p);
        assert_eq!(
            c,
            pairs(&[
                ("ui", "Web UI"),
                ("api", "API Server"),
                ("store", "Session Store")
            ])
        );
        assert_eq!(a, pairs(&[("ui", "api"), ("api", "store")]));
        assert_eq!(p.arrows[1].label, "reads");
        assert_eq!(p.components[2].line, 3);
    }

    #[test]
    fn mermaid_sequence_participants_and_messages() {
        let p = mermaid_of("sequenceDiagram\n  participant B as Browser\n  participant S as Server\n  B->>S: GET /\n  S-->>B: 200\n");
        assert_eq!(p.kind, "sequence");
        let (c, a) = summary(&p);
        assert_eq!(c, pairs(&[("B", "Browser"), ("S", "Server")]));
        assert_eq!(a, pairs(&[("B", "S"), ("S", "B")]));
    }

    #[test]
    fn mermaid_class_diagram_classes_and_relations() {
        let p = mermaid_of("classDiagram\n  class Index\n  class Walker\n  Index --> Walker\n");
        assert_eq!(p.kind, "class");
        let (mut c, a) = summary(&p);
        c.sort();
        assert_eq!(c, pairs(&[("Index", "Index"), ("Walker", "Walker")]));
        assert_eq!(a, pairs(&[("Index", "Walker")]));
    }

    #[test]
    fn a_mermaid_type_with_nothing_to_link_is_still_a_diagram() {
        let p = mermaid_of("pie title Pets\n  \"Dogs\" : 3\n  \"Cats\" : 2\n");
        assert_eq!(p.kind, "pie");
        assert!(p.components.is_empty());
    }

    #[test]
    fn broken_mermaid_is_an_error_not_a_guess() {
        let block = Block {
            format: Format::Mermaid,
            start_line: 1,
            body: "flowchart LR\n  a --> \n  [[[".into(),
        };
        assert!(parse(&block).is_err());
    }

    #[test]
    fn an_oversized_diagram_is_refused_not_parsed() {
        let block = Block {
            format: Format::Mermaid,
            start_line: 1,
            body: "flowchart LR\n".to_string() + &"a --> b\n".repeat(MAX_DIAGRAM_BYTES / 8 + 1),
        };
        assert!(parse(&block).unwrap_err().contains("limit"));
    }
}
