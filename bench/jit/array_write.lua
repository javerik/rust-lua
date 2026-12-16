-- Numeric for writing a table array part
local n = 100000
local a = {}
for i = 1, n do
  a[i] = 0
end
for r = 1, 150 do
  for i = 1, n do
    a[i] = i + r
  end
end
local sum = 0
for i = 1, n do
  sum = sum + a[i]
end
print(string.format("%.0f", sum))
