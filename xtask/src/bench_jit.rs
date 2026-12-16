//! `cargo xtask bench-jit`: compares hot-loop workloads in `bench/jit/`
//! against LuaJIT.
//!
//! Each workload is a Lua script in `bench/jit/` that is valid Lua 5.1 and
//! Lua 5.5 source and prints its result through `string.format`. For every
//! workload and for the empty startup case (`-e ''`), the harness runs
//! `--warmup` untimed rounds followed by `--runs` (or `--startup-runs`) timed
//! rounds. Each round executes every engine in a fresh process with a rotating
//! engine order and checks that stdout is byte-identical across all runs and
//! engines and that stderr is empty.
//!
//! Before timing, the harness verifies that `--luajit` has its JIT enabled via
//! `assert(jit and jit.status())` and refuses to run otherwise.

use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::bench;
use crate::lua_tests;
use crate::{target_dir, workspace_root};

/// The hot-loop workload directory, relative to the workspace root.
const BENCH_JIT_DIR: &str = "bench/jit";
/// Default timed runs per workload.
const DEFAULT_RUNS: usize = 32;
/// Default timed runs for the `-e ''` startup case.
const DEFAULT_STARTUP_RUNS: usize = 200;
/// Default untimed warm-up rounds.
const DEFAULT_WARMUP: usize = 4;
/// Target gate as a fraction of LuaJIT's median wall-clock time.
const GATE_FRACTION: f64 = 0.50;

const USAGE: &str = "\
Usage: cargo xtask bench-jit [options] [WORKLOAD ...]

Runs the hot-loop workloads in bench/jit/ (all, or the named ones, without
`.lua`) plus the empty startup case (`-e ''`) across LuaJIT and one or more
additional engines. Uses a fresh process per run, rotating engine order,
warm-up rounds, and byte-identical stdout checks on every run.

Options:
  --luajit <PATH>       LuaJIT executable (default: `luajit` from PATH);
                        refused unless `jit.status()` is true
  --engine <NAME=PATH>  Additional engine to time (repeatable). If omitted,
                        uses `lua5.5` from PATH (if present) and the release
                        build of `rust-lua`
  --runs <N>            Timed runs per workload and engine (default: 32)
  --startup-runs <N>    Timed runs for the `-e ''` startup case (default: 200)
  --warmup <N>          Untimed warm-up rounds before timed runs (default: 4)
  --no-startup          Skip the `-e ''` startup case
  --align <BYTES>       Align every function of the rust-lua build to BYTES
                        (a power of two; default: 64), so code placement does
                        not move timings; built in target/align-<BYTES>/
  --no-align            Build rust-lua without function alignment
                        (--align and --no-align do not apply to --engine)
  --json <PATH>         JSON report (default: target/bench-jit/results.json)
  --markdown <PATH>     Markdown report (default: target/bench-jit/report.md)
  -h, --help            Show this message";

type Result<T> = std::result::Result<T, String>;

#[derive(Debug, PartialEq)]
struct Options {
    luajit: Option<PathBuf>,
    engines: Vec<(String, PathBuf)>,
    runs: usize,
    startup_runs: usize,
    warmup: usize,
    no_startup: bool,
    /// Function alignment of the rust-lua build in bytes (`--align`), or
    /// `None` (`--no-align`).
    align: Option<u32>,
    json: Option<PathBuf>,
    markdown: Option<PathBuf>,
    workloads: Vec<String>,
}

fn parse_args(args: Vec<String>) -> Result<Option<Options>> {
    let mut opts = Options {
        luajit: None,
        engines: Vec::new(),
        runs: DEFAULT_RUNS,
        startup_runs: DEFAULT_STARTUP_RUNS,
        warmup: DEFAULT_WARMUP,
        no_startup: false,
        align: Some(lua_tests::BENCH_FUNCTION_ALIGN),
        json: None,
        markdown: None,
        workloads: Vec::new(),
    };
    fn count(flag: &str, value: Option<String>) -> Result<usize> {
        let value = value.ok_or_else(|| format!("{flag} needs a number"))?;
        value
            .parse()
            .map_err(|_| format!("invalid {flag} value `{value}`"))
    }
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => {
                println!("{USAGE}");
                return Ok(None);
            }
            "--luajit" => {
                let path = args.next().ok_or("--luajit needs a path")?;
                opts.luajit = Some(PathBuf::from(path));
            }
            "--engine" => {
                let spec = args.next().ok_or("--engine needs NAME=PATH")?;
                let (name, path) = parse_engine_spec(&spec)?;
                if name == "luajit" {
                    return Err("--engine name `luajit` is reserved; use --luajit".into());
                }
                if opts.engines.iter().any(|(n, _)| n == &name) {
                    return Err(format!("duplicate --engine name `{name}`"));
                }
                opts.engines.push((name, path));
            }
            "--runs" => opts.runs = count("--runs", args.next())?,
            "--startup-runs" => opts.startup_runs = count("--startup-runs", args.next())?,
            "--warmup" => opts.warmup = count("--warmup", args.next())?,
            "--no-startup" => opts.no_startup = true,
            "--align" => opts.align = Some(bench::parse_align(args.next())?),
            "--no-align" => opts.align = None,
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
    if opts.startup_runs == 0 {
        return Err("--startup-runs must be at least 1".into());
    }
    Ok(Some(opts))
}

