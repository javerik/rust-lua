//! Metamethods that the threaded interpreter runs as frames of its own (#150): arithmetic
//! (`OP_MMBIN`, `OP_MMBINI`, `OP_MMBINK` with a table first), and `__eq`, `__lt` and `__le` of two
//! tables. Their return completes the interrupted instruction (`luaV_finishOp`), the push counts
//! in `n_ccalls` (`C stack overflow` at the same depth), a resume uncounts them, and their
//! errors, tracebacks, hooks, yields and `__close` behave as in `lua5.5`. The other metamethods
//! still take the slow loop and are covered in hot loops here too. Release builds run the frames
//! (CI runs these tests in release, `cargo xtask ci test`); debug builds take the slow loop.
//!
//! Expected strings are what `lua5.5 -` prints for each snippet; the tracebacks drop the last level
//! `lua.c` adds, `[C]: in ?`.

use super::check_libs;

/// Arithmetic, comparisons with true, false and non-boolean results, the second operand's
/// metamethod, tail calls to Lua and Rust functions, errors, yields inside metamethods, and
/// unbounded metamethod recursion (`C stack overflow`).
#[test]
fn metamethods_run_as_frames_in_hot_loops() {
    check_libs(
        r###"local V = {}
V.__index = V
local function new(x) return setmetatable({x = x}, V) end
V.__add = function(a, b) return new(a.x + (type(b) == "table" and b.x or b)) end
V.__sub = function(a, b) return new(a.x - b.x) end
V.__mul = function(a, b) return new(a.x * b) end
V.__eq = function(a, b) return a.x == b.x end
V.__lt = function(a, b) return a.x < b.x end
V.__le = function(a, b) if a.x <= b.x then return 1 end return nil end
V.__div = function(a, b) return math.floor(a.x / b.x) end   -- tail call to a Rust function
V.__mod = function(a, b) return new(a.x % b.x) end           -- tail call to a Lua function
local acc, eqs, lts, les, divs = new(0), 0, 0, 0, 0
for i = 1, 300 do
  local v = new(i)
  acc = acc + v
  acc = acc - new(1)
  acc = acc + 1
  local m = v * 2
  if v == new(i) then eqs = eqs + 1 end
  if v ~= new(i + 1) then eqs = eqs + 1 end
  if v < new(150) then lts = lts + 1 end
  if not (v < new(150)) then lts = lts + 100 end
  if v <= new(100) then les = les + 1 end
  if v >= new(200) then les = les + 1000 end
  divs = divs + v / new(7)
  acc = acc + (v % new(13))
end
print(acc.x, eqs, lts, les, divs)
-- right operand's metamethod, no __eq, different metatables
local W = {__add = function(a, b) return "W" .. tostring(a.x) end}
local w = setmetatable({}, W)
print(pcall(function() return {} + w end))
print(setmetatable({x = 5}, {}) == setmetatable({x = 5}, {}))
local E = {__eq = function() return false end}
local e1, e2 = setmetatable({}, E), setmetatable({}, E)
print(e1 == e2, e1 ~= e2, e1 == e1)
local o = setmetatable({}, {__lt = function(a, b) error("lt failed") end})
print(pcall(function() return o < o end))
print(select(2, pcall(function() return {} < {} end)))
-- yields inside metamethods
local Y = {__add = function(a, b) local r = coroutine.yield("in add") return r end,
           __eq = function(a, b) return coroutine.yield("in eq") end}
local co = coroutine.wrap(function()
  local p, q = setmetatable({}, Y), setmetatable({}, Y)
  local s = 0
  for i = 1, 3 do
    local r = p + q
    if p == q then s = s + r else s = s - r end
  end
  return "done", s
end)
print(co()) print(co(10)) print(co(true)) print(co(20)) print(co(false)) print(co(30)) print(co(true))
-- deep metamethod recursion
local R = {}
R.__add = function(a, b) return a + b end
print(pcall(function() return setmetatable({}, R) + 1 end))"###,
        r###"46945	600	15249	101100	6321
true	Wnil
false
false	true	true
false	stdin:37: lt failed
stdin:39: attempt to compare two table values
in add
in eq
in add
in eq
in add
in eq
done	20
false	stdin:55: C stack overflow
"###,
    );
}

