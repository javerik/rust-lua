//! `cargo xtask lua-tests`: runs the official Lua 5.5 test suite against the CLI.
//!
//! The pinned test-suite archive is downloaded (with `curl`) into the cache
//! directory (`<workspace>/.cache/lua-tests/` by default, see `--cache-dir` and
//! `XTASK_CACHE_DIR`), its SHA-256 is verified, and a fresh copy is unpacked
//! into `target/lua-tests/`. A cached archive with a matching checksum is
//! reused, so later runs need no network. Every top-level `*.lua` file of the
//! suite then runs in its own interpreter process, with the suite directory as
//! the working directory and a closed pipe as stdin (so that `files.lua` sees
//! an unseekable stdin, as with a terminal). Files listed in
//! `tests/lua-5.5/skip.txt` are not run, and line ranges listed there are
//! blanked in the unpacked copy (see [`blank_lines`]). `all.lua`, the suite's
//! own driver, runs last as one more case, so the suite is also checked in one
//! process the way its instructions describe.
//!
//! With `--coverage` the CLI is built instrumented (through the environment of
//! `cargo llvm-cov show-env`, #52), every interpreter process writes its own
//! profile, and the profiles are merged into
//! `target/coverage/lua-tests/{cobertura.xml,lcov.info}` after the suite.

use std::fs::{self, File};
use std::io::{self, BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use crate::coverage;
use crate::download;
use crate::junit::{Case, Suite};
use crate::{cache_dir, target_dir, workspace_root};

/// Version of the pinned official test suite.
pub const SUITE_VERSION: &str = "5.5.1";
/// Download URL of the pinned test suite.
pub const SUITE_URL: &str = "https://www.lua.org/tests/lua-5.5.1-tests.tar.gz";
/// SHA-256 of the archive, as published on <https://www.lua.org/tests/>.
pub const SUITE_SHA256: &str = "da07b543872dc0bb2ff12aabd0c248578d78df3eb6b67efdc537a46d455c7f31";
/// Name of the archive file and of the directory it unpacks to.
pub(crate) const SUITE_NAME: &str = "lua-5.5.1-tests";
/// Subdirectory of the cache that holds the archive.
pub(crate) const CACHE_SUBDIR: &str = "lua-tests";
/// The skip list, relative to the workspace root.
const SKIP_LIST: &str = "tests/lua-5.5/skip.txt";
/// The suite's driver, which runs the other files in one process. It runs after
/// the per-file cases.
const ALL_LUA: &str = "all.lua";
/// Environment variables that the reference `lua` reads and that would make runs
/// depend on the caller's environment.
pub(crate) const LUA_ENV_VARS: &[&str] = &[
    "LUA_INIT",
    "LUA_INIT_5_5",
    "LUA_PATH",
    "LUA_PATH_5_5",
    "LUA_CPATH",
    "LUA_CPATH_5_5",
];

const USAGE: &str = "\
Usage: cargo xtask lua-tests [options] [FILE.lua ...]

Downloads the pinned Lua 5.5 test suite, verifies its SHA-256 and runs each test
file with the interpreter, then all.lua (which runs them all in one process).
Files in tests/lua-5.5/skip.txt are not run, unless they are named explicitly;
line ranges listed there are blanked in the unpacked copy. With a FILE list,
only those files run (all.lua only if named). Exits with status 1 if any file
fails.

Options:
  --lua <PATH>       Interpreter to test (default: build and use `rust-lua`)
  --release          Build and test the release build of `rust-lua`
  --features <LIST>  Comma-separated Cargo features passed to `rust-lua-cli`
                     when building from source (cannot be used with --lua)
  --coverage         Build `rust-lua` instrumented and write the line coverage of
                     the run to target/coverage/lua-tests/{cobertura.xml,lcov.info},
                     then print `Total line coverage: NN.N%` (needs llvm-tools;
                     cannot be used with --lua)
  --soft             Set `_soft = true` (skip long and memory-hungry tests)
  --port             Set `_port = true` (skip non-portable tests)
  --timeout <SECS>   Time limit per file (default: 300)
  --cache-dir <DIR>  Where to keep the downloaded suite, relative to the
                     workspace root (default: .cache; also XTASK_CACHE_DIR)
  --junit <PATH>     Also write a JUnit report (one test case per file) to PATH,
                     even if the suite cannot run
  -h, --help         Show this message";

type Result<T> = std::result::Result<T, String>;

#[derive(Debug)]
struct Options {
    lua: Option<PathBuf>,
    release: bool,
    features: Option<String>,
    coverage: bool,
    soft: bool,
    port: bool,
    timeout: Duration,
    cache_dir: Option<PathBuf>,
    junit: Option<PathBuf>,
    files: Vec<String>,
}

fn parse_args(args: Vec<String>) -> Result<Option<Options>> {
    let mut opts = Options {
        lua: None,
        release: false,
        features: None,
        coverage: false,
        soft: false,
        port: false,
        timeout: Duration::from_secs(300),
        cache_dir: None,
        junit: None,
        files: Vec::new(),
    };
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => {
                println!("{USAGE}");
                return Ok(None);
            }
            "--lua" => {
                let path = args.next().ok_or("--lua needs a path")?;
                opts.lua = Some(PathBuf::from(path));
            }
            "--junit" => {
                let path = args.next().ok_or("--junit needs a path")?;
                opts.junit = Some(PathBuf::from(path));
            }
            "--cache-dir" => {
                let path = args.next().ok_or("--cache-dir needs a path")?;
                opts.cache_dir = Some(PathBuf::from(path));
            }
            "--release" => opts.release = true,
            "--features" => {
                let list = args.next().ok_or("--features needs a feature list")?;
                opts.features = Some(list);
            }
            "--coverage" => opts.coverage = true,
            "--soft" => opts.soft = true,
            "--port" => opts.port = true,
            "--timeout" => {
                let secs = args.next().ok_or("--timeout needs a number of seconds")?;
                let secs: u64 = secs
                    .parse()
                    .map_err(|_| format!("invalid --timeout value `{secs}`"))?;
                opts.timeout = Duration::from_secs(secs);
            }
            _ if arg.starts_with('-') => return Err(format!("unknown option `{arg}`\n\n{USAGE}")),
            _ => opts.files.push(arg),
        }
    }
    if opts.coverage {
        // Only an interpreter built from this workspace is instrumented.
        if let Some(lua) = &opts.lua {
            return Err(format!(
                "--coverage needs the interpreter built from source, so it cannot be combined \
                 with --lua {}\n\n{USAGE}",
                lua.display()
            ));
        }
    }
    if opts.features.is_some() {
        if let Some(lua) = &opts.lua {
            return Err(format!(
                "--features builds the interpreter from source, so it cannot be combined \
                 with --lua {}\n\n{USAGE}",
                lua.display()
            ));
        }
    }
    Ok(Some(opts))
}

