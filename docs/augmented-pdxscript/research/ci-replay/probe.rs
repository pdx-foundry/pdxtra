// Research only. This module is compiled into a temporary copy of pdx-corpus.
use super::*;
use pdx_analysis::{
    Code, Database, Diagnostic, Facts, File as Source, Setter, definitions, diagnostics,
    event_target_coverage, facts, resolved_references, vanilla_template_calls,
};
use std::{collections::BTreeSet, sync::Arc, time::Instant};

fn prepare(
    input: &Input,
    vanilla: Option<Arc<Facts>>,
    keys: Option<Arc<pdx_analysis::Localization>>,
) -> Arc<Facts> {
    let start = Instant::now();
    let mut s = if keys.is_none() {
        baseline::load_project(input).unwrap()
    } else {
        let mut scan = baseline::Scan::default();
        baseline::scripts(input, |path, bytes| {
            scan.files.push(Source::new(
                &scan.db,
                path.into(),
                std::str::from_utf8(bytes).unwrap().into(),
            ));
            Ok(())
        })
        .unwrap();
        scan
    };
    s.files.sort_by(|a, b| a.path(&s.db).cmp(b.path(&s.db)));
    let n = s.files.len();
    let project = Project::builder("src/mod.pdx".into(), s.files, pdx_rules::bundled())
        .complete(vanilla.is_none())
        .vanilla(vanilla)
        .prepared_keys(keys)
        .new(&s.db);
    let data = facts(&s.db, project);
    println!(
        "PREPARE {} {n} files in {:.3}s",
        input.id,
        start.elapsed().as_secs_f64()
    );
    Arc::new(data)
}

fn read(label: &str) -> Facts {
    let start = Instant::now();
    let bytes = fs::read(label).unwrap();
    let data = serde_json::from_slice(&bytes).unwrap();
    println!(
        "LOAD {label} {} bytes in {:.3}s",
        bytes.len(),
        start.elapsed().as_secs_f64()
    );
    data
}

fn round_trip(label: &str, data: &Facts) {
    let bytes = serde_json::to_vec(data).unwrap();
    fs::write(label, &bytes).unwrap();
    let restored = read(label);
    assert!(restored == *data, "facts changed");
    assert!(
        serde_json::to_vec(&restored).unwrap() == bytes,
        "bytes changed"
    );
}

fn alter(mut data: Facts, mode: &str) -> Arc<Facts> {
    if matches!(mode, "flow" | "early") {
        data.target_flow = Default::default();
    }
    if matches!(mode, "names" | "early") {
        data.script_name_templates.clear();
    }
    if matches!(mode, "arguments" | "early") {
        data.script_argument_checks.clear();
    }
    if matches!(mode, "variables" | "early") {
        data.scripted_variables.clear();
    }
    if matches!(mode, "values" | "early") {
        data.values.clear();
    }
    if mode == "early" {
        data.event_targets.clear();
    }
    Arc::new(data)
}

fn difference(before: &[Diagnostic], after: &[Diagnostic]) -> (i32, i32) {
    let mut counts = HashMap::new();
    for d in before {
        *counts.entry(d).or_insert(0i32) -= 1;
    }
    for d in after {
        *counts.entry(d).or_insert(0i32) += 1;
    }
    let (mut added, mut removed) = (0, 0);
    for n in counts.into_values() {
        added += n.max(0);
        removed -= n.min(0);
    }
    (added, removed)
}

fn inputs(scan: &baseline::Scan, game: Arc<Facts>, dependency: Option<Arc<Facts>>) -> Project {
    let dependencies = dependency
        .into_iter()
        .map(|f| ("Ancient Cache of Technologies".into(), f))
        .collect();
    Project::builder(
        "src/mod.pdx".into(),
        scan.files.clone(),
        pdx_rules::bundled(),
    )
    .vanilla(Some(game))
    .dependencies(dependencies)
    .new(&scan.db)
}

fn include_inline(scan: &mut baseline::Scan, provider: &Input) {
    let paths: BTreeSet<_> = scan
        .files
        .iter()
        .map(|f| f.path(&scan.db).clone())
        .collect();
    baseline::scripts(provider, |path, bytes| {
        if path.starts_with("common/inline_scripts") && !paths.contains(path) {
            scan.files.push(Source::new(
                &scan.db,
                path.into(),
                std::str::from_utf8(bytes).unwrap().into(),
            ));
        }
        Ok(())
    })
    .unwrap();
    scan.files
        .sort_by(|a, b| a.path(&scan.db).cmp(b.path(&scan.db)));
}

fn report(id: &str, mode: &str, db: &Database, p: Project, before: &[Diagnostic]) {
    let after = diagnostics(db, p);
    let c = event_target_coverage(db, p);
    let inline = &definitions(db, p).inline;
    let (added, removed) = difference(before, after);
    println!(
        "CHECK {id} {mode} {} rows +{added} -{removed}, targets {}/{}/{}, patterns {}, inline {}/{}",
        after.len(),
        c.known,
        c.uncertain,
        c.missing,
        vanilla_template_calls(db, p),
        inline.expanded,
        inline.external_script
    );
}

