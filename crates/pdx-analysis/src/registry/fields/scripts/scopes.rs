use super::{Body, Constraint, Key, ParameterBlock};
use crate::scope::{ScopeSlot, ScopeType, ScriptInput, SlotOrigin};
use pdx_rules::ScopeTables;
use std::collections::{BTreeMap, BTreeSet};

type Slots = BTreeMap<ScopeSlot, ScopeType>;
pub(super) type Sources = BTreeMap<ScopeSlot, Vec<(ScopeType, crate::Location)>>;

#[derive(Clone, Default, PartialEq, Eq)]
pub(super) struct Requirements {
    pub slots: Slots,
    pub sources: Sources,
    pub parameters: BTreeMap<usize, ScopeType>,
}

impl Requirements {
    pub fn get(&self, input: ScriptInput) -> &ScopeType {
        match input {
            ScriptInput::Slot(slot) => self.slots.get(&slot).unwrap_or(&ScopeType::Any),
            ScriptInput::Parameter(at) => self.parameters.get(&at).unwrap_or(&ScopeType::Unknown),
        }
    }
}

#[derive(Default)]
struct Arm<'a> {
    // Evidence follows the same paths as the requirements. A constraint
    // from a discarded region or an unrestricted OR is not a reason to
    // reject the caller, even if its command alone would reject the slot.
    sources: Vec<(ScopeSlot, &'a ScopeType, usize)>,
    inputs: BTreeMap<ScriptInput, ScopeType>,
    // A PREV operand inside a parameter block reads that block's caller.
    prev: Option<ScopeType>,
    // A whole parameter block used as an OR arm can filter the types
    // checked by the other arms without adding any receiver types.
    filter: Option<ScriptInput>,
}

impl<'a> Arm<'a> {
    fn record(&mut self, input: ScriptInput, ty: &'a ScopeType, index: usize) {
        if let ScriptInput::Slot(slot) = input
            && matches!(ty, ScopeType::Types(_))
        {
            self.sources.push((slot, ty, index));
        }
    }

    fn require(&mut self, input: ScriptInput, ty: ScopeType) {
        let current = self.inputs.entry(input).or_insert(ScopeType::Any);
        *current = intersect(current, &ty);
    }

    fn apply(&mut self, other: Self) {
        self.sources
            .extend(other.sources.into_iter().filter(|(slot, _, _)| {
                matches!(
                    other
                        .inputs
                        .get(&ScriptInput::Slot(*slot))
                        .or(other.prev.as_ref()),
                    Some(ScopeType::Types(_))
                )
            }));
        for (input, ty) in other.inputs {
            self.require(input, ty);
        }
        if let Some(prev) = other.prev {
            self.require_prev(prev);
        }
    }

    fn require_prev(&mut self, ty: ScopeType) {
        self.prev = Some(intersect(
            self.prev.as_ref().unwrap_or(&ScopeType::Any),
            &ty,
        ));
    }
}

// Solve over the actual types accepted by each scope. Two unrelated scopes
// can share a subscope, so intersecting just the names in the rules can lose
// a valid type and even let it reappear on the next trip around a cycle.
pub(super) struct Domain {
    accepted: BTreeMap<String, BTreeSet<String>>,
    all: BTreeSet<String>,
}

impl Domain {
    pub fn new(tables: &ScopeTables) -> Self {
        let mut accepted = BTreeMap::new();
        for scope in &tables.scopes {
            let members: BTreeSet<_> = tables
                .scopes
                .iter()
                .filter(|other| tables.accepts(&scope.name, &other.name))
                .map(|other| other.aliases.iter().min().unwrap_or(&other.name).clone())
                .collect();
            for name in std::iter::once(&scope.name).chain(&scope.aliases) {
                accepted.insert(name.to_ascii_lowercase(), members.clone());
            }
        }
        let all = accepted.values().flatten().cloned().collect();
        Self { accepted, all }
    }

    fn expand(&self, ty: &ScopeType) -> ScopeType {
        let ScopeType::Types(names) = ty else {
            return ty.clone();
        };
        let mut members = BTreeSet::new();
        for name in names {
            if let Some(accepted) = self.accepted.get(&name.to_ascii_lowercase()) {
                members.extend(accepted.iter().cloned());
            } else {
                members.insert(name.clone());
            }
        }
        ScopeType::Types(members)
    }

