-- Numeric `for` and `while` loops with integer, float and bitwise arithmetic.
local isum, fsum = 0, 0.0
for i = 1, 30000000 do
  isum = (isum + i * 7 // 3 - (i % 11)) ~ (i & 0xff)
  fsum = fsum + i / 3.0 - i * 0.5
end
local w = 0
local i = 0
while i < 5000000 do
  i = i + 1
  if i % 3 == 0 then w = w + 1 elseif i % 5 == 0 then w = w - 1 end
end
print(isum, string.format("%.6e", fsum), w)
