use super::{resolve, scopes};
use crate::{ParameterType as Type, scope::ScopeType};
use pdx_rules::{Expression, Rule, RuleValue, Rules};

pub(super) fn forms(rules: &Rules, forms: &[&Rule]) -> Type {
    alternatives(
        rules,
        forms
            .iter()
            .filter_map(|rule| match &resolve(rules, rule).value {
                RuleValue::Scalar(expr) => Some(expr),
                _ => None,
            }),
    )
}

pub(in crate::registry::fields) fn alternatives<'a>(
    rules: &Rules,
    expressions: impl Iterator<Item = &'a Expression>,
) -> Type {
    use Expression as E;
    let mut types = Vec::new();
    for expression in expressions {
        // Unlike int and float, value fields can also read a runtime
        // variable by name (e.g. a while count or a modifier multiplier).
        if matches!(expression, E::IntValueField(_) | E::ValueField(_)) {
            types.push(Type::Name(["variable".into()].into()));
        }
        let ty = match expression {
            E::Int(_) | E::IntValueField(_) => Type::Int,
            E::Float(_) | E::ValueField(_) => Type::Float,
            E::Bool => Type::Bool,
            E::Scalar => Type::String,
            E::Localisation | E::LocalisationSynced => Type::LocalizationKey,
            E::LocalisationTemplate(pattern) => Type::LocalizationTemplate(pattern.clone()),
            E::LocalisationInline => Type::Text,
            E::Kind { name, subtype } => Type::Id(
                subtype
                    .as_ref()
                    .map_or_else(|| name.clone(), |sub| format!("{name}.{sub}")),
            ),
            E::Value(name) | E::ValueSet(name) => Type::Name([name.clone()].into()),
            E::Enum(name) => Type::Id(name.clone()),
            E::Scope(name) if name == "any" || name == "all" => Type::Scope(ScopeType::Any),
            E::Scope(name) => Type::Scope(ScopeType::single(name)),
            E::ScopeField => Type::Scope(ScopeType::Any),
            E::ScopeGroup(group) => Type::Scope(
                rules
                    .scopes
                    .groups
                    .get(group)
                    .map(|names| ScopeType::Types(names.iter().cloned().collect()))
                    .unwrap_or_default(),
            ),
            E::Template { .. } | E::Literal(_) | E::Parameter => Type::Token,
            _ => return Type::Unknown,
        };
        types.push(ty);
    }
    one_of(types).unwrap_or(Type::Unknown)
}

pub(super) fn one_of(options: Vec<Type>) -> Option<Type> {
    let mut types = Vec::new();
    for option in options {
        match option {
            Type::OneOf(values) => types.extend(values),
            _ => types.push(option),
        }
    }
    types.sort_unstable();
    types.dedup();
    if types.len() > 1 && types.iter().all(|ty| matches!(ty, Type::Scope(_))) {
        let mut allowed = ScopeType::Types(Default::default());
        for ty in types {
            if let Type::Scope(scope) = ty {
                allowed = scopes::union(&allowed, &scope);
            }
        }
        return Some(Type::Scope(allowed));
    }
    match types.len() {
        0 => None,
        1 => types.pop(),
        _ => Some(Type::OneOf(types)),
    }
}

