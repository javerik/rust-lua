//! Tests for the lines the compiler needs (#30): `ls->lastline` after the
//! tokens at which the reference emits code. Each source spreads the tokens
//! over several lines, so a wrong line shows. The expected lines are those
//! at which `luac5.5 -l` (5.5.1) emits the corresponding instructions.

use super::*;

#[test]
fn block_end_lines() {
    // `OP_CLOSE` at line 3 (the block's last token), the final `RETURN` at
    // line 5.
    assert_eq!(
        parse_ok("do\n local x\n f()\n\nend\n"),
        "\
do @1
  local @2 x @2
  call @3
    suffixed
      name f @3
      call @3 end @3
  end @3
end @5
"
    );
    // An empty block ends at the token before it.
    assert_eq!(
        parse_ok("if x then\n\nelse y() end"),
        "\
if @1
  name x @1
  then
    end @1
  else
    call @3
      suffixed
        name y @3
        call @3 end @3
    end @3
end @3
"
    );
    assert_eq!(parse_ok(""), "end @1\n");
    assert_eq!(parse_ok("\n\n;\n\n"), "end @3\n");
}

#[test]
fn literal_lines() {
    assert_eq!(
        parse_ok("return\n1,\n2.5,\n'x',\nnil,\ntrue,\nfalse,\n[[a\nb]]"),
        "\
return @1
  int 1 @2
  , @2
  float 2.5 @3
  , @3
  string \"x\" @4
  , @4
  nil @5
  , @5
  true @6
  , @6
  false @7
  , @7
  string \"a\\nb\" @9
end @9
"
    );
}

#[test]
fn comma_lines() {
    // `GETTABUP x` is emitted at line 3, at the comma.
    assert_eq!(
        parse_ok("local a\n, b = x\n, y\n"),
        "\
local @1 a @1, b @2
  =
    name x @2
    , @3
    name y @3
end @3
"
    );
}

#[test]
fn vararg_lines() {
    // `VARARG` at line 1, the token before `...`.
    assert_eq!(
        parse_ok("return\n...\n"),
        "return @1\n  ... @2 code @1\nend @2\n"
    );
    // `VARARGPREP` at the line of `...` or of the vararg name.
    assert_eq!(
        parse_ok("local function f(a,\n...)\nend\nlocal function g(\n...\nt) end"),
        "\
local function @1 f
  function @1..3 (a, ... @2)
    end @2
local function @4 g
  function @4..6 (...t @6)
    end @6
end @6
"
    );
}

#[test]
fn table_lines() {
    // `NEWTABLE` at line 1 (the `=`), `LOADI 1` at line 4 (the separator),
    // `GETTABUP z` and `SETLIST` at line 7 (the `}`). `field` looks ahead
    // after the name `z`, which moves `ls->lastline` to the `;`.
    assert_eq!(
        parse_ok("local t =\n{\n1\n,\nz\n;\n}\n"),
        "\
local @1 t @1
  =
    table @2 code @1 end @7
      int 1 @3
      sep @4
      name z @6
      sep @6
end @7
"
    );
    // The look-ahead after `x` moves `ls->lastline` to the `=`, so the name
    // and the `=` both have line 2, like in the reference.
    assert_eq!(
        parse_ok("local t = {x\n= 1, [\n2\n]\n=\n3}"),
        "\
local @1 t @1
  =
    table @1 code @1 end @6
      field x = @2
        int 1 @2
      sep @2
      field [] = @5
        int 2 @3
        int 3 @6
end @6
"
    );
}

#[test]
fn closing_bracket_lines() {
    // The last argument is put into its register at the `)`, the parenthesized
    // expression is discharged at its `)`, the index is built at the `]`.
    assert_eq!(
        parse_ok("local a = f(\nx\n)\nlocal b = (\nx.y\n)\nlocal c = t[\n1.5\n]\n"),
        "\
local @1 a @1
  =
    suffixed
      name f @1
      call @1 end @3
        name x @2
local @4 b @4
  =
    paren end @6
      suffixed
        name x @5
        .y
local @7 c @7
  =
    suffixed
      name t @7
      [] end @9
        float 1.5 @8
end @9
"
    );
    assert_eq!(
        parse_ok("o:m\n{\n}\nf\n'x'\n"),
        "\
call @1
  suffixed
    name o @1
    :m call @2 end @3
      table @2 code @1 end @3
call @4
  suffixed
    name f @4
    call @5 end @5
      string \"x\" @5
end @5
"
    );
}

#[test]
fn local_name_end_lines() {
    // `LOADNIL` and `TBC` at line 2, the `>`.
    assert_eq!(
        parse_ok("local a, x <\nclose>\n\n"),
        "local @1 a @1, x <close> @2\nend @2\n"
    );
}

#[test]
fn for_lines() {
    // `FORPREP`/`TFORPREP` at the `do`; the generic loop's `CLOSE` at the
    // `end`.
    assert_eq!(
        parse_ok("for i = 1, 2\ndo\nend\nfor k in a\ndo\n\nend\n"),
        "\
for @1 i =
  int 1 @1
  int 2 @1
  do @2
    end @2
for @4 k in @4 end @7
  name a @4
  do @5
    end @5
end @7
"
    );
}

#[test]
fn global_assign_line() {
    assert_eq!(
        parse_ok("global x\n=\n1\n"),
        "\
global @1 x @1
  = @2 values @3
    int 1 @3
end @3
"
    );
}

#[test]
fn label_end_lines() {
    // Every label of a run ends after the last empty statement or label of
    // the run, where the reference checks for repeated labels.
    assert_eq!(
        parse_ok("::a:: ;\n;\n::b::\nx()"),
        "\
label @1 a end @3
label @3 b end @3
call @4
  suffixed
    name x @4
    call @4 end @4
end @4
"
    );
}
