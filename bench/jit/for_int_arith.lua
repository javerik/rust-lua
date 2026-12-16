-- Numeric for with integer arithmetic (step 3, multiply-add)
local a = 0
local b = 0
for i = 1, 24000000, 3 do
  a = a + i * 2 - 1
  b = b + i
end
print(string.format("%.0f %.0f", a, b))
