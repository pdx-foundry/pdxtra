use pdx_analysis::{Argument::*, Code, Database, File, Project, Setter, Severity, diagnostics};
use pdx_rules::Rules;

const RULES: &str = r#"
types = {
    type[technology] = { path = "game/common/technology" subtype[rare] = { rare = yes } }
    type[building] = { path = game/common/building }
    type[sprite] = { path = "game/interface" }
    type[test] = { path = game/common/test }
}
test = {
    prerequisites = { <technology> }
    keys = { <technology> = bool }
    alias_name[effect] = alias_match_left[effect]
    picture = <sprite>
}
alias[effect:grant] = { target = pre_<technology.rare>_suf }
"#;

fn project(db: &Database, source: &str, later: &str, complete: bool) -> (Project, File) {
    let file = File::new(db, "mod.pdx".into(), source.into());
    let other = File::new(db, "common/technology/later.txt".into(), later.into());
    let project = Project::builder(
        "mod.pdx".into(),
        vec![file, other],
        Rules::load(&[("test.cwt", RULES)]).unwrap().into(),
    )
    .complete(complete)
    .new(db);
    (project, other)
}

#[test]
fn scope_links_keep_missing_and_resolved_references_in_full_checks() {
    let mut db = Database::default();
    let source = "
        namespace = probe
        country_event = {
            id = probe.1 hide_window = yes is_triggered_only = yes
            immediate = {
                stop_mission = { mission = missing_direct status = success }
                root = { stop_mission = { mission = missing_root status = success } }
                from = { controller = { prevprev = {
                    add_mission_counter = { mission = hunt counter = missing_counter amount = 1 }
                    stop_mission = { mission = missing_nested status = success }
                } } }
            }
        }";
    let files = vec![
        File::new(&db, "mod.pdx".into(), source.into()),
        File::new(
            &db,
            "common/missions/missions/test.txt".into(),
            "hunt = { picture = $PICTURE$ counter = { caught = {} } }".into(),
        ),
    ];
    let p = Project::new(&db, "mod.pdx".into(), files, pdx_rules::bundled());
    let missing = |db: &Database| {
        diagnostics(db, p)
            .iter()
            .filter(|d| {
                d.code == Code::UnknownReference
                    && d.location.path == std::path::Path::new("mod.pdx")
            })
            .map(|d| &source[d.location.range.clone()])
            .collect::<Vec<_>>()
    };
    assert!(missing(&db).is_empty());
    p.set_complete(&mut db).to(true);
    assert_eq!(
        missing(&db),
        [
            "missing_direct",
            "missing_root",
            "missing_counter",
            "missing_nested"
        ]
    );
    assert!(
        pdx_analysis::resolved_references(&db, p)
            .iter()
            .any(|site| site.expected == "mission"
                && &source[site.origin.source.range.clone()] == "hunt")
    );
}

#[test]
fn wrong_kind_and_near_spelling_in_a_partially_expanded_block() {
    let source = "probe: test = { prerequisites = { tech_space_science_1 building_capital tech_space_sciense_1 tech_$TIER$ inline_script = missing } }
    building_capital: building = {}";
    let db = Database::default();
    for complete in [false, true] {
        let (p, _) = project(&db, source, "tech_space_science_1 = {}", complete);
        let errors: Vec<_> = diagnostics(&db, p)
            .iter()
            .filter(|d| d.code == Code::UnknownReference)
            .collect();
        if !complete {
            assert!(errors.is_empty());
            continue;
        }
        assert_eq!(errors.len(), 2);
        assert_eq!(errors[0].severity, Severity::Error);
        assert_eq!(
            &source[errors[0].location.range.clone()],
            "building_capital"
        );
        assert_eq!(
            errors[0].arguments,
            [
                Id("building_capital".into()),
                ExpectedKind("technology".into()),
                ActualKind("building".into())
            ]
        );
        assert_eq!(
            errors[1].arguments,
            [
                Id("tech_space_sciense_1".into()),
                ExpectedKind("technology".into()),
                SuggestedId("tech_space_science_1".into())
            ]
        );
    }
}

