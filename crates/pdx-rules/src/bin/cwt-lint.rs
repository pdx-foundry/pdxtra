use std::{env, fs, io, path::Path, process::ExitCode};

fn collect(dir: &Path, files: &mut Vec<(&'static str, String)>, recursive: bool) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let kind = entry.file_type()?;
        if recursive && kind.is_dir() {
            collect(&path, files, true)?;
        } else if kind.is_file() && path.extension().is_some_and(|ext| ext == "cwt") {
            let name = path
                .to_str()
                .ok_or_else(|| io::Error::other("non-UTF-8 file name"))?;
            let source = fs::read_to_string(&path)
                .map_err(|err| io::Error::new(err.kind(), format!("{name}: {err}")))?;
            // Rules retain static file names. The command exits after one check.
            files.push((name.to_owned().leak(), source));
        }
    }
    Ok(())
}

fn escape(value: &str) -> String {
    value
        .replace('%', "%25")
        .replace('\r', "%0D")
        .replace('\n', "%0A")
}

fn read_dir(dir: &Path, recursive: bool) -> io::Result<Vec<(&'static str, String)>> {
    let mut files = Vec::new();
    collect(dir, &mut files, recursive)?;
    if files.is_empty() {
        return Err(io::Error::other(format!(
            "no .cwt files in {}",
            dir.display()
        )));
    }
    files.sort_unstable_by_key(|&(name, _)| name);
    Ok(files)
}

fn run() -> io::Result<ExitCode> {
    let args = env::args_os().skip(1).collect::<Vec<_>>();
    let (dir, core) = match args.as_slice() {
        [dir] => (dir, Vec::new()),
        [dir, flag, path] if flag == "--core" => (dir, read_dir(Path::new(path), false)?),
        _ => {
            return Err(io::Error::other(
                "usage: cwt-lint <config-directory> [--core <core-directory>]",
            ));
        }
    };
    let files = read_dir(Path::new(dir), true)?;
    let github = env::var("GITHUB_ACTIONS").as_deref() == Ok("true");
    let mut errors = 0;
    let mut warnings = 0;
    for (file, d) in pdx_rules::lint(&files, &core) {
        let level = if matches!(
            d.kind.as_str(),
            "unresolved-reference" | "duplicate-declaration"
        ) {
            warnings += 1;
            "warning"
        } else {
            errors += 1;
            "error"
        };
        let line = d.span.line;
        let reason = format!("{}: {}", d.kind, d.message);
        if github {
            let message = escape(&format!("{file}:{line}: {reason}"));
            let file = escape(&file).replace(':', "%3A").replace(',', "%2C");
            println!("::{level} file={file},line={line}::{message}");
        } else {
            println!("{file}:{line}: {level}: {reason}");
        }
    }
    println!(
        "Checked {} files, {errors} errors, {warnings} warnings",
        files.len()
    );
    Ok(if errors == 0 {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

fn main() -> ExitCode {
    run().unwrap_or_else(|err| {
        eprintln!("cwt-lint: {err}");
        ExitCode::from(2)
    })
}
