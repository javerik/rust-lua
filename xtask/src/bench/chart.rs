//! `cargo xtask bench-chart`: draws `docs/benchmarks.svg`, the chart in the
//! README, from two reports of `cargo xtask bench --json`.
//!
//! Each workload gets a grey bar for the previous release and a coloured bar
//! for the current build (green at or below the reference, amber above it),
//! as `rust-lua / reference` ratios of the median times, sorted by the current
//! ratio, with the geometric mean of the workloads both reports share at the
//! bottom. A workload only the current report has gets no grey bar and does
//! not count towards the geometric means. Versions come from the reports
//! (`rust_lua`, `reference`), so the chart needs no editing by hand.

use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::Value;

use super::geometric_mean;

type Result<T> = std::result::Result<T, String>;

const USAGE: &str = "\
Usage: cargo xtask bench-chart --previous <JSON> [--current <JSON>] [--output <SVG>]

Draws the README's benchmark chart from two `cargo xtask bench --json`
reports: --previous (the last release, grey bars) and --current (default:
target/bench/results.json). Writes --output (default: docs/benchmarks.svg).

Typical use after a performance change (same machine, back to back):
  cargo xtask bench --json target/bench/current.json
  # in a worktree of the last release tag:
  cargo xtask bench --json <path>/previous.json
  cargo xtask bench-chart --previous <path>/previous.json \\
      --current target/bench/current.json";

/// Canvas width, the bar origin (0x) and the pixels per 1.0x.
const WIDTH: f64 = 860.0;
const X0: f64 = 148.0;
const PLOT_WIDTH: f64 = 634.0;
/// First row and row pitch.
const TOP: f64 = 100.0;
const ROW: f64 = 34.0;

#[derive(Debug, PartialEq)]
struct Options {
    previous: PathBuf,
    current: Option<PathBuf>,
    output: Option<PathBuf>,
}

fn parse_args(args: Vec<String>) -> Result<Option<Options>> {
    let (mut previous, mut current, mut output) = (None, None, None);
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        let mut path = |flag: &str| -> Result<PathBuf> {
            args.next()
                .map(PathBuf::from)
                .ok_or(format!("{flag} needs a path"))
        };
        match arg.as_str() {
            "-h" | "--help" => {
                println!("{USAGE}");
                return Ok(None);
            }
            "--previous" => previous = Some(path("--previous")?),
            "--current" => current = Some(path("--current")?),
            "--output" => output = Some(path("--output")?),
            _ => return Err(format!("unknown argument `{arg}`\n\n{USAGE}")),
        }
    }
    let previous = previous.ok_or(format!("--previous is required\n\n{USAGE}"))?;
    Ok(Some(Options {
        previous,
        current,
        output,
    }))
}

/// One report: the versions and the ratio of each workload that succeeded.
#[derive(Debug)]
struct Report {
    rust_lua: String,
    reference: String,
    runs: u64,
    warmup: u64,
    ratios: Vec<(String, f64)>,
}

impl Report {
    fn parse(text: &str, path: &Path) -> Result<Report> {
        let json: Value = serde_json::from_str(text)
            .map_err(|e| format!("{} is not a bench report: {e}", path.display()))?;
        let field = |name: &str| json[name].as_str().unwrap_or_default().to_owned();
        let workloads = json["workloads"]
            .as_array()
            .ok_or(format!("{} has no `workloads`", path.display()))?;
        let ratios = workloads
            .iter()
            .filter_map(|w| Some((w["name"].as_str()?.to_owned(), w["ratio"].as_f64()?)))
            .collect::<Vec<_>>();
        if ratios.is_empty() {
            return Err(format!("{} has no successful workload", path.display()));
        }
        Ok(Report {
            rust_lua: short_version(&field("rust_lua"), "rust-lua"),
            reference: short_version(&field("reference"), "Lua"),
            runs: json["runs"].as_u64().unwrap_or(0),
            warmup: json["warmup"].as_u64().unwrap_or(0),
            ratios,
        })
    }

    fn ratio(&self, name: &str) -> Option<f64> {
        self.ratios.iter().find(|(n, _)| n == name).map(|&(_, r)| r)
    }
}

/// `rust-lua 2.0.1 (Lua 5.5.1)` → `rust-lua 2.0.1`; `Lua 5.5.1` stays.
fn short_version(version: &str, fallback: &str) -> String {
    let v = version.split(" (").next().unwrap_or("").trim();
    if v.is_empty() {
        fallback.to_owned()
    } else {
        v.to_owned()
    }
}

