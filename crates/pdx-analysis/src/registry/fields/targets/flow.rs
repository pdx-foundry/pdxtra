//! Sparse control flow for a single expanded definition. Source positions are
//! used only while arranging operations. A library keeps edges and bindings,
//! never source text, syntax trees or physical locations.
mod order;

use super::super::{plain, scripts};
use crate::{
    File, Item, NamePart, NamePattern, Origin,
    scope::{ArgumentScope, Context, ScopeBinding, ScopeSlot, ScriptInput, Slot, SlotOrigin},
};
use indexmap::IndexSet;
use pdxscript::script::syntax::{Entry, SyntaxNode};
#[cfg(feature = "vanilla-cache")]
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

#[cfg_attr(feature = "vanilla-cache", derive(Serialize, Deserialize))]
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(in crate::registry::fields) enum Key {
    Event(String),
    Action(String),
    Effect(String),
    Trigger(String),
    Initializer(String),
    Callback,
    Quote,
}

impl Key {
    pub(in crate::registry::fields) fn new(kind: &str, id: &str) -> Self {
        match kind {
            "event" => Self::Event(id.into()),
            "solar_system_initializer" => Self::Initializer(id.into()),
            "on_action" => Self::Action(id.into()),
            "scripted_effect" => Self::Effect(id.into()),
            "scripted_trigger" => Self::Trigger(id.into()),
            _ => Self::Callback,
        }
    }

    pub(super) fn possible_target(&self, candidate: &Self) -> bool {
        let (pattern, id) = match (self, candidate) {
            (Key::Event(pattern), Key::Event(id)) | (Key::Action(pattern), Key::Action(id)) => {
                (pattern, id)
            }
            _ => return false,
        };
        if pattern.starts_with('@') {
            return true;
        }
        let Some((prefix, _)) = pattern.split_once('$') else {
            return pattern == id;
        };
        id.starts_with(prefix) && id.ends_with(pattern.rsplit('$').next().unwrap())
    }

    pub(super) fn script(&self) -> bool {
        matches!(self, Self::Effect(_) | Self::Trigger(_))
    }
}

#[cfg_attr(feature = "vanilla-cache", derive(Serialize, Deserialize))]
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TargetFlowFacts {
    pub(super) bodies: Vec<Arc<Body>>,
    pub(super) complete: bool,
}

// Byte ranges move when a preceding name is edited. The solver only needs
// to distinguish sites, including separate expansions of the same source.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) struct Site {
    pub file: File,
    pub index: usize,
    // Scope inference uses the full selector. Navigation uses just its name.
    pub token: usize,
    // An exported flow keeps the fixed type but drops its local diagnostic site.
    from_cast: bool,
}

impl Site {
    pub(super) fn scope_argument(self, name: String) -> crate::Argument {
        if self.from_cast {
            crate::Argument::ScopeCast(name)
        } else {
            crate::Argument::ScopeType(name)
        }
    }
}

#[derive(Clone, Debug, Default, Eq)]
pub(in crate::registry::fields) struct Origins(pub(super) IndexSet<Origin>);

impl PartialEq for Origins {
    fn eq(&self, other: &Self) -> bool {
        // The index, not just membership, connects a site to its origin.
        self.0.as_slice() == other.0.as_slice()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(in crate::registry::fields) struct FileFlow {
    pub bodies: Vec<Arc<Body>>,
    pub origins: Arc<Origins>,
}

#[cfg_attr(feature = "vanilla-cache", derive(Serialize, Deserialize))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::registry::fields) struct Body {
    pub(super) key: Key,
    pub(super) engine_hook: bool,
    pub(super) presence: Option<String>,
    pub(super) steps: Vec<Step>,
}

#[cfg_attr(feature = "vanilla-cache", derive(Serialize, Deserialize))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Step {
    // Body::export clears this local site before it becomes a fact.
    #[cfg_attr(feature = "vanilla-cache", serde(skip))]
    pub site: Option<Site>,
    pub op: Op,
}

