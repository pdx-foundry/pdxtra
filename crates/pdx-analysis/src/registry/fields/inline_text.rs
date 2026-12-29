//! Collect localization from fixed ID fields and quoted native fields.
//! Assign suffixes only after the checker has discarded unsuccessful alternatives.
use super::{Checker, Item, plain, resolve};
use crate::{
    Argument, Code, Severity,
    localization::{InlineEntry, InlineSource, derived_key, fixed_rules},
};
use pdx_rules::{Expression, Rule, RuleValue};
use pdxscript::script::syntax::{Entry, Kind, Value};
use std::collections::BTreeMap;

pub(super) struct Slot {
    entry: Entry,
    location: crate::Location,
    pattern: Option<String>,
}

impl Checker<'_> {
    pub(super) fn inline_form<'r>(
        &self,
        entry: &Entry,
        forms: &[&'r Rule],
    ) -> Option<(&'r Rule, Slot)> {
        // A module block argument has no declaration of its own. A parsed
        // native quoted argument has a document root and stays native.
        if self.item.emission.is_none()
            && !(self.supplied_script && self.item.syntax().kind() == Kind::Block)
        {
            return None;
        }
        let Value::Scalar(value) = entry.value()? else {
            return None;
        };
        if value.syntax().first_token()?.kind() != Kind::Quoted {
            return None;
        }
        // An ID can double as a localization key. Replacing the ID would
        // rename the declaration. Synthetic ID fields have no parent.
        let parent = entry.syntax().parent()?;
        if let Some(field) = self.name_field
            && parent.parent().is_some_and(|node| node.parent().is_none())
            && field.eq_ignore_ascii_case(&field_name(entry))
        {
            return None;
        }
        let origin = self.item.origin_at(value.syntax().text_range().into());
        if !origin.expansion.is_empty() || !crate::engine::is_augmented(&origin.source.path) {
            return None;
        }
        if forms.iter().any(|rule| matches!(&resolve(self.rules, rule).value,
            RuleValue::Scalar(Expression::Literal(word)) if word.eq_ignore_ascii_case(&plain::text(value.syntax())))) {
            return None;
        }
        forms.iter().find_map(|&rule| {
            let pattern = match &resolve(self.rules, rule).value {
                RuleValue::Scalar(
                    Expression::Localisation
                    | Expression::LocalisationInline
                    | Expression::LocalisationSynced,
                ) => None,
                RuleValue::Scalar(Expression::LocalisationTemplate(pattern)) => {
                    Some(pattern.clone())
                }
                _ => return None,
            };
            Some((
                rule,
                Slot {
                    entry: entry.clone(),
                    location: origin.source.clone(),
                    pattern,
                },
            ))
        })
    }
}

fn option_suffix(mut position: usize) -> String {
    let mut letters = Vec::new();
    while position > 0 {
        position -= 1;
        letters.push(char::from(b'a' + (position % 26) as u8));
        position /= 26;
    }
    letters.into_iter().rev().collect()
}

fn field_name(entry: &Entry) -> String {
    plain::text(entry.key().unwrap().syntax()).to_ascii_lowercase()
}

fn suffix(entry: &Entry, event: bool, options: &BTreeMap<rowan::TextSize, usize>) -> String {
    let mut parents = entry
        .syntax()
        .ancestors()
        .skip(1)
        .take_while(|node| node.parent().is_some())
        .filter_map(Entry::cast);
    let mut field = field_name(entry);
    if field == "text"
        && let Some(parent) = parents.next()
    {
        field = field_name(&parent);
    }
    if event {
        let parent = parents.next();
        if field == "title" && parent.is_none() {
            return "name".into();
        }
        if field == "name"
            && let Some(option) = parent
            && let Some(&position) = options.get(&option.syntax().text_range().start())
        {
            return option_suffix(position);
        }
    }
    field
}

fn parameters(entry: &Entry) -> std::collections::BTreeSet<String> {
    let mut names = std::collections::BTreeSet::new();
    if let Some(block) = entry
        .syntax()
        .parent()
        .and_then(pdxscript::script::syntax::Block::cast)
    {
        for sibling in block.entries() {
            if sibling.key().is_some_and(|key| {
                plain::text(key.syntax()).eq_ignore_ascii_case("description_parameters")
            }) && let Some(parameters) = sibling.value().and_then(plain::block)
            {
                for parameter in parameters.entries().filter_map(|e| e.key()) {
                    names.insert(plain::text(parameter.syntax()).trim_matches('$').to_owned());
                }
            }
        }
    }
    names
}

