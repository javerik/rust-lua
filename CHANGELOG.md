# Changelog

All notable changes to this project are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

- `docs/luallaby/` compares rust-lua with luallaby 0.1.0, another Lua interpreter in Rust: a
  benchmark chart and table (rust-lua runs the `bench/` workloads both finish 17x faster on the
  geometric mean), drawn by `docs/luallaby/chart.py` from the `cargo xtask bench` reports in
  `docs/luallaby/data/`, and the results of the official Lua 5.5.1 test suite
  (`docs/luallaby/compatibility.md`: rust-lua passes 31 files, luallaby 5, Lua 5.4.9 6).

## [2.1.0] - 2026-12-16

A feature and performance release. The new opt-in `jit` Cargo feature adds a hot-loop tier in safe
Rust: numeric `for` loops with arithmetic or table-array bodies (nested ones folded into one pass),
`while` and `repeat ... until` loops, and generic `for` loops over `ipairs`, `pairs` and `next` on
plain tables run as specialized kernels with Lua 5.5's exact integer and float semantics, and hand
back to the interpreter on anything else. `rust-lua --tui` opens a full-screen interface with an
editor, an output pane, an inspector of the globals and a `stdin>` prompt (the `rust-lua-cli`
feature `tui`, on by default). In the embedding API, `Value` now represents threads and light
userdata (`Value::Thread`, `Thread`, `Value::LightUserdata`), so `Table::next` and `Table::pairs`
see every entry.

The default build runs the `bench/` workloads in 9% less time than 2.0.3, at **0.95x** the time of
the reference Lua 5.5.1 on the geometric mean (2.0.3: 1.03x), and at **0.90x** with `jit`.
Protected calls, metamethods, common built-ins and coroutine switches now run inside the threaded
interpreter, and table arrays take nine bytes per slot instead of 16. There are no breaking API
changes, and the official Lua 5.5.1 test suite passes with and without `jit`. The library still
needs Rust 1.85 and now depends on `zerocopy` 0.8; the CLI needs Rust 1.88.

### Speed comparison

Median wall-clock time of 5 runs after 1 warm-up run (`cargo xtask bench`, `bench/*.lua`, x86_64
Linux, one pinned CPU, every function aligned to 64 bytes; Lua 5.5.1 is the distribution's
`lua5.5`), the three builds back to back. The Lua 5.5.1 column is the mean of the reference's
medians in the three runs; the ratios are those of each run. 2.0.3 has no `callbacks` or
`coroutine_loops` workload, so the geometric means cover the other 13. Lower is better.

| Workload | Lua 5.5.1 | rust-lua 2.0.3 | rust-lua 2.1.0 | 2.1.0 `jit` | 2.0.3 / Lua | 2.1.0 / Lua | `jit` / Lua |
|---|---:|---:|---:|---:|---:|---:|---:|
| `binarytrees` | 0.961 s | 0.949 s | 0.952 s | 0.951 s | 0.97x | 1.00x | 1.00x |
| `callbacks` | 0.368 s | — | 0.498 s | 0.499 s | — | 1.35x | 1.35x |
| `closures` | 0.349 s | 0.482 s | 0.394 s | 0.391 s | 1.38x | 1.12x | 1.12x |
| `compile` | 0.582 s | 0.526 s | 0.527 s | 0.526 s | 0.90x | 0.90x | 0.90x |
| `coroutine_loops` | 0.790 s | — | 0.647 s | 0.528 s | — | 0.82x | 0.67x |
| `coroutines` | 0.541 s | 0.680 s | 0.566 s | 0.577 s | 1.26x | 1.04x | 1.07x |
| `fib` | 0.601 s | 0.746 s | 0.758 s | 0.762 s | 1.24x | 1.26x | 1.27x |
| `gc` | 0.877 s | 0.511 s | 0.494 s | 0.478 s | 0.59x | 0.56x | 0.54x |
| `loops` | 1.485 s | 1.206 s | 1.173 s | 0.824 s | 0.81x | 0.79x | 0.56x |
| `methods` | 0.751 s | 0.894 s | 0.676 s | 0.689 s | 1.17x | 0.91x | 0.93x |
| `nbody` | 1.087 s | 1.187 s | 1.001 s | 1.004 s | 1.08x | 0.96x | 0.89x |
| `sort` | 0.770 s | 1.158 s | 0.905 s | 0.920 s | 1.50x | 1.18x | 1.20x |
| `spectralnorm` | 1.089 s | 1.455 s | 1.439 s | 1.401 s | 1.34x | 1.33x | 1.28x |
| `strings` | 0.601 s | 0.479 s | 0.464 s | 0.460 s | 0.80x | 0.77x | 0.76x |
| `tables` | 0.413 s | 0.336 s | 0.324 s | 0.243 s | 0.81x | 0.79x | 0.59x |
| **Geometric mean** (13 shared) | | | | | **1.03x** | **0.95x** | **0.90x** |

### Added

