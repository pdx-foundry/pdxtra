mod analysis;
pub(crate) use analysis::{diagnostics, mutation_sites};
pub use analysis::{missing_localization_counts, value_sets, vanilla_scripted_variable_uses};
mod names;
mod references;
pub(crate) use references::{Index, index};
mod values;

use super::{Item, plain};
use crate::{Argument, Code, Diagnostic, Severity};
use pdx_rules::{Expression, Rule, RuleOption, RuleValue, Rules};
use pdxscript::script::syntax::{Entry, Kind, SyntaxNode};
use std::collections::BTreeMap;

fn level(name: &str) -> Option<Severity> {
    match name {
        "info" => Some(Severity::Info),
        "warning" => Some(Severity::Warning),
        "error" => Some(Severity::Error),
        _ => None,
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum KeyMatch {
    Shape,
    Known,
}

// Before expansion, "key $OP$ value" parses as three bare nodes.
fn has_parameterized_operator(key: &SyntaxNode) -> bool {
    let Some(op) = key.next_sibling().filter(|op| op.kind() == Kind::Scalar) else {
        return false;
    };
    let text = op.to_string();
    text.strip_prefix('$')
        .and_then(|s| s.strip_suffix('$'))
        .is_some_and(|name| !name.is_empty() && !name.contains('$'))
        && op
            .next_sibling()
            .is_some_and(|value| matches!(value.kind(), Kind::Scalar | Kind::Block))
}

// An inline script can supply the fields that select a subtype.
fn inline_subtype_field(node: &SyntaxNode, rules: &[Rule], name: &str) -> bool {
    rules.iter().any(|rule| {
        matches!(rule.key, Some(Expression::Subtype(_)))
            && rule.children().iter().any(|field| {
                field
                    .literal_key()
                    .is_some_and(|key| key.eq_ignore_ascii_case(name))
            })
    }) && node.children().filter_map(Entry::cast).any(|entry| {
        entry
            .key()
            .is_some_and(|key| plain::text(key.syntax()) == "inline_script")
    })
}

struct Field<'a> {
    rule: &'a Rule,
    alternatives: Vec<&'a Rule>,
    possible: usize,
    count: usize,
    first: Span,
    previous: Span,
}

fn fields(rules: Vec<&Rule>) -> Vec<Field<'_>> {
    // Scalar and block alternatives for a key share an occurrence count.
    let mut fields: Vec<Field<'_>> = Vec::new();
    for rule in rules {
        if rule.key.is_none() {
            continue;
        }
        if let Some(field) = fields.iter_mut().find(|f| f.rule.key == rule.key) {
            field.alternatives.push(rule);
        } else {
            fields.push(Field {
                rule,
                alternatives: vec![rule],
                possible: 0,
                count: 0,
                first: 0..0,
                previous: 0..0,
            });
        }
    }
    fields
}

#[derive(Default)]
pub(super) struct Aliases<'a> {
    literal: BTreeMap<String, Vec<&'a Rule>>,
    computed: Vec<(&'a Expression, &'a Rule)>,
}

pub(super) fn alias_index(rules: &Rules) -> BTreeMap<&str, Aliases<'_>> {
    let mut index = BTreeMap::new();
    for (category, names) in &rules.aliases {
        let mut aliases = Aliases::default();
        for rule in names.values().flatten() {
            if let Some(Expression::Alias { key, .. }) = &rule.key {
                match key.as_ref() {
                    Expression::Literal(name) => aliases
                        .literal
                        .entry(name.to_ascii_lowercase())
                        .or_default()
                        .push(rule),
                    key => aliases.computed.push((key, rule)),
                }
            }
        }
        index.insert(category.as_str(), aliases);
    }
    index
}

// Only chains that consume no syntax can cycle. Block recursion descends
// into a child entry, so it starts a fresh chain.
fn resolve<'a>(rules: &'a Rules, rule: &'a Rule) -> &'a Rule {
    resolve_with(rules, rule, |_| {})
}

