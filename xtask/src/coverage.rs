//! Code coverage, through cargo-llvm-cov (#51, #52).
//!
//! Two callers drive it: `cargo xtask ci test --coverage` runs the nextest suite
//! under `cargo llvm-cov`, and `cargo xtask lua-tests --coverage` builds the CLI
//! instrumented and runs the official Lua test suite as child processes, then
//! merges their profiles with `cargo llvm-cov report`.
//!
//! The pinned release is used on x86_64 Linux (the CI runners), like the
//! pinned `cargo-nextest` of the test check; elsewhere an installed
//! `cargo llvm-cov` is used. The report is meant for GitLab: the Cobertura XML
//! feeds `artifacts:reports:coverage_report` and the printed total line
//! coverage feeds the `coverage:` keyword of the job. A total below
//! [`MIN_COVERAGE`] fails the `test` check, after both reports are written.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::ci::run_command;
use crate::download;
use crate::junit::strip_ansi;
use crate::{cache_dir, target_dir};

/// Pinned cargo-llvm-cov release, used on x86_64 Linux (the CI runners).
const LLVM_COV_VERSION: &str = "0.9.1";
const LLVM_COV_URL: &str = "https://github.com/taiki-e/cargo-llvm-cov/releases/download/\
     v0.9.1/cargo-llvm-cov-x86_64-unknown-linux-musl.tar.gz";
/// SHA-256 of the archive in that release.
///
/// The release publishes no checksum file, so this is the digest of the
/// downloaded `cargo-llvm-cov-x86_64-unknown-linux-musl.tar.gz`.
const LLVM_COV_SHA256: &str = "3fca950394a3c49457657c158b1619cec8dfd2647ae5b48746734c0ab969a522";

/// Minimum total line coverage of `cargo xtask ci test --coverage`, in percent.
///
/// The gate is on the workspace total, because `#[coverage(off)]` is unstable
/// and cannot exclude individual lines. A total below it fails the `test` check,
/// while the Cobertura and lcov reports are still written.
pub const MIN_COVERAGE: f64 = 95.0;

/// Source files left out of the report: the `xtask` dev tooling, and test
/// modules (`tests/` directories and `tests.rs` files) as cargo-llvm-cov does by
/// default. The paths in the report are relative to the workspace root
/// (`--remap-path-prefix`).
pub const IGNORE_FILENAME_REGEX: &str = "(^|/)(tests|examples|benches)(/|\\.rs$)|^xtask/";

/// Arguments of `cargo llvm-cov` that drop the instrumented artifacts and the
/// profiles of earlier runs. `target/` is cached in CI, and `--no-report` keeps
/// stale data otherwise, which would show up as false coverage.
pub const CLEAN_ARGS: &[&str] = &["clean", "--workspace"];

/// Arguments that print the environment which instruments a build and gives
/// every process its own profile file (`LLVM_PROFILE_FILE` contains `%p`).
///
/// It must be read before [`clean`], and a command may only be run with it when
/// it is `report` or `clean`; cargo-llvm-cov warns about anything else, such as
/// the plain `cargo build` of the conformance harness.
pub const SHOW_ENV_ARGS: &[&str] = &["show-env", "--sh"];

/// Arguments that run the `ci` nextest profile under coverage. The JUnit report
/// goes to `target/nextest/ci/junit.xml` as in the plain run; the report itself
/// is generated afterwards with [`report_args`], also when tests failed.
pub const TEST_ARGS: &[&str] = &[
    "nextest",
    "--workspace",
    "--profile",
    "ci",
    "--locked",
    "--remap-path-prefix",
    "--no-report",
];

/// Line and region totals of a coverage report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Totals {
    pub covered: u64,
    pub valid: u64,
}

impl Totals {
    pub fn percent(&self) -> f64 {
        if self.valid == 0 {
            0.0
        } else {
            100.0 * self.covered as f64 / self.valid as f64
        }
    }

    /// The line GitLab's `coverage:` regex of `test:stable` reads.
    pub fn summary(&self) -> String {
        format!("Total line coverage: {:.1}%", self.percent())
    }

