-- Objects: metatables, `__index` chains, method calls, `__add` and `__eq`.
local Vec = {}
Vec.__index = Vec
function Vec.new(x, y) return setmetatable({ x = x, y = y }, Vec) end
function Vec.__add(a, b) return Vec.new(a.x + b.x, a.y + b.y) end
function Vec.__eq(a, b) return a.x == b.x and a.y == b.y end
function Vec:dot(o) return self.x * o.x + self.y * o.y end
function Vec:len2() return self:dot(self) end

local Base = {}
Base.__index = Base
function Base:value() return self.v end
local Mid = setmetatable({}, Base)
Mid.__index = Mid
local Leaf = setmetatable({}, Mid)
Leaf.__index = Leaf
local obj = setmetatable({ v = 3 }, Leaf)

local acc = Vec.new(0, 0)
local d, eq, inh = 0, 0, 0
for i = 1, 1000000 do
  local v = Vec.new(i, -i)
  acc = acc + v
  d = d + v:len2() % 1000
  if v == Vec.new(i, -i) then eq = eq + 1 end
  inh = inh + obj:value()
end
print(acc.x, acc.y, d, eq, inh)
