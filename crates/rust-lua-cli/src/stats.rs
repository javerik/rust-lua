//! The opcode histogram dump of the `opcode-stats` feature.
//!
//! When the interpreter ends normally (after the script, the REPL or an
//! error) and the environment variable [`ENV_VAR`] names a file, it writes
//! [`Lua::opcode_stats`] there as JSON: the total, every executed opcode
//! sorted by count, and the [`TOP_PAIRS`] most frequent pairs of consecutive
//! opcodes. Nothing is written when the script ends the process with
//! `os.exit`. Lua's own output is not touched; a failure to write is
//! reported on stderr and does not change the exit status.

use std::fmt::Write as _;

use rust_lua::Lua;

/// The environment variable naming the output file.
pub const ENV_VAR: &str = "RUST_LUA_OPCODE_STATS";
/// How many pairs the dump lists.
pub const TOP_PAIRS: usize = 50;

/// Writes the histogram of `lua` to the file named by [`ENV_VAR`], if set.
pub fn dump(lua: &Lua) {
    let Some(path) = std::env::var_os(ENV_VAR) else {
        return;
    };
    if let Err(e) = std::fs::write(&path, to_json(lua)) {
        eprintln!(
            "rust-lua: cannot write opcode stats to {}: {e}",
            std::path::Path::new(&path).display()
        );
    }
}

/// The histogram of `lua` as a JSON document. Opcode names are plain ASCII
/// (`luac5.5 -l` spelling), so they need no escaping.
fn to_json(lua: &Lua) -> String {
    let stats = lua.opcode_stats();
    let mut json = format!("{{\n  \"total\": {},\n  \"opcodes\": [", stats.total());
    for (i, (op, n)) in stats.opcodes().iter().enumerate() {
        let sep = if i == 0 { "" } else { "," };
        let _ = write!(
            json,
            "{sep}\n    {{\"op\": \"{}\", \"count\": {n}}}",
            op.name()
        );
    }
    json += "\n  ],\n  \"pairs\": [";
    for (i, ((prev, op), n)) in stats.pairs().iter().take(TOP_PAIRS).enumerate() {
        let sep = if i == 0 { "" } else { "," };
        let _ = write!(
            json,
            "{sep}\n    {{\"prev\": \"{}\", \"op\": \"{}\", \"count\": {n}}}",
            prev.name(),
            op.name()
        );
    }
    json += "\n  ]\n}\n";
    json
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_lists_opcodes_and_pairs() {
        let mut lua = Lua::new();
        lua.reset_opcode_stats();
        lua.exec("for i = 1, 3 do end").unwrap();
        let json = to_json(&lua);
        assert!(
            json.starts_with("{\n  \"total\": 9,\n  \"opcodes\": [\n"),
            "{json}"
        );
        assert!(
            json.contains("{\"op\": \"LOADI\", \"count\": 3},"),
            "{json}"
        );
        assert!(
            json.contains("{\"op\": \"FORLOOP\", \"count\": 3}"),
            "{json}"
        );
        assert!(
            json.contains("{\"prev\": \"FORLOOP\", \"op\": \"FORLOOP\", \"count\": 2}"),
            "{json}"
        );
        assert!(json.ends_with("\n  ]\n}\n"), "{json}");
        let empty = to_json(&Lua::empty());
        assert_eq!(
            empty,
            "{\n  \"total\": 0,\n  \"opcodes\": [\n  ],\n  \"pairs\": [\n  ]\n}\n"
        );
    }
}
