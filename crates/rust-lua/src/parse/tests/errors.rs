//! Conformance of syntax error messages (#29).
//!
//! Each source is a case that the official Lua 5.5.1 test suite checks (the
//! file and line are given), or a common error. The expected messages are
//! the full messages that the reference `lua5.5` (5.5.1) gives for
//! `load(source)`, so the chunk name is `[string "…"]`. They are compared as
//! bytes, because a chunk name can contain any byte.

use alloc::vec::Vec;

use super::*;

/// The full error message for `src`, loaded with itself as the chunk name,
/// as `load(src)` does.
#[track_caller]
fn load_err(src: &[u8]) -> Vec<u8> {
    match parse(Lexer::new(src, src)) {
        Ok(block) => panic!(
            "no error for {:?}, got:\n{}",
            String::from_utf8_lossy(src),
            print(&block)
        ),
        Err(err) => err.message().to_vec(),
    }
}

#[track_caller]
fn check(cases: &[(&[u8], &[u8])]) {
    for &(src, expected) in cases {
        let got = load_err(src);
        assert_eq!(
            got,
            expected,
            "\nsource:   {:?}\ngot:      {}\nexpected: {}",
            String::from_utf8_lossy(src),
            String::from_utf8_lossy(&got),
            String::from_utf8_lossy(expected)
        );
    }
}

#[test]
fn unclosed_constructor() {
    // errors.lua:65-68
    check(&[(
        b"  local a = {4\n\n",
        b"[string \"  local a = {4...\"]:3: '}' expected (to close '{' at line 1) near <eof>",
    )]);
}

#[test]
fn tokens_in_error_messages() {
    // errors.lua:686-697
    check(&[
        (
            b"syntax error",
            b"[string \"syntax error\"]:1: syntax error near 'error'",
        ),
        (
            b"1.000",
            b"[string \"1.000\"]:1: unexpected symbol near '1.000'",
        ),
        (
            b"[[a]]",
            b"[string \"[[a]]\"]:1: unexpected symbol near '[[a]]'",
        ),
        (
            b"'aa'",
            b"[string \"'aa'\"]:1: unexpected symbol near ''aa''",
        ),
        (
            b"while << do end",
            b"[string \"while << do end\"]:1: unexpected symbol near '<<'",
        ),
        (
            b"for >> do end",
            b"[string \"for >> do end\"]:1: <name> expected near '>>'",
        ),
        (
            b"a\x01a = 1",
            b"[string \"a\x01a = 1\"]:1: syntax error near '<\\1>'",
        ),
        (
            b"\xffa = 1",
            b"[string \"\xffa = 1\"]:1: unexpected symbol near '<\\255>'",
        ),
    ]);
}

#[test]
fn test_suite_snippets() {
    check(&[
        // constructs.lua:403-404
        (
            b"for x do",
            b"[string \"for x do\"]:1: '=' or 'in' expected near 'do'",
        ),
        (
            b"x:call",
            b"[string \"x:call\"]:1: function arguments expected near <eof>",
        ),
        // calls.lua:410-411
        (
            b"*a = 123",
            b"[string \"*a = 123\"]:1: unexpected symbol near '*'",
        ),
        // literals.lua:341-343
        (
            b"return 0xe-",
            b"[string \"return 0xe-\"]:1: unexpected symbol near <eof>",
        ),
        (
            b"return 0xep-p",
            b"[string \"return 0xep-p\"]:1: malformed number near '0xep-p'",
        ),
        (
            b"return 1print()",
            b"[string \"return 1print()\"]:1: malformed number near '1p'",
        ),
        // errors.lua:47-60
        (
            b"repeat until 1; a",
            b"[string \"repeat until 1; a\"]:1: syntax error near <eof>",
        ),
        (
            b"return;;",
            b"[string \"return;;\"]:1: <eof> expected near ';'",
        ),
        (
            b"function a (... , ...) end",
            b"[string \"function a (... , ...) end\"]:1: ')' expected near ','",
        ),
        (
            b"function a (, ...) end",
            b"[string \"function a (, ...) end\"]:1: <name> or '...' expected near ','",
        ),
        // errors.lua:699-700, 704-705
        (
            b"a=9+",
            b"[string \"a=9+\"]:1: unexpected symbol near <eof>",
        ),
        (
            b"a = ",
            b"[string \"a = \"]:1: unexpected symbol near <eof>",
        ),
    ]);
}

#[test]
fn common_errors() {
    check(&[
        (
            b"local function f()\n  x = 1\n",
            b"[string \"local function f()...\"]:3: 'end' expected (to close 'function' at line 1) near <eof>",
        ),
        (
            b"x = 1 +",
            b"[string \"x = 1 +\"]:1: unexpected symbol near <eof>",
        ),
        (
            b"local x <foo> = 1",
            b"[string \"local x <foo> = 1\"]:1: unknown attribute 'foo'",
        ),
        (
            b"local x <close>, y <close> = 1",
            b"[string \"local x <close>, y <close> = 1\"]:1: multiple to-be-closed variables in local list",
        ),
        (
            b"global x <close>",
            b"[string \"global x <close>\"]:1: global variables cannot be to-be-closed",
        ),
        (
            b"break",
            b"[string \"break\"]:1: break outside loop near 'break'",
        ),
    ]);
}
