//! Keep only the information a signature type alone cannot express. A
//! substituted selector such as PREV is relative to each place it is used.
use super::{Body, Evidence, Forwarding, Graph, Hint, Parameter, Report, Target};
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
        let mut check = inner.clone();
        check.when = when;
        if check.ty.script().is_some() {
            check.map_selectors(|parts| bindings.forward_parts(parts));
            // Keep one step per wrapper before a selector, including a
            // branch that leaves the scope unchanged. This keeps paths
            // aligned when combining alternatives from the same call.
            if !scope.selectors.is_empty() || !check.steps.is_empty() {
                check.steps.insert(0, [scope.clone()].into());
                return Some(check);
            }
        } else if !check.ty.reads_scope() {
            return Some(check);
        }
        check.scope = Context::open()
            .at_use(&scope.context)
            .at_use(&check.scope)
            .argument_scope();
        Some(check)
    }
}

// A wrapper can forward the same script in two different selectors at
// every level. Factor a single differing step, keeping correlated choices
// separate. This preserves paths such as selecting THIS at every level.
fn combine_selectors(left: &mut ArgumentCheck, right: &ArgumentCheck) -> bool {
    if left.when != right.when
        || left.scope != right.scope
        || left.ty != right.ty
        || left.steps.len() != right.steps.len()
    {
        return false;
    }
    let mut differing = left
        .steps
        .iter_mut()
        .zip(&right.steps)
        .filter(|(a, b)| **a != **b);
    let Some((a, b)) = differing.next() else {
        return true;
    };
    if differing.next().is_some() {
        return false;
    }
    a.extend(b.iter().cloned());
    true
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
        let start = uses.len();
        for check in inner.iter().filter_map(|check| source.forward(check)) {
            if !check.steps.is_empty()
                && uses[start..]
                    .iter_mut()
                    .any(|prior| combine_selectors(&mut prior.check, &check))
            {
                continue;
            }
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
    report: &mut Report,
    graph: &Graph,
    bodies: &[&Body],
    evidence: &[Evidence<'a>],
    edges: &[Forwarding<'a>],
    types: &BTreeMap<Parameter<'a>, ParameterType>,
) {
    let mut by_parameter = BTreeMap::new();
    let mut record_insertion =
        |(i, name): Parameter, check: &ArgumentCheck, location: &crate::Location| {
            if check.ty.script().is_none() {
                return;
            }
            let sites = report
                .insertions
                .entry(bodies[i].key.clone())
                .or_default()
                .entry(name.into())
                .or_default()
                .entry(check.clone())
                .or_default();
            if !sites.contains(location) {
                sites.push(location.clone());
            }
        };
    for source in evidence {
        if types[&source.parameter] == ParameterType::Unknown
            || graph.local[&bodies[source.parameter.0].key].is_none()
        {
            continue;
        }
        let (index, name) = source.parameter;
        let mut check = source.check.clone();
        if let Some(ty) = bodies[index].written(name).and_then(|p| p.ty.as_ref()) {
            // Written types apply even where a use supplied only a token hint.
            // Keep the site for relative selectors and script insertions.
            if ty.reads_scope() {
                if !check.ty.reads_scope() {
                    check.scope = match &source.site.hint {
                        Hint::Scope(_, scope) | Hint::Operand(_, scope) => scope.clone(),
                        Hint::Forward { scope, .. } => scope.context.clone(),
                        _ => ArgumentScope::default(),
                    };
                }
                check.ty = ty.clone();
                check.when.clear();
            } else if ty.script().is_none() {
                continue;
            }
        }
        record_insertion(source.parameter, &check, &source.site.origin.source);
        by_parameter
            .entry(source.parameter)
            .or_insert_with(BTreeSet::new)
            .insert(check);
    }
    if !edges.is_empty() {
        propagate(&mut by_parameter, edges, types, &mut record_insertion);
    }
    for ((i, name), checks) in by_parameter {
        if checks.len() == 1
            && let Some(check) = checks.first()
            && check.ty.script().is_none()
            && check.when.is_empty()
            && check.scope == ArgumentScope::default()
            && check.ty == types[&(i, name)]
        {
            continue;
        }
        let key = &bodies[i].key;
        report
            .argument_checks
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
    mut record_insertion: impl FnMut(Parameter, &ArgumentCheck, &crate::Location),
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
                if check.ty.reads_scope() || check.ty.script().is_some() {
                    let first = reached
                        .entry((key, check.when.clone(), check.ty.clone()))
                        .or_insert(depth);
                    if (check.scope.pushes > 0 || !check.steps.is_empty())
                        && depth - *first >= readers.len()
                    {
                        continue;
                    }
                }
                for reader in readers.get(&key).into_iter().flatten() {
                    let caller = reader.parameter;
                    let Some(use_site) = reader.forward(&check) else {
                        continue;
                    };
                    record_insertion(caller, &use_site, &reader.site.origin.source);
                    if checks.entry(caller).or_default().insert(use_site.clone()) {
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

// A link reads one slot at a time. Preserve every binding for each guard,
// type and stack depth. A selector can read an earlier selection, so keep
// its whole chain together. Forwarding factors independent choices above.
fn distinct_inputs(checks: BTreeSet<ArgumentCheck>) -> BTreeSet<ArgumentCheck> {
    if checks.len() < 3 {
        return checks;
    }
    let slots: BTreeSet<_> = checks.iter().flat_map(|c| c.scope.slots.keys()).collect();
    let mut seen = BTreeSet::new();
    let mut kept = BTreeSet::new();
    for check in &checks {
        let key = (&check.when, &check.ty, check.scope.pushes, &check.steps);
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