#[cfg_attr(feature = "vanilla-cache", derive(Serialize, Deserialize))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Invocation {
    pub key: Key,
    pub scope: ArgumentScope,
    pub arguments: BTreeMap<String, NamePattern>,
    pub has_arguments: bool,
    // The substituted effect command determines which operand is active.
    pub operand: Option<Operand>,
    pub quoted: BTreeMap<String, Arc<Body>>,
}

#[cfg_attr(feature = "vanilla-cache", derive(Serialize, Deserialize))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::registry::fields) enum Operand {
    Name(String),
    Fire(Fire),
}

impl Invocation {
    pub(super) fn fire(&self) -> Option<&Fire> {
        if let Some(Operand::Fire(fire)) = &self.operand {
            Some(fire)
        } else {
            None
        }
    }
}

#[cfg_attr(feature = "vanilla-cache", derive(Serialize, Deserialize))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Isolation {
    Preview,
    Queued,
    Abort,
}

#[cfg_attr(feature = "vanilla-cache", derive(Serialize, Deserialize))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Op {
    Read {
        name: String,
        selector: usize,
    },
    Save {
        name: String,
        global: bool,
        scope: ScopeBinding,
    },
    Select {
        parameter: String,
        at: usize,
        scope: ArgumentScope,
    },
    Owner(String),
    Call(Box<Invocation>),
    Fire(Fire),
    Immediate,
    Display,
    GuardedClear {
        name: String,
        trigger: Option<String>,
    },
    External(Key),
    Opaque,
    Isolate(Isolation),
    Guard {
        name: String,
        positive: bool,
        end: usize,
    },
    Absent {
        name: String,
        end: usize,
    },
    ClearGlobal(Option<String>),
    Restore,
    Insert(String, ArgumentScope),
    Branch,
    Alternative,
    Join {
        skipped: bool,
    },
    Loop,
    Repeat {
        count: Option<u32>,
        conditional: bool,
    },
    // Only added to a temporary program for a completion request.
    #[cfg_attr(feature = "vanilla-cache", serde(skip))]
    Cursor,
}

#[cfg_attr(feature = "vanilla-cache", derive(Serialize, Deserialize))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::registry::fields) struct Fire {
    pub key: Key,
    pub from: Vec<Slot>,
    pub delayed: bool,
    // A script can be called from either an event or another context.
    pub event_root: bool,
    // Only a local scripted hook call has a diagnostic site for THIS.
    #[cfg_attr(feature = "vanilla-cache", serde(skip))]
    pub(super) recipient: Option<Box<ScopeBinding>>,
}

impl Fire {
    pub(in crate::registry::fields) fn bind_recipient(&mut self, slot: &Slot) {
        self.recipient = Some(Box::new(binding(slot)));
    }

    pub(in crate::registry::fields) fn new(key: Key, from: &[Slot]) -> Self {
        Self {
            key,
            from: from.to_vec(),
            delayed: false,
            event_root: false,
            recipient: None,
        }
    }
}

impl Op {
    fn fire_mut(&mut self) -> Option<&mut Fire> {
        match self {
            Self::Fire(fire) => Some(fire),
            Self::Call(call) => match &mut call.operand {
                Some(Operand::Fire(fire)) => Some(fire),
                _ => None,
            },
            _ => None,
        }
    }

    // Adding local defaults and stripping them for export must cover
    // exactly the same names, including computed commands and fire sites.
    fn visit_names(&mut self, mut visit: impl FnMut(&mut String)) {
        if let Some(fire) = self.fire_mut() {
            if let Key::Event(name) | Key::Action(name) | Key::Initializer(name) = &mut fire.key {
                visit(name);
            }
            for slot in &mut fire.from {
                if let SlotOrigin::SavedInput(name) = &mut slot.origin {
                    visit(name);
                }
            }
        }
        match self {
            Op::Select {
                parameter: name, ..
            }
            | Op::Read { name, .. }
            | Op::Save { name, .. }
            | Op::Owner(name)
            | Op::Absent { name, .. }
            | Op::ClearGlobal(Some(name))
            | Op::External(
                Key::Event(name) | Key::Action(name) | Key::Effect(name) | Key::Trigger(name),
            ) => visit(name),
            _ => {}
        }
        if let Op::Call(call) = self {
            if let Key::Effect(name) | Key::Trigger(name) = &mut call.key {
                visit(name);
            }
            if let Some(Operand::Name(name)) = &mut call.operand {
                visit(name);
            }
        }
    }

