use super::Input;
use pdx_analysis::{
    Code, Database, Diagnostic, ExpansionFrame, File, Location, Project, ReferenceFamily, Setter,
    definitions, diagnostics, mutation_sites,
};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    ops::Range,
    path::PathBuf,
    time::Instant,
};

#[derive(Clone, Debug, PartialEq, Eq)]
struct Site {
    family: ReferenceFamily,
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
            let report = reference.origin.source;
            let mut edit = report.clone();
            // Follow forwarded parameters back through nested calls. Only
            // mutate IDs with a contiguous spelling in a physical file.
            let frames = &reference.origin.expansion;
            for (i, frame) in frames.iter().enumerate().rev() {
                let spelling = files[&edit.path].get(edit.range.clone())?;
                if spelling == reference.id {
                    break;
                }
                let ExpansionFrame::Call(call) = frame else {
                    return None;
                };
                let parameter = spelling
                    .strip_prefix('$')
                    .and_then(|s| s.strip_suffix('$'))
                    .filter(|s| !s.contains('$'));
                // An argument can also build part of a flag or variable name.
                // Editing it would then change several references.
                if matches!(
                    reference.family,
                    ReferenceFamily::Value
                        | ReferenceFamily::ValueSetter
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
                edit = argument_location(&files, call, parameter?, Some(&reference.id))?;
            }
            if files[&edit.path].get(edit.range.clone())? != reference.id {
                return None;
            }
            Some(Site {
                family: reference.family,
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
    for site in &sites {
        *uses.entry(site.edit.clone()).or_insert(0usize) += 1;
        if site.family == ReferenceFamily::Definition {
            definition_uses
                .entry(site.edit.clone())
                .or_insert_with(HashSet::new)
                .insert((site.report.path.clone(), site.report.range.clone()));
        }
    }
    sites.retain(|site| {
        !site.family.is_declaration()
            && !embedded.get(&site.edit.path).is_some_and(|spans| {
                spans
                    .iter()
                    .any(|r| r.start < site.edit.range.end && site.edit.range.start < r.end)
            })
            && match site.family {
                ReferenceFamily::Definition => definition_uses[&site.edit].len() == 1,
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
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let index = ((seed as u128 * group.len() as u128) >> 64) as usize;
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

pub(super) fn run(input: &Input, seed: u64, db: &mut Database, p: Project) -> bool {
    let start = Instant::now();
    // Seed each family separately so that adding one preserves the other samples.
    let mut families = BTreeMap::new();
    for site in references(db, p) {
        let family = match site.family {
            ReferenceFamily::ScriptedVariable => "scripted-variable",
            ReferenceFamily::Localization => "localization",
            ReferenceFamily::Value => "flag-reader",
            ReferenceFamily::ComplexEnum => "complex-enum",
            ReferenceFamily::Definition
                if matches!(site.kind.as_str(), "scripted_trigger" | "scripted_effect") =>
            {
                "scripted-call"
            }
            ReferenceFamily::Definition => "reference",
            ReferenceFamily::ValueSetter | ReferenceFamily::ScriptedVariableDeclaration => continue,
        };
        families.entry(family).or_insert_with(Vec::new).push(site);
    }
    let mut count = 0;
    let mut passed = true;
    for (family, candidates) in families {
        let sites = select(candidates, seed);
        count += sites.len();
        passed &= check(db, p, input.id, family, Code::UnknownReference, sites);
    }
    println!(
        "Mutations {} | {count} | seed {seed} | {:.3}s",
        input.id,
        start.elapsed().as_secs_f64()
    );
    passed
}

fn unused_suffix<'a>(ids: impl Iterator<Item = &'a String> + Clone) -> String {
    let mut suffix = "_pdx_missing".to_owned();
    while ids
        .clone()
        .any(|id| id.to_ascii_lowercase().ends_with(&suffix))
    {
        suffix.push('x');
    }
    suffix
}

fn check(
    db: &mut Database,
    p: Project,
    input: &str,
    family: &str,
    code: Code,
    sites: Vec<Site>,
) -> bool {
    if sites.is_empty() {
        return true;
    }
    let before = diagnostics(db, p).clone();
    let mut passed = true;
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
    let suffix = unused_suffix(
        local
            .chain(external)
            .chain(members)
            .chain(values)
            .chain(keys)
            .chain(variables),
    );
    for (i, site) in sites.into_iter().enumerate() {
        let file = *p
            .files(db)
            .iter()
            .find(|f| f.path(db) == &site.edit.path)
            .unwrap();
        let original = file.text(db).clone();
        let mut changed = original.to_string();
        changed.insert_str(site.edit.range.end, &suffix);
        file.set_text(db).to(changed.into());
        let after = diagnostics(db, p);
        let mut result = assess(&before, after, &site, suffix.len(), code);
        if i == 0 {
            let fresh = Database::default();
            let files = p
                .files(db)
                .iter()
                .map(|f| File::new(&fresh, f.path(db).clone(), f.text(db).clone()))
                .collect();
            let rebuilt = Project::builder(p.entry(db).clone(), files, p.rules(db).clone())
                .complete(*p.complete(db))
                .vanilla(p.vanilla(db).clone())
                .dependencies(p.dependencies(db).clone())
                .new(&fresh);
            if diagnostics(&fresh, rebuilt) != after {
                result = "fresh engine disagrees";
            }
        }
        file.set_text(db).to(original.clone());
        let line = 1 + original[..site.edit.range.start].matches('\n').count();
        let path = site.edit.path.to_string_lossy().replace('\\', "/");
        let row = format!(
            "{input} {path}:{line} byte {} {family} {} | {result}",
            site.edit.range.start, site.kind
        );
        let id = &original[site.edit.range.clone()];
        if let Some(ticket) = known_failure(id, &row) {
            println!("Mutation {row} (known failure {ticket})");
        } else {
            println!("Mutation {row}");
            passed &= result == "pass";
        }
    }
    passed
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
    len: usize,
    code: Code,
) -> &'static str {
    // Shift pre-existing ranges through the insertion, including call context.
    let shift = |loc: &mut Location| {
        if loc.path == site.edit.path {
            if loc.range.start >= site.edit.range.end {
                loc.range.start += len;
            }
            if loc.range.end >= site.edit.range.end {
                loc.range.end += len;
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
    if d.location != expected && !d.related.contains(&expected) {
        return "wrong location";
    }
    "pass"
}

#[cfg(test)]
mod tests {
    use super::*;
    use pdx_analysis::resolved_references;
    const PATH: &str = "common/technology/probe.txt";

    fn fixture(db: &Database, ids: &str) -> Project {
        let text = format!("tech_a = {{}}\ntech_b = {{ prerequisites = {{ {ids} }} }}");
        project(db, vec![File::new(db, PATH.into(), text.into())])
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
    fn flag_mutations_edit_only_the_readers_name_before_the_scope() {
        let mut db = Database::default();
        let source = "a: scripted_effect = { set_country_flag = foo_@root set_country_flag = foo__pdx_missing } b: scripted_trigger = { has_country_flag = foo_@prev }";
        let file = File::new(&db, "src/mod.pdx".into(), source.into());
        let p = project(&db, vec![file]);
        let sites = references(&db, p);
        assert_eq!(sites.len(), 1);
        assert_eq!(sites[0].family, ReferenceFamily::Value);
        assert_eq!(sites[0].edit.range.start, source.rfind("foo_").unwrap());
        assert_eq!(&source[sites[0].edit.range.clone()], "foo_");
        assert!(check(
            &mut db,
            p,
            "test",
            "flag-reader",
            Code::UnknownReference,
            sites
        ));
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
            assert_eq!(site.family, ReferenceFamily::ScriptedVariable);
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
        assert!(check(
            &mut db,
            p,
            "test",
            "scripted-variable",
            Code::UnknownReference,
            sites
        ));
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
        assert!(check(
            &mut db,
            p,
            "test",
            "scripted-call",
            Code::UnknownReference,
            sites
        ));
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
        assert!(!check(
            &mut db,
            p,
            "test",
            "reference",
            Code::UnknownReference,
            sites
        ));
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
        assert!(check(
            &mut db,
            p,
            "test",
            "reference",
            Code::UnknownReference,
            sites
        ));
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
