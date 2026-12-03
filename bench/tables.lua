-- Tables: array and hash parts, `#`, `table.insert`/`remove` and `table.sort`.
local N = 1000000
local a = {}
for i = 1, N do a[i] = i * 3 % 1000 end
local s = 0
for _ = 1, 5 do
  for i = 1, #a do s = s + a[i] end
end
local h = {}
for i = 1, N // 2 do h["k" .. (i % 50000)] = i end
for i = 1, N // 2 do h[i * 1.5] = i end
local n = 0
for _, v in pairs(h) do n = n + v % 7 end
local q = {}
for i = 1, 200000 do table.insert(q, i) end
for _ = 1, 100000 do table.remove(q) end
local r = {}
local x = 42
for i = 1, 300000 do x = (x * 1103515245 + 12345) % 2147483648; r[i] = x end
table.sort(r)
local sorted = true
for i = 2, #r do if r[i - 1] > r[i] then sorted = false end end
print(s, n, #q, sorted, r[1], r[#r])