fn resolve_with<'a>(
    rules: &'a Rules,
    mut rule: &'a Rule,
    mut visit: impl FnMut(&Rule),
) -> &'a Rule {
    visit(rule);
    for _ in 0..rules.single_aliases.len() {
        let RuleValue::Scalar(Expression::SingleAliasRight(name)) = &rule.value else {
            break;
        };
        let Some(next) = rules.single_aliases.get(name) else {
            break;
        };
        rule = next;
        visit(rule);
    }
    rule
}

// Alternative rules compete on severity and count. Look up suggestions and
// map source spans only for problems that survive that choice.
struct Problem {
    severity: Severity,
    details: Details,
}

enum Details {
    Scope {
        span: Span,
        arguments: Vec<Argument>,
        source: Option<pdx_rules::RuleSource>,
    },
    Field {
        span: Span,
        code: Code,
        arguments: Vec<Argument>,
        related: Vec<crate::Location>,
    },
    Reference(references::Missing),
}

struct Checker<'a> {
    scope: crate::scope::Context,
    variables: &'a super::variables::Values,
    names: &'a mut Vec<names::Occurrence>,
    aliases: &'a BTreeMap<&'a str, Aliases<'a>>,
    item: &'a Item,
    name_field: Option<&'a str>,
    rules: &'a Rules,
    enums: &'a analysis::Enums,
    indexes: &'a [&'a references::Index],
    localization: Option<&'a crate::localization::Lookup<'a>>,
    complete: bool,
    default: Severity,
    out: Vec<Problem>,
    sites: Option<&'a mut Vec<crate::ResolvedReference>>,
}

type Span = std::ops::Range<usize>;

impl<'r> Checker<'r> {
    fn severity(&self, rule: &Rule, soft: bool) -> Severity {
        rule.options
            .iter()
            .find_map(|opt| match opt {
                RuleOption::Severity(name) => level(name),
                _ => None,
            })
            .unwrap_or(if soft && self.default == Severity::Error {
                Severity::Warning
            } else {
                self.default
            })
    }

    // Membership breaks ties only. Unknown references still match by shape.
    fn computed(&self, expr: &Expression, key: &str) -> Option<KeyMatch> {
        use KeyMatch::{Known, Shape};
        if key.is_empty() {
            return None;
        }
        match expr {
            Expression::Int(_) => key.parse::<i64>().is_ok().then_some(Known),
            Expression::Float(_) => key
                .parse::<f64>()
                .is_ok_and(f64::is_finite)
                .then_some(Known),
            Expression::Bool => matches!(key, "yes" | "no").then_some(Known),
            Expression::Template {
                prefix,
                reference,
                suffix,
            } => self.computed(reference, references::inner_id(key, prefix, suffix)?),
            Expression::Enum(name) => {
                Some(
                    if self
                        .enums
                        .get(name.as_str())
                        .is_some_and(|m| m.contains_key(&key.to_ascii_lowercase()))
                        || self.rules.enums.get(name).is_some_and(|values| {
                            values.iter().any(|v| v.eq_ignore_ascii_case(key))
                        })
                    {
                        Known
                    } else {
                        Shape
                    },
                )
            }
            Expression::Kind { name, subtype } => {
                let known = self.known(name, subtype.as_deref(), key);
                Some(if known { Known } else { Shape })
            }
            Expression::Scope(_) | Expression::ScopeGroup(_) | Expression::ScopeField => {
                crate::scope::parse(&self.rules.scopes, key).map(|_| Known)
            }
            Expression::Scalar
            | Expression::Parameter
            | Expression::LocalisationParameter
            | Expression::Localisation
            | Expression::Value(_)
            | Expression::ValueSet(_)
            | Expression::Any => Some(Shape),
            _ => None,
        }
    }

