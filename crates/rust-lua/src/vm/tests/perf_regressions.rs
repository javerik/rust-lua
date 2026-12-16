//! Regression tests for bugs found reviewing the performance work (#90).
//!
//! Expected strings are what `lua5.5 -` prints for each snippet.

use super::check_libs;

/// A resume whose arguments overflow the callee reports the error and leaves the resumer running.
#[test]
fn resume_with_many_arguments_stays_usable() {
    check_libs(
        r###"local t = {}
for i = 1, 600000 do t[i] = i end
local co = coroutine.create(function (...) return select('#', ...) end)
print(pcall(coroutine.resume, co, table.unpack(t, 1, 600000)))
print(coroutine.status(co))
print("alive")"###,
        r###"true	false	stdin:3: stack overflow
dead
alive
"###,
    );
}

/// Large but valid result lists cross a resume in full.
#[test]
fn resume_returns_many_results() {
    check_libs(
        r###"local t = {}
for i = 1, 600000 do t[i] = i end
local co = coroutine.create(function () return table.unpack(t, 1, 600000) end)
print(select('#', coroutine.resume(co)))"###,
        r###"600001
"###,
    );
}

/// Results beyond the stack limit fail the resume.
#[test]
fn resume_with_too_many_results_is_an_error() {
    check_libs(
        r###"local t = {}
for i = 1, 600000 do t[i] = i end
local co = coroutine.create(function () return table.unpack(t, 1, 600000) end)
local function f(...)
  local ok, msg = coroutine.resume(co)
  return ok, msg
end
print(f(table.unpack(t, 1, 500000)))
print(coroutine.status(co))"###,
        r###"false	too many results to resume
dead
"###,
    );
}

