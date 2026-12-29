use super::*;
use std::process::Command;

pub(super) fn render(name: &str) -> RenderedMod {
    RenderedMod {
        files: BTreeMap::from([
            (
                format!("events/{name}.txt").into(),
                name.as_bytes().to_vec(),
            ),
            ("descriptor.mod".into(), name.as_bytes().to_vec()),
            ("kept.txt".into(), b"keep".to_vec()),
        ]),
        copies: vec![],
    }
}

fn setup(root: &Path) -> Destination {
    let dest = Destination::open(root, &root.join("out")).unwrap();
    dest.write(root, render("resonance"), false, None).unwrap();
    fs::write(dest.path.join("author.txt"), "author").unwrap();
    dest
}

fn kept(out: &Path) -> [(Vec<u8>, SystemTime); 2] {
    ["author.txt", "kept.txt"].map(|name| {
        let file = out.join(name);
        (
            fs::read(&file).unwrap(),
            file.metadata().unwrap().modified().unwrap(),
        )
    })
}

fn verify(out: &Path, record: &Path, name: &str, other: &str) {
    let saved: Record = serde_json::from_reader(File::open(record).unwrap()).unwrap();
    assert!(!out.join(format!("events/{other}.txt")).exists());
    assert_eq!(saved.files.len(), 3);
    for (path, bytes) in render(name).files {
        assert_eq!(fs::read(out.join(&path)).unwrap(), bytes);
        assert_eq!(saved.files[&path], blake3::hash(&bytes).to_string());
    }
}

#[test]
fn every_failed_step_restores_the_previous_build() {
    for n in 1.. {
        let project = tempfile::tempdir().unwrap();
        let root = project.path();
        let dest = setup(root);
        let record = fs::read(&dest.record).unwrap();
        let untouched = kept(&dest.path);
        let mut index = 0;
        let result = dest.run(root, render("echo"), false, None, &mut |phase| {
            index += 1;
            if index == n {
                return Err(io::Error::other(phase));
            }
            Ok(())
        });
        assert_eq!(kept(&dest.path), untouched);
        if index < n {
            assert!(result.unwrap().unwrap().refused.is_empty());
            verify(&dest.path, &dest.record, "echo", "resonance");
            break;
        }
        assert!(result.is_err());
        assert_eq!(fs::read(&dest.record).unwrap(), record);
        verify(&dest.path, &dest.record, "resonance", "echo");
        assert!(!dest.work.join("intent").exists());
    }
}

#[test]
fn edit_between_plans_survives() {
    for checkpoint in ["recheck output", "prepare record"] {
        let project = tempfile::tempdir().unwrap();
        let root = project.path();
        let dest = setup(root);
        let path = dest.path.join("descriptor.mod");
        let result = dest.run(root, render("echo"), false, None, &mut |phase| {
            if phase == checkpoint {
                fs::write(&path, "echo")?;
            }
            Ok(())
        });
        assert!(result.is_err());
        assert_eq!(fs::read(path).unwrap(), b"echo");
        assert!(dest.path.join("events/resonance.txt").exists());
    }
}

// Exit without unwinding so no destructor can clean up a simulated crash.
#[test]
fn writer_process() {
    let Ok(action) = std::env::var("PDX_TEST_WRITER") else {
        return;
    };
    let root = std::env::current_dir().unwrap();
    if action == "build" {
        let cli = <crate::Cli as clap::Parser>::parse_from(["pdx", "build", "--reduced", "--json"]);
        let mut report = crate::Report::new(true);
        let status = crate::run(
            &cli.command,
            &root,
            &mut report,
            &mut crate::Engine::default(),
        );
        let _ = report.finish(status);
        std::process::exit(status.into());
    }
    let mut remaining = action.parse::<usize>().unwrap_or(usize::MAX);
    let dest = Destination::open(&root, &root.join("out")).unwrap();
    dest.run(&root, render("echo"), false, None, &mut |phase| {
        remaining -= 1;
        if remaining == 0 || phase == action {
            std::process::exit(42);
        }
        Ok(())
    })
    .unwrap();
}

fn child(root: &Path, action: &str) -> std::process::Output {
    Command::new(std::env::current_exe().unwrap())
        .current_dir(root)
        .args([
            "--exact",
            "output::transaction::tests::writer_process",
            "--nocapture",
        ])
        .env("PDX_TEST_WRITER", action)
        .env("STELLARIS_PATH", "no-game")
        .env("PDX_RULES_DIR", "store")
        .output()
        .unwrap()
}

