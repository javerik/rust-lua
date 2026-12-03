//! Tests for statements and blocks (#28).
//!
//! The expected error messages are those of `lua5.5` 5.5.1.

use alloc::string::String;

use super::*;

/// Like [`parse_ok`], with `global` as a reserved word.
#[track_caller]
fn reserved_ok(src: &str) -> String {
    match parse(Lexer::new(src.as_bytes(), b"=t").global_reserved(true)) {
        Ok(block) => print(&block),
        Err(err) => panic!("unexpected error for {src:?}: {err}"),
    }
}

/// Like [`parse_err`], with `global` as a reserved word.
#[track_caller]
fn reserved_err(src: &str) -> String {
    match parse(Lexer::new(src.as_bytes(), b"=t").global_reserved(true)) {
        Ok(block) => panic!("no error for {src:?}, got:\n{}", print(&block)),
        Err(err) => message(&err),
    }
}

fn repeat(s: &str, n: usize) -> String {
    s.repeat(n)
}

// ---------------------------------------------------------------------------
// Blocks and return

#[test]
fn return_statements() {
    assert_eq!(
        parse_ok("return"),
        "\
return @1
end @1
"
    );
    assert_eq!(
        parse_ok("return;"),
        "\
return @1
end @1
"
    );
    assert_eq!(
        parse_ok("return 1, 2;"),
        "\
return @1
  int 1 @1
  , @1
  int 2 @1
end @1
"
    );
    assert_eq!(
        parse_ok("\nreturn x"),
        "\
return @2
  name x @2
end @2
"
    );
    assert_eq!(
        parse_ok("do return end"),
        "\
do @1
  return @1
  end @1
end @1
"
    );
}

#[test]
fn return_must_be_last() {
    assert_eq!(parse_err("return 1 2"), "t:1: <eof> expected near '2'");
    assert_eq!(
        parse_err("return return"),
        "t:1: unexpected symbol near 'return'"
    );
    assert_eq!(parse_err("return 1;;"), "t:1: <eof> expected near ';'");
}

#[test]
fn empty_statements() {
    assert_eq!(parse_ok(";;;"), "end @1\n");
    assert_eq!(
        parse_ok("; x = 1 ;"),
        "\
assign @1
  name x @1
  =
    int 1 @1
end @1
"
    );
}

#[test]
fn statement_lines() {
    assert_eq!(
        parse_ok("x = 1\n\nif y then\n  f()\nend"),
        "\
assign @1
  name x @1
  =
    int 1 @1
if @3
  name y @3
  then
    call @4
      suffixed
        name f @4
        call @4 end @4
    end @4
end @5
"
    );
}

#[test]
fn block_ends() {
    assert_eq!(parse_err("elseif"), "t:1: <eof> expected near 'elseif'");
    assert_eq!(
        parse_err("if a then elseif b then else elseif c then end"),
        "t:1: 'end' expected near 'elseif'"
    );
}

// ---------------------------------------------------------------------------
// Control structures

#[test]
fn if_statements() {
    assert_eq!(
        parse_ok("if a then x = 1 elseif b then elseif c then y() else end"),
        "\
if @1
  name a @1
  then
    assign @1
      name x @1
      =
        int 1 @1
    end @1
  elseif
  name b @1
  then
    end @1
  elseif
  name c @1
  then
    call @1
      suffixed
        name y @1
        call @1 end @1
    end @1
  else
    end @1
end @1
"
    );
    assert_eq!(
        parse_ok("if x then end"),
        "\
if @1
  name x @1
  then
    end @1
end @1
"
    );
}

#[test]
fn while_do_repeat() {
    assert_eq!(
        parse_ok("while x do break end"),
        "\
while @1
  name x @1
  do
    break @1
    end @1
end @1
"
    );
    assert_eq!(
        parse_ok("do local a end"),
        "\
do @1
  local @1 a @1
  end @1
end @1
"
    );
    // The `until` condition is part of the repeat statement, in the scope of
    // its block.
    assert_eq!(
        parse_ok("repeat local y = 1 until y"),
        "\
repeat @1
  local @1 y @1
    =
      int 1 @1
  end @1
  until
    name y @1
end @1
"
    );
}

#[test]
fn for_statements() {
    assert_eq!(
        parse_ok("for i = 1, 10 do end"),
        "\
for @1 i =
  int 1 @1
  int 10 @1
  do @1
    end @1
end @1
"
    );
    assert_eq!(
        parse_ok("for i = 10, 1, -1 do break end"),
        "\
for @1 i =
  int 10 @1
  int 1 @1
  unary - @1
    int 1 @1
  do @1
    break @1
    end @1
end @1
"
    );
    assert_eq!(
        parse_ok("for k, v in\npairs(t) do end"),
        "\
for @1 k, v in @2 end @2
  suffixed
    name pairs @2
    call @2 end @2
      name t @2
  do @2
    end @2
end @2
"
    );
    assert_eq!(
        parse_ok("for a in b, c, d do end"),
        "\
for @1 a in @1 end @1
  name b @1
  , @1
  name c @1
  , @1
  name d @1
  do @1
    end @1
end @1
"
    );
}

