//! Resolve names only after project and library edges have been collected.
//! Local script and event declarations shadow imports. On-action lists add
//! entries, so several declarations of the same hook can all be relevant.
use super::{
    super::components,
    flow::{Body, Key, Op, Operand, TargetFlowFacts},
    window::Writes,
};
use crate::{Facts, NamePart};
use indexmap::IndexMap;
use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    sync::Arc,
};

pub(super) struct Node<'a> {
    pub body: &'a Body,
    pub provider: Option<&'a str>,
}

#[derive(Default)]
pub(super) struct Graph<'a> {
    pub nodes: Vec<Node<'a>>,
    pub by_id: IndexMap<&'a Key, Vec<usize>>,
    pub roots: Vec<(usize, bool)>,
    pub relevant: Vec<bool>,
    pub writes: Vec<Writes>,
    pub initializers: BTreeMap<String, BTreeSet<String>>,
    pub quotes: BTreeMap<(usize, usize), BTreeMap<String, usize>>,
}

fn edge(op: &Op) -> Option<&Key> {
    match op {
        Op::Call(call) => Some(call.fire().map_or(&call.key, |fire| &fire.key)),
        Op::Fire(fire) => Some(&fire.key),
        _ => None,
    }
}

fn propagate(active: &mut [bool], edges: &[Vec<usize>]) {
    let mut stack: Vec<_> = (0..active.len()).filter(|&i| active[i]).collect();
    while let Some(i) = stack.pop() {
        for &next in &edges[i] {
            if !active[next] {
                active[next] = true;
                stack.push(next);
            }
        }
    }
}

impl<'a> Graph<'a> {
    pub fn new(
        db: &dyn salsa::Database,
        local: impl Iterator<Item = &'a Arc<Body>>,
        libraries: impl Iterator<Item = (&'a str, &'a Facts)>,
    ) -> Self {
        let mut graph = Self::default();
        let mut unknown = BTreeSet::new();
        let mut declared = HashSet::new();
        for body in local {
            declared.insert(&body.key);
            graph.add(body, None);
        }
        for (name, library) in libraries {
            if !library.target_flow.complete {
                for (kind, ids) in &library.ids {
                    for id in ids.keys() {
                        let key = Key::new(kind, id);
                        if key != Key::Callback {
                            unknown.insert(key);
                        }
                    }
                }
            }
            for body in &library.target_flow.bodies {
                if !matches!(body.key, Key::Action(_) | Key::Callback)
                    && declared.contains(&body.key)
                {
                    continue;
                }
                graph.add(body, Some(name));
            }
        }

        let mut owner = 0;
        while owner < graph.nodes.len() {
            let Node { body, provider } = graph.nodes[owner];
            for (pc, step) in body.steps.iter().enumerate() {
                if let Op::Call(call) = &step.op {
                    for (name, quote) in &call.quoted {
                        let i = graph.nodes.len();
                        graph.add(quote, provider);
                        graph
                            .quotes
                            .entry((owner, pc))
                            .or_default()
                            .insert(name.clone(), i);
                    }
                }
            }
            owner += 1;
        }

        // Lookup is frequent. Preserve name order for computed calls.
        graph.by_id.sort_unstable_keys();
        let mut incoming = HashSet::new();
        let len = graph.nodes.len();
        let mut callers = vec![Vec::new(); len];
        let mut callees = vec![Vec::new(); len];
        let mut relevant = vec![false; len];
        let mut local = vec![false; len];
        for (&(i, _), quotes) in &graph.quotes {
            for &quote in quotes.values() {
                callers[quote].push(i);
                callees[i].push(quote);
            }
        }
        for (i, node) in graph.nodes.iter().enumerate() {
            db.unwind_if_revision_cancelled();
            local[i] = node.provider.is_none();
            for step in &node.body.steps {
                // All global writers and their callers contribute, including
                // library roots which never call back into the project.
                if matches!(step.op, Op::Save { global: true, .. })
                    || matches!(&step.op,Op::Call(c) if matches!(c.operand, Some(Operand::Name(_))))
                {
                    local[i] = true;
                }
                if let Key::Initializer(id) = &node.body.key
                    && let Op::Save {
                        name,
                        global: false,
                        ..
                    } = &step.op
                {
                    graph
                        .initializers
                        .entry(id.clone())
                        .or_default()
                        .insert(name.clone());
                }
                if let Op::External(key) = &step.op {
                    unknown.insert(key.clone());
                }
                if matches!(
                    &step.op,
                    Op::Save { .. }
                        | Op::Cursor
                        | Op::Read { .. }
                        | Op::Select { .. }
                        | Op::Owner(_)
                        | Op::Insert(..)
                        | Op::Fire(..)
                        | Op::Opaque
                        | Op::ClearGlobal(_)
                ) {
                    relevant[i] = true;
                }
                if let Op::Call(call) = &step.op
                    && call.has_arguments
                    && node.provider.is_none()
                {
                    // The argument may itself be a constructed target name.
                    relevant[i] |= call.fire().is_some() || !node.body.key.script() || call.arguments.values().any(|v| {
                        v.parts.iter().any(|p| matches!(p, NamePart::Literal(text) if text.contains("event_target:")))
                    });
                }
                if let Some(key) = edge(&step.op) {
                    if let Key::Initializer(_) = key {
                        continue;
                    }
                    if let Key::Event(name) | Key::Action(name) = key
                        && (name.contains('$') || name.starts_with('@'))
                    {
                        for (&target, ids) in &graph.by_id {
                            if key.possible_target(target) {
                                incoming.insert(target);
                                for &id in ids {
                                    callers[id].push(i);
                                    callees[i].push(id);
                                }
                            }
                        }
                    }
                    incoming.insert(key);
                    if let Some(ids) = graph.by_id.get(key) {
                        for &id in ids {
                            callers[id].push(i);
                            callees[i].push(id);
                        }
                    } else if key.script() {
                        relevant[i] = true;
                    }
                }
            }
        }

        // A library root can matter only if its output reaches local code.
        // Skip chains of scripts with no operations on targets.
        propagate(&mut relevant, &callers);
        propagate(&mut local, &callers);
        propagate(&mut local, &callees);
        for i in 0..len {
            relevant[i] &= local[i];
        }
        for (i, node) in graph.nodes.iter().enumerate() {
            let key = &node.body.key;
            if key == &Key::Quote {
                continue;
            }
            let ambiguous =
                !matches!(key, Key::Action(_) | Key::Callback) && graph.by_id[key].len() > 1;
            // Computed calls can also supply a script. Process detached
            // scripts only after actual invocations have been discovered.
            if relevant[i]
                && (unknown.contains(key)
                    || ambiguous
                    || (!key.script() && !incoming.contains(key)))
            {
                graph.roots.push((
                    i,
                    !node.body.engine_hook || unknown.contains(key) || ambiguous,
                ));
            }
        }
        graph.relevant = relevant;
        graph.writes = Writes::collect(&graph);
        graph
    }

