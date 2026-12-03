//! Differential tests of binary chunks (#50): `string.dump`, `load` with
//! binary chunks and their modes, stripped functions, and binary files in
//! `loadfile`, `dofile` and `require`, against `lua5.5` (see [`super`] for
//! the harness). The byte-level tests of the format and the verifier are in
//! `compile::tests::dump`.
//!
//! [`verified_mutations_run_safely`] runs chunks the verifier accepts after
//! random-looking corruption: whatever they do, the VM must not panic and
//! must end in a consistent state. It has no reference output, as
//! `lua5.5` does not verify chunks and may crash on them.

#[cfg(feature = "std")]
use alloc::format;

use super::{GcMode, check_with_setup, run_mode};
#[cfg(feature = "std")]
use crate::compile::compile;
#[cfg(feature = "std")]
use crate::compile::dump::dump;
#[cfg(feature = "std")]
use crate::lex::Lexer;
#[cfg(feature = "std")]
use crate::parse::parse;
use crate::vm::State;

/// Opens the libraries the snippets use besides the default ones.
fn setup(state: &mut State) {
    state.open_string();
    state.open_debug();
}

/// Runs `src` in every collector mode: it prints `output`.
#[track_caller]
fn check_dump(src: &str, output: &str) {
    check_with_setup(src, setup, output, None);
}

