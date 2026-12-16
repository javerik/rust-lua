//! Differential tests of the debug library (#15) against `lua5.5`: every
//! function of manual §6.10, hooks (call, return, tail call, line and count
//! events, inside coroutines, errors in hooks), the frames of other
//! threads, and the interrupt flag of the embedding API.
//!
//! The interrupt tests are not differential: `lua5.5` is interrupted by a
//! signal, which a test cannot time. Their expected messages follow
//! `lstop` of `lua.c` (`luaL_error(L, "interrupted!")` from a hook, so the
//! position is that of the interrupted function's caller), as checked by
//! hand with `lua5.5` and SIGINT.
//!
//! The snippets run with the string and debug libraries open, in every
//! collector mode. They print no addresses, so the expected output is the
//! one of `printf '%s' "$SRC" | lua5.5 -`, except for the last level of
//! tracebacks: `lua.c` runs the chunk from its C function `pmain`, which
//! adds `[C]: in ?`, where the harness calls it from the base frame.

use alloc::string::String;
use alloc::vec::Vec;

use core::sync::atomic::Ordering;

use super::check_with_setup;
use crate::value::Value;
use crate::vm::{Input, LuaError, Output, State, WarnOutput};

/// Opens the libraries the snippets use besides the default ones.
fn setup(state: &mut State) {
    state.open_string();
    state.open_debug();
}

/// Runs `src` with the debug library in every collector mode: it prints
/// `output` and then fails with `error`, if one is given.
#[track_caller]
fn check_dblib(src: &str, output: &str, error: Option<&str>) {
    check_with_setup(src, setup, output, error);
}

