//! Diagrams read from a fixture repository and checked against its call
//! graph (#367). A link between a box and a code name is always inferred;
//! what the graph says about an arrow is counted from edges, and an arrow
//! the code does not back says so.

use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use zorp_code_intel::{
    ArrowSupport, Diagram, DiagramFormat, Index, LinkStrength, LinkTarget, SymbolQuery,
};

const CARGO: &str = "[package]\nname = \"shop\"\nversion = \"0.1.0\"\nedition = \"2021\"\n";

const LIB_RS: &str = r#"mod billing;
mod orders;
mod mailer;
"#;

const ORDERS_RS: &str = r#"use crate::billing::BillingService;

pub struct OrderService {
    pub billing: BillingService,
}

impl OrderService {
    pub fn place(&self, total: u64) -> bool {
        self.billing.charge(total)
    }
}
"#;

const BILLING_RS: &str = r#"pub struct BillingService;

impl BillingService {
    pub fn charge(&self, total: u64) -> bool {
        round(total) > 0
    }
}

fn round(total: u64) -> u64 {
    total
}
"#;

/// Two boxes whose code nests: the type is inside the file.
const NESTED_MMD: &str = "flowchart LR\n    svc[Billing Service] --> billing[Billing]\n";

const MAILER_RS: &str = r#"use crate::billing::BillingService;

pub struct Mailer;

impl Mailer {
    pub fn send(&self, to: &str) -> usize {
        // Postage is billed: a path call the resolver can follow.
        BillingService::charge(&BillingService, 1);
        to.len()
    }
}
"#;

const ARCH_MD: &str = r#"# Architecture

Some prose that is not a diagram.

```rust
fn not_a_diagram() {}
```

```mermaid
flowchart LR
    orders[Order Service] -->|charges| billing[Billing Service]
    orders --> mail[Mailer]
    billing --> ledger[General Ledger]
    mail -->|postage| billing
```
"#;

const FLOW_PUML: &str = r#"@startuml
component "Order Service" as OS
component Mailer
OS --> Mailer : confirms
@enduml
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
    write(&root, "Cargo.toml", CARGO);
    write(&root, "src/lib.rs", LIB_RS);
    write(&root, "src/orders.rs", ORDERS_RS);
    write(&root, "src/billing.rs", BILLING_RS);
    write(&root, "src/mailer.rs", MAILER_RS);
    write(&root, "docs/arch.md", ARCH_MD);
    write(&root, "docs/flow.puml", FLOW_PUML);
    write(&root, "docs/nested.mmd", NESTED_MMD);
    let mut index = Index::open(&dir.path().join("code.db")).unwrap();
    index.refresh(&root, |_| {}).unwrap();
    Fixture {
        root,
        index,
        _dir: dir,
    }
}

