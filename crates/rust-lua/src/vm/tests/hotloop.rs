//! Differential tests for the hot-loop tier (#122): integer reduction
//! boundaries, side exits on dynamic type changes / metamethods, all four
//! backedge kinds (int `for`, float `for`, generic `for`, `while`/`repeat`),
//! debug-hook bypass, interrupt handling, reloaded prototype isolation, and
//! memory-limit byte accounting.
//!
//! Expected strings are what `lua5.5 -` prints for each snippet.

use super::{check_libs, check_libs_err};

#[test]
fn integer_reduction_boundaries_direction_and_wrapping() {
    check_libs(
        r###"local function run(a, b, s)
  local sum = 0
  for i = a, b, s do
    sum = sum + i
  end
  return sum
end
for _, n in ipairs({0, 1, 63, 64, 65, 100, 4095, 4096, 4097, 4160, 4161, 10000}) do
  print(n, run(1, n, 1))
end
print("desc", run(10001, 1, -2))
local sum2 = 0
for i = 1, 5000 do
  sum2 = i + sum2
end
print("comm", sum2)
local ov = math.maxinteger - 100
for i = 1, 5000 do
  ov = ov + i
end
print("wrap", ov)"###,
        "0\t0\n1\t1\n63\t2016\n64\t2080\n65\t2145\n100\t5050\n4095\t8386560\n4096\t8390656\n4097\t8394753\n4160\t8654880\n4161\t8659041\n10000\t50005000\ndesc\t25010001\ncomm\t12502500\nwrap\t-9223372036842273409\n",
    );
}

#[test]
fn polymorphic_for_and_all_backedge_shapes() {
    check_libs(
        r###"local function f(a, b, s)
  local sum = 0
  for i = a, b, s do
    sum = sum + i
  end
  return sum
end
print(f(1.0, 200.0, 1.0))
print(f(1, 5000, 1))
print(f(1.0, 200.0, 0.5))

-- Sealed negative loop followed by recognized loop, and break loop followed by while loop
local function multi()
  local a = 0
  for i = 1, 200 do
    a = a - i
  end
  local b = 0
  for i = 1, 5000 do
    b = b + i
  end
  local c = 0
  for i = 1, 200 do
    if i == 150 then break end
    c = c + 2
  end
  local w, wi = 0, 1
  while wi <= 200 do
    w = w + wi
    wi = wi + 1
  end
  local r, ri = 0, 0
  repeat
    ri = ri + 1
    r = r + ri
  until ri >= 200
  local t = {}
  for i = 1, 150 do t[i] = i end
  local ip = 0
  for _, v in ipairs(t) do ip = ip + v end
  local pa = 0
  for _, v in pairs(t) do pa = pa + v end
  return a, b, c, w, r, ip, pa
end
print(multi())"###,
        "20100.0\n12502500\n40099.5\n-20100\t12502500\t298\t20100\t20100\t11325\t11325\n",
    );
}

#[test]
fn side_exit_on_metamethod_and_type_error() {
    check_libs_err(
        r###"local first = true
local sum = setmetatable({}, {__add = function(_, x)
  if first then first = false return false end
  return x
end})
for i = 1, 1000 do
  sum = sum + i
end"###,
        "",
        "stdin:7: attempt to perform arithmetic on a boolean value (local 'sum')",
    );
}

#[test]
fn debug_hooks_bypass_hot_loop_tier() {
    check_libs(
        r###"local events = 0
debug.sethook(function() events = events + 1 end, "", 10)
local sum = 0
for i = 1, 1000 do
  sum = sum + i
end
debug.sethook()
print(sum, events)

local lines = 0
debug.sethook(function() lines = lines + 1 end, "l")
local s2 = 0
for i = 1, 200 do
  s2 = s2 + i
end
debug.sethook()
print(s2, lines)"###,
        "500500\t334\n20100\t403\n",
    );
}

#[test]
fn reloaded_prototypes_never_share_cached_kernels() {
    check_libs(
        r###"for round = 1, 3 do
  local f1 = assert(load("local s = 0 for i = 1, 5000 do s = s + i end return s"))
  local r1 = f1()
  f1 = nil
  collectgarbage()
  collectgarbage()
  local f2 = assert(load("local s = 0 for i = 1, 5000 do s = s - i end return s"))
  local r2 = f2()
  f2 = nil
  collectgarbage()
  print(round, r1, r2)
end"###,
        "1\t12502500\t-12502500\n2\t12502500\t-12502500\n3\t12502500\t-12502500\n",
    );
}

