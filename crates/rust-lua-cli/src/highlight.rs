//! A tolerant Lua 5.5 tokenizer for syntax highlighting.
//!
//! [`highlight`] splits source into classified byte ranges for the TUI's
//! editor, which colours the input while it is being typed. The library's
//! lexer ([`rust_lua::lex`]) is no help there: it stops at the first error
//! and reports lines, not byte spans. This tokenizer follows the same rules
//! as the reference lexer (`llex` in `llex.c`) for comments, long brackets,
//! strings, numerals and names, but it never fails:
//!
//! - an unterminated long string or long comment runs to the end of the
//!   input, and an unterminated short string to its unescaped line break
//!   (where `llex` reports `unfinished string`); both keep their class;
//! - a malformed numeral (`3e+`, `0x`), a stray symbol (`$`, a non-ASCII
//!   character outside strings and comments) and an invalid long bracket
//!   (`[=` without its second `[`) are [`Class::Error`], and tokenizing goes
//!   on after them.
//!
//! The only context it uses is lexical: `global` is a keyword where the
//! parser reads a declaration, and a name after `.` or `:` is a field or
//! method, never a [`Class::StdGlobal`]. Colours are the caller's business.

use std::ops::Range;

/// The class of a highlighted range.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Class {
    /// A reserved word (`and`, `while`, …), and `global` where it starts a
    /// declaration.
    Keyword,
    /// A short string: `"…"` or `'…'`.
    String,
    /// A long string: `[[…]]`, `[==[…]==]`.
    LongString,
    /// A numeral: decimal or hexadecimal, integer or float.
    Number,
    /// A short (`-- …`) or long (`--[[…]]`) comment.
    Comment,
    /// An operator or punctuation: `+`, `..`, `::`, `(`, `,`, ….
    Operator,
    /// A name that is neither a keyword nor a standard global.
    Identifier,
    /// A global of the standard libraries (`print`, `string`, `_G`, …).
    StdGlobal,
    /// Text the lexer rejects: a malformed numeral, an invalid long bracket
    /// or a character that starts no token.
    Error,
}

/// The reserved words of Lua 5.5 except `global`, which is reserved only in
/// declarations (see [`declares_global`]).
const KEYWORDS: [&str; 22] = [
    "and", "break", "do", "else", "elseif", "end", "false", "for", "function", "goto", "if", "in",
    "local", "nil", "not", "or", "repeat", "return", "then", "true", "until", "while",
];

/// The globals that the standard libraries define, as listed by `pairs(_G)`
/// in `lua5.5`. `arg` is left out: the standalone interpreter sets it, no
/// library does.
const STD_GLOBALS: [&str; 35] = [
    "_G",
    "_VERSION",
    "assert",
    "collectgarbage",
    "coroutine",
    "debug",
    "dofile",
    "error",
    "getmetatable",
    "io",
    "ipairs",
    "load",
    "loadfile",
    "math",
    "next",
    "os",
    "package",
    "pairs",
    "pcall",
    "print",
    "rawequal",
    "rawget",
    "rawlen",
    "rawset",
    "require",
    "select",
    "setmetatable",
    "string",
    "table",
    "tonumber",
    "tostring",
    "type",
    "utf8",
    "warn",
    "xpcall",
];

/// Splits `source` into classified, non-empty byte ranges, in order and
/// without overlaps. Whitespace (space, `\t`, `\n`, `\r`, `\v`, `\f`) is the
/// only text left uncovered. Every range starts and ends on a char boundary,
/// so `&source[range]` never panics.
///
/// It never fails: see the module documentation for incomplete or invalid
/// input.
pub fn highlight(source: &str) -> Vec<(Range<usize>, Class)> {
    let mut tokens = scan(source);
    resolve_names(source, &mut tokens);
    tokens
}

/// The first pass, `llex` without errors: every name is still an
/// [`Class::Identifier`].
fn scan(source: &str) -> Vec<(Range<usize>, Class)> {
    let src = source.as_bytes();
    let mut tokens = Vec::new();
    let mut pos = 0;
    while let Some(&c) = src.get(pos) {
        let start = pos;
        let class = match c {
            b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c => {
                pos += 1;
                continue;
            }
            b'-' if src.get(pos + 1) == Some(&b'-') => {
                pos = comment(src, pos + 2);
                Class::Comment
            }
            b'[' => match long_bracket(src, pos) {
                Bracket::Open { level, body } => {
                    pos = long_bracket_end(src, body, level);
                    Class::LongString
                }
                Bracket::Single => {
                    pos += 1;
                    Class::Operator
                }
                Bracket::Invalid { end } => {
                    pos = end;
                    Class::Error
                }
            },
            b'"' | b'\'' => {
                pos = short_string(src, pos);
                Class::String
            }
            b'0'..=b'9' => numeral(src, &mut pos),
            b'.' if src.get(pos + 1).is_some_and(u8::is_ascii_digit) => numeral(src, &mut pos),
            _ if is_alpha(c) => {
                pos += 1;
                while src.get(pos).is_some_and(|&c| is_alnum(c)) {
                    pos += 1;
                }
                Class::Identifier
            }
            _ => match operator_len(src, pos) {
                Some(len) => {
                    pos += len;
                    Class::Operator
                }
                None => {
                    // One whole character, so the range ends on a char
                    // boundary even for non-ASCII text.
                    pos += 1;
                    while !source.is_char_boundary(pos) {
                        pos += 1;
                    }
                    Class::Error
                }
            },
        };
        tokens.push((start..pos, class));
    }
    tokens
}

