use super::{file_definitions, inline, plain};
use crate::{Argument, Code, Diagnostic, Location, Project, Severity};
use pdx_rules::Rules;
use pdxscript::script::syntax::{Entry, Value};
use salsa::Database;
use std::{collections::BTreeMap, path::Path};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Declaration {
    name: String,
    pub scope: String,
    pub location: Location,
}

pub(super) fn parse(
    entry: &Entry,
    rules: &Rules,
    path: &Path,
    map: Option<&inline::SourceMap>,
) -> Result<Declaration, Box<Diagnostic>> {
    let invalid = |expected: &str| {
        Box::new(Diagnostic {
            code: Code::InvalidEventTarget,
            severity: Severity::Error,
            location: Location {
                path: path.into(),
                range: entry.syntax().text_range().into(),
            },
            arguments: vec![Argument::ExpectedForm(expected.into())],
            scope_source: None,
            related: vec![],
        })
    };
    let form = "event_target = { name = <name> scope = <scope type> }";
    let mut name = None;
    let mut scope = None;
    let Some(block) = entry.value().and_then(plain::block) else {
        return Err(invalid(form));
    };
    if !entry.operator().is_some_and(|op| op.syntax().text() == "=") {
        return Err(invalid(form));
    }
    for node in block.items() {
        let field = Entry::cast(node).ok_or_else(|| invalid(form))?;
        if field.marker().is_some() {
            return Err(invalid(form));
        }
        let Some(Value::Scalar(value)) = field.value() else {
            return Err(invalid(form));
        };
        let text = plain::text(value.syntax());
        if text.is_empty() || !field.operator().is_some_and(|op| op.syntax().text() == "=") {
            return Err(invalid(form));
        }
        match field.key().map(|key| plain::text(key.syntax())).as_deref() {
            Some("name") if name.is_none() => {
                name = Some((text, value.syntax().text_range().into()))
            }
            Some("scope") if scope.is_none() => {
                let ty = rules.scopes.display_name(&text);
                if !rules
                    .scopes
                    .scopes
                    .iter()
                    .any(|s| s.name.eq_ignore_ascii_case(&ty))
                {
                    let mut error = invalid("a known scope type");
                    error.location.range = value.syntax().text_range().into();
                    return Err(error);
                }
                scope = Some(ty);
            }
            _ => return Err(invalid(form)),
        }
    }
    let (name, range) = name.ok_or_else(|| invalid("a target name"))?;
    let location = match map {
        Some(map) => map.origin(range).source,
        None => Location {
            path: path.into(),
            range,
        },
    };
    Ok(Declaration {
        name,
        location,
        scope: scope.ok_or_else(|| invalid("a scope type"))?,
    })
}

#[derive(Default, Debug, PartialEq, Eq)]
pub(super) struct Declarations {
    pub names: BTreeMap<String, Declaration>,
    pub diagnostics: Vec<Diagnostic>,
}

#[salsa::tracked(returns(ref))]
pub(super) fn declarations(db: &dyn Database, project: Project) -> Declarations {
    let mut result = Declarations::default();
    for &file in project.files(db) {
        for target in &file_definitions(db, project, file).targets {
            if let Some(first) = result.names.get(&target.name) {
                result.diagnostics.push(Diagnostic {
                    code: Code::DuplicateEventTarget,
                    severity: Severity::Error,
                    location: target.location.clone(),
                    arguments: vec![Argument::Id(target.name.clone())],
                    scope_source: None,
                    related: vec![first.location.clone()],
                });
            } else {
                result.names.insert(target.name.clone(), target.clone());
            }
        }
    }
    result
}
