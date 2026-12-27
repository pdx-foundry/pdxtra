//! A proven reset in an event's immediate block starts a new lifetime
//! for that name. A joint path must have reset it on *every* arm, but
//! any refill after the reset can supply a type. A skipped refill adds
//! no type. Without a refill the ordinary project-wide rule still applies.
use super::{
    flow::{Key, Op},
    graph::Graph,
    state::include,
};
use crate::scope::ScopeType;
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    sync::Arc,
};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Window {
    pub immediate: bool,
    // A selection list can have hundreds of alternatives. Share the name
    // index so splitting a path does not clone every string and type set.
    slots: Arc<BTreeMap<String, usize>>,
    // None means the reset was not established on every incoming path.
    values: Arc<Vec<Option<Refill>>>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Refill {
    scope: Option<Arc<ScopeType>>,
    present: bool,
    vanilla: bool,
}

impl Refill {
    fn add(&mut self, scope: &ScopeType, vanilla: bool) -> bool {
        let Some(prior) = &mut self.scope else {
            self.scope = Some(Arc::new(scope.clone()));
            self.vanilla = vanilla;
            return true;
        };
        let changed = self.vanilla && !vanilla;
        self.vanilla &= vanilla;
        if prior.as_ref() == scope {
            return changed;
        }
        include(Arc::make_mut(prior), scope) || changed
    }

    fn merge(slot: &mut Option<Self>, other: Option<&Self>) -> bool {
        let Some(prior) = slot else { return false };
        let Some(other) = other else {
            *slot = None;
            return true;
        };
        let changed = prior.present && !other.present;
        prior.present &= other.present;
        if let Some(scope) = &other.scope
            && prior
                .scope
                .as_ref()
                .is_none_or(|p| !Arc::ptr_eq(p, scope) || prior.vanilla != other.vanilla)
        {
            return prior.add(scope, other.vanilla) || changed;
        }
        changed
    }
}

impl Window {
    pub fn clear(&mut self, name: &str) {
        if !self.immediate {
            self.forget_writes(name);
            return;
        }
        let next = self.values.len();
        let index = *self.slots.get(name).unwrap_or(&next);
        let values = Arc::make_mut(&mut self.values);
        if index == next {
            Arc::make_mut(&mut self.slots).insert(name.into(), index);
            values.push(Some(Refill::default()));
        } else {
            values[index] = Some(Refill::default());
        }
    }

    pub fn forget_writes(&mut self, name: &str) {
        if let Some(&i) = self.slots.get(name)
            && self.values[i].is_some()
        {
            Arc::make_mut(&mut self.values)[i] = Some(Refill::default());
        }
    }

    fn get(&self, name: &str) -> Option<&Refill> {
        self.values[*self.slots.get(name)?].as_ref()
    }

    pub fn present(&self, name: &str) -> bool {
        self.get(name).is_some_and(|slot| slot.present)
    }

    pub fn clear_all(&mut self, names: impl Iterator<Item = String>) {
        if self.immediate {
            for name in names {
                self.clear(&name);
            }
        }
        for slot in Arc::make_mut(&mut self.values).iter_mut().flatten() {
            *slot = Refill::default();
        }
    }

    pub fn write(&mut self, name: &str, scope: &ScopeType, vanilla: bool) {
        if let Some(&i) = self.slots.get(name)
            && let Some(slot) = &mut Arc::make_mut(&mut self.values)[i]
        {
            slot.present = true;
            slot.add(scope, vanilla);
        }
    }

    pub fn read(&self, name: &str) -> Option<(&ScopeType, bool)> {
        let slot = self.get(name)?;
        Some((slot.scope.as_deref()?, slot.vanilla))
    }

    pub fn active(&self) -> bool {
        !self.slots.is_empty()
    }

    pub fn invalidate(&mut self) {
        self.slots = Default::default();
        self.values = Default::default();
    }

    pub fn invalidate_name(&mut self, name: &str) {
        if let Some(&i) = self.slots.get(name) {
            Arc::make_mut(&mut self.values)[i] = None;
        }
    }

    pub fn merge(&mut self, other: &Self) -> bool {
        if !self.active() || Arc::ptr_eq(&self.values, &other.values) {
            return false;
        }
        let mut changed = false;
        let values = Arc::make_mut(&mut self.values);
        if Arc::ptr_eq(&self.slots, &other.slots) {
            for (slot, incoming) in values.iter_mut().zip(other.values.iter()) {
                changed |= Refill::merge(slot, incoming.as_ref());
            }
        } else {
            for (name, &index) in self.slots.iter() {
                changed |= Refill::merge(&mut values[index], other.get(name));
            }
        }
        changed
    }
}

// Only the synchronous prefix of a fired event can interrupt its caller.
// Summarize possible writes once, including cycles through scripts and hooks.
#[derive(Clone, Default)]
pub(super) struct Writes {
    all: bool,
    names: BTreeSet<String>,
}

impl Writes {
    fn add(&mut self, name: &str) {
        if name.contains('$') || name.starts_with('@') {
            self.all = true;
        } else {
            self.names.insert(name.into());
        }
    }

    fn include(&mut self, other: &Self) -> bool {
        if self.all {
            return false;
        }
        self.all = other.all;
        let before = self.names.len();
        self.names.extend(other.names.iter().cloned());
        self.all || before != self.names.len()
    }

    pub fn invalidate(&self, window: &mut Window) {
        if self.all {
            window.invalidate();
        } else {
            for name in &self.names {
                window.invalidate_name(name);
            }
        }
    }

    pub fn collect(graph: &Graph) -> Vec<Self> {
        let n = graph.nodes.len();
        let mut callers = vec![Vec::new(); n];
        let mut writes = vec![Self::default(); n];
        let mut queue = VecDeque::new();
        let mut queued = vec![false; n];
        for (i, node) in graph.nodes.iter().enumerate() {
            let mut isolated = 0;
            for step in &node.body.steps {
                let target = match &step.op {
                    Op::Isolate(_) => {
                        isolated += 1;
                        continue;
                    }
                    Op::Restore => {
                        isolated -= 1;
                        continue;
                    }
                    _ if isolated != 0 => continue,
                    // An inherited event may supply an unmodeled immediate.
                    Op::External(key) if *key == node.body.key => {
                        writes[i].all = true;
                        break;
                    }
                    Op::Display => break,
                    Op::Save {
                        global: true, name, ..
                    }
                    | Op::ClearGlobal(Some(name)) => {
                        writes[i].add(name);
                        continue;
                    }
                    Op::ClearGlobal(None) | Op::Opaque | Op::Insert(..) => {
                        writes[i].all = true;
                        break;
                    }
                    Op::Call(call) if matches!(call.key, Key::Effect(_)) => &call.key,
                    Op::Fire(fire) if !fire.delayed => &fire.key,
                    _ => continue,
                };
                let Some(ids) = graph
                    .by_id
                    .get(target)
                    .filter(|ids| ids.len() == 1 || matches!(target, Key::Action(_)))
                else {
                    writes[i].all = true;
                    break;
                };
                for &id in ids {
                    callers[id].push(i);
                }
            }
            if writes[i].all || !writes[i].names.is_empty() {
                queue.push_back(i);
                queued[i] = true;
            }
        }
        while let Some(id) = queue.pop_front() {
            queued[id] = false;
            let effects = writes[id].clone();
            for &caller in &callers[id] {
                if writes[caller].include(&effects) && !queued[caller] {
                    queued[caller] = true;
                    queue.push_back(caller);
                }
            }
        }
        writes
    }
}