#[test]
fn interrupted_writes_release_lock_and_recover_before_build() {
    for n in 1.. {
        let project = tempfile::tempdir().unwrap();
        let root = project.path().canonicalize().unwrap();
        let dest = setup(&root);
        let out = dest.path.clone();
        let record = dest.record.clone();
        let journal = dest.work.join("intent");
        let untouched = kept(&out);
        drop(dest);
        fs::write(root.join("pdx.toml"), "").unwrap();
        fs::create_dir(root.join("events")).unwrap();
        for (path, bytes) in render("echo").files {
            fs::write(root.join(path), bytes).unwrap();
        }
        let stopped = child(&root, &n.to_string());
        if stopped.status.success() {
            verify(&out, &record, "echo", "resonance");
            break;
        }
        assert_eq!(stopped.status.code(), Some(42), "{stopped:?}");
        let pending = journal.exists();
        if pending {
            let other = tempfile::tempdir().unwrap();
            assert!(Destination::open(other.path(), &out).is_err());
        }
        let build = child(&root, "build");
        assert!(build.status.success(), "{build:?}");
        assert_eq!(
            String::from_utf8_lossy(&build.stdout).contains("output-recovered"),
            pending,
            "{build:?}"
        );
        verify(&out, &record, "echo", "resonance");
        assert_eq!(kept(&out), untouched);
    }
}

#[test]
fn lock_only_excludes_the_same_destination() {
    let project = tempfile::tempdir().unwrap();
    let root = project.path();
    fs::write(root.join("pdx.toml"), "").unwrap();
    let dest = setup(root);
    let blocked = child(root, "build");
    assert_eq!(blocked.status.code(), Some(4), "{blocked:?}");
    assert!(String::from_utf8_lossy(&blocked.stdout).contains(".lock"));
    let other = Destination::open(root, &root.join("dist")).unwrap();
    std::thread::scope(|scope| {
        scope.spawn(|| other.write(root, render("echo"), false, None).unwrap());
        dest.write(root, render("echo"), false, None).unwrap();
    });
    for output in [dest, other] {
        verify(&output.path, &output.record, "echo", "resonance");
    }
}

#[test]
fn recovery_resumes_after_conflicting_edit_is_moved_aside() {
    let project = tempfile::tempdir().unwrap();
    let root = project.path().canonicalize().unwrap();
    let dest = setup(&root);
    let out = dest.path.clone();
    let record = fs::read(&dest.record).unwrap();
    drop(dest);
    assert_eq!(child(&root, "commit output").status.code(), Some(42));
    let edit = out.join("events/echo.txt");
    fs::write(&edit, "author").unwrap();
    assert!(Destination::open(&root, &out).is_err());
    assert_eq!(fs::read(&edit).unwrap(), b"author");
    // The first recovery already put descriptor.mod back in staging.
    assert!(!out.join("descriptor.mod").exists());
    fs::rename(edit, root.join("saved")).unwrap();
    let dest = Destination::open(&root, &out).unwrap();
    assert!(dest.recovered);
    verify(&out, &dest.record, "resonance", "echo");
    assert_eq!(fs::read(dest.record).unwrap(), record);
}

#[test]
fn first_write_failure_removes_new_directories_and_record() {
    let project = tempfile::tempdir().unwrap();
    let root = project.path();
    let dest = Destination::open(root, &root.join("out")).unwrap();
    let result = dest.run(root, render("echo"), false, None, &mut |phase| {
        if phase == "commit output" {
            return Err(io::Error::other("injected"));
        }
        Ok(())
    });
    assert!(result.is_err());
    assert!(!dest.path.exists());
    assert!(!dest.record.exists());
}

#[test]
fn record_identity_is_independent_of_project_path_spelling() {
    let project = tempfile::tempdir().unwrap();
    let root = project.path().canonicalize().unwrap();
    fs::create_dir(root.join("nested")).unwrap();
    let alias = root.join("nested").join("..");
    let dest = setup(&alias);
    assert_eq!(dest.record, pdx_project::record_path(&root, &dest.path));
}

