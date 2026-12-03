//! GC tests: `__gc` finalizers and `Lua::close` (#42).
//!
//! Differential tests: expected output from Lua 5.5.1 (`lua5.5 -`), also
//! run with `gc_stress`. Warnings and finalizers at close need a buffered
//! warning output and an explicit `close_state`, so they build a `State`
//! by hand.

use super::{GcMode, MODES, check, check_libs};
use crate::compile::compile;
use crate::lex::Lexer;
use crate::parse::parse;
use crate::value::Value;
use crate::vm::{Output, State, WarnOutput};
use alloc::string::String;
use alloc::vec::Vec;

/// The chunk name the harness uses, as `lua5.5 -` gives standard input.
const CHUNK: &[u8] = b"=stdin";

/// Compiles and runs `src`, returning stdout, warnings and the error
/// message, with warnings buffered.
fn run_capture(src: &str, mode: GcMode) -> (String, String, Option<String>) {
    let block = parse(Lexer::new(src.as_bytes(), CHUNK)).expect("valid syntax");
    let proto = compile(&block, CHUNK).expect("compiles");
    let mut state = State {
        output: Output::Buffer(Vec::new()),
        warn_output: WarnOutput::Buffer(Vec::new()),
        ..State::default()
    };
    mode.apply(&mut state);
    let f = state.load(proto);
    let error = state
        .call_function(Value::LuaFunction(f), &[])
        .err()
        .map(|e| String::from_utf8_lossy(&state.error_message(&e)).into_owned());
    let Output::Buffer(out) = &state.output else {
        unreachable!("the output was set to a buffer")
    };
    let WarnOutput::Buffer(warn) = &state.warn_output else {
        unreachable!("the warning output was set to a buffer")
    };
    (
        String::from_utf8_lossy(out).into_owned(),
        String::from_utf8_lossy(warn).into_owned(),
        error,
    )
}

/// Runs `src` in every collector mode and checks stdout, warnings and
/// error. Expected from `lua5.5 - < src`.
#[track_caller]
fn check_capture(src: &str, output: &str, warnings: &str, error: Option<&str>) {
    for mode in MODES {
        let (out, warn, err) = run_capture(src, mode);
        assert_eq!(
            (out.as_str(), warn.as_str(), err.as_deref()),
            (output, warnings, error),
            "for {src:?} ({mode:?})"
        );
    }
}

/// Runs `src` in every collector mode, closes the state and checks
/// stdout and warnings, including what the finalizers printed at close.
/// Expected from `lua5.5 - < src`, which closes the state at exit.
#[track_caller]
fn check_close(src: &str, output: &str, warnings: &str) {
    for mode in MODES {
        let block = parse(Lexer::new(src.as_bytes(), CHUNK)).expect("valid syntax");
        let proto = compile(&block, CHUNK).expect("compiles");
        let mut state = State {
            output: Output::Buffer(Vec::new()),
            warn_output: WarnOutput::Buffer(Vec::new()),
            ..State::default()
        };
        mode.apply(&mut state);
        let f = state.load(proto);
        state
            .call_function(Value::LuaFunction(f), &[])
            .expect("runs without error");
        state.close_state();
        let Output::Buffer(out) = &state.output else {
            unreachable!("the output was set to a buffer")
        };
        let WarnOutput::Buffer(warn) = &state.warn_output else {
            unreachable!("the warning output was set to a buffer")
        };
        assert_eq!(
            (
                String::from_utf8_lossy(out).as_ref(),
                String::from_utf8_lossy(warn).as_ref()
            ),
            (output, warnings),
            "for {src:?} ({mode:?})"
        );
    }
}

/// A finalizer cannot yield (`dothecall` calls the reference with
/// `luaD_callnoyield`): the yield is the `attempt to yield across a
/// C-call boundary` error, which becomes the `error in __gc` warning, and
/// execution continues.
#[test]
fn a_finalizer_cannot_yield() {
    check_capture(
        r#"local co = coroutine.create(function()
  local t = setmetatable({}, {__gc = function() coroutine.yield() end})
  collectgarbage("stop")
  t = nil
  collectgarbage("collect")
  print("never here")
end)
warn("@on")
print(coroutine.resume(co))"#,
        "never here\ntrue\n",
        "Lua warning: error in __gc (attempt to yield across a C-call boundary)\n",
        None,
    );
}

