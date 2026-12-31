//! Instantiate the selected name uses once per call. Readers are checked
//! separately, after every file has contributed its setters.
use super::super::{infer::Source, templates};
use super::{Call, Inputs, Key, Verification, diagnostic, substitute::Name};
use crate::{
    Argument, CallableScript, Code, Diagnostic, NameAlternative, NamePart, NamePattern, NameRole,
    NameScope, NameTemplate, Origin, ParameterType, ReferenceFamily, ResolvedReference, Severity,
    registry::{
        fields::{names, references},
        variables::Resolved,
    },
    scope::{self, ScopeType},
};
use pdx_rules::RuleOption;
use std::collections::BTreeSet;

#[derive(Debug, Default, PartialEq, Eq)]
pub(in crate::registry::fields) struct Checks {
    values: Vec<ValueUse>,
    pub vanilla_calls: usize,
    pub asset_uses: Vec<ResolvedReference>,
}

#[derive(Debug, PartialEq, Eq)]
struct ValueUse {
    occurrence: names::Occurrence,
    source: Option<Source>,
}

impl Checks {
    pub(super) fn include_quoted(&mut self, names: Vec<names::Occurrence>) {
        self.values
            .extend(names.into_iter().map(|occurrence| ValueUse {
                occurrence,
                source: None,
            }));
    }

    pub fn occurrences(&self) -> impl Iterator<Item = &names::Occurrence> {
        self.values.iter().map(|v| &v.occurrence)
    }

    pub fn diagnostics(
        &self,
        flags: &names::Flags,
        sources: Option<&[&names::Sets]>,
    ) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for value in &self.values {
            let use_site = &value.occurrence;
            if let Some(mut error) = use_site.diagnostic(flags, sources)
                && seen.insert((&use_site.origin.source, &use_site.set, &use_site.name))
            {
                if let Some(source) = &value.source {
                    source.attach(&mut error);
                }
                out.push(error);
            }
        }
        out
    }
}

// Only the mutation pass collects successful sites. The analysis cache
// retains the occurrences needed by readers, without a second set of spans.
pub(in crate::registry::fields) struct NameSites<'a> {
    pub navigation: bool,
    pub sources: &'a [&'a names::Sets],
    pub out: &'a mut Vec<ResolvedReference>,
    pub ambiguous: &'a mut BTreeSet<(String, String)>,
}

impl NameSites<'_> {
    fn reference_arguments(&mut self, call: &Call, pattern: &NamePattern, kind: &str, id: &str) {
        for arg in &call.arguments {
            if pattern.uses_parameter(&arg.name) {
                self.out.push(ResolvedReference {
                    family: ReferenceFamily::Definition,
                    expected: kind.into(),
                    id: id.into(),
                    origin: arg.name_origin(),
                });
            }
        }
    }
}

impl Source {
    pub(super) fn attach_to_scopes(&self, errors: &mut [Diagnostic]) {
        for error in errors {
            if error.code == Code::ScopeMismatch {
                self.attach(error);
            }
        }
    }

    fn attach(&self, error: &mut Diagnostic) {
        match self {
            Source::Body(location) => error.related.push(location.clone()),
            Source::Insertions(locations) => error.related.extend_from_slice(locations),
            Source::Library(name) => {
                let source = Argument::Library(name.clone());
                if !error.arguments.contains(&source) {
                    error.arguments.push(source);
                }
            }
        }
    }
}

impl NamePattern {
    pub(super) fn uses_parameter(&self, parameter: &str) -> bool {
        self.parts
            .iter()
            .any(|part| matches!(part, NamePart::Parameter { name, .. } if name == parameter))
    }
}

