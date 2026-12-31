//! Apply transfers at call, fire and save sites. Script calls can return
//! updated state. Event fires enqueue a new execution with a snapshot.
use super::super::{
    flow::{Fire, Invocation, Key, Op, Operand, Site},
    state::{Conditions, Save, State},
};
use super::{Args, Frame, Solver, events, resolve};
use crate::{
    NamePart,
    scope::{ScopeBinding, ScopeSlot},
};
use std::{collections::BTreeSet, rc::Rc};

impl Solver<'_> {
    // A computed ID or effect name can add an entrance alongside an
    // ordinary caller. Preserve the literal parts when limiting its reach.
    fn open_receivers(&mut self, key: &Key) {
        let targets: Vec<_> = self
            .graph
            .by_id
            .iter()
            .filter(|(candidate, _)| key.possible_target(candidate))
            .flat_map(|(_, ids)| ids.iter().copied())
            .collect();
        for id in targets {
            self.send(id, &State::open(), &[]);
        }
    }

    pub(super) fn fire(
        &mut self,
        fire: &Fire,
        frame: &Frame,
        state: &mut State,
        site: Option<Site>,
    ) {
        if state.preview {
            return;
        }
        let key = &fire.key;
        let (Key::Event(id) | Key::Action(id)) = key else {
            return;
        };
        let Some(name) = resolve(id, &frame.input.args) else {
            if !fire.delayed {
                state.window.invalidate();
            }
            self.open_receivers(key);
            return;
        };
        // A scripted effect can supply the entire event ID through an argument.
        let name = if matches!(key, Key::Event(_))
            && id.contains('$')
            && self
                .calls
                .iter()
                .chain(site.iter())
                .any(|s| crate::engine::is_augmented(s.file.path(self.db)))
            && let Some(game_id) = self.event_names.get(&name)
        {
            std::borrow::Cow::Borrowed(game_id.as_str())
        } else {
            name
        };
        let mut from = frame.incoming_slots(self.tables, &fire.from, state, &self.result.globals);
        let root = &self.graph.nodes[self.root].body.key;
        if matches!(root, Key::Event(_)) && fire.event_root {
            from[0] = frame.input.scope.root.ty.clone();
        }
        // A detached script has no known calling context.
        if let Some(site) = site
            && !root.script()
        {
            let recipient = fire
                .recipient
                .as_deref()
                .map(|binding| frame.binding(binding));
            self.result.bind_script_slots(site, &name, &from, recipient);
        }
        let key = if matches!(key, Key::Event(_)) {
            Key::Event(name.into_owned())
        } else {
            Key::Action(name.into_owned())
        };
        let Some(ids) = self.graph.by_id.get(&key).cloned() else {
            if !fire.delayed {
                state.window.invalidate();
            }
            return;
        };
        let snapshot = state.for_event();
        for id in ids {
            self.send(id, &snapshot, &from);
        }
        if !fire.delayed {
            self.interrupt(state, &key);
        }
    }

    pub(super) fn interrupt(&self, state: &mut State, key: &Key) {
        if !state.window.active() {
            return;
        }
        let Some(ids) = self
            .graph
            .by_id
            .get(key)
            .filter(|ids| ids.len() == 1 || matches!(key, Key::Action(_)))
        else {
            state.window.invalidate();
            return;
        };
        for &id in ids {
            self.graph.writes[id].invalidate(&mut state.window);
        }
    }

    pub(super) fn clear(&self, state: &mut State, pattern: Option<&str>, args: &Args) {
        if state.preview {
            return;
        }
        let name = pattern.and_then(|p| resolve(p, args));
        if pattern.is_some() && name.is_none() {
            state.window.invalidate();
        } else {
            state.clear_global(name.as_deref(), &self.result.globals);
        }
    }

    pub(super) fn prepare_call(
        &mut self,
        frame: &Frame,
        state: &mut State,
        site: Option<Site>,
        call: &Invocation,
        active: &BTreeSet<usize>,
    ) -> Option<Frame> {
        let computed;
        let key = if let Key::Effect(command) = &call.key
            && command.contains('$')
        {
            let Some(command) = resolve(command, &frame.input.args) else {
                if !state.preview
                    && let Some(fire) = call.fire()
                {
                    self.open_receivers(&fire.key);
                }
                state.obscure();
                return None;
            };
            if let Some(global) = super::super::save_global(&command) {
                if let Some(Operand::Name(name)) = &call.operand {
                    self.save(
                        state,
                        frame,
                        site,
                        name,
                        global,
                        call.scope
                            .slots
                            .get(&ScopeSlot::This)
                            .unwrap_or(&ScopeBinding::Caller(ScopeSlot::This)),
                    );
                } else if global {
                    state.window.invalidate();
                } else {
                    state.obscure();
                }
                return None;
            }
            let spelling = command.to_ascii_lowercase();
            if let Some(rules) = self
                .rules
                .aliases
                .get("effect")
                .and_then(|effects| effects.get(&spelling))
            {
                if spelling == "clear_global_event_target" {
                    if let Some(Operand::Name(name)) = &call.operand {
                        self.clear(state, Some(name), &frame.input.args);
                    } else {
                        state.window.invalidate();
                    }
                } else if spelling == "clear_global_event_targets" {
                    self.clear(state, None, &frame.input.args);
                } else if let Some(fire) = call.fire()
                    && match fire.key {
                        Key::Action(_) => spelling == "fire_on_action",
                        Key::Event(_) => rules
                            .iter()
                            .any(|rule| events::fires_event(self.rules, rule, &spelling)),
                        _ => false,
                    }
                {
                    self.fire(
                        fire,
                        frame,
                        state,
                        site.filter(|_| fire.recipient.is_some()),
                    );
                }
                return None;
            }
            computed = Key::Effect(command.into_owned());
            &computed
        } else {
            &call.key
        };
        let Some([id]) = self.graph.by_id.get(key).map(Vec::as_slice) else {
            if matches!(key, Key::Effect(_)) {
                state.obscure();
            }
            return None;
        };
        let id = *id;
        let mut quotes = self
            .graph
            .quotes
            .get(&(frame.id, frame.pc - 1))
            .cloned()
            .unwrap_or_default();
        if !frame.input.quotes.is_empty() {
            for (name, value) in &call.arguments {
                if let [NamePart::Parameter { name: param, .. }] = &value.parts[..]
                    && let Some(&i) = frame.input.quotes.get(param)
                {
                    quotes.insert(name.clone(), i);
                }
            }
        }
        if !self.graph.relevant[id] && quotes.is_empty() {
            return None;
        }
        if active.contains(&id) {
            if matches!(key, Key::Effect(_)) {
                state.obscure();
            }
            return None;
        }
        let mut next = Frame::new(
            id,
            state,
            frame.context(&call.scope),
            frame.arguments(call),
            site.or(frame.input.witness),
        );
        next.inherit(frame, &call.scope);
        // Two arguments may spell the same name and be read on opposite
        // sides of a save. Preserve the supplying parameter through wrappers.
        for (name, value) in &next.input.args {
            if !value.contains(':') {
                continue;
            }
            let source = match &call.arguments[name].parts[..] {
                [NamePart::Parameter { name, .. }] => frame.input.sources.get(name).cloned(),
                _ => None,
            }
            .or_else(|| site.map(|site| (site, name.clone())));
            if let Some(source) = source {
                next.input.sources.insert(name.clone(), source);
            }
        }
        next.input.quotes = quotes;
        Some(next)
    }

    pub(super) fn save(
        &mut self,
        state: &mut State,
        frame: &Frame,
        site: Option<Site>,
        pattern: &str,
        global: bool,
        binding: &ScopeBinding,
    ) {
        if state.preview {
            return;
        }
        let Some(name) = resolve(pattern, &frame.input.args) else {
            if global {
                state.window.invalidate();
            } else {
                state.obscure();
            }
            return;
        };
        let ty = self.saved_scope(frame.binding(binding));
        let provider = self.graph.nodes[frame.id].provider;
        let declared = self.result.globals.declared.contains_key(name.as_ref());
        if declared && let Some(site) = site.or_else(|| self.calls.last().copied()) {
            self.result.check_save(self.tables, site, &name, &ty);
        }
        if !global
            && provider.is_none()
            && let Some(site) = site
        {
            self.result.local_writes.insert((site, name.to_string()));
        }
        if global {
            state
                .window
                .write(&name, &ty, provider == Some("vanilla"), site);
            if provider.is_none() {
                if let Some(site) = site {
                    self.result
                        .global_writes
                        .entry(name.to_string())
                        .or_default()
                        .insert(site);
                }
                self.observed_globals.add(&name, &ty, false);
            } else {
                self.imported_globals
                    .add(&name, &ty, provider == Some("vanilla"));
            }

            // A global needs ordered history only if some save can replace it.
            // Keep the test local to this exact save, including computed names.
            let steps = &self.graph.nodes[frame.id].body.steps;
            let previous = frame.pc.checked_sub(2).map(|i| &steps[i].op);
            if !matches!(previous, Some(Op::Absent { name: id, ..}) if id == pattern) {
                self.unguarded.insert(name.to_string());
            }
            if !self.tracked.contains(name.as_ref()) {
                return;
            }
        }
        let input =
            (!matches!(binding, ScopeBinding::Fixed(_))).then(|| (frame.id, binding.clone()));
        let conditions = Conditions::at_save(&ty, frame.conditions(binding), &frame.active_arms());
        let save = Rc::new(Save {
            scope: ty,
            site,
            calls: self.calls.clone(),
            input,
            provider: provider.map(str::to_owned),
            conditions,
        });
        // A declaration fixes the read type, but only a save proves presence.
        if let Some(prior) = state.replace(name.to_string(), global, save.clone())
            && !declared
        {
            for earlier in &prior.saves {
                self.warnings.observe(self.tables, &name, earlier, &save);
            }
        }
    }
}
