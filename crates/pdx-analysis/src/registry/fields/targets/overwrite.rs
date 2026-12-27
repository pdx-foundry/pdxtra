//! Group incompatible pairs by the save that can replace them. A script
//! invoked twice may need two call locations to distinguish the writes.
use super::state::Save;
use crate::{Argument, Code, Diagnostic, Location, Origin, Severity, scope::ScopeType};
use pdx_rules::ScopeTables;
use std::collections::BTreeSet;

#[derive(Default)]
pub(super) struct Warnings(Vec<Conflict>);

struct Conflict {
    site: Origin,
    name: String,
    before: BTreeSet<String>,
    after: BTreeSet<String>,
    providers: BTreeSet<String>,
    earlier: Vec<Location>,
}

impl Warnings {
    pub fn observe(&mut self, tables: &ScopeTables, name: &str, prior: &Save, next: &Save) {
        let (ScopeType::Types(before), ScopeType::Types(after)) = (&prior.scope, &next.scope)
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
        fn sites(save: &Save) -> impl Iterator<Item = &Origin> {
            save.site
                .iter()
                .chain(save.calls.iter().rev().map(AsRef::as_ref))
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
        let conflict = match self
            .0
            .iter_mut()
            .find(|c| &c.site == site && c.name == name)
        {
            Some(conflict) => conflict,
            None => {
                self.0.push(Conflict {
                    site: site.clone(),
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
        if !conflict.earlier.contains(&earlier.source) {
            conflict.earlier.push(earlier.source.clone());
        }
        if let Some(provider) = &prior.provider {
            conflict.providers.insert(provider.clone());
        }
    }

    pub fn finish(self) -> Vec<Diagnostic> {
        let join = |names: BTreeSet<String>| names.into_iter().collect::<Vec<_>>().join(", ");
        self.0
            .into_iter()
            .map(|mut c| {
                let mut arguments = vec![
                    Argument::Id(c.name),
                    Argument::ExpectedForm(join(c.before)),
                    Argument::ScopeType(join(c.after)),
                ];
                if !c.providers.is_empty() {
                    arguments.push(Argument::Library(join(c.providers)));
                }
                c.earlier.sort_by(|a, b| {
                    (&a.path, a.range.start, a.range.end).cmp(&(
                        &b.path,
                        b.range.start,
                        b.range.end,
                    ))
                });
                let mut warning = Diagnostic {
                    code: Code::EventTargetOverwrite,
                    severity: Severity::Warning,
                    location: c.site.source.clone(),
                    arguments,
                    scope_source: None,
                    related: c.earlier,
                };
                crate::registry::inline::locate(&mut warning, c.site);
                warning
            })
            .collect()
    }
}