#[test]
fn control_structure_errors() {
    let cases = [
        ("for i do end", "t:1: '=' or 'in' expected near 'do'"),
        ("for i, j = 1 do end", "t:1: 'in' expected near '='"),
        ("for i = 1 do end", "t:1: ',' expected near 'do'"),
        ("for i = 1, 2 end", "t:1: 'do' expected near 'end'"),
        ("for a in b end", "t:1: 'do' expected near 'end'"),
        ("if x end", "t:1: 'then' expected near 'end'"),
        (
            "if x then\n\nelse",
            "t:3: 'end' expected (to close 'if' at line 1) near <eof>",
        ),
        ("while x end", "t:1: 'do' expected near 'end'"),
        (
            "while x do\n",
            "t:2: 'end' expected (to close 'while' at line 1) near <eof>",
        ),
        (
            "do\n\n",
            "t:3: 'end' expected (to close 'do' at line 1) near <eof>",
        ),
        (
            "repeat\n x = 1",
            "t:2: 'until' expected (to close 'repeat' at line 1) near <eof>",
        ),
        ("repeat until", "t:1: unexpected symbol near <eof>"),
    ];
    for (src, expected) in cases {
        assert_eq!(parse_err(src), expected, "{src:?}");
    }
}

// ---------------------------------------------------------------------------
// Functions

#[test]
fn function_statements() {
    assert_eq!(
        parse_ok("function f() end"),
        "\
function @1 f
  function @1..1 ()
    end @1
end @1
"
    );
    assert_eq!(
        parse_ok("function a.b.c:m(x)\nend"),
        "\
function @1 a.b.c:m
  function @1..2 (self, x)
    end @1
end @2
"
    );
    assert_eq!(
        parse_ok("local function f(...) return ... end"),
        "\
local function @1 f
  function @1..1 (... @1)
    return @1
      ... @1 code @1
    end @1
end @1
"
    );
    // The body of a local function starts at the line after its name.
    assert_eq!(
        parse_ok("local function f\n(\n)\nend"),
        "\
local function @1 f
  function @2..4 ()
    end @3
end @4
"
    );
}

#[test]
fn function_statement_errors() {
    let cases = [
        ("function a.b:c.d() end", "t:1: '(' expected near '.'"),
        ("function a:b:c() end", "t:1: '(' expected near ':'"),
        ("function 1() end", "t:1: <name> expected near '1'"),
        ("local function () end", "t:1: <name> expected near '('"),
        ("local function f\n() x", "t:2: syntax error near <eof>"),
    ];
    for (src, expected) in cases {
        assert_eq!(parse_err(src), expected, "{src:?}");
    }
}

// ---------------------------------------------------------------------------
// Local declarations

#[test]
fn local_statements() {
    assert_eq!(
        parse_ok("local a"),
        "\
local @1 a @1
end @1
"
    );
    assert_eq!(
        parse_ok("local a, b = 1"),
        "\
local @1 a @1, b @1
  =
    int 1 @1
end @1
"
    );
    assert_eq!(
        parse_ok("local <const> a, b <close> = 1, 2"),
        "\
local @1 <const> a @1, b <close> @1
  =
    int 1 @1
    , @1
    int 2 @1
end @1
"
    );
    assert_eq!(
        parse_ok("local x <const> = 1"),
        "\
local @1 x <const> @1
  =
    int 1 @1
end @1
"
    );
    assert_eq!(
        parse_ok("local <close> x"),
        "\
local @1 <close> x @1
end @1
"
    );
    assert_eq!(
        parse_ok("local x <\nconst\n>"),
        "\
local @1 x <const> @3
end @3
"
    );
    // `global` is an ordinary name unless it is reserved.
    assert_eq!(
        parse_ok("local global"),
        "\
local @1 global @1
end @1
"
    );
}

#[test]
fn local_errors() {
    let cases = [
        ("local <foo> x", "t:1: unknown attribute 'foo'"),
        ("local x <foo>", "t:1: unknown attribute 'foo'"),
        ("local x <\nfoo\n>\n\ny = 1", "t:3: unknown attribute 'foo'"),
        (
            "local a <close>, b <close>",
            "t:1: multiple to-be-closed variables in local list",
        ),
        (
            "local <close> a, b",
            "t:1: multiple to-be-closed variables in local list",
        ),
        (
            "local a <close>,\n b\n<close>",
            "t:3: multiple to-be-closed variables in local list",
        ),
        (
            "local\n<\nclose\n>\na,\nb",
            "t:6: multiple to-be-closed variables in local list",
        ),
        ("local x <const", "t:1: '>' expected near <eof>"),
        ("local 1", "t:1: <name> expected near '1'"),
        ("local x = 1 y", "t:1: syntax error near <eof>"),
    ];
    for (src, expected) in cases {
        assert_eq!(parse_err(src), expected, "{src:?}");
    }
}

