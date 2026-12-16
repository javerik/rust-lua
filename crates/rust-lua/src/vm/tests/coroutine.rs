//! Tests of coroutines and the coroutine library (#8).
//!
//! The snippets run like scripts of the standalone interpreter
//! ([`check_cli`]), so the expected strings are what `lua5.5 -` prints
//! for them, with tracebacks and argument errors that name
//! `coroutine.*` functions as with the standard libraries. Yields across
//! Rust functions without continuations are tested with the interrupt
//! runner in `errors.rs`, which runs its snippets in a coroutine.

use super::errors::check_cli;

/// Values flow both ways through `resume` and `yield`, and the status follows the coroutine's life.
#[test]
fn resume_and_yield() {
    check_cli(
        r###"local co = coroutine.create(function (a, b)
  print("start", a, b)
  local c, d = coroutine.yield(a + b)
  print("got", c, d)
  local e = coroutine.yield(c * d)
  return e, "end"
end)
print(coroutine.status(co))
print(coroutine.resume(co, 1, 2))
print(coroutine.status(co))
print(coroutine.resume(co, 3, 4))
print(coroutine.resume(co, 5))
print(coroutine.status(co))
print(coroutine.resume(co))
print(coroutine.resume(coroutine.create(function (...) return ... end), 1, nil, 3, nil))
local co2 = coroutine.create(function () coroutine.yield() end)
print(coroutine.resume(co2))
print(coroutine.resume(co2, "x", "y"))"###,
        "suspended\nstart\t1\t2\ntrue\t3\nsuspended\ngot\t3\t4\ntrue\t12\ntrue\t5\tend\ndead\nfalse\tcannot resume dead coroutine\ntrue\t1\tnil\t3\tnil\ntrue\ntrue\n",
        None,
    );
}

/// `running`, `status` and `isyieldable` for the main thread, a running, a normal and a suspended coroutine; a running or normal coroutine cannot be resumed.
#[test]
fn status_running_yieldable() {
    check_cli(
        r###"local main, ismain = coroutine.running()
print(ismain, coroutine.isyieldable(), coroutine.status(main))
local co1
co1 = coroutine.create(function ()
  local me, im = coroutine.running()
  print(me == co1, im, coroutine.status(co1), coroutine.isyieldable())
  print(coroutine.status(main), coroutine.isyieldable(main))
  print(coroutine.resume(co1))
  local co2 = coroutine.create(function ()
    print(coroutine.status(co1), coroutine.isyieldable(co1))
    print(coroutine.resume(co1))
    print(coroutine.resume(main))
  end)
  print(coroutine.isyieldable(co2))
  coroutine.resume(co2)
  print(coroutine.status(co2))
end)
coroutine.resume(co1)
print(coroutine.resume(main))
print(coroutine.status(co1))"###,
        "true\tfalse\trunning\ntrue\tfalse\trunning\ttrue\nnormal\tfalse\nfalse\tcannot resume non-suspended coroutine\ntrue\nnormal\ttrue\nfalse\tcannot resume non-suspended coroutine\nfalse\tcannot resume non-suspended coroutine\ndead\nfalse\tcannot resume non-suspended coroutine\ndead\n",
        None,
    );
}

/// `wrap` makes generators for `for` loops; a dead wrapped coroutine reports its error with the caller's position.
#[test]
fn wrap_generators() {
    check_cli(
        r###"local function range (n)
  return coroutine.wrap(function ()
    for i = 1, n do coroutine.yield(i, i * i) end
  end)
end
for i, sq in range(4) do print(i, sq) end
local gen = coroutine.wrap(function (...)
  print(...)
  local x, y = coroutine.yield()
  return y, x
end)
gen(1, 2, 3)
print(gen("x", "y"))
print(pcall(gen))
print(pcall(function () return gen() end))
local function walk (t)
  return coroutine.wrap(function ()
    local function rec (t, depth)
      for i = 1, #t do
        if t[i] == "sub" then rec(t.sub, depth + 1) else coroutine.yield(t[i], depth) end
      end
    end
    rec(t, 0)
  end)
end
for v, d in walk({"a", "sub", "c", sub = {"b1", "b2"}}) do print(v, d) end"###,
        "1\t1\n2\t4\n3\t9\n4\t16\n1\t2\t3\ny\tx\nfalse\tcannot resume dead coroutine\nfalse\tstdin:15: cannot resume dead coroutine\na\t0\nb1\t1\nb2\t1\nc\t0\n",
        None,
    );
}