#[test]
fn mounted_output_keeps_staging_and_backups_on_the_mount() {
    let project = tempfile::tempdir().unwrap();
    let root = project.path();
    let mount = tempfile::tempdir().unwrap();
    let out = mount.path().canonicalize().unwrap();
    let dest = Destination::open_resolved(root, out.clone(), true).unwrap();
    assert_eq!(dest.work, out.join(".pdx-write"));
    assert!(
        dest.write(root, render("resonance"), false, None)
            .unwrap()
            .unwrap()
            .refused
            .is_empty()
    );
    let result = dest.run(root, render("echo"), false, None, &mut |phase| {
        if phase == "commit output" {
            return Err(io::Error::other("injected"));
        }
        Ok(())
    });
    assert!(result.is_err());
    verify(&out, &dest.record, "resonance", "echo");
    assert!(
        dest.write(root, render("echo"), false, None)
            .unwrap()
            .unwrap()
            .refused
            .is_empty()
    );
    verify(&out, &dest.record, "echo", "resonance");
}

#[test]
fn discard_only_listed_edits_after_confirmation() {
    let project = tempfile::tempdir().unwrap();
    let root = project.path();
    let dest = setup(root);
    let record = fs::read(&dest.record).unwrap();
    let old = dest.path.join("events/resonance.txt");
    let descriptor = dest.path.join("descriptor.mod");
    let new = dest.path.join("events/echo.txt");
    let never = &mut |_: &Path, _: &[PathBuf]| panic!("unexpected prompt");
    dest.write(root, render("resonance"), false, Some(never))
        .unwrap();
    fs::write(&old, "first").unwrap();
    fs::write(&descriptor, "second").unwrap();
    fs::write(&new, "author").unwrap();
    let refused = dest
        .write(root, render("echo"), false, Some(never))
        .unwrap()
        .unwrap();
    assert_eq!(refused.refused[0].path, Path::new("events/echo.txt"));
    assert_eq!(fs::read(&new).unwrap(), b"author");
    fs::remove_file(&new).unwrap();

    for answer in [false, true] {
        let result = dest
            .write(
                root,
                render("echo"),
                false,
                Some(&mut |dir, paths| {
                    assert_eq!(dir, dest.path);
                    assert_eq!(
                        paths,
                        [
                            Path::new("descriptor.mod"),
                            Path::new("events/resonance.txt")
                        ]
                    );
                    Ok(answer)
                }),
            )
            .unwrap();
        if answer {
            assert!(result.unwrap().refused.is_empty());
            verify(&dest.path, &dest.record, "echo", "resonance");
        } else {
            assert!(result.is_none());
            assert_eq!(fs::read(&old).unwrap(), b"first");
            assert_eq!(fs::read(&descriptor).unwrap(), b"second");
            assert!(!new.exists());
            assert_eq!(fs::read(&dest.record).unwrap(), record);
        }
    }
}

#[test]
fn confirmation_expires_when_the_file_changes() {
    for during_prompt in [true, false] {
        let project = tempfile::tempdir().unwrap();
        let root = project.path();
        let dest = setup(root);
        let record = fs::read(&dest.record).unwrap();
        let edited = dest.path.join("events/resonance.txt");
        fs::write(&edited, "approved").unwrap();
        let error = dest
            .run(
                root,
                render("echo"),
                false,
                Some(&mut |_, _| {
                    if during_prompt {
                        fs::write(&edited, "new edit")?;
                    }
                    Ok(true)
                }),
                &mut |phase| {
                    if !during_prompt && phase == "save file" && edited.exists() {
                        fs::write(&edited, "new edit")?;
                    }
                    Ok(())
                },
            )
            .err()
            .unwrap();
        assert!(
            error.to_string().contains("Run the command again"),
            "{error}"
        );
        assert_eq!(fs::read(&edited).unwrap(), b"new edit");
        assert_eq!(fs::read(&dest.record).unwrap(), record);
        assert_eq!(
            fs::read(dest.path.join("descriptor.mod")).unwrap(),
            b"resonance"
        );
    }
}

