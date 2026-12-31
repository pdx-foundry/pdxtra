//! Event callers use the same expanded items, scope stack and winning forms
//! as ordinary field checks. FROM inference uses local calls. Target flow
//! also carries the selected fire edges into consuming projects.
use super::{
    Checker, Details, Problem, plain,
    targets::{Fire, Key, Operand},
};
use crate::{
    Argument, Code, Severity,
    registry::{on_actions, variables::Resolved},
    scope::{self, Context, ScopeSlot, ScopeType, Slot, SlotOrigin},
};
use pdx_rules::{Expression, Rule, RuleOption, RuleValue};
use pdxscript::script::syntax::{Entry, SyntaxNode, Value};
use std::collections::{BTreeMap, btree_map::Entry as MapEntry};

pub(super) use crate::registry::event_contracts::DEPTH;
pub(super) type Chains = BTreeMap<String, Vec<Slot>>;

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Call {
    target: String,
    caller: Option<String>,
    from: Vec<Slot>,
}

// A reference such as set_next_astral_rift_event does not fire an event.
pub(super) fn fires_event(rules: &pdx_rules::Rules, rule: &Rule, spelling: &str) -> bool {
    rule.children().iter().any(|field| {
        field.literal_key() == Some("id")
            && matches!(&field.value,
            RuleValue::Scalar(Expression::Kind {name, ..}) if name == "event")
    }) && rules.kinds.get("event").is_some_and(|events| {
        events.subtypes.values().any(|subtype| {
            subtype.group.as_deref() == Some("event_type")
                && subtype
                    .key_filter
                    .as_ref()
                    .is_some_and(|filter| crate::registry::subtypes::matches_key(filter, spelling))
        })
    })
}

struct FireFields {
    target: SyntaxNode,
    overrides: Vec<Entry>,
    delayed: bool,
}

impl FireFields {
    fn parse(entry: &Entry, field_name: &str) -> Option<Self> {
        let block = entry.value().and_then(plain::block)?;
        let mut overrides = Vec::new();
        let mut target = None;
        let mut delay = None;
        for field in block.entries() {
            let Some(key) = field.key() else { continue };
            match plain::text(key.syntax()).to_ascii_lowercase().as_str() {
                name if name == field_name => {
                    if let Some(Value::Scalar(id)) = field.value() {
                        target = Some(id.syntax().clone());
                    }
                }
                "scopes" => {
                    if let Some(scopes) = field.value().and_then(plain::block) {
                        overrides.extend(scopes.entries());
                    }
                }
                // A random addition may be zero. Only a single positive,
                // fixed base delay proves that this fire cannot interrupt.
                "days" | "months" | "years" => {
                    delay = Some(
                        delay.is_none()
                            && field.value().is_some_and(|v| {
                                plain::text(v.syntax()).parse::<u32>().is_ok_and(|n| n > 0)
                            }),
                    );
                }
                _ => {}
            }
        }
        Some(Self {
            target: target?,
            overrides,
            delayed: delay == Some(true),
        })
    }
}

