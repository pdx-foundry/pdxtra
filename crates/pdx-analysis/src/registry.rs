use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::Arc,
};

use pdx_rules::{Operator, RegistryKind, Rules};
use pdxscript::script::syntax::{Entry, SyntaxNode};
use salsa::Database;
pub(crate) mod fields;
pub(crate) mod inline;
pub use inline::InlineStats;
mod enums;
mod plain;
mod subtypes;

use crate::{Argument, Code, Diagnostic, Location, Project, Severity, parse};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Origin {
    pub source: Location,
    pub expansion: Vec<ExpansionFrame>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExpansionFrame {
    Call(Location),
    Iteration { site: Location, value: String },
}

#[derive(Debug, PartialEq, Eq)]
pub struct Item {
    pub origin: Origin,
    pub subtypes: BTreeSet<String>,
    map: Option<Arc<inline::SourceMap>>,
    offset: usize,
    // Share the immutable subtree with the parse, including incomplete fields.
    syntax: rowan::GreenNode,
}

impl Item {
    /// Map item-relative UTF-8 byte offsets in [Self::syntax] to the original
    /// source and outermost-first calls. Spans crossing a call belong to its caller.
    pub fn origin_at(&self, span: std::ops::Range<usize>) -> Origin {
        let range = self.offset + span.start..self.offset + span.end;
        if let Some(map) = &self.map {
            return map.origin(range);
        }
        Origin {
            source: Location {
                path: self.origin.source.path.clone(),
                range,
            },
            expansion: vec![],
        }
    }

    /// Offsets are relative to the expanded item.
    pub fn syntax(&self) -> SyntaxNode {
        SyntaxNode::new_root(self.syntax.clone())
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Definitions {
    /// Plain files that match at least one top-level kind, even when empty.
    pub matched_files: usize,
    pub inline: InlineStats,
    pub items: Vec<Arc<Item>>,
    /// Kind, then game id. Retain duplicate declarations in source order.
    pub index: BTreeMap<String, BTreeMap<String, Vec<Arc<Item>>>>,
    pub enum_members: enums::Members,
    pub(crate) enum_declarations: BTreeMap<String, std::collections::HashSet<Location>>,
    pub output: OutputPlan,
    pub diagnostics: Vec<Diagnostic>,
}

#[salsa::tracked(returns(ref))]
pub fn definitions(db: &dyn Database, project: Project) -> Definitions {
    let mut result = Definitions::default();
    let rules = project.rules(db);
    let patterns = enums::patterns(rules);
    for pattern in &patterns {
        result
            .enum_members
            .insert(pattern.name.into(), BTreeSet::new());
    }
    let mut expander = inline::Expander {
        db,
        project,
        scripts: inline::scripts(db, project),
        sites: Default::default(),
        stats: Default::default(),
        diagnostics: vec![],
    };
    for &file in project.files(db) {
        let path = file.path(db);
        if pdx_localization::is_localization(path) || inline::script_name(path).is_some() {
            continue;
        }
        let augmented_file = crate::engine::is_augmented(path);
        let original = parse(db, file);
        let source = file.text(db);
        let (text, map) = expander
            .file(source, path, original.root())
            .map(|expanded| (expanded.text, Arc::new(expanded.map)))
            .unzip();
        let tree = text
            .as_ref()
            .map(|text| pdxscript::script::parse_syntax(text, crate::engine::mode(path)));
        let tree = tree.as_ref().unwrap_or(original);
        let start = result.diagnostics.len();
        result
            .diagnostics
            .extend(crate::tree_diagnostics(path, tree));
        if !augmented_file {
            for pattern in &patterns {
                pattern.collect(path, tree.root(), map.as_deref(), &mut result);
            }
            plain::collect(&mut result, rules, path, tree.root(), map.as_ref());
        } else if path == project.entry(db) {
            augmented(&mut result, rules, path, tree.root(), map.as_ref());
        }
        if let Some(map) = map {
            for diagnostic in &mut result.diagnostics[start..] {
                inline::locate(diagnostic, map.origin(diagnostic.location.range.clone()));
            }
        }
    }
    result.inline = expander.stats;
    result.inline.distinct_sites = expander.sites.len();
    result.inline.definitions = result
        .index
        .values()
        .flat_map(|ids| ids.values().flatten())
        .filter(|item| !item.origin.expansion.is_empty())
        .count();
    result.diagnostics.extend(expander.diagnostics);
    result
}

impl Definitions {
    fn item(
        &mut self,
        map: Option<&Arc<inline::SourceMap>>,
        path: &Path,
        node: &SyntaxNode,
        subtypes: BTreeSet<String>,
    ) -> Arc<Item> {
        let item = Arc::new(Item {
            subtypes,
            map: map.cloned(),
            offset: node.text_range().start().into(),
            origin: map.map_or_else(
                || Origin {
                    source: Location {
                        path: path.into(),
                        range: node.text_range().into(),
                    },
                    expansion: Vec::new(),
                },
                |map| map.origin(node.text_range().into()),
            ),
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
    map: Option<&Arc<inline::SourceMap>>,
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
            result.item(map, path, &node, Default::default());
            continue;
        };
        let block = entry.and_then(|e| e.value()).and_then(plain::block);
        let fields = || block.iter().flat_map(|b| b.entries());
        let item = result.item(
            map,
            path,
            &node,
            subtypes::classify(rules, kind, &key, fields()),
        );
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
