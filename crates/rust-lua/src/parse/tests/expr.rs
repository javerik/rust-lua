//! Tests for expressions and function bodies (#27).
//!
//! Most tests parse a single expression with [`Parser::expr`], so they do not
//! depend on statements. The expected error messages are those of `lua5.5`
//! 5.5.1 for `return <expression>`.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use super::*;
use crate::lex::Token;
use crate::parse::ast::{Block, ExpList, Return};

/// Parses `src` as one expression in a vararg function, checks that it is the
/// whole input, and returns the printed expression.
#[track_caller]
fn expr_ok(src: &str) -> String {
    let mut p = parser(src);
    p.func.vararg = true;
    let expr = match p.expr().and_then(|e| p.check(&Token::Eof).map(|()| e)) {
        Ok(expr) => expr,
        Err(err) => panic!("unexpected error for {src:?}: {err}"),
    };
    let block = Block {
        stats: Vec::new(),
        ret: Some(Return {
            values: ExpList::single(expr),
            line: 0,
        }),
        end_line: 0,
    };
    let printed = print(&block);
    let body = printed
        .strip_prefix("return @0\n")
        .and_then(|body| body.strip_suffix("end @0\n"))
        .unwrap();
    let mut out = String::new();
    for line in body.lines() {
        out.push_str(&line[2..]);
        out.push('\n');
    }
    out
}

/// The error for `src` as one expression; `vararg` says whether `...` is
/// allowed.
#[track_caller]
fn expr_err_in(src: &str, vararg: bool) -> String {
    let mut p = Parser::new(Lexer::new(src.as_bytes(), b"=t"));
    p.func.vararg = vararg;
    let result = p
        .next()
        .and_then(|()| p.expr())
        .and_then(|_| p.check(&Token::Eof));
    match result {
        Ok(()) => panic!("no error for {src:?}"),
        Err(err) => message(&err),
    }
}

#[track_caller]
fn expr_err(src: &str) -> String {
    expr_err_in(src, true)
}

// ---------------------------------------------------------------------------
// Simple expressions

#[test]
fn literals() {
    assert_eq!(expr_ok("nil"), "nil @1\n");
    assert_eq!(expr_ok("true"), "true @1\n");
    assert_eq!(expr_ok("false"), "false @1\n");
    assert_eq!(expr_ok("42"), "int 42 @1\n");
    assert_eq!(expr_ok("0x10"), "int 16 @1\n");
    assert_eq!(expr_ok("1.5"), "float 1.5 @1\n");
    assert_eq!(expr_ok("1e2"), "float 100.0 @1\n");
    assert_eq!(expr_ok("'a\\nb'"), "string \"a\\nb\" @1\n");
    assert_eq!(expr_ok("[[long]]"), "string \"long\" @1\n");
    assert_eq!(expr_ok("..."), "... @1 code @1\n");
}

#[test]
fn vararg_outside_vararg_function() {
    assert_eq!(
        expr_err_in("...", false),
        "t:1: cannot use '...' outside a vararg function near '...'"
    );
}

#[test]
fn names_and_parentheses() {
    assert_eq!(expr_ok("x"), "name x @1\n");
    assert_eq!(expr_ok("\n\nx"), "name x @3\n");
    assert_eq!(
        expr_ok("(x)"),
        "\
paren end @1
  name x @1
"
    );
    assert_eq!(
        expr_ok("((x))"),
        "\
paren end @1
  paren end @1
    name x @1
"
    );
    // `(f())` keeps the parentheses: they truncate the call to one value.
    assert_eq!(
        expr_ok("(f())"),
        "\
paren end @1
  suffixed
    name f @1
    call @1 end @1
"
    );
}

// ---------------------------------------------------------------------------
// Suffixes and calls

#[test]
fn suffix_chain() {
    assert_eq!(
        expr_ok("a.b[c]:m(1)('s'){x = 1}"),
        "\
suffixed
  name a @1
  .b
  [] end @1
    name c @1
  :m call @1 end @1
    int 1 @1
  call @1 end @1
    string \"s\" @1
  call @1 end @1
    table @1 code @1 end @1
      field x = @1
        int 1 @1
"
    );
}

#[test]
fn call_argument_forms() {
    assert_eq!(
        expr_ok("f()"),
        "\
suffixed
  name f @1
  call @1 end @1
"
    );
    assert_eq!(
        expr_ok("f(1, x, ...)"),
        "\
suffixed
  name f @1
  call @1 end @1
    int 1 @1
    , @1
    name x @1
    , @1
    ... @1 code @1
"
    );
    assert_eq!(
        expr_ok("f 'x'"),
        "\
suffixed
  name f @1
  call @1 end @1
    string \"x\" @1
"
    );
    assert_eq!(
        expr_ok("f {}"),
        "\
suffixed
  name f @1
  call @1 end @1
    table @1 code @1 end @1
"
    );
    assert_eq!(
        expr_ok("o:m 's'"),
        "\
suffixed
  name o @1
  :m call @1 end @1
    string \"s\" @1
"
    );
}

