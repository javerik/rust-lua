//! Regression tests for bugs found reviewing the performance work (#90).
//!
//! Expected strings are what `lua5.5 -` prints for each snippet.

use super::check_libs;

/// A resume whose arguments overflow the callee reports the error and leaves the resumer running.
#[test]
fn resume_with_many_arguments_stays_usable() {
    check_libs(
        r###"local t = {}
for i = 1, 600000 do t[i] = i end
local co = coroutine.create(function (...) return select('#', ...) end)
print(pcall(coroutine.resume, co, table.unpack(t, 1, 600000)))
print(coroutine.status(co))
print("alive")"###,
        r###"true	false	stdin:3: stack overflow
dead
alive
"###,
    );
}

/// Large but valid result lists cross a resume in full.
#[test]
fn resume_returns_many_results() {
    check_libs(
        r###"local t = {}
for i = 1, 600000 do t[i] = i end
local co = coroutine.create(function () return table.unpack(t, 1, 600000) end)
print(select('#', coroutine.resume(co)))"###,
        r###"600001
"###,
    );
}

/// Results beyond the stack limit fail the resume.
#[test]
fn resume_with_too_many_results_is_an_error() {
    check_libs(
        r###"local t = {}
for i = 1, 600000 do t[i] = i end
local co = coroutine.create(function () return table.unpack(t, 1, 600000) end)
local function f(...)
  local ok, msg = coroutine.resume(co)
  return ok, msg
end
print(f(table.unpack(t, 1, 500000)))
print(coroutine.status(co))"###,
        r###"false	too many results to resume
dead
"###,
    );
}

/// Call, return and line hooks fire for every frame of a self-recursive function.
#[test]
fn hooks_see_self_recursive_calls() {
    check_libs(
        r###"local log = {}
local function f(x)
  if x > 0 then
    local r = f(x - 1)
    return r
  end
  return 0
end
debug.sethook(function (e, l) log[#log + 1] = e .. ":" .. tostring(l) end, "crl")
f(2)
debug.sethook()
print(table.concat(log, " "))"###,
        r###"return:nil line:10 call:nil line:3 line:4 call:nil line:3 line:4 call:nil line:3 line:7 return:nil line:5 return:nil line:5 return:nil line:11 call:nil
"###,
    );
}

/// A join inside a metamethod changes the running frame's upvalue at once.
#[test]
fn upvaluejoin_in_a_metamethod_is_seen_at_once() {
    check_libs(
        r###"local up1, up2 = "orig", "joined"
local f
local function g() return up2 end
local a = setmetatable({}, {__add = function ()
  debug.upvaluejoin(f, 1, g, 1)
  return 0
end})
f = function ()
  local before = up1
  local _ = a + a
  return before, up1
end
print(f())"###,
        r###"orig	joined
"###,
    );
}

/// A join inside a line hook changes the running frame's upvalue at once.
#[test]
fn upvaluejoin_in_a_hook_is_seen_at_once() {
    check_libs(
        r###"local up1, up2 = "h-orig", "h-joined"
local function g() return up2 end
local f
local joined = false
f = function ()
  local before = up1
  local x = 1
  local after = up1
  return before, after
end
debug.sethook(function ()
  if not joined and debug.getinfo(2, "f").func == f and debug.getinfo(2, "l").currentline == 8 then
    joined = true
    debug.upvaluejoin(f, 1, g, 1)
  end
end, "l")
local a, b = f()
debug.sethook()
print(a, b)"###,
        r###"h-orig	h-joined
"###,
    );
}

/// A join inside a for iterator changes the running frame's upvalue.
#[test]
fn upvaluejoin_in_a_generic_for_iterator_is_seen() {
    check_libs(
        r###"local up1, up2 = "orig", "joined"
local function g() return up2 end
local f
local function iter(_, i)
  if i < 1 then debug.upvaluejoin(f, 1, g, 1) return i + 1 end
end
f = function ()
  local before = up1
  for _ in iter, nil, 0 do end
  return before, up1
end
print(f())"###,
        r###"orig	joined
"###,
    );
}

/// A self-call after a join reads the joined upvalue.
#[test]
fn self_recursion_after_a_join_reads_the_new_upvalue() {
    check_libs(
        r###"local up1, up2 = "orig", "joined"
local function g() return up2 end
local f
f = function (n)
  if n == 0 then return up1 end
  debug.upvaluejoin(f, 1, g, 1)
  return (f(n - 1))
end
print(f(1))"###,
        r###"joined
"###,
    );
}

/// Long string constants keep their value through the loader's deduplication.
#[test]
fn equal_long_string_constants_are_one_object() {
    check_libs(
        r###"local a = "0123456789012345678901234567890123456789012345678901234567890"
local b = "0123456789012345678901234567890123456789012345678901234567890"
local c = "0123456789012345678901234567890123456789012345678901234567891"
print(a == b, a == c, #a)"###,
        r###"true	false	61
"###,
    );
}

/// Frame growth and stack growth while resuming stay exactly accounted.
#[test]
fn deep_recursion_keeps_byte_accounting_exact() {
    check_libs(
        r###"local function deep(n) if n == 0 then return 0 end return 1 + deep(n - 1) end
print(deep(5000))
local co = coroutine.wrap(function () return table.unpack({}, 1, 3000) end)
print(select('#', co()))"###,
        r###"5000
3000
"###,
    );
}

/// Integer keys outside the address space never map onto an array slot.
#[test]
fn huge_integer_keys_have_no_array_slot() {
    assert_ne!(crate::table::int_key_index(0x1_0000_0001), 0);
    assert_eq!(crate::table::int_key_index(0), usize::MAX);
    assert_eq!(crate::table::int_key_index(1), 0);
}
