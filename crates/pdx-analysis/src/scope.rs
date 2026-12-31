//! Scope syntax, link typing and block contexts.
use pdx_rules::{Link, Rule, RuleOption, RuleSource, RuleValue, ScopeOverride, ScopeTables};
#[cfg(feature = "vanilla-cache")]
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

pub use pdx_rules::ScopeSlot;

/// The source of a slot where a script substitutes a scope expression.
#[cfg_attr(feature = "vanilla-cache", derive(Serialize, Deserialize))]
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ScopeBinding {
    /// Read the named input of the call.
    Caller(ScopeSlot),
    /// The body supplies this type independently of the call.
    Fixed(ScopeType),
    /// Result of an earlier parameter selector in a name template.
    Selector(usize),
}

/// Scope changes between a call and a parameter use. A native argument such
/// as PREV is evaluated where the script substitutes it. No source text,
/// rule locations or parameter defaults are part of this information.
///
/// For example, after one push, bind `Prev(1)` to `Caller(This)`. A caller
/// binding always reads the original context, before any pushes or overrides.
#[cfg_attr(feature = "vanilla-cache", derive(Serialize, Deserialize))]
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct ArgumentScope {
    /// Number of new entries on the PREV stack.
    pub pushes: usize,
    /// Slot overrides after pushing. Other slots keep their incoming types.
    pub slots: std::collections::BTreeMap<ScopeSlot, ScopeBinding>,
}

#[cfg_attr(feature = "vanilla-cache", derive(Serialize, Deserialize))]
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Default)]
pub enum ScopeType {
    Types(BTreeSet<String>),
    Any,
    #[default]
    Unknown,
}

impl ScopeType {
    pub fn single(name: &str) -> Self {
        Self::Types(BTreeSet::from([name.to_owned()]))
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct InvalidInput {
    pub link: String,
    pub input: ScopeType,
}

#[derive(Debug)]
pub enum Step<'a> {
    This,
    Root,
    Prev(usize),
    From(usize),
    EventTarget(String),
    Link(&'a str, &'a Link, std::ops::Range<usize>),
}

pub(crate) fn target_name(step: &str) -> Option<&str> {
    let (prefix, tail) = step.split_once(':')?;
    let name = tail.split('@').next()?.trim_end_matches('?');
    (prefix.eq_ignore_ascii_case("event_target") && !name.is_empty()).then_some(name)
}

/// A single parameter can select a scope, including a default or optional link.
pub(crate) fn parameter_name(text: &str) -> Option<&str> {
    let text = text.strip_suffix('?').unwrap_or(text);
    let (span, name, _) = crate::script_substitutions(text).next()?;
    (span == (0..text.len())).then_some(name)
}

/// Resolve a scope name or alias to the canonical type in the selected rules.
pub fn declared_type(tables: &ScopeTables, name: &str) -> Option<String> {
    let ty = tables.display_name(name);
    tables
        .scopes
        .iter()
        .any(|s| s.name.eq_ignore_ascii_case(&ty))
        .then_some(ty)
}

/// Apply a project correction to every matching declaration. Return None for
/// an unknown path and Some(false) when the selected types already match.
pub fn override_rule(
    rules: &mut pdx_rules::Rules,
    path: &str,
    correction: ScopeOverride,
) -> Option<bool> {
    let mut parts = path.split('.');
    let name = parts.next()?;
    let kind = rules.kinds.get(name);
    let mut matches = Vec::new();
    for rule in rules.bodies.get_mut(name)? {
        // A slot inherited from the type can differ for a subtype. Check
        // the default and each subtype before recommending removal.
        let mut contexts = vec![Context::default()];
        if let Some(kind) = kind {
            contexts[0].apply_body(&rules.scopes, kind, &BTreeSet::new(), rule);
            for subtype in kind.subtypes.keys() {
                let mut context = Context::default();
                context.apply_body(
                    &rules.scopes,
                    kind,
                    &BTreeSet::from([subtype.clone()]),
                    rule,
                );
                contexts.push(context);
            }
        } else {
            contexts[0].apply(&rules.scopes, &rule.options, (&*rule).into(), true);
            contexts[0].apply_override(&rules.scopes, rule);
        }
        matches.push((rule, contexts));
    }

    for field in parts {
        let mut children = Vec::new();
        for (rule, contexts) in matches {
            let mut fields = Vec::new();
            literal_fields(rule, field, &mut fields);
            for child in fields {
                let mut nested = contexts.clone();
                // Scalar values are checked in the enclosing context. Only
                // entering a block applies the field and alias scope options.
                let body =
                    crate::registry::fields::resolve_with(&rules.single_aliases, child, |_| {});
                if matches!(body.value, RuleValue::Block(_)) {
                    for context in &mut nested {
                        context.apply_field(&rules.scopes, &rules.single_aliases, child);
                    }
                }
                children.push((child, nested));
            }
        }
        if children.is_empty() {
            return None;
        }
        matches = children;
    }

    let correction = std::sync::Arc::new(correction);
    let mut changed = false;
    for (rule, contexts) in matches {
        if contexts
            .iter()
            .any(|context| !context.supplies(&rules.scopes, &correction))
        {
            rule.scope_override = Some(correction.clone());
            changed = true;
        }
    }
    Some(changed)
}

// Like Item::applicable_rules, subtype blocks do not add a path component.
// The correction applies to all variants, regardless of the current files.
fn literal_fields<'a>(rule: &'a mut Rule, field: &str, matches: &mut Vec<&'a mut Rule>) {
    let RuleValue::Block(children) = &mut rule.value else {
        return;
    };
    for child in children {
        if matches!(child.key, Some(pdx_rules::Expression::Subtype(_))) {
            literal_fields(child, field, matches);
        } else if child.literal_key() == Some(field) {
            matches.push(child);
        }
    }
}

