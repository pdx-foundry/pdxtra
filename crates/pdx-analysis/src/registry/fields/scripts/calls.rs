//! Check only the calls that survived rule selection. Keep call sites out
//! of exported signatures, including when the whole project is a library.
mod blocks;
mod names;
mod quoted;
mod substitute;
use super::{
    Checker, Context, Key, Libraries, Report, ScopeSlot, ScopeType, Span, argument_nodes, plain,
    types,
};
use crate::{
    Argument, CallableScript, Code, Diagnostic, File, Origin, ParameterType, Project, Required,
    ScriptSignature, Severity,
    localization::Lookup,
    registry::{
        fields::{
            Index,
            analysis::{Enums, FieldPass},
            asset_checks, index,
            references::{checks_kind, known},
            targets,
            values::deferred,
        },
        inline,
        variables::{Resolved, VariableForm},
    },
    scope,
};
pub(in crate::registry::fields) use names::NameSites;
use pdx_rules::Rules;
use pdxscript::script::syntax::{Entry, Kind, Value};
pub(super) use quoted::Text;
use salsa::Database;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, PartialEq, Eq)]
pub(in crate::registry::fields) struct Call {
    target: Key,
    origin: Origin,
    scope: Context,
    arguments: Vec<Supplied>,
    dynamic: bool,
    // The enclosing script's call decides whether to instantiate these names.
    guarded: bool,
}

#[derive(Debug, PartialEq, Eq)]
struct Supplied {
    name: String,
    key: Origin,
    value: Origin,
    // A block has no scalar form.
    scalar: Option<Resolved>,
    // Only the resolved signature can tell whether the value supplies script.
    script: Option<quoted::Script>,
    guard: BTreeMap<String, crate::RegionTest>,
}

impl Call {
    pub(in crate::registry::fields) fn argument_scopes(
        &self,
        checks: &crate::ParameterChecks,
        name: &str,
    ) -> Vec<(Context, ScopeType)> {
        checks
            .get(name)
            .into_iter()
            .flatten()
            .filter(|check| self.active(&check.when))
            .filter_map(|check| {
                let ParameterType::Scope(expected) = &check.ty else {
                    return None;
                };
                Some((self.scope.at_use(&check.scope), expected.clone()))
            })
            .collect()
    }
}

