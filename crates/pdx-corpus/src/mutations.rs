use super::Input;
use pdx_analysis::{
    Code, Database, Diagnostic, File, Location, Project, ReferenceFamily, Setter, definitions,
    diagnostics, mutation_sites,
};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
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
        .map(|f| (f.path(db), f.text(db)))
        .collect();
    let mut embedded = HashSet::new();
    let mut sites: Vec<_> = mutation_sites(db, project)
        .into_iter()
        .filter_map(|reference| {
            let report = reference.origin.source;
            let mut edit = report.clone();
            // Follow forwarded parameters back through nested calls. Only
            // mutate IDs with a contiguous spelling in a physical file.
            for frame in reference.origin.expansion.iter().rev() {
                let spelling = files[&edit.path].get(edit.range.clone())?;
                if spelling == reference.id {
                    break;
                }
                let pdx_analysis::ExpansionFrame::Call(call) = frame else {
                    return None;
                };
                let source = &files[&call.path][call.range.clone()];
                // An argument can also build a flag like selected_$RELIC$.
                // Editing the relic would then change several references.
                if matches!(
                    reference.family,
                    ReferenceFamily::Value | ReferenceFamily::ValueSetter
                ) && !(spelling.starts_with('$') && spelling.ends_with('$'))
                {
                    for param in spelling.split('$').skip(1).step_by(2) {
                        if let Some(range) = argument_range(source, param, None) {
                            embedded.insert(Location {
                                path: call.path.clone(),
                                range: call.range.start + range.start..call.range.start + range.end,
                            });
                        }
                    }
                    return None;
                }
                let param = spelling.strip_prefix('$')?.strip_suffix('$')?;
                let range = argument_range(source, param, Some(&reference.id))?;
                edit = Location {
                    path: call.path.clone(),
                    range: call.range.start + range.start..call.range.start + range.end,
                };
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
    // Count setter uses before removing them. Editing a shared argument
    // would rename the setter too, keeping the reader valid.
    let mut uses = HashMap::new();
    for site in &sites {
        *uses.entry(site.edit.clone()).or_insert(0usize) += 1;
    }
    sites.retain(|site| {
        site.family != ReferenceFamily::ValueSetter
            && !embedded.contains(&site.edit)
            && (site.family == ReferenceFamily::Definition || uses[&site.edit] == 1)
    });
    sites
}

fn argument_range(source: &str, param: &str, id: Option<&str>) -> Option<std::ops::Range<usize>> {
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
    let range: std::ops::Range<usize> = arg.value()?.syntax().text_range().into();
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
    // Keep the reference sample stable when adding scripted call sites.
    let (values, rest): (Vec<_>, Vec<_>) = references(db, p)
        .into_iter()
        .partition(|site| site.family == ReferenceFamily::Value);
    let values = select(values, seed);
    let (enums, rest): (Vec<_>, Vec<_>) = rest
        .into_iter()
        .partition(|site| site.family == ReferenceFamily::ComplexEnum);
    let enums = select(enums, seed);
    let (calls, other) = rest
        .into_iter()
        .partition(|site| matches!(site.kind.as_str(), "scripted_trigger" | "scripted_effect"));
    let sites = select(other, seed);
    let calls = select(calls, seed);
    let count = sites.len() + calls.len() + enums.len() + values.len();
    let values_passed = check(
        db,
        p,
        input.id,
        "flag-reader",
        Code::UnknownReference,
        values,
    );
    let enums_passed = check(
        db,
        p,
        input.id,
        "complex-enum",
        Code::UnknownReference,
        enums,
    );
    let passed = check(db, p, input.id, "reference", Code::UnknownReference, sites);
    let calls_passed = check(
        db,
        p,
        input.id,
        "scripted-call",
        Code::UnknownReference,
        calls,
    );
    println!(
        "Mutations {} | {count} | seed {seed} | {:.3}s",
        input.id,
        start.elapsed().as_secs_f64()
    );
    passed && calls_passed && enums_passed && values_passed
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
    let suffix = unused_suffix(local.chain(external).chain(members).chain(values));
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
                "a = { set = selected_orb inline_script = { script = job item = orb } }",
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
    let row = "vanilla common/pop_jobs/06_event_jobs.txt:2060 byte 36282 reference building | no new diagnostic";
    assert_eq!(
        known_failure("building_primitive_farm", row),
        Some("PDX-112")
    );
    assert_eq!(known_failure("another", row), None);
    assert_eq!(
        known_failure("building_primitive_farm", &row.replace("36282", "36283")),
        None
    );
    assert_eq!(
        known_failure(
            "building_primitive_farm",
            &row.replace("no new diagnostic", "multiple new diagnostics")
        ),
        None
    );
}
