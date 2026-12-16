//! `cargo xtask ci <check>`: runs one CI check and always writes a JUnit report
//! to `target/junit/<check>.xml`, so GitLab can show the results per test.
//!
//! The checked command's normal output still goes to the console. If the
//! command fails without producing any result (it could not start, the build
//! broke, ...), the report holds one failing test case with its output.

use std::collections::BTreeSet;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::coverage;
use crate::download;
use crate::junit::{Case, Outcome, Suite, strip_ansi};
use crate::{cache_dir, target_dir, workspace_root};

/// Pinned cargo-nextest release, used on x86_64 Linux (the CI runners).
const NEXTEST_VERSION: &str = "0.9.148";
const NEXTEST_URL: &str = "https://github.com/nextest-rs/nextest/releases/download/\
    cargo-nextest-0.9.148/cargo-nextest-0.9.148-x86_64-unknown-linux-musl.tar.gz";
/// SHA-256 of the archive, as published with the release.
const NEXTEST_SHA256: &str = "bf92cb81450872d960ffa13857a83084d557ec0cdc141663d263bb23ef756f97";

/// Pinned cargo-semver-checks release, used on x86_64 Linux (the CI runners).
const SEMVER_CHECKS_VERSION: &str = "0.51.0";
const SEMVER_CHECKS_URL: &str = "https://github.com/obi1kenobi/cargo-semver-checks/releases/\
    download/v0.51.0/cargo-semver-checks-x86_64-unknown-linux-musl.tar.gz";
/// SHA-256 of the archive, as published with the release.
const SEMVER_CHECKS_SHA256: &str =
    "396c8508d973c83de52660943a057e971b586f7511c3ba695762373452b43d5b";

const USAGE: &str = "\
Usage: cargo xtask ci <check> [--coverage | --package <name>]

Runs one CI check and writes a JUnit report to target/junit/<check>.xml (also
when the check fails). Exits with status 1 if the check fails.

Checks:
  fmt      cargo fmt --check: one test case per unformatted file
  clippy   cargo clippy (all targets, -D warnings): one test case per diagnostic
           and one per clean crate target; then again with the `opcode-stats`
           feature (target/junit/clippy-opcode-stats.xml) and with `jit`
           (target/junit/clippy-jit.xml)
  no-std   cargo build -p rust-lua --no-default-features: the minimal set,
           each standard library alone (`lib-*`), `libs,compiler`, `jit`, and
           `opcode-stats`, on the host and on bare-metal 32-bit targets:
           `riscv32imc-unknown-none-elf` (the ESP32-C3, which has no atomic
           instructions), `riscv32imac-unknown-none-elf` and
           `thumbv7em-none-eabihf` (needs `rustup target add` for each); also
           `rust-lua-cli` without default features, so without `tui`
           (target/junit/cli-no-default-features.xml)
  test     cargo nextest (JUnit from nextest, target/junit/test.xml),
           cargo test --doc (one test case per doctest, target/junit/doctest.xml)
           the opcode-stats tests, doctests and the recursion-depth tests
           with that feature on (target/junit/opcode-stats.xml), and the
           recursion-depth, Rust-to-Lua call, in-place built-in, metamethod
           and protected call frame, and performance regression tests in a
           release build, which runs the threaded interpreter
           (target/junit/release.xml); all library tests with
           `jit`, including the random hot-loop differential subset
           (target/junit/jit.xml), and the depth, hot-loop, Rust-to-Lua call,
           metamethod and protected call frame tests with `jit` in release
           (target/junit/release-jit.xml); the
           CLI's tests without default features (target/junit/cli-no-tui.xml)
  qemu     build `examples/qemu-riscv32` for `riscv32imc-unknown-none-elf`
           and run it under `qemu-system-riscv32` with a timeout
           (target/junit/qemu.xml); first updates the `rust-lua` entry of
           the firmware's Cargo.lock when it lags the workspace version
  semver   pinned cargo-semver-checks on `rust-lua` against the latest release
           tag (target/junit/semver.xml)

Options:
  --coverage (test only)  run the tests under a pinned cargo-llvm-cov and write
           target/coverage/cobertura.xml and target/coverage/lcov.info, then
           print the total line coverage and fail below the 95% minimum
  --package <rust-lua|rust-lua-cli> (test only)  only that package's runs: the
           library and the CLI need different minimum Rust versions, so each
           MSRV job tests its own package";

const CHECKS: &[&str] = &["fmt", "clippy", "no-std", "test", "qemu", "semver"];

/// Maximum wall-clock time allowed for the QEMU smoke firmware run.
const QEMU_TIMEOUT: Duration = Duration::from_secs(60);

/// The QEMU smoke firmware: its own workspace, outside the root one, with its
/// own `Cargo.lock`.
const FIRMWARE_DIR: &str = "examples/qemu-riscv32";
/// The firmware's lock file, relative to the workspace root.
const FIRMWARE_LOCK: &str = "examples/qemu-riscv32/Cargo.lock";
/// Brings the firmware lock's `rust-lua` entry up to the workspace version,
/// run from the workspace root.
const FIRMWARE_LOCK_REFRESH: [&str; 5] = [
    "update",
    "-p",
    "rust-lua",
    "--manifest-path",
    "examples/qemu-riscv32/Cargo.toml",
];

/// The library's opt-in opcode histogram, enabled through the CLI so the
/// whole workspace sees it. Off by default; the checks build it on top.
const OPCODE_STATS: &str = "rust-lua-cli/opcode-stats";
/// The opt-in hot-loop tier (#122), enabled through the CLI so both crates build with it.
const JIT: &str = "rust-lua-cli/jit";

/// The ESP32-C3's target: bare-metal RISC-V without atomic instructions
/// (`target_has_atomic` unset), so it compiles the `portable-atomic` fallback
/// of `crates/rust-lua/src/atomics.rs`.
const RISCV32IMC: &str = "riscv32imc-unknown-none-elf";

/// Bare-metal RISC-V with atomic instructions (for example ESP32-C6 / RP2350
/// Hazard3): exercises the standard `core::sync::atomic` path on 32-bit RISC-V.
const RISCV32IMAC: &str = "riscv32imac-unknown-none-elf";

/// ARM Cortex-M4F / Cortex-M7F bare-metal target with hardware floating point
/// and 32-bit atomics.
const THUMBV7EM: &str = "thumbv7em-none-eabihf";

/// Targets built by `cargo xtask ci no-std`: `(report prefix, --target)`.
const NO_STD_TARGETS: &[(&str, Option<&str>)] = &[
    ("no-std", None),
    ("no-std-riscv32imc", Some(RISCV32IMC)),
    ("no-std-riscv32imac", Some(RISCV32IMAC)),
    ("no-std-thumbv7em", Some(THUMBV7EM)),
];

/// Feature combinations built by `cargo xtask ci no-std` on both the host and
/// [`RISCV32IMC`]: `(report suffix, --features argument)`.
const NO_STD_FEATURE_SETS: &[(&str, Option<&str>)] = &[
    ("", None),
    ("lib-package", Some("lib-package")),
    ("lib-coroutine", Some("lib-coroutine")),
    ("lib-string", Some("lib-string")),
    ("lib-table", Some("lib-table")),
    ("lib-math", Some("lib-math")),
    ("lib-utf8", Some("lib-utf8")),
    ("lib-debug", Some("lib-debug")),
    ("libs-compiler", Some("libs,compiler")),
    ("jit", Some("jit")),
    ("opcode-stats", Some("opcode-stats")),
];

/// The packages `ci test --package` accepts. They have different minimum Rust
/// versions (`rust-version`), so each MSRV job tests one of them (#65).
const TEST_PACKAGES: &[&str] = &["rust-lua", "rust-lua-cli"];

/// What a command line asked for.
#[derive(Debug, PartialEq)]
struct Options {
    check: String,
    /// Run the `test` check under `cargo llvm-cov`.
    coverage: bool,
    /// Run only this package's part of the `test` check.
    package: Option<String>,
}

impl Options {
    fn parse(args: &[String]) -> Result<Options, String> {
        let failure = || format!("expected one check\n\n{USAGE}");
        let (check, rest) = match args {
            [check, rest @ ..] => (check, rest),
            [] => return Err(failure()),
        };
        if !CHECKS.contains(&check.as_str()) {
            return Err(failure());
        }
        let mut options = Options {
            check: check.clone(),
            coverage: false,
            package: None,
        };
        match rest {
            [] => {}
            [flag] if flag == "--coverage" && check == "test" => options.coverage = true,
            [flag, package]
                if flag == "--package"
                    && check == "test"
                    && TEST_PACKAGES.contains(&package.as_str()) =>
            {
                options.package = Some(package.clone());
            }
            _ => return Err(failure()),
        }
        Ok(options)
    }
}

