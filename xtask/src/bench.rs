//! `cargo xtask bench`: compares the speed of `rust-lua` with the reference
//! Lua 5.5.1 interpreter.
//!
//! Every workload is a Lua script in `bench/` that runs unchanged on both
//! interpreters and prints a checksum. Each script runs `--warmup` untimed and
//! `--runs` timed times per interpreter, in a fresh process, with `bench/` as
//! the working directory; the wall-clock time of the whole process is
//! measured. A workload fails if an interpreter exits with an error or the two
//! print different output, never because rust-lua is slower.
//!
//! `compile.lua` measures parsing and compiling only: it `load`s every file of
//! the official Lua 5.5.1 test suite (the archive cached by `lua-tests`)
//! repeatedly without running them.
//!
//! The reference is `--reference <path>`, else `lua5.5` from `PATH`, else (or
//! with `--build-reference`) the pinned Lua 5.5.1 source release, downloaded
//! into the cache directory and built with `make posix` in `target/bench/`.
//! The report is a Markdown table (printed and written to `--markdown`) and a
//! JSON file with every sample (`--json`).
//!
//! `--perf` and `--callgrind` profile the workloads instead of timing them;
//! see [`profile`].

use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::json;

mod profile;

use crate::download;
use crate::lua_tests::{self, CACHE_SUBDIR, LUA_ENV_VARS, SUITE_NAME, SUITE_SHA256, SUITE_URL};
use crate::{cache_dir, target_dir, workspace_root};

/// Version of the pinned reference source release.
const LUA_VERSION: &str = "5.5.1";
/// Download URL of the pinned reference source release.
const LUA_URL: &str = "https://www.lua.org/ftp/lua-5.5.1.tar.gz";
/// SHA-256 of the archive, as published on <https://www.lua.org/ftp/>.
const LUA_SHA256: &str = "1c4b4068d67061f2a2231ad2b5422e77acea1487ea9890f6320af614f4373dce";
/// Name of the archive file and of the directory it unpacks to.
const LUA_NAME: &str = "lua-5.5.1";
/// The workload directory, relative to the workspace root.
const BENCH_DIR: &str = "bench";
/// The workload that gets the test-suite files as arguments.
const COMPILE: &str = "compile";

const USAGE: &str = "\
Usage: cargo xtask bench [options] [WORKLOAD ...]

Runs the Lua scripts in bench/ (all, or the named ones, without `.lua`) with
the reference Lua 5.5.1 and the release build of rust-lua and reports their
wall-clock times. Fails only if a run errors or the outputs differ.

Options:
  --runs <N>            Timed runs per workload and interpreter (default: 5)
  --warmup <N>          Untimed runs before them (default: 1)
  --reference <PATH>    Reference interpreter (default: `lua5.5` from PATH,
                        else the pinned Lua 5.5.1 source release, built)
  --build-reference     Always build the pinned Lua 5.5.1 source release
  --json <PATH>         JSON report (default: target/bench/results.json)
  --markdown <PATH>     Markdown report (default: target/bench/report.md)
  --perf                Profile rust-lua with `perf record` instead of timing
                        it: target/bench/perf/<workload>.{data,txt,folded}
  --callgrind           Count instructions of rust-lua and the reference with
                        valgrind's callgrind instead of timing them, one run
                        each: target/bench/callgrind/ and its report.{md,json}
  -h, --help            Show this message

--perf and --callgrind build rust-lua with the `profiling` Cargo profile
(release with debug info) and ignore --runs and --warmup. --perf needs
`perf` and kernel.perf_event_paranoid <= 2; --callgrind needs `valgrind`.";

/// What the task does with each workload.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// Time `--runs` runs per interpreter (the default).
    Time,
    /// Sample rust-lua with `perf record`.
    Perf,
    /// Count the instructions of both interpreters with callgrind.
    Callgrind,
}

type Result<T> = std::result::Result<T, String>;

#[derive(Debug, PartialEq)]
struct Options {
    runs: usize,
    warmup: usize,
    reference: Option<PathBuf>,
    build_reference: bool,
    json: Option<PathBuf>,
    markdown: Option<PathBuf>,
    mode: Mode,
    workloads: Vec<String>,
}

