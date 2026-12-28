//! Validate the original tokens that will be written inside quoted script.
use super::diagnostic;
use crate::{Argument, Code, Diagnostic, File, Location, Origin};
use pdxscript::script::syntax::Kind;
use std::collections::HashSet;

// Each layer doubles the escapes required for a quote or backslash. Bound
// this growth before rendering, even when the source is only a few lines.
const MAX_ESCAPE_BYTES: usize = 16 * 1024 * 1024;

pub(super) fn validate(
    db: &dyn salsa::Database,
    file: File,
    blocks: &[Location],
    errors: &mut Vec<Diagnostic>,
) {
    let path = file.path(db);
    let ranges: HashSet<_> = blocks
        .iter()
        .filter(|b| b.path == *path)
        .map(|b| b.range.clone())
        .collect();
    let origin = |range| Origin {
        source: Location {
            path: path.clone(),
            range,
        },
        expansion: Vec::new(),
    };
    let mut depth = 0;
    let mut remaining = MAX_ESCAPE_BYTES;
    for token in crate::parse(db, file)
        .syntax()
        .descendants_with_tokens()
        .filter_map(|e| e.into_token())
    {
        let kind = token.kind();
        if matches!(kind, Kind::LBrace | Kind::RBrace)
            && let Some(node) = token.parent()
            && ranges.contains(&node.text_range().into())
        {
            if kind == Kind::LBrace {
                if depth == 0 {
                    remaining = MAX_ESCAPE_BYTES;
                }
                // Both delimiters become quotes at the current depth.
                let Some(left) = remaining.checked_sub(2 << depth) else {
                    errors.push(diagnostic(
                        &origin(node.text_range().into()),
                        Code::NestingLimit,
                        vec![],
                    ));
                    break;
                };
                remaining = left;
                depth += 1;
            } else {
                depth -= 1;
            }
            continue;
        }
        if depth == 0 || matches!(kind, Kind::Whitespace | Kind::Comment) {
            continue;
        }
        if matches!(kind, Kind::Quoted | Kind::RawText) && token.text().contains(['\r', '\n']) {
            errors.push(diagnostic(
                &origin(token.text_range().into()),
                Code::InvalidValue,
                vec![Argument::ExpectedForm(
                    "a single-line value inside a script argument".into(),
                )],
            ));
        }
        let escapes = token.text().matches(['\\', '"']).count();
        let cost = escapes.saturating_mul(1 << depth);
        let Some(left) = remaining.checked_sub(cost) else {
            errors.push(diagnostic(
                &origin(token.text_range().into()),
                Code::NestingLimit,
                vec![],
            ));
            break;
        };
        remaining = left;
    }
}