impl Name<'_> {
    // Whole IDs and native localization rule prefixes already have a typed
    // argument check. Keep these patterns for calls through a wrapper that
    // passes a fragment of a larger name.
    fn checked_by_signature(
        &self,
        call: &Call,
        target: &CallableScript,
        template: &NameTemplate,
    ) -> bool {
        let Some(arg) = self.argument else {
            return false;
        };
        if !matches!(template.role, NameRole::Reference(_)) {
            return false;
        }
        let Some(parameter) = target.signature.parameters.get(&arg.name) else {
            return false;
        };
        let covers = |ty: &ParameterType| {
            if matches!(&template.pattern.parts[..], [NamePart::Parameter { .. }]) {
                return covers_kind(ty, &template.kind);
            }
            matches!((ty, &arg.scalar),
                (ParameterType::LocalizationTemplate(pattern), Some(Resolved::Literal(text)))
                if pattern.replace('$', text) == self.text)
        };
        match target
            .argument_checks
            .and_then(|checks| checks.get(&arg.name))
        {
            Some(checks) => checks
                .iter()
                .any(|check| call.active(&check.when) && covers(&check.ty)),
            None => covers(&parameter.ty),
        }
    }

    fn at<'a>(&'a self, call: &'a Call) -> &'a Origin {
        self.argument.map_or(&call.origin, |arg| &arg.value)
    }

    fn site(&self, kind: &str, target: &CallableScript) -> Option<ResolvedReference> {
        let arg = self.argument?;
        let Some(Resolved::Literal(text)) = &arg.scalar else {
            return None;
        };
        // Appending a suffix to a selector can edit a link after the target.
        if kind == "event_target" && text.contains(':') {
            return None;
        }
        let parameter = target.signature.parameters.get(&arg.name)?;
        if !matches!(
            parameter.ty,
            ParameterType::Token | ParameterType::Name(_) | ParameterType::String
        ) {
            return None;
        }
        // A second use may already be unresolved. Editing its argument
        // would change that diagnostic as well as the resolved reference.
        if self.text == *text
            || target
                .name_templates?
                .iter()
                .filter(|t| t.uses(&arg.name))
                .count()
                != 1
        {
            return None;
        }
        Some(ResolvedReference {
            family: ReferenceFamily::ScriptedName {
                argument: text.clone(),
            },
            expected: kind.into(),
            id: self.text.clone(),
            origin: arg.value.clone(),
        })
    }
}

fn covers_kind(ty: &ParameterType, kind: &str) -> bool {
    match ty {
        ParameterType::Id(id) => {
            id == kind || id.split_once('.').is_some_and(|(base, _)| base == kind)
        }
        ParameterType::LocalizationKey => kind == crate::localization::KEY,
        ParameterType::OneOf(types) => types.iter().any(|ty| covers_kind(ty, kind)),
        _ => false,
    }
}

impl Call {
    pub(super) fn check_names(
        &self,
        inputs: &Inputs,
        target: &CallableScript,
        templates: &BTreeSet<NameTemplate>,
        result: &mut Verification,
        seen: &mut std::collections::HashSet<(crate::Location, Code, Vec<Argument>)>,
        mut sites: Option<&mut NameSites>,
    ) {
        let mut used_vanilla = false;
        for template in templates {
            let Some(name) = self.substitute(&template.pattern) else {
                continue;
            };
            if name.checked_by_signature(self, target, template) {
                continue;
            }
            used_vanilla |= target
                .sources
                .is_some_and(|names| names.contains("vanilla"));
            let source = inputs.local.name_sources[&self.target][template].clone();
            let mut check = Check {
                inputs,
                target,
                call: self,
                template,
                source,
                names: &mut result.names,
                sites: sites.as_deref_mut(),
            };
            let mut errors = Vec::new();
            check.apply(&template.kind, &template.role, &name, &mut errors);
            for mut error in errors {
                if seen.insert((error.location.clone(), error.code, error.arguments.clone())) {
                    check.source.attach(&mut error);
                    result.diagnostics.push(error);
                }
            }
        }
        result.names.vanilla_calls += usize::from(used_vanilla);
    }
}

struct Check<'a, 'sites> {
    inputs: &'a Inputs<'a>,
    call: &'a Call,
    template: &'a NameTemplate,
    target: &'a CallableScript<'a>,
    source: Source,
    names: &'a mut Checks,
    sites: Option<&'a mut NameSites<'sites>>,
}

impl Check<'_, '_> {
    fn apply(&mut self, kind: &str, role: &NameRole, name: &Name, errors: &mut Vec<Diagnostic>) {
        match role {
            NameRole::Forward { .. } => {
                unreachable!("forwarding is resolved before checking calls")
            }
            NameRole::Set(also) => self.value(kind, name, true, also.clone()),
            NameRole::Save(_) => self.value("event_target", name, true, Vec::new()),
            NameRole::Read(choices) => {
                if self.accepts(choices, &name.text) {
                    return;
                }
                let alternatives = choices
                    .iter()
                    .filter_map(|choice| match choice {
                        NameAlternative::Set(set) => Some(set.clone()),
                        _ => None,
                    })
                    .collect();
                self.value(kind, name, false, alternatives);
            }
            NameRole::Reference(choices) => {
                if !self.inputs.complete || self.accepts(choices, &name.text) {
                    return;
                }
                self.reference(kind, name, errors);
            }
            NameRole::Command { scope, operand } => {
                self.command(kind, name, operand.as_ref(), scope, errors);
            }
            NameRole::FlagScope(scope) => self.flag_owner(scope, name, errors),
        }
    }

