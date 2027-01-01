#[path = "support/snapshot.rs"]
mod snapshot;
use serde_json::{Value, json};
use snapshot::snapshot;
use std::{fs, path::Path, process::Command};
use tempfile::TempDir;

const TECHNOLOGY: &str = "tech_resonance: technology = { area = physics tier = 1 category = { computing } cost = 2000 weight = 10 }";
const GOLDEN: &[u8] = include_bytes!("../../pdx-emit/tests/fixtures/mod.txt");

fn fixture(source: impl AsRef<[u8]>) -> TempDir {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("pdx.toml"), "").unwrap();
    fs::create_dir(dir.path().join("src")).unwrap();
    fs::write(dir.path().join("src/mod.pdx"), source).unwrap();
    dir
}

fn run(cwd: &Path, args: &[&str], status: i32) -> Value {
    report(cwd, args, status)["diagnostics"].take()
}

fn report(cwd: &Path, args: &[&str], status: i32) -> Value {
    let output = Command::new(env!("CARGO_BIN_EXE_pdx"))
        .current_dir(cwd)
        .env("PDX_RULES_DIR", "store")
        .env("STELLARIS_PATH", "no-game")
        .args(args)
        .arg("--reduced")
        .arg("--json")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(status), "{output:?}");
    assert!(output.stderr.is_empty(), "{output:?}");
    let mut report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["compiler_version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(report["complete"], !matches!(status, 2 | 3));
    if status != 2 {
        assert_eq!(report["reduced"], true);
        assert!(report["game"].is_null());
        let warning = report["diagnostics"].as_array_mut().unwrap().remove(0);
        assert_eq!(warning["code"], "reduced-checks");
        assert_eq!(warning["severity"], "warning");
    }
    report
}

#[test]
fn next_line_comments_allow_build_and_keep_plain_files_intact() {
    let source = TECHNOLOGY.replace(
        "tier = 1",
        "tier = 1\n# pdx-ignore-next-line duplicate-field\ntier = 2 tier = 3",
    );
    let project = fixture(&source);
    let path = Path::new("common/technology/extra.txt");
    let plain = source
        .replace("tech_resonance: technology", "tech_extra")
        .replace('\n', "\r\n");
    fs::create_dir_all(project.path().join(path.parent().unwrap())).unwrap();
    fs::write(project.path().join(path), &plain).unwrap();

    for command in ["check", "build"] {
        let result = report(project.path(), &[command], 0);
        assert_eq!(result["diagnostics"], json!([]));
        assert_eq!(result["suppressed"], 4);
    }
    let out = project.path().join("out");
    assert_eq!(fs::read(out.join(path)).unwrap(), plain.as_bytes());
    let script = fs::read_to_string(out.join("common/technology/mod.txt")).unwrap();
    assert_eq!(script.matches("tier = ").count(), 3);
}

#[test]
fn check_from_subdirectory_and_build_at_project_root() {
    let project = fixture(TECHNOLOGY);
    let src = project.path().join("src");
    let out = project.path().join("out");
    assert_eq!(run(&src, &["check"], 0), json!([]));
    assert!(!out.exists());
    assert_eq!(run(&src, &["build"], 0), json!([]));
    assert_eq!(
        fs::read(out.join("common/technology/mod.txt")).unwrap(),
        GOLDEN
    );
    assert!(!out.join("pdx.toml").exists());
    assert!(!src.join("out").exists());
}

#[test]
fn suppression_cannot_silently_drop_a_declaration() {
    for (code, declaration) in [
        ("unsupported-build-form", "study! = 1"),
        ("missing-registry-marker", "tech_probe = {}"),
        ("invalid-output-name", "output_name = CON"),
        ("invalid-value", r#"module = "sub/child""#),
    ] {
        let project = fixture(format!(
            "# pdx-ignore-next-line {code}\n{declaration}\n{TECHNOLOGY}"
        ));
        let result = report(project.path(), &["build"], 1);
        assert_eq!(result["suppressed"], 0);
        assert_eq!(result["diagnostics"][0]["code"], code);
        assert_eq!(result["diagnostics"][1]["severity"], "warning");
        assert!(!project.path().join("out").exists());
    }
}

#[test]
fn build_forms_stop_check_and_build_at_their_source_ranges() {
    let source = r#"macro! study($tech) {
    trigger = { NOT = { has_technology = $tech } }
    give_tech_option_or_progress_effect = { TECH = $tech }
}

option = { name = "Trace the signal." study! = tech_space_science_2 }

if! $config.debug { log = "Echo detected" }

for! $tech in { tech_space_science_1 tech_automated_exploration } {
    option = { name = "Study." study! = $tech }
}
"#;
    let project = fixture(source);
    for command in ["check", "build"] {
        let diagnostics = run(project.path(), &[command], 1);
        let spans = diagnostics
            .as_array()
            .unwrap()
            .iter()
            .map(|d| {
                assert_eq!(d["code"], "unsupported-build-form", "{d}");
                assert_eq!(d["severity"], "error");
                assert_eq!(d["path"], json!(Path::new("src").join("mod.pdx")));
                assert!(
                    d["message"]
                        .as_str()
                        .unwrap()
                        .ends_with("is not supported yet.")
                );
                let range = &d["range"];
                &source[range["start"].as_u64().unwrap() as usize
                    ..range["end"].as_u64().unwrap() as usize]
            })
            .collect::<Vec<_>>();
        assert_eq!(
            spans,
            [
                source.split_once("\n\n").unwrap().0,
                "$tech",
                "$tech",
                "study! = tech_space_science_2",
                r#"if! $config.debug { log = "Echo detected" }"#,
                "$config.debug",
                source[source.find("for!").unwrap()..].trim_end(),
                "study! = $tech",
                "$tech"
            ]
        );
        assert!(!project.path().join("out").exists());
    }
}

