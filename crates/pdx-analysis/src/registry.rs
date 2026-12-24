use std::{collections::BTreeMap, path::PathBuf, sync::Arc};

use pdxscript::script::syntax::{Entry, SyntaxNode};
use salsa::Database;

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
    pub items: Vec<Arc<Item>>,
    /// Kind, then game id. Retain duplicate declarations in source order.
    pub index: BTreeMap<String, BTreeMap<String, Vec<Arc<Item>>>>,
    pub output: OutputPlan,
    pub diagnostics: Vec<Diagnostic>,
}

#[salsa::tracked(returns(ref))]
pub fn definitions(db: &dyn Database, project: Project) -> Definitions {
    let mut result = Definitions::default();
    let path = project.entry(db);
    let Some(&file) = project.files(db).iter().find(|file| file.path(db) == path) else {
        return result;
    };
    if !path.extension().is_some_and(|ext| ext == "pdx") {
        return result;
    }
    let mut filename = path.file_stem().unwrap().to_owned();
    filename.push(".txt");
    let kinds = &project.rules(db).kinds;
    let location = |node: &SyntaxNode| Location {
        path: path.clone(),
        range: node.text_range().into(),
    };
    for node in parse(db, file).root().items() {
        let item = Arc::new(Item {
            origin: Origin {
                source: location(&node),
                expansion: Vec::new(),
            },
            syntax: node.green().into_owned(),
        });
        result.items.push(item.clone());
        let entry = Entry::cast(node.clone());
        let key = entry.as_ref().and_then(Entry::key);
        let Some(marker) = entry.as_ref().and_then(Entry::marker) else {
            result.diagnostics.push(Diagnostic {
                code: Code::MissingRegistryMarker,
                severity: Severity::Error,
                location: location(key.as_ref().map_or(&node, |key| key.syntax())),
                arguments: vec![],
                related: vec![],
            });
            continue;
        };
        // The parser already reports a colon without a name.
        let Some(name) = marker.name() else { continue };
        let Some(kind) = kinds.get(name.text()) else {
            let nearest = kinds
                .keys()
                .min_by_key(|candidate| strsim::levenshtein(name.text(), candidate));
            result.diagnostics.push(Diagnostic {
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
            continue;
        };
        let Some(key) = key else { continue };
        let id = key.syntax().text().to_string();
        result
            .index
            .entry(kind.name.clone())
            .or_default()
            .entry(id)
            .or_default()
            .push(item.clone());
        if let Some(directory) = kind.paths.first() {
            result
                .output
                .entry(PathBuf::from(directory).join(&filename))
                .or_default()
                .push(item);
        }
    }
    result
}

pub type OutputPlan = BTreeMap<PathBuf, Vec<Arc<Item>>>;