/// `string.dump` and `load` round trips, plain and stripped, with nested
/// functions and varargs.
#[test]
fn dump_and_load_round_trip() {
    check_dump(
        r#"local function f(a, b, ...) local t = {a, b, ...} return #t, select('#', ...), a .. b end
local d = string.dump(f)
print(type(d), d:sub(1, 4) == "\27Lua", d == string.dump(f))
local g = load(d)
print(g(1, 2, 3, 4))
local s = load(string.dump(f, true))
print(s(1, 2, 3))
print(#string.dump(f, true) < #d, string.dump(f, false) == d, string.dump(f, nil) == d, string.dump(f, 0) == string.dump(f, true))
print(string.dump(load(d)) == d)
print(string.dump(load(string.dump(f, true)), true) == string.dump(f, true))
local function deep() return function() return function() return "deep" end end end
print(load(string.dump(deep))()()())
local main = load("local x = ... return x * 2, ...", "=chunk")
print(load(string.dump(main))(21, "more"))"#,
        "string\ttrue\ttrue
4\t2\t12
3\t1\t12
true\ttrue\ttrue\ttrue
true
true
deep
42\t21\tmore
",
    );
}

/// Only Lua functions can be dumped.
#[test]
fn dump_needs_a_lua_function() {
    check_dump(
        r#"print(pcall(string.dump, print))
print(pcall(string.dump))
print(pcall(string.dump, 1))
print(pcall(string.dump, setmetatable({}, {__call = print})))
print(pcall(string.dump, coroutine.create(print)))
print(pcall(("x").dump))"#,
        "false\tbad argument #1 to 'string.dump' (Lua function expected)
false\tbad argument #1 to 'string.dump' (Lua function expected)
false\tbad argument #1 to 'string.dump' (Lua function expected)
false\tbad argument #1 to 'string.dump' (Lua function expected)
false\tbad argument #1 to 'string.dump' (Lua function expected)
false\tbad argument #1 to 'string.dump' (Lua function expected)
",
    );
}

/// A loaded function gets fresh upvalues: the first is the environment,
/// the others are `nil`.
#[test]
fn loaded_functions_get_fresh_upvalues() {
    check_dump(
        r#"local x = 10
local function k() return x end
local k2 = load(string.dump(k))
print((debug.getupvalue(k2, 1)), k2() == _G)
local k3 = load(string.dump(k), "c", "b", {})
print(type(k3()), k3() == _G)
local function two() return x, k end
local t2 = load(string.dump(two))
print(select('#', t2()), select(1, t2()) == _G, select(2, t2()))
local function none() return 1 end
print(debug.getupvalue(load(string.dump(none)), 1))
local function inc() x = x + 1 return x end
print(pcall(load(string.dump(inc))))"#,
        "x\ttrue
table\tfalse
2\ttrue\tnil

false\tstdin:12: attempt to perform arithmetic on a table value (upvalue 'x')
",
    );
}

/// The `mode` of `load` allows binary chunks (`b`), text chunks (`t`), or
/// both.
#[test]
fn load_modes() {
    check_dump(
        r#"local d = string.dump(function() return 1 end)
print(load(d, "x", "t"))
print(load(d, "@x", "t"))
print(load("return 1", "x", "b"))
print(load(d, "x", "b")(), load(d, "x", "bt")(), load(d)(), load(d, "x", "tb")())
print(pcall(load, d, "x", "B"))
print(load("", "x", "b"))"#,
        "nil\tattempt to load a binary chunk (mode is 't')
nil\tattempt to load a binary chunk (mode is 't')
nil\tattempt to load a text chunk (mode is 'b')
1\t1\t1\t1
false\tbad argument #3 to 'load' (invalid mode)
nil\tattempt to load a text chunk (mode is 'b')
",
    );
}

/// Malformed headers give the reference messages, named after the chunk.
#[test]
fn bad_binary_chunks() {
    check_dump(
        r#"local d = string.dump(function() return 1 end)
print(load(d:sub(1, 20)))
print(load(d:sub(1, 20), "=name"))
print(load(d:sub(1, 20), "@file.lua"))
print(load(d:sub(1, 20), "chunk"))
print(load("\27Lux"))
print(load("\27"))
print(load(d:sub(1, 4) .. "\84" .. d:sub(6)))
print(load(d:sub(1, 5) .. "\1" .. d:sub(7)))
print(load(d:sub(1, 6) .. "x" .. d:sub(8)))
print(load(d:sub(1, 12) .. "\8" .. d:sub(14)))
print(load(d:sub(1, 13) .. "\0" .. d:sub(15)))
print(load(d:sub(1, 17) .. "\8" .. d:sub(19)))
print(load(d:sub(1, 18) .. "\0" .. d:sub(20)))
print(load(d:sub(1, 22) .. "\4" .. d:sub(24)))
print(load(d:sub(1, 23) .. "\0" .. d:sub(25)))
print(load(d:sub(1, 31) .. "\4" .. d:sub(33)))
print(load(d:sub(1, 32) .. "\1" .. d:sub(34)))
print(load(d:sub(1, 40) .. "\2" .. d:sub(42)))
print(load(d .. "trailing")())"#,
        "nil\tbinary string: bad binary format (truncated chunk)
nil\tname: bad binary format (truncated chunk)
nil\tfile.lua: bad binary format (truncated chunk)
nil\tchunk: bad binary format (truncated chunk)
nil\tbinary string: bad binary format (not a binary chunk)
nil\tbinary string: bad binary format (truncated chunk)
nil\tbinary string: bad binary format (version mismatch)
nil\tbinary string: bad binary format (format mismatch)
nil\tbinary string: bad binary format (corrupted chunk)
nil\tbinary string: bad binary format (int size mismatch)
nil\tbinary string: bad binary format (int format mismatch)
nil\tbinary string: bad binary format (instruction size mismatch)
nil\tbinary string: bad binary format (instruction format mismatch)
nil\tbinary string: bad binary format (Lua integer size mismatch)
nil\tbinary string: bad binary format (Lua integer format mismatch)
nil\tbinary string: bad binary format (Lua number size mismatch)
nil\tbinary string: bad binary format (Lua number format mismatch)
nil\tbinary string: bad binary format (corrupted chunk)
1
",
    );
}

/// A stripped function has no source, lines or names: errors get `?:?:`,
/// `error` no position, and the debug interface reports `=?` and `-1`.
#[test]
fn stripped_functions() {
    check_dump(
        r#"local function g(a) local t = nil; return t.x + a end
local s = load(string.dump(g, true))
print(pcall(s, 1))
print(pcall(load(string.dump(function() error("boom") end, true))))
print(pcall(load(string.dump(function() error("boom", 2) end, true))))
print(pcall(load(string.dump(function() return undefinedglobal.y end, true))))
print(pcall(load(string.dump(function() return undefinedglobal.y end))))
local info = debug.getinfo(s, "SlLu")
print(info.source, info.short_src, info.what, info.currentline, info.linedefined, info.lastlinedefined, info.nups, info.nparams, next(info.activelines))
print((debug.getupvalue(s, 1)), debug.getlocal(s, 1))
print((debug.getupvalue(load(string.dump(g)), 1)), debug.getlocal(load(string.dump(g)), 1))
local tb = select(2, xpcall(s, debug.traceback, 1))
print((tb:match("^[^\n]*\n[^\n]*\n[^\n]*")))
local m = load(string.dump(load("return debug.getinfo(1, 'S').what"), true))
print(m())"#,
        "false\t?:?: attempt to index a nil value
false\tboom
false\tboom
false\t?:?: attempt to index a nil value (field 'undefinedglobal')
false\tstdin:7: attempt to index a nil value (global 'undefinedglobal')
=?\t?\tLua\t-1\t1\t1\t0\t1\tnil
nil\tnil
nil\ta
?:?: attempt to index a nil value
stack traceback:
\t?: in function <?:1>
main
",
    );
}

/// Line hooks see the lines of a loaded function, and no line in a
/// stripped one.
#[test]
fn line_hooks_in_loaded_functions() {
    check_dump(
        r#"local lines = {}
local f = load(string.dump(function()
  local a = 1
  local b = 2
  return a + b
end))
debug.sethook(function(ev, l) lines[#lines + 1] = l end, "l")
f()
debug.sethook()
print(#lines, lines[2], lines[3], lines[4])
lines = {}
local fs = load(string.dump(function()
  local a = 1
  for i = 1, 2 do a = a + i end
  return a
end, true))
debug.sethook(function(ev, l) lines[#lines + 1] = tostring(l) end, "l")
fs()
debug.sethook()
print(#lines, lines[2], lines[3])
local count = 0
debug.sethook(function() count = count + 1 end, "", 1)
fs()
debug.sethook()
print(count > 0)"#,
        "5\t3\t4\t5
4\tnil\tnil
true
",
    );
}

/// A reader function can deliver a binary chunk in pieces; the mode is
/// checked on the first byte, and the reader is called only while the
/// chunk needs bytes. An empty string ends the chunk.
#[test]
fn binary_chunks_from_a_reader() {
    check_dump(
        r#"local function adder(a, b) return a + b end
local d = string.dump(adder)
local calls = 0
local f, e = load(function() calls = calls + 1; if calls == 1 then return d:sub(1, 3) elseif calls == 2 then return d:sub(4) end end)
print(f(2, 3), e, calls)
calls = 0
f, e = load(function() calls = calls + 1; if calls == 1 then return d:sub(1, 1) end; return d:sub(2) end, "r", "t")
print(f, e, calls)
calls = 0
f, e = load(function() calls = calls + 1; if calls == 1 then return "return 1" end end, "r", "b")
print(f, e, calls)
calls = 0
f, e = load(function() calls = calls + 1; return nil end, "r", "b")
print(f, e, calls)
calls = 0
f, e = load(function() calls = calls + 1; if calls <= 2 then return "" end; return "x" end, "r", "t")
print(type(f), e, calls)
calls = 0
f, e = load(function() calls = calls + 1; if calls == 1 then return d:sub(1, 30) end end, "=r")
print(f, e, calls)"#,
        "5\tnil\t2
nil\tattempt to load a binary chunk (mode is 't')\t1
nil\tattempt to load a text chunk (mode is 'b')\t1
nil\tattempt to load a text chunk (mode is 'b')\t1
function\tnil\t1
nil\tr: bad binary format (truncated chunk)\t2
",
    );
}

/// Binary files: `loadfile` and `dofile` (after a `#` line or a BOM too),
/// the mode of `loadfile`, a truncated file, and `require`.
#[cfg(feature = "std")]
#[test]
fn binary_files() {
    let dir = temp_dir("dump");
    let block = parse(Lexer::new(b"return ..., 'from file'", b"=x")).unwrap();
    let chunk = dump(&compile(&block, b"=x").unwrap(), false);
    let write = |name: &str, prefix: &[u8], bytes: &[u8]| {
        let mut all = prefix.to_vec();
        all.extend_from_slice(bytes);
        std::fs::write(dir.join(name), all).unwrap();
    };
    write("bin.luac", b"", &chunk);
    write("shebang.luac", b"#!/usr/bin/env lua\n", &chunk);
    write("bom.luac", b"\xEF\xBB\xBF", &chunk);
    write("short.luac", b"", &chunk[..30]);
    write("mod.luac", b"", &chunk);
    let dir = dir.to_string_lossy();
    check_dump(
        &format!(
            "local dir = '{dir}'
print(loadfile(dir .. '/bin.luac')(1))
print(loadfile(dir .. '/bin.luac', 't'))
print(loadfile(dir .. '/bin.luac', 'b')(2))
print(dofile(dir .. '/bin.luac'))
print(loadfile(dir .. '/shebang.luac')(3))
print(loadfile(dir .. '/bom.luac')(4))
print(loadfile(dir .. '/short.luac'))
print(pcall(dofile, dir .. '/short.luac'))
package.path = dir .. '/?.luac'
print(require('mod'))"
        ),
        &format!(
            "1\tfrom file
nil\tattempt to load a binary chunk (mode is 't')
2\tfrom file
nil\tfrom file
3\tfrom file
4\tfrom file
nil\t{dir}/short.luac: bad binary format (truncated chunk)
false\t{dir}/short.luac: bad binary format (truncated chunk)
mod\t{dir}/mod.luac
"
        ),
    );
}

/// Every byte of the dumps of a function is flipped in two bits; each
/// chunk the verifier accepts runs, with a budget of instructions and
/// memory and only `pairs` and `select` in its environment. Once the budget
/// is spent, the hook allows a few more instructions, so the caller can
/// remove it. The VM must
/// neither panic nor be left inconsistent (the harness checks the frames,
/// the stack top, open upvalues and the memory accounting afterwards).
#[test]
fn verified_mutations_run_safely() {
    let src = r#"local function target(n, ...)
  local t = {n, ...}
  local s = 0
  for i = 1, #t do s = s + t[i] end
  for _, v in pairs({1, 2}) do s = s + v end
  local function inner(x) return x * 2 + n end
  return inner(s), select('#', ...)
end
print(target(1, 2, 3))
local env = {pairs = pairs, select = select}
local budget = 0
local function hook()
  budget = budget + 1
  if budget > 300 or collectgarbage("count") > 8192 then
    budget = 200 -- leaves the caller room to stop the hook
    error("budget")
  end
end
local loaded, total = 0, 0
for _, d in ipairs{string.dump(target), string.dump(target, true)} do
  for i = 1, #d do
    for _, m in ipairs{1, 64} do
      total = total + 1
      local f = load(d:sub(1, i - 1) .. string.char(d:byte(i) ~ m) .. d:sub(i + 1), "m", "b", env)
      if f then
        loaded = loaded + 1
        budget = 0
        debug.sethook(hook, "", 1)
        pcall(f, 1, 2, 3)
        debug.sethook()
      end
    end
  end
end
print(loaded > 50, loaded < total)"#;
    for mode in [GcMode::Normal, GcMode::StepStress] {
        let outcome = run_mode(src, mode, setup);
        assert_eq!(outcome.error, None, "{mode:?}");
        assert_eq!(outcome.output, "19\t2\ntrue\ttrue\n", "{mode:?}");
    }
}

/// A temporary directory for the file tests, unique per test name and
/// process.
#[cfg(feature = "std")]
fn temp_dir(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("rust-lua-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// All equal string constants of one chunk, in all its functions, are one
/// string object, also after `string.dump` (plain and stripped); a string
/// built at run time and the constants of another load are not
/// (`literals.lua:213-234`, `luaX_newstring` and `lundump.c`).
#[test]
fn equal_constants_of_a_chunk_are_one_string() {
    check_dump(
        "local code = [[
local a <const> = \"0123456789012345678901234567890123456789012345678901234567890\"
local b = \"0123456789012345678901234567890123456789012345678901234567890\"
local function f() return \"0123456789012345678901234567890123456789012345678901234567890\" end
local function g() return function() return b .. \"\" end end
return a, b, f(), g()(), \"01234567890123456789\" .. \"01234567890123456789012345678901234567890\"
]]
local function ids(...)
  local t = {}
  for i = 1, select('#', ...) do t[i] = string.format(\"%p\", (select(i, ...))) end
  return t
end
for _, chunk in ipairs({code, string.dump(load(code)), string.dump(load(code), true)}) do
  local p = ids(load(chunk)())
  print(p[1] == p[2], p[2] == p[3], p[3] == p[4], p[4] == p[5])
end
local p1, p2 = ids(load(code)()), ids(load(code)())
print(p1[1] == p2[1])",
        "true\ttrue\ttrue\tfalse
true\ttrue\ttrue\tfalse
true\ttrue\ttrue\tfalse
false
",
    );
}
