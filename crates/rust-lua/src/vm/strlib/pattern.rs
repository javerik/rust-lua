//! The pattern functions of the string library (`lstrlib.c`, "PATTERN
//! MATCHING", manual §6.4.1): `string.find`, `string.match`,
//! `string.gmatch` and `string.gsub`.
//!
//! The matcher ([`MatchState`]) is a direct port of the reference's
//! backtracking matcher. It works on byte slices and reports errors as a
//! [`PatternError`], so it never touches the [`State`]: the callers borrow
//! the subject and the pattern from the heap while they match, and raise
//! the error (`luaL_error`) afterwards. Positions are byte indices where the
//! reference uses pointers; a read at the end of the subject or of the
//! pattern yields `0`, the reference's terminating `'\0'`.
//!
//! The recursion is bounded by an explicit depth counter (`MAXCCALLS`,
//! 200, `pattern too complex`), so a hostile pattern cannot overflow the
//! Rust stack. Character classes use the C locale.

use alloc::vec::Vec;
use core::ops::Range;

use super::{LuaError, State, posrelat};
use crate::heap::Gc;
use crate::number::{Number, push_integer, push_number};
use crate::value::{LuaString, Value};

/// The most captures a pattern can have (`LUA_MAXCAPTURES`).
const LUA_MAXCAPTURES: usize = 32;

/// The escape character of patterns (`L_ESC`).
const L_ESC: u8 = b'%';

/// The characters that make a pattern more than a plain string
/// (`SPECIALS`).
const SPECIALS: &[u8] = b"^$*+?.([%-";

/// The length of a capture that has not been closed yet
/// (`CAP_UNFINISHED`).
const CAP_UNFINISHED: isize = -1;

/// The length of a position capture, `()` (`CAP_POSITION`).
const CAP_POSITION: isize = -2;

/// An error of the matcher, raised as `luaL_error` raises the
/// reference's message. It is a small `Copy` value, so the deep recursion
/// of [`MatchState::do_match`] carries no message buffers.
#[derive(Debug, Clone, Copy)]
enum PatternError {
    /// `invalid capture index %<n>` (`check_capture`, `get_onecapture`).
    InvalidCaptureIndex(i64),
    InvalidPatternCapture,
    EndsWithEscape,
    MissingBracket,
    MissingBalanceArguments,
    MissingFrontierBracket,
    TooManyCaptures,
    UnfinishedCapture,
    TooComplex,
    InvalidReplacementEscape,
}

impl PatternError {
    /// The error as the reference raises it (`luaL_error`).
    fn raise(self, state: &mut State) -> LuaError {
        let msg: &[u8] = match self {
            PatternError::InvalidCaptureIndex(n) => {
                let mut msg = b"invalid capture index %".to_vec();
                push_integer(&mut msg, n);
                return state.l_error(&msg);
            }
            PatternError::InvalidPatternCapture => b"invalid pattern capture",
            PatternError::EndsWithEscape => b"malformed pattern (ends with '%')",
            PatternError::MissingBracket => b"malformed pattern (missing ']')",
            PatternError::MissingBalanceArguments => {
                b"malformed pattern (missing arguments to '%b')"
            }
            PatternError::MissingFrontierBracket => b"missing '[' after '%f' in pattern",
            PatternError::TooManyCaptures => b"too many captures",
            PatternError::UnfinishedCapture => b"unfinished capture",
            PatternError::TooComplex => b"pattern too complex",
            PatternError::InvalidReplacementEscape => b"invalid use of '%' in replacement string",
        };
        state.l_error(msg)
    }
}

/// One capture (`MatchState.capture[i]`): its start in the subject and its
/// length, or [`CAP_UNFINISHED`]/[`CAP_POSITION`].
#[derive(Debug, Clone, Copy)]
struct Capture {
    init: usize,
    len: isize,
}

/// A capture's value, as positions into the subject: the bytes of a
/// string capture, or the 1-based position of a position capture.
#[derive(Debug, Clone)]
enum Captured {
    Str(Range<usize>),
    Pos(i64),
}

/// The state of one match (`MatchState`).
struct MatchState<'a> {
    /// The subject (`src_init` to `src_end`).
    src: &'a [u8],
    /// The pattern, without a leading anchor (up to `p_end`).
    pat: &'a [u8],
    /// The recursion budget left (`matchdepth`).
    matchdepth: u32,
    /// The number of captures, finished or not (`level`).
    level: usize,
    capture: [Capture; LUA_MAXCAPTURES],
    /// The first error of the current match (see [`fail`](Self::fail)).
    error: Option<PatternError>,
}

impl<'a> MatchState<'a> {
    /// A state for matching `pat` in `src` (`prepstate`).
    fn new(src: &'a [u8], pat: &'a [u8], max_depth: u32) -> Self {
        MatchState {
            src,
            pat,
            matchdepth: max_depth,
            level: 0,
            capture: [Capture { init: 0, len: 0 }; LUA_MAXCAPTURES],
            error: None,
        }
    }

    /// Resets the fields a match changes, for a new match (`reprepstate`).
    fn reprep(&mut self, max_depth: u32) {
        self.matchdepth = max_depth;
        self.level = 0;
        self.error = None;
    }

    /// The pattern byte at `p`, `0` at or after its end (C's `*p`).
    fn p(&self, p: usize) -> u8 {
        self.pat.get(p).copied().unwrap_or(0)
    }

    /// The subject byte at `s`, `0` at or after its end (C's `*s`).
    fn s(&self, s: usize) -> u8 {
        self.src.get(s).copied().unwrap_or(0)
    }

    /// The index of the capture that back-reference `%<l>` names
    /// (`check_capture`); `l` is the digit's byte.
    fn check_capture(&self, l: u8) -> Result<usize, PatternError> {
        let l = l as i64 - b'1' as i64;
        if l < 0 || l >= self.level as i64 || self.capture[l as usize].len == CAP_UNFINISHED {
            return Err(PatternError::InvalidCaptureIndex(l + 1));
        }
        Ok(l as usize)
    }

