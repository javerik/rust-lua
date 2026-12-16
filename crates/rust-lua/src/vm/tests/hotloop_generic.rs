//! Differential VM tests for generic `for` loop acceleration over `ipairs`,
//! `pairs` and `next` (#125): dense and sparse arrays, `ipairs` with holes and
//! hash-part continuations, `__index` metatables, `pairs` and `next` over mixed
//! array+hash tables, exact traversal order, `__pairs` and custom iterators
//! (must not be accelerated), modifications of existing fields during traversal,
//! `invalid key to 'next'`, full #127/#123 general IR bodies with upvalues and
//! mid-batch error rollback, incremental and generational GC write barriers,
//! count hooks, interrupts, and memory accounting under `gc_stress`.
//!
//! Expected strings are the output of `/usr/bin/lua5.5 -` for each snippet.

use super::check_libs;

#[test]
fn ipairs_holes_hash_continuation_and_metatable() {
    check_libs(
        r###"-- Dense sizes across HOT_THRESHOLD and BATCH_LIMIT
for _, n in ipairs({0, 1, 63, 64, 65, 100, 4095, 4096, 4097, 4500}) do
  local a = {}
  for i = 1, n do a[i] = i * 2 - 1 end
  local s = 0
  for i, v in ipairs(a) do s = s + i + v end
  local sv = 0
  for _, v in ipairs(a) do sv = sv + v end
  local sk = 0
  for i in ipairs(a) do sk = sk + i end
  if n == 0 or n == 64 or n == 65 or n == 4097 or n == 4500 then
    print(n, s, sv, sk)
  end
end

-- Holes at various positions
local function test_hole(n, hole)
  local a = {}
  for i = 1, n do a[i] = i end
  a[hole] = nil
  local s = 0
  for _ = 1, 5 do
    for i, v in ipairs(a) do s = s + i + v end
  end
  return s
end
print("holes", test_hole(200, 1), test_hole(200, 65), test_hole(200, 101), test_hole(4200, 4100))

-- Hash-part continuation for ipairs
local hc = table.create(4, 150)
for i = 1, 120 do hc[i] = i end
local hsum = 0
for _ = 1, 3 do
  for i, v in ipairs(hc) do hsum = hsum + i + v end
end
print("hash_cont", hsum)

-- ipairs with __index (table and function) must honour __index
local base_t = {}
for i = 1, 150 do base_t[i] = i end
base_t[100] = nil
local fb = {[100] = 10000}
setmetatable(base_t, {__index = fb})
local isum = 0
for _ = 1, 3 do
  for i, v in ipairs(base_t) do isum = isum + v end
end
print("mt_index_tbl", isum)

local fcalls = 0
local ft = {}
for i = 1, 120 do ft[i] = i end
ft[80] = nil
setmetatable(ft, {__index = function(_, k)
  fcalls = fcalls + 1
  if k == 80 then return 8000 end
  return nil
end})
local fsum = 0
for i, v in ipairs(ft) do fsum = fsum + v end
print("mt_index_fn", fsum, fcalls)

-- ipairs with metatable WITHOUT __index
local plain_mt = {}
for i = 1, 150 do plain_mt[i] = i end
setmetatable(plain_mt, {__tostring = function() return "ok" end})
local psum = 0
for _ = 1, 3 do
  for i, v in ipairs(plain_mt) do psum = psum + i + v end
end
print("mt_no_index", psum)

-- Float and wrapping integer arithmetic in ipairs
local fa = {}
for i = 1, 200 do fa[i] = 1.0 / (i + 1) end
local f1, f2 = 0.0, 0.0
for i, v in ipairs(fa) do f1 = f1 + v end
for i, v in ipairs(fa) do f2 = f2 + i + v end
print(string.format("flt %a %a", f1, f2))

local wa = {}
for i = 1, 200 do wa[i] = math.maxinteger - 10 + (i % 5) end
local ws = 0
for i, v in ipairs(wa) do ws = ws + i + v end
print("wrap", ws)

-- Direct ipairs iterator with negative start and near maxinteger
local aux = ipairs({})
local neg = {[-2] = 10, [-1] = 20, [0] = 30, [1] = 40, [2] = 50}
local ns = 0
for _ = 1, 40 do
  for i, v in aux, neg, -3 do ns = ns + i + v end
end
local wrap_t = {[math.maxinteger - 1] = 7, [math.maxinteger] = 8, [math.mininteger] = 9}
local wsum = 0
for _ = 1, 40 do
  for i, v in aux, wrap_t, math.maxinteger - 2 do wsum = wsum + v end
end
print("edge_start", ns, wsum)"###,
        "0\t0\t0\t0\n64\t6176\t4096\t2080\n65\t6370\t4225\t2145\n4097\t25180162\t16785409\t8394753\n4500\t30377250\t20250000\t10127250\nholes\t0\t20800\t50500\t84029500\nhash_cont\t43560\nmt_index_tbl\t63675\nmt_index_fn\t15180\t2\nmt_no_index\t67950\nflt 0x1.38832be6e385p+2 0x1.3a238832be6e3p+14\nwrap\t18300\nedge_start\t6000\t960\n",
    );
}

