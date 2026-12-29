use pdx_analysis::{Code, Database, File, Project, checked_mod, definitions, diagnostics};
use pdx_emit::render;
use pdxscript::script::{Mode, parse_syntax};
use std::path::Path;

fn project(db: &Database, path: &str, source: &str) -> Project {
    let file = File::new(db, path.into(), source.into());
    Project::new(db, "src/mod.pdx".into(), vec![file], pdx_rules::bundled())
}

fn golden(source: &str, files: &[(&str, &str)], identities: &[(&str, &str)]) {
    let db = Database::default();
    let marked = project(&db, "src/mod.pdx", source);
    assert_eq!(diagnostics(&db, marked), &[], "{source}");
    let rendered = render(checked_mod(&db, marked).unwrap());
    assert_eq!(rendered.files.len(), files.len());
    let mut native = Vec::new();
    for &(path, expected) in files {
        let text = str::from_utf8(&rendered.files[Path::new(path)]).unwrap();
        assert_eq!(text, expected, "{path}");
        let parsed = parse_syntax(text, Mode::Plain);
        assert!(
            parsed.error().is_none() && parsed.diagnostics().is_empty(),
            "{text}"
        );
        native.push(File::new(&db, path.into(), text.into()));
    }
    let plain = Project::new(&db, "src/mod.pdx".into(), native, pdx_rules::bundled());
    assert_eq!(diagnostics(&db, plain), &[]);
    for &(kind, id) in identities {
        let before = &definitions(&db, marked).index[kind][id];
        let after = &definitions(&db, plain).index[kind][id];
        assert_eq!(before.len(), 1);
        assert_eq!(after.len(), 1);
        assert_eq!(before[0].subtypes, after[0].subtypes);
    }
}

#[test]
fn section_templates_use_the_ship_section_key() {
    golden(
        "hind: section_template = { key = hind entity = whale }",
        &[(
            "common/section_templates/mod.txt",
            "ship_section_template = {\n    key = hind\n    entity = whale\n}\n",
        )],
        &[("section_template", "hind")],
    );
}

#[test]
fn sprite_uses_the_first_declared_key_and_the_marker_id() {
    golden(
        r#"GFX_probe_icon: sprite = { texturefile = "gfx/interface/icons/probe.dds" }"#,
        &[("interface/mod.gfx", include_str!("fixtures/probe.gfx"))],
        &[("sprite", "GFX_probe_icon")],
    );
}

#[test]
fn shared_and_nested_roots_keep_explicit_names_and_subtype_keys() {
    golden(
        r#"GFX_a: sprite = { name = "GFX_a" texturefile = "a.dds" }
           GFX_b: sprite.framed_animated_sprite = { animation_rate_fps = 5 }
           red: text_color = { 255 0 0 }"#,
        &[("interface/mod.gfx", include_str!("fixtures/combined.gfx"))],
        &[
            ("sprite", "GFX_a"),
            ("sprite", "GFX_b"),
            ("text_color", "red"),
        ],
    );
}

#[test]
fn mesh_uses_the_first_path_and_required_key() {
    golden(
        r#"output_name = selected
           probe: model_mesh = { file = "gfx/models/probe.mesh" }"#,
        &[("gfx/models/selected.gfx", include_str!("fixtures/mesh.gfx"))],
        &[("model_mesh", "probe")],
    );
}

#[test]
fn fixed_file_ignores_output_name_and_combines_kinds() {
    golden(
        "output_name = ignored low_power: alert = {} warning: alert_icon = {}",
        &[("common/alerts.txt", include_str!("fixtures/alerts.txt"))],
        &[("alert", "low_power"), ("alert_icon", "warning")],
    );
}

#[test]
fn one_definition_per_file_uses_the_id_as_stem_and_omits_the_outer_block() {
    let body = include_str!("fixtures/economy.txt");
    golden(
        "alpha: diplomacy_economy = { once = {} per_relation = {} }
         beta: diplomacy_economy = { once = {} per_relation = {} }",
        &[
            ("common/diplomacy_economy/alpha.txt", body),
            ("common/diplomacy_economy/beta.txt", body),
        ],
        &[
            ("diplomacy_economy", "alpha"),
            ("diplomacy_economy", "beta"),
        ],
    );
}

