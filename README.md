# apply-patch

A standalone Rust CLI for applying [OpenAI Codex](https://github.com/openai/codex) patches. Create, edit, move, or delete multiple files in one call. No Git repository, Codex installation, or API key required.

## Install

Download the archive for your system from [GitHub Releases](https://github.com/icixiooo/apply-patch/releases). Extract `apply_patch` (`apply_patch.exe` on Windows) to a directory on your `PATH`. Each release includes `SHA256SUMS` for verifying the archives.

To build from source with stable Rust:

```sh
cargo install --locked --git https://github.com/icixiooo/apply-patch
```

From a local checkout, use `cargo install --locked --path .` instead.

## Usage

Pass a UTF-8 patch on stdin or as a single argument. Try this in an empty directory:

```sh
printf 'Hello\n' > greeting.txt
apply_patch <<'PATCH'
*** Begin Patch
*** Update File: greeting.txt
*** Move to: docs/greeting.txt
@@
-Hello
+Hello, world!
*** Add File: docs/index.md
+See greeting.txt for an example.
*** End Patch
PATCH
```

```text
Success. Updated the following files:
A docs/index.md
M docs/greeting.txt
```

This is the Codex patch format, not the output of `git diff`. Relative paths resolve from the working directory. **The working directory is not a sandbox.** Patches can overwrite existing files and reach paths outside it.

The CLI prints a summary to stdout on success and diagnostics to stderr on failure. Exit codes are `0` for success, `1` for a patch or I/O error, and `2` for missing input or extra arguments. Changes are applied in order, without rollback. Check the files before retrying a failed patch.

## Optional change report

Editors and other integrations can request a JSON report without changing stdout or stderr. Set `APPLY_PATCH_REPORT_FD` to an open, writable file descriptor numbered 3 or higher. For example, in a POSIX shell:

```sh
APPLY_PATCH_REPORT_FD=3 apply_patch < changes.patch 3> report.json
```

The report lists changes in execution order, including changes made before a failure. For additions and deletions, `diff` contains the file text. For updates, it contains unified diff hunks; `move_path` gives the destination of a move when present. If `exact` is `false`, the report may omit changes.

```json
{"exact":true,"changes":[{"type":"add","path":"hello.txt","diff":"Hello\n"}]}
```

Reports can contain deleted text. If you use a pipe, drain it while the CLI runs. A missing report does not mean the patch failed; check the exit code.

## License

Original contributions and modifications are licensed under [MIT](LICENSE). Code from OpenAI Codex remains under Apache-2.0. See [NOTICE](NOTICE) for attribution and license terms.