#[test]
fn pairs_and_next_mixed_tables_and_order() {
    check_libs(
        r###"-- Mixed table: array with holes + hash with ints, strings, floats, booleans, dead keys
local t = {}
for i = 1, 200 do t[i] = i * 3 end
for i = 10, 190, 10 do t[i] = nil end
for i = 1, 200 do t["k" .. i] = i * 5 end
for i = 1, 50 do t["k" .. (i * 3)] = nil end
for i = 1, 100 do t[i * 1000 + 7] = i * 7 end
t[1.5] = 11
t[true] = 13
t[false] = 17

-- Compare hot accelerated loop against unaccelerated reference (calls tostring inside)
local ref_sum, ref_cnt = 0, 0
for k, v in pairs(t) do
  local _ = tostring(k)
  ref_sum = ref_sum + v
  ref_cnt = ref_cnt + 1
end
local hot_sum = 0
for _ = 1, 5 do
  for _, v in pairs(t) do hot_sum = hot_sum + v end
end
local next_sum = 0
for _ = 1, 5 do
  for _, v in next, t do next_sum = next_sum + v end
end
print("mixed", ref_sum * 5 == hot_sum, hot_sum == next_sum, ref_sum, ref_cnt)

-- Order-sensitive hash comparison: accelerated pairs/next must visit entries in
-- the exact same order as the interpreter's `next`!
local ref_order = 0
for k, v in pairs(t) do
  local _ = tostring(k)
  ref_order = ref_order * 31 + v
end
local hot_order = 0
for _ = 1, 3 do
  hot_order = 0
  for _, v in pairs(t) do
    hot_order = hot_order * 31 + v
  end
end
local next_order = 0
for _ = 1, 3 do
  next_order = 0
  for _, v in next, t do
    next_order = next_order * 31 + v
  end
end
print("order", ref_order == hot_order, ref_order == next_order)

-- Sparse integer hash table (> BATCH_LIMIT entries) for SumKeyVal, SumKey, SumVal, NoOp
local sp = {}
for i = 1, 4500 do sp[i * 17] = i end
local skv, sk, sv = 0, 0, 0
for k, v in next, sp do skv = skv + k + v end
for k in next, sp do sk = sk + k end
for _, v in pairs(sp) do sv = sv + v end
for k, v in pairs(sp) do end
-- 3 loop variables (3rd must always be nil)
local third_non_nil = 0
for k, v, w in pairs(sp) do
  if w ~= nil then third_non_nil = third_non_nil + 1 end
end
print("sparse", skv, sk, sv, third_non_nil)

-- Direct next with non-nil starting key
local arr = {}
for i = 1, 300 do arr[i] = i end
local tail_s = 0
for _ = 1, 3 do
  for k, v in next, arr, 100 do tail_s = tail_s + k + v end
end
print("next_start", tail_s)

-- Mixed int->float promotion mid-table in pairs
local mf = {}
for i = 1, 300 do mf[i] = i end
mf[150] = 150.5
local mfs = 0
for _, v in pairs(mf) do mfs = mfs + v end
local mfs2 = 0
for k, v in next, mf do mfs2 = mfs2 + k + v end
print("mixed_flt", mfs, mfs2)"###,
        "mixed\ttrue\ttrue\t171366\t434\norder\ttrue\ttrue\nsparse\t182290500\t172163250\t10127250\t0\nnext_start\t240600\nmixed_flt\t45150.5\t90300.5\n",
    );
}

