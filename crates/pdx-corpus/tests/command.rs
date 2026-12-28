use std::process::Command;

fn command(layout: &str) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_pdx-corpus"));
    command.env(
        "STELLARIS_PATH",
        format!("tests/{layout}/steamapps/common/Stellaris"),
    );
    command
}

#[test]
fn writes_and_compares_classified_diagnostics_for_checked_inputs() {
    let dir = std::env::temp_dir().join(format!("pdx-corpus-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let mut cmd = command("complete");
    cmd.env("PDX_BASELINE_DIR", &dir);
    let output = cmd.arg("--write-baseline").output().unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(output.stderr.is_empty());
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("peak memory"));
    assert_eq!(stdout.matches("File inventory | ").count(), 6);
    assert_eq!(stdout.matches("Asset definitions sprite ").count(), 6);
    assert_eq!(stdout.matches("Asset relationships ").count(), 6);
    let dependency = stdout
        .split("Ancient Cache of Technologies (read-only dependency)")
        .nth(1)
        .unwrap();
    assert!(dependency.contains("File inventory | 4 files"));
    assert!(dependency.contains("Asset definitions sprite 2\n"));
    assert!(dependency.contains("Asset relationships 2\n"));
    assert!(stdout.contains("Complex enum policy_flag | 1\n"));
    assert_eq!(stdout.matches("Time extracting vanilla facts").count(), 1);
    assert!(!dir.join("1419304439.json").exists());
    for id in ["2178603631", "1504307690"] {
        let user: serde_json::Value =
            serde_json::from_slice(&std::fs::read(dir.join(format!("{id}.json"))).unwrap())
                .unwrap();
        assert_eq!(user["providers"][0], "Stellaris Test v1.2.3 (abcd)");
        assert!(
            user["providers"][1]
                .as_str()
                .unwrap()
                .contains("10000000000000000005")
        );
        assert_eq!(user["rows"], serde_json::json!([]));
    }
    assert_eq!(stdout.matches("Time reading localization ").count(), 6);
    assert!(stdout.contains("Time reading localization vanilla | 1 files |"));
    assert!(stdout.contains("Localization l_english 10 keys"));
    assert!(stdout.contains("Time parsing 1121692237 | 2 files |"));
    assert_eq!(stdout.matches("Time parsing ").count(), 5);
    assert_eq!(stdout.matches("Files matched ").count(), 5);
    assert!(stdout.contains(
        "Files matched 8 | unmatched 1\nDefinitions event 1\nDefinitions policy 1\nDefinitions scripted_effect 2\nDefinitions scripted_trigger 3\nDefinitions technology 2\n"
    ));
    assert_eq!(stdout.matches("Subtype technology.start 1\n").count(), 1);
    assert_eq!(
        stdout.matches("Subtype event.triggered&hidden 1\n").count(),
        5
    );
    assert_eq!(stdout.matches("Rows ").count(), 5);
    assert_eq!(stdout.matches("Events with known FROM | 0\n").count(), 5);
    assert_eq!(
        stdout
            .matches("Event target reads | known 0 | uncertain 0 | no reaching save 0\n")
            .count(),
        5
    );
    for (kind, total, called) in [
        ("scripted_trigger", 3, "2/3 (66.7%)"),
        ("scripted_effect", 2, "1/2 (50.0%)"),
    ] {
        let line = format!(
            "Script inference {kind} THIS | narrowed 0/0 (0.0%) | unrestricted 0/0 (0.0%) | unknown 0/0 (0.0%)\n"
        );
        assert_eq!(stdout.matches(&line).count(), 4);
        assert!(stdout.contains(&format!(
            "Script inference {kind} THIS | narrowed {total}/{total} (100.0%)"
        )));
        let verification = format!(
            "Script verification {kind} | called from known THIS 0/0 (0.0%) | contradicting calls 0\n"
        );
        assert_eq!(stdout.matches(&verification).count(), 4);
        assert!(stdout.contains(&format!(
            "Script verification {kind} | called from known THIS {called} | contradicting calls 0\n"
        )));
    }
    assert_eq!(
        stdout
            .matches("Scripted variable uses resolved only by vanilla | ")
            .count(),
        4
    );
    assert!(stdout.contains("Scripted variable uses resolved only by vanilla | 2\n"));
    assert_eq!(
        stdout
            .matches("Calls using vanilla name templates | 1\n")
            .count(),
        1
    );
    assert_eq!(
        stdout
            .matches("Calls using vanilla name templates | 0\n")
            .count(),
        3
    );
    assert_eq!(stdout.matches("Inline calls expanded ").count(), 5);
    let identities = stdout
        .lines()
        .filter(|line| {
            ![
                "File inventory ",
                "Asset definitions ",
                "Asset relationships ",
                "Complex enum ",
                "Scripted variable ",
                "Event target reads ",
                "Calls using vanilla name templates ",
                "Script inference ",
                "Script verification ",
                "Inline ",
                "Localization ",
                "Missing localization ",
                "Time ",
                "Files ",
                "Definitions ",
                "Subtype ",
                "Events with known FROM ",
                "Rows ",
            ]
            .iter()
            .any(|prefix| line.starts_with(prefix))
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(identities + "\n", "\
Stellaris Test v1.2.3 (abcd)
Gigastructural Engineering | Workshop 1121692237 | manifest 10000000000000000001 | version 1.*
Acquisition of Technology | Workshop 2178603631 | manifest 10000000000000000002 | version 2.*
Ancient Cache of Technologies: Override | Workshop 1504307690 | manifest 10000000000000000003 | version 3.*
Precursor Selection | Workshop 3039370479 | manifest 10000000000000000004 | version 4.*
Ancient Cache of Technologies (read-only dependency) | Workshop 1419304439 | manifest 10000000000000000005 | version 5.*
");
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 5);
    let file = dir.join("1121692237.json");
    let read =
        || serde_json::from_slice::<serde_json::Value>(&std::fs::read(&file).unwrap()).unwrap();
    let mut baseline = read();
    let row = &mut baseline["rows"][0];
    assert_eq!(
        row,
        &serde_json::json!({"path":"events/sub/example.txt","line":2,"code":"stray-closing-brace","arguments":[],"class":null,"link":null})
    );

    let compare = |data: &serde_json::Value, problem: Option<&str>| {
        std::fs::write(&file, data.to_string()).unwrap();
        let result = command("complete")
            .env("PDX_BASELINE_DIR", &dir)
            .output()
            .unwrap();
        assert_eq!(result.status.success(), problem.is_none(), "{result:?}");
        let errors = String::from_utf8(result.stderr).unwrap();
        assert_eq!(
            errors.lines().count(),
            usize::from(problem.is_some()),
            "{errors}"
        );
        if let Some(problem) = problem {
            assert!(errors.contains(problem), "{errors}");
        }
        String::from_utf8(result.stdout).unwrap()
    };
    let mut read_only = command("complete");
    read_only
        .env("PDX_BASELINE_DIR", &dir)
        .arg("--baseline-only");
    let result = read_only.output().unwrap();
    assert!(!result.status.success());
    assert!(
        String::from_utf8(result.stderr)
            .unwrap()
            .contains("unclassified")
    );

    compare(&baseline, Some("unclassified"));
    baseline["rows"][0]["class"] = "input-defect".into();
    let full = compare(&baseline, None);
    assert_eq!(full.matches(" | seed 81 | ").count(), 5);
    let result = read_only.output().unwrap();
    assert!(result.status.success(), "{result:?}");
    let report = String::from_utf8(result.stdout).unwrap();
    assert_eq!(report.matches("Rows ").count(), 5);
    assert!(!report.contains("Mutation"));
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        baseline.to_string()
    );
    assert!(cmd.output().unwrap().status.success());
    assert_eq!(read(), baseline);
    compare(&baseline, None);

    let mut changed = baseline.clone();
    changed["rows"] = serde_json::json!([]);
    compare(&changed, Some("unexpected"));
    changed["providers"][0] = "Stellaris changed".into();
    compare(&changed, Some("1121692237: inputs changed"));
    changed["providers"] = baseline["providers"].clone();
    changed["identity"] = baseline["identity"]
        .as_str()
        .unwrap()
        .replace("10000000000000000001", "123")
        .into();
    compare(&changed, Some("1121692237: inputs changed"));

    let mut changed = baseline.clone();
    changed["rows"]
        .as_array_mut()
        .unwrap()
        .push(baseline["rows"][0].clone());
    compare(&changed, Some("missing "));
    baseline["rows"][0].as_object_mut().unwrap().remove("class");
    compare(&baseline, Some("unclassified"));
    for (class, problem) in [
        ("tool-defect", "missing Linear issue"),
        ("rule-defect", "missing config pull request"),
        ("other-mod", "missing Workshop page or Linear issue"),
    ] {
        baseline["rows"][0]["class"] = class.into();
        compare(&baseline, Some(problem));
    }
    baseline["rows"][0]["class"] = "unresolved".into();
    compare(&baseline, Some("missing Linear issue"));
    baseline["rows"][0]["link"] = "https://github.com/example/rules/pull/1".into();
    compare(&baseline, Some("missing Linear issue"));
    baseline["rows"][0]["link"] = "https://linear.app/example/issue/".into();
    compare(&baseline, Some("missing Linear issue"));
    baseline["rows"][0]["link"] = "https://linear.app/example/issue/PDX-1".into();
    let report = compare(&baseline, None);
    assert!(report.contains("Rows 1121692237 | input-defect 0 | rule-defect 0 | tool-defect 0 | other-mod 0 | unresolved 1 | unclassified 0"));
    baseline["rows"][0]["class"] = "other-mod".into();
    compare(&baseline, None);
    let workshop = "https://steamcommunity.com/sharedfiles/filedetails/?id=";
    for (id, problem) in [
        ("", Some("missing Workshop page or Linear issue")),
        ("12x", Some("missing Workshop page or Linear issue")),
        ("1419304439", None),
    ] {
        baseline["rows"][0]["link"] = format!("{workshop}{id}").into();
        compare(&baseline, problem);
    }
    let report = compare(&baseline, None);
    assert!(report.contains("other-mod 1 | unresolved 0"));
    assert!(cmd.output().unwrap().status.success());
    assert_eq!(read(), baseline);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn baseline_only_rejects_other_modes_and_seeds() {
    for args in [
        &["--baseline-only", "--mutations-only"][..],
        &["--mutations-only", "--baseline-only"],
        &["--baseline-only", "--write-baseline"],
        &["--write-baseline", "--baseline-only"],
        &["--baseline-only", "--baseline-only"],
        &["--baseline-only", "--seed", "81"],
        &["--seed", "81", "--baseline-only"],
    ] {
        let output = command("missing-game").args(args).output().unwrap();
        assert!(!output.status.success(), "{args:?}");
        assert!(
            String::from_utf8(output.stderr)
                .unwrap()
                .starts_with("Usage:")
        );
    }
}

#[test]
fn missing_inputs_give_one_error_with_the_search_path() {
    for (layout, name, path) in [
        (
            "missing-game",
            "Stellaris",
            "missing-game/steamapps/common/Stellaris/launcher-settings.json",
        ),
        (
            "missing-mod",
            "Gigastructural Engineering",
            "missing-mod/steamapps/workshop/content/281990/1121692237",
        ),
    ] {
        let output = command(layout).output().unwrap();
        assert!(!output.status.success());

        let error = String::from_utf8(output.stderr).unwrap().replace('\\', "/");
        assert_eq!(error.lines().count(), 1);
        assert!(error.contains(name) && error.contains(path), "{error}");
    }
}

#[test]
fn mutations_only_skips_baselines_and_reports_each_checked_input() {
    let output = command("complete")
        .args(["--mutations-only", "--seed", "42"])
        .env("PDX_BASELINE_DIR", "does-not-exist")
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert_eq!(stdout.matches("Mutations ").count(), 5);
    // Reports stay together even when a later input finishes first.
    let mut inputs = [
        "vanilla",
        "1121692237",
        "2178603631",
        "1504307690",
        "3039370479",
    ]
    .into_iter()
    .peekable();
    for line in stdout.lines() {
        if let Some(row) = line.strip_prefix("Mutation ") {
            assert_eq!(
                row.split_whitespace().next(),
                inputs.peek().copied(),
                "{line}"
            );
        } else if let Some(summary) = line.strip_prefix("Mutations ") {
            assert_eq!(summary.split_whitespace().next(), inputs.next(), "{line}");
        }
    }
    assert!(inputs.next().is_none());
    assert!(
        stdout
            .lines()
            .any(|line| line.starts_with("Mutation 2178603631 ")
                && line.ends_with("reference technology | pass"))
    );
    assert!(stdout.contains("complex-enum policy_flag | pass"));
    assert!(stdout.contains("sprite-name sprite | pass"));
    assert!(stdout.contains("sound-effect-name sound_effect | pass"));
    assert!(stdout.contains("entity-name model_entity | pass"));
    assert!(stdout.contains("file-name file | pass"));
    assert!(stdout.contains("localization localization_key | pass"));
    assert_eq!(
        stdout.matches(" scripted-name technology | pass").count(),
        2
    );
    assert_eq!(
        stdout
            .matches("scripted-variable scripted_variable | pass")
            .count(),
        1
    );
    assert_eq!(stdout.matches(" scope trigger is_ai -> ").count(), 5);
    assert_eq!(stdout.matches(" scope effect hidden_effect -> ").count(), 5);
    assert_eq!(stdout.matches(" scope-value value root -> ").count(), 5);
    assert_eq!(
        stdout
            .matches(
                " scripted-scope scripted_trigger probe_country_check -> probe_ship_check | pass"
            )
            .count(),
        5
    );
    assert_eq!(
        stdout
            .matches(
                " scripted-scope scripted_effect probe_country_action -> probe_ship_action | pass"
            )
            .count(),
        5
    );
    assert_eq!(stdout.matches("Scripted scope mutations ").count(), 5);
    assert_eq!(stdout.matches(" | known THIS ").count(), 20);
    assert_eq!(stdout.matches(" | known result ").count(), 5);
    assert_eq!(stdout.matches("Scope mutations ").count(), 5);
    assert_eq!(stdout.matches(" | seed 42 | ").count(), 5);
    assert!(!stdout.contains("Rows "));
}