fn compare_loader(input: &Input, scan: &baseline::Scan, p: Project, before: &[Diagnostic]) {
    let mut db = Database::default();
    let actual = pdx_project::load_root(&db, &input.root, pdx_rules::bundled()).unwrap();
    actual.set_vanilla(&mut db).to(p.vanilla(&scan.db).clone());
    actual
        .set_dependencies(&mut db)
        .to(p.dependencies(&scan.db).clone());
    report(input.id, "cli", &db, actual, before);
    let paths: BTreeSet<_> = scan
        .files
        .iter()
        .map(|f| f.path(&scan.db).clone())
        .collect();
    let loaded: BTreeSet<_> = actual
        .files(&db)
        .iter()
        .map(|f| f.path(&db).clone())
        .collect();
    let mut counts = std::collections::BTreeMap::new();
    for d in diagnostics(&db, actual) {
        let path = &d.location.path;
        if !paths.contains(path) {
            *counts
                .entry((
                    path.components().next().unwrap(),
                    format!("{:?}", d.severity),
                ))
                .or_insert(0) += 1;
        }
    }
    println!(
        "LOADER {} {} vs {} files, extras {counts:?}",
        input.id,
        paths.len(),
        loaded.len()
    );
    if paths.is_subset(&loaded) {
        return;
    }
    let shared: Vec<_> = actual
        .files(&db)
        .iter()
        .filter(|f| paths.contains(f.path(&db)))
        .copied()
        .collect();
    for (label, dirs) in [
        ("shared", vec![]),
        ("component", vec!["component_tags"]),
        ("job", vec!["job_tags"]),
        ("tags", vec!["component_tags", "job_tags"]),
    ] {
        let mut files = shared.clone();
        for path in paths.difference(&loaded) {
            if dirs
                .iter()
                .any(|dir| path.starts_with(Path::new("common").join(dir)))
            {
                files.push(Source::new(
                    &db,
                    path.clone(),
                    fs::read_to_string(input.root.join(path)).unwrap().into(),
                ));
            }
        }
        files.sort_by(|a, b| a.path(&db).cmp(b.path(&db)));
        actual.set_files(&mut db).to(files);
        report(input.id, label, &db, actual, before);
    }
}

pub(super) fn run(mode: &str) -> Result<bool, String> {
    if mode == "samples" {
        return samples();
    }
    let items = identify(game_path()?)?;
    let dependency = items.last().unwrap();
    for i in &items {
        println!("INPUT {}", i.identity);
    }
    let vanilla = prepare(&items[0], None, None);
    let other = prepare(dependency, Some(vanilla.clone()), None);
    round_trip("vanilla.json", &vanilla);
    round_trip("acot.json", &other);
    if mode == "prepare" {
        return Ok(true);
    }
    let recovered = prepare(&items[0], None, Some(read("vanilla.json").localization));
    assert!(vanilla == recovered);
    assert!(
        other
            == prepare(
                dependency,
                Some(recovered),
                Some(read("acot.json").localization)
            )
    );
    let mutate = mode == "mutations";
    let mut ok = true;
    for input in &items[1..items.len() - 1] {
        let uses_dep = ANCIENT_CACHE_USERS.contains(&input.id);
        let mut scan = baseline::load_project(input).unwrap();
        let p = inputs(&scan, vanilla.clone(), uses_dep.then(|| other.clone()));
        let expected = diagnostics(&scan.db, p).clone();
        let cov = event_target_coverage(&scan.db, p);
        let refs = resolved_references(&scan.db, p);
        report(input.id, "direct", &scan.db, p, &expected);
        if mutate {
            ok &= mutations::run(input, 81, &mut scan.db, p);
        }
        if mode == "all" {
            compare_loader(input, &scan, p, &expected);
        }
        drop(scan);
        for variant in [
            "disk",
            "flow",
            "names",
            "arguments",
            "variables",
            "values",
            "early",
            "inline",
        ] {
            if variant != "disk" && mode != "all" {
                continue;
            }
            let mut scan = baseline::load_project(input).unwrap();
            if variant == "inline" {
                if uses_dep {
                    include_inline(&mut scan, dependency);
                }
                include_inline(&mut scan, &items[0]);
            }
            let dep = uses_dep.then(|| alter(read("acot.json"), variant));
            let p = inputs(&scan, alter(read("vanilla.json"), variant), dep);
            report(input.id, variant, &scan.db, p, &expected);
            if variant == "disk" {
                assert!(&expected == diagnostics(&scan.db, p));
                assert!(cov == event_target_coverage(&scan.db, p));
                assert!(refs == resolved_references(&scan.db, p));
                println!(
                    "EQUAL {} {} diagnostics and {} reference sites",
                    input.id,
                    expected.len(),
                    refs.len()
                );
                if mutate {
                    ok &= mutations::run(input, 81, &mut scan.db, p);
                }
            }
        }
    }
    Ok(ok)
}

