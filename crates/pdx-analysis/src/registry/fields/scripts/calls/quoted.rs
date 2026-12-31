//! Check caller-supplied script at each insertion site. Module blocks already
//! have source syntax. Only native quoted arguments and defaults need parsing.
use super::{Call, Checker, Context, Inputs, ScopeType, inline};
use crate::registry::fields::targets;
use crate::{
    CallableScript, Diagnostic, Item, Origin, SavedTargets, Severity,
    registry::{
        fields::{names, scripts::infer::Source},
        variables,
    },
};
use pdxscript::script::{
    Mode, parse_syntax,
    syntax::{Kind, SyntaxNode},
};
use std::{
    collections::{HashMap, hash_map::Entry},
    sync::Arc,
};

#[derive(Debug, PartialEq, Eq)]
pub(in crate::registry::fields::scripts) struct Text {
    token: rowan::GreenToken,
    start: usize,
    parent: Option<Arc<inline::SourceMap>>,
    enclosing: Option<Arc<variables::FileVariables>>,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Script {
    Quoted(Box<Text>),
    Block(Box<Parsed>),
}

impl Script {
    fn enables_region(&self) -> bool {
        match self {
            Self::Block(_) => true,
            Self::Quoted(text) => text.has_assignment(),
        }
    }

    pub(super) fn block(checker: &Checker, node: &SyntaxNode, origin: Origin) -> Self {
        let offset = checker.item.offset + usize::from(node.text_range().start());
        let end = checker.item.offset + usize::from(node.text_range().end());
        let item = Item {
            emission: None,
            origin,
            map: checker.item.map.clone(),
            offset,
            syntax: node.green().into_owned(),
            subtypes: Default::default(),
        };
        // File variables have already been resolved at their original offsets.
        let values = checker
            .variables
            .range(offset..end)
            .map(|(&at, value)| (at, value.clone()))
            .collect();
        Self::Block(Box::new(Parsed {
            item,
            values,
            bindings: None,
        }))
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Parsed {
    item: Item,
    values: variables::Values,
    bindings: Option<Arc<variables::FileVariables>>,
}

#[derive(Default)]
pub(super) struct Fields {
    pub(super) navigation: bool,
    pub(super) ambiguous: std::collections::BTreeSet<(String, String)>,
    pub(super) event_edits: Vec<(crate::Location, String)>,
    pub(super) script_blocks: Vec<crate::Location>,
    inline_text: Vec<crate::registry::fields::inline_text::Slot>,
    pub(super) calls: Vec<(Call, Option<Source>)>,
    pub(super) names: Vec<names::Occurrence>,
    pub(super) asset_uses: Vec<crate::ResolvedReference>,
    pub(super) diagnostics: Vec<Diagnostic>,
    deferred: Vec<Call>,
    saves: SavedTargets,
    flow: Option<ArgumentFlow>,
}

struct ArgumentFlow {
    origins: Arc<targets::Origins>,
    bodies: Vec<(Origin, String, targets::Body)>,
}

struct Insertion {
    category: &'static str,
    scope: Context,
    source: Option<Source>,
    guarded: bool,
}

// A field or nested call can fail in several insertion contexts. Keep one
// report per distinct failure, with all the body uses that produced it.
pub(super) fn merge_diagnostics(errors: &mut Vec<Diagnostic>) {
    if errors.len() < 2 {
        return;
    }
    let mut seen = HashMap::new();
    for error in std::mem::take(errors) {
        let key = (
            error.location.clone(),
            error.code,
            error.severity,
            error.arguments.clone(),
            // Inline grouping distinguishes separate calls to one template.
            inline::script_name(&error.location.path).and_then(|_| error.related.first().cloned()),
        );
        match seen.entry(key) {
            Entry::Vacant(slot) => {
                slot.insert(errors.len());
                errors.push(error);
            }
            Entry::Occupied(slot) => {
                let related = &mut errors[*slot.get()].related;
                for site in error.related {
                    if !related.contains(&site) {
                        related.push(site);
                    }
                }
            }
        }
    }
}

impl Text {
    pub(in crate::registry::fields::scripts) fn from_scalar(
        item: &Item,
        node: &SyntaxNode,
    ) -> Option<Box<Self>> {
        let token = node.first_token()?;
        (token.kind() == Kind::Quoted).then(|| {
            Box::new(Self {
                start: item.offset + usize::from(token.text_range().start()),
                token: token.green().to_owned(),
                parent: item.map.clone(),
                enclosing: None,
            })
        })
    }

    pub(super) fn name_origin(&self, value: &Origin) -> Origin {
        let text = self.token.text();
        if text.len() < 2 || !text.ends_with('"') {
            return value.clone();
        }
        let range = self.start + 1..self.start + text.len() - 1;
        if let Some(parent) = &self.parent {
            return parent.author_origin(range);
        }
        let mut origin = value.clone();
        origin.source.range = range;
        origin
    }

    // A literal assignment cannot turn into `no` when an outer parameter
    // supplies just part of the script. Ignore assignments in defaults.
    fn has_assignment(&self) -> bool {
        self.token
            .text()
            .split('$')
            .step_by(2)
            .any(|part| part.contains('='))
    }

    fn parse(
        &self,
        inputs: &Inputs,
        origin: &Origin,
        errors: &mut Vec<Diagnostic>,
    ) -> Option<Parsed> {
        let (text, map) = inline::SourceMap::quoted(
            self.token.text(),
            &origin.source.path,
            self.start,
            self.parent.clone(),
        );
        let tree = parse_syntax(&text, Mode::Plain);
        let item = Item {
            emission: None,
            origin: origin.clone(),
            map: Some(map.into()),
            offset: 0,
            syntax: tree.syntax().green().into_owned(),
            subtypes: Default::default(),
        };
        for mut error in crate::tree_diagnostics(&origin.source.path, &tree) {
            let at = item.origin_at(error.location.range.clone());
            inline::locate(&mut error, at);
            errors.push(error);
        }
        if tree.error().is_some() {
            return None;
        }
        if !text.contains('@') {
            return Some(Parsed {
                item,
                values: variables::Values::new(),
                bindings: None,
            });
        }
        let mut report = variables::Report::default();
        let check = if inputs.complete {
            variables::Check::Diagnostics(&mut report)
        } else {
            variables::Check::FormsOnly
        };
        let mut bindings = variables::collect(tree.root(), item.map.as_ref());
        bindings.enclosing = self.enclosing.clone();
        let values = bindings.resolve(inputs.db, inputs.project, inputs.file, check);
        errors.extend(report.diagnostics);
        Some(Parsed {
            item,
            values,
            bindings: Some(Arc::new(bindings)),
        })
    }
}

impl Inputs<'_> {
    pub(in crate::registry::fields) fn inline_arguments(
        &self,
        calls: &[Call],
    ) -> Vec<crate::registry::fields::inline_text::Slot> {
        let mut fields = Fields::default();
        self.walk_script_arguments(calls, &mut fields);
        fields.inline_text
    }

    pub(in crate::registry::fields) fn save_argument_targets(
        &self,
        calls: &[Call],
        saves: &mut SavedTargets,
    ) {
        let mut fields = Fields::default();
        self.walk_script_arguments(calls, &mut fields);
        for (name, values) in fields.saves {
            saves.entry(name).or_default().extend(values);
        }
        for (call, _) in fields.calls {
            call.save_targets(self.local, self.libraries, self.rules, saves);
        }
    }

    pub(in crate::registry::fields) fn attach_argument_flows(
        &self,
        calls: &[Call],
        flow: &mut targets::FileFlow,
    ) {
        let mut fields = Fields {
            flow: Some(ArgumentFlow {
                origins: std::mem::take(&mut flow.origins),
                bodies: Vec::new(),
            }),
            ..Default::default()
        };
        self.walk_script_arguments(calls, &mut fields);
        let mut quoted = fields.flow.unwrap();
        flow.origins = quoted.origins;
        targets::Body::attach_quotes(flow, &mut quoted.bodies);
    }

    pub(super) fn walk_script_arguments(&self, calls: &[Call], fields: &mut Fields) {
        for call in calls {
            call.check_script_arguments(self, fields, false);
        }
        // A supplied action can itself call a script with script arguments.
        // Only descend into the text of the call, never the callee's body.
        let mut nested = Vec::new();
        while !fields.calls.is_empty() {
            for (call, site) in std::mem::take(&mut fields.calls) {
                call.check_script_arguments(self, fields, false);
                nested.push((call, site));
            }
        }
        fields.calls = nested;
        while let Some(call) = fields.deferred.pop() {
            call.check_script_arguments(self, fields, true);
        }
    }
}

// A forwarded guard can leave both a script and a scalar use possible.
// Only use this fallback for rendering, never to diagnose an inactive site.
fn deferred_category(
    target: &CallableScript,
    parameter: &str,
    test: impl Fn(&str, crate::RegionTest) -> Option<bool>,
) -> Option<&'static str> {
    if let Some((category, _)) = target.signature.parameters.get(parameter)?.ty.script() {
        return Some(category);
    }
    let checks = target.argument_checks?.get(parameter)?;
    checks.iter().find_map(|check| {
        let (category, _) = check.ty.script()?;
        check
            .when
            .iter()
            .all(|(key, &expected)| test(key, expected) != Some(false))
            .then_some(category)
    })
}

impl Call {
    pub(in crate::registry::fields) fn has_block_argument(&self) -> bool {
        self.arguments
            .iter()
            .any(|arg| matches!(arg.script, Some(Script::Block(_))))
    }

