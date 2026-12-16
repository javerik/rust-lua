//! `cargo xtask bench-chart`: draws `docs/benchmarks.svg`, the chart in the
//! README, from two reports of `cargo xtask bench --json` and an optional
//! third one of a `--features jit` build.
//!
//! Each workload gets a grey bar for the previous release and a coloured bar
//! for the current build (green at or below the reference, amber above it),
//! as `rust-lua / reference` ratios of the median times, sorted by the current
//! ratio, with the geometric mean of the workloads both reports share at the
//! bottom. A workload only the current report has gets no grey bar and does
//! not count towards the geometric means. With `--jit`, every workload also
//! gets an indigo bar for the build with the `jit` feature, and the means use
//! only the workloads all three reports share. Versions come from the reports
//! (`rust_lua`, `reference`), so the chart needs no editing by hand.

use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::Value;

use super::geometric_mean;

type Result<T> = std::result::Result<T, String>;

const USAGE: &str = "\
Usage: cargo xtask bench-chart --previous <JSON> [--current <JSON>] [--jit <JSON>]
                               [--output <SVG>] [--previous-alignment <BYTES|none>]

Draws the README's benchmark chart from two `cargo xtask bench --json`
reports: --previous (the last release, grey bars) and --current (default:
target/bench/results.json). --jit adds a third bar per workload from a report
of the same build with `--features jit`. Writes --output (default:
docs/benchmarks.svg).

The reports must have the same function alignment (`cargo xtask bench --align`,
default 64 bytes, or `--no-align`). A report of an xtask older than that
option records none: --previous-alignment states what the previous build used
(see AGENTS.md for building a release worktree with the alignment).

Typical use after a performance change (same machine, back to back):
  cargo xtask bench --json target/bench/current.json
  cargo xtask bench --features jit --json target/bench/jit.json
  # in a worktree of the last release tag:
  cargo xtask bench --json <path>/previous.json
  cargo xtask bench-chart --previous <path>/previous.json \\
      --current target/bench/current.json --jit target/bench/jit.json";

/// Canvas width, the bar origin (0x) and the pixels per 1.0x.
const WIDTH: f64 = 860.0;
const X0: f64 = 148.0;
const PLOT_WIDTH: f64 = 634.0;
/// First row and row pitch.
const TOP: f64 = 100.0;
const ROW: f64 = 34.0;
/// Row pitch with the third (jit) bar.
const ROW_JIT: f64 = 46.0;
/// Legend line pitch and the estimated width of one legend character.
const LEGEND_LINE: f64 = 18.0;
const LEGEND_CHAR: f64 = 5.2;
/// Bar colours: current build at or below / above the reference, the jit
/// build, and the previous release.
const FAST: &str = "#059669";
const SLOW: &str = "#d97706";
const JIT: &str = "#6366f1";
const PREVIOUS: &str = "#cbd5e1";

#[derive(Debug, PartialEq)]
struct Options {
    previous: PathBuf,
    current: Option<PathBuf>,
    jit: Option<PathBuf>,
    output: Option<PathBuf>,
    /// The function alignment of the previous build, for a report that does
    /// not record one (`--previous-alignment`).
    previous_alignment: Option<String>,
}

fn parse_args(args: Vec<String>) -> Result<Option<Options>> {
    let (mut previous, mut current, mut jit, mut output) = (None, None, None, None);
    let mut previous_alignment = None;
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
            "--jit" => jit = Some(path("--jit")?),
            "--output" => output = Some(path("--output")?),
            "--previous-alignment" => {
                let value = args.next();
                previous_alignment = Some(match value.as_deref() {
                    Some("none") => "none".to_owned(),
                    _ => crate::bench::parse_align(value)
                        .map_err(|e| e.replace("--align", "--previous-alignment"))?
                        .to_string(),
                });
            }
            _ => return Err(format!("unknown argument `{arg}`\n\n{USAGE}")),
        }
    }
    let previous = previous.ok_or(format!("--previous is required\n\n{USAGE}"))?;
    Ok(Some(Options {
        previous,
        current,
        jit,
        output,
        previous_alignment,
    }))
}

/// One report: the versions and the ratio of each workload that succeeded.
#[derive(Debug)]
struct Report {
    rust_lua: String,
    reference: String,
    runs: u64,
    warmup: u64,
    /// The function alignment the report records (`"64"`, `"none"`), or
    /// `None` if it predates the field.
    alignment: Option<String>,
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
            alignment: match &json["function_alignment"] {
                Value::Number(n) => Some(n.to_string()),
                Value::String(s) => Some(s.clone()),
                _ => None,
            },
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
    let jit = opts.jit.as_deref().map(read).transpose()?;
    let (previous, current) = (read(&opts.previous)?, read(&current)?);
    same_alignment(
        &previous,
        opts.previous_alignment.as_deref(),
        &current,
        jit.as_ref(),
    )?;
    let svg = render(&previous, &current, jit.as_ref());
    super::write(&output, svg.as_bytes())?;
    println!("chart: {}", output.display());
    Ok(true)
}

