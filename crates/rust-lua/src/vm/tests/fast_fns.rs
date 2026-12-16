//! Built-ins that `OP_CALL` runs in place, without a call frame (#149): `type`, `rawequal`,
//! `rawlen`, `rawget`, `setmetatable` and `math.sqrt`/`abs`/`floor`/`ceil`. Each snippet runs
//! them in loops (the threaded interpreter in release builds, `exec_fast` in debug builds) in
//! their common case and in the cases the general call takes over: other argument types,
//! missing arguments, a table that already has a metatable, a replaced or collected function.
//!
//! Expected strings are what `lua5.5 -` prints for each snippet.

use super::check_libs;

/// Results of every built-in, extra arguments and results, `math.sqrt` replaced, `type`
/// collected, and string arguments the general call converts.
#[test]
fn built_ins_run_in_place_give_the_same_results() {
    check_libs(
        r###"local vals = {nil, true, 0, 1.5, "s", {}, print, coroutine.create(print)}
local out = {}
for i = 1, 8 do out[#out + 1] = type(vals[i]) end
print(table.concat(out, " "))
local t, s = {10, 20, 30, x = 1}, "hello"
local n = 0
for i = 1, 300 do
  n = n + rawlen(t) + rawlen(s)
  if rawequal(i, 1.0 * i) then n = n + 1 end
  if rawequal(t, {}) then n = n + 1000 end
  n = n + (rawget(t, 2) or 0) + (rawget(t, 2.0) or 0) + (rawget(t, "x") or 0)
  if rawget(t, "missing") == nil then n = n + 1 end
end
print(n)
local a, b, c = type(1)
print(a, b, c)
local d, e = rawequal("a", "a"), rawget(t, 1, "extra")
print(d, e)
type(1)
print((setmetatable({}, nil)) ~= nil, getmetatable(setmetatable({}, {k = 1})).k)
local mt = {__index = function(_, k) return k * 2 end}
local sum = 0
for i = 1, 300 do sum = sum + setmetatable({}, mt)[i] end
print(sum)
local x = setmetatable({}, mt)
print(pcall(setmetatable, setmetatable({}, {__metatable = "locked"}), mt))
print(setmetatable(x, {}) == x, getmetatable(x) ~= mt)
local f = 0
for i = 1, 300 do
  f = f + math.sqrt(i) + math.abs(-i) + math.abs(i - 0.5) + math.floor(i / 7) + math.ceil(i / 7)
end
print(string.format("%.6f", f))
print(math.sqrt(16), math.sqrt(2.25), math.abs(math.mininteger), math.abs(-0.0))
print(math.floor(3.7), math.floor(-3.7), math.ceil(3.2), math.ceil(-3.2), math.floor(-0.0))
print(math.floor(1e100), math.ceil(-1e100), math.floor(7), math.ceil(-7), math.floor(2^62))
print(math.sqrt("4"), math.floor("2.5"), math.abs("-3"))
local sq = math.sqrt
math.sqrt = math.abs
print(math.sqrt(-4), sq(4))
type = nil
collectgarbage()
local fs = {}
for i = 1, 100 do fs[i] = string.rep("x", i) end
collectgarbage()
print(sq(9), rawlen(fs))"###,
        r###"nil boolean number number string table function thread
15300
number	nil	nil
true	10
true	1
90300
false	cannot change a protected metatable
true	true
106522.556389
4.0	1.5	-9223372036854775808	0.0
3	-4	4	-3	0
1e+100	-1e+100	7	-7	4611686018427387904
2.0	2	3.0
4	2.0
3.0	100
"###,
    );
}

/// An argument the fast path does not take ends in the general call's error, inside a loop.
#[test]
fn built_ins_run_in_place_report_argument_errors() {
    check_libs(
        r###"local cases = {
  function() local n = 0 for i = 1, 100 do n = n + rawlen(i < 100 and "ab" or 5) end end,
  function() for i = 1, 100 do local t = (i < 100) and type(i) or type() end end,
  function() local s = 0 for i = 1, 100 do s = s + math.sqrt(i < 100 and i or "x") end end,
  function() local mt = {} for i = 1, 100 do local t = setmetatable({}, i < 100 and mt or 1) end end,
  function() for i = 1, 100 do local v = math.floor(i < 100 and i + 0.5 or {}) end end,
  function() for i = 1, 100 do local v = rawequal(i) end end,
  function() for i = 1, 100 do local v = rawget(i < 100 and {} or "s", 1) end end,
}
for _, f in ipairs(cases) do print(pcall(f)) end"###,
        r###"false	stdin:2: bad argument #1 to 'rawlen' (table or string expected, got number)
false	stdin:3: bad argument #1 to 'type' (value expected)
false	stdin:4: bad argument #1 to 'sqrt' (number expected, got string)
false	stdin:5: bad argument #2 to 'setmetatable' (nil or table expected, got number)
false	stdin:6: bad argument #1 to 'floor' (number expected, got table)
false	stdin:7: bad argument #2 to 'rawequal' (value expected)
false	stdin:8: bad argument #1 to 'rawget' (table expected, got string)
"###,
    );
}

