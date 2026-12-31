//! Inspect source and insertion points with the same declaration and rule traversal as checking.
mod declarations;
pub use declarations::CompletionForm;
mod fixes;
pub use fixes::{FieldFix, field_fixes};
mod hover;
mod scoped;
pub use hover::{Hover, ScopeHint, hover, scope_hints};

use super::{Aliases, Block, Span, analysis, asset_identity, plain, references, resolve, scripts};
use crate::{
    File, ParameterType, Project, registry,
    scope::{Context, ScopeType},
};
use pdx_rules::{Expression, Rule, RuleValue, Rules};
use pdxscript::script::syntax::{Entry, Kind, SyntaxNode};
use salsa::Database;
use scoped::Request;
use std::collections::{BTreeMap, BTreeSet};

/// One replacement in the current source, with its game kind or rule context.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Completion {
    /// Suggested spelling without surrounding quotes.
    pub label: String,
    /// Optional declaration structure for editors with snippet support.
    pub form: CompletionForm,
    /// Distinguishes identical spellings in different contexts.
    pub detail: String,
    /// Half-open UTF-8 byte range, excluding quote and substitution delimiters.
    pub range: Span,
    /// The asset behind this suggestion, before it is written into the document.
    pub image: Option<CompletionImage>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CompletionImage {
    Sprite {
        name: String,
        subtype: Option<String>,
    },
    Texture(String),
}

/// Complete a project file at a UTF-8 byte offset. A temporary parse gives empty
/// slots a token without changing the file, its exported names or any diagnostics.
#[salsa::tracked(returns(ref), lru = 4)]
pub fn completions(
    db: &dyn Database,
    project: Project,
    file: File,
    offset: usize,
) -> Vec<Completion> {
    let source = file.text(db);
    let path = file.path(db);
    if !source.is_char_boundary(offset) || crate::outside_build(db, project, file) {
        return vec![];
    }
    let mut cursor = Cursor::default();
    if pdx_localization::is_localization(path) {
        let catalog = pdx_localization::read(path, source);
        let Some(span) = catalog
            .entries
            .iter()
            .find_map(|entry| substitution(source, entry.text_range.clone(), offset))
        else {
            return vec![];
        };
        cursor.translations(db, project, true, None);
        return cursor.finish(span);
    }

    let Some((token, quoted)) = token_at(db, file, offset) else {
        return vec![];
    };
    let mut range = token.clone();
    if quoted {
        range.start += 1;
        if source[range.clone()].ends_with('"') {
            range.end -= 1;
        }
        if offset < range.start
            || offset > range.end
            || source[range.clone()].contains(['\n', '\r'])
        {
            return vec![];
        }
        cursor.inline = crate::engine::is_augmented(path);
        cursor.substitution = substitution(source, range.clone(), offset);
        cursor.quoted = true;
    }

    cursor.marker = "__pdx_cursor__".into();
    while source.contains(&cursor.marker) {
        cursor.marker.push_str(&cursor.marker.clone());
    }
    let mut text = source.to_string();
    let augmented = !quoted && crate::engine::is_augmented(path);
    text.replace_range(token, &cursor.marker);
    let tree = pdxscript::script::parse_syntax(&text, crate::engine::mode(path));
    if augmented
        && let Some(items) = declarations::complete(
            project.rules(db),
            source,
            range.clone(),
            offset,
            &tree.syntax(),
            &cursor.marker,
        )
    {
        return items;
    }
    let part = registry::collect_definitions(db, project, file, &text, &tree);
    for (kind, ids) in &part.definitions.index {
        if crate::is_asset_kind(&project.rules(db).kinds[kind]) {
            for item in ids.values().flatten() {
                registry::assets::visit_references(kind, item, |reference, _| {
                    if let Some((expected, id)) = asset_identity(&reference)
                        && id == cursor.marker
                    {
                        cursor.types.insert(ParameterType::Id(expected.into()));
                    }
                });
            }
        }
    }
    analysis::inspect_cursor(db, project, file, &part, &mut cursor);
    if let Some(span) = cursor.substitution.take() {
        if cursor.localized {
            cursor.translations(db, project, true, None);
        }
        return cursor.finish(span);
    }
    let edit = cursor.selector_edit(&source[range.clone()], offset - range.start);
    if let Some(edit) = &edit {
        // Only a selector step fits inside a path. Other offers replace the whole token.
        range = range.start + edit.range.start..range.start + edit.range.end;
        cursor.offers.clear();
    } else {
        cursor.candidates(db, project, &source[range.start..offset]);
    }
    cursor.scoped_candidates(db, project, edit.as_ref());
    cursor.finish(range)
}

