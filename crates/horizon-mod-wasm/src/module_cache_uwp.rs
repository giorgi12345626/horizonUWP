//! UWP AppContainer stub for Wasmtime module cache (avoids `ntdll.dll` `NtCreateFile`/`NtQueryDirectoryFile`).
use std::fs::File;
use std::io;
use std::path::Path;

pub(super) struct Folder;

pub(super) fn prepare_folder(_root: &Path) -> io::Result<Folder> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "persistent wasm module cache is disabled on UWP AppContainer",
    ))
}

impl Folder {
    pub(super) fn cleanup(&self, _current: Option<&str>, _limit: u64) -> io::Result<()> {
        Ok(())
    }

    pub(super) fn trusted_entry(&self, _name: &std::ffi::OsStr) -> io::Result<File> {
        Err(io::Error::new(
            io::ErrorKind::NotFound,
            "wasm module cache disabled on UWP",
        ))
    }

    pub(super) fn write(&self, _name: &std::ffi::OsStr, _bytes: &[u8]) -> io::Result<()> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "wasm module cache disabled on UWP",
        ))
    }
}
