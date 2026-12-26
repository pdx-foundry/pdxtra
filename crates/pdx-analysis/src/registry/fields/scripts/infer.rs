use super::{Body, Constraint, Hint, Key, parameters, scopes, types};
use crate::{
    Argument, Code, Diagnostic, Facts, ParameterType, ScriptInferenceCoverage, ScriptParameter,
    ScriptSignature, ScriptSignatures, Severity,
    scope::{ScopeSlot, ScopeType, SlotOrigin},
};
use pdx_rules::ScopeTables;
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, VecDeque};

#[derive(Debug, Default, PartialEq, Eq)]
pub(in crate::registry::fields) struct Report {
    pub signatures: ScriptSignatures,
    pub diagnostics: Vec<Diagnostic>,
    pub coverage: BTreeMap<String, ScriptInferenceCoverage>,
}

enum Target<'a> {
    Local(usize),
    Library(&'a ScriptSignature),
    Unknown,
}

type Library<'a> = BTreeMap<&'a str, Option<Cow<'a, ScriptSignature>>>;

struct Graph<'a> {
    local: BTreeMap<&'a Key, Option<usize>>,
    libraries: BTreeMap<&'a str, Library<'a>>,
    callers: Vec<Vec<usize>>,
}

// Dependency order does not predict the game's load order. Only shared
// requirements can constrain a caller of a multiply defined library ID.
fn shared(signature: &mut ScriptSignature, other: &ScriptSignature) {
    for (&slot, ty) in &mut signature.scopes {
        if ty != other.scope(slot) {
            *ty = ScopeType::Unknown;
        }
    }
    for (&slot, ty) in &other.scopes {
        if *ty != ScopeType::Any {
            signature.scopes.entry(slot).or_insert(ScopeType::Unknown);
        }
    }
    signature.parameters.retain(|name, parameter| {
        let Some(other) = other.parameters.get(name) else {
            return false;
        };
        if parameter.ty != other.ty {
            parameter.ty = ParameterType::Unknown;
        }
        if parameter.required != other.required {
            parameter.required = crate::Required::Never;
        }
        true
    });
}

fn library_signatures<'a>(
    libraries: impl Iterator<Item = &'a Facts>,
) -> BTreeMap<&'a str, Library<'a>> {
    let mut exports: BTreeMap<_, Library> = BTreeMap::new();
    for facts in libraries {
        // An ID without a signature is ambiguous. A different library
        // with the same ID cannot make its requirements certain.
        for (kind, ids) in &facts.ids {
            if !super::is_script(kind) {
                continue;
            }
            let signatures = facts.script_signatures.get(kind);
            let by_id = exports.entry(kind.as_str()).or_default();
            for id in ids.keys() {
                if signatures.is_none_or(|s| !s.contains_key(id)) {
                    by_id.insert(id.as_str(), None);
                }
            }
        }
        for (kind, signatures) in &facts.script_signatures {
            let by_id = exports.entry(kind.as_str()).or_default();
            for (id, signature) in signatures {
                by_id
                    .entry(id.as_str())
                    .and_modify(|prior| {
                        if let Some(prior) = prior {
                            shared(prior.to_mut(), signature);
                        }
                    })
                    .or_insert(Some(Cow::Borrowed(signature)));
            }
        }
    }
    exports
}

impl<'a> Graph<'a> {
    fn new(bodies: &[&'a Body], libraries: impl Iterator<Item = &'a Facts>) -> Self {
        let mut local = BTreeMap::new();
        for (i, body) in bodies.iter().enumerate() {
            // A duplicate ID cannot identify one body. Still infer and check
            // both declarations independently, including their parameters.
            local
                .entry(&body.key)
                .and_modify(|index| *index = None)
                .or_insert(Some(i));
        }
        let mut callers = vec![Vec::new(); bodies.len()];
        for (i, body) in bodies.iter().enumerate() {
            let calls = body
                .constraints
                .iter()
                .filter_map(|constraint| match constraint {
                    Constraint::Call(key, _) => Some(key),
                    _ => None,
                });
            for key in calls {
                if let Some(Some(target)) = local.get(key) {
                    callers[*target].push(i);
                }
            }
        }
        Self {
            local,
            libraries: library_signatures(libraries),
            callers,
        }
    }

    fn target(&self, key: &Key) -> Target<'_> {
        if let Some(index) = self.local.get(key) {
            return index.map_or(Target::Unknown, Target::Local);
        }
        self.libraries
            .get(key.kind.as_str())
            .and_then(|ids| ids.get(key.id.as_str()))
            .and_then(Option::as_deref)
            .map_or(Target::Unknown, Target::Library)
    }

