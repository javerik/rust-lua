//! The optional heap limit of the interpreter's state.
//!
//! The environment variable [`ENV_VAR`] gives the state a memory limit in
//! bytes ([`LuaBuilder::memory_limit`](rust_lua::LuaBuilder::memory_limit)),
//! so `cargo xtask bench --memory-limit` can time a memory-limited state the
//! way an embedder builds one. It is a benchmarking and debugging aid with no
//! counterpart in `lua.c`. Like `RUST_LUA_OPCODE_STATS`, it is not a `LUA_*`
//! variable, so `-E` does not turn it off.

use rust_lua::Lua;

/// The environment variable holding the limit in bytes.
pub const ENV_VAR: &str = "RUST_LUA_MEMORY_LIMIT";

/// A bare state (no standard libraries, like [`Lua::empty`]) with the limit
/// that [`ENV_VAR`] asks for, if any. Fails with the message to report when
/// the value is not a number of bytes.
pub fn empty_state() -> Result<Lua, String> {
    let limit = match std::env::var_os(ENV_VAR) {
        None => None,
        Some(value) => Some(parse(&value.to_string_lossy())?),
    };
    Ok(match limit {
        None => Lua::empty(),
        Some(bytes) => Lua::builder().libs([]).memory_limit(bytes).build(),
    })
}

/// Parses a limit: a decimal number of bytes, surrounding blanks allowed.
fn parse(value: &str) -> Result<usize, String> {
    value
        .trim()
        .parse()
        .map_err(|_| format!("invalid {ENV_VAR} value '{value}' (expected a number of bytes)"))
}

#[cfg(test)]
mod tests {
    use super::parse;

    #[test]
    fn limits_are_decimal_byte_counts() {
        assert_eq!(parse("268435456"), Ok(268_435_456));
        assert_eq!(parse(" 4096\n"), Ok(4096));
        assert_eq!(parse("0"), Ok(0));
        for bad in ["", "256M", "-1", "1e6", "0x100"] {
            let error = parse(bad).unwrap_err();
            assert!(error.contains("RUST_LUA_MEMORY_LIMIT"), "{error}");
        }
    }
}