    pub(in crate::registry::fields) fn has_script_argument(&self) -> bool {
        self.arguments.iter().any(|arg| arg.script.is_some())
    }

    fn check_script_arguments(&self, inputs: &Inputs, fields: &mut Fields, emit_only: bool) {
        if !self.has_script_argument() {
            return;
        }
        let Some(target) = inputs.signature(&self.target) else {
            return;
        };
        for arg in &self.arguments {
            let Some(script) = arg.script.as_ref() else {
                continue;
            };
            let test = |name: &str, expected: crate::RegionTest| {
                if name == arg.name && script.enables_region() {
                    Some(expected.supplied == Some(true))
                } else {
                    self.test_result(name, expected)
                }
            };
            let uses = self.insertions(
                inputs,
                &target,
                &arg.name,
                !arg.guard.is_empty(),
                |name, expected| test(name, expected) == Some(true),
            );
            let site = (&self.origin, arg.name.as_str());
            match script {
                Script::Quoted(raw) => {
                    if !emit_only {
                        raw.check(inputs, fields, &arg.value, site, uses);
                    }
                }
                Script::Block(parsed) => {
                    let category = uses
                        .first()
                        .map(|site| site.category)
                        .or_else(|| deferred_category(&target, &arg.name, test));
                    let Some(category) = category else { continue };
                    fields.script_blocks.push(arg.value.source.clone());
                    if emit_only || uses.is_empty() {
                        parsed.collect_deferred_calls(inputs, fields, site, category);
                    } else {
                        parsed.check(inputs, fields, site, uses);
                    }
                }
            }
        }
    }

