//! Group incompatible pairs by the save that can replace them. A script
//! invoked twice may need two call locations to distinguish the writes.
use super::{flow::Site, state::Save};
use crate::{Argument, Code, Diagnostic, Origin, Severity, scope::ScopeType};
use pdx_rules::ScopeTables;
use std::collections::BTreeSet;

#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Warnings(Vec<Conflict>);

#[derive(Debug, PartialEq, Eq)]
struct Conflict {
    site: Site,
    name: String,
    before: BTreeSet<String>,
    after: BTreeSet<String>,
    providers: BTreeSet<String>,
    earlier: Vec<Site>,
}

impl Warnings {
    pub fn observe(&mut self, tables: &ScopeTables, name: &str, prior: &Save, next: &Save) {
        let (ScopeType::Types(before), ScopeType::Types(after)) =
            (prior.scope.as_ref(), next.scope.as_ref())
        else {
            return;
        };
        if prior.input.is_some()
            && prior.input == next.input
            && prior.calls == next.calls
            && prior.scope == next.scope
        {
            // Two saves from the same input in a single invocation see the
            // same type, even when that input varies between callers.
            return;
        }
        // Repeated invocations can share the save *and* several inner
        // wrappers. Use the closest pair of distinct visible locations.
        fn sites(save: &Save) -> impl Iterator<Item = Site> + '_ {
            save.site
                .into_iter()
                .chain(save.calls.iter().rev().copied())
        }
        let Some((earlier, site)) = sites(prior).zip(sites(next)).find(|(a, b)| a != b) else {
            return;
        };
        let incompatible = |a: &str, b: &str| {
            !tables.accepts(a, b)
                && !tables.accepts(b, a)
                && !prior.conditions.excludes(a, &next.conditions, b)
        };
        let mut old = before
            .iter()
            .filter(|a| after.iter().any(|b| incompatible(a, b)))
            .peekable();
        if old.peek().is_none() {
            return;
        }
        let conflict = match self.0.iter_mut().find(|c| c.site == site && c.name == name) {
            Some(conflict) => conflict,
            None => {
                self.0.push(Conflict {
                    site,
                    name: name.into(),
                    before: BTreeSet::new(),
                    after: BTreeSet::new(),
                    providers: BTreeSet::new(),
                    earlier: Vec::new(),
                });
                self.0.last_mut().unwrap()
            }
        };
        conflict.before.extend(old.cloned());
        conflict.after.extend(
            after
                .iter()
                .filter(|b| before.iter().any(|a| incompatible(a, b)))
                .cloned(),
        );
        if !conflict.earlier.contains(&earlier) {
            conflict.earlier.push(earlier);
        }
        if let Some(provider) = &prior.provider {
            conflict.providers.insert(provider.clone());
        }
    }

    pub fn diagnostics<'a>(&self, origin: impl Fn(Site) -> &'a Origin) -> Vec<Diagnostic> {
        let join = |names: &BTreeSet<String>| {
            names
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>()
                .join(", ")
        };
        self.0
            .iter()
            .map(|c| {
                let mut arguments = vec![
                    Argument::Id(c.name.clone()),
                    Argument::ExpectedForm(join(&c.before)),
                    c.site.scope_argument(join(&c.after)),
                ];
                if !c.providers.is_empty() {
                    arguments.push(Argument::Library(join(&c.providers)));
                }
                let mut related: Vec<_> = c
                    .earlier
                    .iter()
                    .map(|&s| origin(s).source.clone())
                    .collect();
                related.sort_by(|a, b| {
                    (&a.path, a.range.start, a.range.end).cmp(&(
                        &b.path,
                        b.range.start,
                        b.range.end,
                    ))
                });
                related.dedup();
                let site = origin(c.site);
                let mut warning = Diagnostic {
                    code: Code::EventTargetOverwrite,
                    severity: Severity::Warning,
                    location: site.source.clone(),
                    arguments,
                    scope_source: None,
                    related,
                };
                crate::registry::inline::locate(&mut warning, site.clone());
                warning
            })
            .collect()
    }
}