pub(super) fn collect(
    out: &mut Vec<InlineEntry>,
    item: &Item,
    kind: &str,
    id: &str,
    mut slots: Vec<Slot>,
) {
    let event = kind == "event";
    let mut options = BTreeMap::new();
    if event
        && let Some(body) = Entry::cast(item.syntax())
            .and_then(|e| e.value())
            .and_then(plain::block)
    {
        for entry in body.entries() {
            if entry
                .key()
                .is_some_and(|key| plain::text(key.syntax()).eq_ignore_ascii_case("option"))
            {
                options.insert(entry.syntax().text_range().start(), options.len() + 1);
            }
        }
    }
    slots.sort_by_key(|slot| slot.location.range.start);
    slots.dedup_by_key(|slot| slot.location.range.start);
    let mut counts = BTreeMap::new();
    for slot in slots {
        let suffix = suffix(&slot.entry, event, &options);
        let count = counts.entry(suffix.clone()).or_insert(0);
        *count += 1;
        let mut script_key = format!("{id}.{suffix}");
        if *count > 1 {
            script_key.push_str(&format!(".{count}"));
        }
        let key = match slot.pattern {
            Some(pattern) => pattern.replace('$', &script_key),
            None => script_key.clone(),
        };
        let value = slot.entry.value().unwrap();
        out.push(InlineEntry {
            location: slot.location,
            parameters: if value.syntax().text().contains_char('$') {
                parameters(&slot.entry)
            } else {
                Default::default()
            },
            text: plain::text(value.syntax()),
            source: InlineSource::Native { script_key },
            key,
        });
    }
}

impl<'r> Checker<'r> {
    pub(super) fn fixed_localization(
        &mut self,
        kind: &pdx_rules::RegistryKind,
        id: &str,
        bodies: &'r [Rule],
    ) -> Vec<InlineEntry> {
        let mut entries = Vec::new();
        if self.item.emission.is_none() || kind.localisation.is_empty() {
            return entries;
        }
        let Some(body) = Entry::cast(self.item.syntax())
            .filter(|e| e.marker().is_some())
            .and_then(|e| e.value())
            .and_then(plain::block)
        else {
            return entries;
        };
        let slots: Vec<_> = fixed_rules(kind, self.item).collect();
        if slots.is_empty() {
            return entries;
        }

        let mut seen = BTreeMap::new();
        let mut native = None;
        for entry in body.entries() {
            let Some(key) = entry.key() else { continue };
            let name = plain::text(key.syntax());
            let mut patterns = slots
                .iter()
                .filter(|rule| {
                    rule.literal_key()
                        .is_some_and(|field| field.eq_ignore_ascii_case(&name))
                })
                .peekable();
            if patterns.peek().is_none()
                || self
                    .name_field
                    .is_some_and(|field| field.eq_ignore_ascii_case(&name))
            {
                continue;
            }
            // Prefer named native fields, including aliases and known enum
            // members. A wildcard or unknown reference only matches by shape.
            let folded = name.to_ascii_lowercase();
            let blocks = native.get_or_insert_with(|| {
                bodies
                    .iter()
                    .map(|rule| self.block(body.syntax(), rule, 0..0))
                    .collect::<Vec<_>>()
            });
            if blocks.iter().any(|block| {
                !matches!(
                    self.match_entry(block, &name, &folded, super::KeyMatch::Known)
                        .0,
                    super::EntryMatch::Unmatched
                )
            }) {
                continue;
            }
            let span: super::Span = entry.syntax().text_range().into();
            if self.item.map.as_ref().is_some_and(|map| {
                map.overlaps_call(self.item.offset + span.start..self.item.offset + span.end)
            }) {
                continue;
            }
            self.added_fields
                .insert(entry.syntax().text_range().start(), span);
            let key_span: super::Span = key.syntax().text_range().into();
            if let Some(first) = seen.insert(folded, self.item.origin_at(key_span.clone()).source) {
                self.report(
                    key_span,
                    Code::DuplicateField,
                    Severity::Error,
                    vec![Argument::FieldName(name)],
                    vec![first],
                );
                continue;
            }
            let Some(scalar) = self.fixed_value(&entry) else {
                continue;
            };
            let value_span: super::Span = scalar.syntax().text_range().into();
            let value = plain::text(scalar.syntax());
            let quoted = scalar
                .syntax()
                .first_token()
                .is_some_and(|t| t.kind() == Kind::Quoted);
            let (text, parameters, source) = if quoted {
                let names = if value.contains('$') {
                    parameters(&entry)
                } else {
                    Default::default()
                };
                (value, names, InlineSource::FixedText)
            } else {
                (
                    format!("${value}$"),
                    Default::default(),
                    InlineSource::Reference(value),
                )
            };
            for rule in patterns {
                entries.push(InlineEntry {
                    location: self.item.origin_at(value_span.clone()).source,
                    key: derived_key(&rule.value_form, id),
                    text: text.clone(),
                    parameters: parameters.clone(),
                    source: source.clone(),
                });
            }
        }
        entries
    }

    fn fixed_value(&mut self, entry: &Entry) -> Option<pdxscript::script::syntax::Scalar> {
        if let Some(op) = entry.operator()
            && op.syntax().text() != "="
        {
            self.report(
                op.syntax().text_range().into(),
                Code::InvalidOperator,
                Severity::Error,
                vec![Argument::ExpectedForm("=".into())],
                vec![],
            );
            return None;
        }
        let value = entry.value()?;
        let value_span = value.syntax().text_range().into();
        let Value::Scalar(scalar) = value else {
            self.report(
                value_span,
                Code::InvalidValue,
                Severity::Error,
                vec![Argument::ExpectedForm(
                    "a localization key or quoted text".into(),
                )],
                vec![],
            );
            return None;
        };
        Some(scalar)
    }
}
