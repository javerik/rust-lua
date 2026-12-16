//! Differential VM tests for `while` and `repeat ... until` loop acceleration
//! (#124): counted integer affine `while`/`repeat`, `repeat` with a local in the
//! `until` condition, modular linear recurrence (Park-Miller LCG), all 10
//! comparison/test opcodes (`LT`, `LE`, `EQ`, `LTI`, `LEI`, `GTI`, `GEI`, `EQI`,
//! `EQK`, `TEST`), exact Lua 5.5 int/float comparisons (`LTnum`/`LEnum`/
//! `l_intfitsf`) and NaN, `break`, `goto continue`, nested loops, side exits on
//! metamethods / `//0` / `%0` / float-to-int errors, count & line hooks,
//! interrupts, and memory accounting under `gc_stress`.
//!
//! Expected strings are the output of `/usr/bin/lua5.5 -` for each snippet.

use super::check_libs;

#[test]
fn while_basic_and_counted_affine() {
    check_libs(
        r###"local function run(n)
  local i, s = 1, 0
  while i <= n do
    s = s + i
    i = i + 1
  end
  return s, i
end
for _, n in ipairs({0, 1, 63, 64, 65, 200, 4095, 4096, 4097, 5000}) do
  print(n, run(n))
end
local d, ds = 5000, 0
while d > 0 do
  ds = ds + d * 3 - 2
  d = d - 2
end
print("desc", d, ds)
local ov = math.maxinteger - 100
local cnt = 0
while cnt < 200 do
  ov = ov + 1
  cnt = cnt + 1
end
print("wrap_acc", ov, cnt)
-- Induction variable crossing math.maxinteger (step = 3, stops once negative < 0)
local w = math.maxinteger - 210
local wsteps = 0
while w >= 0 do
  w = w + 3
  wsteps = wsteps + 1
end
print("wrap_idx", w, wsteps)"###,
        "0\t0\t1\n1\t1\t2\n63\t2016\t64\n64\t2080\t65\n65\t2145\t66\n200\t20100\t201\n4095\t8386560\t4096\n4096\t8390656\t4097\n4097\t8394753\t4098\n5000\t12502500\t5001\ndesc\t0\t18752500\nwrap_acc\t-9223372036854775709\t200\nwrap_idx\t-9223372036854775806\t71\n",
    );
}

