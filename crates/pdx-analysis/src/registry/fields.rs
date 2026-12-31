mod analysis;
pub(super) mod completion;
pub use analysis::{
    ScopeOperand, ScopeSite, callable_scripts, event_target_coverage, known_event_from_count,
    missing_localization_counts, parallel_diagnostics, scope_sites, script_inference_coverage,
    script_signatures, script_verification_coverage, value_sets, vanilla_scripted_variable_uses,
    vanilla_target_uses, vanilla_template_calls,
};
pub(crate) use analysis::{
    diagnostics, event_replacements, exported_targets, inline_entries, mutation_sites,
    navigation_sites, script_argument_checks, script_blocks, script_name_templates, setter_sites,
    target_destinations, target_flow, target_reads, target_references,
};
pub(super) use analysis::{file_navigation_sites, predefined_values, visit_setter_symbols};
mod asset_checks;
pub(super) use asset_checks::asset_identity;
mod events;
mod highlighting;
mod inline_text;
mod names;
pub(super) use names::numeric_family;
mod references;
mod targets;
pub(super) use references::visit_swaps;
pub(crate) use references::{Index, index};
pub use targets::{EventTargetCoverage, TargetFlowFacts};
mod scripts;
mod values;
pub(super) use values::scalar;

use super::{Item, plain};
use crate::{Argument, Code, Diagnostic, HighlightKind, Severity};
use pdx_rules::{Expression, Rule, RuleOption, RuleValue, Rules};
use pdxscript::script::syntax::{Entry, Kind, Script, SyntaxNode};
use std::collections::{BTreeMap, BTreeSet};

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
fn parameterized_operator(key: &SyntaxNode) -> Option<(SyntaxNode, SyntaxNode)> {
    let op = key.next_sibling().filter(|op| op.kind() == Kind::Scalar)?;
    let text = op.to_string();
    text.strip_prefix('$')
        .and_then(|s| s.strip_suffix('$'))
        .filter(|name| !name.is_empty() && !name.contains('$'))?;
    let value = op
        .next_sibling()
        .filter(|value| matches!(value.kind(), Kind::Scalar | Kind::Block))?;
    Some((op, value))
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
    seen: Occurrences,
}

#[derive(Clone, Default)]
struct Occurrences {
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
                seen: Occurrences::default(),
            });
        }
    }
    fields
}

#[derive(Default)]
pub(super) struct Aliases<'a> {
    pub(super) literal: BTreeMap<String, Vec<&'a Rule>>,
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
    resolve_with(&rules.single_aliases, rule, |_| {})
}

pub(crate) fn resolve_with<'a>(
    aliases: &'a BTreeMap<String, Rule>,
    mut rule: &'a Rule,
    mut visit: impl FnMut(&Rule),
) -> &'a Rule {
    visit(rule);
    for _ in 0..aliases.len() {
        let RuleValue::Scalar(Expression::SingleAliasRight(name)) = &rule.value else {
            break;
        };
        let Some(next) = aliases.get(name) else {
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
        code: Code,
        related: Vec<crate::Location>,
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
    cursor: Option<&'a mut completion::Cursor>,
    highlights: Option<(&'a std::path::Path, &'a mut Vec<crate::Highlight>)>,
    event_names: Option<&'a super::event_names::Names>,
    event_edits: &'a mut Vec<(crate::Location, String)>,
    contracts: &'a super::event_contracts::Contracts,
    db: &'a dyn salsa::Database,
    project: crate::Project,
    declaration_path: &'a str,
    asset_links: Vec<Span>,
    scope: crate::scope::Context,
    script: Option<&'a mut scripts::Collector>,
    supplied_script: bool,
    script_calls: &'a mut Vec<scripts::Call>,
    calls: Option<&'a mut Vec<events::Call>>,
    caller: Option<&'a str>,
    variables: &'a super::variables::Values,
    signatures: Option<&'a crate::ScriptSignatures>,
    libraries: &'a scripts::Libraries,
    saves: &'a mut crate::SavedTargets,
    targets: Option<&'a targets::Types>,
    flow: targets::Collector,
    literal_values: std::collections::BTreeSet<usize>,
    target_calls: BTreeMap<usize, BTreeMap<String, targets::Read>>,
    save_scopes: BTreeMap<usize, crate::scope::Slot>,
    names: &'a mut Vec<names::Occurrence>,
    aliases: &'a BTreeMap<&'a str, Aliases<'a>>,
    item: &'a Item,
    name_field: Option<&'a str>,
    rules: &'a Rules,
    enums: &'a analysis::Enums,
    indexes: &'a [&'a references::Index],
    added_fields: BTreeMap<rowan::TextSize, Span>,
    inline_text: &'a mut Vec<inline_text::Slot>,
    localization: Option<&'a crate::localization::Lookup<'a>>,
    complete: bool,
    default: Severity,
    out: Vec<Problem>,
    scopes: Option<&'a mut Vec<ScopeSite>>,
    mutations: bool,
    navigation: bool,
    ambiguous: &'a mut BTreeSet<(String, String)>,
    sites: Option<&'a mut Vec<crate::ResolvedReference>>,
}

type Span = std::ops::Range<usize>;

// Each frame resumes after its child has finished. Keep the cursor and
// counts for each open block, independent of the thread stack.
enum Frame<'a> {
    Block(Block<'a>),
    Alternatives(Box<Alternatives<'a>>),
    Names(NameCollection<'a>),
}

struct Block<'a> {
    union: bool,
    branches: scripts::Branches,
    outer_scope: Option<Box<crate::scope::Context>>,
    node: SyntaxNode,
    children: rowan::SyntaxNodeChildren<Script>,
    rule: &'a Rule,
    owner: Span,
    fields: Vec<Field<'a>>,
    categories: Vec<&'a str>,
    bare: Vec<&'a Rule>,
    open: bool,
    dynamic: bool,
}

impl<'a> Block<'a> {
    fn script_category(&self) -> Option<&'a str> {
        self.categories
            .iter()
            .copied()
            .find(|c| scripts::kind_for(c).is_some())
    }
}

enum EntryMatch<'a> {
    Field {
        index: usize,
        aliases: Vec<&'a Rule>,
    },
    Forms(Vec<&'a Rule>),
    Ambiguous,
    Unmatched,
}

enum Selector<'a> {
    Link(&'a [crate::scope::Step<'a>]),
    DynamicLink(&'a [crate::scope::Step<'a>]),
    Parameter { key: &'a SyntaxNode, or_arm: bool },
}

struct NameCollection<'a> {
    link_scope: Option<Box<crate::scope::Context>>,
    parameter: bool,
    calls: Option<&'a mut Vec<events::Call>>,
    node: SyntaxNode,
    rules: std::vec::IntoIter<&'a Rule>,
    problem_start: usize,
    speculative_calls: Option<usize>,
    flow_start: usize,
    setters_from: Option<usize>,
    scopes: Option<&'a mut Vec<ScopeSite>>,
    site_start: usize,
}