    // Don't list every subscope when a parent already admits all of them.
    pub fn compact(&self, ty: &mut ScopeType) {
        let ScopeType::Types(names) = ty else { return };
        if names.len() < 2 {
            return;
        }
        let mut redundant = BTreeSet::new();
        for name in names.iter() {
            let Some(accepted) = self.accepted.get(&name.to_ascii_lowercase()) else {
                continue;
            };
            for child in accepted {
                // Mutually accepting types need one stable representative.
                let equivalent = self.accepted[&child.to_ascii_lowercase()].contains(name);
                if !equivalent || name < child {
                    redundant.insert(child);
                }
            }
        }
        names.retain(|name| !redundant.contains(name));
    }

    pub fn intersect(&self, left: &ScopeType, right: &ScopeType) -> ScopeType {
        let mut common = intersect(&self.expand(left), &self.expand(right));
        self.compact(&mut common);
        common
    }

    fn branches<'a>(
        &self,
        slot: ScriptInput,
        name: &str,
        mut yes: Arm<'a>,
        mut no: Arm<'a>,
    ) -> Arm<'a> {
        let Some(selected) = self.accepted.get(name) else {
            // An unrecognized type gives no reason to separate the paths.
            yes.apply(no);
            return yes;
        };
        let guard = ScopeType::Types(selected.clone());
        let matched = intersect(&guard, &yes.inputs.remove(&slot).unwrap_or(ScopeType::Any));
        let mut remaining = no.inputs.remove(&slot).unwrap_or(ScopeType::Any);
        // A type rejected on the true path cannot use the false path.
        // Exclude any group that would reintroduce that type at a call.
        if let ScopeType::Types(allowed) = &matched
            && allowed != selected
        {
            let rejected: BTreeSet<_> = selected.difference(allowed).cloned().collect();
            if matches!(remaining, ScopeType::Any | ScopeType::Unknown) {
                remaining = ScopeType::Types(self.all.clone());
            }
            if let ScopeType::Types(types) = &mut remaining {
                types.retain(|ty| {
                    self.accepted
                        .get(&ty.to_ascii_lowercase())
                        .is_none_or(|set| set.is_disjoint(&rejected))
                });
            }
        }
        let mut joined = alternatives([yes, no], None);
        let allowed = union(&matched, &remaining);
        joined.inputs.insert(slot, allowed);
        joined
    }
}

// While solving, an empty intersection means contradictory evidence. It
// must not become Unknown (no usable evidence) until every caller settles.
fn intersect(left: &ScopeType, right: &ScopeType) -> ScopeType {
    use ScopeType::*;
    match (left, right) {
        (Any, other) | (other, Any) => other.clone(),
        (Unknown, other) | (other, Unknown) => other.clone(),
        (Types(a), Types(b)) => Types(a.intersection(b).cloned().collect()),
    }
}

pub(super) fn union(left: &ScopeType, right: &ScopeType) -> ScopeType {
    use ScopeType::*;
    match (left, right) {
        (Any, _) | (_, Any) => Any,
        (Unknown, _) | (_, Unknown) => Unknown,
        (Types(a), Types(b)) => Types(a.union(b).cloned().collect()),
    }
}

#[derive(Default)]
struct Alternatives {
    count: usize,
    receivers: Option<ScopeType>,
    filters: Option<ScopeType>,
}

fn add_alternative(types: &mut Option<ScopeType>, ty: ScopeType) {
    *types = Some(match types {
        Some(previous) => union(previous, &ty),
        None => ty,
    });
}

fn alternatives<'a>(
    arms: impl IntoIterator<Item = Arm<'a>>,
    parameter: Option<&ParameterBlock>,
) -> Arm<'a> {
    let mut total = 0;
    let mut inputs = BTreeMap::<ScriptInput, Alternatives>::new();
    let mut joined = Arm::default();
    let mut free_prev = false;
    for arm in arms {
        joined.sources.extend(arm.sources);
        total += 1;
        if let Some(prev) = arm.prev {
            add_alternative(&mut joined.prev, prev);
        } else if !parameter.is_some_and(|p| {
            arm.inputs
                .get(&ScriptInput::Parameter(p.at))
                .is_some_and(|ty| *ty != ScopeType::Any)
        }) {
            // Only a check on the parameter itself is independent of PREV.
            free_prev = true;
        }
        for (slot, ty) in arm.inputs {
            let alternatives = inputs.entry(slot).or_default();
            alternatives.count += 1;
            if arm.filter == Some(slot) {
                add_alternative(&mut alternatives.filters, ty);
            } else {
                add_alternative(&mut alternatives.receivers, ty);
            }
        }
    }
    if free_prev && joined.prev.is_some() {
        joined.prev = Some(ScopeType::Any);
    }
    for (slot, types) in inputs {
        if types.count != total
            || types.receivers == Some(ScopeType::Any)
            || types.filters == Some(ScopeType::Any)
        {
            joined.inputs.insert(slot, ScopeType::Any);
        } else {
            let receivers = types.receivers.unwrap_or(ScopeType::Any);
            let filters = types.filters.unwrap_or(ScopeType::Any);
            joined.inputs.insert(slot, intersect(&receivers, &filters));
        }
    }
    joined
}

