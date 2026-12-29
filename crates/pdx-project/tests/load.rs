use pdx_analysis::{Code, Database, Severity, diagnostics};
use pdx_project::{discover, load};
use std::{fs, io::ErrorKind};

#[test]
fn nearest_marker_wins_and_drafts_are_loaded_without_blocking_the_build() {
    let temp = tempfile::tempdir().unwrap();
    let outer = temp.path().canonicalize().unwrap();
    let root = outer.join("mod");
    let start = root.join("src/nested");
    fs::create_dir_all(&start).unwrap();
    fs::write(outer.join("pdx.toml"), "").unwrap();
    assert_eq!(discover(&start).unwrap(), outer);
    fs::write(root.join("descriptor.mod"), "").unwrap();
    assert_eq!(discover(&start).unwrap(), root);
    fs::write(root.join("src/mod.pdx"), "tech_x: = {}").unwrap();
    fs::write(start.join("draft.pdx"), "cost =").unwrap();
    let db = Database::default();
    let project = load(&db, &start, pdx_rules::bundled()).unwrap();
    assert_eq!(project.files(&db).len(), 2);
    let errors = diagnostics(&db, project);
    assert_eq!(errors.len(), 2);
    assert_eq!(errors[1].code, Code::OutsideBuild);
    assert_eq!(errors[1].location.path, start.join("draft.pdx"));
    assert_eq!(errors[0].code, Code::MissingName);
    assert_eq!(errors[0].location.path, root.join("src/mod.pdx"));
}

#[test]
fn missing_entry_is_a_configuration_error_but_bad_encoding_is_an_io_error() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    fs::write(root.join("pdx.toml"), "").unwrap();
    let db = Database::default();
    let project = load(&db, &root, pdx_rules::bundled()).unwrap();
    let errors = diagnostics(&db, project);
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].code, Code::MissingEntry);
    assert_eq!(errors[0].severity, Severity::Error);
    assert_eq!(errors[0].location.path, root.join("src/mod.pdx"));
    fs::create_dir(root.join("src")).unwrap();
    fs::write(root.join("src/mod.pdx"), [0xff]).unwrap();
    assert_eq!(
        load(&db, &root, pdx_rules::bundled()).err().unwrap().kind(),
        ErrorKind::InvalidData
    );
}

#[test]
fn loads_nested_inline_scripts_without_registry_rules() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    fs::write(root.join("pdx.toml"), "").unwrap();
    fs::create_dir_all(root.join("common/inline_scripts/jobs")).unwrap();
    fs::write(root.join("common/inline_scripts/jobs/add.txt"), "x = yes").unwrap();
    let db = Database::default();
    let project = load(&db, &root, Default::default()).unwrap();
    assert_eq!(project.files(&db).len(), 1);
}

#[test]
fn collects_only_localization_yaml_and_reports_relative_paths() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::write(root.join("descriptor.mod"), "").unwrap();
    let dir = root.join("localisation/replace/sub");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("a_l_english.yml"), "l_english:\n a:0 \"text\"").unwrap();
    fs::write(dir.join("skip.yaml"), "").unwrap();
    fs::write(root.join("skip.yml"), "").unwrap();
    let db = Database::default();
    let project = load(&db, root, pdx_rules::bundled()).unwrap();
    assert_eq!(project.files(&db).len(), 1);
    let errors = diagnostics(&db, project);
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].code, Code::LocalizationMissingBom);
    assert_eq!(
        errors[0].location.path,
        std::path::Path::new("localisation/replace/sub/a_l_english.yml")
    );
    assert!(pdx_analysis::checked_mod(&db, project).is_none());
}

