//! Tests for the soft memory limit, emergency garbage collection without
//! finalizers, and catchable `not enough memory` (`Status::Memory`) errors (#95).

use alloc::string::String;

use super::{GcMode, MODES, State};
use crate::compile::compile;
use crate::heap::{GcKind, HeapConfig};
use crate::lex::Lexer;
use crate::parse::parse;
use crate::value::Value;
use crate::vm::Status;

/// Creates a test state with all core libraries opened, configured with
/// `mode` and a memory limit of `base_used + headroom` bytes.
fn limited_state(mode: GcMode, headroom: usize) -> State {
    let mut state = State::new(HeapConfig::default());
    state.open_string();
    state.open_table();
    state.open_math();
    state.open_utf8();
    state.open_debug();
    state.output = super::Output::Buffer(alloc::vec::Vec::new());
    state.warn_output = super::super::WarnOutput::Buffer(alloc::vec::Vec::new());
    mode.apply(&mut state);
    state.collect_garbage();
    let limit = state.used_memory() + headroom;
    state.heap.set_memory_limit(Some(limit));
    state
}

/// Runs `src` on `state` through `call_function_traced` (like the public API)
/// and returns `(printed_output, error_status_and_message)`.
fn run_on(state: &mut State, src: &str) -> (String, Option<(Status, String)>) {
    let block = parse(Lexer::new(src.as_bytes(), b"=stdin")).unwrap();
    let proto = compile(&block, b"=stdin").unwrap();
    let cl = state.load(proto);
    let err = match state.call_function_traced(Value::LuaFunction(cl), &[]) {
        Ok(_) => None,
        Err(e) => {
            let msg = String::from_utf8_lossy(&state.error_message(&e)).into_owned();
            Some((e.status, msg))
        }
    };
    let output = match &mut state.output {
        super::Output::Buffer(buf) => {
            let out = String::from_utf8_lossy(buf).into_owned();
            buf.clear();
            out
        }
        _ => String::new(),
    };
    (output, err)
}

/// Runs `src` in all four GC modes (Normal, Stress, StepStress, IncStepStress)
/// with `headroom` bytes above the baseline heap size, asserting printed output
/// and post-run usability.
fn check_all_modes(headroom: usize, src: &str, expected_output: &str) {
    for mode in MODES {
        let mut state = limited_state(mode, headroom);
        let (out, err) = run_on(&mut state, src);
        assert_eq!(err, None, "mode={mode:?}: unexpected error {err:?}");
        assert_eq!(out, expected_output, "mode={mode:?}");
        // Verify the state remains usable afterwards.
        let (out2, err2) = run_on(&mut state, "print(20 + 22)");
        assert_eq!(err2, None, "mode={mode:?}: state unusable after test");
        assert_eq!(out2, "42\n", "mode={mode:?}");
        // Byte accounting must still match a full recount.
        state.heap.sync_running_thread(&state.thread);
        assert_eq!(
            state.heap.total_bytes(),
            state.heap.recount_bytes() + crate::heap::HeapObject::extra_bytes(&state.thread),
            "mode={mode:?}: byte accounting drift"
        );
    }
}

