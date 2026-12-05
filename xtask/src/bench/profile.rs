//! `cargo xtask bench --perf` and `--callgrind`: profiles the workloads
//! instead of timing them.
//!
//! Both modes build `rust-lua` with the `profiling` Cargo profile (the release
//! settings plus debug info, not stripped) so profilers can name its Rust functions, and run every selected workload
//! once with `bench/` as the working directory. As in timing mode, a workload
//! fails if an interpreter errors or the two print different output.
//!
//! - `--perf` runs rust-lua under `perf record --call-graph dwarf
//!   --user-callchains` and writes `target/bench/perf/<workload>.data`, the
//!   `perf report --stdio` top list `<workload>.txt` (self time per symbol)
//!   and the folded stacks `<workload>.folded` (`frame;frame;... count`,
//!   folded here from `perf script`, weighted by the sample period, root
//!   first; a sample perf could not unwind gets the frame `[no stack]`),
//!   which any flame graph renderer reads. DWARF unwinding is used because
//!   the release build has no frame pointers, so `--call-graph fp` would cut
//!   most stacks short; it copies 32 KiB of stack per sample (with perf's
//!   default 8 KiB, the frames from `main` down to `State::execute` do not
//!   fit and most samples get no call chain) at 1000 samples per second. `--user-callchains` keeps sampling working
//!   with `kernel.perf_event_paranoid = 2`, which forbids kernel call chains.
//!   The reference only runs once, unprofiled, to compare the output.
//! - `--callgrind` runs both interpreters under `valgrind --tool=callgrind`
//!   and writes `target/bench/callgrind/<workload>.<interp>.out` plus its
//!   `callgrind_annotate` listing (`.txt`), and a report with the total
//!   instruction count (Ir) per workload and the rust-lua / reference ratio
//!   (`report.md`, `results.json`). Ir is deterministic, unlike time, so the
//!   ratio is comparable between machines and runs. Callgrind is about 50
//!   times slower than a native run.
//!
//! With `--memory-limit`, rust-lua runs with `RUST_LUA_MEMORY_LIMIT` set, so
//! both modes profile the memory-limited state.

use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use serde_json::json;

use super::{
    MEMORY_LIMIT_VAR, Mode, Options, Result, geometric_mean, rustc_version, version, write,
};
use crate::lua_tests::LUA_ENV_VARS;

/// The Cargo profile the profiling modes build `rust-lua` with.
pub(super) const CARGO_PROFILE: &str = "profiling";
/// `perf record --call-graph`: DWARF unwinding with a 32 KiB copy of the
/// user stack per sample. With perf's default of 8 KiB most samples of
/// `State::execute` have no call chain at all: the frames from `main` (which
/// holds the `Lua` state) down to `execute` (about 0.9 KiB itself) do not
/// fit.
const PERF_CALL_GRAPH: &str = "dwarf,32768";
/// `perf record -F`: samples per second. 1 kHz keeps a `.data` file of a
/// multi-second workload, at 32 KiB per sample, below a few hundred MB.
const PERF_FREQUENCY: &str = "1000";
/// The frame folded stacks get for a sample perf could not unwind.
const NO_STACK: &str = "[no stack]";
/// The highest `kernel.perf_event_paranoid` that allows sampling one's own
/// processes in user space.
const MAX_PARANOID: i64 = 2;
/// Where Linux exposes the setting.
const PARANOID_PATH: &str = "/proc/sys/kernel/perf_event_paranoid";

/// What the profiling run works on.
pub(super) struct Setup<'a> {
    pub rust_lua: &'a Path,
    pub reference: &'a Path,
    pub bench_dir: &'a Path,
    pub work_dir: &'a Path,
    /// The arguments of the `compile` workload.
    pub compile_args: &'a [PathBuf],
    /// `--memory-limit`: the heap limit rust-lua runs with.
    pub memory_limit: Option<u64>,
}

