use super::{Input, Report};
use pdx_analysis::{
    CallableScript, Required, ScopeOperand, ScopeSite, ScriptSignature, callable_scripts,
    scope::{self, ScopeSlot, ScopeType},
};
use pdx_analysis::{
    Code, Database, Diagnostic, ExpansionFrame, File, Location, Project, ReferenceFamily, Setter,
    definitions, diagnostics, mutation_sites,
};
use pdx_rules::{Expression, Rule, RuleOption};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    ops::Range,
    path::PathBuf,
    sync::{Arc, mpsc},
    thread,
    time::Instant,
};

#[derive(Clone, Debug, PartialEq, Eq)]
enum Mutation {
    Reference(ReferenceFamily),
    Scope(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Site {
    mutation: Mutation,
    kind: String,
    edit: Location,
    report: Location,
}

fn references(db: &Database, project: Project) -> Vec<Site> {
    let files: BTreeMap<_, _> = project
        .files(db)
        .iter()
        .map(|f| (f.path(db), f.text(db).as_ref()))
        .collect();
    let definitions = definitions(db, project);
    let declared = &definitions.index;
    let mut embedded = HashMap::new();
    let mut sites: Vec<_> = mutation_sites(db, project)
        .into_iter()
        .filter_map(|reference| {
            let edit_spelling = match &reference.family {
                ReferenceFamily::ScriptedName { argument } => argument,
                ReferenceFamily::ScriptedSetter { spelling } => spelling,
                _ => &reference.id,
            };
            let report = reference.origin.source;
            let mut edit = report.clone();
            if matches!(reference.family, ReferenceFamily::ScriptedSetter { .. })
                && let Some(spelling) = files[&edit.path].get(edit.range.clone())
                && spelling.strip_prefix('"').and_then(|s| s.strip_suffix('"'))
                    == Some(edit_spelling)
            {
                edit.range = edit.range.start + 1..edit.range.end - 1;
            }
            // Follow forwarded parameters back through nested calls. Only
            // mutate IDs with a contiguous spelling in a physical file.
            let frames = &reference.origin.expansion;
            for (i, frame) in frames.iter().enumerate().rev() {
                let spelling = files[&edit.path].get(edit.range.clone())?;
                if spelling == edit_spelling {
                    break;
                }
                let ExpansionFrame::Call(call) = frame else {
                    return None;
                };
                let parameter = spelling
                    .strip_prefix('$')
                    .and_then(|s| s.strip_suffix('$'))
                    .filter(|s| !s.contains('$'));
                // An argument can also build part of another name or command.
                // Editing it would then change several references.
                if matches!(
                    reference.family,
                    ReferenceFamily::Definition
                        | ReferenceFamily::FileName
                        | ReferenceFamily::EventTarget
                        | ReferenceFamily::Value
                        | ReferenceFamily::ValueSetter
                        | ReferenceFamily::ScriptedSetter { .. }
                        | ReferenceFamily::ScriptedVariable
                        | ReferenceFamily::ScriptedVariableDeclaration
                ) && parameter.is_none()
                {
                    protect_arguments(&files, spelling, &frames[..=i], &mut embedded);
                    return None;
                }
                // The same argument can also declare the definition. An edit
                // would rename both, so the reference would still resolve.
                if reference.family == ReferenceFamily::Definition
                    && let Some(items) = reference
                        .expected
                        .split('.')
                        .next()
                        .and_then(|kind| declared.get(kind)?.get(&reference.id))
                    && items.iter().any(|item| {
                        let mut frames = item.origin.expansion.iter();
                        frames.any(|frame| matches!(frame, ExpansionFrame::Call(c) if c == call))
                    })
                {
                    return None;
                }
                edit = argument_location(&files, call, parameter?, Some(edit_spelling))?;
            }
            if files[&edit.path].get(edit.range.clone())? != edit_spelling {
                return None;
            }
            Some(Site {
                mutation: Mutation::Reference(reference.family),
                kind: reference.expected,
                edit,
                report,
            })
        })
        .collect();
    // Count declarations before removing them. Editing a shared argument
    // could rename both the declaration and its use.
    let mut uses = HashMap::new();
    let mut definition_uses = HashMap::new();
    let mut setter_inputs = HashSet::new();
    for site in &sites {
        *uses.entry(site.edit.clone()).or_insert(0usize) += 1;
        if matches!(
            site.mutation,
            Mutation::Reference(ReferenceFamily::ScriptedSetter { .. })
        ) {
            setter_inputs.insert(site.edit.clone());
        }
        if site.mutation == Mutation::Reference(ReferenceFamily::Definition) {
            definition_uses
                .entry(site.edit.clone())
                .or_insert_with(HashSet::new)
                .insert((site.report.path.clone(), site.report.range.clone()));
        }
    }
    sites.retain(|site| {
        !matches!(&site.mutation, Mutation::Reference(f) if f.is_declaration())
            && !setter_inputs.contains(&site.edit)
            && !embedded.get(&site.edit.path).is_some_and(|spans| {
                spans
                    .iter()
                    .any(|r| r.start < site.edit.range.end && site.edit.range.start < r.end)
            })
            && match site.mutation {
                Mutation::Reference(ReferenceFamily::Definition) => {
                    definition_uses[&site.edit].len() == 1
                }
                _ => uses[&site.edit] == 1,
            }
    });
    sites
}

type Files<'a> = BTreeMap<&'a PathBuf, &'a str>;

// A parameter may be forwarded under another name before it becomes part
// of a larger ID. Protect the original argument, including any @ prefix.
fn protect_arguments(
    files: &Files<'_>,
    spelling: &str,
    frames: &[ExpansionFrame],
    embedded: &mut HashMap<PathBuf, HashSet<Range<usize>>>,
) {
    let Some((ExpansionFrame::Call(call), outer)) = frames.split_last() else {
        return;
    };
    for param in spelling.split('$').skip(1).step_by(2) {
        if let Some(arg) = argument_location(files, call, param, None) {
            protect_arguments(files, &files[&arg.path][arg.range.clone()], outer, embedded);
            embedded.entry(arg.path).or_default().insert(arg.range);
        }
    }
}

fn argument_location(
    files: &Files<'_>,
    call: &Location,
    param: &str,
    id: Option<&str>,
) -> Option<Location> {
    let source = &files[&call.path][call.range.clone()];
    let range = argument_range(source, param, id)?;
    Some(Location {
        path: call.path.clone(),
        range: call.range.start + range.start..call.range.start + range.end,
    })
}

fn argument_range(source: &str, param: &str, id: Option<&str>) -> Option<Range<usize>> {
    use pdxscript::script::{Mode, parse_syntax, syntax::Value};
    let tree = parse_syntax(source, Mode::Plain);
    let Value::Block(block) = tree.root().entries().next()?.value()? else {
        return None;
    };
    let arg = block
        .entries()
        .filter(|e| {
            e.key()
                .is_some_and(|k| k.syntax().to_string().trim_matches('"') == param)
        })
        .last()?;
    let range: Range<usize> = arg.value()?.syntax().text_range().into();
    let value = &source[range.clone()];
    let inner = value.trim_matches('"');
    if id.is_none() || (inner.starts_with('$') && inner.ends_with('$')) {
        let start = range.start + usize::from(value.starts_with('"'));
        return Some(start..start + inner.len());
    }
    let id = id?;
    let mut hits = value.match_indices(id);
    let start = range.start + hits.next()?.0;
    hits.next().is_none().then_some(start..start + id.len())
}

fn draw(seed: &mut u64, len: usize) -> usize {
    *seed = seed
        .wrapping_mul(6364136223846793005)
        .wrapping_add(1442695040888963407);
    ((*seed as u128 * len as u128) >> 64) as usize
}

// Changing the context inside a block can invalidate its children too.
fn scope_changes(rule: &Rule) -> impl Iterator<Item = &RuleOption> {
    rule.options.iter().filter(|option| {
        matches!(
            option,
            RuleOption::PushScope(_) | RuleOption::ReplaceScopes(_) | RuleOption::ReplaceScope(_)
        )
    })
}

fn same_form(a: &Rule, b: &Rule) -> bool {
    a.operator == b.operator
        && a.value_form == b.value_form
        && scope_changes(a).eq(scope_changes(b))
        && a.children().len() == b.children().len()
        && a.children()
            .iter()
            .zip(b.children())
            .all(|(x, y)| x.key == y.key && x.options == y.options && same_form(x, y))
}

fn script_replacement(
    rules: &pdx_rules::Rules,
    scripts: &BTreeMap<&str, CallableScript<'_>>,
    site: &ScopeSite,
    has_arguments: bool,
    seed: &mut u64,
) -> Option<String> {
    let original = scripts.get(site.name.as_str())?;
    let ScopeType::Types(actual) = &site.this else {
        return None;
    };
    let rejects = |signature: &ScriptSignature| {
        matches!(signature.scope(ScopeSlot::This), ScopeType::Types(allowed)
            if !allowed.is_empty() && actual.iter().all(|ty| allowed.iter().all(|s| !rules.scopes.accepts(s, ty))))
    };
    // The same relative argument can denote a different scope in another
    // body, even when the two parameter types are identical.
    let parameters = &original.signature.parameters;
    if rejects(original.signature)
        || (has_arguments && parameters.values().any(|p| p.ty.reads_scope()))
    {
        return None;
    }
    let preserves_arguments = |candidate: &CallableScript| {
        // Removing a setter can break readers anywhere in the project.
        if candidate.name_templates != original.name_templates {
            return false;
        }
        if has_arguments {
            candidate.signature.parameters == *parameters
                && candidate.argument_checks == original.argument_checks
        } else {
            candidate
                .signature
                .parameters
                .values()
                .all(|p| p.required == Required::Never)
        }
    };
    let aliases = rules.aliases.get(site.category.strip_prefix("scripted_")?);
    let choices: Vec<_> = scripts
        .iter()
        .filter_map(|(&name, candidate)| {
            // The replacement must change only THIS. Another slot, a required
            // argument or a built-in command could produce a different error.
            let signature = candidate.signature;
            if !rejects(signature)
                || signature
                    .scopes
                    .iter()
                    .any(|(&slot, ty)| slot != ScopeSlot::This && matches!(ty, ScopeType::Types(_)))
                || !preserves_arguments(candidate)
                || aliases.is_some_and(|a| a.contains_key(&name.to_ascii_lowercase()))
                || scope::parse(&rules.scopes, name).is_some()
            {
                return None;
            }
            Some(name)
        })
        .collect();
    (!choices.is_empty()).then(|| choices[draw(seed, choices.len())].to_owned())
}

fn replacement(
    rules: &pdx_rules::Rules,
    scripts: &BTreeMap<&str, CallableScript<'_>>,
    site: &ScopeSite,
    seed: &mut u64,
) -> Option<String> {
    let form = match &site.operand {
        ScopeOperand::Alias { form } => *form,
        ScopeOperand::Script { has_arguments } => {
            return script_replacement(rules, scripts, site, *has_arguments, seed);
        }
        ScopeOperand::Value { expected, result } => {
            let ScopeType::Types(actual) = result else {
                return None;
            };
            let accepts = |ty: &str| expected.iter().any(|s| rules.scopes.accepts(s, ty));
            if !actual.iter().any(|ty| accepts(ty)) {
                return None;
            }
            let choices: Vec<_> = rules
                .scopes
                .links
                .iter()
                .filter_map(|(name, link)| {
                    let output = link.output_scope.as_deref()?;
                    (link.prefix.is_none()
                        && link.data_source.is_none()
                        && !matches!(output, "any" | "all" | "unknown")
                        && !output.starts_with("scope_group[")
                        && !accepts(output)
                        && match &site.this {
                            ScopeType::Types(types) if !types.is_empty() => {
                                types.iter().all(|ty| {
                                    link.input_scopes
                                        .iter()
                                        .any(|s| rules.scopes.accepts(s, ty))
                                })
                            }
                            _ => link
                                .input_scopes
                                .iter()
                                .any(|s| matches!(s.as_str(), "any" | "all")),
                        })
                    .then_some(name)
                })
                .collect();
            return (!choices.is_empty()).then(|| choices[draw(seed, choices.len())].clone());
        }
    };
    let ScopeType::Types(types) = &site.this else {
        return None;
    };
    let aliases = &rules.aliases[&site.category];
    let original = &aliases[&site.name][form];
    // Keep selection independent of the checker decision under test.
    let incompatible = |rule: &Rule| {
        rule.options.iter().any(|option| {
            matches!(option, RuleOption::Scopes(expected) if !expected.is_empty()
            && types.iter().all(|ty| expected.iter().all(|scope| !rules.scopes.accepts(scope, ty))))
        })
    };
    if incompatible(original) {
        return None;
    }
    // A compatible overload could accept the edited key without a mismatch.
    let choices: Vec<_> = aliases
        .iter()
        .filter_map(|(name, forms)| {
            if name.eq_ignore_ascii_case(&site.name) || !forms.iter().all(&incompatible) {
                return None;
            }
            let literal = matches!(&forms.first()?.key, Some(Expression::Alias { key, .. })
            if matches!(**key, Expression::Literal(_)));
            (literal && forms.iter().any(|rule| same_form(original, rule))).then_some(name)
        })
        .collect();
    (!choices.is_empty()).then(|| choices[draw(seed, choices.len())].clone())
}

struct Coverage {
    category: &'static str,
    known: usize,
    total: usize,
}

fn scopes(db: &Database, p: Project, seed: u64) -> (Vec<Site>, Vec<Coverage>) {
    let mut coverage = Vec::new();
    let sites = pdx_analysis::scope_sites(db, p);
    let mut uses = HashMap::new();
    for site in &sites {
        *uses.entry(site.origin.source.clone()).or_insert(0usize) += 1;
    }
    let files: BTreeMap<_, _> = p
        .files(db)
        .iter()
        .map(|f| (f.path(db), f.text(db).as_ref()))
        .collect();
    let mut sample = Vec::new();
    let mut ordinary = seed;
    let mut scripted = seed;
    for category in [
        "trigger",
        "effect",
        "value",
        "scripted_trigger",
        "scripted_effect",
    ] {
        let mut scripts = BTreeMap::new();
        let seed = if category.starts_with("scripted_") {
            scripts = callable_scripts(db, p, category);
            &mut scripted
        } else {
            &mut ordinary
        };
        let mut group: Vec<_> = sites.iter().filter(|s| s.category == category).collect();
        let total = group.len();
        group.retain(|s| {
            let ty = match &s.operand {
                ScopeOperand::Alias { .. } | ScopeOperand::Script { .. } => &s.this,
                ScopeOperand::Value { result, .. } => result,
            };
            matches!(ty, ScopeType::Types(types) if !types.is_empty())
        });
        if !category.starts_with("scripted_") || !scripts.is_empty() {
            coverage.push(Coverage {
                category,
                known: group.len(),
                total,
            });
        }
        group.sort_by_key(|s| {
            (
                &s.origin.source.path,
                s.origin.source.range.start,
                s.origin.source.range.end,
            )
        });
        while !group.is_empty() {
            let site = group.swap_remove(draw(seed, group.len()));
            let edit = &site.origin.source;
            if uses[edit] != 1
                || !files
                    .get(&edit.path)
                    .and_then(|text| text.get(edit.range.clone()))
                    .is_some_and(|key| key.eq_ignore_ascii_case(&site.name))
            {
                continue;
            }
            if let Some(name) = replacement(p.rules(db), &scripts, site, seed) {
                sample.push(Site {
                    mutation: Mutation::Scope(name),
                    kind: category.into(),
                    edit: edit.clone(),
                    report: match site.origin.expansion.first() {
                        Some(ExpansionFrame::Call(call)) => call.clone(),
                        _ => edit.clone(),
                    },
                });
                break;
            }
        }
    }
    (sample, coverage)
}

fn select(mut sites: Vec<Site>, mut seed: u64) -> Vec<Site> {
    sites.sort_by(|a, b| {
        (&a.kind, &a.edit.path, a.edit.range.start, a.edit.range.end).cmp(&(
            &b.kind,
            &b.edit.path,
            b.edit.range.start,
            b.edit.range.end,
        ))
    });
    sites.dedup_by(|a, b| a.kind == b.kind && a.edit == b.edit);
    sites
        .chunk_by(|a, b| a.kind == b.kind)
        .map(|group| {
            let index = draw(&mut seed, group.len());
            group[index].clone()
        })
        .collect()
}

#[cfg(test)]
fn project(db: &Database, files: Vec<File>) -> Project {
    Project::builder("src/mod.pdx".into(), files, pdx_rules::bundled())
        .complete(true)
        .new(db)
}

fn select_references(db: &Database, p: Project, seed: u64) -> Vec<(&'static str, Vec<Site>)> {
    let mut families = BTreeMap::new();
    for site in references(db, p) {
        let Mutation::Reference(reference) = &site.mutation else {
            unreachable!()
        };
        let family = match reference {
            ReferenceFamily::ScriptedVariable => "scripted-variable",
            ReferenceFamily::FileName => "file-name",
            ReferenceFamily::Localization => "localization",
            ReferenceFamily::Value => "flag-reader",
            ReferenceFamily::ScriptedName { .. } => "scripted-name",
            ReferenceFamily::EventTarget => "event-target",
            ReferenceFamily::ComplexEnum => "complex-enum",
            ReferenceFamily::Definition
                if matches!(site.kind.as_str(), "scripted_trigger" | "scripted_effect") =>
            {
                "scripted-call"
            }
            ReferenceFamily::Definition if site.kind.split('.').next() == Some("sprite") => {
                "sprite-name"
            }
            ReferenceFamily::Definition if site.kind == "sound_effect" => "sound-effect-name",
            ReferenceFamily::Definition if site.kind == "model_entity" => "entity-name",
            ReferenceFamily::Definition => "reference",
            ReferenceFamily::ValueSetter
            | ReferenceFamily::ScriptedSetter { .. }
            | ReferenceFamily::ScriptedVariableDeclaration => continue,
        };
        families.entry(family).or_insert_with(Vec::new).push(site);
    }
    // Release the unselected references before collecting scopes or building
    // a second engine. Each family still starts from the original seed.
    families
        .into_iter()
        .map(|(family, sites)| (family, select(sites, seed)))
        .collect()
}

pub(super) fn run(input: &Input, seed: u64, db: &mut Database, p: Project, report: Report) -> bool {
    let start = Instant::now();
    let mut checks = Checks::new(db, p, input.id, report);
    let families = select_references(checks.db, p, seed);
    let mut passed = true;
    let scope_start = Instant::now();
    let (sites, coverage) = scopes(checks.db, p, seed);
    for Coverage {
        category,
        known,
        total,
    } in coverage
    {
        if !sites.iter().any(|site| site.kind == category) {
            checks.report.line(format!(
                "Scope {} {category} | no eligible mutation",
                input.id
            ));
            passed = false;
        }
        let subject = if category == "value" {
            "result"
        } else {
            "THIS"
        };
        checks.report.line(format!(
            "Scope {} {category} | known {subject} {known}/{total} ({:.2}%)",
            input.id,
            100.0 * known as f64 / total.max(1) as f64
        ));
    }
    let (scripts, ordinary): (Vec<_>, Vec<_>) = sites
        .into_iter()
        .partition(|s| s.kind.starts_with("scripted_"));
    let (values, keys) = ordinary.into_iter().partition(|s| s.kind == "value");
    let selected = [
        ("scope", keys),
        ("scope-value", values),
        ("scripted-scope", scripts),
    ]
    .into_iter()
    .chain(families)
    .collect::<Vec<_>>();
    let count: usize = selected.iter().map(|(_, sites)| sites.len()).sum();
    passed &= checks.run(scope_start, &selected);
    checks.report.line(format!(
        "Mutations {} | {count} | seed {seed} | {:.3}s",
        input.id,
        start.elapsed().as_secs_f64()
    ));
    passed
}

fn unused_suffix<'a>(ids: impl Iterator<Item = &'a String> + Clone) -> String {
    let mut suffix = "_pdx_missing".to_owned();
    while ids.clone().any(|id| {
        id.as_bytes()[id.len().saturating_sub(suffix.len())..]
            .eq_ignore_ascii_case(suffix.as_bytes())
    }) {
        suffix.push('x');
    }
    suffix
}

fn file_suffix(db: &Database, p: Project) -> String {
    let mut suffix = "_pdx_missing".to_owned();
    for path in std::iter::once(p.inventory(db))
        .chain(p.libraries(db).map(|f| &f.inventory))
        .flat_map(|files| files.paths())
    {
        let path = path.to_ascii_lowercase();
        while path.contains(&suffix) {
            suffix.push('x');
        }
    }
    suffix
}

fn reference_suffix(db: &Database, p: Project) -> String {
    let local = definitions(db, p).index.values().flat_map(|ids| ids.keys());
    let external = p
        .libraries(db)
        .flat_map(|facts| facts.ids.values())
        .flat_map(|ids| ids.keys());
    let members = std::iter::once(&definitions(db, p).enum_members)
        .chain(p.libraries(db).map(|f| &f.enum_members))
        .flat_map(|m| m.values().flatten());
    let values = std::iter::once(pdx_analysis::value_sets(db, p))
        .chain(p.libraries(db).map(|f| &f.values))
        .flat_map(|sets| sets.values().flatten());
    let keys = std::iter::once(pdx_analysis::localization(db, p))
        .chain(p.libraries(db).map(|f| f.localization.as_ref()))
        .flat_map(|l| l.usable.keys().chain(l.incomplete.keys()));
    let variables = pdx_analysis::scripted_variable_names(db, p);
    unused_suffix(
        local
            .chain(external)
            .chain(members)
            .chain(values)
            .chain(keys)
            .chain(variables),
    )
}

struct Checks<'a> {
    db: &'a mut Database,
    project: Project,
    input: &'a str,
    report: Report,
    before: Vec<Diagnostic>,
    reference_suffix: String,
    file_suffix: String,
}