impl Checker<'_> {
    pub(in crate::registry::fields) fn record_script_call(
        &mut self,
        kind: &str,
        id: &str,
        entry: &Entry,
        span: Span,
    ) {
        if let Some(sites) = &mut self.scopes {
            let has_arguments = entry
                .value()
                .and_then(plain::block)
                .is_some_and(|args| args.syntax().children().next().is_some());
            sites.push(crate::ScopeSite {
                category: kind.into(),
                name: id.into(),
                operand: crate::ScopeOperand::Script { has_arguments },
                this: self.scope.this.ty.clone(),
                origin: self.item.origin_at(span),
            });
            return;
        }
        self.highlight(span.clone(), crate::HighlightKind::for_name(kind), false);
        if self.mutations && self.highlights.is_none() {
            return;
        }
        if self.targets.is_none() {
            self.flow.call(
                span.start,
                self.item.origin_at(span.clone()),
                targets::Key::new(kind, id),
                &self.scope,
                entry,
                None,
            );
        }
        let mut call = Call {
            target: Key {
                kind: kind.into(),
                id: id.into(),
            },
            origin: self.item.origin_at(span),
            scope: self.scope.clone(),
            arguments: Vec::new(),
            guarded: (self.script.is_some() || self.supplied_script)
                && entry.syntax().ancestors().any(|n| n.kind() == Kind::Region),
            dynamic: matches!(entry.value(), Some(Value::Scalar(s)) if s.syntax().text().contains_char('$')),
        };
        if let Some(args) = entry.value().and_then(plain::block) {
            argument_nodes(args.syntax(), |node| {
                if node.kind() == Kind::RawRegion
                    || (node.kind() == Kind::Scalar && node.text().contains_char('$'))
                {
                    call.dynamic = true;
                    return;
                }
                let Some(entry) = Entry::cast(node) else {
                    return;
                };
                let Some(guard) = super::parameters::argument_guard(entry.syntax()) else {
                    return;
                };
                let Some(key) = entry.key() else { return };
                let name = plain::text(key.syntax());
                if name == "inline_script" || deferred(&name) {
                    call.dynamic = true;
                    return;
                }
                if self.highlights.is_some()
                    && let Some(script) = super::super::analysis::script_inference(
                        self.db,
                        self.project,
                    )
                    .callable(kind, id, self.libraries)
                    && let Some(parameter) = script.signature.parameters.get(&name)
                {
                    self.highlight(
                        key.syntax().text_range().into(),
                        crate::HighlightKind::Parameter,
                        false,
                    );
                    if parameter.ty.reads_scope()
                        && let Some(Value::Scalar(value)) = entry.value()
                        && scope::parse(&self.rules.scopes, &plain::text(value.syntax())).is_some()
                    {
                        self.highlight_scope(value.syntax());
                    }
                }
                let key = self.item.origin_at(key.syntax().text_range().into());
                let (value, scalar, script) = match entry.value() {
                    Some(value) => {
                        let range: Span = value.syntax().text_range().into();
                        let at = self.item.author_origin(range.clone());
                        match value {
                            Value::Scalar(v) => (
                                at,
                                Some(self.scalar(v.syntax())),
                                quoted::Text::from_scalar(self.item, v.syntax())
                                    .map(quoted::Script::Quoted),
                            ),
                            Value::Block(block)
                                if crate::engine::is_augmented(&at.source.path)
                                    && self
                                        .item
                                        .map
                                        .as_ref()
                                        .is_none_or(|map| map.argument_start().is_none()) =>
                            {
                                // Target operations in an argument run only at insertion sites.
                                self.literal_values.insert(range.start);
                                let script =
                                    quoted::Script::block(self, block.syntax(), at.clone());
                                (at, None, Some(script))
                            }
                            _ => (at, None, None),
                        }
                    }
                    None => (key.clone(), Some(Resolved::Deferred), None),
                };
                call.arguments.push(Supplied {
                    name,
                    key,
                    value,
                    scalar,
                    script,
                    guard,
                });
            });
        }
        if let Some(cursor) = &mut self.cursor
            && cursor.inside(self.item, entry)
            && let Some(script) = super::super::analysis::script_inference(self.db, self.project)
                .callable(kind, id, self.libraries)
        {
            if let Some(target) = &cursor.hover {
                if *target == call.origin.source
                    || call.arguments.iter().any(|arg| arg.key.source == *target)
                {
                    cursor.describe_script(self.rules, kind, id, script.signature, &self.scope);
                }
            } else {
                cursor.arguments(entry, id, &call, script, &self.scope);
            }
        }
        self.script_calls.push(call);
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(in crate::registry::fields) struct Verification {
    pub diagnostics: Vec<Diagnostic>,
    pub event_edits: Vec<(crate::Location, String)>,
    pub script_blocks: Vec<crate::Location>,
    pub called: BTreeMap<String, BTreeSet<String>>,
    pub contradictions: BTreeMap<String, usize>,
    pub names: names::Checks,
}

pub(in crate::registry::fields) struct Inputs<'a> {
    db: &'a dyn Database,
    project: Project,
    file: File,
    local: &'a Report,
    indexes: Vec<&'a Index>,
    libraries: &'a Libraries,
    rules: &'a Rules,
    aliases: &'a BTreeMap<&'a str, super::super::Aliases<'a>>,
    enums: &'a Enums,
    complete: bool,
    event_names: Option<&'a crate::registry::event_names::Names>,
    localization: Option<Lookup<'a>>,
    targets: &'a targets::Types,
}

impl<'a> Inputs<'a> {
    pub(in crate::registry::fields) fn new(
        db: &'a dyn Database,
        project: Project,
        file: File,
        pass: FieldPass,
        local: &'a Report,
        enums: &'a Enums,
        targets: &'a targets::Types,
    ) -> Self {
        let complete = pass.complete(db, project);
        Self {
            db,
            project,
            file,
            local,
            indexes: std::iter::once(index(db, project, complete))
                .chain(project.libraries(db).map(|f| &f.ids))
                .collect(),
            libraries: super::libraries(db, project),
            rules: project.rules(db),
            aliases: &crate::registry::rule_tables(db, project)
                .borrow_dependent()
                .aliases,
            enums,
            complete,
            event_names: crate::engine::is_augmented(file.path(db))
                .then(|| crate::registry::event_names::names(db, project)),
            localization: matches!(pass, FieldPass::Check(true)).then(|| Lookup::new(db, project)),
            targets,
        }
    }

