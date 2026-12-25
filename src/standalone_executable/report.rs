//! Optional CLI report. Serialize committed operations, never a second preview
//! or a fresh read of files that may already have changed again.

use super::report_fd::ReportWriter;
use crate::{AppliedPatchDelta, AppliedPatchFileChange};
use serde::Serialize;
use similar::TextDiff;
use std::io::{BufWriter, Write};
use std::path::Path;

#[derive(Serialize)]
struct Report<'a> {
    exact: bool,
    changes: Vec<Change<'a>>,
}

// As in Codex's FileUpdateChange, adds and deletes carry the text itself.
// Only updates need a unified diff, with one line of context per hunk.
#[derive(Serialize)]
#[serde(tag = "type", rename_all = "lowercase")]
enum Change<'a> {
    Add {
        path: &'a Path,
        diff: &'a str,
    },
    Delete {
        path: &'a Path,
        diff: &'a str,
    },
    Update {
        path: &'a Path,
        #[serde(skip_serializing_if = "Option::is_none")]
        move_path: Option<&'a Path>,
        diff: String,
    },
}

fn update<'a>(path: &'a Path, move_path: Option<&'a Path>, old: &str, new: &str) -> Change<'a> {
    let diff = TextDiff::from_lines(old, new)
        .unified_diff()
        .context_radius(1)
        .to_string();
    Change::Update {
        path,
        move_path,
        diff,
    }
}

fn relative<'a>(path: &'a Path, cwd: &Path) -> &'a Path {
    path.strip_prefix(cwd).unwrap_or(path)
}

impl<'a> Report<'a> {
    fn from_delta(delta: &'a AppliedPatchDelta, cwd: &Path) -> Self {
        let mut changes = Vec::with_capacity(delta.changes().len());
        for entry in delta.changes() {
            let path = relative(&entry.path, cwd);
            match &entry.change {
                AppliedPatchFileChange::Add {
                    content,
                    overwritten_content,
                } => {
                    changes.push(match overwritten_content {
                        Some(old) => update(path, None, old, content),
                        None => Change::Add {
                            path,
                            diff: content,
                        },
                    });
                }
                AppliedPatchFileChange::Delete { content } => {
                    changes.push(Change::Delete {
                        path,
                        diff: content,
                    });
                }
                AppliedPatchFileChange::Update {
                    move_path,
                    old_content,
                    overwritten_move_content,
                    new_content,
                } => {
                    let dest = move_path.as_deref().map(|p| relative(p, cwd));
                    if let (Some(dest), Some(old)) = (dest, overwritten_move_content) {
                        // A rename diff alone would hide the overwritten destination.
                        changes.push(Change::Delete {
                            path,
                            diff: old_content,
                        });
                        changes.push(update(dest, None, old, new_content));
                    } else {
                        changes.push(update(path, dest, old_content, new_content));
                    }
                }
            }
        }
        Self {
            exact: delta.is_exact(),
            changes,
        }
    }
}

pub(super) fn emit(delta: &AppliedPatchDelta, cwd: &Path) {
    let Some(fd) = ReportWriter::from_env() else {
        return;
    };
    // The patch is already committed. Never turn a disconnected reader or
    // serialization error into a failed patch that a caller might retry.
    let mut writer = BufWriter::new(fd);
    if serde_json::to_writer(&mut writer, &Report::from_delta(delta, cwd)).is_ok() {
        let _ = writer.flush();
    }
}
