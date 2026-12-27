//! Ordinary directory entries omit the file ID and change time. Query those
//! through the directory handle so a cache hit never opens a game script.
use std::{
    collections::{BTreeMap, HashMap},
    ffi::{OsStr, OsString},
    fs::OpenOptions,
    hash::{DefaultHasher, Hash},
    io,
    mem::offset_of,
    os::windows::{ffi::OsStringExt, fs::OpenOptionsExt, io::AsRawHandle},
    path::{Path, PathBuf},
};
use windows_sys::Win32::{
    Foundation::ERROR_NO_MORE_FILES,
    Storage::FileSystem::{
        FILE_FLAG_BACKUP_SEMANTICS, FILE_ID_BOTH_DIR_INFO as FileInfo, FILE_LIST_DIRECTORY,
        FileIdBothDirectoryInfo, GetFileInformationByHandleEx,
    },
};

const BUFFER_BYTES: usize = 16 * 1024;

#[repr(align(8))]
struct Buffer([u8; BUFFER_BYTES]);

pub(super) fn hash_inputs(root: &Path, paths: &[PathBuf], hash: &mut DefaultHasher) -> Option<()> {
    let mut directories: BTreeMap<&Path, Vec<&OsStr>> = BTreeMap::new();
    for path in paths {
        directories
            .entry(path.parent()?)
            .or_default()
            .push(path.file_name()?);
    }
    for (dir, names) in directories {
        let entries = directory_entries(&root.join(dir))?;
        dir.hash(hash);
        for name in names {
            let info = entries.get(name)?;
            name.hash(hash);
            (info.FileId, info.EndOfFile).hash(hash);
            (info.LastWriteTime, info.ChangeTime).hash(hash);
        }
    }
    Some(())
}

fn directory_entries(path: &Path) -> Option<HashMap<OsString, FileInfo>> {
    let directory = OpenOptions::new()
        .access_mode(FILE_LIST_DIRECTORY)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)
        .ok()?;
    let mut entries = HashMap::new();
    let mut buffer = Buffer([0; BUFFER_BYTES]);
    loop {
        // SAFETY: The directory handle stays open and the aligned output
        // buffer is writable for the supplied byte count.
        let success = unsafe {
            GetFileInformationByHandleEx(
                directory.as_raw_handle(),
                FileIdBothDirectoryInfo,
                buffer.0.as_mut_ptr().cast(),
                buffer.0.len() as u32,
            )
        };
        if success == 0 {
            let code = io::Error::last_os_error().raw_os_error()?;
            return (code == ERROR_NO_MORE_FILES as i32).then_some(entries);
        }

        let mut record = &buffer.0[..];
        loop {
            let header = record.first_chunk::<{ size_of::<FileInfo>() }>()?;
            // SAFETY: The header contains only integers, fits in the initialized
            // buffer and may be unaligned after a variable-length filename.
            let info = unsafe { header.as_ptr().cast::<FileInfo>().read_unaligned() };
            let name = record
                .get(offset_of!(FileInfo, FileName)..)?
                .get(..info.FileNameLength as usize)?;
            let (pairs, []) = name.as_chunks::<2>() else {
                return None;
            };
            let wide: Vec<_> = pairs.iter().copied().map(u16::from_le_bytes).collect();
            entries.insert(OsString::from_wide(&wide), info);
            if info.NextEntryOffset == 0 {
                break;
            }
            record = record.get(info.NextEntryOffset as usize..)?;
        }
    }
}

#[test]
fn reads_unicode_names_across_multiple_directory_batches() {
    let dir = tempfile::tempdir().unwrap();
    let names: Vec<_> = (0..200).map(|n| format!("étoile_星_{n}.txt")).collect();
    for name in &names {
        std::fs::write(dir.path().join(name), "test").unwrap();
    }
    let entries = directory_entries(dir.path()).unwrap();
    for name in &names {
        assert_eq!(entries[OsStr::new(name)].EndOfFile, 4);
    }
}
