use pdx_analysis::{
    Argument, Code, Database, Facts, File, FileInventory, Project, Setter, Severity, diagnostics,
    facts,
};
use std::sync::Arc;

fn sprites(db: &Database, declarations: &str) -> File {
    File::new(
        db,
        "interface/pictures.gfx".into(),
        format!("spriteTypes = {{ {declarations} }}").into(),
    )
}

fn library(db: &Database, declarations: &str, files: &[&str]) -> Arc<Facts> {
    let mut inventory = FileInventory::default();
    for file in files {
        inventory.insert(file.as_ref());
    }
    let p = Project::builder(
        "src/mod.pdx".into(),
        vec![sprites(db, declarations)],
        pdx_rules::bundled(),
    )
    .inventory(inventory)
    .new(db);
    facts(db, p).into()
}

fn picture(db: &Database, id: &str) -> File {
    File::new(db, "events/probe.txt".into(),
        format!(r#"country_event = {{ id = test.1 title = title desc = desc picture = "{id}" is_triggered_only = yes option = {{ name = choice }} }}"#).into())
}

#[test]
fn local_missing_texture_is_reported_once_on_the_path_even_if_unused() {
    let mut db = Database::default();
    let file = sprites(
        &db,
        r#"spriteType = { name = GFX_picture texturefile = "gfx/picture.dds" }"#,
    );
    let event = picture(&db, "GFX_picture");
    let project = Project::builder("src/mod.pdx".into(), vec![file], pdx_rules::bundled())
        .complete(true)
        .new(&db);
    for files in [vec![file], vec![file, event]] {
        project.set_files(&mut db).to(files);
        let errors: Vec<_> = diagnostics(&db, project)
            .iter()
            .filter(|d| d.code == Code::MissingTexture)
            .collect();
        assert_eq!(errors.len(), 1);
        let error = errors[0];
        assert_eq!(error.severity, Severity::Error);
        assert_eq!(&error.location.path, file.path(&db));
        assert_eq!(
            &file.text(&db)[error.location.range.clone()],
            "gfx/picture.dds"
        );
        assert_eq!(error.arguments, [Argument::Id("gfx/picture.dds".into())]);
    }
}

#[test]
fn library_chain_is_checked_only_when_reached_and_only_with_complete_inputs() {
    let mut db = Database::default();
    let event = picture(&db, "child");
    let vanilla = library(
        &db,
        "spriteType = { name = child parent = base } spriteType = { name = unused parent = absent }",
        &[],
    );
    let alpha = library(
        &db,
        "spriteType = { name = base sprite_sheet_sprite_type = sheet } spriteType = { name = sheet texturefile = gfx/base.dds }",
        &[],
    );
    let p = Project::builder("src/mod.pdx".into(), vec![event], pdx_rules::bundled())
        .dependencies(vec![("alpha".into(), alpha)])
        .new(&db);
    assert!(
        !diagnostics(&db, p)
            .iter()
            .any(|d| d.code == Code::MissingTexture)
    );
    p.set_vanilla(&mut db).to(Some(vanilla));
    let errors: Vec<_> = diagnostics(&db, p)
        .iter()
        .filter(|d| d.code == Code::MissingTexture)
        .collect();
    assert_eq!(errors.len(), 1);
    let error = errors[0];
    assert_eq!(&event.text(&db)[error.location.range.clone()], "child");
    assert_eq!(
        error.arguments,
        [
            Argument::Id("child".into()),
            Argument::Id("base".into()),
            Argument::Id("sheet".into()),
            Argument::Id("gfx/base.dds".into()),
            Argument::Library("alpha, vanilla".into()),
        ]
    );
    p.set_missing_dependency(&mut db).to(true);
    assert!(
        !diagnostics(&db, p)
            .iter()
            .any(|d| d.code == Code::MissingTexture)
    );
}

#[test]
fn alternatives_warn_only_if_load_order_can_change_the_result() {
    let mut db = Database::default();
    let event = picture(&db, "shared");
    let a = library(
        &db,
        "spriteType = { name = shared texturefile = gfx/a.dds }",
        &[],
    );
    let b = library(
        &db,
        "spriteType = { name = shared texturefile = gfx/b.dds }",
        &[],
    );
    let project = Project::builder("src/mod.pdx".into(), vec![event], pdx_rules::bundled())
        .complete(true)
        .new(&db);
    for deps in [
        vec![("alpha".into(), a.clone()), ("beta".into(), b.clone())],
        vec![("beta".into(), b), ("alpha".into(), a)],
    ] {
        project.set_dependencies(&mut db).to(deps);
        let mut inventory = FileInventory::default();
        for expected in [
            Some((Code::MissingTexture, Severity::Error)),
            Some((Code::ConflictingSprite, Severity::Warning)),
            None,
        ] {
            project.set_inventory(&mut db).to(inventory.clone());
            let errors: Vec<_> = diagnostics(&db, project)
                .iter()
                .filter(|d| matches!(d.code, Code::MissingTexture | Code::ConflictingSprite))
                .collect();
            assert_eq!(errors.len(), usize::from(expected.is_some()));
            if let Some((code, severity)) = expected {
                assert_eq!((errors[0].code, errors[0].severity), (code, severity));
                assert_eq!(&event.text(&db)[errors[0].location.range.clone()], "shared");
            }
            inventory.insert(
                if inventory.contains("gfx/a.dds") {
                    "gfx/b.dds"
                } else {
                    "gfx/a.dds"
                }
                .as_ref(),
            );
        }
    }
}

#[test]
fn paths_accept_repeated_slashes_and_dds_for_tga_but_not_the_reverse() {
    let db = Database::default();
    let file = sprites(
        &db,
        r#"
        spriteType = { name = ok texturefile = "gfx//ui\\test.tga" }
        spriteType = { name = bad texturefile = "gfx/ui/missing.dds" }
    "#,
    );
    let p = Project::builder("src/mod.pdx".into(), vec![file], pdx_rules::bundled())
        .vanilla(Some(library(
            &db,
            "",
            &["GFX/UI/Test.dds", "gfx/ui/missing.tga"],
        )))
        .new(&db);
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(
        errors[0].arguments,
        [Argument::Id("gfx/ui/missing.dds".into())]
    );
}

#[test]
fn subtypes_snippets_and_gui_pairs_check_the_selected_sprite_at_the_original_value() {
    let db = Database::default();
    let rules = pdx_rules::Rules::load(&[(
        "probe.cwt",
        r#"
        types = {
            type[test] = { path = game/common/test }
            type[sprite] = { path = "game/interface" subtype[normal] = {} subtype[progressbar] = {} }
        }
        test = {
            picture = <sprite.progressbar>
            normal = <sprite.normal>
            icons = <sprite>|$_locked,$_unlocked
            icon = <sprite>|GFX_$
            overrides = { value[gui_element_name]:<sprite> }
        }
    "#,
    )])
    .unwrap();
    let source = r#"probe: test = { picture = GFX_id normal = GFX_id icons = test icon = id overrides = { "background:missing" } }"#;
    let file = File::new(&db, "src/mod.pdx".into(), source.into());
    let vanilla = library(
        &db,
        "spriteType = { name = GFX_id } spriteType = { name = test_locked }",
        &[],
    );
    let p = Project::builder("src/mod.pdx".into(), vec![file], rules.into())
        .vanilla(Some(vanilla))
        .new(&db);
    let errors = diagnostics(&db, p);
    assert_eq!(
        errors
            .iter()
            .map(|d| (&source[d.location.range.clone()], d.code))
            .collect::<Vec<_>>(),
        [
            ("GFX_id", Code::UnknownReference),
            ("test", Code::UnknownReference),
            ("missing", Code::UnknownReference)
        ],
        "{errors:?}"
    );
    assert_eq!(
        errors[0].arguments[1],
        Argument::ExpectedKind("sprite.progressbar".into())
    );
    assert_eq!(errors[1].arguments[0], Argument::Id("test_unlocked".into()));
}

#[test]
fn cycle_is_reported_on_a_parent_in_the_loop() {
    let db = Database::default();
    let file = sprites(
        &db,
        "spriteType = { name = a parent = b } spriteType = { name = b parent = c } spriteType = { name = c parent = b }",
    );
    let project = Project::builder("src/mod.pdx".into(), vec![file], pdx_rules::bundled())
        .complete(true)
        .new(&db);
    let errors = diagnostics(&db, project);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].code, Code::CircularSprite);
    assert_eq!(&file.text(&db)[errors[0].location.range.clone()], "c");
}