#[test]
fn missing_marker_blocks_output() {
    let project = fixture(include_bytes!(
        "../../pdx-analysis/tests/fixtures/missing-registry-marker/invalid.pdx"
    ));
    for command in ["check", "build"] {
        let diagnostics = run(project.path(), &[command], 1);
        assert_eq!(diagnostics.as_array().unwrap().len(), 1);
        let d = &diagnostics[0];
        assert_eq!(d["code"], "missing-registry-marker");
        assert_eq!(d["severity"], "error");
        assert_eq!(d["path"], json!(Path::new("src").join("mod.pdx")));
        assert_eq!(d["range"], json!({"start":0,"end":14}));
        assert!(d["message"].as_str().unwrap().contains("registry marker"));
        assert!(!project.path().join("out").exists());
    }
}

#[test]
fn explicit_project_does_not_fall_back_to_parent() {
    let project = fixture(TECHNOLOGY);
    let diagnostics = run(project.path(), &["build", "--project", "src"], 2);
    assert_eq!(diagnostics[0]["code"], "invalid-project");
    assert!(!project.path().join("out").exists());
    assert!(!project.path().join("src/out").exists());
}

#[test]
fn refuses_nonempty_destination() {
    let project = fixture(TECHNOLOGY);
    let dir = project.path().join("release");
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("keep"), "original").unwrap();
    let diagnostics = run(project.path(), &["build", "--out", "release"], 4);
    assert_eq!(diagnostics[0]["code"], "output-failed");
    assert_eq!(fs::read(dir.join("keep")).unwrap(), b"original");
    assert_eq!(fs::read_dir(dir).unwrap().count(), 1);
}

#[test]
fn warnings_allow_build_into_empty_directory() {
    let project = fixture(
        "x: technology = { area = physics tier = 1 category = { computing } cost = 2000 weight = 10 potential { cost = 1 }",
    );
    let dir = project.path().join("release");
    fs::create_dir(&dir).unwrap();
    let diagnostics = run(
        project.path(),
        &["build", "--project", ".", "--out", "release"],
        0,
    );
    assert_eq!(diagnostics[0]["severity"], "warning");
    assert!(dir.join("common/technology/mod.txt").is_file());
}

#[test]
fn invalid_arguments_and_unreadable_source_are_distinct() {
    let project = fixture([0xff]);
    assert_eq!(
        run(project.path(), &["check", "--out", "release"], 2)[0]["code"],
        "invalid-arguments"
    );
    assert_eq!(
        run(project.path(), &["build"], 3)[0]["code"],
        "analysis-failed"
    );
    assert!(!project.path().join("out").exists());
}