#[test]
fn positive_and_negative_filters_share_the_default_extension() {
    golden(
        "star: solar_system_initializer = { class = sc_g }
         planets: solar_system_initializer_random_list = { star = 1 }",
        &[(
            "common/solar_system_initializers/mod.txt",
            include_str!("fixtures/random.txt"),
        )],
        &[
            ("solar_system_initializer", "star"),
            ("solar_system_initializer_random_list", "planets"),
        ],
    );
}

#[test]
fn invalid_markers_block_the_build_at_the_kind() {
    for (id, kind, fields) in [
        ("job", "swapped_job", ""),
        ("mod", "mod_descriptor", ""),
        ("icon", "sprite.missing", ""),
        ("icon", "sprite", "Name = other"),
        ("icon", "sprite", "name != icon"),
        ("icon", "sprite", "name = icon name = other"),
        ("hind", "section_template", "key = other"),
        ("probe.1", "event", ""),
        ("random_list", "solar_system_initializer", ""),
    ] {
        let db = Database::default();
        let source = format!("{id}: {kind} = {{ {fields} }}");
        let marked = project(&db, "src/mod.pdx", &source);
        let error = &diagnostics(&db, marked)[0];
        assert_eq!(error.code, Code::InvalidRegistryMarker);
        assert_eq!(&source[error.location.range.clone()], kind);
        assert!(checked_mod(&db, marked).is_none());
    }
}

#[test]
fn whole_file_ids_must_be_safe_and_unique() {
    for (ids, code) in [
        ("../outside", Code::InvalidOutputName),
        ("CON", Code::InvalidOutputName),
        ("same Same", Code::ConflictingOutputName),
    ] {
        let db = Database::default();
        let source = ids
            .split_whitespace()
            .map(|id| format!("{id}: diplomacy_economy = {{ once = {{}} per_relation = {{}} }}\n"))
            .collect::<String>();
        let p = project(&db, "src/mod.pdx", &source);
        assert_eq!(diagnostics(&db, p)[0].code, code);
        assert!(checked_mod(&db, p).is_none());
    }
}

#[test]
fn a_headed_block_cannot_replace_a_generated_definition_body() {
    for kind in ["sprite", "diplomacy_economy"] {
        let db = Database::default();
        let source = format!("probe: {kind} = rgb {{}}");
        let p = project(&db, "src/mod.pdx", &source);
        assert_eq!(diagnostics(&db, p)[0].code, Code::InvalidRegistryMarker);
        assert!(checked_mod(&db, p).is_none());
    }
}

#[test]
fn a_preserved_inline_call_cannot_supply_a_marker() {
    for declaration in [
        "GFX_x: sprite = {}",
        "trade: diplomacy_economy = { once = {} per_relation = {} }",
    ] {
        let db = Database::default();
        let files = vec![
            File::new(&db, "src/mod.pdx".into(), "inline_script = declare".into()),
            File::new(
                &db,
                "common/inline_scripts/declare.txt".into(),
                declaration.into(),
            ),
        ];
        let p = Project::new(&db, "src/mod.pdx".into(), files, pdx_rules::bundled());
        assert_eq!(diagnostics(&db, p)[0].code, Code::InvalidRegistryMarker);
        assert!(checked_mod(&db, p).is_none());
    }
}

#[test]
fn an_overlong_asset_filename_points_to_the_inherited_output_name() {
    let db = Database::default();
    let stem = "a".repeat(250);
    let source = format!("output_name = {stem}\nmodule = child");
    let files = vec![
        File::new(&db, "src/mod.pdx".into(), "module = audio".into()),
        File::new(&db, "src/audio.pdx".into(), source.clone().into()),
        File::new(
            &db,
            "src/audio/child.pdx".into(),
            "probe: sound = { file = test.wav }".into(),
        ),
    ];
    let p = Project::new(&db, "src/mod.pdx".into(), files, pdx_rules::bundled());
    let error = &diagnostics(&db, p)[0];
    assert_eq!(error.code, Code::InvalidOutputName);
    assert_eq!(error.location.path, Path::new("src/audio.pdx"));
    assert_eq!(&source[error.location.range.clone()], stem);
}