// Keep restoration tied to the lifetime of the edit, including unwinding
// from a failed query. The fresh checker owns independent file contents.
struct Edit<'a> {
    db: &'a mut Database,
    file: File,
    original: Arc<str>,
}

impl<'a> Edit<'a> {
    fn apply(db: &'a mut Database, file: File, text: Arc<str>) -> Self {
        let original = file.set_text(db).to(text);
        Self { db, file, original }
    }
}

impl Drop for Edit<'_> {
    fn drop(&mut self) {
        self.file.set_text(self.db).to(self.original.clone());
    }
}

impl<'a> Checks<'a> {
    fn new(db: &'a mut Database, project: Project, input: &'a str, report: Report) -> Self {
        // Every edit is undone. Capture the unmodified input once, before
        // any family can leave an edited revision in the query cache.
        let before = diagnostics(db, project).to_vec();
        let reference_suffix = reference_suffix(db, project);
        let file_suffix = file_suffix(db, project);
        Self {
            db,
            project,
            input,
            report,
            before,
            reference_suffix,
            file_suffix,
        }
    }

    fn run(&mut self, scope_start: Instant, families: &[(&str, Vec<Site>)]) -> bool {
        let first: Vec<_> = families
            .iter()
            .filter_map(|(_, sites)| sites.first())
            .map(|site| self.change(site))
            .collect();
        // Copy just the unedited inputs once. Build one fresh database at a
        // time, even when there are many single-edit families.
        let fresh = fresh_checker(self.db, self.project);

        thread::scope(|scope| {
            let (send_fresh, verification) = mpsc::sync_channel(4);
            let verifier = scope.spawn(move || {
                for (file, text) in first {
                    let start = Instant::now();
                    let rebuilt = fresh(file, text);
                    if send_fresh.send((start, rebuilt)).is_err() {
                        break;
                    }
                }
            });

            let input = self.input;
            let report = self.report.clone();
            let (send, receive) = mpsc::channel();
            let editor = scope.spawn(move || {
                for (family, sites) in families {
                    for (i, site) in sites.iter().enumerate() {
                        let start = Instant::now();
                        let outcome = self.edit(family, site, i == 0);
                        if send.send((start, outcome)).is_err() {
                            return;
                        }
                    }
                }
            });

            // Closing both receivers before joining also releases a worker
            // waiting to send when the other check failed.
            let result =
                report_outcomes(input, &report, scope_start, families, receive, verification);
            match (editor.join(), verifier.join()) {
                (Ok(()), Ok(())) => result.unwrap_or(false),
                (Err(error), _) | (_, Err(error)) => std::panic::resume_unwind(error),
            }
        })
    }