/// Refuses to draw reports whose builds had different function alignments
/// (#146): their timings would differ by code placement, not by the change.
/// A report without the field had none, unless `previous_alignment` says
/// what the previous build used.
fn same_alignment(
    previous: &Report,
    previous_alignment: Option<&str>,
    current: &Report,
    jit: Option<&Report>,
) -> Result<()> {
    let of = |r: &Report| r.alignment.clone().unwrap_or_else(|| "none".to_owned());
    let prev = match (&previous.alignment, previous_alignment) {
        (None, Some(stated)) => stated.to_owned(),
        _ => of(previous),
    };
    let mut sides = vec![("previous", prev), ("current", of(current))];
    if let Some(jit) = jit {
        sides.push(("jit", of(jit)));
    }
    if sides.iter().all(|(_, a)| *a == sides[0].1) {
        return Ok(());
    }
    let list = sides
        .iter()
        .map(|(side, a)| format!("{side} {a}"))
        .collect::<Vec<_>>()
        .join(", ");
    Err(format!(
        "the reports have different function alignments ({list}): run `cargo xtask bench` \
         with the same --align or --no-align for all of them (for a report of an older xtask, \
         state its build's alignment with --previous-alignment)"
    ))
}

/// Escapes text for SVG.
fn esc(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// One workload of the chart: its ratio in each report.
struct Row<'a> {
    name: &'a str,
    prev: Option<f64>,
    cur: f64,
    jit: Option<f64>,
}