fn token_at(db: &dyn Database, file: File, offset: usize) -> Option<(Span, bool)> {
    let tree = crate::parse(db, file).syntax();
    for token in tree.token_at_offset(u32::try_from(offset).ok()?.into()) {
        let range: Span = token.text_range().into();
        match token.kind() {
            Kind::Comment if offset > range.start => return None,
            Kind::Quoted if offset > range.start => return Some((range, true)),
            Kind::Unknown if token.text().starts_with('"') && offset > range.start => {
                let end = token
                    .text()
                    .find(['\r', '\n'])
                    .map_or(range.end, |i| range.start + i);
                return (offset <= end).then_some((range.start..end, true));
            }
            Kind::Word | Kind::Name | Kind::ScriptedTrigger | Kind::ScriptedEffect => {
                return Some((range, false));
            }
            Kind::Whitespace | Kind::Bom => (),
            _ if range.start < offset && offset < range.end => return None,
            _ => (),
        }
    }
    Some((offset..offset, false))
}

fn substitution(source: &str, span: Span, offset: usize) -> Option<Span> {
    if offset < span.start || offset > span.end {
        return None;
    }
    let before = &source[span.start..offset];
    if before.matches('$').count().is_multiple_of(2) {
        return None;
    }
    let start = span.start + before.rfind('$')? + 1;
    let end = source[start..span.end]
        .find(['$', '|'])
        .map_or(span.end, |i| start + i);
    let name = &source[start..end];
    (offset <= end && (name.is_empty() || pdx_localization::is_reference_key(name)))
        .then_some(start..end)
}

#[derive(Default)]
pub(super) struct Cursor {
    marker: String,
    pub(super) hover: Option<crate::Location>,
    descriptions: BTreeSet<String>,
    fix_path: Option<std::sync::Arc<std::path::Path>>,
    fixes: Vec<FieldFix>,
    hint_path: Option<std::sync::Arc<std::path::Path>>,
    hints: BTreeMap<usize, Option<String>>,
    scoped: Vec<Request>,
    quoted: bool,
    inline: bool,
    localized: bool,
    substitution: Option<Span>,
    offers: BTreeMap<(String, String), Option<CompletionImage>>,
    types: BTreeSet<ParameterType>,
    references: Vec<Expression>,
    pub(super) target_names: bool,
    pub(super) reachable: BTreeMap<String, ScopeType>,
}

impl Cursor {
    pub(super) fn fresh(&self) -> Self {
        Self {
            marker: self.marker.clone(),
            hover: self.hover.clone(),
            fix_path: self.fix_path.clone(),
            hint_path: self.hint_path.clone(),
            quoted: self.quoted,
            inline: self.inline,
            substitution: self.substitution.clone(),
            ..Default::default()
        }
    }

    pub(super) fn consider_form(&mut self, other: Self, rank: Option<std::cmp::Ordering>) {
        use std::cmp::Ordering::*;
        match rank {
            None => *self = other,
            // Fewer missing fields makes a better diagnostic, but does not
            // prove which form an author intended. All forms must agree.
            Some(_) if self.fix_path.is_some() => {
                self.fixes.retain(|fix| other.fixes.contains(fix));
            }
            Some(Less) => *self = other,
            Some(Equal) if self.hint_path.is_some() => {
                self.hints
                    .retain(|offset, label| other.hints.get(offset) == Some(label));
            }
            Some(Equal) => self.merge(other),
            Some(Greater) => (),
        }
    }

    pub(super) fn merge(&mut self, other: Self) {
        self.fixes.extend(other.fixes);
        self.descriptions.extend(other.descriptions);
        for (offset, label) in other.hints {
            self.record_hint(offset, label);
        }
        self.localized |= other.localized;
        self.target_names |= other.target_names;
        self.scoped.extend(other.scoped);
        self.offers.extend(other.offers);
        self.types.extend(other.types);
        self.references.extend(other.references);
    }

    pub(super) fn inspecting_source(&self) -> bool {
        self.hover.is_some() || self.hint_path.is_some() || self.fix_path.is_some()
    }

    pub(super) fn inspects_forms(&self, item: &crate::Item, entry: &Entry) -> bool {
        if self.hint_path.is_some() || self.fix_path.is_some() {
            return entry.value().and_then(plain::block).is_some();
        }
        self.inside(item, entry)
    }