#[test]
fn readable_diagnostic_includes_path_range_and_suggestion() {
    let project = fixture("x: technlogy = {}");
    let output = Command::new(env!("CARGO_BIN_EXE_pdx"))
        .current_dir(project.path())
        .args(["check", "--reduced"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        stderr.contains(&format!(
            "{}:3..12",
            Path::new("src").join("mod.pdx").display()
        )),
        "{stderr}"
    );
    assert!(stderr.contains("error[unknown-kind]"));
    assert!(stderr.contains("Did you mean 'technology'?"));
}

const PIN: &str = "998b1ee43ad6e3601e5589b78045d7ef79e8f870";

fn pinned(root: &Path) -> std::path::PathBuf {
    fs::write(
        root.join("pdx.toml"),
        format!("[rules]\nrevision = \"{PIN}\"\n"),
    )
    .unwrap();
    root.join("store").join(PIN)
}

#[test]
fn pin_changes_registry_and_uses_highest_stable_version() {
    let project = fixture("x: custom = {}");
    let root = project.path();
    assert_eq!(run(root, &["check"], 1)[0]["code"], "unknown-kind");
    let dir = pinned(root);
    fs::create_dir_all(dir.join("config/nested")).unwrap();
    fs::write(
        dir.join("config/nested/test.cwt"),
        "types = { type[custom] = { path = game/common/custom } }",
    )
    .unwrap();
    let warnings = run(root, &["check"], 0);
    assert_eq!(warnings[0]["code"], "rules-version");
    for version in ["v4.9.0", "v4.10.0", "v5.0.0 beta"] {
        fs::create_dir_all(dir.join("script-docs").join(version)).unwrap();
    }
    fs::write(
        root.join("descriptor.mod"),
        "supported_version = \"4.10.*\"",
    )
    .unwrap();
    assert_eq!(run(root, &["check"], 0), json!([]));
    assert!(!root.join("out").exists());
}

#[test]
fn missing_and_rejected_pins_stop_before_output() {
    let project = fixture(TECHNOLOGY);
    let root = project.path();
    let dir = pinned(root);
    for command in ["check", "build"] {
        let errors = run(root, &[command], 2);
        assert_eq!(errors.as_array().unwrap().len(), 1);
        let d = &errors[0];
        assert_eq!(d["path"], "pdx.toml");
        assert_eq!(d["code"], "invalid-rules");
        assert_eq!(d["range"], json!({"start":19,"end":61}));
        assert_eq!(d["line"], 2);
        let message = d["message"].as_str().unwrap();
        assert!(message.contains(PIN) && message.contains("pdx install rules"));
        assert!(!root.join("out").exists());
        assert!(!root.join("store").exists());
    }
    fs::create_dir_all(dir.join("config")).unwrap();
    fs::write(
        dir.join("config/bad.cwt"),
        "\nunknown = {}\nother_unknown = {}",
    )
    .unwrap();
    let errors = run(root, &["build"], 2);
    assert_eq!(errors.as_array().unwrap().len(), 2);
    for (index, d) in errors.as_array().unwrap().iter().enumerate() {
        assert!(Path::new(d["path"].as_str().unwrap()).ends_with("config/bad.cwt"));
        assert_eq!(d["line"], index + 2);
        assert!(d["message"].as_str().unwrap().contains("earlier revision"));
    }
    assert!(!root.join("out").exists());
}

#[test]
fn bundled_version_ignores_patches_and_warns_without_blocking_build() {
    let project = fixture(TECHNOLOGY);
    let root = project.path();
    fs::write(root.join("pdx.toml"), "[future]\nx = 1").unwrap();
    for target in ["4.6.*", "4.6.1", "4.5.*"] {
        fs::write(
            root.join("descriptor.mod"),
            format!("\"supported_version\" = \"{target}\" # comment"),
        )
        .unwrap();
        let diagnostics = run(root, &["check"], 0);
        assert!(!root.join("out").exists());
        if target == "4.5.*" {
            assert_eq!(diagnostics.as_array().unwrap().len(), 1);
            assert_eq!(diagnostics[0]["severity"], "warning");
            assert_eq!(run(root, &["build"], 0), diagnostics);
            assert!(root.join("out/common/technology/mod.txt").exists());
        } else {
            assert_eq!(diagnostics, json!([]));
        }
    }
}

#[test]
fn invalid_rule_settings_are_configuration_errors() {
    let project = fixture(TECHNOLOGY);
    for setting in [
        "unknown = true",
        "revision = '../bad'",
        "revision = 42",
        "revision =",
    ] {
        fs::write(
            project.path().join("pdx.toml"),
            format!("[rules]\n{setting}"),
        )
        .unwrap();
        assert_eq!(
            run(project.path(), &["build"], 2)[0]["code"],
            "invalid-rules"
        );
        assert!(!project.path().join("out").exists());
    }
}

#[test]
fn unsafe_registry_paths_stop_before_output() {
    let project = fixture(TECHNOLOGY);
    let root = project.path();
    let dir = pinned(root).join("config");
    fs::create_dir_all(&dir).unwrap();
    for path in ["game/../outside", "/absolute", "game/C:/outside"] {
        fs::write(
            dir.join("paths.cwt"),
            format!("types = {{ type[technology] = {{\n path = {path} }} }}"),
        )
        .unwrap();
        for command in ["check", "build"] {
            let errors = run(root, &[command], 2);
            assert_eq!(errors[0]["line"], 2);
            assert!(
                errors[0]["message"]
                    .as_str()
                    .unwrap()
                    .contains("invalid-path"),
                "{errors}"
            );
            assert!(!root.join("out").exists());
            assert!(!root.join("outside").exists());
        }
    }
}

#[test]
fn custom_output_is_excluded_before_checking_the_destination() {
    let project = fixture(TECHNOLOGY);
    let root = project.path();
    let output = root.join("common/technology");
    fs::create_dir_all(&output).unwrap();
    fs::write(output.join("old.txt"), [0xff]).unwrap();
    let errors = run(root, &["build", "--out", "common/technology"], 4);
    assert_eq!(errors[0]["code"], "output-failed");
}

#[test]
fn excluded_files_do_not_count_as_project_inputs() {
    let project = tempfile::tempdir().unwrap();
    let root = project.path();
    fs::write(root.join("pdx.toml"), "").unwrap();
    for dir in [
        "out/common/technology",
        "src/common/technology",
        ".cache/common/technology",
        "common/technology/.cache",
    ] {
        fs::create_dir_all(root.join(dir)).unwrap();
        fs::write(root.join(dir).join("ignored.txt"), [0xff]).unwrap();
    }
    let errors = run(root, &["check"], 1);
    assert_eq!(errors.as_array().unwrap().len(), 1);
    assert_eq!(errors[0]["code"], "missing-entry");
}

#[test]
fn mixed_project_checks_both_sources_before_writing_either() {
    let project = fixture("tech_probe: technology = {}");
    let root = project.path();
    let dir = Path::new("common").join("technology");
    fs::create_dir_all(root.join(&dir)).unwrap();
    let plain = dir.join("plain.txt");
    fs::write(root.join(&plain), "tech_plain = {}").unwrap();
    let errors = run(root, &["check"], 1);
    let output = Command::new(env!("CARGO_BIN_EXE_pdx"))
        .current_dir(root)
        .args(["check", "--reduced"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8(output.stderr).unwrap();
    for path in [Path::new("src").join("mod.pdx"), plain.clone()] {
        assert!(
            errors
                .as_array()
                .unwrap()
                .iter()
                .any(|d| d["path"] == json!(path) && d["code"] == "missing-field")
        );
        assert!(stderr.contains(path.to_str().unwrap()));
    }
    fs::write(root.join("src/mod.pdx"), TECHNOLOGY).unwrap();
    assert_eq!(run(root, &["build"], 1)[0]["path"], json!(plain));
    assert!(!root.join("out").exists());
    fs::write(
        root.join(&plain),
        TECHNOLOGY.replace("tech_resonance: technology", "tech_plain"),
    )
    .unwrap();
    assert_eq!(run(root, &["build"], 0), json!([]));
    assert_eq!(
        fs::read(root.join("out").join(&plain)).unwrap(),
        fs::read(root.join(plain)).unwrap()
    );
    assert_eq!(
        fs::read(root.join("out/common/technology/mod.txt")).unwrap(),
        GOLDEN
    );
}

#[test]
fn build_groups_nested_modules_in_declaration_order_under_their_top_level_name() {
    let tech = |name: &str| TECHNOLOGY.replace("tech_resonance", name);
    let project = fixture(format!(
        "{}\nmodule = resonance\n{}",
        tech("first"),
        tech("last")
    ));
    let root = project.path();
    let src = root.join("src");
    fs::create_dir(src.join("resonance")).unwrap();
    fs::write(
        src.join("resonance.pdx"),
        format!("module = technologies\n{}\nmodule = events", tech("middle")),
    )
    .unwrap();
    fs::write(src.join("resonance/technologies.pdx"), TECHNOLOGY).unwrap();
    fs::write(src.join("resonance/events.pdx"), tech("after")).unwrap();
    fs::write(src.join("draft.pdx"), "hidden: technology = {}\ncost =").unwrap();
    for stem in ["mod", "galaxy"] {
        if stem == "galaxy" {
            fs::rename(src.join("mod.pdx"), src.join("galaxy.pdx")).unwrap();
            fs::write(
                root.join("pdx.toml"),
                "[project]\nentry = \"src/galaxy.pdx\"",
            )
            .unwrap();
        }
        let diagnostics = run(root, &["build", "--out", stem], 0);
        assert_eq!(diagnostics[0]["code"], "outside-build");
        if stem == "galaxy" {
            assert_eq!(diagnostics[1]["code"], "previous-output");
        }
        let dir = root.join(stem).join("common/technology");
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 2);
        let keys = |name: &str| {
            fs::read_to_string(dir.join(format!("{name}.txt")))
                .unwrap()
                .lines()
                .filter_map(|line| line.split_once(" = {"))
                .filter(|(key, _)| !key.starts_with(' '))
                .map(|(key, _)| key.to_owned())
                .collect::<Vec<_>>()
        };
        assert_eq!(keys(stem), ["first", "last"]);
        assert_eq!(keys("resonance"), ["tech_resonance", "middle", "after"]);
    }
}

#[test]
fn build_preserves_plain_bytes_and_excludes_compiler_and_author_paths() {
    let project = fixture(TECHNOLOGY);
    let root = project.path();
    fs::write(
        root.join("pdx.toml"),
        r#"[project]
exclude = ["notes", "events/draft.txt"]"#,
    )
    .unwrap();
    let copies: &[(&str, &[u8])] = &[
        ("descriptor.mod", b"name = \"Probe\"\r\n"),
        ("events/legacy.txt", b"country_event = { id = probe.1 title = \"probe_title\" desc = \"probe_desc\" picture = GFX_evt_space is_triggered_only = yes }\r\n"),
        ("localisation/probe_l_english.yml", b"\xef\xbb\xbfl_english:\r\n probe_title:0 \"Title\"\r\n"),
        ("thumbnail.png", &[0x89, 0xff, 0, 0x0a]),
        ("credits.txt", b"Contributors\r\n"),
        ("notes.txt", b"Keep this file"),
    ];
    for (name, bytes) in copies {
        let path = root.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }
    for name in [
        "src/asset.png",
        ".git/config",
        ".gitignore",
        ".pdx/cache",
        "Notes/private",
        "events/draft.txt",
        "out/events/old.txt",
    ] {
        let path = root.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, [0xff]).unwrap();
    }
    assert_eq!(run(root, &["build", "--out", "release"], 0), json!([]));
    let out = root.join("release");
    for (name, bytes) in copies {
        assert_eq!(fs::read(out.join(name)).unwrap(), *bytes, "{name}");
    }
    assert_eq!(
        fs::read(out.join("common/technology/mod.txt")).unwrap(),
        GOLDEN
    );
    for name in [
        "src",
        "pdx.toml",
        ".git",
        ".gitignore",
        ".pdx",
        "out",
        "release",
        "Notes",
        "events/draft.txt",
    ] {
        assert!(!out.join(name).exists(), "{name}");
    }
}

#[test]
fn plain_mod_needs_no_entry_or_parseable_script() {
    let project = tempfile::tempdir().unwrap();
    let root = project.path();
    fs::write(root.join("descriptor.mod"), "name = \"Art\"").unwrap();
    fs::write(root.join("thumbnail.png"), [0xff, 0]).unwrap();
    assert_eq!(run(root, &["build"], 0), json!([]));
    for name in ["descriptor.mod", "thumbnail.png"] {
        assert_eq!(
            fs::read(root.join("out").join(name)).unwrap(),
            fs::read(root.join(name)).unwrap()
        );
    }
}

#[test]
fn output_conflict_names_both_sources_once_before_writing() {
    let project = fixture(format!(
        "{TECHNOLOGY}\n{}",
        TECHNOLOGY.replace("resonance", "second")
    ));
    let root = project.path();
    let plain = Path::new("common").join("technology").join("mod.txt");
    fs::create_dir_all(root.join(plain.parent().unwrap())).unwrap();
    fs::write(root.join(&plain), "# hand-written").unwrap();
    fs::write(root.join("descriptor.mod"), "").unwrap();
    for command in ["check", "build"] {
        let errors = run(root, &[command], 1);
        assert_eq!(errors.as_array().unwrap().len(), 1);
        assert_eq!(errors[0]["code"], "output-conflict");
        assert_eq!(errors[0]["path"], json!(Path::new("src").join("mod.pdx")));
        assert_eq!(
            Path::new(errors[0]["related"][0]["path"].as_str().unwrap()),
            plain
        );
        assert!(!root.join("out").exists());
    }
}

#[cfg(unix)]
#[test]
fn literal_backslashes_in_a_filename_are_not_directory_separators() {
    let project = fixture("");
    let root = project.path();
    let name = r"..\credits.txt";
    fs::write(root.join(name), "credits").unwrap();
    assert_eq!(run(root, &["build"], 0), json!([]));
    assert_eq!(fs::read(root.join("out").join(name)).unwrap(), b"credits");
    assert!(!root.join("credits.txt").exists());
}

#[test]
fn output_conflicts_use_the_same_case_and_unicode_rules_as_module_names() {
    for (generated, plain) in [("Écho", "e\u{301}cho.txt"), ("σ", "ς.txt")] {
        let project = fixture(format!("output_name = {generated}\n{TECHNOLOGY}"));
        let root = project.path();
        let dir = root.join("common/technology");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(plain), "# hand-written").unwrap();
        let errors = run(root, &["build"], 1);
        assert_eq!(errors[0]["code"], "output-conflict", "{errors}");
        assert!(!root.join("out").exists());
    }
}