#[test]
fn interrupt_stops_hot_integer_reduction_loop() {
    use core::sync::atomic::Ordering;
    let mut state = super::buffered_state();
    let f = super::load(
        &mut state,
        "local s = 0 for i = 1, 1000000000 do s = s + i end return s",
    );
    state.interrupt.store(true, Ordering::Relaxed);
    let err = state
        .call_function(crate::value::Value::LuaFunction(f), &[])
        .unwrap_err();
    assert_eq!(state.error_message(&err), b"interrupted!");
}

#[test]
fn memory_limit_keeps_exact_accounting_with_hot_loops() {
    use crate::heap::HeapObject;
    let mut state = super::buffered_state();
    let limit = state.used_memory() + 256 * 1024;
    state.heap.set_memory_limit(Some(limit));
    let f = super::load(
        &mut state,
        "local s = 0 for i = 1, 10000 do s = s + i end return s",
    );
    let res = state
        .call_function(crate::value::Value::LuaFunction(f), &[])
        .unwrap();
    assert!(matches!(
        res.as_slice(),
        [crate::value::Value::Integer(50_005_000)]
    ));
    state.heap.sync_running_thread(&state.thread);
    assert_eq!(
        state.heap.total_bytes(),
        state.heap.recount_bytes() + state.thread.extra_bytes()
    );
}

#[test]
fn loop_after_sealed_loop_with_forward_jumps_is_still_accelerated() {
    // #129: the first loop (`..` keeps it negative) only jumps forward inside
    // its body, so it is sealed and stops trapping; its FORLOOP exit must
    // re-arm the trap so the second loop is still recognized and compiled.
    let src = r#"
        local n, s = 0, ""
        for i = 1, 2000 do
          if i % 3 == 0 then n = n + 1 elseif i % 5 == 0 then goto continue end
          s = "x" .. i
          ::continue::
        end
        local acc = 0
        for i = 1, 5000 do acc = acc + i end
        return n, s, acc
    "#;
    #[cfg(all(feature = "jit", not(feature = "opcode-stats")))]
    {
        let mut state = super::buffered_state();
        let f = super::load(&mut state, src);
        let res = state
            .call_function(crate::value::Value::LuaFunction(f), &[])
            .unwrap();
        assert!(matches!(
            res.as_slice(),
            [
                crate::value::Value::Integer(666),
                crate::value::Value::String(_),
                crate::value::Value::Integer(12_502_500)
            ]
        ));
        let data = state.heap.get(f).unwrap().data.clone();
        assert_eq!(data.hotloops.compiled_loops(), 1);
    }
    #[cfg(not(all(feature = "jit", not(feature = "opcode-stats"))))]
    let _ = src;
    check_libs(
        r#"local n, s = 0, ""
for i = 1, 2000 do
  if i % 3 == 0 then n = n + 1 elseif i % 5 == 0 then goto continue end
  s = "x" .. i
  ::continue::
end
local acc = 0
for i = 1, 5000 do acc = acc + i end
print(n, s, acc)"#,
        "666\tx1999\t12502500\n",
    );
}

/// Runs `body` followed by `ret` (a `return` of a result and some of the
/// chunk's functions) and returns the results and the number of compiled
/// loops of the main chunk, then of each returned Lua function.
#[cfg(all(feature = "jit", not(feature = "opcode-stats")))]
fn run_counting_compiled_loops(
    body: &str,
    ret: &str,
) -> (alloc::vec::Vec<crate::value::Value>, alloc::vec::Vec<usize>) {
    use crate::value::Value;
    let mut state = super::buffered_state();
    let f = super::load(&mut state, &alloc::format!("{body}\n{ret}"));
    let res = state.call_function(Value::LuaFunction(f), &[]).unwrap();
    let mut counts = alloc::vec![state.heap.get(f).unwrap().data.hotloops.compiled_loops()];
    for v in &res {
        if let Value::LuaFunction(g) = v {
            counts.push(state.heap.get(*g).unwrap().data.hotloops.compiled_loops());
        }
    }
    (res, counts)
}

// The callers' inner loops below are `while` loops: an `OP_FORPREP` leaves
// `exec_threaded`, whose re-entry re-initializes the trap, which would hide a
// wrong re-arm on a call or return (#142).