    /// The innermost open capture (`capture_to_close`).
    fn capture_to_close(&self) -> Result<usize, PatternError> {
        (0..self.level)
            .rev()
            .find(|&level| self.capture[level].len == CAP_UNFINISHED)
            .ok_or(PatternError::InvalidPatternCapture)
    }

    /// The end of the single-character class that starts at `p`
    /// (`classend`).
    fn classend(&self, mut p: usize) -> Result<usize, PatternError> {
        let c = self.p(p);
        p += 1;
        match c {
            L_ESC => {
                if p >= self.pat.len() {
                    return Err(PatternError::EndsWithEscape);
                }
                Ok(p + 1)
            }
            b'[' => {
                if self.p(p) == b'^' {
                    p += 1;
                }
                loop {
                    // look for a ']'
                    if p >= self.pat.len() {
                        return Err(PatternError::MissingBracket);
                    }
                    let c = self.p(p);
                    p += 1;
                    if c == L_ESC && p < self.pat.len() {
                        p += 1; // skip escapes (e.g. '%]')
                    }
                    if self.p(p) == b']' {
                        break;
                    }
                }
                Ok(p + 1)
            }
            _ => Ok(p),
        }
    }

    /// Whether the class `[p, ec]` (the `[` at `p`, the `]` at `ec`)
    /// contains `c` (`matchbracketclass`).
    fn matchbracketclass(&self, c: u8, mut p: usize, ec: usize) -> bool {
        let mut sig = true;
        if self.p(p + 1) == b'^' {
            sig = false;
            p += 1; // skip the '^'
        }
        loop {
            p += 1;
            if p >= ec {
                break;
            }
            if self.p(p) == L_ESC {
                p += 1;
                if match_class(c, self.p(p)) {
                    return sig;
                }
            } else if self.p(p + 1) == b'-' && p + 2 < ec {
                p += 2;
                if self.p(p - 2) <= c && c <= self.p(p) {
                    return sig;
                }
            } else if self.p(p) == c {
                return sig;
            }
        }
        !sig
    }

    /// Whether the subject byte at `s` matches the single-character class
    /// from `p` to `ep` (`singlematch`).
    fn singlematch(&self, s: usize, p: usize, ep: usize) -> bool {
        if s >= self.src.len() {
            return false;
        }
        let c = self.src[s];
        match self.p(p) {
            b'.' => true, // matches any char
            L_ESC => match_class(c, self.p(p + 1)),
            b'[' => self.matchbracketclass(c, p, ep - 1),
            pc => pc == c,
        }
    }

    /// Records the first error of a match and fails the current step. The
    /// recursion returns plain `Option`s, with the error out of band, so
    /// its frames carry no `Result` machinery: in a debug build a deep
    /// match stays small next to a deep chain of C calls.
    fn fail(&mut self, err: PatternError) -> Option<usize> {
        if self.error.is_none() {
            self.error = Some(err);
        }
        None
    }

    /// Matches the pattern from `p` at subject position `s` (`match`) and
    /// reports an error the match ran into.
    fn run(&mut self, s: usize, p: usize) -> Result<Option<usize>, PatternError> {
        let res = self.do_match(s, p);
        match self.error.take() {
            Some(err) => Err(err),
            None => Ok(res),
        }
    }

    /// `%bxy` with `x` and `y` at `p` (`matchbalance`).
    fn matchbalance(&mut self, s: usize, p: usize) -> Option<usize> {
        if p + 1 >= self.pat.len() {
            return self.fail(PatternError::MissingBalanceArguments);
        }
        if self.s(s) != self.p(p) {
            return None;
        }
        let (b, e) = (self.p(p), self.p(p + 1));
        let mut cont = 1;
        let mut s = s + 1;
        while s < self.src.len() {
            let c = self.src[s];
            if c == e {
                cont -= 1;
                if cont == 0 {
                    return Some(s + 1);
                }
            } else if c == b {
                cont += 1;
            }
            s += 1;
        }
        None // string ends out of balance
    }

    /// The greedy repetitions `*` and `+` (`max_expand`).
    fn max_expand(&mut self, s: usize, p: usize, ep: usize) -> Option<usize> {
        let mut i = 0; // counts maximum expand for item
        while self.singlematch(s + i, p, ep) {
            i += 1;
        }
        // keeps trying to match with the maximum repetitions
        loop {
            let res = self.do_match(s + i, ep + 1);
            if res.is_some() || i == 0 || self.error.is_some() {
                return res;
            }
            i -= 1; // else didn't match; reduce 1 repetition to try again
        }
    }

    /// The lazy repetition `-` (`min_expand`).
    fn min_expand(&mut self, mut s: usize, p: usize, ep: usize) -> Option<usize> {
        loop {
            let res = self.do_match(s, ep + 1);
            if res.is_some() || self.error.is_some() {
                return res;
            } else if self.singlematch(s, p, ep) {
                s += 1; // try with one more repetition
            } else {
                return None;
            }
        }
    }

    /// Opens a capture at `s`, of length `what` ([`CAP_UNFINISHED`] or
    /// [`CAP_POSITION`]), and matches the rest (`start_capture`).
    fn start_capture(&mut self, s: usize, p: usize, what: isize) -> Option<usize> {
        let level = self.level;
        if level >= LUA_MAXCAPTURES {
            return self.fail(PatternError::TooManyCaptures);
        }
        self.capture[level] = Capture { init: s, len: what };
        self.level = level + 1;
        let res = self.do_match(s, p);
        if res.is_none() {
            self.level -= 1; // undo capture
        }
        res
    }