impl Setup<'_> {
    /// A command for `program` in `bench/`, without the `LUA_*`
    /// environment variables and with the heap limit of `--memory-limit`
    /// (which the reference ignores).
    fn command(&self, program: impl AsRef<std::ffi::OsStr>) -> Command {
        let mut cmd = Command::new(program);
        cmd.current_dir(self.bench_dir).stdin(Stdio::null());
        for var in LUA_ENV_VARS {
            cmd.env_remove(var);
        }
        match self.memory_limit {
            Some(limit) => cmd.env(MEMORY_LIMIT_VAR, limit.to_string()),
            None => cmd.env_remove(MEMORY_LIMIT_VAR),
        };
        cmd
    }

    /// The interpreter arguments of `workload`: the script and, for
    /// `compile`, the suite files.
    fn lua_args(&self, workload: &str) -> Vec<PathBuf> {
        let mut args = vec![self.bench_dir.join(format!("{workload}.lua"))];
        if workload == super::COMPILE {
            args.extend_from_slice(self.compile_args);
        }
        args
    }
}

/// Fails with a clear message if the profiler `mode` needs is missing or not
/// allowed to run. Timing mode needs nothing.
pub(super) fn check_tools(mode: Mode) -> Result<()> {
    match mode {
        Mode::Time => Ok(()),
        Mode::Perf => {
            require_tool(
                "perf",
                "--perf needs `perf` (linux-tools / the `perf` package)",
            )?;
            match fs::read_to_string(PARANOID_PATH) {
                Ok(text) => check_paranoid(&text),
                // Not Linux, or /proc is hidden: let perf itself report it.
                Err(_) => Ok(()),
            }
        }
        Mode::Callgrind => {
            require_tool("valgrind", "--callgrind needs `valgrind`")?;
            require_tool(
                "callgrind_annotate",
                "--callgrind needs `callgrind_annotate` (part of valgrind)",
            )
        }
    }
}

/// Fails with `hint` unless `tool --version` can be started. Its exit status
/// is ignored: `callgrind_annotate --version` exits with 255.
fn require_tool(tool: &str, hint: &str) -> Result<()> {
    Command::new(tool)
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(drop)
        .map_err(|e| format!("cannot run `{tool}` ({e}): {hint}"))
}

/// Checks the content of `perf_event_paranoid`.
fn check_paranoid(text: &str) -> Result<()> {
    let level: i64 = text
        .trim()
        .parse()
        .map_err(|_| format!("cannot parse {PARANOID_PATH} ({:?})", text.trim()))?;
    if level > MAX_PARANOID {
        return Err(format!(
            "kernel.perf_event_paranoid is {level}, which forbids perf sampling; \
             allow it with `sudo sysctl kernel.perf_event_paranoid={MAX_PARANOID}`"
        ));
    }
    Ok(())
}

/// Runs the profiling `opts.mode` on `workloads`. Returns `Ok(true)` if every
/// workload ran and both interpreters printed the same output.
pub(super) fn run(opts: &Options, setup: &Setup, workloads: &[String]) -> Result<bool> {
    let reference_version = version(setup.reference);
    let rust_lua_version = version(setup.rust_lua);
    println!(
        "reference: {} ({reference_version})",
        setup.reference.display()
    );
    println!(
        "rust-lua:  {} ({rust_lua_version}, `{CARGO_PROFILE}` profile)",
        setup.rust_lua.display()
    );
    if let Some(limit) = setup.memory_limit {
        println!("limit:     {MEMORY_LIMIT_VAR}={limit} (rust-lua runs with this heap limit)");
    }
    match opts.mode {
        Mode::Perf => perf(setup, workloads),
        Mode::Callgrind => callgrind(setup, workloads, &reference_version, &rust_lua_version),
        Mode::Time => unreachable!("timing mode does not profile"),
    }
}

