#!/usr/bin/env python3
"""Draws docs/luallaby/benchmarks.svg: rust-lua vs. luallaby, relative to Lua 5.5.1.

Reads `cargo xtask bench --json` reports from data/ (see README.md for how they were made):
lua55.json is the usual run (reference Lua 5.5.1); luallaby.json and luallaby-gc.json are
runs with `--reference <luallaby binary>`, whose reference side holds luallaby's times.
Each workload both interpreters finished gets a row on one log axis of time relative to
Lua 5.5.1, with luallaby's median divided by rust-lua's on the right; rows are sorted by
that ratio, with the geometric means at the bottom. UNFINISHED adds rows for workloads
luallaby did not finish, which no mean counts. Needs only the Python standard library:

    python3 docs/luallaby/chart.py
"""
import argparse
import json
import math
from html import escape
from pathlib import Path

HERE = Path(__file__).resolve().parent

# When data/ was measured, and what the chart says about the workloads luallaby
# did not finish or that are left out. Update these with the reports.
MEASURED = "2026-12-16"
UNFINISHED = {
    "callbacks": "stopped after 300 s",
    "strings": "stopped after 300 s",
    "tables": "stopped after 300 s",
}
NOTES = [
    "Median of {runs} timed runs after {warmup} warm-up, each in a fresh process (cargo xtask bench), "
    "all on one machine back to back on {measured}; rust-lua built",
    "with {align}-byte function alignment, {rustc}. luallaby 0.1.0 from crates.io, release build "
    "(its locked time 0.3.34 no longer compiles: updated to 0.3.44).",
    "gc: luallaby overflows the default 8 MiB main-thread stack after printing its result, "
    "so it was timed with ulimit -s unlimited.",
    "callbacks, strings, tables: luallaby got one run each, stopped after 300 s "
    "(Lua 5.5.1 takes 0.4–0.6 s); they are not in the geometric mean.",
    "compile is left out: luallaby implements Lua 5.4 and compiles only 13 of the 34 "
    "Lua 5.5 test-suite files.",
]

SANS = '-apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, Helvetica, Arial, sans-serif'
MONO = "ui-monospace, SFMono-Regular, Menlo, Monaco, Consolas, monospace"
# Categorical slots 1 and 2 of a colour-blind-safe palette (light surface).
RUST_LUA = "#257de0"
LUALLABY = "#f47230"
INK, INK2, INK3 = "#0f172a", "#475569", "#64748b"
GRID, RULE, LINK = "#e2e8f0", "#94a3b8", "#cbd5e1"

WIDTH = 860.0
X0, X1 = 150.0, 700.0  # plot area
RATIO_X = 836.0        # right edge of the ratio column
TOP = 150.0
ROW = 30.0


def medians(report):
    """name -> (reference median, rust-lua median) of every workload that succeeded."""
    return {
        w["name"]: (w["reference"]["median_s"], w["rust_lua"]["median_s"])
        for w in report["workloads"]
        if not w.get("error")
    }


def geomean(xs):
    return math.exp(sum(math.log(x) for x in xs) / len(xs))


def fmt_ratio(r):
    return f"{r:.0f}×" if r >= 10 else f"{r:.1f}×"


def short(version):
    """`rust-lua 2.1.0 (Lua 5.5.1)` -> `rust-lua 2.1.0`."""
    return version.split(" (")[0]