#[test]
fn subtype_excludes_broken_declarations_of_the_same_name_in_one_library() {
    let db = Database::default();
    let rules = pdx_rules::Rules::load(&[(
        "probe.cwt",
        r#"
        types = {
            type[test] = { path = game/common/test }
            type[sprite] = { path = "game/interface" subtype[progressbar] = {} }
        }
        test = { picture = <sprite.progressbar> }
    "#,
    )])
    .unwrap();
    let file = File::new(
        &db,
        "src/mod.pdx".into(),
        "probe: test = { picture = shared }".into(),
    );
    let vanilla = library(
        &db,
        "spriteType = { name = shared texturefile = gone.dds } progressbartype = { name = shared texturefile1 = exists.dds }",
        &["exists.dds"],
    );
    let p = Project::builder("src/mod.pdx".into(), vec![file], rules.into())
        .vanilla(Some(vanilla))
        .new(&db);
    assert!(diagnostics(&db, p).is_empty(), "{:?}", diagnostics(&db, p));
}

#[test]
fn missing_library_parent_names_the_missing_id_and_retains_the_chain() {
    let db = Database::default();
    let event = picture(&db, "child");
    let vanilla = library(
        &db,
        "spriteType = { name = child parent = base } spriteType = { name = base parent = gone }",
        &[],
    );
    let p = Project::builder("src/mod.pdx".into(), vec![event], pdx_rules::bundled())
        .vanilla(Some(vanilla))
        .new(&db);
    let error = diagnostics(&db, p)
        .iter()
        .find(|d| d.arguments.first() == Some(&Argument::Id("gone".into())))
        .unwrap();
    assert_eq!(error.code, Code::UnknownReference);
    assert_eq!(&event.text(&db)[error.location.range.clone()], "child");
    assert_eq!(
        error.arguments[2..],
        [
            Argument::Id("child".into()),
            Argument::Id("base".into()),
            Argument::Library("vanilla".into())
        ]
    );
}