fn parse_engine_spec(spec: &str) -> Result<(String, PathBuf)> {
    let Some((name, path)) = spec.split_once('=') else {
        return Err(format!("invalid --engine `{spec}`: expected NAME=PATH"));
    };
    if name.is_empty() || path.is_empty() {
        return Err(format!("invalid --engine `{spec}`: expected NAME=PATH"));
    }
    Ok((name.to_owned(), PathBuf::from(path)))
}

/// A resolved engine participating in the benchmark.
#[derive(Debug)]
struct Engine {
    name: String,
    path: PathBuf,
    version: String,
    sha256: Option<String>,
}

/// Measurements for one workload (or the startup case) across all engines.
#[derive(Debug)]
struct CaseOutcome {
    name: String,
    description: String,
    times: Vec<Vec<Duration>>,
    errors: Vec<Option<String>>,
    error: Option<String>,
}

/// Runs the task. Returns `Ok(true)` if every workload and the startup case
/// succeeded with byte-identical output across all engines.
pub fn run(args: Vec<String>) -> Result<bool> {
    let Some(opts) = parse_args(args)? else {
        return Ok(true);
    };
    let root = workspace_root();
    let bench_dir = root.join(BENCH_JIT_DIR);
    let work_dir = target_dir(&root).join("bench-jit");
    fs::create_dir_all(&work_dir)
        .map_err(|e| format!("cannot create {}: {e}", work_dir.display()))?;

    let workloads = bench::select(&bench::list_workloads(&bench_dir)?, &opts.workloads)?;

    let luajit_path = resolve_executable(
        opts.luajit
            .as_deref()
            .unwrap_or_else(|| Path::new("luajit")),
    )?;
    verify_luajit(&luajit_path, &bench_dir)?;

    let mut engines = vec![inspect_engine("luajit", luajit_path)];
    if opts.engines.is_empty() {
        let lua55 = PathBuf::from("lua5.5");
        if !bench::version(&lua55).is_empty() {
            let resolved = resolve_executable(&lua55)?;
            engines.push(inspect_engine("lua5.5", resolved));
        }
        let rust_lua = lua_tests::build_cli_aligned(&root, "release", None, opts.align)?;
        engines.push(inspect_engine("rust-lua", rust_lua));
    } else {
        for (name, path) in &opts.engines {
            let resolved = resolve_executable(path)?;
            engines.push(inspect_engine(name, resolved));
        }
    }

    for e in &engines {
        let hash = e.sha256.as_deref().unwrap_or("-");
        println!(
            "{:<12} {} ({}) [{}]",
            e.name,
            e.path.display(),
            e.version,
            hash
        );
    }
    println!();

    let mut outcomes = Vec::with_capacity(workloads.len());
    for name in &workloads {
        let script = bench_dir.join(format!("{name}.lua"));
        let args = [script.as_os_str()];
        let outcome = measure_case(
            name,
            &bench::description(&script),
            &engines,
            &args,
            &bench_dir,
            opts.warmup,
            opts.runs,
            None,
        );
        print_case_summary(&engines, &outcome);
        outcomes.push(outcome);
    }

    let startup = if opts.no_startup {
        None
    } else {
        let args = [OsStr::new("-e"), OsStr::new("")];
        let outcome = measure_case(
            "startup",
            "Empty `-e ''` process startup",
            &engines,
            &args,
            &bench_dir,
            opts.warmup,
            opts.startup_runs,
            Some(b""),
        );
        print_case_summary(&engines, &outcome);
        Some(outcome)
    };

    let markdown = markdown_report(&engines, &outcomes, startup.as_ref(), &opts);
    println!("\n{markdown}");
    let md_path = opts
        .markdown
        .clone()
        .unwrap_or_else(|| work_dir.join("report.md"));
    bench::write(&md_path, markdown.as_bytes())?;

    let json_path = opts
        .json
        .clone()
        .unwrap_or_else(|| work_dir.join("results.json"));
    let report = json_report(&engines, &outcomes, startup.as_ref(), &opts);
    let json = serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?;
    bench::write(&json_path, json.as_bytes())?;

    println!(
        "Markdown report: {}\nJSON report: {}",
        md_path.display(),
        json_path.display()
    );
    let all_ok = outcomes.iter().all(|o| o.error.is_none())
        && startup.as_ref().is_none_or(|s| s.error.is_none());
    Ok(all_ok)
}