#[test]
fn every_failed_install_restores_the_tree_launcher_and_record() {
    for n in 1.. {
        let project = tempfile::tempdir().unwrap();
        let root = project.path();
        let build = setup(root);
        let dest = Destination::deployment(root, &root.join("mods/echo")).unwrap();
        let first = build.previous_record().unwrap().unwrap();
        dest.install(root, &first, false, None).unwrap();
        let record = fs::read(&dest.record).unwrap();
        let launcher = dest.path.with_added_extension("mod");
        let original = fs::read(&launcher).unwrap();
        build.write(root, render("echo"), false, None).unwrap();
        let new = build.previous_record().unwrap().unwrap();
        let mut index = 0;
        let result = dest.commit(root, Input::Install(&new), false, None, &mut |phase| {
            index += 1;
            if index == n {
                return Err(io::Error::other(phase));
            }
            Ok(())
        });
        verify(&build.path, &build.record, "echo", "resonance");
        if index < n {
            assert!(result.unwrap().unwrap().refused.is_empty());
            assert_eq!(
                dest.previous_record().unwrap().unwrap().build_id,
                new.build_id
            );
            assert_ne!(fs::read(&launcher).unwrap(), original);
            break;
        }
        assert!(result.is_err());
        assert_eq!(fs::read(&dest.record).unwrap(), record);
        assert_eq!(fs::read(&launcher).unwrap(), original);
        assert!(!dest.path.join("events/echo.txt").exists());
        for (path, bytes) in render("resonance").files {
            assert_eq!(fs::read(dest.path.join(path)).unwrap(), bytes);
        }
    }
}

#[test]
fn interrupted_deployment_recovers_the_launcher_and_record() {
    let project = tempfile::tempdir().unwrap();
    let root = project.path();
    let build = setup(root);
    let path = root.join("mods/echo");
    let dest = Destination::deployment(root, &path).unwrap();
    let first = build.previous_record().unwrap().unwrap();
    dest.install(root, &first, false, None).unwrap();
    let launcher = path.with_added_extension("mod");
    let original = fs::read(&launcher).unwrap();
    build.write(root, render("echo"), false, None).unwrap();
    let new = build.previous_record().unwrap().unwrap();
    let stop = std::panic::catch_unwind(|| {
        dest.commit(root, Input::Install(&new), false, None, &mut |phase| {
            if phase == "commit output" {
                panic!("simulate interruption");
            }
            Ok(())
        })
    });
    assert!(stop.is_err());
    drop(dest);
    let recovered = Destination::deployment(root, &path).unwrap();
    assert!(recovered.recovered);
    assert_eq!(
        recovered.previous_record().unwrap().unwrap().build_id,
        first.build_id
    );
    assert_eq!(fs::read(launcher).unwrap(), original);
    assert!(path.join("events/resonance.txt").exists());
    assert!(!path.join("events/echo.txt").exists());
}

#[test]
fn deployment_reads_the_existing_spelling_of_owned_files() {
    let project = tempfile::tempdir().unwrap();
    let root = project.path();
    let build = setup(root);
    fs::rename(build.path.join("kept.txt"), build.path.join("KEPT.txt")).unwrap();
    let dest = Destination::deployment(root, &root.join("mods/echo")).unwrap();
    dest.install(
        root,
        &build.previous_record().unwrap().unwrap(),
        false,
        None,
    )
    .unwrap();
    assert_eq!(fs::read(dest.path.join("kept.txt")).unwrap(), b"keep");
}

#[test]
fn stale_record_cannot_claim_another_projects_identical_deployment() {
    let project = tempfile::tempdir().unwrap();
    let other = tempfile::tempdir().unwrap();
    let root = project.path();
    let path = root.join("mods/echo");
    let build = setup(root);
    let first = build.previous_record().unwrap().unwrap();
    let deploy = |project: &Path, record: &Record| {
        Destination::deployment(project, &path)
            .unwrap()
            .install(project, record, false, None)
            .unwrap()
            .unwrap()
    };
    assert!(deploy(root, &first).refused.is_empty());
    fs::remove_dir_all(&path).unwrap();
    fs::remove_file(path.with_added_extension("mod")).unwrap();
    let second = setup(other.path()).previous_record().unwrap().unwrap();
    assert!(deploy(other.path(), &second).refused.is_empty());
    build.write(root, render("echo"), false, None).unwrap();
    assert!(
        !deploy(root, &build.previous_record().unwrap().unwrap())
            .refused
            .is_empty()
    );
    assert!(deploy(other.path(), &second).refused.is_empty());
}
