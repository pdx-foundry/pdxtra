//! Event callers use the same expanded items, scope stack and winning forms
//! as ordinary field checks. Library bodies never enter the caller graph.
use super::{Checker, Details, Problem, plain, references::inner_id};
use crate::{
    Argument, Severity,
    registry::variables::Resolved,
    scope::{self, Context, ScopeType, Slot, SlotOrigin},
};
use pdx_rules::{Expression, Rule, RuleOption, RuleValue};
use pdxscript::script::syntax::{Entry, Kind, SyntaxNode, Value};
use std::collections::{BTreeMap, btree_map::Entry as MapEntry};

// Stellaris exposes FROM through FROMFROMFROMFROM in event effects.
pub(super) const DEPTH: usize = 4;
pub(super) type Chains = BTreeMap<String, Vec<Slot>>;

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Call {
    target: String,
    caller: Option<String>,
    from: Vec<Slot>,
}

impl Checker<'_> {
    fn action_rule(&self, id: &str) -> Option<&Rule> {
        self.rules
            .tables
            .get("on_actions")?
            .iter()
            .find(|rule| match &rule.value {
                RuleValue::Scalar(Expression::Template {
                    prefix,
                    reference,
                    suffix,
                }) => inner_id(id, prefix, suffix).is_some_and(|name| {
                    matches!(reference.as_ref(), Expression::Kind {name: kind, subtype}
                            if self.known(kind, subtype.as_deref(), name))
                }),
                _ => rule.literal_value() == Some(id),
            })
    }

    pub(super) fn on_action(&mut self, id: &str, node: &SyntaxNode) {
        let Some(body) = Entry::cast(node.clone())
            .and_then(|e| e.value())
            .and_then(plain::block)
        else {
            return;
        };
        let mut context = Context::default();
        let expected = self.action_rule(id).and_then(|rule| {
            context.apply(&self.rules.scopes, &rule.options, rule.into(), true);
            rule.options.iter().find_map(|option| match option {
                RuleOption::EventType(kind) => Some((kind.clone(), rule.into())),
                _ => None,
            })
        });
        for field in body.entries() {
            let Some(key) = field.key() else { continue };
            let Some(list) = field.value().and_then(plain::block) else {
                continue;
            };
            let key = plain::text(key.syntax());
            if key.eq_ignore_ascii_case("events") {
                for event in list
                    .syntax()
                    .children()
                    .filter(|n| n.kind() == Kind::Scalar)
                {
                    self.listed_event(&event, expected.as_ref(), &context.from);
                }
            } else if key.eq_ignore_ascii_case("random_events") {
                for entry in list.entries() {
                    if let Some(Value::Scalar(event)) = entry.value() {
                        self.listed_event(event.syntax(), expected.as_ref(), &context.from);
                    }
                }
            }
        }
    }

    fn listed_event(
        &mut self,
        node: &SyntaxNode,
        expected: Option<&(String, pdx_rules::RuleSource)>,
        from: &[Slot],
    ) {
        let Resolved::Literal(id) = self.scalar(node) else {
            return;
        };
        if id == "0" {
            return;
        }
        if let Some(calls) = &mut self.calls {
            calls.push(Call {
                target: id.clone(),
                caller: None,
                from: from.to_vec(),
            });
        }
        if let Some((kind, source)) = expected {
            self.check_event_kind(node, id, kind, source);
        }
    }

    fn check_event_kind(
        &mut self,
        node: &SyntaxNode,
        id: String,
        expected: &str,
        source: &pdx_rules::RuleSource,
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
        for kind in self
            .indexes
            .iter()
            .filter_map(|i| i.get("event")?.get(&id))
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
                        Argument::Id(id),
                        Argument::ExpectedKind(expected.into()),
                        Argument::ActualKind(found.clone()),
                    ],
                    source: Some(source.clone()),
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
        if category != "effect"
            || !rule.children().iter().any(|field| {
                field.literal_key() == Some("id")
                    && matches!(&field.value,
                RuleValue::Scalar(Expression::Kind {name, ..}) if name == "event")
            })
        {
            return;
        }
        // A reference such as set_next_astral_rift_event does not fire an event.
        if !self.rules.kinds.get("event").is_some_and(|events| {
            events.subtypes.values().any(|subtype| {
                subtype.group.as_deref() == Some("event_type")
                    && subtype.key_filter.as_ref().is_some_and(|filter| {
                        crate::registry::subtypes::matches_key(filter, spelling)
                    })
            })
        }) {
            return;
        }
        let Some(block) = entry.value().and_then(plain::block) else {
            return;
        };
        // Stellaris 4.6.2 script_documentation/scopes.log defines FROM
        // as the previous event's ROOT, even inside a scope change.
        let first = if self.caller.is_some() {
            &self.scope.root
        } else {
            &self.scope.this
        };
        let mut from = vec![first.clone()];
        from.extend(self.scope.from.iter().take(DEPTH - 1).cloned());
        let mut target = None;
        for field in block.entries() {
            let Some(key) = field.key() else { continue };
            let key = plain::text(key.syntax());
            if key.eq_ignore_ascii_case("id")
                && let Some(Value::Scalar(id)) = field.value()
                && let Resolved::Literal(id) = self.scalar(id.syntax())
            {
                target = Some(id);
            } else if key.eq_ignore_ascii_case("scopes")
                && let Some(overrides) = field.value().and_then(plain::block)
            {
                for entry in overrides.entries() {
                    self.override_from(&entry, &mut from);
                }
            }
        }
        if let (Some(target), Some(calls)) = (target, &mut self.calls) {
            calls.push(Call {
                target,
                caller: self.caller.map(str::to_owned),
                from,
            });
        }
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
            Some(self.scope.evaluate(tables, &scope::parse(tables, &name)?).0)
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
                    links.push(((caller, *i), &tables.links[link], target));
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