/// Runs the task. Returns `Ok(true)` if every test file that ran passed.
pub fn run(args: Vec<String>) -> Result<bool> {
    let Some(opts) = parse_args(args)? else {
        return Ok(true);
    };
    let mut report = Suite::new(SUITE_NAME);
    let result = run_suite(&opts, &mut report);
    if let Some(path) = &opts.junit {
        if let Err(err) = &result {
            report.push(Case::failed(
                SUITE_NAME,
                "harness",
                "the test suite could not run",
                err.clone(),
            ));
        }
        report.write(path)?;
        println!("JUnit report: {}", path.display());
    }
    result
}

/// Runs the suite, adding one test case per file (`all.lua` last) to `report`.
fn run_suite(opts: &Options, report: &mut Suite) -> Result<bool> {
    let root = workspace_root();
    let work_dir = target_dir(&root).join("lua-tests");
    fs::create_dir_all(&work_dir)
        .map_err(|e| format!("cannot create {}: {e}", work_dir.display()))?;

    let archive = archive_path(&root, opts);
    download::fetch(SUITE_URL, SUITE_SHA256, &archive)?;
    let suite_dir = unpack(&archive, &work_dir)?;
    // `show-env` must run before `clean`, and both before the instrumented
    // build: together they are what points the build, the interpreter
    // processes and the report at the same target directory and profiles.
    let coverage_env = if opts.coverage {
        let env = coverage::show_env(&root)?;
        coverage::clean(&root, &env)?;
        Some(env)
    } else {
        None
    };
    let lua = interpreter(opts, &root, coverage_env.as_deref())?;
    let skips = read_skip_list(&root.join(SKIP_LIST))?;
    let all_files = suite_files(&suite_dir)?;

    for skip in &skips {
        if !all_files.contains(&skip.file) {
            if skip.lines.is_some() {
                return Err(format!(
                    "{SKIP_LIST} skips lines of `{}`, which is not in the test suite",
                    skip.file
                ));
            }
            eprintln!(
                "warning: {SKIP_LIST} lists `{}`, which is not in the test suite",
                skip.file
            );
        }
    }
    for name in &opts.files {
        if !all_files.contains(name) {
            return Err(format!("`{name}` is not a file of the test suite"));
        }
    }
    apply_line_skips(&suite_dir, &skips)?;

    let log_dir = work_dir.join("logs");
    let _ = fs::remove_dir_all(&log_dir);
    fs::create_dir_all(&log_dir)
        .map_err(|e| format!("cannot create {}: {e}", log_dir.display()))?;

    println!(
        "Lua {SUITE_VERSION} test suite, interpreter: {}",
        lua.display()
    );
    println!("suite directory: {}\n", suite_dir.display());

    let mut passed = Vec::new();
    let mut failed = Vec::new();
    let mut skipped = Vec::new();
    for name in &run_order(&all_files) {
        let explicit = opts.files.contains(name);
        if !opts.files.is_empty() && !explicit {
            continue;
        }
        if !explicit {
            let whole_file = skips
                .iter()
                .find(|skip| skip.lines.is_none() && &skip.file == name);
            if let Some(skip) = whole_file {
                let reason = &skip.reason;
                println!("SKIP {name}: {reason}");
                report.push(Case::skipped(SUITE_NAME, name, reason));
                skipped.push(name.clone());
                continue;
            }
        }
        let log = log_dir.join(format!("{name}.log"));
        let outcome = run_file(&lua, &suite_dir, name, opts, &log, coverage_env.as_deref())?;
        let secs = outcome.elapsed.as_secs_f64();
        match outcome.failure {
            None => {
                println!("PASS {name} ({secs:.2}s)");
                report.push(Case::passed(SUITE_NAME, name).with_time(outcome.elapsed));
                passed.push(name.clone());
            }
            Some(why) => {
                println!("FAIL {name} ({secs:.2}s): {why}");
                for line in log_tail(&log, 8) {
                    println!("     | {line}");
                }
                let output = fs::read(&log)
                    .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
                    .unwrap_or_default();
                report.push(
                    Case::failed(SUITE_NAME, name, why.clone(), output).with_time(outcome.elapsed),
                );
                failed.push(name.clone());
            }
        }
    }

    let total = passed.len() + failed.len() + skipped.len();
    println!(
        "\nLua {SUITE_VERSION} test suite: {} passed, {} failed, {} skipped ({total} files)",
        passed.len(),
        failed.len(),
        skipped.len(),
    );
    if !failed.is_empty() {
        println!("failed: {}", failed.join(", "));
        println!("logs: {}", log_dir.display());
    }
    let mut passed_all = failed.is_empty();
    if opts.coverage {
        // After the summary, so the files that ran still report their coverage
        // when others fail or time out.
        passed_all &= report_coverage(
            &root,
            opts,
            passed.len() + failed.len(),
            coverage_env.as_deref(),
        );
    }
    Ok(passed_all)
}

