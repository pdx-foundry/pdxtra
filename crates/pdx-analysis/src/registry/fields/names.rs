use crate::{
    Argument, Code, Diagnostic, Facts, Origin, ReferenceFamily, ResolvedReference, Severity,
};
use std::collections::{BTreeMap, BTreeSet};

pub(super) struct Occurrence {
    pub set: String,
    pub name: String,
    pub alternatives: Vec<String>,
    pub write: bool,
    pub origin: Origin,
}

pub(super) fn resolve(
    names: Vec<Occurrence>,
    libraries: &[&Facts],
    out: &mut Vec<Diagnostic>,
    mut sites: Option<&mut Vec<ResolvedReference>>,
) -> BTreeMap<String, BTreeSet<String>> {
    let mut local = BTreeMap::new();
    for entry in names.iter().filter(|n| n.write) {
        local
            .entry(entry.set.clone())
            .or_insert_with(BTreeSet::new)
            .insert(entry.name.clone());
    }
    let sources = std::iter::once(&local).chain(libraries.iter().map(|f| &f.values));

    for Occurrence {
        set,
        name,
        alternatives,
        origin,
        write,
    } in names
    {
        if write {
            if let Some(sites) = &mut sites {
                sites.push(ResolvedReference {
                    family: ReferenceFamily::ValueSetter,
                    expected: set,
                    id: name,
                    origin,
                });
            }
            continue;
        }
        let matched = std::iter::once(&set)
            .chain(&alternatives)
            .find(|candidate| {
                sources.clone().any(|values| {
                    values
                        .get(*candidate)
                        .is_some_and(|ids| ids.contains(&name))
                })
            });
        if let Some(matched) = matched {
            if let Some(sites) = &mut sites {
                sites.push(ResolvedReference {
                    family: ReferenceFamily::Value,
                    expected: matched.clone(),
                    id: name,
                    origin,
                });
            }
            continue;
        }
        if sites.is_some() {
            continue;
        }
        let mut arguments = vec![
            Argument::Id(name.clone()),
            Argument::ExpectedKind(set.clone()),
        ];
        if let Some(other) = sources
            .clone()
            .flatten()
            .filter(|(_, ids)| ids.contains(&name))
            .map(|(key, _)| key)
            .min()
        {
            arguments.push(Argument::ActualKind(other.clone()));
        }
        if let Some((_, suggestion)) = sources
            .clone()
            .filter_map(|s| s.get(&set))
            .flatten()
            .filter(|id| id.len().abs_diff(name.len()) <= 2)
            .map(|id| (strsim::levenshtein(&name, id), id))
            .filter(|(distance, _)| *distance <= 2)
            .min()
        {
            arguments.push(Argument::SuggestedId(suggestion.clone()));
        }
        let related = match origin.expansion.first() {
            Some(crate::ExpansionFrame::Call(call)) => vec![call.clone()],
            _ => vec![],
        };
        out.push(Diagnostic {
            location: origin.source,
            code: Code::UnknownReference,
            // Missing script-set names are errors even on warning-level aliases (PDX-85).
            severity: Severity::Error,
            arguments,
            related,
        });
    }

    local
}
