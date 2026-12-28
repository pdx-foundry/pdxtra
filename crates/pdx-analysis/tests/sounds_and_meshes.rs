use pdx_analysis::{
    Argument, Code, Database, Facts, File, FileInventory, Project, Setter, Severity, diagnostics,
    facts,
};
use std::sync::Arc;

fn file(db: &Database, path: &str, text: &str) -> File {
    File::new(db, path.into(), text.into())
}

fn inventory(paths: &[&str]) -> FileInventory {
    let mut files = FileInventory::default();
    for path in paths {
        files.insert(path.as_ref());
    }
    files
}

fn library(db: &Database, files: Vec<File>, paths: &[&str]) -> Arc<Facts> {
    let project = Project::builder("src/mod.pdx".into(), files, pdx_rules::bundled())
        .inventory(inventory(paths))
        .new(db);
    facts(db, project).into()
}

#[test]
fn moving_sound_uses_keeps_direct_and_script_argument_locations_separate() {
    let mut db = Database::default();
    let sound = file(
        &db,
        "sound/probe.asset",
        "soundeffect = { name = alert sounds = { sound = missing } }",
    );
    let effect = file(
        &db,
        "common/scripted_effects/probe.txt",
        "notify = { play_sound = $CLIP$ }",
    );
    let source = "country_event = { id = test.1 hide_window = yes is_triggered_only = yes
        immediate = { notify = { CLIP = alert } play_sound = alert }
    }";
    let event = file(&db, "events/probe.txt", source);
    let p = Project::builder(
        "src/mod.pdx".into(),
        vec![effect, event],
        pdx_rules::bundled(),
    )
    .vanilla(Some(library(&db, vec![sound], &[])))
    .new(&db);
    let check = |db: &Database, text: &str| {
        let errors = diagnostics(db, p);
        assert_eq!(errors.len(), 2, "{errors:?}");
        assert!(
            errors
                .iter()
                .all(|error| error.code == Code::UnknownReference)
        );
        assert_eq!(errors[0].location.range.start, text.rfind("alert").unwrap());
        assert_eq!(errors[1].location.range.start, text.find("alert").unwrap());
    };
    check(&db, source);
    let shifted = source
        .replace("CLIP =", "CLIP =    ")
        .replace("play_sound =", "play_sound =  ");
    event.set_text(&mut db).to(shifted.clone().into());
    check(&db, &shifted);
}

#[test]
fn each_choice_is_required_and_a_local_audio_error_stays_on_the_file() {
    let mut db = Database::default();
    let effect = file(
        &db,
        "sound/gui/gui_sound_effects.asset",
        r#"
        soundeffect = { name = event_yellow_alert sounds = {
            sound = event_yellow_alert_01
            weighted_sound = { sound = second weight = 1 }
        } }
    "#,
    );
    let clip = file(
        &db,
        "sound/sound.asset",
        r#"sound = { name = "event_yellow_alert_01" file = "event/event_yellow_alert_01.wav" }"#,
    );
    let project = Project::builder(
        "src/mod.pdx".into(),
        vec![effect, clip],
        pdx_rules::bundled(),
    )
    .inventory(inventory(&["sound/event/event_yellow_alert_01.wav"]))
    .complete(true)
    .new(&db);
    let errors = diagnostics(&db, project);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].code, Code::UnknownReference);
    assert_eq!(
        errors[0].arguments,
        [
            Argument::Id("second".into()),
            Argument::ExpectedKind("sound".into())
        ]
    );
    assert_eq!(
        &effect.text(&db)[errors[0].location.range.clone()],
        "second"
    );

    let second = file(
        &db,
        "sound/gui/more.asset",
        "sound = { name = second file = other.wav }",
    );
    project.set_files(&mut db).to(vec![effect, clip, second]);
    project.set_inventory(&mut db).to(inventory(&[
        "sound/gui/other.wav",
        "event/event_yellow_alert_01.wav",
    ]));
    let errors = diagnostics(&db, project);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].code, Code::MissingFile);
    assert_eq!(&errors[0].location.path, clip.path(&db));
    assert_eq!(
        &clip.text(&db)[errors[0].location.range.clone()],
        "event/event_yellow_alert_01.wav"
    );
    assert_eq!(
        errors[0].arguments,
        [Argument::Id("sound/event/event_yellow_alert_01.wav".into())]
    );
    project.set_inventory(&mut db).to(inventory(&[
        "sound/gui/other.wav",
        "sound/event/event_yellow_alert_01.wav",
    ]));
    assert!(diagnostics(&db, project).is_empty());
}

