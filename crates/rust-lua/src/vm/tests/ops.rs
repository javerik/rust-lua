//! Differential cases captured from `lua5.5` (5.5.1). See `tests/mod.rs`.

use super::{check, check_err};

#[test]
fn integer_and_float_edges() {
    check(
        r#"local min, max = -9223372036854775807 - 1, 9223372036854775807
local a, z, nz, f = 3, 0, -0.0, 2.0
print(min // -1, min % -1, max + 1, -min, min * -1)
print(a // 0.0, a // nz, 1 / nz, nz + nz, nz * f, nz / f)
print(a + f, a - f, a * f, a / f, a // f, a % f, a ^ f)
print(a // -f, a % -f, -a // f, -a % f)
print(a & f, a | f, a ~ f, ~f, a << 64, a >> 64, a << -64, a >> -64)
local shift = min
print(a << shift, a >> shift, -1 >> 1, 1 << 63)"#,
        "-9223372036854775808\t0\t-9223372036854775808\t-9223372036854775808\t-9223372036854775808\ninf\t-inf\t-inf\t-0.0\t-0.0\t-0.0\n5.0\t1.0\t6.0\t1.5\t1.0\t1.0\t9.0\n-2.0\t-1.0\t-2.0\t1.0\n2\t3\t1\t-3\t0\t0\t0\t0\n0\t0\t9223372036854775807\t-9223372036854775808\n",
    );
}

#[test]
fn mixed_numeric_order() {
    check(
        r#"local big, rounded = (1 << 53) + 1, 2^53
local min, max, bound = -9223372036854775807 - 1, 9223372036854775807, 2^63
print(big == rounded, big < rounded, big <= rounded, rounded < big, rounded <= big)
print(max == bound, max < bound, max <= bound, bound < max, bound <= max)
print(min == -bound, min < -bound, min <= -bound, -bound < min, -bound <= min)
local nan, inf = 0/0, 1/0
print(nan == nan, nan < 1, nan <= 1, 1 < nan, 1 <= nan)
print(max < inf, -inf < min, inf <= inf, -0.0 == 0, -0.0 < 0)
local i, f = 1, 1.5
print(i < f, f < i, i <= f, f <= i)"#,
        "false\tfalse\tfalse\ttrue\ttrue\nfalse\ttrue\ttrue\tfalse\tfalse\ntrue\tfalse\ttrue\tfalse\ttrue\nfalse\tfalse\tfalse\tfalse\tfalse\ntrue\ttrue\ttrue\ttrue\tfalse\ntrue\tfalse\ttrue\tfalse\n",
    );
}

#[test]
fn byte_order_and_concat_format() {
    check(
        r#"local a, b, c = "a\0b", "a\0c", "a\0b\0"
print(a < b, a <= a, a < c, c > a, "\255" > "\127", "Z" < "a")
local i, f, z = 3, 3.0, -0.0
print(i .. ":" .. f .. ":" .. z, "" .. f, f .. "", z .. "")
print(#a, #"\0", #{1,2,3})"#,
        "true\ttrue\ttrue\ttrue\ttrue\ttrue\n3:3.0:-0.0\t3.0\t3.0\t-0.0\n3\t1\t3\n",
    );
}

#[test]
fn integer_divide_by_zero() {
    check_err(
        r#"local function f() return 0 end
print(3 // f())"#,
        "",
        "stdin:2: attempt to divide by zero",
    );
}

#[test]
fn integer_modulo_by_zero() {
    check_err(
        r#"local function f() return 0 end
print(3 % f())"#,
        "",
        "stdin:2: attempt to perform 'n%0'",
    );
}

#[test]
fn string_bitwise_rejected() {
    check_err(
        r#"local function f() return "3" end
print(f() | 1)"#,
        "",
        "stdin:2: attempt to perform bitwise operation on a string value",
    );
}

#[test]
fn fractional_bitwise_rejected() {
    check_err(
        r#"local function f() return 3.5 end
print(1 | f())"#,
        "",
        "stdin:2: number has no integer representation",
    );
}

#[test]
fn nonfinite_bitwise_rejected() {
    check_err(
        r#"local function f() return 1/0 end
print(f() & 1)"#,
        "",
        "stdin:2: number has no integer representation",
    );
}

/// A bitwise operation on a float that does not need a metamethod: the
/// error comes from the integer conversion inside the operation, not from
/// the metamethod fallback.
#[test]
fn float_bitwise_without_a_metamethod() {
    check_err(
        r#"print(1.5 | 0)"#,
        "",
        "stdin:1: number has no integer representation",
    );
}

/// `not` and the conditional jumps of `if`; both read a register without a
/// metamethod.
#[test]
fn not_and_conditional_jumps() {
    check(
        r#"local n, t, s = nil, 1, "s"
print(not n, not t, not s)
if t then print("then") end
if n then print("no") else print("else") end
local a, b = 1, nil
print(a and b, a or b)"#,
        "true\tfalse\tfalse\nthen\nelse\nnil\t1\n",
    );
}
