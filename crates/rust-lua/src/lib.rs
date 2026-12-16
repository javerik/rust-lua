//! A memory-safe Lua 5.5 interpreter written in Rust.
//!
//! The crate is `#![no_std]` and only needs `alloc`. The default `std` feature
//! enables the parts that need an operating system, such as the `io` and `os`
//! libraries.
//!
//! So far there are the compiler stages: the lexer ([`lex`]), the parser
//! ([`parse`]), which turns Lua 5.5 source into a syntax tree, and the
//! bytecode compiler ([`compile`]), which turns the tree into function
//! prototypes in the Lua 5.5 instruction set, with the code generation and
//! debug information of the reference. A crate-internal virtual machine
//! runs those prototypes with the Lua 5.5 semantics of operations,
//! metamethods, calls, errors, to-be-closed variables and coroutines (see
//! `docs/vm.md`). The public embedding API is [`Lua`] with [`Chunk`],
//! [`Value`], [`Table`], [`Function`], [`AnyUserData`], [`UserData`],
//! [`UserDataMethods`], the [`IntoLua`]/[`FromLua`] conversions and [`Error`].
//! See the project README for the status.

#![no_std]

extern crate alloc;

#[cfg(feature = "std")]
extern crate std;

mod api;
mod atomics;
mod chunkid;
pub mod compile;
#[cfg(feature = "compiler")]
pub mod lex;
mod number;
#[cfg(feature = "compiler")]
pub mod parse;
#[cfg(any(feature = "compiler", feature = "lib-utf8"))]
mod utf8;

// The runtime data model (#5), the virtual machine (#7) and the embedding
// API (#9).
mod heap;
mod table;
mod value;
#[allow(dead_code)]
mod vm;

#[cfg(feature = "opcode-stats")]
pub use api::OpcodeStats;
pub use api::{
    AnyUserData, Chunk, Error, ErrorKind, FromLua, FromLuaMulti, Function, InterruptHandle,
    IntoLua, IntoLuaMulti, Lua, LuaBuilder, StdLib, Table, Thread, UserData, UserDataMethods,
    Value,
};

/// The version of this crate.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The Lua language version this crate implements, as reported by `_VERSION`.
pub const LUA_VERSION: &str = "Lua 5.5";

/// The Lua release this crate follows (`LUA_RELEASE`): the reference
/// implementation whose behaviour, limits and messages it reproduces.
///
/// ```
/// assert_eq!(rust_lua::LUA_RELEASE, "Lua 5.5.1");
/// assert!(rust_lua::LUA_RELEASE.starts_with(rust_lua::LUA_VERSION));
/// ```
pub const LUA_RELEASE: &str = "Lua 5.5.1";

/// The copyright notice of the Lua release (`LUA_COPYRIGHT`), as
/// `lua5.5 -v` prints it.
///
/// ```
/// assert_eq!(
///     rust_lua::LUA_COPYRIGHT,
///     "Lua 5.5.1  Copyright (C) 1994-2026 Lua.org, PUC-Rio"
/// );
/// assert!(rust_lua::LUA_COPYRIGHT.starts_with(rust_lua::LUA_RELEASE));
/// ```
pub const LUA_COPYRIGHT: &str = "Lua 5.5.1  Copyright (C) 1994-2026 Lua.org, PUC-Rio";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lua_version_matches_reference() {
        assert_eq!(LUA_VERSION, "Lua 5.5");
    }

    #[test]
    #[allow(clippy::const_is_empty)]
    fn crate_version_is_set() {
        assert!(!VERSION.is_empty());
    }
}
