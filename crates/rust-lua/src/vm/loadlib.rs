//! The package library (`loadlib.c`, manual §6.3): `require` and the
//! `package` table (`path`, `cpath`, `loaded`, `preload`, `searchers`,
//! `searchpath`, `config`) and `package.loadlib`.
//!
//! Dynamic C libraries are not supported: `package.loadlib` reports the
//! failure of the reference's fallback build (`nil`, `DLMSG`, `"absent"`),
//! and the C searchers report `DLMSG` when they find a candidate file. The
//! file searcher and `searchpath` need the `std` feature; without it no
//! file is found.

#[cfg(feature = "std")]
use alloc::string::String;
use alloc::vec::Vec;

use super::builtins::is_function;
use super::lauxlib::truthy;
use super::{LuaError, State};
use crate::heap::Gc;
use crate::table::Table;
use crate::value::{RustFn, Value};

/// The directory separator (`LUA_DIRSEP`).
const DIRSEP: u8 = b'/';
/// The separator between path templates (`LUA_PATH_SEP`).
const PATH_SEP: u8 = b';';
/// The placeholder for the module name in a path template (`LUA_PATH_MARK`).
const PATH_MARK: u8 = b'?';
/// The placeholder for the executable's directory (`LUA_EXEC_DIR`).
const EXEC_DIR: u8 = b'!';
/// The separator before a C function name in a module name (`LUA_IGMARK`).
const IG_MARK: u8 = b'-';
/// The version suffix of the path variables (`LUA_VERSUFFIX`).
const VDIR: &str = "5.5";
/// The environment variables with the paths (`LUA_PATH_VAR`, `LUA_CPATH_VAR`).
const PATH_VAR: &str = "LUA_PATH";
const CPATH_VAR: &str = "LUA_CPATH";
/// The default paths of a standard Unix installation (`LUA_PATH_DEFAULT`,
/// `LUA_CPATH_DEFAULT`), the same as the reference interpreter's.
const PATH_DEFAULT: &str = "/usr/local/share/lua/5.5/?.lua;/usr/local/share/lua/5.5/?/init.lua;/usr/share/lua/5.5/?.lua;/usr/share/lua/5.5/?/init.lua;/usr/local/lib/lua/5.5/?.lua;/usr/local/lib/lua/5.5/?/init.lua;/usr/lib/lua/5.5/?.lua;/usr/lib/lua/5.5/?/init.lua;./?.lua;./?/init.lua";
const CPATH_DEFAULT: &str = "/usr/local/lib/lua/5.5/?.so;/usr/lib/lua/5.5/?.so;/usr/local/lib/lua/5.5/loadall.so;/usr/lib/lua/5.5/loadall.so;./?.so";
/// `package.config`: the directory separator, path separator, path mark,
/// executable directory mark and module-name separator, one per line.
const CONFIG: &[u8] = b"/\n;\n?\n!\n-\n";
/// The message of a build without dynamic-library support (`DLMSG`).
const DLMSG: &[u8] = b"dynamic libraries not enabled; check your Lua installation";

/// The functions of the `package` table (`pk_funcs`).
const PK_FUNCS: [(&str, RustFn); 2] = [("loadlib", loadlib), ("searchpath", searchpath)];

/// The searchers, in the order `require` tries them (`searchers`).
const SEARCHERS: [RustFn; 4] = [searcher_preload, searcher_lua, searcher_c, searcher_croot];

