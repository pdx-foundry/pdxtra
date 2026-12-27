use crate::{
    Argument, Code, Diagnostic, Facts, Origin, ReferenceFamily, ResolvedReference, Severity,
};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Occurrence {
    pub target: Option<super::targets::Read>,
    pub set: String,
    pub name: String,
    /// Other sets in the same field. A reader needs one of them. A setter
    /// writes them all.
    pub alternatives: Vec<String>,
    pub write: bool,
    /// Severity of the report if no script sets the name.
    pub severity: Severity,
    pub origin: Origin,
}

// An optional region can supply a setter, but a read might never run.
pub(super) fn keep_setters(names: &mut Vec<Occurrence>, start: usize) {
    let mut optional = names.split_off(start);
    optional.retain(|name| name.write);
    names.append(&mut optional);
}

// A flag or variable that is never set reads as absent, which is legal.
pub(super) fn can_stay_unset(set: &str) -> bool {
    set == "variable" || set.ends_with("_flag")
}

pub(super) type Sets = BTreeMap<String, BTreeSet<String>>;

pub(super) fn setters<'a>(names: impl Iterator<Item = &'a Occurrence>) -> Sets {
    let mut local = BTreeMap::new();
    for entry in names.filter(|n| n.write) {
        for set in std::iter::once(&entry.set).chain(&entry.alternatives) {
            local
                .entry(set.clone())
                .or_insert_with(BTreeSet::new)
                .insert(entry.name.clone());
        }
    }
    local
}

pub(super) fn sources<'a>(
    local: &'a Sets,
    predefined: &'a Sets,
    libraries: impl Iterator<Item = &'a Facts>,
) -> Vec<&'a Sets> {
    [local, predefined]
        .into_iter()
        .chain(libraries.map(|f| &f.values))
        .collect()
}

/// The setter name behind a flag such as `host_0`. The game replaces the
/// scope in `host_@this` with a number.
fn dynamic_flag<'a>(set: &str, name: &'a str) -> Option<&'a str> {
    let prefix = name.trim_end_matches(|c: char| c.is_ascii_digit());
    (set.ends_with("_flag") && prefix.len() < name.len() && prefix.ends_with('_')).then_some(prefix)
}

impl Occurrence {
    pub(super) fn matching_set(&self, sources: &[&Sets]) -> Option<&String> {
        std::iter::once(&self.set)
            .chain(&self.alternatives)
            .find(|set| {
                let dynamic = dynamic_flag(set, &self.name);
                sources
                    .iter()
                    .filter_map(|values| values.get(*set))
                    .any(|ids| {
                        ids.contains(&self.name) || dynamic.is_some_and(|name| ids.contains(name))
                    })
            })
    }

    pub(super) fn into_site(self, sources: &[&Sets]) -> Option<ResolvedReference> {
        let (family, expected) = if self.write {
            (ReferenceFamily::ValueSetter, self.set)
        } else if self.set == "event_target" {
            if !self.target.as_ref()?.can_mutate() {
                return None;
            }
            (ReferenceFamily::EventTarget, self.set)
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
        if self.write
            || match &self.target {
                Some(target) => !target.missing(),
                None => self.matching_set(sources).is_some(),
            }
        {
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
            .filter(|(kind, ids)| {
                (*kind != set && (*kind != "global_event_target" || self.target.is_none()))
                    && ids.contains(name)
            })
            .map(|(key, _)| key)
            .min()
        {
            arguments.push(Argument::ActualKind(other.clone()));
        }
        if let Some(target) = &self.target {
            if let Some(suggestion) = target.suggestion() {
                arguments.push(Argument::SuggestedId(suggestion.into()));
            }
        } else if let Some((_, suggestion)) = sources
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
            scope_source: None,
            related,
        })
    }
}