fn project(db: &Database, files: &[(&str, &str)], data: Option<Arc<Facts>>) -> Project {
    let sources = files
        .iter()
        .map(|&(path, text)| Source::new(db, path.into(), text.into()))
        .collect();
    Project::builder("src/mod.pdx".into(), sources, pdx_rules::bundled())
        .complete(data.is_none())
        .vanilla(data)
        .new(db)
}

fn provider(path: &str, text: &str) -> Facts {
    let db = Database::default();
    facts(&db, project(&db, &[(path, text)], None))
}

fn test_call(data: &Facts, mode: &str, files: &[(&str, &str)], expected: &[Code]) {
    let db = Database::default();
    let replay = serde_json::from_slice(&serde_json::to_vec(data).unwrap()).unwrap();
    let p = project(&db, files, Some(alter(replay, mode)));
    let codes: Vec<_> = diagnostics(&db, p).iter().map(|d| d.code).collect();
    assert_eq!(codes, expected, "{mode} {files:?}");
}

fn event(id: u8, body: &str) -> String {
    format!(
        "country_event = {{ id = example.{id} is_triggered_only = yes hide_window = yes {body} }}\n"
    )
}

fn samples() -> Result<bool, String> {
    use Code::{ScopeMismatch, UnknownReference};
    let effects = "common/scripted_effects/probe.txt";
    let triggers = "common/scripted_triggers/probe.txt";
    let events = "events/probe.txt";
    let declared = r#"
        mark = { set_country_flag = $BUILDING$_can_build }
        relay = { mark = { BUILDING = $NAME$ } }
        apply_action = {
            [[CAPITAL] capital_scope = { $ACTION$ } ]
            [[!CAPITAL] $ACTION$ ]
        }
        fallback = { set_country_flag = $BUILDING|refinery$_ready }
    "#;
    let data = provider(effects, declared);
    let call = event(1, "immediate = { relay = { NAME = refinery } }");
    let reader = (
        triggers,
        "read_mark = { has_country_flag = refinery_can_build }",
    );
    let files = [reader, (events, &call)];
    test_call(&data, "disk", &files, &[]);
    test_call(&data, "names", &files, &[UnknownReference]);
    test_call(&data, "disk", &[reader], &[UnknownReference]);
    let alternate = provider(effects, &declared.replace("_can_build", "_has_built"));
    test_call(&alternate, "disk", &files, &[UnknownReference]);
    assert!(alter(alternate, "names") == alter(provider(effects, declared), "names"));
    println!("PASS Flag writer, forwarding and absence");

    for (guard, capital) in [
        ("", false),
        ("CAPITAL = no", false),
        ("CAPITAL = yes", true),
    ] {
        for command in ["set_planet_flag", "set_country_flag"] {
            let call = event(
                1,
                &format!(
                    r#"immediate = {{ apply_action = {{ {guard} ACTION = "{command} = seen" }} }}"#
                ),
            );
            let wrong = capital != (command == "set_planet_flag");
            test_call(
                &data,
                "disk",
                &[(events, &call)],
                if wrong { &[ScopeMismatch] } else { &[] },
            );
            test_call(&data, "arguments", &[(events, &call)], &[]);
        }
    }
    println!("PASS Both guard branches, including explicit no");

    let receiver = |command: &str| {
        event(
            1,
            "immediate = { capital_scope = { save_event_target_as = site } country_event = { id = example.2 } }",
        ) + &event(
            3,
            &format!("trigger = {{ event_target:site = {{ {command} }} }}"),
        )
    };
    let sender = |text: &str| provider(events, &event(2, &format!("immediate = {{ {text} }}")));
    let before = sender("save_event_target_as = site country_event = { id = example.3 }");
    let after = sender("country_event = { id = example.3 } save_event_target_as = site");
    for (d, expected) in [(&before, "is_ai = no"), (&after, "is_capital = yes")] {
        for command in ["is_ai = no", "is_capital = yes"] {
            let source = receiver(command);
            let files = [
                (
                    "common/on_actions/probe.txt",
                    "on_game_start_country = { events = { example.1 } }",
                ),
                (events, &source),
            ];
            test_call(
                d,
                "disk",
                &files,
                if command == expected {
                    &[]
                } else {
                    &[ScopeMismatch]
                },
            );
            test_call(d, "flow", &files, &[]);
        }
    }
    let a = alter(before, "flow");
    let b = alter(after, "flow");
    assert!(serde_json::to_vec(&a).unwrap() == serde_json::to_vec(&b).unwrap());
    println!("PASS Order of save and fire across an imported event");

    let other = provider(effects, &declared.replace("|refinery", "|observatory"));
    assert!(data == other);
    let inline = "common/inline_scripts/probe.txt";
    let a = provider(inline, "set_country_flag = seen");
    let b = provider(inline, "set_planet_flag = seen");
    assert!(a == b);
    let call = event(1, "immediate = { inline_script = probe }");
    test_call(&a, "disk", &[(events, &call)], &[]);
    test_call(
        &b,
        "disk",
        &[(events, &call), (inline, "set_planet_flag = seen")],
        &[ScopeMismatch],
    );
    println!("PASS Missing detail in exported defaults and external inline files");
    Ok(true)
}
