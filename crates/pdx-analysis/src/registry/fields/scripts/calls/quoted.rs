//! Check quoted arguments and defaults after resolving the callee's signature.
//! Keep diagnostics on the quoted text and evaluate it at each insertion site.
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

struct Parsed {
    item: Item,
    values: variables::Values,
    bindings: Option<Arc<variables::FileVariables>>,
}

#[derive(Default)]
pub(super) struct Fields {
    pub(super) calls: Vec<(Call, Option<Source>)>,
    pub(super) names: Vec<names::Occurrence>,
    pub(super) asset_uses: Vec<crate::ResolvedReference>,
    pub(super) diagnostics: Vec<Diagnostic>,
    saves: SavedTargets,
    flow: Option<QuotedFlow>,
}

struct QuotedFlow {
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
    pub(in crate::registry::fields) fn save_quoted_targets(
        &self,
        calls: &[Call],
        saves: &mut SavedTargets,
    ) {
        let fields = self.quoted_fields(calls);
        for (name, values) in fields.saves {
            saves.entry(name).or_default().extend(values);
        }
        for (call, _) in fields.calls {
            call.save_targets(self.local, self.libraries, self.rules, saves);
        }
    }

    pub(in crate::registry::fields) fn attach_quoted_flows(
        &self,
        calls: &[Call],
        flow: &mut targets::FileFlow,
    ) {
        let mut fields = Fields {
            flow: Some(QuotedFlow {
                origins: std::mem::take(&mut flow.origins),
                bodies: Vec::new(),
            }),
            ..Default::default()
        };
        self.walk_quoted(calls, &mut fields);
        let mut quoted = fields.flow.unwrap();
        flow.origins = quoted.origins;
        targets::Body::attach_quotes(flow, &mut quoted.bodies);
    }

    pub(super) fn quoted_fields(&self, calls: &[Call]) -> Fields {
        let mut fields = Fields::default();
        self.walk_quoted(calls, &mut fields);
        fields
    }

    pub(super) fn walk_quoted(&self, calls: &[Call], fields: &mut Fields) {
        for call in calls {
            call.check_quoted(self, fields);
        }
        // A supplied action can itself call a script with quoted arguments.
        // Only descend into the text of the call, never the callee's body.
        let mut nested = Vec::new();
        while !fields.calls.is_empty() {
            for (call, site) in std::mem::take(&mut fields.calls) {
                call.check_quoted(self, fields);
                nested.push((call, site));
            }
        }
        fields.calls = nested;
    }
}

impl Call {
    pub(in crate::registry::fields) fn has_quoted_argument(&self) -> bool {
        self.arguments.iter().any(|arg| arg.quoted.is_some())
    }

    fn check_quoted(&self, inputs: &Inputs, fields: &mut Fields) {
        if !self.has_quoted_argument() {
            return;
        }
        let Some(target) = inputs.signature(&self.target) else {
            return;
        };
        for arg in &self.arguments {
            let Some(raw) = &arg.quoted else { continue };
            let uses = self.insertions(
                inputs,
                &target,
                &arg.name,
                !arg.guard.is_empty(),
                |name, expected| {
                    if name == arg.name && raw.has_assignment() {
                        expected.supplied == Some(true)
                    } else {
                        self.matches_test(name, expected)
                    }
                },
            );
            raw.check(inputs, fields, &arg.value, (&self.origin, &arg.name), uses);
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
        (call, parameter): (&Origin, &str),
        uses: Vec<Insertion>,
    ) {
        if uses.is_empty() {
            return;
        }
        let Some(parsed) = self.parse(inputs, value, &mut fields.diagnostics) else {
            return;
        };
        for insertion in uses {
            insertion.check(inputs, &parsed, fields, call, parameter);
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
                if let Some(text) = &mut arg.quoted {
                    text.enclosing = parsed.bindings.clone();
                }
            }
            fields.calls.push((call, self.source.clone()));
        }
    }
}
