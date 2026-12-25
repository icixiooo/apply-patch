use apply_patch::{
    AppliedPatchFileChange, ApplyPatchError, ApplyPatchFileChange, ParseError, apply_patch,
    parse_patch, unified_diff_from_chunks, verify_apply_patch_args,
};
use std::fs;
use tempfile::tempdir;

#[test]
fn normalized_paths_are_used_for_io_but_not_for_the_summary() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    let cwd = root.join("work");
    fs::create_dir(&cwd).unwrap();
    let patch = "*** Begin Patch\n*** Add File: missing/.././new.txt\n+hello\n*** Delete File: ../unused/../old.txt\n*** End Patch";
    fs::write(root.join("old.txt"), "old\n").unwrap();

    let mut stdout = Vec::new();
    let delta = apply_patch(patch, &cwd, &mut stdout, &mut Vec::new()).unwrap();
    assert_eq!(delta.changes()[0].path, cwd.join("new.txt"));
    assert_eq!(delta.changes()[1].path, root.join("old.txt"));
    assert_eq!(fs::read_to_string(cwd.join("new.txt")).unwrap(), "hello\n");
    assert!(!root.join("old.txt").exists());
    assert!(!cwd.join("missing").exists());
    assert_eq!(
        String::from_utf8(stdout).unwrap(),
        "Success. Updated the following files:\nA missing/.././new.txt\nD ../unused/../old.txt\n"
    );
}

#[test]
fn standalone_diff_uses_lexical_source_path() {
    let dir = tempdir().unwrap();
    fs::write(dir.path().join("source"), "before\n").unwrap();
    let path = dir.path().join("missing/../source");
    let diff = unified_diff_from_chunks(&path, &[]).unwrap();
    assert_eq!(diff.original_content, "before\n");
    assert!(!dir.path().join("missing").exists());
}

#[test]
fn verify_detects_duplicate_paths_after_normalization() {
    let dir = tempdir().unwrap();
    let patch = "*** Begin Patch\n*** Add File: x\n+first\n*** Add File: missing/../x\n+second\n*** End Patch";
    let error = verify_apply_patch_args(parse_patch(patch).unwrap(), dir.path()).unwrap_err();
    assert!(
        matches!(error, ApplyPatchError::ParseError(ParseError::InvalidPatchError(message)) if message.contains("multiple operations target"))
    );
}

#[test]
fn preview_and_execution_agree_on_absolute_move_destination() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    let source = root.join("before.txt");
    let target = root.join("after.txt");
    let spelling = root.join("missing").join("..").join("after.txt");
    fs::write(&source, "before\n").unwrap();
    let patch = format!(
        "*** Begin Patch\n*** Update File: ./before.txt\n*** Move to: {}\n@@\n-before\n+after\n*** End Patch",
        spelling.display()
    );
    let cwd = root.join("unused").join("..");
    let action = verify_apply_patch_args(parse_patch(&patch).unwrap(), &cwd).unwrap();
    assert_eq!(action.cwd, root);
    assert!(
        matches!(&action.changes()[&source], ApplyPatchFileChange::Update { move_path: Some(path), .. } if path == &target)
    );
    assert!(!target.exists());
    let mut stdout = Vec::new();
    let delta = apply_patch(&patch, &cwd, &mut stdout, &mut Vec::new()).unwrap();
    assert_eq!(delta.changes()[0].path, source);
    assert!(
        matches!(&delta.changes()[0].change, AppliedPatchFileChange::Update { move_path: Some(path), .. } if path == &target)
    );
    assert_eq!(fs::read_to_string(target).unwrap(), "after\n");
    assert!(!source.exists());
    assert!(!root.join("missing").exists());
    assert_eq!(
        String::from_utf8(stdout).unwrap(),
        format!(
            "Success. Updated the following files:\nM {}\n",
            spelling.display()
        )
    );
}

#[cfg(unix)]
#[test]
fn parent_components_are_resolved_before_following_symlinks() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    fs::create_dir_all(root.join("nested/child")).unwrap();
    std::os::unix::fs::symlink("nested/child", root.join("alias")).unwrap();
    fs::write(root.join("config.txt"), "before\n").unwrap();
    fs::write(root.join("nested/config.txt"), "different\n").unwrap();
    let patch = "*** Begin Patch\n*** Update File: alias/../config.txt\n*** Move to: alias/../result.txt\n@@\n-before\n+after\n*** End Patch";
    let args = parse_patch(patch).unwrap();
    assert_eq!(args.hunks[0].resolve_path(root), root.join("config.txt"));
    let action = verify_apply_patch_args(args, root).unwrap();
    assert!(
        matches!(&action.changes()[&root.join("config.txt")], ApplyPatchFileChange::Update { move_path: Some(path), .. } if path == &root.join("result.txt"))
    );
    apply_patch(patch, root, &mut Vec::new(), &mut Vec::new()).unwrap();
    assert!(!root.join("config.txt").exists());
    assert_eq!(
        fs::read_to_string(root.join("result.txt")).unwrap(),
        "after\n"
    );
    assert_eq!(
        fs::read_to_string(root.join("nested/config.txt")).unwrap(),
        "different\n"
    );
    assert!(!root.join("nested/result.txt").exists());
    assert!(root.join("alias").is_symlink());
}