/// Writes the coverage reports of the run and prints the total line coverage.
/// Returns whether that worked; a failure is printed but does not replace the
/// per-file test cases of the suite.
fn report_coverage(
    root: &Path,
    opts: &Options,
    ran: usize,
    env: Option<&[(String, String)]>,
) -> bool {
    if ran == 0 {
        println!("no test file ran: no coverage report");
        return true;
    }
    let dir = coverage::lua_tests_report_dir(root);
    match coverage::write_reports(root, &dir, opts.release, env) {
        Ok(cobertura) => match coverage::totals(&cobertura) {
            Some(totals) => {
                println!("coverage report: {}", dir.display());
                println!("{}", totals.summary());
                true
            }
            None => {
                eprintln!(
                    "xtask lua-tests: cannot read the line totals of {}",
                    dir.join("cobertura.xml").display()
                );
                false
            }
        },
        Err(e) => {
            eprintln!("xtask lua-tests: {e}");
            false
        }
    }
}

/// The cached suite archive: `<cache>/lua-tests/lua-5.5.1-tests.tar.gz`, where
/// `<cache>` is `--cache-dir` (relative paths resolve against the workspace
/// root) or the shared cache directory (`XTASK_CACHE_DIR`, else `.cache`).
fn archive_path(root: &Path, opts: &Options) -> PathBuf {
    let cache = match &opts.cache_dir {
        // `join` keeps an absolute `--cache-dir` as it is.
        Some(dir) => root.join(dir),
        None => cache_dir(root),
    };
    cache
        .join(CACHE_SUBDIR)
        .join(format!("{SUITE_NAME}.tar.gz"))
}

