//! Differential cases captured from `lua5.5` (5.5.1). See `tests/mod.rs`.

use super::{check, check_err, check_libs};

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

#[test]
fn integer_reduction_and_fallback() {
    super::check_libs(
        r#"local sum = 9223372036854775807
for i = 19999, 1, -2 do sum = sum + i end
print(sum)
local n = 0
for i = 1, 200 do n = n + i; if i == 150 then break end end
print(n)
local hooks = 0
local function count() hooks = hooks + 1 end
debug.sethook(count, "", 1)
for i = 1, 100 do n = n + i end
debug.sethook()
print(n, hooks)"#,
        "-9223372036754775809\n11325\n16375\t207\n",
    );
    check_err(
        r#"local sum = setmetatable({}, {__add = function() return false end})
for i = 1, 200 do
  sum = sum + i
end"#,
        "",
        "stdin:3: attempt to perform arithmetic on a boolean value (local 'sum')",
    );
}

/// The inline common cases of `OP_EQK`, `OP_LEN` and `OP_SETI` in the
/// threaded interpreter and their out-of-line rest (#156): every constant
/// type against every operand type, long strings, `-0.0` and NaN; lengths of
/// strings, empty, full, appended and holed arrays, tables with a hash part
/// and `__len`; stores of collectables, appends, `__newindex` and errors.
#[test]
fn eqk_len_seti_fast_paths_and_their_rest() {
    check_libs(
        r#"local long = string.rep("x", 50)
local long2 = string.rep("x", 49) .. "x"
local vals = {1, 1.0, -0.0, 0, 2^53, "a", "ab", long2, true, false, nil, {}, print, 0/0}
local out = {}
for i = 1, 14 do
  local x = vals[i]
  out[#out + 1] = tostring(x == 1) .. tostring(x == 1.0) .. tostring(x == 0)
    .. tostring(x == 0.0) .. tostring(x == "a") .. tostring(x == true)
    .. tostring(x == nil) .. tostring(x == false) .. tostring(x == 9007199254740992)
    .. tostring(x == long) .. tostring(x ~= "ab")
end
print(table.concat(out, " "))
local s = 0
for i = 1, 300 do if i == 7 or i == 7.0 then s = s + 1 end end
print(s)
local e = {}
print(#e, #"", #"hello", #long)
local t = {1, 2, 3}
print(#t)
t[4] = 4 print(#t)
t[5] = 5 t[6] = 6 print(#t)
t[6] = nil print(#t)
t[3] = nil print(#t)
local m = {1, 2, 3, x = 1}
print(#m)
m[4] = 4 print(#m)
local h = setmetatable({1, 2}, {__len = function() return 42 end})
print(#h)
local full = {}
for i = 1, 16 do full[i] = i end
print(#full)
full[17] = 17 print(#full)
local holes = {}
for i = 1, 20 do holes[#holes + 1] = i end
print(#holes)
local q = {0, 0, 0}
for i = 1, 5 do q[1] = i q[2] = "s" .. i q[3] = {i} q[4] = i end
print(q[1], q[2], q[3][1], q[4], #q)
local seen = {}
local p = setmetatable({}, {__newindex = function(_, k, v) seen[#seen + 1] = k .. "=" .. v end})
p[1] = 10 p[2] = 20
print(table.concat(seen, ","), rawlen(p))
local ok, err = pcall(function() local n = nil; n[1] = 5 end)
print(ok, err)
ok, err = pcall(function() return #5 end)
print(ok, err)"#,
        "truetruefalsefalsefalsefalsefalsefalsefalsefalsetrue truetruefalsefalsefalsefalsefalsefalsefalsefalsetrue falsefalsetruetruefalsefalsefalsefalsefalsefalsetrue falsefalsetruetruefalsefalsefalsefalsefalsefalsetrue falsefalsefalsefalsefalsefalsefalsefalsetruefalsetrue falsefalsefalsefalsetruefalsefalsefalsefalsefalsetrue falsefalsefalsefalsefalsefalsefalsefalsefalsefalsefalse falsefalsefalsefalsefalsefalsefalsefalsefalsetruetrue falsefalsefalsefalsefalsetruefalsefalsefalsefalsetrue falsefalsefalsefalsefalsefalsefalsetruefalsefalsetrue falsefalsefalsefalsefalsefalsetruefalsefalsefalsetrue falsefalsefalsefalsefalsefalsefalsefalsefalsefalsetrue falsefalsefalsefalsefalsefalsefalsefalsefalsefalsetrue falsefalsefalsefalsefalsefalsefalsefalsefalsefalsetrue\n1\n0\t0\t5\t50\n3\n4\n6\n5\n5\n3\n4\n42\n16\n17\n20\n5\ts5\t5\t5\t4\n1=10,2=20\t0\nfalse\tstdin:43: attempt to index a nil value (local 'n')\nfalse\tstdin:45: attempt to get length of a number value\n",
    );
}
