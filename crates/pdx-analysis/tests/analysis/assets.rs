use pdx_analysis::{AssetReference::*, Database, File, Project, diagnostics, facts};

#[test]
fn extracts_and_checks_typed_references_in_unused_assets() {
    let db = Database::default();
    let files = [
        (
            "interface/pictures.gfx",
            r#"spriteTypes = {
            spriteType = { name = "frame" sprite_sheet_sprite_type = "sheet" default_frame = 1 }
            spriteType = { name = "child" parent = "GFX_base" }
            spriteType = { name = "child" textureFile = "gfx/alternate.dds" }
        }"#,
        ),
        (
            "gfx/models/turret.gfx",
            r#"objectTypes = {
            pdxmesh = {
                name = "turret"
                file = "gfx/models/turret.mesh"
                meshsettings = { texture_diffuse = "base.dds" texture_normal = "normal.dds" }
                meshsettings = { texture_specular = "shine.dds" texture_wpo = "wave.dds" }
                animation = { file = ignored }
            }
        }"#,
        ),
        (
            "sound/gui/alerts.asset",
            r#"
            soundeffect = {
                name = alert
                sounds = { sound = quiet weighted_sound = { sound = loud weight = 2 } }
            }
            sound = { name = "quiet" file = "event/quiet.wav" }
            soundgroup = { name = unrelated soundoverride = { name = quiet file = "alt.wav" } }
        "#,
        ),
        (
            "interface/test.gui",
            "guiTypes = { containerWindowType = { name = window } }",
        ),
    ]
    .into_iter()
    .map(|(path, source)| File::new(&db, path.into(), source.into()))
    .collect();
    let project = Project::builder("src/mod.pdx".into(), files, pdx_rules::bundled())
        .complete(true)
        .new(&db);
    let errors = diagnostics(&db, project);
    assert_eq!(errors.len(), 11, "{errors:?}");
    for (code, count) in [
        (pdx_analysis::Code::UnknownReference, 3),
        (pdx_analysis::Code::MissingTexture, 5),
        (pdx_analysis::Code::MissingFile, 3),
    ] {
        assert_eq!(errors.iter().filter(|e| e.code == code).count(), count);
    }
    let local = facts(&db, project);
    assert!(local.ids["sprite"]["child"].contains("normal"));
    assert_eq!(
        local.assets["sprite"]["frame"][0].relationships,
        [SpriteSheet("sheet".into())]
    );
    assert_eq!(local.assets["sprite"]["child"].len(), 2);
    assert_eq!(
        local.assets["sprite"]["child"][0].relationships,
        [ParentSprite("GFX_base".into())]
    );
    assert_eq!(
        local.assets["sprite"]["child"][1].relationships,
        [SpriteTexture("gfx/alternate.dds".into())]
    );
    assert_eq!(
        local.assets["model_mesh"]["turret"][0].relationships,
        [
            MeshFile("gfx/models/turret.mesh".into()),
            MeshTexture("base.dds".into()),
            MeshTexture("normal.dds".into()),
            MeshTexture("shine.dds".into()),
            MeshTexture("wave.dds".into()),
        ]
    );
    assert_eq!(
        local.assets["sound_effect"]["alert"][0].relationships,
        [Sound("quiet".into()), Sound("loud".into())]
    );
    let sound = &local.assets["sound"]["quiet"][0];
    assert_eq!(sound.path, "sound/gui/alerts.asset");
    assert_eq!(sound.relationships, [AudioFile("event/quiet.wav".into())]);
    assert!(
        local.assets["sound_group"]["unrelated"][0]
            .relationships
            .is_empty()
    );
    assert_eq!(local.assets["gui_type"][""].len(), 1);
    assert!(!local.inventory.contains("gfx/models/turret.mesh"));
}

#[test]
fn syntax_errors_in_asset_files_are_diagnostics() {
    let db = Database::default();
    let file = File::new(&db, "interface/broken.gfx".into(), "spriteTypes = {".into());
    let project = Project::new(&db, "src/mod.pdx".into(), vec![file], pdx_rules::bundled());
    let errors = diagnostics(&db, project);
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].code, pdx_analysis::Code::UnclosedAtEof);
    assert_eq!(&errors[0].location.path, file.path(&db));
}

#[test]
fn inventory_preserves_file_spelling_and_folds_only_for_lookup() {
    let mut inventory = pdx_analysis::FileInventory::default();
    inventory.insert("gfx/Upper.dds".as_ref());
    assert!(inventory.contains("GFX/UPPER.dds"));
    inventory.insert("gfx/upper.dds".as_ref());
    assert_eq!(
        inventory.paths().collect::<Vec<_>>(),
        ["gfx/Upper.dds", "gfx/upper.dds"]
    );
}

#[test]
fn reduced_analysis_keeps_its_existing_asset_field_checks() {
    let db = Database::default();
    let file = File::new(
        &db,
        "sound/probe.asset".into(),
        "soundeffect = { name = probe loop = maybe }".into(),
    );
    let project = Project::new(&db, "src/mod.pdx".into(), vec![file], pdx_rules::bundled());
    assert!(
        diagnostics(&db, project)
            .iter()
            .any(|error| error.code == pdx_analysis::Code::InvalidValue)
    );
}

#[test]
fn relative_audio_uses_the_calling_or_generated_game_path() {
    let db = Database::default();
    let entry = std::env::temp_dir().join("src/mod.pdx");
    let files = vec![
        File::new(&db, entry.clone(), "module = audio".into()),
        File::new(
            &db,
            entry.with_file_name("audio.pdx"),
            "sound: sound = { name = generated file = test.wav }".into(),
        ),
        File::new(
            &db,
            "sound/gui/test.asset".into(),
            "inline_script = test".into(),
        ),
        File::new(
            &db,
            "common/inline_scripts/test.txt".into(),
            "sound = { name = expanded file = test.wav }".into(),
        ),
    ];
    let project = Project::new(&db, entry, files, pdx_rules::bundled());
    let local = facts(&db, project);
    assert_eq!(
        local.assets["sound"]["generated"][0].path,
        "sound/audio.txt"
    );
    assert_eq!(
        local.assets["sound"]["expanded"][0].path,
        "sound/gui/test.asset"
    );
}
