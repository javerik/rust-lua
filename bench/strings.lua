-- Strings: concatenation, `string.format`, patterns and `table.concat`.
local parts = {}
for i = 1, 200000 do
  parts[#parts + 1] = string.format("%d:%5.2f:%s", i, i / 7, "x" .. i)
end
local text = table.concat(parts, ",")
local count = 0
for word in text:gmatch("x(%d+)") do count = count + #word end
local replaced, nrep = text:gsub("(%d+):", "<%1>")
local found = 0
local pos = 1
while true do
  local s, e = text:find("99", pos, true)
  if not s then break end
  found = found + 1
  pos = e + 1
end
local acc = ""
for i = 1, 20000 do acc = acc .. string.char(65 + i % 26) end
print(#text, count, #replaced, nrep, found, #acc, acc:upper():sub(1, 10), text:rep(2):len())