/// The library has every function of §6.10 and is in `package.loaded`.
#[test]
fn the_library_table() {
    check_dblib(
        r#"local names = {}
for k, v in pairs(debug) do names[#names + 1] = k .. ":" .. type(v) end
local n = 0
for _ in pairs(debug) do n = n + 1 end
print(n, package.loaded.debug == debug)
for _, k in ipairs({"debug", "gethook", "getinfo", "getlocal", "getmetatable", "getregistry",
  "getupvalue", "getuservalue", "sethook", "setlocal", "setmetatable", "setupvalue",
  "setuservalue", "traceback", "upvalueid", "upvaluejoin"}) do
  print(k, type(debug[k]))
end"#,
        concat!(
            "16\ttrue\n",
            "debug\tfunction\n",
            "gethook\tfunction\n",
            "getinfo\tfunction\n",
            "getlocal\tfunction\n",
            "getmetatable\tfunction\n",
            "getregistry\tfunction\n",
            "getupvalue\tfunction\n",
            "getuservalue\tfunction\n",
            "sethook\tfunction\n",
            "setlocal\tfunction\n",
            "setmetatable\tfunction\n",
            "setupvalue\tfunction\n",
            "setuservalue\tfunction\n",
            "traceback\tfunction\n",
            "upvalueid\tfunction\n",
            "upvaluejoin\tfunction\n",
        ),
        None,
    );
}

/// `getinfo` of a function value: the `S`, `u`, `t`, `n`, `r` and `f` fields.
#[test]
fn getinfo_of_a_lua_function() {
    check_dblib(
        r#"local function f(a, b, c)
  local x = 1
  return x
end
local t = debug.getinfo(f)
print(t.source, t.short_src, t.linedefined, t.lastlinedefined, t.what)
print(t.currentline, t.nups, t.nparams, t.isvararg)
print(t.name, t.namewhat, t.istailcall, t.extraargs, t.ftransfer, t.ntransfer)
print(t.func == f, t.activelines)
local v = debug.getinfo(function(...) end, "u")
print(v.nups, v.nparams, v.isvararg)"#,
        concat!(
            "=stdin\tstdin\t1\t4\tLua\n",
            "-1\t0\t3\tfalse\n",
            "nil\t\tfalse\t0\t0\t0\n",
            "true\tnil\n",
            "0\t0\ttrue\n",
        ),
        None,
    );
}

/// `getinfo` of a Rust function is that of a C function.
#[test]
fn getinfo_of_a_rust_function() {
    check_dblib(
        r#"local t = debug.getinfo(print)
print(t.source, t.short_src, t.linedefined, t.lastlinedefined, t.what)
print(t.currentline, t.nups, t.nparams, t.isvararg, t.func == print)
print(t.name, t.namewhat, t.activelines)
print(debug.getinfo(print, "L").activelines)"#,
        concat!(
            "=[C]\t[C]\t-1\t-1\tC\n",
            "-1\t0\t0\ttrue\ttrue\n",
            "nil\t\tnil\n",
            "nil\n",
        ),
        None,
    );
}

/// `getinfo` of stack levels: current lines, names, tail calls and the main chunk.
#[test]
fn getinfo_of_levels() {
    check_dblib(
        r#"local function g()
  local t = debug.getinfo(1)
  print(t.currentline, t.name, t.namewhat, t.what, t.istailcall)
  t = debug.getinfo(2, "nSl")
  print(t.currentline, t.name, t.namewhat, t.what, t.short_src)
  t = debug.getinfo(0, "n")
  print(t.name, t.namewhat)
  return debug.getinfo(1, "t").istailcall
end
local function h() return g() end
print(g())
print(h())
local m = debug.getinfo(1, "S")
print(m.what, m.linedefined, m.source)
print(debug.getinfo(100), debug.getinfo(-1))
local obj = {}
function obj.method(self) return debug.getinfo(1, "n") end
local mt = obj:method()
print(mt.name, mt.namewhat)
local field = obj.method(obj)
print(field.name, field.namewhat)
glob = function() return debug.getinfo(1, "n") end
local gi = glob()
print(gi.name, gi.namewhat)"#,
        concat!(
            "2\tg\tlocal\tLua\tfalse\n",
            "11\tnil\t\tmain\tstdin\n",
            "getinfo\tfield\n",
            "false\n",
            "2\tnil\t\tLua\ttrue\n",
            "12\tnil\t\tmain\tstdin\n",
            "getinfo\tfield\n",
            "true\n",
            "main\t0\t=stdin\n",
            "nil\tnil\n",
            "method\tmethod\n",
            "method\tfield\n",
            "glob\tglobal\n",
        ),
        None,
    );
}

/// The `L` option lists the lines with code, without a vararg function's `OP_VARARGPREP`.
#[test]
fn getinfo_active_lines() {
    check_dblib(
        r#"local function f(a)
  local b = a

  return b
end
local lines = debug.getinfo(f, "L").activelines
local keys = {}
for k in pairs(lines) do keys[#keys + 1] = k end
table_sort = function(t) for i = 1, #t do for j = i + 1, #t do if t[j] < t[i] then t[i], t[j] = t[j], t[i] end end end end
table_sort(keys)
for _, k in ipairs(keys) do print(k, lines[k]) end
local function v(...)
  return ...
end
keys = {}
for k in pairs(debug.getinfo(v, "L").activelines) do keys[#keys + 1] = k end
table_sort(keys)
for _, k in ipairs(keys) do print("v", k) end"#,
        concat!("2\ttrue\n", "4\ttrue\n", "5\ttrue\n", "v\t13\n", "v\t14\n",),
        None,
    );
}

/// The `t` option counts the arguments `__call` metamethods added.
#[test]
fn getinfo_extra_args_of_call_metamethods() {
    check_dblib(
        r##"local c = setmetatable({}, {__call = function(...)
  local t = debug.getinfo(1, "t")
  return t.extraargs, select("#", ...)
end})
print(c(1, 2))
local cc = setmetatable({}, {__call = c})
print(cc(1))"##,
        concat!("1\t3\n", "2\t3\n",),
        None,
    );
}

/// Invalid options, `>` and the argument errors.
#[test]
fn getinfo_options() {
    check_dblib(
        r#"print(pcall(debug.getinfo, print, ">S"))
print(pcall(debug.getinfo, print, "X"))
print(pcall(debug.getinfo, 1, "Sx"))
print(pcall(debug.getinfo))
print(pcall(debug.getinfo, "a"))
print(pcall(debug.getinfo, {}))
local t = debug.getinfo(print, "")
print(next(t))
t = debug.getinfo(1, "l")
print(t.currentline, t.source)"#,
        concat!(
            "false\tbad argument #2 to 'debug.getinfo' (invalid option '>')\n",
            "false\tbad argument #2 to 'debug.getinfo' (invalid option)\n",
            "false\tbad argument #2 to 'debug.getinfo' (invalid option)\n",
            "false\tbad argument #1 to 'debug.getinfo' (number expected, got no value)\n",
            "false\tbad argument #1 to 'debug.getinfo' (number expected, got string)\n",
            "false\tbad argument #1 to 'debug.getinfo' (number expected, got table)\n",
            "nil\n",
            "9\tnil\n",
        ),
        None,
    );
}

/// `getinfo`, `getlocal` and `traceback` of a suspended coroutine.
#[test]
fn getinfo_of_another_thread() {
    check_dblib(
        r#"local co = coroutine.create(function(x)
  local y = x + 1
  coroutine.yield(y)
  return y
end)
print(coroutine.resume(co, 10))
local t = debug.getinfo(co, 0)
print(t.what, t.currentline, t.short_src, t.name)
t = debug.getinfo(co, 1, "Sl")
print(t.what, t.currentline, t.linedefined)
print(debug.getinfo(co, 2))
print(debug.getlocal(co, 1, 1))
print(debug.getlocal(co, 1, 2))
print(debug.getlocal(co, 1, 3))
print(debug.setlocal(co, 1, 2, 100))
print(coroutine.resume(co))
print(debug.traceback(co))
print(debug.traceback(co, "msg"))
print(debug.traceback(co, nil, 1))
print(pcall(debug.getlocal, co, 5, 1))"#,
        concat!(
            "true\t11\n",
            "C\t-1\t[C]\tyield\n",
            "Lua\t3\t1\n",
            "nil\n",
            "x\t10\n",
            "y\t11\n",
            "nil\n",
            "y\n",
            "true\t100\n",
            "stack traceback:\n",
            "msg\n",
            "stack traceback:\n",
            "stack traceback:\n",
            "false\tbad argument #2 to 'debug.getlocal' (level out of range)\n",
        ),
        None,
    );
}