/// Unpacks a fresh copy of the suite (the tests write temporary files into it).
pub(crate) fn unpack(archive: &Path, work_dir: &Path) -> Result<PathBuf> {
    let suite_dir = work_dir.join(SUITE_NAME);
    if suite_dir.exists() {
        fs::remove_dir_all(&suite_dir)
            .map_err(|e| format!("cannot remove {}: {e}", suite_dir.display()))?;
    }
    let file =
        File::open(archive).map_err(|e| format!("cannot open {}: {e}", archive.display()))?;
    tar::Archive::new(flate2::read::GzDecoder::new(file))
        .unpack(work_dir)
        .map_err(|e| format!("cannot unpack {}: {e}", archive.display()))?;
    if !suite_dir.is_dir() {
        return Err(format!(
            "{} did not contain {SUITE_NAME}/",
            archive.display()
        ));
    }
    Ok(suite_dir)
}

/// Returns an absolute path to the interpreter, building `rust-lua` if needed.
/// With `env`, the build is instrumented for coverage and its paths are
/// remapped to the workspace root.
fn interpreter(opts: &Options, root: &Path, env: Option<&[(String, String)]>) -> Result<PathBuf> {
    if let Some(lua) = &opts.lua {
        // A bare command name is looked up in PATH by `Command`.
        if lua.components().count() == 1 && !lua.exists() {
            return Ok(lua.clone());
        }
        return fs::canonicalize(lua).map_err(|e| format!("cannot find {}: {e}", lua.display()));
    }
    build_cli_with_features(
        root,
        if opts.release { "release" } else { "dev" },
        opts.features.as_deref(),
        env,
    )
}

/// Builds the `rust-lua` CLI with the Cargo `profile` (`dev`, `release`,
/// `profiling`, ...), optionally enabling `features` on `rust-lua-cli`, and
/// returns the absolute path of the binary. With `env`, the build is
/// instrumented for coverage and its paths are remapped to the workspace root.
pub(crate) fn build_cli_with_features(
    root: &Path,
    profile: &str,
    features: Option<&str>,
    env: Option<&[(String, String)]>,
) -> Result<PathBuf> {
    build(root, profile, features, env, None)
}

/// The function alignment of benchmark builds, in bytes (#146): with it, a
/// change that leaves a hot function's instructions alone cannot move its
/// loops across cache lines or decoder windows and change its timing.
pub(crate) const BENCH_FUNCTION_ALIGN: u32 = 64;

/// The `RUSTFLAGS` of a build whose functions start on `bytes`-byte
/// boundaries: `existing` (the environment's `RUSTFLAGS`), then
/// `-C llvm-args=-align-all-functions=<log2 bytes>`.
pub(crate) fn align_rustflags(existing: Option<&str>, bytes: u32) -> String {
    let flag = format!(
        "-C llvm-args=-align-all-functions={}",
        bytes.trailing_zeros()
    );
    match existing.map(str::trim).filter(|s| !s.is_empty()) {
        Some(existing) => format!("{existing} {flag}"),
        None => flag,
    }
}

/// Like [`build_cli_with_features`] for a benchmark: with `align` (bytes, a
/// power of two), every function is aligned to it ([`align_rustflags`]) and
/// the build goes to its own target directory, `target/align-<bytes>/`, so
/// that ordinary builds keep their artifacts.
pub(crate) fn build_cli_aligned(
    root: &Path,
    profile: &str,
    features: Option<&str>,
    align: Option<u32>,
) -> Result<PathBuf> {
    build(root, profile, features, None, align)
}

