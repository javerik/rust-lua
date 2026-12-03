//! Declarations and resolution (#33), checked against Lua 5.5.1.
//! Golden listings include instruction lines; see `mod.rs` to regenerate.
//! Read-only and declaration errors also cover constructs.lua:240–262,
//! locals.lua:185–225, goto.lua:300–480 and vararg.lua:199–226.

use super::{assert_listing, compile_err, pipeline_err};

#[test]
fn const_literals() {
    assert_listing(
        "local <const> a = nil; local b<const> = true; local c<const> = false; local d<const> = 7; local e<const> = 1.5; local f<const> = \"hello\"; return a,b,c,d,e,f",
        "
main <stdin:0,0> (9 instructions)
0+ params, 6 slots, 1 upvalue, 0 locals, 2 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tLOADNIL  \t0 0\t; 1 out
\t3\t[1]\tLOADTRUE \t1
\t4\t[1]\tLOADFALSE\t2
\t5\t[1]\tLOADI    \t3 7
\t6\t[1]\tLOADK    \t4 0\t; 1.5
\t7\t[1]\tLOADK    \t5 1\t; \"hello\"
\t8\t[1]\tRETURN   \t0 7 1\t; 6 out
\t9\t[1]\tRETURN   \t0 1 1\t; 0 out
constants (2):
\t0\tF\t1.5
\t1\tS\t\"hello\"
locals (0):
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

#[test]
fn const_folding() {
    assert_listing(
        "local a<const> = 1 + 2 * 3; local b<const> = a << 2; local c<const> = ~b; local d<const> = not false; local e<const> = 1.5 + 2.5; return a,b,c,d,e",
        "
main <stdin:0,0> (8 instructions)
0+ params, 5 slots, 1 upvalue, 0 locals, 0 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tLOADI    \t0 7
\t3\t[1]\tLOADI    \t1 28
\t4\t[1]\tLOADI    \t2 -29
\t5\t[1]\tLOADTRUE \t3
\t6\t[1]\tLOADF    \t4 4
\t7\t[1]\tRETURN   \t0 6 1\t; 5 out
\t8\t[1]\tRETURN   \t0 1 1\t; 0 out
constants (0):
locals (0):
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

#[test]
fn const_alias_capture() {
    assert_listing(
        "local a<const> = \"hello\"; local b<const> = a; return function() return function() return a,b end end",
        "
main <stdin:0,0> (4 instructions)
0+ params, 2 slots, 1 upvalue, 0 locals, 0 constants, 1 function
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tCLOSURE  \t0 0
\t3\t[1]\tRETURN   \t0 2 1\t; 1 out
\t4\t[1]\tRETURN   \t0 1 1\t; 0 out
constants (0):
locals (0):
upvalues (1):
\t0\t_ENV\t1\t0

function <stdin:1,1> (3 instructions)
0 params, 2 slots, 0 upvalues, 0 locals, 0 constants, 1 function
\t1\t[1]\tCLOSURE  \t0 0
\t2\t[1]\tRETURN1  \t0
\t3\t[1]\tRETURN0  \t
constants (0):
locals (0):
upvalues (0):

function <stdin:1,1> (4 instructions)
0 params, 2 slots, 0 upvalues, 0 locals, 1 constant, 0 functions
\t1\t[1]\tLOADK    \t0 0\t; \"hello\"
\t2\t[1]\tLOADK    \t1 0\t; \"hello\"
\t3\t[1]\tRETURN   \t0 3 0\t; 2 out
\t4\t[1]\tRETURN0  \t
constants (1):
\t0\tS\t\"hello\"
locals (0):
upvalues (0):
",
    );
}

#[test]
fn const_multiname() {
    assert_listing(
        "local <const> a, b, c = 10,20,30; return function() return a,b,c end",
        "
main <stdin:0,0> (6 instructions)
0+ params, 3 slots, 1 upvalue, 2 locals, 0 constants, 1 function
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tLOADI    \t0 10
\t3\t[1]\tLOADI    \t1 20
\t4\t[1]\tCLOSURE  \t2 0
\t5\t[1]\tRETURN   \t2 2 1k\t; 1 out
\t6\t[1]\tRETURN   \t2 1 1k\t; 0 out
constants (0):
locals (2):
\t0\ta\t4\t7
\t1\tb\t4\t7
upvalues (1):
\t0\t_ENV\t1\t0

function <stdin:1,1> (5 instructions)
0 params, 3 slots, 2 upvalues, 0 locals, 0 constants, 0 functions
\t1\t[1]\tGETUPVAL \t0 0\t; a
\t2\t[1]\tGETUPVAL \t1 1\t; b
\t3\t[1]\tLOADI    \t2 30
\t4\t[1]\tRETURN   \t0 4 0\t; 3 out
\t5\t[1]\tRETURN0  \t
constants (0):
locals (0):
upvalues (2):
\t0\ta\t1\t0
\t1\tb\t1\t1
",
    );
}

#[test]
fn const_mixed_attributes() {
    assert_listing(
        "local <const> a, b <close> = 1, resource; return a,b",
        "
main <stdin:0,0> (8 instructions)
0+ params, 4 slots, 1 upvalue, 2 locals, 1 constant, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tLOADI    \t0 1
\t3\t[1]\tGETTABUP \t1 0 0\t; _ENV \"resource\"
\t4\t[1]\tTBC      \t1
\t5\t[1]\tMOVE     \t2 0
\t6\t[1]\tMOVE     \t3 1
\t7\t[1]\tRETURN   \t2 3 1k\t; 2 out
\t8\t[1]\tRETURN   \t2 1 1k\t; 0 out
constants (1):
\t0\tS\t\"resource\"
locals (2):
\t0\ta\t4\t9
\t1\tb\t4\t9
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

#[test]
fn const_adjust_missing() {
    assert_listing(
        "local <const> a, b = 10; return a,b",
        "
main <stdin:0,0> (7 instructions)
0+ params, 4 slots, 1 upvalue, 2 locals, 0 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tLOADI    \t0 10
\t3\t[1]\tLOADNIL  \t1 0\t; 1 out
\t4\t[1]\tMOVE     \t2 0
\t5\t[1]\tMOVE     \t3 1
\t6\t[1]\tRETURN   \t2 3 1\t; 2 out
\t7\t[1]\tRETURN   \t2 1 1\t; 0 out
constants (0):
locals (2):
\t0\ta\t4\t8
\t1\tb\t4\t8
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

#[test]
fn const_adjust_extra() {
    assert_listing(
        "local a<const> = 10,20; return a",
        "
main <stdin:0,0> (5 instructions)
0+ params, 2 slots, 1 upvalue, 1 local, 0 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tLOADI    \t0 10
\t3\t[1]\tLOADI    \t1 20
\t4\t[1]\tRETURN   \t0 2 1\t; 1 out
\t5\t[1]\tRETURN   \t1 1 1\t; 0 out
constants (0):
locals (1):
\t0\ta\t4\t6
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

#[test]
fn const_calls() {
    assert_listing(
        "local <const> a,b = f(); return function() return a,b end",
        "
main <stdin:0,0> (6 instructions)
0+ params, 3 slots, 1 upvalue, 2 locals, 1 constant, 1 function
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tGETTABUP \t0 0 0\t; _ENV \"f\"
\t3\t[1]\tCALL     \t0 1 3\t; 0 in 2 out
\t4\t[1]\tCLOSURE  \t2 0
\t5\t[1]\tRETURN   \t2 2 1k\t; 1 out
\t6\t[1]\tRETURN   \t2 1 1k\t; 0 out
constants (1):
\t0\tS\t\"f\"
locals (2):
\t0\ta\t4\t7
\t1\tb\t4\t7
upvalues (1):
\t0\t_ENV\t1\t0

function <stdin:1,1> (4 instructions)
0 params, 2 slots, 2 upvalues, 0 locals, 0 constants, 0 functions
\t1\t[1]\tGETUPVAL \t0 0\t; a
\t2\t[1]\tGETUPVAL \t1 1\t; b
\t3\t[1]\tRETURN   \t0 3 0\t; 2 out
\t4\t[1]\tRETURN0  \t
constants (0):
locals (0):
upvalues (2):
\t0\ta\t1\t0
\t1\tb\t1\t1
",
    );
}

#[test]
fn const_nonconstant() {
    assert_listing(
        "local a<const> = {}; local b<const> = a.x; return function() return a,b end",
        "
main <stdin:0,0> (7 instructions)
0+ params, 3 slots, 1 upvalue, 2 locals, 1 constant, 1 function
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tNEWTABLE \t0 0 0\t; 0
\t3\t[1]\tEXTRAARG \t0
\t4\t[1]\tGETFIELD \t1 0 0\t; \"x\"
\t5\t[1]\tCLOSURE  \t2 0
\t6\t[1]\tRETURN   \t2 2 1k\t; 1 out
\t7\t[1]\tRETURN   \t2 1 1k\t; 0 out
constants (1):
\t0\tS\t\"x\"
locals (2):
\t0\ta\t4\t8
\t1\tb\t5\t8
upvalues (1):
\t0\t_ENV\t1\t0

function <stdin:1,1> (4 instructions)
0 params, 2 slots, 2 upvalues, 0 locals, 0 constants, 0 functions
\t1\t[1]\tGETUPVAL \t0 0\t; a
\t2\t[1]\tGETUPVAL \t1 1\t; b
\t3\t[1]\tRETURN   \t0 3 0\t; 2 out
\t4\t[1]\tRETURN0  \t
constants (0):
locals (0):
upvalues (2):
\t0\ta\t1\t0
\t1\tb\t1\t1
",
    );
}

#[test]
fn const_nonfoldable() {
    assert_listing(
        "local a<const> = -0.0; local b<const> = 0/0; local c<const> = 1//0; return a,b,c",
        "
main <stdin:0,0> (14 instructions)
0+ params, 6 slots, 1 upvalue, 3 locals, 1 constant, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tLOADF    \t0 0
\t3\t[1]\tUNM      \t0 0
\t4\t[1]\tLOADI    \t1 0
\t5\t[1]\tDIVK     \t1 1 0\t; 0
\t6\t[1]\tMMBINK   \t1 0 11 0\t; __div 0
\t7\t[1]\tLOADI    \t2 1
\t8\t[1]\tIDIVK    \t2 2 0\t; 0
\t9\t[1]\tMMBINK   \t2 0 12 0\t; __idiv 0
\t10\t[1]\tMOVE     \t3 0
\t11\t[1]\tMOVE     \t4 1
\t12\t[1]\tMOVE     \t5 2
\t13\t[1]\tRETURN   \t3 4 1\t; 3 out
\t14\t[1]\tRETURN   \t3 1 1\t; 0 out
constants (1):
\t0\tI\t0
locals (3):
\t0\ta\t4\t15
\t1\tb\t7\t15
\t2\tc\t10\t15
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

#[test]
fn const_shortcircuit() {
    assert_listing(
        "local a<const> = x and 1; local b<const> = x or false; return a,b",
        "
main <stdin:0,0> (13 instructions)
0+ params, 4 slots, 1 upvalue, 2 locals, 1 constant, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tGETTABUP \t0 0 0\t; _ENV \"x\"
\t3\t[1]\tTEST     \t0 0
\t4\t[1]\tJMP      \t1\t; to 6
\t5\t[1]\tLOADI    \t0 1
\t6\t[1]\tGETTABUP \t1 0 0\t; _ENV \"x\"
\t7\t[1]\tTEST     \t1 1
\t8\t[1]\tJMP      \t1\t; to 10
\t9\t[1]\tLOADFALSE\t1
\t10\t[1]\tMOVE     \t2 0
\t11\t[1]\tMOVE     \t3 1
\t12\t[1]\tRETURN   \t2 3 1\t; 2 out
\t13\t[1]\tRETURN   \t2 1 1\t; 0 out
constants (1):
\t0\tS\t\"x\"
locals (2):
\t0\ta\t6\t14
\t1\tb\t10\t14
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

#[test]
fn const_source_order() {
    assert_listing(
        "local a<const> = 10; do local a<const> = a + 1; x = a end; return a",
        "
main <stdin:0,0> (6 instructions)
0+ params, 2 slots, 1 upvalue, 0 locals, 1 constant, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tLOADI    \t0 11
\t3\t[1]\tSETTABUP \t0 0 0\t; _ENV \"x\"
\t4\t[1]\tLOADI    \t0 10
\t5\t[1]\tRETURN   \t0 2 1\t; 1 out
\t6\t[1]\tRETURN   \t0 1 1\t; 0 out
constants (1):
\t0\tS\t\"x\"
locals (0):
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

#[test]
fn const_multiline() {
    assert_listing(
        "local
<const>
x
=
1 +
2
return
x",
        "
main <stdin:0,0> (4 instructions)
0+ params, 2 slots, 1 upvalue, 0 locals, 0 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[8]\tLOADI    \t0 3
\t3\t[8]\tRETURN   \t0 2 1\t; 1 out
\t4\t[8]\tRETURN   \t0 1 1\t; 0 out
constants (0):
locals (0):
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

#[test]
fn close_without_initializer() {
    assert_listing(
        "local <close> x; return x",
        "
main <stdin:0,0> (5 instructions)
0+ params, 2 slots, 1 upvalue, 1 local, 0 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tLOADNIL  \t0 0\t; 1 out
\t3\t[1]\tTBC      \t0
\t4\t[1]\tRETURN   \t0 2 1k\t; 1 out
\t5\t[1]\tRETURN   \t1 1 1k\t; 0 out
constants (0):
locals (1):
\t0\tx\t3\t6
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

#[test]
fn close_prefix_override() {
    assert_listing(
        "local <close> a <const>, b = 1, resource; return a,b",
        "
main <stdin:0,0> (8 instructions)
0+ params, 4 slots, 1 upvalue, 2 locals, 1 constant, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tLOADI    \t0 1
\t3\t[1]\tGETTABUP \t1 0 0\t; _ENV \"resource\"
\t4\t[1]\tTBC      \t1
\t5\t[1]\tMOVE     \t2 0
\t6\t[1]\tMOVE     \t3 1
\t7\t[1]\tRETURN   \t2 3 1k\t; 2 out
\t8\t[1]\tRETURN   \t2 1 1k\t; 0 out
constants (1):
\t0\tS\t\"resource\"
locals (2):
\t0\ta\t4\t9
\t1\tb\t4\t9
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

#[test]
fn close_then_constant() {
    assert_listing(
        "local a<close>, b<const> = resource, 7; return a,b",
        "
main <stdin:0,0> (7 instructions)
0+ params, 3 slots, 1 upvalue, 1 local, 1 constant, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tGETTABUP \t0 0 0\t; _ENV \"resource\"
\t3\t[1]\tTBC      \t0
\t4\t[1]\tMOVE     \t1 0
\t5\t[1]\tLOADI    \t2 7
\t6\t[1]\tRETURN   \t1 3 1k\t; 2 out
\t7\t[1]\tRETURN   \t1 1 1k\t; 0 out
constants (1):
\t0\tS\t\"resource\"
locals (1):
\t0\ta\t3\t8
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

#[test]
fn close_scopes() {
    assert_listing(
        "local n<const> = 1; do local x<close> = resource; do local y<close> = resource end end; return n",
        "
main <stdin:0,0> (10 instructions)
0+ params, 2 slots, 1 upvalue, 2 locals, 1 constant, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tGETTABUP \t0 0 0\t; _ENV \"resource\"
\t3\t[1]\tTBC      \t0
\t4\t[1]\tGETTABUP \t1 0 0\t; _ENV \"resource\"
\t5\t[1]\tTBC      \t1
\t6\t[1]\tCLOSE    \t1
\t7\t[1]\tCLOSE    \t0
\t8\t[1]\tLOADI    \t0 1
\t9\t[1]\tRETURN   \t0 2 1k\t; 1 out
\t10\t[1]\tRETURN   \t0 1 1k\t; 0 out
constants (1):
\t0\tS\t\"resource\"
locals (2):
\t0\tx\t3\t8
\t1\ty\t5\t7
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

#[test]
fn close_after_globals() {
    assert_listing(
        "global resource; local n<const> = 1; global *; do local x<close> = resource end",
        "
main <stdin:0,0> (5 instructions)
0+ params, 2 slots, 1 upvalue, 1 local, 1 constant, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tGETTABUP \t0 0 0\t; _ENV \"resource\"
\t3\t[1]\tTBC      \t0
\t4\t[1]\tCLOSE    \t0
\t5\t[1]\tRETURN   \t0 1 1k\t; 0 out
constants (1):
\t0\tS\t\"resource\"
locals (1):
\t0\tx\t3\t5
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

#[test]
fn close_multiline() {
    assert_listing(
        "local
<close>
x
=
resource
return
x",
        "
main <stdin:0,0> (5 instructions)
0+ params, 2 slots, 1 upvalue, 1 local, 1 constant, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[5]\tGETTABUP \t0 0 0\t; _ENV \"resource\"
\t3\t[5]\tTBC      \t0
\t4\t[7]\tRETURN   \t0 2 1k\t; 1 out
\t5\t[7]\tRETURN   \t1 1 1k\t; 0 out
constants (1):
\t0\tS\t\"resource\"
locals (1):
\t0\tx\t3\t6
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

#[test]
fn close_multiline_no_values() {
    assert_listing(
        "do
local x
<close
>
end",
        "
main <stdin:0,0> (5 instructions)
0+ params, 2 slots, 1 upvalue, 1 local, 0 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[4]\tLOADNIL  \t0 0\t; 1 out
\t3\t[4]\tTBC      \t0
\t4\t[4]\tCLOSE    \t0
\t5\t[5]\tRETURN   \t0 1 1k\t; 0 out
constants (0):
locals (1):
\t0\tx\t3\t5
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

#[test]
fn global_named() {
    assert_listing(
        "global a, b; a = 1; b = a; return b",
        "
main <stdin:0,0> (7 instructions)
0+ params, 2 slots, 1 upvalue, 0 locals, 3 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tSETTABUP \t0 0 1k\t; _ENV \"a\" 1
\t3\t[1]\tGETTABUP \t0 0 0\t; _ENV \"a\"
\t4\t[1]\tSETTABUP \t0 2 0\t; _ENV \"b\"
\t5\t[1]\tGETTABUP \t0 0 2\t; _ENV \"b\"
\t6\t[1]\tRETURN   \t0 2 1\t; 1 out
\t7\t[1]\tRETURN   \t0 1 1\t; 0 out
constants (3):
\t0\tS\t\"a\"
\t1\tI\t1
\t2\tS\t\"b\"
locals (0):
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

#[test]
fn global_collective() {
    assert_listing(
        "global a; do global *; a = x end; return a",
        "
main <stdin:0,0> (6 instructions)
0+ params, 2 slots, 1 upvalue, 0 locals, 2 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tGETTABUP \t0 0 1\t; _ENV \"x\"
\t3\t[1]\tSETTABUP \t0 0 0\t; _ENV \"a\"
\t4\t[1]\tGETTABUP \t0 0 0\t; _ENV \"a\"
\t5\t[1]\tRETURN   \t0 2 1\t; 1 out
\t6\t[1]\tRETURN   \t0 1 1\t; 0 out
constants (2):
\t0\tS\t\"a\"
\t1\tS\t\"x\"
locals (0):
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

#[test]
fn global_collective_readonly() {
    assert_listing(
        "global<const> *; return x, function() return y end",
        "
main <stdin:0,0> (5 instructions)
0+ params, 2 slots, 1 upvalue, 0 locals, 1 constant, 1 function
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tGETTABUP \t0 0 0\t; _ENV \"x\"
\t3\t[1]\tCLOSURE  \t1 0
\t4\t[1]\tRETURN   \t0 3 1\t; 2 out
\t5\t[1]\tRETURN   \t0 1 1\t; 0 out
constants (1):
\t0\tS\t\"x\"
locals (0):
upvalues (1):
\t0\t_ENV\t1\t0

function <stdin:1,1> (3 instructions)
0 params, 2 slots, 1 upvalue, 0 locals, 1 constant, 0 functions
\t1\t[1]\tGETTABUP \t0 0 0\t; _ENV \"y\"
\t2\t[1]\tRETURN1  \t0
\t3\t[1]\tRETURN0  \t
constants (1):
\t0\tS\t\"y\"
locals (0):
upvalues (1):
\t0\t_ENV\t0\t0
",
    );
}

#[test]
fn global_readonly_fields() {
    assert_listing(
        "global <const> a; a.x = 10; return a.x",
        "
main <stdin:0,0> (7 instructions)
0+ params, 2 slots, 1 upvalue, 0 locals, 3 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tGETTABUP \t0 0 0\t; _ENV \"a\"
\t3\t[1]\tSETFIELD \t0 1 2k\t; \"x\" 10
\t4\t[1]\tGETTABUP \t0 0 0\t; _ENV \"a\"
\t5\t[1]\tGETFIELD \t0 0 1\t; \"x\"
\t6\t[1]\tRETURN   \t0 2 1\t; 1 out
\t7\t[1]\tRETURN   \t0 1 1\t; 0 out
constants (3):
\t0\tS\t\"a\"
\t1\tS\t\"x\"
\t2\tI\t10
locals (0):
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

#[test]
fn global_shadow_local() {
    assert_listing(
        "local x = 10; do global x; x = 20 end; return x",
        "
main <stdin:0,0> (5 instructions)
0+ params, 2 slots, 1 upvalue, 1 local, 2 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tLOADI    \t0 10
\t3\t[1]\tSETTABUP \t0 0 1k\t; _ENV \"x\" 20
\t4\t[1]\tRETURN   \t0 2 1\t; 1 out
\t5\t[1]\tRETURN   \t1 1 1\t; 0 out
constants (2):
\t0\tS\t\"x\"
\t1\tI\t20
locals (1):
\t0\tx\t3\t6
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

#[test]
fn global_shadowed_by_local() {
    assert_listing(
        "global<const> x; local x = 10; x = 20; return x",
        "
main <stdin:0,0> (5 instructions)
0+ params, 2 slots, 1 upvalue, 1 local, 0 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tLOADI    \t0 10
\t3\t[1]\tLOADI    \t0 20
\t4\t[1]\tRETURN   \t0 2 1\t; 1 out
\t5\t[1]\tRETURN   \t1 1 1\t; 0 out
constants (0):
locals (1):
\t0\tx\t3\t6
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

#[test]
fn global_source_order() {
    assert_listing(
        "global<const> x; global x; x = 1; global<const> *; global *; y = x",
        "
main <stdin:0,0> (5 instructions)
0+ params, 2 slots, 1 upvalue, 0 locals, 3 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tSETTABUP \t0 0 1k\t; _ENV \"x\" 1
\t3\t[1]\tGETTABUP \t0 0 0\t; _ENV \"x\"
\t4\t[1]\tSETTABUP \t0 2 0\t; _ENV \"y\"
\t5\t[1]\tRETURN   \t0 1 1\t; 0 out
constants (3):
\t0\tS\t\"x\"
\t1\tI\t1
\t2\tS\t\"y\"
locals (0):
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

#[test]
fn global_initializer_values() {
    assert_listing(
        "global<const> a, b, c = 10,20,30; return a,b,c",
        "
main <stdin:0,0> (18 instructions)
0+ params, 4 slots, 1 upvalue, 0 locals, 3 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tLOADI    \t0 10
\t3\t[1]\tLOADI    \t1 20
\t4\t[1]\tLOADI    \t2 30
\t5\t[1]\tGETTABUP \t3 0 2\t; _ENV \"c\"
\t6\t[1]\tERRNNIL  \t3 3\t; \"c\"
\t7\t[1]\tSETTABUP \t0 2 2\t; _ENV \"c\"
\t8\t[1]\tGETTABUP \t2 0 1\t; _ENV \"b\"
\t9\t[1]\tERRNNIL  \t2 2\t; \"b\"
\t10\t[1]\tSETTABUP \t0 1 1\t; _ENV \"b\"
\t11\t[1]\tGETTABUP \t1 0 0\t; _ENV \"a\"
\t12\t[1]\tERRNNIL  \t1 1\t; \"a\"
\t13\t[1]\tSETTABUP \t0 0 0\t; _ENV \"a\"
\t14\t[1]\tGETTABUP \t0 0 0\t; _ENV \"a\"
\t15\t[1]\tGETTABUP \t1 0 1\t; _ENV \"b\"
\t16\t[1]\tGETTABUP \t2 0 2\t; _ENV \"c\"
\t17\t[1]\tRETURN   \t0 4 1\t; 3 out
\t18\t[1]\tRETURN   \t0 1 1\t; 0 out
constants (3):
\t0\tS\t\"a\"
\t1\tS\t\"b\"
\t2\tS\t\"c\"
locals (0):
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

#[test]
fn global_initializer_missing() {
    assert_listing(
        "global<const> a,b,c = 10; return a,b,c",
        "
main <stdin:0,0> (17 instructions)
0+ params, 4 slots, 1 upvalue, 0 locals, 3 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tLOADI    \t0 10
\t3\t[1]\tLOADNIL  \t1 1\t; 2 out
\t4\t[1]\tGETTABUP \t3 0 2\t; _ENV \"c\"
\t5\t[1]\tERRNNIL  \t3 3\t; \"c\"
\t6\t[1]\tSETTABUP \t0 2 2\t; _ENV \"c\"
\t7\t[1]\tGETTABUP \t2 0 1\t; _ENV \"b\"
\t8\t[1]\tERRNNIL  \t2 2\t; \"b\"
\t9\t[1]\tSETTABUP \t0 1 1\t; _ENV \"b\"
\t10\t[1]\tGETTABUP \t1 0 0\t; _ENV \"a\"
\t11\t[1]\tERRNNIL  \t1 1\t; \"a\"
\t12\t[1]\tSETTABUP \t0 0 0\t; _ENV \"a\"
\t13\t[1]\tGETTABUP \t0 0 0\t; _ENV \"a\"
\t14\t[1]\tGETTABUP \t1 0 1\t; _ENV \"b\"
\t15\t[1]\tGETTABUP \t2 0 2\t; _ENV \"c\"
\t16\t[1]\tRETURN   \t0 4 1\t; 3 out
\t17\t[1]\tRETURN   \t0 1 1\t; 0 out
constants (3):
\t0\tS\t\"a\"
\t1\tS\t\"b\"
\t2\tS\t\"c\"
locals (0):
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

#[test]
fn global_initializer_extra() {
    assert_listing(
        "global a,b = 1,2,3; return a,b",
        "
main <stdin:0,0> (14 instructions)
0+ params, 3 slots, 1 upvalue, 0 locals, 2 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tLOADI    \t0 1
\t3\t[1]\tLOADI    \t1 2
\t4\t[1]\tLOADI    \t2 3
\t5\t[1]\tGETTABUP \t2 0 1\t; _ENV \"b\"
\t6\t[1]\tERRNNIL  \t2 2\t; \"b\"
\t7\t[1]\tSETTABUP \t0 1 1\t; _ENV \"b\"
\t8\t[1]\tGETTABUP \t1 0 0\t; _ENV \"a\"
\t9\t[1]\tERRNNIL  \t1 1\t; \"a\"
\t10\t[1]\tSETTABUP \t0 0 0\t; _ENV \"a\"
\t11\t[1]\tGETTABUP \t0 0 0\t; _ENV \"a\"
\t12\t[1]\tGETTABUP \t1 0 1\t; _ENV \"b\"
\t13\t[1]\tRETURN   \t0 3 1\t; 2 out
\t14\t[1]\tRETURN   \t0 1 1\t; 0 out
constants (2):
\t0\tS\t\"a\"
\t1\tS\t\"b\"
locals (0):
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

#[test]
fn global_initializer_call() {
    assert_listing(
        "global a,b,c = f(); return a,b,c",
        "
main <stdin:0,0> (17 instructions)
0+ params, 4 slots, 1 upvalue, 0 locals, 4 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tGETTABUP \t0 0 3\t; _ENV \"f\"
\t3\t[1]\tCALL     \t0 1 4\t; 0 in 3 out
\t4\t[1]\tGETTABUP \t3 0 2\t; _ENV \"c\"
\t5\t[1]\tERRNNIL  \t3 3\t; \"c\"
\t6\t[1]\tSETTABUP \t0 2 2\t; _ENV \"c\"
\t7\t[1]\tGETTABUP \t2 0 1\t; _ENV \"b\"
\t8\t[1]\tERRNNIL  \t2 2\t; \"b\"
\t9\t[1]\tSETTABUP \t0 1 1\t; _ENV \"b\"
\t10\t[1]\tGETTABUP \t1 0 0\t; _ENV \"a\"
\t11\t[1]\tERRNNIL  \t1 1\t; \"a\"
\t12\t[1]\tSETTABUP \t0 0 0\t; _ENV \"a\"
\t13\t[1]\tGETTABUP \t0 0 0\t; _ENV \"a\"
\t14\t[1]\tGETTABUP \t1 0 1\t; _ENV \"b\"
\t15\t[1]\tGETTABUP \t2 0 2\t; _ENV \"c\"
\t16\t[1]\tRETURN   \t0 4 1\t; 3 out
\t17\t[1]\tRETURN   \t0 1 1\t; 0 out
constants (4):
\t0\tS\t\"a\"
\t1\tS\t\"b\"
\t2\tS\t\"c\"
\t3\tS\t\"f\"
locals (0):
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

#[test]
fn global_initializer_vararg() {
    assert_listing(
        "global a,b,c = ...; return a,b,c",
        "
main <stdin:0,0> (16 instructions)
0+ params, 4 slots, 1 upvalue, 0 locals, 3 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tVARARG   \t0 0 4\t; 3 out
\t3\t[1]\tGETTABUP \t3 0 2\t; _ENV \"c\"
\t4\t[1]\tERRNNIL  \t3 3\t; \"c\"
\t5\t[1]\tSETTABUP \t0 2 2\t; _ENV \"c\"
\t6\t[1]\tGETTABUP \t2 0 1\t; _ENV \"b\"
\t7\t[1]\tERRNNIL  \t2 2\t; \"b\"
\t8\t[1]\tSETTABUP \t0 1 1\t; _ENV \"b\"
\t9\t[1]\tGETTABUP \t1 0 0\t; _ENV \"a\"
\t10\t[1]\tERRNNIL  \t1 1\t; \"a\"
\t11\t[1]\tSETTABUP \t0 0 0\t; _ENV \"a\"
\t12\t[1]\tGETTABUP \t0 0 0\t; _ENV \"a\"
\t13\t[1]\tGETTABUP \t1 0 1\t; _ENV \"b\"
\t14\t[1]\tGETTABUP \t2 0 2\t; _ENV \"c\"
\t15\t[1]\tRETURN   \t0 4 1\t; 3 out
\t16\t[1]\tRETURN   \t0 1 1\t; 0 out
constants (3):
\t0\tS\t\"a\"
\t1\tS\t\"b\"
\t2\tS\t\"c\"
locals (0):
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

#[test]
fn global_initializer_previous_locals() {
    assert_listing(
        "local a,b = 100,200; do global a,b = a,b; return a,b end",
        "
main <stdin:0,0> (15 instructions)
0+ params, 5 slots, 1 upvalue, 2 locals, 2 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tLOADI    \t0 100
\t3\t[1]\tLOADI    \t1 200
\t4\t[1]\tMOVE     \t2 0
\t5\t[1]\tMOVE     \t3 1
\t6\t[1]\tGETTABUP \t4 0 1\t; _ENV \"b\"
\t7\t[1]\tERRNNIL  \t4 2\t; \"b\"
\t8\t[1]\tSETTABUP \t0 1 3\t; _ENV \"b\"
\t9\t[1]\tGETTABUP \t3 0 0\t; _ENV \"a\"
\t10\t[1]\tERRNNIL  \t3 1\t; \"a\"
\t11\t[1]\tSETTABUP \t0 0 2\t; _ENV \"a\"
\t12\t[1]\tGETTABUP \t2 0 0\t; _ENV \"a\"
\t13\t[1]\tGETTABUP \t3 0 1\t; _ENV \"b\"
\t14\t[1]\tRETURN   \t2 3 1\t; 2 out
\t15\t[1]\tRETURN   \t2 1 1\t; 0 out
constants (2):
\t0\tS\t\"a\"
\t1\tS\t\"b\"
locals (2):
\t0\ta\t4\t16
\t1\tb\t4\t16
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

#[test]
fn global_initializer_previous_global() {
    assert_listing(
        "global<const> a = 1; global a = a + 1; return a",
        "
main <stdin:0,0> (14 instructions)
0+ params, 2 slots, 1 upvalue, 0 locals, 1 constant, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tLOADI    \t0 1
\t3\t[1]\tGETTABUP \t1 0 0\t; _ENV \"a\"
\t4\t[1]\tERRNNIL  \t1 1\t; \"a\"
\t5\t[1]\tSETTABUP \t0 0 0\t; _ENV \"a\"
\t6\t[1]\tGETTABUP \t0 0 0\t; _ENV \"a\"
\t7\t[1]\tADDI     \t0 0 1
\t8\t[1]\tMMBINI   \t0 1 6 0\t; __add
\t9\t[1]\tGETTABUP \t1 0 0\t; _ENV \"a\"
\t10\t[1]\tERRNNIL  \t1 1\t; \"a\"
\t11\t[1]\tSETTABUP \t0 0 0\t; _ENV \"a\"
\t12\t[1]\tGETTABUP \t0 0 0\t; _ENV \"a\"
\t13\t[1]\tRETURN   \t0 2 1\t; 1 out
\t14\t[1]\tRETURN   \t0 1 1\t; 0 out
constants (1):
\t0\tS\t\"a\"
locals (0):
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

#[test]
fn global_initializer_local_env() {
    assert_listing(
        "local _ENV = {}; global a,b = 10,20; return a,b",
        "
main <stdin:0,0> (15 instructions)
0+ params, 4 slots, 1 upvalue, 1 local, 2 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tNEWTABLE \t0 0 0\t; 0
\t3\t[1]\tEXTRAARG \t0
\t4\t[1]\tLOADI    \t1 10
\t5\t[1]\tLOADI    \t2 20
\t6\t[1]\tGETFIELD \t3 0 1\t; \"b\"
\t7\t[1]\tERRNNIL  \t3 2\t; \"b\"
\t8\t[1]\tSETFIELD \t0 1 2\t; \"b\"
\t9\t[1]\tGETFIELD \t2 0 0\t; \"a\"
\t10\t[1]\tERRNNIL  \t2 1\t; \"a\"
\t11\t[1]\tSETFIELD \t0 0 1\t; \"a\"
\t12\t[1]\tGETFIELD \t1 0 0\t; \"a\"
\t13\t[1]\tGETFIELD \t2 0 1\t; \"b\"
\t14\t[1]\tRETURN   \t1 3 1\t; 2 out
\t15\t[1]\tRETURN   \t1 1 1\t; 0 out
constants (2):
\t0\tS\t\"a\"
\t1\tS\t\"b\"
locals (1):
\t0\t_ENV\t4\t16
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

#[test]
fn global_initializer_const_env() {
    assert_listing(
        "local _ENV<const> = nil; global a = 10; return a",
        "
main <stdin:0,0> (11 instructions)
0+ params, 3 slots, 1 upvalue, 0 locals, 1 constant, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tLOADNIL  \t0 0\t; 1 out
\t3\t[1]\tLOADI    \t1 10
\t4\t[1]\tLOADNIL  \t2 0\t; 1 out
\t5\t[1]\tGETFIELD \t2 2 0\t; \"a\"
\t6\t[1]\tERRNNIL  \t2 1\t; \"a\"
\t7\t[1]\tSETFIELD \t0 0 1\t; \"a\"
\t8\t[1]\tLOADNIL  \t0 0\t; 1 out
\t9\t[1]\tGETFIELD \t0 0 0\t; \"a\"
\t10\t[1]\tRETURN   \t0 2 1\t; 1 out
\t11\t[1]\tRETURN   \t0 1 1\t; 0 out
constants (1):
\t0\tS\t\"a\"
locals (0):
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

#[test]
fn global_initializer_upvalue_env() {
    assert_listing(
        "local _ENV; return function() global a,b = 10,20; return a,b end",
        "
main <stdin:0,0> (5 instructions)
0+ params, 2 slots, 1 upvalue, 1 local, 0 constants, 1 function
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tLOADNIL  \t0 0\t; 1 out
\t3\t[1]\tCLOSURE  \t1 0
\t4\t[1]\tRETURN   \t1 2 1k\t; 1 out
\t5\t[1]\tRETURN   \t1 1 1k\t; 0 out
constants (0):
locals (1):
\t0\t_ENV\t3\t6
upvalues (1):
\t0\t_ENV\t1\t0

function <stdin:1,1> (12 instructions)
0 params, 3 slots, 1 upvalue, 0 locals, 2 constants, 0 functions
\t1\t[1]\tLOADI    \t0 10
\t2\t[1]\tLOADI    \t1 20
\t3\t[1]\tGETTABUP \t2 0 1\t; _ENV \"b\"
\t4\t[1]\tERRNNIL  \t2 2\t; \"b\"
\t5\t[1]\tSETTABUP \t0 1 1\t; _ENV \"b\"
\t6\t[1]\tGETTABUP \t1 0 0\t; _ENV \"a\"
\t7\t[1]\tERRNNIL  \t1 1\t; \"a\"
\t8\t[1]\tSETTABUP \t0 0 0\t; _ENV \"a\"
\t9\t[1]\tGETTABUP \t0 0 0\t; _ENV \"a\"
\t10\t[1]\tGETTABUP \t1 0 1\t; _ENV \"b\"
\t11\t[1]\tRETURN   \t0 3 0\t; 2 out
\t12\t[1]\tRETURN0  \t
constants (2):
\t0\tS\t\"a\"
\t1\tS\t\"b\"
locals (0):
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

#[test]
fn global_initializer_vararg_env() {
    assert_listing(
        "return function(..._ENV) global a = 10; return a end",
        "
main <stdin:0,0> (4 instructions)
0+ params, 2 slots, 1 upvalue, 0 locals, 0 constants, 1 function
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tCLOSURE  \t0 0
\t3\t[1]\tRETURN   \t0 2 1\t; 1 out
\t4\t[1]\tRETURN   \t0 1 1\t; 0 out
constants (0):
locals (0):
upvalues (1):
\t0\t_ENV\t1\t0

function <stdin:1,1> (11 instructions)
0+ params, 4 slots, 0 upvalues, 1 local, 1 constant, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tLOADK    \t1 0\t; \"a\"
\t3\t[1]\tLOADI    \t2 10
\t4\t[1]\tLOADK    \t3 0\t; \"a\"
\t5\t[1]\tGETTABLE \t3 0 3
\t6\t[1]\tERRNNIL  \t3 1\t; \"a\"
\t7\t[1]\tSETTABLE \t0 1 2
\t8\t[1]\tLOADK    \t1 0\t; \"a\"
\t9\t[1]\tGETTABLE \t1 0 1
\t10\t[1]\tRETURN1  \t1
\t11\t[1]\tRETURN0  \t
constants (1):
\t0\tS\t\"a\"
locals (1):
\t0\t_ENV\t2\t12
upvalues (0):
",
    );
}

#[test]
fn global_initializer_env_change() {
    assert_listing(
        "local function f() _ENV = {}; return 1 end; global a = f(); return a",
        "
main <stdin:0,0> (10 instructions)
0+ params, 3 slots, 1 upvalue, 1 local, 1 constant, 1 function
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tCLOSURE  \t0 0
\t3\t[1]\tMOVE     \t1 0
\t4\t[1]\tCALL     \t1 1 2\t; 0 in 1 out
\t5\t[1]\tGETTABUP \t2 0 0\t; _ENV \"a\"
\t6\t[1]\tERRNNIL  \t2 1\t; \"a\"
\t7\t[1]\tSETTABUP \t0 0 1\t; _ENV \"a\"
\t8\t[1]\tGETTABUP \t1 0 0\t; _ENV \"a\"
\t9\t[1]\tRETURN   \t1 2 1\t; 1 out
\t10\t[1]\tRETURN   \t1 1 1\t; 0 out
constants (1):
\t0\tS\t\"a\"
locals (1):
\t0\tf\t3\t11
upvalues (1):
\t0\t_ENV\t1\t0

function <stdin:1,1> (6 instructions)
0 params, 2 slots, 1 upvalue, 0 locals, 0 constants, 0 functions
\t1\t[1]\tNEWTABLE \t0 0 0\t; 0
\t2\t[1]\tEXTRAARG \t0
\t3\t[1]\tSETUPVAL \t0 0\t; _ENV
\t4\t[1]\tLOADI    \t0 1
\t5\t[1]\tRETURN1  \t0
\t6\t[1]\tRETURN0  \t
constants (0):
locals (0):
upvalues (1):
\t0\t_ENV\t0\t0
",
    );
}

#[test]
fn global_initializer_multiline() {
    assert_listing(
        "global
<const>
a,
b
=
10,
20
return a,b",
        "
main <stdin:0,0> (13 instructions)
0+ params, 3 slots, 1 upvalue, 0 locals, 2 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[6]\tLOADI    \t0 10
\t3\t[7]\tLOADI    \t1 20
\t4\t[6]\tGETTABUP \t2 0 1\t; _ENV \"b\"
\t5\t[6]\tERRNNIL  \t2 2\t; \"b\"
\t6\t[7]\tSETTABUP \t0 1 1\t; _ENV \"b\"
\t7\t[6]\tGETTABUP \t1 0 0\t; _ENV \"a\"
\t8\t[6]\tERRNNIL  \t1 1\t; \"a\"
\t9\t[7]\tSETTABUP \t0 0 0\t; _ENV \"a\"
\t10\t[8]\tGETTABUP \t0 0 0\t; _ENV \"a\"
\t11\t[8]\tGETTABUP \t1 0 1\t; _ENV \"b\"
\t12\t[8]\tRETURN   \t0 3 1\t; 2 out
\t13\t[8]\tRETURN   \t0 1 1\t; 0 out
constants (2):
\t0\tS\t\"a\"
\t1\tS\t\"b\"
locals (0):
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

#[test]
fn global_function() {
    assert_listing(
        "global function f(x) if x then return f() end end; return f",
        "
main <stdin:0,0> (8 instructions)
0+ params, 2 slots, 1 upvalue, 0 locals, 1 constant, 1 function
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tCLOSURE  \t0 0
\t3\t[1]\tGETTABUP \t1 0 0\t; _ENV \"f\"
\t4\t[1]\tERRNNIL  \t1 1\t; \"f\"
\t5\t[1]\tSETTABUP \t0 0 0\t; _ENV \"f\"
\t6\t[1]\tGETTABUP \t0 0 0\t; _ENV \"f\"
\t7\t[1]\tRETURN   \t0 2 1\t; 1 out
\t8\t[1]\tRETURN   \t0 1 1\t; 0 out
constants (1):
\t0\tS\t\"f\"
locals (0):
upvalues (1):
\t0\t_ENV\t1\t0

function <stdin:1,1> (6 instructions)
1 param, 2 slots, 1 upvalue, 1 local, 1 constant, 0 functions
\t1\t[1]\tTEST     \t0 0
\t2\t[1]\tJMP      \t3\t; to 6
\t3\t[1]\tGETTABUP \t1 0 0\t; _ENV \"f\"
\t4\t[1]\tTAILCALL \t1 1 0\t; 0 in
\t5\t[1]\tRETURN   \t1 0 0\t; all out
\t6\t[1]\tRETURN0  \t
constants (1):
\t0\tS\t\"f\"
locals (1):
\t0\tx\t1\t7
upvalues (1):
\t0\t_ENV\t0\t0
",
    );
}

#[test]
fn global_function_shadow_local() {
    assert_listing(
        "local f; global function f() return f end; return f",
        "
main <stdin:0,0> (9 instructions)
0+ params, 3 slots, 1 upvalue, 1 local, 1 constant, 1 function
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tLOADNIL  \t0 0\t; 1 out
\t3\t[1]\tCLOSURE  \t1 0
\t4\t[1]\tGETTABUP \t2 0 0\t; _ENV \"f\"
\t5\t[1]\tERRNNIL  \t2 1\t; \"f\"
\t6\t[1]\tSETTABUP \t0 0 1\t; _ENV \"f\"
\t7\t[1]\tGETTABUP \t1 0 0\t; _ENV \"f\"
\t8\t[1]\tRETURN   \t1 2 1\t; 1 out
\t9\t[1]\tRETURN   \t1 1 1\t; 0 out
constants (1):
\t0\tS\t\"f\"
locals (1):
\t0\tf\t3\t10
upvalues (1):
\t0\t_ENV\t1\t0

function <stdin:1,1> (3 instructions)
0 params, 2 slots, 1 upvalue, 0 locals, 1 constant, 0 functions
\t1\t[1]\tGETTABUP \t0 0 0\t; _ENV \"f\"
\t2\t[1]\tRETURN1  \t0
\t3\t[1]\tRETURN0  \t
constants (1):
\t0\tS\t\"f\"
locals (0):
upvalues (1):
\t0\t_ENV\t0\t0
",
    );
}

#[test]
fn global_function_shadow_readonly() {
    assert_listing(
        "global<const> *; global function f() return f end; return f",
        "
main <stdin:0,0> (8 instructions)
0+ params, 2 slots, 1 upvalue, 0 locals, 1 constant, 1 function
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tCLOSURE  \t0 0
\t3\t[1]\tGETTABUP \t1 0 0\t; _ENV \"f\"
\t4\t[1]\tERRNNIL  \t1 1\t; \"f\"
\t5\t[1]\tSETTABUP \t0 0 0\t; _ENV \"f\"
\t6\t[1]\tGETTABUP \t0 0 0\t; _ENV \"f\"
\t7\t[1]\tRETURN   \t0 2 1\t; 1 out
\t8\t[1]\tRETURN   \t0 1 1\t; 0 out
constants (1):
\t0\tS\t\"f\"
locals (0):
upvalues (1):
\t0\t_ENV\t1\t0

function <stdin:1,1> (3 instructions)
0 params, 2 slots, 1 upvalue, 0 locals, 1 constant, 0 functions
\t1\t[1]\tGETTABUP \t0 0 0\t; _ENV \"f\"
\t2\t[1]\tRETURN1  \t0
\t3\t[1]\tRETURN0  \t
constants (1):
\t0\tS\t\"f\"
locals (0):
upvalues (1):
\t0\t_ENV\t0\t0
",
    );
}

#[test]
fn global_function_local_env() {
    assert_listing(
        "local _ENV; global function f() return f end; return f",
        "
main <stdin:0,0> (9 instructions)
0+ params, 3 slots, 1 upvalue, 1 local, 1 constant, 1 function
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tLOADNIL  \t0 0\t; 1 out
\t3\t[1]\tCLOSURE  \t1 0
\t4\t[1]\tGETFIELD \t2 0 0\t; \"f\"
\t5\t[1]\tERRNNIL  \t2 1\t; \"f\"
\t6\t[1]\tSETFIELD \t0 0 1\t; \"f\"
\t7\t[1]\tGETFIELD \t1 0 0\t; \"f\"
\t8\t[1]\tRETURN   \t1 2 1k\t; 1 out
\t9\t[1]\tRETURN   \t1 1 1k\t; 0 out
constants (1):
\t0\tS\t\"f\"
locals (1):
\t0\t_ENV\t3\t10
upvalues (1):
\t0\t_ENV\t1\t0

function <stdin:1,1> (3 instructions)
0 params, 2 slots, 1 upvalue, 0 locals, 1 constant, 0 functions
\t1\t[1]\tGETTABUP \t0 0 0\t; _ENV \"f\"
\t2\t[1]\tRETURN1  \t0
\t3\t[1]\tRETURN0  \t
constants (1):
\t0\tS\t\"f\"
locals (0):
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

#[test]
fn global_function_multiline() {
    assert_listing(
        "global
function
f
(x)
return x
end",
        "
main <stdin:0,0> (6 instructions)
0+ params, 2 slots, 1 upvalue, 0 locals, 1 constant, 1 function
\t1\t[1]\tVARARGPREP\t0
\t2\t[6]\tCLOSURE  \t0 0
\t3\t[1]\tGETTABUP \t1 0 0\t; _ENV \"f\"
\t4\t[1]\tERRNNIL  \t1 1\t; \"f\"
\t5\t[1]\tSETTABUP \t0 0 0\t; _ENV \"f\"
\t6\t[6]\tRETURN   \t0 1 1\t; 0 out
constants (1):
\t0\tS\t\"f\"
locals (0):
upvalues (1):
\t0\t_ENV\t1\t0

function <stdin:4,6> (2 instructions)
1 param, 2 slots, 0 upvalues, 1 local, 0 constants, 0 functions
\t1\t[5]\tRETURN1  \t0
\t2\t[6]\tRETURN0  \t
constants (0):
locals (1):
\t0\tx\t1\t3
upvalues (0):
",
    );
}

#[test]
fn global_function_vararg_env() {
    assert_listing(
        "return function(..._ENV) global function f() return 1 end; return f end",
        "
main <stdin:0,0> (4 instructions)
0+ params, 2 slots, 1 upvalue, 0 locals, 0 constants, 1 function
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tCLOSURE  \t0 0
\t3\t[1]\tRETURN   \t0 2 1\t; 1 out
\t4\t[1]\tRETURN   \t0 1 1\t; 0 out
constants (0):
locals (0):
upvalues (1):
\t0\t_ENV\t1\t0

function <stdin:1,1> (11 instructions)
0+ params, 4 slots, 0 upvalues, 1 local, 1 constant, 1 function
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tLOADK    \t1 0\t; \"f\"
\t3\t[1]\tCLOSURE  \t2 0
\t4\t[1]\tLOADK    \t3 0\t; \"f\"
\t5\t[1]\tGETTABLE \t3 0 3
\t6\t[1]\tERRNNIL  \t3 1\t; \"f\"
\t7\t[1]\tSETTABLE \t0 1 2
\t8\t[1]\tLOADK    \t1 0\t; \"f\"
\t9\t[1]\tGETTABLE \t1 0 1
\t10\t[1]\tRETURN1  \t1
\t11\t[1]\tRETURN0  \t
constants (1):
\t0\tS\t\"f\"
locals (1):
\t0\t_ENV\t2\t12
upvalues (0):

function <stdin:1,1> (3 instructions)
0 params, 2 slots, 0 upvalues, 0 locals, 0 constants, 0 functions
\t1\t[1]\tLOADI    \t0 1
\t2\t[1]\tRETURN1  \t0
\t3\t[1]\tRETURN0  \t
constants (0):
locals (0):
upvalues (0):
",
    );
}

#[test]
fn global_nested_scopes() {
    assert_listing(
        "global a; return function() global b; return function() global *; return a,b,c end end",
        "
main <stdin:0,0> (4 instructions)
0+ params, 2 slots, 1 upvalue, 0 locals, 0 constants, 1 function
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tCLOSURE  \t0 0
\t3\t[1]\tRETURN   \t0 2 1\t; 1 out
\t4\t[1]\tRETURN   \t0 1 1\t; 0 out
constants (0):
locals (0):
upvalues (1):
\t0\t_ENV\t1\t0

function <stdin:1,1> (3 instructions)
0 params, 2 slots, 1 upvalue, 0 locals, 0 constants, 1 function
\t1\t[1]\tCLOSURE  \t0 0
\t2\t[1]\tRETURN1  \t0
\t3\t[1]\tRETURN0  \t
constants (0):
locals (0):
upvalues (1):
\t0\t_ENV\t0\t0

function <stdin:1,1> (5 instructions)
0 params, 3 slots, 1 upvalue, 0 locals, 3 constants, 0 functions
\t1\t[1]\tGETTABUP \t0 0 0\t; _ENV \"a\"
\t2\t[1]\tGETTABUP \t1 0 1\t; _ENV \"b\"
\t3\t[1]\tGETTABUP \t2 0 2\t; _ENV \"c\"
\t4\t[1]\tRETURN   \t0 4 0\t; 3 out
\t5\t[1]\tRETURN0  \t
constants (3):
\t0\tS\t\"a\"
\t1\tS\t\"b\"
\t2\tS\t\"c\"
locals (0):
upvalues (1):
\t0\t_ENV\t0\t0
",
    );
}

#[test]
fn global_const_upvalue_env() {
    assert_listing(
        "return function(_ENV) global<const> a; return function() return a end end",
        "
main <stdin:0,0> (4 instructions)
0+ params, 2 slots, 1 upvalue, 0 locals, 0 constants, 1 function
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tCLOSURE  \t0 0
\t3\t[1]\tRETURN   \t0 2 1\t; 1 out
\t4\t[1]\tRETURN   \t0 1 1\t; 0 out
constants (0):
locals (0):
upvalues (1):
\t0\t_ENV\t1\t0

function <stdin:1,1> (3 instructions)
1 param, 2 slots, 0 upvalues, 1 local, 0 constants, 1 function
\t1\t[1]\tCLOSURE  \t1 0
\t2\t[1]\tRETURN   \t1 2 0k\t; 1 out
\t3\t[1]\tRETURN   \t1 1 0k\t; 0 out
constants (0):
locals (1):
\t0\t_ENV\t1\t4
upvalues (0):

function <stdin:1,1> (3 instructions)
0 params, 2 slots, 1 upvalue, 0 locals, 1 constant, 0 functions
\t1\t[1]\tGETTABUP \t0 0 0\t; _ENV \"a\"
\t2\t[1]\tRETURN1  \t0
\t3\t[1]\tRETURN0  \t
constants (1):
\t0\tS\t\"a\"
locals (0):
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

#[test]
fn vararg_env_assignment() {
    assert_listing(
        "return function(..._ENV) global a; a = 10; return a end",
        "
main <stdin:0,0> (4 instructions)
0+ params, 2 slots, 1 upvalue, 0 locals, 0 constants, 1 function
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tCLOSURE  \t0 0
\t3\t[1]\tRETURN   \t0 2 1\t; 1 out
\t4\t[1]\tRETURN   \t0 1 1\t; 0 out
constants (0):
locals (0):
upvalues (1):
\t0\t_ENV\t1\t0

function <stdin:1,1> (7 instructions)
0+ params, 2 slots, 0 upvalues, 1 local, 2 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tLOADK    \t1 0\t; \"a\"
\t3\t[1]\tSETTABLE \t0 1 1k\t; 10
\t4\t[1]\tLOADK    \t1 0\t; \"a\"
\t5\t[1]\tGETTABLE \t1 0 1
\t6\t[1]\tRETURN1  \t1
\t7\t[1]\tRETURN0  \t
constants (2):
\t0\tS\t\"a\"
\t1\tI\t10
locals (1):
\t0\t_ENV\t2\t8
upvalues (0):
",
    );
}

#[test]
fn goto_const_scope() {
    assert_listing(
        "goto L; local a<const> = 1; ::L::",
        "
main <stdin:0,0> (4 instructions)
0+ params, 2 slots, 1 upvalue, 0 locals, 0 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tJMP      \t1\t; to 4
\t3\t[1]\tCLOSE    \t0
\t4\t[1]\tRETURN   \t0 1 1\t; 0 out
constants (0):
locals (0):
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

#[test]
fn const_assignment() {
    assert_eq!(
        compile_err("local xxx <const> = 20; xxx = 10"),
        "stdin:1: attempt to assign to const variable 'xxx'"
    );
}

#[test]
fn const_nested_assignment() {
    assert_eq!(
        compile_err(
            "local xx;
local xxx <const> = 20;
local yyy;
local function foo ()
 local abc = xx + yyy + xxx;
 return function () return function () xxx = yyy end end
end"
        ),
        "stdin:6: attempt to assign to const variable 'xxx'"
    );
}

#[test]
fn close_assignment() {
    assert_eq!(
        compile_err(
            "local x <close> = nil
x = io.open()"
        ),
        "stdin:2: attempt to assign to const variable 'x'"
    );
}

#[test]
fn const_middle_assignment() {
    assert_eq!(
        compile_err("local x, y <const>, z = 10,20,30; x = 11; y = 12"),
        "stdin:1: attempt to assign to const variable 'y'"
    );
}

#[test]
fn const_first_assignment() {
    assert_eq!(
        compile_err("local x <const>, y, z <const> = 10,20,30; x = 11"),
        "stdin:1: attempt to assign to const variable 'x'"
    );
}

#[test]
fn const_last_assignment() {
    assert_eq!(
        compile_err("local x <const>, y, z <const> = 10,20,30; y = 10; z = 11"),
        "stdin:1: attempt to assign to const variable 'z'"
    );
}

#[test]
fn const_function_assignment() {
    assert_eq!(
        compile_err("local<const> foo = 10; function foo() end"),
        "stdin:1: attempt to assign to const variable 'foo'"
    );
}

#[test]
fn const_table_function_assignment() {
    assert_eq!(
        compile_err("local<const> foo <const> = {}; function foo() end"),
        "stdin:1: attempt to assign to const variable 'foo'"
    );
}

#[test]
fn global_const_function_assignment() {
    assert_eq!(
        compile_err("global<const> foo <const>; function foo() end"),
        "stdin:1: attempt to assign to const variable 'foo'"
    );
}

#[test]
fn global_const_assignment() {
    assert_eq!(
        compile_err("global XX<const>; XX = 10"),
        "stdin:1: attempt to assign to const variable 'XX'"
    );
}

#[test]
fn global_const_local_env_assignment() {
    assert_eq!(
        compile_err("local _ENV; global XX<const>; XX = 10"),
        "stdin:1: attempt to assign to const variable 'XX'"
    );
}

#[test]
fn const_missing_value_capture_assignment() {
    assert_eq!(
        compile_err(
            "local a,var1<const> = 10; function foo() a = 20; z = function() var1 = 12 end end"
        ),
        "stdin:1: attempt to assign to const variable 'var1'"
    );
}

#[test]
fn global_const_nested_assignment() {
    assert_eq!(
        compile_err(
            "global a,var1<const>,z; local function foo() a = 20; z = function() var1 = 12 end end"
        ),
        "stdin:1: attempt to assign to const variable 'var1'"
    );
}

#[test]
fn global_undeclared_assignment() {
    assert_eq!(
        compile_err("global none; X = 1"),
        "stdin:1: variable 'X' not declared"
    );
}

#[test]
fn global_undeclared_function() {
    assert_eq!(
        compile_err("global none; function XX() end"),
        "stdin:1: variable 'XX' not declared"
    );
}

#[test]
fn global_env_is_global() {
    assert_eq!(
        compile_err("global _ENV,a; a = 10"),
        "stdin:1: _ENV is global when accessing variable 'a'"
    );
}

#[test]
fn global_env_initializer_error() {
    assert_eq!(
        compile_err("global _ENV; global a = 10"),
        "stdin:1: _ENV is global when accessing variable 'a'"
    );
}

#[test]
fn global_env_function_error() {
    assert_eq!(
        compile_err("global _ENV; global function f() end"),
        "stdin:1: _ENV is global when accessing variable 'f'"
    );
}

#[test]
fn global_nested_undeclared() {
    assert_eq!(
        compile_err(
            "global none
local function foo() XXX = 1 end"
        ),
        "stdin:2: variable 'XXX' not declared"
    );
}

#[test]
fn global_readonly_function_line() {
    assert_eq!(
        compile_err(
            "global foo<const>;
function foo(x)
return
end"
        ),
        "stdin:2: attempt to assign to const variable 'foo'"
    );
}

#[test]
fn global_collective_readonly_assignment() {
    assert_eq!(
        compile_err("global<const> *; local x = X; Y = 1"),
        "stdin:1: attempt to assign to const variable 'Y'"
    );
}

#[test]
fn global_collective_readonly_override() {
    assert_eq!(
        compile_err("global *; Y = X; global<const> *; Y = 1"),
        "stdin:1: attempt to assign to const variable 'Y'"
    );
}

#[test]
fn global_local_scope_end() {
    assert_eq!(
        compile_err("do global a end; global b; return a"),
        "stdin:1: variable 'a' not declared"
    );
}

#[test]
fn global_initializer_scope() {
    assert_eq!(
        compile_err("global none; global a = a"),
        "stdin:1: variable 'a' not declared"
    );
}

#[test]
fn global_function_scope() {
    assert_eq!(
        compile_err("global function f() return other end"),
        "stdin:1: variable 'other' not declared"
    );
}

#[test]
fn global_vararg_env_const() {
    assert_eq!(
        compile_err(
            "local function aux(..._ENV)
global<const> a
a = 10
end"
        ),
        "stdin:3: attempt to assign to const variable 'a'"
    );
}

#[test]
fn vararg_readonly() {
    assert_eq!(
        compile_err("return function(... t) t = 10 end"),
        "stdin:1: attempt to assign to const variable 't'"
    );
}

#[test]
fn vararg_nested_readonly() {
    assert_eq!(
        compile_err(
            "local function foo(...extra)
 return function(...) extra = nil end
end"
        ),
        "stdin:2: attempt to assign to const variable 'extra'"
    );
}

#[test]
fn goto_const_into_scope() {
    assert_eq!(
        compile_err("goto L; local a<const> = 1; ::L:: return a"),
        "stdin:1: <goto L> at line 1 jumps into the scope of 'a'"
    );
}

#[test]
fn goto_global_into_scope() {
    assert_eq!(
        compile_err("goto L; global a; ::L:: return a"),
        "stdin:1: <goto L> at line 1 jumps into the scope of 'a'"
    );
}

#[test]
fn goto_collective_into_scope() {
    assert_eq!(
        compile_err("goto L; global *; ::L:: return a"),
        "stdin:1: <goto L> at line 1 jumps into the scope of '*'"
    );
}

/// Large reference listings are filtered identically when generated. The
/// instruction numbers and lines still check allocation and emission order.
#[track_caller]
fn assert_listing_lines(src: &str, keep: &[&str], expected: &str) {
    let listing = super::listing_ok(src);
    let actual: alloc::string::String = listing
        .lines()
        .filter(|line| keep.iter().any(|text| line.contains(text)))
        .map(|line| alloc::format!("{line}\n"))
        .collect();
    assert_eq!(actual, expected, "filtered listing of {src:?}");
}

#[test]
fn many_globals() {
    let mut src = alloc::string::String::new();
    for i in 1..=1000 {
        src.push_str(&alloc::format!(";global x{i}"));
    }
    src.push_str(";return x990");
    assert_listing(
        &src,
        "
main <stdin:0,0> (4 instructions)
0+ params, 2 slots, 1 upvalue, 0 locals, 1 constant, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tGETTABUP \t0 0 0\t; _ENV \"x990\"
\t3\t[1]\tRETURN   \t0 2 1\t; 1 out
\t4\t[1]\tRETURN   \t0 1 1\t; 0 out
constants (1):
\t0\tS\t\"x990\"
locals (0):
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

#[test]
fn many_globals_mixed_with_locals() {
    let mut src = alloc::string::String::new();
    for i in 1..=200 {
        src.push_str(&alloc::format!(";global x{i};local y{i}={}", 2 * i));
    }
    src.push_str(";return x200+y200");
    assert_listing_lines(
        &src,
        &["params,", "GETTABUP", "ADDI", "MMBINI", "RETURN"],
        "0+ params, 201 slots, 1 upvalue, 200 locals, 1 constant, 0 functions
\t202\t[1]\tGETTABUP \t200 0 0\t; _ENV \"x200\"
\t205\t[1]\tRETURN   \t200 2 1\t; 1 out
\t206\t[1]\tRETURN   \t200 1 1\t; 0 out
",
    );
}

#[test]
fn many_compile_time_constants() {
    let mut src = alloc::string::String::new();
    for i in 1..=300 {
        src.push_str(&alloc::format!(";local a{i}<const> ={i}"));
    }
    src.push_str(";return a300");
    assert_listing(
        &src,
        "
main <stdin:0,0> (4 instructions)
0+ params, 2 slots, 1 upvalue, 0 locals, 0 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tLOADI    \t0 300
\t3\t[1]\tRETURN   \t0 2 1\t; 1 out
\t4\t[1]\tRETURN   \t0 1 1\t; 0 out
constants (0):
locals (0):
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

#[test]
fn large_global_keys_upvalue() {
    let mut src = alloc::string::String::from("local dummy = {");
    for i in 1..=300 {
        src.push_str(&alloc::format!("'{i}',"));
    }
    src.push_str(
        "};
global a,b,c = 10,20,30",
    );
    assert_listing_lines(
        &src,
        &["[2]"],
        "\t310\t[2]\tGETUPVAL \t1 0\t; _ENV
\t311\t[2]\tLOADK    \t2 300\t; \"a\"
\t312\t[2]\tGETUPVAL \t3 0\t; _ENV
\t313\t[2]\tLOADK    \t4 301\t; \"b\"
\t314\t[2]\tGETUPVAL \t5 0\t; _ENV
\t315\t[2]\tLOADK    \t6 302\t; \"c\"
\t316\t[2]\tLOADI    \t7 10
\t317\t[2]\tLOADI    \t8 20
\t318\t[2]\tLOADI    \t9 30
\t319\t[2]\tGETUPVAL \t10 0\t; _ENV
\t320\t[2]\tLOADK    \t11 302\t; \"c\"
\t321\t[2]\tGETTABLE \t10 10 11
\t322\t[2]\tERRNNIL  \t10 303\t; \"c\"
\t323\t[2]\tSETTABLE \t5 6 9
\t324\t[2]\tGETUPVAL \t9 0\t; _ENV
\t325\t[2]\tLOADK    \t10 301\t; \"b\"
\t326\t[2]\tGETTABLE \t9 9 10
\t327\t[2]\tERRNNIL  \t9 302\t; \"b\"
\t328\t[2]\tSETTABLE \t3 4 8
\t329\t[2]\tGETUPVAL \t8 0\t; _ENV
\t330\t[2]\tLOADK    \t9 300\t; \"a\"
\t331\t[2]\tGETTABLE \t8 8 9
\t332\t[2]\tERRNNIL  \t8 301\t; \"a\"
\t333\t[2]\tSETTABLE \t1 2 7
\t334\t[2]\tRETURN   \t1 1 1\t; 0 out
",
    );
}

#[test]
fn large_global_keys_local_env() {
    let mut src = alloc::string::String::from("local _ENV = {};local dummy = {");
    for i in 1..=300 {
        src.push_str(&alloc::format!("'{i}',"));
    }
    src.push_str(
        "};
global a,b,c = 10,20,30",
    );
    assert_listing_lines(
        &src,
        &["[2]"],
        "\t312\t[2]\tLOADK    \t2 300\t; \"a\"
\t313\t[2]\tLOADK    \t3 301\t; \"b\"
\t314\t[2]\tLOADK    \t4 302\t; \"c\"
\t315\t[2]\tLOADI    \t5 10
\t316\t[2]\tLOADI    \t6 20
\t317\t[2]\tLOADI    \t7 30
\t318\t[2]\tLOADK    \t8 302\t; \"c\"
\t319\t[2]\tGETTABLE \t8 0 8
\t320\t[2]\tERRNNIL  \t8 303\t; \"c\"
\t321\t[2]\tSETTABLE \t0 4 7
\t322\t[2]\tLOADK    \t7 301\t; \"b\"
\t323\t[2]\tGETTABLE \t7 0 7
\t324\t[2]\tERRNNIL  \t7 302\t; \"b\"
\t325\t[2]\tSETTABLE \t0 3 6
\t326\t[2]\tLOADK    \t6 300\t; \"a\"
\t327\t[2]\tGETTABLE \t6 0 6
\t328\t[2]\tERRNNIL  \t6 301\t; \"a\"
\t329\t[2]\tSETTABLE \t0 2 5
\t330\t[2]\tRETURN   \t2 1 1\t; 0 out
",
    );
}

#[test]
fn large_global_keys_vararg_env() {
    let mut src = alloc::string::String::from("return function(..._ENV) local dummy = {");
    for i in 1..=300 {
        src.push_str(&alloc::format!("'{i}',"));
    }
    src.push_str(
        "};
global a,b,c = 10,20,30 end",
    );
    assert_listing_lines(
        &src,
        &["[2]"],
        "\t2\t[2]\tCLOSURE  \t0 0
\t3\t[2]\tRETURN   \t0 2 1\t; 1 out
\t4\t[2]\tRETURN   \t0 1 1\t; 0 out
\t310\t[2]\tLOADK    \t2 300\t; \"a\"
\t311\t[2]\tLOADK    \t3 301\t; \"b\"
\t312\t[2]\tLOADK    \t4 302\t; \"c\"
\t313\t[2]\tLOADI    \t5 10
\t314\t[2]\tLOADI    \t6 20
\t315\t[2]\tLOADI    \t7 30
\t316\t[2]\tLOADK    \t8 302\t; \"c\"
\t317\t[2]\tGETTABLE \t8 0 8
\t318\t[2]\tERRNNIL  \t8 303\t; \"c\"
\t319\t[2]\tSETTABLE \t0 4 7
\t320\t[2]\tLOADK    \t7 301\t; \"b\"
\t321\t[2]\tGETTABLE \t7 0 7
\t322\t[2]\tERRNNIL  \t7 302\t; \"b\"
\t323\t[2]\tSETTABLE \t0 3 6
\t324\t[2]\tLOADK    \t6 300\t; \"a\"
\t325\t[2]\tGETTABLE \t6 0 6
\t326\t[2]\tERRNNIL  \t6 301\t; \"a\"
\t327\t[2]\tSETTABLE \t0 2 5
\t328\t[2]\tRETURN0  \t
",
    );
}

#[test]
fn large_global_function_key() {
    let mut src = alloc::string::String::from("local dummy = {");
    for i in 1..=300 {
        src.push_str(&alloc::format!("'{i}',"));
    }
    src.push_str(
        "};
global function f() return f end",
    );
    assert_listing_lines(
        &src,
        &["[2]"],
        "\t310\t[2]\tGETUPVAL \t1 0\t; _ENV
\t311\t[2]\tLOADK    \t2 300\t; \"f\"
\t312\t[2]\tCLOSURE  \t3 0
\t313\t[2]\tGETUPVAL \t4 0\t; _ENV
\t314\t[2]\tLOADK    \t5 300\t; \"f\"
\t315\t[2]\tGETTABLE \t4 4 5
\t316\t[2]\tERRNNIL  \t4 301\t; \"f\"
\t317\t[2]\tSETTABLE \t1 2 3
\t318\t[2]\tRETURN   \t1 1 1\t; 0 out
\t1\t[2]\tGETTABUP \t0 0 0\t; _ENV \"f\"
\t2\t[2]\tRETURN1  \t0
\t3\t[2]\tRETURN0  \t
",
    );
}

#[test]
fn large_global_key_readonly() {
    let mut src = alloc::string::String::from("local dummy = {");
    for i in 1..=300 {
        src.push_str(&alloc::format!("'{i}',"));
    }
    src.push_str("};global<const> a; a = 10");
    assert_eq!(
        compile_err(&src),
        "stdin:1: attempt to assign to const variable 'a'"
    );
}

#[test]
fn globals_do_not_hide_local_limit() {
    let mut src = alloc::string::String::new();
    for i in 1..=201 {
        src.push_str(&alloc::format!(";global x{i};local y{i}=0"));
    }
    // Globals take no register, so the 201st local is over the limit. The
    // parser reports it, at the end of the chunk.
    assert_eq!(
        pipeline_err(&src),
        "stdin:1: too many local variables (limit is 200) in main function near <eof>"
    );
}