    /// The message of a failed [`MIN_COVERAGE`] gate, or `None` when the total
    /// is at or above it.
    pub fn below_minimum(&self) -> Option<String> {
        let percent = self.percent();
        if percent >= MIN_COVERAGE {
            return None;
        }
        // One decimal is the precision of [`summary`](Totals::summary). A total
        // that rounds up to the minimum (94.96%) needs the second one to show
        // why the check failed.
        let digits = if format!("{percent:.1}") == format!("{MIN_COVERAGE:.1}") {
            2
        } else {
            1
        };
        Some(format!(
            "coverage {percent:.digits$}% is below the {MIN_COVERAGE:.1}% minimum"
        ))
    }
}

/// Reads `lines-covered` and `lines-valid` from the root `<coverage>` element
/// of a Cobertura report. Only that element is searched, so the attributes of
/// `<class>` and `<package>` elements cannot be picked up by mistake.
pub fn totals(xml: &str) -> Option<Totals> {
    let rest = &xml[xml.find("<coverage ")? + "<coverage ".len()..];
    let root = &rest[..rest.find('>')?];
    Some(Totals {
        covered: attribute(root, "lines-covered")?,
        valid: attribute(root, "lines-valid")?,
    })
}

fn attribute(element: &str, name: &str) -> Option<u64> {
    let rest = &element[element.find(&format!("{name}=\""))? + name.len() + 2..];
    rest[..rest.find('"')?].parse().ok()
}

/// The `cargo llvm-cov` report arguments for `format` (`--lcov` or
/// `--cobertura`), written to `output`. `release` selects the profile the
/// instrumented binary was built with.
pub fn report_args(format: &str, output: &Path, release: bool) -> Vec<String> {
    let mut args: Vec<String> = [
        "report",
        format,
        "--remap-path-prefix",
        "--ignore-filename-regex",
        IGNORE_FILENAME_REGEX,
    ]
    .iter()
    .map(|arg| arg.to_string())
    .collect();
    if release {
        args.push("--release".to_string());
    }
    args.push("--output-path".to_string());
    args.push(output.display().to_string());
    args
}

/// Writes `cobertura.xml` and `lcov.info` into `dir` from the profiles of the
/// last instrumented run and returns the Cobertura report.
///
/// It runs after the run, so the profiles of the parts that did run are still
/// reported when the run itself failed. `env` is the environment from
/// [`show_env`] when the build was made through it: that is what tells `report`
/// which target directory to merge, instead of its own `target/llvm-cov-target`.
pub fn write_reports(
    root: &Path,
    dir: &Path,
    release: bool,
    env: Option<&[(String, String)]>,
) -> Result<String, String> {
    fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    for (format, name) in [("--cobertura", "cobertura.xml"), ("--lcov", "lcov.info")] {
        let path = dir.join(name);
        let mut cmd = command(root)?;
        if let Some(env) = env {
            apply_env(&mut cmd, env);
        }
        let run = run_command(cmd.args(report_args(format, &path, release)), false)?;
        if !run.success {
            return Err(format!(
                "cargo llvm-cov report {format} failed:\n{}",
                strip_ansi(&run.output())
            ));
        }
    }
    let cobertura = dir.join("cobertura.xml");
    fs::read_to_string(&cobertura).map_err(|e| format!("cannot read {}: {e}", cobertura.display()))
}

/// The environment that instruments a build and points every process at its own
/// profile file: the `export K='V'` lines of `cargo llvm-cov show-env --sh`.
///
/// Values are quoted by the shell syntax only when they need it, so both forms
/// are parsed. cargo-llvm-cov writes an `info:` line to stderr, which is not
/// part of the environment and is skipped here.
pub fn show_env(root: &Path) -> Result<Vec<(String, String)>, String> {
    let mut cmd = command(root)?;
    let run = run_command(cmd.args(SHOW_ENV_ARGS), false)?;
    if !run.success {
        return Err(format!(
            "cargo llvm-cov show-env --sh failed:\n{}",
            strip_ansi(&run.output())
        ));
    }
    Ok(parse_show_env(&run.stdout))
}

/// Parses the `export NAME=VALUE` lines of `cargo llvm-cov show-env --sh`,
/// removing the single quotes around values that need them. Other lines (the
/// `info:` note, blank lines) are ignored.
pub fn parse_show_env(text: &str) -> Vec<(String, String)> {
    let mut vars = Vec::new();
    for line in text.lines() {
        let Some(rest) = line.strip_prefix("export ") else {
            continue;
        };
        let Some((name, value)) = rest.split_once('=') else {
            continue;
        };
        let value = value
            .strip_prefix('\'')
            .and_then(|unquoted| unquoted.strip_suffix('\''))
            .unwrap_or(value);
        vars.push((name.to_string(), value.to_string()));
    }
    vars
}

