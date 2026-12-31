use super::{
    Checker, asset_checks, events, index, level, names, references::matches_subtype, scripts,
};
use crate::{
    Diagnostic, File, Project, ResolvedReference, Severity,
    registry::{Item, file_definitions, rule_tables, variables},
};
use pdx_rules::{Expression, RuleValue};
use salsa::Database;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    thread,
};

/// Check a large, cold project using the available cores. The ordinary
/// diagnostics query still assembles and orders the complete result.
pub fn parallel_diagnostics(db: &crate::Database, project: Project) -> &[Diagnostic] {
    let files = project.files(db);
    let workers = thread::available_parallelism()
        .map_or(1, usize::from)
        .min(8);
    if workers < 2 || files.len() < 32 || !project.checks_references(db) {
        return crate::diagnostics(db, project);
    }

    // Finish the inputs of each project-wide query before its consumers.
    // Database clones share memoized queries for this read-only revision.
    enum Pass {
        Definitions,
        Fields,
        Calls,
    }
    for pass in [Pass::Definitions, Pass::Fields, Pass::Calls] {
        let next = AtomicUsize::new(0);
        let visit = |db: &dyn Database| {
            while let Some(&file) = files.get(next.fetch_add(1, Ordering::Relaxed)) {
                match pass {
                    Pass::Definitions => {
                        file_definitions(db, project, file);
                        if pdx_localization::is_localization(file.path(db)) {
                            crate::engine::localization_diagnostics(db, file);
                        }
                    }
                    Pass::Fields => {
                        file_fields(db, project, file, true);
                    }
                    Pass::Calls => {
                        verified_calls(db, project, file, true);
                    }
                }
            }
        };
        thread::scope(|scope| {
            for _ in 1..workers {
                let db = db.clone();
                if thread::Builder::new()
                    .spawn_scoped(scope, move || visit(&db))
                    .is_err()
                {
                    break;
                }
            }
            if matches!(pass, Pass::Definitions) {
                crate::localization::report(db, project);
            }
            visit(db);
        });
    }
    crate::diagnostics(db, project)
}

pub(super) type Enums = BTreeMap<String, BTreeMap<String, String>>;

#[salsa::tracked(returns(ref))]
pub(super) fn enum_index(db: &dyn Database, project: Project, complete: bool) -> Enums {
    let mut enums = Enums::new();
    if !complete {
        return enums;
    }
    let rules = project.rules(db);
    let local = crate::registry::enum_members(db, project);
    for members in std::iter::once(local).chain(project.libraries(db).map(|f| &f.enum_members)) {
        for (name, names) in members {
            if !names.is_empty() && rules.complex_enums.contains_key(name) {
                enums
                    .entry(name.clone())
                    .or_default()
                    .extend(names.iter().map(|s| (s.to_ascii_lowercase(), s.clone())));
            }
        }
    }
    enums
}

#[derive(Debug, PartialEq, Eq)]
struct Group<T> {
    kind: String,
    id: String,
    entries: Vec<T>,
}