    /// Closes the innermost open capture at `s` and matches the rest
    /// (`end_capture`).
    fn end_capture(&mut self, s: usize, p: usize) -> Option<usize> {
        let l = match self.capture_to_close() {
            Ok(l) => l,
            Err(err) => return self.fail(err),
        };
        self.capture[l].len = (s - self.capture[l].init) as isize; // close capture
        let res = self.do_match(s, p);
        if res.is_none() {
            self.capture[l].len = CAP_UNFINISHED; // undo capture
        }
        res
    }

    /// The back-reference `%<l>` at `s` (`match_capture`).
    fn match_capture(&mut self, s: usize, l: u8) -> Option<usize> {
        let l = match self.check_capture(l) {
            Ok(l) => l,
            Err(err) => return self.fail(err),
        };
        let Capture { init, len } = self.capture[l];
        // A back-reference to a position capture compares with the
        // reference's length cast (`(size_t)CAP_POSITION`), which no
        // subject is long enough for.
        let len = usize::try_from(len).ok()?;
        (self.src.len().saturating_sub(s) >= len
            && self.src[init..init + len] == self.src[s..s + len])
            .then_some(s + len)
    }

    /// The frontier `%f[set]` with the `[` at `p`, at subject position
    /// `s` (the `'f'` case of `match`): the end of the set if the
    /// transition into the set is at `s`.
    fn frontier(&mut self, s: usize, p: usize) -> Option<usize> {
        if self.p(p) != b'[' {
            return self.fail(PatternError::MissingFrontierBracket);
        }
        let ep = match self.classend(p) {
            Ok(ep) => ep, // points to what is next
            Err(err) => return self.fail(err),
        };
        let previous = if s == 0 { 0 } else { self.src[s - 1] };
        (!self.matchbracketclass(previous, p, ep - 1)
            && self.matchbracketclass(self.s(s), p, ep - 1))
        .then_some(ep)
    }

    /// Matches the pattern from `p` at subject position `s` (`match`): the
    /// end of the match, or `None` (also after an error, which
    /// [`fail`](Self::fail) recorded). The loop replaces the reference's
    /// `goto init` tail calls; every real recursion is counted against
    /// `max_depth` (`MAXCCALLS`, 200 by default).
    fn do_match(&mut self, mut s: usize, mut p: usize) -> Option<usize> {
        if self.error.is_some() {
            return None;
        }
        if self.matchdepth == 0 {
            return self.fail(PatternError::TooComplex);
        }
        self.matchdepth -= 1;
        let res = loop {
            if p == self.pat.len() {
                break Some(s); // end of pattern
            }
            match self.p(p) {
                b'(' => {
                    // start capture
                    break if self.p(p + 1) == b')' {
                        // position capture?
                        self.start_capture(s, p + 2, CAP_POSITION)
                    } else {
                        self.start_capture(s, p + 1, CAP_UNFINISHED)
                    };
                }
                b')' => break self.end_capture(s, p + 1), // end capture
                // is the '$' the last char in pattern?
                b'$' if p + 1 == self.pat.len() => {
                    break (s == self.src.len()).then_some(s); // check end of string
                }
                // escaped sequences not in the format class[*+?-]?
                L_ESC if self.p(p + 1) == b'b' => {
                    // balanced string?
                    match self.matchbalance(s, p + 2) {
                        Some(e) => {
                            s = e;
                            p += 4;
                        }
                        None => break None,
                    }
                }
                L_ESC if self.p(p + 1) == b'f' => {
                    // frontier?
                    match self.frontier(s, p + 2) {
                        Some(ep) => p = ep,
                        None => break None, // match failed
                    }
                }
                L_ESC if self.p(p + 1).is_ascii_digit() => {
                    // capture results (%0-%9)?
                    match self.match_capture(s, self.p(p + 1)) {
                        Some(e) => {
                            s = e;
                            p += 2;
                        }
                        None => break None,
                    }
                }
                _ => {
                    // pattern class plus optional suffix
                    let ep = match self.classend(p) {
                        Ok(ep) => ep, // points to optional suffix
                        Err(err) => break self.fail(err),
                    };
                    let suffix = self.p(ep);
                    // does not match at least once?
                    if !self.singlematch(s, p, ep) {
                        if matches!(suffix, b'*' | b'?' | b'-') {
                            // accept empty?
                            p = ep + 1;
                            continue;
                        }
                        break None; // '+' or no suffix
                    }
                    // matched once
                    match suffix {
                        b'?' => {
                            // optional
                            let res = self.do_match(s + 1, ep + 1);
                            if res.is_some() || self.error.is_some() {
                                break res;
                            }
                            p = ep + 1;
                        }
                        // 1 or more repetitions (1 match already done)
                        b'+' => break self.max_expand(s + 1, p, ep),
                        // 0 or more repetitions
                        b'*' => break self.max_expand(s, p, ep),
                        // 0 or more repetitions (minimum)
                        b'-' => break self.min_expand(s, p, ep),
                        _ => {
                            // no suffix
                            s += 1;
                            p = ep;
                        }
                    }
                }
            }
        };
        self.matchdepth += 1;
        res
    }

    /// Capture `i` of a match from `s` to `e` (`get_onecapture`): without
    /// captures, capture 0 is the whole match.
    fn get_onecapture(
        &self,
        i: usize,
        whole: Option<Range<usize>>,
    ) -> Result<Captured, PatternError> {
        if i >= self.level {
            return match whole {
                Some(range) if i == 0 => Ok(Captured::Str(range)),
                _ => Err(PatternError::InvalidCaptureIndex(i as i64 + 1)),
            };
        }
        let Capture { init, len } = self.capture[i];
        match len {
            CAP_UNFINISHED => Err(PatternError::UnfinishedCapture),
            CAP_POSITION => Ok(Captured::Pos(init as i64 + 1)),
            len => Ok(Captured::Str(init..init + len as usize)),
        }
    }

