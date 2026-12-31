//! Propagate snapshots across events. Effects execute on their caller's
//! state, with a separate scope frame, and return to that call only.
mod calls;
mod frame;

use super::{
    super::events,
    flow::{Body, Fire, Isolation, Key, Op, Site},
    graph::Graph,
    overwrite::Warnings,
    report::Solution,
    state::{Arm, Conditions, Globals, Read, State},
};
use crate::{
    NamePart, NamePattern, Project,
    scope::{Context, ScopeSlot, ScopeType, Slot, SlotOrigin},
};
use pdx_rules::ScopeTables;
use salsa::Database;
use std::{
    collections::{BTreeMap, BTreeSet, HashSet, VecDeque},
    rc::Rc,
    sync::Arc,
};

type Args = BTreeMap<String, String>;

fn substitute(parts: &[NamePart], args: &Args) -> Option<String> {
    let mut result = String::new();
    for part in parts {
        let text = match part {
            NamePart::Literal(text) | NamePart::Default(text) => text,
            NamePart::Parameter { name, fallback } => args.get(name).or(fallback.as_ref())?,
        };
        if result.len() + text.len() > 4096 {
            return None;
        }
        result.push_str(text);
    }
    (!result.is_empty()).then_some(result)
}

fn resolve<'a>(text: &'a str, args: &Args) -> Option<std::borrow::Cow<'a, str>> {
    if !text.contains('$') {
        return (!text.starts_with('@')).then_some(text.into());
    }
    Some(substitute(&NamePattern::parse(text)?.parts, args)?.into())
}

struct Branch {
    entry: State,
    arm: Option<Arm>,
    impossible: bool,
    exit: Option<State>,
    first: usize,
    iterations: Vec<State>,
}

impl Branch {
    fn repeat(&mut self, state: &mut State, count: Option<u32>, conditional: bool) -> bool {
        let Some(n) = count.map(|n| n as usize) else {
            let changed = self.entry.merge(state);
            *state = self.entry.clone();
            return changed;
        };
        // A literal count has no zero-trip path unless it also has a limit.
        // Skip complete periods when a large count repeats the same state.
        if state == &self.entry && self.iterations.is_empty() {
            return false;
        }
        let done = self.iterations.len() + 1;
        if done < n {
            if let Some(start) = self.iterations.iter().position(|s| s == state) {
                let period = self.iterations.len() - start;
                *state = self.iterations[start + (n - done) % period].clone();
            } else {
                self.iterations.push(state.clone());
                return true;
            }
        }
        if conditional {
            state.merge(&self.entry);
            for exit in &self.iterations {
                state.merge(exit);
            }
        }
        false
    }
}

fn merge_into(current: &mut Option<State>, state: &State) -> bool {
    match current {
        None => {
            *current = Some(state.clone());
            true
        }
        Some(prior) => prior.merge(state),
    }
}

struct Input {
    witness: Option<Site>,
    state: State,
    scope: Context,
    paths: BTreeMap<ScopeSlot, Conditions>,
    arms: Vec<Arm>,
    args: Args,
    sources: BTreeMap<String, (Site, String)>,
    quotes: BTreeMap<String, usize>,
}

impl Input {
    fn matches(&self, other: &Self, previous: usize) -> bool {
        self.witness == other.witness
            && self.args == other.args
            && self.sources == other.sources
            && self.quotes == other.quotes
            && self.paths == other.paths
            && self.arms == other.arms
            && self.state == other.state
            && self.scope.same_inputs(&other.scope, previous)
    }
}

#[derive(Default)]
struct Uses(BTreeMap<String, Read>);

impl Uses {
    fn add(&mut self, name: String, read: Read) {
        self.0
            .entry(name)
            .and_modify(|known| known.merge(&read))
            .or_insert(read);
    }

