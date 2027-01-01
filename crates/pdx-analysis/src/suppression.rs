//! Match native comments against final primary locations in the original files.
use crate::{Argument, Code, Diagnostic, File, Location, Project, Severity, parse};
use pdxscript::script::syntax::Kind;
use salsa::Database;
use std::{collections::BTreeMap, ops::Range};

const DIRECTIVE: &str = "pdx-ignore-next-line";

fn suppressible(code: Code) -> bool {
    use Code::*;
    // A suppression cannot supply a missing declaration or give it a safe,
    // unique output path. Keep these errors alongside parser diagnostics.
    !matches!(
        code,
        MissingClosingBrace
            | MissingValue
            | MissingName
            | UnexpectedToken
            | UnterminatedString
            | InvalidToken
            | Syntax
            | NestingLimit
            | StrayClosingBrace
            | UnclosedAtEof
            | OperatorLessEntry
            | UnsupportedBuildForm
            | MissingRegistryMarker
            | AmbiguousEventName
            | InvalidRegistryMarker
            | UnknownKind
            | MissingModule
            | CircularModule
            | DuplicateModule
            | InvalidOutputName
            | DuplicateOutputName
            | NestedOutputName
            | OutputConflict
            | ConflictingOutputName
            | InvalidSuppression
            | UnusedSuppression
    )
}

#[derive(Debug, PartialEq, Eq)]
struct Directive {
    comment: Range<usize>,
    target: Range<usize>,
    request: Request,
}

#[derive(Debug, PartialEq, Eq)]
enum Request {
    Suppress(Code),
    Invalid(Option<String>),
}

impl Directive {
    fn warning(&self, path: &std::path::Path) -> Diagnostic {
        let (code, name) = match &self.request {
            Request::Suppress(code) => (Code::UnusedSuppression, Some(code.as_str())),
            Request::Invalid(name) => (Code::InvalidSuppression, name.as_deref()),
        };
        Diagnostic {
            code,
            severity: Severity::Warning,
            location: Location {
                path: path.into(),
                range: self.comment.clone(),
            },
            arguments: name.map(|s| Argument::Id(s.into())).into_iter().collect(),
            scope_source: None,
            related: Vec::new(),
        }
    }
}

#[salsa::tracked(returns(ref))]
fn directives(db: &dyn Database, file: File) -> Vec<Directive> {
    let text = file.text(db);
    if pdx_localization::is_localization(file.path(db)) || !text.contains(DIRECTIVE) {
        return Vec::new();
    }

    let lines = crate::line_starts(text);
    let mut result = Vec::new();
    for element in parse(db, file).syntax().descendants_with_tokens() {
        if element.kind() != Kind::Comment {
            continue;
        }
        let token = element.into_token().unwrap();
        // The native lexer can include text after a lone CR in the comment.
        let content = token.text().split('\r').next().unwrap();
        let mut words = content[1..].split_whitespace();
        if words.next() != Some(DIRECTIVE) {
            continue;
        }
        let name = match (words.next(), words.next()) {
            (Some("--"), _) => None,
            (name, None | Some("--")) => name,
            _ => None,
        };
        let request = match name.and_then(Code::from_name) {
            Some(code) if suppressible(code) => Request::Suppress(code),
            _ => Request::Invalid(name.map(str::to_owned)),
        };
        let start = usize::from(token.text_range().start());
        let next = lines.partition_point(|&offset| offset <= start);
        let line_start = |line: usize| lines.get(line).copied().unwrap_or(text.len());
        result.push(Directive {
            comment: start..start + content.len(),
            target: line_start(next)..line_start(next + 1),
            request,
        });
    }
    result
}

pub(crate) fn apply(
    db: &dyn Database,
    project: Project,
    diagnostics: &mut Vec<Diagnostic>,
) -> usize {
    let mut by_path = BTreeMap::new();
    for &file in project.files(db) {
        let comments = directives(db, file);
        if !comments.is_empty() {
            by_path.insert(file.path(db), (comments, vec![false; comments.len()]));
        }
    }
    if by_path.is_empty() {
        return 0;
    }

    let before = diagnostics.len();
    diagnostics.retain(|d| {
        let Some((comments, used)) = by_path.get_mut(&d.location.path) else {
            return true;
        };
        let offset = d.location.range.start;
        let index = comments.partition_point(|c| c.target.end <= offset);
        if let Some(c) = comments.get(index)
            && c.target.contains(&offset)
            && c.request == Request::Suppress(d.code)
            && !crate::registry::is_invalid_module_name(db, project, d)
        {
            used[index] = true;
            return false;
        }
        true
    });

    let suppressed = before - diagnostics.len();
    for (path, (comments, used)) in by_path {
        for (comment, used) in comments.iter().zip(used) {
            if !used {
                diagnostics.push(comment.warning(path));
            }
        }
    }
    suppressed
}