// ---------------------------------------------------------------------------
// Global declarations

#[test]
fn global_declarations() {
    assert_eq!(
        parse_ok("global a, b"),
        "\
global @1 a @1, b @1
end @1
"
    );
    assert_eq!(
        parse_ok("global a <const>, b = 1, 2"),
        "\
global @1 a <const> @1, b @1
  = @1 values @1
    int 1 @1
    , @1
    int 2 @1
end @1
"
    );
    assert_eq!(
        parse_ok("global <const> *"),
        "\
global @1 <const> *
end @1
"
    );
    assert_eq!(
        parse_ok("global *"),
        "\
global @1 *
end @1
"
    );
    assert_eq!(
        parse_ok("global <const> x"),
        "\
global @1 <const> x @1
end @1
"
    );
    assert_eq!(
        parse_ok("global x =\n1"),
        "\
global @1 x @1
  = @1 values @2
    int 1 @2
end @2
"
    );
    assert_eq!(
        parse_ok("global function f() end"),
        "\
global function @1 f
  function @1..1 ()
    end @1
end @1
"
    );
}

#[test]
fn global_is_contextual_by_default() {
    assert_eq!(
        parse_ok("global = 1; return global"),
        "\
assign @1
  name global @1
  =
    int 1 @1
return @1
  name global @1
end @1
"
    );
    assert_eq!(
        parse_ok("global.x = 1"),
        "\
assign @1
  suffixed
    name global @1
    .x
  =
    int 1 @1
end @1
"
    );
    assert_eq!(
        parse_ok("global(1)"),
        "\
call @1
  suffixed
    name global @1
    call @1 end @1
      int 1 @1
end @1
"
    );
    for src in ["global 's'", "global{}", "global:m()"] {
        assert!(parse_ok(src).starts_with("call @1\n"), "{src}");
    }
    for src in ["global[1] = 2", "global, x = 1, 2"] {
        assert!(parse_ok(src).starts_with("assign @1\n"), "{src}");
    }
    // The look-ahead token was already read when the name is consumed, so
    // the name's line is the line of `=` (as `ls->lastline` in the
    // reference).
    assert_eq!(
        parse_ok("global\n=\n1"),
        "\
assign @1
  name global @2
  =
    int 1 @3
end @3
"
    );
}

#[test]
fn global_when_reserved() {
    assert_eq!(
        reserved_ok("global a"),
        "\
global @1 a @1
end @1
"
    );
    assert_eq!(
        reserved_ok("global *"),
        "\
global @1 *
end @1
"
    );
    assert_eq!(
        reserved_ok("global function f() end"),
        "\
global function @1 f
  function @1..1 ()
    end @1
end @1
"
    );
    assert_eq!(reserved_err("global = 1"), "t:1: <name> expected near '='");
    assert_eq!(
        reserved_err("global.x = 1"),
        "t:1: <name> expected near '.'"
    );
    assert_eq!(
        reserved_err("local global"),
        "t:1: <name> expected near 'global'"
    );
}

#[test]
fn global_errors() {
    let cases = [
        (
            "global <close> x",
            "t:1: global variables cannot be to-be-closed",
        ),
        (
            "global x <close>",
            "t:1: global variables cannot be to-be-closed",
        ),
        (
            "global <close> *",
            "t:1: global variables cannot be to-be-closed",
        ),
        (
            "global x\n<close>",
            "t:2: global variables cannot be to-be-closed",
        ),
        ("global <foo> x", "t:1: unknown attribute 'foo'"),
        ("global", "t:1: syntax error near <eof>"),
        ("global x =", "t:1: unexpected symbol near <eof>"),
        ("global function () end", "t:1: <name> expected near '('"),
    ];
    for (src, expected) in cases {
        assert_eq!(parse_err(src), expected, "{src:?}");
    }
}

// ---------------------------------------------------------------------------
// Labels, goto and break