    pub(super) fn inside(&self, item: &crate::Item, entry: &Entry) -> bool {
        if self.hint_path.is_some() || self.fix_path.is_some() {
            return false;
        }
        if let Some(target) = &self.hover {
            let source = item
                .author_origin(entry.syntax().text_range().into())
                .source;
            return source.path == target.path && source.range.contains(&target.range.start);
        }
        entry.syntax().descendants_with_tokens().any(|element| {
            element
                .as_token()
                .is_some_and(|token| token.text() == self.marker)
        })
    }

    pub(super) fn at(&self, node: &SyntaxNode) -> bool {
        !self.inspecting_source() && node.text() == self.marker.as_str()
    }

    pub(super) fn offer(&mut self, label: &str, kind: &str) {
        self.offer_with_image(label, kind, None);
    }

    fn offer_with_image(&mut self, label: &str, kind: &str, image: Option<CompletionImage>) {
        if !label.is_empty() && !label.contains(['\r', '\n']) {
            self.offers
                .entry((label.into(), kind.into()))
                .and_modify(|current| {
                    // Two sprite patterns can generate the same insertion text.
                    if *current != image {
                        *current = None;
                    }
                })
                .or_insert(image);
        }
    }

    fn finish(self, range: Span) -> Vec<Completion> {
        self.offers
            .into_iter()
            .map(|((label, detail), image)| Completion {
                label,
                image,
                form: CompletionForm::Word,
                detail,
                range: range.clone(),
            })
            .collect()
    }

    pub(super) fn forms(&mut self, rules: &Rules, forms: &[&Rule], scope: &Context) {
        for rule in forms {
            if let RuleValue::Scalar(expr) = &resolve(rules, rule).value {
                self.expression(rules, expr, "literal", scope);
            }
        }
    }

    fn expression(&mut self, rules: &Rules, expr: &Expression, context: &str, scope: &Context) {
        match expr {
            Expression::Literal(word) => self.offer(word, context),
            Expression::Kind { name, .. } if name == "modifier" => {
                self.request(Request::Modifiers(scope.clone()));
            }
            Expression::Kind { .. }
            | Expression::Enum(_)
            | Expression::Template { .. }
            | Expression::Icon(_)
            | Expression::Filepath(_) => {
                if !self.references.contains(expr) {
                    self.references.push(expr.clone());
                }
            }
            Expression::AliasKeysField(category) => {
                if scripts::kind_for(category).is_some() || category == "modifier" {
                    self.request(Request::Aliases(category.clone(), scope.clone()));
                    return;
                }
                for rule in rules
                    .aliases
                    .get(category)
                    .into_iter()
                    .flat_map(|names| names.values())
                    .flatten()
                {
                    if let Some(Expression::Alias { key, .. }) = &rule.key
                        && let Expression::Literal(name) = key.as_ref()
                    {
                        self.offer(name, category);
                    }
                }
            }
            _ => self.parameter(&scripts::alternatives(rules, std::iter::once(expr)), scope),
        }
    }

    pub(super) fn parameter(&mut self, ty: &ParameterType, scope: &Context) {
        match ty {
            ParameterType::OneOf(options) => {
                for option in options {
                    self.parameter(option, scope);
                }
            }
            ParameterType::Id(kind) if kind == "modifier" => {
                self.request(Request::Modifiers(scope.clone()))
            }
            ParameterType::Scope(expected) => {
                self.request(Request::Links(vec![(scope.clone(), expected.clone())]));
            }
            ParameterType::Name(names) if names.contains("event_target") => {
                self.target_names = true;
                self.types.insert(ty.clone());
            }
            ParameterType::Text
            | ParameterType::LocalizationKey
            | ParameterType::LocalizationTemplate(_) => {
                self.localized = true;
                self.types.insert(ty.clone());
            }
            _ => {
                self.types.insert(ty.clone());
            }
        }
    }

