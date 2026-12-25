use super::{Checker, index, level, names};
use crate::{
    Definitions, Diagnostic, File, Project, ResolvedReference, Severity, definitions,
    registry::{file_definitions, rule_tables},
};
use salsa::Database;
use std::collections::{BTreeMap, BTreeSet};

pub(super) type Enums = BTreeMap<String, BTreeMap<String, String>>;

#[salsa::tracked(returns(ref))]
fn enum_index(db: &dyn Database, project: Project, complete: bool) -> Enums {
    let mut enums = Enums::new();
    if !complete {
        return enums;
    }
    let rules = project.rules(db);
    let local = crate::registry::enum_members(db, project);
    for members in std::iter::once(local).chain(project.libraries(db).map(|f| &f.enum_members)) {
        for (name, names) in members {
            if !names.is_empty() && rules.complex_enums.contains_key(name) {
                enums
                    .entry(name.clone())
                    .or_default()
                    .extend(names.iter().map(|s| (s.to_ascii_lowercase(), s.clone())));
            }
        }
    }
    enums
}

#[derive(Debug, PartialEq, Eq)]
struct Group<T> {
    kind: String,
    id: String,
    entries: Vec<T>,
}

fn push_group<T>(out: &mut Vec<Group<T>>, kind: &str, id: &str, entries: Vec<T>) {
    if !entries.is_empty() {
        out.push(Group {
            kind: kind.into(),
            id: id.into(),
            entries,
        });
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
struct FileFields {
    diagnostics: Vec<Group<Diagnostic>>,
    names: Vec<Group<names::Occurrence>>,
}

#[salsa::tracked(returns(ref))]
fn file_fields(db: &dyn Database, project: Project, file: File, complete: bool) -> FileFields {
    let definitions = &file_definitions(db, project, file).definitions;
    if definitions.index.is_empty() {
        return FileFields::default();
    }
    check_bodies(db, project, complete, definitions, None)
}

fn check_bodies(
    db: &dyn Database,
    project: Project,
    complete: bool,
    definitions: &Definitions,
    mut sites: Option<&mut Vec<ResolvedReference>>,
) -> FileFields {
    let prepared = rule_tables(db, project);
    let rules = prepared.borrow_owner();
    let tables = prepared.borrow_dependent();
    let enums = enum_index(db, project, complete);
    let indexes: Vec<_> = std::iter::once(index(db, project, complete))
        .chain(project.libraries(db).map(|facts| &facts.ids))
        .collect();
    let mut checked = FileFields::default();
    for (kind, ids) in &definitions.index {
        let Some(bodies) = rules.bodies.get(kind) else {
            continue;
        };
        let default = rules.kinds[kind]
            .severity
            .as_deref()
            .and_then(level)
            .unwrap_or(Severity::Error);
        for (id, items) in ids {
            let mut diagnostics = Vec::new();
            let mut names = Vec::new();
            for item in items {
                let checker = Checker {
                    item,
                    names: &mut names,
                    aliases: &tables.aliases,
                    links: &tables.links,
                    out: Vec::new(),
                    sites: sites.as_deref_mut(),
                    rules,
                    indexes: &indexes,
                    enums,
                    complete,
                    default,
                };
                checker.check_item(bodies, &mut diagnostics);
            }
            push_group(&mut checked.diagnostics, kind, id, diagnostics);
            push_group(&mut checked.names, kind, id, names);
        }
    }
    checked
}

// Reader edits do not change the project-wide set of names.
#[salsa::tracked(returns(ref))]
fn file_setters(db: &dyn Database, project: Project, file: File) -> names::Sets {
    let fields = file_fields(db, project, file, true);
    names::setters(fields.names.iter().flat_map(|group| &group.entries))
}

/// Local names written by matched value_set rules, without library names.
/// Exports use the winning alternatives from a complete check, even for a
/// library whose own diagnostics skip reference checks.
#[salsa::tracked(returns(ref))]
pub fn value_sets(db: &dyn Database, project: Project) -> BTreeMap<String, BTreeSet<String>> {
    let mut local = names::Sets::new();
    for &file in project.files(db) {
        for (set, names) in file_setters(db, project, file) {
            local
                .entry(set.clone())
                .or_default()
                .extend(names.iter().cloned());
        }
    }
    local
}

// A reader depends on all setters, but cannot change which rule won in a body.
#[salsa::tracked(returns(ref))]
fn file_reads(db: &dyn Database, project: Project, file: File) -> Vec<Group<Diagnostic>> {
    let fields = file_fields(db, project, file, true);
    let mut errors = Vec::new();
    let sources = names::sources(value_sets(db, project), project.libraries(db));
    for group in &fields.names {
        let diagnostics = group
            .entries
            .iter()
            .filter_map(|entry| entry.diagnostic(&sources))
            .collect();
        push_group(&mut errors, &group.kind, &group.id, diagnostics);
    }
    errors
}

pub(crate) fn diagnostics(
    db: &dyn Database,
    project: Project,
    complete: bool,
    out: &mut Vec<Diagnostic>,
) {
    let mut fields: Vec<&Group<Diagnostic>> = Vec::new();
    let mut reads = Vec::new();
    for &file in project.files(db) {
        let checked = file_fields(db, project, file, complete);
        fields.extend(&checked.diagnostics);
        if !checked.names.is_empty() {
            reads.extend(file_reads(db, project, file));
        }
    }

    // Match the project index order, keeping duplicate IDs in file order.
    // Reader errors follow all field errors, including those in later files.
    for mut groups in [fields, reads] {
        groups.sort_by_key(|group| (&group.kind, &group.id));
        for group in groups {
            out.extend_from_slice(&group.entries);
        }
    }
}

// Successful sites are collected on demand, not retained across edits.
pub(crate) fn mutation_sites(
    db: &dyn Database,
    project: Project,
    complete: bool,
) -> Vec<ResolvedReference> {
    let mut sites = Vec::new();
    let checked = check_bodies(
        db,
        project,
        complete,
        definitions(db, project),
        Some(&mut sites),
    );
    let local = names::setters(checked.names.iter().flat_map(|group| &group.entries));
    let sources = names::sources(&local, project.libraries(db));
    sites.extend(
        checked
            .names
            .into_iter()
            .flat_map(|group| group.entries)
            .filter_map(|entry| entry.into_site(&sources)),
    );
    sites
}