impl Checker<'_> {
    // Apply declarations on both passes. The first pass forwards fixed types
    // to downstream events, while undeclared slots keep their symbolic inputs.
    pub(super) fn apply_event_contract(&mut self) {
        // The cursor marker changes the event's source range. Read its
        // contract from the same parse instead of looking up the old range.
        let mut local;
        let contracts = if self.cursor.is_some() {
            local = crate::registry::event_contracts::Contracts::default();
            local.collect(&self.rules.scopes, self.item);
            &local
        } else {
            self.contracts
        };
        let Some(slots) = contracts.bodies.get(&self.item.origin) else {
            return;
        };
        self.scope.from.resize_with(DEPTH, Slot::default);
        for (&index, required) in slots {
            self.scope.from[index] = Slot {
                ty: ScopeType::single(&required.scope),
                origin: SlotOrigin::Inferred,
                source: None,
            };
        }
    }

    fn check_event_contract(
        &mut self,
        node: &SyntaxNode,
        id: &str,
        from: &[Slot],
        scripted_root: bool,
        inputs: Option<&BTreeMap<ScopeSlot, Slot>>,
    ) {
        let Some(slots) = self.contracts.for_call(id) else {
            return;
        };
        for (&index, required) in slots {
            let resolved = inputs.and_then(|slots| slots.get(&ScopeSlot::From(index + 1)));
            // A detached script can still supply a fixed override. Its natural
            // FROM depends on the caller, even inside a known scope change.
            let slot = if index == 0 && scripted_root {
                resolved
            } else {
                resolved.or_else(|| from.get(index))
            };
            let Some(actual) = slot.and_then(|s| s.rejected(&self.rules.scopes, [&required.scope]))
            else {
                continue;
            };
            let ScopeType::Types(found) = actual.ty else {
                continue;
            };
            self.out.push(Problem {
                severity: Severity::Error,
                details: Details::Scope {
                    span: node.text_range().into(),
                    code: Code::EventScopeMismatch,
                    source: actual.source,
                    arguments: vec![
                        Argument::Id(id.into()),
                        Argument::FieldName("FROM".repeat(index + 1)),
                        Argument::ExpectedForm(required.scope.clone()),
                        actual
                            .origin
                            .scope_argument(found.into_iter().collect::<Vec<_>>().join(", ")),
                    ],
                    related: vec![required.location.clone()],
                },
            });
        }
    }

    pub(super) fn on_action(&mut self, id: &str) {
        let mut context = Context::default();
        let action = on_actions::rule(self.rules, id, |kind, subtype, name| {
            self.known(kind, subtype, name)
        });
        if action.is_none()
            && self.item.emission.is_some()
            && !self.project.libraries(self.db).any(|lib| {
                lib.ids
                    .get("on_action")
                    .is_some_and(|ids| ids.contains_key(id))
            })
            && let Some(entry) = Entry::cast(self.item.syntax())
            && entry.marker().is_none()
            && let Some(key) = entry.key()
        {
            self.out.push(Problem {
                severity: Severity::Error,
                details: Details::Field {
                    span: key.syntax().text_range().into(),
                    code: Code::MissingRegistryMarker,
                    arguments: vec![],
                    related: vec![],
                },
            });
            return;
        }
        let expected = action.and_then(|rule| {
            context.apply(&self.rules.scopes, &rule.options, rule.into(), true);
            rule.options.iter().find_map(|option| match option {
                RuleOption::EventType(kind) => Some((kind.clone(), rule.into())),
                _ => None,
            })
        });
        self.flow.engine_hook = action.is_some();
        let custom = action.is_none() && self.contracts.actions.contains_key(id);
        if custom {
            context.from = (0..DEPTH)
                .map(|i| Slot {
                    origin: SlotOrigin::Incoming(i),
                    ..Slot::default()
                })
                .collect();
        }
        on_actions::visit_events(self.item, self.variables, |event, id| {
            self.listed_event(event, id, expected.as_ref(), &context.from, custom);
        });
    }

    // A variable can have unrelated uses. Replace only the reference at
    // the event site. For a parameter, preserve the substitution itself.
    pub(super) fn event_name(&self, node: &SyntaxNode) -> Option<(String, super::Span)> {
        let mut span: super::Span = node.text_range().into();
        let value = match self.scalar(node) {
            Resolved::Literal(value) => value,
            Resolved::Deferred => {
                let raw = node.to_string();
                let text = crate::scalar_contents(&raw);
                let (range, _, Some(default)) = crate::script_substitutions(text).next()? else {
                    return None;
                };
                if range != (0..text.len()) {
                    return None;
                }
                span.end -= 1 + usize::from(raw.starts_with('"'));
                span.start = span.end - default.len();
                default.to_owned()
            }
            _ => return None,
        };
        crate::registry::event_names::is_name(&value).then_some((value, span))
    }

    pub(super) fn event_id(&self, id: String) -> String {
        match self.event_names {
            Some(names) => names.resolve(id),
            None => id,
        }
    }

    fn listed_event(
        &mut self,
        node: &SyntaxNode,
        id: String,
        expected: Option<&(String, pdx_rules::RuleSource)>,
        from: &[Slot],
        custom: bool,
    ) {
        let id = self.event_id(id);
        if let Some(calls) = &mut self.calls {
            self.flow
                .fire(node, Fire::new(Key::Event(id.clone()), from), None);
            // A custom list forwards each call's scopes. Adding an unknown
            // engine entrance here would erase those inputs during inference.
            if custom {
                return;
            }
            calls.push(Call {
                target: id.clone(),
                caller: None,
                from: from.to_vec(),
            });
        }
        self.check_event_contract(node, &id, from, false, None);
        if let Some((kind, source)) = expected {
            self.check_event_kind(node, &id, kind, Some(source));
        }
    }

    fn check_event_kind(
        &mut self,
        node: &SyntaxNode,
        id: &str,
        expected: &str,
        source: Option<&pdx_rules::RuleSource>,
    ) {
        let Some(events) = self.rules.kinds.get("event") else {
            return;
        };
        let supplied = events
            .subtypes
            .get(expected)
            .and_then(|kind| kind.push_scope.as_deref())
            .unwrap_or(expected);
        let mut found = None;
        // Local events shadow imported ones, as in the target graph.
        let indexes = if self.indexes[0]
            .get("event")
            .is_some_and(|ids| ids.contains_key(id))
        {
            &self.indexes[..1]
        } else {
            &self.indexes[1..]
        };
        for kind in indexes
            .iter()
            .filter_map(|i| i.get("event")?.get(id))
            .flatten()
        {
            let Some(event) = events
                .subtypes
                .get(kind)
                .filter(|s| s.group.as_deref() == Some("event_type"))
            else {
                continue;
            };
            // Stellaris 4.6.2 CEvent::IsScopeOk checks the target before
            // triggers. A colony can yield either a planet or an arkship,
            // so only a carrier event is safe for both conversions.
            if kind == expected
                || event.push_scope.as_deref().is_some_and(|required| {
                    self.rules.scopes.accepts(required, supplied)
                        || (required == "carrier" && supplied == "colony")
                })
            {
                return;
            }
            found.get_or_insert(kind);
        }
        if let Some(found) = found {
            self.out.push(Problem {
                severity: Severity::Error,
                details: Details::Scope {
                    span: node.text_range().into(),
                    arguments: vec![
                        Argument::Id(id.into()),
                        Argument::ExpectedKind(expected.into()),
                        Argument::ActualKind(found.clone()),
                    ],
                    source: source.cloned(),
                    code: Code::ScopeMismatch,
                    related: self
                        .contracts
                        .unique
                        .get(id)
                        .filter(|_| source.is_none())
                        .map(|origin| origin.source.clone())
                        .into_iter()
                        .collect(),
                },
            });
        }
    }

    pub(super) fn event_effect(&mut self, entry: &Entry, rule: &Rule) {
        let Some(Expression::Alias {
            category, spelling, ..
        }) = &rule.key
        else {
            return;
        };
        if category != "effect" {
            return;
        }
        if spelling.eq_ignore_ascii_case("fire_on_action") {
            self.fire_on_action(entry);
            return;
        }
        if !fires_event(self.rules, rule, spelling) {
            if self.targets.is_none() {
                self.target_effect(entry, spelling);
            }
            return;
        }
        let Some((node, fire)) = self.event_fire(entry) else {
            return;
        };
        let mut site = None;
        if let Resolved::Literal(target) = self.scalar(&node) {
            let target = self.event_id(target);
            if (self.script.is_some() || self.supplied_script)
                && self.contracts.for_call(&target).is_some()
            {
                site = Some(self.item.origin_at(node.text_range().into()));
            }
            let inputs = site
                .as_ref()
                .and_then(|site| self.targets?.script_fires(site)?.get(&target));
            self.check_event_contract(&node, &target, &fire.from, fire.event_root, inputs);
            if let Some(calls) = &mut self.calls {
                calls.push(Call {
                    target,
                    caller: self.caller.map(str::to_owned),
                    from: fire.from.clone(),
                });
            }
        }
        if self.targets.is_none() {
            self.flow.fire(&node, fire, site);
        }
    }

    fn target_effect(&mut self, entry: &Entry, spelling: &str) {
        if spelling.eq_ignore_ascii_case("clear_global_event_target") {
            if let Some(Value::Scalar(value)) = entry.value() {
                let name = self.target_id(value.syntax());
                let span: super::Span = value.syntax().text_range().into();
                let raw = value.syntax().to_string();
                let contents = crate::scalar_contents(&raw);
                let start = span.start + usize::from(contents.len() != raw.len());
                let token = self.item.author_origin(start..start + contents.len());
                self.flow.clear(span.start, Some((name, token)));
            }
            return;
        }
        if spelling.eq_ignore_ascii_case("clear_global_event_targets") {
            self.flow
                .clear(entry.syntax().text_range().start().into(), None);
        }
    }

    fn fire_on_action(&mut self, entry: &Entry) {
        let Some(fields) = FireFields::parse(entry, "on_action") else {
            return;
        };
        let node = fields.target.clone();
        let (fire, origin) = self.action_fire(fields, &node, false);
        if self.targets.is_none() {
            self.flow.fire(&node, fire, origin);
        }
    }

    fn action_fire(
        &mut self,
        fields: FireFields,
        site: &SyntaxNode,
        computed: bool,
    ) -> (Fire, Option<crate::Origin>) {
        let name = self.target_id(&fields.target);
        let dynamic = computed || name.contains('$');
        let mut fire = Fire::new(Key::Action(name.clone()), &[]);
        if self.contracts.actions.is_empty()
            || (!dynamic && !self.contracts.actions.contains_key(&name))
        {
            return (fire, None);
        }
        self.supply_scopes(&mut fire, DEPTH, fields.overrides);
        let mut origin = None;
        if self.script.is_some() || self.supplied_script {
            origin = Some(self.item.origin_at(site.text_range().into()));
            fire.bind_recipient(&self.scope.this);
        }
        let resolved = origin
            .as_ref()
            .and_then(|site| self.targets?.script_fires(site));
        if dynamic {
            // Only the solver knows which command and hook a parameter selected.
            if let Some(hooks) = resolved {
                for (hook, inputs) in hooks {
                    self.check_action(&fields.target, hook, &fire, Some(inputs));
                }
            }
        } else {
            self.check_action(
                &fields.target,
                &name,
                &fire,
                resolved.and_then(|hooks| hooks.get(&name)),
            );
        }
        (fire, origin)
    }

    fn check_action(
        &mut self,
        node: &SyntaxNode,
        name: &str,
        fire: &Fire,
        inputs: Option<&BTreeMap<ScopeSlot, Slot>>,
    ) {
        let Some(events) = self.contracts.actions.get(name) else {
            return;
        };
        let recipient = inputs
            .and_then(|slots| slots.get(&ScopeSlot::This))
            .unwrap_or(&self.scope.this)
            .ty
            .clone();
        for id in events {
            if let ScopeType::Types(types) = &recipient {
                for ty in types {
                    self.check_event_kind(node, id, ty, None);
                }
            }
            self.check_event_contract(node, id, &fire.from, fire.event_root, inputs);
            if let Some(calls) = &mut self.calls {
                calls.push(Call {
                    target: id.clone(),
                    caller: self.caller.map(str::to_owned),
                    from: fire.from.clone(),
                });
            }
        }
    }

    // A parameter can supply the effect name. Record the possible transfer
    // and apply it only when the substituted command is a real event effect.
    pub(super) fn computed_operand(&mut self, entry: &Entry) -> Option<Operand> {
        if let Some(Value::Scalar(value)) = entry.value() {
            let value = self.target_id(value.syntax());
            crate::NamePattern::parse(&value)?;
            let name = value.split('@').next().filter(|name| !name.is_empty())?;
            return Some(Operand::Name(name.into()));
        }
        if let Some((_, fire)) = self.event_fire(entry) {
            return Some(Operand::Fire(fire));
        }
        let fields = FireFields::parse(entry, "on_action")?;
        let (fire, _) = self.action_fire(fields, entry.key()?.syntax(), true);
        Some(Operand::Fire(fire))
    }

    fn event_fire(&self, entry: &Entry) -> Option<(SyntaxNode, Fire)> {
        let fields = FireFields::parse(entry, "id")?;
        let id = self.event_id(self.target_id(&fields.target));
        let depth = self
            .contracts
            .for_call(&id)
            .and_then(|slots| slots.keys().next_back())
            .map_or(0, |i| i + 1);
        let mut fire = Fire::new(Key::Event(id), &[]);
        fire.delayed = fields.delayed;
        self.supply_scopes(&mut fire, depth, fields.overrides);
        Some((fields.target, fire))
    }

    fn supply_scopes(&self, fire: &mut Fire, depth: usize, overrides: Vec<Entry>) {
        // Stellaris 4.6.2 script_documentation/scopes.log defines FROM
        // as the previous event's ROOT, even inside a scope change.
        let first = if self.caller.is_some() {
            &self.scope.root
        } else {
            &self.scope.this
        };
        let mut use_root = self.script.is_some() || self.supplied_script;
        let mut from = vec![first.clone()];
        from.extend(self.scope.from.iter().take(DEPTH - 1).cloned());
        // Open scripts inherit FROM slots lazily. Keep each required input
        // symbolic until the solver has the caller's scope stack.
        if use_root {
            for index in from.len()..depth {
                from.push(self.scope.slot(ScopeSlot::From(index)));
            }
        }
        for entry in overrides {
            if entry
                .key()
                .is_some_and(|k| plain::text(k.syntax()).eq_ignore_ascii_case("from"))
            {
                use_root = false;
            }
            self.override_from(&entry, &mut from);
        }
        fire.from = from;
        fire.event_root = use_root;
    }

    fn override_from(&self, entry: &Entry, from: &mut Vec<Slot>) {
        let Some(key) = entry.key() else { return };
        let tables = &self.rules.scopes;
        let Some(steps) = scope::parse(tables, &plain::text(key.syntax())) else {
            return;
        };
        let [scope::Step::From(depth @ 1..=DEPTH)] = steps.as_slice() else {
            return;
        };
        let value = entry.value().and_then(|v| {
            let Value::Scalar(s) = v else { return None };
            let Resolved::Literal(name) = self.scalar(s.syntax()) else {
                return None;
            };
            let steps = scope::parse(tables, &name)?;
            let target = super::targets::lookup(
                self.targets,
                self.item,
                s.syntax().text_range().into(),
                &steps,
            );
            let mut slot = self
                .scope
                .evaluate_links(tables, &steps, target, |_, _| {})
                .0;
            if self.targets.is_none()
                && let Some(scope::Step::EventTarget(name)) = steps.last()
            {
                slot.origin = SlotOrigin::SavedInput(name.clone());
            }
            Some(slot)
        });
        from.resize_with(DEPTH, Slot::default);
        from[depth - 1] = value.unwrap_or_default();
    }
}