    fn change(&self, site: &Site) -> (File, Arc<str>) {
        let file = *self
            .project
            .files(self.db)
            .iter()
            .find(|f| f.path(self.db) == &site.edit.path)
            .unwrap();
        let mut changed = file.text(self.db).to_string();
        match &site.mutation {
            Mutation::Reference(ReferenceFamily::FileName) => {
                changed.insert_str(site.edit.range.end, &self.file_suffix)
            }
            Mutation::Reference(_) => {
                changed.insert_str(site.edit.range.end, &self.reference_suffix)
            }
            Mutation::Scope(name) => changed.replace_range(site.edit.range.clone(), name),
        }
        (file, changed.into())
    }

    fn edit(&mut self, family: &str, site: &Site, first: bool) -> Outcome {
        let (file, changed) = self.change(site);
        let changed_len = changed.len();
        let edit = Edit::apply(self.db, file, changed);
        let original = &edit.original;
        let id = &original[site.edit.range.clone()];
        let (code, detail) = match &site.mutation {
            Mutation::Reference(ReferenceFamily::FileName) => (Code::MissingFile, String::new()),
            Mutation::Reference(_) => (Code::UnknownReference, String::new()),
            Mutation::Scope(name) => (Code::ScopeMismatch, format!(" {id} -> {name}")),
        };
        let delta = changed_len as isize - original.len() as isize;
        let after = diagnostics(edit.db, self.project);
        let result = assess(&self.before, after, site, delta, code);
        let expected = first.then(|| after.to_vec());

        let line = 1 + original[..site.edit.range.start].matches('\n').count();
        let path = site.edit.path.to_string_lossy().replace('\\', "/");
        let label = format!(
            "{} {path}:{line} byte {} {family} {}{detail}",
            self.input, site.edit.range.start, site.kind
        );
        Outcome {
            label,
            id: id.to_owned(),
            result,
            expected,
        }
    }
}

