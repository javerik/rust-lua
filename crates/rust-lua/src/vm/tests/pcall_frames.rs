//! `pcall` and `xpcall` that the threaded interpreter runs as frames of its own (#159): `OP_CALL`
//! of either with a Lua function, where nothing can yield, pushes the frames `luaD_pcall` would,
//! a return completes the call with `true` and the results, and an error goes back to the innermost
//! such frame of the run, which closes its upvalues and to-be-closed variables and returns `false`
//! and the error object (the message handler's result for `xpcall`). Release builds run the frames
//! (CI runs these tests in release, `cargo xtask ci test`); debug builds take the general call.
//!
//! Each snippet runs twice, with the collector stopped, from its first line, so that the line
//! numbers stay those of the snippet: a closure whose prototype has not run yet takes the general
//! call, so the protected calls that each line makes once run as frames only the second time.
//! Expected strings are what `lua5.5 -` prints for each snippet; the tracebacks drop the level
//! `lua.c` adds below the main chunk, `[C]: in ?`.

use super::errors::check_cli_with;
use super::{check_libs, check_libs_err, open_libs};

/// Results of `pcall` and `xpcall` run as frames (#159): none, one, many, a caller that wants a
/// fixed number, open results into a table constructor or a call, `pcall` of `pcall`, of a Rust
/// function and of a callable table (both take the general call), bad arguments, and a new closure
/// on every call that errors one time in three.
#[test]
fn results_of_protected_calls() {
    check_libs(
        r###"collectgarbage("stop") for round = 1, 2 do local f = function(x) return x end
local g = function(...) return ... end
local h = function(a, b, c) return a, b, c end
for i = 1, 3 do
  print(pcall(f, i), pcall(f), (pcall(f, i)))
  local a, b, c, d, e = pcall(g, i, i + 1)
  print(a, b, c, d, e)
  print(select("#", pcall(g)), select("#", pcall(g, nil, nil)), #{pcall(g, 1, 2, 3)})
  print(pcall(h, i))
  local t = {pcall(g, "x", "y"), pcall(f, "z")}
  print(#t, t[1], t[2], t[3], t[4], t[5])
end
local function wrap(...) return pcall(g, ...) end
print(wrap(1, 2, 3))
print(pcall(pcall, f, 2))
print(pcall(pcall, error, "z"))
print(pcall(function() return pcall(function() error("in") end) end))
print(xpcall(f, print, 7))
print(xpcall(g, f))
print(xpcall(h, error, 1, 2, 3, 4))
local n = 0
for i = 1, 300 do
  local ok, v = pcall(function(x) if x % 3 == 0 then error("e" .. x) end return x end, i)
  if ok then n = n + v else n = n - #v end
end
print(n)
print(pcall(setmetatable({}, {__call = function(_, x) return x * 2 end}), 21))
print(pcall(string.rep, "ab", 3))
print(pcall(nil))
print(pcall(pcall))
print(pcall(xpcall, f))
print(pcall(xpcall, f, 1))
end"###,
        r###"true	true	true
true	1	2	nil	nil
1	3	4
true	1	nil	nil
3	true	true	z	nil	nil
true	true	true
true	2	3	nil	nil
1	3	4
true	2	nil	nil
3	true	true	z	nil	nil
true	true	true
true	3	4	nil	nil
1	3	4
true	3	nil	nil
3	true	true	z	nil	nil
true	1	2	3
true	true	2
true	false	z
true	false	stdin:17: in
true	7
true
true	1	2	3
28636
true	42
true	ababab
false	attempt to call a nil value
false	bad argument #1 to 'pcall' (value expected)
false	bad argument #2 to 'xpcall' (function expected, got no value)
false	bad argument #2 to 'xpcall' (function expected, got number)
true	true	true
true	1	2	nil	nil
1	3	4
true	1	nil	nil
3	true	true	z	nil	nil
true	true	true
true	2	3	nil	nil
1	3	4
true	2	nil	nil
3	true	true	z	nil	nil
true	true	true
true	3	4	nil	nil
1	3	4
true	3	nil	nil
3	true	true	z	nil	nil
true	1	2	3
true	true	2
true	false	z
true	false	stdin:17: in
true	7
true
true	1	2	3
28636
true	42
true	ababab
false	attempt to call a nil value
false	bad argument #1 to 'pcall' (value expected)
false	bad argument #2 to 'xpcall' (function expected, got no value)
false	bad argument #2 to 'xpcall' (function expected, got number)
"###,
    );
}

/// Errors inside the frames: messages with and without a position or an error object, error
/// objects of other types, the message handler of `xpcall` and its own errors, a `pcall` inside an
/// `xpcall` (the handler is off inside it and back after it), errors that keep a loop running, and
/// metamethod frames (#150) inside protected frames and the other way around.
#[test]
fn errors_inside_protected_calls() {
    check_libs(
        r###"collectgarbage("stop") for round = 1, 2 do print(pcall(function() error("boom") end))
print(pcall(function() error({1}) end) == false)
print(pcall(function() error() end))
print(pcall(function() error(nil) end))
print(pcall(function() error("lvl", 2) end))
print(pcall(function() error("lvl1", 1) end))
print(pcall(function() local t = nil; return t.x end))
print(pcall(function(a) return a + {} end, 1))
print(xpcall(function() error("x") end, function(m) return "H:" .. m end))
print(xpcall(function() error("x") end, function(m) error("again") end))
print(xpcall(function() error("x") end, function(m) return m, "extra" end))
print(xpcall(function() local x = nil; x() end, function(m) return (m:gsub("^stdin:%d+: ", "")) end))
-- an inner pcall turns off the outer handler; after it returns, the handler is back
print(xpcall(function()
  local ok, e = pcall(error, "inner")
  print("inner:", ok, e)
  error("outer")
end, function(m) return "handled " .. tostring(m) end))
print(xpcall(function()
  return xpcall(function() error("deep") end, function(m) return "h2 " .. m end)
end, function(m) return "h1 " .. m end))
-- errors after recovery keep running the caller's loop
local log = {}
for i = 1, 5 do
  local ok, e = pcall(function(k) if k % 2 == 0 then error({k = k}) end return k * 10 end, i)
  log[#log + 1] = ok and tostring(e) or ("E" .. e.k)
end
print(table.concat(log, ","))
-- metamethod frames inside protected frames and the other way around
local mt = {__add = function(a, b) if b == 0 then error("zero") end return a.v + b end,
            __index = function(t, k) return pcall(error, k) end}
local o = setmetatable({v = 1}, mt)
print(pcall(function() return o + 2 end), pcall(function() return o + 0 end))
print(o.key)
for i = 1, 3 do print(pcall(function(x) return o + x end, i - 1)) end
end"###,
        r###"false	stdin:1: boom
true
false	<no error object>
false	<no error object>
false	lvl
false	stdin:6: lvl1
false	stdin:7: attempt to index a nil value (local 't')
false	stdin:8: attempt to perform arithmetic on a table value
false	H:stdin:9: x
false	error in error handling
false	stdin:11: x
false	attempt to call a nil value (local 'x')
inner:	false	inner
false	handled stdin:17: outer
true	false	h2 stdin:20: deep
10,E2,30,E4,50
true	false	stdin:30: zero
false
false	stdin:30: zero
true	2
true	3
false	stdin:1: boom
true
false	<no error object>
false	<no error object>
false	lvl
false	stdin:6: lvl1
false	stdin:7: attempt to index a nil value (local 't')
false	stdin:8: attempt to perform arithmetic on a table value
false	H:stdin:9: x
false	error in error handling
false	stdin:11: x
false	attempt to call a nil value (local 'x')
inner:	false	inner
false	handled stdin:17: outer
true	false	h2 stdin:20: deep
10,E2,30,E4,50
true	false	stdin:30: zero
false
false	stdin:30: zero
true	2
true	3
"###,
    );
}

/// To-be-closed variables and open upvalues closed by an error, an error inside `__close`, tail
/// calls to Lua and Rust functions inside the protected function, and more or fewer results than
/// the caller wants.
#[test]
fn closing_and_tail_calls_inside_protected_calls() {
    check_libs(
        r###"collectgarbage("stop") for round = 1, 2 do -- to-be-closed variables and upvalues are closed with the error
do
  local ok, e = pcall(function()
    local x <close> = setmetatable({}, {__close = function(_, err) print("close", err) end})
    error("tbcerr")
  end)
  print(ok, e)
end
do
  local ok, e = pcall(function()
    local x <close> = setmetatable({}, {__close = function(_, err) error("closeerr") end})
    error("first")
  end)
  print(ok, e)
end
do
  local ok, e = pcall(function()
    local x <close> = setmetatable({}, {__close = function() print("closed normally") end})
    return "fine"
  end)
  print(ok, e)
end
local fs = {}
print(pcall(function() local u = 5; fs[1] = function() u = u + 1 return u end; error("up") end))
print(fs[1](), fs[1]())
for i = 1, 3 do
  pcall(function() local u = i; fs[i] = function() return u end; if i == 2 then error("x") end end)
end
print(fs[1](), fs[2](), fs[3]())
-- tail calls inside the protected function
local function tl(x) return x + 1 end
print(pcall(function(x) return tl(x) end, 1))
print(pcall(function(x) return tostring(x) end, 2))
print(pcall(function(...) return select("#", ...) end, 1, 2, 3))
print(pcall(function(x) return error(x) end, "tailerr"))
print(pcall(function(x) return pcall(error, x) end, "tp"))
-- many results, and a caller that wants more than there are
local function many() return 1, 2, 3, 4, 5, 6, 7 end
local a, b, c, d, e, f, g, h, i2 = pcall(many)
print(a, b, c, d, e, f, g, h, i2)
local p, q, r, s = xpcall(many, print)
print(p, q, r, s)
local p2, q2, r2, s2, t2, u2 = xpcall(function() return 9 end, print)
print(p2, q2, r2, s2, t2, u2)
end"###,
        r###"close	stdin:5: tbcerr
false	stdin:5: tbcerr
false	stdin:11: closeerr
closed normally
true	fine
false	stdin:24: up
6	7
1	2	3
true	2
true	2
true	3
false	stdin:35: tailerr
true	false	tp
true	1	2	3	4	5	6	7	nil
true	1	2	3
true	9	nil	nil	nil	nil
close	stdin:5: tbcerr
false	stdin:5: tbcerr
false	stdin:11: closeerr
closed normally
true	fine
false	stdin:24: up
6	7
1	2	3
true	2
true	2
true	3
false	stdin:35: tailerr
true	false	tp
true	1	2	3	4	5	6	7	nil
true	1	2	3
true	9	nil	nil	nil	nil
"###,
    );
}

/// Recursion through protected calls up to the C-call limit (`C stack overflow` caught at the
/// same depth as `lua5.5`), stack overflows caught by them, yields: none on the main thread, across
/// `pcall` inside a coroutine (where the frames are not used), not across a comparator, and
/// protected calls inside a comparator. Run like `lua.c` (`check_cli_with`), whose `pmain` and
/// `docall` take C levels the limit counts.
#[test]
fn protected_calls_at_the_limits() {
    check_cli_with(
        r###"collectgarbage("stop") for round = 1, 2 do -- the C-call limit counts protected calls; stack overflows are recovered
local function rec(k) if k == 0 then return 0 end local ok, v = pcall(rec, k - 1) return v + 1 end
print(rec(150))
local function rec2(k) local ok, v = pcall(rec2, k + 1) if not ok then return k, v end return v end
print(rec2(0))
local function rec3(k) local ok, v = xpcall(rec3, function(m) return m end, k + 1) if not ok then return k, v end return v end
print(rec3(0))
local function inf(n) return 1 + inf(n + 1) end
local ok, e = pcall(inf, 1)
print(ok, (e:gsub("^stdin:%d+: ", "")))
print(pcall(function() local ok2, e2 = pcall(inf, 1) return ok2, (string.gsub(e2, "^stdin:%d+: ", "")) end))
-- yields: none on the main thread; across pcall inside a coroutine; not across a comparator
print(pcall(coroutine.yield, 1))
print(pcall(function() coroutine.yield(1) end))
local co = coroutine.wrap(function(a)
  local ok, v = pcall(function(x) local y = coroutine.yield(x + 1) return y * 2 end, a)
  print("in co", ok, v)
  local ok2, v2 = pcall(function() coroutine.yield("again") error("after yield") end)
  print("in co", ok2, v2)
  local t = {3, 1, 2}
  print(pcall(table.sort, t, function(x, y) return select(2, pcall(function() coroutine.yield() end)) == nil and x < y end))
  return "end"
end)
print(co(1))
print(co(20))
print(co())
print(pcall(table.sort, {3, 1, 2}, function(x, y)
  local ok, m = pcall(coroutine.yield)
  return x < y
end))
-- protected calls inside a comparator, which cannot yield
local t = {5, 3, 8, 1}
table.sort(t, function(x, y)
  local ok, r = pcall(function(a, b) if a == 8 then error("eight") end return a < b end, x, y)
  if not ok then return false end
  return r
end)
print(t[1], t[4])
end"###,
        r###"150
197
197
false	stack overflow
true	false	stack overflow
false	attempt to yield from outside a coroutine
false	attempt to yield from outside a coroutine
2
in co	true	40
again
in co	false	stdin:18: after yield
true
end
true
1	8
150
197
197
false	stack overflow
true	false	stack overflow
false	attempt to yield from outside a coroutine
false	attempt to yield from outside a coroutine
2
in co	true	40
again
in co	false	stdin:18: after yield
true
end
true
1	8
"###,
        None,
        open_libs,
    );
}

/// Tracebacks and `debug.getinfo` see the `pcall` and `xpcall` levels as in `lua5.5`, and count,
/// return and call hooks set inside a protected call.
#[test]
fn tracebacks_and_hooks_inside_protected_calls() {
    check_libs(
        r###"collectgarbage("stop") for round = 1, 2 do -- tracebacks and debug info see the frames of pcall and xpcall
local function tb(m) local s = debug.traceback(m, 1) return (s:gsub("\n\t%[C%]: in %?$", "")) end
print(xpcall(function() error("tb") end, tb))
print((select(2, pcall(function() return debug.traceback("here", 1) end)):gsub("\n\t%[C%]: in %?$", "")))
print(pcall(function() local i = debug.getinfo(2, "nS") return i.what, i.name, i.namewhat end))
print(pcall(function() local i = debug.getinfo(1, "nSl") return i.what, i.currentline, i.namewhat end))
-- hooks set inside a protected call
local count = 0
print(pcall(function()
  debug.sethook(function() count = count + 1 end, "", 1)
  local s = 0
  for i = 1, 10 do s = s + i end
  debug.sethook()
  return s
end))
print(count > 0)
local events = {}
print(pcall(function()
  debug.sethook(function(ev) events[#events + 1] = ev end, "r")
  return 7
end))
debug.sethook()
print(table.concat(events, " "))
print(pcall(function()
  debug.sethook(function(ev) end, "c")
  error("hooked")
end))
debug.sethook()
end"###,
        r###"false	stdin:3: tb
stack traceback:
	stdin:2: in function <stdin:2>
	[C]: in global 'error'
	stdin:3: in function <stdin:3>
	[C]: in global 'xpcall'
	stdin:3: in main chunk
here
stack traceback:
	stdin:4: in function <stdin:4>
	[C]: in global 'pcall'
	stdin:4: in main chunk
true	C	pcall	global
true	Lua	6	
true	55
true
true	7
return return return return
false	stdin:26: hooked
false	stdin:3: tb
stack traceback:
	stdin:2: in function <stdin:2>
	[C]: in global 'error'
	stdin:3: in function <stdin:3>
	[C]: in global 'xpcall'
	stdin:3: in main chunk
here
stack traceback:
	stdin:4: in function <stdin:4>
	[C]: in global 'pcall'
	stdin:4: in main chunk
true	C	pcall	global
true	Lua	6	
true	55
true
true	7
return return return return
false	stdin:26: hooked
"###,
    );
}

/// Protected calls inside a hook that turned itself off, so that the rest of the hook runs in the
/// threaded interpreter: an error caught there leaves the hook running as a hook (`allowhook`), so
/// a hook it sets does not fire before it returns.
#[test]
fn protected_calls_inside_a_hook() {
    check_libs(
        r###"collectgarbage("stop")
local log = {}
local function body(x) if x % 2 == 0 then error("e" .. x) end return x end
debug.sethook(function()
  debug.sethook()
  for r = 1, 4 do
    log[#log + 1] = select(2, pcall(body, r))
    log[#log + 1] = select(2, pcall(function(y) error("in hook " .. y) end, r))
  end
  debug.sethook(function() log[#log + 1] = "nested" end, "l")
  local y = 1
  y = y + 1
  debug.sethook()
end, "l")
local z = 1
debug.sethook()
print(table.concat(log, ","))
debug.sethook(function() log[#log + 1] = "after" end, "l")
local w = 2
debug.sethook()
print(log[#log])"###,
        r###"1,stdin:8: in hook 1,stdin:3: e2,stdin:8: in hook 2,3,stdin:8: in hook 3,stdin:3: e4,stdin:8: in hook 4
after
"###,
    );
}

/// A line hook that a protected function sets, and that raises an error: the error of its first
/// call is caught, and the hook stays set, so the next line raises it again outside the call.
#[test]
fn hook_error_after_a_protected_call() {
    check_libs_err(
        r###"print(pcall(function()
  debug.sethook(function() error("from hook") end, "l")
  local x = 1
end))
debug.sethook()
print("done")"###,
        "false\tstdin:2: from hook\n",
        "stdin:2: from hook",
    );
}