/// Applies the variables from [`show_env`] to a command: the instrumented build
/// and the interpreter processes that write the profiles.
pub fn apply_env(cmd: &mut Command, env: &[(String, String)]) {
    cmd.envs(env.iter().map(|(name, value)| (name, value)));
}

/// Drops the profiles and the instrumented objects of earlier runs, also ones
/// restored from the CI cache, so that they cannot inflate the report.
///
/// `env` comes from [`show_env`], which points `CARGO_LLVM_COV_TARGET_DIR` at
/// `target/` itself (alongside `target/tools/`), so this always uses
/// `--workspace` rather than wiping the whole target directory.
pub fn clean(root: &Path, env: &[(String, String)]) -> Result<(), String> {
    let mut cmd = command(root)?;
    cmd.args(CLEAN_ARGS);
    apply_env(&mut cmd, env);
    let run = run_command(&mut cmd, true)?;
    if run.success {
        Ok(())
    } else {
        Err(format!(
            "cargo llvm-cov clean --workspace failed:\n{}",
            strip_ansi(&run.output())
        ))
    }
}

/// Workspace crate names whose Cargo 1.100+ `debug/build/<crate>/` directories
/// hold compiled test executables.
const WORKSPACE_CRATES: &[&str] = &["rust-lua", "rust-lua-cli", "xtask"];

/// Drops the profiles and instrumented objects of `cargo llvm-cov nextest`
/// inside its dedicated `target/llvm-cov-target` directory.
///
/// `cargo llvm-cov clean --workspace` runs `cargo clean -p` for the current
/// crate versions and feature/compiler hashes only. Because CI shares the
/// `target/` cache across branches, version bumps, feature changes and `rustc`
/// upgrades leave behind earlier test executables in `debug/deps/` (Rust <= 1.99)
/// and `debug/build/<crate>/` (Rust >= 1.100) whose zero counters dilute the
/// merged report. Removing those stale workspace artifacts (while keeping
/// compiled third-party dependencies cached) prevents that cleanly.
pub fn clean_default(root: &Path) -> Result<(), String> {
    let mut cmd = command(root)?;
    cmd.args(CLEAN_ARGS);
    let run = run_command(&mut cmd, true)?;
    if !run.success {
        return Err(format!(
            "cargo llvm-cov clean --workspace failed:\n{}",
            strip_ansi(&run.output())
        ));
    }
    let debug_dir = target_dir(root).join("llvm-cov-target/debug");
    remove_stale_workspace_artifacts(&debug_dir)?;
    Ok(())
}

/// Removes stale workspace test/binary/example executables from `debug/deps/`
/// (Rust <= 1.99), `debug/build/<workspace-crate>/` (Rust >= 1.100),
/// `debug/examples/`, and top-level binaries in `debug/`, leaving third-party
/// dependency artifacts intact.
fn remove_stale_workspace_artifacts(debug_dir: &Path) -> Result<(), String> {
    remove_stale_executables(&debug_dir.join("deps"))?;
    let examples_dir = debug_dir.join("examples");
    match fs::remove_dir_all(&examples_dir) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(format!("cannot remove {}: {e}", examples_dir.display())),
    }
    let build_dir = debug_dir.join("build");
    for crate_name in WORKSPACE_CRATES {
        let dir = build_dir.join(crate_name);
        match fs::remove_dir_all(&dir) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("cannot remove {}: {e}", dir.display())),
        }
    }
    for bin_name in ["rust-lua", "xtask", "rust-lua.exe", "xtask.exe"] {
        let path = debug_dir.join(bin_name);
        match fs::remove_file(&path) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("cannot remove {}: {e}", path.display())),
        }
    }
    Ok(())
}

