use pdx_emit::RenderedMod;
use std::{
    fs,
    io::{self, Write},
    path::Path,
};

pub fn write(destination: &Path, rendered: RenderedMod) -> io::Result<()> {
    fs::create_dir_all(destination)?;
    if destination.is_symlink() || fs::read_dir(destination)?.next().transpose()?.is_some() {
        return Err(io::Error::other(
            "expected an empty directory without a symbolic link",
        ));
    }
    for (relative, bytes) in rendered.files {
        let path = destination.join(relative);
        fs::create_dir_all(path.parent().unwrap())?;
        fs::File::create_new(path)?.write_all(&bytes)?;
    }
    Ok(())
}
