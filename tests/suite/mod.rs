// Modified from OpenAI Codex for standalone use.

mod cli;
mod paths;
mod regular_file;
mod report;
mod scenarios;
#[cfg(not(target_os = "windows"))]
mod tool;
