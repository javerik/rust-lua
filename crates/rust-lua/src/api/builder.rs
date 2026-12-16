//! Builder for configuring a [`Lua`] state.

use alloc::vec::Vec;

use super::{Lua, StdLib};
use crate::vm::{BASIC_STACK_SIZE, LUAI_MAXCCALLS, LUAI_MAXSTACK, MIN_C_CALLS};

/// Configures a [`Lua`] state before it is created.
///
/// Get one from [`Lua::builder`] (or [`Default::default`]). Without further
/// options, [`build`](Self::build) opens all standard libraries and uses the
/// reference Lua 5.5 limits, behaving like [`Lua::new`].
///
/// ```
/// use rust_lua::{Lua, StdLib};
///
/// let mut lua = Lua::builder().libs([StdLib::Base]).build();
/// assert_eq!(lua.eval::<bool>("return print ~= nil").unwrap(), true);
/// assert_eq!(lua.eval::<bool>("return math == nil").unwrap(), true);
/// ```
#[derive(Debug, Clone)]
pub struct LuaBuilder {
    libs: Option<Vec<StdLib>>,
    memory_limit: Option<usize>,
    max_c_calls: u32,
    max_lua_stack: usize,
}

impl Default for LuaBuilder {
    fn default() -> Self {
        Self {
            libs: None,
            memory_limit: None,
            max_c_calls: LUAI_MAXCCALLS,
            max_lua_stack: LUAI_MAXSTACK,
        }
    }
}

impl LuaBuilder {
    /// Sets the standard libraries that [`build`](Self::build) opens,
    /// replacing any previous selection.
    ///
    /// Pass an empty iterator to build a bare state without any standard
    /// libraries, like [`Lua::empty`].
    ///
    /// ```
    /// use rust_lua::{Lua, StdLib, Value};
    ///
    /// let mut bare = Lua::builder().libs([]).build();
    /// assert_eq!(bare.eval::<Value>("return print").unwrap(), Value::Nil);
    ///
    /// let mut with_math = Lua::builder().libs([StdLib::Base, StdLib::Math]).build();
    /// assert_eq!(with_math.eval::<i64>("return math.max(3, 7)").unwrap(), 7);
    /// ```
    pub fn libs(mut self, libs: impl IntoIterator<Item = StdLib>) -> Self {
        self.libs = Some(libs.into_iter().collect());
        self
    }

    /// Sets a soft memory limit, in bytes, for the [`Lua`] state.
    ///
    /// The limit is enforced against the interpreter's heap estimate
    /// ([`Lua::used_memory`]). When an operation would exceed the limit,
    /// the interpreter runs an emergency full garbage collection without
    /// calling `__gc` finalizers; if usage is still above the limit, it
    /// raises a catchable `not enough memory` error
    /// ([`ErrorKind::Memory`](crate::ErrorKind::Memory)) without running
    /// any message handler or building a traceback.
    ///
    /// Because the limit applies to an estimate (for example, arena slab
    /// growth, `Vec` doubling transients, and small allocations between checks
    /// are not included), actual memory use can transiently overshoot the
    /// configured limit by a bounded margin. On `riscv32imc-unknown-none-elf`
    /// with `embedded-alloc`, true heap use is ~1.9x the estimate at rest and
    /// peaks at ~2.0x the configured limit during incremental table/string
    /// growth (while pre-checked bulk allocations such as `string.rep` stay
    /// below the limit); see `docs/embedded.md`. Budget roughly 2.5x headroom
    /// in the physical heap pool, as a real failure of the global allocator
    /// still aborts the process.
    ///
    /// Without calling this method, no memory limit is enforced.
    ///
    /// ```
    /// use rust_lua::{ErrorKind, Lua};
    ///
    /// let mut lua = Lua::builder().memory_limit(128 * 1024).build();
    /// let err = lua.exec("return string.rep('a', 1000000)").unwrap_err();
    /// assert_eq!(err.kind(), ErrorKind::Memory);
    /// assert_eq!(err.message(), "not enough memory");
    /// assert_eq!(err.traceback(), None);
    /// // The state remains usable after an out-of-memory error.
    /// assert_eq!(lua.eval::<i64>("return 1 + 1").unwrap(), 2);
    /// ```
    pub fn memory_limit(mut self, bytes: usize) -> Self {
        self.memory_limit = Some(bytes);
        self
    }