    fn flag_owner(&mut self, scope: &[NameScope], name: &Name, errors: &mut Vec<Diagnostic>) {
        let tables = &self.inputs.rules.scopes;
        let context = self
            .call
            .name_context(scope, self.inputs.rules, Some(self.inputs.targets));
        let Some(steps) = scope::parse(tables, &name.text) else {
            errors.push(diagnostic(
                name.at(self.call),
                Code::InvalidArgument,
                vec![
                    Argument::Id(self.call.target.id.clone()),
                    Argument::FieldName(
                        name.argument
                            .map_or_else(|| name.text.clone(), |a| a.name.clone()),
                    ),
                    Argument::ExpectedKind("scope".into()),
                ],
            ));
            return;
        };
        // A token after @ can supply the entire event_target: selector.
        // Ordinary scope arguments already get this check at the call.
        let checked = name.argument.is_some_and(|arg| {
            self.target
                .signature
                .parameters
                .get(&arg.name)
                .is_some_and(|param| param.ty.reads_scope())
                && matches!(&arg.scalar, Some(Resolved::Literal(text)) if text.contains(':'))
        });
        if !checked {
            for step in &steps {
                if let scope::Step::EventTarget(id) = step {
                    let target = Name {
                        text: id.clone(),
                        argument: name.argument,
                        owner: None,
                    };
                    self.value("event_target", &target, false, Vec::new());
                }
            }
        }
        let (_, problems) = context.evaluate_links(
            tables,
            &steps,
            |id| self.inputs.targets.scope(&self.call.origin, id),
            |_, _| {},
        );
        for (link, rule, found, _) in problems {
            errors.push(mismatch(
                name.at(self.call),
                link,
                &rule.input_scopes,
                found,
            ));
        }
    }

    fn accepts(&self, choices: &[NameAlternative], text: &str) -> bool {
        choices.iter().any(|choice| match choice {
            NameAlternative::Set(_) => false,
            NameAlternative::Literal(value) => value.eq_ignore_ascii_case(text),
            NameAlternative::Scope => scope::parse(&self.inputs.rules.scopes, text).is_some(),
            NameAlternative::Id(kind) => self.inputs.accepts_id(kind, text),
        })
    }

    fn value(&mut self, kind: &str, name: &Name, write: bool, alternatives: Vec<String>) {
        let kind = if kind == "global_event_target" {
            "event_target"
        } else {
            kind
        };
        let id = name.text.split('@').next().unwrap();
        if id.is_empty() {
            return;
        }
        let mut occurrence = names::Occurrence {
            target: (!write && kind == "event_target")
                .then(|| self.inputs.targets.read(&self.call.origin, id)),
            name: id.into(),
            set: kind.into(),
            write,
            scoped_flag: names::scoped_flag(
                kind,
                &alternatives,
                &self.call.scope.this.ty,
                &self.inputs.rules.scopes,
            ),
            alternatives,
            missing_severity: Some(if names::can_stay_unset(kind) {
                Severity::Warning
            } else {
                Severity::Error
            }),
            origin: name.at(self.call).clone(),
        };
        if let Some(sites) = &mut self.sites {
            if sites.navigation {
                // Only parameters in the name supply its spelling. The call
                // key and guards can affect a write without naming the ID.
                for arg in &self.call.arguments {
                    if self.template.pattern.uses_parameter(&arg.name) {
                        occurrence.origin = arg.name_origin();
                        occurrence.navigation_sites(sites.out);
                    }
                }
            } else if write {
                self.setter_inputs(kind, id);
            } else if occurrence.target.as_ref().map_or_else(
                || occurrence.matching_set(sites.sources).is_some(),
                |target| target.can_mutate(),
            ) && let Some(site) = name.site(kind, self.target)
            {
                sites.out.push(site);
            }
            return;
        }
        self.names.values.push(ValueUse {
            occurrence,
            source: Some(self.source.clone()),
        });
    }

    fn setter_inputs(&mut self, kind: &str, id: &str) {
        let Some(sites) = &mut self.sites else { return };
        let mut protect = |spelling: &str, origin: &Origin| {
            sites.out.push(ResolvedReference {
                family: ReferenceFamily::ScriptedSetter {
                    spelling: spelling.into(),
                },
                expected: kind.into(),
                id: id.into(),
                origin: origin.clone(),
            });
        };
        protect(&self.call.target.id, &self.call.origin);
        for arg in &self.call.arguments {
            if self.template.uses(&arg.name)
                && let Some(Resolved::Literal(text)) = &arg.scalar
            {
                protect(text, &arg.value);
            }
        }
    }

