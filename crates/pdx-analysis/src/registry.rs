use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::Arc,
};

use pdx_rules::{Operator, RegistryKind, Rules};
use pdxscript::script::syntax::{Entry, SyntaxNode};
use salsa::Database;
pub(crate) mod fields;
mod plain;
mod subtypes;

use crate::{Argument, Code, Diagnostic, Location, Project, Severity, parse};

#[derive(Debug, PartialEq, Eq)]
pub struct Origin {
    pub source: Location,
    pub expansion: Vec<ExpansionFrame>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum ExpansionFrame {
    Call(Location),
    Iteration { site: Location, value: String },
}

#[derive(Debug, PartialEq, Eq)]
pub struct Item {
    pub origin: Origin,
    pub subtypes: BTreeSet<String>,
    // Share the immutable subtree with the parse, including incomplete fields.
    syntax: rowan::GreenNode,
}

impl Item {
    /// Offsets in this view are relative to the item's source range.
    pub fn syntax(&self) -> SyntaxNode {
        SyntaxNode::new_root(self.syntax.clone())
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Definitions {
    /// Plain files that match at least one top-level kind, even when empty.
    pub matched_files: usize,
    pub items: Vec<Arc<Item>>,
    /// Kind, then game id. Retain duplicate declarations in source order.
    pub index: BTreeMap<String, BTreeMap<String, Vec<Arc<Item>>>>,
    pub output: OutputPlan,
    pub diagnostics: Vec<Diagnostic>,
}

#[salsa::tracked(returns(ref))]
pub fn definitions(db: &dyn Database, project: Project) -> Definitions {
    let mut result = Definitions::default();
    let rules = project.rules(db);
    for &file in project.files(db) {
        let path = file.path(db);
        if !crate::engine::is_augmented(path) {
            plain::collect(&mut result, rules, path, parse(db, file).root());
        } else if path == project.entry(db) {
            augmented(&mut result, rules, path, parse(db, file).root());
        }
    }
    result
}

impl Definitions {
    fn item(&mut self, path: &Path, node: &SyntaxNode, subtypes: BTreeSet<String>) -> Arc<Item> {
        let item = Arc::new(Item {
            subtypes,
            origin: Origin {
                source: Location {
                    path: path.into(),
                    range: node.text_range().into(),
                },
                expansion: Vec::new(),
            },
            syntax: node.green().into_owned(),
        });
        self.items.push(item.clone());
        item
    }

    fn insert(&mut self, kind: &RegistryKind, id: String, item: Arc<Item>) {
        self.index
            .entry(kind.name.clone())
            .or_default()
            .entry(id)
            .or_default()
            .push(item);
    }
}

// Subtype filters also identify the owning registry (e.g. country_event).
fn native_kind<'a>(rules: &'a Rules, key: &str) -> Option<&'a RegistryKind> {
    let mut candidates = rules.kinds.values().filter(|kind| {
        kind.key_filter
            .iter()
            .chain(
                kind.subtypes
                    .values()
                    .filter_map(|sub| sub.key_filter.as_ref()),
            )
            .any(|filter| {
                filter.operator == Operator::Assign && filter.keys.iter().any(|k| k == key)
            })
    });
    let kind = candidates.next()?;
    (candidates.next().is_none() && kind.base_type.is_none()).then_some(kind)
}

fn augmented_kind<'a>(
    rules: &'a Rules,
    path: &Path,
    node: &SyntaxNode,
    entry: Option<&Entry>,
    spelling: Option<&str>,
    diagnostics: &mut Vec<Diagnostic>,
) -> Option<&'a RegistryKind> {
    let kinds = &rules.kinds;
    let location = |node: &SyntaxNode| Location {
        path: path.into(),
        range: node.text_range().into(),
    };
    let kind = if let Some(marker) = entry.and_then(Entry::marker) {
        // The parser already reports a colon without a name.
        let name = marker.name()?;
        let Some(kind) = kinds.get(name.text()) else {
            let nearest = kinds
                .keys()
                .min_by_key(|candidate| strsim::levenshtein(name.text(), candidate));
            diagnostics.push(Diagnostic {
                code: Code::UnknownKind,
                severity: Severity::Error,
                location: location(marker.syntax()),
                arguments: nearest
                    .cloned()
                    .map(Argument::SuggestedKind)
                    .into_iter()
                    .collect(),
                related: vec![],
            });

            return None;
        };
        kind
    } else if let Some(kind) = spelling.and_then(|key| native_kind(rules, key)) {
        kind
    } else {
        diagnostics.push(Diagnostic {
            code: Code::MissingRegistryMarker,
            severity: Severity::Error,
            location: location(
                entry
                    .and_then(Entry::key)
                    .as_ref()
                    .map_or(node, |key| key.syntax()),
            ),
            arguments: vec![],
            related: vec![],
        });

        return None;
    };
    Some(kind)
}

fn augmented(
    result: &mut Definitions,
    rules: &Rules,
    path: &Path,
    root: pdxscript::script::syntax::Root,
) {
    let mut filename = path.file_stem().unwrap().to_owned();
    filename.push(".txt");
    for node in root.items() {
        let entry = Entry::cast(node.clone());
        let key = entry.as_ref().and_then(Entry::key);
        let spelling = key.as_ref().map(|k| plain::text(k.syntax()));
        let kind = augmented_kind(
            rules,
            path,
            &node,
            entry.as_ref(),
            spelling.as_deref(),
            &mut result.diagnostics,
        );
        let (Some(kind), Some(key)) = (kind, spelling) else {
            result.item(path, &node, Default::default());
            continue;
        };
        let block = entry.and_then(|e| e.value()).and_then(plain::block);
        let fields = || block.iter().flat_map(|b| b.entries());
        let item = result.item(path, &node, subtypes::classify(rules, kind, &key, fields()));
        if kind.base_type.is_none()
            && let Some(id) = plain::id(kind, &key, fields())
        {
            result.insert(kind, id, item.clone());
        }
        if let Some(directory) = kind.paths.first() {
            result
                .output
                .entry(PathBuf::from(directory).join(&filename))
                .or_default()
                .push(item);
        }
    }
}

pub type OutputPlan = BTreeMap<PathBuf, Vec<Arc<Item>>>;
