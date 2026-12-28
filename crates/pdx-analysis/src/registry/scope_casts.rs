//! Validate module syntax even in bodies without field rules.
use super::{inline::SourceMap, plain};
use crate::{Argument, Code, Diagnostic, Location, Severity, scope};
use pdx_rules::ScopeTables;
use pdxscript::script::syntax::{Entry, Kind, SyntaxNode, Value};
use std::path::Path;

impl super::Item {
    // Plain inline templates are parsed in the mode of their enclosing module.
    pub(super) fn cast_name(
        &self,
        entry: &Entry,
    ) -> Option<pdxscript::script::syntax::SyntaxToken> {
        let name = entry.scope_cast()?.name()?;
        self.origin_at(name.text_range().into())
            .expansion
            .is_empty()
            .then_some(name)
    }
}

pub(super) fn validate(
    diagnostics: &mut Vec<Diagnostic>,
    path: &Path,
    tables: &ScopeTables,
    root: &SyntaxNode,
    map: Option<&SourceMap>,
) {
    for node in root.descendants() {
        let (range, code, arguments) = match node.kind() {
            Kind::ScopeCast => {
                let Some(entry) = node.parent().and_then(Entry::cast) else {
                    continue;
                };
                let Some(name) = entry.scope_cast().and_then(|cast| cast.name()) else {
                    continue;
                };
                let key = entry.key().unwrap();
                let text = plain::text(key.syntax());
                if scope::parse(tables, &text).is_none() && scope::parameter_name(&text).is_none() {
                    (key.syntax().text_range(), Code::InvalidScopeCast, vec![])
                } else if scope::declared_type(tables, name.text()).is_none() {
                    (
                        name.text_range(),
                        Code::InvalidValue,
                        vec![Argument::ExpectedForm("a known scope type".into())],
                    )
                } else {
                    continue;
                }
            }
            Kind::Scalar if node.text() == "as" && non_block_cast(&node) => {
                (node.text_range(), Code::InvalidScopeCast, vec![])
            }
            _ => continue,
        };
        if map.is_some_and(|m| m.overlaps_call(range.into())) {
            continue;
        }
        diagnostics.push(Diagnostic {
            code,
            severity: Severity::Error,
            location: Location {
                path: path.into(),
                range: range.into(),
            },
            arguments,
            scope_source: None,
            related: vec![],
        });
    }
}

// With no opening brace the native grammar keeps two bare words and an
// assignment: `cost`, `as`, `country = 5`. A field named `as` is an entry.
fn non_block_cast(keyword: &SyntaxNode) -> bool {
    let Some(key) = keyword.prev_sibling() else {
        return false;
    };
    let Some(entry) = keyword.next_sibling().and_then(Entry::cast) else {
        return false;
    };
    key.kind() == Kind::Scalar
        && key.first_token().is_some_and(|t| t.kind() == Kind::Word)
        && entry.operator().is_some_and(|op| op.syntax().text() == "=")
        && matches!(
            entry.value(),
            Some(Value::Scalar(_) | Value::HeadedBlock(_))
        )
}
