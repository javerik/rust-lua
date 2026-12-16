# Embedding `rust-lua` on bare-metal (`no_std`) targets

`rust-lua` is `#![no_std]` and requires only `alloc`. It contains zero `unsafe` code (`unsafe_code = "forbid"`), and can be stripped down via additive Cargo features to fit comfortably on 32-bit microcontrollers such as the ESP32-C3 (400 KiB SRAM, 4 MiB flash).

See [`examples/qemu-riscv32/`](../examples/qemu-riscv32/) for a complete, runnable bare-metal firmware verified in CI on `qemu-system-riscv32`.

## Supported bare-metal targets

CI verifies compilation (`cargo xtask ci no-std`) across all 11 `no_std` feature combinations (including `jit`) on the host and three 32-bit bare-metal targets, and executes the smoke firmware on `riscv32imc-unknown-none-elf` (`cargo xtask ci qemu`):

| Target | Example hardware | Atomics (`target_has_atomic = "ptr"`) | CI coverage |
|---|---|---|---|
| `riscv32imc-unknown-none-elf` | ESP32-C3 | None (`portable-atomic` fallback) | Compile (`no-std`) + QEMU execution (`test:qemu`) |
| `riscv32imac-unknown-none-elf` | ESP32-C6, RP2350 (Hazard3) | Native 32-bit atomics | Compile (`no-std`) |
| `thumbv7em-none-eabihf` | STM32F4 / F7 / H7, nRF52840 | Native 32-bit atomics | Compile (`no-std`) |

Install the targets once with:

```sh
rustup target add riscv32imc-unknown-none-elf riscv32imac-unknown-none-elf thumbv7em-none-eabihf
```

## Cargo features for footprint control

By default `rust-lua` enables `default = ["std", "libs", "compiler"]`. On bare-metal targets, disable default features and enable only what your firmware needs:

```toml
# Full no_std (all no_std standard libraries + Lua source compiler)
[dependencies]
rust-lua = { version = "2", default-features = false, features = ["libs", "compiler"] }

# Minimal: core VM + base library + precompiled binary chunk loader (`luac5.5`)
[dependencies]
rust-lua = { version = "2", default-features = false }

# Custom subset: e.g. base + string + math, loading precompiled binary chunks
[dependencies]
rust-lua = { version = "2", default-features = false, features = ["lib-string", "lib-math"] }
```

Without `compiler`, source strings fail with `ErrorKind::Syntax`, while precompiled binary chunks produced by `luac5.5` (or `string.dump`) still load and run through the bytecode verifier.

## Global allocator setup

`rust-lua` allocates through Rust's standard `alloc` crate, so your firmware supplies a `#[global_allocator]` backed by a static RAM pool. A typical setup using [`embedded-alloc`](https://crates.io/crates/embedded-alloc) (`LlffHeap`) and `riscv` (`critical-section-single-hart`) is shown in [`examples/qemu-riscv32/src/allocator.rs`](../examples/qemu-riscv32/src/allocator.rs):

```rust
use core::mem::MaybeUninit;
use core::ptr::addr_of_mut;
use embedded_alloc::LlffHeap as Heap;

const HEAP_SIZE: usize = 256 * 1024;
static mut HEAP_MEM: [MaybeUninit<u8>; HEAP_SIZE] = [MaybeUninit::uninit(); HEAP_SIZE];

#[global_allocator]
static HEAP: Heap = Heap::empty();

fn init_heap() {
    unsafe {
        HEAP.init(addr_of_mut!(HEAP_MEM) as usize, HEAP_SIZE);
    }
}
```

### Standard I/O without `std`

Without the `std` feature, there is no host console. Redirect `print` and warnings with [`Lua::set_stdout`](../crates/rust-lua/src/api/mod.rs) and `Lua::set_stderr` to forward bytes to your UART, RTT, or ring buffer:

```rust
lua.set_stdout(|bytes| {
    for &b in bytes {
        uart_write_byte(b);
    }
});
```

## The `unsafe-assume-single-core` assumption

Targets with native pointer-sized atomics (`riscv32imac-unknown-none-elf`, `thumbv7em-none-eabihf`, hosts) use `core::sync::atomic::AtomicBool` and `alloc::sync::Arc` directly (`crates/rust-lua/src/atomics.rs`).