/// Opens the package library (`luaopen_package`): fills the `package`
/// table, sets the global `package`, registers `require`, and stores the
/// table in `package.loaded`.
pub(super) fn open(state: &mut State) {
    let Ok(package) = state.new_lib_table(&PK_FUNCS) else {
        return; // the heap is unusable; nothing sensible can be done
    };
    let searchers = state.heap.alloc(Table::with_capacity(SEARCHERS.len(), 0));
    for (i, &func) in SEARCHERS.iter().enumerate() {
        let f = state.new_rust_function(func, alloc::vec![Value::Table(package)]);
        let _ = state
            .heap
            .table_set(searchers, Value::Integer(i as i64 + 1), f);
    }
    let _ = state.raw_set_str(package, "searchers", Value::Table(searchers));
    setpath(state, package, "path", PATH_VAR, PATH_DEFAULT);
    setpath(state, package, "cpath", CPATH_VAR, CPATH_DEFAULT);
    let config = state.string_value(CONFIG);
    let _ = state.raw_set_str(package, "config", config);
    if let Ok(loaded) = state.loaded_table() {
        let _ = state.raw_set_str(package, "loaded", Value::Table(loaded));
    }
    if let Ok(preload) = state.preload_table() {
        let _ = state.raw_set_str(package, "preload", Value::Table(preload));
    }
    let package_value = Value::Table(package);
    let _ = state.set_global("package", package_value);
    let _ = state.set_loaded("package", package_value);
    let require = state.new_rust_function(require, alloc::vec![package_value]);
    let globals = state.globals;
    let _ = state.raw_set_str(globals, "require", require);
}

/// The `package` table held as the first upvalue of `require` and the
/// searchers.
fn package_upvalue(state: &mut State) -> Result<Gc<Table>, LuaError> {
    match state.rust_upvalue(0)? {
        Value::Table(t) => Ok(t),
        _ => unreachable!("the package upvalue is a table"),
    }
}

/// Sets `package[field]` from the versioned environment variable, then the
/// plain one, else `default`; `;;` in the value inserts `default`
/// (`setpath`).
fn setpath(state: &mut State, package: Gc<Table>, field: &str, envname: &str, default: &str) {
    let path = if noenv(state) {
        None
    } else {
        env_path(envname)
    };
    let value = match path {
        None => default.as_bytes().to_vec(),
        Some(path) => insert_default(&path, default),
    };
    let value = state.string_value(&value);
    let _ = state.raw_set_str(package, field, value);
}

/// Whether the registry's `LUA_NOENV` is true (`noenv`): then the
/// environment variables are ignored.
fn noenv(state: &mut State) -> bool {
    match state.raw_get_str(state.registry, "LUA_NOENV") {
        Ok(value) => truthy(value),
        Err(_) => false,
    }
}

/// The value of `LUA_PATH_5_5` or `LUA_PATH`, as bytes.
#[cfg(feature = "std")]
fn env_path(name: &str) -> Option<Vec<u8>> {
    let versioned = alloc::format!("{name}_{}", VDIR.replace('.', "_"));
    std::env::var_os(versioned)
        .or_else(|| std::env::var_os(name))
        .map(|value| value.to_string_lossy().into_owned().into_bytes())
}

/// Without `std` there is no environment.
#[cfg(not(feature = "std"))]
fn env_path(_: &str) -> Option<Vec<u8>> {
    None
}

/// Replaces the first `;;` in `path` with `;default;` (`setpath`).
fn insert_default(path: &[u8], default: &str) -> Vec<u8> {
    let Some(pos) = find(path, b";;") else {
        return path.to_vec();
    };
    let mut out = Vec::with_capacity(path.len() + default.len());
    if pos > 0 {
        out.extend_from_slice(&path[..pos]);
        out.push(b';');
    }
    out.extend_from_slice(default.as_bytes());
    if pos + 2 < path.len() {
        out.push(b';');
        out.extend_from_slice(&path[pos + 2..]);
    }
    out
}

/// The first position of `needle` in `haystack`.
fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

/// Replaces every occurrence of `from` with `to` (`luaL_gsub`).
fn replace(haystack: &[u8], from: &[u8], to: &[u8]) -> Vec<u8> {
    if from.is_empty() {
        return haystack.to_vec();
    }
    let mut out = Vec::with_capacity(haystack.len());
    let mut i = 0;
    while i < haystack.len() {
        if haystack[i..].starts_with(from) {
            out.extend_from_slice(to);
            i += from.len();
        } else {
            out.push(haystack[i]);
            i += 1;
        }
    }
    out
}

