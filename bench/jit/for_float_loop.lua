-- Numeric for with float counter and affine accumulation
local s = 0.0
for x = 1.0, 10000000.0, 1.0 do
  s = s + (x * 0.25 + 1.5)
end
print(string.format("%.6f", s))
