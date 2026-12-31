use super::{Checker, Span, plain, resolve, values};
use crate::{
    Argument, File, Project, ReferenceFamily, Severity,
    registry::{file_definitions, rule_tables},
};
use pdx_rules::{Expression, Rule, RuleValue};
use pdxscript::script::syntax::{Entry, Scalar, SyntaxNode, Value};
use salsa::Database;
use std::collections::{BTreeMap, BTreeSet};

pub(crate) type Index = BTreeMap<String, BTreeMap<String, BTreeSet<String>>>;

#[salsa::tracked(returns(ref))]
pub(crate) fn index(db: &dyn Database, project: Project, complete: bool) -> Index {
    let mut index = Index::new();
    for &file in project.files(db) {
        for (kind, ids) in file_index(db, project, file, complete) {
            let names = index.entry(kind.clone()).or_default();
            for (id, subtypes) in ids {
                names
                    .entry(id.clone())
                    .or_default()
                    .extend(subtypes.iter().cloned());
            }
        }
    }
    index
}

// The identity and subtypes of an item can stay the same across body edits.
#[salsa::tracked(returns(ref))]
fn file_index(db: &dyn Database, project: Project, file: File, complete: bool) -> Index {
    let definitions = &file_definitions(db, project, file).definitions;
    let mut index = Index::new();
    for (kind, ids) in &definitions.index {
        let names = index.entry(kind.clone()).or_default();
        for (id, items) in ids {
            names.insert(
                id.clone(),
                items
                    .iter()
                    .flat_map(|item| item.subtypes.iter().cloned())
                    .collect(),
            );
        }
    }
    if !complete || index.is_empty() {
        return index;
    }
    visit_swaps(db, project, definitions, |base, _, item, _, id| {
        index
            .get_mut(base)
            .unwrap()
            .entry(id)
            .or_default()
            .extend(item.subtypes.iter().cloned());
    });
    index
}

pub(in crate::registry) fn visit_swaps(
    db: &dyn Database,
    project: Project,
    definitions: &crate::Definitions,
    mut visit: impl FnMut(&str, &pdx_rules::RegistryKind, &crate::Item, Entry, String),
) {
    // Named swaps can also be referenced by their base kind.
    for &(base, kind) in &rule_tables(db, project).borrow_dependent().swaps {
        let Some(ids) = definitions.index.get(base) else {
            continue;
        };
        for item in ids.values().flatten() {
            let Some(parent) = Entry::cast(item.syntax()) else {
                continue;
            };
            for entry in plain::definition_entries(kind, vec![parent]) {
                let Some(key) = entry.key() else { continue };
                let key = plain::text(key.syntax());
                if plain::matches_key(kind, &key)
                    && let Some(body) = entry.value().and_then(plain::block)
                    && let Some(id) = plain::id(kind, &key, body.entries())
                {
                    visit(base, kind, item, entry, id);
                }
            }
        }
    }
}

pub(super) fn matches_subtype(types: &BTreeSet<String>, subtype: Option<&str>) -> bool {
    subtype.is_none_or(|s| types.contains(s))
}

pub(super) fn inner_id<'a>(text: &'a str, prefix: &str, suffix: &str) -> Option<&'a str> {
    text.strip_prefix(prefix)?.strip_suffix(suffix)
}

// Snippets build IDs from a value, unlike pre_<kind>_suf which extracts
// an ID from the spelling in the file.
pub(super) fn sprite_patterns(expr: &Expression) -> Option<&str> {
    if let Expression::Template {
        prefix,
        reference,
        suffix,
    } = expr
        && prefix.is_empty()
        && matches!(reference.as_ref(), Expression::Kind {name, subtype: None} if name == "sprite")
    {
        return suffix.strip_prefix('|').filter(|s| s.contains('$'));
    }
    None
}

pub(super) struct Missing {
    pub span: Span,
    pub id: String,
    expected: Expected,
}

impl Missing {
    // A scope link establishes the script category. Unmatched command names
    // and display text can still be guesses in an open clause.
    pub(super) fn is_typed_reference(&self) -> bool {
        matches!(
            self.expected,
            Expected::File | Expected::Enum(_) | Expected::Definition { category: None, .. }
        )
    }

    pub(super) fn code(&self) -> crate::Code {
        match self.expected {
            Expected::File => crate::Code::MissingFile,
            _ => crate::Code::UnknownReference,
        }
    }
}

