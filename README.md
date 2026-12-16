# rust-lua

A memory-safe [Lua 5.5](https://www.lua.org/manual/5.5/) interpreter written in Rust, shipped as an
embeddable library crate and a `lua`-compatible command-line interpreter with a REPL.

- **Memory-safe**: `unsafe` code is forbidden in every crate (`unsafe_code = "forbid"`).
- **Embeddable**: the `rust-lua` library is `#![no_std]` and only needs `alloc`. Additive Cargo
  features select `std` (`io`/`os`), individual standard libraries (`lib-package`, `lib-coroutine`,
  `lib-string`, `lib-table`, `lib-math`, `lib-utf8`, `lib-debug`, or the aggregate `libs`), and
  the source `compiler` (`default = ["std", "libs", "compiler"]`; the base library is always
  compiled in).
- **Conformant**: passes the [official Lua 5.5.1 test suite](https://www.lua.org/tests/).
- **Fast**: **0.96x** geometric mean wall-clock time against reference Lua 5.5.1 across the 15-workload interpreter benchmark suite, **0.90x** with the opt-in `jit` feature (see [Benchmarks](#benchmarks)).

## Status

**2.1.0** — a complete Lua 5.5.1 interpreter. The `rust-lua` CLI passes the
[official Lua 5.5.1 test suite](https://www.lua.org/tests/) (`all.lua` and every file on its own);
only the parts that load the suite's C library are skipped, because rust-lua cannot load C modules
(see `tests/lua-5.5/skip.txt`). The known, intentional differences from the reference are listed in
[docs/vm.md](docs/vm.md#known-deviations-from-the-reference), the API stability policy in
[docs/api-stability.md](docs/api-stability.md), bare-metal embedding notes and measured footprint in
[docs/embedded.md](docs/embedded.md), and the changes of each release in
[CHANGELOG.md](CHANGELOG.md).

Table arrays use nine bytes per slot in both the default and JIT builds.

The experimental `jit` feature accelerates hot loops in safe Rust: numeric `for` loops with
straight-line integer, float and bitwise arithmetic bodies or table array reads and writes
(nested ones over an array part folded exactly into one pass), `while` and `repeat ... until`
loops, and generic `for` loops over `ipairs`, `pairs` and `next` on plain tables.
It is off by default: it adds about 13% to the binary size. The [study and benchmarks](docs/hot-loops.md)
compare it with LuaJIT and PUC-Lua and explain why it stays opt-in for now.

The library has a lexer and a parser for the complete Lua 5.5 grammar (`rust_lua::lex`,
`rust_lua::parse`) and a bytecode compiler (`rust_lua::compile`) that generates the Lua 5.5
instruction set with the code generation of the reference: for every file of the test suite its
listing equals that of `luac5.5 -l -l`, lines included (see [docs/bytecode.md](docs/bytecode.md)).
A virtual machine runs that bytecode with the Lua 5.5 semantics of operations, metamethods, calls,
errors, to-be-closed variables, coroutines, weak tables, `__gc` finalizers, userdata with Rust
payloads and user values, incremental and generational garbage collection, debug hooks, and
closing the state (`Lua::close`, `drop`, `os.exit(…, true)`: pending to-be-closed variables first,
then every pending finalizer), with the limits and error messages of the reference (see
[docs/vm.md](docs/vm.md)). Binary chunks are written by `string.dump` byte for byte as `lua5.5`
does and read back through a bytecode verifier.

The embedding API (`rust_lua::Lua`, `LuaBuilder`, `Chunk`, `Value`, `Table`, `Function`, `Thread`,
`AnyUserData`, `UserData`, `UserDataMethods`, `IntoLua`/`FromLua` and `Error`) runs text and binary
chunks, reads and writes globals, traverses tables, exposes Rust types as userdata with methods and
metamethods (`Lua::create_userdata`), registers Rust closures and calls Lua functions, redirects the
standard streams to Rust callbacks (`Lua::set_stdout`, `set_stderr`, `set_stdin`, also without
`std`), and an `InterruptHandle` stops running Lua code from another thread; every public item has a
doctest and `crates/rust-lua/examples/embedding.rs` is a runnable tour. All standard libraries
exist: base, `package` (`require`), `coroutine`, `string` (patterns, `format`, `pack`, `dump`),
`table`, `math`, `utf8`, `debug` and, with the `std` feature, `io` and `os`.

The `rust-lua` binary is the standalone interpreter of `lua.c`: `rust-lua [options] [script
[args]]` supports `-e`, `-l`, `-v`, `-E`, `-W`, `-i`, `--` and `-` (standard input), builds the
`arg` table with negative indices, runs `LUA_INIT_5_5`/`LUA_INIT`, enters generational collector
mode, and prints errors and tracebacks byte for byte as `lua5.5`. With `-i` (or when standard
input is a terminal and nothing else runs) it starts a REPL with line editing, a persistent history
file, `return <line>` evaluation, continuation lines for incomplete statements, Ctrl-D to exit and
Ctrl-C to interrupt running code. `rust-lua --tui` opens an optional full-screen interface (the
`tui` feature, on by default): an editor, a scrollable output pane, an inspector and a help bar
(#18). Prebuilt x86_64 Linux binaries are attached to each
[release](https://git.javerik.dev/opensource/rust-lua/-/releases).

## Layout

| Path | What |
|---|---|
| `crates/rust-lua` | The library crate `rust-lua` |
| `crates/rust-lua-cli` | The command-line interpreter (binary `rust-lua`) |
| `examples/qemu-riscv32` | Standalone bare-metal `riscv32imc` smoke firmware for QEMU (excluded from workspace) |
| `xtask` | Development tasks (`cargo xtask`), not published |
| `bench` | Benchmark workloads for `cargo xtask bench` |
| `tests/lua-5.5/skip.txt` | Files and line ranges of the official test suite that the harness does not run, with reasons |

## Building

The library requires Rust 1.85 or newer. The CLI requires Rust 1.88 or newer, for the ratatui
version behind its `tui` feature.

```sh
cargo build                                   # library and CLI
cargo test --workspace                        # unit tests
cargo build -p rust-lua --no-default-features # minimal no_std build (base library + binary chunks)
cargo build -p rust-lua --no-default-features --features libs,compiler
                                              # no_std with all no_std libraries and source compiler
rustup target add riscv32imc-unknown-none-elf # the ESP32-C3 target (once)
cargo build -p rust-lua --target riscv32imc-unknown-none-elf --no-default-features
                                              # minimal library for the ESP32-C3
```

### Cargo features

`rust-lua` defaults to `default = ["std", "libs", "compiler"]`:

| Feature | Enables |
|---|---|
| `std` | Operating-system features (`io` and `os` libraries, `Lua::load_file`, host stdio/env). |
| `lib-package`, `lib-coroutine`, `lib-string`, `lib-table`, `lib-math`, `lib-utf8`, `lib-debug` | Each individual `no_std` standard library. The base library is always compiled in. Opening a `StdLib` variant whose feature is disabled is a no-op. |
| `libs` | All seven `no_std` standard libraries above. |
| `compiler` | `lex`, `parse`, and the bytecode code generator. Without it, `compile::{Proto, opcodes, dump, undump}` remain available to run precompiled `luac5.5` / `string.dump` binary chunks, and text chunks fail with `ErrorKind::Syntax`. |
| `opcode-stats` | Opt-in opcode execution histogram (`Lua::opcode_stats`). Off by default. |

> **Breaking change in 2.0.0 (#97):** `default-features = false` previously compiled all `no_std`
> standard libraries and the source compiler; it now builds only the core VM, base library, and
> binary chunk loader. To keep the previous `no_std` feature set, enable
> `features = ["libs", "compiler"]` (or pick individual `lib-*` features).

`riscv32imc-unknown-none-elf`, the ESP32-C3's target, has no atomic instructions. There the library
uses `portable-atomic` and `portable-atomic-util` with `unsafe-assume-single-core` instead of
`core::sync::atomic::AtomicBool` and `alloc::sync::Arc`
(`crates/rust-lua/src/atomics.rs`): the operations disable interrupts with the privileged `csrrci`
instruction on the `mstatus` register, not through the `critical-section` crate, so the code must run
on a single core in a privileged mode — the assumption the `esp-hal` crates make for these chips.
`cargo xtask ci no-std` builds the host, `riscv32imc-unknown-none-elf`,
`riscv32imac-unknown-none-elf`, and `thumbv7em-none-eabihf` (#91, #98), and `cargo xtask ci qemu`
runs the `examples/qemu-riscv32` smoke firmware under `qemu-system-riscv32` within a 400 KiB RAM
budget. See [docs/embedded.md](docs/embedded.md) for allocator setup, target notes, and measured
flash, RAM, and stack usage.

## Usage

```sh
cargo run -p rust-lua-cli -- -v                       # rust-lua 2.1.0 (Lua 5.5.1)  Copyright (C) 1994-2026 Lua.org, PUC-Rio
cargo run -p rust-lua-cli -- script.lua a b           # runs a script with arguments
cargo run -p rust-lua-cli -- -e 'print(6 * 7)'        # runs a statement
cargo run -p rust-lua-cli -- -i                       # starts the REPL
cargo run -p rust-lua-cli -- --tui script.lua         # runs the script, then stays interactive
echo 'print("from stdin")' | cargo run -p rust-lua-cli -- -
```

The options are those of the reference `lua`: `-e stat`, `-l mod`, `-l g=mod`, `-v`, `-E`, `-W`,
`-i`, `--` and `-` (standard input). `LUA_INIT_5_5` and `LUA_INIT` run before the arguments unless
`-E` is given, and `arg` has the script name at index 0, the arguments after it at positive indices
and the ones before it at negative indices. Errors go to standard error with the `msghandler`
traceback, exactly as `lua5.5` prints them. In the REPL a line is first tried as `return <line>`
and its results are printed, incomplete statements continue on the next line, and the history is
kept in `$XDG_DATA_HOME/rust-lua/history` (or the platform's data directory). rust-lua has its own
line editing and loads no readline library: if `LUA_READLINELIB` is set (and `-E` is not given),
the REPL emits the reference's warning `unable to load readline library '<name>'` (visible with
`-W`) and reads lines without editing, as `lua` does when that library fails to load.

`--tui`, only as the first argument, runs the same command line in the full-screen interface: the
libraries, `LUA_INIT`, `-e`/`-l`/`-W` and the script run inside it, an error there does not end the
session, and it then stays interactive with the REPL's evaluation and the shared history file. It
needs a terminal on standard input and output, and a binary built with `--no-default-features`
(without `tui`) rejects it with the usage message.

### Full-screen TUI (`--tui`)

The layout is the editor at the bottom, the scrollable output pane above it, the inspector on the
right (hidden below 80 columns) and a one-line help bar. `print`, `io.write`, `io.stdout`,
`io.stderr`, warnings and child-process output go to the output pane; errors and warnings are red.
The inspector shows the globals sorted by name with type and raw previews (no Lua code runs for
them), expands tables one level at a time with cycles marked as already open and a 500-entry cap,
and shows the traceback of the last error below the globals until the next successful evaluation.
Lua code that reads standard input (`io.read`, `io.stdin:read`, `io.lines()` and `debug.debug`)
switches the editor to the `stdin> ` prompt; Enter delivers the line with its newline, Ctrl-D
delivers EOF, and the typed line is echoed into the output pane without entering the history.
Evaluation goes through the same REPL core as the plain REPL, so `return <line>` auto-printing,
incomplete-chunk continuation, the `checklocal` warning and error tracebacks are identical.

Key bindings:

| Key | Action |
|---|---|
| `Enter` | Run the chunk; when it is incomplete, continue on a new line |
| `Alt-Enter` | Insert a newline |
| `Up` / `Down` | Move the cursor; on the first/last line, walk the history |
| `Ctrl-P` / `Ctrl-N` | Walk the history shared with the plain REPL |
| `Home` / `End` | Start/end of line (`Ctrl`: start/end of the text) |
| `Ctrl`/`Alt-Left`/`Right` | Move by word |
| `Tab` | Insert two spaces |
| `Backspace` / `Delete` | Delete before/at the cursor |
| `PageUp` / `PageDown`, wheel | Scroll the output pane; `Up`/`Down` scroll lines when it is focused |
| `F1` | Toggle the full help overlay |
| `F2` / `F3` | Focus the output / inspector pane |
| `Esc` | Return to the editor |
| `Ctrl-L` | Clear the output pane |
| `Ctrl-C` | Interrupt running code (`interrupted!`); clear the editor when idle |
| `Ctrl-D` | Quit when the editor is empty |

With the inspector focused (`F3`): `Up`/`Down`/`PageUp`/`PageDown` move the selection, `Enter` or
`Right` expands/collapses the selected table, `Left` collapses or moves to the parent, and `/`
filters entries by substring (type, Backspace, Enter to finish).

The terminal is restored on normal exit, errors, panics and Ctrl-C. The help bar shows
"running…" while a chunk runs, and the `stdin>` prompt while Lua waits for input.

### Embedding

```rust
use rust_lua::{Function, Lua};

let mut lua = Lua::new();

// A Rust closure becomes a Lua function.
let add = lua.create_function(|(a, b): (i64, i64)| Ok(a + b));
lua.set_global("add", add).unwrap();

// Run a chunk and call a Lua function from Rust.
lua.exec("print(add(20, 22))").unwrap();
let function: Function = lua.load("return function(n) return n * 2 end").eval().unwrap();
let doubled: i64 = function.call(&mut lua, 21).unwrap();
assert_eq!(doubled, 42);
```

A runnable version is `crates/rust-lua/examples/embedding.rs`:

```sh
cargo run -p rust-lua --example embedding
```

### Conformance tests

```sh
cargo xtask lua-tests                 # build rust-lua and run the Lua 5.5 test suite
cargo xtask lua-tests pm.lua db.lua   # run only some files
cargo xtask lua-tests --lua lua5.5    # run the suite against another interpreter
cargo xtask lua-tests --coverage      # the same run, instrumented for line coverage
cargo xtask lua-tests --help          # all options (--soft, --port, --timeout, --release, --coverage, --cache-dir, --junit)
```

The harness downloads the pinned `lua-5.5.1-tests.tar.gz` with `curl`, verifies its SHA-256 and keeps
it in `.cache/lua-tests/` (`--cache-dir <DIR>` or `XTASK_CACHE_DIR` change the location; both are
relative to the workspace root). A cached archive with a matching checksum is reused, so later runs
need no network; without network access, place it at `.cache/lua-tests/lua-5.5.1-tests.tar.gz` by
hand. It unpacks a fresh copy into `target/lua-tests/` and runs every test file in its own
interpreter process, then `all.lua`, the suite's own driver, which runs them all again in one
process in full mode (with `tracegc` and the `string.dump` reloads) and ends with `final OK !!!`.
`all.lua` is always the last case; when files are named on the command line, it runs only if it is
one of them. The harness prints `PASS`/`FAIL`/`SKIP` per file and a summary, and writes each file's
output to `target/lua-tests/logs/`. The tarball is not committed. With `--junit <path>` it also
writes a JUnit report with one test case per file (including `all.lua`).

`tests/lua-5.5/skip.txt` has two kinds of entries, each with a reason: `<file> <reason>` does not run
the file (unless it is named on the command line), and `<file>:<first>-<last> <reason>` replaces
those lines of the unpacked copy with empty lines, so later line numbers, and the error messages
that contain them, stay as in the original. Line ranges apply to every run of the file, including
the one from `all.lua`, and the harness fails if a range is outside its file. They hide the blocks
that need the suite's C library `libs/lib2-v2.so`, which rust-lua cannot load.

`--coverage` builds `rust-lua` instrumented, through the pinned, checksum-verified `cargo-llvm-cov`
that `ci test --coverage` uses (its archive stays in `.cache/llvm-cov/`, the unpacked tool in
`target/tools/`). The build starts from `cargo llvm-cov clean`, gets
`--remap-path-prefix=<workspace>/=` so the report paths are workspace-relative, and every test file
writes its own profile; the profiles are merged after the suite into
`target/coverage/lua-tests/cobertura.xml` and `target/coverage/lua-tests/lcov.info`, and the run
prints `Total line coverage: NN.N%` after the suite summary. Files that fail or time out still count.
The `lua-tests` job uploads that directory as its Cobertura report and reads its own percentage with
`coverage:`; `test:stable` keeps its own report and number. `--coverage` needs the `llvm-tools`
component and refuses `--lua` (an external interpreter is not instrumented). It rebuilds the CLI and
runs it instrumented, roughly twice as slow, so a file may reach the `--timeout`; a file killed at
the timeout writes no profile and is reported as failing, as without coverage.

### Benchmarks

![rust-lua 2.1.0 (default and jit) vs. reference Lua 5.5.1 benchmark comparison](docs/benchmarks.svg)

```sh
cargo xtask bench                      # every workload, 5 timed runs each
cargo xtask bench fib nbody --runs 10  # selected workloads
cargo xtask bench --memory-limit 268435456  # also with a 256 MiB heap limit
cargo xtask bench --features jit       # rust-lua built with the opt-in jit feature
```

`cargo xtask bench` compares the release build of `rust-lua` with the reference Lua 5.5.1. Each
script in `bench/` (calls, loops, tables, `table.sort`, strings, closures, metatables, coroutines, loops inside a coroutine, allocation,
`nbody`, `spectralnorm`, `binarytrees`, and `compile`, which only `load`s the files of the official
test suite) runs in a fresh process with both interpreters, after a warm-up run. The task prints a
Markdown table with the median wall-clock times and the `rust-lua / reference` ratio per workload
and their geometric mean, and writes it to `target/bench/report.md`, with every sample in
`target/bench/results.json`. Both interpreters must print the same output, otherwise the workload
fails. The reference is `lua5.5` from `PATH`; without it (or with `--build-reference`) the pinned
Lua 5.5.1 source release is downloaded into `.cache/bench/` and built with `make posix`, which
needs `make` and a C compiler. `--reference <path>` uses another interpreter. `--features <list>`
builds `rust-lua` with those Cargo features of `rust-lua-cli` (for example `jit`) and records them
in both reports.

Embedders often cap the heap with `LuaBuilder::memory_limit`, and the interpreter can take a
different path then. `--memory-limit <bytes>` times `rust-lua` a second time per workload with that
limit and adds the columns *rust-lua (limit)* and *limit / no limit* (with its geometric mean) to
both reports. The limit reaches the CLI through the environment variable
`RUST_LUA_MEMORY_LIMIT=<bytes>`, which also works on its own (`RUST_LUA_MEMORY_LIMIT=1048576
rust-lua script.lua`) and which `-E` does not ignore. With `--perf` or `--callgrind`, the
memory-limited state is profiled instead.

The chart shows median wall-clock time relative to Lua 5.5.1 on x86-64 Linux. The v2.0.3 release
and both builds of 2.1.0 ran back to back on the same pinned CPU with five timed runs and one
warmup per workload, every function aligned to 64 bytes (#146). On the 13 workloads that v2.0.3
also has, the geometric mean was **1.03x** for v2.0.3, **0.95x** for the default build and
**0.90x** with `jit`; across all 15 it was **0.96x** and **0.90x**. The table gives the measured
times in seconds. The #160 section of
[the performance notes](docs/hot-loops.md#removing-jit-overhead-on-code-without-hot-loops-160) gives the separate
fixed-seed instruction counts. The manual GitLab `bench` job keeps its report for four weeks.

| Workload | Lua 5.5.1 | default | `jit` | default / Lua | `jit` / Lua | `jit` / default |
|---|---:|---:|---:|---:|---:|---:|
| `binarytrees` | 0.952 s | 0.952 s | 0.951 s | 1.00x | 1.00x | 1.00x |
| `callbacks` | 0.368 s | 0.498 s | 0.499 s | 1.35x | 1.35x | 1.00x |
| `closures` | 0.349 s | 0.394 s | 0.391 s | 1.12x | 1.12x | 0.99x |
| `compile` | 0.582 s | 0.527 s | 0.526 s | 0.90x | 0.90x | 1.00x |
| `coroutine_loops` | 0.790 s | 0.647 s | 0.528 s | 0.82x | 0.67x | 0.82x |
| `coroutines` | 0.541 s | 0.566 s | 0.577 s | 1.04x | 1.07x | 1.02x |
| `fib` | 0.601 s | 0.758 s | 0.762 s | 1.26x | 1.27x | 1.01x |
| `gc` | 0.881 s | 0.494 s | 0.478 s | 0.56x | 0.54x | 0.97x |
| `loops` | 1.485 s | 1.173 s | 0.824 s | 0.79x | 0.56x | 0.70x |
| `methods` | 0.744 s | 0.676 s | 0.689 s | 0.91x | 0.93x | 1.02x |
| `nbody` | 1.082 s | 1.001 s | 1.004 s | 0.96x | 0.89x | 1.00x |
| `sort` | 0.768 s | 0.905 s | 0.920 s | 1.18x | 1.20x | 1.02x |
| `spectralnorm` | 1.090 s | 1.439 s | 1.401 s | 1.33x | 1.28x | 0.97x |
| `strings` | 0.601 s | 0.464 s | 0.460 s | 0.77x | 0.76x | 0.99x |
| `tables` | 0.410 s | 0.324 s | 0.243 s | 0.79x | 0.59x | 0.75x |
| **Geometric mean** | | | | **0.96x** | **0.90x** | **0.94x** |

The Lua 5.5.1 column is the mean of the reference's medians in the two runs; the ratios are those
of each run. The [hot-loop study](docs/hot-loops.md) also compares the tier with LuaJIT on the loop
workloads of `bench/jit/`: with `jit`, ten of the twelve run in at most half of LuaJIT's time, among
them the nested array loops of `array_read`, `array_write` and `array_rmw` (about 1%).
[`docs/performance.md`](docs/performance.md) analyses where rust-lua 1.0.0 originally lost time
against the reference (2.6x on the geometric mean), workload by workload, and links the follow-up
issues. [`docs/luallaby/`](docs/luallaby/README.md) compares rust-lua with
[luallaby](https://crates.io/crates/luallaby) 0.1.0, another Lua interpreter in Rust: on the
workloads both finish, rust-lua is 17x faster, and it passes 31 files of the Lua 5.5.1 test suite to
luallaby's 5 (see [its compatibility report](docs/luallaby/compatibility.md)).

To see *where* the time goes, two profiling modes replace the timing. Both build `rust-lua` with
the `profiling` Cargo profile (the release settings plus debug info), run each workload once, and still fail a workload whose output differs from the
reference:

```sh
cargo xtask bench --perf nbody fib         # perf record: target/bench/perf/
cargo xtask bench --callgrind nbody        # instruction counts: target/bench/callgrind/
```

`--perf` samples `rust-lua` with `perf record --call-graph dwarf,32768 --user-callchains` at 1 kHz
and writes `<workload>.data`, the `perf report --stdio` top list `<workload>.txt` and folded stacks
`<workload>.folded` (root first, weighted by sample period) that any flame graph renderer reads. It
needs `perf` and `kernel.perf_event_paranoid` at most 2. `--callgrind` runs both interpreters under
`valgrind --tool=callgrind` (about 50 times slower), writes each profile with its
`callgrind_annotate` listing, and a report (`report.md`, `results.json`) with the instructions
executed (Ir) per workload and the `rust-lua / reference` Ir ratio, which, unlike time, does not
depend on the machine's load. It needs `valgrind`. Plain timing needs neither tool.

To see *which* Lua instructions a workload executes, build the CLI with the opt-in `opcode-stats`
feature and name an output file:

```sh
cargo build --release -p rust-lua-cli --features opcode-stats
RUST_LUA_OPCODE_STATS=nbody.json target/release/rust-lua bench/nbody.lua
```

At exit it writes a JSON histogram: the instruction total, every executed opcode with its count
(names as `luac5.5 -l` prints them) and the 50 most frequent pairs of consecutive opcodes. The
library exposes the same counts as `Lua::opcode_stats()`. Without the feature the interpreter loop
is unchanged; see [`docs/vm.md`](docs/vm.md#opcode-statistics).

### CI checks

GitLab CI runs each check through `cargo xtask ci`, which keeps the tool's normal output and always
writes a JUnit report to `target/junit/` (also when the check fails), so GitLab shows the results per
test in merge requests. There are no separate merge-request pipelines: a push runs one branch
pipeline, and its merge request shows it. A branch push runs the light set (`fmt`, `clippy`, and
`test:stable` without coverage). The full set (every job below, the official test suite with and
without `jit`, and the release build) runs on `master`, `dev` and tags, and in pipelines started
through the API, the web UI or a schedule. The `gw-done` phase of the agent workflow starts one with
`gw pipeline-run` before a merge request is handed over (#153). The same commands work locally:

```sh
cargo xtask ci fmt      # cargo fmt --check: one test case per unformatted file
cargo xtask ci clippy   # clippy -D warnings: one test case per diagnostic and per clean target
                        # (twice: default features and with `opcode-stats`)
cargo xtask ci no-std   # the library without std: minimal, each `lib-*` alone, `libs,compiler`
                        # and `opcode-stats`, on the host, `riscv32imc-unknown-none-elf`,
                        # `riscv32imac-unknown-none-elf`, and `thumbv7em-none-eabihf` (#91, #97, #98)
cargo xtask ci test     # cargo-nextest (test.xml), doctests (doctest.xml) and opcode-stats tests
cargo xtask ci test --coverage   # the same run, under LLVM source-based coverage
cargo xtask ci qemu     # build and run `examples/qemu-riscv32` under QEMU (qemu.xml) (#98)
cargo xtask ci semver   # cargo-semver-checks against the latest release tag (semver.xml)
```

On x86_64 Linux, `ci test` downloads a pinned, checksum-verified `cargo-nextest` into `.cache/nextest/`
(`cargo-llvm-cov` into `.cache/llvm-cov/` for `--coverage`) and `ci semver` downloads a pinned
`cargo-semver-checks` into `.cache/semver-checks/`, unpacking each under `target/tools/`. On
other platforms they use the installed `cargo` subcommand.

GitLab CI keeps `.cache/` in its own cache entry with `when: always`, so the pinned downloads are
transferred once per job (per runner) instead of once per pipeline, even when a job fails.

`ci test --coverage` runs the same nextest run through a pinned, checksum-verified
`cargo-llvm-cov` and, from it, writes `target/coverage/cobertura.xml` and `target/coverage/lcov.info`
and prints `Total line coverage: NN.N%`. In full pipelines, the `test:stable` job uploads the Cobertura report, so GitLab
shows the coverage of every line in the merge request, and reads the printed total for the coverage
percentage. The check fails when the total is below **95.0%** (the `MIN_COVERAGE` constant in
`xtask/src/coverage.rs`), so a coverage regression cannot pass silently; both reports and the JUnit
report are written before the comparison, so a failing run still has them. `test:msrv` runs without
coverage, and doctests are not included (doc-test coverage needs nightly Rust). `xtask` and the test
modules are left out of the report.

### Binaries, packages and releases

Every full pipeline builds the CLI in release mode (`build:cli`) and keeps it
as a job artifact in `dist/`: `rust-lua-x86_64-unknown-linux-gnu` (x86_64 Linux, glibc) and its
`.sha256`. The `publish` stage runs last, so only when every other job passed, the official test
suite included. It uploads both files to the project's generic package registry, as package
`rust-lua`:

- on `master`: version `latest`. The registry keeps every upload, and a download by file name returns
  the newest:
  `https://git.javerik.dev/api/v4/projects/opensource%2Frust-lua/packages/generic/rust-lua/latest/rust-lua-x86_64-unknown-linux-gnu`
- on a tag `vX.Y.Z`: version `X.Y.Z`, and a GitLab release named `rust-lua vX.Y.Z` whose notes are
  the `## [X.Y.Z]` section of `CHANGELOG.md` and whose assets link to the two package files.
  `build:cli` fails if `X.Y.Z` is not the workspace `version` in `Cargo.toml` or `CHANGELOG.md` has
  no section for it. The same tag adds two more manual jobs to the `publish` stage:
  `publish:crates-io` uploads the `rust-lua` library and then the `rust-lua-cli` binary crate (the
  library first, because the CLI depends on it), and `sync:upstream` publishes the commit, minus
  the paths in `.upstream-exclude`, as one squash commit on `main` of
  [github.com/javerik/rust-lua](https://github.com/javerik/rust-lua), plus the tag. To release, bump
  the version, update the QEMU firmware's lock file to it
  (`cargo update -p rust-lua --manifest-path examples/qemu-riscv32/Cargo.toml`), move the
  `[Unreleased]` entries to a dated `## [X.Y.Z]` section, merge, then tag `master`
  (`git tag v2.1.0 && git push origin v2.1.0`) and press play on both manual jobs. The firmware is
  its own workspace, so building the workspace does not update its lock file; `cargo xtask ci qemu`
  updates a lagging `rust-lua` entry by itself, but the committed file should match the release.

Full pipelines on other branches keep only the job artifact (one week).

## Agent workflow

The `gw-*` slash commands (`gw-refine`, `gw-task`, `gw-done`, `gw-refactor`) drive the GitLab issue
workflow defined in the `gitlab-workflow` skill. They work in both Claude Code (`.claude/commands/`)
and OpenCode (`.opencode/commands/`); both share the single skill in `.claude/skills/gitlab-workflow/`,
which OpenCode discovers automatically. The workflow requires `GITLAB_URL` and `GITLAB_TOKEN` in the
environment, and all GitLab calls go through the skill's `gw.py` helper.

## License

Licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE) or <https://www.apache.org/licenses/LICENSE-2.0>)
- MIT license ([LICENSE-MIT](LICENSE-MIT) or <https://opensource.org/licenses/MIT>)

at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in the
work by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any
additional terms or conditions.