/// Runs the task. Returns `Ok(true)` if the check passed.
pub fn run(args: Vec<String>) -> Result<bool, String> {
    if matches!(args.as_slice(), [flag] if flag == "-h" || flag == "--help") {
        println!("{USAGE}");
        return Ok(true);
    }
    let options = Options::parse(&args)?;
    let root = workspace_root();
    let junit_dir = target_dir(&root).join("junit");

    let reports: Vec<(String, Report)> = match options.check.as_str() {
        "fmt" => vec![("fmt".to_string(), fmt(&root))],
        "clippy" => {
            let clippy = |check: &str, features: &[&str]| {
                let mut args = vec!["clippy", "--workspace", "--all-targets"];
                args.extend_from_slice(features);
                args.extend(["--locked", "--message-format=json", "--", "-D", "warnings"]);
                cargo_json(&root, check, &args)
            };
            vec![
                ("clippy".to_string(), clippy("clippy", &[])),
                (
                    "clippy-opcode-stats".to_string(),
                    clippy("clippy-opcode-stats", &["--features", OPCODE_STATS]),
                ),
                // `opcode-stats` turns the hot-loop tier off, so lint it on its own (#126).
                (
                    "clippy-jit".to_string(),
                    clippy("clippy-jit", &["--features", JIT]),
                ),
            ]
        }
        "no-std" => {
            let mut reports = Vec::new();
            for &(prefix, target) in NO_STD_TARGETS {
                for &(suffix, feature_list) in NO_STD_FEATURE_SETS {
                    let check = if suffix.is_empty() {
                        prefix.to_string()
                    } else {
                        format!("{prefix}-{suffix}")
                    };
                    let features: Vec<&str> = match feature_list {
                        Some(list) => vec!["--features", list],
                        None => Vec::new(),
                    };
                    let args = no_std_args(target, &features);
                    let args: Vec<&str> = args.iter().map(String::as_str).collect();
                    let report = cargo_json(&root, &check, &args);
                    reports.push((check, report));
                }
            }
            // Not `no_std`, but a build without default features too: the CLI
            // without `tui` must keep building (#65).
            let check = "cli-no-default-features";
            let args = [
                "build",
                "-p",
                "rust-lua-cli",
                "--no-default-features",
                "--locked",
                "--message-format=json",
            ];
            reports.push((check.to_string(), cargo_json(&root, check, &args)));
            reports
        }
        "test" => {
            let package = options.package.as_deref();
            let nextest = nextest(
                &root,
                &junit_dir.join("test.xml"),
                package,
                options.coverage,
            );
            let mut reports = vec![("test".to_string(), nextest)];
            for (name, args) in test_runs(package) {
                let args: Vec<&str> = args.iter().map(String::as_str).collect();
                reports.push((name.to_string(), libtest(&root, name, &args)));
            }
            reports
        }
        "qemu" => vec![("qemu".to_string(), qemu(&root))],
        "semver" => vec![("semver".to_string(), semver(&root))],
        _ => unreachable!("parsed above"),
    };

    let mut ok = true;
    for (name, report) in reports {
        let path = junit_dir.join(format!("{name}.xml"));
        match report {
            // nextest wrote its own report.
            Report::Written { passed } => ok &= passed,
            Report::Suite(suite) => {
                ok &= suite.failures() == 0;
                suite.write(&path)?;
            }
        }
        println!("JUnit report: {}", path.display());
    }
    Ok(ok)
}

enum Report {
    /// A report to write.
    Suite(Suite),
    /// The tool already wrote the report.
    Written { passed: bool },
}

/// Output of a finished command.
pub(crate) struct Run {
    pub(crate) success: bool,
    pub(crate) stdout: String,
    pub(crate) stderr: String,
    elapsed: Duration,
}

impl Run {
    /// Combined output, for failure details.
    pub(crate) fn output(&self) -> String {
        format!("{}{}", self.stdout, self.stderr)
    }
}

/// Runs a command with colours off, captures its output and echoes it.
pub(crate) fn run_command(cmd: &mut Command, echo_stdout: bool) -> Result<Run, String> {
    cmd.env("CARGO_TERM_COLOR", "never");
    let start = Instant::now();
    let out = cmd
        .output()
        .map_err(|e| format!("cannot run {:?}: {e}", cmd.get_program()))?;
    let run = Run {
        success: out.status.success(),
        stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        elapsed: start.elapsed(),
    };
    if echo_stdout {
        print!("{}", run.stdout);
    }
    eprint!("{}", run.stderr);
    Ok(run)
}

fn cargo(root: &Path) -> Command {
    let mut cmd = Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()));
    cmd.current_dir(root);
    cmd
}

/// The arguments of one `no-std` build: the library without default features,
/// for `target` when given (the host otherwise), plus `features`.
fn no_std_args(target: Option<&str>, features: &[&str]) -> Vec<String> {
    let mut args: Vec<String> = ["build", "-p", "rust-lua", "--no-default-features"]
        .map(String::from)
        .to_vec();
    if let Some(target) = target {
        args.push("--target".to_string());
        args.push(target.to_string());
    }
    args.extend(features.iter().map(|feature| (*feature).to_string()));
    args.extend(["--locked", "--message-format=json"].map(String::from));
    args
}

fn command_line(program: &str, args: &[&str]) -> String {
    let mut line = program.to_string();
    for arg in args {
        line.push(' ');
        line.push_str(arg);
    }
    line
}

/// A suite for `check` with one failing case, for when the tool itself failed.
fn tool_failure(check: &str, what: &str, details: String) -> Suite {
    let mut suite = Suite::new(check);
    suite.push(Case::failed(check, what, format!("{what} failed"), details));
    suite
}

/// Makes sure a suite reflects the command status: a failed command without
/// failing cases gets one, and an empty suite of a passing command gets a
/// passing case.
fn finish(mut suite: Suite, check: &str, what: &str, run: &Run) -> Suite {
    if !run.success && suite.failures() == 0 {
        suite.push(
            Case::failed(
                check,
                what,
                format!("{what} failed"),
                strip_ansi(&run.output()),
            )
            .with_time(run.elapsed),
        );
    } else if run.success && suite.cases.is_empty() {
        suite.push(Case::passed(check, what).with_time(run.elapsed));
    }
    suite
}

// ---------------------------------------------------------------------------
// fmt

fn fmt(root: &Path) -> Report {
    let args = ["fmt", "--all", "--check", "--", "--color", "never"];
    let what = command_line("cargo", &args);
    let run = match run_command(cargo(root).args(args), true) {
        Ok(run) => run,
        Err(e) => return Report::Suite(tool_failure("fmt", &what, e)),
    };
    let mut suite = Suite::new("fmt");
    for (file, diff) in parse_fmt_diffs(&run.stdout, root) {
        suite.push(Case::failed(
            "fmt",
            &file,
            format!("{file} is not formatted"),
            diff,
        ));
    }
    Report::Suite(finish(suite, "fmt", &what, &run))
}

/// Groups rustfmt `--check` output (`Diff in <file>:<line>:` blocks) by file.
/// File names are made relative to `root`.
fn parse_fmt_diffs(stdout: &str, root: &Path) -> Vec<(String, String)> {
    let mut files: Vec<(String, String)> = Vec::new();
    for line in stdout.lines() {
        if let Some(rest) = line.strip_prefix("Diff in ") {
            // `<file>:<line>:`, or the older `<file> at line <line>:`.
            let rest = rest.trim_end_matches(':');
            let file = match rest.rsplit_once(':') {
                Some((file, line)) if line.chars().all(|c| c.is_ascii_digit()) => file,
                _ => rest.split(" at line ").next().unwrap_or(rest),
            };
            let file = Path::new(file)
                .strip_prefix(root)
                .map(|p| p.display().to_string())
                .unwrap_or_else(|_| file.to_string());
            if files.last().is_none_or(|(last, _)| *last != file) {
                files.push((file, String::new()));
            }
            files.last_mut().unwrap().1.push_str(&format!("{line}\n"));
        } else if let Some((_, diff)) = files.last_mut() {
            diff.push_str(line);
            diff.push('\n');
        }
    }
    files
}

// ---------------------------------------------------------------------------
// clippy and builds: cargo --message-format=json