    fn candidates(
        &self,
        fields: &[Field],
        categories: &[&str],
        name: &str,
    ) -> (Vec<usize>, Vec<&'r Rule>) {
        // A shape alone cannot rule out a scripted call or scope link.
        let scripted = categories
            .iter()
            .any(|c| matches!(*c, "trigger" | "effect"));
        let mut best = scripted.then_some(KeyMatch::Known);
        let mut indices = Vec::new();
        let mut forms = Vec::new();
        for category in categories {
            if let Some(aliases) = self.aliases.get(category) {
                for &(key, rule) in &aliases.computed {
                    if matches!(*category, "trigger" | "effect")
                        && !(self.complete && self.reference_key(key))
                    {
                        continue;
                    }
                    let Some(rank) = self.computed(key, name) else {
                        continue;
                    };
                    if Some(rank) > best {
                        forms.clear();
                        best = Some(rank);
                    }
                    if Some(rank) == best {
                        forms.push(rule);
                    }
                }
            }
        }
        for (i, field) in fields.iter().enumerate() {
            let Some(rank) = self.computed(field.rule.key.as_ref().unwrap(), name) else {
                continue;
            };
            if Some(rank) > best {
                indices.clear();
                forms.clear();
                best = Some(rank);
            }
            if Some(rank) == best {
                indices.push(i);
            }
        }
        (indices, forms)
    }

    // Try each alternative in isolation. Prefer a valid block, then the
    // fewest errors and warnings, with declaration order breaking ties.
    fn check_forms(
        &mut self,
        mut forms: Vec<&Rule>,
        occurrence: Option<&Field>,
        entry: &Entry,
        span: Span,
        name: &str,
    ) {
        let first = forms[0];
        if let Some(op) = entry.operator()
            && matches!(op.syntax().text(), ">" | "<" | ">=" | "<=" | "!=")
        {
            use pdx_rules::Operator::{Equal, NotEqual};
            let inequality = op.syntax().text() == "!=";
            forms.retain(|rule| match rule.operator {
                Some(Equal) => true,
                Some(NotEqual) => inequality,
                _ => false,
            });
            if forms.is_empty() {
                self.report(
                    op.syntax().text_range().into(),
                    Code::InvalidOperator,
                    self.severity(first, false),
                    vec![Argument::ExpectedForm("=".into())],
                    vec![],
                );
                return;
            }
        }
        if let Some(value) = entry.value() {
            let matching: Vec<_> = forms
                .iter()
                .copied()
                .filter(|rule| self.accepts_form(rule, &value))
                .collect();
            if matching.is_empty() {
                self.invalid_value(&forms, value.syntax().text_range().into());
                forms.truncate(1);
            } else {
                forms = matching;
            }
        }
        let start = self.out.len();
        let name_start = self.names.len();
        let site_start = self.sites.as_ref().map_or(0, |s| s.len());
        let mut best = None;
        for rule in &forms {
            if let Some(field) = occurrence
                && rule.cardinality.max.is_some_and(|max| field.count > max)
            {
                let mut severity = self.severity(rule, rule.cardinality.soft_max);
                let mut related =
                    (field.count > 1).then(|| self.item.origin_at(field.first.clone()).source);
                if rule.cardinality.max == Some(1)
                    && let Some(replaced) = self.replaced_from_another_file(field, &span)
                {
                    severity = severity.at_most_warning();
                    related = Some(replaced);
                }
                self.report(
                    span.clone(),
                    if rule.cardinality.max == Some(0) {
                        Code::ForbiddenField
                    } else {
                        Code::DuplicateField
                    },
                    severity,
                    vec![Argument::FieldName(name.into())],
                    related.into_iter().collect(),
                );
            }
            if self.complete {
                self.entry_references(entry, rule, &forms);
            }
            self.check_scoped_entry(entry, rule, name, &span);
            if forms.len() == 1 || self.out.len() == start {
                return;
            }
            let diagnostics = self.out.split_off(start);
            let names = self.names.split_off(name_start);
            let sites = self.sites.as_mut().map(|s| s.split_off(site_start));
            // Keep declaration order for equally malformed forms. Scope can
            // disambiguate alternatives once their fields are valid.
            let fields = diagnostics
                .iter()
                .filter(|d| !matches!(d.details, Details::Scope { .. }));
            let errors = fields
                .clone()
                .filter(|d| d.severity == Severity::Error)
                .count();
            let count = fields.count();
            let score = (
                errors,
                count,
                if count == 0 { diagnostics.len() } else { 0 },
            );
            if best
                .as_ref()
                .is_none_or(|(previous, _, _, _)| score < *previous)
            {
                best = Some((score, diagnostics, sites, names));
            }
        }
        if let Some((_, diagnostics, sites, names)) = best {
            self.names.extend(names);
            if let (Some(out), Some(sites)) = (&mut self.sites, sites) {
                out.extend(sites);
            }
            self.out.extend(diagnostics);
        }
    }

