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

## #148: cross-closure calls, tail calls and returns

#148 speeds up Lua-to-Lua calls, tail calls and returns between different closures in the threaded
interpreter (`vm/threaded.rs`). `State` keeps a 128-entry direct-mapped `closure_cache`
(`CachedClosure`, cleared on GC and `debug.upvaluejoin`), `FastState` holds `(cl, proto, uv0, uv1)`
directly instead of indirecting through `Frame`, `op_call_other` (the out-of-line path of `op_call`
for a callee that is not the running closure) starts with a `closure_cache` hit and pushes the
frame without `Vec::grow_one`, `op_tailcall` uses `closure_cache` and outlines `narg > 2` and
misses to `#[cold] op_tailcall_slow`, and `finish_return_other_caller` restores a cached caller.
`op_call` keeps only the self-call inline: with the cache hit inline too, `fib` took 5–10% more
cycles in builds with 32-, 64- and 128-byte function alignment (more branch mispredictions on the
self-call and return path), against 3% now.

Measured with `LC_ALL=C perf stat -x, -e instructions:u` (net instructions per operation):

| Microbenchmark | `lua5.5` | Before (default) | After (default) | Before (`jit`) | After (`jit`) |
|---|---:|---:|---:|---:|---:|
| Call to another function (`rc_luafn − rc_typebase`, /1M) | 189 | 369 | 296 (−20%) | 374 | 301 (−20%) |
| 51 calls + 50 tail calls (`cl_compose − empty`, /100k) | 19,085 | 32,339 | 26,015 (−20%) | 32,601 | 26,276 (−19%) |
| Method calls (`me_method − me_setup`, /1M) | 1,079 | 1,602 | 1,480 (−8%) | 1,613 | 1,491 (−8%) |
| 3-level `__index` method (`me_inherit − empty`, /1M) | 563 | 902 | 829 (−8%) | 908 | 835 (−8%) |