#[test]
fn multiple_languages_warn_without_blocking_builds() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::write(root.join("descriptor.mod"), "").unwrap();
    fs::create_dir(root.join("localisation")).unwrap();
    fs::write(
        root.join("localisation/echo_l_french_l_english.yml"),
        "﻿l_french:\n key:0 \"Bonjour\"\nl_english:\n key:0 \"Hello\"",
    )
    .unwrap();
    let db = Database::default();
    let project = load(&db, root, pdx_rules::bundled()).unwrap();
    let warnings = diagnostics(&db, project);
    assert_eq!(warnings.len(), 1);
    assert_eq!(warnings[0].severity, Severity::Warning);
    assert_eq!(warnings[0].code, Code::LocalizationMultipleLanguages);
    assert!(warnings[0].arguments.is_empty());
    assert!(pdx_analysis::checked_mod(&db, project).is_some());
}

#[test]
fn scripted_variables_are_loaded_without_a_registry_kind() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::write(root.join("pdx.toml"), "").unwrap();
    let dir = root.join("common/scripted_variables/nested");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("globals.txt"), "@half = 0.5").unwrap();
    fs::write(dir.join("ignored.md"), "@skip = yes").unwrap();
    let db = Database::default();
    let project = load(&db, root, Default::default()).unwrap();
    assert_eq!(project.files(&db).len(), 1);
    assert_eq!(pdx_analysis::definitions(&db, project).matched_files, 1);
    assert_eq!(
        pdx_analysis::facts(&db, project).scripted_variables,
        [("half".into(), Some(pdx_analysis::VariableForm::Float))].into()
    );
    assert!(diagnostics(&db, project).is_empty());
}

#[test]
fn mod_sees_vanilla_sprite_and_file_inventory_without_reexporting_them() {
    use pdx_analysis::{AssetReference, facts};
    use pdx_project::{Installation, load_root_with_output, select_rules};
    let temp = tempfile::tempdir().unwrap();
    let game = Installation {
        root: temp.path().join("game"),
        label: "Test v4.6.2 (9281)".into(),
        version: "4.6.2".into(),
        checksum: "9281".into(),
    };
    let texture = "gfx/event_pictures/asteroid_approaching_planet.dds";
    let sprite = "GFX_evt_asteroid_approaching_planet";
    fs::create_dir_all(game.root.join("interface")).unwrap();
    fs::create_dir_all(game.root.join("gfx/event_pictures")).unwrap();
    fs::write(
        game.root.join("interface/eventpictures.gfx"),
        format!(
            r#"spriteTypes = {{ spriteType = {{ name = "{sprite}" texturefile = "{texture}" }} }}"#
        ),
    )
    .unwrap();
    fs::write(game.root.join(texture), [0xff]).unwrap();
    let root = temp.path().join("mod");
    fs::create_dir_all(root.join("interface")).unwrap();
    fs::write(root.join("interface/test.gui"), "guiTypes = {}").unwrap();
    let selection = select_rules(&root).ok().unwrap();
    let vanilla = game.analyze(selection.rules.clone()).unwrap();
    let providers = selection.providers(&root, &game, vanilla, |_| panic!("unexpected dependency"));
    let db = Database::default();
    let project =
        load_root_with_output(&db, &root, selection.rules, None, Some(providers)).unwrap();

    let library = project.libraries(&db).next().unwrap();
    assert_eq!(library.assets["sprite"][sprite].len(), 1);
    assert_eq!(
        library.assets["sprite"][sprite][0].relationships,
        [AssetReference::SpriteTexture(texture.into())]
    );
    assert!(library.inventory.contains(texture));
    assert!(
        library
            .inventory
            .contains(r"GFX\event_pictures\Asteroid_approaching_planet.DDS")
    );
    assert_eq!(library.inventory.file_paths().len(), 2);
    let local = facts(&db, project);
    assert!(!local.assets.contains_key("sprite"));
    assert!(!local.inventory.contains(texture));
    assert!(local.inventory.contains("interface/test.gui"));
}