fn tree_hash(root: &Path) -> BTreeMap<PathBuf, String> {
    fn walk(dir: &Path, out: &mut BTreeMap<PathBuf, String>) {
        let mut entries: Vec<_> = fs::read_dir(dir).unwrap().map(|e| e.unwrap()).collect();
        entries.sort_by_key(|e| e.path());
        for e in entries {
            let p = e.path();
            if p.is_dir() {
                walk(&p, out);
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

impl Fixture {
    fn diagram_at(&self, path: &str) -> Diagram {
        let s = self
            .index
            .diagrams(&self.root)
            .unwrap()
            .into_iter()
            .find(|d| d.path == path)
            .unwrap_or_else(|| panic!("no diagram in {path}"));
        self.index.diagram(&self.root, s.id).unwrap().unwrap()
    }
}

fn arrow<'a>(d: &'a Diagram, from: &str, to: &str) -> &'a zorp_code_intel::DiagramArrow {
    d.arrows
        .iter()
        .find(|a| a.from == from && a.to == to)
        .unwrap_or_else(|| panic!("no arrow {from} -> {to}"))
}

#[test]
fn only_diagram_fences_and_files_are_read() {
    let f = fixture();
    let all = f.index.diagrams(&f.root).unwrap();
    let mut got: Vec<_> = all
        .iter()
        .map(|d| (d.path.as_str(), d.format, d.start_line))
        .collect();
    got.sort_by_key(|g| g.0);
    assert_eq!(
        got,
        vec![
            ("docs/arch.md", DiagramFormat::Mermaid, 10),
            ("docs/flow.puml", DiagramFormat::PlantUml, 2),
            ("docs/nested.mmd", DiagramFormat::Mermaid, 1),
        ]
    );
    let status = f.index.status(&f.root).unwrap().unwrap();
    assert_eq!(status.diagrams, 3);
}

#[test]
fn components_link_to_the_types_they_name_and_every_link_is_inferred() {
    let f = fixture();
    let d = f.diagram_at("docs/arch.md");
    let orders = d.components.iter().find(|c| c.key == "orders").unwrap();
    assert_eq!(orders.label, "Order Service");
    assert_eq!(orders.line, 11);
    let link = &orders.links[0];
    assert_eq!(link.target_kind, LinkTarget::Symbol);
    assert_eq!(link.target_name, "OrderService");
    assert_eq!(link.target_path, "src/orders.rs");
    assert_eq!(link.strength, LinkStrength::Normalized);
    assert!(
        link.evidence.contains("Order Service") && link.evidence.contains("OrderService"),
        "evidence names both sides: {}",
        link.evidence
    );
    // A box naming nothing in the code is linked to nothing, and is not
    // forced onto the closest name.
    let ledger = d.components.iter().find(|c| c.key == "ledger").unwrap();
    assert!(ledger.links.is_empty(), "{:?}", ledger.links);
}

#[test]
fn an_arrow_the_call_graph_backs_is_found_with_a_place_to_look() {
    let f = fixture();
    let d = f.diagram_at("docs/arch.md");
    let a = arrow(&d, "mail", "billing");
    assert_eq!(a.label, "postage");
    assert_eq!(a.support, ArrowSupport::Found);
    assert!(a.forward.resolved >= 1, "{:?}", a.forward);
    let (path, line) = a.forward.example.clone().unwrap();
    assert_eq!((path.as_str(), line), ("src/mailer.rs", 8));
    assert_eq!(a.backward.resolved + a.backward.unresolved, 0);
}

#[test]
fn an_arrow_backed_only_by_an_unresolved_call_is_possible_and_not_found() {
    let f = fixture();
    let d = f.diagram_at("docs/arch.md");
    // `self.billing.charge(total)`: the field's type is not followed, so the
    // call is a name match, counted apart and never as resolved.
    let a = arrow(&d, "orders", "billing");
    assert_eq!(a.label, "charges");
    assert_eq!(a.support, ArrowSupport::Possible);
    assert_eq!(a.forward.resolved, 0);
    assert!(a.forward.unresolved >= 1, "{:?}", a.forward);
}

#[test]
fn an_arrow_with_no_code_path_says_so_and_is_not_shown_as_backed() {
    let f = fixture();
    let d = f.diagram_at("docs/arch.md");
    let a = arrow(&d, "orders", "mail");
    // Both ends link, but OrderService never touches Mailer.
    assert!(!d
        .components
        .iter()
        .find(|c| c.key == "mail")
        .unwrap()
        .links
        .is_empty());
    assert_eq!(a.support, ArrowSupport::None);
    assert_eq!(a.forward.resolved + a.forward.unresolved, 0);
    assert_eq!(a.backward.resolved + a.backward.unresolved, 0);
    // An end with no link cannot be asked about at all.
    assert_eq!(
        arrow(&d, "billing", "ledger").support,
        ArrowSupport::Unlinked
    );
}

#[test]
fn a_call_inside_code_both_boxes_share_is_not_evidence_for_the_arrow() {
    let f = fixture();
    let d = f.diagram_at("docs/nested.mmd");
    let svc = d.components.iter().find(|c| c.key == "svc").unwrap();
    assert_eq!(svc.links[0].target_name, "BillingService");
    let billing = d.components.iter().find(|c| c.key == "billing").unwrap();
    assert_eq!(billing.links.len(), 1, "{:?}", billing.links);
    assert_eq!(billing.links[0].target_path, "src/billing.rs");
    // `charge` calls `round`, and both are in src/billing.rs, which is the
    // whole of the second box: the call never leaves the first box's code
    // for code that is only the second's, so it says nothing either way.
    let a = arrow(&d, "svc", "billing");
    assert_eq!(a.support, ArrowSupport::None, "{a:?}");
}

#[test]
fn plantuml_reads_aliases_and_labels() {
    let f = fixture();
    let d = f.diagram_at("docs/flow.puml");
    let os = d.components.iter().find(|c| c.key == "OS").unwrap();
    assert_eq!(os.label, "Order Service");
    assert_eq!(os.links[0].target_name, "OrderService");
    let a = arrow(&d, "OS", "Mailer");
    assert_eq!(a.label, "confirms");
    assert_eq!(a.support, ArrowSupport::None);
}

#[test]
fn a_symbol_knows_the_diagrams_it_appears_in() {
    let f = fixture();
    let sym = f
        .index
        .symbols(
            &f.root,
            &SymbolQuery {
                path: Some("src/orders.rs".into()),
                ..Default::default()
            },
        )
        .unwrap()
        .rows
        .into_iter()
        .find(|s| s.qualified_name.ends_with("OrderService") && s.kind.as_str() == "struct")
        .unwrap();
    let mut got: Vec<_> = f
        .index
        .diagram_mentions(&f.root, &sym.id)
        .unwrap()
        .into_iter()
        .map(|m| (m.diagram.path, m.component_key))
        .collect();
    got.sort();
    assert_eq!(
        got,
        vec![
            ("docs/arch.md".to_string(), "orders".to_string()),
            ("docs/flow.puml".to_string(), "OS".to_string()),
        ]
    );
}

#[test]
fn an_unchanged_diagram_is_not_parsed_again_and_a_changed_one_is() {
    let mut f = fixture();
    let before: Vec<i64> = f
        .index
        .diagrams(&f.root)
        .unwrap()
        .iter()
        .map(|d| d.id)
        .collect();
    f.index.refresh(&f.root, |_| {}).unwrap();
    let again: Vec<i64> = f
        .index
        .diagrams(&f.root)
        .unwrap()
        .iter()
        .map(|d| d.id)
        .collect();
    assert_eq!(
        before, again,
        "row ids survive a refresh that changed nothing"
    );

    write(
        &f.root,
        "docs/flow.puml",
        &FLOW_PUML.replace("confirms", "notifies"),
    );
    f.index.refresh(&f.root, |_| {}).unwrap();
    let d = f.diagram_at("docs/flow.puml");
    assert!(!before.contains(&d.summary.id));
    assert_eq!(arrow(&d, "OS", "Mailer").label, "notifies");
    // The markdown file did not change, so its diagram kept its row.
    assert!(before.contains(&f.diagram_at("docs/arch.md").summary.id));

    fs::remove_file(f.root.join("docs/flow.puml")).unwrap();
    f.index.refresh(&f.root, |_| {}).unwrap();
    assert_eq!(f.index.diagrams(&f.root).unwrap().len(), 2);
}

#[test]
fn a_diagram_that_does_not_parse_is_a_problem_not_a_failure() {
    let mut f = fixture();
    write(&f.root, "docs/bad.mmd", "flowchart LR\n  a -->\n  [[[\n");
    let report = f.index.refresh(&f.root, |_| {}).unwrap();
    assert!(report.problems >= 1);
    assert_eq!(f.index.diagrams(&f.root).unwrap().len(), 3);
}

#[test]
fn reading_diagrams_leaves_the_tree_as_it_was() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("repo");
    write(&root, "Cargo.toml", CARGO);
    write(&root, "src/lib.rs", LIB_RS);
    write(&root, "src/orders.rs", ORDERS_RS);
    write(&root, "src/billing.rs", BILLING_RS);
    write(&root, "src/mailer.rs", MAILER_RS);
    write(&root, "docs/arch.md", ARCH_MD);
    write(&root, "docs/flow.puml", FLOW_PUML);
    let before = tree_hash(&root);
    let mut index = Index::open(&dir.path().join("code.db")).unwrap();
    index.refresh(&root, |_| {}).unwrap();
    for s in index.diagrams(&root).unwrap() {
        index.diagram(&root, s.id).unwrap().unwrap();
    }
    assert_eq!(before, tree_hash(&root));
}