/// The second pass: classifies each name as a keyword, a standard global or
/// an identifier, from its text and its neighbours (comments skipped).
fn resolve_names(source: &str, tokens: &mut [(Range<usize>, Class)]) {
    let text = |token: &(Range<usize>, Class)| -> &str { &source[token.0.clone()] };
    for i in 0..tokens.len() {
        if tokens[i].1 != Class::Identifier {
            continue;
        }
        let word = &source[tokens[i].0.clone()];
        let class = if KEYWORDS.contains(&word) {
            Class::Keyword
        } else if word == "global" {
            let next = tokens[i + 1..].iter().find(|t| t.1 != Class::Comment);
            if next.is_some_and(|next| declares_global(text(next), next.1)) {
                Class::Keyword
            } else {
                Class::Identifier
            }
        } else if STD_GLOBALS.contains(&word) {
            let previous = tokens[..i].iter().rev().find(|t| t.1 != Class::Comment);
            let selected =
                previous.is_some_and(|p| p.1 == Class::Operator && matches!(text(p), "." | ":"));
            if selected {
                Class::Identifier
            } else {
                Class::StdGlobal
            }
        } else {
            Class::Identifier
        };
        tokens[i].1 = class;
    }
}

/// Whether `global` followed by the token `text` of first-pass class `class`
/// starts a declaration. Lua 5.5.1 does not reserve `global`: like its parser
/// (`statement` in `lparser.c`), a declaration needs `<`, `*`, a name or
/// `function` next.
fn declares_global(text: &str, class: Class) -> bool {
    match class {
        Class::Operator => matches!(text, "<" | "*"),
        Class::Identifier => text == "function" || !KEYWORDS.contains(&text),
        _ => false,
    }
}

/// Skips a comment whose `--` ends before `pos`; returns its end. A long
/// bracket right after the `--` makes it a long comment, otherwise it runs to
/// the end of the line (`llex`, case `'-'`).
fn comment(src: &[u8], pos: usize) -> usize {
    if src.get(pos) == Some(&b'[')
        && let Bracket::Open { level, body } = long_bracket(src, pos)
    {
        return long_bracket_end(src, body, level);
    }
    src[pos..]
        .iter()
        .position(|&c| c == b'\n' || c == b'\r')
        .map_or(src.len(), |n| pos + n)
}

/// What a `[` starts (`skip_sep` in `llex.c`).
enum Bracket {
    /// `[`, `level` times `=`, `[`: a long bracket whose body starts at `body`.
    Open { level: usize, body: usize },
    /// A lone `[`.
    Single,
    /// `[` and one or more `=` without a second `[`, ending at `end`: the
    /// reference reports `invalid long string delimiter`.
    Invalid { end: usize },
}

/// Reads the opening long bracket at `pos`, which holds a `[`.
fn long_bracket(src: &[u8], pos: usize) -> Bracket {
    let level = src[pos + 1..].iter().take_while(|&&c| c == b'=').count();
    let after = pos + 1 + level;
    if src.get(after) == Some(&b'[') {
        Bracket::Open {
            level,
            body: after + 1,
        }
    } else if level == 0 {
        Bracket::Single
    } else {
        Bracket::Invalid { end: after }
    }
}

/// Finds the closing bracket of `level` (`]`, `level` times `=`, `]`) from
/// `pos` on and returns the end of the long string or comment: after that
/// bracket, or the end of the input if there is none (`read_long_string`).
fn long_bracket_end(src: &[u8], pos: usize, level: usize) -> usize {
    let mut i = pos;
    while let Some(offset) = src[i..].iter().position(|&c| c == b']') {
        let close = i + offset;
        let after = close + 1 + level;
        if src[close + 1..].iter().take(level).all(|&c| c == b'=') && src.get(after) == Some(&b']')
        {
            return after + 1;
        }
        i = close + 1;
    }
    src.len()
}

/// Skips the short string whose quote is at `pos` and returns its end: after
/// the closing quote, or, if it is unterminated, at its first unescaped line
/// break or the end of the input (`read_string`). Escapes are skipped
/// without checking them; `\` before a line break and `\z` before whitespace
/// keep the string going on the next line, as in the reference.
fn short_string(src: &[u8], pos: usize) -> usize {
    let quote = src[pos];
    let mut i = pos + 1;
    while let Some(&c) = src.get(i) {
        match c {
            b'\n' | b'\r' => return i,
            b'\\' => {
                i += 1;
                match src.get(i) {
                    None => break,
                    Some(b'\n' | b'\r') => i = line_break_end(src, i),
                    Some(b'z') => {
                        i += 1;
                        while src.get(i).is_some_and(|&c| is_space(c)) {
                            i += 1;
                        }
                    }
                    Some(_) => i += 1,
                }
            }
            _ if c == quote => return i + 1,
            _ => i += 1,
        }
    }
    src.len()
}