Targets without atomic instructions — such as `riscv32imc-unknown-none-elf` (ESP32-C3), where `target_has_atomic = "ptr"` is unset — compile the `portable-atomic` and `portable-atomic-util` fallback with `features = ["unsafe-assume-single-core"]` (`crates/rust-lua/Cargo.toml`):

- `portable-atomic` emulates atomic operations by masking interrupts with the privileged `csrrci` instruction on `mstatus`, without depending on `critical-section`.
- **Assumptions required for soundness:**
  1. The code runs on a **single core** (no concurrent second core accessing the same `InterruptHandle` / `Arc`).
  2. The code runs in a **privileged mode** (RISC-V machine mode) where `mstatus` can be modified.
- This matches the assumption made by `esp-hal` for single-core RISC-V chips like the ESP32-C3. Running on a **multi-core** target without atomic instructions would violate `unsafe-assume-single-core` and requires a `critical-section`-backed atomic implementation instead.

## Configuring safety limits

Default Lua 5.5 limits (`LUAI_MAXCCALLS = 200`, `LUAI_MAXSTACK = 1_000_000`, unlimited heap) are sized for desktop processes, not microcontrollers. Always configure `LuaBuilder` on constrained targets:

```rust
use rust_lua::Lua;

let mut lua = Lua::builder()
    .max_c_calls(20)       // bounds Rust call stack (~17–19 KiB peak in release)
    .max_lua_stack(256)    // bounds Lua value stack (256 * 16 B = 4 KiB)
    .memory_limit(64 * 1024) // soft heap estimate limit (~130 KiB true peak measured)
    .build();
```

- Exceeding `max_c_calls` raises a catchable `C stack overflow` (or `pattern too complex` / `bad binary format (too many nested functions)`).
- Exceeding `max_lua_stack` raises `stack overflow`.
- Exceeding `memory_limit` runs an emergency full GC (without finalizers) and, if still over budget, raises `ErrorKind::Memory` (`not enough memory`, no message handler, no traceback).

## Measured footprint (`riscv32imc-unknown-none-elf`)

All numbers below were measured from [`examples/qemu-riscv32/`](../examples/qemu-riscv32/) compiled for `riscv32imc-unknown-none-elf` with `opt-level = "s"`, `lto = "fat"`, `codegen-units = 1`, `panic = "abort"`, `debug = false`, running on `qemu-system-riscv32 -machine virt -bios none -nographic` (`rustc 1.99.1`, `embedded-alloc 0.7.0` `LlffHeap`), on rust-lua 2.0.3 with `master` at `611611f`, re-measured on 2026-12-08.

### Flash size

| Configuration | `.text` (+ `.init.rust`) | `.rodata` | Code + `.rodata` | `.eh_frame`* |
|---|---:|---:|---:|---:|
| Full (`libs,compiler`) | 554,578 B (541.6 KiB) | 72,404 B (70.7 KiB) | **626,982 B (612.3 KiB)** | 55,908 B |
| Minimal (`default-features = false`, binary chunks) | 295,266 B (288.3 KiB) | 45,100 B (44.0 KiB) | **340,366 B (332.4 KiB)** | 29,100 B |

\* `.eh_frame` unwind tables are emitted by default even under `panic = "abort"`; passing `-C force-unwind-tables=no` or discarding `.eh_frame` in the linker script removes them when stack unwinding is unused.

### RAM usage

The firmware links `.data`, `.bss` (including a 300 KiB static heap pool), and the Rust stack into a single 400 KiB `RAM` region (`examples/qemu-riscv32/memory.x`).

| Measurement | `Lua::used_memory()` estimate | Counting allocator (`Layout::size`) | `LlffHeap::used()` | Stack peak | Total peak RAM* |
|---|---:|---:|---:|---:|---:|
| `Lua::empty()` baseline | 2,552 B (2.5 KiB) | 6,616 B (6.5 KiB) | 6,616 B (6.5 KiB) | — | — |
| Minimal `Lua::new()` baseline (base lib) | 6,030 B (5.9 KiB) | 11,160 B (10.9 KiB) | 11,160 B (10.9 KiB) | — | — |
| Minimal binary-chunk smoke run | — | 19,474 B (19.0 KiB) | 19,480 B (19.0 KiB) | 5,512 B (5.4 KiB) | **25,048 B (24.5 KiB)** |
| Full `Lua::new()` baseline (all `no_std` libs) | 20,930 B (20.4 KiB) | 40,430 B (39.5 KiB) | 40,432 B (39.5 KiB) | — | — |
| Full smoke suite + OOM stress (`max_c_calls(20)`) | — | 108,311 B (105.8 KiB) | 108,316 B (105.8 KiB) | 17,648 B (17.2 KiB) | **126,020 B (123.1 KiB)** |

