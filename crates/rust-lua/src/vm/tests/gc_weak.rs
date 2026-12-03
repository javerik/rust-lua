//! GC tests: weak tables and ephemerons (#41, manual §2.5.4).
//!
//! Differential cases captured from `lua5.5` (5.5.1), see `tests/mod.rs`.
//! Every snippet observes a weak table only after `collectgarbage()` and
//! keeps the entries it expects strongly reachable until then, so the
//! extra collections of `gc_stress` cannot change the output.

use super::check;

/// Weak keys (`__mode = "k"`): collectable keys go, numbers and strings stay (from `gc.lua`); functions and threads are objects.
#[test]
fn weak_keys() {
    check(
        r#"local lim = 100
local a = setmetatable({}, {__mode = 'k'})
for i = 1, lim do a[{}] = i end
for i = 1, lim do a[i] = i end
for i = 1, lim do local s = "@" .. i; a[s] = s .. '#' end
collectgarbage()
local i = 0
for k, v in pairs(a) do assert(k == v or k .. '#' == v); i = i + 1 end
print(i)
local keep, f = {}, function() end
a[keep] = "kept"; a[f] = {}
a[coroutine.create(print)] = true
collectgarbage()
print(a[keep], type(a[f]))
i = 0
for _ in pairs(a) do i = i + 1 end
print(i)"#,
        "200\nkept\ttable\n202\n",
    );
}

