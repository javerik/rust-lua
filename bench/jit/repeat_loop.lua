-- Repeat-until loop computing a Park-Miller LCG sequence
local x = 1
local sum = 0
local i = 0
local n = 6000000
repeat
  x = (x * 16807) % 2147483647
  sum = sum + (x % 256)
  i = i + 1
until i >= n
print(string.format("%.0f %.0f", sum, x))
