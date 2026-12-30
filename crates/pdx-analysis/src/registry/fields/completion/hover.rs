//! Inspect the original token. Unlike a completion, a hover can explain a
//! command even when no replacement of that kind is valid in this scope.
use super::{Cursor, Span, analysis, scoped::slot_name, token_at};
use crate::{
    Facts, File, Item, Location, ParameterType, Project, Required, ScriptSignature,
    registry::navigation,
    scope::{Context, ScopeSlot, ScopeType, Slot},
};
use pdx_rules::{Expression, Rule, RuleOption, Rules};
use salsa::Database;
use std::{path::Path, sync::Arc};

/// Plain text and the half-open UTF-8 byte range it describes.
#[derive(Debug, PartialEq, Eq)]
pub struct Hover {
    /// Documentation and facts for display without Markdown processing.
    pub text: String,
    /// Selected token in the author file.
    pub range: Span,
}

/// Explain the token at a UTF-8 byte offset in the current file.
/// For each provider-relative path, `read` must return the indexed revision
/// or None if the source is unavailable or has changed.
pub fn hover(
    db: &dyn Database,
    project: Project,
    file: File,
    offset: usize,
    read: impl Fn(&Facts, &Path) -> Option<Arc<str>>,
) -> Option<Hover> {
    let source = file.text(db);
    if offset >= source.len()
        || !source.is_char_boundary(offset)
        || crate::outside_build(db, project, file)
    {
        return None;
    }
    let path = file.path(db);
    let translation = || {
        let (range, key) = navigation::translation_at(db, project, file, offset)?;
        let text = crate::localization::preview(db, project, key, read);
        Some(Hover { text, range })
    };
    if pdx_localization::is_localization(path) {
        return translation();
    }
    let (range, quoted) = token_at(db, file, offset)?;
    if !range.contains(&offset) {
        return None;
    }
    // Only values and substitutions can refer to translations. Avoid
    // building the navigation index for a command or a comment.
    let tree = crate::parse(db, file).syntax();
    let token = tree
        .token_at_offset(u32::try_from(offset).ok()?.into())
        .right_biased()?;
    if !token
        .parent_ancestors()
        .any(|node| node.kind() == super::Kind::Key)
    {
        return translation();
    }
    let mut cursor = Cursor {
        hover: Some(Location {
            path: path.clone(),
            range: range.clone(),
        }),
        ..Default::default()
    };
    analysis::inspect_hover(db, project, file, &mut cursor);
    // Equally viable alternatives must agree before we show a description.
    if cursor.descriptions.len() != 1 {
        return None;
    }
    let range = if quoted {
        range.start + 1..range.end - 1
    } else {
        range
    };
    Some(Hover {
        text: cursor.descriptions.pop_first()?,
        range,
    })
}

impl Cursor {
    pub(in crate::registry::fields) fn on_key(&self, item: &Item, span: &Span) -> bool {
        self.hover
            .as_ref()
            .is_some_and(|target| item.author_origin(span.clone()).source == *target)
    }

    pub(in crate::registry::fields) fn describe_rule(
        &mut self,
        rules: &Rules,
        rule: &Rule,
        name: &str,
        scope: &Context,
    ) {
        let kind = match &rule.key {
            Some(Expression::Alias { category, .. }) => category,
            _ => "field",
        };
        let mut lines = vec![format!("{name} ({kind})")];
        let value = super::resolve(rules, rule);
        let docs = if rule.documentation.is_empty() {
            &value.documentation
        } else {
            &rule.documentation
        };
        lines.extend_from_slice(docs);
        lines.push(format!("Value: {}", value.value_form));
        lines.push(current(rules, scope));
        for option in &rule.options {
            if let RuleOption::Scopes(names) = option {
                requirement(&mut lines, rules, &scope.this, ScopeSlot::This, names);
            }
        }
        self.descriptions.insert(lines.join("\n"));
    }

    pub(in crate::registry::fields) fn describe_link(
        &mut self,
        rules: &Rules,
        outer: &Context,
        inputs: &[(Slot, Vec<String>)],
        result: &ScopeType,
    ) {
        let mut lines = vec!["Scope link".into(), current(rules, outer)];
        for (input, names) in inputs {
            if input.ty != outer.this.ty {
                lines.push(format!("Link input: {}", scope_name(rules, &input.ty)));
            }
            requirement(&mut lines, rules, input, ScopeSlot::This, names);
        }
        lines.push(format!("Resulting scope: {}", scope_name(rules, result)));
        self.descriptions.insert(lines.join("\n"));
    }