/// The output of a finished run, or why it failed.
fn finished(output: std::io::Result<Output>, what: &str) -> Result<Output> {
    let output = output.map_err(|e| format!("cannot run {what}: {e}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let line = stderr
            .lines()
            .rev()
            .find(|l| !l.trim().is_empty())
            .unwrap_or("");
        return Err(format!("{what} exited with {}: {line}", output.status));
    }
    Ok(output)
}

/// Why the outputs differ, if they do.
fn compare(reference: &[u8], rust_lua: &[u8]) -> Option<String> {
    (reference != rust_lua).then(|| {
        format!(
            "different output: reference printed {:?}, rust-lua printed {:?}",
            String::from_utf8_lossy(reference),
            String::from_utf8_lossy(rust_lua),
        )
    })
}

/// `--perf`: samples rust-lua on every workload.
fn perf(setup: &Setup, workloads: &[String]) -> Result<bool> {
    let out_dir = setup.work_dir.join("perf");
    fs::create_dir_all(&out_dir)
        .map_err(|e| format!("cannot create {}: {e}", out_dir.display()))?;
    let mut ok = true;
    for name in workloads {
        print!("{name}: ");
        match perf_one(setup, name, &out_dir) {
            Ok(top) => println!("{top}"),
            Err(e) => {
                println!("FAILED");
                eprintln!("{name}: FAILED: {e}");
                ok = false;
            }
        }
    }
    println!("perf output: {}", out_dir.display());
    Ok(ok)
}

/// Profiles one workload; returns a one-line summary (the hottest symbol).
fn perf_one(setup: &Setup, name: &str, out_dir: &Path) -> Result<String> {
    let reference = finished(
        setup
            .command(setup.reference)
            .args(setup.lua_args(name))
            .output(),
        "the reference",
    )?;
    let data = out_dir.join(format!("{name}.data"));
    let rust_lua = finished(
        setup
            .command("perf")
            .args([
                "record",
                "--call-graph",
                PERF_CALL_GRAPH,
                "--user-callchains",
            ])
            .args(["-F", PERF_FREQUENCY, "-o"])
            .arg(&data)
            .arg("--")
            .arg(setup.rust_lua)
            .args(setup.lua_args(name))
            .output(),
        "perf record",
    )?;
    if let Some(error) = compare(&reference.stdout, &rust_lua.stdout) {
        return Err(error);
    }

    let report = finished(
        Command::new("perf")
            .args(["report", "--stdio", "--no-children", "-g", "none"])
            .args(["--sort", "dso,symbol", "--percent-limit", "0.1", "-i"])
            .arg(&data)
            .stdin(Stdio::null())
            .output(),
        "perf report",
    )?;
    write(&out_dir.join(format!("{name}.txt")), &report.stdout)?;

    let script = finished(
        Command::new("perf")
            .args(["script", "-F", "comm,period,ip,sym", "-i"])
            .arg(&data)
            .stdin(Stdio::null())
            .output(),
        "perf script",
    )?;
    let folded = fold_stacks(&String::from_utf8_lossy(&script.stdout));
    write(&out_dir.join(format!("{name}.folded")), folded.as_bytes())?;

    let report = String::from_utf8_lossy(&report.stdout);
    Ok(top_symbol(&report).map_or_else(
        || "no samples".to_owned(),
        |(pct, sym)| format!("hottest {sym} ({pct})"),
    ))
}

/// Folds the output of `perf script -F comm,period,ip,sym` into one line
/// per distinct stack, `comm;root;...;leaf weight`, sorted, where the weight
/// is the sum of the sample periods. A sample is a header line `comm period`
/// followed by one indented `address symbol` line per frame, leaf first, and
/// a blank line. `;` inside a symbol becomes `:` so it cannot split a frame.
pub(super) fn fold_stacks(script: &str) -> String {
    use std::collections::BTreeMap;
    let mut stacks: BTreeMap<String, u64> = BTreeMap::new();
    let mut flush = |header: &mut Option<(String, u64)>, frames: &mut Vec<String>| {
        if let Some((comm, period)) = header.take() {
            let mut key = comm;
            if frames.is_empty() {
                key.push(';');
                key.push_str(NO_STACK);
            }
            for frame in frames.iter().rev() {
                key.push(';');
                key.push_str(frame);
            }
            *stacks.entry(key).or_default() += period;
        }
        frames.clear();
    };
    let mut header: Option<(String, u64)> = None;
    let mut frames = Vec::new();
    for line in script.lines() {
        if line.trim().is_empty() {
            flush(&mut header, &mut frames);
        } else if line.starts_with(char::is_whitespace) {
            // `    55e2c45fec74 luaC_newobjdt (inlined)`
            let frame = line.trim_start();
            let symbol = frame
                .split_once(char::is_whitespace)
                .map_or("[unknown]", |(_, sym)| sym.trim());
            let symbol = symbol.strip_suffix(" (inlined)").unwrap_or(symbol);
            frames.push(symbol.replace(';', ":"));
        } else {
            flush(&mut header, &mut frames);
            // `rust-lua     124999 ` (the command may contain spaces)
            let line = line.trim_end();
            let (comm, period) = line.rsplit_once(char::is_whitespace).unwrap_or((line, "1"));
            let period = period.parse().unwrap_or(1);
            header = Some((comm.trim().replace(';', ":"), period));
        }
    }
    flush(&mut header, &mut frames);
    let mut out = String::new();
    for (stack, weight) in stacks {
        let _ = writeln!(out, "{stack} {weight}");
    }
    out
}

/// The first entry of a `perf report --stdio` listing: (overhead, symbol).
fn top_symbol(report: &str) -> Option<(String, String)> {
    report
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty() && !l.starts_with('#'))
        .and_then(|l| {
            let pct = l.split_whitespace().next()?.to_owned();
            // The symbol ends where perf's padding (and the IPC columns) start.
            let sym = l.split_once("[.] ").map_or(l, |(_, s)| s);
            let sym = sym.split("  ").next().unwrap_or(sym).trim().to_owned();
            Some((pct, sym))
        })
}

