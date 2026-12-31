//! A read has one result per expanded site and name. Keep only those
//! results across queries, leaving the transient execution state in solve.
use super::{
    flow::{Origins, Site},
    overwrite::Warnings,
    state::{Globals, Read, State, include},
};
use crate::{
    Diagnostic, File, Origin,
    scope::{ScopeSlot, ScopeType, Slot, SlotOrigin},
};
use indexmap::IndexMap;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::Arc,
};

// Keep inputs from different substitutions of the same hook parameter apart.
type FireScopes = BTreeMap<String, BTreeMap<ScopeSlot, Slot>>;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Bindings {
    // A template or a quoted insertion can run after the call has
    // already made a save. Retain the binding at the actual body use.
    uses: HashMap<usize, BTreeMap<String, Read>>,
    arguments: HashMap<usize, BTreeMap<String, BTreeMap<String, Read>>>,
    unresolved: HashSet<usize>,
    script_fires: HashMap<usize, FireScopes>,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(in crate::registry::fields) struct Report {
    globals: Arc<Globals>,
    origins: Arc<Origins>,
    bindings: Arc<Bindings>,
}

impl Report {
    pub(in crate::registry::fields) fn script_fires(&self, site: &Origin) -> Option<&FireScopes> {
        let site = self.origins.0.get_index_of(site)?;
        self.bindings.script_fires.get(&site)
    }

    pub(in crate::registry::fields) fn declared(&self, name: &str) -> bool {
        self.globals.declared.contains_key(name)
    }

    fn lookup(&self, site: &Origin, name: &str, suggest: bool) -> Read {
        if let Some(index) = self.origins.0.get_index_of(site)
            && let Some(read) = self
                .bindings
                .uses
                .get(&index)
                .and_then(|names| names.get(name))
        {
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
        let index = self.origins.0.get_index_of(site)?;
        self.bindings
            .arguments
            .get(&index)?
            .get(parameter)?
            .get(name)
            .cloned()
    }

    pub(in crate::registry::fields) fn unresolved(&self, site: &Origin) -> bool {
        self.origins
            .0
            .get_index_of(site)
            .is_some_and(|i| self.bindings.unresolved.contains(&i))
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
    pub(in crate::registry::fields) reachable: BTreeMap<String, ScopeType>,
    files: HashMap<File, Arc<Bindings>>,
    // A scripted save site can write different names on separate calls.
    // Share the reaching saves across reads of the same resolved name.
    readers: HashMap<(String, Vec<Site>), HashSet<Site>>,
    pub(super) clears: HashSet<(Site, String)>,
    pub(super) local_writes: HashSet<(Site, String)>,
    pub(super) global_writes: HashMap<String, HashSet<Site>>,
    pub(super) reads: HashSet<(Site, String, bool)>,
    pub(super) warnings: Warnings,
    mismatches: IndexMap<(Site, String), std::collections::BTreeSet<String>>,
    pub(in crate::registry::fields) local_globals: IndexMap<String, ScopeType>,
}

struct TargetSelection<'a> {
    names: HashSet<&'a String>,
    saves: HashSet<(&'a String, Site)>,
}

impl Solution {
    pub(super) fn new(mut globals: Globals) -> Self {
        // Keep resets of all global targets in a consistent order.
        globals.types.sort_unstable_keys();
        Self {
            globals: Arc::new(globals),
            ..Default::default()
        }
    }

    pub(in crate::registry::fields) fn file(&self, file: File, origins: Arc<Origins>) -> Report {
        Report {
            globals: self.globals.clone(),
            origins,
            bindings: self.files.get(&file).cloned().unwrap_or_default(),
        }
    }

    pub(super) fn record_saves(
        &mut self,
        name: &str,
        read: Site,
        saves: impl Iterator<Item = Site>,
    ) {
        let saves: Vec<_> = saves.collect();
        if !saves.is_empty() {
            self.readers
                .entry((name.to_owned(), saves))
                .or_default()
                .insert(read);
        }
    }

    pub(in crate::registry::fields) fn read_locations<'a>(
        &self,
        origins: impl Fn(File) -> &'a Origins,
    ) -> impl Iterator<Item = &'a crate::Location> {
        self.reads
            .iter()
            .map(move |(site, _, _)| &origins(site.file).0[site.token].source)
    }

    pub(in crate::registry::fields) fn destinations<'a>(
        &self,
        origins: impl Fn(File) -> &'a Origins,
        mut matches: impl FnMut(&crate::Location) -> bool,
        mut visit: impl FnMut(&crate::Location),
    ) {
        let source = |site: Site| &origins(site.file).0[site.token].source;
        for ((_, writes), reads) in &self.readers {
            if reads.iter().any(|&read| matches(source(read))) {
                for &write in writes {
                    visit(source(write));
                }
            }
        }
        for (read, name, include_globals) in &self.reads {
            if !matches(source(*read)) {
                continue;
            }
            if let Some(decl) = self.globals.declared.get(name) {
                visit(&decl.location);
            }
            if *include_globals && let Some(writes) = self.global_writes.get(name) {
                for &write in writes {
                    visit(source(write));
                }
            }
        }
    }

    // Declarations and global saves bind by name. Otherwise, two local saves
    // of the same name in independent event chains are distinct.
    fn selected_targets<'a>(
        &'a self,
        matches: impl Fn(Site) -> bool,
        mut names: HashSet<&'a String>,
    ) -> TargetSelection<'a> {
        let mut saves = HashSet::new();
        for (write, name) in &self.local_writes {
            if matches(*write) {
                saves.insert((name, *write));
                if self.globals.declared.contains_key(name) {
                    names.insert(name);
                }
            }
        }
        for (site, name) in &self.clears {
            if matches(*site) {
                names.insert(name);
            }
        }
        for (read, name, global) in &self.reads {
            if matches(*read)
                && (self.globals.declared.contains_key(name)
                    || (*global && self.globals.types.contains_key(name)))
            {
                names.insert(name);
            }
        }
        for ((name, writes), reads) in &self.readers {
            if reads.iter().copied().any(&matches) {
                saves.extend(writes.iter().map(|&site| (name, site)));
            }
        }
        for (name, writes) in &self.global_writes {
            if writes
                .iter()
                .any(|site| saves.contains(&(name, *site)) || matches(*site))
            {
                names.insert(name);
            }
        }
        TargetSelection { names, saves }
    }

    pub(in crate::registry::fields) fn references<'a>(
        &self,
        origins: impl Fn(File) -> &'a Origins,
        matches: impl Fn(&crate::Location) -> bool,
        include_declaration: bool,
        mut visit: impl FnMut(&crate::Location),
    ) {
        let source = |site: Site| &origins(site.file).0[site.token].source;
        let declared = self
            .globals
            .declared
            .iter()
            .filter(|(_, decl)| matches(&decl.location))
            .map(|(name, _)| name)
            .collect();
        let TargetSelection { names, mut saves } =
            self.selected_targets(|site| matches(source(site)), declared);
        if names.is_empty() && saves.is_empty() {
            return;
        }
        for &name in &names {
            if include_declaration && let Some(decl) = self.globals.declared.get(name) {
                visit(&decl.location);
            }
            if let Some(writes) = self.global_writes.get(name) {
                saves.extend(writes.iter().map(|&site| (name, site)));
            }
        }
        for (site, name) in &self.local_writes {
            if names.contains(name) && self.globals.declared.contains_key(name) {
                saves.insert((name, *site));
            }
        }
        for (read, name, global) in &self.reads {
            if names.contains(name) && (*global || self.globals.declared.contains_key(name)) {
                visit(source(*read));
            }
        }
        for (site, name) in &self.clears {
            if names.contains(name) {
                visit(source(*site));
            }
        }
        for &(_, write) in &saves {
            visit(source(write));
        }
        for ((name, writes), reads) in &self.readers {
            if writes.iter().any(|site| saves.contains(&(name, *site))) {
                for &read in reads {
                    visit(source(read));
                }
            }
        }
    }

    pub(in crate::registry::fields) fn diagnostics<'a>(
        &self,
        origins: impl Fn(File) -> &'a Origins,
    ) -> Vec<Diagnostic> {
        let origin = |site: Site| &origins(site.file).0[site.index];
        let mut diagnostics = self.warnings.diagnostics(origin);
        for ((site, name), found) in &self.mismatches {
            use crate::{Argument, Code, Severity};
            let target = &self.globals.declared[name];
            let mut error = Diagnostic {
                code: Code::EventTargetScopeMismatch,
                severity: Severity::Error,
                location: origin(*site).source.clone(),
                arguments: vec![
                    Argument::Id(name.clone()),
                    Argument::ExpectedForm(target.scope.clone()),
                    site.scope_argument(found.iter().cloned().collect::<Vec<_>>().join(", ")),
                ],
                scope_source: None,
                related: vec![target.location.clone()],
            };
            crate::registry::inline::locate(&mut error, origin(*site).clone());
            diagnostics.push(error);
        }
        diagnostics
    }

    pub(super) fn check_save(
        &mut self,
        tables: &pdx_rules::ScopeTables,
        site: Site,
        name: &str,
        scope: &ScopeType,
    ) {
        let target = &self.globals.declared[name];
        if let ScopeType::Types(types) = scope {
            for ty in types {
                if !tables.accepts(&target.scope, ty) {
                    self.mismatches
                        .entry((site, name.into()))
                        .or_default()
                        .insert(ty.clone());
                }
            }
        }
    }

    pub(super) fn bind_script_slots(
        &mut self,
        site: Site,
        name: &str,
        from: &[ScopeType],
        recipient: Option<&ScopeType>,
    ) {
        let slots = self
            .bindings(site.file)
            .script_fires
            .entry(site.index)
            .or_default()
            .entry(name.to_owned())
            .or_default();
        let incoming = from
            .iter()
            .enumerate()
            .map(|(i, ty)| (ScopeSlot::From(i + 1), ty));
        for (slot, ty) in incoming.chain(recipient.map(|ty| (ScopeSlot::This, ty))) {
            // Unknown inputs cannot disprove a mismatch from a known caller.
            if !matches!(ty, ScopeType::Types(_)) {
                continue;
            }
            slots
                .entry(slot)
                .and_modify(|slot| {
                    include(&mut slot.ty, ty);
                })
                .or_insert_with(|| Slot {
                    ty: ty.clone(),
                    origin: SlotOrigin::Inferred,
                    source: None,
                });
        }
    }

    pub(super) fn mark_unresolved(&mut self, site: Site) {
        self.bindings(site.file).unresolved.insert(site.index);
    }

    fn bindings(&mut self, file: File) -> &mut Bindings {
        Arc::make_mut(self.files.entry(file).or_default())
    }

    pub(super) fn bind(&mut self, site: Site, name: &str, read: &Read) {
        self.bindings(site.file)
            .uses
            .entry(site.index)
            .or_default()
            .entry(name.into())
            .and_modify(|prior| prior.merge(read))
            .or_insert_with(|| read.clone());
    }

    pub(super) fn argument(&mut self, source: &(Site, String), name: &str, read: &Read) {
        let (site, parameter) = source;
        self.bindings(site.file)
            .arguments
            .entry(site.index)
            .or_default()
            .entry(parameter.clone())
            .or_default()
            .entry(name.to_owned())
            .and_modify(|prior| prior.merge(read))
            .or_insert_with(|| read.clone());
    }
}