// Forms at one site are alternatives. Different sites must agree on at
// least one type. A token fragment can still be part of a more precise ID.
pub(super) fn common(domain: &scopes::Domain, a: &Type, b: &Type) -> Option<Type> {
    use Type::*;
    if a == b {
        return Some(a.clone());
    }
    match (a, b) {
        (Unknown, other) | (other, Unknown) => Some(other.clone()),
        (OneOf(options), other) | (other, OneOf(options)) => {
            let mut choices = Vec::new();
            for option in options {
                if let Some(ty) = common(domain, option, other) {
                    choices.push(ty);
                }
            }
            one_of(choices)
        }
        (String, other) | (other, String) => Some(other.clone()),
        (Trigger(x), Trigger(y)) => Some(Trigger(scopes::union(x, y))),
        (Effect(x), Effect(y)) => Some(Effect(scopes::union(x, y))),
        (Trigger(_) | Effect(_), _) | (_, Trigger(_) | Effect(_)) => None,
        (Token, other) | (other, Token) => Some(other.clone()),
        // Script-defined names are not exclusive registries. A script may
        // use the same ID as a flag, or save a target under that flag's name.
        (Name(x), Name(y)) => Some(Name(x.union(y).cloned().collect())),
        (Name(_), Id(id)) | (Id(id), Name(_)) => Some(Id(id.clone())),
        (Float, Int) | (Int, Float) => Some(Int),
        (Text, key @ (LocalizationKey | LocalizationTemplate(_)))
        | (key @ (LocalizationKey | LocalizationTemplate(_)), Text) => Some(key.clone()),
        // Each use still checks its own rule pattern.
        (LocalizationKey | LocalizationTemplate(_), LocalizationKey | LocalizationTemplate(_)) => {
            Some(LocalizationKey)
        }
        (Id(x), Id(y)) if x.split_once('.').is_some_and(|(base, _)| base == y) => Some(a.clone()),
        (Id(x), Id(y)) if y.split_once('.').is_some_and(|(base, _)| base == x) => Some(b.clone()),
        (Scope(x), Scope(y)) => match domain.intersect(x, y) {
            ScopeType::Types(types) if types.is_empty() => None,
            ty => Some(Scope(ty)),
        },
        _ => None,
    }
}

// Every value the declaration admits must work at the substitution.
// For caller-supplied script, every insertion must be a supported scope.
pub(super) fn permits_use(domain: &scopes::Domain, declared: &Type, used: &Type) -> bool {
    use Type::*;
    match (declared, used) {
        (Unknown, _) | (_, Unknown) => true,
        (_, OneOf(options)) => options.iter().any(|ty| permits_use(domain, declared, ty)),
        (Trigger(allowed), Trigger(site)) | (Effect(allowed), Effect(site)) => {
            !matches!((allowed, site), (ScopeType::Types(_), ScopeType::Types(_)))
                || domain.intersect(allowed, site) == *site
        }
        (Scope(actual), Scope(expected)) => {
            !matches!(
                (actual, expected),
                (ScopeType::Types(_), ScopeType::Types(_))
            ) || domain.intersect(expected, actual) == *actual
        }
        (_, Token | String) => common(domain, declared, used).is_some(),
        (Token, Name(_)) | (LocalizationKey, LocalizationTemplate(_)) => true,
        _ => common(domain, declared, used).as_ref() == Some(declared),
    }
}

pub(super) fn describe(ty: &Type) -> String {
    let scoped = |kind: &str, scope: &ScopeType| {
        let names = match scope {
            ScopeType::Any => "any".into(),
            ScopeType::Unknown => "unknown".into(),
            ScopeType::Types(types) => types.iter().cloned().collect::<Vec<_>>().join(" | "),
        };
        format!("{kind}<{names}>")
    };
    match ty {
        Type::Unknown => "unknown".into(),
        Type::Token => "token".into(),
        Type::String => "string".into(),
        Type::Text => "text".into(),
        Type::LocalizationKey | Type::LocalizationTemplate(_) => "localization_key".into(),
        Type::Int => "int".into(),
        Type::Float => "float".into(),
        Type::Bool => "bool".into(),
        Type::Id(name) => name.clone(),
        Type::Name(sets) => sets.iter().cloned().collect::<Vec<_>>().join(" and "),
        Type::Scope(ty) => scoped("scope", ty),
        Type::Trigger(ty) => scoped("trigger", ty),
        Type::Effect(ty) => scoped("effect", ty),
        Type::OneOf(options) => options
            .iter()
            .map(describe)
            .collect::<Vec<_>>()
            .join(" or "),
    }
}