/// Whether a file exists and is readable (`readable`).
#[cfg(feature = "std")]
fn readable(path: &[u8]) -> bool {
    let path = String::from_utf8_lossy(path);
    std::fs::File::open(path.as_ref()).is_ok()
}

/// Without `std` no file is readable.
#[cfg(not(feature = "std"))]
fn readable(_: &[u8]) -> bool {
    false
}

/// Searches `path` for a readable file (`searchpath`): replaces `sep` in
/// the module name with `dirsep`, then `?` in the path with the name, and
/// checks each `;`-separated candidate. `Err` is the reference's
/// `no file '…'` message.
fn find_path(name: &[u8], path: &[u8], sep: &[u8], dirsep: &[u8]) -> Result<Vec<u8>, Vec<u8>> {
    // `searchpath` replaces the whole `sep` string (`luaL_gsub`), and an
    // empty separator replaces nothing.
    let name = replace(name, sep, dirsep);
    let pathname = replace(path, &[PATH_MARK], &name);
    for candidate in pathname.split(|&b| b == PATH_SEP) {
        if readable(candidate) {
            return Ok(candidate.to_vec());
        }
    }
    let mut message = b"no file '".to_vec();
    message.extend_from_slice(&replace(&pathname, &[PATH_SEP], b"'\n\tno file '"));
    message.push(b'\'');
    Err(message)
}

/// `package.searchpath(name, path [, sep [, rep]])`: the first readable
/// file, or `nil` and the list of candidates (`ll_searchpath`).
fn searchpath(state: &mut State) -> Result<usize, LuaError> {
    let name = state.check_string(1)?;
    let path = state.check_string(2)?;
    let sep = state.opt_string(3, Some(b"."))?.unwrap_or_default();
    let dirsep = state
        .opt_string(4, Some(&[DIRSEP][..]))?
        .unwrap_or_default();
    match find_path(&name, &path, &sep, &dirsep) {
        Ok(file) => {
            let value = state.string_value(&file);
            state.push(value)?;
            Ok(1)
        }
        Err(message) => {
            state.push(Value::Nil)?;
            let value = state.string_value(&message);
            state.push(value)?;
            Ok(2)
        }
    }
}

/// `package.loadlib(path, init)`: reports the failure of a build without
/// dynamic libraries (`ll_loadlib` with the fallback `lsys_load`): `nil`,
/// `DLMSG` and `"absent"`.
fn loadlib(state: &mut State) -> Result<usize, LuaError> {
    let _path = state.check_string(1)?;
    let _init = state.check_string(2)?;
    state.push(Value::Nil)?;
    let message = state.string_value(DLMSG);
    state.push(message)?;
    let where_ = state.string_value(b"absent");
    state.push(where_)?;
    Ok(3)
}

/// `require(name)`: runs the first searcher that finds a loader, calls it
/// and records its result in `package.loaded` (`ll_require`). Returns the
/// module and the loader data.
fn require(state: &mut State) -> Result<usize, LuaError> {
    let name = state.check_string(1)?;
    let package = package_upvalue(state)?;
    let func = state.ci().func;
    // `lua_settop(L, 1)`: the name is the only argument.
    let name_value = Value::String(state.heap.new_string(&name));
    state.thread.stack[func + 1] = name_value;
    state.thread.top = func + 2;
    let loaded = state.loaded_table()?;
    let existing = state.heap.table_get(loaded, name_value)?;
    if truthy(existing) {
        state.push(existing)?;
        return Ok(1);
    }
    // `findloader` leaves the loader function and its data on the stack.
    find_loader(state, package, &name)?;
    let loader = state.thread.stack[state.thread.top - 2];
    let data = state.thread.stack[state.thread.top - 1];
    // Call the loader with the name and the loader data, one result.
    let slot = state.thread.top;
    state.check_stack(3)?;
    state.thread.stack[slot] = loader;
    state.thread.stack[slot + 1] = name_value;
    state.thread.stack[slot + 2] = data;
    state.thread.top = slot + 3;
    state.call_noyield(slot, 1)?;
    let result = state.thread.stack[slot];
    if !result.is_nil() {
        state.table_set(loaded, name_value, result)?;
    }
    let mut module = state.heap.table_get(loaded, name_value)?;
    if module.is_nil() {
        module = Value::Boolean(true);
        state.table_set(loaded, name_value, module)?;
    }
    // Return the module and the loader data.
    state.thread.top = func + 2;
    state.push(module)?;
    state.push(data)?;
    Ok(2)
}