    pub(in crate::registry::fields) fn verify<'b>(
        &self,
        calls: &[Call],
        defaults: impl Iterator<Item = &'b super::Body>,
        mut sites: Option<NameSites>,
    ) -> Verification {
        let navigation = sites.as_ref().is_some_and(|s| s.navigation);
        let mut check = |call: &Call, result: &mut Verification, seen: &mut _| {
            if sites.is_none()
                && let Some(names) = self.libraries.conflicts.get(&call.target)
            {
                let mut warning = diagnostic(
                    &call.origin,
                    Code::ConflictingSignatures,
                    vec![
                        Argument::Id(call.target.id.clone()),
                        Argument::Library(names.clone()),
                    ],
                );
                warning.severity = Severity::Warning;
                result.diagnostics.push(warning);
            }
            let Some(target) = self.signature(&call.target) else {
                return;
            };
            if sites.is_none() {
                call.check_signature(self, &target, result);
            } else if let Some(sites) = sites.as_mut().filter(|s| s.navigation) {
                call.argument_sites(self, &target, sites.out);
            }
            if !call.guarded
                && let Some(templates) = target.name_templates
            {
                call.check_names(self, &target, templates, result, seen, sites.as_mut());
            }
        };

        let mut result = Verification::default();
        let mut arguments = quoted::Fields::default();
        arguments.navigation = navigation;
        for body in defaults {
            self.check_defaults(body, &mut arguments);
        }
        self.walk_script_arguments(calls, &mut arguments);
        result.event_edits = arguments.event_edits;
        result.script_blocks = arguments.script_blocks;
        result.names.include_quoted(arguments.names);
        result.diagnostics = arguments.diagnostics;
        if !result.script_blocks.is_empty() {
            blocks::validate(
                self.db,
                self.file,
                &result.script_blocks,
                &mut result.diagnostics,
            );
        }
        result.names.asset_uses = arguments.asset_uses;
        for (call, insertion) in arguments.calls {
            let start = result.diagnostics.len();
            check(&call, &mut result, &mut Default::default());
            if let Some(source) = insertion {
                source.attach_to_scopes(&mut result.diagnostics[start..]);
            }
        }
        quoted::merge_diagnostics(&mut result.diagnostics);

        let mut seen = std::collections::HashSet::new();
        for call in calls {
            check(call, &mut result, &mut seen);
        }
        if let Some(sites) = sites.filter(|s| s.navigation) {
            sites.ambiguous.extend(arguments.ambiguous);
            sites.out.append(&mut result.names.asset_uses);
            for name in result.names.occurrences() {
                name.navigation_sites(sites.out);
            }
        }
        result
    }

    fn signature(&self, key: &Key) -> Option<CallableScript<'a>> {
        let Key { kind, id } = key;
        self.local.callable(kind, id, self.libraries)
    }
}

impl Call {
    fn argument_sites(
        &self,
        inputs: &Inputs,
        target: &CallableScript,
        out: &mut Vec<crate::ResolvedReference>,
    ) {
        for arg in &self.arguments {
            let Some(Resolved::Literal(id)) = &arg.scalar else {
                continue;
            };
            let Some(parameter) = target.signature.parameters.get(&arg.name) else {
                continue;
            };
            let mut record = |kind: &str, id: &str| {
                out.push(crate::ResolvedReference {
                    family: crate::ReferenceFamily::Definition,
                    expected: kind.into(),
                    id: inputs.reference_id(kind, id).into(),
                    origin: arg.name_origin(),
                })
            };
            if let Some(checks) = target
                .argument_checks
                .and_then(|checks| checks.get(&arg.name))
            {
                for check in checks.iter().filter(|check| self.active(&check.when)) {
                    argument_ids(&check.ty, id, &mut record);
                }
            } else {
                argument_ids(&parameter.ty, id, &mut record);
            }
        }
    }

