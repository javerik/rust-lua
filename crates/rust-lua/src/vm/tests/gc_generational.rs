//! GC tests: the generational collector (#44).
//!
//! The cases are differential: the expected output is what
//! `printf '%s' "$SRC" | lua5.5 -` prints. The first group ports the cases
//! of the official `gengc.lua` that need no `T` (the `T.gcage` checks are
//! the heap tests in `heap/gc/tests.rs`); each starts with
//! `collectgarbage("generational")` like the file, so every collector mode
//! of the harness runs it in generational mode.
//!
//! The cases about pacing (shifting between minor and major collections)
//! depend on how many bytes the objects take, so they print only what both
//! implementations agree on, and run only in the normal mode: the stress
//! modes collect at every safe point, which changes the schedule. A few
//! cases that expect a `step` to collect a young object skip the modes
//! with a minor collection at every safe point: there the object has
//! become old (after three minor collections) before it is garbage, and a
//! minor collection never frees an old object, in the reference either.

use super::{GcMode, Outcome, check};

/// Runs `src` in the normal mode only and checks its output.
#[track_caller]
fn check_paced(src: &str, output: &str) {
    check_in(&[GcMode::Normal], src, output);
}

/// Runs `src` in `modes` and checks its output.
#[track_caller]
fn check_in(modes: &[GcMode], src: &str, output: &str) {
    for &mode in modes {
        assert_eq!(
            super::run_mode(src, mode, |_| {}),
            Outcome {
                output: output.into(),
                error: None,
            },
            "for {src:?} ({mode:?})"
        );
    }
}

#[test]
fn table_barrier_evolves_correctly() {
    // `gengc.lua`: an old table that gets a new table becomes `touched1`,
    // then `touched2`, then old again; the new table survives.
    check(
        r#"collectgarbage("generational")
local U = {}
collectgarbage()
U[1] = {x = {234}}
print(collectgarbage("step"))
print(collectgarbage("step"))
print(U[1].x[1])"#,
        "false
false
234
",
    );
}

#[test]
fn an_old1_object_can_get_a_finalizer() {
    // `gengc.lua`: a metatable that became `old0` through the barrier and
    // then `old1` is marked for finalization (in the reference, this moves
    // it out of `allgc`, which once broke `firstold1`).
    check(
        r#"collectgarbage("generational")
local function foo () end
local old = {10}
collectgarbage()
setmetatable(old, {})
collectgarbage("step")
setmetatable(getmetatable(old), {__gc = foo})
collectgarbage("step")
print(old[1], type(getmetatable(old)))"#,
        "10\ttable
",
    );
}

#[test]
fn a_finalized_old1_object_keeps_its_metatable() {
    // `gengc.lua` (bug in 5.4.0): an `old1` object resurrected by its
    // finalizer must be marked by the next minor collection, so its young
    // metatable stays alive. The `step` inside the finalizer fails (the
    // collector is stopped while a finalizer runs).
    check_in(
        &[GcMode::Normal, GcMode::Stress],
        r#"collectgarbage("generational")
local A = {}
A[1] = false
local function gcf (obj)
  A[1] = obj
  obj = nil
  collectgarbage("step")
  print(getmetatable(A[1]).x)
end
collectgarbage()
local obj = {}
collectgarbage("step")
setmetatable(obj, {__gc = gcf, x = "+"})
obj = nil
collectgarbage("step")
print("after")"#,
        "+
after
",
    );
}

#[test]
fn an_upvalue_of_a_coroutine_keeps_its_new_value() {
    // `gengc.lua` (another bug in 5.4.0): a coroutine stores a new value
    // into a survival upvalue while an old table is touched.
    check(
        r#"collectgarbage("generational")
local old = {10}
collectgarbage()
local co = coroutine.create(
  function ()
    local x = nil
    local f = function ()
                return x[1]
              end
    x = coroutine.yield(f)
    coroutine.yield()
  end
)
local _, f = coroutine.resume(co)
collectgarbage("step")
old[1] = {"hello"}
coroutine.resume(co, {123})
co = nil
collectgarbage("step")
print(f(), old[1][1])
collectgarbage("step")
print(f(), old[1][1])"#,
        "123\thello
123\thello
",
    );
}

#[test]
fn an_all_weak_table_is_cleared_after_being_touched() {
    // `gengc.lua` (bug introduced in commit 9cf3299fa): a touched all-weak
    // table must end black, so the next store hits the barrier again and
    // the minor collection clears the dead entry.
    check(
        r#"collectgarbage("generational")
local t = setmetatable({}, {__mode = "kv"})
collectgarbage()
t[1] = {10}
collectgarbage("step")
collectgarbage("step")
t[1] = {10}
collectgarbage("step")
print(t[1])"#,
        "nil
",
    );
}