fn push_group<T>(out: &mut Vec<Group<T>>, kind: &str, id: &str, entries: Vec<T>) {
    if !entries.is_empty() {
        out.push(Group {
            kind: kind.into(),
            id: id.into(),
            entries,
        });
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
struct FileFields {
    ambiguous: BTreeSet<(String, String)>,
    inline: crate::localization::InlineEntries,
    flow: super::targets::FileFlow,
    saves: crate::SavedTargets,
    calls: Arc<[events::Call]>,
    script_calls: Vec<scripts::Call>,
    scripts: Vec<Arc<scripts::Body>>,
    diagnostics: Vec<Group<Diagnostic>>,
    names: Vec<Group<names::Occurrence>>,
    asset_uses: Vec<ResolvedReference>,
    event_edits: Vec<(crate::Location, String)>,
    variables: variables::Report,
    missing: BTreeMap<String, [usize; 3]>,
}

#[salsa::tracked(returns(ref))]
fn file_fields(db: &dyn Database, project: Project, file: File, complete: bool) -> FileFields {
    check_bodies(
        db,
        project,
        file,
        FieldPass::Check(complete),
        None,
        None,
        None,
    )
}

#[derive(Clone, Copy)]
pub(super) enum FieldPass {
    // Signatures identify block arguments before their translations exist.
    Signatures,
    Inline,
    Check(bool),
    Navigation,
}

impl FieldPass {
    pub(super) fn complete(self, db: &dyn Database, project: Project) -> bool {
        match self {
            Self::Check(complete) => complete,
            Self::Navigation => true,
            _ => project.checks_references(db),
        }
    }
}

// Use definition references and refined subtypes to select the same forms
// as validation. Localization itself must wait until all keys are collected.
#[salsa::tracked(returns(ref))]
pub(crate) fn inline_entries(
    db: &dyn Database,
    project: Project,
    file: File,
) -> crate::localization::InlineEntries {
    if !file.text(db).contains(['"', ':']) {
        return Default::default();
    }
    check_bodies(db, project, file, FieldPass::Inline, None, None, None).inline
}

#[salsa::tracked(returns(ref))]
fn argument_signatures(db: &dyn Database, project: Project) -> scripts::Report {
    infer_scripts(db, project, true)
}

// Keep an unrelated field diagnostic from invalidating the script call graph.
#[salsa::tracked(returns(ref))]
fn script_bodies(
    db: &dyn Database,
    project: Project,
    file: File,
    before_localization: bool,
) -> Vec<Arc<scripts::Body>> {
    let definitions = &file_definitions(db, project, file).definitions;
    if !definitions
        .index
        .keys()
        .any(|kind| scripts::is_script(kind))
    {
        return Vec::new();
    }
    if before_localization {
        return check_bodies(db, project, file, FieldPass::Signatures, None, None, None).scripts;
    }
    file_fields(db, project, file, project.checks_references(db))
        .scripts
        .clone()
}

fn file_scripts(db: &dyn Database, project: Project, file: File) -> &[Arc<scripts::Body>] {
    script_bodies(db, project, file, false)
}

#[salsa::tracked(returns(ref))]
pub(super) fn script_inference(db: &dyn Database, project: Project) -> scripts::Report {
    infer_scripts(db, project, false)
}

fn infer_scripts(
    db: &dyn Database,
    project: Project,
    before_localization: bool,
) -> scripts::Report {
    let bodies = project
        .files(db)
        .iter()
        .flat_map(|&file| script_bodies(db, project, file, before_localization))
        .map(Arc::as_ref)
        .collect();
    scripts::infer(
        &project.rules(db).scopes,
        bodies,
        scripts::libraries(db, project),
        crate::registry::event_names::names(db, project),
    )
}

/// Inferred signatures for unambiguous local scripted trigger and effect IDs.
// A change to the location of supporting evidence alone must not invalidate
// the field pass in every file that reads an event target.
#[salsa::tracked(returns(ref))]
pub fn script_signatures(db: &dyn Database, project: Project) -> crate::ScriptSignatures {
    script_inference(db, project).signatures.clone()
}

pub(crate) fn script_argument_checks(
    db: &dyn Database,
    project: Project,
) -> crate::ScriptArgumentChecks {
    script_inference(db, project).export_checks()
}

pub(crate) fn script_name_templates(
    db: &dyn Database,
    project: Project,
) -> crate::ScriptNameTemplates {
    let report = script_inference(db, project);
    let event_names = crate::registry::event_names::names(db, project);
    let mut exported = crate::ScriptNameTemplates::new();
    for &file in project.files(db) {
        for body in file_scripts(db, project, file) {
            body.export_names(report, event_names, &mut exported);
        }
    }
    exported
}

/// Visible signatures and argument checks of one script kind. Local declarations
/// shadow library IDs, even if duplicate definitions prevent resolution.
pub fn callable_scripts<'db>(
    db: &'db dyn Database,
    project: Project,
    kind: &str,
) -> BTreeMap<&'db str, crate::CallableScript<'db>> {
    let local = script_inference(db, project);
    let libraries = scripts::libraries(db, project);
    let imported = libraries.entries(kind).map(|(id, _)| id);
    let ids = local
        .signatures
        .get(kind)
        .into_iter()
        .flat_map(|s| s.keys().map(String::as_str));
    imported
        .chain(ids)
        .filter_map(|id| Some((id, local.callable(kind, id, libraries)?)))
        .collect()
}

/// Inference coverage by script kind, including duplicate declarations.
pub fn script_inference_coverage(
    db: &dyn Database,
    project: Project,
) -> &BTreeMap<String, crate::ScriptInferenceCoverage> {
    &script_inference(db, project).coverage
}

// Checking calls during inference would make the signature of a body depend
// on the diagnostics of its callers. Use the final event and target scopes.
#[salsa::tracked(returns(ref))]
fn verified_calls(
    db: &dyn Database,
    project: Project,
    file: File,
    complete: bool,
) -> scripts::Verification {
    check_calls(db, project, file, complete, None)
}

pub(crate) fn event_replacements(
    db: &dyn Database,
    project: Project,
) -> std::collections::HashMap<crate::Location, String> {
    let complete = project.checks_references(db);
    let mut edits = std::collections::HashMap::new();
    for &file in project.files(db) {
        if crate::engine::is_augmented(file.path(db)) {
            let fields = checked_fields(db, project, file, complete);
            let calls = verified_calls(db, project, file, complete);
            let references = fields.event_edits.iter().chain(&calls.event_edits);
            crate::registry::event_names::replacements(db, file, references, &mut edits);
        }
    }
    edits
}

pub(crate) fn script_blocks(
    db: &dyn Database,
    project: Project,
) -> std::collections::HashSet<crate::Location> {
    project
        .files(db)
        .iter()
        .copied()
        .filter(|file| crate::engine::is_augmented(file.path(db)))
        .flat_map(|file| {
            &verified_calls(db, project, file, project.checks_references(db)).script_blocks
        })
        .cloned()
        .collect()
}

fn check_calls(
    db: &dyn Database,
    project: Project,
    file: File,
    complete: bool,
    sites: Option<scripts::NameSites>,
) -> scripts::Verification {
    let calls = &checked_fields(db, project, file, complete).script_calls;
    let mut defaults = file_scripts(db, project, file)
        .iter()
        .map(AsRef::as_ref)
        .filter(|body| body.has_defaults())
        .peekable();
    if calls.is_empty() && defaults.peek().is_none() {
        return scripts::Verification::default();
    }
    let inputs = scripts::CallInputs::new(
        db,
        project,
        file,
        FieldPass::Check(complete),
        script_inference(db, project),
        enum_index(db, project, complete),
        file_targets(db, project, file),
    );
    inputs.verify(calls, defaults, sites)
}

/// Count local definitions reached from known current scopes and calls with
/// at least one scope mismatch. Repeated calls count once per definition.
pub fn script_verification_coverage(
    db: &dyn Database,
    project: Project,
) -> BTreeMap<String, crate::ScriptVerificationCoverage> {
    let mut coverage = BTreeMap::new();
    for (kind, counts) in script_inference_coverage(db, project) {
        coverage.insert(
            kind.clone(),
            crate::ScriptVerificationCoverage {
                definitions: counts.narrowed + counts.unrestricted + counts.unknown,
                ..Default::default()
            },
        );
    }
    let mut reached: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for &file in project.files(db) {
        let checks = verified_calls(db, project, file, project.checks_references(db));
        for (kind, ids) in &checks.called {
            reached
                .entry(kind)
                .or_default()
                .extend(ids.iter().map(String::as_str));
        }
        for (kind, count) in &checks.contradictions {
            coverage.entry(kind.clone()).or_default().contradictions += count;
        }
    }
    for (kind, ids) in reached {
        coverage.get_mut(kind).unwrap().called = ids.len();
    }
    coverage
}

#[salsa::tracked(returns(ref))]
fn event_calls(
    db: &dyn Database,
    project: Project,
    file: File,
    complete: bool,
) -> Arc<[events::Call]> {
    file_fields(db, project, file, complete).calls.clone()
}

#[salsa::tracked(returns(ref))]
fn event_scopes(db: &dyn Database, project: Project, complete: bool) -> events::Chains {
    events::infer(
        &project.rules(db).scopes,
        project
            .files(db)
            .iter()
            .flat_map(|&file| event_calls(db, project, file, complete).iter()),
    )
}

/// Count distinct local event IDs whose first FROM is known at every visible call.
pub fn known_event_from_count(db: &dyn Database, project: Project) -> usize {
    let complete = project.checks_references(db);
    let Some(ids) = index(db, project, complete).get("event") else {
        return 0;
    };
    let scopes = event_scopes(db, project, complete);
    ids.keys()
        .filter(|id| {
            scopes
                .get(*id)
                .is_some_and(|slots| matches!(slots[0].ty, crate::scope::ScopeType::Types(_)))
        })
        .count()
}

// Keep the dependency on the whole graph out of the second field pass.
// A changed caller only invalidates files whose incoming slots changed.
#[salsa::tracked(returns(ref))]
fn file_event_scopes(
    db: &dyn Database,
    project: Project,
    file: File,
    complete: bool,
) -> events::Chains {
    let definitions = &file_definitions(db, project, file).definitions;
    let Some(ids) = definitions.index.get("event") else {
        return events::Chains::new();
    };
    let scopes = event_scopes(db, project, complete);
    ids.keys()
        .filter_map(|id| Some((id.clone(), scopes.get(id)?.clone())))
        .collect()
}

#[salsa::tracked(returns(ref))]
pub(crate) fn saved_targets(db: &dyn Database, project: Project) -> crate::SavedTargets {
    let mut saves = crate::SavedTargets::new();
    let local = script_inference(db, project);
    let libraries = scripts::libraries(db, project);
    for &file in project.files(db) {
        let first = file_fields(db, project, file, true);
        if first.saves.is_empty() && first.script_calls.is_empty() {
            continue;
        }
        // Resolve incoming event slots before target types, without depending on target reads.
        let events = file_event_scopes(db, project, file, true);
        let resolved;
        let fields = if events.is_empty() {
            first
        } else {
            resolved = check_bodies(
                db,
                project,
                file,
                FieldPass::Check(true),
                None,
                None,
                Some((events, None)),
            );
            &resolved
        };
        for (name, entries) in &fields.saves {
            saves
                .entry(name.clone())
                .or_default()
                .extend_from_slice(entries);
        }
        for call in &fields.script_calls {
            call.save_targets(local, libraries, project.rules(db), &mut saves);
        }
        if fields
            .script_calls
            .iter()
            .any(scripts::Call::has_script_argument)
        {
            // As for ordinary fields, collect saves before resolving reads.
            scripts::CallInputs::new(
                db,
                project,
                file,
                FieldPass::Check(true),
                local,
                enum_index(db, project, true),
                &Default::default(),
            )
            .save_argument_targets(&fields.script_calls, &mut saves);
        }
    }
    saves
}

#[salsa::tracked(returns(ref))]
fn file_flow(db: &dyn Database, project: Project, file: File) -> super::targets::FileFlow {
    let fields = file_fields(db, project, file, true);
    with_arguments(db, project, file, fields.flow.clone(), &fields.script_calls)
}

fn with_arguments(
    db: &dyn Database,
    project: Project,
    file: File,
    mut flow: super::targets::FileFlow,
    calls: &[scripts::Call],
) -> super::targets::FileFlow {
    if calls.iter().any(scripts::Call::has_script_argument) {
        scripts::CallInputs::new(
            db,
            project,
            file,
            FieldPass::Check(true),
            script_inference(db, project),
            enum_index(db, project, true),
            &Default::default(),
        )
        .attach_argument_flows(calls, &mut flow);
    }
    flow
}

// The solver depends on operations and site identity, not byte positions.
#[salsa::tracked(returns(ref))]
fn flow_bodies(db: &dyn Database, project: Project, file: File) -> Vec<Arc<super::targets::Body>> {
    file_flow(db, project, file).bodies.clone()
}

fn bodies(
    db: &dyn Database,
    project: Project,
) -> impl Iterator<Item = &Arc<super::targets::Body>> + Clone {
    project
        .files(db)
        .iter()
        .flat_map(move |&file| flow_bodies(db, project, file))
}

pub(crate) fn exported_targets(db: &dyn Database, project: Project) -> crate::SavedTargets {
    let mut saves = saved_targets(db, project).clone();
    for (name, scope) in &target_solution(db, project).local_globals {
        let entries = saves.entry(name.clone()).or_default();
        let mut present = false;
        for save in entries.iter_mut().filter(|save| save.global) {
            present = true;
            if save.scope == crate::scope::ScopeType::Unknown {
                save.scope = scope.clone();
            }
        }
        if !present {
            entries.push(crate::SavedTarget {
                global: true,
                scope: scope.clone(),
            });
        }
    }
    saves
}

pub(crate) fn target_flow(db: &dyn Database, project: Project) -> super::TargetFlowFacts {
    super::TargetFlowFacts::export(bodies(db, project), script_signatures(db, project))
}

#[salsa::tracked(returns(ref))]
fn target_solution(db: &dyn Database, project: Project) -> super::targets::Solution {
    super::targets::solve(
        db,
        project,
        bodies(db, project),
        predefined_values(db, project).get("event_target"),
    )
}

// A changed target in an unrelated chain should not recheck this file.
#[salsa::tracked(returns(ref))]
fn file_targets(db: &dyn Database, project: Project, file: File) -> super::targets::Types {
    let flow = file_flow(db, project, file);
    target_solution(db, project).file(file, flow.origins.clone())
}

/// Classify each checked target read once, even when a loop or a second
/// caller brings the same source site a different saved scope. Missing
/// names count as uncertain when reference checks are disabled.
pub fn event_target_coverage(db: &dyn Database, project: Project) -> super::EventTargetCoverage {
    target_counts(db, project).0
}

/// Count only reads whose reaching saves all come from vanilla.
pub fn vanilla_target_uses(db: &dyn Database, project: Project) -> usize {
    target_counts(db, project).1
}

#[salsa::tracked]
fn target_counts(db: &dyn Database, project: Project) -> (super::EventTargetCoverage, usize) {
    let mut vanilla = 0;
    let mut result = super::EventTargetCoverage::default();
    let complete = project.checks_references(db);
    for &file in project.files(db) {
        let fields = checked_fields(db, project, file, complete);
        let calls = verified_calls(db, project, file, complete);
        let mut seen = std::collections::HashSet::new();
        for entry in fields
            .names
            .iter()
            .flat_map(|g| &g.entries)
            .chain(calls.names.occurrences())
        {
            if entry.set != "event_target"
                || entry.write
                || !seen.insert((&entry.origin, &entry.name))
            {
                continue;
            }
            match &entry.target {
                Some(super::targets::Read::Known { vanilla: only, .. }) => {
                    result.known += 1;
                    vanilla += usize::from(*only);
                }
                Some(super::targets::Read::Missing(_)) if complete => result.missing += 1,
                _ => result.uncertain += 1,
            }
        }
    }
    (result, vanilla)
}

fn checked_fields(db: &dyn Database, project: Project, file: File, complete: bool) -> &FileFields {
    let first = file_fields(db, project, file, complete);
    let reads_target = first
        .names
        .iter()
        .flat_map(|g| &g.entries)
        .any(|n| n.set == "event_target" && !n.write);
    if reads_target
        || first
            .flow
            .bodies
            .iter()
            .any(|body| body.needs_resolved_inputs())
        || !file_event_scopes(db, project, file, complete).is_empty()
    {
        inferred_fields(db, project, file, complete)
    } else {
        first
    }
}

#[salsa::tracked(returns(ref))]
fn inferred_fields(db: &dyn Database, project: Project, file: File, complete: bool) -> FileFields {
    check_bodies(
        db,
        project,
        file,
        FieldPass::Check(complete),
        None,
        None,
        Some((
            file_event_scopes(db, project, file, complete),
            Some(file_targets(db, project, file)),
        )),
    )
}

// Hover and hints keep the original tokens and offsets and use the already
// resolved event chains and saved targets, even for a mismatched command.
pub(super) fn inspect_source(
    db: &dyn Database,
    project: Project,
    file: File,
    cursor: &mut super::completion::Cursor,
) {
    check_bodies(
        db,
        project,
        file,
        FieldPass::Navigation,
        None,
        Some(Inspection::Cursor(
            file_definitions(db, project, file),
            cursor,
        )),
        Some((
            file_event_scopes(db, project, file, true),
            Some(file_targets(db, project, file)),
        )),
    );
}

pub(super) fn inspect_cursor(
    db: &dyn Database,
    project: Project,
    file: File,
    part: &crate::registry::FileDefinitions,
    cursor: &mut super::completion::Cursor,
) {
    let fields = check_bodies(
        db,
        project,
        file,
        FieldPass::Navigation,
        None,
        Some(Inspection::Cursor(part, cursor)),
        None,
    );
    if !cursor.needs_scope() && !cursor.target_names {
        return;
    }
    let flow = with_arguments(db, project, file, fields.flow, &fields.script_calls);
    let bodies = project.files(db).iter().flat_map(|&other| {
        if other == file {
            &flow.bodies
        } else {
            flow_bodies(db, project, other)
        }
    });
    let solution = super::targets::solve(
        db,
        project,
        bodies,
        predefined_values(db, project).get("event_target"),
    );
    // Incoming slots and earlier target selectors can restrict scoped
    // suggestions. Use origins from this parse, since the marker shifts offsets.
    if cursor.needs_scope() {
        let targets = solution.file(file, flow.origins);
        let mut resolved = cursor.fresh();
        check_bodies(
            db,
            project,
            file,
            FieldPass::Navigation,
            None,
            Some(Inspection::Cursor(part, &mut resolved)),
            Some((file_event_scopes(db, project, file, true), Some(&targets))),
        );
        cursor.take_scopes(resolved);
    }
    cursor.reachable = solution.reachable;
}

fn highlight_parameters(
    db: &dyn Database,
    project: Project,
    caller: File,
    file: File,
    out: &mut Vec<crate::Highlight>,
) {
    for site in file_scripts(db, project, caller)
        .iter()
        .flat_map(|body| body.parameter_uses())
    {
        if site.path == *file.path(db)
            && let Some(raw) = file.text(db).get(site.range.clone())
            && let Some((span, name, _)) = crate::script_substitutions(raw).next()
            && span == (0..raw.len())
        {
            let start = site.range.start + 1;
            out.push(crate::Highlight {
                range: start..start + name.len(),
                kind: crate::HighlightKind::Parameter,
                declaration: false,
            });
        }
    }
}

enum Inspection<'a> {
    Highlights(File, &'a mut Vec<crate::Highlight>),
    Scopes(&'a mut Vec<ScopeSite>),
    Cursor(
        &'a crate::registry::FileDefinitions,
        &'a mut super::completion::Cursor,
    ),
}

fn check_bodies(
    db: &dyn Database,
    project: Project,
    file: File,
    pass: FieldPass,
    mut sites: Option<&mut Vec<ResolvedReference>>,
    inspection: Option<Inspection>,
    inferred: Option<(&events::Chains, Option<&super::targets::Types>)>,
) -> FileFields {
    let mut highlights = None;
    let (part, mut scopes, mut cursor) = match inspection {
        Some(Inspection::Highlights(target, out)) => {
            highlights = Some((target.path(db).as_path(), out));
            (file_definitions(db, project, file), None, None)
        }
        Some(Inspection::Cursor(part, cursor)) => (part, None, Some(cursor)),
        Some(Inspection::Scopes(scopes)) => {
            (file_definitions(db, project, file), Some(scopes), None)
        }
        None => (file_definitions(db, project, file), None, None),
    };
    let complete = pass.complete(db, project);
    // Full analysis only checks supported asset references in asset bodies.
    let asset = project.is_full(db) && crate::is_asset_path(file.path(db));
    if asset && (!complete || scopes.is_some()) {
        return FileFields::default();
    }
    let targets = inferred.and_then(|(_, targets)| targets);
    // Local signatures depend on the first field pass. Resolve arguments only
    // on the second pass, once the parameter types are available.
    let signatures = targets.map(|_| script_signatures(db, project));
    let libraries = scripts::libraries(db, project);
    let mut checked = FileFields::default();
    let check = match (complete && !asset, sites.as_deref_mut()) {
        (false, _) => variables::Check::FormsOnly,
        (true, Some(sites)) => variables::Check::Mutations(sites),
        (true, None) => variables::Check::Diagnostics(&mut checked.variables),
    };
    let variables = part.variables.resolve(db, project, file, check);
    if part.definitions.index.is_empty() {
        return checked;
    }
    let prepared = rule_tables(db, project);
    let rules = prepared.borrow_owner();
    let tables = prepared.borrow_dependent();
    let enums = enum_index(db, project, complete);
    let indexes: Vec<_> = std::iter::once(index(db, project, complete))
        .chain(project.libraries(db).map(|facts| &facts.ids))
        .collect();
    let localization = matches!(pass, FieldPass::Check(true) | FieldPass::Navigation)
        .then(|| crate::localization::Lookup::new(db, project));
    // An unknown name has its own diagnostic and does not rule out a subtype.
    let has_subtype = |kind: &str, subtype: &str, id: &str, unknown: bool| {
        let mut declared = indexes
            .iter()
            .filter_map(|index| index.get(kind)?.get(id))
            .peekable();
        if declared.peek().is_none() {
            return unknown;
        }
        declared.any(|types| types.contains(subtype))
    };
    let symbolic = std::array::from_fn::<_, { events::DEPTH }, _>(|i| crate::scope::Slot {
        origin: crate::scope::SlotOrigin::Incoming(i),
        ..Default::default()
    });

    let contracts = crate::registry::event_contracts::contracts(db, project);
    let event_names = crate::engine::is_augmented(file.path(db))
        .then(|| crate::registry::event_names::names(db, project));
    let mut event_calls = Vec::new();
    let localized_values = std::cell::OnceCell::new();
    for (kind, ids) in &part.definitions.index {
        let kind_rule = &rules.kinds[kind];
        let refine_with = |item: &Arc<Item>, unknown: bool| {
            complete
                .then(|| {
                    item.refine(rules, kind_rule, &|kind, subtype, id| {
                        has_subtype(kind, subtype, id, unknown)
                    })
                })
                .flatten()
                .map_or_else(|| item.clone(), Arc::new)
        };
        let key_lookup = localization
            .as_ref()
            .filter(|_| sites.is_none() && scopes.is_none() && !kind_rule.localisation.is_empty());
        let declaration_path = if crate::is_asset_kind(kind_rule) {
            crate::registry::assets::declaration_path(db, project, file, kind_rule)
        } else {
            file.path(db).to_string_lossy().into_owned()
        };
        let collect_script = inferred.is_none() && scripts::is_script(kind);
        let bodies = rules.bodies.get(kind).map_or(&[][..], Vec::as_slice);
        let has_added_fields =
            crate::engine::is_augmented(file.path(db)) && !kind_rule.localisation.is_empty();
        if bodies.is_empty() && !collect_script && key_lookup.is_none() && !has_added_fields {
            continue;
        }
        let default = kind_rule
            .severity
            .as_deref()
            .and_then(level)
            .unwrap_or(Severity::Error);
        for (id, items) in ids {
            let caller = (kind == "event").then_some(id.as_str());
            let (from, mut calls) = match inferred {
                Some((scopes, _)) => (
                    caller
                        .and_then(|id| scopes.get(id))
                        .map_or(&[][..], Vec::as_slice),
                    None,
                ),
                None => {
                    let from = if caller.is_some() {
                        symbolic.as_slice()
                    } else {
                        &[]
                    };
                    (from, Some(&mut event_calls))
                }
            };
            let mut diagnostics = Vec::new();
            let mut names = Vec::new();
            for item in items {
                if cursor.is_some() {
                    db.unwind_if_revision_cancelled();
                }
                // A second pass needs the same selector and region walk. Only the
                // first pass contributes constraints to signature inference.
                let mut script = scripts::is_script(kind).then(scripts::Collector::default);
                let call_start = checked.script_calls.len();
                let mut inline_text = Vec::new();
                let refined = refine_with(item, true);
                let mut checker = Checker {
                    cursor: cursor.as_deref_mut(),
                    highlights: highlights.as_mut().map(|(path, out)| (*path, &mut **out)),
                    added_fields: Default::default(),
                    inline_text: &mut inline_text,
                    contracts,
                    event_names,
                    event_edits: &mut checked.event_edits,
                    db,
                    project,
                    declaration_path: &declaration_path,
                    asset_links: Vec::new(),
                    scope: Default::default(),
                    script: script.as_mut(),
                    supplied_script: false,
                    script_calls: &mut checked.script_calls,
                    caller,
                    calls: calls.as_deref_mut(),
                    item: &refined,
                    name_field: kind_rule.name_field.as_deref(),
                    variables: &variables,
                    signatures,
                    libraries,
                    saves: &mut checked.saves,
                    flow: super::targets::Collector::new(file),
                    targets,
                    literal_values: Default::default(),
                    target_calls: Default::default(),
                    save_scopes: Default::default(),
                    names: &mut names,
                    aliases: &tables.aliases,
                    out: Vec::new(),
                    navigation: matches!(pass, FieldPass::Navigation),
                    ambiguous: &mut checked.ambiguous,
                    mutations: !asset && sites.is_some(),
                    sites: if kind == "sprite" {
                        None
                    } else {
                        Some(if asset {
                            &mut checked.asset_uses
                        } else {
                            sites.as_deref_mut().unwrap_or(&mut checked.asset_uses)
                        })
                    },
                    scopes: scopes.as_deref_mut(),
                    rules,
                    indexes: &indexes,
                    enums,
                    localization: localization.as_ref(),
                    complete,
                    default,
                };
                let added = checker.fixed_localization(kind_rule, id, bodies);
                if let Some(lookup) = key_lookup {
                    let counts = checked.missing.entry(kind.clone()).or_default();
                    let start = diagnostics.len();
                    lookup.definition(kind_rule, id, &refined, &added, &mut diagnostics, counts);
                    // A text key is missing only if it is needed whether or not
                    // an unknown name has the subtype.
                    let other = refine_with(item, false);
                    if other.subtypes != refined.subtypes {
                        let mut certain = Vec::new();
                        lookup.definition(
                            kind_rule,
                            id,
                            &other,
                            &added,
                            &mut certain,
                            &mut Default::default(),
                        );
                        let found = diagnostics.split_off(start);
                        diagnostics.extend(found.into_iter().filter(|e| certain.contains(e)));
                    }
                }
                if matches!(pass, FieldPass::Inline) {
                    checked.inline.entries.extend(added);
                    checked.inline.omitted.extend(
                        checker
                            .added_fields
                            .values()
                            .map(|span| item.origin_at(span.clone()).source),
                    );
                }
                checker.check_item(
                    kind_rule,
                    id,
                    from,
                    bodies,
                    &mut checked.flow,
                    &mut diagnostics,
                );
                let calls = &checked.script_calls[call_start..];
                if matches!(pass, FieldPass::Inline)
                    && calls.iter().any(scripts::Call::has_block_argument)
                {
                    let nested = scripts::CallInputs::new(
                        db,
                        project,
                        file,
                        pass,
                        argument_signatures(db, project),
                        enums,
                        &Default::default(),
                    )
                    .inline_arguments(calls);
                    inline_text.extend(nested);
                }
                if matches!(pass, FieldPass::Inline) && !inline_text.is_empty() {
                    super::inline_text::collect(
                        &mut checked.inline.entries,
                        item,
                        kind,
                        id,
                        inline_text,
                    );
                }
                if collect_script
                    && !matches!(pass, FieldPass::Inline)
                    && let Some(script) = script
                {
                    // The parameter reader walks all tokens, including nested
                    // script arguments whose fields are checked at insertion.
                    let localized = localized_values.get_or_init(|| {
                        if matches!(pass, FieldPass::Check(_))
                            && crate::engine::is_augmented(file.path(db))
                        {
                            inline_entries(db, project, file)
                                .entries
                                .iter()
                                .filter_map(|entry| match &entry.source {
                                    crate::localization::InlineSource::Text {
                                        translations,
                                        ..
                                    } => Some(translations),
                                    _ => None,
                                })
                                .flatten()
                                .map(|text| text.location.clone())
                                .collect()
                        } else {
                            Default::default()
                        }
                    });
                    checked
                        .scripts
                        .push(Arc::new(script.finish(kind, id, item, bodies, localized)));
                }
            }
            if complete && kind == "sprite" {
                // Sprite references are already checked along their asset chains.
                diagnostics.retain(|d| d.code == crate::Code::MissingFile);
            }
            push_group(&mut checked.diagnostics, kind, id, diagnostics);
            push_group(&mut checked.names, kind, id, names);
        }
    }
    if asset {
        if let Some(sites) = sites {
            sites.append(&mut checked.asset_uses);
        }
        for group in &mut checked.diagnostics {
            group.entries.retain(|d| d.code == crate::Code::MissingFile || d.code == crate::Code::UnknownReference
                && matches!(d.arguments.get(1), Some(crate::Argument::ExpectedKind(kind)) if asset_checks::is_kind(kind)));
        }
        return FileFields {
            ambiguous: checked.ambiguous,
            diagnostics: checked.diagnostics,
            asset_uses: checked.asset_uses,
            ..Default::default()
        };
    }
    checked.calls = event_calls.into();
    checked
}

/// Missing template occurrences per kind, in required, optional, unmarked order.
pub fn missing_localization_counts(
    db: &dyn Database,
    project: Project,
) -> BTreeMap<String, [usize; 3]> {
    let mut totals = BTreeMap::new();
    for &file in project.files(db) {
        for (kind, counts) in &checked_fields(db, project, file, true).missing {
            let total = totals.entry(kind.clone()).or_insert([0; 3]);
            for (n, count) in total.iter_mut().zip(counts) {
                *n += count;
            }
        }
    }
    totals
}

/// Count uses in expanded script that have no project or dependency declaration.
pub fn vanilla_scripted_variable_uses(db: &dyn Database, project: Project) -> usize {
    if project.vanilla(db).is_none() {
        return 0;
    }
    project
        .files(db)
        .iter()
        .map(|&file| {
            checked_fields(db, project, file, true)
                .variables
                .vanilla_only
        })
        .sum()
}

#[salsa::tracked(returns(ref))]
fn flag_declarations(db: &dyn Database, project: Project) -> names::Flags {
    let mut flags = names::Flags::new();
    for &file in project.files(db) {
        if !crate::engine::is_augmented(file.path(db)) {
            continue;
        }
        for flag in &file_definitions(db, project, file).flags {
            flags
                .entry(flag.name.clone())
                .or_default()
                .entry(flag.kind.clone())
                .or_insert_with(|| flag.location.clone());
        }
    }
    flags
}

// Reader edits do not change the project-wide set of names.
#[salsa::tracked(returns(ref))]
fn file_setters(db: &dyn Database, project: Project, file: File) -> names::Sets {
    names::setters(file_names(db, project, file))
}

fn file_names(
    db: &dyn Database,
    project: Project,
    file: File,
) -> impl Iterator<Item = &names::Occurrence> {
    checked_fields(db, project, file, true)
        .names
        .iter()
        .flat_map(|group| &group.entries)
        .chain(verified_calls(db, project, file, true).names.occurrences())
}

// The outline omits setters for explicitly declared flags and keeps
// independent writes, such as a variable saved with a date.
pub(in crate::registry) fn visit_setter_symbols(
    db: &dyn Database,
    project: Project,
    mut visit: impl FnMut(&str, &str, &crate::Location),
) {
    let flags = flag_declarations(db, project);
    for &file in project.files(db) {
        for entry in file_names(db, project, file).filter(|entry| entry.write) {
            for kind in std::iter::once(&entry.set).chain(&entry.alternatives) {
                if kind.ends_with("_flag")
                    && (names::declared_kinds(flags, &entry.name).is_some()
                        || entry
                            .scoped_flag
                            .as_ref()
                            .is_some_and(|scope| scope != kind))
                {
                    continue;
                }
                if kind != "event_target" {
                    visit(kind, &entry.name, &entry.origin.source);
                }
            }
        }
    }
}

/// Reuse the complete check that supplied the exported value sets.
pub(crate) fn setter_sites(db: &dyn Database, project: Project) -> Vec<ResolvedReference> {
    let mut sites = Vec::new();
    for &file in project.files(db) {
        for entry in file_names(db, project, file).filter(|entry| entry.write) {
            entry.navigation_sites(&mut sites);
        }
    }
    sites
}

/// Direct calls of a vanilla script that apply at least one name template.
pub fn vanilla_template_calls(db: &dyn Database, project: Project) -> usize {
    project
        .files(db)
        .iter()
        .map(|&file| {
            verified_calls(db, project, file, project.checks_references(db))
                .names
                .vanilla_calls
        })
        .sum()
}

/// Local flag declarations and names written by value_set rules, without library names.
/// Exports use the winning alternatives from a complete check, even for a
/// library whose own diagnostics skip reference checks.
#[salsa::tracked(returns(ref))]
pub fn value_sets(db: &dyn Database, project: Project) -> BTreeMap<String, BTreeSet<String>> {
    let mut local = names::Sets::new();
    let flags = flag_declarations(db, project);
    for (name, kinds) in flags {
        for kind in kinds.keys() {
            local.entry(kind.clone()).or_default().insert(name.clone());
        }
    }
    for &file in project.files(db) {
        for (set, names) in file_setters(db, project, file) {
            // Declarations supply all allowed kinds for that name, even in exported facts.
            let flag_kind = set.ends_with("_flag");
            let known = local.entry(set.clone()).or_default();
            known.extend(
                names
                    .iter()
                    .filter(|name| {
                        !flag_kind
                            || flags.is_empty()
                            || names::declared_kinds(flags, name).is_none()
                    })
                    .cloned(),
            );
        }
    }
    local
}

// Names that the rules declare without a setter. A pattern such as
// local_spent_<resource> gives one name for each known definition.
#[salsa::tracked(returns(ref))]
pub(in crate::registry) fn predefined_values(db: &dyn Database, project: Project) -> names::Sets {
    let indexes = std::iter::once(index(db, project, true))
        .chain(project.libraries(db).map(|facts| &facts.ids));
    let mut predefined = names::Sets::new();
    for (set, members) in &project.rules(db).values {
        let names = predefined.entry(set.clone()).or_default();
        for member in members {
            let RuleValue::Scalar(expression) = &member.value else {
                continue;
            };
            match expression {
                Expression::Literal(name) => {
                    names.insert(name.clone());
                }
                Expression::Template {
                    prefix,
                    reference,
                    suffix,
                } => {
                    let Expression::Kind { name, subtype } = reference.as_ref() else {
                        continue;
                    };
                    names.extend(
                        indexes
                            .clone()
                            .filter_map(|index| index.get(name))
                            .flatten()
                            .filter(|(_, types)| matches_subtype(types, subtype.as_deref()))
                            .map(|(id, _)| format!("{prefix}{id}{suffix}")),
                    );
                }
                _ => {}
            }
        }
    }
    let globals = predefined
        .get("global_event_target")
        .cloned()
        .unwrap_or_default();
    predefined
        .entry("event_target".into())
        .or_default()
        .extend(globals);
    predefined
}

#[salsa::tracked(returns(ref))]
fn external_values(db: &dyn Database, project: Project) -> names::Sets {
    target_values(predefined_values(db, project), project.libraries(db))
}

fn target_values<'a>(
    rules: &names::Sets,
    libraries: impl Iterator<Item = &'a crate::Facts>,
) -> names::Sets {
    let mut predefined = rules.clone();
    predefined
        .entry("event_target".into())
        .or_default()
        .extend(libraries.flat_map(|f| f.event_targets.keys().cloned()));
    predefined
}

#[derive(Debug, Default, PartialEq, Eq)]
struct FileReads {
    fields: Vec<Group<Diagnostic>>,
    calls: Vec<Diagnostic>,
}

// Only absence checks need complete libraries. A declared kind is a local constraint.
#[salsa::tracked(returns(ref))]
fn file_reads(db: &dyn Database, project: Project, file: File) -> FileReads {
    let fields = checked_fields(db, project, file, true);
    let mut errors = Vec::new();
    let flags = flag_declarations(db, project);
    let sources = project.checks_references(db).then(|| {
        names::sources(
            value_sets(db, project),
            external_values(db, project),
            project.libraries(db),
        )
    });
    for group in &fields.names {
        let diagnostics = group
            .entries
            .iter()
            .filter_map(|entry| entry.diagnostic(flags, sources.as_deref()))
            .collect();
        push_group(&mut errors, &group.kind, &group.id, diagnostics);
    }
    FileReads {
        fields: errors,
        calls: verified_calls(db, project, file, true)
            .names
            .diagnostics(flags, sources.as_deref()),
    }
}

// Asset resolution reads names and kinds. When a problem is published,
// use the same list and index to retrieve its current source location.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum AssetUses {
    Fields(File),
    Calls(File),
}