- Experimental opt-in integer loop reduction in safe Rust (`jit`), with a reproducible hot-loop
  and startup comparison (#117, #120).
- Representative hot-loop benchmark suite in `bench/jit/` (12 Lua 5.1/5.5 workloads covering
  numeric `for` integer/float/array loops, `while`/`repeat`, and generic `for` over `ipairs`,
  `pairs` and `next`), the `cargo xtask bench-jit` harness replacing `bench/jit/compare.py`, and
  the baseline timings, 50%-of-LuaJIT gates and opcode histograms in `docs/hot-loops.md` (#121).
- Hot-loop tier framework in `vm/hotloop/` behind `jit`: per-loop hotness counting (`HOT_THRESHOLD`
  = 64), per-prototype positive and negative recognition cache (`ProtoLoopCache` on `ProtoData`,
  accounted in `heap_bytes`), register-IR `LoopKernel` representation and `execute_kernel` executor
  with a documented and tested side-exit contract, backedge hooks for integer/float `FORLOOP`,
  `TFORLOOP` and backward `JMP` (`while`/`repeat`) in both `threaded.rs` and `execute.rs`, stub
  recognizer modules (`arith.rs`, `array.rs`, `whileloop.rs`, `generic.rs`) for follow-up loop
  shapes, the `lua-tests:jit` CI job (`cargo xtask lua-tests --features jit`), and `jit` builds in
  `cargo xtask ci no-std` on host and `riscv32imc-unknown-none-elf` (#122).
- Arithmetic numeric `for` loop acceleration in `vm/hotloop/arith.rs` behind `jit`: recognizes
  straight-line integer and float `for` loop bodies built from `MOVE`, `LOADI`, `LOADF`, numeric
  `LOADK`, `ADD`/`SUB`/`MUL`/`DIV`/`IDIV`/`MOD`/`POW`/`UNM`, `*I`/`*K` forms, bitwise and shift
  ops (`BAND*`/`BOR*`/`BXOR*`/`SHL`/`SHR`/`SHLI`/`SHRI`/`BNOT`) and their `MMBIN*` companions;
  executes unboxed `i64`/`f64` plans with exact wrapping integer semantics, bit-identical IEEE 754
  float semantics (no reassociation, no FMA), atomic side exits on type mismatches, integer `//0` /
  `%0`, float-to-integer failures and interrupts, plus differential VM tests and benchmarks in
  `docs/hot-loops.md` (#127).
- Table-array numeric `for` loop acceleration in `vm/hotloop/array.rs` behind `jit`: recognizes
  straight-line integer `for` bodies combining arithmetic/bitwise ops with `GETI`, `SETI`,
  `GETTABLE`/`SETTABLE` (integer key register), `GETUPVAL`/`MOVE` of tables, and `LEN` of
  loop-invariant tables; enforces metatable (`__index`/`__newindex`/`__len`), array-bounds, and
  non-nil-write guards with whole-iteration commit (chunk validation and stack-local undo-log
  rollback) and `luaC_barrierback` write barriers in both incremental and generational GC modes;
  adds contiguous fast paths (`ReadSum`, `ConstFill`, `AffineFill`, `AffineRmw`) plus differential
  VM tests and benchmarks in `docs/hot-loops.md` (#123).
- `while` and `repeat ... until` loop acceleration in `vm/hotloop/whileloop.rs` behind `jit`:
  recognizes single-entry backward-`JMP` loops (including conditional `repeat ... until`
  backedges, `break`, `goto continue`, and jump-threaded branches to the same loop header) with
  #127 arithmetic/bitwise bodies and `LT`/`LE`/`EQ`/`LTI`/`LEI`/`GTI`/`GEI`/`EQI`/`EQK`/`TEST`
  conditions; preserves exact Lua 5.5 integer/float/NaN comparison semantics (`num_lt`/`num_le`/
  `num_eq`, `l_intfitsf`) and exact exit/resume PC across counted integer affine closed form,
  native modular linear recurrence with exact constant-divisor reduction, and a monomorphic
  basic-block CFG executor with snapshot/rollback, plus unit tests, differential VM tests, and
  benchmarks in `docs/hot-loops.md` (#124).
- Generic `for` loop acceleration in `vm/hotloop/generic.rs` behind `jit`: loops over the base
  library's `ipairs` iterator and `next` (identified by handle identity, so `__pairs` and custom
  iterators are never accelerated) on plain tables run in batches over the array part and the
  hash part in exact `luaH_next` order, with #127/#123 bodies, `luaC_barrierback` writes, and
  side exits on metatables, `nil` writes, inserts into the traversed table and invalid keys;
  compiled loops whose entry guard rejects 64 times in a row (such as a generic `for` over a
  coroutine generator) are demoted to the negative cache. Includes differential VM tests and
  benchmarks in `docs/hot-loops.md` (#125).
- Random differential testing of the `jit` tier (`vm/tests/hotloop_fuzz.rs`): generated programs
  covering every accelerated loop shape run with the tier off and on and must agree, with a
  fixed-seed subset in `cargo xtask ci test` and a long run that also compares with `lua5.5`;
  `cargo xtask ci test` runs all library tests with `jit` (debug and threaded release) and
  `cargo xtask ci clippy` lints it (`clippy-jit`); the final LuaJIT/PUC-Lua comparison, binary
  sizes and a recommendation on enabling `jit` by default are in `docs/hot-loops.md` (#126).
- `cargo xtask bench --features <list>` benchmarks `rust-lua` built with Cargo features (such as
  `jit`) and records them in both reports; `cargo xtask bench-chart --jit <json>` adds a third bar
  per workload for such a `jit` report. The README chart and a new table compare the default and
  `jit` builds with Lua 5.5.1 and v2.0.3 (default 1.05x, `jit` 1.00x geometric mean).
- Nested-loop folding in `vm/hotloop/nested.rs` behind `jit`: an integer numeric `for` whose body
  sets up one inner integer `for` over a table array part runs its remaining passes at once, in
  closed form, at the end of its first pass. Overwriting fills run only the last pass, integer
  `t[i] = t[i] * m + c` passes compose to one affine map per element, and integer sums become
  `acc + P * sum`, all exact in wrapping integer arithmetic. Floats, holes, metatables with
  `__index`/`__newindex`, keys outside the array part and inner ranges above 2^20 elements run
  pass by pass. `bench/jit/array_write`, `array_rmw` and `array_read` drop from 11.1, 9.8 and
  12.0 ms to about 4 ms (#139).
- Bare-metal `no_std` target coverage and QEMU verification (#98):
  - `cargo xtask ci no-std` and the `build:no-std` CI job now also build
    `riscv32imac-unknown-none-elf` and `thumbv7em-none-eabihf`.
  - Standalone bare-metal smoke firmware crate `examples/qemu-riscv32/` (excluded from the
    workspace) targeting `riscv32imc-unknown-none-elf` within a 400 KiB RAM budget under
    `qemu-system-riscv32 -machine virt -bios none -nographic`, verifying `set_stdout` output
    against embedded `lua5.5` results (64-bit integer keys above `2^32`, `string.pack`, integer
    wraparound, `%.14g` formatting, `libm` math, coroutines, GC cycles, `pcall`, `goto`, and
    to-be-closed variables), catching `C stack overflow` and `not enough memory` under configured
    limits with a counting allocator, and checking the stack high-water mark.
  - `cargo xtask ci qemu` (with a 60 s timeout and JUnit report `target/junit/qemu.xml`) and the
    required `test:qemu` GitLab CI job.
  - `docs/embedded.md` documenting bare-metal targets, allocator setup, the
    `unsafe-assume-single-core` assumption, measured flash and RAM (all libraries and minimal),
    release stack bytes per C-call level (~720–800 B), and the measured margin between
    `Lua::used_memory()` and true heap peaks (~1.9x at rest, up to ~2.0x under growth spikes),
    also noted in the `LuaBuilder::memory_limit` / `Lua::used_memory` / `ErrorKind::Memory` docs.
- `rust-lua --tui [options] [script [args]]` and the `rust-lua-cli` Cargo feature `tui` (on by
  default; ratatui 0.30.2 and crossterm 0.29), the groundwork for a full-screen interface (#18).
  `--tui` must be the first argument; the rest of the command line is parsed as for `lua`.
  The libraries, `LUA_INIT`, `-e`/`-l`/`-W` and the script then run inside the interface, which
  shows an error there and stays interactive. Until the interface itself lands (#67), it does
  this on the plain REPL. Without a terminal on standard input and output, `--tui` fails with
  `rust-lua: --tui needs a terminal`. A binary built without `tui` rejects it with the usage
  message and `built without TUI support`. `cargo xtask ci no-std` also builds `rust-lua-cli`
  without default features, and `cargo xtask ci test` also runs its tests that way (#65).
- A tolerant Lua 5.5 syntax highlighter in the CLI (`crates/rust-lua-cli/src/highlight.rs`) for the
  coming full-screen TUI: it splits possibly incomplete source into keyword, string, long string,
  number, comment, operator, identifier, standard global and error ranges, follows the reference
  lexer's rules for numerals, long brackets and escapes, and never fails on unterminated or
  malformed input (#66).
- The full-screen TUI shell behind `rust-lua --tui` (`crates/rust-lua-cli/src/tui/`): alternate
  screen and raw mode with a restore guard and panic hook, a layout with editor, output pane,
  inspector placeholder and help bar, a multi-line editor with highlighting, `_PROMPT`/`_PROMPT2`
  gutters, history navigation and the shared history file, a scrollable output pane capturing
  standard output and error, evaluation through the shared REPL core with a "running…" indicator,
  an input thread that turns Ctrl-C into an interrupt while code runs and clears the editor when
  idle, Ctrl-D to quit, focus keys F1/F2/F3/Esc and Ctrl-L to clear output. Tests drive the state
  machine and render into ratatui's `TestBackend`; README documents the key bindings (#67).
- The TUI inspector pane (#18): globals sorted by name with type and short raw previews computed
  without running Lua (`__tostring`/`__index` are never called), one-level table expansion with
  cycles marked as already open and a 500-entry cap with a `… N more` row, the traceback of the
  last error below the globals cleared by the next successful evaluation, `F3` focus with
  `Up`/`Down`/`PageUp`/`PageDown` navigation, `Enter`/`Right`/`Left` expansion and a `/` substring
  filter; `TestBackend` tests cover previews, expansion, cycles, the cap and the traceback. The
  public `Value` now represents Lua threads (`Value::Thread`/`Thread`) and light userdata
  (`Value::LightUserdata`), so `Table::next` and `Table::pairs` traverse every table entry (#68).
- The TUI `stdin>` prompt for `io.read`, `io.stdin:read`, `io.lines()` and `debug.debug`
  (`crates/rust-lua-cli/src/tui/stdin.rs`): through `Lua::set_stdin`, the editor switches to a
  distinct `stdin> ` prompt without highlighting and a help-bar hint; Enter delivers the line
  plus `\n`, Ctrl-D delivers EOF, Ctrl-C interrupts the running chunk, the typed line is echoed
  into the output pane, and stdin lines are not added to the history. Tests drive `io.read`,
  `io.lines()`, `debug.debug` and Ctrl-C with synthetic input events (#69).

### Changed

- `docs/performance.md` has a "Per-operation costs against Lua 5.5.1" section: where the gap of
  `sort`, `closures`, `coroutines`, `methods` and `fib` stood when the parity work closed, per
  operation and in wall clock, with the issue behind each row and the blockers that remain (#147).
- Reduced the `jit` build's extra instructions on code without compiled hot loops: merged
  `ProtoLoopCache`'s `all_negative` and `in_sealed` flags into a single `quiet` byte with an
  out-of-line `HOTLOOP_WATCH` helper on `exec_threaded` entry, added a dedicated `skip_tfor` check
  for `op_tforloop`, moved `classify_backedges`'s scan loop out of line from `execute_from`, fixed
  the `cache_misses` bail condition in `op_call_other`/`op_tailcall_slow`/`finish_return_miss` so
  ephemeral closures stay inside `exec_threaded` instead of bailing on GC-cleared slots, and split
  `op_call_other_miss` out of `op_call_other`. Fixed-seed `jit`/`default` ratios drop on
  `coroutines` (1.0249× → 1.0046×), `closures` (1.0152× → 1.0085×, with both builds ~5% fewer
  instructions), `callbacks` (1.0128× → 1.0094×), `sort` (1.0079× → 1.0061×), `methods` (1.0036× →
  1.0029×), and `strings` (1.0019× → 1.0001×), with no regressions on `bench/*.lua` or
  `bench/jit/*.lua` (`docs/hot-loops.md`) (#160).
- Coroutine creation is cheaper in the threaded interpreter and the garbage collector:
  `coroutine.create` and `coroutine.wrap` run in place as fast built-ins (`FastFn::CoCreate`,
  `FastFn::CoWrap`) when no collector step is due and the memory limit has room, and permanent
  state strings (`__mode`, `__gc`, metamethod names, type names and the memory-error message) are
  now fixed objects (`Color::Fixed`, `Heap::fix_string`, `luaC_fix`) that collections neither
  re-mark nor sweep. Short-lived `coroutine.wrap(f)(i)` drops from 3,777 to 3,276 instructions per
  iteration (−13.3%), `coroutine.create(f)` + `resume` from 3,584 to 3,163 (−11.7%),
  `Heap::mark_roots` self cost per step from 1,421 to 329 instructions (−77%), and `bench/gc.lua`
  runs 4.0% fewer instructions (#151).
- Non-emergency collections now shrink the stacks of suspended coroutines during the atomic
  traversal (`traversethread` → `luaD_shrinkstack`), in both incremental and generational modes,
  once a coroutine has not run for a whole cycle (a thread that ran since the previous atomic phase
  keeps its stack once, so the resumer and an active generator don't regrow their register window
  after every collection), and a `coroutine.yield` frame without a continuation drops its unused
  `LUA_MINSTACK` headroom while suspended. The running thread keeps its 264-slot register window,
  and a resumed coroutine regrows the window when it next needs it. Measured with
  `collectgarbage("count")` after two full collections over 10,000 suspended coroutines, a
  100-iteration loop drops from 44,397 KiB to 10,804 KiB, within 6.1% of the 10,179 KiB
  short-function case (`lua5.5`: 10,944 KiB) (#154).
- Coroutine switches take shortcuts in the threaded interpreter (#161): `coroutine.yield` called
  in a coroutine that may yield ends the run without calling the Rust function, and the next resume
  starts from the frame parked at the yield instead of loading it. A `coroutine.wrap` round trip
  costs 1,374 instructions (was 1,453, Lua 5.5.1 821), a resume/yield round trip 1,649 (was 1,726,
  Lua 5.5.1 1,113), and `bench/coroutines.lua` runs 4% fewer instructions; a coroutine that never
  yields costs 12 more. The rest of the gap needs thread switches inside one run of the threaded
  interpreter (`docs/performance.md`). `cargo xtask ci test` now also runs the coroutine tests in
  its release runs.
- `pcall` and `xpcall` of a Lua function run inside the threaded interpreter as frames of its own
  where nothing can yield (#159), and an error goes back to such a frame without leaving it:
  `pcall(f, i)` costs 606 instructions per iteration (was 906, Lua 5.5.1 633), `xpcall(f, h, i)` 642
  (was 998, Lua 5.5.1 677), and the same `pcall` with an error every third call 1,292 (was 1,661,
  Lua 5.5.1 1,579). An error caught in a loop no longer shrinks the stack below the window of the
  loop's next call, which was grown back on every error. `bench/callbacks.lua` runs 4% fewer
  instructions and `bench/closures.lua` 3%; Rust-to-Lua calls cost a few instructions more
  (`sort` +1.1%, `coroutines` +0.9%). `cargo xtask ci test` now also runs the tests of the
  built-ins, metamethods and protected calls that the threaded interpreter runs in place in its
  release runs.
- `==` against a constant and `#` decide their common cases in the threaded interpreter without
  calling another function (#156): a comparison with a number, `nil`, a boolean or the same string
  costs 43 instructions (was 96, Lua 5.5.1 59), `#t` on an array whose border is at its length hint
  or one append past it 62 (was 113, Lua 5.5.1 102), `#s` 43 (was 53), and `t[#t + 1] = v` runs 17%
  fewer instructions per element. `t[2] = v` (a constant integer key) costs 53 instructions (was
  58). `bench/gc.lua` runs 2% fewer instructions and no workload runs more. Why the other hot
  handlers still save registers is in `docs/performance.md`.
- `type`, `rawequal`, `rawlen`, `rawget`, `setmetatable` on a table without a metatable and
  `math.sqrt`/`abs`/`floor`/`ceil` run inside the threaded interpreter without a call frame when
  their arguments are the common case (#149): `type(i)` costs 221 instructions per call (was 655,
  Lua 5.5.1 258) and `setmetatable({}, mt)` 316 (was 593, Lua 5.5.1 333); `nbody` runs 7% fewer
  instructions. Any other argument takes the general call, which reports errors as before. Setting
  a metatable tests the table's color before the write barrier, as `luaC_objbarrier` does.
- With `jit`, a numeric `for` loop over table array parts that matches none of the hot-loop tier's
  specialized plans (sums, fills, read-modify-writes) is no longer compiled to its general IR,
  which ran every measured loop shape 1-12% slower than the threaded interpreter (#157); such loops
  now cost what they cost without `jit`. The fill in `bench/sort.lua` went from 240 to 216
  instructions per element (default build: 215), and `tables` runs 1.7% fewer instructions. The
  general IR, still the fallback of the specialized plans, saves only the registers a side exit
  must restore instead of all of them on every iteration.
- With `jit`, a hot loop whose compiled kernel stops before completing an iteration (its body
  reaches a metamethod) backs off instead of running the kernel again at every backedge (#158):
  after 64 such runs in a row it turns negative and is tried again after 16 later runs of it,
  doubling with each back-off. A loop calling a Lua `__index` ran 1.97x the default build's
  instructions, one calling `__add` 1.20x and `bench/callbacks.lua` 1.19x; all are now within
  1.02x. `tables` runs 20% and `bench/jit/for_next.lua` 16% fewer instructions. The hot-loop tier
  no longer sums its kernels' size on every backedge.
- Lua metamethods of arithmetic (`__add`, `__sub`, ... with a table as first operand) and `__eq`,
  `__lt` and `__le` of two tables run as frames of the threaded interpreter instead of through a
  fresh Rust-to-Lua call (#150): `bench/methods.lua` runs at 0.92x of Lua 5.5.1 (was 1.15x) with
  17% fewer instructions; `acc + v` with `__add` costs 2,247 instructions (was 2,875, Lua 5.5.1
  2,439) and `a == b` with `__eq` 955 (was 1,272, Lua 5.5.1 727). Unbounded metamethod recursion
  still ends in `C stack overflow` at the same depth, also across yields, and a tail call of a
  built-in that runs in place (`return setmetatable(o, mt)`) returns without leaving the
  interpreter.
- `cargo xtask bench` (every mode) and `cargo xtask bench-jit` build rust-lua with every function
  aligned to 64 bytes (`-C llvm-args=-align-all-functions=6`, in `target/align-64/`), so a change
  that moves the hot code by a few bytes no longer shifts timings by up to 14%; the residual is
  about 3.5%. `--align <bytes>` and `--no-align` choose otherwise, the reports record the
  alignment, and `cargo xtask bench-chart` refuses to combine different ones
  (`--previous-alignment` for a report of an older xtask) (#146).
- A collector step empties only the populated slots of the prototype and closure caches and
  reuses its root lists instead of allocating them: a short-lived `coroutine.wrap(f)(i)` takes
  3,619 instead of 3,913 instructions (Lua 5.5.1: 2,692), and `gc`, `coroutines` and `methods`
  execute about 1% fewer instructions. The resume/yield round trip is unchanged; what keeps it
  above Lua 5.5.1 is in `docs/performance.md` (#151).
- Calls, tail calls and returns between different Lua closures in the threaded interpreter
  (`vm/threaded.rs`) now use a 128-entry direct-mapped `State::closure_cache` (cleared on GC and
  `debug.upvaluejoin`) and keep `(cl, proto, uv0, uv1)` directly on `FastState`. Cross-closure
  calls drop from 369 to 296 instructions per call (−20%), composed call/tail-call chains from
  32,339 to 26,015 (−20%), and `bench/closures.lua` and `bench/spectralnorm.lua` take about 8%
  fewer cycles in both builds; `fib` and `sort` take about 3% more (#148).
- GitLab CI no longer runs merge-request pipelines next to branch pipelines. A branch push runs
  `fmt`, `clippy` and `test:stable` without coverage. The full set, with coverage, MSRV, `no_std`,
  QEMU, `semver`, the official test suite with and without `jit`, and the release build of the CLI,
  runs on `master`, `dev`, tags and pipelines started through the API (`gw pipeline-run`), the web
  UI or a schedule. The heavy jobs then run once per merge request and once after the merge, instead
  of on every push as well (#153).
- Table array slots use one tag byte and an eight-byte payload, reducing array storage by
  43.75%. The collector scans tags to find collectable values. `rust-lua` now depends on
  `zerocopy` 0.8 (no default features, `derive`; also in `no_std` builds), whose checked
  conversions rebuild a `Value` from its tag and payload, so the crate keeps
  `unsafe_code = "forbid"` (#136).
- With `jit`, the array loop kernels check element types over an array part's tag bytes in
  16-byte blocks and then sum, fill or rewrite the eight-byte cells in bulk. With `jit`,
  `bench/jit/array_read`, `array_rmw`, `array_write` and `for_ipairs` execute 0.554×, 0.557×,
  0.595× and 0.100× of the previous instructions, and `bench/tables` 0.955×. The default build is
  unchanged. The measurements are in `docs/hot-loops.md` (#137).
- The CLI needs Rust 1.88 (ratatui 0.30.1 and later do); the library still needs Rust 1.85. The
  `test:msrv` CI job runs `cargo xtask ci test --package rust-lua` on 1.85, and the new
  `test:msrv-cli` job runs `--package rust-lua-cli` on 1.88. The REPL's logic moved from
  `crates/rust-lua-cli/src/repl.rs` to `session.rs`, where the plain REPL and the full-screen
  interface share it. That covers compiling a line (`return <line>` first, then continuation
  lines), the `local` warning, the `_PROMPT`/`_PROMPT2` lookup, printing results, and the history
  file. The plain REPL behaves as before (#65).
- Table array parts of 64 or more slots grow in place with `realloc` instead of being copied into
  a new allocation, so building a 100,000-element table takes about 1 ms less and 684 instead of
  1,168 page faults; smaller arrays are still copied. Together with #139's nested-loop folding, the
  `jit` build runs `bench/jit/array_read`, `array_write` and `array_rmw` in 16.9%, 30.5% and 31.7%
  of LuaJIT's time (from 71.1%, 116.2% and 103.0%), while every `bench/*.lua` workload stays within
  1.009× of the default build's executed instructions and the default build within 1.004× of its
  own before the change. The measurements are in `docs/hot-loops.md` (#130).
- Code outside the table module reaches a table's array part only through layout-neutral
  accessors (`table/array.rs`: `ArrayView`, `ArrayViewMut` and the `Table::array_*` methods),
  which copy values in and out instead of handing out `&Value`s, so the array part can move to
  Lua 5.5.1's tag byte plus 8-byte cell (#136). The threaded `GETI`/`GETTABLE` handlers compile
  to the same instructions as before. Every `bench/*.lua` workload executes within 1.0008× of
  the previous build's instructions with and without `jit`. With `jit`, `bench/jit/array_write`,
  `array_read`, `array_rmw` and `for_ipairs` execute 0.923×, 0.971×, 0.976× and 0.756× of them
  (#135).
- Catching an ordinary error with `pcall` or `xpcall`, immediately or after a yield, keeps the
  threaded interpreter's 264-slot register window, as the collector already did. Previously the
  next call grew the stack again. A memory error or an emergency collection may still release it.
  `bench/closures.lua`, which catches 100,000 errors, runs 1.6% fewer instructions in both builds
  (#144).
- The threaded interpreter prepares numeric `for` loops with integer bounds itself instead of
  leaving and re-entering for every loop entry. `bench/nbody.lua`, which enters 3,000,014 loops,
  executes 4.4% fewer instructions in both builds (#145).
- The intern table for short strings fills to 3/4 before it grows fourfold, instead of
  quadrupling at 1/2, so 20,000 strings take 512 KiB instead of 2 MiB. `bench/jit/for_pairs`
  takes 1,238 page faults instead of 1,752 and runs in 13.5 ms instead of 14.5 ms, 80% of
  LuaJIT's time. Its 50%-of-LuaJIT gate stays out of reach: the table construction alone takes
  longer, and `docs/hot-loops.md` gives the measurements (#131).
- Appends to a table's array part stay on the threaded interpreter's fast path: `OP_SETTABLE` and
  `OP_SETI` also write a nil array slot of a table without a metatable, and integer `OP_MOD` and
  `OP_MODK` no longer save registers for their float cases. Filling a 300,000-element table takes
  215 instead of 324 instructions per element in the default build (Lua 5.5.1: 179); `tables`
  runs 5% fewer instructions (#152).
- Simple coroutine resumes, `coroutine.wrap` calls (including generic `for` `OP_TFORCALL`), yields,
  and returns now switch threads inside one run of `State::execute_from` in release builds without
  adding fields to `FastCtx` or `FastState`, using 16-byte `FlatResume` boundary records for errors,
  general yields, and lazy `CallInfo` materialization for `debug` inspection. `bench/coroutines.lua`
  executes 17.8% fewer instructions in the default build (15.3% with `jit`), with no regression on
  `sort`, `callbacks`, or `fib` (#162).

### Fixed

- Lua functions called from Rust (a `table.sort` comparator, a `gsub` replacement function, a
  metamethod, a `pcall` body) enter the threaded interpreter directly instead of through
  `execute`: a comparator call takes 491 instead of 672 instructions (Lua 5.5.1: 382), and
  `table.sort` with a Lua comparator is faster than in 2.0.0 again (0.293 s against 0.324 s for
  300,000 integers; Lua 5.5.1: 0.220 s). New workload `bench/callbacks.lua`. `cargo xtask ci test`
  runs the new Rust-to-Lua call tests and the performance regression tests in release, where the
  threaded interpreter exists (#116).
- `State::hook_trap` gets its `inline(always)` in release builds again; a doc comment slipped
  between the attribute and the function in #132 (#116).
- Count hooks fire as often as in `lua5.5` in generic `for` loops. `OP_TFORPREP` runs the
  following `OP_TFORCALL`, and `OP_TFORCALL` the following `OP_TFORLOOP`, without a hook check,
  as `lvm.c`'s `goto l_tforcall` and `goto l_tforloop` do. A count hook used to fire once more
  per iteration and once more per loop (a 20-element `ipairs` loop with
  `debug.sethook(f, "", 1)` gave 74 events against 52). The random hot-loop programs compared
  with `lua5.5` draw count hooks again (#132).
- Loops inside coroutines run in the threaded interpreter, and with `jit` in the hot-loop tier,
  like loops on the main thread. A fresh coroutine's stack is smaller than the threaded
  interpreter's register window, which only the main thread or a stack of 64 slots grew, so their
  loops stayed in the switch interpreter: a 30M-iteration numeric loop took 0.78 s inside
  `coroutine.wrap` against 0.32 s outside, with `jit` too. A coroutine now grows the window after
  64 backward jumps in the switch interpreter, so coroutines that run no loop or only short ones
  keep their small stacks. New workloads `bench/coroutine_loops.lua` (a script run inside
  `coroutine.wrap`) and `bench/jit/co_for_loop.lua` (#118).
- A workspace version bump no longer breaks `cargo xtask ci qemu` (the required `test:qemu` job):
  when `examples/qemu-riscv32/Cargo.lock` records an older `rust-lua` than the workspace version,
  `ci qemu` updates that entry with `cargo update -p rust-lua` before its `--locked` firmware build,
  and a firmware lock that is still out of date fails with the command that fixes it. The release
  steps in `README.md` now include updating the firmware's lock file (#143).
- With `jit`, a numeric `for` loop that the tier does not accelerate no longer pays the backedge
  trap on every iteration when its body only jumps forward (`if`, `goto continue`) and the
  interpreter re-enters after a collector step: `bench/gc.lua` dropped from 1.022× to 1.012× of the
  default build's executed instructions, so every `bench/*.lua` workload is within 2% (#129).
- With `jit`, calls, tail calls and returns no longer re-arm the backedge trap for a function
  without a numeric `for` or backward jump, and a function whose loops can none be accelerated
  stops trapping as soon as its first loop is found so, instead of after each of its loops has
  run 64 times. `bench/closures.lua` dropped from 1.022× to 1.010× of the default build's executed
  instructions, `spectralnorm` from 1.017× to 1.007× and `coroutines` from 1.014× to 1.009×
  (#142).

## [2.0.3] - 2026-12-06

A bug-fix release for the release-build interpreter. A hot loop that wrote an upvalue still open
in its enclosing function (or a closed collectable upvalue), or that read a table with a
non-integer key, used a little native stack on every iteration and overflowed it after about
90,000 iterations. Behaviour and the public API are unchanged.

### Fixed

- Writing an open upvalue (or a closed collectable / uncached upvalue) or reading a non-integer
  table key inside a hot loop no longer overflows the native stack in release builds: split the
  bodies of `op_setupval_slow` and `op_gettable_slow` in `vm/threaded.rs` into `#[cold]` leaf
  helpers so their tail-dispatching wrappers hold no stack allocas and LLVM lowers every threaded
  slow-path `dispatch` to a sibling tail `jmp` (#128).

## [2.0.2] - 2026-12-05

A bug-fix release for embedders that cap the heap. A state built with `LuaBuilder::memory_limit`
skipped the faster interpreter of 2.0.1 and ran calls and loops 2.4–2.9x slower than an unlimited
state. It now runs as fast as an unlimited one, and the limit is enforced exactly as before. The
2.0.1 slowdown of `table.sort` with a Lua comparator is partly recovered. Behaviour and the public
API are unchanged.

### Added

- `cargo xtask bench --memory-limit <bytes>` also times `rust-lua` with a heap limit
  (`LuaBuilder::memory_limit`) and reports *limit / no limit* per workload. The CLI reads the
  limit from the new environment variable `RUST_LUA_MEMORY_LIMIT`. The new `bench/sort.lua` workload
  times `table.sort` with a Lua comparator and with the default order (#111).
- `cargo xtask bench-chart` draws the README's benchmark chart (`docs/benchmarks.svg`) from two
  `cargo xtask bench --json` reports, the previous release and the current build (#111).

### Fixed

- A state built with `LuaBuilder::memory_limit` runs as fast as an unlimited one again. In 2.0.1 it
  almost never entered the threaded VM, because the 256-slot register window was grown, and kept
  across collections, only without a limit, and fast table and closure creation were off too.
  Calls and loops were 2.4–2.9x slower than without a limit. The fast paths now check that their
  growth fits under the limit and otherwise take the slow path, so the limit is enforced as before.
  `cargo xtask bench --memory-limit 268435456`: limit / no limit 1.00x on the geometric mean
  (`fib` 2.44x → 1.04x, `loops` 2.94x → 0.99x, `tables` 1.42x → 1.00x) (#111).
- `table.sort` with a Lua comparator, which 2.0.1 made about 30 % slower than 2.0.0, is partly
  back: a Lua function called from Rust (a comparator, a metamethod) now returns inside the
  threaded VM instead of leaving it to redo the return in the switch loop. A 300k-element sort
  with `function(a, b) return a > b end` takes 0.368 s (2.0.0: 0.300 s, 2.0.1: 0.394 s);
  `bench/sort.lua` is within 7 % of 2.0.0. The rest is the fixed cost of entering the threaded VM
  per call, tracked in #116 (#111).

## [2.0.1] - 2026-12-05

A performance release: rust-lua 2.0.1 runs the `bench/` workloads 32% faster than 2.0.0 on the
geometric mean, reaching **0.97x** the time of the reference Lua 5.5.1 (down from 1.42x in 2.0.0)
while remaining 100% safe, `#![no_std]`-compatible Rust (`unsafe_code = "forbid"`). Behaviour and
the public API are unchanged: the official Lua 5.5.1 test suite passes and every workload prints the
same output.

### Speed comparison

Median wall-clock time of 5 runs after 1 warm-up run (`cargo xtask bench --runs 5 --warmup 1`,
`bench/*.lua`, x86_64 Linux; Lua 5.5.1 is the distribution's `lua5.5`, release builds). Lower is
better.

| Workload | Lua 5.5.1 | rust-lua 2.0.0 | rust-lua 2.0.1 | 2.0.0 / Lua | 2.0.1 / Lua |
|---|---:|---:|---:|---:|---:|
| `binarytrees` | 1.158 s | 1.303 s | 1.129 s | 1.22x | 0.98x |
| `closures` | 0.396 s | 0.566 s | 0.546 s | 1.48x | 1.38x |
| `compile` | 0.656 s | 1.080 s | 0.571 s | 1.72x | 0.87x |
| `coroutines` | 0.646 s | 0.929 s | 0.773 s | 1.56x | 1.20x |
| `fib` | 0.736 s | 0.980 s | 0.804 s | 1.44x | 1.09x |
| `gc` | 0.948 s | 1.253 s | 0.559 s | 1.32x | 0.59x |
| `loops` | 1.647 s | 1.903 s | 1.297 s | 1.15x | 0.79x |
| `methods` | 0.803 s | 1.120 s | 0.962 s | 1.39x | 1.20x |
| `nbody` | 1.235 s | 2.050 s | 1.299 s | 1.67x | 1.05x |
| `spectralnorm` | 1.211 s | 2.127 s | 1.612 s | 1.74x | 1.33x |
| `strings` | 0.674 s | 0.775 s | 0.502 s | 1.14x | 0.74x |
| `tables` | 0.478 s | 0.654 s | 0.387 s | 1.37x | 0.81x |
| **Geometric mean** | | | | **1.42x** | **0.97x** |

### Changed

- Direct-threaded tail-call VM dispatch in release builds (`vm/threaded.rs`) with a 128-entry
  handler table, split `FastState`/`FastVm` layout, cold slow-path splitting, inline
  table/upvalue/tailcall fast paths, and an owned prototype cache on `State`.
- Zero-AST single-pass direct compiler for runtime chunk loading (`compile/direct.rs`) with
  zero-allocation `RawToken` lexing and owned-string constant caching, cutting `compile` from 1.72x
  to 0.87x while keeping bytecode listings byte-for-byte identical to `luac5.5`.
- Compact runtime layouts and object pooling: contiguous collectable `Value` tags, 32-byte
  `CallInfo`, boxed `ThreadInner` + `ThreadPool`, 32-byte `Node` / 56-byte `Table` + `TablePool`,
  inline short `LuaString`, and a tombstone-free `StringTable`.
- Fast paths for `table.sort`/`insert`/`remove`, `string.format`/`gsub`/patterns/concatenation,
  coroutine resume/yield switching, Rust function calls, `setmetatable`, `math.sqrt`, and retaining
  the active stack window across GC cycles.

## [2.0.0] - 2026-12-03

### Added

- Additive Cargo features on `rust-lua` to compile out unused standard libraries (`lib-package`,
  `lib-coroutine`, `lib-string`, `lib-table`, `lib-math`, `lib-utf8`, `lib-debug`, and aggregate
  `libs`) and the source compiler (`compiler`). The base library is always present; uncompiled
  `StdLib` variants are no-ops in `Lua::open_libs`; debug hooks remain decoupled from `lib-debug`;
  and without `compiler`, `Proto`, `opcodes`, `dump`, and `undump` remain available to execute
  precompiled binary chunks while text chunks fail with `ErrorKind::Syntax` (#97).
- Public userdata in the embedding API: `UserData`, `UserDataMethods` (`add_method`,
  `add_method_mut`, `add_function`, `add_meta_method`, `add_meta_method_mut`, `add_meta_function`),
  `AnyUserData` (`borrow`, `borrow_mut`, `is`, `metatable`, `to_value`, `equals`),
  `Lua::create_userdata`, `Value::Userdata` (`Value::as_userdata`) and `IntoLua`/`FromLua`
  conversions, with one metatable cached per Rust `TypeId`, Lua-standard argument type errors,
  automatic drop on collection and `Lua::close`, and `#![no_std]` support (#96).
- `LuaBuilder::memory_limit(bytes)` and `Lua::used_memory()` for enforcing a soft memory limit on
  a state's heap estimate: exceeding the limit runs an emergency full collection without finalizers
  and raises a catchable `not enough memory` error (`ErrorKind::Memory`, no message handler, no
  traceback, preallocated message) (#95).
- `LuaBuilder::max_c_calls` (default 200, clamped to `20..=200`) and `LuaBuilder::max_lua_stack`
  (default 1,000,000, clamped to `40..=1_000_000`) to bound Rust-stack recursion (VM calls,
  coroutines, parser, binary-chunk undump, and pattern matching) and Lua stack slots on constrained
  targets, plus limit-taking `parse::parse_with_limit` (`parse::MAX_LEVELS`),
  `compile::undump::undump_with_limit`, and `compile::undump::undump_from_with_limit` (#94).
- `Lua::builder() -> LuaBuilder` with `.libs(..)` and `.build() -> Lua` for configuring a `Lua`
  state before creation (#93).
- `docs/api-stability.md` documenting the crate's semver guarantees (including `lex`, `parse`, and
  `compile`, and treating MSRV bumps as minor releases) and exclusions (error-message text and
  bytecode format) (#93).
- `cargo xtask ci semver` running a pinned `cargo-semver-checks` against the latest release tag
  with a JUnit report (`target/junit/semver.xml`), enforced by a required `semver` CI job (#93).
- The public `Table` can be traversed and read without metamethods: `Table::next` (`lua_next`),
  `Table::pairs` (raw, no `__pairs`), `Table::raw_get` (`lua_rawget`) and `Table::metatable`
  (`lua_getmetatable`) (#64)
- `Lua::set_stdout`, `Lua::set_stderr` and `Lua::set_stdin` redirect the standard streams of a state
  to Rust callbacks, also without `std`: `print`, `io.write`, `io.stdout`, warnings, `io.stderr`,
  `io.read`, `io.stdin`, `io.lines()` and `debug.debug`. With `std`, the output of `os.execute` and
  `io.popen(cmd, "w")` is captured into the callbacks too, and `os.execute` gets a null standard
  input when input is redirected (#63).
- Differential VM tests for the standard-library modules (#103): `debug`, `package`, chunk loading,
  the base-library argument helpers, the string/pattern/format/pack submodules, the table and utf8
  libraries.
- Non-doctest tests for the embedding API's conversions and errors, bringing
  `crates/rust-lua/src/api/convert.rs` and `api/error.rs` to 100% line coverage (#102).
- The `test:stable` job fails when the total line coverage is below 95.0%: `cargo xtask ci test --coverage` compares the Cobertura total with `MIN_COVERAGE` in `xtask/src/coverage.rs`, prints `coverage 94.8% is below the 95.0% minimum`, and fails the `test` check, while `target/coverage/{cobertura.xml,lcov.info}` and the JUnit report are still written. The gate is documented in `README.md` and `.gitlab-ci.yml` (#101)
- The library builds on bare-metal targets without atomics (for example the ESP32-C3's
  `riscv32imc-unknown-none-elf`) with `portable-atomic`/`portable-atomic-util` and the
  `unsafe-assume-single-core` assumption; `cargo xtask ci no-std` checks that target too (#91).
- Tests that cover the remaining branches of the VM core and the data model (#104): the fast paths
  of long-string table keys and metamethod opcodes, numeric `for` loops that coerce strings and
  floats, type errors named by `__name`, the `Upvals`/`RustUpvals` storage forms and their tracing,
  the arena's handle hashing, two-object access and sweep callbacks, thread switches and their byte
  accounting, the collector's parameter encoding, per-kind ages, weak-table and finalizer guards,
  and the status-code decoding of `LuaError`.
- Publishing automation for the 2.0.0 release: the manual `publish:crates-io` job (tag pipelines)
  uploads the `rust-lua` library and then the `rust-lua-cli` crate to crates.io, waiting for the
  library to reach the registry index before the CLI, and the manual `sync:upstream` job mirrors
  `master`/tags to `github.com/javerik/rust-lua` as one squash commit (minus the paths in
  `.upstream-exclude`, through `scripts/sync-upstream.sh`).

### Changed

- **Breaking (2.0.0)**: `rust-lua`'s default features are now `["std", "libs", "compiler"]`. Users
  compiling with `default-features = false` now get only the core VM, base library, and binary
  chunk loader; opt back in to the `no_std` standard libraries and source compiler with
  `features = ["libs", "compiler"]` or individual `lib-*` features (#97).
- **Breaking (2.0.0)**: bumped the workspace version to `2.0.0` and marked `Value`, `ErrorKind`,
  and `StdLib` `#[non_exhaustive]` so new variants can be added in minor releases (#93).
- Further interpreter speed work across the VM, tables, the heap, the lexer and the compiler (#90).
- More tests for the compiler, parser, lexer and number modules: AST line helpers, opcode metadata,
  binary-chunk loader errors, verifier rules and numeric edge cases (#105).

### Fixed

- CI keeps the pinned `cargo-llvm-cov` and `cargo-nextest` archives in the downloads cache: `xtask` now checks the archive on every run, also when `target/tools/` was restored from the build cache, so the downloads cache is no longer overwritten with an empty `.cache/` and a cold build does not download them again (#110)
- Regressions of that work, each with a test against `lua5.5` (#90): `coroutine.resume` panicked
  or rejected valid calls with very many arguments or results, call hooks missed self-recursive
  calls, `debug.upvaluejoin` in a metamethod, iterator or hook was not seen by the running frame,
  integer keys were truncated on 32-bit targets, loading many long string constants was quadratic,
  and thread stack and frame growth was not counted by the collector.

## [1.0.1] - 2026-11-07

A performance release: rust-lua 1.0.1 runs the `bench/` workloads 25% faster than 1.0.0 on the
geometric mean (up to 45% on `strings`), bringing it from 2.73x to 2.06x the time of the reference
Lua 5.5.1. Behaviour is unchanged: the official test suite still passes and every workload prints
the same output on all three interpreters.

### Speed comparison

Median wall-clock time of 7 runs after 1 warm-up run, the three interpreters interleaved run by run
(`bench/*.lua`, Intel Core i7-6700K, x86_64 Linux; Lua 5.5.1 is the distribution's `lua5.5`, both
rust-lua versions are release builds of their tag). Lower is better.

| Workload | Lua 5.5.1 | rust-lua 1.0.0 | rust-lua 1.0.1 | 1.0.1 vs 1.0.0 | 1.0.0 / Lua | 1.0.1 / Lua |
|---|---:|---:|---:|---:|---:|---:|
| `binarytrees` | 0.986 s | 2.479 s | 1.774 s | -28% | 2.51x | 1.80x |
| `closures` | 0.351 s | 0.762 s | 0.687 s | -10% | 2.17x | 1.96x |
| `compile` | 0.594 s | 1.216 s | 1.123 s | -8% | 2.05x | 1.89x |
| `coroutines` | 0.550 s | 1.694 s | 1.385 s | -18% | 3.08x | 2.52x |
| `fib` | 0.604 s | 1.914 s | 1.627 s | -15% | 3.17x | 2.69x |
| `gc` | 0.888 s | 1.656 s | 1.351 s | -18% | 1.86x | 1.52x |
| `loops` | 1.528 s | 4.047 s | 2.440 s | -40% | 2.65x | 1.60x |
| `methods` | 0.750 s | 2.272 s | 1.843 s | -19% | 3.03x | 2.46x |
| `nbody` | 1.121 s | 5.991 s | 3.356 s | -44% | 5.34x | 2.99x |
| `spectralnorm` | 1.106 s | 4.419 s | 2.970 s | -33% | 4.00x | 2.69x |
| `strings` | 0.629 s | 1.413 s | 0.781 s | -45% | 2.25x | 1.24x |
| `tables` | 0.455 s | 1.015 s | 0.967 s | -5% | 2.23x | 2.12x |
| **Geometric mean** | | | | **-25%** | **2.73x** | **2.06x** |

`cargo xtask bench` reproduces the rust-lua / Lua 5.5.1 columns on any machine.

### Added

- `cargo xtask bench` compares the speed of the release `rust-lua` with the reference Lua 5.5.1 on the workloads in `bench/` (calls, loops, tables, strings, closures, metatables, coroutines, allocation, `nbody`, `spectralnorm`, `binarytrees`, and `compile`, which `load`s the official test suite without running it). It prints a Markdown table of median wall-clock times, the `rust-lua / reference` ratios and their geometric mean, and writes it to `target/bench/report.md` together with a JSON file holding every sample. A workload fails only if a run errors or the two interpreters print different output. The reference is `lua5.5` from `PATH`, `--reference <path>`, or the pinned Lua 5.5.1 source release, which is downloaded and built with `--build-reference` or when `lua5.5` is missing. A manual `bench` job in GitLab CI keeps the report as an artifact (#71)
- `cargo xtask bench --perf` and `--callgrind` profile the workloads instead of timing them, on a new `profiling` Cargo profile (release plus debug info). `--perf` writes `perf record` data, a `perf report` top list and folded stacks per workload to `target/bench/perf/`; `--callgrind` runs both interpreters under callgrind and reports the instructions executed (Ir) per workload and the `rust-lua / reference` ratio in `target/bench/callgrind/`. Both still compare the output with the reference and fail clearly if `perf` or `valgrind` is missing or `perf_event_paranoid` forbids sampling (#73)
- The opt-in `opcode-stats` Cargo feature counts every executed Lua instruction and every pair of consecutive instructions, for all coroutines and metamethod calls of a state. `Lua::opcode_stats()` returns a snapshot (`OpcodeStats`) and `Lua::reset_opcode_stats()` clears it. The CLI passes the feature through and, with `RUST_LUA_OPCODE_STATS=<path>`, writes the histogram as JSON at exit. Without the feature the interpreter loop compiles to the same code; `cargo xtask ci clippy`, `no-std` and `test` also check the feature (#74)
- `docs/performance.md`: a performance analysis of rust-lua 1.0.0 against Lua 5.5.1 (timing, callgrind instruction counts, perf profiles and opcode histograms per workload, a build-settings experiment, a check of the suspected hot spots), with the optimization opportunities ranked and filed as issues #76–#85 (#75)

### Changed

- Release builds of the workspace, including the published `rust-lua` CLI, use fat LTO, one codegen unit and `panic = "abort"`: about 12% less time on the geometric mean of `bench/` (up to 30% on `loops`), and a smaller binary. Crates that depend on `rust-lua` keep their own profile settings (#76)
- Arithmetic and bitwise opcodes use handlers with a fixed operator that release builds inline into the interpreter loop, so integer and float operations need no operator dispatch: `loops` 23%, `nbody` 22% and `spectralnorm` 20% faster (#81)
- Collections no longer walk the whole intern table of short strings: freed strings leave stale entries that lookups skip and rebuilds drop, and the table shrinks at the end of a full or major cycle; `strings` 11% and `gc` 7% faster (#86)
- Table fields with constant short-string keys are read with a precomputed hash and a handle comparison, and writes to existing fields need one lookup instead of two: `nbody` takes 28% fewer instructions, `methods` 8.5% fewer (#80)
- Long strings are hashed only when first used as a table key, not when created, as in the reference: building long strings (for example by repeated `..`) no longer reads every byte to hash it; `strings` runs 15% faster (#77)
- The intern table of short strings removes dead strings with tombstones instead of rebuilding the whole table after every collection that frees one: `strings` 7% faster (#79)
- The compiler's constant cache is a hash map instead of an ordered map: loading source code takes about 6% fewer instructions (#85)
- Calling a Lua function no longer clones the prototype's reference-counted data in `precall`/`pretailcall` (#83)
- Switching coroutines no longer clears the dead part of the outgoing stack; the collector clears dead stack slots when it traverses a thread in the atomic phase, as the reference does: `coroutines` 10% faster (#84)
- Minor collections in generational mode visit only young objects and old objects touched by a barrier, not every object: `binarytrees` 24% faster, `gc` 6% (#78)

## [1.0.0] - 2026-11-06

The first release: a memory-safe Lua 5.5.1 interpreter in Rust, as a library crate (`no_std` +
`alloc`, with a default `std` feature) and the `rust-lua` command-line interpreter and REPL. It
passes the official Lua 5.5.1 test suite (`all.lua` and every file on its own, except the parts
that load the suite's C library), compiles every file of the suite to the same bytecode as
`luac5.5`, and implements every standard library. Highlights:

- The complete Lua 5.5 language: lexer, parser (including `global` declarations and attributes),
  a compiler with the code generation of `lcode.c`/`lparser.c`, and a virtual machine with the
  semantics, limits and error messages of the reference.
- Coroutines, to-be-closed variables, weak tables and ephemerons, `__gc` finalizers, and
  incremental and generational garbage collection ported from `lgc.c`.
- All standard libraries: base, `package`, `coroutine`, `string` (patterns, `format`, `pack`,
  `dump`), `table`, `math`, `utf8`, `debug`, and with `std` also `io` and `os`.
- Binary chunks written byte for byte as `lua5.5` writes them and loaded through a bytecode
  verifier, so a malformed or hostile chunk is a load error, never a crash.
- A public embedding API (`Lua`, `Chunk`, `Value`, `Table`, `Function`, `IntoLua`/`FromLua`,
  `Error`, `StdLib`, `InterruptHandle`), every item with a doctest.
- The `rust-lua` CLI, a port of `lua.c` with its options, environment variables, error output and
  an interactive REPL with line editing and history.
- `unsafe` code is forbidden in every crate; the minimum supported Rust version is 1.85.

Known differences from the reference are listed in `docs/vm.md` ("Known deviations from the
reference"); most notably, C modules cannot be loaded.

### Added

- Release automation in GitLab CI: every pipeline builds the `rust-lua` CLI in release mode and keeps `rust-lua-x86_64-unknown-linux-gnu` and its `.sha256` as the `build:cli` artifact. A last `publish` stage, which runs only when every other job passed, uploads both to the generic package registry (`rust-lua/latest` on `master`, `rust-lua/X.Y.Z` on a tag `vX.Y.Z`) and, on a tag, creates the release with links to the package files. A tag that does not match the workspace version fails the build. The `lua-tests` conformance job is now required (#70)
- `cargo xtask lua-tests` runs `all.lua`, the suite's own driver, as one more JUnit case after the per-file cases (only if named when a file list is given), so the suite is also checked in one process in full mode; `tests/lua-5.5/skip.txt` accepts `<file>:<first>-<last> <reason>` entries, whose lines the harness blanks in the unpacked copy (keeping line numbers, failing on a range outside the file), and skips the two blocks that need the suite's C library `lib2-v2` (`attrib.lua:335-352`, `main.lua:251-253`) instead of all of `all.lua` (#61)
- `rust_lua::LUA_RELEASE` (`Lua 5.5.1`), `rust_lua::LUA_COPYRIGHT` and `Lua::warning` (`lua_warning`), each with a doctest. `rust-lua -v` and the REPL banner now print `rust-lua 1.0.0 (Lua 5.5.1)  Copyright (C) 1994-2026 Lua.org, PUC-Rio`, so the official `main.lua` finds the release, and the REPL honours `LUA_READLINELIB` like `lua.c` 5.5.1 when the library cannot be loaded: a warning through the warning system and lines read without editing; `-E` ignores the variable (#57)
- The standalone `rust-lua` interpreter and REPL, as a port of `lua.c`: `rust-lua [options] [script [args]]` with `-e stat`, `-l mod`, `-l g=mod`, `-v`, `-E`, `-W`, `-i`, `--` and `-` (standard input); the `arg` table with negative indices; `LUA_INIT_5_5`/`LUA_INIT` (ignored with `-E`); generational collector mode like `pmain`; closing the state at exit; the reference exit codes; and errors with the `msghandler` traceback byte for byte as `lua5.5`. The REPL evaluates a line as `return <line>` first, continues incomplete statements detected from `<eof>` syntax errors, warns about `local`, prints results through `print`, has line editing and a persistent history file (`rustyline`, `$XDG_DATA_HOME/rust-lua/history` or the platform's data directory), exits with Ctrl-D, and interrupts running code through #15's `InterruptHandle` on Ctrl-C (`ctrlc`). New public API items, each with a doctest: `Lua::set_warnings`, `Lua::set_no_environment`, `Chunk::into_function` and `Function::call_main` (the `docall`/`pmain` frame, so tracebacks end with `[C]: in ?`); the `msghandler` now uses `__tostring` like the reference. Integration tests compare stdout, stderr and exit codes with `lua5.5`, and `cargo xtask lua-tests` runs the official suite through the real CLI (#16)
- `string.format` with Lua 5.5 conversion validation, flags, width and precision, quoted literals (`%q`), `__tostring`/`__name` support and pointer identities (`%p`). Integer and correctly rounded decimal/hexadecimal float formatting use core only, including subnormals, signed zero, infinities, NaNs and precision 99; differential tests cover every conversion and error in all collector modes (#48)
- Cargo workspace with the `rust-lua` library (`no_std` + `alloc`, default `std` feature) and the `rust-lua` CLI, GitLab CI, and `cargo xtask lua-tests`, which runs the official Lua 5.5 test suite against the CLI (#2)
- Lua 5.5 lexer (`rust_lua::lex`): all tokens with line numbers, integer/float numerals including correctly rounded hex floats, every string escape, long brackets and comments, and syntax errors in the reference format (`chunk:line: message near 'token'`). As in the reference build, `global` is a name unless the lexer is told to reserve it (#3)
- JUnit reports for every GitLab CI job, shown per test in merge requests: `cargo xtask ci <fmt|clippy|no-std|test>` (tests run with a pinned `cargo-nextest`) and `cargo xtask lua-tests --junit <path>` (#25)
- Code coverage in the `test:stable` job from the same test run as its JUnit report: `cargo xtask ci test --coverage` runs the nextest suite through a pinned, checksum-verified `cargo-llvm-cov`, writes `target/coverage/cobertura.xml` and `target/coverage/lcov.info`, and prints `Total line coverage: NN.N%`; GitLab shows the coverage per line in merge requests and reads the percentage for the coverage badge, while `test:msrv` stays uninstrumented (#51)
- Code coverage of the `lua-tests` conformance job: `cargo xtask lua-tests --coverage` builds the CLI with the environment of the pinned `cargo-llvm-cov` (`show-env`, after a `clean`, with `--remap-path-prefix`), runs every test file of the official suite instrumented so each process writes its own profile, and merges them into `target/coverage/lua-tests/cobertura.xml` and `target/coverage/lua-tests/lcov.info`, printing `Total line coverage: NN.N%` after the suite summary also when files fail or time out; the per-file JUnit report and `test:stable`'s own report and percentage are unchanged. `--coverage` refuses `--lua` and the job keeps its own `coverage:` regex and Cobertura artifact (#52)
- Lua 5.5 parser (`rust_lua::parse`): the complete Lua 5.5.1 grammar into a syntax tree with line numbers, including attributes, every form of `global` (contextual by default, as in the reference) and named vararg parameters; reference syntax error messages and parse-time checks; nesting limited to 200 levels (`C stack overflow`) with long operator and suffix chains stored flat, so hostile input cannot overflow the Rust stack; and a stable debug printer for the tree (#4)
- Runtime data model (internal, not public API yet): 16-byte `Copy` Lua values, a heap of typed arenas with generational handles (a stale handle is an error, never another object), immutable byte strings with seeded hashing and interning of short strings, Lua tables with array and hash parts (key normalization, `next` that stays valid while fields are assigned, `#` borders, pre-sizing), number conversions with exact integer/float comparisons, Lua 5.5 number formatting (`%.15g`, or `%.17g` when needed to read back exactly), and a stop-the-world mark & sweep collector (#5)
- Bytecode compiler (`rust_lua::compile`, internal compiler stage): compiles the syntax tree into heap-independent function prototypes in the Lua 5.5 instruction set (packed `u32` instructions with the `lopcodes.h` layout, documented in `docs/bytecode.md`), as a port of the code generation of `lcode.c`/`lparser.c`: register allocation, constants, jumps, constant folding and per-instruction lines are those of the reference. Name resolution of locals, upvalues and globals through `_ENV`, the 5.5 `global` declarations, `<const>` and `<close>` variables, read-only loop control variables and named vararg parameters, goto and labels, and the reference limits (`OP_LOADKX` past `MAXARG_Bx` constants); compile errors in the reference format; and a `luac -l -l` listing printer. For every file of the Lua 5.5.1 test suite the listing equals that of `luac5.5`, including the line column (#6)
- Virtual machine (internal, not public API yet): runs the compiled bytecode with the semantics of Lua 5.5, as a port of `lvm.c`, `ldo.c`, `ltm.c`, `lfunc.c` and the error parts of `ldebug.c`. All opcodes, including the 5.5 `for` loops and vararg tables; integer/float arithmetic, bitwise operations, comparisons, concatenation and length with the reference errors; every metamethod of the manual except `__gc` and `__mode`, with `__index`/`__newindex` and `__call` chains; multiple results, varargs, proper tail calls and shared upvalues; to-be-closed variables closed on every kind of block exit and on errors. Lua calls do not use the Rust stack, and the reference limits turn deep recursion into `stack overflow` and `C stack overflow` errors. Runtime errors carry positions and variable names (`attempt to index a nil value (global 'x')`), tracebacks have the `luaL_traceback` format, and internal `pcall`, `xpcall`, `error` and a minimal `print` exist for the base library. Continuations and finishing of interrupted opcodes prepare yields across `pcall` and metamethods (#8). The collector runs at the reference's safe points. Tested differentially against `lua5.5`, including excerpts of the Lua 5.5.1 test suite, also with a collection at every safe point; see `docs/vm.md` (#7)
- Coroutines and the `coroutine` library (internal VM, not public API yet): `create`, `resume`, `yield`, `status`, `wrap`, `isyieldable`, `running` and `close` as in Lua 5.5. Each coroutine is a thread with its own stack; yields cross `pcall`/`xpcall`, metamethods and `for` iterators, and yielding across a Rust call without a continuation is `attempt to yield across a C-call boundary`. Errors kill the coroutine and are returned by `resume`, or raised again by `wrap` with the caller's position; `coroutine.close` (also of the running coroutine) runs pending to-be-closed variables and returns the error status. Reference messages and C-call limits; tested against `lua5.5`, including excerpts of `coroutine.lua` (#8)
- Public embedding API (`rust_lua::{Lua, Chunk, Value, Table, Function, IntoLua, FromLua, Error}`): `Lua::new` opens the implemented standard libraries and `Lua::empty` plus `open_libs(StdLib)` chooses them; chunks load from strings, bytes or files (skipping a `#` first line) with a chunk name and an optional `_ENV` and run with `exec` or `eval` into typed results; globals and tables are read and written; Rust closures register as Lua functions and Lua functions are called from Rust; `IntoLua`/`FromLua` (and the `Multi` variants and tuples) convert primitives, strings, byte strings, options, tables and functions; rooted values stay alive across collections; and `Error` distinguishes syntax, runtime (with the traceback captured by a message handler), memory, conversion and I/O errors and implements `core::error::Error`. Rustdoc with doctests on every public item and a runnable `examples/embedding.rs` (#9)
- Base and package libraries (internal VM, not public API yet): the complete base library of `lbaselib.c` (`assert`, `collectgarbage`, `dofile`, `error`, `getmetatable`, `ipairs`, `load`, `loadfile`, `next`, `pairs`, `pcall`, `print`, `rawequal`, `rawget`, `rawlen`, `rawset`, `select`, `setmetatable`, `tonumber` with a base, `tostring`, `type`, `warn`, `xpcall`, `_G` and `_VERSION`) with the reference argument-error messages and the `__tostring`, `__name`, `__pairs`, `__index` and `__metatable` metamethods, and the package library of `loadlib.c` (`require`, `package.path`/`cpath` from `LUA_PATH_5_5`/`LUA_PATH` and `LUA_CPATH_5_5`/`LUA_CPATH`, `loaded`, `preload`, `searchers`, `searchpath`, `config`, and `loadlib`, which reports that C modules are not supported). `load`/`loadfile` read text chunks with an optional `_ENV` and a `#` first line, `dofile` and the Lua searcher need the `std` feature, warnings follow `lua_warning` with `@on`/`@off`, and the base, package and `coroutine` libraries are stored in `package.loaded` as `luaL_requiref` does. Tested differentially against `lua5.5`, also with a collection at every safe point (#10)
- Weak tables and ephemerons (manual §2.5.4): `__mode` with `k`, `v` or both, read raw from the metatable at every collection, as a port of `getmode`, `traverseweakvalue`, `traverseephemeron`, `convergeephemerons`, `clearbykeys`, `clearbyvalues` and `iscleared` of `lgc.c`. A value reachable only through ephemerons whose keys are alive stays, strings are never removed, and removed entries keep dead keys so `next` keeps working. A collection now treats the stack above the top as dead, like the reference, so a register that is no longer live does not keep a weak entry. Tested differentially against `lua5.5`, including the weak-table cases of `gc.lua`, also with a collection at every safe point (#41)
- `__gc` finalizers and closing the state (manual §2.5.3): `setmetatable` marks an object for finalization when its new metatable has a `__gc` field (`luaC_checkfinalizer`); a collection separates the unreachable ones (`separatetobefnz`), resurrects everything they reach (`markbeingfnz`) and runs their finalizers in reverse order of marking, one per collector step in the `CallFin` state (`GCTM`, also for `collectgarbage("step")`) and all of them after a full collection, with collection stopped meanwhile (`GCSTPGC`: every `collectgarbage` option fails inside a finalizer, and a `stop` there does not leak out). An object is marked once (`FINALIZEDBIT`), also while it waits for its finalizer. A finalizer that is not a function is called like the reference (so it raises, which becomes a warning), a finalizer error emits the `error in __gc` warning like `luaE_warnerror` (only string error objects are shown) and never propagates, and `Lua::close` / `drop` run every pending finalizer, also for reachable objects (`luaC_freeallobjects`), exactly once, marking no new ones meanwhile (`GCSTPCLS`). Call errors of finalizers are named `metamethod '__gc'` through a `CIST_FIN` frame bit. Tested differentially against `lua5.5`, including the `__gc` cases of `gc.lua`, also with a collection at every safe point (#42)
- String library foundation (internal VM, not public API yet): the `string` module with the string metatable in the VM's type-metatable slot and `__index = string`, so `"10" + 1` is 11 and `("x"):upper()` works through the arithmetic coercion metamethods of `lstrlib.c` (`__add`, `__sub`, `__mul`, `__mod`, `__pow`, `__div`, `__idiv` and `__unm` converting numeric strings, with the reference errors, bitwise operators still errors) and the basic functions `byte`, `char`, `len`, `lower`, `rep` (with separator and the `resulting string too large` and `not enough memory` errors), `reverse`, `sub` and `upper`, with `posrelat`/`getendpos` semantics and the reference argument errors. The pattern, `format`, `pack` and `dump` functions are registered stubs (#47–#50). Tested differentially against `lua5.5`, also with a collection at every safe point (#46)
- Binary string packing (manual §6.4.2): `string.pack`, `string.packsize` and `string.unpack` implement the Lua 5.5 format options, endian control, native alignment and padding, integer widths through 16 bytes with overflow/sign-extension checks, floats, fixed and length-prefixed strings, and the reference errors. Differential tests cover round trips, alignment, byte order and malformed formats in every collector mode (#49)
- Userdata payloads and user values (`value/object.rs`, `heap/mod.rs`): a userdata carries an opaque Rust payload (`Box<dyn Payload>`, borrowed back as its concrete type and dropped when the collector frees the userdata, after any `__gc` finalizer) and any number of user values (`lua_(get|set)iuservalue`, `none` or `false` out of range). User values are traced and stored with the forward barrier, and the heap's byte estimate counts them and the payload's reported size, including growth while the payload is changed. The `luaL_*` helpers they need (`luaL_newmetatable`/`luaL_setmetatable` with registry lookups, `__name` and the `__gc` check, `lua_newuserdatauv`, `luaL_testudata`/`luaL_checkudata`) are in `vm/lauxlib.rs`, and `tostring` and argument errors name a userdata's `__name` type as the reference does. This is the foundation for the io (#13) and debug (#15) libraries. Tested with test-only userdata types in every collector mode (#45)
- Generational garbage collection (manual §2.5.2), as a port of the generational part of `lgc.c`: an age per object (`G_NEW` … `G_TOUCHED2`), the generational forward and backward barriers, minor collections that trace only young and touched objects (`youngcollection`, `markold`, `sweepgen`, `correctgraylists`), including weak tables and finalizers, whose pending finalizers run at the end of the collection, and the shifts between minor and major collections driven by `minormul`, `majorminor` and `minormajor` (`checkminormajor`, `checkmajorminor`). `collectgarbage("generational")` and `collectgarbage("incremental")` now convert the collector as `luaC_changemode` does (`entergen`, `minor2inc`), also in the middle of a cycle, `collectgarbage()` in minor mode is `fullgen`, and `collectgarbage("step")` runs one minor collection. A state starts incremental, as `lua_newstate` does; the standalone interpreter switches to generational like `lua.c`. The VM tests start in generational mode like `lua5.5` and run every snippet also with a minor collection at every safe point, plus the `gengc.lua` cases that need no `T` (#44)
- The `debug` library (manual §6.10, `ldblib.c`): `debug`, `gethook`/`sethook` with call, return, tail call, line and count events, `getinfo` with every option (`S`, `l`, `u`, `n`, `r`, `t`, `L`, `f`), `getlocal`/`setlocal` with temporaries and negative vararg indices, `getmetatable`/`setmetatable` for every type, `getregistry`, `getupvalue`/`setupvalue`, `upvalueid`/`upvaluejoin`, `getuservalue`/`setuservalue` and `traceback`, also on other threads (suspended or dead coroutines). Hooks are per thread and dispatched as `luaD_hook`, `luaG_tracecall` and `luaG_traceexec` do, so events, lines and transferred values match `lua5.5`; a hook runs without hooks, cannot yield, and calls `hook '?'`. Without a hook the interpreter loop tests one local flag per instruction. Stores go through the barrier-aware `Heap` setters, and `debug.setmetatable` registers `__gc` finalizers. `debug.upvalueid` returns a light userdata (a new value type). Lua 5.5's registry layout (`registry[1] = false`, the main thread at `LUA_RIDX_MAINTHREAD` 3). A public `InterruptHandle` (`Lua::interrupt_handle`, `Clone + Send + Sync`, `no_std`) makes running Lua code fail with `interrupted!` at its next hook check, like `lua.c`'s Ctrl-C. Tested differentially against `lua5.5` in every collector mode, including the hook trace of `coroutine.lua`, and within the depth limits with hooks set (#15)
- String patterns (manual §6.4.1, internal VM, not public API yet): `string.find` (with `init`, `plain` and the plain-search fast path for patterns without special characters), `string.match`, `string.gmatch` (with `init`; empty matches advance) and `string.gsub` with string, table and function replacements and the `n` limit, as a port of `lstrlib.c`'s matcher: character classes in the C locale and their complements, sets and ranges, `%b`, `%f`, anchors, up to 32 captures, position captures and back-references, with every reference error message. The matcher's recursion is counted against `MAXCCALLS` (200, `pattern too complex`), so hostile patterns cannot overflow the Rust stack, also at the top of a deep chain of `gsub` replacement functions; as in the reference, a replacement function cannot yield. Tested differentially against `lua5.5`, including the pattern sections of the official `pm.lua`, also with a collection at every safe point (#47)
- The `table`, `math` and `utf8` libraries (manual §6.5–§6.7, internal VM, not public API yet; opened by `Lua::new` and `StdLib::Table`/`Math`/`Utf8`), as ports of `ltablib.c`, `lmathlib.c` and `lutf8lib.c`. `table`: `concat`, `create` (with the reference's `out of range` and `table overflow` limits, and `not enough memory` instead of an abort), `insert`, `move`, `pack`, `remove`, `sort` (the reference quicksort `auxsort`, so `invalid order function for sorting` triggers on the same inputs; order functions run without yielding) and `unpack`, honouring `__index`, `__newindex`, `__len` and `__eq` like `lua_geti`/`lua_seti`/`luaL_len`, with `checktab`'s rules for non-tables. `math`: every function and constant of Lua 5.5 (no `LUA_COMPAT_MATHLIB` functions), integer/float results as the reference (`floor`, `ceil`, `modf`, `fmod`, `abs`, `tointeger`, `ult`), and `random`/`randomseed` with the reference xoshiro256** generator, `project` and seeding, so a seeded sequence equals `lua5.5`'s. With `std` the float functions are the C library's; without `std` they come from the `libm` crate, which now also provides `number::pow` (the hand-ported fdlibm `pow` is removed). `utf8`: `char`, `charpattern`, `codes`, `codepoint`, `len` and `offset` with the `lax` variants and the reference errors. Tested differentially against `lua5.5` in every collector mode, including the official `sort.lua`, `math.lua` and `utf8.lua` (with stand-ins for `string.format` and `os.clock`); the official `pm.lua` copy now uses the real `utf8` and `table` libraries (#12)
- Binary chunks (`rust_lua::compile::{dump, undump}`, internal compiler stage, and the VM): `string.dump(f [, strip])` writes the Lua 5.5 binary format byte for byte as `lua5.5` does (port of `ldump.c`; line information is now kept in the reference's compressed `lineinfo`/`abslineinfo` form), and `load`, `loadfile`, `dofile`, `debug.debug` and the Lua searcher read binary chunks when the mode allows it (port of `lundump.c`, with the reference `bad binary format (...)` and `attempt to load a binary chunk (mode is '...')` messages, a binary file after a BOM or `#` line, and a reader function read only as far as the chunk needs). Every loaded function passes a bytecode verifier (operands, jump targets, instruction pairs, the stack-top protocol, vararg returns, closing of upvalues, table sizes, line and local information), so a malformed or hostile chunk is a load error, never a panic; function nesting is limited to 200 and the loader allocates only for bytes it has read. Stripped functions report `=?`, `?:?:` and `(no name)` like the reference. Every file of the 5.5.1 test suite dumps to the same bytes as `lua5.5`, `luac5.5` output loads back unchanged, and mutated chunks that pass the verifier are run in the tests. A reader returning an empty string now ends the chunk, as the manual says (#50)
- The `io` and `os` libraries (manual §6.8–§6.9, `liolib.c`/`loslib.c`), with the `std` feature (opened by `Lua::new` and `StdLib::Io`/`StdLib::Os`; without `std` both stay accepted no-ops). `io`: `open` (every `[rwa]+?b*` mode), `close`, `read` and `lines` with the `n`, `l`, `L`, `a` and count formats (`read_number`'s 200-byte numerals; `lines` closes a file it opened and returns it as the to-be-closed value), `write` (numbers as `tostring`), `input`, `output`, `popen` (`r`/`w` through `/bin/sh -c`, `close` returns the exit status or signal), `tmpfile`, `type`, `flush` and `stdin`/`stdout`/`stderr`; file methods `close`, `flush`, `lines`, `read`, `seek`, `setvbuf` and `write`. Files are `FILE*` userdata (#45 payloads) with `__gc`, `__close`, `__tostring`, `__index` and `__name`, buffered like C stdio (including glibc's line buffering and `EBADF` for the wrong direction), and closed by `Drop` if nobody closed them; failures return `nil`, the `strerror` message and `errno`. The standard streams share `print`'s output, the warning output and `debug.debug`'s input. `os`: `clock`, `date` (every C99 conversion with `E`/`O` modifiers, `!` for UTC, `*t`/`!*t`), `difftime`, `execute`, `exit` (flushing every file, with `close = true` closing the state first), `getenv`, `remove` (files and empty directories), `rename`, `setlocale` (the C locale), `time` (date tables normalized and range-checked like the reference, `isdst` and DST gaps/folds handled as glibc's `mktime`) and `tmpname`. Local time zones come from the new optional `jiff` dependency, enabled only by `std`, because `std` cannot read them without `unsafe`. Tested differentially against `lua5.5` in every collector mode, in UTC and a CET zone with daylight saving time; the official `files.lua` passes (except one `popen` status that depends on `/bin/sh`, which fails for `lua5.5` too) (#13)

### Changed

- CI pipelines on merge requests skip `fmt`, `clippy` and `test:msrv`, while `master`, `dev` and other branches keep the full set. `gw.py` gains `pipeline-run <branch>` and reports the newest pipeline for an MR, and the `gw-done` phase uses it to force a full pipeline before handover (#62)
- The collector is organised by the phases and files of `lgc.c` (`heap/gc/`: driver, weak tables, finalizers, incremental steps and barriers; `vm/gc.rs`: safe points, roots and finalizer calls), and every store into a heap object goes through a barrier-aware `Heap` method. No behaviour changes; this is the foundation for weak tables, `__gc`, incremental and generational collection (#40)
- Incremental garbage collection, as a port of `lgc.c`: collection advances in bounded steps at the VM's safe points (one gray object per propagate step, 20 slots per sweep step, an indivisible atomic phase), with two whites, the forward and backward write barriers (`luaC_barrier`, `luaC_barrierback` with a gray-again list), debt pacing from `pause`, `stepmul` and `stepsize` with the reference's `luaO_codeparam` encoding, and exact byte accounting including tables and the running thread's buffers. `collectgarbage` now matches `lua_gc` for `collect`, `count`, `step [n]`, `stop`, `restart`, `isrunning`, `incremental`, `generational` and `param`. The VM tests run every snippet in a new `gc_step_stress` mode that steps the collector at every safe point, and `heap/gc/tests.rs` interleaves mutation with steps for every store site. Generational collections remain #44 (#43)
- Storing a userdata's user value uses the backward barrier (`luaC_barrierback`), as `lua_setiuservalue` does, instead of the forward one, so in generational mode the userdata becomes `touched1` like in the reference (#44)

### Fixed

- `collectgarbage()` that called finalizers now ends the collection in pause, as `fullinc` does. It used to stay in the finalizer phase, so the next cycle driven by `collectgarbage("step")` reported its end at once and freed nothing. This broke `gc.lua:64` when `all.lua` runs it with the suite's `tracegc` object, whose finalizer re-registers it every cycle (#60)
- The parser raises `too many local variables (limit is 200)` itself, at the reference's point, line and `near` token (`adjustlocalvars`), so a later syntax error no longer hides it: `errors.lua:769-777` (201 locals and no `end`) now gets `stdin:4: too many local variables (limit is 200) in function at line 2 near <eof>`, and the existing local-variable limit tests are exact. It counts a lower bound (a last `<const>` variable that may be a compile-time constant takes no register) and leaves the check to the compiler when the register limit fires first, which keeps the check as a backstop (#59)
- Closing the state (`os.exit(…, true)`, `Lua::close`, the end of the CLI) now follows `lua_close`: it closes the main thread's pending to-be-closed variables and open upvalues first, with a `nil` error and without the message handler (a `__close` error is passed to the next one and the last one is dropped, as `luaD_closeprotected` does), also when `os.exit` is called from a coroutine, and only then calls the pending finalizers. A finalizer that calls `os.exit(…, true)` during the close no longer loses the finalizers still pending: the nested close closes its variables and calls them before the process exits. `main.lua`'s finalizer-order and to-be-closed-at-exit checks pass (#56)
- Chunk loading as in Lua 5.5.1: `load` of a string or a reader no longer skips a `#` first line (only files do, as `luaL_loadfilex`); the `rust-lua` CLI runs binary script files, also after a BOM and a `#` line, from standard input and through `LUA_INIT=@file`, because `Lua::load_file` and `Lua::load` now read their bytes like a file and load binary chunks through the verifier; and all equal string constants of one loaded chunk, in all its functions and also from `string.dump`, are one string object (`%p`), as the reference's lexer and `lundump.c` share them (#55)
- Table sizing and `#` as in Lua 5.5.1's `ltable.c`: the array part follows 5.5's `computesizes` (`arrayXhash`, an array slot is worth a third of a node) and keeps its size in a rehash without array-index keys, a hash part with deleted entries gets a quarter more room, `OP_SETLIST` sizes the array part at once for a multi-value tail, and `#` searches from a per-table hint and its vicinity (`luaH_getn`) and probes the hash part with the seed-randomized `hash_search`; the official `nextvar.lua` table-length attack now ends at once instead of looping to `2^62` (#58)
- Standard-library differences from Lua 5.5.1: `ipairs` returns one iterator function on every call, also across collections; `luaL_typeerror` names a light-userdata argument `light userdata` while `type` still says `userdata`; `package.searchpath` replaces the whole `sep` substring (and nothing for an empty `sep`); `package.loadlib` returns `nil`, `dynamic libraries not enabled; check your Lua installation` and `"absent"`, and the C searchers report the same message, as a reference build without dynamic-library support does; and `@on`/`@off` are recognized only at the start of a warning, not in a continuation (#54)
- Recursive `__tostring` calls through `string.format` stay within the 2 MiB Rust stack on the Rust 1.85 MSRV as well as stable: the non-re-entrant `luaL_tolstring` fallback no longer keeps its formatting temporaries alive across metamethod calls. Regression coverage includes bare/modified `%s` and `%q` in all collector modes (#48)
- The pinned Lua 5.5 test suite, `cargo-nextest` and `cargo-llvm-cov` archives are cached in `.cache/` (outside `target/`, which CI only keeps for successful jobs) and GitLab CI saves that directory with `when: always`, so `lua-tests` no longer downloads the suite from `www.lua.org` on every pipeline. Downloads use a short connect timeout and a cached archive with a matching SHA-256 is reused; `--cache-dir` and `XTASK_CACHE_DIR` change the location (#53)

[Unreleased]: https://git.javerik.dev/opensource/rust-lua/-/compare/v2.1.0...master
[2.1.0]: https://git.javerik.dev/opensource/rust-lua/-/compare/v2.0.3...v2.1.0
[2.0.3]: https://git.javerik.dev/opensource/rust-lua/-/compare/v2.0.2...v2.0.3
[2.0.2]: https://git.javerik.dev/opensource/rust-lua/-/compare/v2.0.1...v2.0.2
[2.0.1]: https://git.javerik.dev/opensource/rust-lua/-/compare/v2.0.0...v2.0.1
[2.0.0]: https://git.javerik.dev/opensource/rust-lua/-/compare/v1.0.1...v2.0.0
[1.0.1]: https://git.javerik.dev/opensource/rust-lua/-/compare/1.0.0...v1.0.1
[1.0.0]: https://git.javerik.dev/opensource/rust-lua/-/tags/1.0.0