    /// All captures of a match from `s` to `e`, the whole match if the
    /// pattern has none (`push_captures`); `find` passes no match, so it
    /// gets only the explicit captures.
    fn captures(&self, whole: Option<Range<usize>>) -> Result<Vec<Captured>, PatternError> {
        let nlevels = if self.level == 0 && whole.is_some() {
            1
        } else {
            self.level
        };
        (0..nlevels)
            .map(|i| self.get_onecapture(i, whole.clone()))
            .collect()
    }
}

/// Bitmask lookup tables for [`match_class`], precomputed at compile time
/// for the C locale.
const CHAR_CLASS: [u16; 256] = {
    let mut t = [0u16; 256];
    let mut i = 0usize;
    while i < 256 {
        let c = i as u8;
        let mut m = 0u16;
        if c.is_ascii_alphabetic() {
            m |= 1 << 0; // a
        }
        if c.is_ascii_control() {
            m |= 1 << 1; // c
        }
        if c.is_ascii_digit() {
            m |= 1 << 2; // d
        }
        if c.is_ascii_graphic() {
            m |= 1 << 3; // g
        }
        if c.is_ascii_lowercase() {
            m |= 1 << 4; // l
        }
        if c.is_ascii_punctuation() {
            m |= 1 << 5; // p
        }
        if c.is_ascii_whitespace() || c == 0x0b {
            m |= 1 << 6; // s
        }
        if c.is_ascii_uppercase() {
            m |= 1 << 7; // u
        }
        if c.is_ascii_alphanumeric() {
            m |= 1 << 8; // w
        }
        if c.is_ascii_hexdigit() {
            m |= 1 << 9; // x
        }
        if c == 0 {
            m |= 1 << 10; // z
        }
        t[i] = m;
        i += 1;
    }
    t
};

const CLASS_BIT: [u16; 256] = {
    let mut t = [0u16; 256];
    t[b'a' as usize] = 1 << 0;
    t[b'A' as usize] = 1 << 0;
    t[b'c' as usize] = 1 << 1;
    t[b'C' as usize] = 1 << 1;
    t[b'd' as usize] = 1 << 2;
    t[b'D' as usize] = 1 << 2;
    t[b'g' as usize] = 1 << 3;
    t[b'G' as usize] = 1 << 3;
    t[b'l' as usize] = 1 << 4;
    t[b'L' as usize] = 1 << 4;
    t[b'p' as usize] = 1 << 5;
    t[b'P' as usize] = 1 << 5;
    t[b's' as usize] = 1 << 6;
    t[b'S' as usize] = 1 << 6;
    t[b'u' as usize] = 1 << 7;
    t[b'U' as usize] = 1 << 7;
    t[b'w' as usize] = 1 << 8;
    t[b'W' as usize] = 1 << 8;
    t[b'x' as usize] = 1 << 9;
    t[b'X' as usize] = 1 << 9;
    t[b'z' as usize] = 1 << 10;
    t[b'Z' as usize] = 1 << 10;
    t
};

/// Whether byte `c` is in the class `%<cl>` (`match_class`), in the C
/// locale; a letter that names no class, or any other byte, matches
/// itself.
#[inline(always)]
fn match_class(c: u8, cl: u8) -> bool {
    let bit = CLASS_BIT[cl as usize];
    if bit == 0 {
        return cl == c;
    }
    let matched = (CHAR_CLASS[c as usize] & bit) != 0;
    // Lowercase ASCII letters have bit 0x20 set; uppercase have it clear.
    if cl & 0x20 != 0 { matched } else { !matched }
}

/// Fast necessary condition on the first subject byte of a pattern match,
/// used to skip non-matching bytes without entering [`MatchState::do_match`].
#[derive(Clone, Copy)]
enum StartFilter {
    None,
    Byte(u8),
    Class(u8),
}

impl StartFilter {
    fn from_pattern(pat: &[u8], max_depth: u32) -> Self {
        let mut p = 0;
        if pat.first() == Some(&b'(') && pat.get(1) != Some(&b')') {
            if max_depth < 2 {
                return StartFilter::None;
            }
            p = 1;
        }
        let Some(&c) = pat.get(p) else {
            return StartFilter::None;
        };
        if !SPECIALS.contains(&c) {
            if matches!(pat.get(p + 1), Some(b'*' | b'?' | b'-')) {
                return StartFilter::None;
            }
            return StartFilter::Byte(c);
        }
        if c == L_ESC {
            let Some(&cl) = pat.get(p + 1) else {
                return StartFilter::None;
            };
            if CLASS_BIT[cl as usize] != 0 && !matches!(pat.get(p + 2), Some(b'*' | b'?' | b'-')) {
                return StartFilter::Class(cl);
            }
        }
        StartFilter::None
    }

    /// Finds the next index `>= from` in `src` that can satisfy the filter,
    /// or `None` if no remaining byte in `src` can match.
    #[inline]
    fn find_next(self, src: &[u8], from: usize) -> Option<usize> {
        let slice = src.get(from..)?;
        match self {
            StartFilter::None => Some(from),
            StartFilter::Byte(b) => slice.iter().position(|&c| c == b).map(|o| from + o),
            StartFilter::Class(cl) => slice
                .iter()
                .position(|&c| match_class(c, cl))
                .map(|o| from + o),
        }
    }
}

/// Whether the pattern has no special characters (`nospecials`).
fn nospecials(p: &[u8]) -> bool {
    !p.iter().any(|c| SPECIALS.contains(c))
}

