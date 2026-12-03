//! Differential tests of the pattern functions of the string library
//! (#47): `string.find`, `string.match`, `string.gmatch` and
//! `string.gsub`, against `lua5.5` (see [the harness](super)), and the
//! pattern sections of the official test `pm.lua`. The depth limits of the
//! matcher are in [`depth`](super::depth).

use super::{check_libs, check_strlib, check_strlib_err, run_with_setup};

/// The pattern sections of the official Lua 5.5.1 test `testes/pm.lua`,
/// with the `utf8` and `table` libraries (#12) and without the parts that
/// need `string.format` (see the header of `pm.lua` in this directory). It
/// prints its progress like the reference.
#[test]
fn official_pm_lua() {
    check_libs(
        include_str!("pm.lua"),
        "testing pattern matching\n+\n+\n+\n+\nbig strings\nOK\n",
    );
}

/// Every class and its complement over all 256 bytes, in the C locale.
#[test]
fn character_classes() {
    check_strlib(
        r###"local s = ""
for i = 0, 255 do s = s .. string.char(i) end
for _, c in ipairs({"a", "c", "d", "g", "l", "p", "s", "u", "w", "x"}) do
  local _, n = string.gsub(s, "%" .. c, "")
  local _, m = string.gsub(s, "%" .. c:upper(), "")
  print(c, n, m, string.match(s, "%" .. c .. "+"):len())
end
print(string.find(" \t\n\v\f\rx", "%S"), string.gsub("a.b-c", "%W", "_"))"###,
        "a\t52\t204\t26\nc\t33\t223\t32\nd\t10\t246\t10\ng\t94\t162\t94\nl\t26\t230\t26\np\t32\t224\t15\ns\t6\t250\t5\nu\t26\t230\t26\nw\t62\t194\t10\nx\t22\t234\t10\n7\ta_b_c\t2\n",
    );
}

/// Sets, ranges, complemented sets, escapes and the edge cases of `]` and `-` in sets.
#[test]
fn sets_and_ranges() {
    check_strlib(
        r###"print(string.match("hello123world", "[a-z]+"), string.match("hello123world", "[0-9]+"))
print(string.match("x]y", "[]]"), string.match("a-b", "[a-]+"), string.match("a-b", "[-a]+"))
print(string.match("abc123", "[^%a]+"), string.match("A1b2", "[%u%d]+"), string.match("^x", "[%^x]+"))
print(string.find("abc", "[b-a]"), string.match("a%b", "[%%]"), string.match("z-", "[a%-z]+"))
print(string.gsub("hello world", "[aeiou]", "*"), string.gsub("one two", "[^ ]+", "<%0>"))
print(string.match("..x", "[.]+"), string.match("ab]", "[^]]+"))"###,
        "hello\t123\n]\ta-\ta-\n123\tA1\t^x\nnil\t%\tz-\nh*ll* w*rld\t<one> <two>\t2\n..\tab\n",
    );
}

/// `*`, `+`, `-` and `?`, `^` and `$` anchors, and `$` and `^` in other positions.
#[test]
fn quantifiers_and_anchors() {
    check_strlib(
        r###"print(string.match("aaab", "a*"), string.match("aaab", "a+b"), string.match("aaab", "a-b"), string.match("aaab", "a-"))
print(string.match("ab", "a?b"), string.match("b", "a?b"), string.match("<a><b>", "<.->"), string.match("<a><b>", "<.*>"))
print(string.find("abc", "^b"), string.find("abc", "^a"), string.find("abc", "c$"), string.find("abc", "b$"))
print(string.find("a$b", "$b"), string.find("a^b", "a^"), string.match("x^", "^x^"), string.find("", "^$"))
print(string.gsub("abc", "^.", "X"), string.gsub("abc", ".$", "X"), string.gsub("aaa", "^a", "b"))"###,
        "aaa\taaab\taaab\t\nab\tb\t<a>\t<a><b>\nnil\t1\t3\tnil\n2\t1\tx^\t1\t0\nXbc\tabX\tbaa\t1\n",
    );
}

/// Captures, nested captures, position captures and back-references.
#[test]
fn captures() {
    check_strlib(
        r###"print(string.match("key = value", "(%w+)%s*=%s*(%w+)"))
print(string.match("abc", "((a)(b)(c))"), string.match("abc", "()b()"))
print(string.find("hello world", "(o)(.)"), string.find("abc", "()"))
print(string.match('say "hi" and "bye"', '(["\'])(.-)%1'), string.match("xyzzyx", "(.)(.)(.)%3%2%1"))
print(string.match("abba", "(a)(b)%2%1"), string.match("abab", "(ab)%1"), string.match("aXa", "(a)X%1$"))
print(string.gsub("hello world", "(%w+) (%w+)", "%2 %1"), string.gsub("abc", "()", "%1"))
print(string.match(string.rep("a", 32), string.rep("(a)", 32)))"###,
        "key\tvalue\nabc\t2\t3\n5\t1\t0\t1\n\"\tx\ty\tz\na\tab\ta\nworld hello\t1a2b3c4\t4\na\ta\ta\ta\ta\ta\ta\ta\ta\ta\ta\ta\ta\ta\ta\ta\ta\ta\ta\ta\ta\ta\ta\ta\ta\ta\ta\ta\ta\ta\ta\ta\n",
    );
}