fn cargo_json(root: &Path, check: &str, args: &[&str]) -> Report {
    let what = command_line("cargo", args);
    let run = match run_command(cargo(root).args(args), false) {
        Ok(run) => run,
        Err(e) => return Report::Suite(tool_failure(check, &what, e)),
    };
    let parsed = parse_cargo_json(&run.stdout);
    // Show the diagnostics as cargo would without JSON.
    for diagnostic in &parsed.diagnostics {
        eprint!("{}", diagnostic.rendered);
    }
    let mut suite = Suite::new(check);
    for diagnostic in &parsed.diagnostics {
        let message = diagnostic.message.lines().next().unwrap_or_default();
        let mut name = String::new();
        if let Some(code) = &diagnostic.code {
            name.push_str(&format!("[{code}] "));
        }
        name.push_str(message);
        if let Some(location) = &diagnostic.location {
            name.push_str(&format!(" at {location}"));
        }
        suite.push(Case::failed(
            &diagnostic.target,
            name,
            format!("{}: {message}", diagnostic.level),
            &diagnostic.rendered,
        ));
    }
    let failed_targets: BTreeSet<&str> = parsed
        .diagnostics
        .iter()
        .map(|d| d.target.as_str())
        .collect();
    for target in &parsed.targets {
        if !failed_targets.contains(target.as_str()) {
            suite.push(Case::passed(target, check));
        }
    }
    Report::Suite(finish(suite, check, &what, &run))
}

#[derive(Debug, PartialEq)]
struct Diagnostic {
    /// The workspace target, for example `rust_lua (lib)`.
    target: String,
    level: String,
    code: Option<String>,
    message: String,
    /// `file:line:column` of the primary span.
    location: Option<String>,
    rendered: String,
}

#[derive(Debug, Default, PartialEq)]
struct CargoJson {
    /// Diagnostics of workspace targets, without duplicates.
    diagnostics: Vec<Diagnostic>,
    /// Workspace targets that were checked or built.
    targets: BTreeSet<String>,
}

/// Parses cargo's `--message-format=json` output, keeping workspace targets
/// only (dependencies come from the registry, workspace members from a path).
fn parse_cargo_json(stdout: &str) -> CargoJson {
    let mut parsed = CargoJson::default();
    let mut seen = BTreeSet::new();
    for line in stdout.lines() {
        let Ok(msg) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let local = msg["package_id"]
            .as_str()
            .is_some_and(|id| id.starts_with("path+file://") || id.contains("(path+file://"));
        if !local {
            continue;
        }
        let Some(target) = target_label(&msg) else {
            continue;
        };
        match msg["reason"].as_str() {
            Some("compiler-artifact") => {
                parsed.targets.insert(target);
            }
            Some("compiler-message") => {
                let m = &msg["message"];
                let level = m["level"].as_str().unwrap_or("error").to_string();
                let message = m["message"].as_str().unwrap_or_default().to_string();
                let spans = m["spans"].as_array().map(Vec::as_slice).unwrap_or_default();
                if !matches!(level.as_str(), "error" | "warning")
                    || (spans.is_empty() && is_summary(&message))
                {
                    continue;
                }
                let rendered = m["rendered"].as_str().unwrap_or(&message).to_string();
                // `--all-targets` reports the same diagnostic for a library
                // and its unit tests.
                if !seen.insert(rendered.clone()) {
                    continue;
                }
                let primary = spans
                    .iter()
                    .find(|s| s["is_primary"].as_bool() == Some(true))
                    .or(spans.first());
                let location = primary.map(|s| {
                    format!(
                        "{}:{}:{}",
                        s["file_name"].as_str().unwrap_or("?"),
                        s["line_start"].as_u64().unwrap_or(0),
                        s["column_start"].as_u64().unwrap_or(0)
                    )
                });
                parsed.targets.insert(target.clone());
                parsed.diagnostics.push(Diagnostic {
                    target,
                    level,
                    code: m["code"]["code"].as_str().map(str::to_string),
                    message,
                    location,
                    rendered,
                });
            }
            _ => {}
        }
    }
    parsed
}

/// `name (kind)` for a compiler message or artifact; `None` for build scripts.
fn target_label(msg: &Value) -> Option<String> {
    let target = &msg["target"];
    let name = target["name"].as_str()?;
    let kinds: Vec<&str> = target["kind"]
        .as_array()?
        .iter()
        .filter_map(Value::as_str)
        .collect();
    if kinds.contains(&"custom-build") {
        return None;
    }
    let mut label = format!("{name} ({}", kinds.join(", "));
    if msg["profile"]["test"].as_bool() == Some(true) {
        label.push_str(", test");
    }
    label.push(')');
    Some(label)
}

/// rustc's closing summaries, which are not diagnostics of their own.
fn is_summary(message: &str) -> bool {
    message.starts_with("aborting due to")
        || message.ends_with("warning emitted")
        || message.ends_with("warnings emitted")
}

// ---------------------------------------------------------------------------
// test: nextest and doctests

/// The cargo test runs of the `test` check after nextest: `(report name, arguments)`.
///
/// With `package` (`ci test --package`), only that package's runs: the library's on its
/// MSRV and the CLI's on its own, which is higher (#65).
fn test_runs(package: Option<&str>) -> Vec<(&'static str, Vec<String>)> {
    let library = package.is_none_or(|name| name == "rust-lua");
    let cli = package.is_none_or(|name| name == "rust-lua-cli");
    // The packages a run tests: the given one, else `all`.
    let select = |all: &[&str]| -> Vec<String> {
        match package {
            Some(name) => vec!["-p".to_string(), name.to_string()],
            None => all.iter().map(|arg| (*arg).to_string()).collect(),
        }
    };
    let strings =
        |args: &[&str]| -> Vec<String> { args.iter().map(|arg| (*arg).to_string()).collect() };
    let mut runs = Vec::new();
    // The CLI is a binary crate, without doctests.
    if library {
        let mut args = strings(&["test"]);
        args.extend(select(&["--workspace"]));
        args.extend(strings(&["--doc", "--locked", "--", "--color", "never"]));
        runs.push(("doctest", args));
    }
    // The histogram's own tests and doctests (named `*stats*` or `*opcode*`), and the
    // recursion limits, which must still fit a 2 MiB thread with the counting in `execute`.
    let mut args = strings(&["test"]);
    args.extend(select(&["-p", "rust-lua", "-p", "rust-lua-cli"]));
    args.push("--features".to_string());
    args.push(match package {
        Some(name) => format!("{name}/opcode-stats"),
        None => OPCODE_STATS.to_string(),
    });
    args.extend(strings(&[
        "--locked", "--", "--color", "never", "stats", "opcode", "depth",
    ]));
    runs.push(("opcode-stats", args));
    if library {
        // The direct-threaded interpreter (`vm/threaded.rs`) only exists without debug
        // assertions, so the debug runs above never execute it. Run in release the
        // recursion-depth tests, which include the constant-stack check of its slow paths
        // (#128), the tests of its entry for Lua functions called from Rust (#116), of the
        // built-ins it runs in place (#149), of the metamethods (#150) and protected calls
        // (#159) it runs as frames of its own, the coroutine tests, whose yields and resumes
        // it shortens (#161), and the performance regression tests, some of which overflow
        // the Rust stack only when a handler's tail call is lost in an optimized build (#152).
        runs.push((
            "release",
            strings(&[
                "test",
                "-p",
                "rust-lua",
                "--lib",
                "--release",
                "--locked",
                "--",
                "--color",
                "never",
                "depth",
                "rust_calls",
                "fast_fns",
                "metamethod_frames",
                "pcall_frames",
                "coroutine",
                "perf_regressions",
            ]),
        ));
        // Every library test with the hot-loop tier on (#126): the recursion-depth,
        // memory-limit and coroutine tests, and the fixed-seed random differential subset
        // in `hotloop_fuzz.rs`, which compares each program with the tier off and on.
        runs.push((
            "jit",
            strings(&[
                "test",
                "-p",
                "rust-lua",
                "--lib",
                "--features",
                "jit",
                "--locked",
                "--",
                "--color",
                "never",
            ]),
        ));
        // The hot-loop tier's backedge paths in the threaded interpreter, which only
        // exists in release builds, its entry for Lua functions called from Rust (#116),
        // the frames it pushes for metamethods (#150) and protected calls (#159), and its
        // yields and resumes (#161).
        runs.push((
            "release-jit",
            strings(&[
                "test",
                "-p",
                "rust-lua",
                "--lib",
                "--release",
                "--features",
                "jit",
                "--locked",
                "--",
                "--color",
                "never",
                "depth",
                "hotloop",
                "rust_calls",
                "metamethod_frames",
                "pcall_frames",
                "coroutine",
            ]),
        ));
    }
    if cli {
        // The CLI without its default features: `--tui` is then a usage error (#65).
        runs.push((
            "cli-no-tui",
            strings(&[
                "test",
                "-p",
                "rust-lua-cli",
                "--no-default-features",
                "--locked",
                "--",
                "--color",
                "never",
            ]),
        ));
    }
    runs
}

