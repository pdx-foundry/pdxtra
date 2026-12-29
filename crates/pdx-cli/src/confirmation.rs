use std::{
    io::{self, IsTerminal, Write},
    path::{Path, PathBuf},
};

pub type Confirm<'a> = dyn FnMut(&Path, &[PathBuf]) -> io::Result<bool> + 'a;

pub fn interactive() -> bool {
    io::stdin().is_terminal() && io::stderr().is_terminal()
}

pub fn discard_edits(destination: &Path, paths: &[PathBuf]) -> io::Result<bool> {
    let mut terminal = io::stderr().lock();
    let count = paths.len();
    let noun = if count == 1 { "file" } else { "files" };
    writeln!(
        terminal,
        "This build will discard edits to {count} {noun} in {}:\n",
        destination.display()
    )?;
    for path in paths {
        writeln!(terminal, "  {}", path.display())?;
    }
    confirm(&mut terminal, "Discard these edits?")
}

pub fn question(terminal: &mut impl Write, prompt: &str) -> io::Result<Option<String>> {
    write!(terminal, "\n{prompt} ")?;
    terminal.flush()?;
    let mut answer = String::new();
    let read = io::stdin().read_line(&mut answer)?;
    Ok((read != 0).then_some(answer))
}

pub fn confirm(terminal: &mut impl Write, prompt: &str) -> io::Result<bool> {
    let answer = question(terminal, &format!("{prompt} [y/N]"))?.unwrap_or_default();
    Ok(matches!(
        answer.trim().to_ascii_lowercase().as_str(),
        "y" | "yes"
    ))
}