    // Start each revision with unrestricted slots, so an edit can remove
    // a requirement, even when the caller and callee form a cycle.
    fn scopes(&self, domain: &scopes::Domain, bodies: &[&Body]) -> Vec<scopes::Requirements> {
        // First propagate which inputs are read. Otherwise a recursive call
        // that later reads PREV can change which OR arms test the caller.
        // Once the keys are stable, the types can only narrow.
        enum Pass {
            Inputs,
            Types,
        }
        let mut results = vec![scopes::Requirements::default(); bodies.len()];
        for pass in [Pass::Inputs, Pass::Types] {
            let mut pending: VecDeque<_> = (0..bodies.len()).collect();
            let mut queued = vec![true; pending.len()];
            while let Some(i) = pending.pop_front() {
                queued[i] = false;
                let mut next = scopes::solve(domain, &bodies[i].constraints, |key| {
                    match self.target(key) {
                        Target::Local(index) => Some(&results[index].slots),
                        Target::Library(signature) => Some(&signature.scopes),
                        Target::Unknown => None,
                    }
                });
                if matches!(pass, Pass::Inputs) {
                    for ty in next.slots.values_mut() {
                        *ty = ScopeType::Any;
                    }
                } else {
                    debug_assert!(results[i].slots.keys().eq(next.slots.keys()));
                }
                let changed = results[i].slots != next.slots;
                results[i] = next;
                if !changed {
                    continue;
                }
                for &caller in &self.callers[i] {
                    if !queued[caller] {
                        pending.push_back(caller);
                        queued[caller] = true;
                    }
                }
            }
        }
        for requirements in &mut results {
            requirements.slots.retain(|_, ty| *ty != ScopeType::Any);
            for ty in requirements
                .slots
                .values_mut()
                .chain(requirements.parameters.values_mut())
            {
                if matches!(ty, ScopeType::Types(types) if types.is_empty()) {
                    *ty = ScopeType::Unknown;
                } else {
                    domain.compact(ty);
                }
            }
        }
        results
    }
}

// A parameter can forward to a different name, including in the same body.
type Parameter<'a> = (usize, &'a str);

#[derive(Clone)]
struct Evidence<'a> {
    parameter: Parameter<'a>,
    site: &'a parameters::Use,
    ty: ParameterType,
}

impl Evidence<'_> {
    fn implies(&self, other: &Self) -> bool {
        other.site.guard.is_empty()
            || (self.parameter.0 == other.parameter.0
                && other
                    .site
                    .guard
                    .iter()
                    .all(|test| self.site.guard.contains(test)))
    }

    fn overlaps(&self, other: &Self) -> bool {
        // A test name is local to its script.
        self.parameter.0 != other.parameter.0
            || self.site.guard.iter().all(|(name, present)| {
                !other
                    .site
                    .guard
                    .iter()
                    .any(|(n, p)| name == n && p != present)
            })
    }
}

#[derive(Default)]
struct Inputs<'a> {
    direct: Vec<Evidence<'a>>,
    forwarded: Vec<(&'a parameters::Use, Parameter<'a>)>,
}

// Resolve callees before callers. Parameters in a forwarding cycle share
// their constraints. Find these components with two iterative depth-first
// walks (Kosaraju) so deep scripts don't need a deep Rust call stack.
fn parameter_groups<'a>(inputs: &BTreeMap<Parameter<'a>, Inputs<'a>>) -> Vec<Vec<Parameter<'a>>> {
    let mut readers = BTreeMap::new();
    for (&caller, input) in inputs {
        for &(_, callee) in &input.forwarded {
            readers.entry(callee).or_insert_with(Vec::new).push(caller);
        }
    }

    let mut seen = BTreeSet::new();
    let mut order = Vec::new();
    for &start in inputs.keys() {
        let mut stack = vec![(start, false)];
        while let Some((key, finish)) = stack.pop() {
            if finish {
                order.push(key);
            } else if seen.insert(key) {
                stack.push((key, true));
                if let Some(callers) = readers.get(&key) {
                    stack.extend(callers.iter().map(|&caller| (caller, false)));
                }
            }
        }
    }

    let mut groups = Vec::new();
    for start in order.into_iter().rev() {
        if !seen.remove(&start) {
            continue;
        }
        let mut group = Vec::new();
        let mut stack = vec![start];
        while let Some(key) = stack.pop() {
            group.push(key);
            for &(_, target) in &inputs[&key].forwarded {
                if seen.remove(&target) {
                    stack.push(target);
                }
            }
        }
        groups.push(group);
    }
    groups
}

