//! Printable chunk names for messages (`luaO_chunkid` in the reference).

use alloc::vec::Vec;

/// Maximum size of a chunk id, including the terminating NUL of the reference
/// implementation (`LUA_IDSIZE`). Ids therefore have at most 59 bytes.
const ID_SIZE: usize = 60;

const RETS: &[u8] = b"...";
const PRE: &[u8] = b"[string \"";
const POS: &[u8] = b"\"]";

/// Formats a chunk name (the `source` of a chunk) for messages:
///
/// - `=name` gives `name` (truncated to 59 bytes),
/// - `@file` gives `file` (keeping the end, with a `...` prefix if too long),
/// - anything else is chunk text and gives `[string "first line..."]`.
pub(crate) fn chunk_id(source: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(ID_SIZE);
    match source.split_first() {
        Some((b'=', rest)) => {
            out.extend_from_slice(&rest[..rest.len().min(ID_SIZE - 1)]);
        }
        Some((b'@', rest)) => {
            if rest.len() < ID_SIZE {
                out.extend_from_slice(rest);
            } else {
                let keep = ID_SIZE - 1 - RETS.len();
                out.extend_from_slice(RETS);
                out.extend_from_slice(&rest[rest.len() - keep..]);
            }
        }
        _ => {
            // Room for the text: prefix, "...", suffix and NUL take the rest.
            let room = ID_SIZE - (PRE.len() + RETS.len() + POS.len()) - 1;
            let newline = source.iter().position(|&c| c == b'\n');
            out.extend_from_slice(PRE);
            if source.len() < room && newline.is_none() {
                out.extend_from_slice(source);
            } else {
                let len = newline.unwrap_or(source.len()).min(room);
                out.extend_from_slice(&source[..len]);
                out.extend_from_slice(RETS);
            }
            out.extend_from_slice(POS);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::format;
    use alloc::string::String;

    fn id(source: &str) -> String {
        String::from_utf8(chunk_id(source.as_bytes())).unwrap()
    }

    #[test]
    fn literal_names() {
        assert_eq!(id("=stdin"), "stdin");
        assert_eq!(id("="), "");
        let long = format!("={}", "a".repeat(100));
        assert_eq!(id(&long), "a".repeat(59));
    }

    #[test]
    fn file_names() {
        assert_eq!(id("@script.lua"), "script.lua");
        let name = "d/".repeat(29) + "x"; // 59 bytes: fits
        assert_eq!(id(&format!("@{name}")), name);
        let name = "0123456789".repeat(6); // 60 bytes: too long
        assert_eq!(id(&format!("@{name}")), format!("...{}", &name[4..]));
        assert_eq!(id(&format!("@{name}")).len(), 59);
    }

    #[test]
    fn string_chunks() {
        assert_eq!(id("x = 1"), "[string \"x = 1\"]");
        assert_eq!(id(""), "[string \"\"]");
        assert_eq!(id("x = 1\ny = 2"), "[string \"x = 1...\"]");
        let text = "a".repeat(44); // shorter than the room (45): kept
        assert_eq!(id(&text), format!("[string \"{text}\"]"));
        let text = "a".repeat(45);
        assert_eq!(id(&text), format!("[string \"{text}...\"]"));
        let text = "b".repeat(100);
        assert_eq!(id(&text), format!("[string \"{}...\"]", "b".repeat(45)));
    }
}