/// Runs the tests with cargo-nextest (profile `ci`, see `.config/nextest.toml`)
/// and moves its JUnit report to `report`: the workspace's tests, or `package`'s.
/// With `coverage` (always the whole workspace), the run goes through
/// `cargo llvm-cov`, also writes `target/coverage/{cobertura.xml,lcov.info}`,
/// prints the total line coverage and fails the check when it is below
/// [`coverage::MIN_COVERAGE`].
fn nextest(root: &Path, report: &Path, package: Option<&str>, coverage: bool) -> Report {
    let written = target_dir(root).join("nextest/ci/junit.xml");
    let _ = fs::remove_file(&written);
    if coverage {
        return nextest_covered(root, report, &written);
    }

    let mut args = vec!["nextest", "run"];
    match package {
        Some(name) => args.extend(["-p", name]),
        None => args.push("--workspace"),
    }
    args.extend(["--profile", "ci", "--locked"]);
    let what = command_line("cargo", &args);
    let mut cmd = match nextest_command(root) {
        Ok(cmd) => cmd,
        Err(e) => return Report::Suite(tool_failure("test", &what, e)),
    };
    let outcome = match run_command(cmd.args(args), true) {
        Ok(run) => run,
        Err(e) => return Report::Suite(tool_failure("test", &what, e)),
    };
    let passed = outcome.success;
    test_report(outcome, &written, report, &what, passed)
}

/// The `test` check under `cargo llvm-cov`: the same nextest profile, plus the
/// Cobertura and lcov reports in `target/coverage/`.
///
/// The reports are written before the coverage gate is checked, so a run below
/// [`coverage::MIN_COVERAGE`] still produces them and the JUnit report.
fn nextest_covered(root: &Path, report: &Path, written: &Path) -> Report {
    let what = command_line("cargo", coverage::TEST_ARGS);

    // `target/` is cached in CI, and `--no-report` keeps the profiles of earlier
    // runs, so drop them first, as cargo-llvm-cov does by default. A version
    // bump or rustc upgrade also triggers a full coverage-target clean so stale
    // binaries from an earlier version cannot dilute the report.
    if let Err(e) = coverage::clean_default(root) {
        return Report::Suite(tool_failure("test", &what, e));
    }

    let mut cmd = match coverage::command(root) {
        Ok(cmd) => cmd,
        Err(e) => return Report::Suite(tool_failure("test", &what, e)),
    };
    let outcome = match run_command(cmd.args(coverage::TEST_ARGS), true) {
        Ok(run) => run,
        Err(e) => return Report::Suite(tool_failure("test", &what, e)),
    };

    // The reports are generated after the run, so a failing test suite still
    // reports the coverage of the tests that ran.
    let mut passed = outcome.success;
    if written.exists() {
        match coverage::write_reports(root, &coverage::report_dir(root), false, None) {
            Ok(cobertura) => {
                if let Some(totals) = coverage::totals(&cobertura) {
                    // The exact line of GitLab's `coverage:` regex.
                    println!("{}", totals.summary());
                    if let Some(below) = totals.below_minimum() {
                        eprintln!("xtask ci test: {below}");
                        passed = false;
                    }
                }
            }
            Err(e) => {
                eprintln!("xtask ci test: {e}");
                passed = false;
            }
        }
    }
    test_report(outcome, written, report, &what, passed)
}

/// The result of a finished nextest run: nextest's JUnit report when it wrote
/// one, else a suite with the command's output (for example a build error).
fn test_report(outcome: Run, written: &Path, report: &Path, what: &str, passed: bool) -> Report {
    if !written.exists() {
        return Report::Suite(finish(Suite::new("test"), "test", what, &outcome));
    }
    if let Some(dir) = report.parent() {
        let _ = fs::create_dir_all(dir);
    }
    if let Err(e) = fs::rename(written, report) {
        return Report::Suite(tool_failure(
            "test",
            what,
            format!("cannot move {}: {e}", written.display()),
        ));
    }
    Report::Written { passed }
}

/// Makes sure the pinned cargo-nextest is unpacked into `target/tools/` and
/// returns its directory, or `None` on platforms without a pinned release.
pub(crate) fn pinned_nextest_dir(root: &Path) -> Result<Option<PathBuf>, String> {
    if !cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        return Ok(None);
    }
    let dir = target_dir(root)
        .join("tools")
        .join(format!("nextest-{NEXTEST_VERSION}"));
    // The archive lives in the shared download cache, which CI keeps in a cache
    // entry that is saved even when a job fails (#53). As in
    // `coverage::tool_dir`, fetch it on every run so that entry never ends up
    // empty after `target/tools/` was restored from the build cache.
    let archive = cache_dir(root)
        .join("nextest")
        .join(format!("cargo-nextest-{NEXTEST_VERSION}.tar.gz"));
    download::fetch(NEXTEST_URL, NEXTEST_SHA256, &archive)?;
    if !dir.join("cargo-nextest").exists() {
        let file = fs::File::open(&archive)
            .map_err(|e| format!("cannot open {}: {e}", archive.display()))?;
        tar::Archive::new(flate2::read::GzDecoder::new(file))
            .unpack(&dir)
            .map_err(|e| format!("cannot unpack {}: {e}", archive.display()))?;
    }
    Ok(Some(dir))
}

/// `cargo-nextest`: the pinned release on x86_64 Linux, else whatever
/// `cargo nextest` finds.
fn nextest_command(root: &Path) -> Result<Command, String> {
    match pinned_nextest_dir(root)? {
        Some(dir) => {
            // Invoked directly, cargo-nextest expects `nextest` as its first
            // argument, like `cargo nextest`.
            let mut cmd = Command::new(dir.join("cargo-nextest"));
            cmd.current_dir(root);
            Ok(cmd)
        }
        None => Ok(cargo(root)),
    }
}

/// Runs `cargo <args>`, a `cargo test` whose libtest output becomes the
/// report of `check` (one test case per test).
fn libtest(root: &Path, check: &str, args: &[&str]) -> Report {
    let what = command_line("cargo", args);
    let run = match run_command(cargo(root).args(args), true) {
        Ok(run) => run,
        Err(e) => return Report::Suite(tool_failure(check, &what, e)),
    };
    let mut suite = Suite::new(check);
    for case in parse_libtest(&run.stdout, check) {
        suite.push(case);
    }
    Report::Suite(finish(suite, check, &what, &run))
}

/// Parses libtest's human output (`test <name> ... ok|FAILED|ignored`), with
/// the `---- <name> stdout ----` sections as failure details.
fn parse_libtest(stdout: &str, classname: &str) -> Vec<Case> {
    let mut cases = Vec::new();
    let mut details: Vec<(String, String)> = Vec::new();
    let mut current: Option<usize> = None;
    for line in stdout.lines() {
        if let Some(name) = line
            .strip_prefix("---- ")
            .and_then(|rest| rest.strip_suffix(" stdout ----"))
        {
            details.push((name.to_string(), String::new()));
            current = Some(details.len() - 1);
            continue;
        }
        if line == "failures:" || line.starts_with("test result: ") {
            current = None;
        }
        if let Some(i) = current {
            details[i].1.push_str(line);
            details[i].1.push('\n');
            continue;
        }
        let Some(rest) = line.strip_prefix("test ") else {
            continue;
        };
        let Some((name, result)) = rest.rsplit_once(" ... ") else {
            continue;
        };
        let case = match result {
            "ok" => Case::passed(classname, name),
            "FAILED" => Case::failed(classname, name, "test failed", ""),
            r if r.starts_with("ignored") => {
                let reason = r.strip_prefix("ignored, ").unwrap_or("ignored");
                Case::skipped(classname, name, reason)
            }
            _ => continue,
        };
        cases.push(case);
    }
    for case in &mut cases {
        if let Outcome::Failed { details: text, .. } = &mut case.outcome {
            if let Some((_, found)) = details.iter().find(|(name, _)| *name == case.name) {
                *text = found.trim_end().to_string();
            }
        }
    }
    cases
}

// ---------------------------------------------------------------------------
// qemu: bare-metal riscv32imc smoke firmware under qemu-system-riscv32