/// A legend entry's marker: a bar of a colour or the dashed reference line.
enum Mark {
    Bar(&'static str),
    Line,
}

fn render(prev: &Report, cur: &Report, jit: Option<&Report>) -> String {
    let mut rows: Vec<Row> = cur
        .ratios
        .iter()
        .map(|(name, r)| Row {
            name,
            prev: prev.ratio(name),
            cur: *r,
            jit: jit.and_then(|j| j.ratio(name)),
        })
        .collect();
    rows.sort_by(|a, b| a.cur.total_cmp(&b.cur).then_with(|| a.name.cmp(b.name)));
    // The geometric means use only the workloads that every report has.
    let shared: Vec<&Row> = rows
        .iter()
        .filter(|r| r.prev.is_some() && (jit.is_none() || r.jit.is_some()))
        .collect();
    let mean = |f: fn(&Row) -> Option<f64>| {
        geometric_mean(&shared.iter().filter_map(|r| f(r)).collect::<Vec<_>>())
    };
    let geo_prev = mean(|r| r.prev);
    let geo_cur = mean(|r| Some(r.cur));
    let geo_jit = mean(|r| r.jit);

    let max = rows
        .iter()
        .flat_map(|r| [r.prev.unwrap_or(0.0), r.cur, r.jit.unwrap_or(0.0)])
        .fold(2.0_f64, f64::max);
    let axis_max = (max * 2.0).ceil() / 2.0; // whole half steps
    let scale = PLOT_WIDTH / axis_max;
    let x = |r: f64| X0 + r * scale;

    let (cur_name, prev_name, reference) = (&cur.rust_lua, &prev.rust_lua, &cur.reference);
    let mut legend = vec![
        (Mark::Bar(FAST), format!("{cur_name} (≤ 1.00x, faster)")),
        (Mark::Bar(SLOW), format!("{cur_name} (> 1.00x)")),
    ];
    if let Some(jit) = jit {
        legend.push((Mark::Bar(JIT), format!("{} + jit", jit.rust_lua)));
    }
    // Before a version bump both builds report the same version.
    legend.push((
        Mark::Bar(PREVIOUS),
        if prev_name == cur_name {
            format!("{prev_name} (release)")
        } else {
            prev_name.clone()
        },
    ));
    legend.push((Mark::Line, format!("{reference} (1.00x)")));
    // Lay the legend out left to right, wrapping before the right edge.
    let (mut lx, mut ly) = (24.0, 65.0);
    let mut legend_svg = String::new();
    for (mark, text) in &legend {
        let width = 18.0 + text.chars().count() as f64 * LEGEND_CHAR;
        if lx + width > WIDTH - 24.0 {
            (lx, ly) = (24.0, ly + LEGEND_LINE);
        }
        let _ = match mark {
            Mark::Bar(color) => writeln!(
                legend_svg,
                r#"  <rect x="{lx:.0}" y="{ly:.0}" width="12" height="10" rx="2" fill="{color}"/>"#
            ),
            Mark::Line => writeln!(
                legend_svg,
                r##"  <line x1="{lx:.0}" y1="{:.0}" x2="{:.0}" y2="{:.0}" stroke="#334155" stroke-width="1.8" stroke-dasharray="4 3"/>"##,
                ly + 5.0,
                lx + 16.0,
                ly + 5.0
            ),
        };
        let _ = writeln!(
            legend_svg,
            r#"  <text x="{:.0}" y="{:.0}" class="legend">{}</text>"#,
            lx + 18.0,
            ly + 9.0,
            esc(text)
        );
        lx += width + 14.0;
    }
    let top = TOP + (ly - 65.0);

    // With a jit report each row and the mean get a third bar.
    let (row, geo_h) = if jit.is_some() {
        (ROW_JIT, 62.0)
    } else {
        (ROW, 46.0)
    };
    let n = rows.len() as f64;
    let geo_y = top + row * n + 8.0;
    let grid_bottom = geo_y + geo_h;
    let height = grid_bottom + 58.0;
    let (cur_name, reference) = (esc(cur_name), esc(reference));

    let mut s = String::new();
    let _ = write!(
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
    .val-jit {{ font: 700 11px ui-monospace, SFMono-Regular, Menlo, Monaco, Consolas, monospace; fill: #4338ca; paint-order: stroke; stroke: #ffffff; stroke-width: 4px; stroke-linejoin: round; }}
    .val-jit-geo {{ font: 700 11px ui-monospace, SFMono-Regular, Menlo, Monaco, Consolas, monospace; fill: #4338ca; paint-order: stroke; stroke: #f8fafc; stroke-width: 4px; stroke-linejoin: round; }}
    .parity-lbl {{ font: 600 11px -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, Helvetica, Arial, sans-serif; fill: #334155; }}
  </style>
  <text x="24" y="34" class="title">{cur_name} vs. Reference {reference}</text>
  <text x="24" y="53" class="subtitle">Wall-clock time ratio across {count} workloads (lower is better; 1.00x = {reference}, median of {runs} runs)</text>
{legend_svg}  <rect x="16" y="{geo_y}" width="828" height="{geo_h}" rx="6" fill="#f8fafc" stroke="#e2e8f0" stroke-width="1"/>
"##,
        w = WIDTH - 1.0,
        h = height - 1.0,
        count = rows.len(),
        runs = cur.runs,
    );
    // Grid lines every half step, except at the reference's 1.0x.
    let mut step = 0.0;
    while step <= axis_max + 1e-9 {
        if (step - 1.0).abs() > 1e-9 {
            let gx = x(step);
            let _ = writeln!(
                s,
                r##"  <line x1="{gx:.1}" y1="{:.0}" x2="{gx:.1}" y2="{grid_bottom}" stroke="#e2e8f0" stroke-width="1"/>
  <text x="{gx:.1}" y="{ay}" text-anchor="middle" class="axis">{step:.1}x</text>"##,
                top - 4.0,
                ay = grid_bottom + 20.0,
            );
        }
        step += 0.5;
    }
    let color = |r: f64| if r <= 1.0 { FAST } else { SLOW };
    for (k, r) in rows.iter().enumerate() {
        let y = top + row * k as f64;
        if let Some(p) = r.prev {
            let _ = writeln!(
                s,
                r#"  <rect x="{X0:.1}" y="{y:.1}" width="{:.1}" height="9" rx="2" fill="{PREVIOUS}"/>"#,
                p * scale
            );
        }
        let _ = writeln!(
            s,
            r#"  <rect x="{X0:.1}" y="{:.1}" width="{:.1}" height="13" rx="2.5" fill="{}"/>"#,
            y + 11.0,
            r.cur * scale,
            color(r.cur)
        );
        if let Some(j) = r.jit {
            let _ = writeln!(
                s,
                r#"  <rect x="{X0:.1}" y="{:.1}" width="{:.1}" height="11" rx="2" fill="{JIT}"/>"#,
                y + 27.0,
                j * scale
            );
        }
    }
    if let (Some(gp), Some(gc)) = (geo_prev, geo_cur) {
        let _ = writeln!(
            s,
            r#"  <rect x="{X0:.1}" y="{:.1}" width="{:.1}" height="10" rx="2" fill="{PREVIOUS}"/>
  <rect x="{X0:.1}" y="{:.1}" width="{:.1}" height="15" rx="3" fill="{}"/>"#,
            geo_y + 9.0,
            gp * scale,
            geo_y + 22.0,
            gc * scale,
            color(gc)
        );
        if let Some(gj) = geo_jit {
            let _ = writeln!(
                s,
                r#"  <rect x="{X0:.1}" y="{:.1}" width="{:.1}" height="13" rx="2.5" fill="{JIT}"/>"#,
                geo_y + 40.0,
                gj * scale
            );
        }
    }
    let px = x(1.0);
    let _ = writeln!(
        s,
        r##"  <line x1="{px:.1}" y1="{:.0}" x2="{px:.1}" y2="{}" stroke="#334155" stroke-width="1.5" stroke-dasharray="5 3"/>
  <text x="{px:.1}" y="{}" text-anchor="middle" class="parity-lbl">1.00x ({reference})</text>"##,
        top - 8.0,
        grid_bottom + 2.0,
        grid_bottom + 20.0,
    );
    let class = |r: f64| if r <= 1.0 { "val-fast" } else { "val-slow" };
    let label_dy = if jit.is_some() { 23.0 } else { 17.0 };
    for (k, r) in rows.iter().enumerate() {
        let y = top + row * k as f64;
        let _ = writeln!(
            s,
            r#"  <text x="136" y="{:.1}" text-anchor="end" class="label">{}</text>"#,
            y + label_dy,
            esc(r.name)
        );
        if let Some(p) = r.prev {
            let _ = writeln!(
                s,
                r#"  <text x="{:.1}" y="{:.1}" class="val-old">{p:.2}x</text>"#,
                x(p) + 6.0,
                y + 8.0
            );
        }
        let _ = writeln!(
            s,
            r#"  <text x="{:.1}" y="{:.1}" class="{}">{:.2}x</text>"#,
            x(r.cur) + 6.0,
            y + 21.5,
            class(r.cur),
            r.cur
        );
        if let Some(j) = r.jit {
            let _ = writeln!(
                s,
                r#"  <text x="{:.1}" y="{:.1}" class="val-jit">{j:.2}x</text>"#,
                x(j) + 6.0,
                y + 36.5
            );
        }
    }
    if let (Some(gp), Some(gc)) = (geo_prev, geo_cur) {
        let change = (gc / gp - 1.0) * 100.0;
        let _ = writeln!(
            s,
            r#"  <text x="136" y="{:.1}" text-anchor="end" class="label-geo">Geometric mean</text>
  <text x="{:.1}" y="{:.1}" class="val-old">{gp:.2}x</text>
  <text x="{:.1}" y="{:.1}" class="{}-geo">{gc:.2}x ({change:+.0}%)</text>"#,
            geo_y + if jit.is_some() { 36.0 } else { 28.0 },
            x(gp) + 6.0,
            geo_y + 17.5,
            x(gc) + 6.0,
            geo_y + 33.5,
            class(gc),
        );
        if let Some(gj) = geo_jit {
            let change = (gj / gc - 1.0) * 100.0;
            let _ = writeln!(
                s,
                r#"  <text x="{:.1}" y="{:.1}" class="val-jit-geo">{gj:.2}x ({change:+.0}% vs. default)</text>"#,
                x(gj) + 6.0,
                geo_y + 50.5,
            );
        }
    }
    let _ = writeln!(
        s,
        r#"  <text x="840" y="{:.0}" text-anchor="end" class="footer">100% safe Rust (unsafe_code = "forbid") · cargo xtask bench --runs {} --warmup {}{}</text>
</svg>"#,
        grid_bottom + 44.0,
        cur.runs,
        cur.warmup,
        if jit.is_some() {
            " [--features jit]"
        } else {
            ""
        }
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
            alignment: Some("64".into()),
            ratios: ratios.iter().map(|&(n, r)| (n.into(), r)).collect(),
        }
    }

    fn aligned(alignment: Option<&str>) -> Report {
        Report {
            alignment: alignment.map(str::to_owned),
            ..report("rust-lua 2.0.3", &[("fib", 1.0)])
        }
    }

    #[test]
    fn reports_record_their_alignment() {
        let parse = |field: &str| {
            let text = format!(r#"{{{field}"workloads":[{{"name":"fib","ratio":1.0}}]}}"#);
            Report::parse(&text, Path::new("r.json")).unwrap().alignment
        };
        assert_eq!(parse(r#""function_alignment":64,"#), Some("64".into()));
        assert_eq!(
            parse(r#""function_alignment":"none","#),
            Some("none".into())
        );
        assert_eq!(parse(""), None);
    }

    #[test]
    fn charts_refuse_mixed_alignments() {
        let (a64, none, old) = (aligned(Some("64")), aligned(Some("none")), aligned(None));
        assert!(same_alignment(&a64, None, &a64, Some(&a64)).is_ok());
        assert!(same_alignment(&none, None, &none, None).is_ok());
        // A report without the field had no alignment, unless stated.
        assert!(same_alignment(&old, None, &none, None).is_ok());
        assert!(same_alignment(&old, Some("64"), &a64, Some(&a64)).is_ok());
        let err = same_alignment(&old, None, &a64, None).unwrap_err();
        assert!(err.contains("previous none, current 64"), "{err}");
        assert!(err.contains("--previous-alignment"), "{err}");
        let err = same_alignment(&a64, None, &a64, Some(&none)).unwrap_err();
        assert!(err.contains("jit none"), "{err}");
        // A recorded alignment wins over the stated one.
        assert!(same_alignment(&none, Some("64"), &a64, None).is_err());
    }

    #[test]
    fn options_parse() {
        let s = |v: &[&str]| v.iter().map(|a| (*a).to_owned()).collect::<Vec<_>>();
        let opts = parse_args(s(&["--previous", "a.json", "--output", "o.svg"]))
            .unwrap()
            .unwrap();
        assert_eq!(opts.previous, PathBuf::from("a.json"));
        assert_eq!(opts.current, None);
        assert_eq!(opts.jit, None);
        assert_eq!(opts.output, Some(PathBuf::from("o.svg")));
        assert!(parse_args(s(&["--current", "b.json"])).is_err());
        assert!(parse_args(s(&["--previous"])).is_err());
        let jit = parse_args(s(&["--previous", "a.json", "--jit", "j.json"]))
            .unwrap()
            .unwrap();
        assert_eq!(jit.jit, Some(PathBuf::from("j.json")));
        assert!(parse_args(s(&["--previous", "a.json", "--jit"])).is_err());
        assert!(parse_args(s(&["--help"])).unwrap().is_none());
        let stated = |v: &str| {
            parse_args(s(&["--previous", "a.json", "--previous-alignment", v]))
                .map(|o| o.unwrap().previous_alignment)
        };
        assert_eq!(stated("64"), Ok(Some("64".into())));
        assert_eq!(stated("none"), Ok(Some("none".into())));
        assert!(stated("48").unwrap_err().contains("--previous-alignment"));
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
        let svg = render(&prev, &cur, None);
        assert!(!svg.contains("val-jit\">"));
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
    fn same_version_marks_the_release() {
        let prev = report("rust-lua 2.0.3", &[("x", 1.0)]);
        let svg = render(&prev, &report("rust-lua 2.0.3", &[("x", 1.0)]), None);
        assert!(svg.contains(">rust-lua 2.0.3 (release)</text>"));
    }

    #[test]
    fn axis_widens_past_two() {
        let prev = report("a", &[("x", 2.7)]);
        let cur = report("b", &[("x", 1.0)]);
        let svg = render(&prev, &cur, None);
        assert!(svg.contains(">3.0x</text>"));
        assert!(!svg.contains(">3.5x</text>"));
    }

    #[test]
    fn jit_report_adds_a_third_bar_and_mean() {
        let prev = report(
            "rust-lua 2.0.2",
            &[("fib", 1.2), ("loops", 0.9), ("gc", 0.6)],
        );
        let cur = report(
            "rust-lua 2.0.3",
            &[("fib", 1.1), ("loops", 0.8), ("gc", 0.5)],
        );
        // `gc` is missing from the jit report, so no mean counts it.
        let jit = report("rust-lua 2.0.3", &[("fib", 1.0), ("loops", 0.5)]);
        let svg = render(&prev, &cur, Some(&jit));
        assert!(svg.contains("rust-lua 2.0.3 + jit</text>"));
        assert!(svg.contains("class=\"val-jit\">0.50x"));
        assert!(svg.contains("class=\"val-jit\">1.00x"));
        assert_eq!(svg.matches("class=\"val-jit\"").count(), 2);
        let (geo_cur, geo_jit) = ((1.1_f64 * 0.8).sqrt(), (1.0_f64 * 0.5).sqrt());
        let change = (geo_jit / geo_cur - 1.0) * 100.0;
        assert!(svg.contains(&format!(
            "val-jit-geo\">{geo_jit:.2}x ({change:+.0}% vs. default)"
        )));
        assert!(svg.contains("[--features jit]"));
        // The five legend entries fit on one line; the grey bar is labelled
        // by version.
        assert!(!svg.contains(r#"y="83""#));
        assert!(svg.contains(">rust-lua 2.0.2</text>"));
    }
}
