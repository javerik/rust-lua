# Hot numeric loops on Linux x86-64

## Decision

Proceed with the safe Rust tier as an opt-in implementation. Its hot-loop
median was 12.4% of LuaJIT's time, well inside the 50% target. The project
owner accepted its measured startup of 1.079 ms, compared with 1.078 ms for
the default interpreter. This is a decision for this tier and this measurement.
The original LuaJIT-relative startup gate is shown below for comparison.

Stop work on the native tier. It took 66.7% of LuaJIT's time on the loop,
above the 50% target, and also exceeded the original startup limit. The
`jit-native` feature and its Wasmtime dependency were removed in #120; the
#117 measurements below are kept as historical results.

| Engine | Hot loop, 32-run median | Fraction of LuaJIT | Startup, 200-run median | Fraction of LuaJIT |
|---|---:|---:|---:|---:|
| LuaJIT, JIT enabled | 11.100 ms | 100% | 0.845 ms | 100% |
| rust-lua, default | 52.176 ms | 470% | 1.078 ms | 128% |
| rust-lua, `jit` | 1.375 ms | 12.4% | 1.079 ms | 128% |
| rust-lua, `jit-native` (removed) | 7.407 ms | 66.7% | 1.191 ms | 141% |
| Original limits | 5.550 ms | 50% | 0.887 ms | 105% |

Each engine printed `50000005000000`. These results apply to the recognized
integer reduction. Disassembly of `rust_lua::vm::hotloop::reduce` in the
safe release binary shows that LLVM turned the batch into a fixed sequence
of integer multiplies, shifts and additions. It computes a whole batch in
constant time, which accounts for the unusually short hot-loop time.
For other bytecode the experimental feature adds a guard
at numeric backedges. The release executable grew from 2,056,880 bytes to
2,057,784 bytes for safe Rust and (before removal) 8,082,984 bytes for the native tier.
For the follow-up, retain the guarded fallback and measure representative Lua
programs before choosing additional loop bodies. The evidence supports this
reduction specifically.

## Prototype

The opt-in `jit` feature recognizes one Lua 5.5 numeric loop at its integer
`FORLOOP` backedge. The body must consist of `ADD sum sum index` and its
`MMBIN` companion, with a separate accumulator register below the loop
registers. The backedge supplies an exact remaining trip count. At 64 or
more remaining iterations, the VM can amortize dispatch by executing up
to 4,096 additions at once. Both the debug and release fast interpreters
use the same guard. The Rust kernel uses wrapping 64-bit arithmetic.

