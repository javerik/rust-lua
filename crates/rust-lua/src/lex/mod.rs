//! Lexical analysis: Lua 5.5 source bytes to [`Token`]s (manual §3.1).
//!
//! This is a port of the reference lexer (`llex.c`), so tokens, line numbers
//! and error messages match the reference interpreter. The parser drives the
//! [`Lexer`] one token at a time and uses [`Lexer::syntax_error`] to report
//! errors in the same format.
//!
//! This module is an internal compiler stage. Its API is not stable yet.

mod error;
mod token;

use alloc::vec::Vec;

pub use error::SyntaxError;
pub(crate) use token::RawToken;
pub use token::Token;

use crate::chunkid::chunk_id;
use crate::number::{Number, is_space, str_to_number};
use crate::utf8::push_utf8;
pub(crate) use token::push_decimal;

/// The lexer fails before the line counter reaches this (`INT_MAX`).
const MAX_LINES: u32 = i32::MAX as u32;

/// Largest value of a `\u{XXX}` escape.
const MAX_UTF8: u32 = 0x7FFF_FFFF;

/// What an error message shows after `near`.
#[derive(Clone, Copy)]
enum Near {
    /// Nothing.
    None,
    /// `<eof>`
    Eof,
    /// The text of the current token, quoted.
    Text,
}

/// Turns Lua source bytes into tokens.
///
/// ```
/// use rust_lua::lex::{Lexer, Token};
///
/// let mut lexer = Lexer::new(b"local x = 0x10", b"=example");
/// assert_eq!(lexer.next_token(), Ok(Token::Local));
/// assert_eq!(lexer.next_token(), Ok(Token::Name(b"x".to_vec())));
/// assert_eq!(lexer.next_token(), Ok(Token::Assign));
/// assert_eq!(lexer.next_token(), Ok(Token::Int(16)));
/// assert_eq!(lexer.next_token(), Ok(Token::Eof));
/// ```
#[derive(Debug, Clone)]
pub struct Lexer<'a> {
    src: &'a [u8],
    pos: usize,
    line: u32,
    /// The chunk name, formatted for messages.
    chunk: Vec<u8>,
    /// Text of the token being read (`ls->buff` in the reference), used only
    /// when a token cannot be represented as a raw slice of `src` (escaped
    /// strings, long strings, or `.`-prefixed numerals).
    buf: Vec<u8>,
    /// Raw source range of the last token when `use_buf` is false.
    last_span: core::ops::Range<usize>,
    /// Whether `token_text` lives in `buf` (`true`) or `src[last_span]` (`false`).
    use_buf: bool,
    global_reserved: bool,
}

impl<'a> Lexer<'a> {
    /// Creates a lexer for `source`. `chunkname` is the chunk's source name as
    /// in `load`: `=name`, `@filename`, or the chunk text itself.
    pub fn new(source: &'a [u8], chunkname: &[u8]) -> Self {
        Lexer {
            src: source,
            pos: 0,
            line: 1,
            chunk: chunk_id(chunkname),
            buf: Vec::new(),
            last_span: 0..0,
            use_buf: false,
            global_reserved: false,
        }
    }

    /// Makes `global` a reserved word ([`Token::Global`]).
    ///
    /// By default, as in the reference build (`LUA_COMPAT_GLOBAL`), `global`
    /// is a [`Token::Name`] and the parser recognizes declarations from context.
    #[must_use]
    pub fn global_reserved(mut self, reserved: bool) -> Self {
        self.global_reserved = reserved;
        self
    }

    /// The current line number (1-based).
    pub fn line(&self) -> u32 {
        self.line
    }

    /// The source text of the last token read, as kept by the reference
    /// lexer: the name, the numeral, or the string with its delimiters (and
    /// with escapes already decoded).
    pub fn token_text(&self) -> &[u8] {
        if self.use_buf {
            &self.buf
        } else {
            &self.src[self.last_span.clone()]
        }
    }

    /// How a message shows `token` after `near` (`txtToken` in the reference).
    /// Names, strings and numerals show the text of the last token read, in
    /// quotes. Other tokens use [`Token::describe`].
    pub fn near(&self, token: &Token) -> Vec<u8> {
        match token {
            Token::Name(_) | Token::String(_) | Token::Int(_) | Token::Float(_) => {
                self.quoted_text()
            }
            other => other.describe(),
        }
    }