#[test]
fn generated_and_copied_files_cannot_require_each_other_as_directories() {
    for name in ["common", "common/technology/mod.txt/notes.txt"] {
        let project = fixture(TECHNOLOGY);
        let root = project.path();
        let file = root.join(name);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, "# hand-written").unwrap();
        for command in ["check", "build"] {
            let errors = run(root, &[command], 1);
            assert_eq!(errors[0]["code"], "output-conflict", "{errors}");
            assert!(!root.join("out").exists());
        }
    }
}

#[test]
fn output_conflict_ignores_repeated_separators_in_rule_paths() {
    let project = fixture("x: custom = {}");
    let root = project.path();
    let rules = pinned(root).join("config");
    fs::create_dir_all(&rules).unwrap();
    fs::write(
        rules.join("paths.cwt"),
        "types = { type[custom] = { path = game/common//custom } }",
    )
    .unwrap();
    fs::create_dir_all(root.join("common/custom")).unwrap();
    fs::write(root.join("common/custom/mod.txt"), "# hand-written").unwrap();
    let errors = run(root, &["build"], 1);
    let codes: Vec<_> = errors
        .as_array()
        .unwrap()
        .iter()
        .filter(|item| item["severity"] == "error")
        .map(|item| &item["code"])
        .collect();
    assert_eq!(codes, ["output-conflict"], "{errors}");
    assert!(!root.join("out").exists());
}

