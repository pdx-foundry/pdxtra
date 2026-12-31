//! Carry only name fragments and their conditions across scripted calls.
//! Library facts retain the callee name so a local override can replace it.
use super::{Collector, Context, Observation, parameters};
use crate::registry::event_names::Names;
use crate::{NamePart, NamePattern, NameRole, NameScope, NameTemplate};
use pdxscript::script::syntax::Entry;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::registry::fields) struct Forward {
    pub kind: String,
    pub command: NamePattern,
    pub scope: NameScope,
    pub bindings: Arc<parameters::Bindings>,
}

impl super::Body {
    pub(in crate::registry::fields) fn export_names(
        &self,
        report: &super::Report,
        event_names: &Names,
        out: &mut crate::ScriptNameTemplates,
    ) {
        let scripts = &report.name_templates;
        if scripts
            .get(&self.key.kind)
            .is_none_or(|names| !names.contains_key(&self.key.id))
        {
            return;
        }
        let direct = self
            .names
            .iter()
            .filter_map(|(template, _)| template.exported());
        let forwarded = self
            .forwards
            .iter()
            .filter_map(|call| call.exported(scripts, self.augmented.then_some(event_names)));
        let names: BTreeSet<_> = direct.chain(forwarded).collect();
        if !names.is_empty() {
            out.entry(self.key.kind.clone())
                .or_default()
                .insert(self.key.id.clone(), names);
        }
    }
}

impl NamePattern {
    // The module that supplies a literal or fallback owns its spelling.
    // A fragment of a constructed ID is never an event name on its own.
    pub(super) fn resolve_event(&mut self, names: &Names) {
        let value = match self.parts.as_mut_slice() {
            [NamePart::Literal(value)]
            | [
                NamePart::Parameter {
                    fallback: Some(value),
                    ..
                },
            ] => value,
            _ => return,
        };
        if let Some(id) = names.get(value) {
            value.clone_from(id);
        }
    }

    fn exported(&self) -> Option<Self> {
        Some(Self {
            parts: exported_parts(&self.parts)?,
            when: self.when.clone(),
            commands: self
                .commands
                .iter()
                .map(|(parts, id)| Some((exported_parts(parts)?, id.clone())))
                .collect::<Option<_>>()?,
        })
    }

    fn forward(&self, call: &Forward) -> Option<Self> {
        let mut outer = call.command.when.clone();
        for part in self.parts.iter().chain(self.commands.keys().flatten()) {
            if let NamePart::Parameter { name, .. } = part
                && let Some(pattern) = call.bindings.patterns.get(name)
            {
                for (test, &expected) in &pattern.when {
                    if outer
                        .insert(test.clone(), expected)
                        .is_some_and(|prior| prior != expected)
                    {
                        return None;
                    }
                }
            }
        }
        let when = call.bindings.translate(&self.when, outer)?;
        let mut commands = BTreeMap::new();
        for (parts, id) in &self.commands {
            let parts = call.bindings.forward_parts(parts)?;
            if commands
                .insert(parts, id.clone())
                .is_some_and(|prior| prior != *id)
            {
                return None;
            }
        }
        Some(Self {
            parts: call.bindings.forward_parts(&self.parts)?,
            when,
            commands,
        })
    }
}

fn exported_parts(parts: &[NamePart]) -> Option<Vec<NamePart>> {
    parts
        .iter()
        .map(|part| match part {
            NamePart::Literal(_) => Some(part.clone()),
            NamePart::Parameter { name, .. } => Some(NamePart::Parameter {
                name: name.clone(),
                fallback: None,
            }),
            NamePart::Default(_) => None,
        })
        .collect()
}

impl crate::ArgumentCheck {
    pub(super) fn map_selectors(&mut self, map: impl Fn(&[NamePart]) -> Option<Vec<NamePart>>) {
        for paths in &mut self.steps {
            for mut path in std::mem::take(paths) {
                path.map_selectors(&map);
                paths.insert(path);
            }
        }
    }
}

impl super::Report {
    pub(in crate::registry::fields) fn export_checks(&self) -> crate::ScriptArgumentChecks {
        let mut exported = self.argument_checks.clone();
        for checks in exported
            .values_mut()
            .flat_map(BTreeMap::values_mut)
            .flat_map(BTreeMap::values_mut)
        {
            if checks.iter().all(|check| check.steps.is_empty()) {
                continue;
            }
            for mut check in std::mem::take(checks) {
                check.map_selectors(exported_parts);
                checks.insert(check);
            }
        }
        exported
    }
}

