//! Userdata payloads, user values and registered metatables (#45).
//!
//! The snippets use test-only userdata types built with the `lauxlib.rs`
//! helpers the io (#13) and debug (#15) libraries use: `newcounter` makes a
//! `Counter` (`lua_newuserdatauv` with `luaL_newmetatable` and
//! `luaL_setmetatable`), `incr` checks its argument with `luaL_checkudata`
//! and changes the payload, and `getuv`/`setuv` behave like
//! `debug.getuservalue`/`debug.setuservalue`. The expected messages are
//! those `lua5.5` gives for the same calls on its own userdata (`FILE*`
//! for `io.stdout`, `debug.setuservalue`). Every snippet runs in every
//! collector mode, and the harness checks that the byte estimate matches a
//! recount, which covers a payload that grows.

use alloc::boxed::Box;
use alloc::vec::Vec;
use core::mem::size_of;
use core::sync::atomic::{AtomicUsize, Ordering};

use super::check_with_setup;
use crate::value::{Payload, Value};
use crate::vm::{LuaError, State};

/// The registry name of the test type `Counter`.
const COUNTER: &str = "Counter";

/// The registry name of the test type `Tracked`.
const TRACKED: &str = "Tracked";

/// The registry name of the test type `Other`.
const OTHER: &str = "Other";

/// The payload of a `Counter`: a count and a log that grows with every
/// `incr`, so the heap has to count the payload's growth.
struct Counter {
    n: i64,
    log: Vec<u8>,
}

impl Payload for Counter {
    fn heap_bytes(&self) -> usize {
        size_of::<Self>() + self.log.capacity()
    }
}

/// How many `Tracked` payloads were dropped. Only
/// [`payload_is_dropped_after_the_finalizer`] creates them (the tests run
/// in parallel), the others use `Other`.
static DROPPED: AtomicUsize = AtomicUsize::new(0);

/// A payload that counts its drops in [`DROPPED`].
struct Tracked;

impl Payload for Tracked {}

impl Drop for Tracked {
    fn drop(&mut self) {
        DROPPED.fetch_add(1, Ordering::Relaxed);
    }
}

/// The payload of `Other`, a second registered type.
struct Other;

impl Payload for Other {}

fn setup(state: &mut State) {
    state.open_string();
    state.register("newcounter", new_counter);
    state.register("incr", incr);
    state.register("iscounter", is_counter);
    state.register("getuv", get_uv);
    state.register("setuv", set_uv);
    state.register("newtracked", new_tracked);
    state.register("newother", new_other);
    state.register("newlight", new_light);
    state.register("ndropped", n_dropped);
}

/// `newcounter([nuv])`: a new `Counter` with `nuv` user values.
fn new_counter(state: &mut State) -> Result<usize, LuaError> {
    let nuv = state.opt_integer(1, 0)?;
    let Ok(nuv) = usize::try_from(nuv) else {
        return Err(state.runerror("invalid user value count"));
    };
    state.new_metatable(COUNTER)?;
    let payload = Counter {
        n: 0,
        log: Vec::new(),
    };
    let u = state.new_userdata(Some(Box::new(payload)), nuv);
    state.set_registered_metatable(Value::Userdata(u), COUNTER)?;
    state.push(Value::Userdata(u))?;
    Ok(1)
}

/// `incr(counter [, by])`: adds `by` (1) to the count and returns it.
fn incr(state: &mut State) -> Result<usize, LuaError> {
    let u = state.check_udata(1, COUNTER)?;
    let by = state.opt_integer(2, 1)?;
    let n = state.userdata_payload_mut(u, |c: &mut Counter| {
        c.n = c.n.wrapping_add(by);
        c.log.push(b'+');
        c.n
    })?;
    let Some(n) = n else {
        return Err(state.runerror("Counter without its payload"));
    };
    state.push(Value::Integer(n))?;
    Ok(1)
}

/// `iscounter(v)`: whether `v` is a `Counter` (`luaL_testudata`), checked
/// against the payload type too.
fn is_counter(state: &mut State) -> Result<usize, LuaError> {
    let is = match state.test_udata(1, COUNTER)? {
        Some(u) => state.userdata_payload::<Counter>(u)?.is_some(),
        None => false,
    };
    state.push(Value::Boolean(is))?;
    Ok(1)
}

