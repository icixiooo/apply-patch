// Modified from OpenAI Codex for standalone use.

//! Verify a parsed patch against the local filesystem without applying it.

use crate::{
    ApplyPatchAction, ApplyPatchArgs, ApplyPatchError, ApplyPatchFileChange, Hunk, IoError,
    ParseError, patch_path, regular_file, unified_diff_from_chunks,
};
use std::collections::HashMap;
use std::path::Path;

/// Compute the intended changes relative to `cwd`. This is a preview, not a
/// guarantee that a later write will succeed. The CLI applies hunks in order
/// without this separate verification step.
pub fn verify_apply_patch_args(
    args: ApplyPatchArgs,
    cwd: &Path,
) -> Result<ApplyPatchAction, ApplyPatchError> {
    let cwd = patch_path::absolute(cwd)?;
    let mut changes = HashMap::new();
    for hunk in args.hunks {
        let (path, move_path) = hunk.resolve_paths(&cwd)?;
        if changes.contains_key(&path) {
            return Err(ParseError::InvalidPatchError(format!(
                "multiple operations target {}",
                path.display()
            ))
            .into());
        }
        let change = match hunk {
            Hunk::AddFile { contents, .. } => {
                check_destination(&path)?;
                ApplyPatchFileChange::Add { content: contents }
            }
            Hunk::DeleteFile { .. } => {
                let content = regular_file::read_to_string(&path).map_err(|source| IoError {
                    context: format!("Failed to read {}: {source}", path.display()),
                    source,
                })?;
                ApplyPatchFileChange::Delete { content }
            }
            Hunk::UpdateFile { chunks, .. } => {
                let update = unified_diff_from_chunks(&path, &chunks)?;
                if let Some(dest) = &move_path {
                    check_destination(dest)?;
                }
                ApplyPatchFileChange::Update {
                    unified_diff: update.unified_diff,
                    move_path,
                    new_content: update.content,
                }
            }
        };
        changes.insert(path, change);
    }
    Ok(ApplyPatchAction {
        changes,
        patch: args.patch,
        cwd,
    })
}

// A destination can be missing or contain non-UTF-8 data. Do not open it for writing.
fn check_destination(path: &Path) -> Result<(), IoError> {
    match regular_file::check_path(path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(source) => Err(IoError {
            context: format!("Invalid destination {}: {source}", path.display()),
            source,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parse_patch;
    use assert_matches::assert_matches;
    use pretty_assertions::assert_eq;
    use std::fs;
    use tempfile::tempdir;

    #[test]
    fn test_apply_patch_should_resolve_absolute_paths_in_cwd() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("source.txt");
        fs::write(&path, "before\n").unwrap();
        let patch =
            "*** Begin Patch\n*** Update File: source.txt\n@@\n-before\n+after\n*** End Patch";
        let action = verify_apply_patch_args(parse_patch(patch).unwrap(), dir.path()).unwrap();
        assert_eq!(action.cwd, dir.path());
        assert_eq!(action.patch, patch);
        assert_eq!(
            action.changes()[&path],
            ApplyPatchFileChange::Update {
                unified_diff: "@@ -1 +1 @@\n-before\n+after\n".into(),
                move_path: None,
                new_content: "after\n".into(),
            }
        );
        assert_eq!(fs::read_to_string(path).unwrap(), "before\n");
    }

    #[test]
    fn test_apply_patch_resolves_move_path_with_effective_cwd() {
        let dir = tempdir().unwrap();
        let cwd = dir.path().join("nested/alt");
        fs::create_dir_all(&cwd).unwrap();
        fs::write(cwd.join("old.txt"), "before\n").unwrap();
        let patch = "*** Begin Patch\n*** Update File: old.txt\n*** Move to: renamed.txt\n@@\n-before\n+after\n*** End Patch";
        let action = verify_apply_patch_args(parse_patch(patch).unwrap(), &cwd).unwrap();
        assert_matches!(&action.changes()[&cwd.join("old.txt")],
            ApplyPatchFileChange::Update { move_path: Some(path), .. } if path == &cwd.join("renamed.txt"));
        assert!(!cwd.join("renamed.txt").exists());
    }

    #[test]
    fn test_unreadable_destinations_still_verify() {
        let dir = tempdir().unwrap();
        fs::write(dir.path().join("binary.dat"), [0xff, 0xfe, 0xfd]).unwrap();
        fs::write(dir.path().join("source.txt"), "before\n").unwrap();
        for patch in [
            "*** Begin Patch\n*** Add File: binary.dat\n+text\n*** End Patch",
            "*** Begin Patch\n*** Update File: source.txt\n*** Move to: binary.dat\n@@\n-before\n+after\n*** End Patch",
        ] {
            verify_apply_patch_args(parse_patch(patch).unwrap(), dir.path()).unwrap();
        }
        assert_eq!(
            fs::read(dir.path().join("binary.dat")).unwrap(),
            [0xff, 0xfe, 0xfd]
        );
    }

    #[cfg(unix)]
    #[test]
    fn test_delete_symlink_still_verifies() {
        let dir = tempdir().unwrap();
        fs::write(dir.path().join("target.txt"), "target\n").unwrap();
        let link = dir.path().join("link.txt");
        std::os::unix::fs::symlink("target.txt", &link).unwrap();
        let patch = "*** Begin Patch\n*** Delete File: link.txt\n*** End Patch";
        let action = verify_apply_patch_args(parse_patch(patch).unwrap(), dir.path()).unwrap();
        assert_eq!(
            action.changes()[&link],
            ApplyPatchFileChange::Delete {
                content: "target\n".into()
            }
        );
        assert!(link.is_symlink());
    }

    #[test]
    fn verification_rejects_duplicate_targets_and_missing_context_without_writing() {
        let dir = tempdir().unwrap();
        fs::write(dir.path().join("existing"), "original\n").unwrap();
        for update in [
            "*** Add File: ./new\n+again",
            "*** Update File: existing\n@@\n-wrong\n+changed",
        ] {
            let patch =
                format!("*** Begin Patch\n*** Add File: new\n+first\n{update}\n*** End Patch");
            let err =
                verify_apply_patch_args(parse_patch(&patch).unwrap(), dir.path()).unwrap_err();
            assert_matches!(
                err,
                ApplyPatchError::ParseError(_) | ApplyPatchError::ComputeReplacements(_)
            );
            assert!(!dir.path().join("new").exists());
        }
    }
}