    pub(super) fn previous_depth(&self) -> usize {
        let depth = |binding: &ScopeBinding| match binding {
            ScopeBinding::Caller(ScopeSlot::Prev(i)) => *i,
            _ => 0,
        };
        let context =
            |scope: &ArgumentScope| scope.slots.values().map(depth).max().unwrap_or_default();
        let fire_depth = |fire: &Fire| {
            fire.from
                .iter()
                .filter_map(|slot| match slot.origin {
                    SlotOrigin::Open(ScriptInput::Slot(ScopeSlot::Prev(i))) => Some(i),
                    _ => None,
                })
                .max()
                .unwrap_or_default()
                .max(fire.recipient.as_deref().map_or(0, depth))
        };
        match self {
            Self::Call(call) => context(&call.scope).max(call.fire().map_or(0, fire_depth)),
            Self::Select { scope, .. } | Self::Insert(_, scope) => context(scope),
            Self::Save { scope, .. } => depth(scope),
            Self::Fire(fire) => fire_depth(fire),
            _ => 0,
        }
    }
}

fn binding(slot: &Slot) -> ScopeBinding {
    match slot.origin {
        SlotOrigin::Incoming(i) => ScopeBinding::Caller(ScopeSlot::From(i + 1)),
        SlotOrigin::Open(ScriptInput::Slot(key)) => ScopeBinding::Caller(key),
        SlotOrigin::EventTarget(at) | SlotOrigin::Open(ScriptInput::Parameter(at)) => {
            ScopeBinding::Selector(at)
        }
        _ => ScopeBinding::Fixed(slot.ty.clone()),
    }
}

fn context(scope: &Context) -> ArgumentScope {
    let mut changes = scope.argument_scope();
    for (&key, value) in &mut changes.slots {
        *value = binding(&scope.slot(key));
    }
    changes
}

pub(in crate::registry::fields) struct Collector {
    file: File,
    pub(in crate::registry::fields) marks: Vec<Mark>,
    pub(in crate::registry::fields) engine_hook: bool,
}

pub(in crate::registry::fields) struct Mark {
    at: usize,
    site: Option<Origin>,
    token: Option<Origin>,
    from_cast: bool,
    op: Op,
}

impl Collector {
    pub(in crate::registry::fields) fn new(file: File) -> Self {
        Self {
            file,
            marks: Vec::new(),
            engine_hook: false,
        }
    }

    fn record(&mut self, at: usize, site: Option<Origin>, op: Op) {
        self.marks.push(Mark {
            at,
            site,
            token: None,
            op,
            from_cast: false,
        });
    }

    pub(in crate::registry::fields) fn fire(
        &mut self,
        node: &SyntaxNode,
        fire: Fire,
        site: Option<Origin>,
    ) {
        self.record(node.text_range().start().into(), site, Op::Fire(fire));
    }

    pub(in crate::registry::fields) fn external(&mut self, node: &SyntaxNode, key: Key) {
        self.record(node.text_range().start().into(), None, Op::External(key));
    }

    pub(in crate::registry::fields) fn clear(
        &mut self,
        at: usize,
        target: Option<(String, Origin)>,
    ) {
        let (name, site) = target.unzip();
        self.record(at, site, Op::ClearGlobal(name));
    }

    pub(in crate::registry::fields) fn opaque(&mut self, at: usize) {
        self.record(at, None, Op::Opaque);
    }

    pub(in crate::registry::fields) fn cursor(&mut self, at: usize) {
        self.record(at, None, Op::Cursor);
    }

    pub(in crate::registry::fields) fn read(
        &mut self,
        at: usize,
        site: Origin,
        token: Origin,
        name: &str,
    ) {
        self.marks.push(Mark {
            at,
            site: Some(site),
            token: Some(token),
            from_cast: false,
            op: Op::Read {
                name: name.into(),
                selector: at,
            },
        });
    }

