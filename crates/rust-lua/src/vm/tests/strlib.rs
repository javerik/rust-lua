//! Differential tests of the string library (#46): the string metatable,
//! the arithmetic coercion metamethods and the basic functions, against
//! `lua5.5`. The pattern functions (#47) are tested in
//! [`strlib_pattern`](super::strlib_pattern), `format` (#48) in
//! [`strlib_format`](super::strlib_format), `pack` (#49) in
//! [`strlib_pack`](super::strlib_pack) and `string.dump` (#50) in
//! [`strlib_dump`](super::strlib_dump).

use super::{check_strlib, check_strlib_err};

#[test]
fn an_uncaught_coercion_error() {
    check_strlib_err(
        r#"print("before")
return "abc" + 1"#,
        "before\n",
        "stdin:2: attempt to add a 'string' with a 'number'",
    );
}

#[test]
fn arithmetic_coercion() {
    check_strlib(
        r#"print("10" + 1, "0x10" * 1, -"2", "2.5" + 0, "2" ^ 3, "7" / 2, "10" // 3, "10" % 3, 1 + "0x2")
print("2" + 2, "2.0" + 2, "10" / 0, "2" * "3")"#,
        "11\t16\t-2\t2.5\t8.0\t3.5\t3\t1\t3\n4\t4.0\tinf\t6\n",
    );
}

#[test]
fn coercion_errors_of_trymt() {
    check_strlib(
        r#"print(pcall(function () return "abc" + 1 end))
print(pcall(function () return 1 + "abc" end))
print(pcall(function () return "abc" + "def" end))
print(pcall(function () return -"abc" end))
print(pcall(function () return 1 % "abc" end))"#,
        concat!(
            "false\tstdin:1: attempt to add a 'string' with a 'number'\n",
            "false\tstdin:2: attempt to add a 'number' with a 'string'\n",
            "false\tstdin:3: attempt to add a 'string' with a 'string'\n",
            "false\tstdin:4: attempt to unm a 'string' with a 'string'\n",
            "false\tstdin:5: attempt to mod a 'number' with a 'string'\n",
        ),
    );
}

#[test]
fn the_other_operand_metamethod() {
    check_strlib(
        r#"print(setmetatable({}, {__add=function (a, b) return "custom" end}) + "abc")
print("abc" + setmetatable({}, {__add=function (a, b) return "custom" end}))
print("abc" + setmetatable({}, {__add=function () end}))"#,
        "custom\ncustom\nnil\n",
    );
}