    fn check_signature(&self, inputs: &Inputs, target: &CallableScript, result: &mut Verification) {
        if target.sources.is_none()
            && matches!(&self.scope.this.ty, ScopeType::Types(t) if !t.is_empty())
        {
            result
                .called
                .entry(self.target.kind.clone())
                .or_default()
                .insert(self.target.id.clone());
        }
        let mut findings = self.check_scopes(inputs, target.signature);
        if !findings.is_empty() {
            *result
                .contradictions
                .entry(self.target.kind.clone())
                .or_default() += 1;
        }
        self.check_arguments(inputs, target, &mut findings, result);
        if let Some(sources) = target.sources {
            for error in &mut findings {
                error.arguments.push(Argument::Library(
                    sources.iter().cloned().collect::<Vec<_>>().join(", "),
                ));
            }
        }
        result.diagnostics.extend(findings);
    }

    fn check_scopes(&self, inputs: &Inputs, signature: &ScriptSignature) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        let tables = &inputs.rules.scopes;
        for (&slot, required) in &signature.scopes {
            let ScopeType::Types(types) = required else {
                continue;
            };
            let actual = self.scope.slot(slot);
            let Some(found) = actual.rejected(tables, types) else {
                continue;
            };
            let ScopeType::Types(rejected) = &found.ty else {
                continue;
            };
            let display = |names: &BTreeSet<String>| {
                names
                    .iter()
                    .map(|s| tables.display_name(s))
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            let name = match slot {
                ScopeSlot::This => "THIS".into(),
                ScopeSlot::Root => "ROOT".into(),
                ScopeSlot::From(n) => "FROM".repeat(n),
                ScopeSlot::Prev(n) => "PREV".repeat(n),
            };
            let mut error = diagnostic(
                &self.origin,
                Code::ScopeMismatch,
                vec![
                    Argument::FieldName(self.target.id.clone()),
                    Argument::ScopeSlot(name),
                    Argument::ExpectedForm(display(types)),
                    found.origin.scope_argument(display(rejected)),
                ],
            );
            error.scope_source = found.source;
            if let Some(uses) = inputs.local.sources.get(&self.target).and_then(|s| s.get(&slot))
                && let Some((_, location)) = uses.iter().find(|(ty, _)| {
                    matches!(ty, ScopeType::Types(allowed) if rejected.iter().any(|actual| !allowed.iter().any(|ty| tables.accepts(ty, actual))))
                }).or_else(|| uses.first())
            {
                error.related.push(location.clone());
            }
            out.push(error);
        }
        out
    }

    fn argument_error(&self, at: &Origin, code: Code, name: &str) -> Diagnostic {
        diagnostic(
            at,
            code,
            vec![
                Argument::Id(self.target.id.clone()),
                Argument::FieldName(name.into()),
            ],
        )
    }

    fn check_arguments(
        &self,
        inputs: &Inputs,
        target: &CallableScript,
        out: &mut Vec<Diagnostic>,
        result: &mut Verification,
    ) {
        use std::collections::btree_map::Entry;
        let mut supplied = BTreeMap::new();
        let mut first = BTreeMap::<_, &crate::Location>::new();
        for arg in &self.arguments {
            let name = arg.name.as_str();
            // Identical guards activate together, even in separate regions.
            match first.entry((name, &arg.guard)) {
                Entry::Occupied(earlier) => {
                    let mut duplicate =
                        self.argument_error(&arg.key, Code::DuplicateArgument, name);
                    duplicate.related.push((*earlier.get()).clone());
                    out.push(duplicate);
                }
                Entry::Vacant(slot) => {
                    slot.insert(&arg.key.source);
                    if !arg.guard.is_empty() {
                        supplied.entry(name).or_insert(None);
                    } else {
                        supplied.insert(name, arg.enables_region());
                    }
                }
            }
        }
        let enabled = |name: &String| {
            supplied
                .get(name.as_str())
                .copied()
                .unwrap_or_else(|| (!self.dynamic).then_some(false))
        };
        for arg in &self.arguments {
            self.check_argument(inputs, target, arg, out, result);
        }
        if self.dynamic {
            return;
        }
        for (name, parameter) in &target.signature.parameters {
            if !supplied.contains_key(name.as_str()) && required(&parameter.required, &enabled) {
                out.push(self.argument_error(&self.origin, Code::MissingArgument, name));
            }
        }
    }