    fn reference(&mut self, kind: &str, name: &Name, errors: &mut Vec<Diagnostic>) {
        let id = &name.text;
        let missing = if kind == crate::localization::KEY {
            let Some(lookup) = &self.inputs.localization else {
                return;
            };
            lookup.missing(id).map(|code| {
                let mut error = diagnostic(
                    name.at(self.call),
                    code,
                    lookup.arguments(id, code == Code::UnknownReference),
                );
                if code != Code::UnknownReference {
                    error.severity = Severity::Warning;
                }
                error
            })
        } else if !self.inputs.accepts_id(kind, id) {
            let arguments = if let Some(members) = self.inputs.enums.get(kind) {
                references::enum_arguments(members, kind, id)
            } else {
                let (base, subtype) = kind
                    .split_once('.')
                    .map_or((kind, None), |(k, s)| (k, Some(s)));
                references::definition_arguments(
                    self.inputs.rules,
                    &self.inputs.indexes,
                    None,
                    id,
                    base,
                    subtype,
                )
            };
            Some(diagnostic(
                name.at(self.call),
                Code::UnknownReference,
                arguments,
            ))
        } else {
            None
        };
        if let Some(error) = missing {
            errors.push(error);
        } else if self.sites.is_none() && crate::registry::fields::asset_checks::is_kind(kind) {
            self.names.asset_uses.push(ResolvedReference {
                family: ReferenceFamily::Definition,
                expected: kind.into(),
                id: id.clone(),
                origin: name.at(self.call).clone(),
            });
        } else if let Some(sites) = &mut self.sites {
            if sites.navigation {
                sites.reference_arguments(self.call, &self.template.pattern, kind, id);
            } else if let Some(site) = name.site(kind, self.target) {
                sites.out.push(site);
            }
        }
    }

    fn command(
        &mut self,
        kind: &str,
        name: &Name,
        operand: Option<&NamePattern>,
        scope: &[NameScope],
        errors: &mut Vec<Diagnostic>,
    ) {
        let category = kind.strip_prefix("scripted_").unwrap();
        let aliases = self.inputs.aliases.get(category);
        let id = &name.text;
        let at = name.at(self.call);
        let rules = self.inputs.rules;
        let context = self
            .call
            .name_context(scope, rules, Some(self.inputs.targets));
        if let Some(forms) = aliases.and_then(|a| a.literal.get(&id.to_ascii_lowercase())) {
            let mut rejected = forms.iter().map(|form| {
                form.options.iter().find_map(|option| {
                    let RuleOption::Scopes(expected) = option else {
                        return None;
                    };
                    context
                        .this
                        .rejected(&rules.scopes, expected)
                        .map(|found| (expected, found))
                })
            });
            if let Some(Some((expected, found))) = rejected.next()
                && rejected.all(|error| error.is_some())
            {
                errors.push(mismatch(at, id, expected, found));
            }
            if let Some(value) = operand.and_then(|pattern| self.call.substitute(pattern)) {
                let expressions = templates::scalar_forms(rules, forms.iter().copied());
                for (kind, role, text) in
                    templates::field_names(rules, &value.text, expressions, || scope.to_vec())
                {
                    let argument = if matches!(role, NameRole::FlagScope(_)) {
                        value.owner.or(value.argument)
                    } else {
                        value.argument
                    };
                    let resolved = Name {
                        text,
                        argument: argument.or(name.argument),
                        owner: None,
                    };
                    self.apply(&kind, &role, &resolved, errors);
                }
            }
            return;
        }
        let target = Key {
            kind: kind.into(),
            id: id.clone(),
        };
        if let Some(script) = self.inputs.signature(&target) {
            if let Some(sites) = self.sites.as_mut().filter(|sites| sites.navigation) {
                sites.reference_arguments(self.call, &self.template.pattern, kind, id);
            }
            let command = Call {
                target,
                origin: at.clone(),
                scope: context,
                arguments: Vec::new(),
                dynamic: false,
                guarded: false,
            };
            for mut error in command.check_scopes(self.inputs, script.signature) {
                error.related.clear();
                errors.push(error);
            }
        } else if self.inputs.complete
            && !references::known(&self.inputs.indexes, self.inputs.libraries, kind, None, id)
            && scope::parse(&rules.scopes, id).is_none()
        {
            errors.push(diagnostic(
                at,
                Code::UnknownReference,
                references::definition_arguments(
                    self.inputs.rules,
                    &self.inputs.indexes,
                    aliases,
                    id,
                    kind,
                    None,
                ),
            ));
        }
    }
}

fn mismatch(at: &Origin, name: &str, expected: &[String], found: scope::Slot) -> Diagnostic {
    let ScopeType::Types(types) = found.ty else {
        unreachable!()
    };
    let mut error = diagnostic(
        at,
        Code::ScopeMismatch,
        vec![
            Argument::FieldName(name.into()),
            Argument::ExpectedForm(expected.join(", ")),
            found
                .origin
                .scope_argument(types.into_iter().collect::<Vec<_>>().join(", ")),
        ],
    );
    error.scope_source = found.source;
    error
}