/// The end of the line break at `pos`: `\n`, `\r`, `\n\r` or `\r\n` count as
/// one (`inclinenumber` in `llex.c`).
fn line_break_end(src: &[u8], pos: usize) -> usize {
    let first = src[pos];
    match src.get(pos + 1) {
        Some(&next @ (b'\n' | b'\r')) if next != first => pos + 2,
        _ => pos + 1,
    }
}

/// Reads the numeral at `*pos` (a digit, or a `.` before a digit), moves
/// `*pos` past it and returns [`Class::Number`] if the reference converts
/// it, [`Class::Error`] (`malformed number`) if not.
///
/// Like `read_numeral` in `llex.c`, it takes hexadecimal digits, `.`, the
/// exponent mark with an optional sign, and one letter after them, so `3e+`,
/// `0x1g` and `1..2` are one malformed numeral each.
fn numeral(src: &[u8], pos: &mut usize) -> Class {
    let start = *pos;
    let mut i = start;
    if src[i] == b'.' {
        i += 1;
    }
    let first = src[i];
    i += 1;
    let hex = first == b'0' && matches!(src.get(i), Some(b'x' | b'X'));
    if hex {
        i += 1;
    }
    let exponent: &[u8] = if hex { b"pP" } else { b"eE" };
    while let Some(&c) = src.get(i) {
        if exponent.contains(&c) {
            i += 1;
            if matches!(src.get(i), Some(b'+' | b'-')) {
                i += 1;
            }
        } else if c.is_ascii_hexdigit() || c == b'.' {
            i += 1;
        } else {
            break;
        }
    }
    if src.get(i).is_some_and(|&c| is_alpha(c)) {
        i += 1;
    }
    *pos = i;
    if is_numeral(&src[start..i]) {
        Class::Number
    } else {
        Class::Error
    }
}

/// Whether `text` is a numeral that `luaO_str2num` converts: decimal digits
/// with an optional `.` and fraction and an optional `e` exponent, or `0x`
/// and hexadecimal digits with an optional `.` and fraction and an optional
/// `p` exponent (in decimal). The mantissa needs at least one digit, an
/// exponent at least one decimal digit.
fn is_numeral(text: &[u8]) -> bool {
    let hex_body = text
        .strip_prefix(b"0x")
        .or_else(|| text.strip_prefix(b"0X"));
    let hex = hex_body.is_some();
    let body = hex_body.unwrap_or(text);
    let exponent: &[u8] = if hex { b"pP" } else { b"eE" };
    let mut i = 0;
    let mut digits = 0;
    let mut dot = false;
    while let Some(c) = body.get(i) {
        if c.is_ascii_digit() || (hex && c.is_ascii_hexdigit()) {
            digits += 1;
        } else if *c == b'.' && !dot {
            dot = true;
        } else {
            break;
        }
        i += 1;
    }
    if digits == 0 {
        return false;
    }
    if body.get(i).is_some_and(|c| exponent.contains(c)) {
        i += 1;
        if matches!(body.get(i), Some(b'+' | b'-')) {
            i += 1;
        }
        let exponent_digits = body[i..].iter().take_while(|c| c.is_ascii_digit()).count();
        if exponent_digits == 0 {
            return false;
        }
        i += exponent_digits;
    }
    i == body.len()
}

/// The length of the operator or punctuation at `pos`, or `None` if the byte
/// there starts no token. `[` and `--` are handled before.
fn operator_len(src: &[u8], pos: usize) -> Option<usize> {
    let next = src.get(pos + 1).copied();
    Some(match (src[pos], next) {
        (b'.', Some(b'.')) => {
            if src.get(pos + 2) == Some(&b'.') {
                3
            } else {
                2
            }
        }
        (b'/', Some(b'/'))
        | (b':', Some(b':'))
        | (b'=' | b'~' | b'<' | b'>', Some(b'='))
        | (b'<', Some(b'<'))
        | (b'>', Some(b'>')) => 2,
        (
            b'+' | b'-' | b'*' | b'/' | b'%' | b'^' | b'#' | b'&' | b'~' | b'|' | b'<' | b'>'
            | b'=' | b'(' | b')' | b'{' | b'}' | b']' | b';' | b':' | b',' | b'.',
            _,
        ) => 1,
        _ => return None,
    })
}

/// `lislalpha`: an ASCII letter or `_`.
fn is_alpha(c: u8) -> bool {
    c.is_ascii_alphabetic() || c == b'_'
}

/// `lislalnum`: an ASCII letter, digit or `_`.
fn is_alnum(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_'
}

/// `lisspace`: the whitespace that separates tokens.
fn is_space(c: u8) -> bool {
    matches!(c, b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c)
}

#[cfg(test)]
mod tests;