fn parse_args(args: Vec<String>) -> Result<Option<Options>> {
    let mut opts = Options {
        runs: 5,
        warmup: 1,
        reference: None,
        build_reference: false,
        json: None,
        markdown: None,
        mode: Mode::Time,
        workloads: Vec::new(),
    };
    let set_mode = |opts: &mut Options, mode: Mode, flag: &str| -> Result<()> {
        if opts.mode != Mode::Time && opts.mode != mode {
            return Err(format!(
                "{flag} cannot be combined with another profiling mode"
            ));
        }
        opts.mode = mode;
        Ok(())
    };
    let count = |flag: &str, value: Option<String>| -> Result<usize> {
        let value = value.ok_or(format!("{flag} needs a number"))?;
        value
            .parse()
            .map_err(|_| format!("invalid {flag} value `{value}`"))
    };
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => {
                println!("{USAGE}");
                return Ok(None);
            }
            "--runs" => opts.runs = count("--runs", args.next())?,
            "--warmup" => opts.warmup = count("--warmup", args.next())?,
            "--reference" => {
                let path = args.next().ok_or("--reference needs a path")?;
                opts.reference = Some(PathBuf::from(path));
            }
            "--build-reference" => opts.build_reference = true,
            "--perf" => set_mode(&mut opts, Mode::Perf, "--perf")?,
            "--callgrind" => set_mode(&mut opts, Mode::Callgrind, "--callgrind")?,
            "--json" => opts.json = Some(args.next().ok_or("--json needs a path")?.into()),
            "--markdown" => {
                opts.markdown = Some(args.next().ok_or("--markdown needs a path")?.into());
            }
            _ if arg.starts_with('-') => return Err(format!("unknown option `{arg}`\n\n{USAGE}")),
            _ => opts
                .workloads
                .push(arg.strip_suffix(".lua").unwrap_or(&arg).to_owned()),
        }
    }
    if opts.runs == 0 {
        return Err("--runs must be at least 1".into());
    }
    if opts.build_reference && opts.reference.is_some() {
        return Err("--build-reference cannot be combined with --reference".into());
    }
    Ok(Some(opts))
}

/// One workload's measurements for one interpreter.
#[derive(Debug, Default)]
struct Samples {
    times: Vec<Duration>,
    /// The output of the first run.
    stdout: Vec<u8>,
    /// Why a run failed, if one did.
    error: Option<String>,
}

/// One workload's results.
struct Outcome {
    name: String,
    description: String,
    reference: Samples,
    rust_lua: Samples,
    /// Why the workload failed: an error of either side or different outputs.
    error: Option<String>,
}