#[test]
fn loops_of_callees_compile_while_the_calling_loop_is_silenced() {
    // #142: the main chunk's only loop calls functions, so from k = 64 on
    // the chunk silences the trap. `inner`'s loop runs only from k = 101 on
    // (called directly, and through the loopless `wrap`): the call must arm
    // the trap for it. The calls with n = 0 before that bring `inner` into
    // the fast call path, whose re-arm is what this tests.
    let body = r#"local function inner(n)
  local s, i = 0, 0
  while i < n do i = i + 1; s = s + i end
  return s
end
local function wrap(n) local r = inner(n) return r end
local total = 0
for k = 1, 300 do
  local n = 0
  if k > 100 then n = k end
  total = total + inner(n) + wrap(n)
end"#;
    #[cfg(all(feature = "jit", not(feature = "opcode-stats")))]
    {
        let (res, counts) = run_counting_compiled_loops(body, "return total, inner, wrap");
        assert!(matches!(res[0], crate::value::Value::Integer(8_746_800)));
        assert_eq!(counts, [0, 1, 0]);
    }
    check_libs(&alloc::format!("{body}\nprint(total)"), "8746800\n");
}

#[test]
fn caller_loop_compiles_after_a_silenced_callee_returns_through_a_loopless_function() {
    // #142: `quiet`'s only loop calls a function, so from k = 32 on `quiet`
    // silences the trap. It returns into the loopless `wrap`, which returns
    // into the main chunk without re-arming the trap: the return from
    // `quiet` must leave HOTLOOP_WATCH, not `quiet`'s silenced trap, or the
    // main chunk's `while` loop (hot only at k = 64) would never be counted.
    let body = r#"local function id(x) return x end
local function quiet(n)
  local c = 0
  for i = 1, 3 do c = c + id(i) end
  return c + n
end
local function wrap(n) local r = quiet(n) return r end
local s = 0
for k = 1, 200 do
  s = s + wrap(k)
  local j = 0
  while j < 1 do j = j + 1; s = s + j end
end"#;
    #[cfg(all(feature = "jit", not(feature = "opcode-stats")))]
    {
        let (res, counts) = run_counting_compiled_loops(body, "return s, quiet");
        assert!(matches!(res[0], crate::value::Value::Integer(21_500)));
        assert_eq!(counts, [1, 0]);
    }
    check_libs(&alloc::format!("{body}\nprint(s)"), "21500\n");
}

#[test]
fn caller_loop_compiles_after_a_silenced_callee_tail_calls_a_loopless_function() {
    // #142: as above, but the silenced `quiet` tail-calls the loopless
    // `leaf`, which returns straight into the main chunk. The tail call
    // must arm the trap as a return from `quiet` would.
    let body = r#"local function id(x) return x end
local function leaf(n) return n + 1 end
local function quiet(n)
  local c = 0
  for i = 1, 3 do c = c + id(i) end
  return leaf(c + n)
end
local s = 0
for k = 1, 200 do
  s = s + quiet(k)
  local j = 0
  while j < 1 do j = j + 1; s = s + j end
end"#;
    #[cfg(all(feature = "jit", not(feature = "opcode-stats")))]
    {
        let (res, counts) = run_counting_compiled_loops(body, "return s, quiet");
        assert!(matches!(res[0], crate::value::Value::Integer(21_700)));
        assert_eq!(counts, [1, 0]);
    }
    check_libs(&alloc::format!("{body}\nprint(s)"), "21700\n");
}

#[test]
fn recursion_into_the_same_prototype_keeps_its_leaf_loop_compiled() {
    // #142: the loop that recurses calls a function, so it is negative, but
    // the same prototype's leaf loop compiles; the prototype therefore keeps
    // watching the trap in every activation.
    let body = r#"local function rec(d)
  local s = 0
  if d > 0 then
    for k = 1, 4 do s = s + rec(d - 1) end
  else
    for i = 1, 40 do s = s + i end
  end
  return s
end"#;
    #[cfg(all(feature = "jit", not(feature = "opcode-stats")))]
    {
        let (res, counts) = run_counting_compiled_loops(body, "return rec(5), rec");
        assert!(matches!(res[0], crate::value::Value::Integer(839_680)));
        assert_eq!(counts, [0, 1]);
    }
    check_libs(&alloc::format!("{body}\nprint(rec(5))"), "839680\n");
}

