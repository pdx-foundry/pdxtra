use super::Operator;
use RuleOption::*;
use pdxscript::cwt;

#[derive(Debug, Clone, PartialEq)]
pub enum RuleOption {
    Cardinality(Bounds),
    CardinalityMaxDefine(String),
    Scopes(Vec<String>),
    Scope(String),
    PushScope(String),
    ReplaceScopes(Vec<(String, String)>),
    ReplaceScope(Vec<(String, String)>),
    Severity(String),
    TypeKeyFilter(Operator, Vec<String>),
    Group(String),
    EventType(String),
    ApiStatus(String),
    Optional,
    Required,
    Primary,
    DisplayName(String),
    FileExtensions(Vec<String>),
    ModifierCategories(Vec<String>),
    Inject(String),
    ColorType(String),
    PerDefinition,
    GraphRelatedTypes(Vec<String>),
    Tag,
}

#[derive(Debug, PartialEq, Clone, Copy)]
/// Inclusive occurrence limits. A soft limit (marked with ~) requests a
/// warning when exceeded. An absent maximum means unbounded (inf).
pub struct Bounds {
    pub min: usize,
    pub max: Option<usize>,
    pub soft_min: bool,
    pub soft_max: bool,
}

impl Default for Bounds {
    fn default() -> Self {
        Self {
            min: 1,
            max: Some(1),
            soft_min: false,
            soft_max: false,
        }
    }
}

fn cardinality(s: &str) -> Option<Bounds> {
    let (min, max) = s.split_once("..").unwrap_or((s, s));
    let soft_min = min.starts_with('~');
    let soft_max = max.starts_with('~');
    let min = min.strip_prefix('~').unwrap_or(min).parse().ok()?;
    let max = max.strip_prefix('~').unwrap_or(max);
    let max = if max == "inf" {
        None
    } else {
        Some(max.parse().ok()?)
    };
    if max.is_some_and(|m| m < min) {
        return None;
    }
    Some(Bounds {
        min,
        max,
        soft_min,
        soft_max,
    })
}

// Annotation bodies are opaque to the file parser. Reuse its quoting and block grammar.
fn block(s: &str) -> Option<Vec<cwt::Node>> {
    let doc = cwt::parse(s, "");
    if !doc.diagnostics.is_empty() || doc.nodes.len() != 1 {
        return None;
    }
    let node = doc.nodes.into_iter().next()?;
    match node.value {
        cwt::Value::Block { nodes, .. } if node.key.is_none() => Some(nodes),
        _ => None,
    }
}

fn word(s: &str) -> Option<String> {
    (!s.is_empty() && !s.contains(['{', '}', '=', '<', '>']) && !s.contains(char::is_whitespace))
        .then(|| s.into())
}

fn list(s: &str) -> Option<Vec<String>> {
    if !s.starts_with('{') {
        return Some(vec![word(s)?]);
    }
    block(s)?
        .into_iter()
        .map(|node| match node.value {
            cwt::Value::Scalar(value) if node.key.is_none() => Some(value.text),
            _ => None,
        })
        .collect()
}

fn replacements(s: &str) -> Option<Vec<(String, String)>> {
    block(s)?
        .into_iter()
        .map(|node| match node.value {
            cwt::Value::Scalar(value) if node.op == Some(cwt::Operator::Assign) => {
                Some((node.key?.text, value.text))
            }
            _ => None,
        })
        .collect()
}

fn without_comment(text: &str) -> &str {
    let mut quoted = false;
    let mut chars = text.char_indices();
    while let Some((i, c)) = chars.next() {
        match c {
            '\\' if quoted => {
                chars.next();
            }
            '"' => quoted = !quoted,
            '#' if !quoted => return &text[..i],
            _ => {}
        }
    }
    text
}

