//! Differential tests of `string.pack`, `string.unpack` and
//! `string.packsize` (#49), against Lua 5.5.1.

use super::{check_strlib, check_strlib_err};

#[test]
fn roundtrips_every_value_kind_and_returns_next_position() {
    check_strlib(
        r#"local fmt = "<!8 b B h H l L j J T i I f d n i2 I2 c0 s1 z x"
local packed = string.pack(fmt, -1, 255, -2, 65535, -3, 4, -5, 6, 7,
                           -8, 9, 1.25, 2.5, 1.5, -11, 12, "", "ok", "z")
local a, b, c, d, e, f, g, h, i, j, k, l, m, n, o, p, q, r, s, nextpos =
  string.unpack(fmt, packed)
print(a == -1, b == 255, c == -2, d == 65535, e == -3, f == 4,
      g == -5, h == 6, i == 7, j == -8, k == 9, l == 1.25,
      m == 2.5, n == 1.5, o == -11, p == 12, q == "", r == "ok",
      s == "z", nextpos == #packed + 1)
local length_prefixed = string.pack("s", "payload")
local unpacked, string_next = string.unpack("s", length_prefixed)
print(unpacked == "payload", string_next == #length_prefixed + 1)"#,
        concat!(
            "true\ttrue\ttrue\ttrue\ttrue\ttrue\ttrue\ttrue\ttrue\ttrue\t",
            "true\ttrue\ttrue\ttrue\ttrue\ttrue\ttrue\ttrue\ttrue\ttrue\n",
            "true\ttrue\n",
        ),
    );
}

#[test]
fn endianness_alignment_and_wide_integer_sign_extension() {
    check_strlib(
        r#"print(string.packsize("<!8 b B h H l L j J T i I f d n i2 I2 c0 x"),
      #string.pack("!8bXh", 1), string.packsize("!8bXh"))
print(string.unpack("!8bXh", string.pack("!8bXh", 1)))
print(string.unpack("<i2I4", string.pack("<i2I4", -1234, 0x12345678)))
local little = string.pack("<I2", 0x1234)
local big = string.pack(">I2", 0x1234)
print(string.byte(little), string.byte(little, 2), string.byte(big), string.byte(big, 2))
print(string.pack("=i4", 2001) == string.pack("i4", 2001))
local fixed = string.pack(">c4", "xy")
print(string.unpack(">c4", fixed) == "xy\0\0", #fixed)
local signed = string.pack("<i16", -1)
local unsigned = string.pack(">I16", 9223372036854775807)
print(#signed, string.unpack("<i16", signed))
print(#unsigned, string.unpack(">I16", unsigned))
print(string.unpack(">I8", string.pack(">I8", -1)))"#,
        concat!(
            "85\t2\t2\n",
            "1\t3\n",
            "-1234\t305419896\t7\n",
            "52\t18\t18\t52\n",
            "true\n",
            "true\t4\n",
            "16\t-1\t17\n",
            "16\t9223372036854775807\t17\n",
            "-1\t9\n",
        ),
    );
}

#[test]
fn integer_width_and_endian_cases_from_official_tpack() {
    // Adapted from Lua 5.5.1's `tpack.lua` integer-width and endian loops
    // (lines 58–71 and 94–102); these cases need no libraries beyond string.
    check_strlib(
        r#"local NB = 16
for i = 1, NB do
  local signed = string.rep("\xff", i)
  assert(string.pack("i" .. i, -1) == signed)
  assert(string.packsize("i" .. i) == #signed)
  assert(string.unpack("i" .. i, signed) == -1)

  local unsigned = "\xaa" .. string.rep("\0", i - 1)
  assert(string.pack("<I" .. i, 0xaa) == unsigned)
  assert(string.unpack("<I" .. i, unsigned) == 0xaa)
  assert(string.pack(">I" .. i, 0xaa) == string.reverse(unsigned))
  assert(string.unpack(">I" .. i, string.reverse(unsigned)) == 0xaa)
end

local values = "\1\2\3\4\5\6\7\8\9\10\11\12\13"
local large = 0x13121110090807060504030201
for i = 1, string.packsize("j") do
  local masked = large & (~(-1 << (i * 8)))
  local bytes = string.sub(values, 1, i)
  assert(string.pack("<i" .. i, masked) == bytes)
  assert(string.pack(">i" .. i, masked) == string.reverse(bytes))
  assert(string.unpack(">i" .. i, string.reverse(bytes)) == masked)
end"#,
        "",
    );
}

#[test]
fn alignment_and_initial_positions_from_official_tpack() {
    // Adapted from Lua 5.5.1's `tpack.lua` alignment and initial-position
    // sections (lines 250–319), excluding assertions that need other libs.
    check_strlib(
        r#"assert(string.pack(" < i1 i2 ", 2, 3) == "\2\3\0")
local x = string.pack(">!8 b Xh i4 i8 c1 Xi8", -12, 100, 200, "\xEC")
assert(#x == string.packsize(">!8 b Xh i4 i8 c1 Xi8"))
assert(x == "\xF4" .. "\0\0\0" .. "\0\0\0\100" ..
            "\0\0\0\0\0\0\0\xC8" .. "\xEC" .. "\0\0\0\0\0\0\0")
local a, b, c, d, pos = string.unpack(">!8 c1 Xh i4 i8 b Xi8 XI XH", x)
assert(a == "\xF4" and b == 100 and c == 200 and d == -20 and pos - 1 == #x)

x = string.pack(">!4 c3 c4 c2 z i4 c5 c2 Xi4",
                "abc", "abcd", "xz", "hello", 5, "world", "xy")
assert(x == "abcabcdxzhello\0\0\0\0\0\5worldxy\0")
a, b, c, d, e, f, g, pos = string.unpack(">!4 c3 c4 c2 z i4 c5 c2 Xh Xi4", x)
assert(a == "abc" and b == "abcd" and c == "xz" and d == "hello" and
       e == 5 and f == "world" and g == "xy" and (pos - 1) % 4 == 0)

x = string.pack(" b b Xd b Xb x", 1, 2, 3)
assert(string.packsize(" b b Xd b Xb x") == 4)
assert(x == "\1\2\3\0")
a, b, c, pos = string.unpack("bbXdb", x)
assert(a == 1 and b == 2 and c == 3 and pos == #x)

assert(string.packsize("!8 xXi8") == 8)
assert(string.unpack("!8 xXi8", "0123456701234567") == 9)
assert(string.packsize("!8 xXi2") == 2)
assert(string.unpack("!8 xXi2", "0123456701234567") == 3)
assert(string.packsize("!2 xXi2") == 2)
assert(string.unpack("!2 xXi2", "0123456701234567") == 3)
assert(string.packsize("!2 xXi8") == 2)
assert(string.unpack("!2 xXi8", "0123456701234567") == 3)
assert(string.packsize("!16 xXi16") == 16)
assert(string.unpack("!16 xXi16", "0123456701234567") == 17)
assert(string.packsize("!xXi16") == 16)

x = string.pack("i4i4i4i4", 1, 2, 3, 4)
for position = 1, 16, 4 do
  local value, nextpos = string.unpack("i4", x, position)
  assert(value == position // 4 + 1 and nextpos == position + 4)
end
for offset = 0, 12 do
  local value, nextpos = string.unpack("!4 i4", x, offset + 1)
  assert(value == (offset + 3) // 4 + 1 and nextpos == value * 4 + 1)
end
local value, nextpos = string.unpack("!4 i4", x, -4)
assert(value == 4 and nextpos == 17)
value, nextpos = string.unpack("!4 i4", x, -7)
assert(value == 4 and nextpos == 17)
value, nextpos = string.unpack("!4 i4", x, -#x)
assert(value == 1 and nextpos == 5)
for position = 1, #x + 1 do
  assert(string.unpack("c0", x, position) == "")
end
local ok = pcall(string.unpack, "c0", x, #x + 2)
assert(not ok)"#,
        "",
    );
}

#[test]
fn reference_format_and_range_errors() {
    check_strlib(
        r#"local function show(f, ...)
  local ok, value = pcall(f, ...)
  print(ok, value)
end
show(string.packsize, "?")
show(string.packsize, "c")
show(string.packsize, "i0")
show(string.packsize, "i17")
show(string.packsize, "!0")
show(string.packsize, "!3i3")
show(string.packsize, "X")
show(string.packsize, "Xc1")
show(string.packsize, "X i")
show(string.packsize, "c1" .. string.rep("0", 40))
show(string.pack, "c1", "xy")
show(string.pack, "s1", string.rep("x", 256))
show(string.pack, "z", "a\0b")
show(string.pack, "b", 128)
show(string.pack, "B", -1)
show(string.packsize, "s")
show(string.packsize, "z")
show(string.packsize, string.rep("c922337203685477580", 11))
show(string.unpack, "i4", "\0")
show(string.unpack, "z", "abc")
show(string.unpack, "B", "", 2)
show(string.unpack, "<i9", "\0\0\0\0\0\0\0\128\1")
show(string.unpack, "s1", "\255")"#,
        concat!(
            "false\tinvalid format option '?'\n",
            "false\tmissing size for format option 'c'\n",
            "false\tintegral size (0) out of limits [1,16]\n",
            "false\tintegral size (17) out of limits [1,16]\n",
            "false\tintegral size (0) out of limits [1,16]\n",
            "false\tbad argument #1 to 'string.packsize' (format asks for alignment not power of 2)\n",
            "false\tbad argument #1 to 'string.packsize' (invalid next option for option 'X')\n",
            "false\tbad argument #1 to 'string.packsize' (invalid next option for option 'X')\n",
            "false\tbad argument #1 to 'string.packsize' (invalid next option for option 'X')\n",
            "false\tinvalid format option '0'\n",
            "false\tbad argument #2 to 'string.pack' (string longer than given size)\n",
            "false\tbad argument #2 to 'string.pack' (string length does not fit in given size)\n",
            "false\tbad argument #2 to 'string.pack' (string contains zeros)\n",
            "false\tbad argument #2 to 'string.pack' (integer overflow)\n",
            "false\tbad argument #2 to 'string.pack' (unsigned overflow)\n",
            "false\tbad argument #1 to 'string.packsize' (variable-length format)\n",
            "false\tbad argument #1 to 'string.packsize' (variable-length format)\n",
            "false\tbad argument #1 to 'string.packsize' (format result too large)\n",
            "false\tbad argument #2 to 'string.unpack' (data string too short)\n",
            "false\tbad argument #2 to 'string.unpack' (unfinished string for format 'z')\n",
            "false\tbad argument #3 to 'string.unpack' (initial position out of string)\n",
            "false\t9-byte integer does not fit into Lua Integer\n",
            "false\tbad argument #2 to 'string.unpack' (data string too short)\n",
        ),
    );
}

#[test]
fn an_uncaught_unpack_error_matches_the_reference_position() {
    check_strlib_err(
        "return string.unpack('i4', '\\0')",
        "",
        "stdin:1: bad argument #2 to 'unpack' (data string too short)",
    );
}

/// Formats that end at a NUL, wide length prefixes, non-integer values for
/// float options, an explicit initial position 0 and big-endian floats.
#[test]
fn argument_kinds_format_nuls_and_wide_prefixes() {
    check_strlib(
        r#"print(#string.pack("s16", "abc"), string.unpack("s16", string.pack("s16", "abc")))
print(string.packsize("i4\0junk"), string.packsize("d\0x"))
print(#string.pack("d", 2), string.unpack("d", string.pack("d", 2)))
print(#string.pack("f", "1.5"), string.unpack("f", string.pack("f", "1.5")))
print(pcall(string.pack, "d", {}))
local b = string.pack(">f", 1.25)
print(#b, string.unpack(">f", b))
local x = string.pack("i4", 1)
print(string.unpack("i4", x, 0))
print(string.unpack("s16", string.pack("s16", "hello")))"#,
        concat!(
            "19\tabc\t20\n",
            "4\t8\n",
            "8\t2.0\t9\n",
            "4\t1.5\t5\n",
            "false\tbad argument #2 to 'string.pack' (number expected, got table)\n",
            "4\t1.25\t5\n",
            "1\t5\n",
            "hello\t22\n",
        ),
    );
}