fn infer_type(domain: &scopes::Domain, sources: &[Evidence]) -> Option<ParameterType> {
    let guarded = sources.iter().any(|s| !s.site.guard.is_empty());
    if guarded {
        // Narrow each mutually exclusive branch independently. Two branches
        // can share a form (e.g. bool) without losing their other forms.
        let mut choices = Vec::new();
        for source in sources {
            let mut branch = source.ty.clone();
            let mut exclusive = false;
            for other in sources {
                if !source.overlaps(other) {
                    exclusive = true;
                } else if source.implies(other) {
                    branch = types::common(domain, &branch, &other.ty)?;
                } else if types::common(domain, &source.ty, &other.ty).is_none() {
                    return None;
                }
            }
            if exclusive {
                choices.push(branch);
            }
        }
        if !choices.is_empty() {
            return types::one_of(choices);
        }
    }

    let types: BTreeSet<_> = sources.iter().map(|s| &s.ty).collect();
    types
        .into_iter()
        .try_fold(ParameterType::Unknown, |ty, other| {
            types::common(domain, &ty, other)
        })
}

fn parameter_inputs<'a>(
    graph: &Graph,
    bodies: &[&'a Body],
    scopes: &[scopes::Requirements],
) -> BTreeMap<Parameter<'a>, Inputs<'a>> {
    let mut inputs = BTreeMap::new();
    for (i, body) in bodies.iter().enumerate() {
        for (name, parameter) in &body.parameters {
            let key = (i, name.as_str());
            let mut uses = Inputs::default();
            for site in &parameter.uses {
                let ty = match &site.hint {
                    Hint::Value(ty) => ty.clone(),
                    Hint::Scope(at) => match scopes[i].parameters.get(at) {
                        Some(ty @ ScopeType::Types(_)) => ParameterType::Scope(ty.clone()),
                        _ => ParameterType::Token,
                    },
                    Hint::Insertion(category, slot) => {
                        let scope = match slot.origin {
                            SlotOrigin::Open(input) => scopes[i].get(input),
                            _ => &slot.ty,
                        };
                        if category == "trigger" {
                            ParameterType::Trigger(scope.clone())
                        } else {
                            ParameterType::Effect(scope.clone())
                        }
                    }
                    Hint::Forward(target, argument) => match graph.target(target) {
                        Target::Local(index) => {
                            uses.forwarded.push((site, (index, argument.as_str())));
                            continue;
                        }
                        Target::Library(signature) => {
                            let Some(p) = signature.parameters.get(argument) else {
                                continue;
                            };
                            p.ty.clone()
                        }
                        Target::Unknown => continue,
                    },
                };
                if ty != ParameterType::Unknown {
                    uses.direct.push(Evidence {
                        parameter: key,
                        site,
                        ty,
                    });
                }
            }
            inputs.insert(key, uses);
        }
    }
    inputs
}