    // An invocation has two results: its outgoing state and the names each
    // caller must check. Reuse both when two branches make the same call.
    fn replay(&self, site: Option<Site>, caller: Option<&mut Frame>, result: &mut Solution) {
        let Some(site) = site else { return };
        let mut caller = caller.filter(|f| f.input.witness.is_some());
        for (name, read) in &self.0 {
            result.bind(site, name, read);
            if let Some(frame) = &mut caller {
                frame.uses.add(name.clone(), read.clone());
            }
        }
    }
}

struct Completed {
    input: Input,
    state: State,
    uses: Uses,
}

struct Frame {
    uses: Uses,
    id: usize,
    pc: usize,
    input: Input,
    selectors: BTreeMap<usize, ScopeType>,
    copies: BTreeMap<usize, Conditions>,
    branches: Vec<Branch>,
}

#[derive(Default)]
struct Pending {
    state: Option<State>,
    queued: bool,
}

struct Solver<'a> {
    db: &'a dyn salsa::Database,
    graph: Graph<'a>,
    event_names: &'a crate::registry::event_names::Names,
    tables: &'a ScopeTables,
    rules: &'a pdx_rules::Rules,
    // The execution that entered this chain of scripted calls.
    root: usize,
    // Only saves need to keep a call path after their frame returns.
    calls: Vec<Site>,
    scopes: BTreeMap<ScopeType, Rc<ScopeType>>,
    inputs: Vec<BTreeMap<Vec<ScopeType>, Pending>>,
    visited: Vec<bool>,
    queue: VecDeque<(usize, Vec<ScopeType>)>,
    result: Solution,
    warnings: Warnings,
    observed_globals: Globals,
    imported_globals: Globals,
    unguarded: HashSet<String>,
    tracked: HashSet<String>,
}