// An incoming slot can flow through THIS, PREV or an explicit override as
// well as the ordinary one-step shift. Track those edges independently.
type Input<'a> = (&'a str, usize);

pub(super) fn infer<'a>(
    tables: &pdx_rules::ScopeTables,
    calls: impl Iterator<Item = &'a Call>,
) -> Chains {
    let mut readers: BTreeMap<Input, Vec<Input>> = BTreeMap::new();
    let mut pending = Vec::new();
    let mut links = Vec::new();
    for call in calls {
        for index in 0..DEPTH {
            let target = (call.target.as_str(), index);
            let slot = call.from.get(index).cloned().unwrap_or_default();
            match (call.caller.as_deref(), &slot.origin) {
                (Some(caller), SlotOrigin::Incoming(i)) => {
                    readers.entry((caller, *i)).or_default().push(target);
                    continue;
                }
                (Some(caller), SlotOrigin::Linked(i, link)) => {
                    let Some(rule) = tables.links.get(link) else {
                        // A library can have been built with other scope links.
                        pending.push((target, Slot::default()));
                        continue;
                    };
                    links.push(((caller, *i), rule, target));
                }
                _ => {}
            }
            pending.push((target, slot));
        }
    }

    let mut resolved = BTreeMap::new();
    propagate(&readers, &mut resolved, &mut pending);
    // A cycle with no external input and a caller with no visible call
    // are both unknown. They invalidate even an otherwise known result.
    for &input in readers.keys() {
        if !resolved.contains_key(&input) {
            pending.push((input, Slot::default()));
        }
    }
    propagate(&readers, &mut resolved, &mut pending);

    // Link outputs are fixed by the rules, but an invalid input makes
    // the call scope unknown. Validate after all caller types have joined.
    for (input, link, target) in links {
        if let Some(slot) = resolved.get(&input)
            && let Some(rejected) = slot.rejected(tables, &link.input_scopes)
            && rejected.ty == slot.ty
        {
            pending.push((target, Slot::default()));
        }
    }
    propagate(&readers, &mut resolved, &mut pending);

    let mut chains = Chains::new();
    for ((id, index), slot) in resolved {
        if matches!(slot.ty, ScopeType::Types(_)) {
            chains
                .entry(id.into())
                .or_insert_with(|| vec![Slot::default(); DEPTH])[index] = slot;
        }
    }
    chains
}

fn propagate<'a>(
    readers: &BTreeMap<Input<'a>, Vec<Input<'a>>>,
    resolved: &mut BTreeMap<Input<'a>, Slot>,
    pending: &mut Vec<(Input<'a>, Slot)>,
) {
    while let Some((input, mut value)) = pending.pop() {
        value.origin = SlotOrigin::Inferred;
        let slot = match resolved.entry(input) {
            MapEntry::Vacant(entry) => entry.insert(value),
            MapEntry::Occupied(entry) => {
                let slot = entry.into_mut();
                if !merge(slot, value) {
                    continue;
                }
                slot
            }
        };
        if let Some(targets) = readers.get(&input) {
            pending.extend(targets.iter().map(|&target| (target, slot.clone())));
        }
    }
}

// Known inputs grow by union. An unknown input is final.
fn merge(slot: &mut Slot, value: Slot) -> bool {
    let ScopeType::Types(types) = &mut slot.ty else {
        return false;
    };
    let ScopeType::Types(more) = value.ty else {
        *slot = Slot::default();
        return true;
    };
    let count = types.len();
    types.extend(more);
    if slot.source.is_some() && slot.source != value.source {
        slot.source = None;
        return true;
    }
    types.len() != count
}