/// Runs the task. Returns `Ok(true)` if every workload ran and both
/// interpreters printed the same output.
pub fn run(args: Vec<String>) -> Result<bool> {
    let Some(opts) = parse_args(args)? else {
        return Ok(true);
    };
    let root = workspace_root();
    let work_dir = target_dir(&root).join("bench");
    fs::create_dir_all(&work_dir)
        .map_err(|e| format!("cannot create {}: {e}", work_dir.display()))?;
    let bench_dir = root.join(BENCH_DIR);
    let workloads = select(&list_workloads(&bench_dir)?, &opts.workloads)?;

    // Fail before the build if a profiler is missing.
    profile::check_tools(opts.mode)?;
    let cargo_profile = if opts.mode == Mode::Time {
        "release"
    } else {
        profile::CARGO_PROFILE
    };
    let rust_lua = lua_tests::build_cli(&root, cargo_profile, None)?;
    let reference = reference(&opts, &root, &work_dir)?;
    let compile_args = if workloads.iter().any(|w| w == COMPILE) {
        suite_files(&root, &work_dir)?
    } else {
        Vec::new()
    };
    if opts.mode != Mode::Time {
        let setup = profile::Setup {
            rust_lua: &rust_lua,
            reference: &reference,
            bench_dir: &bench_dir,
            work_dir: &work_dir,
            compile_args: &compile_args,
        };
        return profile::run(&opts, &setup, &workloads);
    }

    let reference_version = version(&reference);
    let rust_lua_version = version(&rust_lua);
    println!("reference: {} ({reference_version})", reference.display());
    println!("rust-lua:  {} ({rust_lua_version})", rust_lua.display());

    let mut outcomes = Vec::new();
    for name in &workloads {
        let script = bench_dir.join(format!("{name}.lua"));
        let args: &[PathBuf] = if name == COMPILE { &compile_args } else { &[] };
        print!("{name}: ");
        let reference = measure(&reference, &script, args, &bench_dir, &opts);
        print!("lua5.5 {}, ", fmt_secs(median(&reference.times)));
        let rust_lua = measure(&rust_lua, &script, args, &bench_dir, &opts);
        println!("rust-lua {}", fmt_secs(median(&rust_lua.times)));
        let error = match (&reference.error, &rust_lua.error) {
            (Some(e), _) => Some(format!("reference: {e}")),
            (None, Some(e)) => Some(format!("rust-lua: {e}")),
            (None, None) if reference.stdout != rust_lua.stdout => Some(format!(
                "different output: reference printed {:?}, rust-lua printed {:?}",
                String::from_utf8_lossy(&reference.stdout),
                String::from_utf8_lossy(&rust_lua.stdout),
            )),
            (None, None) => None,
        };
        if let Some(error) = &error {
            eprintln!("{name}: FAILED: {error}");
        }
        outcomes.push(Outcome {
            description: description(&script),
            name: name.clone(),
            reference,
            rust_lua,
            error,
        });
    }

    let markdown = markdown_report(&outcomes, &reference_version, &rust_lua_version, &opts);
    println!("\n{markdown}");
    let md_path = opts
        .markdown
        .clone()
        .unwrap_or_else(|| work_dir.join("report.md"));
    write(&md_path, markdown.as_bytes())?;
    let json_path = opts
        .json
        .clone()
        .unwrap_or_else(|| work_dir.join("results.json"));
    let json = json_report(&outcomes, &reference_version, &rust_lua_version, &opts);
    let json = serde_json::to_string_pretty(&json).map_err(|e| e.to_string())?;
    write(&json_path, json.as_bytes())?;
    println!(
        "Markdown report: {}\nJSON report: {}",
        md_path.display(),
        json_path.display()
    );
    Ok(outcomes.iter().all(|o| o.error.is_none()))
}

/// The workloads in `dir`: the names of its `*.lua` files, sorted.
fn list_workloads(dir: &Path) -> Result<Vec<String>> {
    let entries = fs::read_dir(dir).map_err(|e| format!("cannot read {}: {e}", dir.display()))?;
    let mut names = Vec::new();
    for entry in entries {
        let path = entry.map_err(|e| e.to_string())?.path();
        if path.extension().is_some_and(|ext| ext == "lua") {
            if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
                names.push(stem.to_owned());
            }
        }
    }
    names.sort();
    if names.is_empty() {
        return Err(format!("no workloads in {}", dir.display()));
    }
    Ok(names)
}

/// The `requested` workloads (all if none), checked against `available`.
fn select(available: &[String], requested: &[String]) -> Result<Vec<String>> {
    if requested.is_empty() {
        return Ok(available.to_vec());
    }
    for name in requested {
        if !available.contains(name) {
            return Err(format!(
                "unknown workload `{name}` (available: {})",
                available.join(", ")
            ));
        }
    }
    Ok(requested.to_vec())
}

/// A workload's description: its first line without the leading `-- `.
fn description(script: &Path) -> String {
    fs::read_to_string(script)
        .ok()
        .and_then(|text| {
            text.lines()
                .next()
                .and_then(|l| l.strip_prefix("--"))
                .map(|l| l.trim().to_owned())
        })
        .unwrap_or_default()
}