enum Expected {
    File,
    Definition {
        name: String,
        subtype: Option<String>,
        category: Option<String>,
    },
    Enum(String),
    Localization,
}

pub(super) fn known(
    indexes: &[&Index],
    libraries: &super::scripts::Libraries,
    kind: &str,
    subtype: Option<&str>,
    id: &str,
) -> bool {
    indexes.iter().any(|index| {
        index
            .get(kind)
            .and_then(|ids| ids.get(id))
            .is_some_and(|types| matches_subtype(types, subtype))
    }) || (super::scripts::is_script(kind) && libraries.get(kind, id).is_some())
}

pub(super) fn checks_kind(rules: &pdx_rules::Rules, name: &str) -> bool {
    if name == "modifier" {
        return false;
    }
    rules
        .kinds
        .get(name)
        .is_some_and(|kind| super::asset_checks::is_kind(name) || !crate::is_asset_kind(kind))
}

pub(super) fn is_file(expr: &Expression) -> bool {
    matches!(
        expr,
        Expression::Filepath(_) | Expression::Filename(_) | Expression::Icon(_)
    )
}

impl Checker<'_> {
    pub(super) fn event_rule(&self, rule: &Rule) -> bool {
        self.event_names.is_some()
            && matches!(&resolve(self.rules, rule).value,
                RuleValue::Scalar(Expression::Kind { name, .. }) if name == "event")
    }

    fn reference_origin(&self, span: Span) -> crate::Origin {
        if self.navigation {
            self.item.author_origin(span)
        } else {
            self.item.origin_at(span)
        }
    }

    pub(super) fn reference_key(&self, expr: &Expression) -> bool {
        match expr {
            Expression::Value(_) | Expression::ValueSet(_) => true,
            Expression::Kind { name, .. } => {
                !super::scripts::is_script(name) && checks_kind(self.rules, name)
            }
            Expression::Enum(name) => self.enums.contains_key(name.as_str()),
            Expression::ValuePair { target, .. } => {
                matches!(target.as_ref(), Expression::Kind {name, ..} if name == "sprite")
            }
            Expression::Template { reference, .. } => self.reference_key(reference),
            _ => false,
        }
    }

    pub(super) fn entry_references(
        &mut self,
        entry: &Entry,
        rule: &Rule,
        forms: &[&Rule],
        inline: bool,
    ) {
        if let Some(expr) = &rule.key
            && let Some(key) = entry.key()
            && let Some(error) = self.check_reference(rule, expr, key.syntax(), &[])
        {
            self.report_missing(self.severity(rule, false), error);
        }
        if let Some(Value::Scalar(value)) = entry.value() {
            self.target_value(value.syntax(), forms);
        }
        // Only a selected inline translation replaces the value with a generated
        // key. Quoted IDs, list members and native script arguments stay literal.
        if inline {
            return;
        }
        if self.navigation
            && let Some(Value::Scalar(value)) = entry.value()
        {
            self.ambiguous_forms(forms, value.syntax());
        }
        // A design can be a localization key, a definition or a scope. A value
        // that reads as a scope needs neither a key nor a definition.
        if forms.len() > 1
            && forms.iter().any(|r| {
                matches!(
                    resolve(self.rules, r).value,
                    RuleValue::Scalar(
                        Expression::Localisation
                            | Expression::LocalisationTemplate(_)
                            | Expression::LocalisationInline
                            | Expression::LocalisationSynced
                    )
                )
            })
            && forms.iter().any(|r| {
                matches!(
                    resolve(self.rules, r).value,
                    RuleValue::Scalar(
                        Expression::Scope(_) | Expression::ScopeGroup(_) | Expression::ScopeField
                    )
                )
            })
        {
            return;
        }
        // A reader can also accept a definition, e.g. has_star_flag accepts
        // a precursor. A known alternative makes this a poor mutation site.
        if let RuleValue::Scalar(expr) = &resolve(self.rules, rule).value
            && let Some(Value::Scalar(value)) = entry.value()
            && !forms
                .iter()
                .any(|form| match (expr, &resolve(self.rules, form).value) {
                    (
                        Expression::Enum(_)
                        | Expression::Value(_)
                        | Expression::Localisation
                        | Expression::LocalisationTemplate(_)
                        | Expression::LocalisationSynced
                        | Expression::LocalisationInline,
                        RuleValue::Scalar(Expression::Scalar),
                    )
                    | (Expression::Kind { .. }, RuleValue::Scalar(Expression::Scalar)) => true,
                    (Expression::Kind { .. }, RuleValue::Scalar(other))
                        if self.mutations && is_file(other) =>
                    {
                        true
                    }
                    (
                        Expression::Value(_),
                        RuleValue::Scalar(Expression::Kind { name, subtype }),
                    ) => self.known(name, subtype.as_deref(), &plain::text(value.syntax())),
                    _ => false,
                })
            && let Some(error) = self.check_reference(rule, expr, value.syntax(), forms)
        {
            self.report_missing(self.severity(rule, false), error);
        }
    }

    // Arbitrary strings cannot test absence in the mutation run. A known
    // asset still needs its files checked when no specific form fits.
    pub(super) fn optional_asset(&mut self, forms: &[&Rule], node: &SyntaxNode) {
        let expressions = || {
            forms
                .iter()
                .filter_map(|form| match &resolve(self.rules, form).value {
                    RuleValue::Scalar(expr) => Some(expr),
                    _ => None,
                })
        };
        if !expressions().any(|e| matches!(e, Expression::Scalar)) {
            return;
        }
        let Some((kind, subtype)) = expressions().find_map(|e| match e {
            Expression::Kind { name, subtype } if super::asset_checks::is_kind(name) => {
                Some((name, subtype.as_deref()))
            }
            _ => None,
        }) else {
            return;
        };
        let text = node.to_string();
        let id = text.trim_matches('"');
        if !self.known(kind, subtype, id)
            || expressions().any(|e| match e {
                Expression::Localisation => {
                    self.localization.is_some_and(|l| l.missing(id).is_none())
                }
                Expression::Kind { name, subtype } if name != kind => {
                    self.known(name, subtype.as_deref(), id)
                }
                Expression::Literal(literal) => literal.eq_ignore_ascii_case(id),
                _ => false,
            })
        {
            return;
        }
        let start = usize::from(node.text_range().start()) + usize::from(text.starts_with('"'));
        self.record(
            expected_kind(kind, subtype),
            id,
            start,
            ReferenceFamily::Definition,
        );
    }

    fn report_missing(&mut self, severity: Severity, error: Missing) {
        let severity = match &error.expected {
            Expected::Localization | Expected::File => Severity::Error,
            Expected::Definition { name, .. } if super::asset_checks::is_kind(name) => {
                Severity::Error
            }
            Expected::Definition { name, .. }
                if name == "event"
                    && self.event_names.is_some()
                    && crate::registry::event_names::is_name(&error.id) =>
            {
                Severity::Error
            }
            _ => severity,
        };
        self.out.push(super::Problem {
            severity,
            details: super::Details::Reference(error),
        });
    }

    pub(super) fn known(&self, name: &str, subtype: Option<&str>, id: &str) -> bool {
        let id = if name == "event" {
            self.event_names
                .and_then(|names| names.get(id))
                .map_or(id, String::as_str)
        } else {
            id
        };
        known(self.indexes, self.libraries, name, subtype, id)
    }

    // Navigation can choose a winning alternative or omit a scalar altogether.
    // Neither is sufficient evidence for changing a token with two meanings.
    fn ambiguous_forms(&mut self, forms: &[&Rule], node: &SyntaxNode) {
        if forms.len() < 2 {
            return;
        }
        let id = plain::text(node);
        let mut kinds = BTreeSet::new();
        let mut other = false;
        for form in forms {
            let RuleValue::Scalar(expr) = &resolve(self.rules, form).value else {
                continue;
            };
            match expr {
                Expression::Kind { name, subtype } if self.known(name, subtype.as_deref(), &id) => {
                    kinds.insert(name.as_str());
                }
                Expression::Value(name) => {
                    kinds.insert(name.as_str());
                }
                Expression::Localisation
                | Expression::LocalisationInline
                | Expression::LocalisationSynced => {
                    kinds.insert(crate::localization::KEY);
                }
                Expression::Scalar | Expression::Filepath(_) | Expression::Icon(_) => other = true,
                Expression::Literal(word) if word.eq_ignore_ascii_case(&id) => other = true,
                Expression::Scope(_) | Expression::ScopeGroup(_) | Expression::ScopeField
                    if crate::scope::parse(&self.rules.scopes, &id).is_some() =>
                {
                    other = true
                }
                _ => {}
            }
        }
        // The value-set checker resolves flag alternatives using THIS.
        if other || (kinds.len() > 1 && !kinds.iter().all(|kind| kind.ends_with("_flag"))) {
            self.ambiguous
                .extend(kinds.into_iter().map(|kind| (kind.to_owned(), id.clone())));
        }
    }

    pub(super) fn bare_value(&mut self, rules: &[&Rule], node: &SyntaxNode) {
        if self.navigation {
            self.ambiguous_forms(rules, node);
        }
        if let [rule] = rules {
            self.scope_value(rule, node, true);
            self.target_entry(node, rule);
        }
        let scripted = self.variable_at(node).is_some();
        let event = rules.iter().any(|r| self.event_rule(r));
        if !scripted && !self.complete && !event {
            return;
        }
        let value = Value::Scalar(Scalar::cast(node.clone()).unwrap());
        if scripted && !event {
            if !rules.iter().any(|rule| self.accepts_form(rule, &value)) {
                self.invalid_value(rules, node.text_range().into());
            }
            return;
        }
        self.target_value(node, rules);
        let mut first = None;
        for rule in rules {
            let form = &resolve(self.rules, rule).value;
            if let RuleValue::Scalar(expr) = form
                && self.accepts_form(rule, &value)
            {
                let Some(error) = self.check_reference(rule, expr, node, rules) else {
                    return;
                };
                first.get_or_insert((*rule, error));
            }
        }
        if let Some((rule, error)) = first {
            self.report_missing(self.severity(rule, false), error);
        }
    }

    fn check_file(
        &mut self,
        expr: &Expression,
        node: &SyntaxNode,
        isolated: bool,
    ) -> Option<Missing> {
        let raw = node.to_string();
        let id = raw.trim_matches('"');
        if values::deferred(id) || self.variable_at(node).is_some() {
            return None;
        }
        let path = match expr {
            Expression::Filepath(None) => id.to_owned(),
            // The expander also sees calls outside definition bodies.
            Expression::Filepath(Some(spec))
                if spec == "common/inline_scripts/,.txt"
                    && node.ancestors().filter_map(Entry::cast).take(2).any(|e| {
                        e.key()
                            .is_some_and(|k| plain::text(k.syntax()) == "inline_script")
                    }) =>
            {
                return None;
            }
            Expression::Filepath(Some(spec)) if spec == "./" => {
                let source = std::path::Path::new(self.declaration_path);
                source
                    .parent()
                    .unwrap_or(std::path::Path::new(""))
                    .join(id)
                    .to_string_lossy()
                    .replace('\\', "/")
            }
            Expression::Filepath(Some(spec)) => {
                let (prefix, suffix) = spec.split_once(',').unwrap_or((spec, ""));
                let prefix = prefix.strip_prefix("./").unwrap_or(prefix);
                format!("{prefix}{id}{suffix}")
            }
            Expression::Filename(dir) => format!("{}/{id}", dir.trim_end_matches('/')),
            Expression::Icon(dir) => format!("{}/{id}.dds", dir.trim_end_matches('/')),
            _ => unreachable!(),
        };
        let start = usize::from(node.text_range().start()) + usize::from(raw.starts_with('"'));
        if self.asset_links.contains(&(start..start + id.len())) {
            return None;
        }
        let found = match expr {
            Expression::Filename(dir) if !id.contains(['/', '\\']) => {
                let names = super::asset_checks::file_names(self.db, self.project, dir.clone());
                super::asset_checks::texture_exists(id, |name| {
                    names.contains(&name.to_ascii_lowercase())
                })
            }
            _ => super::asset_checks::texture_exists(&path, |name| {
                self.project.has_file(self.db, name)
            }),
        };
        if !found {
            return Some(Missing {
                span: start..start + id.len(),
                id: path,
                expected: Expected::File,
            });
        }
        if self.navigation && !id.is_empty() {
            // Keep the expanded path for editor queries, but anchor it to the
            // author's spelling. An icon rule may add both a folder and .dds.
            let origin = self.reference_origin(start..start + id.len());
            if let Some(sites) = &mut self.sites {
                sites.push(crate::ResolvedReference {
                    family: ReferenceFamily::FileName,
                    expected: "file".into(),
                    id: path,
                    origin,
                });
            }
        } else if self.mutations && isolated && !id.is_empty() {
            self.record("file".into(), id, start, ReferenceFamily::FileName);
        }
        None
    }

    fn check_reference(
        &mut self,
        rule: &Rule,
        expr: &Expression,
        node: &SyntaxNode,
        forms: &[&Rule],
    ) -> Option<Missing> {
        let expr = match expr {
            Expression::Alias { key, .. } => key.as_ref(),
            other => other,
        };
        if let Expression::Kind { name, subtype } = expr
            && name == "event"
            && let Some(names) = self.event_names
        {
            if let Some((value, span)) = self.event_name(node) {
                if !self.known(name, subtype.as_deref(), &value) {
                    return Some(Missing {
                        span,
                        id: value,
                        expected: Expected::Definition {
                            name: name.clone(),
                            subtype: subtype.clone(),
                            category: None,
                        },
                    });
                }
                if let Some(id) = names.get(&value) {
                    let origin = self.item.author_origin(span);
                    if self.navigation
                        && let Some(sites) = &mut self.sites
                    {
                        sites.push(crate::ResolvedReference {
                            family: ReferenceFamily::Definition,
                            expected: expected_kind(name, subtype.as_deref()),
                            id: id.clone(),
                            origin,
                        });
                    } else {
                        self.event_edits.push((origin.source, id.clone()));
                    }
                    return None;
                }
            }
            // Numeric and namespaced IDs may come from the missing game files.
            if !self.complete {
                return None;
            }
        }
        let localization = matches!(
            expr,
            Expression::Localisation
                | Expression::LocalisationTemplate(_)
                | Expression::LocalisationSynced
                | Expression::LocalisationInline
        );
        // Only values use the localization forms. A rule key can also have
        // this spelling, but key checks receive no value alternatives.
        if localization && !forms.is_empty() {
            let lookup = self.localization?;
            let raw = node.to_string();
            let quoted = raw.starts_with('"');
            let id = raw.trim_matches('"');
            let start = usize::from(node.text_range().start()) + usize::from(quoted);
            if id.is_empty()
                || values::deferred(id)
                || (matches!(expr, Expression::LocalisationInline) && is_bracket_command(id))
            {
                return None;
            }
            let span = start..start + id.len();
            let key = match expr {
                Expression::LocalisationTemplate(pattern) => pattern.replace('$', id),
                _ => id.to_owned(),
            };
            if self.navigation
                && let Some(sites) = &mut self.sites
            {
                sites.push(crate::ResolvedReference {
                    family: ReferenceFamily::Localization,
                    expected: crate::localization::KEY.into(),
                    id: key,
                    origin: self.item.author_origin(span),
                });
                return None;
            }
            match lookup.missing(&key) {
                Some(crate::Code::UnknownReference) => {
                    return Some(Missing {
                        span,
                        id: key,
                        expected: Expected::Localization,
                    });
                }
                Some(code) => self.report(
                    span,
                    code,
                    Severity::Warning,
                    lookup.arguments(&key, false),
                    vec![],
                ),
                // A component set's key also declares its ID. Renaming it
                // would change both the declaration and its inferred keys. A
                // template's value is only a part of its key.
                None if self.mutations
                    && !matches!(expr, Expression::LocalisationTemplate(_))
                    && !self.name_field.is_some_and(|field| {
                        node.parent()
                            .and_then(Entry::cast)
                            .and_then(|e| e.key())
                            .is_some_and(|k| plain::text(k.syntax()).eq_ignore_ascii_case(field))
                    }) =>
                {
                    self.record(
                        crate::localization::KEY.into(),
                        id,
                        start,
                        ReferenceFamily::Localization,
                    )
                }
                None => {}
            }
            return None;
        }
        if !forms.is_empty() && is_file(expr) {
            return self.check_file(expr, node, forms.len() == 1);
        }
        if !self.reference_key(expr) {
            if self.highlights.is_some() && !forms.is_empty() {
                self.highlight_value(node, expr);
            }
            return None;
        }
        let raw = node.to_string();
        let text = raw.trim_matches('"');
        // Only the part before @ names a script-set value.
        let named = match (expr, text.split_once('@')) {
            (Expression::Value(_) | Expression::ValueSet(_), Some((name, _)))
                if !name.is_empty() =>
            {
                name
            }
            _ => text,
        };
        if values::deferred(named) {
            return None;
        }
        let mut start = usize::from(node.text_range().start()) + usize::from(raw.starts_with('"'));
        if let Some(patterns) = sprite_patterns(expr) {
            let span = start..start + text.len();
            let mut missing = None;
            for pattern in patterns.split(',') {
                let id = pattern.replace('$', text);
                if !self.known("sprite", None, &id) {
                    missing.get_or_insert(Missing {
                        span: span.clone(),
                        id,
                        expected: Expected::Definition {
                            name: "sprite".into(),
                            subtype: None,
                            category: None,
                        },
                    });
                    continue;
                }
                if !self.mutations || self.navigation {
                    let origin = self.reference_origin(span.clone());
                    if let Some(uses) = &mut self.sites {
                        uses.push(crate::ResolvedReference {
                            family: ReferenceFamily::Definition,
                            expected: "sprite".into(),
                            id,
                            origin,
                        });
                    }
                }
            }
            return missing;
        }
        let (expr, id) = match expr {
            Expression::ValuePair { target, .. } => {
                let (key, id) = text.split_once(':')?;
                start += key.len() + 1;
                (target.as_ref(), id)
            }
            Expression::Template {
                prefix,
                reference,
                suffix,
            } => {
                let id = inner_id(text, prefix, suffix)?;
                start += prefix.len();
                (reference.as_ref(), id)
            }
            _ => (expr, text),
        };
        match expr {
            Expression::Value(set) | Expression::ValueSet(set) => {
                if matches!(expr, Expression::Value(_)) && self.other_form_fits(forms, text) {
                    return None;
                }
                if self.highlights.is_some() {
                    self.highlight_owner(id, start);
                }
                if !matches!(set.as_str(), "event_target" | "global_event_target") {
                    let name = id.split('@').next().unwrap();
                    // Value readers all match by shape. Membership can only
                    // distinguish them after later setters have been seen.
                    let mut alternatives = Vec::new();
                    for form in forms {
                        let other = match (expr, &resolve(self.rules, form).value) {
                            (Expression::Value(_), RuleValue::Scalar(Expression::Value(other)))
                            | (
                                Expression::ValueSet(_),
                                RuleValue::Scalar(Expression::ValueSet(other)),
                            ) if other != set => other,
                            _ => continue,
                        };
                        if matches!(other.as_str(), "event_target" | "global_event_target") {
                            return None;
                        }
                        alternatives.push(other.clone());
                    }
                    self.names.push(super::names::Occurrence {
                        target: None,
                        scoped_flag: super::names::scoped_flag(
                            set,
                            &alternatives,
                            &self.scope.this.ty,
                            &self.rules.scopes,
                        ),
                        alternatives,
                        set: set.clone(),
                        name: name.into(),
                        write: matches!(expr, Expression::ValueSet(_)),
                        missing_severity: Some(if super::names::can_stay_unset(set) {
                            self.severity(rule, false).at_most_warning()
                        } else {
                            // Other names are errors even on warning-level aliases (PDX-85).
                            Severity::Error
                        }),
                        origin: self.reference_origin(start..start + name.len()),
                    });
                }
                None
            }
            Expression::Kind { name, subtype } => {
                self.lookup(name, subtype.as_deref(), id, start, None)
            }
            Expression::Enum(name) => {
                let members = self.enums.get(name.as_str())?;
                if members.contains_key(&id.to_ascii_lowercase()) {
                    self.record(name.clone(), id, start, ReferenceFamily::ComplexEnum);
                    return None;
                }
                Some(Missing {
                    span: start..start + id.len(),
                    id: id.into(),
                    expected: Expected::Enum(name.clone()),
                })
            }
            _ => None,
        }
    }

    // Value readers accept any name. A literal or scope link in another form
    // identifies the value without a setter.
    fn other_form_fits(&self, forms: &[&Rule], text: &str) -> bool {
        forms
            .iter()
            .any(|form| match &resolve(self.rules, form).value {
                RuleValue::Scalar(Expression::Literal(word)) => word.eq_ignore_ascii_case(text),
                RuleValue::Scalar(
                    Expression::Scope(_) | Expression::ScopeGroup(_) | Expression::ScopeField,
                ) => crate::scope::parse(&self.rules.scopes, text).is_some(),
                _ => false,
            })
    }

    fn record(&mut self, expected: String, id: &str, start: usize, family: ReferenceFamily) {
        if !self.mutations && family != ReferenceFamily::Definition {
            return;
        }
        let origin = self.reference_origin(start..start + id.len());
        if let Some(sites) = &mut self.sites {
            sites.push(crate::ResolvedReference {
                family,
                expected,
                id: id.into(),
                origin,
            });
        }
    }

    pub(super) fn scripted_call(
        &mut self,
        name: &str,
        category: &str,
        id: &str,
        node: &SyntaxNode,
    ) {
        let start =
            usize::from(node.text_range().start()) + usize::from(node.to_string().starts_with('"'));
        if let Some(error) = self.lookup(name, None, id, start, Some(category)) {
            self.report_missing(Severity::Error, error);
        }
    }

    fn lookup(
        &mut self,
        name: &str,
        subtype: Option<&str>,
        id: &str,
        start: usize,
        category: Option<&str>,
    ) -> Option<Missing> {
        if self.known(name, subtype, id) {
            if self.mutations || self.navigation || super::asset_checks::is_kind(name) {
                self.record(
                    expected_kind(name, subtype),
                    id,
                    start,
                    ReferenceFamily::Definition,
                );
            }
            return None;
        }
        Some(Missing {
            span: start..start + id.len(),
            id: id.into(),
            expected: Expected::Definition {
                name: name.into(),
                subtype: subtype.map(str::to_owned),
                category: category.map(str::to_owned),
            },
        })
    }

    pub(super) fn reference_arguments(&self, missing: Missing) -> Vec<Argument> {
        let id = &missing.id;
        match missing.expected {
            Expected::File => vec![Argument::Id(missing.id)],
            Expected::Localization => self.localization.unwrap().arguments(id, true),
            Expected::Enum(name) => enum_arguments(&self.enums[&name], &name, id),
            Expected::Definition {
                name,
                subtype,
                category,
            } => definition_arguments(
                self.rules,
                self.indexes,
                category.as_deref().and_then(|c| self.aliases.get(c)),
                id,
                &name,
                subtype.as_deref(),
            ),
        }
    }
}

