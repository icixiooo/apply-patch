// Modified from OpenAI Codex for standalone use.

//! Local file I/O for patch operations.
//! Symlinks are allowed, but the opened handle must refer to a regular file.

use std::fs::{File, OpenOptions};
use std::io::{self, Write};
#[cfg(windows)]
use std::os::windows::fs::OpenOptionsExt;
use std::path::Path;

enum Mode {
    Read,
    Replace,
    #[cfg(windows)]
    Metadata,
}

pub(super) fn read_to_string(path: &Path) -> io::Result<String> {
    io::read_to_string(open(path, Mode::Read)?)
}

pub(super) fn write(path: &Path, contents: &str) -> io::Result<()> {
    open(path, Mode::Replace)?.write_all(contents.as_bytes())
}

/// For deletion and previews only. A path check cannot replace validation
/// of the actual read/write handle, since the path can change between calls.
pub(super) fn check_path(path: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        open(path, Mode::Metadata).map(|_| ())
    }
    #[cfg(not(windows))]
    {
        check_type(std::fs::metadata(path)?)
    }
}

fn open(path: &Path, mode: Mode) -> io::Result<File> {
    open_with_validation(path, mode, validate)
}

fn open_with_validation(
    path: &Path,
    mode: Mode,
    validate: impl FnOnce(&File) -> io::Result<()>,
) -> io::Result<File> {
    let mut options = OpenOptions::new();
    match mode {
        Mode::Read => options.read(true),
        Mode::Replace => options.write(true).create(true).truncate(false),
        // Query the handle type without requiring read access to the contents.
        #[cfg(windows)]
        Mode::Metadata => options.access_mode(0),
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // Don't wait for a FIFO peer before we can check the file type.
        options.custom_flags(libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::Storage::FileSystem::SECURITY_IDENTIFICATION;
        options.security_qos_flags(SECURITY_IDENTIFICATION);
    }

    let file = options.open(path)?;
    validate(&file)?;
    // Opening may succeed even when querying metadata fails. Only truncate
    // after validation, and write through that same handle.
    if matches!(mode, Mode::Replace) {
        file.set_len(0)?;
    }
    Ok(file)
}

fn validate(file: &File) -> io::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{FILE_TYPE_DISK, GetFileType};
        // SAFETY: file owns the handle for the duration of the call.
        if unsafe { GetFileType(file.as_raw_handle()) } != FILE_TYPE_DISK {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "not a disk file",
            ));
        }
    }
    check_type(file.metadata()?)
}

fn check_type(metadata: std::fs::Metadata) -> io::Result<()> {
    if !metadata.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "not a regular file",
        ));
    }
    Ok(())
}

#[test]
fn failed_validation_does_not_truncate_an_existing_file() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("existing");
    std::fs::write(&path, b"original")?;
    let error = open_with_validation(&path, Mode::Replace, |_| {
        Err(io::ErrorKind::PermissionDenied.into())
    })
    .unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
    assert_eq!(std::fs::read(&path)?, b"original");
    Ok(())
}