    /// Sets the maximum depth of nested calls that use the Rust stack
    /// (`LUAI_MAXCCALLS`).
    ///
    /// Defaults to `200`, the reference Lua 5.5 limit, and is clamped to
    /// `20..=200`. Lowering this limit keeps re-entrant recursion (metamethods,
    /// `pcall`/`xpcall`, `string.gsub` callbacks, coroutine resumes, nested
    /// parsing, binary-chunk loading, and pattern matching) within smaller
    /// Rust stacks, raising the reference Lua errors (`C stack overflow`,
    /// `error in error handling`, `pattern too complex`, or `bad binary format
    /// (too many nested functions)`).
    ///
    /// ```
    /// use rust_lua::Lua;
    ///
    /// let mut lua = Lua::builder().max_c_calls(20).build();
    /// let (ok, err): (bool, String) = lua
    ///     .eval("local function f() return pcall(f) end; local r = {f()}; return r[#r - 1], r[#r]")
    ///     .unwrap();
    /// assert!(!ok);
    /// assert_eq!(err, "C stack overflow");
    /// ```
    pub fn max_c_calls(mut self, max_c_calls: usize) -> Self {
        self.max_c_calls = max_c_calls.clamp(MIN_C_CALLS as usize, LUAI_MAXCCALLS as usize) as u32;
        self
    }

    /// Sets the maximum Lua value-stack size, in 16-byte slots
    /// (`LUAI_MAXSTACK`).
    ///
    /// Defaults to `1_000_000`, the reference Lua 5.5 limit, and is clamped to
    /// `40..=1_000_000` (it can only be lowered, down to `BASIC_STACK_SIZE` so
    /// a state can boot and cleanly raise `stack overflow`). Exceeding the
    /// limit ends in `stack overflow` (or the reference library-specific error
    /// for `string.byte`, `utf8.codepoint`, `table.unpack`, and
    /// `coroutine.resume`).
    ///
    /// ```
    /// use rust_lua::Lua;
    ///
    /// let mut lua = Lua::builder().max_lua_stack(128).build();
    /// let (ok, err): (bool, String) = lua
    ///     .eval("local function rec() return 1 + rec() end; return pcall(rec)")
    ///     .unwrap();
    /// assert!(!ok);
    /// assert!(err.ends_with("stack overflow"), "{err}");
    /// ```
    pub fn max_lua_stack(mut self, slots: usize) -> Self {
        self.max_lua_stack = slots.clamp(BASIC_STACK_SIZE, LUAI_MAXSTACK);
        self
    }

    /// Creates the [`Lua`] state with the configured options.
    ///
    /// ```
    /// use rust_lua::Lua;
    ///
    /// let mut lua = Lua::builder().build();
    /// assert_eq!(lua.eval::<i64>("return 6 * 7").unwrap(), 42);
    /// ```
    pub fn build(self) -> Lua {
        let mut lua = Lua::empty();
        lua.state.set_max_c_calls(self.max_c_calls);
        lua.state.max_lua_stack = self.max_lua_stack;
        match self.libs {
            Some(libs) => {
                lua.open_libs(libs);
            }
            None => {
                lua.open_libs(StdLib::ALL);
            }
        }
        if let Some(limit) = self.memory_limit {
            lua.state.heap.set_memory_limit(Some(limit));
        }
        lua
    }
}

#[cfg(all(test, feature = "compiler", feature = "libs"))]
mod tests {
    use super::*;
    use crate::Value;