// Keep the written ranges even when evaluation folds PREV.PREV into one step.
pub(crate) fn segments(text: &str) -> impl Iterator<Item = (&str, std::ops::Range<usize>)> {
    let original_len = text.len();
    let text = match text.split_once(':') {
        Some((prefix, rest)) if prefix.eq_ignore_ascii_case("hidden") => rest,
        _ => text,
    };
    let mut offset = original_len - text.len();
    let text = text.strip_suffix('?').unwrap_or(text);
    text.split('.').map(move |spelling| {
        let range = offset..offset + spelling.len();
        offset = range.end + 1;
        (spelling, range)
    })
}

pub fn parse<'a>(tables: &'a ScopeTables, text: &str) -> Option<Vec<Step<'a>>> {
    let mut steps = Vec::new();
    let folded = text.to_ascii_lowercase();
    for (spelling, range) in segments(text) {
        let part = &folded[range.clone()];
        let step = match ScopeSlot::from_name(part) {
            Some(ScopeSlot::This) => Step::This,
            Some(ScopeSlot::Root) => Step::Root,
            Some(ScopeSlot::Prev(n)) => Step::Prev(n),
            Some(ScopeSlot::From(n)) => Step::From(n),
            None if part.is_empty() => return None,
            // The shared plugin core supplies this prefix separately from the game.
            _ => {
                if let Some(name) = target_name(spelling) {
                    steps.push(Step::EventTarget(name.into()));
                    // The rest of event_target:name@root.owner qualifies the
                    // saved name. It does not navigate from the saved object.
                    if spelling.contains('@') {
                        break;
                    }
                    continue;
                }
                let key = tables.prefixed_link(part).unwrap_or(part);
                let (name, link) = tables.links.get_key_value(key)?;
                Step::Link(name, link, range)
            }
        };
        match (steps.last_mut(), step) {
            (Some(Step::From(depth)), Step::From(n)) | (Some(Step::Prev(depth)), Step::Prev(n)) => {
                *depth += n
            }
            (_, step) => steps.push(step),
        }
    }
    Some(steps)
}