#[test]
fn inventory_includes_binary_and_unmatched_files_but_only_scripts_are_read() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    for relative in [
        "gfx/test.dds",
        "gfx/models/test.mesh",
        "sound/test.wav",
        "music/test.ogg",
        "other/test.bin",
        "out/ignored.dds",
        "build/ignored.dds",
        ".git/ignored.dds",
        "src/ignored.dds",
    ] {
        let path = root.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, [0xff]).unwrap();
    }
    for relative in ["gfx/test.GFX", "music/test.asset", "interface/test.gui"] {
        let path = root.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, "").unwrap();
    }
    let db = Database::default();
    let project = pdx_project::load_root_with_output(
        &db,
        &root,
        Default::default(),
        Some(&root.join("build")),
        None,
    )
    .unwrap();
    assert_eq!(project.files(&db).len(), 3);
    assert_eq!(
        project.inventory(&db).paths().collect::<Vec<_>>(),
        [
            "gfx/models/test.mesh",
            "gfx/test.GFX",
            "gfx/test.dds",
            "interface/test.gui",
            "music/test.asset",
            "music/test.ogg",
            "other/test.bin",
            "sound/test.wav",
        ]
    );
}

#[test]
fn configured_entry_limits_discovery_to_its_directory() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    fs::create_dir_all(root.join("features/story")).unwrap();
    fs::write(
        root.join("pdx.toml"),
        "[project]\nentry = \"features/story/start.pdx\"",
    )
    .unwrap();
    fs::write(root.join("features/other.pdx"), "cost =").unwrap();
    fs::write(root.join("features/story/notes.txt"), "draft").unwrap();
    fs::create_dir(root.join("src")).unwrap();
    fs::write(root.join("src/credits.txt"), "credits").unwrap();
    fs::write(root.join("features/story/start.pdx"), "module = events").unwrap();
    fs::write(root.join("features/story/events.pdx"), "").unwrap();
    let db = Database::default();
    let project = load(&db, &root, pdx_rules::bundled()).unwrap();
    assert_eq!(project.entry(&db), &root.join("features/story/start.pdx"));
    assert_eq!(
        project.inventory(&db).paths().collect::<Vec<_>>(),
        ["features/other.pdx", "src/credits.txt"]
    );
    assert_eq!(project.files(&db).len(), 2);
    assert!(diagnostics(&db, project).is_empty());
}

#[test]
fn entry_must_be_a_project_relative_source_path() {
    let temp = tempfile::tempdir().unwrap();
    for entry in [
        "42",
        "\"../other.pdx\"",
        "\"/other.pdx\"",
        "\"src/mod.txt\"",
        "\"out/start.pdx\"",
        "\".story/start.pdx\"",
    ] {
        let text = format!("[project]\nentry = {entry}");
        fs::write(temp.path().join("pdx.toml"), &text).unwrap();
        let errors = pdx_project::select_rules(temp.path()).err().unwrap();
        assert_eq!(errors[0].code.as_str(), "invalid-project");
        assert_eq!(&text[errors[0].range.clone()], entry);
    }
}

#[test]
fn a_draft_does_not_require_an_entry_in_a_plain_mod() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    fs::create_dir(root.join("src")).unwrap();
    fs::create_dir(root.join("events")).unwrap();
    fs::write(root.join("pdx.toml"), "").unwrap();
    fs::write(root.join("events/plain.txt"), "").unwrap();
    fs::write(root.join("src/draft.pdx"), "broken =").unwrap();
    let db = Database::default();
    let project = load(&db, &root, pdx_rules::bundled()).unwrap();
    let errors = diagnostics(&db, project);
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].code, Code::OutsideBuild);
    assert!(pdx_analysis::checked_mod(&db, project).is_some());

    fs::write(
        root.join("pdx.toml"),
        "[project]\nentry = \"src/galaxy.pdx\"",
    )
    .unwrap();
    let project = load(&db, &root, pdx_rules::bundled()).unwrap();
    assert_eq!(diagnostics(&db, project)[0].code, Code::MissingEntry);
}