/// Removes compiled test/binary executables (files with no extension, or
/// `.exe`) from a Cargo `deps/` directory while leaving `.rlib`, `.rmeta`,
/// `.so`, `.d` and other dependency artifacts intact.
fn remove_stale_executables(deps_dir: &Path) -> Result<(), String> {
    let entries = match fs::read_dir(deps_dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(format!("cannot read {}: {e}", deps_dir.display())),
    };
    for entry in entries {
        let entry =
            entry.map_err(|e| format!("cannot read entry in {}: {e}", deps_dir.display()))?;
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let is_exe = match path.extension().and_then(|ext| ext.to_str()) {
            None => true,
            Some(ext) if ext.eq_ignore_ascii_case("exe") => true,
            _ => false,
        };
        if is_exe {
            fs::remove_file(&path)
                .map_err(|e| format!("cannot remove stale executable {}: {e}", path.display()))?;
        }
    }
    Ok(())
}

/// The `RUSTFLAGS` of an instrumented build: the caller's flags plus
/// `--remap-path-prefix=<root>/=`.
///
/// `report` does not remap file names, so without this the report holds
/// absolute paths: GitLab cannot match them to repository files, and
/// [`IGNORE_FILENAME_REGEX`] misses `xtask/`.
pub fn remap_flags(root: &Path) -> String {
    remap_flags_with(root, &std::env::var("RUSTFLAGS").unwrap_or_default())
}

fn remap_flags_with(root: &Path, existing: &str) -> String {
    let mut flags = existing.to_string();
    if !flags.is_empty() {
        flags.push(' ');
    }
    flags.push_str(&format!("--remap-path-prefix={}/=", root.display()));
    flags
}

/// `cargo llvm-cov`, with the pinned tools on `PATH`: cargo finds subcommands
/// there, and cargo-llvm-cov starts `cargo nextest` the same way.
pub fn command(root: &Path) -> Result<Command, String> {
    let mut dirs = Vec::new();
    if let Some(dir) = tool_dir(root)? {
        dirs.push(dir);
    }
    if let Some(dir) = crate::ci::pinned_nextest_dir(root)? {
        dirs.push(dir);
    }

    let mut cmd = Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()));
    cmd.current_dir(root);
    cmd.arg("llvm-cov");
    let mut paths = dirs;
    paths.extend(std::env::split_paths(
        &std::env::var_os("PATH").unwrap_or_default(),
    ));
    let path = std::env::join_paths(paths).map_err(|e| format!("cannot build PATH: {e}"))?;
    cmd.env("PATH", path);
    Ok(cmd)
}

/// Makes sure the pinned cargo-llvm-cov is unpacked into `target/tools/` and
/// returns its directory, or `None` on platforms without a pinned release.
fn tool_dir(root: &Path) -> Result<Option<PathBuf>, String> {
    if !cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        return Ok(None);
    }
    let dir = target_dir(root)
        .join("tools")
        .join(format!("cargo-llvm-cov-{LLVM_COV_VERSION}"));
    // Like the other pinned tools, the archive is cached in `.cache/`, which CI
    // saves even when a job fails (#53). Check the archive on every run, not
    // only when the unpacked tool is missing: `fetch` reuses a matching file,
    // and keeping `.cache/` populated stops CI from saving an empty downloads
    // cache when `target/tools/` came from the build cache, which made the next
    // cold job download again.
    let archive = cache_dir(root)
        .join("llvm-cov")
        .join(format!("cargo-llvm-cov-{LLVM_COV_VERSION}.tar.gz"));
    download::fetch(LLVM_COV_URL, LLVM_COV_SHA256, &archive)?;
    if !dir.join("cargo-llvm-cov").exists() {
        let file = fs::File::open(&archive)
            .map_err(|e| format!("cannot open {}: {e}", archive.display()))?;
        tar::Archive::new(flate2::read::GzDecoder::new(file))
            .unpack(&dir)
            .map_err(|e| format!("cannot unpack {}: {e}", archive.display()))?;
    }
    Ok(Some(dir))
}

/// The directory of the `ci test` coverage report, `target/coverage`.
pub fn report_dir(root: &Path) -> PathBuf {
    target_dir(root).join("coverage")
}

/// The directory of the `lua-tests` coverage report,
/// `target/coverage/lua-tests`: a separate one, so a local run does not
/// overwrite the report of `ci test --coverage`.
pub fn lua_tests_report_dir(root: &Path) -> PathBuf {
    report_dir(root).join("lua-tests")
}

#[cfg(test)]
mod tests {
    use super::*;