#[test]
fn project_scope_overrides_follow_the_pin_and_emit_no_script() {
    let project = fixture(
        "a: army = { resources = { from = { country_only = yes } } }\nb: army = { resources = { from = { country_only = yes } } }",
    );
    let root = project.path();
    let dir = pinned(root);
    let config = dir.join("config/test.cwt");
    fs::create_dir_all(config.parent().unwrap()).unwrap();
    fs::create_dir_all(dir.join("script-docs/4.6.0")).unwrap();
    let rules = include_str!("../../pdx-project/tests/fixtures/overrides/army.cwt");
    fs::write(&config, rules).unwrap();
    let errors = run(root, &["check"], 1);
    assert_eq!(errors.as_array().unwrap().len(), 2);
    for error in errors.as_array().unwrap() {
        assert_eq!(error["code"], "scope-mismatch");
        assert_eq!(error["severity"], "error");
        assert!(error["message"].as_str().unwrap().contains("species"));
    }

    let manifest = root.join("pdx.toml");
    let pin = fs::read_to_string(&manifest).unwrap();
    let settings = include_str!("../../pdx-project/tests/fixtures/overrides/valid.toml");
    fs::write(&manifest, format!("{pin}{settings}")).unwrap();
    assert_eq!(run(root, &["build"], 0), json!([]));
    let output = root.join("out/common/armies/mod.txt");
    let script = fs::read_to_string(&output).unwrap();
    assert_eq!(script.matches("country_only = yes").count(), 2);
    assert!(!root.join("out/pdx.toml").exists());

    let next = "a".repeat(40);
    let revision = root.join("store").join(&next);
    fs::create_dir_all(revision.join("config")).unwrap();
    fs::create_dir_all(revision.join("script-docs/4.6.0")).unwrap();
    fs::write(
        revision.join("config/test.cwt"),
        rules.replace("from = species", "from = country"),
    )
    .unwrap();
    let updated = pin.replace(PIN, &next);
    fs::write(&manifest, format!("{updated}{settings}")).unwrap();
    let warnings = run(root, &["build", "--out", "out/updated"], 0);
    assert_eq!(warnings[0]["code"], "redundant-rule-override");
    assert_eq!(warnings[0]["severity"], "warning");
    fs::write(&manifest, updated).unwrap();
    assert_eq!(
        run(root, &["build", "--out", "out/clean"], 0)[0]["code"],
        "previous-output"
    );
    assert_eq!(
        fs::read_to_string(root.join("out/clean/common/armies/mod.txt")).unwrap(),
        script
    );
}

#[test]
fn event_names_and_manual_renames_preserve_the_generated_mod() {
    let caller = r#"
        module = encounter
        namespace = resonance
        scripted_effect apply<country>(ACTION: effect<country>) { $ACTION$ }
        scripted_effect check_story<country>(WHICH: event = resonance.100) {
            if = { limit = { has_active_event = { $WHICH$ } } }
        }
        start_story: scripted_effect = { country_event = { id = $WHICH|resonance.100$ } }
        country_event = { id = resonance.102 base = resonance.100 }
        country_event = {
            id = resonance.101 is_triggered_only = yes hide_window = yes
            trigger = { has_active_event = { resonance.100 } }
            immediate = {
                apply = { ACTION = { country_event = { id = resonance.100 } } }
                apply = { ACTION = "country_event = { id = resonance.100 } country_event = { id = resonance.100 }" }
                start_story = { WHICH = resonance.100 }
                set_country_flag = encounter
                country_event = { id = resonance.100 }
            }
        }
        on_game_start_country = {
            events = { resonance.100 resonance.101 }
            random_events = { 10 = resonance.100 5 = 0 }
        }
    "#;
    let event = "country_event = { id = resonance.100 is_triggered_only = yes hide_window = yes }";
    let project = fixture(caller);
    let root = project.path();
    let module = root.join("src/encounter.pdx");
    fs::write(&module, event).unwrap();
    assert_eq!(run(root, &["build"], 0), json!([]));
    let original = snapshot(&root.join("out"));
    for name in ["encounter", "first_contact"] {
        fs::write(&module, format!("{name}: {event}")).unwrap();
        fs::write(
            root.join("src/mod.pdx"),
            caller.replace("resonance.100", name),
        )
        .unwrap();
        assert_eq!(run(root, &["build"], 0), json!([]));
        assert_eq!(snapshot(&root.join("out")), original);
    }
}

const HELLO_GALAXY: &str = include_str!("../../../examples/hello-galaxy/src/mod.pdx");