fn build(
    root: &Path,
    profile: &str,
    features: Option<&str>,
    env: Option<&[(String, String)]>,
    align: Option<u32>,
) -> Result<PathBuf> {
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let mut build = Command::new(cargo);
    build
        .current_dir(root)
        .args(["build", "--package", "rust-lua-cli", "--bin", "rust-lua"])
        .args(["--profile", profile]);
    if let Some(features) = features {
        build.args(["--features", features]);
    }
    if let Some(env) = env {
        coverage::apply_env(&mut build, env);
        build.env("RUSTFLAGS", coverage::remap_flags(root));
    }
    let mut target = target_dir(root);
    if let Some(bytes) = align {
        let existing = std::env::var("RUSTFLAGS").ok();
        build.env("RUSTFLAGS", align_rustflags(existing.as_deref(), bytes));
        target = target.join(format!("align-{bytes}"));
        build.arg("--target-dir").arg(&target);
    }
    let status = build
        .status()
        .map_err(|e| format!("cannot run cargo build: {e}"))?;
    if !status.success() {
        return Err(format!("building rust-lua failed ({status})"));
    }
    // Cargo puts the `dev` profile into `target/debug`, every other into a
    // directory of the profile's name.
    let dir = if profile == "dev" { "debug" } else { profile };
    let binary = target
        .join(dir)
        .join(format!("rust-lua{}", std::env::consts::EXE_SUFFIX));
    fs::canonicalize(&binary).map_err(|e| format!("cannot find {}: {e}", binary.display()))
}

/// One entry of the skip list.
#[derive(Debug, PartialEq)]
struct Skip {
    file: String,
    /// `None` skips the whole file; `Some((first, last))` blanks those lines
    /// (1-based, inclusive) of the unpacked copy.
    lines: Option<(usize, usize)>,
    reason: String,
}

/// Parses the skip list: one `<file> <reason>` or `<file>:<first>-<last> <reason>`
/// per line, `#` starts a comment line.
fn read_skip_list(path: &Path) -> Result<Vec<Skip>> {
    let text =
        fs::read_to_string(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    parse_skip_list(&text).map_err(|e| format!("{}: {e}", path.display()))
}

fn parse_skip_list(text: &str) -> Result<Vec<Skip>> {
    let mut skips = Vec::new();
    for (index, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let at = |msg: String| format!("line {}: {msg}", index + 1);
        let (entry, reason) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
        let reason = reason.trim();
        if reason.is_empty() {
            return Err(at(format!("`{entry}` has no reason")));
        }
        let (file, lines) = match entry.split_once(':') {
            None => (entry, None),
            Some((file, range)) => {
                let lines = parse_range(range).ok_or_else(|| {
                    at(format!(
                        "`{entry}`: expected `<file>:<first>-<last>` with 1 <= first <= last"
                    ))
                })?;
                (file, Some(lines))
            }
        };
        skips.push(Skip {
            file: file.to_string(),
            lines,
            reason: reason.to_string(),
        });
    }
    Ok(skips)
}

/// Parses `<first>-<last>` with `1 <= first <= last`.
fn parse_range(range: &str) -> Option<(usize, usize)> {
    let (first, last) = range.split_once('-')?;
    let first: usize = first.parse().ok()?;
    let last: usize = last.parse().ok()?;
    (1 <= first && first <= last).then_some((first, last))
}

/// Blanks the line ranges of the skip list in the unpacked suite.
fn apply_line_skips(suite_dir: &Path, skips: &[Skip]) -> Result<()> {
    for skip in skips {
        let Some((first, last)) = skip.lines else {
            continue;
        };
        let path = suite_dir.join(&skip.file);
        let text = fs::read(&path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        let blanked = blank_lines(&text, first, last).map_err(|e| {
            format!(
                "{SKIP_LIST}: cannot skip `{}:{first}-{last}`: {e}",
                skip.file
            )
        })?;
        fs::write(&path, blanked).map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    }
    Ok(())
}

/// Replaces lines `first..=last` (1-based) of `text` with empty lines, keeping
/// their line terminators so later line numbers (and error messages) stay the
/// same. Works on bytes: some suite files are not UTF-8.
fn blank_lines(text: &[u8], first: usize, last: usize) -> Result<Vec<u8>> {
    let count = text.split_inclusive(|&b| b == b'\n').count();
    if first == 0 || first > last || last > count {
        return Err(format!(
            "lines {first}-{last} are outside the file ({count} lines)"
        ));
    }
    let mut out = Vec::with_capacity(text.len());
    for (index, line) in text.split_inclusive(|&b| b == b'\n').enumerate() {
        if (first - 1..last).contains(&index) {
            let content = line.strip_suffix(b"\n").unwrap_or(line);
            let content = content.strip_suffix(b"\r").unwrap_or(content);
            out.extend_from_slice(&line[content.len()..]);
        } else {
            out.extend_from_slice(line);
        }
    }
    Ok(out)
}

/// The order in which the files run: sorted by name, with `all.lua` last, after
/// the files it runs one by one.
fn run_order(files: &[String]) -> Vec<String> {
    let (all, mut order): (Vec<String>, Vec<String>) =
        files.iter().cloned().partition(|name| name == ALL_LUA);
    order.extend(all);
    order
}

/// The top-level `*.lua` files of the suite, sorted by name.
fn suite_files(suite_dir: &Path) -> Result<Vec<String>> {
    let entries =
        fs::read_dir(suite_dir).map_err(|e| format!("cannot read {}: {e}", suite_dir.display()))?;
    let mut files = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|e| format!("cannot read {}: {e}", suite_dir.display()))?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.ends_with(".lua") && entry.path().is_file() {
            files.push(name);
        }
    }
    files.sort();
    Ok(files)
}

