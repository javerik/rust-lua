-- Generic for over pairs on a string-keyed hash table
local n = 20000
local t = {}
for i = 1, n do
  t["k" .. i] = i
end
local sum = 0
for _ = 1, 200 do
  for _, v in pairs(t) do
    sum = sum + v
  end
end
print(string.format("%.0f", sum))