    /// Builds a syntax error at the current line: `chunk:line: msg`, followed
    /// by ` near <token>` if `near` is given.
    pub fn syntax_error(&self, msg: &[u8], near: Option<&Token>) -> SyntaxError {
        let near = near.map(|token| self.near(token));
        SyntaxError::new(&self.chunk, self.line, msg, near.as_deref())
    }

    /// Builds a syntax error `chunk:line: msg` at the given `line`, without
    /// `near`. The parser uses it for errors like `luaK_semerror`, which are
    /// reported at the line of the last consumed token.
    pub(crate) fn error_at(&self, line: u32, msg: &[u8]) -> SyntaxError {
        SyntaxError::new(&self.chunk, line, msg, None)
    }

    /// Returns the decoded bytes of a [`RawToken::StrOwned`] produced by the
    /// most recent [`next_raw_token`](Self::next_raw_token) call.
    #[inline]
    pub(crate) fn decoded_str(&self, trim: usize) -> &[u8] {
        &self.buf[trim..self.buf.len() - trim]
    }

    /// How a message shows a [`RawToken`] after `near` (`txtToken`).
    #[cold]
    pub(crate) fn near_raw(&self, token: RawToken<'_>) -> Vec<u8> {
        match token {
            RawToken::Name(_)
            | RawToken::StrBorrowed(_)
            | RawToken::StrOwned(_)
            | RawToken::Int(_)
            | RawToken::Float(_) => self.quoted_text(),
            other => other.describe(),
        }
    }

    /// Builds a syntax error at the current line with a [`RawToken`] after
    /// `near` (`luaX_syntaxerror`).
    #[cold]
    pub(crate) fn syntax_error_raw(&self, msg: &[u8], near: Option<RawToken<'_>>) -> SyntaxError {
        let near = near.map(|token| self.near_raw(token));
        SyntaxError::new(&self.chunk, self.line, msg, near.as_deref())
    }

    /// Reads the next token. After the end of the chunk it keeps returning
    /// [`Token::Eof`].
    pub fn next_token(&mut self) -> Result<Token, SyntaxError> {
        let raw = self.next_raw_token()?;
        Ok(raw.into_token(&self.buf))
    }