#[test]
fn parenthesized_primary() {
    assert_eq!(
        expr_ok("(a).b"),
        "\
suffixed
  paren end @1
    name a @1
  .b
"
    );
}

#[test]
fn call_lines() {
    // The call line is the line of the token that starts the arguments.
    assert_eq!(
        expr_ok("f\n(\n1\n)"),
        "\
suffixed
  name f @1
  call @2 end @4
    int 1 @3
"
    );
    assert_eq!(
        expr_ok("o\n:\nm\n's'"),
        "\
suffixed
  name o @1
  :m call @4 end @4
    string \"s\" @4
"
    );
    assert_eq!(
        expr_ok("f\n{\n}"),
        "\
suffixed
  name f @1
  call @2 end @3
    table @2 code @1 end @3
"
    );
}

#[test]
fn suffix_errors() {
    assert_eq!(expr_err(")"), "t:1: unexpected symbol near ')'");
    assert_eq!(
        expr_err("f:m"),
        "t:1: function arguments expected near <eof>"
    );
    assert_eq!(
        expr_err("a.b:c.d"),
        "t:1: function arguments expected near '.'"
    );
    assert_eq!(expr_err("a."), "t:1: <name> expected near <eof>");
    assert_eq!(expr_err("x:1"), "t:1: <name> expected near '1'");
    assert_eq!(expr_err("a[1"), "t:1: ']' expected near <eof>");
    assert_eq!(expr_err("(a"), "t:1: ')' expected near <eof>");
    assert_eq!(expr_err("((a)"), "t:1: ')' expected near <eof>");
    assert_eq!(
        expr_err("(a\n\nb"),
        "t:3: ')' expected (to close '(' at line 1) near 'b'"
    );
    assert_eq!(expr_err("f(a,"), "t:1: unexpected symbol near <eof>");
    assert_eq!(
        expr_err("f(a\n"),
        "t:2: ')' expected (to close '(' at line 1) near <eof>"
    );
    assert_eq!(
        expr_err("a.b.c(\n1,\n2"),
        "t:3: ')' expected (to close '(' at line 1) near <eof>"
    );
}

// ---------------------------------------------------------------------------
// Operators

#[test]
fn every_binary_operator() {
    let ops = [
        "+", "-", "*", "/", "//", "%", "^", "&", "|", "~", "<<", ">>", "..", "==", "~=", "<", "<=",
        ">", ">=", "and", "or",
    ];
    for op in ops {
        assert_eq!(
            expr_ok(&format!("a {op} b")),
            format!("binary\n  name a @1\n  {op} @1\n    name b @1\n"),
            "operator {op}"
        );
    }
}

#[test]
fn every_unary_operator() {
    for op in ["-", "not", "#", "~"] {
        assert_eq!(
            expr_ok(&format!("{op} x")),
            format!("unary {op} @1\n  name x @1\n"),
            "operator {op}"
        );
    }
}

#[test]
fn unary_binds_tighter_than_binary_except_pow() {
    assert_eq!(
        expr_ok("-x^2"),
        "\
unary - @1
  binary
    name x @1
    ^ @1
      int 2 @1
"
    );
    assert_eq!(
        expr_ok("2^-3"),
        "\
binary
  int 2 @1
  ^ @1
    unary - @1
      int 3 @1
"
    );
    assert_eq!(
        expr_ok("not a == b"),
        "\
binary
  unary not @1
    name a @1
  == @1
    name b @1
"
    );
    assert_eq!(
        expr_ok("~x & y"),
        "\
binary
  unary ~ @1
    name x @1
  & @1
    name y @1
"
    );
    assert_eq!(
        expr_ok("- - x"),
        "unary - @1\n  unary - @1\n    name x @1\n"
    );
}

#[test]
fn right_associative_operators() {
    assert_eq!(
        expr_ok("a .. b .. c"),
        "\
binary
  name a @1
  .. @1
    binary
      name b @1
      .. @1
        name c @1
"
    );
    assert_eq!(
        expr_ok("2^3^2"),
        "\
binary
  int 2 @1
  ^ @1
    binary
      int 3 @1
      ^ @1
        int 2 @1
"
    );
}