impl AssetUses {
    pub(super) fn references(self, db: &dyn Database, project: Project) -> &[ResolvedReference] {
        match self {
            Self::Fields(file) => &checked_fields(db, project, file, true).asset_uses,
            Self::Calls(file) => &verified_calls(db, project, file, true).names.asset_uses,
        }
    }
}

#[salsa::tracked(returns(ref))]
fn file_asset_uses(
    db: &dyn Database,
    project: Project,
    source: AssetUses,
) -> Vec<asset_checks::Use> {
    source
        .references(db, project)
        .iter()
        .enumerate()
        .map(|(index, site)| asset_checks::Use::new(source, index, site))
        .collect()
}

#[salsa::tracked(returns(ref))]
fn asset_diagnostics(db: &dyn Database, project: Project) -> Vec<asset_checks::Problem> {
    // Field diagnostics precede script arguments, including in later files.
    let files = project.files(db).iter().copied();
    let uses = files
        .clone()
        .map(AssetUses::Fields)
        .chain(files.map(AssetUses::Calls))
        .flat_map(|source| file_asset_uses(db, project, source))
        .collect();
    asset_checks::check(db, project, uses)
}

pub(crate) fn diagnostics(
    db: &dyn Database,
    project: Project,
    complete: bool,
    out: &mut Vec<Diagnostic>,
) {
    let mut fields: Vec<&Group<Diagnostic>> = Vec::new();
    let mut reads = Vec::new();
    let mut call_reads = Vec::new();
    for &file in project.files(db) {
        let checked = checked_fields(db, project, file, complete);
        out.extend_from_slice(&checked.variables.diagnostics);
        fields.extend(&checked.diagnostics);
        if (complete && (!checked.names.is_empty() || !checked.script_calls.is_empty()))
            || (!complete && !flag_declarations(db, project).is_empty())
        {
            let errors = file_reads(db, project, file);
            reads.extend(&errors.fields);
            call_reads.extend(&errors.calls);
        }
    }

    // Match the project index order, keeping duplicate IDs in file order.
    // Reader errors follow all field errors, including those in later files.
    for mut groups in [fields, reads] {
        groups.sort_by_key(|group| (&group.kind, &group.id));
        for group in groups {
            out.extend_from_slice(&group.entries);
        }
    }
    out.extend(call_reads.into_iter().cloned());
    out.extend(
        target_solution(db, project).diagnostics(|file| &file_flow(db, project, file).origins),
    );
    out.extend_from_slice(&script_inference(db, project).diagnostics);
    for &file in project.files(db) {
        let calls = verified_calls(db, project, file, complete);
        out.extend_from_slice(&calls.diagnostics);
        if crate::engine::is_augmented(file.path(db)) {
            let fields = checked_fields(db, project, file, complete);
            let edits = fields.event_edits.iter().chain(&calls.event_edits);
            crate::registry::event_names::check_inline(db, project, file, edits, out);
        }
    }
    if complete {
        out.extend(
            asset_diagnostics(db, project)
                .iter()
                .map(|problem| problem.diagnostic(db, project)),
        );
    }
}