/// Errors inside a coroutine kill it and are returned by `resume` with their position; `wrap` raises them again, a string with the caller's position.
#[test]
fn errors() {
    check_cli(
        r###"local co = coroutine.create(function (x) local y = x + nil end)
print(coroutine.resume(co, 1))
print(coroutine.status(co))
print(coroutine.resume(co))
local co2 = coroutine.create(function () error({code = 1}) end)
local ok, e = coroutine.resume(co2)
print(ok, e.code)
local w = coroutine.wrap(function () error("boom") end)
print(pcall(w))
local w2 = coroutine.wrap(function () error("boom", 0) end)
print(pcall(function () w2() end))
local w3 = coroutine.wrap(function () error({code = 3}) end)
local ok3, e3 = pcall(function () return w3() end)
print(ok3, e3.code)
local w4 = coroutine.wrap(function () error() end)
print(pcall(function () return w4() end))
local w5 = coroutine.wrap(function () error(42) end)
print(pcall(function () return w5() end))
print(pcall(coroutine.wrap(function () local t = nil; return t.x end)))"###,
        "false\tstdin:1: attempt to perform arithmetic on a nil value\ndead\nfalse\tcannot resume dead coroutine\nfalse\t1\nfalse\tstdin:8: boom\nfalse\tstdin:11: boom\nfalse\t3\nfalse\tstdin:16: <no error object>\nfalse\t42\nfalse\tstdin:19: attempt to index a nil value (local 't')\n",
        None,
    );
}

/// Yields cross `pcall` and `xpcall`, which still catch errors raised after the resume, with the message handler.
#[test]
fn yield_across_pcall() {
    check_cli(
        r###"local co = coroutine.create(function ()
  local ok, v = pcall(function ()
    local a = coroutine.yield(1)
    error("after " .. a)
  end)
  print("pcall:", ok, v)
  print(xpcall(function () return coroutine.yield(2) + 1 end, function (m) return "handled: " .. m end))
  print(xpcall(function () local x = coroutine.yield(3); return x.y end, function (m) return "handled: " .. m end))
  print(pcall(pcall, coroutine.yield, 4))
  print(pcall(function () return pcall(function () coroutine.yield(5) error("inner") end) end))
  return "done"
end)
print(coroutine.resume(co))
print(coroutine.resume(co, "resume"))
print(coroutine.resume(co, 10))
print(coroutine.resume(co, nil))
print(coroutine.resume(co, "p"))
print(coroutine.resume(co))
print(coroutine.status(co))"###,
        "true\t1\npcall:\tfalse\tstdin:4: after resume\ntrue\t2\ntrue\t11\ntrue\t3\nfalse\thandled: stdin:8: attempt to index a nil value (local 'x')\ntrue\t4\ntrue\ttrue\tp\ntrue\t5\ntrue\tfalse\tstdin:10: inner\ntrue\tdone\ndead\n",
        None,
    );
}

/// Yields cross metamethods and the iterators of generic `for` loops; the interrupted instruction completes when resumed.
#[test]
fn yield_across_metamethods() {
    check_cli(
        r###"local mt = {
  __add = function (a, b) return coroutine.yield("add") end,
  __index = function (t, k) return coroutine.yield("index " .. k) end,
  __newindex = function (t, k, v) coroutine.yield("newindex " .. k) end,
  __lt = function (a, b) return coroutine.yield("lt") end,
  __le = function (a, b) return coroutine.yield("le") end,
  __eq = function (a, b) return coroutine.yield("eq") end,
  __concat = function (a, b) return coroutine.yield("concat") end,
  __len = function (a) return coroutine.yield("len") end,
  __unm = function (a) return coroutine.yield("unm") end,
  __call = function (self, x) return coroutine.yield("call " .. x) end,
}
local co = coroutine.wrap(function ()
  local a, b = setmetatable({}, mt), setmetatable({}, mt)
  print("add", a + 1)
  print("index", a.foo)
  a.bar = 1
  print("lt", a < b, "le", a <= b, "eq", a == b)
  print("concat", "x" .. a .. "y")
  print("len", #a, "unm", -a)
  print("call", a(7))
  for k in function (_, i) i = (i or 0) + 1 if i <= 2 then coroutine.yield("iter " .. i) return i end end do print("body", k) end
  return "fin"
end)
local v = co()
while v ~= "fin" do
  print("yielded", v)
  if v == "lt" or v == "le" or v == "eq" then v = co(false) else v = co(v .. "!") end
end"###,
        "yielded\tadd\nadd\tadd!\nyielded\tindex foo\nindex\tindex foo!\nyielded\tnewindex bar\nyielded\tlt\nyielded\tle\nyielded\teq\nlt\tfalse\tle\tfalse\teq\tfalse\nyielded\tconcat\nconcat\txconcat!\nyielded\tlen\nyielded\tunm\nlen\tlen!\tunm\tunm!\nyielded\tcall 7\ncall\tcall 7!\nyielded\titer 1\nbody\t1\nyielded\titer 2\nbody\t2\n",
        None,
    );
}