#[cfg(feature = "std")]
#[test]
fn interrupt_stops_a_silenced_loop_that_calls_functions() {
    // #142: the loop calls a function, so the main chunk silences the trap,
    // which then points at `interrupt` itself: an interrupt requested while
    // the loop runs (as `InterruptHandle::interrupt` does from another
    // thread) still stops it.
    use core::sync::atomic::Ordering;
    let mut state = super::buffered_state();
    let f = super::load(
        &mut state,
        "local function f(x) return x end \
         local s = 0 for i = 1, 9223372036854775807 do s = s + f(i) end return s",
    );
    let flag = state.interrupt.clone();
    let setter = std::thread::spawn(move || {
        std::thread::sleep(core::time::Duration::from_millis(20));
        flag.store(true, Ordering::Relaxed);
    });
    let err = state
        .call_function(crate::value::Value::LuaFunction(f), &[])
        .unwrap_err();
    setter.join().unwrap();
    assert_eq!(state.error_message(&err), b"interrupted!");
    #[cfg(all(feature = "jit", not(feature = "opcode-stats")))]
    assert!(state.heap.get(f).unwrap().data.hotloops.is_quiet());
}

#[test]
fn for_loops_of_callees_compile_while_the_calling_loop_is_silenced() {
    // #145 numeric-`for` variant of #142's call re-arm test: once `op_forprep`
    // stays in `exec_threaded` without re-arming the trap, a missing call
    // re-arm in `op_call_other` prevents `inner`'s loop from compiling.
    let body = r#"local function inner(n)
  local s = 0
  for i = 1, n do s = s + i end
  return s
end
local function wrap(n) local r = inner(n) return r end
local total = 0
for k = 1, 300 do
  local n = 0
  if k > 100 then n = k end
  total = total + inner(n) + wrap(n)
end"#;
    #[cfg(all(feature = "jit", not(feature = "opcode-stats")))]
    {
        let (res, counts) = run_counting_compiled_loops(body, "return total, inner, wrap");
        assert!(matches!(res[0], crate::value::Value::Integer(8_746_800)));
        assert_eq!(counts, [0, 1, 0]);
    }
    check_libs(&alloc::format!("{body}\nprint(total)"), "8746800\n");
}

#[test]
fn caller_for_loop_compiles_after_a_silenced_callee_returns_through_a_loopless_function() {
    // #145 numeric-`for` variant of #142's return re-arm test: `for j = 1, 2`
    // enters via threaded `op_forprep` without re-arming the trap, so a
    // missing return re-arm in `finish_return_other_caller` stops it from
    // compiling.
    let body = r#"local function id(x) return x end
local function quiet(n)
  local c = 0
  for i = 1, 3 do c = c + id(i) end
  return c + n
end
local function wrap(n) local r = quiet(n) return r end
local s = 0
for k = 1, 200 do
  s = s + wrap(k)
  for j = 1, 2 do s = s + j end
end"#;
    #[cfg(all(feature = "jit", not(feature = "opcode-stats")))]
    {
        let (res, counts) = run_counting_compiled_loops(body, "return s, quiet");
        assert!(matches!(res[0], crate::value::Value::Integer(21_900)));
        assert_eq!(counts, [1, 0]);
    }
    check_libs(&alloc::format!("{body}\nprint(s)"), "21900\n");
}

#[test]
fn caller_for_loop_compiles_after_a_silenced_callee_tail_calls_a_loopless_function() {
    // #145 numeric-`for` variant of #142's tail-call re-arm test: `for j = 1, 2`
    // enters via threaded `op_forprep` without re-arming the trap, so a
    // missing tail-call re-arm in `op_tailcall` stops it from compiling.
    let body = r#"local function id(x) return x end
local function leaf(n) return n + 1 end
local function quiet(n)
  local c = 0
  for i = 1, 3 do c = c + id(i) end
  return leaf(c + n)
end
local s = 0
for k = 1, 200 do
  s = s + quiet(k)
  for j = 1, 2 do s = s + j end
end"#;
    #[cfg(all(feature = "jit", not(feature = "opcode-stats")))]
    {
        let (res, counts) = run_counting_compiled_loops(body, "return s, quiet");
        assert!(matches!(res[0], crate::value::Value::Integer(22_100)));
        assert_eq!(counts, [1, 0]);
    }
    check_libs(&alloc::format!("{body}\nprint(s)"), "22100\n");
}

