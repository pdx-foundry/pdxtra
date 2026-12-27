//! A read has one result per expanded site and name. Keep only those
//! results across queries, leaving the transient execution state in solve.
use super::state::{Globals, Read, State};
use crate::{Diagnostic, ExpansionFrame, Origin, scope::ScopeType};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::{Path, PathBuf},
    sync::Arc,
};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(in crate::registry::fields) struct Report {
    globals: Arc<Globals>,
    // A template or a quoted insertion can run after the call has
    // already made a save. Retain the binding at the actual body use.
    uses: HashMap<Origin, BTreeMap<String, Read>>,
    arguments: HashMap<Origin, BTreeMap<String, BTreeMap<String, Read>>>,
    unresolved: HashSet<Origin>,
}

impl Report {
    fn lookup(&self, site: &Origin, name: &str, suggest: bool) -> Read {
        if let Some(read) = self.uses.get(site).and_then(|names| names.get(name)) {
            return read.clone();
        }
        State::open().read(&self.globals, name, suggest)
    }

    pub(in crate::registry::fields) fn argument(
        &self,
        site: &Origin,
        parameter: &str,
        name: &str,
    ) -> Option<Read> {
        self.arguments.get(site)?.get(parameter)?.get(name).cloned()
    }

    pub(in crate::registry::fields) fn unresolved(&self, site: &Origin) -> bool {
        self.unresolved.contains(site)
    }

    pub(in crate::registry::fields) fn read(&self, site: &Origin, name: &str) -> Read {
        self.lookup(site, name, true)
    }

    pub(in crate::registry::fields) fn scope(&self, site: &Origin, name: &str) -> ScopeType {
        self.lookup(site, name, false).scope()
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(in crate::registry::fields) struct Solution {
    pub(super) globals: Arc<Globals>,
    files: BTreeMap<PathBuf, Arc<Report>>,
    pub(in crate::registry::fields) warnings: Vec<Diagnostic>,
    pub(in crate::registry::fields) local_globals: BTreeMap<String, ScopeType>,
}

impl Solution {
    pub(super) fn new(globals: Globals) -> Self {
        Self {
            globals: Arc::new(globals),
            ..Default::default()
        }
    }

    pub(in crate::registry::fields) fn file(&self, path: &Path) -> Arc<Report> {
        self.files.get(path).cloned().unwrap_or_else(|| {
            Arc::new(Report {
                globals: self.globals.clone(),
                ..Default::default()
            })
        })
    }

    pub(super) fn mark_unresolved(&mut self, site: &Origin) {
        self.report(site).unresolved.insert(site.clone());
    }

    fn report(&mut self, site: &Origin) -> &mut Report {
        let path = match site.expansion.first() {
            Some(ExpansionFrame::Call(call)) => &call.path,
            _ => &site.source.path,
        };
        let file = self.files.entry(path.clone()).or_insert_with(|| {
            Arc::new(Report {
                globals: self.globals.clone(),
                ..Default::default()
            })
        });
        Arc::make_mut(file)
    }

    pub(super) fn bind(&mut self, site: &Origin, name: &str, read: &Read) {
        self.report(site)
            .uses
            .entry(site.clone())
            .or_default()
            .entry(name.into())
            .and_modify(|prior| prior.merge(read))
            .or_insert_with(|| read.clone());
    }

    pub(super) fn argument(&mut self, source: &(Origin, String), name: &str, read: &Read) {
        let (site, parameter) = source;
        self.report(site)
            .arguments
            .entry(site.clone())
            .or_default()
            .entry(parameter.clone())
            .or_default()
            .entry(name.to_owned())
            .and_modify(|prior| prior.merge(read))
            .or_insert_with(|| read.clone());
    }
}
