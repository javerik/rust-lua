//! Depth tests (#39): the limits of the reference end recursion as Lua
//! errors, and nothing the VM does for them overflows the Rust stack.
//!
//! Each test runs on a thread with a 2 MiB stack ([`on_small_stack`]),
//! which the C-call limit (`LUAI_MAXCCALLS`) must keep the VM within, also
//! in a debug build: Lua calls and tail calls do not use the Rust stack,
//! the Lua stack ends at `LUAI_MAXSTACK` (`stack overflow`), and
//! metamethods, `pcall` and handlers that re-enter the VM end in `C stack
//! overflow`. The expected output is that of `lua5.5 -` (see
//! [`check_cli`]).

use super::errors::{check_cli, check_cli_with, on_small_stack};
/// A million tail calls, Lua to Lua, through `__call` and in a vararg
/// function, run in constant Lua and Rust stack.
#[test]
fn tail_calls() {
    on_small_stack(|| {
        check_cli(
            r###"local function loop (n) if n == 0 then return "done" end return loop(n - 1) end
print(loop(1000000))
local obj = setmetatable({}, {__call = function (self, n) if n == 0 then return "call" end return self(n - 1) end})
print(obj(1000000))
local function va (n, ...) if n == 0 then return ... end return va(n - 1, ...) end
print(va(1000000, "a", "b"))"###,
            "done\ncall\na\tb\n",
            None,
        );
    });
}

/// Deep non-tail recursion ends in `stack overflow` at the same depth as
/// the reference (`LUAI_MAXSTACK`), and can overflow again after `pcall`.
#[test]
fn lua_recursion() {
    on_small_stack(|| {
        check_cli(
            r###"local depth = 0
local function rec () depth = depth + 1 return 1 + rec() end
print(pcall(rec))
print(depth)
depth = 0
print(pcall(rec))
local t = setmetatable({}, {__index = function (t, k) return t[k] end})
print(pcall(function () return t.x end))
local function sum (n) if n == 0 then return 0 end return n + sum(n - 1) end
print(sum(150000))"###,
            "false\tstdin:2: stack overflow\n999986\nfalse\tstdin:2: stack overflow\nfalse\tstdin:7: C stack overflow\n11250075000\n",
            None,
        );
    });
}

