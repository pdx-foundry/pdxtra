use pdx_analysis::{Database, File, Project, checked_mod, diagnostics};
use pdx_emit::render;
use std::path::Path;

#[test]
fn inline_event_matches_golden_files() {
    let db = Database::default();
    let source = r#"
        # pdx-ignore-next-line missing-field -- This minimal example omits the event picture.
        country_event = {
            id = resonance.1
            title = "The Hum Returns"
            desc = resonance.shared_desc
            option = { name = "Fascinating." }
            option = { name = "Ignore it." }
        }
    "#;
    let files = vec![
        File::new(&db, "src/mod.pdx".into(), "module = events".into()),
        File::new(
            &db,
            "src/events.pdx".into(),
            "output_name = story module = intro".into(),
        ),
        File::new(&db, "src/events/intro.pdx".into(), source.into()),
        File::new(
            &db,
            "localisation/shared_l_english.yml".into(),
            "﻿l_english:\n resonance.shared_desc:0 \"Shared\"".into(),
        ),
    ];
    let project = Project::new(&db, "src/mod.pdx".into(), files, pdx_rules::bundled());
    let checked =
        checked_mod(&db, project).unwrap_or_else(|| panic!("{:?}", diagnostics(&db, project)));
    let rendered = render(checked);
    assert_eq!(
        rendered.files[Path::new("events/story.txt")],
        include_bytes!("fixtures/inline.txt")
    );
    let path = Path::new("localisation/english/story_l_english.yml");
    let bytes = &rendered.files[path];
    assert_eq!(bytes, include_bytes!("fixtures/inline_l_english.yml"));
    let parsed = pdx_localization::read(path, str::from_utf8(bytes).unwrap());
    assert!(parsed.diagnostics.is_empty());
    assert_eq!(parsed.entries.len(), 3);
}

#[test]
fn conditional_text_options_and_tooltips_preserve_native_script() {
    let db = Database::default();
    let source = r#"country_event = {
        id = probe.7
        title = "tech_name"
        picture = "GFX_evt_space"
        desc = { trigger = { always = yes } text = "§Y[Root.GetName]§! $VALUE$\n$tech_name$" }
        desc = { trigger = { always = no } text = "Other" }
        option = { name = shared }
        option = {
            name = "Next"
            custom_tooltip = "First"
            custom_tooltip = "Second"
        }
    }"#;
    let files = vec![
        File::new(&db, "src/mod.pdx".into(), source.into()),
        File::new(
            &db,
            "localisation/shared_l_english.yml".into(),
            "﻿l_english:\n tech_name:0 \"Technology\"".into(),
        ),
    ];
    let project = Project::new(&db, "src/mod.pdx".into(), files, pdx_rules::bundled());
    let checked =
        checked_mod(&db, project).unwrap_or_else(|| panic!("{:?}", diagnostics(&db, project)));
    let rendered = render(checked);
    let script = str::from_utf8(&rendered.files[Path::new("events/mod.txt")]).unwrap();
    assert!(script.contains("title = probe.7.name"), "{script}");
    assert!(script.contains("picture = \"GFX_evt_space\""));
    assert!(
        script.contains(
            "trigger = {\n            always = yes\n        }\n        text = probe.7.desc"
        )
    );
    assert!(script.contains("text = probe.7.desc.2"));
    assert!(script.contains("name = shared"));
    assert!(script.contains("name = probe.7.b"));
    assert!(script.contains("custom_tooltip = probe.7.custom_tooltip\n"));
    assert!(script.contains("custom_tooltip = probe.7.custom_tooltip.2\n"));
    let path = Path::new("localisation/english/mod_l_english.yml");
    let yaml = str::from_utf8(&rendered.files[path]).unwrap();
    assert_eq!(
        yaml,
        concat!(
            "﻿l_english:\n",
            r#" probe.7.b:0 "Next"
 probe.7.custom_tooltip:0 "First"
 probe.7.custom_tooltip.2:0 "Second"
 probe.7.desc:0 "§Y[Root.GetName]§! $VALUE$\n$tech_name$"
 probe.7.desc.2:0 "Other"
 probe.7.name:0 "tech_name"
"#
        )
    );
}

