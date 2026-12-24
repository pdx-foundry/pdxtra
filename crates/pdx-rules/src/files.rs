use std::{fs, io, path::Path};
fn collect(dir: &Path, files: &mut Vec<(String, String)>, recursive: bool) -> io::Result<()> {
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
            files.push((name.to_owned(), source));
        }
    }
    Ok(())
}

/// Read CWT sources in path order. An empty file set is an error.
pub fn read_dir(dir: &Path, recursive: bool) -> io::Result<Vec<(String, String)>> {
    let mut files = Vec::new();
    collect(dir, &mut files, recursive)?;
    if files.is_empty() {
        return Err(io::Error::other(format!(
            "no .cwt files in {}",
            dir.display()
        )));
    }
    files.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    Ok(files)
}