/// Call, return and line hooks fire for every frame of a self-recursive function.
#[test]
fn hooks_see_self_recursive_calls() {
    check_libs(
        r###"local log = {}
local function f(x)
  if x > 0 then
    local r = f(x - 1)
    return r
  end
  return 0
end
debug.sethook(function (e, l) log[#log + 1] = e .. ":" .. tostring(l) end, "crl")
f(2)
debug.sethook()
print(table.concat(log, " "))"###,
        r###"return:nil line:10 call:nil line:3 line:4 call:nil line:3 line:4 call:nil line:3 line:7 return:nil line:5 return:nil line:5 return:nil line:11 call:nil
"###,
    );
}

/// A join inside a metamethod changes the running frame's upvalue at once.
#[test]
fn upvaluejoin_in_a_metamethod_is_seen_at_once() {
    check_libs(
        r###"local up1, up2 = "orig", "joined"
local f
local function g() return up2 end
local a = setmetatable({}, {__add = function ()
  debug.upvaluejoin(f, 1, g, 1)
  return 0
end})
f = function ()
  local before = up1
  local _ = a + a
  return before, up1
end
print(f())"###,
        r###"orig	joined
"###,
    );
}

/// A join inside a line hook changes the running frame's upvalue at once.
#[test]
fn upvaluejoin_in_a_hook_is_seen_at_once() {
    check_libs(
        r###"local up1, up2 = "h-orig", "h-joined"
local function g() return up2 end
local f
local joined = false
f = function ()
  local before = up1
  local x = 1
  local after = up1
  return before, after
end
debug.sethook(function ()
  if not joined and debug.getinfo(2, "f").func == f and debug.getinfo(2, "l").currentline == 8 then
    joined = true
    debug.upvaluejoin(f, 1, g, 1)
  end
end, "l")
local a, b = f()
debug.sethook()
print(a, b)"###,
        r###"h-orig	h-joined
"###,
    );
}

/// A join inside a for iterator changes the running frame's upvalue.
#[test]
fn upvaluejoin_in_a_generic_for_iterator_is_seen() {
    check_libs(
        r###"local up1, up2 = "orig", "joined"
local function g() return up2 end
local f
local function iter(_, i)
  if i < 1 then debug.upvaluejoin(f, 1, g, 1) return i + 1 end
end
f = function ()
  local before = up1
  for _ in iter, nil, 0 do end
  return before, up1
end
print(f())"###,
        r###"orig	joined
"###,
    );
}

/// A self-call after a join reads the joined upvalue.
#[test]
fn self_recursion_after_a_join_reads_the_new_upvalue() {
    check_libs(
        r###"local up1, up2 = "orig", "joined"
local function g() return up2 end
local f
f = function (n)
  if n == 0 then return up1 end
  debug.upvaluejoin(f, 1, g, 1)
  return (f(n - 1))
end
print(f(1))"###,
        r###"joined
"###,
    );
}

/// Long string constants keep their value through the loader's deduplication.
#[test]
fn equal_long_string_constants_are_one_object() {
    check_libs(
        r###"local a = "0123456789012345678901234567890123456789012345678901234567890"
local b = "0123456789012345678901234567890123456789012345678901234567890"
local c = "0123456789012345678901234567890123456789012345678901234567891"
print(a == b, a == c, #a)"###,
        r###"true	false	61
"###,
    );
}

/// Frame growth and stack growth while resuming stay exactly accounted.
#[test]
fn deep_recursion_keeps_byte_accounting_exact() {
    check_libs(
        r###"local function deep(n) if n == 0 then return 0 end return 1 + deep(n - 1) end
print(deep(5000))
local co = coroutine.wrap(function () return table.unpack({}, 1, 3000) end)
print(select('#', co()))"###,
        r###"5000
3000
"###,
    );
}

/// Integer keys outside the address space never map onto an array slot.
#[test]
fn huge_integer_keys_have_no_array_slot() {
    assert_ne!(crate::table::int_key_index(0x1_0000_0001), 0);
    assert_eq!(crate::table::int_key_index(0), usize::MAX);
    assert_eq!(crate::table::int_key_index(1), 0);
}

/// Float `%` with a register and a constant divisor in long loops: the float
/// cases run out of line (#152), and the calls to them must stay tail calls,
/// or a release build overflows the Rust stack.
#[test]
fn float_modulo_in_long_loops() {
    check_libs(
        r###"local s, r = 0.0, 0
for i = 1, 1000000 do s = s + (i * 1.5) % 7 + i % 2.5 end
local x, y = 7.5, 2
for i = 1, 1000000 do r = r + (x * i) % y + i % 3 end
print(s, r)"###,
        "4250000.0\t1750000.0\n",
    );
}

/// Stores into nil array slots: appends of a table without a metatable take
/// the fast path (#152), a table with `__newindex` still calls it for a nil
/// slot, and a table with a metatable without `__newindex` stores normally.
#[test]
fn stores_into_nil_array_slots() {
    check_libs(
        r###"local t = {}
for i = 1, 100 do t[i] = i * 2 end
print(#t, t[1], t[64], t[65], t[100])
local log = {}
local m = setmetatable({1, nil, 3, nil}, {__newindex = function(tt, k, v) log[#log + 1] = k; rawset(tt, k, v) end})
m[2] = 20; m[4] = 40; m[1] = 10
print(m[1], m[2], m[4], #log, log[1], log[2])
local u = setmetatable({}, {})
for i = 1, 10 do u[i] = i end
print(#u, u[10])
local h = {}
for i = 1, 20 do h[i] = i end
h[10] = nil
h[10] = 100
print(h[10], h[20])"###,
        "100\t2\t128\t130\t200\n10\t20\t40\t2\t2\t4\n10\t10\n100\t20\n",
    );
}

/// Calls and tail calls between different closures with fixed parameters,
/// including 0/1/2/4 arguments, composed chains sharing one prototype and
/// multi-result padding (#148).
#[test]
fn cross_closure_calls_and_tail_calls_fixed_params() {
    check_libs(
        r###"local function add2(a, b) return a + b end
local function add4(a, b, c, d) return a + b + c + d end
local function zero() return 42 end
local function pair(x) return x, x * 2 end
local function t0() return zero() end
local function t1(x) return pair(x) end
local function t2(a, b) return add2(a, b) end
local function t4(a, b, c, d) return add4(a, b, c, d) end
local compose = function(f, g) return function(x) return f(g(x)) end end
local inc = function(x) return x + 1 end
local h = inc
for _ = 1, 20 do h = compose(h, inc) end
local s = 0
for i = 1, 200 do
  s = s + t0() + t2(i, 1) + t4(i, 1, 2, 3) + h(i)
end
local a, b = t1(7)
local c, d, e = add2(3, 4)
add2(1, 2)
print(s, a, b, c, d, e)"###,
        "74300\t7\t14\t7\tnil\tnil\n",
    );
}

/// Calls and tail calls between different closures mixing fixed parameters
/// and varargs (`OP_VARARGPREP`) (#148).
#[test]
fn cross_closure_calls_and_tail_calls_varargs() {
    check_libs(
        r###"local function va(a, ...)
  return a, select("#", ...), ...
end
local function fixed(x, y)
  return x * 10 + y
end
local function call_va(x)
  return va(x, x + 1, x + 2)
end
local function tail_va(a, ...)
  return va(a + 1, ...)
end
local function tail_fixed(...)
  return fixed(...)
end
local function forward(f, ...)
  return f(...)
end
for i = 1, 5 do
  local r1, n, v1, v2 = call_va(i)
  local t1, tn, tv1, tv2 = tail_va(i, 10, 20)
  local tf = tail_fixed(i, i + 1, 99)
  local fw = forward(fixed, i, 3)
  print(r1, n, v1, v2, t1, tn, tv1, tv2, tf, fw)
end"###,
        "1\t2\t2\t3\t2\t2\t10\t20\t12\t13\n2\t2\t3\t4\t3\t2\t10\t20\t23\t23\n3\t2\t4\t5\t4\t2\t10\t20\t34\t33\n4\t2\t5\t6\t5\t2\t10\t20\t45\t43\n5\t2\t6\t7\t6\t2\t10\t20\t56\t53\n",
    );
}

/// Calls and tail calls between different closures with upvalues and
/// `debug.upvaluejoin` invalidating the closure cache (#148).
#[test]
fn cross_closure_calls_and_tail_calls_upvalues() {
    check_libs(
        r###"local function make(a, b, c)
  local function get3() return a + b + c end
  local function bump(d)
    a = a + d
    b = b + d * 2
    c = c + d * 3
    return get3()
  end
  return get3, bump
end
local g1, b1 = make(1, 2, 3)
local g2, b2 = make(10, 20, 30)
local total = 0
for i = 1, 100 do
  total = total + b1(1) + b2(1)
end
print(total, g1(), g2())
local u1, u2 = "old", "new"
local function f1() return u1 end
local function f2() return u2 end
local function call_f1() return f1() end
local function tail_f1() return f1() end
for _ = 1, 10 do assert(call_f1() == "old" and tail_f1() == "old") end
debug.upvaluejoin(f1, 1, f2, 1)
print(f1(), call_f1(), tail_f1())"###,
        "67200\t606\t660\nnew\tnew\tnew\n",
    );
}

/// Line and count hooks observe calls and tail calls between different
/// closures (fixed and vararg) (#148).
#[test]
fn cross_closure_calls_and_tail_calls_hooks() {
    check_libs(
        r###"local function leaf(x)
  return x + 1
end
local function mid(x)
  return leaf(x * 2)
end
local function va(a, ...)
  return a + select("#", ...)
end
local lines = {}
debug.sethook(function(e, l)
  lines[#lines + 1] = e .. ":" .. tostring(l)
end, "l")
local r1 = mid(3)
local r2 = va(10, 1, 2)
debug.sethook()
local counts = 0
debug.sethook(function()
  counts = counts + 1
end, "", 3)
local s = 0
for i = 1, 10 do
  s = s + mid(i) + va(i, 1, 2)
end
debug.sethook()
print(r1, r2, s, counts)
print(table.concat(lines, " "))"###,
        "7\t12\t195\t113\nline:14 line:5 line:2 line:15 line:8 line:16\n",
    );
}

/// A collector step empties only the populated prototype and closure cache slots and reuses its
/// root buffers (#151): collected prototypes and closures are not reached again, and
/// `debug.upvaluejoin` after a collection still empties the closure cache.
#[test]
fn collector_steps_clear_the_call_caches() {
    check_libs(
        r###"-- Short-lived coroutines across many collector steps: each step clears the
-- prototype and closure caches; a cached closure or prototype that was
-- collected must not be reached again.
collectgarbage("generational")
local made = 0
for i = 1, 3000 do
  local f = load("local y = ... return y * " .. (i % 7 + 1))
  local c = coroutine.wrap(function(y) return f(y) + 1 end)
  made = made + c(i)
  if i % 500 == 0 then collectgarbage() end
end
print(made)
collectgarbage("incremental")
local function adder(k) return function(x) return x + k end end
local sum = 0
for i = 1, 2000 do
  local g = adder(i)
  for _ = 1, 3 do sum = sum + g(1) end
  if i % 300 == 0 then collectgarbage("step", 0) end
end
print(sum)
-- upvaluejoin after collections still reaches the joined upvalue.
local a, b = 1, 100
local function fa() return a end
local function fb() return b end
for _ = 1, 3 do fa() fb() end
collectgarbage()
debug.upvaluejoin(fa, 1, fb, 1)
print(fa(), fb())"###,
        r###"18006004
6009000
100	100
"###,
    );
}

/// Generators and suspended coroutines keep their values across collector steps between
/// resumes (#151).
#[test]
fn coroutines_survive_collector_steps_between_resumes() {
    check_libs(
        r###"-- Generators and suspended coroutines survive collector steps between resumes.
local function range(n)
  return coroutine.wrap(function() for i = 1, n do coroutine.yield(i) end end)
end
local gens = {}
for k = 1, 50 do gens[k] = range(k) end
local s = 0
for round = 1, 60 do
  for k = 1, 50 do
    local v = gens[k] and gens[k]()
    if v then s = s + v else gens[k] = false end
  end
  local junk = {}
  for j = 1, 200 do junk[j] = {j, tostring(j)} end
  if round % 7 == 0 then collectgarbage() end
end
print(s)
local co = coroutine.create(function(...)
  local t = {...}
  while true do t = {coroutine.yield(#t, t[1])} end
end)
for i = 1, 5 do print(coroutine.resume(co, i, string.rep("x", i))) collectgarbage("step") end
print(coroutine.status(co), coroutine.close(co), coroutine.status(co))"###,
        r###"22100
true	2	1
true	2	2
true	2	3
true	2	4
true	2	5
suspended	true	dead
"###,
    );
}
