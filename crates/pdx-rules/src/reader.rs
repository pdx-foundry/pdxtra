use crate::{
    Expression,
    expression::expression,
    options::{RuleOption, option},
};
use pdxscript::cwt::{self, Diagnostic, Node};

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum Operator {
    Assign,
    Equal,
    Exclude,
    NotEqual,
}

#[derive(Debug, Clone)]
pub struct Rule {
    pub file: std::sync::Arc<str>,
    pub line: usize,
    pub span: pdxscript::Span,
    pub cardinality: crate::Bounds,
    pub(crate) valid: bool,
    pub spelling: Option<String>,
    /// Bare values have neither a key nor an operator.
    pub key: Option<Expression>,
    pub operator: Option<Operator>,
    /// Symbolic CWT form used in value diagnostics.
    pub value_form: String,
    pub value: RuleValue,
    /// Recognized options in source order. Invalid options produce load diagnostics.
    pub options: Vec<RuleOption>,
    /// Project correction applied after all CWT options, including single aliases.
    pub scope_override: Option<std::sync::Arc<crate::ScopeOverride>>,
    pub documentation: Vec<String>,
}

#[derive(Debug, Clone)]
pub enum RuleValue {
    Scalar(Expression),
    Block(Vec<Rule>),
}

fn negative_operator(s: &str) -> Option<Operator> {
    if s.starts_with("<>") {
        Some(Operator::Exclude)
    } else if s.starts_with("!=") {
        Some(Operator::NotEqual)
    } else {
        None
    }
}

// The syntax parser knows only = and ==. Substitute equal-width tokens outside
// strings and comments so all spans still index the original source.
pub(crate) fn parse(source: &str, file: &str) -> cwt::Document {
    if !source.contains("<>") && !source.contains("!=") {
        return cwt::parse(source, file);
    }
    let mut input = source.to_owned();
    let mut quoted = false;
    let mut chars = source.char_indices();
    while let Some((i, c)) = chars.next() {
        match c {
            '\\' if quoted => {
                chars.next();
            }
            '"' => quoted = !quoted,
            '#' if !quoted => {
                chars.find(|(_, c)| *c == '\n');
            }
            '<' | '!' if !quoted && negative_operator(&source[i..]).is_some() => {
                input.replace_range(i..i + 2, "==");
                chars.next();
            }
            _ => {}
        }
    }
    cwt::parse(&input, file)
}

pub(crate) struct Reader<'a> {
    pub file: std::sync::Arc<str>,
    pub source: &'a str,
    pub diagnostics: Vec<Diagnostic>,
}

impl Reader<'_> {
    fn scalar(&mut self, s: cwt::Scalar, key: bool) -> Expression {
        if s.quoted {
            return Expression::Literal(s.text);
        }
        expression(&s.text, key).unwrap_or_else(|| {
            self.diagnostics.push(Diagnostic {
                kind: "invalid-expression".into(),
                span: s.span,
                message: s.text.clone(),
            });
            Expression::Invalid(s.text)
        })
    }

    pub fn read(&mut self, node: Node) -> Rule {
        self.read_node(node, None, false)
    }

    fn read_node(&mut self, node: Node, parent: Option<&Expression>, literal_member: bool) -> Rule {
        let before = self.diagnostics.len();
        let mut options = Vec::new();
        let mut documentation = Vec::new();
        for a in node.annotations {
            if a.hashes >= 3 {
                documentation.push(a.text);
            } else if let Some(o) = option(&a.text) {
                options.push(o);
            } else {
                self.diagnostics.push(Diagnostic {
                    kind: "invalid-option".into(),
                    span: a.span,
                    message: a.text,
                });
            }
        }
        let operator = node.key.as_ref().map(|k| {
            let mut rest = self.source[k.span.end..].trim_start();
            while rest.starts_with('#') {
                let Some((_, tail)) = rest.split_once('\n') else {
                    break;
                };
                rest = tail.trim_start();
            }
            negative_operator(rest).unwrap_or(match node.op {
                Some(cwt::Operator::Equal) => Operator::Equal,
                _ => Operator::Assign,
            })
        });
        let spelling = match &node.key {
            Some(key) => Some(key.text.clone()),
            None if parent.is_none() => {
                Some(self.source[node.span.start..node.span.end].to_owned())
            }
            None => None,
        };
        // Kind fields and enum members can have the same names as CWT keywords.
        let in_type = matches!(parent, Some(Expression::Type(_)));
        let key = node.key.map(|k| {
            if in_type && !k.text.starts_with("subtype[") {
                Expression::Literal(k.text)
            } else {
                self.scalar(k, true)
            }
        });
        let metadata = in_type && matches!(key, Some(Expression::Literal(_)));
        let enum_members = matches!(parent, Some(Expression::Literal(s)) if s=="enums")
            && matches!(key, Some(Expression::Enum(_)));
        let mut valid = before == self.diagnostics.len();
        let value_form = match &node.value {
            cwt::Value::Scalar(s) => s.text.clone(),
            cwt::Value::Block { .. } => "block".into(),
        };
        let value = match node.value {
            cwt::Value::Scalar(s) if metadata || literal_member => {
                RuleValue::Scalar(Expression::Literal(s.text))
            }
            cwt::Value::Scalar(s) => RuleValue::Scalar(self.scalar(s, false)),
            cwt::Value::Block { nodes, .. } => RuleValue::Block(
                nodes
                    .into_iter()
                    .map(|n| self.read_node(n, key.as_ref(), enum_members))
                    .collect(),
            ),
        };
        valid &= !matches!(value, RuleValue::Scalar(Expression::Invalid(_)));
        let cardinality = options
            .iter()
            .find_map(|o| match o {
                RuleOption::Cardinality(b) => Some(*b),
                _ => None,
            })
            .unwrap_or_default();
        Rule {
            valid,
            scope_override: None,
            spelling,
            cardinality,
            span: node.span,
            file: self.file.clone(),
            line: node.span.line,
            key,
            operator,
            value_form,
            value,
            options,
            documentation,
        }
    }
}

#[test]
fn preserves_operators_annotations_and_bare_values() {
    let source = r#"### Header !=
## primary
outer = { a==bool b # comment
 <>int c # comment
 !="<>!=" scalar }"#;
    let file = "test.cwt";
    let doc = parse(source, file);
    let mut reader = Reader {
        source,
        file: file.into(),
        diagnostics: doc.diagnostics,
    };
    let root = reader.read(doc.nodes.into_iter().next().unwrap());
    assert!(reader.diagnostics.is_empty());
    assert_eq!(root.documentation, ["Header !="]);
    assert_eq!(root.options, [RuleOption::Primary]);
    assert_eq!(
        (root.file.as_ref(), root.line, root.operator),
        (file, 3, Some(Operator::Assign))
    );
    let RuleValue::Block(nodes) = root.value else {
        panic!()
    };
    assert_eq!(
        nodes.iter().map(|n| n.operator).collect::<Vec<_>>(),
        [
            Some(Operator::Equal),
            Some(Operator::Exclude),
            Some(Operator::NotEqual),
            None
        ]
    );
    assert!(matches!(&nodes[2].value,RuleValue::Scalar(Expression::Literal(v)) if v=="<>!="));
    assert!(matches!(
        nodes[3].value,
        RuleValue::Scalar(Expression::Scalar)
    ));
}