/// One workload's callgrind results.
struct Counts {
    name: String,
    reference: Option<u64>,
    rust_lua: Option<u64>,
    error: Option<String>,
}

impl Counts {
    /// `rust-lua / reference` instructions, for a workload that succeeded.
    #[allow(clippy::cast_precision_loss)]
    fn ratio(&self) -> Option<f64> {
        match (self.error.as_ref(), self.reference, self.rust_lua) {
            (None, Some(r), Some(l)) if r > 0 => Some(l as f64 / r as f64),
            _ => None,
        }
    }
}

/// `--callgrind`: counts the instructions of both interpreters per workload.
fn callgrind(
    setup: &Setup,
    workloads: &[String],
    reference_version: &str,
    rust_lua_version: &str,
) -> Result<bool> {
    let out_dir = setup.work_dir.join("callgrind");
    fs::create_dir_all(&out_dir)
        .map_err(|e| format!("cannot create {}: {e}", out_dir.display()))?;
    let mut results = Vec::new();
    for name in workloads {
        print!("{name}: ");
        let mut counts = Counts {
            name: name.clone(),
            reference: None,
            rust_lua: None,
            error: None,
        };
        let reference = callgrind_one(setup, name, setup.reference, "reference", &out_dir);
        let rust_lua = callgrind_one(setup, name, setup.rust_lua, "rust-lua", &out_dir);
        match (reference, rust_lua) {
            (Err(e), _) => counts.error = Some(format!("reference: {e}")),
            (Ok(_), Err(e)) => counts.error = Some(format!("rust-lua: {e}")),
            (Ok((ref_ir, ref_out)), Ok((lua_ir, lua_out))) => {
                counts.reference = Some(ref_ir);
                counts.rust_lua = Some(lua_ir);
                counts.error = compare(&ref_out, &lua_out);
            }
        }
        match (&counts.error, counts.ratio()) {
            (Some(e), _) => {
                println!("FAILED");
                eprintln!("{name}: FAILED: {e}");
            }
            (None, ratio) => println!(
                "lua5.5 {} Ir, rust-lua {} Ir ({})",
                fmt_count(counts.reference.unwrap_or(0)),
                fmt_count(counts.rust_lua.unwrap_or(0)),
                ratio.map_or_else(|| "-".to_owned(), |r| format!("{r:.2}x")),
            ),
        }
        results.push(counts);
    }

    let mut markdown = callgrind_markdown(&results, reference_version, rust_lua_version);
    if let Some(limit) = setup.memory_limit {
        let _ = write!(
            markdown,
            "\nrust-lua ran with `{MEMORY_LIMIT_VAR}={limit}` (`LuaBuilder::memory_limit`).\n"
        );
    }
    println!("\n{markdown}");
    write(&out_dir.join("report.md"), markdown.as_bytes())?;
    let ratios: Vec<f64> = results.iter().filter_map(Counts::ratio).collect();
    let json = json!({
        "reference": reference_version,
        "rust_lua": rust_lua_version,
        "rustc": rustc_version(),
        "cargo_profile": CARGO_PROFILE,
        "memory_limit": setup.memory_limit,
        "event": "Ir",
        "geometric_mean_ratio": geometric_mean(&ratios),
        "workloads": results.iter().map(|c| json!({
            "name": c.name,
            "reference_ir": c.reference,
            "rust_lua_ir": c.rust_lua,
            "ratio": c.ratio(),
            "error": c.error,
        })).collect::<Vec<_>>(),
    });
    let json = serde_json::to_string_pretty(&json).map_err(|e| e.to_string())?;
    write(&out_dir.join("results.json"), json.as_bytes())?;
    println!("callgrind output and report: {}", out_dir.display());
    Ok(results.iter().all(|c| c.error.is_none()))
}

