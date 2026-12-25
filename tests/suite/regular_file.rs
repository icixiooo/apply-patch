use apply_patch::{parse_patch, unified_diff_from_chunks, verify_apply_patch_args};
use assert_cmd::Command;
use std::fs;
use std::io;
use std::path::Path;
use std::time::Duration;
use tempfile::tempdir;

fn assert_rejected(dir: &Path, body: &str) {
    Command::new(env!("CARGO_BIN_EXE_apply_patch"))
        .current_dir(dir)
        .arg(format!("*** Begin Patch\n{body}\n*** End Patch"))
        .timeout(Duration::from_secs(3))
        .assert()
        // A child killed by the timeout must not count as a normal failure.
        .code(1)
        .stdout("");
}

#[cfg(unix)]
#[test]
fn fifo_operations_fail_without_blocking_or_unlinking() -> io::Result<()> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::{FileTypeExt, symlink};

    let dir = tempdir()?;
    let root = dir.path();
    let fifo = root.join("pipe");
    let name = CString::new(fifo.as_os_str().as_bytes()).unwrap();
    // SAFETY: name is a live, NUL-terminated path in the test directory.
    if unsafe { libc::mkfifo(name.as_ptr(), 0o600) } != 0 {
        return Err(io::Error::last_os_error());
    }
    symlink("pipe", root.join("link"))?;
    fs::write(root.join("src"), "before\n")?;
    for path in ["pipe", "link"] {
        for body in [
            format!("*** Add File: {path}\n+new"),
            format!("*** Update File: {path}\n@@\n+new"),
            format!("*** Delete File: {path}"),
            format!("*** Update File: {path}\n*** Move to: dest\n@@\n+new"),
            format!("*** Update File: src\n*** Move to: {path}\n@@\n-before\n+new"),
        ] {
            assert_rejected(root, &body);
            assert!(fs::symlink_metadata(&fifo)?.file_type().is_fifo());
            assert!(root.join("link").is_symlink());
            assert_eq!(fs::read_to_string(root.join("src"))?, "before\n");
            assert!(!root.join("dest").exists());
        }
    }
    Ok(())
}

#[cfg(unix)]
#[test]
fn delete_does_not_unlink_a_socket_when_reading_it_fails() -> io::Result<()> {
    use std::os::unix::net::UnixListener;
    let dir = tempdir()?;
    let socket = dir.path().join("socket");
    let _listener = UnixListener::bind(&socket)?;
    assert_rejected(dir.path(), "*** Delete File: socket");
    assert!(socket.exists());
    Ok(())
}

#[test]
fn a_non_utf8_regular_file_can_still_be_deleted() -> io::Result<()> {
    let dir = tempdir()?;
    let file = dir.path().join("binary");
    fs::write(&file, [0xff, 0xfe])?;
    Command::new(env!("CARGO_BIN_EXE_apply_patch"))
        .current_dir(dir.path())
        .arg("*** Begin Patch\n*** Delete File: binary\n*** End Patch")
        .assert()
        .success()
        .stdout("Success. Updated the following files:\nD binary\n");
    assert!(!file.exists());
    Ok(())
}

#[cfg(any(unix, windows))]
#[test]
fn devices_are_not_text_files() -> io::Result<()> {
    let dir = tempdir()?;
    let root = dir.path();
    #[cfg(unix)]
    let device = root.join("device");
    #[cfg(unix)]
    std::os::unix::fs::symlink("/dev/null", &device)?;
    #[cfg(windows)]
    let device = std::path::PathBuf::from(r"\\.\NUL");

    assert!(unified_diff_from_chunks(&device, &[]).is_err());
    let name = device.display();
    fs::write(root.join("src"), "before\n")?;
    for body in [
        format!("*** Add File: {name}\n+new"),
        format!("*** Delete File: {name}"),
        format!("*** Update File: {name}\n@@\n+new"),
        format!("*** Update File: src\n*** Move to: {name}\n@@\n-before\n+new"),
    ] {
        let patch = format!("*** Begin Patch\n{body}\n*** End Patch");
        let args = parse_patch(&patch).unwrap();
        assert!(verify_apply_patch_args(args, root).is_err(), "{body}");
        assert_rejected(root, &body);
    }
    assert_eq!(fs::read_to_string(root.join("src"))?, "before\n");
    #[cfg(unix)]
    assert!(device.is_symlink());
    Ok(())
}
