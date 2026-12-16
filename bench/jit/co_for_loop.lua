-- Numeric for with integer arithmetic inside a coroutine (#118)
local f = coroutine.wrap(function(n)
  local a = 0
  for i = 1, n do
    a = a + i % 7
  end
  coroutine.yield(a)
end)
print(f(30000000))