    #[test]
    fn default_builder_opens_all_standard_libraries() {
        let mut lua = Lua::builder().build();
        for name in [
            "print",
            "package",
            "coroutine",
            "string",
            "table",
            "math",
            "utf8",
            "debug",
        ] {
            let expr = alloc::format!("return {name} ~= nil");
            assert!(
                lua.eval::<bool>(expr.as_str()).unwrap(),
                "{name} should be opened by Lua::builder().build()"
            );
        }
        #[cfg(feature = "std")]
        for name in ["io", "os"] {
            let expr = alloc::format!("return {name} ~= nil");
            assert!(
                lua.eval::<bool>(expr.as_str()).unwrap(),
                "{name} should be opened with std"
            );
        }

        let mut via_default = LuaBuilder::default().build();
        assert!(via_default.eval::<bool>("return print ~= nil").unwrap());
    }

    #[test]
    fn libs_selects_and_replaces_libraries() {
        let mut bare = Lua::builder().libs([]).build();
        assert_eq!(bare.eval::<Value>("return print").unwrap(), Value::Nil);

        let mut selected = Lua::builder()
            .libs([StdLib::Math])
            .libs([StdLib::Base, StdLib::Table])
            .build();
        assert!(selected.eval::<bool>("return print ~= nil").unwrap());
        assert!(selected.eval::<bool>("return table ~= nil").unwrap());
        assert!(selected.eval::<bool>("return math == nil").unwrap());
    }

    #[test]
    fn memory_limit_reports_memory_error_without_traceback_and_recovers() {
        use crate::ErrorKind;

        let baseline = Lua::new().used_memory();
        let mut lua = Lua::builder().memory_limit(baseline + 64 * 1024).build();
        assert!(lua.used_memory() > 0);

        let err = lua
            .exec("local function f() return string.rep('a', 1000000) end f()")
            .unwrap_err();
        assert_eq!(err.kind(), ErrorKind::Memory);
        assert_eq!(err.message(), "not enough memory");
        assert_eq!(err.traceback(), None);

        // State remains usable after an uncaught OOM.
        assert_eq!(lua.eval::<i64>("return 40 + 2").unwrap(), 42);

        // `used_memory()` grows with allocations and shrinks after GC.
        let before = lua.used_memory();
        lua.exec("buf = string.rep('z', 16384)").unwrap();
        assert!(lua.used_memory() >= before + 16384);
        lua.exec("buf = nil").unwrap();
        lua.collect_garbage();
        assert!(lua.used_memory() < before + 16384);

        // A zero limit builds cleanly and fails on execution.
        let mut zero = Lua::builder().memory_limit(0).build();
        let err = zero.exec("local t = {}").unwrap_err();
        assert_eq!(err.kind(), ErrorKind::Memory);
        assert_eq!(err.message(), "not enough memory");
        assert_eq!(err.traceback(), None);
    }

    #[test]
    fn public_table_set_respects_memory_limit() {
        use crate::ErrorKind;

        let baseline = Lua::builder().libs([]).build().used_memory();
        let mut lua = Lua::builder()
            .libs([])
            .memory_limit(baseline + 8 * 1024)
            .build();
        let table = lua.create_table();
        let mut hit_oom = false;
        for i in 1..=10_000_i64 {
            if let Err(err) = table.set(&mut lua, i, i) {
                assert_eq!(err.kind(), ErrorKind::Memory);
                assert_eq!(err.message(), "not enough memory");
                assert_eq!(err.traceback(), None);
                hit_oom = true;
                break;
            }
        }
        assert!(
            hit_oom,
            "expected table.set to hit the configured memory limit"
        );
    }

    #[test]
    fn max_c_calls_defaults_and_clamps() {
        assert_eq!(Lua::builder().build().state.max_c_calls, 200);
        assert_eq!(Lua::builder().max_c_calls(0).build().state.max_c_calls, 20);
        assert_eq!(Lua::builder().max_c_calls(19).build().state.max_c_calls, 20);
        assert_eq!(Lua::builder().max_c_calls(20).build().state.max_c_calls, 20);
        assert_eq!(Lua::builder().max_c_calls(25).build().state.max_c_calls, 25);
        assert_eq!(
            Lua::builder().max_c_calls(200).build().state.max_c_calls,
            200
        );
        assert_eq!(
            Lua::builder().max_c_calls(201).build().state.max_c_calls,
            200
        );
        assert_eq!(
            Lua::builder()
                .max_c_calls(usize::MAX)
                .build()
                .state
                .max_c_calls,
            200
        );
    }