#[test]
fn missing_texture_does_not_hide_a_parent_cycle() {
    let db = Database::default();
    let file = sprites(
        &db,
        "spriteType = { name = a texturefile = a.dds parent = b } spriteType = { name = b texturefile = b.dds parent = a }",
    );
    let project = Project::builder("src/mod.pdx".into(), vec![file], pdx_rules::bundled())
        .complete(true)
        .new(&db);
    let errors = diagnostics(&db, project);
    assert_eq!(
        errors
            .iter()
            .filter(|d| d.code == Code::MissingTexture)
            .count(),
        2
    );
    assert_eq!(
        errors
            .iter()
            .filter(|d| d.code == Code::CircularSprite)
            .count(),
        1
    );
}

#[test]
fn repeated_library_chains_share_their_missing_texture_result() {
    let db = Database::default();
    let event = picture(&db, "frame0");
    let mut declarations = String::new();
    for n in 0..30 {
        declarations.push_str(&format!(
            "spriteType = {{ name = frame{n} parent = frame{} }} ",
            n + 1
        ));
    }
    declarations.push_str("spriteType = { name = frame30 texturefile = missing.dds }");
    let facts = library(&db, &declarations, &[]);
    let p = Project::builder("src/mod.pdx".into(), vec![event], pdx_rules::bundled())
        .complete(true)
        .dependencies(vec![
            ("alpha".into(), facts.clone()),
            ("beta".into(), facts),
        ])
        .new(&db);
    let errors = diagnostics(&db, p);
    assert_eq!(
        errors
            .iter()
            .filter(|d| d.code == Code::MissingTexture)
            .count(),
        1
    );
}

#[test]
fn optional_text_still_checks_a_known_sprite_and_accepts_free_text() {
    let db = Database::default();
    let file = File::new(&db, "common/scripted_loc/test.txt".into(),
        "defined_text = { name = test text = { localization_key = GFX_broken } default = arbitrary }".into());
    let vanilla = library(
        &db,
        "spriteType = { name = GFX_broken texturefile = gone.dds }",
        &[],
    );
    let p = Project::builder("src/mod.pdx".into(), vec![file], pdx_rules::bundled())
        .vanilla(Some(vanilla))
        .new(&db);
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].code, Code::MissingTexture);
}

#[test]
fn a_missing_generated_name_does_not_hide_a_broken_texture_on_another() {
    let db = Database::default();
    let rules = pdx_rules::Rules::load(&[(
        "probe.cwt",
        r#"
        types = { type[test] = { path = game/common/test } type[sprite] = { path = "game/interface" } }
        test = { icons = <sprite>|$_locked,$_unlocked }
    "#,
    )])
    .unwrap();
    let file = File::new(
        &db,
        "src/mod.pdx".into(),
        "probe: test = { icons = test }".into(),
    );
    let vanilla = library(
        &db,
        "spriteType = { name = test_unlocked texturefile = gone.dds }",
        &[],
    );
    let p = Project::builder("src/mod.pdx".into(), vec![file], rules.into())
        .vanilla(Some(vanilla))
        .new(&db);
    let errors = diagnostics(&db, p);
    assert_eq!(
        errors.iter().map(|d| d.code).collect::<Vec<_>>(),
        [Code::UnknownReference, Code::MissingTexture]
    );
}

