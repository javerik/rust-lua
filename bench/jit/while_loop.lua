-- While loop with integer counter and accumulation
local i = 1
local n = 10000000
local sum = 0
while i <= n do
  sum = sum + i
  i = i + 1
end
print(string.format("%.0f", sum))