    fn check_argument(
        &self,
        inputs: &Inputs,
        target: &CallableScript,
        arg: &Supplied,
        out: &mut Vec<Diagnostic>,
        result: &mut Verification,
    ) {
        let parameters = &target.signature.parameters;
        let Some(parameter) = parameters.get(&arg.name) else {
            let mut unknown = self.argument_error(&arg.key, Code::UnknownArgument, &arg.name);
            if let Some(near) = crate::suggestions::nearest(&arg.name, parameters.keys()) {
                unknown.arguments.push(Argument::SuggestedId(near.clone()));
            }
            out.push(unknown);
            return;
        };
        // Script insertions use the block checker, including nested calls.
        if parameter.ty == ParameterType::Unknown || parameter.ty.script().is_some() {
            return;
        }
        let mut event_use = false;
        let mut other_use = false;
        let mut type_error = |ty: &ParameterType, context: &Context| {
            let accepted =
                inputs.accepts(ty, arg.scalar.as_ref(), context, (&self.origin, &arg.name));
            if inputs.complete
                && let ParameterType::Id(kind) = ty
                && asset_checks::is_kind(kind)
                && let Some(Resolved::Literal(id)) = &arg.scalar
            {
                if !accepted {
                    return Some(diagnostic(
                        &arg.value,
                        Code::UnknownReference,
                        vec![
                            Argument::Id(id.clone()),
                            Argument::ExpectedKind(kind.clone()),
                        ],
                    ));
                }
                result.names.asset_uses.push(crate::ResolvedReference {
                    family: crate::ReferenceFamily::Definition,
                    expected: kind.clone(),
                    id: id.clone(),
                    origin: arg.value.clone(),
                });
            }
            if accepted {
                if event_parameter(ty) {
                    event_use = true;
                } else {
                    other_use = true;
                }
                return None;
            }
            let mut invalid = self.argument_error(&arg.value, Code::InvalidArgument, &arg.name);
            invalid
                .arguments
                .push(Argument::ExpectedKind(types::describe(ty)));
            Some(invalid)
        };
        let error = match target
            .argument_checks
            .and_then(|checks| checks.get(&arg.name))
        {
            None => type_error(&parameter.ty, &self.scope),
            Some(checks) => checks.iter().find_map(|check| {
                if !self.active(&check.when) {
                    return None;
                }
                if check.ty.reads_scope() {
                    type_error(&check.ty, &self.scope.at_use(&check.scope))
                } else {
                    type_error(&check.ty, &self.scope)
                }
            }),
        };
        if let Some(error) = error {
            out.push(error);
        } else if event_use
            && let Some(Resolved::Literal(name)) = &arg.scalar
            && let Some(id) = inputs.event_names.and_then(|names| names.get(name))
        {
            let shared =
                shared_event_parameter(target, &arg.name, |pattern| self.active(&pattern.when));
            if other_use || shared {
                out.push(crate::registry::event_names::shared_argument(
                    arg.value.source.clone(),
                ));
            } else {
                result
                    .event_edits
                    .push((arg.value.source.clone(), id.clone()));
            }
        }
    }
}

fn shared_event_parameter(
    target: &CallableScript,
    name: &str,
    active: impl Fn(&crate::NamePattern) -> bool,
) -> bool {
    target.name_templates.into_iter().flatten().any(|template| {
        template.pattern.uses_parameter(name)
            && active(&template.pattern)
            && !event_kind(&template.kind)
    })
}

pub(super) fn event_kind(kind: &str) -> bool {
    kind == "event" || kind.starts_with("event.")
}

fn event_parameter(ty: &ParameterType) -> bool {
    match ty {
        ParameterType::Id(kind) => event_kind(kind),
        ParameterType::OneOf(options) => options.iter().all(event_parameter),
        _ => false,
    }
}

fn argument_ids(ty: &ParameterType, id: &str, record: &mut impl FnMut(&str, &str)) {
    match ty {
        ParameterType::Id(kind) => record(kind, id),
        ParameterType::Name(kinds) => {
            for kind in kinds {
                record(kind, id);
            }
        }
        ParameterType::LocalizationKey => record(crate::localization::KEY, id),
        ParameterType::LocalizationTemplate(pattern) => {
            record(crate::localization::KEY, &pattern.replace('$', id))
        }
        ParameterType::OneOf(types) => {
            for ty in types {
                argument_ids(ty, id, record);
            }
        }
        _ => {}
    }
}