pub(super) fn solve<'a>(
    domain: &Domain,
    body: &'a Body,
    lookup: impl Fn(&Key) -> Option<&'a Slots>,
) -> Requirements {
    let mut result = Requirements::default();
    let mut arms = vec![Arm::default()];
    let mut starts = Vec::new();
    let mut parameters: Vec<&ParameterBlock> = Vec::new();
    for (index, constraint) in body.constraints.iter().enumerate() {
        let current = arms.last_mut().unwrap();
        match constraint {
            Constraint::PrevOperand(slot, ty)
                if parameters.last().is_some_and(|p| p.outer == Some(*slot)) =>
            {
                current.record(*slot, ty, index);
                current.require_prev(domain.expand(ty));
            }
            Constraint::Require(slot, ty) | Constraint::PrevOperand(slot, ty) => {
                current.record(*slot, ty, index);
                current.require(*slot, domain.expand(ty));
            }
            // A speculative region can establish the type of a parameter
            // block inside it. Its other evidence stays local to the region.
            Constraint::Optional => arms.push(Arm::default()),
            Constraint::EndOptional => {
                arms.pop();
            }
            Constraint::Parameter(param) => {
                parameters.push(param);
                arms.push(Arm::default());
            }
            Constraint::EndParameter => {
                let param = parameters.pop().unwrap();
                let mut body = arms.pop().unwrap();
                if let Some(ty) = body.inputs.remove(&ScriptInput::Parameter(param.at)) {
                    result.parameters.insert(param.at, ty);
                }
                let parent = arms.last_mut().unwrap();
                if let Some(input) = param.outer {
                    if let Some(ty) = body.prev.take() {
                        if param.or_arm && !body.inputs.contains_key(&input) {
                            parent.filter = Some(input);
                        }
                        body.require(input, ty);
                    } else {
                        // A dynamic selector alone cannot tell us its caller's type.
                        body.inputs.entry(input).or_insert(ScopeType::Unknown);
                    }
                }
                parent.apply(body);
            }
            Constraint::Call(key, context) => {
                if let Some(scopes) = lookup(key) {
                    for (&slot, ty) in scopes {
                        if let SlotOrigin::Open(input) = context.slot(slot).origin {
                            // A forwarded requirement points to this body’s call.
                            current.record(input, ty, index);
                            current.require(input, domain.expand(ty));
                        }
                    }
                } else if let SlotOrigin::Open(input) = context.this.origin {
                    current.require(input, ScopeType::Unknown);
                }
            }
            Constraint::Or => starts.push(arms.len()),
            Constraint::Arm => arms.push(Arm::default()),
            Constraint::EndIf(slot, name) => {
                let no = arms.pop().unwrap();
                let yes = arms.pop().unwrap();
                arms.last_mut()
                    .unwrap()
                    .apply(domain.branches(*slot, name, yes, no));
            }
            Constraint::EndOr => {
                let start = starts.pop().unwrap();
                let parameter = parameters.last().copied();
                if let Some(outer) = parameter.and_then(|p| p.outer)
                    && arms[start..].iter().any(|arm| arm.prev.is_some())
                {
                    // A PREV block and a PREV operand in different arms
                    // describe alternatives for the same caller.
                    for arm in &mut arms[start..] {
                        if let Some(ty) = arm.inputs.get_mut(&outer) {
                            let ty = std::mem::replace(ty, ScopeType::Any);
                            arm.require_prev(ty);
                        }
                    }
                }
                let options = alternatives(arms.drain(start..), parameter);
                arms.last_mut().unwrap().apply(options);
            }
        }
    }
    let root = arms.pop().unwrap();
    for (slot, ty, index) in root.sources {
        let uses = result.sources.entry(slot).or_default();
        if !uses.iter().any(|(previous, _)| previous == ty) {
            uses.push((ty.clone(), body.sites[&index].clone()));
        }
    }
    for (input, required) in root.inputs {
        if let ScriptInput::Slot(slot) = input {
            result.slots.insert(slot, required);
        }
    }
    if let Some(declaration) = &body.declaration {
        for (&slot, (ty, location)) in &declaration.scopes {
            result.slots.insert(slot, domain.expand(ty));
            result
                .sources
                .insert(slot, vec![(ty.clone(), location.clone())]);
        }
    }
    result
}
