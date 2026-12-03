//! GC tests: the incremental collector, write barriers and `collectgarbage`
//! (#43).
//!
//! The cases are differential: the expected output is what
//! `printf '%s' "$SRC" | lua5.5 -` prints, and every snippet also runs with
//! `gc_stress` and `gc_step_stress`.
//!
//! `collectgarbage("count")` and the default `stepsize` value depend on the
//! size of the C objects, so the tests never print them: they check their
//! types and that a value set with `param` reads back, which is identical in
//! both implementations. The collector's own behaviour under steps is
//! covered by the heap tests in `heap/gc/tests.rs`.

use super::check;

#[test]
fn stop_restart_and_isrunning() {
    check(
        "print(collectgarbage('isrunning'))
print(collectgarbage('stop'))
print(collectgarbage('isrunning'))
print(collectgarbage('restart'))
print(collectgarbage('isrunning'))",
        "true
0
false
0
true
",
    );
}

#[test]
fn parameters_read_and_write() {
    check(
        "print(collectgarbage('param', 'pause'))
print(collectgarbage('param', 'pause', 100))
print(collectgarbage('param', 'pause'))
print(collectgarbage('param', 'stepmul'))
print(collectgarbage('param', 'minormul'))
print(collectgarbage('param', 'majorminor'))
print(collectgarbage('param', 'minormajor'))",
        "250
250
100
200
20
50
68
",
    );
}

#[test]
fn stepsize_reads_back_what_was_set() {
    // Its default is 200 * sizeof(Table), which differs between the C heap
    // and this one, but the encoding round-trips a clean value.
    check(
        "print(type(collectgarbage('param', 'stepsize', 400)))
print(collectgarbage('param', 'stepsize'))",
        "number
400
",
    );
}

#[test]
fn modes_report_the_previous_one() {
    // The standalone interpreter starts in generational mode (`lua.c`);
    // the first line makes the incremental test mode start there too.
    check(
        "collectgarbage('generational')
print(collectgarbage('incremental'))
print(collectgarbage('generational'))
print(collectgarbage('incremental'))
print(collectgarbage('incremental'))",
        "generational
incremental
generational
incremental
",
    );
}

#[test]
fn count_is_a_number_and_step_a_boolean() {
    check(
        "print(type(collectgarbage('count')), collectgarbage('count') >= 0)
print(type(collectgarbage('step')), type(collectgarbage('step', 4)))",
        "number\ttrue
boolean\tboolean
",
    );
}

#[test]
fn step_runs_while_collection_is_stopped() {
    check(
        "collectgarbage('stop')
print(collectgarbage('isrunning'))
print(type(collectgarbage('step')))
print(type(collectgarbage('step', 1000)))",
        "false
boolean
boolean
",
    );
}

#[test]
fn collect_returns_zero() {
    check(
        "print(collectgarbage('collect'))
print(collectgarbage('collect'))",
        "0
0
",
    );
}

#[test]
fn argument_errors() {
    check(
        "print(pcall(collectgarbage, 'bogus'))
print(pcall(collectgarbage, 'param', 'bogus'))
print(pcall(collectgarbage, 'param'))",
        "false\tbad argument #1 to 'collectgarbage' (invalid option 'bogus')
false\tbad argument #2 to 'collectgarbage' (invalid option 'bogus')
false\tbad argument #2 to 'collectgarbage' (string expected, got no value)
",
    );
}

#[test]
fn coroutine_switches_keep_the_byte_count_exact() {
    // Each coroutine grows its stack to a different size, and a collection
    // shrinks it, between switches. `run_mode` then checks that
    // `total_bytes` still matches a recount of the heap.
    check(
        "local function deep(n, ...) if n == 0 then return select('#', ...) end return deep(n - 1, n, ...) end
local sum = 0
for i = 1, 12 do
  local co = coroutine.wrap(function() coroutine.yield(deep(100 * i)) return deep(10) end)
  sum = sum + co() + co()
end
collectgarbage()
print(sum)",
        "7920
",
    );
}

#[test]
fn parameters_are_truncated_to_a_c_int() {
    // `luaB_collectgarbage` passes the value as an `int`: 2^32 + 100 is 100,
    // 3000000000 is negative (so it only reads) and 2^40 is 0.
    check(
        "print(collectgarbage('param', 'pause', (1 << 32) + 100))
print(collectgarbage('param', 'pause', 3000000000))
print(collectgarbage('param', 'pause', 1 << 40))
print(collectgarbage('param', 'pause'))",
        "250
100
100
0
",
    );
}

#[test]
fn step_returns_true_when_a_cycle_ends() {
    // A cycle over a thousand live tables takes more than one basic step,
    // and `step` reports the step that finishes it. Only the normal mode:
    // `gc_stress` collects fully before every call of `collectgarbage`, so
    // each `step` would start a new cycle and the loop would never end (the
    // reference behaves the same under such a schedule).
    let outcome = super::run(
        "collectgarbage('incremental')
collectgarbage()
local t = {}
for i = 1, 1000 do t[i] = {i} end
local steps = 0
repeat steps = steps + 1 until collectgarbage('step')
print(steps > 1, collectgarbage('step') ~= nil, #t)",
        false,
    );
    assert_eq!(outcome.output, "true\ttrue\t1000\n");
    assert_eq!(outcome.error, None);
}
