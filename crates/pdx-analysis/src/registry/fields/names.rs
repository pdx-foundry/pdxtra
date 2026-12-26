use crate::{
    Argument, Code, Diagnostic, Facts, Origin, ReferenceFamily, ResolvedReference, Severity,
};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Occurrence {
    pub set: String,
    pub name: String,
    pub alternatives: Vec<String>,
    pub write: bool,
    /// Severity of the report if no script sets the name.
    pub severity: Severity,
    pub origin: Origin,
}

// A flag or variable that is never set reads as absent, which is legal.
pub(super) fn can_stay_unset(set: &str) -> bool {
    set == "variable" || set.ends_with("_flag")
}

pub(super) type Sets = BTreeMap<String, BTreeSet<String>>;

pub(super) fn setters<'a>(names: impl Iterator<Item = &'a Occurrence>) -> Sets {
    let mut local = BTreeMap::new();
    for entry in names.filter(|n| n.write) {
        local
            .entry(entry.set.clone())
            .or_insert_with(BTreeSet::new)
            .insert(entry.name.clone());
    }
    local
}

pub(super) fn sources<'a>(
    local: &'a Sets,
    libraries: impl Iterator<Item = &'a Facts>,
) -> Vec<&'a Sets> {
    std::iter::once(local)
        .chain(libraries.map(|f| &f.values))
        .collect()
}

impl Occurrence {
    fn matching_set(&self, sources: &[&Sets]) -> Option<&String> {
        std::iter::once(&self.set)
            .chain(&self.alternatives)
            .find(|set| {
                sources
                    .iter()
                    .any(|values| values.get(*set).is_some_and(|ids| ids.contains(&self.name)))
            })
    }

    pub(super) fn into_site(self, sources: &[&Sets]) -> Option<ResolvedReference> {
        let (family, expected) = if self.write {
            (ReferenceFamily::ValueSetter, self.set)
        } else {
            (ReferenceFamily::Value, self.matching_set(sources)?.clone())
        };
        Some(ResolvedReference {
            family,
            expected,
            id: self.name,
            origin: self.origin,
        })
    }

    pub(super) fn diagnostic(&self, sources: &[&Sets]) -> Option<Diagnostic> {
        if self.write || self.matching_set(sources).is_some() {
            return None;
        }
        let Self {
            name, set, origin, ..
        } = self;
        let mut arguments = vec![
            Argument::Id(name.clone()),
            Argument::ExpectedKind(set.clone()),
        ];
        if let Some(other) = sources
            .iter()
            .copied()
            .flatten()
            .filter(|(_, ids)| ids.contains(name))
            .map(|(key, _)| key)
            .min()
        {
            arguments.push(Argument::ActualKind(other.clone()));
        }
        if let Some((_, suggestion)) = sources
            .iter()
            .filter_map(|s| s.get(set))
            .flatten()
            .filter(|id| id.len().abs_diff(name.len()) <= 2)
            .map(|id| (strsim::levenshtein(name, id), id))
            .filter(|(distance, _)| *distance <= 2)
            .min()
        {
            arguments.push(Argument::SuggestedId(suggestion.clone()));
        }
        let related = match origin.expansion.first() {
            Some(crate::ExpansionFrame::Call(call)) => vec![call.clone()],
            _ => vec![],
        };
        Some(Diagnostic {
            location: origin.source.clone(),
            code: Code::UnknownReference,
            severity: self.severity,
            arguments,
            related,
        })
    }
}