impl Forward {
    pub(super) fn targets<'a, T>(&self, scripts: &'a BTreeMap<String, T>) -> Vec<(&'a str, &'a T)> {
        let parts = &self.command.parts;
        if let [NamePart::Literal(id)] = &parts[..] {
            return scripts
                .get_key_value(id)
                .map(|(id, script)| (id.as_str(), script))
                .into_iter()
                .collect();
        }
        let mut candidates = Vec::new();
        for (id, script) in scripts {
            if matches!(parts.first(), Some(NamePart::Literal(prefix)) if !id.starts_with(prefix))
                || matches!(parts.last(), Some(NamePart::Literal(suffix)) if !id.ends_with(suffix))
            {
                continue;
            }
            candidates.push((id.as_str(), script));
        }
        candidates
    }

    fn exported(
        &self,
        visible: &crate::ScriptNameTemplates,
        event_names: Option<&Names>,
    ) -> Option<NameTemplate> {
        let mut needed = Vec::new();
        for (id, names) in self.targets(visible.get(&self.kind)?) {
            for template in names {
                if self
                    .apply(template, id)
                    .and_then(|outer| outer.exported())
                    .is_some()
                {
                    needed.push(template);
                }
            }
        }
        if needed.is_empty() {
            return None;
        }
        let mut arguments = BTreeMap::new();
        for (name, input) in self.bindings.tests() {
            if needed.iter().any(|t| t.pattern.when.contains_key(name)) {
                arguments.insert(name.clone(), input);
            }
        }
        for (name, pattern) in &self.bindings.patterns {
            if needed.iter().any(|t| t.uses_name(name)) {
                let mut binding = pattern.exported()?;
                if let Some(names) = event_names
                    && needed.iter().any(|t| t.event_parameter() == Some(name))
                {
                    binding.resolve_event(names);
                }
                arguments.insert(name.clone(), binding);
            }
        }
        let mut scope = self.scope.clone();
        scope.map_selectors(exported_parts);
        Some(NameTemplate {
            kind: self.kind.clone(),
            role: NameRole::Forward { scope, arguments },
            pattern: self.command.exported()?,
        })
    }

    pub(super) fn imported(template: &NameTemplate) -> Option<Self> {
        let NameRole::Forward { scope, arguments } = &template.role else {
            return None;
        };
        Some(Self {
            kind: template.kind.clone(),
            command: template.pattern.clone(),
            scope: scope.clone(),
            bindings: Arc::new(parameters::Bindings::from_names(arguments)),
        })
    }
}

impl parameters::Bindings {
    pub(super) fn forward_parts(&self, pattern: &[NamePart]) -> Option<Vec<NamePart>> {
        // A wrapper that supplies $N$$N$ doubles the number of fragments
        // at every layer, even without a cycle. Defer just that name.
        const MAX_FORWARDED_PARTS: usize = 4096;
        let mut parts = Vec::new();
        for part in pattern {
            match part {
                NamePart::Literal(_) | NamePart::Default(_) => parts.push(part.clone()),
                NamePart::Parameter { name, fallback } => {
                    parts.extend(self.parts(name, fallback)?);
                }
            }
            if parts.len() > MAX_FORWARDED_PARTS {
                return None;
            }
        }
        Some(parts)
    }
}

impl NameRole {
    fn scopes_mut(&mut self) -> Option<&mut Vec<NameScope>> {
        match self {
            Self::Command { scope, .. } | Self::FlagScope(scope) | Self::Save(scope) => Some(scope),
            _ => None,
        }
    }
}

impl NameScope {
    // A missing selector leaves the original unknown slot in place.
    fn map_selectors(&mut self, map: impl Fn(&[NamePart]) -> Option<Vec<NamePart>>) {
        for (parts, _) in &mut self.selectors {
            *parts = map(parts).unwrap_or_default();
        }
    }
}

impl NameTemplate {
    pub(super) fn event_parameter(&self) -> Option<&str> {
        if super::calls::event_kind(&self.kind)
            && matches!(self.role, NameRole::Reference(_))
            && let [NamePart::Parameter { name, .. }] = self.pattern.parts.as_slice()
        {
            return Some(name);
        }
        None
    }