/// Resolves an executable path, searching `PATH` if given a bare command name.
fn resolve_executable(path: &Path) -> Result<PathBuf> {
    if path.components().count() == 1 && !path.exists() {
        if let Some(found) = find_in_path(path) {
            return Ok(fs::canonicalize(&found).unwrap_or(found));
        }
        return Ok(path.to_path_buf());
    }
    fs::canonicalize(path).map_err(|e| format!("cannot find {}: {e}", path.display()))
}

fn find_in_path(name: &Path) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn inspect_engine(name: &str, path: PathBuf) -> Engine {
    let version = bench::version(&path);
    let sha256 = sha256_file(&path).ok();
    Engine {
        name: name.to_owned(),
        path,
        version,
        sha256,
    }
}

fn sha256_file(path: &Path) -> Result<String> {
    let mut file = File::open(path).map_err(|e| format!("cannot open {}: {e}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file
            .read(&mut buf)
            .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    Ok(hex)
}

/// Refuses a LuaJIT binary whose JIT is disabled (`jit.status()` is false)
/// or that cannot run.
fn verify_luajit(luajit: &Path, dir: &Path) -> Result<()> {
    let args = [OsStr::new("-e"), OsStr::new("assert(jit and jit.status())")];
    let (_, output) = bench::run_once(luajit, &args, dir, None)?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let detail = stderr
            .lines()
            .next()
            .unwrap_or("jit.status() returned false");
        return Err(format!(
            "refusing LuaJIT `{}` with JIT disabled or unavailable ({detail})",
            luajit.display()
        ));
    }
    Ok(())
}

/// Times one workload or startup case across `engines` with rotating order and
/// per-run output checks.
#[allow(clippy::too_many_arguments)]
fn measure_case(
    name: &str,
    description: &str,
    engines: &[Engine],
    args: &[&OsStr],
    dir: &Path,
    warmup: usize,
    runs: usize,
    fixed_expected: Option<&[u8]>,
) -> CaseOutcome {
    let n = engines.len();
    let mut times: Vec<Vec<Duration>> = (0..n).map(|_| Vec::with_capacity(runs)).collect();
    let mut errors: Vec<Option<String>> = vec![None; n];
    let mut expected: Option<Vec<u8>> = fixed_expected.map(ToOwned::to_owned);
    let mut case_error: Option<String> = None;

    'rounds: for round in 0..(warmup + runs) {
        let offset = round % n;
        for step in 0..n {
            let idx = (offset + step) % n;
            let engine = &engines[idx];
            let (elapsed, output) = match bench::run_once(&engine.path, args, dir, None) {
                Ok(res) => res,
                Err(e) => {
                    errors[idx] = Some(e.clone());
                    case_error = Some(format!("{}: {e}", engine.name));
                    break 'rounds;
                }
            };
            if !output.status.success() {
                let stderr = String::from_utf8_lossy(&output.stderr);
                let msg = format!(
                    "exited with {}: {}",
                    output.status,
                    stderr.lines().next().unwrap_or("")
                );
                errors[idx] = Some(msg.clone());
                case_error = Some(format!("{}: {msg}", engine.name));
                break 'rounds;
            }
            if !output.stderr.is_empty() {
                let msg = format!(
                    "unexpected stderr: {:?}",
                    String::from_utf8_lossy(&output.stderr)
                );
                errors[idx] = Some(msg.clone());
                case_error = Some(format!("{}: {msg}", engine.name));
                break 'rounds;
            }
            match &expected {
                None => expected = Some(output.stdout),
                Some(exp) if output.stdout != *exp => {
                    let msg = format!(
                        "output mismatch: expected {:?}, got {:?}",
                        String::from_utf8_lossy(exp),
                        String::from_utf8_lossy(&output.stdout),
                    );
                    errors[idx] = Some(msg.clone());
                    case_error = Some(format!("{}: {msg}", engine.name));
                    break 'rounds;
                }
                Some(_) => {}
            }
            if round >= warmup {
                times[idx].push(elapsed);
            }
        }
    }

    CaseOutcome {
        name: name.to_owned(),
        description: description.to_owned(),
        times,
        errors,
        error: case_error,
    }
}

