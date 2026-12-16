# rust-lua vs. luallaby

[luallaby](https://crates.io/crates/luallaby) is another Lua interpreter written in Rust; its
README calls it a work in progress. This directory compares rust-lua 2.1.0 with luallaby 0.1.0,
the latest release on crates.io, on speed and on the official Lua 5.5.1 test suite. luallaby
implements Lua 5.4 and rust-lua Lua 5.5, so both comparisons use rust-lua's own tools and its
reference, Lua 5.5.1.

- **Speed**: on the 11 `bench/` workloads that both finish, rust-lua runs **17x** faster than
  luallaby on the geometric mean (9.6x to 29x per workload). rust-lua takes 0.97x the time of
  Lua 5.5.1 on them, luallaby 16.8x. luallaby did not finish `callbacks`, `strings` and `tables`
  within 300 s, which Lua 5.5.1 runs in 0.4 to 0.6 s.
- **Compatibility**: of the 31 files of the Lua 5.5.1 test suite that the harness runs, rust-lua
  passes 31 and luallaby 5. 24 of luallaby's 26 failures come from Lua 5.5 features it does not
  have, such as `global` declarations; the reference Lua 5.4.9 fails 25 files of the same suite.
  The other two are a deviation from Lua 5.4 (`collectgarbage("step")` without a size). See
  [compatibility.md](compatibility.md).

## Benchmarks

![rust-lua 2.1.0 vs. luallaby 0.1.0 benchmark comparison](benchmarks.svg)

Median wall-clock times of `cargo xtask bench` (5 timed runs after one warm-up, each in a fresh
process; see the [README](../../README.md#benchmarks)), and the ratios between them:

| Workload | Lua 5.5.1 | rust-lua | luallaby | rust-lua / Lua | luallaby / Lua | luallaby / rust-lua |
|---|---:|---:|---:|---:|---:|---:|
| `binarytrees` | 0.959 s | 0.951 s | 19.02 s | 0.99x | 19.8x | 20.0x |
| `callbacks` | 0.373 s | 0.503 s | > 300 s | 1.35x | > 800x | > 590x |
| `closures` | 0.348 s | 0.397 s | 5.37 s | 1.14x | 15.5x | 13.5x |
| `compile` | 0.584 s | 0.528 s | not comparable | 0.90x | | |
| `coroutine_loops` | 0.792 s | 0.653 s | 6.28 s | 0.82x | 7.9x | 9.6x |
| `coroutines` | 0.544 s | 0.572 s | 5.58 s | 1.05x | 10.3x | 9.8x |
| `fib` | 0.604 s | 0.756 s | 15.04 s | 1.25x | 24.9x | 19.9x |
| `gc` | 0.868 s | 0.503 s | 11.55 s | 0.58x | 13.3x | 23.0x |
| `loops` | 1.492 s | 1.174 s | 28.45 s | 0.79x | 19.1x | 24.2x |
| `methods` | 0.746 s | 0.677 s | 13.54 s | 0.91x | 18.1x | 20.0x |
| `nbody` | 1.117 s | 1.013 s | 29.36 s | 0.91x | 26.3x | 29.0x |
| `sort` | 0.775 s | 0.915 s | 10.83 s | 1.18x | 14.0x | 11.8x |
| `spectralnorm` | 1.089 s | 1.422 s | 30.40 s | 1.31x | 27.9x | 21.4x |
| `strings` | 0.602 s | 0.456 s | > 300 s | 0.76x | > 490x | > 650x |
| `tables` | 0.417 s | 0.323 s | > 300 s | 0.77x | > 710x | > 920x |
| **Geometric mean** (11 workloads) | | | | **0.97x** | **16.8x** | **17.3x** |

How it was measured, on one x86-64 Linux machine, back to back on 2026-12-16 (rustc 1.99.1):

- luallaby 0.1.0 is the crates.io source, built with `cargo build --release`. Its `Cargo.lock` pins
  `time` 0.3.34, which no longer compiles with current Rust (error E0282), so `cargo update -p time`
  moved it to 0.3.44 first; nothing else changed.
- rust-lua and Lua 5.5.1 come from the usual `cargo xtask bench` run (`data/lua55.json`). luallaby's
  times come from runs with `--reference <luallaby>` (`data/luallaby.json`,
  `data/luallaby-gc.json`), whose reference side holds luallaby. The task checks that luallaby
  prints the same output as the other side on every workload; it did on all that it finished.
  rust-lua's medians in those runs are within 1.3% of the usual run's; the chart and the table
  use the usual run's.
- `gc`: luallaby prints the right result and then overflows the default 8 MiB stack of the main
  thread, so `gc` was timed with `ulimit -s unlimited`.
- `callbacks`, `strings`, `tables`: one run of luallaby each, stopped after 300 s. They count in
  no geometric mean.
- `compile` `load`s the files of the Lua 5.5.1 test suite; luallaby compiles 13 of the 34 (Lua 5.5
  syntax), so it does far less work, and the workload is left out.

To measure again (about 25 minutes, nearly all of it luallaby):

```sh
curl -sL https://crates.io/api/v1/crates/luallaby/0.1.0/download | tar xz -C /some/dir
(cd /some/dir/luallaby-0.1.0 && cargo update -p time && cargo build --release)
L=/some/dir/luallaby-0.1.0/target/release/luallaby
cargo xtask bench --json docs/luallaby/data/lua55.json
cargo xtask bench --reference $L --json docs/luallaby/data/luallaby.json \
    binarytrees closures coroutine_loops coroutines fib loops methods nbody sort spectralnorm
(ulimit -s unlimited; cargo xtask bench --reference $L --json docs/luallaby/data/luallaby-gc.json gc)
python3 docs/luallaby/chart.py   # redraws benchmarks.svg; update MEASURED and NOTES in it first
```

`chart.py` needs only the Python standard library. Do not edit `benchmarks.svg` by hand.