/// Tries the searchers in `package.searchers` (`findloader`): leaves the
/// loader and its data on the stack, or raises `module '<name>' not found`
/// with the messages the searchers returned.
fn find_loader(state: &mut State, package: Gc<Table>, name: &[u8]) -> Result<(), LuaError> {
    let searchers = state.raw_get_str(package, "searchers")?;
    let Value::Table(searchers) = searchers else {
        return Err(state.l_error(b"'package.searchers' must be a table"));
    };
    let name_value = Value::String(state.heap.new_string(name));
    let mut message = b"\n\t".to_vec();
    let mut i: i64 = 1;
    loop {
        let searcher = state.heap.table_get(searchers, Value::Integer(i))?;
        if searcher.is_nil() {
            message.truncate(message.len() - 2); // remove the last prefix
            let mut text = b"module '".to_vec();
            text.extend_from_slice(name);
            text.extend_from_slice(b"' not found:");
            text.extend_from_slice(&message);
            return Err(state.l_error(&text));
        }
        let slot = state.thread.top;
        let root_name = state.rust_roots.add(name_value);
        let root_searcher = searcher.gc_ref().map(|_| state.rust_roots.add(searcher));
        let res = state.check_stack(3);
        if let Some(r) = root_searcher {
            state.rust_roots.remove(r);
        }
        state.rust_roots.remove(root_name);
        res?;
        state.thread.stack[slot] = searcher;
        state.thread.stack[slot + 1] = name_value;
        state.thread.top = slot + 2;
        state.call_noyield(slot, 2)?;
        let loader = state.thread.stack[slot];
        if is_function(loader) {
            state.thread.top = slot + 2;
            return Ok(());
        }
        if let Value::String(s) = loader {
            message.extend_from_slice(state.heap.get(s)?.as_bytes());
            message.extend_from_slice(b"\n\t");
        }
        state.thread.top = slot;
        i += 1;
    }
}

/// The first searcher: `package.preload[name]` (`searcher_preload`).
fn searcher_preload(state: &mut State) -> Result<usize, LuaError> {
    let name = state.check_string(1)?;
    let preload = state.preload_table()?;
    let key = Value::String(state.heap.new_string(&name));
    let loader = state.heap.table_get(preload, key)?;
    if loader.is_nil() {
        let mut message = b"no field package.preload['".to_vec();
        message.extend_from_slice(&name);
        message.extend_from_slice(b"']");
        let value = state.string_value(&message);
        state.push(value)?;
        Ok(1)
    } else {
        state.push(loader)?;
        let value = state.string_value(b":preload:");
        state.push(value)?;
        Ok(2)
    }
}

/// The Lua searcher: a file from `package.path`, loaded as a chunk
/// (`searcher_Lua`).
fn searcher_lua(state: &mut State) -> Result<usize, LuaError> {
    let name = state.check_string(1)?;
    match find_file(state, &name, "path")? {
        Err(message) => {
            let value = state.string_value(&message);
            state.push(value)?;
            Ok(1)
        }
        Ok(filename) => check_load(state, &name, &filename),
    }
}

/// The C searcher: a file from `package.cpath`; C modules are not
/// supported (`searcher_C`).
fn searcher_c(state: &mut State) -> Result<usize, LuaError> {
    let name = state.check_string(1)?;
    match find_file(state, &name, "cpath")? {
        Err(message) => {
            let value = state.string_value(&message);
            state.push(value)?;
            Ok(1)
        }
        Ok(filename) => Err(c_unsupported(state, &name, &filename)),
    }
}