#[test]
fn hello_galaxy_build_matches_the_complete_mod() {
    fn compare_tree(expected: &Path, actual: &Path) {
        let entries = fs::read_dir(expected).unwrap();
        let mut count = 0;
        for entry in entries {
            let entry = entry.unwrap();
            let output = actual.join(entry.file_name());
            if entry.path().is_dir() {
                compare_tree(&entry.path(), &output);
            } else {
                assert_eq!(
                    fs::read(entry.path()).unwrap(),
                    fs::read(&output).unwrap(),
                    "{output:?}"
                );
            }
            count += 1;
        }
        assert_eq!(fs::read_dir(actual).unwrap().count(), count, "{actual:?}");
    }

    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let output = tempfile::tempdir().unwrap();
    let diagnostics = run(
        &root.join("../../examples/hello-galaxy"),
        &["build", "--out", output.path().to_str().unwrap()],
        0,
    );
    assert_eq!(diagnostics, json!([]));
    compare_tree(&root.join("tests/fixtures/hello-galaxy"), output.path());
}

#[test]
fn hello_galaxy_checks_the_flag_and_survey_contract() {
    for (before, after, code, target) in [
        (
            "set_country_flag",
            "set_planet_flag",
            "flag-kind-mismatch",
            "hello_galaxy_heard_the_hum",
        ),
        (
            "from = system",
            "from = planet",
            "event-scope-mismatch",
            "the_hum_returns",
        ),
    ] {
        let source = HELLO_GALAXY.replace(before, after);
        let project = fixture(&source);
        let diagnostics = run(project.path(), &["check"], 1);
        let start = source.rfind(target).unwrap();
        assert!(
            diagnostics.as_array().unwrap().iter().any(|d| {
                d["code"] == code
                    && d["range"] == json!({"start": start, "end": start + target.len()})
            }),
            "{diagnostics}"
        );
    }
}

#[test]
fn rebuild_after_module_rename() {
    let project = fixture("module = resonance");
    let root = project.path();
    let out = root.join("out");
    let state = root.join(".pdx");
    let build = |status| report(root, &["build"], status)["operation"].take();
    fs::write(root.join("src/resonance.pdx"),format!("{TECHNOLOGY}\ncountry_event = {{ id = probe.1 title = probe_title desc = probe_desc picture = GFX_evt_space is_triggered_only = yes }}")).unwrap();
    fs::write(root.join("descriptor.mod"), "name=\"test\"").unwrap();
    assert_eq!(build(0)["created"].as_array().unwrap().len(), 3);
    let unchanged = |status| {
        let before = (snapshot(&out), snapshot(&state));
        let op = build(status);
        assert_eq!(before, (snapshot(&out), snapshot(&state)));
        op
    };
    assert_eq!(unchanged(0)["kept"], 3);
    assert!(!out.join(".pdx").exists());
    assert!(
        Command::new("git")
            .args(["init", "-q"])
            .current_dir(root)
            .status()
            .unwrap()
            .success()
    );
    assert!(
        Command::new("git")
            .args(["status", "--porcelain", "--", ".pdx"])
            .current_dir(root)
            .output()
            .unwrap()
            .stdout
            .is_empty()
    );
    fs::write(root.join("src/mod.pdx"), "module =").unwrap();
    unchanged(1);
    fs::write(root.join("src/mod.pdx"), "module = echo").unwrap();
    fs::rename(root.join("src/resonance.pdx"), root.join("src/echo.pdx")).unwrap();
    let edited = out.join("common/technology/resonance.txt");
    fs::write(&edited, "manual").unwrap();
    fs::write(out.join("credits.txt"), "author").unwrap();
    let refusal = unchanged(4);
    assert_eq!(
        Path::new(refusal["refused"][0]["path"].as_str().unwrap()),
        Path::new("common/technology/resonance.txt")
    );
    assert_eq!(refusal["refused"][0]["reason"], "owned file was edited");
    let conflict = out.join("events/echo.txt");
    fs::write(&conflict, "author").unwrap();
    assert_eq!(unchanged(4)["refused"].as_array().unwrap().len(), 2);
    fs::remove_file(edited).unwrap();
    assert_eq!(unchanged(4)["refused"][0]["reason"], "file is not owned");
    fs::remove_file(&conflict).unwrap();
    let op = build(0);
    let paths =
        |value: &Value| serde_json::from_value::<Vec<std::path::PathBuf>>(value.clone()).unwrap();
    assert_eq!(paths(&op["removed"]), [Path::new("events/resonance.txt")]);
    assert_eq!(
        paths(&op["created"]),
        [
            Path::new("common/technology/echo.txt"),
            Path::new("events/echo.txt")
        ]
    );
    assert_eq!(fs::read(out.join("credits.txt")).unwrap(), b"author");
    fs::remove_file(&conflict).unwrap();
    fs::write(root.join("descriptor.mod"), "name=\"changed\"").unwrap();
    let op = build(0);
    assert_eq!(paths(&op["created"]), [Path::new("events/echo.txt")]);
    assert_eq!(op["replaced"], json!(["descriptor.mod"]));
    fs::remove_dir_all(state.join("builds")).unwrap();
    assert_eq!(
        unchanged(4)["refused"][0]["reason"],
        "destination is not owned"
    );
}

#[test]
fn configured_and_recorded_outputs_stay_out_of_discovery() {
    let project = fixture(TECHNOLOGY);
    let root = project.path();
    let cwd = root.join("work");
    fs::create_dir(&cwd).unwrap();
    let manifest = root.join("pdx.toml");
    fs::rename(root.join("src/mod.pdx"), root.join("mod.pdx")).unwrap();
    let configure = |dir: &str| {
        fs::write(
            &manifest,
            format!("[project]\nentry = \"mod.pdx\"\nout_dir = \"{dir}\""),
        )
        .unwrap()
    };
    configure("dist");
    run(&cwd, &["build"], 0);
    let dist = root.join("dist");
    assert_eq!(
        fs::read(dist.join("common/technology/mod.txt")).unwrap(),
        GOLDEN
    );
    fs::write(dist.join("draft.pdx"), "invalid =").unwrap();
    let before = snapshot(&dist);
    assert_eq!(run(root, &["check"], 0), json!([]));
    let info = run(&cwd, &["build", "--out", "release"], 0);
    assert_eq!(info[0]["severity"], "info");
    assert!(info[0]["message"].as_str().unwrap().contains("dist"));
    let release = cwd.join("release");
    assert!(release.join("common/technology/mod.txt").is_file());
    assert!(!release.join("dist").exists());
    fs::write(release.join("draft.pdx"), "invalid =").unwrap();
    assert_eq!(run(root, &["check"], 0), json!([]));
    configure("next");
    let info = run(root, &["build"], 0);
    assert!(info[0]["message"].as_str().unwrap().contains("release"));
    assert_eq!(snapshot(&dist), before);
    assert!(!root.join("next/work/release").exists());
    assert!(!root.join("next/dist").exists());
    configure("dist");
    assert_eq!(run(root, &["build"], 0)[0]["code"], "previous-output");
    assert_eq!(run(root, &["build"], 0), json!([]));
}