// Successful sites are collected on demand, not retained across edits.
pub(crate) fn target_reads(
    db: &dyn Database,
    project: Project,
) -> impl Iterator<Item = &crate::Location> {
    target_solution(db, project).read_locations(move |file| &file_flow(db, project, file).origins)
}

pub(crate) fn target_destinations(
    db: &dyn Database,
    project: Project,
    matches: impl FnMut(&crate::Location) -> bool,
    visit: impl FnMut(&crate::Location),
) {
    target_solution(db, project).destinations(
        |file| &file_flow(db, project, file).origins,
        matches,
        visit,
    );
}

pub(crate) fn target_references(
    db: &dyn Database,
    project: Project,
    matches: impl Fn(&crate::Location) -> bool,
    include_declaration: bool,
    visit: impl FnMut(&crate::Location),
) {
    target_solution(db, project).references(
        |file| &file_flow(db, project, file).origins,
        matches,
        include_declaration,
        visit,
    );
}

pub(crate) fn navigation_sites(
    db: &dyn Database,
    project: Project,
    ambiguous: &mut BTreeSet<(String, String)>,
) -> Vec<ResolvedReference> {
    collect_sites(
        db,
        project,
        project.files(db),
        FieldPass::Navigation,
        None,
        ambiguous,
    )
}

