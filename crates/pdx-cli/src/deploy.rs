use pdx_project::{Installation, resolve_destination};
use std::{
    fs, io,
    path::{Path, PathBuf},
};

#[derive(clap::Args, Default)]
pub struct DeployOptions {
    /// Folder name and launcher descriptor stem. Defaults to the project directory name.
    #[arg(long)]
    name: Option<String>,
    /// Stellaris mod directory. Relative paths start at the current directory.
    #[arg(long)]
    mod_dir: Option<PathBuf>,
}

impl DeployOptions {
    pub fn destination(&self, root: &Path) -> io::Result<PathBuf> {
        if !root.join("descriptor.mod").is_file() {
            return Err(io::Error::other("Deployment requires descriptor.mod"));
        }
        self.configured_path(root)
    }

    pub fn configured_path(&self, root: &Path) -> io::Result<PathBuf> {
        let manifest = match fs::read_to_string(root.join("pdx.toml")) {
            Ok(text) => text,
            Err(e) if e.kind() == io::ErrorKind::NotFound => String::new(),
            Err(e) => return Err(e),
        };
        let doc = toml_edit::Document::parse(manifest.as_str()).map_err(io::Error::other)?;
        let table = doc
            .get("deploy")
            .map(|item| {
                item.as_table_like()
                    .ok_or_else(|| io::Error::other("Expected [deploy] table"))
            })
            .transpose()?;
        let setting = |key: &str| {
            table
                .and_then(|t| t.get(key))
                .map(|item| {
                    item.as_str()
                        .filter(|s| !s.trim().is_empty())
                        .ok_or_else(|| {
                            io::Error::other(format!("Expected a nonempty string for deploy.{key}"))
                        })
                })
                .transpose()
        };
        let name = match self.name.as_deref() {
            Some(name) => name,
            None => setting("name")?
                .or_else(|| root.file_name()?.to_str())
                .unwrap_or_default(),
        };
        if name.trim().is_empty()
            || name.ends_with(['.', ' '])
            || name.contains(['/', '\\', ':', '"', '\n', '\r', '\0'])
            || name.eq_ignore_ascii_case(".pdx-write")
        {
            return Err(io::Error::other(
                "Expected one directory name for deploy.name",
            ));
        }
        let dir = if let Some(dir) = &self.mod_dir {
            dir.clone()
        } else if let Some(dir) = setting("mod_dir")? {
            root.join(dir)
        } else {
            Installation::mod_dir().map_err(|e| {
                io::Error::other(format!("{e}. Set [deploy] mod_dir or use --mod-dir."))
            })?
        };
        resolve_destination(&dir.join(name))
    }
}
