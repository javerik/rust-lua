-- Compile only: `load` of every file of the official test suite, not run.
-- Parses and compiles every file named on the command line `rounds` times;
-- `cargo xtask bench` passes the files of the official Lua 5.5.1 test suite.
local rounds = 50
local sources = {}
for i = 1, #arg do
  local f = assert(io.open(arg[i], "rb"))
  sources[#sources + 1] = { name = "@" .. arg[i], text = f:read("a") }
  f:close()
end
assert(#sources > 0, "usage: compile.lua FILE.lua ...")
local bytes, loaded = 0, 0
for _ = 1, rounds do
  for _, s in ipairs(sources) do
    local f = load(s.text, s.name)
    if f then loaded = loaded + 1 end
    bytes = bytes + #s.text
  end
end
print(#sources, loaded, bytes)
