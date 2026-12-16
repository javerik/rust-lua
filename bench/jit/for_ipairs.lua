-- Generic for over ipairs on a table array part
local n = 50000
local a = {}
for i = 1, n do
  a[i] = i
end
local sum = 0
for _ = 1, 120 do
  for i, v in ipairs(a) do
    sum = sum + i + v
  end
end
print(string.format("%.0f", sum))
