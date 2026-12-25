use assert_cmd::Command;
use tempfile::tempdir;

const CLI: &str = env!("CARGO_BIN_EXE_apply_patch");
const ENV: &str = "APPLY_PATCH_REPORT_FD";
const ADD: &str = "*** Begin Patch\n*** Add File: new.txt\n+hello\n*** End Patch";
const SUMMARY: &str = "Success. Updated the following files:\nA new.txt\n";

#[test]
fn invalid_or_missing_report_descriptor_does_not_affect_the_cli() {
    for fd in ["", "bad", "-1", "0", "1", "2", "999999"] {
        let dir = tempdir().unwrap();
        Command::new(CLI)
            .current_dir(dir.path())
            .env(ENV, fd)
            .arg(ADD)
            .assert()
            .success()
            .stdout(SUMMARY)
            .stderr("");
    }
}

#[cfg(unix)]
mod unix {
    use super::*;
    use serde_json::{Value, json};
    use std::fs;
    use std::path::Path;

    fn command(cwd: &Path) -> Command {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "exec \"$1\" 3>report.json", "sh", CLI])
            .current_dir(cwd)
            .env(ENV, "3");
        cmd
    }

    fn report(cwd: &Path) -> Value {
        serde_json::from_slice(&fs::read(cwd.join("report.json")).unwrap()).unwrap()
    }

    #[test]
    fn report_is_opt_in_even_with_an_open_descriptor() {
        let dir = tempdir().unwrap();
        command(dir.path())
            .env_remove(ENV)
            .write_stdin(ADD)
            .assert()
            .success()
            .stdout(SUMMARY)
            .stderr("");
        assert!(fs::read(dir.path().join("report.json")).unwrap().is_empty());
    }

    #[test]
    fn report_preserves_operation_order_and_separates_text_from_diffs() {
        let dir = tempdir().unwrap();
        let cwd = dir.path();
        fs::write(cwd.join("old"), "a\nb\nc\nd\ne\n").unwrap();
        fs::write(cwd.join("gone"), "no final newline").unwrap();
        command(cwd)
            .write_stdin("*** Begin Patch\n*** Update File: old\n*** Move to: new\n@@\n-c\n+C\n*** Delete File: gone\n*** Add File: hello.txt\n+hello\n*** End Patch")
            .assert()
            .success()
            .stdout("Success. Updated the following files:\nA hello.txt\nM new\nD gone\n")
            .stderr("");
        assert_eq!(
            report(cwd),
            json!({"exact": true, "changes": [
                {"type":"update", "path":"old", "move_path":"new", "diff":"@@ -2,3 +2,3 @@\n b\n-c\n+C\n d\n"},
                {"type":"delete", "path":"gone", "diff":"no final newline"},
                {"type":"add", "path":"hello.txt", "diff":"hello\n"}
            ]})
        );
    }

    #[test]
    fn partial_failure_includes_overwritten_text_and_only_committed_operations() {
        let dir = tempdir().unwrap();
        let cwd = dir.path();
        fs::write(cwd.join("src"), "old\n").unwrap();
        fs::write(cwd.join("dest"), "lost\n").unwrap();
        command(cwd)
            .write_stdin("*** Begin Patch\n*** Add File: src\n+first\n*** Update File: src\n*** Move to: dest\n@@\n-first\n+second\n*** Update File: missing\n@@\n-x\n+y\n*** End Patch")
            .assert()
            .code(1)
            .stdout("");
        assert_eq!(
            report(cwd),
            json!({"exact": true, "changes": [
                {"type":"update", "path":"src", "diff":"@@ -1 +1 @@\n-old\n+first\n"},
                {"type":"delete", "path":"src", "diff":"first\n"},
                {"type":"update", "path":"dest", "diff":"@@ -1 +1 @@\n-lost\n+second\n"}
            ]})
        );
    }

    #[test]
    fn unrepresentable_deletion_is_inexact() {
        let dir = tempdir().unwrap();
        let cwd = dir.path();
        fs::write(cwd.join("binary"), [0xff]).unwrap();
        command(cwd)
            .write_stdin("*** Begin Patch\n*** Delete File: binary\n*** End Patch")
            .assert()
            .success()
            .stdout("Success. Updated the following files:\nD binary\n");
        assert_eq!(report(cwd), json!({"exact": false, "changes": []}));
    }
}
