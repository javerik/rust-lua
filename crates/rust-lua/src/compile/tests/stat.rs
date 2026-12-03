//! Statement and goto tests (#32). Golden listings were generated with
//! Lua 5.5.1 `luac5.5 -l -l -p -`; see the parent module for normalization.
//! Tests requiring sibling tasks retain their reference expectations.

use super::{assert_listing, compile_err};

#[test]
fn assign_globals() {
    assert_listing(
        "x = 1; y = x; x, y = y, x",
        "
main <stdin:0,0> (9 instructions)
0+ params, 2 slots, 1 upvalue, 0 locals, 3 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tSETTABUP \t0 0 1k\t; _ENV \"x\" 1
\t3\t[1]\tGETTABUP \t0 0 0\t; _ENV \"x\"
\t4\t[1]\tSETTABUP \t0 2 0\t; _ENV \"y\"
\t5\t[1]\tGETTABUP \t0 0 2\t; _ENV \"y\"
\t6\t[1]\tGETTABUP \t1 0 0\t; _ENV \"x\"
\t7\t[1]\tSETTABUP \t0 2 1\t; _ENV \"y\"
\t8\t[1]\tSETTABUP \t0 0 0\t; _ENV \"x\"
\t9\t[1]\tRETURN   \t0 1 1\t; 0 out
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
fn assign_locals() {
    assert_listing(
        "local a,b; a = 1; b = a; a,b = b,a; return a,b",
        "
main <stdin:0,0> (11 instructions)
0+ params, 4 slots, 1 upvalue, 2 locals, 0 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tLOADNIL  \t0 1\t; 2 out
\t3\t[1]\tLOADI    \t0 1
\t4\t[1]\tMOVE     \t1 0
\t5\t[1]\tMOVE     \t2 1
\t6\t[1]\tMOVE     \t1 0
\t7\t[1]\tMOVE     \t0 2
\t8\t[1]\tMOVE     \t2 0
\t9\t[1]\tMOVE     \t3 1
\t10\t[1]\tRETURN   \t2 3 1\t; 2 out
\t11\t[1]\tRETURN   \t2 1 1\t; 0 out
constants (0):
locals (2):
\t0\ta\t3\t12
\t1\tb\t3\t12
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

#[test]
fn assign_adjust() {
    assert_listing(
        "local a,b,c; a,b,c = 1; a,b = 1,2,3; a,b,c = ...; a = 1,...; return a,b,c",
        "
main <stdin:0,0> (24 instructions)
0+ params, 6 slots, 1 upvalue, 3 locals, 0 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tLOADNIL  \t0 2\t; 3 out
\t3\t[1]\tLOADI    \t3 1
\t4\t[1]\tLOADNIL  \t4 1\t; 2 out
\t5\t[1]\tMOVE     \t2 5
\t6\t[1]\tMOVE     \t1 4
\t7\t[1]\tMOVE     \t0 3
\t8\t[1]\tLOADI    \t3 1
\t9\t[1]\tLOADI    \t4 2
\t10\t[1]\tLOADI    \t5 3
\t11\t[1]\tMOVE     \t1 4
\t12\t[1]\tMOVE     \t0 3
\t13\t[1]\tVARARG   \t3 0 4\t; 3 out
\t14\t[1]\tMOVE     \t2 5
\t15\t[1]\tMOVE     \t1 4
\t16\t[1]\tMOVE     \t0 3
\t17\t[1]\tLOADI    \t3 1
\t18\t[1]\tVARARG   \t4 0 1\t; 0 out
\t19\t[1]\tMOVE     \t0 3
\t20\t[1]\tMOVE     \t3 0
\t21\t[1]\tMOVE     \t4 1
\t22\t[1]\tMOVE     \t5 2
\t23\t[1]\tRETURN   \t3 4 1\t; 3 out
\t24\t[1]\tRETURN   \t3 1 1\t; 0 out
constants (0):
locals (3):
\t0\ta\t3\t25
\t1\tb\t3\t25
\t2\tc\t3\t25
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

#[test]
fn assign_index_conflict() {
    assert_listing(
        "local t,i; t[i], i = 1,2; return t,i",
        "
main <stdin:0,0> (10 instructions)
0+ params, 4 slots, 1 upvalue, 2 locals, 0 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tLOADNIL  \t0 1\t; 2 out
\t3\t[1]\tMOVE     \t2 1
\t4\t[1]\tLOADI    \t3 1
\t5\t[1]\tLOADI    \t1 2
\t6\t[1]\tSETTABLE \t0 2 3
\t7\t[1]\tMOVE     \t2 0
\t8\t[1]\tMOVE     \t3 1
\t9\t[1]\tRETURN   \t2 3 1\t; 2 out
\t10\t[1]\tRETURN   \t2 1 1\t; 0 out
constants (0):
locals (2):
\t0\tt\t3\t11
\t1\ti\t3\t11
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

#[test]
fn assign_table_conflict() {
    assert_listing(
        "local t,i; t[i], t = 1,2; return t,i",
        "
main <stdin:0,0> (10 instructions)
0+ params, 4 slots, 1 upvalue, 2 locals, 0 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tLOADNIL  \t0 1\t; 2 out
\t3\t[1]\tMOVE     \t2 0
\t4\t[1]\tLOADI    \t3 1
\t5\t[1]\tLOADI    \t0 2
\t6\t[1]\tSETTABLE \t2 1 3
\t7\t[1]\tMOVE     \t2 0
\t8\t[1]\tMOVE     \t3 1
\t9\t[1]\tRETURN   \t2 3 1\t; 2 out
\t10\t[1]\tRETURN   \t2 1 1\t; 0 out
constants (0):
locals (2):
\t0\tt\t3\t11
\t1\ti\t3\t11
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

#[test]
fn assign_both_conflicts() {
    assert_listing(
        "local t,i; t[i], t, i = 1,2,3; return t,i",
        "
main <stdin:0,0> (13 instructions)
0+ params, 6 slots, 1 upvalue, 2 locals, 0 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tLOADNIL  \t0 1\t; 2 out
\t3\t[1]\tMOVE     \t2 0
\t4\t[1]\tMOVE     \t3 1
\t5\t[1]\tLOADI    \t4 1
\t6\t[1]\tLOADI    \t5 2
\t7\t[1]\tLOADI    \t1 3
\t8\t[1]\tMOVE     \t0 5
\t9\t[1]\tSETTABLE \t2 3 4
\t10\t[1]\tMOVE     \t2 0
\t11\t[1]\tMOVE     \t3 1
\t12\t[1]\tRETURN   \t2 3 1\t; 2 out
\t13\t[1]\tRETURN   \t2 1 1\t; 0 out
constants (0):
locals (2):
\t0\tt\t3\t14
\t1\ti\t3\t14
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

#[test]
fn assign_repeated_conflict() {
    assert_listing(
        "local t; t[t], t = 1,2",
        "
main <stdin:0,0> (7 instructions)
0+ params, 3 slots, 1 upvalue, 1 local, 0 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tLOADNIL  \t0 0\t; 1 out
\t3\t[1]\tMOVE     \t1 0
\t4\t[1]\tLOADI    \t2 1
\t5\t[1]\tLOADI    \t0 2
\t6\t[1]\tSETTABLE \t1 1 2
\t7\t[1]\tRETURN   \t1 1 1\t; 0 out
constants (0):
locals (1):
\t0\tt\t3\t8
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

#[test]
fn assign_field_conflict() {
    assert_listing(
        "local t; t.x, t[1], t = 1,2,3",
        "
main <stdin:0,0> (9 instructions)
0+ params, 4 slots, 1 upvalue, 1 local, 1 constant, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tLOADNIL  \t0 0\t; 1 out
\t3\t[1]\tMOVE     \t1 0
\t4\t[1]\tLOADI    \t2 1
\t5\t[1]\tLOADI    \t3 2
\t6\t[1]\tLOADI    \t0 3
\t7\t[1]\tSETI     \t1 1 3
\t8\t[1]\tSETFIELD \t1 0 2\t; \"x\"
\t9\t[1]\tRETURN   \t1 1 1\t; 0 out
constants (1):
\t0\tS\t\"x\"
locals (1):
\t0\tt\t3\t10
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

#[test]
fn assign_env_conflict() {
    assert_listing(
        "x, _ENV = 1, 2",
        "
main <stdin:0,0> (7 instructions)
0+ params, 3 slots, 1 upvalue, 0 locals, 1 constant, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tGETUPVAL \t0 0\t; _ENV
\t3\t[1]\tLOADI    \t1 1
\t4\t[1]\tLOADI    \t2 2
\t5\t[1]\tSETUPVAL \t2 0\t; _ENV
\t6\t[1]\tSETFIELD \t0 0 1\t; \"x\"
\t7\t[1]\tRETURN   \t0 1 1\t; 0 out
constants (1):
\t0\tS\t\"x\"
locals (0):
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

#[test]
fn assign_repeated_targets() {
    assert_listing(
        "local a; a,a,a = 1,2,3; return a",
        "
main <stdin:0,0> (9 instructions)
0+ params, 3 slots, 1 upvalue, 1 local, 0 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tLOADNIL  \t0 0\t; 1 out
\t3\t[1]\tLOADI    \t1 1
\t4\t[1]\tLOADI    \t2 2
\t5\t[1]\tLOADI    \t0 3
\t6\t[1]\tMOVE     \t0 2
\t7\t[1]\tMOVE     \t0 1
\t8\t[1]\tRETURN   \t0 2 1\t; 1 out
\t9\t[1]\tRETURN   \t1 1 1\t; 0 out
constants (0):
locals (1):
\t0\ta\t3\t10
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

#[test]
fn assign_multiline() {
    assert_listing(
        "local t,i
t
[
i
],
i
=
1,
2
return t,i",
        "
main <stdin:0,0> (10 instructions)
0+ params, 4 slots, 1 upvalue, 2 locals, 0 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tLOADNIL  \t0 1\t; 2 out
\t3\t[6]\tMOVE     \t2 1
\t4\t[8]\tLOADI    \t3 1
\t5\t[9]\tLOADI    \t1 2
\t6\t[9]\tSETTABLE \t0 2 3
\t7\t[10]\tMOVE     \t2 0
\t8\t[10]\tMOVE     \t3 1
\t9\t[10]\tRETURN   \t2 3 1\t; 2 out
\t10\t[10]\tRETURN   \t2 1 1\t; 0 out
constants (0):
locals (2):
\t0\tt\t3\t11
\t1\ti\t3\t11
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

#[test]
fn if_clauses() {
    assert_listing(
        "local a,b; if a then b = 1 elseif b then b = 2 else b = 3 end; return b",
        "
main <stdin:0,0> (13 instructions)
0+ params, 2 slots, 1 upvalue, 2 locals, 0 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tLOADNIL  \t0 1\t; 2 out
\t3\t[1]\tTEST     \t0 0
\t4\t[1]\tJMP      \t2\t; to 7
\t5\t[1]\tLOADI    \t1 1
\t6\t[1]\tJMP      \t5\t; to 12
\t7\t[1]\tTEST     \t1 0
\t8\t[1]\tJMP      \t2\t; to 11
\t9\t[1]\tLOADI    \t1 2
\t10\t[1]\tJMP      \t1\t; to 12
\t11\t[1]\tLOADI    \t1 3
\t12\t[1]\tRETURN   \t1 2 1\t; 1 out
\t13\t[1]\tRETURN   \t2 1 1\t; 0 out
constants (0):
locals (2):
\t0\ta\t3\t14
\t1\tb\t3\t14
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

#[test]
fn if_literals() {
    assert_listing(
        "if false then x = 1 elseif nil then x = 2 elseif true then x = 3 end",
        "
main <stdin:0,0> (13 instructions)
0+ params, 2 slots, 1 upvalue, 0 locals, 4 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tLOADFALSE\t0
\t3\t[1]\tTEST     \t0 0
\t4\t[1]\tJMP      \t2\t; to 7
\t5\t[1]\tSETTABUP \t0 0 1k\t; _ENV \"x\" 1
\t6\t[1]\tJMP      \t6\t; to 13
\t7\t[1]\tLOADFALSE\t0
\t8\t[1]\tTEST     \t0 0
\t9\t[1]\tJMP      \t2\t; to 12
\t10\t[1]\tSETTABUP \t0 0 2k\t; _ENV \"x\" 2
\t11\t[1]\tJMP      \t1\t; to 13
\t12\t[1]\tSETTABUP \t0 0 3k\t; _ENV \"x\" 3
\t13\t[1]\tRETURN   \t0 1 1\t; 0 out
constants (4):
\t0\tS\t\"x\"
\t1\tI\t1
\t2\tI\t2
\t3\tI\t3
locals (0):
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

#[test]
fn if_returns() {
    assert_listing(
        "if a then return 1 elseif b then return else return 2,3 end",
        "
main <stdin:0,0> (16 instructions)
0+ params, 2 slots, 1 upvalue, 0 locals, 2 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tGETTABUP \t0 0 0\t; _ENV \"a\"
\t3\t[1]\tTEST     \t0 0
\t4\t[1]\tJMP      \t3\t; to 8
\t5\t[1]\tLOADI    \t0 1
\t6\t[1]\tRETURN   \t0 2 1\t; 1 out
\t7\t[1]\tJMP      \t8\t; to 16
\t8\t[1]\tGETTABUP \t0 0 1\t; _ENV \"b\"
\t9\t[1]\tTEST     \t0 0
\t10\t[1]\tJMP      \t2\t; to 13
\t11\t[1]\tRETURN   \t0 1 1\t; 0 out
\t12\t[1]\tJMP      \t3\t; to 16
\t13\t[1]\tLOADI    \t0 2
\t14\t[1]\tLOADI    \t1 3
\t15\t[1]\tRETURN   \t0 3 1\t; 2 out
\t16\t[1]\tRETURN   \t0 1 1\t; 0 out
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
fn if_empty() {
    assert_listing(
        "if a then elseif b then else end",
        "
main <stdin:0,0> (10 instructions)
0+ params, 2 slots, 1 upvalue, 0 locals, 2 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tGETTABUP \t0 0 0\t; _ENV \"a\"
\t3\t[1]\tTEST     \t0 0
\t4\t[1]\tJMP      \t1\t; to 6
\t5\t[1]\tJMP      \t4\t; to 10
\t6\t[1]\tGETTABUP \t0 0 1\t; _ENV \"b\"
\t7\t[1]\tTEST     \t0 0
\t8\t[1]\tJMP      \t1\t; to 10
\t9\t[1]\tJMP      \t0\t; to 10
\t10\t[1]\tRETURN   \t0 1 1\t; 0 out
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
fn if_multiline() {
    assert_listing(
        "if
a
then
  x = 1
elseif
b
then
  x = 2
else
  x = 3
end",
        "
main <stdin:0,0> (13 instructions)
0+ params, 2 slots, 1 upvalue, 0 locals, 6 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[2]\tGETTABUP \t0 0 0\t; _ENV \"a\"
\t3\t[2]\tTEST     \t0 0
\t4\t[2]\tJMP      \t2\t; to 7
\t5\t[4]\tSETTABUP \t0 1 2k\t; _ENV \"x\" 1
\t6\t[4]\tJMP      \t6\t; to 13
\t7\t[6]\tGETTABUP \t0 0 3\t; _ENV \"b\"
\t8\t[6]\tTEST     \t0 0
\t9\t[6]\tJMP      \t2\t; to 12
\t10\t[8]\tSETTABUP \t0 1 4k\t; _ENV \"x\" 2
\t11\t[8]\tJMP      \t1\t; to 13
\t12\t[10]\tSETTABUP \t0 1 5k\t; _ENV \"x\" 3
\t13\t[11]\tRETURN   \t0 1 1\t; 0 out
constants (6):
\t0\tS\t\"a\"
\t1\tS\t\"x\"
\t2\tI\t1
\t3\tS\t\"b\"
\t4\tI\t2
\t5\tI\t3
locals (0):
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

#[test]
fn while_condition() {
    assert_listing(
        "local a; while a do a = false end; return a",
        "
main <stdin:0,0> (8 instructions)
0+ params, 2 slots, 1 upvalue, 1 local, 0 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tLOADNIL  \t0 0\t; 1 out
\t3\t[1]\tTEST     \t0 0
\t4\t[1]\tJMP      \t2\t; to 7
\t5\t[1]\tLOADFALSE\t0
\t6\t[1]\tJMP      \t-4\t; to 3
\t7\t[1]\tRETURN   \t0 2 1\t; 1 out
\t8\t[1]\tRETURN   \t1 1 1\t; 0 out
constants (0):
locals (1):
\t0\ta\t3\t9
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

#[test]
fn while_true_break() {
    assert_listing(
        "while true do local a; break end",
        "
main <stdin:0,0> (6 instructions)
0+ params, 2 slots, 1 upvalue, 1 local, 0 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tLOADNIL  \t0 0\t; 1 out
\t3\t[1]\tJMP      \t2\t; to 6
\t4\t[1]\tCLOSE    \t0
\t5\t[1]\tJMP      \t-4\t; to 2
\t6\t[1]\tRETURN   \t0 1 1\t; 0 out
constants (0):
locals (1):
\t0\ta\t3\t5
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

#[test]
fn while_false() {
    assert_listing(
        "while false do x = 1 end",
        "
main <stdin:0,0> (7 instructions)
0+ params, 2 slots, 1 upvalue, 0 locals, 2 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tLOADFALSE\t0
\t3\t[1]\tTEST     \t0 0
\t4\t[1]\tJMP      \t2\t; to 7
\t5\t[1]\tSETTABUP \t0 0 1k\t; _ENV \"x\" 1
\t6\t[1]\tJMP      \t-5\t; to 2
\t7\t[1]\tRETURN   \t0 1 1\t; 0 out
constants (2):
\t0\tS\t\"x\"
\t1\tI\t1
locals (0):
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

#[test]
fn while_nested_break() {
    assert_listing(
        "while a do while b do break end; break end",
        "
main <stdin:0,0> (14 instructions)
0+ params, 2 slots, 1 upvalue, 0 locals, 2 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tGETTABUP \t0 0 0\t; _ENV \"a\"
\t3\t[1]\tTEST     \t0 0
\t4\t[1]\tJMP      \t9\t; to 14
\t5\t[1]\tGETTABUP \t0 0 1\t; _ENV \"b\"
\t6\t[1]\tTEST     \t0 0
\t7\t[1]\tJMP      \t6\t; to 14
\t8\t[1]\tJMP      \t5\t; to 14
\t9\t[1]\tCLOSE    \t0
\t10\t[1]\tJMP      \t-6\t; to 5
\t11\t[1]\tJMP      \t2\t; to 14
\t12\t[1]\tCLOSE    \t0
\t13\t[1]\tJMP      \t-12\t; to 2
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
fn while_multiline() {
    assert_listing(
        "while
a
do
  local x
  if x then break end
end",
        "
main <stdin:0,0> (11 instructions)
0+ params, 2 slots, 1 upvalue, 1 local, 1 constant, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[2]\tGETTABUP \t0 0 0\t; _ENV \"a\"
\t3\t[2]\tTEST     \t0 0
\t4\t[2]\tJMP      \t6\t; to 11
\t5\t[4]\tLOADNIL  \t0 0\t; 1 out
\t6\t[5]\tTEST     \t0 0
\t7\t[5]\tJMP      \t-6\t; to 2
\t8\t[5]\tJMP      \t2\t; to 11
\t9\t[5]\tCLOSE    \t0
\t10\t[5]\tJMP      \t-9\t; to 2
\t11\t[6]\tRETURN   \t0 1 1\t; 0 out
constants (1):
\t0\tS\t\"a\"
locals (1):
\t0\tx\t6\t10
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

#[test]
fn repeat_scope() {
    assert_listing(
        "repeat local x = a; a = false until x",
        "
main <stdin:0,0> (6 instructions)
0+ params, 2 slots, 1 upvalue, 1 local, 2 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tGETTABUP \t0 0 0\t; _ENV \"a\"
\t3\t[1]\tSETTABUP \t0 0 1k\t; _ENV \"a\" false
\t4\t[1]\tTEST     \t0 0
\t5\t[1]\tJMP      \t-4\t; to 2
\t6\t[1]\tRETURN   \t0 1 1\t; 0 out
constants (2):
\t0\tS\t\"a\"
\t1\tB\tfalse
locals (1):
\t0\tx\t3\t6
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

#[test]
fn repeat_break() {
    assert_listing(
        "repeat local x; do break end until false",
        "
main <stdin:0,0> (8 instructions)
0+ params, 2 slots, 1 upvalue, 1 local, 0 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tLOADNIL  \t0 0\t; 1 out
\t3\t[1]\tJMP      \t4\t; to 8
\t4\t[1]\tCLOSE    \t0
\t5\t[1]\tLOADFALSE\t1
\t6\t[1]\tTEST     \t1 0
\t7\t[1]\tJMP      \t-6\t; to 2
\t8\t[1]\tRETURN   \t0 1 1\t; 0 out
constants (0):
locals (1):
\t0\tx\t3\t8
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

#[test]
fn repeat_multiline() {
    assert_listing(
        "repeat
 local x = a
 a = false
until
x",
        "
main <stdin:0,0> (6 instructions)
0+ params, 2 slots, 1 upvalue, 1 local, 2 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[2]\tGETTABUP \t0 0 0\t; _ENV \"a\"
\t3\t[3]\tSETTABUP \t0 0 1k\t; _ENV \"a\" false
\t4\t[5]\tTEST     \t0 0
\t5\t[5]\tJMP      \t-4\t; to 2
\t6\t[5]\tRETURN   \t0 1 1\t; 0 out
constants (2):
\t0\tS\t\"a\"
\t1\tB\tfalse
locals (1):
\t0\tx\t3\t6
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

#[test]
fn numeric_for() {
    assert_listing(
        "for i = 1, 3 do x = i end",
        "
main <stdin:0,0> (8 instructions)
0+ params, 3 slots, 1 upvalue, 3 locals, 1 constant, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tLOADI    \t0 1
\t3\t[1]\tLOADI    \t1 3
\t4\t[1]\tLOADI    \t2 1
\t5\t[1]\tFORPREP  \t0 1\t; exit to 8
\t6\t[1]\tSETTABUP \t0 0 2\t; _ENV \"x\"
\t7\t[1]\tFORLOOP  \t0 2\t; to 6
\t8\t[1]\tRETURN   \t0 1 1\t; 0 out
constants (1):
\t0\tS\t\"x\"
locals (3):
\t0\t(for state)\t5\t8
\t1\t(for state)\t5\t8
\t2\ti\t6\t7
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

#[test]
fn numeric_for_step() {
    assert_listing(
        "local a,b,c; for i = a,b,c do if x then break end; x = i end",
        "
main <stdin:0,0> (14 instructions)
0+ params, 7 slots, 1 upvalue, 6 locals, 1 constant, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tLOADNIL  \t0 2\t; 3 out
\t3\t[1]\tMOVE     \t3 0
\t4\t[1]\tMOVE     \t4 1
\t5\t[1]\tMOVE     \t5 2
\t6\t[1]\tFORPREP  \t3 6\t; exit to 14
\t7\t[1]\tGETTABUP \t6 0 0\t; _ENV \"x\"
\t8\t[1]\tTEST     \t6 0
\t9\t[1]\tJMP      \t2\t; to 12
\t10\t[1]\tJMP      \t3\t; to 14
\t11\t[1]\tCLOSE    \t0
\t12\t[1]\tSETTABUP \t0 0 5\t; _ENV \"x\"
\t13\t[1]\tFORLOOP  \t3 7\t; to 7
\t14\t[1]\tRETURN   \t3 1 1\t; 0 out
constants (1):
\t0\tS\t\"x\"
locals (6):
\t0\ta\t3\t15
\t1\tb\t3\t15
\t2\tc\t3\t15
\t3\t(for state)\t6\t14
\t4\t(for state)\t6\t14
\t5\ti\t7\t13
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

#[test]
fn numeric_for_multiline() {
    assert_listing(
        "for i =
1,
3,
1
do
 x = i
end",
        "
main <stdin:0,0> (8 instructions)
0+ params, 3 slots, 1 upvalue, 3 locals, 1 constant, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[2]\tLOADI    \t0 1
\t3\t[3]\tLOADI    \t1 3
\t4\t[4]\tLOADI    \t2 1
\t5\t[5]\tFORPREP  \t0 1\t; exit to 8
\t6\t[6]\tSETTABUP \t0 0 2\t; _ENV \"x\"
\t7\t[1]\tFORLOOP  \t0 2\t; to 6
\t8\t[7]\tRETURN   \t0 1 1\t; 0 out
constants (1):
\t0\tS\t\"x\"
locals (3):
\t0\t(for state)\t5\t8
\t1\t(for state)\t5\t8
\t2\ti\t6\t7
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

#[test]
fn generic_for() {
    assert_listing(
        "for k,v in iter,state,control,closing do x,y = k,v end",
        "
main <stdin:0,0> (13 instructions)
0+ params, 6 slots, 1 upvalue, 5 locals, 6 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tGETTABUP \t0 0 0\t; _ENV \"iter\"
\t3\t[1]\tGETTABUP \t1 0 1\t; _ENV \"state\"
\t4\t[1]\tGETTABUP \t2 0 2\t; _ENV \"control\"
\t5\t[1]\tGETTABUP \t3 0 3\t; _ENV \"closing\"
\t6\t[1]\tTFORPREP \t0 3\t; to 10
\t7\t[1]\tMOVE     \t5 3
\t8\t[1]\tSETTABUP \t0 5 4\t; _ENV \"y\"
\t9\t[1]\tSETTABUP \t0 4 5\t; _ENV \"x\"
\t10\t[1]\tTFORCALL \t0 2
\t11\t[1]\tTFORLOOP \t0 5\t; to 7
\t12\t[1]\tCLOSE    \t0
\t13\t[1]\tRETURN   \t0 1 1k\t; 0 out
constants (6):
\t0\tS\t\"iter\"
\t1\tS\t\"state\"
\t2\tS\t\"control\"
\t3\tS\t\"closing\"
\t4\tS\t\"x\"
\t5\tS\t\"y\"
locals (5):
\t0\t(for state)\t6\t13
\t1\t(for state)\t6\t13
\t2\t(for state)\t6\t13
\t3\tk\t7\t10
\t4\tv\t7\t10
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

#[test]
fn generic_for_adjust() {
    assert_listing(
        "for k in iter do break end",
        "
main <stdin:0,0> (10 instructions)
0+ params, 6 slots, 1 upvalue, 4 locals, 1 constant, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tGETTABUP \t0 0 0\t; _ENV \"iter\"
\t3\t[1]\tLOADNIL  \t1 2\t; 3 out
\t4\t[1]\tTFORPREP \t0 2\t; to 7
\t5\t[1]\tCLOSE    \t0
\t6\t[1]\tJMP      \t3\t; to 10
\t7\t[1]\tTFORCALL \t0 1
\t8\t[1]\tTFORLOOP \t0 4\t; to 5
\t9\t[1]\tCLOSE    \t0
\t10\t[1]\tRETURN   \t0 1 1k\t; 0 out
constants (1):
\t0\tS\t\"iter\"
locals (4):
\t0\t(for state)\t4\t10
\t1\t(for state)\t4\t10
\t2\t(for state)\t4\t10
\t3\tk\t5\t7
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

#[test]
fn generic_for_extra() {
    assert_listing(
        "for k,v,w in iter,state,control,closing,extra do v = w; x = k end",
        "
main <stdin:0,0> (13 instructions)
0+ params, 6 slots, 1 upvalue, 6 locals, 6 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tGETTABUP \t0 0 0\t; _ENV \"iter\"
\t3\t[1]\tGETTABUP \t1 0 1\t; _ENV \"state\"
\t4\t[1]\tGETTABUP \t2 0 2\t; _ENV \"control\"
\t5\t[1]\tGETTABUP \t3 0 3\t; _ENV \"closing\"
\t6\t[1]\tGETTABUP \t4 0 4\t; _ENV \"extra\"
\t7\t[1]\tTFORPREP \t0 2\t; to 10
\t8\t[1]\tMOVE     \t4 5
\t9\t[1]\tSETTABUP \t0 5 3\t; _ENV \"x\"
\t10\t[1]\tTFORCALL \t0 3
\t11\t[1]\tTFORLOOP \t0 4\t; to 8
\t12\t[1]\tCLOSE    \t0
\t13\t[1]\tRETURN   \t0 1 1k\t; 0 out
constants (6):
\t0\tS\t\"iter\"
\t1\tS\t\"state\"
\t2\tS\t\"control\"
\t3\tS\t\"closing\"
\t4\tS\t\"extra\"
\t5\tS\t\"x\"
locals (6):
\t0\t(for state)\t7\t13
\t1\t(for state)\t7\t13
\t2\t(for state)\t7\t13
\t3\tk\t8\t10
\t4\tv\t8\t10
\t5\tw\t8\t10
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

#[test]
fn generic_for_vararg() {
    assert_listing(
        "for k,v in ... do x = v end",
        "
main <stdin:0,0> (8 instructions)
0+ params, 6 slots, 1 upvalue, 5 locals, 1 constant, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tVARARG   \t0 0 5\t; 4 out
\t3\t[1]\tTFORPREP \t0 1\t; to 5
\t4\t[1]\tSETTABUP \t0 0 4\t; _ENV \"x\"
\t5\t[1]\tTFORCALL \t0 2
\t6\t[1]\tTFORLOOP \t0 3\t; to 4
\t7\t[1]\tCLOSE    \t0
\t8\t[1]\tRETURN   \t0 1 1k\t; 0 out
constants (1):
\t0\tS\t\"x\"
locals (5):
\t0\t(for state)\t3\t8
\t1\t(for state)\t3\t8
\t2\t(for state)\t3\t8
\t3\tk\t4\t5
\t4\tv\t4\t5
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

#[test]
fn generic_for_multiline() {
    assert_listing(
        "for k,v in
 iter,
 state
do
 x = v
end",
        "
main <stdin:0,0> (10 instructions)
0+ params, 6 slots, 1 upvalue, 5 locals, 3 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[2]\tGETTABUP \t0 0 0\t; _ENV \"iter\"
\t3\t[3]\tGETTABUP \t1 0 1\t; _ENV \"state\"
\t4\t[3]\tLOADNIL  \t2 1\t; 2 out
\t5\t[4]\tTFORPREP \t0 1\t; to 7
\t6\t[5]\tSETTABUP \t0 2 4\t; _ENV \"x\"
\t7\t[2]\tTFORCALL \t0 2
\t8\t[2]\tTFORLOOP \t0 3\t; to 6
\t9\t[6]\tCLOSE    \t0
\t10\t[6]\tRETURN   \t0 1 1k\t; 0 out
constants (3):
\t0\tS\t\"iter\"
\t1\tS\t\"state\"
\t2\tS\t\"x\"
locals (5):
\t0\t(for state)\t5\t10
\t1\t(for state)\t5\t10
\t2\t(for state)\t5\t10
\t3\tk\t6\t7
\t4\tv\t6\t7
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

#[test]
fn goto_forward() {
    assert_listing(
        "goto L; x = 1; ::L:: x = 2",
        "
main <stdin:0,0> (6 instructions)
0+ params, 2 slots, 1 upvalue, 0 locals, 3 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tJMP      \t2\t; to 5
\t3\t[1]\tCLOSE    \t0
\t4\t[1]\tSETTABUP \t0 0 1k\t; _ENV \"x\" 1
\t5\t[1]\tSETTABUP \t0 0 2k\t; _ENV \"x\" 2
\t6\t[1]\tRETURN   \t0 1 1\t; 0 out
constants (3):
\t0\tS\t\"x\"
\t1\tI\t1
\t2\tI\t2
locals (0):
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

#[test]
fn goto_backward() {
    assert_listing(
        "local x; ::L:: x = 1; goto L",
        "
main <stdin:0,0> (6 instructions)
0+ params, 2 slots, 1 upvalue, 1 local, 0 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tLOADNIL  \t0 0\t; 1 out
\t3\t[1]\tLOADI    \t0 1
\t4\t[1]\tJMP      \t-2\t; to 3
\t5\t[1]\tCLOSE    \t0
\t6\t[1]\tRETURN   \t1 1 1\t; 0 out
constants (0):
locals (1):
\t0\tx\t3\t7
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

#[test]
fn goto_end_labels() {
    assert_listing(
        "goto L; local x; ::L:: ; ::M:: ;;;",
        "
main <stdin:0,0> (5 instructions)
0+ params, 2 slots, 1 upvalue, 1 local, 0 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tJMP      \t2\t; to 5
\t3\t[1]\tCLOSE    \t0
\t4\t[1]\tLOADNIL  \t0 0\t; 1 out
\t5\t[1]\tRETURN   \t1 1 1\t; 0 out
constants (0):
locals (1):
\t0\tx\t5\t6
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

#[test]
fn goto_export() {
    assert_listing(
        "do local x; goto L end; ::L:: x = 1",
        "
main <stdin:0,0> (6 instructions)
0+ params, 2 slots, 1 upvalue, 1 local, 2 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tLOADNIL  \t0 0\t; 1 out
\t3\t[1]\tJMP      \t1\t; to 5
\t4\t[1]\tCLOSE    \t0
\t5\t[1]\tSETTABUP \t0 0 1k\t; _ENV \"x\" 1
\t6\t[1]\tRETURN   \t0 1 1\t; 0 out
constants (2):
\t0\tS\t\"x\"
\t1\tI\t1
locals (1):
\t0\tx\t3\t5
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

#[test]
fn goto_shadow() {
    assert_listing(
        "do goto L; ::L:: x = 2 end; ::L:: x = 1",
        "
main <stdin:0,0> (6 instructions)
0+ params, 2 slots, 1 upvalue, 0 locals, 3 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tJMP      \t1\t; to 4
\t3\t[1]\tCLOSE    \t0
\t4\t[1]\tSETTABUP \t0 0 1k\t; _ENV \"x\" 2
\t5\t[1]\tSETTABUP \t0 0 2k\t; _ENV \"x\" 1
\t6\t[1]\tRETURN   \t0 1 1\t; 0 out
constants (3):
\t0\tS\t\"x\"
\t1\tI\t2
\t2\tI\t1
locals (0):
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

#[test]
fn goto_sibling_labels() {
    assert_listing(
        "do ::L:: end; do ::L:: end",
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

#[test]
fn goto_infinite_chains() {
    assert_listing(
        "goto escape; ::a:: goto a; ::b:: goto c; ::c:: goto b; ::escape::",
        "
main <stdin:0,0> (10 instructions)
0+ params, 2 slots, 1 upvalue, 0 locals, 0 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tJMP      \t7\t; to 10
\t3\t[1]\tCLOSE    \t0
\t4\t[1]\tJMP      \t-1\t; to 4
\t5\t[1]\tCLOSE    \t0
\t6\t[1]\tJMP      \t-1\t; to 6
\t7\t[1]\tCLOSE    \t0
\t8\t[1]\tJMP      \t-3\t; to 6
\t9\t[1]\tCLOSE    \t0
\t10\t[1]\tRETURN   \t0 1 1\t; 0 out
constants (0):
locals (0):
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

#[test]
fn goto_multiline() {
    assert_listing(
        "do
 goto L
 local x
 ::L::
 ;
end
::M::
x = 1",
        "
main <stdin:0,0> (6 instructions)
0+ params, 2 slots, 1 upvalue, 1 local, 2 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[2]\tJMP      \t2\t; to 5
\t3\t[2]\tCLOSE    \t0
\t4\t[3]\tLOADNIL  \t0 0\t; 1 out
\t5\t[8]\tSETTABUP \t0 0 1k\t; _ENV \"x\" 1
\t6\t[8]\tRETURN   \t0 1 1\t; 0 out
constants (2):
\t0\tS\t\"x\"
\t1\tI\t1
locals (1):
\t0\tx\t5\t5
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

#[test]
fn return_forms() {
    assert_listing(
        "do local x = 1; if a then return x end end; return 1, ...",
        "
main <stdin:0,0> (10 instructions)
0+ params, 2 slots, 1 upvalue, 1 local, 1 constant, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tLOADI    \t0 1
\t3\t[1]\tGETTABUP \t1 0 0\t; _ENV \"a\"
\t4\t[1]\tTEST     \t1 0
\t5\t[1]\tJMP      \t1\t; to 7
\t6\t[1]\tRETURN   \t0 2 1\t; 1 out
\t7\t[1]\tLOADI    \t0 1
\t8\t[1]\tVARARG   \t1 0 0\t; all out
\t9\t[1]\tRETURN   \t0 0 1\t; all out
\t10\t[1]\tRETURN   \t0 1 1\t; 0 out
constants (1):
\t0\tS\t\"a\"
locals (1):
\t0\tx\t3\t7
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

#[test]
fn generic_for_return() {
    assert_listing(
        "for k in iter do return k end",
        "
main <stdin:0,0> (9 instructions)
0+ params, 6 slots, 1 upvalue, 4 locals, 1 constant, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tGETTABUP \t0 0 0\t; _ENV \"iter\"
\t3\t[1]\tLOADNIL  \t1 2\t; 3 out
\t4\t[1]\tTFORPREP \t0 1\t; to 6
\t5\t[1]\tRETURN   \t3 2 1k\t; 1 out
\t6\t[1]\tTFORCALL \t0 1
\t7\t[1]\tTFORLOOP \t0 3\t; to 5
\t8\t[1]\tCLOSE    \t0
\t9\t[1]\tRETURN   \t0 1 1k\t; 0 out
constants (1):
\t0\tS\t\"iter\"
locals (4):
\t0\t(for state)\t4\t9
\t1\t(for state)\t4\t9
\t2\t(for state)\t4\t9
\t3\tk\t5\t6
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

#[test]
fn generic_for_goto_out() {
    assert_listing(
        "for k in iter do goto L end; ::L:: x = 1",
        "
main <stdin:0,0> (11 instructions)
0+ params, 6 slots, 1 upvalue, 4 locals, 3 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tGETTABUP \t0 0 0\t; _ENV \"iter\"
\t3\t[1]\tLOADNIL  \t1 2\t; 3 out
\t4\t[1]\tTFORPREP \t0 2\t; to 7
\t5\t[1]\tCLOSE    \t0
\t6\t[1]\tJMP      \t3\t; to 10
\t7\t[1]\tTFORCALL \t0 1
\t8\t[1]\tTFORLOOP \t0 4\t; to 5
\t9\t[1]\tCLOSE    \t0
\t10\t[1]\tSETTABUP \t0 1 2k\t; _ENV \"x\" 1
\t11\t[1]\tRETURN   \t0 1 1k\t; 0 out
constants (3):
\t0\tS\t\"iter\"
\t1\tS\t\"x\"
\t2\tI\t1
locals (4):
\t0\t(for state)\t4\t10
\t1\t(for state)\t4\t10
\t2\t(for state)\t4\t10
\t3\tk\t5\t7
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

#[test]
fn generic_for_goto_back() {
    assert_listing(
        "::L:: for k in iter do goto L end",
        "
main <stdin:0,0> (10 instructions)
0+ params, 6 slots, 1 upvalue, 4 locals, 1 constant, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tGETTABUP \t0 0 0\t; _ENV \"iter\"
\t3\t[1]\tLOADNIL  \t1 2\t; 3 out
\t4\t[1]\tTFORPREP \t0 2\t; to 7
\t5\t[1]\tCLOSE    \t0
\t6\t[1]\tJMP      \t-5\t; to 2
\t7\t[1]\tTFORCALL \t0 1
\t8\t[1]\tTFORLOOP \t0 4\t; to 5
\t9\t[1]\tCLOSE    \t0
\t10\t[1]\tRETURN   \t0 1 1k\t; 0 out
constants (1):
\t0\tS\t\"iter\"
locals (4):
\t0\t(for state)\t4\t10
\t1\t(for state)\t4\t10
\t2\t(for state)\t4\t10
\t3\tk\t5\t7
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

#[test]
fn generic_for_nested_break() {
    assert_listing(
        "for k in iter do for v in iter do break end; break end",
        "
main <stdin:0,0> (18 instructions)
0+ params, 10 slots, 1 upvalue, 8 locals, 1 constant, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tGETTABUP \t0 0 0\t; _ENV \"iter\"
\t3\t[1]\tLOADNIL  \t1 2\t; 3 out
\t4\t[1]\tTFORPREP \t0 10\t; to 15
\t5\t[1]\tGETTABUP \t4 0 0\t; _ENV \"iter\"
\t6\t[1]\tLOADNIL  \t5 2\t; 3 out
\t7\t[1]\tTFORPREP \t4 2\t; to 10
\t8\t[1]\tCLOSE    \t4
\t9\t[1]\tJMP      \t3\t; to 13
\t10\t[1]\tTFORCALL \t4 1
\t11\t[1]\tTFORLOOP \t4 4\t; to 8
\t12\t[1]\tCLOSE    \t4
\t13\t[1]\tCLOSE    \t0
\t14\t[1]\tJMP      \t3\t; to 18
\t15\t[1]\tTFORCALL \t0 1
\t16\t[1]\tTFORLOOP \t0 12\t; to 5
\t17\t[1]\tCLOSE    \t0
\t18\t[1]\tRETURN   \t0 1 1k\t; 0 out
constants (1):
\t0\tS\t\"iter\"
locals (8):
\t0\t(for state)\t4\t18
\t1\t(for state)\t4\t18
\t2\t(for state)\t4\t18
\t3\tk\t5\t15
\t4\t(for state)\t7\t13
\t5\t(for state)\t7\t13
\t6\t(for state)\t7\t13
\t7\tv\t8\t10
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

#[test]
fn generic_for_nested_goto() {
    assert_listing(
        "for k in iter do for v in iter do goto L end end; ::L:: x = 1",
        "
main <stdin:0,0> (17 instructions)
0+ params, 10 slots, 1 upvalue, 8 locals, 3 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tGETTABUP \t0 0 0\t; _ENV \"iter\"
\t3\t[1]\tLOADNIL  \t1 2\t; 3 out
\t4\t[1]\tTFORPREP \t0 8\t; to 13
\t5\t[1]\tGETTABUP \t4 0 0\t; _ENV \"iter\"
\t6\t[1]\tLOADNIL  \t5 2\t; 3 out
\t7\t[1]\tTFORPREP \t4 2\t; to 10
\t8\t[1]\tCLOSE    \t0
\t9\t[1]\tJMP      \t6\t; to 16
\t10\t[1]\tTFORCALL \t4 1
\t11\t[1]\tTFORLOOP \t4 4\t; to 8
\t12\t[1]\tCLOSE    \t4
\t13\t[1]\tTFORCALL \t0 1
\t14\t[1]\tTFORLOOP \t0 10\t; to 5
\t15\t[1]\tCLOSE    \t0
\t16\t[1]\tSETTABUP \t0 1 2k\t; _ENV \"x\" 1
\t17\t[1]\tRETURN   \t0 1 1k\t; 0 out
constants (3):
\t0\tS\t\"iter\"
\t1\tS\t\"x\"
\t2\tI\t1
locals (8):
\t0\t(for state)\t4\t16
\t1\t(for state)\t4\t16
\t2\t(for state)\t4\t16
\t3\tk\t5\t13
\t4\t(for state)\t7\t13
\t5\t(for state)\t7\t13
\t6\t(for state)\t7\t13
\t7\tv\t8\t10
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

#[test]
fn generic_for_goto_same_scope() {
    assert_listing(
        "for k in iter do ::L:: goto L end",
        "
main <stdin:0,0> (10 instructions)
0+ params, 6 slots, 1 upvalue, 4 locals, 1 constant, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tGETTABUP \t0 0 0\t; _ENV \"iter\"
\t3\t[1]\tLOADNIL  \t1 2\t; 3 out
\t4\t[1]\tTFORPREP \t0 2\t; to 7
\t5\t[1]\tJMP      \t-1\t; to 5
\t6\t[1]\tCLOSE    \t0
\t7\t[1]\tTFORCALL \t0 1
\t8\t[1]\tTFORLOOP \t0 4\t; to 5
\t9\t[1]\tCLOSE    \t0
\t10\t[1]\tRETURN   \t0 1 1k\t; 0 out
constants (1):
\t0\tS\t\"iter\"
locals (4):
\t0\t(for state)\t4\t10
\t1\t(for state)\t4\t10
\t2\t(for state)\t4\t10
\t3\tk\t5\t7
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

#[test]
fn generic_for_goto_over_locals() {
    assert_listing(
        "for k in iter do goto L; local x; ::L:: end",
        "
main <stdin:0,0> (11 instructions)
0+ params, 6 slots, 1 upvalue, 5 locals, 1 constant, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tGETTABUP \t0 0 0\t; _ENV \"iter\"
\t3\t[1]\tLOADNIL  \t1 2\t; 3 out
\t4\t[1]\tTFORPREP \t0 3\t; to 8
\t5\t[1]\tJMP      \t2\t; to 8
\t6\t[1]\tCLOSE    \t0
\t7\t[1]\tLOADNIL  \t4 0\t; 1 out
\t8\t[1]\tTFORCALL \t0 1
\t9\t[1]\tTFORLOOP \t0 5\t; to 5
\t10\t[1]\tCLOSE    \t0
\t11\t[1]\tRETURN   \t0 1 1k\t; 0 out
constants (1):
\t0\tS\t\"iter\"
locals (5):
\t0\t(for state)\t4\t11
\t1\t(for state)\t4\t11
\t2\t(for state)\t4\t11
\t3\tk\t5\t8
\t4\tx\t8\t8
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

#[test]
fn generic_for_repeat_break() {
    assert_listing(
        "for k in iter do repeat local x; break until false; break end",
        "
main <stdin:0,0> (16 instructions)
0+ params, 6 slots, 1 upvalue, 5 locals, 1 constant, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tGETTABUP \t0 0 0\t; _ENV \"iter\"
\t3\t[1]\tLOADNIL  \t1 2\t; 3 out
\t4\t[1]\tTFORPREP \t0 8\t; to 13
\t5\t[1]\tLOADNIL  \t4 0\t; 1 out
\t6\t[1]\tJMP      \t4\t; to 11
\t7\t[1]\tCLOSE    \t0
\t8\t[1]\tLOADFALSE\t5
\t9\t[1]\tTEST     \t5 0
\t10\t[1]\tJMP      \t-6\t; to 5
\t11\t[1]\tCLOSE    \t0
\t12\t[1]\tJMP      \t3\t; to 16
\t13\t[1]\tTFORCALL \t0 1
\t14\t[1]\tTFORLOOP \t0 10\t; to 5
\t15\t[1]\tCLOSE    \t0
\t16\t[1]\tRETURN   \t0 1 1k\t; 0 out
constants (1):
\t0\tS\t\"iter\"
locals (5):
\t0\t(for state)\t4\t16
\t1\t(for state)\t4\t16
\t2\t(for state)\t4\t16
\t3\tk\t5\t13
\t4\tx\t6\t11
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

#[test]
fn loop_control_shadow() {
    assert_listing(
        "for i = 1,3 do local i; i = 2 end; for k,v in iter do local k; k,v = 1,2 end",
        "
main <stdin:0,0> (19 instructions)
0+ params, 7 slots, 1 upvalue, 10 locals, 1 constant, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tLOADI    \t0 1
\t3\t[1]\tLOADI    \t1 3
\t4\t[1]\tLOADI    \t2 1
\t5\t[1]\tFORPREP  \t0 2\t; exit to 9
\t6\t[1]\tLOADNIL  \t3 0\t; 1 out
\t7\t[1]\tLOADI    \t3 2
\t8\t[1]\tFORLOOP  \t0 3\t; to 6
\t9\t[1]\tGETTABUP \t0 0 0\t; _ENV \"iter\"
\t10\t[1]\tLOADNIL  \t1 2\t; 3 out
\t11\t[1]\tTFORPREP \t0 4\t; to 16
\t12\t[1]\tLOADNIL  \t5 0\t; 1 out
\t13\t[1]\tLOADI    \t6 1
\t14\t[1]\tLOADI    \t4 2
\t15\t[1]\tMOVE     \t5 6
\t16\t[1]\tTFORCALL \t0 2
\t17\t[1]\tTFORLOOP \t0 6\t; to 12
\t18\t[1]\tCLOSE    \t0
\t19\t[1]\tRETURN   \t0 1 1k\t; 0 out
constants (1):
\t0\tS\t\"iter\"
locals (10):
\t0\t(for state)\t5\t9
\t1\t(for state)\t5\t9
\t2\ti\t6\t8
\t3\ti\t7\t8
\t4\t(for state)\t11\t19
\t5\t(for state)\t11\t19
\t6\t(for state)\t11\t19
\t7\tk\t12\t16
\t8\tv\t12\t16
\t9\tk\t13\t16
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

#[test]
fn assign_local_env_conflict() {
    assert_listing(
        "local _ENV; x,_ENV = 1,2",
        "
main <stdin:0,0> (7 instructions)
0+ params, 3 slots, 1 upvalue, 1 local, 1 constant, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tLOADNIL  \t0 0\t; 1 out
\t3\t[1]\tMOVE     \t1 0
\t4\t[1]\tLOADI    \t2 1
\t5\t[1]\tLOADI    \t0 2
\t6\t[1]\tSETFIELD \t1 0 2\t; \"x\"
\t7\t[1]\tRETURN   \t1 1 1\t; 0 out
constants (1):
\t0\tS\t\"x\"
locals (1):
\t0\t_ENV\t3\t8
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

#[test]
fn assign_nested_conflict() {
    assert_listing(
        "local t,i; t[i].x,t[i],i,t = 1,2,3,4",
        "
main <stdin:0,0> (13 instructions)
0+ params, 8 slots, 1 upvalue, 2 locals, 1 constant, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tLOADNIL  \t0 1\t; 2 out
\t3\t[1]\tGETTABLE \t2 0 1
\t4\t[1]\tMOVE     \t3 1
\t5\t[1]\tMOVE     \t4 0
\t6\t[1]\tLOADI    \t5 1
\t7\t[1]\tLOADI    \t6 2
\t8\t[1]\tLOADI    \t7 3
\t9\t[1]\tLOADI    \t0 4
\t10\t[1]\tMOVE     \t1 7
\t11\t[1]\tSETTABLE \t4 3 6
\t12\t[1]\tSETFIELD \t2 0 5\t; \"x\"
\t13\t[1]\tRETURN   \t2 1 1\t; 0 out
constants (1):
\t0\tS\t\"x\"
locals (2):
\t0\tt\t3\t14
\t1\ti\t3\t14
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

#[test]
fn goto_return_block() {
    assert_listing(
        "do goto L; local x; ::L:: end; return",
        "
main <stdin:0,0> (6 instructions)
0+ params, 2 slots, 1 upvalue, 1 local, 0 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tJMP      \t2\t; to 5
\t3\t[1]\tCLOSE    \t0
\t4\t[1]\tLOADNIL  \t0 0\t; 1 out
\t5\t[1]\tRETURN   \t0 1 1\t; 0 out
\t6\t[1]\tRETURN   \t0 1 1\t; 0 out
constants (0):
locals (1):
\t0\tx\t5\t5
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

#[test]
fn call_statements() {
    assert_listing(
        "f(); o:m(1); f(g(...))",
        "
main <stdin:0,0> (13 instructions)
0+ params, 3 slots, 1 upvalue, 0 locals, 4 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tGETTABUP \t0 0 0\t; _ENV \"f\"
\t3\t[1]\tCALL     \t0 1 1\t; 0 in 0 out
\t4\t[1]\tGETTABUP \t0 0 1\t; _ENV \"o\"
\t5\t[1]\tSELF     \t0 0 2
\t6\t[1]\tLOADI    \t2 1
\t7\t[1]\tCALL     \t0 3 1\t; 2 in 0 out
\t8\t[1]\tGETTABUP \t0 0 0\t; _ENV \"f\"
\t9\t[1]\tGETTABUP \t1 0 3\t; _ENV \"g\"
\t10\t[1]\tVARARG   \t2 0 0\t; all out
\t11\t[1]\tCALL     \t1 0 0\t; all in all out
\t12\t[1]\tCALL     \t0 0 1\t; all in 0 out
\t13\t[1]\tRETURN   \t0 1 1\t; 0 out
constants (4):
\t0\tS\t\"f\"
\t1\tS\t\"o\"
\t2\tS\t\"m\"
\t3\tS\t\"g\"
locals (0):
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

#[test]
fn assign_calls() {
    assert_listing(
        "local a,b; a,b = f(); a = f(),g(); a,b = 1,f()",
        "
main <stdin:0,0> (17 instructions)
0+ params, 4 slots, 1 upvalue, 2 locals, 2 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tLOADNIL  \t0 1\t; 2 out
\t3\t[1]\tGETTABUP \t2 0 0\t; _ENV \"f\"
\t4\t[1]\tCALL     \t2 1 3\t; 0 in 2 out
\t5\t[1]\tMOVE     \t1 3
\t6\t[1]\tMOVE     \t0 2
\t7\t[1]\tGETTABUP \t2 0 0\t; _ENV \"f\"
\t8\t[1]\tCALL     \t2 1 2\t; 0 in 1 out
\t9\t[1]\tGETTABUP \t3 0 1\t; _ENV \"g\"
\t10\t[1]\tCALL     \t3 1 1\t; 0 in 0 out
\t11\t[1]\tMOVE     \t0 2
\t12\t[1]\tLOADI    \t2 1
\t13\t[1]\tGETTABUP \t3 0 0\t; _ENV \"f\"
\t14\t[1]\tCALL     \t3 1 2\t; 0 in 1 out
\t15\t[1]\tMOVE     \t1 3
\t16\t[1]\tMOVE     \t0 2
\t17\t[1]\tRETURN   \t2 1 1\t; 0 out
constants (2):
\t0\tS\t\"f\"
\t1\tS\t\"g\"
locals (2):
\t0\ta\t3\t18
\t1\tb\t3\t18
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

#[test]
fn assign_upvalue_conflict() {
    assert_listing(
        "local t; return function() t.x,t = 1,2 end",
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
\t0\tt\t3\t6
upvalues (1):
\t0\t_ENV\t1\t0

function <stdin:1,1> (6 instructions)
0 params, 3 slots, 1 upvalue, 0 locals, 1 constant, 0 functions
\t1\t[1]\tGETUPVAL \t0 0\t; t
\t2\t[1]\tLOADI    \t1 1
\t3\t[1]\tLOADI    \t2 2
\t4\t[1]\tSETUPVAL \t2 0\t; t
\t5\t[1]\tSETFIELD \t0 0 1\t; \"x\"
\t6\t[1]\tRETURN0  \t
constants (1):
\t0\tS\t\"x\"
locals (0):
upvalues (1):
\t0\tt\t1\t0
",
    );
}

#[test]
fn if_operators() {
    assert_listing(
        "if a < b then x = 1 elseif a and b then x = 2 else x = 3 end",
        "
main <stdin:0,0> (17 instructions)
0+ params, 2 slots, 1 upvalue, 0 locals, 6 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tGETTABUP \t0 0 0\t; _ENV \"a\"
\t3\t[1]\tGETTABUP \t1 0 1\t; _ENV \"b\"
\t4\t[1]\tLT       \t0 1 0
\t5\t[1]\tJMP      \t2\t; to 8
\t6\t[1]\tSETTABUP \t0 2 3k\t; _ENV \"x\" 1
\t7\t[1]\tJMP      \t9\t; to 17
\t8\t[1]\tGETTABUP \t0 0 0\t; _ENV \"a\"
\t9\t[1]\tTEST     \t0 0
\t10\t[1]\tJMP      \t5\t; to 16
\t11\t[1]\tGETTABUP \t0 0 1\t; _ENV \"b\"
\t12\t[1]\tTEST     \t0 0
\t13\t[1]\tJMP      \t2\t; to 16
\t14\t[1]\tSETTABUP \t0 2 4k\t; _ENV \"x\" 2
\t15\t[1]\tJMP      \t1\t; to 17
\t16\t[1]\tSETTABUP \t0 2 5k\t; _ENV \"x\" 3
\t17\t[1]\tRETURN   \t0 1 1\t; 0 out
constants (6):
\t0\tS\t\"a\"
\t1\tS\t\"b\"
\t2\tS\t\"x\"
\t3\tI\t1
\t4\tI\t2
\t5\tI\t3
locals (0):
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

#[test]
fn function_statements() {
    assert_listing(
        "function a.b.c:m(x) return self,x end",
        "
main <stdin:0,0> (7 instructions)
0+ params, 2 slots, 1 upvalue, 0 locals, 4 constants, 1 function
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tGETTABUP \t0 0 0\t; _ENV \"a\"
\t3\t[1]\tGETFIELD \t0 0 1\t; \"b\"
\t4\t[1]\tGETFIELD \t0 0 2\t; \"c\"
\t5\t[1]\tCLOSURE  \t1 0
\t6\t[1]\tSETFIELD \t0 3 1\t; \"m\"
\t7\t[1]\tRETURN   \t0 1 1\t; 0 out
constants (4):
\t0\tS\t\"a\"
\t1\tS\t\"b\"
\t2\tS\t\"c\"
\t3\tS\t\"m\"
locals (0):
upvalues (1):
\t0\t_ENV\t1\t0

function <stdin:1,1> (4 instructions)
2 params, 4 slots, 0 upvalues, 2 locals, 0 constants, 0 functions
\t1\t[1]\tMOVE     \t2 0
\t2\t[1]\tMOVE     \t3 1
\t3\t[1]\tRETURN   \t2 3 0\t; 2 out
\t4\t[1]\tRETURN0  \t
constants (0):
locals (2):
\t0\tself\t1\t5
\t1\tx\t1\t5
upvalues (0):
",
    );
}

#[test]
fn function_multiline() {
    assert_listing(
        "function
a.b
(x)
return x
end",
        "
main <stdin:0,0> (5 instructions)
0+ params, 2 slots, 1 upvalue, 0 locals, 2 constants, 1 function
\t1\t[1]\tVARARGPREP\t0
\t2\t[2]\tGETTABUP \t0 0 0\t; _ENV \"a\"
\t3\t[5]\tCLOSURE  \t1 0
\t4\t[1]\tSETFIELD \t0 1 1\t; \"b\"
\t5\t[5]\tRETURN   \t0 1 1\t; 0 out
constants (2):
\t0\tS\t\"a\"
\t1\tS\t\"b\"
locals (0):
upvalues (1):
\t0\t_ENV\t1\t0

function <stdin:1,5> (2 instructions)
1 param, 2 slots, 0 upvalues, 1 local, 0 constants, 0 functions
\t1\t[4]\tRETURN1  \t0
\t2\t[5]\tRETURN0  \t
constants (0):
locals (1):
\t0\tx\t1\t3
upvalues (0):
",
    );
}

#[test]
fn local_function() {
    assert_listing(
        "local function f(x) if x then return f() end end; return f",
        "
main <stdin:0,0> (4 instructions)
0+ params, 2 slots, 1 upvalue, 1 local, 0 constants, 1 function
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tCLOSURE  \t0 0
\t3\t[1]\tRETURN   \t0 2 1k\t; 1 out
\t4\t[1]\tRETURN   \t1 1 1k\t; 0 out
constants (0):
locals (1):
\t0\tf\t3\t5
upvalues (1):
\t0\t_ENV\t1\t0

function <stdin:1,1> (6 instructions)
1 param, 2 slots, 1 upvalue, 1 local, 0 constants, 0 functions
\t1\t[1]\tTEST     \t0 0
\t2\t[1]\tJMP      \t3\t; to 6
\t3\t[1]\tGETUPVAL \t1 0\t; f
\t4\t[1]\tTAILCALL \t1 1 0\t; 0 in
\t5\t[1]\tRETURN   \t1 0 0\t; all out
\t6\t[1]\tRETURN0  \t
constants (0):
locals (1):
\t0\tx\t1\t7
upvalues (1):
\t0\tf\t1\t0
",
    );
}

#[test]
fn return_opcodes() {
    assert_listing(
        "return function(a) if a then return end; return a end",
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

function <stdin:1,1> (5 instructions)
1 param, 2 slots, 0 upvalues, 1 local, 0 constants, 0 functions
\t1\t[1]\tTEST     \t0 0
\t2\t[1]\tJMP      \t1\t; to 4
\t3\t[1]\tRETURN0  \t
\t4\t[1]\tRETURN1  \t0
\t5\t[1]\tRETURN0  \t
constants (0):
locals (1):
\t0\ta\t1\t6
upvalues (0):
",
    );
}

#[test]
fn return_tailcall() {
    assert_listing(
        "return f(...)",
        "
main <stdin:0,0> (6 instructions)
0+ params, 2 slots, 1 upvalue, 0 locals, 1 constant, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tGETTABUP \t0 0 0\t; _ENV \"f\"
\t3\t[1]\tVARARG   \t1 0 0\t; all out
\t4\t[1]\tTAILCALL \t0 0 1\t; -1 in
\t5\t[1]\tRETURN   \t0 0 1\t; all out
\t6\t[1]\tRETURN   \t0 1 1\t; 0 out
constants (1):
\t0\tS\t\"f\"
locals (0):
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

#[test]
fn return_tailcall_upvalue() {
    assert_listing(
        "local x; local f = function() return x end; return f()",
        "
main <stdin:0,0> (7 instructions)
0+ params, 3 slots, 1 upvalue, 2 locals, 0 constants, 1 function
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tLOADNIL  \t0 0\t; 1 out
\t3\t[1]\tCLOSURE  \t1 0
\t4\t[1]\tMOVE     \t2 1
\t5\t[1]\tTAILCALL \t2 1 1k\t; 0 in
\t6\t[1]\tRETURN   \t2 0 1k\t; all out
\t7\t[1]\tRETURN   \t2 1 1k\t; 0 out
constants (0):
locals (2):
\t0\tx\t3\t8
\t1\tf\t4\t8
upvalues (1):
\t0\t_ENV\t1\t0

function <stdin:1,1> (3 instructions)
0 params, 2 slots, 1 upvalue, 0 locals, 0 constants, 0 functions
\t1\t[1]\tGETUPVAL \t0 0\t; x
\t2\t[1]\tRETURN1  \t0
\t3\t[1]\tRETURN0  \t
constants (0):
locals (0):
upvalues (1):
\t0\tx\t1\t0
",
    );
}

#[test]
fn goto_close_backward() {
    assert_listing(
        "::L:: local x; f = function() return x end; goto L",
        "
main <stdin:0,0> (7 instructions)
0+ params, 2 slots, 1 upvalue, 1 local, 1 constant, 1 function
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tLOADNIL  \t0 0\t; 1 out
\t3\t[1]\tCLOSURE  \t1 0
\t4\t[1]\tSETTABUP \t0 0 1\t; _ENV \"f\"
\t5\t[1]\tCLOSE    \t0
\t6\t[1]\tJMP      \t-5\t; to 2
\t7\t[1]\tRETURN   \t1 1 1k\t; 0 out
constants (1):
\t0\tS\t\"f\"
locals (1):
\t0\tx\t3\t8
upvalues (1):
\t0\t_ENV\t1\t0

function <stdin:1,1> (3 instructions)
0 params, 2 slots, 1 upvalue, 0 locals, 0 constants, 0 functions
\t1\t[1]\tGETUPVAL \t0 0\t; x
\t2\t[1]\tRETURN1  \t0
\t3\t[1]\tRETURN0  \t
constants (0):
locals (0):
upvalues (1):
\t0\tx\t1\t0
",
    );
}

#[test]
fn goto_close_export() {
    assert_listing(
        "do local x; f = function() return x end; goto L end; ::L:: x = 1",
        "
main <stdin:0,0> (9 instructions)
0+ params, 2 slots, 1 upvalue, 1 local, 3 constants, 1 function
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tLOADNIL  \t0 0\t; 1 out
\t3\t[1]\tCLOSURE  \t1 0
\t4\t[1]\tSETTABUP \t0 0 1\t; _ENV \"f\"
\t5\t[1]\tCLOSE    \t0
\t6\t[1]\tJMP      \t1\t; to 8
\t7\t[1]\tCLOSE    \t0
\t8\t[1]\tSETTABUP \t0 1 2k\t; _ENV \"x\" 1
\t9\t[1]\tRETURN   \t0 1 1k\t; 0 out
constants (3):
\t0\tS\t\"f\"
\t1\tS\t\"x\"
\t2\tI\t1
locals (1):
\t0\tx\t3\t8
upvalues (1):
\t0\t_ENV\t1\t0

function <stdin:1,1> (3 instructions)
0 params, 2 slots, 1 upvalue, 0 locals, 0 constants, 0 functions
\t1\t[1]\tGETUPVAL \t0 0\t; x
\t2\t[1]\tRETURN1  \t0
\t3\t[1]\tRETURN0  \t
constants (0):
locals (0):
upvalues (1):
\t0\tx\t1\t0
",
    );
}

#[test]
fn goto_close_same_scope() {
    assert_listing(
        "local x; f = function() return x end; goto L; ::L:: x = 1",
        "
main <stdin:0,0> (8 instructions)
0+ params, 2 slots, 1 upvalue, 1 local, 1 constant, 1 function
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tLOADNIL  \t0 0\t; 1 out
\t3\t[1]\tCLOSURE  \t1 0
\t4\t[1]\tSETTABUP \t0 0 1\t; _ENV \"f\"
\t5\t[1]\tJMP      \t1\t; to 7
\t6\t[1]\tCLOSE    \t0
\t7\t[1]\tLOADI    \t0 1
\t8\t[1]\tRETURN   \t1 1 1k\t; 0 out
constants (1):
\t0\tS\t\"f\"
locals (1):
\t0\tx\t3\t9
upvalues (1):
\t0\t_ENV\t1\t0

function <stdin:1,1> (3 instructions)
0 params, 2 slots, 1 upvalue, 0 locals, 0 constants, 0 functions
\t1\t[1]\tGETUPVAL \t0 0\t; x
\t2\t[1]\tRETURN1  \t0
\t3\t[1]\tRETURN0  \t
constants (0):
locals (0):
upvalues (1):
\t0\tx\t1\t0
",
    );
}

#[test]
fn repeat_close_upvalues() {
    assert_listing(
        "repeat local x = a; f = function() return x end until x",
        "
main <stdin:0,0> (11 instructions)
0+ params, 2 slots, 1 upvalue, 1 local, 2 constants, 1 function
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tGETTABUP \t0 0 0\t; _ENV \"a\"
\t3\t[1]\tCLOSURE  \t1 0
\t4\t[1]\tSETTABUP \t0 1 1\t; _ENV \"f\"
\t5\t[1]\tTEST     \t0 0
\t6\t[1]\tJMP      \t1\t; to 8
\t7\t[1]\tJMP      \t2\t; to 10
\t8\t[1]\tCLOSE    \t0
\t9\t[1]\tJMP      \t-8\t; to 2
\t10\t[1]\tCLOSE    \t0
\t11\t[1]\tRETURN   \t0 1 1k\t; 0 out
constants (2):
\t0\tS\t\"a\"
\t1\tS\t\"f\"
locals (1):
\t0\tx\t3\t11
upvalues (1):
\t0\t_ENV\t1\t0

function <stdin:1,1> (3 instructions)
0 params, 2 slots, 1 upvalue, 0 locals, 0 constants, 0 functions
\t1\t[1]\tGETUPVAL \t0 0\t; x
\t2\t[1]\tRETURN1  \t0
\t3\t[1]\tRETURN0  \t
constants (0):
locals (0):
upvalues (1):
\t0\tx\t1\t0
",
    );
}

#[test]
fn while_close_upvalues() {
    assert_listing(
        "while a do local x; f = function() return x end; break end",
        "
main <stdin:0,0> (12 instructions)
0+ params, 2 slots, 1 upvalue, 1 local, 2 constants, 1 function
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tGETTABUP \t0 0 0\t; _ENV \"a\"
\t3\t[1]\tTEST     \t0 0
\t4\t[1]\tJMP      \t7\t; to 12
\t5\t[1]\tLOADNIL  \t0 0\t; 1 out
\t6\t[1]\tCLOSURE  \t1 0
\t7\t[1]\tSETTABUP \t0 1 1\t; _ENV \"f\"
\t8\t[1]\tCLOSE    \t0
\t9\t[1]\tJMP      \t2\t; to 12
\t10\t[1]\tCLOSE    \t0
\t11\t[1]\tJMP      \t-10\t; to 2
\t12\t[1]\tRETURN   \t0 1 1k\t; 0 out
constants (2):
\t0\tS\t\"a\"
\t1\tS\t\"f\"
locals (1):
\t0\tx\t6\t11
upvalues (1):
\t0\t_ENV\t1\t0

function <stdin:1,1> (3 instructions)
0 params, 2 slots, 1 upvalue, 0 locals, 0 constants, 0 functions
\t1\t[1]\tGETUPVAL \t0 0\t; x
\t2\t[1]\tRETURN1  \t0
\t3\t[1]\tRETURN0  \t
constants (0):
locals (0):
upvalues (1):
\t0\tx\t1\t0
",
    );
}

#[test]
fn numeric_for_close() {
    assert_listing(
        "for i = 1,3 do f = function() return i end end",
        "
main <stdin:0,0> (10 instructions)
0+ params, 4 slots, 1 upvalue, 3 locals, 1 constant, 1 function
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tLOADI    \t0 1
\t3\t[1]\tLOADI    \t1 3
\t4\t[1]\tLOADI    \t2 1
\t5\t[1]\tFORPREP  \t0 3\t; exit to 10
\t6\t[1]\tCLOSURE  \t3 0
\t7\t[1]\tSETTABUP \t0 0 3\t; _ENV \"f\"
\t8\t[1]\tCLOSE    \t2
\t9\t[1]\tFORLOOP  \t0 4\t; to 6
\t10\t[1]\tRETURN   \t0 1 1k\t; 0 out
constants (1):
\t0\tS\t\"f\"
locals (3):
\t0\t(for state)\t5\t10
\t1\t(for state)\t5\t10
\t2\ti\t6\t9
upvalues (1):
\t0\t_ENV\t1\t0

function <stdin:1,1> (3 instructions)
0 params, 2 slots, 1 upvalue, 0 locals, 0 constants, 0 functions
\t1\t[1]\tGETUPVAL \t0 0\t; i
\t2\t[1]\tRETURN1  \t0
\t3\t[1]\tRETURN0  \t
constants (0):
locals (0):
upvalues (1):
\t0\ti\t1\t2
",
    );
}

#[test]
fn goto_close_tbc() {
    assert_listing(
        "do local x <close> = resource; goto L end; ::L:: x = 1",
        "
main <stdin:0,0> (8 instructions)
0+ params, 2 slots, 1 upvalue, 1 local, 3 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tGETTABUP \t0 0 0\t; _ENV \"resource\"
\t3\t[1]\tTBC      \t0
\t4\t[1]\tCLOSE    \t0
\t5\t[1]\tJMP      \t1\t; to 7
\t6\t[1]\tCLOSE    \t0
\t7\t[1]\tSETTABUP \t0 1 2k\t; _ENV \"x\" 1
\t8\t[1]\tRETURN   \t0 1 1k\t; 0 out
constants (3):
\t0\tS\t\"resource\"
\t1\tS\t\"x\"
\t2\tI\t1
locals (1):
\t0\tx\t3\t7
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

#[test]
fn goto_close_endlabel() {
    assert_listing(
        "do goto L; local x <close> = resource; ::L:: end",
        "
main <stdin:0,0> (7 instructions)
0+ params, 2 slots, 1 upvalue, 1 local, 1 constant, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tJMP      \t3\t; to 6
\t3\t[1]\tCLOSE    \t0
\t4\t[1]\tGETTABUP \t0 0 0\t; _ENV \"resource\"
\t5\t[1]\tTBC      \t0
\t6\t[1]\tCLOSE    \t0
\t7\t[1]\tRETURN   \t0 1 1k\t; 0 out
constants (1):
\t0\tS\t\"resource\"
locals (1):
\t0\tx\t5\t7
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

#[test]
fn repeat_close_tbc() {
    assert_listing(
        "repeat local x <close> = resource until x",
        "
main <stdin:0,0> (10 instructions)
0+ params, 2 slots, 1 upvalue, 1 local, 1 constant, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tGETTABUP \t0 0 0\t; _ENV \"resource\"
\t3\t[1]\tTBC      \t0
\t4\t[1]\tTEST     \t0 0
\t5\t[1]\tJMP      \t1\t; to 7
\t6\t[1]\tJMP      \t2\t; to 9
\t7\t[1]\tCLOSE    \t0
\t8\t[1]\tJMP      \t-7\t; to 2
\t9\t[1]\tCLOSE    \t0
\t10\t[1]\tRETURN   \t0 1 1k\t; 0 out
constants (1):
\t0\tS\t\"resource\"
locals (1):
\t0\tx\t3\t10
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

#[test]
fn return_close() {
    assert_listing(
        "local x <close> = resource; return x",
        "
main <stdin:0,0> (5 instructions)
0+ params, 2 slots, 1 upvalue, 1 local, 1 constant, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tGETTABUP \t0 0 0\t; _ENV \"resource\"
\t3\t[1]\tTBC      \t0
\t4\t[1]\tRETURN   \t0 2 1k\t; 1 out
\t5\t[1]\tRETURN   \t1 1 1k\t; 0 out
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
fn return_call_inside_tbc() {
    assert_listing(
        "local x <close> = resource; return f()",
        "
main <stdin:0,0> (7 instructions)
0+ params, 2 slots, 1 upvalue, 1 local, 2 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tGETTABUP \t0 0 0\t; _ENV \"resource\"
\t3\t[1]\tTBC      \t0
\t4\t[1]\tGETTABUP \t1 0 1\t; _ENV \"f\"
\t5\t[1]\tCALL     \t1 1 0\t; 0 in all out
\t6\t[1]\tRETURN   \t1 0 1k\t; all out
\t7\t[1]\tRETURN   \t1 1 1k\t; 0 out
constants (2):
\t0\tS\t\"resource\"
\t1\tS\t\"f\"
locals (1):
\t0\tx\t3\t8
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

#[test]
fn goto_hidden_inner() {
    assert_eq!(
        compile_err("goto l1; do ::l1:: end"),
        "stdin:1: no visible label 'l1' for <goto> at line 1"
    );
}

#[test]
fn goto_hidden_finished() {
    assert_eq!(
        compile_err("do ::l1:: end goto l1;"),
        "stdin:1: no visible label 'l1' for <goto> at line 1"
    );
}

#[test]
fn label_duplicate_run() {
    assert_eq!(
        compile_err("::l1:: ::l1::"),
        "stdin:1: label 'l1' already defined on line 1"
    );
}

#[test]
fn label_duplicate_outer() {
    assert_eq!(
        compile_err("::l1:: do ::l1:: end"),
        "stdin:1: label 'l1' already defined on line 1"
    );
}

#[test]
fn label_duplicate_multiline() {
    assert_eq!(
        compile_err(
            "::A:: a = 1
::A::
"
        ),
        "stdin:2: label 'A' already defined on line 1"
    );
}

#[test]
fn label_run_error_line() {
    assert_eq!(
        compile_err(
            "::L::
::L::
;
::M::
;
x = 1"
        ),
        "stdin:5: label 'L' already defined on line 2"
    );
}

#[test]
fn goto_local_scope() {
    assert_eq!(
        compile_err("goto l1; local aa ::l1:: ::l2:: x = 3"),
        "stdin:1: <goto l1> at line 1 jumps into the scope of 'aa'"
    );
}

#[test]
fn goto_local_scope_export() {
    assert_eq!(
        compile_err(
            "do local bb,cc; goto l1; end
local aa
::l1:: x = 3"
        ),
        "stdin:3: <goto l1> at line 1 jumps into the scope of 'aa'"
    );
}

#[test]
fn goto_repeat_scope() {
    assert_eq!(
        compile_err(
            "repeat
 if x then goto cont end
 local xuxu = 10
 ::cont::
until xuxu"
        ),
        "stdin:5: <goto cont> at line 2 jumps into the scope of 'xuxu'"
    );
}

#[test]
fn goto_before_return() {
    assert_eq!(
        compile_err("goto L; local x; ::L:: return"),
        "stdin:1: <goto L> at line 1 jumps into the scope of 'x'"
    );
}

#[test]
fn goto_undefined_multiline() {
    assert_eq!(
        compile_err(
            "a = 1
goto A
do ::A:: end"
        ),
        "stdin:3: no visible label 'A' for <goto> at line 2"
    );
}

#[test]
fn goto_line_separate_name() {
    assert_eq!(
        compile_err(
            "goto
L
x = 1"
        ),
        "stdin:3: no visible label 'L' for <goto> at line 1"
    );
}

#[test]
fn numeric_for_readonly() {
    assert_eq!(
        compile_err("for i = 1,10 do i = 10 end"),
        "stdin:1: attempt to assign to const variable 'i'"
    );
}

#[test]
fn numeric_for_readonly_line() {
    assert_eq!(
        compile_err(
            "for i = 1,10 do
 i
 = 10
end"
        ),
        "stdin:2: attempt to assign to const variable 'i'"
    );
}

#[test]
fn generic_for_readonly() {
    assert_eq!(
        compile_err("for v,k in iter do v = 10 end"),
        "stdin:1: attempt to assign to const variable 'v'"
    );
}

#[test]
fn goto_global_scope() {
    assert_eq!(
        compile_err("goto l2; global *; ::l1:: ::l2:: x = 3"),
        "stdin:1: <goto l2> at line 1 jumps into the scope of '*'"
    );
}

#[test]
fn goto_named_global_scope() {
    assert_eq!(
        compile_err("goto L; global x; ::L:: x = 1"),
        "stdin:1: <goto L> at line 1 jumps into the scope of 'x'"
    );
}

#[test]
fn goto_separate_function() {
    assert_eq!(
        compile_err("goto L; local function f() ::L:: end"),
        "stdin:1: no visible label 'L' for <goto> at line 1"
    );
}

#[test]
fn assign_const_local() {
    assert_eq!(
        compile_err("local x <const> = 1; x = 2"),
        "stdin:1: attempt to assign to const variable 'x'"
    );
}

#[test]
fn assign_const_function() {
    assert_eq!(
        compile_err("local x <const> = 1; function x() end"),
        "stdin:1: attempt to assign to const variable 'x'"
    );
}

#[test]
fn assign_readonly_vararg() {
    assert_eq!(
        compile_err("return function(...t) t = 1 end"),
        "stdin:1: attempt to assign to const variable 't'"
    );
}

/// Resolve after a captured inner local has left scope. The close must
/// preserve the outer local, and the jump must still reach the outer label.
/// Uses the foundation's real upvalue resolver without needing #31's body.
#[test]
fn exported_goto_closes_only_exited_upvalues() {
    use crate::compile::Compiler;
    use crate::compile::code::{ExpDesc, ExpKind};
    use crate::compile::opcodes::{OpCode, arg_a, arg_k, arg_sj, get_opcode};

    let mut c = Compiler::new(super::CHUNK);
    c.open_func(0);
    c.new_localvar(b"outer").unwrap();
    c.adjustlocalvars(1).unwrap();
    c.reserveregs(1).unwrap();
    c.enterblock(0);
    c.new_localvar(b"inner").unwrap();
    c.adjustlocalvars(1).unwrap();
    c.reserveregs(1).unwrap();
    c.open_func(1);
    let mut e = ExpDesc::new(ExpKind::Void);
    c.buildvar(b"inner", &mut e).unwrap();
    assert!(matches!(e.k, ExpKind::Upval(0)));
    c.close_func().unwrap();
    c.newgotoentry(b"L", 1).unwrap();
    c.leaveblock().unwrap();
    c.createlabel(b"L", 1, false).unwrap();
    let target = c.pc();
    let proto = c.close_func().unwrap();
    assert_eq!(get_opcode(proto.code[0]), OpCode::Close);
    assert_eq!(arg_a(proto.code[0]), 1); // retain register 0 (outer)
    assert_eq!(get_opcode(proto.code[1]), OpCode::Jmp);
    assert_eq!(2 + arg_sj(proto.code[1]), target);
    assert_eq!(get_opcode(proto.code[target as usize]), OpCode::Return);
    assert_eq!(arg_k(proto.code[target as usize]), 1);
}

/// A backward jump in the same block closes a captured local declared
/// after its label, even though there was no inner block to export it.
#[test]
fn backward_goto_closes_later_upvalues() {
    use crate::compile::Compiler;
    use crate::compile::code::{ExpDesc, ExpKind};
    use crate::compile::opcodes::{OpCode, arg_a, arg_sj, get_opcode};

    let mut c = Compiler::new(super::CHUNK);
    c.open_func(0);
    c.createlabel(b"L", 1, false).unwrap();
    c.new_localvar(b"x").unwrap();
    c.adjustlocalvars(1).unwrap();
    c.reserveregs(1).unwrap();
    c.open_func(1);
    c.buildvar(b"x", &mut ExpDesc::new(ExpKind::Void)).unwrap();
    c.close_func().unwrap();
    // Put an instruction at the label so finaltarget does not chase a cycle.
    c.code_abc(OpCode::Move, 0, 0, 0);
    c.newgotoentry(b"L", 1).unwrap();
    let proto = c.close_func().unwrap();
    assert_eq!(get_opcode(proto.code[1]), OpCode::Close);
    assert_eq!(arg_a(proto.code[1]), 0);
    assert_eq!(get_opcode(proto.code[2]), OpCode::Jmp);
    assert_eq!(3 + arg_sj(proto.code[2]), 0);
}

/// Collective declarations count for goto scope even without a register.
/// Exercises the label error independently of #33's declaration parser.
#[test]
fn goto_scope_checks_collective_declaration() {
    use crate::compile::Compiler;
    use crate::compile::proto::VarKind;

    let mut c = Compiler::new(super::CHUNK);
    c.open_func(0);
    c.newgotoentry(b"L", 1).unwrap();
    c.new_varkind(None, VarKind::Global).unwrap();
    c.fs_mut().nactvar += 1;
    c.createlabel(b"L", 1, false).unwrap();
    let err = c.close_func().unwrap_err();
    assert_eq!(
        err.message(),
        b"stdin:1: <goto L> at line 1 jumps into the scope of '*'"
    );
}
