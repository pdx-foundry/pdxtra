use serde_json::Value;
use std::{
    fs,
    io::{BufRead, BufReader},
    path::Path,
    process::{Child, Command, Stdio},
    sync::mpsc::{self, Receiver},
    thread,
    time::Duration,
};

const SOURCE: &str = "tech_echo: technology = { area = physics tier = 1 category = { computing } cost = 2000 weight = 10 }";
const GENERATED: &str = "common/technology/mod.txt";

fn project() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("src")).unwrap();
    fs::write(dir.path().join("src/mod.pdx"), SOURCE).unwrap();
    fs::write(dir.path().join("descriptor.mod"), "name=\"Test\"").unwrap();
    dir
}

fn command(root: &Path, args: &[&str]) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_pdx"));
    cmd.current_dir(root)
        .args(args)
        .args(["--reduced", "--json"]);
    cmd
}

struct Watch {
    child: Child,
    lines: Receiver<String>,
}

impl Drop for Watch {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Watch {
    fn start(root: &Path, args: &[&str]) -> Self {
        let mut child = command(root, args)
            .arg("--watch")
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let stdout = child.stdout.take().unwrap();
        let (tx, lines) = mpsc::channel();
        thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                if tx.send(line.unwrap()).is_err() {
                    break;
                }
            }
        });
        Self { child, lines }
    }

    fn attempt(&self, code: u8) {
        let line = self.lines.recv_timeout(Duration::from_secs(30)).unwrap();
        let report: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(report["exit_code"], code, "{line}");
    }

    fn quiet(&self) {
        assert!(matches!(
            self.lines.recv_timeout(Duration::from_millis(700)),
            Err(mpsc::RecvTimeoutError::Timeout)
        ));
    }
}

fn compare(a: &Path, b: &Path) {
    let names = |dir: &Path| {
        let mut names: Vec<_> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        names.sort();
        names
    };
    assert_eq!(names(a), names(b));
    for name in names(a) {
        let (a, b) = (a.join(&name), b.join(&name));
        if a.is_dir() {
            compare(&a, &b);
        } else {
            assert_eq!(fs::read(a).unwrap(), fs::read(b).unwrap());
        }
    }
}

#[test]
fn saves_recover_and_match_a_fresh_build() {
    let dir = project();
    let root = dir.path();
    let source = root.join("src/mod.pdx");
    let out = root.join("out");
    let generated = out.join(GENERATED);
    let watch = Watch::start(root, &["build"]);
    watch.attempt(0);
    let good = fs::read(&generated).unwrap();
    fs::write(&source, "bad = {").unwrap();
    watch.attempt(1);
    assert_eq!(fs::read(&generated).unwrap(), good);
    fs::write(&source, SOURCE.replace("2000", "3000")).unwrap();
    watch.attempt(0);
    assert!(fs::read_to_string(&generated).unwrap().contains("3000"));
    for i in 0..10 {
        fs::write(root.join(format!("asset{i}.dds")), [i]).unwrap();
    }
    watch.attempt(0);
    watch.quiet();
    fs::remove_file(root.join("asset4.dds")).unwrap();
    watch.attempt(0);
    let fresh = tempfile::tempdir().unwrap();
    assert!(
        command(root, &["build"])
            .arg("--out")
            .arg(fresh.path())
            .output()
            .unwrap()
            .status
            .success()
    );
    compare(&out, fresh.path());
    fs::write(root.join("pdx.toml"), "[project").unwrap();
    watch.attempt(2);
    watch.quiet();
    fs::write(
        root.join("pdx.toml"),
        "[project]\nout_dir='release'\nexclude=['notes']",
    )
    .unwrap();
    watch.attempt(0);
    assert!(root.join("release").join(GENERATED).exists());
    for path in [
        "notes",
        "out/extra",
        ".pdx/extra",
        ".hidden/extra",
        "release/extra",
    ] {
        fs::create_dir_all(root.join(path).parent().unwrap()).unwrap();
        fs::write(root.join(path), "ignored").unwrap();
    }
    watch.quiet();
}