#[test]
fn minor_collections_clear_weak_tables() {
    check(
        r#"collectgarbage("generational")
local k = setmetatable({}, {__mode = "k"})
local v = setmetatable({}, {__mode = "v"})
collectgarbage()
k[{}] = 1
v[1] = {}
local keep = {}
k[keep] = 2
v[2] = keep
collectgarbage("step")
local n = 0
for _ in pairs(k) do n = n + 1 end
print(n, v[1], v[2] == keep, k[keep])"#,
        "1\tnil\ttrue\t2
",
    );
}

#[test]
fn minor_collections_call_finalizers() {
    // All finalizers of a minor collection run at its end, newest first.
    check_in(
        &[GcMode::Normal, GcMode::Stress],
        r#"collectgarbage("generational")
collectgarbage()
local t = {}
for i = 1, 3 do t[i] = setmetatable({}, {__gc = function() print("gc", i) end}) end
t = nil
print(collectgarbage("step"))
print("end")"#,
        "gc\t3
gc\t2
gc\t1
false
end
",
    );
}

#[test]
fn barriers_on_upvalues_and_metatables() {
    // A closed upvalue and a metatable, both old, get new values; minor
    // collections must keep them.
    check(
        r#"collectgarbage("generational")
local up = {1}
local function get() return up[1] end
local function set(v) up = v end
collectgarbage()
set({42})
collectgarbage("step")
collectgarbage("step")
for i = 1, 10 do local _ = {} end
collectgarbage("step")
print(get())
local mt = {}
local obj = setmetatable({}, mt)
collectgarbage()
mt.__index = {answer = 7}
collectgarbage("step")
collectgarbage("step")
print(obj.answer)"#,
        "42
7
",
    );
}

#[test]
fn modes_switch_in_the_middle_of_a_cycle() {
    // An incremental cycle interrupted by the switch to generational
    // mode, and minor collections interrupted by the switch back.
    check(
        r#"collectgarbage("incremental")
collectgarbage()
local t = {}
for i = 1, 200 do t[i] = {i} end
collectgarbage("step")
print(collectgarbage("generational"))
for i = 1, 200 do t[i][2] = {i} end
collectgarbage("step")
print(collectgarbage("incremental"))
for i = 1, 200 do t[i][3] = {i} end
collectgarbage("step")
print(collectgarbage("generational"))
collectgarbage("step")
local s = 0
for i = 1, 200 do s = s + t[i][1] + t[i][2][1] + t[i][3][1] end
print(s)"#,
        "incremental
generational
incremental
60300
",
    );
}

#[test]
fn a_minor_step_never_ends_a_cycle() {
    // `lua_gc(LUA_GCSTEP)` reports the end of a cycle (pause), which a
    // minor collection never reaches.
    check(
        r#"collectgarbage("generational")
local a, b, c = collectgarbage("step"), collectgarbage("step", 100), collectgarbage("step", 1 << 40)
print(a, b, c)"#,
        "false\tfalse\tfalse
",
    );
}

#[test]
fn many_new_old_bytes_shift_to_major_collections() {
    // With `minormajor` at 10%, twenty thousand tables that become old
    // shift the collector to major (incremental) collections, whose steps
    // can end a cycle. The mode is still reported as generational.
    check_paced(
        r#"collectgarbage("generational")
collectgarbage("param", "minormajor", 10)
collectgarbage()
local keep = {}
for i = 1, 20000 do keep[i] = {} end
local sawmajor = false
for i = 1, 1000 do
  if collectgarbage("step") then sawmajor = true break end
end
print(sawmajor, collectgarbage("incremental"), collectgarbage("generational"))"#,
        "true\tgenerational\tincremental
",
    );
}

#[test]
fn a_major_collection_that_frees_much_returns_to_minor() {
    // Once the old tables are garbage, the next major collection frees
    // more than `majorminor`% of the added bytes and returns to minor
    // collections, so no later step ends a cycle.
    check_paced(
        r#"collectgarbage("generational")
collectgarbage("param", "minormajor", 10)
collectgarbage()
local keep = {}
for i = 1, 20000 do keep[i] = {} end
local sawmajor = false
for i = 1, 1000 do
  if collectgarbage("step") then sawmajor = true break end
end
keep = nil
local trues = 0
for i = 1, 300 do
  if collectgarbage("step") then trues = trues + 1 end
end
print(sawmajor, trues)"#,
        "true\t0
",
    );
}

#[test]
fn minormajor_zero_never_shifts_to_major() {
    check_paced(
        r#"collectgarbage("generational")
collectgarbage("param", "minormajor", 0)
collectgarbage()
local keep = {}
for i = 1, 20000 do keep[i] = {} end
local trues = 0
for i = 1, 300 do
  if collectgarbage("step") then trues = trues + 1 end
end
print(trues, #keep)"#,
        "0\t20000
",
    );
}

/// Entering generational mode with an object waiting for its finalizer: the
/// mode switch runs the pending finalizer and then finishes the cycle.
#[test]
fn entering_generational_mode_calls_a_pending_finalizer() {
    check_paced(
        r#"collectgarbage("incremental")
local t = setmetatable({}, {__gc = function () print("fin") end})
t = nil
collectgarbage("generational")
print("done")"#,
        "fin\ndone\n",
    );
}