#[test]
fn show_sound_follows_vanilla_facts_only_on_complete_projects() {
    let mut db = Database::default();
    let event = file(
        &db,
        "events/test.txt",
        "country_event = { id = test.1 show_sound = event_yellow_alert is_triggered_only = yes }",
    );
    let files = vec![
        file(
            &db,
            "sound/gui/gui_sound_effects.asset",
            "soundeffect = { name = event_yellow_alert sounds = { sound = event_yellow_alert_01 } }",
        ),
        file(
            &db,
            "sound/sound.asset",
            r#"
            sound = { name = "event_yellow_alert_01" file = "event/event_yellow_alert_01.wav" }
            sound = { name = unused file = absent.wav }
        "#,
        ),
    ];
    let vanilla = library(
        &db,
        files.clone(),
        &["sound/event/event_yellow_alert_01.wav"],
    );
    let project = Project::builder("src/mod.pdx".into(), vec![event], pdx_rules::bundled())
        .vanilla(Some(vanilla))
        .new(&db);
    let problems = |db: &Database| {
        diagnostics(db, project)
            .iter()
            .filter(|d| matches!(d.code, Code::UnknownReference | Code::MissingFile))
            .cloned()
            .collect::<Vec<_>>()
    };
    assert!(problems(&db).is_empty());
    let broken = library(&db, files, &[]);
    project.set_vanilla(&mut db).to(Some(broken));
    let errors = problems(&db);
    assert_eq!(errors.len(), 1, "{errors:?}");
    let error = &errors[0];
    assert_eq!(error.code, Code::MissingFile);
    assert_eq!(
        &event.text(&db)[error.location.range.clone()],
        "event_yellow_alert"
    );
    assert_eq!(
        error.arguments,
        [
            Argument::Id("event_yellow_alert".into()),
            Argument::Id("event_yellow_alert_01".into()),
            Argument::Id("sound/event/event_yellow_alert_01.wav".into()),
            Argument::Library("vanilla".into()),
        ]
    );
    project.set_missing_dependency(&mut db).to(true);
    assert!(problems(&db).is_empty());
}

#[test]
fn mesh_paths_start_at_root_and_texture_names_search_only_model_directories() {
    let mut db = Database::default();
    let mesh = file(
        &db,
        "gfx/models/combat_items/_ballistics_meshes.gfx",
        r#"
        ObjectTypes = { pdxmesh = {
            name = "mass_driver_tracer_round_mesh"
            file = "gfx/models/combat_items/tracer_round.mesh"
            meshsettings = { texture_diffuse = "turret_object_diffuse.dds" }
        } }
    "#,
    );
    let project = Project::builder("src/mod.pdx".into(), vec![mesh], pdx_rules::bundled())
        .vanilla(Some(library(
            &db,
            vec![],
            &["gfx/models/other/Turret_object_diffuse.dds"],
        )))
        .inventory(inventory(&["gfx/models/other/tracer_round.mesh"]))
        .new(&db);
    let errors = diagnostics(&db, project);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].code, Code::MissingFile);
    assert_eq!(
        &mesh.text(&db)[errors[0].location.range.clone()],
        "gfx/models/combat_items/tracer_round.mesh"
    );
    project.set_inventory(&mut db).to(inventory(&[
        "gfx/models/combat_items/tracer_round.mesh",
        "gfx/ui/turret_object_diffuse.dds",
    ]));
    assert!(diagnostics(&db, project).is_empty());
    let vanilla = library(&db, vec![], &[]);
    project.set_vanilla(&mut db).to(Some(vanilla));
    let errors = diagnostics(&db, project);
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].code, Code::MissingTexture);
    assert_eq!(
        &mesh.text(&db)[errors[0].location.range.clone()],
        "turret_object_diffuse.dds"
    );
}

