# API Stability Policy

This document defines what `rust-lua` guarantees under [Semantic Versioning 2.0.0](https://semver.org/spec/v2.0.0.html), what is excluded from those guarantees, and how compatibility is checked in CI.

## Covered public surface

The semver policy applies to the public Rust API of the `rust-lua` library crate (`crates/rust-lua`):

- The embedding API re-exported at the crate root: `Lua`, `LuaBuilder`, `Chunk`, `Value`, `Table`, `Function`, `Thread`, `AnyUserData`, `UserData`, `UserDataMethods`, `Error`, `ErrorKind`, `StdLib`, `InterruptHandle`, `IntoLua`, `FromLua`, `IntoLuaMulti`, `FromLuaMulti`, and (with the `opcode-stats` feature) `OpcodeStats`, plus the version constants (`VERSION`, `LUA_VERSION`, `LUA_RELEASE`, `LUA_COPYRIGHT`).
- The public compiler-stage modules: `rust_lua::lex`, `rust_lua::parse`, and `rust_lua::compile`.
- Cargo features of `rust-lua`: adding a feature or making a feature additive is a minor change; removing a feature or removing functionality from `default` features is a major (breaking) change.

## Semver rules

- **Major (`X.0.0`)**: breaking changes to the covered public API (removing or renaming public items, tightening trait bounds, changing signatures, removing Cargo features, or changing default features in a backwards-incompatible way).
- **Minor (`0.Y.0`)**: backwards-compatible additions (new types, methods, functions, Cargo features, new variants on `#[non_exhaustive]` enums, and MSRV bumps).
- **Patch (`0.0.Z`)**: backwards-compatible bug fixes, performance improvements, and documentation changes with no public API additions or MSRV bumps.

### `#[non_exhaustive]` enums

`Value`, `ErrorKind`, and `StdLib` are marked `#[non_exhaustive]`. Adding new variants to them is a minor change, not a breaking change; downstream `match` expressions must include a wildcard arm.

### Minimum Supported Rust Version (MSRV)

Raising `package.rust-version` (currently Rust 1.85) is a **minor** release, never a patch release, and does not require a major version bump. The `test:msrv` CI job builds and tests the library on the declared MSRV (`cargo xtask ci test --package rust-lua`).

The command-line interpreter `rust-lua-cli` is not covered by this policy and has its own, higher `rust-version` (currently Rust 1.88, for the ratatui version behind its `tui` feature). The `test:msrv-cli` CI job tests it on that version.

## Not covered by semver

The following follow the reference Lua release (`LUA_RELEASE`, currently Lua 5.5.1) or are implementation details, and may change in any release without a major version bump:

- **Error-message text**: syntax, load, runtime, and conversion error message strings follow the reference C implementation (`lua5.5`) and may be adjusted to match it more closely or track a new Lua release. Callers that branch on errors should inspect `Error::kind()` (`ErrorKind`) rather than parsing message text.
- **Bytecode format and instruction encoding**: binary chunks (`string.dump` / `undump`) and the Lua instruction layout follow the reference Lua release and are not guaranteed to be stable across Lua versions.
- **Unspecified Lua runtime details**: table traversal order (`next` / `pairs`), garbage collection timing and pause/step heuristics, and handle addresses formatted by `tostring`.
- **Internal and tooling crates**: `xtask` is unpublished development tooling, and the internal modules of `crates/rust-lua-cli` are not a public library API (the `rust-lua` binary's CLI flags and behaviour follow `lua.c`).

## Enforcement in CI

`cargo xtask ci semver` runs a pinned, checksum-verified `cargo-semver-checks` against the latest release tag (for example `v1.0.1`) and writes a JUnit report to `target/junit/semver.xml`.

- When the workspace version has the same major version as the latest release tag (for example `2.0.1` or `2.1.0` against `v2.0.0`), any unannounced breaking change fails the check.
- When the workspace version bumps the major version (for example `2.0.0` against `v1.0.1`), `cargo-semver-checks` recognizes the planned major release.

The `semver` job in `.gitlab-ci.yml` runs this check with full git history (`GIT_DEPTH: 0`) so the release tags are available, and is required in every full pipeline (`master`, `dev`, tags and API pipelines such as `gw pipeline-run`; branch pushes run only the light set, #153).