    const COBERTURA: &str = "<?xml version=\"1.0\" ?>
<!DOCTYPE coverage SYSTEM \"https://cobertura.sourceforge.net/xml/coverage-04.dtd\">
<coverage branch-rate=\"0\" branches-covered=\"0\" branches-valid=\"0\" complexity=\"0\" line-rate=\"0.9590032154340836\" lines-covered=\"16702\" lines-valid=\"17416\" timestamp=\"1793895057\" version=\"2.0.3\">
  <sources><source>/work</source></sources>
  <packages><package name=\"rust-lua\" line-rate=\"0.9\"><classes>
    <class name=\"api\" filename=\"crates/rust-lua/src/api/mod.rs\" line-rate=\"1\" lines-covered=\"10\" lines-valid=\"10\"/>
  </classes></package></packages>
</coverage>
";

    #[test]
    fn totals_come_from_the_root_element() {
        assert_eq!(
            totals(COBERTURA),
            Some(Totals {
                covered: 16702,
                valid: 17416,
            })
        );
        assert_eq!(
            format!("{:.1}", totals(COBERTURA).unwrap().percent()),
            "95.9"
        );
        assert_eq!(
            totals(COBERTURA).unwrap().summary(),
            "Total line coverage: 95.9%"
        );
    }

    #[test]
    fn missing_or_broken_totals_are_none() {
        assert_eq!(totals(""), None);
        assert_eq!(totals("<coverage lines-covered=\"1\"/>"), None);
        assert_eq!(
            totals("<coverage lines-covered=\"x\" lines-valid=\"1\"/>"),
            None
        );
        assert_eq!(
            totals("<class lines-covered=\"1\" lines-valid=\"1\"/>"),
            None
        );
        // The class attributes are not the root's.
        assert_eq!(
            totals(
                "<coverage lines-covered=\"1\" lines-valid=\"2\"><class lines-covered=\"1\" lines-valid=\"1\"/></coverage>"
            ),
            Some(Totals {
                covered: 1,
                valid: 2,
            })
        );
    }

    #[test]
    fn no_lines_is_zero_percent() {
        let totals = Totals {
            covered: 0,
            valid: 0,
        };
        assert_eq!(totals.percent(), 0.0);
        assert_eq!(totals.summary(), "Total line coverage: 0.0%");
        assert!(totals.below_minimum().is_some());
    }

    #[test]
    fn percent_rounds_to_one_decimal_in_the_summary() {
        // 2/3 of the lines covered.
        let totals = Totals {
            covered: 2,
            valid: 3,
        };
        assert!((totals.percent() - 200.0 / 3.0).abs() < f64::EPSILON);
        assert_eq!(totals.summary(), "Total line coverage: 66.7%");
    }

    #[test]
    fn the_minimum_coverage_gate_compares_the_total() {
        // 949/1000 and 950/1000.
        assert_eq!(
            Totals {
                covered: 949,
                valid: 1000,
            }
            .below_minimum(),
            Some("coverage 94.9% is below the 95.0% minimum".to_string())
        );
        assert_eq!(
            Totals {
                covered: 950,
                valid: 1000,
            }
            .below_minimum(),
            None
        );
        assert_eq!(
            Totals {
                covered: 951,
                valid: 1000,
            }
            .below_minimum(),
            None
        );
    }

    #[test]
    fn a_total_rounding_up_to_the_minimum_keeps_two_decimals() {
        // 94.96% would print as 95.0% with the precision of `summary`.
        let totals = Totals {
            covered: 9496,
            valid: 10_000,
        };
        assert_eq!(
            totals.below_minimum(),
            Some("coverage 94.96% is below the 95.0% minimum".to_string())
        );
    }

    #[test]
    fn report_arguments_filter_and_write() {
        assert_eq!(
            report_args(
                "--cobertura",
                Path::new("/work/target/coverage/cobertura.xml"),
                false
            ),
            vec![
                "report".to_string(),
                "--cobertura".to_string(),
                "--remap-path-prefix".to_string(),
                "--ignore-filename-regex".to_string(),
                IGNORE_FILENAME_REGEX.to_string(),
                "--output-path".to_string(),
                "/work/target/coverage/cobertura.xml".to_string(),
            ]
        );
    }

