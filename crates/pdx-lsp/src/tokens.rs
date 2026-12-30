use crate::publish::Document;
use pdx_analysis::{Highlight, HighlightKind};
use serde_json::{Value, json};

const TYPES: &[(HighlightKind, &str)] = &[
    (HighlightKind::Definition, "type"),
    (HighlightKind::Function, "function"),
    (HighlightKind::Variable, "variable"),
    (HighlightKind::Parameter, "parameter"),
    (HighlightKind::Field, "property"),
    (HighlightKind::Translation, "enumMember"),
];

#[derive(Clone)]
pub struct Legend {
    types: Vec<(HighlightKind, &'static str)>,
    declaration: bool,
}

impl Legend {
    pub fn negotiate(client: &Value) -> Option<Self> {
        let full = &client["requests"]["full"];
        if !(full == true || full.is_object())
            || !client["formats"]
                .as_array()?
                .iter()
                .any(|s| s == "relative")
        {
            return None;
        }
        let supported = client["tokenTypes"].as_array()?;
        let types: Vec<_> = TYPES
            .iter()
            .copied()
            .filter(|(_, name)| supported.iter().any(|s| s == name))
            .collect();
        let declaration = client["tokenModifiers"]
            .as_array()
            .is_some_and(|list| list.iter().any(|s| s == "declaration"));
        (!types.is_empty()).then_some(Self { types, declaration })
    }

    pub fn options(&self) -> Value {
        let types: Vec<_> = self.types.iter().map(|(_, name)| name).collect();
        let modifiers: Vec<_> = self
            .declaration
            .then_some("declaration")
            .into_iter()
            .collect();
        json!({"full":true,"legend":{"tokenTypes":types,"tokenModifiers":modifiers}})
    }

    pub fn encode(&self, doc: &Document, highlights: &[Highlight]) -> Value {
        let mut data = Vec::with_capacity(highlights.len() * 5);
        let (mut line, mut column) = (0, 0);
        for highlight in highlights {
            let Some(index) = self
                .types
                .iter()
                .position(|(kind, _)| *kind == highlight.kind)
            else {
                continue;
            };
            let range = doc.range(&highlight.range);
            let start = range.start;
            let length = range.end.character - start.character;
            if length == 0 {
                continue;
            }
            let delta = if start.line == line {
                start.character - column
            } else {
                start.character
            };
            let modifiers = u32::from(self.declaration && highlight.declaration);
            data.extend([start.line - line, delta, length, index as u32, modifiers]);
            line = start.line;
            column = start.character;
        }
        json!({"data":data})
    }
}

#[test]
fn negotiate_only_supported_types_and_modifiers() {
    let mut client = json!({
        "formats":["relative"], "requests":{"range":true},
        "tokenTypes":["parameter","string"], "tokenModifiers":[]
    });
    assert!(Legend::negotiate(&client).is_none());
    client["requests"]["full"] = json!({"delta":true});
    let legend = Legend::negotiate(&client).unwrap();
    assert_eq!(
        legend.options(),
        json!({
            "full":true, "legend":{"tokenTypes":["parameter"],"tokenModifiers":[]}
        })
    );
    let doc = Document::new("name = FLAG".into(), crate::Encoding::Utf16);
    let highlights = [
        Highlight {
            range: 0..4,
            kind: HighlightKind::Field,
            declaration: false,
        },
        Highlight {
            range: 7..11,
            kind: HighlightKind::Parameter,
            declaration: true,
        },
    ];
    assert_eq!(
        legend.encode(&doc, &highlights),
        json!({"data":[0,7,4,0,0]})
    );
    client["formats"] = json!([]);
    assert!(Legend::negotiate(&client).is_none());
}
