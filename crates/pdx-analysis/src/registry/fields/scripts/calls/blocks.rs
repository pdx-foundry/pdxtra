//! Check the native spelling of script arguments before allocating escaped output.
use super::diagnostic;
use crate::{Argument, Code, Diagnostic, File, Location, Origin, ScriptDefaults};
use pdxscript::script::syntax::{Function, Kind};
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
    for item in crate::parse(db, file).root().items() {
        let defaults = Function::cast(item.clone())
            .as_ref()
            .map(ScriptDefaults::from_function)
            .unwrap_or_default();
        let mut depth = 0;
        let mut remaining = MAX_ESCAPE_BYTES;
        for element in item.descendants_with_tokens() {
            let kind = element.kind();
            if matches!(kind, Kind::LBrace | Kind::RBrace | Kind::MissingRBrace)
                && let Some(node) = element.parent()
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
            let Some(token) = element.as_token() else {
                continue;
            };
            let mut escapes = 0usize;
            let mut multiline = false;
            defaults.write_token(kind, token.text(), |part| {
                escapes = escapes.saturating_add(part.matches(['\\', '"']).count());
                multiline |= kind != Kind::NativeMath && part.contains(['\r', '\n']);
            });
            if multiline {
                errors.push(diagnostic(
                    &origin(token.text_range().into()),
                    Code::InvalidValue,
                    vec![Argument::ExpectedForm(
                        "a single-line value inside a script argument".into(),
                    )],
                ));
            }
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
}