/// `setmetatable` run in place registers `__gc`; call hooks still see `type` (hooks keep the
/// fast interpreters off); a coroutine yields between built-in calls.
#[test]
fn built_ins_run_in_place_keep_finalizers_hooks_and_yields() {
    check_libs(
        r###"local gcs = 0
local mt = {__gc = function() gcs = gcs + 1 end}
for i = 1, 200 do setmetatable({}, mt) end
collectgarbage()
collectgarbage()
print(gcs)
local calls = 0
debug.sethook(function() if debug.getinfo(2, "n").name == "type" then calls = calls + 1 end end, "c")
for i = 1, 50 do local t = type(i) end
debug.sethook()
print(calls)
local co = coroutine.wrap(function()
  local n = 0
  for i = 1, 300 do
    n = n + rawlen("abc") + math.floor(i / 2)
    if i % 100 == 0 then coroutine.yield(n) end
  end
  return n
end)
print(co(), co(), co(), co())"###,
        r###"200
50
2800	10600	23400	23400
"###,
    );
}

/// In-place built-ins between Rust functions that still leave the threaded interpreter inside
/// one hot loop: a `pcall` whose Lua body errors every 50th call, a `table.sort` calling back into
/// Lua, and `coroutine.yield` from the loop.
#[test]
fn built_ins_run_in_place_mix_with_errors_callbacks_and_yields() {
    check_libs(
        r###"local function body(x) if x % 50 == 0 then error("bad " .. x) end return type(x), rawlen("abc") end
local co = coroutine.wrap(function()
  local ok_n, err_n, s = 0, 0, 0
  for i = 1, 400 do
    local ok, t, n = pcall(body, i)
    if ok then ok_n = ok_n + 1; s = s + n + math.floor(i / 3) else err_n = err_n + 1 end
    if t ~= nil and type(t) ~= "string" then s = s + 1 end
    local sorted = {i % 7, i % 5, i % 3}
    table.sort(sorted, function(a, b) return rawequal(a, b) == false and a < b end)
    s = s + sorted[1] + rawget(sorted, 3)
    if i % 100 == 0 then coroutine.yield(ok_n, err_n, s) end
  end
  return "done", select("#", pcall(error)), (pcall(setmetatable, 1))
end)
for _ = 1, 5 do print(co()) end"###,
        r###"98	2	2317
196	4	7901
294	6	16757
392	8	28872
done	2	false
"###,
    );
}

/// With every standard library open, each built-in that may run in place has its own slot
/// (an arena index past the table would leave it to the general call, slower but correct).
#[test]
fn every_built_in_run_in_place_has_a_slot() {
    let lua = crate::Lua::new();
    let filled = lua.state.fast_fns.slots.iter().flatten().count();
    // `type`, `rawequal`, `rawlen`, `rawget`, `setmetatable`, `pcall`,
    // `xpcall` (#159), `coroutine.create`/`wrap` (#151), `coroutine.yield`
    // (#161), `coroutine.resume` (#162) and the four of `math`.
    let expected =
        7 + if cfg!(feature = "lib-coroutine") {
            4
        } else {
            0
        } + if cfg!(feature = "lib-math") { 4 } else { 0 };
    assert_eq!(filled, expected);
}