    pub fn tests_presence(&self, trigger: &str, name: &str) -> bool {
        let Some([id]) = self
            .by_id
            .get(&Key::Trigger(trigger.into()))
            .map(Vec::as_slice)
        else {
            return false;
        };
        self.nodes[*id].body.presence.as_deref() == Some(name)
    }

    // Process untouched callers before their callees. Without a visible
    // entrance, *any* member of a cycle can be its first invocation.
    pub fn unentered(&self, visited: &[bool]) -> Vec<Vec<usize>> {
        let pending =
            |i: usize| self.relevant[i] && !visited[i] && self.nodes[i].body.key != Key::Quote;
        let mut edges = BTreeMap::new();
        for i in (0..self.nodes.len()).filter(|&i| pending(i)) {
            let outgoing = self.nodes[i]
                .body
                .steps
                .iter()
                .filter_map(|step| edge(&step.op))
                .flat_map(|key| self.by_id.get(key))
                .flatten()
                .copied()
                .filter(|&j| pending(j))
                .collect();
            edges.insert(i, outgoing);
        }
        components(&edges)
    }

    fn add(&mut self, body: &'a Body, provider: Option<&'a str>) {
        let index = self.nodes.len();
        if !matches!(body.key, Key::Callback | Key::Quote) {
            self.by_id.entry(&body.key).or_default().push(index);
        }
        self.nodes.push(Node { body, provider });
    }
}

impl TargetFlowFacts {
    pub(in crate::registry::fields) fn export<'a>(
        bodies: impl Iterator<Item = &'a Arc<Body>>,
        signatures: &crate::ScriptSignatures,
    ) -> Self {
        // A consumer may replace a script and use its declared parameters
        // for different purposes. Keep identifier bindings for those inputs.
        let parameters = signatures
            .iter()
            .flat_map(|(kind, scripts)| {
                scripts.iter().map(move |(id, signature)| {
                    (
                        Key::new(kind, id),
                        signature.parameters.keys().cloned().collect(),
                    )
                })
            })
            .collect();
        Self {
            bodies: bodies
                .map(|body| Arc::new(body.export(&parameters)))
                .collect(),
            complete: true,
        }
    }
}
