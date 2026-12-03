-- Coroutines: resume/yield ping-pong, generators and short-lived coroutines.
local co = coroutine.create(function(a)
  while true do a = coroutine.yield(a + 1) end
end)
local x = 0
for _ = 1, 3000000 do
  local _, v = coroutine.resume(co, x)
  x = v
end
local function range(n)
  return coroutine.wrap(function() for i = 1, n do coroutine.yield(i) end end)
end
local s = 0
for i in range(1500000) do s = s + i end
local made = 0
for i = 1, 300000 do
  local c = coroutine.wrap(function(y) return y * 2 end)
  made = made + c(i)
end
print(x, s, made)
