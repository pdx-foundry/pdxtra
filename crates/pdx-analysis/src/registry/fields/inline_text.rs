//! Collect localization from fixed ID fields and native script values.
//! Assign suffixes only after the checker has discarded unsuccessful alternatives.
use super::{Checker, Item, plain, resolve};
use crate::{
    Argument, Code, Severity,
    localization::{
        InlineEntry, InlineSource, InlineText, ScriptKey, derived_key, fixed_rules, valid_key,
    },
};
use pdx_rules::{Expression, Rule, RuleValue};
use pdxscript::script::syntax::{Block, Entry, Kind, SyntaxNode, Value};
use std::collections::BTreeMap;

pub(super) struct Slot {
    entry: Entry,
    location: crate::Location,
    pattern: Option<String>,
    pin: Option<ScriptKey>,
    source: InlineSource,
}

impl Checker<'_> {
    pub(super) fn inline_form<'r>(
        &mut self,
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
        let value = entry.value()?;
        match &value {
            Value::Scalar(s) if s.syntax().first_token()?.kind() == Kind::Quoted => {}
            Value::Block(_) => {}
            _ => return None,
        }
        let rule = *forms.iter().find(|rule| {
            matches!(
                resolve(self.rules, rule).value,
                RuleValue::Scalar(
                    Expression::Localisation
                        | Expression::LocalisationInline
                        | Expression::LocalisationSynced
                        | Expression::LocalisationTemplate(_)
                )
            )
        })?;
        // An ID can double as a localization key. Replacing the ID would
        // rename the declaration. Synthetic ID fields have no parent.
        let parent = entry.syntax().parent()?;
        if let Some(field) = self.name_field
            && parent.parent().is_some_and(|node| node.parent().is_none())
            && field.eq_ignore_ascii_case(&field_name(entry))
        {
            return None;
        }
        // External script literals point at the module call for diagnostics,
        // but the preserved call still supplies native localization keys.
        let span: super::Span = value.syntax().text_range().into();
        let origin = self.item.origin_at(span.clone());
        if !origin.expansion.is_empty()
            || !crate::engine::is_augmented(&origin.source.path)
            || self.item.external_script(span).is_some()
        {
            return None;
        }
        let pattern = match &resolve(self.rules, rule).value {
            RuleValue::Scalar(Expression::LocalisationTemplate(pattern)) => Some(pattern.clone()),
            _ => None,
        };
        let (translations, pin) = match value {
            Value::Scalar(scalar) => {
                let text = plain::text(scalar.syntax());
                if forms.iter().any(|rule| matches!(&resolve(self.rules, rule).value,
                    RuleValue::Scalar(Expression::Literal(word)) if word.eq_ignore_ascii_case(&text))) {
                    return None;
                }
                (vec![self.translation("l_english", scalar.syntax())], None)
            }
            Value::Block(block) => {
                // Native blocks can have their own `key` (set_name) or
                // conditional `text`. Only a language distinguishes a translation.
                let native_block = forms
                    .iter()
                    .any(|rule| matches!(resolve(self.rules, rule).value, RuleValue::Block(_)));
                if native_block && !has_translation_field(&block) {
                    return None;
                }
                self.language_block(&block, false)
            }
            Value::HeadedBlock(_) | Value::Reference(_) | Value::Parenthesized(_) => return None,
        };
        Some((
            rule,
            Slot {
                entry: entry.clone(),
                location: origin.source,
                pattern,
                pin,
                source: inline_text(entry, translations),
            },
        ))
    }

    fn translation(&self, language: &'static str, node: &SyntaxNode) -> InlineText {
        InlineText {
            language,
            location: self.item.origin_at(node.text_range().into()).source,
            text: plain::text(node),
        }
    }

    fn expected(&mut self, node: &SyntaxNode, form: &str) {
        self.report(
            node.text_range().into(),
            Code::InvalidValue,
            Severity::Error,
            vec![Argument::ExpectedForm(form.into())],
            vec![],
        );
    }

    fn language_block(
        &mut self,
        block: &Block,
        fixed: bool,
    ) -> (Vec<InlineText>, Option<ScriptKey>) {
        let mut translations = Vec::new();
        let mut pin = None;
        let mut seen = BTreeMap::new();
        let mut invalid = false;
        for node in block.items() {
            let Some(entry) = Entry::cast(node.clone()) else {
                invalid = true;
                self.expected(&node, "a language and quoted text");
                continue;
            };
            let Some(field) = entry.key() else { continue };
            let name = plain::text(field.syntax());
            let span: super::Span = field.syntax().text_range().into();
            if let Some(first) = seen.insert(name.clone(), self.item.origin_at(span.clone()).source)
            {
                self.report(
                    span,
                    Code::DuplicateField,
                    Severity::Error,
                    vec![Argument::FieldName(name)],
                    vec![first],
                );
                continue;
            }
            if name == "key" {
                self.highlight(span.clone(), crate::HighlightKind::Field, false);
                if fixed {
                    invalid = true;
                    self.report(
                        span,
                        Code::ForbiddenField,
                        Severity::Error,
                        vec![Argument::FieldName(name)],
                        vec![],
                    );
                    continue;
                }
                pin = self.pinned_key(&entry);
                invalid |= pin.is_none();
                continue;
            }
            let Some(language) = language(&name) else {
                invalid = true;
                self.expected(field.syntax(), "a supported localization language");
                continue;
            };
            self.highlight(span, crate::HighlightKind::Field, false);
            let Some(value) = self.assignment(&entry) else {
                invalid = true;
                continue;
            };
            let node = value.syntax();
            if !matches!(value, Value::Scalar(_))
                || !node.first_token().is_some_and(|t| t.kind() == Kind::Quoted)
            {
                invalid = true;
                self.expected(node, "quoted localization text");
                continue;
            }
            translations.push(self.translation(language, node));
        }
        if translations.is_empty() && !invalid {
            self.expected(block.syntax(), "at least one language with quoted text");
        }
        (translations, pin)
    }

    fn pinned_key(&mut self, entry: &Entry) -> Option<ScriptKey> {
        let value = self.assignment(entry)?;
        let node = value.syntax();
        let key = node.text().to_string();
        if !matches!(value, Value::Scalar(_)) || !valid_key(&key) || super::values::deferred(&key) {
            self.expected(node, "a literal, unquoted localization key");
            return None;
        }
        Some(ScriptKey {
            value: key,
            pin: Some(self.item.origin_at(node.text_range().into()).source),
        })
    }
}