impl Supplied {
    fn name_origin(&self) -> Origin {
        match &self.script {
            Some(quoted::Script::Quoted(text)) => text.name_origin(&self.value),
            _ => self.value.clone(),
        }
    }

    // Stellaris 4.6.2, common/scripted_effects/99_advanced_documentation.txt.
    // An explicit no supplies the argument but selects the negative region.
    fn enables_region(&self) -> Option<bool> {
        match &self.scalar {
            Some(Resolved::Literal(text)) => Some(!text.eq_ignore_ascii_case("no")),
            Some(Resolved::Deferred | Resolved::Invalid | Resolved::Form(VariableForm::Other)) => {
                None
            }
            _ => Some(true),
        }
    }
}

fn required(condition: &Required, present: &impl Fn(&String) -> Option<bool>) -> bool {
    match condition {
        Required::Always => true,
        Required::Never => false,
        Required::Present(name) => present(name) == Some(true),
        Required::Absent(name) => present(name) == Some(false),
        Required::All(tests) => tests.iter().all(|test| required(test, present)),
        Required::Any(tests) => tests.iter().any(|test| required(test, present)),
    }
}

fn diagnostic(origin: &Origin, code: Code, arguments: Vec<Argument>) -> Diagnostic {
    let mut error = Diagnostic {
        code,
        severity: Severity::Error,
        location: origin.source.clone(),
        arguments,
        scope_source: None,
        related: vec![],
    };
    inline::locate(&mut error, origin.clone());
    error
}