/// `coroutine.create` and `coroutine.wrap` run in place (#151): Lua and Rust
/// bodies, `coroutine.status`/`close`, extra arguments, multi-result padding,
/// discarded results, tail calls, and creation while `collectgarbage("stop")`
/// is active.
#[test]
fn coroutine_create_and_wrap_in_place() {
    check_libs(
        r###"local sum = 0
for i = 1, 200 do
  local co = coroutine.create(function(x) return x * 2 end)
  local ok, v = coroutine.resume(co, i)
  sum = sum + (ok and v or 0)
end
print(sum)

local wsum = 0
for i = 1, 200 do
  local w = coroutine.wrap(function(x) return x + 1 end)
  wsum = wsum + w(i)
end
print(wsum)

local rsum = 0
for i = 1, 100 do
  local co = coroutine.create(math.abs)
  local ok, v = coroutine.resume(co, -i)
  local w = coroutine.wrap(math.floor)
  rsum = rsum + v + w(i + 0.5)
end
print(rsum)

local st1, st2, cl_ok = 0, 0, 0
for i = 1, 100 do
  local co = coroutine.create(function() coroutine.yield(i) return i * 10 end)
  if coroutine.status(co) == "suspended" then st1 = st1 + 1 end
  local ok, v = coroutine.resume(co)
  if ok and v == i and coroutine.status(co) == "suspended" then st2 = st2 + 1 end
  if coroutine.close(co) and coroutine.status(co) == "dead" then cl_ok = cl_ok + 1 end
end
print(st1, st2, cl_ok)

local a, b = coroutine.create(print, "extra")
print(type(a), b)
local c, d = coroutine.wrap(function(x) return x + 10 end, "extra")
print(type(c), d, c(5))
coroutine.create(print)
coroutine.wrap(print)
local function make_co(f) return coroutine.create(f) end
local function make_wrap(f) return coroutine.wrap(f) end
local tc = make_co(function(x) return x * 3 end)
local tw = make_wrap(function(x) return x * 4 end)
print(coroutine.resume(tc, 7))
print(tw(7))

collectgarbage("stop")
local stopped_sum = 0
for i = 1, 200 do
  local co = coroutine.create(function(x) return x end)
  local _, v = coroutine.resume(co, i)
  local w = coroutine.wrap(function(x) return x end)
  stopped_sum = stopped_sum + v + w(i)
end
collectgarbage("restart")
print(stopped_sum)"###,
        r###"40200
20300
10100
100	100	100
thread	nil
function	nil	15
true	21
28
40200
"###,
    );
}

/// Wrong argument types and missing arguments to `coroutine.create`/`wrap`
/// inside hot loops fall back to the general call and raise the reference's
/// errors; call hooks still see every call.
#[test]
fn coroutine_create_and_wrap_errors_and_hooks() {
    check_libs(
        r###"local cases = {
  function() for i = 1, 100 do local c = coroutine.create(i < 100 and print or 42) end end,
  function() for i = 1, 100 do local c = coroutine.create(i < 100 and print or "fn") end end,
  function() for i = 1, 100 do local c = coroutine.create(i < 100 and print or {}) end end,
  function() for i = 1, 100 do local c = (i < 100) and coroutine.create(print) or coroutine.create() end end,
  function() for i = 1, 100 do local c = coroutine.wrap(i < 100 and print or nil) end end,
  function() for i = 1, 100 do local c = coroutine.wrap(i < 100 and print or true) end end,
  function() for i = 1, 100 do local c = (i < 100) and coroutine.wrap(print) or coroutine.wrap() end end,
}
for _, f in ipairs(cases) do print(pcall(f)) end
local seen_create, seen_wrap = 0, 0
debug.sethook(function()
  local n = debug.getinfo(2, "n").name
  if n == "create" then seen_create = seen_create + 1
  elseif n == "wrap" then seen_wrap = seen_wrap + 1 end
end, "c")
for i = 1, 20 do
  local _ = coroutine.create(print)
  local _ = coroutine.wrap(print)
end
debug.sethook()
print(seen_create, seen_wrap)"###,
        r###"false	stdin:2: bad argument #1 to 'create' (function expected, got number)
false	stdin:3: bad argument #1 to 'create' (function expected, got string)
false	stdin:4: bad argument #1 to 'create' (function expected, got table)
false	stdin:5: bad argument #1 to 'create' (function expected, got no value)
false	stdin:6: bad argument #1 to 'wrap' (function expected, got nil)
false	stdin:7: bad argument #1 to 'wrap' (function expected, got boolean)
false	stdin:8: bad argument #1 to 'wrap' (function expected, got no value)
20	20
"###,
    );
}