#[test]
fn left_fold_and_precedence() {
    assert_eq!(
        expr_ok("1 + 2 * 3 - 4"),
        "\
binary
  int 1 @1
  + @1
    binary
      int 2 @1
      * @1
        int 3 @1
  - @1
    int 4 @1
"
    );
    assert_eq!(
        expr_ok("a or b and c"),
        "\
binary
  name a @1
  or @1
    binary
      name b @1
      and @1
        name c @1
"
    );
    assert_eq!(
        expr_ok("a < b == c"),
        "\
binary
  name a @1
  < @1
    name b @1
  == @1
    name c @1
"
    );
    assert_eq!(
        expr_ok("1 << 2 + 1"),
        "\
binary
  int 1 @1
  << @1
    binary
      int 2 @1
      + @1
        int 1 @1
"
    );
    // Operators of the same or a lower priority stay in one flat fold.
    assert_eq!(
        expr_ok("a // b % c ~= d <= e"),
        "\
binary
  name a @1
  // @1
    name b @1
  % @1
    name c @1
  ~= @1
    name d @1
  <= @1
    name e @1
"
    );
    assert_eq!(
        expr_ok("a + b .. c"),
        "\
binary
  name a @1
  + @1
    name b @1
  .. @1
    name c @1
"
    );
    assert_eq!(
        expr_ok("a .. b + c"),
        "\
binary
  name a @1
  .. @1
    binary
      name b @1
      + @1
        name c @1
"
    );
    assert_eq!(
        expr_ok("a | b ~ c & d"),
        "\
binary
  name a @1
  | @1
    binary
      name b @1
      ~ @1
        binary
          name c @1
          & @1
            name d @1
"
    );
}

#[test]
fn operator_lines() {
    assert_eq!(
        expr_ok("a\n+\nb\n*\nf\n(\n1\n)"),
        "\
binary
  name a @1
  + @2
    binary
      name b @3
      * @4
        suffixed
          name f @5
          call @6 end @8
            int 1 @7
"
    );
    assert_eq!(expr_ok("-\nx"), "unary - @1\n  name x @2\n");
}

#[test]
fn operator_errors() {
    assert_eq!(expr_err("1 +"), "t:1: unexpected symbol near <eof>");
    assert_eq!(expr_err("x .. "), "t:1: unexpected symbol near <eof>");
    assert_eq!(expr_err("-"), "t:1: unexpected symbol near <eof>");
}

// ---------------------------------------------------------------------------
// Table constructors

#[test]
fn table_fields() {
    assert_eq!(expr_ok("{}"), "table @1 code @1 end @1\n");
    assert_eq!(
        expr_ok("{1, x = 2, [3] = 4; 5,}"),
        "\
table @1 code @1 end @1
  int 1 @1
  sep @1
  field x = @1
    int 2 @1
  sep @1
  field [] = @1
    int 3 @1
    int 4 @1
  sep @1
  int 5 @1
  sep @1
"
    );
    assert_eq!(
        expr_ok("{1;}"),
        "\
table @1 code @1 end @1
  int 1 @1
  sep @1
"
    );
    // A name is a named field only if `=` follows.
    assert_eq!(
        expr_ok("{x}"),
        "\
table @1 code @1 end @1
  name x @1
"
    );
    assert_eq!(
        expr_ok("{x == 1}"),
        "\
table @1 code @1 end @1
  binary
    name x @1
    == @1
      int 1 @1
"
    );
    assert_eq!(
        expr_ok("{{}}"),
        "\
table @1 code @1 end @1
  table @1 code @1 end @1
"
    );
    assert_eq!(expr_ok("\n{\n}"), "table @2 code @1 end @3\n");
}

#[test]
fn table_errors() {
    assert_eq!(expr_err("{1,2"), "t:1: '}' expected near <eof>");
    assert_eq!(
        expr_err("{\n1"),
        "t:2: '}' expected (to close '{' at line 1) near <eof>"
    );
    assert_eq!(expr_err("{a=}"), "t:1: unexpected symbol near '}'");
    assert_eq!(expr_err("{[1]}"), "t:1: '=' expected near '}'");
    assert_eq!(expr_err("{[1]=2"), "t:1: '}' expected near <eof>");
    assert_eq!(expr_err("{;}"), "t:1: unexpected symbol near ';'");
    assert_eq!(expr_err("f{"), "t:1: unexpected symbol near <eof>");
    // The look-ahead after `x` has already read `y`, so `near` shows it.
    assert_eq!(expr_err("{x y}"), "t:1: '}' expected near 'y'");
    assert_eq!(expr_err("{1 2}"), "t:1: '}' expected near '2'");
}

// ---------------------------------------------------------------------------
// Function bodies