/// The root C searcher: for `a.b`, the root module `a` from
/// `package.cpath`; C modules are not supported (`searcher_Croot`).
fn searcher_croot(state: &mut State) -> Result<usize, LuaError> {
    let name = state.check_string(1)?;
    let Some(dot) = name.iter().position(|&b| b == b'.') else {
        return Ok(0); // the module is a root
    };
    let root = &name[..dot];
    match find_file(state, root, "cpath")? {
        Err(message) => {
            let value = state.string_value(&message);
            state.push(value)?;
            Ok(1)
        }
        Ok(filename) => Err(c_unsupported(state, &name, &filename)),
    }
}

/// The error of a C module that exists but cannot be loaded (`checkload`
/// with the failure of `lsys_load`).
fn c_unsupported(state: &mut State, name: &[u8], filename: &[u8]) -> LuaError {
    let mut text = b"error loading module '".to_vec();
    text.extend_from_slice(name);
    text.extend_from_slice(b"' from file '");
    text.extend_from_slice(filename);
    text.extend_from_slice(b"':\n\t");
    text.extend_from_slice(DLMSG);
    state.l_error(&text)
}

/// The path of `package.<field>` searched for `name` (`findfile`):
/// `Ok(filename)`, or `Err` with the `no file` message.
fn find_file(
    state: &mut State,
    name: &[u8],
    field: &str,
) -> Result<Result<Vec<u8>, Vec<u8>>, LuaError> {
    let package = package_upvalue(state)?;
    let path = state.raw_get_str(package, field)?;
    let path = match path {
        Value::String(s) => state.heap.get(s)?.as_bytes().to_vec(),
        // `lua_tostring` converts numbers (`package.path = 1` works).
        v => match super::debug::as_number(v) {
            Some(n) => {
                let mut bytes = Vec::new();
                crate::number::push_number(&mut bytes, n);
                bytes
            }
            None => {
                let message = alloc::format!("'package.{field}' must be a string");
                return Err(state.l_error(message.as_bytes()));
            }
        },
    };
    Ok(find_path(name, &path, b".", &[DIRSEP][..]))
}

/// Loads a found module file and returns the chunk and the file name, or
/// raises the reference's `error loading module` error (`checkload`).
fn check_load(state: &mut State, name: &[u8], filename: &[u8]) -> Result<usize, LuaError> {
    match state.load_file(Some(filename), b"bt") {
        Ok(f) => {
            state.push(Value::LuaFunction(f))?;
            let value = state.string_value(filename);
            state.push(value)?;
            Ok(2)
        }
        Err(message) => {
            let mut text = b"error loading module '".to_vec();
            text.extend_from_slice(name);
            text.extend_from_slice(b"' from file '");
            text.extend_from_slice(filename);
            text.extend_from_slice(b"':\n\t");
            text.extend_from_slice(&message);
            Err(state.l_error(&text))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{find, insert_default, replace};

    #[test]
    fn the_default_path_replaces_a_double_separator() {
        assert_eq!(insert_default(b"a/?.lua", "D"), b"a/?.lua");
        assert_eq!(insert_default(b";;", "D"), b"D");
        assert_eq!(insert_default(b"a;;b", "D"), b"a;D;b");
        assert_eq!(insert_default(b";;b", "D"), b"D;b");
        assert_eq!(insert_default(b"a;;", "D"), b"a;D");
    }

    #[test]
    fn path_marks_and_separators_are_replaced_literally() {
        assert_eq!(replace(b"a.b.c", b".", b"/"), b"a/b/c");
        assert_eq!(replace(b"??", b"?", b"x"), b"xx");
        assert_eq!(find(b"a;;b", b";;"), Some(1));
        assert_eq!(find(b"a;;b", b"x"), None);
    }

    /// An empty needle or one longer than the haystack is not found: this
    /// is the `find` branch an empty `LUA_PATH` reaches.
    #[test]
    fn find_rejects_empty_and_oversized_needles() {
        assert_eq!(find(b"", b";;"), None);
        assert_eq!(find(b"", b""), None);
        assert_eq!(find(b"a", b"ab"), None);
        assert_eq!(insert_default(b"", "D"), b"");
    }
}
