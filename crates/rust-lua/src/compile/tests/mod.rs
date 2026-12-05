//! Compiler tests. Each task of #6 has its own file; this file holds the
//! shared helpers.
//!
//! # Expected listings
//!
//! The expected listings are the output of the reference compiler, Lua
//! 5.5.1, with the memory addresses removed. To regenerate the listing for
//! a source `SRC`:
//!
//! ```sh
//! printf '%s' "$SRC" | luac5.5 -l -l -p - | sed -E \
//!     -e 's/ at 0x[0-9a-f]+\)$/)/' \
//!     -e 's/ for 0x[0-9a-f]+:$/:/' \
//!     -e 's/\t; 0x[0-9a-f]+$//'
//! ```
//!
//! The three expressions remove the address in each function header, in
//! the headers of the constant, local and upvalue sections, and the
//! comment of `CLOSURE`. Reading from standard input names the chunk
//! `=stdin`, which is the chunk name the helpers use, so headers show
//! `<stdin:…>`. The output starts with an empty line, so the expected
//! strings start with a newline. Keep the tabs and trailing spaces.
//! Where `luac` reserves `global` (its default build does not), say so next
//! to the test.

mod decl;
mod dump;
mod expr;
mod foundation;
mod golden;
mod limits;
mod stat;

use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::Write;

use super::{compile, listing};
pub(super) use crate::lex::Lexer;
pub(super) use crate::parse::parse;

/// The chunk name of the tests, the one `luac` gives standard input.
pub(super) const CHUNK: &[u8] = b"=stdin";

/// Parses and compiles `src`, and returns its listing.
#[track_caller]
pub(super) fn listing_ok(src: &str) -> String {
    let block = match parse(Lexer::new(src.as_bytes(), CHUNK)) {
        Ok(block) => block,
        Err(err) => panic!("parse error for {src:?}: {err}"),
    };
    let ast_listing = match compile(&block, CHUNK) {
        Ok(proto) => listing(&proto),
        Err(err) => panic!("compile error for {src:?}: {err}"),
    };
    let direct_listing = match super::compile_chunk(src.as_bytes(), CHUNK, crate::parse::MAX_LEVELS)
    {
        Ok(proto) => listing(&proto),
        Err(err) => panic!("direct compile error for {src:?}: {err}"),
    };
    if direct_listing != ast_listing {
        panic!(
            "direct compiler listing of {src:?} differs from AST compiler (- ast, + direct):\n{}",
            line_diff(&ast_listing, &direct_listing)
        );
    }
    ast_listing
}

/// Parses `src`, which must be valid syntax, and returns the message of the
/// compile error.
#[track_caller]
pub(super) fn compile_err(src: &str) -> String {
    let block = match parse(Lexer::new(src.as_bytes(), CHUNK)) {
        Ok(block) => block,
        Err(err) => panic!("parse error for {src:?}: {err}"),
    };
    match compile(&block, CHUNK) {
        Ok(proto) => panic!("no compile error for {src:?}, got:{}", listing(&proto)),
        Err(err) => String::from_utf8_lossy(err.message()).into_owned(),
    }
}

/// Parses and compiles `src`, which must fail, and returns the message of
/// the stage that reports the error: the parser for syntax errors and for
/// the local-variable limit, which it checks itself, and the compiler for
/// the other compile errors.
#[track_caller]
pub(super) fn pipeline_err(src: &str) -> String {
    let block = match parse(Lexer::new(src.as_bytes(), CHUNK)) {
        Ok(block) => block,
        Err(err) => return String::from_utf8_lossy(err.message()).into_owned(),
    };
    match compile(&block, CHUNK) {
        Ok(proto) => panic!("no error for {src:?}, got:{}", listing(&proto)),
        Err(err) => String::from_utf8_lossy(err.message()).into_owned(),
    }
}

/// Checks that the listing of `src` is `expected`, and reports the
/// difference line by line otherwise.
#[track_caller]
pub(super) fn assert_listing(src: &str, expected: &str) {
    let actual = listing_ok(src);
    if actual != expected {
        panic!(
            "listing of {src:?} differs (- expected, + actual):\n{}",
            line_diff(expected, &actual)
        );
    }
}

/// A line diff of `expected` and `actual`: unchanged lines start with two
/// spaces, missing ones with `- `, extra ones with `+ `. Tabs show as `→`.
fn line_diff(expected: &str, actual: &str) -> String {
    let a: Vec<&str> = expected.split('\n').collect();
    let b: Vec<&str> = actual.split('\n').collect();
    // Longest common subsequence table, filled from the end.
    let mut lcs = alloc::vec![alloc::vec![0usize; b.len() + 1]; a.len() + 1];
    for i in (0..a.len()).rev() {
        for j in (0..b.len()).rev() {
            lcs[i][j] = if a[i] == b[j] {
                lcs[i + 1][j + 1] + 1
            } else {
                lcs[i + 1][j].max(lcs[i][j + 1])
            };
        }
    }
    let mut out = String::new();
    let mut line = |prefix: &str, text: &str| {
        let _ = writeln!(out, "{prefix}{}", text.replace('\t', "→"));
    };
    let (mut i, mut j) = (0, 0);
    while i < a.len() || j < b.len() {
        if i < a.len() && j < b.len() && a[i] == b[j] {
            line("  ", a[i]);
            i += 1;
            j += 1;
        } else if j < b.len() && (i == a.len() || lcs[i][j + 1] >= lcs[i + 1][j]) {
            line("+ ", b[j]);
            j += 1;
        } else {
            line("- ", a[i]);
            i += 1;
        }
    }
    out
}

#[test]
fn line_diff_marks_changes() {
    assert_eq!(line_diff("a\nb\tc\nd", "a\nx\nd"), "  a\n+ x\n- b→c\n  d\n");
}

#[test]
fn file_source_skips_a_bom_and_a_comment_line() {
    use super::prepare_file_source;

    assert_eq!(prepare_file_source(b"return 1"), b"return 1");
    assert_eq!(prepare_file_source(b"\xEF\xBB\xBFreturn 1"), b"return 1");
    assert_eq!(
        prepare_file_source(b"#!/usr/bin/lua\nreturn 1"),
        b"\nreturn 1"
    );
    assert_eq!(prepare_file_source(b"#only"), b"\n");
    // A binary chunk after the `#` line keeps no newline.
    assert_eq!(prepare_file_source(b"#!lua\n\x1bLua"), b"\x1bLua");
    assert_eq!(prepare_file_source(b"\xEF\xBB\xBF\x1bLua"), b"\x1bLua");
    assert_eq!(prepare_file_source(b"\xEF\xBB\xBF#x\n\x1bLua"), b"\x1bLua");
}

#[test]
fn a_comment_line_is_not_skipped_in_a_text_chunk() {
    use super::compile_chunk;

    let err = compile_chunk(b"#=1", b"=x", crate::parse::MAX_LEVELS).unwrap_err();
    assert_eq!(err.message(), b"x:1: unexpected symbol near '#'");
}