    pub(super) fn check_quoted_default(
        &self,
        inputs: &Inputs,
        fields: &mut Fields,
        target: &CallableScript,
        parameter: &str,
        raw: &Text,
    ) {
        // Other arguments are unknown at declaration time. Check all sites
        // reachable when this parameter is absent, including guarded ones.
        let uses = self.insertions(inputs, target, parameter, false, |name, expected| {
            name != parameter || expected.omitted
        });
        raw.check(
            inputs,
            fields,
            &self.origin,
            (&self.origin, parameter),
            uses,
        );
    }

    fn insertions(
        &self,
        inputs: &Inputs,
        target: &CallableScript,
        parameter: &str,
        guarded: bool,
        active: impl Fn(&str, crate::RegionTest) -> bool,
    ) -> Vec<Insertion> {
        let Some(checks) = target.argument_checks.and_then(|all| all.get(parameter)) else {
            return Vec::new();
        };
        let sources = inputs
            .local
            .insertions
            .get(&self.target)
            .and_then(|p| p.get(parameter));
        checks
            .iter()
            .filter_map(|check| {
                let (category, ty) = check.ty.script()?;
                if !check
                    .when
                    .iter()
                    .all(|(name, &expected)| active(name, expected))
                {
                    return None;
                }
                let mut scope = self.insertion_context(check, inputs);
                // A caller in an open body can have fewer known slots than
                // the requirements already proved for this insertion.
                if !matches!(scope.this.ty, ScopeType::Types(_))
                    && matches!(ty, ScopeType::Types(_))
                {
                    scope.this.ty = ty.clone();
                }
                let source = sources
                    .and_then(|s| s.get(check))
                    .cloned()
                    .map(Source::Insertions)
                    .or_else(|| {
                        target.sources.map(|sources| {
                            Source::Library(sources.iter().cloned().collect::<Vec<_>>().join(", "))
                        })
                    });
                Some(Insertion {
                    category,
                    scope,
                    source,
                    guarded: self.guarded || guarded,
                })
            })
            .collect()
    }
}

impl Text {
    fn check(
        &self,
        inputs: &Inputs,
        fields: &mut Fields,
        value: &Origin,
        site: (&Origin, &str),
        uses: Vec<Insertion>,
    ) {
        if uses.is_empty() {
            return;
        }
        let Some(parsed) = self.parse(inputs, value, &mut fields.diagnostics) else {
            return;
        };
        parsed.check(inputs, fields, site, uses);
    }
}

impl Parsed {
    // An unresolved guard can enable a nested call at runtime. Select its
    // rules for rendering, without reporting errors or recording effects.
    fn collect_deferred_calls(
        &self,
        inputs: &Inputs,
        fields: &mut Fields,
        (call, parameter): (&Origin, &str),
        category: &'static str,
    ) {
        let mut ignored = Fields::default();
        Insertion {
            category,
            scope: Context::open(),
            source: None,
            guarded: true,
        }
        .check(inputs, self, &mut ignored, call, parameter);
        fields.event_edits.extend(ignored.event_edits);
        fields.inline_text.extend(ignored.inline_text);
        fields
            .deferred
            .extend(ignored.calls.into_iter().map(|(call, _)| call));
    }

