//! Lexical patch paths. Resolve `..` before any filesystem lookup, including
//! when the preceding component is a symlink or does not exist yet.

use std::io;
use std::path::{Component, Path, PathBuf};

pub(super) fn absolute(path: &Path) -> io::Result<PathBuf> {
    check_path(path)?;
    if path.is_absolute() {
        return Ok(normalize(path));
    }
    Ok(normalize(&std::path::absolute(path)?))
}

pub(super) fn join(cwd: &Path, path: &Path) -> PathBuf {
    if path.is_absolute() {
        return normalize(path);
    }
    #[cfg(windows)]
    let path = strip_same_drive(cwd, path);
    normalize(&cwd.join(path))
}

/// Resolve against an absolute patch directory, never a process-local
/// working directory on a different Windows drive.
pub(super) fn resolve(cwd: &Path, path: &Path) -> io::Result<PathBuf> {
    check_path(path)?;
    let resolved = join(cwd, path);
    if !resolved.is_absolute() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "Cannot resolve drive-relative path {} against {}",
                path.display(),
                cwd.display()
            ),
        ));
    }
    Ok(resolved)
}

fn check_path(path: &Path) -> io::Result<()> {
    // Reject invalid segments even when a later `..` would remove them.
    if path.as_os_str().as_encoded_bytes().contains(&0) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "path contains a null byte",
        ));
    }
    Ok(())
}

fn normalize(path: &Path) -> PathBuf {
    let mut result = PathBuf::with_capacity(path.as_os_str().len());
    for part in path.components() {
        match part {
            Component::CurDir => {}
            // Stop at the filesystem root, drive, or UNC share, not at cwd.
            // A relative path can still have leading `..` components.
            Component::ParentDir if result.has_root() || result.file_name().is_some() => {
                result.pop();
            }
            #[cfg(windows)]
            Component::Normal(name) => {
                // Add the separator, then append the name literally. Pushing
                // `a:stream` as a path would replace the base with drive A:.
                result.push("");
                result.as_mut_os_string().push(name);
            }
            // Leave opaque Windows device names (e.g. `\\.\NUL`) intact.
            #[cfg(windows)]
            Component::Prefix(prefix)
                if matches!(
                    prefix.kind(),
                    std::path::Prefix::DeviceNS(_) | std::path::Prefix::Verbatim(_)
                ) =>
            {
                return path.to_owned();
            }
            _ => result.push(part),
        }
    }
    result
}

#[cfg(windows)]
fn strip_same_drive<'a>(cwd: &Path, path: &'a Path) -> &'a Path {
    use std::path::Prefix;
    let mut parts = path.components();
    if !path.has_root()
        && let Some(Component::Prefix(prefix)) = parts.next()
        && let Prefix::Disk(drive) = prefix.kind()
        && !matches!(
            parts.as_path().components().next(),
            Some(Component::Prefix(_))
        )
        && let Some(Component::Prefix(base)) = cwd.components().next()
        && matches!(base.kind(), Prefix::Disk(d) | Prefix::VerbatimDisk(d) if d.eq_ignore_ascii_case(&drive))
    {
        return parts.as_path();
    }
    path
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_component_cannot_be_discarded_by_a_parent_step() {
        let cwd = std::env::current_dir().unwrap();
        let err = resolve(&cwd, Path::new("bad\0name/../file")).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
    }

    #[cfg(unix)]
    #[test]
    fn native_paths_normalize_without_lookup() {
        let cwd = Path::new("/workspace/src");
        for (name, expected) in [
            ("../tests/./a//b", "/workspace/tests/a/b"),
            ("../../../lib", "/lib"),
            ("//tmp///dir/../../../../other", "/other"),
            (r"a\b?c#d%e", r"/workspace/src/a\b?c#d%e"),
        ] {
            assert_eq!(resolve(cwd, Path::new(name)).unwrap().as_os_str(), expected);
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_paths_preserve_drive_and_share_roots() {
        let cwd = Path::new(r"C:\workspace\src");
        for (name, expected) in [
            (r"c:..\tests/a", r"C:\workspace\tests\a"),
            (r"\dir\..\a", r"C:\a"),
            (r"D:\dir\..\..\a", r"D:\a"),
            (r"D:\dir\a:stream", r"D:\dir\a:stream"),
            (r"\\?\D:\dir\..\a", r"\\?\D:\a"),
            (r"\\server\share\..\a", r"\\server\share\a"),
        ] {
            assert_eq!(resolve(cwd, Path::new(name)).unwrap(), Path::new(expected));
        }
        assert!(resolve(cwd, Path::new(r"D:other")).is_err());
        assert!(resolve(cwd, Path::new(r"C:D:\other")).is_err());
        let share = Path::new(r"\\server\share\dir");
        assert_eq!(
            resolve(share, Path::new(r"\a")).unwrap(),
            Path::new(r"\\server\share\a")
        );
    }
}
