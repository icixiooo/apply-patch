// Modified from OpenAI Codex for standalone use.

//! Apply text patches to local files. Paths are relative to the supplied
//! working directory unless absolute. `.` and `..` are resolved lexically
//! before following symlinks to regular files. The working directory is not a
//! sandbox. A failed patch can leave earlier edits.

mod file_update;
mod invocation;
mod parser;
mod patch_path;
mod regular_file;
mod seek_sequence;
mod standalone_executable;
mod streaming_parser;
mod text_file;

use file_update::{AppliedPatch, derive_new_contents_from_chunks};
use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use thiserror::Error;

pub use file_update::{
    ApplyPatchFileUpdate, unified_diff_from_chunks, unified_diff_from_chunks_with_context,
};
pub use invocation::verify_apply_patch_args;
pub use parser::{Hunk, ParseError, UpdateFileChunk, parse_patch};
pub use standalone_executable::main;
pub use streaming_parser::StreamingPatchParser;

#[derive(Debug, Error, PartialEq)]
pub enum ApplyPatchError {
    #[error("No files were modified.")]
    EmptyPatch,
    #[error(transparent)]
    ParseError(#[from] ParseError),
    #[error(transparent)]
    IoError(#[from] IoError),
    #[error("{0}")]
    ComputeReplacements(String),
}

impl From<io::Error> for ApplyPatchError {
    fn from(source: io::Error) -> Self {
        IoError {
            context: format!("I/O error: {source}"),
            source,
        }
        .into()
    }
}

#[derive(Debug, Error)]
#[error("{context}")]
pub struct IoError {
    /// The CLI diagnostic. The original OS error is available separately.
    pub context: String,
    pub source: io::Error,
}

impl PartialEq for IoError {
    fn eq(&self, other: &Self) -> bool {
        self.context == other.context && self.source.to_string() == other.source.to_string()
    }
}

/// The patch text without any heredoc wrapper and its parsed file operations.
#[derive(Debug, PartialEq)]
pub struct ApplyPatchArgs {
    pub patch: String,
    pub hunks: Vec<Hunk>,
}

/// Proposed changes computed by verification, before anything is written.
#[derive(Debug, PartialEq)]
pub enum ApplyPatchFileChange {
    Add {
        content: String,
    },
    Delete {
        content: String,
    },
    Update {
        unified_diff: String,
        move_path: Option<PathBuf>,
        new_content: String,
    },
}

#[derive(Debug, PartialEq)]
pub struct ApplyPatchAction {
    changes: HashMap<PathBuf, ApplyPatchFileChange>,
    pub patch: String,
    pub cwd: PathBuf,
}

impl ApplyPatchAction {
    pub fn is_empty(&self) -> bool {
        self.changes.is_empty()
    }

    /// Proposed changes keyed by absolute source path.
    pub fn changes(&self) -> &HashMap<PathBuf, ApplyPatchFileChange> {
        &self.changes
    }
}

/// Textual changes committed while applying a patch, in execution order.
#[derive(Clone, Debug, PartialEq)]
pub struct AppliedPatchDelta {
    changes: Vec<AppliedPatchChange>,
    exact: bool,
}

impl Default for AppliedPatchDelta {
    fn default() -> Self {
        Self {
            changes: Vec::new(),
            exact: true,
        }
    }
}

impl AppliedPatchDelta {
    pub fn changes(&self) -> &[AppliedPatchChange] {
        &self.changes
    }

    pub fn is_empty(&self) -> bool {
        self.changes.is_empty()
    }

    /// False if an operation could have changed more than the recorded text,
    /// for example when overwriting a binary file or following a symlink.
    pub fn is_exact(&self) -> bool {
        self.exact
    }

    pub fn append(&mut self, other: Self) {
        self.changes.extend(other.changes);
        self.exact &= other.exact;
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct AppliedPatchChange {
    pub path: PathBuf,
    pub change: AppliedPatchFileChange,
}

#[derive(Clone, Debug, PartialEq)]
pub enum AppliedPatchFileChange {
    Add {
        content: String,
        overwritten_content: Option<String>,
    },
    Delete {
        content: String,
    },
    Update {
        move_path: Option<PathBuf>,
        old_content: String,
        overwritten_move_content: Option<String>,
        new_content: String,
    },
}

/// A failure and the changes already committed before it was observed.
#[derive(Debug, Error)]
#[error("{error}")]
pub struct ApplyPatchFailure {
    #[source]
    error: ApplyPatchError,
    delta: AppliedPatchDelta,
}

impl ApplyPatchFailure {
    pub fn delta(&self) -> &AppliedPatchDelta {
        &self.delta
    }

    pub fn into_parts(self) -> (ApplyPatchError, AppliedPatchDelta) {
        (self.error, self.delta)
    }
}

/// Parse the entire patch before applying its operations in order. For a
/// separate, non-mutating preview, use [`verify_apply_patch_args`].
pub fn apply_patch(
    patch: &str,
    cwd: &Path,
    stdout: &mut impl io::Write,
    stderr: &mut impl io::Write,
) -> Result<AppliedPatchDelta, ApplyPatchFailure> {
    let args = parse_patch(patch).map_err(|error| {
        let diagnostic = match &error {
            ParseError::InvalidPatchError(message) => writeln!(stderr, "Invalid patch: {message}"),
            ParseError::InvalidHunkError {
                message,
                line_number,
            } => {
                writeln!(
                    stderr,
                    "Invalid patch hunk on line {line_number}: {message}"
                )
            }
        };
        ApplyPatchFailure {
            error: match diagnostic {
                Ok(()) => error.into(),
                Err(err) => err.into(),
            },
            delta: AppliedPatchDelta::default(),
        }
    })?;
    apply_hunks(&args.hunks, cwd, stdout, stderr)
}

/// Apply already parsed hunks. Even failure to write the summary preserves
/// the delta for file operations that succeeded.
pub fn apply_hunks(
    hunks: &[Hunk],
    cwd: &Path,
    stdout: &mut impl io::Write,
    stderr: &mut impl io::Write,
) -> Result<AppliedPatchDelta, ApplyPatchFailure> {
    let mut delta = AppliedPatchDelta::default();
    let error = match apply_hunks_to_files(hunks, cwd, &mut delta) {
        Ok(affected) => match print_summary(&affected, stdout) {
            Ok(()) => return Ok(delta),
            Err(err) => err.into(),
        },
        Err(err) => match writeln!(stderr, "{err}") {
            Ok(()) => err,
            Err(write_error) => write_error.into(),
        },
    };
    Err(ApplyPatchFailure { error, delta })
}

/// User-facing summaries preserve path spelling from the patch.
#[derive(Default)]
pub struct AffectedPaths {
    pub added: Vec<PathBuf>,
    pub modified: Vec<PathBuf>,
    pub deleted: Vec<PathBuf>,
}

fn apply_hunks_to_files(
    hunks: &[Hunk],
    cwd: &Path,
    delta: &mut AppliedPatchDelta,
) -> Result<AffectedPaths, ApplyPatchError> {
    if hunks.is_empty() {
        return Err(ApplyPatchError::EmptyPatch);
    }
    let cwd = patch_path::absolute(cwd)?;
    let mut affected = AffectedPaths::default();
    for hunk in hunks {
        let (path, mut destination) = hunk.resolve_paths(&cwd)?;
        let change = match hunk {
            Hunk::AddFile { contents, .. } => {
                let overwritten_content = previous_text(&path, delta);
                write_file(&path, contents, delta)?;
                affected.added.push(hunk.path().to_owned());
                AppliedPatchFileChange::Add {
                    content: contents.clone(),
                    overwritten_content,
                }
            }
            Hunk::DeleteFile { .. } => {
                let content = previous_text(&path, delta);
                delta.exact &= content.is_some();
                remove_file(&path, content.as_deref(), delta).map_err(|source| IoError {
                    context: format!("Failed to delete file {}", path.display()),
                    source,
                })?;
                affected.deleted.push(hunk.path().to_owned());
                let Some(content) = content else {
                    continue;
                };
                AppliedPatchFileChange::Delete { content }
            }
            Hunk::UpdateFile { chunks, .. } => {
                note_path_type(&path, delta);
                let AppliedPatch {
                    original_contents,
                    new_contents,
                } = derive_new_contents_from_chunks(&path, chunks)?;
                let mut overwritten_move_content = None;
                if let Some(dest) = &destination {
                    overwritten_move_content = previous_text(dest, delta);
                    write_file(dest, &new_contents, delta)?;
                    // A move to the same file, including through a path alias,
                    // must not unlink the file we just wrote.
                    match remove_move_source(&path, dest, &original_contents, delta) {
                        Ok(true) => {}
                        Ok(false) => {
                            destination = None;
                            overwritten_move_content = None;
                        }
                        Err(err) => {
                            // The destination write committed even though the move did not.
                            delta.changes.push(AppliedPatchChange {
                                path: dest.clone(),
                                change: AppliedPatchFileChange::Add {
                                    content: new_contents,
                                    overwritten_content: overwritten_move_content,
                                },
                            });
                            return Err(IoError {
                                context: format!("Failed to remove original {}", path.display()),
                                source: err,
                            }
                            .into());
                        }
                    }
                } else {
                    write_file(&path, &new_contents, delta)?;
                }
                affected.modified.push(hunk.path().to_owned());
                AppliedPatchFileChange::Update {
                    move_path: destination,
                    old_content: original_contents,
                    overwritten_move_content,
                    new_content: new_contents,
                }
            }
        };
        delta.changes.push(AppliedPatchChange { path, change });
    }
    Ok(affected)
}

/// A text delta cannot describe a symlink itself or a non-regular file.
fn note_path_type(path: &Path, delta: &mut AppliedPatchDelta) {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_file() => {}
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        _ => delta.exact = false,
    }
}

fn previous_text(path: &Path, delta: &mut AppliedPatchDelta) -> Option<String> {
    note_path_type(path, delta);
    match regular_file::read_to_string(path) {
        Ok(content) => Some(content),
        Err(err) if err.kind() == io::ErrorKind::NotFound => None,
        Err(_) => {
            delta.exact = false;
            None
        }
    }
}

fn write_file(path: &Path, contents: &str, delta: &mut AppliedPatchDelta) -> Result<(), IoError> {
    let mut result = regular_file::write(path, contents);
    if let Err(err) = &result
        && err.kind() == io::ErrorKind::NotFound
        && let Some(parent) = path.parent()
    {
        fs::create_dir_all(parent).map_err(|source| {
            delta.exact = false;
            IoError {
                context: format!("Failed to create parent directories for {}", path.display()),
                source,
            }
        })?;
        result = regular_file::write(path, contents);
    }
    result.map_err(|source| {
        // Even a failed write can have truncated the target.
        delta.exact = false;
        IoError {
            context: format!("Failed to write file {}", path.display()),
            source,
        }
    })
}

fn remove_file(
    path: &Path,
    previous: Option<&str>,
    delta: &mut AppliedPatchDelta,
) -> io::Result<()> {
    // A failed snapshot (e.g. non-UTF-8 contents) does not preclude deletion.
    // Check the target type separately, then unlink only the entry at `path`.
    regular_file::check_path(path)?;
    if let Err(error) = fs::remove_file(path) {
        delta.exact &=
            previous.is_some() && regular_file::read_to_string(path).ok().as_deref() == previous;
        return Err(error);
    }
    Ok(())
}

fn remove_move_source(
    source: &Path,
    destination: &Path,
    previous: &str,
    delta: &mut AppliedPatchDelta,
) -> io::Result<bool> {
    if fs::canonicalize(source)? == fs::canonicalize(destination)? {
        return Ok(false);
    }
    remove_file(source, Some(previous), delta)?;
    Ok(true)
}

/// Write the CLI's grouped success summary.
pub fn print_summary(affected: &AffectedPaths, out: &mut impl io::Write) -> io::Result<()> {
    writeln!(out, "Success. Updated the following files:")?;
    for (kind, paths) in [
        ('A', &affected.added),
        ('M', &affected.modified),
        ('D', &affected.deleted),
    ] {
        for path in paths {
            writeln!(out, "{kind} {}", path.display())?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;
    use tempfile::tempdir;

    fn wrap_patch(body: &str) -> String {
        format!("*** Begin Patch\n{body}\n*** End Patch")
    }

    fn apply(cwd: &Path, body: &str, summary: &str) -> AppliedPatchDelta {
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let delta = apply_patch(&wrap_patch(body), cwd, &mut stdout, &mut stderr).unwrap();
        assert_eq!(
            String::from_utf8(stdout).unwrap(),
            format!("Success. Updated the following files:\n{summary}")
        );
        assert!(stderr.is_empty());
        delta
    }

    #[test]
    fn test_add_file_hunk_creates_file_with_contents() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("add.txt");
        let body = format!("*** Add File: {}\n+ab\n+cd", path.display());
        let delta = apply(dir.path(), &body, &format!("A {}\n", path.display()));
        assert!(delta.is_exact());
        assert_eq!(fs::read_to_string(path).unwrap(), "ab\ncd\n");
    }

    #[test]
    fn test_apply_patch_hunks_accept_relative_and_absolute_paths() {
        let dir = tempdir().unwrap();
        let cwd = dir.path();
        let add = cwd.join("absolute-add.txt");
        let delete = cwd.join("absolute-delete.txt");
        let update = cwd.join("absolute-update.txt");
        fs::write(cwd.join("relative-delete.txt"), "delete relative\n").unwrap();
        fs::write(&delete, "delete absolute\n").unwrap();
        fs::write(cwd.join("relative-update.txt"), "relative old\n").unwrap();
        fs::write(&update, "absolute old\n").unwrap();
        let body = format!(
            r#"*** Add File: relative-add.txt
+relative add
*** Add File: {}
+absolute add
*** Delete File: relative-delete.txt
*** Delete File: {}
*** Update File: relative-update.txt
@@
-relative old
+relative new
*** Update File: {}
@@
-absolute old
+absolute new"#,
            add.display(),
            delete.display(),
            update.display()
        );
        let summary = format!(
            "A relative-add.txt\nA {}\nM relative-update.txt\nM {}\nD relative-delete.txt\nD {}\n",
            add.display(),
            update.display(),
            delete.display()
        );
        let delta = apply(cwd, &body, &summary);
        assert_eq!(delta.changes().len(), 6);
        assert_eq!(
            fs::read_to_string(cwd.join("relative-add.txt")).unwrap(),
            "relative add\n"
        );
        assert_eq!(fs::read_to_string(add).unwrap(), "absolute add\n");
        assert!(!cwd.join("relative-delete.txt").exists());
        assert!(!delete.exists());
        assert_eq!(
            fs::read_to_string(cwd.join("relative-update.txt")).unwrap(),
            "relative new\n"
        );
        assert_eq!(fs::read_to_string(update).unwrap(), "absolute new\n");
    }

    #[test]
    fn test_delete_file_hunk_removes_file() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("del.txt");
        fs::write(&path, "x").unwrap();
        let body = format!("*** Delete File: {}", path.display());
        let delta = apply(dir.path(), &body, &format!("D {}\n", path.display()));
        assert_eq!(
            delta.changes()[0].change,
            AppliedPatchFileChange::Delete {
                content: "x".into()
            }
        );
        assert!(!path.exists());
    }

    #[test]
    fn test_update_file_hunk_modifies_content() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("update.txt");
        fs::write(&path, "foo\nbar\n").unwrap();
        let body = format!("*** Update File: {}\n@@\n foo\n-bar\n+baz", path.display());
        apply(dir.path(), &body, &format!("M {}\n", path.display()));
        assert_eq!(fs::read_to_string(path).unwrap(), "foo\nbaz\n");
    }

    #[test]
    fn test_update_file_hunk_can_move_file() {
        let dir = tempdir().unwrap();
        let src = dir.path().join("src.txt");
        let dest = dir.path().join("dst.txt");
        fs::write(&src, "line\n").unwrap();
        let body = format!(
            "*** Update File: {}\n*** Move to: {}\n@@\n-line\n+line2",
            src.display(),
            dest.display()
        );
        apply(dir.path(), &body, &format!("M {}\n", dest.display()));
        assert!(!src.exists());
        assert_eq!(fs::read_to_string(dest).unwrap(), "line2\n");
    }

    #[cfg(unix)]
    #[test]
    fn test_failed_move_returns_committed_destination_delta() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempdir().unwrap();
        let locked = dir.path().join("locked");
        fs::create_dir(&locked).unwrap();
        let src = locked.join("src.txt");
        let dest = dir.path().join("out/dst.txt");
        fs::write(&src, "line\n").unwrap();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o555)).unwrap();
        let patch = wrap_patch(
            "*** Update File: locked/src.txt\n*** Move to: out/dst.txt\n@@\n-line\n+line2",
        );
        let mut stderr = Vec::new();
        let result = apply_patch(&patch, dir.path(), &mut Vec::new(), &mut stderr);
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
        let failure = result.expect_err("source removal should fail after destination write");
        assert!(
            String::from_utf8(stderr)
                .unwrap()
                .contains(&format!("Failed to remove original {}", src.display()))
        );
        assert!(failure.delta().is_exact());
        assert_eq!(
            failure.delta().changes(),
            &[AppliedPatchChange {
                path: dest.clone(),
                change: AppliedPatchFileChange::Add {
                    content: "line2\n".into(),
                    overwritten_content: None
                },
            }]
        );
        assert_eq!(fs::read_to_string(src).unwrap(), "line\n");
        assert_eq!(fs::read_to_string(dest).unwrap(), "line2\n");
    }

    #[test]
    fn test_multiple_update_chunks_apply_to_single_file() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("multi.txt");
        fs::write(&path, "foo\nbar\nbaz\nqux\n").unwrap();
        let body = "*** Update File: multi.txt\n@@\n foo\n-bar\n+BAR\n@@\n baz\n-qux\n+QUX";
        apply(dir.path(), body, "M multi.txt\n");
        assert_eq!(fs::read_to_string(path).unwrap(), "foo\nBAR\nbaz\nQUX\n");
    }

    #[test]
    fn test_update_file_hunk_interleaved_changes() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("interleaved.txt");
        fs::write(&path, "a\nb\nc\nd\ne\nf\n").unwrap();
        let body = "*** Update File: interleaved.txt\n@@\n a\n-b\n+B\n@@\n c\n d\n-e\n+E\n@@\n f\n+g\n*** End of File";
        apply(dir.path(), body, "M interleaved.txt\n");
        assert_eq!(fs::read_to_string(path).unwrap(), "a\nB\nc\nd\nE\nf\ng\n");
    }

    #[test]
    fn test_pure_addition_chunk_followed_by_removal() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("panic.txt");
        fs::write(&path, "line1\nline2\nline3\n").unwrap();
        let body = "*** Update File: panic.txt\n@@\n+after-context\n+second-line\n@@\n line1\n-line2\n-line3\n+line2-replacement";
        apply(dir.path(), body, "M panic.txt\n");
        assert_eq!(
            fs::read_to_string(path).unwrap(),
            "line1\nline2-replacement\nafter-context\nsecond-line\n"
        );
    }

    #[test]
    fn test_update_line_with_unicode_dash() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("unicode.py");
        fs::write(
            &path,
            "import asyncio  # local import \u{2013} avoids top\u{2011}level dep\n",
        )
        .unwrap();
        let body = "*** Update File: unicode.py\n@@\n-import asyncio  # local import - avoids top-level dep\n+import asyncio  # HELLO";
        apply(dir.path(), body, "M unicode.py\n");
        assert_eq!(
            fs::read_to_string(path).unwrap(),
            "import asyncio  # HELLO\n"
        );
    }

    #[cfg(unix)]
    #[test]
    fn test_apply_patch_fails_on_write_error() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempdir().unwrap();
        let locked = dir.path().join("locked");
        fs::create_dir(&locked).unwrap();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o555)).unwrap();
        let patch = wrap_patch("*** Add File: locked/new.txt\n+after");
        let result = apply_patch(&patch, dir.path(), &mut Vec::new(), &mut Vec::new());
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(!result.expect_err("write should fail").delta().is_exact());
    }

    #[test]
    fn test_unreadable_destinations_return_inexact_delta() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("binary.dat");
        fs::write(dir.path().join("source.txt"), "before\n").unwrap();
        for (body, summary) in [
            ("*** Add File: binary.dat\n+text", "A binary.dat\n"),
            (
                "*** Update File: source.txt\n*** Move to: binary.dat\n@@\n-before\n+after",
                "M binary.dat\n",
            ),
        ] {
            fs::write(&path, [0xff, 0xfe, 0xfd]).unwrap();
            assert!(!apply(dir.path(), body, summary).is_exact());
        }
    }

    #[cfg(unix)]
    #[test]
    fn test_delete_symlink_returns_inexact_delta() {
        let dir = tempdir().unwrap();
        let target = dir.path().join("target.txt");
        fs::write(&target, "target\n").unwrap();
        let link = dir.path().join("link.txt");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let delta = apply(dir.path(), "*** Delete File: link.txt", "D link.txt\n");
        assert!(!delta.is_exact());
        assert!(!link.is_symlink());
        assert_eq!(fs::read_to_string(target).unwrap(), "target\n");
    }

    #[cfg(unix)]
    #[test]
    fn delete_rejects_directory_and_dangling_symlinks() {
        let dir = tempdir().unwrap();
        for (name, target) in [("directory", "."), ("missing", "absent")] {
            let link = dir.path().join(name);
            std::os::unix::fs::symlink(target, &link).unwrap();
            let patch = wrap_patch(&format!("*** Delete File: {name}"));
            let failure =
                apply_patch(&patch, dir.path(), &mut Vec::new(), &mut Vec::new()).unwrap_err();
            assert!(failure.delta().is_empty());
            assert!(link.is_symlink());
        }
    }

    #[cfg(unix)]
    #[test]
    fn update_follows_symlink_and_preserves_it() {
        let dir = tempdir().unwrap();
        let target = dir.path().join("target.txt");
        let link = dir.path().join("link.txt");
        fs::write(&target, "old\n").unwrap();
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let delta = apply(
            dir.path(),
            "*** Update File: link.txt\n@@\n-old\n+new",
            "M link.txt\n",
        );
        assert!(!delta.is_exact());
        assert!(link.is_symlink());
        assert_eq!(fs::read_to_string(target).unwrap(), "new\n");
    }

    #[test]
    fn move_to_same_file_does_not_unlink_it() {
        let dir = tempdir().unwrap();
        fs::write(dir.path().join("same"), "before\n").unwrap();
        let delta = apply(
            dir.path(),
            "*** Update File: same\n*** Move to: ./same\n@@\n-before\n+after",
            "M ./same\n",
        );
        assert_eq!(
            fs::read_to_string(dir.path().join("same")).unwrap(),
            "after\n"
        );
        assert!(matches!(
            delta.changes()[0].change,
            AppliedPatchFileChange::Update {
                move_path: None,
                ..
            }
        ));
    }

    #[test]
    fn partial_failure_retains_overwritten_contents_and_change_order() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        fs::write(root.join("src"), "old\n").unwrap();
        fs::write(root.join("dest"), "lost\n").unwrap();
        let patch = wrap_patch(
            "*** Add File: src\n+first\n*** Update File: src\n*** Move to: dest\n@@\n-first\n+second\n*** Update File: missing\n@@\n-x\n+y",
        );
        let mut out = Vec::new();
        let failure = apply_patch(&patch, root, &mut out, &mut Vec::new()).unwrap_err();
        assert!(out.is_empty());
        assert!(failure.delta().is_exact());
        assert_eq!(
            failure.delta().changes(),
            &[
                AppliedPatchChange {
                    path: root.join("src"),
                    change: AppliedPatchFileChange::Add {
                        content: "first\n".into(),
                        overwritten_content: Some("old\n".into()),
                    }
                },
                AppliedPatchChange {
                    path: root.join("src"),
                    change: AppliedPatchFileChange::Update {
                        move_path: Some(root.join("dest")),
                        old_content: "first\n".into(),
                        overwritten_move_content: Some("lost\n".into()),
                        new_content: "second\n".into(),
                    }
                },
            ]
        );
    }
}