#[test]
fn an_empty_entity_mesh_is_equivalent_to_an_omitted_mesh() {
    let db = Database::default();
    let entities = file(
        &db,
        "gfx/models/projectiles.asset",
        r#"
        entity = { name = empty pdxmesh = "" }
        entity = { name = omitted }
        entity = { name = broken pdxmesh = "missing" }
        "#,
    );
    let project = Project::builder("src/mod.pdx".into(), vec![entities], pdx_rules::bundled())
        .complete(true)
        .new(&db);
    let errors = diagnostics(&db, project);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].code, Code::UnknownReference);
    assert_eq!(
        &entities.text(&db)[errors[0].location.range.clone()],
        "missing"
    );

    let assets = &facts(&db, project).assets["model_entity"];
    assert!(assets["empty"][0].relationships.is_empty());
    assert!(assets["omitted"][0].relationships.is_empty());
}

#[test]
fn entity_and_mesh_can_share_a_name_and_come_from_different_sources() {
    let mut db = Database::default();
    let site = file(
        &db,
        "gfx/pingmap/test.txt",
        "ping = { system_entity = ship }",
    );
    let project = Project::builder("src/mod.pdx".into(), vec![site], pdx_rules::bundled())
        .complete(true)
        .new(&db);
    let errors = diagnostics(&db, project);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].code, Code::UnknownReference);
    assert_eq!(
        errors[0].arguments[1],
        Argument::ExpectedKind("model_entity".into())
    );
    let entity = file(
        &db,
        "gfx/models/ship.asset",
        "entity = { name = ship pdxmesh = ship }",
    );
    let vanilla = library(&db, vec![entity], &[]);
    project.set_vanilla(&mut db).to(Some(vanilla));
    let errors = diagnostics(&db, project);
    assert_eq!(
        errors[0].arguments[1],
        Argument::ExpectedKind("model_mesh".into())
    );
    let mesh = file(
        &db,
        "gfx/particles/ship.gfx",
        "objectTypes = { pdxmesh = { name = ship file = gfx/ship.mesh } }",
    );
    let alpha = library(&db, vec![mesh], &[]);
    project
        .set_dependencies(&mut db)
        .to(vec![("alpha".into(), alpha.clone())]);
    let errors = diagnostics(&db, project);
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].code, Code::MissingFile);
    assert_eq!(
        errors[0].arguments,
        [
            Argument::Id("ship".into()),
            Argument::Id("ship".into()),
            Argument::Id("gfx/ship.mesh".into()),
            Argument::Library("alpha, vanilla".into())
        ]
    );
    let other = file(
        &db,
        "gfx/models/other.gfx",
        "objectTypes = { pdxmesh = { name = ship file = gfx/other.mesh } }",
    );
    let beta = library(&db, vec![other], &["gfx/other.mesh"]);
    project
        .set_dependencies(&mut db)
        .to(vec![("alpha".into(), alpha), ("beta".into(), beta)]);
    let warnings = diagnostics(&db, project);
    assert_eq!(warnings.len(), 1);
    assert_eq!(warnings[0].code, Code::ConflictingAsset);
    assert_eq!(warnings[0].severity, Severity::Warning);
    assert_eq!(&site.text(&db)[warnings[0].location.range.clone()], "ship");
    project
        .set_inventory(&mut db)
        .to(inventory(&["gfx/ship.mesh"]));
    assert!(diagnostics(&db, project).is_empty());
}

#[test]
fn a_local_sound_conflict_keeps_the_related_path_on_the_right_kind() {
    let db = Database::default();
    let local = file(
        &db,
        "sound/local.asset",
        r#"
        sound = { name = shared file = broken.wav }
        soundeffect = { name = shared sounds = { sound = shared } }
    "#,
    );
    let vanilla = library(
        &db,
        vec![file(
            &db,
            "sound/base.asset",
            "sound = { name = shared file = good.wav }",
        )],
        &["sound/good.wav"],
    );
    let project = Project::builder("src/mod.pdx".into(), vec![local], pdx_rules::bundled())
        .vanilla(Some(vanilla))
        .new(&db);
    let warnings = diagnostics(&db, project);
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    let warning = &warnings[0];
    assert_eq!(warning.code, Code::ConflictingAsset);
    assert_eq!(warning.arguments[1], Argument::ExpectedKind("sound".into()));
    assert_eq!(&local.text(&db)[warning.location.range.clone()], "shared");
    assert_eq!(
        &local.text(&db)[warning.related[0].range.clone()],
        "broken.wav"
    );
}
