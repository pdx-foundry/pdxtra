mod checks;
mod names;
pub(super) use names::Source;

use super::super::components;
use super::{Body, Constraint, Hint, Key, Libraries, parameters, scopes, types};
use crate::{
    Argument, Code, Diagnostic, ParameterType, ScriptInferenceCoverage, ScriptParameter,
    ScriptSignature, ScriptSignatures, Severity,
    scope::{ScopeSlot, ScopeType, SlotOrigin},
};
use pdx_rules::ScopeTables;
use std::collections::{BTreeMap, BTreeSet, VecDeque};

type InsertionSites = BTreeMap<String, BTreeMap<crate::ArgumentCheck, Vec<crate::Location>>>;

#[derive(Debug, Default, PartialEq, Eq)]
pub(in crate::registry::fields) struct Report {
    pub signatures: ScriptSignatures,
    pub argument_checks: crate::ScriptArgumentChecks,
    pub name_templates: crate::ScriptNameTemplates,
    pub(super) name_sources: BTreeMap<Key, BTreeMap<crate::NameTemplate, Source>>,
    // Source paths stay in the local report. Library callers only need the checks.
    pub(super) insertions: BTreeMap<Key, InsertionSites>,
    pub(super) sources: BTreeMap<Key, scopes::Sources>,
    pub diagnostics: Vec<Diagnostic>,
    pub coverage: BTreeMap<String, ScriptInferenceCoverage>,
}

impl Report {
    pub fn callable<'a>(
        &'a self,
        kind: &str,
        id: &str,
        libraries: &'a Libraries,
    ) -> Option<crate::CallableScript<'a>> {
        let name_templates = self.name_templates.get(kind).and_then(|s| s.get(id));
        if let Some(signature) = self.signatures.get(kind).and_then(|s| s.get(id)) {
            return Some(crate::CallableScript {
                signature,
                argument_checks: self.argument_checks.get(kind).and_then(|s| s.get(id)),
                name_templates,
                sources: None,
            });
        }
        let entry = libraries.get(kind, id)?;
        Some(crate::CallableScript {
            signature: &entry.signature,
            argument_checks: (!entry.argument_checks.is_empty()).then_some(&entry.argument_checks),
            name_templates,
            sources: Some(&entry.sources),
        })
    }
}

enum Target<'a> {
    Local(usize),
    Library(&'a super::library::Provided),
    Unknown,
}

struct Graph<'a> {
    local: BTreeMap<&'a Key, Option<usize>>,
    libraries: &'a Libraries,
    callers: Vec<Vec<usize>>,
}

impl<'a> Graph<'a> {
    fn new(bodies: &[&'a Body], libraries: &'a Libraries) -> Self {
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
            libraries,
            callers,
        }
    }

    fn target(&self, key: &Key) -> Target<'_> {
        if let Some(index) = self.local.get(key) {
            return index.map_or(Target::Unknown, Target::Local);
        }
        self.libraries
            .get(&key.kind, &key.id)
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
                let mut next = scopes::solve(domain, bodies[i], |key| match self.target(key) {
                    Target::Local(index) => Some(&results[index].slots),
                    Target::Library(entry) => Some(&entry.signature.scopes),
                    Target::Unknown => None,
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
type Forwarding<'a> = (Parameter<'a>, &'a parameters::Use, Parameter<'a>);

#[derive(Clone)]
struct Evidence<'a> {
    parameter: Parameter<'a>,
    site: &'a parameters::Use,
    check: crate::ArgumentCheck,
}

impl<'a> Evidence<'a> {
    fn new(parameter: Parameter<'a>, site: &'a parameters::Use, ty: ParameterType) -> Self {
        let mut when: BTreeMap<_, _> = site
            .guard
            .iter()
            .map(|(name, on)| (name.clone(), crate::RegionTest::direct(*on)))
            .collect();
        if site.guarded_by_self {
            when.insert(parameter.1.into(), crate::RegionTest::direct(true));
        }
        let (scope, steps) = match &site.hint {
            Hint::Scope(_, scope) | Hint::Operand(_, scope) if ty.reads_scope() => {
                (scope.clone(), Vec::new())
            }
            Hint::Insertion(_, _, scope) | Hint::Forward { scope, .. } if ty.script().is_some() => {
                if scope.selectors.is_empty() {
                    (scope.context.clone(), Vec::new())
                } else {
                    (Default::default(), vec![[scope.clone()].into()])
                }
            }
            Hint::Forward { scope, .. } if ty.reads_scope() => (scope.context.clone(), Vec::new()),
            _ => Default::default(),
        };
        Self {
            parameter,
            site,
            check: crate::ArgumentCheck {
                when,
                scope,
                steps,
                ty,
            },
        }
    }

