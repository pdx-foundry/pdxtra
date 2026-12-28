use super::{Definitions, ExpansionFrame, Item, plain, variables};
use crate::{
    Argument, Code, Diagnostic, File, Location, Project, Severity, engine::is_augmented, parse,
};
use pdxscript::script::syntax::{Entry, Value};
use salsa::Database;
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    path::{Path, PathBuf},
    sync::Arc,
};

#[derive(Default, Debug, PartialEq, Eq)]
pub(super) struct Modules {
    // Each child splits its parent's source into two runs in traversal order.
    runs: BTreeMap<PathBuf, BTreeMap<usize, usize>>,
    names: BTreeMap<PathBuf, OutputName>,
    pub(super) diagnostics: Vec<Diagnostic>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct OutputName {
    pub stem: String,
    pub site: Location,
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

    pub(super) fn order_items(
        &self,
        db: &dyn Database,
        project: Project,
        definitions: &mut Definitions,
    ) {
        if self.runs.len() > 1 {
            let lists = std::iter::once(&mut definitions.items)
                .chain(
                    definitions
                        .index
                        .values_mut()
                        .flat_map(|ids| ids.values_mut()),
                )
                .chain(definitions.output.values_mut());
            for items in lists {
                items.sort_by_key(|item| self.order(site(item)));
            }
        }

        if definitions.output.is_empty() {
            return;
        }
        // The output preserves each call as a unit. Only move it before the
        // events if every item it expands to is a namespace declaration.
        let mut namespaces = HashSet::new();
        let mut assignments = HashMap::new();
        for group in definitions.items.chunk_by(|a, b| site(a) == site(b)) {
            let location = site(&group[0]);
            if !self.includes(&location.path) {
                continue;
            }
            if group.iter().all(|item| {
                Entry::cast(item.syntax()).is_some_and(|entry| directive(&entry, "namespace"))
            }) {
                namespaces.insert(location);
                continue;
            }
            for item in group {
                if let Some(entry) = Entry::cast(item.syntax())
                    && variables::declaration(&entry).is_some()
                {
                    let key = plain::text(entry.key().unwrap().syntax());
                    assignments
                        .entry(location)
                        .or_insert_with(Vec::new)
                        .push((key[1..].to_owned(), item.clone()));
                }
            }
        }
        for items in definitions.output.values_mut() {
            if !namespaces.is_empty() {
                items.sort_by_key(|item| !namespaces.contains(site(item)));
            }
            if assignments.is_empty() {
                continue;
            }
            place_initial_bindings(items, &assignments);
            if self.runs.len() > 1 {
                restore_bindings(db, project, items, &assignments);
            }
        }
    }
}

fn site(item: &Item) -> &Location {
    match item.origin.expansion.first() {
        Some(ExpansionFrame::Call(site)) => site,
        _ => &item.origin.source,
    }
}

type Bindings = Vec<(String, Arc<Item>)>;

// A first assignment is visible above its declaration. Stop at a write that
// must stay in place, since later initializers can depend on its value.
fn place_initial_bindings(items: &mut Vec<Arc<Item>>, assignments: &HashMap<&Location, Bindings>) {
    let mut seen = BTreeSet::new();
    let mut fixed = BTreeSet::new();
    let mut initial = HashMap::new();
    items.retain(|item| {
        let location = &item.origin.source;
        let Some(writes) = assignments.get(location) else {
            return true;
        };
        let path = &location.path;
        if fixed.contains(path) {
            return true;
        }
        if !item.origin.expansion.is_empty()
            || !Entry::cast(item.syntax())
                .is_some_and(|entry| variables::declaration(&entry).is_some())
            || !seen.insert((path.clone(), &writes[0].0))
        {
            fixed.insert(path.clone());
            return true;
        }
        initial
            .entry(path.clone())
            .or_insert_with(Vec::new)
            .push(item.clone());
        false
    });
    for item in std::mem::take(items) {
        if let Some(declarations) = initial.remove(&item.origin.source.path) {
            items.extend(declarations);
        }
        items.push(item);
    }
}

// Restore the destination source's environment before its next item. Replaying
// just an expanded assignment avoids emitting other effects of its call twice.
fn restore_bindings(
    db: &dyn Database,
    project: Project,
    items: &mut Vec<Arc<Item>>,
    assignments: &HashMap<&Location, Bindings>,
) {
    let mut locals: BTreeMap<PathBuf, Bindings> = BTreeMap::new();
    let mut active: BTreeMap<String, PathBuf> = BTreeMap::new();
    let mut previous = None;
    let mut globals = BTreeMap::new();
    let mut prelude = Vec::new();
    let mut reserved = None;
    for item in std::mem::take(items) {
        let path = &item.origin.source.path;
        let bindings = locals.entry(path.clone()).or_default();
        let writes = assignments
            .get(&item.origin.source)
            .map_or(&[][..], Vec::as_slice);
        if previous.as_ref() != Some(path) {
            active.retain(|name, owner| {
                if owner == path || bindings.iter().chain(writes).any(|(key, _)| key == name) {
                    return true;
                }
                if let Some(value) = variables::globals(db, project).values.get(name) {
                    let restore = globals.entry(name.clone()).or_insert_with(|| {
                        let reserved = reserved.get_or_insert_with(|| {
                            variables::scripted_variable_names(db, project)
                                .cloned()
                                .collect()
                        });
                        restore_global(name, value, &item, &mut prelude, reserved)
                    });
                    items.push(Arc::clone(restore));
                }
                false
            });
            for (name, declaration) in bindings.iter() {
                if active.get(name) != Some(path) {
                    items.push(declaration.clone());
                    active.insert(name.clone(), path.clone());
                }
            }
            previous = Some(path.clone());
        }
        for (name, declaration) in writes {
            bindings.retain(|(key, _)| key != name);
            bindings.push((name.clone(), declaration.clone()));
            active.insert(name.clone(), path.clone());
        }
        items.push(item);
    }
    items.splice(0..0, prelude);
}

// A library exports the variable's form only. Save its native value before
// the first local assignment, using a name absent from all input scopes.
fn restore_global(
    name: &str,
    value: &variables::Resolved,
    at: &Item,
    prelude: &mut Vec<Arc<Item>>,
    reserved: &mut BTreeSet<String>,
) -> Arc<Item> {
    let assignment = |key: &str, value: &str| {
        let text = format!("@{key} = {value}");
        let tree = pdxscript::script::parse_syntax(&text, pdxscript::script::Mode::Plain);
        let node = tree.root().items().next().unwrap();
        Arc::new(Item {
            emission: None,
            origin: at.origin.clone(),
            subtypes: BTreeSet::new(),
            map: None,
            offset: at.offset,
            syntax: node.green().into_owned(),
        })
    };
    if let variables::Resolved::Literal(text) = value
        && !text.is_empty()
        && text
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '_' | '.' | '+' | '-'))
    {
        return assignment(name, text);
    }
    let mut backup = format!("pdxtra_global_{name}");
    while !reserved.insert(backup.clone()) {
        backup.push('_');
    }
    prelude.push(assignment(&backup, &format!("@{name}")));
    assignment(name, &format!("@{backup}"))
}

