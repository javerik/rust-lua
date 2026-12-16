//! Smoke test suite executed inside QEMU on `riscv32imc-unknown-none-elf`.

use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::RefCell;

use rust_lua::{ErrorKind, Lua};

use crate::allocator::ALLOCATOR;
#[cfg(feature = "full")]
use crate::stack;
use crate::uart_println;

/// A single Lua snippet compared byte-for-byte with embedded `lua5.5` output.
#[cfg(feature = "full")]
pub struct StdoutCase {
    pub name: &'static str,
    pub source: &'static str,
    pub expected: &'static str,
}

/// Embedded `lua5.5` 5.5.1 reference outputs for the smoke suite.
#[cfg(feature = "full")]
pub const STDOUT_CASES: &[StdoutCase] = &[
    StdoutCase {
        name: "integer_keys",
        source: r#"
local t = {}
local k1 = (1 << 32) + 1
local k2 = (1 << 32) + 2
local k3 = (1 << 50) + 7
local k4 = -((1 << 40) + 3)
t[1] = "one"
t[2] = "two"
t[k1] = "hi1"
t[k2] = "hi2"
t[k3] = "hi3"
t[k4] = "neg"
print(t[1], t[2], t[k1], t[k2], t[k3], t[k4])
print(t[(1 << 32) + 1] == "hi1", t[1] == "one", t[(1 << 33) + 1] == nil)
"#,
        expected: "one\ttwo\thi1\thi2\thi3\tneg\ntrue\ttrue\ttrue\n",
    },
    StdoutCase {
        name: "string_pack",
        source: r#"
local s = string.pack("<I4i8d>H", 0x12345678, -9000000000000, 3.25, 0xABCD)
print(#s, string.packsize("<I4i8d>H"))
local a, b, c, d, nxt = string.unpack("<I4i8d>H", s)
print(string.format("0x%X", a), b, c, string.format("0x%X", d), nxt)
local p = string.pack("z s1", "lua55", "ok")
local s1, s2 = string.unpack("z s1", p)
print(s1, s2)
"#,
        expected: "22\t22\n0x12345678\t-9000000000000\t3.25\t0xABCD\t23\nlua55\tok\n",
    },
    StdoutCase {
        name: "integer_wraparound",
        source: r#"
local max, min = math.maxinteger, math.mininteger
print(max, min)
print(max + 1 == min, min - 1 == max, -min == min)
print(min // -1 == min, min % -1 == 0)
print(string.format("0x%016X", ~0), (1 << 63) == min, (min >> 63) == 1)
"#,
        expected: "9223372036854775807\t-9223372036854775808\ntrue\ttrue\ttrue\ntrue\ttrue\n0xFFFFFFFFFFFFFFFF\ttrue\ttrue\n",
    },
    StdoutCase {
        name: "format_14g",
        source: r#"
for _, x in ipairs({0.0, 1.5, 1/3, math.pi, 1e-5, 1e14, -123456.789012345, 2.0^53}) do
  print(string.format("%.14g", x))
end
"#,
        expected: "0\n1.5\n0.33333333333333\n3.1415926535898\n1e-05\n1e+14\n-123456.78901235\n9.007199254741e+15\n",
    },
    StdoutCase {
        name: "libm_math",
        source: r#"
local function fmt(x) return string.format("%.10g", x) end
print(fmt(math.sin(math.pi / 6)), fmt(math.cos(math.pi / 3)))
print(fmt(math.tan(math.pi / 4)), fmt(math.atan(1, 1) * 4))
print(fmt(math.exp(1)), fmt(math.log(math.exp(3))), fmt(math.log(1000, 10)))
print(fmt(math.sqrt(2)), fmt(2.0 ^ 10.5))
local i, f = math.modf(-3.75)
print(i, fmt(f), fmt(math.fmod(7.5, 2.0)))
"#,
        expected: "0.5\t0.5\n1\t3.141592654\n2.718281828\t3\t3\n1.414213562\t1448.154688\n-3\t-0.75\t1.5\n",
    },
    StdoutCase {
        name: "coroutines",
        source: r#"
local co = coroutine.create(function(start)
  local a, b = coroutine.yield(start, start * 2)
  return a + b, coroutine.status(coroutine.running())
end)
print(coroutine.status(co))
local ok1, r1, r2 = coroutine.resume(co, 21)
print(ok1, r1, r2, coroutine.status(co))
local ok2, r3, r4 = coroutine.resume(co, 10, 32)
print(ok2, r3, r4, coroutine.status(co))
local gen = coroutine.wrap(function()
  for i = 1, 3 do coroutine.yield(i * i) end
  return "done"
end)
print(gen(), gen(), gen(), gen())
"#,
        expected: "suspended\ntrue\t21\t42\tsuspended\ntrue\t42\trunning\tdead\n1\t4\t9\tdone\n",
    },
    StdoutCase {
        name: "gc_cycle",
        source: r#"
local log = {}
local weak = setmetatable({}, {__mode = "v"})
do
  local a = setmetatable({name = "A"}, {__gc = function(o) log[#log+1] = o.name end})
  local b = setmetatable({name = "B"}, {__gc = function(o) log[#log+1] = o.name end})
  weak.k = {}
  local _ = a, b
end
collectgarbage("collect")
collectgarbage("collect")
print(table.concat(log, ","), weak.k == nil)
"#,
        expected: "B,A\ttrue\n",
    },
    StdoutCase {
        name: "pcall",
        source: r#"
local ok1, v1, v2 = pcall(function(x) return x + 1, x + 2 end, 10)
print(ok1, v1, v2)
local ok2, err2 = pcall(error, "boom", 0)
print(ok2, err2)
local ok3, err3 = xpcall(function() error("inner", 0) end, function(e) return "caught:" .. e end)
print(ok3, err3)
local ok4, err4 = pcall(function() local t = nil; return t.x end)
print(ok4, (err4:find("attempt to index a nil value", 1, true) ~= nil))
"#,
        expected: "true\t11\t12\nfalse\tboom\nfalse\tcaught:inner\nfalse\ttrue\n",
    },
    StdoutCase {
        name: "goto_and_tbc",
        source: r#"
local events = {}
local function guard(name)
  return setmetatable({}, {
    __close = function(_, err)
      events[#events + 1] = name .. ":" .. tostring(err ~= nil)
    end
  })
end
local i = 0
::again::
do
  local g <close> = guard("loop" .. i)
  i = i + 1
  if i < 3 then goto again end
end
local ok, err = pcall(function()
  local a <close> = guard("a")
  local b <close> = guard("b")
  error("stop", 0)
end)
print(ok, err, table.concat(events, ","))
"#,
        expected: "false\tstop\tloop0:false,loop1:false,loop2:false,b:true,a:true\n",
    },
];

/// Runs one stdout-comparison snippet through `Lua::set_stdout`.
#[cfg(feature = "full")]
pub fn run_stdout_case(case: &StdoutCase) -> Result<(), String> {
    let mut lua = Lua::builder().max_c_calls(20).max_lua_stack(512).build();
    let captured = Rc::new(RefCell::new(Vec::new()));
    let sink = Rc::clone(&captured);
    lua.set_stdout(move |bytes| sink.borrow_mut().extend_from_slice(bytes));

    lua.exec(case.source)
        .map_err(|e| format!("lua error: {e}"))?;

    let actual_bytes = captured.borrow();
    let actual = core::str::from_utf8(&actual_bytes)
        .map_err(|_| String::from("stdout was not valid UTF-8"))?;
    if actual != case.expected {
        return Err(format!(
            "stdout mismatch: expected {:?}, got {:?}",
            case.expected, actual
        ));
    }
    Ok(())
}

/// Verifies `C stack overflow` and `stack overflow` are caught cleanly under
/// configured limits with no stack fault, and that the state recovers.
#[cfg(feature = "full")]
pub fn run_c_stack_overflow() -> Result<(), String> {
    let mut lua = Lua::builder().max_c_calls(20).max_lua_stack(256).build();

    // 1. pcall recursion -> C stack overflow
    let (ok, err): (bool, String) = lua
        .eval("local function f() return pcall(f) end; local r = {f()}; return r[#r - 1], r[#r]")
        .map_err(|e| format!("pcall recursion failed: {e}"))?;
    if ok || err != "C stack overflow" {
        return Err(format!(
            "pcall: expected (false, C stack overflow), got ({ok}, {err:?})"
        ));
    }

    // 2. __index metamethod recursion -> C stack overflow
    let (ok, err): (bool, String) = lua
        .eval(
            "local t = setmetatable({}, {__index = function(t, k) return t[k] end}); \
             return pcall(function() return t.x end)",
        )
        .map_err(|e| format!("__index recursion failed: {e}"))?;
    if ok || !err.ends_with("C stack overflow") {
        return Err(format!(
            "__index: expected C stack overflow, got ({ok}, {err:?})"
        ));
    }

    // 3. coroutine.resume recursion -> C stack overflow
    let (ok, err): (bool, String) = lua
        .eval(
            "local function res() return coroutine.resume(coroutine.create(res)) end; \
             local r = {res()}; return r[#r - 1], r[#r]",
        )
        .map_err(|e| format!("coroutine recursion failed: {e}"))?;
    if ok || err != "C stack overflow" {
        return Err(format!(
            "coroutine: expected C stack overflow, got ({ok}, {err:?})"
        ));
    }

    // 4. Nested parentheses in parser -> C stack overflow
    let mut deep = String::from("return ");
    for _ in 0..25 {
        deep.push('(');
    }
    deep.push('1');
    for _ in 0..25 {
        deep.push(')');
    }
    let err = lua
        .load(deep.as_str())
        .into_function()
        .err()
        .ok_or_else(|| String::from("deep parens unexpectedly compiled"))?;
    if err.kind() != ErrorKind::Syntax || err.message() != "C stack overflow" {
        return Err(format!(
            "parser: expected Syntax/C stack overflow, got {:?}/{:?}",
            err.kind(),
            err.message()
        ));
    }

    // 5. Pattern complexity -> pattern too complex
    let (ok, err): (bool, String) = lua
        .eval(r#"return pcall(string.find, string.rep("a", 25), string.rep("a?", 25))"#)
        .map_err(|e| format!("pattern check failed: {e}"))?;
    if ok || !err.ends_with("pattern too complex") {
        return Err(format!(
            "pattern: expected pattern too complex, got ({ok}, {err:?})"
        ));
    }

    // 6. Lua value-stack overflow -> stack overflow
    let (ok, err): (bool, String) = lua
        .eval("local function rec() return 1 + rec() end; return pcall(rec)")
        .map_err(|e| format!("lua stack check failed: {e}"))?;
    if ok || !err.ends_with("stack overflow") {
        return Err(format!(
            "lua stack: expected stack overflow, got ({ok}, {err:?})"
        ));
    }

    // 7. State still works after all limit hits.
    let answer: i64 = lua
        .eval("return 6 * 7")
        .map_err(|e| format!("recovery failed: {e}"))?;
    if answer != 42 {
        return Err(format!("recovery: expected 42, got {answer}"));
    }

    Ok(())
}

/// Verifies `not enough memory` is caught under `memory_limit` and measures
/// the margin between `Lua::used_memory()` and the counting allocator's peak.
#[cfg(feature = "full")]
pub fn run_memory_limit() -> Result<(), String> {
    let baseline_est = {
        let probe = Lua::builder().max_c_calls(20).max_lua_stack(256).build();
        probe.used_memory()
    };

    let limit = baseline_est + 32 * 1024;
    ALLOCATOR.reset_peak();
    let mut lua = Lua::builder()
        .max_c_calls(20)
        .max_lua_stack(256)
        .memory_limit(limit)
        .build();

    let init_est = lua.used_memory();
    let init_true = ALLOCATOR.current_bytes();
    let init_alloc = ALLOCATOR.allocator_used_bytes();
    uart_println!(
        "[qemu-riscv32] METRIC lua_new_baseline estimate={}B true_live={}B allocator_used={}B",
        init_est,
        init_true,
        init_alloc
    );

    // 1. Oversized allocation (`string.rep`) hits ErrorKind::Memory cleanly.
    ALLOCATOR.reset_peak();
    let err = lua
        .exec("return string.rep('a', 200000)")
        .err()
        .ok_or_else(|| String::from("string.rep did not hit memory_limit"))?;
    if err.kind() != ErrorKind::Memory
        || err.message() != "not enough memory"
        || err.traceback().is_some()
    {
        return Err(format!(
            "string.rep: expected Memory/'not enough memory'/None, got {:?}/{:?}/{:?}",
            err.kind(),
            err.message(),
            err.traceback()
        ));
    }
    let rep_est = lua.used_memory();
    let rep_true_peak = ALLOCATOR.peak_bytes();
    let rep_alloc_peak = ALLOCATOR.allocator_peak_bytes();
    uart_println!(
        "[qemu-riscv32] METRIC oom_string_rep limit={}B est_after={}B true_peak={}B alloc_peak={}B",
        limit,
        rep_est,
        rep_true_peak,
        rep_alloc_peak
    );

    // 2. Incremental table + string growth hits ErrorKind::Memory cleanly.
    ALLOCATOR.reset_peak();
    let err = lua
        .exec("local t = {} for i = 1, 100000 do t[i] = string.format('item-%d-payload', i) end")
        .err()
        .ok_or_else(|| String::from("table growth did not hit memory_limit"))?;
    if err.kind() != ErrorKind::Memory
        || err.message() != "not enough memory"
        || err.traceback().is_some()
    {
        return Err(format!(
            "table growth: expected Memory/'not enough memory'/None, got {:?}/{:?}/{:?}",
            err.kind(),
            err.message(),
            err.traceback()
        ));
    }
    let tbl_est = lua.used_memory();
    let tbl_true_peak = ALLOCATOR.peak_bytes();
    let tbl_alloc_peak = ALLOCATOR.allocator_peak_bytes();
    uart_println!(
        "[qemu-riscv32] METRIC oom_table_strings limit={}B est_after={}B true_peak={}B alloc_peak={}B",
        limit,
        tbl_est,
        tbl_true_peak,
        tbl_alloc_peak
    );

    // 3. Pure table-array growth hits ErrorKind::Memory cleanly.
    ALLOCATOR.reset_peak();
    let err = lua
        .exec("local t = {} for i = 1, 100000 do t[i] = i end")
        .err()
        .ok_or_else(|| String::from("pure table growth did not hit memory_limit"))?;
    if err.kind() != ErrorKind::Memory
        || err.message() != "not enough memory"
        || err.traceback().is_some()
    {
        return Err(format!(
            "pure table growth: expected Memory/'not enough memory'/None, got {:?}/{:?}/{:?}",
            err.kind(),
            err.message(),
            err.traceback()
        ));
    }
    let arr_est = lua.used_memory();
    let arr_true_peak = ALLOCATOR.peak_bytes();
    let arr_alloc_peak = ALLOCATOR.allocator_peak_bytes();
    uart_println!(
        "[qemu-riscv32] METRIC oom_table_array limit={}B est_after={}B true_peak={}B alloc_peak={}B",
        limit,
        arr_est,
        arr_true_peak,
        arr_alloc_peak
    );

    let true_peak = rep_true_peak.max(tbl_true_peak).max(arr_true_peak);
    let alloc_peak = rep_alloc_peak.max(tbl_alloc_peak).max(arr_alloc_peak);
    let overshoot_true = true_peak.saturating_sub(limit);
    let overshoot_alloc = alloc_peak.saturating_sub(limit);
    uart_println!(
        "[qemu-riscv32] METRIC memory_limit configured={}B true_peak={}B overshoot={}B allocator_peak={}B allocator_overshoot={}B",
        limit,
        true_peak,
        overshoot_true,
        alloc_peak,
        overshoot_alloc
    );

    // 3. State recovers and remains usable after OOM.
    let answer: i64 = lua
        .eval("return 20 + 22")
        .map_err(|e| format!("post-OOM recovery failed: {e}"))?;
    if answer != 42 {
        return Err(format!("post-OOM recovery: expected 42, got {answer}"));
    }

    Ok(())
}

/// Measures release stack bytes per C-call level on `riscv32imc` by comparing
/// stack high-water marks at `max_c_calls(20)` vs `max_c_calls(30)`.
#[cfg(feature = "full")]
#[inline(never)]
pub fn measure_stack_per_c_call() {
    fn run_depth(limit: usize, script: &str) -> usize {
        let mut lua = Lua::builder().max_c_calls(limit).max_lua_stack(512).build();
        stack::paint_watermark();
        let _ = lua.exec(script);
        stack::peak_bytes()
    }

    let cases = [
        ("pcall", "local function f() return pcall(f) end; f()"),
        (
            "metamethod_index",
            "local t = setmetatable({}, {__index = function(t, k) return t[k] end}); pcall(function() return t.x end)",
        ),
        (
            "coroutine_resume",
            "local function f() return coroutine.resume(coroutine.create(f)) end; f()",
        ),
    ];

    for (name, script) in cases {
        let peak_20 = run_depth(20, script);
        let peak_30 = run_depth(30, script);
        let delta = peak_30.saturating_sub(peak_20);
        let per_level = delta / 10;
        uart_println!(
            "[qemu-riscv32] METRIC stack_depth_{} peak_20={}B peak_30={}B delta_10={}B per_level={}B",
            name,
            peak_20,
            peak_30,
            delta,
            per_level
        );
    }
}

/// Precompiled Lua 5.5.1 stripped binary chunk (`luac5.5 -s`) for the minimal
/// (`--no-default-features`) configuration:
/// ```lua
/// local t = {}
/// local k = (1 << 32) + 5
/// t[1] = "a"
/// t[k] = "b"
/// local ok, err = pcall(error, "min", 0)
/// print(t[1], t[k], ok, err)
/// ```
#[cfg(not(feature = "full"))]
const MINIMAL_CHUNK: &[u8] = &[
    0x1b, 0x4c, 0x75, 0x61, 0x55, 0x00, 0x19, 0x93, 0x0d, 0x0a, 0x1a, 0x0a, 0x04, 0x88, 0xa9, 0xff,
    0xff, 0x04, 0x78, 0x56, 0x34, 0x12, 0x08, 0x88, 0xa9, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x08,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x28, 0x77, 0xc0, 0x01, 0x00, 0x00, 0x00, 0x01, 0x09, 0x12, 0x00,
    0x53, 0x00, 0x00, 0x00, 0x13, 0x00, 0x00, 0x00, 0x54, 0x00, 0x00, 0x00, 0x83, 0x00, 0x00, 0x00,
    0x11, 0x80, 0x01, 0x01, 0x10, 0x80, 0x01, 0x02, 0x0b, 0x01, 0x00, 0x03, 0x8b, 0x01, 0x00, 0x04,
    0x03, 0x82, 0x02, 0x00, 0x81, 0x82, 0xff, 0x7f, 0x44, 0x01, 0x04, 0x03, 0x0b, 0x02, 0x00, 0x06,
    0x8d, 0x02, 0x00, 0x01, 0x0c, 0x03, 0x00, 0x01, 0x80, 0x03, 0x02, 0x00, 0x00, 0x04, 0x03, 0x00,
    0x44, 0x02, 0x05, 0x01, 0x46, 0x02, 0x01, 0x01, 0x07, 0x03, 0xa0, 0x80, 0x80, 0x80, 0x0a, 0x04,
    0x02, 0x61, 0x00, 0x04, 0x02, 0x62, 0x00, 0x04, 0x06, 0x70, 0x63, 0x61, 0x6c, 0x6c, 0x00, 0x04,
    0x06, 0x65, 0x72, 0x72, 0x6f, 0x72, 0x00, 0x04, 0x04, 0x6d, 0x69, 0x6e, 0x00, 0x04, 0x06, 0x70,
    0x72, 0x69, 0x6e, 0x74, 0x00, 0x01, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
];

#[cfg(not(feature = "full"))]
pub fn run_minimal_binary_chunk() -> Result<(), String> {
    ALLOCATOR.reset_peak();
    let mut lua = Lua::builder().max_c_calls(20).max_lua_stack(256).build();
    uart_println!(
        "[qemu-riscv32] METRIC lua_minimal_baseline estimate={}B true_live={}B allocator_used={}B",
        lua.used_memory(),
        ALLOCATOR.current_bytes(),
        ALLOCATOR.allocator_used_bytes()
    );

    // Text source must fail cleanly with ErrorKind::Syntax when compiler is off.
    let err = lua
        .exec("return 1 + 1")
        .err()
        .ok_or_else(|| String::from("text chunk unexpectedly compiled without compiler feature"))?;
    if err.kind() != ErrorKind::Syntax {
        return Err(format!("expected Syntax error, got {:?}", err.kind()));
    }

    let captured = Rc::new(RefCell::new(Vec::new()));
    let sink = Rc::clone(&captured);
    lua.set_stdout(move |bytes| sink.borrow_mut().extend_from_slice(bytes));

    lua.exec(MINIMAL_CHUNK)
        .map_err(|e| format!("minimal binary chunk failed: {e}"))?;

    let actual_bytes = captured.borrow();
    let actual = core::str::from_utf8(&actual_bytes)
        .map_err(|_| String::from("stdout was not valid UTF-8"))?;
    let expected = "a\tb\tfalse\tmin\n";
    if actual != expected {
        return Err(format!(
            "minimal stdout mismatch: expected {expected:?}, got {actual:?}"
        ));
    }
    Ok(())
}
