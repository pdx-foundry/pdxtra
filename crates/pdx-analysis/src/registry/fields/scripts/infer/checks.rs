//! Keep only the information a signature type alone cannot express. A
//! substituted selector such as PREV is relative to each place it is used.
use super::{Body, Evidence, Graph, Hint, Parameter, Target};
use crate::{
    ArgumentCheck, ParameterType, ScriptArgumentChecks,
    scope::{ArgumentScope, Context},
};
use std::collections::{BTreeMap, BTreeSet};

// Resolve conditional uses before inference. A disabled branch cannot
// conflict with an active type in the wrapper. Edges in a recursive group
// are handled by the type solver and never expanded here.
pub(super) fn specialize<'a>(
    result: &ScriptArgumentChecks,
    graph: &Graph,
    evidence: Vec<Evidence<'a>>,
) -> Vec<Evidence<'a>> {
    let mut uses = Vec::new();
    for source in evidence {
        let Hint::Forward {
            target,
            name,
            scope,
            bindings,
        } = &source.site.hint
        else {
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
        let caller = Context::open().at_use(scope);
        for check in inner {
            let Some(when) = bindings.translate(&check.when, source.check.when.clone()) else {
                continue;
            };
            let scope = if check.ty.reads_scope() {
                caller.at_use(&check.scope).argument_scope()
            } else {
                ArgumentScope::default()
            };
            uses.push(Evidence {
                parameter: source.parameter,
                site: source.site,
                check: ArgumentCheck {
                    when,
                    scope,
                    ty: check.ty.clone(),
                },
            });
        }
    }
    uses
}

pub(super) fn collect(
    result: &mut ScriptArgumentChecks,
    graph: &Graph,
    bodies: &[&Body],
    evidence: &[Evidence],
    types: &BTreeMap<Parameter, ParameterType>,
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
