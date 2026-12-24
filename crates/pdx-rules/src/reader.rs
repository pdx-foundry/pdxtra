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

#[derive(Debug)]
pub struct Rule {
    pub file: &'static str,
    pub line: usize,
    /// Bare values have neither a key nor an operator.
    pub key: Option<Expression>,
    pub operator: Option<Operator>,
    pub value: RuleValue,
    /// Recognized options in source order. Invalid options produce load diagnostics.
    pub options: Vec<RuleOption>,
    pub documentation: Vec<String>,
}

#[derive(Debug)]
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
    pub file: &'static str,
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
        self.read_node(node, false)
    }

    fn read_node(&mut self, node: Node, in_type: bool) -> Rule {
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
        let key = node.key.map(|k| self.scalar(k, true));
        // Registry metadata names literal fields, even when a name is a CWT keyword.
        let metadata = in_type
            && matches!(&key,Some(Expression::Literal(k)) if matches!(k.as_str(),"name_field"|"path"|"path_extension"));
        let is_type = matches!(key, Some(Expression::Type(_)));
        let value = match node.value {
            cwt::Value::Scalar(s) if metadata => RuleValue::Scalar(Expression::Literal(s.text)),
            cwt::Value::Scalar(s) => RuleValue::Scalar(self.scalar(s, false)),
            cwt::Value::Block { nodes, .. } => RuleValue::Block(
                nodes
                    .into_iter()
                    .map(|n| self.read_node(n, is_type))
                    .collect(),
            ),
        };
        Rule {
            file: self.file,
            line: node.span.line,
            key,
            operator,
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
        file,
        diagnostics: doc.diagnostics,
    };
    let root = reader.read(doc.nodes.into_iter().next().unwrap());
    assert!(reader.diagnostics.is_empty());
    assert_eq!(root.documentation, ["Header !="]);
    assert_eq!(root.options, [RuleOption::Primary]);
    assert_eq!(
        (root.file, root.line, root.operator),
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
