# AGENTS.md

Guidance for coding agents (OpenCode and Claude Code) working in this repository. This file is the
single source of truth: `CLAUDE.md` only imports it (`@AGENTS.md`), so put every instruction here.

## Project

A memory-safe Lua 5.5 interpreter in Rust: the library crate `crates/rust-lua` (`#![no_std]` +
`alloc`, default features `std`, `libs`, `compiler`) and the CLI `crates/rust-lua-cli` (binary
`rust-lua`, the standalone interpreter and REPL of `lua.c`; passing the official suite is #17).
`xtask/` holds dev tasks. MSRV is 1.85 (the CLI's is 1.88, for ratatui), edition 2024,
`unsafe_code = "forbid"` workspace-wide.

Cargo features on `crates/rust-lua`: `std` (`io`/`os` and host OS integration), individual
`no_std` library features `lib-package`, `lib-coroutine`, `lib-string`, `lib-table`, `lib-math`,
`lib-utf8`, `lib-debug` (aggregate `libs`), `compiler` (lexer, parser, code generator; without it
only precompiled binary chunks load and text chunks fail with `ErrorKind::Syntax`), and
`opcode-stats`. The base library is always compiled in. Since 2.0.0 (#97), `default-features = false`
builds only the core VM, base library, and binary chunk loader — `no_std` callers that want the
standard libraries and source compiler must opt in with `features = ["libs", "compiler"]` (or
individual `lib-*` features).

The project is a **function-by-function port of the reference C implementation (Lua 5.5.1)**. The
installed `lua5.5` / `luac5.5` (in `/usr/bin`) are the authority for behaviour, limits, bytecode
and error-message text. Ported functions name their C counterpart (`luaV_execute`,
`luaD_precall`, `lbaselib.c`, ...) in their rustdoc; keep doing that.

## Commands

```sh
cargo build                                    # library + CLI (default members)
cargo test --workspace                         # all unit tests + doctests
cargo test -p rust-lua vm::tests::coroutine    # one test module (filter by path)
cargo test -p rust-lua --lib -- --exact compile::tests::golden::corpus_uses_every_opcode
cargo build -p rust-lua --no-default-features  # minimal no_std build (base lib + binary chunks)
cargo test -p rust-lua --no-default-features --features libs,compiler  # no_std VM tests
# Bare-metal target without atomic instructions (the ESP32-C3); covers the
# portable-atomic fallback of crates/rust-lua/src/atomics.rs. One-time:
# `rustup target add riscv32imc-unknown-none-elf`; `cargo xtask ci no-std` builds
# the minimal set, each `lib-*` alone, `libs,compiler`, and `opcode-stats` on
# both the host and `riscv32imc-unknown-none-elf`
cargo build -p rust-lua --target riscv32imc-unknown-none-elf --no-default-features
cargo run -p rust-lua --example embedding
# Opcode histogram (opt-in feature): JSON of executed opcodes and pairs at exit
cargo build --release -p rust-lua-cli --features opcode-stats
RUST_LUA_OPCODE_STATS=out.json target/release/rust-lua bench/nbody.lua

# CI checks, identical to GitLab CI (each also writes JUnit to target/junit/)
cargo xtask ci fmt       # cargo fmt --check
cargo xtask ci clippy    # clippy --workspace --all-targets -D warnings
cargo xtask ci no-std
cargo xtask ci test      # cargo-nextest + doctests
cargo xtask ci test --coverage   # the same run + target/coverage/ (Cobertura, lcov)
cargo xtask ci test --package rust-lua   # one package's runs, as the MSRV jobs do (rust-lua on
                                         # 1.85, rust-lua-cli on 1.88)
cargo xtask ci semver    # pinned cargo-semver-checks against the latest release tag

# Official Lua 5.5.1 test suite against the CLI (cached in .cache/lua-tests/, unpacked into
# target/lua-tests/; CI caches .cache/ with `when: always`)
cargo xtask lua-tests [file.lua ...] [--lua lua5.5] [--release] [--junit path]

# Speed against the reference: bench/*.lua on lua5.5 (or a pinned source build) and the release
# rust-lua; report in target/bench/ (manual `bench` CI job)
cargo xtask bench [workload ...] [--runs N] [--warmup N] [--reference path] [--build-reference]
#   (rust-lua is built with 64-byte function alignment in target/align-64/; --align BYTES or
#   --no-align to change it, #146)
# Profiling instead of timing (`profiling` Cargo profile = release + debug info): perf samples and
# folded stacks in target/bench/perf/, callgrind Ir of both interpreters in target/bench/callgrind/
cargo xtask bench --perf [workload ...]
cargo xtask bench --callgrind [workload ...]
```

`tests/lua-5.5/skip.txt` lists suite files the harness skips and line ranges it blanks
(`<file>:<first>-<last>`), with reasons; `all.lua` runs as the last case. The `lua-tests` CI job
is required: the suite must pass before CI publishes the CLI (`build:cli` artifact in every full
pipeline; the `publish` job uploads it to the package registry on `master` as `latest` and on a
`vX.Y.Z` tag as `X.Y.Z` with a release; the tag must match the workspace version). There are no
merge-request pipelines: a branch push runs only `fmt`, `clippy` and `test:stable` without coverage,
and the full set runs on `master`, `dev`, tags and API pipelines (`gw pipeline-run`, started by
`gw-done`) (#153).

## Architecture

Pipeline inside `crates/rust-lua/src`:

- `lex/` → `parse/` (AST in `parse/ast.rs`; nesting capped at 200 so hostile input can't overflow
  the Rust stack) → `compile/` (heap-independent `Proto`s in the exact Lua 5.5 instruction set;
  port of `lcode.c`/`lparser.c`). `lex`, `parse`, `compile` are `pub`.
- `value/`, `table/`, `heap/`, `number/`: the runtime data model. Values are 16-byte `Copy`;
  objects live in typed arenas and are referenced by generational `Gc` handles. A stale handle
  yields `StaleHandle`, never another object or a panic. The collector is stop-the-world mark &
  sweep with an explicit gray worklist; every object kind implements `Trace` and must mark any
  new value/handle fields.
- `vm/` (crate-internal, `pub(crate)`): `State` + per-coroutine `Thread`. Read `docs/vm.md`
  before touching it — it maps each file to its reference functions. Key invariants:
  - Lua→Lua calls don't recurse on the Rust stack; re-entry (metamethods, Rust functions calling
    Lua, resumes) goes through `State::call` and is counted against `LUAI_MAXCCALLS` (200).
  - Errors are `Result<_, LuaError>` (no longjmp). Yields are errors with `Status::Yield`; Rust
    functions that call Lua and must survive a yield use `call_k`/`pcall_k` with a
    `Continuation`, otherwise `call_noyield`.
  - GC runs only at safe points (`OP_NEWTABLE`, `OP_CONCAT`, `OP_CLOSURE`, vararg tables, Rust
    function calls, error messages). Values held only by Rust across a safe point must be rooted
    (`State::rust_roots`).
  - Standard libraries live in `vm/` too (`baselib.rs`, `loadlib.rs`, `corolib.rs`, shared
    helpers in `lauxlib.rs`/`builtins.rs`).
- `api/`: the public embedding API (`Lua`, `Chunk`, `Value`, `Table`, `Function`,
  `IntoLua`/`FromLua`, `Error`, `StdLib`) wrapping the VM. Every public item needs a doctest.

Known, intentional deviations from the reference (no string metatable yet, no `__gc`/`__mode`,
no debug hooks, ...) are listed in `docs/vm.md` and the `compile` module docs;
update those lists when closing one.

## Tests

- **Compiler tests** (`compile/tests/`) compare `luac5.5 -l -l` listings byte-for-byte (tabs and
  trailing spaces matter). The regeneration command (with the `sed` address filter) is in
  `compile/tests/mod.rs`; the conformance corpus is in `golden.rs`.
- **VM tests** (`vm/tests/`) are differential: a snippet's printed output and error message are
  compared with `printf '%s' "$SRC" | lua5.5 -` (chunk name `=stdin`; expected error is the first
  stderr line without the `lua5.5: ` prefix). Expected strings are embedded so CI needs no
  `lua5.5`. Every snippet also runs with `gc_stress` (collect at every safe point); a missing root
  shows up as `stale handle (interpreter bug)`.
- `vm/tests/depth.rs` checks all recursion limits on a 2 MiB thread in a debug build — new
  re-entrant paths must stay within it.

## Conventions

- Inside the library use `alloc::`/`core::` imports, not `std::`; anything needing an OS goes
  behind `#[cfg(feature = "std")]`.
- Commits are Conventional Commits scoped by area with the GitLab issue number, e.g.
  `feat(vm): add the base and package libraries (#10)`, `docs(changelog): ...`, `test(vm): ...`.
  Branches are `<issue>-<slug>`.
- Each delivered issue adds an entry to `CHANGELOG.md` (Keep a Changelog, `[Unreleased]`) and
  updates `README.md` status and the relevant `docs/*.md`.
- After a performance change is committed and pushed, update the benchmark chart in `README.md`
  (`docs/benchmarks.svg`) and the numbers next to it. Measure on one machine, back to back:
  `cargo xtask bench --json target/bench/current.json` and `cargo xtask bench --features jit --json
  target/bench/jit.json` on the branch, and the same (without `jit`) in a worktree of the latest
  release tag (`git worktree add <dir> vX.Y.Z`, then run with `XTASK_CACHE_DIR=<repo>/.cache` so
  the test-suite archive is reused). The bench builds align every function to 64 bytes (#146);
  a release whose xtask predates `--align` gets the same with `RUSTFLAGS="-C
  llvm-args=-align-all-functions=6" CARGO_TARGET_DIR=<dir>/target/align-64` in front of its
  `cargo xtask bench`. Then draw the chart with
  `cargo xtask bench-chart --previous <dir>/target/align-64/bench/results.json --current
  target/bench/current.json --jit target/bench/jit.json` (for such an older release; add
  `--previous-alignment 64`, and for a release with `--align` read `<dir>/target/bench/results.json`
  instead), update the `jit` table next to it, and
  commit the SVG as `docs(readme): update benchmark chart (#<iid>)`.
  Never edit the SVG by hand.
- Issues are tracked on GitLab (`git.javerik.dev/opensource/rust-lua`, milestone #1). The `gw-*`
  commands / `gitlab-workflow` skill (`.claude/skills/gitlab-workflow/`, registered in both
  `.claude/commands/` and `.opencode/commands/`) drive the issue workflow and need `GITLAB_URL`
  and `GITLAB_TOKEN`; all GitLab calls go through its `gw.py`.
