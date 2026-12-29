//! Scope inputs and parameter substitutions in one invocation. Selectors
//! capture the binding at entry, even if a nested command replaces it.
use super::super::{
    flow::{Invocation, Site},
    report::Solution,
    state::{Arm, Conditions, Globals, Read, State},
};
use super::{Args, Frame, Input, Solver, Uses, resolve, substitute};
use crate::{
    NamePart, NamePattern,
    scope::{
        self, ArgumentScope, Context, ScopeBinding, ScopeSlot, ScopeType, ScriptInput, Slot,
        SlotOrigin,
    },
};
use pdx_rules::ScopeTables;
use std::collections::BTreeMap;

impl Frame {
    pub(super) fn new(
        id: usize,
        state: &State,
        scope: Context,
        args: Args,
        witness: Option<Site>,
    ) -> Self {
        Self {
            id,
            pc: 0,
            uses: Uses::default(),
            input: Input {
                witness,
                state: state.clone(),
                scope,
                paths: BTreeMap::new(),
                arms: Vec::new(),
                args,
                sources: BTreeMap::new(),
                quotes: BTreeMap::new(),
            },
            selectors: BTreeMap::new(),
            copies: BTreeMap::new(),
            branches: Vec::new(),
        }
    }

    pub(super) fn active_arms(&self) -> Vec<Arm> {
        self.input
            .arms
            .iter()
            .chain(self.branches.iter().filter_map(|b| b.arm.as_ref()))
            .cloned()
            .collect()
    }

    pub(super) fn conditions(&self, binding: &ScopeBinding) -> Option<&Conditions> {
        match binding {
            ScopeBinding::Caller(slot) => self.input.paths.get(slot),
            ScopeBinding::Selector(at) => self.copies.get(at),
            ScopeBinding::Fixed(_) => None,
        }
    }

    // Mirror Context::at_use for the small subset of scope inputs with
    // branch-dependent types. A fixed link output loses that association.
    pub(super) fn inherit(&mut self, caller: &Frame, changes: &ArgumentScope) {
        self.input.arms = caller.active_arms();
        for (slot, paths) in &caller.input.paths {
            let key = match slot {
                ScopeSlot::Prev(depth) => ScopeSlot::Prev(depth + changes.pushes),
                _ => *slot,
            };
            if !changes.slots.contains_key(&key) {
                self.input.paths.insert(key, paths.clone());
            }
        }
        for (&key, binding) in &changes.slots {
            if let Some(paths) = caller.conditions(binding) {
                self.input.paths.insert(key, paths.clone());
            }
        }
    }

    pub(super) fn binding<'a>(&'a self, binding: &'a ScopeBinding) -> &'a ScopeType {
        match binding {
            ScopeBinding::Caller(slot) => self
                .input
                .scope
                .slot_ref(*slot)
                .map_or(&ScopeType::Unknown, |s| &s.ty),
            ScopeBinding::Fixed(ty) => ty,
            ScopeBinding::Selector(at) => self.selectors.get(at).unwrap_or(&ScopeType::Unknown),
        }
    }

    pub(super) fn context(&self, changes: &ArgumentScope) -> Context {
        if changes
            .slots
            .values()
            .any(|b| matches!(b, ScopeBinding::Selector(_)))
        {
            let mut changes = changes.clone();
            for value in changes.slots.values_mut() {
                if let ScopeBinding::Selector(_) = value {
                    *value = ScopeBinding::Fixed(self.binding(value).clone());
                }
            }
            self.input.scope.at_use(&changes)
        } else {
            self.input.scope.at_use(changes)
        }
    }

    pub(super) fn incoming_slots(
        &self,
        tables: &ScopeTables,
        links: &[Slot],
        state: &State,
        globals: &Globals,
    ) -> Vec<ScopeType> {
        links
            .iter()
            .map(|slot| {
                let input = |i| self.input.scope.slot(ScopeSlot::From(i + 1));
                match &slot.origin {
                    SlotOrigin::Incoming(i) => input(*i).ty,
                    SlotOrigin::SavedInput(pattern) => resolve(pattern, &self.input.args)
                        .map(|name| state.read(globals, &name, false).scope())
                        .unwrap_or_default(),
                    SlotOrigin::Linked(i, link) => {
                        let Some(rule) = tables.links.get(link) else {
                            return ScopeType::Unknown;
                        };
                        let source = input(*i);
                        if source
                            .rejected(tables, &rule.input_scopes)
                            .is_some_and(|bad| bad.ty == source.ty)
                        {
                            return ScopeType::Unknown;
                        }
                        slot.ty.clone()
                    }
                    SlotOrigin::Open(ScriptInput::Slot(key)) => self.input.scope.slot(*key).ty,
                    SlotOrigin::EventTarget(at) | SlotOrigin::Open(ScriptInput::Parameter(at)) => {
                        self.selectors.get(at).cloned().unwrap_or_default()
                    }
                    _ => slot.ty.clone(),
                }
            })
            .collect()
    }

