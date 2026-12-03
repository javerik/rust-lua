//! Parser tests. Each task of #4 has its own file; this file holds the
//! shared helpers.

mod errors;
mod expr;
mod foundation;
#[cfg(feature = "std")]
mod limits;
mod lines;
mod stat;

use alloc::string::String;

use super::{Parser, parse, print};
use crate::lex::Lexer;

/// Parses `src` (chunk name `=t`) and returns the printed AST.
#[track_caller]
pub(super) fn parse_ok(src: &str) -> String {
    match parse(Lexer::new(src.as_bytes(), b"=t")) {
        Ok(block) => print(&block),
        Err(err) => panic!("unexpected error for {src:?}: {err}"),
    }
}

/// Parses `src` (chunk name `=t`) and returns the error message.
#[track_caller]
pub(super) fn parse_err(src: &str) -> String {
    match parse(Lexer::new(src.as_bytes(), b"=t")) {
        Ok(block) => panic!("no error for {src:?}, got:\n{}", print(&block)),
        Err(err) => String::from_utf8(err.message().to_vec()).unwrap(),
    }
}

/// A parser for `src` (chunk name `=t`) with the first token read.
pub(super) fn parser(src: &str) -> Parser<'_> {
    let mut parser = Parser::new(Lexer::new(src.as_bytes(), b"=t"));
    parser.next().unwrap();
    parser
}

/// The message of a syntax error.
pub(super) fn message(err: &crate::lex::SyntaxError) -> String {
    String::from_utf8(err.message().to_vec()).unwrap()
}