/// A coroutine that died of an error keeps its frames for `traceback`.
#[test]
fn traceback_of_a_dead_coroutine() {
    check_dblib(
        r#"local co = coroutine.create(function()
  local function inner() error("boom") end
  inner()
end)
print(coroutine.resume(co))
print(debug.traceback(co))
print(debug.traceback(co, "dead", 1))
print(debug.getinfo(co, 0, "Sl").currentline)
coroutine.close(co)
print(debug.traceback(co))"#,
        concat!(
            "false\tstdin:2: boom\n",
            "stack traceback:\n",
            "\t[C]: in global 'error'\n",
            "\tstdin:2: in local 'inner'\n",
            "\tstdin:3: in function <stdin:1>\n",
            "dead\n",
            "stack traceback:\n",
            "\tstdin:2: in local 'inner'\n",
            "\tstdin:3: in function <stdin:1>\n",
            "-1\n",
            "stack traceback:\n",
        ),
        None,
    );
}

/// `traceback` messages: numbers, `nil`, other values, levels and `\0`.
#[test]
fn traceback_arguments() {
    check_dblib(
        r#"print(debug.traceback(12))
print(debug.traceback(nil))
local t = {}
print(debug.traceback(t) == t, debug.traceback(true))
print(debug.traceback("a\0b"))
print(debug.traceback("lvl", -1))
print(debug.traceback("lvl", 0))
local function f() return debug.traceback("in f", 1) end
print(f())"#,
        concat!(
            "12\n",
            "stack traceback:\n",
            "\tstdin:1: in main chunk\n",
            "stack traceback:\n",
            "\tstdin:2: in main chunk\n",
            "true\ttrue\n",
            "a\n",
            "stack traceback:\n",
            "\tstdin:5: in main chunk\n",
            "lvl\n",
            "stack traceback:\n",
            "lvl\n",
            "stack traceback:\n",
            "\t[C]: in field 'traceback'\n",
            "\tstdin:7: in main chunk\n",
            "in f\n",
            "stack traceback:\n",
            "\tstdin:8: in local 'f'\n",
            "\tstdin:9: in main chunk\n",
        ),
        None,
    );
}

/// Locals, temporaries, parameters of a function value and the level errors.
#[test]
fn getlocal_and_setlocal() {
    check_dblib(
        r#"local function f(a, b)
  local c = a + b
  do local d = 4 end
  print(debug.getlocal(1, 1))
  print(debug.getlocal(1, 2))
  print(debug.getlocal(1, 3))
  print((debug.getlocal(1, 4)))
  print(debug.setlocal(1, 3, 30), c)
  print(debug.setlocal(1, 10, 0))
  local name, value = debug.getlocal(2, 1)
  print(name, type(value))
  return c
end
local main = 5
print(f(1, 2))
print(debug.getlocal(f, 1), debug.getlocal(f, 2), debug.getlocal(f, 3))
print(debug.getlocal(print, 1))
print(pcall(debug.getlocal, 50, 1))
print(pcall(debug.setlocal, 50, 1, 1))
print(pcall(debug.setlocal, 1, 1))
print(pcall(debug.getlocal, 1))
print(debug.getlocal(0, 1))
print(debug.getlocal(0, 2))
print(debug.getlocal(0, 3))"#,
        concat!(
            "a\t1\n",
            "b\t2\n",
            "c\t3\n",
            "(temporary)\n",
            "c\t30\n",
            "nil\n",
            "f\tfunction\n",
            "30\n",
            "a\tb\tnil\n",
            "nil\n",
            "false\tbad argument #1 to 'debug.getlocal' (level out of range)\n",
            "false\tbad argument #1 to 'debug.setlocal' (level out of range)\n",
            "false\tbad argument #3 to 'debug.setlocal' (value expected)\n",
            "false\tbad argument #2 to 'debug.getlocal' (number expected, got no value)\n",
            "(C temporary)\t0\n",
            "(C temporary)\t2\n",
            "nil\n",
        ),
        None,
    );
}

/// Negative indices are the varargs of a function with hidden varargs.
#[test]
fn getlocal_of_varargs() {
    check_dblib(
        r#"local function f(a, ...)
  print(debug.getlocal(1, -1))
  print(debug.getlocal(1, -2))
  print(debug.getlocal(1, -3))
  print(debug.setlocal(1, -2, "new"))
  return ...
end
print(f(1, "x", "y"))
local function g(...)
  local t = {...}
  print(debug.getlocal(1, -1))
end
g(1)
local function h(...t)
  print(debug.getlocal(1, -1))
  print(debug.getlocal(1, 1))
end
h(1, 2)"#,
        concat!(
            "(vararg)\tx\n",
            "(vararg)\ty\n",
            "nil\n",
            "(vararg)\n",
            "x\tnew\n",
            "(vararg)\t1\n",
            "(vararg)\t1\n",
            "t\tnil\n",
        ),
        None,
    );
}

/// Slots in use without a name are temporaries.
#[test]
fn getlocal_temporaries() {
    check_dblib(
        r#"local function f(...)
  local x = 1
  print(debug.getlocal(1, 2))
end
f()
print(select(2, pcall(function()
  local a = 1
  return (debug.getlocal(1, 2))
end)))
print(pcall(function(...) return debug.getlocal(2, 1) end))
print(pcall(function(...) return type(select(2, debug.getlocal(2, 2))) end))
print(pcall(function(...) return debug.getlocal(2, 3) end))"#,
        concat!(
            "x\t1\n",
            "nil\n",
            "true\t(C temporary)\ttrue\n",
            "true\tfunction\n",
            "true\tnil\n",
        ),
        None,
    );
}

