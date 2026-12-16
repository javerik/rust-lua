//! Differential VM tests for folded nested numeric `for` loops over table
//! array parts (#139): the overwrite, affine read-modify-write and read-sum
//! rules, wrap-around, floats, `nil` holes and numeric strings that block or
//! precede a fold, `__index`/`__newindex`, outer steps other than 1,
//! descending, empty and negative ranges, errors and `for` errors inside the
//! inner loop, collectable fill values under every collector mode, and
//! kernels reused by later calls.
//!
//! Expected strings are the output of `/usr/bin/lua5.5 -` for each snippet.

use super::check_libs;

/// The three folding rules, with the outer control variable in fills and
/// addends, and the last iteration's temporaries.
#[test]
fn overwrite_rmw_and_read_sum_rules() {
    check_libs(
        r###"-- Overwrite, affine read-modify-write and read sum, folded after the first pass
local n = 300
local a, b, c = {}, {}, {}
for i = 1, n do a[i] = 0; b[i] = i; c[i] = -i end
for r = 1, 150 do
  for i = 1, n do a[i] = i + r end
end
for r = 1, 100 do
  for i = 1, n do b[i] = b[i] + r end
end
for r = 1, 40 do
  for i = 1, n do c[i] = c[i] * 3 - r end
end
local s = 0
for _ = 1, 150 do
  for i = 1, n do s = s + a[i] end
end
local d = 7
for _ = 1, 9 do
  for i = n, 1, -1 do d = d - b[i] end
end
print(a[1], a[n], b[1], b[n], c[1], c[n], s, d)
-- Constant, invariant-register and upvalue fills; `k * i + c` fills
local k, f, g = 5, {}, {}
for i = 1, n do f[i] = true; g[i] = 0 end
for r = 1, 70 do
  for i = 1, n do f[i] = k end
end
for r = 3, 90, 4 do
  for i = 1, n do g[i] = 3 * i - r end
end
local function up()
  for r = 1, 80 do
    for i = 1, n do f[i] = r * i end
  end
end
up()
print(f[1], f[n], g[1], g[n])
-- The temporaries of the last iteration stay visible in later code
local t = {}
for i = 1, 100 do t[i] = i end
local last
for r = 1, 66 do
  for i = 1, 100 do
    local v = t[i] * 2 + r
    t[i] = v
  end
end
print(t[1], t[100])"###,
        "151\t450\t5051\t5350\t-2829170479640073765\t-3962560216880116912\t13522500\t-14041343\n80\t24000\t-84\t813\n-68\t-68\n",
    );
}

/// Integer wrap-around, and the cases where folding must not apply or must
/// keep the interpreter's exact results.
#[test]
fn wrap_around_guards_metatables_and_ranges() {
    check_libs(
        r###"-- Wrap-around: sums and composed maps cross maxinteger
local n = 200
local w = {}
for i = 1, n do w[i] = math.maxinteger - i end
local ws = 0
for _ = 1, 1000 do
  for i = 1, n do ws = ws + w[i] end
end
for r = 1, 77 do
  for i = 1, n do w[i] = w[i] * -7 + r * 1000003 end
end
print(ws, w[1], w[n], math.type(w[n]))
-- A float element or a nil hole: no fold, same results
local fl, ho = {}, {}
for i = 1, n do fl[i] = i; ho[i] = i end
fl[150] = 0.5
local fs = 0
for _ = 1, 20 do
  for i = 1, n do fs = fs + fl[i] end
end
for r = 1, 20 do
  for i = 1, n do fl[i] = fl[i] + r end
end
print(fs, fl[149], fl[150], fl[151], math.type(fl[1]))
ho[120] = nil
local ok, err = pcall(function()
  local hs = 0
  for _ = 1, 20 do
    for i = 1, n do hs = hs + ho[i] end
  end
  return hs
end)
print(ok, err)
-- Numeric strings convert in the first pass; the later passes fold
local st = {}
for i = 1, n do st[i] = tostring(i) end
for r = 1, 30 do
  for i = 1, n do st[i] = st[i] + r end
end
print(st[1], st[n], math.type(st[n]))
-- __newindex and __index set before the loop
local calls = 0
local mt = {__newindex = function(t, k, v) calls = calls + 1; rawset(t, k, v) end}
local m = setmetatable({}, mt)
for r = 1, 3 do
  for i = 1, n do m[i] = i * r end
end
for r = 1, 10 do
  for i = 1, n do m[i] = m[i] + r end
end
print(calls, m[1], m[n])
local ix = setmetatable({}, {__index = function(t, k) return k end})
for i = 1, n do ix[i] = 1 end
ix[100] = nil
local is = 0
for _ = 1, 10 do
  for i = 1, n do is = is + ix[i] end
end
print(is)
-- Outer step != 1, descending loops, empty and negative ranges
local e = {}
for i = 1, n do e[i] = 0 end
for r = 90, 1, -7 do
  for i = n, 1, -1 do e[i] = e[i] - r end
end
local es = 0
for r = -5, 20, 3 do
  for i = 10, n do es = es + e[i] end
end
for r = 1, 10 do
  for i = 5, 4 do e[i] = r end
end
for r = 10, 1 do
  for i = 1, n do e[i] = r end
end
for r = 1, 4 do
  for i = 1, -3, -1 do e[i] = r end
end
print(e[1], e[n], es)"###,
        "-20300000\t-5298276170647000993\t-1182824110053099024\tinteger\n399010.0\t359\t210.5\t361\tinteger\nfalse\tstdin:29: attempt to perform arithmetic on a nil value (field '?')\n466\t665\tinteger\n200\t58\t655\n2990\n4\t-624\t-1072656\n",
    );
}

