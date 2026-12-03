//! Tests of the base library (#10, `lbaselib.c`).
//!
//! The expected strings are the output of Lua 5.5.1 for the same snippet
//! (see [`super`] for the harness). Snippets that need a file system use a
//! temporary directory.

#[cfg(feature = "std")]
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use super::{check, run};
use crate::vm::{Output, State, WarnOutput};

#[test]
fn types_globals_and_version() {
    check(
        "print(type(nil), type(true), type(1), type('s'), type({}), type(print), type(coroutine.create))
print(_VERSION)
print(_G == _G, _G.print == print)
print(package.loaded._G == _G, package.loaded.coroutine == coroutine, package.loaded.package == package)
print(pcall(type))",
        "nil\tboolean\tnumber\tstring\ttable\tfunction\tfunction
Lua 5.5
true\ttrue
true\ttrue\ttrue
false\tbad argument #1 to 'type' (value expected)
",
    );
}

#[test]
fn tostring_uses_the_reference_conversions() {
    check(
        "print(tostring(nil), tostring(true), tostring(1), tostring(1.5), tostring('x'))
print(tostring(setmetatable({}, {__tostring = function() return 'OBJ' end})))
print(setmetatable({}, {__tostring = function() return 'PRINTED' end}))
print(pcall(tostring, setmetatable({}, {__tostring = function() return 1 end})))
print(pcall(tostring, setmetatable({}, {__tostring = function() return {} end})))
print(pcall(tostring))",
        "nil\ttrue\t1\t1.5\tx
OBJ
PRINTED
true\t1
false\t'__tostring' must return a string
false\tbad argument #1 to 'tostring' (value expected)
",
    );
}

#[test]
fn tostring_uses_the_metatable_name() {
    let outcome = run(
        "local t = setmetatable({}, {__name = 'MyType'})
print(tostring(t))",
        false,
    );
    assert!(
        outcome.output.starts_with("MyType: 0x"),
        "{}",
        outcome.output
    );
}

#[test]
fn tonumber_converts_strings_and_bases() {
    check(
        "print(tonumber('42'), tonumber(' 0x10 '), tonumber('1.5'), tonumber('x'), tonumber(7))
print(tonumber('10', 2), tonumber('ff', 16), tonumber('z', 36), tonumber('-10', 8))
print(tonumber(''), tonumber('   '), tonumber(nil))
print(pcall(tonumber))
print(pcall(tonumber, '1', 1))
print(pcall(tonumber, 10, 2))",
        "42\t16\t1.5\tnil\t7
2\t255\t35\t-8
nil\tnil\tnil
false\tbad argument #1 to 'tonumber' (value expected)
false\tbad argument #2 to 'tonumber' (base out of range)
false\tbad argument #1 to 'tonumber' (string expected, got number)
",
    );
}

#[test]
fn select_returns_the_tail_or_the_count() {
    check(
        "print(select('#'))
print(select('#', 1, 2, 3))
print(select(2, 'a', 'b', 'c'))
print(select(-1, 'a', 'b', 'c'))
print(select(5, 'a'))
print(pcall(select, 0))",
        "0
3
b\tc
c

false\tbad argument #1 to 'select' (index out of range)
",
    );
}

#[test]
fn raw_functions_bypass_metamethods() {
    check(
        "print(rawequal(1, 1.0), rawequal('a', 'a'), rawequal({}, {}))
print(rawlen({1,2,3}), rawlen('hello'))
local t = {a=1}
print(rawget(t, 'a'), rawget(t, 'b'))
print(rawset(t, 'b', 2) == t, t.b)
print(pcall(rawlen, 1))
print(pcall(rawget, 1, 2))
print(pcall(rawset, {}, nil, 1))",
        "true\ttrue\tfalse
3\t5
1\tnil
true\t2
false\tbad argument #1 to 'rawlen' (table or string expected, got number)
false\tbad argument #1 to 'rawget' (table expected, got number)
false\ttable index is nil
",
    );
}

#[test]
fn metatables_can_be_read_and_protected() {
    check(
        "print(getmetatable(1))
local t = {}
local mt = {}
print(setmetatable(t, mt) == t, getmetatable(t) == mt)
setmetatable(t, {__metatable = 'locked'})
print(getmetatable(t))
print(pcall(setmetatable, t, {}))
print(pcall(setmetatable, 1, {}))
print(pcall(setmetatable, {}, 1))",
        "nil
true\ttrue
locked
false\tcannot change a protected metatable
false\tbad argument #1 to 'setmetatable' (table expected, got number)
false\tbad argument #2 to 'setmetatable' (nil or table expected, got number)
",
    );
}