#[test]
fn coercion_errors_of_the_operands() {
    check_strlib(
        r#"print(pcall(function () return "abc" + {} end))
print(pcall(function () return {} + "abc" end))
print(pcall(function () return "10" // 0 end))
print(pcall(function () return "10" % 0 end))"#,
        concat!(
            "false\tstdin:1: attempt to add a 'string' with a 'table'\n",
            "false\tstdin:2: attempt to add a 'table' with a 'string'\n",
            "false\tattempt to divide by zero\n",
            "false\tattempt to perform 'n%0'\n",
        ),
    );
}

/// Every arithmetic metamethod name of a failed string coercion, and a
/// float operand for the float branch of `tonum`.
#[test]
fn coercion_errors_of_every_operator() {
    check_strlib(
        r#"print(pcall(function () return "abc" - {} end))
print(pcall(function () return "abc" * {} end))
print(pcall(function () return "abc" ^ {} end))
print(pcall(function () return "abc" / {} end))
print(pcall(function () return "abc" // {} end))
print(pcall(function () return "abc" + 2.5 end))
print("2.5" + 0, "2" * 1.5, -"2.5")"#,
        concat!(
            "false\tstdin:1: attempt to sub a 'string' with a 'table'\n",
            "false\tstdin:2: attempt to mul a 'string' with a 'table'\n",
            "false\tstdin:3: attempt to pow a 'string' with a 'table'\n",
            "false\tstdin:4: attempt to div a 'string' with a 'table'\n",
            "false\tstdin:5: attempt to idiv a 'string' with a 'table'\n",
            "false\tstdin:6: attempt to add a 'string' with a 'number'\n",
            "2.5\t3.0\t-2.5\n",
        ),
    );
}

#[test]
fn bitwise_operators_stay_errors() {
    check_strlib(
        r#"print(pcall(function () return "3" | 1 end))
print(pcall(function () return "5" & 3 end))
print(pcall(function () return "5" ~ 3 end))
print(pcall(function () return ~"5" end))
print(pcall(function () return "5" << 1 end))"#,
        concat!(
            "false\tstdin:1: attempt to perform bitwise operation on a string value (constant '3')\n",
            "false\tstdin:2: attempt to perform bitwise operation on a string value (constant '5')\n",
            "false\tstdin:3: attempt to perform bitwise operation on a string value (constant '5')\n",
            "false\tstdin:4: attempt to perform bitwise operation on a string value (constant '5')\n",
            "false\tstdin:5: attempt to perform bitwise operation on a string value (constant '5')\n",
        ),
    );
}

#[test]
fn the_string_metatable() {
    check_strlib(
        r#"print(getmetatable("") ~= nil, getmetatable("").__index == string, string == package.loaded.string)
print(("hello"):upper(), string.upper("hello"), ("x").upper == string.upper)
print(getmetatable("a") == getmetatable("b"))"#,
        "true\ttrue\ttrue\nHELLO\tHELLO\ttrue\ntrue\n",
    );
}

#[test]
fn len_case_and_reverse() {
    check_strlib(
        r#"print(("abc"):len(), (""):len(), string.len(10), string.len(2^53))
print(("Hello, World!"):upper(), ("Hello, World!"):lower())
print(("abc"):reverse(), (""):reverse(), string.upper("a\0B") == "A\0B", #("\0abc\0"))"#,
        "3\t0\t2\t18\nHELLO, WORLD!\thello, world!\ncba\t\ttrue\t5\n",
    );
}

#[test]
fn sub() {
    check_strlib(
        r#"print(("hello"):sub(2, -3), ("hello"):sub(2), ("hello"):sub(-3), ("hello"):sub(10))
print(("hello"):sub(2, 10) == "ello", ("hello"):sub(1, 0), string.sub("hello", -100), string.sub("hello", 0))
print(("hello"):sub(3, 3), string.sub(10, 2), ("hello"):sub(-9223372036854775807 - 1), ("hello"):sub(9223372036854775807))"#,
        "el\tello\tllo\t\ntrue\t\thello\thello\nl\t0\thello\t\n",
    );
}

#[test]
fn byte() {
    check_strlib(
        r##"print(("hello"):byte(), ("hello"):byte(2, 4), ("hello"):byte(-4, -2))
print(("hello"):byte(5, 10), ("hello"):byte(10), ("hello"):byte(0, 2))
print(select("#", ("hello"):byte(2, 3)), select("#", ("hello"):byte(1, -6)), ("hello"):byte(1, -1))"##,
        "104\t101\t101\t108\t108\n111\tnil\t104\t101\n2\t0\t104\t101\t108\t108\t111\n",
    );
}

#[test]
fn rep() {
    check_strlib(
        r#"print(("ab"):rep(3, ", "), ("x"):rep(0), ("x"):rep(-1), ("x"):rep(3, ""), ("ab"):rep(0, "-"), #("x"):rep(3, ".."))
print(string.rep("", 3, "-"), string.rep("ab", 1), string.rep("", 0, "-"))
print(("x"):rep(2^20) == ("x"):rep(2^20, ""))"#,
        "ab, ab, ab\t\t\txxx\t\t7\n--\tab\t\ntrue\n",
    );
}

#[test]
fn char_and_number_arguments() {
    check_strlib(
        r#"print(string.char(72, 105, 33), #string.char(), string.char(0) == "\0")
print(string.upper(10), string.sub(10, 2))"#,
        "Hi!\t0\ttrue\n10\t0\n",
    );
}

#[test]
fn argument_errors() {
    check_strlib(
        r#"print(pcall(string.byte, "hello", 2, "x"))
print(pcall(string.sub, "hello", 2, "x"))
print(pcall(string.sub, "hello", "x"))
print(pcall(string.char, 256))
print(pcall(string.char, -1))
print(pcall(string.char, 1.5))
print(pcall(string.char, "a"))
print(pcall(string.lower, {}))
print(pcall(string.len))
print(pcall(string.rep, {}, 2))
print(pcall(string.upper, nil))"#,
        concat!(
            "false\tbad argument #3 to 'string.byte' (number expected, got string)\n",
            "false\tbad argument #3 to 'string.sub' (number expected, got string)\n",
            "false\tbad argument #2 to 'string.sub' (number expected, got string)\n",
            "false\tbad argument #1 to 'string.char' (value out of range)\n",
            "false\tbad argument #1 to 'string.char' (value out of range)\n",
            "false\tbad argument #1 to 'string.char' (number has no integer representation)\n",
            "false\tbad argument #1 to 'string.char' (number expected, got string)\n",
            "false\tbad argument #1 to 'string.lower' (string expected, got table)\n",
            "false\tbad argument #1 to 'string.len' (string expected, got no value)\n",
            "false\tbad argument #1 to 'string.rep' (string expected, got table)\n",
            "false\tbad argument #1 to 'string.upper' (string expected, got nil)\n",
        ),
    );
}

#[test]
fn argument_errors_of_method_calls() {
    check_strlib(
        r#"print(pcall(function () return ("hello"):byte(2, "x") end))
print(pcall(function () return ("hello"):sub(2, "x") end))"#,
        concat!(
            "false\tstdin:1: bad argument #2 to 'byte' (number expected, got string)\n",
            "false\tstdin:2: bad argument #2 to 'sub' (number expected, got string)\n",
        ),
    );
}

#[test]
fn results_that_cannot_exist() {
    check_strlib(
        r#"print(pcall(string.rep, "a", 9223372036854775807, "b"))
print(pcall(string.rep, "a", 9223372036854775807))
print(pcall(string.rep, "a", 2^53))
print(pcall(string.byte, ("x"):rep(2000000), 1, 2000000))"#,
        concat!(
            "false\tresulting string too large\n",
            "false\tresulting string too large\n",
            "false\tnot enough memory\n",
            "false\tstack overflow (string slice too long)\n",
        ),
    );
}
