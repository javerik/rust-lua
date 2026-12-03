//! UTF-8 encoding shared by the lexer (`\u{XXX}` escapes) and the `utf8`
//! library (`utf8.char`), so `lib-utf8` does not depend on the `compiler`
//! feature.

use alloc::vec::Vec;

/// Appends `x` (at most `0x7FFFFFFF`) in the original, up to 6-byte UTF-8
/// encoding (`luaO_utf8esc`).
pub(crate) fn push_utf8(out: &mut Vec<u8>, mut x: u32) {
    if x < 0x80 {
        out.push(x as u8);
        return;
    }
    let mut tail = [0u8; 6];
    let mut n = 0;
    let mut max_first = 0x3f; // largest value that fits in the first byte
    while x > max_first {
        tail[n] = 0x80 | (x & 0x3f) as u8;
        n += 1;
        x >>= 6;
        max_first >>= 1;
    }
    out.push(((!max_first << 1) | x) as u8);
    out.extend(tail[..n].iter().rev());
}