struct Alternatives<'a> {
    cursor: Option<Box<CursorAlternatives>>,
    entry: Entry,
    forms: Vec<&'a Rule>,
    occurrence: Option<Occurrences>,
    next: usize,
    problem_start: usize,
    name_start: usize,
    call_start: usize,
    script_call_start: usize,
    flow_start: usize,
    script_start: usize,
    inline_start: usize,
    event_start: usize,
    scope_start: usize,
    site_start: usize,
    highlight_start: usize,
    best: Option<Alternative>,
}

struct CursorAlternatives {
    preceding: completion::Cursor,
    best: completion::Cursor,
}

struct Alternative {
    literal_values: std::collections::BTreeSet<usize>,
    target_calls: BTreeMap<usize, BTreeMap<String, targets::Read>>,
    save_scopes: BTreeMap<usize, crate::scope::Slot>,
    score: (usize, usize, usize),
    problems: Vec<Problem>,
    names: Vec<names::Occurrence>,
    calls: Option<Vec<events::Call>>,
    script_calls: Vec<scripts::Call>,
    flow: Vec<targets::Mark>,
    script: Vec<scripts::Observation>,
    inline_text: Vec<inline_text::Slot>,
    event_edits: Vec<(crate::Location, String)>,
    scopes: Option<Vec<ScopeSite>>,
    highlights: Vec<crate::Highlight>,
    sites: Option<Vec<crate::ResolvedReference>>,
}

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
        minimum: KeyMatch,
    ) -> (Vec<usize>, Vec<&'r Rule>) {
        // A shape alone cannot rule out a scripted call or scope link.
        let scripted = categories
            .iter()
            .any(|c| matches!(*c, "trigger" | "effect"));
        let mut best = if scripted { KeyMatch::Known } else { minimum };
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
                    if rank > best {
                        forms.clear();
                        best = rank;
                    }
                    if rank == best {
                        forms.push(rule);
                    }
                }
            }
        }
        for (i, field) in fields.iter().enumerate() {
            let Some(rank) = self.computed(field.rule.key.as_ref().unwrap(), name) else {
                continue;
            };
            if rank > best {
                indices.clear();
                forms.clear();
                best = rank;
            }
            if rank == best {
                indices.push(i);
            }
        }
        (indices, forms)
    }

    fn check_forms(
        &mut self,
        entry: Entry,
        mut forms: Vec<&'r Rule>,
        occurrence: Option<&Occurrences>,
    ) -> Option<Frame<'r>> {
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
                return None;
            }
        }
        if let Some(cursor) = &mut self.cursor
            && let Some(value) = entry.value()
            && cursor.at(value.syntax())
        {
            cursor.forms(self.rules, &forms, &self.scope);
            return None;
        }
        // A language block supplies a scalar key. Select it before filtering
        // by native value shape, alongside quoted inline text.
        if let Some((rule, slot)) = self.inline_form(&entry, &forms) {
            self.inline_text.push(slot);
            return self
                .check_form(&entry, rule, &[rule], occurrence, true)
                .map(Frame::Block);
        }
        if let Some(value) = entry.value() {
            let matching: Vec<_> = forms
                .iter()
                .copied()
                .filter(|rule| self.accepts_form(rule, &value))
                .collect();
            if matching.is_empty() {
                self.invalid_value(&forms, value.syntax().text_range().into());
                // Diagnostic recovery picks the first rule. It does not establish
                // which overload the author meant.
                if forms.len() > 1
                    && let Some(cursor) = &mut self.cursor
                    && cursor.inspecting_source()
                    && cursor.inspects_forms(self.item, &entry)
                {
                    return None;
                }
                forms.truncate(1);
            } else {
                forms = matching;
            }
        }
        if forms.len() > 1 {
            let file_form = |rule: &&Rule| matches!(&resolve(self.rules, rule).value, RuleValue::Scalar(e) if references::is_file(e));
            if self.complete
                && forms.iter().any(file_form)
                // Scope expressions already matched by shape. Preserve their existing
                // alternatives and diagnostics instead of interpreting them as paths.
                && !forms.iter().any(|rule| matches!(&resolve(self.rules, rule).value,
                    RuleValue::Scalar(Expression::Scope(_) | Expression::ScopeGroup(_) | Expression::ScopeField)))
                && let Some(pdxscript::script::syntax::Value::Scalar(value)) = entry.value()
            {
                let id = plain::text(value.syntax());
                // An unchecked asset kind can only displace a file if its name exists.
                forms.retain(|rule| match &resolve(self.rules, rule).value {
                    RuleValue::Scalar(Expression::Kind { name, subtype })
                        if !references::checks_kind(self.rules, name) =>
                    {
                        self.known(name, subtype.as_deref(), &id)
                    }
                    _ => true,
                });
                forms.sort_by_key(file_form);
            }
        }
        if forms.len() == 1 {
            return self
                .check_form(&entry, forms[0], &forms, occurrence, false)
                .map(Frame::Block);
        }
        if self.complete
            && !self.mutations
            && let Some(pdxscript::script::syntax::Value::Scalar(value)) = entry.value()
        {
            self.optional_asset(&forms, value.syntax());
        }
        Some(Frame::Alternatives(Box::new(Alternatives {
            cursor: self
                .cursor
                .as_deref_mut()
                .filter(|cursor| cursor.inspects_forms(self.item, &entry))
                .map(|cursor| {
                    Box::new(CursorAlternatives {
                        preceding: std::mem::replace(cursor, cursor.fresh()),
                        best: cursor.fresh(),
                    })
                }),
            entry,
            forms,
            occurrence: occurrence.cloned(),
            next: 0,
            problem_start: self.out.len(),
            name_start: self.names.len(),
            call_start: self.calls.as_ref().map_or(0, |s| s.len()),
            script_call_start: self.script_calls.len(),
            flow_start: self.flow.marks.len(),
            inline_start: self.inline_text.len(),
            event_start: self.event_edits.len(),
            script_start: self.script.as_ref().map_or(0, |s| s.observations.len()),
            scope_start: self.scopes.as_ref().map_or(0, |s| s.len()),
            site_start: self.sites.as_ref().map_or(0, |s| s.len()),
            highlight_start: self.highlights.as_ref().map_or(0, |(_, out)| out.len()),
            best: None,
        })))
    }

    fn check_form(
        &mut self,
        entry: &Entry,
        rule: &'r Rule,
        forms: &[&Rule],
        occurrence: Option<&Occurrences>,
        inline: bool,
    ) -> Option<Block<'r>> {
        if let Some(field) = occurrence
            && rule.cardinality.max.is_some_and(|max| field.count > max)
            && let Some(key) = entry.key()
        {
            let span: Span = key.syntax().text_range().into();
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
                span,
                if rule.cardinality.max == Some(0) {
                    Code::ForbiddenField
                } else {
                    Code::DuplicateField
                },
                severity,
                vec![Argument::FieldName(plain::text(key.syntax()))],
                related.into_iter().collect(),
            );
        }
        if self.complete || self.event_rule(rule) {
            self.entry_references(entry, rule, forms, inline);
        }
        let key = entry.key()?;
        let span: Span = key.syntax().text_range().into();
        let name = plain::text(key.syntax());
        // The name entry synthesized for a marked ID has no source field.
        if self.highlights.is_some() && entry.syntax().parent().is_some() {
            self.highlight_key(key.syntax(), rule);
        }
        if let Some(cursor) = &mut self.cursor
            && cursor.on_key(self.item, &span)
        {
            cursor.describe_rule(self.rules, rule, &name, &self.scope);
        }
        let value = entry.value();
        let outer = if rule.scope_override.is_some()
            && matches!(value, Some(pdxscript::script::syntax::Value::Scalar(_)))
        {
            let outer = self.scope.clone();
            self.scope.apply_override(&self.rules.scopes, rule);
            Some(outer)
        } else {
            None
        };
        if let Some(script) = &mut self.script {
            script.entry(self.rules, entry, rule, forms, &self.scope, inline);
        }
        if let Some(pdxscript::script::syntax::Value::Scalar(value)) = value {
            self.scope_value(rule, value.syntax(), forms.len() == 1);
            self.target_entry(value.syntax(), rule);
        }
        if let Some(outer) = outer {
            self.scope = outer;
        }
        self.check_scoped_entry(entry, rule, &name, &span, inline)
    }

    // Score a form only after all its children have been checked. Prefer a
    // valid form, then fewer errors and problems, keeping the first on ties.
    fn next_alternative(&mut self, choices: &mut Alternatives<'r>) -> Option<Block<'r>> {
        loop {
            if choices.next > 0 {
                if self.out.len() == choices.problem_start && choices.cursor.is_none() {
                    return None;
                }
                let problems = self.out.split_off(choices.problem_start);
                let inline_text = self.inline_text.split_off(choices.inline_start);
                let event_edits = self.event_edits.split_off(choices.event_start);
                let names = self.names.split_off(choices.name_start);
                let start = usize::from(choices.entry.syntax().text_range().start());
                let literal_values = self.literal_values.split_off(&(start + 1));
                let target_calls = self.target_calls.split_off(&(start + 1));
                let save_scopes = self.save_scopes.split_off(&(start + 1));
                let calls = self.calls.as_mut().map(|s| s.split_off(choices.call_start));
                let script_calls = self.script_calls.split_off(choices.script_call_start);
                let flow = self.flow.marks.split_off(choices.flow_start);
                let script = self
                    .script
                    .as_mut()
                    .map_or_else(Vec::new, |s| s.observations.split_off(choices.script_start));
                let scopes = self
                    .scopes
                    .as_mut()
                    .map(|s| s.split_off(choices.scope_start));
                let highlights = self
                    .highlights
                    .as_mut()
                    .map_or_else(Vec::new, |(_, out)| out.split_off(choices.highlight_start));
                let sites = self.sites.as_mut().map(|s| s.split_off(choices.site_start));
                // Keep declaration order for equally malformed forms. Scope can
                // disambiguate alternatives once their fields are valid.
                let fields = problems
                    .iter()
                    .filter(|d| !matches!(d.details, Details::Scope { .. }));
                let errors = fields
                    .clone()
                    .filter(|d| d.severity == Severity::Error)
                    .count();
                let count = fields.count();
                let score = (errors, count, if count == 0 { problems.len() } else { 0 });
                // If all forms fail, report the missing path instead of an unknown ID.
                let missing_file = problems.iter().any(|p| {
                    matches!(&p.details,
                    Details::Reference(error) if error.code() == Code::MissingFile)
                });
                // Keep equally good completions, but discard offers from forms
                // contradicted by the other fields in the block.
                if let (Some(cursors), Some(cursor)) = (&mut choices.cursor, &mut self.cursor) {
                    let best = &mut cursors.best;
                    let current = std::mem::replace(*cursor, cursor.fresh());
                    best.consider_form(
                        current,
                        choices.best.as_ref().map(|prior| score.cmp(&prior.score)),
                    );
                }
                if choices
                    .best
                    .as_ref()
                    .is_none_or(|best| score < best.score || (missing_file && score == best.score))
                {
                    choices.best = Some(Alternative {
                        score,
                        literal_values,
                        target_calls,
                        save_scopes,
                        problems,
                        calls,
                        script_calls,
                        inline_text,
                        event_edits,
                        flow,
                        script,
                        names,
                        scopes,
                        highlights,
                        sites,
                    });
                }
            }
            let Some(&rule) = choices.forms.get(choices.next) else {
                break;
            };
            choices.next += 1;
            if let Some(block) = self.check_form(
                &choices.entry,
                rule,
                &choices.forms,
                choices.occurrence.as_ref(),
                false,
            ) {
                return Some(block);
            }
        }
        if let (Some(cursors), Some(cursor)) = (choices.cursor.take(), &mut self.cursor) {
            **cursor = cursors.preceding;
            cursor.merge(cursors.best);
        }
        if let Some(best) = choices.best.take() {
            self.inline_text.extend(best.inline_text);
            self.event_edits.extend(best.event_edits);
            self.names.extend(best.names);
            self.script_calls.extend(best.script_calls);
            self.flow.marks.extend(best.flow);
            self.literal_values.extend(best.literal_values);
            self.target_calls.extend(best.target_calls);
            self.save_scopes.extend(best.save_scopes);
            if let Some(script) = &mut self.script {
                script.observations.extend(best.script);
            }
            if let (Some(out), Some(calls)) = (&mut self.calls, best.calls) {
                out.extend(calls);
            }
            if let (Some(out), Some(scopes)) = (&mut self.scopes, best.scopes) {
                out.extend(scopes);
            }
            if let (Some(out), Some(sites)) = (&mut self.sites, best.sites) {
                out.extend(sites);
            }
            if let Some((_, out)) = &mut self.highlights {
                out.extend(best.highlights);
            }
            self.out.extend(best.problems);
        }
        None
    }

    // An item comes from one file. Only an inline script can add a copy of a
    // field that another file wrote.
    fn replaced_from_another_file(
        &self,
        field: &Occurrences,
        span: &Span,
    ) -> Option<crate::Location> {
        if field.count < 2 {
            return None;
        }
        let replaced = self.item.origin_at(field.previous.clone()).source;
        let previous = self.item.external_script(field.previous.clone());
        let current = self.item.external_script(span.clone());
        if previous.is_some() || current.is_some() {
            return (previous != current).then_some(replaced);
        }
        (replaced.path != self.item.origin_at(span.clone()).source.path).then_some(replaced)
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

    fn declared_target_trigger(&self, parent: &Block<'_>, name: &str) -> Option<&'r Rule> {
        let targets = self.targets?;
        let [trigger] = self.aliases.get("trigger")?.literal.get(name)?.as_slice() else {
            return None;
        };
        let key = Entry::cast(parent.node.parent()?)?.key()?;
        let selector = plain::text(key.syntax());
        targets
            .declared(crate::scope::target_name(&selector)?)
            .then_some(*trigger)
    }

    fn check_command_scope(&mut self, rule: &Rule, name: &str, span: &Span) {
        for option in &rule.options {
            if let RuleOption::Scopes(expected) = option
                && let Some(found) = self.scope.this.rejected(&self.rules.scopes, expected)
            {
                self.mismatch(
                    span.clone(),
                    name,
                    expected,
                    found,
                    self.severity(rule, false),
                );
            }
        }
    }

    fn check_scoped_entry(
        &mut self,
        entry: &Entry,
        rule: &'r Rule,
        name: &str,
        span: &Span,
        inline: bool,
    ) -> Option<Block<'r>> {
        if self.targets.is_none()
            || !self.contracts.bodies.is_empty()
            || !self.contracts.actions.is_empty()
        {
            // A selector or a parameter guard can suppress unconditional
            // FROM inference while still supplying a conditional fire.
            self.event_effect(entry, rule);
        }
        if let Some(sites) = &mut self.scopes
            && let Some(Expression::Alias {
                category,
                spelling,
                key,
            }) = &rule.key
            && matches!(category.as_str(), "trigger" | "effect")
            && matches!(**key, Expression::Literal(_))
            && rule
                .options
                .iter()
                .any(|o| matches!(o, RuleOption::Scopes(_)))
        {
            let form = self.rules.aliases[category][spelling]
                .iter()
                .position(|r| std::ptr::eq(r, rule))
                .unwrap();
            sites.push(ScopeSite {
                category: category.clone(),
                name: spelling.clone(),
                operand: ScopeOperand::Alias { form },
                this: self.scope.this.ty.clone(),
                origin: self.item.origin_at(span.clone()),
            });
        }
        let scope_key = matches!(
            rule.key,
            Some(Expression::Scope(_) | Expression::ScopeGroup(_) | Expression::ScopeField)
        );
        // A literal field such as star_class.planet wins over a link of the same name.
        if !scope_key
            && self.item.cast_name(entry).is_some()
            && crate::scope::parse(&self.rules.scopes, name).is_some()
        {
            self.invalid_cast(span.clone());
        }
        self.check_command_scope(rule, name, span);
        if inline
            || !matches!(
                rule.value,
                RuleValue::Block(_) | RuleValue::Scalar(Expression::SingleAliasRight(_))
            )
        {
            return None;
        }
        let outer = Box::new(self.scope.clone());
        let selector = scope_key
            .then(|| crate::scope::parse(&self.rules.scopes, name))
            .flatten();
        if let Some(steps) = &selector {
            self.push_expression(entry, steps, span.clone(), self.severity(rule, false));
        }
        let (body, pushed) = self.scoped_body(rule);
        if let Some(mut block) = self.entry_block(entry, body) {
            if let Some(Expression::Alias {
                category, spelling, ..
            }) = &rule.key
            {
                if category == "trigger"
                    && spelling.eq_ignore_ascii_case("OR")
                    && let Some(script) = &mut self.script
                {
                    block.union = true;
                    script.scope(scripts::Constraint::Or);
                } else if matches!(category.as_str(), "trigger" | "effect")
                    && (spelling.eq_ignore_ascii_case("switch")
                        || spelling.eq_ignore_ascii_case("inverted_switch"))
                {
                    self.check_switch(&block.node);
                }
            }
            if let Some(cursor) = &mut self.cursor {
                let changed = selector.is_some() || pushed || self.scope.this != outer.this;
                cursor.scope_hint(
                    self.item,
                    &block.node,
                    self.rules,
                    changed.then_some(&self.scope.this.ty),
                );
            }
            block.outer_scope = Some(outer);
            Some(block)
        } else {
            self.scope = *outer;
            None
        }
    }

    fn scoped_body<'a>(&mut self, rule: &'a Rule) -> (&'a Rule, bool)
    where
        'r: 'a,
    {
        self.scope
            .apply_field(&self.rules.scopes, &self.rules.single_aliases, rule)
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
        let mut arguments = vec![
            Argument::FieldName(name.into()),
            Argument::ExpectedForm(expected.join(", ")),
        ];
        let mut related = Vec::new();
        // Only cite slots the event actually declares and that still have
        // their declared type here. The author chooses which target to use.
        if let Some(slots) = self.contracts.bodies.get(&self.item.origin) {
            for (&index, slot) in slots {
                if self
                    .scope
                    .from
                    .get(index)
                    .is_some_and(|active| active.ty == crate::scope::ScopeType::single(&slot.scope))
                    && expected
                        .iter()
                        .any(|ty| self.rules.scopes.accepts(ty, &slot.scope))
                {
                    arguments.push(Argument::ScopeSlot("FROM".repeat(index + 1)));
                    arguments.push(Argument::ScopeType(slot.scope.clone()));
                    related.push(slot.location.clone());
                }
            }
        }
        arguments.push(
            found
                .origin
                .scope_argument(types.into_iter().collect::<Vec<_>>().join(", ")),
        );
        self.out.push(Problem {
            severity,
            details: Details::Scope {
                span,
                arguments,
                source: found.source,
                code: Code::ScopeMismatch,
                related,
            },
        });
    }

    fn push_expression(
        &mut self,
        entry: &Entry,
        steps: &[crate::scope::Step<'_>],
        span: Span,
        severity: Severity,
    ) {
        let target = targets::lookup(self.targets, self.item, span.clone(), steps);
        let hover = self
            .cursor
            .as_deref_mut()
            .filter(|cursor| cursor.on_key(self.item, &span));
        let mut inputs = Vec::new();
        let (mut slot, errors) =
            self.scope
                .evaluate_links(&self.rules.scopes, steps, target, |input, link| {
                    if hover.is_some() {
                        inputs.push((input.clone(), link.input_scopes.clone()));
                    }
                    if let Some(script) = &mut self.script {
                        script.restrict(input, &link.input_scopes, span.clone());
                    }
                });
        if let Some(cursor) = hover {
            cursor.describe_link(self.rules, &self.scope, &inputs, &slot.ty);
        }
        for (name, link, found, _) in errors {
            self.mismatch(span.clone(), name, &link.input_scopes, found, severity);
        }
        if self.targets.is_none()
            && let Some(crate::scope::Step::EventTarget(name)) = steps
                .iter()
                .rev()
                .find(|step| !matches!(step, crate::scope::Step::This))
        {
            slot.origin = crate::scope::SlotOrigin::EventTarget(span.start);
            if let Some(script) = &mut self.script {
                script.target_selector(span.start, name);
            }
        }
        self.push_selector(entry, slot);
    }

    fn invalid_cast(&mut self, span: Span) {
        self.out.push(Problem {
            severity: Severity::Error,
            details: Details::Scope {
                span,
                code: Code::InvalidScopeCast,
                arguments: vec![],
                source: None,
                related: vec![],
            },
        });
    }

    fn push_selector(&mut self, entry: &Entry, mut slot: crate::scope::Slot) {
        if let Some(name) = self.item.cast_name(entry)
            && let Some(ty) = crate::scope::declared_type(&self.rules.scopes, name.text())
        {
            self.highlight(name.text_range().into(), HighlightKind::Type, false);
            let asserted = crate::scope::ScopeType::single(&ty);
            if let crate::scope::ScopeType::Types(types) = &slot.ty
                && types.len() == 1
                && self.rules.scopes.display_name(types.first().unwrap()) == ty
            {
                self.out.push(Problem {
                    severity: Severity::Warning,
                    details: Details::Scope {
                        span: name.text_range().into(),
                        code: Code::RedundantScopeCast,
                        arguments: vec![Argument::ScopeType(ty)],
                        source: slot.source,
                        related: vec![],
                    },
                });
            }
            slot = crate::scope::Slot {
                ty: asserted,
                origin: crate::scope::SlotOrigin::Cast,
                source: None,
            };
        }
        self.scope.push(slot);
    }

    fn scope_block(
        &mut self,
        category: &str,
        selector: Selector<'_>,
        entry: &Entry,
        span: Span,
    ) -> Option<Frame<'r>> {
        let block = entry.value().and_then(plain::block)?;
        let node = block.syntax();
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
        match selector {
            Selector::Link(steps) | Selector::DynamicLink(steps) => {
                if self.highlights.is_some()
                    && let Some(key) = entry.key()
                {
                    self.highlight_scope(key.syntax());
                }
                self.push_expression(entry, steps, span, severity);
            }
            Selector::Parameter { key, or_arm } => {
                let script = self.script.as_mut()?;
                if clause.is_none() {
                    script.unknown(&self.scope.this);
                    return None;
                }
                if self.targets.is_none() {
                    self.flow.select(span.start, &plain::text(key), &self.scope);
                }
                let mut slot = script.parameter(key, &self.scope, or_arm);
                if self.item.cast_name(entry).is_some() {
                    match script.declared_parameter_type(key) {
                        Some(crate::ParameterType::Scope(ty)) => slot.ty = ty.clone(),
                        Some(crate::ParameterType::Token | crate::ParameterType::Unknown)
                        | None => {}
                        Some(_) => {
                            script.scope(scripts::Constraint::EndParameter);
                            self.invalid_cast(span);
                            return None;
                        }
                    }
                }
                self.push_selector(entry, slot);
            }
        }
        if let Some(clause) = clause {
            let (clause, _) = self.scoped_body(clause);
            if let Some(cursor) = &mut self.cursor {
                cursor.scope_hint(self.item, node, self.rules, Some(&self.scope.this.ty));
            }
            if self.supplied_script {
                // The insertion fixes the script category, even when a
                // parameter in an event target leaves its type unknown.
                let mut block = self.block(node, clause, node.text_range().into());
                block.outer_scope = Some(Box::new(outer));
                return Some(Frame::Block(block));
            }
            let mut collection = self.block_names(node, vec![clause], false);
            collection.parameter = matches!(selector, Selector::Parameter { .. });
            if !matches!(selector, Selector::Link(_))
                && !matches!(self.scope.this.ty, crate::scope::ScopeType::Types(_))
            {
                // The selector has a known role in the signature, but its
                // expansion is still speculative for event and name checks.
                collection.setters_from = Some(self.names.len());
            } else {
                self.calls = collection.calls.take();
                self.scopes = collection.scopes.take();
            }
            collection.link_scope = Some(Box::new(outer));
            return Some(Frame::Names(collection));
        }
        self.scope = outer;
        None
    }

    fn check_item(
        mut self,
        kind: &pdx_rules::RegistryKind,
        id: &str,
        from: &[crate::scope::Slot],
        bodies: &'r [Rule],
        flow: &mut targets::FileFlow,
        out: &mut Vec<Diagnostic>,
    ) {
        // Asset chains own these spans, including format fallbacks and load-order warnings.
        if self.complete
            && matches!(
                kind.name.as_str(),
                "sprite" | "sound" | "model_mesh" | "model_entity"
            )
        {
            super::assets::visit_references(&kind.name, self.item, |_, span| {
                self.asset_links.push(span)
            });
        }
        let node = self.item.syntax();
        if self.highlights.is_some() {
            self.highlight_header(&node, kind);
        }
        let function = pdxscript::script::syntax::Function::cast(node.clone());
        if let Some(function) = &function {
            self.declare_script(function);
        }
        if kind.name == "on_action" {
            self.on_action(id);
        }
        for body in bodies {
            if !matches!(body.value, RuleValue::Block(_)) {
                continue;
            }
            self.scope = if self.script.is_some() {
                crate::scope::Context::open()
            } else {
                Default::default()
            };
            self.scope.from = from.to_vec();
            if kind.name == "event" && self.item.emission.is_some() {
                self.apply_event_contract();
            }
            self.scope
                .apply_body(&self.rules.scopes, kind, &self.item.subtypes, body);
            let root = if let Some(function) = &function {
                if let Some(script) = &self.script {
                    script.apply_scopes(&mut self.scope);
                }
                function.body().map(|b| self.block(b.syntax(), body, 0..0))
            } else if let Some(entry) = Entry::cast(node.clone()) {
                self.entry_block(&entry, body)
            } else {
                Some(self.block(&node, body, 0..0))
            };
            if let Some(root) = root {
                self.check_block(root);
            }
        }
        self.collect_targets();
        if self.targets.is_none()
            && self.calls.is_some()
            && let Some(mut body) = self.flow.finish(
                targets::Key::new(&kind.name, id),
                self.item,
                &mut flow.origins,
            )
        {
            if function.is_some()
                && let Some(script) = &self.script
            {
                body.apply_defaults(script);
            }
            flow.bodies.push(std::sync::Arc::new(body));
        }
        if self.mutations || self.scopes.is_some() {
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
                    code,
                    arguments,
                    source,
                    related,
                } => {
                    scope_source = source;
                    (span, code, arguments, related)
                }
                Details::Field {
                    span,
                    code,
                    arguments,
                    related,
                } => (span, code, arguments, related),
                Details::Reference(missing) => (
                    missing.span.clone(),
                    missing.code(),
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

    fn check_block(&mut self, mut root: Block<'r>) {
        if let Some(name) = self
            .item
            .emission
            .as_ref()
            .and_then(|plan| plan.name_entry())
        {
            // Resolve all rule alternatives before mapping errors to the marker ID.
            let start = self.out.len();
            if let Some(frame) = self.check_entry(&mut root, name) {
                self.check_frame(frame);
            }
            for problem in &mut self.out[start..] {
                let span = match &mut problem.details {
                    Details::Scope { span, .. } | Details::Field { span, .. } => span,
                    Details::Reference(missing) => &mut missing.span,
                };
                *span = root.owner.clone();
            }
        }
        self.check_frame(Frame::Block(root));
    }

    fn check_frame(&mut self, root: Frame<'r>) {
        let mut stack = vec![root];
        while let Some(frame) = stack.last_mut() {
            let next = match frame {
                Frame::Block(block) => self.next_child(block),
                Frame::Alternatives(choices) => self.next_alternative(choices).map(Frame::Block),
                Frame::Names(names) => self.next_name_block(names).map(Frame::Block),
            };
            if let Some(next) = next {
                stack.push(next);
            } else if let Some(Frame::Block(block)) = stack.pop()
                && let Some(outer) = block.outer_scope
            {
                self.scope = *outer;
            }
        }
    }

    fn entry_block(&self, entry: &Entry, rule: &'r Rule) -> Option<Block<'r>> {
        let block = entry.value().and_then(plain::block)?;
        let key = entry.key()?;
        Some(self.block(block.syntax(), rule, key.syntax().text_range().into()))
    }

    fn block_fields(
        &self,
        rule: &'r Rule,
        mut rules: Vec<&'r Rule>,
    ) -> (Vec<Field<'r>>, Vec<&'r str>, Vec<&'r Rule>) {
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

    // Scope links retain scope and reference errors. In a parameter
    // block, a literal setter can define a name but a read may never run.
    fn block_names(
        &mut self,
        node: &SyntaxNode,
        rules: Vec<&'r Rule>,
        setters_only: bool,
    ) -> NameCollection<'r> {
        if setters_only && let Some(script) = &mut self.script {
            script.scope(scripts::Constraint::Optional);
        }
        NameCollection {
            link_scope: None,
            parameter: false,
            calls: self.calls.take(),
            node: node.clone(),
            rules: rules.into_iter(),
            problem_start: self.out.len(),
            speculative_calls: Some(self.script_calls.len()),
            flow_start: self.flow.marks.len(),
            setters_from: setters_only.then_some(self.names.len()),
            scopes: self.scopes.take(),
            site_start: self.sites.as_ref().map_or(0, |sites| sites.len()),
        }
    }

    fn next_name_block(&mut self, collection: &mut NameCollection<'r>) -> Option<Block<'r>> {
        // Discard each rule's temporary results before trying another body.
        let check_link = collection.link_scope.is_some() && collection.setters_from.is_none();
        if !check_link {
            if collection.node.kind() == Kind::Region {
                // A guard makes ordinary requirements conditional. Casts inside
                // it still give a definite type whenever the guard runs.
                let nested = self.out.split_off(collection.problem_start);
                self.out.extend(nested.into_iter().filter(|problem| {
                    matches!(&problem.details, Details::Scope { code, arguments, .. }
                        if matches!(code, Code::InvalidScopeCast | Code::RedundantScopeCast)
                            || matches!(arguments.last(), Some(Argument::ScopeCast(_))))
                }));
            } else {
                self.out.truncate(collection.problem_start);
            }
            // A computed key can be tried against several speculative bodies.
            // A region or a scope selector still has a known script category.
            if collection.link_scope.is_none()
                && collection.node.kind() != Kind::Region
                && let Some(start) = collection.speculative_calls
            {
                self.script_calls.truncate(start);
                self.flow.marks.truncate(collection.flow_start);
            }
        }
        if let Some(start) = &mut collection.setters_from {
            names::guard_reads(self.names, *start);
            *start = self.names.len();
        }
        if let Some(rule) = collection.rules.next() {
            let node = &collection.node;
            return Some(self.block(node, rule, node.text_range().into()));
        }
        if let Some(outer) = collection.link_scope.take() {
            if collection.parameter
                && let Some(script) = &mut self.script
            {
                script.scope(scripts::Constraint::EndParameter);
            }
            self.scope = *outer;
        } else if collection.setters_from.is_some()
            && let Some(script) = &mut self.script
        {
            script.scope(scripts::Constraint::EndOptional);
        }
        if check_link {
            let nested = self.out.split_off(collection.problem_start);
            self.out
                .extend(nested.into_iter().filter(|p| match &p.details {
                    Details::Scope { .. } => true,
                    Details::Reference(error) => error.is_typed_reference(),
                    _ => false,
                }));
            if self.mutations
                && let Some(sites) = &mut self.sites
            {
                // A scope link keeps its script category. Known calls still
                // navigate even when unknown commands cannot be diagnosed.
                let navigation = self.navigation;
                sites
                    .extract_if(collection.site_start.., |site| {
                        site.family == crate::ReferenceFamily::Localization
                            || (!navigation && scripts::is_script(&site.expected))
                    })
                    .for_each(drop);
            }
        } else {
            self.calls = collection.calls.take();
            self.scopes = collection.scopes.take();
            if let Some(sites) = &mut self.sites {
                sites.truncate(collection.site_start);
            }
        }
        None
    }

    fn block(&self, node: &SyntaxNode, rule: &'r Rule, owner: Span) -> Block<'r> {
        let children = rule.children();
        let mut rules = self.item.applicable_rules(children);
        // For an empty definition, report unconditional requirements
        // first. A supplied field may change which subtype applies.
        if self.item.subtypes.is_empty()
            && self
                .item
                .emission
                .as_ref()
                .and_then(|e| e.name_entry())
                .is_none()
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
        let (fields, categories, bare) = self.block_fields(rule, rules);
        let open = categories.iter().any(|category| {
            matches!(*category, "trigger" | "effect")
                || self
                    .aliases
                    .get(category)
                    .is_some_and(|a| !a.computed.is_empty())
        });
        Block {
            union: false,
            branches: Default::default(),
            outer_scope: None,
            node: node.clone(),
            children: node.children(),
            rule,
            owner,
            fields,
            categories,
            bare,
            open,
            dynamic: false,
        }
    }

    fn next_child(&mut self, block: &mut Block<'r>) -> Option<Frame<'r>> {
        while let Some(child) = block.children.next() {
            if child.kind() != Kind::Entry
                && let Some(script) = &mut self.script
            {
                block.branches.finish(script);
            }
            if matches!(child.kind(), Kind::Region | Kind::RawRegion) {
                block.dynamic = true;
                if (self.complete || self.script.is_some()) && child.kind() == Kind::Region {
                    return Some(Frame::Names(self.block_names(
                        &child,
                        vec![block.rule],
                        true,
                    )));
                }
                continue;
            }
            if (self.complete
                || self.script.is_some()
                || self.item.emission.is_some()
                || self.supplied_script)
                && child.kind() == Kind::Block
            {
                if let Some(body) = block
                    .bare
                    .iter()
                    .map(|r| resolve(self.rules, r))
                    .find(|r| matches!(r.value, RuleValue::Block(_)))
                {
                    return Some(Frame::Names(self.block_names(&child, vec![body], false)));
                }
                continue;
            }
            if block.union
                && child.kind() == Kind::Scalar
                && let Some(script) = &mut self.script
            {
                script.scope(scripts::Constraint::Arm);
            }
            if child.kind() == Kind::Scalar {
                if self.supplied_script && child.text().contains_char('$') {
                    // An unresolved entry may supply any required field.
                    block.dynamic = true;
                }
                if let Some((operator, value)) = parameterized_operator(&child)
                    && !(self.script.is_some() && child.text().contains_char('$'))
                {
                    // The operator and operand belong to this field, not the bare list.
                    block.children.next();
                    block.children.next();
                    let name = plain::text(&child);
                    if self.script.is_some() {
                        self.script_operator(block, &child, &operator, &value);
                    }
                    for field in &mut block.fields {
                        if field
                            .rule
                            .literal_key()
                            .is_some_and(|key| key.eq_ignore_ascii_case(&name))
                        {
                            field.possible += 1;
                        }
                    }
                } else {
                    if block.script_category().is_some() && child.text().contains_char('$') {
                        self.check_insertion(&child);
                    }
                    if let Some(script) = &mut self.script {
                        script.bare(self.rules, &child, block, &self.scope);
                        if self.targets.is_none()
                            && block.script_category().is_some()
                            && child.text().contains_char('$')
                            && let Some(name) = plain::text(&child)
                                .strip_prefix('$')
                                .and_then(|s| s.strip_suffix('$'))
                        {
                            self.flow
                                .insert(child.text_range().start().into(), name, &self.scope);
                        }
                    }
                    if !block.bare.is_empty() {
                        self.bare_value(&block.bare, &child);
                    }
                }
                continue;
            }
            if self.added_fields.contains_key(&child.text_range().start()) {
                continue;
            }
            if self.item.is_event_scope_declaration(&child) {
                if self.highlights.is_some() {
                    self.highlight_event_scope(child);
                }
                continue;
            }
            if let Some(entry) = Entry::cast(child)
                && let Some(next) = self.check_entry(block, entry)
            {
                if matches!(&next, Frame::Block(child) if child.outer_scope.is_some()) {
                    block.branches.narrow(self);
                }
                return Some(next);
            }
        }
        self.collect_fixes(block);
        if let Some(cursor) = &mut self.cursor {
            cursor.block(block, self.rules, self.aliases, &self.scope);
        }
        if let Some(script) = &mut self.script {
            block.branches.finish(script);
            if block.union {
                script.scope(scripts::Constraint::EndOr);
            }
        }
        if !block.dynamic {
            for field in &block.fields {
                let rule = field.rule;
                if field.seen.count + field.possible < rule.cardinality.min {
                    self.report(
                        block.owner.clone(),
                        Code::MissingField,
                        self.severity(rule, rule.cardinality.soft_min),
                        vec![Argument::FieldName(rule.spelling.clone().unwrap())],
                        vec![],
                    );
                }
            }
        }
        None
    }

    fn check_entry(&mut self, parent: &mut Block<'r>, entry: Entry) -> Option<Frame<'r>> {
        let key = entry.key()?;
        if self
            .cursor
            .as_ref()
            .is_some_and(|cursor| cursor.at(key.syntax()))
        {
            return None;
        }
        let name = plain::text(key.syntax());
        if self.script.is_some() && (parent.union || parent.script_category().is_some()) {
            parent.branches.enter(self, parent.union, &name, &entry);
        }
        let span: Span = key.syntax().text_range().into();
        if targets::save_global(&name).is_some() {
            self.save_scopes.insert(span.start, self.scope.this.clone());
        }
        if name == "inline_script" {
            if self.targets.is_none() {
                self.flow.opaque(span.start);
            }
            parent.dynamic = true;
            if let Some(script) = &mut self.script {
                script.unknown(&self.scope.this);
            }
            let forms = self.rules.macros.get(&name)?;
            return self.check_forms(entry, forms.iter().collect(), None);
        }
        if name.starts_with('@') {
            return None;
        }
        if let Some((prefix, tail)) = name.split_once('$')
            && let Some((_, suffix)) = tail.rsplit_once('$')
        {
            let operand = if self.script.is_some() && parent.script_category() == Some("effect") {
                self.computed_operand(&entry)
            } else {
                None
            };
            // The target's name can be dynamic even when the selector is
            // known. Its block still has independent ROOT and PREV slots.
            if (self.script.is_some() || self.supplied_script)
                && let Some(category) = parent.script_category()
                && entry.value().and_then(plain::block).is_some()
            {
                if let Some(steps) = crate::scope::parse(&self.rules.scopes, &name) {
                    if let Some(script) = &mut self.script {
                        script.target_names(key.syntax(), &steps);
                    }
                    return self.scope_block(category, Selector::DynamicLink(&steps), &entry, span);
                }
                // A substituted event command also has a block operand.
                // Its id or on_action field distinguishes it from a selector.
                if crate::scope::parameter_name(&name).is_some() {
                    if !matches!(operand, Some(targets::Operand::Fire(_))) {
                        return self.scope_block(
                            category,
                            Selector::Parameter {
                                key: key.syntax(),
                                or_arm: parent.union,
                            },
                            &entry,
                            span,
                        );
                    }
                    if self.item.cast_name(&entry).is_some() {
                        self.invalid_cast(span);
                        return None;
                    }
                }
            }
            if self.targets.is_none()
                && parent.script_category() == Some("effect")
                && self.script.is_some()
            {
                let location = entry
                    .value()
                    .filter(|v| v.syntax().kind() == Kind::Scalar)
                    .map_or_else(|| span.clone(), |v| v.syntax().text_range().into());
                self.flow.call(
                    span.start,
                    self.item.origin_at(location),
                    targets::Key::Effect(name.clone()),
                    &self.scope,
                    &entry,
                    operand,
                );
            }
            if let Some(script) = &mut self.script {
                script.dynamic(self.rules, parent, &entry, &self.scope);
            }
            return self.parameterized_entry(parent, &entry, prefix, suffix);
        }

        let folded = name.to_ascii_lowercase();
        let (matched, possible) = self.match_entry(parent, &name, &folded, KeyMatch::Shape);
        for i in possible {
            parent.fields[i].possible += 1;
        }
        match matched {
            EntryMatch::Field { index, mut aliases } => {
                let field = &mut parent.fields[index];
                if field.seen.count == 0 {
                    field.seen.first = span.clone();
                }
                field.seen.count += 1;
                aliases.extend_from_slice(&field.alternatives);
                let next = self.check_forms(entry, aliases, Some(&field.seen));
                field.seen.previous = span;
                return next;
            }
            EntryMatch::Forms(forms) => return self.check_forms(entry, forms, None),
            EntryMatch::Ambiguous => return None,
            EntryMatch::Unmatched => {}
        }

        if let Some(category) = parent.script_category() {
            if let Some(steps) = crate::scope::parse(&self.rules.scopes, &name) {
                return self.scope_block(category, Selector::Link(&steps), &entry, span);
            } else {
                let kind = scripts::kind_for(category).unwrap();
                if let Some(script) = &mut self.script {
                    script.call(kind, &name, &entry, &self.scope);
                }
                if self.known(kind, None, &name) {
                    self.record_script_call(kind, &name, &entry, span);
                } else if category == "effect"
                    && let Some(trigger) = self.declared_target_trigger(parent, &folded)
                {
                    // A misplaced trigger still has a scope requirement. Check
                    // only that requirement, without treating it as an effect.
                    self.check_command_scope(trigger, &name, &span);
                } else if self.targets.is_none() {
                    // A library may call a script supplied by its consumer.
                    self.flow.call(
                        span.start,
                        self.item.origin_at(span),
                        targets::Key::new(kind, &name),
                        &self.scope,
                        &entry,
                        None,
                    );
                }
                if self.complete {
                    self.scripted_call(kind, category, &name, key.syntax());
                    self.target_arguments(kind, &name, &entry);
                }
            }
        } else if !parent.open && !inline_subtype_field(&parent.node, parent.rule.children(), &name)
        {
            self.report(
                span,
                Code::UnknownField,
                self.default,
                vec![Argument::FieldName(name)],
                vec![],
            );
        }
        None
    }

    fn parameterized_entry(
        &mut self,
        parent: &mut Block<'r>,
        entry: &Entry,
        prefix: &str,
        suffix: &str,
    ) -> Option<Frame<'r>> {
        // Expansion can supply one occurrence, but fixed text still
        // rules out unrelated literal fields.
        let prefix = prefix.to_ascii_lowercase();
        let suffix = suffix.to_ascii_lowercase();
        for field in &mut parent.fields {
            if field.rule.literal_key().is_none_or(|key| {
                let key = key.to_ascii_lowercase();
                key.strip_prefix(&prefix)
                    .is_some_and(|rest| rest.ends_with(&suffix))
            }) {
                field.possible += 1;
            }
        }
        if !self.complete && self.script.is_none() {
            return None;
        }
        let block = entry.value().and_then(plain::block)?;
        let clause = if parent.categories.contains(&"effect") {
            self.rules.single_aliases.get("effect_clause")
        } else if self.script.is_some() && parent.categories.contains(&"trigger") {
            self.rules.single_aliases.get("trigger_clause")
        } else {
            None
        };
        let computed = parent
            .fields
            .iter()
            .filter(|field| field.rule.literal_key().is_none())
            .flat_map(|field| field.alternatives.iter().copied());
        let rules: Vec<_> = clause
            .into_iter()
            .chain(computed)
            .map(|rule| resolve(self.rules, rule))
            .collect();
        // A weight in a random list can be unknown while its effect body
        // is unambiguous. Calls inside it can still supply concrete setters.
        let known_body = clause.is_none() && rules.len() == 1;
        let mut collection = self.block_names(block.syntax(), rules, true);
        if known_body {
            collection.speculative_calls = None;
        }
        Some(Frame::Names(collection))
    }

    // A possible occurrence can satisfy a minimum. Only a definite field
    // match lets the caller count the entry toward the maximum.
    fn match_entry(
        &self,
        block: &Block<'r>,
        name: &str,
        folded: &str,
        minimum: KeyMatch,
    ) -> (EntryMatch<'r>, Vec<usize>) {
        let fields = &block.fields;
        let aliases: Vec<_> = block
            .categories
            .iter()
            .filter_map(|category| self.aliases.get(category)?.literal.get(folded))
            .flatten()
            .copied()
            .collect();
        if let Some(index) = fields.iter().position(|f| {
            f.rule
                .literal_key()
                .is_some_and(|literal| literal.eq_ignore_ascii_case(name))
        }) {
            return (EntryMatch::Field { index, aliases }, Vec::new());
        }
        if !aliases.is_empty() {
            // An exact alias can also satisfy a required enum field,
            // e.g. modifier_rule:base and enum[weight_or_base].
            let mut possible = Vec::new();
            for (i, field) in fields.iter().enumerate() {
                if self.computed(field.rule.key.as_ref().unwrap(), name) == Some(KeyMatch::Known) {
                    possible.push(i);
                }
            }
            return (EntryMatch::Forms(aliases), possible);
        }

        let (indices, mut forms) = self.candidates(fields, &block.categories, name, minimum);
        if forms.is_empty() {
            match indices.as_slice() {
                [] => return (EntryMatch::Unmatched, Vec::new()),
                &[index] => return (EntryMatch::Field { index, aliases }, Vec::new()),
                _ => {}
            }
        }
        // A tied field can satisfy its minimum, but another field or alias
        // could own the occurrence, so its maximum is uncertain.
        if forms.is_empty()
            && !(self.complete
                && indices
                    .iter()
                    .any(|&i| self.reference_key(fields[i].rule.key.as_ref().unwrap())))
        {
            return (EntryMatch::Ambiguous, indices);
        }
        for &i in &indices {
            forms.extend_from_slice(&fields[i].alternatives);
        }
        (EntryMatch::Forms(forms), indices)
    }
}

// Resolve callees before callers. Find strongly connected groups with two
// iterative depth-first
// walks (Kosaraju) so deep scripts don't need a deep Rust call stack.
pub(crate) fn components<T: Ord + Copy>(edges: &BTreeMap<T, Vec<T>>) -> Vec<Vec<T>> {
    let mut readers = BTreeMap::new();
    for (&caller, targets) in edges {
        for &callee in targets {
            readers.entry(callee).or_insert_with(Vec::new).push(caller);
        }
    }

    let mut seen = BTreeSet::new();
    let mut order = Vec::new();
    for &start in edges.keys() {
        let mut stack = vec![(start, false)];
        while let Some((key, finish)) = stack.pop() {
            if finish {
                order.push(key);
            } else if seen.insert(key) {
                stack.push((key, true));
                if let Some(callers) = readers.get(&key) {
                    stack.extend(callers.iter().map(|&caller| (caller, false)));
                }
            }
        }
    }

    let mut groups = Vec::new();
    for start in order.into_iter().rev() {
        if !seen.remove(&start) {
            continue;
        }
        let mut group = Vec::new();
        let mut stack = vec![start];
        while let Some(key) = stack.pop() {
            group.push(key);
            for &target in &edges[&key] {
                if seen.remove(&target) {
                    stack.push(target);
                }
            }
        }
        groups.push(group);
    }
    groups
}