/// Runs one interpreter on one workload under callgrind and annotates the
/// profile. Returns the total Ir and the program's output.
fn callgrind_one(
    setup: &Setup,
    name: &str,
    lua: &Path,
    interp: &str,
    out_dir: &Path,
) -> Result<(u64, Vec<u8>)> {
    let profile = out_dir.join(format!("{name}.{interp}.out"));
    let mut out_file = std::ffi::OsString::from("--callgrind-out-file=");
    out_file.push(&profile);
    let output = finished(
        setup
            .command("valgrind")
            .args(["--tool=callgrind", "--quiet"])
            .arg(out_file)
            .arg(lua)
            .args(setup.lua_args(name))
            .output(),
        "valgrind",
    )?;
    let text = fs::read_to_string(&profile)
        .map_err(|e| format!("cannot read {}: {e}", profile.display()))?;
    let ir = total_ir(&text).ok_or_else(|| format!("no Ir total in {}", profile.display()))?;
    let annotated = finished(
        Command::new("callgrind_annotate")
            .arg(&profile)
            .stdin(Stdio::null())
            .output(),
        "callgrind_annotate",
    )?;
    write(
        &out_dir.join(format!("{name}.{interp}.txt")),
        &annotated.stdout,
    )?;
    Ok((ir, output.stdout))
}

/// The total instruction count of a callgrind profile: the `Ir` column of
/// its `summary:` line (or, failing that, `totals:`), using the `events:`
/// line to find the column.
pub(super) fn total_ir(profile: &str) -> Option<u64> {
    let mut column = 0;
    let mut totals = None;
    for line in profile.lines() {
        if let Some(events) = line.strip_prefix("events:") {
            column = events.split_whitespace().position(|e| e == "Ir")?;
        } else if let Some(values) = line.strip_prefix("summary:") {
            return values.split_whitespace().nth(column)?.parse().ok();
        } else if let Some(values) = line.strip_prefix("totals:") {
            totals = values.split_whitespace().nth(column)?.parse().ok();
        }
    }
    totals
}