#[test]
fn next_pairs_and_ipairs() {
    check(
        "local t = {10, 20, x = 1}
local a, b = next(t)
print(type(a), type(b))
print(next({}))
local k, v = next({a = 1})
print(k, v)
print(pcall(next, {a=1}, 'b'))
print(pcall(next, 1))
print(pcall(pairs))
print(pcall(ipairs))",
        "number\tnumber
nil
a\t1
false\tinvalid key to 'next'
false\tbad argument #1 to 'next' (table expected, got number)
false\tbad argument #1 to 'pairs' (value expected)
false\tbad argument #1 to 'ipairs' (value expected)
",
    );
}

#[test]
fn pairs_honours_the_pairs_metamethod() {
    check(
        "local p = setmetatable({}, {__pairs = function(self)
  return function(_, k) if k == nil then return 1, 'one' end end, self, nil
end})
for k, v in pairs(p) do print(k, v) end",
        "1\tone
",
    );
}

#[test]
fn ipairs_honours_the_index_metamethod() {
    check(
        "local q = setmetatable({}, {__index = function(_, k)
  if k <= 2 then return k * 10 end
end})
for i, v in ipairs(q) do print(i, v) end
local it, s, i = ipairs({5, 6})
print(type(it), s[1], i)
print(it(s, 0))
print(it(s, 2))
print(it(s, 5))",
        "1\t10
2\t20
function\t5\t0
1\t5
nil
nil
",
    );
}

#[test]
fn ipairs_returns_one_iterator_across_collections() {
    check(
        "print(ipairs{} == ipairs{})
local f = ipairs({})
collectgarbage()
collectgarbage('collect')
print(f == ipairs{})
local t = {7, 8}
local i, v = f(t, 0)
print(i, v)
local i2, v2 = f(t, 1)
print(i2, v2)",
        "true
true
1\t7
2\t8
",
    );
}

#[test]
fn assert_error_pcall_and_xpcall() {
    check(
        "print(assert(1, 2, 3))
print(pcall(assert, false))
print(pcall(assert, false, 'boom'))
print(pcall(assert, nil, 42))
print(pcall(assert))
print(pcall(error, 'x'))
print(pcall(error, 'x', 0))
print(pcall(error, 'x', 2))
print(type(select(2, pcall(error, {code = 1}))))
print(pcall(function() error('inner') end))
print(xpcall(function() error('bad') end, function(e) return 'handled: ' .. e end))
print(xpcall(function(a, b) return a + b end, print, 2, 3))
print(pcall(function() return 1, 2 end))
print(pcall(42))",
        "1\t2\t3
false\tassertion failed!
false\tboom
false\t42
false\tbad argument #1 to 'assert' (value expected)
false\tx
false\tx
false\tstdin:8: x
table
false\tstdin:10: inner
false\thandled: stdin:11: bad
true\t5
true\t1\t2
false\tattempt to call a number value
",
    );
}

#[test]
fn argument_errors_through_call_and_method_invocations() {
    super::check_libs(
        r#"local c = setmetatable({}, {__call = string.rep})
print(pcall(c, 2))
local s = {}
s.rep = string.rep
print(pcall(function() return s:rep(2) end))"#,
        "false\tbad extra argument #1 to 'string.rep' (string expected, got table)\nfalse\tstdin:5: calling 'rep' on bad self (string expected, got table)\n",
    );
}

/// `luaL_argerror` outside any frame has no function name to report; this
/// cannot happen from Lua code, so it is a Rust-side check.
#[test]
fn an_argument_error_without_a_frame_has_no_function_name() {
    let mut state = State {
        output: Output::Buffer(Vec::new()),
        ..State::default()
    };
    let error = state.arg_error(2, b"value expected");
    assert_eq!(
        state.error_message(&error),
        b"bad argument #2 (value expected)".as_slice()
    );
}

#[test]
fn collectgarbage_supports_the_heap_options() {
    check(
        "collectgarbage('generational')
print(type(collectgarbage('count')))
print(collectgarbage('collect'))
print(collectgarbage('stop'))
print(collectgarbage('isrunning'))
print(collectgarbage('restart'))
print(collectgarbage('isrunning'))
print(type(collectgarbage('step')))
print(collectgarbage('incremental'))
print(collectgarbage('generational'))
print(pcall(collectgarbage, 'bogus'))
print(collectgarbage('param', 'pause'))
print(collectgarbage('param', 'pause', 100))
print(collectgarbage('param', 'pause'))",
        "number
0
0
false
0
true
boolean
generational
incremental
false\tbad argument #1 to 'collectgarbage' (invalid option 'bogus')
250
250
100
",
    );
}

