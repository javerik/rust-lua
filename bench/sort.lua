-- `table.sort` with a Lua comparator (a Rust-to-Lua call per comparison) and with the default `<`.
local N = 300000
local function fill(t)
  for i = 1, N do t[i] = (i * 7919) % 300007 end
  return t
end
local function check(t, ok)
  for i = 2, #t do if not ok(t[i - 1], t[i]) then return false end end
  return true
end
local desc = function(a, b) return a > b end
local by_comparator = true
for _ = 1, 3 do
  local t = fill({})
  table.sort(t, desc)
  by_comparator = by_comparator and check(t, function(a, b) return a >= b end)
end
local t = fill({})
table.sort(t)
local by_default = check(t, function(a, b) return a <= b end)
print(by_comparator, by_default, t[1], t[N])