    pub(in crate::registry::fields) fn save(
        &mut self,
        at: usize,
        site: Origin,
        token: Origin,
        name: &str,
        global: bool,
        slot: &Slot,
    ) {
        self.marks.push(Mark {
            at,
            site: Some(site),
            token: Some(token),
            from_cast: matches!(slot.origin, SlotOrigin::Cast),
            op: Op::Save {
                name: name.into(),
                global,
                scope: binding(slot),
            },
        });
    }

    pub(in crate::registry::fields) fn select(
        &mut self,
        at: usize,
        parameter: &str,
        scope: &Context,
    ) {
        self.record(
            at,
            None,
            Op::Select {
                parameter: parameter.into(),
                at,
                scope: context(scope),
            },
        );
    }

    pub(in crate::registry::fields) fn owner(&mut self, at: usize, name: &str) {
        self.record(at, None, Op::Owner(name.into()));
    }

    pub(in crate::registry::fields) fn insert(&mut self, at: usize, name: &str, scope: &Context) {
        self.record(at, None, Op::Insert(name.into(), context(scope)));
    }

    pub(in crate::registry::fields) fn call(
        &mut self,
        at: usize,
        site: Origin,
        key: Key,
        scope: &Context,
        entry: &Entry,
        operand: Option<Operand>,
    ) {
        self.record(
            at,
            Some(site),
            Op::Call(Box::new(Invocation {
                operand,
                key,
                scope: context(scope),
                arguments: scripts::target_arguments(entry),
                has_arguments: entry.value().and_then(plain::block).is_some(),
                quoted: BTreeMap::new(),
            })),
        );
    }

    pub(in crate::registry::fields) fn finish(
        &mut self,
        key: Key,
        item: &Item,
        origins: &mut Arc<Origins>,
    ) -> Option<Body> {
        if self.marks.is_empty() && matches!(key, Key::Callback) {
            return None;
        }
        let mut points: BTreeMap<usize, Vec<Step>> = BTreeMap::new();
        for Mark {
            at,
            site,
            token,
            op,
            from_cast,
        } in self.marks.drain(..)
        {
            let site = site.map(|origin| {
                let locations = &mut Arc::make_mut(origins).0;
                let index = locations.insert_full(origin).0;
                let token = token.map_or(index, |name| locations.insert_full(name).0);
                Site {
                    file: self.file,
                    index,
                    token,
                    from_cast,
                }
            });
            points.entry(at).or_default().push(Step { site, op });
        }
        // An id in a fire is also a typed field. Only other references are
        // additional entrances with unknown input.
        for steps in points.values_mut() {
            if steps.iter().any(|s| matches!(s.op, Op::Fire(..))) {
                steps.retain(|s| !matches!(s.op, Op::External(_)));
            }
        }
        let mut steps = Vec::new();
        if !points.is_empty() {
            order::order(&key, item.syntax(), &points, &mut steps);
        }
        let presence = matches!(key, Key::Trigger(_))
            .then(|| order::presence(item.syntax()))
            .flatten();
        let mut body = Body {
            presence,
            key,
            engine_hook: self.engine_hook,
            steps,
        };
        body.number_selectors();
        Some(body)
    }
}

fn strip_defaults(name: &mut String) {
    if name.contains('|') {
        *name = name
            .split('$')
            .enumerate()
            .map(|(i, part)| {
                if i % 2 == 1 {
                    part.split('|').next().unwrap()
                } else {
                    part
                }
            })
            .collect::<Vec<_>>()
            .join("$");
    }
}

impl Body {
    pub(in crate::registry::fields) fn needs_resolved_inputs(&self) -> bool {
        self.steps.iter().any(|step| {
            matches!(step.op, Op::Read { .. })
                || (step.site.is_some() && matches!(step.op, Op::Fire(_)))
                || matches!(&step.op, Op::Call(call) if call.fire().is_some_and(|f| f.recipient.is_some()))
        })
    }