#[test]
fn an_id_ending_in_a_backslash_can_be_written_bare() {
    let db = Database::default();
    let marked = project(&db, "src/mod.pdx", r"GFX_probe\: sprite = {}");
    let result = render(checked_mod(&db, marked).unwrap());
    let text = str::from_utf8(&result.files[Path::new("interface/mod.gfx")]).unwrap();
    let plain = project(&db, "interface/mod.gfx", text);
    assert!(diagnostics(&db, plain).is_empty(), "{text}");
    assert!(definitions(&db, plain).index["sprite"].contains_key(r"GFX_probe\"));
}

#[test]
fn generated_fields_select_subtypes_and_report_bad_values_at_the_id() {
    let db = Database::default();
    let rules = pdx_rules::Rules::load(&[(
        "test.cwt",
        "
        types = { type[choice] = {
            path = game/common/choices
            name_field = name
            subtype[valid] = { name = allowed }
        } }
        enums = { enum[options] = { allowed } }
        choice = { name = enum[options] }
    ",
    )])
    .unwrap();
    let source = "allowed: choice = {} bad: choice = {}";
    let file = File::new(&db, "src/mod.pdx".into(), source.into());
    let p = Project::new(&db, "src/mod.pdx".into(), vec![file], rules.into());
    assert!(
        definitions(&db, p).index["choice"]["allowed"][0]
            .subtypes
            .contains("valid")
    );
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(&source[errors[0].location.range.clone()], "bad");
    assert!(checked_mod(&db, p).is_none());
}

#[test]
fn generated_ids_check_the_same_reference_alternatives_as_explicit_fields() {
    let db = Database::default();
    let rules = pdx_rules::Rules::load(&[(
        "test.cwt",
        "
        types = {
            type[technology] = { path = game/common/technology }
            type[building] = { path = game/common/buildings }
            type[choice] = { path = game/common/choices name_field = name }
        }
        choice = { name = <technology> name = <building> }
        ",
    )])
    .unwrap();
    let rules = std::sync::Arc::new(rules);
    for field in ["name = missing", ""] {
        let source = format!(
            "laser: technology = {{}}
            lab: building = {{}}
            laser: choice = {{}}
            lab: choice = {{}}
            missing: choice = {{ {field} }}"
        );
        let file = File::new(&db, "src/mod.pdx".into(), source.clone().into());
        let p = Project::builder("src/mod.pdx".into(), vec![file], rules.clone())
            .complete(true)
            .new(&db);
        let errors = diagnostics(&db, p);
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert_eq!(errors[0].code, Code::UnknownReference);
        let start = source.rfind("missing").unwrap();
        assert_eq!(errors[0].location.range, start..start + "missing".len());
        assert!(checked_mod(&db, p).is_none());
    }
}

#[test]
fn a_leading_inline_variable_does_not_hide_the_sprite_container() {
    let mut db = Database::default();
    let call = File::new(&db, "src/mod.pdx".into(), "inline_script = declare".into());
    let script = File::new(
        &db,
        "common/inline_scripts/declare.txt".into(),
        "@x = 1 spriteType = { name = GFX_probe }".into(),
    );
    let p = Project::new(
        &db,
        "src/mod.pdx".into(),
        vec![call, script],
        pdx_rules::bundled(),
    );
    let result = render(checked_mod(&db, p).unwrap());
    let text = str::from_utf8(&result.files[Path::new("interface/mod.gfx")]).unwrap();
    assert_eq!(text, "spriteTypes = {\n    inline_script = declare\n}\n");
    let plain = File::new(&db, "interface/mod.gfx".into(), text.into());
    let reloaded = Project::new(
        &db,
        "src/mod.pdx".into(),
        vec![plain, script],
        pdx_rules::bundled(),
    );
    assert!(definitions(&db, reloaded).index["sprite"].contains_key("GFX_probe"));

    use pdx_analysis::Setter;
    script
        .set_text(&mut db)
        .to("spriteType = { name = GFX_probe } bitmapfont = { name = font }".into());
    assert!(
        diagnostics(&db, p)
            .iter()
            .any(|d| d.code == Code::InvalidRegistryMarker)
    );
    assert!(checked_mod(&db, p).is_none());
}

#[test]
fn written_signatures_emit_native_scripts() {
    golden(
        r#"scripted_effect grant_resources<country>(ENERGY: float = 100, MINERALS?: float) {
    add_resource = { energy = $ENERGY$ }
    [[MINERALS] add_resource = { minerals = $MINERALS$ } ]
}
scripted_trigger check_flag<country>(FLAG: country_flag = known) {
    has_country_flag = prefix_$FLAG$
    has_country_flag = $FLAG|known$
    has_country_flag = $FLAG$
}"#,
        &[
            (
                "common/scripted_effects/mod.txt",
                include_str!("fixtures/grant_resources.txt"),
            ),
            (
                "common/scripted_triggers/mod.txt",
                include_str!("fixtures/check_flag.txt"),
            ),
        ],
        &[
            ("scripted_effect", "grant_resources"),
            ("scripted_trigger", "check_flag"),
        ],
    );
}

#[test]
fn written_effect_strips_scope_casts_and_quotes_string_defaults_once() {
    golden(
        r#"scripted_effect record<from: planet>(LABEL: string = "two words") {
    from as country = { log = "$LABEL$ / $LABEL$" }
    log = $LABEL$
}"#,
        &[(
            "common/scripted_effects/mod.txt",
            concat!(
                "record = {\n",
                "    from = { log = \"$LABEL|two words$ / $LABEL|two words$\" }\n",
                "    log = \"$LABEL|two words$\"\n",
                "}\n",
            ),
        )],
        &[("scripted_effect", "record")],
    );
}

