//! The absence of an entry in a closed input proves a missing save. The
//! same absence in an open input says nothing about the caller's targets.
use super::window::Window;
use crate::{
    Origin,
    scope::{ScopeBinding, ScopeType},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

// A branch can run again on a later iteration. Structural equality is
// needed for convergence, but only the same execution excludes a pair.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Arm {
    choice: Arc<(usize, usize)>,
    pub index: usize,
}

impl Arm {
    pub fn first(body: usize, step: usize) -> Self {
        Self {
            choice: Arc::new((body, step)),
            index: 0,
        }
    }
}

/// For each type remember only the branch choices required to produce it.
/// This keeps copies correlated without enumerating combinations of paths.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Conditions(BTreeMap<String, Vec<Arm>>);

impl Conditions {
    pub fn at_save(scope: &ScopeType, copy: Option<&Self>, active: &[Arm]) -> Self {
        if active.is_empty() {
            return copy.cloned().unwrap_or_default();
        }
        let mut result = Self::default();
        if let ScopeType::Types(types) = scope {
            for ty in types {
                let mut path = copy.and_then(|c| c.0.get(ty)).cloned().unwrap_or_default();
                // Retain at most one execution of a branch, even when
                // values are copied around a loop.
                path.retain(|old| !active.iter().any(|arm| arm.choice == old.choice));
                path.extend_from_slice(active);
                result.0.insert(ty.clone(), path);
            }
        }
        result
    }

    fn for_read(saves: &[Arc<Save>]) -> Option<Self> {
        if !saves.iter().any(|s| !s.conditions.0.is_empty()) {
            return None;
        }
        let mut result = Self::default();
        for save in saves {
            let ScopeType::Types(types) = &save.scope else {
                return None;
            };
            for ty in types {
                let choices = save.conditions.path(ty);
                result
                    .0
                    .entry(ty.clone())
                    .and_modify(|prior| {
                        prior.retain(|old| {
                            choices.iter().any(|arm| {
                                old.index == arm.index && Arc::ptr_eq(&old.choice, &arm.choice)
                            })
                        });
                    })
                    .or_insert_with(|| choices.to_vec());
            }
        }
        result.0.retain(|_, choices| !choices.is_empty());
        (!result.0.is_empty()).then_some(result)
    }

    fn path(&self, ty: &str) -> &[Arm] {
        self.0.get(ty).map_or(&[], Vec::as_slice)
    }

