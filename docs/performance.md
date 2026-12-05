# Performance analysis

Why rust-lua 1.0.0 is slower than the reference Lua 5.5.1, workload by workload, and what to do
about it. This is the report of #75 for the investigation #72. It changes no code: every
optimization it finds is a follow-up issue, listed under [Opportunities](#opportunities).
None of them needs `unsafe` code or gives up the generational handles (a stale handle still gives
`StaleHandle`, never another object).

**Summary.** rust-lua takes **2.6x** the time of the reference (geometric mean over `bench/`) and
executes **2.5x** as many machine instructions. The gap is not one hot spot but a fixed overhead
on every instruction, call and table access, plus a few algorithmic problems in the collector and
the string handling:

- The interpreter loop executes 115–130 machine instructions per Lua instruction on arithmetic and
  call-heavy code, where the reference needs 37–45. Bounds checks (12–14% of all instructions),
  arithmetic through three nested dispatches, a `savedpc` store per instruction and a full frame
  restart on every return make up most of it (#81, #82, #83).
- Table fields with string keys take two arena lookups per access and two full lookups per write
  (`nbody`, the slowest workload at 4.1x, `methods`) (#80).
- Minor collections in generational mode walk the whole heap, not only the young objects
  (`binarytrees`: 26% of the time in the sweep) (#78).
- Every new string is hashed byte by byte, long strings included, and the intern table is rebuilt
  after every collection that frees a string (`strings`: 24% and 13%) (#77, #79).
- Build settings alone are worth about 10%, most of it from `panic = "abort"`; #76 adopted them
  for `[profile.release]` (see [After #76](#after-76)).

## Method

| | |
|---|---|
| Machine | Intel Core i7-6700K (4 cores, 8 threads, 4.0–4.3 GHz), 32 GB RAM, Linux 7.2.14 (Arch) |
| Commit | `master` at `b5a9e05` (rust-lua 1.0.0) plus the tooling of #73 (!42) and #74 (!43); the interpreter code is that of `b5a9e05` |
| Toolchain | rustc 1.99.1, default `[profile.release]` (no LTO, 16 codegen units, `panic = "unwind"`) |
| Reference | `lua5.5` 5.5.1 from the distribution (`/usr/bin/lua5.5`) |
| Tools | `perf` 7.3.1 (`kernel.perf_event_paranoid = 2`), valgrind/callgrind 3.25.1 |

Commands (the tooling is described in the README, section "Benchmarks", and in `docs/vm.md`,
section "Opcode statistics"):

```sh
cargo xtask bench                                  # timing: 5 runs after 1 warm-up, median
cargo xtask bench --callgrind                      # instructions (Ir) of both interpreters
cargo xtask bench --perf                           # perf samples, top lists, folded stacks
cargo xtask bench --memory-limit 268435456         # also time rust-lua with a 256 MiB heap limit
cargo build --release -p rust-lua-cli --features opcode-stats
RUST_LUA_OPCODE_STATS=<workload>.json target/release/rust-lua bench/<workload>.lua   # histogram
```

The machine was not idle while the timing ran (a desktop session, and a CI runner was active part
of the time), so wall-clock numbers vary by about ±5% between runs. The instruction counts of
callgrind do not depend on the load and are the more reliable number for comparisons. `compile`
gets the official test-suite files as arguments, as in `cargo xtask bench`.

## Baseline

Wall-clock time (median of 5 runs) and instructions executed (callgrind, one run). *Lua instr.*
is the number of bytecode instructions the workload executes, from the opcode histogram; both
interpreters run the same bytecode, so *Ir / Lua instr.* is the machine-code cost of one Lua
instruction. For `compile` and `strings` almost all time is spent in the compiler or in library
functions, so that column means little there.

| Workload | Reference | rust-lua | Time ratio | Ir ratio | Lua instr. | Ir / Lua instr. (ref.) | Ir / Lua instr. (rust-lua) |
|---|---:|---:|---:|---:|---:|---:|---:|
| `binarytrees` | 1.054 s | 2.755 s | 2.61x | 1.93x | 93.4 M | 109 | 210 |
| `closures` | 0.390 s | 0.871 s | 2.23x | 2.12x | 61.7 M | 71 | 151 |
| `compile` | 0.625 s | 1.328 s | 2.13x | 2.04x | 0.02 M | – | – |
| `coroutines` | 0.628 s | 1.991 s | 3.17x | 3.16x | 54.3 M | 105 | 333 |
| `fib` | 0.749 s | 1.968 s | 2.63x | 2.83x | 164.2 M | 45 | 128 |
| `gc` | 0.919 s | 1.913 s | 2.08x | 1.74x | 43.0 M | 198 | 343 |
| `loops` | 1.805 s | 4.484 s | 2.48x | 3.23x | 396.3 M | 37 | 119 |
| `methods` | 0.862 s | 2.564 s | 2.97x | 2.56x | 67.0 M | 126 | 322 |
| `nbody` | 1.448 s | 5.945 s | 4.10x | 4.05x | 283.0 M | 47 | 191 |
| `spectralnorm` | 1.209 s | 4.432 s | 3.66x | 3.14x | 435.4 M | 37 | 115 |
| `strings` | 0.637 s | 1.384 s | 2.17x | 2.12x | 3.8 M | – | – |
| `tables` | 0.439 s | 0.988 s | 2.25x | 2.44x | 29.9 M | 117 | 286 |
| **Geometric mean** | | | **2.64x** | **2.54x** | | | |

Instruction counts (Ir):

| Workload | Reference Ir | rust-lua Ir |
|---|---:|---:|
| `binarytrees` | 10,156,340,680 | 19,616,833,152 |
| `closures` | 4,386,134,664 | 9,301,711,068 |
| `compile` | 3,948,669,575 | 8,060,449,060 |
| `coroutines` | 5,722,940,329 | 18,098,601,023 |
| `fib` | 7,421,019,971 | 21,038,062,057 |
| `gc` | 8,499,076,140 | 14,759,028,962 |
| `loops` | 14,543,828,567 | 47,024,292,175 |
| `methods` | 8,411,529,372 | 21,562,832,470 |
| `nbody` | 13,334,216,125 | 54,052,310,567 |
| `spectralnorm` | 15,933,225,075 | 50,049,164,462 |
| `strings` | 4,707,725,426 | 9,998,878,008 |
| `tables` | 3,496,322,841 | 8,544,338,423 |

Where the time ratio is clearly above the Ir ratio (`binarytrees` 2.61x vs 1.93x, `gc`, `methods`,
`spectralnorm`), rust-lua also loses on memory access: cache misses in the collector's sweep, and
data spread over separate arenas and boxes.

## Per workload

*Top functions* are self time from `perf` (`--perf`, percentage of samples). *Opcodes* and *pairs*
are shares of all executed Lua instructions (`opcode-stats`). An arithmetic opcode that succeeds
skips the `MMBIN` after it, so `MMBIN*` appears only where a metamethod or coercion runs.

### `binarytrees` (2.61x)

- Top functions: `State::execute` 38.9%, **`Arena<Table>::sweep_with` from `Heap::sweep_gen`
  25.7%**, `precall` 3.3%, `Table::get_int` 2.4%, `Heap::table_set` 2.1%, `Heap::step` 1.9%.
- Opcodes: `CALL` 13.8%, `RETURN1` 13.8%, `GETI` 13.7%, `GETUPVAL` 13.7%, `NEWTABLE` 6.9%; pairs
  `MOVE→CALL`, `GETI→TEST`, `CALL→GETI`, `CALL→EQI` 6.9% each.
- Explanation: the long-lived tree survives every minor collection, but each minor collection's
  sweep visits every slot of the table arena (`heap/arena.rs:445`), so its cost grows with the
  heap, not with the garbage. The sweep is only about 6% of the instructions but a quarter of the
  time: it is cache-miss bound. The rest is the call path (#83) and dispatch (#82). → **#78**.

### `closures` (2.23x)

- Top functions: `execute` 69.9%, `precall` 7.1%, `upval_get` 1.6%, `poscall` 1.4%, `malloc`/`free`
  about 3%.
- Opcodes: `GETUPVAL` 22.7%, `MOVE` 15.4%, `CALL` 13.8%, `RETURN1` 11.8%, `ADDI` 8.4%, `TAILCALL`
  8.1%.
- Explanation: dominated by calls and upvalue reads. `GETUPVAL` goes through two generation-checked
  heap accesses (closure, then upvalue) plus, for an open upvalue, a comparison with the running
  thread. → **#82**, **#83**.

### `compile` (2.13x)

- Top functions: `Lexer::next_token` 8.3%, **`BTreeMap<KCacheKey, _>::search_tree` 5.2%**,
  `Compiler::expr` 4.1%, `Parser::subexpr` 3.9%, `Compiler::singlevaraux` 3.6%; `malloc`, `free`
  and `memmove` together about 9%.
- Explanation: spread over lexer, parser and code generator; the one clear outlier is the
  compiler's constant cache, a `BTreeMap` where the reference uses a hash table. Allocation is the
  next candidate. → **#85**.

### `coroutines` (3.17x)

- Top functions: `execute` 33.2%, `State::switch_to` 7.0%, `Table::get` 6.0%, `Heap::put_thread`
  5.8%, `precall_rust` 5.5%, `State::resume` 4.2%, `State::unroll` 4.0%, `poscall` 3.6%.
- Opcodes: `MOVE` 26.0%, `CALL` 14.9%, `GETTABUP` 14.4%, `GETFIELD` 14.4% (`coroutine.yield`
  looked up each time), `FORLOOP` 8.8%.
- Explanation: each resume and yield moves whole `Thread` structs into and out of the heap
  (`vm/coroutine.rs:121`), and goes through the Rust-function call path. → **#84**, and #80 for the
  `coroutine.yield` lookups.

### `fib` (2.63x)

- Top functions: `execute` 84.9%, `precall` 10.4%, `upval_get` 4.1%.
- Opcodes: `CALL`, `LTI`, `RETURN1`, `GETUPVAL`, `ADDI` 18.2% each, `ADD` 9.1%; pairs `CALL→LTI`,
  `GETUPVAL→ADDI`, `ADDI→CALL` 18.2% each.
- Explanation (callgrind, line level): 128 machine instructions per Lua instruction against 45.
  `precall` costs 98 instructions per call, `upval_get` 32. Bounds checks inlined into `execute`
  are 2.8 G Ir (13%), the generation checks of `Heap::get` 1.1 G (5%), the `savedpc` store 0.33 G,
  the `Rc` clone and drop of the closure data per frame entry 0.27 G, and every return re-runs the
  whole frame setup (closure lookup, `hook_trap`, `trace_call` test). → **#82**, **#83**.

### `gc` (2.08x)

- Top functions: `execute` 22.1%, `Heap::atomic` 7.4%, `Heap::new_string` 5.6%, `sweep_with`
  (tables) 3.9%, `malloc` 3.5%, `Table::get` 3.2%, `sweep_with` (strings) 3.0%.
- Opcodes: `ADD` 10.5%, `LEN` 9.3%, `MODK` 9.3%, `GETFIELD` 7.0%, `SETFIELD` 7.0%, `NEWTABLE` 5.8%.
- Explanation: allocation and collection dominate, as intended. The whole-heap minor sweep and the
  intern-table rebuild in the atomic phase show up again. Its Ir ratio (1.74x) is the lowest:
  the collector itself is not instruction-heavy, but it touches a lot of memory. → **#78**, **#79**.

### `loops` (2.48x time, 3.23x instructions)

- Top functions: `execute` 84.1%, `number::arith::int_arith` 12.0%, `float_arith` 3.9%.
- Opcodes: `MULK`, `ADD`, `SUB` 15.1% each, `MODK` 9.7%, `DIVK`, `IDIVK`, `BANDK`, `BXOR` 7.6%
  each.
- Explanation: 119 machine instructions per Lua instruction against 37. An arithmetic opcode goes
  through `op_arith` (opcode → `ArithOp`), `arith_fast` (operand types) and the non-inlined
  `int_arith`/`float_arith` (operator again): `int_arith` alone is 4.3 G Ir. Bounds checks are
  another 5.8 G Ir (12%). → **#81**, **#82**.

### `methods` (2.97x)

- Top functions: `execute` 43.7%, **`Table::get` 15.4%**, `finish_get` 3.0%, `keys_equal` 2.8%,
  `finish_set` 1.9%, `poscall` 1.9%, `get_tm` 1.8%.
- Opcodes: `GETFIELD` 22.4%, `SETFIELD` 9.0%, `ADD` 9.0%, `TAILCALL` 7.5%; pairs `GETFIELD→GETFIELD`
  9.0%.
- Explanation: field reads through `__index` chains: each step is a full generic `Table::get`
  with a hash read through the string arena and a non-inlined key comparison. → **#80**, **#83**.

### `nbody` (4.10x, the slowest)

- Top functions: `execute` 68.0%, **`Table::get` 12.3%, `keys_equal` 5.0%, `Table::set` 3.6%,
  `Heap::table_set` 3.3%**, `float_arith` 2.5%, `barrier_back_ref` 1.6%.
- Opcodes: `MUL` 23.9%, `GETFIELD` 20.3%, `ADD` 11.5%, `SUB` 10.6%, `SETFIELD` 10.6%, `MOVE` 8.5%;
  pairs `MUL→ADD` 11.5%, `GETFIELD→MUL` 7.1%, `SETFIELD→SETFIELD` 7.1%.
- Explanation: float arithmetic on table fields (`b.vx = b.vx - dx * ...`). Every `GETFIELD` reads
  the key's hash through the string arena; every `SETFIELD` does a `table_get` and then a
  `table_set`, two complete lookups (`vm/execute.rs:136`), plus a write barrier; the arithmetic
  goes through the slow dispatch of `loops`. 191 machine instructions per Lua instruction against
  47. → **#80**, **#81**.

### `spectralnorm` (3.66x)

- Top functions: `execute` 89.0%; callgrind: bounds checks 7.1 G Ir (14%), `float_arith` 1.5 G,
  `precall` 1.0 G.
- Opcodes: `ADD` 17.6%, `MOVE` 11.8%, `MUL` 11.8%, `ADDI` 11.8%, `FORLOOP`, `GETTABLE`, `CALL`,
  `GETUPVAL` 5.9% each.
- Explanation: nested loops with a small function call per element: dispatch, arithmetic and call
  overhead together. It gains the most from `panic = "abort"` (−22%), a sign that unwinding
  cleanup paths constrain the code of `execute`. → **#81**, **#82**, **#83**, **#76**.

### `strings` (2.17x)

- Top functions: **`Heap::new_string` 24.3%, `Heap::atomic` 13.4%, `StringTable::rebuild` 13.3%**,
  `MatchState::do_match` 9.8%, `singlematch` 3.5%, string sweep 2.8%; `execute` only 2.4%.
- Explanation: `new_string` hashes every byte of every new string (`value/string.rs:31`), long
  strings included; building a 20000-byte string with `..` alone hashes about 200 MB. The reference
  hashes long strings only when they are used as table keys. Callgrind confirms it: `new_string`
  and its hash loop are 18% of the instructions. Separately, `StringTable::retain` rebuilds the
  whole intern table in every collection that frees any short string. Pattern matching is
  comparable to the reference. → **#77**, **#79**.

### `tables` (2.25x)

- Top functions: `execute` 28.8%, `tablib::geti` 15.4%, `Table::insert_absent` 6.2%, `Table::get`
  5.7%, `Heap::new_string` 5.2%, `Heap::table_set` 3.1%, `Table::get_int` 3.0%.
- Opcodes: `FORLOOP` 26.4%, `GETTABLE` 18.7%, `ADD` 18.6%, `MODK` 7.9%, `SETTABLE` 7.7%; pairs
  `GETTABLE→ADD`, `ADD→FORLOOP`, `FORLOOP→GETTABLE` 16.7% each.
- Explanation: `table.sort`/`insert`/`remove` access elements through the generic `get_index`
  with metamethod support (`tablib::geti`), and string keys pay the hash read of #80. No separate
  follow-up: #80 and #82 cover most of it; a raw fast path in `tablib` for tables without
  metatables can be added to #80 during refinement.

## Build settings

Each variant changes only `[profile.release]` (through `CARGO_PROFILE_RELEASE_*` variables, nothing
committed). All six binaries ran interleaved, round-robin, 3 timed runs after a warm-up round per
workload; the table shows the median time relative to the default build (lower is better).

| Workload | default | `lto = "thin"` | `lto = "fat"` | `codegen-units = 1` | `panic = "abort"` | all three |
|---|---:|---:|---:|---:|---:|---:|
| `binarytrees` | 2.509 s | 1.00 | 0.99 | 0.99 | 0.96 | 0.95 |
| `closures` | 0.772 s | 0.99 | 0.98 | 0.97 | 0.93 | 0.87 |
| `compile` | 1.234 s | 1.01 | 1.01 | 1.02 | 1.01 | 0.98 |
| `coroutines` | 1.822 s | 0.96 | 0.91 | 0.98 | 0.99 | 0.95 |
| `fib` | 2.016 s | 1.13 | 0.98 | 0.99 | 0.89 | 0.85 |
| `gc` | 1.832 s | 0.97 | 0.94 | 0.93 | 0.96 | 0.87 |
| `loops` | 4.170 s | 1.02 | 0.98 | 1.00 | 0.79 | 0.79 |
| `methods` | 2.531 s | 0.96 | 0.92 | 0.91 | 0.92 | 0.89 |
| `nbody` | 6.054 s | 0.98 | 0.91 | 0.98 | 0.88 | 0.90 |
| `spectralnorm` | 4.512 s | 1.00 | 0.97 | 0.98 | 0.78 | 0.78 |
| `strings` | 1.428 s | 0.98 | 1.01 | 0.98 | 0.97 | 0.99 |
| `tables` | 1.174 s | 1.00 | 0.90 | 0.96 | 0.94 | 0.97 |
| **Geometric mean** | | **1.00** | **0.96** | **0.97** | **0.92** | **0.90** |

Binary sizes: default 2.41 MB, thin 2.35 MB, fat 2.00 MB, one codegen unit 2.12 MB, abort 2.18 MB,
all three 1.79 MB. `panic = "abort"` is the single most useful setting: without unwinding, the
cleanup paths for the values with destructors that `execute` holds (the cloned `Rc` of the closure
data among them) disappear. It cannot simply be forced on library users, who may rely on
`catch_unwind`; #76 proposes it for the published CLI only. `target-cpu` was not tried, because the
published binary must run on any x86-64 machine.

### After #76

#76 put all three settings into `[profile.release]`. `cargo xtask bench` (5 runs, same machine,
same caveats about load) before and after:

| Workload | rust-lua before | rust-lua after | After / before | Ratio to reference after |
|---|---:|---:|---:|---:|
| `binarytrees` | 2.755 s | 2.387 s | 0.87 | 2.40x |
| `closures` | 0.871 s | 0.701 s | 0.80 | 1.78x |
| `compile` | 1.328 s | 1.202 s | 0.90 | 2.01x |
| `coroutines` | 1.991 s | 1.690 s | 0.85 | 3.09x |
| `fib` | 1.968 s | 1.839 s | 0.93 | 2.99x |
| `gc` | 1.913 s | 1.655 s | 0.87 | 1.69x |
| `loops` | 4.484 s | 3.157 s | 0.70 | 1.89x |
| `methods` | 2.564 s | 2.201 s | 0.86 | 2.80x |
| `nbody` | 5.945 s | 5.464 s | 0.92 | 4.54x |
| `spectralnorm` | 4.432 s | 3.676 s | 0.83 | 3.02x |
| `strings` | 1.384 s | 1.474 s | 1.06 | 2.16x |
| `tables` | 0.988 s | 1.002 s | 1.01 | 2.07x |
| **Geometric mean** | | | **0.88** | **2.44x** (was 2.64x) |

The reference's own times moved by up to ±15% between the two runs (load), so single ratios are
noisy; rust-lua's geometric mean is 12% lower, in line with the interleaved experiment above.

## After #81

#81 gave each arithmetic and bitwise opcode a handler with a literal operator, inlined into
`execute` in release builds (the mixed integer/float path included), so the operator matches of
`int_arith`/`float_arith` fold away. Measured on top of #76:

| Workload | Ir after #76 | Ir after #81 | Change | Time after #76 | Time after #81 | Change |
|---|---:|---:|---:|---:|---:|---:|
| `loops` | 43,974,555,848 | 30,323,548,881 | −31% | 3.157 s | 2.441 s | 0.77 |
| `spectralnorm` | 47,514,045,924 | 39,372,171,548 | −17% | 3.676 s | 2.957 s | 0.80 |
| `nbody` | 52,528,716,108 | 47,147,692,409 | −10% | 5.464 s | 4.289 s | 0.78 |

The ratio to the reference in instructions is now 2.08x for `loops` (was 3.23x in the baseline),
2.47x for `spectralnorm` (3.14x) and 3.47x for `nbody` (4.05x). The other workloads did not
change beyond noise.
## After #77

#77 creates long strings without hashing them; the hash is computed when a long string is first
used as a table key, and long strings compare by length and bytes. `strings`: 9,998,878,008 →
8,076,993,277 Ir (−19%, now 1.72x the reference) and 1.38 s → 1.17 s, both with the default
release profile of `master` at the time. Other workloads did not change beyond noise.
## After #79

#79 replaced the full rebuild of the intern table after every collection that freed a string with
tombstones. `StringTable::rebuild` (13.3% of `strings`' samples) is gone from the profile.
Instructions: `strings` 9,998,878,008 → 9,517,280,354 (−4.8%), `gc` 14,759,028,962 →
14,599,534,724 (−1.1%); time `strings` 1.38 s → 1.29 s (default release profile of `master`, without
#76 and #77). The rebuild was cheap in instructions but expensive in cache misses.

What remains: `Heap::atomic` is now 17% of `strings` and 8.5% of `gc`, most of it the walk over every
slot of the intern table (`StringTable::retain`) in every collection, minor ones included. The
reference never walks its string table per cycle: a freed string removes itself from its hash
chain (`luaS_remove`). Removing dead strings during the sweep instead is a further opportunity.
## After #85

#85 replaced the compiler's `BTreeMap` constant cache with a small open-addressing hash map
(`compile/kcache.rs`). `compile`: 8,060,449,060 → 7,607,626,303 Ir (−5.6%, now 1.93x the
reference), 1.33 s → 1.22 s (default release profile of `master`, without #76). The listings are
unchanged (the constant indices do not depend on the cache's order).

## After #80

#80 stores the hashes of a prototype's short-string constants, so `GETFIELD`, `SETFIELD`,
`GETTABUP`, `SETTABUP` and `SELF` probe with a known hash and compare handles only, and a write to an
existing field finds its slot once. Measured on top of #81:

| Workload | Ir after #81 | Ir after #80 | Change | Time after #81 | Time after #80 | Change |
|---|---:|---:|---:|---:|---:|---:|
| `nbody` | 47,147,692,409 | 33,748,164,995 | −28% | 4.289 s | 3.626 s | 0.85 |
| `methods` | 20,857,800,184 | 19,088,864,477 | −8.5% | 2.088 s | 1.966 s | 0.94 |

`nbody` is now 2.55x the reference in instructions (4.05x in the baseline). The timing run was
noisy (the machine was busy), so the instruction counts are the better measure here.

## #82: dispatch experiments (dropped)

#82 tried three ways to cut the fixed cost per instruction and per frame of `execute`, each
measured with callgrind on `fib` (19,485,237,637 Ir on the base, after #80) and kept only if it
gained. None did, so the interpreter loop is unchanged:

| Task | Change | `fib` Ir | Result |
|---|---|---:|---|
| #87 | Registers through a `[Value; 256]` window (stack slack of 256) | 19,843,582,945 (+1.8%) | Dropped: the window is re-created per access, and its slice check replaces the index check |
| #88 | `savedpc` stored only by instructions that can call, raise or hook | 20,664,739,531 (+6.1%) with a split dispatch; 19,455,380,974 (−0.15%) with the store in each arm | Dropped: no gain worth an obligation on every arm |
| #89 | Callers' `Rc<ProtoData>` kept on a local stack, so a return skips the lookup | 20,231,759,661 (+3.8%); `closures` +3.1% | Dropped: the stack's push/pop costs more than the lookup and `Rc` clone |

What these show: in safe Rust, the bounds checks and handle checks that remain cannot be hoisted
out of the loop while it calls `&mut self` methods, and the store and the frame restart are already
cheap (a few well-predicted instructions each). Larger gains need structural changes, such as fewer
calls per instruction or keeping more state in locals between instructions.
## After #84

#84 found that every coroutine switch cleared the whole dead part of the outgoing stack
(`Thread::clear_dead`, about 0.6 G of `coroutines`' 17.6 G instructions), because `Thread::trace`
marked the whole stack. Now `Thread::trace` marks only the live part and the atomic phase, which
traverses every thread, clears the dead part first, as the reference's `traversethread` does.
`coroutines`: 17,618,753,708 → 16,065,494,554 Ir (−8.8%), 1.66 s → 1.50 s (interleaved runs of
both binaries).

Measured and dropped: switching by two swaps instead of take/replace/put (−0.09%, noise; a
`Thread` is only 168 bytes, so boxing parts of it was not tried either). The rest of the switch
path is spread out (`resume` 2.8%, `poscall` 2.1%, `precall_rust` 2.1%, `unroll` 1.4%) without a
single avoidable cost; the `coroutine.yield` lookups get faster with #80.

## #83: call path

#83 removed the `Rc<ProtoData>` clone from `precall` and `pretailcall` (the sizes are read through
a borrow). Callgrind against the base after #82: `fib` 19,485,237,637 → 19,425,517,509 Ir (−0.3%),
`closures` 8,832,868,632 → 8,756,667,160 (−0.9%), `methods` 19,088,864,477 → 19,031,870,459
(−0.3%). Small, close to the code-layout noise of about 0.6% between builds (a run of one binary
is deterministic to a few thousand instructions), but it only removes work.

Not done, by decision after measuring: reusing `CallInfo` slots (the push is about 20 instructions
per call, of which at most half could go, ~1.5% of `fib`, for a change touching every user of
`frames`), and a cheaper `GETUPVAL` (it is one upvalue lookup plus a direct stack read for an open
upvalue of the running thread; its two generation checks are the cost of stale-handle safety).
## After #78

#78 gave every arena a list of the objects a minor collection must visit (everything not yet
`Old`, plus old objects a barrier touched); the minor sweep and `markold` walk that list instead of
every slot. Callgrind: `binarytrees` 18,886,357,995 → 17,591,414,594 Ir (−6.9%), `gc`
14,079,093,506 → 13,278,213,441 (−5.7%). Time, interleaved runs against `master`: `binarytrees`
2.41 s → 1.82 s (0.76), `gc` 0.94, `closures`, `strings`, `methods` 0.97–0.98, `tables` 1.00. As
#75 predicted, most of the time saved was cache misses on the long-lived tree, not instructions.

The list is walked in its own order, not sorted by slot: sorting it first preserved the old reuse
order of freed slots but cost 1.4% of `closures`. Table iteration order of object keys can
therefore differ from before (Lua leaves it unspecified).

## After #86

#86 removed the walk over the whole intern table from every collection (`Heap::atomic` was 17% of
`strings` after #79). Freed strings now leave stale entries, which lookups skip by their
generation-checked handles; they are purged when the table is rebuilt at its load factor, and the
table is shrunk at the end of a full or major cycle (`checkSizes`). A string found dead but not
yet swept is resurrected (`changewhite` in `internshrstr`). Time, interleaved against the base
(#78 + #79): `strings` 1.214 s → 1.078 s (0.89), `gc` 1.465 s → 1.362 s (0.93), `binarytrees`
and `tables` unchanged. Instructions moved little (`strings` −0.7%, `gc` +2.0%): the walk was
mostly cache misses.

## Hypotheses from #72

| Hypothesis | Verdict | Evidence |
|---|---|---|
| `savedpc` is stored to `frames[ci]` on every instruction (`execute.rs:843`) | **Confirmed, small** | 328 M Ir in `fib` (2 per Lua instruction, 1.6%) plus the bounds check on `frames[ci]`; the reference saves `pc` only before calls and errors. Part of #82. |
| `hook_trap()` is re-evaluated after every table get/set | **Confirmed, small** | It reads the hook mask and an atomic flag: `core/sync/atomic.rs` inlined into `execute` is 388 M Ir in `fib` (1.8%) and 142 M in `closures` (1.5%). Cheap per call, but it runs after every get/set and on every frame (re)entry. Part of #82. |
| Every register access is a bounds-checked `Vec` index (`reg`/`set_reg`, `execute.rs:328`) | **Confirmed, large** | Bounds-check code (`core/slice/index.rs`) inlined into `execute` is 13% of all instructions in `fib`, 12% in `loops`, 14% in `spectralnorm`, 9% in `nbody` (registers, `code[pc]`, `frames[ci]`, constants). The largest single item of #82. |
| Every heap access goes through a generation check that returns a `Result` (`Heap::get`, `heap/mod.rs:419`) | **Confirmed, moderate** | Arena code inlined into `execute`, `upval_get` and `precall` is 1.1 G Ir in `fib` (5%); `core/result.rs` in `execute` 4.6% in `nbody`. The check is the price of stale-handle safety and stays; the cost comes from repeating it (closure, then upvalue, then thread for one `GETUPVAL`; the string arena for every string-keyed table access). Hoisting and avoiding repeats: #80, #82, #83. |
| Each frame entry clones the closure's `data` (`execute.rs:823`) | **Confirmed, small directly, larger indirectly** | The `Rc` increment and decrement cost about 270 M Ir in `fib` (1.3%, with `precall`'s clone). The frame restart runs on every return too, not only on entry. Holding a value with a destructor across the loop also forces unwinding cleanup into `execute`, which is where `panic = "abort"` gains up to 22%. #82 and #76. |

Found besides these: the whole-heap minor sweep (#78), the eager hashing of long strings (#77), the
intern-table rebuild (#79), the double lookup of table writes and the hash read through the string
arena (#80), the triple dispatch of arithmetic (#81), the cost of `precall` (#83), whole-struct
thread switches (#84) and the `BTreeMap` constant cache (#85).

## Opportunities

Ranked by estimated gain across `bench/` relative to the effort. Gains are estimates from the
profiles above, not measurements of an implementation; they overlap (for example #81 and #82 both
reduce `execute`'s instructions), so they do not add up. Every issue is in milestone 4 with
`status::needs-refinement` and is linked to #72 and #75.

| Rank | Issue | What | Main workloads | Estimated gain | Effort | Risk |
|---:|---|---|---|---|---|---|
| 1 | #76 | Release profile: `panic = "abort"`, fat LTO, one codegen unit (**done**) | all | ~10% geometric mean (measured: 12%) | S | Low; library users keep unwinding |
| 2 | #81 | Inline integer/float fast paths for arithmetic opcodes (**done**) | `loops`, `spectralnorm`, `nbody` | 20–30% `loops`, 10–20% float workloads (measured: 23%, 20%, 22% time) | S–M | Low |
| 3 | #80 | Short-string field fast path, single-lookup table writes (**done**) | `nbody`, `methods`, `coroutines`, `tables` | 15–25% `nbody`, `methods` (measured: −28% / −8.5% Ir) | M | Medium (table invariants, barriers) |
| 4 | #77 | Hash long strings lazily (**done**) | `strings` | up to ~20% `strings` (measured: −19% Ir, −15% time) | S–M | Low |
| 5 | #82 | Per-instruction and per-frame overhead: bounds checks, `savedpc`, frame restart, `Rc` clone (**investigated, all three changes dropped**) | all VM-bound workloads | 10–25% `fib`, `closures`, `loops`, `spectralnorm` (measured: none; see #82 section) | M–L | Medium (hooks, errors, `depth.rs`) |
| 6 | #78 | Generational minor collections sweep only young objects (**done**) | `binarytrees`, `gc` | up to ~20% `binarytrees` (measured: −24% time) | M–L | High (collector correctness) |
| 7 | #79 | Intern table without a full rebuild per collection (**done**) | `strings`, `gc` | up to ~13% `strings` (measured: −7% time, −4.8% Ir) | S–M | Low–medium |
| 8 | #83 | Cheaper Lua-to-Lua calls and returns (**done, partly**: no `Rc` clone in `precall`) | `fib`, `closures`, `methods`, `binarytrees` | 10–20% (measured: −0.3% to −0.9% Ir; the rest dropped) | M | Medium |
| 9 | #84 | Cheaper coroutine switches (**done**: dead stack cleared by the collector) | `coroutines` | 20–30% `coroutines` (measured: −8.8% Ir, −10% time) | M | Medium |
| 10 | #85 | Hash map for the compiler's constant cache (**done**) | `compile` | ~5% `compile` (measured: −5.6% Ir) | S | Low |

A sensible order: #76 first (a configuration change with a measured gain), then the self-contained
interpreter changes #81 and #77, then #80 and #82, which touch the hottest code, then the
collector (#78, #79) and the call and coroutine paths (#83, #84).

Follow-up found during the work on the opportunities:

| Issue | What | Main workloads | Measured | Effort | Risk |
|---|---|---|---|---|---|
| #86 | No per-collection walk of the intern table (**done**) | `strings`, `gc` | −11% / −7% time | M | Medium |

