use std::{fs, path::Path};

#[test]
fn analysis_does_not_use_std_fs() {
    fn check(dir: &Path) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                check(&path);
            } else if path.extension().is_some_and(|ext| ext == "rs") {
                let source = fs::read_to_string(&path).unwrap();
                let compact: String = source.split_whitespace().collect();
                assert!(
                    !compact.contains("std::fs")
                        && !compact.contains("std::{fs")
                        && !compact.contains(",fs::")
                        && !compact.contains(",fs,")
                        && !compact.contains(",fs}"),
                    "filesystem access belongs in pdx-project: {}",
                    path.display()
                );
            }
        }
    }
    check(Path::new("src"));
}