/// Interpreter arguments that run one test file the way `all.lua` runs it.
fn script_args(name: &str) -> Vec<String> {
    match name {
        // `big.lua` yields, so `all.lua` runs it inside a coroutine. With `_soft`
        // it returns 'a' at once.
        "big.lua" => vec![
            "-e".to_string(),
            "local f = coroutine.wrap(assert(loadfile('big.lua'))) \
             if not _soft then assert(f() == 'b') end \
             assert(f() == 'a')"
                .to_string(),
        ],
        _ => vec![name.to_string()],
    }
}

struct Outcome {
    elapsed: Duration,
    /// `None` if the file passed, otherwise why it failed.
    failure: Option<String>,
}

/// Runs one test file. Its stdout and stderr go to `log`; with `env`, the
/// process writes its coverage profile like the instrumented build expects.
fn run_file(
    lua: &Path,
    suite_dir: &Path,
    name: &str,
    opts: &Options,
    log: &Path,
    env: Option<&[(String, String)]>,
) -> Result<Outcome> {
    let out = File::create(log).map_err(|e| format!("cannot create {}: {e}", log.display()))?;
    let err = out
        .try_clone()
        .map_err(|e| format!("cannot open {}: {e}", log.display()))?;

    let mut cmd = Command::new(lua);
    cmd.current_dir(suite_dir)
        .stdin(Stdio::piped())
        .stdout(out)
        .stderr(err);
    for var in LUA_ENV_VARS {
        cmd.env_remove(var);
    }
    if let Some(env) = env {
        coverage::apply_env(&mut cmd, env);
    }
    if opts.soft {
        cmd.args(["-e", "_soft = true"]);
    }
    if opts.port {
        cmd.args(["-e", "_port = true"]);
    }
    cmd.args(script_args(name));

    let start = Instant::now();
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("cannot start {}: {e}", lua.display()))?;
    // Close stdin at once: reads see end-of-file, and seeking fails.
    drop(child.stdin.take());
    loop {
        let status = child
            .try_wait()
            .map_err(|e| format!("waiting for {name}: {e}"))?;
        if let Some(status) = status {
            let failure = (!status.success()).then(|| match status.code() {
                Some(code) => format!("exit status {code}"),
                None => format!("terminated ({status})"),
            });
            return Ok(Outcome {
                elapsed: start.elapsed(),
                failure,
            });
        }
        if start.elapsed() >= opts.timeout {
            let _ = child.kill();
            let _ = child.wait();
            return Ok(Outcome {
                elapsed: start.elapsed(),
                failure: Some(format!("timed out after {}s", opts.timeout.as_secs())),
            });
        }
        thread::sleep(Duration::from_millis(20));
    }
}

/// Longest log line shown in the summary; longer lines keep only their end.
const MAX_LINE: usize = 200;

