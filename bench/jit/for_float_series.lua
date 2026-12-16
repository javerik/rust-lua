-- Numeric for with float division and alternating sum (Leibniz series)
local s = 0.0
local sign = 1.0
for i = 1, 10000000 do
  s = s + sign / (2.0 * i - 1.0)
  sign = -sign
end
print(string.format("%.10f", s * 4.0))
