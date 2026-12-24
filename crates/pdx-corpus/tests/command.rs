use std::process::{Command, Output};

fn run(layout: &str) -> Output {
    Command::new(env!("CARGO_BIN_EXE_pdx-corpus"))
        .env(
            "STELLARIS_PATH",
            format!("tests/{layout}/steamapps/common/Stellaris"),
        )
        .output()
        .unwrap()
}

#[test]
fn reports_only_installed_identities() {
    let output = run("complete");
    assert!(output.status.success(), "{output:?}");
    assert!(output.stderr.is_empty());
    assert_eq!(String::from_utf8(output.stdout).unwrap(), "\
Stellaris Test v1.2.3 (abcd)
Gigastructural Engineering | Workshop 1121692237 | manifest 10000000000000000001 | version 1.*
Acquisition of Technology | Workshop 2178603631 | manifest 10000000000000000002 | version 2.*
Ancient Cache of Technologies: Override | Workshop 1504307690 | manifest 10000000000000000003 | version 3.*
Precursor Selection | Workshop 3039370479 | manifest 10000000000000000004 | version 4.*
Ancient Cache of Technologies (read-only dependency) | Workshop 1419304439 | manifest 10000000000000000005 | version 5.*
");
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
        let output = run(layout);
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
        let error = String::from_utf8(output.stderr).unwrap().replace('\\', "/");
        assert_eq!(error.lines().count(), 1);
        assert!(error.contains(name) && error.contains(path), "{error}");
    }
}
