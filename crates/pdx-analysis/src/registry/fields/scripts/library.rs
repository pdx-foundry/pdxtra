//! Inference and checking share the same view of the libraries, including
//! names whose definitions disagree or lack a usable signature.
use crate::{
    ArgumentCheck, ParameterChecks, ParameterType, Project, ScriptParameter, ScriptSignature,
    scope::{ArgumentScope, ScopeBinding, ScopeSlot, ScopeType},
};
use salsa::Database;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, PartialEq, Eq)]
pub(in crate::registry::fields) struct Provided {
    pub signature: ScriptSignature,
    pub argument_checks: crate::ParameterChecks,
    pub name_templates: BTreeSet<crate::NameTemplate>,
    pub sources: BTreeSet<String>,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(in crate::registry::fields) struct Libraries {
    signatures: BTreeMap<String, BTreeMap<String, Option<Provided>>>,
    pub(super) conflicts: BTreeMap<super::Key, String>,
}

impl Libraries {
    pub fn get(&self, kind: &str, id: &str) -> Option<&Provided> {
        self.signatures.get(kind)?.get(id)?.as_ref()
    }

    pub fn entries(&self, kind: &str) -> impl Iterator<Item = (&str, &Provided)> {
        self.signatures
            .get(kind)
            .into_iter()
            .flatten()
            .filter_map(|(id, entry)| Some((id.as_str(), entry.as_ref()?)))
    }
}

fn dependency_conflicts(
    db: &dyn Database,
    project: Project,
    local: &super::super::Index,
) -> BTreeMap<super::Key, String> {
    let mut conflicts = BTreeMap::new();
    // An ambiguous provider can prevent checking a call without erasing
    // the disagreement between two other providers.
    if project.dependencies(db).len() > 1 {
        let mut definitions = BTreeMap::new();
        for (name, facts) in project.dependencies(db) {
            for (kind, signatures) in &facts.script_signatures {
                for (id, signature) in signatures {
                    if !local.get(kind).is_some_and(|ids| ids.contains_key(id)) {
                        definitions
                            .entry((kind, id))
                            .or_insert_with(Vec::new)
                            .push((name, signature));
                    }
                }
            }
        }
        for ((kind, id), providers) in definitions {
            if providers
                .iter()
                .any(|(_, signature)| *signature != providers[0].1)
            {
                let mut names: Vec<_> = providers
                    .into_iter()
                    .map(|(name, _)| name.as_str())
                    .collect();
                names.sort_unstable();
                conflicts.insert(
                    super::Key {
                        kind: kind.clone(),
                        id: id.clone(),
                    },
                    names.join(", "),
                );
            }
        }
    }
    conflicts
}

#[salsa::tracked(returns(ref))]
pub(in crate::registry::fields) fn libraries(db: &dyn Database, project: Project) -> Libraries {
    let mut exports = Libraries::default();
    if project.libraries(db).next().is_none() {
        return exports;
    }
    // A local declaration shadows every library with that ID, even when
    // duplicate declarations prevent us from exporting a local signature.
    let local = super::super::index(db, project, project.checks_references(db));
    exports.conflicts = dependency_conflicts(db, project, local);
    // An unavailable mod could weaken any imported requirement.
    if *project.missing_dependency(db) {
        return exports;
    }
    let vanilla = project.vanilla(db).iter().map(|f| ("vanilla", f));
    let dependencies = project
        .dependencies(db)
        .iter()
        .map(|(name, f)| (name.as_str(), f));
    for (name, facts) in vanilla.chain(dependencies) {
        // An ID without a signature is ambiguous. A different library
        // with the same ID cannot make its requirements certain.
        for (kind, ids) in &facts.ids {
            if !super::is_script(kind) {
                continue;
            }
            let signatures = facts.script_signatures.get(kind);
            let by_id = exports.signatures.entry(kind.clone()).or_default();
            for id in ids.keys() {
                if signatures.is_none_or(|s| !s.contains_key(id)) {
                    by_id.insert(id.clone(), None);
                }
            }
        }
        for (kind, signatures) in &facts.script_signatures {
            let by_id = exports.signatures.entry(kind.clone()).or_default();
            for (id, signature) in signatures {
                if local.get(kind).is_some_and(|ids| ids.contains_key(id)) {
                    continue;
                }
                let mut changes = facts
                    .script_argument_checks
                    .get(kind)
                    .and_then(|s| s.get(id))
                    .cloned()
                    .unwrap_or_default();
                insertion_checks(signature, &mut changes);
                let templates = facts
                    .script_name_templates
                    .get(kind)
                    .and_then(|s| s.get(id));
                by_id
                    .entry(id.clone())
                    .and_modify(|prior| {
                        if let Some(prior) = prior {
                            shared(&mut prior.signature, signature);
                            prior
                                .name_templates
                                .retain(|t| templates.is_some_and(|set| set.contains(t)));
                            for param in prior.signature.parameters.keys() {
                                match (prior.argument_checks.get_mut(param), changes.get(param)) {
                                    (Some(checks), Some(other)) => {
                                        checks.retain(|check| other.contains(check))
                                    }
                                    (None, None) => {}
                                    _ => {
                                        prior
                                            .argument_checks
                                            .insert(param.clone(), BTreeSet::new());
                                    }
                                }
                            }
                            prior.sources.insert(name.into());
                        }
                    })
                    .or_insert_with(|| {
                        Some(Provided {
                            signature: signature.clone(),
                            argument_checks: changes,
                            name_templates: templates.cloned().unwrap_or_default(),
                            sources: [name.to_string()].into(),
                        })
                    });
            }
        }
    }
    exports
}

// A signature alone can list several insertion scopes. Make one check
// per scope so direct and forwarded arguments use the same constraints.
fn insertion_checks(signature: &ScriptSignature, checks: &mut ParameterChecks) {
    for (name, parameter) in &signature.parameters {
        let Some((_, ty)) = parameter.ty.script() else {
            continue;
        };
        if checks.contains_key(name) {
            continue;
        }
        let check = |scope| ArgumentCheck {
            when: BTreeMap::new(),
            scope,
            steps: Vec::new(),
            ty: parameter.ty.clone(),
        };
        let fixed = |ty| {
            check(ArgumentScope {
                slots: [(ScopeSlot::This, ScopeBinding::Fixed(ty))].into(),
                ..Default::default()
            })
        };
        let uses = match ty {
            ScopeType::Types(types) => types
                .iter()
                .map(|ty| fixed(ScopeType::single(ty)))
                .collect(),
            ScopeType::Unknown => [fixed(ScopeType::Unknown)].into(),
            ScopeType::Any => [check(ArgumentScope::default())].into(),
        };
        checks.insert(name.clone(), uses);
    }
}

// Dependency order does not predict the game's load order. Only shared
// requirements can constrain a caller of a multiply defined library ID.
fn shared(signature: &mut ScriptSignature, other: &ScriptSignature) {
    for (&slot, ty) in &mut signature.scopes {
        if ty != other.scope(slot) {
            *ty = ScopeType::Unknown;
        }
    }
    for (&slot, ty) in &other.scopes {
        if *ty != ScopeType::Any {
            signature.scopes.entry(slot).or_insert(ScopeType::Unknown);
        }
    }
    // A name accepted by either library cannot be reported as unknown.
    // Only shared uses can establish its type or make it mandatory.
    for (name, parameter) in &mut signature.parameters {
        let Some(other) = other.parameters.get(name) else {
            parameter.ty = ParameterType::Unknown;
            parameter.required = crate::Required::Never;
            continue;
        };
        if parameter.ty != other.ty {
            parameter.ty = ParameterType::Unknown;
        }
        if parameter.required != other.required {
            parameter.required = crate::Required::Never;
        }
    }
    for name in other.parameters.keys() {
        signature
            .parameters
            .entry(name.clone())
            .or_insert(ScriptParameter {
                ty: ParameterType::Unknown,
                required: crate::Required::Never,
            });
    }
}
