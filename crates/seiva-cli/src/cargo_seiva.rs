//! `cargo-seiva` — the architecture fitness-function lint as a cargo subcommand.
//!
//! Invoked as `cargo seiva lint` (cargo injects the bare subcommand name
//! `seiva` as the first argument) or directly as `cargo-seiva lint`. It scans
//! `modules/<name>/module.toml` under the given project root (default `.`) and
//! enforces the Clean-Architecture layer rule, the zero-trust contract check,
//! data-layer neutrality and the tenant-scope policy — the same library the
//! `seiva lint` CLI command calls.

#![forbid(unsafe_code)]

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

fn main() -> ExitCode {
    let mut args = std::env::args().skip(1).peekable();
    // When run as `cargo seiva …`, cargo passes the subcommand name `seiva` as
    // the first argument — drop exactly one leading occurrence.
    if args.peek().map(String::as_str) == Some("seiva") {
        args.next();
    }
    // An optional `lint` verb (the only command today) and an optional root.
    if args.peek().map(String::as_str) == Some("lint") {
        args.next();
    }
    let Some(root) = root(args.next().map(PathBuf::from)) else {
        eprintln!(
            "cargo seiva: no seiva.toml here, nor in a parent directory — nothing was checked."
        );
        return ExitCode::FAILURE;
    };
    lint(&root)
}

/// The project to check: the one named, or the one around the current directory.
/// `None` when there is no project there, which must not read as a clean one.
fn root(named: Option<PathBuf>) -> Option<PathBuf> {
    match named {
        Some(dir) => {
            (dir.join("seiva.toml").is_file() || dir.join("modules").is_dir()).then_some(dir)
        }
        None => seiva_cli::scaffold::find_project_root(&std::env::current_dir().ok()?),
    }
}

fn lint(root: &Path) -> ExitCode {
    match seiva_cli::lint::lint_project(root) {
        Ok(report) if report.modules_checked == 0 && report.is_clean() => {
            let _ = writeln!(
                std::io::stdout(),
                "cargo seiva: no modules found under ./modules (nothing to check)."
            );
            ExitCode::SUCCESS
        }
        Ok(report) if report.is_clean() => {
            let _ = writeln!(
                std::io::stdout(),
                "cargo seiva: contract check passed for {} module(s).",
                report.modules_checked
            );
            ExitCode::SUCCESS
        }
        Ok(report) => {
            eprintln!(
                "cargo seiva: {} contract violation(s) across {} module(s):",
                report.violations.len(),
                report.modules_checked
            );
            for violation in &report.violations {
                eprintln!(
                    "  [{}] {}: {}",
                    violation.rule, violation.module, violation.message
                );
            }
            ExitCode::FAILURE
        }
        Err(err) => {
            eprintln!("cargo seiva: {err}");
            ExitCode::FAILURE
        }
    }
}
