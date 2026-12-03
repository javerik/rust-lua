//! Tests of the package library (#10, `loadlib.c`).
//!
//! The expected strings are the output of Lua 5.5.1 for the same snippet
//! (see [`super`] for the harness). Modules are written to a temporary
//! directory.

#[cfg(feature = "std")]
use alloc::format;

use super::check;

#[test]
fn package_table_searchers_and_searchpath() {
    check(
        "print(type(package), type(require))
print(package.config == \"/\\n;\\n?\\n!\\n-\\n\")
print(type(package.path), type(package.cpath))
print(type(package.loaded), type(package.preload), type(package.searchers))
print(#package.searchers)
print(package.loaded._G == _G, package.loaded.package == package, package.loaded.coroutine == coroutine)
package.preload['pre'] = function(name, data) print('loading', name, data) return {p = true} end
local p, d = require('pre')
print(p.p, d)
print(require('pre') == p)
print(package.loaded.pre == p)
print(select('#', require('pre')))
print(package.searchpath('missing', 'dir/?.lua'))
print(package.searchpath('a.b', 'dir/?.lua', '.', '/'))
print(package.searchpath('---xX', './?', '---', 'XX'))
print(package.searchpath('--x-', './?', '-', 'X'))
print(package.searchpath('a.b', './?', '', 'X'))
local f, msg, where = package.loadlib('x.so', 'luaopen_x')
print(f, msg, where)
print(pcall(package.searchpath, 1, 2))",
        "table\tfunction
true
string\tstring
table\ttable\ttable
4
true\ttrue\ttrue
loading\tpre\t:preload:
true\t:preload:
true
true
1
nil\tno file 'dir/missing.lua'
nil\tno file 'dir/a/b.lua'
nil\tno file './XXxX'
nil\tno file './XXxX'
nil\tno file './a.b'
nil\tdynamic libraries not enabled; check your Lua installation\tabsent
true\tnil\tno file '2'
",
    );
}

#[test]
fn require_not_found_and_searcher_errors() {
    check(
        "package.path = 'p/?.lua'
package.cpath = 'c/?.so'
print(pcall(require, 'nope'))
package.searchers = 1
print(pcall(require, 'nope'))
package.searchers = {function() return function() return 1 end, 'data' end}
package.path = 1
print(pcall(require, 'nope'))
package.searchers = {function() return 'custom message' end}
package.path = 'p/?.lua'
package.cpath = 'c/?.so'
print(pcall(require, 'other'))",
        "false\tmodule 'nope' not found:
\tno field package.preload['nope']
\tno file 'p/nope.lua'
\tno file 'c/nope.so'
false\t'package.searchers' must be a table
true\t1\tdata
false\tmodule 'other' not found:
\tcustom message
",
    );
}

#[cfg(feature = "std")]
#[test]
fn require_loads_module_files() {
    let dir = temp_dir("modules");
    std::fs::write(dir.join("mod1.lua"), "local M = {value = 41}\nreturn M\n").unwrap();
    std::fs::write(dir.join("nilmod.lua"), "local x = 1\n").unwrap();
    std::fs::write(dir.join("err.lua"), "error(\"in module\")\n").unwrap();
    std::fs::write(dir.join("bad.lua"), "x=\n").unwrap();
    std::fs::write(
        dir.join("mod3.lua"),
        "local m = require(\"mod1\")\nreturn {v = m.value + 1}\n",
    )
    .unwrap();
    let path = dir.to_string_lossy();
    let src = format!(
        "package.path = '{path}/?.lua'
package.cpath = '{path}/?.so'
local m, d = require('mod1')
print(type(m), m.value, d)
print(require('mod1') == m)
print(package.loaded.mod1 == m)
local n, nd = require('nilmod')
print(n, type(nd))
local ok, err = pcall(require, 'err')
print(ok, err)
local ok2, err2 = pcall(require, 'bad')
print(ok2, err2)
local m3 = require('mod3')
print(m3.v)
print(select('#', require('mod1')))"
    );
    check(
        &src,
        &format!(
            "table\t41\t{path}/mod1.lua
true
true
true\tstring
false\t{path}/err.lua:1: in module
false\terror loading module 'bad' from file '{path}/bad.lua':
\t{path}/bad.lua:2: unexpected symbol near <eof>
42
1
"
        ),
    );
}

#[cfg(feature = "std")]
#[test]
fn c_searcher_reports_the_no_dynamic_library_message() {
    let dir = temp_dir("cmodule");
    std::fs::write(dir.join("found.so"), b"not a shared object").unwrap();
    let path = dir.to_string_lossy();
    let src = format!(
        "package.cpath = '{path}/?.so'
print(pcall(require, 'found'))"
    );
    check(
        &src,
        &format!(
            "false\terror loading module 'found' from file '{path}/found.so':
\tdynamic libraries not enabled; check your Lua installation
"
        ),
    );
}

/// A temporary directory for the module files, unique per test name and
/// process.
#[cfg(feature = "std")]
fn temp_dir(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("rl-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// `searchpath` returns the first readable candidate, including one found
/// after a missing candidate, and maps `.` in the module name to `/`.
#[cfg(feature = "std")]
#[test]
fn searchpath_finds_readable_files() {
    let dir = temp_dir("searchpath");
    std::fs::create_dir_all(dir.join("a")).unwrap();
    std::fs::write(dir.join("mod1.lua"), b"return 1\n").unwrap();
    std::fs::write(dir.join("a").join("b.lua"), b"return 2\n").unwrap();
    let path = dir.to_string_lossy();
    check(
        &format!(
            "print(package.searchpath('mod1', '{path}/?.lua'))
print(package.searchpath('a.b', '{path}/?.lua'))
print(package.searchpath('missing', '{path}/no/?.lua;{path}/?.lua'))"
        ),
        &format!(
            "{path}/mod1.lua
{path}/a/b.lua
nil\tno file '{path}/no/missing.lua'
\tno file '{path}/missing.lua'
"
        ),
    );
}

/// A numeric `package.path` is converted to its string form; any other
/// non-string value is an error from the Lua searcher.
#[test]
fn require_accepts_numeric_paths_and_rejects_other_values() {
    check(
        "package.path = 1
package.cpath = 'c/?.so'
print(pcall(require, 'num'))
package.path = true
print(pcall(require, 'bool'))",
        "false\tmodule 'num' not found:
\tno field package.preload['num']
\tno file '1'
\tno file 'c/num.so'
false\t'package.path' must be a string
",
    );
}

/// A dotted module name also tries the root module in `package.cpath`
/// (`searcher_Croot`): a missing root is a search failure, and a readable
/// root reports the reference's "dynamic libraries not enabled" message.
#[cfg(feature = "std")]
#[test]
fn croot_searcher_handles_dotted_names() {
    let dir = temp_dir("croot");
    std::fs::write(dir.join("c.so"), b"not a shared object").unwrap();
    let path = dir.to_string_lossy();
    check(
        &format!(
            "package.path = '{path}/?.lua'
package.cpath = '{path}/?.so'
print(pcall(require, 'x.y'))"
        ),
        &format!(
            "false\tmodule 'x.y' not found:
\tno field package.preload['x.y']
\tno file '{path}/x/y.lua'
\tno file '{path}/x/y.so'
\tno file '{path}/x.so'
"
        ),
    );
    // `lua5.5` would dlopen `c.so` and fail with the linker's message; this
    // build has no dynamic libraries and reports its fixed message instead.
    check(
        &format!(
            "package.path = '{path}/?.lua'
package.cpath = '{path}/?.so'
print(pcall(require, 'c.d'))"
        ),
        &format!(
            "false\terror loading module 'c.d' from file '{path}/c.so':
\tdynamic libraries not enabled; check your Lua installation
"
        ),
    );
}