    /// Reads the next token without allocating for identifiers or plain
    /// unescaped short strings. After the end of the chunk it keeps returning
    /// [`RawToken::Eof`].
    pub(crate) fn next_raw_token(&mut self) -> Result<RawToken<'a>, SyntaxError> {
        self.use_buf = false;
        self.last_span = 0..0;
        loop {
            let Some(&c) = self.src.get(self.pos) else {
                return Ok(RawToken::Eof);
            };
            match c {
                b'\n' | b'\r' => self.inc_line()?,
                b' ' | b'\t' | 0x0b | 0x0c => {
                    self.pos += 1;
                    while self.pos < self.src.len()
                        && matches!(self.src[self.pos], b' ' | b'\t' | 0x0b | 0x0c)
                    {
                        self.pos += 1;
                    }
                }
                b'-' => {
                    self.pos += 1;
                    if self.current() != Some(b'-') {
                        return Ok(RawToken::Minus);
                    }
                    self.pos += 1;
                    if self.current() == Some(b'[') {
                        self.buf.clear();
                        self.use_buf = true;
                        let sep = self.skip_sep();
                        self.buf.clear();
                        if sep >= 2 {
                            self.read_long_string(false, sep)?;
                            self.buf.clear();
                            self.use_buf = false;
                            continue;
                        }
                        self.use_buf = false;
                    }
                    // Short comment.
                    let rem = &self.src[self.pos..];
                    if let Some(nl) = rem.iter().position(|&b| b == b'\n' || b == b'\r') {
                        self.pos += nl;
                    } else {
                        self.pos = self.src.len();
                    }
                }
                b'[' => {
                    self.buf.clear();
                    self.use_buf = true;
                    let sep = self.skip_sep();
                    if sep >= 2 {
                        self.read_long_string(true, sep)?;
                        return Ok(RawToken::StrOwned(sep));
                    }
                    if sep == 0 {
                        return Err(self.error(b"invalid long string delimiter", Near::Text));
                    }
                    return Ok(RawToken::LBracket);
                }
                b'=' => return Ok(self.one_or_two(b'=', RawToken::Eq, RawToken::Assign)),
                b'<' => {
                    self.pos += 1;
                    return Ok(if self.check_next1(b'=') {
                        RawToken::Le
                    } else if self.check_next1(b'<') {
                        RawToken::Shl
                    } else {
                        RawToken::Lt
                    });
                }
                b'>' => {
                    self.pos += 1;
                    return Ok(if self.check_next1(b'=') {
                        RawToken::Ge
                    } else if self.check_next1(b'>') {
                        RawToken::Shr
                    } else {
                        RawToken::Gt
                    });
                }
                b'/' => return Ok(self.one_or_two(b'/', RawToken::IDiv, RawToken::Slash)),
                b'~' => return Ok(self.one_or_two(b'=', RawToken::Ne, RawToken::Tilde)),
                b':' => return Ok(self.one_or_two(b':', RawToken::DbColon, RawToken::Colon)),
                b'"' | b'\'' => return self.read_string(c),
                b'.' => {
                    let dot_pos = self.pos;
                    self.pos += 1;
                    if self.check_next1(b'.') {
                        return Ok(if self.check_next1(b'.') {
                            RawToken::Dots
                        } else {
                            RawToken::Concat
                        });
                    }
                    if !self.current().is_some_and(|c| c.is_ascii_digit()) {
                        return Ok(RawToken::Dot);
                    }
                    return self.read_numeral(dot_pos);
                }
                b'0'..=b'9' => return self.read_numeral(self.pos),
                _ if is_alpha(c) => {
                    let start = self.pos;
                    self.pos += 1;
                    while self.pos < self.src.len() && is_alnum(self.src[self.pos]) {
                        self.pos += 1;
                    }
                    let ident = &self.src[start..self.pos];
                    match RawToken::keyword(ident) {
                        Some(RawToken::Global) if !self.global_reserved => {
                            self.last_span = start..self.pos;
                            return Ok(RawToken::Name(ident));
                        }
                        Some(keyword) => return Ok(keyword),
                        None => {
                            self.last_span = start..self.pos;
                            return Ok(RawToken::Name(ident));
                        }
                    }
                }
                _ => {
                    self.pos += 1;
                    return Ok(single_char_token(c));
                }
            }
        }
    }

    #[cfg_attr(not(debug_assertions), inline(always))]
    fn current(&self) -> Option<u8> {
        self.src.get(self.pos).copied()
    }

    #[cfg_attr(not(debug_assertions), inline(always))]
    fn advance(&mut self) {
        if self.pos < self.src.len() {
            self.pos += 1;
        }
    }

    #[cfg_attr(not(debug_assertions), inline(always))]
    fn save_and_next(&mut self) {
        if let Some(c) = self.current() {
            self.buf.push(c);
            self.advance();
        }
    }

    #[cfg_attr(not(debug_assertions), inline(always))]
    fn check_next1(&mut self, c: u8) -> bool {
        if self.current() == Some(c) {
            self.advance();
            true
        } else {
            false
        }
    }

    /// For `x` or `xy` tokens, with the current byte being `x`.
    #[cfg_attr(not(debug_assertions), inline(always))]
    fn one_or_two(&mut self, second: u8, two: RawToken<'a>, one: RawToken<'a>) -> RawToken<'a> {
        self.advance();
        if self.check_next1(second) { two } else { one }
    }

    fn quoted_text(&self) -> Vec<u8> {
        let text = self.token_text();
        // The reference prints the buffer as a C string: it ends at a NUL.
        let end = text.iter().position(|&c| c == 0).unwrap_or(text.len());
        let mut out = Vec::with_capacity(end + 2);
        out.push(b'\'');
        out.extend_from_slice(&text[..end]);
        out.push(b'\'');
        out
    }

    fn error(&self, msg: &[u8], near: Near) -> SyntaxError {
        let near = match near {
            Near::None => None,
            Near::Eof => Some(Token::Eof.describe()),
            Near::Text => Some(self.quoted_text()),
        };
        SyntaxError::new(&self.chunk, self.line, msg, near.as_deref())
    }

    /// Skips a line break: `\n`, `\r`, `\n\r` or `\r\n`.
    fn inc_line(&mut self) -> Result<(), SyntaxError> {
        let old = self.current();
        self.advance();
        if matches!(self.current(), Some(b'\n' | b'\r')) && self.current() != old {
            self.advance();
        }
        self.line += 1;
        if self.line >= MAX_LINES {
            return Err(self.error(b"chunk has too many lines", Near::None));
        }
        Ok(())
    }

    /// Reads a numeral starting at `token_start` (which may precede `self.pos`
    /// by 1 if a leading `.` was already consumed).
    fn read_numeral(&mut self, token_start: usize) -> Result<RawToken<'a>, SyntaxError> {
        let first = self.src[self.pos];
        let mut is_hex = false;
        // Fast path for plain decimal integers (e.g. `0`, `1`, `42`, `1000`).
        if token_start == self.pos {
            let mut p = self.pos;
            let mut val: u64 = 0;
            let mut digits = 0usize;
            while p < self.src.len() {
                let b = self.src[p];
                if b.is_ascii_digit() {
                    val = val.wrapping_mul(10).wrapping_add(u64::from(b - b'0'));
                    digits += 1;
                    p += 1;
                } else {
                    break;
                }
            }
            if digits <= 18
                && (p == self.src.len() || (!is_alnum(self.src[p]) && self.src[p] != b'.'))
            {
                self.pos = p;
                self.last_span = token_start..p;
                return Ok(RawToken::Int(val as i64));
            }
        }
        self.pos += 1;
        if first == b'0' && self.pos < self.src.len() && matches!(self.src[self.pos], b'x' | b'X') {
            is_hex = true;
            self.pos += 1;
        }
        let expo = if is_hex { b"pP" } else { b"eE" };
        while self.pos < self.src.len() {
            let c = self.src[self.pos];
            if c == expo[0] || c == expo[1] {
                self.pos += 1;
                if self.pos < self.src.len() && matches!(self.src[self.pos], b'-' | b'+') {
                    self.pos += 1;
                }
            } else if c.is_ascii_hexdigit() || c == b'.' {
                self.pos += 1;
            } else {
                break;
            }
        }
        if self.pos < self.src.len() && is_alpha(self.src[self.pos]) {
            self.pos += 1;
        }
        self.last_span = token_start..self.pos;
        match str_to_number(&self.src[token_start..self.pos]) {
            Some(Number::Int(i)) => Ok(RawToken::Int(i)),
            Some(Number::Float(f)) => Ok(RawToken::Float(f)),
            None => Err(self.error(b"malformed number", Near::Text)),
        }
    }

    /// Reads `[=*[` or `]=*]` up to the last bracket. Returns the number of
    /// `=` plus 2 if well formed, 1 for a single bracket, and 0 for an
    /// unfinished `[==`.
    fn skip_sep(&mut self) -> usize {
        let bracket = self.current();
        let mut count = 0;
        self.save_and_next();
        while self.current() == Some(b'=') {
            self.save_and_next();
            count += 1;
        }
        if self.current() == bracket {
            count + 2
        } else if count == 0 {
            1
        } else {
            0
        }
    }

    /// Reads a long string (or a long comment, if `!is_string`) after its
    /// opening `[=*`. For a string, the delimited contents are left in
    /// `self.buf` (with `sep` bytes of opening/closing delimiters at each end).
    fn read_long_string(&mut self, is_string: bool, sep: usize) -> Result<(), SyntaxError> {
        let start_line = self.line;
        self.save_and_next(); // second '['
        if matches!(self.current(), Some(b'\n' | b'\r')) {
            self.inc_line()?; // skip a first newline
        }
        loop {
            match self.current() {
                None => {
                    let mut msg = Vec::new();
                    msg.extend_from_slice(b"unfinished long ");
                    msg.extend_from_slice(if is_string { b"string" } else { b"comment" });
                    msg.extend_from_slice(b" (starting at line ");
                    push_decimal(&mut msg, start_line);
                    msg.push(b')');
                    return Err(self.error(&msg, Near::Eof));
                }
                Some(b']') => {
                    if self.skip_sep() == sep {
                        self.save_and_next(); // second ']'
                        break;
                    }
                }
                Some(b'\n' | b'\r') => {
                    self.buf.push(b'\n');
                    self.inc_line()?;
                    if !is_string {
                        self.buf.clear();
                    }
                }
                Some(_) => {
                    let start = self.pos;
                    self.pos += 1;
                    while self.pos < self.src.len() {
                        let b = self.src[self.pos];
                        if b == b']' || b == b'\n' || b == b'\r' {
                            break;
                        }
                        self.pos += 1;
                    }
                    if is_string {
                        self.buf.extend_from_slice(&self.src[start..self.pos]);
                    }
                }
            }
        }
        Ok(())
    }

    /// Fails with `msg` (near the escape read so far) unless `ok`.
    fn esc_check(&mut self, ok: bool, msg: &[u8]) -> Result<(), SyntaxError> {
        if ok {
            return Ok(());
        }
        // Add the offending byte to the text shown in the message.
        self.save_and_next();
        Err(self.error(msg, Near::Text))
    }

    fn get_hexa(&mut self) -> Result<u8, SyntaxError> {
        self.save_and_next();
        let digit = self.current().and_then(hex_value);
        self.esc_check(digit.is_some(), b"hexadecimal digit expected")?;
        Ok(digit.unwrap_or(0))
    }

    /// `\xXX`, with the current byte being `x`.
    fn read_hexa_esc(&mut self) -> Result<u8, SyntaxError> {
        let high = self.get_hexa()?;
        let low = self.get_hexa()?;
        self.buf.truncate(self.buf.len() - 2);
        Ok((high << 4) | low)
    }

    /// `\u{XXX}`, with the current byte being `u`. Everything read is kept in
    /// the buffer for error messages and removed on success, together with
    /// the `\` before it.
    fn read_utf8_esc(&mut self) -> Result<u32, SyntaxError> {
        let mut saved = 4; // `\u{X`
        self.save_and_next(); // 'u'
        self.esc_check(self.current() == Some(b'{'), b"missing '{'")?;
        let mut r = u32::from(self.get_hexa()?);
        loop {
            self.save_and_next();
            let Some(digit) = self.current().and_then(hex_value) else {
                break;
            };
            saved += 1;
            self.esc_check(r <= MAX_UTF8 >> 4, b"UTF-8 value too large")?;
            r = (r << 4) + u32::from(digit);
        }
        self.esc_check(self.current() == Some(b'}'), b"missing '}'")?;
        self.advance(); // '}'
        self.buf.truncate(self.buf.len() - saved);
        Ok(r)
    }

    /// `\ddd`, with the current byte being the first digit.
    fn read_dec_esc(&mut self) -> Result<u8, SyntaxError> {
        let mut r: u32 = 0;
        let mut digits = 0;
        while digits < 3 {
            let Some(c) = self.current().filter(u8::is_ascii_digit) else {
                break;
            };
            r = 10 * r + u32::from(c - b'0');
            self.save_and_next();
            digits += 1;
        }
        self.esc_check(r <= 255, b"decimal escape too large")?;
        self.buf.truncate(self.buf.len() - digits);
        Ok(r as u8)
    }

    /// Reads a short string delimited by `delim`. Plain strings borrow directly
    /// from `self.src`; escaped strings are decoded into `self.buf`.
    fn read_string(&mut self, delim: u8) -> Result<RawToken<'a>, SyntaxError> {
        let quote_start = self.pos;
        let mut p = quote_start + 1;
        // Fast path for the common case: a plain string with no escape sequences.
        while p < self.src.len() {
            let b = self.src[p];
            if b == delim {
                self.pos = p + 1;
                self.last_span = quote_start..p + 1;
                return Ok(RawToken::StrBorrowed(&self.src[quote_start + 1..p]));
            }
            if b == b'\\' || b == b'\n' || b == b'\r' {
                break;
            }
            p += 1;
        }
        self.buf.clear();
        self.use_buf = true;
        self.buf.extend_from_slice(&self.src[quote_start..p]);
        self.pos = p;
        loop {
            let c = match self.current() {
                None => return Err(self.error(b"unfinished string", Near::Eof)),
                Some(c) if c == delim => break,
                Some(b'\n' | b'\r') => return Err(self.error(b"unfinished string", Near::Text)),
                Some(b'\\') => {
                    self.save_and_next(); // keep '\\' for error messages
                    let decoded = match self.current() {
                        None => continue, // "unfinished string" on the next round
                        Some(b'a') => Some(0x07),
                        Some(b'b') => Some(0x08),
                        Some(b'f') => Some(0x0c),
                        Some(b'n') => Some(b'\n'),
                        Some(b'r') => Some(b'\r'),
                        Some(b't') => Some(b'\t'),
                        Some(b'v') => Some(0x0b),
                        Some(b'x') => Some(self.read_hexa_esc()?),
                        Some(c @ (b'\\' | b'"' | b'\'')) => Some(c),
                        Some(b'u') => {
                            // `read_utf8_esc` also removes the '\\'.
                            let code = self.read_utf8_esc()?;
                            push_utf8(&mut self.buf, code);
                            continue;
                        }
                        Some(b'\n' | b'\r') => {
                            self.inc_line()?;
                            self.buf.pop(); // '\\'
                            self.buf.push(b'\n');
                            continue;
                        }
                        Some(b'z') => {
                            self.buf.pop(); // '\\'
                            self.advance(); // 'z'
                            while let Some(c) = self.current().filter(|&c| is_space(c)) {
                                if c == b'\n' || c == b'\r' {
                                    self.inc_line()?;
                                } else {
                                    self.advance();
                                }
                            }
                            continue;
                        }
                        Some(c) => {
                            self.esc_check(c.is_ascii_digit(), b"invalid escape sequence")?;
                            let value = self.read_dec_esc()?;
                            self.buf.pop(); // '\\'
                            self.buf.push(value);
                            continue;
                        }
                    };
                    // The escape ends at the current byte: skip it.
                    self.advance();
                    self.buf.pop(); // '\\'
                    decoded
                }
                Some(_) => {
                    let start = self.pos;
                    self.pos += 1;
                    while self.pos < self.src.len() {
                        let b = self.src[self.pos];
                        if b == delim || b == b'\\' || b == b'\n' || b == b'\r' {
                            break;
                        }
                        self.pos += 1;
                    }
                    self.buf.extend_from_slice(&self.src[start..self.pos]);
                    continue;
                }
            };
            if let Some(c) = c {
                self.buf.push(c);
            }
        }
        self.save_and_next(); // closing delimiter
        Ok(RawToken::StrOwned(1))
    }
}

