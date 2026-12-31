//! Written requirements stay local. Only their resolved types and optionality
//! cross the project boundary.
use super::{Checker, Collector, Context, ParameterType, ScopeSlot, ScopeType, Span};
use crate::{
    Argument, Code, Diagnostic, HighlightKind, Location, Origin, Severity,
    registry::variables::Resolved, scope,
};
use pdxscript::script::syntax::{self, Function, Value};
use std::collections::BTreeMap;

#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Declaration {
    pub scopes: BTreeMap<ScopeSlot, (ScopeType, Location)>,
    pub parameters: BTreeMap<String, Parameter>,
    pub diagnostics: Vec<Diagnostic>,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Parameter {
    pub location: Location,
    pub ty: Option<ParameterType>,
    pub insertion_scopes: BTreeMap<ScopeSlot, ScopeType>,
    pub optional: bool,
    pub default: Option<DefaultValue>,
    pub native_defaults: Vec<DefaultValue>,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct DefaultValue {
    pub origin: Origin,
    pub spelling: String,
    pub quoted: Option<Box<super::calls::Text>>,
    pub scalar: Option<Resolved>,
}

impl Checker<'_> {
    pub(in crate::registry::fields) fn declare_script(&mut self, function: &Function) {
        let mut declaration = Declaration::default();
        for slot in function.scopes() {
            let span = slot.syntax().text_range().into();
            let Some(input) = self.slot_name(&slot) else {
                continue;
            };
            let ty = self.scope_union(&slot);
            let location = self.item.origin_at(span).source;
            if declaration.scopes.insert(input, (ty, location)).is_some() {
                self.invalid_signature(
                    slot.syntax().text_range().into(),
                    "one declaration per scope slot",
                );
            }
        }
        for parameter in function.parameters() {
            let Some(name) = parameter.name() else {
                continue;
            };
            self.highlight(name.text_range().into(), HighlightKind::Parameter, true);
            let mut insertion_scopes = BTreeMap::new();
            let ty = parameter
                .ty()
                .map(|ty| self.parameter_type(&ty, &mut insertion_scopes));
            let default = parameter.default_value().map(|value| DefaultValue {
                origin: self.item.origin_at(value.syntax().text_range().into()),
                spelling: super::plain::text(value.syntax()),
                quoted: super::calls::Text::from_scalar(self.item, value.syntax()),
                scalar: match value {
                    Value::Scalar(s) => Some(self.scalar(s.syntax())),
                    _ => None,
                },
            });
            let written = Parameter {
                location: self
                    .item
                    .origin_at(parameter.syntax().text_range().into())
                    .source,
                ty,
                insertion_scopes,
                optional: parameter.has_question_mark() || default.is_some(),
                default,
                native_defaults: Vec::new(),
            };
            if declaration
                .parameters
                .insert(name.text().into(), written)
                .is_some()
            {
                self.invalid_signature(name.text_range().into(), "a unique parameter name");
            }
        }
        if let Some(script) = &mut self.script {
            script.declaration = Some(Box::new(declaration));
        }
    }

    // A script argument runs where it is inserted. Its written requirements
    // constrain any caller slots that the enclosing function left open.
    pub(in crate::registry::fields) fn check_insertion(&mut self, node: &syntax::SyntaxNode) {
        let Some(script) = &mut self.script else {
            return;
        };
        let Some(declaration) = &script.declaration else {
            return;
        };
        let text = super::plain::text(node);
        let Some((span, name, _)) = crate::script_substitutions(&text).next() else {
            return;
        };
        if span != (0..text.len()) {
            return;
        }
        let Some(parameter) = declaration.parameters.get(name) else {
            return;
        };
        for (slot, ty) in parameter.insertion_scopes.clone() {
            let actual = self.scope.slot(slot);
            let span: Span = node.text_range().into();
            if let scope::SlotOrigin::Open(input) = actual.origin
                && let Some(script) = &mut self.script
            {
                script.scope_at(super::Constraint::Require(input, ty.clone()), span.clone());
            }
            // THIS is checked against the resolved insertion type during inference.
            if slot != ScopeSlot::This
                && let ScopeType::Types(expected) = ty
                && let Some(found) = actual.rejected(&self.rules.scopes, &expected)
            {
                self.mismatch(
                    span,
                    name,
                    &expected.into_iter().collect::<Vec<_>>(),
                    found,
                    Severity::Error,
                );
            }
        }
    }

    fn invalid_signature(&mut self, span: Span, expected: &str) {
        self.report(
            span,
            Code::InvalidValue,
            Severity::Error,
            vec![Argument::ExpectedForm(expected.into())],
            vec![],
        );
    }

    fn slot_name(&mut self, slot: &syntax::ScopeSlot) -> Option<ScopeSlot> {
        let Some(name) = slot.name() else {
            return Some(ScopeSlot::This);
        };
        let input = match scope::parse(&self.rules.scopes, name.text()).as_deref() {
            Some([scope::Step::This]) => ScopeSlot::This,
            Some([scope::Step::Root]) => ScopeSlot::Root,
            Some([scope::Step::From(n)]) => ScopeSlot::From(*n),
            Some([scope::Step::Prev(n)]) => ScopeSlot::Prev(*n),
            _ => {
                self.invalid_signature(name.text_range().into(), "THIS, ROOT, FROM or PREV");
                return None;
            }
        };
        self.highlight(name.text_range().into(), HighlightKind::ScopeSlot, true);
        Some(input)
    }

    fn scope_union(&mut self, slot: &syntax::ScopeSlot) -> ScopeType {
        let mut types = std::collections::BTreeSet::new();
        for name in slot.types() {
            if let Some(ty) = scope::declared_type(&self.rules.scopes, name.text()) {
                self.highlight(name.text_range().into(), HighlightKind::Type, false);
                types.insert(ty);
            } else {
                self.invalid_signature(name.text_range().into(), "a known scope type");
            }
        }
        if types.is_empty() {
            ScopeType::Unknown
        } else {
            ScopeType::Types(types)
        }
    }

    fn parameter_type(
        &mut self,
        ty: &syntax::Type,
        slots: &mut BTreeMap<ScopeSlot, ScopeType>,
    ) -> ParameterType {
        use ParameterType as T;
        let node = ty.syntax();
        let Some(name) = node.first_token() else {
            return T::Unknown;
        };
        let mut scopes = node
            .descendants()
            .filter_map(syntax::ScopeSlot::cast)
            .peekable();
        let kind = name.text();
        if matches!(kind, "scope" | "trigger" | "effect") {
            self.highlight(name.text_range().into(), HighlightKind::Type, false);
            for slot in scopes {
                let Some(input) = self.slot_name(&slot) else {
                    continue;
                };
                if slots.insert(input, self.scope_union(&slot)).is_some() {
                    self.invalid_signature(
                        slot.syntax().text_range().into(),
                        "one declaration per scope slot",
                    );
                }
            }
            let scope = slots.get(&ScopeSlot::This).cloned().unwrap_or_default();
            if kind == "scope" {
                if slots.len() != 1 || !slots.contains_key(&ScopeSlot::This) {
                    self.invalid_signature(
                        node.text_range().into(),
                        "a current scope type such as scope<planet>",
                    );
                }
                slots.clear();
            }
            return match kind {
                "trigger" => T::Trigger(scope),
                "effect" => T::Effect(scope),
                _ => T::Scope(scope),
            };
        }
        if scopes.peek().is_some() {
            self.invalid_signature(node.text_range().into(), "a type without scope arguments");
        }
        let ty = match kind {
            "int" => T::Int,
            "float" => T::Float,
            "bool" => T::Bool,
            "token" => T::Token,
            "string" => T::String,
            "text" => T::Text,
            "localization_key" => T::LocalizationKey,
            _ if self.rules.value_set_names.contains(kind) => T::Name([kind.to_owned()].into()),
            _ if self.rules.kinds.contains_key(kind)
                || self.rules.enums.contains_key(kind)
                || self.rules.complex_enums.contains_key(kind) =>
            {
                T::Id(kind.into())
            }
            _ => {
                self.invalid_signature(node.text_range().into(), "a known parameter type");
                T::Unknown
            }
        };
        if !matches!(ty, T::Unknown) {
            self.highlight(name.text_range().into(), HighlightKind::Type, false);
        }
        ty
    }
}

