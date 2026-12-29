//! Collect the quoted values selected by the field walk. Assign suffixes only
//! after the checker has discarded unsuccessful rule alternatives.
use super::{Checker, Item, plain, resolve};
use crate::localization::InlineEntry;
use pdx_rules::{Expression, Rule, RuleValue};
use pdxscript::script::syntax::{Entry, Kind, Value};
use std::collections::BTreeMap;

pub(super) struct Slot {
    entry: Entry,
    pattern: Option<String>,
}

impl Checker<'_> {
    pub(super) fn inline_form<'r>(
        &self,
        entry: &Entry,
        forms: &[&'r Rule],
    ) -> Option<(&'r Rule, Slot)> {
        self.item.emission.as_ref()?;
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
    slots.sort_by_key(|slot| slot.entry.syntax().text_range().start());
    slots.dedup_by_key(|slot| slot.entry.syntax().text_range().start());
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
            location: item.origin_at(value.syntax().text_range().into()).source,
            text: plain::text(value.syntax()),
            script_key,
            key,
        });
    }
}
