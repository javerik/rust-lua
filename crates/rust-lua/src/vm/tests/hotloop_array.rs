//! Differential VM tests for numeric `for` table-array loop acceleration (#123):
//! `ReadSum`, `ConstFill`, `AffineFill`, `AffineRmw`, and general array+arith IR
//! (`GETI`, `SETI`, `GETTABLE`, `SETTABLE`, `GETUPVAL`, `MOVE`, `LEN`),
//! metatables with and without `__index`/`__newindex`/`__len`, borders (`#t`,
//! `next`, `ipairs`), `nil` writes and resizes, mid-batch error rollback,
//! incremental and generational GC write barriers (`luaC_barrierback`), debug
//! hooks, interrupts, and memory accounting under `gc_stress`.
//!
//! Expected strings are the output of `/usr/bin/lua5.5 -` for each snippet.

use super::{check_libs, check_libs_err};

#[test]
fn read_sum_fill_and_rmw_exactness() {
    check_libs(
        r###"local n = 4500
local a = {}
for i = 1, n do a[i] = i end
local s1 = 0
for i = 1, n do s1 = s1 + a[i] end
local s2 = 0
for i = n, 1, -1 do s2 = s2 - a[i] end
for i = 1, n do a[i] = i + 7 end
local s3 = 0
for i = 1, n do s3 = s3 + a[i] end
for i = 1, n do a[i] = a[i] * 3 - 2 end
local s4 = 0
for i = 1, n do s4 = s4 + a[i] end
for i = n, 1, -1 do a[i] = a[i] + 5 end
local s5 = 0
for i = 1, n do s5 = s5 + a[i] end
print(s1, s2, s3, s4, s5, #a)

-- Float sum and float RMW (exact IEEE 754 bits, no reassociation)
local f = {}
for i = 1, 500 do f[i] = 1.0 / (i + 1) end
local fs = 0.0
for i = 1, 500 do fs = fs + f[i] end
local fs_rev = 0.0
for i = 500, 1, -1 do fs_rev = fs_rev + f[i] end
for i = 1, 500 do f[i] = f[i] * 0.3 + 0.1 end
local fs2 = 0.0
for i = 1, 500 do fs2 = fs2 + f[i] end
print(string.format("%a %a %a", fs, fs_rev, fs2))

-- Mixed integer/float promotion in ReadSum and AffineRmw
local m = {}
for i = 1, 300 do m[i] = i end
m[150] = 150.25
local ms = 0
for i = 1, 300 do ms = ms + m[i] end
for i = 1, 300 do m[i] = m[i] + 1 end
print(ms, m[149], m[150], m[151])

-- Wrapping integer arithmetic across maxinteger
local w = {}
for i = 1, 200 do w[i] = math.maxinteger - 50 + (i % 10) end
local ws = 0
for i = 1, 200 do ws = ws + w[i] end
for i = 1, 200 do w[i] = w[i] + 100 end
print(ws, w[1], w[200])"###,
        "10127250\t-10127250\t10158750\t30467250\t30489750\t4500\n0x1.72de525914d9ep+2 0x1.72de525914da2p+2 0x1.9de85649bd951p+5\n45150.25\t150\t151.25\t152\n-9300\t-9223372036854775758\t-9223372036854775759\n",
    );
}

#[test]
fn geti_seti_upval_move_len_and_general_ir() {
    check_libs(
        r###"-- GETUPVAL (closed and open), MOVE, GETI, SETI, LEN, multi-table, aliasing, bitwise
local up = {}
for i = 1, 300 do up[i] = i * 2 end
local aux = {10, 20, 30, 40}

local function run_upval(n)
  local s = 0
  for i = 1, n do
    local t = up
    s = s + t[i] + aux[1] + aux[2] + #aux
    aux[3] = i
  end
  return s, aux[3]
end
print(run_upval(300))

-- Upvalue RMW and Fill
local function up_fill_and_rmw(n)
  for i = 1, n do up[i] = i * 5 - 3 end
  for i = 1, n do up[i] = up[i] + 11 end
  local s = 0
  for i = 1, n do s = s + up[i] end
  return s
end
print(up_fill_and_rmw(300))

-- Open upvalue mutated between calls
local function outer()
  local arr = {}
  for i = 1, 200 do arr[i] = i end
  local function sum_it()
    local s = 0
    for i = 1, 200 do s = s + arr[i] end
    return s
  end
  local r1 = sum_it()
  local arr2 = {}
  for i = 1, 200 do arr2[i] = i * 10 end
  arr = arr2
  local r2 = sum_it()
  return r1, r2
end
print(outer())

-- LEN of aliased table that grows into pre-allocated nil array slots!
local g = table.create(256, 0)
for i = 1, 10 do g[i] = i end
for i = 11, 200 do
  g[i] = #g + 1
end
print("aliased_len", #g, g[11], g[100], g[200])

-- Multi-table dot product, indirect indexing, computed keys, step != 1, bitwise ops
local x, y, z, idx = {}, {}, {}, {}
for i = 1, 300 do
  x[i] = i * 3
  y[i] = 301 - i
  z[i] = 0
  idx[i] = 301 - i
end
local dot = 0
for i = 1, 300 do
  dot = dot + x[i] * y[i]
  z[i] = ((x[idx[i]] ~ y[i]) + (x[i] // 2) + (y[i] % 7)) & 0xffff
end
local zsum = 0
for i = 1, 300, 3 do
  zsum = zsum + z[i]
end
-- Aliasing: same table passed as both src and dst
local function shift_add(a, b, n)
  for i = 2, n do
    a[i] = b[i] + b[i - 1]
  end
end
local al = {}
for i = 1, 150 do al[i] = 1 end
shift_add(al, al, 150)
print(dot, zsum, al[1], al[10], al[50], al[150])

-- Sieve-like boolean fill and overwrite
local sieve = {}
for i = 1, 400 do sieve[i] = true end
for i = 2, 400, 2 do sieve[i] = false end
local trues = 0
for i = 1, 400 do if sieve[i] then trues = trues + 1 end end
print("sieve", trues, #sieve)"###,
        "100500\t300\n228150\n20100\t201000\naliased_len\t200\t11\t100\t200\n13635300\t60583\t1\t10\t50\t150\nsieve\t200\t400\n",
    );
}

#[test]
fn borders_next_ipairs_and_nil_writes() {
    check_libs(
        r###"local function inspect(label, t)
  local ip_n, ip_sum = 0, 0
  for i, v in ipairs(t) do
    ip_n = ip_n + 1
    ip_sum = ip_sum + v
  end
  local nk, nks, nvs = 0, 0, 0
  local k, v = next(t)
  while k ~= nil do
    nk = nk + 1
    if type(k) == "number" then nks = nks + k end
    if type(v) == "number" then nvs = nvs + v end
    k, v = next(t, k)
  end
  print(label, #t, ip_n, ip_sum, nk, nks, nvs)
end

-- Growing from empty {}
local a = {}
for i = 1, 500 do a[i] = i end
inspect("dense", a)

-- Overwrite with nil at tail (must side-exit and shrink border)
local src = {}
for i = 1, 500 do src[i] = i end
src[300] = nil
src[500] = nil
for i = 1, 500 do a[i] = src[i] end
inspect("after_nil_copy", a)

-- Descending fill into pre-sized table then truncate with nil
local b = table.create(300, 0)
for i = 300, 1, -1 do b[i] = i * 2 end
inspect("desc_full", b)
for i = 300, 151, -1 do b[i] = nil end
inspect("desc_trunc", b)

-- Sparse keys outside array part (hash part) + array part
local c = {}
for i = 1, 200 do c[i] = i end
for i = 1000001, 1000200 do c[i] = i - 1000000 end
local cs = 0
for i = 1000001, 1000200 do cs = cs + c[i] end
print("hash_part", cs, #c)"###,
        "dense\t500\t500\t125250\t500\t125250\t125250\nafter_nil_copy\t499\t299\t44850\t498\t124450\t124450\ndesc_full\t300\t300\t90300\t300\t45150\t90300\ndesc_trunc\t150\t150\t22650\t150\t11325\t22650\nhash_part\t20100\t200\n",
    );
}

#[test]
fn metatables_and_side_exits() {
    check_libs(
        r###"-- Metatable WITHOUT __index/__newindex/__len is allowed
local t1 = setmetatable({}, { __tostring = function() return "ok" end })
for i = 1, 300 do t1[i] = i end
local s1 = 0
for i = 1, 300 do s1 = s1 + t1[i] + #t1 end
print("no_idx_mt", s1, tostring(t1))

-- Metatable WITH __index triggers on nil slots
local idx_calls = 0
local t2 = setmetatable({}, {
  __index = function(_, k)
    idx_calls = idx_calls + 1
    return k * 10
  end
})
for i = 1, 200 do
  if i ~= 120 and i ~= 180 then t2[i] = i end
end
local s2 = 0
for i = 1, 200 do s2 = s2 + t2[i] end
print("with_index", s2, idx_calls)

-- Metatable WITH __newindex triggers on nil slots
local new_calls = 0
local t3 = setmetatable({}, {
  __newindex = function(tbl, k, v)
    new_calls = new_calls + 1
    rawset(tbl, k, v + 1000)
  end
})
for i = 1, 200 do t3[i] = i end
print("with_newindex", t3[1], t3[100], t3[200], new_calls)

-- Metatable WITH __len triggers on #t
local len_calls = 0
local t4 = setmetatable({}, {
  __len = function()
    len_calls = len_calls + 1
    return 42
  end
})
for i = 1, 200 do t4[i] = i end
local s4 = 0
for i = 1, 200 do s4 = s4 + #t4 end
print("with_len", s4, len_calls)

-- Metatable changed between loop calls on the same cached prototype!
local function read_all(tbl, n)
  local s = 0
  for i = 1, n do s = s + tbl[i] end
  return s
end
local t5 = {}
for i = 1, 200 do t5[i] = i end
local r_before = read_all(t5, 200)
t5[150] = nil
setmetatable(t5, { __index = function() return 777 end })
local r_after = read_all(t5, 200)
print("mt_change", r_before, r_after)

-- Non-integer key (0, negative, float) and string coercion mid-batch
local t6 = {}
for i = 1, 200 do t6[i] = i end
t6[0] = 50
t6[-1] = 25
t6[150] = "150"
local s6 = 0
for i = -1, 200 do s6 = s6 + t6[i] end
print("oob_and_str", s6)"###,
        "no_idx_mt\t135150\tok\nwith_index\t22800\t2\nwith_newindex\t1001\t1100\t1200\t200\nwith_len\t8400\t200\nmt_change\t20100\t20727\noob_and_str\t20175\n",
    );
}

#[test]
fn mid_batch_errors_and_rollback() {
    check_libs(
        r###"local a, b, d = {}, {}, {}
for i = 1, 300 do
  a[i] = 999
  b[i] = 888
  d[i] = (i == 150) and 0 or 2
end
local ok, err = pcall(function()
  for i = 1, 300 do
    a[i] = i
    b[i] = i // d[i]
  end
end)
print(ok, err, a[149], a[150], a[151], b[149], b[150])"###,
        "false\tstdin:10: attempt to divide by zero\t149\t150\t999\t74\t888\n",
    );

    check_libs_err(
        r###"local a = {}
for i = 1, 300 do a[i] = i end
a[175] = false
local s = 0
for i = 1, 300 do
  s = s + a[i]
end"###,
        "",
        "stdin:6: attempt to perform arithmetic on a boolean value (field '?')",
    );
}

#[test]
fn gc_barriers_in_generational_and_incremental_modes() {
    check_libs(
        r###"local function run_gc_test(mode)
  collectgarbage(mode)
  local dst1 = {}
  local dst2 = {}
  local old_objs = {}
  for i = 1, 400 do
    dst1[i] = 0
    dst2[i] = 0
    old_objs[i] = { v = i }
  end
  -- Promote dst1, dst2, and old_objs to Old + Black
  collectgarbage("collect")
  collectgarbage("collect")

  -- Create white collectable objects (tables + long strings)
  local tag_str = string.rep("x", 64) .. mode
  local src = {}
  for i = 1, 400 do
    -- First half Old/Black, second half Young/White: barrier must still catch second half!
    if i <= 200 then
      src[i] = old_objs[i]
    else
      src[i] = { v = i }
    end
  end

  if mode == "incremental" then
    collectgarbage("restart")
    collectgarbage("step", 1)
  end

  -- 1. ConstFill with white collectable string
  for i = 1, 400 do
    dst1[i] = tag_str
  end
  tag_str = nil

  -- 2. General copy of mixed black + white tables into Old/Black dst2
  for i = 1, 400 do
    dst2[i] = src[i]
  end
  src = nil
  old_objs = nil

  -- Force minor + full collections; missing barrier would surface as stale handle!
  collectgarbage("step", 10)
  collectgarbage("collect")
  collectgarbage("collect")

  local sum = 0
  for i = 1, 400 do
    assert(#dst1[i] == 64 + #mode)
    sum = sum + dst2[i].v
  end
  return sum
end

print("gen", run_gc_test("generational"))
print("inc", run_gc_test("incremental"))"###,
        "gen\t80200\ninc\t80200\n",
    );
}

#[test]
fn debug_hooks_on_array_loops() {
    check_libs(
        r###"local a = {}
for i = 1, 300 do a[i] = i end
local events = 0
debug.sethook(function() events = events + 1 end, "", 10)
local s = 0
for i = 1, 300 do s = s + a[i] end
for i = 1, 300 do a[i] = a[i] + 1 end
for i = 1, 300 do a[i] = i * 2 end
debug.sethook()
print(s, a[300], events)"###,
        "45150\t600\t502\n",
    );
}

#[test]
fn interrupt_and_memory_accounting_on_array_loops() {
    use crate::heap::HeapObject;
    use core::sync::atomic::Ordering;

    // Interrupt stops hot array loop cleanly.
    let mut state = super::buffered_state();
    let f = super::load(
        &mut state,
        "local a = {} for i = 1, 200 do a[i] = i end local s = 0 for r = 1, 10000000 do for i = 1, 200 do s = s + a[i] end end return s",
    );
    state.interrupt.store(true, Ordering::Relaxed);
    let err = state
        .call_function(crate::value::Value::LuaFunction(f), &[])
        .unwrap_err();
    assert_eq!(state.error_message(&err), b"interrupted!");

    // Memory accounting stays exact with array hot loops under a memory limit.
    let mut state = super::buffered_state();
    let limit = state.used_memory() + 512 * 1024;
    state.heap.set_memory_limit(Some(limit));
    let f = super::load(
        &mut state,
        r#"
        local a = {}
        for i = 1, 2000 do a[i] = i end
        for i = 1, 2000 do a[i] = a[i] * 2 + 1 end
        local s = 0
        for i = 1, 2000 do s = s + a[i] end
        return s
        "#,
    );
    let res = state
        .call_function(crate::value::Value::LuaFunction(f), &[])
        .unwrap();
    assert!(matches!(
        res.as_slice(),
        [crate::value::Value::Integer(4_004_000)]
    ));
    state.heap.sync_running_thread(&state.thread);
    assert_eq!(
        state.heap.total_bytes(),
        state.heap.recount_bytes() + state.thread.extra_bytes()
    );
}