/// The first occurrence of `needle` in `haystack` (`lmemfind`); an empty
/// needle is found at the start.
fn lmemfind(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() {
        return Some(0); // empty strings are everywhere
    }
    let nlen = needle.len();
    if nlen > haystack.len() {
        return None;
    }
    let (first, rest) = (needle[0], &needle[1..]);
    let limit = haystack.len() - nlen + 1;
    let mut pos = 0;
    while pos < limit {
        let off = haystack[pos..limit].iter().position(|&b| b == first)?;
        let i = pos + off;
        if haystack[i + 1..i + nlen] == *rest {
            return Some(i);
        }
        pos = i + 1;
    }
    None
}

// ---------------------------------------------------------------------------
// The library functions
// ---------------------------------------------------------------------------

/// Argument `arg` as a string handle (`luaL_checklstring`): a number is
/// converted in place, as `lua_tolstring` does, so the stack slot keeps
/// the string alive and later reads see the string.
fn check_lstring(state: &mut State, arg: usize) -> Result<Gc<LuaString>, LuaError> {
    if let Value::String(s) = state.arg(arg) {
        return Ok(s);
    }
    let bytes = state.check_string(arg)?;
    let s = state.heap.new_string(&bytes);
    let idx = state.ci().func + arg;
    state.thread.stack[idx] = Value::String(s);
    Ok(s)
}

/// Pushes the captures of a match on `subject` (`push_captures`, with
/// `luaL_checkstack`) and returns how many.
fn push_captures(
    state: &mut State,
    subject: Gc<LuaString>,
    caps: &[Captured],
) -> Result<usize, LuaError> {
    state.check_stack(caps.len())?;
    for cap in caps {
        let v = capture_value(state, subject, cap)?;
        state.push(v)?;
    }
    Ok(caps.len())
}

/// The value of one capture (`push_onecapture`): a string, or the position
/// as an integer.
#[inline]
fn capture_value(
    state: &mut State,
    subject: Gc<LuaString>,
    cap: &Captured,
) -> Result<Value, LuaError> {
    Ok(match cap {
        Captured::Pos(pos) => Value::Integer(*pos),
        Captured::Str(range) => {
            let len = range.len();
            if len <= crate::value::MAX_SHORT_LEN {
                let mut buf = [0u8; crate::value::MAX_SHORT_LEN];
                buf[..len].copy_from_slice(&state.heap.get(subject)?.as_bytes()[range.clone()]);
                state.string_value(&buf[..len])
            } else {
                let bytes = state.heap.get(subject)?.as_bytes()[range.clone()].to_vec();
                state.string_value_owned(bytes)
            }
        }
    })
}

/// The start of a search at argument 3 (`posrelatI(luaL_optinteger(L, 3,
/// 1), ls) - 1`), as a 0-based position; it can be after the end.
fn init_arg(state: &mut State, len: usize) -> Result<usize, LuaError> {
    let init = state.opt_integer(3, 1)?;
    Ok(posrelat(init, len) - 1)
}

/// What a `find` or `match` found.
enum Found {
    Nothing,
    /// A plain or pattern `find`: the 0-based range and the captures.
    Find(Range<usize>, Vec<Captured>),
    /// A `match`: the captures, or the whole match.
    Match(Vec<Captured>),
}

/// The body of `string.find` and `string.match` (`str_find_aux`).
fn str_find_aux(state: &mut State, find: bool) -> Result<usize, LuaError> {
    let s = check_lstring(state, 1)?;
    let p = check_lstring(state, 2)?;
    let ls = state.heap.get(s)?.len();
    let init = init_arg(state, ls)?;
    if init > ls {
        // start after string's end?
        state.push(Value::Nil)?; // cannot find anything
        return Ok(1);
    }
    let plain = find && super::super::lauxlib::truthy(state.arg(4));
    let found = {
        let subject = state.heap.get(s)?.as_bytes();
        let pat = state.heap.get(p)?.as_bytes();
        // explicit request or no special characters?
        if find && (plain || nospecials(pat)) {
            // do a plain search
            Ok(
                lmemfind(&subject[init..], pat).map_or(Found::Nothing, |pos| {
                    Found::Find(init + pos..init + pos + pat.len(), Vec::new())
                }),
            )
        } else {
            find_pattern(subject, pat, init, find, state.max_c_calls)
        }
    };
    let found = found.map_err(|e| e.raise(state))?;
    match found {
        Found::Nothing => {
            state.push(Value::Nil)?; // not found
            Ok(1)
        }
        Found::Find(range, caps) => {
            state.push(Value::Integer(range.start as i64 + 1))?; // start
            state.push(Value::Integer(range.end as i64))?; // end
            Ok(push_captures(state, s, &caps)? + 2)
        }
        Found::Match(caps) => push_captures(state, s, &caps),
    }
}

/// The pattern search of [`str_find_aux`], from `init`.
fn find_pattern(
    subject: &[u8],
    pat: &[u8],
    init: usize,
    find: bool,
    max_depth: u32,
) -> Result<Found, PatternError> {
    let anchor = pat.first() == Some(&b'^');
    let pat = if anchor { &pat[1..] } else { pat }; // skip anchor character
    let filter = if anchor {
        StartFilter::None
    } else {
        StartFilter::from_pattern(pat, max_depth)
    };
    let mut ms = MatchState::new(subject, pat, max_depth);
    let mut s1 = init;
    loop {
        if !matches!(filter, StartFilter::None) {
            let Some(next) = filter.find_next(subject, s1) else {
                return Ok(Found::Nothing);
            };
            s1 = next;
        }
        ms.reprep(max_depth);
        if let Some(res) = ms.run(s1, 0)? {
            return Ok(if find {
                Found::Find(s1..res, ms.captures(None)?)
            } else {
                Found::Match(ms.captures(Some(s1..res))?)
            });
        }
        if s1 >= subject.len() || anchor {
            return Ok(Found::Nothing);
        }
        s1 += 1;
    }
}

/// `string.find(s, pattern [, init [, plain]])` (`str_find`): the start
/// and end of the first match and its captures, or `nil`.
pub(super) fn find(state: &mut State) -> Result<usize, LuaError> {
    str_find_aux(state, true)
}

