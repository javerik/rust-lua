//! Coroutine switches that the threaded interpreter shortens (#161): `OP_CALL` of
//! `coroutine.yield` in a coroutine that may yield raises the yield without calling the Rust
//! function, and parks the running frame in the thread, from which the next resume starts without
//! loading it again. Release builds take these paths (CI runs these tests in release, `cargo
//! xtask ci test`); debug builds take the general call.
//!
//! A coroutine's first steps run in the switch interpreter until its stack holds the register
//! window (#118), so each coroutine yields several times. Expected strings are what `lua5.5 -`
//! prints for each snippet.

use super::errors::check_cli_with;
use super::open_libs;

/// Values through yields that the threaded interpreter raises: none, one, many, into a table
/// constructor and as the open results of a call, arguments of the first resume, yields from a
/// nested function (a frame above the body, which resumes through the general path), a `wrap`
/// generator driving a generic `for`, `coroutine.resume` with the status and yieldability seen
/// inside, and resuming a finished coroutine.
#[test]
fn values_through_threaded_yields() {
    check_cli_with(
        r###"local function gen(n)
  return coroutine.wrap(function(...)
    print("args", select("#", ...), ...)
    for i = 1, n do
      local a, b = coroutine.yield(i)
      if a then print("got", a, b) end
    end
    print(coroutine.yield())
    print(coroutine.yield(1, 2, 3, 4, 5))
    local t = {coroutine.yield("t")}
    print(#t, t[1], t[3])
    local function inner(x) return coroutine.yield(x, x * 2) end
    for i = 1, 3 do print("inner", inner(i)) end
    local function deep(x) local y = coroutine.yield(x) return y end
    for i = 1, 3 do print("deep", deep(-i)) end
    return "done", n
  end)
end
local g = gen(5)
print(g("a", "b"))
for i = 1, 5 do print(g(i * 10, i * 100)) end
print(g())
print(g("x", "y"))
print(g(9, 8, 7))
for i = 1, 3 do print(g(i)) end
for i = 1, 3 do print(g(i + 100)) end
print(pcall(g, "end"))
print(pcall(g))
local s = 0
for v in coroutine.wrap(function() for i = 1, 20 do coroutine.yield(i) end end) do s = s + v end
print(s)
local co = coroutine.create(function(a, b)
  for i = 1, 6 do
    print("in", coroutine.isyieldable(), coroutine.status(coroutine.running()), select(2, coroutine.running()))
    a, b = coroutine.yield(a + b, i)
  end
  return "fin"
end)
for i = 1, 8 do print(coroutine.resume(co, i, i)) print(coroutine.status(co)) end
print(coroutine.isyieldable(), coroutine.status(co))"###,
        r###"args	2	a	b
1
got	10	100
2
got	20	200
3
got	30	300
4
got	40	400
5
got	50	500


1	2	3	4	5
x	y
t
3	9	7
1	2
inner	1
2	4
inner	2
3	6
inner	3
-1
deep	101
-2
deep	102
-3
deep	103
done	5
false	cannot resume dead coroutine
false	cannot resume dead coroutine
210
in	true	running	false
true	2	1
suspended
in	true	running	false
true	4	2
suspended
in	true	running	false
true	6	3
suspended
in	true	running	false
true	8	4
suspended
in	true	running	false
true	10	5
suspended
in	true	running	false
true	12	6
suspended
true	fin
dead
false	cannot resume dead coroutine
dead
false	dead
"###,
        None,
        open_libs,
    );
}

/// Yields the threaded interpreter leaves to the general call or that fail: from the main
/// thread, across a Rust function (`table.sort`, `string.gsub`), inside `pcall` in a coroutine
/// (a continuation), an error after parked resumes, closing suspended coroutines with a
/// to-be-closed variable (their recycled threads must not keep a parked frame), and a yield as
/// the argument of a resume or a yield.
#[test]
fn yields_that_take_the_general_call() {
    check_cli_with(
        r###"print(pcall(coroutine.yield, 1))
local co = coroutine.wrap(function()
  for i = 1, 4 do coroutine.yield(i) end
  local t = {3, 1, 2}
  print(pcall(table.sort, t, function(a, b) coroutine.yield() return a < b end))
  print(pcall(string.gsub, "ab", ".", function(c) coroutine.yield(c) end))
  for i = 1, 3 do
    print("pcall", pcall(function(x) local y = coroutine.yield(x) return y * 2 end, i))
  end
  for i = 1, 3 do coroutine.yield(i) end
  error("boom")
end)
for i = 1, 4 do print(co()) end
print(co())
for i = 1, 3 do print(co(i * 5)) end
for i = 1, 3 do print(pcall(co)) end
print(pcall(co))
print(pcall(co))
local closed = {}
for k = 1, 20 do
  local c = coroutine.create(function()
    local x <close> = setmetatable({}, {__close = function() closed[#closed + 1] = k end})
    for i = 1, 10 do coroutine.yield(i) end
  end)
  for i = 1, 3 do coroutine.resume(c) end
  print(k, coroutine.close(c), coroutine.status(c))
end
print(#closed, closed[1], closed[20])
local c2 = coroutine.wrap(function(a) while true do a = coroutine.yield(a * 2) end end)
local n = 0
for i = 1, 100 do n = n + c2(i) end
print(n)
print(coroutine.resume(coroutine.create(function() return coroutine.yield(coroutine.yield(1)) end)))
local c3 = coroutine.create(function(...) for i = 1, 4 do coroutine.yield(...) end return ... end)
for i = 1, 6 do print(coroutine.resume(c3, i, nil, i)) end"###,
        r###"false	attempt to yield from outside a coroutine
1
2
3
4
false	attempt to yield across a C-call boundary
false	attempt to yield across a C-call boundary
1
pcall	true	10
2
pcall	true	20
3
pcall	true	30
1
true	2
true	3
false	stdin:11: boom
false	cannot resume dead coroutine
false	cannot resume dead coroutine
1	true	dead
2	true	dead
3	true	dead
4	true	dead
5	true	dead
6	true	dead
7	true	dead
8	true	dead
9	true	dead
10	true	dead
11	true	dead
12	true	dead
13	true	dead
14	true	dead
15	true	dead
16	true	dead
17	true	dead
18	true	dead
19	true	dead
20	true	dead
20	1	20
10100
true	1
true	1	nil	1
true	1	nil	1
true	1	nil	1
true	1	nil	1
true	1	nil	1
false	cannot resume dead coroutine
"###,
        None,
        open_libs,
    );
}

/// A coroutine suspended by the threaded interpreter, changed through the debug library before
/// its next resume: its traceback and line, a local set with `debug.setlocal` (which the parked
/// frame does not cache), an upvalue joined with `debug.upvaluejoin` (which makes the resume
/// load the frame again), and line and count hooks set on it (which take the general path).
#[test]
fn debug_changes_to_parked_coroutines() {
    check_cli_with(
        r###"local up = 1
local other = 100
local co = coroutine.create(function()
  local loc = 5
  for i = 1, 12 do
    coroutine.yield(up, loc, i)
    loc = loc + 1
  end
  return up, loc
end)
for i = 1, 3 do print(coroutine.resume(co)) end
print(debug.traceback(co))
print(debug.getinfo(co, 1, "l").currentline)
print(debug.setlocal(co, 1, 1, 50))
print(coroutine.resume(co))
local f = debug.getinfo(co, 1, "f").func
for n = 1, 3 do
  if debug.getupvalue(f, n) == "up" then debug.upvaluejoin(f, n, function() return other end, 1) end
end
print(coroutine.resume(co))
print(coroutine.resume(co))
local lines = {}
debug.sethook(co, function(_, l) lines[#lines + 1] = l end, "l")
print(coroutine.resume(co))
print(coroutine.resume(co))
debug.sethook(co)
print(#lines, lines[1], lines[#lines])
for i = 1, 6 do print(coroutine.resume(co)) end
local count = 0
local c4 = coroutine.create(function() for i = 1, 10 do coroutine.yield(i) end end)
for i = 1, 4 do coroutine.resume(c4) end
debug.sethook(c4, function() count = count + 1 end, "", 1)
for i = 1, 3 do coroutine.resume(c4) end
debug.sethook(c4)
print(count, coroutine.resume(c4))"###,
        r###"true	1	5	1
true	1	6	2
true	1	7	3
stack traceback:
	[C]: in field 'yield'
	stdin:6: in function <stdin:3>
6
loc
true	1	51	4
true	100	52	5
true	100	53	6
true	100	54	7
true	100	55	8
6	7	6
true	100	56	9
true	100	57	10
true	100	58	11
true	100	59	12
true	100	60
false	cannot resume dead coroutine
15	true	8
"###,
        None,
        open_libs,
    );
}

/// Nested flat-entered coroutines (resume -> wrap, wrap -> wrap, generic-for
/// `OP_TFORCALL` wrap), status/running/isyieldable at each depth, and errors
/// at each depth (string, non-string, nil) with to-be-closed cleanup and
/// `xpcall` message handlers seeing the wrap frame (#162).
#[test]
fn flat_nested_coroutines_and_errors() {
    check_cli_with(
        r###"local main = coroutine.running()
local log = {}
local function make_inner()
  return coroutine.wrap(function(x)
    local c <close> = setmetatable({}, {__close = function() log[#log + 1] = "inner_close" end})
    for i = 1, 4 do
      if i == 2 then
        print("inner_status", coroutine.status(main), coroutine.status(coroutine.running()), coroutine.isyieldable())
      end
      x = coroutine.yield(x * 10, i)
    end
    if x == "err_str" then error("inner_boom") end
    if x == "err_num" then error(42) end
    if x == "err_nil" then error() end
    return "inner_done", x
  end)
end

-- Nested resume -> wrap -> yield -> return
local outer = coroutine.create(function(a)
  local c <close> = setmetatable({}, {__close = function() log[#log + 1] = "outer_close" end})
  local g = make_inner()
  for i = 1, 4 do
    local u, v = g(a + i)
    if i == 2 then
      print("outer_status", coroutine.status(main), coroutine.status(coroutine.running()), coroutine.isyieldable())
    end
    a = coroutine.yield(u, v)
  end
  return g(a)
end)
for i = 1, 5 do
  print("r", coroutine.resume(outer, i))
end
print("log1", table.concat(log, ","))

-- Error at inner depth caught by outer resume
log = {}
local outer2 = coroutine.create(function(tag)
  local c <close> = setmetatable({}, {__close = function() log[#log + 1] = "outer2_close" end})
  local g = make_inner()
  for i = 1, 4 do coroutine.yield(g(i)) end
  return g(tag)
end)
for i = 1, 4 do coroutine.resume(outer2, "err_str") end
print("e_str", coroutine.resume(outer2, "err_str"))
print("close_outer2", coroutine.close(outer2))
print("log2", table.concat(log, ","))

-- Nested wrap -> wrap -> pcall with non-string error and nil error
for _, tag in ipairs({"err_str", "err_num", "err_nil"}) do
  log = {}
  local w = coroutine.wrap(function()
    local c <close> = setmetatable({}, {__close = function() log[#log + 1] = "w_close" end})
    local g = make_inner()
    for i = 1, 4 do coroutine.yield(g(i)) end
    return g(tag)
  end)
  for i = 1, 4 do w() end
  print("w_" .. tag, pcall(w))
  print("log_" .. tag, table.concat(log, ","))
end

-- Error inside generic-for wrap (OP_TFORCALL)
log = {}
local function gen_err()
  return coroutine.wrap(function()
    local c <close> = setmetatable({}, {__close = function() log[#log + 1] = "gen_close" end})
    for i = 1, 4 do coroutine.yield(i) end
    error("gen_boom")
  end)
end
local sum = 0
print("tfor_err", pcall(function()
  for v in gen_err() do sum = sum + v end
end))
print("tfor_sum", sum, table.concat(log, ","))

-- xpcall message handler sees wrap frame
local gw = coroutine.wrap(function()
  for i = 1, 3 do coroutine.yield(i) end
  error("xp_boom")
end)
for i = 1, 3 do gw() end
local ok, msg = xpcall(function() gw() end, function(e) return e .. "|" .. (debug.getinfo(2, "n").name or "?") end)
print("xp", ok, msg)"###,
        r###"r	true	20	1
inner_status	normal	running	true
outer_status	normal	running	true
r	true	40	2
r	true	60	3
r	true	80	4
r	true	inner_done	5
log1	inner_close,outer_close
inner_status	normal	running	true
e_str	false	stdin:43: stdin:12: inner_boom
close_outer2	false	stdin:43: stdin:12: inner_boom
log2	inner_close,outer2_close
inner_status	normal	running	true
w_err_str	false	stdin:57: stdin:12: inner_boom
log_err_str	inner_close,w_close
inner_status	normal	running	true
w_err_num	false	42
log_err_num	inner_close,w_close
inner_status	normal	running	true
w_err_nil	false	stdin:57: <no error object>
log_err_nil	inner_close,w_close
tfor_err	false	stdin:75: stdin:70: gen_boom
tfor_sum	10	gen_close
xp	false	stdin:85: stdin:82: xp_boom|gw
"###,
        None,
        open_libs,
    );
}

/// Yields with 0/1/2/5 values and `MULTRET` results, `coroutine.close` of a
/// flat-suspended coroutine (clean and with a failing `__close`), a
/// flat-entered coroutine closing itself (clean and with a failing `__close`),
/// and `collectgarbage()` inside nested flat coroutines (#162).
#[test]
fn flat_multret_close_and_gc() {
    check_cli_with(
        r###"-- 0, 1, 2, 5 values and MULTRET through flat resume and wrap
local co = coroutine.create(function()
  for i = 1, 4 do coroutine.yield(i) end
  coroutine.yield()
  coroutine.yield(10)
  coroutine.yield(20, 30)
  coroutine.yield(1, 2, 3, 4, 5)
  local a, b, c = coroutine.yield("ret3")
  return a, b, c, "end"
end)
for i = 1, 4 do coroutine.resume(co) end
local t0 = {coroutine.resume(co)}
local t1 = {coroutine.resume(co)}
local t2 = {coroutine.resume(co)}
local t5 = {coroutine.resume(co)}
print(#t0, t0[1], #t1, t1[2], #t2, t2[2], t2[3], #t5, t5[6])
print(coroutine.resume(co))
print(coroutine.resume(co, "x", "y", "z"))

local gw = coroutine.wrap(function()
  for i = 1, 4 do coroutine.yield(i) end
  coroutine.yield()
  coroutine.yield(10, 20, 30)
  return 100, 200
end)
for i = 1, 4 do gw() end
print("w0", select("#", gw()))
print("w3", gw())
local wa, wb, wc = gw()
print("wend", wa, wb, wc)

-- coroutine.close of a flat-suspended coroutine (clean + error in __close)
local c_ok = coroutine.create(function()
  local x <close> = setmetatable({}, {__close = function() print("closed_ok") end})
  for i = 1, 5 do coroutine.yield(i) end
end)
for i = 1, 4 do coroutine.resume(c_ok) end
print("close_ok", coroutine.close(c_ok), coroutine.status(c_ok))

local c_err = coroutine.create(function()
  local x <close> = setmetatable({}, {__close = function() error("close_boom") end})
  for i = 1, 5 do coroutine.yield(i) end
end)
for i = 1, 4 do coroutine.resume(c_err) end
print("close_err", coroutine.close(c_err), coroutine.status(c_err))

-- Flat-entered coroutine closing ITSELF (clean + error in __close), resume & wrap
local cs1 = coroutine.create(function()
  local x <close> = setmetatable({}, {__close = function() print("self_closed") end})
  for i = 1, 4 do coroutine.yield(i) end
  coroutine.close()
  print("unreachable")
end)
for i = 1, 4 do coroutine.resume(cs1) end
print("self_r", coroutine.resume(cs1))
print("self_r_st", coroutine.status(cs1))

local cs2 = coroutine.wrap(function()
  local x <close> = setmetatable({}, {__close = function() error("self_boom") end})
  for i = 1, 4 do coroutine.yield(i) end
  coroutine.close()
end)
for i = 1, 4 do cs2() end
print("self_w", pcall(cs2))

-- collectgarbage() inside nested flat coroutines
local gc_co = coroutine.create(function(v)
  local inner = coroutine.wrap(function(x)
    for i = 1, 5 do
      if i == 3 then collectgarbage("collect") end
      x = coroutine.yield(x + 1)
    end
    return x * 2
  end)
  for i = 1, 5 do
    if i == 4 then collectgarbage("collect") end
    v = coroutine.yield(inner(v))
  end
  return inner(v)
end)
local acc = 0
for i = 1, 6 do
  local ok, r = coroutine.resume(gc_co, i)
  acc = acc + r
end
print("gc_acc", acc)"###,
        r###"1	true	2	10	3	20	30	6	5
true	ret3
true	x	y	z	end
w0	0
w3	10	20	30
wend	100	200	nil
closed_ok
close_ok	true	dead
close_err	false	dead
self_closed
self_r	true
self_r_st	dead
self_w	false	stdin:59: self_boom
gc_acc	32
"###,
        None,
        open_libs,
    );
}

/// Yields across `pcall` inside a flat-entered coroutine, `debug.traceback`
/// and return hooks set on the resumer from inside a flat coroutine, and
/// C-stack overflow limits for nested `resume` and `wrap` chains (#162).
#[test]
fn flat_pcall_hooks_and_cstack_limits() {
    check_cli_with(
        r###"-- Yield across pcall inside a flat-entered coroutine, plus error after resume
local co = coroutine.create(function()
  for i = 1, 4 do coroutine.yield(i) end
  local ok, v = pcall(function()
    local x = coroutine.yield("in_pcall")
    if x == "fail" then error("after_pcall_yield") end
    return x + 1
  end)
  print("pcall_res", ok, v)
  return "done"
end)
for i = 1, 4 do coroutine.resume(co) end
print("y1", coroutine.resume(co))
print("y2", coroutine.resume(co, 41))

local co2 = coroutine.create(function()
  for i = 1, 4 do coroutine.yield(i) end
  local ok, err = pcall(function()
    coroutine.yield("in_pcall2")
    error("pcall_err")
  end)
  print("pcall2", ok, err)
end)
for i = 1, 4 do coroutine.resume(co2) end
print("y3", coroutine.resume(co2))
print("y4", coroutine.resume(co2))

-- debug.traceback(resumer) and debug.sethook(resumer, ..., "r") from inside flat coroutine
local main = coroutine.running()
local hook_hits = 0
local co3 = coroutine.create(function()
  for i = 1, 4 do
    if i == 3 then
      local tb = debug.traceback(main)
      print("has_resume", tb:find("resume", 1, true) ~= nil)
      debug.sethook(main, function() hook_hits = hook_hits + 1 end, "r")
    end
    coroutine.yield(i)
  end
end)
for i = 1, 4 do coroutine.resume(co3) end
debug.sethook(main)
print("hook_hits", hook_hits > 0)

-- C stack overflow limit for nested resume and wrap chains
local function chain_resume(n)
  local c = coroutine.create(function()
    return chain_resume(n + 1)
  end)
  local ok, a, b = coroutine.resume(c)
  if not ok then return n, a end
  return a, b
end
local d1, e1 = chain_resume(0)
print("cstack_r", d1, e1:match("C stack overflow"))

local function chain_wrap(n)
  local g = coroutine.wrap(function()
    return chain_wrap(n + 1)
  end)
  return g()
end
local ok2, e2 = pcall(chain_wrap, 0)
print("cstack_w", ok2, e2:match("C stack overflow"))"###,
        r###"y1	true	in_pcall
pcall_res	true	42
y2	true	done
y3	true	in_pcall2
pcall2	false	stdin:20: pcall_err
y4	true
has_resume	true
hook_hits	true
cstack_r	197	C stack overflow
cstack_w	false	C stack overflow
"###,
        None,
        open_libs,
    );
}

/// Status, `running` and `isyieldable` inside flat-entered coroutines, coroutines resuming each other and non-suspended ones, and the errors of `wrap` functions and of bad arguments (#162).
#[test]
fn flat_status_nesting_and_argument_errors() {
    check_cli_with(
        r###"-- status, running, isyieldable, nesting, non-suspended resumes
local main = coroutine.running()
local A, B
A = coroutine.create(function()
  print("A", coroutine.status(A), coroutine.isyieldable(), coroutine.status(main))
  print("A resumes B", coroutine.resume(B))
  print("A again", coroutine.status(B))
  coroutine.yield("A yields")
  print("A resumes A", coroutine.resume(A))
  return "A done"
end)
B = coroutine.create(function()
  print("B", coroutine.status(A), coroutine.status(B), select(2, coroutine.running()))
  print("B resumes A", coroutine.resume(A))
  coroutine.yield("B yields")
  error("B fails")
end)
print(coroutine.resume(A))
print(coroutine.resume(A))
print(coroutine.status(A), coroutine.status(B))
print(coroutine.resume(B))
print(coroutine.resume(B))
print(coroutine.resume(B))
print(coroutine.isyieldable(), select(2, coroutine.running()))
local w = coroutine.wrap(function() return 1 end)
print(w())
print(pcall(w))
print(pcall(coroutine.wrap(function() error("str", 2) end)))
print(pcall(coroutine.wrap(function() error() end)))
print(pcall(coroutine.wrap(function() error(setmetatable({}, {__tostring = function() return "obj" end})) end)))
print(select(2, pcall(coroutine.resume, 1)))
print(pcall(coroutine.wrap, 1))
print(pcall(coroutine.create))
"###,
        r###"A	running	true	normal
B	normal	running	false
B resumes A	false	cannot resume non-suspended coroutine
A resumes B	true	B yields
A again	suspended
true	A yields
A resumes A	false	cannot resume non-suspended coroutine
true	A done
dead	suspended
false	stdin:16: B fails
false	cannot resume dead coroutine
false	cannot resume dead coroutine
false	true
1
false	cannot resume dead coroutine
false	str
false	<no error object>
false	obj
bad argument #1 to 'coroutine.resume' (thread expected, got number)
false	bad argument #1 to 'coroutine.wrap' (function expected, got number)
false	bad argument #1 to 'coroutine.create' (function expected, got no value)
"###,
        None,
        open_libs,
    );
}

/// `coroutine.close` with `__close` errors, a `wrap` error closing its to-be-closed variables, yields across `pcall`, collections inside coroutines, `debug` on suspended threads and a count hook set inside a coroutine (#162).
#[test]
fn flat_close_tbc_pcall_gc_and_hooks() {
    check_cli_with(
        r###"-- close, tbc, pcall yields, gc, finalizers resuming coroutines, debug
local co = coroutine.create(function()
  local x <close> = setmetatable({}, {__close = function(_, e) print("close x", e) end})
  local y <close> = setmetatable({}, {__close = function(_, e) print("close y", e) error("in close") end})
  coroutine.yield(1)
  print("never")
end)
print(coroutine.resume(co))
print(coroutine.close(co))
print(coroutine.status(co))
local w = coroutine.wrap(function()
  local z <close> = setmetatable({}, {__close = function(_, e) print("close z", e) end})
  coroutine.yield(1)
  error("boom")
end)
print(w())
print(pcall(w))
local p = coroutine.wrap(function(a)
  local ok, v = pcall(coroutine.yield, a + 1)
  print("pcall yield", ok, v)
  local ok2, e2 = pcall(function() coroutine.yield("in pcall") error("after") end)
  print("pcall err", ok2, e2)
  return "end"
end)
print(p(1)); print(p(10)); print(p(20)); print(pcall(p))
local q = coroutine.wrap(function()
  for i = 1, 3 do collectgarbage() coroutine.yield(i) end
  local wk = setmetatable({}, {__mode = "k"})
  wk[{}] = 1 collectgarbage()
  local n = 0 for _ in pairs(wk) do n = n + 1 end
  return "weak", n
end)
print(q(), q(), q(), q())
local d = coroutine.create(function(a) local loc = a * 2 coroutine.yield() end)
coroutine.resume(d, 21)
print(debug.traceback(d))
print(debug.getlocal(d, 1, 1), debug.getlocal(d, 1, 2))
print(debug.getinfo(d, 1, "Sl").currentline)
local inner = coroutine.wrap(function()
  local m = coroutine.running()
  print(debug.traceback("inside", 1):gsub("\n.*", ""))
  local mt = select(1, coroutine.running())
  print(#debug.traceback(main_thread or m) > 0)
  coroutine.yield()
end)
inner()
local h = coroutine.wrap(function()
  local n = 0
  debug.sethook(function() n = n + 1 end, "", 1)
  for i = 1, 10 do coroutine.yield(i) end
  debug.sethook()
  return n > 0
end)
local acc = {} for i = 1, 11 do acc[i] = tostring(h()) end print(table.concat(acc, " "))
"###,
        r###"true	1
close y	nil
close x	stdin:4: in close
false	stdin:4: in close
dead
1
close z	stdin:14: boom
false	stdin:14: boom
2
pcall yield	true	10
in pcall
pcall err	false	stdin:21: after
end
false	cannot resume dead coroutine
1	2	3	weak	0
stack traceback:
	[C]: in field 'yield'
	stdin:34: in function <stdin:34>
a	loc	42
34
inside	1
true
1 2 3 4 5 6 7 8 9 10 true
"###,
        None,
        open_libs,
    );
}

/// Coroutines nested past the C-stack limit through `wrap` and `resume`, coroutines resumed from metamethods, yields across a sort comparator, Rust function bodies and tail calls that yield (#162).
#[test]
fn flat_cstack_limits_and_nested_runs() {
    check_cli_with(
        r###"-- C stack limits, yields across C calls, metamethods, Rust bodies
local function nest(n) local co = coroutine.wrap(function() if n > 0 then return nest(n - 1) else return "bottom" end end) return co() end
print(pcall(nest, 150))
local ok, e = pcall(nest, 300)
print(ok, e)
local function nest2(n) local co = coroutine.create(function() return n > 0 and select(2, assert(coroutine.resume(coroutine.create(function() return nest2(n - 1) end)))) or "b2" end) return select(2, coroutine.resume(co)) end
print(pcall(nest2, 100))
print(pcall(nest2, 250))
local t = setmetatable({}, {__index = function(_, k) return coroutine.wrap(function() coroutine.yield(k .. "!") end)() end})
print(t.x, t.y)
local s = coroutine.wrap(function()
  table.sort({3, 2, 1}, function(a, b) coroutine.yield() return a < b end)
end)
print(pcall(s))
local r = coroutine.wrap(print) r("rust", "body")
local y = coroutine.wrap(coroutine.yield) print(y(1, 2)) print(y(3))
local tc = coroutine.wrap(function(a) local function f(b) return coroutine.yield(b) end return f(a) end)
print(tc(5), tc(6))
local deep = coroutine.wrap(function() local function rec(n) if n == 0 then return coroutine.yield("deep") end return rec(n - 1) + 0 end return rec(180) end)
print(deep()) print(pcall(deep, 7))
"###,
        r###"true	bottom
false	stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: stdin:2: C stack overflow
true	C stack overflow
true	C stack overflow
x!	y!
false	attempt to yield across a C-call boundary
rust	body
1	2
3
5	6
deep
true	7
"###,
        None,
        open_libs,
    );
}

/// `debug.traceback`, `debug.getinfo` and `debug.getlocal` of the resumer while a flat-entered coroutine runs, also two levels down (#162).
#[test]
fn flat_resumer_inspected_by_debug() {
    check_cli_with(
        r###"-- the resumer is inspected while a flat-entered coroutine runs
local MAIN = coroutine.running()
local function outer_fn(x)
  local w = coroutine.wrap(function(a)
    print((debug.traceback(MAIN, "tb"):gsub("\t", "  ")))
    local info = debug.getinfo(MAIN, 1, "nSl")
    print(info and info.short_src, info and info.currentline, info and info.name)
    print(debug.getlocal(MAIN, 1, 1))
    local co2 = coroutine.wrap(function()
      print((debug.traceback(MAIN):gsub("\t", "  ")))
      coroutine.yield("co2")
    end)
    print(co2())
    print(coroutine.status(MAIN))
    coroutine.yield(a * 2)
    return "done"
  end)
  local r = w(x)
  return r, w()
end
print(outer_fn(21))
local co = coroutine.create(function()
  local me = coroutine.running()
  local sub = coroutine.create(function() print((debug.traceback(me):gsub("\t", "  "))) print(debug.getinfo(me, 1, "l").currentline) coroutine.yield() end)
  coroutine.resume(sub)
  coroutine.yield()
end)
coroutine.resume(co)
print((debug.traceback(co):gsub("\t", "  ")))
"###,
        r###"tb
stack traceback:
  [C]: in local 'w'
  stdin:18: in local 'outer_fn'
  stdin:21: in main chunk
  [C]: in ?
stdin	18	outer_fn
x	21
stack traceback:
  [C]: in local 'w'
  stdin:18: in local 'outer_fn'
  stdin:21: in main chunk
  [C]: in ?
co2
normal
42	done
stack traceback:
  [C]: in field 'resume'
  stdin:25: in function <stdin:22>
25
stack traceback:
  [C]: in field 'yield'
  stdin:26: in function <stdin:22>
"###,
        None,
        open_libs,
    );
}

/// `pcall` and `xpcall` of Lua functions, which run as protected frames (#159), inside flat-entered coroutines, with errors caught there and yields from inside them (#162).
#[test]
fn flat_pcall_inside_coroutines() {
    check_cli_with(
        r###"local w = coroutine.wrap(function(a)
  local ok, e = pcall(function() error("caught " .. a) end)
  print("in co", ok, e)
  local ok2, e2 = pcall(function() local t = nil; return t.x end)
  print("in co2", ok2, e2)
  local v = coroutine.yield(a + 1)
  print(xpcall(function() error({v}) end, function(m) return "h:" .. type(m) end))
  local ok3 = pcall(function() coroutine.yield("from pcall") error("late") end)
  print("ok3", ok3)
  return "end"
end)
print(w(1)) print(w(2)) print(w(3))
local co = coroutine.create(function()
  for i = 1, 3 do
    local ok, e = pcall(error, "e" .. i)
    local ok2, e2 = pcall(function() error("f" .. i) end)
    coroutine.yield(ok, e, ok2, e2)
  end
end)
for i = 1, 4 do print(coroutine.resume(co)) end
"###,
        r###"in co	false	stdin:2: caught 1
in co2	false	stdin:4: attempt to index a nil value (local 't')
2
false	h:table
from pcall
ok3	false
end
true	false	e1	false	stdin:16: f1
true	false	e2	false	stdin:16: f2
true	false	e3	false	stdin:16: f3
true
"###,
        None,
        open_libs,
    );
}