#[test]
fn scripted_effect_keeps_substitutions_in_the_translation() {
    let db = Database::default();
    let file = File::new(
        &db,
        "src/mod.pdx".into(),
        r#"scripted_effect explain<country>() {
    custom_tooltip = "§G$VALUE$§! [Root.GetName]"
}"#
        .into(),
    );
    let project = Project::new(&db, "src/mod.pdx".into(), vec![file], pdx_rules::bundled());
    let checked =
        checked_mod(&db, project).unwrap_or_else(|| panic!("{:?}", diagnostics(&db, project)));
    let rendered = render(checked);
    let script =
        str::from_utf8(&rendered.files[Path::new("common/scripted_effects/mod.txt")]).unwrap();
    assert!(
        script.contains("custom_tooltip = explain.custom_tooltip"),
        "{script}"
    );
    let yaml = str::from_utf8(&rendered.files[Path::new("localisation/english/mod_l_english.yml")])
        .unwrap();
    assert!(yaml.contains("§G$VALUE$§! [Root.GetName]"));
}

#[test]
fn only_rule_selected_fields_change_and_templates_apply_to_the_file_key() {
    let db = Database::default();
    let rules = pdx_rules::Rules::load(&[(
        "test.cwt",
        r#"
        types = { type[example] = { path = "game/common/example" name_field = key } }
        example = {
            key = localisation
            text = localisation_inline
            label = scalar
            label = localisation_synced
            prefix = localisation|pre_$
            title = scalar
        }
    "#,
    )])
    .unwrap();
    let script = File::new(
        &db,
        "src/mod.pdx".into(),
        r#"probe: example = {
        text = "Text" label = "Label" prefix = "Prefixed" title = "Literal"
    }"#
        .into(),
    );
    let project = Project::new(&db, "src/mod.pdx".into(), vec![script], rules.into());
    let checked =
        checked_mod(&db, project).unwrap_or_else(|| panic!("{:?}", diagnostics(&db, project)));
    let rendered = render(checked);
    let script = str::from_utf8(&rendered.files[Path::new("common/example/mod.txt")]).unwrap();
    assert!(script.contains("key = \"probe\""), "{script}");
    assert!(script.contains("title = \"Literal\""));
    assert!(script.contains("prefix = probe.prefix"));
    let yaml = str::from_utf8(&rendered.files[Path::new("localisation/english/mod_l_english.yml")])
        .unwrap();
    assert_eq!(
        yaml,
        "﻿l_english:\n pre_probe.prefix:0 \"Prefixed\"\n probe.label:0 \"Label\"\n probe.text:0 \"Text\"\n"
    );
}