#[test]
fn deploy_ignores_its_own_writes_and_refuses_edits() {
    let dir = project();
    let root = dir.path();
    let watch = Watch::start(root, &["deploy", "--mod-dir", "mods", "--name", "test"]);
    watch.attempt(0);
    let target = root.join("mods/test").join(GENERATED);
    fs::write(root.join("src/mod.pdx"), SOURCE.replace("2000", "4000")).unwrap();
    watch.attempt(0);
    assert!(fs::read_to_string(&target).unwrap().contains("4000"));
    fs::write(&target, "mine").unwrap();
    watch.quiet();
    fs::write(root.join("src/mod.pdx"), SOURCE).unwrap();
    watch.attempt(4);
    assert_eq!(fs::read_to_string(&target).unwrap(), "mine");
    fs::remove_file(&target).unwrap();
    fs::write(root.join("descriptor.mod"), "name=\"Updated\"").unwrap();
    watch.attempt(0);
    assert!(fs::read_to_string(&target).unwrap().contains("2000"));
}

#[test]
fn external_path_dependency_triggers_an_attempt() {
    let dir = project();
    let dep = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("pdx.toml"),
        format!("[dependencies]\nother={{path='{}'}}", dep.path().display()),
    )
    .unwrap();
    let watch = Watch::start(dir.path(), &["build"]);
    watch.attempt(0);
    fs::write(dep.path().join("descriptor.mod"), "name=\"Other\"").unwrap();
    watch.attempt(0);
}

#[test]
fn watch_never_prompts() {
    for action in ["build", "deploy"] {
        let output = Command::new(env!("CARGO_BIN_EXE_pdx"))
            .args([action, "--watch", "--discard-edits", "--json"])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2));
        assert!(
            String::from_utf8(output.stdout)
                .unwrap()
                .contains("invalid-arguments")
        );
    }
}

#[cfg(unix)]
#[test]
fn interrupt_finishes_the_active_write() {
    let dir = project();
    let root = dir.path().canonicalize().unwrap();
    for i in 0..256 {
        fs::write(root.join(format!("file{i}.dds")), [i as u8]).unwrap();
    }
    let mut watch = Watch::start(&root, &["build"]);
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    let out = root.join("out");
    while !out.exists() {
        assert!(std::time::Instant::now() < deadline);
        thread::yield_now();
    }
    assert!(
        Command::new("kill")
            .arg("-INT")
            .arg(watch.child.id().to_string())
            .status()
            .unwrap()
            .success()
    );
    watch.attempt(0);
    while watch.child.try_wait().unwrap().is_none() {
        assert!(std::time::Instant::now() < deadline);
        thread::yield_now();
    }
    assert!(watch.child.wait().unwrap().success());
    let record: pdx_project::BuildRecord =
        serde_json::from_slice(&fs::read(pdx_project::record_path(&root, &out)).unwrap()).unwrap();
    assert_eq!(record.files.len(), 258);
    for (name, hash) in record.files {
        assert_eq!(
            blake3::hash(&fs::read(out.join(name)).unwrap()).to_string(),
            hash
        );
    }
}

#[test]
fn a_save_during_output_queues_one_more_attempt() {
    let dir = project();
    let root = dir.path();
    for i in 0..128 {
        fs::write(root.join(format!("asset{i}.dds")), [i]).unwrap();
    }
    let watch = Watch::start(root, &["build"]);
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    while !root.join("out").exists() {
        assert!(std::time::Instant::now() < deadline);
        thread::yield_now();
    }
    fs::write(root.join("src/mod.pdx"), SOURCE.replace("2000", "9000")).unwrap();
    watch.attempt(0);
    watch.attempt(0);
    assert!(
        fs::read_to_string(root.join("out").join(GENERATED))
            .unwrap()
            .contains("9000")
    );
    watch.quiet();
}