/// `getupvalue`, `setupvalue`, `upvalueid` and `upvaluejoin`.
#[test]
fn upvalues() {
    check_dblib(
        r#"local a, b = 1, 2
local function f() return a + b end
local function g() return b end
print(debug.getupvalue(f, 1))
print(debug.getupvalue(f, 2))
print(debug.getupvalue(f, 3))
print(debug.getupvalue(f, 0))
print(debug.setupvalue(f, 1, 10), a, f())
print(debug.setupvalue(f, 5, 10))
print(debug.upvalueid(f, 2) == debug.upvalueid(g, 1))
print(debug.upvalueid(f, 1) == debug.upvalueid(g, 1))
print(type(debug.upvalueid(f, 1)), debug.upvalueid(f, 3), debug.upvalueid(print, 1))
debug.upvaluejoin(f, 1, g, 1)
print(f(), debug.upvalueid(f, 1) == debug.upvalueid(g, 1))
b = 5
print(f())
print(pcall(debug.upvaluejoin, f, 3, g, 1))
print(pcall(debug.upvaluejoin, f, 1, g, 2))
print(pcall(debug.upvaluejoin, print, 1, g, 1))
print(pcall(debug.getupvalue, 1, 1))
print(pcall(debug.getupvalue, f))
print(pcall(debug.setupvalue, f, 1))
print(pcall(debug.upvalueid, f))
local t = {}
t[debug.upvalueid(g, 1)] = "id"
print(t[debug.upvalueid(f, 1)])
local uname, uvalue = debug.getupvalue(load("return x"), 1)
print(uname, uvalue == _G)"#,
        concat!(
            "a\t1\n",
            "b\t2\n",
            "\n",
            "\n",
            "a\t10\t12\n",
            "\n",
            "true\n",
            "false\n",
            "userdata\tnil\tnil\n",
            "4\ttrue\n",
            "10\n",
            "false\tbad argument #2 to 'debug.upvaluejoin' (invalid upvalue index)\n",
            "false\tbad argument #4 to 'debug.upvaluejoin' (invalid upvalue index)\n",
            "false\tbad argument #2 to 'debug.upvaluejoin' (invalid upvalue index)\n",
            "false\tbad argument #1 to 'debug.getupvalue' (function expected, got number)\n",
            "false\tbad argument #2 to 'debug.getupvalue' (number expected, got no value)\n",
            "false\tbad argument #3 to 'debug.setupvalue' (value expected)\n",
            "false\tbad argument #2 to 'debug.upvalueid' (number expected, got no value)\n",
            "id\n",
            "_ENV\ttrue\n",
        ),
        None,
    );
}

/// Rust functions with upvalues have unnamed ones.
#[test]
fn upvalues_of_rust_functions() {
    check_dblib(
        r#"local w = coroutine.wrap(function() end)
print(debug.getupvalue(w, 1) == "", type(select(2, debug.getupvalue(w, 1))))
print(debug.getupvalue(w, 2))
print(type(debug.upvalueid(w, 1)), debug.upvalueid(w, 1) == debug.upvalueid(w, 1))
print(debug.getinfo(w, "u").nups)"#,
        concat!("true\tthread\n", "\n", "userdata\ttrue\n", "1\n",),
        None,
    );
}