const IS_ALPHA: [bool; 256] = {
    let mut table = [false; 256];
    let mut i = 0usize;
    while i < 256 {
        let b = i as u8;
        table[i] = (b >= b'a' && b <= b'z') || (b >= b'A' && b <= b'Z') || b == b'_';
        i += 1;
    }
    table
};

const IS_ALNUM: [bool; 256] = {
    let mut table = [false; 256];
    let mut i = 0usize;
    while i < 256 {
        let b = i as u8;
        table[i] = (b >= b'a' && b <= b'z')
            || (b >= b'A' && b <= b'Z')
            || (b >= b'0' && b <= b'9')
            || b == b'_';
        i += 1;
    }
    table
};

/// `lislalpha`: an ASCII letter or `_`.
#[inline(always)]
fn is_alpha(c: u8) -> bool {
    IS_ALPHA[c as usize]
}

/// `lislalnum`: an ASCII letter, digit or `_`.
#[inline(always)]
fn is_alnum(c: u8) -> bool {
    IS_ALNUM[c as usize]
}

#[inline(always)]
const fn hex_value(c: u8) -> Option<u8> {
    match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    }
}

fn single_char_token<'a>(c: u8) -> RawToken<'a> {
    match c {
        b'+' => RawToken::Plus,
        b'*' => RawToken::Star,
        b'%' => RawToken::Percent,
        b'^' => RawToken::Caret,
        b'#' => RawToken::Hash,
        b'&' => RawToken::Amp,
        b'|' => RawToken::Pipe,
        b'(' => RawToken::LParen,
        b')' => RawToken::RParen,
        b'{' => RawToken::LBrace,
        b'}' => RawToken::RBrace,
        b']' => RawToken::RBracket,
        b';' => RawToken::Semi,
        b',' => RawToken::Comma,
        other => RawToken::Other(other),
    }
}

#[cfg(test)]
mod tests;
