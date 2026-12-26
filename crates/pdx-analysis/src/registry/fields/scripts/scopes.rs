use super::{Constraint, Key};
use crate::scope::{ScopeSlot, ScopeType, SlotOrigin};
use pdx_rules::ScopeTables;
use std::collections::{BTreeMap, BTreeSet};

pub(super) type Scopes = BTreeMap<ScopeSlot, ScopeType>;

// Solve over the actual types accepted by each scope. Two unrelated scopes
// can share a subscope, so intersecting just the names in the rules can lose
// a valid type and even let it reappear on the next trip around a cycle.
pub(super) struct Domain {
    accepted: BTreeMap<String, BTreeSet<String>>,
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
        Self { accepted }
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
}

fn require(domain: &Domain, scopes: &mut Scopes, slot: ScopeSlot, ty: &ScopeType) {
    let current = scopes.entry(slot).or_insert(ScopeType::Any);
    if current != ty {
        *current = intersect(current, &domain.expand(ty));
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

fn either(mut left: Scopes, right: Scopes) -> Scopes {
    // An arm that never reads a slot permits every type in that slot.
    left.retain(|slot, types| {
        let Some(other) = right.get(slot) else {
            return false;
        };
        *types = union(types, other);
        true
    });
    left
}

pub(super) fn solve<'a>(
    domain: &Domain,
    constraints: &[Constraint],
    lookup: impl Fn(&Key) -> Option<&'a Scopes>,
) -> Scopes {
    let mut arms = vec![Scopes::new()];
    let mut starts = Vec::new();
    for constraint in constraints {
        let current = arms.last_mut().unwrap();
        match constraint {
            Constraint::Require(slot, ty) => require(domain, current, *slot, ty),
            Constraint::Call(key, context) => {
                if let Some(scopes) = lookup(key) {
                    for (&slot, ty) in scopes {
                        if let SlotOrigin::Open(input) = context.slot(slot).origin {
                            require(domain, current, input, ty);
                        }
                    }
                } else if let SlotOrigin::Open(input) = context.this.origin {
                    require(domain, current, input, &ScopeType::Unknown);
                }
            }
            Constraint::Or => starts.push(arms.len()),
            Constraint::Arm => arms.push(Scopes::new()),
            Constraint::EndOr => {
                let start = starts.pop().unwrap();
                if let Some(options) = arms.drain(start..).reduce(either) {
                    let parent = arms.last_mut().unwrap();
                    for (slot, ty) in options {
                        require(domain, parent, slot, &ty);
                    }
                }
            }
        }
    }
    arms.pop().unwrap()
}