pub(super) fn enum_arguments(
    members: &BTreeMap<String, String>,
    name: &str,
    id: &str,
) -> Vec<Argument> {
    let folded = id.to_ascii_lowercase();
    let suggestion = members
        .iter()
        .filter_map(|(key, member)| Some((crate::suggestions::distance(&folded, key)?, member)))
        .min();
    let mut arguments = vec![Argument::Id(id.into()), Argument::ExpectedKind(name.into())];
    if let Some((_, member)) = suggestion {
        arguments.push(Argument::SuggestedId(member.clone()));
    }
    arguments
}

pub(super) fn definition_arguments(
    rules: &pdx_rules::Rules,
    indexes: &[&Index],
    aliases: Option<&super::Aliases>,
    id: &str,
    name: &str,
    subtype: Option<&str>,
) -> Vec<Argument> {
    let mut arguments = vec![
        Argument::Id(id.into()),
        Argument::ExpectedKind(expected_kind(name, subtype)),
    ];
    // An empty asset name cannot refer to an anonymous declaration.
    if id.is_empty() && super::asset_checks::is_kind(name) {
        return arguments;
    }
    if let Some(other) = indexes
        .iter()
        .flat_map(|index| index.iter())
        .filter(|(other, ids)| other.as_str() != name && ids.contains_key(id))
        // Unchecked asset names can coincide with ordinary game IDs.
        .filter(|(other, _)| !rules.kinds.get(*other).is_some_and(crate::is_asset_kind))
        .map(|(kind, _)| kind)
        .min_by_key(|kind| {
            (
                aliases.is_some()
                    && !matches!(kind.as_str(), "scripted_trigger" | "scripted_effect"),
                *kind,
            )
        })
    {
        arguments.push(Argument::ActualKind(other.clone()));
    }
    let candidates = indexes
        .iter()
        .filter_map(|index| index.get(name))
        .flatten()
        .filter(|(_, types)| matches_subtype(types, subtype))
        .map(|(candidate, _)| candidate)
        .chain(
            aliases
                .into_iter()
                .flat_map(|aliases| aliases.literal.keys()),
        );
    if let Some(suggestion) = crate::suggestions::nearest(id, candidates) {
        arguments.push(Argument::SuggestedId(suggestion.clone()));
    }
    arguments
}

pub(super) fn expected_kind(name: &str, subtype: Option<&str>) -> String {
    subtype.map_or_else(|| name.to_owned(), |s| format!("{name}.{s}"))
}

fn is_bracket_command(text: &str) -> bool {
    text.strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
        .is_some_and(|command| !command.is_empty() && !command.contains(['[', ']']))
}