    pub(super) fn uses(&self, argument: &str) -> bool {
        self.pattern.when.contains_key(argument) || self.uses_name(argument)
    }

    fn uses_name(&self, argument: &str) -> bool {
        let matches =
            |part: &NamePart| matches!(part, NamePart::Parameter { name, .. } if name == argument);
        let uses = |pattern: &NamePattern| {
            pattern
                .parts
                .iter()
                .chain(pattern.commands.keys().flatten())
                .any(matches)
        };
        let in_scope = match &self.role {
            NameRole::Command { scope, .. }
            | NameRole::FlagScope(scope)
            | NameRole::Save(scope) => scope
                .iter()
                .flat_map(|s| &s.selectors)
                .any(|(parts, _)| parts.iter().any(matches)),
            _ => false,
        };
        in_scope
            || uses(&self.pattern)
            || matches!(&self.role, NameRole::Command { operand: Some(value), .. } if uses(value))
    }

    fn exported(&self) -> Option<Self> {
        let mut role = self.role.clone();
        if let NameRole::Command { operand, .. } = &mut role {
            *operand = operand.as_ref().and_then(NamePattern::exported);
        }
        if let Some(scopes) = role.scopes_mut() {
            for scope in scopes {
                scope.map_selectors(exported_parts);
            }
        }
        Some(Self {
            kind: self.kind.clone(),
            role,
            pattern: self.pattern.exported()?,
        })
    }
}

impl Forward {
    pub(super) fn apply(&self, template: &NameTemplate, id: &str) -> Option<NameTemplate> {
        let mut pattern = template.pattern.forward(self)?;
        if self.command.has_parameter() {
            let selector = self.command.parts.clone();
            if pattern
                .commands
                .insert(selector, id.into())
                .is_some_and(|prior| prior != id)
            {
                return None;
            }
        }
        let mut role = template.role.clone();
        let mut depends_on_caller =
            pattern.has_parameter() || !pattern.when.is_empty() || !pattern.commands.is_empty();
        if let NameRole::Command { operand, .. } = &mut role {
            *operand = operand.as_ref().and_then(|value| value.forward(self));
            depends_on_caller |= operand.as_ref().is_some_and(NamePattern::has_parameter);
        }
        if let Some(scopes) = role.scopes_mut() {
            for scope in scopes.iter_mut() {
                scope.map_selectors(|parts| self.bindings.forward_parts(parts));
                depends_on_caller |= !scope.selectors.is_empty();
            }
            // Fold adjacent fixed contexts. A selector has to be evaluated
            // in its own caller's context after parameter substitution.
            if self.scope.selectors.is_empty()
                && let Some(first) = scopes.first_mut()
                && first.selectors.is_empty()
            {
                first.context = Context::open()
                    .at_use(&self.scope.context)
                    .at_use(&first.context)
                    .argument_scope();
            } else {
                depends_on_caller |= !self.scope.selectors.is_empty();
                scopes.insert(0, self.scope.clone());
            }
        }
        // A fully literal use is already checked at the call inside this body.
        if !depends_on_caller {
            return None;
        }
        Some(NameTemplate {
            pattern,
            role,
            kind: template.kind.clone(),
        })
    }
}

impl Collector {
    pub(super) fn forward(
        &mut self,
        entry: &Entry,
        kind: &str,
        command: NamePattern,
        scope: &Context,
        bindings: Arc<parameters::Bindings>,
    ) {
        let scope = self.name_scope(scope);
        // Resolve alternatives independently. For example, two opposite
        // regions can each supply ID without declaring a duplicate argument.
        for guard in &bindings.regions {
            if guard
                .iter()
                .any(|(k, v)| command.when.get(k).is_some_and(|t| t != v))
            {
                continue;
            }
            let mut branch = command.clone();
            branch.when.extend(guard.clone());
            let active =
                parameters::Bindings::in_region(entry, &branch.when, self.declaration.as_deref());
            self.observations.push(Observation::Forward(Forward {
                kind: kind.into(),
                command: branch,
                scope: scope.clone(),
                bindings: Arc::new(active),
            }));
        }
        // Unconditional inputs stay usable when a region test is unknown.
        self.observations.push(Observation::Forward(Forward {
            kind: kind.into(),
            command,
            scope,
            bindings,
        }));
    }
}