#[test]
fn an_escaped_final_quote_belongs_to_the_default() {
    golden(
        r#"scripted_effect record<country>(LABEL: string = "say \"hi\"") {
    log = "$LABEL$"
    log = $LABEL$
}"#,
        &[(
            "common/scripted_effects/mod.txt",
            r#"record = {
    log = "$LABEL|say \"hi\"$"
    log = "$LABEL|say \"hi\"$"
}
"#,
        )],
        &[("scripted_effect", "record")],
    );
}

#[test]
fn script_blocks_and_native_quotes_emit_the_same_call() {
    for arguments in [
        r#"CONDITION = { is_colony=yes }
            ACTION = {
                # A comment must not swallow the rest of the line.
                set_planet_flag = recently_surveyed
            }"#,
        r#"CONDITION = "is_colony = yes"
            ACTION = "set_planet_flag = recently_surveyed""#,
    ] {
        golden(
            &format!(
                r#"scripted_effect apply_to_planets<country>(CONDITION: trigger<planet>, ACTION: effect<planet>) {{
    every_controlled_planet = {{
        limit = {{ $CONDITION$ }}
        $ACTION$
    }}
}}
survey: scripted_effect = {{ apply_to_planets = {{ {arguments} }} }}"#
            ),
            &[(
                "common/scripted_effects/mod.txt",
                include_str!("fixtures/script_blocks.txt"),
            )],
            &[
                ("scripted_effect", "apply_to_planets"),
                ("scripted_effect", "survey"),
            ],
        );
    }
}

#[test]
fn inferred_script_arguments_escape_inner_quotes_in_a_written_caller() {
    golden(
        r#"run: scripted_effect = { $ACTION$ }
scripted_effect caller<country>() {
    run = { ACTION = {
        log = "PDX181 two words"
        log = "path\\test \"ok\""
        if = { limit = { is_ai = yes } set_country_flag = done }
    } }
}"#,
        &[(
            "common/scripted_effects/mod.txt",
            include_str!("fixtures/script_quotes.txt"),
        )],
        &[("scripted_effect", "run"), ("scripted_effect", "caller")],
    );
}