pub(crate) fn option(text: &str) -> Option<RuleOption> {
    let s = without_comment(text).trim();
    match s {
        "optional" => return Some(Optional),
        "required" => return Some(Required),
        "primary" => return Some(Primary),
        "per_definition" => return Some(PerDefinition),
        "tag" => return Some(Tag),
        _ => {}
    }
    let (key, rest) = s.split_at(s.find(['<', '='])?);
    if let Some(value) = rest.strip_prefix("<>") {
        if key.trim() != "type_key_filter" {
            return None;
        }
        return Some(TypeKeyFilter(Operator::Exclude, list(value.trim())?));
    }
    let v = rest.strip_prefix('=')?.trim();
    if v.is_empty() {
        return None;
    }
    Some(match key.trim() {
        "cardinality" => Cardinality(cardinality(v)?),
        "cardinality_max_define" => CardinalityMaxDefine(word(v)?),
        "scopes" => Scopes(list(v)?),
        "scope" => Scope(word(v)?),
        "push_scope" => PushScope(word(v)?),
        "replace_scopes" => ReplaceScopes(replacements(v)?),
        "replace_scope" => ReplaceScope(replacements(v)?),
        "severity" => Severity(word(v)?),
        "type_key_filter" => TypeKeyFilter(Operator::Assign, list(v)?),
        "group" => Group(word(v)?),
        "event_type" => EventType(word(v)?),
        "api_status" => ApiStatus(word(v)?),
        "display_name" => DisplayName(v.into()),
        "file_extensions" => FileExtensions(list(v)?),
        "modifier_categories" => ModifierCategories(list(v)?),
        "inject" => Inject(word(v)?),
        "color_type" => ColorType(word(v)?),
        "graph_related_types" => GraphRelatedTypes(list(v)?),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reads_options() {
        assert_eq!(
            option(r##"type_key_filter = { "a#b" "a<>b" } # comment"##),
            Some(TypeKeyFilter(
                Operator::Assign,
                vec!["a#b".into(), "a<>b".into()]
            ))
        );
        for (s, expected) in [
            (
                "cardinality = ~1..1",
                Cardinality(Bounds {
                    min: 1,
                    max: Some(1),
                    soft_min: true,
                    soft_max: false,
                }),
            ),
            (
                "cardinality = 0..inf",
                Cardinality(Bounds {
                    min: 0,
                    max: None,
                    soft_min: false,
                    soft_max: false,
                }),
            ),
            (
                "cardinality = 0..~1 # soft",
                Cardinality(Bounds {
                    min: 0,
                    max: Some(1),
                    soft_min: false,
                    soft_max: true,
                }),
            ),
            (
                "cardinality_max_define = x",
                CardinalityMaxDefine("x".into()),
            ),
            ("scopes = { x y }", Scopes(vec!["x".into(), "y".into()])),
            ("scope = x", Scope("x".into())),
            ("push_scope = x", PushScope("x".into())),
            (
                "replace_scopes = { this = x }",
                ReplaceScopes(vec![("this".into(), "x".into())]),
            ),
            (
                "replace_scope = { root = x }",
                ReplaceScope(vec![("root".into(), "x".into())]),
            ),
            ("severity = x", Severity("x".into())),
            (
                "type_key_filter = x",
                TypeKeyFilter(Operator::Assign, vec!["x".into()]),
            ),
            (
                "type_key_filter <> x",
                TypeKeyFilter(Operator::Exclude, vec!["x".into()]),
            ),
            ("group = x", Group("x".into())),
            ("event_type = x", EventType("x".into())),
            ("api_status = x", ApiStatus("x".into())),
            ("optional", Optional),
            ("required", Required),
            ("primary", Primary),
            (
                "display_name = Country Event",
                DisplayName("Country Event".into()),
            ),
            (
                "file_extensions = { png }",
                FileExtensions(vec!["png".into()]),
            ),
            (
                r#"modifier_categories = { "AI Economy" }"#,
                ModifierCategories(vec!["AI Economy".into()]),
            ),
            ("inject = x", Inject("x".into())),
            ("color_type = x", ColorType("x".into())),
            ("per_definition", PerDefinition),
            (
                "graph_related_types = { x }",
                GraphRelatedTypes(vec!["x".into()]),
            ),
            ("tag", Tag),
        ] {
            assert_eq!(option(s), Some(expected), "{s}");
        }
        for s in [
            "Scopes = x",
            "optional = yes",
            "replace_scope = { x }",
            "cardinality = 1..bad",
            "scopes = { x = y }",
        ] {
            assert_eq!(option(s), None, "{s}");
        }
    }
}
