-- Closures: creation, upvalues, composition and `pcall`.
local function counter()
  local c = 0
  return function(d) c = c + d; return c end
end
local total = 0
for i = 1, 1000000 do
  local f = counter()
  f(i)
  total = total + f(1)
end
local errors = 0
for i = 1, 300000 do
  local ok = pcall(function(x) if x % 3 == 0 then error("e") end return x end, i)
  if not ok then errors = errors + 1 end
end
local compose = function(f, g) return function(x) return f(g(x)) end end
local inc = function(x) return x + 1 end
local h = inc
for _ = 1, 50 do h = compose(h, inc) end
local hs = 0
for i = 1, 100000 do hs = hs + h(i) end
print(total, errors, hs)
