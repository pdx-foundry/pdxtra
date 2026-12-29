use Expression::*;

#[derive(Debug, Clone, PartialEq)]
pub enum Expression {
    Literal(String),
    Bool,
    Int(Option<Range<i64>>),
    Float(Option<Range<f64>>),
    Scalar,
    PercentageField,
    Localisation,
    /// A key pattern in which `$` stands for the value.
    LocalisationTemplate(String),
    LocalisationParameter,
    /// A value name and a typed target separated by a colon.
    ValuePair {
        name: String,
        target: Box<Expression>,
    },
    LocalisationSynced,
    LocalisationInline,
    Filepath(Option<String>),
    Filename(String),
    Icon(String),
    Kind {
        name: String,
        subtype: Option<String>,
    },
    Template {
        prefix: String,
        reference: Box<Expression>,
        suffix: String,
    },
    Enum(String),
    Value(String),
    ValueSet(String),
    Scope(String),
    ScopeGroup(String),
    ScopeField,
    ValueField(Option<Range<f64>>),
    IntValueField(Option<Range<i64>>),
    AliasName(String),
    AliasMatchLeft(String),
    AliasKeysField(String),
    SingleAliasRight(String),
    Colour(String),
    ColourField,
    NameFormat(String),
    Union(String),
    Any,
    Parameter,
    ParameterValue,
    MeshLocator,
    ShaderEffect,
    ScriptValueReference,
    DatabaseObject,
    Type(String),
    Subtype(Vec<Condition>),
    ComplexEnum(String),
    Alias {
        category: String,
        spelling: String,
        key: Box<Expression>,
    },
    SingleAlias(String),
    Macro(String),
    Row(String),
    /// Preserved alongside a load diagnostic.
    Invalid(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Condition {
    pub name: String,
    pub negated: bool,
}

/// The upper bound is inclusive. None denotes an unbounded end.
#[derive(Debug, Clone, PartialEq)]
pub struct Range<T> {
    pub min: Option<T>,
    pub min_exclusive: bool,
    pub max: Option<T>,
}

fn range<T: std::str::FromStr + PartialOrd>(s: &str, min_exclusive: bool) -> Option<Range<T>> {
    let (lo, hi) = s.split_once("..")?;
    if lo.ends_with('.') || hi.starts_with('.') || s.chars().any(|c| !"-0123456789.inf".contains(c))
    {
        return None;
    }
    let min = if lo == "-inf" {
        None
    } else {
        Some(lo.parse().ok()?)
    };
    let max = if hi == "inf" {
        None
    } else {
        Some(hi.parse().ok()?)
    };
    if matches!((&min,&max),(Some(a),Some(b)) if a>b || (min_exclusive && a==b)) {
        return None;
    }
    Some(Range {
        min,
        min_exclusive,
        max,
    })
}

fn condition(s: &str) -> Option<Condition> {
    let name = s.strip_prefix('!').unwrap_or(s);
    if name.is_empty() || name.contains('!') {
        return None;
    }
    Some(Condition {
        name: name.into(),
        negated: s.starts_with('!'),
    })
}

fn template(prefix: &str, reference: Expression, suffix: &str) -> Option<Expression> {
    if prefix.is_empty() && suffix.is_empty() {
        return Some(reference);
    }
    if [prefix, suffix]
        .iter()
        .any(|part| part.contains(['<', '>', '[', ']']))
    {
        return None;
    }
    Some(Template {
        prefix: prefix.into(),
        reference: Box::new(reference),
        suffix: suffix.into(),
    })
}

fn alias(body: &str) -> Option<Expression> {
    let (category, name) = body.split_once(':')?;
    if category.is_empty()
        || name.is_empty()
        || category.contains(['[', ']'])
        || name.starts_with("alias[")
    {
        return None;
    }
    Some(Alias {
        category: category.into(),
        spelling: name.into(),
        key: Box::new(expression(name, false)?),
    })
}

fn kind_reference(prefix: &str, rest: &str) -> Option<Expression> {
    let (kind, suffix) = rest.split_once('>')?;
    if kind.is_empty() || kind.contains(['<', '[', ']']) || kind.split('.').any(str::is_empty) {
        return None;
    }
    let (name, subtype) = kind
        .split_once('.')
        .map_or((kind, None), |(k, t)| (k, Some(t.into())));
    template(
        prefix,
        Kind {
            name: name.into(),
            subtype,
        },
        suffix,
    )
}

fn bracketed(head: &str, rest: &str, key: bool) -> Option<Expression> {
    let (arg, suffix) = rest.split_once(']')?;
    if arg.is_empty() || arg.contains(['[', '>']) {
        return None;
    }
    if head == "complex_enum" {
        return (key && suffix.is_empty()).then(|| ComplexEnum(arg.into()));
    }
    if let Some(prefix) = head.strip_suffix("enum") {
        return template(prefix, Enum(arg.into()), suffix);
    }
    if !suffix.is_empty() {
        return None;
    }
    let name = arg.to_owned();
    Some(match head {
        "int" => Int(Some(range(arg, false)?)),
        "float" => Float(Some(range(arg, false)?)),
        "value_field" => ValueField(Some(range(arg, false)?)),
        "int_value_field" => IntValueField(Some(range(arg, false)?)),
        "filepath" => Filepath(Some(name)),
        "filename" => Filename(name),
        "icon" => Icon(name),
        "value" => Value(name),
        "value_set" => ValueSet(name),
        "scope" => Scope(name),
        "scope_group" => ScopeGroup(name),
        "alias_name" => AliasName(name),
        "alias_match_left" => AliasMatchLeft(name),
        "alias_keys_field" => AliasKeysField(name),
        "single_alias_right" => SingleAliasRight(name),
        "colour" | "color" => Colour(name),
        "name_format" => NameFormat(name),
        "union" => Union(name),
        "type" if key => Type(name),
        "subtype" if key => Subtype(arg.split('&').map(condition).collect::<Option<_>>()?),
        "single_alias" if key => SingleAlias(name),
        "macro" if key => Macro(name),
        "row" if key => Row(name),
        _ => return None,
    })
}

pub(crate) fn expression(s: &str, key: bool) -> Option<Expression> {
    if let Some(body) = s.strip_prefix("alias[").and_then(|v| v.strip_suffix(']')) {
        return if key { alias(body) } else { None };
    }
    if let Some((name, target)) = s.strip_prefix("value[").and_then(|v| v.split_once("]:")) {
        if name.is_empty() || name.contains(['[', ']', '<', '>']) {
            return None;
        }
        let target = match target {
            "localisation" => Localisation,
            _ => kind_reference("", target.strip_prefix('<')?)?,
        };
        return Some(ValuePair {
            name: name.into(),
            target: Box::new(target),
        });
    }
    if let Some(pattern) = s.strip_prefix("localisation|") {
        return pattern
            .contains('$')
            .then(|| LocalisationTemplate(pattern.into()));
    }
    if let Some(arg) = s.strip_prefix("float(").and_then(|v| v.strip_suffix(']')) {
        return Some(Float(Some(range(arg, true)?)));
    }
    if let Some(arg) = s.strip_prefix("int(").and_then(|v| v.strip_suffix(']')) {
        return Some(Int(Some(range(arg, true)?)));
    }
    if let Some((prefix, rest)) = s.split_once('<') {
        return kind_reference(prefix, rest);
    }
    if let Some((head, rest)) = s.split_once('[') {
        return bracketed(head, rest, key);
    }
    Some(match s {
        "bool" => Bool,
        "int" => Int(None),
        "float" => Float(None),
        "scalar" => Scalar,
        "percentage_field" => PercentageField,
        "localisation" => Localisation,
        "localisation_synced" => LocalisationSynced,
        "localisation_inline" => LocalisationInline,
        "filepath" => Filepath(None),
        "scope_field" => ScopeField,
        "value_field" => ValueField(None),
        "int_value_field" => IntValueField(None),
        "colour_field" => ColourField,
        "$localisation_parameter" => LocalisationParameter,
        "$any" => Any,
        "$parameter" => Parameter,
        "$parameter_value" => ParameterValue,
        "$mesh_locator" => MeshLocator,
        "$shader_effect" => ShaderEffect,
        "$script_value_reference" => ScriptValueReference,
        "$database_object" => DatabaseObject,
        _ if s.contains([']', '>']) || (s.starts_with('$') && s != "$" && !s.starts_with("$_")) => {
            return None;
        }
        _ => Literal(s.into()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_and_values() {
        for (s, expected) in [
            ("$localisation_parameter", LocalisationParameter),
            (
                "float(1..inf]",
                Float(Some(Range {
                    min: Some(1.),
                    min_exclusive: true,
                    max: None,
                })),
            ),
            (
                "int(0..3]",
                Int(Some(Range {
                    min: Some(0),
                    min_exclusive: true,
                    max: Some(3),
                })),
            ),
            (
                "value[gui]:localisation",
                ValuePair {
                    name: "gui".into(),
                    target: Box::new(Localisation),
                },
            ),
            ("word", Literal("word".into())),
            ("bool", Bool),
            ("int", Int(None)),
            ("float", Float(None)),
            (
                "int[-1..100]",
                Int(Some(Range {
                    min_exclusive: false,
                    min: Some(-1),
                    max: Some(100),
                })),
            ),
            (
                "float[0.1..inf]",
                Float(Some(Range {
                    min_exclusive: false,
                    min: Some(0.1),
                    max: None,
                })),
            ),
            ("scalar", Scalar),
            ("percentage_field", PercentageField),
            ("localisation", Localisation),
            (
                "localisation|pop_cat_$",
                LocalisationTemplate("pop_cat_$".into()),
            ),
            ("localisation_synced", LocalisationSynced),
            ("localisation_inline", LocalisationInline),
            ("filepath", Filepath(None)),
            ("filepath[x]", Filepath(Some("x".into()))),
            ("filename[x]", Filename("x".into())),
            ("icon[x]", Icon("x".into())),
            (
                "<kind>",
                Kind {
                    name: "kind".into(),
                    subtype: None,
                },
            ),
            (
                "<kind.subtype>",
                Kind {
                    name: "kind".into(),
                    subtype: Some("subtype".into()),
                },
            ),
            (
                "pre_<x>",
                Template {
                    prefix: "pre_".into(),
                    reference: Box::new(Kind {
                        name: "x".into(),
                        subtype: None,
                    }),
                    suffix: String::new(),
                },
            ),
            (
                "enum[x]_build_cost_mult",
                Template {
                    prefix: String::new(),
                    reference: Box::new(Enum("x".into())),
                    suffix: "_build_cost_mult".into(),
                },
            ),
            ("enum[x]", Enum("x".into())),
            ("value[x]", Value("x".into())),
            ("value_set[x]", ValueSet("x".into())),
            ("scope[x]", Scope("x".into())),
            ("scope_group[x]", ScopeGroup("x".into())),
            ("scope_field", ScopeField),
            ("value_field", ValueField(None)),
            ("int_value_field", IntValueField(None)),
            (
                "value_field[-inf..1]",
                ValueField(Some(Range {
                    min_exclusive: false,
                    min: None,
                    max: Some(1.),
                })),
            ),
            (
                "int_value_field[0..inf]",
                IntValueField(Some(Range {
                    min_exclusive: false,
                    min: Some(0),
                    max: None,
                })),
            ),
            ("alias_name[x]", AliasName("x".into())),
            ("alias_match_left[x]", AliasMatchLeft("x".into())),
            ("alias_keys_field[x]", AliasKeysField("x".into())),
            ("single_alias_right[x]", SingleAliasRight("x".into())),
            ("colour[x]", Colour("x".into())),
            ("color[x]", Colour("x".into())),
            ("colour_field", ColourField),
            ("name_format[x]", NameFormat("x".into())),
            ("union[x]", Union("x".into())),
            ("$any", Any),
            ("$parameter", Parameter),
            ("$parameter_value", ParameterValue),
            ("$mesh_locator", MeshLocator),
            ("$shader_effect", ShaderEffect),
            ("$script_value_reference", ScriptValueReference),
            ("$database_object", DatabaseObject),
        ] {
            for key in [false, true] {
                assert_eq!(expression(s, key).as_ref(), Some(&expected), "{s}");
            }
        }
    }

    #[test]
    fn declarations() {
        for (s, expected) in [
            ("type[x]", Type("x".into())),
            ("complex_enum[x]", ComplexEnum("x".into())),
            (
                "subtype[!a&!b]",
                Subtype(vec![
                    Condition {
                        name: "a".into(),
                        negated: true,
                    },
                    Condition {
                        name: "b".into(),
                        negated: true,
                    },
                ]),
            ),
            (
                "alias[c:enum[x]]",
                Alias {
                    category: "c".into(),
                    spelling: "enum[x]".into(),
                    key: Box::new(Enum("x".into())),
                },
            ),
            ("single_alias[x]", SingleAlias("x".into())),
            ("macro[x]", Macro("x".into())),
            ("row[x]", Row("x".into())),
        ] {
            assert_eq!(expression(s, true), Some(expected), "{s}");
        }
        for s in [
            "int(1..1]",
            "value[gui]:unknown",
            "sceop[x]",
            "$unknown",
            "alias[x]",
            "subtype[a&]",
            "float[1...2]",
            "int[a..2]",
            "<x",
            "enum[]",
        ] {
            assert_eq!(expression(s, true), None, "{s}");
        }
    }
}
