-- Lua functions called from Rust (#116): a `table.sort` comparator,
-- `string.gsub` with a function replacement, `__index` and `__lt`
-- metamethods written in Lua, and `pcall` around a short Lua function.
local N = 300000
local t = {}
for i = 1, N do t[i] = (i * 7919) % 300007 end
table.sort(t, function(a, b) return a > b end)

local words = {}
for i = 1, 200000 do words[i] = "w" .. i % 97 end
local text = table.concat(words, " ")
local replaced = 0
local out = text:gsub("%w+", function(w)
  replaced = replaced + 1
  return #w
end)

local defaults = setmetatable({}, {__index = function(_, k) return k * 2 end})
local sum = 0
for i = 1, 1000000 do sum = sum + defaults[i] end

local mt = {__lt = function(a, b) return a.v < b.v end}
local objs = {}
for i = 1, 1000 do objs[i] = setmetatable({v = (i * 37) % 1000}, mt) end
local less = 0
for _ = 1, 300 do
  for i = 2, #objs do
    if objs[i - 1] < objs[i] then less = less + 1 end
  end
end

local function add(a, b) return a + b end
local ok_sum = 0
for i = 1, 1000000 do
  local ok, v = pcall(add, i, 1)
  if ok then ok_sum = ok_sum + v end
end

print(t[1], t[N], replaced, #out, sum, less, ok_sum)