#[test]
fn warn_writes_the_reference_messages() {
    let mut state = State {
        output: Output::Buffer(Vec::new()),
        warn_output: WarnOutput::Buffer(Vec::new()),
        ..State::default()
    };
    let f = super::load(
        &mut state,
        "warn('hello')
warn('a', 'b', 'c')
warn(42)
warn('@off')
warn('hidden')
warn('@on')
warn('shown')",
    );
    state
        .call_function(crate::value::Value::LuaFunction(f), &[])
        .unwrap();
    let WarnOutput::Buffer(buffer) = &state.warn_output else {
        unreachable!("the warning output was set to a buffer")
    };
    assert_eq!(
        String::from_utf8_lossy(buffer),
        "Lua warning: hello\nLua warning: abc\nLua warning: 42\nLua warning: shown\n"
    );
}

#[test]
fn warn_control_messages_only_start_a_warning() {
    let mut state = State {
        output: Output::Buffer(Vec::new()),
        warn_output: WarnOutput::Buffer(Vec::new()),
        ..State::default()
    };
    let f = super::load(
        &mut state,
        "warn('@off', 'XXX', '@off')
warn('after')
warn('a', '@off', 'b')
warn('c')
warn('@off')
warn('hidden')
warn('@on')
warn('shown')
warn('', '@on')
warn('@on')
warn('Z', 'Z', 'Z')",
    );
    state
        .call_function(crate::value::Value::LuaFunction(f), &[])
        .unwrap();
    let WarnOutput::Buffer(buffer) = &state.warn_output else {
        unreachable!("the warning output was set to a buffer")
    };
    assert_eq!(
        String::from_utf8_lossy(buffer),
        "Lua warning: @offXXX@off\nLua warning: after\nLua warning: a@offb\nLua warning: c\nLua warning: shown\nLua warning: @on\nLua warning: ZZZ\n"
    );
}

#[test]
fn warn_argument_errors() {
    check(
        "print(pcall(warn))
print(pcall(warn, {}))
print(pcall(warn, 'ok', {}))",
        "false\tbad argument #1 to 'warn' (string expected, got no value)
false\tbad argument #1 to 'warn' (string expected, got table)
false\tbad argument #2 to 'warn' (string expected, got table)
",
    );
}