    // Wait until all siblings have contributed to cardinality, including ones
    // after the cursor. The edited key itself was skipped by check_entry.
    pub(super) fn block(
        &mut self,
        block: &Block,
        rules: &Rules,
        aliases: &BTreeMap<&str, Aliases>,
        scope: &Context,
    ) {
        if self.inspecting_source() {
            return;
        }
        let Some(key) = self.key_position(&block.node) else {
            return;
        };
        if !key {
            self.forms(rules, &block.bare, scope);
            if self.quoted {
                return;
            }
        }
        for field in &block.fields {
            if field.alternatives.iter().any(|rule| {
                rule.cardinality
                    .max
                    .is_none_or(|max| field.seen.count < max)
            }) && let Some(expr) = &field.rule.key
            {
                self.expression(rules, expr, "field", scope);
            }
        }
        for &category in &block.categories {
            let Some(index) = aliases.get(category) else {
                continue;
            };
            if scripts::kind_for(category).is_some() {
                self.request(Request::Aliases(category.into(), scope.clone()));
                let scalar = key
                    && block.node.children().filter_map(Entry::cast).any(|entry| {
                        entry.key().is_some_and(|k| self.at(k.syntax()))
                            && matches!(
                                entry.value(),
                                Some(pdxscript::script::syntax::Value::Scalar(_))
                            )
                    });
                if !scalar {
                    self.request(Request::Links(vec![(scope.clone(), ScopeType::Any)]));
                }
                continue;
            }
            for rule in index.literal.values().flatten() {
                if let Some(Expression::Alias { key, .. }) = &rule.key {
                    self.expression(rules, key, category, scope);
                }
            }
            for (expr, _) in &index.computed {
                self.expression(rules, expr, category, scope);
            }
        }
    }

    // A lone scalar can start either a field or a bare list member.
    pub(super) fn key_position(&self, block: &SyntaxNode) -> Option<bool> {
        block.children().find_map(|node| {
            if node.kind() == Kind::Scalar && self.at(&node) {
                return Some(false);
            }
            self.at(Entry::cast(node)?.key()?.syntax()).then_some(true)
        })
    }

    pub(super) fn arguments(
        &mut self,
        entry: &Entry,
        id: &str,
        site: &scripts::Call,
        call: crate::CallableScript<'_>,
        scope: &Context,
    ) {
        let Some(body) = entry.value().and_then(plain::block) else {
            return;
        };
        let key = self.key_position(body.syntax()).is_some();
        let value = body
            .entries()
            .find_map(|arg| self.at(arg.value()?.syntax()).then(|| arg.key()).flatten());
        if !key && value.is_none() {
            return;
        }
        let parameters = &call.signature.parameters;
        if let Some(name) = value {
            let name = plain::text(name.syntax());
            if let Some(param) = parameters.get(&name) {
                if param.ty.reads_scope()
                    && let Some(checks) = call.argument_checks
                {
                    let uses = site.argument_scopes(checks, &name);
                    if !uses.is_empty() {
                        self.request(Request::Links(uses));
                        return;
                    }
                }
                self.parameter(&param.ty, scope);
            }
        } else if !self.quoted {
            let supplied: BTreeSet<_> = body
                .entries()
                .filter_map(|arg| Some(plain::text(arg.key()?.syntax())))
                .collect();
            for name in parameters.keys().filter(|name| !supplied.contains(*name)) {
                self.offer(name, id);
            }
        }
    }

    fn reference(&mut self, db: &dyn Database, project: Project, expr: &Expression) {
        let (inner, prefix, suffix) = match expr {
            Expression::Template {
                reference,
                prefix,
                suffix,
            } => (reference.as_ref(), prefix.as_str(), suffix.as_str()),
            _ => (expr, "", ""),
        };
        match inner {
            Expression::Kind { name, subtype } => {
                let detail = references::expected_kind(name, subtype.as_deref());
                for index in indexes(db, project) {
                    for (id, types) in index.get(name).into_iter().flatten() {
                        if !references::matches_subtype(types, subtype.as_deref()) {
                            continue;
                        }
                        let image = || {
                            (name == "sprite").then(|| CompletionImage::Sprite {
                                name: id.clone(),
                                subtype: subtype.clone(),
                            })
                        };
                        if let Some(patterns) = references::sprite_patterns(expr) {
                            for pattern in patterns.split(',') {
                                if let Some(value) = template_value(pattern, id) {
                                    self.offer_with_image(value, &detail, image());
                                }
                            }
                        } else {
                            self.offer_with_image(
                                &format!("{prefix}{id}{suffix}"),
                                &detail,
                                image(),
                            );
                        }
                    }
                }
            }
            Expression::Enum(name) => {
                for member in enum_members(db, project, name) {
                    self.offer(&format!("{prefix}{member}{suffix}"), name);
                }
            }
            _ => (),
        }
    }