#[test]
fn a_working_library_alternative_keeps_a_broken_local_sprite_from_blocking_the_build() {
    let db = Database::default();
    let file = sprites(
        &db,
        "spriteType = { name = shared texturefile = missing.dds }",
    );
    let gui = File::new(
        &db,
        "interface/example.gui".into(),
        "guiTypes = { browserType = { name = example spriteType = shared } }".into(),
    );
    let vanilla = library(
        &db,
        "spriteType = { name = shared texturefile = present.dds }",
        &["present.dds"],
    );
    let p = Project::builder("src/mod.pdx".into(), vec![file, gui], pdx_rules::bundled())
        .vanilla(Some(vanilla))
        .new(&db);
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].severity, Severity::Warning);
    assert_eq!(errors[0].code, Code::ConflictingSprite);
    assert_eq!(&errors[0].location.path, gui.path(&db));
    assert_eq!(&errors[0].related[0].path, file.path(&db));
}

#[test]
fn marked_sprites_have_the_same_asset_checks_as_plain_sprites() {
    let mut db = Database::default();
    let source = r#"GFX_picture: sprite = { texturefile = "gfx/picture.dds" }"#;
    let marked = File::new(&db, "src/pictures.pdx".into(), source.into());
    let native = sprites(
        &db,
        r#"spriteType = { name = GFX_picture texturefile = "gfx/picture.dds" }"#,
    );
    let project = Project::builder(
        "src/pictures.pdx".into(),
        vec![marked],
        pdx_rules::bundled(),
    )
    .complete(true)
    .new(&db);
    let assets = facts(&db, project).assets;
    for file in [marked, native] {
        project.set_files(&mut db).to(vec![file]);
        project.set_inventory(&mut db).to(FileInventory::default());
        assert_eq!(facts(&db, project).assets, assets);
        let errors = diagnostics(&db, project);
        assert_eq!(errors.len(), 1, "{errors:?}");
        let error = &errors[0];
        assert_eq!(error.code, Code::MissingTexture);
        assert_eq!(error.severity, Severity::Error);
        assert_eq!(&error.location.path, file.path(&db));
        assert_eq!(
            &file.text(&db)[error.location.range.clone()],
            "gfx/picture.dds"
        );

        let mut files = FileInventory::default();
        files.insert("gfx/picture.dds".as_ref());
        project.set_inventory(&mut db).to(files);
        assert!(diagnostics(&db, project).is_empty());
    }
}

#[test]
fn preview_follows_a_library_sprite_to_the_mod_texture_and_honors_edits() {
    let mut db = Database::default();
    let event = picture(&db, "GFX_child");
    let sprite = sprites(&db, "spriteType = { name = GFX_child parent = base }");
    let vanilla = library(
        &db,
        "spriteType = { name = base sprite_sheet_sprite_type = sheet } spriteType = { name = sheet texturefile = gfx/large.tga }",
        &["gfx/large.dds"],
    );
    let mut inventory = FileInventory::default();
    inventory.insert("gfx/Large.dds".as_ref());
    let project = Project::builder(
        "src/mod.pdx".into(),
        vec![sprite, event],
        pdx_rules::bundled(),
    )
    .vanilla(Some(vanilla))
    .inventory(inventory)
    .new(&db);
    let offset = event.text(&db).find("GFX_child").unwrap();
    let image = pdx_analysis::image_preview(&db, project, event, offset).unwrap();
    assert_eq!(image.range, offset..offset + "GFX_child".len());
    assert_eq!(image.path, std::path::Path::new("gfx/Large.dds"));
    assert!(image.provider.is_none());
    project.set_inventory(&mut db).to(FileInventory::default());
    let image = pdx_analysis::image_preview(&db, project, event, offset).unwrap();
    assert!(image.provider.is_some());
    sprite
        .set_text(&mut db)
        .to("spriteTypes = { spriteType = { name = GFX_child parent = GFX_child } }".into());
    assert!(pdx_analysis::image_preview(&db, project, event, offset).is_none());
}