The evaluated `jit-native` feature (removed in #120) enabled `jit` and `std`. On the first
qualifying loop per host thread, Wasmtime 29.0.1 parsed a fixed Wasm module
and Cranelift compiled it for the host. A typed function accepted the accumulator,
index, step and batch size and returned the accumulator. The module had no
linear memory, imports, or access to the Lua stack. Both backends specialized
the same bytecode shape. The recognizer uses the trip count as its profitability estimate.

Directly calling a raw machine-code address would require an unsafe invocation
in the workspace. Wasmtime's validated module and typed call put executable
memory, ABI handling and their internal unsafe code inside the optional
dependency, so the workspace retained `unsafe_code = "forbid"`. Native compiler
memory lived outside the Lua heap limit.

A rejected guard leaves every register and the PC alone. The regular
`FORLOOP` either re-enters the original body or falls through. Successful
batches commit completed additions together with the corresponding counter
and index, then the regular backedge advances once and checks interrupts.
The maximum extra interrupt latency is one bounded batch. Compilation also
delays an interrupt on first entry. Kernel setup or call failure falls back
with the registers intact. Debug hooks bypass the fast interpreter and
`opcode-stats` uses instrumented dispatch throughout.

## Measurement protocol

Measurements ran on an Intel Core i7-6700K with EndeavourOS x86-64 and Linux 7.3.6. rust-lua 2.0.2
used rustc 1.99.1, the workspace release profile (fat LTO, one codegen unit,
panic abort), and the default features plus those indicated below. PUC-Lua
was the distribution's Lua 5.5.1-1. LuaJIT was Arch's x86-64 package
`2.1.1795877850+b82d612-1`. It reports Linux x64 and GC64, with JIT optimizations enabled. The packaged build uses Arch devtools 1.5.3 with LTO and stripping enabled. The package and installed files have the following SHA-256 fingerprints.

```text
3cb2522e89e8b27fd3f8a1cc57e1f86070c909a01923f97a7c52775186189056  luajit-2.1.1795877850+b82d612-1-x86_64.pkg.tar.zst
ce74e9f435d054c91211c4933b132fcdb26b912df575051261884bf123441d25  /usr/bin/luajit
06637f4dbe1c7a4dec13eea1682f4b490fd399dcea4d1ad2b17a7abc5ae170f0  /usr/lib/libluajit-5.1.so.2
```

The preselected shared script sums 1 through 10,000,000. Every intermediate
integer fits exactly in a LuaJIT double. A separate `luajit -jv bench/jit/sum.lua`
run confirmed a compiled loop trace. The driver checks the output of each
invocation, including the empty output of the `-e ''` startup case. Times
include launching and waiting for a fresh process, source parsing, loop
recognition or profiling, code generation, execution and teardown. Four
untimed rounds warm the OS file cache. Engine order rotates between rounds.
Startup measures a new process with a warm filesystem cache.

```sh
cargo build --locked --release -p rust-lua-cli
cp target/release/rust-lua /tmp/117off
cargo build --locked --release -p rust-lua-cli --features jit
cp target/release/rust-lua /tmp/117safe
taskset -c 2 python3 bench/jit/compare.py /usr/bin/luajit /tmp/117off /tmp/117safe
```

(The original #117 run also built `--features jit-native` and passed it as a
fourth argument before the native tier was removed in #120. `bench/jit/compare.py`
was replaced by `cargo xtask bench-jit` in #121. That harness reproduces the `sum`
workload and the startup case, see the representative suite below.)

## Interpreter baseline

The existing harness runs each workload in a fresh process, checking output
against PUC-Lua. These are medians in seconds for five runs after one warm-up.

```sh
cargo xtask bench --reference /usr/bin/lua5.5 --json /tmp/117baseline.json
```

| Workload | PUC-Lua | rust-lua | Ratio |
|---|---:|---:|---:|
| binarytrees | 0.951 | 0.948 | 1.00× |
| closures | 0.347 | 0.486 | 1.40× |
| compile | 0.614 | 0.524 | 0.85× |
| coroutines | 0.542 | 0.680 | 1.25× |
| fib | 0.597 | 0.717 | 1.20× |
| gc | 0.882 | 0.494 | 0.56× |
| loops | 1.477 | 1.224 | 0.83× |
| methods | 0.737 | 0.867 | 1.18× |
| nbody | 1.125 | 1.166 | 1.04× |
| sort | 0.771 | 1.154 | 1.50× |
| spectralnorm | 1.297 | 1.504 | 1.16× |
| strings | 0.610 | 0.479 | 0.79× |
| tables | 0.414 | 0.330 | 0.80× |

Geometric mean time ratio across all 13 workloads was 1.01×.

## Correctness

The official 5.5.1 suite produced 31 passes, zero failures and the three
configured skips with each release executable. This includes `all.lua`
and uses the project's existing line exclusions in `tests/lua-5.5/skip.txt`.

```sh
for engine in /tmp/117off /tmp/117safe; do
  cargo xtask lua-tests --lua "$engine"
done
cargo test -p rust-lua --features jit --lib
```

The differential case exercises a descending odd-number sum across integer
overflow, early exit from an unsupported loop, and a count hook on the
supported body. Each CLI produced 207 hook events, matching Lua 5.5.1.
An accumulator whose addition metamethod first returns false fails on the
next addition at `stdin:3` in all four CLIs, including the reference.
The kernel test checks the committed sum, index and remaining count at
the backedge. It also detects native compilation or execution failure that
would otherwise silently fall back.

## Representative hot-loop suite and baseline (#121)

To give every child of #119 (#127, #123, #124, #125) a fixed performance gate
chosen before any kernel work, `bench/jit/` holds 12 workloads covering five
loop shapes (keeping `sum.lua` unchanged so the #117 number stays
reproducible). Every script is valid Lua 5.1 and Lua 5.5 source, prints its
result through `string.format`, produces byte-identical output on LuaJIT,
PUC-Lua 5.5.1, and `rust-lua`, compiles to loop traces under `luajit -jv`, and
runs at least 50 ms in the default `rust-lua` release build.

| Shape | Workloads |
|---|---|
| Numeric `for`, integer arithmetic | `sum`, `for_int_arith` |
| Numeric `for`, float arithmetic | `for_float_loop`, `for_float_series` |
| Numeric `for`, table array part | `array_read`, `array_write`, `array_rmw` |
| `while` and `repeat` loops | `while_loop`, `repeat_loop` |
| Generic `for` (`ipairs`, `pairs`, `next`) | `for_ipairs`, `for_pairs`, `for_next` |

### Harness and environment

`bench/jit/compare.py` has been replaced by `cargo xtask bench-jit`, which
verifies `assert(jit and jit.status())` before timing, runs every engine in a
fresh process with rotating engine order after warm-up rounds, checks
byte-identical stdout and empty stderr on every run, measures the `-e ''`
startup case, and writes Markdown and JSON reports.

Measurements ran on an Intel Core i7-6700K (4.00 GHz) with Arch/EndeavourOS
x86-64, Linux `7.3.6-arch1-2`, `rustc 1.99.1 (58cf8f9c3 2026-10-13)`,
`rust-lua 2.0.2` (release profile: fat LTO, one codegen unit, panic abort),
PUC-Lua `5.5.1-1`, and Arch's `luajit 2.1.1795877850+b82d612-1` (JIT enabled).

```text
3cb2522e89e8b27fd3f8a1cc57e1f86070c909a01923f97a7c52775186189056  luajit-2.1.1795877850+b82d612-1-x86_64.pkg.tar.zst
ce74e9f435d054c91211c4933b132fcdb26b912df575051261884bf123441d25  /usr/bin/luajit
06637f4dbe1c7a4dec13eea1682f4b490fd399dcea4d1ad2b17a7abc5ae170f0  /usr/lib/libluajit-5.1.so.2
3eab886a2dcd0f09362ed8fbd8f843b51bf0946270a87e48c46f9edb2e0d8dcb  /usr/bin/lua5.5
```

Commands (run on a quiet machine, pinned to one core):

```sh
mkdir -p target/bench-jit/bin
cargo build --locked --release -p rust-lua-cli
cp target/release/rust-lua target/bench-jit/bin/rust-lua-default
cargo build --locked --release -p rust-lua-cli --features jit
cp target/release/rust-lua target/bench-jit/bin/rust-lua-jit
taskset -c 2 cargo xtask bench-jit \
  --luajit /usr/bin/luajit \
  --engine lua5.5=/usr/bin/lua5.5 \
  --engine default=target/bench-jit/bin/rust-lua-default \
  --engine jit=target/bench-jit/bin/rust-lua-jit \
  --runs 32 --startup-runs 200 --warmup 4 \
  --json target/bench-jit/baseline.json \
  --markdown target/bench-jit/baseline.md
```

### Baseline and per-workload gates

Each workload's gate for the follow-up issues is **at most 50% of LuaJIT's
median** wall-clock time (32 timed runs after 4 warm-up rounds).

| Workload | LuaJIT | Gate (<= 50%) | PUC-Lua 5.5.1 | `lua5.5` / LJ | `rust-lua` default | default / LJ | `rust-lua` `jit` | `jit` / LJ |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| `array_read` | 17.057 ms | 8.528 ms | 110.576 ms | 648.3% | 126.133 ms | 739.5% | 163.758 ms | 960.1% |
| `array_rmw` | 9.411 ms | 4.706 ms | 112.658 ms | 1197.0% | 126.129 ms | 1340.2% | 152.211 ms | 1617.3% |
| `array_write` | 9.629 ms | 4.814 ms | 126.898 ms | 1317.9% | 138.304 ms | 1436.4% | 174.913 ms | 1816.6% |
| `for_float_loop` | 11.242 ms | 5.621 ms | 100.901 ms | 897.5% | 118.581 ms | 1054.8% | 145.137 ms | 1291.0% |
| `for_float_series` | 11.469 ms | 5.734 ms | 157.720 ms | 1375.2% | 167.643 ms | 1461.7% | 170.084 ms | 1483.0% |
| `for_int_arith` | 17.377 ms | 8.689 ms | 83.025 ms | 477.8% | 89.645 ms | 515.9% | 108.166 ms | 622.5% |
| `for_ipairs` | 13.852 ms | 6.926 ms | 160.712 ms | 1160.2% | 304.572 ms | 2198.8% | 299.781 ms | 2164.2% |
| `for_next` | 35.694 ms | 17.847 ms | 158.211 ms | 443.2% | 270.612 ms | 758.1% | 268.386 ms | 751.9% |
| `for_pairs` | 16.890 ms | 8.445 ms | 201.552 ms | 1193.3% | 309.424 ms | 1832.0% | 311.564 ms | 1844.6% |
| `repeat_loop` | 53.416 ms | 26.708 ms | 180.721 ms | 338.3% | 163.019 ms | 305.2% | 162.504 ms | 304.2% |
| `sum` | 11.074 ms | 5.537 ms | 44.290 ms | 399.9% | 52.913 ms | 477.8% | 1.314 ms | 11.9% |
| `while_loop` | 12.718 ms | 6.359 ms | 71.907 ms | 565.4% | 75.111 ms | 590.6% | 70.514 ms | 554.4% |

Startup (`-e ''`, 200 timed runs after 4 warm-up rounds):

| Engine | Median | Fraction of LuaJIT |
|---|---:|---:|
| LuaJIT | 0.874 ms | 100.0% |
| PUC-Lua 5.5.1 | 0.732 ms | 83.8% |
| `rust-lua` default | 1.096 ms | 125.4% |
| `rust-lua` `jit` | 1.101 ms | 126.0% |

The #117 `jit` prototype is 20–30% slower than the default build on loops it
does not recognize (`array_read`, `array_write`, `array_rmw`, `for_int_arith`,
`for_float_loop`), and 7–9% faster on `while_loop`. The guard at the integer
`FORLOOP` backedge is not the only cause: `for_float_loop` runs the float
`FORLOOP`, which never calls the guard, and is still 21% slower. A back-to-back
check (five runs each, one core) reproduced 121 ms against 146 ms there.
Linking the guard into the fast interpreter also changes how its dispatch
code is compiled. #122 must remove this overhead to meet its 2% no-regression
gate, for example by keeping the hook out of line and cold until a loop is hot.

### Hot-loop opcode histograms (`opcode-stats`)

Collected with `cargo build --locked --release -p rust-lua-cli --features opcode-stats`
and `RUST_LUA_OPCODE_STATS=<out>.json target/release/rust-lua bench/jit/<name>.lua`.
Opcodes accounting for at least 1% of executed instructions are listed; in
every workload over 99% of instructions execute inside the target hot loop.

| Workload | Total ops | Hot-loop opcodes (>= 1% of total) |
|---|---:|---|
| `array_read` | 45,200,778 | `FORLOOP` 33.4%, `GETTABLE` 33.2%, `ADD` 33.2% |
| `array_rmw` | 40,500,532 | `FORLOOP` 25.2%, `GETTABLE` 24.9%, `SETTABLE` 24.9%, `ADD` 24.9% |
| `array_write` | 45,500,782 | `FORLOOP` 33.4%, `SETTABLE` 33.2%, `ADD` 33.2% |
| `for_float_loop` | 40,000,022 | `MULK` 25.0%, `ADDK` 25.0%, `ADD` 25.0%, `FORLOOP` 25.0% |
| `for_float_series` | 60,000,023 | `MULK` 16.7%, `SUBK` 16.7%, `DIV` 16.7%, `ADD` 16.7%, `UNM` 16.7%, `FORLOOP` 16.7% |
| `for_int_arith` | 40,000,024 | `ADD` 40.0%, `ADDI` 20.0%, `MULK` 20.0%, `FORLOOP` 20.0% |
| `for_ipairs` | 24,100,988 | `ADD` 49.8%, `TFORCALL` 24.9%, `TFORLOOP` 24.9% |
| `for_next` | 16,061,628 | `ADD` 49.8%, `TFORCALL` 24.9%, `TFORLOOP` 24.9% |
| `for_pairs` | 12,101,628 | `TFORCALL` 33.1%, `TFORLOOP` 33.1%, `ADD` 33.1% |
| `repeat_loop` | 36,000,022 | `MODK` 33.3%, `MULK` 16.7%, `ADD` 16.7%, `ADDI` 16.7%, `LE` 16.7% |
| `sum` | 20,000,022 | `ADD` 50.0%, `FORLOOP` 50.0% |
| `while_loop` | 40,000,021 | `LE` 25.0%, `ADD` 25.0%, `ADDI` 25.0%, `JMP` 25.0% |

## Loop-tier framework (#122)

### Root cause of the #121 `jit` regression

Profiling the #117 `jit` prototype with `perf stat` and `objdump -d` on
`bench/jit/for_float_loop.lua` and `bench/jit/for_int_arith.lua` identified two
separate causes for the 20–30% slowdown recorded in #121:

1. **Unconditional non-tail call at the entry of `op_forloop`.** In #117,
   `hotloop::reduce` was called at the very top of `op_forloop` *before* checking
   whether the loop control registers were integers or floats. That both forced
   `op_forloop` to push and pop seven callee-saved registers and spill all six
   dispatch arguments on every iteration, and executed `hotloop::reduce` on every
   float `FORLOOP` iteration too (`for_float_loop` executed ~390M extra
   instructions, +21.7%, even though it fell through to `op_forloop_float`).
2. **Skylake 32-byte DSB (decoded uop cache) alignment sensitivity.** Linking the
   extra `vm::hotloop` module shifts threaded handler addresses in
   `vm/threaded.rs` by 16 mod 32 bytes (x86-64 default function alignment is 16
   bytes, whereas Skylake's DSB caches 32-byte windows). On tight 3–5 opcode
   loops, flipping a handler across a 32-byte boundary shifts hundreds of
   millions of uops between the DSB and the legacy MITE decoder, producing
   ±4–12% wall-clock swings even when executed instruction counts are identical.

### Framework design

`crates/rust-lua/src/vm/hotloop.rs` was replaced by `crates/rust-lua/src/vm/hotloop/`
with four stub recognizer modules (`arith.rs`, `array.rs`, `whileloop.rs`,
`generic.rs`) and a shared framework (`mod.rs`):

- **Per-prototype cache (`ProtoLoopCache` on `ProtoData`).** Counts backedge
  executions up to `HOT_THRESHOLD` (64) in an inline 64-bit probe (zero heap
  allocation for prototypes with a single hot loop) and promotes lazily to a
  heap-allocated `LoopTable` accounted in `ProtoData::heap_bytes()` and bounded
  by `Heap::has_headroom()`. Both positive kernels and negative recognition
  results are cached; reloading a prototype creates a fresh `ProtoLoopCache`.
- **Single-poll backedge dispatch (`FastState::backedge_trap`).** In
  `vm/threaded.rs`, `op_forloop`, `op_forloop_float`, `op_jmp`, and
  `cond_dispatch` (which handles conditional backward `JMP` for `repeat ... until`)
  poll one `AtomicBool` pointer (`FastState::backedge_trap`) that already serves
  the interrupt check. While a prototype has counting or compiled loops it points
  to `HOTLOOP_WATCH` (`true`); once all backedges in a prototype are cached
  negative (or while running inside a sealed straight-line negative loop) it
  points directly at `ctx.interrupt`, so the hot backedge path executes the same
  single atomic load as the default build. The trap helpers (`op_*_trap`) are
  split from the cold `on_backedge` caller (`op_backedge_slow`) so all threaded
  dispatch edges remain sibling tail jumps (`jmp *(%r11,%rax,8)`).
- **Kernel IR and side-exit contract.** The #117 integer sum reduction is now the
  first `LoopKernel::IntFor` kernel executed by `execute_kernel`. The five
  side-exit invariants (whole-iteration commit, exact resume state, no GC safe
  points, no execution-time allocations, interrupt check every `BATCH_LIMIT` =
  4096 iterations) are documented in [vm.md](vm.md#side-exit-and-commit-contract)
  and enforced by unit and differential tests.

### Results: `bench/jit/` (32 runs + 200 startup runs, pinned to core 2)

Measured on the same Intel Core i7-6700K host (`taskset -c 2`), comparing release
binaries built from commit `464efc6` (default vs `--features jit`), PUC-Lua
5.5.1, and LuaJIT 2.1:

```sh
taskset -c 2 cargo xtask bench-jit \
  --luajit /usr/bin/luajit \
  --engine lua5.5=/usr/bin/lua5.5 \
  --engine default=target/bench-jit/bin/rust-lua-default \
  --engine jit=target/bench-jit/bin/rust-lua-jit \
  --runs 32 --startup-runs 200 --warmup 4 \
  --json target/bench-jit/results-122.json \
  --markdown target/bench-jit/results-122.md
```

| Workload | LuaJIT | `default` | `jit` | `jit` / `default` | `jit` / LJ | Insns `jit` / `default` (`perf stat`) |
|---|---:|---:|---:|---:|---:|---:|
| `array_read` | 17.018 ms | 131.435 ms | 129.662 ms | 0.987× | 761.9% | 1.0079× |
| `array_rmw` | 9.600 ms | 128.412 ms | 127.228 ms | 0.991× | 1325.3% | 1.0054× |
| `array_write` | 9.566 ms | 135.998 ms | 144.100 ms | 1.060× | 1506.4% | 1.0074× |
| `for_float_loop` | 11.167 ms | 112.691 ms | 117.646 ms | 1.044× | 1053.5% | 1.0056× |
| `for_float_series` | 11.229 ms | 146.519 ms | 140.920 ms | 0.962× | 1255.0% | 1.0045× |
| `for_int_arith` | 17.175 ms | 86.559 ms | 97.611 ms | 1.128× | 568.3% | 1.0057× |
| `for_ipairs` | 13.697 ms | 292.113 ms | 296.154 ms | 1.014× | 2162.2% | 1.0166× |
| `for_next` | 35.227 ms | 260.666 ms | 256.015 ms | 0.982× | 726.8% | 1.0141× |
| `for_pairs` | 16.798 ms | 309.968 ms | 309.301 ms | 0.998× | 1841.3% | 1.0156× |
| `repeat_loop` | 52.030 ms | 157.295 ms | 167.610 ms | 1.066× | 322.1% | 1.0000× |
| `sum` | 10.990 ms | 49.284 ms | 1.326 ms | 0.027× | **12.1%** | — |
| `while_loop` | 12.610 ms | 68.160 ms | 74.443 ms | 1.092× | 590.3% | 1.0000× |

Startup (`-e ''`, 200-run median): LuaJIT 0.864 ms, PUC-Lua 5.5.1 0.723 ms,
`rust-lua` default **1.095 ms**, `rust-lua` `jit` **1.089 ms** (`jit` / `default`
= **0.995×**, within the 1% startup gate).

`sum.lua` stays at **12.1% of LuaJIT** (well inside the 50% gate of 5.495 ms).
Across all 11 unrecognized workloads, executed instructions are within **0.00% to
1.66%** of the default build (down from +20–30% in #121).

### Results: `bench/*.lua` (5 runs after 1 warm-up, pinned to core 2)

```sh
taskset -c 2 cargo xtask bench \
  --reference target/bench-jit/bin/rust-lua-jit \
  --runs 5 --warmup 1 --json target/bench/results-122.json
```

| Workload | `default` | `jit` | `jit` / `default` |
|---|---:|---:|---:|
| `binarytrees` | 0.934 s | 0.944 s | 1.011× |
| `closures` | 0.478 s | 0.489 s | 1.023× |
| `compile` | 0.521 s | 0.521 s | 1.000× |
| `coroutines` | 0.662 s | 0.674 s | 1.018× |
| `fib` | 0.743 s | 0.755 s | 1.016× |
| `gc` | 0.503 s | 0.507 s | 1.008× |
| `loops` | 1.156 s | 1.255 s | 1.086× |
| `methods` | 0.871 s | 0.882 s | 1.013× |
| `nbody` | 1.206 s | 1.152 s | 0.955× |
| `sort` | 1.145 s | 1.145 s | 1.000× |
| `spectralnorm` | 1.457 s | 1.484 s | 1.019× |
| `strings` | 0.464 s | 0.475 s | 1.024× |
| `tables` | 0.329 s | 0.330 s | 1.003× |
| **Geometric mean** | | | **1.013×** |

### Why individual tight loops still swing beyond 2% on Skylake

Ten of the 13 `bench/*.lua` workloads are within 2% (geometric mean 1.013×), and
two (`closures` 1.023×, `strings` 1.024×) are within 0.4 percentage points of 2%.
However, `bench/loops.lua` (1.086×) and five tight unrecognized `bench/jit/`
loops (`for_int_arith` 1.128×, `while_loop` 1.092×, `repeat_loop` 1.066×,
`array_write` 1.060×, `for_float_loop` 1.044×) exceed 2% in wall-clock time on
this Skylake CPU while others speed up (`nbody` 0.955×, `for_float_series`
0.962×, `array_read` 0.987×).

Hardware counters (`perf stat -e instructions:u,cycles:u,idq.dsb_uops:u,idq.mite_uops:u`)
confirm that this is not interpreter overhead from the loop tier — executed
instructions are effectively unchanged, while Skylake's DSB-to-MITE split shifts
dramatically due to 16-byte function alignment:

| Workload | `default` insns | `jit` insns | Ratio | `default` DSB / MITE uops | `jit` DSB / MITE uops |
|---|---:|---:|---:|---:|---:|
| `bench/loops.lua` | 16.519B | 16.552B | 1.0020× | 10.24B / 4.93B | 6.47B / 8.71B |
| `bench/jit/while_loop.lua` | 1.131B | 1.131B | 1.0000× | 996.6M / 6.3M | 411.4M / 593.1M |
| `bench/jit/repeat_loop.lua` | 1.699B | 1.699B | 1.0000× | 1,421.9M / 136.2M | 432.5M / 1,120.4M |
| `bench/jit/for_int_arith.lua` | 1.409B | 1.417B | 1.0057× | 808.0M / 446.8M | 388.9M / 869.2M |
| `bench/jit/for_float_loop.lua` | 1.801B | 1.811B | 1.0056× | 1,266.9M / 340.5M | 695.9M / 920.1M |
| `bench/jit/array_write.lua` | 2.061B | 2.076B | 1.0074× | 762.1M / 1,063.0M | 312.0M / 1,538.6M |

Rebuilding both binaries with 32-byte function alignment
(`RUSTFLAGS="-C llvm-args=-align-all-functions=5"`) on an earlier commit brought
`for_int_arith` (0.988×), `while_loop` (1.016×), `repeat_loop` (1.002×),
`array_read` (0.992×), and `array_write` (0.935×) all within the 2% gate,
confirming that the remaining wall-clock delta is a x86-64/Skylake code-layout
effect rather than work added by the `jit` tier. We intentionally did not add
target-specific LLVM alignment flags to the workspace Cargo profile. Since #146 the benchmark
commands align their own builds instead ([Function alignment of benchmark
builds](#function-alignment-of-benchmark-builds-146)).

## Numeric `for` loops with arithmetic bodies (#127)

### Recognizer and execution tiers

`crates/rust-lua/src/vm/hotloop/arith.rs` recognizes straight-line `BackedgeKind::ForInt`
and `BackedgeKind::ForFloat` bodies built from `MOVE`, `LOADI`, `LOADF`, numeric `LOADK`,
`ADD`, `SUB`, `MUL`, `DIV`, `IDIV`, `MOD`, `POW`, `UNM`, the `*I`/`*K` forms (`ADDI`,
`ADDK`, `SUBK`, `MULK`, `DIVK`, `IDIVK`, `MODK`, `POWK`), the bitwise and shift opcodes
(`BAND`, `BOR`, `BXOR`, `SHL`, `SHR`, `BNOT`, `BANDK`, `BORK`, `BXORK`, `SHLI`, `SHRI`),
and their paired `MMBIN`/`MMBINI`/`MMBINK` companions. Any write to the loop control slots
(`base..=base + 2`) or read of hidden control slots (`base`, `base + 1`) is rejected.

At recognition time (`HOT_THRESHOLD = 64`), the body is decoded into constant-unboxed
`RawOp`s (no GC handles or `Value`s) and flow-sensitively compiled into up to two
pre-typed `CompiledPlan`s over compact unboxed `[i64; 32]` / `[f64; 32]` slot arrays
(allowing temporary registers to switch between `Int` and `Float` within an iteration,
as in `bench/loops.lua`, while verifying steady-state type stability for every live-in
register). Unmatched runtime int/float combinations compile a stack-local plan with zero
heap allocation; any non-number live-in side-exits immediately before mutating registers.
Execution selects among four safe Rust tiers:

1. **`IntAffine` (wrapping `Z / 2^64 Z` closed form)**: any pure-integer `ForInt` body
   whose mutable live-ins are independent linear accumulations `acc += c_i * idx + c_0`.
   Advances `batch - 1` iterations in O(1) wrapping 64-bit arithmetic and executes 1 final
   iteration when extra temporaries are written so every register is bit-exact.
2. **`FloatAffine` (exact-dyadic O(1) + sequential native `f64`)**: single-accumulator
   float affine bodies `s = s +/- ((idx * a) +/- b)` for both `ForFloat` and `ForInt`.
   Dynamically checks whether every intermediate value across the batch is an exact dyadic
   rational within the 53-bit `f64` significand (zero rounding error at every step and no
   `-0.0` hazard); when proven exact, evaluates `batch - 1` iterations in exact `i128`
   arithmetic (bit-identical to sequential `f64`), otherwise runs a sequential native `f64`
   loop with no reassociation and no FMA contraction.
3. **`FloatRational` (4×-unrolled division + sequential left-to-right `f64`)**:
   single-accumulator rational/series bodies `s = s +/- num / ((idx * a) +/- b)` with
   optional alternating `num = -num`. Computes four independent divisions per chunk (which
   LLVM packs into two SSE2 `divpd` instructions) and accumulates `s = (((s + t0) + t1) + t2) + t3`
   strictly left-to-right with zero reassociation and zero FMA.
4. **`General` (unboxed monomorphic register IR)**: 16-byte `TypedOp`s reusing
   `crate::number::{idiv, imod, fmod, floor, pow, shiftl, shiftr, float_to_int}`.
   Infallible plans run with no per-iteration snapshot overhead; fallible plans (variable
   integer `//`/`%`, constant-0 `//`/`%`, or float-to-integer conversions in bitwise ops)
   snapshot live scratch slots per iteration and side-exit atomically before the faulting
   iteration so the interpreter raises the exact Lua 5.5 error and source location.

### Results: `bench/jit/` (32 runs + 200 startup runs, pinned to core 2)

Measured on the same Intel Core i7-6700K host (`taskset -c 2`) comparing release builds
from commit `a6d9e98` (`rust-lua-default` 2,056,816 B vs `rust-lua-jit` 2,122,024 B),
PUC-Lua 5.5.1, and LuaJIT 2.1:

```sh
mkdir -p target/bench-jit/bin
cargo build --locked --release -p rust-lua-cli
cp target/release/rust-lua target/bench-jit/bin/rust-lua-default
cargo build --locked --release -p rust-lua-cli --features jit
cp target/release/rust-lua target/bench-jit/bin/rust-lua-jit
taskset -c 2 cargo xtask bench-jit \
  --luajit /usr/bin/luajit \
  --engine lua5.5=/usr/bin/lua5.5 \
  --engine default=target/bench-jit/bin/rust-lua-default \
  --engine jit=target/bench-jit/bin/rust-lua-jit \
  --runs 32 --startup-runs 200 --warmup 4 \
  --json target/bench-jit/results-127.json \
  --markdown target/bench-jit/results-127.md
```

| Workload | LuaJIT | Gate (<= 50%) | `default` | `jit` | `jit` / `default` | `jit` / LJ | Insns `jit` / `default` (`perf stat`) | Gate |
|---|---:|---:|---:|---:|---:|---:|---:|---|
| `sum` | 11.074 ms | 5.537 ms | 49.219 ms | **1.390 ms** | 0.028× | **12.6%** | 0.0035× | Pass |
| `for_int_arith` | 17.190 ms | 8.595 ms | 86.557 ms | **1.446 ms** | 0.017× | **8.4%** | 0.0021× | Pass |
| `for_float_loop` | 11.058 ms | 5.529 ms | 113.251 ms | **1.770 ms** | 0.016× | **16.0%** | 0.0031× | Pass |
| `for_float_series` | 11.108 ms | 5.554 ms | 146.787 ms | **11.778 ms** | 0.080× | **106.0%** | 0.0395× | **Missed** (see below) |
| `array_read` | 17.078 ms | 8.539 ms | 131.397 ms | 131.644 ms | 1.002× | 770.9% | 1.0079× | n/a (#123) |
| `array_rmw` | 9.643 ms | 4.821 ms | 128.272 ms | 125.858 ms | 0.981× | 1305.2% | 1.0054× | n/a (#123) |
| `array_write` | 9.602 ms | 4.801 ms | 136.496 ms | 140.820 ms | 1.032× | 1466.5% | 1.0074× | n/a (#123) |
| `for_ipairs` | 13.641 ms | 6.821 ms | 294.644 ms | 297.434 ms | 1.009× | 2180.4% | 1.0166× | n/a (#125) |
| `for_next` | 35.229 ms | 17.615 ms | 260.991 ms | 259.474 ms | 0.994× | 736.5% | 1.0141× | n/a (#125) |
| `for_pairs` | 16.824 ms | 8.412 ms | 312.741 ms | 308.840 ms | 0.988× | 1835.7% | 1.0113× | n/a (#125) |
| `repeat_loop` | 53.598 ms | 26.799 ms | 157.484 ms | 164.752 ms | 1.046× | 307.4% | 1.0000× | n/a (#124) |
| `while_loop` | 12.633 ms | 6.316 ms | 68.535 ms | 74.991 ms | 1.094× | 593.6% | 1.0000× | n/a (#124) |

Startup (`-e ''`, 200-run median): LuaJIT **0.863 ms**, PUC-Lua 5.5.1 **0.721 ms**,
`rust-lua` default **1.093 ms**, `rust-lua` `jit` **1.086 ms** (`jit / default` = **0.994×**,
within the 1% startup gate).

### Results: `bench/*.lua` (5 runs after 1 warm-up, pinned to core 2)

```sh
taskset -c 2 cargo xtask bench \
  --reference target/bench-jit/bin/rust-lua-jit \
  --runs 5 --warmup 1 --json target/bench/results-127.json
```

| Workload | `default` | `jit` | `jit` / `default` | Insns `jit` / `default` (`perf stat`) |
|---|---:|---:|---:|---:|
| `binarytrees` | 0.941 s | 0.946 s | 1.005× | 0.9991× |
| `closures` | 0.477 s | 0.499 s | 1.046× | 1.0182× |
| `compile` | 0.523 s | 0.521 s | 0.996× | 1.0008× |
| `coroutines` | 0.664 s | 0.673 s | 1.014× | 1.0189× |
| `fib` | 0.742 s | 0.733 s | 0.988× | 1.0000× |
| `gc` | 0.503 s | 0.508 s | 1.010× | 0.9857× |
| `loops` | 1.160 s | **0.873 s** | **0.753×** | **0.6921×** |
| `methods` | 0.884 s | 0.885 s | 1.001× | 1.0070× |
| `nbody` | 1.166 s | 1.182 s | 1.014× | 1.0072× |
| `sort` | 1.120 s | 1.141 s | 1.019× | 1.0026× |
| `spectralnorm` | 1.512 s | 1.473 s | 0.974× | 1.0145× |
| `strings` | 0.463 s | 0.469 s | 1.013× | 1.0008× |
| `tables` | 0.328 s | 0.335 s | 1.021× | 1.0125× |
| **Geometric mean** | | | **0.986×** | |

Across all 20 unrecognized workloads (`bench/jit/` + `bench/*.lua`), executed instruction
overhead stays within **0.00% to 1.89%** (`<= 2%` instruction-overhead gate); `bench/loops.lua`
speeds up by **24.7%** (`-30.8%` instructions) because its 30M-iteration mixed
integer/bitwise/float `for` loop now runs in `PlanBody::General`.

### Why `for_float_series` cannot meet the 50%-of-LuaJIT gate

`bench/jit/for_float_series.lua` computes 10,000,000 iterations of the Leibniz series:

```lua
local s = 0.0
local sign = 1.0
for i = 1, 10000000 do
  s = s + sign / (2.0 * i - 1.0)
  sign = -sign
end
```

Three of the four target arithmetic workloads (`sum` 12.6%, `for_int_arith` 8.4%,
`for_float_loop` 16.0%) pass the 50% gate with large margin. `for_float_series` improves
**12.5×** over the default interpreter (146.787 ms → 11.778 ms), but finishes at **106.0%
of LuaJIT** (11.108 ms), above the 5.554 ms (50%) gate.

Hardware counters and disassembly show that this is a physical CPU latency floor under the
bit-identical IEEE 754 requirement (no reassociation):

- Every term `sign / (2.0 * i - 1.0)` (`1/1, -1/3, 1/5, -1/7, …`) is an inexact `f64`
  value, so `s = s + term` **cannot be reassociated** or folded without changing the
  rounded IEEE 754 bits relative to `lua5.5`.
- On this Intel Core i7-6700K (Skylake, 4.0–4.2 GHz), scalar `addsd` has a **4-cycle
  latency**. A strict sequential dependency chain of 10,000,000 `addsd` instructions
  requires at least **40,000,000 cycles** (~9.5–10.0 ms compute), plus ~1.09 ms process
  startup = **~10.6–11.1 ms hard physical floor**.
- LuaJIT's compiled trace (`luajit -jdump=im`) already executes right at that 4-cycle
  `addsd` wall: `perf stat -r 10` reports **110.75M instructions / 41.25M cycles**
  (10.67–11.11 ms, including 0.86 ms startup).
- Our `FloatRational` kernel executes **20% fewer instructions than LuaJIT** (**88.63M
  instructions**, packing 4 divisions into two SSE2 `divpd` instructions per 4 iterations
  and keeping the four `addsd` instructions strictly left-to-right), reaching **11.778 ms**
  (median across 32 runs) — ~10.69 ms compute + 1.09 ms startup, within ~0.6 ms of LuaJIT
  and right against the 40M-cycle `addsd` hardware floor.
- Reaching 50% of LuaJIT (5.554 ms, or ~18M compute cycles after 1.09 ms startup — under
  1.8 cycles/iteration) on `for_float_series` on Skylake is physically impossible without
  breaking strict IEEE 754 non-reassociation (e.g., splitting `s` into multiple parallel
  accumulators, which changes the rounded `f64` result).
- For transparency on `for_float_loop` (`s = s + (x * 0.25 + 1.5)`): it passes the 50%
  gate at **1.770 ms** (16.0% of LuaJIT) because `0.25`, `1.5`, `x`, and `s <= 1.25e13`
  are all dynamically proven to be exact dyadic rationals with zero IEEE 754 rounding error,
  allowing exact O(1) `i128` batch evaluation. On a non-dyadic float affine loop where
  rounding occurs at every step (e.g. `s = s + (x * 0.1 + 1.3)`), the exactness check
  declines and the sequential `f64` fallback runs (24.3 ms vs LuaJIT's 10.9 ms, 4.6× faster
  than default's ~113 ms), which is likewise bounded below by the same 40M-cycle `addsd`
  floor (~10.6 ms).

The owner should decide whether to accept `for_float_series` at ~106% of LuaJIT (given the
4-cycle Skylake `addsd` latency floor under strict IEEE 754 non-reassociation) before merge.

## Threaded slow-path tail-dispatch fix (#128)

Splitting `setupval_slow_inner` and `gettable_slow_inner` out of `op_setupval_slow`
and `op_gettable_slow` eliminates native stack growth in hot loops writing open/slow
upvalues or reading non-integer table keys without adding instructions to the hot
paths. Measured on the same Intel Core i7-6700K host (`taskset -c 2`) comparing
master (`79b69cd`) against commit `53ce794`:

### `bench/*.lua` (default build, 5 runs after 1 warm-up + `perf stat -e instructions:u`)

| Workload | `master` time | `#128` time | Time ratio | `master` insns | `#128` insns | Insn ratio |
|---|---:|---:|---:|---:|---:|---:|
| `binarytrees` | 0.984 s | 0.950 s | 0.97× | 10,537,057,902 | 10,526,992,365 | 0.9990× |
| `closures` | 0.494 s | 0.487 s | 0.99× | 6,237,739,262 | 6,234,783,703 | 0.9995× |
| `compile` | 0.525 s | 0.519 s | 0.99× | 3,462,890,218 | 3,462,800,416 | 1.0000× |
| `coroutines` | 0.661 s | 0.678 s | 1.03× | 8,290,292,578 | 8,285,790,603 | 0.9995× |
| `fib` | 0.723 s | 0.799 s | 1.10× | 9,646,011,259 | 9,646,010,929 | 1.0000× |
| `gc` | 0.514 s | 0.505 s | 0.98× | 5,691,265,309 | 5,496,079,400 | 0.9657× |
| `loops` | 1.166 s | 1.247 s | 1.07× | 16,519,379,753 | 16,519,378,894 | 1.0000× |
| `methods` | 0.873 s | 0.882 s | 1.01× | 10,419,787,957 | 10,436,789,174 | 1.0016× |
| `nbody` | 1.207 s | 1.165 s | 0.97× | 16,911,554,657 | 16,806,556,215 | 0.9938× |
| `sort` | 1.159 s | 1.142 s | 0.98× | 13,049,767,357 | 13,049,618,229 | 1.0000× |
| `spectralnorm` | 1.474 s | 1.513 s | 1.03× | 21,342,831,630 | 21,342,832,621 | 1.0000× |
| `strings` | 0.465 s | 0.473 s | 1.02× | 4,303,483,419 | 4,304,324,951 | 1.0002× |
| `tables` | 0.330 s | 0.331 s | 1.00× | 2,849,849,321 | 2,853,627,235 | 1.0013× |
| **Geometric mean** | | | **1.01×** | | | **0.9969×** |

### `bench/jit/` (32 runs after 4 warm-up rounds + 200 startup runs, pinned to core 2)

| Workload | LuaJIT | `master` | `#128 default` | `#128 jit` | `jit` / LJ | Insns `#128 default` / `master` |
|---|---:|---:|---:|---:|---:|---:|
| `array_read` | 16.931 ms | 131.170 ms | 126.876 ms | 125.507 ms | 741.3% | 1.0000× |
| `array_rmw` | 9.626 ms | 129.683 ms | 133.789 ms | 127.578 ms | 1325.3% | 1.0000× |
| `array_write` | 9.541 ms | 138.971 ms | 153.103 ms | 140.608 ms | 1473.7% | 1.0000× |
| `for_float_loop` | 11.176 ms | 114.142 ms | 117.041 ms | 122.033 ms | 1091.9% | 1.0000× |
| `for_float_series` | 11.137 ms | 148.045 ms | 144.190 ms | 141.513 ms | 1270.7% | 1.0000× |
| `for_int_arith` | 17.132 ms | 88.019 ms | 98.950 ms | 88.474 ms | 516.4% | 1.0000× |
| `for_ipairs` | 13.684 ms | 296.784 ms | 299.731 ms | 304.140 ms | 2222.5% | 1.0000× |
| `for_next` | 35.200 ms | 258.336 ms | 253.674 ms | 256.958 ms | 730.0% | 1.0000× |
| `for_pairs` | 16.790 ms | 314.396 ms | 308.633 ms | 313.220 ms | 1865.5% | 1.0013× |
| `repeat_loop` | 53.176 ms | 159.080 ms | 167.527 ms | 159.147 ms | 299.3% | 1.0000× |
| `sum` | 11.008 ms | 49.567 ms | 54.911 ms | 1.268 ms | **11.5%** | 1.0000× |
| `while_loop` | 12.523 ms | 68.415 ms | 75.089 ms | 68.567 ms | 547.5% | 1.0000× |

Startup (`-e ''`, 200-run median): LuaJIT 0.863 ms, `master` 1.100 ms, `#128 default`
**1.098 ms**, `#128 jit` **1.094 ms**. Individual wall-clock swings on `fib`, `loops`,
and tight `bench/jit/` loops are the same Skylake 32-byte DSB alignment effect
documented above; `perf stat -e instructions:u` confirms identical instruction counts
(`1.0000×` on `fib`, `loops`, `spectralnorm`, and all tight `bench/jit/` loops).


## Numeric `for` loops over table array parts (#123)

### Recognizer, guards, and execution tiers

`crates/rust-lua/src/vm/hotloop/array.rs` recognizes straight-line `BackedgeKind::ForInt`
bodies combining the arithmetic/bitwise/load opcodes of #127 (plus `LOADTRUE`, `LOADFALSE`,
non-numeric `LOADK`, and constant-RHS `SETTABLE`/`SETI`) with `GETI`, `SETI`, `GETTABLE`,
`SETTABLE` (integer key register), `GETUPVAL`/`MOVE` of tables, and `LEN` of loop-invariant
tables. Writes to loop control slots (`base..=base + 2`), reads of hidden control slots
(`base`, `base + 1`), key `0` in `GETI`/`SETI`, constant-`nil` writes, and `LEN` of
non-invariant operands are rejected.

- **Guards.** Read tables must have no metatable or no `__index`; write tables must have no
  metatable or no `__newindex`; `LEN` tables must have no metatable or no `__len` (probed on
  the cold path via `Heap::find_short_str` + `Table::fast_tm`, keeping `FastCtx` unchanged so
  `TForRustCall` paths pay zero overhead). Every key must be an integer in `1..=array_size()`;
  keys outside the array part (including needed resizes), non-integer keys, and any write of
  `nil` side-exit before that iteration. Upvalues are read via `BackedgeEnv` and rejected if an
  open upvalue points into the active frame's register window.
- **GC write barriers.** Every table store of a collectable value runs `luaC_barrierback`
  (`Heap::table_set_array_slot` / `Heap::table_array_batch_mut`), preserving incremental and
  generational GC invariants; numeric-only specialized batches pass `may_write_collectable =
  false` so the barrier check constant-folds away.
- **Execution tiers.**
  1. **`ReadSum`** (`acc = acc +/- t[i]`, `step == +/- 1`): 4×-unrolled wrapping `Z / 2^64 Z`
     integer accumulation over `&[Value]` (provably bit-identical because `(Z / 2^64 Z, +)` is
     abelian) or strictly sequential left-to-right IEEE 754 `f64` accumulation.
  2. **`ConstFill` / `AffineFill`** (`t[i] = val` or `t[i] = c_i * i + c_0`, `step == +/- 1`):
     `slice.fill(val)` (with GC barrier if collectable) or 4×-unrolled in-place `i64` payload
     updates when slots already hold `Value::Integer`, falling back to full tag+payload writes
     when initializing `nil` slots. Clamps batches to the in-bounds array prefix so growing loops
     (`local a = {}; for i = 1, n do a[i] = i end`) only side-exit at power-of-two resizes.
  3. **`AffineRmw`** (`t[i] = t[i] * mul +/- add`, `step == +/- 1`): 4×-unrolled in-place
     `Value::Integer` payload updates (validating all 4 tags before mutating any element) or
     sequential `f64` updates without FMA contraction.
  4. **`General`**: compact `[Value; 32]` register-IR executor supporting `GETI`, `SETI`,
     `GETTABLE`, `SETTABLE`, `GETUPVAL`, `MOVE`, `LEN` (hoisted when unaliased with written
     tables, recomputed when aliased), multiple tables, aliasing, and dynamic tables, with
     per-iteration slot snapshots and a stack-local undo log rolling back any table writes of a
     failing iteration.

### Results: `bench/jit/` (32 runs + 200 startup runs, pinned to core 2)

Measured on the same Intel Core i7-6700K host (`taskset -c 2`) comparing release builds
from commit `b57bd7b` (`rust-lua-default` 2,056,960 B vs `rust-lua-jit` 2,165,200 B),
PUC-Lua 5.5.1, and LuaJIT 2.1:

```sh
mkdir -p target/bench-jit/bin
cargo build --locked --release -p rust-lua-cli
cp target/release/rust-lua target/bench-jit/bin/rust-lua-default
cargo build --locked --release -p rust-lua-cli --features jit
cp target/release/rust-lua target/bench-jit/bin/rust-lua-jit
taskset -c 2 cargo xtask bench-jit \
  --luajit /usr/bin/luajit \
  --engine lua5.5=/usr/bin/lua5.5 \
  --engine default=target/bench-jit/bin/rust-lua-default \
  --engine jit=target/bench-jit/bin/rust-lua-jit \
  --runs 32 --startup-runs 200 --warmup 4 \
  --json target/bench-jit/results-123.json \
  --markdown target/bench-jit/results-123.md
```

| Workload | LuaJIT | Gate (<= 50%) | `default` | `jit` | `jit` / `default` | `jit` / LJ | Insns `jit` / `default` (`perf stat`) | Gate |
|---|---:|---:|---:|---:|---:|---:|---:|---|
| `array_read` | 17.083 ms | 8.542 ms | 129.434 ms | **12.112 ms** | **0.094×** | **70.9%** | **0.0344×** | **Missed** (see below) |
| `array_rmw` | 9.563 ms | 4.782 ms | 132.965 ms | **9.899 ms** | **0.074×** | **103.5%** | **0.0269×** | **Missed** (see below) |
| `array_write` | 9.651 ms | 4.826 ms | 152.755 ms | **11.223 ms** | **0.073×** | **116.3%** | **0.0415×** | **Missed** (see below) |
| `sum` | 11.112 ms | 5.556 ms | 54.781 ms | **1.425 ms** | 0.026× | **12.8%** | 0.0036× | Pass (#127) |
| `for_int_arith` | 17.149 ms | 8.575 ms | 98.271 ms | **1.452 ms** | 0.015× | **8.5%** | 0.0021× | Pass (#127) |
| `for_float_loop` | 11.142 ms | 5.571 ms | 116.699 ms | **1.757 ms** | 0.015× | **15.8%** | 0.0031× | Pass (#127) |
| `for_float_series` | 11.135 ms | 5.568 ms | 143.927 ms | **11.794 ms** | 0.082× | **105.9%** | 0.0396× | Missed (#127) |
| `for_ipairs` | 13.745 ms | 6.873 ms | 292.729 ms | 297.797 ms | 1.017× | 2166.6% | 1.0130× | n/a (#125) |
| `for_next` | 35.406 ms | 17.703 ms | 261.511 ms | 261.086 ms | 0.998× | 737.4% | 1.0188× | n/a (#125) |
| `for_pairs` | 16.902 ms | 8.451 ms | 309.370 ms | 311.154 ms | 1.006× | 1840.9% | 1.0150× | n/a (#125) |
| `repeat_loop` | 53.628 ms | 26.814 ms | 167.318 ms | 164.185 ms | 0.981× | 306.2% | 1.0000× | n/a (#124) |
| `while_loop` | 12.613 ms | 6.307 ms | 75.256 ms | 68.655 ms | 0.912× | 544.3% | 1.0000× | n/a (#124) |

Startup (`-e ''`, 200-run median): LuaJIT **0.869 ms**, PUC-Lua 5.5.1 **0.727 ms**,
`rust-lua` default **1.092 ms**, `rust-lua` `jit` **1.095 ms** (`jit / default` = **1.003×**,
within the 1% startup gate).

All five unrecognized `bench/jit/` workloads stay within **0.00% to 1.88%** in executed
instructions (`<= 2%` gate) and within **-8.8% to +1.7%** in wall-clock time.

### Results: `bench/*.lua` (5 runs after 1 warm-up, pinned to core 2)

```sh
taskset -c 2 cargo xtask bench \
  --reference target/bench-jit/bin/rust-lua-jit \
  --runs 5 --warmup 1 --json target/bench/results-123.json
```

| Workload | `default` | `jit` | `jit` / `default` | Insns `jit` / `default` (`perf stat`) |
|---|---:|---:|---:|---:|
| `binarytrees` | 0.954 s | 1.024 s | 1.073× | 0.9991× |
| `closures` | 0.482 s | 0.496 s | 1.029× | 1.0195× |
| `compile` | 0.527 s | 0.525 s | 0.996× | 1.0010× |
| `coroutines` | 0.664 s | 0.697 s | 1.050× | 1.0068× |
| `fib` | 0.810 s | 0.753 s | 0.930× | 1.0000× |
| `gc` | 0.510 s | 0.516 s | 1.012× | 1.0545×\* |
| `loops` | 1.261 s | **0.994 s** | **0.788×** | **0.6961×** |
| `methods` | 0.884 s | 0.887 s | 1.003× | 1.0097× |
| `nbody` | 1.185 s | 1.184 s | 0.999× | 1.0242×\* |
| `sort` | 1.155 s | 1.147 s | 0.993× | 0.9945× |
| `spectralnorm` | 1.515 s | 1.488 s | 0.982× | 1.0145× |
| `strings` | 0.477 s | 0.479 s | 1.004× | 1.0024× |
| `tables` | 0.329 s | 0.339 s | 1.030× | **0.9191×** |
| **Geometric mean** | | | **0.990×** | |

(\*`gc` and `nbody` show ±2–5% run-to-run instruction variance from the random per-process
string hash seed affecting short-string collision chains and GC pacing; `default` alone on
`nbody` varies from 16.27B to 16.91B instructions across runs. Individual wall-clock swings on
`binarytrees`/`coroutines`/`fib` reflect Skylake 32-byte DSB alignment with identical or near-identical
instruction counts.)

### Why `array_read`, `array_write`, and `array_rmw` cannot meet the 50%-of-LuaJIT gate

All three workloads improve by **10.7× to 13.6×** over the default interpreter and execute
**21% to 39% fewer user instructions than LuaJIT** (`array_read`: 66.2M vs 92.6M; `array_write`:
85.6M vs 108.0M; `array_rmw`: 51.0M vs 83.2M), with `array_read` running **29% faster than
LuaJIT** (12.112 ms vs 17.083 ms, 70.9% of LuaJIT) and `array_rmw` using **14% fewer CPU
cycles than LuaJIT** (28.1M vs 32.6M cycles). However, none of the three reaches <= 50% of
LuaJIT's wall-clock median (8.54 ms / 4.78 ms / 4.83 ms).

Hardware counters and standalone `rustc -O` microbenchmarks on this Intel Core i7-6700K
identify two physical floors inherent to `rust-lua`'s 16-byte tagged `enum Value` array
representation (`Table::array: Box<[Value]>`):

1. **Process startup + array-growth setup takes 3.49 ms before the hot loop begins.**
   All three scripts begin with `local a = {}; for i = 1, 100000 do a[i] = ... end`. Growing
   a 16-byte-per-slot `Box<[Value]>` through powers of two up to `131,072 * 16 B = 2.1 MB`
   crosses glibc's 128 KB `mmap` threshold four times (`256 KB`, `512 KB`, `1 MB`, `2 MB`),
   spending **2.35 ms** in kernel page faults and copies on top of **1.14 ms** process
   startup (**3.49 ms** measured for `rust-lua -e 'local a = {} for i = 1, 100000 do a[i] = i end'`).
   For `array_write` (4.83 ms gate) and `array_rmw` (4.78 ms gate), that leaves only **~1.3 ms**
   for 15M writes or 10M read-modify-writes.
2. **2× L3 working set and per-element tag checks vs. LuaJIT's 8-byte NaN-boxed `TValue`.**
   With `size_of::<Value>() == 16`, 100,000 elements occupy **1.6 MB** (exceeding Skylake's
   256 KB L2 cache; 15M iterations stream **240 MB** through L3, double LuaJIT's 800 KB /
   120 MB). Standalone bare-metal `rustc -O` loops over a 1.6 MB `[Value; 100_000]` with zero
   VM or startup overhead measure:
   - 150× tagged 4×-unrolled `i64` read (`array_read` kernel): **8.3–9.3 ms** (`+ 3.49 ms`
     startup/setup = **~11.8–12.8 ms** floor; our `jit` achieves **12.112 ms**).
   - 150× in-place `i64` payload fill (`array_write` kernel): **6.62 ms** (`+ 3.49 ms` =
     **10.11 ms** floor; full 16 B overwrite is 9.39 ms; our `jit` achieves **11.223 ms**).
   - 100× tagged `i64` RMW (`array_rmw` kernel): **5.96 ms** (`+ 3.49 ms` = **9.45 ms** floor;
     our `jit` achieves **9.899 ms**).
   - For comparison, unboxed 8-byte `i64` arrays (matching LuaJIT's 8-byte `TValue` stride
     with no tags) run those same loops in **2.41 ms** (read) and **2.93 ms** (write) — still
     above 4.8 ms once added to the 3.49 ms startup+setup cost.

Reaching <= 50% of LuaJIT on these three workloads would require changing `Value` /
`Table::array` from 16-byte tagged `Box<[Value]>` to a compact 8-byte or unboxed-array
representation (and reducing `Table::resize` `mmap` churn), which is outside the scope of
#123. The owner should decide whether to accept `array_read` (70.9% of LuaJIT), `array_rmw`
(103.5% of LuaJIT), and `array_write` (116.3% of LuaJIT) at their measured 16-byte `Value`
hardware floor before merge.

## `while` and `repeat ... until` loops (#124)

### Recognizer and execution tiers

`crates/rust-lua/src/vm/hotloop/whileloop.rs` recognizes single-entry loops closed by
a backward `OP_JMP` (`BackedgeKind::Jump`, covering standalone `while` backedges,
conditional `repeat ... until` backedges routed via `cond_dispatch`/`fast_cond_jump!`,
and jump-threaded backedges to the same single loop header such as `if`/`elseif`/`else`
at the end of a `while` loop or `goto continue`). Multi-entry loops, nested inner
backedges to different headers, calls, reachable `OP_CLOSE`, and pure exitless infinite
loops are rejected.

Supported opcodes include all #127 arithmetic, move, load, bitwise and shift opcodes
(with verified `MMBIN*` companions), boolean/nil loads and `NOT`/`LFALSESKIP`, forward
internal branches, forward exit jumps (`break`, `while` exit, `repeat` exit), and all
ten conditional test opcodes (`LT`, `LE`, `EQ`, `LTI`, `LEI`, `GTI`, `GEI`, `EQI`,
`EQK`, `TEST`). Comparisons between integers and floats delegate to `crate::number`
(`num_lt`, `num_le`, `num_eq` matching Lua 5.5's `luaV_lessthan`/`LTnum`/`LEnum`/
`l_intfitsf`), including exact large-integer comparisons around `2^53` and `2^63` and
IEEE 754 NaN rules. Execution selects among three safe Rust tiers:

1. **`IntCountedAffine` (wrapping `Z / 2^64 Z` closed form)**: straight-line
   pure-integer `while` and `repeat` loops with one constant-step induction variable
   tested against a loop-invariant integer bound and independent linear accumulations
   `acc += c_i * idx + c_0`. Dynamically proves no signed `i64` wrap-around occurs
   across up to `BATCH_LIMIT` (4096) iterations before advancing in O(1), returning
   `ExecOutcome::JumpTo(exit_pc)` on exit or `ExecOutcome::Continue` at `loop_start`.
2. **`IntModRecurrence` (native-register modular linear recurrence)**: straight-line
   pure-integer counted `while` and `repeat` loops with a modular linear state
   `x = (x * mul + add) % M` (`M > 0`) and optional accumulator `sum = sum +/- extract(x)`.
   Uses precomputed exact constant-divisor reduction (`ConstDiv`: bitmask for `2^k`,
   Mersenne folding for `2^k - 1` with `20 <= k <= 31`, and exact 63-bit reciprocal
   multiply for all other `M >= 3`, with exact `imod` fallback for negative dividends).
3. **`General` (monomorphic basic-block CFG)**: arbitrary forward-DAG + single-header
   loops over unboxed `[i64; 32]`, `[f64; 32]`, and `[bool; 32]` slots with per-block
   dirty-register writeback masks, precomputed `ConstDiv` for constant `//`/`%`, and
   per-iteration snapshot/rollback for fallible ops (`//0`, `%0`, `F2IExact`).

### Results: `bench/jit/` (32 runs + 200 startup runs, pinned to core 2)

Measured on the same Intel Core i7-6700K host (`taskset -c 2`) comparing release builds
from commit `1544642` (`rust-lua-default` 2,056,960 B vs `rust-lua-jit` 2,190,912 B),
PUC-Lua 5.5.1, and LuaJIT 2.1:

```sh
mkdir -p target/bench-jit/bin
cargo build --locked --release -p rust-lua-cli
cp target/release/rust-lua target/bench-jit/bin/rust-lua-default
cargo build --locked --release -p rust-lua-cli --features jit
cp target/release/rust-lua target/bench-jit/bin/rust-lua-jit
taskset -c 2 cargo xtask bench-jit \
  --luajit /usr/bin/luajit \
  --engine lua5.5=/usr/bin/lua5.5 \
  --engine default=target/bench-jit/bin/rust-lua-default \
  --engine jit=target/bench-jit/bin/rust-lua-jit \
  --runs 32 --startup-runs 200 --warmup 4 \
  --json target/bench-jit/results-124.json \
  --markdown target/bench-jit/results-124.md
```

| Workload | LuaJIT | Gate (<= 50%) | `default` | `jit` | `jit` / `default` | `jit` / LJ | Insns `jit` / `default` (`perf stat`) | Gate |
|---|---:|---:|---:|---:|---:|---:|---:|---|
| `while_loop` | 12.715 ms | 6.358 ms | 76.888 ms | **1.638 ms** | 0.021× | **12.9%** | 0.0029× | **Pass** |
| `repeat_loop` | 53.152 ms | 26.576 ms | 170.638 ms | **17.374 ms** | 0.102× | **32.7%** | 0.0618× | **Pass** |
| `sum` | 11.128 ms | 5.564 ms | 56.002 ms | **1.491 ms** | 0.027× | **13.4%** | 0.0036× | Pass (#127) |
| `for_int_arith` | 17.370 ms | 8.685 ms | 99.208 ms | **1.610 ms** | 0.016× | **9.3%** | 0.0021× | Pass (#127) |
| `for_float_loop` | 11.273 ms | 5.637 ms | 119.196 ms | **1.862 ms** | 0.016× | **16.5%** | 0.0031× | Pass (#127) |
| `for_float_series` | 11.437 ms | 5.718 ms | 148.545 ms | **12.061 ms** | 0.081× | **105.5%** | 0.0396× | #127 floor |
| `array_read` | 17.096 ms | 8.548 ms | 128.072 ms | 127.761 ms | 0.998× | 747.3% | 1.0079× | n/a (#123) |
| `array_rmw` | 9.633 ms | 4.816 ms | 133.314 ms | 126.885 ms | 0.952× | 1317.2% | 1.0054× | n/a (#123) |
| `array_write` | 9.709 ms | 4.855 ms | 152.885 ms | 141.888 ms | 0.928× | 1461.4% | 1.0074× | n/a (#123) |
| `for_ipairs` | 13.918 ms | 6.959 ms | 304.814 ms | 307.735 ms | 1.010× | 2211.1% | 1.0166× | n/a (#125) |
| `for_next` | 44.747 ms | 22.374 ms | 438.112 ms | 439.927 ms | 1.004× | 983.1% | 1.0141× | n/a (#125) |
| `for_pairs` | 16.910 ms | 8.455 ms | 310.626 ms | 312.560 ms | 1.006× | 1848.4% | 1.0159× | n/a (#125) |

Startup (`-e ''`, 200-run median): LuaJIT **0.955 ms**, PUC-Lua 5.5.1 **0.788 ms**,
`rust-lua` default **1.223 ms**, `rust-lua` `jit` **1.232 ms** (`jit / default` = **1.007×**,
within the 1% startup gate).

### Results: `bench/*.lua` (5 runs after 1 warm-up, pinned to core 2)

```sh
cp target/bench-jit/bin/rust-lua-default target/release/rust-lua
taskset -c 2 cargo xtask bench \
  --reference target/bench-jit/bin/rust-lua-jit \
  --runs 5 --warmup 1 --json target/bench/results-124.json
```

| Workload | `default` | `jit` | `jit` / `default` | Insns `jit` / `default` (`perf stat`) |
|---|---:|---:|---:|---:|
| `binarytrees` | 1.093 s | 1.038 s | 0.950× | 0.9991× |
| `closures` | 0.494 s | 0.533 s | 1.079× | 1.0199× |
| `compile` | 0.529 s | 0.556 s | 1.051× | 1.0008× |
| `coroutines` | 0.685 s | 0.731 s | 1.067× | 1.0149× |
| `fib` | 0.823 s | 0.764 s | 0.928× | 1.0000× |
| `gc` | 0.499 s | 0.519 s | 1.040× | 0.9889× |
| `loops` | 1.275 s | **0.843 s** | **0.661×** | **0.6035×** |
| `methods` | 0.937 s | 0.950 s | 1.014× | 1.0024× |
| `nbody` | 1.217 s | 1.230 s | 1.011× | 1.0072× |
| `sort` | 1.190 s | 1.206 s | 1.013× | 1.0026× |
| `spectralnorm` | 1.549 s | 1.555 s | 1.004× | 1.0146× |
| `strings` | 0.477 s | 0.478 s | 1.002× | 1.0026× |
| `tables` | 0.331 s | 0.327 s | 0.988× | 1.0158× |
| **Geometric mean** | | | **0.980×** | |

Both #124 target workloads pass the 50%-of-LuaJIT gate with large margins
(`while_loop` **12.9%**, `repeat_loop` **32.7%**), and `bench/loops.lua` drops further
from 0.6921× (#127) to **0.6035×** instructions (**-33.9%** wall-clock vs default)
because its second 5M-iteration multi-branch `while` loop now runs in
`WhilePlanBody::General` with precomputed reciprocal modulo (`ConstDiv::Magic`). Across
all 18 unrecognized workloads (`bench/jit/` + `bench/*.lua`), executed instruction
overhead stays within **-1.11% to +1.99%** (`<= 2%` gate).

## Generic `for` loops over `ipairs`, `pairs` and `next` (#125)

### Recognizer, guards, and execution tiers

`crates/rust-lua/src/vm/hotloop/generic.rs` recognizes `BackedgeKind::TFor` loops
(`OP_TFORCALL` + `OP_TFORLOOP`) whose straight-line body uses the arithmetic/bitwise/load
opcodes of #127 and the table opcodes of #123 (`GETI`, `SETI`, `GETTABLE`, `SETTABLE`,
`GETUPVAL`, `MOVE`, `LEN`), or is empty. Reads of the hidden control slots (`base..=base + 2`)
and writes to `base..=base + 3` are rejected.

- **Iterator identity guard.** A batch only runs when `R[A]` is, by generational `Gc` handle,
  the base library's `ipairs` iterator (`ipairsaux`) or `next` (`luaB_next`), both recorded by
  `baselib::open` in `Heap::set_base_iterators`, and `R[A + 1]` is a table. Any other iterator,
  including whatever a `__pairs` metamethod returns, is never accelerated. `ipairs` additionally
  requires no `__index` on the iterated table, because `ipairsaux` uses `lua_geti`.
- **Traversal order.** `ipairs` walks `Table::array_view()` from the control value and stops
  at the first `nil`; continuing into the hash part side-exits to `OP_TFORCALL`. `pairs`/`next`
  find the start slot with `Heap::table_next_position` (`findindex` of `luaH_next`) and then
  walk `Table::array_view()` and `Table::hash_nodes()` in exactly the order of `luaH_next`,
  skipping empty slots and dead keys. An invalid key leaves `invalid key to 'next'` to the
  interpreter.
- **Modification during traversal.** Writes to existing fields (allowed by the Lua manual)
  are exact. A `nil` write, an insert into an absent slot of the traversed table, a non-integer
  or out-of-bounds key, or any metatable on a read/written/`LEN` table rolls back the current
  iteration (stack-local undo log) and side-exits before it. Stores run `luaC_barrierback`
  through `Heap::table_set_array_slot`.
- **Execution tiers.** `NoOp` (empty body), `SumVal` (`acc = acc +/- v`), `SumKey`
  (`acc = acc +/- k`) and `SumKeyVal` (`acc = acc +/- k +/- v` in either order) run wrapping
  integer or strictly sequential IEEE 754 float accumulation, with 4×-unrolled out-of-line node
  scans (`scan_nodes_val_sum`, `scan_nodes_kv_sum`). Every other body uses the `General`
  `[Value; 32]` register-IR executor with per-iteration snapshots. `ctx.interrupt` is checked at
  least once per `BATCH_LIMIT` (4096) iterations or scanned nodes.

### Demoting loops whose entry guard keeps failing

The iterator is only known at run time, so a loop body that the recognizer accepts can still be
driven by a coroutine generator (`for i in range(n)` in `bench/coroutines.lua`). Before this
change, such a loop paid the kernel entry guard on every backedge forever (+10.3% instructions
on `coroutines.lua`). Kernels now return `ExecOutcome::Reject` when an entry guard fails before
touching any register; after `REJECT_LIMIT` (64) consecutive rejects, `on_backedge_with_env`
demotes the loop to the negative cache exactly like a statically rejected loop and releases the
kernel's bytes from the heap accounting (`Heap::account_free`). The interpreter never sees
`Reject`; it behaves as `Continue`. Tests: `repeated_entry_guard_rejects_demote_compiled_loop`
(`hotloop/mod.rs`), `generator_driven_loop_is_demoted_and_stays_exact` and
`demoted_kernel_memory_accounting_is_exact` (`vm/tests/hotloop_generic.rs`).

### Results: `bench/jit/` (32 runs + 200 startup runs, pinned to core 2)

Release builds of commit `7ed51ff` (`rust-lua-default` 2,056,960 B, `rust-lua-jit` 2,235,112 B)
on the same Intel Core i7-6700K, same commands as #123 (`--json target/bench-jit/results-125.json`).
Load average below 1.2 throughout.

| Workload | LuaJIT | Gate (<= 50%) | `default` | `jit` | `jit` / `default` | `jit` / LJ | Insns `jit` / `default` (`perf stat`) | Gate |
|---|---:|---:|---:|---:|---:|---:|---:|---|
| `for_ipairs` | 13.678 ms | 6.839 ms | 295.972 ms | **6.024 ms** | **0.020×** | **44.0%** | **0.0108×** | **Pass** |
| `for_next` | 35.377 ms | 17.689 ms | 266.221 ms | **10.922 ms** | **0.041×** | **30.9%** | **0.0354×** | **Pass** |
| `for_pairs` | 16.793 ms | 8.397 ms | 310.208 ms | **14.534 ms** | **0.047×** | **86.5%** | **0.0363×** | **Missed** (see below) |
| `array_read` | 17.070 ms | 8.535 ms | 128.066 ms | 12.042 ms | 0.094× | 70.5% | | Missed (#123) |
| `array_rmw` | 9.598 ms | 4.799 ms | 132.485 ms | 9.870 ms | 0.074× | 102.8% | | Missed (#123) |
| `array_write` | 9.575 ms | 4.788 ms | 152.418 ms | 11.129 ms | 0.073× | 116.2% | | Missed (#123) |
| `sum` | 11.175 ms | 5.587 ms | 56.446 ms | 1.541 ms | 0.027× | 13.8% | | Pass (#127) |
| `for_int_arith` | 17.251 ms | 8.626 ms | 98.408 ms | 1.534 ms | 0.016× | 8.9% | | Pass (#127) |
| `for_float_loop` | 11.070 ms | 5.535 ms | 116.552 ms | 1.838 ms | 0.016× | 16.6% | | Pass (#127) |
| `for_float_series` | 11.218 ms | 5.609 ms | 144.914 ms | 11.832 ms | 0.082× | 105.5% | | Missed (#127) |
| `repeat_loop` | 53.605 ms | 26.803 ms | 170.256 ms | 162.936 ms | 0.957× | 304.0% | 1.0000× | n/a (#124, not in this build) |
| `while_loop` | 12.667 ms | 6.334 ms | 75.573 ms | 70.939 ms | 0.939× | 560.0% | 1.0000× | n/a (#124, not in this build) |

Startup (`-e ''`, 200-run median): LuaJIT **0.864 ms**, PUC-Lua 5.5.1 **0.724 ms**, `rust-lua`
default **1.093 ms**, `rust-lua` `jit` **1.098 ms** (`jit / default` = **1.005×**, within the 1%
startup gate). User instructions and cycles (`perf stat -e instructions:u,cycles:u`):

| Workload | LuaJIT | `jit` | `default` |
|---|---:|---:|---:|
| `for_ipairs` | 91.8M insns / 50.0M cycles | 37.1M / 18.4M | 3,425.8M / 1,206.0M |
| `for_next` | 147.4M / 138.5M | 97.8M / 38.1M | 2,759.5M / 1,053.5M |
| `for_pairs` | 150.1M / 60.2M | 100.5M / 46.4M | 2,775.1M / 1,258.5M |

### Results: `bench/*.lua` (5 runs after 1 warm-up, pinned to core 2)

Executed instructions (`perf stat -e instructions:u`, `jit` / `default`):

| Workload | Insns `jit` / `default` | | Workload | Insns `jit` / `default` |
|---|---:|---|---|---:|
| `binarytrees` | 0.9991× | | `methods` | 1.0112× |
| `closures` | 1.0202× | | `nbody` | 1.0360×\* |
| `compile` | 1.0083× | | `sort` | 0.9945× |
| `coroutines` | 1.0150–1.0370×\* | | `spectralnorm` | 1.0145× |
| `fib` | 1.0000× | | `strings` | 1.0009× |
| `gc` | 0.9899×\* | | `tables` | **0.8300×** |
| `loops` | **0.6982×** | | | |

(\*`coroutines`, `gc` and `nbody` vary by 2–5% from run to run, from the random per-process
string hash seed and GC pacing. Ten runs each of `coroutines` on this build and on `master`
before #125 (`82a2a56`, `jit`) give the same distribution, 8.34–8.63B instructions with a
median of about 8.43B, against 8.21–8.29B for the default build. So #125 adds nothing
measurable there, and the remaining 1.5–2.5% is the framework cost already discussed in
#122.) Wall-clock (`cargo xtask bench --reference target/bench-jit/bin/rust-lua-jit --runs 5 --warmup 1`,
`jit` / `default`): geometric mean **0.97×**, from **0.77×** (`loops`) and 0.92× (`fib`,
`tables`) to 1.03× (`closures`, `gc`); the remaining workloads are within ±2.5%.

### Why `for_pairs` cannot meet the 50%-of-LuaJIT gate

`for_pairs` builds a 20,000-entry string-keyed table (`t["k" .. i] = i`) and then sums it 200
times. Only **40%** of the `jit` run is the traversal itself (`perf record`: `scan_nodes_val_sum`
40.4%). The rest is the setup in the interpreter: string creation (`Heap::new_short_string`
11.8%), hashing and inserting (`hash_key`, `insert_absent`, `table_fast_set`), and the
collector. Run with the outer loop count set to 0, the setup alone takes **11.5 ms** in
`rust-lua` (and 11.4 ms in PUC-Lua 5.5.1, 7.0 ms in LuaJIT, process start included), already
above the 8.4 ms gate. The traversal costs about **3 ms** in `jit` against about **9.8 ms** in
LuaJIT (each total minus its setup), so the loop tier is about 3× faster than LuaJIT on the part
it can accelerate: 100.5M against 150.1M instructions and 46.4M against 60.2M cycles overall.
Reaching the gate would need faster table construction and string interning in the
interpreter, which is outside the hot-loop tier and #125. The owner should decide whether to
accept `for_pairs` at about 86–87% of LuaJIT.

## Hardening and final comparison (#126)

### Random differential testing

`crates/rust-lua/src/vm/tests/hotloop_fuzz.rs` generates deterministic random programs that
cover every accelerated shape (#127, #123, #124, #125): integer wrap-around
(`math.mininteger`, `math.maxinteger`, `1 << 62`), NaN, ±0 and infinities, integer/float mixes
and type changes between calls, `//` and `%` by zero and by constant divisors (negative,
`math.mininteger`, powers of two, large odd), reads past the array border, holes, key 0,
`__index`/`__newindex`/`__len` metatables set between calls, `break` and `goto continue`,
`ipairs`/`pairs`/`next` over tables that the body modifies, and count hooks. Trip counts sit
around `HOT_THRESHOLD` (63, 64, 65) and `BATCH_LIMIT` (4097).

Each program runs in one process twice, with the same string hash seed: with the hot-loop tier
switched off (test-only `Heap::hotloops_off`) and on. Output, error message and the exact byte
accounting must match. Results:

- `cargo xtask ci test` now runs every library test with `jit` (`jit.xml`, 1,335 tests, including
  300 small generated programs, every eighth also under `gc_stress`, about 20 s in debug) and the
  depth and hot-loop tests with `jit` in release (`release-jit.xml`, the threaded interpreter's
  backedge paths). `cargo xtask ci clippy` adds `clippy-jit`; before #126, CI never linted the
  tier, because `opcode-stats` compiles it out.
- Long runs (`random_hot_loops_long_run`, release): 3,000 programs (seeds 5000–7999) with the tier
  off and on, and 300 hash-order-independent programs (seeds 1000–1299) also against
  `/usr/bin/lua5.5`: **0 differences**.
- The generator does reach the kernels. Two deliberately planted bugs, one integer `+1` in the
  `arith.rs` affine closed form and one in the `array.rs` control-register write-back, were
  caught after 45 and 4 programs. During 400 programs the `while` kernels committed 405
  batches and the generic `for` kernels 472.
- It found no bug in the tier. Comparing with `lua5.5` exposed one difference in the plain
  interpreter: rust-lua counts `OP_TFORLOOP` after `OP_TFORCALL` as a separate instruction for
  count hooks, while `lvm.c` fetches it inside `OP_TFORCALL` (`goto l_tforloop`). Count hooks
  therefore fire once more per generic `for` iteration than in `lua5.5` (53 against 31 events
  for a 20-element `ipairs` loop), with or without `jit`. Portable programs skip count hooks
  until that is fixed.

`vm/tests/depth.rs`, the memory-limit tests and the coroutine tests all pass with `jit` (part
of `jit.xml` and `release-jit.xml`).

### Final `bench/jit/` comparison (32 runs + 200 startup runs, pinned to core 2)

Release builds of commit `18eda8c` (all of #127, #123, #124, #125), same host and commands as
above (`--json target/bench-jit/results-126.json`), load average below 1.8:

| Workload | LuaJIT | PUC-Lua 5.5.1 | `default` | `jit` | `jit` / LuaJIT | `jit` / `default` | 50% gate |
|---|---:|---:|---:|---:|---:|---:|---|
| `sum` | 11.104 ms | 43.672 ms | 54.799 ms | **1.491 ms** | **13.4%** | 0.027× | pass (#127) |
| `for_int_arith` | 17.049 ms | 83.010 ms | 98.257 ms | **1.544 ms** | **9.1%** | 0.016× | pass (#127) |
| `for_float_loop` | 11.133 ms | 98.988 ms | 115.899 ms | **1.830 ms** | **16.4%** | 0.016× | pass (#127) |
| `for_float_series` | 11.134 ms | 142.961 ms | 143.489 ms | 11.865 ms | 106.6% | 0.083× | missed (#127) |
| `array_read` | 16.921 ms | 110.433 ms | 127.959 ms | 12.038 ms | 71.1% | 0.094× | missed (#123) |
| `array_write` | 9.570 ms | 127.430 ms | 153.017 ms | 11.115 ms | 116.2% | 0.073× | missed (#123) |
| `array_rmw` | 9.556 ms | 111.057 ms | 132.748 ms | 9.843 ms | 103.0% | 0.074× | missed (#123) |
| `while_loop` | 12.584 ms | 71.117 ms | 74.863 ms | **1.608 ms** | **12.8%** | 0.021× | pass (#124) |
| `repeat_loop` | 53.343 ms | 180.363 ms | 167.612 ms | **17.447 ms** | **32.7%** | 0.104× | pass (#124) |
| `for_ipairs` | 13.657 ms | 157.421 ms | 293.438 ms | **5.995 ms** | **43.9%** | 0.020× | pass (#125) |
| `for_next` | 35.215 ms | 157.382 ms | 260.492 ms | **10.152 ms** | **28.8%** | 0.039× | pass (#125) |
| `for_pairs` | 16.809 ms | 201.682 ms | 309.616 ms | 14.815 ms | 88.1% | 0.048× | missed (#125) |

Seven of twelve workloads meet the 50%-of-LuaJIT gate. All twelve beat PUC-Lua 5.5.1 by 9.2×
to 54×. The five misses are explained in their sections: process start plus table and string
construction in the interpreter already take longer than the gate (`array_*`, `for_pairs`), or
LuaJIT's own vectorized float loop (`for_float_series`).

Startup (`-e ''`, 200-run median): LuaJIT 0.861 ms, PUC-Lua 0.720 ms, `default` 1.094 ms, `jit`
1.097 ms (**1.003×**).

Binary size of the `rust-lua` CLI (x86-64 Linux, release):

| Build | Unstripped | Stripped |
|---|---:|---:|
| `default` | 2,056,960 B | 1,804,344 B |
| `jit` | 2,303,080 B (+246,120 B, +12.0%) | 2,040,904 B (+236,560 B, +13.1%) |

### Final `bench/*.lua` comparison (5 runs after 1 warm-up, pinned to core 2)

`cargo xtask bench --runs 5 --warmup 1` (PUC-Lua vs `default`) and the same with
`--reference target/bench-jit/bin/rust-lua-jit` (`jit` vs `default`, interleaved). Instructions
are `perf stat -e instructions:u`:

| Workload | PUC-Lua 5.5.1 | `default` | `jit` | `default` / PUC | `jit` / PUC | `jit` / `default` | Insns `jit` / `default` |
|---|---:|---:|---:|---:|---:|---:|---:|
| `binarytrees` | 0.952 s | 0.959 s | 0.951 s | 1.01× | 1.00× | 1.000× | 0.9990× |
| `closures` | 0.343 s | 0.482 s | 0.488 s | 1.41× | 1.42× | 1.008× | 1.0201× |
| `compile` | 0.586 s | 0.525 s | 0.527 s | 0.90× | 0.90× | 1.008× | 1.0072× |
| `coroutines` | 0.561 s | 0.677 s | 0.661 s | 1.21× | 1.18× | 1.000× | 1.0205×\* |
| `fib` | 0.595 s | 0.810 s | 0.732 s | 1.36× | 1.23× | 0.904× | 1.0000× |
| `gc` | 0.884 s | 0.505 s | 0.522 s | 0.57× | 0.59× | 1.012× | 1.0564×\* |
| `loops` | 1.488 s | 1.256 s | 0.842 s | 0.84× | **0.57×** | **0.665×** | **0.6035×** |
| `methods` | 0.745 s | 0.892 s | 0.890 s | 1.20× | 1.19× | 0.966× | 1.0111× |
| `nbody` | 1.082 s | 1.184 s | 1.185 s | 1.09× | 1.10× | 1.003× | 1.0216×\* |
| `sort` | 0.761 s | 1.143 s | 1.144 s | 1.50× | 1.50× | 0.978× | 0.9945× |
| `spectralnorm` | 1.083 s | 1.498 s | 1.478 s | 1.38× | 1.36× | 0.975× | 1.0145× |
| `strings` | 0.596 s | 0.479 s | 0.485 s | 0.80× | 0.81× | 0.964× | 1.0030× |
| `tables` | 0.406 s | 0.330 s | 0.322 s | 0.81× | 0.79× | 0.904× | **0.8299×** |
| **Geometric mean** | | | | **1.05×** | **1.01×** | **0.948×** | |

(\*varies 2–5% between runs with the random string hash seed and GC pacing; see #125. `jit` /
PUC combines the two runs.) `fib` has identical instruction counts, so its 0.904× is code layout
(#122).

### Should `jit` be on by default?

**Recommendation: not yet.** Keep `jit` opt-in and documented as experimental for the next minor
release, and decide again after a release cycle of use. The tier is correct as far as every test
here can tell, and it pays off on loop-heavy code. The costs of turning it on for every user are
still larger than the gains outside loop-heavy code:

- **Gains.** 9.2× to 54× over PUC-Lua and 9.6× to 64× over the default build on recognized loops;
  `loops.lua` 0.67×, `tables.lua` 0.90× and a 0.95× geometric mean over `bench/*.lua`.
- **Regressions.** Programs without recognized loops run 1–2% more instructions
  (`closures`, `coroutines`, `nbody`, `spectralnorm`), the framework cost of #122. The 2%
  no-regression gate is met in instructions for most workloads, but not reliably in
  wall-clock time on this host (the open #122 question about the gate's metric).
- **Size.** +236 KB stripped (+13%). That matters for the `no_std` and embedded users the crate
  targets (the tier builds for `riscv32imc-unknown-none-elf`, but costs flash there too).
- **Maintenance.** 15,600 lines of safe Rust in `vm/hotloop/` (plus 2,700 lines of tests)
  re-implement Lua arithmetic, comparisons, table access and `next` order a second time. Any
  behaviour change in the interpreter has to be mirrored there. The random differential tests in
  CI make drift visible but do not remove the duplication.
- **Open decisions.** Five of twelve workloads miss the 50%-of-LuaJIT gate (#127, #123, #125),
  and the regression gate's metric is still open (#122).

Conditions for default-on: the owner accepts or resolves the gate misses, the regression gate is
settled and met, a release ships with `jit` opt-in without bug reports, and the long
differential run (`RUST_LUA_HOTLOOP_FUZZ`) is part of the release checklist.

## No-regression gate in executed instructions (#129)

The owner decided (2026-12-06, #119) that the 2% no-regression gate is measured in executed
instructions, not wall-clock time: `perf stat -e instructions:u`, `jit` / `default`, both release
builds from the same commit, with the string hash seed pinned. A random seed moves `gc`,
`coroutines` and `nbody` by 2–5% between runs. With a fixed seed, two runs of the same binary
differ by about 20 instructions in 8 billion. The seed is pinned by a temporary local patch to
`heap::default_seed` that reads `RUST_LUA_SEED`. It is not part of any release.
Ratios are the median of seeds 1, 2 and 3; the three seeds agree to ±0.002.

`master` after #126 missed the gate on `gc` (1.0221×). Its first loop (2,000,000 iterations,
`NEWTABLE`/`CONCAT` and two `if`s) is cached negative but was not *sealed*: `is_sealed_inner_loop`
rejected any body containing a `JMP`. The loop also re-enters `exec_threaded` after a slow-path exit
for the collector, and each re-entry re-armed the backedge trap from `trap_flag`. Every iteration
then went through `op_forloop_int_trap` (+28.8M instructions). #129 fixes both:

- Forward `JMP`s that stay inside the body, up to and including the `FORLOOP` (`if`/`elseif`
  exits, `goto continue`), no longer unseal a loop. Backward jumps and jumps past the `FORLOOP`
  (`break`, `goto` out of the loop) still do.
- `ProtoLoopCache::in_sealed` remembers that a sealed loop of the prototype silenced the trap.
  `trap_flag` keeps the trap disarmed on re-entry. The loop's `FORLOOP` exit branch clears the
  flag and re-arms it (`exit_trap_flag`). The flag is read with `all_negative` in the same check,
  so entering `exec_threaded` costs nothing extra. A per-entry `pc`-range check also fixed `gc`
  (1.0085×), but it raised `coroutines` to 1.0224×, so it was dropped.

| Workload | Before #129 | After #129 | Gate (≤ 1.02×) |
|---|---:|---:|---|
| `binarytrees` | 0.9991× | 0.9996× | pass |
| `closures` | 1.0197× | 1.0198× | pass |
| `compile` | 1.0079× | 1.0076× | pass |
| `coroutines` | 1.0150× | 1.0136× | pass |
| `fib` | 1.0000× | 1.0000× | pass |
| `gc` | **1.0221×** | 1.0118× | pass |
| `loops` | 0.6035× | 0.6035× | pass |
| `methods` | 1.0083× | 1.0102× | pass |
| `nbody` | 1.0028× | 1.0040× | pass |
| `sort` | 0.9946× | 0.9975× | pass |
| `spectralnorm` | 1.0145× | 1.0169× | pass |
| `strings` | 1.0023× | 1.0021× | pass |
| `tables` | 0.8296× | 0.8178× | pass |

All 13 `bench/*.lua` workloads now meet the gate; `closures` (1.0198×) has the least headroom.
#129 leaves the `bench/jit/` workloads within 0.98–1.001× of `master`'s `jit` build in
instructions. Startup is unchanged: the fix adds no work at entry.

The 1.0198× for `closures` no longer reproduces. On 2026-12-08 the same library code (`git diff
2a598f6 8bd2182 -- crates/rust-lua/src` is empty) built with the same rustc 1.99.1 measured 1.0219×.
Fat LTO with one codegen unit moves whole-binary inlining by about ±0.2% on unrelated changes, such
as the CLI version bump. #142 brought `closures` to 1.0099×.

## Calls and returns without trap re-arms (#142)

On `master` `733a769` (after #139), `bench/closures.lua` ran 1.0219× the `default` build's
instructions with `jit`: `default` 6,143,720,915 and `jit` 6,278,562,850 (#129's method, median of
seeds 1–3). Callgrind (seed 1, release builds) attributes the +134.8M instructions of `jit` to:

| Function | Before #142 | After #142 |
|---|---:|---:|
| `finish_return_other_caller` | +48.5M | +24.3M |
| `op_call_other` | +40.4M | +16.2M |
| `op_forloop_int_trap` | +36.4M | +1.3M |
| `op_forloop` | −8.4M | +1.1M |
| glibc `malloc`/`free`/`realloc` | ≈ +15M | ≈ +16.7M |
| Total | +134.8M | +61.0M |

- **Re-arm on every prototype switch.** `op_call_other`, `op_tailcall` and
  `finish_return_other_caller` set `FastState::backedge_trap` from the target's
  `ProtoLoopCache::trap_flag` on every switch, 5–7 instructions each. None of the functions that
  `closures.lua` calls has a loop: the trap is never read while they run.
- **Loops that call functions trap on every iteration.** The main chunk's four loops all call
  functions, so none can be compiled and none is sealed. Until each of them had been counted to
  `HOT_THRESHOLD`, the chunk was not `all_negative`, and every iteration of the first loop went
  through `op_forloop_int_trap`.

The changes (`3ea3366`):

- `ProtoLoopCache::classify_backedges` records, when a prototype enters `proto_cache`, whether its
  code has an `OP_FORLOOP` or a backward `OP_JMP` (the backedges that poll the trap; `OP_TFORLOOP`
  polls `interrupt` itself). A call re-arms the trap only if the callee has one, a return only if
  the returning function has one, and a tail call if either has. A return or tail call from a
  function with one into a function without one sets `HOTLOOP_WATCH`. So while a prototype runs,
  the trap is its own `trap_flag`, `HOTLOOP_WATCH`, or (in a prototype without such backedges) what
  its nearest caller with one needs; never another prototype's silenced trap. Classifying at the
  `proto_cache` insertion keeps the scan out of `load`, so `compile.lua` is unchanged.
- When a prototype's first loop turns negative, `others_statically_negative` runs the recognizers
  once over the prototype's other trap-polled backedges. Recognition reads only the bytecode and
  the constants, so if none of them compiles they would all end up negative; the prototype becomes
  `all_negative` at once. Running this at the first backedge instead cost the small `bench/jit/`
  workloads up to 2.1% more instructions: their loops compile, so they were recognized twice.
- The backedge trap handlers silence the trap again whenever the prototype is quiet
  (`all_negative` or `in_sealed`), not only for a sealed loop, since a return through a function
  without loops may now bring `HOTLOOP_WATCH` into a quiet prototype.

Sealing loops whose bodies call functions was not needed. It would also have been unsafe for
recursion: a call into the same prototype does not re-arm the trap, so the recursive activation's
other loops would run silenced.

### The allocator difference

The ≈15M is not caused by the loop tier. In `closures.lua`'s `pcall` loop, every caught error
(100,000 of them) shrinks the stack (`shrink_stack` after `pcall`, `vm/error.rs`) below the
threaded interpreter's 264-slot register window. The next fast-path entry grows it back
(`State::grow_fast_window`), so the stack is `realloc`ed down and up 100,000 times in both builds.
The collector's shrink keeps the window (`vm/gc.rs`); the error path does not. What each `realloc`
costs depends on whether the stack buffer borders glibc's top chunk, that is, on the heap layout
left by the first loop's million closures: `grow_fast_window` costs 35.0M instructions in
`default` and 58.4M in an intermediate version of this change that allocated less than `master`'s
`jit` build (allocator difference +29M instead of +15M). An experiment that keeps the window on the
error path too (not part of this change, as it changes the default build) runs `closures` in
0.9836× of this change's `default` instructions and 0.9817× of its `jit` instructions, 1.0080×
instead of 1.0099×: the cycle costs both builds about 1.7%, and `jit` 0.2 points more.

#144 keeps the window on the error path. One shrink rule now serves both protected-call recovery
sites (`State::pcall_raw`, and `State::finish_pcall_k` after a yield) and the collector's shrink of
the running thread (`Thread::shrink_stack_keeping_window`, `vm/stack.rs`). A stack that already
holds the 264-slot window keeps at least 264 logical slots, clamped to `max_lua_stack`, which is
the minimum the collector always kept. A memory error (`Status::Memory`) or an emergency
collection may still reclaim it. Against `ba8b76b` (median of seeds 1–3), `closures` runs in
0.9835× of its instructions in `default` (6,239,522,731 → 6,136,540,036) and 0.9840× in `jit`
(6,288,388,479 → 6,187,714,289). Every other `bench/*.lua` and `bench/jit/*.lua` workload stays
between 0.9992× and 1.0015× in both builds (`gc` in `default` is the 1.0015×). A first version kept
259 logical slots (a 264-slot allocation including `EXTRA_STACK`). Frames whose base is 9 to 13 then
left the window after every collection, and `methods` ran in 1.0026× of its instructions.

`cargo xtask bench-jit` (64 runs, `taskset -c 2`) ran `bench/jit/for_next` 6.4% slower than
`ba8b76b` (10.799 against 10.145 ms), with the same instructions (97,683,264 against 97,683,069).
The hot-loop kernels have the same size in both binaries, but this build places them 16 bytes
further modulo 64, and frontend stalls (`idq_uops_not_delivered.core`) rose from 28.4M to 44.7M.
Built with `-C llvm-args=-align-all-functions=6` (64-byte function alignment), `ba8b76b` runs
`for_next` in 10.208 ms and #144 in 10.082 ms. In a full aligned run no `bench/jit/` workload is
slower with #144. The difference was code placement, not the change.

### Results (`perf stat -e instructions:u`, median of seeds 1–3)

`jit` / `default` on `bench/*.lua`, both release builds of the same commit; "before" is `733a769`:

| Workload | Before #142 | After #142 | Change | Gate (≤ 1.02×) |
|---|---:|---:|---:|---|
| `binarytrees` | 1.0022× | 1.0058× | +0.0036 | pass |
| `closures` | 1.0219× | 1.0099× | −0.0120 | pass |
| `compile` | 1.0013× | 1.0011× | −0.0001 | pass |
| `coroutines` | 1.0136× | 1.0089× | −0.0046 | pass |
| `fib` | 1.0000× | 1.0000× | 0.0000 | pass |
| `gc` | 1.0028× | 1.0003× | −0.0025 | pass |
| `loops` | 0.6035× | 0.6035× | 0.0000 | pass |
| `methods` | 1.0102× | 1.0085× | −0.0017 | pass |
| `nbody` | 1.0040× | 1.0040× | 0.0000 | pass |
| `sort` | 0.9976× | 0.9982× | +0.0006 | pass |
| `spectralnorm` | 1.0169× | 1.0072× | −0.0097 | pass |
| `strings` | 1.0021× | 1.0018× | −0.0003 | pass |
| `tables` | 0.8165× | 0.8171× | +0.0007 | pass |

Every `default` build is within 0.9955–1.0000× of `733a769`'s. The change compiles nothing into
it, but symbol hashes depend on all the crate's source, and fat LTO moved `binarytrees` by −0.45%;
its `jit` build ran 0.9991× of before, so its ratio rose by 0.0036. The `bench/jit/` workloads,
`jit` after / before:

| Workload | After / before |
|---|---:|
| `array_read` | 1.0002× |
| `array_rmw` | 1.0003× |
| `array_write` | 1.0000× |
| `for_float_loop` | 1.0017× |
| `for_float_series` | 1.0001× |
| `for_int_arith` | 1.0027× |
| `for_ipairs` | 1.0003× |
| `for_next` | 1.0010× |
| `for_pairs` | 0.9998× |
| `repeat_loop` | 1.0001× |
| `sum` | 1.0037× |
| `while_loop` | 1.0033× |

### Testing note: `OP_FORPREP` leaves the threaded interpreter

Until #145, `threaded.rs` had no `OP_FORPREP` handler, so every numeric `for` loop entry exited
`exec_threaded` through the slow path, and re-entry re-initialized the trap from `trap_flag`. That
hid a wrong re-arm before any numeric `for` loop: the new tests in `vm/tests/hotloop.rs` use
`while` loops for the callers' inner loops, and fail in a release build if a call, return or tail
call skips a needed re-arm. #145 handles integer loop entries in the threaded interpreter and adds
numeric-`for` variants of these tests, which fail the same way.

## Profile of the array workloads (#130)

#130 asks for `array_read`, `array_write` and `array_rmw` at no more than 50% of LuaJIT's
wall-clock median with `jit`. This profile, taken on the base commit `8bd2182` (`master`, before
#139's nested-loop folding and #140's in-place growth), splits each workload into process startup,
table construction and the loops that follow, so the later changes can be measured against the time
the loops are allowed.

Each workload starts with the same setup, a 100,000-element table filled by one numeric `for`. A
*setup-only* variant of each script ends after that first fill loop and prints one element, so that
`bench-jit` can check the output. For example `array_write_setup.lua`:

```lua
local n = 100000
local a = {}
for i = 1, n do
  a[i] = 0
end
print(string.format("%.0f", a[n]))
```

`array_read_setup.lua` and `array_rmw_setup.lua` fill with `a[i] = i`. The variants are not part of
`bench/jit/`: they were copied into `bench/jit/` (for `bench-jit`) and `bench/` (for `bench
--perf`/`--callgrind`) only for these runs. Measured on the Intel Core i7-6700K host, release
binaries built as in [the #121 baseline](#representative-hot-loop-suite-and-baseline-121), LuaJIT
2.1 and PUC-Lua 5.5.1:

```sh
taskset -c 2 cargo xtask bench-jit \
  --luajit /usr/bin/luajit \
  --engine lua5.5=/usr/bin/lua5.5 \
  --engine default=target/bench-jit/bin/rust-lua-default \
  --engine jit=target/bench-jit/bin/rust-lua-jit \
  --runs 32 --startup-runs 200 --warmup 4 \
  --json target/bench-jit/profile-138.json --markdown target/bench-jit/profile-138.md \
  array_read array_read_setup array_write array_write_setup array_rmw array_rmw_setup
# counters, per engine and script (and `-e ''`)
taskset -c 2 perf stat -r 20 -e instructions:u,cycles:u,page-faults <engine> <script>
# profiles, with and without `--features jit`
taskset -c 2 cargo xtask bench --perf [--features jit] array_read array_write array_rmw \
  array_read_setup array_write_setup array_rmw_setup
taskset -c 2 cargo xtask bench --callgrind [--features jit] <same workloads>
```

### Where the time goes (32-run medians)

Setup is the setup-only variant; table construction is setup minus startup; loops are the whole
workload minus setup. The loops of `array_write` and `array_rmw` include their final summing loop.

| Workload | Phase | LuaJIT | lua5.5 | `default` | `jit` |
|---|---|---:|---:|---:|---:|
| — | startup (`-e ''`, 200 runs) | 0.850 ms | 0.702 ms | 1.087 ms | 1.090 ms |
| `array_read` | setup (startup + fill) | 1.765 ms | 2.521 ms | 4.893 ms | 3.622 ms |
| | table construction | 0.914 ms | 1.819 ms | 3.806 ms | 2.531 ms |
| | loops | 15.338 ms | 109.140 ms | 125.172 ms | 8.501 ms |
| | **whole workload** | 17.102 ms | 111.661 ms | 130.065 ms | 12.123 ms |
| `array_write` | setup (startup + fill) | 1.746 ms | 2.523 ms | 4.973 ms | 3.577 ms |
| | table construction | 0.895 ms | 1.821 ms | 3.886 ms | 2.487 ms |
| | loops | 7.878 ms | 125.764 ms | 149.633 ms | 7.511 ms |
| | **whole workload** | 9.624 ms | 128.287 ms | 154.607 ms | 11.088 ms |
| `array_rmw` | setup (startup + fill) | 1.738 ms | 2.507 ms | 4.945 ms | 3.582 ms |
| | table construction | 0.888 ms | 1.805 ms | 3.858 ms | 2.492 ms |
| | loops | 7.824 ms | 109.157 ms | 129.465 ms | 6.202 ms |
| | **whole workload** | 9.562 ms | 111.664 ms | 134.410 ms | 9.784 ms |

The time the loops have left under the 50% gate is the gate minus `jit`'s setup:

| Workload | Gate (50% of LuaJIT) | `jit` setup | Loop budget | `jit` loops on `8bd2182` | LuaJIT loops |
|---|---:|---:|---:|---:|---:|
| `array_read` | 8.551 ms | 3.622 ms | **4.930 ms** | 8.501 ms | 15.338 ms |
| `array_write` | 4.812 ms | 3.577 ms | **1.235 ms** | 7.511 ms | 7.878 ms |
| `array_rmw` | 4.781 ms | 3.582 ms | **1.199 ms** | 6.202 ms | 7.824 ms |

`jit`'s loops already beat LuaJIT's in all three workloads; the gate is missed because `jit` reaches
the first hot loop 1.8 ms later than LuaJIT (3.6 ms against 1.75 ms). One pass over the 100,000
elements costs `jit` about 0.05–0.06 ms, so `array_write` and `array_rmw` fit their budget only if
about 20 of their 100–150 passes are left. That is what #139's folding provides; #140's in-place
growth widens the budget.

### Counters (`perf stat -r 20`, means)

Each cell gives user instructions / user cycles / page faults.

| Case | LuaJIT | lua5.5 | `default` | `jit` |
|---|---:|---:|---:|---:|
| startup (`-e ''`) | 0.67M / 0.79M / 100 | 0.55M / 0.67M / 79 | 0.97M / 1.13M / 136 | 0.97M / 1.12M / 138 |
| `array_read` setup | 2.49M / 1.88M / 382 | 10.72M / 7.41M / 608 | 22.15M / 11.57M / 1,168 | 3.19M / 4.18M / 1,174 |
| `array_read` | 92.55M / 62.30M / 383 | 1,645.77M / 451.60M / 608 | 1,927.22M / 519.51M / 1,169 | 66.22M / 39.92M / 1,175 |
| `array_write` setup | 2.29M / 1.81M / 383 | 10.82M / 9.81M / 608 | 22.95M / 14.17M / 1,169 | 3.21M / 6.12M / 1,174 |
| `array_write` | 107.98M / 32.53M / 382 | 1,776.77M / 526.50M / 608 | 2,060.73M / 627.79M / 1,168 | 85.64M / 33.66M / 1,175 |
| `array_rmw` setup | 2.49M / 1.88M / 382 | 10.72M / 9.08M / 608 | 22.15M / 12.15M / 1,168 | 3.19M / 5.07M / 1,174 |
| `array_rmw` | 83.18M / 33.18M / 383 | 1,641.67M / 462.49M / 608 | 1,894.92M / 542.50M / 1,168 | 51.03M / 28.85M / 1,175 |

- **Table construction is kernel time.** Building the table costs `jit` about 2.2M user instructions
  and 1,036 page faults beyond startup, against 1.6–1.8M instructions and 282 faults for LuaJIT and
  10.2M instructions and 529 faults for lua5.5. Over 400 runs in a shell loop (user and system time of
  the children, from bash's `times`), the `jit` setup takes 1.3–1.4 ms user and 2.0–2.1 ms system time
  per run, against 0.3 ms and 0.7 ms for startup alone. LuaJIT's setup takes 0.6 ms user and
  0.9–1.0 ms system time.
- The faults match the array sizes. `Table::resize` grows the 16-byte slots through powers of two
  into fresh allocations; above glibc's 128 KiB `mmap` threshold each step maps new pages (256 KiB,
  512 KiB, 1 MiB and 2 MiB alone are 960 pages). Lua 5.5.1's 9-byte slots need 540 pages along the
  same path, and LuaJIT's 8-byte slots 256 pages for the final array.
- **The loops are user time.** `jit`'s loops run 1.8–2.4 user cycles per element (`array_read` 35.7M
  cycles for 15.0M elements, `array_write` 27.5M for 15.1M, `array_rmw` 23.8M for 10.1M), and add no
  page faults after setup.

### Top symbols (`--callgrind` and `--perf`, `jit`)

Setup phase of `array_write_setup` (callgrind, 4.43M instructions in total, inclusive costs; the
other two setups differ by under 1%):

| Cost centre | Instructions | Share |
|---|---:|---:|
| Table growth: `op_settable_slow` → `Table::fast_set_int_fallback` → `Table::insert_absent` (17 growth steps) | 1.74M | 39% |
| of which `Table::resize` (42 calls) | 1.36M | 31% |
| of which `memcpy` of the old slots | 1.17M | 26% |
| Incremental collector: three `Heap::step`s from `State::check_gc`, mostly `Table::trace` over the growing array | 1.19M | 27% |
| Fill kernel: `exec_const_fill` (`exec_affine_fill` for `a[i] = i`), 31 batches | 0.50M | 11% |
| Dynamic loader, library opening, compiling the script | the rest | ≈ 23% |

`perf record` cannot sample a single 3.6 ms setup run usefully (5 samples). Aggregated over 200 runs
(`perf record -F 20000` of a shell loop), 36% of `jit`'s user-cycle samples in the setup are
attributed to kernel addresses (`[k]`, around the page faults), followed by `Table::trace` (12%),
the fill kernel (7%), `Table::insert_absent` (6%) and `Table::resize` (5%).

Whole workloads (callgrind self cost):

| Workload | Instructions | Top symbol |
|---|---:|---|
| `array_read` | 67.4M | `exec_read_sum` 60.3M (89%), 4.0 instructions per element |
| `array_write` | 86.9M | `exec_affine_fill` 78.8M with its inlined slice and integer helpers (91%), 5.3 per element |
| `array_rmw` | 52.2M | `exec_affine_rmw` 45.0M (86%), 4.5 per element |

The `default` build spends the same 1.74M instructions on growth, 1.19M on the collector and 1.17M
on `memcpy` in its setup (23.4–24.2M instructions), and the rest in the interpreter
(`op_settable_slow`, `op_forloop`, `op_settable`); its whole workloads run 1.15–1.17× lua5.5's
instructions.

## Nested-loop folding and array growth (#130)

[The profile above](#profile-of-the-array-workloads-130) showed that `jit` already ran the loops of
`array_read`, `array_write` and `array_rmw` faster than LuaJIT, but reached them 1.8 ms later, and
that only about 20 of the 100–150 passes fit the time left under the 50% gate. Two changes close
the gap: #139 folds the repeated passes of a nested loop into one, and #140 makes building the
100,000-element table cheaper. Together they bring the three workloads to 17–32% of LuaJIT's time,
and every no-regression gate still holds ([summary](#gates-of-130)).

### Folding rules (#139)

All three workloads repeat one inner array loop in an outer numeric `for`. `luac5.5 -l` of
`array_write`'s nested loop:

```text
11  LOADI     2 1       ; outer: r = 1,
12  LOADI     3 150     ;        150,
13  LOADI     4 1       ;        step 1
14  FORPREP   2 8
15  LOADI     5 1       ; setup of the inner loop: i = 1,
16  MOVE      6 0       ;                          n,
17  LOADI     7 1       ;                          step 1
18  FORPREP   5 3
19  ADD       8 7 4     ; a[i] = i + r
20  MMBIN     7 4 6
21  SETTABLE  1 7 8
22  FORLOOP   5 4       ; inner backedge
23  FORLOOP   2 9       ; outer backedge
```

`vm/hotloop/nested.rs` recognizes an integer numeric `for` (the outer loop) whose body is exactly:

1. a *setup* of `LOADI`, integer `LOADK` and `MOVE` from registers the outer loop never writes, at
   most 8 instructions. It loads the inner loop's start, limit and step, so every pass covers the
   same range;
2. the inner `FORPREP`, an inner body that is one of #123's contiguous plans (`ConstFill`,
   `AffineFill`, `AffineRmw`, `ReadSum`), and the inner `FORLOOP`, directly followed by the outer
   `FORLOOP`.

The outer control variable may be the value or the offset of a fill and the addend of a
read-modify-write, but not a multiplier or the table. The recognizer runs at the outer loop's
*first* backedge instead of after `HOT_THRESHOLD` (64) backedges, because each outer iteration
already ran a whole inner loop. So the first pass runs in the interpreter (its inner loop in #123's
kernel), and at the end of it the kernel runs the remaining `P` passes at once:

| Inner body | Example | What runs | Why the result is exact |
|---|---|---|---|
| Overwrite (`ConstFill`, `AffineFill`) | `a[i] = i + r` | the last pass only | Every pass stores to the same keys, and nothing in the loop reads the table. Without metamethods, hooks or collector steps in between, no earlier pass's store can be observed. |
| Integer read-modify-write (`AffineRmw`) | `a[i] = a[i] * m + r` | one pass with the composed map | Pass `k` maps each element `x -> m * x + c_k`. Lua's integers wrap, so they are the ring `Z / 2^64 Z`, where composing affine maps is exact: the `P` maps compose to one map `x -> A * x + B`. |
| Integer sum (`ReadSum`) | `sum = sum + a[i]` | one summing pass | Every pass adds the same sum `S` to the accumulator; in `Z / 2^64 Z`, adding `S` `P` times is adding `P * S`. |

Floats are never folded: float addition and multiplication are not associative, so composing the
passes could change the rounding.

The kernel leaves the registers as `luaV_execute` does after the outer loop's last `FORLOOP`: both
loops' control blocks as `forprep` and `OP_FORLOOP` leave them, the setup registers, and the
temporaries of the last inner iteration (for a read-modify-write, computed from the composed map
before the last pass).

### Guards

Every guard runs before the first table write. If one fails, the kernel returns `Reject` with
registers and tables untouched, and the interpreter runs the next pass as before; after 64
consecutive rejects the loop is demoted to the negative cache (#125). The guards:

- the outer loop's control registers are integers and at least two passes remain;
- the setup's start, limit and step are integers, the step is +1 or −1, and the range has fewer than
  2^20 elements (`FOLD_MAX_ELEMS`);
- the table is loop-invariant, has no metatable with `__index` (reads) or `__newindex` (writes),
  and the whole range lies in its array part (`1 <= lo <= hi <= #array part`), so no store creates
  a key or hits a hole;
- a fill value is not `nil`; every element a read-modify-write or a sum reads is an integer (checked
  over the whole range first), and multipliers and addends are integers.

Stores of collectable values go through the table's backward write barrier (`luaC_barrierback`), as
in #123. The validation pass, the sum and the composition of the maps check `interrupt` every
`BATCH_LIMIT` (4,096) steps and give up without changes. The commit pass is not interruptible,
because halfway through it the table matches no interpreter state; capping the range at 2^20
elements bounds it at about 1 ms (owner decision on #139). Debug hooks bypass the tier, as for every
other kernel.

`vm/tests/hotloop_nested.rs` compares each shape with `lua5.5`'s output: sums and composed maps
that wrap past `math.maxinteger`, float elements, `nil` holes, numeric strings, `__index` and
`__newindex` metatables, descending and empty ranges, outer steps other than 1, and errors raised in
a later pass. A unit test in `nested.rs` checks the 2^20-element cap, and `vm/tests/hotloop_fuzz.rs`
generates nested loops among its random programs (tier off against tier on).

### Array growth in place (#140)

`Table::resize` used to allocate a new array part, copy the old 16-byte slots, fill the rest with
`nil` and free the old buffer. Above glibc's 128 KiB `mmap` threshold, every doubling mapped and
faulted in fresh pages. Now an array part of at least `REALLOC_MIN_SLOTS` (64) slots grows in place:
the boxed slice becomes a `Vec` again, `try_reserve_exact` extends it (glibc `realloc`, which moves
an `mmap`ped block with `mremap` without copying or faulting the old pages again), and the new
slots are filled with `nil`. A failed reservation puts the untouched buffer back, so `resize` stays
failure-atomic and keeps its `max_growth` check. Smaller arrays are still copied: growing every
interior table of `bench/binarytrees.lua` from one slot to two with `realloc` executed 4.4% more
instructions, because glibc's `realloc` bypasses the tcache. Lua 5.5.1's `resizearray` also copies,
because its split layout moves the values; this follows Lua 5.4's `luaH_resize`.

### Final `bench/jit/` comparison for #130 (32 runs + 200 startup runs, pinned to core 2)

Release builds of `0870d26`: #139's folding and #140's growth, with `master` `5f4cdbf` (#142) merged
in. Same host and commands as [the #121 baseline](#harness-and-environment)
(`--json target/bench-jit/results-141.json`), load average below 1.3. The `jit` at #126 column
repeats [the #126 comparison](#final-benchjit-comparison-32-runs--200-startup-runs-pinned-to-core-2):

| Workload | LuaJIT | PUC-Lua 5.5.1 | `default` | `jit` at #126 | `jit` | `jit` / LuaJIT | `jit` / `default` | 50% gate |
|---|---:|---:|---:|---:|---:|---:|---:|---|
| `sum` | 11.128 ms | 44.202 ms | 54.937 ms | 1.491 ms | **1.432 ms** | **12.9%** | 0.026× | pass |
| `for_int_arith` | 17.106 ms | 83.779 ms | 102.690 ms | 1.544 ms | **1.487 ms** | **8.7%** | 0.014× | pass |
| `for_float_loop` | 11.100 ms | 100.195 ms | 117.772 ms | 1.830 ms | **1.792 ms** | **16.1%** | 0.015× | pass |
| `for_float_series` | 11.139 ms | 144.992 ms | 147.382 ms | 11.865 ms | 11.861 ms | 106.5% | 0.080× | missed (#127) |
| `array_read` | 16.884 ms | 111.303 ms | 132.787 ms | 12.038 ms | **2.848 ms** | **16.9%** | 0.021× | **pass (#130)** |
| `array_write` | 9.458 ms | 127.834 ms | 148.567 ms | 11.115 ms | **2.889 ms** | **30.5%** | 0.019× | **pass (#130)** |
| `array_rmw` | 9.525 ms | 111.658 ms | 128.056 ms | 9.843 ms | **3.019 ms** | **31.7%** | 0.024× | **pass (#130)** |
| `while_loop` | 12.528 ms | 72.840 ms | 76.310 ms | 1.608 ms | **1.538 ms** | **12.3%** | 0.020× | pass |
| `repeat_loop` | 53.334 ms | 183.163 ms | 167.745 ms | 17.447 ms | **17.489 ms** | **32.8%** | 0.104× | pass |
| `for_ipairs` | 13.652 ms | 159.787 ms | 296.117 ms | 5.995 ms | **5.469 ms** | **40.1%** | 0.018× | pass |
| `for_next` | 35.340 ms | 157.644 ms | 260.174 ms | 10.152 ms | **10.368 ms** | **29.3%** | 0.040× | pass |
| `for_pairs` | 16.852 ms | 203.263 ms | 311.691 ms | 14.815 ms | 14.506 ms | 86.1% | 0.047× | missed (#125, #131) |

All three array workloads now meet the 50%-of-LuaJIT gate, with room to spare: `array_read` drops
from 71.1% to 16.9% of LuaJIT, `array_write` from 116.2% to 30.5% and `array_rmw` from 103.0% to
31.7%. Ten of twelve workloads meet the gate; `for_float_series` and `for_pairs` remain the
explained misses of #127 and #125. Outside the array workloads, `jit` moved by −9% to +2%
(`for_ipairs` 5.995 → 5.469 ms, `for_next` 10.152 → 10.368 ms); in executed instructions those
workloads are within 1.002× of the base commit `8bd2182` (below).

Startup (`-e ''`, 200-run median): LuaJIT 0.840 ms, PUC-Lua 0.697 ms, `default` 1.069 ms, `jit`
1.077 ms (**1.008×**, within #119's 1% gate; a separate `sum`-only run measured 1.070 and 1.079 ms,
1.008× again). At #126 the ratio was 1.003×; the `jit` binary is 15,112 bytes larger than then.

Binary size of the `rust-lua` CLI (x86-64 Linux, release):

| Build | Unstripped | Stripped |
|---|---:|---:|
| `default` | 2,057,376 B | 1,804,760 B |
| `jit` | 2,318,192 B (+260,816 B, +12.7%) | 2,054,128 B (+249,368 B, +13.8%) |

### Where the time goes now (32-run medians)

#138's split, repeated on `0870d26` with the same setup-only scripts (temporary copies, as before):

| Workload | Phase | LuaJIT | lua5.5 | `default` | `jit` |
|---|---|---:|---:|---:|---:|
| — | startup (`-e ''`, 200 runs) | 0.840 ms | 0.697 ms | 1.069 ms | 1.077 ms |
| `array_read` | setup (startup + fill) | 1.712 ms | 2.485 ms | 3.852 ms | 2.581 ms |
| | table construction | 0.872 ms | 1.789 ms | 2.783 ms | 1.503 ms |
| | loops | 15.172 ms | 108.818 ms | 128.935 ms | 0.267 ms |
| | **whole workload** | 16.884 ms | 111.303 ms | 132.787 ms | 2.848 ms |
| `array_write` | setup (startup + fill) | 1.680 ms | 2.492 ms | 3.916 ms | 2.550 ms |
| | table construction | 0.840 ms | 1.795 ms | 2.847 ms | 1.472 ms |
| | loops | 7.779 ms | 125.342 ms | 144.651 ms | 0.339 ms |
| | **whole workload** | 9.458 ms | 127.834 ms | 148.567 ms | 2.889 ms |
| `array_rmw` | setup (startup + fill) | 1.687 ms | 2.495 ms | 3.846 ms | 2.589 ms |
| | table construction | 0.847 ms | 1.798 ms | 2.777 ms | 1.512 ms |
| | loops | 7.838 ms | 109.163 ms | 124.210 ms | 0.430 ms |
| | **whole workload** | 9.525 ms | 111.658 ms | 128.056 ms | 3.019 ms |

| Workload | Gate (50% of LuaJIT) | `jit` setup | Loop budget | `jit` loops on `8bd2182` | `jit` loops now |
|---|---:|---:|---:|---:|---:|
| `array_read` | 8.442 ms | 2.581 ms | 5.861 ms | 8.501 ms | **0.267 ms** |
| `array_write` | 4.729 ms | 2.550 ms | 2.180 ms | 7.511 ms | **0.339 ms** |
| `array_rmw` | 4.762 ms | 2.589 ms | 2.173 ms | 6.202 ms | **0.430 ms** |

- **The loops are gone.** Folding leaves the first outer pass (run by #123's kernel once the inner
  loop is hot) and one folded pass: 0.27–0.43 ms, against 6.2–8.5 ms on the base commit. The loops of
  `array_write` and `array_rmw` include their final summing loop.
- **Table construction is 1.0 ms cheaper** (2.53 → 1.50 ms with `jit`, 3.81 → 2.78 ms with
  `default`), from #140's in-place growth. It is still 0.63–0.67 ms more than LuaJIT's.
- **What is left is setup.** Startup (1.08 ms) and table construction (1.5 ms) are 86–91% of each
  `jit` workload. `jit` is still 0.87–0.90 ms behind LuaJIT before the first loop runs; that does
  not matter for the gate any more, but it bounds what further loop work can win.

### Counters (`perf stat -r 20`, means)

Each cell gives user instructions / user cycles / page faults, on `0870d26`:

| Case | LuaJIT | lua5.5 | `default` | `jit` |
|---|---:|---:|---:|---:|
| startup (`-e ''`) | 0.67M / 0.76M / 101 | 0.55M / 0.67M / 80 | 0.97M / 1.13M / 135 | 0.97M / 1.13M / 137 |
| `array_read` setup | 2.49M / 1.85M / 381 | 10.72M / 8.86M / 608 | 22.15M / 13.25M / 684 | 3.18M / 5.34M / 689 |
| `array_read` | 92.55M / 62.28M / 383 | 1,645.77M / 441.52M / 608 | 1,927.22M / 522.72M / 685 | 4.27M / 4.28M / 691 |
| `array_write` setup | 2.29M / 1.76M / 382 | 10.82M / 8.81M / 608 | 22.95M / 11.19M / 684 | 3.20M / 4.08M / 690 |
| `array_write` | 107.98M / 32.49M / 383 | 1,776.77M / 509.16M / 608 | 2,060.73M / 588.55M / 685 | 4.84M / 5.88M / 692 |
| `array_rmw` setup | 2.49M / 1.99M / 381 | 10.72M / 7.71M / 608 | 22.15M / 14.29M / 685 | 3.18M / 4.05M / 689 |
| `array_rmw` | 83.18M / 33.29M / 382 | 1,641.67M / 445.86M / 608 | 1,894.92M / 503.32M / 685 | 5.10M / 4.91M / 691 |

- With `jit`, the loops after setup now execute 1.1M (`array_read`), 1.6M (`array_write`) and 1.9M
  (`array_rmw`) user instructions, against 63.0M, 82.4M and 47.8M on the base commit.
- Setup page faults drop from 1,168–1,174 to 684–689 in both builds (#140), close to lua5.5's 608.
  LuaJIT's 8-byte slots need 382.
- User cycles of processes this short vary by about ±20% between scripts that do the same work (the
  three `jit` setups take 4.05M–5.34M cycles), so the wall-clock medians above are the measure of
  time.

### No-regression gates in executed instructions

#129's method: `perf stat -e instructions:u`, release builds with the string hash seed pinned by the
local `RUST_LUA_SEED` patch to `heap::default_seed` (not committed), median of seeds 1–3. The three
seeds agree to ±0.0007. Base is `8bd2182`, final is `0870d26`.

| Workload | `jit` / `default` (final) | `default` final / base | `jit` final / base | `jit` / `default` (base) |
|---|---:|---:|---:|---:|
| `binarytrees` | 0.9987× | 1.0033× | 1.0024× | 0.9996× |
| `closures` | 1.0078× | 1.0000× | 0.9882× | 1.0198× |
| `compile` | 1.0009× | 1.0000× | 0.9999× | 1.0010× |
| `coroutines` | 1.0089× | 1.0000× | 0.9954× | 1.0136× |
| `fib` | 1.0000× | 1.0000× | 1.0000× | 1.0000× |
| `gc` | 1.0038× | 1.0000× | 0.9968× | 1.0072× |
| `loops` | 0.6035× | 1.0000× | 1.0000× | 0.6035× |
| `methods` | 1.0085× | 1.0000× | 0.9983× | 1.0102× |
| `nbody` | 1.0040× | 1.0000× | 1.0000× | 1.0040× |
| `sort` | 0.9981× | 0.9998× | 1.0004× | 0.9974× |
| `spectralnorm` | 1.0072× | 1.0000× | 0.9905× | 1.0169× |
| `strings` | 1.0015× | 1.0000× | 0.9994× | 1.0021× |
| `tables` | 0.8171× | 1.0000× | 0.9994× | 0.8176× |

Both gates of #130 hold on every `bench/*.lua` workload: `jit` / `default` is at most 1.0089×
(`coroutines`), and the final `default` is at most 1.0033× of the base `default` (`binarytrees`,
the copy that #140 keeps below 64 slots; every other workload is within 1.0000 ± 0.0002). The
closest margins at the base commit, `closures` (1.0198×) and `spectralnorm` (1.0169×), are #142's
work.

| `bench/jit/` workload | `jit` final / base | `default` final / base |
|---|---:|---:|
| `array_read` | **0.0645×** | 1.0000× |
| `array_rmw` | **0.1000×** | 1.0000× |
| `array_write` | **0.0565×** | 1.0000× |
| `for_float_loop` | 1.0006× | 1.0000× |
| `for_float_series` | 1.0000× | 1.0000× |
| `for_int_arith` | 1.0009× | 1.0000× |
| `for_ipairs` | 1.0002× | 1.0000× |
| `for_next` | 0.9998× | 1.0000× |
| `for_pairs` | 1.0005× | 1.0000× |
| `repeat_loop` | 1.0000× | 1.0000× |
| `sum` | 1.0011× | 1.0000× |
| `while_loop` | 1.0016× | 1.0000× |

The nine other `bench/jit/` workloads stay within 1.0016× of the base `jit` build; the array
workloads execute 6–10% of their base instructions.

### Top symbols (`--callgrind`, `jit`)

Callgrind of the `profiling` build of `0870d26` with `jit` (release settings plus debug info).
Setup phase of `array_write_setup`: 3.38M instructions in total, against 4.43M at #138 (inclusive
costs; the other two setups differ by under 1%):

| Cost centre | Instructions | Share | At #138 |
|---|---:|---:|---:|
| Table growth: `Table::fast_set_int_fallback` → `Table::insert_absent` (18 calls) | 0.72M | 21% | 1.74M |
| of which `Table::resize` (42 calls) | 0.34M | 10% | 1.36M |
| of which `memcpy`, almost all inside glibc's `realloc` of blocks below the `mmap` threshold | 0.15M | 4% | 1.17M |
| Incremental collector: `Heap::step` from `State::check_gc`, mostly `Table::trace` over the growing array | 1.19M | 35% | 1.19M |
| Fill kernel `exec_const_fill` | 0.50M | 15% | 0.50M |
| Dynamic loader, library opening, compiling the script | the rest | ≈ 29% | ≈ 23% |

The collector is now the largest single cost of building the table: its three steps trace the
array part as it grows, as in #138.

Whole workloads (`jit`, inclusive):

| Workload | Instructions (at #138) | Loops after setup | Where the loop instructions go |
|---|---:|---:|---|
| `array_read` | 4.45M (67.4M) | 1.09M | first pass `exec_read_sum` 0.40M, then `fold_read_sum` 0.60M for the 149 other passes |
| `array_write` | 5.02M (86.9M) | 1.64M | first pass `exec_affine_fill` 0.53M, `fold_affine_fill` 0.55M (the last pass), final sum `exec_read_sum` 0.40M |
| `array_rmw` | 5.28M (52.2M) | 1.92M | first pass `exec_affine_rmw` 0.45M, `fold_affine_rmw` 0.90M (validation and the composed map), final sum `exec_read_sum` 0.40M |

### Gates of #130

| Gate | Result |
|---|---|
| Each array workload in ≤ 50% of LuaJIT's median (`bench-jit`) | **pass**: `array_read` 16.9%, `array_write` 30.5%, `array_rmw` 31.7% |
| `bench/*.lua`, `jit` / `default` of the final commit ≤ 1.02× in instructions | **pass**: at most 1.0089× (`coroutines`) |
| `bench/*.lua`, final `default` / base `default` ≤ 1.02× in instructions | **pass**: at most 1.0033× (`binarytrees`) |
| The other nine `bench/jit/` workloads ≤ 1.02× of base `jit` in instructions | **pass**: at most 1.0016× (`while_loop`) |
| Startup of `jit` within 1% of `default` (#119) | **pass**: 1.008× |

## Array part behind accessors (#135)

Before #136 can store array slots as a tag byte plus an 8-byte cell (Lua 5.5.1's `getArrTag` /
`getArrVal`), nothing outside `table/` may index the array part as `&[Value]` or keep a `&Value`
into it. The kernels now read through `ArrayView` (`at`, `get`, `range`, `iter`, `quads`,
`chunks`) and write through `ArrayViewMut` inside `Heap::table_array_batch_mut` (`fill`,
`range_mut`, `iter_mut` with `SlotMut`, `quads_mut` with `QuadMut`). The storage is still
`Box<[Value]>`.

- The threaded `GETI`/`GETTABLE` handlers take the value in a closure that stores it into the
  register (`Table::array_get_int_with`). `op_geti`, `op_gettable`, `op_geti_slow` and
  `gettable_slow_inner` disassemble to the same instructions as at the base commit. A first
  version that returned `Option<Value>` added 12 instructions to `op_geti` (a niche test, a split
  16-byte copy and a saved register), and passing `&mut regs[a]` added one address computation.
- `QuadMut::set_ints` first kept the old write pattern: test four integer tags, then rewrite only
  the payloads. LLVM then merged the two branches into a tail that sets up six registers per
  group, and each affine fill pass over 100,000 slots executed 100,000 more instructions
  (`array_write` 1.036×). Storing the four integers whole, tags included, removes the test and
  executes fewer instructions than the base.
- `ArrayView::quads` hands out `[Value; 4]` groups. In `exec_sum_key_val` (`ipairs` summing keys
  and values) they compile to about 1.5 fewer instructions per element than the old 4-tuple of
  slice elements, so `for_ipairs` executes 0.756× of the base.

### No-regression gates in executed instructions

#129's method: `perf stat -e instructions:u`, release builds with the string hash seed pinned by
the local `RUST_LUA_SEED` patch to `heap::default_seed` (not committed), median of seeds 1–3.
Base is `7a16834`, final is `caffb83`. Every workload prints the same output on all four
binaries.

| Workload | `default` final / base | `jit` final / base |
|---|---:|---:|
| `binarytrees` | 0.9977× | 1.0000× |
| `closures` | 1.0000× | 1.0008× |
| `compile` | 1.0000× | 1.0002× |
| `coroutines` | 1.0000× | 1.0000× |
| `fib` | 1.0000× | 1.0000× |
| `gc` | 1.0000× | 0.9997× |
| `loops` | 1.0000× | 1.0000× |
| `methods` | 1.0001× | 0.9972× |
| `nbody` | 0.9995× | 0.9997× |
| `sort` | 1.0000× | 0.9999× |
| `spectralnorm` | 1.0000× | 1.0000× |
| `strings` | 1.0004× | 1.0004× |
| `tables` | 1.0002× | 0.9990× |
| `jit/array_read` | 1.0000× | 0.9707× |
| `jit/array_rmw` | 1.0000× | 0.9755× |
| `jit/array_write` | 1.0000× | 0.9226× |
| `jit/for_float_loop` | 1.0000× | 1.0000× |
| `jit/for_float_series` | 1.0000× | 1.0000× |
| `jit/for_int_arith` | 1.0000× | 1.0000× |
| `jit/for_ipairs` | 1.0000× | 0.7561× |
| `jit/for_next` | 1.0000× | 0.9999× |
| `jit/for_pairs` | 1.0000× | 1.0002× |
| `jit/repeat_loop` | 1.0000× | 1.0000× |
| `jit/sum` | 1.0000× | 1.0000× |
| `jit/while_loop` | 1.0000× | 1.0001× |

Every workload is within 1.0008× of the base in both builds (`closures` with `jit`); the gate is
1.02×.

## Split table array storage (#136)

The default and JIT builds use nine bytes per array slot. A 100,000-integer append grows the array
to 131,072 slots. On x86-64 Linux, `collectgarbage("count")` increased by the following amounts.
Page faults are whole-process medians over 20 runs of the same script (`perf stat -e page-faults`).

| Interpreter | Heap increase (KiB) | Page faults |
|---|---:|---:|
| Lua 5.5.1 | 1,152.051 | 608 |
| Before #136 (default) | 2,048.055 | 682 |
| Split array (default) | 1,152.055 | 463.5 |
| Split array (JIT) | 1,152.427 | 468 |

The table header remains 56 bytes on this target. The memory and fault probe took 100000 as its
first command-line argument.

```lua
collectgarbage("collect")
local before = collectgarbage("count")
local a = {}
for i = 1, tonumber(arg[1]) do a[i] = i end
print(collectgarbage("count") - before, #a)
```

Release builds of `af789b9` (base) and `7defcc6` (split array) used the same compiler and temporary
seed override described in #129. Each entry is the median of the three per-seed ratios for `perf
stat -e instructions:u` (seeds 1, 2 and 3). The acceptance limit is 1.0200× in both columns.

| Workload | Default / base default | JIT / default |
|---|---:|---:|
| `binarytrees` | 1.0037× | 1.0014× |
| `closures` | 0.9990× | 1.0104× |
| `compile` | 1.0001× | 1.0008× |
| `coroutines` | 1.0024× | 1.0117× |
| `fib` | 1.0000× | 1.0000× |
| `gc` | 1.0097× | 1.0086× |
| `loops` | 1.0000× | 0.6035× |
| `methods` | 1.0016× | 1.0097× |
| `nbody` | 1.0095× | 1.0047× |
| `sort` | 1.0007× | 0.9997× |
| `spectralnorm` | 1.0180× | 1.0071× |
| `strings` | 1.0058× | 1.0019× |
| `tables` | 1.0192× | 0.8352× |

## Split array layout (#134)

#135 moved every access to a table's array part behind `ArrayView`/`ArrayViewMut`, and #136
stored each slot as a tag byte plus an eight-byte cell: the cells of an array part first, then
its tags. #137 retunes the `jit` array kernels for that layout. They check types over the tag
bytes and then work on the cells in bulk:

- `tag_run` and `tag_run_rev` (`table/array.rs`) measure the run of tags that pass a test from the
  front or the back. They fold whole 16-byte blocks of tags without an early exit per byte, then
  finish the tail byte by byte.
- `ArrayView::int_prefix` and `int_suffix` return an `IntRun` over the cells of the longest run of
  integer tags. `ReadSum` sums it (`IntRun::sum`) and reads its last value for the loop's final
  state. `int_prefix_mut`/`int_suffix_mut` return an `IntRunMut`, whose `map` rewrites the cells of
  an `AffineRmw` loop in place without touching the tags. `ArrayViewMut::set_int_sequence` writes
  an `AffineFill`/`ConstFill` range by filling the tags with the integer tag and then the cells.
- The generic-`for` array kernels use `non_nil_prefix` (`ipairs` stops at the first `nil`),
  `int_prefix` (value sums over `ipairs`), `IntOrNilRun` (value and key sums over `next`, which
  skips `nil` slots) and `live_key_sum` (key sums over `next`). A `nil` slot's cell may keep a
  stale payload, because clearing a pooled array resets only its tags, so `IntOrNilRun` masks each
  cell by its tag instead of trusting the cell.
- #130's nested folding checks each row with `int_prefix` and sums or rewrites it as one run.

A reading or rewriting kernel measures its run before it touches a cell. It then runs as many
iterations as the run covers and reports that count, and the interpreter resumes at the first
element that fails the check, as before. The writes store only integers, so they need no GC
barrier.

The `General` IR (`execute_kernel`) still reads and writes one element at a time through
`ArrayView::get` and `SlotMut`. Its loop bodies mix table accesses with arithmetic, comparisons and
side exits, and an iteration's index or value may depend on the previous one. A bulk pass would
need the shape that the specialized kernels already match. Each `get` reads one tag byte and one
cell, which is what the layout makes cheap, and a side exit in the middle of the range then costs
no extra scan.

### Instructions (`perf stat -e instructions:u`, median of seeds 1–3)

Release builds of `ba8b76b` (#137's base, after #136) and `7a8d5cd` (#137), with the temporary
seed override of #129.

| Workload (`jit`) | #137 / base |
|---|---:|
| `bench/jit/array_read` | 0.5543× |
| `bench/jit/array_rmw` | 0.5571× |
| `bench/jit/array_write` | 0.5949× |
| `bench/jit/for_ipairs` | 0.0998× |
| `bench/tables` | 0.9547× |

Every other `bench/jit/*.lua` workload stays between 0.9999× and 1.0002× in `jit`, and every
workload stays between 0.9998× and 1.0003× in `default`, which #137 does not change. #134's gate is
at most 1.0200× for `jit` / `default` on `bench/*.lua`:

| Workload | `jit` / `default` before | `jit` / `default` after |
|---|---:|---:|
| `binarytrees` | 1.0053× | 1.0063× |
| `closures` | 1.0078× | 1.0078× |
| `compile` | 1.0012× | 1.0011× |
| `coroutines` | 1.0117× | 1.0117× |
| `fib` | 1.0000× | 1.0000× |
| `gc` | 1.0064× | 1.0050× |
| `loops` | 0.6035× | 0.6035× |
| `methods` | 1.0093× | 1.0093× |
| `nbody` | 1.0047× | 1.0047× |
| `sort` | 0.9997× | 0.9998× |
| `spectralnorm` | 1.0071× | 1.0071× |
| `strings` | 1.0022× | 1.0017× |
| `tables` | 0.8354× | 0.7974× |

### Wall clock (`cargo xtask bench-jit`, 32 runs)

Medians of 32 runs after 4 warm-up rounds, `taskset -c 2`, one `bench-jit` run with all engines
(release `jit` builds):

| Workload | LuaJIT | #134 base (`af789b9`) | #137 base (`ba8b76b`) | #137 (`7a8d5cd`) | #137 / LuaJIT |
|---|---:|---:|---:|---:|---:|
| `array_read` | 17.067 ms | 2.793 ms | 2.488 ms | 2.227 ms | 13.0% |
| `array_rmw` | 9.449 ms | 2.875 ms | 2.571 ms | 2.263 ms | 24.0% |
| `array_write` | 9.457 ms | 2.843 ms | 2.559 ms | 2.265 ms | 24.0% |
| `for_float_loop` | 11.022 ms | 1.603 ms | 1.609 ms | 1.579 ms | 14.3% |
| `for_float_series` | 11.134 ms | 11.788 ms | 11.734 ms | 11.790 ms | 105.9% |
| `for_int_arith` | 17.177 ms | 1.423 ms | 1.397 ms | 1.375 ms | 8.0% |
| `for_ipairs` | 13.678 ms | 5.320 ms | 11.265 ms | 3.137 ms | 22.9% |
| `for_next` | 35.552 ms | 10.252 ms | 10.222 ms | 10.106 ms | 28.4% |
| `for_pairs` | 16.888 ms | 14.853 ms | 14.628 ms | 14.573 ms | 86.3% |
| `repeat_loop` | 53.494 ms | 17.443 ms | 17.410 ms | 17.418 ms | 32.6% |
| `sum` | 11.050 ms | 1.353 ms | 1.352 ms | 1.335 ms | 12.1% |
| `while_loop` | 12.625 ms | 1.471 ms | 1.437 ms | 1.424 ms | 11.3% |

Against #134's base, every workload is faster with #137 except `for_float_series`, a tie (11.790
against 11.788 ms; #137 does not change its instructions). `for_ipairs` had slowed down from
5.320 ms before #135 to 11.265 ms after #136, when its kernel read the split slots one element at a
time. #136's instruction table covered only `bench/*.lua`. #137 sums the integer run in bulk and
runs it in 3.137 ms, 22.9% of LuaJIT.

## Threaded `OP_FORPREP` (#145)

Before #145, `threaded.rs` had no `OP_FORPREP` handler. Every numeric `for` entry, including each
run of an inner loop, left `exec_threaded`, ran `State::op_forprep` and entered the threaded
interpreter again. `nbody` enters 3,000,014 loops. `op_forprep` now prepares a loop whose initial
value, limit and step are all integers, including a loop that is skipped, with the iteration count
from `for_prep_int`, which `State::for_prep` shares. Float loops, a float or non-numeric limit, a
zero step and non-numeric operands still bail to `State::op_forprep`. With `jit` the handler leaves
`backedge_trap` alone (the reasoning is in `docs/vm.md`, "Direct-threaded release interpreter").

### Instructions (`perf stat -e instructions:u`, median of seeds 1–3)

Release builds of `ba8b76b` (base) and `6ca4da9` (#145), with the temporary seed override of #129:

| Workload | Default: base → #145 | Default | `jit` |
|---|---:|---:|---:|
| `nbody` | 16,601,052,658 → 15,870,549,246 | 0.9560× | 0.9555× |
| `spectralnorm` | 21,726,764,937 → 21,718,881,755 | 0.9996× | 0.9996× |

Every other `bench/*.lua` and `bench/jit/*.lua` workload stays between 0.9992× and 1.0015× in both
builds (`gc` in `default` is the 1.0015×). `jit` / `default` stays at most 1.0117× (`coroutines`).
`nbody` saves about 243 instructions per loop entry, more than the issue's estimate of 180 from a
`while` comparison (540M in all). The drop is 4.4%, short of the issue's 5% gate, which assumed
more than the 3.3% that estimate implied.

### Wall clock

`cargo xtask bench-jit` (64 runs, `taskset -c 2`) ran `bench/jit/for_next` 4.2% and `for_ipairs`
4.9% slower than `ba8b76b` (10.571 against 10.145 ms, 11.908 against 11.356 ms). Their instructions
are the same, but frontend stalls (`idq_uops_not_delivered.core`) rose from 28.4M to 42.1M on
`for_next`. The hot-loop kernels keep their size but move 16 bytes modulo 64 in this build.
Built with `-C llvm-args=-align-all-functions=6` (64-byte function alignment), the two take 10.091
and 11.659 ms (`ba8b76b`: 10.208 and 11.656 ms). In a full aligned run no `bench/jit/` workload is
more than 0.5% slower (`for_ipairs`).

## Setup memory of `for_pairs` (#131)

`for_pairs` builds a 20,000-entry string-keyed table (`t["k" .. i] = i`) and then sums it 200
times. The `pairs` kernel (#125) traverses faster than LuaJIT. The setup runs in the interpreter
and takes longer than the whole 50%-of-LuaJIT budget.

### Profile per phase

Release `jit` build of `ba8b76b`, `taskset -c 2 perf stat -r 30`. "Setup" is the workload with the
outer loop count set to 0, and "start" is `-e ''`.

| | rust-lua `jit` | LuaJIT | Lua 5.5.1 |
|---|---:|---:|---:|
| Start: time / page faults | 1 ms / 136 | <1 ms / 100 | <1 ms / 80 |
| Setup: time | 10–12 ms | 5–6 ms | 9 ms |
| Setup: user cycles / instructions | 25.9M / 43.7M | 17.2M / 21.6M | 31.2M / 54.6M |
| Setup: page faults | 1,700 | 740 | 757 |
| Whole workload: time / instructions | 14 ms / 100.1M | 17 ms / 150.1M | |

rust-lua's setup executes fewer instructions and user cycles than Lua 5.5.1's, but it takes longer.
The difference is kernel time for page faults. Setting the key count to 0, 5,000 and 20,000 shows
how the faults grow with the table (`perf stat -e page-faults`, medians of 10 runs):

| Keys | 0 | 5,000 | 20,000 | Per 20,000 keys above 0 |
|---|---:|---:|---:|---:|
| rust-lua `jit` (`ba8b76b`) | 141 | 522 | 1,647 | 1,506 |
| rust-lua `jit` (#131) | 141 | 393 | 1,236 | 1,095 |
| Lua 5.5.1 | 88 | 230 | 757 | 669 |
| LuaJIT | 107 | 259 | 740 | 633 |

`perf record -e page-faults` cannot open sampling events on the measurement machine
(`perf_event_paranoid` 2). An allocation trace (`valgrind --tool=dhat`, `profiling` build of the
setup) attributes the memory instead. These are bytes allocated over the run, with the largest
block at once:

| Allocation | Total | Largest block |
|---|---:|---:|
| String arena slots (`Arena<LuaString>`, doubling `Vec`) | 4,096 KiB in 14 blocks | 2,048 KiB |
| Intern table (`heap/strings.rs`) | 2,720 KiB in 4 blocks | 2,560 KiB (old and new table) |
| Hash part (`Table::resize`, 32-byte `Node`) | 2,048 KiB in 16 blocks | 1,536 KiB (old and new nodes) |
| Gray worklist (`Heap::mark_roots`) | 1,440 KiB in 46 blocks | small |

### Intern table growth

The intern table grew when an insert would fill more than half of it, and rebuilt the table at
most a quarter full. An insert past half then needs more than twice the slots, so the table
quadrupled each time: 20,400 strings (with the standard library's) ended in 131,072 16-byte
slots, 2 MiB at 15.6% load, and the last growth held the old 512 KiB and the new 2 MiB at once.
Lua 5.5.1's `stringtable` is 32,768 eight-byte pointers here (256 KiB).

#131 lets the table fill to 3/4 before it grows and still rebuilds it at most a quarter full. It
grows as often as before, fourfold each time, and the same strings take 32,768 slots (512 KiB).
Linear probing at a load of 3/4 takes about 8.5 probes per miss at worst, and each probe compares
the 32-bit hash stored in the slot before it touches a string. Setup page faults drop from 1,700
to 1,237, and the whole workload's from 1,752 to 1,238. Two variants that doubled the table
instead did less well. A limit of 1/2 gave 1,552 faults and a limit of 3/4 gave 1,348, and both
ran about 1% more setup instructions for the extra rebuilds. The chosen rule runs 1.5% fewer.

### Gray worklist

`restart_collection` replaces both gray worklists with empty ones each cycle, so a cycle that
traverses the 20,000-key table grows its worklist again. Keeping the buffers between cycles (up to
65,536 entries) did not change the page faults (1,356 against 1,348 on top of the intern change).
glibc already reuses those pages, so the change was dropped.

### Instructions (`perf stat -e instructions:u`, median of seeds 1–3)

Release builds of `ba8b76b` and `a3535ec` with the temporary seed override of #129. Every
`bench/*.lua` and `bench/jit/*.lua` workload stays between 0.9971× and 1.0040× of the base in both
builds. The largest is `gc` in `default` (1.0040×). `strings` runs 0.9980×/0.9989×
(`default`/`jit`) and `jit/for_pairs` 0.9936× in `jit`.

### Wall clock

`cargo xtask bench-jit` (32 runs, `taskset -c 2`) runs `for_pairs` in 13.657 ms instead of
14.628 ms, 80.9% of LuaJIT's 16.888 ms (gate 8.444 ms). One build of each branch measured with
default code placement made `while_loop` 2.4% and `for_next` 1.4% slower, with unchanged
instructions. Built with `-C llvm-args=-align-all-functions=6` (64-byte function alignment, so
the same code lands at the same offsets), no workload is more than 0.7% slower (`array_write`
2.559 against 2.542 ms), and `for_pairs` takes 13.524 instead of 14.516 ms.

Phases on the same pinned core, with those aligned builds (`perf stat -r 30`; start, setup with
start, and the whole workload):

| | rust-lua `jit` (`ba8b76b`) | rust-lua `jit` (#131) | LuaJIT | Lua 5.5.1 |
|---|---:|---:|---:|---:|
| Start (`-e ''`) | 0.99 ms, 136 faults | 0.93 ms, 136 faults | 0.71 ms, 100 faults | 0.58 ms, 79 faults |
| Setup | 10.48 ms, 27.1M cycles, 1,751 faults | 8.96 ms, 24.7M cycles, 1,237 faults | 5.79 ms, 16.4M cycles, 740 faults | 10.38 ms, 34.9M cycles, 757 faults |
| Whole workload | 15.20 ms | 13.78 ms | 17.43 ms | 204.38 ms |

### What blocks the 50% gate

Half of LuaJIT's whole run is 8.72 ms in this table. rust-lua's setup alone takes 8.96 ms, and its
traversal (whole minus setup) adds 4.82 ms, against LuaJIT's 11.64 ms. Even a setup as fast as
LuaJIT's would leave the run at about 10.6 ms. Meeting the gate would need a setup of about 3.9 ms,
startup included: two thirds of LuaJIT's, and well under half of Lua 5.5.1's.

The setup's remaining page faults beyond Lua 5.5.1's are structural:

- A short string takes a 56-byte `LuaString` in an arena slot. Lua 5.5.1 allocates a ~24-byte
  `TString` header plus the bytes. The 20,000-key table grows `collectgarbage("count")` by
  2,224 KiB, against 1,617 KiB in Lua 5.5.1 (the 32,768 32-byte nodes are the same in both).
- The intern table holds a 32-bit hash and a 64-bit handle per slot (16 bytes) and is not counted
  in `collectgarbage("count")`. Lua 5.5.1's holds 8-byte pointers.

Shrinking either changes every string access, and the user cycles would still need to fall below
LuaJIT's. The gate cannot be met without changing the workload, which is out of scope for #131. The
owner decides.

## Loops inside coroutines (#118)

The threaded interpreter needs a 256-slot register window above a frame's base. The main thread, and
any stack that already has 64 slots, grows to it on the first fast-path step. A fresh coroutine's
stack is smaller, so before #118 its loops stayed in the switch interpreter and never reached the
`jit` backedge trap. A coroutine now grows the window after its frames took 64 backward jumps in
the switch interpreter (`grow_window_at_backjump`); docs/vm.md has the rule and its memory cost.

### Wall clock

Built with `-C llvm-args=-align-all-functions=6` (both sides), because the unaligned builds differ
by up to 40% on `loop.lua` with `jit` with identical instructions (0.150 s against 0.210 s for
master, #146). `taskset -c 2`, interleaved, median of 9, seconds. The `_co` variants run the same
script inside `coroutine.wrap(function(...) … end)()`.

| Workload | master | master + `jit` | #118 | #118 + `jit` | lua5.5 |
|---|---:|---:|---:|---:|---:|
| `loop` (30M `s = s + i % 7`) | 0.367 | 0.210 | 0.365 | 0.216 | 0.463 |
| `loop_co` | 0.775 | 0.800 | 0.378 | 0.208 | 0.448 |
| `str` (400k `string.format`, `table.concat`, `gmatch`) | 0.319 | 0.315 | 0.320 | 0.312 | 0.393 |
| `str_co` | 0.362 | 0.365 | 0.343 | 0.347 | 0.396 |
| `fib` (`fib(31)`) | 0.111 | 0.116 | 0.116 | 0.118 | 0.090 |
| `fib_co` | 0.113 | 0.113 | 0.114 | 0.115 | 0.096 |
| `bench/coroutines.lua` | 0.691 | 0.707 | 0.696 | 0.704 | 0.552 |
| `bench/coroutine_loops.lua` | 1.157 | 1.177 | 0.718 | 0.582 | 0.837 |
| `bench/jit/co_for_loop.lua` | 0.820 | 0.789 | 0.362 | 0.209 | 0.445 |

Inside a coroutine, the loop takes 1.04× the main-thread time (0.96× with `jit`) and the string
workload 1.07×, against 2.11× and 1.13× before.

### Instructions (`perf stat -e instructions:u`, median of seeds 1–3)

Every `bench/*.lua` and `bench/jit/*.lua` workload stays within 1.0010× of master in both builds.
The new workloads: `coroutine_loops` 0.518× (0.335× with `jit`), `co_for_loop` 0.419× (0.189×).

### What remains of the string workload's gap

With a fixed seed, `str_co` runs 2.5% more instructions than `str`, all of them in the collector:
in generational mode (the CLI's default, as in `lua.c`) a script inside a coroutine takes more
collector steps for the same allocations (77 against 58 for 40,000 `string.format` calls; master:
66 against 58), while the heap size it reports is the same. In incremental mode the difference is
0.6%; Lua 5.5.1 shows none in either mode. This is a pacing difference of the generational
collector, not of the interpreter.

## Function alignment of benchmark builds (#146)

`cargo xtask bench` (every mode) and `cargo xtask bench-jit` build rust-lua with
`-C llvm-args=-align-all-functions=6` appended to `RUSTFLAGS`: every function starts on a 64-byte
boundary. The build goes to `target/align-64/`, so ordinary release artifacts stay. `--align
<bytes>` picks another power of two, and `--no-align` builds as before. Both reports record the
alignment (`function_alignment`), and `cargo xtask bench-chart` refuses to draw reports with
different alignments. The published `release` binary is not aligned (#121's decision).

**Why.** A change elsewhere in the binary moves the hot functions by a few bytes. When a hot loop
then crosses a 64-byte line or a decoder window differently, its time changes by several percent
with the same instructions (#144's `for_next` above).

**Measurement** (2026-12-10). Default release builds (as `bench-jit` builds them) of master
`ba8b76b`, `9acc3c0` (#144) and `6ca4da9` (#145), unaligned and with 32- and 64-byte alignment;
`bench-jit --runs 64` on core 2, all builds in one run (interleaved). Largest difference from
`ba8b76b` over the `bench/jit/` workloads:

| Alignment | #144 | #145 | Worst workload | `rust-lua` size |
|---|---:|---:|---|---:|
| none | 14.2% | — | `for_int_arith` 1.142, `array_write` 1.113 | 2,044,776 B |
| 32 bytes | 2.4% | 5.6% | `co_for_loop` 1.056 (#145) | 2,061,168 B (+0.8%) |
| 64 bytes | 2.0% | 1.9% | `for_int_arith` 0.980 / 1.017 | 2,092,176 B (+2.3%) |
| 64 bytes, loops at 32 | 2.8% | 4.8% | `for_pairs` 1.048 (#145) | 2,111,824 B (+3.3%) |

A second run of the seven worst workloads put the 64-byte builds within 0.3% on `for_int_arith`,
`array_rmw` and `for_float_loop`, but `for_pairs` (0.965) and `sum` (1.011) moved by 2–3% between
the two runs: that remainder is run-to-run variation, not placement. Loop alignment
(`-align-loops=32`) made the differences larger.

`bench/*.lua`, `ba8b76b` against `9acc3c0`, 11 interleaved runs, median:

| Workload | unaligned | 64 bytes | Instructions |
|---|---:|---:|---|
| `loops` | 1.140 | 0.996 | equal |
| `fib` | 1.074 | 1.020 | equal |
| `binarytrees` | 0.944 | 1.020 | equal |
| `closures` | 0.933 | 0.968 | #144 runs 1.8% fewer |
| `tables` | 1.020 | 0.965 | equal |
| all 12 workloads (`compile` skipped) | worst 14.0% | worst 3.5% | |

**Decision.** 64 bytes is the default: 32 bytes still left 5.6%. The issue's 1% target was not
reached; the owner accepted 64-byte alignment with a residual of up to about 3.5% (2026-12-10).
A wall-clock difference of a few percent is therefore still no evidence by itself: gates keep
checking fixed-seed instructions (#129's method) next to timings.

**Charts against a release without `--align`.** An older xtask passes the environment's
`RUSTFLAGS` and `CARGO_TARGET_DIR` to its build, so the release worktree is built aligned with
`RUSTFLAGS="-C llvm-args=-align-all-functions=6" CARGO_TARGET_DIR=<dir>/target/align-64 cargo
xtask bench`. Its report records no alignment, so `cargo xtask bench-chart` gets
`--previous-alignment 64` (AGENTS.md).


## Kernels that stall at metamethods (#158)

A compiled kernel commits whole iterations. When its loop body reaches something it cannot run, such
as a metamethod, it stops before completing one and returns `ExecOutcome::Continue`, and the
interpreter runs the iteration. `on_backedge_with_env` used to treat every `Continue` as success:
it reset the entry's reject count, so `REJECT_LIMIT` never applied, and the kernel ran again at the
next backedge. For `acc = acc + v` with a Lua `__add`, callgrind showed `execute_kernel_with_env`
999,936 times for 1M iterations, about 430 instructions each (`on_backedge_with_env` 196,
`LoopKernel::heap_bytes` 116, `execute_kernel_with_env` 50, `op_backedge_slow` 43,
`backedge_slow_inner` 24).

- **Stalls.** `run_kernel` reports a `Continue` that completed no iteration. A kernel that completes
  one advances the loop's control registers (`A..A+3` of `OP_FORLOOP` or `OP_TFORLOOP`); for a
  backward `OP_JMP`, which has none, the frame's first 32 registers stand in (a larger frame is
  never reported). Registers are compared bit for bit (`same_values`). A numeric loop with fewer
  than `STALL_MIN_LEFT` (4) iterations left never stalls, because kernels leave the last
  iterations to the interpreter (`exec_for_int` never runs the final one). A loop whose only
  progress is in tables reads as stalled and backs off for a while.
- **Back-off.** Stalls count with entry rejects. After `REJECT_LIMIT` (64) in a row, a streak with
  a stall demotes the loop as a reject does (`demote_rejected`), but marks it `retry`, raises its
  back-off level and sets the prototype's `retry_in` to `RETRY_BASE << level` (16, doubling up to
  `16 << 10`). Without a stall, the loop stays negative for good, as before.
- **Retry.** A loop marked `retry` takes no fast negative skip, so each later run reaches the
  negative cache in `on_backedge_with_env` once (a sealed loop then silences the trap for the rest
  of the run, as any negative loop does) and counts down `retry_in`. At zero, `tick_retry` resets
  the marked entries to `LoopState::Counting` and clears `all_negative`: the loop compiles again
  after `HOT_THRESHOLD` backedges and keeps its kernel if its runs complete iterations, which
  resets its count and level. The first attempt counted numeric `for` exits in `exit_trap_flag`
  instead, but that check in `op_forloop`'s exit path cost the handler 12 instructions per
  iteration.
- **Kernel bytes.** `LoopTable::kernel_bytes` keeps the compiled kernels' size, updated where a
  kernel is stored or dropped, so `LoopTable::heap_bytes`, which `on_backedge_with_env` reads on
  every call, no longer sums every kernel.

### Instructions (`perf stat -e instructions:u`, fixed seed)

`jit` build against the default build, minus an empty script, 1M iterations:

| Loop | master `e9c1198` | #158 |
|---|---:|---:|
| `sum = sum + defaults[i]` with a Lua `__index` | 1.97× | 1.013× |
| `acc = acc + v` with a Lua `__add` | 1.20× | 1.003× |
| `if a < b then` with a Lua `__lt` (no kernel) | 1.010× | 1.010× |
| `bench/callbacks.lua` | 1.19× | 1.013× |

The remaining 13 instructions per iteration of the `__index` loop are in `exec_threaded` and
`State::call`, the `jit` build's cost on every call from Rust into Lua (#160). Against master
(#129's gate): no workload above 1.003× in either build (`binarytrees` with `jit`). With `jit`, `tables` runs
0.80×, `jit/for_next` 0.84×, `callbacks` 0.85× and `jit/sum` 0.93×. The loops of `tables` and
`jit/for_next` stalled as well: their `exec_general` kernels ran at every backedge without
completing an iteration (`tables`: 455M instructions in `exec_general`, `on_backedge_with_env`,
`LoopKernel::heap_bytes` and `execute_kernel_with_env` are gone).

### Wall clock

`cargo xtask bench-jit`, 32 runs, master `e9c1198` and #158 timed as engines of one run, both
aligned to 64 bytes: every `bench/jit` workload within 0.7% of master except `for_next`, 10.47 →
8.89 ms (0.85×). README benchmarks with `jit` against Lua 5.5.1: `callbacks` 1.68× → 1.42×,
`tables` 0.72× → 0.60×; geometric mean 0.95× → 0.93×.

## General-only array loops stay in the interpreter (#157)

A numeric `for` loop over table array parts with no specialized plan (`FastPlan::GeneralOnly`) used
to compile to the general IR of `hotloop::array::exec_general`. Since the threaded interpreter got
faster (#145, #149, #152), the general IR runs every measured shape slower than the interpreter.
Fixed seed, instructions per element, master `261cb8e`:

| Loop body | Lua 5.5.1 | default | `jit` before | `jit` #157 |
|---|---:|---:|---:|---:|
| `t[i] = (i * 7919) % 300007` into a new table (`bench/sort.lua:4`) | 178 | 215 | 240 | 216 |
| `s = s + t[i] * 2` | 145 | 181 | 187 | 183 |
| `t[i] = (t[i - 1] + t[i]) % 1000003` | 287 | 365 | 402 | 366 |
| `b[i] = a[i] * 3 + 1` | 194 | 250 | 281 | 251 |
| `local v = t[i] if v > 10 then s = s + v end` (no kernel) | 150 | 177 | 179 | 179 |
| `t[i] = t[i] ~ r; n = n + #t` | 293 | 368 | 405 | 370 |

What the `jit` #157 column keeps above the default build (1-2 instructions) is the `jit` build's trap
cost (#160).

- **Snapshot.** `exec_general` copied all its slots at the start of every iteration
  (`saved[..n_slots].copy_from_slice`, one `memcpy` call per element), so that a side exit could
  undo a partial iteration. `ArrayKernel::restore` now lists only the slots an op writes before the
  last op that can fail; slots written by that op or later, and slots no op writes, never change in
  a failed iteration. On the fill this took 240 to 237 instructions per element, not the 14 that the
  `memcpy` itself cost.
- **Dispatch.** The rest is the IR's structure: callgrind puts about 13 instructions per op in the
  `for &op in &kernel.ops` loop and its `match`, and about 26 per store in `Heap::table_set_array_slot` (the
  handle's generation check and the array access). An integer fast path for ops with an immediate operand (`BinRI`)
  changed nothing (238), because the compiler already resolved the operand types.
- **Rule.** `array::recognize` and `nested::recognize` (an inner loop folded into its outer loop,
  #139) no longer compile a loop whose plan is `FastPlan::GeneralOnly`; the loop falls through to the
  other recognizers or turns negative. `exec_general` stays as the fallback of `ReadSum`,
  `AffineFill` and `AffineRmw` when a guard they check per batch fails or `step` is not +/- 1, and
  for `AffineFill`'s last iteration when it writes a temporary. Unit tests build general-only kernels
  with `recognize_kernel` to keep it covered.

### Instructions (`perf stat -e instructions:u`, fixed seed)

Against master (#129's gate): no workload above 1.0004× in either build. With `jit`, `tables` runs
0.983× and `sort.lua` 0.997×. Against the default build, `sort.lua` runs 1.008× with `jit`: all of
it in `State::call` (72M instructions for its 300,000 comparator calls), the `jit` build's cost on
every call from Rust into Lua, which #160 removes.

### Wall clock

`cargo xtask bench-jit`, 32 runs, master `261cb8e` and #157 timed as engines of one run, both aligned
to 64 bytes: no `bench/jit` workload slower than master (worst 1.001×, `for_float_series`), none of
them compiles a general-only loop. README benchmarks: geometric mean 0.98× (default) and 0.93×
(`jit`) of Lua 5.5.1, as with #158. `nbody` ran about 4% slower in both builds with identical
instructions, and the default build's code did not change: run-to-run noise.

## Removing `jit` overhead on code without hot loops (#160)

Measured on top of #162 (`14341e1`), workloads that never run a compiled hot loop executed more
instructions with `--features jit` than in the default build: `coroutines` 1.0249×, `closures`
1.0152×, `callbacks` 1.0128×, `sort` 1.0079×, `spectralnorm` 1.0078×, `methods` 1.0036×.

### Causes found (callgrind diff, `jit` vs `default`)

1. **`coroutines` (+2.49%).** Three separate costs:
   - `op_tforloop` called `ProtoLoopCache::should_skip` (which ran `check_negative_skip` with
     `NO_SKIP`, `sealed` bit extraction, `in_sealed` write and `all_negative` check, plus a
     callee-saved `%rbx` push/pop) on every generic `for` iteration (+18 instructions/iter).
   - `exec_threaded` (called on every flat coroutine switch from `run_threaded_direct`) computed
     `all_negative | in_sealed`, which spilled `%rbp` and added an extra load, OR, branch and
     unconditional jump per switch.
   - `ProtoLoopCache::classify_backedges` was `#[inline]` inside `load_frame` (inlined into
     `execute_from`), bloating `execute_from` and adding register spills on flat switches.
2. **`closures` (+1.52%).** `op_call_other` (and `op_tailcall_slow`/`finish_return_miss`) bailed
   out of `exec_threaded` when `slot_empty || (misses & 63) == 0`. Because `cache_misses` resets to
   `0` on every `exec_threaded` entry and minor collections clear `closure_cache`, ephemeral
   closures created in a loop bailed on nearly every iteration; `execute_from` restarted
   `exec_threaded` in the unpolled callee with `HOTLOOP_WATCH`, leaving the caller's negative
   `OP_FORLOOP` to hit `op_forloop_int_trap` ~1M times (+32M instructions).
3. **`sort` (+0.79%) and `callbacks` (+1.28%).** `State::call` (`exec_threaded_fresh`) computed
   `all_negative | in_sealed` on every Rust-to-Lua call (~5 extra instructions/call).
4. **`spectralnorm` (+0.78%) and `closures` (remaining).** Every cross-prototype call/return
   checks `ProtoLoopCache::rearms_trap()` in `op_call_other` (+2 instructions: `cmpb $2` + `je`)
   and `finish_return_other_caller` (+3 instructions: load `s.cur_data`, `cmpb $2` + `je`).

### Changes

- **`ProtoLoopCache` (`vm/hotloop/mod.rs`)**:
  - Merged `all_negative` and `in_sealed` into a single `quiet: Cell<u8>` bitfield (plus
    `QUIET_UNPOLLED` for `fresh_trap_flag`), keeping `trap_backedges` in its own byte so
    `rearms_trap` stays a single `cmpb $2`.
  - Added `entry_trap_flag` (used by `exec_threaded`) with `&HOTLOOP_WATCH` behind a `#[cold]
    #[inline(never)]` helper so quiet prototypes fall straight through to `ctx.interrupt` without
    spilling `%rbp` or taking an extra jump; added `fresh_trap_flag` for `exec_threaded_fresh`.
  - Added `skip_tfor` (`self.skip[TFor].get() == (loop_start << 1)`), eliminating the `NO_SKIP`,
    `sealed`, and `all_negative` checks and `%rbx` save/restore from `op_tforloop`.
  - Split `classify_backedges` into an inline `TRAP_UNKNOWN` check plus a `#[cold] #[inline(never)]`
    `classify_backedges_slow` scan so `execute_from` does not inline the loop.
- **`threaded.rs`**:
  - Fixed the `cache_misses` bail condition in `op_call_other`, `op_tailcall_slow` and
    `finish_return_miss` from `slot_empty || (misses & 63) == 0` to `(misses & 63) == 63` (matching
    `op_pcall`), so uncached closures whose prototype is in `proto_cache` stay inside
    `exec_threaded` instead of bailing on every GC-cleared slot or first miss.
  - Split `op_call_other`'s cache-miss path into `#[inline(never)] op_call_other_miss`, reducing
    callee-saved pushes on the cache-hit path from 6 to 4 in both builds.

### Fixed-seed instructions (`perf stat -e instructions:u`, median of seeds 1–3)

Base `14341e1` vs `#160`:

| Workload | `jit`/`def` before | `jit`/`def` after | `def`/base | `jit`/base |
|---|---:|---:|---:|---:|
| `binarytrees` | 0.9987× | 0.9971× | 1.0000× | 0.9984× |
| `callbacks` | 1.0128× | 1.0094× | 1.0001× | 0.9967× |
| `closures` | 1.0152× | 1.0085× | 0.9520× | 0.9458× |
| `compile` | 0.9967× | 0.9964× | 1.0000× | 0.9997× |
| `coroutine_loops` | 0.7008× | 0.6988× | 0.9996× | 0.9967× |
| `coroutines` | 1.0249× | **1.0046×** | 1.0000× | 0.9802× |
| `fib` | 1.0000× | 1.0000× | 1.0000× | 1.0000× |
| `gc` | 1.0012× | 0.9982× | 1.0000× | 0.9969× |
| `loops` | 0.6252× | 0.6252× | 1.0000× | 1.0000× |
| `methods` | 1.0036× | **1.0029×** | 0.9992× | 0.9985× |
| `nbody` | 1.0023× | 1.0028× | 0.9999× | 1.0003× |
| `sort` | 1.0079× | 1.0061× | 0.9996× | 0.9978× |
| `spectralnorm` | 1.0078× | 1.0078× | 0.9948× | 0.9949× |
| `strings` | 1.0019× | 1.0001× | 0.9997× | 0.9979× |
| `tables` | 0.6634× | 0.6607× | 0.9999× | 0.9959× |

All 13 `bench/jit/*.lua` workloads stay between `0.9983×` and `1.0017×` of base in `jit` and
`1.0000×` in `default`, and `cargo xtask bench-jit` shows no wall-clock regression.

### What remains

`coroutines` (`1.0046×`) and `methods` (`1.0029×`) meet the `<= 1.005×` target; `sort` (`1.0061×`),
`spectralnorm` (`1.0078×`), and `closures` (`1.0085×`) remain above `1.005×` despite both builds
getting faster on `closures` (−4.8%/−5.4%) and `spectralnorm` (−0.5%):

- In `spectralnorm` and `closures`, the entire remaining delta is the 5-instruction `rearms_trap()`
  check across prototype switches (`op_call_other` +2 instructions, `finish_return_other_caller` +3
  instructions). Skipping either check breaks hot-loop detection when a quiet polled callee returns
  to an unquiet caller or when an unpolled caller enters a callee with a `while` loop, and moving
  the check into `OP_FORLOOP`/`OP_JMP` would add loads to every tight loop iteration.
- In `sort`, the remaining delta is the 3-instruction branchless `fresh_trap_flag` select (`cmpb` +
  `lea` + `cmovne`) inside `State::call` for each comparator invocation; moving `&HOTLOOP_WATCH`
  behind a `#[cold]` function call there forced register spills in `State::call` (`1.0076×`).
- Removing the live `i` operand from `op_forloop_int_trap` saved 1 instruction per `OP_FORLOOP`
  iteration (`spectralnorm` `1.0065×`), but reconstructing `i` in `op_forloop_int_trap` added
  ~107k instructions (+4.1%) to `bench/jit/sum.lua` and was not kept.
