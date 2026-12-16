//! Tests of the foundation (#35): loading, calls, multiple results,
//! varargs, tail calls, closures and upvalues, `for` loops, raw table
//! access and garbage collection during execution. See the module
//! documentation of `tests` for how the expected results were generated.

use super::{check, check_err};

/// Loading a chunk, constants and `print` of the basic values.
#[test]
fn loading_and_values() {
    check(
        r#"print(1, -2, 2.5, -0.0, 1e100, 2^63, "s", true, false, nil)"#,
        "1\t-2\t2.5\t-0.0\t1e+100\t9.2233720368547758e+18\ts\ttrue\tfalse\tnil\n",
    );
    check(r#"print()"#, "\n");
    check(r#"print("a\0b", "")"#, "a\0b\t\n");
    check(
        r#"local x = 9007199254740993 print(x, 0x7fffffffffffffff, 0xffffffffffffffff)"#,
        "9007199254740993\t9223372036854775807\t-1\n",
    );
    check(r#"x = 1 local y = 2 print(x, y, z)"#, "1\t2\tnil\n");
    check(r#"local a, b, c = 1 print(a, b, c)"#, "1\tnil\tnil\n");
}

/// The number cases of the arithmetic and bitwise opcodes (constant
/// folding is avoided with locals).
#[test]
fn arithmetic_fast_paths() {
    check(
        r#"local a, b = 7, 2
print(a + b, a - b, a * b, a / b, a % b, a // b, a ^ b)
print(-a // b, -a % b, a // -b, a % -b)
local c, d = 7.5, 2
print(c + d, c - d, c * d, c / d, c % d, c // d, c ^ d)
print(-c // d, -c % d, a / 0, -a / 0, a // 0.0)"#,
        "9\t5\t14\t3.5\t1\t3\t49.0\n-4\t1\t-4\t-1\n9.5\t5.5\t15.0\t3.75\t1.5\t3.0\t56.25\n-4.0\t0.5\tinf\t-inf\tinf\n",
    );
    check(
        r#"local a = 5
print(a + 1, a - 1, a * 2, a % 3, a // 2, a / 2, a ^ 2, 2 ^ a)
print(a + 1.5, a - 0.5, 1 - a, 2 * a, 10 // a, 10 % a, 1 / a)
local f = 2.5
print(f + 1, f * 2, -f, - -f, -a)"#,
        "6\t4\t10\t2\t2\t2.5\t25.0\t32.0\n6.5\t4.5\t-4\t10\t2\t0\t0.2\n3.5\t5.0\t-2.5\t2.5\t-5\n",
    );
    check(
        r#"local m, n = 9223372036854775807, (-9223372036854775807 - 1)
print(m + 1, n - 1, m * 2, -n, n // -1, n % -1)"#,
        "-9223372036854775808\t9223372036854775807\t-2\t-9223372036854775808\t-9223372036854775808\t0\n",
    );
    check(
        r#"local a, b = 0xF0, 0x3C
print(a & b, a | b, a ~ b, ~a, a << 4, a >> 4, a << -4, a >> -4)
print(1 << 63, 1 << 64, -1 >> 1, -1 >> 64, 3.0 & 1, a & 7, a | 1, a ~ 1)
print(1 << a, a >> 1, 2 << 1, 2.0 >> 1)"#,
        "48\t252\t204\t-241\t3840\t15\t15\t3840\n-9223372036854775808\t0\t9223372036854775807\t0\t1\t0\t241\t241\n0\t120\t4\t1\n",
    );
    check_err(
        r#"local a, b = 7, 0
print(a % b)"#,
        "",
        "stdin:2: attempt to perform 'n%0'",
    );
    check_err(
        r#"local a, b = 7, 0
print(a // b)"#,
        "",
        "stdin:2: attempt to divide by zero",
    );
    check_err(
        r#"local a = 1.5
local function f() return a end
print(f() | 1)"#,
        "",
        "stdin:3: number has no integer representation",
    );
}

/// Equality, order, `not`, `and`, `or` and the test opcodes.
#[test]
fn comparison_and_logic() {
    check(
        r#"local i, f, s, t = 1, 1.0, "1", {}
print(i == f, i == s, t == t, t == {}, i ~= f, nil == false)
print(i < 2, i <= 1, 2 > f, f >= 1, 1 < 1.5, -1 > -1.5)
print(9007199254740993 < 9007199254740992.0, 9007199254740993 > 9007199254740992.0)
print("a" < "b", "a" <= "a", "b" > "a", "" < "a", "a\0b" < "a\0c", "Z" < "a")
local nan = 0/0
print(nan == nan, nan ~= nan, nan < nan, nan <= 1, 1 < nan)"#,
        "true\tfalse\ttrue\tfalse\tfalse\tfalse\ntrue\ttrue\ttrue\ttrue\ttrue\ttrue\nfalse\ttrue\ntrue\ttrue\ttrue\ttrue\ttrue\ttrue\nfalse\ttrue\tfalse\tfalse\tfalse\n",
    );
    check(
        r#"local a = 3
print(a == 3, a ~= 3, a < 5, a <= 2, a > 2, a >= 4)
local f = 3.5
print(f == 3.5, f < 4, f <= 3, f > 3, f >= 3.5, f == 3)
local s = "x"
print(s == "x", s ~= "y", s == 1)"#,
        "true\tfalse\ttrue\tfalse\ttrue\tfalse\ntrue\ttrue\tfalse\ttrue\ttrue\tfalse\ntrue\ttrue\tfalse\n",
    );
    check(
        r#"local x, y = nil, 0
print(not x, not y, x and 1, y and 1, x or 2, y or 2, x or false)
local z = x or y and "z"
print(z, false or nil, nil and false)
if x then print("no") elseif y then print("yes") end"#,
        "true\tfalse\tnil\t1\t2\t0\tfalse\nz\tnil\tnil\nyes\n",
    );
    check_err(
        r#"local function f() return {} end
print(f() < 1)"#,
        "",
        "stdin:2: attempt to compare table with number",
    );
    check_err(
        r#"local function f() return "a" end
print(f() < 1)"#,
        "",
        "stdin:2: attempt to compare string with number",
    );
    check_err(
        r#"local function f() return {} end
print(f() <= f())"#,
        "",
        "stdin:2: attempt to compare two table values",
    );
}

/// Concatenation of strings and numbers, and the raw length
/// operator.
#[test]
fn strings_concat_and_length() {
    check(
        r#"local a, b = 1, 2.5
print(a .. "x" .. b .. a, "" .. a, a .. "", -0.0 .. "", 2^63 .. "")
local long = "0123456789012345678901234567890123456789" .. a
print(long, #long, long == "0123456789012345678901234567890123456789" .. "1")
local e = ""
print(e .. e, e .. "y", "y" .. e, #e)"#,
        "1x2.51\t1\t1\t-0.0\t9.2233720368547758e+18\n01234567890123456789012345678901234567891\t41\ttrue\n\ty\ty\t0\n",
    );
    check(
        r#"local t = {1, 2, 3, nil}
local s = "hello"
print(#t, #s, #"", #{n = 1})"#,
        "3\t5\t0\t0\n",
    );
    check_err(
        r#"local function f() end
print("x" .. f())"#,
        "",
        "stdin:2: attempt to concatenate a nil value",
    );
    check(
        r#"local function f() return {} end
print(#f())"#,
        "0\n",
    );
}

/// Calls, multiple results and their adjustment, and calls of Rust
/// functions.
#[test]
fn calls_and_results() {
    check(
        r#"local function f() return 1, 2, 3 end
print(f())
print((f()))
print(f(), f())
print(f(), 10)
local a, b, c, d = f()
print(a, b, c, d)
local t = {f(), f()}
print(#t, t[1], t[4], t[6])
local function none() end
print(none(), none())
print((none()))"#,
        "1\t2\t3\n1\n1\t1\t2\t3\n1\t10\n1\t2\t3\tnil\n4\t1\t3\tnil\nnil\nnil\n",
    );
    check(
        r#"local function sum(a, b, c) return (a or 0) + (b or 0) + (c or 0) end
print(sum(), sum(1), sum(1, 2), sum(1, 2, 3), sum(1, 2, 3, 4))
local function id(...) return ... end
print(id(1, nil, 3, nil))
print(assert(1, 2, 3))
print(assert(id(4, 5)))"#,
        "0\t1\t3\t6\t6\n1\tnil\t3\tnil\n1\t2\t3\n4\t5\n",
    );
    check(
        r#"local obj = {n = 2}
function obj.get(self) return self.n end
function obj:inc(by) self.n = self.n + (by or 1) return self end
print(obj:inc():inc(3):get(), obj.get(obj))"#,
        "6\t6\n",
    );
    check_err(
        r#"local function f() end
f()()"#,
        "",
        "stdin:2: attempt to call a nil value",
    );
    check_err(
        r#"print("before")
local x = nil
local function g() return x end
g()()"#,
        "before\n",
        "stdin:4: attempt to call a nil value",
    );
    check_err(r#"assert(false)"#, "", "stdin:1: assertion failed!");
    check_err(r#"assert(nil, "boom")"#, "", "stdin:1: boom");
    check_err(r#"assert(false, 42)"#, "", "42");
}

/// Vararg functions with hidden arguments, with a vararg table, and
/// `OP_GETVARG`.
#[test]
fn varargs() {
    check(
        r#"local function f(...) return ... end
print(f())
print(f(1, 2, 3))
local function g(a, ...) local x, y = ... return a, x, y end
print(g(1), g(1, 2), g(1, 2, 3, 4))
local function h(...) local t = {...} return #t, t[1], t[#t] end
print(h(5, 6, 7))
local function k(a, b, ...) return a, b, ... end
print(k(1, 2, 3, 4, 5))"#,
        "\n1\t2\t3\n1\t1\t1\t2\t3\n3\t5\t7\n1\t2\t3\t4\t5\n",
    );
    check(
        r#"local function n(...t) return t.n, t[1], t[3], t[4], t.x end
print(n(1, nil, 3))
print(n())
local function v(...t) return t end
local r = v(4, 5)
print(r.n, r[1], r[2])
local function w(a, ...t) t[1] = "changed" return a, ..., t.n end
print(w(1, 2, 3))"#,
        "3\t1\t3\tnil\tnil\n0\tnil\tnil\tnil\tnil\n2\t4\t5\n1\tchanged\t2\n",
    );
    check(
        r#"local function tail(...) return ... end
local function caller(...) return tail(...) end
print(caller(1, 2, 3))
local function many(...) local a, b, c, d, e = ... return e, d, c, b, a end
print(many(1, 2, 3, 4, 5, 6))"#,
        "1\t2\t3\n5\t4\t3\t2\t1\n",
    );
    check(
        r#"local function f(...) local t = {...} return t end
local big = f(1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25)
print(#big, big[25])"#,
        "25\t25\n",
    );
}

/// Proper tail calls run in constant stack, also through vararg
/// functions and into Rust functions.
#[test]
fn tail_calls() {
    check(
        r#"local function loop(n) if n == 0 then return "done" end return loop(n - 1) end
print(loop(1000000))"#,
        "done\n",
    );
    check(
        r#"local function loop(n, ...) if n == 0 then return ... end return loop(n - 1, ...) end
print(loop(100000, "a", "b"))"#,
        "a\tb\n",
    );
    check(
        r#"local even, odd
function even(n) if n == 0 then return true end return odd(n - 1) end
function odd(n) if n == 0 then return false end return even(n - 1) end
print(even(100001), odd(100001))"#,
        "false\ttrue\n",
    );
    check(
        r#"local function p(...) return print(...) end
p(1, 2)
local function a(...) return assert(...) end
print(a(1, "x"))"#,
        "1\t2\n1\tx\n",
    );
}

/// Deep Lua recursion is a Lua error, not a Rust crash, and nested
/// calls through Rust are limited.
#[test]
fn recursion_limits() {
    check_err(
        r#"local function f(n) return 1 + f(n) end
f(1)"#,
        "",
        "stdin:1: stack overflow",
    );
    check_err(
        r#"local depth = 0
local function f() depth = depth + 1 return 1 + f() end
print("start")
f()"#,
        "start\n",
        "stdin:2: stack overflow",
    );
    check_err(
        r#"local function it() for _ in it do end end
for _ in it do end"#,
        "",
        "stdin:1: C stack overflow",
    );
    check(
        r#"local function f(n) if n == 0 then return 0 end return 1 + f(n - 1) end
print(f(10000))"#,
        "10000\n",
    );
}

/// Closures share upvalues, upvalues are closed when their scope
/// ends, and loops capture a fresh variable per iteration.
#[test]
fn closures_and_upvalues() {
    check(
        r#"local function counter()
  local n = 0
  return function() n = n + 1 return n end
end
local c1, c2 = counter(), counter()
print(c1(), c1(), c1(), c2(), c2())"#,
        "1\t2\t3\t1\t2\n",
    );
    check(
        r#"local function pair()
  local x = 0
  return function(v) x = v end, function() return x end
end
local set, get = pair()
set(5)
print(get())
set("s")
print(get())"#,
        "5\ns\n",
    );
    check(
        r#"local fs = {}
for i = 1, 3 do fs[i] = function() return i end end
print(fs[1](), fs[2](), fs[3]())
local gs = {}
for _, v in function(_, i) if i < 3 then return i + 1, i * 10 end end, nil, 0 do
  gs[#gs + 1] = function() return v end
end
print(gs[1](), gs[2](), gs[3]())"#,
        "1\t2\t3\n0\t10\t20\n",
    );
    check(
        r#"local hs = {}
local i = 1
while i <= 3 do
  local j = i
  hs[i] = function() j = j + 100 return j end
  i = i + 1
end
print(hs[1](), hs[1](), hs[2](), hs[3]())
local ks = {}
repeat
  local k = #ks
  ks[#ks + 1] = function() return k end
until #ks == 3
print(ks[1](), ks[2](), ks[3]())"#,
        "101\t201\t102\t103\n0\t1\t2\n",
    );
    check(
        r#"local fs = {}
do
  local i = 1
  ::top::
  local x = i * 2
  fs[i] = function() return x end
  i = i + 1
  if i <= 3 then goto top end
end
print(fs[1](), fs[2](), fs[3]())"#,
        "2\t4\t6\n",
    );
    check(
        r#"local fs = {}
for i = 1, 10 do
  local x = i
  fs[i] = function() return x end
  if i == 2 then break end
end
print(#fs, fs[1](), fs[2]())"#,
        "2\t1\t2\n",
    );
    check(
        r#"local function outer()
  local a = 1
  local function mid()
    local b = 2
    return function() a = a + 1 b = b + 1 return a, b end
  end
  return mid(), function() return a end
end
local inner, geta = outer()
print(inner())
print(inner())
print(geta())"#,
        "2\t3\n3\t4\n3\n",
    );
    check(
        r#"local x = 1
local function f() return x end
x = 2
print(f())
local function g() x = x + 1 end
g() g()
print(x, f())"#,
        "2\n4\t4\n",
    );
    check(
        r#"local fs = {}
local function make(n)
  if n == 0 then return end
  local v = n
  fs[#fs + 1] = function() return v end
  return make(n - 1)
end
make(3)
print(fs[1](), fs[2](), fs[3]())"#,
        "3\t2\t1\n",
    );
}

/// Numeric `for` loops: integer and float loops, overflow-safe
/// bounds, string coercion and the errors.
#[test]
fn numeric_for() {
    check(
        r#"for i = 1, 3 do print(i) end
for i = 3, 1, -1 do print(i) end
for i = 1, 0 do print("never") end
for i = 1, 2, 0.5 do print(i) end
for i = 1.0, 2 do print(i) end
for i = 3.5, 1, -1 do print(i) end
for i = 1, 3.5 do print(i) end
for i = -1, -3.5, -1 do print(i) end"#,
        "1\n2\n3\n3\n2\n1\n1.0\n1.5\n2.0\n1.0\n2.0\n3.5\n2.5\n1.5\n1\n2\n3\n-1\n-2\n-3\n",
    );
    check(
        r#"for i = 9223372036854775806, 9223372036854775807 do print(i) end
for i = -9223372036854775807, (-9223372036854775807 - 1), -1 do print(i) end
for i = (-9223372036854775807 - 1), -9223372036854775806, 2 do print(i) end
for i = 9223372036854775807, 9223372036854775807, (-9223372036854775807 - 1) do print(i) end
for i = 1, 1e300 do if i > 2 then break end print(i) end
for i = 1, -1e300 do print("never") end
for i = -1, -1e300, -1 do if i < -2 then break end print(i) end
for i = -1, 1e300, -1 do print("never") end
for i = 1, 9223372036854775807, 4611686018427387904 do print(i) end"#,
        "9223372036854775806\n9223372036854775807\n-9223372036854775807\n-9223372036854775808\n-9223372036854775808\n-9223372036854775806\n9223372036854775807\n1\n2\n-1\n-2\n1\n4611686018427387905\n",
    );
    check(
        r#"for i = 1, "2" do print(i) end
for i = "1", 2 do print(i) end
for i = 1, 3, "1" do print(i) end
for i = 0.1, 0.35, 0.1 do print(i) end"#,
        "1\n2\n1.0\n2.0\n1.0\n2.0\n3.0\n0.1\n0.2\n0.30000000000000004\n",
    );
    check_err(
        r#"for i = 1, 2, 0 do end"#,
        "",
        "stdin:1: 'for' step is zero",
    );
    check_err(
        r#"for i = 1.0, 2, 0 do end"#,
        "",
        "stdin:1: 'for' step is zero",
    );
    check_err(
        r#"for i = 1, "x" do end"#,
        "",
        "stdin:1: bad 'for' limit (number expected, got string)",
    );
    check_err(
        r#"for i = 1, 2, {} do end"#,
        "",
        "stdin:1: bad 'for' step (number expected, got table)",
    );
    check_err(
        r#"for i = "a", 2 do end"#,
        "",
        "stdin:1: bad 'for' initial value (number expected, got string)",
    );
    check_err(
        r#"for i = nil, 2 do end"#,
        "",
        "stdin:1: bad 'for' initial value (number expected, got nil)",
    );
    check(
        r#"local n = 0
for i = 1, 3 do for j = i, 3 do n = n + j end end
print(n)"#,
        "14\n",
    );
}

/// Numeric `for` entries (`OP_FORPREP`): skipped loops, single-iteration
/// loops, negative steps, `math.maxinteger`/`math.mininteger` bounds, and
/// float/zero-step/error cases that bail to `State::op_forprep` (#145).
#[test]
fn numeric_for_entries() {
    check(
        r#"local max, min = 9223372036854775807, -9223372036854775807 - 1
local res = ""
local function add(v) res = res .. tostring(v) .. "," end

-- Skipped integer loops
for i = 5, 4 do add("bad1") end
for i = 1, 0, 2 do add("bad2") end
for i = 1, 2, -1 do add("bad3") end
for i = -5, -4, -2 do add("bad4") end
for i = max, max - 1 do add("bad5") end
for i = min, min + 1, -1 do add("bad6") end
for i = max, min, 1 do add("bad7") end
for i = min, max, -1 do add("bad8") end
add("skip")

-- One-iteration integer loops
for i = 7, 7 do add(i) end
for i = 1, 2, 5 do add(i) end
for i = 7, 7, -1 do add(i) end
for i = 2, 1, -5 do add(i) end
for i = max, max, 1 do add(i) end
for i = min, min, -1 do add(i) end
for i = max, max, max do add(i) end
for i = min, min, min do add(i) end

-- Negative step and bounds
for i = 10, 1, -3 do add(i) end
for i = max, min, min do add(i) end
for i = max, min, -max do add(i) end
for i = min + 3, min, -2 do add(i) end

-- Positive step bounds and full-range u64::MAX count
for i = min, max, max do add(i) end
for i = max - 3, max, 2 do add(i) end
for i = min, max, 1 do add(i); if i >= min + 2 then break end end
for i = max, min, -1 do add(i); if i <= max - 2 then break end end

-- Nested with skip and 1-iter
local s = 0
for i = 1, 5 do
  for j = i + 1, 5 do
    s = s + i * 10 + j
  end
end
add(s)

-- Float and forlimit bail cases after integer loops
for i = 1, 3.9, 1 do add(i) end
for i = 3, 1.1, -1 do add(i) end
for i = 1, 0/0, 1 do add("nan") end
for i = 1.0, 2.0, 0.5 do add(i) end

print(res)"#,
        "skip,7,1,7,2,9223372036854775807,-9223372036854775808,9223372036854775807,-9223372036854775808,10,7,4,1,9223372036854775807,-1,9223372036854775807,0,-9223372036854775807,-9223372036854775805,-9223372036854775807,-9223372036854775808,-1,9223372036854775806,9223372036854775804,9223372036854775806,-9223372036854775808,-9223372036854775807,-9223372036854775806,9223372036854775807,9223372036854775806,9223372036854775805,240,1,2,3,3,2,1.0,1.5,2.0,\n",
    );
    check_err(
        r#"local s = 0 for i = 1, 3 do s = s + i end for i = 1, 5, 0 do end"#,
        "",
        "stdin:1: 'for' step is zero",
    );
    check_err(
        r#"local s = 0 for i = 1, 3 do s = s + i end for i = 1.0, 5, 0.0 do end"#,
        "",
        "stdin:1: 'for' step is zero",
    );
    check_err(
        r#"local s = 0 for i = 1, 3 do s = s + i end for i = 1, "bad", 1 do end"#,
        "",
        "stdin:1: bad 'for' limit (number expected, got string)",
    );
    check_err(
        r#"local s = 0 for i = 1, 3 do s = s + i end for i = "bad", 5, 1 do end"#,
        "",
        "stdin:1: bad 'for' initial value (number expected, got string)",
    );
    check_err(
        r#"local s = 0 for i = 1, 3 do s = s + i end for i = 1, 5, false do end"#,
        "",
        "stdin:1: bad 'for' step (number expected, got boolean)",
    );
}

/// Generic `for` loops with Lua and Rust iterators.
#[test]
fn generic_for() {
    check(
        r#"local function range(n)
  local i = 0
  return function() i = i + 1 if i <= n then return i end end
end
for i in range(3) do print(i) end"#,
        "1\n2\n3\n",
    );
    check(
        r#"local function iter(t, i)
  i = i + 1
  local v = t[i]
  if v then return i, v end
end
for i, v in iter, {"a", "b", "c"}, 0 do print(i, v) end"#,
        "1\ta\n2\tb\n3\tc\n",
    );
    check(
        r#"for a, b, c in function(_, n) if n < 2 then return n + 1, n * 2, "x" end end, nil, 0 do
  print(a, b, c)
end"#,
        "1\t0\tx\n2\t2\tx\n",
    );
    check(
        r#"local calls = 0
for x in print do calls = calls + 1 end
print(calls)"#,
        "nil\tnil\n0\n",
    );
    check(
        r#"local function iter(_, i) if i < 3 then return i + 1 end end
local sum = 0
for i in iter, nil, 0 do
  for j in iter, nil, i do sum = sum + j end
end
print(sum)"#,
        "8\n",
    );
}

/// Table constructors and raw table access.
#[test]
fn tables_raw_access() {
    check(
        r#"local t = {}
t.x = 1
t[1] = "one"
t[2.0] = "two"
t["y"] = t
print(t.x, t[1], t[2], t[2.0], t.y == t, t.z, t[3])
t.x = nil
print(t.x)
local k = {}
t[k] = "table key"
t[true] = "bool key"
t[1.5] = "float key"
print(t[k], t[true], t[1.5], t[{}])"#,
        "1\tone\ttwo\ttwo\ttrue\tnil\tnil\nnil\ntable key\tbool key\tfloat key\tnil\n",
    );
    check(
        r#"local t = {1, 2, 3, x = "x", [10] = 10, "four"}
print(t[1], t[2], t[3], t[4], t.x, t[10], #t)
local function f() return "a", "b", "c" end
local u = {f(), f()}
print(#u, u[1], u[2], u[3], u[4])
local v = {f(), f(), n = 1}
print(#v, v[4])
local w = {(f())}
print(#w)"#,
        "1\t2\t3\tfour\tx\t10\t4\n4\ta\ta\tb\tc\n2\tnil\n1\n",
    );
    check(
        r#"local t = {
  1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20,
  21, 22, 23, 24, 25, 26, 27, 28, 29, 30, 31, 32, 33, 34, 35, 36, 37, 38, 39, 40,
  41, 42, 43, 44, 45, 46, 47, 48, 49, 50, 51, 52, 53, 54, 55, 56, 57, 58, 59, 60,
}
print(#t, t[1], t[50], t[51], t[60])
local n = 0
for i = 1, #t do n = n + t[i] end
print(n)"#,
        "60\t1\t50\t51\t60\n1830\n",
    );
    check(
        r#"local t = {}
for i = 1, 100 do t[i] = i * i end
for i = 1, 100, 2 do t[i] = nil end
local s = 0
for i = 2, 100, 2 do s = s + t[i] end
print(s, t[99], t[100])
local nested = {a = {b = {c = "deep"}}}
print(nested.a.b.c)
nested.a.b.c = "changed"
print(nested["a"]["b"]["c"])"#,
        "171700\tnil\t10000\ndeep\nchanged\n",
    );
    check_err(
        r#"local t = {}
t[nil] = 1"#,
        "",
        "stdin:2: table index is nil",
    );
    check_err(
        r#"local t = {}
t[0/0] = 1"#,
        "",
        "stdin:2: table index is NaN",
    );
    check_err(
        r#"local function f() end
f().x = 1"#,
        "",
        "stdin:2: attempt to index a nil value",
    );
    check_err(
        r#"local function f() end
print(f().x)"#,
        "",
        "stdin:2: attempt to index a nil value",
    );
    check(
        r#"local t = {}
print(t[nil], t[0/0])"#,
        "nil\tnil\n",
    );
}

/// Globals through `_ENV`, and `global` declarations.
#[test]
fn globals() {
    check(
        r#"x = 10
local function f() return x end
print(f(), _ENV.x, x)
_ENV.y = 20
print(y)
local _ENV = {print = print}
print(x)"#,
        "10\t10\t10\n20\nnil\n",
    );
    check_err(
        r#"global print
global x = 1
print(x)
global x = 2"#,
        "1\n",
        "stdin:4: global 'x' already defined",
    );
    check(
        r#"global print
global<const> a, b = 1, 2
print(a, b)"#,
        "1\t2\n",
    );
}

/// Code that allocates enough to trigger collections while it runs:
/// live values survive, garbage is freed.
#[test]
fn gc_during_execution() {
    check(
        r#"local keep = {}
for i = 1, 2000 do
  local t = {i, tostring = nil}
  keep[i % 10 + 1] = t
  local s = "string " .. i
  local f = function() return s, t end
end
print(#keep, keep[1][1], keep[10][1])"#,
        "10\t2000\t1999\n",
    );
    check(
        r#"local function chain(n)
  local head = nil
  for i = 1, n do head = {next = head, v = i} end
  return head
end
local l = chain(3000)
local n, s = 0, 0
while l do n = n + 1 s = s + l.v l = l.next end
print(n, s)"#,
        "3000\t4501500\n",
    );
    check(
        r#"local acc = ""
for i = 1, 300 do acc = acc .. i % 10 end
print(#acc)
local parts = {}
for i = 1, 50 do parts[i] = "p" .. i .. "_" .. i * 2 end
print(parts[1], parts[50])"#,
        "300\np1_2\tp50_100\n",
    );
}

/// Numeric `for` loops that coerce strings and go through the float path:
/// `tonumber` on the limit and step, and the skip condition when the loop
/// must not run.
#[test]
fn numeric_for_loops_with_strings_and_floats() {
    check(
        r#"for i = "1", "2", "1" do print(i) end
for i = "1.5", "2.5", "1" do print(i) end
for i = 1.0, 0.5, 0.5 do print(i) end
for i = 1, 3, 1.0 do print(i) end"#,
        "1.0\n2.0\n1.5\n2.5\n1.0\n2.0\n3.0\n",
    );
}

/// Table accesses whose constant key is too long for the short-string fast
/// path (`OP_GETFIELD`, `OP_SETFIELD`, `OP_GETTABUP`, `OP_SETTABUP` and
/// `OP_SELF`), and dynamic keys.
#[test]
fn long_string_constant_keys() {
    check(
        r#"alpha0123456789012345678901234567890123456789 = "g"
print(alpha0123456789012345678901234567890123456789)
local t = {}
t.beta0123456789012345678901234567890123456789 = 2
print(t.beta0123456789012345678901234567890123456789)
local o = { ["gamma01234567890123456789012345678901234567890"] = function () print("m") end }
o:gamma01234567890123456789012345678901234567890()
local k = "delta0123456789012345678901234567890123456789"
local u = { [k] = 3 }
print(u[k])"#,
        "g\n2\nm\n3\n",
    );
}

/// A constructor large enough that `OP_NEWTABLE` and `OP_SETLIST` need their
/// extra arguments (more than `MAXARG_VC` items).
#[test]
fn a_table_constructor_with_many_fields() {
    let mut fields = alloc::string::String::new();
    for i in 1..=1100 {
        if i > 1 {
            fields.push(',');
        }
        fields.push_str(&alloc::format!("{i}"));
    }
    let src = alloc::format!("local big = {{{fields}}} print(#big, big[1], big[1100], big[1101])");
    check(&src, "1100\t1\t1100\tnil\n");
}

/// Table accesses with immediate and register keys that a metamethod
/// completes: the fast paths miss and the VM finishes the operation in
/// `meta.rs` with the key on the stack.
#[test]
fn table_access_completed_by_metamethods() {
    check(
        r#"local function guard(t, k, v) rawset(t, k, v) end
local t = setmetatable({}, {__newindex = guard})
t[1] = 10
t["x"] = 20
print(t[1], t.x)
local u = setmetatable({}, {__index = function (_, k) return k end})
local kk = "z"
print(u[kk], u[7])"#,
        "10\t20\nz\t7\n",
    );
}