/// `string.match(s, pattern [, init])` (`str_match`): the captures of the
/// first match (the whole match without captures), or `nil`.
pub(super) fn match_(state: &mut State) -> Result<usize, LuaError> {
    str_find_aux(state, false)
}

/// `string.gmatch(s, pattern [, init])` (`gmatch`): an iterator over the
/// matches. Where the reference keeps a `GMatchState` userdata, the
/// iterator keeps the subject, the pattern, the current position and the
/// end of the last match (`-1` for none) as its four upvalues.
pub(super) fn gmatch(state: &mut State) -> Result<usize, LuaError> {
    let s = check_lstring(state, 1)?;
    let p = check_lstring(state, 2)?;
    let ls = state.heap.get(s)?.len();
    // start after string's end? (avoid overflows in 's + init')
    let init = init_arg(state, ls)?.min(ls + 1);
    let iter = state.new_rust_function(
        gmatch_aux,
        alloc::vec![
            Value::String(s),
            Value::String(p),
            Value::Integer(init as i64),
            Value::Integer(-1),
        ],
    );
    state.push(iter)?;
    Ok(1)
}

/// The iterator of `string.gmatch` (`gmatch_aux`): the captures of the
/// next match that does not end where the last one did, or nothing.
fn gmatch_aux(state: &mut State) -> Result<usize, LuaError> {
    let Value::RustFunction(this) = state.thread.stack[state.ci().func] else {
        return Ok(0);
    };
    // The upvalues are the ones `gmatch` set, unless `debug.setupvalue`
    // changed them: then the iteration ends instead of misreading them.
    let (Value::String(s), Value::String(p), Value::Integer(src), Value::Integer(lastmatch)) = (
        state.rust_upvalue(0)?,
        state.rust_upvalue(1)?,
        state.rust_upvalue(2)?,
        state.rust_upvalue(3)?,
    ) else {
        return Err(state.l_error(b"invalid gmatch state"));
    };
    let found = {
        let subject = state.heap.get(s)?.as_bytes();
        let pat = state.heap.get(p)?.as_bytes();
        let lastmatch = usize::try_from(lastmatch).ok();
        let max_depth = state.max_c_calls;
        let filter = StartFilter::from_pattern(pat, max_depth);
        let mut ms = MatchState::new(subject, pat, max_depth);
        let mut found = Ok(None);
        let mut pos = usize::try_from(src).unwrap_or(usize::MAX);
        while pos <= subject.len() {
            if !matches!(filter, StartFilter::None) {
                let Some(next) = filter.find_next(subject, pos) else {
                    break;
                };
                pos = next;
            }
            ms.reprep(max_depth);
            match ms.run(pos, 0) {
                Ok(Some(e)) if Some(e) != lastmatch => {
                    found = ms.captures(Some(pos..e)).map(|caps| Some((e, caps)));
                    break;
                }
                Ok(_) => pos += 1,
                Err(e) => {
                    found = Err(e);
                    break;
                }
            }
        }
        found
    };
    match found.map_err(|e| e.raise(state))? {
        None => Ok(0), // not found
        Some((e, caps)) => {
            state
                .heap
                .set_rust_upvalue(this, 3, Value::Integer(e as i64))?;
            state
                .heap
                .set_rust_upvalue(this, 4, Value::Integer(e as i64))?;
            push_captures(state, s, &caps)
        }
    }
}

/// The kind of the replacement of `string.gsub` (`lua_type(L, 3)`).
enum Repl {
    /// A string or a number: its text, with `%` escapes (`add_s`).
    Text(Vec<u8>),
    /// A table, indexed with the first capture.
    Table(Value),
    /// A function, called with the captures.
    Function(Value),
}

/// What one step of `gsub` found.
enum Step {
    /// A match ending at `e`; for a table or function replacement, the
    /// captures to look up or pass (the text one is already added).
    Match(usize, Vec<Captured>),
    /// No match here: skip one byte.
    Skip,
    /// The end of the subject.
    End,
}

/// The replacement text `news` for a match from `s` to `e` (`add_s`).
fn add_s(
    ms: &MatchState<'_>,
    buf: &mut Vec<u8>,
    news: &[u8],
    whole: Range<usize>,
) -> Result<(), PatternError> {
    let mut rest = news;
    while let Some(i) = rest.iter().position(|&c| c == L_ESC) {
        buf.extend_from_slice(&rest[..i]);
        let c = rest.get(i + 1).copied().unwrap_or(0); // skip ESC
        if c == L_ESC {
            buf.push(c); // '%%'
        } else if c == b'0' {
            buf.extend_from_slice(&ms.src[whole.clone()]); // '%0'
        } else if c.is_ascii_digit() {
            // '%n'
            match ms.get_onecapture((c - b'1') as usize, Some(whole.clone()))? {
                Captured::Pos(pos) => push_integer(buf, pos),
                Captured::Str(range) => buf.extend_from_slice(&ms.src[range]),
            }
        } else {
            return Err(PatternError::InvalidReplacementEscape);
        }
        rest = &rest[(i + 2).min(rest.len())..];
    }
    buf.extend_from_slice(rest);
    Ok(())
}