/// Yielding outside a coroutine or across a message handler is an error.
#[test]
fn c_call_boundaries() {
    check_cli(
        r###"print(pcall(coroutine.yield, 1))
print(coroutine.isyieldable())
local co = coroutine.create(function ()
  print(xpcall(error, function (m) return coroutine.isyieldable() end, "e"))
  print(xpcall(error, function (m) return coroutine.yield(m) end, "f"))
  return "ok"
end)
print(coroutine.resume(co))
coroutine.yield()"###,
        "false\tattempt to yield from outside a coroutine\nfalse\nfalse\tfalse\nfalse\terror in error handling\ntrue\tok\n",
        Some(
            "attempt to yield from outside a coroutine\nstack traceback:\n\t[C]: in field 'yield'\n\tstdin:9: in main chunk\n\t[C]: in ?",
        ),
    );
}

/// `close` runs the pending to-be-closed variables of a suspended or dead coroutine and returns the error status.
#[test]
fn close() {
    check_cli(
        r###"local function closer (name, fail)
  return setmetatable({}, {__close = function (_, e)
    print("close", name, e)
    if fail then error(fail, 0) end
  end})
end
local co = coroutine.create(function ()
  local a <close> = closer("a")
  local b <close> = closer("b")
  coroutine.yield(1)
  print("never")
end)
print(coroutine.resume(co))
print(coroutine.close(co))
print(coroutine.status(co))
print(coroutine.resume(co))
print(coroutine.close(co))
local co2 = coroutine.create(function ()
  local x <close> = closer("x")
  error("oops")
end)
print(coroutine.resume(co2))
print(coroutine.status(co2))
print(coroutine.close(co2))
print(coroutine.close(co2))
local co3 = coroutine.create(function ()
  local p <close> = closer("p")
  local q <close> = closer("q", "q failed")
  coroutine.yield()
end)
coroutine.resume(co3)
print(coroutine.close(co3))
print(coroutine.close(coroutine.create(print)))
local w = coroutine.wrap(function ()
  local c <close> = closer("c")
  error("bad")
end)
print(pcall(w))
local w2 = coroutine.wrap(function ()
  local c <close> = closer("c2", "close error")
  error("bad")
end)
print(pcall(w2))"###,
        "true\t1\nclose\tb\tnil\nclose\ta\tnil\ntrue\ndead\nfalse\tcannot resume dead coroutine\ntrue\nfalse\tstdin:20: oops\ndead\nclose\tx\tstdin:20: oops\nfalse\tstdin:20: oops\ntrue\nclose\tq\tnil\nclose\tp\tq failed\nfalse\tq failed\ntrue\nclose\tc\tstdin:36: bad\nfalse\tstdin:36: bad\nclose\tc2\tstdin:41: bad\nfalse\tclose error\n",
        None,
    );
}

/// `close` refuses normal coroutines and the main thread; a running coroutine closes itself.
#[test]
fn close_errors() {
    check_cli(
        r###"print(pcall(coroutine.close, coroutine.running()))
print(pcall(coroutine.close))
local outer
outer = coroutine.create(function ()
  local inner = coroutine.create(function ()
    print(pcall(coroutine.close, outer))
  end)
  coroutine.resume(inner)
end)
coroutine.resume(outer)
local function closer (name, fail)
  return setmetatable({}, {__close = function (_, e)
    print("close", name, e)
    if fail then error(fail, 0) end
  end})
end
local co = coroutine.create(function ()
  local a <close> = closer("a")
  pcall(function ()
    local b <close> = closer("b")
    coroutine.close()
    print("never")
  end)
  print("never")
end)
print(coroutine.resume(co))
print(coroutine.status(co))
local co2 = coroutine.create(function ()
  local a <close> = closer("a2", "a2 failed")
  coroutine.yield(1)
  coroutine.close()
end)
print(coroutine.resume(co2))
print(coroutine.resume(co2))
print(coroutine.status(co2))
print(coroutine.close(co2))
print(coroutine.wrap(function () local z <close> = closer("z") coroutine.close() end)())"###,
        "false\tcannot close main thread\nfalse\tcannot close main thread\nfalse\tcannot close a normal coroutine\nclose\tb\tnil\nclose\ta\tnil\ntrue\ndead\ntrue\t1\nclose\ta2\tnil\nfalse\ta2 failed\ndead\nfalse\ta2 failed\nclose\tz\tnil\n\n",
        None,
    );
}