    #[test]
    fn max_lua_stack_defaults_and_clamps() {
        assert_eq!(Lua::builder().build().state.max_lua_stack, LUAI_MAXSTACK);
        assert_eq!(
            Lua::builder().max_lua_stack(0).build().state.max_lua_stack,
            BASIC_STACK_SIZE
        );
        assert_eq!(
            Lua::builder()
                .max_lua_stack(BASIC_STACK_SIZE - 1)
                .build()
                .state
                .max_lua_stack,
            BASIC_STACK_SIZE
        );
        assert_eq!(
            Lua::builder().max_lua_stack(64).build().state.max_lua_stack,
            64
        );
        assert_eq!(
            Lua::builder()
                .max_lua_stack(LUAI_MAXSTACK + 1)
                .build()
                .state
                .max_lua_stack,
            LUAI_MAXSTACK
        );
        assert_eq!(
            Lua::builder()
                .max_lua_stack(usize::MAX)
                .build()
                .state
                .max_lua_stack,
            LUAI_MAXSTACK
        );
    }

    /// Builds a binary chunk with `depth` nested functions inside the main chunk.
    fn dumped_nested_functions(depth: usize) -> Vec<u8> {
        let mut src = alloc::string::String::new();
        for _ in 0..depth {
            src.push_str("return function() ");
        }
        src.push_str("return 1");
        for _ in 0..depth {
            src.push_str(" end");
        }
        let block = crate::parse::parse(crate::lex::Lexer::new(src.as_bytes(), b"=nest")).unwrap();
        let proto = crate::compile::compile(&block, b"=nest").unwrap();
        crate::compile::dump::dump(&proto, true)
    }

