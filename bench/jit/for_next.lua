-- Generic for over next on a sparse integer-keyed hash table
local n = 20000
local t = {}
for i = 1, n do
  t[i * 17] = i
end
local sum = 0
for _ = 1, 200 do
  for k, v in next, t do
    sum = sum + k + v
  end
end
print(string.format("%.0f", sum))