struct Outcome {
    label: String,
    id: String,
    result: &'static str,
    expected: Option<Vec<Diagnostic>>,
}

impl Outcome {
    fn report(self, report: &Report, fresh: Option<Vec<Diagnostic>>) -> bool {
        let result = if self.expected == fresh {
            self.result
        } else {
            "fresh engine disagrees"
        };
        let row = format!("{} | {result}", self.label);
        if let Some(ticket) = known_failure(&self.id, &row) {
            report.line(format!("Mutation {row} (known failure {ticket})"));
            true
        } else {
            report.line(format!("Mutation {row}"));
            result == "pass"
        }
    }
}

// Report in seed order without making either worker wait for a group to end.
// The scripted checks can start before the preceding group's last result.
fn report_outcomes(
    input: &str,
    report: &Report,
    scope_start: Instant,
    families: &[(&str, Vec<Site>)],
    edits: mpsc::Receiver<(Instant, Outcome)>,
    fresh: mpsc::Receiver<(Instant, Vec<Diagnostic>)>,
) -> Result<bool, mpsc::RecvError> {
    let mut passed = true;
    for (family, sites) in families {
        let mut first = None;
        for (i, _) in sites.iter().enumerate() {
            let (start, outcome) = edits.recv()?;
            let rebuilt = if i == 0 {
                let (rebuild_start, diagnostics) = fresh.recv()?;
                first = Some(start.min(rebuild_start));
                Some(diagnostics)
            } else {
                None
            };
            passed &= outcome.report(report, rebuilt);
        }
        let (group, elapsed) = match *family {
            "scope-value" => ("Scope", scope_start.elapsed()),
            "scripted-scope" => (
                "Scripted scope",
                first.map(|t| t.elapsed()).unwrap_or_default(),
            ),
            _ => continue,
        };
        report.line(format!(
            "{group} mutations {input} | {:.3}s",
            elapsed.as_secs_f64()
        ));
    }
    Ok(passed)
}

// File text, rules and library facts are immutable. The returned checker
// owns those inputs so the editable database can move on to the next site.
// No query results from that database or a previous rebuild are shared.
fn fresh_checker(db: &Database, p: Project) -> impl Fn(File, Arc<str>) -> Vec<Diagnostic> + use<> {
    let files: Vec<_> = p
        .files(db)
        .iter()
        .map(|&file| (file, file.path(db).clone(), file.text(db).clone()))
        .collect();
    let entry = p.entry(db).clone();
    let rules = p.rules(db).clone();
    let inventory = p.inventory(db).clone();
    let complete = *p.complete(db);
    let ignore_suppressions = *p.ignore_suppressions(db);
    let vanilla = p.vanilla(db).clone();
    let dependencies = p.dependencies(db).clone();
    let external_scripts = p.external_scripts(db).clone();
    let conflicting_scripts = p.conflicting_scripts(db).clone();
    let missing_dependency = *p.missing_dependency(db);
    move |edited, changed| {
        let db = Database::default();
        let files = files
            .iter()
            .map(|(file, path, original)| {
                let text = if *file == edited { &changed } else { original };
                File::new(&db, path.clone(), text.clone())
            })
            .collect();
        let project = Project::builder(entry.clone(), files, rules.clone())
            .inventory(inventory.clone())
            .complete(complete)
            .ignore_suppressions(ignore_suppressions)
            .vanilla(vanilla.clone())
            .dependencies(dependencies.clone())
            .external_scripts(external_scripts.clone())
            .conflicting_scripts(conflicting_scripts.clone())
            .missing_dependency(missing_dependency)
            .new(&db);
        pdx_analysis::parallel_diagnostics(&db, project).to_vec()
    }
}

// Match the original spelling, physical site, family, kind and exact failure.
// A different failure at the same site must still fail the run.
fn known_failure(id: &str, row: &str) -> Option<&'static str> {
    include_str!("../known-mutations.txt")
        .lines()
        .find_map(|line| {
            let (ticket, rest) = line.split_once(' ')?;
            ticket.strip_prefix("PDX-")?.parse::<u64>().ok()?;
            let (name, expected) = rest.split_once(' ')?;
            (id == name && row == expected).then_some(ticket)
        })
}

