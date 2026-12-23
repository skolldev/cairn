//! Stands in for the app where git runs it as its credential helper, with tokens in a file beside
//! the index instead of the developer's keyring. Only tests use it, and it is never shipped.

// As the app is on Windows, so the tests prove that git reads the answer of a program that has no
// console.
#![cfg_attr(windows, windows_subsystem = "windows")]

#[path = "../tests/common/file_keyring.rs"]
mod file_keyring;

use std::process::ExitCode;

fn main() -> ExitCode {
    cairn_auth::helper_mode_with(std::env::args_os(), file_keyring::store)
        .unwrap_or(ExitCode::FAILURE)
}