/// The last `n` lines of a log file (lossy UTF-8; Lua output need not be UTF-8).
fn log_tail(path: &Path, n: usize) -> Vec<String> {
    let Ok(file) = File::open(path) else {
        return Vec::new();
    };
    let lines: Vec<String> = BufReader::new(file)
        .split(b'\n')
        .map_while(io::Result::ok)
        .map(|line| {
            let cut = line.len().saturating_sub(MAX_LINE);
            let text = String::from_utf8_lossy(&line[cut..]).trim_end().to_string();
            if cut > 0 { format!("...{text}") } else { text }
        })
        .collect();
    lines[lines.len().saturating_sub(n)..].to_vec()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aligned_builds_append_to_rustflags() {
        let flag = "-C llvm-args=-align-all-functions=6";
        assert_eq!(align_rustflags(None, 64), flag);
        assert_eq!(align_rustflags(Some("  "), 64), flag);
        assert_eq!(
            align_rustflags(Some("-C target-cpu=native "), 64),
            format!("-C target-cpu=native {flag}")
        );
        assert_eq!(
            align_rustflags(None, 32),
            "-C llvm-args=-align-all-functions=5"
        );
        assert!(BENCH_FUNCTION_ALIGN.is_power_of_two());
    }

    #[test]
    fn skip_list_parses_files_and_reasons() {
        let text = "# comment\n\nall.lua   driver script\n  heavy.lua\tnot run by all.lua  \n";
        let skips = parse_skip_list(text).unwrap();
        let whole = |file: &str, reason: &str| Skip {
            file: file.into(),
            lines: None,
            reason: reason.into(),
        };
        assert_eq!(
            skips,
            vec![
                whole("all.lua", "driver script"),
                whole("heavy.lua", "not run by all.lua"),
            ]
        );
    }

    #[test]
    fn skip_list_requires_a_reason() {
        let err = parse_skip_list("api.lua\n").unwrap_err();
        assert!(err.contains("line 1"), "{err}");
        let err = parse_skip_list("\napi.lua:3-4\n").unwrap_err();
        assert!(err.contains("line 2"), "{err}");
    }

    #[test]
    fn skip_list_parses_line_ranges() {
        let skips = parse_skip_list("attrib.lua:335-352  needs lib2\nmain.lua:7-7 one line\n");
        assert_eq!(
            skips.unwrap(),
            vec![
                Skip {
                    file: "attrib.lua".into(),
                    lines: Some((335, 352)),
                    reason: "needs lib2".into(),
                },
                Skip {
                    file: "main.lua".into(),
                    lines: Some((7, 7)),
                    reason: "one line".into(),
                },
            ]
        );
        for bad in [
            "a.lua:5 r",
            "a.lua:0-3 r",
            "a.lua:4-3 r",
            "a.lua:x-3 r",
            "a.lua:-3 r",
        ] {
            let err = parse_skip_list(bad).unwrap_err();
            assert!(err.contains("<first>-<last>"), "{bad}: {err}");
        }
    }

    #[test]
    fn blank_lines_keeps_line_numbers() {
        let text = b"one\ntwo\r\nthree\xe9\nfour";
        assert_eq!(blank_lines(text, 2, 3).unwrap(), b"one\n\r\n\nfour");
        assert_eq!(blank_lines(text, 4, 4).unwrap(), b"one\ntwo\r\nthree\xe9\n");
        assert_eq!(blank_lines(text, 1, 4).unwrap(), b"\n\r\n\n");
        assert_eq!(blank_lines(b"a\nb\n", 2, 2).unwrap(), b"a\n\n");
    }

    #[test]
    fn blank_lines_rejects_ranges_outside_the_file() {
        let err = blank_lines(b"a\nb\n", 2, 3).unwrap_err();
        assert!(err.contains("2-3") && err.contains("2 lines"), "{err}");
        assert!(blank_lines(b"", 1, 1).is_err());
    }

    #[test]
    fn all_lua_runs_last() {
        let files = ["all.lua", "api.lua", "attrib.lua"].map(String::from);
        assert_eq!(run_order(&files), ["api.lua", "attrib.lua", "all.lua"]);
        let files = ["api.lua"].map(String::from);
        assert_eq!(run_order(&files), ["api.lua"]);
    }

    #[test]
    fn committed_skip_list_is_valid() {
        let path = workspace_root().join(SKIP_LIST);
        let skips = read_skip_list(&path).unwrap();
        assert!(skips.iter().all(|skip| skip.file.ends_with(".lua")));
    }

    #[test]
    fn options_parse() {
        let args = [
            "--soft",
            "--timeout",
            "5",
            "--lua",
            "lua5.5",
            "--cache-dir",
            "target/dl",
            "pm.lua",
        ]
        .map(String::from)
        .to_vec();
        let opts = parse_args(args).unwrap().unwrap();
        assert!(opts.soft && !opts.port && !opts.release);
        assert_eq!(opts.timeout, Duration::from_secs(5));
        assert_eq!(opts.lua, Some(PathBuf::from("lua5.5")));
        assert_eq!(opts.cache_dir, Some(PathBuf::from("target/dl")));
        assert_eq!(opts.files, ["pm.lua"]);
        assert!(parse_args(vec!["--bogus".into()]).is_err());
        assert!(parse_args(vec!["--cache-dir".into()]).is_err());
    }

    #[test]
    fn coverage_parses_and_rejects_an_external_interpreter() {
        let opts = parse_args(vec!["--coverage".into()]).unwrap().unwrap();
        assert!(opts.coverage && !opts.release);
        assert!(USAGE.contains("--coverage"));

        let err =
            parse_args(vec!["--coverage".into(), "--lua".into(), "lua5.5".into()]).unwrap_err();
        assert!(err.contains("--lua lua5.5"), "{err}");
    }

    #[test]
    fn features_parses_and_rejects_an_external_interpreter() {
        let opts = parse_args(vec!["--features".into(), "jit".into()])
            .unwrap()
            .unwrap();
        assert_eq!(opts.features.as_deref(), Some("jit"));
        assert!(USAGE.contains("--features"));

        let err = parse_args(vec![
            "--features".into(),
            "jit".into(),
            "--lua".into(),
            "lua5.5".into(),
        ])
        .unwrap_err();
        assert!(err.contains("--lua lua5.5"), "{err}");
    }

    #[test]
    fn archive_path_follows_the_cache_dir() {
        let root = Path::new("/work");
        let mut opts = parse_args(Vec::new()).unwrap().unwrap();
        // No `--cache-dir`: the shared `<root>/.cache` (unless XTASK_CACHE_DIR
        // is set, which this test does not depend on).
        if std::env::var_os("XTASK_CACHE_DIR").is_none() {
            assert_eq!(
                archive_path(root, &opts),
                PathBuf::from("/work/.cache/lua-tests/lua-5.5.1-tests.tar.gz")
            );
        }
        // A relative option resolves against the workspace root, an absolute
        // one is kept.
        opts.cache_dir = Some(PathBuf::from("tmp/dl"));
        assert_eq!(
            archive_path(root, &opts),
            PathBuf::from("/work/tmp/dl/lua-tests/lua-5.5.1-tests.tar.gz")
        );
        opts.cache_dir = Some(PathBuf::from("/abs/cache"));
        assert_eq!(
            archive_path(root, &opts),
            PathBuf::from("/abs/cache/lua-tests/lua-5.5.1-tests.tar.gz")
        );
    }

    #[test]
    fn big_lua_runs_in_a_coroutine() {
        assert_eq!(script_args("pm.lua"), ["pm.lua"]);
        let args = script_args("big.lua");
        assert_eq!(args[0], "-e");
        assert!(args[1].contains("coroutine.wrap"));
    }

    #[test]
    fn log_tail_truncates_long_lines() {
        let dir = std::env::temp_dir().join(format!("xtask-log-tail-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let log = dir.join("t.log");
        let exact = "y".repeat(MAX_LINE);
        fs::write(&log, format!("a\n{exact}\n{}\n", "x".repeat(1000))).unwrap();
        let tail = log_tail(&log, 2);
        fs::remove_dir_all(&dir).unwrap();
        assert_eq!(tail[0], exact);
        assert_eq!(tail[1].len(), MAX_LINE + 3);
        assert!(tail[1].starts_with("..."));
    }

    #[test]
    fn checksum_is_well_formed() {
        assert_eq!(SUITE_SHA256.len(), 64);
        assert!(
            SUITE_SHA256
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        );
        assert!(SUITE_URL.ends_with(&format!("{SUITE_NAME}.tar.gz")));
        assert!(SUITE_NAME.contains(SUITE_VERSION));
    }
}
