//! AppContainer-safe Wasmtime `.cwasm` disk cache for UWP (`LocalState\.horizon-cache\wasm`).
//!
//! Uses plain `std::fs` I/O (no `cap_std`, no `ntdll.dll` `NtCreateFile`/`NtQueryDirectoryFile`,
//! no file-backed `mmap`, no `fs::canonicalize`, no `sync_all()`).
use std::ffi::OsStr;
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

use super::{STALE_TEMPORARY, current_entry, is_cache_artifact, temporary_name};

pub(crate) struct Folder {
    root: PathBuf,
}

pub(super) fn prepare_folder(root: &Path) -> io::Result<Folder> {
    fs::create_dir_all(root)?;
    let meta = fs::metadata(root)?;
    if !meta.is_dir() {
        return Err(io::Error::other("wasm cache root is not a directory"));
    }
    Ok(Folder {
        root: root.to_path_buf(),
    })
}

impl Folder {
    fn entry_path(&self, name: &OsStr) -> io::Result<PathBuf> {
        let lossy = name.to_string_lossy();
        let path = Path::new(name);
        let mut comps = path.components();
        let single_normal =
            matches!(comps.next(), Some(Component::Normal(_))) && comps.next().is_none();
        if !single_normal || lossy.is_empty() || lossy.contains(['/', '\\', ':', '\0']) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid wasm cache entry name",
            ));
        }
        Ok(self.root.join(name))
    }

    pub(super) fn cleanup(&self, current: Option<&str>, limit: u64) -> io::Result<()> {
        let mut total = 0u128;
        let mut candidates = Vec::new();
        for entry in fs::read_dir(&self.root)? {
            let Ok(entry) = entry else {
                continue;
            };
            let path = entry.path();
            let name = entry.file_name();
            let lossy = name.to_string_lossy();
            if lossy.starts_with('.') && lossy.ends_with(".tmp") {
                let stale = entry
                    .metadata()
                    .and_then(|m| m.modified())
                    .ok()
                    .and_then(|t| t.elapsed().ok())
                    .is_some_and(|age| age > STALE_TEMPORARY);
                if stale {
                    let _ = fs::remove_file(&path);
                }
                continue;
            }
            if !is_cache_artifact(&path) {
                continue;
            }
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            if !meta.is_file() {
                continue;
            }
            let Some(current_engine) = current else {
                continue;
            };
            if !current_entry(&path, current_engine) {
                let _ = fs::remove_file(&path);
                continue;
            }
            total += u128::from(meta.len());
            if let Ok(modified) = meta.modified() {
                candidates.push((modified, path, meta.len()));
            }
        }
        if total > u128::from(limit) {
            candidates.sort_unstable();
            for (_, path, size) in candidates {
                if total <= u128::from(limit) {
                    break;
                }
                if fs::remove_file(&path).is_ok() {
                    total -= u128::from(size);
                }
            }
        }
        Ok(())
    }

    pub(super) fn read_bytes(&self, name: &OsStr) -> io::Result<Vec<u8>> {
        let path = self.entry_path(name)?;
        fs::read(path)
    }

    pub(super) fn remove_entry(&self, name: &OsStr) {
        if let Ok(path) = self.entry_path(name) {
            let _ = fs::remove_file(path);
        }
    }

    pub(crate) fn create(&self, name: &OsStr, bytes: &[u8]) -> io::Result<()> {
        use std::io::Write;
        let path = self.entry_path(name)?;
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)?;
        if let Err(err) = file.write_all(bytes) {
            drop(file);
            let _ = fs::remove_file(&path);
            return Err(err);
        }
        Ok(())
    }

    pub(crate) fn remove(&self, name: &OsStr) -> io::Result<()> {
        let path = self.entry_path(name)?;
        fs::remove_file(path)
    }

    pub(crate) fn trusted_entry(&self, name: &OsStr) -> io::Result<fs::File> {
        let path = self.entry_path(name)?;
        fs::File::open(path)
    }

    pub(crate) fn remove_temporaries(&self, prefix: &str) -> io::Result<()> {
        for entry in fs::read_dir(&self.root)? {
            let Ok(entry) = entry else {
                continue;
            };
            let name = entry.file_name();
            let lossy = name.to_string_lossy();
            if lossy.starts_with(prefix) && lossy.ends_with(".tmp") {
                let _ = fs::remove_file(entry.path());
            }
        }
        Ok(())
    }

    pub(super) fn write(&self, name: &OsStr, bytes: &[u8]) -> io::Result<()> {
        let target = self.entry_path(name)?;
        let temp = self.root.join(temporary_name());
        if let Err(err) = fs::write(&temp, bytes) {
            let _ = fs::remove_file(&temp);
            return Err(err);
        }
        if let Err(err) = fs::rename(&temp, &target) {
            let retry = if matches!(
                err.kind(),
                io::ErrorKind::AlreadyExists | io::ErrorKind::PermissionDenied
            ) {
                let _ = fs::remove_file(&target);
                fs::rename(&temp, &target)
            } else {
                Err(err)
            };
            if let Err(err) = retry {
                let _ = fs::remove_file(&temp);
                return Err(err);
            }
        }
        Ok(())
    }
}