/// Adds the value a table or function replacement produced for the match
/// `whole` (the end of `add_value`): `nil` or `false` keeps the original
/// text and returns `false` (nothing changed); a string or number is the
/// replacement; anything else is an error.
fn add_value(
    state: &mut State,
    buf: &mut Vec<u8>,
    subject: Gc<LuaString>,
    whole: Range<usize>,
    v: Value,
) -> Result<bool, LuaError> {
    match v {
        Value::Nil | Value::Boolean(false) => {
            // keep original text
            buf.extend_from_slice(&state.heap.get(subject)?.as_bytes()[whole]);
            Ok(false)
        }
        Value::String(r) => {
            buf.extend_from_slice(state.heap.get(r)?.as_bytes());
            Ok(true)
        }
        Value::Integer(i) => {
            push_number(buf, Number::Int(i));
            Ok(true)
        }
        Value::Float(f) => {
            push_number(buf, Number::Float(f));
            Ok(true)
        }
        v => {
            let mut msg = b"invalid replacement value (a ".to_vec();
            msg.extend_from_slice(v.type_name().as_bytes());
            msg.push(b')');
            Err(state.l_error(&msg))
        }
    }
}

/// One match attempt of `gsub` at `src` (the body of `str_gsub`'s loop
/// up to `add_value`): a text replacement is added to `buf` here. It is a
/// function of its own, never inlined, so the [`MatchState`] is not on the
/// Rust stack while a replacement function runs: `gsub` can nest up to
/// the C-call limit.
#[inline(never)]
#[allow(clippy::too_many_arguments)]
fn gsub_step(
    state: &State,
    s: Gc<LuaString>,
    p: Gc<LuaString>,
    anchor: bool,
    src: usize,
    lastmatch: Option<usize>,
    repl: &Repl,
    buf: &mut Vec<u8>,
) -> Result<Result<Step, PatternError>, LuaError> {
    let subject = state.heap.get(s)?.as_bytes();
    let pat = state.heap.get(p)?.as_bytes();
    let pat = if anchor { &pat[1..] } else { pat }; // skip anchor character
    let mut ms = MatchState::new(subject, pat, state.max_c_calls); // (re)prepare state for new match
    Ok(match ms.run(src, 0) {
        Ok(Some(e)) if Some(e) != lastmatch => match repl {
            Repl::Text(news) => add_s(&ms, buf, news, src..e).map(|()| Step::Match(e, Vec::new())),
            // the first capture is the index
            Repl::Table(_) => ms
                .get_onecapture(0, Some(src..e))
                .map(|cap| Step::Match(e, alloc::vec![cap])),
            // all captures as arguments
            Repl::Function(_) => ms.captures(Some(src..e)).map(|caps| Step::Match(e, caps)),
        },
        Ok(_) if src < subject.len() => Ok(Step::Skip),
        Ok(_) => Ok(Step::End),
        Err(e) => Err(e),
    })
}

/// The value of a table replacement: the table indexed with the first
/// capture, with metamethods (`lua_gettable` in `add_value`).
#[inline(never)]
fn index_repl(
    state: &mut State,
    t: Value,
    subject: Gc<LuaString>,
    cap: &Captured,
) -> Result<Value, LuaError> {
    let top = state.thread.top;
    let key = capture_value(state, subject, cap)?;
    state.push(key)?; // keep the key alive
    let v = state.get_index(t, key)?;
    state.thread.top = top;
    Ok(v)
}

/// The value of a function replacement: the function called with all
/// captures (`lua_call` in `add_value`). The result is read before
/// anything can collect it. Like [`gsub_step`], a function of its own,
/// so `gsub`'s frame stays small on a deep chain of nested calls.
#[inline(never)]
fn call_repl(
    state: &mut State,
    f: Value,
    subject: Gc<LuaString>,
    caps: &[Captured],
) -> Result<Value, LuaError> {
    let top = state.thread.top;
    state.push(f)?;
    push_captures(state, subject, caps)?;
    state.call_noyield(top, 1)?;
    let v = state.thread.stack[top];
    state.thread.top = top;
    Ok(v)
}