fn assess(
    before: &[Diagnostic],
    after: &[Diagnostic],
    site: &Site,
    delta: isize,
    code: Code,
) -> &'static str {
    // Shift pre-existing ranges through the edit, including call context.
    let shift = |loc: &mut Location| {
        if loc.path == site.edit.path {
            if loc.range.start >= site.edit.range.end {
                loc.range.start = loc.range.start.checked_add_signed(delta).unwrap();
            }
            if loc.range.end >= site.edit.range.end {
                loc.range.end = loc.range.end.checked_add_signed(delta).unwrap();
            }
        }
    };
    let mut remaining = HashMap::new();
    for mut d in before.iter().cloned() {
        shift(&mut d.location);
        d.related.iter_mut().for_each(shift);
        *remaining.entry(d).or_insert(0usize) += 1;
    }
    let mut new = after.iter().filter(|d| {
        if let Some(n) = remaining.get_mut(*d)
            && *n > 0
        {
            *n -= 1;
            false
        } else {
            true
        }
    });
    let Some(d) = new.next() else {
        return "no new diagnostic";
    };
    if new.next().is_some() {
        return "multiple new diagnostics";
    }
    if d.code != code {
        return "wrong code";
    }
    let mut expected = site.report.clone();
    shift(&mut expected);
    if code == Code::ScopeMismatch {
        let mut key = site.edit.clone();
        shift(&mut key);
        if d.location != expected || (key != expected && !d.related.contains(&key)) {
            return "wrong location";
        }
    } else if d.location != expected && !d.related.contains(&expected) {
        return "wrong location";
    }
    "pass"
}

#[cfg(test)]
mod tests {
    use super::*;
    use pdx_analysis::resolved_references;
    const PATH: &str = "common/technology/probe.txt";