#[test]
fn fixing_a_startup_error_and_preserving_timestamps_still_trigger_builds() {
    let dir = project();
    let root = dir.path();
    let source = root.join("src/mod.pdx");
    fs::write(root.join("out"), "blocked").unwrap();
    let watch = Watch::start(root, &["build"]);
    watch.attempt(2);
    fs::remove_file(root.join("out")).unwrap();
    fs::write(&source, SOURCE.replace("2000", "3000")).unwrap();
    watch.attempt(0);
    let replacement = root.join("src/temp");
    fs::write(&replacement, SOURCE).unwrap();
    fs::File::options()
        .write(true)
        .open(&replacement)
        .unwrap()
        .set_modified(source.metadata().unwrap().modified().unwrap())
        .unwrap();
    fs::rename(replacement, source).unwrap();
    watch.attempt(0);
    assert!(
        fs::read_to_string(root.join("out").join(GENERATED))
            .unwrap()
            .contains("2000")
    );
}

#[cfg(unix)]
#[test]
fn plain_links_and_other_builds_stay_out_of_the_inventory() {
    let dir = project();
    let root = dir.path();
    let plain = root.join("plain.txt");
    fs::write(&plain, "original").unwrap();
    let watch = Watch::start(root, &["build"]);
    watch.attempt(0);
    let other = command(root, &["build", "--out", "dist"]).output().unwrap();
    assert!(other.status.success(), "{other:?}");
    watch.quiet();
    fs::remove_file(&plain).unwrap();
    std::os::unix::fs::symlink(root.join("src/mod.pdx"), plain).unwrap();
    watch.attempt(0);
    assert!(!root.join("out/plain.txt").exists());
    assert!(!root.join("out/dist").exists());
}

#[test]
fn replacing_a_dependency_keeps_later_saves_visible() {
    let dir = project();
    let parent = tempfile::tempdir().unwrap();
    let dep = parent.path().join("dependency");
    fs::create_dir(&dep).unwrap();
    fs::write(
        dir.path().join("pdx.toml"),
        format!("[dependencies]\nother={{path='{}'}}", dep.display()),
    )
    .unwrap();
    let watch = Watch::start(dir.path(), &["build"]);
    watch.attempt(0);
    fs::rename(&dep, parent.path().join("old")).unwrap();
    fs::create_dir(&dep).unwrap();
    watch.attempt(0);
    fs::write(dep.join("descriptor.mod"), "name=\"Replacement\"").unwrap();
    watch.attempt(0);
}

#[cfg(target_os = "linux")]
#[test]
fn inotify_only_allocates_watches_for_input_directories() {
    let dir = project();
    let root = dir.path();
    fs::write(
        root.join("pdx.toml"),
        "[project]\nout_dir='release'\nexclude=['notes']",
    )
    .unwrap();
    for path in [".git/objects", "notes/drafts", "src/empty"] {
        fs::create_dir_all(root.join(path)).unwrap();
    }
    assert!(command(root, &["build"]).output().unwrap().status.success());
    let watch = Watch::start(root, &["build"]);
    watch.attempt(0);
    let count = || {
        fs::read_dir(format!("/proc/{}/fdinfo", watch.child.id()))
            .unwrap()
            .filter_map(|entry| fs::read_to_string(entry.ok()?.path()).ok())
            .map(|info| {
                info.lines()
                    .filter(|line| line.starts_with("inotify wd:"))
                    .count()
            })
            .sum::<usize>()
    };
    assert_eq!(count(), 3); // root, src, src/empty
    fs::create_dir_all(root.join("assets/new")).unwrap();
    fs::write(root.join("assets/new/image.dds"), "first").unwrap();
    watch.attempt(0);
    assert_eq!(count(), 5);
    fs::write(root.join("assets/new/image.dds"), "second").unwrap();
    watch.attempt(0);
    fs::write(
        root.join("pdx.toml"),
        "[project]\nout_dir='release'\nexclude=['assets','notes']",
    )
    .unwrap();
    watch.attempt(0);
    assert_eq!(count(), 3);
}