#[test]
fn string_rep_oom_is_catchable_and_recovers() {
    check_all_modes(
        64 * 1024,
        r#"
local ok1, err1 = pcall(string.rep, "a", 10^9)
print(ok1, err1)
local ok2, err2 = pcall(string.rep, "abcd", 30000)
print(ok2, err2)
local small = string.rep("xy", 10)
print(#small)
"#,
        "false\tnot enough memory\nfalse\tnot enough memory\n20\n",
    );
}

#[test]
fn table_growth_oom_is_catchable_and_recovers() {
    check_all_modes(
        64 * 1024,
        r#"
-- Array growth via OP_SETTABLE
local ok1, err1 = pcall(function()
    local t = {}
    for i = 1, 100000 do t[i] = i end
end)
print("array", ok1, err1)

-- Hash growth via OP_SETTABLE
local ok2, err2 = pcall(function()
    local t = {}
    for i = 1, 100000 do t["key_" .. i] = i end
end)
print("hash", ok2, err2)

-- rawset growth
local ok3, err3 = pcall(function()
    local t = {}
    for i = 1, 100000 do rawset(t, i * 1000 + 1, i) end
end)
print("rawset", ok3, err3)

-- table.create huge array and hash parts fail before allocating
local ok4, err4 = pcall(table.create, 1000000)
print("create_arr", ok4, err4)
local ok5, err5 = pcall(table.create, 0, 1000000)
print("create_hash", ok5, err5)

-- table.create overflow still reports table overflow
local ok6, err6 = pcall(table.create, 0, (1 << 30) + 1)
print("create_ovf", ok6, err6)

-- OP_SETLIST growth
local ok7, err7 = pcall(function()
    local src = {}
    for i = 1, 1000 do src[i] = i end
    local keep = {}
    for j = 1, 100 do
        keep[j] = { table.unpack(src) }
    end
end)
print("setlist", ok7, err7)
"#,
        concat!(
            "array\tfalse\tnot enough memory\n",
            "hash\tfalse\tnot enough memory\n",
            "rawset\tfalse\tnot enough memory\n",
            "create_arr\tfalse\tnot enough memory\n",
            "create_hash\tfalse\tnot enough memory\n",
            "create_ovf\tfalse\ttable overflow\n",
            "setlist\tfalse\tnot enough memory\n",
        ),
    );
}

#[test]
fn closure_and_coroutine_loops_oom_is_catchable() {
    check_all_modes(
        64 * 1024,
        r#"
local ok1, err1 = pcall(function()
    local t = {}
    for i = 1, 100000 do
        t[i] = function() return i end
    end
end)
print("closures", ok1, err1)

local ok2, err2 = pcall(function()
    local t = {}
    for i = 1, 10000 do
        t[i] = coroutine.create(function() coroutine.yield(i) end)
    end
end)
print("coroutines", ok2, err2)

-- OOM inside a resumed coroutine
local co = coroutine.create(function()
    return string.rep("z", 10^8)
end)
local ok3, err3 = coroutine.resume(co)
print("co_resume", ok3, err3, coroutine.status(co))

-- OOM inside coroutine.wrap propagates Status::Memory without message handler
local handled = false
local w = coroutine.wrap(function()
    return string.rep("z", 10^8)
end)
local ok4, err4 = xpcall(w, function() handled = true return "bad" end)
print("co_wrap", ok4, err4, handled)
"#,
        concat!(
            "closures\tfalse\tnot enough memory\n",
            "coroutines\tfalse\tnot enough memory\n",
            "co_resume\tfalse\tnot enough memory\tdead\n",
            "co_wrap\tfalse\tnot enough memory\tfalse\n",
        ),
    );
}

#[test]
fn deep_recursion_oom_is_catchable_and_recovers() {
    check_all_modes(
        64 * 1024,
        r#"
local function recurse(n)
    return 1 + recurse(n + 1)
end
local ok, err = pcall(recurse, 1)
print(ok, err)

-- Smaller recursion still works after stack and frames shrunk on unwind.
local function sum(n)
    if n == 0 then return 0 end
    return n + sum(n - 1)
end
print(sum(50))
"#,
        "false\tnot enough memory\n1275\n",
    );
}

#[test]
fn string_building_operations_check_memory_before_allocating() {
    check_all_modes(
        64 * 1024,
        r#"
-- OP_CONCAT doubling loop
local ok1, err1 = pcall(function()
    local s = "abcdefgh"
    for i = 1, 30 do s = s .. s end
end)
print("concat", ok1, err1)

-- string.pack with large fixed-length string
local ok2, err2 = pcall(string.pack, "c10000000", "a")
print("pack", ok2, err2)

-- table.concat producing a string over the limit
local ok3, err3 = pcall(function()
    local chunk = string.rep("x", 1024)
    local t = {}
    for i = 1, 200 do t[i] = chunk end
    return table.concat(t, ",")
end)
print("tconcat", ok3, err3)

-- string.gsub expanding over the limit
local ok4, err4 = pcall(function()
    local big = string.rep("a", 500)
    local rep = string.rep("b", 500)
    return string.gsub(big, "a", rep)
end)
print("gsub", ok4, err4)

-- string.format expanding over the limit
local ok5, err5 = pcall(function()
    local chunk = string.rep("x", 10000)
    return string.format("%s%s%s%s%s%s%s%s", chunk, chunk, chunk, chunk, chunk, chunk, chunk, chunk)
end)
print("format", ok5, err5)

-- string.upper / lower / reverse / sub near the limit
local ok6, err6 = pcall(function()
    local big = string.rep("a", 40000)
    return string.upper(big)
end)
print("upper", ok6, err6)
"#,
        concat!(
            "concat\tfalse\tnot enough memory\n",
            "pack\tfalse\tnot enough memory\n",
            "tconcat\tfalse\tnot enough memory\n",
            "gsub\tfalse\tnot enough memory\n",
            "format\tfalse\tnot enough memory\n",
            "upper\tfalse\tnot enough memory\n",
        ),
    );
}

#[test]
fn xpcall_message_handler_does_not_run_on_oom() {
    check_all_modes(
        64 * 1024,
        r#"
local called = 0
local function msgh(e)
    called = called + 1
    return "handled: " .. tostring(e)
end

local ok1, err1 = xpcall(function() return string.rep("a", 10^8) end, msgh)
local ok2, err2 = xpcall(function()
    local t = {}
    for i = 1, 100000 do t[i] = i end
end, msgh)
local ok3, err3 = xpcall(function()
    local function f(n) return 1 + f(n + 1) end
    return f(1)
end, msgh)
print(ok1, err1, ok2, err2, ok3, err3, called)
"#,
        "false\tnot enough memory\tfalse\tnot enough memory\tfalse\tnot enough memory\t0\n",
    );
}

#[test]
fn uncaught_oom_has_memory_status_and_no_traceback() {
    for mode in MODES {
        let mut state = limited_state(mode, 64 * 1024);
        let (_, err) = run_on(
            &mut state,
            "local function boom() return string.rep('a', 10^8) end return boom()",
        );
        assert_eq!(
            err,
            Some((Status::Memory, String::from("not enough memory"))),
            "mode={mode:?}"
        );
        // State stays usable after an uncaught OOM.
        let (out, err2) = run_on(&mut state, "print('alive')");
        assert_eq!(err2, None, "mode={mode:?}");
        assert_eq!(out, "alive\n", "mode={mode:?}");
    }
}

#[test]
fn emergency_gc_reclaims_garbage_without_running_finalizers() {
    for kind in [GcKind::Incremental, GcKind::GenMinor, GcKind::GenMajor] {
        let mut state = State::new(HeapConfig::default());
        state.open_string();
        state.open_table();
        state.output = super::Output::Buffer(alloc::vec::Vec::new());
        state.warn_output = super::super::WarnOutput::Buffer(alloc::vec::Vec::new());
        match kind {
            GcKind::Incremental => state.change_gc_mode(false),
            GcKind::GenMinor => state.change_gc_mode(true),
            GcKind::GenMajor => {
                state.change_gc_mode(false);
                state.heap.set_gc_kind(GcKind::GenMajor);
            }
        }
        state.collect_garbage();
        let limit = state.used_memory() + 64 * 1024;
        state.heap.set_memory_limit(Some(limit));

        let (out, err) = run_on(
            &mut state,
            r#"
collectgarbage("stop")
fin_count = 0
do
    local garbage = string.rep("g", 40000)
    local obj = setmetatable({}, {
        __gc = function() fin_count = fin_count + 1 end
    })
    assert(#garbage == 40000 and obj ~= nil)
end
-- Now ~40 KiB of garbage and one finalizable table are unreachable.
-- Allocating another 40 KiB exceeds the 64 KiB headroom, so emergency GC
-- MUST run and reclaim `garbage`, allowing this allocation to succeed
-- WITHOUT running `obj`'s `__gc` finalizer.
local kept = string.rep("k", 40000)
print("after_reclaim", #kept, fin_count)

-- An allocation that still exceeds the limit triggers emergency GC again
-- and fails with `not enough memory`, still without running finalizers.
local ok, err = pcall(string.rep, "x", 40000)
print("after_oom", ok, err, fin_count)

-- Freeing `kept` and running a normal full collection runs the deferred finalizer.
kept = nil
collectgarbage("collect")
print("after_normal_gc", fin_count)
"#,
        );
        assert_eq!(err, None, "kind={kind:?}: unexpected error {err:?}");
        assert_eq!(
            out,
            concat!(
                "after_reclaim\t40000\t0\n",
                "after_oom\tfalse\tnot enough memory\t0\n",
                "after_normal_gc\t1\n",
            ),
            "kind={kind:?}"
        );
    }
}

#[test]
fn memory_limit_enforced_even_when_gc_stopped() {
    let mut state = limited_state(GcMode::Normal, 32 * 1024);
    let (out, err) = run_on(
        &mut state,
        r#"
collectgarbage("stop")
local ok, err = pcall(function()
    local t = {}
    for i = 1, 100000 do
        t[i] = function() return i end
    end
end)
print(ok, err)
"#,
    );
    assert_eq!(err, None);
    assert_eq!(out, "false\tnot enough memory\n");
}

#[test]
fn vararg_table_and_table_pack_check_memory_limit() {
    check_all_modes(
        32 * 1024,
        r#"
local ok1, err1 = pcall(function()
    local function f(...t) return t end
    local keep = {}
    for i = 1, 500 do
        keep[i] = f(1, 2, 3, 4, 5, 6, 7, 8, 9, 10)
    end
end)
print("vatab", ok1, err1)

local ok2, err2 = pcall(function()
    local keep = {}
    for i = 1, 500 do
        keep[i] = table.pack(1, 2, 3, 4, 5, 6, 7, 8, 9, 10)
    end
end)
print("pack", ok2, err2)
"#,
        "vatab\tfalse\tnot enough memory\npack\tfalse\tnot enough memory\n",
    );
}

/// A memory-limited state gets the threaded VM's 256-slot register window
/// when it fits under the limit, and keeps it across collections, like an
/// unlimited one (#111). Without it every frame ran in the switch VM.
#[test]
fn limited_state_keeps_the_fast_register_window() {
    let mut state = limited_state(GcMode::Normal, 1024 * 1024);
    let (out, err) = run_on(
        &mut state,
        "local function f(n) if n == 0 then return 0 end return n + f(n - 1) end\n\
         print(f(100))\n\
         collectgarbage()\n\
         print(f(10))",
    );
    assert_eq!(err, None);
    assert_eq!(out, "5050\n55\n");
    assert!(
        state.thread.stack.len() >= 264,
        "stack shrank below the window: {}",
        state.thread.stack.len()
    );
    assert!(state.used_memory() <= state.heap.memory_limit().unwrap());
}

/// With too little headroom the fast paths step aside without an error
/// (the window is not grown, tables and closures go through the slow
/// path), and the slow path raises the usual `not enough memory` (#111).
#[test]
fn fast_paths_without_headroom_fall_back_to_the_slow_path() {
    // Enough to run the snippet, too little for the 4.1 KiB register window.
    const HEADROOM: usize = 4 * 1024;
    let mut state = limited_state(GcMode::Normal, HEADROOM);
    let (out, err) = run_on(
        &mut state,
        "local function f(n) return n == 0 and 0 or f(n - 1) end f(20)",
    );
    assert_eq!((out.as_str(), err), ("", None));
    assert!(
        state.thread.stack.len() < 264,
        "window grown past the limit"
    );
    check_all_modes(
        HEADROOM,
        "local ok, err = pcall(function()\n\
             local t = {} for i = 1, 100000 do t[i] = {i, i + 1} end\n\
         end)\n\
         print('tables', ok, err)",
        "tables\tfalse\tnot enough memory\n",
    );
    check_all_modes(
        HEADROOM,
        "local ok, err = pcall(function()\n\
             local t = {} for i = 1, 100000 do t[i] = function() return i end end\n\
         end)\n\
         print('closures', ok, err)",
        "closures\tfalse\tnot enough memory\n",
    );
}

/// Recovering from `Status::Memory` in both `pcall_raw` and `finish_pcall_k`
/// releases the 264-slot register window, reports `not enough memory`, and
/// updates heap accounting / `collectgarbage("count")` (#144).
#[test]
fn memory_error_in_pcall_releases_fast_window_and_updates_count() {
    // 1. `pcall_raw` path (main thread via `call_function_traced`).
    let mut state = limited_state(GcMode::Normal, 32 * 1024);
    let (out, err) = run_on(&mut state, "local x = 1 + 2");
    assert_eq!((out.as_str(), err), ("", None));
    assert_eq!(state.thread.stack.len(), 264);
    let used_before = state.used_memory();

    let (out, err) = run_on(&mut state, r#"return string.rep("a", 10^9)"#);
    assert_eq!(out, "");
    assert_eq!(
        err,
        Some((Status::Memory, String::from("not enough memory")))
    );
    assert!(
        state.thread.stack.len() < 264,
        "pcall_raw did not release the register window on Status::Memory: len={}",
        state.thread.stack.len()
    );
    assert!(
        state.used_memory() < used_before,
        "used_memory did not drop after releasing window: before={used_before}, after={}",
        state.used_memory()
    );
    assert_eq!(
        state.heap.total_bytes(),
        state.heap.recount_bytes() + crate::heap::HeapObject::extra_bytes(&state.thread),
    );

    // 2. `finish_pcall_k` path (yield inside `pcall` inside a coroutine) and
    //    `collectgarbage("count")`.
    let mut state = limited_state(GcMode::Normal, 64 * 1024);
    let block = parse(Lexer::new(
        r#"
local co = coroutine.create(function()
    coroutine.yield("warm")
    local ok, err = pcall(function()
        coroutine.yield("in-pcall")
        return string.rep("a", 10^9)
    end)
    coroutine.yield("done", ok, err, collectgarbage("count"))
end)
local ok1, t1 = coroutine.resume(co)
assert(ok1 and t1 == "warm")
collectgarbage()
local ok2, t2 = coroutine.resume(co)
assert(ok2 and t2 == "in-pcall")
local before = collectgarbage("count")
local ok3, t3, pok, perr, after = coroutine.resume(co)
assert(ok3 and t3 == "done")
return co, pok, perr, before, after
"#
        .as_bytes(),
        b"=stdin",
    ))
    .unwrap();
    let proto = compile(&block, b"=stdin").unwrap();
    let cl = state.load(proto);
    let res = state
        .call_function_traced(Value::LuaFunction(cl), &[])
        .unwrap();
    let Value::Thread(co_ref) = res[0] else {
        panic!("expected returned `co` to be a thread, got {:?}", res[0]);
    };
    assert!(matches!(res[1], Value::Boolean(false)));
    let Value::String(err_s) = res[2] else {
        panic!("expected string error, got {:?}", res[2]);
    };
    assert_eq!(
        state.heap.get(err_s).unwrap().as_bytes(),
        b"not enough memory"
    );
    let (Value::Float(before), Value::Float(after)) = (res[3], res[4]) else {
        panic!("expected float counts, got {:?}, {:?}", res[3], res[4]);
    };
    let co_len = state.heap.get(co_ref).unwrap().stack.len();
    assert!(
        co_len < 264,
        "finish_pcall_k did not release the register window on Status::Memory: len={co_len}"
    );
    assert!(
        after < before,
        "collectgarbage('count') did not drop after releasing window: before={before}, after={after}, co_len={co_len}"
    );
    assert_eq!(
        state.heap.total_bytes(),
        state.heap.recount_bytes() + crate::heap::HeapObject::extra_bytes(&state.thread),
    );

    // 3. A failing `__close` that replaces an ordinary error with
    //    `Status::Memory` is recognised from the post-`close_protected`
    //    status and releases the window.
    let mut state = limited_state(GcMode::Normal, 32 * 1024);
    let (out, err) = run_on(&mut state, "local x = 1 + 2");
    assert_eq!((out.as_str(), err), ("", None));
    assert_eq!(state.thread.stack.len(), 264);

    let (out, err) = run_on(
        &mut state,
        r#"
local x <close> = setmetatable({}, {
    __close = function() return string.rep("a", 10^9) end
})
error("ordinary")
"#,
    );
    assert_eq!(out, "");
    assert_eq!(
        err,
        Some((Status::Memory, String::from("not enough memory")))
    );
    assert!(
        state.thread.stack.len() < 264,
        "Status::Memory from __close did not release the register window: len={}",
        state.thread.stack.len()
    );
    assert_eq!(
        state.heap.total_bytes(),
        state.heap.recount_bytes() + crate::heap::HeapObject::extra_bytes(&state.thread),
    );
}

#[test]
fn coroutine_loops_grow_the_window_only_within_the_limit() {
    // #118: a loop inside a coroutine grows the coroutine's stack to the
    // threaded register window (about 4 KiB) at its first backward jump.
    // The growth is speculative: with too little headroom the loop stays in
    // the switch interpreter; with enough it is accounted like any growth.
    let src = r#"local gen = coroutine.wrap(function() local s = 0 for i = 1, 5000 do s = s + i; if i % 1000 == 0 then coroutine.yield(s) end end end)
local t = {} for _ = 1, 5 do t[#t + 1] = gen() end
print(table.concat(t, " "))"#;
    let out = "500500 2001000 4501500 8002000 12502500\n";
    // With `jit` the loop's cache also takes headroom, so 3 KiB is too
    // little for the rest of the script there.
    #[cfg(not(feature = "jit"))]
    check_all_modes(3 * 1024, src, out);
    check_all_modes(64 * 1024, src, out);
}

#[test]
fn coroutine_create_and_wrap_respect_memory_limit() {
    // #151: in-place `coroutine.create` and `coroutine.wrap` check headroom
    // and bail to the general call under memory pressure, so short-lived
    // coroutines collect and succeed while retained coroutines raise a
    // catchable `not enough memory`.
    let short_lived = r#"
local sum = 0
for i = 1, 200 do
  local co = coroutine.create(function(x) return x end)
  local _, v = coroutine.resume(co, i)
  local w = coroutine.wrap(function(x) return x end)
  sum = sum + v + w(i)
end
print(sum)
"#;
    check_all_modes(64 * 1024, short_lived, "40200\n");

    let retained = r#"
local ok1, err1 = pcall(function()
  local t = {}
  for i = 1, 5000 do
    t[i] = coroutine.create(function() end)
  end
end)
local ok2, err2 = pcall(function()
  local t = {}
  for i = 1, 5000 do
    t[i] = coroutine.wrap(function() end)
  end
end)
print(ok1, err1, ok2, err2)
"#;
    check_all_modes(
        64 * 1024,
        retained,
        "false\tnot enough memory\tfalse\tnot enough memory\n",
    );
}