#[test]
fn finalizers_run_in_reverse_order_of_marking() {
    check(
        r###"collectgarbage("stop")
local order = {}
local function make(name)
  return setmetatable({}, {__gc = function() order[#order+1] = name end})
end
local a = make("a")
local b = make("b")
local c = make("c")
a = nil
b = nil
c = nil
collectgarbage("collect")
print(order[1], order[2], order[3])
print(#order)"###,
        "c\tb\ta\n3\n",
    );
}

#[test]
fn finalizers_resurrect_what_they_reach() {
    check(
        r###"collectgarbage("stop")
local kept = nil
local t = setmetatable({}, {__gc = function(o) kept = o end})
t = nil
collectgarbage("collect")
print(kept ~= nil)
collectgarbage("collect")
print(kept ~= nil)
kept = nil
collectgarbage("collect")
print(kept ~= nil)"###,
        "true\ntrue\nfalse\n",
    );
}

#[test]
fn a_finalizer_can_create_garbage_and_new_finalizable_objects() {
    check(
        r###"collectgarbage("stop")
local count = 0
local t = setmetatable({}, {__gc = function()
  count = count + 1
  setmetatable({}, {__gc = function() count = count + 1 end})
  local x = {}
  x[1] = 1
end})
t = nil
collectgarbage("collect")
print(count)
collectgarbage("collect")
print(count)"###,
        "1\n2\n",
    );
}

#[test]
fn a_finalizer_error_warns_and_does_not_propagate() {
    check_capture(
        r###"warn("@on")
collectgarbage("stop")
local t = setmetatable({}, {__gc = function() error("boom") end})
t = nil
collectgarbage("collect")
print("done")"###,
        "done\n",
        "Lua warning: error in __gc (stdin:3: boom)\n",
        None,
    );
}

#[test]
fn a_non_function_finalizer_is_called_and_warns() {
    check_capture(
        r###"warn("@on")
collectgarbage("stop")
local t = setmetatable({}, {__gc = false})
t = nil
collectgarbage("collect")
print("done")"###,
        "done\n",
        "Lua warning: error in __gc (attempt to call a boolean value (metamethod '__gc'))\n",
        None,
    );
}

#[test]
fn finalizers_run_at_close_for_reachable_objects() {
    for stress in [false, true] {
        let block = parse(Lexer::new(
            b"t = setmetatable({}, {__gc = function() print('closed') end})",
            CHUNK,
        ))
        .expect("valid syntax");
        let proto = compile(&block, CHUNK).expect("compiles");
        let mut state = State {
            output: Output::Buffer(Vec::new()),
            warn_output: WarnOutput::Buffer(Vec::new()),
            gc_stress: stress,
            ..State::default()
        };
        let f = state.load(proto);
        state.call_function(Value::LuaFunction(f), &[]).unwrap();
        // The object is reachable through the global `t`, so only closing
        // the state runs its finalizer. Closing twice runs nothing more and
        // never panics.
        state.close_state();
        state.close_state();
        let Output::Buffer(out) = &state.output else {
            unreachable!("the output was set to a buffer")
        };
        assert_eq!(
            String::from_utf8_lossy(out),
            "closed\n",
            "for GC stress: {stress}"
        );
    }
}

#[test]
fn finalizers_do_not_run_while_one_is_running() {
    check_capture(
        r###"warn("@on")
collectgarbage("stop")
local depth = 0
local t = setmetatable({}, {__gc = function()
  depth = depth + 1
  collectgarbage("collect")
end})
t = nil
collectgarbage("collect")
print(depth)"###,
        "1\n",
        "",
        None,
    );
}

/// The `GC1`/`GC2` cases of the suite's `gc.lua`: finalizers run at the
/// safe points of creating tables, strings, closures and nested tables,
/// while the locals above stay alive.
#[test]
fn finalizers_run_at_the_safe_points_of_object_creation() {
    check(
        r###"collectgarbage("restart")
local function gc1()
  local u
  local b
  local finish = false
  u = setmetatable({}, {__gc = function () finish = true end})
  b = {34}
  repeat u = {} until finish
  assert(b[1] == 34 and finish)
  local i = 0
  finish = false
  u = setmetatable({}, {__gc = function () finish = true end})
  repeat i = i + 1; u = tostring(i) .. tostring(i) until finish
  assert(finish)
  finish = false
  u = setmetatable({}, {__gc = function () finish = true end})
  repeat local j; u = function () return j end until finish
  assert(finish)
end
gc1()
print("gc1 ok")
local function gc2()
  local u
  local finish = false
  u = {setmetatable({}, {__gc = function () finish = true end})}
  local b = {34}
  repeat u = {{}} until finish
  assert(b[1] == 34 and finish)
  finish = false
  u = {setmetatable({}, {__gc = function () finish = true end})}
  repeat u = {tostring(3) .. "x"} until finish
  assert(finish)
end
gc2()
print("gc2 ok")"###,
        "gc1 ok\ngc2 ok\n",
    );
}

/// The `__gc` x weak tables of the suite's `gc.lua`: a finalizer stored in
/// a weak-valued metatable dies before it can run.
#[test]
fn a_weak_valued_finalizer_is_collected_before_running() {
    check(
        r###"collectgarbage("restart")
do
  local u = setmetatable({}, {__gc = true})
  local m = getmetatable(u)
  setmetatable(m, {__mode = "v"})
  m.__gc = function (o) print("cannot happen") end
end
collectgarbage()
print("survived")"###,
        "survived\n",
    );
}

/// The second `__gc` x weak tables case of the suite's `gc.lua`: when a
/// finalizable object is resurrected, the weak-table entries it reached
/// are already cleared.
#[test]
fn finalizer_sees_weak_table_entries_cleared() {
    check(
        r###"collectgarbage("restart")
do
  local u = setmetatable({}, {__gc = true})
  local m = getmetatable(u)
  m.x = {[{0}] = 1, [0] = {1}}
  setmetatable(m.x, {__mode = "kv"})
  m.__gc = function (o)
    print(next(getmetatable(o).x) == nil and "empty" or "non-empty")
  end
end
collectgarbage()
print("done")"###,
        "empty\ndone\n",
    );
}

/// Adding `__gc` to an already-attached metatable does not mark the object;
/// calling `setmetatable` again afterwards does. Setting the same metatable
/// twice runs the finalizer once. Matches `lua5.5`.
#[test]
fn setting_gc_later_needs_setmetatable_again() {
    check_capture(
        r###"warn("@on")
collectgarbage("stop")
local mt1 = {}
local t1 = setmetatable({}, mt1)
mt1.__gc = function() print("t1") end
t1 = nil
collectgarbage("collect")
print("c1")
local mt2 = {}
local t2 = setmetatable({}, mt2)
mt2.__gc = function() print("t2") end
setmetatable(t2, mt2)
t2 = nil
collectgarbage("collect")
print("c2")
local mt3 = {__gc = function() print("t3") end}
local t3 = setmetatable({}, mt3)
setmetatable(t3, mt3)
t3 = nil
collectgarbage("collect")
print("c3")"###,
        "c1\nt2\nc2\nt3\nc3\n",
        "",
        None,
    );
}

/// Every `collectgarbage` option fails inside a finalizer (`lua_gc`
/// returns -1 under `GCSTPGC`): `param` returns -1, the others `nil`. A
/// `stop` there is ignored, so the collector still runs afterwards.
#[test]
fn collectgarbage_fails_inside_a_finalizer() {
    check_capture(
        r#"warn("@on")
setmetatable({}, {__gc = function()
  print(collectgarbage("count"), collectgarbage(), collectgarbage("step"))
  print(collectgarbage("isrunning"), collectgarbage("stop"), collectgarbage("restart"))
  print(collectgarbage("incremental"), collectgarbage("param", "pause"))
end})
collectgarbage()
print(collectgarbage("isrunning"))"#,
        "nil\tnil\tnil\nnil\tnil\tnil\nnil\t-1\ntrue\n",
        "",
        None,
    );
}

/// A collection requested inside a finalizer does nothing, so the
/// finalizer of an object it drops runs at the next collection, not nested
/// inside the running one.
#[test]
fn a_collection_inside_a_finalizer_runs_no_finalizer() {
    check_capture(
        r#"local a = setmetatable({}, {__gc = function() print("a") end})
setmetatable({}, {__gc = function()
  print("b start")
  a = nil
  collectgarbage()
  print("b end")
end})
collectgarbage()
collectgarbage()
print("end")"#,
        "b start\nb end\na\nend\n",
        "",
        None,
    );
}

/// A callable table works as a finalizer: the call goes through `__call`.
#[test]
fn a_callable_table_is_a_finalizer() {
    check_capture(
        r#"setmetatable({}, {__gc = setmetatable({}, {__call = function(_, o) print("called", type(o)) end})})
collectgarbage()"#,
        "called\ttable\n",
        "",
        None,
    );
}

/// `luaE_warnerror` shows only string error objects; numbers are not
/// converted.
#[test]
fn a_finalizer_error_that_is_not_a_string_warns_without_it() {
    check_capture(
        r#"warn("@on")
local t = {
  setmetatable({}, {__gc = function() error(42) end}),
  setmetatable({}, {__gc = function() error({}) end}),
  setmetatable({}, {__gc = function() error("text", 0) end}),
}
t = nil
collectgarbage()"#,
        "",
        "Lua warning: error in __gc (text)\n\
         Lua warning: error in __gc (error object is not a string)\n\
         Lua warning: error in __gc (error object is not a string)\n",
        None,
    );
}

/// An object waiting for its finalizer is still marked for finalization
/// (`tofinalize`), so a `setmetatable` on it from another finalizer does
/// not mark it again and its finalizer runs once.
#[test]
fn an_object_waiting_for_its_finalizer_is_not_marked_twice() {
    check_capture(
        r#"local mt = {__gc = function(o) print("fin", o.name) end}
do
  local x = setmetatable({name = "x"}, mt)
  setmetatable({name = "y"}, {__gc = function() print("y"); setmetatable(x, mt) end})
end
collectgarbage()
print("after")
collectgarbage()
print("end")"#,
        "y\nfin\tx\nafter\nend\n",
        "",
        None,
    );
}

/// `collectgarbage("step")` calls the pending finalizers, even with the
/// collector stopped, and reports the end of the cycle only once none is
/// left.
#[test]
fn steps_call_finalizers_while_the_collector_is_stopped() {
    check_capture(
        r#"collectgarbage("incremental")
collectgarbage()
collectgarbage("stop")
local a = setmetatable({}, {__gc = function() print("a") end})
local b = setmetatable({}, {__gc = function() print("b") end})
a, b = nil, nil
for i = 1, 1000 do if collectgarbage("step", 0) then print("done") break end end
print(collectgarbage("isrunning"))"#,
        "b\na\ndone\nfalse\n",
        "",
        None,
    );
}

/// At close every object runs its finalizer, newest first. Meanwhile
/// `collectgarbage` fails and objects marked for finalization get no
/// finalizer (`GCSTPCLS`).
#[test]
fn closing_the_state_marks_no_new_finalizers() {
    check_close(
        r#"local first = setmetatable({}, {__gc = function() print("first") end})
local second = setmetatable({}, {__gc = function()
  print("second", collectgarbage("count"))
  setmetatable({}, {__gc = function() print("never") end})
end})
print("exit")"#,
        "exit\nsecond\tnil\nfirst\n",
        "",
    );
}

/// A full collection that called a finalizer ends in pause (`fullinc`), so
/// the next cycle driven by `collectgarbage("step")` collects: with an
/// object that re-registers itself for finalization in its `__gc` (the
/// suite's `tracegc`), the first stepped cycle after `collectgarbage()`
/// used to report its end at once, freeing nothing (`gc.lua:64` under
/// `all.lua`, #60).
#[test]
fn a_stepped_cycle_after_a_full_collection_with_finalizers_collects() {
    check_libs(
        r#"collectgarbage("incremental")
local fin = 0
local mt = {}
mt.__gc = function (o) fin = fin + 1 debug.setmetatable(o, mt) end
setmetatable({}, mt)
collectgarbage()
collectgarbage"stop"
for k = 1, 3 do
  collectgarbage()
  local f0 = fin
  local a = {}
  for i = 1, 100 do a[i] = {{}}; local b = {} end
  local x = collectgarbage"count"
  local i = 0
  repeat i = i + 1 until collectgarbage("step", 10) or i > 100000
  print(k, i <= 100000, collectgarbage"count" < x, fin - f0)
end
print(collectgarbage"isrunning")
"#,
        "1\ttrue\ttrue\t1\n2\ttrue\ttrue\t1\n3\ttrue\ttrue\t1\nfalse\n",
    );
}