    impl Checks<'_> {
        fn check(&mut self, families: &[(&str, Vec<Site>)]) -> bool {
            self.run(Instant::now(), families)
        }
    }

    fn checks(db: &mut Database, p: Project) -> Checks<'_> {
        Checks::new(db, p, "test", Report::default())
    }

    fn fixture(db: &Database, ids: &str) -> Project {
        let text = format!("tech_a = {{}}\ntech_b = {{ prerequisites = {{ {ids} }} }}");
        project(db, vec![File::new(db, PATH.into(), text.into())])
    }

    #[test]
    fn unwinding_from_a_check_restores_the_original_file() {
        let mut db = Database::default();
        let p = fixture(&db, "tech_a");
        let file = p.files(&db)[0];
        let original = file.text(&db).clone();
        let before = diagnostics(&db, p).to_vec();
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let edit = Edit::apply(&mut db, file, "tech_b =".into());
            diagnostics(edit.db, p);
            panic!("failed after analysis");
        }));
        assert!(result.is_err());
        assert_eq!(file.text(&db), &original);
        assert_eq!(diagnostics(&db, p), &before);
    }

    #[test]
    fn a_failed_worker_preserves_the_original_panic() {
        let mut db = Database::default();
        let p = fixture(&db, "tech_a");
        let valid = references(&db, p).pop().unwrap();
        let mut invalid = valid.clone();
        invalid.edit.range = 0..usize::MAX;
        let mut checks = checks(&mut db, p);
        let mut failure = |sites| {
            let error = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                checks.check(&[("reference", sites)])
            }))
            .unwrap_err();
            if let Some(message) = error.downcast_ref::<&str>() {
                message.to_string()
            } else {
                *error.downcast::<String>().unwrap()
            }
        };
        // First sites are prepared on the calling thread. Later edits run
        // on a worker and must surface the same cause for an invalid range.
        let direct = failure(vec![invalid.clone()]);
        assert_eq!(failure(vec![valid, invalid]), direct);
    }

    #[test]
    fn families_share_the_unchanged_input_even_when_the_first_edit_fails() {
        let mut db = Database::default();
        let source = "tech_a = {} tech_b = { prerequisites = { tech_a } }
            tech_a_PDX_MISSING = {} tech_b_pdx_missingx = {}";
        let file = File::new(&db, PATH.into(), source.into());
        let p = project(&db, vec![file]);
        let sites = references(&db, p);
        assert_eq!(sites.len(), 1);
        let mut misplaced = sites[0].clone();
        misplaced.report.range = 0..6;
        let mut checks = checks(&mut db, p);
        assert_eq!(checks.reference_suffix, "_pdx_missingxx");
        assert!(!checks.check(&[
            ("first", vec![misplaced]),
            ("empty", vec![]),
            ("second", sites.clone()),
        ]));
        assert!(checks.check(&[("second", sites)]));
        assert_eq!(file.text(&db).as_ref(), source);
    }

    #[test]
    fn only_the_first_edit_requires_a_matching_fresh_report() {
        let mut db = Database::default();
        let p = fixture(&db, "tech_a tech_a");
        let sites = references(&db, p);
        assert_eq!(sites.len(), 2);
        let mut checks = checks(&mut db, p);
        let first = checks.edit("reference", &sites[0], true);
        let second = checks.edit("reference", &sites[1], false);
        assert_eq!(first.result, "pass");
        assert!(!first.report(&Report::default(), Some(Vec::new())));
        assert!(second.report(&Report::default(), None));
    }

    #[test]
    fn inline_scope_edits_report_the_call_and_the_changed_key() {
        let mut db = Database::default();
        let caller = File::new(&db, "events/test.txt".into(),
            "country_event = { id = test.1 is_triggered_only = yes hide_window = yes trigger = { inline_script = probe } }".into());
        let script = File::new(
            &db,
            "common/inline_scripts/probe.txt".into(),
            "is_ai = no".into(),
        );
        let p = project(&db, vec![caller, script]);
        let (sites, _) = scopes(&db, p, 81);
        assert_eq!(sites.len(), 1);
        assert_eq!(&sites[0].edit.path, script.path(&db));
        assert_eq!(&sites[0].report.path, caller.path(&db));
        assert!(checks(&mut db, p).check(&[("scope", sites)]));
    }

    #[test]
    fn a_replacement_must_preserve_the_scope_of_nested_checks() {
        let rules = pdx_rules::Rules::load(&[(
            "test.cwt",
            r#"
            ## scopes = any
            alias[effect:else_if] = { limit = bool }
            ## scopes = country
            ## push_scope = leader
            alias[effect:every_envoy] = { limit = bool }
        "#,
        )])
        .unwrap();
        let effects = &rules.aliases["effect"];
        assert!(!same_form(
            &effects["else_if"][0],
            &effects["every_envoy"][0]
        ));
    }

    #[test]
    fn known_value_with_unknown_this_requires_an_unrestricted_link() {
        let rules = pdx_rules::Rules::load(&[(
            "test.cwt",
            r#"
            types = { type[test] = { path = game/common/test } }
            scopes = { country = {} ship = {} planet = {} }
            links = {
                owner = { input_scopes = ship output_scope = country }
                restricted = { input_scopes = ship output_scope = planet }
                anywhere = { input_scopes = all output_scope = planet }
            }
            test = { target = scope[country] }
        "#,
        )])
        .unwrap();
        let mut db = Database::default();
        let file = File::new(
            &db,
            "mod.pdx".into(),
            "a: test = { target = prev.owner }".into(),
        );
        let p = Project::new(&db, "mod.pdx".into(), vec![file], rules.into());
        let (sites, _) = scopes(&db, p, 81);
        assert_eq!(sites.len(), 1);
        assert_eq!(sites[0].mutation, Mutation::Scope("anywhere".into()));
        assert!(checks(&mut db, p).check(&[("scope-value", sites)]));
    }

    #[test]
    fn seeded_scope_edits_require_the_checker_and_restore_the_source() {
        fn rules(check_scopes: bool) -> std::sync::Arc<pdx_rules::Rules> {
            let source = r#"
                types = { type[test] = { path = game/common/test } }
                ## scopes = country
                alias[trigger:unique] = int
                ## scopes = country
                alias[trigger:country_only] = bool
                ## scopes = planet
                alias[trigger:land] = bool
                ## scopes = ship
                alias[trigger:sea] = bool
                ## scopes = country
                alias[effect:act] = bool
                ## scopes = planet
                alias[effect:planet_only] = bool
                test = {
                    unknown = { alias_name[trigger] = alias_match_left[trigger] }
                    ## push_scope = country
                    potential = { alias_name[trigger] = alias_match_left[trigger] }
                    ## push_scope = country
                    immediate = { alias_name[effect] = alias_match_left[effect] }
                }
            "#;
            let mut rules = pdx_rules::Rules::load(&[("test.cwt", source)]).unwrap();
            if !check_scopes {
                for rule in rules
                    .aliases
                    .values_mut()
                    .flat_map(|names| names.values_mut().flatten())
                {
                    rule.options.retain(|o| !matches!(o, RuleOption::Scopes(_)));
                }
            }
            rules.into()
        }
        let mut db = Database::default();
        let source = "a: test = { unknown = { country_only = yes } potential = { unique = 1 country_only = no } immediate = { act = yes } }";
        let file = File::new(&db, "mod.pdx".into(), source.into());
        let p = Project::new(&db, "mod.pdx".into(), vec![file], rules(true));
        let (sites, coverage) = scopes(&db, p, 81);
        assert_eq!(
            coverage
                .iter()
                .map(|c| (c.category, c.known, c.total))
                .collect::<Vec<_>>(),
            [("trigger", 2, 3), ("effect", 1, 1), ("value", 0, 0)]
        );
        assert_eq!(sites, scopes(&db, p, 81).0);
        assert_eq!(sites.len(), 2);
        assert_eq!(
            sites[0].edit.range.start,
            source.rfind("country_only").unwrap()
        );
        assert!(matches!(&sites[0].mutation,Mutation::Scope(name) if name=="land" || name=="sea"));
        assert_eq!(sites[1].mutation, Mutation::Scope("planet_only".into()));
        assert!(checks(&mut db, p).check(&[("scope", sites.clone())]));
        assert_eq!(&**file.text(&db), source);
        p.set_rules(&mut db).to(rules(false));
        assert!(!checks(&mut db, p).check(&[("scope", sites)]));
    }

    #[test]
    fn shared_inline_arguments_are_not_single_enum_edits() {
        let db = Database::default();
        let files = [
            ("common/job_tags/tags.txt", "food minerals"),
            (
                "common/pop_jobs/test.txt",
                "inline_script = { script = jobs tag = food }",
            ),
            (
                "common/inline_scripts/jobs.txt",
                "a = { tags = { $tag$ minerals } } b = { tags = { $tag$ } }",
            ),
        ]
        .into_iter()
        .map(|(path, text)| File::new(&db, path.into(), text.into()))
        .collect();
        let p = project(&db, files);
        assert_eq!(resolved_references(&db, p).len(), 3);
        let sites = references(&db, p);
        assert_eq!(sites.len(), 1);
        assert_eq!(sites[0].kind, "job_tag");
        assert_eq!(
            sites[0].edit.path.to_str(),
            Some("common/inline_scripts/jobs.txt")
        );
    }

    #[test]
    fn an_argument_that_declares_or_repeats_a_definition_is_not_sampled() {
        let db = Database::default();
        for body in [
            "$target$ = { } tech_c = { prerequisites = { $target$ } }",
            "tech_c = { prerequisites = { $target$ } } tech_d = { prerequisites = { $target$ } }",
        ] {
            let caller = "tech_a = {} inline_script = { script = make target = tech_a }";
            let file = File::new(&db, PATH.into(), caller.into());
            let script = File::new(&db, "common/inline_scripts/make.txt".into(), body.into());
            let p = project(&db, vec![file, script]);
            assert!(!resolved_references(&db, p).is_empty());
            assert_eq!(references(&db, p), []);
        }
    }

    #[test]
    fn an_argument_used_as_a_tag_and_a_resource_only_keeps_the_resource_sample() {
        let db = Database::default();
        let rules = pdx_rules::Rules::load(&[("test.cwt", r#"
            types = { type[resource] = { path = "game/common/resources" } type[job] = { path = "game/common/jobs" } }
            enums = { complex_enum[tag] = { path = "game/common/tags" start_from_root = yes name = { enum_name } } }
            job = { tag = enum[tag] production = <resource> }
        "#)]).unwrap();
        let files = [
            ("common/resources/test.txt", "unity = {}"),
            ("common/tags/test.txt", "unity"),
            (
                "common/jobs/test.txt",
                "a = { inline_script = { script = job value = unity } }",
            ),
            (
                "common/inline_scripts/job.txt",
                "tag = $value$ production = $value$",
            ),
        ]
        .into_iter()
        .map(|(path, text)| File::new(&db, path.into(), text.into()))
        .collect();
        let p = Project::builder("src/mod.pdx".into(), files, rules.into())
            .complete(true)
            .new(&db);
        assert_eq!(resolved_references(&db, p).len(), 2);
        let sites = references(&db, p);
        assert_eq!(sites.len(), 1);
        assert_eq!(sites[0].kind, "resource");
    }

    #[test]
    fn an_inline_argument_shared_by_a_setter_and_reader_is_not_isolated() {
        let db = Database::default();
        let rules = pdx_rules::Rules::load(&[(
            "test.cwt",
            r#"
            types = { type[job] = { path = "game/common/jobs" } }
            job = { read = value[country_flag] set = value_set[country_flag] }
        "#,
        )])
        .unwrap();
        let files = [
            (
                "common/jobs/test.txt",
                "a = { inline_script = { script = job flag = orb } }",
            ),
            (
                "common/inline_scripts/job.txt",
                "set = $flag$ read = $flag$",
            ),
        ]
        .into_iter()
        .map(|(path, text)| File::new(&db, path.into(), text.into()))
        .collect();
        let p = Project::builder("src/mod.pdx".into(), files, rules.into())
            .complete(true)
            .new(&db);
        assert_eq!(resolved_references(&db, p).len(), 1);
        assert!(references(&db, p).is_empty());
    }

    #[test]
    fn an_argument_embedded_in_a_flag_is_not_an_isolated_definition_edit() {
        let db = Database::default();
        let rules=pdx_rules::Rules::load(&[("test.cwt",r#"
            types = { type[relic] = { path = "game/common/relics" } type[job] = { path = "game/common/jobs" } }
            job = { read = value[country_flag] set = value_set[country_flag] key = <relic> }
        "#)]).unwrap();
        let files = [
            ("common/relics/test.txt", "orb = {}"),
            (
                "common/jobs/test.txt",
                "a = { set = selected_orb inline_script = { script = outer relic = orb } }",
            ),
            (
                "common/inline_scripts/outer.txt",
                "inline_script = { script = job item = $relic$ }",
            ),
            (
                "common/inline_scripts/job.txt",
                "key = $item$ read = selected_$item$",
            ),
        ]
        .into_iter()
        .map(|(path, text)| File::new(&db, path.into(), text.into()))
        .collect();
        let p = Project::builder("src/mod.pdx".into(), files, rules.into())
            .complete(true)
            .new(&db);
        assert_eq!(resolved_references(&db, p).len(), 2);
        assert!(references(&db, p).is_empty());
    }

    #[test]
    fn a_scripted_name_edit_must_not_change_an_inline_command() {
        let db = Database::default();
        let files = [
            ("common/scripted_triggers/test.txt", "probe = { has_technology = tech_$N$ } probe_a = { is_ai = yes }"),
            ("common/technology/test.txt", "tech_a = {} tech_b = {}"),
            ("common/inline_scripts/check.txt", "probe = { N = $ID$ } probe_$ID$ = yes"),
            ("events/test.txt", "country_event = { id = test.1 is_triggered_only = yes hide_window = yes trigger = { inline_script = { script = check ID = a } probe = { N = b } } }"),
        ].into_iter().map(|(path, text)| File::new(&db, path.into(), text.into())).collect();
        let p = project(&db, files);
        let sites = references(&db, p);
        let edits: Vec<_> = sites
            .iter()
            .filter_map(|site| match &site.mutation {
                Mutation::Reference(ReferenceFamily::ScriptedName { argument }) => {
                    Some(argument.as_str())
                }
                _ => None,
            })
            .collect();
        assert_eq!(edits, ["b"], "{sites:?}");
    }

    #[test]
    fn an_edit_must_preserve_the_call_and_all_inputs_of_a_setter() {
        let db = Database::default();
        let source = r#"
            mark: scripted_effect = {
                set_country_flag = chosen_$PREFIX$_$ID$
                remove_country_flag = old_$ID$
            }
            run: scripted_effect = {
                set_country_flag = old_a
                "mark" = { PREFIX = prefix ID = a }
            }
            check: scripted_trigger = { has_country_flag = chosen_prefix_a }
        "#;
        let file = File::new(&db, "src/mod.pdx".into(), source.into());
        let p = project(&db, vec![file]);
        assert!(diagnostics(&db, p).is_empty(), "{:?}", diagnostics(&db, p));
        let sites = references(&db, p);
        assert_eq!(sites.len(), 1, "{sites:?}");
        assert_eq!(&source[sites[0].edit.range.clone()], "chosen_prefix_a");
    }

    #[test]
    fn a_scope_mutation_must_preserve_the_script_name_templates() {
        let mut db = Database::default();
        let body = r#"
            valid: scripted_effect = { set_country_flag = x set_global_flag = flag_$ID$ }
            at_sea: scripted_effect = { set_ship_flag = x set_global_flag = other_$ID$ }
        "#;
        let caller = "country_event = { id = test.1 hide_window = yes is_triggered_only = yes immediate = { valid = { ID = a } } }";
        let file = File::new(&db, "events/test.txt".into(), caller.into());
        let definitions = File::new(&db, "src/mod.pdx".into(), body.into());
        let p = project(&db, vec![file, definitions]);
        let sample = |db: &Database| {
            scopes(db, p, 81)
                .0
                .into_iter()
                .filter(|s| s.kind == "scripted_effect")
                .count()
        };
        assert_eq!(sample(&db), 0);
        definitions
            .set_text(&mut db)
            .to(body.replace("other_", "flag_").into());
        assert_eq!(sample(&db), 1);
    }

    #[test]
    fn event_target_mutations_preserve_the_save_prefix_and_chain() {
        let mut db = Database::default();
        let source = "on_game_start_country: on_action = { events = { probe.1 } }
        country_event: event = { id = probe.1 hide_window = yes is_triggered_only = yes
            immediate = { capital_scope = { save_event_target_as = probe }
                if = { limit = { exists = event_target:probe.owner } }
            }
        }";
        let file = File::new(&db, "src/mod.pdx".into(), source.into());
        let p = project(&db, vec![file]);
        let sites: Vec<_> = references(&db, p)
            .into_iter()
            .filter(|s| s.kind == "event_target")
            .collect();
        assert_eq!(sites.len(), 1);
        assert_eq!(
            sites[0].mutation,
            Mutation::Reference(ReferenceFamily::EventTarget)
        );
        assert_eq!(sites[0].edit.range.start, source.rfind("probe").unwrap());
        assert_eq!(&source[sites[0].edit.range.clone()], "probe");
        assert!(checks(&mut db, p).check(&[("event-target", sites)]));
    }

    #[test]
    fn flag_mutations_edit_only_the_readers_name_before_the_scope() {
        let mut db = Database::default();
        let source = "a: scripted_effect = { set_country_flag = foo_@root set_country_flag = foo__pdx_missing } b: scripted_trigger = { has_country_flag = foo_@prev }";
        let file = File::new(&db, "src/mod.pdx".into(), source.into());
        let p = project(&db, vec![file]);
        let sites = references(&db, p);
        assert_eq!(sites.len(), 1);
        assert_eq!(
            sites[0].mutation,
            Mutation::Reference(ReferenceFamily::Value)
        );
        assert_eq!(sites[0].edit.range.start, source.rfind("foo_").unwrap());
        assert_eq!(&source[sites[0].edit.range.clone()], "foo_");
        assert!(checks(&mut db, p).check(&[("flag-reader", sites)]));
    }

    #[test]
    fn scripted_variable_mutations_preserve_prefixes_math_and_forwarded_arguments() {
        let mut db = Database::default();
        let source = "@level = 2 @level_pdx_missing = 9
            tech = { cost = @level weight = @[level * 4 + level]
                     inline_script = { script = outer N = @level } }";
        let files = [
            (PATH, source),
            (
                "common/inline_scripts/outer.txt",
                "inline_script = { script = inner X = $N$ }",
            ),
            ("common/inline_scripts/inner.txt", "levels = $X$"),
        ]
        .map(|(path, text)| File::new(&db, path.into(), text.into()));
        let p = project(&db, files.to_vec());
        let sites = references(&db, p);
        assert_eq!(sites.len(), 4, "{sites:?}");
        for site in &sites {
            assert_eq!(site.kind, "scripted_variable");
            assert_eq!(
                site.mutation,
                Mutation::Reference(ReferenceFamily::ScriptedVariable)
            );
            assert_eq!(site.edit.path, *files[0].path(&db));
            assert_eq!(&source[site.edit.range.clone()], "level");
        }
        assert_eq!(
            sites[0].edit.range.start,
            source.find("cost = @level").unwrap() + "cost = @".len()
        );
        assert_eq!(
            sites[1].edit.range.start,
            source.find("[level").unwrap() + 1
        );
        assert_eq!(sites[3].edit.range.start, source.rfind("level").unwrap());
        assert_eq!(sites[3].report.path, *files[2].path(&db));
        assert!(checks(&mut db, p).check(&[("scripted-variable", sites)]));
        assert_eq!(files[0].text(&db).as_ref(), source);
    }

    #[test]
    fn a_variable_argument_used_twice_is_not_an_isolated_mutation() {
        let db = Database::default();
        let files = [
            (
                PATH,
                "@level = 2 tech = { inline_script = { script = levels N = level } }",
            ),
            (
                "common/inline_scripts/levels.txt",
                "cost = @$N$ weight = @[$N$ * 2]",
            ),
        ]
        .map(|(path, text)| File::new(&db, path.into(), text.into()));
        let p = project(&db, files.to_vec());
        assert_eq!(resolved_references(&db, p).len(), 2);
        assert!(references(&db, p).is_empty());
    }

    #[test]
    fn a_variable_argument_shared_with_its_declaration_cannot_be_mutated() {
        let db = Database::default();
        let files = [
            (
                PATH,
                "tech = { inline_script = { script = levels N = level } }",
            ),
            ("common/inline_scripts/levels.txt", "@$N$ = 2 cost = @$N$"),
        ]
        .map(|(path, text)| File::new(&db, path.into(), text.into()));
        let p = project(&db, files.to_vec());
        assert_eq!(resolved_references(&db, p).len(), 1);
        assert!(references(&db, p).is_empty());
    }

    #[test]
    fn a_variable_argument_used_in_a_longer_name_is_not_an_isolated_edit() {
        let db = Database::default();
        // The game inserts the value of @level, so $X$_extra names no variable.
        for (argument, script, resolved) in [
            ("level", "cost = @$X$ weight = @other_$X$", 2),
            ("@level", "cost = $X$ weight = $X$_extra", 1),
        ] {
            for target in ["outer", "fields"] {
                let source = format!(
                    "@level = 2 @other_level = 3 @level_extra = 4
                    tech = {{ inline_script = {{ script = {target} X = {argument} }} }}"
                );
                let files = [
                    (PATH, source.as_str()),
                    (
                        "common/inline_scripts/outer.txt",
                        "inline_script = { script = fields X = $X$ }",
                    ),
                    ("common/inline_scripts/fields.txt", script),
                ]
                .map(|(path, text)| File::new(&db, path.into(), text.into()));
                let p = project(&db, files.to_vec());
                assert_eq!(resolved_references(&db, p).len(), resolved);
                let isolated = usize::from(resolved == 1);
                assert_eq!(references(&db, p).len(), isolated, "{source}");
            }
        }
    }

    #[test]
    fn scripted_scope_replacements_must_preserve_conditional_checks() {
        let mut db = Database::default();
        let body = r#"
            valid: scripted_trigger = {
                is_ai = yes
                [[FLAG] is_ai = $X$ ]
                [[!FLAG] has_technology = $X$ ]
            }
            at_sea: scripted_trigger = {
                has_ship_flag = x
                [[!FLAG] is_ai = $X$ ]
                [[FLAG] has_technology = $X$ ]
            }
        "#;
        let caller = r#"
            country_event = { id = test.1 hide_window = yes is_triggered_only = yes
                trigger = { valid = { FLAG = yes X = yes } }
            }
        "#;
        let file = File::new(&db, "events/test.txt".into(), caller.into());
        let definitions = File::new(&db, "src/mod.pdx".into(), body.into());
        let p = project(&db, vec![file, definitions]);
        let sample = |db: &Database| {
            scopes(db, p, 81)
                .0
                .into_iter()
                .filter(|s| s.kind == "scripted_trigger")
                .collect::<Vec<_>>()
        };
        let scripts = &pdx_analysis::script_signatures(&db, p)["scripted_trigger"];
        assert_eq!(scripts["valid"].parameters, scripts["at_sea"].parameters);
        assert!(sample(&db).is_empty());
        let same_checks = body
            .replace("[[!FLAG] is_ai", "[[FLAG] is_ai")
            .replace("[[FLAG] has_technology", "[[!FLAG] has_technology");
        definitions.set_text(&mut db).to(same_checks.into());
        let sites = sample(&db);
        assert_eq!(sites.len(), 1);
        assert!(checks(&mut db, p).check(&[("scripted-scope", sites)]));
    }

    #[test]
    fn scripted_scope_edits_require_incompatible_signatures_and_restore_the_call() {
        let mut db = Database::default();
        let body = r#"
            valid: scripted_trigger = { is_ai = yes }
            at_sea: scripted_trigger = { has_ship_flag = x }
            needs_argument: scripted_trigger = { has_ship_flag = $FLAG$ }
            mark: scripted_effect = { set_country_flag = x }
            mark_ship: scripted_effect = { set_ship_flag = x }
        "#;
        let caller = r#"
            country_event = { id = test.1 hide_window = yes is_triggered_only = yes
                trigger = { valid = no }
                immediate = { mark = yes }
            }
        "#;
        let file = File::new(&db, "events/test.txt".into(), caller.into());
        let definitions = File::new(&db, "src/mod.pdx".into(), body.into());
        let p = project(&db, vec![file, definitions]);
        let sample = |db: &Database| {
            scopes(db, p, 81)
                .0
                .into_iter()
                .filter(|s| s.kind.starts_with("scripted_"))
                .collect::<Vec<_>>()
        };
        let sites = sample(&db);
        assert_eq!(sites, sample(&db));
        assert_eq!(sites.len(), 2);
        assert_eq!(sites[0].mutation, Mutation::Scope("at_sea".into()));
        assert_eq!(sites[1].mutation, Mutation::Scope("mark_ship".into()));
        assert!(checks(&mut db, p).check(&[("scripted-scope", sites.clone())]));
        assert_eq!(file.text(&db).as_ref(), caller);

        definitions
            .set_text(&mut db)
            .to(body.replace("ship_flag", "country_flag").into());
        assert!(sample(&db).is_empty());
        assert!(!checks(&mut db, p).check(&[("scripted-scope", sites)]));
        assert_eq!(file.text(&db).as_ref(), caller);
    }

    #[test]
    fn scripted_calls_mutate_the_key_in_each_category() {
        let mut db = Database::default();
        let source = "test_call: scripted_trigger = { test_call = yes }
                      test_call: scripted_effect = { test_call = { arg = yes } }";
        let file = File::new(&db, "src/mod.pdx".into(), source.into());
        let p = project(&db, vec![file]);
        let sites = select(references(&db, p), 81);
        assert_eq!(sites.len(), 2);
        assert_eq!(sites[0].kind, "scripted_effect");
        assert_eq!(sites[1].kind, "scripted_trigger");
        assert!(checks(&mut db, p).check(&[("scripted-call", sites)]));
        assert_eq!(file.text(&db).as_ref(), source);
    }

    #[test]
    fn selection_is_independent_of_discovery_order() {
        let db = Database::default();
        let p = fixture(&db, "tech_a tech_b tech_a");
        let mut sites = references(&db, p);
        assert_eq!(sites.len(), 3);
        let first = select(references(&db, p), 81);
        sites.reverse();
        assert_eq!(first, select(sites, 81));
        assert_eq!(first.len(), 1);
        assert_ne!(first, select(references(&db, p), 82));
    }

    #[test]
    fn detects_silent_misplaced_and_multiple_diagnostics() {
        let db = Database::default();
        let p = fixture(&db, "tech_a tech_b");
        let site = references(&db, p).remove(0);
        let before = diagnostics(&db, p);
        for (ids, expected) in [
            ("tech_a tech_b", "no new diagnostic"),
            ("tech_a tech_x", "wrong location"),
            ("tech_x tech_y", "multiple new diagnostics"),
            ("tech_x tech_b", "pass"),
        ] {
            let changed = fixture(&db, ids);
            assert_eq!(
                assess(
                    before,
                    diagnostics(&db, changed),
                    &site,
                    0,
                    Code::UnknownReference
                ),
                expected
            );
        }
    }

    #[test]
    fn disabling_reference_checks_after_collection_fails_the_run() {
        let mut db = Database::default();
        let p = fixture(&db, "tech_a");
        let sites = references(&db, p);
        assert_eq!(sites.len(), 1);
        p.set_complete(&mut db).to(false);
        assert!(!checks(&mut db, p).check(&[("reference", sites)]));
    }

    #[test]
    fn edits_inline_literals_and_call_arguments_and_restores_both() {
        let mut db = Database::default();
        let caller = "tech_a = {} tech_b = { inline_script = { script = req other = tech_a target = tech_a } }";
        let body = "prerequisites = { tech_b $target$ }";
        let file = File::new(&db, PATH.into(), caller.into());
        let script = File::new(&db, "common/inline_scripts/req.txt".into(), body.into());
        let p = project(&db, vec![file, script]);
        let sites = references(&db, p);
        assert_eq!(sites.len(), 2);
        assert_eq!(sites[0].edit.path, script.path(&db).clone());
        assert_eq!(sites[1].edit.path, file.path(&db).clone());
        assert!(checks(&mut db, p).check(&[("reference", sites)]));
        assert_eq!(&**file.text(&db), caller);
        assert_eq!(&**script.text(&db), body);
    }
}

#[test]
fn known_failures_are_specific_to_one_id_site_and_result() {
    let row = "2178603631 common/technology/z_aot_megastructures_tech.txt:798 byte 22531 reference scripted_modifier | no new diagnostic";
    assert_eq!(
        known_failure("deep_space_enigmatic_fortress_limit_add", row),
        Some("PDX-116")
    );
    assert_eq!(known_failure("another", row), None);
    assert_eq!(
        known_failure(
            "deep_space_enigmatic_fortress_limit_add",
            &row.replace("22531", "22532")
        ),
        None
    );
    assert_eq!(
        known_failure(
            "deep_space_enigmatic_fortress_limit_add",
            &row.replace("no new diagnostic", "multiple new diagnostics")
        ),
        None
    );
}