#[test]
fn load_reads_strings() {
    check(
        "local f, err = load('return 1 + 2')
print(type(f), err, f())
print(load('return 1', 'chunkname')())
print(load('return x', 'n', 't', {x = 42})())
print(load('return x', 5, 't', {x = 7})())
print(type(load('return x', 'n', 't', 5)))
local ok, e = load('x=')
print(ok, e)
local ok2, e2 = load('return 1', 'n', 'b')
print(ok2, e2)
print(pcall(load, 'return 1', 'n', 'B'))
print(load(42))
print(pcall(load, 42, 'n', 'b'))
print(pcall(load, {}, 'n'))",
        "function\tnil\t3
1
42
7
function
nil\t[string \"x=\"]:1: unexpected symbol near <eof>
nil\tattempt to load a text chunk (mode is 'b')
false\tbad argument #3 to 'load' (invalid mode)
nil\t[string \"42\"]:1: unexpected symbol near '42'
true\tnil\tattempt to load a text chunk (mode is 'b')
false\tbad argument #1 to 'load' (function expected, got table)
",
    );
}

#[test]
fn load_reads_from_a_reader_function() {
    check(
        "local parts = {'return ', '10'}
local i = 0
local r, er = load(function() i = i + 1 return parts[i] end)
print(type(r), er, r())",
        "function\tnil\t10
",
    );
}

#[test]
fn load_reports_reader_failures() {
    for (src, expected) in [
        (
            "local ok, e = load(function() return {} end) print(ok, e)",
            "nil\tstdin:1: reader function must return a string",
        ),
        (
            "local i = 0 local parts = {'x='} local ok, e = load(function() i = i + 1 return parts[i] end) print(ok, e)",
            "nil\t(load):1: unexpected symbol near <eof>",
        ),
        (
            "local ok, e = load(function() error('boom') end) print(ok, e)",
            "nil\tstdin:1: boom",
        ),
    ] {
        let outcome = run(src, false);
        assert!(
            outcome.output.starts_with(expected),
            "for {src:?}: {:?}",
            outcome.output
        );
    }
}

/// `load` of a reader: pieces of a binary chunk, a numeric piece, and a
/// non-string piece after some text all follow the reference.
#[test]
fn load_reads_binary_and_numeric_reader_pieces() {
    super::check_libs(
        r#"local dump = string.dump(function() return 7, 8 end)
local m = 0
local g = assert(load(function() m = m + 1 if m == 1 then return dump end end, "bin", "b"))
print(g())
local j = 0
local f = load(function() j = j + 1 if j == 1 then return "return " elseif j == 2 then return 42 end end)
print(f())
local i = 0
local ok, err = load(function() i = i + 1 if i == 1 then return dump:sub(1, 1) else return {} end end, "chunk", "b")
print(ok, (tostring(err):match("^[^\n]*")))
local k = 0
local ok2, err2 = load(function() k = k + 1 if k == 1 then return "return " else return {} end end, "txt")
print(ok2, (tostring(err2):match("^[^\n]*")))"#,
        "7\t8\n42\nnil\tstdin:9: reader function must return a string\nnil\tstdin:12: reader function must return a string\n",
    );
}

/// `load` with an environment on a binary chunk that has no upvalues sets
/// nothing (`lua_setupvalue` returns no name).
#[test]
fn load_environment_without_upvalues() {
    super::check_libs(
        r#"local dump = string.dump(function() return 11 end)
print(load(dump, "b", "b", {})())"#,
        "11\n",
    );
}

/// Without a name, `loadfile` reads standard input; a test process has an
/// empty one, which the reference also compiles to an empty chunk.
#[cfg(feature = "std")]
#[test]
fn loadfile_without_a_name_reads_standard_input() {
    check("print(type(loadfile()))", "function\n");
}

#[cfg(feature = "std")]
#[test]
fn loadfile_and_dofile() {
    let dir = temp_dir("loadfile");
    let ok = dir.join("ok.lua");
    let bad = dir.join("bad.lua");
    std::fs::write(&ok, "return 1, 2\n").unwrap();
    std::fs::write(&bad, "x=\n").unwrap();
    let ok = ok.to_string_lossy();
    let bad = bad.to_string_lossy();
    let missing = dir.join("missing.lua");
    let missing = missing.to_string_lossy();
    let src = format!(
        "print(loadfile('{ok}')())
local f, e = loadfile('{missing}')
print(f, e)
local f2, e2 = loadfile('{bad}')
print(f2, e2)
print(dofile('{ok}'))
print(pcall(dofile, '{bad}'))
print(pcall(dofile, '{missing}'))
print(type(loadfile('{ok}', 't')))
print(loadfile('{ok}', 't', {{}})())
print(pcall(loadfile, '{ok}', 'B'))"
    );
    let dir_name = dir.to_string_lossy();
    check(
        &src,
        &format!(
            "1\t2
nil\tcannot open {missing}: No such file or directory
nil\t{dir_name}/bad.lua:2: unexpected symbol near <eof>
1\t2
false\t{dir_name}/bad.lua:2: unexpected symbol near <eof>
false\tcannot open {missing}: No such file or directory
function
1\t2
false\tbad argument #2 to 'loadfile' (invalid mode)
"
        ),
    );
}

#[test]
fn pairs_and_dofile_can_yield() {
    check(
        "local co = coroutine.create(function()
  local p = setmetatable({}, {__pairs = function(self)
    coroutine.yield('yielded')
    return function() return nil end, self, nil
  end})
  for k in pairs(p) do end
  return 'done'
end)
print(coroutine.resume(co))
print(coroutine.resume(co))",
        "true\tyielded
true\tdone
",
    );
    #[cfg(feature = "std")]
    {
        let dir = temp_dir("yield");
        let file = dir.join("yielder.lua");
        std::fs::write(&file, "coroutine.yield(\"file\")\nreturn 7\n").unwrap();
        let path = file.to_string_lossy();
        check(
            &format!(
                "local co = coroutine.create(function() return dofile('{path}') end)
print(coroutine.resume(co))
print(coroutine.resume(co))"
            ),
            "true\tfile
true\t7
",
        );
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

/// Only files skip a `#` first line (`skipcomment` in `luaL_loadfilex`):
/// `load` of a string or a reader compiles it, so `#` is an unexpected
/// symbol, and a BOM is not skipped either (`literals.lua:125-130`).
#[test]
fn load_does_not_skip_a_comment_line() {
    super::check_libs(
        "print(load(\"#=1\"))
print(load(\"#\\nreturn 1\"))
local parts = {\"#x\\n\", \"return 2\"}
local i = 0
print(load(function() i = i + 1; return parts[i] end))
print(load(\"\\239\\187\\191return 1\"))
local accepted = {}
for c = 0, 255 do
  local s = string.char(c)
  if load(s .. \"=1\", \"\") then accepted[#accepted + 1] = s end
end
print(table.concat(accepted))",
        "nil\t[string \"#=1\"]:1: unexpected symbol near '#'
nil\t[string \"#...\"]:1: unexpected symbol near '#'
nil\t(load):1: unexpected symbol near '#'
nil\t[string \"﻿return 1\"]:1: unexpected symbol near '<\\239>'
ABCDEFGHIJKLMNOPQRSTUVWXYZ_abcdefghijklmnopqrstuvwxyz
",
    );
}