/// `1234567` as `1,234,567`.
fn fmt_count(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

fn callgrind_markdown(
    results: &[Counts],
    reference_version: &str,
    rust_lua_version: &str,
) -> String {
    let mut md = String::from("## rust-lua vs. reference Lua: instructions (callgrind)\n\n");
    let _ = write!(
        md,
        "Reference: {reference_version}. rust-lua: {rust_lua_version} (`{CARGO_PROFILE}` \
         profile). Instructions executed (Ir) in one run under valgrind's callgrind; \
         ratio = rust-lua / reference (lower is better).\n\n"
    );
    md += "| Workload | Reference Ir | rust-lua Ir | Ratio |\n|---|---:|---:|---:|\n";
    let mut ratios = Vec::new();
    let cell = |n: Option<u64>| n.map_or_else(|| "-".to_owned(), fmt_count);
    for c in results {
        let ratio = match (c.ratio(), &c.error) {
            (Some(r), _) => {
                ratios.push(r);
                format!("{r:.2}x")
            }
            (None, Some(_)) => "FAILED".into(),
            (None, None) => "-".into(),
        };
        let _ = writeln!(
            md,
            "| `{}` | {} | {} | {ratio} |",
            c.name,
            cell(c.reference),
            cell(c.rust_lua)
        );
    }
    if let Some(mean) = geometric_mean(&ratios) {
        let _ = writeln!(md, "| **Geometric mean** | | | **{mean:.2}x** |");
    }
    for c in results {
        if let Some(error) = &c.error {
            let _ = write!(md, "\n`{}` failed: {error}\n", c.name);
        }
    }
    md
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stacks_fold_root_first_weighted_by_period() {
        let script = "\
rust-lua     100
\t    55e2c45fec74 rust_lua::vm::execute::State::execute (inlined)
\t    55e2c45fe000 rust_lua::vm::State::call
\t    55e2c45fd000 main

rust-lua      50
\t    55e2c45fec74 rust_lua::vm::execute::State::execute
\t    55e2c45fe000 rust_lua::vm::State::call
\t    55e2c45fd000 main

rust-lua      7
\t    7f6a2f055e67 [unknown]
rust-lua      2

my prog       3
\t    1 <a as b>::f;x
";
        assert_eq!(
            fold_stacks(script),
            "my prog;<a as b>::f:x 3\n\
             rust-lua;[no stack] 2\n\
             rust-lua;[unknown] 7\n\
             rust-lua;main;rust_lua::vm::State::call;rust_lua::vm::execute::State::execute 150\n"
        );
        assert_eq!(fold_stacks(""), "");
    }

    #[test]
    fn ir_total_from_callgrind_profile() {
        let profile = "\
version: 1
creator: callgrind-3.25.1
events: Ir
summary: 192586933
totals: 192586933
";
        assert_eq!(total_ir(profile), Some(192_586_933));
        let multi = "events: Dr Ir\nsummary: 5 42\n";
        assert_eq!(total_ir(multi), Some(42));
        assert_eq!(total_ir("events: Ir\ntotals: 9\n"), Some(9));
        assert_eq!(total_ir("events: Dr\nsummary: 1\n"), None);
        assert_eq!(total_ir("nothing"), None);
    }

    #[test]
    fn paranoid_levels() {
        assert!(check_paranoid("2\n").is_ok());
        assert!(check_paranoid("-1").is_ok());
        let err = check_paranoid("3").unwrap_err();
        assert!(err.contains("perf_event_paranoid is 3"), "{err}");
        assert!(check_paranoid("x").is_err());
    }

    #[test]
    fn report_helpers() {
        let report = "# comment\n#\n    13.69%  rust-lua  [.] <a as b>::execute     -      -  \n";
        assert_eq!(
            top_symbol(report),
            Some(("13.69%".to_owned(), "<a as b>::execute".to_owned()))
        );
        assert_eq!(top_symbol("# only\n"), None);
        assert_eq!(fmt_count(0), "0");
        assert_eq!(fmt_count(999), "999");
        assert_eq!(fmt_count(1_234_567), "1,234,567");
        let counts = Counts {
            name: "fib".into(),
            reference: Some(100),
            rust_lua: Some(250),
            error: None,
        };
        assert_eq!(counts.ratio(), Some(2.5));
        let md = callgrind_markdown(&[counts], "Lua 5.5.1", "rust-lua 1.0.0");
        assert!(md.contains("| `fib` | 100 | 250 | 2.50x |"), "{md}");
        assert!(md.contains("**2.50x**"), "{md}");
    }

    #[test]
    fn time_mode_needs_no_tools() {
        assert!(check_tools(Mode::Time).is_ok());
        let err = require_tool("no-such-tool-for-rust-lua", "hint").unwrap_err();
        assert!(
            err.starts_with("cannot run `no-such-tool-for-rust-lua`"),
            "{err}"
        );
        assert!(err.ends_with(": hint"), "{err}");
    }
}