pub fn run(args: Vec<String>) -> Result<bool> {
    let Some(opts) = parse_args(args)? else {
        return Ok(true);
    };
    let root = crate::workspace_root();
    let current = opts
        .current
        .clone()
        .unwrap_or_else(|| crate::target_dir(&root).join("bench/results.json"));
    let output = opts
        .output
        .clone()
        .unwrap_or_else(|| root.join("docs/benchmarks.svg"));
    let read = |path: &Path| -> Result<Report> {
        let text =
            fs::read_to_string(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        Report::parse(&text, path)
    };
    let svg = render(&read(&opts.previous)?, &read(&current)?);
    super::write(&output, svg.as_bytes())?;
    println!("chart: {}", output.display());
    Ok(true)
}

/// Escapes text for SVG.
fn esc(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn render(prev: &Report, cur: &Report) -> String {
    let mut rows: Vec<(&str, Option<f64>, f64)> = cur
        .ratios
        .iter()
        .map(|(name, r)| (name.as_str(), prev.ratio(name), *r))
        .collect();
    rows.sort_by(|a, b| a.2.total_cmp(&b.2).then_with(|| a.0.cmp(b.0)));
    let shared: Vec<_> = rows.iter().filter_map(|&(_, p, c)| Some((p?, c))).collect();
    let geo_prev = geometric_mean(&shared.iter().map(|s| s.0).collect::<Vec<_>>());
    let geo_cur = geometric_mean(&shared.iter().map(|s| s.1).collect::<Vec<_>>());

    let max = rows
        .iter()
        .flat_map(|&(_, p, c)| [p.unwrap_or(0.0), c])
        .fold(2.0_f64, f64::max);
    let axis_max = (max * 2.0).ceil() / 2.0; // whole half steps
    let scale = PLOT_WIDTH / axis_max;
    let x = |r: f64| X0 + r * scale;

    let n = rows.len() as f64;
    let geo_y = TOP + ROW * n + 8.0;
    let height = geo_y + 104.0;
    let (cur_name, prev_name, reference) =
        (esc(&cur.rust_lua), esc(&prev.rust_lua), esc(&cur.reference));

    let mut s = String::new();
    let _ = writeln!(
        s,
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {WIDTH} {height}" width="{WIDTH}" height="{height}" role="img" aria-label="{cur_name} vs. reference {reference} benchmark comparison">
  <rect x="0.5" y="0.5" width="{w}" height="{h}" rx="10" fill="#ffffff" stroke="#e2e8f0"/>
  <style>
    .title {{ font: 700 18px -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, Helvetica, Arial, sans-serif; fill: #0f172a; }}
    .subtitle {{ font: 400 12.5px -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, Helvetica, Arial, sans-serif; fill: #475569; }}
    .legend {{ font: 500 11.5px -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, Helvetica, Arial, sans-serif; fill: #475569; }}
    .axis {{ font: 500 11px -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, Helvetica, Arial, sans-serif; fill: #475569; }}
    .footer {{ font: 400 11px -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, Helvetica, Arial, sans-serif; fill: #64748b; }}
    .label {{ font: 500 12.5px ui-monospace, SFMono-Regular, Menlo, Monaco, Consolas, monospace; fill: #0f172a; }}
    .label-geo {{ font: 700 13px -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, Helvetica, Arial, sans-serif; fill: #0f172a; }}
    .val-old {{ font: 500 10.5px ui-monospace, SFMono-Regular, Menlo, Monaco, Consolas, monospace; fill: #64748b; paint-order: stroke; stroke: #ffffff; stroke-width: 3.5px; stroke-linejoin: round; }}
    .val-fast {{ font: 700 11.5px ui-monospace, SFMono-Regular, Menlo, Monaco, Consolas, monospace; fill: #047857; paint-order: stroke; stroke: #ffffff; stroke-width: 4px; stroke-linejoin: round; }}
    .val-fast-geo {{ font: 700 11.5px ui-monospace, SFMono-Regular, Menlo, Monaco, Consolas, monospace; fill: #047857; paint-order: stroke; stroke: #f8fafc; stroke-width: 4px; stroke-linejoin: round; }}
    .val-slow {{ font: 700 11.5px ui-monospace, SFMono-Regular, Menlo, Monaco, Consolas, monospace; fill: #b45309; paint-order: stroke; stroke: #ffffff; stroke-width: 4px; stroke-linejoin: round; }}
    .val-slow-geo {{ font: 700 11.5px ui-monospace, SFMono-Regular, Menlo, Monaco, Consolas, monospace; fill: #b45309; paint-order: stroke; stroke: #f8fafc; stroke-width: 4px; stroke-linejoin: round; }}
    .parity-lbl {{ font: 600 11px -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, Helvetica, Arial, sans-serif; fill: #334155; }}
  </style>
  <text x="24" y="34" class="title">{cur_name} vs. Reference {reference}</text>
  <text x="24" y="53" class="subtitle">Wall-clock time ratio across {count} workloads (lower is better; 1.00x = {reference}, median of {runs} runs)</text>
  <rect x="24" y="65" width="12" height="10" rx="2" fill="#059669"/>
  <text x="42" y="74" class="legend">{cur_name} (≤ 1.00x, faster)</text>
  <rect x="240" y="65" width="12" height="10" rx="2" fill="#d97706"/>
  <text x="258" y="74" class="legend">{cur_name} (&gt; 1.00x)</text>
  <rect x="418" y="65" width="12" height="10" rx="2" fill="#cbd5e1"/>
  <text x="436" y="74" class="legend">{prev_name}</text>
  <line x1="558" y1="70" x2="574" y2="70" stroke="#334155" stroke-width="1.8" stroke-dasharray="4 3"/>
  <text x="580" y="74" class="legend">{reference} (1.00x)</text>
  <rect x="16" y="{geo_y}" width="828" height="46" rx="6" fill="#f8fafc" stroke="#e2e8f0" stroke-width="1"/>"##,
        w = WIDTH - 1.0,
        h = height - 1.0,
        count = rows.len(),
        runs = cur.runs,
    );
    // Grid lines every half step, except at the reference's 1.0x.
    let grid_bottom = geo_y + 46.0;
    let mut step = 0.0;
    while step <= axis_max + 1e-9 {
        if (step - 1.0).abs() > 1e-9 {
            let gx = x(step);
            let _ = writeln!(
                s,
                r##"  <line x1="{gx:.1}" y1="96" x2="{gx:.1}" y2="{grid_bottom}" stroke="#e2e8f0" stroke-width="1"/>
  <text x="{gx:.1}" y="{ay}" text-anchor="middle" class="axis">{step:.1}x</text>"##,
                ay = geo_y + 66.0,
            );
        }
        step += 0.5;
    }
    let color = |r: f64| if r <= 1.0 { "#059669" } else { "#d97706" };
    for (k, &(_, p, c)) in rows.iter().enumerate() {
        let y = TOP + ROW * k as f64;
        if let Some(p) = p {
            let _ = writeln!(
                s,
                r##"  <rect x="{X0:.1}" y="{y:.1}" width="{:.1}" height="9" rx="2" fill="#cbd5e1"/>"##,
                p * scale
            );
        }
        let _ = writeln!(
            s,
            r#"  <rect x="{X0:.1}" y="{:.1}" width="{:.1}" height="13" rx="2.5" fill="{}"/>"#,
            y + 11.0,
            c * scale,
            color(c)
        );
    }
    if let (Some(gp), Some(gc)) = (geo_prev, geo_cur) {
        let _ = writeln!(
            s,
            r##"  <rect x="{X0:.1}" y="{:.1}" width="{:.1}" height="10" rx="2" fill="#cbd5e1"/>
        <rect x="{X0:.1}" y="{:.1}" width="{:.1}" height="15" rx="3" fill="{}"/>"##,
            geo_y + 9.0,
            gp * scale,
            geo_y + 22.0,
            gc * scale,
            color(gc)
        );
    }
    let px = x(1.0);
    let _ = writeln!(
        s,
        r##"  <line x1="{px:.1}" y1="92" x2="{px:.1}" y2="{}" stroke="#334155" stroke-width="1.5" stroke-dasharray="5 3"/>
  <text x="{px:.1}" y="{}" text-anchor="middle" class="parity-lbl">1.00x ({reference})</text>"##,
        grid_bottom + 2.0,
        geo_y + 66.0,
    );
    let class = |r: f64| if r <= 1.0 { "val-fast" } else { "val-slow" };
    for (k, &(name, p, c)) in rows.iter().enumerate() {
        let y = TOP + ROW * k as f64;
        let _ = writeln!(
            s,
            r#"  <text x="136" y="{:.1}" text-anchor="end" class="label">{}</text>"#,
            y + 17.0,
            esc(name)
        );
        if let Some(p) = p {
            let _ = writeln!(
                s,
                r#"  <text x="{:.1}" y="{:.1}" class="val-old">{p:.2}x</text>"#,
                x(p) + 6.0,
                y + 8.0
            );
        }
        let _ = writeln!(
            s,
            r#"  <text x="{:.1}" y="{:.1}" class="{}">{c:.2}x</text>"#,
            x(c) + 6.0,
            y + 21.5,
            class(c)
        );
    }
    if let (Some(gp), Some(gc)) = (geo_prev, geo_cur) {
        let change = (gc / gp - 1.0) * 100.0;
        let _ = writeln!(
            s,
            r#"  <text x="136" y="{:.1}" text-anchor="end" class="label-geo">Geometric mean</text>
  <text x="{:.1}" y="{:.1}" class="val-old">{gp:.2}x</text>
  <text x="{:.1}" y="{:.1}" class="{}-geo">{gc:.2}x ({change:+.0}%)</text>"#,
            geo_y + 28.0,
            x(gp) + 6.0,
            geo_y + 17.5,
            x(gc) + 6.0,
            geo_y + 33.5,
            class(gc),
        );
    }
    let _ = writeln!(
        s,
        r#"  <text x="840" y="{:.0}" text-anchor="end" class="footer">100% safe Rust (unsafe_code = "forbid") · cargo xtask bench --runs {} --warmup {}</text>
</svg>"#,
        geo_y + 90.0,
        cur.runs,
        cur.warmup
    );
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn report(version: &str, ratios: &[(&str, f64)]) -> Report {
        Report {
            rust_lua: version.into(),
            reference: "Lua 5.5.1".into(),
            runs: 5,
            warmup: 1,
            ratios: ratios.iter().map(|&(n, r)| (n.into(), r)).collect(),
        }
    }

    #[test]
    fn options_parse() {
        let s = |v: &[&str]| v.iter().map(|a| (*a).to_owned()).collect::<Vec<_>>();
        let opts = parse_args(s(&["--previous", "a.json", "--output", "o.svg"]))
            .unwrap()
            .unwrap();
        assert_eq!(opts.previous, PathBuf::from("a.json"));
        assert_eq!(opts.current, None);
        assert_eq!(opts.output, Some(PathBuf::from("o.svg")));
        assert!(parse_args(s(&["--current", "b.json"])).is_err());
        assert!(parse_args(s(&["--previous"])).is_err());
        assert!(parse_args(s(&["--help"])).unwrap().is_none());
    }

    #[test]
    fn reports_parse_versions_and_successful_ratios() {
        let text = r#"{"rust_lua": "rust-lua 2.0.2 (Lua 5.5.1)", "reference": "Lua 5.5.1",
            "runs": 5, "warmup": 1, "workloads": [
            {"name": "fib", "ratio": 1.09}, {"name": "gc", "ratio": null}]}"#;
        let r = Report::parse(text, Path::new("x.json")).unwrap();
        assert_eq!(
            (r.rust_lua.as_str(), r.reference.as_str()),
            ("rust-lua 2.0.2", "Lua 5.5.1")
        );
        assert_eq!(r.ratios, [("fib".to_owned(), 1.09)]);
        assert!(Report::parse("{}", Path::new("x.json")).is_err());
    }

    #[test]
    fn chart_sorts_rows_and_compares_shared_workloads() {
        let prev = report("rust-lua 2.0.1", &[("fib", 1.2), ("gc", 0.6)]);
        let cur = report(
            "rust-lua 2.0.2",
            &[("fib", 1.1), ("gc", 0.5), ("sort", 1.6)],
        );
        let svg = render(&prev, &cur);
        assert!(svg.starts_with("<svg") && svg.trim_end().ends_with("</svg>"));
        assert!(svg.contains("rust-lua 2.0.2 vs. Reference Lua 5.5.1"));
        assert!(svg.contains("across 3 workloads"));
        // Sorted by the current ratio: gc, fib, sort.
        let pos = |name: &str| svg.find(&format!(">{name}</text>")).unwrap();
        assert!(pos("gc") < pos("fib") && pos("fib") < pos("sort"));
        // `sort` has no previous bar; the means use fib and gc only.
        let geo_prev = (1.2_f64 * 0.6).sqrt();
        assert!(svg.contains(&format!("{geo_prev:.2}x</text>")));
        assert!(svg.contains("class=\"val-slow\">1.60x"));
        assert!(svg.contains("class=\"val-fast\">0.50x"));
    }

    #[test]
    fn axis_widens_past_two() {
        let prev = report("a", &[("x", 2.7)]);
        let cur = report("b", &[("x", 1.0)]);
        let svg = render(&prev, &cur);
        assert!(svg.contains(">3.0x</text>"));
        assert!(!svg.contains(">3.5x</text>"));
    }
}