/// `getuv(u [, n])`, as `db_getuservalue`: user value `n` (1) and `true`,
/// or `nil` if `u` is not a userdata or has no user value `n`.
fn get_uv(state: &mut State) -> Result<usize, LuaError> {
    let n = state.opt_integer(2, 1)?;
    let Value::Userdata(u) = state.arg(1) else {
        state.push(Value::Nil)?;
        return Ok(1);
    };
    match state.user_value(u, usize::try_from(n).unwrap_or(0))? {
        Some(v) => {
            state.push(v)?;
            state.push(Value::Boolean(true))?;
            Ok(2)
        }
        None => {
            state.push(Value::Nil)?;
            Ok(1)
        }
    }
}

/// `setuv(u, v [, n])`, as `db_setuservalue`: sets user value `n` (1) and
/// returns `u`, or `nil` if `u` has no user value `n`.
fn set_uv(state: &mut State) -> Result<usize, LuaError> {
    let n = state.opt_integer(3, 1)?;
    let Value::Userdata(u) = state.arg(1) else {
        return Err(state.type_error(1, "userdata"));
    };
    state.check_any(2)?;
    let set = state.set_user_value(u, usize::try_from(n).unwrap_or(0), state.arg(2))?;
    state.push(if set { Value::Userdata(u) } else { Value::Nil })?;
    Ok(1)
}

/// `newtracked()`: a new `Tracked` without user values.
fn new_tracked(state: &mut State) -> Result<usize, LuaError> {
    state.new_metatable(TRACKED)?;
    let u = state.new_userdata(Some(Box::new(Tracked)), 0);
    state.set_registered_metatable(Value::Userdata(u), TRACKED)?;
    state.push(Value::Userdata(u))?;
    Ok(1)
}

/// `newother()`: a new `Other` without user values.
fn new_other(state: &mut State) -> Result<usize, LuaError> {
    state.new_metatable(OTHER)?;
    let u = state.new_userdata(Some(Box::new(Other)), 0);
    state.set_registered_metatable(Value::Userdata(u), OTHER)?;
    state.push(Value::Userdata(u))?;
    Ok(1)
}

/// `newlight()`: the null light userdata, for `string.format("%p")`.
fn new_light(state: &mut State) -> Result<usize, LuaError> {
    state.push(Value::LightUserdata(0))?;
    Ok(1)
}

/// `ndropped()`: how many `Tracked` payloads were dropped so far.
fn n_dropped(state: &mut State) -> Result<usize, LuaError> {
    let n = DROPPED.load(Ordering::Relaxed);
    state.push(Value::Integer(i64::try_from(n).unwrap_or(i64::MAX)))?;
    Ok(1)
}

#[test]
fn registered_metatable_names_the_type() {
    check_with_setup(
        r#"local a, b = newcounter(), newcounter()
print(type(a), getmetatable(a) == getmetatable(b), getmetatable(a).__name)
print(tostring(a):sub(1, 10))
print(incr(a), incr(a), incr(a, 10), incr(b))
print(iscounter(a), iscounter({}), iscounter(), iscounter(newother()),
  iscounter(setmetatable({}, getmetatable(a))))"#,
        setup,
        "userdata\ttrue\tCounter\nCounter: 0\n1\t2\t12\t1\ntrue\tfalse\tfalse\tfalse\tfalse\n",
        None,
    );
}

// `luaL_checkudata` names the argument's `__name` type, as `lua5.5` does
// for `getmetatable(io.stdout).__index.close` called the same way.
#[test]
fn check_udata_errors() {
    check_with_setup(
        r#"local a = newcounter()
print(pcall(incr, {}))
print(pcall(incr))
print(pcall(incr, setmetatable({}, {__name = "My"})))
print(pcall(incr, newother()))
print(pcall(incr, setmetatable({}, getmetatable(a))))
incr(5)"#,
        setup,
        "false\tbad argument #1 to 'incr' (Counter expected, got table)\n\
         false\tbad argument #1 to 'incr' (Counter expected, got no value)\n\
         false\tbad argument #1 to 'incr' (Counter expected, got My)\n\
         false\tbad argument #1 to 'incr' (Counter expected, got Other)\n\
         false\tbad argument #1 to 'incr' (Counter expected, got Counter)\n",
        Some("stdin:7: bad argument #1 to 'incr' (Counter expected, got number)"),
    );
}

