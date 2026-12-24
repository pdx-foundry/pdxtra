use std::{env, fs, io, path::Path, process::Command};

fn collect(dir: &Path, files: &mut Vec<String>) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_dir() {
            collect(&path, files)?;
        } else if path.extension().is_some_and(|ext| ext == "cwt") {
            files.push(path.to_str().unwrap().replace('\\', "/"));
        }
    }
    Ok(())
}

fn main() -> io::Result<()> {
    if env::var_os("CARGO_FEATURE_BUNDLED").is_none() {
        return Ok(());
    }
    let rules = Path::new("cwtools-stellaris-config");
    if !rules.join(".git").exists() {
        return Err(io::Error::other(
            "Missing Stellaris rules. Run git submodule update --init from the workspace root.",
        ));
    }
    let output = Command::new("git")
        .current_dir(rules)
        .args(["rev-parse", "--absolute-git-dir", "HEAD"])
        .output()?;
    if !output.status.success() {
        return Err(io::Error::other(
            String::from_utf8_lossy(&output.stderr).into_owned(),
        ));
    }
    let metadata = String::from_utf8(output.stdout).map_err(io::Error::other)?;
    let mut lines = metadata.lines();
    let git_dir = lines.next().unwrap();
    let revision = lines.next().unwrap();
    println!("cargo:rerun-if-changed={git_dir}/HEAD");
    println!("cargo:rustc-env=RULE_REVISION={revision}");

    let config = rules.join("config");
    println!("cargo:rerun-if-changed={}", config.display());
    let mut files = Vec::new();
    collect(&config, &mut files)?;
    files.sort();
    let mut source = String::from("&[\n");
    for file in files {
        source.push_str(&format!(
            "({file:?}, include_str!(concat!(env!(\"CARGO_MANIFEST_DIR\"), \"/\", {file:?}))),\n"
        ));
    }
    source.push(']');
    fs::write(
        Path::new(&env::var_os("OUT_DIR").unwrap()).join("files.rs"),
        source,
    )
}
