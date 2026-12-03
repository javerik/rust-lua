//! Differential `str_format` tests; expected output is from `lua5.5 -`.
//! `check_strlib` repeats each snippet in all four collector modes.
use super::{MODES, Outcome, run_mode};

#[track_caller]
fn check_strlib(src: &str, output: &str) {
    for mode in MODES {
        let actual = run_mode(src, mode, |state| {
            state.open_string();
            state.open_debug();
        });
        assert_eq!(
            actual,
            Outcome {
                output: output.into(),
                error: None
            },
            "{mode:?}: {src}"
        );
    }
}

#[test]
fn integers_and_characters() {
    check_strlib(
        r###"local f = string.format
print(f("%c|%5c|%-5c", 321, 65, 66))
print(f("%d|%i|%u|%o|%x|%X", -42, 42, -1, -1, -1, -1))
print(f("%+08d|% 8i|%-08d|%.0d|%#.0o|%#.0x", 42, 42, 42, 0, 0, 0))
print(f("%#08x|%#08X|%#08o|%08.4d|%#.5o", 42, 42, 42, -42, 42))
print(f("%d|%u|%x", -9223372036854775807-1, -9223372036854775807-1, -9223372036854775807-1))
print(f("%--++0008d|%d|%.d", 42, "42.0", 0))
print(#f("%c", 0), f("%c", -1):byte(), f("x%%y\0%s", "z") == "x%y\0z")"###,
        "A|    A|B    \n-42|42|18446744073709551615|1777777777777777777777|ffffffffffffffff|FFFFFFFFFFFFFFFF\n+0000042|      42|42      ||0|\n0x00002a|0X00002A|00000052|   -0042|00052\n-9223372036854775808|9223372036854775808|8000000000000000\n+42     |42|\n1\t255\ttrue\n",
    );
}

#[test]
fn decimal_floats() {
    check_strlib(
        r###"local f = string.format
print(f("%e|%E|%f|%g|%G", 1.25, 1.25, 1.25, 1.25, 1e20))
print(f("%#.0f|%#.0e|%#.1g|%#.6g|%#g", 1.5, 1.5, 1.5, 100, 0.0001))
print(f("%+012.2f|% 12.2e|%-012.2f|%010g", -0.0, 0, 3.5, 1/0))
print(f("%.0f|%.0f|%.0f|%.2f|%.2f", 2.5, 3.5, -0.5, 0.125, 0.375))
print(f("%.3g|%.3g|%.2g|%#g", 999.5, 0.000099999, 0.0000099999, 0))
print(f("%.99f", 0.1))
print(f("%.99f", 1.7976931348623157e308))
print(f("%e|%E|%f|%g|%G", 1/0, -1/0, 0/0, -(0/0), -0.0))"###,
        "1.250000e+00|1.250000E+00|1.250000|1.25|1E+20\n2.|2.e+00|2.|100.000|0.000100000\n-00000000.00|    0.00e+00|3.50        |       inf\n2|4|-0|0.12|0.38\n1e+03|0.0001|1e-05|0.00000\n0.100000000000000005551115123125782702118158340454101562500000000000000000000000000000000000000000000\n179769313486231570814527423731704356798070567525844996598917476803157260780028538760589558632766878171540458953514382464234321326889464182768467546703537516986049910576551282076245490090389328944075868508455133942304583236903222948165808559332123348274797826204144723168738177180919299881250404026184124858368.000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000\ninf|-INF|-nan|nan|-0\n",
    );
}

#[test]
fn hexadecimal_floats() {
    check_strlib(
        r###"local f = string.format
print(f("%a|%A|%a|%a|%a", 1.5, 1.5, -0.0, 0x1p-1074, 0x1p-1022))
print(f("%.0a|%.0a|%.1a|%.1a|%.1a", 1.5, 2.5, 0x1.08p0, 0x1.18p0, 0x1.f8p0))
print(f("%.0a|%#.0a|%+012.0a|%-12a", 0x0.fffffffffffffp-1022, 1, 1.5, 1.5))
print(f("%.20a|%.99A", 0.1, -0x1p-1074))
print(f("%a|%A|%+010a|% 10A", 1/0, 0/0, 1/0, -1/0))"###,
        "0x1.8p+0|0X1.8P+0|-0x0p+0|0x0.0000000000001p-1022|0x1p-1022\n0x2p+0|0x1p+1|0x1.0p+0|0x1.2p+0|0x2.0p+0\n0x1p-1022|0x1.p+0|+0x000002p+0|0x1.8p+0    \n0x1.999999999999a0000000p-4|-0X0.000000000000100000000000000000000000000000000000000000000000000000000000000000000000000000000000000P-1022\ninf|-NAN|      +inf|      -INF\n",
    );
}

#[test]
fn quoted_literals() {
    check_strlib(
        r###"local f = string.format
print(f("%q|%q|%q|%q|%q", nil, true, false, 42, -9223372036854775807-1))
print(f("%q|%q|%q|%q|%q", 1.0, -0.0, 1/0, -1/0, 0/0))
local s = string.char(0,49,1,50,7,57,9,13,10,34,92,127,128,255)
local q = f("%q", s)
for i=1,#q do print(q:byte(i)) end
print(assert(load("return " .. q))() == s)
for _,n in ipairs{1.25, -0.0, 0x1p-1074, 1.7976931348623157e308} do
  print(assert(load("return " .. f("%q", n)))() == n)
end
local old = debug.getmetatable(false)
debug.setmetatable(false, {__tostring=function(v) return "boolean literal" end})
print(f("%q", false))
debug.setmetatable(false, old)"###,
        "nil|true|false|42|0x8000000000000000\n0x1p+0|-0x0p+0|1e9999|-1e9999|(0/0)\n34\n92\n48\n48\n48\n49\n92\n48\n48\n49\n50\n92\n48\n48\n55\n57\n92\n57\n92\n49\n51\n92\n10\n92\n34\n92\n92\n92\n49\n50\n55\n128\n255\n34\ntrue\ntrue\ntrue\ntrue\ntrue\nboolean literal\n",
    );
}

#[test]
fn strings_and_metamethods() {
    check_strlib(
        r###"local f = string.format
print(f("%s|%10s|%-10.3s|%.0s", 42, true, "abcdef", "abc"))
print(f("%s", "a\0b") == "a\0b", #f("%99s", ("x"):rep(110)))
local n = 0
local t = setmetatable({}, {__tostring=function() collectgarbage(); n=n+1; return "custom" .. n end})
print(f("%s|%10s|%.3s", t, t, t))
print(f("%s", setmetatable({}, {__tostring=function() return 42 end})))
local named = setmetatable({}, {__name="widget"})
print(f("%s", named) == tostring(named))
print(f(42), f("100%%"))"###,
        "42|      true|abc       |\ntrue\t110\ncustom1|   custom2|cus\n42\ntrue\n42\t100%\n",
    );
}

#[test]
fn pointer_identities() {
    check_strlib(
        r###"local f = string.format
print(f("%p|%10p|%-10p|%p|%p", nil, 42, true, 1.5, false))
for _,v in ipairs{{}, function() end, print, coroutine.create(function() end)} do
 local p = f("%p", v)
 print(p:sub(1,2), p == f("%p", v), tostring(v):sub(-#p) == p)
end
local s="hello"
print(f("%p", s) == f("%p", s), f("%p", {}) ~= f("%p", {}))
local function x() local a=1; return function() return a end end
local u = debug.upvalueid(x(), 1)
local p = f("%p", u)
print(tostring(u):sub(-#p) == p)"###,
        "(null)|    (null)|(null)    |(null)|(null)\n0x\ttrue\ttrue\n0x\ttrue\ttrue\n0x\ttrue\ttrue\n0x\ttrue\ttrue\ntrue\ttrue\ntrue\n",
    );
}

#[test]
fn invalid_formats() {
    check_strlib(
        r###"for _,s in ipairs{"%F","%z","%n","%l","%*d","%","%100d","%.100f","%03s","%+u","%#d","%+x","%0c","%.1c","%0p","%.1p","%1q","%0q","%000000000000000000000d","%..d","%1.01.1d"} do
 print(s, pcall(string.format,s,1))
end
print(pcall(string.format, "%#d", {}))
print(pcall(string.format, "%#a", {}))
print(pcall(string.format, "%+s", "x\0"))"###,
        "%F\tfalse\tinvalid conversion '%F' to 'format'\n%z\tfalse\tinvalid conversion '%z' to 'format'\n%n\tfalse\tinvalid conversion '%n' to 'format'\n%l\tfalse\tinvalid conversion '%l' to 'format'\n%*d\tfalse\tinvalid conversion '%*' to 'format'\n%\tfalse\tinvalid conversion '%' to 'format'\n%100d\tfalse\tinvalid conversion specification: '%100d'\n%.100f\tfalse\tinvalid conversion specification: '%.100f'\n%03s\tfalse\tinvalid conversion specification: '%03s'\n%+u\tfalse\tinvalid conversion specification: '%+u'\n%#d\tfalse\tinvalid conversion specification: '%#d'\n%+x\tfalse\tinvalid conversion specification: '%+x'\n%0c\tfalse\tinvalid conversion specification: '%0c'\n%.1c\tfalse\tinvalid conversion specification: '%.1c'\n%0p\tfalse\tinvalid conversion specification: '%0p'\n%.1p\tfalse\tinvalid conversion specification: '%.1p'\n%1q\tfalse\tspecifier '%q' cannot have modifiers\n%0q\tfalse\tspecifier '%q' cannot have modifiers\n%000000000000000000000d\tfalse\tinvalid format (too long)\n%..d\tfalse\tinvalid conversion specification: '%..d'\n%1.01.1d\tfalse\tinvalid conversion specification: '%1.01.1d'\nfalse\tbad argument #2 to 'string.format' (number expected, got table)\nfalse\tbad argument #2 to 'string.format' (number expected, got table)\nfalse\tbad argument #2 to 'string.format' (string contains zeros)\n",
    );
}

#[test]
fn argument_errors() {
    check_strlib(
        r###"print(pcall(string.format))
print(pcall(string.format, {}))
print(pcall(string.format, "%d"))
print(pcall(string.format, "%s %s", "one"))
print(pcall(string.format, "%"))
print(pcall(string.format, "%d", 1.25))
print(pcall(string.format, "%d", "1.25"))
print(pcall(string.format, "%e", "bad"))
print(pcall(string.format, "%a", false))
print(pcall(string.format, "%q", {}))
print(pcall(string.format, "%5s", "a\0b"))
print(pcall(string.format, "%.1s", "a\0b"))
print(pcall(string.format, "%s", setmetatable({}, {__tostring=function() return {} end})))
local co=coroutine.create(function()
 return string.format("%s", setmetatable({}, {__tostring=function() coroutine.yield() end}))
end)
print(coroutine.resume(co))"###,
        "false\tbad argument #1 to 'string.format' (string expected, got no value)\nfalse\tbad argument #1 to 'string.format' (string expected, got table)\nfalse\tbad argument #2 to 'string.format' (no value)\nfalse\tbad argument #3 to 'string.format' (no value)\nfalse\tbad argument #2 to 'string.format' (no value)\nfalse\tbad argument #2 to 'string.format' (number has no integer representation)\nfalse\tbad argument #2 to 'string.format' (number has no integer representation)\nfalse\tbad argument #2 to 'string.format' (number expected, got string)\nfalse\tbad argument #2 to 'string.format' (number expected, got boolean)\nfalse\tbad argument #2 to 'string.format' (value has no literal form)\nfalse\tbad argument #2 to 'string.format' (string contains zeros)\nfalse\tbad argument #2 to 'string.format' (string contains zeros)\nfalse\t'__tostring' must return a string\nfalse\tattempt to yield across a C-call boundary\n",
    );
}

#[test]
fn float_corpus() {
    check_strlib(
        r###"local formats = {"%a","%A","%.0a","%#.0a","%.1a","%.12a","%.13a","%.14a","%.99a","%+020.3a","%e","%.0e","%.99E","%#20.0e","%f","%.0f","%.99f","%+020.3f","%g","%.0g","%.1g","%.17g","%.99g","%#.1g","%#.17g","%#.99g","%-20G"}
local bits = 0x2545f4914f6cdd1d
local hash = 0
for i=1,300 do
 bits = bits ~ (bits << 13); bits = bits ~ (bits >> 7); bits = bits ~ (bits << 17)
 local n = string.unpack("d", string.pack("j", bits))
 for _,form in ipairs(formats) do
  local s=string.format(form,n)
  for j=1,#s do hash=(hash*131+s:byte(j))%2147483647 end
 end
end
print(hash)"###,
        "825180218\n",
    );
}

#[test]
fn recursive_tostring_stays_within_the_rust_stack_limit() {
    super::errors::on_small_stack(|| {
        check_strlib(
            r#"local t
t=setmetatable({}, {__tostring=function() return string.format("%s", t) end})
local ok,err=pcall(string.format, "%s", t)
print(ok, err:match("C stack overflow") ~= nil)"#,
            "false\ttrue\n",
        );
        check_strlib(
            r#"for _,form in ipairs{"%s", "%10s", "%q"} do
 debug.setmetatable(false, {__tostring=function() return string.format(form, false) end})
 local ok,err=pcall(string.format, form, false)
 debug.setmetatable(false, nil)
 print(ok, err:match("C stack overflow") ~= nil)
end"#,
            "false\ttrue\nfalse\ttrue\nfalse\ttrue\n",
        );
    });
}