    pub(super) fn arguments(&self, call: &Invocation) -> Args {
        call.arguments
            .iter()
            .filter_map(|(key, value)| {
                if !value.when.iter().all(|(p, &want)| {
                    self.input.args.get(p).map_or(want.omitted, |s| {
                        want.supplied == Some(!s.eq_ignore_ascii_case("no"))
                    })
                }) {
                    return None;
                }
                Some((key.clone(), substitute(&value.parts, &self.input.args)?))
            })
            .collect()
    }

    pub(super) fn read(
        &mut self,
        state: &State,
        result: &mut Solution,
        site: Option<Site>,
        name: &str,
        selector: usize,
    ) {
        let concrete = resolve(name, &self.input.args);
        let read = concrete.as_ref().map_or(Read::Uncertain, |id| {
            state.read(&result.globals, id, site.is_some() || name.contains('$'))
        });
        let scope = read.clone().scope();
        self.copies.remove(&selector);
        if let Some(paths) = concrete.as_ref().and_then(|name| state.conditions(name)) {
            self.copies.insert(selector, paths);
        }
        self.selectors.insert(selector, scope);
        // Keep only this read's result. Retaining a snapshot of
        // every preceding save at every read costs quadratic space.
        if let Some(site) = site {
            if let Some(id) = &concrete {
                result
                    .links
                    .extend(state.reaching_saves(id).map(|save| (site, save)));
                if let Some(writes) = state.window.writes(id) {
                    result
                        .links
                        .extend(writes.iter().map(|&write| (site, write)));
                }
                result
                    .reads
                    .insert((site, id.to_string(), state.window.writes(id).is_none()));
            }
            result.bind(site, name, &read);
            if concrete.is_none() {
                result.mark_unresolved(site);
            }
        }
        if name.contains('$') {
            if let Some(id) = concrete {
                self.uses.add(id.into_owned(), read);
            }
        } else if !self.input.quotes.is_empty() {
            self.uses.add(name.to_owned(), read);
        }
    }

    pub(super) fn owner(&mut self, state: &State, solver: &Solver, pattern: &str) {
        if let Some(owner) = resolve(pattern, &self.input.args)
            && let Some(steps) = scope::parse(solver.tables, &owner)
        {
            for step in steps {
                if let scope::Step::EventTarget(id) = step {
                    let read = state.read(&solver.result.globals, &id, true);
                    self.uses.add(id, read);
                }
            }
        }
    }

    pub(super) fn select(
        &mut self,
        state: &State,
        solver: &mut Solver,
        parameter: &str,
        at: usize,
        scope: &ArgumentScope,
    ) -> usize {
        let mut previous = 0;
        self.copies.remove(&at);
        let ty = resolve(parameter, &self.input.args)
            .and_then(|name| {
                let steps = scope::parse(solver.tables, &name)?;
                if let Some(scope::Step::EventTarget(id)) = steps
                    .iter()
                    .rev()
                    .find(|step| !matches!(step, scope::Step::This))
                    && let Some(paths) = state.conditions(id)
                {
                    self.copies.insert(at, paths);
                }
                for step in &steps {
                    if let scope::Step::Prev(depth) = step {
                        previous = previous.max(*depth);
                    }
                    if let scope::Step::EventTarget(id) = step {
                        let read = state.read(&solver.result.globals, id, true);
                        if let Some(pattern) = NamePattern::parse(parameter.trim_end_matches('?'))
                            && let [NamePart::Parameter { name, .. }] = &pattern.parts[..]
                            && let Some(source) = self.input.sources.get(name)
                        {
                            solver.result.argument(source, id, &read);
                        }
                        self.uses.add(id.clone(), read);
                    }
                }
                Some(
                    self.context(scope)
                        .evaluate_links(
                            solver.tables,
                            &steps,
                            |id| state.read(&solver.result.globals, id, false).scope(),
                            |_, _| {},
                        )
                        .0
                        .ty,
                )
            })
            .unwrap_or_default();
        self.selectors.insert(at, ty);

        previous
    }
}