fn print_case_summary(engines: &[Engine], outcome: &CaseOutcome) {
    print!("{:<18}", format!("{}:", outcome.name));
    for (idx, engine) in engines.iter().enumerate() {
        if idx > 0 {
            print!(", ");
        }
        print!(
            "{} {}",
            engine.name,
            fmt_ms(bench::median(&outcome.times[idx]))
        );
    }
    println!();
    if let Some(error) = &outcome.error {
        eprintln!("{}: FAILED: {error}", outcome.name);
    }
}

fn fmt_ms(d: Duration) -> String {
    format!("{:.3} ms", d.as_secs_f64() * 1e3)
}

fn fraction_of_luajit(outcome: &CaseOutcome, idx: usize) -> Option<f64> {
    if outcome.error.is_some() {
        return None;
    }
    let lj = bench::median(&outcome.times[0]).as_secs_f64();
    let cur = bench::median(&outcome.times[idx]).as_secs_f64();
    (lj > 0.0).then(|| cur / lj)
}

fn markdown_report(
    engines: &[Engine],
    outcomes: &[CaseOutcome],
    startup: Option<&CaseOutcome>,
    opts: &Options,
) -> String {
    let mut md = String::from("## Hot-loop benchmark vs. LuaJIT\n\n");
    md += &format!(
        "Median wall-clock time of {} runs after {} warm-up rounds (fresh process per run, \
         rotating engine order, byte-identical output check on every run). Gate = {:.0}% of \
         LuaJIT's median. rust-lua function alignment: {}.\n\n",
        opts.runs,
        opts.warmup,
        GATE_FRACTION * 100.0,
        if opts.engines.is_empty() {
            bench::alignment_text(opts.align)
        } else {
            "not set (--engine)".to_owned()
        }
    );

    md += "| Workload | LuaJIT | Gate (50%) |";
    for e in &engines[1..] {
        md += &format!(" {} | {} / LJ |", e.name, e.name);
    }
    md += "\n|---|---:|---:|";
    for _ in &engines[1..] {
        md += "---:|---:|";
    }
    md += "\n";

    for o in outcomes {
        let lj = bench::median(&o.times[0]);
        let gate = Duration::from_secs_f64(lj.as_secs_f64() * GATE_FRACTION);
        md += &format!("| `{}` | {} | {} |", o.name, fmt_ms(lj), fmt_ms(gate));
        for idx in 1..engines.len() {
            let cell = if o.error.is_some() {
                "FAILED".to_owned()
            } else {
                fmt_ms(bench::median(&o.times[idx]))
            };
            let pct = match fraction_of_luajit(o, idx) {
                Some(f) => format!("{:.1}%", f * 100.0),
                None => "-".to_owned(),
            };
            md += &format!(" {cell} | {pct} |");
        }
        md += "\n";
    }

    if let Some(s) = startup {
        md += &format!(
            "\n### Startup (`-e ''`, {} runs after {} warm-up rounds)\n\n\
             | Engine | Median | Fraction of LuaJIT |\n|---|---:|---:|\n",
            opts.startup_runs, opts.warmup
        );
        for (idx, e) in engines.iter().enumerate() {
            let pct = match fraction_of_luajit(s, idx) {
                Some(f) => format!("{:.1}%", f * 100.0),
                None => "FAILED".to_owned(),
            };
            md += &format!(
                "| {} | {} | {pct} |\n",
                e.name,
                fmt_ms(bench::median(&s.times[idx]))
            );
        }
    }

    for o in outcomes.iter().chain(startup) {
        if let Some(error) = &o.error {
            md += &format!("\n`{}` failed: {error}\n", o.name);
        }
    }
    md
}