#[test]
fn preview_only_resolves_typed_images_and_unique_sprites() {
    let db = Database::default();
    let source = "my_cat: mission_category = { log_icon = gfx/quest.dds map_icon = GFX_test } # gfx/quest.dds";
    let file = File::new(&db, "src/mod.pdx".into(), source.into());
    let sprite = sprites(
        &db,
        r#"spriteType = { name = GFX_test texturefile = "gfx/quest.dds" }"#,
    );
    let mut inventory = FileInventory::default();
    inventory.insert("gfx/quest.dds".as_ref());
    let project = Project::builder(
        "src/mod.pdx".into(),
        vec![file, sprite],
        pdx_rules::bundled(),
    )
    .inventory(inventory)
    .new(&db);
    for (input, label) in [
        (file, "gfx/quest.dds"),
        (file, "GFX_test"),
        (sprite, "gfx/quest.dds"),
        (sprite, "GFX_test"),
    ] {
        let offset = input.text(&db).find(label).unwrap();
        let image = pdx_analysis::image_preview(&db, project, input, offset + 1).expect(label);
        assert_eq!(image.range, offset..offset + label.len());
        assert_eq!(image.path, std::path::Path::new("gfx/quest.dds"));
    }
    assert!(
        pdx_analysis::image_preview(&db, project, file, source.rfind("gfx/").unwrap()).is_none()
    );
    assert!(
        pdx_analysis::image_preview(&db, project, file, source.find("map_icon").unwrap()).is_none()
    );
}

#[test]
fn preview_does_not_choose_an_arbitrary_dependency() {
    let db = Database::default();
    let event = picture(&db, "GFX_shared");
    let one = library(
        &db,
        "spriteType = { name = GFX_shared texturefile = gfx/a.dds }",
        &["gfx/a.dds"],
    );
    let two = library(
        &db,
        "spriteType = { name = GFX_shared texturefile = gfx/b.dds }",
        &["gfx/b.dds"],
    );
    let project = Project::builder("src/mod.pdx".into(), vec![event], pdx_rules::bundled())
        .dependencies(vec![("one".into(), one), ("two".into(), two)])
        .new(&db);
    let offset = event.text(&db).find("GFX_shared").unwrap();
    assert!(pdx_analysis::image_preview(&db, project, event, offset).is_none());
}

#[test]
fn image_completions_keep_the_asset_separate_from_the_inserted_name() {
    let db = Database::default();
    let rules = pdx_rules::Rules::load(&[(
        "probe.cwt",
        r#"
        types = {
            type[test] = { path = game/common/test }
            type[sprite] = { path = "game/interface" subtype[normal] = {} }
        }
        test = {
            sprite = <sprite>|GFX_$
            ambiguous = <sprite>|$_locked,$_unlocked
            icon = icon[gfx/icons]
            short = filepath[gfx/icons/job_,.dds]
            path = filepath
        }
    "#,
    )])
    .unwrap();
    let vanilla = library(
        &db,
        r#"spriteType = { name = GFX_job texturefile = gfx/icons/job_a.dds }
           spriteType = { name = test_locked }
           spriteType = { name = test_unlocked }"#,
        &["gfx/icons/job_a.dds", "gfx/icons/other.txt", "gfx/ui/b.png"],
    );
    let source =
        r#"probe: test = { sprite = "" ambiguous = "" icon = "" short = "" path = "gfx/ui/" }"#;
    let file = File::new(&db, "src/mod.pdx".into(), source.into());
    let project = Project::builder("src/mod.pdx".into(), vec![file], rules.into())
        .vanilla(Some(vanilla))
        .new(&db);
    for (prefix, expected) in [
        ("sprite = \"", "job"),
        ("icon = \"", "job_a"),
        ("short = \"", "a"),
        ("path = \"gfx/ui/", "gfx/ui/b.png"),
        ("ambiguous = \"", "test"),
    ] {
        let offset = source.find(prefix).unwrap() + prefix.len();
        let items = pdx_analysis::completions(&db, project, file, offset);
        let [item] = items.as_slice() else {
            panic!("{prefix}: {items:?}")
        };
        assert_eq!(item.label, expected);
        if expected == "test" {
            assert_eq!(item.image, None);
            continue;
        }
        let (path, _) = item.image.as_ref().unwrap().resolve(&db, project).unwrap();
        assert_eq!(
            path.to_str().unwrap(),
            if expected == "gfx/ui/b.png" {
                expected
            } else {
                "gfx/icons/job_a.dds"
            }
        );
    }
}