/// The reference interpreter: `--reference`, `lua5.5` from PATH, or the
/// pinned source release, built.
fn reference(opts: &Options, root: &Path, work_dir: &Path) -> Result<PathBuf> {
    if let Some(path) = &opts.reference {
        if path.components().count() == 1 && !path.exists() {
            return Ok(path.clone());
        }
        return fs::canonicalize(path).map_err(|e| format!("cannot find {}: {e}", path.display()));
    }
    if !opts.build_reference {
        let installed = PathBuf::from("lua5.5");
        if !version(&installed).is_empty() {
            return Ok(installed);
        }
        println!("lua5.5 is not in PATH, building the reference from source");
    }
    build_reference(root, work_dir)
}

/// Downloads (or reuses) the pinned Lua source release and builds it in
/// `work_dir` unless its binary is already there.
fn build_reference(root: &Path, work_dir: &Path) -> Result<PathBuf> {
    let src = work_dir.join(LUA_NAME);
    let binary = src.join("src").join("lua");
    if binary.is_file() {
        println!("using built {}", binary.display());
        return Ok(binary);
    }
    let archive = cache_dir(root)
        .join("bench")
        .join(format!("{LUA_NAME}.tar.gz"));
    download::fetch(LUA_URL, LUA_SHA256, &archive)?;
    if src.exists() {
        fs::remove_dir_all(&src).map_err(|e| format!("cannot remove {}: {e}", src.display()))?;
    }
    let file =
        File::open(&archive).map_err(|e| format!("cannot open {}: {e}", archive.display()))?;
    tar::Archive::new(flate2::read::GzDecoder::new(file))
        .unpack(work_dir)
        .map_err(|e| format!("cannot unpack {}: {e}", archive.display()))?;
    println!("building Lua {LUA_VERSION} in {}", src.display());
    // `posix` needs no readline, which the CI image does not have.
    let status = Command::new("make")
        .arg("-C")
        .arg(&src)
        .arg("posix")
        .status()
        .map_err(|e| format!("cannot run make ({e}); building Lua needs make and a C compiler"))?;
    if !status.success() || !binary.is_file() {
        return Err(format!("building Lua {LUA_VERSION} failed ({status})"));
    }
    Ok(binary)
}

/// The files `compile.lua` loads: every top-level `*.lua` file of the
/// official test suite, unpacked into `work_dir`.
fn suite_files(root: &Path, work_dir: &Path) -> Result<Vec<PathBuf>> {
    let archive = cache_dir(root)
        .join(CACHE_SUBDIR)
        .join(format!("{SUITE_NAME}.tar.gz"));
    download::fetch(SUITE_URL, SUITE_SHA256, &archive)?;
    let suite_dir = lua_tests::unpack(&archive, work_dir)?;
    let entries = fs::read_dir(&suite_dir)
        .map_err(|e| format!("cannot read {}: {e}", suite_dir.display()))?;
    let mut files = Vec::new();
    for entry in entries {
        let path = entry.map_err(|e| e.to_string())?.path();
        if path.is_file() && path.extension().is_some_and(|ext| ext == "lua") {
            files.push(path);
        }
    }
    files.sort();
    Ok(files)
}

/// The first line of `<lua> -v` without the copyright notice, or an empty
/// string if it cannot run.
fn version(lua: &Path) -> String {
    Command::new(lua)
        .arg("-v")
        .stdin(Stdio::null())
        .output()
        .ok()
        .filter(|out| out.status.success())
        .and_then(|out| {
            String::from_utf8_lossy(&out.stdout)
                .lines()
                .next()
                .map(|line| line.split("  Copyright").next().unwrap_or(line).to_owned())
        })
        .unwrap_or_default()
}

