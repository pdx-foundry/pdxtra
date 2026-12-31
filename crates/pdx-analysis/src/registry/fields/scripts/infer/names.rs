//! Translate a name use back through the calls that supply its parameters.
//! Resolve library forwarding against the same visible definitions as local calls.
use super::super::forward::Forward;
use super::{Body, Graph, Key, Report};
use crate::Location;
use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet, VecDeque},
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::registry::fields::scripts) enum Source {
    Body(Location),
    Insertions(Vec<Location>),
    Library(String),
}

pub(super) fn collect(
    graph: &Graph,
    bodies: &[&Body],
    event_names: &crate::registry::event_names::Names,
    report: &mut Report,
) {
    let mut keys = Vec::new();
    let mut links = Vec::new();
    let mut pending = VecDeque::new();
    for body in bodies {
        if graph.local[&body.key].is_none() {
            continue;
        }
        let i = keys.len();
        keys.push(body.key.clone());
        let names = body.augmented.then_some(event_names);
        for (template, site) in &body.names {
            let mut template = template.clone();
            if let Some(names) = names
                && template.event_parameter().is_some()
            {
                template.pattern.resolve_event(names);
            }
            pending.push_back((i, template, Source::Body(site.clone()), BTreeSet::new()));
        }
        links.extend(
            body.forwards
                .iter()
                .map(|call| (i, Cow::Borrowed(call), names)),
        );
    }
    for kind in ["scripted_trigger", "scripted_effect"] {
        for (id, provided) in graph.libraries.entries(kind) {
            if provided.name_templates.is_empty() {
                continue;
            }
            let i = keys.len();
            keys.push(Key {
                kind: kind.into(),
                id: id.into(),
            });
            let source = Source::Library(
                provided
                    .sources
                    .iter()
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(", "),
            );
            for template in &provided.name_templates {
                if let Some(call) = Forward::imported(template) {
                    links.push((i, Cow::Owned(call), None));
                } else {
                    pending.push_back((i, template.clone(), source.clone(), BTreeSet::new()));
                }
            }
        }
    }
    let mut index = BTreeMap::new();
    for (i, key) in keys.iter().enumerate() {
        index
            .entry(&key.kind)
            .or_insert_with(BTreeMap::new)
            .insert(key.id.clone(), i);
    }
    let mut callers = vec![Vec::new(); keys.len()];
    for (i, call, names) in &links {
        if let Some(scripts) = index.get(&call.kind) {
            for (_, &target) in call.targets(scripts) {
                callers[target].push((*i, call.as_ref(), *names));
            }
        }
    }
    // Only the path inside the current cycle can prevent a later traversal.
    // Outside cycles, equal templates from branching wrappers share one walk.
    let edges = callers
        .iter()
        .enumerate()
        .map(|(i, incoming)| (i, incoming.iter().map(|&(caller, ..)| caller).collect()))
        .collect();
    let mut component = vec![0; keys.len()];
    for (id, group) in super::components(&edges).into_iter().enumerate() {
        for i in group {
            component[i] = id;
        }
    }
    let mut visited = BTreeSet::new();
    while let Some((i, template, source, mut path)) = pending.pop_front() {
        let key = &keys[i];
        let known = report.name_sources.entry(key.clone()).or_default();
        if !visited.insert((i, template.clone(), path.clone())) {
            continue;
        }
        path.insert(i);
        for &(caller, call, names) in &callers[i] {
            if !path.contains(&caller)
                && let Some(mut outer) = call.apply(&template, &key.id)
            {
                if let Some(names) = names
                    && let Some(parameter) = template.event_parameter()
                    && call.bindings.patterns.contains_key(parameter)
                {
                    outer.pattern.resolve_event(names);
                }
                let visited = if component[caller] == component[i] {
                    path.clone()
                } else {
                    BTreeSet::new()
                };
                pending.push_back((caller, outer, source.clone(), visited));
            }
        }
        known.entry(template).or_insert(source);
    }
    for (key, names) in &report.name_sources {
        report
            .name_templates
            .entry(key.kind.clone())
            .or_default()
            .insert(key.id.clone(), names.keys().cloned().collect());
    }
}