/// The caller supplies the start type for the leading selector. A later
/// selector that needs the scope stack cannot be typed without context.
pub fn resolve(
    tables: &ScopeTables,
    steps: &[Step<'_>],
    start: ScopeType,
) -> Result<ScopeType, InvalidInput> {
    let context = Context {
        this: Slot {
            ty: start,
            ..Default::default()
        },
        ..Default::default()
    };
    let tail = match steps {
        [Step::Root | Step::From(_) | Step::Prev(_), rest @ ..] => rest,
        _ => steps,
    };
    let (slot, errors) = context.evaluate(tables, tail);
    match errors.into_iter().next() {
        Some((link, _, found, _)) => Err(InvalidInput {
            link: link.into(),
            input: found.ty,
        }),
        None => Ok(slot.ty),
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Context {
    pub this: Slot,
    pub root: Slot,
    pub from: Vec<Slot>,
    prev: Vec<Slot>,
    // In an open context, PREV beyond the local pushes still names a caller slot.
    script_pushes: Option<usize>,
}

#[cfg_attr(feature = "vanilla-cache", derive(Serialize, Deserialize))]
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Slot {
    pub ty: ScopeType,
    // Body::export clears rule locations from the slots in exported event fires.
    #[cfg_attr(feature = "vanilla-cache", serde(skip))]
    pub source: Option<RuleSource>,
    pub origin: SlotOrigin,
}

/// Scope variables in an open script body. A parameter use is local to
/// the definition and never becomes a caller slot in the exported signature.
#[cfg_attr(feature = "vanilla-cache", derive(Serialize, Deserialize))]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum ScriptInput {
    Slot(ScopeSlot),
    Parameter(usize),
}

#[cfg_attr(feature = "vanilla-cache", derive(Serialize, Deserialize))]
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum SlotOrigin {
    #[default]
    Rule,
    /// Incoming event slot, zero-based, while collecting calls.
    Incoming(usize),
    /// The first link on a symbolic slot must accept an incoming type.
    Linked(usize, String),
    /// A script input that the caller will supply.
    Open(ScriptInput),
    /// A target whose saved type is available after script inference.
    EventTarget(usize),
    /// An explicit FROM override reads a saved name at the fire site.
    SavedInput(String),
    /// Every possible caller must satisfy the command or link.
    Inferred,
    /// The author supplied THIS for one block, independently of its input.
    Cast,
}

impl SlotOrigin {
    pub(crate) fn scope_argument(&self, name: String) -> crate::Argument {
        match self {
            Self::Cast => crate::Argument::ScopeCast(name),
            _ => crate::Argument::ScopeType(name),
        }
    }
}

impl Slot {
    fn open(slot: ScopeSlot) -> Self {
        Self {
            origin: SlotOrigin::Open(ScriptInput::Slot(slot)),
            ..Self::default()
        }
    }

    fn inherited(slot: ScopeSlot, script_pushes: Option<usize>) -> Self {
        match (script_pushes, slot) {
            (Some(pushes), ScopeSlot::Prev(n)) if n > pushes => {
                Self::open(ScopeSlot::Prev(n - pushes))
            }
            (Some(_), ScopeSlot::From(_)) => Self::open(slot),
            _ => Self::default(),
        }
    }

    fn named(tables: &ScopeTables, name: &str, source: RuleSource) -> Self {
        let ty = match name {
            "any" | "all" => ScopeType::Any,
            "unknown" => ScopeType::Unknown,
            _ => match name
                .strip_prefix("scope_group[")
                .and_then(|s| s.strip_suffix(']'))
            {
                Some(group) => tables
                    .groups
                    .get(group)
                    .map(|members| ScopeType::Types(members.iter().cloned().collect()))
                    .unwrap_or_default(),
                None => ScopeType::single(name),
            },
        };
        Self {
            ty,
            source: Some(source),
            origin: SlotOrigin::Rule,
        }
    }

    pub fn rejected<'a>(
        &self,
        tables: &ScopeTables,
        expected: impl IntoIterator<Item = &'a String> + Copy,
    ) -> Option<Self> {
        let ScopeType::Types(types) = &self.ty else {
            return None;
        };
        expected.into_iter().next()?;
        // A rule group matches on overlap. Each inferred caller must be valid.
        let mut rejected = BTreeSet::new();
        for actual in types {
            if expected
                .into_iter()
                .any(|required| tables.accepts(required, actual))
            {
                if !matches!(self.origin, SlotOrigin::Inferred | SlotOrigin::Open(_)) {
                    return None;
                }
            } else {
                rejected.insert(actual.clone());
            }
        }
        (!rejected.is_empty()).then(|| Self {
            ty: ScopeType::Types(rejected),
            ..self.clone()
        })
    }
}

type LinkError<'a> = (&'a str, &'a Link, Slot, std::ops::Range<usize>);

impl Context {
    pub fn open() -> Self {
        Self {
            this: Slot::open(ScopeSlot::This),
            root: Slot::open(ScopeSlot::Root),
            script_pushes: Some(0),
            ..Self::default()
        }
    }

    pub(crate) fn declare(&mut self, slot: ScopeSlot, ty: ScopeType) {
        let value = Slot {
            ty,
            ..Slot::open(slot)
        };
        match slot {
            ScopeSlot::This => self.this = value,
            ScopeSlot::Root => self.root = value,
            ScopeSlot::From(n) => {
                replace(&mut self.from, n, value, |i| Slot::open(ScopeSlot::From(i)))
            }
            ScopeSlot::Prev(n) => {
                replace(&mut self.prev, n, value, |i| Slot::open(ScopeSlot::Prev(i)))
            }
        }
    }

    pub fn slot(&self, slot: ScopeSlot) -> Slot {
        self.slot_ref(slot)
            .cloned()
            .unwrap_or_else(|| Slot::inherited(slot, self.script_pushes))
    }

    pub fn slot_ref(&self, slot: ScopeSlot) -> Option<&Slot> {
        let (chain, depth) = match slot {
            ScopeSlot::This => return Some(&self.this),
            ScopeSlot::Root => return Some(&self.root),
            ScopeSlot::From(n) => (&self.from, n),
            ScopeSlot::Prev(n) => (&self.prev, n),
        };
        chain.get(depth.checked_sub(1)?)
    }

    pub fn push(&mut self, slot: Slot) {
        self.prev.insert(0, std::mem::replace(&mut self.this, slot));
        if let Some(pushes) = &mut self.script_pushes {
            *pushes += 1;
        }
    }

    // A subsequent link reads one slot. Match PREV by distance from the
    // insertion, even when different paths pushed different numbers of
    // slots. The link must accept every known type for that position.
    pub(crate) fn include_alternative(&mut self, other: Self) {
        fn include(slot: &mut Slot, other: Slot) {
            if *slot == other {
                return;
            }
            let ScopeType::Types(types) = &other.ty else {
                return;
            };
            if let ScopeType::Types(known) = &mut slot.ty {
                known.extend(types.iter().cloned());
                slot.origin = SlotOrigin::Inferred;
                slot.source = None;
            } else {
                *slot = other;
            }
        }
        if self.script_pushes != other.script_pushes {
            self.script_pushes = None;
        }
        include(&mut self.this, other.this);
        include(&mut self.root, other.root);
        for (slots, alternatives) in [(&mut self.from, other.from), (&mut self.prev, other.prev)] {
            for (i, slot) in alternatives.into_iter().enumerate() {
                if let Some(prior) = slots.get_mut(i) {
                    include(prior, slot);
                } else {
                    slots.push(slot);
                }
            }
        }
    }

    pub fn argument_scope(&self) -> ArgumentScope {
        let mut slots = std::collections::BTreeMap::new();
        let mut record = |key, slot: &Slot| {
            let binding = match slot.origin {
                SlotOrigin::Open(ScriptInput::Slot(input)) => {
                    if key == input && !matches!(key, ScopeSlot::Prev(_)) {
                        return;
                    }
                    ScopeBinding::Caller(input)
                }
                _ => ScopeBinding::Fixed(slot.ty.clone()),
            };
            slots.insert(key, binding);
        };
        record(ScopeSlot::This, &self.this);
        record(ScopeSlot::Root, &self.root);
        for (i, slot) in self.from.iter().enumerate() {
            record(ScopeSlot::From(i + 1), slot);
        }
        for (i, slot) in self.prev.iter().enumerate() {
            record(ScopeSlot::Prev(i + 1), slot);
        }
        ArgumentScope {
            pushes: self.script_pushes.unwrap_or_default(),
            slots,
        }
    }

    /// Compare the inputs a completed call inspected. Deeper PREV slots
    /// cannot affect that invocation unless some operation reads them.
    pub(crate) fn same_inputs(&self, other: &Self, previous: usize) -> bool {
        self.this == other.this
            && self.root == other.root
            && self.from == other.from
            && self.script_pushes == other.script_pushes
            && self
                .prev
                .iter()
                .take(previous)
                .eq(other.prev.iter().take(previous))
    }

    pub fn at_use(&self, changes: &ArgumentScope) -> Self {
        self.at_use_with(changes, &[])
    }

    pub(crate) fn at_use_with(&self, changes: &ArgumentScope, selectors: &[Slot]) -> Self {
        let mut context = self.clone();
        context
            .prev
            .splice(..0, std::iter::repeat_n(Slot::default(), changes.pushes));
        if let Some(n) = &mut context.script_pushes {
            *n += changes.pushes;
        }
        for (&slot, binding) in &changes.slots {
            let value = match binding {
                ScopeBinding::Caller(name) => self.slot(*name),
                ScopeBinding::Selector(index) => selectors.get(*index).cloned().unwrap_or_default(),
                ScopeBinding::Fixed(ty) => Slot {
                    ty: ty.clone(),
                    ..Slot::default()
                },
            };
            context.assign(slot, value);
        }
        context
    }

    fn assign(&mut self, slot: ScopeSlot, value: Slot) {
        match slot {
            ScopeSlot::This => self.this = value,
            ScopeSlot::Root => self.root = value,
            ScopeSlot::From(0) | ScopeSlot::Prev(0) => (),
            ScopeSlot::From(n) => replace(&mut self.from, n, value, |i| {
                Slot::inherited(ScopeSlot::From(i), self.script_pushes)
            }),
            ScopeSlot::Prev(n) => replace(&mut self.prev, n, value, |i| {
                Slot::inherited(ScopeSlot::Prev(i), self.script_pushes)
            }),
        }
    }

    pub(crate) fn apply_body(
        &mut self,
        tables: &ScopeTables,
        kind: &pdx_rules::RegistryKind,
        subtypes: &BTreeSet<String>,
        body: &pdx_rules::Rule,
    ) {
        if let Some(source) = &kind.source {
            self.apply(tables, &kind.scope_options, source.clone(), true);
        }
        for name in subtypes {
            if let Some(subtype) = kind.subtypes.get(name) {
                let rule = &subtype.selector;
                self.apply(tables, &rule.options, rule.into(), true);
            }
        }
        self.apply(tables, &body.options, body.into(), true);
        self.apply_override(tables, body);
    }

    pub(crate) fn apply_field<'a>(
        &mut self,
        tables: &ScopeTables,
        aliases: &'a std::collections::BTreeMap<String, Rule>,
        rule: &'a Rule,
    ) -> (&'a Rule, bool) {
        let mut pushed = false;
        let body = crate::registry::fields::resolve_with(aliases, rule, |layer| {
            pushed |= self.apply(tables, &layer.options, layer.into(), false);
        });
        self.apply_override(tables, rule);
        (body, pushed)
    }

    fn supplies(&self, tables: &ScopeTables, correction: &ScopeOverride) -> bool {
        correction.slots.iter().all(|(slot, ty)| {
            let ScopeType::Types(types) = self.slot(*slot).ty else {
                return false;
            };
            types.len() == 1 && types.iter().all(|t| tables.display_name(t) == *ty)
        })
    }

    pub(crate) fn apply_override(&mut self, tables: &ScopeTables, rule: &Rule) {
        if let Some(correction) = &rule.scope_override {
            for (slot, name) in &correction.slots {
                self.assign(*slot, Slot::named(tables, name, correction.source.clone()));
            }
        }
    }

    // Report actual pushes. A PREV override can grow the stack without
    // changing THIS, and repeated links can push identical slots.
    pub fn apply(
        &mut self,
        tables: &ScopeTables,
        options: &[RuleOption],
        source: RuleSource,
        initial: bool,
    ) -> bool {
        let mut pushed = false;
        for option in options {
            match option {
                RuleOption::PushScope(name) => {
                    let slot = Slot::named(tables, name, source.clone());
                    if initial {
                        self.root = slot.clone();
                        self.this = slot;
                    } else {
                        self.push(slot);
                        pushed = true;
                    }
                }
                RuleOption::ReplaceScopes(pairs) | RuleOption::ReplaceScope(pairs) => {
                    let inherit_root = initial
                        && self.root.source.is_none()
                        && !pairs
                            .iter()
                            .any(|(key, _)| key.eq_ignore_ascii_case("root"));
                    for (key, name) in pairs {
                        let slot = match name.as_str() {
                            "root" => self.root.clone(),
                            "this" => self.this.clone(),
                            _ => Slot::named(tables, name, source.clone()),
                        };
                        if let Some(target) = ScopeSlot::from_name(&key.to_ascii_lowercase()) {
                            if inherit_root && target == ScopeSlot::This {
                                self.root = slot.clone();
                            }
                            self.assign(target, slot);
                        }
                    }
                }
                _ => (),
            }
        }
        pushed
    }

    pub fn evaluate<'a>(
        &self,
        tables: &ScopeTables,
        steps: &[Step<'a>],
    ) -> (Slot, Vec<LinkError<'a>>) {
        self.evaluate_links(tables, steps, |_| ScopeType::Unknown, |_, _| {})
    }

    pub fn evaluate_links<'a>(
        &self,
        tables: &ScopeTables,
        steps: &[Step<'a>],
        target: impl Fn(&str) -> ScopeType,
        mut visit: impl FnMut(&Slot, &Link),
    ) -> (Slot, Vec<LinkError<'a>>) {
        let mut errors = Vec::new();
        let mut current = self.this.clone();
        for step in steps {
            current = match step {
                Step::This => continue,
                Step::Root => self.root.clone(),
                Step::From(n) => self.slot(ScopeSlot::From(*n)),
                Step::Prev(n) => self.slot(ScopeSlot::Prev(*n)),
                Step::EventTarget(name) => Slot {
                    ty: target(name),
                    origin: SlotOrigin::Inferred,
                    source: None,
                },
                Step::Link(name, link, range) => {
                    visit(&current, link);
                    if let Some(found) = current.rejected(tables, &link.input_scopes) {
                        let all_rejected = found.ty == current.ty;
                        errors.push((*name, *link, found, range.clone()));
                        if all_rejected {
                            return (Slot::default(), errors);
                        }
                    }
                    let mut output = link
                        .output_scope
                        .as_deref()
                        .map(|s| Slot::named(tables, s, link.source.clone()))
                        .unwrap_or_default();
                    output.origin = match current.origin {
                        SlotOrigin::Incoming(i) => SlotOrigin::Linked(i, (*name).into()),
                        guard @ SlotOrigin::Linked(..) => guard,
                        _ => SlotOrigin::Rule,
                    };
                    output
                }
            }
        }
        (current, errors)
    }
}