#[test]
fn typed_block_text_shares_the_callers_numbering_and_native_literals_stay_literal() {
    let db = Database::default();
    let source = r#"
        scripted_effect apply<country>(ACTION: effect<country>) { $ACTION$ }
        scripted_effect try_create<country>() {
            custom_tooltip = "First"
            apply = { ACTION = { custom_tooltip = "Block $VALUE$" } }
            apply = { ACTION = "custom_tooltip = \"native_key\"" }
            custom_tooltip = "Last"
        }
        scripted_effect make_ship<fleet>() {
            create_ship = { design = "last_created_design" }
        }
        country_event = {
            id = probe.1
            hide_window = yes
            immediate = { create_random_fleet = { size = 1 ship_designs = { { design = "My Design" } } } }
        }
    "#;
    let script = File::new(&db, "src/mod.pdx".into(), source.into());
    let project = Project::new(
        &db,
        "src/mod.pdx".into(),
        vec![script],
        pdx_rules::bundled(),
    );
    let checked =
        checked_mod(&db, project).unwrap_or_else(|| panic!("{:?}", diagnostics(&db, project)));
    let result = render(checked);
    let effects =
        str::from_utf8(&result.files[Path::new("common/scripted_effects/mod.txt")]).unwrap();
    assert!(
        effects.contains(r#"ACTION = "custom_tooltip = try_create.custom_tooltip.2""#),
        "{effects}"
    );
    assert!(effects.contains(r#"design = "last_created_design""#));
    assert!(effects.contains(r#"ACTION = "custom_tooltip = \"native_key\"""#));
    let yaml =
        str::from_utf8(&result.files[Path::new("localisation/english/mod_l_english.yml")]).unwrap();
    assert_eq!(
        yaml,
        concat!(
            "﻿l_english:\n",
            r#" probe.1.design:0 "My Design"
 try_create.custom_tooltip:0 "First"
 try_create.custom_tooltip.2:0 "Block $VALUE$"
 try_create.custom_tooltip.3:0 "Last"
"#
        )
    );
}

#[test]
fn definition_references_select_the_localized_block() {
    let db = Database::default();
    let rules = pdx_rules::Rules::load(&[(
        "test.cwt",
        r#"
        types = {
            type[example] = { path = "game/common/example" }
            type[first] = { path = "game/common/first" }
            type[second] = { path = "game/common/second" }
        }
        example = {
            detail = { ref = <first> text = scalar }
            detail = { ref = <second> text = localisation }
        }
    "#,
    )])
    .unwrap();
    let script = File::new(
        &db,
        "src/mod.pdx".into(),
        r#"
        target: second = {}
        probe: example = { detail = { ref = target text = "Hello" } }
    "#
        .into(),
    );
    let project = Project::builder("src/mod.pdx".into(), vec![script], rules.into())
        .complete(true)
        .new(&db);
    let checked =
        checked_mod(&db, project).unwrap_or_else(|| panic!("{:?}", diagnostics(&db, project)));
    let result = render(checked);
    let text = str::from_utf8(&result.files[Path::new("common/example/mod.txt")]).unwrap();
    assert!(text.contains("text = probe.detail"), "{text}");
}

#[test]
fn fixed_fields_match_golden_files_in_each_target_language() {
    let db = Database::default();
    let script = File::new(
        &db,
        "src/mod.pdx".into(),
        r#"
        output_name = discovery
        # pdx-ignore-next-line missing-field -- The example omits weight and cost.
        tech_resonance: technology = {
            name = "Crystal Resonance Theory"
            desc = tech_resonance_shared_desc
            area = physics
            tier = 2
            category = { particles }
        }
    "#
        .into(),
    );
    let library = |language: &str| {
        let file = File::new(
            &db,
            format!("localisation/shared_l_{language}.yml").into(),
            format!("﻿l_{language}:\n tech_resonance_shared_desc:0 \"Shared\"\n").into(),
        );
        let project = Project::new(&db, "src/mod.pdx".into(), vec![file], pdx_rules::bundled());
        let mut facts = pdx_analysis::facts(&db, project);
        for (kind, id) in [
            ("technology_tier", "2"),
            ("technology_category", "particles"),
        ] {
            facts
                .ids
                .entry(kind.into())
                .or_default()
                .entry(id.into())
                .or_default();
        }
        facts.into()
    };
    let project = Project::builder("src/mod.pdx".into(), vec![script], pdx_rules::bundled())
        .vanilla(Some(library("english")))
        .dependencies(vec![("dep".into(), library("french"))])
        .new(&db);
    let checked =
        checked_mod(&db, project).unwrap_or_else(|| panic!("{:?}", diagnostics(&db, project)));
    let rendered = render(checked);
    assert_eq!(rendered.files.len(), 3);
    assert_eq!(
        rendered.files[Path::new("common/technology/discovery.txt")],
        include_bytes!("fixtures/discovery.txt")
    );
    for (language, expected) in [
        (
            "english",
            include_bytes!("fixtures/discovery_l_english.yml").as_slice(),
        ),
        (
            "french",
            include_bytes!("fixtures/discovery_l_french.yml").as_slice(),
        ),
    ] {
        let path = format!("localisation/{language}/discovery_l_{language}.yml");
        let bytes = &rendered.files[Path::new(&path)];
        assert_eq!(bytes, expected);
        assert!(
            pdx_localization::read(Path::new(&path), str::from_utf8(bytes).unwrap())
                .diagnostics
                .is_empty()
        );
    }
}

#[test]
fn decision_keeps_native_name_and_desc() {
    let db = Database::default();
    let script = File::new(
        &db,
        "src/mod.pdx".into(),
        r#"probe: decision = { name = "Act" desc = existing }"#.into(),
    );
    let project = Project::new(
        &db,
        "src/mod.pdx".into(),
        vec![script],
        pdx_rules::bundled(),
    );
    let checked =
        checked_mod(&db, project).unwrap_or_else(|| panic!("{:?}", diagnostics(&db, project)));
    let rendered = render(checked);
    assert_eq!(
        rendered.files[Path::new("common/decisions/mod.txt")],
        b"probe = {\n    name = probe.name\n    desc = existing\n}\n"
    );
    assert_eq!(
        rendered.files[Path::new("localisation/english/mod_l_english.yml")],
        "﻿l_english:\n probe.name:0 \"Act\"\n".as_bytes()
    );
}

#[test]
fn self_reference_needs_no_generated_file_and_links_follow_generated_targets() {
    let mut db = Database::default();
    let rules = pdx_rules::Rules::load(&[(
        "test.cwt",
        r#"
        types = { type[example] = { path = "game/common/example" localisation = { name = "$" } } }
    "#,
    )])
    .unwrap();
    let script = File::new(
        &db,
        "src/mod.pdx".into(),
        "a: example = { name = a }".into(),
    );
    let file = File::new(
        &db,
        "localisation/shared_l_french.yml".into(),
        "﻿l_french:\n a:0 \"A\"".into(),
    );
    let project = Project::builder("src/mod.pdx".into(), vec![script, file], rules.into())
        .complete(true)
        .new(&db);
    let render_project = |db: &Database| {
        render(checked_mod(db, project).unwrap_or_else(|| panic!("{:?}", diagnostics(db, project))))
    };
    let rendered = render_project(&db);
    assert_eq!(rendered.files.len(), 1);
    assert_eq!(
        rendered.files[Path::new("common/example/mod.txt")],
        b"a = {\n}\n"
    );
    use pdx_analysis::Setter;
    script.set_text(&mut db).to(
        r#"b: example = { name = c } c: example = { name = d } d: example = { name = "D" }"#.into(),
    );
    let rendered = render_project(&db);
    assert_eq!(
        rendered.files[Path::new("localisation/english/mod_l_english.yml")],
        "﻿l_english:\n b:0 \"$c$\"\n c:0 \"$d$\"\n d:0 \"D\"\n".as_bytes()
    );
}

#[test]
fn suppressed_invalid_fields_stay_out_of_native_script() {
    let db = Database::default();
    let script = File::new(
        &db,
        "src/mod.pdx".into(),
        r#"
        tech_probe: technology = {
            name = "Probe"
            # pdx-ignore-next-line duplicate-field
            name = "Other"
            # pdx-ignore-next-line invalid-value
            desc = {}
            area = physics tier = 2 category = { particles } cost = 100 weight = 10
        }"#
        .into(),
    );
    let project = Project::new(
        &db,
        "src/mod.pdx".into(),
        vec![script],
        pdx_rules::bundled(),
    );
    let checked =
        checked_mod(&db, project).unwrap_or_else(|| panic!("{:?}", diagnostics(&db, project)));
    let rendered = render(checked);
    let script = str::from_utf8(&rendered.files[Path::new("common/technology/mod.txt")]).unwrap();
    assert!(
        !script.contains("name") && !script.contains("desc"),
        "{script}"
    );
}

#[test]
fn known_modifier_id_keeps_its_native_field() {
    let db = Database::default();
    let script = File::new(
        &db,
        "src/mod.pdx".into(),
        "name: static_modifier = {} probe: static_modifier = { name = 0.25 }".into(),
    );
    let project = Project::builder("src/mod.pdx".into(), vec![script], pdx_rules::bundled())
        .complete(true)
        .new(&db);
    let checked =
        checked_mod(&db, project).unwrap_or_else(|| panic!("{:?}", diagnostics(&db, project)));
    let rendered = render(checked);
    let script =
        str::from_utf8(&rendered.files[Path::new("common/static_modifiers/mod.txt")]).unwrap();
    assert!(script.contains("name = 0.25"), "{script}");
}

#[test]
fn translated_event_and_pinned_option_match_golden_files() {
    let mut db = Database::default();
    let event = |options: &str| {
        format!(
            r#"
        output_name = story
        # pdx-ignore-next-line missing-field -- Minimal example omits the picture and description.
        country_event = {{
            id = resonance.1
            title = {{
                english = "The Hum Returns"
                french = "Le bourdonnement revient"
            }}
            {options}
        }}
    "#
        )
    };
    let listen = r#"option = { name = { key = resonance.1.listen english = "Listen." } }"#;
    let ignore = r#"option = { name = "Ignore it." }"#;
    let script = File::new(
        &db,
        "src/mod.pdx".into(),
        event(&format!("{listen} {ignore}")).into(),
    );
    let german = File::new(
        &db,
        "localisation/german/x_l_german.yml".into(),
        "﻿l_german:\n resonance.1.name:0 \"Das Summen kehrt zurück\"\n".into(),
    );
    let project = Project::new(
        &db,
        "src/mod.pdx".into(),
        vec![script, german],
        pdx_rules::bundled(),
    );
    let build = |db: &Database| {
        render(checked_mod(db, project).unwrap_or_else(|| panic!("{:?}", diagnostics(db, project))))
    };
    let rendered = build(&db);
    assert_eq!(rendered.files.len(), 3);
    let path = Path::new("events/story.txt");
    assert_eq!(
        rendered.files[path],
        include_bytes!("fixtures/translated.txt")
    );
    for (language, expected) in [
        (
            "english",
            include_bytes!("fixtures/translated_l_english.yml").as_slice(),
        ),
        (
            "french",
            include_bytes!("fixtures/translated_l_french.yml").as_slice(),
        ),
    ] {
        let file = format!("localisation/{language}/story_l_{language}.yml");
        let bytes = &rendered.files[Path::new(&file)];
        assert_eq!(bytes, expected);
        let read = pdx_localization::read(Path::new(&file), str::from_utf8(bytes).unwrap());
        assert!(read.diagnostics.is_empty());
    }
    assert!(
        pdx_analysis::facts(&db, project).localization.usable["resonance.1.name"]
            .contains(&("l_german".into(), pdx_localization::Layer::Ordinary))
    );

    use pdx_analysis::Setter;
    script
        .set_text(&mut db)
        .to(event(&format!("{ignore} {listen}")).into());
    let reversed = build(&db);
    let text = str::from_utf8(&reversed.files[path]).unwrap();
    assert!(
        text.find("name = resonance.1.a").unwrap()
            < text.find("name = resonance.1.listen").unwrap()
    );
}

#[test]
fn french_only_blocks_work_in_fixed_fields_conditions_and_script_arguments() {
    let db = Database::default();
    let source = r#"
        tech_x: technology = {
            name = { french = "Nom" }
            desc = { french = "Détails" }
            area = physics tier = 2 category = { particles } cost = 100 weight = 10
        }
        country_event = {
            id = probe.1
            title = { key = probe.title french = "Titre" }
            picture = GFX_evt_space
            desc = {}
            desc = { trigger = { always = yes } text = { french = "Texte" } }
            option = { name = shared }
        }
        scripted_effect apply<country>(ACTION: effect<country>) { $ACTION$ }
        scripted_effect explain<country>() {
            custom_tooltip={key=tip french="§G$VALUE$§!"}log=ok
            apply = { ACTION = { custom_tooltip = { french = "Autre" } } }
        }
    "#;
    let script = File::new(&db, "src/mod.pdx".into(), source.into());
    let project = Project::new(
        &db,
        "src/mod.pdx".into(),
        vec![script],
        pdx_rules::bundled(),
    );
    let result = render(
        checked_mod(&db, project).unwrap_or_else(|| panic!("{:?}", diagnostics(&db, project))),
    );
    let file = |path: &str| str::from_utf8(&result.files[Path::new(path)]).unwrap();
    assert!(
        !result
            .files
            .contains_key(Path::new("localisation/english/mod_l_english.yml"))
    );
    assert_eq!(
        file("localisation/french/mod_l_french.yml"),
        "﻿l_french:\n explain.custom_tooltip:0 \"Autre\"\n probe.1.desc:0 \"Texte\"\n probe.title:0 \"Titre\"\n tech_x:0 \"Nom\"\n tech_x_desc:0 \"Détails\"\n tip:0 \"§G$VALUE$§!\"\n"
    );
    let event = file("events/mod.txt");
    assert!(event.contains("title = probe.title"));
    assert!(event.contains("trigger = {") && event.contains("text = probe.1.desc"));
    let tech = file("common/technology/mod.txt");
    assert!(!tech.contains("name") && !tech.contains("desc"));
    let script = file("common/scripted_effects/mod.txt");
    assert!(script.contains("custom_tooltip=tip log=ok"), "{script}");
    assert!(
        script.contains(r#"ACTION = "custom_tooltip = explain.custom_tooltip""#),
        "{script}"
    );
}

#[test]
fn all_reader_languages_round_trip_through_a_localization_alias() {
    let db = Database::default();
    let rules = pdx_rules::Rules::load(&[(
        "test.cwt",
        r#"
        types = { type[example] = { path = "game/common/example" } }
        single_alias[label] = localisation
        example = { title = single_alias_right[label] }
    "#,
    )])
    .unwrap();
    let translations = pdx_localization::LANGUAGES
        .iter()
        .map(|marker| {
            let name = marker.strip_prefix("l_").unwrap();
            format!(r#"{name} = "Text in {name}""#)
        })
        .collect::<Vec<_>>()
        .join(" ");
    let source = format!("probe: example = {{ title = {{ {translations} }} }}");
    let file = File::new(&db, "src/mod.pdx".into(), source.into());
    let project = Project::new(&db, "src/mod.pdx".into(), vec![file], rules.into());
    let rendered = render(
        checked_mod(&db, project).unwrap_or_else(|| panic!("{:?}", diagnostics(&db, project))),
    );
    for marker in pdx_localization::LANGUAGES {
        let name = marker.strip_prefix("l_").unwrap();
        let path = format!("localisation/{name}/mod_{marker}.yml");
        let path = Path::new(&path);
        let read = pdx_localization::read(path, str::from_utf8(&rendered.files[path]).unwrap());
        assert!(read.diagnostics.is_empty());
        assert_eq!(read.entries.len(), 1);
        assert_eq!(read.entries[0].key.name, "probe.title");
        assert_eq!(read.entries[0].text, format!("Text in {name}"));
    }
}

#[test]
fn native_name_blocks_keep_their_key_and_variable_strings() {
    let db = Database::default();
    let source = r#"notify: scripted_effect = {
        set_name = { key = existing variable_string = planet }
        set_name = { key = existing }
        set_name = { key = pinned french = "Nom" }
    }"#;
    let file = File::new(&db, "src/mod.pdx".into(), source.into());
    let project = Project::new(&db, "src/mod.pdx".into(), vec![file], pdx_rules::bundled());
    let result = render(
        checked_mod(&db, project).unwrap_or_else(|| panic!("{:?}", diagnostics(&db, project))),
    );
    let script =
        str::from_utf8(&result.files[Path::new("common/scripted_effects/mod.txt")]).unwrap();
    assert_eq!(script.matches("key = existing").count(), 2);
    assert!(script.contains("variable_string = planet"));
    assert!(script.contains("set_name = pinned"));
    assert_eq!(
        result.files[Path::new("localisation/french/mod_l_french.yml")],
        "﻿l_french:\n pinned:0 \"Nom\"\n".as_bytes()
    );
}