impl Inputs<'_> {
    fn check_defaults(&self, body: &super::Body, fields: &mut quoted::Fields) {
        let Some(declaration) = &body.declaration else {
            return;
        };
        let Some(target) = self.signature(&body.key) else {
            return;
        };
        let mut context = Context::open();
        for (&slot, ty) in &target.signature.scopes {
            context.declare(slot, ty.clone());
        }
        for (name, parameter) in &declaration.parameters {
            let Some(contract) = target.signature.parameters.get(name) else {
                continue;
            };
            let ty = &contract.ty;
            for default in parameter.default.iter().chain(&parameter.native_defaults) {
                if fields.navigation
                    && let Some(Resolved::Literal(id)) = &default.scalar
                {
                    argument_ids(ty, id, &mut |kind, id| {
                        fields.asset_uses.push(crate::ResolvedReference {
                            family: crate::ReferenceFamily::Definition,
                            expected: kind.into(),
                            id: self.reference_id(kind, id).into(),
                            origin: default.origin.clone(),
                        })
                    });
                }
                if let Some(raw) = &default.quoted
                    && ty.script().is_some()
                {
                    // An omitted argument has no call site. Resolve the same
                    // relative selectors against the definition's input slots.
                    let omitted = Call {
                        target: body.key.clone(),
                        origin: default.origin.clone(),
                        scope: context.clone(),
                        arguments: Vec::new(),
                        dynamic: false,
                        guarded: false,
                    };
                    omitted.check_quoted_default(self, fields, &target, name, raw);
                    continue;
                }
                let accepts = |scope: &Context| {
                    self.accepts(ty, default.scalar.as_ref(), scope, (&default.origin, name))
                };
                let valid = if ty.reads_scope()
                    && let Some(checks) = target.argument_checks.and_then(|p| p.get(name))
                {
                    checks
                        .iter()
                        .all(|check| accepts(&context.at_use(&check.scope)))
                } else {
                    accepts(&context)
                };
                if event_parameter(ty)
                    && let Some(Resolved::Literal(value)) = &default.scalar
                    && let Some(id) = self.event_names.and_then(|names| names.get(value))
                {
                    let location = default.origin.source.clone();
                    if parameter.default.is_some()
                        && shared_event_parameter(&target, name, |pattern| {
                            pattern.when.get(name).is_none_or(|test| test.omitted)
                        })
                    {
                        fields
                            .diagnostics
                            .push(crate::registry::event_names::shared_argument(location));
                    } else {
                        fields.event_edits.push((location, id.clone()));
                    }
                }
                if default.scalar.is_none() || !valid {
                    fields.diagnostics.push(diagnostic(
                        &default.origin,
                        Code::InvalidValue,
                        vec![Argument::ExpectedForm(types::describe(ty))],
                    ));
                }
            }
        }
    }

    fn accepts(
        &self,
        ty: &ParameterType,
        scalar: Option<&Resolved>,
        context: &Context,
        site: (&Origin, &str),
    ) -> bool {
        use ParameterType::*;
        match ty {
            Unknown | Trigger(_) | Effect(_) | Scope(ScopeType::Unknown) => return true,
            OneOf(options) => {
                return options
                    .iter()
                    .any(|t| self.accepts(t, scalar, context, site));
            }
            _ => {}
        }
        let text = match scalar {
            None | Some(Resolved::Invalid) => return false,
            Some(Resolved::Deferred) => return true,
            Some(Resolved::Form(form)) => {
                return match ty {
                    Int => *form == VariableForm::Int,
                    Float => *form != VariableForm::Other,
                    Bool | Scope(_) => *form == VariableForm::Other,
                    _ => true,
                };
            }
            Some(Resolved::Number) => return !matches!(ty, Bool | Scope(_)),
            Some(Resolved::Literal(text)) => text.as_str(),
        };
        match ty {
            Bool => text.eq_ignore_ascii_case("yes") || text.eq_ignore_ascii_case("no"),
            Int => text.parse::<i64>().is_ok(),
            Float => text.parse::<f64>().is_ok_and(f64::is_finite),
            Token => !text.is_empty() && !text.contains(char::is_whitespace),
            String | Text => true,
            // A name may be declared by the parameter use itself.
            Name(_) => !text.is_empty(),
            Id(kind) => self.accepts_argument_id(kind, text),
            LocalizationKey | LocalizationTemplate(_) => {
                self.localization.as_ref().is_none_or(|lookup| {
                    let missing = match ty {
                        LocalizationTemplate(pattern) => {
                            lookup.missing(&pattern.replace('$', text))
                        }
                        _ => lookup.missing(text),
                    };
                    missing != Some(Code::UnknownReference)
                })
            }
            Scope(expected) => {
                let tables = &self.rules.scopes;
                let Some(steps) = scope::parse(tables, text) else {
                    return false;
                };
                let (result, errors) = context.evaluate_links(
                    tables,
                    &steps,
                    |name| {
                        self.targets
                            .argument(site.0, site.1, name)
                            .map_or_else(|| self.targets.scope(site.0, name), |read| read.scope())
                    },
                    |_, _| {},
                );
                errors.is_empty()
                    && match expected {
                        ScopeType::Types(types) => result.rejected(tables, types).is_none(),
                        _ => true,
                    }
            }
            Unknown | Trigger(_) | Effect(_) | OneOf(_) => unreachable!(),
        }
    }

    fn reference_id<'a>(&'a self, kind: &str, id: &'a str) -> &'a str {
        if event_kind(kind)
            && let Some(game_id) = self.event_names.and_then(|names| names.get(id))
        {
            return game_id;
        }
        id
    }

    // Caller-written arguments may name a local event even during reduced
    // checks. Substituted names already use the declaring script's IDs.
    fn accepts_argument_id(&self, kind: &str, id: &str) -> bool {
        if event_kind(kind)
            && self.event_names.is_some()
            && crate::registry::event_names::is_name(id)
        {
            let id = self.reference_id(kind, id);
            return known(
                &self.indexes,
                self.libraries,
                "event",
                kind.strip_prefix("event."),
                id,
            );
        }
        self.accepts_id(kind, id)
    }

    fn accepts_id(&self, kind: &str, id: &str) -> bool {
        if let Some(values) = self.rules.enums.get(kind) {
            return values.iter().any(|v| v.eq_ignore_ascii_case(id));
        }
        if self.rules.complex_enums.contains_key(kind) {
            return self
                .enums
                .get(kind)
                .is_none_or(|values| values.contains_key(&id.to_ascii_lowercase()));
        }
        let (base, subtype) = kind
            .split_once('.')
            .map_or((kind, None), |(name, sub)| (name, Some(sub)));
        if !self.complete || !checks_kind(self.rules, base) {
            // Use the same asset exclusions as ordinary field references.
            return true;
        }
        known(&self.indexes, self.libraries, base, subtype, id)
    }
}