#[test]
fn labels_and_goto() {
    assert_eq!(
        parse_ok("::a:: goto a"),
        "\
label @1 a end @1
goto @1 a
end @1
"
    );
    assert_eq!(
        parse_ok("::a:: ::b:: ; ::c:: x = 1"),
        "\
label @1 a end @1
label @1 b end @1
label @1 c end @1
assign @1
  name x @1
  =
    int 1 @1
end @1
"
    );
    assert_eq!(
        parse_ok("\n:: a ::"),
        "\
label @2 a end @2
end @2
"
    );
    let cases = [
        ("goto", "t:1: <name> expected near <eof>"),
        ("goto 1", "t:1: <name> expected near '1'"),
        ("::a", "t:1: '::' expected near <eof>"),
        ("::1::", "t:1: <name> expected near '1'"),
    ];
    for (src, expected) in cases {
        assert_eq!(parse_err(src), expected, "{src:?}");
    }
}

#[test]
fn break_inside_loops() {
    for src in [
        "while x do break end",
        "repeat break until x",
        "for i = 1, 2 do if x then break end end",
        "for k in x do do break end end",
        // The loop state is restored after a nested function.
        "while x do f(function() end) break end",
        "while x do local function f() while y do break end end break end",
    ] {
        parse_ok(src);
    }
}

#[test]
fn break_outside_loops() {
    let cases = [
        ("break", "t:1: break outside loop near 'break'"),
        ("\n\nbreak", "t:3: break outside loop near 'break'"),
        ("do break end", "t:1: break outside loop near 'break'"),
        (
            "while x do end break",
            "t:1: break outside loop near 'break'",
        ),
        (
            "while 1 do local function f() break end end",
            "t:1: break outside loop near 'break'",
        ),
        (
            "function f() break end",
            "t:1: break outside loop near 'break'",
        ),
    ];
    for (src, expected) in cases {
        assert_eq!(parse_err(src), expected, "{src:?}");
    }
}

// ---------------------------------------------------------------------------
// Calls and assignments

#[test]
fn call_statements() {
    assert_eq!(
        parse_ok("a.b:c(1)"),
        "\
call @1
  suffixed
    name a @1
    .b
    :c call @1 end @1
      int 1 @1
end @1
"
    );
    assert_eq!(
        parse_ok("f 's'"),
        "\
call @1
  suffixed
    name f @1
    call @1 end @1
      string \"s\" @1
end @1
"
    );
}

#[test]
fn assignments() {
    assert_eq!(
        parse_ok("a, b.c, d[e] = 1, 2, 3"),
        "\
assign @1
  name a @1
  suffixed
    name b @1
    .c
  suffixed
    name d @1
    [] end @1
      name e @1
  =
    int 1 @1
    , @1
    int 2 @1
    , @1
    int 3 @1
end @1
"
    );
    assert_eq!(
        parse_ok("(a).b = 1"),
        "\
assign @1
  suffixed
    paren end @1
      name a @1
    .b
  =
    int 1 @1
end @1
"
    );
}

#[test]
fn expression_statement_errors() {
    let cases = [
        ("x", "t:1: syntax error near <eof>"),
        ("f() = 1", "t:1: syntax error near '='"),
        ("(a) = 1", "t:1: syntax error near '='"),
        ("a, f() = 1", "t:1: syntax error near '='"),
        ("a, (b) = 1", "t:1: syntax error near '='"),
        ("a.b:c() = 1", "t:1: syntax error near '='"),
        ("x, y", "t:1: '=' expected near <eof>"),
        ("1 = 2", "t:1: unexpected symbol near '1'"),
        ("a =", "t:1: unexpected symbol near <eof>"),
        ("x = 1 ++", "t:1: unexpected symbol near '+'"),
    ];
    for (src, expected) in cases {
        assert_eq!(parse_err(src), expected, "{src:?}");
    }
}

// ---------------------------------------------------------------------------
// Nesting limit

#[test]
fn deep_statement_nesting_overflows() {
    let labels: String = (1..=500).map(|i| alloc::format!("::l{i}:: ")).collect();
    let cases = [
        repeat("do ", 500) + &repeat("end ", 500),
        repeat("if x then ", 500) + &repeat("end ", 500),
        repeat("while x do ", 500) + &repeat("end ", 500),
        String::from("a") + &repeat(", a", 499) + " = 1",
        String::from("global a") + &repeat(", a", 499) + " = 1",
        labels,
    ];
    for src in &cases {
        assert_eq!(parse_err(src), "C stack overflow", "{}", &src[..20]);
    }
}

#[test]
fn flat_lists_do_not_nest() {
    parse_ok(&(repeat("do ", 100) + &repeat("end ", 100)));
    parse_ok(&(String::from("a") + &repeat(", a", 99) + " = 1"));
    // `local` and `global` name lists without values are loops.
    parse_ok(&(String::from("local a") + &repeat(", a", 499)));
    parse_ok(&(String::from("global a") + &repeat(", a", 499)));
    parse_ok(&repeat(";", 1000));
    parse_ok(&repeat("x = 1 ", 1000));
}
