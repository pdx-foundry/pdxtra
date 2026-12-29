//! A proven reset in an event's immediate block starts a new lifetime
//! for that name. A joint path must have reset it on *every* arm, but
//! any refill after the reset can supply a type. A skipped refill adds
//! no type. Without a refill the ordinary project-wide rule still applies.
use super::{
    flow::{Key, Op, Site},
    graph::Graph,
    state::include,
};
use crate::scope::ScopeType;
use std::{
    collections::{BTreeSet, HashMap, VecDeque},
    rc::Rc,
};

// A branch in a large selection list usually changes one name. Copy a
// small group of slots on write and skip unchanged groups at a join.
const PAGE: usize = 16;
type Page = [Option<Refill>; PAGE];

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Window {
    pub immediate: bool,
    // A selection list can have hundreds of alternatives. Share the name
    // index so splitting a path does not clone every string and type set.
    slots: Rc<HashMap<String, usize>>,
    // None means the reset was not established on every incoming path.
    pages: Rc<Vec<Rc<Page>>>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Refill {
    writes: Vec<Site>,
    scope: Option<Rc<ScopeType>>,
    present: bool,
    vanilla: bool,
}

impl Refill {
    fn add(&mut self, scope: &Rc<ScopeType>, vanilla: bool) -> bool {
        let Some(prior) = &mut self.scope else {
            self.scope = Some(scope.clone());
            self.vanilla = vanilla;
            return true;
        };
        let changed = self.vanilla && !vanilla;
        self.vanilla &= vanilla;
        if prior == scope {
            return changed;
        }
        include(Rc::make_mut(prior), scope) || changed
    }

    fn merge(slot: &mut Option<Self>, other: Option<&Self>) -> bool {
        let Some(prior) = slot else { return false };
        let Some(other) = other else {
            *slot = None;
            return true;
        };
        let mut changed = prior.present && !other.present;
        for &site in &other.writes {
            if !prior.writes.contains(&site) {
                prior.writes.push(site);
                changed = true;
            }
        }
        prior.present &= other.present;
        if let Some(scope) = &other.scope
            && prior
                .scope
                .as_ref()
                .is_none_or(|p| !Rc::ptr_eq(p, scope) || prior.vanilla != other.vanilla)
        {
            return prior.add(scope, other.vanilla) || changed;
        }
        changed
    }
}

impl Window {
    fn slot(&self, index: usize) -> &Option<Refill> {
        &self.pages[index / PAGE][index % PAGE]
    }

    fn slot_mut(&mut self, index: usize) -> &mut Option<Refill> {
        let pages = Rc::make_mut(&mut self.pages);
        &mut Rc::make_mut(&mut pages[index / PAGE])[index % PAGE]
    }

    pub fn clear(&mut self, name: &str) {
        if !self.immediate {
            self.forget_writes(name);
            return;
        }
        let next = self.slots.len();
        let index = *self.slots.get(name).unwrap_or(&next);
        if index == next {
            Rc::make_mut(&mut self.slots).insert(name.into(), index);
            if index.is_multiple_of(PAGE) {
                Rc::make_mut(&mut self.pages).push(Rc::default());
            }
        }
        *self.slot_mut(index) = Some(Refill::default());
    }

    pub fn forget_writes(&mut self, name: &str) {
        // Branches share all slots. A reset with no subsequent write is
        // already empty, so keep the shared vector in that case.
        if let Some(&i) = self.slots.get(name)
            && self
                .slot(i)
                .as_ref()
                .is_some_and(|slot| slot.scope.is_some())
        {
            *self.slot_mut(i) = Some(Refill::default());
        }
    }

    fn get(&self, name: &str) -> Option<&Refill> {
        self.slot(*self.slots.get(name)?).as_ref()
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
        for page in Rc::make_mut(&mut self.pages) {
            for slot in Rc::make_mut(page).iter_mut().flatten() {
                *slot = Refill::default();
            }
        }
    }

    pub fn write(&mut self, name: &str, scope: &Rc<ScopeType>, vanilla: bool, site: Option<Site>) {
        if let Some(&i) = self.slots.get(name)
            && let Some(slot) = self.slot_mut(i)
        {
            if let Some(site) = site
                && !slot.writes.contains(&site)
            {
                slot.writes.push(site);
            }
            slot.present = true;
            slot.add(scope, vanilla);
        }
    }

    pub fn writes(&self, name: &str) -> Option<&[Site]> {
        Some(&self.get(name)?.writes)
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
        self.pages = Default::default();
    }

    pub fn invalidate_name(&mut self, name: &str) {
        if let Some(&i) = self.slots.get(name) {
            *self.slot_mut(i) = None;
        }
    }

    pub fn merge(&mut self, other: &Self) -> bool {
        if !self.active() || Rc::ptr_eq(&self.pages, &other.pages) {
            return false;
        }
        let mut changed = false;
        let pages = Rc::make_mut(&mut self.pages);
        if Rc::ptr_eq(&self.slots, &other.slots) {
            for (page, next) in pages.iter_mut().zip(other.pages.iter()) {
                if Rc::ptr_eq(page, next) {
                    continue;
                }
                for (slot, incoming) in Rc::make_mut(page).iter_mut().zip(next.iter()) {
                    changed |= Refill::merge(slot, incoming.as_ref());
                }
            }
        } else {
            for (name, &index) in self.slots.iter() {
                let slot = &mut Rc::make_mut(&mut pages[index / PAGE])[index % PAGE];
                changed |= Refill::merge(slot, other.get(name));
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_branch_copies_only_changed_slots_and_joins_by_name() {
        let names: Vec<_> = (0..=2 * PAGE).map(|i| format!("target_{i}")).collect();
        let mut base = Window {
            immediate: true,
            ..Default::default()
        };
        base.clear_all(names.iter().cloned());
        let mut branch = base.clone();
        let name = &names[PAGE];
        branch.forget_writes(name);
        assert!(Rc::ptr_eq(&branch.pages, &base.pages));

        let country = Rc::new(ScopeType::single("country"));
        branch.write(name, &country, true, None);
        assert!(Rc::ptr_eq(&branch.pages[0], &base.pages[0]));
        assert!(Rc::ptr_eq(&branch.pages[2], &base.pages[2]));
        assert!(base.read(name).is_none());
        assert_eq!(branch.read(name), Some((country.as_ref(), true)));

        // Only one path refilled the slot. Its type is still possible.
        assert!(base.merge(&branch));
        assert!(!base.present(name));
        assert_eq!(base.read(name), Some((country.as_ref(), true)));

        let mut reordered = Window {
            immediate: true,
            ..Default::default()
        };
        reordered.clear_all(names.iter().rev().cloned());
        reordered.write(&names[PAGE - 1], &country, false, None);
        reordered.invalidate_name(name);
        assert!(base.merge(&reordered));
        assert!(base.read(name).is_none());
        assert_eq!(base.read(&names[PAGE - 1]), Some((country.as_ref(), false)));
        assert!(base.read(&names[PAGE + 1]).is_none());
        assert_eq!(branch.read(name), Some((country.as_ref(), true)));
    }
}
