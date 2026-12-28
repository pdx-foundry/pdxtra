use super::{Definitions, ExpansionFrame, Item, plain, variables};
use crate::{
    Argument, Code, Diagnostic, File, Location, Project, Severity, engine::is_augmented, parse,
};
use pdxscript::script::syntax::{Entry, Value};
use salsa::Database;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::Arc,
};

#[derive(Default, Debug, PartialEq, Eq)]
pub(super) struct Modules {
    // Each child splits its parent's source into two runs in traversal order.
    runs: BTreeMap<PathBuf, BTreeMap<usize, usize>>,
    pub(super) diagnostics: Vec<Diagnostic>,
}

impl Modules {
    pub(super) fn includes(&self, path: &Path) -> bool {
        self.runs.contains_key(path)
    }

    fn order(&self, location: &Location) -> usize {
        self.runs
            .get(&location.path)
            .and_then(|runs| runs.range(..=location.range.start).next_back())
            .map_or(usize::MAX, |(_, &order)| order)
    }

    pub(super) fn order_items(&self, definitions: &mut Definitions) {
        if self.runs.len() < 2 {
            return;
        }
        let lists = std::iter::once(&mut definitions.items)
            .chain(
                definitions
                    .index
                    .values_mut()
                    .flat_map(|ids| ids.values_mut()),
            )
            .chain(definitions.output.values_mut());
        for items in lists {
            items.sort_by_key(|item| {
                let origin = &item.origin;
                let site = match origin.expansion.first() {
                    Some(ExpansionFrame::Call(site)) => site,
                    _ => &origin.source,
                };
                self.order(site)
            });
        }
        for items in definitions.output.values_mut() {
            restore_locals(items);
        }
    }
}

// A child can assign a different value to a parent's local. Re-emit shadowed
// assignments in source order when returning to the parent, keeping native
// references (including inline math and inline script calls) intact.
fn restore_locals(items: &mut Vec<Arc<Item>>) {
    let mut locals: BTreeMap<PathBuf, Vec<(String, Arc<Item>)>> = BTreeMap::new();
    let mut active = BTreeMap::new();
    let mut previous = None;
    for item in std::mem::take(items) {
        let path = &item.origin.source.path;
        if previous.as_ref() != Some(path) {
            if let Some(bindings) = locals.get(path) {
                for (name, declaration) in bindings {
                    if active.get(name) != Some(path) {
                        items.push(declaration.clone());
                        active.insert(name.clone(), path.clone());
                    }
                }
            }
            previous = Some(path.clone());
        }
        if let Some(entry) = Entry::cast(item.syntax())
            && variables::declaration(&entry).is_some()
        {
            let name = plain::text(entry.key().unwrap().syntax());
            let bindings = locals.entry(path.clone()).or_default();
            bindings.retain(|(key, _)| *key != name);
            bindings.push((name.clone(), item.clone()));
            active.insert(name, path.clone());
        }
        items.push(item);
    }
}

pub(super) fn is_declaration(entry: &Entry) -> bool {
    entry.marker().is_none()
        && entry
            .key()
            .is_some_and(|key| key.syntax().text() == "module")
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Declaration {
    name: Option<String>,
    location: Location,
}

// Only explicit declarations in the original file can bring in another file.
// Body edits that leave these declarations intact need not change the tree.
#[salsa::tracked(returns(ref))]
fn declarations(db: &dyn Database, file: File) -> Vec<Declaration> {
    let mut declarations = Vec::new();
    for entry in parse(db, file).root().entries().filter(is_declaration) {
        let Some(value) = entry.value() else {
            // The parser reports a missing value.
            continue;
        };
        let name = match &value {
            Value::Scalar(s) => plain::text(s.syntax()),
            _ => String::new(),
        };
        let valid = entry.operator().is_some_and(|op| op.syntax().text() == "=")
            && !name.is_empty()
            && !name.contains(['/', '\\', ':'])
            && name != "."
            && name != "..";
        declarations.push(Declaration {
            name: valid.then_some(name),
            location: Location {
                path: file.path(db).clone(),
                range: value.syntax().text_range().into(),
            },
        });
    }
    declarations
}

#[salsa::tracked(returns(ref))]
pub(super) fn tree(db: &dyn Database, project: Project) -> Modules {
    let sources: BTreeMap<_, _> = project
        .files(db)
        .iter()
        .copied()
        .filter(|file| is_augmented(file.path(db)))
        .map(|file| (file.path(db).as_path(), file))
        .collect();
    let entry = project.entry(db);
    let mut tree = Modules::default();
    if let Some(&file) = sources.get(entry.as_path()) {
        let mut walk = Walk {
            db,
            sources: &sources,
            tree: &mut tree,
            ancestors: entry
                .file_stem()
                .and_then(|s| s.to_str())
                .into_iter()
                .collect(),
            order: 0,
        };
        walk.visit(file, entry.parent().unwrap());
    }
    for path in sources.keys() {
        if !tree.includes(path) {
            tree.diagnostics.push(Diagnostic {
                code: Code::OutsideBuild,
                severity: Severity::Warning,
                location: Location {
                    path: path.to_path_buf(),
                    range: 0..0,
                },
                arguments: vec![],
                scope_source: None,
                related: vec![],
            });
        }
    }
    tree
}

struct Walk<'a> {
    db: &'a dyn Database,
    sources: &'a BTreeMap<&'a Path, File>,
    tree: &'a mut Modules,
    ancestors: Vec<&'a str>,
    order: usize,
}

impl Walk<'_> {
    fn visit(&mut self, file: File, directory: &Path) {
        let mut runs = BTreeMap::from([(0, self.order)]);
        let mut declared = BTreeMap::new();
        for Declaration { name, location } in declarations(self.db, file) {
            let error = |code, arguments, related| Diagnostic {
                code,
                severity: Severity::Error,
                location: location.clone(),
                arguments,
                scope_source: None,
                related,
            };
            let Some(name) = name else {
                self.tree.diagnostics.push(error(
                    Code::InvalidValue,
                    vec![Argument::ExpectedForm("a module name".into())],
                    vec![],
                ));
                continue;
            };
            if let Some(&first) = declared.get(name) {
                self.tree.diagnostics.push(error(
                    Code::DuplicateModule,
                    vec![],
                    vec![Location::clone(first)],
                ));
                continue;
            }
            declared.insert(name, location);
            if self.ancestors.contains(&name.as_str()) {
                self.tree
                    .diagnostics
                    .push(error(Code::CircularModule, vec![], vec![]));
                continue;
            }
            let child = directory.join(format!("{name}.pdx"));
            let source = self.sources.get(child.as_path()).copied();
            let Some(file) = source.filter(|file| !*file.unreadable(self.db)) else {
                if source.is_some() {
                    self.tree.runs.insert(child.clone(), BTreeMap::new());
                }
                self.tree.diagnostics.push(error(
                    Code::MissingModule,
                    vec![Argument::Id(child.display().to_string())],
                    vec![],
                ));
                continue;
            };

            self.ancestors.push(name);
            self.order += 1;
            self.visit(file, &directory.join(name));
            self.ancestors.pop();
            self.order += 1;
            runs.insert(location.range.end, self.order);
        }
        self.tree.runs.insert(file.path(self.db).clone(), runs);
    }
}
