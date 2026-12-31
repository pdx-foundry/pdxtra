use crate::publish::Document;
use pdx_analysis::{Highlight, HighlightKind};
use serde_json::{Value, json};
use std::collections::HashMap;

// Prefer a role the editor can style separately. Clients that only advertise
// standard types still get their normal function, variable and ID colors.
const TYPES: &[(HighlightKind, &[&str])] = &[
    (HighlightKind::GameId, &["pdxGameId", "type"]),
    (HighlightKind::Trigger, &["pdxTrigger", "function"]),
    (HighlightKind::Effect, &["pdxEffect", "function"]),
    (HighlightKind::Variable, &["variable"]),
    (HighlightKind::Parameter, &["parameter"]),
    (HighlightKind::Field, &["property"]),
    (
        HighlightKind::Translation,
        &["pdxLocalization", "enumMember"],
    ),
    (HighlightKind::Modifier, &["pdxModifier", "property"]),
    (HighlightKind::ScopeSlot, &["pdxScopeSlot", "keyword"]),
    (HighlightKind::ScopeLink, &["pdxScopeLink", "namespace"]),
    (HighlightKind::EventTarget, &["pdxEventTarget", "variable"]),
    (HighlightKind::Flag, &["pdxFlag", "variable"]),
    (
        HighlightKind::ScriptedVariable,
        &["pdxScriptedVariable", "variable"],
    ),
    (HighlightKind::EnumMember, &["enumMember"]),
    (HighlightKind::Type, &["type"]),
    (HighlightKind::Namespace, &["namespace"]),
];

#[derive(Clone)]
pub struct Legend {
    types: Vec<&'static str>,
    indices: HashMap<HighlightKind, u32>,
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
        let mut types = Vec::new();
        let mut indices = HashMap::new();
        for &(kind, choices) in TYPES {
            let Some(&name) = choices
                .iter()
                .find(|&&name| supported.iter().any(|s| s == name))
            else {
                continue;
            };
            let index = types.iter().position(|&ty| ty == name).unwrap_or_else(|| {
                types.push(name);
                types.len() - 1
            });
            indices.insert(kind, index as u32);
        }
        let declaration = client["tokenModifiers"]
            .as_array()
            .is_some_and(|list| list.iter().any(|s| s == "declaration"));
        (!types.is_empty()).then_some(Self {
            types,
            indices,
            declaration,
        })
    }

    pub fn options(&self) -> Value {
        let modifiers: Vec<_> = self
            .declaration
            .then_some("declaration")
            .into_iter()
            .collect();
        json!({"full":true,"legend":{"tokenTypes":self.types,"tokenModifiers":modifiers}})
    }

    pub fn encode(&self, doc: &Document, highlights: &[Highlight]) -> Value {
        let mut data = Vec::with_capacity(highlights.len() * 5);
        let (mut line, mut column) = (0, 0);
        for highlight in highlights {
            let Some(&index) = self.indices.get(&highlight.kind) else {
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
            data.extend([start.line - line, delta, length, index, modifiers]);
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

#[test]
fn prefer_custom_roles_and_share_fallback_indices() {
    let legend = Legend::negotiate(&json!({
        "formats":["relative"], "requests":{"full":true},
        "tokenTypes":["function","pdxTrigger","variable"]
    }))
    .unwrap();
    assert_eq!(legend.types, ["pdxTrigger", "function", "variable"]);
    assert_eq!(legend.indices[&HighlightKind::Trigger], 0);
    assert_eq!(legend.indices[&HighlightKind::Effect], 1);
    for kind in [
        HighlightKind::Flag,
        HighlightKind::EventTarget,
        HighlightKind::ScriptedVariable,
    ] {
        assert_eq!(legend.indices[&kind], 2);
    }
    assert!(!legend.indices.contains_key(&HighlightKind::GameId));
}