    #[test]
    fn report_arguments_select_the_release_profile() {
        assert_eq!(
            report_args(
                "--lcov",
                Path::new("/work/target/coverage/lua-tests/lcov.info"),
                true
            ),
            vec![
                "report".to_string(),
                "--lcov".to_string(),
                "--remap-path-prefix".to_string(),
                "--ignore-filename-regex".to_string(),
                IGNORE_FILENAME_REGEX.to_string(),
                "--release".to_string(),
                "--output-path".to_string(),
                "/work/target/coverage/lua-tests/lcov.info".to_string(),
            ]
        );
    }

    #[test]
    fn show_env_parses_exports_and_skips_notes() {
        let text = "info: cargo-llvm-cov currently setting cfg(coverage)\n\
                    export LLVM_PROFILE_FILE='/work/target/rust-lua-opencode-%p-%8m.profraw'\n\
                    export __CARGO_LLVM_COV_RUSTC_WRAPPER=1\n\
                    export RUSTC_WRAPPER=/work/target/tools/cargo-llvm-cov-0.9.1/cargo-llvm-cov\n\
                    \n\
                    not an export\n";
        assert_eq!(
            parse_show_env(text),
            vec![
                (
                    "LLVM_PROFILE_FILE".to_string(),
                    "/work/target/rust-lua-opencode-%p-%8m.profraw".to_string()
                ),
                (
                    "__CARGO_LLVM_COV_RUSTC_WRAPPER".to_string(),
                    "1".to_string()
                ),
                (
                    "RUSTC_WRAPPER".to_string(),
                    "/work/target/tools/cargo-llvm-cov-0.9.1/cargo-llvm-cov".to_string()
                ),
            ]
        );
    }

    #[test]
    fn show_env_keeps_values_without_quotes() {
        // An unbalanced quote stays as it is instead of losing its first
        // character.
        assert_eq!(
            parse_show_env("export A='x\nexport B==c\n"),
            vec![
                ("A".to_string(), "'x".to_string()),
                ("B".to_string(), "=c".to_string()),
            ]
        );
    }

    #[test]
    fn remap_flags_keep_the_callers_flags() {
        assert_eq!(
            remap_flags_with(Path::new("/work"), ""),
            "--remap-path-prefix=/work/="
        );
        assert_eq!(
            remap_flags_with(Path::new("/work"), "-C opt-level=2"),
            "-C opt-level=2 --remap-path-prefix=/work/="
        );
    }

    #[test]
    fn remove_stale_workspace_artifacts_keeps_third_party_and_drops_workspace_bins() {
        let debug_dir =
            std::env::temp_dir().join(format!("xtask-cov-debug-{}", std::process::id()));
        let _ = fs::remove_dir_all(&debug_dir);
        let deps = debug_dir.join("deps");
        let examples = debug_dir.join("examples");
        let ws_build = debug_dir.join("build/rust-lua/abc123/out");
        let dep_build = debug_dir.join("build/serde/def456/out");
        fs::create_dir_all(&deps).unwrap();
        fs::create_dir_all(&examples).unwrap();
        fs::create_dir_all(&ws_build).unwrap();
        fs::create_dir_all(&dep_build).unwrap();
        for name in [
            "rust_lua-abc123",
            "embedding-def456",
            "old_test.exe",
            "libserde-111.rlib",
            "libserde-111.rmeta",
            "rust_lua-abc123.d",
        ] {
            fs::write(deps.join(name), b"").unwrap();
        }
        fs::write(examples.join("embedding-abc123"), b"").unwrap();
        fs::write(ws_build.join("rust_lua-abc123"), b"").unwrap();
        fs::write(dep_build.join("build_script_build"), b"").unwrap();
        fs::write(debug_dir.join("rust-lua"), b"").unwrap();

        remove_stale_workspace_artifacts(&debug_dir).unwrap();

        assert!(!deps.join("rust_lua-abc123").exists());
        assert!(!deps.join("embedding-def456").exists());
        assert!(!deps.join("old_test.exe").exists());
        assert!(deps.join("libserde-111.rlib").exists());
        assert!(deps.join("libserde-111.rmeta").exists());
        assert!(deps.join("rust_lua-abc123.d").exists());
        assert!(!examples.exists());
        assert!(!debug_dir.join("build/rust-lua").exists());
        assert!(dep_build.join("build_script_build").exists());
        assert!(!debug_dir.join("rust-lua").exists());
        fs::remove_dir_all(&debug_dir).unwrap();
    }
}