Fixed-seed instructions (#129's method, median of seeds 1–3) against `c959999`: `closures` 0.918×
(0.922× with `jit`), `spectralnorm` 0.913× (0.913×), `fib` 0.951× (0.951×), `binarytrees` 0.987×
(0.983×); the highest are `gc` 1.013× (1.011×), `coroutines` 1.010× (1.010×) and `sort` 1.007×
(1.007×), which enter `exec_threaded` from Rust millions of times and pay its larger entry. In the
default build `bench/jit/for_ipairs`, `for_next` and `for_pairs` run 1.019–1.022× for the same
reason: their Rust iterators leave the threaded interpreter on every iteration (#149 removes that
exit). Cycles (`perf stat -e cycles:u`, function alignment 64, median of 7, default build):
`closures` 0.921×, `spectralnorm` 0.921×, `methods` 0.985×, `coroutines` 0.982×, `fib` 1.030×,
`sort` 1.040×.

What keeps a call above Lua 5.5.1's 189 instructions (fixed-seed callgrind of `rc_luafn` minus
`rc_typebase`, per call, default build after #148):

| Part | Instructions |
|---|---:|
| `op_call`: decode, not the running closure, tail call to `op_call_other` | 28 |
| `op_call_other`: closure-cache lookup, stack-limit and frame-capacity checks, `CallInfo` push | 97 |
| `op_return1`: result copy, frame pop, caller lookup | 59 |
| `exec_threaded`: two register-window switches (call and return) | 52 |
| `finish_return_other_caller`: caller's closure from the stack, cache lookup, `code`/`k` reload | 30 |
| two `OP_MOVE` (the function and its argument), as in Lua 5.5.1 | 30 |

The window switch is the structural part. Each handler works on `&mut [Value; 256]`, the 256
registers above the frame's base, which is what lets the handlers index registers without bounds
checks in safe Rust. A frame change has to leave `dispatch`, slice the stack again at the new base
and enter `dispatch` again, about 26 instructions per switch; `lvm.c` only moves `base`. Without
`unsafe` (forbidden in this crate) the alternatives are a bounds check on every register access,
which costs more on every instruction than the switch costs per call, or keeping caller and callee
in one window, which only fits calls whose frames end within the 256 slots. The remaining
difference is the bookkeeping that `luaD_precall`/`luaD_poscall` do with raw pointers and the
threaded interpreter does with checked `Vec` operations and handle lookups. The owner decides
whether the gate stands (#147's rule).

Dropped experiments: a 4-entry `SavedCaller` stack on `FastState` (+9 instructions on `rc_luafn`,
+1,109 on `cl_compose` because pushing the saved caller cost more than `finish_return_other_caller`
saved), unifying the self-call and `closure_cache` branches in `op_call`/`op_tailcall` through
`Option<&CachedClosure>` (+3 on `rc_luafn`, +654 on `cl_compose`, +2% on `fib` from extra register
pressure), populating `closure_cache` unconditionally inside `load_frame` (+4.7% on `sort` and
`coroutines`, which enter `exec_threaded` millions of times without making Lua-to-Lua calls), the
closure-cache hit inline in `op_call` (279 instead of 296 instructions per call, but `fib` +5–10%
cycles across three function alignments), and an `op_return1` that tested `nresults <= 1` first and
outlined the nil padding (120M more `fib` instructions and about 3% more cycles than the
`nresults == 1` test first).

## #152: appends to a table's array part

Fill `for i = 1, 300000 do t[i] = (i * 7919) % 300007 end` into a new table, fixed seed,
`perf stat -e instructions:u` per element minus an empty script; "store" is the fill minus the same
loop with `s = s + …` instead of the store:

| | Lua 5.5.1 | before | after |
|---|---:|---:|---:|
| fill, default build | 179 | 324 | 215 |
| store (beyond an `OP_ADD`) | 33 | 142 | 48 |
| loop, `OP_MULK`, `OP_MODK`, `OP_ADD` | 146 | 182 | 167 |
| fill, `jit` build | 179 | 241 | 241 |

- **Appends inside the array part.** After a rehash the array part is a power of two, so most
  appends land in a nil slot inside it. The threaded `OP_SETTABLE`/`OP_SETI` fast path
  (`Table::set_existing_array_nocoll`) wrote only over non-nil slots, so every such append took
  `op_settable_slow` and the heap's checked setter. It now also writes a nil slot of a table
  without a metatable, the rule `array_set_int` already applies. A table with a metatable still
  takes the slow path, which consults `__newindex`.
- **`OP_MODK` and `OP_MOD`.** The float cases call `fmod`, and with them inline every integer
  modulo saved and restored six callee-saved registers. They now run in `op_modk_float` and
  `op_mod_float`, which take a handler's arguments so the calls stay tail calls (a helper with
  seven arguments overflowed the Rust stack in long float loops).
- **What remains.** The store costs 15 instructions more than in Lua 5.5.1: the arena lookup with
  its generation check, the array layout's capacity assertion in `ArrayStorage::view_mut`, and
  five saved registers (the handler's arguments occupy six of the nine scratch registers). The
  loop and arithmetic cost 21 more; many hot handlers save five to seven registers on entry
  (`op_seti`, `op_eqk`, `op_len`, `op_getfield`, `op_setfield`, `op_self`, `op_gettabup`,
  `op_call`), which is general handler work, not append work.
- **`jit`.** The hot-loop tier compiles the fill to its general IR (`hotloop::array::exec_general`,
  one element at a time, #137), which takes 219 instructions per element by itself, and its
  appends copy more on growth (14 `memcpy` instructions per element against 2 in the interpreter).
  Closing this gap is jit-tier work.

Fixed-seed instructions against `1ec0e3a` (default build; `jit` within 0.996–1.0002×): `tables`
0.946×, `loops` 0.965×, `coroutine_loops` 0.933×, `sort` 0.990×, `jit/repeat_loop` 0.894×,
`jit/co_for_loop` 0.897×; no workload above 1.0002×.

## #116: Lua functions called from Rust

A Lua function called from Rust (a `table.sort` comparator, a `gsub` replacement function, a
metamethod, a `pcall` body) went `State::call` → `precall` → `execute` → `load_frame` →
`run_fast_step` → `exec_threaded` and back, and that entry cost more than a short function's body.
`State::call_lua_fresh` now pushes the frame of a cached closure and runs it in the threaded
interpreter directly; a return of at most one result ends there, and any other exit goes to
`execute_from` as its pending exit (`docs/vm.md`).

Comparator sort `table.sort(t, function(a, b) return a > b end)` over 300,000 integers (5,963,197
comparator calls), fixed seed, `instructions:u` of the sort minus the run that only fills the
table, per comparator call:

| | Lua 5.5.1 | master `96447f8` | #116 |
|---|---:|---:|---:|
| whole comparator call | 382 | 672 | 491 |

Where the 491 go (callgrind, per comparator call):

| Part | Lua 5.5.1 | #116 |
|---|---:|---:|
| entry: C-call count, closure-cache lookup, checks, `CallInfo` push, `Frame`/`FastCtx`/`FastState` set-up, window split (`State::call`, `luaD_precall`) | 53 + the entry of `luaV_execute` | 188 |
| `sort_comp`: argument copies, the call, the result | 66 + `lua_pushvalue` 36 | 65 |
| return: `op_return1` and `return_fresh_or_bail` | in `luaV_execute` | 63 |
| comparator body (`OP_LT`, `OP_JMP`, `OP_LFALSESKIP`, `OP_LOADTRUE`) | in `luaV_execute` (122 with entry and return) | 48 |
| `table.sort` accesses (`geti`, `seti`, `auxsort`) | 105 (with `index2value`) | 127 |

`bench/callbacks.lua` by part (millions of instructions, fixed seed):

| Part | Lua 5.5.1 | master | #116 |
|---|---:|---:|---:|
| comparator sort | 2,330 | 4,106 | 3,033 |
| `gsub` with a function | 622 | 690 | 655 |
| `__index` function | 438 | 1,200 | 1,028 |
| `__lt` function | 196 | 427 | 376 |
| `pcall` of a Lua function | 801 | 1,188 | 1,022 |

Wall clock (`taskset -c 2`, interleaved, median of 9, seconds):

| Workload | Lua 5.5.1 | 2.0.0 | master | #116 |
|---|---:|---:|---:|---:|
| comparator sort | 0.220 | 0.324 | 0.361 | 0.293 |
| `bench/callbacks.lua` | 0.391 | 0.576 | 0.651 | 0.563 |
| `bench/sort.lua` | 0.800 | 1.141 | 1.152 | 0.977 |

- **What keeps the call above Lua 5.5.1.** The entry still sets up the threaded interpreter's
  state for every call: about 45 stores for `Frame`, `FastCtx` and `FastState` (the frame fields
  are written to `Frame` and copied into `FastState`), the 256-slot window split, and six saved
  registers in `State::call`. `luaV_execute` keeps the equivalent in registers. Removing the copies
  means `FastState` owning its frame and context instead of referencing them, a change to every
  handler (`vm.s.f`, `vm.s.ctx`); together with #156 (register saves in hot handlers) that is the
  next step.
- **Functions called once from Rust** (a coroutine body, a `pcall` of a new closure) are not in
  `closure_cache` and take the general path. A function is cached on its second miss in its cache
  slot (`State::fresh_miss`), so one-shot closures cost a compare and a store, and two
  alternating metamethods are both cached.
- **`execute_from`'s pending exit** is a reference tested once per frame and once per fast step
  (a by-value `Option<(Frame, FastExit)>` cost `coroutines` 2.1% more instructions; now 1.5%).

Fixed-seed instructions (#129's method) against master `96447f8`: `sort` 0.755× (0.754× with
`jit`), `callbacks` 0.804× (0.828×), `methods` 0.985× (0.984×); the highest are `coroutines`
1.015× (1.009×), `jit/for_ipairs` 1.010× in the default build, `binarytrees` 1.009× (1.005×), and
`jit/for_next` and `jit/for_pairs` 1.009× in the default build (their Rust iterators leave the
threaded interpreter on every iteration, and each re-entry passes the pending-exit test).

## #151: coroutine switches and creation

Per operation, fixed seed, `instructions:u` minus an empty script (the scripts are in #147):

| Operation | Lua 5.5.1 | master `47aa557` | #151 | #151 `jit` |
|---|---:|---:|---:|---:|
| resume/yield round trip | 1,113 | 1,676 | 1,677 | 1,681 |
| generator value (`coroutine.wrap`) | 883 | 1,529 | 1,530 | 1,552 |
| short-lived `coroutine.wrap(f)(i)` | 2,692 | 3,913 | 3,619 | 3,620 |

- **Collector steps.** A short-lived coroutine is mostly allocation, so a collector step runs about
  every six of them (here a young collection each time). Each step emptied all 64 `proto_cache` and
  128 `closure_cache` slots (about 1,350 instructions) and allocated three root lists. The caches
  now record their populated slots in bit masks (`proto_cache_filled`, `closure_cache_filled`), and
  the root lists live in `State::gc_extra_roots` and `gc_thread_roots`: 294 instructions less per
  coroutine. Clearing the running stack's dead part (`Thread::clear_dead`, about 300 per step) stays:
  in generational mode every step is a young collection with an atomic phase, which is where
  `traversethread` clears it too; Lua 5.5.1's main stack is just smaller.
- **What keeps the switch above Lua 5.5.1.** `State::resume` itself (argument and result moves, two
  `Thread` swaps, the arena lookups, `try_prep_fast_yield_resume`) runs about 350 instructions per
  round trip, close to Lua 5.5.1's `auxresume`, `lua_resume`, `resume`, `unroll`,
  `luaD_rawrunprotected` and `setjmp`/`longjmp` (about 320). The gap is elsewhere: `coroutine.resume`
  and `coroutine.yield` are Rust functions, so each leaves the threaded interpreter and re-enters it
  (`execute_from` on both threads and two `exec_threaded` entries, about 660 per round trip against
  about 230 in `luaD_precall`, `luaD_poscall` and the `luaV_execute` entries). #149 removes these exits
  for Rust functions. The four field lookups of `coroutine.resume`/`coroutine.yield` add about 120
  (`op_gettabup` and `op_getfield` at 85–90 each, against `luaH_getshortstr` at 23), the handler
  costs #156 is about.

Wall clock (`taskset -c 2`, interleaved, median of 9, seconds):

| Workload | Lua 5.5.1 | master | #151 |
|---|---:|---:|---:|
| `bench/coroutines.lua` | 0.552 | 0.688 | 0.681 |
| short-lived `coroutine.wrap` (300,000) | 0.072 | 0.115 | 0.101 |
| `bench/gc.lua` | 0.887 | 0.522 | 0.510 |

Fixed-seed instructions (#129's method) against master `47aa557`: `gc` 0.989× (0.988× with `jit`),
`coroutines` 0.990×, `methods` 0.991× (0.989×); no workload above 1.000×.

## #149: Rust functions called from Lua

Per operation, fixed seed, `instructions:u` minus the setup script (the scripts are in #147):

| Operation | Lua 5.5.1 | master `63d9a52` | #149 | #149 `jit` |
|---|---:|---:|---:|---:|
| `type(i)` (per call) | 258 | 655 | 221 | 222 |
| `setmetatable({}, mt)` (per call) | 333 | 593 | 316 | 316 |
| `pcall(function(x) return x end, i)` (per iteration) | 1,104 | 1,496 | 1,512 | 1,514 |
| the same, `error` every third call (per iteration) | 2,132 | 2,488 | 2,502 | 2,514 |

- **Leaf built-ins run in place** (`docs/vm.md`, "Direct-threaded release interpreter"). `type`,
  `rawequal`, `rawlen`, `rawget`, `setmetatable` on a table without a metatable and
  `math.sqrt`/`abs`/`floor`/`ceil` never left the threaded interpreter for a reason of their own:
  each exit (`FastExit::RustCall`, `execute_from`, `precall_rust_fast`, a `CallInfo`, a collector
  check, `run_fast_step` rebuilding `FastCtx` and `exec_threaded` rebuilding `FastState`) cost about
  400 instructions around a function body of 20 to 60. `op_call` now finds these built-ins by their
  arena index and runs them on the registers. `type` returns interned names instead of creating its
  result string on every call, and setting a metatable tests the table's color before the write
  barrier, as `luaC_objbarrier` does (it reached that test through `object_barrier` and `color_of`,
  about 40 instructions).
- **What remains of `setmetatable({}, mt)`** is mostly reading the global: `op_gettabup` costs 99
  instructions against about 35 in Lua 5.5.1, the handler cost #156 is about.
- **Every other Rust function still leaves the threaded interpreter**, now 7 to 11 instructions
  dearer for the lookup (`coroutines` runs 1.4% more instructions, `pcall` 1%). A general Rust
  function takes `&mut State`, while the threaded interpreter holds the heap, the stack, the frames
  and the borrowed `FastCtx` fields as disjoint borrows for its whole run: in safe Rust the call has
  to end that run and start a new one. Per `pcall` iteration that is `execute_from` (about 210
  instructions), `State::call` (190) and two `exec_threaded` entries (95), against Lua 5.5.1's
  `luaD_precall`, `luaD_poscall` and `luaV_execute` re-entry. Running `pcall` (and
  `coroutine.resume`/`yield`) in place would need protected frames that the threaded interpreter
  handles itself, with error unwinding to such a frame inside `execute_from`'s loop instead of
  through `State::call`'s `Result`, and continuations for yields across them: a redesign of the
  error path, left out of #149.

Fixed-seed instructions of every workload against master `63d9a52` (#129's method), default build
and `jit`: `nbody` 0.927× and 0.927× (`math.sqrt`), `gc` 0.981× and 0.981×, `coroutines` 1.014× and
1.014×, all others between 0.995× and 1.006×.

## #150: metamethods

Per operation, fixed seed, `instructions:u` minus the setup script (the scripts are in #147):

| Operation | Lua 5.5.1 | #149 | #150 | #150 `jit` |
|---|---:|---:|---:|---:|
| `a == b` with `__eq` (per comparison) | 727 | 1,272 | 955 | 955 |
| `acc = acc + v` with `__add` (per addition) | 2,439 | 2,875 | 2,247 | 2,693 |

- **Metamethods run as frames of the threaded interpreter** (`docs/vm.md`, "Direct-threaded
  release interpreter"). Before, `OP_MMBIN` and the comparison of two tables left it: the slow loop
  found the metamethod, `State::call` entered the interpreter afresh for it (#116's entry cost), and
  the caller's instruction completed in `finish_op` before `run_fast_step` came back. Now the
  handler pushes the metamethod as a frame, and its `OP_RETURN1` completes the caller's
  instruction in `return_tm`, as `luaT_callTMres` and `luaV_finishOp` do in one `luaV_execute`.
- **What remains of `__eq`**: `op_compare_tables` (about 230 instructions: both metatables, the
  `__eq` lookup in the metatable's hash part, the frame push), `return_tm` (about 90) and the four
  `GETFIELD`s of `a.x == b.x and a.y == b.y` (about 300, against about 100 in Lua 5.5.1, the
  handler cost #156 is about).
- **`__add` is below Lua 5.5.1** in the default build: `Vec.new`'s `return setmetatable(...)` is a
  tail call of a built-in that runs in place (#149), which now returns like `OP_RETURN1` instead of
  leaving through `FastExit::TailRustCall`.
- **With `jit`, `__add` costs more than in the default build**: the hot-loop tier enters the loop
  at every backedge and leaves it at the metamethod (`on_backedge_with_env`, `LoopKernel::heap_bytes`
  and `execute_kernel_with_env`, about 360 instructions per iteration), the cost #158 is about.

Fixed-seed instructions of every workload against #149 (#129's method), default build and `jit`:
`methods` 0.832× and 0.832×, `sort` 1.009× and 1.009× (each Rust-to-Lua entry stores two more `FastCtx` fields),
all others between 0.987× and 1.007×. Wall clock against Lua 5.5.1: `methods` 0.92× (was 1.15×), 0.93× with `jit` (was 1.16×).

## #156: saved registers in hot handlers

The handlers of the threaded interpreter get six arguments (`regs`, `code` as pointer and length,
`pc`, `i`, `vm`), which occupy six of the nine caller-saved registers of x86-64. A handler that
needs more than three temporaries at once, or calls a function that is not inlined, saves
callee-saved registers on every execution. Saved registers per handler (prologue `push`es,
including the stack alignment slot), on master before #156 and after:

| Handler | Before | After | Per execution (instructions), before → after | Lua 5.5.1 |
|---|---:|---:|---|---:|
| `op_eqk` | 7 | 3 | 96 → 43 (`x == "abc"`) | 59 |
| `op_len` | 7 | 3 | 113 → 62 (`#t`, `t = {1, 2, 3}`); 53 → 43 (`#s`) | 102; 52 |
| `op_seti` | 7 | 5 | 58 → 53 (`t[2] = i`) | 25 |
| `op_getfield` | 6 | 6 | 75 (`t.x`) | 56 |
| `op_gettabup` | 6 | 6 | 100 (global read) | 67 |
| `op_self` | 6 | 6 | 332 (`t:m()` with an empty method: `SELF`, `CALL`, `RETURN0`) | 194 |
| `op_setfield` | 6 | 6 | 72 (`t.x = i`) | 56 |
| `op_settabup` | 6 | 6 | 133 (global write) | 66 |
| `op_settable` | 5 | 5 | 58 (`t[k] = i`, integer `k`) | 31 |
| `op_call_other` | 6 | 6 | 296 (a call and return of another closure, #148) | 189 |

Per execution is the loop with the operation minus the same loop without it, `instructions:u`
over 10 million iterations; the `op_call_other` figure is #148's.

`t[#t + 1] = i` (an append loop) runs 283 → 234 instructions per iteration (Lua 5.5.1: 243).

- **What paid off: no call in the common case.** `op_eqk` called `Heap::raw_equal` for every
  comparison; it now decides numbers, nil, booleans and identical string handles inline and calls
  it in `op_eqk_rest` only for other pairs (two different strings, where a long string compares
  its contents). `op_len` called `Table::len` for every table; `Table::len_at_hint` now returns the
  border at the length hint, or one slot after it (an append since the last `#`), or a full array
  part without a hash part, and leaves border searches, hash parts, `__len` and errors to
  `op_len_rest`. String lengths are inline as well.
- **Saved registers alone barely matter.** Each saved register costs a `push` and a `pop`: moving
  `GETFIELD`'s chain walk out of line (only the key's main position inline) took `op_getfield` from
  6 to 4 saved registers but saved 1 instruction per `t.x`; and keys outside their main position
  (the 7-field bodies of `nbody`, the `__index` lookups of `methods`) repeated the lookup out of
  line, `nbody` +4.4% and `methods` +3.8% instructions. Dropped.
- **Re-reading `i` out of line** (`code[pc - 1]` instead of keeping the argument live) saved two
  registers in `op_seti`, whose slow path is rare, and is kept there. In `op_getfield`,
  `op_gettabup`, `op_setfield`, `op_settable`, `op_settabup` and `op_self` it saved none, and their
  slow paths are frequent enough that the re-read cost shows (`op_gettabup_slow` +9 instructions
  per call, `coroutines` +0.18%); dropped.
- **Why `op_eqk` and `op_len` still save three**: `op_eqk` holds both 16-byte operands (four
  registers) and the jump table over the operand's type tag at once; `op_len` the tag bytes, the
  array size, the hint and the node array.
- **Why the other handlers save three or more**: the integer-only bitwise and shift handlers
  (`op_band`, `op_bor`, `op_bxor`, `op_shl`, `op_shr`, `op_idivk`: 3), `op_geti`, `op_gettable`,
  `op_testset` and `op_forprep` (3) need the operands, the result and the next instruction at once;
  the hash lookups and stores (`op_getfield`, `op_gettabup`, `op_self`, `op_setfield`,
  `op_settabup`: 6, `op_settable`: 5) keep the table, the key, its hash, the node array and the
  chain index; the frame handlers (`op_call_fast`, `op_call_other`, `op_tailcall`, `op_return`,
  `op_compare_tables`, `op_mmbin`: 6–7) write a `Frame` and switch `FastState`, which #159 and
  #161 change; `op_closure`, `op_newtable` and `op_setlist` (6–7) allocate or call the collector;
  `op_mod_float` and `op_modk_float` (6) call `fmod`; the `*_slow`, `*_rest` and `*_mt` paths
  (5–7) are rare by design.

Fixed-seed instructions of every `bench/*.lua` and `bench/jit/*.lua` workload against master
(#129's method), default build and `jit`: `gc` 0.980× and 0.985×, `strings` 0.997× and 0.997×,
`nbody` 0.998× and 0.998×, all others between 0.9993× and 1.0001× (`jit/array_read` 1.0002× with
`jit`, 700 instructions of a 3.3-million-instruction run).
Wall clock (64-byte aligned builds, nine runs, master and #156 back to back, two rounds):
`binarytrees`, `methods`, `callbacks`, `coroutines`, `loops` and `compile` within 0.978–1.013× of
master in both builds; the README run (against an earlier master run) had shown `binarytrees`
1.07× and, with `jit`, `methods` 1.04× and `callbacks` 1.04× with unchanged instructions.

## #159: protected calls

Per iteration, `instructions:u` minus a script with the same setup and no loop; rust-lua with a
fixed seed, Lua 5.5.1 the median of 5 runs (its string hashes are randomized). `cl_pcall_noerr.lua`
and `cl_pcall.lua` are #147's scripts (300,000 iterations); the others run 1,000,000 iterations of
the loop shown, with `f`, `h` local closures:

| Operation | Lua 5.5.1 | master `6322c9d` | #159 | #159 `jit` |
|---|---:|---:|---:|---:|
| `pcall(f, i)` | 633 | 906 | 606 | 612 |
| the same, `error` every third call | 1,579 | 1,661 | 1,292 | 1,240 |
| `xpcall(f, h, i)` | 677 | 998 | 642 | 647 |
| `pcall(function(x) return x end, i)` (`cl_pcall_noerr`) | 1,103 | 1,520 | 1,039 | 1,041 |
| the same, `error` every third call (`cl_pcall`) | 2,141 | 2,514 | 2,015 | 2,028 |
| `local ok, v = pcall(function() return i end)` | 1,647 | 2,148 | 1,674 | 1,685 |

- **Protected calls run as frames of the threaded interpreter** (`docs/vm.md`, "Direct-threaded
  release interpreter"). Before, `pcall` left it like every Rust function (#149: `execute_from`,
  `State::call` and two `exec_threaded` entries, about 500 instructions), and `State::pcall_k` ran
  the function in a run of its own. Now `op_pcall` pushes the built-in's frame and the function's
  (about 205 instructions, `luaD_precall` of the C function, `lua_pcallk` and `luaD_call` in
  Lua 5.5.1), the function's `OP_RETURN1` completes the call in `return_pcall` (about 75 with the
  switch back to the caller), and an error goes to the frame in `State::recover_in_run`.
- **A caught error no longer resizes the stack twice.** Each error shrank the stack to twice the
  slots in use (`luaD_shrinkstack`; #144 kept the 264-slot window), below the window of the next
  call's frame, which `State::grow_fast_window` grew back: a `realloc` down and up per error. After
  an error the shrink now keeps 256 slots above the ones in use
  (`Thread::shrink_stack_after_error`), which took the second row from 1,578 to 1,225 instructions
  per iteration (about 1,060 per error; the prototype path below added 66 back). The general call
  had the same cycle: `closures.lua`'s `pcall` loop catches 100,000 errors. The collector's shrink
  keeps the smaller minimum: with the larger one, `binarytrees` left the threaded interpreter 24%
  more often (4.03M runs against 3.25M) and ran 1.3% more instructions.
- **What the entry from Rust pays for it.** Every `FastCtx` carries the thread's `errfunc` and
  `nny` now (three instructions per Rust-to-Lua call), and every error of a run passes
  `State::execute_protected` (a yield returns at once). Keeping the run's `FRESH` frame live across
  the call spilled a register, about 8 more instructions per call: the rare exit path
  (`State::execute_exit`) finds it on the frame stack instead. Testing `in_hook` for every
  `FastCtx` cost `sort` 1.2%, and is not needed: a hook call starts with it clear and clears it
  again, also on an error, so recovery leaves it as it was at the push.
- **A new closure on every call** (the last three rows) misses `closure_cache`, so `op_pcall` takes
  the prototype from the prototype cache (`pcall_callee_by_proto`, about 38 instructions). After a
  collector step, which empties both caches, the first call takes the general call and caches the
  prototype again, and every 64th miss takes it too, which caches a closure that is called again.
- **What remains of `pcall(function() return i end)`** is as on master: creating the closure and its
  upvalue, which leaves the threaded interpreter for the slow loop on every iteration (`op_misc`,
  `fast_closure`, about 330 instructions with `execute_from` and the re-entry), and closing the
  upvalue (about 100).

Fixed-seed instructions of every workload against master `6322c9d` (#129's method, median of seeds
1–3), default build and `jit`: `callbacks` 0.959× and 0.959× (its `pcall` bodies), `closures`
0.974× and 0.975×, `sort` 1.011× and 1.011× (the entry from Rust), `coroutines` 1.009× and 1.015×
(the entry from Rust and `State::execute_protected` around every resume's run), `gc` 0.991× and
1.009×, all others between 0.9997× and 1.008×.

## #161: coroutine switches

Per operation, `instructions:u` minus a script with the same setup and no loop; rust-lua with a
fixed seed, Lua 5.5.1 the median of 5 runs. The first two rows are #161's scripts (1,000,000
iterations, `co` a `coroutine.wrap` that yields 1, and a coroutine that yields `a + 1, b` back to
`coroutine.resume(co, i, 2)`), the others #147's:

| Operation | Lua 5.5.1 | master `853f279` | #161 | #161 `jit` |
|---|---:|---:|---:|---:|
| `co()`, a `wrap` round trip | 821 | 1,453 | 1,374 | 1,387 |
| `coroutine.resume(co, i, 2)`, two values each way | 1,109 | 1,690 | 1,611 | 1,623 |
| resume/yield round trip (`co_pingpong`) | 1,113 | 1,726 | 1,649 | 1,661 |
| generator value (`co_generator`, a `wrap` in a generic `for`) | 892 | 1,573 | 1,493 | 1,521 |
| short-lived `coroutine.wrap(f)(i)` (`co_short`) | 2,683 | 3,729 | 3,741 | 3,751 |

- **A yield no longer calls `coroutine.yield`.** `op_yield` (68 instructions) pushes the call's
  frame and records the count of values, where the exit used to go through `precall_rust_fast`
  (the function's lookup and indirect call), `yield_` and `yield_k`: 36 fewer per yield. A first
  version checked the stack room against `FastCtx::fast_stack_limit`, which keeps room for another
  256-slot window. A suspended coroutine's stack has 264 slots, so every yield of two or more values
  failed the check and paid for `op_yield` before taking the general call (the second row was 40
  instructions dearer than master); the frame needs only `LUA_MINSTACK` and the extra slots.
- **A resume starts from the frame parked at the yield.** It skips `load_frame` (the closure, its
  prototype and the prototype cache) and, in `try_prep_fast_yield_resume`, the closure lookup and
  instruction read that prove the yield was an `OP_CALL`: 43 fewer per resume. Checking that the
  parked frame still holds (frame 1 runs its closure, no upvalue was joined) costs 6 of them;
  filtering the `Option<Frame>` with closures cost 20, because it copied the 72-byte frame twice.
- **Short-lived coroutines pay 12 more** (`co_short`): none of them yields, but `State::resume`
  inlines the larger resume path, and its start path (`self.call`, the result match) and
  `execute_from` compile to a few more instructions. That is 0.3% of such a coroutine; `gc`, which
  makes many of them, runs 1.005× the instructions with `jit`.
- **What keeps the switch above Lua 5.5.1.** Self costs of a `wrap` round trip (1,374): `State::resume`
  328 (two thread swaps with the argument and result moves, two paired arena lookups with generation
  checks, the resumers list, `run_resume`), `execute_from` 189 on the main thread (the exit for the
  Rust call and `precall_rust_fast`) and 165 on the coroutine (its start, the safe point and the
  yield), `exec_threaded` 188 (two entries with `FastCtx` and `FastState` at 17 stores each, two
  exits), `op_call` 77, `aux_wrap` 72 (its upvalue through the frame and the stack), `op_yield` 68,
  the four field lookups of `coroutine.yield` 190 (`op_gettabup`, `op_getfield`; #156), and the
  rest of the loop 92. Lua 5.5.1 also runs the coroutine in a `luaV_execute` of its own (`resume`,
  `unroll`), but its exits and entries are cheap: calling a C function (`luaD_precall`) and starting
  `luaV_execute` load a few fields, and `setjmp`/`longjmp` carry the yield. Reaching it needs the
  threaded interpreter to switch threads inside one run (#161's goal). The run borrows the running thread's stack, frames, top, open upvalues and counters
  one by one (`FastCtx`, `FastState`), so a switch would have to exchange all of them in place, with
  frames that mark the resume for errors and yields (like #159's `PCALLED`) and the general path for
  hooks, continuations and nested runs; every field `FastCtx` gains costs each Rust-to-Lua call
  (#159's two cost `sort` 1.1%).

Wall clock in the README benchmarks (64-byte aligned, five timed runs, back to back with v2.0.3):
`bench/coroutines.lua` 0.659 s in the default build and 0.664 s with `jit` (#159's run: 0.723 s and
0.688 s; Lua 5.5.1 0.554 s), 1.19× and 1.20× of Lua 5.5.1 (was 1.32× and 1.26×);
`coroutine_loops` unchanged at 0.645 s and 0.527 s.

Fixed-seed instructions of every workload against master `853f279` (#129's method, median of seeds
1–3), default build and `jit`: `coroutines` 0.960× and 0.959×, `gc` 0.989× and 1.005×, all others
between 0.9994× and 1.0033×.

## #151: cheaper coroutine creation

Two further reductions on short-lived coroutine creation (300,000 iterations, `perf stat -e instructions:u`
minus an empty script, median of 3 runs on release CLI builds):

| Operation | master `7393e24` | Part 1 (in-place create/wrap) | Part 1 + Part 2 (fixed strings) |
|---|---:|---:|---:|
| `coroutine.wrap(f)(i)` (per iter) | 3,777 | 3,599 (−178) | 3,276 (−501, −13.3%) |
| `coroutine.create(f)` + `resume` (per iter) | 3,584 | 3,441 (−143) | 3,163 (−421, −11.7%) |

- **Part 1 — in-place `coroutine.create` and `coroutine.wrap`.** Both are registered as `FastFn`
  variants (`CoCreate`, `CoWrap`) and run in place from `op_call_fast` (and `op_tailcall` /
  `exec_fast`) when `f` is a Lua or Rust function, `no_gc_stress`, `heap.debt() > bytes` and
  `heap.has_headroom(bytes)`, avoiding the `FastExit::RustCall` exit and re-entry on every
  allocation that does not trigger a collection or memory-limit check.
- **Part 2 — fixed strings (`luaC_fix`).** Strings the state holds for its whole life (`__mode`,
  `__gc`, metamethod names, type names and the memory-error message) are marked `Color::Fixed`
  (`Heap::fix_string`, `Age::Old`, off the young list), skipped by marking and never swept, and
  removed from `State::with_roots` and `Heap::mark_roots`. Measured with `valgrind --tool=callgrind`
  on 50,000 iterations of `coroutine.wrap(f)(i)` (8,335 `Heap::step` calls):
  - `Heap::mark_roots` self: 1,421 → 329 instructions/step (−76.8%; inclusive 2,534 → 794).
  - `State::with_roots` self: 1,471 → 1,318 instructions/step (−10.4%; inclusive 7,675 → 5,765,
    −24.9%).

Benchmark totals (`perf stat -e instructions:u`, release CLI): `bench/gc.lua` 5,607M → 5,383M
(−4.0%), `bench/binarytrees.lua` 10,596M → 10,596M, `bench/closures.lua` 5,486M → 5,391M (−1.7%),
`bench/coroutines.lua` 8,216M → 8,155M (−0.7%, median of 5 runs).

Fixed-seed instructions (#129's method, median of seeds 1–3) against master `7393e24`, default
build and `jit`: `wrap(f)(i)` 3,763 → 3,276 and 3,771 → 3,280 per operation, `create` + `resume`
3,612 → 3,148 and 3,597 → 3,171; `gc` 0.980× / 0.993×, `coroutines` 0.985× / 0.986×, `closures`
0.995× / 0.995×; the highest workload is `nbody` at 1.0024×. `binarytrees` runs 1.0007× / 1.0013×:
`State::op_setlist`, the general `SETLIST` path that every `{left, right}` constructor takes, costs
exactly 2 instructions more per call with unchanged callees (codegen of a function this change does
not touch), which outweighs the collector's savings there.

What remains of `wrap(f)(i)`'s gap to Lua 5.5.1 (3,280 against 2,685 per operation, callgrind,
inclusive): the collector is now cheaper than Lua 5.5.1's (959 against `luaC_step`'s 1,026); the call
of the `wrap` function, with its resume, thread switch and return, costs 858 against `luaB_auxwrap`'s
556 (+302, #162); everything else (the main loop, creating the closure and the thread, the
`coroutine.wrap` field lookup, which the hash-lookup handlers left over from #156 make dearer) costs
1,463 against 1,103 (+360).

## #162: flat coroutine switches inside `execute_from`

Simple coroutine resumes, `coroutine.wrap` calls (including generic `for` `OP_TFORCALL`), yields,
and returns now switch threads inside the same `State::execute_from` loop without starting a nested
`execute_protected` / `execute_from` run or adding fields to `FastCtx` / `FastState`
(`docs/vm.md`, "Flat coroutine switches").

Per operation, `LC_ALL=C perf stat -x, -e instructions:u` minus an empty loop script (median of 3
runs on the release CLI, compared back to back against `master` `4c116da`):

| Operation | Lua 5.5.1 | `master` (default) | #162 (default) | Change | `master` (`jit`) | #162 (`jit`) | Change |
|---|---:|---:|---:|---:|---:|---:|---:|
| `co()`, `wrap` yielding `1` (1M) | 792 | 1,307 | 1,051 | −19.6% | 1,334 | 1,068 | −19.9% |
| `s = s + g(i)`, `wrap` yielding `a + 1` (1M) | 907 | 1,437 | 1,156 | −19.6% | 1,449 | 1,177 | −18.8% |
| `coroutine.resume(co, i, 2)`, two values each way (1M) | 1,298 | 1,925 | 1,442 | −25.1% | 1,877 | 1,457 | −22.4% |
| resume/yield ping-pong (`bench/coroutines.lua` part 1, 3M) | 1,092 | 1,579 | 1,308 | −17.2% | 1,606 | 1,325 | −17.5% |
| generator value (`bench/coroutines.lua` part 2, 1.5M) | 862 | 1,425 | 1,091 | −23.4% | 1,469 | 1,143 | −22.2% |

Benchmark totals (`perf stat -e instructions:u`, release CLI):

| Workload | `master` (default) | #162 (default) | Ratio | `master` (`jit`) | #162 (`jit`) | Ratio |
|---|---:|---:|---:|---:|---:|---:|
| `bench/coroutines.lua` | 8,222 M | 6,763 M | 0.8225× | 8,178 M | 6,930 M | 0.8474× |
| `bench/sort.lua` | 10,052 M | 10,052 M | 0.9999× | 10,133 M | 10,131 M | 0.9998× |
| `bench/callbacks.lua` | 5,820 M | 5,820 M | 1.0000× | 5,889 M | 5,899 M | 1.0018× |
| `bench/fib.lua` | 9,198 M | 9,198 M | 1.0000× | 9,198 M | 9,198 M | 1.0000× |

All other `bench/*.lua` workloads stay between 0.958× and 1.005× in the default build (`gc`
0.9997×/1.0003× over 5 runs).

Fixed-seed instructions (#129's method, median of seeds 1–3) against master `4c116da`, default build
and `jit`: `wrap` round trip 1,378 → 1,107 and 1,392 → 1,126 per operation (target ≤ 1,050, missed);
two values each way 1,616 → 1,251 (−22.6%) and 1,629 → 1,282; ping-pong 1,651 → 1,365 (−17.3%,
target −20%, missed) and 1,664 → 1,398; generator 1,497 → 1,163 (−22.3%) and 1,527 → 1,201.
`coroutines` 0.828× / 0.840×, `sort` 1.0001× / 1.0000×, `callbacks` 1.0005× / 1.0020×. The highest
workload is `jit/for_ipairs` at 1.0147× in the default build (`for_pairs`, `for_next` 1.0124×): an
`OP_TFORCALL` of a Rust iterator now reads the function to recognise a `wrap` function before
calling it, a few instructions on every step of a generic `for` over `next`, `pairs` or `ipairs`.

- **What was removed.** On a `wrap` round trip (`s = s + g(i)`), `State::resume` (370), `aux_wrap`
  (72), and the second `execute_from` entry (168) disappear; `State::execute_from` now carries the
  entire flat switch in 522 instructions (down from 820 across those four functions, −298). Parking
  the resumer's `Frame` in `ThreadInner::parked` keeps `FlatResume` at 16 bytes, omitting the
  resumer's `CallInfo::rust` on the hot path (materialized lazily by `State::materialize_flat_frame`
  for `debug` inspection and cold error/hook paths) removes frame pushes/pops, and
  `run_threaded_direct` skips `pending.take()` and redundant `run_fast_step` checks on each flat
  switch.
- **What remains of the gap to Lua 5.5.1** (callgrind of `s = s + g(i)`, 50,000 iterations, default
  build, per iteration):

| Part | Instructions |
|---|---:|
| `State::execute_from`: two `run_threaded_direct` `FastCtx` setups (~90), `aux_wrap` lookup, two `get2_mut` thread swaps, `Frame` parking/restoring, `resumers`/`flat_resumes` push/pop, arg/result moves | 522 |
| `exec_threaded`: two entries (`proto_cache` lookup, `FastState` setup, 256-slot window split) and two exits | 188 |
| `coroutine.yield` lookup (`op_gettabup` 85, `op_getfield` 75; #156) | 160 |
| `op_call` (78) + `op_yield` (66) | 144 |
| loop & arithmetic (`op_add` 34, `op_move` 45, `op_addi` 29, `op_jmp` 19, `op_forloop` 42) | 169 |

Crossing the boundary between `exec_threaded` and `execute_from` twice per round trip (`FastCtx`
setup + `exec_threaded` entry/exit ≈ 278 instructions) plus the two arena `get2_mut` thread swaps
and 64-byte `Frame` copies make up the bulk of the remaining difference against Lua 5.5.1. Eliminating
the `exec_threaded` exit would require `FastCtx`/`FastState` to own or switch the running thread
directly, which would add fields to every Rust-to-Lua call.

## Per-operation costs against Lua 5.5.1

Where the gap of #147's five workloads stood at its close (2026-12-16, master `bfb4cf3`), per
operation in `instructions:u` (fixed hash seed for rust-lua), next to the numbers #147 started from.
Rows marked "re-measured" are from this date; the others are the final measurement of the child
issue named, whose section above has the details.

| Part | Lua 5.5.1 | rust-lua at #147's start | rust-lua now | Issue |
|---|---:|---:|---:|---|
| call to another Lua function `s = s + f(i)` (re-measured) | 189 | 369 | 292 | #148, #160 |
| method call `v:len2()` → `self:dot(self)` (re-measured) | 958 | 1,602 | 1,316 | #148, #156 |
| `o:value()` through a 3-level `__index` chain (re-measured) | 469 | 902 | 673 | #148 |
| `a == b` with `__eq`, two field compares (re-measured) | 658 | 1,373 | 885 | #150, #156 |
| `acc + v` with `__add` | 2,439 | 2,937 | 2,247 | #150 |
| comparator call in `table.sort` | 382 | 662 | 491 | #116 |
| append `t[#t + 1] = v` | 243 | 324 | 234 | #152, #156 |
| Rust function `type(i)` | 258 | 636 | 221 | #149 |
| `setmetatable({}, mt)` | 333 | 570 | 316 | #149 |
| `pcall(function(x) return x end, i)` | 633 | 1,445 | 606 | #159 |
| resume/yield round trip (`bench/coroutines.lua` part 1) | 1,113 | 1,632 | 1,365 | #118, #161, #162 |
| generator value (`bench/coroutines.lua` part 2) | 910 | 1,573 | 1,163 | #161, #162 |
| short-lived `coroutine.wrap(f)(i)` | 2,683 | 3,913 | 3,276 | #151 |

Wall clock in the README benchmarks (64-byte aligned builds, #146), Lua 5.5.1 = 1.00×, default / `jit`:

| Workload | At #147's start | Now |
|---|---:|---:|
| `methods` | 1.15× / 1.18× | 0.91× / 0.94× |
| `coroutines` | 1.23× / 1.24× | 1.07× / 1.06× |
| `closures` | 1.36× / 1.38× | 1.14× / 1.14× |
| `sort` | 1.40× / 1.42× | 1.19× / 1.17× |
| `fib` | 1.23× / 1.33× | 1.25× / 1.26× |

Only `methods` reached #147's target of 1.00×; the owner accepted each child's documented blocker.
What the rest has in common is the cost of a call between different functions: the safe-Rust
256-register window switches twice per call where `lvm.c` moves `base` (#148, about 50 instructions
per call), the threaded run's frame set-up for calls from Rust (#116, about 45 stores), the hash
lookups of `GETFIELD`/`GETTABUP` that save 5-6 registers (#156), and for coroutines the switch
itself (#162). `fib` is all calls and returns; `sort` is all comparator calls from Rust.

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