#[test]
fn repeat_with_local_in_until_and_lcg() {
    check_libs(
        r###"-- Repeat with a local declared inside the body and tested in `until`
local i, s = 0, 0
repeat
  local x = i * 3 + 1
  s = s + x
  i = i + 1
until x >= 15000
print("local_until", i, s)

-- Park-Miller LCG (bench/jit/repeat_loop.lua shape)
local x, sum, j, n = 1, 0, 0, 5000
repeat
  x = (x * 16807) % 2147483647
  sum = sum + (x % 256)
  j = j + 1
until j >= n
print("lcg", sum, x, j)

-- General non-Mersenne positive modulus + negative modulus
local a, b, k = 17, 0, 0
repeat
  a = (a * 37 + 13) % 10007
  b = b + (a % 97) + ((-a) % 13) + (a % -7) + (a // 11) + ((-a) // 11)
  k = k + 1
until k >= 4500
print("mod_mix", a, b, k)

-- Compound `until` condition (`or`) and `until false` with `break`
local p, ps = 0, 0
repeat
  p = p + 1
  ps = ps + p
until p >= 5000 or ps > 500000
print("or_until", p, ps)

local q, qs = 0, 0
repeat
  q = q + 1
  qs = qs + q * 2
  if q >= 4500 then break end
until false
print("until_false", q, qs)"###,
        "local_until\t5001\t37512501\nlcg\t642055\t1069865427\t5000\nmod_mix\t4627\t222186\t4500\nor_until\t1000\t500500\nuntil_false\t4500\t20254500\n",
    );
}

#[test]
fn all_comparison_and_test_opcodes() {
    check_libs(
        r###"-- LT, LE, EQ, LTI, LEI, GTI, GEI, EQI, EQK, TEST
local function test_all()
  local c1, i = 0, 0
  while i < 120 do c1 = c1 + 1; i = i + 1 end           -- LTI
  local c2 = 0
  i = 0
  while i <= 120 do c2 = c2 + 1; i = i + 1 end          -- LEI
  local c3 = 0
  i = 120
  while i > 0 do c3 = c3 + 1; i = i - 1 end             -- GTI
  local c4 = 0
  i = 120
  while i >= 0 do c4 = c4 + 1; i = i - 1 end            -- GEI
  local c5 = 0
  i = 0
  while i ~= 120 do c5 = c5 + 1; i = i + 1 end          -- EQI
  local c6 = 0
  i = 0
  while i ~= 5000 do c6 = c6 + 1; i = i + 1 end         -- EQK (int)
  local c7, f = 0, 0.0
  while f ~= 500.5 do c7 = c7 + 1; f = f + 0.5 end      -- EQK (float)
  local c8, a, b = 0, 0, 200
  while a ~= b do c8 = c8 + 1; a = a + 1 end            -- EQ (reg-reg)
  local c9, lim = 0, 200
  i = 0
  while i < lim do c9 = c9 + 1; i = i + 1 end           -- LT
  local c10 = 0
  i = 0
  while i <= lim do c10 = c10 + 1; i = i + 1 end        -- LE
  -- TEST on boolean flag, nil, and truthy 0
  local run, c11 = true, 0
  while run do
    c11 = c11 + 1
    if c11 == 200 then run = false end
  end
  local done, c12 = false, 0
  while not done do
    c12 = c12 + 1
    if c12 == 200 then done = true end
  end
  local z, c13 = 0, 0
  while z do
    c13 = c13 + 1
    if c13 == 200 then break end
  end
  local nv, c14 = nil, 0
  repeat
    c14 = c14 + 1
  until nv == nil and c14 >= 200
  return c1, c2, c3, c4, c5, c6, c7, c8, c9, c10, c11, c12, c13, c14
end
print(test_all())"###,
        "120\t121\t120\t121\t120\t5000\t1001\t200\t200\t201\t200\t200\t200\t200\n",
    );
}

#[test]
fn int_float_mixed_comparisons_and_nan() {
    check_libs(
        r###"-- Exact Lua 5.5 int/float comparisons (`LTnum`, `LEnum`, `l_intfitsf`) and NaN
local big = (1 << 53)
local lim_f = big + 0.0        -- 2^53 as float
local i = big - 100
local cnt = 0
while i <= lim_f do            -- stops when i == 2^53 + 1 (> 2^53.0 exactly!)
  i = i + 1
  cnt = cnt + 1
end
print("pow53_le", cnt, i - big)

-- Reverse: float < int near 2^53 + 1 (step = 2.0 since ULP at 2^53 is 2.0)
local i2 = big + 1
local f2 = lim_f - 200.0
local cnt2 = 0
while f2 < i2 do
  f2 = f2 + 2.0
  cnt2 = cnt2 + 1
end
print("pow53_fi", cnt2, f2 == lim_f, f2 == lim_f + 2.0)

-- Equality between int and float near 2^53 + 1: (2^53 + 1) ~= 2^53.0
local e = big - 100
local ecnt = 0
while e ~= lim_f do
  e = e + 1
  ecnt = ecnt + 1
end
print("pow53_eq", ecnt, e == big)

-- math.maxinteger < 2^63 (9223372036854775808.0) is true!
local two63 = 9223372036854775808.0
local m = math.maxinteger - 100
local mcnt = 0
while m < two63 do
  mcnt = mcnt + 1
  if m == math.maxinteger then break end
  m = m + 1
end
print("maxint_lt_2p63", mcnt, m == math.maxinteger)

-- NaN comparisons: all <, <=, >, >=, == with NaN are false
local nan = 0.0 / 0.0
local n1, k = 0, 0
while k < 200 do
  local v = (k == 150) and nan or (k + 0.0)
  if v < 1000.0 then n1 = n1 + 1 end
  if v <= 1000.0 then n1 = n1 + 10 end
  if not (v < 1000.0) then n1 = n1 + 100 end
  if v == v then n1 = n1 + 1000 end
  k = k + 1
end
print("nan_body", n1)

local x = 1.0
local n2 = 0
while x < 200.0 do
  n2 = n2 + 1
  if n2 == 150 then x = nan else x = x + 1.0 end
end
print("nan_while_exit", n2, x ~= x)

local y = 1.0
local n3 = 0
repeat
  n3 = n3 + 1
  if n3 == 150 then y = nan else y = y + 1.0 end
until not (y < 200.0)
print("nan_repeat_exit", n3, y ~= y)"###,
        "pow53_le\t101\t1\npow53_fi\t101\tfalse\ttrue\npow53_eq\t100\ttrue\nmaxint_lt_2p63\t101\ttrue\nnan_body\t201289\nnan_while_exit\t150\ttrue\nnan_repeat_exit\t150\ttrue\n",
    );
}

#[test]
fn break_and_goto_continue_patterns() {
    check_libs(
        r###"-- `break` in while and repeat, including breaking before conditional writes
local function test_break(stop)
  local i, s, seen = 0, 0, -1
  while i < 5000 do
    i = i + 1
    if i == stop then break end
    seen = i * 2
    s = s + seen
  end
  return i, s, seen
end
for _, stop in ipairs({1, 64, 65, 4096, 4097, 5001}) do
  print("wb", stop, test_break(stop))
end

local function test_repeat_break(stop)
  local i, s = 0, 0
  repeat
    i = i + 1
    if i == stop then break end
    s = s + i
  until i >= 5000
  return i, s
end
for _, stop in ipairs({1, 64, 65, 4096, 4097, 5001}) do
  print("rb", stop, test_repeat_break(stop))
end

-- `goto continue` at end of while (jump-threaded to loop_start)
local i, s = 0, 0
while i < 5000 do
  i = i + 1
  if i % 2 == 0 then goto continue end
  s = s + i
  ::continue::
end
print("goto_end", i, s)

-- `goto continue` before trailing statement (forward internal JMP)
local j, s2 = 0, 0
while j < 5000 do
  if j % 3 == 0 then goto skip end
  s2 = s2 + j
  ::skip::
  j = j + 1
end
print("goto_mid", j, s2)

-- `bench/loops.lua` second loop shape (`if ... elseif ... end` at end of while)
local w, k = 0, 0
while k < 5000 do
  k = k + 1
  if k % 3 == 0 then w = w + 1 elseif k % 5 == 0 then w = w - 1 end
end
print("loops2", k, w)"###,
        "wb\t1\t1\t0\t-1\nwb\t64\t64\t4032\t126\nwb\t65\t65\t4160\t128\nwb\t4096\t4096\t16773120\t8190\nwb\t4097\t4097\t16781312\t8192\nwb\t5001\t5000\t25005000\t10000\nrb\t1\t1\t0\nrb\t64\t64\t2016\nrb\t65\t65\t2080\nrb\t4096\t4096\t8386560\nrb\t4097\t4097\t8390656\nrb\t5001\t5000\t12502500\ngoto_end\t5000\t6250000\ngoto_mid\t5000\t8331667\nloops2\t5000\t999\n",
    );
}

#[test]
fn nested_while_and_repeat_loops() {
    check_libs(
        r###"-- Nested while inside while
local i, total = 0, 0
while i < 100 do
  local j = 0
  while j < 200 do
    total = total + i + j
    j = j + 1
  end
  i = i + 1
end
print("ww", total)

-- Nested repeat sharing loop_start (both pure)
local r1, r2, rsum = 0, 0, 0
repeat
  repeat
    r2 = r2 + 1
    rsum = rsum + r2
  until r2 >= 150
  r1 = r1 + 1
  r2 = 0
until r1 >= 80
print("rr_pure", r1, rsum)

-- Nested repeat sharing loop_start where outer has an unsupported op (table write)
local t = {}
local o1, o2, osum = 0, 0, 0
repeat
  repeat
    o2 = o2 + 1
    osum = osum + o2
  until o2 >= 150
  o1 = o1 + 1
  t[o1] = osum
  o2 = 0
until o1 >= 10
print("rr_outer_table", o1, t[1], t[10])

-- Repeat inside for inside while
local outer, acc = 0, 0
while outer < 20 do
  for k = 1, 10 do
    local m = 0
    repeat
      m = m + 1
      acc = acc + m
    until m >= 100
  end
  outer = outer + 1
end
print("mixed_nest", outer, acc)"###,
        "ww\t2980000\nrr_pure\t80\t906000\nrr_outer_table\t10\t11325\t113250\nmixed_nest\t20\t1010000\n",
    );
}

#[test]
fn side_exits_and_polymorphic_types() {
    check_libs(
        r###"-- Polymorphic while loop called with int, float, mixed int/float
local function poly(a, lim, step)
  local s = 0
  while a < lim do
    s = s + a
    a = a + step
  end
  return s, a
end
print("int", poly(0, 5000, 1))
print("flt", poly(0.0, 200.0, 0.5))
print("mix", poly(0, 200.5, 1))

-- Mid-batch // 0 side-exit caught via pcall: registers before faulting iter are exact
local i, s = 1, 0
local ok, err = pcall(function()
  while i <= 5000 do
    local d = 200 - i
    s = s + (1000 // d)
    i = i + 1
  end
end)
print("idiv0", ok, err, i, s)

-- Mid-batch % 0 in repeat loop
local j, r = 0, 0
local ok2, err2 = pcall(function()
  repeat
    j = j + 1
    local d = 150 - j
    r = r + (1000 % d)
  until j >= 5000
end)
print("mod0", ok2, err2, j, r)

-- Mid-batch float-to-integer failure in bitwise op inside while loop
local k, b = 1.0, 0
local ok3, err3 = pcall(function()
  while k <= 300.0 do
    local v = (k == 180.0) and 1.5 or k
    b = b + (v & 7)
    k = k + 1.0
  end
end)
print("f2i", ok3, err3, k, b)

-- Metamethod __lt in while condition
local mt = { __lt = function(a, b) return a.v < b.v end }
local obj = setmetatable({ v = 0 }, mt)
local lim = setmetatable({ v = 100 }, mt)
while obj < lim do
  obj.v = obj.v + 1
end
print("mt_lt", obj.v)"###,
        "int\t12497500\t5000\nflt\t39900.0\t200.0\nmix\t20100\t201\nidiv0\tfalse\tstdin:19: attempt to divide by zero\t200\t5781\nmod0\tfalse\tstdin:31: attempt to perform 'n%0'\t150\t5566\nf2i\tfalse\tstdin:41: number (local 'v') has no integer representation\t180.0\t622\nmt_lt\t100\n",
    );
}

#[test]
fn count_and_line_hooks_on_while_and_repeat() {
    check_libs(
        r###"local c1 = 0
debug.sethook(function() c1 = c1 + 1 end, "", 10)
local i, s = 1, 0
while i <= 500 do
  s = s + i
  i = i + 1
end
debug.sethook()
print("while_count", s, c1)

local c2 = 0
debug.sethook(function() c2 = c2 + 1 end, "", 10)
local j, r = 0, 0
repeat
  j = j + 1
  if j == 450 then break end
  r = r + j
until j >= 1000
debug.sethook()
print("repeat_break_count", r, j, c2)

local lines = 0
debug.sethook(function() lines = lines + 1 end, "l")
local k, g = 0, 0
while k < 200 do
  k = k + 1
  if k % 2 == 0 then goto cont end
  g = g + k
  ::cont::
end
debug.sethook()
print("goto_lines", g, lines)"###,
        "while_count\t125250\t417\nrepeat_break_count\t101025\t450\t374\ngoto_lines\t10000\t803\n",
    );
}

#[test]
fn interrupt_and_memory_accounting_on_while_and_repeat() {
    use crate::heap::HeapObject;
    use core::sync::atomic::Ordering;

    // Interrupt stops hot while and repeat loops.
    for src in [
        "local i, s = 1, 0 while i <= 1000000000 do s = s + i; i = i + 1 end return s",
        "local i, x = 0, 1 repeat x = (x * 16807) % 2147483647; i = i + 1 until i >= 1000000000 return x",
    ] {
        let mut state = super::buffered_state();
        let f = super::load(&mut state, src);
        state.interrupt.store(true, Ordering::Relaxed);
        let err = state
            .call_function(crate::value::Value::LuaFunction(f), &[])
            .unwrap_err();
        assert_eq!(state.error_message(&err), b"interrupted!");
    }

    // Memory accounting stays exact across all three while/repeat tiers.
    let mut state = super::buffered_state();
    let limit = state.used_memory() + 512 * 1024;
    state.heap.set_memory_limit(Some(limit));
    let f = super::load(
        &mut state,
        r###"local i, s = 1, 0
while i <= 10000 do s = s + i; i = i + 1 end
local x, sum, j = 1, 0, 0
repeat
  x = (x * 16807) % 2147483647
  sum = sum + (x % 256)
  j = j + 1
until j >= 5000
local w, k = 0, 0
while k < 5000 do
  k = k + 1
  if k % 3 == 0 then w = w + 1 elseif k % 5 == 0 then w = w - 1 end
end
return s, sum, w"###,
    );
    let res = state
        .call_function(crate::value::Value::LuaFunction(f), &[])
        .unwrap();
    assert!(matches!(
        res.as_slice(),
        [
            crate::value::Value::Integer(50_005_000),
            crate::value::Value::Integer(642_055),
            crate::value::Value::Integer(999),
        ]
    ));
    state.heap.sync_running_thread(&state.thread);
    assert_eq!(
        state.heap.total_bytes(),
        state.heap.recount_bytes() + state.thread.extra_bytes()
    );
}