impl Collector {
    pub(in crate::registry::fields) fn default_for(&self, name: &str) -> Option<&str> {
        let parameter = self.declaration.as_ref()?.parameters.get(name)?;
        Some(&parameter.default.as_ref()?.spelling)
    }

    pub(in crate::registry::fields) fn apply_defaults(&self, pattern: &mut crate::NamePattern) {
        if let Some(declaration) = &self.declaration {
            declaration.apply_defaults(pattern);
        }
    }

    pub(in crate::registry::fields) fn declared_parameter_type(
        &self,
        key: &syntax::SyntaxNode,
    ) -> Option<&ParameterType> {
        let text = super::plain::text(key);
        let name = scope::parameter_name(&text)?;
        self.declaration.as_ref()?.parameters.get(name)?.ty.as_ref()
    }

    pub(in crate::registry::fields) fn apply_scopes(&self, context: &mut Context) {
        if let Some(declaration) = &self.declaration {
            for (&slot, (ty, _)) in &declaration.scopes {
                context.declare(slot, ty.clone());
            }
        }
    }
}

impl Declaration {
    pub fn substitution(
        &mut self,
        name: &str,
        fallback: Option<&str>,
        item: &super::Item,
        range: Span,
    ) {
        let Some(parameter) = self.parameters.get_mut(name) else {
            self.report(name, Code::UndeclaredParameter, item.origin_at(range));
            return;
        };
        let Some(value) = fallback else { return };
        if let Some(default) = &parameter.default {
            if default.spelling != value {
                self.report(
                    name,
                    Code::ConflictingParameterDefault,
                    item.origin_at(range),
                );
            }
        } else {
            let end = range.end - 1;
            parameter.native_defaults.push(DefaultValue {
                origin: item.origin_at(end - value.len()..end),
                spelling: value.into(),
                quoted: None,
                scalar: Some(Resolved::Literal(value.into())),
            });
        }
    }

    pub fn apply_defaults(&self, pattern: &mut crate::NamePattern) {
        for part in &mut pattern.parts {
            if let crate::NamePart::Parameter { name, fallback } = part
                && fallback.is_none()
                && let Some(value) = self.parameters.get(name).and_then(|p| p.default.as_ref())
            {
                *fallback = Some(value.spelling.clone());
            }
        }
    }

    pub fn report(&mut self, name: &str, code: Code, origin: Origin) {
        let severity = match code {
            Code::HiddenParameterDefault => Severity::Warning,
            _ => Severity::Error,
        };
        let mut diagnostic = Diagnostic {
            code,
            severity,
            location: origin.source.clone(),
            arguments: vec![Argument::Id(name.into())],
            scope_source: None,
            related: self
                .parameters
                .get(name)
                .map(|p| p.location.clone())
                .into_iter()
                .collect(),
        };
        crate::registry::inline::locate(&mut diagnostic, origin);
        self.diagnostics.push(diagnostic);
    }
}
