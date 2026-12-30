//! Only scalar fields directly inside an event in a module declare FROM slots.
use super::{Item, Origin, file_definitions, on_actions, plain};
use crate::{Argument, Code, Diagnostic, Location, Project, Severity};
use pdxscript::script::syntax::{Entry, SyntaxNode, Value};
use salsa::Database;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

// Stellaris exposes FROM through FROMFROMFROMFROM in event effects.
pub(super) const DEPTH: usize = 4;

impl Item {
    /// Whether to omit this field from native field checks and generated script.
    pub fn is_event_scope_declaration(&self, node: &SyntaxNode) -> bool {
        self.event_scope(node).is_some()
    }

    fn event_scope(&self, node: &SyntaxNode) -> Option<(usize, String)> {
        if !self.emission.as_ref()?.event || node.parent()?.parent()?.parent().is_some() {
            return None;
        }
        let entry = Entry::cast(node.clone())?;
        let key = plain::text(entry.key()?.syntax()).to_ascii_lowercase();
        let depth = key.len() / 4;
        if !(1..=DEPTH).contains(&depth)
            || !key.trim_start_matches("from").is_empty()
            || entry.marker().is_some()
            || entry.operator()?.syntax().text() != "="
        {
            return None;
        }
        let Value::Scalar(value) = entry.value()? else {
            return None;
        };
        // A preserved inline script is plain game script, even inside a module.
        let span: std::ops::Range<usize> = node.text_range().into();
        if self
            .map
            .as_ref()
            .is_some_and(|map| map.overlaps_call(self.offset + span.start..self.offset + span.end))
        {
            return None;
        }
        Some((depth - 1, plain::text(value.syntax())))
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Requirement {
    pub scope: String,
    pub location: Location,
}

type Slots = BTreeMap<usize, Requirement>;

#[derive(Default, Debug, PartialEq, Eq)]
pub(super) struct Contracts {
    pub bodies: HashMap<Origin, Slots>,
    pub unique: BTreeMap<String, Origin>,
    pub actions: BTreeMap<String, BTreeSet<String>>,
    pub diagnostics: Vec<Diagnostic>,
}

#[salsa::tracked(returns(ref))]
pub(super) fn contracts(db: &dyn Database, project: Project) -> Contracts {
    let mut result = Contracts::default();
    let tables = &project.rules(db).scopes;
    if !project
        .files(db)
        .iter()
        .any(|file| crate::engine::is_augmented(file.path(db)))
    {
        return result;
    }
    result.actions = on_actions::custom_events(db, project);
    let attached: HashSet<_> = result.actions.values().flatten().cloned().collect();
    let mut seen = HashSet::new();
    for &file in project.files(db) {
        let definitions = &file_definitions(db, project, file).definitions;
        let Some(events) = definitions.index.get("event") else {
            continue;
        };
        for (id, items) in events {
            for item in items {
                if item.emission.is_some() {
                    result.collect(tables, item);
                }
                // A duplicate in plain script also makes this ID ambiguous.
                if !seen.insert(id) {
                    result.unique.remove(id);
                } else if result.bodies.contains_key(&item.origin) || attached.contains(id) {
                    result.unique.insert(id.clone(), item.origin.clone());
                }
            }
        }
    }
    result
}

impl Contracts {
    pub fn for_call(&self, id: &str) -> Option<&Slots> {
        self.bodies.get(self.unique.get(id)?)
    }

    pub(super) fn collect(&mut self, tables: &pdx_rules::ScopeTables, item: &Item) {
        let Some(body) = Entry::cast(item.syntax())
            .and_then(|e| e.value())
            .and_then(plain::block)
        else {
            return;
        };
        for field in body.entries() {
            let Some((index, name)) = item.event_scope(field.syntax()) else {
                continue;
            };
            let location = item.origin_at(field.syntax().text_range().into()).source;
            let Some(scope) = crate::scope::declared_type(tables, &name) else {
                self.diagnostics.push(Diagnostic {
                    code: Code::InvalidValue,
                    severity: Severity::Error,
                    location,
                    arguments: vec![Argument::ExpectedForm("a known scope type".into())],
                    scope_source: None,
                    related: vec![],
                });
                continue;
            };
            let slots = self.bodies.entry(item.origin.clone()).or_default();
            if let Some(first) = slots.get(&index) {
                self.diagnostics.push(Diagnostic {
                    code: Code::DuplicateField,
                    severity: Severity::Error,
                    location,
                    arguments: vec![Argument::FieldName("from".repeat(index + 1))],
                    scope_source: None,
                    related: vec![first.location.clone()],
                });
            } else {
                slots.insert(index, Requirement { scope, location });
            }
        }
    }
}