// A guarded edge need not carry every constraint around a cycle. Start
// with all forms observed in the component, then narrow each member against
// its own uses and the current types of its callees.
fn guarded_cycle<'a>(
    domain: &scopes::Domain,
    sources: &[Evidence<'a>],
    edges: &[(Parameter<'a>, &'a parameters::Use, Parameter<'a>)],
) -> Option<BTreeMap<Parameter<'a>, ParameterType>> {
    let initial = types::one_of(sources.iter().map(|s| s.ty.clone()).collect())?;
    let mut members: BTreeMap<_, Vec<Evidence>> = BTreeMap::new();
    let mut readers = BTreeMap::new();
    for source in sources {
        members
            .entry(source.parameter)
            .or_default()
            .push(source.clone());
    }
    for &(parameter, site, target) in edges {
        let uses = members.entry(parameter).or_default();
        readers
            .entry(target)
            .or_insert_with(Vec::new)
            .push((parameter, uses.len()));
        uses.push(Evidence {
            parameter,
            site,
            ty: initial.clone(),
        });
    }
    let mut types = BTreeMap::new();
    let mut pending: BTreeSet<_> = members.keys().copied().collect();
    while let Some(key) = pending.pop_first() {
        let current = types.entry(key).or_insert_with(|| initial.clone());
        let inferred = infer_type(domain, &members[&key])?;
        let narrowed = types::common(domain, current, &inferred)?;
        if *current != narrowed {
            *current = narrowed;
            for &(caller, index) in &readers[&key] {
                members.get_mut(&caller).unwrap()[index].ty = current.clone();
                pending.insert(caller);
            }
        }
    }
    Some(types)
}

fn parameter_types<'a>(
    domain: &scopes::Domain,
    graph: &Graph,
    bodies: &[&'a Body],
    scopes: &[scopes::Requirements],
    diagnostics: &mut Vec<Diagnostic>,
) -> BTreeMap<Parameter<'a>, ParameterType> {
    let mut inputs = parameter_inputs(graph, bodies, scopes);
    let mut resolved: BTreeMap<Parameter, ParameterType> = BTreeMap::new();
    for group in parameter_groups(&inputs) {
        let mut sources = Vec::new();
        let mut edges = Vec::new();
        let members: BTreeSet<_> = group.iter().copied().collect();
        for &parameter in &group {
            let input = inputs.remove(&parameter).unwrap();
            sources.extend(input.direct);
            for (site, target) in input.forwarded {
                // Inside the group, the original typed uses are already
                // included. Other targets contribute their signature once.
                if members.contains(&target) {
                    edges.push((parameter, site, target));
                } else if let Some(ty) = resolved.get(&target)
                    && *ty != ParameterType::Unknown
                {
                    sources.push(Evidence {
                        parameter,
                        site,
                        ty: ty.clone(),
                    });
                }
            }
        }
        if edges.iter().any(|(_, site, _)| !site.guard.is_empty())
            && let Some(types) = guarded_cycle(domain, &sources, &edges)
        {
            resolved.extend(types);
            continue;
        }
        let ty = infer_type(domain, &sources).unwrap_or_else(|| {
            for source in &sources {
                if let Some(other) = sources.iter().find(|other| {
                    source.overlaps(other) && types::common(domain, &source.ty, &other.ty).is_none()
                }) {
                    diagnostics.push(conflict(source, other));
                }
            }
            ParameterType::Unknown
        });
        for key in group {
            resolved.insert(key, ty.clone());
        }
    }
    resolved
}

fn conflict(source: &Evidence, other: &Evidence) -> Diagnostic {
    let mut error = Diagnostic {
        code: Code::ParameterConflict,
        severity: Severity::Error,
        location: source.site.origin.source.clone(),
        arguments: vec![
            Argument::Id(source.parameter.1.into()),
            Argument::ExpectedKind(types::describe(&source.ty)),
            Argument::ActualKind(types::describe(&other.ty)),
        ],
        scope_source: None,
        related: vec![other.site.origin.source.clone()],
    };
    crate::registry::inline::locate(&mut error, source.site.origin.clone());
    error
}

pub(in crate::registry::fields) fn infer<'a>(
    tables: &ScopeTables,
    bodies: Vec<&'a Body>,
    libraries: impl Iterator<Item = &'a Facts>,
) -> Report {
    let mut report = Report::default();
    if bodies.is_empty() {
        return report;
    }
    let domain = scopes::Domain::new(tables);
    let graph = Graph::new(&bodies, libraries);
    let scopes = graph.scopes(&domain, &bodies);
    let types = parameter_types(&domain, &graph, &bodies, &scopes, &mut report.diagnostics);
    for (i, (body, scopes)) in bodies.into_iter().zip(scopes).enumerate() {
        let mut signature = ScriptSignature {
            scopes: scopes.slots,
            parameters: BTreeMap::new(),
        };
        for (name, parameter) in &body.parameters {
            let ty = types[&(i, name.as_str())].clone();
            signature.parameters.insert(
                name.clone(),
                ScriptParameter {
                    ty,
                    required: parameter.required.clone(),
                },
            );
        }
        let key = &body.key;
        let coverage = report.coverage.entry(key.kind.clone()).or_default();
        match signature.scope(ScopeSlot::This) {
            ScopeType::Types(_) => coverage.narrowed += 1,
            ScopeType::Any => coverage.unrestricted += 1,
            ScopeType::Unknown => coverage.unknown += 1,
        }
        if graph.local[key].is_some() {
            report
                .signatures
                .entry(key.kind.clone())
                .or_default()
                .insert(key.id.clone(), signature);
        }
    }
    report
}