#[test]
fn user_values() {
    check_with_setup(
        r#"local c = newcounter(2)
print(getuv(c), getuv(c, 2))
print(getuv(c, 3), getuv(c, 0), getuv(c, -1), getuv({}))
print(setuv(c, {x = 1}) == c, setuv(c, "s", 2) == c, setuv(c, 1, 3), setuv(c, 1, 0))
collectgarbage()
print(getuv(c).x, getuv(c, 2))
print(getuv(newcounter()))
print(pcall(setuv, {}, 1))
print(pcall(setuv, c))"#,
        setup,
        "nil\tnil\ttrue\n\
         nil\tnil\tnil\tnil\n\
         true\ttrue\tnil\tnil\n\
         1\ts\ttrue\n\
         nil\n\
         false\tbad argument #1 to 'setuv' (userdata expected, got table)\n\
         false\tbad argument #2 to 'setuv' (value expected)\n",
        None,
    );
}

/// [`setup`] with the `debug` library, for the real `debug.getuservalue`
/// and `debug.setuservalue` (the helpers above mirror them).
fn setup_with_debug(state: &mut State) {
    setup(state);
    state.open_debug();
}

#[test]
fn debug_user_values_on_userdata() {
    check_with_setup(
        r#"local c = newcounter(2)
print(debug.getuservalue(c), debug.getuservalue(c, 2))
print(debug.setuservalue(c, {x = 1}) == c, debug.setuservalue(c, "s", 2) == c)
print(debug.setuservalue(c, 1, 3), debug.setuservalue(c, 1, 0))
local v, ok = debug.getuservalue(c)
print(v.x, ok, debug.getuservalue(c, 2))
print(debug.getuservalue(c, 3), debug.getuservalue(c, 0))
print(pcall(debug.setuservalue, c))"#,
        setup_with_debug,
        "nil\tnil\ttrue\ntrue\ttrue\nnil\tnil\n1\ttrue\ts\ttrue\nnil\tnil\nfalse\tbad argument #2 to 'debug.setuservalue' (value expected)\n",
        None,
    );
}

/// [`setup`] with the string library, for `string.format("%p")`.
fn setup_with_string(state: &mut State) {
    setup(state);
    state.open_string();
}

/// `string.format("%p")` of a userdata uses the same handle identity as
/// `tostring`, and the null light userdata prints `(null)`.
#[test]
fn format_pointer_of_a_userdata() {
    check_with_setup(
        r#"local c = newcounter()
local p = string.format("%p", c)
print(p:sub(1, 2), tostring(c):sub(-#p) == p)
print(string.format("%p", newlight()))"#,
        setup_with_string,
        "0x\ttrue\n(null)\n",
        None,
    );
}

/// `luaL_setmetatable` only accepts a table or a userdata; the error is a
/// Rust-side branch because Lua cannot pass a plain number to the helper.
#[test]
fn set_registered_metatable_rejects_other_values() {
    let mut state = State {
        output: crate::vm::Output::Buffer(Vec::new()),
        ..State::default()
    };
    state.new_metatable(COUNTER).unwrap();
    let error = state
        .set_registered_metatable(Value::Integer(1), COUNTER)
        .unwrap_err();
    assert_eq!(
        state.error_message(&error),
        b"table or userdata expected".as_slice()
    );
}

// New tables stored into a userdata while collection steps run at every
// safe point (`StepStress`) stay alive. That the forward barrier is what
// keeps them alive when the userdata is already black is checked in
// `heap/gc/tests.rs` (`barrier_keeps_a_user_value_alive`), which can stop
// the collector at that point.
#[test]
fn user_values_survive_incremental_steps() {
    check_with_setup(
        r#"local c = newcounter(1)
for round = 1, 30 do
  local junk = {}
  for i = 1, 20 do junk[i] = {i} end
  setuv(c, {round, {}})
end
collectgarbage()
local v = getuv(c)
print(v[1], type(v[2]))"#,
        setup,
        "30\ttable\n",
        None,
    );
}

// A finalizer on a registered metatable (`luaL_setmetatable` checks for
// `__gc`) runs while the payload is still there; the payload is dropped
// only when the resurrected userdata is collected for good.
#[test]
fn payload_is_dropped_after_the_finalizer() {
    check_with_setup(
        r#"local mt = getmetatable(newtracked())
collectgarbage()
local base = ndropped()
mt.__gc = function(u) saved = u print("gc", ndropped() - base) end
local t = newtracked()
t = nil
collectgarbage()
print("resurrected", ndropped() - base, type(saved))
saved = nil
collectgarbage()
print("freed", ndropped() - base)"#,
        setup,
        "gc\t0\nresurrected\t0\tuserdata\nfreed\t1\n",
        None,
    );
}
