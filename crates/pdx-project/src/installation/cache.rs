//! Disposable, machine-local storage. Only the selected game's inputs belong here.
use super::{Installation, Vanilla};
use crate::{Selection, project_paths};
use std::{
    fs,
    hash::{DefaultHasher, Hash, Hasher},
    io::{self, Write},
    path::{Path, PathBuf},
};
use tempfile::NamedTempFile;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows::hash_inputs;

// Bound reads of damaged files before allocating space for their contents.
const MAX_BYTES: u64 = 256 * 1024 * 1024;
const CHECKSUM_BYTES: usize = size_of::<u64>();
// Bump when changing extraction or encoding without changing the tool version.
const CACHE_REVISION: u32 = 8;

pub(super) fn load(
    home: &Path,
    game: &Installation,
    selection: &Selection,
    tool_version: &str,
    analyze: impl FnOnce(crate::ProjectPaths) -> io::Result<Vanilla>,
) -> io::Result<Vanilla> {
    let paths = project_paths(&game.root, &selection.base_rules, None)?;
    let cache = Entry::locate(home, game, selection, tool_version, &paths);
    if let Some(vanilla) = cache.as_ref().and_then(Entry::read) {
        return Ok(vanilla);
    }

    let vanilla = analyze(paths)?;
    if let Some(cache) = cache {
        let _ = cache.write(&vanilla);
    }
    Ok(vanilla)
}

#[cfg(not(windows))]
fn hash_inputs(root: &Path, paths: &[PathBuf], hash: &mut DefaultHasher) -> Option<()> {
    for path in paths {
        let metadata = fs::metadata(root.join(path)).ok()?;
        path.hash(hash);
        metadata.len().hash(hash);
        metadata.modified().ok()?.hash(hash);
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            // Detect replacements and edits that restore the original modification time.
            (metadata.dev(), metadata.ino()).hash(hash);
            (metadata.ctime(), metadata.ctime_nsec()).hash(hash);
        }
    }
    Some(())
}

struct Entry {
    path: PathBuf,
    root: PathBuf,
    input_fingerprint: u64,
}

impl Entry {
    fn locate(
        home: &Path,
        game: &Installation,
        selection: &Selection,
        tool_version: &str,
        paths: &crate::ProjectPaths,
    ) -> Option<Self> {
        let mut hash = DefaultHasher::new();
        let root = game.root.canonicalize().ok()?;
        root.hash(&mut hash);
        game.version.hash(&mut hash);
        game.checksum.hash(&mut hash);
        selection.revision.hash(&mut hash);
        tool_version.hash(&mut hash);
        let release = hash.finish();
        let path = home
            .join(".pdx/vanilla")
            .join(format!("{release:016x}.bin"));

        // The checksum manifest lists file types. Check the actual sorted input
        // set and replace the same release's file after a local edit.
        CACHE_REVISION.hash(&mut hash);
        selection.base_rules.source_fingerprint.hash(&mut hash);
        paths.inventory.hash(&mut hash);
        hash_inputs(&root, &paths.scripts, &mut hash)?;
        Some(Self {
            path,
            root: game.root.clone(),
            input_fingerprint: hash.finish(),
        })
    }

    // Bind the payload to its inputs so even a valid file under the wrong name
    // is a miss. This detects accidental damage before decoding any lengths.
    fn checksum(&self, payload: &[u8]) -> [u8; CHECKSUM_BYTES] {
        let mut hash = DefaultHasher::new();
        self.input_fingerprint.hash(&mut hash);
        payload.hash(&mut hash);
        hash.finish().to_le_bytes()
    }

    fn read(&self) -> Option<Vanilla> {
        let metadata = fs::symlink_metadata(&self.path).ok()?;
        if !metadata.is_file() || metadata.len() > MAX_BYTES {
            return None;
        }
        let bytes = fs::read(&self.path).ok()?;
        let (checksum, payload) = bytes.split_at_checked(CHECKSUM_BYTES)?;
        if checksum != self.checksum(payload) {
            return None;
        }
        let ((mut facts, scripts), rest): ((std::sync::Arc<pdx_analysis::Facts>, _), _) =
            postcard::take_from_bytes(payload).ok()?;
        std::sync::Arc::get_mut(&mut facts)?.sources.as_mut()?.root = self.root.clone();
        rest.is_empty().then_some(Vanilla { facts, scripts })
    }