#[test]
fn pairs_metamethod_and_custom_iterators_not_accelerated() {
    check_libs(
        r###"-- __pairs metamethod must NOT be accelerated
local custom_calls = 0
local mt = {
  __pairs = function(tbl)
    local i = 0
    return function(s)
      custom_calls = custom_calls + 1
      i = i + 1
      if i <= #s then return i, s[i] * 10 end
    end, tbl, nil
  end
}
local pt = {}
for i = 1, 200 do pt[i] = i end
setmetatable(pt, mt)
local psum = 0
for k, v in pairs(pt) do psum = psum + v end
print("pairs_mm", psum, custom_calls)

-- Wrapper around next passed directly must NOT be accelerated
local orig_next = next
local wrap_calls = 0
local plain = {}
for i = 1, 200 do plain[i] = i end
local function my_next(t, k)
  wrap_calls = wrap_calls + 1
  return orig_next(t, k)
end
local wsum = 0
for k, v in my_next, plain do wsum = wsum + v end
-- Original next handle still works identically
local osum = 0
for k, v in orig_next, plain do osum = osum + v end
print("wrap_next", wsum, wrap_calls, osum)

-- Custom stateless iterator (> HOT_THRESHOLD iterations)
local function step2(s, i)
  i = i + 2
  if i <= #s then return i, s[i] end
end
local csum = 0
for i, v in step2, plain, 0 do csum = csum + i + v end
print("custom_iter", csum)

-- Non-table state passed to next raises standard error
local ok_nt, err_nt = pcall(function()
  for k, v in next, 123 do end
end)
print("non_table", ok_nt, err_nt)"###,
        "pairs_mm\t201000\t201\nwrap_next\t20100\t201\t20100\ncustom_iter\t20200\nnon_table\tfalse\tstdin:47: bad argument #1 to 'for iterator' (table expected, got number)\n",
    );
}

#[test]
fn modifications_during_traversal_and_invalid_key_to_next() {
    check_libs(
        r###"-- Modifying existing array fields during ipairs
local a = {}
for i = 1, 200 do a[i] = i end
for i, v in ipairs(a) do
  a[i] = v * 2
end
local s1 = 0
for i, v in ipairs(a) do s1 = s1 + v end

-- Modifying FUTURE existing array field during ipairs: subsequent iterations see new value!
local c = {}
for i = 1, 200 do c[i] = 1 end
local s3 = 0
for i, v in ipairs(c) do
  s3 = s3 + v
  c[200] = c[200] + 1
end
print("ipairs_mod", s1, s3, c[200])

-- Modifying existing array fields during pairs/next
local d = {}
for i = 1, 200 do d[i] = i end
for k, v in pairs(d) do
  d[k] = v * 3
end
local s4 = 0
for k, v in pairs(d) do s4 = s4 + v end

-- Modifying FUTURE existing array slot during pairs: later iteration sees updated value!
local e = {}
for i = 1, 200 do e[i] = 1 end
local s5 = 0
for k, v in pairs(e) do
  s5 = s5 + v
  e[200] = e[200] + 1
end

-- Modifying existing hash fields during pairs (side-exits cleanly)
local h = {}
for i = 1, 150 do h["k" .. i] = i end
for k, v in pairs(h) do
  h[k] = v + 10
end
local s6 = 0
for _, v in pairs(h) do s6 = s6 + v end
print("pairs_mod", s4, s5, s6)

-- Deleting future key during ipairs stops early
local g = {}
for i = 1, 200 do g[i] = i end
local s7 = 0
for i, v in ipairs(g) do
  s7 = s7 + v
  if i == 100 then g[101] = nil end
end
print("del_ipairs", s7)

-- invalid key to 'next' via pcall (direct bad key and rehash-dropped dead key)
local ok1, err1 = pcall(function()
  local t = {a = 1, b = 2}
  for k, v in next, t, "bogus" do end
end)
local ok2, err2 = pcall(function()
  local t = {}
  for i = 1, 200 do t["k" .. i] = i end
  local cnt = 0
  for k, v in pairs(t) do
    cnt = cnt + 1
    if cnt == 100 then
      t[k] = nil
      for j = 1, 500 do t["new_" .. j] = j end
    end
  end
end)
print("bad_next", ok1, err1, ok2, err2)"###,
        "ipairs_mod\t40200\t399\t201\npairs_mod\t60300\t399\t12825\ndel_ipairs\t5050\nbad_next\tfalse\tinvalid key to 'next'\tfalse\tinvalid key to 'next'\n",
    );
}