/// Runs `script` with `lua` `opts.warmup + opts.runs` times and times the
/// last `opts.runs`. Stops at the first failing run.
fn measure(lua: &Path, script: &Path, args: &[PathBuf], dir: &Path, opts: &Options) -> Samples {
    let mut samples = Samples::default();
    for i in 0..opts.warmup + opts.runs {
        let mut cmd = Command::new(lua);
        cmd.arg(script)
            .args(args)
            .current_dir(dir)
            .stdin(Stdio::null());
        for var in LUA_ENV_VARS {
            cmd.env_remove(var);
        }
        let start = Instant::now();
        let output = cmd.output();
        let elapsed = start.elapsed();
        let output = match output {
            Ok(output) => output,
            Err(e) => {
                samples.error = Some(format!("cannot run {}: {e}", lua.display()));
                return samples;
            }
        };
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            samples.error = Some(format!(
                "exited with {}: {}",
                output.status,
                stderr.lines().next().unwrap_or("")
            ));
            return samples;
        }
        if i == 0 {
            samples.stdout = output.stdout;
        }
        if i >= opts.warmup {
            samples.times.push(elapsed);
        }
    }
    samples
}

/// The median of `times` (the mean of the middle two for an even count), or
/// zero for none.
fn median(times: &[Duration]) -> Duration {
    let mut sorted = times.to_vec();
    sorted.sort();
    match sorted.len() {
        0 => Duration::ZERO,
        n if n % 2 == 1 => sorted[n / 2],
        n => (sorted[n / 2 - 1] + sorted[n / 2]) / 2,
    }
}

/// The geometric mean of `ratios`, or `None` for none.
fn geometric_mean(ratios: &[f64]) -> Option<f64> {
    if ratios.is_empty() {
        return None;
    }
    let log_sum: f64 = ratios.iter().map(|r| r.ln()).sum();
    #[allow(clippy::cast_precision_loss)]
    Some((log_sum / ratios.len() as f64).exp())
}

/// `rust-lua / reference` of the medians, for a workload that succeeded.
fn ratio(outcome: &Outcome) -> Option<f64> {
    if outcome.error.is_some() {
        return None;
    }
    let reference = median(&outcome.reference.times).as_secs_f64();
    let rust_lua = median(&outcome.rust_lua.times).as_secs_f64();
    (reference > 0.0).then(|| rust_lua / reference)
}

fn fmt_secs(d: Duration) -> String {
    format!("{:.3} s", d.as_secs_f64())
}

fn markdown_report(
    outcomes: &[Outcome],
    reference_version: &str,
    rust_lua_version: &str,
    opts: &Options,
) -> String {
    let mut md = String::from("## rust-lua vs. reference Lua\n\n");
    md += &format!(
        "Reference: {reference_version}. rust-lua: {rust_lua_version} (release build). \
         Median wall-clock time of {} runs after {} warm-up runs; ratio = rust-lua / \
         reference (lower is better).\n\n",
        opts.runs, opts.warmup
    );
    md += "| Workload | What | Reference | rust-lua | Ratio |\n|---|---|---:|---:|---:|\n";
    let mut ratios = Vec::new();
    for o in outcomes {
        let ratio_cell = match (ratio(o), &o.error) {
            (Some(r), _) => {
                ratios.push(r);
                format!("{r:.2}x")
            }
            (None, Some(_)) => "FAILED".into(),
            (None, None) => "-".into(),
        };
        md += &format!(
            "| `{}` | {} | {} | {} | {ratio_cell} |\n",
            o.name,
            o.description,
            fmt_secs(median(&o.reference.times)),
            fmt_secs(median(&o.rust_lua.times)),
        );
    }
    if let Some(mean) = geometric_mean(&ratios) {
        md += &format!("| **Geometric mean** | | | | **{mean:.2}x** |\n");
    }
    for o in outcomes {
        if let Some(error) = &o.error {
            md += &format!("\n`{}` failed: {error}\n", o.name);
        }
    }
    md
}