#[test]
fn keys_and_quoted_alias_templates_resolve_later_definitions_by_subtype() {
    let source = r#"probe: test = {
        prerequisites = { good }
        keys = { good = yes missing = no }
        grant = { target = pre_good_suf }
        grant = { target = "pre_other_suf" }
        picture = missing_sprite
    }
    good: technology = { rare = yes }
    other: technology = {}"#;
    let db = Database::default();
    let (p, _) = project(&db, source, "", true);
    let errors: Vec<_> = diagnostics(&db, p)
        .iter()
        .filter(|d| d.code == Code::UnknownReference)
        .collect();
    assert_eq!(
        errors
            .iter()
            .map(|d| &source[d.location.range.clone()])
            .collect::<Vec<_>>(),
        ["missing", "other", "missing_sprite"]
    );
    assert_eq!(
        errors[1].arguments[1],
        ExpectedKind("technology.rare".into())
    );
}

#[test]
fn creating_renaming_and_restoring_a_target_matches_fresh_analysis() {
    let source = "probe: test = { prerequisites = { target } keys = {} picture = $PICTURE$ }";
    let mut db = Database::default();
    let (p, file) = project(&db, source, "", true);
    for (text, missing) in [
        ("", true),
        ("target = {}", false),
        ("renamed = {}", true),
        ("target = {}", false),
    ] {
        file.set_text(&mut db).to(text.into());
        let fresh = Database::default();
        let (baseline, _) = project(&fresh, source, text, true);
        let errors = diagnostics(&db, p);
        assert_eq!(errors, diagnostics(&fresh, baseline));
        assert_eq!(
            errors.iter().any(|d| d.code == Code::UnknownReference),
            missing
        );
    }
}

#[test]
fn bundled_rules_distinguish_building_sets_and_faction_actions_from_definitions() {
    let source = r#"
    lab: building = { building_sets = { research } }
    probe: zone = {
        triggered_buildings = {
            included_building_sets = { research }
            included_buildings = { missing_building }
        }
    }
    script: scripted_effect = {
        faction_action = cancel_promote_faction
        execute_ideology_action = missing_action
    }
    "#;
    let db = Database::default();
    let file = File::new(&db, "mod.pdx".into(), source.into());
    let p = Project::builder("mod.pdx".into(), vec![file], pdx_rules::bundled())
        .complete(true)
        .new(&db);
    let errors: Vec<_> = diagnostics(&db, p)
        .iter()
        .filter(|d| d.code == Code::UnknownReference && d.severity == Severity::Error)
        .map(|d| &source[d.location.range.clone()])
        .collect();
    assert_eq!(errors, ["missing_action", "missing_building"]);
}

#[test]
fn named_swaps_and_case_insensitive_name_fields_supply_ids() {
    let rules = Rules::load(&[(
        "test.cwt",
        r#"
    types = {
        type[test] = { path = game/common/test }
        type[special_project] = { path = game/common/special_project name_field = key }
        type[tradition] = { path = game/common/tradition }
        ## type_key_filter = tradition_swap
        type[swapped_tradition] = { base_type = tradition skip_root_key = any name_field = name }
    }
    test = { project = <special_project> traditions = { <tradition> } }
    "#,
    )])
    .unwrap();
    let db = Database::default();
    let source = r#"
    probe: test = { project = alpha traditions = { base alt unrelated } }
    alpha: special_project = { KEY = "alpha" }
    base: tradition = { tradition_swap = { name = alt } other = { name = unrelated } }
    "#;
    let file = File::new(&db, "mod.pdx".into(), source.into());
    let p = Project::builder("mod.pdx".into(), vec![file], rules.into())
        .complete(true)
        .new(&db);
    let targets = pdx_analysis::definitions_at(
        &db,
        p,
        std::path::Path::new("mod.pdx"),
        source.find("alt").unwrap(),
    );
    let start = source.rfind("alt").unwrap();
    assert_eq!(targets.len(), 1);
    assert_eq!(targets[0].range, start..start + 3);
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].arguments[0], Id("unrelated".into()));
}

