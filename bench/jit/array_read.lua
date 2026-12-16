-- Numeric for reading a table array part
local n = 100000
local a = {}
for i = 1, n do
  a[i] = i
end
local sum = 0
for _ = 1, 150 do
  for i = 1, n do
    sum = sum + a[i]
  end
end
print(string.format("%.0f", sum))