/// `%b` and `%f`, including the frontier at the start and end of the subject.
#[test]
fn balance_and_frontier() {
    check_strlib(
        r###"print(string.match("f(a(b)c)d", "%b()"), string.match("[[x]]y", "%b[]"), string.match("(()", "%b()"))
print(string.gsub("THE (quick) fox", "%f[%a]%a+", "W"), string.find("hello", "%f[%l]"), string.find("hello", "%f[%z]"))
print(string.gsub("THE (quick) fox", "%f[%a]", "|"), string.gsub("aaa bbb", "%f[%w]%w+%f[%W]", "x"))
print(string.match("x{a{b}c}", "%b{}"), string.match("abc", "%bac"), string.find("a\0b", "%f[%z]"))"###,
        "(a(b)c)\t[[x]]\t()\nW (W) W\t1\t6\t5\n|THE (|quick) |fox\tx x\t2\n{a{b}c}\tabc\t2\t1\n",
    );
}

/// `string.find`: `init` (negative, zero and past the end), `plain`, the special-character fast path and empty patterns.
#[test]
fn find_function() {
    check_strlib(
        r###"print(string.find("hello world", "o"), string.find("hello world", "o", 6), string.find("hello world", "o", -3))
print(string.find("hello", "l", 0), string.find("hello", "l", -100), string.find("hello", "x"), string.find("hello", "", 10))
print(string.find("a.b", ".", 1, true), string.find("a+b", "+", 1, true), string.find("a(b", "(", 2, true), string.find("abc", "b", 1, false))
print(string.find("", ""), string.find("abc", "", 4), string.find("abc", "", 5), string.find("abc", "bc", -2))
print(string.find("a\0b", "\0"), string.find("a\0b", "%z"), string.find("aaa", "aa", 2), string.find("abc", "abcd"))
print(("hello"):find("l+"), string.find(12345, 34), string.find(1.5, "%."), string.find("abc", "c", 3.0))"###,
        "5\t8\tnil\n3\t3\tnil\tnil\n2\t2\t2\t2\t2\n1\t4\tnil\t2\t3\n2\t2\t2\tnil\n3\t3\t2\t3\t3\n",
    );
}

/// `string.match`: `init`, anchors, whole-match results and numbers as arguments.
#[test]
fn match_function() {
    check_strlib(
        r###"print(string.match("hello world", "%w+", 6), string.match("hello", ".", -1), string.match("hello", "x"))
print(string.match("hello", "^(h)(e)"), string.match("hello", "^e"), string.match("hello", "()ll()"))
print(string.match("hello", "", 10), string.match("hello", "", 6), string.match(2^53, "%d+"), ("x=1"):match("(%w)=(%d)"))"###,
        "world\to\tnil\nh\tnil\t3\t5\nnil\t\t9007199254740992\tx\t1\n",
    );
}