    fn write(&self, vanilla: &Vanilla) -> io::Result<()> {
        let dir = self.path.parent().unwrap();
        fs::create_dir_all(dir)?;
        let payload =
            postcard::to_allocvec(&(&vanilla.facts, &vanilla.scripts)).map_err(io::Error::other)?;
        let checksum = self.checksum(&payload);
        if (checksum.len() + payload.len()) as u64 > MAX_BYTES {
            return Ok(());
        }

        // Replace even unreadable or stale entries in one move. Unlinking first
        // could remove a newer file published by another command.
        let mut file = NamedTempFile::new_in(dir)?;
        file.write_all(&checksum)?;
        file.write_all(&payload)?;
        file.persist(&self.path)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cached_inventory_tracks_texture_addition_and_removal() {
        let home = tempfile::tempdir().unwrap();
        let game = Installation {
            root: home.path().join("game"),
            label: "Test v4.6.2 (0123)".into(),
            version: "4.6.2".into(),
            checksum: "0123".into(),
        };
        fs::create_dir_all(game.root.join("interface")).unwrap();
        fs::create_dir_all(game.root.join("gfx")).unwrap();
        fs::write(
            game.root.join("interface/probe.gfx"),
            "spriteTypes = { spriteType = { name = test texturefile = gfx/test.dds } }",
        )
        .unwrap();
        let selection = crate::select_rules(home.path()).ok().unwrap();
        let read = || {
            load(home.path(), &game, &selection, "1", |paths| {
                game.analyze_files(selection.base_rules.clone(), paths)
            })
            .unwrap()
        };
        let texture = "gfx/test.dds";
        assert!(!read().facts.inventory.contains(texture));
        fs::write(game.root.join(texture), [0xff]).unwrap();
        let with_texture = read();
        assert!(with_texture.facts.inventory.contains(texture));
        assert_eq!(
            with_texture.facts.assets["sprite"]["test"][0]
                .relationships
                .len(),
            1
        );
        let cached = load(home.path(), &game, &selection, "1", |_| {
            panic!("cache miss")
        })
        .unwrap();
        assert_eq!(cached.facts, with_texture.facts);
        fs::remove_file(game.root.join(texture)).unwrap();
        assert!(!read().facts.inventory.contains(texture));
    }

    #[test]
    fn each_release_input_has_its_own_entry_and_rejects_a_misplaced_file() {
        let home = tempfile::tempdir().unwrap();
        let mut game = Installation {
            root: home.path().join("game"),
            label: "Test v4.6.2 (0123)".into(),
            version: "4.6.2".into(),
            checksum: "0123".into(),
        };
        let effects = game.root.join("common/scripted_effects");
        fs::create_dir_all(&effects).unwrap();
        fs::write(
            effects.join("test.txt"),
            "grant = { give_technology = { tech = $TECH$ } }",
        )
        .unwrap();
        let selection = crate::select_rules(home.path()).ok().unwrap();
        let paths = project_paths(&game.root, &selection.base_rules, None).unwrap();
        let entry = |game: &Installation, selection: &Selection, tool| {
            Entry::locate(home.path(), game, selection, tool, &paths).unwrap()
        };
        let first = entry(&game, &selection, "1");
        let vanilla = load(home.path(), &game, &selection, "1", |paths| {
            game.analyze_files(selection.base_rules.clone(), paths)
        })
        .unwrap();
        assert!(!vanilla.facts.script_signatures.is_empty());
        let hit = load(home.path(), &game, &selection, "1", |_| {
            panic!("a cache hit must not open the game's files")
        })
        .unwrap();
        assert_eq!(hit.facts, vanilla.facts);

        let new_tool = entry(&game, &selection, "2");
        let mut other = crate::select_rules(home.path()).ok().unwrap();
        other.revision = "other revision".into();
        let new_rules = entry(&game, &other, "1");
        game.version = "4.6.3".into();
        let new_version = entry(&game, &selection, "1");
        game.version = "4.6.2".into();
        game.checksum = "4567".into();
        let new_checksum = entry(&game, &selection, "1");
        for changed in [new_tool, new_rules, new_version, new_checksum] {
            assert!(changed.read().is_none());
            fs::copy(&first.path, &changed.path).unwrap();
            assert!(changed.read().is_none());
            changed.write(&vanilla).unwrap();
            assert_eq!(changed.read().unwrap().facts, vanilla.facts);
        }
    }
}
