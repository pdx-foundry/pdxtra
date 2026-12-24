use pdx_rules::read_dir;
use std::{env, io, path::Path, process::ExitCode};

fn escape(value: &str) -> String {
    value
        .replace('%', "%25")
        .replace('\r', "%0D")
        .replace('\n', "%0A")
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
