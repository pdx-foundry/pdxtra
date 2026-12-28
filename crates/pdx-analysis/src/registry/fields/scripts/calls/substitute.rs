//! Resolve a single name and its execution scope with the current arguments.
//! During the earlier target pass, saved names have no target types to read.
use super::{Call, Inputs, Key, Supplied};
use crate::{
    ArgumentCheck, NamePart, NamePattern, NameRole, NameScope,
    registry::variables::Resolved,
    scope::{self, Context},
};

pub(super) struct Name<'a> {
    pub(super) text: String,
    pub(super) argument: Option<&'a Supplied>,
    pub(super) owner: Option<&'a Supplied>,
}

impl Call {
    pub(super) fn name_context(
        &self,
        scopes: &[NameScope],
        rules: &pdx_rules::Rules,
        targets: Option<&super::targets::Types>,
    ) -> Context {
        let mut context = self.scope.clone();
        for step in scopes {
            context = self.apply_step(step, &context, rules, targets);
        }
        context
    }

    fn apply_step(
        &self,
        step: &NameScope,
        context: &Context,
        rules: &pdx_rules::Rules,
        targets: Option<&super::targets::Types>,
    ) -> Context {
        let mut selected = Vec::new();
        for (parts, at) in &step.selectors {
            let at = context.at_use_with(at, &selected);
            let value = self
                .build_name(parts)
                .and_then(|name| scope::parse(&rules.scopes, &name.text))
                .map(|links| {
                    at.evaluate_links(
                        &rules.scopes,
                        &links,
                        |name| {
                            targets
                                .map(|t| t.scope(&self.origin, name))
                                .unwrap_or_default()
                        },
                        |_, _| {},
                    )
                    .0
                });
            selected.push(value.unwrap_or_default());
        }
        context.at_use_with(&step.context, &selected)
    }

    pub(super) fn insertion_context(&self, check: &ArgumentCheck, inputs: &Inputs) -> Context {
        let mut context = self.scope.clone();
        for paths in &check.steps {
            let mut choices = paths
                .iter()
                .map(|path| self.apply_step(path, &context, inputs.rules, Some(inputs.targets)));
            if let Some(mut next) = choices.next() {
                for other in choices {
                    next.include_alternative(other);
                }
                context = next;
            }
        }
        context.at_use(&check.scope)
    }

    // This pass runs before target types are available. A save under an
    // unresolved selector contributes an unknown scope just like a literal save.
    pub(in crate::registry::fields) fn save_targets(
        &self,
        local: &super::Report,
        libraries: &super::Libraries,
        rules: &pdx_rules::Rules,
        saves: &mut crate::SavedTargets,
    ) {
        if self.guarded {
            return;
        }
        let Key { kind, id } = &self.target;
        let Some(templates) = local
            .callable(kind, id, libraries)
            .and_then(|script| script.name_templates)
        else {
            return;
        };
        for template in templates {
            let (scope, global, pattern) = match &template.role {
                NameRole::Save(scope) => (
                    scope,
                    template.kind == "global_event_target",
                    &template.pattern,
                ),
                NameRole::Command {
                    scope,
                    operand: Some(value),
                } if template.kind == "scripted_effect" => {
                    let Some(global) = self
                        .substitute(&template.pattern)
                        .and_then(|command| super::targets::save_global(&command.text))
                    else {
                        continue;
                    };
                    (scope, global, value)
                }
                _ => continue,
            };
            if let Some(name) = self.substitute(pattern)
                && let Some(id) = name.text.split('@').next().filter(|s| !s.is_empty())
            {
                saves
                    .entry(id.into())
                    .or_default()
                    .push(crate::SavedTarget {
                        global,
                        scope: self.name_context(scope, rules, None).this.ty,
                    });
            }
        }
    }

    fn supplied(&self, name: &str) -> Option<Option<&Supplied>> {
        let mut args = self.arguments.iter().filter(|a| a.name == name);
        match args.next() {
            Some(arg) if arg.guard.is_empty() && args.next().is_none() => Some(Some(arg)),
            None if !self.dynamic => Some(None),
            _ => None,
        }
    }

    // A forwarded value can leave a branch possible without proving it active.
    pub(super) fn test_result(&self, key: &str, test: crate::RegionTest) -> Option<bool> {
        match self.supplied(key)? {
            Some(_) if test.supplied.is_none() => Some(false),
            Some(arg) => arg.enables_region().map(|v| test.supplied == Some(v)),
            None => Some(test.omitted),
        }
    }

    pub(super) fn active(
        &self,
        when: &std::collections::BTreeMap<String, crate::RegionTest>,
    ) -> bool {
        when.iter()
            .all(|(key, &test)| self.test_result(key, test) == Some(true))
    }

    pub(super) fn substitute(&self, pattern: &NamePattern) -> Option<Name<'_>> {
        if !self.active(&pattern.when) {
            return None;
        }
        let mut selector = None;
        for (parts, id) in &pattern.commands {
            let command = self.build_name(parts)?;
            if command.text != *id {
                return None;
            }
            selector = selector.or(command.argument);
        }
        let mut name = self.build_name(&pattern.parts)?;
        name.argument = name.argument.or(selector);
        Some(name)
    }

    fn build_name(&self, parts: &[NamePart]) -> Option<Name<'_>> {
        let mut text = String::new();
        let mut argument = None;
        let mut owner = None;
        for part in parts {
            match part {
                NamePart::Literal(value) | NamePart::Default(value) => text.push_str(value),
                NamePart::Parameter { name, fallback } => match self.supplied(name)? {
                    Some(arg) => {
                        let Some(Resolved::Literal(value)) = &arg.scalar else {
                            return None;
                        };
                        if value.contains(char::is_whitespace)
                            || value.contains(['{', '}', '=', '$'])
                        {
                            return None;
                        }
                        if text.contains('@') {
                            owner.get_or_insert(arg);
                        } else {
                            argument.get_or_insert(arg);
                        }
                        text.push_str(value);
                    }
                    None => text.push_str(fallback.as_ref()?),
                },
            }
        }
        (!text.is_empty()).then_some(Name {
            text,
            argument,
            owner,
        })
    }
}