/// Weak values in both parts (from `gc.lua`); strings are values and stay.
#[test]
fn weak_values() {
    check(
        r#"local lim = 100
local a = setmetatable({}, {__mode = 'v'})
local long = "b"
for _ = 1, 6 do long = long .. long end
a[1] = long .. "!"
collectgarbage()
print(#a[1])
a[1] = nil
for i = 1, lim do a[i] = {} end
for i = 1, lim do a[i .. 'x'] = {} end
for i = 1, lim do local t = {}; a[t] = t end
for i = 1, lim do a[i + lim] = i .. 'x' end
collectgarbage()
local i = 0
for k, v in pairs(a) do assert(k == v or k - lim .. 'x' == v); i = i + 1 end
print(i)
local keep = {}
a[1] = keep; a[2] = function() end; a[3] = coroutine.create(print); a[4] = 4.5
collectgarbage()
print(a[1] == keep, a[2], a[3], a[4])"#,
        "65\n200\ntrue\tnil\tnil\t4.5\n",
    );
}

/// Weak keys and values (from `gc.lua`).
#[test]
fn all_weak() {
    check(
        r#"local lim = 100
local a = setmetatable({}, {__mode = 'kv'})
local x, y, z = {}, {}, {}
local s = "$$$$$$$$$$$"
a[1], a[2], a[3] = x, y, z
a[s] = s
for i = 4, lim do a[i] = {} end
for i = 1, lim do a[{}] = i end
for i = 1, lim do local t = {}; a[t] = t end
collectgarbage()
print(next(a) ~= nil)
local i = 0
for k, v in pairs(a) do
  assert((k == 1 and v == x) or (k == 2 and v == y) or (k == 3 and v == z) or k == v)
  i = i + 1
end
print(i)
x, y, z = nil
collectgarbage()
print(next(a) == s, next(a, s))"#,
        "true\n4\ntrue\tnil\n",
    );
}

/// Which `__mode` values count: strings only (short or long), up to the first `\0`, read raw; a table can be its own weak metatable.
#[test]
fn mode_strings() {
    check(
        r#"local function count(t) local n = 0 for _ in pairs(t) do n = n + 1 end return n end
local function try(mode)
  local t = setmetatable({}, {__mode = mode})
  t[{}] = 1; t[1] = {}; t[2] = 2
  collectgarbage()
  return count(t)
end
print(try(34), try(""), try("x"), try("k"), try("v"), try("kv"), try("vk"), try("akzv"))
print(try("\0k"), try("v\0k"), try("k\0v"))
local long = "k"
for _ = 1, 6 do long = long .. long end
print(#long, try(long), try(true), try({}))
print(try(long .. "v"), try(long .. "\0v"), try("x" .. long .. "kv"))
-- not read through __index: only a raw __mode counts
local t = setmetatable({}, setmetatable({}, {__index = {__mode = "k"}}))
t[{}] = 1
collectgarbage()
print(count(t))
-- a table that is its own metatable
local w = {__mode = "k"}
setmetatable(w, w)
w[{}] = 1; w[w] = 2
collectgarbage()
print(count(w), w.__mode, w[w])"#,
        "3\t3\t3\t2\t2\t1\t1\t1\n3\t2\t2\n64\t2\t3\t3\n1\t2\t1\n1\n2\tk\t2\n",
    );
}

/// The ephemeron cases of `gc.lua`: chains through values, and through other ephemeron tables.
#[test]
fn ephemerons_from_gc_lua() {
    check(
        r#"local mt = {__mode = 'k'}
local a = {{10}, {20}, {30}, {40}}; setmetatable(a, mt)
local x = nil
for i = 1, 100 do local n = {}; a[n] = {k = {x}}; x = n end
collectgarbage()
local n = x
local i = 0
while n do n = a[n].k[1]; i = i + 1 end
print(i)
x = nil
collectgarbage()
for i = 1, 4 do assert(a[i][1] == i * 10); a[i] = nil end
print(next(a))

local K = {}
a[K] = {}
for i = 1, 10 do a[K][i] = {}; a[a[K][i]] = setmetatable({}, mt) end
x = nil
local k = 1
for j = 1, 100 do
  local n = {}; local nk = k % 10 + 1
  a[a[K][nk]][n] = {x, k = k}; x = n; k = nk
end
collectgarbage()
local n = x
local i = 0
while n do local t = a[a[K][k]][n]; n = t[1]; k = t.k; i = i + 1 end
print(i)
K = nil
x = nil
collectgarbage()
print(next(a))"#,
        "100\nnil\n100\nnil\n",
    );
}

/// A key reachable only through another ephemeron's value stays; values that refer to their own keys do not keep them; long chains in both orders.
#[test]
fn ephemeron_chains() {
    check(
        r#"local function count(t) local n = 0 for _ in pairs(t) do n = n + 1 end return n end
local e1 = setmetatable({}, {__mode = 'k'})
local e2 = setmetatable({}, {__mode = 'k'})
local root = {}
local a, b, c = {}, {}, {}
e1[root] = a
e2[a] = b
e1[b] = c
e2[c] = "end"
a, b, c = nil, nil, nil
collectgarbage()
print(count(e1), count(e2), e2[e1[e2[e1[root]]]])
root = nil
collectgarbage()
print(next(e1), next(e2))
-- values that refer back to their keys do not keep them alive
local e = setmetatable({}, {__mode = 'k'})
do
  local k1, k2 = {}, {}
  e[k1] = {k1}; e[k2] = function() return k2 end
  e[{}] = e
end
collectgarbage()
print(next(e))
-- a long chain inside one table, built in both orders
local f = setmetatable({}, {__mode = 'k'})
local first = {}
local prev = first
for _ = 1, 50 do local nx = {}; f[prev] = nx; prev = nx end
local last = {}
local p = last
for _ = 1, 50 do local nx = {}; f[nx] = p; p = nx end
collectgarbage()
print(count(f))
first = nil
collectgarbage()
print(count(f))
p = nil
collectgarbage()
print(count(f))"#,
        "2\t2\tend\nnil\tnil\nnil\n100\n50\n0\n",
    );
}

/// The mode is read at every collection, so changing `__mode` or the metatable later counts.
#[test]
fn metatable_changed_after_creation() {
    check(
        r#"local function count(t) local n = 0 for _ in pairs(t) do n = n + 1 end return n end
local mt = {}
local t = setmetatable({}, mt)
t[{}] = 1; t[1] = {}
collectgarbage()
print(count(t))
mt.__mode = 'k'
collectgarbage()
print(count(t), type(t[1]))
t[{}] = 2
mt.__mode = 'v'
collectgarbage()
print(count(t), t[1])
setmetatable(t, nil)
t[2] = {}
collectgarbage()
print(count(t))
setmetatable(t, {__mode = 'kv'})
collectgarbage()
print(count(t))"#,
        "2\n1\ttable\n1\tnil\n2\n0\n",
    );
}

/// Cleared entries keep dead keys: `next` continues from them, also with long string keys (from `gc.lua`).
#[test]
fn next_over_cleared_entries() {
    check(
        r#"local a = setmetatable({}, {__mode = 'v'})
local hold = {}
for i = 1, 10 do hold[i] = {}; a[i] = hold[i] end
for k, v in pairs(a) do
  if hold then hold = {[5] = hold[5]} end
  collectgarbage(); print(k)
end
local b = setmetatable({}, {__mode = 'v'})
b.x = {}; b.y = {}; b.z = {}
local k = next(b)
collectgarbage()
print(b[k], next(b, k))
local c = setmetatable({}, {__mode = 'kv'})
local la, lb = "a", "b"
for _ = 1, 6 do la = la .. la; lb = lb .. lb end
c[la .. "!"] = 25
c[lb .. "!"] = {}
c[{}] = 14
collectgarbage()
local k, v = next(c)
print(k == la .. "!", v, next(c, k))
print(c[lb .. "!"])
c[k] = nil
k = nil
collectgarbage()
print(next(c), c[lb .. "!"])
c[lb .. "!"] = 1
print(c[lb .. "!"])"#,
        "1\n5\nnil\tnil\ntrue\t25\tnil\nnil\nnil\tnil\n1\n",
    );
}