/// Builds `examples/qemu-riscv32` in release mode and executes it under
/// `qemu-system-riscv32 -machine virt -bios none -nographic` with a timeout.
fn qemu(root: &Path) -> Report {
    if let Err(suite) = refresh_firmware_lock(root) {
        return Report::Suite(suite);
    }
    let firmware_dir = root.join(FIRMWARE_DIR);
    let firmware_target = target_dir(root).join("qemu-riscv32");
    let target_dir_arg = firmware_target.to_string_lossy().into_owned();
    let build_args = [
        "build",
        "--release",
        "--locked",
        "--target",
        RISCV32IMC,
        "--target-dir",
        &target_dir_arg,
    ];
    let build_what = command_line("cargo", &build_args);
    let mut build_cmd = cargo(&firmware_dir);
    build_cmd.args(build_args);
    let build_run = match run_command(&mut build_cmd, true) {
        Ok(run) => run,
        Err(e) => return Report::Suite(tool_failure("qemu", &build_what, e)),
    };
    if !build_run.success {
        let output = strip_ansi(&build_run.output());
        let mut suite = Suite::new("qemu");
        suite.push(
            Case::failed(
                "qemu",
                &build_what,
                firmware_build_failure(&build_what, &output),
                output,
            )
            .with_time(build_run.elapsed),
        );
        return Report::Suite(suite);
    }

    let elf = firmware_target
        .join(RISCV32IMC)
        .join("release/qemu-riscv32");
    let elf_arg = elf.to_string_lossy().into_owned();
    let qemu_args = [
        "-machine",
        "virt",
        "-bios",
        "none",
        "-nographic",
        "-kernel",
        &elf_arg,
    ];
    let qemu_what = command_line("qemu-system-riscv32", &qemu_args);

    let run = match run_with_timeout("qemu-system-riscv32", &qemu_args, root, QEMU_TIMEOUT) {
        Ok(run) => run,
        Err(e) => return Report::Suite(tool_failure("qemu", &qemu_what, e)),
    };
    print!("{}", run.stdout);
    eprint!("{}", run.stderr);

    let mut suite = parse_qemu_output(&run.stdout, &run.stderr, run.elapsed);
    if run.timed_out {
        suite.push(
            Case::failed(
                "qemu",
                "timeout",
                format!("QEMU timed out after {}s", QEMU_TIMEOUT.as_secs()),
                strip_ansi(&run.output()),
            )
            .with_time(run.elapsed),
        );
    } else if !run.success && suite.failures() == 0 {
        suite.push(
            Case::failed(
                "qemu",
                &qemu_what,
                format!("QEMU exited with failure ({})", run.exit_description),
                strip_ansi(&run.output()),
            )
            .with_time(run.elapsed),
        );
    }
    Report::Suite(suite)
}

/// Brings the `rust-lua` entry of the firmware's `Cargo.lock` up to the
/// workspace version before the `--locked` firmware build (#143).
///
/// The firmware is its own workspace, so a version bump updates the root
/// `Cargo.lock` but leaves the firmware's entry for its path dependency
/// behind, and cargo then refuses the `--locked` build. When the two versions
/// differ, `cargo update -p rust-lua` rewrites only that entry: the
/// third-party pins stay, and the `--locked` build still checks them. The file
/// is left updated so a local run can commit it. The update runs without
/// `--offline`, because a fresh cargo home (a CI runner) has no registry index
/// to resolve the locked packages from. When either version cannot be read,
/// nothing happens and the build reports the problem.
fn refresh_firmware_lock(root: &Path) -> Result<(), Suite> {
    let (Ok(manifest), Ok(lock)) = (
        fs::read_to_string(root.join("Cargo.toml")),
        fs::read_to_string(root.join(FIRMWARE_LOCK)),
    ) else {
        return Ok(());
    };
    let (Some(workspace), Some(locked)) = (
        workspace_version(&manifest),
        locked_version(&lock, "rust-lua"),
    ) else {
        return Ok(());
    };
    if workspace == locked {
        return Ok(());
    }
    eprintln!(
        "{FIRMWARE_LOCK} records rust-lua {locked}, the workspace is at {workspace}: updating it"
    );
    let what = command_line("cargo", &FIRMWARE_LOCK_REFRESH);
    let mut cmd = cargo(root);
    cmd.args(FIRMWARE_LOCK_REFRESH);
    let run = run_command(&mut cmd, true).map_err(|e| tool_failure("qemu", &what, e))?;
    if !run.success {
        return Err(finish(Suite::new("qemu"), "qemu", &what, &run));
    }
    eprintln!("note: updated {FIRMWARE_LOCK} to rust-lua {workspace}; commit it");
    Ok(())
}

/// The failure message of the firmware build. When cargo had to change the
/// firmware's lock file but `--locked` forbade it (for example after a change
/// to `rust-lua`'s own dependencies), it names the command that updates it.
fn firmware_build_failure(what: &str, output: &str) -> String {
    if output.contains("cannot update the lock file") {
        format!(
            "{what} failed: {FIRMWARE_LOCK} is out of date; run `{}` and commit it",
            command_line("cargo", &FIRMWARE_LOCK_REFRESH)
        )
    } else {
        format!("{what} failed")
    }
}

/// `[workspace.package] version` of the root `Cargo.toml`: the version every
/// workspace crate inherits, and the one `build:cli` checks a release tag
/// against.
fn workspace_version(manifest: &str) -> Option<&str> {
    let mut in_section = false;
    for line in manifest.lines().map(str::trim) {
        if line.starts_with('[') {
            in_section = line == "[workspace.package]";
        } else if in_section {
            if let Some(version) = toml_string(line, "version") {
                return Some(version);
            }
        }
    }
    None
}

/// The `version` that a `Cargo.lock` records for `package` (its first
/// `[[package]]` entry of that name).
fn locked_version<'a>(lock: &'a str, package: &str) -> Option<&'a str> {
    let mut in_package = false;
    for line in lock.lines().map(str::trim) {
        if line.starts_with('[') {
            in_package = false;
        } else if let Some(name) = toml_string(line, "name") {
            in_package = name == package;
        } else if in_package {
            if let Some(version) = toml_string(line, "version") {
                return Some(version);
            }
        }
    }
    None
}

/// The value of a `key = "value"` TOML line (trimmed), or `None` when the
/// line sets another key or a value that is not a basic string.
fn toml_string<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    let value = line
        .strip_prefix(key)?
        .trim_start()
        .strip_prefix('=')?
        .trim_start()
        .strip_prefix('"')?;
    value.find('"').map(|end| &value[..end])
}

struct TimedRun {
    success: bool,
    timed_out: bool,
    exit_description: String,
    stdout: String,
    stderr: String,
    elapsed: Duration,
}

impl TimedRun {
    fn output(&self) -> String {
        format!("{}{}", self.stdout, self.stderr)
    }
}

/// Spawns `program` with null stdin, piped stdout/stderr drained on helper
/// threads, and kills it if it does not finish within `timeout`.
fn run_with_timeout(
    program: &str,
    args: &[&str],
    cwd: &Path,
    timeout: Duration,
) -> Result<TimedRun, String> {
    let start = Instant::now();
    let mut child = Command::new(program)
        .current_dir(cwd)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("cannot run `{program}`: {e}"))?;

    let mut stdout_pipe = child.stdout.take().expect("piped stdout");
    let mut stderr_pipe = child.stderr.take().expect("piped stderr");
    let stdout_thread = thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stdout_pipe.read_to_end(&mut buf);
        buf
    });
    let stderr_thread = thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stderr_pipe.read_to_end(&mut buf);
        buf
    });

    let mut timed_out = false;
    let status = loop {
        if let Some(status) = child
            .try_wait()
            .map_err(|e| format!("cannot poll `{program}`: {e}"))?
        {
            break status;
        }
        if start.elapsed() >= timeout {
            timed_out = true;
            let _ = child.kill();
            break child
                .wait()
                .map_err(|e| format!("cannot wait for killed `{program}`: {e}"))?;
        }
        thread::sleep(Duration::from_millis(25));
    };

    let stdout_bytes = stdout_thread.join().unwrap_or_default();
    let stderr_bytes = stderr_thread.join().unwrap_or_default();

    Ok(TimedRun {
        success: !timed_out && status.success(),
        timed_out,
        exit_description: status.to_string(),
        stdout: String::from_utf8_lossy(&stdout_bytes).into_owned(),
        stderr: String::from_utf8_lossy(&stderr_bytes).into_owned(),
        elapsed: start.elapsed(),
    })
}

