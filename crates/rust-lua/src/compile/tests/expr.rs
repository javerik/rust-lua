//! Tests for expressions, operators, constant folding and function bodies
//! (#31) against `luac5.5` listings. See `mod.rs` for how the expected
//! listings are generated.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use super::*;

/// Checks the lines of the listing of `src` that contain one of the
/// strings in `keep` against `expected`, for sources whose full listing is
/// too long to embed. `expected` is the `luac5.5` listing filtered the same
/// way (`grep -F -e …`).
#[track_caller]
fn assert_listing_lines(src: &str, keep: &[&str], expected: &str) {
    let listing = listing_ok(src);
    let mut actual = String::new();
    for line in listing.split('\n') {
        if keep.iter().any(|k| line.contains(k)) {
            actual.push_str(line);
            actual.push('\n');
        }
    }
    assert_eq!(actual, expected, "filtered listing of {src:?}");
}

// ---------------------------------------------------------------------------
// Unary operators

/// `-`, `~`, `not` and `#` on a register: one instruction each, at the
/// operator's line.
#[test]
fn unary_operators() {
    assert_listing(
        "local a = ...\nreturn -a, ~a, not a, #a",
        "
main <stdin:0,0> (8 instructions)
0+ params, 5 slots, 1 upvalue, 1 local, 0 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tVARARG   \t0 0 2\t; 1 out
\t3\t[2]\tUNM      \t1 0
\t4\t[2]\tBNOT     \t2 0
\t5\t[2]\tNOT      \t3 0
\t6\t[2]\tLEN      \t4 0
\t7\t[2]\tRETURN   \t1 5 1\t; 4 out
\t8\t[2]\tRETURN   \t1 1 1\t; 0 out
constants (0):
locals (1):
\t0\ta\t3\t9
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

/// Unary operators on constants are folded, except where the result would
/// be -0.0 (`-0.0`, `-(0.0)`) or `~` of a float without an integer value.
/// `not` of a constant is always folded.
#[test]
fn unary_folding() {
    assert_listing(
        "return -1, - -2, ~0, -1.5, -0.0, -(0.0), ~1.5, ~2.0, -(-9223372036854775807 - 1), not nil, not false, not 0, not \"x\", not true",
        "
main <stdin:0,0> (20 instructions)
0+ params, 14 slots, 1 upvalue, 0 locals, 3 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tLOADI    \t0 -1
\t3\t[1]\tLOADI    \t1 2
\t4\t[1]\tLOADI    \t2 -1
\t5\t[1]\tLOADK    \t3 0\t; -1.5
\t6\t[1]\tLOADF    \t4 0
\t7\t[1]\tUNM      \t4 4
\t8\t[1]\tLOADF    \t5 0
\t9\t[1]\tUNM      \t5 5
\t10\t[1]\tLOADK    \t6 1\t; 1.5
\t11\t[1]\tBNOT     \t6 6
\t12\t[1]\tLOADI    \t7 -3
\t13\t[1]\tLOADK    \t8 2\t; -9223372036854775808
\t14\t[1]\tLOADTRUE \t9
\t15\t[1]\tLOADTRUE \t10
\t16\t[1]\tLOADFALSE\t11
\t17\t[1]\tLOADFALSE\t12
\t18\t[1]\tLOADFALSE\t13
\t19\t[1]\tRETURN   \t0 15 1\t; 14 out
\t20\t[1]\tRETURN   \t0 1 1\t; 0 out
constants (3):
\t0\tF\t-1.5
\t1\tF\t1.5
\t2\tI\t-9223372036854775808
locals (0):
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

/// `not` of a comparison inverts its jump; `not not` gives the value back.
#[test]
fn not_of_comparison() {
    assert_listing(
        "local a, b = ...\nreturn not (a == b), not not a, not (a < 1)",
        "
main <stdin:0,0> (14 instructions)
0+ params, 5 slots, 1 upvalue, 2 locals, 0 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tVARARG   \t0 0 3\t; 2 out
\t3\t[2]\tEQ       \t0 1 0
\t4\t[2]\tJMP      \t1\t; to 6
\t5\t[2]\tLFALSESKIP\t2
\t6\t[2]\tLOADTRUE \t2
\t7\t[2]\tNOT      \t3 0
\t8\t[2]\tNOT      \t3 3
\t9\t[2]\tLTI      \t0 1 0
\t10\t[2]\tJMP      \t1\t; to 12
\t11\t[2]\tLFALSESKIP\t4
\t12\t[2]\tLOADTRUE \t4
\t13\t[2]\tRETURN   \t2 4 1\t; 3 out
\t14\t[2]\tRETURN   \t2 1 1\t; 0 out
constants (0):
locals (2):
\t0\ta\t3\t15
\t1\tb\t3\t15
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

/// Operands that are not in registers are loaded first.
#[test]
fn unary_on_upvalue_and_field() {
    assert_listing(
        "local t = ...\nreturn -t.x, #t[1], not t.y, -g",
        "
main <stdin:0,0> (12 instructions)
0+ params, 5 slots, 1 upvalue, 1 local, 3 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tVARARG   \t0 0 2\t; 1 out
\t3\t[2]\tGETFIELD \t1 0 0\t; \"x\"
\t4\t[2]\tUNM      \t1 1
\t5\t[2]\tGETI     \t2 0 1
\t6\t[2]\tLEN      \t2 2
\t7\t[2]\tGETFIELD \t3 0 1\t; \"y\"
\t8\t[2]\tNOT      \t3 3
\t9\t[2]\tGETTABUP \t4 0 2\t; _ENV \"g\"
\t10\t[2]\tUNM      \t4 4
\t11\t[2]\tRETURN   \t1 5 1\t; 4 out
\t12\t[2]\tRETURN   \t1 1 1\t; 0 out
constants (3):
\t0\tS\t\"x\"
\t1\tS\t\"y\"
\t2\tS\t\"g\"
locals (1):
\t0\tt\t3\t13
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

// ---------------------------------------------------------------------------
// Arithmetic and bitwise operators

/// Every arithmetic and bitwise operator over two registers, each followed
/// by its `MMBIN`.
#[test]
fn arith_registers() {
    assert_listing(
        "local a, b = ...\nreturn a + b, a - b, a * b, a / b, a % b, a ^ b, a // b, a & b, a | b, a ~ b, a << b, a >> b",
        "
main <stdin:0,0> (28 instructions)
0+ params, 14 slots, 1 upvalue, 2 locals, 0 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tVARARG   \t0 0 3\t; 2 out
\t3\t[2]\tADD      \t2 0 1
\t4\t[2]\tMMBIN    \t0 1 6\t; __add
\t5\t[2]\tSUB      \t3 0 1
\t6\t[2]\tMMBIN    \t0 1 7\t; __sub
\t7\t[2]\tMUL      \t4 0 1
\t8\t[2]\tMMBIN    \t0 1 8\t; __mul
\t9\t[2]\tDIV      \t5 0 1
\t10\t[2]\tMMBIN    \t0 1 11\t; __div
\t11\t[2]\tMOD      \t6 0 1
\t12\t[2]\tMMBIN    \t0 1 9\t; __mod
\t13\t[2]\tPOW      \t7 0 1
\t14\t[2]\tMMBIN    \t0 1 10\t; __pow
\t15\t[2]\tIDIV     \t8 0 1
\t16\t[2]\tMMBIN    \t0 1 12\t; __idiv
\t17\t[2]\tBAND     \t9 0 1
\t18\t[2]\tMMBIN    \t0 1 13\t; __band
\t19\t[2]\tBOR      \t10 0 1
\t20\t[2]\tMMBIN    \t0 1 14\t; __bor
\t21\t[2]\tBXOR     \t11 0 1
\t22\t[2]\tMMBIN    \t0 1 15\t; __bxor
\t23\t[2]\tSHL      \t12 0 1
\t24\t[2]\tMMBIN    \t0 1 16\t; __shl
\t25\t[2]\tSHR      \t13 0 1
\t26\t[2]\tMMBIN    \t0 1 17\t; __shr
\t27\t[2]\tRETURN   \t2 13 1\t; 12 out
\t28\t[2]\tRETURN   \t2 1 1\t; 0 out
constants (0):
locals (2):
\t0\ta\t3\t29
\t1\tb\t3\t29
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

/// Immediate (`ADDI`, `SHRI`, `SHLI`) and constant (`…K`) operands, with
/// the `MMBINI`/`MMBINK` that follow and the flip bit when the constant was
/// the first operand.
#[test]
fn arith_immediate_and_k() {
    assert_listing(
        "local a = ...\nreturn a + 1, 1 + a, a - 1, a * 2, 2 * a, a / 2, a % 3, a ^ 2, a // 4, a & 1, 1 & a, a | 0xff, a ~ 3, a << 2, 2 << a, a >> 3, 3 >> a, a << -2",
        "
main <stdin:0,0> (41 instructions)
0+ params, 19 slots, 1 upvalue, 1 local, 5 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tVARARG   \t0 0 2\t; 1 out
\t3\t[2]\tADDI     \t1 0 1
\t4\t[2]\tMMBINI   \t0 1 6 0\t; __add
\t5\t[2]\tADDI     \t2 0 1
\t6\t[2]\tMMBINI   \t0 1 6 1\t; __add flip
\t7\t[2]\tADDI     \t3 0 -1
\t8\t[2]\tMMBINI   \t0 1 7 0\t; __sub
\t9\t[2]\tMULK     \t4 0 0\t; 2
\t10\t[2]\tMMBINK   \t0 0 8 0\t; __mul 2
\t11\t[2]\tMULK     \t5 0 0\t; 2
\t12\t[2]\tMMBINK   \t0 0 8 1\t; __mul 2 flip
\t13\t[2]\tDIVK     \t6 0 0\t; 2
\t14\t[2]\tMMBINK   \t0 0 11 0\t; __div 2
\t15\t[2]\tMODK     \t7 0 1\t; 3
\t16\t[2]\tMMBINK   \t0 1 9 0\t; __mod 3
\t17\t[2]\tPOWK     \t8 0 0\t; 2
\t18\t[2]\tMMBINK   \t0 0 10 0\t; __pow 2
\t19\t[2]\tIDIVK    \t9 0 2\t; 4
\t20\t[2]\tMMBINK   \t0 2 12 0\t; __idiv 4
\t21\t[2]\tBANDK    \t10 0 3\t; 1
\t22\t[2]\tMMBINK   \t0 3 13 0\t; __band 1
\t23\t[2]\tBANDK    \t11 0 3\t; 1
\t24\t[2]\tMMBINK   \t0 3 13 1\t; __band 1 flip
\t25\t[2]\tBORK     \t12 0 4\t; 255
\t26\t[2]\tMMBINK   \t0 4 14 0\t; __bor 255
\t27\t[2]\tBXORK    \t13 0 1\t; 3
\t28\t[2]\tMMBINK   \t0 1 15 0\t; __bxor 3
\t29\t[2]\tSHRI     \t14 0 -2
\t30\t[2]\tMMBINI   \t0 2 16 0\t; __shl
\t31\t[2]\tSHLI     \t15 0 2
\t32\t[2]\tMMBINI   \t0 2 16 1\t; __shl flip
\t33\t[2]\tSHRI     \t16 0 3
\t34\t[2]\tMMBINI   \t0 3 17 0\t; __shr
\t35\t[2]\tLOADI    \t17 3
\t36\t[2]\tSHR      \t17 17 0
\t37\t[2]\tMMBIN    \t17 0 17\t; __shr
\t38\t[2]\tSHRI     \t18 0 2
\t39\t[2]\tMMBINI   \t0 -2 16 0\t; __shl
\t40\t[2]\tRETURN   \t1 19 1\t; 18 out
\t41\t[2]\tRETURN   \t1 1 1\t; 0 out
constants (5):
\t0\tI\t2
\t1\tI\t3
\t2\tI\t4
\t3\tI\t1
\t4\tI\t255
locals (1):
\t0\ta\t3\t42
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

/// Integers outside the `sC` range become constants; floats are constants
/// even when integral; `a - 128` cannot be `ADDI` because 128 has no
/// negation in range.
#[test]
fn arith_constant_ranges() {
    assert_listing(
        "local a = ...\nreturn a + 127, a + 128, a + -127, a + -128, a - 127, a - 128, a - -127, a + 1000, a + 1.5, a + 2.0, a * 1.5, 2.5 * a, a >> 128, a << 127, a << 128, 128 << a, a & 1.0, 1.5 | a",
        "
main <stdin:0,0> (43 instructions)
0+ params, 19 slots, 1 upvalue, 1 local, 6 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tVARARG   \t0 0 2\t; 1 out
\t3\t[2]\tADDI     \t1 0 127
\t4\t[2]\tMMBINI   \t0 127 6 0\t; __add
\t5\t[2]\tADDI     \t2 0 128
\t6\t[2]\tMMBINI   \t0 128 6 0\t; __add
\t7\t[2]\tADDI     \t3 0 -127
\t8\t[2]\tMMBINI   \t0 -127 6 0\t; __add
\t9\t[2]\tADDK     \t4 0 0\t; -128
\t10\t[2]\tMMBINK   \t0 0 6 0\t; __add -128
\t11\t[2]\tADDI     \t5 0 -127
\t12\t[2]\tMMBINI   \t0 127 7 0\t; __sub
\t13\t[2]\tSUBK     \t6 0 1\t; 128
\t14\t[2]\tMMBINK   \t0 1 7 0\t; __sub 128
\t15\t[2]\tADDI     \t7 0 127
\t16\t[2]\tMMBINI   \t0 -127 7 0\t; __sub
\t17\t[2]\tADDK     \t8 0 2\t; 1000
\t18\t[2]\tMMBINK   \t0 2 6 0\t; __add 1000
\t19\t[2]\tADDK     \t9 0 3\t; 1.5
\t20\t[2]\tMMBINK   \t0 3 6 0\t; __add 1.5
\t21\t[2]\tADDK     \t10 0 4\t; 2.0
\t22\t[2]\tMMBINK   \t0 4 6 0\t; __add 2.0
\t23\t[2]\tMULK     \t11 0 3\t; 1.5
\t24\t[2]\tMMBINK   \t0 3 8 0\t; __mul 1.5
\t25\t[2]\tMULK     \t12 0 5\t; 2.5
\t26\t[2]\tMMBINK   \t0 5 8 1\t; __mul 2.5 flip
\t27\t[2]\tSHRI     \t13 0 128
\t28\t[2]\tMMBINI   \t0 128 17 0\t; __shr
\t29\t[2]\tSHRI     \t14 0 -127
\t30\t[2]\tMMBINI   \t0 127 16 0\t; __shl
\t31\t[2]\tLOADI    \t15 128
\t32\t[2]\tSHL      \t15 0 15
\t33\t[2]\tMMBIN    \t0 15 16\t; __shl
\t34\t[2]\tSHLI     \t16 0 128
\t35\t[2]\tMMBINI   \t0 128 16 1\t; __shl flip
\t36\t[2]\tLOADF    \t17 1
\t37\t[2]\tBAND     \t17 0 17
\t38\t[2]\tMMBIN    \t0 17 13\t; __band
\t39\t[2]\tLOADK    \t18 3\t; 1.5
\t40\t[2]\tBOR      \t18 18 0
\t41\t[2]\tMMBIN    \t18 0 14\t; __bor
\t42\t[2]\tRETURN   \t1 19 1\t; 18 out
\t43\t[2]\tRETURN   \t1 1 1\t; 0 out
constants (6):
\t0\tI\t-128
\t1\tI\t128
\t2\tI\t1000
\t3\tF\t1.5
\t4\tF\t2.0
\t5\tF\t2.5
locals (1):
\t0\ta\t3\t44
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

/// Non-numeric constants are put into registers.
#[test]
fn repeated_float_constants_are_shared() {
    let listing = listing_ok("return 1.5, 1.5, 1.5");
    assert_eq!(listing.matches("\tF\t1.5").count(), 1, "{listing}");
    assert_eq!(listing.matches("LOADK").count(), 3, "{listing}");
}

#[test]
fn arith_non_numeric_constants() {
    assert_listing(
        "local a = ...\nreturn a + \"1\", \"2\" * a, a + nil, true - a, a .. 1",
        "
main <stdin:0,0> (19 instructions)
0+ params, 7 slots, 1 upvalue, 1 local, 2 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tVARARG   \t0 0 2\t; 1 out
\t3\t[2]\tLOADK    \t1 0\t; \"1\"
\t4\t[2]\tADD      \t1 0 1
\t5\t[2]\tMMBIN    \t0 1 6\t; __add
\t6\t[2]\tLOADK    \t2 1\t; \"2\"
\t7\t[2]\tMUL      \t2 2 0
\t8\t[2]\tMMBIN    \t2 0 8\t; __mul
\t9\t[2]\tLOADNIL  \t3 0\t; 1 out
\t10\t[2]\tADD      \t3 0 3
\t11\t[2]\tMMBIN    \t0 3 6\t; __add
\t12\t[2]\tLOADTRUE \t4
\t13\t[2]\tSUB      \t4 4 0
\t14\t[2]\tMMBIN    \t4 0 7\t; __sub
\t15\t[2]\tMOVE     \t5 0
\t16\t[2]\tLOADI    \t6 1
\t17\t[2]\tCONCAT   \t5 2
\t18\t[2]\tRETURN   \t1 6 1\t; 5 out
\t19\t[2]\tRETURN   \t1 1 1\t; 0 out
constants (2):
\t0\tS\t\"1\"
\t1\tS\t\"2\"
locals (1):
\t0\ta\t3\t20
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

/// Operands that are upvalues, globals, fields and calls.
#[test]
fn arith_mixed_kinds() {
    assert_listing(
        "local a = ...\nreturn function() return a + g, g * a.x, a[1] - g(), (g()) / a end",
        "
main <stdin:0,0> (5 instructions)
0+ params, 2 slots, 1 upvalue, 1 local, 0 constants, 1 function
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tVARARG   \t0 0 2\t; 1 out
\t3\t[2]\tCLOSURE  \t1 0
\t4\t[2]\tRETURN   \t1 2 1k\t; 1 out
\t5\t[2]\tRETURN   \t1 1 1k\t; 0 out
constants (0):
locals (1):
\t0\ta\t3\t6
upvalues (1):
\t0\t_ENV\t1\t0

function <stdin:2,2> (21 instructions)
0 params, 5 slots, 2 upvalues, 0 locals, 2 constants, 0 functions
\t1\t[2]\tGETUPVAL \t0 0\t; a
\t2\t[2]\tGETTABUP \t1 1 0\t; _ENV \"g\"
\t3\t[2]\tADD      \t0 0 1
\t4\t[2]\tMMBIN    \t0 1 6\t; __add
\t5\t[2]\tGETTABUP \t1 1 0\t; _ENV \"g\"
\t6\t[2]\tGETTABUP \t2 0 1\t; a \"x\"
\t7\t[2]\tMUL      \t1 1 2
\t8\t[2]\tMMBIN    \t1 2 8\t; __mul
\t9\t[2]\tGETUPVAL \t2 0\t; a
\t10\t[2]\tGETI     \t2 2 1
\t11\t[2]\tGETTABUP \t3 1 0\t; _ENV \"g\"
\t12\t[2]\tCALL     \t3 1 2\t; 0 in 1 out
\t13\t[2]\tSUB      \t2 2 3
\t14\t[2]\tMMBIN    \t2 3 7\t; __sub
\t15\t[2]\tGETTABUP \t3 1 0\t; _ENV \"g\"
\t16\t[2]\tCALL     \t3 1 2\t; 0 in 1 out
\t17\t[2]\tGETUPVAL \t4 0\t; a
\t18\t[2]\tDIV      \t3 3 4
\t19\t[2]\tMMBIN    \t3 4 11\t; __div
\t20\t[2]\tRETURN   \t0 5 0\t; 4 out
\t21\t[2]\tRETURN0  \t
constants (2):
\t0\tS\t\"g\"
\t1\tS\t\"x\"
locals (0):
upvalues (2):
\t0\ta\t1\t0
\t1\t_ENV\t0\t0
",
    );
}

// ---------------------------------------------------------------------------
// Constant folding

/// Arithmetic on numerals is folded with the integer/float rules.
#[test]
fn fold_arith() {
    assert_listing(
        "return 1 + 2, 3 - 5, 2 * 3.5, 7 // 2, 7 % 3, -7 % 3, 7 % -3, 7.0 // 2, 7.5 % 2, -7.5 % 2, 1 / 2, 3 / 1, 2^10, 2^53, 2^0.5, 10 // 3.0",
        "
main <stdin:0,0> (19 instructions)
0+ params, 16 slots, 1 upvalue, 0 locals, 4 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tLOADI    \t0 3
\t3\t[1]\tLOADI    \t1 -2
\t4\t[1]\tLOADF    \t2 7
\t5\t[1]\tLOADI    \t3 3
\t6\t[1]\tLOADI    \t4 1
\t7\t[1]\tLOADI    \t5 2
\t8\t[1]\tLOADI    \t6 -2
\t9\t[1]\tLOADF    \t7 3
\t10\t[1]\tLOADK    \t8 0\t; 1.5
\t11\t[1]\tLOADK    \t9 1\t; 0.5
\t12\t[1]\tLOADK    \t10 1\t; 0.5
\t13\t[1]\tLOADF    \t11 3
\t14\t[1]\tLOADF    \t12 1024
\t15\t[1]\tLOADK    \t13 2\t; 9.00719925474099e+15
\t16\t[1]\tLOADK    \t14 3\t; 1.4142135623731
\t17\t[1]\tLOADF    \t15 3
\t18\t[1]\tRETURN   \t0 17 1\t; 16 out
\t19\t[1]\tRETURN   \t0 1 1\t; 0 out
constants (4):
\t0\tF\t1.5
\t1\tF\t0.5
\t2\tF\t9.00719925474099e+15
\t3\tF\t1.4142135623731
locals (0):
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

/// Bitwise operations fold on integers and floats with exact integer
/// values; shifts are logical and saturate.
#[test]
fn fold_bitwise() {
    assert_listing(
        "return 5 & 3, 5 | 3, 5 ~ 3, 1 << 62, 1 << 63, 1 << 64, -1 >> 1, 1 >> -1, 3.0 & 1, 1 << 2.0",
        "
main <stdin:0,0> (13 instructions)
0+ params, 10 slots, 1 upvalue, 0 locals, 3 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tLOADI    \t0 1
\t3\t[1]\tLOADI    \t1 7
\t4\t[1]\tLOADI    \t2 6
\t5\t[1]\tLOADK    \t3 0\t; 4611686018427387904
\t6\t[1]\tLOADK    \t4 1\t; -9223372036854775808
\t7\t[1]\tLOADI    \t5 0
\t8\t[1]\tLOADK    \t6 2\t; 9223372036854775807
\t9\t[1]\tLOADI    \t7 2
\t10\t[1]\tLOADI    \t8 1
\t11\t[1]\tLOADI    \t9 4
\t12\t[1]\tRETURN   \t0 11 1\t; 10 out
\t13\t[1]\tRETURN   \t0 1 1\t; 0 out
constants (3):
\t0\tI\t4611686018427387904
\t1\tI\t-9223372036854775808
\t2\tI\t9223372036854775807
locals (0):
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

/// Integer overflow wraps around, also for `mininteger // -1`.
#[test]
fn fold_wrap_around() {
    assert_listing(
        "return 9223372036854775807 + 1, -9223372036854775807 - 2, (-9223372036854775807 - 1) // -1, (-9223372036854775807 - 1) % -1, 4611686018427387904 * 4",
        "
main <stdin:0,0> (8 instructions)
0+ params, 5 slots, 1 upvalue, 0 locals, 2 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tLOADK    \t0 0\t; -9223372036854775808
\t3\t[1]\tLOADK    \t1 1\t; 9223372036854775807
\t4\t[1]\tLOADK    \t2 0\t; -9223372036854775808
\t5\t[1]\tLOADI    \t3 0
\t6\t[1]\tLOADI    \t4 0
\t7\t[1]\tRETURN   \t0 6 1\t; 5 out
\t8\t[1]\tRETURN   \t0 1 1\t; 0 out
constants (2):
\t0\tI\t-9223372036854775808
\t1\tI\t9223372036854775807
locals (0):
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

/// No folding of what would raise an error (`1//0`, `1%0`, bitwise on
/// floats without an integer value), of divisions by zero, of results that
/// are NaN or zero floats, or of string operands.
#[test]
fn fold_unsafe_not_folded() {
    assert_listing(
        "return 1//0, 1%0, 1.0//0, 1/0, 0/0, 1.5 & 1, 1 | 2^63, 2^-1075, 0.0 * -1, -0.0 + 0, 1e308 * 10, \"10\" + 1, 1 .. 2",
        "
main <stdin:0,0> (41 instructions)
0+ params, 14 slots, 1 upvalue, 0 locals, 8 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tLOADI    \t0 1
\t3\t[1]\tIDIVK    \t0 0 0\t; 0
\t4\t[1]\tMMBINK   \t0 0 12 0\t; __idiv 0
\t5\t[1]\tLOADI    \t1 1
\t6\t[1]\tMODK     \t1 1 0\t; 0
\t7\t[1]\tMMBINK   \t1 0 9 0\t; __mod 0
\t8\t[1]\tLOADF    \t2 1
\t9\t[1]\tIDIVK    \t2 2 0\t; 0
\t10\t[1]\tMMBINK   \t2 0 12 0\t; __idiv 0
\t11\t[1]\tLOADI    \t3 1
\t12\t[1]\tDIVK     \t3 3 0\t; 0
\t13\t[1]\tMMBINK   \t3 0 11 0\t; __div 0
\t14\t[1]\tLOADI    \t4 0
\t15\t[1]\tDIVK     \t4 4 0\t; 0
\t16\t[1]\tMMBINK   \t4 0 11 0\t; __div 0
\t17\t[1]\tLOADK    \t5 2\t; 1.5
\t18\t[1]\tBANDK    \t5 5 1\t; 1
\t19\t[1]\tMMBINK   \t5 1 13 0\t; __band 1
\t20\t[1]\tLOADK    \t6 3\t; 9.22337203685478e+18
\t21\t[1]\tBORK     \t6 6 1\t; 1
\t22\t[1]\tMMBINK   \t6 1 14 1\t; __bor 1 flip
\t23\t[1]\tLOADI    \t7 2
\t24\t[1]\tPOWK     \t7 7 4\t; -1075
\t25\t[1]\tMMBINK   \t7 4 10 0\t; __pow -1075
\t26\t[1]\tLOADI    \t8 -1
\t27\t[1]\tMULK     \t8 8 5\t; 0.0
\t28\t[1]\tMMBINK   \t8 5 8 1\t; __mul 0.0 flip
\t29\t[1]\tLOADF    \t9 0
\t30\t[1]\tUNM      \t9 9
\t31\t[1]\tADDI     \t9 9 0
\t32\t[1]\tMMBINI   \t9 0 6 0\t; __add
\t33\t[1]\tLOADK    \t10 6\t; inf
\t34\t[1]\tLOADK    \t11 7\t; \"10\"
\t35\t[1]\tADDI     \t11 11 1
\t36\t[1]\tMMBINI   \t11 1 6 0\t; __add
\t37\t[1]\tLOADI    \t12 1
\t38\t[1]\tLOADI    \t13 2
\t39\t[1]\tCONCAT   \t12 2
\t40\t[1]\tRETURN   \t0 14 1\t; 13 out
\t41\t[1]\tRETURN   \t0 1 1\t; 0 out
constants (8):
\t0\tI\t0
\t1\tI\t1
\t2\tF\t1.5
\t3\tF\t9.22337203685478e+18
\t4\tI\t-1075
\t5\tF\t0.0
\t6\tF\tinf
\t7\tS\t\"10\"
locals (0):
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

/// Folding in chains: the folded part becomes an operand of the rest.
#[test]
fn fold_chains() {
    assert_listing(
        "local a = ...\nreturn 1 + 2 + a, a + 1 + 2, 2 * 3 + a * 4, a + (1 + 2), -(2 * 3), 2 ^ -1 * a",
        "
main <stdin:0,0> (19 instructions)
0+ params, 7 slots, 1 upvalue, 1 local, 2 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tVARARG   \t0 0 2\t; 1 out
\t3\t[2]\tADDI     \t1 0 3
\t4\t[2]\tMMBINI   \t0 3 6 1\t; __add flip
\t5\t[2]\tADDI     \t2 0 1
\t6\t[2]\tMMBINI   \t0 1 6 0\t; __add
\t7\t[2]\tADDI     \t2 2 2
\t8\t[2]\tMMBINI   \t2 2 6 0\t; __add
\t9\t[2]\tMULK     \t3 0 0\t; 4
\t10\t[2]\tMMBINK   \t0 0 8 0\t; __mul 4
\t11\t[2]\tADDI     \t3 3 6
\t12\t[2]\tMMBINI   \t3 6 6 1\t; __add flip
\t13\t[2]\tADDI     \t4 0 3
\t14\t[2]\tMMBINI   \t0 3 6 0\t; __add
\t15\t[2]\tLOADI    \t5 -6
\t16\t[2]\tMULK     \t6 0 1\t; 0.5
\t17\t[2]\tMMBINK   \t0 1 8 1\t; __mul 0.5 flip
\t18\t[2]\tRETURN   \t1 7 1\t; 6 out
\t19\t[2]\tRETURN   \t1 1 1\t; 0 out
constants (2):
\t0\tI\t4
\t1\tF\t0.5
locals (1):
\t0\ta\t3\t20
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

// ---------------------------------------------------------------------------
// Comparisons

/// Comparisons over two registers; `>` and `>=` swap their operands.
#[test]
fn compare_registers() {
    assert_listing(
        "local a, b = ...\nreturn a == b, a ~= b, a < b, a <= b, a > b, a >= b",
        "
main <stdin:0,0> (28 instructions)
0+ params, 8 slots, 1 upvalue, 2 locals, 0 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tVARARG   \t0 0 3\t; 2 out
\t3\t[2]\tEQ       \t0 1 1
\t4\t[2]\tJMP      \t1\t; to 6
\t5\t[2]\tLFALSESKIP\t2
\t6\t[2]\tLOADTRUE \t2
\t7\t[2]\tEQ       \t0 1 0
\t8\t[2]\tJMP      \t1\t; to 10
\t9\t[2]\tLFALSESKIP\t3
\t10\t[2]\tLOADTRUE \t3
\t11\t[2]\tLT       \t0 1 1
\t12\t[2]\tJMP      \t1\t; to 14
\t13\t[2]\tLFALSESKIP\t4
\t14\t[2]\tLOADTRUE \t4
\t15\t[2]\tLE       \t0 1 1
\t16\t[2]\tJMP      \t1\t; to 18
\t17\t[2]\tLFALSESKIP\t5
\t18\t[2]\tLOADTRUE \t5
\t19\t[2]\tLT       \t1 0 1
\t20\t[2]\tJMP      \t1\t; to 22
\t21\t[2]\tLFALSESKIP\t6
\t22\t[2]\tLOADTRUE \t6
\t23\t[2]\tLE       \t1 0 1
\t24\t[2]\tJMP      \t1\t; to 26
\t25\t[2]\tLFALSESKIP\t7
\t26\t[2]\tLOADTRUE \t7
\t27\t[2]\tRETURN   \t2 7 1\t; 6 out
\t28\t[2]\tRETURN   \t2 1 1\t; 0 out
constants (0):
locals (2):
\t0\ta\t3\t29
\t1\tb\t3\t29
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

/// `EQI`, `EQK`, `LTI`/`LEI`/`GTI`/`GEI` with the float flag, and
/// constants on the left side.
#[test]
fn compare_constants() {
    assert_listing(
        "local a = ...\nreturn a == 1, a ~= \"x\", 1 == a, a == 1.0, a == 1.5, a == nil, a == true, \"x\" == a, a < 1, a <= 1.0, a > 2, a >= 3, 1 < a, 2.0 <= a, a < 1000, 1000 < a, a < 2.5",
        "
main <stdin:0,0> (75 instructions)
0+ params, 18 slots, 1 upvalue, 1 local, 5 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tVARARG   \t0 0 2\t; 1 out
\t3\t[2]\tEQI      \t0 1 1
\t4\t[2]\tJMP      \t1\t; to 6
\t5\t[2]\tLFALSESKIP\t1
\t6\t[2]\tLOADTRUE \t1
\t7\t[2]\tEQK      \t0 0 0\t; \"x\"
\t8\t[2]\tJMP      \t1\t; to 10
\t9\t[2]\tLFALSESKIP\t2
\t10\t[2]\tLOADTRUE \t2
\t11\t[2]\tEQI      \t0 1 1
\t12\t[2]\tJMP      \t1\t; to 14
\t13\t[2]\tLFALSESKIP\t3
\t14\t[2]\tLOADTRUE \t3
\t15\t[2]\tEQI      \t0 1 1
\t16\t[2]\tJMP      \t1\t; to 18
\t17\t[2]\tLFALSESKIP\t4
\t18\t[2]\tLOADTRUE \t4
\t19\t[2]\tEQK      \t0 1 1\t; 1.5
\t20\t[2]\tJMP      \t1\t; to 22
\t21\t[2]\tLFALSESKIP\t5
\t22\t[2]\tLOADTRUE \t5
\t23\t[2]\tEQK      \t0 2 1\t; nil
\t24\t[2]\tJMP      \t1\t; to 26
\t25\t[2]\tLFALSESKIP\t6
\t26\t[2]\tLOADTRUE \t6
\t27\t[2]\tEQK      \t0 3 1\t; true
\t28\t[2]\tJMP      \t1\t; to 30
\t29\t[2]\tLFALSESKIP\t7
\t30\t[2]\tLOADTRUE \t7
\t31\t[2]\tEQK      \t0 0 1\t; \"x\"
\t32\t[2]\tJMP      \t1\t; to 34
\t33\t[2]\tLFALSESKIP\t8
\t34\t[2]\tLOADTRUE \t8
\t35\t[2]\tLTI      \t0 1 1
\t36\t[2]\tJMP      \t1\t; to 38
\t37\t[2]\tLFALSESKIP\t9
\t38\t[2]\tLOADTRUE \t9
\t39\t[2]\tLEI      \t0 1 1
\t40\t[2]\tJMP      \t1\t; to 42
\t41\t[2]\tLFALSESKIP\t10
\t42\t[2]\tLOADTRUE \t10
\t43\t[2]\tGTI      \t0 2 1
\t44\t[2]\tJMP      \t1\t; to 46
\t45\t[2]\tLFALSESKIP\t11
\t46\t[2]\tLOADTRUE \t11
\t47\t[2]\tGEI      \t0 3 1
\t48\t[2]\tJMP      \t1\t; to 50
\t49\t[2]\tLFALSESKIP\t12
\t50\t[2]\tLOADTRUE \t12
\t51\t[2]\tGTI      \t0 1 1
\t52\t[2]\tJMP      \t1\t; to 54
\t53\t[2]\tLFALSESKIP\t13
\t54\t[2]\tLOADTRUE \t13
\t55\t[2]\tGEI      \t0 2 1
\t56\t[2]\tJMP      \t1\t; to 58
\t57\t[2]\tLFALSESKIP\t14
\t58\t[2]\tLOADTRUE \t14
\t59\t[2]\tLOADI    \t15 1000
\t60\t[2]\tLT       \t0 15 1
\t61\t[2]\tJMP      \t1\t; to 63
\t62\t[2]\tLFALSESKIP\t15
\t63\t[2]\tLOADTRUE \t15
\t64\t[2]\tLOADI    \t16 1000
\t65\t[2]\tLT       \t16 0 1
\t66\t[2]\tJMP      \t1\t; to 68
\t67\t[2]\tLFALSESKIP\t16
\t68\t[2]\tLOADTRUE \t16
\t69\t[2]\tLOADK    \t17 4\t; 2.5
\t70\t[2]\tLT       \t0 17 1
\t71\t[2]\tJMP      \t1\t; to 73
\t72\t[2]\tLFALSESKIP\t17
\t73\t[2]\tLOADTRUE \t17
\t74\t[2]\tRETURN   \t1 18 1\t; 17 out
\t75\t[2]\tRETURN   \t1 1 1\t; 0 out
constants (5):
\t0\tS\t\"x\"
\t1\tF\t1.5
\t2\tN\tnil
\t3\tB\ttrue
\t4\tF\t2.5
locals (1):
\t0\ta\t3\t76
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

/// A float that fits no immediate operand still sets the float flag when
/// the other operand is an immediate, like in the reference.
#[test]
fn compare_float_flag_quirk() {
    assert_listing(
        "local a = ...\nreturn 5 < 300.0, 1.0 < 2",
        "
main <stdin:0,0> (14 instructions)
0+ params, 3 slots, 1 upvalue, 1 local, 0 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tVARARG   \t0 0 2\t; 1 out
\t3\t[2]\tLOADF    \t1 300
\t4\t[2]\tGTI      \t1 5 1
\t5\t[2]\tJMP      \t1\t; to 7
\t6\t[2]\tLFALSESKIP\t1
\t7\t[2]\tLOADTRUE \t1
\t8\t[2]\tLOADF    \t2 1
\t9\t[2]\tLTI      \t2 2 1
\t10\t[2]\tJMP      \t1\t; to 12
\t11\t[2]\tLFALSESKIP\t2
\t12\t[2]\tLOADTRUE \t2
\t13\t[2]\tRETURN   \t1 3 1\t; 2 out
\t14\t[2]\tRETURN   \t1 1 1\t; 0 out
constants (0):
locals (1):
\t0\ta\t3\t15
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

/// Comparisons are never folded.
#[test]
fn compare_constant_operands() {
    assert_listing(
        "return 1 < 2, 1 == 1, \"a\" < \"b\", nil == false",
        "
main <stdin:0,0> (24 instructions)
0+ params, 4 slots, 1 upvalue, 0 locals, 3 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tLOADI    \t0 1
\t3\t[1]\tLTI      \t0 2 1
\t4\t[1]\tJMP      \t1\t; to 6
\t5\t[1]\tLFALSESKIP\t0
\t6\t[1]\tLOADTRUE \t0
\t7\t[1]\tLOADI    \t1 1
\t8\t[1]\tEQI      \t1 1 1
\t9\t[1]\tJMP      \t1\t; to 11
\t10\t[1]\tLFALSESKIP\t1
\t11\t[1]\tLOADTRUE \t1
\t12\t[1]\tLOADK    \t2 0\t; \"a\"
\t13\t[1]\tLOADK    \t3 1\t; \"b\"
\t14\t[1]\tLT       \t2 3 1
\t15\t[1]\tJMP      \t1\t; to 17
\t16\t[1]\tLFALSESKIP\t2
\t17\t[1]\tLOADTRUE \t2
\t18\t[1]\tLOADFALSE\t3
\t19\t[1]\tEQK      \t3 2 1\t; nil
\t20\t[1]\tJMP      \t1\t; to 22
\t21\t[1]\tLFALSESKIP\t3
\t22\t[1]\tLOADTRUE \t3
\t23\t[1]\tRETURN   \t0 5 1\t; 4 out
\t24\t[1]\tRETURN   \t0 1 1\t; 0 out
constants (3):
\t0\tS\t\"a\"
\t1\tS\t\"b\"
\t2\tN\tnil
locals (0):
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

// ---------------------------------------------------------------------------
// and, or

/// `and`/`or` as values: `TESTSET` jump lists into the target register.
#[test]
fn and_or_values() {
    assert_listing(
        "local a, b, c = ...\nlocal x = a and b\nlocal y = a or b\nlocal z = a and b or c\nlocal w = (a or b) and c",
        "
main <stdin:0,0> (19 instructions)
0+ params, 7 slots, 1 upvalue, 7 locals, 0 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tVARARG   \t0 0 4\t; 3 out
\t3\t[2]\tTESTSET  \t3 0 0
\t4\t[2]\tJMP      \t1\t; to 6
\t5\t[2]\tMOVE     \t3 1
\t6\t[3]\tTESTSET  \t4 0 1
\t7\t[3]\tJMP      \t1\t; to 9
\t8\t[3]\tMOVE     \t4 1
\t9\t[4]\tTEST     \t0 0
\t10\t[4]\tJMP      \t2\t; to 13
\t11\t[4]\tTESTSET  \t5 1 1
\t12\t[4]\tJMP      \t1\t; to 14
\t13\t[4]\tMOVE     \t5 2
\t14\t[5]\tTEST     \t0 1
\t15\t[5]\tJMP      \t2\t; to 18
\t16\t[5]\tTESTSET  \t6 1 0
\t17\t[5]\tJMP      \t1\t; to 19
\t18\t[5]\tMOVE     \t6 2
\t19\t[5]\tRETURN   \t7 1 1\t; 0 out
constants (0):
locals (7):
\t0\ta\t3\t20
\t1\tb\t3\t20
\t2\tc\t3\t20
\t3\tx\t6\t20
\t4\ty\t9\t20
\t5\tz\t14\t20
\t6\tw\t19\t20
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

/// Comparisons inside `and`/`or` need the boolean loads.
#[test]
fn and_or_with_comparisons() {
    assert_listing(
        "local a, b = ...\nreturn a == 1 and b, a < b or b, not a and b, a and b == 2",
        "
main <stdin:0,0> (28 instructions)
0+ params, 6 slots, 1 upvalue, 2 locals, 0 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tVARARG   \t0 0 3\t; 2 out
\t3\t[2]\tEQI      \t0 1 0
\t4\t[2]\tJMP      \t2\t; to 7
\t5\t[2]\tMOVE     \t2 1
\t6\t[2]\tJMP      \t2\t; to 9
\t7\t[2]\tLFALSESKIP\t2
\t8\t[2]\tLOADTRUE \t2
\t9\t[2]\tLT       \t0 1 1
\t10\t[2]\tJMP      \t3\t; to 14
\t11\t[2]\tMOVE     \t3 1
\t12\t[2]\tJMP      \t2\t; to 15
\t13\t[2]\tLFALSESKIP\t3
\t14\t[2]\tLOADTRUE \t3
\t15\t[2]\tTEST     \t0 1
\t16\t[2]\tJMP      \t2\t; to 19
\t17\t[2]\tMOVE     \t4 1
\t18\t[2]\tJMP      \t2\t; to 21
\t19\t[2]\tLFALSESKIP\t4
\t20\t[2]\tLOADTRUE \t4
\t21\t[2]\tTESTSET  \t5 0 0
\t22\t[2]\tJMP      \t4\t; to 27
\t23\t[2]\tEQI      \t1 2 1
\t24\t[2]\tJMP      \t1\t; to 26
\t25\t[2]\tLFALSESKIP\t5
\t26\t[2]\tLOADTRUE \t5
\t27\t[2]\tRETURN   \t2 5 1\t; 4 out
\t28\t[2]\tRETURN   \t2 1 1\t; 0 out
constants (0):
locals (2):
\t0\ta\t3\t29
\t1\tb\t3\t29
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

/// Constant operands: an always true or false operand needs no test.
#[test]
fn and_or_constants() {
    assert_listing(
        "local a = ...\nreturn nil and a, false or a, 1 and a, a and nil, a or 2, true and a or 3",
        "
main <stdin:0,0> (19 instructions)
0+ params, 7 slots, 1 upvalue, 1 local, 0 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tVARARG   \t0 0 2\t; 1 out
\t3\t[2]\tLOADNIL  \t1 0\t; 1 out
\t4\t[2]\tTEST     \t1 0
\t5\t[2]\tJMP      \t1\t; to 7
\t6\t[2]\tMOVE     \t1 0
\t7\t[2]\tMOVE     \t2 0
\t8\t[2]\tMOVE     \t3 0
\t9\t[2]\tTESTSET  \t4 0 0
\t10\t[2]\tJMP      \t1\t; to 12
\t11\t[2]\tLOADNIL  \t4 0\t; 1 out
\t12\t[2]\tTESTSET  \t5 0 1
\t13\t[2]\tJMP      \t1\t; to 15
\t14\t[2]\tLOADI    \t5 2
\t15\t[2]\tTESTSET  \t6 0 1
\t16\t[2]\tJMP      \t1\t; to 18
\t17\t[2]\tLOADI    \t6 3
\t18\t[2]\tRETURN   \t1 7 1\t; 6 out
\t19\t[2]\tRETURN   \t1 1 1\t; 0 out
constants (0):
locals (1):
\t0\ta\t3\t20
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

/// The result of `and`/`or` goes into a new register when the value is a
/// local.
#[test]
fn and_or_into_local() {
    assert_listing(
        "local a, b = ...\nreturn (a and b), a or b, (a and b) + 1",
        "
main <stdin:0,0> (15 instructions)
0+ params, 5 slots, 1 upvalue, 2 locals, 0 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tVARARG   \t0 0 3\t; 2 out
\t3\t[2]\tTESTSET  \t2 0 0
\t4\t[2]\tJMP      \t1\t; to 6
\t5\t[2]\tMOVE     \t2 1
\t6\t[2]\tTESTSET  \t3 0 1
\t7\t[2]\tJMP      \t1\t; to 9
\t8\t[2]\tMOVE     \t3 1
\t9\t[2]\tTESTSET  \t4 0 0
\t10\t[2]\tJMP      \t1\t; to 12
\t11\t[2]\tMOVE     \t4 1
\t12\t[2]\tADDI     \t4 4 1
\t13\t[2]\tMMBINI   \t4 1 6 0\t; __add
\t14\t[2]\tRETURN   \t2 4 1\t; 3 out
\t15\t[2]\tRETURN   \t2 1 1\t; 0 out
constants (0):
locals (2):
\t0\ta\t3\t16
\t1\tb\t3\t16
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

// ---------------------------------------------------------------------------
// Concatenation

/// `..` puts both operands on the stack and emits one `CONCAT`.
#[test]
fn concat_two() {
    assert_listing(
        "local a, b = ...\nreturn a .. b",
        "
main <stdin:0,0> (7 instructions)
0+ params, 4 slots, 1 upvalue, 2 locals, 0 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tVARARG   \t0 0 3\t; 2 out
\t3\t[2]\tMOVE     \t2 0
\t4\t[2]\tMOVE     \t3 1
\t5\t[2]\tCONCAT   \t2 2
\t6\t[2]\tRETURN   \t2 2 1\t; 1 out
\t7\t[2]\tRETURN   \t2 1 1\t; 0 out
constants (0):
locals (2):
\t0\ta\t3\t8
\t1\tb\t3\t8
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

/// A chain of `..` is merged into one `CONCAT`; a parenthesized one is
/// not.
#[test]
fn concat_chain() {
    assert_listing(
        "local a, b, c = ...\nreturn a .. b .. c .. \"x\" .. 1, (a .. b) .. c, a .. (b .. c)",
        "
main <stdin:0,0> (19 instructions)
0+ params, 8 slots, 1 upvalue, 3 locals, 1 constant, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tVARARG   \t0 0 4\t; 3 out
\t3\t[2]\tMOVE     \t3 0
\t4\t[2]\tMOVE     \t4 1
\t5\t[2]\tMOVE     \t5 2
\t6\t[2]\tLOADK    \t6 0\t; \"x\"
\t7\t[2]\tLOADI    \t7 1
\t8\t[2]\tCONCAT   \t3 5
\t9\t[2]\tMOVE     \t4 0
\t10\t[2]\tMOVE     \t5 1
\t11\t[2]\tCONCAT   \t4 2
\t12\t[2]\tMOVE     \t5 2
\t13\t[2]\tCONCAT   \t4 2
\t14\t[2]\tMOVE     \t5 0
\t15\t[2]\tMOVE     \t6 1
\t16\t[2]\tMOVE     \t7 2
\t17\t[2]\tCONCAT   \t5 3
\t18\t[2]\tRETURN   \t3 4 1\t; 3 out
\t19\t[2]\tRETURN   \t3 1 1\t; 0 out
constants (1):
\t0\tS\t\"x\"
locals (3):
\t0\ta\t3\t20
\t1\tb\t3\t20
\t2\tc\t3\t20
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

// ---------------------------------------------------------------------------
// Varargs

/// `...` with one value, all values, truncated by parentheses, and in a
/// constructor.
#[test]
fn vararg_expressions() {
    assert_listing(
        "local a, b = ...\nreturn ..., (...), {...}, {..., 1}",
        "
main <stdin:0,0> (15 instructions)
0+ params, 8 slots, 1 upvalue, 2 locals, 0 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tVARARG   \t0 0 3\t; 2 out
\t3\t[2]\tVARARG   \t2 0 2\t; 1 out
\t4\t[2]\tVARARG   \t3 0 2\t; 1 out
\t5\t[2]\tNEWTABLE \t4 0 0\t; 0
\t6\t[2]\tEXTRAARG \t0
\t7\t[2]\tVARARG   \t5 0 0\t; all out
\t8\t[2]\tSETLIST  \t4 0 0
\t9\t[2]\tNEWTABLE \t5 0 2\t; 2
\t10\t[2]\tEXTRAARG \t0
\t11\t[2]\tVARARG   \t6 0 2\t; 1 out
\t12\t[2]\tLOADI    \t7 1
\t13\t[2]\tSETLIST  \t5 2 0
\t14\t[2]\tRETURN   \t2 5 1\t; 4 out
\t15\t[2]\tRETURN   \t2 1 1\t; 0 out
constants (0):
locals (2):
\t0\ta\t3\t16
\t1\tb\t3\t16
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

/// A vararg function: `VARARGPREP`, then `VARARG` with the number of
/// parameters.
#[test]
fn vararg_in_function() {
    assert_listing(
        "local f = function(a, b, ...) local x, y = ... return ... end",
        "
main <stdin:0,0> (3 instructions)
0+ params, 2 slots, 1 upvalue, 1 local, 0 constants, 1 function
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tCLOSURE  \t0 0
\t3\t[1]\tRETURN   \t1 1 1\t; 0 out
constants (0):
locals (1):
\t0\tf\t3\t4
upvalues (1):
\t0\t_ENV\t1\t0

function <stdin:1,1> (5 instructions)
2+ params, 6 slots, 0 upvalues, 5 locals, 0 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tVARARG   \t3 2 3\t; 2 out
\t3\t[1]\tVARARG   \t5 2 0\t; all out
\t4\t[1]\tRETURN   \t5 0 3\t; all out
\t5\t[1]\tRETURN   \t5 1 3\t; 0 out
constants (0):
locals (5):
\t0\ta\t1\t6
\t1\tb\t1\t6
\t2\t(vararg table)\t2\t6
\t3\tx\t3\t6
\t4\ty\t3\t6
upvalues (0):
",
    );
}

/// A named vararg parameter: indexing it is `GETVARG`; using it as a value
/// needs the vararg table, which turns `GETVARG` into `GETTABLE`.
#[test]
fn named_vararg() {
    assert_listing(
        "local f = function(...t) return t[1], t.n end\nlocal g = function(...t) return #t end\nlocal h = function(...t) return t end\nlocal k = function(a, ...t) return function() return t end end",
        "
main <stdin:0,0> (6 instructions)
0+ params, 4 slots, 1 upvalue, 4 locals, 0 constants, 4 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tCLOSURE  \t0 0
\t3\t[2]\tCLOSURE  \t1 1
\t4\t[3]\tCLOSURE  \t2 2
\t5\t[4]\tCLOSURE  \t3 3
\t6\t[4]\tRETURN   \t4 1 1\t; 0 out
constants (0):
locals (4):
\t0\tf\t3\t7
\t1\tg\t4\t7
\t2\th\t5\t7
\t3\tk\t6\t7
upvalues (1):
\t0\t_ENV\t1\t0

function <stdin:1,1> (7 instructions)
0+ params, 3 slots, 0 upvalues, 1 local, 1 constant, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tLOADI    \t1 1
\t3\t[1]\tGETVARG  \t1 0 1
\t4\t[1]\tLOADK    \t2 0\t; \"n\"
\t5\t[1]\tGETVARG  \t2 0 2
\t6\t[1]\tRETURN   \t1 3 1\t; 2 out
\t7\t[1]\tRETURN   \t1 1 1\t; 0 out
constants (1):
\t0\tS\t\"n\"
locals (1):
\t0\tt\t2\t8
upvalues (0):

function <stdin:2,2> (4 instructions)
0+ params, 2 slots, 0 upvalues, 1 local, 0 constants, 0 functions
\t1\t[2]\tVARARGPREP\t0
\t2\t[2]\tLEN      \t1 0
\t3\t[2]\tRETURN1  \t1
\t4\t[2]\tRETURN0  \t
constants (0):
locals (1):
\t0\tt\t2\t5
upvalues (0):

function <stdin:3,3> (3 instructions)
0+ params, 2 slots, 0 upvalues, 1 local, 0 constants, 0 functions
\t1\t[3]\tVARARGPREP\t0
\t2\t[3]\tRETURN1  \t0
\t3\t[3]\tRETURN0  \t
constants (0):
locals (1):
\t0\tt\t2\t4
upvalues (0):

function <stdin:4,4> (4 instructions)
1+ param, 3 slots, 0 upvalues, 2 locals, 0 constants, 1 function
\t1\t[4]\tVARARGPREP\t0
\t2\t[4]\tCLOSURE  \t2 0
\t3\t[4]\tRETURN   \t2 2 0k\t; 1 out
\t4\t[4]\tRETURN   \t2 1 0k\t; 0 out
constants (0):
locals (2):
\t0\ta\t1\t5
\t1\tt\t2\t5
upvalues (0):

function <stdin:4,4> (3 instructions)
0 params, 2 slots, 1 upvalue, 0 locals, 0 constants, 0 functions
\t1\t[4]\tGETUPVAL \t0 0\t; t
\t2\t[4]\tRETURN1  \t0
\t3\t[4]\tRETURN0  \t
constants (0):
locals (0):
upvalues (1):
\t0\tt\t1\t1
",
    );
}

/// `...` in a function with a named vararg parameter.
#[test]
fn named_vararg_with_varargs() {
    assert_listing(
        "local f = function(...t) return ..., t[2] end\nlocal g = function(...t) local u = t return ... end",
        "
main <stdin:0,0> (4 instructions)
0+ params, 2 slots, 1 upvalue, 2 locals, 0 constants, 2 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tCLOSURE  \t0 0
\t3\t[2]\tCLOSURE  \t1 1
\t4\t[2]\tRETURN   \t2 1 1\t; 0 out
constants (0):
locals (2):
\t0\tf\t3\t5
\t1\tg\t4\t5
upvalues (1):
\t0\t_ENV\t1\t0

function <stdin:1,1> (6 instructions)
0+ params, 3 slots, 0 upvalues, 1 local, 0 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tVARARG   \t1 0 2\t; 1 out
\t3\t[1]\tLOADI    \t2 2
\t4\t[1]\tGETVARG  \t2 0 2
\t5\t[1]\tRETURN   \t1 3 1\t; 2 out
\t6\t[1]\tRETURN   \t1 1 1\t; 0 out
constants (0):
locals (1):
\t0\tt\t2\t7
upvalues (0):

function <stdin:2,2> (5 instructions)
0+ params, 3 slots, 0 upvalues, 2 locals, 0 constants, 0 functions
\t1\t[2]\tVARARGPREP\t0
\t2\t[2]\tMOVE     \t1 0
\t3\t[2]\tVARARG   \t2 0 0k\t; all out
\t4\t[2]\tRETURN   \t2 0 0\t; all out
\t5\t[2]\tRETURN0  \t
constants (0):
locals (2):
\t0\tt\t2\t6
\t1\tu\t3\t6
upvalues (0):
",
    );
}

// ---------------------------------------------------------------------------
// Indexing

/// `GETFIELD`, `GETI`, `GETTABLE` and `GETTABUP`, and chains of them.
#[test]
fn index_forms() {
    assert_listing(
        "local t, k = ...\nreturn t.x, t[1], t[k], t[\"y\"], t[255], t[256], t[-1], t[1.0], t[true], t.x.y, x, x.y, x[1], t[k + 1]",
        "
main <stdin:0,0> (27 instructions)
0+ params, 16 slots, 1 upvalue, 2 locals, 2 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tVARARG   \t0 0 3\t; 2 out
\t3\t[2]\tGETFIELD \t2 0 0\t; \"x\"
\t4\t[2]\tGETI     \t3 0 1
\t5\t[2]\tGETTABLE \t4 0 1
\t6\t[2]\tGETFIELD \t5 0 1\t; \"y\"
\t7\t[2]\tGETI     \t6 0 255
\t8\t[2]\tLOADI    \t7 256
\t9\t[2]\tGETTABLE \t7 0 7
\t10\t[2]\tLOADI    \t8 -1
\t11\t[2]\tGETTABLE \t8 0 8
\t12\t[2]\tLOADF    \t9 1
\t13\t[2]\tGETTABLE \t9 0 9
\t14\t[2]\tLOADTRUE \t10
\t15\t[2]\tGETTABLE \t10 0 10
\t16\t[2]\tGETFIELD \t11 0 0\t; \"x\"
\t17\t[2]\tGETFIELD \t11 11 1\t; \"y\"
\t18\t[2]\tGETTABUP \t12 0 0\t; _ENV \"x\"
\t19\t[2]\tGETTABUP \t13 0 0\t; _ENV \"x\"
\t20\t[2]\tGETFIELD \t13 13 1\t; \"y\"
\t21\t[2]\tGETTABUP \t14 0 0\t; _ENV \"x\"
\t22\t[2]\tGETI     \t14 14 1
\t23\t[2]\tADDI     \t15 1 1
\t24\t[2]\tMMBINI   \t1 1 6 0\t; __add
\t25\t[2]\tGETTABLE \t15 0 15
\t26\t[2]\tRETURN   \t2 15 1\t; 14 out
\t27\t[2]\tRETURN   \t2 1 1\t; 0 out
constants (2):
\t0\tS\t\"x\"
\t1\tS\t\"y\"
locals (2):
\t0\tt\t3\t28
\t1\tk\t3\t28
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

/// A string key longer than 40 bytes is no short string: it goes into a
/// register.
#[test]
fn index_long_string_key() {
    assert_listing(
        "local t = ...\nreturn t.abcdefghijabcdefghijabcdefghijabcdefghijabc, abcdefghijabcdefghijabcdefghijabcdefghijabc",
        "
main <stdin:0,0> (9 instructions)
0+ params, 4 slots, 1 upvalue, 1 local, 1 constant, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tVARARG   \t0 0 2\t; 1 out
\t3\t[2]\tLOADK    \t1 0\t; \"abcdefghijabcdefghijabcdefghijabcdefghijabc\"
\t4\t[2]\tGETTABLE \t1 0 1
\t5\t[2]\tGETUPVAL \t2 0\t; _ENV
\t6\t[2]\tLOADK    \t3 0\t; \"abcdefghijabcdefghijabcdefghijabcdefghijabc\"
\t7\t[2]\tGETTABLE \t2 2 3
\t8\t[2]\tRETURN   \t1 3 1\t; 2 out
\t9\t[2]\tRETURN   \t1 1 1\t; 0 out
constants (1):
\t0\tS\t\"abcdefghijabcdefghijabcdefghijabcdefghijabc\"
locals (1):
\t0\tt\t3\t10
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

/// Indexing an upvalue with a string constant is `GETTABUP`; other keys
/// load the upvalue first.
#[test]
fn index_upvalue() {
    assert_listing(
        "local t = ...\nreturn function() return t.x, t[1], t.x.y end",
        "
main <stdin:0,0> (5 instructions)
0+ params, 2 slots, 1 upvalue, 1 local, 0 constants, 1 function
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tVARARG   \t0 0 2\t; 1 out
\t3\t[2]\tCLOSURE  \t1 0
\t4\t[2]\tRETURN   \t1 2 1k\t; 1 out
\t5\t[2]\tRETURN   \t1 1 1k\t; 0 out
constants (0):
locals (1):
\t0\tt\t3\t6
upvalues (1):
\t0\t_ENV\t1\t0

function <stdin:2,2> (7 instructions)
0 params, 3 slots, 1 upvalue, 0 locals, 2 constants, 0 functions
\t1\t[2]\tGETTABUP \t0 0 0\t; t \"x\"
\t2\t[2]\tGETUPVAL \t1 0\t; t
\t3\t[2]\tGETI     \t1 1 1
\t4\t[2]\tGETTABUP \t2 0 0\t; t \"x\"
\t5\t[2]\tGETFIELD \t2 2 1\t; \"y\"
\t6\t[2]\tRETURN   \t0 4 0\t; 3 out
\t7\t[2]\tRETURN0  \t
constants (2):
\t0\tS\t\"x\"
\t1\tS\t\"y\"
locals (0):
upvalues (1):
\t0\tt\t1\t0
",
    );
}

// ---------------------------------------------------------------------------
// Calls and methods

/// Calls with fixed, open and empty argument lists, with string and table
/// arguments, and with one or all results.
#[test]
fn call_forms() {
    assert_listing(
        "local f = ...\nreturn f(), f(1, 2), f(f()), f(...), f(1, f()), f\"s\", f{1}, (f()), f(1)(2)",
        "
main <stdin:0,0> (38 instructions)
0+ params, 11 slots, 1 upvalue, 1 local, 1 constant, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tVARARG   \t0 0 2\t; 1 out
\t3\t[2]\tMOVE     \t1 0
\t4\t[2]\tCALL     \t1 1 2\t; 0 in 1 out
\t5\t[2]\tMOVE     \t2 0
\t6\t[2]\tLOADI    \t3 1
\t7\t[2]\tLOADI    \t4 2
\t8\t[2]\tCALL     \t2 3 2\t; 2 in 1 out
\t9\t[2]\tMOVE     \t3 0
\t10\t[2]\tMOVE     \t4 0
\t11\t[2]\tCALL     \t4 1 0\t; 0 in all out
\t12\t[2]\tCALL     \t3 0 2\t; all in 1 out
\t13\t[2]\tMOVE     \t4 0
\t14\t[2]\tVARARG   \t5 0 0\t; all out
\t15\t[2]\tCALL     \t4 0 2\t; all in 1 out
\t16\t[2]\tMOVE     \t5 0
\t17\t[2]\tLOADI    \t6 1
\t18\t[2]\tMOVE     \t7 0
\t19\t[2]\tCALL     \t7 1 0\t; 0 in all out
\t20\t[2]\tCALL     \t5 0 2\t; all in 1 out
\t21\t[2]\tMOVE     \t6 0
\t22\t[2]\tLOADK    \t7 0\t; \"s\"
\t23\t[2]\tCALL     \t6 2 2\t; 1 in 1 out
\t24\t[2]\tMOVE     \t7 0
\t25\t[2]\tNEWTABLE \t8 0 1\t; 1
\t26\t[2]\tEXTRAARG \t0
\t27\t[2]\tLOADI    \t9 1
\t28\t[2]\tSETLIST  \t8 1 0
\t29\t[2]\tCALL     \t7 2 2\t; 1 in 1 out
\t30\t[2]\tMOVE     \t8 0
\t31\t[2]\tCALL     \t8 1 2\t; 0 in 1 out
\t32\t[2]\tMOVE     \t9 0
\t33\t[2]\tLOADI    \t10 1
\t34\t[2]\tCALL     \t9 2 2\t; 1 in 1 out
\t35\t[2]\tLOADI    \t10 2
\t36\t[2]\tCALL     \t9 2 0\t; 1 in all out
\t37\t[2]\tRETURN   \t1 0 1\t; all out
\t38\t[2]\tRETURN   \t1 1 1\t; 0 out
constants (1):
\t0\tS\t\"s\"
locals (1):
\t0\tf\t3\t39
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

/// The number of results is set by the consumer.
#[test]
fn call_results() {
    assert_listing(
        "local f = ...\nlocal a, b = f()\nlocal c = f(), f()\nlocal t = {f()}\nlocal u = {f(), 1}\nreturn f(), 1",
        "
main <stdin:0,0> (24 instructions)
0+ params, 8 slots, 1 upvalue, 6 locals, 0 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tVARARG   \t0 0 2\t; 1 out
\t3\t[2]\tMOVE     \t1 0
\t4\t[2]\tCALL     \t1 1 3\t; 0 in 2 out
\t5\t[3]\tMOVE     \t3 0
\t6\t[3]\tCALL     \t3 1 2\t; 0 in 1 out
\t7\t[3]\tMOVE     \t4 0
\t8\t[3]\tCALL     \t4 1 1\t; 0 in 0 out
\t9\t[4]\tNEWTABLE \t4 0 0\t; 0
\t10\t[4]\tEXTRAARG \t0
\t11\t[4]\tMOVE     \t5 0
\t12\t[4]\tCALL     \t5 1 0\t; 0 in all out
\t13\t[4]\tSETLIST  \t4 0 0
\t14\t[5]\tNEWTABLE \t5 0 2\t; 2
\t15\t[5]\tEXTRAARG \t0
\t16\t[5]\tMOVE     \t6 0
\t17\t[5]\tCALL     \t6 1 2\t; 0 in 1 out
\t18\t[5]\tLOADI    \t7 1
\t19\t[5]\tSETLIST  \t5 2 0
\t20\t[6]\tMOVE     \t6 0
\t21\t[6]\tCALL     \t6 1 2\t; 0 in 1 out
\t22\t[6]\tLOADI    \t7 1
\t23\t[6]\tRETURN   \t6 3 1\t; 2 out
\t24\t[6]\tRETURN   \t6 1 1\t; 0 out
constants (0):
locals (6):
\t0\tf\t3\t25
\t1\ta\t5\t25
\t2\tb\t5\t25
\t3\tc\t9\t25
\t4\tt\t14\t25
\t5\tu\t20\t25
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

/// `SELF` for method calls; a long method name uses `MOVE` + `GETTABLE`.
#[test]
fn method_calls() {
    assert_listing(
        "local o = ...\nreturn o:m(1, 2), o:m\"s\", o:m{1}, o.x:m(), o:m():n(), o:abcdefghijabcdefghijabcdefghijabcdefghijabc()",
        "
main <stdin:0,0> (28 instructions)
0+ params, 9 slots, 1 upvalue, 1 local, 5 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tVARARG   \t0 0 2\t; 1 out
\t3\t[2]\tSELF     \t1 0 0
\t4\t[2]\tLOADI    \t3 1
\t5\t[2]\tLOADI    \t4 2
\t6\t[2]\tCALL     \t1 4 2\t; 3 in 1 out
\t7\t[2]\tSELF     \t2 0 0
\t8\t[2]\tLOADK    \t4 1\t; \"s\"
\t9\t[2]\tCALL     \t2 3 2\t; 2 in 1 out
\t10\t[2]\tSELF     \t3 0 0
\t11\t[2]\tNEWTABLE \t5 0 1\t; 1
\t12\t[2]\tEXTRAARG \t0
\t13\t[2]\tLOADI    \t6 1
\t14\t[2]\tSETLIST  \t5 1 0
\t15\t[2]\tCALL     \t3 3 2\t; 2 in 1 out
\t16\t[2]\tGETFIELD \t4 0 2\t; \"x\"
\t17\t[2]\tSELF     \t4 4 0
\t18\t[2]\tCALL     \t4 2 2\t; 1 in 1 out
\t19\t[2]\tSELF     \t5 0 0
\t20\t[2]\tCALL     \t5 2 2\t; 1 in 1 out
\t21\t[2]\tSELF     \t5 5 3
\t22\t[2]\tCALL     \t5 2 2\t; 1 in 1 out
\t23\t[2]\tLOADK    \t8 4\t; \"abcdefghijabcdefghijabcdefghijabcdefghijabc\"
\t24\t[2]\tMOVE     \t7 0
\t25\t[2]\tGETTABLE \t6 0 8
\t26\t[2]\tCALL     \t6 2 0\t; 1 in all out
\t27\t[2]\tRETURN   \t1 0 1\t; all out
\t28\t[2]\tRETURN   \t1 1 1\t; 0 out
constants (5):
\t0\tS\t\"m\"
\t1\tS\t\"s\"
\t2\tS\t\"x\"
\t3\tS\t\"n\"
\t4\tS\t\"abcdefghijabcdefghijabcdefghijabcdefghijabc\"
locals (1):
\t0\to\t3\t29
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

/// Calling a global function and a field of a global.
#[test]
fn call_global() {
    assert_listing(
        "return print(1), string.format(\"%d\", 1), a.b.c(2)",
        "
main <stdin:0,0> (16 instructions)
0+ params, 4 slots, 1 upvalue, 0 locals, 7 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tGETTABUP \t0 0 0\t; _ENV \"print\"
\t3\t[1]\tLOADI    \t1 1
\t4\t[1]\tCALL     \t0 2 2\t; 1 in 1 out
\t5\t[1]\tGETTABUP \t1 0 1\t; _ENV \"string\"
\t6\t[1]\tGETFIELD \t1 1 2\t; \"format\"
\t7\t[1]\tLOADK    \t2 3\t; \"%d\"
\t8\t[1]\tLOADI    \t3 1
\t9\t[1]\tCALL     \t1 3 2\t; 2 in 1 out
\t10\t[1]\tGETTABUP \t2 0 4\t; _ENV \"a\"
\t11\t[1]\tGETFIELD \t2 2 5\t; \"b\"
\t12\t[1]\tGETFIELD \t2 2 6\t; \"c\"
\t13\t[1]\tLOADI    \t3 2
\t14\t[1]\tCALL     \t2 2 0\t; 1 in all out
\t15\t[1]\tRETURN   \t0 0 1\t; all out
\t16\t[1]\tRETURN   \t0 1 1\t; 0 out
constants (7):
\t0\tS\t\"print\"
\t1\tS\t\"string\"
\t2\tS\t\"format\"
\t3\tS\t\"%d\"
\t4\tS\t\"a\"
\t5\tS\t\"b\"
\t6\tS\t\"c\"
locals (0):
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

// ---------------------------------------------------------------------------
// Table constructors

/// An empty constructor.
#[test]
fn table_empty() {
    assert_listing(
        "return {}",
        "
main <stdin:0,0> (5 instructions)
0+ params, 2 slots, 1 upvalue, 0 locals, 0 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tNEWTABLE \t0 0 0\t; 0
\t3\t[1]\tEXTRAARG \t0
\t4\t[1]\tRETURN   \t0 2 1\t; 1 out
\t5\t[1]\tRETURN   \t0 1 1\t; 0 out
constants (0):
locals (0):
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

/// List items are stored by `SETLIST`; records with `SETFIELD`, `SETI`
/// and `SETTABLE`; the size hints count both.
#[test]
fn table_list_and_record() {
    assert_listing(
        "local k, v = ...\nreturn {1, 2, 3}, {x = 1, y = 2}, {[1] = 2, [k] = v, [\"s\"] = 1, [1.5] = k}, {1, x = 2, 3; 4,}",
        "
main <stdin:0,0> (28 instructions)
0+ params, 9 slots, 1 upvalue, 2 locals, 6 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tVARARG   \t0 0 3\t; 2 out
\t3\t[2]\tNEWTABLE \t2 0 3\t; 3
\t4\t[2]\tEXTRAARG \t0
\t5\t[2]\tLOADI    \t3 1
\t6\t[2]\tLOADI    \t4 2
\t7\t[2]\tLOADI    \t5 3
\t8\t[2]\tSETLIST  \t2 3 0
\t9\t[2]\tNEWTABLE \t3 2 0\t; 0
\t10\t[2]\tEXTRAARG \t0
\t11\t[2]\tSETFIELD \t3 0 1k\t; \"x\" 1
\t12\t[2]\tSETFIELD \t3 2 3k\t; \"y\" 2
\t13\t[2]\tNEWTABLE \t4 3 0\t; 0
\t14\t[2]\tEXTRAARG \t0
\t15\t[2]\tSETI     \t4 1 3k\t; 2
\t16\t[2]\tSETTABLE \t4 0 1
\t17\t[2]\tSETFIELD \t4 4 1k\t; \"s\" 1
\t18\t[2]\tLOADK    \t5 5\t; 1.5
\t19\t[2]\tSETTABLE \t4 5 0
\t20\t[2]\tNEWTABLE \t5 1 3\t; 3
\t21\t[2]\tEXTRAARG \t0
\t22\t[2]\tLOADI    \t6 1
\t23\t[2]\tSETFIELD \t5 0 3k\t; \"x\" 2
\t24\t[2]\tLOADI    \t7 3
\t25\t[2]\tLOADI    \t8 4
\t26\t[2]\tSETLIST  \t5 3 0
\t27\t[2]\tRETURN   \t2 5 1\t; 4 out
\t28\t[2]\tRETURN   \t2 1 1\t; 0 out
constants (6):
\t0\tS\t\"x\"
\t1\tI\t1
\t2\tS\t\"y\"
\t3\tI\t2
\t4\tS\t\"s\"
\t5\tF\t1.5
locals (2):
\t0\tk\t3\t29
\t1\tv\t3\t29
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

/// A call or `...` as the last list item stores all its values; elsewhere
/// one.
#[test]
fn table_multret_last() {
    assert_listing(
        "local f = ...\nreturn {f()}, {f(), f()}, {f(), 1}, {(f())}, {x = f()}, {1, ...}",
        "
main <stdin:0,0> (37 instructions)
0+ params, 9 slots, 1 upvalue, 1 local, 1 constant, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tVARARG   \t0 0 2\t; 1 out
\t3\t[2]\tNEWTABLE \t1 0 0\t; 0
\t4\t[2]\tEXTRAARG \t0
\t5\t[2]\tMOVE     \t2 0
\t6\t[2]\tCALL     \t2 1 0\t; 0 in all out
\t7\t[2]\tSETLIST  \t1 0 0
\t8\t[2]\tNEWTABLE \t2 0 1\t; 1
\t9\t[2]\tEXTRAARG \t0
\t10\t[2]\tMOVE     \t3 0
\t11\t[2]\tCALL     \t3 1 2\t; 0 in 1 out
\t12\t[2]\tMOVE     \t4 0
\t13\t[2]\tCALL     \t4 1 0\t; 0 in all out
\t14\t[2]\tSETLIST  \t2 0 0
\t15\t[2]\tNEWTABLE \t3 0 2\t; 2
\t16\t[2]\tEXTRAARG \t0
\t17\t[2]\tMOVE     \t4 0
\t18\t[2]\tCALL     \t4 1 2\t; 0 in 1 out
\t19\t[2]\tLOADI    \t5 1
\t20\t[2]\tSETLIST  \t3 2 0
\t21\t[2]\tNEWTABLE \t4 0 1\t; 1
\t22\t[2]\tEXTRAARG \t0
\t23\t[2]\tMOVE     \t5 0
\t24\t[2]\tCALL     \t5 1 2\t; 0 in 1 out
\t25\t[2]\tSETLIST  \t4 1 0
\t26\t[2]\tNEWTABLE \t5 1 0\t; 0
\t27\t[2]\tEXTRAARG \t0
\t28\t[2]\tMOVE     \t6 0
\t29\t[2]\tCALL     \t6 1 2\t; 0 in 1 out
\t30\t[2]\tSETFIELD \t5 0 6\t; \"x\"
\t31\t[2]\tNEWTABLE \t6 0 1\t; 1
\t32\t[2]\tEXTRAARG \t0
\t33\t[2]\tLOADI    \t7 1
\t34\t[2]\tVARARG   \t8 0 0\t; all out
\t35\t[2]\tSETLIST  \t6 0 0
\t36\t[2]\tRETURN   \t1 7 1\t; 6 out
\t37\t[2]\tRETURN   \t1 1 1\t; 0 out
constants (1):
\t0\tS\t\"x\"
locals (1):
\t0\tf\t3\t38
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

/// `SETLIST` flushes every 50 pending items.
#[test]
fn table_setlist_flush() {
    assert_listing(
        "return {1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 26, 27, 28, 29, 30, 31, 32, 33, 34, 35, 36, 37, 38, 39, 40, 41, 42, 43, 44, 45, 46, 47, 48, 49, 50, 51, 52, 53, 54, 55, 56, 57, 58, 59, 60, 61, 62, 63, 64, 65, 66, 67, 68, 69, 70, 71, 72, 73, 74, 75, 76, 77, 78, 79, 80, 81, 82, 83, 84, 85, 86, 87, 88, 89, 90, 91, 92, 93, 94, 95, 96, 97, 98, 99, 100, 101, 102, 103, 104, 105, 106, 107, 108, 109, 110, 111, 112, 113, 114, 115, 116, 117, 118, 119, 120}",
        "
main <stdin:0,0> (128 instructions)
0+ params, 51 slots, 1 upvalue, 0 locals, 0 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tNEWTABLE \t0 0 120\t; 120
\t3\t[1]\tEXTRAARG \t0
\t4\t[1]\tLOADI    \t1 1
\t5\t[1]\tLOADI    \t2 2
\t6\t[1]\tLOADI    \t3 3
\t7\t[1]\tLOADI    \t4 4
\t8\t[1]\tLOADI    \t5 5
\t9\t[1]\tLOADI    \t6 6
\t10\t[1]\tLOADI    \t7 7
\t11\t[1]\tLOADI    \t8 8
\t12\t[1]\tLOADI    \t9 9
\t13\t[1]\tLOADI    \t10 10
\t14\t[1]\tLOADI    \t11 11
\t15\t[1]\tLOADI    \t12 12
\t16\t[1]\tLOADI    \t13 13
\t17\t[1]\tLOADI    \t14 14
\t18\t[1]\tLOADI    \t15 15
\t19\t[1]\tLOADI    \t16 16
\t20\t[1]\tLOADI    \t17 17
\t21\t[1]\tLOADI    \t18 18
\t22\t[1]\tLOADI    \t19 19
\t23\t[1]\tLOADI    \t20 20
\t24\t[1]\tLOADI    \t21 21
\t25\t[1]\tLOADI    \t22 22
\t26\t[1]\tLOADI    \t23 23
\t27\t[1]\tLOADI    \t24 24
\t28\t[1]\tLOADI    \t25 25
\t29\t[1]\tLOADI    \t26 26
\t30\t[1]\tLOADI    \t27 27
\t31\t[1]\tLOADI    \t28 28
\t32\t[1]\tLOADI    \t29 29
\t33\t[1]\tLOADI    \t30 30
\t34\t[1]\tLOADI    \t31 31
\t35\t[1]\tLOADI    \t32 32
\t36\t[1]\tLOADI    \t33 33
\t37\t[1]\tLOADI    \t34 34
\t38\t[1]\tLOADI    \t35 35
\t39\t[1]\tLOADI    \t36 36
\t40\t[1]\tLOADI    \t37 37
\t41\t[1]\tLOADI    \t38 38
\t42\t[1]\tLOADI    \t39 39
\t43\t[1]\tLOADI    \t40 40
\t44\t[1]\tLOADI    \t41 41
\t45\t[1]\tLOADI    \t42 42
\t46\t[1]\tLOADI    \t43 43
\t47\t[1]\tLOADI    \t44 44
\t48\t[1]\tLOADI    \t45 45
\t49\t[1]\tLOADI    \t46 46
\t50\t[1]\tLOADI    \t47 47
\t51\t[1]\tLOADI    \t48 48
\t52\t[1]\tLOADI    \t49 49
\t53\t[1]\tLOADI    \t50 50
\t54\t[1]\tSETLIST  \t0 50 0
\t55\t[1]\tLOADI    \t1 51
\t56\t[1]\tLOADI    \t2 52
\t57\t[1]\tLOADI    \t3 53
\t58\t[1]\tLOADI    \t4 54
\t59\t[1]\tLOADI    \t5 55
\t60\t[1]\tLOADI    \t6 56
\t61\t[1]\tLOADI    \t7 57
\t62\t[1]\tLOADI    \t8 58
\t63\t[1]\tLOADI    \t9 59
\t64\t[1]\tLOADI    \t10 60
\t65\t[1]\tLOADI    \t11 61
\t66\t[1]\tLOADI    \t12 62
\t67\t[1]\tLOADI    \t13 63
\t68\t[1]\tLOADI    \t14 64
\t69\t[1]\tLOADI    \t15 65
\t70\t[1]\tLOADI    \t16 66
\t71\t[1]\tLOADI    \t17 67
\t72\t[1]\tLOADI    \t18 68
\t73\t[1]\tLOADI    \t19 69
\t74\t[1]\tLOADI    \t20 70
\t75\t[1]\tLOADI    \t21 71
\t76\t[1]\tLOADI    \t22 72
\t77\t[1]\tLOADI    \t23 73
\t78\t[1]\tLOADI    \t24 74
\t79\t[1]\tLOADI    \t25 75
\t80\t[1]\tLOADI    \t26 76
\t81\t[1]\tLOADI    \t27 77
\t82\t[1]\tLOADI    \t28 78
\t83\t[1]\tLOADI    \t29 79
\t84\t[1]\tLOADI    \t30 80
\t85\t[1]\tLOADI    \t31 81
\t86\t[1]\tLOADI    \t32 82
\t87\t[1]\tLOADI    \t33 83
\t88\t[1]\tLOADI    \t34 84
\t89\t[1]\tLOADI    \t35 85
\t90\t[1]\tLOADI    \t36 86
\t91\t[1]\tLOADI    \t37 87
\t92\t[1]\tLOADI    \t38 88
\t93\t[1]\tLOADI    \t39 89
\t94\t[1]\tLOADI    \t40 90
\t95\t[1]\tLOADI    \t41 91
\t96\t[1]\tLOADI    \t42 92
\t97\t[1]\tLOADI    \t43 93
\t98\t[1]\tLOADI    \t44 94
\t99\t[1]\tLOADI    \t45 95
\t100\t[1]\tLOADI    \t46 96
\t101\t[1]\tLOADI    \t47 97
\t102\t[1]\tLOADI    \t48 98
\t103\t[1]\tLOADI    \t49 99
\t104\t[1]\tLOADI    \t50 100
\t105\t[1]\tSETLIST  \t0 50 50
\t106\t[1]\tLOADI    \t1 101
\t107\t[1]\tLOADI    \t2 102
\t108\t[1]\tLOADI    \t3 103
\t109\t[1]\tLOADI    \t4 104
\t110\t[1]\tLOADI    \t5 105
\t111\t[1]\tLOADI    \t6 106
\t112\t[1]\tLOADI    \t7 107
\t113\t[1]\tLOADI    \t8 108
\t114\t[1]\tLOADI    \t9 109
\t115\t[1]\tLOADI    \t10 110
\t116\t[1]\tLOADI    \t11 111
\t117\t[1]\tLOADI    \t12 112
\t118\t[1]\tLOADI    \t13 113
\t119\t[1]\tLOADI    \t14 114
\t120\t[1]\tLOADI    \t15 115
\t121\t[1]\tLOADI    \t16 116
\t122\t[1]\tLOADI    \t17 117
\t123\t[1]\tLOADI    \t18 118
\t124\t[1]\tLOADI    \t19 119
\t125\t[1]\tLOADI    \t20 120
\t126\t[1]\tSETLIST  \t0 20 100
\t127\t[1]\tRETURN   \t0 2 1\t; 1 out
\t128\t[1]\tRETURN   \t0 1 1\t; 0 out
constants (0):
locals (0):
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

/// A record key that needs a register (`[{}]`, `[f()]`) is freed with the
/// value after the field (`recfield` takes the register level before the
/// key), so `b` gets register 1. Found by the corpus of #34
/// (`locals.lua:116`, `gc.lua:450`, `nextvar.lua:490`).
#[test]
fn table_register_keys() {
    assert_listing(
        "local a = {[{}] = 4, [f()] = 5, x = {}}\nlocal b = 1",
        "
main <stdin:0,0> (14 instructions)
0+ params, 2 slots, 1 upvalue, 2 locals, 4 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tNEWTABLE \t0 3 0\t; 0
\t3\t[1]\tEXTRAARG \t0
\t4\t[1]\tNEWTABLE \t1 0 0\t; 0
\t5\t[1]\tEXTRAARG \t0
\t6\t[1]\tSETTABLE \t0 1 0k\t; 4
\t7\t[1]\tGETTABUP \t1 0 1\t; _ENV \"f\"
\t8\t[1]\tCALL     \t1 1 2\t; 0 in 1 out
\t9\t[1]\tSETTABLE \t0 1 2k\t; 5
\t10\t[1]\tNEWTABLE \t1 0 0\t; 0
\t11\t[1]\tEXTRAARG \t0
\t12\t[1]\tSETFIELD \t0 3 1\t; \"x\"
\t13\t[2]\tLOADI    \t1 1
\t14\t[2]\tRETURN   \t2 1 1\t; 0 out
constants (4):
\t0\tI\t4
\t1\tS\t\"f\"
\t2\tI\t5
\t3\tS\t\"x\"
locals (2):
\t0\ta\t13\t15
\t1\tb\t14\t15
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

/// Nested constructors and record values that are expressions.
#[test]
fn table_nested() {
    assert_listing(
        "local a = ...\nreturn {{1}, {x = {y = a}}, a.b, [a + 1] = a * 2, f = function() end}",
        "
main <stdin:0,0> (25 instructions)
0+ params, 7 slots, 1 upvalue, 1 local, 5 constants, 1 function
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tVARARG   \t0 0 2\t; 1 out
\t3\t[2]\tNEWTABLE \t1 2 3\t; 3
\t4\t[2]\tEXTRAARG \t0
\t5\t[2]\tNEWTABLE \t2 0 1\t; 1
\t6\t[2]\tEXTRAARG \t0
\t7\t[2]\tLOADI    \t3 1
\t8\t[2]\tSETLIST  \t2 1 0
\t9\t[2]\tNEWTABLE \t3 1 0\t; 0
\t10\t[2]\tEXTRAARG \t0
\t11\t[2]\tNEWTABLE \t4 1 0\t; 0
\t12\t[2]\tEXTRAARG \t0
\t13\t[2]\tSETFIELD \t4 1 0\t; \"y\"
\t14\t[2]\tSETFIELD \t3 0 4\t; \"x\"
\t15\t[2]\tGETFIELD \t4 0 2\t; \"b\"
\t16\t[2]\tADDI     \t5 0 1
\t17\t[2]\tMMBINI   \t0 1 6 0\t; __add
\t18\t[2]\tMULK     \t6 0 3\t; 2
\t19\t[2]\tMMBINK   \t0 3 8 0\t; __mul 2
\t20\t[2]\tSETTABLE \t1 5 6
\t21\t[2]\tCLOSURE  \t5 0
\t22\t[2]\tSETFIELD \t1 4 5\t; \"f\"
\t23\t[2]\tSETLIST  \t1 3 0
\t24\t[2]\tRETURN   \t1 2 1\t; 1 out
\t25\t[2]\tRETURN   \t1 1 1\t; 0 out
constants (5):
\t0\tS\t\"x\"
\t1\tS\t\"y\"
\t2\tS\t\"b\"
\t3\tI\t2
\t4\tS\t\"f\"
locals (1):
\t0\ta\t3\t26
upvalues (1):
\t0\t_ENV\t1\t0

function <stdin:2,2> (1 instruction)
0 params, 2 slots, 0 upvalues, 0 locals, 0 constants, 0 functions
\t1\t[2]\tRETURN0  \t
constants (0):
locals (0):
upvalues (0):
",
    );
}

/// The hash size hint is rounded to a power of two (`ceil(log2(n)) + 1`).
#[test]
fn table_hash_size() {
    assert_listing(
        "return {a=1}, {a=1, b=2}, {a=1, b=2, c=3}, {a=1, b=2, c=3, d=4, e=5}",
        "
main <stdin:0,0> (22 instructions)
0+ params, 4 slots, 1 upvalue, 0 locals, 10 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tNEWTABLE \t0 1 0\t; 0
\t3\t[1]\tEXTRAARG \t0
\t4\t[1]\tSETFIELD \t0 0 1k\t; \"a\" 1
\t5\t[1]\tNEWTABLE \t1 2 0\t; 0
\t6\t[1]\tEXTRAARG \t0
\t7\t[1]\tSETFIELD \t1 0 1k\t; \"a\" 1
\t8\t[1]\tSETFIELD \t1 2 3k\t; \"b\" 2
\t9\t[1]\tNEWTABLE \t2 3 0\t; 0
\t10\t[1]\tEXTRAARG \t0
\t11\t[1]\tSETFIELD \t2 0 1k\t; \"a\" 1
\t12\t[1]\tSETFIELD \t2 2 3k\t; \"b\" 2
\t13\t[1]\tSETFIELD \t2 4 5k\t; \"c\" 3
\t14\t[1]\tNEWTABLE \t3 4 0\t; 0
\t15\t[1]\tEXTRAARG \t0
\t16\t[1]\tSETFIELD \t3 0 1k\t; \"a\" 1
\t17\t[1]\tSETFIELD \t3 2 3k\t; \"b\" 2
\t18\t[1]\tSETFIELD \t3 4 5k\t; \"c\" 3
\t19\t[1]\tSETFIELD \t3 6 7k\t; \"d\" 4
\t20\t[1]\tSETFIELD \t3 8 9k\t; \"e\" 5
\t21\t[1]\tRETURN   \t0 5 1\t; 4 out
\t22\t[1]\tRETURN   \t0 1 1\t; 0 out
constants (10):
\t0\tS\t\"a\"
\t1\tI\t1
\t2\tS\t\"b\"
\t3\tI\t2
\t4\tS\t\"c\"
\t5\tI\t3
\t6\tS\t\"d\"
\t7\tI\t4
\t8\tS\t\"e\"
\t9\tI\t5
locals (0):
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

// ---------------------------------------------------------------------------
// Function bodies and closures

/// A function expression: its prototype, `CLOSURE` and the final return.
#[test]
fn function_expression() {
    assert_listing(
        "local f = function(a, b) return a + b end\nreturn f",
        "
main <stdin:0,0> (4 instructions)
0+ params, 2 slots, 1 upvalue, 1 local, 0 constants, 1 function
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tCLOSURE  \t0 0
\t3\t[2]\tRETURN   \t0 2 1\t; 1 out
\t4\t[2]\tRETURN   \t1 1 1\t; 0 out
constants (0):
locals (1):
\t0\tf\t3\t5
upvalues (1):
\t0\t_ENV\t1\t0

function <stdin:1,1> (4 instructions)
2 params, 3 slots, 0 upvalues, 2 locals, 0 constants, 0 functions
\t1\t[1]\tADD      \t2 0 1
\t2\t[1]\tMMBIN    \t0 1 6\t; __add
\t3\t[1]\tRETURN1  \t2
\t4\t[1]\tRETURN0  \t
constants (0):
locals (2):
\t0\ta\t1\t5
\t1\tb\t1\t5
upvalues (0):
",
    );
}

/// Nested functions capture locals of enclosing functions as upvalues.
#[test]
fn function_nested_upvalues() {
    assert_listing(
        "local a = 1\nlocal f = function(b)\n  local c = 2\n  return function() return a, b, c, d end\nend\nreturn f",
        "
main <stdin:0,0> (5 instructions)
0+ params, 2 slots, 1 upvalue, 2 locals, 0 constants, 1 function
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tLOADI    \t0 1
\t3\t[5]\tCLOSURE  \t1 0
\t4\t[6]\tRETURN   \t1 2 1k\t; 1 out
\t5\t[6]\tRETURN   \t2 1 1k\t; 0 out
constants (0):
locals (2):
\t0\ta\t3\t6
\t1\tf\t4\t6
upvalues (1):
\t0\t_ENV\t1\t0

function <stdin:2,5> (4 instructions)
1 param, 3 slots, 2 upvalues, 2 locals, 0 constants, 1 function
\t1\t[3]\tLOADI    \t1 2
\t2\t[4]\tCLOSURE  \t2 0
\t3\t[4]\tRETURN   \t2 2 0k\t; 1 out
\t4\t[5]\tRETURN   \t2 1 0k\t; 0 out
constants (0):
locals (2):
\t0\tb\t1\t5
\t1\tc\t2\t5
upvalues (2):
\t0\ta\t1\t0
\t1\t_ENV\t0\t0

function <stdin:4,4> (6 instructions)
0 params, 4 slots, 4 upvalues, 0 locals, 1 constant, 0 functions
\t1\t[4]\tGETUPVAL \t0 0\t; a
\t2\t[4]\tGETUPVAL \t1 1\t; b
\t3\t[4]\tGETUPVAL \t2 2\t; c
\t4\t[4]\tGETTABUP \t3 3 0\t; _ENV \"d\"
\t5\t[4]\tRETURN   \t0 5 0\t; 4 out
\t6\t[4]\tRETURN0  \t
constants (1):
\t0\tS\t\"d\"
locals (0):
upvalues (4):
\t0\ta\t0\t0
\t1\tb\t1\t0
\t2\tc\t1\t1
\t3\t_ENV\t0\t1
",
    );
}

/// `linedefined`, `lastlinedefined` and the line of `CLOSURE` (the `end`).
#[test]
fn function_lines() {
    assert_listing(
        "local f = function(a,\n  b)\n\n  return a\n\nend\nlocal g = function() end",
        "
main <stdin:0,0> (4 instructions)
0+ params, 2 slots, 1 upvalue, 2 locals, 0 constants, 2 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[6]\tCLOSURE  \t0 0
\t3\t[7]\tCLOSURE  \t1 1
\t4\t[7]\tRETURN   \t2 1 1\t; 0 out
constants (0):
locals (2):
\t0\tf\t3\t5
\t1\tg\t4\t5
upvalues (1):
\t0\t_ENV\t1\t0

function <stdin:1,6> (2 instructions)
2 params, 2 slots, 0 upvalues, 2 locals, 0 constants, 0 functions
\t1\t[4]\tRETURN1  \t0
\t2\t[6]\tRETURN0  \t
constants (0):
locals (2):
\t0\ta\t1\t3
\t1\tb\t1\t3
upvalues (0):

function <stdin:7,7> (1 instruction)
0 params, 2 slots, 0 upvalues, 0 locals, 0 constants, 0 functions
\t1\t[7]\tRETURN0  \t
constants (0):
locals (0):
upvalues (0):
",
    );
}

/// Several functions in one chunk, nested at several levels.
#[test]
fn function_many() {
    assert_listing(
        "local t = {function() return 1 end, function() return function() return 2 end end}\nreturn function(...) return ... end",
        "
main <stdin:0,0> (9 instructions)
0+ params, 3 slots, 1 upvalue, 1 local, 0 constants, 3 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tNEWTABLE \t0 0 2\t; 2
\t3\t[1]\tEXTRAARG \t0
\t4\t[1]\tCLOSURE  \t1 0
\t5\t[1]\tCLOSURE  \t2 1
\t6\t[1]\tSETLIST  \t0 2 0
\t7\t[2]\tCLOSURE  \t1 2
\t8\t[2]\tRETURN   \t1 2 1\t; 1 out
\t9\t[2]\tRETURN   \t1 1 1\t; 0 out
constants (0):
locals (1):
\t0\tt\t7\t10
upvalues (1):
\t0\t_ENV\t1\t0

function <stdin:1,1> (3 instructions)
0 params, 2 slots, 0 upvalues, 0 locals, 0 constants, 0 functions
\t1\t[1]\tLOADI    \t0 1
\t2\t[1]\tRETURN1  \t0
\t3\t[1]\tRETURN0  \t
constants (0):
locals (0):
upvalues (0):

function <stdin:1,1> (3 instructions)
0 params, 2 slots, 0 upvalues, 0 locals, 0 constants, 1 function
\t1\t[1]\tCLOSURE  \t0 0
\t2\t[1]\tRETURN1  \t0
\t3\t[1]\tRETURN0  \t
constants (0):
locals (0):
upvalues (0):

function <stdin:1,1> (3 instructions)
0 params, 2 slots, 0 upvalues, 0 locals, 0 constants, 0 functions
\t1\t[1]\tLOADI    \t0 2
\t2\t[1]\tRETURN1  \t0
\t3\t[1]\tRETURN0  \t
constants (0):
locals (0):
upvalues (0):

function <stdin:2,2> (4 instructions)
0+ params, 2 slots, 0 upvalues, 1 local, 0 constants, 0 functions
\t1\t[2]\tVARARGPREP\t0
\t2\t[2]\tVARARG   \t1 0 0\t; all out
\t3\t[2]\tRETURN   \t1 0 1\t; all out
\t4\t[2]\tRETURN   \t1 1 1\t; 0 out
constants (0):
locals (1):
\t0\t(vararg table)\t2\t5
upvalues (0):
",
    );
}

/// A method body has the implicit parameter `self`.
#[test]
fn function_method_body() {
    assert_listing(
        "local t = {}\nfunction t:m(a) return self, a end",
        "
main <stdin:0,0> (6 instructions)
0+ params, 2 slots, 1 upvalue, 1 local, 1 constant, 1 function
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tNEWTABLE \t0 0 0\t; 0
\t3\t[1]\tEXTRAARG \t0
\t4\t[2]\tCLOSURE  \t1 0
\t5\t[2]\tSETFIELD \t0 0 1\t; \"m\"
\t6\t[2]\tRETURN   \t1 1 1\t; 0 out
constants (1):
\t0\tS\t\"m\"
locals (1):
\t0\tt\t4\t7
upvalues (1):
\t0\t_ENV\t1\t0

function <stdin:2,2> (4 instructions)
2 params, 4 slots, 0 upvalues, 2 locals, 0 constants, 0 functions
\t1\t[2]\tMOVE     \t2 0
\t2\t[2]\tMOVE     \t3 1
\t3\t[2]\tRETURN   \t2 3 0\t; 2 out
\t4\t[2]\tRETURN0  \t
constants (0):
locals (2):
\t0\tself\t1\t5
\t1\ta\t1\t5
upvalues (0):
",
    );
}

// ---------------------------------------------------------------------------
// Lines across several source lines

/// Binary and unary operators get the line of the operator; operands are
/// loaded at the line of their last token.
#[test]
fn operator_lines() {
    assert_listing(
        "local a, b = ...\nreturn a\n+\nb, -\na, a\n*\n2, 1\n+\na, a\n==\nb",
        "
main <stdin:0,0> (15 instructions)
0+ params, 7 slots, 1 upvalue, 2 locals, 1 constant, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tVARARG   \t0 0 3\t; 2 out
\t3\t[3]\tADD      \t2 0 1
\t4\t[3]\tMMBIN    \t0 1 6\t; __add
\t5\t[4]\tUNM      \t3 0
\t6\t[6]\tMULK     \t4 0 0\t; 2
\t7\t[6]\tMMBINK   \t0 0 8 0\t; __mul 2
\t8\t[8]\tADDI     \t5 0 1
\t9\t[8]\tMMBINI   \t0 1 6 1\t; __add flip
\t10\t[11]\tEQ       \t0 1 1
\t11\t[11]\tJMP      \t1\t; to 13
\t12\t[11]\tLFALSESKIP\t6
\t13\t[11]\tLOADTRUE \t6
\t14\t[11]\tRETURN   \t2 6 1\t; 5 out
\t15\t[11]\tRETURN   \t2 1 1\t; 0 out
constants (1):
\t0\tI\t2
locals (2):
\t0\ta\t3\t16
\t1\tb\t3\t16
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

/// A merged `CONCAT` keeps the line of the last `..`.
#[test]
fn concat_lines() {
    assert_listing(
        "local a, b, c = ...\nreturn a\n..\nb\n..\nc",
        "
main <stdin:0,0> (8 instructions)
0+ params, 6 slots, 1 upvalue, 3 locals, 0 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tVARARG   \t0 0 4\t; 3 out
\t3\t[3]\tMOVE     \t3 0
\t4\t[5]\tMOVE     \t4 1
\t5\t[6]\tMOVE     \t5 2
\t6\t[5]\tCONCAT   \t3 3
\t7\t[6]\tRETURN   \t3 2 1\t; 1 out
\t8\t[6]\tRETURN   \t3 1 1\t; 0 out
constants (0):
locals (3):
\t0\ta\t3\t9
\t1\tb\t3\t9
\t2\tc\t3\t9
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

/// A call gets the line of its `(`; the arguments are closed at the line
/// of `)`.
#[test]
fn call_lines() {
    assert_listing(
        "local f, o = ...\nreturn f(\n1,\n2\n), f\n(\n), o\n:m\n(1\n)",
        "
main <stdin:0,0> (13 instructions)
0+ params, 7 slots, 1 upvalue, 2 locals, 1 constant, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tVARARG   \t0 0 3\t; 2 out
\t3\t[2]\tMOVE     \t2 0
\t4\t[3]\tLOADI    \t3 1
\t5\t[5]\tLOADI    \t4 2
\t6\t[2]\tCALL     \t2 3 2\t; 2 in 1 out
\t7\t[5]\tMOVE     \t3 0
\t8\t[6]\tCALL     \t3 1 2\t; 0 in 1 out
\t9\t[8]\tSELF     \t4 1 0
\t10\t[10]\tLOADI    \t6 1
\t11\t[9]\tCALL     \t4 3 0\t; 2 in all out
\t12\t[10]\tRETURN   \t2 0 1\t; all out
\t13\t[10]\tRETURN   \t2 1 1\t; 0 out
constants (1):
\t0\tS\t\"m\"
locals (2):
\t0\tf\t3\t14
\t1\to\t3\t14
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

/// `NEWTABLE` gets the line before `{`; items are stored at the separators
/// and the `}`.
#[test]
fn table_lines() {
    assert_listing(
        "local a = ...\nreturn\n{\n1,\nx\n=\na,\n[2]\n=\n3,\na\n}",
        "
main <stdin:0,0> (11 instructions)
0+ params, 4 slots, 1 upvalue, 1 local, 2 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tVARARG   \t0 0 2\t; 1 out
\t3\t[2]\tNEWTABLE \t1 2 2\t; 2
\t4\t[2]\tEXTRAARG \t0
\t5\t[4]\tLOADI    \t2 1
\t6\t[7]\tSETFIELD \t1 0 0\t; \"x\"
\t7\t[10]\tSETI     \t1 2 1k\t; 3
\t8\t[12]\tMOVE     \t3 0
\t9\t[12]\tSETLIST  \t1 2 0
\t10\t[12]\tRETURN   \t1 2 1\t; 1 out
\t11\t[12]\tRETURN   \t1 1 1\t; 0 out
constants (2):
\t0\tS\t\"x\"
\t1\tI\t3
locals (1):
\t0\ta\t3\t12
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

/// Jumps of `and`/`or` and the boolean loads of a comparison.
#[test]
fn and_or_lines() {
    assert_listing(
        "local a, b = ...\nreturn a\nand\nb\nor\n(a\n<\nb)",
        "
main <stdin:0,0> (12 instructions)
0+ params, 3 slots, 1 upvalue, 2 locals, 0 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tVARARG   \t0 0 3\t; 2 out
\t3\t[3]\tTEST     \t0 0
\t4\t[3]\tJMP      \t2\t; to 7
\t5\t[5]\tTESTSET  \t2 1 1
\t6\t[5]\tJMP      \t4\t; to 11
\t7\t[8]\tLT       \t0 1 1
\t8\t[8]\tJMP      \t1\t; to 10
\t9\t[8]\tLFALSESKIP\t2
\t10\t[8]\tLOADTRUE \t2
\t11\t[8]\tRETURN   \t2 2 1\t; 1 out
\t12\t[8]\tRETURN   \t2 1 1\t; 0 out
constants (0):
locals (2):
\t0\ta\t3\t13
\t1\tb\t3\t13
upvalues (1):
\t0\t_ENV\t1\t0
",
    );
}

// ---------------------------------------------------------------------------
// Constant and size limits

/// Past the 256 constants that fit an `RK` operand, keys, method names and
/// constant operands go into registers: `GETTABLE` instead of `GETFIELD`,
/// `MOVE` + `GETTABLE` instead of `SELF`, `ADD` instead of `ADDK`, `EQ`
/// instead of `EQK`.
#[test]
fn rk_constant_limit() {
    let src = format!(
        "local t = ...\nlocal k = {{{}}}\nreturn t.x, t:m(), t + 1000.5, t == \"zzz\", t[\"y\"]",
        (0..256)
            .map(|i| format!("{i}.5"))
            .collect::<Vec<_>>()
            .join(", ")
    );
    assert_listing_lines(
        &src,
        &[
            "main <",
            "NEWTABLE",
            "EXTRAARG",
            "SETLIST",
            "GETTABLE",
            "GETFIELD",
            "SELF",
            "MOVE",
            "\tEQ",
            "ADD",
            "MMBIN",
            "CALL",
            "RETURN",
            "constants (",
        ],
        "main <stdin:0,0> (284 instructions)
\t3\t[2]\tNEWTABLE \t1 0 256\t; 256
\t4\t[2]\tEXTRAARG \t0
\t55\t[2]\tSETLIST  \t1 50 0
\t106\t[2]\tSETLIST  \t1 50 50
\t157\t[2]\tSETLIST  \t1 50 100
\t208\t[2]\tSETLIST  \t1 50 150
\t259\t[2]\tSETLIST  \t1 50 200
\t266\t[2]\tSETLIST  \t1 6 250
\t268\t[3]\tGETTABLE \t2 0 2
\t270\t[3]\tMOVE     \t4 0
\t271\t[3]\tGETTABLE \t3 0 5
\t272\t[3]\tCALL     \t3 2 2\t; 1 in 1 out
\t274\t[3]\tADD      \t4 0 4
\t275\t[3]\tMMBIN    \t0 4 6\t; __add
\t277\t[3]\tEQ       \t0 5 1
\t282\t[3]\tGETTABLE \t6 0 6
\t283\t[3]\tRETURN   \t2 6 1\t; 5 out
\t284\t[3]\tRETURN   \t2 1 1\t; 0 out
constants (261):
",
    );
}

/// An array size or a `SETLIST` count above 1023 needs `EXTRAARG` and the
/// `k` flag.
#[test]
fn table_extra_args() {
    let src = format!(
        "return {{{}}}",
        (1..=1100)
            .map(|i| format!("{i}"))
            .collect::<Vec<_>>()
            .join(", ")
    );
    assert_listing_lines(
        &src,
        &["main <", "NEWTABLE", "EXTRAARG", "SETLIST"],
        "main <stdin:0,0> (1128 instructions)
\t2\t[1]\tNEWTABLE \t0 0 76k\t; 332
\t3\t[1]\tEXTRAARG \t1
\t54\t[1]\tSETLIST  \t0 50 0
\t105\t[1]\tSETLIST  \t0 50 50
\t156\t[1]\tSETLIST  \t0 50 100
\t207\t[1]\tSETLIST  \t0 50 150
\t258\t[1]\tSETLIST  \t0 50 200
\t309\t[1]\tSETLIST  \t0 50 250
\t360\t[1]\tSETLIST  \t0 50 300
\t411\t[1]\tSETLIST  \t0 50 350
\t462\t[1]\tSETLIST  \t0 50 400
\t513\t[1]\tSETLIST  \t0 50 450
\t564\t[1]\tSETLIST  \t0 50 500
\t615\t[1]\tSETLIST  \t0 50 550
\t666\t[1]\tSETLIST  \t0 50 600
\t717\t[1]\tSETLIST  \t0 50 650
\t768\t[1]\tSETLIST  \t0 50 700
\t819\t[1]\tSETLIST  \t0 50 750
\t870\t[1]\tSETLIST  \t0 50 800
\t921\t[1]\tSETLIST  \t0 50 850
\t972\t[1]\tSETLIST  \t0 50 900
\t1023\t[1]\tSETLIST  \t0 50 950
\t1074\t[1]\tSETLIST  \t0 50 1000
\t1125\t[1]\tSETLIST  \t0 50 26k\t; 262
\t1126\t[1]\tEXTRAARG \t1
",
    );
}