#[test]
fn unreadable_sources_only_block_the_build_when_declared() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    fs::create_dir(root.join("src")).unwrap();
    fs::write(root.join("pdx.toml"), "").unwrap();
    fs::write(root.join("src/mod.pdx"), "").unwrap();
    fs::write(root.join("src/draft.pdx"), [0xff]).unwrap();
    let mut db = Database::default();
    let project = load(&db, &root, pdx_rules::bundled()).unwrap();
    assert_eq!(diagnostics(&db, project)[0].code, Code::OutsideBuild);
    assert!(pdx_analysis::checked_mod(&db, project).is_some());
    let update = |db: &mut Database, path: &str| {
        pdx_project::update_file(db, project, &root, path.as_ref(), None).unwrap();
        let fresh = load(db, &root, pdx_rules::bundled()).unwrap();
        assert_eq!(diagnostics(db, project), diagnostics(db, fresh));
    };
    fs::write(root.join("src/mod.pdx"), "module = draft").unwrap();
    update(&mut db, "src/mod.pdx");
    assert_eq!(diagnostics(&db, project)[0].code, Code::MissingModule);
    assert!(pdx_analysis::checked_mod(&db, project).is_none());
    fs::write(root.join("src/draft.pdx"), "").unwrap();
    update(&mut db, "src/draft.pdx");
    assert!(diagnostics(&db, project).is_empty());
    fs::write(root.join("src/draft.pdx"), [0xff]).unwrap();
    update(&mut db, "src/draft.pdx");
    assert_eq!(diagnostics(&db, project)[0].code, Code::MissingModule);
}

#[cfg(unix)]
#[test]
fn symlinked_module_files_match_on_load_and_update() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    fs::create_dir(root.join("src")).unwrap();
    fs::write(root.join("pdx.toml"), "").unwrap();
    fs::write(root.join("src/mod.pdx"), "module = echo").unwrap();
    let mut db = Database::default();
    let live = load(&db, &root, pdx_rules::bundled()).unwrap();
    fs::write(root.join("source"), "").unwrap();
    std::os::unix::fs::symlink(root.join("source"), root.join("src/echo.pdx")).unwrap();
    pdx_project::update_file(&mut db, live, &root, "src/echo.pdx".as_ref(), None).unwrap();
    let fresh = load(&db, &root, pdx_rules::bundled()).unwrap();
    assert!(diagnostics(&db, fresh).is_empty());
    assert_eq!(diagnostics(&db, live), diagnostics(&db, fresh));
}

#[cfg(unix)]
#[test]
fn symlinked_source_directory_loads_the_entry_and_its_modules() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let source = tempfile::tempdir().unwrap();
    fs::write(root.join("pdx.toml"), "").unwrap();
    fs::write(source.path().join("mod.pdx"), "module = echo").unwrap();
    fs::write(source.path().join("echo.pdx"), "").unwrap();
    std::os::unix::fs::symlink(source.path(), root.join("src")).unwrap();
    std::os::unix::fs::symlink(source.path(), source.path().join("loop")).unwrap();

    let db = Database::default();
    let project = load(&db, &root, pdx_rules::bundled()).unwrap();
    assert_eq!(project.files(&db).len(), 2);
    assert!(diagnostics(&db, project).is_empty());
}

#[test]
fn exclusions_must_be_project_relative_paths() {
    let temp = tempfile::tempdir().unwrap();
    for (value, invalid) in [
        (r#""notes""#, r#""notes""#),
        ("[42]", "42"),
        (r#"[""]"#, r#""""#),
        (r#"["/tmp"]"#, r#""/tmp""#),
        (r#"["C:/tmp"]"#, r#""C:/tmp""#),
        (r#"["*.txt"]"#, r#""*.txt""#),
        (r#"["."]"#, r#"".""#),
        (r#"["notes", "../outside"]"#, r#""../outside""#),
    ] {
        let text = format!("[project]\nexclude = {value}");
        fs::write(temp.path().join("pdx.toml"), &text).unwrap();
        let errors = pdx_project::select_rules(temp.path()).err().unwrap();
        assert_eq!(errors[0].code.as_str(), "invalid-project");
        assert_eq!(&text[errors[0].range.clone()], invalid);
    }
}