/// Parses structured `[qemu-riscv32]` UART lines into a JUnit [`Suite`].
fn parse_qemu_output(stdout: &str, stderr: &str, elapsed: Duration) -> Suite {
    let mut suite = Suite::new("qemu");
    let mut saw_summary = false;
    let mut summary_passed = 0usize;
    let mut summary_failed = 0usize;

    for raw in stdout.lines() {
        let line = raw.trim_end_matches('\r');
        let Some(rest) = line.strip_prefix("[qemu-riscv32] ") else {
            continue;
        };
        if let Some(name) = rest.strip_prefix("PASS ") {
            suite.push(Case::passed("qemu", name.trim()));
        } else if let Some(fail) = rest.strip_prefix("FAIL ") {
            let (name, reason) = fail
                .split_once(": ")
                .unwrap_or((fail.trim(), "firmware test failed"));
            suite.push(Case::failed("qemu", name.trim(), reason, line));
        } else if let Some(panic_msg) = rest.strip_prefix("PANIC: ") {
            suite.push(Case::failed(
                "qemu",
                "panic",
                panic_msg,
                format!("{stdout}{stderr}"),
            ));
        } else if let Some(summary) = rest.strip_prefix("SUMMARY ") {
            if let Some((passed_part, failed_part)) = summary.split_once(" passed, ") {
                if let (Ok(p), Ok(f)) = (
                    passed_part.trim().parse::<usize>(),
                    failed_part
                        .trim_end_matches(" failed")
                        .trim()
                        .parse::<usize>(),
                ) {
                    saw_summary = true;
                    summary_passed = p;
                    summary_failed = f;
                }
            }
        }
    }

    if !saw_summary {
        suite.push(
            Case::failed(
                "qemu",
                "summary",
                "firmware did not print a completion summary",
                strip_ansi(&format!("{stdout}{stderr}")),
            )
            .with_time(elapsed),
        );
    } else if (summary_passed == 0 || summary_failed != 0) && suite.failures() == 0 {
        suite.push(
            Case::failed(
                "qemu",
                "summary",
                format!(
                    "unexpected firmware summary: {summary_passed} passed, {summary_failed} failed"
                ),
                strip_ansi(&format!("{stdout}{stderr}")),
            )
            .with_time(elapsed),
        );
    }

    suite
}

// ---------------------------------------------------------------------------
// semver: pinned cargo-semver-checks against the latest release tag

/// Checks `rust-lua` for semver violations against the latest release tag.
fn semver(root: &Path) -> Report {
    let tag = match latest_release_tag(root) {
        Ok(tag) => tag,
        Err(e) => return Report::Suite(tool_failure("semver", "git tag --list", e)),
    };
    let args = [
        "semver-checks",
        "-p",
        "rust-lua",
        "--baseline-rev",
        &tag,
        "--color",
        "never",
    ];
    let what = command_line("cargo", &args);
    let mut cmd = match semver_checks_command(root) {
        Ok(cmd) => cmd,
        Err(e) => return Report::Suite(tool_failure("semver", &what, e)),
    };
    let run = match run_command(cmd.args(args), true) {
        Ok(run) => run,
        Err(e) => return Report::Suite(tool_failure("semver", &what, e)),
    };
    let mut suite = Suite::new("semver");
    let mut cases = parse_semver_failures(&strip_ansi(&run.stdout));
    if cases.is_empty() {
        cases = parse_semver_failures(&strip_ansi(&run.stderr));
    }
    for case in cases {
        suite.push(case);
    }
    Report::Suite(finish(suite, "semver", &what, &run))
}