#[test]
fn nested_calls_quote_only_script_parameters() {
    golden(
        r#"run: scripted_effect = { $ACTION$ [[OTHER] log = present ] }
scripted_effect caller<country>() {
    run = { ACTION = { run = { ACTION = { log = "nested" } } } OTHER = { key = value } }
}"#,
        &[(
            "common/scripted_effects/mod.txt",
            r#"run = {
    $ACTION$
    [[OTHER]
        log = present
    ]
}
caller = {
    run = { ACTION = "run = { ACTION = \"log = \\\"nested\\\"\" }" OTHER = { key = value } }
}
"#,
        )],
        &[("scripted_effect", "run"), ("scripted_effect", "caller")],
    );
}

#[test]
fn a_forwarded_guard_defers_checks_but_not_nested_quoting() {
    golden(
        r#"run: scripted_effect = { $ACTION$ }
maybe: scripted_effect = { [[ON] $ACTION$ ] }
scripted_effect caller<country>(ON: bool) {
    maybe = { ON = $ON$ ACTION = { run = { ACTION = { log = ok } } } }
}"#,
        &[(
            "common/scripted_effects/mod.txt",
            r#"run = {
    $ACTION$
}
maybe = {
    [[ON]
        $ACTION$
    ]
}
caller = {
    maybe = { ON = $ON$ ACTION = "run = { ACTION = \"log = ok\" }" }
}
"#,
        )],
        &[("scripted_effect", "caller")],
    );
}

#[test]
fn a_forwarded_guard_can_select_script_or_a_number() {
    golden(
        r#"run: scripted_effect = { $ACTION$ }
choose: scripted_effect = {
    [[ON] $ACTION$ ]
    [[!ON] add_resource = { energy = $ACTION$ } ]
}
scripted_effect caller<country>(ON: bool) {
    choose = { ON = $ON$ ACTION = { run = { ACTION = { log = ok } } } }
}"#,
        &[(
            "common/scripted_effects/mod.txt",
            r#"run = {
    $ACTION$
}
choose = {
    [[ON]
        $ACTION$
    ]
    [[!ON]
        add_resource = {
            energy = $ACTION$
        }
    ]
}
caller = {
    choose = { ON = $ON$ ACTION = "run = { ACTION = \"log = ok\" }" }
}
"#,
        )],
        &[("scripted_effect", "caller")],
    );
}

#[test]
fn missing_closing_braces_finish_script_arguments_and_their_callers() {
    let db = Database::default();
    for (caller, action, expected) in [
        (
            "caller: scripted_effect =",
            "log = ok",
            r#"ACTION = "log = ok""#,
        ),
        (
            "scripted_effect caller<country>()",
            "run = { ACTION = { log = ok",
            r#"ACTION = "run = { ACTION = \"log = ok\" }""#,
        ),
    ] {
        let source = format!(
            "run: scripted_effect = {{ $ACTION$ }}\n{caller} {{ run = {{ ACTION = {{ {action}"
        );
        let p = project(&db, "src/mod.pdx", &source);
        let errors = diagnostics(&db, p);
        assert!(
            !errors.is_empty() && errors.iter().all(|d| d.code == Code::UnclosedAtEof),
            "{errors:?}"
        );
        let rendered = render(checked_mod(&db, p).unwrap());
        let path = "common/scripted_effects/mod.txt";
        let text = str::from_utf8(&rendered.files[Path::new(path)]).unwrap();
        assert!(text.contains(expected), "{text}");
        assert_eq!(diagnostics(&db, project(&db, path, text)), &[], "{text}");
    }
}

#[test]
fn module_scope_cast_emits_a_plain_scope_link() {
    golden(
        "check_probe: scripted_trigger = { from as country = { is_nomadic = no } }",
        &[(
            "common/scripted_triggers/mod.txt",
            "check_probe = {\n    from = {\n        is_nomadic = no\n    }\n}\n",
        )],
        &[("scripted_trigger", "check_probe")],
    );
}