impl Solver<'_> {
    // Many saves in one script have the same small set of possible types.
    // Normalize each set once per solve and share it across branch snapshots.
    fn saved_scope(&mut self, scope: &ScopeType) -> Rc<ScopeType> {
        if let Some(known) = self.scopes.get(scope) {
            return known.clone();
        }
        let ty = Rc::new(canonical(self.tables, scope));
        self.scopes.insert(scope.clone(), ty.clone());
        ty
    }

    fn send(&mut self, id: usize, state: &State, from: &[ScopeType]) {
        if !self.graph.relevant[id] {
            return;
        }
        // Keep FROM with the saves that arrived on that path. Independently
        // joining the two can invent an incompatible pair at a later save.
        let mut slots = from.iter().take(events::DEPTH).cloned().collect::<Vec<_>>();
        while slots.last() == Some(&ScopeType::Unknown) {
            slots.pop();
        }
        let input = self.inputs[id].entry(slots.clone()).or_default();
        if merge_into(&mut input.state, state) && !input.queued {
            input.queued = true;
            self.queue.push_back((id, slots));
        }
    }

    fn run(&mut self) {
        for (i, open) in self.graph.roots.clone() {
            self.send(
                i,
                &if open {
                    State::open()
                } else {
                    State::default()
                },
                &[],
            );
        }
        self.propagate();
        for group in self.graph.unentered(&self.visited).into_iter().rev() {
            for id in group {
                if !self.visited[id] {
                    self.send(id, &State::open(), &[]);
                }
            }
            self.propagate();
        }
    }

    fn propagate(&mut self) {
        while let Some((id, from)) = self.queue.pop_front() {
            self.db.unwind_if_revision_cancelled();
            let input = self.inputs[id].get_mut(&from).unwrap();
            input.queued = false;
            let state = input.state.as_ref().unwrap().clone();
            self.execute(id, state, from);
        }
    }

    fn execute(&mut self, root: usize, mut state: State, from: Vec<ScopeType>) {
        self.root = root;
        let mut scope = Context::default();
        scope.from = from
            .into_iter()
            .map(|ty| Slot {
                ty,
                origin: SlotOrigin::Inferred,
                source: None,
            })
            .collect();
        let mut stack = vec![Frame::new(root, &state, scope, Args::new(), None)];
        self.visited[root] = true;
        let mut active = BTreeSet::from([root]);
        let mut completed: BTreeMap<usize, Vec<Completed>> = BTreeMap::new();
        // Calls only push previous scopes. The deepest PREV read so far
        // bounds the incoming prefix needed by every completed call, even
        // when a selector was supplied by a parameter or a nested quote.
        let mut previous = 0;
        while let Some(frame) = stack.last_mut() {
            let body = self.graph.nodes[frame.id].body;
            let Some(step) = body.steps.get(frame.pc) else {
                let frame = stack.pop().unwrap();
                active.remove(&frame.id);
                if body.key.script() && frame.input.witness.is_some() {
                    self.calls.pop();
                }
                if matches!(body.key, Key::Trigger(_)) {
                    state = frame.input.state.clone();
                }
                frame
                    .uses
                    .replay(frame.input.witness, stack.last_mut(), &mut self.result);
                if stack.len() <= 1 {
                    completed.clear();
                } else if body.key.script() {
                    // Reuse equivalent calls in a wrapper tree. Retaining
                    // every preceding local map would cost quadratic space.
                    let cache = completed.entry(frame.id).or_default();
                    if cache
                        .first()
                        .is_some_and(|prior| prior.input.state != frame.input.state)
                    {
                        cache.clear();
                    }
                    cache.push(Completed {
                        input: frame.input,
                        state: state.clone(),
                        uses: frame.uses,
                    });
                }
                continue;
            };
            frame.pc += 1;
            previous = previous.max(step.op.previous_depth());
            let args = &frame.input.args;
            let site = step.site;
            match &step.op {
                Op::Cursor => state.candidates(&self.result.globals, &mut self.result.reachable),
                Op::Read { name, selector } => {
                    frame.read(&state, &mut self.result, site, name, *selector);
                }
                Op::Owner(pattern) => frame.owner(&state, self, pattern),
                Op::Select {
                    parameter,
                    at,
                    scope,
                } => {
                    previous = previous.max(frame.select(&state, self, parameter, *at, scope));
                }
                Op::Save {
                    name,
                    global,
                    scope,
                } => {
                    self.save(&mut state, frame, site, name, *global, scope);
                }
                Op::Fire(Fire {
                    key: Key::Initializer(id),
                    ..
                }) => {
                    // spawn_system can run the initializer's init_effect.
                    // Do not assume that it runs or that its saves return.
                    if let Some(id) = resolve(id, args) {
                        self.interrupt(&mut state, &Key::Initializer(id.to_string()));
                        if let Some(names) = self.graph.initializers.get(id.as_ref()) {
                            for name in names {
                                state.uncertain(name);
                            }
                        }
                    } else {
                        state.obscure();
                    }
                }
                Op::Fire(fire) => self.fire(fire, frame, &mut state, site),
                Op::Immediate => state.window.immediate = true,
                Op::Display => state.window.immediate = false,
                Op::GuardedClear { name, trigger } => {
                    if !state.preview
                        && !state.has_local(name)
                        && trigger
                            .as_ref()
                            .is_none_or(|id| self.graph.tests_presence(id, name))
                    {
                        state.clear_global(Some(name), &self.result.globals);
                    }
                }
                Op::External(_) => {}
                Op::Call(call) => {
                    let Some(next) = self.prepare_call(frame, &mut state, site, call, &active)
                    else {
                        continue;
                    };
                    let id = next.id;
                    if let Some(prior) = completed.get(&id).and_then(|prior| {
                        prior
                            .iter()
                            .find(|c| c.input.matches(&next.input, previous))
                    }) {
                        prior
                            .uses
                            .replay(next.input.witness, Some(frame), &mut self.result);
                        state = prior.state.clone();
                        continue;
                    }
                    self.visited[id] = true;
                    active.insert(id);
                    if let Some(site) = next.input.witness {
                        self.calls.push(site);
                    }
                    stack.push(next);
                }
                Op::Opaque => state.obscure(),
                Op::ClearGlobal(name) => {
                    if !state.preview
                        && let Some(site) = site
                        && let Some(id) = name.as_ref().and_then(|name| resolve(name, args))
                    {
                        self.result.clears.insert((site, id.into_owned()));
                    }
                    self.clear(&mut state, name.as_deref(), args);
                }
                Op::Absent { name: pattern, end } => {
                    if let Some(name) = resolve(pattern, args) {
                        if state.present(&name) {
                            frame.pc = *end;
                            if matches!(
                                body.steps.get(*end).map(|s| &s.op),
                                Some(Op::Alternative | Op::Join { .. })
                            ) && let Some(branch) = frame.branches.last_mut()
                            {
                                branch.impossible = true;
                            }
                        } else {
                            state.forget(&name);
                        }
                    }
                }
                Op::Guard {
                    name,
                    positive,
                    end,
                } => {
                    let on = frame.input.quotes.contains_key(name)
                        || args
                            .get(name)
                            .is_some_and(|s| !s.eq_ignore_ascii_case("no"));
                    if on != *positive {
                        frame.pc = *end;
                    }
                }
                Op::Restore => state = frame.branches.pop().unwrap().entry,
                Op::Insert(name, changes) => {
                    if let Some(&id) = frame.input.quotes.get(name) {
                        let mut next = Frame::new(
                            id,
                            &state,
                            frame.context(changes),
                            Args::new(),
                            frame.input.witness,
                        );
                        next.inherit(frame, changes);
                        self.visited[id] = true;
                        stack.push(next);
                    } else {
                        state.window.invalidate();
                    }
                }
                Op::Branch | Op::Loop | Op::Isolate(_) => {
                    frame.branches.push(Branch {
                        entry: state.clone(),
                        arm: matches!(step.op, Op::Branch).then(|| Arm::first(frame.id, frame.pc)),
                        impossible: false,
                        exit: None,
                        first: frame.pc,
                        iterations: Vec::new(),
                    });
                    match step.op {
                        Op::Isolate(Isolation::Queued) if !state.preview => state = State::open(),
                        Op::Isolate(Isolation::Preview) => state.preview = true,
                        _ => {}
                    }
                }
                Op::Alternative => {
                    let branch = frame.branches.last_mut().unwrap();
                    if !branch.impossible {
                        merge_into(&mut branch.exit, &state);
                    }
                    branch.impossible = false;
                    if let Some(arm) = &mut branch.arm {
                        arm.index += 1;
                    }
                    state = branch.entry.clone();
                }
                Op::Join { skipped } => {
                    let mut branch = frame.branches.pop().unwrap();
                    if branch.impossible {
                        state = branch.exit.take().unwrap_or_else(|| branch.entry.clone());
                    } else if let Some(exit) = branch.exit.take() {
                        state.merge(&exit);
                    }
                    if *skipped {
                        state.merge(&branch.entry);
                    }
                }
                Op::Repeat { count, conditional } => {
                    let branch = frame.branches.last_mut().unwrap();
                    if branch.repeat(&mut state, *count, *conditional) {
                        frame.pc = branch.first;
                    } else {
                        frame.branches.pop();
                    }
                }
            }
        }
    }
}