/// Errors in the first pass, `for` preparation errors, collectable fill
/// values across collections, and a cached kernel reused by later calls.
#[test]
fn errors_for_errors_collectables_and_reuse() {
    check_libs(
        r###"-- An error inside the inner body leaves the interpreter's partial state
local n = 100
local a = {}
for i = 1, n do a[i] = i end
a[60] = {}
local ok, err = pcall(function()
  for r = 1, 50 do
    for i = 1, n do a[i] = a[i] + r end
  end
end)
print(ok, err, a[1], a[59], type(a[60]), a[61])
-- 'for' step is zero, a float limit, and a non-numeric limit
local z = 0
ok, err = pcall(function()
  for r = 1, 5 do
    for i = 1, n, z do a[i] = r end
  end
end)
print(ok, err)
local b = {}
local lim = n + 0.5
for r = 1, 5 do
  for i = 1, lim do b[i] = r * i end
end
print(#b, b[1], b[n])
ok, err = pcall(function()
  local bad = "x"
  for r = 1, 5 do
    for i = 1, bad do b[i] = r end
  end
end)
print(ok, err)
-- Collectable values stored by a folded fill survive collections
local objs = {}
for i = 1, 300 do objs[i] = 0 end
collectgarbage("collect")
local obj = {tag = "x"}
for r = 1, 20 do
  for i = 1, 300 do objs[i] = obj end
end
obj = nil
collectgarbage("collect")
print(objs[1].tag, objs[300].tag)
local s2 = string.rep("ab", 40)
for r = 1, 9 do
  for i = 1, 300 do objs[i] = s2 end
end
s2 = nil
collectgarbage("collect")
print(#objs[1], objs[300] == objs[1])
-- A cached kernel runs again on later calls
local function fill(t, len, k)
  for r = 1, k do
    for i = 1, len do t[i] = i * r end
  end
end
local q = {}
for i = 1, 100 do q[i] = 0 end
for call = 1, 5 do
  fill(q, 100, call * 10)
  print(q[1], q[100])
end"###,
        "false\tstdin:8: attempt to perform arithmetic on a table value (field '?')\t2\t60\ttable\t61\nfalse\tstdin:16: 'for' step is zero\n100\t5\t500\nfalse\tstdin:29: bad 'for' limit (number expected, got string)\nx\tx\n80\ttrue\n10\t1000\n20\t2000\n30\t3000\n40\t4000\n50\t5000\n",
    );
}

/// Each outer loop compiles at its first backedge (after one of its three
/// passes), not after `HOT_THRESHOLD` backedges.
#[test]
fn outer_loops_compile_at_their_first_backedge() {
    let src = r###"local n = 200
local a = {}
for i = 1, n do a[i] = i end
local s = 0
for r = 1, 3 do
  for i = 1, n do a[i] = a[i] * 3 + r end
end
for r = 1, 3 do
  for i = 1, n do s = s + a[i] end
end
for r = 1, 3 do
  for i = n, 1, -1 do a[i] = i - r end
end
return s, a[1], a[n]"###;
    #[cfg(all(feature = "jit", not(feature = "opcode-stats")))]
    {
        let mut state = super::buffered_state();
        let f = super::load(&mut state, src);
        let res = state
            .call_function(crate::value::Value::LuaFunction(f), &[])
            .unwrap();
        assert!(matches!(
            res.as_slice(),
            [
                crate::value::Value::Integer(1638900),
                crate::value::Value::Integer(-2),
                crate::value::Value::Integer(197)
            ]
        ));
        let data = state.heap.get(f).unwrap().data.clone();
        // The first fill loop, the three inner loops and the three outer loops.
        assert_eq!(data.hotloops.compiled_loops(), 7);
    }
    let printed = src.replace("return s, a[1], a[n]", "print(s, a[1], a[n])");
    check_libs(&printed, "1638900\t-2\t197\n");
}