/// `string.gmatch`: captures, `init`, anchors as plain characters, and empty matches that advance (`lastmatch`).
#[test]
fn gmatch() {
    check_strlib(
        r###"for k, v in string.gmatch("a=1, b=2, c=3", "(%w+)=(%w+)") do print(k, v) end
for w in string.gmatch("one two  three", "%a+") do print(w) end
local t = {}
for e in string.gmatch("abc", "") do t[#t + 1] = "[" .. e .. "]" end
for e in string.gmatch("abc", "x*") do t[#t + 1] = "<" .. e .. ">" end
for p in string.gmatch("abc", "()") do t[#t + 1] = p end
for e in string.gmatch("hello world", "o", 6) do t[#t + 1] = e end
for e in string.gmatch("abc", ".", -1) do t[#t + 1] = e end
for e in string.gmatch("abc", ".", 10) do t[#t + 1] = e end
for e in string.gmatch("^a^", "^.") do t[#t + 1] = e end
for a, b in string.gmatch("abcd", "(.)(.)") do t[#t + 1] = a .. "/" .. b end
print(#t, t[1], t[2], t[3], t[4], t[5], t[6], t[7], t[8], t[9], t[10], t[11])
print(t[12], t[13], t[14], t[15], t[16], t[17], t[18], t[19], t[20])
local it = string.gmatch("ab", ".")
print(it(), it(), it(), it())"###,
        "a\t1\nb\t2\nc\t3\none\ntwo\nthree\n17\t[]\t[]\t[]\t[]\t<>\t<>\t<>\t<>\t1\t2\t3\n4\to\tc\t^a\ta/b\tc/d\tnil\tnil\tnil\na\tb\tnil\n",
    );
}

/// `string.gsub` with a string or number replacement: `%0`-`%9`, `%%`, position captures in the replacement and the `n` limit.
#[test]
fn gsub_with_strings() {
    check_strlib(
        r###"print(string.gsub("hello world", "o", "0"), string.gsub("hello world", "o", "0", 1), string.gsub("hello", "l", "L", 0))
print(string.gsub("hello", "", "-"), string.gsub("abc", "%w", "%0%0"), string.gsub("abc", "%w", "%%"), string.gsub("abc", "b", "%1"))
print(string.gsub("hello world", "(o)", "[%1]"), string.gsub("abc", "()b", "%1"), string.gsub("x", "x", "%0%%%0"))
print(string.gsub("abc", ".", 1), string.gsub(123, 2, 9), string.gsub("abc", "b", 1.5), string.gsub("aaa", "a", "b", -1))
print(string.gsub("abc", "x*", "-"), string.gsub("", "", "x"), string.gsub("abc", "b*", "X"), string.gsub("aaa", "a", "b", 2.0))
print(type(string.gsub(12, "x", "y")), string.gsub("a b", "%s", "%%s"))"###,
        "hell0 w0rld\thell0 world\thello\t0\n-h-e-l-l-o-\taabbcc\t%%%\tabc\t1\nhell[o] w[o]rld\ta2c\tx%x\t1\n111\t193\ta1.5c\taaa\t0\n-a-b-c-\tx\tXaXcX\tbba\t2\nstring\ta%sb\t1\n",
    );
}

/// `string.gsub` with a table (with `__index`) or function replacement: `nil` and `false` keep the match, numbers are converted, and the captures are the arguments.
#[test]
fn gsub_with_tables_and_functions() {
    check_strlib(
        r###"local t = {name = "Lua", version = 5.5, yes = true and "y", no = false}
print(string.gsub("$name $version $missing $no", "%$(%w+)", t))
print(string.gsub("hello world", "%w+", function (w) return w:upper() end))
print(string.gsub("a=1, b=2", "(%w+)=(%w+)", function (k, v) return v .. "=" .. k end))
print(string.gsub("abc", "%w", function () end), string.gsub("abc", "%w", function () return false end))
print(string.gsub("abc", "()", function (p) return p end), string.gsub("abc", ".", function (c) return 1.5 end))
print(string.gsub("abc", "b", setmetatable({}, {__index = function (_, k) return k .. k end})))
print(string.gsub("abc", "()b", {[2] = "two"}), string.gsub("x y", "%w", {x = 1}))
local n = 0
print(string.gsub("aaaa", "a", function () n = n + 1 return n end, 3), n)"###,
        "Lua 5.5 $missing $no\t4\nHELLO WORLD\t2\n1=a, 2=b\t2\nabc\tabc\t3\n1a2b3c4\t1.51.51.5\t3\nabbc\t1\natwoc\t1 y\t2\n123a\t3\n",
    );
}

/// The reference's errors for malformed patterns and captures.
/// A lazy repetition that cannot extend and a frontier with an unfinished
/// set: both stop the matcher without a match or report the pattern error.
#[test]
fn lazy_repetition_and_frontier_failures() {
    check_strlib(
        r#"print(string.find("b", "a-z"))
print(pcall(string.find, "x", "%f["))
print(pcall(string.find, "abc", "%1"))"#,
        "nil\nfalse\tmalformed pattern (missing ']')\nfalse\tinvalid capture index %1\n",
    );
}

/// `debug.setupvalue` can corrupt a `gmatch` iterator's upvalues; the VM
/// reports that instead of reading them with the wrong types (the
/// reference's C closure keeps its state in a userdata and keeps going).
#[test]
fn gmatch_rejects_a_modified_state() {
    let outcome = run_with_setup(
        "local it = string.gmatch('abc', '%a')\ndebug.setupvalue(it, 2, 42)\nprint(pcall(it))",
        false,
        |state| {
            state.open_string();
            state.open_debug();
        },
    );
    assert_eq!(outcome.output, "false\tinvalid gmatch state\n");
}

#[test]
fn pattern_errors() {
    check_strlib(
        r###"local function e (...) print(pcall(...)) end
e(string.find, "a", "%")
e(string.find, "a", "[a")
e(string.find, "a", "[a%")
e(string.find, "a", "[^")
e(string.find, "a", "%f")
e(string.find, "a", "%fa")
e(string.find, "a", "(a")
e(string.match, "a", "a)")
e(string.find, "a", "%1")
e(string.find, "aa", "(a)%2")
e(string.find, "aa", "(a%1)")
e(string.find, "a", "%b")
e(string.find, "a", "%ba")
e(string.find, "a", string.rep("()", 33))
e(string.gmatch("a", "(a"))
e(string.gsub, "a", "(", "x")"###,
        "false\tmalformed pattern (ends with '%')\nfalse\tmalformed pattern (missing ']')\nfalse\tmalformed pattern (missing ']')\nfalse\tmalformed pattern (missing ']')\nfalse\tmissing '[' after '%f' in pattern\nfalse\tmissing '[' after '%f' in pattern\nfalse\tunfinished capture\nfalse\tinvalid pattern capture\nfalse\tinvalid capture index %1\nfalse\tinvalid capture index %2\nfalse\tinvalid capture index %1\nfalse\tmalformed pattern (missing arguments to '%b')\nfalse\tmalformed pattern (missing arguments to '%b')\nfalse\ttoo many captures\nfalse\tunfinished capture\ntrue\txax\t2\n",
    );
}

/// The reference's errors for replacements and for the arguments of the pattern functions.
#[test]
fn replacement_errors() {
    check_strlib(
        r###"local function e (...) print(pcall(...)) end
e(string.gsub, "abc", "b", "%2")
e(string.gsub, "abc", "(b)", "%2")
e(string.gsub, "abc", "b", "%x")
e(string.gsub, "abc", "b", "%")
e(string.gsub, "abc", "b", {b = true})
e(string.gsub, "abc", "b", {b = {}})
e(string.gsub, "abc", "b", function () return print end)
e(string.gsub, "abc", "b", true)
e(string.gsub, "abc", "b")
e(string.gsub, "abc", "b", "x", "n")
e(string.find)
e(string.find, "a")
e(string.find, "a", {})
e(string.find, "a", "a", "x")
e(string.match, {}, "a")
e(string.gmatch, "a")
e(string.gsub, "abc", "b", function () error("boom") end)
print(type(select(2, pcall(string.gsub, "abc", "b", function () error({}) end))))"###,
        "false\tinvalid capture index %2\nfalse\tinvalid capture index %2\nfalse\tinvalid use of '%' in replacement string\nfalse\tinvalid use of '%' in replacement string\nfalse\tinvalid replacement value (a boolean)\nfalse\tinvalid replacement value (a table)\nfalse\tinvalid replacement value (a function)\nfalse\tbad argument #3 to 'string.gsub' (string/function/table expected, got boolean)\nfalse\tbad argument #3 to 'string.gsub' (string/function/table expected, got no value)\nfalse\tbad argument #4 to 'string.gsub' (number expected, got string)\nfalse\tbad argument #1 to 'string.find' (string expected, got no value)\nfalse\tbad argument #2 to 'string.find' (string expected, got no value)\nfalse\tbad argument #2 to 'string.find' (string expected, got table)\nfalse\tbad argument #3 to 'string.find' (number expected, got string)\nfalse\tbad argument #1 to 'string.match' (string expected, got table)\nfalse\tbad argument #2 to 'string.gmatch' (string expected, got no value)\nfalse\tstdin:18: boom\ntable\n",
    );
}

/// A `gsub` replacement function runs without a continuation, so it cannot yield (as in the reference); `gmatch` iterators can be used across yields.
#[test]
fn a_replacement_function_cannot_yield() {
    check_strlib(
        r###"local co = coroutine.wrap(function ()
  return string.gsub("abc", "b", function (c) return coroutine.yield(c) end)
end)
print(pcall(co))
co = coroutine.wrap(function ()
  for w in string.gmatch("one two three", "%a+") do coroutine.yield(w) end
  return "end"
end)
print(co(), co(), co(), co())"###,
        "false\tattempt to yield across a C-call boundary\none\ttwo\tthree\tend\n",
    );
}

/// An uncaught error of the matcher ends the chunk with the reference's message.
#[test]
fn an_uncaught_pattern_error() {
    check_strlib_err(
        r###"print("before")
for w in ("a b"):gmatch("%f") do print(w) end"###,
        "before\n",
        "stdin:2: missing '[' after '%f' in pattern",
    );
}

/// The pattern functions as string methods, through the string metatable.
#[test]
fn method_calls() {
    check_strlib(
        r###"local s = "hello world"
print(s:find("wor"), s:match("(%w+) (%w+)"), s:gsub("o", "0"))
for w in s:gmatch("%a+") do print(w) end
print(("%d"):rep(3), ("x"):gsub("x", "%%"))"###,
        "7\thello\thell0 w0rld\t2\nhello\nworld\n%d%d%d\t%\t1\n",
    );
}