#[test]
fn lua_iterator_loop_reaches_the_backedge_trap() {
    // #132: `OP_TFORCALL` runs the following `OP_TFORLOOP` itself only while
    // a line or count hook is set. Without one, the `OP_TFORLOOP` after a Lua
    // iterator's call (which leaves the fast path) still polls the `jit`
    // backedge trap, which records the loop (negative).
    let mut state = super::buffered_state();
    let f = super::load(
        &mut state,
        "local function it(n, i) if i < n then return i + 1 end end \
         local s = 0 for i in it, 1000, 0 do s = s + i end return s",
    );
    let res = state
        .call_function(crate::value::Value::LuaFunction(f), &[])
        .unwrap();
    assert!(matches!(
        res.as_slice(),
        [crate::value::Value::Integer(500_500)]
    ));
    #[cfg(all(feature = "jit", not(feature = "opcode-stats")))]
    assert_eq!(state.heap.get(f).unwrap().data.hotloops.tracked_loops(), 1);
}

#[test]
fn loops_inside_coroutines_reach_the_hot_loop_tier() {
    // #118: a fresh coroutine's stack is smaller than the threaded
    // interpreter's register window. The loop's first backward jump grows
    // the window, so its later iterations run threaded and reach the `jit`
    // backedge trap.
    let body = "local function work(n) local s = 0 for i = 1, n do s = s + i end return s end\n\
                local r = coroutine.wrap(work)(100000)";
    #[cfg(all(feature = "jit", not(feature = "opcode-stats")))]
    {
        let (res, counts) = run_counting_compiled_loops(body, "return r, work");
        assert!(matches!(
            res[0],
            crate::value::Value::Integer(5_000_050_000)
        ));
        assert!(counts[1] >= 1, "{counts:?}");
    }
    check_libs(&alloc::format!("{body}\nprint(r)"), "5000050000\n");
}

#[test]
fn hot_loops_calling_lua_metamethods() {
    // #158: each loop's kernel stops at the metamethod in its first iteration
    // (`__index`, `__newindex`, `__lt`, `__add`), so the loop backs off
    // instead of running the kernel at every backedge; the last loop stalls
    // only from i = 151 on.
    check_libs(
        r#"local D = setmetatable({}, {__index = function(_, k) return k * 2 end})
local s = 0
for i = 1, 300 do s = s + D[i] end
local log = {}
local W = setmetatable({}, {__newindex = function(_, k, v) rawset(log, k, v + 1) end})
for i = 1, 300 do W[i] = i end
local mt = {}
mt.__lt = function(a, b) return a.v < b.v end
mt.__add = function(a, b) return setmetatable({v = a.v + (type(b) == "table" and b.v or b)}, mt) end
local a, b = setmetatable({v = 1}, mt), setmetatable({v = 2}, mt)
local lt = 0
for _ = 1, 300 do if a < b then lt = lt + 1 end end
local acc = setmetatable({v = 0}, mt)
for i = 1, 300 do acc = acc + i end
local n, i = 0, 0
while i < 300 do i = i + 1; n = n + D[i] end
local x = 0
for i = 1, 300 do x = x + (i <= 150 and i or D[i]) end
print(s, #log, log[300], lt, acc.v, n, x)"#,
        "90300\t300\t301\t300\t45150\t90300\t78975\n",
    );
}

#[test]
fn stalled_loop_backs_off_and_compiles_again_for_numbers() {
    // #158: `f`'s loop stalls at `__add` with tables and backs off (no
    // compiled kernel after the first call); calls with numbers then visit
    // it once per run until the retry interval runs out, after which it
    // counts, compiles and runs its kernel again.
    let body = r#"local mt = {}
mt.__add = function(a, b) return setmetatable({v = a.v + b.v}, mt) end
local function f(acc, v, n) for _ = 1, n do acc = acc + v end return acc end
local t = f(setmetatable({v = 0}, mt), setmetatable({v = 1}, mt), 300)
local s = 0
for k = 1, 40 do s = s + f(0, k, 100) end"#;
    #[cfg(all(feature = "jit", not(feature = "opcode-stats")))]
    {
        let first = body.replace("for k = 1, 40", "for k = 1, 0");
        let (_, counts) = run_counting_compiled_loops(&first, "return t.v, s, f");
        assert_eq!(counts[1], 0);
        let (res, counts) = run_counting_compiled_loops(body, "return t.v, s, f");
        assert!(matches!(res[1], crate::value::Value::Integer(82_000)));
        assert_eq!(counts[1], 1);
    }
    check_libs(&alloc::format!("{body}\nprint(t.v, s)"), "300\t82000\n");
}