    fn image_files(&mut self, db: &dyn Database, project: Project, expr: &Expression, typed: &str) {
        let icon_prefix;
        let (prefix, suffix) = match expr {
            Expression::Icon(dir) => {
                icon_prefix = format!("{}/", dir.trim_end_matches('/'));
                (icon_prefix.as_str(), ".dds")
            }
            Expression::Filepath(Some(spec)) if spec.starts_with("gfx/") => {
                spec.split_once(',').unwrap_or((spec, ""))
            }
            // Don't enumerate the entire game installation for an empty filepath.
            Expression::Filepath(None) if typed.starts_with("gfx/") => ("", ""),
            _ => return,
        };
        let inventories = std::iter::once(project.inventory(db))
            .chain(project.libraries(db).map(|facts| &facts.inventory));
        for inventory in inventories {
            for path in inventory.paths() {
                if let Some(label) = path
                    .strip_prefix(prefix)
                    .and_then(|s| s.strip_suffix(suffix))
                    && (!typed.contains('/') || label.starts_with(typed))
                    && registry::assets::is_image(path)
                {
                    self.offer_with_image(
                        label,
                        "image",
                        Some(CompletionImage::Texture(path.into())),
                    );
                }
            }
        }
    }

    fn candidates(&mut self, db: &dyn Database, project: Project, typed: &str) {
        let rules = project.rules(db);
        for expr in std::mem::take(&mut self.references) {
            match expr {
                Expression::Icon(_) | Expression::Filepath(_) => {
                    self.image_files(db, project, &expr, typed)
                }
                _ => self.reference(db, project, &expr),
            }
        }
        for ty in std::mem::take(&mut self.types) {
            match ty {
                ParameterType::Bool => {
                    self.offer("yes", "bool");
                    self.offer("no", "bool");
                }
                ParameterType::Id(expected) => {
                    let expr = if rules.enums.contains_key(&expected)
                        || rules.complex_enums.contains_key(&expected)
                    {
                        Expression::Enum(expected)
                    } else {
                        let (kind, subtype) = expected
                            .split_once('.')
                            .map_or((expected.as_str(), None), |(k, s)| (k, Some(s.to_owned())));
                        Expression::Kind {
                            name: kind.into(),
                            subtype,
                        }
                    };
                    self.reference(db, project, &expr);
                }
                ParameterType::Name(sets) => {
                    for set in sets {
                        if set == "event_target" {
                            for id in self.reachable.keys() {
                                self.offers.insert((id.clone(), set.clone()), None);
                            }
                            continue;
                        }
                        for values in [
                            analysis::value_sets(db, project),
                            analysis::predefined_values(db, project),
                        ]
                        .into_iter()
                        .chain(project.libraries(db).map(|facts| &facts.values))
                        {
                            for id in values.get(&set).into_iter().flatten() {
                                self.offer(id, &set);
                            }
                        }
                    }
                }
                ParameterType::LocalizationKey | ParameterType::Text if !self.inline => {
                    self.translations(db, project, false, None)
                }
                ParameterType::LocalizationTemplate(pattern) if !self.inline => {
                    self.translations(db, project, false, Some(&pattern))
                }
                _ => (),
            }
        }
    }

    fn translations(
        &mut self,
        db: &dyn Database,
        project: Project,
        simple: bool,
        pattern: Option<&str>,
    ) {
        for keys in std::iter::once(crate::localization(db, project)).chain(
            project
                .libraries(db)
                .map(|facts| facts.localization.as_ref()),
        ) {
            for key in keys.usable.keys().chain(keys.incomplete.keys()) {
                if !simple || pdx_localization::is_reference_key(key) {
                    if let Some(pattern) = pattern {
                        if let Some(value) = template_value(pattern, key) {
                            self.offer(value, crate::localization::KEY);
                        }
                    } else {
                        self.offer(key, crate::localization::KEY);
                    }
                }
            }
        }
    }
}

fn template_value<'a>(pattern: &str, name: &'a str) -> Option<&'a str> {
    let (prefix, suffix) = pattern.split_once('$')?;
    references::inner_id(name, prefix, suffix)
}

fn enum_members<'db>(
    db: &'db dyn Database,
    project: Project,
    name: &str,
) -> impl Iterator<Item = &'db String> {
    let members = project.rules(db).enums.get(name).into_iter().flatten();
    let dynamic = analysis::enum_index(db, project, true)
        .get(name)
        .into_iter()
        .flat_map(|m| m.values());
    members.chain(dynamic)
}

fn indexes(db: &dyn Database, project: Project) -> impl Iterator<Item = &references::Index> {
    std::iter::once(super::index(db, project, true))
        .chain(project.libraries(db).map(|facts| &facts.ids))
}

fn compatible(rules: &Rules, actual: &ScopeType, expected: &ScopeType) -> bool {
    match (actual, expected) {
        (ScopeType::Types(found), ScopeType::Types(required)) => found
            .iter()
            .any(|a| required.iter().any(|r| rules.scopes.accepts(r, a))),
        _ => true,
    }
}
