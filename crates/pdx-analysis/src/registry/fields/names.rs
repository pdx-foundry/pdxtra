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
    /// Flag selected by THIS for fields that list several flag kinds.
    pub scoped_flag: Option<String>,
    /// Optional regions can constrain a declared flag without requiring a setter.
    pub missing_severity: Option<Severity>,
    pub origin: Origin,
}

// An optional region can supply a setter, but a read might never run.
pub(super) fn guard_reads(names: &mut Vec<Occurrence>, start: usize) {
    let mut optional = names.split_off(start);
    optional.retain_mut(|name| {
        if name.write {
            return true;
        }
        name.missing_severity = None;
        name.set.ends_with("_flag")
    });
    names.append(&mut optional);
}

// A flag or variable that is never set reads as absent, which is legal.
pub(super) fn can_stay_unset(set: &str) -> bool {
    set == "variable" || set.ends_with("_flag")
}

/// Flag name, then declared kind and its first declaration.
pub(super) type Flags = BTreeMap<String, BTreeMap<String, crate::Location>>;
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
pub(in crate::registry) fn numeric_family(name: &str) -> Option<&str> {
    let prefix = name.trim_end_matches(|c: char| c.is_ascii_digit());
    (prefix.len() < name.len() && prefix.ends_with('_')).then_some(prefix)
}

pub(super) fn declared_kinds<'a>(
    flags: &'a Flags,
    name: &str,
) -> Option<&'a BTreeMap<String, crate::Location>> {
    flags.get(name).or_else(|| flags.get(numeric_family(name)?))
}

// A saved date writes a variable as well as the flag for the current object.
// Preserve all setter alternatives for names with no explicit declaration.
pub(super) fn scoped_flag(
    set: &str,
    alternatives: &[String],
    scope: &crate::scope::ScopeType,
    tables: &pdx_rules::ScopeTables,
) -> Option<String> {
    if alternatives.is_empty() {
        return None;
    }
    let crate::scope::ScopeType::Types(types) = scope else {
        return None;
    };
    if types.len() != 1 {
        return None;
    }
    let this = types.first()?;
    std::iter::once(set)
        .chain(alternatives.iter().map(String::as_str))
        .find_map(|kind| {
            let owner = match kind.strip_suffix("_flag")? {
                "star" => "system",
                "archaeology" => "archaeological_site",
                "global" => "no_scope",
                "planet" if this == "colony" => "colony",
                other => other,
            };
            tables.accepts(owner, this).then(|| kind.to_owned())
        })
}

impl Occurrence {
    pub(super) fn navigation_sites(&self, out: &mut Vec<ResolvedReference>) {
        // Target reads need reaching saves from the flow solver.
        if self.set == "event_target" {
            return;
        }
        let mut record = |kind: &String| {
            // A saved date can also write a variable. Only flag alternatives
            // compete for the current scope.
            if kind.ends_with("_flag")
                && self.scoped_flag.as_ref().is_some_and(|scope| scope != kind)
            {
                return;
            }
            out.push(ResolvedReference {
                family: if self.write {
                    ReferenceFamily::ValueSetter
                } else {
                    ReferenceFamily::Value
                },
                id: self.name.clone(),
                expected: kind.clone(),
                origin: self.origin.clone(),
            })
        };
        if !self.write
            && let Some(kind) = &self.scoped_flag
        {
            record(kind);
            return;
        }
        record(&self.set);
        self.alternatives.iter().for_each(record);
    }

    pub(super) fn matching_set(&self, sources: &[&Sets]) -> Option<&String> {
        std::iter::once(&self.set)
            .chain(&self.alternatives)
            .find(|set| {
                let dynamic = numeric_family(&self.name).filter(|_| set.ends_with("_flag"));
                sources
                    .iter()
                    .filter_map(|values| values.get(*set))
                    .any(|ids| {
                        ids.contains(&self.name) || dynamic.is_some_and(|name| ids.contains(name))
                    })
            })
    }

    pub(super) fn into_site(self, sources: &[&Sets]) -> Option<ResolvedReference> {
        self.missing_severity?;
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

    fn flag_mismatch(&self, flags: &Flags) -> Option<Diagnostic> {
        if flags.is_empty() {
            return None;
        }
        let declared = declared_kinds(flags, &self.name)?;
        let used = if let Some(kind) = &self.scoped_flag {
            kind
        } else {
            let mut kinds = std::iter::once(&self.set)
                .chain(&self.alternatives)
                .filter(|kind| kind.ends_with("_flag"));
            let first = kinds.next()?;
            if kinds.any(|kind| declared.contains_key(kind)) {
                return None;
            }
            first
        };
        if declared.contains_key(used) {
            return None;
        }
        let mut arguments = vec![
            Argument::Id(self.name.clone()),
            Argument::ExpectedKind(used.clone()),
        ];
        arguments.extend(declared.keys().cloned().map(Argument::ActualKind));
        let mut related = self.related();
        related.extend(declared.values().cloned());
        Some(Diagnostic {
            location: self.origin.source.clone(),
            code: Code::FlagKindMismatch,
            severity: Severity::Error,
            arguments,
            scope_source: None,
            related,
        })
    }

    fn related(&self) -> Vec<crate::Location> {
        match self.origin.expansion.first() {
            Some(crate::ExpansionFrame::Call(call)) => vec![call.clone()],
            _ => vec![],
        }
    }

    pub(super) fn diagnostic(
        &self,
        flags: &Flags,
        sources: Option<&[&Sets]>,
    ) -> Option<Diagnostic> {
        if let Some(error) = self.flag_mismatch(flags) {
            return Some(error);
        }
        let severity = self.missing_severity?;
        let sources = sources?;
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
        } else if let Some(suggestion) =
            crate::suggestions::nearest(name, sources.iter().filter_map(|s| s.get(set)).flatten())
        {
            arguments.push(Argument::SuggestedId(suggestion.clone()));
        }
        Some(Diagnostic {
            location: origin.source.clone(),
            code: Code::UnknownReference,
            severity,
            arguments,
            scope_source: None,
            related: self.related(),
        })
    }
}
