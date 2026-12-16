//! Lua functions called from Rust (#116): the direct entry into the threaded interpreter
//! (`State::call_lua_fresh`), which exists only in release builds without `opcode-stats`. CI
//! runs these tests in release too (`cargo xtask ci test`, run `release`).
//!
//! Expected strings are what `lua5.5 -` prints for each snippet, except for the last level of
//! a traceback: `lua.c` adds `[C]: in ?` for its C function `pmain`, where the harness calls
//! the chunk from the base frame.

use super::check_libs;

/// Lua functions called from Rust (#116) that leave the threaded interpreter in each way: a
/// Rust function call, a Lua function call and a metamethod inside a `table.sort` comparator,
/// varargs, missing arguments, several results or none, `gsub` and `__index` callbacks, and a
/// loop.
#[test]
fn calls_from_rust_leave_the_threaded_interpreter_every_way() {
    check_libs(
        r###"local t = {}
for i = 1, 200 do t[i] = (i * 37) % 101 - 50 end
-- a Rust function inside the comparator
table.sort(t, function(a, b) return math.abs(a) < math.abs(b) or (math.abs(a) == math.abs(b) and a < b) end)
print(t[1], t[2], t[200])
-- a Lua function and a metamethod inside the comparator
local mt = {__lt = function(x, y) return x.v < y.v end}
local function key(o) return o.v end
local objs = {}
for i = 1, 100 do objs[i] = setmetatable({v = (i * 13) % 100}, mt) end
table.sort(objs, function(a, b) return key(a) < key(b) and a < b end)
print(objs[1].v, objs[50].v, objs[100].v)
-- vararg, missing arguments, several results, no result
print(pcall(function(...) return select("#", ...), ... end, 1, nil, 3))
print(pcall(function(a, b, c) return a, b, c end, 1))
print(pcall(function() return 1, 2, 3 end))
print(pcall(function() end))
print(select("#", pcall(function() return nil end)))
-- gsub and __index callbacks
print(("a1b22c333"):gsub("%d+", function(d) return "<" .. #d .. ">" end))
local d = setmetatable({}, {__index = function(_, k) return k .. k end})
print(d.x, d[1])
-- a loop inside a function called from Rust
print(pcall(function(n) local s = 0 for i = 1, n do s = s + i end return s end, 1000))"###,
        "0\t0\t50\n0\t49\t99\ntrue\t3\t1\tnil\t3\ntrue\t1\tnil\tnil\ntrue\t1\t2\t3\ntrue\n2\na<1>b<2>c<3>\t3\nxx\t11\ntrue\t500500\n",
    );
}

/// Errors inside Lua functions called from Rust (#116): a comparator that raises or fails, an
/// `xpcall` handler, a yield across the call, and nested sorts up to the C-call limit.
#[test]
fn calls_from_rust_report_errors_and_limits() {
    check_libs(
        r###"print(pcall(table.sort, {3, 1, 2}, function(a, b) error("cmp failed") end))
print(pcall(table.sort, {3, 1, 2}, function(a, b) return a.x < b end))
print(select(2, xpcall(function() local t = {} return t.x.y end, function(m) return "handled: " .. m end)))
local co = coroutine.wrap(function()
  return pcall(table.sort, {3, 1, 2}, function(a, b) coroutine.yield() return a < b end)
end)
print(co())
local function nest(n)
  if n == 0 then return 0 end
  local r
  table.sort({2, 1}, function(a, b) r = nest(n - 1) return a < b end)
  return r + 1
end
print(pcall(nest, 50))
local ok, msg = pcall(nest, 300)
print(ok, msg)"###,
        "false\tstdin:1: cmp failed\nfalse\tstdin:2: attempt to index a number value (local 'a')\nhandled: stdin:3: attempt to index a nil value (field 'x')\nfalse\tattempt to yield across a C-call boundary\ntrue\t50\nfalse\tC stack overflow\n",
    );
}

/// Debug information inside Lua functions called from Rust (#116): a traceback, `debug.getinfo`,
/// call hooks around the calls, and a line hook set inside a comparator, after which the
/// remaining calls take the general path.
#[test]
fn calls_from_rust_keep_debug_information() {
    check_libs(
        r###"local tb
table.sort({3, 1, 2}, function(a, b)
  if not tb then tb = debug.traceback("here", 1) end
  return a < b
end)
print(tb)
local info
table.sort({2, 1}, function(a, b)
  info = info or debug.getinfo(1, "nSl")
  return a < b
end)
print(info.what, info.currentline, info.short_src)
local calls = 0
debug.sethook(function() calls = calls + 1 end, "c")
table.sort({5, 4, 3, 2, 1}, function(a, b) return a < b end)
debug.sethook()
print(calls)
local lines = 0
local t = {}
for i = 1, 30 do t[i] = 31 - i end
table.sort(t, function(a, b)
  if a == 15 and not debug.gethook() then debug.sethook(function() lines = lines + 1 end, "l") end
  return a < b
end)
debug.sethook()
print(lines > 0, t[1], t[30])"###,
        "here\nstack traceback:\n\tstdin:3: in function <stdin:2>\n\t[C]: in field 'sort'\n\tstdin:2: in main chunk\nLua\t9\tstdin\n11\ntrue\t1\t30\n",
    );
}

/// Collections inside a comparator, which clear the closure cache the entry from Rust uses, and a
/// sort inside a coroutine (#116).
#[test]
fn calls_from_rust_survive_collections_and_coroutines() {
    check_libs(
        r###"local t = {}
for i = 1, 300 do t[i] = (i * 7) % 300 end
local made = 0
table.sort(t, function(a, b)
  made = made + #{a, b}
  if made % 50 == 0 then collectgarbage() end
  return a < b
end)
print(t[1], t[300], made > 0)
local co = coroutine.wrap(function()
  local u = {}
  for i = 1, 100 do u[i] = -i end
  table.sort(u, function(a, b) return a < b end)
  coroutine.yield(u[1])
  return u[100]
end)
print(co(), co())"###,
        "0\t299\ttrue\n-100\t-1\n",
    );
}

/// More ways out of a Lua function called from Rust (#116): a new closure called inside a
/// comparator, a tail call to a Rust function (`FastExit::TailRustCall`), a generic `for` with a
/// Rust iterator, and, with one comparator shared by every call so the entry applies, nested sorts
/// up to the C-call limit, an error and a yield after several calls.
#[test]
fn calls_from_rust_hand_over_every_exit() {
    check_libs(
        r###"-- a new closure called inside a comparator: a closure-cache miss inside the call
local t = {}
for i = 1, 100 do t[i] = (i * 31) % 100 end
table.sort(t, function(a, b) return (function(x) return x end)(a) < b end)
print(t[1], t[100])
-- a tail call to a Rust function, and a generic for with a Rust iterator
local abs = function(x) return math.abs(x) end
local s = 0
for i = 1, 50 do s = s + select(2, pcall(abs, -i)) end
print(s)
local function count(tt) local n = 0 for _ in pairs(tt) do n = n + 1 end return n end
local total = 0
for _ = 1, 50 do total = total + select(2, pcall(count, {1, 2, 3, x = 4})) end
print(total)
-- the C-call limit through one comparator shared by every level
local depth = 0
local cmp
cmp = function(a, b)
  if depth < 300 then depth = depth + 1; table.sort({2, 1, 3}, cmp) end
  return a < b
end
print(pcall(table.sort, {3, 1, 2}, cmp))
-- an error and a yield after several calls of the same comparator
local n = 0
local failing = function(a, b)
  n = n + 1
  if n == 6 then error("sixth call") end
  return a < b
end
print(pcall(table.sort, {5, 4, 3, 2, 1}, failing))
local co = coroutine.wrap(function()
  local m = 0
  return pcall(table.sort, {5, 4, 3, 2, 1}, function(a, b)
    m = m + 1
    if m == 4 then coroutine.yield() end
    return a < b
  end)
end)
print(co())"###,
        "0\t99\n1275\n200\nfalse\tC stack overflow\nfalse\tstdin:27: sixth call\nfalse\tattempt to yield across a C-call boundary\n",
    );
}

/// Cached Lua functions called from Rust that call an uncached closure, run a generic `for` over
/// the Rust iterator `next`, or run a loop the `jit` tier compiles (#116). The first two leave the
/// threaded interpreter through a slow op first (`OP_CALL`'s cache miss, `OP_TFORPREP`), which
/// `execute` takes over as its pending exit; the third returns inside it.
#[test]
fn calls_from_rust_hand_over_loads_iterators_and_traps() {
    check_libs(
        r###"-- the first exit of a cached function called from Rust is a call to an uncached closure
local fs = {}
for i = 1, 50 do fs[i] = function(x) return x * i end end
local wrap = function(i) return fs[i](i) + 0 end
local s = 0
for i = 1, 50 do s = s + select(2, pcall(wrap, i)) end
print(s)
-- the first exit is a generic for calling the Rust iterator `next`
local function count(tt) local n = 0 for _ in next, tt do n = n + 1 end return n end
local total = 0
for _ = 1, 20 do total = total + select(2, pcall(count, {1, 2, 3, x = 4})) end
print(total)
-- a loop long enough to become hot inside a cached function called from Rust
local function sum(n) local r = 0 for i = 1, n do r = r + i end return r end
pcall(sum, 10)
print(pcall(sum, 200000))"###,
        "42925\n80\ntrue\t20000100000\n",
    );
}