/// Every other metamethod kind inside a loop, errors with tracebacks, call and return hooks,
/// and `__close` inside a metamethod.
#[test]
fn metamethod_kinds_errors_hooks_and_close() {
    check_libs(
        r###"local M = {}
local function new(x) return setmetatable({x = x}, M) end
M.__index = function(t, k) return k == "double" and rawget(t, "x") * 2 or nil end
M.__newindex = function(t, k, v) rawset(t, k, v + 1) end
M.__unm = function(a) return new(-a.x) end
M.__len = function(a) return a.x end
M.__concat = function(a, b) return (type(a) == "table" and a.x or a) .. "|" .. (type(b) == "table" and b.x or b) end
M.__idiv = function(a, b) return new(a.x // (type(b) == "table" and b.x or b)) end
M.__band = function(a, b) return new(a.x & b) end
M.__call = function(self, y) return self.x + y end
local s, str = 0, ""
for i = 1, 200 do
  local v = new(i)
  s = s + v.double + #v + (-v).x + (v // 3).x + (v // new(2)).x + (v & 7).x + v(1)
  v.y = i
  s = s + v.y
  if i % 50 == 0 then str = str .. (v .. i) .. ";" end
end
print(s, str)
-- errors inside metamethods: message and the frames of a traceback
local E = {}
E.__add = function(a, b) error("add failed " .. a.x) end
E.__lt = function(a, b) local z = nil; return z.field end
local function tb(msg)
  local lines = {}
  for l in debug.traceback(msg, 2):gmatch("[^\n]+") do lines[#lines + 1] = l end
  if lines[#lines] == "\t[C]: in ?" then lines[#lines] = nil end -- lua.c's base level
  return table.concat(lines, "\n")
end
for i = 1, 2 do
  print(xpcall(function() local a = setmetatable({x = i}, E) return a + a end, tb))
  print(xpcall(function() local a = setmetatable({x = i}, E) return a < a end, tb))
end
-- hooks see the metamethod calls
local H = {__add = function(a, b) return a.x + b.x end, __eq = function() return true end}
local names = {}
debug.sethook(function(ev)
  local info = debug.getinfo(2, "n")
  if info.namewhat == "metamethod" then names[#names + 1] = ev .. ":" .. info.name end
end, "cr")
local h1, h2 = setmetatable({x = 1}, H), setmetatable({x = 2}, H)
for i = 1, 2 do local r = h1 + h2; local q = (h1 == h2) end
debug.sethook()
print(table.concat(names, " "))
-- __close inside a metamethod and a to-be-closed variable around metamethod calls
local C = {__add = function(a, b)
  local t <close> = setmetatable({}, {__close = function() print("closed in add") end})
  return a.x + b.x
end}
do
  local guard <close> = setmetatable({}, {__close = function() print("guard closed") end})
  local c1 = setmetatable({x = 5}, C)
  print(c1 + c1)
end"###,
        r###"98133	50|50;100|100;150|150;200|200;
false	stdin:22: add failed 1
stack traceback:
	[C]: in global 'error'
	stdin:22: in metamethod 'add'
	stdin:31: in function <stdin:31>
	[C]: in global 'xpcall'
	stdin:31: in main chunk
false	stdin:23: attempt to index a nil value (local 'z')
stack traceback:
	stdin:23: in metamethod 'lt'
	stdin:32: in function <stdin:32>
	[C]: in global 'xpcall'
	stdin:32: in main chunk
false	stdin:22: add failed 2
stack traceback:
	[C]: in global 'error'
	stdin:22: in metamethod 'add'
	stdin:31: in function <stdin:31>
	[C]: in global 'xpcall'
	stdin:31: in main chunk
false	stdin:23: attempt to index a nil value (local 'z')
stack traceback:
	stdin:23: in metamethod 'lt'
	stdin:32: in function <stdin:32>
	[C]: in global 'xpcall'
	stdin:32: in main chunk
call:add return:add call:eq return:eq call:add return:add call:eq return:eq
closed in add
10
guard closed
"###,
    );
}

/// A hook set inside a metamethod frame, a general Rust function inside one, several and
/// vararg results, `>` and `>=`, and a callable table as metamethod.
#[test]
fn metamethod_frames_with_hooks_set_inside_and_odd_returns() {
    check_libs(
        r###"local count = 0
local T = {}
T.__add = function(a, b)
  if a.x == 3 and not debug.gethook() then
    debug.sethook(function() count = count + 1 end, "", 1)
  end
  return tostring(a.x + b.x) .. "!"
end
T.__sub = function(a, b) return a.x - b.x, "ignored" end
T.__mul = function(...) local a, b = ... return select("#", ...) * a.x end
T.__lt = function(a, b) return a.x < b.x end
T.__le = string.len and function(a, b) return a.x <= b.x end
T.__mod = setmetatable({}, {__call = function(_, a, b) return a.x % b.x end})
local out = {}
for i = 1, 6 do
  local a, b = setmetatable({x = i}, T), setmetatable({x = 2}, T)
  out[#out + 1] = (a + b) .. "," .. (a - b) .. "," .. (a * b) .. "," .. tostring(a > b) .. "," .. tostring(a >= b) .. "," .. (a % b)
  if i == 4 then debug.sethook() end
end
print(table.concat(out, " "), count > 0)"###,
        r###"3!,-1,2,false,false,1 4!,0,4,false,true,0 5!,1,6,true,true,1 6!,2,8,true,true,0 7!,3,10,true,true,1 8!,4,12,true,true,0	true
"###,
    );
}

/// The C-call count of metamethod frames: a tail call into a Rust function with a variable
/// argument count returns through the slow loop's `OP_TAILCALL` and still uncounts its frame,
/// 600 yields inside metamethods neither leak nor underflow the count, and unbounded
/// recursion still stops with `C stack overflow`.
#[test]
fn metamethod_frames_keep_the_c_call_count() {
    check_libs(
        r###"local mt = { __add = function(a, b) return setmetatable({ v = a.v + b }, getmetatable(a)) end }
local x = setmetatable({ v = 5 }, mt)
for i = 1, 300 do x = x + i end
print("A", x.v)
local mt2 = { __add = function(a, b) local r = setmetatable({ v = a.v + b }, getmetatable(a)) return r end }
local y = setmetatable({ v = 5 }, mt2)
for i = 1, 300 do y = y + i end
print("B", y.v)
local mt3 = { __add = function(a, b) return setmetatable({ v = a.v + b }, mt) end }
local z = setmetatable({ v = 5 }, mt3)
for i = 1, 300 do z = z + i end
print("C", z.v)
local Y = {__add = function(a, b) coroutine.yield(a.x) return a.x + b end,
           __lt = function(a, b) coroutine.yield(-1) return a.x < b end}
local co = coroutine.wrap(function()
  local p = setmetatable({x = 1}, Y)
  local s = 0
  for i = 1, 300 do
    s = s + (p + i)
    if p < i then s = s + 1 end
  end
  return "sum", s
end)
local n, last = 0, nil
repeat n = n + 1; last = {co()} until last[1] == "sum"
print(n, last[1], last[2])
print(pcall(function() local R = {} R.__add = function(a, b) return a + b end return setmetatable({}, R) + 1 end))"###,
        r###"A	45155
B	45155
C	45155
601	sum	45749
false	stdin:27: C stack overflow
"###,
    );
}