    #[test]
    fn max_c_calls_applies_to_all_recursion_sites() {
        let mut lua = Lua::builder().max_c_calls(20).build();

        // 1. VM pcall nesting & headroom (including non-multiple-of-10 headroom below).
        let (n, err): (i64, alloc::string::String) = lua
            .eval(
                r#"
                local n = 0
                local function nest() n = n + 1 return pcall(nest) end
                local r = {nest()}
                return n, r[#r]
                "#,
            )
            .unwrap();
        assert!(n < 25, "expected pcall to stop near 20, got {n}");
        assert_eq!(err, "C stack overflow");

        let (ok, err): (bool, alloc::string::String) =
            lua.eval("return xpcall(error, error)").unwrap();
        assert!(!ok);
        assert_eq!(err, "error in error handling");

        // Non-multiple-of-10 limit still gives error-handling headroom (not 0).
        let mut lua25 = Lua::builder().max_c_calls(25).build();
        let (ok, err): (bool, alloc::string::String) = lua25
            .eval(
                r#"
                local calls = 0
                local function nest()
                    return xpcall(nest, function(m) calls = calls + 1 return m end)
                end
                local r = {nest()}
                assert(calls >= 1)
                return r[#r - 1], r[#r]
                "#,
            )
            .unwrap();
        assert!(!ok);
        assert_eq!(err, "C stack overflow");

        // 2. Metamethod recursion (__index).
        let (ok, err): (bool, alloc::string::String) = lua
            .eval(
                r#"
                local t = setmetatable({}, {__index = function(t, k) return t[k] end})
                return pcall(function() return t.x end)
                "#,
            )
            .unwrap();
        assert!(!ok);
        assert!(err.ends_with("C stack overflow"), "{err}");

        // 3. Coroutine resume and wrap recursion.
        let (depth, ok, err): (i64, bool, alloc::string::String) = lua
            .eval(
                r#"
                local depth = 0
                local function nest()
                    depth = depth + 1
                    local ok, e = coroutine.resume(coroutine.create(nest))
                    if not ok then error(e, 0) end
                end
                local ok, err = pcall(nest)
                return depth, ok, err
                "#,
            )
            .unwrap();
        assert!(depth < 25, "expected coroutine depth near 20, got {depth}");
        assert!(!ok);
        assert_eq!(err, "C stack overflow");

        // 4. Parser nesting via both Lua::load and Lua's built-in load().
        let deep_parens = alloc::format!("return {}1{}", "(".repeat(25), ")".repeat(25));
        let err = lua.load(deep_parens.as_str()).eval::<i64>().unwrap_err();
        assert_eq!(err.message(), "C stack overflow");

        let (loaded, err): (Value, alloc::string::String) = lua
            .eval(r#"return load("return " .. string.rep("(", 25) .. "1" .. string.rep(")", 25))"#)
            .unwrap();
        assert_eq!(loaded, Value::Nil);
        assert_eq!(err, "C stack overflow");

        // 5. Binary-chunk undump nesting via Lua::load, Lua load(string), and load(reader).
        let ok_bin = dumped_nested_functions(20);
        assert!(lua.load(&ok_bin).into_function().is_ok());

        let too_deep_bin = dumped_nested_functions(21);
        let err = lua
            .load(&too_deep_bin)
            .set_name("=deep")
            .into_function()
            .unwrap_err();
        assert_eq!(
            err.message(),
            "deep: bad binary format (too many nested functions)"
        );

        lua.set_global("bin", too_deep_bin).unwrap();
        let (loaded, err): (Value, alloc::string::String) =
            lua.eval("return load(bin, '=deep', 'b')").unwrap();
        assert_eq!(loaded, Value::Nil);
        assert_eq!(err, "deep: bad binary format (too many nested functions)");

        let (loaded, err): (Value, alloc::string::String) = lua
            .eval(
                r#"
                local i = 1
                local function reader()
                    if i > #bin then return nil end
                    local s = string.sub(bin, i, i + 6)
                    i = i + 7
                    return s
                end
                return load(reader, '=deep', 'b')
                "#,
            )
            .unwrap();
        assert_eq!(loaded, Value::Nil);
        assert_eq!(err, "deep: bad binary format (too many nested functions)");

        // 6. Pattern matching (find, match, gmatch, gsub).
        let (a, b): (i64, i64) = lua
            .eval(r#"return string.find(string.rep("a", 20), string.rep("a?", 19))"#)
            .unwrap();
        assert_eq!((a, b), (1, 19));

        for expr in [
            r#"return pcall(string.find, string.rep("a", 20), string.rep("a?", 20))"#,
            r#"return pcall(string.match, string.rep("a", 20), string.rep("a-", 20) .. "$")"#,
            r#"return pcall(function() for m in string.gmatch(string.rep("a", 20), string.rep("a?", 20)) do end end)"#,
            r#"return pcall(string.gsub, string.rep("a", 20), string.rep("a?", 20), "")"#,
        ] {
            let (ok, err): (bool, alloc::string::String) = lua.eval(expr).unwrap();
            assert!(!ok, "expected failure for {expr}");
            assert!(err.ends_with("pattern too complex"), "{expr}: {err}");
        }
    }

    #[test]
    fn max_lua_stack_applies_to_all_stack_sites() {
        // Clamped minimum (40 slots) can still boot, run code, overflow cleanly, and recover.
        let mut min_lua = Lua::builder().max_lua_stack(0).build();
        assert_eq!(min_lua.eval::<i64>("return 1 + 2").unwrap(), 3);
        let (ok, err): (bool, alloc::string::String) = min_lua
            .eval("local function f() return 1 + f() end; return pcall(f)")
            .unwrap();
        assert!(!ok);
        assert!(err.ends_with("stack overflow"), "{err}");
        // Recovered after shrink_stack.
        let (ok2, err2): (bool, alloc::string::String) = min_lua
            .eval("local function f() return 1 + f() end; return pcall(f)")
            .unwrap();
        assert!(!ok2);
        assert!(err2.ends_with("stack overflow"), "{err2}");

        // Lowered stack limit (100 slots) applies to recursion, string.byte,
        // utf8.codepoint, table.unpack, and coroutine.resume.
        let mut lua = Lua::builder().max_lua_stack(100).build();

        let (depth, ok, err): (i64, bool, alloc::string::String) = lua
            .eval(
                r#"
                local d = 0
                local function rec() d = d + 1 return 1 + rec() end
                local ok, err = pcall(rec)
                return d, ok, err
                "#,
            )
            .unwrap();
        assert!(!ok);
        assert!(err.ends_with("stack overflow"), "{err}");
        assert!(depth < 100, "expected depth < 100, got {depth}");

        let (ok, err): (bool, alloc::string::String) = lua
            .eval(r#"return pcall(string.byte, string.rep("x", 100), 1, 100)"#)
            .unwrap();
        assert!(!ok);
        assert!(
            err.ends_with("stack overflow (string slice too long)"),
            "{err}"
        );

        let (ok, err): (bool, alloc::string::String) = lua
            .eval(r#"return pcall(utf8.codepoint, string.rep("x", 100), 1, 100)"#)
            .unwrap();
        assert!(!ok);
        assert!(
            err.ends_with("stack overflow (string slice too long)"),
            "{err}"
        );

        let (ok, err): (bool, alloc::string::String) = lua
            .eval(
                r#"
                local t = {}
                for i = 1, 100 do t[i] = i end
                return pcall(table.unpack, t, 1, 100)
                "#,
            )
            .unwrap();
        assert!(!ok);
        assert!(err.ends_with("too many results to unpack"), "{err}");

        // Coroutine resume argument and result limits, plus exact-boundary resize.
        // The coroutine recurses to consume stack slots and yields; passing 70 args
        // fits on the caller's stack for `table.unpack` but exceeds `co`'s room.
        let (ok, err): (bool, alloc::string::String) = lua
            .eval(
                r#"
                local t = {}
                for i = 1, 70 do t[i] = i end
                local function hold(n)
                    if n > 0 then return 1 + hold(n - 1) end
                    coroutine.yield()
                end
                local co = coroutine.create(function() hold(25) end)
                assert(coroutine.resume(co))
                return coroutine.resume(co, table.unpack(t, 1, 70))
                "#,
            )
            .unwrap();
        assert!(!ok);
        assert_eq!(err, "too many arguments to resume");

        // Exact boundary: moving args right up to max_lua_stack - EXTRA_STACK
        // must not resize stack_size() past max_lua_stack.
        let (ok, err): (bool, alloc::string::String) = lua
            .eval(
                r#"
                local t = {}
                for i = 1, 60 do t[i] = i end
                local function hold(n)
                    if n > 0 then
                        local a, b = hold(n - 1)
                        return a, b
                    end
                    coroutine.yield()
                    local function rec() return 1 + rec() end
                    return pcall(rec)
                end
                local co = coroutine.create(function() return hold(10) end)
                assert(coroutine.resume(co))
                local ok, inner_ok, inner_err = coroutine.resume(co, table.unpack(t, 1, 60))
                assert(ok, inner_ok)
                return inner_ok, inner_err
                "#,
            )
            .unwrap();
        assert!(!ok);
        assert!(
            err.ends_with("stack overflow"),
            "expected stack overflow (not error in error handling), got {err}"
        );

        // Coroutine returning more results than fit on the resumer's stack.
        let (ok, err): (bool, alloc::string::String) = lua
            .eval(
                r#"
                local co = coroutine.create(function()
                    local t = {}
                    for i = 1, 70 do t[i] = i end
                    return table.unpack(t, 1, 70)
                end)
                local function fill(n)
                    if n > 0 then
                        local a, b = fill(n - 1)
                        return a, b
                    end
                    return coroutine.resume(co)
                end
                local ok, err = fill(25)
                return ok, err
                "#,
            )
            .unwrap();
        assert!(!ok);
        assert_eq!(err, "too many results to resume");
    }

    /// With `max_c_calls(20)`, recursion through `__index`, `pcall`,
    /// `string.gsub` callbacks, coroutines, nested parentheses, binary chunks,
    /// and patterns ends in a Lua error on a 256 KiB thread in a debug build.
    #[cfg(feature = "std")]
    #[test]
    fn small_256k_stack_with_max_c_calls_20() {
        let handle = std::thread::Builder::new()
            .name("lua-256k-stack".into())
            .stack_size(256 * 1024)
            .spawn(|| {
                let mut lua = Lua::builder().max_c_calls(20).build();

                // 1. __index metamethod recursion
                let (ok, err): (bool, alloc::string::String) = lua
                    .eval(
                        r#"
                        local t = setmetatable({}, {__index = function(t, k) return t[k] end})
                        return pcall(function() return t.x end)
                        "#,
                    )
                    .unwrap();
                assert!(!ok);
                assert!(err.ends_with("C stack overflow"), "__index: {err}");

                // 2. pcall recursion
                let (ok, err): (bool, alloc::string::String) = lua
                    .eval(
                        r#"
                        local function nest() return pcall(nest) end
                        local r = {nest()}
                        return r[#r - 1], r[#r]
                        "#,
                    )
                    .unwrap();
                assert!(!ok);
                assert_eq!(err, "C stack overflow");

                // 3. string.gsub callback recursion (with deep pattern at each level)
                let (ok, err): (bool, alloc::string::String) = lua
                    .eval(
                        r#"
                        local subject = string.rep("a", 20)
                        local deep = string.rep("a?", 19)
                        local function nest(c)
                            assert(string.find(subject, deep))
                            return (string.gsub(c, ".", nest))
                        end
                        return pcall(nest, "a")
                        "#,
                    )
                    .unwrap();
                assert!(!ok);
                assert!(err.ends_with("C stack overflow"), "gsub: {err}");

                // 4. Coroutine recursion (resume and wrap)
                let (ok, err): (bool, alloc::string::String) = lua
                    .eval(
                        r#"
                        local function res()
                            return coroutine.resume(coroutine.create(res))
                        end
                        local r = {res()}
                        return r[#r - 1], r[#r]
                        "#,
                    )
                    .unwrap();
                assert!(!ok);
                assert_eq!(err, "C stack overflow");

                let (ok, err): (bool, alloc::string::String) = lua
                    .eval(
                        r#"
                        local function wnest(n)
                            if n == 0 then return "bottom" end
                            return coroutine.wrap(wnest)(n - 1)
                        end
                        return pcall(wnest, 50)
                        "#,
                    )
                    .unwrap();
                assert!(!ok);
                assert!(err.ends_with("C stack overflow"), "wrap: {err}");

                // 5. Nested parentheses (both Lua::load and Lua's load())
                let parens = alloc::format!("return {}1{}", "(".repeat(25), ")".repeat(25));
                let err = lua.load(parens.as_str()).into_function().unwrap_err();
                assert_eq!(err.message(), "C stack overflow");

                let (f, err): (Value, alloc::string::String) = lua
                    .eval(
                        r#"return load("return " .. string.rep("(", 25) .. "1" .. string.rep(")", 25))"#,
                    )
                    .unwrap();
                assert_eq!(f, Value::Nil);
                assert_eq!(err, "C stack overflow");

                // 6. Patterns
                let (ok, err): (bool, alloc::string::String) = lua
                    .eval(r#"return pcall(string.find, string.rep("a", 25), string.rep("a?", 25))"#)
                    .unwrap();
                assert!(!ok);
                assert!(err.ends_with("pattern too complex"), "pattern: {err}");
            })
            .expect("spawn 256 KiB stack thread");
        handle.join().expect("256 KiB stack thread panicked");
    }
}