// A link can return an alias of a declared scope (galactic_object and
// system, for example). Both spellings denote one possible type.
fn canonical(tables: &ScopeTables, ty: &ScopeType) -> ScopeType {
    match ty {
        ScopeType::Types(set) => {
            ScopeType::Types(set.iter().map(|name| tables.display_name(name)).collect())
        }
        other => other.clone(),
    }
}

pub(in crate::registry::fields) fn solve<'a>(
    db: &'a dyn Database,
    project: Project,
    bodies: impl Iterator<Item = &'a Arc<Body>>,
    predefined: Option<&BTreeSet<String>>,
) -> Solution {
    // Only legacy libraries need the flat index. Complete inputs are
    // evaluated from the active declarations after resolving overrides.
    let mut base = Globals {
        declared: crate::registry::target_declarations::declarations(db, project)
            .names
            .clone(),
        ..Default::default()
    };
    base.untyped
        .extend(predefined.into_iter().flatten().cloned());
    for library in project
        .libraries(db)
        .filter(|lib| !lib.target_flow.complete)
    {
        for (name, saves) in &library.event_targets {
            base.untyped.insert(name.clone());
            for save in saves.iter().filter(|save| save.global) {
                base.add(
                    name,
                    &canonical(&project.rules(db).scopes, &save.scope),
                    project
                        .vanilla(db)
                        .as_ref()
                        .is_some_and(|v| std::ptr::eq(v.as_ref(), library)),
                );
            }
        }
    }
    let providers = project
        .vanilla(db)
        .iter()
        .map(|f| ("vanilla", f.as_ref()))
        .chain(
            project
                .dependencies(db)
                .iter()
                .map(|(name, f)| (name.as_str(), f.as_ref())),
        );
    let graph = Graph::new(db, bodies, providers);
    let count = graph.nodes.len();
    let mut solver = Solver {
        db,
        graph,
        event_names: crate::registry::event_names::names(db, project),
        tables: &project.rules(db).scopes,
        rules: project.rules(db),
        root: 0,
        calls: Vec::new(),
        scopes: BTreeMap::new(),
        inputs: (0..count).map(|_| BTreeMap::new()).collect(),
        visited: vec![false; count],
        queue: VecDeque::new(),
        warnings: Warnings::default(),
        observed_globals: Globals::default(),
        imported_globals: Globals::default(),
        unguarded: HashSet::new(),
        tracked: HashSet::new(),
        result: Solution::new(base.clone()),
    };
    // A save in a script can acquire a type from its calls. A selector
    // that copies such a global into another target needs the new type
    // before it can run. Each round resolves another name or adds a type.
    let mut losses = Vec::new();
    loop {
        solver.run();
        let mut globals = base.clone();
        for sources in [&solver.observed_globals, &solver.imported_globals] {
            for (name, scope) in &sources.types {
                globals.add(name, scope, sources.vanilla.contains(name));
            }
        }
        // New global names can briefly conflict with a local while a
        // chain of copies resolves. Only widen after the same non-monotone
        // transition repeats, which proves an actual cycle.
        let lost = solver.result.globals.types.iter().filter_map(|(name, prior)| {
            let ScopeType::Types(before) = prior else {return None};
            (!matches!(globals.types.get(name), Some(ScopeType::Types(after)) if before.is_subset(after))).then_some(name)
        }).collect::<Vec<_>>();
        if !lost.is_empty() {
            if losses.contains(&solver.result.globals) {
                for name in lost {
                    base.types.insert(name.clone(), ScopeType::Unknown);
                    globals.types.insert(name.clone(), ScopeType::Unknown);
                }
                losses.clear();
            } else {
                losses.push(solver.result.globals.clone());
            }
        }
        let before = solver.tracked.len();
        for name in &solver.unguarded {
            if !matches!(globals.types.get(name), Some(ScopeType::Types(ty)) if ty.len() == 1) {
                solver.tracked.insert(name.clone());
            }
        }
        if globals == *solver.result.globals && before == solver.tracked.len() {
            solver.result.local_globals = solver.observed_globals.types;
            solver.result.warnings = solver.warnings;
            return solver.result;
        }
        for inputs in &mut solver.inputs {
            inputs.clear();
        }
        solver.visited.fill(false);
        solver.warnings = Warnings::default();
        solver.observed_globals = Globals::default();
        solver.imported_globals = Globals::default();
        solver.result = Solution::new(globals);
    }
}