#[test]
fn safe_override_keeps_the_entry_visible() {
    let project = fixture(TECHNOLOGY);
    let root = project.path();
    fs::write(root.join("pdx.toml"), "[project]\nout_dir = 'src'").unwrap();
    run(root, &["build", "--out", "release"], 0);
    assert_eq!(
        fs::read(root.join("release/common/technology/mod.txt")).unwrap(),
        GOLDEN
    );
}

#[test]
fn unsafe_destinations_leave_the_project_unchanged() {
    let project = fixture(TECHNOLOGY);
    let root = project.path();
    let manifest = root.join("pdx.toml");
    fs::write(
        &manifest,
        "[dependencies]\nPartner = { path = '../PartnerMod' }",
    )
    .unwrap();
    let before = snapshot(root);
    for dir in [
        "src",
        ".",
        ".pdx/build",
        "../PartnerMod",
        "../PartnerMod/missing",
        "no-game/build",
        "missing/../src/generated",
    ] {
        let errors = run(root, &["build", "--out", dir], 2);
        assert_eq!(errors[0]["code"], "invalid-project");
        assert_eq!(snapshot(root), before);
    }
    for value in ["5", "''", "'src'"] {
        fs::write(&manifest, format!("[project]\n\nout_dir = {value}")).unwrap();
        let before = snapshot(root);
        for command in ["check", "build"] {
            let errors = run(root, &[command], 2);
            assert_eq!(errors[0]["line"], 3);
            assert_eq!(snapshot(root), before);
        }
    }
}

#[cfg(unix)]
#[test]
fn output_links_cannot_redirect_writes_or_removals() {
    use std::os::unix::fs::symlink;
    let project = fixture(TECHNOLOGY);
    let root = project.path();
    let outside = tempfile::tempdir().unwrap();
    fs::write(outside.path().join("keep.txt"), "safe").unwrap();
    symlink(root.join("src"), root.join("alias")).unwrap();
    symlink(outside.path(), root.join("link")).unwrap();
    let before = snapshot(outside.path());
    for dir in ["alias/new", "link", "missing/../link"] {
        run(root, &["build", "--out", dir], 2);
        assert!(!root.join(".pdx").exists());
        assert!(!root.join("src/new").exists());
    }
    fs::create_dir(root.join("events")).unwrap();
    fs::write(root.join("events/keep.txt"), "safe").unwrap();
    run(root, &["build"], 0);
    fs::remove_dir_all(root.join("events")).unwrap();
    fs::remove_dir_all(root.join("out/events")).unwrap();
    symlink(outside.path(), root.join("out/events")).unwrap();
    fs::write(root.join("new.txt"), "new").unwrap();
    let state = snapshot(&root.join(".pdx"));
    run(root, &["build"], 2);
    assert_eq!(snapshot(&root.join(".pdx")), state);
    assert!(!root.join("out/new.txt").exists());
    assert_eq!(snapshot(outside.path()), before);
}

#[cfg(unix)]
#[test]
fn linked_source_protects_an_owned_file_from_removal() {
    let project = fixture(TECHNOLOGY);
    let root = project.path();
    fs::write(root.join("author.txt"), TECHNOLOGY).unwrap();
    run(root, &["build"], 0);
    fs::remove_file(root.join("author.txt")).unwrap();
    fs::remove_file(root.join("src/mod.pdx")).unwrap();
    std::os::unix::fs::symlink(root.join("out/author.txt"), root.join("src/mod.pdx")).unwrap();
    let before = snapshot(root);
    run(root, &["build"], 2);
    assert_eq!(snapshot(root), before);
}

#[test]
fn moved_entry_does_not_reimport_previous_output() {
    let project = fixture(TECHNOLOGY);
    let root = project.path();
    run(root, &["build", "--out", "dist"], 0);
    fs::rename(root.join("src"), root.join("dist/code")).unwrap();
    fs::write(
        root.join("pdx.toml"),
        "[project]\nentry = 'dist/code/mod.pdx'\nout_dir = 'next'",
    )
    .unwrap();
    run(root, &["build"], 0);
    assert!(root.join("next/common/technology/mod.txt").exists());
    assert!(!root.join("next/dist").exists());
}

#[test]
fn discard_edits_requires_a_terminal_before_writing() {
    let project = fixture(TECHNOLOGY);
    let root = project.path();
    let before = snapshot(root);
    let diagnostics = run(root, &["build", "--discard-edits"], 2);
    assert_eq!(diagnostics[0]["code"], "invalid-arguments");
    assert_eq!(snapshot(root), before);
}