pub(super) fn directive(entry: &Entry, key: &str) -> bool {
    entry.marker().is_none() && entry.key().is_some_and(|k| k.syntax().text() == key)
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Declaration {
    name: Option<String>,
    location: Location,
}

#[derive(Default, Debug, PartialEq, Eq)]
struct Declarations {
    children: Vec<Declaration>,
    outputs: Vec<Declaration>,
}

// Only directives in the original file affect the module tree.
#[salsa::tracked(returns(ref))]
fn declarations(db: &dyn Database, file: File) -> Declarations {
    let mut declarations = Declarations::default();
    for entry in parse(db, file).root().entries() {
        let list = if directive(&entry, "module") {
            &mut declarations.children
        } else if directive(&entry, "output_name") {
            &mut declarations.outputs
        } else {
            continue;
        };
        let Some(value) = entry.value() else {
            // The parser reports a missing value.
            continue;
        };
        let name = match &value {
            Value::Scalar(s) if entry.operator().is_some_and(|op| op.syntax().text() == "=") => {
                Some(plain::text(s.syntax()))
            }
            _ => None,
        };
        list.push(Declaration {
            name,
            location: Location {
                path: file.path(db).clone(),
                range: value.syntax().text_range().into(),
            },
        });
    }
    declarations
}

// Check the component before joining it to any registry directory. Windows
// reserves device names even with a suffix, e.g. COM1.backup.txt.
pub(super) fn portable_stem(name: &str, suffix_len: usize) -> bool {
    if name.is_empty()
        || name.len() + suffix_len > 255
        || name.ends_with(['.', ' '])
        || name.contains(['/', '\\', ':', '*', '?', '"', '<', '>', '|'])
        || name.chars().any(|c| c < ' ')
    {
        return false;
    }
    let device = name
        .split('.')
        .next()
        .unwrap()
        .trim_end()
        .to_ascii_uppercase();
    !matches!(
        device.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) && !matches!(
        device
            .strip_prefix("COM")
            .or_else(|| device.strip_prefix("LPT")),
        Some("1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³")
    )
}

#[salsa::tracked(returns(ref))]
pub(super) fn output_name(db: &dyn Database, project: Project, file: File) -> Option<OutputName> {
    tree(db, project).names.get(file.path(db)).cloned()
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
            owners: BTreeMap::new(),
        };
        walk.visit(file, entry.parent().unwrap(), None, None);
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
    owners: BTreeMap<String, Location>,
}