fn json_report(
    engines: &[Engine],
    outcomes: &[CaseOutcome],
    startup: Option<&CaseOutcome>,
    opts: &Options,
) -> Value {
    let case_json = |o: &CaseOutcome| {
        let lj_ms = bench::median(&o.times[0]).as_secs_f64() * 1e3;
        let mut per_engine = Map::new();
        for (idx, e) in engines.iter().enumerate() {
            let mut obj = match bench::samples_json(&o.times[idx], o.errors[idx].as_deref()) {
                Value::Object(map) => map,
                _ => unreachable!(),
            };
            obj.insert(
                "median_ms".to_owned(),
                json!(bench::median(&o.times[idx]).as_secs_f64() * 1e3),
            );
            obj.insert(
                "fraction_of_luajit".to_owned(),
                json!(fraction_of_luajit(o, idx)),
            );
            per_engine.insert(e.name.clone(), Value::Object(obj));
        }
        json!({
            "name": o.name,
            "description": o.description,
            "gate_ms": lj_ms * GATE_FRACTION,
            "engines": Value::Object(per_engine),
            "error": o.error,
        })
    };

    json!({
        "rustc": bench::rustc_version(),
        // `--align` applies to the build this command makes, not to `--engine`s.
        "function_alignment": if opts.engines.is_empty() {
            bench::alignment_json(opts.align)
        } else {
            json!("external")
        },
        "runs": opts.runs,
        "startup_runs": opts.startup_runs,
        "warmup": opts.warmup,
        "gate_fraction": GATE_FRACTION,
        "engines": engines.iter().map(|e| json!({
            "name": e.name,
            "path": e.path.display().to_string(),
            "version": e.version,
            "sha256": e.sha256,
        })).collect::<Vec<_>>(),
        "workloads": outcomes.iter().map(case_json).collect::<Vec<_>>(),
        "startup": startup.map(case_json),
    })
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
            "--luajit",
            "/usr/bin/luajit",
            "--engine",
            "lua5.5=/usr/bin/lua5.5",
            "--engine",
            "default=/tmp/off",
            "--runs",
            "16",
            "--startup-runs",
            "50",
            "--warmup",
            "2",
            "--no-startup",
            "--json",
            "out.json",
            "--markdown",
            "out.md",
            "sum.lua",
            "array_read",
        ]))
        .unwrap()
        .unwrap();
        assert_eq!(opts.luajit, Some(PathBuf::from("/usr/bin/luajit")));
        assert_eq!(
            opts.engines,
            vec![
                ("lua5.5".to_owned(), PathBuf::from("/usr/bin/lua5.5")),
                ("default".to_owned(), PathBuf::from("/tmp/off")),
            ]
        );
        assert_eq!(opts.runs, 16);
        assert_eq!(opts.startup_runs, 50);
        assert_eq!(opts.warmup, 2);
        assert!(opts.no_startup);
        assert_eq!(opts.json, Some(PathBuf::from("out.json")));
        assert_eq!(opts.markdown, Some(PathBuf::from("out.md")));
        assert_eq!(opts.workloads, ["sum", "array_read"]);

        assert_eq!(opts.align, Some(lua_tests::BENCH_FUNCTION_ALIGN));
        let align = |v: &[&str]| parse_args(strings(v)).map(|o| o.unwrap().align);
        assert_eq!(align(&["--align", "32"]), Ok(Some(32)));
        assert_eq!(align(&["--no-align"]), Ok(None));
        assert!(align(&["--align", "3"]).is_err());

        assert!(parse_args(strings(&["--help"])).unwrap().is_none());
        assert!(parse_args(strings(&["--runs", "0"])).is_err());
        assert!(parse_args(strings(&["--startup-runs", "0"])).is_err());
        assert!(parse_args(strings(&["--engine", "badspec"])).is_err());
        assert!(parse_args(strings(&["--engine", "=path"])).is_err());
        assert!(parse_args(strings(&["--engine", "name="])).is_err());
        assert!(parse_args(strings(&["--engine", "luajit=/usr/bin/luajit"])).is_err());
        assert!(parse_args(strings(&["--engine", "a=/bin/a", "--engine", "a=/bin/b",])).is_err());
        assert!(parse_args(strings(&["--bogus"])).is_err());
    }

    #[test]
    fn verify_luajit_rejects_non_luajit() {
        let dir = workspace_root().join(BENCH_JIT_DIR);
        assert!(verify_luajit(Path::new("/nonexistent-luajit-binary"), &dir).is_err());
        // `false` always exits non-zero, simulating a LuaJIT with JIT off.
        assert!(verify_luajit(Path::new("false"), &dir).is_err());
    }

    #[test]
    fn committed_jit_workloads_exist() {
        let dir = workspace_root().join(BENCH_JIT_DIR);
        let names = bench::list_workloads(&dir).unwrap();
        assert!(names.contains(&"sum".to_owned()));
        // A loop inside a coroutine (#118).
        assert!(names.contains(&"co_for_loop".to_owned()));
        assert!(
            names.len() >= 13,
            "expected at least 13 workloads, got {}",
            names.len()
        );
    }
}
