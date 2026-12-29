use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    time::SystemTime,
};

type Snapshot = BTreeMap<PathBuf, (Option<Vec<u8>>, SystemTime)>;

pub fn snapshot(dir: &Path) -> Snapshot {
    let mut result = Snapshot::new();
    if !dir.try_exists().unwrap() {
        return result;
    }
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        let bytes = if path.is_dir() {
            result.extend(snapshot(&path));
            None
        } else {
            Some(fs::read(&path).unwrap())
        };
        result.insert(
            path.clone(),
            (bytes, path.metadata().unwrap().modified().unwrap()),
        );
    }
    result
}