#[test]
fn mixed_alternatives_only_check_applicable_references() {
    let rules = Rules::load(&[("test.cwt",r#"
    types = {
        type[test] = { path = game/common/test }
        type[technology] = { path = game/common/technology }
        type[building] = { path = game/common/building }
        type[job] = { path = game/common/job }
        ## type_key_filter = swap
        type[swapped_job] = { base_type = job skip_root_key = { any swappable_data } name_field = name }
    }
    test = {
        keys = { <technology> = bool scalar = int }
        list = { enabled = bool <technology> }
        target = pre_<technology>_suf
        target = alt_<technology>
        job = <job>
        alias_name[effect] = alias_match_left[effect]
    }
    alias[effect:<technology>] = <building>
    "#)]).unwrap();
    let db = Database::default();
    let source = r#"
    probe: test = {
        keys = { missing = yes unrelated = 1 }
        list = { enabled $OP$ yes known }
        target = pre_typo_suf
        job = nested
        known = absent
    }
    known: technology = {}
    base: job = { swappable_data = { swap = { name = nested } } }
    "#;
    let file = File::new(&db, "mod.pdx".into(), source.into());
    let p = Project::builder("mod.pdx".into(), vec![file], rules.into())
        .complete(true)
        .new(&db);
    let errors: Vec<_> = diagnostics(&db, p)
        .iter()
        .filter(|d| d.code == Code::UnknownReference)
        .map(|d| &source[d.location.range.clone()])
        .collect();
    assert_eq!(errors, ["missing", "typo", "absent"]);
}

#[test]
fn reference_severity_uses_field_overrides_and_kind_defaults() {
    let rules = Rules::load(&[(
        "test.cwt",
        r#"
        types = {
            type[test] = { path = game/common/test severity = warning }
            type[technology] = { path = game/common/technology }
        }
        test = {
            target = <technology>
            keys = {
                ## severity = info
                <technology> = bool
            }
            list = {
                ## severity = info
                <technology>
            }
        }
    "#,
    )])
    .unwrap();
    let db = Database::default();
    let source = "probe: test = { target = missing keys = { unknown = yes } list = { absent } }";
    let file = File::new(&db, "mod.pdx".into(), source.into());
    let project = Project::builder("mod.pdx".into(), vec![file], rules.into())
        .complete(true)
        .new(&db);
    let errors = diagnostics(&db, project);
    assert!(errors.iter().all(|d| d.code == Code::UnknownReference));
    assert_eq!(
        errors.iter().map(|d| d.severity).collect::<Vec<_>>(),
        [Severity::Warning, Severity::Info, Severity::Info]
    );
}

#[test]
fn libraries_supply_names_and_subtypes_without_importing_source() {
    use pdx_analysis::{definitions, facts, resolved_references};
    let mut db = Database::default();
    let (game, _) = project(
        &db,
        "broken: test = { prerequisites = { nonexistent } }",
        "base = {} shared = {}",
        true,
    );
    let script = File::new(
        &db,
        "common/inline_scripts/lib/req.txt".into(),
        "hidden = yes".into(),
    );
    let mut files = game.files(&db).clone();
    files.push(script);
    game.set_files(&mut db).to(files);
    assert!(
        diagnostics(&db, game)
            .iter()
            .any(|d| d.code == Code::UnknownReference)
    );
    let (a, _) = project(&db, "", "shared = { rare = yes } tech_a = {}", false);
    let (b, _) = project(&db, "", "tech_b = {}", false);
    let mut deps = vec![
        ("a".into(), facts(&db, a).into()),
        ("b".into(), facts(&db, b).into()),
    ];
    let source = "probe: test = { prerequisites = { base tech_a tech_b tech_c inline_script = lib/req } grant = { target = pre_shared_suf } }";
    let (p, _) = project(&db, source, "shared = {}", false);
    p.set_dependencies(&mut db).to(deps.clone());
    assert!(resolved_references(&db, p).is_empty());
    let vanilla = facts(&db, game);
    p.set_vanilla(&mut db).to(Some(vanilla.into()));
    let before = diagnostics(&db, p).clone();
    let errors: Vec<_> = before
        .iter()
        .filter(|d| d.code == Code::UnknownReference)
        .collect();
    assert_eq!(errors.len(), 1);
    assert_eq!(
        errors[0].arguments,
        [
            Id("tech_c".into()),
            ExpectedKind("technology".into()),
            SuggestedId("tech_a".into())
        ]
    );
    assert_eq!(resolved_references(&db, p).len(), 4);
    assert_eq!(definitions(&db, p).inline.external_script, 1);
    assert_eq!(definitions(&db, p).inline.expanded, 0);
    let exported = facts(&db, p);
    assert!(exported.inline_scripts.is_empty());
    assert_eq!(exported.ids["technology"].len(), 1);
    deps.reverse();
    p.set_dependencies(&mut db).to(deps);
    assert_eq!(&before, diagnostics(&db, p));
}

#[test]
fn duplicate_ids_union_subtypes_and_refresh_on_edit() {
    let mut db = Database::default();
    let source = "probe: test = { grant = { target = pre_shared_suf } } shared: technology = {}";
    let (p, file) = project(&db, source, "shared = { rare = yes }", true);
    for (other, rare) in [
        ("shared = { rare = yes }", true),
        ("shared = {}", false),
        ("shared = { rare = yes }", true),
    ] {
        file.set_text(&mut db).to(other.into());
        let facts = pdx_analysis::facts(&db, p);
        assert_eq!(facts.ids["technology"]["shared"].contains("rare"), rare);
        assert_eq!(
            diagnostics(&db, p)
                .iter()
                .any(|d| d.code == Code::UnknownReference),
            !rare
        );
    }
}

#[test]
fn subtype_suggestions_use_matching_declarations_across_libraries() {
    let mut db = Database::default();
    let source = "probe: test = { grant = { target = pre_tech_c_suf } }";
    let (p, _) = project(&db, source, "tech_c = {} tech_a = {}", true);
    let (a, _) = project(&db, "", "tech_a = { rare = yes }", false);
    let (b, _) = project(&db, "", "tech_b = { rare = yes }", false);
    let first = ("a".into(), pdx_analysis::facts(&db, a).into());
    let second = ("b".into(), pdx_analysis::facts(&db, b).into());

    for (libraries, suggestion) in [
        (vec![second.clone(), first], "tech_a"),
        (vec![second], "tech_b"),
    ] {
        p.set_dependencies(&mut db).to(libraries);
        let error = diagnostics(&db, p)
            .iter()
            .find(|d| d.code == Code::UnknownReference)
            .unwrap();
        assert_eq!(
            error.arguments,
            [
                Id("tech_c".into()),
                ExpectedKind("technology.rare".into()),
                SuggestedId(suggestion.into()),
            ]
        );
    }
}

#[test]
fn scripted_calls_use_the_block_category_and_all_loaded_libraries() {
    use pdx_analysis::{facts, resolved_references};
    let mut db = Database::default();
    let project = |db: &Database, text: &str| {
        let file = File::new(db, "mod.pdx".into(), text.into());
        Project::new(db, "mod.pdx".into(), vec![file], pdx_rules::bundled())
    };
    let game = project(&db, "is_regular_empire: scripted_trigger = {}");
    let dependency = project(&db, "grant_bonus: scripted_effect = {}");
    let source = r#"
        shared: scripted_effect = {}
        shared: scripted_trigger = {}
        probe: scripted_trigger = {
            is_nomadic = no
            is_regular_empire = yes
            owner = { is_ai = no }
            is_nomadik = no
            grant_bonus = yes
            shared = { arbitrary = yes }
            $TRIGGER$ = yes
            ROOT.owner = {}
            PREVPREV.fromfrom.this = {}
            event_target:probe = {}
            hidden:colony.controller? = {}
            parameter:probe.owner = {}
            root.ownre = {}
        }
        run: scripted_effect = {
            shared = yes
            save_event_target_as = probe
            grant_bonus = { unchecked = {} }
            grant_bonuz = yes
        }
    "#;
    let p = project(&db, source);
    let local = diagnostics(&db, p);
    assert_eq!(local.len(), 1, "{local:?}");
    assert_eq!(local[0].code, Code::UnknownArgument);
    assert_eq!(&source[local[0].location.range.clone()], "arbitrary");
    let vanilla = facts(&db, game);
    let dep = facts(&db, dependency);
    p.set_vanilla(&mut db).to(Some(vanilla.into()));
    p.set_dependencies(&mut db)
        .to(vec![("dep".into(), dep.into())]);
    let mut errors = diagnostics(&db, p).clone();
    errors.sort_by_key(|error| error.location.range.start);
    let arguments: Vec<_> = errors
        .iter()
        .filter(|error| error.code == Code::UnknownArgument)
        .map(|error| &source[error.location.range.clone()])
        .collect();
    assert_eq!(arguments, ["arbitrary", "unchecked"]);
    errors.retain(|error| error.code != Code::UnknownArgument);
    assert_eq!(errors.len(), 4, "{errors:?}");
    for (error, (id, kind, extra)) in errors.iter().zip([
        (
            "is_nomadik",
            "scripted_trigger",
            Some(SuggestedId("is_nomadic".into())),
        ),
        (
            "grant_bonus",
            "scripted_trigger",
            Some(ActualKind("scripted_effect".into())),
        ),
        ("root.ownre", "scripted_trigger", None),
        (
            "grant_bonuz",
            "scripted_effect",
            Some(SuggestedId("grant_bonus".into())),
        ),
    ]) {
        assert_eq!(error.code, Code::UnknownReference);
        assert_eq!(error.severity, Severity::Error);
        assert_eq!(&source[error.location.range.clone()], id);
        let mut args = vec![Id(id.into()), ExpectedKind(kind.into())];
        args.extend(extra);
        assert_eq!(error.arguments, args);
    }
    // The uncalled trigger cannot see the separate effect's local save.
    let resolved = resolved_references(&db, p);
    assert_eq!(resolved.len(), 4);
    assert!(!resolved.iter().any(|r| r.expected == "event_target"));
}

#[test]
fn a_scope_alternative_accepts_only_a_scope_expression() {
    let mut db = Database::default();
    let source = "known: planet_class = {}
    t: scripted_trigger = {
        is_planet_class = known
        is_planet_class = root.capital_scope
        is_planet_class = event_target:saved_planet
        is_planet_class = $CLASS$
        is_planet_class = unknown_class
    }";
    let file = File::new(&db, "src/mod.pdx".into(), source.into());
    let project = Project::new(&db, "src/mod.pdx".into(), vec![file], pdx_rules::bundled());
    project.set_complete(&mut db).to(true);
    let names: Vec<_> = diagnostics(&db, project)
        .iter()
        .filter(|d| d.arguments.contains(&ExpectedKind("planet_class".into())))
        .map(|d| &source[d.location.range.clone()])
        .collect();
    assert_eq!(names, ["unknown_class"]);
}

#[test]
fn scope_keys_leave_unknown_words_to_the_reference_rule() {
    let db = Database::default();
    let rules = Rules::load(&[(
        "keys.cwt",
        "types = { type[test] = { path = game/common/test } type[species_class] = {} }
        test = { scope_field = bool <species_class> = bool }",
    )])
    .unwrap();
    let source = "t: test = { root = yes reptilian_01 = yes }";
    let file = File::new(&db, "mod.pdx".into(), source.into());
    let project = Project::builder("mod.pdx".into(), vec![file], rules.into())
        .complete(true)
        .new(&db);
    let errors: Vec<_> = diagnostics(&db, project)
        .iter()
        .filter(|d| d.code == Code::UnknownReference)
        .map(|d| &source[d.location.range.clone()])
        .collect();
    assert_eq!(errors, ["reptilian_01"]);
}

#[test]
fn missing_provider_keeps_template_shape_checks() {
    let mut db = Database::default();
    let source = "probe: test = { prerequisites = { tech } keys = { tech = yes } picture = pic grant = { target = malformed } grant = { target = pre_unknown_suf } }";
    let (p, _) = project(&db, source, "", false);
    p.set_vanilla(&mut db).to(Some(Default::default()));
    p.set_missing_dependency(&mut db).to(true);
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].code, Code::InvalidValue);
    assert_eq!(&source[errors[0].location.range.clone()], "malformed");
}

#[test]
fn unchecked_assets_do_not_change_wrong_kind_suggestions() {
    let mut db = Database::default();
    let (p, _) = project(
        &db,
        "probe: test = { prerequisites = { shared_name } }",
        "",
        true,
    );
    let before = diagnostics(&db, p).clone();
    assert_eq!(before[0].code, Code::UnknownReference);
    let sprite = File::new(
        &db,
        "interface/pictures.gfx".into(),
        "shared_name = {}".into(),
    );
    let mut files = p.files(&db).clone();
    files.push(sprite);
    p.set_files(&mut db).to(files);
    assert!(pdx_analysis::facts(&db, p).ids["sprite"].contains_key("shared_name"));
    assert_eq!(*diagnostics(&db, p), before);
}