fn json_report(
    outcomes: &[Outcome],
    reference_version: &str,
    rust_lua_version: &str,
    opts: &Options,
) -> serde_json::Value {
    let secs = |times: &[Duration]| times.iter().map(Duration::as_secs_f64).collect::<Vec<_>>();
    let side = |s: &Samples| {
        json!({
            "median_s": median(&s.times).as_secs_f64(),
            "min_s": s.times.iter().min().copied().unwrap_or_default().as_secs_f64(),
            "samples_s": secs(&s.times),
            "error": s.error,
        })
    };
    let ratios: Vec<f64> = outcomes.iter().filter_map(ratio).collect();
    json!({
        "reference": reference_version,
        "rust_lua": rust_lua_version,
        "rustc": rustc_version(),
        "runs": opts.runs,
        "warmup": opts.warmup,
        "geometric_mean_ratio": geometric_mean(&ratios),
        "workloads": outcomes.iter().map(|o| json!({
            "name": o.name,
            "description": o.description,
            "reference": side(&o.reference),
            "rust_lua": side(&o.rust_lua),
            "ratio": ratio(o),
            "error": o.error,
        })).collect::<Vec<_>>(),
    })
}

fn rustc_version() -> String {
    let rustc = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
    Command::new(rustc)
        .arg("-V")
        .output()
        .ok()
        .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_owned())
        .unwrap_or_default()
}

fn write(path: &Path, bytes: &[u8]) -> Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    }
    fs::write(path, bytes).map_err(|e| format!("cannot write {}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(args: &[&str]) -> Vec<String> {
        args.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn options_parse() {
        let opts = parse_args(strings(&[
            "--runs",
            "3",
            "--warmup",
            "0",
            "--reference",
            "/usr/bin/lua5.5",
            "fib.lua",
            "nbody",
        ]))
        .unwrap()
        .unwrap();
        assert_eq!(opts.runs, 3);
        assert_eq!(opts.warmup, 0);
        assert_eq!(opts.reference, Some(PathBuf::from("/usr/bin/lua5.5")));
        assert_eq!(opts.workloads, ["fib", "nbody"]);
        assert!(parse_args(strings(&["--help"])).unwrap().is_none());
        assert!(parse_args(strings(&["--runs", "0"])).is_err());
        assert!(parse_args(strings(&["--runs", "x"])).is_err());
        assert!(parse_args(strings(&["--bogus"])).is_err());
        assert!(parse_args(strings(&["--build-reference", "--reference", "lua"])).is_err());
        assert_eq!(opts.mode, Mode::Time);
        let perf = parse_args(strings(&["--perf", "fib"])).unwrap().unwrap();
        assert_eq!(
            (perf.mode, perf.workloads),
            (Mode::Perf, vec!["fib".to_owned()])
        );
        let cg = parse_args(strings(&["--callgrind", "--callgrind"]))
            .unwrap()
            .unwrap();
        assert_eq!(cg.mode, Mode::Callgrind);
        assert!(parse_args(strings(&["--perf", "--callgrind"])).is_err());
    }

    #[test]
    fn median_and_geometric_mean() {
        let ms = |v: &[u64]| {
            v.iter()
                .map(|&m| Duration::from_millis(m))
                .collect::<Vec<_>>()
        };
        assert_eq!(median(&ms(&[])), Duration::ZERO);
        assert_eq!(median(&ms(&[30, 10, 20])), Duration::from_millis(20));
        assert_eq!(median(&ms(&[40, 10, 20, 30])), Duration::from_millis(25));
        assert_eq!(geometric_mean(&[]), None);
        let g = geometric_mean(&[2.0, 8.0]).unwrap();
        assert!((g - 4.0).abs() < 1e-12, "{g}");
    }

    #[test]
    fn committed_workloads_are_described() {
        let dir = workspace_root().join(BENCH_DIR);
        let names = list_workloads(&dir).unwrap();
        assert!(names.contains(&COMPILE.to_owned()));
        for name in &names {
            let script = dir.join(format!("{name}.lua"));
            assert!(
                !description(&script).is_empty(),
                "{name}.lua must start with a `-- description` line"
            );
        }
        assert!(select(&names, &strings(&["fib"])).is_ok());
        assert!(select(&names, &strings(&["nope"])).is_err());
    }

    #[test]
    fn pinned_source_is_consistent() {
        assert!(LUA_URL.ends_with(&format!("{LUA_NAME}.tar.gz")));
        assert!(LUA_NAME.ends_with(LUA_VERSION));
        assert_eq!(LUA_SHA256.len(), 64);
    }
}