    // An item comes from one file. Only an inline script can add a copy of a
    // field that another file wrote.
    fn replaced_from_another_file(&self, field: &Field, span: &Span) -> Option<crate::Location> {
        if field.count < 2 {
            return None;
        }
        let replaced = self.item.origin_at(field.previous.clone()).source;
        let current = self.item.origin_at(span.clone()).source;
        (replaced.path != current.path).then_some(replaced)
    }

    fn invalid_value(&mut self, forms: &[&Rule], span: Span) {
        let mut arguments = Vec::new();
        for rule in forms {
            let resolved = resolve(self.rules, rule);
            let form = Argument::ExpectedForm(match resolved.value {
                RuleValue::Scalar(
                    Expression::Scope(_) | Expression::ScopeGroup(_) | Expression::ScopeField,
                ) => "scalar".into(),
                _ => resolved.value_form.clone(),
            });
            if !arguments.contains(&form) {
                arguments.push(form);
            }
        }
        self.report(
            span,
            Code::InvalidValue,
            self.severity(forms[0], false),
            arguments,
            vec![],
        );
    }

    fn report(
        &mut self,
        span: Span,
        code: Code,
        severity: Severity,
        arguments: Vec<Argument>,
        related: Vec<crate::Location>,
    ) {
        self.out.push(Problem {
            severity,
            details: Details::Field {
                span,
                code,
                arguments,
                related,
            },
        });
    }

    fn check_scoped_entry(&mut self, entry: &Entry, rule: &Rule, name: &str, span: &Span) {
        for option in &rule.options {
            if let RuleOption::Scopes(expected) = option
                && self.scope.this.ty.mismatch(&self.rules.scopes, expected)
            {
                self.mismatch(
                    span.clone(),
                    name,
                    expected,
                    self.scope.this.clone(),
                    self.severity(rule, false),
                );
            }
        }
        if !matches!(
            rule.value,
            RuleValue::Block(_) | RuleValue::Scalar(Expression::SingleAliasRight(_))
        ) {
            return;
        }
        let outer = self.scope.clone();
        if matches!(
            rule.key,
            Some(Expression::Scope(_) | Expression::ScopeGroup(_) | Expression::ScopeField)
        ) && let Some(steps) = crate::scope::parse(&self.rules.scopes, name)
        {
            self.push_expression(&steps, span.clone(), self.severity(rule, false));
        }
        let body = self.scoped_body(rule);
        self.entry(entry, body);
        self.scope = outer;
    }