fn has_translation_field(block: &Block) -> bool {
    block
        .entries()
        .filter_map(|entry| entry.key())
        .any(|key| language(&plain::text(key.syntax())).is_some())
}

fn language(name: &str) -> Option<&'static str> {
    pdx_localization::LANGUAGES
        .iter()
        .copied()
        .find(|marker| marker.strip_prefix("l_") == Some(name))
}

fn inline_text(entry: &Entry, translations: Vec<InlineText>) -> InlineSource {
    let parameters = if translations.iter().any(|t| t.text.contains('$')) {
        parameters(entry)
    } else {
        Default::default()
    };
    InlineSource::Text {
        translations,
        parameters,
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
        let script = slot.pin.unwrap_or_else(|| {
            let suffix = suffix(&slot.entry, event, &options);
            let count = counts.entry(suffix.clone()).or_insert(0);
            *count += 1;
            let mut value = format!("{id}.{suffix}");
            if *count > 1 {
                value.push_str(&format!(".{count}"));
            }
            ScriptKey { value, pin: None }
        });
        let key = match slot.pattern {
            Some(pattern) => pattern.replace('$', &script.value),
            None => script.value.clone(),
        };
        out.push(InlineEntry {
            field: item
                .origin_at(slot.entry.syntax().text_range().into())
                .source,
            location: slot.location,
            script: Some(script),
            source: slot.source,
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
            self.highlight(key_span.clone(), crate::HighlightKind::Field, false);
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
            let Some(value) = self.assignment(&entry) else {
                continue;
            };
            if let Some(cursor) = &mut self.cursor
                && cursor.at(value.syntax())
            {
                cursor.parameter(&crate::ParameterType::LocalizationKey, &self.scope);
                continue;
            }
            let location = self
                .item
                .origin_at(value.syntax().text_range().into())
                .source;
            let source = match value {
                Value::Block(block) => {
                    let (translations, _) = self.language_block(&block, true);
                    inline_text(&entry, translations)
                }
                Value::Scalar(scalar)
                    if scalar
                        .syntax()
                        .first_token()
                        .is_some_and(|t| t.kind() == Kind::Quoted) =>
                {
                    inline_text(&entry, vec![self.translation("l_english", scalar.syntax())])
                }
                Value::Scalar(scalar) => {
                    let target = plain::text(scalar.syntax());
                    InlineSource::Reference {
                        text: format!("${target}$"),
                        target,
                    }
                }
                Value::HeadedBlock(_) | Value::Reference(_) | Value::Parenthesized(_) => {
                    self.expected(
                        value.syntax(),
                        "a localization key, quoted text or a language block",
                    );
                    continue;
                }
            };
            for rule in patterns {
                entries.push(InlineEntry {
                    field: self
                        .item
                        .origin_at(entry.syntax().text_range().into())
                        .source,
                    location: location.clone(),
                    key: derived_key(&rule.value_form, id),
                    script: None,
                    source: source.clone(),
                });
            }
        }
        if let Some(cursor) = &mut self.cursor
            && cursor.key_position(body.syntax()).is_some()
        {
            for name in slots.iter().filter_map(|rule| rule.literal_key()) {
                if !seen.contains_key(&name.to_ascii_lowercase())
                    && self
                        .name_field
                        .is_none_or(|field| !field.eq_ignore_ascii_case(name))
                    && !bodies.iter().flat_map(|body| body.children()).any(|rule| {
                        rule.literal_key()
                            .is_some_and(|key| key.eq_ignore_ascii_case(name))
                    })
                {
                    cursor.offer(name, "field");
                }
            }
        }
        entries
    }

    fn assignment(&mut self, entry: &Entry) -> Option<Value> {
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
        entry.value()
    }
}