/// `getmetatable` ignores `__metatable`; `setmetatable` works for every type.
#[test]
fn metatables() {
    check_dblib(
        r#"local t = setmetatable({}, {__metatable = "locked"})
print(getmetatable(t), type(debug.getmetatable(t)))
print(debug.getmetatable(1), debug.getmetatable(nil))
print(pcall(debug.getmetatable))
local mt = {__index = function(_, k) return k .. "!" end}
print(debug.setmetatable(10, mt) == 10)
print((5).hello, (2.5).x)
print(debug.getmetatable(1) == mt)
debug.setmetatable(10, nil)
print(debug.getmetatable(1))
debug.setmetatable(nil, {__index = function() return "nilidx" end})
print((nil).x)
debug.setmetatable(nil, nil)
debug.setmetatable(print, {__index = {name = "fn"}})
print(print.name, (function() end).name)
debug.setmetatable(print, nil)
debug.setmetatable(true, {__len = function() return 42 end})
print(#true)
debug.setmetatable(true, nil)
local x = {}
print(debug.setmetatable(x, {__name = "X"}) == x, debug.getmetatable(x).__name)
debug.setmetatable(t, nil)
print(getmetatable(t))
print(pcall(debug.setmetatable, 1, 2))
print(pcall(debug.setmetatable, 1))
local co = coroutine.create(print)
debug.setmetatable(co, {__index = {kind = "thread"}})
print(co.kind)
debug.setmetatable(co, nil)"#,
        concat!(
            "locked\ttable\n",
            "nil\tnil\n",
            "false\tbad argument #1 to 'debug.getmetatable' (value expected)\n",
            "true\n",
            "hello!\tx!\n",
            "true\n",
            "nil\n",
            "nilidx\n",
            "fn\tfn\n",
            "42\n",
            "true\tX\n",
            "nil\n",
            "false\tbad argument #2 to 'debug.setmetatable' (nil or table expected, got number)\n",
            "false\tbad argument #2 to 'debug.setmetatable' (nil or table expected, got no value)\n",
            "thread\n",
        ),
        None,
    );
}

/// `debug.setmetatable` registers `__gc`, as `setmetatable` does.
#[test]
fn setmetatable_registers_a_finalizer() {
    check_dblib(
        r#"local log = {}
do
  local t = {}
  debug.setmetatable(t, {__gc = function() log[#log + 1] = "gc" end})
end
collectgarbage()
print(log[1])"#,
        "gc\n",
        None,
    );
}

/// `getregistry` is the registry with the globals and loaded modules.
#[test]
fn registry() {
    check_dblib(
        r#"local r = debug.getregistry()
print(type(r), r[2] == _G, type(r[1]), r._LOADED == package.loaded)
debug.sethook(function() end, "l")
debug.sethook()
print(type(r._HOOKKEY), getmetatable(r._HOOKKEY) == r._HOOKKEY, r._HOOKKEY.__mode)"#,
        concat!("table\ttrue\tboolean\ttrue\n", "table\ttrue\tk\n",),
        None,
    );
}

/// The user value functions with other values than userdata.
#[test]
fn uservalues_of_non_userdata() {
    check_dblib(
        r#"print(debug.getuservalue(1))
print(debug.getuservalue({}, 2))
local id = debug.upvalueid(function() return print end, 1)
print(debug.getuservalue(id))
print(type(id))
print(pcall(debug.getuservalue, 1, "x"))
print(pcall(debug.setuservalue, {}, 1))
print(pcall(debug.setuservalue, 1))
print(pcall(debug.setuservalue, id))
print(pcall(debug.setuservalue))"#,
        concat!(
            "nil\n",
            "nil\n",
            "nil\n",
            "userdata\n",
            "false\tbad argument #2 to 'debug.getuservalue' (number expected, got string)\n",
            "false\tbad argument #1 to 'debug.setuservalue' (userdata expected, got table)\n",
            "false\tbad argument #1 to 'debug.setuservalue' (userdata expected, got number)\n",
            "false\tbad argument #1 to 'debug.setuservalue' (userdata expected, got light userdata)\n",
            "false\tbad argument #1 to 'debug.setuservalue' (userdata expected, got no value)\n",
        ),
        None,
    );
}

/// Call, return and tail call events, with names and transferred values.
#[test]
fn call_and_return_hooks() {
    check_dblib(
        r##"local log = {}
local function hook(ev, line)
  local t = debug.getinfo(2, "nSr")
  log[#log + 1] = ev .. " " .. tostring(line) .. " " .. tostring(t.name) .. " " .. t.what .. " " .. t.ftransfer .. " " .. t.ntransfer
end
local function f(a, b) return a end
local function g(x) return f(x, 2) end
debug.sethook(hook, "cr")
g(1)
local s = select("#", 1, 2)
debug.sethook()
for _, l in ipairs(log) do print(l) end"##,
        concat!(
            "return nil sethook C 4 0\n",
            "call nil g Lua 1 1\n",
            "tail call nil nil Lua 1 2\n",
            "return nil nil Lua 1 1\n",
            "call nil select C 1 3\n",
            "return nil select C 4 1\n",
            "call nil sethook C 1 0\n",
        ),
        None,
    );
}

/// Line events: a new line, a jump back in a loop, and `oldpc` after calls.
#[test]
fn line_hooks() {
    check_dblib(
        r#"local lines = {}
local function hook(ev, line) lines[#lines + 1] = line end
local function f(x)
  local y = x
  return y
end
debug.sethook(hook, "l")
local a = 1
for i = 1, 2 do
  a = a + i
end
f(a); f(a)
local b = a
debug.sethook()
local out = ""
for _, l in ipairs(lines) do out = out .. l .. " " end
print(out)"#,
        "8 9 10 9 10 9 12 4 5 4 5 13 14 \n",
        None,
    );
}

/// The call event of a vararg function comes at `OP_VARARGPREP`; the next line counts as new.
#[test]
fn line_hooks_of_a_vararg_function() {
    check_dblib(
        r##"local log = {}
local function hook(ev, line) log[#log + 1] = ev .. ":" .. tostring(line) end
local function v(...)
  local n = select("#", ...)
  return n
end
debug.sethook(hook, "crl")
v(1, 2)
debug.sethook()
for i = 1, #log do print(log[i]) end"##,
        concat!(
            "return:nil\n",
            "line:8\n",
            "call:nil\n",
            "line:4\n",
            "call:nil\n",
            "return:nil\n",
            "line:5\n",
            "return:nil\n",
            "line:9\n",
            "call:nil\n",
        ),
        None,
    );
}

/// Count events every `count` instructions, and `gethook`.
#[test]
fn count_hooks() {
    check_dblib(
        r#"local n = 0
local counter = function(ev, line) n = n + 1 end
debug.sethook(counter, "", 2)
local h0, m0, c0 = debug.gethook()
print(h0 == counter, m0, c0)
for i = 1, 10 do end
debug.sethook()
print(n > 5, debug.gethook())
local events = {}
debug.sethook(function(ev, line) events[#events + 1] = ev .. ":" .. tostring(line) end, "l", 1)
local z = 1
debug.sethook()
for i = 1, #events do print(events[i]) end
local f = function() end
debug.sethook(f, "crl", 3)
local h, m, c = debug.gethook()
debug.sethook()
print(h == f, m, c)
debug.sethook(f, "", 0)
print(debug.gethook())
debug.sethook(f, "x", -1)
print(debug.gethook())"#,
        concat!(
            "true\t\t2\n",
            "true\tnil\n",
            "count:nil\n",
            "line:11\n",
            "count:nil\n",
            "line:12\n",
            "count:nil\n",
            "line:12\n",
            "count:nil\n",
            "line:12\n",
            "true\tcrl\t3\n",
            "nil\n",
            "nil\n",
        ),
        None,
    );
}

/// Argument errors of `sethook` and errors raised by a hook.
#[test]
fn sethook_errors() {
    check_dblib(
        r#"print(pcall(debug.sethook, print))
print(pcall(debug.sethook, 1, "c"))
print(pcall(debug.sethook, print, "c", "x"))
local fired = false
print(pcall(function()
  debug.sethook(function(ev, line)
    if not fired then fired = true error("in hook " .. ev) end
  end, "l")
  local x = 1
end))
debug.sethook()
local inner = {}
print(pcall(function()
  debug.sethook(function(ev, line)
    inner[#inner + 1] = ev
    local x = 1
    local y = 2
  end, "l")
  local x = 1
  debug.sethook()
end))
print(#inner)"#,
        concat!(
            "false\tbad argument #2 to 'debug.sethook' (string expected, got no value)\n",
            "false\tbad argument #1 to 'debug.sethook' (function expected, got number)\n",
            "false\tbad argument #3 to 'debug.sethook' (number expected, got string)\n",
            "false\tstdin:7: in hook line\n",
            "true\n",
            "2\n",
        ),
        None,
    );
}

/// A hook runs without hooks, and its function is named `hook '?'`.
#[test]
fn hooks_run_without_hooks() {
    check_dblib(
        r#"local depth = 0
local seen = {}
debug.sethook(function(ev)
  seen[#seen + 1] = ev
  local t = debug.getinfo(1, "n")
  seen[#seen + 1] = tostring(t.name) .. "/" .. t.namewhat
end, "c")
local function f() end
f()
debug.sethook()
for i = 1, #seen do print(seen[i]) end"#,
        concat!("call\n", "?/hook\n", "call\n", "?/hook\n",),
        None,
    );
}

/// A traceback from inside a hook shows the hook frame.
#[test]
fn hook_tracebacks() {
    check_dblib(
        r#"local tb
debug.sethook(function(ev, line)
  if line == 6 then tb = debug.traceback("hooked") end
end, "l")
local function f()
  local x = 1
end
f()
debug.sethook()
print(tb)"#,
        concat!(
            "hooked\n",
            "stack traceback:\n",
            "\tstdin:3: in hook '?'\n",
            "\tstdin:6: in local 'f'\n",
            "\tstdin:8: in main chunk\n",
        ),
        None,
    );
}

/// Hooks belong to a thread; a new coroutine inherits the mask but not the function.
#[test]
fn hooks_are_per_thread() {
    check_dblib(
        r#"local log = {}
local function hook(ev) log[#log + 1] = ev end
debug.sethook(hook, "c")
local co = coroutine.create(function() local x = 1 end)
debug.sethook()
print(debug.gethook(co))
coroutine.resume(co)
print(#log)
local co2 = coroutine.create(function() local function f() end f() end)
debug.sethook(co2, hook, "c")
print(debug.gethook())
print(debug.gethook(co2) == hook)
log = {}
coroutine.resume(co2)
for i = 1, #log do print(log[i]) end"#,
        concat!("nil\tc\t0\n", "2\n", "nil\n", "true\n", "call\n", "call\n",),
        None,
    );
}

/// `coroutine.lua` lines 399-416: single trace of a coroutine.
#[test]
fn hooks_in_coroutines() {
    check_dblib(
        r#"do   -- testing single trace of coroutines
  local X
  local co = coroutine.create(function ()
    coroutine.yield(10)
    return 20;
  end)
  local trace = {}
  local function dotrace (event)
    trace[#trace + 1] = event
  end
  debug.sethook(co, dotrace, "clr")
  repeat until not coroutine.resume(co)
  local correcttrace = {"call", "line", "call", "return", "line", "return"}
  assert(#trace == #correcttrace)
  for k, v in pairs(trace) do
    assert(v == correcttrace[k])
  end
  print("ok")
end"#,
        "ok\n",
        None,
    );
}

/// A hook function runs in a call that cannot yield.
#[test]
fn hooks_cannot_yield() {
    check_dblib(
        r#"local co = coroutine.create(function()
  debug.sethook(function() coroutine.yield() end, "l")
  local x = 1
  return x
end)
print(coroutine.resume(co))"#,
        "false\tattempt to yield across a C-call boundary\n",
        None,
    );
}

/// Inside a hook, level 2 is the hooked function and `r` gives its transfers.
#[test]
fn getinfo_inside_hooks() {
    check_dblib(
        r#"local out = {}
debug.sethook(function(ev)
  local t = debug.getinfo(2, "nr")
  local v = {}
  for i = t.ftransfer, t.ftransfer + t.ntransfer - 1 do
    local name, value = debug.getlocal(2, i)
    v[#v + 1] = tostring(name) .. "=" .. tostring(value)
  end
  local s = ev .. " " .. tostring(t.name) .. " " .. t.ntransfer
  for i = 1, #v do s = s .. " " .. v[i] end
  out[#out + 1] = s
end, "cr")
local function add(a, b) return a + b, a - b end
add(5, 3)
debug.sethook()
for i = 1, #out do print(out[i]) end"#,
        concat!(
            "return sethook 0\n",
            "call add 2 a=5 b=3\n",
            "return add 2 (temporary)=8 (temporary)=2\n",
            "call sethook 0\n",
        ),
        None,
    );
}

/// An error in a hook that nothing catches.
#[test]
fn uncaught_hook_error() {
    check_dblib(
        r#"debug.sethook(function(ev, line) error("hook failed at " .. line) end, "l")
local x = 1"#,
        "",
        Some("stdin:1: hook failed at 2"),
    );
}

/// `debug.getlocal` with a negative index in a function without hidden
/// varargs has no vararg slots (`findvararg`).
#[test]
fn getlocal_negative_index_without_varargs() {
    check_dblib(
        r#"local function f(a)
  print(debug.getlocal(1, -1))
  print(debug.getlocal(1, -2))
end
f(1)"#,
        concat!("nil\n", "nil\n"),
        None,
    );
}

/// Rust functions have unnamed upvalues; setting one and indexing them
/// beyond their count uses the same paths as Lua functions.
#[test]
fn rust_function_upvalue_edges() {
    check_dblib(
        r#"local w = coroutine.wrap(function() end)
print(debug.setupvalue(w, 1, nil))
print(debug.upvalueid(print, 0))
local a = 1
local function h() return a end
print(pcall(debug.upvaluejoin, w, 1, h, 1))
print(pcall(debug.upvaluejoin, h, 1, w, 1))"#,
        concat!(
            "\n",
            "nil\n",
            "false\tbad argument #1 to 'debug.upvaluejoin' (Lua function expected)\n",
            "false\tbad argument #3 to 'debug.upvaluejoin' (Lua function expected)\n",
        ),
        None,
    );
}

/// A registry without the hook table is ignored (`call_hook`), and
/// `gethook` then reports a `nil` function instead of reading the table.
///
/// This is a Rust-side test: the reference's `gethook` dereferences the
/// missing table and crashes, so `lua5.5` has no output to compare with.
#[test]
fn a_missing_hook_table_is_ignored() {
    let mut state = State {
        output: Output::Buffer(Vec::new()),
        ..State::default()
    };
    state.open_debug();
    let f = super::load(
        &mut state,
        "local co = coroutine.create(function()
  local x = 1
  return x
end)
debug.sethook(co, function() error('called') end, 'l')
debug.getregistry()._HOOKKEY = nil
print(coroutine.resume(co))
print(debug.gethook(co))",
    );
    state
        .call_function(Value::LuaFunction(f), &[])
        .expect("a missing hook table does not stop the chunk");
    let Output::Buffer(out) = &state.output else {
        unreachable!("the output was set to a buffer")
    };
    assert_eq!(String::from_utf8_lossy(out), "true\t1\nnil\tl\t0\n");
}

/// `debug.debug` runs the lines of its input as chunks: `print` output goes
/// to standard output, a runtime or load error to the warning output, and
/// `cont` or the end of the input stops the loop.
///
/// Standard input cannot be driven from a differential snippet (the
/// reference reads the chunk from it), so this is a Rust-side test with a
/// buffered input and warning output.
#[test]
fn debug_debug_runs_commands_from_the_buffered_input() {
    fn run_debug(input: &[u8], src: &str) -> (String, String) {
        let mut state = State {
            output: Output::Buffer(Vec::new()),
            warn_output: WarnOutput::Buffer(Vec::new()),
            ..State::default()
        };
        state.open_debug();
        state.debug_input = Input::Buffer(input.iter().copied().collect());
        let f = super::load(&mut state, src);
        state
            .call_function(Value::LuaFunction(f), &[])
            .expect("debug.debug does not raise a non-protected error");
        let Output::Buffer(out) = &state.output else {
            unreachable!("the output was set to a buffer")
        };
        let WarnOutput::Buffer(warn) = &state.warn_output else {
            unreachable!("the warning output was set to a buffer")
        };
        (
            String::from_utf8_lossy(out).into_owned(),
            String::from_utf8_lossy(warn).into_owned(),
        )
    }

    let (out, warn) = run_debug(
        b"print('hello')\nerror('boom')\nx=\ncont\nprint('not run')\n",
        "print('before') debug.debug() print('after')",
    );
    assert_eq!(out, "before\nhello\nafter\n");
    assert_eq!(warn.matches("lua_debug> ").count(), 4);
    assert!(warn.contains("(debug command):1: boom\n"));
    assert!(warn.contains("unexpected symbol near <eof>"));
    assert!(!warn.contains("not run"));

    let (out, warn) = run_debug(b"print('one')\n", "debug.debug() print('done')");
    assert_eq!(out, "one\ndone\n");
    assert_eq!(warn, "lua_debug> lua_debug> ");
}

// ----------------------------------------------------------------------
// Interrupts
// ----------------------------------------------------------------------

/// `interrupt_now()`: requests an interrupt, as the embedding API's
/// `InterruptHandle::interrupt` does from another thread.
fn interrupt_now(state: &mut State) -> Result<usize, LuaError> {
    state.interrupt.store(true, Ordering::Relaxed);
    Ok(0)
}

/// [`setup`] with `interrupt_now`.
fn setup_interrupt(state: &mut State) {
    setup(state);
    state.register("interrupt_now", interrupt_now);
}

/// [`setup`] with an interrupt pending before the chunk runs.
fn setup_pending(state: &mut State) {
    setup(state);
    state.interrupt.store(true, Ordering::Relaxed);
}

/// A pending interrupt stops the main chunk at its first instruction; its
/// caller is not a Lua function, so the message has no position.
#[test]
fn an_interrupt_stops_the_main_chunk() {
    check_with_setup("print('never')", setup_pending, "", Some("interrupted!"));
}

/// An interrupt stops a tight loop at its jump, with the position of the
/// caller of the interrupted function; `pcall` catches it and the request
/// is consumed.
#[test]
fn an_interrupt_stops_a_loop() {
    check_with_setup(
        r#"local function spin() interrupt_now() while true do end end
print(pcall(spin))
print("again")
local function f() spin() end
f()"#,
        setup_interrupt,
        "false\tinterrupted!\nagain\n",
        Some("stdin:4: interrupted!"),
    );
}

/// An interrupt stops numeric and generic `for` loops, recursion through
/// tail calls, and the Lua code a Rust function calls.
#[test]
fn an_interrupt_stops_loops_calls_and_coroutines() {
    check_with_setup(
        r#"print(pcall(function() interrupt_now() for i = 1, math_huge or 1e300 do end end))
print(pcall(function() interrupt_now() for k in function() return 1 end do end end))
local function rec(n) if n == 0 then interrupt_now() end return rec(n - 1) end
print(pcall(rec, 10))
print(pcall(pcall, function() interrupt_now() repeat until false end))
local co = coroutine.create(function() interrupt_now() local x = 1 end)
print(coroutine.resume(co))
print(coroutine.status(co))"#,
        setup_interrupt,
        concat!(
            "false\tinterrupted!\n",
            "false\tinterrupted!\n",
            "false\tinterrupted!\n",
            "true\tfalse\tinterrupted!\n",
            "false\tinterrupted!\n",
            "dead\n",
        ),
        None,
    );
}

/// While a hook runs, an interrupt waits until it returns, and then stops
/// the hooked function.
#[test]
fn an_interrupt_waits_for_a_hook() {
    check_with_setup(
        r#"local n, done = 0, false
local ok, e = pcall(function()
  debug.sethook(function()
    if n == 0 then
      n = 1
      interrupt_now()
      local x = 1
      done = true
    end
  end, "l")
  local a = 1
  local b = 2
end)
debug.sethook()
print(ok, e, n, done)"#,
        setup_interrupt,
        "false\tinterrupted!\t1\ttrue\n",
        None,
    );
}

/// `OP_TFORCALL` runs the following `OP_TFORLOOP` without a hook check
/// (`l_tforloop` in `lvm.c`), so count hooks see one instruction per
/// generic `for` step, as in `lua5.5` (#132). A yield inside the iterator
/// resumes through `luaV_finishOp`, and `OP_TFORLOOP` is fetched normally
/// then. Line events are unchanged.
#[test]
fn count_hooks_over_generic_for_loops() {
    check_dblib(
        r#"local function count(n, f)
  local c = 0
  debug.sethook(function() c = c + 1 end, "", n)
  f()
  debug.sethook()
  return c
end
local t = {}
for i = 1, 20 do t[i] = i end
local h = {a = 1, b = 2, c = 3, d = 4, e = 5}
local function luaiter(s, i) if i < s then return i + 1 end end
local cases = {
  {"ipairs", function() local s = 0 for _, v in ipairs(t) do s = s + v end end},
  {"pairs", function() local s = 0 for _, v in pairs(h) do s = s + v end end},
  {"next", function() local s = 0 for _, v in next, t do s = s + v end end},
  {"lua", function() local s = 0 for i in luaiter, 20, 0 do s = s + i end end},
}
for _, n in ipairs({1, 2, 7}) do
  for _, case in ipairs(cases) do
    print(case[1], n, count(n, case[2]))
  end
end
local co = coroutine.wrap(function()
  local c = 0
  debug.sethook(function() c = c + 1 end, "", 1)
  for _ in function(_, k)
    coroutine.yield()
    if k < 5 then return k + 1 end
  end, nil, 0 do
  end
  debug.sethook()
  return c
end)
local r
repeat r = co() until r
print("yielding", r)
local lines = {}
debug.sethook(function(_, l) lines[#lines + 1] = l end, "l")
for _, v in ipairs({1, 2}) do
  local x = v
end
for i in luaiter, 2, 0 do
  local y = i
end
debug.sethook()
local out = "" for _, l in ipairs(lines) do out = out .. " " .. l end
print("lines" .. out)"#,
        "ipairs\t1\t52\npairs\t1\t22\nnext\t1\t52\nlua\t1\t115\nipairs\t2\t26\npairs\t2\t11\nnext\t2\t26\nlua\t2\t57\nipairs\t7\t16\npairs\t7\t6\nnext\t7\t16\nlua\t7\t37\nyielding\t55\nlines 39 40 39 40 39 41 42 11 43 42 11 43 42 11 44 45\n",
        None,
    );
}