    pub fn excludes(&self, before: &str, next: &Self, after: &str) -> bool {
        self.path(before).iter().any(|a| {
            next.path(after)
                .iter()
                .any(|b| a.index != b.index && Arc::ptr_eq(&a.choice, &b.choice))
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Save {
    pub scope: ScopeType,
    pub site: Option<Origin>,
    pub calls: Vec<Arc<Origin>>,
    pub input: Option<(usize, ScopeBinding)>,
    pub provider: Option<String>,
    pub conditions: Conditions,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Binding {
    pub saves: Vec<Arc<Save>>,
    unknown: bool,
    definite: bool,
}

impl Binding {
    fn merge(&mut self, other: &Self) -> bool {
        let mut changed = other.unknown && !self.unknown;
        self.unknown |= other.unknown;
        changed |= self.definite && !other.definite;
        self.definite &= other.definite;
        for save in &other.saves {
            if !self.saves.contains(save) {
                self.saves.push(save.clone());
                changed = true;
            }
        }
        changed
    }

    fn scope(&self) -> ScopeType {
        let mut types = BTreeSet::new();
        if !self.unknown {
            for save in &self.saves {
                let ScopeType::Types(more) = &save.scope else {
                    return ScopeType::Unknown;
                };
                types.extend(more.iter().cloned());
            }
        }
        if types.is_empty() {
            ScopeType::Unknown
        } else {
            ScopeType::Types(types)
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct State {
    pub window: Window,
    pub preview: bool,
    open: bool,
    locals: Arc<BTreeMap<String, Binding>>,
    // Globals are visible project-wide. Retain ordered writes separately
    // only to establish an earlier location for an overwrite.
    ordered_globals: Arc<BTreeMap<String, Binding>>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Globals {
    pub types: BTreeMap<String, ScopeType>,
    pub untyped: BTreeSet<String>,
    pub vanilla: BTreeSet<String>,
}

impl Globals {
    pub fn add(&mut self, name: &str, scope: &ScopeType, vanilla: bool) {
        if !vanilla {
            self.vanilla.remove(name);
        } else if !self.types.contains_key(name) {
            self.vanilla.insert(name.into());
        }
        if let Some(known) = self.types.get_mut(name) {
            include(known, scope);
        } else {
            self.types.insert(name.into(), scope.clone());
        }
    }
}

pub(super) fn include(known: &mut ScopeType, scope: &ScopeType) -> bool {
    match (known, scope) {
        (ScopeType::Types(types), ScopeType::Types(more)) => {
            let before = types.len();
            types.extend(more.iter().cloned());
            types.len() != before
        }
        (ty @ ScopeType::Types(_), _) => {
            *ty = ScopeType::Unknown;
            true
        }
        _ => false,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::registry::fields) enum Read {
    Known {
        scope: ScopeType,
        closed: bool,
        vanilla: bool,
    },
    Uncertain,
    Missing(Option<String>),
}

impl Read {
    pub(super) fn merge(&mut self, other: &Self) {
        match (&mut *self, other) {
            (Self::Uncertain, _) | (_, Self::Missing(_)) => {}
            (
                Self::Known {
                    scope: ScopeType::Types(types),
                    closed,
                    vanilla,
                },
                Self::Known {
                    scope: ScopeType::Types(more),
                    closed: also,
                    vanilla: other_vanilla,
                },
            ) => {
                types.extend(more.iter().cloned());
                *closed &= also;
                *vanilla &= other_vanilla;
            }
            _ => *self = other.clone(),
        }
    }

    pub(in crate::registry::fields) fn missing(&self) -> bool {
        matches!(self, Self::Missing(_))
    }

    pub(in crate::registry::fields) fn can_mutate(&self) -> bool {
        matches!(self, Self::Known { closed: true, .. })
    }

    pub(in crate::registry::fields) fn suggestion(&self) -> Option<&str> {
        if let Self::Missing(name) = self {
            name.as_deref()
        } else {
            None
        }
    }

    pub(in crate::registry::fields) fn scope(self) -> ScopeType {
        match self {
            Self::Known { scope, .. } => scope,
            _ => ScopeType::Unknown,
        }
    }
}

impl State {
    pub fn open() -> Self {
        Self {
            open: true,
            ..Default::default()
        }
    }

    pub fn has_local(&self, name: &str) -> bool {
        self.locals.contains_key(name)
    }

    pub fn present(&self, name: &str) -> bool {
        self.window.present(name)
            || self
                .locals
                .get(name)
                .is_some_and(|b| b.definite && !b.unknown)
    }

    pub fn conditions(&self, name: &str) -> Option<Conditions> {
        let binding = self.locals.get(name)?;
        if binding.unknown {
            return None;
        }
        Conditions::for_read(&binding.saves)
    }

    pub fn clear_global(&mut self, name: Option<&str>, globals: &Globals) {
        match name {
            None => self.window.clear_all(globals.types.keys().cloned()),
            Some(name) => self.window.clear(name),
        }
        match name {
            Some(name) if self.ordered_globals.contains_key(name) => {
                Arc::make_mut(&mut self.ordered_globals).remove(name);
            }
            Some(_) => {}
            None => self.ordered_globals = Default::default(),
        }
    }

    pub fn forget(&mut self, name: &str) {
        self.window.forget_writes(name);
        for values in [&mut self.locals, &mut self.ordered_globals] {
            if values.contains_key(name) {
                Arc::make_mut(values).remove(name);
            }
        }
    }

    pub fn uncertain(&mut self, name: &str) {
        Arc::make_mut(&mut self.locals)
            .entry(name.into())
            .or_default()
            .unknown = true;
    }

    pub fn obscure(&mut self) {
        self.open = true;
        self.window.invalidate();
        for values in [&mut self.locals, &mut self.ordered_globals] {
            for binding in Arc::make_mut(values).values_mut() {
                binding.unknown = true;
            }
        }
    }

    pub fn replace(&mut self, name: String, global: bool, save: Arc<Save>) -> Option<Binding> {
        let store = if global {
            &mut self.ordered_globals
        } else {
            &mut self.locals
        };
        Arc::make_mut(store).insert(
            name,
            Binding {
                saves: vec![save],
                unknown: false,
                definite: true,
            },
        )
    }

    pub fn merge(&mut self, other: &Self) -> bool {
        let mut changed = self.window.merge(&other.window);
        changed |= other.open && !self.open;
        for (left, right) in [
            (&mut self.locals, &other.locals),
            (&mut self.ordered_globals, &other.ordered_globals),
        ] {
            if Arc::ptr_eq(left, right) || left == right {
                continue;
            }
            let entries = Arc::make_mut(left);
            for (name, binding) in entries.iter_mut() {
                if !right.contains_key(name) {
                    changed |= binding.definite || (other.open && !binding.unknown);
                    binding.definite = false;
                    binding.unknown |= other.open;
                }
            }
            for (name, saved) in right.iter() {
                if let Some(prior) = entries.get_mut(name) {
                    changed |= prior.merge(saved);
                } else {
                    let mut binding = saved.clone();
                    binding.unknown |= self.open;
                    binding.definite = false;
                    entries.insert(name.clone(), binding);
                    changed = true;
                }
            }
        }
        self.open |= other.open;
        changed
    }

    // A fire transmits local bindings, never the caller's reset proof.
    pub fn for_event(&self) -> Self {
        Self {
            window: Window::default(),
            ..self.clone()
        }
    }

    pub fn read(&self, globals: &Globals, name: &str, suggest: bool) -> Read {
        let (global, global_vanilla) = if let Some((scope, vanilla)) = self.window.read(name) {
            (Some(scope), vanilla)
        } else {
            (globals.types.get(name), globals.vanilla.contains(name))
        };
        let scope = if let Some(binding) = self.locals.get(name) {
            let ty = binding.scope();
            if global.is_some_and(|g| *g != ty) {
                return Read::Uncertain;
            }
            ty
        } else if let Some(ty) = global {
            ty.clone()
        } else if self.open || globals.untyped.contains(name) {
            return Read::Uncertain;
        } else {
            let suggestion = suggest
                .then(|| {
                    self.locals
                        .keys()
                        .chain(globals.types.keys())
                        .chain(&globals.untyped)
                        .filter(|id| id.len().abs_diff(name.len()) <= 2)
                        .map(|id| (strsim::levenshtein(name, id), id))
                        .filter(|(distance, _)| *distance <= 2)
                        .min()
                        .map(|(_, id)| id.clone())
                })
                .flatten();
            return Read::Missing(suggestion);
        };
        if matches!(&scope, ScopeType::Types(set) if !set.is_empty()) {
            Read::Known {
                scope,
                closed: !self.open,
                vanilla: (global.is_none() || global_vanilla)
                    && self.locals.get(name).is_none_or(|b| {
                        b.saves
                            .iter()
                            .all(|s| s.provider.as_deref() == Some("vanilla"))
                    }),
            }
        } else {
            Read::Uncertain
        }
    }
}