fn replace(chain: &mut Vec<Slot>, depth: usize, slot: Slot, inherited: impl Fn(usize) -> Slot) {
    while chain.len() < depth {
        chain.push(inherited(chain.len() + 1));
    }
    chain[depth - 1] = slot;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selectors_and_chains() {
        let tables = &pdx_rules::bundled().scopes;
        for (text, start, expected) in [
            ("capital_scope", "country", "colony"),
            ("root.owner", "planet", "country"),
            ("hidden:ROOT.owner.capital_scope?", "ship", "colony"),
            ("parameter:leader", "pop_faction", "country"),
            ("prevprev", "ship", "ship"),
            ("from.from", "planet", "planet"),
        ] {
            let steps = parse(tables, text).unwrap();
            assert_eq!(
                resolve(tables, &steps, ScopeType::single(start)),
                Ok(ScopeType::single(expected)),
                "{text}"
            );
        }
        assert!(matches!(
            parse(tables, "event_target:synthspecies@root.owner").unwrap().as_slice(),
            [Step::EventTarget(name)] if name == "synthspecies"
        ));
        for text in ["from.from", "fromfrom"] {
            assert!(matches!(
                parse(tables, text).unwrap().as_slice(),
                [Step::From(2)]
            ));
        }
        assert!(matches!(
            parse(tables, "prevprev").unwrap().as_slice(),
            [Step::Prev(2)]
        ));
        for text in [
            "reptilian_01",
            "root.invalid",
            "owner.",
            "event_target:",
            "root..owner",
            "rootroot",
        ] {
            assert!(parse(tables, text).is_none(), "{text}");
        }
    }

    #[test]
    fn unknown_and_any_are_distinct_from_a_bad_input() {
        let tables = &pdx_rules::bundled().scopes;
        let check = |text: &str, start| resolve(tables, &parse(tables, text).unwrap(), start);
        for text in ["prev", "this", "from"] {
            assert_eq!(check(text, ScopeType::Unknown), Ok(ScopeType::Unknown));
        }
        assert_eq!(
            check("event_target:probe", ScopeType::single("country")),
            Ok(ScopeType::Unknown)
        );
        assert_eq!(
            check("target", ScopeType::single("spy_network")),
            Ok(ScopeType::Any)
        );
        assert_eq!(
            check("capital_scope", ScopeType::single("planet")),
            Err(InvalidInput {
                link: "capital_scope".into(),
                input: ScopeType::single("planet")
            })
        );
    }
}