    fn scoped_body<'a>(&mut self, rule: &'a Rule) -> &'a Rule
    where
        'r: 'a,
    {
        resolve_with(self.rules, rule, |layer| {
            self.scope
                .apply(&self.rules.scopes, &layer.options, layer.into(), false);
        })
    }

    fn mismatch(
        &mut self,
        span: Span,
        name: &str,
        expected: &[String],
        found: crate::scope::Slot,
        severity: Severity,
    ) {
        let crate::scope::ScopeType::Types(types) = found.ty else {
            return;
        };
        self.out.push(Problem {
            severity,
            details: Details::Scope {
                span,
                arguments: vec![
                    Argument::FieldName(name.into()),
                    Argument::ExpectedForm(expected.join(", ")),
                    Argument::ScopeType(types.into_iter().collect::<Vec<_>>().join(", ")),
                ],
                source: found.source,
            },
        });
    }

    fn push_expression(
        &mut self,
        steps: &[crate::scope::Step<'_>],
        span: Span,
        severity: Severity,
    ) {
        let slot = self
            .scope
            .evaluate(&self.rules.scopes, steps)
            .unwrap_or_else(|(name, link, found)| {
                self.mismatch(span, name, &link.input_scopes, found, severity);
                Default::default()
            });
        self.scope.push(slot);
    }

    fn scope_block(
        &mut self,
        category: &str,
        steps: &[crate::scope::Step<'_>],
        node: &SyntaxNode,
        span: Span,
    ) {
        let outer = self.scope.clone();
        let clause = self
            .aliases
            .get(category)
            .and_then(|aliases| {
                aliases
                    .computed
                    .iter()
                    .find(|(key, _)| matches!(key, Expression::ScopeField))
            })
            .map(|(_, rule)| *rule)
            .or_else(|| self.rules.single_aliases.get(&format!("{category}_clause")));
        let severity = clause.map_or(self.default, |rule| self.severity(rule, false));
        self.push_expression(steps, span.clone(), severity);
        if let Some(clause) = clause {
            let clause = self.scoped_body(clause);
            // Preserve name collection under links without adding unrelated field diagnostics.
            let start = self.out.len();
            let sites = self.sites.take();
            self.block(node, clause, span);
            self.sites = sites;
            let nested = self.out.split_off(start);
            self.out.extend(
                nested
                    .into_iter()
                    .filter(|p| matches!(p.details, Details::Scope { .. })),
            );
        }
        self.scope = outer;
    }

    fn check_item(
        mut self,
        kind: &pdx_rules::RegistryKind,
        bodies: &[Rule],
        out: &mut Vec<Diagnostic>,
    ) {
        let node = self.item.syntax();
        for body in bodies {
            if !matches!(body.value, RuleValue::Block(_)) {
                continue;
            }
            self.scope = Default::default();
            if let Some(source) = &kind.source {
                self.scope.apply(
                    &self.rules.scopes,
                    &kind.scope_options,
                    source.clone(),
                    true,
                );
            }
            for name in &self.item.subtypes {
                if let Some(subtype) = kind.subtypes.get(name) {
                    let rule = &subtype.selector;
                    self.scope
                        .apply(&self.rules.scopes, &rule.options, rule.into(), true);
                }
            }
            self.scope
                .apply(&self.rules.scopes, &body.options, body.into(), true);
            if let Some(entry) = Entry::cast(node.clone()) {
                self.entry(&entry, body);
            } else {
                self.block(&node, body, 0..0);
            }
        }
        if self.sites.is_some() {
            return;
        }
        self.finish(out);
    }

    fn finish(mut self, out: &mut Vec<Diagnostic>) {
        for Problem { severity, details } in std::mem::take(&mut self.out) {
            let mut scope_source = None;
            let (span, code, arguments, mut related) = match details {
                Details::Scope {
                    span,
                    arguments,
                    source,
                } => {
                    scope_source = source;
                    (span, Code::ScopeMismatch, arguments, Vec::new())
                }
                Details::Field {
                    span,
                    code,
                    arguments,
                    related,
                } => (span, code, arguments, related),
                Details::Reference(missing) => (
                    missing.span.clone(),
                    Code::UnknownReference,
                    self.reference_arguments(missing),
                    Vec::new(),
                ),
            };
            let origin = self.item.origin_at(span);
            if let Some(super::ExpansionFrame::Call(call)) = origin.expansion.first() {
                related.insert(0, call.clone());
            }
            out.push(Diagnostic {
                location: origin.source,
                scope_source,
                code,
                severity,
                arguments,
                related,
            });
        }
    }

    fn entry(&mut self, entry: &Entry, rule: &Rule) {
        if let Some(block) = entry.value().and_then(plain::block)
            && let Some(key) = entry.key()
        {
            self.block(block.syntax(), rule, key.syntax().text_range().into());
        }
    }

    fn block_fields<'a>(
        &self,
        rule: &'a Rule,
        mut rules: Vec<&'a Rule>,
    ) -> (Vec<Field<'a>>, Vec<&'a str>, Vec<&'a Rule>)
    where
        'r: 'a,
    {
        // Shared fields participate in the same counts and alias lookup.
        for option in &rule.options {
            if let RuleOption::Inject(path) = option
                && let Some((file, body)) = path.split_once('@')
                && let Some(name) = body.strip_suffix("/*")
                && let Some(bodies) = self.rules.bodies.get(name)
            {
                for base in bodies
                    .iter()
                    .filter(|base| std::path::Path::new(base.file.as_ref()).ends_with(file))
                {
                    rules.extend(self.item.applicable_rules(base.children()));
                }
            }
        }
        let mut categories = Vec::new();
        rules.retain(|rule| {
            if let (
                Some(Expression::AliasName(left)),
                RuleValue::Scalar(Expression::AliasMatchLeft(right)),
            ) = (&rule.key, &rule.value)
                && left == right
            {
                categories.push(left.as_str());
                return false;
            }
            true
        });
        let bare = rules
            .iter()
            .copied()
            .filter(|rule| rule.key.is_none())
            .collect();
        (fields(rules), categories, bare)
    }

    // Anonymous blocks contribute names only.
    fn block_names(&mut self, node: &SyntaxNode, rule: &Rule) {
        let start = self.out.len();
        let sites = self.sites.take();
        self.block(node, rule, node.text_range().into());
        self.sites = sites;
        self.out.truncate(start);
    }

    // A parameter decides whether or where this code runs. A literal setter in
    // it can still define a name, but a read in it may never be reached.
    fn block_setters(&mut self, node: &SyntaxNode, rule: &Rule) {
        let start = self.names.len();
        self.block_names(node, rule);
        let mut names = self.names.split_off(start);
        names.retain(|name| name.write);
        self.names.append(&mut names);
    }

    fn block(&mut self, node: &SyntaxNode, rule: &Rule, owner: Span) {
        let children = rule.children();
        let mut rules = self.item.applicable_rules(children);
        // For an empty definition, report unconditional requirements
        // first. A supplied field may change which subtype applies.
        if self.item.subtypes.is_empty()
            && node.parent().is_some_and(|p| p.parent().is_none())
            && !node.children().any(|c| c.kind() == Kind::Entry)
            && children
                .iter()
                .any(|r| r.literal_key().is_some() && r.cardinality.min > 0)
        {
            rules = children
                .iter()
                .filter(|r| !matches!(r.key, Some(Expression::Subtype(_))))
                .collect();
        }
        let (mut fields, categories, bare) = self.block_fields(rule, rules);
        let open = categories.iter().any(|category| {
            matches!(*category, "trigger" | "effect")
                || self
                    .aliases
                    .get(category)
                    .is_some_and(|a| !a.computed.is_empty())
        });
        let mut dynamic = false;
        let mut children_iter = node.children();
        while let Some(child) = children_iter.next() {
            if matches!(child.kind(), Kind::Region | Kind::RawRegion) {
                dynamic = true;
                if self.complete && child.kind() == Kind::Region {
                    self.block_setters(&child, rule);
                }
                continue;
            }
            if self.complete && child.kind() == Kind::Block {
                if let Some(body) = bare
                    .iter()
                    .map(|r| resolve(self.rules, r))
                    .find(|r| matches!(r.value, RuleValue::Block(_)))
                {
                    self.block_names(&child, body);
                }
                continue;
            }
            if child.kind() == Kind::Scalar {
                if has_parameterized_operator(&child) {
                    // The operator and operand belong to this field, not the bare list.
                    children_iter.next();
                    children_iter.next();
                    let name = plain::text(&child);
                    for field in &mut fields {
                        if field
                            .rule
                            .literal_key()
                            .is_some_and(|key| key.eq_ignore_ascii_case(&name))
                        {
                            field.possible += 1;
                        }
                    }
                } else if !bare.is_empty() {
                    self.bare_value(&bare, &child);
                }
                continue;
            }
            let Some(entry) = Entry::cast(child) else {
                continue;
            };
            let Some(key) = entry.key() else { continue };
            let name = plain::text(key.syntax());
            let span: Span = key.syntax().text_range().into();
            if name == "inline_script" {
                if let Some(forms) = self.rules.macros.get(&name) {
                    self.check_forms(forms.iter().collect(), None, &entry, span, &name);
                }
                dynamic = true;
                continue;
            }
            if name.starts_with('@') {
                continue;
            }
            if let Some((prefix, tail)) = name.split_once('$')
                && let Some((_, suffix)) = tail.rsplit_once('$')
            {
                // Expansion can supply one occurrence, but fixed text still
                // rules out unrelated literal fields.
                let prefix = prefix.to_ascii_lowercase();
                let suffix = suffix.to_ascii_lowercase();
                for field in &mut fields {
                    if field.rule.literal_key().is_none_or(|key| {
                        let key = key.to_ascii_lowercase();
                        key.strip_prefix(&prefix)
                            .is_some_and(|rest| rest.ends_with(&suffix))
                    }) {
                        field.possible += 1;
                    }
                }
                if self.complete
                    && let Some(block) = entry.value().and_then(plain::block)
                {
                    let clause = categories
                        .contains(&"effect")
                        .then(|| self.rules.single_aliases.get("effect_clause"))
                        .flatten();
                    let computed = fields
                        .iter()
                        .filter(|field| field.rule.literal_key().is_none())
                        .flat_map(|field| field.alternatives.iter().copied());
                    for rule in clause.into_iter().chain(computed) {
                        self.block_setters(block.syntax(), resolve(self.rules, rule));
                    }
                }
                continue;
            }
            let folded = name.to_ascii_lowercase();
            let mut exact: Vec<_> = categories
                .iter()
                .filter_map(|category| self.aliases.get(category)?.literal.get(&folded))
                .flatten()
                .copied()
                .collect();
            let literal = fields.iter().position(|f| {
                f.rule
                    .literal_key()
                    .is_some_and(|literal| literal.eq_ignore_ascii_case(&name))
            });
            let index = if literal.is_some() {
                literal
            } else if !exact.is_empty() {
                // An exact alias can also satisfy a required enum field,
                // e.g. modifier_rule:base and enum[weight_or_base].
                for field in &mut fields {
                    if self.computed(field.rule.key.as_ref().unwrap(), &name)
                        == Some(KeyMatch::Known)
                    {
                        field.possible += 1;
                    }
                }
                self.check_forms(exact, None, &entry, span, &name);
                continue;
            } else {
                let (indices, mut forms) = self.candidates(&fields, &categories, &name);
                if !forms.is_empty() {
                    // A tied field may satisfy its minimum but the alias
                    // could own this occurrence, so its maximum is uncertain.
                    for i in indices {
                        fields[i].possible += 1;
                        forms.extend_from_slice(&fields[i].alternatives);
                    }
                    self.check_forms(forms, None, &entry, span, &name);
                    continue;
                }
                match indices.as_slice() {
                    [] => None,
                    [i] => Some(*i),
                    ambiguous => {
                        for &i in ambiguous {
                            fields[i].possible += 1;
                        }
                        if self.complete
                            && ambiguous
                                .iter()
                                .any(|&i| self.reference_key(fields[i].rule.key.as_ref().unwrap()))
                        {
                            let forms = ambiguous
                                .iter()
                                .flat_map(|&i| fields[i].alternatives.iter().copied())
                                .collect();
                            self.check_forms(forms, None, &entry, span, &name);
                        }
                        continue;
                    }
                }
            };
            let Some(i) = index else {
                if let Some(&category) = categories
                    .iter()
                    .find(|c| matches!(**c, "trigger" | "effect"))
                {
                    if let Some(steps) = crate::scope::parse(&self.rules.scopes, &folded) {
                        if let Some(block) = entry.value().and_then(plain::block) {
                            self.scope_block(category, &steps, block.syntax(), span);
                        }
                    } else if self.complete {
                        self.scripted_call(category, &name, key.syntax());
                    }
                } else if !open && !inline_subtype_field(node, children, &name) {
                    self.report(
                        span,
                        Code::UnknownField,
                        self.default,
                        vec![Argument::FieldName(name)],
                        vec![],
                    );
                }
                continue;
            };
            let field = &mut fields[i];
            if field.count == 0 {
                field.first = span.clone();
            }
            field.count += 1;
            exact.extend_from_slice(&field.alternatives);
            self.check_forms(exact, Some(field), &entry, span.clone(), &name);
            field.previous = span;
        }
        if !dynamic {
            for Field {
                rule,
                count,
                possible,
                ..
            } in fields
            {
                if count + possible < rule.cardinality.min {
                    self.report(
                        owner.clone(),
                        Code::MissingField,
                        self.severity(rule, rule.cardinality.soft_min),
                        vec![Argument::FieldName(rule.spelling.clone().unwrap())],
                        vec![],
                    );
                }
            }
        }
    }
}
