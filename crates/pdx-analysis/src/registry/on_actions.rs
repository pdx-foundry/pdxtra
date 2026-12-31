//! Hook names come from engine rules and imported registries. Only engine
//! rules supply scope information independently of a fire_on_action call.
use super::{
    Item,
    fields::{self, Index},
    file_definitions, plain,
    variables::{self, Resolved, Values},
};
use crate::Project;
use pdx_rules::{Expression, Rule, RuleValue, Rules};
use pdxscript::script::syntax::{Entry, Kind, SyntaxNode, Value};
use salsa::Database;
use std::collections::{BTreeMap, BTreeSet};

pub(super) fn rule<'a>(
    rules: &'a Rules,
    id: &str,
    known: impl Fn(&str, Option<&str>, &str) -> bool,
) -> Option<&'a Rule> {
    rules
        .tables
        .get("on_actions")?
        .iter()
        .find(|rule| match &rule.value {
            RuleValue::Scalar(Expression::Template {
                prefix,
                reference,
                suffix,
            }) => id
                .strip_prefix(prefix)
                .and_then(|s| s.strip_suffix(suffix))
                .is_some_and(|name| {
                    matches!(reference.as_ref(), Expression::Kind {name: kind, subtype}
                    if known(kind, subtype.as_deref(), name))
                }),
            _ => rule.literal_value() == Some(id),
        })
}

// Template names can depend on definitions in any module, including the
// current one. Check their referenced subtype after building the index.
pub(super) fn candidate(rules: &Rules, libraries: &[&Index], id: &str) -> bool {
    libraries.iter().any(|index| {
        index
            .get("on_action")
            .is_some_and(|ids| ids.contains_key(id))
    }) || rule(rules, id, |_, _, _| true).is_some()
}

// A marked declaration can have additional contributions in plain files.
pub(super) fn custom_events(
    db: &dyn Database,
    project: Project,
) -> BTreeMap<String, BTreeSet<String>> {
    let mut hooks = BTreeMap::new();
    let mut contributions = Vec::new();
    for &file in project.files(db) {
        let part = file_definitions(db, project, file);
        let Some(actions) = part.definitions.index.get("on_action") else {
            continue;
        };
        if crate::engine::is_augmented(file.path(db)) {
            for (name, items) in actions {
                if items.iter().any(|item| {
                    Entry::cast(item.syntax())
                        .and_then(|e| e.marker())
                        .is_some()
                }) {
                    hooks.entry(name.clone()).or_insert_with(BTreeSet::new);
                }
            }
        }
        contributions.push((file, part, actions));
    }
    for (file, part, actions) in contributions {
        let values = std::cell::LazyCell::new(|| {
            part.variables
                .resolve(db, project, file, variables::Check::FormsOnly)
        });
        let names = crate::engine::is_augmented(file.path(db))
            .then(|| super::event_names::names(db, project));
        for (name, items) in actions {
            let Some(ids) = hooks.get_mut(name) else {
                continue;
            };
            for item in items {
                visit_events(item, &values, |_, id| {
                    ids.insert(match names {
                        Some(names) => names.resolve(id),
                        None => id,
                    });
                });
            }
        }
    }
    hooks
}

pub(super) fn visit_events(
    item: &Item,
    values: &Values,
    mut visit: impl FnMut(&SyntaxNode, String),
) {
    let mut listed = |node: &SyntaxNode| {
        let offset = item.offset + usize::from(node.text_range().start());
        if let Resolved::Literal(id) = fields::scalar(node, values.get(&offset))
            && id != "0"
        {
            visit(node, id);
        }
    };
    let node = item.syntax();
    let Some(body) = Entry::cast(node)
        .and_then(|e| e.value())
        .and_then(plain::block)
    else {
        return;
    };
    for field in body.entries() {
        let Some(key) = field.key() else { continue };
        let Some(list) = field.value().and_then(plain::block) else {
            continue;
        };
        let key = plain::text(key.syntax());
        if key.eq_ignore_ascii_case("events") {
            for event in list
                .syntax()
                .children()
                .filter(|n| n.kind() == Kind::Scalar)
            {
                listed(&event);
            }
        } else if key.eq_ignore_ascii_case("random_events") {
            for entry in list.entries() {
                if let Some(Value::Scalar(event)) = entry.value() {
                    listed(event.syntax());
                }
            }
        }
    }
}
