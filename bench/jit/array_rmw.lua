-- Numeric for read-modify-write on a table array part
local n = 100000
local a = {}
for i = 1, n do
  a[i] = i
end
for r = 1, 100 do
  for i = 1, n do
    a[i] = a[i] + r
  end
end
local sum = 0
for i = 1, n do
  sum = sum + a[i]
end
print(string.format("%.0f", sum))