#[test]
fn general_ir_rollback_gc_barriers_and_count_hooks() {
    check_libs(
        r###"-- General IR: GETUPVAL, GETI, SETI, GETTABLE, SETTABLE, LEN, bitwise, v reassignment
local up = {}
for i = 1, 200 do up[i] = i * 2 end
local aux = {10, 20, 30, 40}
local function run_gen(t)
  local s = 0
  for i, v in ipairs(t) do
    v = v + 1
    local u = up[i]
    s = s + ((u ~ v) + (u // 2) + (v % 7) + aux[1] + #aux)
    aux[2] = i
  end
  return s, aux[2]
end
local src = {}
for i = 1, 200 do src[i] = i end
print("gen_ir", run_gen(src))

-- Mid-batch error rollback: table write before //0 must roll back and run once in interpreter
local rb = {}
for i = 1, 200 do rb[i] = i end
local dst = {}
for i = 1, 200 do dst[i] = 0 end
local ok_rb, err_rb = pcall(function()
  local acc = 0
  for i, v in ipairs(rb) do
    dst[i] = v * 10
    acc = acc + (1000 // (i - 100))
  end
end)
print("rollback", ok_rb, err_rb, dst[99], dst[100], dst[101])

-- GC write barriers in both generational and incremental modes
local function test_gc(mode)
  collectgarbage(mode)
  local dst_t = {}
  for i = 1, 300 do dst_t[i] = 0 end
  collectgarbage("collect")
  collectgarbage("collect")
  local items = {}
  for i = 1, 300 do items[i] = {val = i} end
  if mode == "incremental" then collectgarbage("step", 1) end
  for i, v in ipairs(items) do
    dst_t[i] = v
  end
  items = nil
  collectgarbage("step", 10)
  collectgarbage("collect")
  collectgarbage("collect")
  local s = 0
  for i, v in ipairs(dst_t) do s = s + v.val end
  return s
end
print("gc", test_gc("generational"), test_gc("incremental"))

-- Count hook on ipairs, pairs, next (both fresh and already-hot closures)
local ht = {}
for i = 1, 200 do ht[i] = i end
local hsp = {}
for i = 1, 200 do hsp[i * 17] = i end
local function make_runner()
  return function()
    local hs1, hs2, hs3 = 0, 0, 0
    for i, v in ipairs(ht) do hs1 = hs1 + i + v end
    for _, v in pairs(ht) do hs2 = hs2 + v end
    for k, v in next, hsp do hs3 = hs3 + k + v end
    return hs1, hs2, hs3
  end
end
local hot_fn = make_runner()
hot_fn() -- warm up past HOT_THRESHOLD so GenericKernel is compiled
local fresh_fn = make_runner()

local ev_hot = 0
debug.sethook(function() ev_hot = ev_hot + 1 end, "", 10)
local a1, a2, a3 = hot_fn()
debug.sethook()

local ev_fresh = 0
debug.sethook(function() ev_fresh = ev_fresh + 1 end, "", 10)
local b1, b2, b3 = fresh_fn()
debug.sethook()

print("hooks", a1, a2, a3, a1 == b1 and a2 == b2 and a3 == b3, ev_hot == ev_fresh, ev_hot > 200)"###,
        "gen_ir\t71226\t200\nrollback\tfalse\tstdin:28: attempt to divide by zero\t990\t1000\t0\ngc\t45150\t45150\nhooks\t40200\t20100\t361800\ttrue\ttrue\ttrue\n",
    );
}

#[test]
fn interrupt_and_memory_accounting_on_generic_for_loops() {
    use crate::heap::HeapObject;
    use core::sync::atomic::Ordering;

    // Interrupt stops hot ipairs, pairs, and next loops cleanly.
    for snippet in [
        "local a = {} for i = 1, 200 do a[i] = i end local s = 0 for r = 1, 1000000 do for i, v in ipairs(a) do s = s + i + v end end return s",
        "local t = {} for i = 1, 200 do t['k'..i] = i end local s = 0 for r = 1, 1000000 do for _, v in pairs(t) do s = s + v end end return s",
        "local t = {} for i = 1, 200 do t[i*17] = i end local s = 0 for r = 1, 1000000 do for k, v in next, t do s = s + k + v end end return s",
    ] {
        let mut state = super::buffered_state();
        let f = super::load(&mut state, snippet);
        state.interrupt.store(true, Ordering::Relaxed);
        let err = state
            .call_function(crate::value::Value::LuaFunction(f), &[])
            .unwrap_err();
        assert_eq!(state.error_message(&err), b"interrupted!");
    }

    // Memory accounting stays exact with generic for hot loops under a memory limit.
    let mut state = super::buffered_state();
    let limit = state.used_memory() + 512 * 1024;
    state.heap.set_memory_limit(Some(limit));
    let f = super::load(
        &mut state,
        r#"
        local a, t = {}, {}
        for i = 1, 1000 do a[i] = i; t[i * 17] = i end
        local s = 0
        for i, v in ipairs(a) do s = s + i + v end
        for _, v in pairs(t) do s = s + v end
        for k, v in next, t do s = s + k + v end
        return s
        "#,
    );
    let res = state
        .call_function(crate::value::Value::LuaFunction(f), &[])
        .unwrap();
    assert!(matches!(
        res.as_slice(),
        [crate::value::Value::Integer(10_510_500)]
    ));
    state.heap.sync_running_thread(&state.thread);
    assert_eq!(
        state.heap.total_bytes(),
        state.heap.recount_bytes() + state.thread.extra_bytes()
    );
}

#[test]
fn generator_driven_loop_is_demoted_and_stays_exact() {
    // A loop body the generic kernel recognizes, driven first by a coroutine
    // generator (the iterator guard rejects every entry until the loop is
    // demoted, #125), then by `next` and `ipairs` in the same prototype.
    check_libs(
        r#"local function range(n)
  return coroutine.wrap(function() for i = 1, n do coroutine.yield(i, i * 2) end end)
end
local function total(iter, s0, c0)
  local s = 0
  for _, v in iter, s0, c0 do s = s + v end
  return s
end
print("gen", total(range(5000)))
local t = {}
for i = 1, 300 do t[i] = i end
for i = 1, 200 do t["k" .. i] = i end
print("pairs", total(pairs(t)))
print("ipairs", total(ipairs(t)))
print("gen2", total(range(100)))
for _ = 1, 3 do print("again", total(pairs(t)), total(ipairs(t))) end
"#,
        "gen\t25005000\npairs\t65250\nipairs\t45150\ngen2\t10100\nagain\t65250\t45150\n\
         again\t65250\t45150\nagain\t65250\t45150\n",
    );
}

#[test]
fn demoted_kernel_memory_accounting_is_exact() {
    use crate::heap::HeapObject;

    // Demotion drops the compiled kernel; the heap's byte count must still
    // match a full recount afterwards.
    let mut state = super::buffered_state();
    let f = super::load(
        &mut state,
        r#"
        local function gen(n)
          return coroutine.wrap(function() for i = 1, n do coroutine.yield(i, i) end end)
        end
        local s = 0
        for _, v in gen(3000) do s = s + v end
        return s
        "#,
    );
    let res = state
        .call_function(crate::value::Value::LuaFunction(f), &[])
        .unwrap();
    assert!(matches!(
        res.as_slice(),
        [crate::value::Value::Integer(4_501_500)]
    ));
    state.heap.sync_running_thread(&state.thread);
    assert_eq!(
        state.heap.total_bytes(),
        state.heap.recount_bytes() + state.thread.extra_bytes()
    );
}