#[test]
fn deploy_reconciles_only_the_recorded_build() {
    let project = fixture("module = resonance");
    let root = project.path();
    fs::write(root.join("src/resonance.pdx"), TECHNOLOGY).unwrap();
    fs::write(
        root.join("descriptor.mod"),
        "name=\"Test\"\n path = \"old\"",
    )
    .unwrap();
    fs::write(
        root.join("pdx.toml"),
        "[deploy]\nname='echo'\nmod_dir='mods'",
    )
    .unwrap();
    let out = root.join("out");
    let target = root.join("mods/echo");
    let launcher = root.join("mods/echo.mod");
    fs::create_dir_all(&target).unwrap();
    report(root, &["build"], 0);
    fs::write(out.join("author.txt"), "author").unwrap();
    let deploy = |status| report(&root.join("src"), &["deploy"], status)["operation"].take();
    let op = deploy(0);
    assert_eq!(op["deployment"]["created"].as_array().unwrap().len(), 3);
    assert_eq!(op["build"]["kept"], 3);
    assert!(!target.join("author.txt").exists());
    assert_eq!(
        fs::read(target.join("descriptor.mod")).unwrap(),
        fs::read(out.join("descriptor.mod")).unwrap()
    );
    let contents = fs::read_to_string(&launcher).unwrap();
    assert!(contents.starts_with("name=\"Test\"\npath=\""));
    assert!(!contents.contains("\"old\""));
    fs::write(target.join("author.txt"), "local").unwrap();
    let state = || {
        (
            snapshot(&out),
            snapshot(&target),
            snapshot(&root.join(".pdx")),
            launcher.metadata().unwrap().modified().unwrap(),
        )
    };
    let before = state();
    assert_eq!(deploy(0)["deployment"]["kept"], 4);
    assert_eq!(state(), before);
    fs::write(root.join("src/mod.pdx"), "module =").unwrap();
    deploy(1);
    assert_eq!(state(), before);
    fs::write(root.join("src/mod.pdx"), "module = new_name").unwrap();
    fs::rename(
        root.join("src/resonance.pdx"),
        root.join("src/new_name.pdx"),
    )
    .unwrap();
    fs::write(&launcher, "manual").unwrap();
    assert_eq!(deploy(4)["deployment"]["refused"][0]["path"], "echo.mod");
    assert!(out.join("common/technology/new_name.txt").exists());
    assert!(target.join("common/technology/resonance.txt").exists());
    fs::write(&launcher, contents).unwrap();
    deploy(0);
    assert!(!target.join("common/technology/resonance.txt").exists());
    assert_eq!(
        fs::read(target.join("common/technology/new_name.txt")).unwrap(),
        GOLDEN
    );
    assert_eq!(fs::read(target.join("author.txt")).unwrap(), b"local");
    let moved = report(
        root,
        &["deploy", "--name", "second", "--mod-dir", "other"],
        0,
    );
    assert!(
        moved["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["code"] == "previous-output")
    );
    assert!(root.join("other/second.mod").is_file());
    assert!(launcher.exists());
}

#[test]
fn deployment_requires_valid_settings_and_refuses_foreign_launcher() {
    let project = fixture(TECHNOLOGY);
    let root = project.path();
    let args = ["deploy", "--name", "echo", "--mod-dir", "mods"];
    report(root, &args, 2);
    fs::write(root.join("descriptor.mod"), "name=\"Test\"").unwrap();
    report(root, &["deploy"], 2);
    for name in ["../x", "..", ".", "x\\y", "x/y", ""] {
        report(root, &["deploy", "--mod-dir", "mods", "--name", name], 2);
    }
    assert!(!root.join("out").exists());
    fs::create_dir(root.join("mods")).unwrap();
    fs::write(root.join("mods/echo.mod"), "foreign").unwrap();
    report(root, &args, 4);
    assert_eq!(fs::read(root.join("mods/echo.mod")).unwrap(), b"foreign");
    assert!(!root.join("mods/echo").exists());
    assert_eq!(
        fs::read(root.join("out/mods/echo.mod")).unwrap(),
        b"foreign"
    );
}

#[test]
fn deploy_defaults_to_launcher_game_data_and_project_name() {
    let project = fixture(TECHNOLOGY);
    let root = project.path();
    let game = tempfile::tempdir().unwrap();
    let user = tempfile::tempdir().unwrap();
    fs::write(root.join("descriptor.mod"), "name=\"Test\"").unwrap();
    fs::write(
        game.path().join("launcher-settings.json"),
        json!({"gameDataPath":user.path()}).to_string(),
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_pdx"))
        .current_dir(root)
        .env("STELLARIS_PATH", game.path())
        .args(["deploy", "--reduced"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(
        user.path()
            .join("mod")
            .join(root.file_name().unwrap())
            .join("descriptor.mod")
            .is_file()
    );
}

#[test]
fn clean_previews_previous_build_without_changing_outputs() {
    let project = fixture(TECHNOLOGY);
    let root = project.path().canonicalize().unwrap();
    fs::write(root.join("descriptor.mod"), "name=\"Test\"").unwrap();
    fs::write(
        root.join("pdx.toml"),
        "[deploy]\nname='echo'\nmod_dir='mods'",
    )
    .unwrap();
    report(&root, &["build"], 0);
    report(&root, &["build", "--out", "release"], 0);
    report(&root, &["deploy"], 0);
    let author = root.join("release/notes.txt");
    fs::write(&author, "keep").unwrap();
    let clean = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_pdx"))
            .current_dir(&root)
            .args(["clean", "--json"])
            .args(args)
            .output()
            .unwrap()
    };
    assert_eq!(clean(&[]).status.code(), Some(2));
    let preview = clean(&["--dry-run"]);
    assert!(preview.status.success());
    let json: Value = serde_json::from_slice(&preview.stdout).unwrap();
    let entries = json["operation"]["destinations"].as_array().unwrap();
    assert_eq!(entries.len(), 3);
    assert_eq!(entries[0]["destination"], json!(root.join("release")));
    assert_eq!(entries[0]["state"], "previous");
    assert_eq!(entries[0]["selected"], true);
    assert!(
        entries[0]["keep"]
            .as_array()
            .unwrap()
            .contains(&json!(author))
    );
    for e in &entries[1..] {
        assert_eq!(e["state"], "current");
        assert_eq!(e["selected"], false);
        assert_eq!(e["remove"], json!([]));
    }
    assert_eq!(entries[2]["kind"], "deployment");
    for path in [
        "release/descriptor.mod",
        "out/descriptor.mod",
        "mods/echo.mod",
    ] {
        assert!(root.join(path).is_file());
    }
}
