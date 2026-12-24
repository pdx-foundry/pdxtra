use std::{env, fs, io, path::Path};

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
    println!("cargo:rerun-if-changed=vendor");
    let revision = fs::read_to_string("vendor/REVISION")?;
    println!("cargo:rustc-env=RULE_REVISION={}", revision.trim());

    let mut files = Vec::new();
    collect(Path::new("vendor/config"), &mut files)?;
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
