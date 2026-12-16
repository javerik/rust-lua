//! Development tasks for rust-lua. Run them with `cargo xtask <task>`.

mod bench;
mod bench_jit;
mod ci;
mod coverage;
mod download;
mod junit;
mod lua_tests;

use std::path::{Path, PathBuf};
use std::process::ExitCode;

const USAGE: &str = "\
Usage: cargo xtask <task> [options]

Tasks:
  ci <check>  Run a CI check (fmt, clippy, no-std, test, qemu, semver) and write a
              JUnit report to target/junit/ (`cargo xtask ci --help`);
              `ci test --coverage` also reports code coverage
  lua-tests   Run the official Lua 5.5 test suite against the CLI
              (`cargo xtask lua-tests --help` for options)
  bench       Compare the speed of rust-lua with the reference Lua 5.5.1
              (`cargo xtask bench --help` for options)
  bench-jit   Compare hot-loop workloads in bench/jit/ against LuaJIT
              (`cargo xtask bench-jit --help` for options)
  bench-chart Draw the README's benchmark chart (docs/benchmarks.svg) from
              two `bench --json` reports (`cargo xtask bench-chart --help`)
  help        Show this message";

fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    match args.next().as_deref() {
        Some("ci") => exit_code("ci", ci::run(args.collect())),
        Some("lua-tests") => exit_code("lua-tests", lua_tests::run(args.collect())),
        Some("bench") => exit_code("bench", bench::run(args.collect())),
        Some("bench-jit") => exit_code("bench-jit", bench_jit::run(args.collect())),
        Some("bench-chart") => exit_code("bench-chart", bench::chart::run(args.collect())),
        Some("help" | "-h" | "--help") | None => {
            println!("{USAGE}");
            ExitCode::SUCCESS
        }
        Some(other) => {
            eprintln!("xtask: unknown task `{other}`\n\n{USAGE}");
            ExitCode::from(2)
        }
    }
}

fn exit_code(task: &str, result: Result<bool, String>) -> ExitCode {
    match result {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(err) => {
            eprintln!("xtask {task}: {err}");
            ExitCode::from(2)
        }
    }
}

/// The workspace root (the parent of this crate).
fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("xtask lives inside the workspace")
        .to_path_buf()
}

/// Cargo's target directory (`CARGO_TARGET_DIR`, relative to the root, or `target`).
fn target_dir(root: &Path) -> PathBuf {
    match std::env::var_os("CARGO_TARGET_DIR") {
        Some(dir) => root.join(dir),
        None => root.join("target"),
    }
}

/// Where pinned downloads (the Lua test suite, `cargo-nextest`) are cached:
/// `XTASK_CACHE_DIR` (relative to the root), or `.cache`.
///
/// This is deliberately outside `target/`: GitLab CI saves a job's cache only
/// on success by default, and the `lua-tests` job fails whenever the
/// interpreter does not pass the suite, so an archive under `target/` would be
/// downloaded again on every pipeline. CI caches `.cache/` with `when: always`.
fn cache_dir(root: &Path) -> PathBuf {
    match std::env::var_os("XTASK_CACHE_DIR") {
        Some(dir) => root.join(dir),
        None => root.join(".cache"),
    }
}
