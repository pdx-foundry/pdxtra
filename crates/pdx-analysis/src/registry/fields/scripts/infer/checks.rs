//! Keep only the information a signature type alone cannot express. A
//! substituted selector such as PREV is relative to each place it is used.
use super::{Body, Evidence, Forwarding, Graph, Hint, Parameter, Target};
use crate::{
    ArgumentCheck, ParameterType, ScriptArgumentChecks,
    scope::{ArgumentScope, Context},
};
use std::collections::{BTreeMap, BTreeSet};

impl Evidence<'_> {
    fn forward(&self, inner: &ArgumentCheck) -> Option<ArgumentCheck> {
        let Hint::Forward {
            scope, bindings, ..
        } = &self.site.hint
        else {
            unreachable!("only forwarded arguments have a callee")
        };
        let when = bindings.translate(&inner.when, self.check.when.clone())?;
        let scope = if inner.ty.reads_scope() {
            Context::open()
                .at_use(scope)
                .at_use(&inner.scope)
                .argument_scope()
        } else {
            ArgumentScope::default()
        };
        Some(ArgumentCheck {
            when,
            scope,
            ty: inner.ty.clone(),
        })
    }
}

// Resolve conditional uses before inference. A disabled branch cannot
// conflict with an active type in the wrapper. Recursive calls are resolved
// together once the group has types.
pub(super) fn specialize<'a>(
    result: &ScriptArgumentChecks,
    graph: &Graph,
    evidence: Vec<Evidence<'a>>,
) -> Vec<Evidence<'a>> {
    let mut uses = Vec::new();
    for source in evidence {
        let Hint::Forward { target, name, .. } = &source.site.hint else {
            uses.push(source);
            continue;
        };
        let nested = match graph.target(target) {
            Target::Local(_) => result.get(&target.kind).and_then(|s| s.get(&target.id)),
            Target::Library(entry) => Some(&entry.argument_checks),
            Target::Unknown => continue,
        };
        let Some(inner) = nested.and_then(|params| params.get(name)) else {
            uses.push(source);
            continue;
        };
        for check in inner.iter().filter_map(|check| source.forward(check)) {
            uses.push(Evidence {
                parameter: source.parameter,
                site: source.site,
                check,
            });
        }
    }
    uses
}

pub(super) fn collect<'a>(
    result: &mut ScriptArgumentChecks,
    graph: &Graph,
    bodies: &[&Body],
    evidence: &[Evidence<'a>],
    edges: &[Forwarding<'a>],
    types: &BTreeMap<Parameter<'a>, ParameterType>,
) {
    let mut by_parameter = BTreeMap::new();
    for source in evidence {
        if types[&source.parameter] == ParameterType::Unknown
            || graph.local[&bodies[source.parameter.0].key].is_none()
        {
            continue;
        }
        by_parameter
            .entry(source.parameter)
            .or_insert_with(BTreeSet::new)
            .insert(source.check.clone());
    }
    if !edges.is_empty() {
        propagate(&mut by_parameter, edges, types);
    }
    for ((i, name), checks) in by_parameter {
        if checks.len() == 1
            && let Some(check) = checks.first()
            && check.when.is_empty()
            && check.scope == ArgumentScope::default()
            && check.ty == types[&(i, name)]
        {
            continue;
        }
        let key = &bodies[i].key;
        result
            .entry(key.kind.clone())
            .or_default()
            .entry(key.id.clone())
            .or_default()
            .insert(name.to_string(), distinct_inputs(checks));
    }
}

// The summary type alone cannot say which branch is active. Start with the
// known uses, and translate each new check back to callers in the same cycle.
fn propagate<'a>(
    checks: &mut BTreeMap<Parameter<'a>, BTreeSet<ArgumentCheck>>,
    edges: &[Forwarding<'a>],
    types: &BTreeMap<Parameter<'a>, ParameterType>,
) {
    let mut readers = BTreeMap::new();
    for &(caller, site, target) in edges {
        if types[&caller] == ParameterType::Unknown {
            continue;
        }
        checks.entry(caller).or_default();
        readers
            .entry(target)
            .or_insert_with(Vec::new)
            .push(Evidence::new(caller, site, types[&target].clone()));
    }
    let mut pending = checks.clone();
    let mut reached = BTreeMap::new();
    let mut depth = 0;
    while !pending.is_empty() {
        let mut next = BTreeMap::new();
        for (key, uses) in pending {
            for check in distinct_inputs(uses) {
                // Each translated guard can enable another branch, even after
                // a complete turn around the cycle. For an unchanged guard,
                // give its scope bindings one traversal of the component.
                // Otherwise repeated pushes could grow PREV without bound.
                if check.ty.reads_scope() {
                    let first = reached
                        .entry((key, check.when.clone(), check.ty.clone()))
                        .or_insert(depth);
                    if check.scope.pushes > 0 && depth - *first >= readers.len() {
                        continue;
                    }
                }
                for reader in readers.get(&key).into_iter().flatten() {
                    let caller = reader.parameter;
                    if let Some(use_site) = reader.forward(&check)
                        && checks.entry(caller).or_default().insert(use_site.clone())
                    {
                        next.entry(caller)
                            .or_insert_with(BTreeSet::new)
                            .insert(use_site);
                    }
                }
            }
        }
        pending = next;
        depth += 1;
    }
}

// A link reads one slot at a time. Preserve every binding of every slot
// for each guard, expected type and stack depth. Retaining every combination
// of bindings would double the facts at each layer of a branching wrapper.
fn distinct_inputs(checks: BTreeSet<ArgumentCheck>) -> BTreeSet<ArgumentCheck> {
    if checks.len() < 3 {
        return checks;
    }
    let slots: BTreeSet<_> = checks.iter().flat_map(|c| c.scope.slots.keys()).collect();
    let mut seen = BTreeSet::new();
    let mut kept = BTreeSet::new();
    for check in &checks {
        let key = (&check.when, &check.ty, check.scope.pushes);
        let mut new = seen.insert((key, None));
        for &slot in &slots {
            new |= seen.insert((key, Some((slot, check.scope.slots.get(slot)))));
        }
        if new {
            kept.insert(check.clone());
        }
    }
    kept
}
