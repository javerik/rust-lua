-- Loops inside coroutines (#118): a script run inside `coroutine.wrap`, as
-- embedders that run every script and callback in a coroutine do, with a
-- numeric loop and string formatting, concatenation and matching.
coroutine.wrap(function()
  local s = 0
  for i = 1, 30000000 do s = s + i % 7 end
  local p = {}
  for i = 1, 400000 do p[i] = string.format("%d:%s", i, "x") end
  local text = table.concat(p, ",")
  local n = 0
  for _ in text:gmatch("%d+") do n = n + 1 end
  print(s, n)
end)()
