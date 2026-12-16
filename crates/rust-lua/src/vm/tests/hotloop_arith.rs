//! Differential VM tests for numeric `for` arithmetic loop acceleration (#127):
//! every supported arithmetic, load, move, bitwise and shift opcode (plus
//! `MMBIN*` companions) for integer and float loops, wrapping integer semantics,
//! bit-identical IEEE 754 float semantics (no reassociation, no FMA, `fmod`/
//! `floor`), entry type guards and metamethod side exits, mid-batch `//0`,
//! `%0` and float-to-integer side exits, count hooks, interrupts, and memory
//! accounting under `gc_stress`.
//!
//! Expected strings are the output of `/usr/bin/lua5.5 -` for each snippet.

use super::check_libs;

#[test]
fn int_for_all_arith_and_load_opcodes() {
    check_libs(
        r###"local a, b, c, d, e, f, g, h = 0, 1, 0.0, 0.0, 0, 0, 0.0, 0
local k1, k2 = 3, 5
local big = 100000
for i = 1, 4500 do
  local m = i
  local li = 7
  local lf = 1.25
  local lki = 1000000
  local lkf = 0.375
  a = a + m * 2 - 1 + li
  b = (b + i) - k1
  e = e + (i * k2) // 3 + (i % 7) - (i // k1) + (i % k2)
  c = c + i / 2.0 + lf - lkf + (i / k1)
  d = d + (i % 4 + 1) ^ 2 + (2 ^ (i % 5))
  f = f + (-i) + (lki // 1000)
  g = g + (i + 1.5) - (i - 0.5) + (i * 0.25)
  h = h + (i + 500000) - (i - 500000) + big
end
print(a, b, e, f, h)
print(string.format("%a %a %a", c, d, g))"###,
        "20281500\t10113751\t13525503\t-5627250\t4950000000\n0x1.01ab61p+23 0x1.e1a4p+15 0x1.362864p+21\n",
    );
}

#[test]
fn int_for_all_bitwise_and_shift_opcodes() {
    check_libs(
        r###"local a, b, c, d, e, f, g = 0, 0, 0, 0, 0, 0, 0
local mask = 0x55aa
local sh = 3
for i = 1, 4500 do
  local x = i * 2654435761
  a = (a + (x & mask)) ~ (x | 0x0f0f)
  b = b + (x & 0xff) + (x | 0x10) + (x ~ 0x55)
  c = c ~ ((i << sh) | (i >> sh))
  d = d ~ ((1 << (i % 65)) + (x >> 7) + (i << 2))
  e = e + (~i)
  f = f + (3.0 & i) + (5.0 | (i & 7)) + (6.0 ~ (i & 7))
  g = g + (1 << (i % 5 + 0.0)) + ((i + 0.0) >> 1) + (~(i + 0.0))
end
print(a, b, c, d, e, f, g)"###,
        "14548044996752\t53764269121784270\t36530\t-4561020018\t-10131750\t49504\t-5041350\n",
    );
}

#[test]
fn float_for_all_arith_and_bitwise_opcodes() {
    check_libs(
        r###"local s1 = 0.0
for x = 1.0, 5000.0, 1.0 do
  s1 = s1 + (x * 0.25 + 1.5)
end
local s2 = 0.0
for x = 1000.0, 1.0, -0.5 do
  s2 = s2 - (x * 0.125 - 0.75)
end
local s3 = 0.0
for x = 1.0, 5000.0, 1.0 do
  s3 = s3 + (x * 0.1 + 0.3)
end
local s4, sign = 0.0, 1.0
for x = 1.0, 5000.0, 1.0 do
  s4 = s4 + sign / (2.0 * x - 1.0)
  sign = -sign
end
local s5, bsum = 0.0, 0
for x = 1.0, 4500.0, 1.0 do
  local m = x
  local li = 3
  local lf = 2.5
  local lki = 100000
  local lkf = 0.125
  s5 = s5 + (m // 3.0) + (m % 2.5) + ((m % 4.0) ^ 2.0) + (m / lf) - (-lkf) + li + lki
  bsum = bsum + (x & 7) + (x | 1) + (x ~ 3) + (1 << (x % 6)) + (x >> 1) + (~x)
end
print(string.format("%a %a %a %a %a", s1, s2, s3, s4, s5), bsum)"###,
        "0x1.7e7628p+21 -0x1.e2ab3p+16 0x1.319a6p+20 0x1.9219278b8923ap-1 0x1.b4447068p+28\t15250496\n",
    );
}

#[test]
fn float_bit_identity_no_reassoc_no_fma_and_special_values() {
    check_libs(
        r###"local s, sign = 0.0, 1.0
for i = 1, 5000 do
  s = s + sign / (2.0 * i - 1.0)
  sign = -sign
end
local neg = 0.0
local divz, modz, idivz = 0.0, 0.0, 0.0
local mz = -0.0
for i = 1, 200 do
  neg = neg + ((-i - 0.5) % 2.0) + ((-i - 0.5) // 2.0) + ((i + 0.5) % -2.0) + ((i + 0.5) // -2.0)
  divz = 1.0 / 0.0
  modz = 1.0 % 0.0
  idivz = -1.0 // 0.0
  mz = -(-mz)
end
print(string.format("%a %a %a %a %a %a", s, neg, divz, modz, idivz, mz))"###,
        "0x1.9219278b8923ap-1 -0x1.3ecp+14 inf -nan -inf -0x0p+0\n",
    );
}

#[test]
fn int_wrapping_and_edge_values() {
    check_libs(
        r###"local a = math.maxinteger - 50
local b = math.mininteger + 50
local c, d, e = 0, 0, 0
local neg1 = -1
for i = 1, 4500 do
  a = a + i * 3 - 1
  b = b - i * 5
  c = c + (math.mininteger // neg1) + (math.mininteger % neg1)
  d = d + (-i // 3) + (-i % 3) + (i // -3) + (i % -3)
  e = e + (-(math.mininteger))
end
local f, g = 0, 0
for i = 20001, 1, -3 do
  f = f + i * 2 - 1
  g = g + i
end
print(a, b, c, d, e, f, g)"###,
        "-9223372036824398609\t9223372036804139608\t0\t-6754500\t0\t133360001\t66683334\n",
    );
}

#[test]
fn polymorphic_mixed_types_and_temp_reuse() {
    check_libs(
        r###"local function poly(a, b, c, n)
  for i = 1, n do
    a = a + i
    b = b + i * 2
    c = c + i * 3
  end
  return a, b, c
end
print(poly(0, 0, 0, 200))
print(poly(0.0, 0.0, 0.0, 200))
print(poly(0, 0.0, 0, 200))
print(poly(0.0, 0, 0.0, 200))

-- Type-swapping loop (unstable live-in types -> side-exit cleanly)
local x, y = 1, 2.0
for i = 1, 201 do
  x, y = y, x
end
print(math.type(x), x, math.type(y), y)

-- Write-before-read temporary starting as nil
local last = nil
for i = 1, 5000 do
  last = i * 3 + 1
end
print(last)

-- Temp register reused as int then float inside same iteration (bench/loops shape)
local isum, fsum = 0, 0.0
for i = 1, 5000 do
  isum = (isum + i * 7 // 3 - (i % 11)) ~ (i & 0xff)
  fsum = fsum + i / 3.0 - i * 0.5
end
print(isum, string.format("%a", fsum))"###,
        "20100\t40200\t60300\n20100.0\t40200.0\t60300.0\n20100\t40200.0\t60300\n20100.0\t40200\t60300.0\nfloat\t2.0\tinteger\t1\n15001\n29144440\t-0x1.fcba6p+20\n",
    );
}

#[test]
fn side_exit_entry_type_guards_and_metamethods() {
    check_libs(
        r###"local function run(x, n)
  for i = 1, n do
    x = x + i
  end
  return x
end
print("warm", run(0, 200))
print("str", run("10", 200))
local mt = { __add = function(a, b) return setmetatable({ v = a.v + b }, getmetatable(a)) end }
local obj = setmetatable({ v = 5 }, mt)
print("mt", run(obj, 200).v)
local ok1, err1 = pcall(run, nil, 200)
local ok2, err2 = pcall(run, false, 200)
local ok3, err3 = pcall(run, {}, 200)
print(ok1, err1)
print(ok2, err2)
print(ok3, err3)"###,
        "warm\t20100\nstr\t20110\nmt\t20105\nfalse\tstdin:3: attempt to perform arithmetic on a nil value (local 'x')\nfalse\tstdin:3: attempt to perform arithmetic on a boolean value (local 'x')\nfalse\tstdin:3: attempt to perform arithmetic on a table value (local 'x')\n",
    );
}

#[test]
fn side_exit_idiv_mod_and_f2i_mid_batch() {
    check_libs(
        r###"-- 1. IDIV by zero mid-batch (fails at i = 100 after committing i = 1..99)
local acc1 = 0
local ok1, err1 = pcall(function()
  for i = 1, 200 do
    local d = 100 - i
    acc1 = acc1 + 1000 // d
  end
end)
print("idiv", ok1, err1, acc1)

-- 2. MOD by zero mid-batch (fails at i = 100 after committing i = 1..99)
local acc2 = 0
local ok2, err2 = pcall(function()
  for i = 1, 200 do
    local d = 100 - i
    acc2 = acc2 + 1000 % d
  end
end)
print("mod", ok2, err2, acc2)

-- 3. IDIVK / MODK by constant 0 after warm-up via polymorphic call
local function div0(n)
  local s = 0
  for i = 1, n do
    s = s + i // 0
  end
  return s
end
local ok3, err3 = pcall(div0, 100)
print("idivk0", ok3, err3)

-- 4. Float-to-int failure in BAND mid-batch (fails at i = 101 after committing i = 1..100)
local acc4 = 0
local ok4, err4 = pcall(function()
  local y = 1.0
  for i = 1, 200 do
    local q = (i - 1) // 100
    local z = (y + q * 0.5) & 1
    acc4 = acc4 + z
  end
end)
print("f2i_band", ok4, err4, acc4)

-- 5. Float-to-int failure in BNOT mid-batch
local acc5 = 0
local ok5, err5 = pcall(function()
  local y = 1.0
  for i = 1, 200 do
    local q = (i - 1) // 100
    local z = ~(y + q * 0.5)
    acc5 = acc5 + z
  end
end)
print("f2i_bnot", ok5, err5, acc5)

-- 6. Float-to-int failure in SHLI / SHRI mid-batch
local acc6 = 0
local ok6, err6 = pcall(function()
  local y = 1.0
  for i = 1, 200 do
    local q = (i - 1) // 100
    local z = 1 << (y + q * 0.5)
    acc6 = acc6 + z
  end
end)
print("f2i_shli", ok6, err6, acc6)

local acc7 = 0
local ok7, err7 = pcall(function()
  local y = 2.0
  for i = 1, 200 do
    local q = (i - 1) // 100
    local z = (y + q * 0.5) >> 1
    acc7 = acc7 + z
  end
end)
print("f2i_shri", ok7, err7, acc7)

-- 7. Float-to-int failure in a float for-loop mid-batch
local acc8 = 0
local ok8, err8 = pcall(function()
  for x = 1.0, 200.0, 1.0 do
    local q = (x - 1.0) // 100.0
    local z = (x + q * 0.5) | 1
    acc8 = acc8 + z
  end
end)
print("f2i_forfloat", ok8, err8, acc8)"###,
        "idiv\tfalse\tstdin:6: attempt to divide by zero\t5132\nmod\tfalse\tstdin:16: attempt to perform 'n%0'\t2410\nidivk0\tfalse\tstdin:25: attempt to divide by zero\nf2i_band\tfalse\tstdin:38: number has no integer representation\t100\nf2i_bnot\tfalse\tstdin:50: number has no integer representation\t-200\nf2i_shli\tfalse\tstdin:62: number has no integer representation\t200\nf2i_shri\tfalse\tstdin:73: number has no integer representation\t100\nf2i_forfloat\tfalse\tstdin:84: number has no integer representation\t5100\n",
    );
}

#[test]
fn count_hook_on_arith_loops() {
    check_libs(
        r###"local function run_hooked(fn)
  local n = 0
  debug.sethook(function() n = n + 1 end, "", 10)
  local r1, r2 = fn()
  debug.sethook()
  return n, r1, r2
end

print("int_affine", run_hooked(function()
  local a, b = 0, 0
  for i = 1, 600, 3 do
    a = a + i * 2 - 1
    b = b + i
  end
  return a, b
end))

print("float_affine", run_hooked(function()
  local s = 0.0
  for x = 1.0, 300.0, 1.0 do
    s = s + (x * 0.25 + 1.5)
  end
  return string.format("%a", s)
end))

print("float_series", run_hooked(function()
  local s, sign = 0.0, 1.0
  for i = 1, 300 do
    s = s + sign / (2.0 * i - 1.0)
    sign = -sign
  end
  return string.format("%a", s), sign
end))

print("mixed_general", run_hooked(function()
  local isum, fsum = 0, 0.0
  for i = 1, 300 do
    isum = (isum + i * 7 // 3 - (i % 11)) ~ (i & 0xff)
    fsum = fsum + i / 3.0 - i * 0.5
  end
  return isum, string.format("%a", fsum)
end))"###,
        "int_affine\t168\t119600\t59900\nfloat_affine\t201\t0x1.6eccp+13\tnil\nfloat_series\t302\t0x1.91b27b515174p-1\t1.0\nmixed_general\t602\t108717\t-0x1.d65p+12\n",
    );
}

#[test]
fn interrupt_stops_hot_float_and_mixed_arith_loops() {
    use core::sync::atomic::Ordering;
    for src in [
        "local s = 0.0 for x = 1.0, 1e12, 1.0 do s = s + (x * 0.25 + 1.5) end return s",
        "local s, sign = 0.0, 1.0 for i = 1, 1000000000 do s = s + sign / (2.0 * i - 1.0) sign = -sign end return s",
        "local a = 0 for i = 1, 1000000000 do a = (a + i * 7 // 3) ~ (i & 255) end return a",
    ] {
        let mut state = super::buffered_state();
        let f = super::load(&mut state, src);
        state.interrupt.store(true, Ordering::Relaxed);
        let err = state
            .call_function(crate::value::Value::LuaFunction(f), &[])
            .unwrap_err();
        assert_eq!(state.error_message(&err), b"interrupted!");
    }
}

#[test]
fn memory_accounting_exact_across_all_arith_tiers() {
    use crate::heap::HeapObject;
    let mut state = super::buffered_state();
    let limit = state.used_memory() + 512 * 1024;
    state.heap.set_memory_limit(Some(limit));
    let f = super::load(
        &mut state,
        r###"local a, b = 0, 0
for i = 1, 5000, 3 do a = a + i * 2 - 1 b = b + i end
local s1 = 0.0
for x = 1.0, 5000.0, 1.0 do s1 = s1 + (x * 0.25 + 1.5) end
local s2, sign = 0.0, 1.0
for i = 1, 5000 do s2 = s2 + sign / (2.0 * i - 1.0) sign = -sign end
local m = 0
for i = 1, 5000 do m = (m + i * 7 // 3) ~ (i & 255) end
return a, b, s1, s2, m"###,
    );
    let res = state
        .call_function(crate::value::Value::LuaFunction(f), &[])
        .unwrap();
    assert_eq!(res.len(), 5);
    state.heap.sync_running_thread(&state.thread);
    assert_eq!(
        state.heap.total_bytes(),
        state.heap.recount_bytes() + state.thread.extra_bytes()
    );
}
