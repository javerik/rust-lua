-- Allocation churn: short-lived tables and strings keep the collector busy.
local keep = {}
local sum = 0
for i = 1, 2000000 do
  local t = { i, i + 1, name = "n" .. (i % 1000) }
  sum = sum + t[1] + #t.name
  if i % 1000 == 0 then keep[#keep + 1] = t end
  if #keep > 500 then keep = {} end
end
local list = nil
for i = 1, 500000 do list = { next = list, v = i } end
local n = 0
while list do n = n + list.v; list = list.next end
print(sum, n, #keep)