/// Argument errors and the reference messages for dead and non-suspended coroutines.
#[test]
fn argument_errors() {
    check_cli(
        r###"print(pcall(coroutine.create, 1))
print(pcall(coroutine.create))
print(pcall(coroutine.resume, {}))
print(pcall(coroutine.status, nil))
print(pcall(coroutine.wrap, "f"))
print(pcall(coroutine.isyieldable, 1))
print(pcall(coroutine.close, false))
local co = coroutine.create(function () end)
coroutine.resume(co)
print(coroutine.resume(co))
local self
self = coroutine.create(function () return coroutine.resume(self) end)
print(coroutine.resume(self))
local w
w = coroutine.wrap(function () return w() end)
print(pcall(w))
print(coroutine.resume(coroutine.create(function () return coroutine.resume(coroutine.running()) end)))"###,
        "false\tbad argument #1 to 'coroutine.create' (function expected, got number)\nfalse\tbad argument #1 to 'coroutine.create' (function expected, got no value)\nfalse\tbad argument #1 to 'coroutine.resume' (thread expected, got table)\nfalse\tbad argument #1 to 'coroutine.status' (thread expected, got nil)\nfalse\tbad argument #1 to 'coroutine.wrap' (function expected, got string)\nfalse\tbad argument #1 to 'coroutine.isyieldable' (thread expected, got number)\nfalse\tbad argument #1 to 'coroutine.close' (thread expected, got boolean)\nfalse\tcannot resume dead coroutine\ntrue\tfalse\tcannot resume non-suspended coroutine\nfalse\tstdin:15: cannot resume non-suspended coroutine\ntrue\tfalse\tcannot resume non-suspended coroutine\n",
        None,
    );
}

/// Closures share variables of suspended and normal threads.
#[test]
fn upvalues_across_threads() {
    check_cli(
        r###"local get, set
local co = coroutine.create(function ()
  local x = 1
  get = function () return x end
  set = function (v) x = v end
  coroutine.yield()
  print("x in co", x)
  x = x + 1
end)
coroutine.resume(co)
print(get())
set(42)
print(get())
coroutine.resume(co)
print(get())
local y = 1
coroutine.wrap(function () y = y + 1 end)()
print(y)
local fs = {}
for i = 1, 3 do
  fs[i] = coroutine.wrap(function () local n = i while true do n = n * 2 coroutine.yield(n) end end)
end
print(fs[1](), fs[2](), fs[3](), fs[1](), fs[3]())"###,
        "1\n42\nx in co\t42\n43\n2\n2\t4\t6\t4\t12\n",
        None,
    );
}

/// A `__close` method can yield when its scope ends normally, but not while a coroutine is closed.
#[test]
fn yield_in_close() {
    check_cli(
        r###"local co = coroutine.wrap(function ()
  do
    local x <close> = setmetatable({}, {__close = function () print("closing") coroutine.yield("from close") print("closed") end})
  end
  return "after"
end)
print(co())
print(co())
local co2 = coroutine.create(function ()
  local x <close> = setmetatable({}, {__close = function () coroutine.yield("never") end})
  coroutine.yield(1)
end)
coroutine.resume(co2)
print(coroutine.close(co2))"###,
        "closing\nfrom close\nclosed\nafter\nfalse\tattempt to yield across a C-call boundary\n",
        None,
    );
}