    pub(in crate::registry::fields) fn describe_script(
        &mut self,
        rules: &Rules,
        kind: &str,
        name: &str,
        signature: &ScriptSignature,
        scope: &Context,
    ) {
        let mut lines = vec![format!("{name} ({kind})"), current(rules, scope)];
        for (&slot, ty) in &signature.scopes {
            if let ScopeType::Types(names) = ty {
                requirement(&mut lines, rules, &scope.slot(slot), slot, names);
            }
        }
        for (name, parameter) in &signature.parameters {
            let required = match &parameter.required {
                Required::Always => "required".into(),
                Required::Never => "optional".into(),
                condition => format!("required if {}", condition_text(condition)),
            };
            lines.push(format!(
                "{name}: {} ({required})",
                parameter_type(rules, &parameter.ty)
            ));
        }
        self.descriptions.insert(lines.join("\n"));
    }
}

fn current(rules: &Rules, context: &Context) -> String {
    format!("Current scope: {}", scope_name(rules, &context.this.ty))
}

fn scope_name(rules: &Rules, ty: &ScopeType) -> String {
    match ty {
        ScopeType::Types(names) if !names.is_empty() => {
            let types = display_names(rules, names);
            if names.len() == 1 {
                types
            } else {
                format!("one of {types}")
            }
        }
        ScopeType::Any => "any".into(),
        _ => "unknown".into(),
    }
}

fn display_names<'a>(rules: &Rules, names: impl IntoIterator<Item = &'a String>) -> String {
    names
        .into_iter()
        .map(|name| rules.scopes.display_name(name))
        .collect::<Vec<_>>()
        .join(" | ")
}

fn requirement<'a>(
    lines: &mut Vec<String>,
    rules: &Rules,
    actual: &Slot,
    slot: ScopeSlot,
    names: impl IntoIterator<Item = &'a String> + Copy,
) {
    if names.into_iter().next().is_none()
        || names
            .into_iter()
            .any(|name| matches!(name.as_str(), "any" | "all"))
    {
        return;
    }
    let label = slot_name(slot);
    lines.push(format!(
        "Required scope ({label}): {}",
        display_names(rules, names)
    ));
    if slot != ScopeSlot::This {
        lines.push(format!(
            "Current {label}: {}",
            scope_name(rules, &actual.ty)
        ));
    }
    if let Some(bad) = actual.rejected(&rules.scopes, names) {
        lines.push(format!(
            "Scope mismatch: {} does not meet the {label} requirement.",
            scope_name(rules, &bad.ty)
        ));
    }
}

fn condition_text(condition: &Required) -> String {
    match condition {
        Required::Always => "always".into(),
        Required::Never => "never".into(),
        Required::Present(name) => format!("{name} is supplied and is not no"),
        Required::Absent(name) => format!("{name} is absent or no"),
        Required::All(parts) | Required::Any(parts) => {
            let separator = if matches!(condition, Required::All(_)) {
                " and "
            } else {
                " or "
            };
            format!(
                "({})",
                parts
                    .iter()
                    .map(condition_text)
                    .collect::<Vec<_>>()
                    .join(separator)
            )
        }
    }
}

fn parameter_type(rules: &Rules, ty: &ParameterType) -> String {
    use ParameterType::*;
    match ty {
        Unknown => "unknown".into(),
        Token => "token".into(),
        String => "string".into(),
        Text => "text".into(),
        LocalizationKey => "localization key".into(),
        LocalizationTemplate(pattern) => format!("localization key ({pattern})"),
        Int => "int".into(),
        Float => "float".into(),
        Bool => "bool".into(),
        Id(kind) => kind.clone(),
        Name(sets) => sets.iter().cloned().collect::<Vec<_>>().join(" & "),
        Scope(ty) => format!("scope ({})", scope_name(rules, ty)),
        Trigger(ty) => format!("trigger ({})", scope_name(rules, ty)),
        Effect(ty) => format!("effect ({})", scope_name(rules, ty)),
        OneOf(options) => options
            .iter()
            .map(|option| parameter_type(rules, option))
            .collect::<Vec<_>>()
            .join(" | "),
    }
}