/// Finds the highest semantic-version release tag (`vX.Y.Z` or `X.Y.Z`) in `root`.
fn latest_release_tag(root: &Path) -> Result<String, String> {
    let out = Command::new("git")
        .current_dir(root)
        .args(["tag", "--list"])
        .output()
        .map_err(|e| format!("cannot run git tag --list: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "git tag --list failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    let stdout = String::from_utf8_lossy(&out.stdout);
    select_latest_release_tag(&stdout).ok_or_else(|| {
        "no release tag found (expected a vX.Y.Z tag; fetch tags or set GIT_DEPTH=0)".to_string()
    })
}

/// Picks the highest semantic version tag (`vX.Y.Z` or `X.Y.Z`) from `git tag --list` output.
fn select_latest_release_tag(tags: &str) -> Option<String> {
    let mut best: Option<((u64, u64, u64, bool), String)> = None;
    for line in tags.lines() {
        let tag = line.trim();
        let Some(version) = parse_release_tag(tag) else {
            continue;
        };
        let key = (version.0, version.1, version.2, tag.starts_with('v'));
        if best.as_ref().is_none_or(|(best_key, _)| key > *best_key) {
            best = Some((key, tag.to_string()));
        }
    }
    best.map(|(_, tag)| tag)
}

/// Parses `vX.Y.Z` or `X.Y.Z` into `(major, minor, patch)`.
fn parse_release_tag(tag: &str) -> Option<(u64, u64, u64)> {
    let rest = tag.strip_prefix('v').unwrap_or(tag);
    let mut parts = rest.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let patch = parts.next()?.parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

/// Makes sure the pinned cargo-semver-checks is unpacked into `target/tools/`
/// and returns its directory, or `None` on platforms without a pinned release.
fn pinned_semver_checks_dir(root: &Path) -> Result<Option<PathBuf>, String> {
    if !cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        return Ok(None);
    }
    let dir = target_dir(root)
        .join("tools")
        .join(format!("cargo-semver-checks-{SEMVER_CHECKS_VERSION}"));
    // Keep `.cache/` populated on every run, matching `pinned_nextest_dir` and
    // `coverage::tool_dir` (#53, #110).
    let archive = cache_dir(root).join("semver-checks").join(format!(
        "cargo-semver-checks-{SEMVER_CHECKS_VERSION}.tar.gz"
    ));
    download::fetch(SEMVER_CHECKS_URL, SEMVER_CHECKS_SHA256, &archive)?;
    if !dir.join("cargo-semver-checks").exists() {
        let file = fs::File::open(&archive)
            .map_err(|e| format!("cannot open {}: {e}", archive.display()))?;
        tar::Archive::new(flate2::read::GzDecoder::new(file))
            .unpack(&dir)
            .map_err(|e| format!("cannot unpack {}: {e}", archive.display()))?;
    }
    Ok(Some(dir))
}

/// `cargo-semver-checks`: the pinned release on x86_64 Linux, else whatever
/// `cargo semver-checks` finds.
fn semver_checks_command(root: &Path) -> Result<Command, String> {
    match pinned_semver_checks_dir(root)? {
        Some(dir) => {
            // Invoked directly, cargo-semver-checks expects `semver-checks` as
            // its first argument, like `cargo semver-checks`.
            let mut cmd = Command::new(dir.join("cargo-semver-checks"));
            cmd.current_dir(root);
            Ok(cmd)
        }
        None => Ok(cargo(root)),
    }
}

/// Parses `--- failure <lint>: <summary> ---` blocks from cargo-semver-checks output.
fn parse_semver_failures(output: &str) -> Vec<Case> {
    let mut blocks: Vec<(String, String, String)> = Vec::new();
    let mut in_block = false;
    for line in output.lines() {
        if let Some(rest) = line
            .strip_prefix("--- failure ")
            .and_then(|rest| rest.strip_suffix(" ---"))
        {
            let (lint, summary) = rest
                .split_once(": ")
                .map_or((rest, rest), |(lint, summary)| (lint, summary));
            blocks.push((lint.to_string(), summary.to_string(), format!("{line}\n")));
            in_block = true;
            continue;
        }
        if in_block {
            let trimmed = line.trim_start();
            if trimmed.starts_with("Summary ") || trimmed.starts_with("Finished ") {
                in_block = false;
                continue;
            }
            if let Some((_, _, details)) = blocks.last_mut() {
                details.push_str(line);
                details.push('\n');
            }
        }
    }
    blocks
        .into_iter()
        .map(|(lint, summary, details)| {
            Case::failed("semver", lint, summary, details.trim_end().to_string())
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|arg| arg.to_string()).collect()
    }

    #[test]
    fn options_parse_checks_and_the_coverage_flag() {
        assert_eq!(
            Options::parse(&args(&["test"])),
            Ok(Options {
                check: "test".to_string(),
                coverage: false,
                package: None,
            })
        );
        assert_eq!(
            Options::parse(&args(&["test", "--coverage"])),
            Ok(Options {
                check: "test".to_string(),
                coverage: true,
                package: None,
            })
        );
        assert_eq!(
            Options::parse(&args(&["qemu"])),
            Ok(Options {
                check: "qemu".to_string(),
                coverage: false,
                package: None,
            })
        );
        assert_eq!(
            Options::parse(&args(&["semver"])),
            Ok(Options {
                check: "semver".to_string(),
                coverage: false,
                package: None,
            })
        );
        // Only the test check covers code.
        assert!(Options::parse(&args(&["fmt", "--coverage"])).is_err());
        assert!(Options::parse(&args(&["qemu", "--coverage"])).is_err());
        assert!(Options::parse(&args(&["semver", "--coverage"])).is_err());
        assert!(Options::parse(&args(&["test", "--coverage", "--coverage"])).is_err());
        assert!(Options::parse(&args(&["coverage"])).is_err());
        assert!(Options::parse(&[]).is_err());
    }

    #[test]
    fn options_parse_the_package_of_the_test_check() {
        assert_eq!(
            Options::parse(&args(&["test", "--package", "rust-lua-cli"])),
            Ok(Options {
                check: "test".to_string(),
                coverage: false,
                package: Some("rust-lua-cli".to_string()),
            })
        );
        assert!(Options::parse(&args(&["test", "--package", "rust-lua"])).is_ok());
        // Only the workspace's two crates, only for `test`, and not with coverage.
        assert!(Options::parse(&args(&["test", "--package", "xtask"])).is_err());
        assert!(Options::parse(&args(&["test", "--package"])).is_err());
        assert!(Options::parse(&args(&["clippy", "--package", "rust-lua"])).is_err());
        assert!(Options::parse(&args(&["test", "--coverage", "--package", "rust-lua"])).is_err());
    }

    #[test]
    fn test_runs_split_by_package() {
        let names = |package: Option<&str>| -> Vec<&str> {
            test_runs(package).iter().map(|(name, _)| *name).collect()
        };
        let library = ["doctest", "opcode-stats", "release", "jit", "release-jit"];
        assert_eq!(names(None), [&library[..], &["cli-no-tui"]].concat());
        assert_eq!(names(Some("rust-lua")), library);
        assert_eq!(names(Some("rust-lua-cli")), ["opcode-stats", "cli-no-tui"]);

        let args = |package: Option<&str>, name: &str| -> String {
            let runs = test_runs(package);
            let (_, args) = runs.iter().find(|(run, _)| *run == name).unwrap();
            args.join(" ")
        };
        assert_eq!(
            args(None, "doctest"),
            "test --workspace --doc --locked -- --color never"
        );
        assert_eq!(
            args(Some("rust-lua"), "doctest"),
            "test -p rust-lua --doc --locked -- --color never"
        );
        assert_eq!(
            args(None, "opcode-stats"),
            "test -p rust-lua -p rust-lua-cli --features rust-lua-cli/opcode-stats --locked \
             -- --color never stats opcode depth"
        );
        assert_eq!(
            args(Some("rust-lua"), "opcode-stats"),
            "test -p rust-lua --features rust-lua/opcode-stats --locked \
             -- --color never stats opcode depth"
        );
        assert_eq!(
            args(Some("rust-lua-cli"), "cli-no-tui"),
            "test -p rust-lua-cli --no-default-features --locked -- --color never"
        );
    }

    #[test]
    fn no_std_args_build_the_library_for_the_host_or_a_target() {
        assert_eq!(
            no_std_args(None, &[]),
            args(&[
                "build",
                "-p",
                "rust-lua",
                "--no-default-features",
                "--locked",
                "--message-format=json",
            ])
        );
        assert_eq!(
            no_std_args(Some(RISCV32IMC), &["--features", "opcode-stats"]),
            args(&[
                "build",
                "-p",
                "rust-lua",
                "--no-default-features",
                "--target",
                "riscv32imc-unknown-none-elf",
                "--features",
                "opcode-stats",
                "--locked",
                "--message-format=json",
            ])
        );
        let targets: Vec<Option<&str>> = NO_STD_TARGETS.iter().map(|&(_, t)| t).collect();
        for expected in [
            None,
            Some("riscv32imc-unknown-none-elf"),
            Some("riscv32imac-unknown-none-elf"),
            Some("thumbv7em-none-eabihf"),
        ] {
            assert!(
                targets.contains(&expected),
                "missing no-std target {expected:?}"
            );
        }
        let features: Vec<Option<&str>> = NO_STD_FEATURE_SETS.iter().map(|&(_, f)| f).collect();
        for expected in [
            None,
            Some("lib-package"),
            Some("lib-coroutine"),
            Some("lib-string"),
            Some("lib-table"),
            Some("lib-math"),
            Some("lib-utf8"),
            Some("lib-debug"),
            Some("libs,compiler"),
            Some("jit"),
            Some("opcode-stats"),
        ] {
            assert!(
                features.contains(&expected),
                "missing no-std feature set {expected:?}"
            );
        }
    }

    #[test]
    fn fmt_diffs_are_grouped_by_file() {
        let root = Path::new("/work");
        let out = "Diff in /work/src/a.rs:3:\n-x\n+y\nDiff in /work/src/a.rs:9:\n-p\n+q\n\
                   Diff in /work/src/b.rs at line 1:\n-m\n+n\n";
        let files = parse_fmt_diffs(out, root);
        assert_eq!(
            files,
            vec![
                (
                    "src/a.rs".to_string(),
                    "Diff in /work/src/a.rs:3:\n-x\n+y\nDiff in /work/src/a.rs:9:\n-p\n+q\n"
                        .to_string()
                ),
                (
                    "src/b.rs".to_string(),
                    "Diff in /work/src/b.rs at line 1:\n-m\n+n\n".to_string()
                ),
            ]
        );
        assert!(parse_fmt_diffs("", root).is_empty());
    }

    const LIB: &str = r#""package_id":"path+file:///work/crates/a#0.1.0","manifest_path":"/work/crates/a/Cargo.toml","target":{"kind":["lib"],"crate_types":["lib"],"name":"a","src_path":"/work/crates/a/src/lib.rs"}"#;
    const BIN: &str =
        r#""package_id":"path+file:///work/crates/b#0.1.0","target":{"kind":["bin"],"name":"b"}"#;
    const DEP: &str = r#""package_id":"registry+https://github.com/rust-lang/crates.io-index#sha2@0.10.9","target":{"kind":["lib"],"name":"sha2"}"#;

    fn message(target: &str, level: &str, text: &str, spans: &str, rendered: &str) -> String {
        let text = Value::from(text);
        let rendered = Value::from(rendered);
        format!(
            r#"{{"reason":"compiler-message",{target},"message":{{"level":"{level}","code":{{"code":"clippy::approx_constant"}},"message":{text},"spans":{spans},"rendered":{rendered}}}}}"#
        )
    }

    #[test]
    fn cargo_json_diagnostics_and_targets() {
        let span =
            r#"[{"file_name":"src/lib.rs","line_start":14,"column_start":17,"is_primary":true}]"#;
        let lines = [
            format!(
                r#"{{"reason":"compiler-artifact",{DEP},"profile":{{"test":false}},"fresh":true}}"#
            ),
            message(
                LIB,
                "error",
                "approximate PI",
                span,
                "error: approximate PI\n --> src/lib.rs:14\n",
            ),
            // The same diagnostic again, from the unit-test build.
            message(
                LIB,
                "error",
                "approximate PI",
                span,
                "error: approximate PI\n --> src/lib.rs:14\n",
            ),
            message(
                LIB,
                "error",
                "aborting due to 1 previous error",
                "[]",
                "error: aborting\n",
            ),
            message(LIB, "note", "a note", "[]", "note\n"),
            format!(
                r#"{{"reason":"compiler-artifact",{BIN},"profile":{{"test":true}},"fresh":false}}"#
            ),
            r#"{"reason":"build-finished","success":false}"#.to_string(),
            "not json".to_string(),
        ];
        let parsed = parse_cargo_json(&lines.join("\n"));
        assert_eq!(
            parsed.diagnostics,
            vec![Diagnostic {
                target: "a (lib)".to_string(),
                level: "error".to_string(),
                code: Some("clippy::approx_constant".to_string()),
                message: "approximate PI".to_string(),
                location: Some("src/lib.rs:14:17".to_string()),
                rendered: "error: approximate PI\n --> src/lib.rs:14\n".to_string(),
            }]
        );
        assert_eq!(
            parsed.targets,
            BTreeSet::from(["a (lib)".to_string(), "b (bin, test)".to_string()])
        );
    }

    #[test]
    fn libtest_output() {
        let out = "\nrunning 4 tests\n\
            test src/lib.rs - add (line 11) ... ignored\n\
            test src/lib.rs - add (line 3) ... ok\n\
            test src/lib.rs - add (line 7) ... FAILED\n\
            test src/lib.rs - sub (line 2) ... ignored, needs a network\n\
            \nfailures:\n\n---- src/lib.rs - add (line 7) stdout ----\n\
            Test executable failed (exit status: 101).\n\nassertion `left == right` failed\n\n\n\
            failures:\n    src/lib.rs - add (line 7)\n\n\
            test result: FAILED. 1 passed; 1 failed; 2 ignored; 0 measured; 0 filtered out\n";
        let cases = parse_libtest(out, "doctest");
        let summary: Vec<(&str, &Outcome)> = cases
            .iter()
            .map(|c| (c.name.as_str(), &c.outcome))
            .collect();
        assert_eq!(
            summary,
            vec![
                (
                    "src/lib.rs - add (line 11)",
                    &Outcome::Skipped {
                        message: "ignored".to_string()
                    }
                ),
                ("src/lib.rs - add (line 3)", &Outcome::Passed),
                (
                    "src/lib.rs - add (line 7)",
                    &Outcome::Failed {
                        message: "test failed".to_string(),
                        details: "Test executable failed (exit status: 101).\n\n\
                                  assertion `left == right` failed"
                            .to_string(),
                    }
                ),
                (
                    "src/lib.rs - sub (line 2)",
                    &Outcome::Skipped {
                        message: "needs a network".to_string()
                    }
                ),
            ]
        );
    }

    #[test]
    fn failed_command_without_cases_gets_one() {
        let run = Run {
            success: false,
            stdout: String::new(),
            stderr: "error: \x1b[1mlock file needs updating\x1b[0m\n".to_string(),
            elapsed: Duration::ZERO,
        };
        let suite = finish(Suite::new("clippy"), "clippy", "cargo clippy", &run);
        assert_eq!(suite.failures(), 1);
        assert_eq!(
            suite.cases[0].outcome,
            Outcome::Failed {
                message: "cargo clippy failed".to_string(),
                details: "error: lock file needs updating\n".to_string(),
            }
        );

        let ok = Run {
            success: true,
            ..run
        };
        let suite = finish(Suite::new("fmt"), "fmt", "cargo fmt", &ok);
        assert_eq!(suite.cases, vec![Case::passed("fmt", "cargo fmt")]);
    }

    #[test]
    fn selects_latest_release_tag() {
        assert_eq!(
            select_latest_release_tag("1.0.0\nv1.0.1\nnot-a-version\nv1.0.2-rc1\n"),
            Some("v1.0.1".to_string())
        );
        assert_eq!(
            select_latest_release_tag("v1.0.1\nv1.10.0\nv1.2.9\n"),
            Some("v1.10.0".to_string())
        );
        assert_eq!(
            select_latest_release_tag("1.0.1\nv1.0.1\n"),
            Some("v1.0.1".to_string())
        );
        assert_eq!(select_latest_release_tag("experimental\n"), None);
        assert_eq!(select_latest_release_tag(""), None);
    }

    #[test]
    fn parses_semver_failure_blocks() {
        let out = "\
     Checked [   0.252s] 202 checks: 201 pass, 1 fail, 0 warn, 58 skip

--- failure enum_marked_non_exhaustive: enum marked #[non_exhaustive] ---

Description:
A public enum has been marked #[non_exhaustive].

Failed in:
  enum Value in crates/rust-lua/src/api/value.rs:38

     Summary semver requires new major version: 1 major and 0 minor checks failed
    Finished [   2.101s] rust-lua
";
        let cases = parse_semver_failures(out);
        assert_eq!(cases.len(), 1);
        assert_eq!(cases[0].classname, "semver");
        assert_eq!(cases[0].name, "enum_marked_non_exhaustive");
        assert_eq!(
            cases[0].outcome,
            Outcome::Failed {
                message: "enum marked #[non_exhaustive]".to_string(),
                details:
                    "--- failure enum_marked_non_exhaustive: enum marked #[non_exhaustive] ---\n\n\
                          Description:\n\
                          A public enum has been marked #[non_exhaustive].\n\n\
                          Failed in:\n  enum Value in crates/rust-lua/src/api/value.rs:38"
                        .to_string(),
            }
        );
        assert!(parse_semver_failures("Summary no semver update required\n").is_empty());
    }

    #[test]
    fn parses_qemu_firmware_output() {
        let ok_out = "\
[qemu-riscv32] boot riscv32imc-unknown-none-elf\r\n\
[qemu-riscv32] PASS integer_keys\r\n\
[qemu-riscv32] PASS memory_limit\r\n\
[qemu-riscv32] METRIC ram_summary total_used_peak=140000B\r\n\
[qemu-riscv32] SUMMARY 2 passed, 0 failed\r\n";
        let suite = parse_qemu_output(ok_out, "", Duration::from_millis(250));
        assert_eq!(suite.failures(), 0);
        assert_eq!(suite.cases.len(), 2);
        assert_eq!(suite.cases[0], Case::passed("qemu", "integer_keys"));
        assert_eq!(suite.cases[1], Case::passed("qemu", "memory_limit"));

        let fail_out = "\
[qemu-riscv32] PASS integer_keys\n\
[qemu-riscv32] FAIL string_pack: stdout mismatch\n\
[qemu-riscv32] SUMMARY 1 passed, 1 failed\n";
        let suite = parse_qemu_output(fail_out, "", Duration::from_millis(100));
        assert_eq!(suite.failures(), 1);
        assert_eq!(suite.cases.len(), 2);
        assert_eq!(suite.cases[1].name, "string_pack");
        assert!(suite.cases[1].is_failure());

        let truncated = "[qemu-riscv32] PASS integer_keys\n";
        let suite = parse_qemu_output(truncated, "qemu aborted\n", Duration::from_millis(50));
        assert_eq!(suite.failures(), 1);
        assert_eq!(suite.cases.last().unwrap().name, "summary");

        let panic_out = "[qemu-riscv32] PANIC: out of memory\n";
        let suite = parse_qemu_output(panic_out, "", Duration::from_millis(50));
        assert!(suite.failures() >= 1);
        assert!(
            suite
                .cases
                .iter()
                .any(|c| c.name == "panic" && c.is_failure())
        );
    }

    #[test]
    fn reads_the_workspace_package_version() {
        let manifest = r#"[workspace]
resolver = "3"
members = ["crates/rust-lua", "crates/rust-lua-cli", "xtask"]
exclude = ["examples/qemu-riscv32"]

[package]
version = "9.9.9"

[workspace.package]
edition = "2024"
version = "2.1.0" # bumped by a release
rust-version = "1.85"

[workspace.dependencies]
version = "0.0.1"
"#;
        assert_eq!(workspace_version(manifest), Some("2.1.0"));
        assert_eq!(workspace_version("[package]\nversion = \"1.0.0\"\n"), None);
        assert_eq!(
            workspace_version("[workspace.package]\nversion.workspace = true\n"),
            None
        );
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let manifest = fs::read_to_string(root.join("Cargo.toml")).unwrap();
        assert!(workspace_version(&manifest).is_some());
    }

    #[test]
    fn reads_a_locked_package_version() {
        let lock = r#"# This file is automatically @generated by Cargo.
# It is not intended for manual editing.
version = 4

[[package]]
name = "riscv-rt"
version = "0.18.0"
source = "registry+https://github.com/rust-lang/crates.io-index"
dependencies = [
 "rust-lua",
]

[[package]]
name = "rust-lua"
version = "2.0.0"
dependencies = [
 "libm",
 "portable-atomic",
]

[[package]]
name = "rust-lua-cli"
version = "2.0.3"
"#;
        assert_eq!(locked_version(lock, "rust-lua"), Some("2.0.0"));
        assert_eq!(locked_version(lock, "rust-lua-cli"), Some("2.0.3"));
        assert_eq!(locked_version(lock, "riscv-rt"), Some("0.18.0"));
        assert_eq!(locked_version(lock, "libm"), None);
        assert_eq!(locked_version("version = 4\n", "rust-lua"), None);
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let lock = fs::read_to_string(root.join(FIRMWARE_LOCK)).unwrap();
        assert!(locked_version(&lock, "rust-lua").is_some());
    }

    #[test]
    fn firmware_build_failure_names_the_lock_refresh() {
        let what = "cargo build --release --locked";
        assert_eq!(
            firmware_build_failure(what, "error[E0425]: cannot find value `x`\n"),
            "cargo build --release --locked failed"
        );
        let stale = "error: cannot update the lock file /work/examples/qemu-riscv32/Cargo.lock \
            because --locked was passed to prevent this\n";
        assert_eq!(
            firmware_build_failure(what, stale),
            "cargo build --release --locked failed: examples/qemu-riscv32/Cargo.lock is out of \
             date; run `cargo update -p rust-lua --manifest-path \
             examples/qemu-riscv32/Cargo.toml` and commit it"
        );
    }
}