\* Total peak RAM = static non-heap `.data`/`.bss` (56 B) + `LlffHeap::used()` peak + measured stack high-water mark, well inside the ESP32-C3's 400 KiB SRAM budget.

### `memory_limit` estimate vs. true heap peak

`LuaBuilder::memory_limit` enforces the interpreter's internal byte estimate (`Lua::used_memory()`). It does not account for `Vec`/arena slab spare capacity, transient dual-buffer occupancy during `realloc` doubling, `Rc`/`Arc` headers, or allocator block headers.

Measured on `riscv32imc-unknown-none-elf` with a configured limit of **53,698 B** (`Lua::new()` baseline estimate 20,930 B + 32 KiB):

| Workload | Configured limit | True peak (`Layout::size`) | `LlffHeap::used()` peak | Ratio (true / limit) | Overshoot |
|---|---:|---:|---:|---:|---:|
| `string.rep('a', 200000)` (pre-checked bulk alloc) | 53,698 B | 49,082 B | 49,084 B | 0.91x | **0 B** |
| Pure table-array growth (`t[i] = i`) | 53,698 B | 104,500 B | 104,508 B | **1.95x** | +50,802 B (+49.6 KiB) |
| Table + string growth (`t[i] = string.format(...)`) | 53,698 B | 108,311 B | 108,316 B | **2.02x** | +54,613 B (+53.3 KiB) |

At rest, true heap usage is **~1.9x** `Lua::used_memory()` (`Lua::new()` full: 39.5 KiB vs. 20.4 KiB; minimal: 10.9 KiB vs. 5.9 KiB). Under incremental table and string growth up to the limit, transient doubling peaks reach **~2.0x** the configured `memory_limit`. Budget roughly **2.5x headroom** (set `memory_limit` to ~40% of your physical heap pool) so a real global-allocator OOM abort cannot happen before `ErrorKind::Memory` triggers.

### Release stack bytes per C-call level

Measured on `riscv32imc-unknown-none-elf` (`opt-level = "s"`, fat LTO) by watermarking the stack (`0xA5A5_A5A5`) and comparing the high-water mark at `max_c_calls(20)` versus `max_c_calls(30)` (delta across 10 re-entrant C-call levels):

| Re-entrant recursion path | Peak at `max_c_calls(20)` | Peak at `max_c_calls(30)` | Delta (10 levels) | Bytes per C-call level |
|---|---:|---:|---:|---:|
| `pcall` recursion | 17,536 B (17.1 KiB) | 24,736 B (24.2 KiB) | 7,200 B | **720 B** |
| `coroutine.resume` recursion | 17,840 B (17.4 KiB) | 25,200 B (24.6 KiB) | 7,360 B | **736 B** |
| `__index` metamethod recursion | 18,976 B (18.5 KiB) | 26,976 B (26.3 KiB) | 8,000 B | **800 B** |

In release builds (`opt-level = "s"`), each re-entrant C-call level uses **~720–800 B** of Rust stack on 32-bit RISC-V (compared with ~9.2 KiB per level in x86-64 debug builds). As a rule of thumb, reserve **~1 KiB per `max_c_calls` level plus ~4 KiB base overhead** — a 28–32 KiB stack comfortably accommodates `max_c_calls(20)`.

## Running the QEMU smoke firmware locally

```sh
# Install the target and QEMU (Debian/Ubuntu: qemu-system-riscv or qemu-system-misc; Arch: qemu-system-riscv)
rustup target add riscv32imc-unknown-none-elf

# Run via xtask (builds release firmware, runs under QEMU with 60s timeout, writes target/junit/qemu.xml).
# If examples/qemu-riscv32/Cargo.lock records an older rust-lua than the workspace version (after a
# version bump), it first runs `cargo update -p rust-lua` on the firmware and leaves the updated
# lock file for you to commit; the firmware build itself stays `--locked`.
cargo xtask ci qemu

# Or run the minimal binary-chunk build directly inside examples/qemu-riscv32/
cd examples/qemu-riscv32
cargo build --release --no-default-features
qemu-system-riscv32 -machine virt -bios none -nographic -kernel target/riscv32imc-unknown-none-elf/release/qemu-riscv32 </dev/null
```