    fn check(
        &self,
        inputs: &Inputs,
        fields: &mut Fields,
        (call, parameter): (&Origin, &str),
        uses: Vec<Insertion>,
    ) {
        for insertion in uses {
            insertion.check(inputs, self, fields, call, parameter);
            if fields.flow.is_some() {
                break;
            }
        }
    }
}

impl Insertion {
    fn check(
        self,
        inputs: &Inputs,
        parsed: &Parsed,
        fields: &mut Fields,
        site: &Origin,
        parameter: &str,
    ) {
        let (clause, kind) = if self.category == "trigger" {
            ("trigger_clause", "scripted_trigger")
        } else {
            ("effect_clause", "scripted_effect")
        };
        let Some(rule) = inputs
            .rules
            .single_aliases
            .get(clause)
            .or_else(|| inputs.rules.bodies.get(kind)?.first())
        else {
            return;
        };
        let item = &parsed.item;
        let names_start = fields.names.len();
        let mut calls = Vec::new();
        let mut event_calls = Vec::new();
        let collect = fields.flow.is_some();
        let mut checker = Checker {
            cursor: None,
            highlights: None,
            added_fields: Default::default(),
            inline_text: &mut fields.inline_text,
            event_names: inputs.event_names,
            event_edits: &mut fields.event_edits,
            contracts: crate::registry::event_contracts::contracts(inputs.db, inputs.project),
            declaration_path: &inputs.file.path(inputs.db).to_string_lossy(),
            asset_links: Vec::new(),
            db: inputs.db,
            project: inputs.project,
            scope: if collect { Context::open() } else { self.scope },
            script: None,
            supplied_script: true,
            script_calls: &mut calls,
            caller: None,
            calls: collect.then_some(&mut event_calls),
            item,
            name_field: None,
            variables: &parsed.values,
            signatures: Some(&inputs.local.signatures),
            libraries: inputs.libraries,
            saves: &mut fields.saves,
            targets: (!collect).then_some(inputs.targets),
            flow: targets::Collector::new(inputs.file),
            literal_values: Default::default(),
            target_calls: Default::default(),
            save_scopes: Default::default(),
            names: &mut fields.names,
            aliases: inputs.aliases,
            out: Vec::new(),
            navigation: fields.navigation,
            ambiguous: &mut fields.ambiguous,
            mutations: false,
            sites: Some(&mut fields.asset_uses),
            scopes: None,
            rules: inputs.rules,
            indexes: &inputs.indexes,
            enums: inputs.enums,
            localization: inputs.localization.as_ref(),
            complete: inputs.complete,
            default: Severity::Error,
        };
        let root = checker.block(&item.syntax(), rule, 0..0);
        checker.check_block(root);
        checker.collect_targets();
        if let Some(quoted) = &mut fields.flow
            && let Some(body) = checker
                .flow
                .finish(targets::Key::Quote, item, &mut quoted.origins)
        {
            quoted
                .bodies
                .push((site.clone(), parameter.to_string(), body));
        }
        let start = fields.diagnostics.len();
        checker.finish(&mut fields.diagnostics);
        if let Some(source) = &self.source {
            source.attach_to_scopes(&mut fields.diagnostics[start..]);
        }
        if self.guarded {
            names::guard_reads(&mut fields.names, names_start);
        }
        for mut call in calls {
            call.guarded |= self.guarded;
            for arg in &mut call.arguments {
                if let Some(Script::Quoted(text)) = arg.script.as_mut() {
                    text.enclosing = parsed.bindings.clone();
                }
            }
            fields.calls.push((call, self.source.clone()));
        }
    }
}