    fn implies(&self, other: &Self) -> bool {
        other.check.when.is_empty()
            || (self.parameter.0 == other.parameter.0
                && other.check.when.iter().all(|(name, on)| {
                    self.check
                        .when
                        .get(name)
                        .is_some_and(|test| test.intersect(*on) == Some(*test))
                }))
    }

    fn overlaps(&self, other: &Self) -> bool {
        // A single selector such as THIS can have two different types after
        // a push. Each use is checked in its own context at the call.
        if matches!(self.check.ty, ParameterType::Scope(_))
            && matches!(other.check.ty, ParameterType::Scope(_))
            && self.check.scope != other.check.scope
        {
            return false;
        }
        // A test name is local to its script.
        self.parameter.0 != other.parameter.0
            || self.check.when.iter().all(|(name, on)| {
                other
                    .check
                    .when
                    .get(name)
                    .is_none_or(|value| value.intersect(*on).is_some())
            })
    }
}

#[derive(Default)]
struct Inputs<'a> {
    direct: Vec<Evidence<'a>>,
    forwarded: Vec<(&'a parameters::Use, Parameter<'a>)>,
}

fn infer_type(domain: &scopes::Domain, sources: &[Evidence]) -> Option<ParameterType> {
    let alternatives = sources
        .iter()
        .any(|s| !s.check.when.is_empty() || s.check.scope != sources[0].check.scope);
    if alternatives {
        // Narrow each mutually exclusive branch independently. Two branches
        // can share a form (e.g. bool) without losing their other forms.
        let mut choices = Vec::new();
        for source in sources {
            let mut branch = source.check.ty.clone();
            let mut exclusive = false;
            for other in sources {
                if !source.overlaps(other) {
                    exclusive = true;
                } else if source.implies(other) {
                    branch = types::common(domain, &branch, &other.check.ty)?;
                } else if types::common(domain, &source.check.ty, &other.check.ty).is_none() {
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

    let types: BTreeSet<_> = sources.iter().map(|s| &s.check.ty).collect();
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
                    Hint::Value(ty) | Hint::Operand(ty, _) => ty.clone(),
                    Hint::Scope(at, _) => match scopes[i].parameters.get(at) {
                        Some(ty @ ScopeType::Types(_)) => ParameterType::Scope(ty.clone()),
                        _ => ParameterType::Token,
                    },
                    Hint::Insertion(category, slot, _) => {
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
                    Hint::Forward {
                        target,
                        name: argument,
                        ..
                    } => match graph.target(target) {
                        Target::Local(index) => {
                            // An explicit contract terminates inference even in a cycle.
                            if let Some(ty) =
                                bodies[index].written(argument).and_then(|p| p.ty.as_ref())
                            {
                                ty.clone()
                            } else {
                                uses.forwarded.push((site, (index, argument.as_str())));
                                continue;
                            }
                        }
                        Target::Library(entry) => {
                            let Some(p) = entry.signature.parameters.get(argument) else {
                                continue;
                            };
                            p.ty.clone()
                        }
                        Target::Unknown => continue,
                    },
                };
                if ty != ParameterType::Unknown {
                    uses.direct.push(Evidence::new(key, site, ty));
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
    edges: &[Forwarding<'a>],
) -> Option<BTreeMap<Parameter<'a>, ParameterType>> {
    let initial = types::one_of(sources.iter().map(|s| s.check.ty.clone()).collect())?;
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
        uses.push(Evidence::new(parameter, site, initial.clone()));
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
                members.get_mut(&caller).unwrap()[index].check.ty = current.clone();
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
    report: &mut Report,
) -> BTreeMap<Parameter<'a>, ParameterType> {
    let mut inputs = parameter_inputs(graph, bodies, scopes);
    let mut resolved: BTreeMap<Parameter, ParameterType> = BTreeMap::new();
    let groups = components(
        &inputs
            .iter()
            .map(|(&key, input)| {
                (
                    key,
                    input.forwarded.iter().map(|&(_, target)| target).collect(),
                )
            })
            .collect(),
    );
    for group in &groups {
        let mut sources = Vec::new();
        let mut edges = Vec::new();
        let members: BTreeSet<_> = group.iter().copied().collect();
        for &parameter in group {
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
                    sources.push(Evidence::new(parameter, site, ty.clone()));
                }
            }
        }
        let sources = checks::specialize(&report.argument_checks, graph, sources);
        let (index, name) = group[0];
        if let Some(parameter) = bodies[index].written(name)
            && let Some(ty) = &parameter.ty
        {
            // No edge enters a written type, so this component is a singleton.
            for source in &sources {
                if !types::permits_use(domain, ty, &source.check.ty) {
                    let site = &source.site.origin.source;
                    report.diagnostics.push(type_conflict(
                        name,
                        &parameter.location,
                        ty,
                        site,
                        &source.check.ty,
                    ));
                    report.diagnostics.push(type_conflict(
                        name,
                        site,
                        &source.check.ty,
                        &parameter.location,
                        ty,
                    ));
                }
            }
            resolved.insert((index, name), ty.clone());
        } else if edges.iter().any(|(_, site, _)| !site.guard.is_empty())
            && let Some(types) = guarded_cycle(domain, &sources, &edges)
        {
            resolved.extend(types);
        } else {
            let ty = infer_type(domain, &sources).unwrap_or_else(|| {
                for source in &sources {
                    if let Some(other) = sources.iter().find(|other| {
                        source.overlaps(other)
                            && types::common(domain, &source.check.ty, &other.check.ty).is_none()
                    }) {
                        report.diagnostics.push(conflict(source, other));
                    }
                }
                ParameterType::Unknown
            });
            for &key in group {
                resolved.insert(key, ty.clone());
            }
        }
        checks::collect(report, graph, bodies, &sources, &edges, &resolved);
    }
    resolved
}

fn conflict(source: &Evidence, other: &Evidence) -> Diagnostic {
    let mut error = type_conflict(
        source.parameter.1,
        &source.site.origin.source,
        &source.check.ty,
        &other.site.origin.source,
        &other.check.ty,
    );
    crate::registry::inline::locate(&mut error, source.site.origin.clone());
    error
}

fn type_conflict(
    name: &str,
    location: &crate::Location,
    expected: &ParameterType,
    related: &crate::Location,
    actual: &ParameterType,
) -> Diagnostic {
    Diagnostic {
        code: Code::ParameterConflict,
        severity: Severity::Error,
        location: location.clone(),
        arguments: vec![
            Argument::Id(name.into()),
            Argument::ExpectedKind(types::describe(expected)),
            Argument::ActualKind(types::describe(actual)),
        ],
        scope_source: None,
        related: vec![related.clone()],
    }
}

pub(in crate::registry::fields) fn infer<'a>(
    tables: &ScopeTables,
    bodies: Vec<&'a Body>,
    libraries: &'a Libraries,
    event_names: &crate::registry::event_names::Names,
) -> Report {
    let mut report = Report::default();
    let graph = Graph::new(&bodies, libraries);
    names::collect(&graph, &bodies, event_names, &mut report);
    if bodies.is_empty() {
        return report;
    }
    let domain = scopes::Domain::new(tables);
    let scopes = graph.scopes(&domain, &bodies);
    let types = parameter_types(&domain, &graph, &bodies, &scopes, &mut report);
    for (i, (body, requirements)) in bodies.into_iter().zip(scopes).enumerate() {
        if let Some(declaration) = &body.declaration {
            report
                .diagnostics
                .extend_from_slice(&declaration.diagnostics);
        }
        let mut signature = ScriptSignature {
            scopes: requirements.slots,
            parameters: BTreeMap::new(),
        };
        for (name, parameter) in &body.parameters {
            let ty = types[&(i, name.as_str())].clone();
            signature.parameters.insert(
                name.clone(),
                ScriptParameter {
                    ty,
                    required: match body.written(name) {
                        Some(p) if p.optional => crate::Required::Never,
                        Some(_) => crate::Required::Always,
                        None => parameter.required.clone(),
                    },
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
            report.sources.insert(key.clone(), requirements.sources);
            report
                .signatures
                .entry(key.kind.clone())
                .or_default()
                .insert(key.id.clone(), signature);
        }
    }
    report
}