/// Loops inside coroutines, which grow the register window at their first
/// backward jump and continue in the threaded interpreter (#118): numeric,
/// `while`, `repeat` and generic `for` loops that yield, an error inside a
/// loop, `coroutine.close` with a pending to-be-closed variable, and a loop
/// in a coroutine resumed from another coroutine's loop.
#[test]
fn loops_inside_coroutines() {
    check_cli(
        r###"local gen = coroutine.wrap(function(n) for i = 1, n do coroutine.yield(i * i) end return "done" end)
local t = "" for _ = 1, 6 do t = t .. tostring(gen(5)) .. " " end
print(t)
local co = coroutine.create(function(a)
  local s = 0
  while true do s = s + a; if s > 50 then break end; a = coroutine.yield(s) end
  repeat s = s - 7 until s < 10
  return "end", s
end)
local out = ""
local ok, v = coroutine.resume(co, 3)
while coroutine.status(co) ~= "dead" do out = out .. v .. ","; ok, v = coroutine.resume(co, v + 1) end
print(out, ok, v)
local keys = coroutine.wrap(function(tab)
  local n = 0
  for k, x in pairs(tab) do n = n + x; coroutine.yield(k) end
  for i, x in ipairs({10, 20, 30}) do n = n + i * x end
  return n
end)
local seen = 0
local r = keys({a = 1, b = 2, c = 3})
while type(r) == "string" do seen = seen + 1; r = keys() end
print(seen, r)
local bad = coroutine.wrap(function() local s = 0 for i = 1, 1000 do s = s + i; if i == 600 then error("at " .. s) end end end)
print(pcall(bad))
local closed = {}
local cl = coroutine.create(function()
  local x <close> = setmetatable({}, {__close = function() closed[#closed + 1] = "closed" end})
  for i = 1, 10 do coroutine.yield(i) end
end)
coroutine.resume(cl); coroutine.resume(cl)
print(coroutine.close(cl), closed[1], coroutine.status(cl))
local outer = coroutine.wrap(function()
  local inner = coroutine.wrap(function() local s = 0 for i = 1, 300 do s = s + i end coroutine.yield(s) end)
  local s = 0 for i = 1, 200 do s = s + i end
  coroutine.yield(s + inner())
end)
print(outer())"###,
        "1 4 9 16 25 done \n3,7,15,31,\ttrue\tend\n3\t146\nfalse\tstdin:24: at 180300\ntrue\tclosed\tdead\n65250\n",
        None,
    );
}

/// Suspended coroutines that grew their stacks (for a 100-iteration loop's
/// threaded register window, or a deep call) shrink them on non-emergency
/// collections in both generational and incremental modes (#154), so the
/// 100-iteration case stays within 10% of the short-function case, and
/// resuming a shrunk coroutine still works and regrows its window when needed.
#[test]
fn suspended_coroutines_shrink_stacks() {
    let measure = |mode: &str, body: &str| -> f64 {
        let src = alloc::format!(
            r#"collectgarbage("{mode}")
local t = {{}}
for i = 1, 2000 do
  local co = coroutine.create(function() {body} end)
  local ok = coroutine.resume(co)
  assert(ok)
  t[i] = co
end
collectgarbage()
collectgarbage()
local kib = collectgarbage("count")
-- Resume a sample after shrinking to verify parked frames and window regrowth.
for i = 1, 20 do
  local ok, v = coroutine.resume(t[i], i)
  assert(ok and v == i)
end
print(kib)"#
        );
        let outcome = super::run_mode(&src, super::GcMode::Normal, |_| {});
        assert_eq!(outcome.error, None, "mode={mode}");
        outcome
            .output
            .trim()
            .parse::<f64>()
            .expect("numeric collectgarbage count")
    };

    let short_body = "local x = coroutine.yield(); return x";
    let loop_body =
        "local s = 0; for j = 1, 100 do s = s + j end; local x = coroutine.yield(s); return x";

    for mode in ["generational", "incremental"] {
        let short_kib = measure(mode, short_body);
        let loop_kib = measure(mode, loop_body);
        assert!(
            loop_kib <= short_kib * 1.10 && short_kib <= loop_kib * 1.10,
            "mode={mode}: loop_kib={loop_kib:.1} KiB vs short_kib={short_kib:.1} KiB (ratio {:.3})",
            loop_kib / short_kib
        );
    }

    // Also verify deep-stack coroutines shrink and survive gc_stress / step_stress.
    check_cli(
        r###"local function deep(n)
  if n == 0 then return coroutine.yield("bottom") end
  return deep(n - 1) + 1
end
local co = coroutine.create(function() return deep(80) end)
local ok, v = coroutine.resume(co)
collectgarbage()
collectgarbage()
local ok2, v2 = coroutine.resume(co, 10)
print(ok, v, ok2, v2)"###,
        "true\tbottom\ttrue\t90\n",
        None,
    );
}