def render(base, others):
    for other in others:
        if other.get("function_alignment") != base.get("function_alignment"):
            raise SystemExit("the reports have different function alignments")
    ref_times = medians(base)  # name -> (Lua 5.5.1, rust-lua)
    rust_version = short(base["rust_lua"])
    lual_version = others[-1]["reference"]
    lual_times = {}
    for other in others:
        lual_times.update(medians(other))

    rows = []
    for name, (lua55, rust) in ref_times.items():
        if name in lual_times:
            lual = lual_times[name][0]
            rows.append(dict(name=name, rust=rust / lua55, lual=lual / lua55,
                             ratio=lual / rust, secs=(lua55, rust, lual)))
    rows.sort(key=lambda r: (-r["ratio"], r["name"]))
    unfinished = []
    for name, text in UNFINISHED.items():
        lua55, rust = ref_times[name]
        unfinished.append(dict(name=name, rust=rust / lua55, text=text, secs=(lua55, rust)))

    g_rust = geomean([r["rust"] for r in rows])
    g_lual = geomean([r["lual"] for r in rows])
    g_ratio = geomean([r["ratio"] for r in rows])

    lowest = min([r["rust"] for r in rows + unfinished] + [1.0])
    lo = 2 ** math.floor(math.log2(lowest * 0.95))
    hi = 2 ** math.ceil(math.log2(max(r["lual"] for r in rows) * 1.05))

    def x(v):
        return X0 + (math.log(v) - math.log(lo)) / (math.log(hi) - math.log(lo)) * (X1 - X0)

    notes = [n.format(runs=base["runs"], warmup=base["warmup"], measured=MEASURED,
                      align=base.get("function_alignment"),
                      rustc=" ".join(base["rustc"].split()[:2]))
             for n in NOTES]
    plot_bottom = TOP + (len(rows) + len(unfinished)) * ROW
    geo_y = plot_bottom + 22 + ROW / 2
    axis_y = geo_y + ROW / 2 + 8
    foot_y = axis_y + 60
    height = foot_y + 17 * len(notes) + 14
    rust_short = rust_version.split(" ")[0]

    s = []
    w = s.append
    w(f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {WIDTH:.0f} {height:.0f}" '
      f'width="{WIDTH:.0f}" height="{height:.0f}" role="img" '
      f'aria-label="{escape(rust_version)} vs. {escape(lual_version)} benchmark comparison">')
    w(f'  <rect x="0.5" y="0.5" width="{WIDTH - 1:.0f}" height="{height - 1:.0f}" rx="10" '
      f'fill="#ffffff" stroke="{GRID}"/>')
    w("  <style>")
    w(f"    .title {{ font: 700 18px {SANS}; fill: {INK}; }}")
    w(f"    .subtitle {{ font: 400 12.5px {SANS}; fill: {INK2}; }}")
    w(f"    .legend {{ font: 500 11.5px {SANS}; fill: {INK2}; }}")
    w(f"    .axis {{ font: 500 11px {SANS}; fill: {INK2}; }}")
    w(f"    .head {{ font: 600 11px {SANS}; fill: {INK3}; }}")
    w(f"    .footer {{ font: 400 11px {SANS}; fill: {INK3}; }}")
    w(f"    .label {{ font: 500 12.5px {MONO}; fill: {INK}; }}")
    w(f"    .label-geo {{ font: 700 13px {SANS}; fill: {INK}; }}")
    w(f"    .ratio {{ font: 700 12.5px {MONO}; fill: {INK}; }}")
    w(f"    .ratio-geo {{ font: 700 13.5px {MONO}; fill: {INK}; }}")
    w(f"    .unfinished {{ font: 500 11px {SANS}; fill: {INK2}; }}")
    w(f"    .val {{ font: 500 11px {SANS}; fill: {INK2}; paint-order: stroke; stroke: #ffffff; "
      f"stroke-width: 4px; stroke-linejoin: round; }}")
    w("  </style>")

    w(f'  <text x="24" y="38" class="title">{escape(rust_version)} vs. {escape(lual_version)}</text>')
    w(f'  <text x="24" y="59" class="subtitle">Wall-clock time relative to reference Lua 5.5.1, '
      f'median of {base["runs"]} runs, log scale: further left is faster.</text>')
    w(f'  <text x="24" y="77" class="subtitle">Over the workloads both finish, {rust_short} runs '
      f'{fmt_ratio(g_ratio)} faster than {escape(lual_version)} (geometric mean).</text>')

    # Legend: the two dots and the Lua 5.5.1 line.
    ly, lx = 106, 24.0
    for color, text in ((RUST_LUA, rust_version), (LUALLABY, lual_version)):
        w(f'  <circle cx="{lx + 5:.0f}" cy="{ly - 4}" r="5" fill="{color}"/>')
        w(f'  <text x="{lx + 16:.0f}" y="{ly}" class="legend">{escape(text)}</text>')
        lx += 16 + 6.4 * len(text) + 26
    w(f'  <line x1="{lx:.0f}" y1="{ly - 10}" x2="{lx:.0f}" y2="{ly + 2}" stroke="{RULE}" stroke-width="1.5"/>')
    w(f'  <text x="{lx + 9:.0f}" y="{ly}" class="legend">Lua 5.5.1 (1×)</text>')
    w(f'  <text x="{RATIO_X:.0f}" y="{TOP - 12:.0f}" text-anchor="end" class="head">'
      f'luallaby ÷ {rust_short}</text>')

    # Grid lines at each power of two, the reference's 1x stronger.
    v = lo
    while v <= hi * 1.0001:
        gx = x(v)
        stroke, width = (RULE, 1.5) if abs(v - 1.0) < 1e-9 else (GRID, 1)
        w(f'  <line x1="{gx:.1f}" y1="{TOP - 4:.0f}" x2="{gx:.1f}" y2="{axis_y - 8:.0f}" '
          f'stroke="{stroke}" stroke-width="{width}"/>')
        w(f'  <text x="{gx:.1f}" y="{axis_y + 8:.0f}" text-anchor="middle" class="axis">{v:g}×</text>')
        v *= 2
    w(f'  <text x="{(X0 + X1) / 2:.1f}" y="{axis_y + 28:.0f}" text-anchor="middle" class="axis">'
      f'time relative to Lua 5.5.1</text>')

    def label(name, cy):
        w(f'  <text x="{X0 - 14:.0f}" y="{cy + 4.5:.1f}" text-anchor="end" class="label">{escape(name)}</text>')

    def link(x1, x2, cy):
        w(f'  <line x1="{x1:.1f}" y1="{cy:.1f}" x2="{x2:.1f}" y2="{cy:.1f}" stroke="{LINK}" '
          f'stroke-width="2" stroke-linecap="round"/>')

    def dot(cx, cy, color, tip):
        w(f'  <circle cx="{cx:.1f}" cy="{cy:.1f}" r="5.5" fill="{color}" stroke="#ffffff" '
          f'stroke-width="2"><title>{escape(tip)}</title></circle>')

    y = TOP
    for r in rows:
        cy = y + ROW / 2
        lua55, rust, lual = r["secs"]
        label(r["name"], cy)
        link(x(r["rust"]), x(r["lual"]), cy)
        dot(x(r["rust"]), cy, RUST_LUA,
            f'{r["name"]}: {rust_version} {rust:.3f} s, {r["rust"]:.2f}× Lua 5.5.1 ({lua55:.3f} s)')
        dot(x(r["lual"]), cy, LUALLABY,
            f'{r["name"]}: {lual_version} {lual:.2f} s, {r["lual"]:.1f}× Lua 5.5.1')
        w(f'  <text x="{RATIO_X:.0f}" y="{cy + 4.5:.1f}" text-anchor="end" class="ratio">'
          f'{fmt_ratio(r["ratio"])}</text>')
        y += ROW
    for r in unfinished:
        cy = y + ROW / 2
        lua55, rust = r["secs"]
        label(r["name"], cy)
        link(x(r["rust"]), X1 + 2, cy)
        w(f'  <path d="M{X1 + 2:.1f},{cy - 5:.1f} L{X1 + 11:.1f},{cy:.1f} L{X1 + 2:.1f},{cy + 5:.1f} Z" '
          f'fill="{LUALLABY}"/>')
        dot(x(r["rust"]), cy, RUST_LUA,
            f'{r["name"]}: {rust_version} {rust:.3f} s, {r["rust"]:.2f}× Lua 5.5.1 ({lua55:.3f} s)')
        w(f'  <text x="{RATIO_X:.0f}" y="{cy + 4:.1f}" text-anchor="end" class="unfinished">'
          f'{escape(r["text"])}</text>')
        y += ROW

    # The geometric means below a rule.
    w(f'  <line x1="24" y1="{plot_bottom + 11:.1f}" x2="{RATIO_X:.0f}" y2="{plot_bottom + 11:.1f}" '
      f'stroke="{GRID}" stroke-width="1"/>')
    w(f'  <text x="{X0 - 14:.0f}" y="{geo_y + 4.5:.1f}" text-anchor="end" class="label-geo">geometric mean</text>')
    link(x(g_rust), x(g_lual), geo_y)
    dot(x(g_rust), geo_y, RUST_LUA, f"geometric mean: {rust_version} {g_rust:.2f}× Lua 5.5.1")
    dot(x(g_lual), geo_y, LUALLABY, f"geometric mean: {lual_version} {g_lual:.1f}× Lua 5.5.1")
    w(f'  <text x="{x(g_rust) - 10:.1f}" y="{geo_y + 4:.1f}" text-anchor="end" class="val">{g_rust:.2f}×</text>')
    w(f'  <text x="{x(g_lual) + 10:.1f}" y="{geo_y + 4:.1f}" class="val">{g_lual:.1f}×</text>')
    w(f'  <text x="{RATIO_X:.0f}" y="{geo_y + 4.5:.1f}" text-anchor="end" class="ratio-geo">'
      f'{fmt_ratio(g_ratio)}</text>')

    fy = foot_y
    for note in notes:
        w(f'  <text x="24" y="{fy:.1f}" class="footer">{escape(note)}</text>')
        fy += 17
    w("</svg>")
    return "\n".join(s) + "\n", rows, (g_rust, g_lual, g_ratio)


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    ap.add_argument("--lua55", type=Path, default=HERE / "data/lua55.json")
    ap.add_argument("--luallaby", type=Path, action="append",
                    help="repeatable; default: data/luallaby.json and data/luallaby-gc.json")
    ap.add_argument("--output", type=Path, default=HERE / "benchmarks.svg")
    a = ap.parse_args()
    others = a.luallaby or [HERE / "data/luallaby.json", HERE / "data/luallaby-gc.json"]
    load = lambda p: json.loads(p.read_text())
    svg, rows, (g_rust, g_lual, g_ratio) = render(load(a.lua55), [load(p) for p in others])
    a.output.write_text(svg)
    print(f"chart: {a.output}")
    for r in rows:
        print(f'  {r["name"]:16} rust-lua {r["rust"]:.3f}x  luallaby {r["lual"]:6.2f}x  '
              f'ratio {r["ratio"]:5.1f}x')
    print(f'  {"geometric mean":16} rust-lua {g_rust:.3f}x  luallaby {g_lual:6.2f}x  ratio {g_ratio:5.1f}x')


if __name__ == "__main__":
    main()