impl Walk<'_> {
    fn resolve_name(
        &mut self,
        file: File,
        declaration: Option<&Location>,
        inherited: Option<&OutputName>,
    ) -> Option<OutputName> {
        let outputs = &declarations(self.db, file).outputs;
        let report = |code, location: &Location, related| Diagnostic {
            code,
            severity: Severity::Error,
            location: location.clone(),
            arguments: vec![],
            scope_source: None,
            related,
        };
        for duplicate in outputs.iter().skip(1) {
            self.tree.diagnostics.push(report(
                Code::DuplicateOutputName,
                &duplicate.location,
                vec![outputs[0].location.clone()],
            ));
        }
        if self.ancestors.len() > 2 {
            if let Some(first) = outputs.first() {
                self.tree
                    .diagnostics
                    .push(report(Code::NestedOutputName, &first.location, vec![]));
            }
            return inherited.cloned();
        }

        let path = file.path(self.db);
        let (name, site) = match outputs.first() {
            Some(output) => (
                output.name.as_deref().unwrap_or_default(),
                output.location.clone(),
            ),
            None => (
                path.file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or_default(),
                declaration.cloned().unwrap_or_else(|| Location {
                    path: path.clone(),
                    range: 0..0,
                }),
            ),
        };
        if !portable_stem(name, ".txt".len()) {
            self.tree
                .diagnostics
                .push(report(Code::InvalidOutputName, &site, vec![]));
            return None;
        }
        let key = super::output_key(name);
        if let Some(first) = self.owners.get(&key) {
            self.tree.diagnostics.push(report(
                Code::ConflictingOutputName,
                &site,
                vec![first.clone()],
            ));
        } else {
            self.owners.insert(key, site.clone());
        }
        Some(OutputName {
            stem: name.to_owned(),
            site,
        })
    }

    fn visit(
        &mut self,
        file: File,
        directory: &Path,
        declaration: Option<&Location>,
        inherited: Option<&OutputName>,
    ) {
        let output = self.resolve_name(file, declaration, inherited);
        let mut runs = BTreeMap::from([(0, self.order)]);
        let mut declared = BTreeMap::new();
        for Declaration { name, location } in &declarations(self.db, file).children {
            let error = |code, arguments, related| Diagnostic {
                code,
                severity: Severity::Error,
                location: location.clone(),
                arguments,
                scope_source: None,
                related,
            };
            let Some(name) = name.as_ref().filter(|name| {
                !name.is_empty()
                    && !name.contains(['/', '\\', ':'])
                    && *name != "."
                    && *name != ".."
            }) else {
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
            self.visit(file, &directory.join(name), Some(location), output.as_ref());
            self.ancestors.pop();
            self.order += 1;
            runs.insert(location.range.end, self.order);
        }
        if let Some(name) = output {
            self.tree.names.insert(file.path(self.db).clone(), name);
        }
        self.tree.runs.insert(file.path(self.db).clone(), runs);
    }
}