/// Fast path for `string.gsub` with a text replacement (never calls Lua, so
/// the entire subject can be processed in a single pass with one
/// [`MatchState`] and bulk-copied non-matching spans).
fn gsub_text(
    state: &mut State,
    s: Gc<LuaString>,
    p: Gc<LuaString>,
    news: &[u8],
    anchor: bool,
    max_s: i64,
) -> Result<usize, LuaError> {
    let mem_limit = state.heap.memory_limit();
    let max_depth = state.max_c_calls;
    let has_esc = news.contains(&L_ESC);
    let mut buf = Vec::new();
    let mut n = 0i64;
    let res: Result<(bool, usize), Result<PatternError, LuaError>> = (|| {
        let subject = state
            .heap
            .get(s)
            .map_err(|e| Err(LuaError::from(e)))?
            .as_bytes();
        let pat = state
            .heap
            .get(p)
            .map_err(|e| Err(LuaError::from(e)))?
            .as_bytes();
        let pat = if anchor { &pat[1..] } else { pat };
        let filter = if anchor {
            StartFilter::None
        } else {
            StartFilter::from_pattern(pat, max_depth)
        };
        let mut ms = MatchState::new(subject, pat, max_depth);
        let mut src = 0usize;
        let mut lastmatch = None;
        let mut changed = false;
        while n < max_s {
            if !matches!(filter, StartFilter::None) {
                let Some(next) = filter.find_next(subject, src) else {
                    if changed {
                        buf.extend_from_slice(&subject[src..]);
                    }
                    src = subject.len();
                    break;
                };
                if next > src {
                    if changed {
                        buf.extend_from_slice(&subject[src..next]);
                    }
                    src = next;
                }
            }
            ms.reprep(max_depth);
            match ms.run(src, 0).map_err(Ok)? {
                Some(e) if Some(e) != lastmatch => {
                    if !changed {
                        buf.reserve(subject.len());
                        buf.extend_from_slice(&subject[..src]);
                        changed = true;
                    }
                    n += 1;
                    if has_esc {
                        add_s(&ms, &mut buf, news, src..e).map_err(Ok)?;
                    } else {
                        buf.extend_from_slice(news);
                    }
                    src = e;
                    lastmatch = Some(e);
                    if let Some(limit) = mem_limit {
                        let needed = core::mem::size_of::<LuaString>().saturating_add(buf.len());
                        if state.used_memory().saturating_add(needed) > limit {
                            // Signal caller to check memory cleanly outside the heap borrow.
                            return Ok((changed, src));
                        }
                    }
                }
                _ if src < subject.len() => {
                    if changed {
                        buf.push(subject[src]);
                    }
                    src += 1;
                }
                _ => break,
            }
            if anchor {
                break;
            }
        }
        Ok((changed, src))
    })();
    let (changed, src) = match res {
        Ok(pair) => pair,
        Err(Ok(pe)) => return Err(pe.raise(state)),
        Err(Err(le)) => return Err(le),
    };
    // If we paused early because of a tight memory limit, finish via the
    // general memory-checking loop from `src`.
    if mem_limit.is_some() && !anchor && n < max_s && src < state.heap.get(s)?.len() {
        let mut src = src;
        let mut lastmatch = Some(src);
        let repl = Repl::Text(news.to_vec());
        state.check_memory(core::mem::size_of::<LuaString>().saturating_add(buf.len()))?;
        while n < max_s {
            let step = gsub_step(state, s, p, anchor, src, lastmatch, &repl, &mut buf)?;
            match step.map_err(|e| e.raise(state))? {
                Step::Match(e, _) => {
                    n += 1;
                    src = e;
                    lastmatch = Some(e);
                    state.check_memory(
                        core::mem::size_of::<LuaString>().saturating_add(buf.len()),
                    )?;
                }
                Step::Skip => {
                    buf.push(state.heap.get(s)?.as_bytes()[src]);
                    src += 1;
                }
                Step::End => break,
            }
        }
        let tail_len = state.heap.get(s)?.len() - src;
        state.check_memory(
            core::mem::size_of::<LuaString>()
                .saturating_add(buf.len())
                .saturating_add(tail_len),
        )?;
        buf.extend_from_slice(&state.heap.get(s)?.as_bytes()[src..]);
        let result = state.string_value_owned(buf);
        state.push(result)?;
        state.push(Value::Integer(n))?;
        return Ok(2);
    }
    let result = if changed {
        let tail_len = state.heap.get(s)?.len() - src;
        state.check_memory(
            core::mem::size_of::<LuaString>()
                .saturating_add(buf.len())
                .saturating_add(tail_len),
        )?;
        buf.extend_from_slice(&state.heap.get(s)?.as_bytes()[src..]);
        state.string_value_owned(buf)
    } else {
        Value::String(s)
    };
    state.push(result)?;
    state.push(Value::Integer(n))?;
    Ok(2)
}

#[cfg_attr(debug_assertions, inline(never))]
fn gsub_text_arg(
    state: &mut State,
    s: Gc<LuaString>,
    p: Gc<LuaString>,
    anchor: bool,
    max_s: i64,
) -> Result<usize, LuaError> {
    let news = state.check_string(3)?;
    gsub_text(state, s, p, &news, anchor, max_s)
}

/// `string.gsub(s, pattern, repl [, n])` (`str_gsub`): `s` with the first
/// `n` matches (all by default) replaced, and the number of matches.
/// A function replacement is called through [`State::call_noyield`], so,
/// as in the reference, it cannot yield.
pub(super) fn gsub(state: &mut State) -> Result<usize, LuaError> {
    let s = check_lstring(state, 1)?; // subject
    let p = check_lstring(state, 2)?; // pattern
    let tr = state.arg(3); // replacement
    let srcl = state.heap.get(s)?.len();
    // max replacements
    let max_s = state.opt_integer(4, srcl as i64 + 1)?;
    let anchor = state.heap.get(p)?.as_bytes().first() == Some(&b'^');
    let repl = match tr {
        Value::String(_) | Value::Integer(_) | Value::Float(_) => {
            return gsub_text_arg(state, s, p, anchor, max_s);
        }
        Value::Table(_) => Repl::Table(tr),
        Value::LuaFunction(_) | Value::RustFunction(_) => Repl::Function(tr),
        _ => return Err(state.type_error(3, "string/function/table")),
    };
    let mut buf = Vec::new();
    let mut src = 0;
    let mut lastmatch = None; // end of last match
    let mut n = 0; // replacement count
    let mut changed = false; // change flag
    while n < max_s {
        let step = gsub_step(state, s, p, anchor, src, lastmatch, &repl, &mut buf)?;
        match step.map_err(|e| e.raise(state))? {
            Step::Match(e, caps) => {
                n += 1;
                let step_changed = match repl {
                    Repl::Text(_) => true,
                    Repl::Table(t) => {
                        let v = index_repl(state, t, s, &caps[0])?;
                        add_value(state, &mut buf, s, src..e, v)?
                    }
                    Repl::Function(f) => {
                        let v = call_repl(state, f, s, &caps)?;
                        add_value(state, &mut buf, s, src..e, v)?
                    }
                };
                changed |= step_changed;
                src = e;
                lastmatch = Some(e);
                state.check_memory(core::mem::size_of::<LuaString>().saturating_add(buf.len()))?;
            }
            Step::Skip => {
                // otherwise, skip one character
                buf.push(state.heap.get(s)?.as_bytes()[src]);
                src += 1;
            }
            Step::End => break, // end of subject
        }
        if anchor {
            break;
        }
    }
    let result = if changed {
        // something changed: create and return new string
        let tail_len = state.heap.get(s)?.len() - src;
        state.check_memory(
            core::mem::size_of::<LuaString>()
                .saturating_add(buf.len())
                .saturating_add(tail_len),
        )?;
        buf.extend_from_slice(&state.heap.get(s)?.as_bytes()[src..]);
        state.string_value_owned(buf)
    } else {
        Value::String(s) // return original string
    };
    state.push(result)?;
    state.push(Value::Integer(n))?; // number of substitutions
    Ok(2)
}