/// Nested `pcall`, `xpcall` and failing message handlers end in `C stack
/// overflow` and `error in error handling`.
#[test]
fn pcall_nesting() {
    on_small_stack(|| {
        check_cli(
            r###"local n = 0
local function nest () n = n + 1 return pcall(nest) end
local r = {nest()}
print(n, #r, r[#r])
n = 0
local function xnest () n = n + 1 return xpcall(xnest, function (m) return m end) end
r = {xnest()}
print(n, #r, r[#r])
print(xpcall(error, error))
local function h (m) error(m) end
print(xpcall(function () error("x") end, h))"###,
            "198\t199\tC stack overflow\n198\t199\tC stack overflow\nfalse\terror in error handling\nfalse\terror in error handling\n",
            None,
        );
    });
}

/// Metamethods that re-enter themselves end in `C stack overflow`;
/// `__call` is a Lua call and ends in `stack overflow`.
#[test]
fn metamethod_nesting() {
    on_small_stack(|| {
        check_cli(
            r###"local mt = {}
mt.__add = function (a, b) return a + b end
mt.__concat = function (a, b) return a .. b end
mt.__lt = function (a, b) return a < b end
mt.__le = function (a, b) return a <= b end
mt.__eq = function (a, b) return a == b end
mt.__unm = function (a) return -a end
mt.__len = function (a) return #a end
mt.__newindex = function (t, k, v) t[k] = v end
mt.__call = function (self) return (self()) end
local a, b = setmetatable({}, mt), setmetatable({}, mt)
print(pcall(function () return a + b end))
print(pcall(function () return a .. b end))
print(pcall(function () return a < b end))
print(pcall(function () return a <= b end))
print(pcall(function () return a == b end))
print(pcall(function () return -a end))
print(pcall(function () return #a end))
print(pcall(function () a.x = 1 end))
print(pcall(function () return a() end))
local it = setmetatable({}, {__call = function (self) for _ in self do end end})
print(pcall(function () for _ in it do end end))"###,
            "false\tstdin:2: C stack overflow\nfalse\tstdin:3: C stack overflow\nfalse\tstdin:4: C stack overflow\nfalse\tstdin:5: C stack overflow\nfalse\tstdin:6: C stack overflow\nfalse\tstdin:7: C stack overflow\nfalse\tstdin:8: C stack overflow\nfalse\tstdin:9: C stack overflow\nfalse\tstdin:10: stack overflow\nfalse\tstdin:21: C stack overflow\n",
            None,
        );
    });
}

/// Long `__index` and `__newindex` chains of tables, at the limit of 2000
/// metatable lookups (`MAXTAGLOOP`).
#[test]
fn index_chains() {
    on_small_stack(|| {
        check_cli(
            r###"-- a chain of 2001 tables, each with the previous one as its __index and __newindex
local base = {}
local below, top = nil, base
for i = 1, 2001 do
  below, top = top, setmetatable({}, {__index = top, __newindex = top})
end
base.x = "found"
print(below.x)   -- 2000 lookups
print(pcall(function () return below.missing end))   -- 2001 lookups
print(pcall(function () return top.x end))
base.y = "old"
below.y = "set"   -- 2000 lookups, to an existing field
print(base.y)
print(pcall(function () top.y = 1 end))
local loop = {}
setmetatable(loop, {__index = loop, __newindex = loop})
print(pcall(function () return loop.z end))
print(pcall(function () loop.z = 1 end))"###,
            "found\nfalse\tstdin:9: '__index' chain too long; possible loop\nfalse\tstdin:10: '__index' chain too long; possible loop\nset\nfalse\tstdin:14: '__newindex' chain too long; possible loop\nfalse\tstdin:17: '__index' chain too long; possible loop\nfalse\tstdin:18: '__newindex' chain too long; possible loop\n",
            None,
        );
    });
}

/// Nested resumes count as C calls, like in the reference: a chain of
/// coroutines that resume each other ends in `C stack overflow` at the
/// same depth, and so does a chain of `wrap` functions, whose message
/// collects the position of every level.
#[test]
fn nested_resumes() {
    on_small_stack(|| {
        let expected = alloc::format!(
            "false\tC stack overflow\n197\nbottom\nfalse\t{}C stack overflow\n",
            "stdin:5: ".repeat(197)
        );
        check_cli(
            r###"local depth = 0
local function nest () depth = depth + 1 local ok, e = coroutine.resume(coroutine.create(nest)) if not ok then error(e, 0) end end
print(pcall(nest))
print(depth)
local function wnest (n) if n == 0 then return "bottom" end return coroutine.wrap(wnest)(n - 1) end
print(wnest(150))
print(pcall(wnest, 250))"###,
            &expected,
            None,
        );
    });
}

/// With call, return, line and count hooks set, re-entry through
/// metamethods, `pcall` and resumes still ends in `C stack overflow`
/// within the stack: a hook is one more counted call on top.
#[test]
fn nesting_with_hooks() {
    on_small_stack(|| {
        check_cli(
            r###"local n = 0
debug.sethook(function(ev, line) n = n + 1 end, "crl", 1)
local t = setmetatable({}, {__index = function (t, k) return t[k] end})
print(pcall(function () return t.x end))
local function nest () return pcall(nest) end
local r = {nest()}
print(#r, r[#r])
local function res () local c = coroutine.create(res) return coroutine.resume(c) end
r = {res()}
print(#r, r[#r])
debug.sethook()
print(n > 1000)"###,
            "false\tstdin:3: C stack overflow\n198\tstdin:5: C stack overflow\n199\tC stack overflow\ntrue\n",
            None,
        );
    });
}

/// The deepest patterns (#47): the matcher's own depth counter
/// (`MAXCCALLS`, 200) ends them in `pattern too complex` at the same depth
/// as the reference, also at the top of a chain of `gsub` replacement
/// functions that ends in `C stack overflow`.
#[test]
fn deep_patterns() {
    on_small_stack(|| {
        check_cli_with(
            r###"local subject = string.rep("a", 200)
print(string.find(subject, string.rep("a?", 199)))
print(pcall(string.find, subject, string.rep("a?", 200)))
print(#string.match(subject, string.rep("a*", 199) .. "$"))
print(pcall(string.match, subject, string.rep("a-", 200) .. "$"))
print(pcall(string.match, subject, string.rep("(a?)", 33)))
local deep = string.rep("a?", 199)
local depth = 0
local function nest (c) depth = depth + 1 assert(string.find(subject, deep)) return (string.gsub(c, ".", nest)) end
print(pcall(nest, "a"))
print(depth)"###,
            "1\t199\nfalse\tpattern too complex\n200\nfalse\tpattern too complex\nfalse\ttoo many captures\nfalse\tC stack overflow\n197\n",
            None,
            |state| state.open_string(),
        );
    });
}

/// `os.time` re-enters the VM through `__index` and `__newindex` of its
/// date table (#13); recursion through them ends in `C stack overflow`.
#[cfg(feature = "std")]
#[test]
fn date_table_metamethods() {
    on_small_stack(|| {
        check_cli_with(
            r###"local t = setmetatable({}, {__index = function(t, k) return os.time(t) end})
print(pcall(os.time, t))
local w = setmetatable({year = 2000, month = 1, day = 1}, {__newindex = function(t, k, v) os.time(t) end})
print(pcall(os.time, w))"###,
            "false\tC stack overflow\nfalse\tC stack overflow\n",
            None,
            |state| state.open_os(),
        );
    });
}

/// Threaded-VM cold slow paths (`op_setupval_slow`, `op_gettable_slow`) must
/// tail-dispatch in constant native stack (#128).
///
/// Each loop runs 100 000 iterations on a 2 MiB thread: any non-tail
/// `dispatch` leaks ~80–140 bytes per iteration (~8–14 MiB total) and aborts
/// in release builds.
#[test]
fn hot_loop_slow_paths() {
    on_small_stack(|| {
        check_cli(
            r###"local s = 0
local function f1() for i = 1, 100000 do s = i end end
f1()
print("for", s)

s = 0
local function f2() for i = 1, 100000 do s = s + i end end
f2()
print("sum", s)

s = 0
local function f3() local i = 1 while i <= 100000 do s = i i = i + 1 end end
f3()
print("while", s)

s = 0
local function f4() local i = 1 repeat s = i i = i + 1 until i > 100000 end
f4()
print("repeat", s)

s = 0
local ok = pcall(function() for i = 1, 100000 do s = i end end)
print("pcall", ok, s)

local f5
do
  local closed = {}
  local val = {}
  f5 = function() for i = 1, 100000 do closed = val end return closed == val end
end
print("closed", f5())

local u1, u2, u3 = 1, 2, 0
local function f6()
  local _ = u1 + u2
  for i = 1, 100000 do u3 = i end
end
f6()
print("uv3", u3)

local setter
local co = coroutine.create(function()
  local x = 0
  setter = function() for i = 1, 100000 do x = i end end
  coroutine.yield()
  return x
end)
assert(coroutine.resume(co))
setter()
local cok, cval = coroutine.resume(co)
print("coro", cok, cval)

local join = debug.upvaluejoin
local function sameframe()
  local cur = 0
  local function f()
    local y = 0
    local function h() return y end
    join(f, 3, h, 1)
    for i = 1, 100000 do cur = i end
    return y
  end
  return f()
end
print("sameframe", sameframe())

local tbl = { k = 3 }
local key = "k"
local miss = "missing"
local total = 0
for i = 1, 100000 do
  total = total + tbl[key]
  local _ = tbl[miss]
end
print("gettable", total)"###,
            "for\t100000\nsum\t5000050000\nwhile\t100000\nrepeat\t100000\npcall\ttrue\t100000\nclosed\ttrue\nuv3\t100000\ncoro\ttrue\t100000\nsameframe\t100000\ngettable\t300000\n",
            None,
        );
    });
}