pub(crate) fn mutation_sites(
    db: &dyn Database,
    project: Project,
    complete: bool,
) -> Vec<ResolvedReference> {
    collect_sites(
        db,
        project,
        project.files(db),
        FieldPass::Check(complete),
        None,
        &mut BTreeSet::new(),
    )
}

pub(in crate::registry) fn file_navigation_sites(
    db: &dyn Database,
    project: Project,
    file: File,
    highlights: Option<(File, &mut Vec<crate::Highlight>)>,
) -> Vec<ResolvedReference> {
    collect_sites(
        db,
        project,
        &[file],
        FieldPass::Navigation,
        highlights,
        &mut BTreeSet::new(),
    )
}

fn collect_sites(
    db: &dyn Database,
    project: Project,
    files: &[File],
    pass: FieldPass,
    mut highlights: Option<(File, &mut Vec<crate::Highlight>)>,
    ambiguous: &mut BTreeSet<(String, String)>,
) -> Vec<ResolvedReference> {
    let complete = pass.complete(db, project);
    let navigation = matches!(pass, FieldPass::Navigation);
    let mut sites = Vec::new();
    let mut occurrences = Vec::new();
    for &file in files {
        if let Some((target, out)) = &mut highlights {
            highlight_parameters(db, project, file, *target, out);
        }
        let checked = check_bodies(
            db,
            project,
            file,
            pass,
            Some(&mut sites),
            highlights
                .as_mut()
                .map(|(target, out)| Inspection::Highlights(*target, out)),
            Some((
                event_scopes(db, project, complete),
                Some(file_targets(db, project, file)),
            )),
        );
        if navigation {
            for body in file_scripts(db, project, file) {
                ambiguous.extend(body.implicit_names());
            }
        }
        ambiguous.extend(checked.ambiguous);
        occurrences.extend(checked.names.into_iter().flat_map(|group| group.entries));
    }
    let sources = names::sources(
        value_sets(db, project),
        external_values(db, project),
        project.libraries(db),
    );
    for &file in files {
        check_calls(
            db,
            project,
            file,
            complete,
            Some(scripts::NameSites {
                navigation,
                sources: &sources,
                out: &mut sites,
                ambiguous,
            }),
        );
    }
    if navigation {
        for entry in occurrences {
            entry.navigation_sites(&mut sites);
        }
        return sites;
    }
    sites.extend(
        occurrences
            .into_iter()
            .filter_map(|entry| entry.into_site(&sources)),
    );
    if !complete {
        sites.retain(|s| s.expected != "event_target" || s.family.is_declaration());
    }
    sites
}

#[derive(Debug)]
pub enum ScopeOperand {
    Alias {
        form: usize,
    },
    Value {
        expected: Vec<String>,
        result: crate::scope::ScopeType,
    },
    /// A call key. Block arguments must remain valid after replacing the key.
    Script {
        has_arguments: bool,
    },
}

/// A selected scope constraint and its physical source.
#[derive(Debug)]
pub struct ScopeSite {
    /// Trigger, effect, scope value, scripted trigger or scripted effect.
    pub category: String,
    /// Original key or value spelling.
    pub name: String,
    pub operand: ScopeOperand,
    pub this: crate::scope::ScopeType,
    /// Physical key location and inline expansion path.
    pub origin: crate::Origin,
}

/// Include unknown contexts for coverage and retain only the chosen rule alternative.
pub fn scope_sites(db: &dyn Database, project: Project) -> Vec<ScopeSite> {
    let mut scopes = Vec::new();
    for &file in project.files(db) {
        check_bodies(
            db,
            project,
            file,
            FieldPass::Check(project.checks_references(db)),
            None,
            Some(Inspection::Scopes(&mut scopes)),
            Some((
                event_scopes(db, project, project.checks_references(db)),
                Some(file_targets(db, project, file)),
            )),
        );
    }
    scopes
}