#[test]
fn parameter_lists() {
    assert_eq!(
        expr_ok("function() end"),
        "\
function @1..1 ()
  end @1
"
    );
    assert_eq!(
        expr_ok("function(a, b) end"),
        "\
function @1..1 (a, b)
  end @1
"
    );
    assert_eq!(
        expr_ok("function(...) end"),
        "\
function @1..1 (... @1)
  end @1
"
    );
    assert_eq!(
        expr_ok("function(a, ...) end"),
        "\
function @1..1 (a, ... @1)
  end @1
"
    );
    assert_eq!(
        expr_ok("function(...t) end"),
        "\
function @1..1 (...t @1)
  end @1
"
    );
    assert_eq!(
        expr_ok("function(a, b, ...t) end"),
        "\
function @1..1 (a, b, ...t @1)
  end @1
"
    );
}

#[test]
fn function_lines() {
    // `linedefined` is the line after `function`; `lastlinedefined` is the
    // line of `end`.
    assert_eq!(
        expr_ok("function\n(\n)\nend"),
        "\
function @2..4 ()
  end @3
"
    );
    assert_eq!(
        expr_ok("function()\n\nend"),
        "\
function @1..3 ()
  end @1
"
    );
}

#[test]
fn function_body_state() {
    // `...` is checked against the function being parsed, and the outer
    // state is restored afterwards.
    let mut p = parser("function(a) end");
    p.func.vararg = true;
    p.func.loops = 3;
    p.expr().unwrap();
    assert!(p.func.vararg);
    assert_eq!(p.func.loops, 3);
}

#[test]
fn function_errors() {
    assert_eq!(
        expr_err("function(a,) end"),
        "t:1: <name> or '...' expected near ')'"
    );
    assert_eq!(
        expr_err("function(1) end"),
        "t:1: <name> or '...' expected near '1'"
    );
    assert_eq!(
        expr_err("function(..., a) end"),
        "t:1: ')' expected near ','"
    );
    assert_eq!(
        expr_err("function(...t, a) end"),
        "t:1: ')' expected near ','"
    );
    assert_eq!(
        expr_err("function(...t.x) end"),
        "t:1: ')' expected near '.'"
    );
    assert_eq!(expr_err("function(a b) end"), "t:1: ')' expected near 'b'");
    assert_eq!(expr_err("function x() end"), "t:1: '(' expected near 'x'");
    assert_eq!(expr_err("function() "), "t:1: 'end' expected near <eof>");
    assert_eq!(
        expr_err("function()\n\n"),
        "t:3: 'end' expected (to close 'function' at line 1) near <eof>"
    );
}

#[test]
fn function_bodies_with_statements() {
    assert_eq!(
        expr_ok("function(...) return ... end"),
        "\
function @1..1 (... @1)
  return @1
    ... @1 code @1
  end @1
"
    );
    assert_eq!(
        expr_ok("function(a)\n  return function() return a end\nend"),
        "\
function @1..3 (a)
  return @2
    function @2..2 ()
      return @2
        name a @2
      end @2
  end @2
"
    );
    assert_eq!(
        expr_err("function() return ... end"),
        "t:1: cannot use '...' outside a vararg function near '...'"
    );
    assert_eq!(
        expr_err("function(...) return function() return ... end end"),
        "t:1: cannot use '...' outside a vararg function near '...'"
    );
}

// ---------------------------------------------------------------------------
// Nesting limit

fn nested(open: &str, inner: &str, close: &str, n: usize) -> String {
    let mut s = open.repeat(n);
    s.push_str(inner);
    s.push_str(&close.repeat(n));
    s
}

#[test]
fn deep_nesting_overflows() {
    let cases = [
        nested("(", "x", ")", 500),
        nested("- ", "x", "", 500),
        nested("not ", "x", "", 500),
        nested("a .. ", "a", "", 500),
        nested("2 ^ ", "2", "", 500),
        nested("{", "", "}", 500),
        nested("f(", "", ")", 500),
        nested("a[", "1", "]", 500),
    ];
    for src in &cases {
        assert_eq!(expr_err(src), "C stack overflow", "{}", &src[..10]);
    }
}

#[test]
fn moderate_nesting_parses() {
    for src in [
        nested("(", "x", ")", 100),
        nested("- ", "x", "", 100),
        nested("a .. ", "a", "", 100),
        nested("{", "", "}", 100),
    ] {
        expr_ok(&src);
    }
}

#[test]
fn left_fold_chains_do_not_nest() {
    // Left-associative chains and suffix chains are loops in the reference,
    // so they do not count toward the nesting limit.
    let sum = nested("", "1", " + 1", 1000);
    let printed = expr_ok(&sum);
    assert_eq!(printed.lines().count(), 1 + 1 + 2 * 1000);
    let calls = nested("", "f", "()", 1000);
    assert_eq!(expr_ok(&calls).lines().count(), 2 + 1000);
}