    pub(in crate::registry::fields) fn attach_quotes(
        flow: &mut FileFlow,
        quotes: &mut Vec<(Origin, String, Self)>,
    ) {
        // The quote walker visits outer calls before the calls in their
        // arguments. Attach from the leaves back towards the caller.
        let mut by_site = std::collections::HashMap::new();
        let origin = |site: Site| &flow.origins.0[site.index];
        let attach =
            |body: &mut Self,
             map: &mut std::collections::HashMap<Origin, BTreeMap<String, Arc<Self>>>| {
                for step in &mut body.steps {
                    if let Op::Call(call) = &mut step.op
                        && let Some(quoted) = step.site.and_then(|s| map.remove(origin(s)))
                    {
                        call.quoted = quoted;
                    }
                }
            };
        while let Some((site, param, mut body)) = quotes.pop() {
            attach(&mut body, &mut by_site);
            by_site
                .entry(site)
                .or_default()
                .insert(param, Arc::new(body));
        }
        if !by_site.is_empty() {
            for body in &mut flow.bodies {
                if body.steps.iter().any(|s| {
                    s.site
                        .is_some_and(|site| by_site.contains_key(origin(site)))
                }) {
                    attach(Arc::make_mut(body), &mut by_site);
                }
            }
        }
    }

    // Byte offsets distinguish selectors during collection. Local indices
    // preserve the bindings when text shifts, both here and in library facts.
    fn number_selectors(&mut self) {
        let mut indices = BTreeMap::new();
        let mut number = |at: &mut usize| {
            let next = indices.len();
            *at = *indices.entry(*at).or_insert(next);
        };
        for step in &mut self.steps {
            if let Some(fire) = step.op.fire_mut() {
                if let Some(ScopeBinding::Selector(at)) = fire.recipient.as_deref_mut() {
                    number(at);
                }
                for slot in &mut fire.from {
                    if let SlotOrigin::EventTarget(at)
                    | SlotOrigin::Open(ScriptInput::Parameter(at)) = &mut slot.origin
                    {
                        number(at);
                    }
                }
            }
            let context = match &mut step.op {
                Op::Read { selector, .. } => {
                    number(selector);
                    continue;
                }
                Op::Select { at, scope, .. } => {
                    number(at);
                    scope
                }
                Op::Save {
                    scope: ScopeBinding::Selector(at),
                    ..
                } => {
                    number(at);
                    continue;
                }
                Op::Call(call) => &mut call.scope,
                Op::Insert(_, context) => context,
                _ => continue,
            };
            for binding in context.slots.values_mut() {
                if let ScopeBinding::Selector(at) = binding {
                    number(at);
                }
            }
        }
    }

    pub(in crate::registry::fields) fn apply_defaults(&mut self, script: &scripts::Collector) {
        for step in &mut self.steps {
            step.op.visit_names(|text| {
                if !text.contains('$') {
                    return;
                }
                let edits: Vec<_> = crate::script_substitutions(text)
                    .filter_map(|(span, name, fallback)| {
                        if fallback.is_some() {
                            return None;
                        }
                        Some((span.end - 1, script.default_for(name)?))
                    })
                    .collect();
                for (at, default) in edits.into_iter().rev() {
                    text.insert_str(at, default);
                    text.insert(at, '|');
                }
            });
            if let Op::Call(call) = &mut step.op {
                for pattern in call.arguments.values_mut() {
                    script.apply_defaults(pattern);
                }
            }
        }
    }

    pub(super) fn export(&self, parameters: &BTreeMap<Key, BTreeSet<String>>) -> Self {
        let mut body = self.clone();
        for step in &mut body.steps {
            step.site = None;
            if let Some(fire) = step.op.fire_mut() {
                fire.recipient = None;
                for slot in &mut fire.from {
                    slot.source = None;
                }
            }
            step.op.visit_names(strip_defaults);
            if let Op::Call(call) = &mut step.op {
                for body in call.quoted.values_mut() {
                    *body = Arc::new(body.export(parameters));
                }
                call.arguments.retain(|param, value| {
                    // Unresolved calls may bind to a consumer's script. Preserve
                    // their sanitized name patterns, never executable operands.
                    if parameters
                        .get(&call.key)
                        .is_some_and(|used| !used.contains(param))
                    {
                        return false;
                    }
                    for part in &mut value.parts {
                        if let NamePart::Parameter { fallback, .. } = part {
                            *fallback = None;
                        }
                    }
                    true
                });
            }
        }
        body
    }
}
