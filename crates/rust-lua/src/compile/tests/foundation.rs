//! Tests for the foundation (#30): the minimal subset of the language
//! against `luac5.5` listings, scopes, name resolution and errors.

use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;

use super::*;
use crate::compile::Compiler;
use crate::compile::code::{ExpDesc, ExpKind, Ind};
use crate::compile::proto::{UpvalDesc, VarKind};

#[test]
fn empty_chunk() {
    assert_listing(
        "",
        "
main <stdin:0,0> (2 instructions)
0+ params, 2 slots, 1 upvalue, 0 locals, 0 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tRETURN   \t0 1 1\t; 0 out
constants (0):
locals (0):
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}
/// `return` without values: `RETURN0`, turned into `RETURN` by the
/// final pass because the main function has hidden varargs.
#[test]
fn return_nothing() {
    assert_listing(
        "return",
        "
main <stdin:0,0> (3 instructions)
0+ params, 2 slots, 1 upvalue, 0 locals, 0 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tRETURN   \t0 1 1\t; 0 out
\t3\t[1]\tRETURN   \t0 1 1\t; 0 out
constants (0):
locals (0):
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

/// A single value is returned from the register it was loaded into.
#[test]
fn return_one_literal() {
    assert_listing(
        "return 1",
        "
main <stdin:0,0> (4 instructions)
0+ params, 2 slots, 1 upvalue, 0 locals, 0 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tLOADI    \t0 1
\t3\t[1]\tRETURN   \t0 2 1\t; 1 out
\t4\t[1]\tRETURN   \t0 1 1\t; 0 out
constants (0):
locals (0):
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

/// Every kind of literal. Integers and integral floats that fit `sBx` use
/// `LOADI`/`LOADF`, others go to the constants.
#[test]
fn return_literals() {
    assert_listing(
        "return nil, true, false, 0, 65536, 65537, 2.5, 3.0, 65536.0, 65537.0, \"s\", 1e100, 0.0, 9007199254740993",
        "
main <stdin:0,0> (17 instructions)
0+ params, 14 slots, 1 upvalue, 0 locals, 6 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tLOADNIL  \t0 0\t; 1 out
\t3\t[1]\tLOADTRUE \t1
\t4\t[1]\tLOADFALSE\t2
\t5\t[1]\tLOADI    \t3 0
\t6\t[1]\tLOADI    \t4 65536
\t7\t[1]\tLOADK    \t5 0\t; 65537
\t8\t[1]\tLOADK    \t6 1\t; 2.5
\t9\t[1]\tLOADF    \t7 3
\t10\t[1]\tLOADF    \t8 65536
\t11\t[1]\tLOADK    \t9 2\t; 65537.0
\t12\t[1]\tLOADK    \t10 3\t; \"s\"
\t13\t[1]\tLOADK    \t11 4\t; 1e+100
\t14\t[1]\tLOADF    \t12 0
\t15\t[1]\tLOADK    \t13 5\t; 9007199254740993
\t16\t[1]\tRETURN   \t0 15 1\t; 14 out
\t17\t[1]\tRETURN   \t0 1 1\t; 0 out
constants (6):
\t0\tI\t65537
\t1\tF\t2.5
\t2\tF\t65537.0
\t3\tS\t\"s\"
\t4\tF\t1e+100
\t5\tI\t9007199254740993
locals (0):
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

/// Equal constants share an entry, but an integer and a float with the same
/// value do not.
#[test]
fn constants_are_reused() {
    assert_listing(
        "return 100000, 100000, 100000.0, 100000.0, 100000.5, 100000.5, \"x\", \"x\"",
        "
main <stdin:0,0> (11 instructions)
0+ params, 8 slots, 1 upvalue, 0 locals, 4 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tLOADK    \t0 0\t; 100000
\t3\t[1]\tLOADK    \t1 0\t; 100000
\t4\t[1]\tLOADK    \t2 1\t; 100000.0
\t5\t[1]\tLOADK    \t3 1\t; 100000.0
\t6\t[1]\tLOADK    \t4 2\t; 100000.5
\t7\t[1]\tLOADK    \t5 2\t; 100000.5
\t8\t[1]\tLOADK    \t6 3\t; \"x\"
\t9\t[1]\tLOADK    \t7 3\t; \"x\"
\t10\t[1]\tRETURN   \t0 9 1\t; 8 out
\t11\t[1]\tRETURN   \t0 1 1\t; 0 out
constants (4):
\t0\tI\t100000
\t1\tF\t100000.0
\t2\tF\t100000.5
\t3\tS\t\"x\"
locals (0):
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

/// Strings are printed with C escapes.
#[test]
fn string_escapes_in_constants() {
    assert_listing(
        "return \"a\\\"b\\\\c\\n\\0\\255\"",
        "
main <stdin:0,0> (4 instructions)
0+ params, 2 slots, 1 upvalue, 0 locals, 1 constant, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tLOADK    \t0 0\t; \"a\\\"b\\\\c\\n\\000\\255\"
\t3\t[1]\tRETURN   \t0 2 1\t; 1 out
\t4\t[1]\tRETURN   \t0 1 1\t; 0 out
constants (1):
\t0\tS\t\"a\\\"b\\\\c\\n\\000\\255\"
locals (0):
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

/// Consecutive `LOADNIL`s are merged.
#[test]
fn local_without_values() {
    assert_listing(
        "local a\nlocal b, c\nlocal d",
        "
main <stdin:0,0> (3 instructions)
0+ params, 4 slots, 1 upvalue, 4 locals, 0 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tLOADNIL  \t0 3\t; 4 out
\t3\t[3]\tRETURN   \t4 1 1\t; 0 out
constants (0):
locals (4):
\t0\ta\t3\t4
\t1\tb\t3\t4
\t2\tc\t3\t4
\t3\td\t3\t4
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

#[test]
fn local_with_values() {
    assert_listing(
        "local a = 1\nlocal b, c = 2\nlocal d, e = 3, 4, 5\nlocal f = nil",
        "
main <stdin:0,0> (9 instructions)
0+ params, 6 slots, 1 upvalue, 6 locals, 0 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tLOADI    \t0 1
\t3\t[2]\tLOADI    \t1 2
\t4\t[2]\tLOADNIL  \t2 0\t; 1 out
\t5\t[3]\tLOADI    \t3 3
\t6\t[3]\tLOADI    \t4 4
\t7\t[3]\tLOADI    \t5 5
\t8\t[4]\tLOADNIL  \t5 0\t; 1 out
\t9\t[4]\tRETURN   \t6 1 1\t; 0 out
constants (0):
locals (6):
\t0\ta\t3\t10
\t1\tb\t5\t10
\t2\tc\t5\t10
\t3\td\t8\t10
\t4\te\t8\t10
\t5\tf\t9\t10
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

/// `...` provides the missing values; a final `...` is cut to one value.
#[test]
fn local_vararg() {
    assert_listing(
        "local a, b, c = ...\nlocal d = ...\nlocal e, f = 1, ...",
        "
main <stdin:0,0> (6 instructions)
0+ params, 6 slots, 1 upvalue, 6 locals, 0 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tVARARG   \t0 0 4\t; 3 out
\t3\t[2]\tVARARG   \t3 0 2\t; 1 out
\t4\t[3]\tLOADI    \t4 1
\t5\t[3]\tVARARG   \t5 0 2\t; 1 out
\t6\t[3]\tRETURN   \t6 1 1\t; 0 out
constants (0):
locals (6):
\t0\ta\t3\t7
\t1\tb\t3\t7
\t2\tc\t3\t7
\t3\td\t4\t7
\t4\te\t6\t7
\t5\tf\t6\t7
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

#[test]
fn return_vararg() {
    assert_listing(
        "return ...",
        "
main <stdin:0,0> (4 instructions)
0+ params, 2 slots, 1 upvalue, 0 locals, 0 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tVARARG   \t0 0 0\t; all out
\t3\t[1]\tRETURN   \t0 0 1\t; all out
\t4\t[1]\tRETURN   \t0 1 1\t; 0 out
constants (0):
locals (0):
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

#[test]
fn return_values_and_vararg() {
    assert_listing(
        "return 1, x, ...",
        "
main <stdin:0,0> (6 instructions)
0+ params, 3 slots, 1 upvalue, 0 locals, 1 constant, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tLOADI    \t0 1
\t3\t[1]\tGETTABUP \t1 0 0\t; _ENV \"x\"
\t4\t[1]\tVARARG   \t2 0 0\t; all out
\t5\t[1]\tRETURN   \t0 0 1\t; all out
\t6\t[1]\tRETURN   \t0 1 1\t; 0 out
constants (1):
\t0\tS\t\"x\"
locals (0):
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

/// A single local is returned in place; several values are moved to the
/// top of the stack.
#[test]
fn return_locals() {
    assert_listing(
        "local a, b = 1, 2\nreturn a",
        "
main <stdin:0,0> (5 instructions)
0+ params, 2 slots, 1 upvalue, 2 locals, 0 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tLOADI    \t0 1
\t3\t[1]\tLOADI    \t1 2
\t4\t[2]\tRETURN   \t0 2 1\t; 1 out
\t5\t[2]\tRETURN   \t2 1 1\t; 0 out
constants (0):
locals (2):
\t0\ta\t4\t6
\t1\tb\t4\t6
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

#[test]
fn return_several_locals() {
    assert_listing(
        "local a, b = 1, 2\nreturn b, a",
        "
main <stdin:0,0> (7 instructions)
0+ params, 4 slots, 1 upvalue, 2 locals, 0 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tLOADI    \t0 1
\t3\t[1]\tLOADI    \t1 2
\t4\t[2]\tMOVE     \t2 1
\t5\t[2]\tMOVE     \t3 0
\t6\t[2]\tRETURN   \t2 3 1\t; 2 out
\t7\t[2]\tRETURN   \t2 1 1\t; 0 out
constants (0):
locals (2):
\t0\ta\t4\t8
\t1\tb\t4\t8
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

/// Globals are fields of the upvalue `_ENV`.
#[test]
fn globals() {
    assert_listing(
        "local a = x\nreturn y, a, x",
        "
main <stdin:0,0> (7 instructions)
0+ params, 4 slots, 1 upvalue, 1 local, 2 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tGETTABUP \t0 0 0\t; _ENV \"x\"
\t3\t[2]\tGETTABUP \t1 0 1\t; _ENV \"y\"
\t4\t[2]\tMOVE     \t2 0
\t5\t[2]\tGETTABUP \t3 0 0\t; _ENV \"x\"
\t6\t[2]\tRETURN   \t1 4 1\t; 3 out
\t7\t[2]\tRETURN   \t1 1 1\t; 0 out
constants (2):
\t0\tS\t\"x\"
\t1\tS\t\"y\"
locals (1):
\t0\ta\t3\t8
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

/// With a local `_ENV`, globals are fields of a register.
#[test]
fn local_env() {
    assert_listing(
        "local _ENV = 1\nreturn x, y",
        "
main <stdin:0,0> (6 instructions)
0+ params, 3 slots, 1 upvalue, 1 local, 2 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tLOADI    \t0 1
\t3\t[2]\tGETFIELD \t1 0 0\t; \"x\"
\t4\t[2]\tGETFIELD \t2 0 1\t; \"y\"
\t5\t[2]\tRETURN   \t1 3 1\t; 2 out
\t6\t[2]\tRETURN   \t1 1 1\t; 0 out
constants (2):
\t0\tS\t\"x\"
\t1\tS\t\"y\"
locals (1):
\t0\t_ENV\t3\t7
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

/// A global whose name is not a short string (over 40 bytes) cannot be a
/// constant operand of `GETTABUP`.
#[test]
fn long_global_name() {
    assert_listing(
        "return abcdefghijabcdefghijabcdefghijabcdefghijk",
        "
main <stdin:0,0> (6 instructions)
0+ params, 2 slots, 1 upvalue, 0 locals, 1 constant, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tGETUPVAL \t0 0\t; _ENV
\t3\t[1]\tLOADK    \t1 0\t; \"abcdefghijabcdefghijabcdefghijabcdefghijk\"
\t4\t[1]\tGETTABLE \t0 0 1
\t5\t[1]\tRETURN   \t0 2 1\t; 1 out
\t6\t[1]\tRETURN   \t0 1 1\t; 0 out
constants (1):
\t0\tS\t\"abcdefghijabcdefghijabcdefghijabcdefghijk\"
locals (0):
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

#[test]
fn fields_and_indexes() {
    assert_listing(
        "local t\nreturn t.a, t[1], t[\"b\"], t[x], t[1.5], t[300], t.a.b, x.y[2]",
        "
main <stdin:0,0> (18 instructions)
0+ params, 9 slots, 1 upvalue, 1 local, 5 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tLOADNIL  \t0 0\t; 1 out
\t3\t[2]\tGETFIELD \t1 0 0\t; \"a\"
\t4\t[2]\tGETI     \t2 0 1
\t5\t[2]\tGETFIELD \t3 0 1\t; \"b\"
\t6\t[2]\tGETTABUP \t4 0 2\t; _ENV \"x\"
\t7\t[2]\tGETTABLE \t4 0 4
\t8\t[2]\tLOADK    \t5 3\t; 1.5
\t9\t[2]\tGETTABLE \t5 0 5
\t10\t[2]\tLOADI    \t6 300
\t11\t[2]\tGETTABLE \t6 0 6
\t12\t[2]\tGETFIELD \t7 0 0\t; \"a\"
\t13\t[2]\tGETFIELD \t7 7 1\t; \"b\"
\t14\t[2]\tGETTABUP \t8 0 2\t; _ENV \"x\"
\t15\t[2]\tGETFIELD \t8 8 4\t; \"y\"
\t16\t[2]\tGETI     \t8 8 2
\t17\t[2]\tRETURN   \t1 9 1\t; 8 out
\t18\t[2]\tRETURN   \t1 1 1\t; 0 out
constants (5):
\t0\tS\t\"a\"
\t1\tS\t\"b\"
\t2\tS\t\"x\"
\t3\tF\t1.5
\t4\tS\t\"y\"
locals (1):
\t0\tt\t3\t19
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

/// Parentheses cut `...` to one value.
#[test]
fn parentheses() {
    assert_listing(
        "local a = (x)\nreturn (...)",
        "
main <stdin:0,0> (5 instructions)
0+ params, 2 slots, 1 upvalue, 1 local, 1 constant, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tGETTABUP \t0 0 0\t; _ENV \"x\"
\t3\t[2]\tVARARG   \t1 0 2\t; 1 out
\t4\t[2]\tRETURN   \t1 2 1\t; 1 out
\t5\t[2]\tRETURN   \t1 1 1\t; 0 out
constants (1):
\t0\tS\t\"x\"
locals (1):
\t0\ta\t3\t6
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

/// A block frees its registers and ends the scope of its locals.
#[test]
fn do_blocks() {
    assert_listing(
        "do local a = 1 end\nlocal b = 2\ndo local c, d end",
        "
main <stdin:0,0> (5 instructions)
0+ params, 3 slots, 1 upvalue, 4 locals, 0 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tLOADI    \t0 1
\t3\t[2]\tLOADI    \t0 2
\t4\t[3]\tLOADNIL  \t1 1\t; 2 out
\t5\t[3]\tRETURN   \t1 1 1\t; 0 out
constants (0):
locals (4):
\t0\ta\t3\t3
\t1\tb\t4\t6
\t2\tc\t5\t5
\t3\td\t5\t5
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

/// Each instruction gets the line of the last token read before it.
#[test]
fn lines_follow_tokens() {
    assert_listing(
        "local a,\n  b =\n  1\n  ,\n  x\nreturn\n  a,\n  b\n  ,\n  y\n  ,\n  ...",
        "
main <stdin:0,0> (9 instructions)
0+ params, 6 slots, 1 upvalue, 2 locals, 2 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[4]\tLOADI    \t0 1
\t3\t[5]\tGETTABUP \t1 0 0\t; _ENV \"x\"
\t4\t[7]\tMOVE     \t2 0
\t5\t[9]\tMOVE     \t3 1
\t6\t[11]\tGETTABUP \t4 0 1\t; _ENV \"y\"
\t7\t[11]\tVARARG   \t5 0 0\t; all out
\t8\t[12]\tRETURN   \t2 0 1\t; all out
\t9\t[12]\tRETURN   \t2 1 1\t; 0 out
constants (2):
\t0\tS\t\"x\"
\t1\tS\t\"y\"
locals (2):
\t0\ta\t4\t10
\t1\tb\t4\t10
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

/// The final return gets the line of the last token.
#[test]
fn chunk_end_line() {
    assert_listing(
        "local a = 1\n\n\n",
        "
main <stdin:0,0> (3 instructions)
0+ params, 2 slots, 1 upvalue, 1 local, 0 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tLOADI    \t0 1
\t3\t[1]\tRETURN   \t1 1 1\t; 0 out
constants (0):
locals (1):
\t0\ta\t3\t4
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

/// Upvalues through any number of functions (needs `local function`, #32).
#[test]
fn upvalues_across_levels() {
    assert_listing(
        "local a\nlocal function f()\n  local b\n  return function() return a, b, c end\nend",
        "
main <stdin:0,0> (4 instructions)
0+ params, 2 slots, 1 upvalue, 2 locals, 0 constants, 1 function
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tLOADNIL  \t0 0\t; 1 out
\t3\t[5]\tCLOSURE  \t1 0
\t4\t[5]\tRETURN   \t2 1 1k\t; 0 out
constants (0):
locals (2):
\t0\ta\t3\t5
\t1\tf\t4\t5
upvalues (1):
\t0\t_ENV\t1\t0

function <stdin:2,5> (4 instructions)
0 params, 2 slots, 2 upvalues, 1 local, 0 constants, 1 function
\t1\t[3]\tLOADNIL  \t0 0\t; 1 out
\t2\t[4]\tCLOSURE  \t1 0
\t3\t[4]\tRETURN   \t1 2 0k\t; 1 out
\t4\t[5]\tRETURN   \t1 1 0k\t; 0 out
constants (0):
locals (1):
\t0\tb\t2\t5
upvalues (2):
\t0\ta\t1\t0
\t1\t_ENV\t0\t0

function <stdin:4,4> (5 instructions)
0 params, 3 slots, 3 upvalues, 0 locals, 1 constant, 0 functions
\t1\t[4]\tGETUPVAL \t0 0\t; a
\t2\t[4]\tGETUPVAL \t1 1\t; b
\t3\t[4]\tGETTABUP \t2 2 0\t; _ENV \"c\"
\t4\t[4]\tRETURN   \t0 4 0\t; 3 out
\t5\t[4]\tRETURN0  \t
constants (1):
\t0\tS\t\"c\"
locals (0):
upvalues (3):
\t0\ta\t0\t0
\t1\tb\t1\t0
\t2\t_ENV\t0\t1
",
    );
}

/// The anonymous vararg parameter is the local `(vararg table)`; a named
/// one used as a value needs a real vararg table (needs `local function`,
/// #32).
#[test]
fn vararg_parameters() {
    assert_listing(
        "local function f(a, ...) return ... end\nlocal function g(...t) return t end\nlocal function h(...t) return t[1] end",
        "
main <stdin:0,0> (5 instructions)
0+ params, 3 slots, 1 upvalue, 3 locals, 0 constants, 3 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tCLOSURE  \t0 0
\t3\t[2]\tCLOSURE  \t1 1
\t4\t[3]\tCLOSURE  \t2 2
\t5\t[3]\tRETURN   \t3 1 1\t; 0 out
constants (0):
locals (3):
\t0\tf\t3\t6
\t1\tg\t4\t6
\t2\th\t5\t6
upvalues (1):
\t0\t_ENV\t1\t0

function <stdin:1,1> (4 instructions)
1+ param, 3 slots, 0 upvalues, 2 locals, 0 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tVARARG   \t2 1 0\t; all out
\t3\t[1]\tRETURN   \t2 0 2\t; all out
\t4\t[1]\tRETURN   \t2 1 2\t; 0 out
constants (0):
locals (2):
\t0\ta\t1\t5
\t1\t(vararg table)\t2\t5
upvalues (0):

function <stdin:2,2> (3 instructions)
0+ params, 2 slots, 0 upvalues, 1 local, 0 constants, 0 functions
\t1\t[2]\tVARARGPREP\t0
\t2\t[2]\tRETURN1  \t0
\t3\t[2]\tRETURN0  \t
constants (0):
locals (1):
\t0\tt\t2\t4
upvalues (0):

function <stdin:3,3> (5 instructions)
0+ params, 2 slots, 0 upvalues, 1 local, 0 constants, 0 functions
\t1\t[3]\tVARARGPREP\t0
\t2\t[3]\tLOADI    \t1 1
\t3\t[3]\tGETVARG  \t1 0 1
\t4\t[3]\tRETURN   \t1 2 1\t; 1 out
\t5\t[3]\tRETURN   \t1 1 1\t; 0 out
constants (0):
locals (1):
\t0\tt\t2\t6
upvalues (0):
",
    );
}

/// `VARARGPREP` gets the line of `...` (needs `local function`, #32).
#[test]
fn vararg_parameter_lines() {
    assert_listing(
        "local function f(a,\n  ...)\nend",
        "
main <stdin:0,0> (3 instructions)
0+ params, 2 slots, 1 upvalue, 1 local, 0 constants, 1 function
\t1\t[1]\tVARARGPREP\t0
\t2\t[3]\tCLOSURE  \t0 0
\t3\t[3]\tRETURN   \t1 1 1\t; 0 out
constants (0):
locals (1):
\t0\tf\t3\t4
upvalues (1):
\t0\t_ENV\t1\t0

function <stdin:1,3> (2 instructions)
1+ param, 2 slots, 0 upvalues, 2 locals, 0 constants, 0 functions
\t1\t[2]\tVARARGPREP\t0
\t2\t[3]\tRETURN   \t2 1 2\t; 0 out
constants (0):
locals (2):
\t0\ta\t1\t3
\t1\t(vararg table)\t2\t3
upvalues (0):
",
    );
}

// ---------------------------------------------------------------------------
// The prototype

#[test]
fn main_prototype() {
    let block = parse(Lexer::new(b"local a, b = ...\nreturn a", CHUNK)).unwrap();
    let main = compile(&block, CHUNK).unwrap();
    assert_eq!(main.source.as_deref(), Some(CHUNK));
    assert_eq!((main.linedefined, main.lastlinedefined), (0, 0));
    assert_eq!(main.numparams, 0);
    assert_eq!(main.flag, crate::compile::proto::PF_VAHID);
    assert!(main.is_vararg());
    assert_eq!(main.maxstacksize, 2);
    assert_eq!(main.code.len(), main.lineinfo.len());
    let lines: Vec<_> = (0..main.code.len())
        .filter_map(|pc| main.line(pc))
        .collect();
    assert_eq!(lines, [1, 1, 2, 2]);
    assert_eq!(main.lineinfo, [1, 0, 1, 0]);
    assert!(main.abslineinfo.is_empty());
    let names: Vec<&[u8]> = main.locvars.iter().map(|v| &*v.name).collect();
    assert_eq!(names, [b"a", b"b"]);
    assert_eq!(main.upvalues.len(), 1);
    assert!(main.upvalues[0].instack && main.upvalues[0].idx == 0);
}

// ---------------------------------------------------------------------------
// Errors

/// `luac5.5`: `stdin:1: too many local variables (limit is 200) in main
/// function near <eof>`. The parser reports it; the compiler keeps the same
/// check as a backstop for what the parser cannot count (see
/// [`parse`](crate::parse)).
#[test]
fn too_many_local_variables() {
    let names: Vec<String> = (0..200).map(|i| alloc::format!("a{i}")).collect();
    let src = alloc::format!("local {}", names.join(", "));
    let _ = listing_ok(&src);
    assert_eq!(
        pipeline_err(&alloc::format!("{src}, z")),
        "stdin:1: too many local variables (limit is 200) in main function near <eof>"
    );
    // Locals of finished blocks do not count.
    let blocks = alloc::format!("do {src} end do {src} end");
    let _ = listing_ok(&blocks);
}

/// `luac5.5`: `stdin:1: too many registers (limit is 255) in main function
/// near '256'` and `stdin:2: too many returns (limit is 255) in main
/// function near <eof>`.
#[test]
fn too_many_registers_and_returns() {
    let values = |n: usize| -> String {
        let v: Vec<String> = (0..n).map(|i| alloc::format!("{i}")).collect();
        v.join(", ")
    };
    let _ = listing_ok(&alloc::format!("return {}", values(254)));
    assert_eq!(
        compile_err(&alloc::format!("return {}", values(255))),
        "stdin:1: too many returns (limit is 255) in main function"
    );
    assert_eq!(
        compile_err(&alloc::format!("return {}", values(256))),
        "stdin:1: too many registers (limit is 255) in main function"
    );
    assert_eq!(
        compile_err(&alloc::format!("local x = {}", values(256))),
        "stdin:1: too many registers (limit is 255) in main function"
    );
}

// ---------------------------------------------------------------------------
// Read-only variables
//
// Assignments are #32 and attributes #33, so these tests set up the
// variables directly.

/// The message of `check_readonly` for `e`, or `None` if it may be
/// assigned.
fn readonly_error<'a>(c: &mut Compiler<'a>, mut e: ExpDesc<'a>) -> Option<String> {
    c.check_readonly(&mut e)
        .err()
        .map(|err| String::from_utf8_lossy(err.message()).into_owned())
}

#[test]
fn check_readonly_for_every_kind() {
    let mut c = Compiler::new(CHUNK);
    c.open_func(0);
    let names: [&'static [u8]; 5] = [b"r", b"k", b"v", b"c", b"t"];
    let kinds = [
        VarKind::Reg,
        VarKind::Const,
        VarKind::VaVar,
        VarKind::ToClose,
        VarKind::CompileTimeConst,
    ];
    for (name, kind) in names.into_iter().zip(kinds) {
        c.new_varkind(Some(name), kind).unwrap();
    }
    c.adjustlocalvars(5).unwrap();
    let local = |vidx: u32| ExpDesc::new(ExpKind::Local { ridx: vidx, vidx });
    let msg = |name: &str| {
        Some(alloc::format!(
            "stdin:1: attempt to assign to const variable '{name}'"
        ))
    };
    assert_eq!(readonly_error(&mut c, local(0)), None);
    assert_eq!(readonly_error(&mut c, local(1)), msg("k"));
    assert_eq!(
        readonly_error(&mut c, ExpDesc::new(ExpKind::VargVar { ridx: 2, vidx: 2 })),
        msg("v")
    );
    assert_eq!(readonly_error(&mut c, local(3)), msg("c"));
    assert_eq!(
        readonly_error(&mut c, ExpDesc::new(ExpKind::Const(4))),
        msg("t")
    );

    // Upvalues keep the kind of their variable.
    c.fs_mut().f.upvalues.push(UpvalDesc {
        name: Some(Rc::from(&b"_ENV"[..])),
        instack: true,
        idx: 0,
        kind: VarKind::Reg,
    });
    c.fs_mut().f.upvalues.push(UpvalDesc {
        name: Some(Rc::from(&b"u"[..])),
        instack: true,
        idx: 0,
        kind: VarKind::Const,
    });
    assert_eq!(
        readonly_error(&mut c, ExpDesc::new(ExpKind::Upval(0))),
        None
    );
    assert_eq!(
        readonly_error(&mut c, ExpDesc::new(ExpKind::Upval(1))),
        msg("u")
    );

    // Globals are read-only when marked so; an integer index never is.
    let k = c.string_k(b"g").unwrap() as i32;
    let ind = |ro| Ind {
        t: 0,
        idx: 0,
        ro,
        keystr: k,
    };
    assert_eq!(
        readonly_error(&mut c, ExpDesc::new(ExpKind::IndexUp(ind(false)))),
        None
    );
    assert_eq!(
        readonly_error(&mut c, ExpDesc::new(ExpKind::IndexUp(ind(true)))),
        msg("g")
    );
    assert_eq!(
        readonly_error(&mut c, ExpDesc::new(ExpKind::IndexStr(ind(true)))),
        msg("g")
    );
    assert_eq!(
        readonly_error(&mut c, ExpDesc::new(ExpKind::Indexed(ind(true)))),
        msg("g")
    );
    assert_eq!(
        readonly_error(&mut c, ExpDesc::new(ExpKind::IndexI(ind(false)))),
        None
    );

    // An assignment to an index of the vararg parameter needs a real
    // vararg table.
    let mut e = ExpDesc::new(ExpKind::VargInd(ind(false)));
    c.check_readonly(&mut e).unwrap();
    assert_eq!(e.k, ExpKind::Indexed(ind(false)));
    assert_ne!(c.fs().f.flag & crate::compile::proto::PF_VATAB, 0);
}
