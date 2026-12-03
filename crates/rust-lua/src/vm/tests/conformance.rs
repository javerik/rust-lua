//! Excerpts of the Lua 5.5.1 test suite (#39, #8).
//!
//! Parts of `calls.lua`, `closure.lua`, `events.lua`, `errors.lua`,
//! `locals.lua`, `vararg.lua`, `goto.lua`, `constructs.lua`,
//! `coroutine.lua`, and the arithmetic parts of `math.lua` and
//! `strings.lua`, run like the standalone interpreter runs them
//! ([`check_cli`]), normally and with the collector running at every safe
//! point.
//!
//! Each excerpt uses only `print`, `assert`, `pcall`, `xpcall`, `error`,
//! the `coroutine` and `debug` libraries and the test `setmetatable`; `ccall` stands in for library functions that call
//! Lua without a continuation (`string.gsub`, `table.sort`), and the
//! expected output for those excerpts comes from `lua5.5` with `ccall`
//! defined through `string.gsub` on the first line. The
//! comment on each test names the lines it comes from and how they were
//! adapted: calls to library functions are removed or replaced by Lua
//! code, and checks with `string.find` print the message instead, so the
//! expected output compares it exactly. The expected output is what
//! `lua5.5 -` prints for the same source (see the `tests` module).

use super::errors::check_cli;

/// calls.lua:26-66, 93-116
#[test]
fn calls_methods_and_recursion() {
    check_cli(
        r###"do
  local res = 1
  local function fact (n)
    if n==0 then return res
    else return n*fact(n-1)
    end
  end
  assert(fact(5) == 120)
end

local a = {i = 10}
local self = 20
function a:x (x) return x+self.i end
function a.y (x) return x+self end

assert(a:x(1)+10 == a.y(1))

a.t = {i=-100}
a["t"].x = function (self, a,b) return self.i+a+b end

assert(a.t:x(2,3) == -95)

do
  local a = {x=0}
  function a:add (x) self.x, a.y = self.x+x, 20; return self end
  assert(a:add(10):add(20):add(30).x == 60 and a.y == 20)
end

local a = {b={c={}}}

function a.b.c.f1 (x) return x+1 end
function a.b.c:f2 (x,y) self[x] = y end
assert(a.b.c.f1(4) == 5)
a.b.c:f2('k', 12); assert(a.b.c.k == 12)

print('+')

local function err_on_n (n)
  if n==0 then error(); exit(1);
  else err_on_n (n-1); exit(1);
  end
end

do
  local function dummy (n)
    if n > 0 then
      assert(not pcall(err_on_n, n))
      dummy(n-1)
    end
  end

  dummy(10)
end

function deep (n)
  if n>0 then deep(n-1) end
end
deep(10)
deep(180)
print('OK')"###,
        "+\nOK\n",
        None,
    );
}

/// calls.lua:119-159
#[test]
fn calls_tail_calls() {
    check_cli(
        r###"function deep (n) if n>0 then return deep(n-1) else return 101 end end
assert(deep(30000) == 101)
a = {}
function a:deep (n) if n>0 then return self:deep(n-1) else return 101 end end
assert(a:deep(30000) == 101)

do   -- tail calls x varargs
  local function foo (x, ...) local a = {...}; return x, a[1], a[2] end

  local function foo1 (x) return foo(10, x, x + 1) end

  local a, b, c = foo1(-2)
  assert(a == 10 and b == -2 and c == -1)

  -- tail calls x metamethods
  local t = setmetatable({}, {__call = foo})
  local function foo2 (x) return t(10, x) end
  a, b, c = foo2(100)
  assert(a == t and b == 10 and c == 100)

  a, b = (function () return foo() end)()
  assert(a == nil and b == nil)

  local X, Y, A
  local function foo (x, y, ...) X = x; Y = y; A = {...} end
  local function foo1 (...) return foo(...) end

  local a, b, c = foo1()
  assert(X == nil and Y == nil and #A == 0)

  a, b, c = foo1(10)
  assert(X == 10 and Y == nil and #A == 0)

  a, b, c = foo1(10, 20)
  assert(X == 10 and Y == 20 and #A == 0)

  a, b, c = foo1(10, 20, 30)
  assert(X == 10 and Y == 20 and #A == 1 and A[1] == 30)
end
print('OK')"###,
        "OK\n",
        None,
    );
}

/// calls.lua:162-169
#[test]
fn calls_c_stack_overflow_in_handler() {
    check_cli(
        r###"do   -- C-stack overflow while handling C-stack overflow
  local function loop ()
    assert(pcall(loop))
  end

  local err, msg = xpcall(loop, loop)
  print(err, msg)
end"###,
        "false\terror in error handling\n",
        None,
    );
}

/// calls.lua:173-238 (no coroutine.wrap, table.pack or debug.getinfo)
#[test]
fn calls_call_chains() {
    check_cli(
        r###"do   -- tail calls x chain of __call
  local n = 10000   -- depth

  local function foo ()
    if n == 0 then return 1023
    else n = n - 1; return foo()
    end
  end

  -- build a chain of __call metamethods ending in function 'foo'
  for i = 1, 15 do
    foo = setmetatable({}, {__call = foo})
  end

  assert((function() return foo() end)() == 1023)
end

do
  local N = 15
  local u = function (...) return {...} end
  for i = 1, N do
    u = setmetatable({i}, {__call = u})
  end

  local Res = u("a", "b", "c")

  assert(#Res == N + 3)
  for i = 1, N do
    assert(Res[i][1] == i)
  end
  assert(Res[N + 1] == "a" and Res[N + 2] == "b" and Res[N + 3] == "c")
end

do    -- testing chains too long
  local a = {}
  for i = 1, 16 do    -- one too many
    a = setmetatable({}, {__call = a})
  end
  print(pcall(a))

  setmetatable(a, {__call = a})   -- infinite chain
  print(pcall(a))

  -- again, with a tail call
  print(pcall(function () return a() end))
end"###,
        "false\t'__call' chain too long\nfalse\t'__call' chain too long\nfalse\tstdin:45: '__call' chain too long\n",
        None,
    );
}

/// calls.lua:240-300
#[test]
fn calls_closures() {
    check_cli(
        r###"a = nil
(function (x) a=x end)(23)
assert(a == 23 and (function (x) return x*2 end)(20) == 40)

-- fixed-point operator
local Z = function (le)
      local function a (f)
        return le(function (x) return f(f)(x) end)
      end
      return a(a)
    end

-- non-recursive factorial
local F = function (f)
      return function (n)
               if n == 0 then return 1
               else return n*f(n-1) end
             end
    end

local fat = Z(F)

assert(fat(0) == 1 and fat(4) == 24 and Z(F)(5)==5*Z(F)(4))

local function g (z)
  local function f (a,b,c,d)
    return function (x,y) return a+b+c+d+a+x+y+z end
  end
  return f(z,z+1,z+2,z+3)
end

local f = g(10)
assert(f(9, 16) == 10+11+12+13+10+9+16+10)

print(fat(20), Z(F)(10))"###,
        "2432902008176640000\t3628800\n",
        None,
    );
}

/// closure.lua:54-109 (no _ENV arithmetic or math.sin)
#[test]
fn closure_loops() {
    check_cli(
        r###"a = {}

for i = 1, 5 do  a[i] = function (x) return i + x end  end
assert(a[3] ~= a[4] and a[4] ~= a[5])

do
  local a = function (x)  return x  end
  local function f()
    return a
  end
  assert(f() == f())
end

-- testing closures with 'for' control variable
a = {}
for i=1,10 do
  a[i] = function () return i end
  if i == 3 then break end
end
assert(a[4] == undef)
assert(a[2]() == 2)
assert(a[3]() == 3)

a = {}
local t = {"a", "b"}
for i = 1, #t do
  local k = t[i]
  a[i] = {set = function(x) k=x end,
          get = function () return i, k end}
  if i == 2 then break end
end
a[1].set(10)
local r,s = a[2].get()
assert(r == 2 and s == 'b')
r,s = a[1].get()
assert(r == 1 and s == 10)
a[2].set('a')
r,s = a[2].get()
assert(r == 2 and s == "a")

-- testing closures with 'for' control variable x break
local f
for i=1,3 do
  f = function () return i end
  break
end
assert(f() == 1)

for k = 1, #t do
  local v = t[k]
  f = function () return k, v end
  break
end
assert(({f()})[1] == 1)
assert(({f()})[2] == "a")
print('OK')"###,
        "OK\n",
        None,
    );
}

/// closure.lua:112-160
#[test]
fn closure_break_return_errors() {
    check_cli(
        r###"local b
function f(x)
  local first = 1
  while 1 do
    if x == 3 and not first then return end
    local a = 'xuxu'
    b = function (op, y)
          if op == 'set' then
            a = x+y
          else
            return a
          end
        end
    if x == 1 then do break end
    elseif x == 2 then return
    else if x ~= 3 then error() end
    end
    first = nil
  end
end

for i=1,3 do
  f(i)
  assert(b('get') == 'xuxu')
  b('set', 10); assert(b('get') == 10+i)
  b = nil
end

pcall(f, 4);
assert(b('get') == 'xuxu')
b('set', 10); assert(b('get') == 14)


local y, w
-- testing multi-level closure
function f(x)
  return function (y)
    return function (z) return w+x+y+z end
  end
end

y = f(10)
w = 1.345
assert(y(20)(30) == 60+w)
print(y(20)(30))"###,
        "61.345\n",
        None,
    );
}

/// closure.lua:163-235 (math.sin(0) replaced by 0)
#[test]
fn closure_break_repeat_if() {
    check_cli(
        r###"do
  local X, Y
  local a = 0

  while a do
    local b = 10
    X = function () return b end   -- closure with upvalue
    if a then break end
  end

  do
    local b = 20
    Y = function () return b end   -- closure with upvalue
  end

  -- upvalues must be different
  assert(X() == 10 and Y() == 20)
end


-- testing closures x repeat-until

local a = {}
local i = 1
repeat
  local x = i
  a[i] = function () i = x+1; return x end
until i > 10 or a[i]() ~= x
assert(i == 11 and a[1]() == 1 and a[3]() == 3 and i == 4)


-- testing closures created in 'then' and 'else' parts of 'if's
a = {}
for i = 1, 10 do
  if i % 3 == 0 then
    local y = 0
    a[i] = function (x) local t = y; y = x; return t end
  elseif i % 3 == 1 then
    goto L1
    error'not here'
  ::L1::
    local y = 1
    a[i] = function (x) local t = y; y = x; return t end
  elseif i % 3 == 2 then
    local t
    goto l4
    ::l4a:: a[i] = t; goto l4b
    error("should never be here!")
    ::l4::
    local y = 2
    t = function (x) local t = y; y = x; return t end
    goto l4a
    error("should never be here!")
    ::l4b::
  end
end

for i = 1, 10 do
  assert(a[i](i * 10) == i % 3 and a[i]() == i * 10)
end

print'+'


-- test for correctly closing upvalues in tail calls of vararg functions
local function t ()
  local function c(a,b) assert(a=="test" and b=="OK") end
  local function v(f, ...) c("test", f() ~= 1 and "FAILED" or "OK") end
  local x = 1
  return v(function() return x end)
end
t()
print('OK')"###,
        "+\nOK\n",
        None,
    );
}

/// events.lua:41-105 (rawget/rawset replaced by plain tables)
#[test]
fn events_index_newindex() {
    check_cli(
        r###"local t = {}
local a = setmetatable({10,20,30; x="10", y="20"}, t)

function f (t, i, e)
  assert(not e)
  local p = t.parent
  return (p and p[i]+3), "dummy return"
end

t.__index = f

a.parent = {z=25, x=12, [4] = 24}
assert(a[1] == 10 and a.z == 28 and a[4] == 27 and a.x == "10")

do    -- bug in Lua 5.3.2
  local mt = {}
  mt.__newindex = mt
  local t = setmetatable({}, mt)
  t[1] = 10     -- will segfault on some machines
  assert(mt[1] == 10)
end

local c = {}
a = setmetatable({}, t)
t.__newindex = c
t.__index = c
a[1] = 10; a[2] = 20; a[3] = 90;
for i = 4, 20 do a[i] = i * 10 end
assert(a[1] == 10 and a[2] == 20 and a[3] == 90)
for i = 4, 20 do assert(a[i] == i * 10) end

do
  local a;
  a = setmetatable({}, {__index = setmetatable({},
                     {__index = setmetatable({},
                     {__index = function (_,n) return a[n-3]+4, "lixo" end})})})
  a[0] = 20
  for i=0,10 do
    assert(a[i*3] == 20 + i*4)
  end
end

do  -- newindex
  local foi
  local store = {}
  local a = {}
  for i=1,10 do a[i] = 0; a['a'..i] = 0; end
  setmetatable(a, {__newindex = function (t,k,v) foi=true; store[k] = v end})
  foi = false; a[1]=0; assert(not foi)
  foi = false; a['a1']=0; assert(not foi)
  foi = false; a['a11']=0; assert(foi and store.a11 == 0)
  foi = false; a[11]=0; assert(foi)
  foi = false; a[1]=undef; assert(not foi)
  a[1] = undef
  foi = false; a[1]=nil; assert(foi)
end
print('OK')"###,
        "OK\n",
        None,
    );
}

/// events.lua:108-189 (checkcap prints instead of math.type)
#[test]
fn events_arith_metamethods() {
    check_cli(
        r###"local t = {}
local a = setmetatable({}, t)
function f (t, ...) return t, {...} end
t.__call = f

do
  local x,y = a('a', 1)
  assert(x==a and y[1]=='a' and y[2]==1 and y[3]==undef)
  x,y = a()
  assert(x==a and y[1]==undef)
end

local b = setmetatable({}, t)
setmetatable(b,t)

function f(op)
  return function (...) cap = {[0] = op, ...} ; return (...) end
end
t.__add = f("add")
t.__sub = f("sub")
t.__mul = f("mul")
t.__div = f("div")
t.__idiv = f("idiv")
t.__mod = f("mod")
t.__unm = f("unm")
t.__pow = f("pow")
t.__len = f("len")
t.__band = f("band")
t.__bor = f("bor")
t.__bxor = f("bxor")
t.__shl = f("shl")
t.__shr = f("shr")
t.__bnot = f("bnot")
t.__lt = f("lt")
t.__le = f("le")

local function checkcap (t)
  assert(#cap + 1 == #t)
  for i = 1, #t do
    assert(cap[i - 1] == t[i])
  end
  local o1, o2 = cap[1], cap[2]
  if o1 == a or o1 == b then o1 = "obj" end
  if o2 == a or o2 == b then o2 = "obj" end
  print(cap[0], o1, o2)
end

assert(b+5 == b); checkcap{"add", b, 5}
assert(5.2 + b == 5.2); checkcap{"add", 5.2, b}
assert(b+'5' == b); checkcap{"add", b, '5'}
assert(5+b == 5); checkcap{"add", 5, b}
assert('5'+b == '5'); checkcap{"add", '5', b}
b=b-3; checkcap{"sub", b, 3}
assert(5-a == 5); checkcap{"sub", 5, a}
assert('5'-a == '5'); checkcap{"sub", '5', a}
assert(a*a == a); checkcap{"mul", a, a}
assert(a/0 == a); checkcap{"div", a, 0}
assert(a/0.0 == a); checkcap{"div", a, 0.0}
assert(a%2 == a); checkcap{"mod", a, 2}
assert(a // (1/0) == a); checkcap{"idiv", a, 1/0}
;(function () assert(a & "hi" == a) end)(); checkcap{"band", a, "hi"}
;(function () assert(10 & a  == 10) end)(); checkcap{"band", 10, a}
;(function () assert(a | 10  == a) end)(); checkcap{"bor", a, 10}
assert(a | "hi" == a); checkcap{"bor", a, "hi"}
assert("hi" ~ a == "hi"); checkcap{"bxor", "hi", a}
;(function () assert(10 ~ a == 10) end)(); checkcap{"bxor", 10, a}
assert(-a == a); checkcap{"unm", a, a}
assert(a^4.0 == a); checkcap{"pow", a, 4.0}
assert(a^'4' == a); checkcap{"pow", a, '4'}
assert(4^a == 4); checkcap{"pow", 4, a}
assert('4'^a == '4'); checkcap{"pow", '4', a}
assert(#a == a); checkcap{"len", a, a}
assert(~a == a); checkcap{"bnot", a, a}
assert(a << 3 == a); checkcap{"shl", a, 3}
assert(1.5 >> a == 1.5); checkcap{"shr", 1.5, a}

-- for comparison operators, all results are true
assert(5.0 > a); checkcap{"lt", a, 5.0}
assert(a >= 10); checkcap{"le", 10, a}
assert(a <= -10.0); checkcap{"le", a, -10.0}
assert(a < -10); checkcap{"lt", a, -10}"###,
        "add\tobj\t5\nadd\t5.2\tobj\nadd\tobj\t5\nadd\t5\tobj\nadd\t5\tobj\nsub\tobj\t3\nsub\t5\tobj\nsub\t5\tobj\nmul\tobj\tobj\ndiv\tobj\t0\ndiv\tobj\t0.0\nmod\tobj\t2\nidiv\tobj\tinf\nband\tobj\thi\nband\t10\tobj\nbor\tobj\t10\nbor\tobj\thi\nbxor\thi\tobj\nbxor\t10\tobj\nunm\tobj\tobj\npow\tobj\t4.0\npow\tobj\t4\npow\t4\tobj\npow\t4\tobj\nlen\tobj\tobj\nbnot\tobj\tobj\nshl\tobj\t3\nshr\t1.5\tobj\nlt\tobj\t5.0\nle\t10\tobj\nle\tobj\t-10.0\nlt\tobj\t-10\n",
        None,
    );
}

/// events.lua:204-325 (type() and rawequal replaced; pairs replaced by numeric loops)
#[test]
fn events_comparisons() {
    check_cli(
        r###"t = {}
t.__lt = function (a,b,c)
  assert(c == nil)
  if a.x ~= nil then a = a.x end
  if b.x ~= nil then b = b.x end
 return a<b, "dummy"
end

t.__le = function (a,b,c)
  assert(c == nil)
  if a.x ~= nil then a = a.x end
  if b.x ~= nil then b = b.x end
 return a<=b, "dummy"
end

t.__eq = function (a,b,c)
  assert(c == nil)
  if a.x ~= nil then a = a.x end
  if b.x ~= nil then b = b.x end
 return a == b, "dummy"
end

local strmt = {__index = function () return nil end}

function Op(x) return setmetatable({x=x}, t) end

local function test (a, b, c)
  assert(not(Op(1)<Op(1)) and (Op(1)<Op(2)) and not(Op(2)<Op(1)))
  assert(not(Op('a')<Op('a')) and (Op('a')<Op('b')) and not(Op('b')<Op('a')))
  assert((Op(1)<=Op(1)) and (Op(1)<=Op(2)) and not(Op(2)<=Op(1)))
  assert((Op('a')<=Op('a')) and (Op('a')<=Op('b')) and not(Op('b')<=Op('a')))
  assert(not(Op(1)>Op(1)) and not(Op(1)>Op(2)) and (Op(2)>Op(1)))
  assert(not(Op('a')>Op('a')) and not(Op('a')>Op('b')) and (Op('b')>Op('a')))
  assert((Op(1)>=Op(1)) and not(Op(1)>=Op(2)) and (Op(2)>=Op(1)))
  assert((Op('a')>=Op('a')) and not(Op('a')>=Op('b')) and (Op('b')>=Op('a')))
  assert(Op(1) == Op(1) and Op(1) ~= Op(2))
  assert(Op('a') == Op('a') and Op('a') ~= Op('b'))
  assert(a == a and a ~= b)
  assert(Op(3) == c)
end

test(Op(1), Op(2), Op(3))

do  -- test nil as false
  local x = setmetatable({12}, {__eq= function (a,b)
    return a[1] == b[1] or nil
  end})
  assert(not (x == {20}))
  assert(x == {12})
end

-- test `partial order'
local N = 8

local function rawSet(x)
  local y = {}
  for i = 1, #x do y[x[i]] = 1 end
  return y
end

local function Set(x)
  return setmetatable(rawSet(x), t)
end

t.__lt = function (a,b)
  local extra = false
  for k = 1, N do
    if a[k] and not b[k] then return false end
    if b[k] and not a[k] then extra = true end
  end
  return extra
end

t.__le = function (a,b)
  for k = 1, N do
    if a[k] and not b[k] then return false end
  end
  return true
end

assert(Set{1,2,3} < Set{1,2,3,4})
assert(not(Set{1,2,3,4} < Set{1,2,3,4}))
assert((Set{1,2,3,4} <= Set{1,2,3,4}))
assert((Set{1,2,3,4} >= Set{1,2,3,4}))
assert(not (Set{1,3} <= Set{3,5}))
assert(not(Set{1,3} <= Set{3,5}))
assert(not(Set{1,3} >= Set{3,5}))

t.__eq = function (a,b)
  for k = 1, N do
    if (a[k] == nil) ~= (b[k] == nil) then return false end
  end
  return true
end

local s = Set{1,3,5}
assert(s == Set{3,5,1})
assert(Set{1,3,5,1} == rawSet{3,5,1})
assert(rawSet{1,3,5,1} == Set{3,5,1})
assert(Set{1,3,5} ~= Set{3,5,1,6})

-- '__eq' is not used for table accesses
t[Set{1,3,5}] = 1
assert(t[Set{1,3,5}] == undef)

do   -- test invalidating flags
  local mt = {__eq = true}
  local a = setmetatable({10}, mt)
  local b = setmetatable({10}, mt)
  mt.__eq = nil
  assert(a ~= b)   -- no metamethod
  mt.__eq = function (x,y) return x[1] == y[1] end
  assert(a == b)   -- must use metamethod now
end
print('OK')"###,
        "OK\n",
        None,
    );
}

/// events.lua:357-420 (adapted; the `__call` chain is new)
#[test]
fn events_concat_and_call() {
    check_cli(
        r###"local t = {}
local objs = {}   -- instead of type(x) == 'table'
local function new (val)
  local o = setmetatable({val=val}, t); objs[o] = true; return o
end
t.__concat = function (a,b,c)
  assert(c == nil)
  if objs[a] then a = a.val end
  if objs[b] then b = b.val end
  if A then return a..b
  else
    return new(a..b)
  end
end

c = new("c")
d = new("d")

A = true
assert(c..d == 'cd')
assert(0 .."a".."b"..c..d.."e".."f"..(5+3).."g" == "0abcdef8g")

A = false
assert((c..d..c..d).val == 'cdcd')
x = c..d
assert(x.val == 'cd')
x = 0 .."a".."b"..c..d.."e".."f".."g"
assert(x.val == "0abcdefg")

-- concat metamethod x numbers (bug in 5.1.1)
c = {}
local x
setmetatable(c, {__concat = function (a,b)
  if a == c then a = "obj" end
  if b == c then b = "obj" end
  x = a .. "|" .. b
  return c
end})
assert(c..5 == c and 5 .. c == c)
print(x)
assert(4 .. c .. 5 == c and 4 .. 5 .. 6 .. 7 .. c == c)
print(x)

-- __len and __index with a numeric chain
local t = setmetatable({1,2,3}, {__len = function () return 10 end})
assert(#t == 10)

local i
local tt = {
  __call = function (t, ...)
    i = i+1
    if t.f then return t.f(...)
    else return {...}
    end
  end
}

local a = setmetatable({}, tt)
local b = setmetatable({f=a}, tt)
local c = setmetatable({f=b}, tt)

i = 0
x = c(3,4,5)
assert(i == 3 and x[1] == 3 and x[3] == 5)
print(i, x[1], x[2], x[3])"###,
        "5|obj\n4|obj\n3\t3\t4\t5\n",
        None,
    );
}

/// events.lua, `__index`/`__newindex` (new cases in its style)
#[test]
fn events_index_chains() {
    check_cli(
        r###"-- a long __index chain of tables
local tt = {}
local obj = tt
for i = 1, 100 do
  obj = setmetatable({}, {__index = obj})
end
tt.x = "deep"
assert(obj.x == "deep")

-- __index chains too long
local loop = {}
setmetatable(loop, {__index = loop})
print(pcall(function () return loop.x end))
local loop2 = {}
setmetatable(loop2, {__newindex = loop2})
print(pcall(function () loop2.x = 1 end))

-- __index as functions see the original object
local mt = {}
mt.__index = function (t, k) return k .. "!" end
local p = setmetatable({}, mt)
local q = setmetatable({}, {__index = p})
print(q.a, q[1], p.b)

-- __newindex functions see the original key and value
local log = {}
local w = setmetatable({}, {__newindex = function (t, k, v) log[#log + 1] = k .. "=" .. v end})
w.a = 1; w[2] = "b"; w.a = 3
print(log[1], log[2], log[3])"###,
        "false\tstdin:13: '__index' chain too long; possible loop\nfalse\tstdin:16: '__newindex' chain too long; possible loop\na!\t1!\tb!\na=1\t2=b\ta=3\n",
        None,
    );
}

/// errors.lua:150-260, 364-366 (each `checkmessage` case in a protected function)
#[test]
fn errors_messages() {
    check_cli(
        r###"local function check (f) print(pcall(f)) end
check(function () a = {} + 1 end)
check(function () a = {} | 1 end)
check(function () a = {} < 1 end)
check(function () a = {} <= 1 end)
check(function () aaa=1; bbbb=2; aaa=(3)+bbbb(3) end)
check(function () aaa={}; do local aaa=1 end aaa:bbbb(3) end)
check(function () local a={}; a.bbbb(3) end)
check(function () aaa={13}; local bbbb=1; aaa[bbbb](3) end)
check(function () aaa=(1)..{} end)
check(function () local function foo (...t) return t.xx + 1 end; foo() end)
check(function () local a; a(13) end)
check(function () local a={}; return a.bbbb(3) end)
check(function () aaa={}; do local aaa=1 end; return aaa:bbbb(3) end)
check(function () aaa = #print end)
check(function () aaa = #3 end)
aaa = nil
check(function () aaa.bbb:ddd(9) end)
check(function () local aaa={bbb=1}; aaa.bbb:ddd(9) end)
check(function () local aaa={bbb={}}; aaa.bbb:ddd(9) end)
check(function () local a,b,c; (function () a = b+1.1 end)() end)
check(function () local a,b,cc; (function () a = cc[1] end)() end)
check(function () local a,b,cc; (function () a.x = 1 end)() end)
check(function () BB=1; local aaa={}; x=aaa+BB end)
check(function () aaa={}; x=3.3/aaa end)
check(function () aaa=2; BB=nil;x=aaa*BB end)
check(function () aaa={}; x=-aaa end)
check(function () aaa=1; local aaa,bbbb=2,3; aaa = (1) and bbbb(3) end)
check(function () aaa=1; local aaa,bbbb=2,3; aaa = bbbb(1) or aaa(3) end)
check(function () local a,b,c,f = 1,1,1; f((a and b) or c) end)
check(function () local a,b,c = 1,1,1; ((a and b) or c)() end)
check(function () print(print < 10) end)
check(function () print(print < print) end)
check(function () print('10' < 10) end)
check(function () print(10 < '23') end)
check(function () local a = 2.0^100; x = a << 2 end)
check(function () local a = 1 >> 2.0^100 end)
check(function () local a = 10.1 << 2.0^100 end)
check(function () local a = 2.0^100 & 1 end)
check(function () local a = 2.0^100 & 1e100 end)
check(function () local a = 2.0 | 1e40 end)
check(function () local a = 2e100 ~ 1 end)
check(function () return 6e40 & 7 end)
check(function () return 34 << 7e30 end)
check(function () return ~-3e40 end)
check(function () return ~-3.009 end)
check(function () return 3.009 & 1 end)
check(function () return 34 >> {} end)
check(function () aaa = 24 // 0 end)
check(function () aaa = 1 % 0 end)
check(function () local a = setmetatable({}, {__index = 10}).x end)
check(function () for i = {}, 10 do end end)
check(function () for i = 1, 'x', 10 do end end)
check(function () for i = 1, {}, 10 do end end)
check(function () for i = 1, {} do end end)
check(function () for i = 1, 10, print do end end)
check(function () for i = 1, 10, 0 do end end)
check(function () x = print .. "a" end)
check(function () x = "a" .. false end)
check(function () x = {} .. 2 end)"###,
        "false\tstdin:2: attempt to perform arithmetic on a table value\nfalse\tstdin:3: attempt to perform bitwise operation on a table value\nfalse\tstdin:4: attempt to compare table with number\nfalse\tstdin:5: attempt to compare table with number\nfalse\tstdin:6: attempt to call a number value (global 'bbbb')\nfalse\tstdin:7: attempt to call a nil value (method 'bbbb')\nfalse\tstdin:8: attempt to call a nil value (field 'bbbb')\nfalse\tstdin:9: attempt to call a number value (field '?')\nfalse\tstdin:10: attempt to concatenate a table value\nfalse\tstdin:11: attempt to perform arithmetic on a nil value (field 'xx')\nfalse\tstdin:12: attempt to call a nil value (local 'a')\nfalse\tstdin:13: attempt to call a nil value (field 'bbbb')\nfalse\tstdin:14: attempt to call a nil value (method 'bbbb')\nfalse\tstdin:15: attempt to get length of a function value (global 'print')\nfalse\tstdin:16: attempt to get length of a number value\nfalse\tstdin:18: attempt to index a nil value (global 'aaa')\nfalse\tstdin:19: attempt to index a number value (field 'bbb')\nfalse\tstdin:20: attempt to call a nil value (method 'ddd')\nfalse\tstdin:21: attempt to perform arithmetic on a nil value (upvalue 'b')\nfalse\tstdin:22: attempt to index a nil value (upvalue 'cc')\nfalse\tstdin:23: attempt to index a nil value (upvalue 'a')\nfalse\tstdin:24: attempt to perform arithmetic on a table value (local 'aaa')\nfalse\tstdin:25: attempt to perform arithmetic on a table value (global 'aaa')\nfalse\tstdin:26: attempt to perform arithmetic on a nil value (global 'BB')\nfalse\tstdin:27: attempt to perform arithmetic on a table value (global 'aaa')\nfalse\tstdin:28: attempt to call a number value (local 'bbbb')\nfalse\tstdin:29: attempt to call a number value (local 'bbbb')\nfalse\tstdin:30: attempt to call a nil value (local 'f')\nfalse\tstdin:31: attempt to call a number value\nfalse\tstdin:32: attempt to compare function with number\nfalse\tstdin:33: attempt to compare two function values\nfalse\tstdin:34: attempt to compare string with number\nfalse\tstdin:35: attempt to compare number with string\nfalse\tstdin:36: number (local 'a') has no integer representation\nfalse\tstdin:37: number has no integer representation\nfalse\tstdin:38: number has no integer representation\nfalse\tstdin:39: number has no integer representation\nfalse\tstdin:40: number has no integer representation\nfalse\tstdin:41: number has no integer representation\nfalse\tstdin:42: number has no integer representation\nfalse\tstdin:43: number has no integer representation\nfalse\tstdin:44: number has no integer representation\nfalse\tstdin:45: number has no integer representation\nfalse\tstdin:46: number has no integer representation\nfalse\tstdin:47: number has no integer representation\nfalse\tstdin:48: attempt to perform bitwise operation on a table value\nfalse\tstdin:49: attempt to divide by zero\nfalse\tstdin:50: attempt to perform 'n%0'\nfalse\tstdin:51: attempt to index a number value\nfalse\tstdin:52: bad 'for' initial value (number expected, got table)\nfalse\tstdin:53: bad 'for' limit (number expected, got string)\nfalse\tstdin:54: bad 'for' limit (number expected, got table)\nfalse\tstdin:55: bad 'for' limit (number expected, got table)\nfalse\tstdin:56: bad 'for' step (number expected, got function)\nfalse\tstdin:57: 'for' step is zero\nfalse\tstdin:58: attempt to concatenate a function value (global 'print')\nfalse\tstdin:59: attempt to concatenate a boolean value\nfalse\tstdin:60: attempt to concatenate a table value\n",
        None,
    );
}

/// errors.lua:320-360 (adapted)
#[test]
fn errors_field_and_call_names() {
    check_cli(
        r###"local function check (f, ...) print(pcall(f, ...)) end
-- tests for field accesses after RK limit
local t = {}
for i = 1, 1000 do
  t[i] = "aaa = x" .. i
end
check(function () local t = {}; aaa = t.bbb + 1 end)
check(function () local t = {}; t:bbb() end)

check(function ()
  aaa=9
  repeat until 3==3
  local x=7.0*1
  bbbb = aaa:sub(3)
end)

check(function ()
  local a,b,c
  a = (b or c)[1]
end)

local function g (x) return x + 1 end
check(g)
check(function () return g({}) end)   -- tail call
check(function () local tbl = {} tbl.f = g return tbl.f({}) end)"###,
        "false\tstdin:7: attempt to perform arithmetic on a nil value (field 'bbb')\nfalse\tstdin:8: attempt to call a nil value (method 'bbb')\nfalse\tstdin:14: attempt to index a number value (global 'aaa')\nfalse\tstdin:19: attempt to index a nil value\nfalse\tstdin:22: attempt to perform arithmetic on a nil value (local 'x')\nfalse\tstdin:22: attempt to perform arithmetic on a table value (local 'x')\nfalse\tstdin:22: attempt to perform arithmetic on a table value (local 'x')\n",
        None,
    );
}

/// errors.lua, `error` and `xpcall` (new cases in its style; `xpcall(error, error)` is from line 591)
#[test]
fn errors_error_and_xpcall() {
    check_cli(
        r###"-- error with levels
local function f (x) error(x) end
local function g (x) error(x, 2) end
local function h (x) error(x, 0) end
print(pcall(f, "msg"))
print(pcall(g, "msg"))
print(pcall(h, "msg"))
print(pcall(f, 42))
print(pcall(f, {}) == false)
print(pcall(error))
print(pcall(error, nil))
print(pcall(error, "x", 3))

-- error objects are passed untouched
local e = {}
local ok, m = pcall(error, e)
assert(not ok and m == e)

-- xpcall with message handlers
print(xpcall(f, function (m) return "handled: " .. m end, "oops"))
print(xpcall(function () return 1, 2, 3 end, print))
print(xpcall(function (...) return ... end, print, "a", nil, "c"))
local function err_in_handler () error("first") end
print(xpcall(err_in_handler, function (m) error("second") end))

-- error in error handling
local res, msg = xpcall(error, error)
print(res, msg)

-- the stack is usable after an error
local function loop (x, y, z) return 1 + loop(x, y, z) end
local ok, m = pcall(loop)
print(ok, m)
print(pcall(function () return 1 end))"###,
        "false\tstdin:2: msg\nfalse\tmsg\nfalse\tmsg\nfalse\t42\ntrue\nfalse\t<no error object>\nfalse\t<no error object>\nfalse\tx\nfalse\thandled: stdin:2: oops\ntrue\t1\t2\t3\ntrue\ta\tnil\tc\nfalse\terror in error handling\nfalse\terror in error handling\nfalse\tstdin:31: stack overflow\ntrue\t1\n",
        None,
    );
}

/// locals.lua:13-75 (no select or type)
#[test]
fn locals_scopes() {
    check_cli(
        r###"local function f(x) x = nil; return x end
assert(f(10) == nil)

local function f() local x; return x end
assert(f(10) == nil)

local function f(x) x = nil; local y; return x, y end
local a1, a2 = f(20)
assert(f(10) == nil and a2 == nil)

do
  local i = 10
  do local i = 100; assert(i==100) end
  do local i = 1000; assert(i==1000) end
  assert(i == 10)
  if i ~= 10 then
    local i = 20
  else
    local i = 30
    assert(i == 30)
  end
end

f = nil

local f
local x = 1

function f (a)
  local _1, _2, _3, _4, _5
  local _6, _7, _8, _9, _10
  local x = 3
  local b = a
  local c,d = a,b
  if (d == b) then
    local x = 'q'
    x = b
    assert(x == 2)
  else
    assert(nil)
  end
  assert(x == 3)
  local f = 10
end

local b=10
local a; repeat local b; a,b=1,2; assert(a+1==b); until a+b==3

assert(x == 1)

f(2)
print('OK')"###,
        "OK\n",
        None,
    );
}

/// locals.lua:150-220 (no debug.getupvalue or load)
#[test]
fn locals_environments() {
    check_cli(
        r###"assert(_ENV == _G or _G == nil)

do
local dummy
local _ENV = (function (...) return ... end)(_ENV, dummy)   -- {

do local _ENV = {assert=assert}; assert(true) end
local mt = {_G = _ENV}
local foo,x
A = false    -- "declare" A
do local _ENV = mt
  function foo (x)
    A = x
    do local _ENV =  _G; A = 1000 end
    return function (x) return A .. x end
  end
end
x = foo('hi'); assert(mt.A == 'hi' and A == 1000)
assert(x('*') == mt.A .. '*')

do local _ENV = {assert=assert, A=10};
  do local _ENV = {assert=assert, A=20};
    assert(A==20);x=A
  end
  assert(A==10 and x==20)
end
assert(x==20)

A = nil
end

do   print("testing local constants")
  X = 1   -- not a constant
  local a<const>, b, c<const> = 10, 20, 30
  b = a + c + b    -- 'b' is not constant
  assert(a == 10 and b == 60 and c == 30)
  print(a, b, c)
end"###,
        "testing local constants\n10\t60\t30\n",
        None,
    );
}

/// locals.lua:224-433 (no debug.getinfo, select or load)
#[test]
fn locals_tbc_basics() {
    check_cli(
        r###"local function stack(n) n = ((n == 0) or stack(n - 1)) end

local function func2close (f, x, y)
  local obj = setmetatable({}, {__close = f})
  if x then
    return x, obj, y
  else
    return obj
  end
end

do
  local a = {}
  do
    local b <close> = false   -- not to be closed
    local x <close> = setmetatable({"x"}, {__close = function (self)
                                                   a[#a + 1] = self[1] end})
    local w, y <close>, z = func2close(function (self, err)
                                assert(err == nil); a[#a + 1] = "y"
                              end, 10, 20)
    local c <close> = nil  -- not to be closed
    a[#a + 1] = "in"
    assert(w == 10 and z == 20)
  end
  a[#a + 1] = "out"
  assert(a[1] == "in" and a[2] == "y" and a[3] == "x" and a[4] == "out")
end

do
  local X = false

  local x, closescope = func2close(function (_, msg)
    stack(10);
    assert(msg == nil)
    X = true
  end, 100)
  assert(x == 100);  x = 101;   -- 'x' is not read-only

  -- closing functions do not corrupt returning values
  local function foo (x)
    local _ <close> = closescope
    return x, X, 23
  end

  local a, b, c = foo(1.5)
  assert(a == 1.5 and b == false and c == 23 and X == true)

  X = false
  foo = function (x)
    local _<close> = func2close(function (_, msg)
      assert(msg == nil)
    end)
    local  _<close> = closescope
    local y = 15
    return y
  end

  assert(foo() == 15 and X == true)

  X = false
  foo = function ()
    local x <close> = closescope
    return x
  end

  assert(foo() == closescope and X == true)

end

do  -- testing presence of second argument
  local function foo (howtoclose, obj, n)
    local ca   -- copy of 'a' visible inside its close metamethod
    do
      local a <close> = func2close(function (...t)
        assert(t.n == n and t[1] == ca and (t.n < 2 or t[2] == obj))
        ca = 15   -- final value to be returned if howtoclose=="scope"
      end)
      ca = a
      if howtoclose == "ret" then return obj  -- 'a' closed by return
      elseif howtoclose == "err" then error(obj)  -- 'a' closed by error
      end
    end   -- 'a' closed by end of scope
    return ca   -- ca now should be 15
  end
  -- with no errors, closing methods receive no extra argument
  assert(foo("scope", nil, 1) == 15)  -- close by end of scope
  assert(foo("ret", 32, 1) == 32)     -- close by return
  -- with errors, they do
  local st, msg = pcall(foo, "err", 23, 2)   -- close by error
  assert(not st and msg == 23)
end

do
  local flag = false
  local x = setmetatable({},
    {__close = function() assert(flag == false); flag = true end})
  local y <const> = nil
  local z <const> = nil
  do
      local a <close> = x
  end
  assert(flag)   -- 'x' must be closed here
end

do
  -- similar problem, but with implicit close in for loops
  local flag = false
  local x = setmetatable({},
    {__close = function () assert(flag == false); flag = true end})
  -- return an empty iterator, nil, nil, and 'x' to be closed
  local function a ()
    return (function () return nil end), nil, nil, x
  end
  local v <const> = 1
  local w <const> = 1
  local x <const> = 1
  local y <const> = 1
  local z <const> = 1
  for k in a() do
      a = k
  end    -- ending the loop must close 'x'
  assert(flag)   -- 'x' must be closed here
end

do
  -- calls cannot be tail in the scope of to-be-closed variables
  local X, Y
  local function foo ()
    local _ <close> = func2close(function () Y = 10 end)
    assert(X == true and Y == nil)    -- 'X' not closed yet
    return 1,2,3
  end

  local function bar ()
    local _ <close> = func2close(function () X = false end)
    X = true
    do
      return foo()    -- not a tail call!
    end
  end

  local a, b, c, d = bar()
  assert(a == 1 and b == 2 and c == 3 and X == false and Y == 10 and d == nil)
end

do
  local closed = false

  local function foo ()
    return function () return true end, 0, 0,
           func2close(function () closed = true end)
  end

  local function tail() return closed end

  local function foo1 ()
    for k in foo() do return tail() end
  end

  assert(foo1() == false)
  assert(closed == true)
end

do
  local closed = false

  local o1 = setmetatable({}, {__close=function() closed = true end})

  local function iter (s, c) return nil end

  local function test()
    for k, v in iter, {}, nil, o1 do
      local function f() return k end   -- create an upvalue
      break
    end
    assert(closed)
  end

  test()
end
print('OK')"###,
        "OK\n",
        None,
    );
}

/// locals.lua:436-580 (adapted, no string.find)
#[test]
fn locals_tbc_errors() {
    check_cli(
        r###"local function func2close (f, x, y)
  local obj = setmetatable({}, {__close = f})
  if x then
    return x, obj, y
  else
    return obj
  end
end

-- original error is in __close
local function foo ()

  local x <close> =
    func2close(function (self, msg)
      print("x", msg)
      error(4)
    end)

  local x1 <close> =
    func2close(function (self, msg)
      print("x1", msg)
      error(1)
    end)

  local gc <close> = func2close(function () end)

  local y <close> =
    func2close(function (self, msg)
      print("y", msg)
      error(2)
    end)

  local z <close> =
    func2close(function (self, msg)
      print("z", msg)
      error(3)
    end)

  error(5)
end

print(pcall(foo))

-- error leaving a block
local function foo (...)
  do
    local x1 <close> =
      func2close(function (self, msg)
        print("x1", msg)
        error("Y")
      end)

    local x123 <close> =
      func2close(function (_, msg)
        print("x123", msg)
        error("X")
      end)
  end
  os.exit(false)    -- should not run
end

print(pcall(foo))

-- error in toclose in vararg function
local function foo (...)
  local x123 <close> = func2close(function () error("@x123") end)
end

print(pcall(foo))

-- errors due to non-closable values
local function foo ()
  local x <close> = {}
  os.exit(false)    -- should not run
end
print(pcall(foo))

local function foo ()
  local mt = {__close = print}
  local xyz <close> = setmetatable({}, mt)
  mt.__close = nil   -- remove metamethod
end
print(pcall(foo))

local function foo ()
  local a1 <close> = func2close(function (_, msg)
    print("a1", msg)
    error("@x")
  end)
  local a2 <close> = 10
end
print(pcall(foo))"###,
        "z\t5\ny\t3\nx1\t2\nx\t1\nfalse\t4\nx123\tnil\nx1\tstdin:56: X\nfalse\tstdin:50: Y\nfalse\tstdin:66: @x123\nfalse\tstdin:73: variable 'x' got a non-closable value\nfalse\tstdin:82: attempt to call a nil value (metamethod 'close')\na1\tstdin:90: variable 'a2' got a non-closable value\nfalse\tstdin:88: @x\n",
        None,
    );
}

/// vararg.lua:6-77 (no select, table.unpack, next or math.max)
#[test]
fn vararg_basics() {
    check_cli(
        r###"local function f (a, ...t)
  local x = {n = t.n, ...}
  for i = 1, x.n do
    assert(a[i] == x[i] and x[i] == t[i])
  end
  return x.n
end

local function c12 (...)
  local x = {...}; x.n = #x
  local res = (x.n==2 and x[1] == 1 and x[2] == 2)
  if res then res = 55 end
  return res, 2
end

local function vararg (... t) return t end

local function unpack (t, i, n)
  i = i or 1
  n = n or t.n or #t
  if i <= n then return t[i], unpack(t, i + 1, n) end
end

local call = function (f, args) return f(unpack(args, 1, args.n)) end

assert(f() == 0)
assert(f({1,2,3}, 1, 2, 3) == 3)
assert(f({"alo", nil, 45, f, nil}, "alo", nil, 45, f, nil) == 5)

assert(vararg().n == 0)
assert(vararg(nil, nil).n == 2)

assert(c12(1,2)==55)
local a,b = assert(call(c12, {1,2}))
assert(a == 55 and b == 2)
a = call(c12, {1,2;n=2})
assert(a == 55 and b == 2)
a = call(c12, {1,2;n=1})
assert(not a)
assert(c12(1,2,3) == false)
a = vararg(call(call, {c12, {1,2}}))
assert(a.n == 2 and a[1] == 55 and a[2] == 2)
a = call(print, {'+'})
assert(a == nil)

local t = {1, 10}
function t:f (...) local arg = {...}; return self[...]+#arg end
assert(t:f(1,4) == 3 and t:f(2) == 11)
print('+')

local lim = 20
local i, a = 1, {}
while i <= lim do a[i] = i+0.3; i=i+1 end

function f(a, b, c, d, ...)
  local more = {...}
  assert(a == 1.3 and more[1] == 5.3 and
         more[lim-4] == lim+0.3 and not more[lim-3])
end

local function g (a,b,c)
  assert(a == 1.3 and b == 2.3 and c == 3.3)
end

call(f, a)
call(g, a)
print('OK')"###,
        "+\n+\nOK\n",
        None,
    );
}

/// vararg.lua:80-134, 164-197, 220-257 (adapted)
#[test]
fn vararg_new_style() {
    check_cli(
        r###"local function oneless (a, ...) return ... end

function f (n, a, ...)
  local b
  if n == 0 then
    local b, c, d = ...
    return a, b, c, d, oneless(oneless(oneless(...)))
  else
    n, b, a = n-1, ..., a
    assert(b == ...)
    return f(n, a, ...)
  end
end

a,b,c,d,e = assert(f(10,5,4,3,2,1))
assert(a==5 and b==4 and c==3 and d==2 and e==1)

a,b,c,d,e = f(4)
assert(a==nil and b==nil and c==nil and d==nil and e==nil)

do  -- vararg expressions using the vararg table
  local function aux (a, v, ...t)
    for k = 1, 30 do if v[k] ~= nil then t[k] = v[k] end end
    if v.n then t.n = v.n end
    return ...
  end

  local function pack (...t) return t end

  local t = pack(aux(10, {11, [5] = 24}, 1, 2, 3, nil, 4))
  assert(t.n == 5 and t[1] == 11 and t[2] == 2 and t[3] == 3
                  and t[4] == nil and t[5] == 24)

  local t = pack(aux(nil, {1, [20] = "a", [30] = "b", n = 30}))
  assert(t.n == 30 and t[1] == 1 and t[20] == "a" and t[30] == "b")

  local a, b, c, d = aux(nil, {}, 10, 20, 30)
  assert(a == 10 and b == 20 and c == 30 and d == nil)

  local function aux (a, b, n, ...t) t.n = n; return b, ... end
  local t = pack(aux(10, 1, 10000))
  assert(t.n == 10001 and t[1] == 1 and #t == 1)

  print(pcall(aux, 1, 1, -1))
  print(pcall(aux, 1, 1, 1.0))
  print(pcall(aux, 1, 1, 0x7fffffffffffffff))
end

-- bug in 5.2.2
function f(p1, p2, p3, p4, p5, p6, p7, p8, p9, p10,
p11, p12, p13, p14, p15, p16, p17, p18, p19, p20,
p21, p22, p23, p24, p25, p26, p27, p28, p29, p30,
p31, p32, p33, p34, p35, p36, p37, p38, p39, p40,
p41, p42, p43, p44, p45, p46, p48, p49, p50, ...)
  local a1,a2,a3,a4,a5,a6,a7
  local a8,a9,a10,a11,a12,a13,a14
end

-- assertion fail here
f()

-- missing arguments in tail call
do
  local function f(a,b,c) return c, b end
  local function g() return f(1,2) end
  local a, b = g()
  assert(a == nil and b == 2)
end

do  -- vararg parameter used in nested functions
  local function foo (...tab1)
    return function (...tab2)
      return {tab1, tab2}
    end
  end
  local f = foo(10, 20, 30)
  local t = f("a", "b")
  assert(t[1].n == 3 and t[1][1] == 10)
  assert(t[2].n == 2 and t[2][1] == "a")
end

do  -- _ENV as vararg parameter
  local function aux (..._ENV)
    global a; a = 10
    return a
  end
  assert(aux() == 10)

  local function aux (... _ENV)
    global a = 10
    return a
  end
  assert(aux() == 10)
end

do   -- access to vararg parameter
  local function notab (keys, t, ...v)
    for i = 1, #keys do
      local k = keys[i]
      assert(t[k] == v[k])
    end
    assert(t.n == v.n)
    return ...
  end

  local t = {n = 3, 10, 20, 30}
  local keys = {-1, 0, 1, t.n, t.n + 1, 1.0, 1.1, "n", print, "k", "1"}
  notab(keys, t, 10, 20, 30)

  -- writing to the vararg table
  local function foo (...t)
    t[1] = t[1] + 10
    return t[1]
  end
  assert(foo(10, 30) == 20)
end
print('OK')"###,
        "false\tstdin:40: vararg table has no proper 'n'\nfalse\tstdin:40: vararg table has no proper 'n'\nfalse\tstdin:40: vararg table has no proper 'n'\nOK\n",
        None,
    );
}

/// goto.lua:81-161
#[test]
fn goto_basics() {
    check_cli(
        r###"x = 13
do
  goto l1
  local a = 23
  x = a
  ::l1::;
end

while true do
  goto l4
  goto l1  -- ok to jump over local dec. to end of block
  goto l1  -- multiple uses of same label
  local x = 45
  ::l1:: ;;;
end
::l4:: assert(x == 13)

if print then
  goto l1   -- ok to jump over local dec. to end of block
  error("should not be here")
  goto l2   -- ok to jump over local dec. to end of block
  local x
  ::l1:: ; ::l2:: ;;
else end

-- to repeat a label in a different function is OK
local function foo ()
  local a = {}
  goto l3
  ::l1:: a[#a + 1] = 1; goto l2;
  ::l2:: a[#a + 1] = 2; goto l5;
  ::l3::
  ::l3a:: a[#a + 1] = 3; goto l1;
  ::l4:: a[#a + 1] = 4; goto l6;
  ::l5:: a[#a + 1] = 5; goto l4;
  ::l6:: assert(a[1] == 3 and a[2] == 1 and a[3] == 2 and
              a[4] == 5 and a[5] == 4)
  if not a[6] then a[6] = true; goto l3a end   -- do it twice
end

::l6:: foo()

do   -- bug in 5.2 -> 5.3.2
  local x
  ::L1::
  local y             -- cannot join this SETNIL with previous one
  assert(y == nil)
  y = true
  if x == nil then
    x = 1
    goto L1
  else
    x = x + 1
  end
  assert(x == 2 and y == true)
end

-- bug in 5.3
do
  local first = true
  local a = false
  if true then
    goto LBL
    ::loop::
    a = true
    ::LBL::
    if first then
      first = false
      goto loop
    end
  end
  assert(a)
end

do   -- compiling infinite loops
  goto escape   -- do not run the infinite loops
  ::a:: goto a
  ::b:: goto c
  ::c:: goto b
end
::escape::
print('OK')"###,
        "OK\n",
        None,
    );
}

/// goto.lua:164-289 (upvalue identity checked through assignments instead of debug.upvalueid)
#[test]
fn goto_upvalues_and_tbc() {
    check_cli(
        r###"local function foo ()
  local t = {}
  do
  local i = 1
  local a, b, c, d
  t[1] = function () return a, b, c, d end
  ::l1::
  local b
  do
    local c
    t[#t + 1] = function () return a, b, c, d end    -- t[2], t[4], t[6]
    if i > 2 then goto l2 end
    do
      local d
      t[#t + 1] = function () return a, b, c, d end   -- t[3], t[5]
      i = i + 1
      local a
      goto l1
    end
  end
  end
  ::l2:: return t
end

local a = foo()
assert(#a == 6)
for i = 1, 6 do print(i, a[i]()) end

local function testG (a)
  if a == 1 then
    goto l1
    error("should never be here!")
  elseif a == 2 then goto l2
  elseif a == 3 then goto l3
  elseif a == 4 then
    goto l1  -- go to inside the block
    error("should never be here!")
    ::l1:: a = a + 1   -- must go to 'if' end
  else
    goto l4
    ::l4a:: a = a * 2; goto l4b
    error("should never be here!")
    ::l4:: goto l4a
    error("should never be here!")
    ::l4b::
  end
  do return a end
  ::l2:: do return "2" end
  ::l3:: do return "3" end
  ::l1:: return "1"
end

assert(testG(1) == "1")
assert(testG(2) == "2")
assert(testG(3) == "3")
assert(testG(4) == 5)
assert(testG(5) == 10)

do   -- test goto's around to-be-closed variable

  global *

  -- set 'var' and return an object that will reset 'var' when
  -- it goes out of scope
  local function newobj (var)
    _ENV[var] = true
    return setmetatable({}, {__close = function ()
      _ENV[var] = nil
    end})
  end

  goto L1

  ::L4:: assert(not varX); goto L5   -- varX dead here

  ::L1::
  local varX <close> = newobj("X")
  assert(varX); goto L2   -- varX alive here

  ::L3::
  assert(varX); goto L4   -- varX alive here

  ::L2:: assert(varX); goto L3  -- varX alive here

  ::L5::   -- return
end
print('OK')"###,
        "1\tnil\tnil\tnil\tnil\n2\tnil\tnil\tnil\tnil\n3\tnil\tnil\tnil\tnil\n4\tnil\tnil\tnil\tnil\n5\tnil\tnil\tnil\tnil\n6\tnil\tnil\tnil\tnil\nOK\n",
        None,
    );
}

/// constructs.lua:13-60, 100-238 (no tonumber, type or math.sin)
#[test]
fn constructs_priorities() {
    check_cli(
        r###"local a
do ;;; end
; do ; a = 3; assert(a == 3) end;
;

-- invalid operations should not raise errors when not executed
if false then a = 3 // 0; a = 0 % 0 end

assert(2^3^2 == 2^(3^2));
assert(2^3*4 == (2^3)*4);
assert(2.0^-2 == 1/4 and -2^- -2 == - - -4);
assert(not nil and 2 and not(2>3 or 3<2));
assert(-3-1-5 == 0+0-9);
assert(-2^2 == -4 and (-2)^2 == 4 and 2*2-3-1 == 0);
assert(-3%5 == 2 and -3+5 == 2)
assert(2*1+3/3 == 3 and 1+2 .. 3*1 == "33");
assert(not(2+1 > 3*1) and "a".."b" > "a");

assert(0xF0 | 0xCC ~ 0xAA & 0xFD == 0xF4)
assert(0xFD & 0xAA ~ 0xCC | 0xF0 == 0xF4)
assert(0xF0 & 0x0F + 1 == 0x10)

assert(3^4//2^3//5 == 2)

assert(-3+4*5//2^3^2//9+4%10/3 == (-3)+(((4*5)//(2^(3^2)))//9)+((4%10)/3))

assert(not ((true or false) and nil))
assert(      true or false  and nil)

-- old bug
assert((((1 or false) and true) or false) == true)
assert((((nil and true) or false) and true) == false)

local a,b = 1,nil;
assert(-(1 or 2) == -1 and (1 and 2)+(-1.25 or -4) == 0.75);
local x = ((b or a)+1 == 2 and (10 or a)+1 == 11); assert(x);
x = (((2<3) or 1) == true and (2<3 and 4) == 4); assert(x);

local x, y = 1, 2;
assert((x>y) and x or y == 2);
x,y=2,1;
assert((x>y) and x or y == 2);

-- silly loops
repeat until 1; repeat until true;
while false do end; while nil do end;

do  -- test old bug (first name could not be an `upvalue')
 local a; local function f(x) x={a=1}; x={x=1}; x={G=1} end
end

local tbl = {x=1}
local function f (i)
  if i == 'alo' or i == 'xixi' or i == 'aloxixi' or i == tbl then return i,'jojo'; end;
  if i > 0 then return i, f(i-1); end;
end

x = {f(3), f(5), f(10);};
assert(x[1] == 3 and x[2] == 5 and x[3] == 10 and x[4] == 9 and x[12] == 1);
assert(x[nil] == nil)
x = {f'alo', f'xixi', nil};
assert(x[1] == 'alo' and x[2] == 'xixi' and x[3] == nil);
x = {f'alo'..'xixi'};
assert(x[1] == 'aloxixi')
x = {f(tbl)}
assert(x[2] == 'jojo' and x[1].x == 1)

local f = function (i)
  if i < 10 then return 'a';
  elseif i < 20 then return 'b';
  elseif i < 30 then return 'c';
  end;
end

assert(f(3) == 'a' and f(12) == 'b' and f(26) == 'c' and f(100) == nil)

for i=1,1000 do break; end;
local n=100;
local i=3;
local t = {};
local a=nil
while not a do
  a=0; for i=1,n do for i=i,1,-1 do a=a+1; t[i]=1; end; end;
end
assert(a == n*(n+1)/2 and i==3);
assert(t[1] and t[n] and not t[0] and not t[n+1])

function f(b)
  local x = 1;
  repeat
    local a;
    if b==1 then local b=1; x=10; break
    elseif b==2 then x=20; break;
    elseif b==3 then x=30;
    else local a,b,c,d=0; x=x+1;
    end
  until x>=12;
  return x;
end;

assert(f(1) == 10 and f(2) == 20 and f(3) == 30 and f(4)==12)

local f = function (i)
  if i < 10 then return 'a'
  elseif i < 20 then return 'b'
  elseif i < 30 then return 'c'
  else return 8
  end
end

assert(f(3) == 'a' and f(12) == 'b' and f(26) == 'c' and f(100) == 8)

local a, b = nil, 23
x = {f(100)*2+3 or a, a or b+2}
assert(x[1] == 19 and x[2] == 25)
x = {f=2+3 or a, a = b+2}
assert(x.f == 5 and x.a == 25)

a={y=1}
x = {a.y}
assert(x[1] == 1)

local function f (i)
  while 1 do
    if i>0 then i=i-1;
    else return; end;
  end;
end;

local function g(i)
  while 1 do
    if i>0 then i=i-1
    else return end
  end
end

f(10); g(10);

do
  function f () return 1,2,3; end
  local a, b, c = f();
  assert(a==1 and b==2 and c==3)
  a, b, c = (f());
  assert(a==1 and b==nil and c==nil)
end

local a,b = 3 and f();
assert(a==1 and b==nil)

function g() f(); return; end;
assert(g() == nil)
function g() return nil or f() end
a,b = g()
assert(a==1 and b==nil)

print'+';"###,
        "+\n",
        None,
    );
}

/// constructs.lua:263-300 (no load or string.gsub)
#[test]
fn constructs_conditions() {
    check_cli(
        r###"f = function ( a , b , c , d , e )
  local x = a >= b or c or ( d and e ) or nil
  return x
end
a = { a = 1 , b = 2 >= 1 , } or { 1 };
assert(a.a == 1 and a.b)

function g (a,b,c,d,e)
  if not (a>=b or c or d and e or nil) then return 0; else return 1; end;
end

local function h (a,b,c,d,e)
  while (a>=b or c or (d and e) or nil) do return 1; end;
  return 0;
end;

assert(f(2,1) == true and g(2,1) == 1 and h(2,1) == 1)
assert(f(1,2,'a') == 'a' and g(1,2,'a') == 1 and h(1,2,'a') == 1)
assert(f(1,2,'a')
~=          -- force SETLINE before nil
nil, "")
assert(f(1,2,'a') == 'a' and g(1,2,'a') == 1 and h(1,2,'a') == 1)
assert(f(1,2,nil,1,'x') == 'x' and g(1,2,nil,1,'x') == 1 and
                                   h(1,2,nil,1,'x') == 1)
assert(f(1,2,nil,nil,'x') == nil and g(1,2,nil,nil,'x') == 0 and
                                     h(1,2,nil,nil,'x') == 0)
assert(f(1,2,nil,1,nil) == nil and g(1,2,nil,1,nil) == 0 and
                                   h(1,2,nil,1,nil) == 0)

assert(1 and 2<3 == true and 2<3 and 'a'<'b' == true)
x = 2<3 and not 3; assert(x==false)
x = 2<1 or (2>1 and 'a'); assert(x=='a')
print('OK')"###,
        "OK\n",
        None,
    );
}

/// math.lua:134-232 (math.floor, math.type and eqT replaced by printed values)
#[test]
fn math_integer_arithmetic() {
    check_cli(
        r###"local maxint, minint = 0x7fffffffffffffff, 0x8000000000000000
local intbits = 64
assert(minint < minint + 1)
assert(maxint - 1 < maxint)
assert(0 - minint == minint)
assert(minint * minint == 0)
assert(maxint * maxint * maxint == maxint)

local is = {-16, -15, -3, -2, -1, 0, 1, 2, 3, 15}
local js = {-16, -15, -3, -2, -1, 1, 2, 3, 15}
for a = 1, #is do
  local line = {}
  for b = 1, #js do
    local i, j = is[a], js[b]
    assert(i // j == (i + 0.0) // j and i // j == i // (j + 0.0))
    line[#line + 1] = i // j
  end
  local s = ""
  for k = 1, #line do s = s .. line[k] .. " " end
  print(s)
end

print(1//0.0, -1 // 0.0, 3.5 // 1.5, 3.5 // -1.5)

do   -- tests for different kinds of opcodes
  local x, y
  x = 1; print(x // 0.0)
  x = 1.0; print(x // 0)
  x = 3.5; print(x // 1, x // -1)
  x = 3.5; y = 1.5; print(x // y)
  x = 3.5; y = -1.5; print(x // y)
end

assert(maxint // maxint == 1)
assert(maxint // 1 == maxint)
assert((maxint - 1) // maxint == 0)
assert(maxint // (maxint - 1) == 1)
assert(minint // minint == 1)
assert((minint + 1) // minint == 0)
assert(minint // (minint + 1) == 1)
assert(minint // 1 == minint)

assert(minint // -1 == -minint)
assert(minint // -2 == 2^(intbits - 2))
assert(maxint // -1 == -maxint)
print(minint // -1, minint // -2, maxint // -1)

do
  assert(2^-3 == 1 / 2^3)
  for i = -3, 3 do    -- variables avoid constant folding
      for j = -3, 3 do
        if i ~= 0 or j > 0 then
          local d = i^j - 1 / i^(-j)
          assert(-1e-12 < d and d < 1e-12)
       end
    end
  end
end

assert(maxint + 0.0 == 2.0^(intbits - 1))
assert(minint + 0.0 == minint)
assert(minint + 0.0 == -2.0^(intbits - 1))
assert(maxint ~= maxint + 0.0)
print(maxint + 0.0, minint + 0.0, maxint - 1.0)

-- order between floats and integers
assert(1 < 1.1); assert(not (1 < 0.9))
assert(1 <= 1.1); assert(not (1 <= 0.9))
assert(-1 < -0.9); assert(not (-1 < -1.1))
assert(1 <= 1.1); assert(not (-1 <= -1.1))
assert(-1 < -0.9); assert(not (-1 < -1.1))
assert(-1 <= -0.9); assert(not (-1 <= -1.1))
assert(minint <= minint + 0.0)
assert(minint + 0.0 <= minint)
assert(not (minint < minint + 0.0))
assert(not (minint + 0.0 < minint))
assert(maxint < minint * -1.0)
assert(maxint <= minint * -1.0)
print('OK')"###,
        "1 1 5 8 16 -16 -8 -6 -2 \n0 1 5 7 15 -15 -8 -5 -1 \n0 0 1 1 3 -3 -2 -1 -1 \n0 0 0 1 2 -2 -1 -1 -1 \n0 0 0 0 1 -1 -1 -1 -1 \n0 0 0 0 0 0 0 0 0 \n-1 -1 -1 -1 -1 1 0 0 0 \n-1 -1 -1 -1 -2 2 1 0 0 \n-1 -1 -1 -2 -3 3 1 1 0 \n-1 -1 -5 -8 -15 15 7 5 1 \ninf\t-inf\t2.0\t-3.0\ninf\ninf\n3.0\t-4.0\n2.0\n-3.0\n-9223372036854775808\t4611686018427387904\t-9223372036854775807\n9.2233720368547758e+18\t-9.2233720368547758e+18\t9.2233720368547758e+18\nOK\n",
        None,
    );
}

/// math.lua:547-655 (math.pi and isNaN replaced; results printed)
#[test]
fn math_modulo_and_order() {
    check_cli(
        r###"local maxint, minint = 0x7fffffffffffffff, 0x8000000000000000
assert(not(1<1) and (1<2) and not(2<1))
assert(not('a'<'a') and ('a'<'b') and not('b'<'a'))
assert((1<=1) and (1<=2) and not(2<=1))
assert(('a'<='a') and ('a'<='b') and not('b'<='a'))
assert(not(1>1) and not(1>2) and (2>1))
assert(not('a'>'a') and not('a'>'b') and ('b'>'a'))
assert((1>=1) and not(1>=2) and (2>=1))
assert(('a'>='a') and not('a'>='b') and ('b'>='a'))
assert(1.3 < 1.4 and 1.3 <= 1.4 and not (1.3 < 1.3) and 1.3 <= 1.3)

print(-4 % 3, 4 % -3, -4.0 % 3, 4 % -3.0)
print(4 % -5, 4 % -5.0, 4 % 5, 4 % 5.0)
print(-4 % -5, -4 % -5.0, -4 % 5, -4 % 5.0)
print(4.25 % 4, 10.0 % 2, -10.0 % 2, -10.0 % -2)
local pi = 3.141592653589793
print(pi - pi % 1, pi - pi % 0.001)

do   -- very small numbers
  local i, j = 0, 20000
  while i < j do
    local m = (i + j) // 2
    if 10^-m > 0 then
      i = m + 1
    else
      j = m
    end
  end
  print(i)
  local b = 10^-(i - (i // 10))   -- a very small number
  assert(b > 0 and b * b == 0)
end

for i = -10, 10 do
  for j = -10, 10 do
    if j ~= 0 then
      assert((i + 0.0) % j == i % j)
    end
  end
end

for i = 0, 10 do
  for j = -10, 10 do
    if j ~= 0 then
      assert((2^i) % j == (1 << i) % j)
    end
  end
end

do    -- precision of module for large numbers
  local i = 10
  while (1 << i) > 0 do
    assert((1 << i) % 3 == i % 2 + 1)
    i = i + 1
  end

  i = 10
  local huge = 1/0
  while 2^i < huge do
    assert(2^i % 3 == i % 2 + 1)
    i = i + 1
  end
  print(i)
end

print(minint % minint, maxint % maxint)
assert((minint + 1) % minint == minint + 1)
assert((maxint - 1) % maxint == maxint - 1)
assert(minint % maxint == maxint - 1)

assert(minint % -1 == 0)
assert(minint % -2 == 0)
assert(maxint % -2 == -1)

local huge = 1/0
local function anan (x) assert(x ~= x) end   -- assert Not a Number
anan(0.0 % 0)
anan(1.3 % 0)
anan(huge % 1)
anan(huge % 1e30)
anan(-huge % 1e30)
anan(-huge % -1e30)
assert(1 % huge == 1)
assert(1e30 % huge == 1e30)
assert(1e30 % -huge == -huge)
assert(-1 % huge == huge)
assert(-1 % -huge == -1)
print(1 % huge, -1 % huge, -1 % -huge, 1e30 % -huge)"###,
        "2\t-2\t2.0\t-2.0\n-1\t-1.0\t4\t4.0\n-4\t-4.0\t1\t1.0\n0.25\t0.0\t-0.0\t-0.0\n3.0\t3.141\n324\n1024\n0\t0\n1.0\tinf\t-1.0\t-inf\n",
        None,
    );
}

/// math.lua:317-345 (no math.huge or checkerror; shifts added)
#[test]
fn math_float_to_integer() {
    check_cli(
        r###"local maxint, minint = 0x7fffffffffffffff, 0x8000000000000000
local function f2i (x) return x | x end
print(pcall(f2i, 2.0^63))
print(pcall(f2i, -2.0^63 - 1024))
print(pcall(f2i, 1/0))
print(pcall(f2i, 0/0))
print(f2i(-2.0^63), f2i(2.0^53), f2i(-0.0), f2i(3.0))
print(minint + 0.0 == minint, minint + 0.0 == -2.0^63)
print(1 << 63, 1 << 64, -1 >> 1, -1 >> 64, 1 << -1, 2 >> -1)
print(5 // 0.0, -5 // 0.0, 0/0 ~= 0/0)"###,
        "false\tstdin:2: number (local 'x') has no integer representation\ntrue\t-9223372036854775808\nfalse\tstdin:2: number (local 'x') has no integer representation\nfalse\tstdin:2: number (local 'x') has no integer representation\n-9223372036854775808\t9007199254740992\t0\t3\ntrue\ttrue\n-9223372036854775808\t0\t9223372036854775807\t0\t0\t4\ninf\t-inf\ttrue\n",
        None,
    );
}

/// strings.lua:20-37 (comparisons); concatenation of numbers added
#[test]
fn strings_comparison_and_concat() {
    check_cli(
        r###"assert('alo' < 'alo1')
assert('' < 'a')
assert('alo\0alo' < 'alo\0b')
assert('alo\0alo\0\0' > 'alo\0alo\0')
assert('alo' < 'alo\0')
assert('alo\0' > 'alo')
assert('\0' < '\1')
assert('\0\0' < '\0\1')
assert('\1\0a\0a' <= '\1\0a\0a')
assert(not ('\1\0a\0b' <= '\1\0a\0a'))
assert('\0\0\0' < '\0\0\0\0')
assert(not('\0\0\0\0' < '\0\0\0'))
assert('\0\0\0' <= '\0\0\0\0')
assert(not('\0\0\0\0' <= '\0\0\0'))
assert('\0\0\0' <= '\0\0\0')
assert('\0\0\0' >= '\0\0\0')
assert(not ('\0\0b' < '\0\0a\0'))

-- concatenation of numbers
print(1 .. 2, 1.0 .. 2, -0.0 .. "", 1e100 .. "", 2^63 .. "", 0x7fffffffffffffff .. "")
print(10 // 3 .. "", 10 / 2 .. "", 3 % -2 .. "", 0.1 .. "")
local s = ""
for i = 1, 10 do s = s .. i .. "," end
print(s)
print(#"\0\1\2", #"", #("x" .. "yz"))
print(pcall(function () return "a" .. {} end))
print(pcall(function () return 1 .. nil end))
print(pcall(function () local t = {} return #t .. t end))"###,
        "12\t1.02\t-0.0\t1e+100\t9.2233720368547758e+18\t9223372036854775807\n3\t5.0\t-1\t0.1\n1,2,3,4,5,6,7,8,9,10,\n3\t0\t3\nfalse\tstdin:26: attempt to concatenate a table value\nfalse\tstdin:27: attempt to concatenate a nil value\nfalse\tstdin:28: attempt to concatenate a table value (local 't')\n",
        None,
    );
}

/// coroutine.lua:9-70, without the type checks; `table.unpack` is a Lua
/// function, and the `string.find` checks print the message.
#[test]
fn coroutine_resume_yield_arguments() {
    check_cli(
        r###"local function unpack (t, i) i = i or 1 if i <= #t then return t[i], unpack(t, i + 1) end end
local f

local main, ismain = coroutine.running()
assert(ismain)
assert(not coroutine.resume(main))
assert(not coroutine.isyieldable(main) and not coroutine.isyieldable())
assert(not pcall(coroutine.yield))

-- trivial errors
assert(not pcall(coroutine.resume, 0))
assert(not pcall(coroutine.status, 0))

-- tests for multiple yield/resume arguments

local function eqtab (t1, t2)
  assert(#t1 == #t2)
  for i = 1, #t1 do
    local v = t1[i]
    assert(t2[i] == v)
  end
end

_G = {}
_G.x = nil   -- declare x
_G.f = nil   -- declare f
local function foo (a, ...)
  local x, y = coroutine.running()
  assert(x == f and y == false)
  -- next call should not corrupt coroutine (but must fail,
  -- as it attempts to resume the running coroutine)
  assert(coroutine.resume(f) == false)
  assert(coroutine.status(f) == "running")
  local arg = {...}
  assert(coroutine.isyieldable(x))
  for i=1,#arg do
    _G.x = {coroutine.yield(unpack(arg[i]))}
  end
  return unpack(a)
end

f = coroutine.create(foo)
assert(coroutine.isyieldable(f))
assert(coroutine.status(f) == "suspended")
local s,a,b,c,d
s,a,b,c,d = coroutine.resume(f, {1,2,3}, {}, {1}, {'a', 'b', 'c'})
assert(coroutine.isyieldable(f))
assert(s and a == nil and coroutine.status(f) == "suspended")
s,a,b,c,d = coroutine.resume(f)
eqtab(_G.x, {})
assert(s and a == 1 and b == nil)
assert(coroutine.isyieldable(f))
s,a,b,c,d = coroutine.resume(f, 1, 2, 3)
eqtab(_G.x, {1, 2, 3})
assert(s and a == 'a' and b == 'b' and c == 'c' and d == nil)
s,a,b,c,d = coroutine.resume(f, "xuxu")
eqtab(_G.x, {"xuxu"})
assert(s and a == 1 and b == 2 and c == 3 and d == nil)
assert(coroutine.status(f) == "dead")
s, a = coroutine.resume(f, "xuxu")
assert(not s and coroutine.status(f) == "dead")
print(a)"###,
        "cannot resume dead coroutine\n",
        None,
    );
}

/// coroutine.lua:72-139: yields in tail calls, recursion, the sieve (with
/// `%` for `math.fmod` and an append for `table.insert`), and a stack
/// overflow in a coroutine, whose message is printed.
#[test]
fn coroutine_generators() {
    check_cli(
        r###"_G = {}
-- yields in tail calls
local function foo (i) return coroutine.yield(i) end
local f = coroutine.wrap(function ()
  for i=1,10 do
    assert(foo(i) == _G.x)
  end
  return 'a'
end)
for i=1,10 do _G.x = i; assert(f(i) == i) end
_G.x = 'xuxu'; assert(f('xuxu') == 'a')

_G.x = nil

-- recursive
local function pf (n, i)
  coroutine.yield(n)
  pf(n*i, i+1)
end

f = coroutine.wrap(pf)
local s=1
for i=1,10 do
  assert(f(1, 1) == s)
  s = s*i
end

-- sieve
local function gen (n)
  return coroutine.wrap(function ()
    for i=2,n do coroutine.yield(i) end
  end)
end


local function filter (p, g)
  return coroutine.wrap(function ()
    while 1 do
      local n = g()
      if n == nil then return end
      if n % p ~= 0 then coroutine.yield(n) end
    end
  end)
end

local x = gen(80)
local a = {}
while 1 do
  local n = x()
  if n == nil then break end
  a[#a + 1] = n
  x = filter(n, x)
end

assert(#a == 22 and a[#a] == 79)
x, a = nil


do   -- "bug" in 5.4.2
  local function foo () foo () end    -- just create a stack overflow
  local co = coroutine.create(foo)
  -- running this coroutine would overflow the unsigned short 'nci', the
  -- counter of CallInfo structures available to the thread.
  -- (The issue only manifests in an 'assert'.)
  local st, msg = coroutine.resume(co)
  print(msg)
  assert(coroutine.status(co) == "dead")
end"###,
        "stdin:60: stack overflow\n",
        None,
    );
}

/// coroutine.lua:142-232, with the `string.find` checks printing the
/// message.
#[test]
fn coroutine_close() {
    check_cli(
        r###"local function func2close (f)
  return setmetatable({}, {__close = f})
end

do
  -- ok to close a dead coroutine
  local co = coroutine.create(print)
  assert(coroutine.resume(co, "testing 'coroutine.close'"))
  assert(coroutine.status(co) == "dead")
  local st, msg = coroutine.close(co)
  assert(st and msg == nil)
  -- also ok to close it again
  st, msg = coroutine.close(co)
  assert(st and msg == nil)

  local main = coroutine.running()

  -- cannot close 'main'
  local st, msg = pcall(coroutine.close, main);
  assert(not st); print(msg)


  -- cannot close a "normal" coroutine
  ;(coroutine.wrap(function ()
    local st, msg = pcall(coroutine.close, main)
    assert(not st); print(msg)
  end))()

  do   -- close a coroutine while closing it
    local co
    co = coroutine.create(
      function()
        local x <close> = func2close(function()
            coroutine.close(co)   -- close it again
         end)
        coroutine.yield(20)
      end)
    local st, msg = coroutine.resume(co)
    assert(st and msg == 20)
    st, msg = coroutine.close(co)
    assert(st and msg == nil)
  end

  -- to-be-closed variables in coroutines
  local X

  -- closing a coroutine after an error
  local co = coroutine.create(error)
  local st, msg = coroutine.resume(co, 100)
  assert(not st and msg == 100)
  st, msg = coroutine.close(co)
  assert(not st and msg == 100)
  -- after closing, no more errors
  st, msg = coroutine.close(co)
  assert(st and msg == nil)

  co = coroutine.create(function ()
    local x <close> = func2close(function (self, err)
      assert(err == nil); X = false
    end)
    X = true
    coroutine.yield()
  end)
  coroutine.resume(co)
  assert(X)
  assert(coroutine.close(co))
  assert(not X and coroutine.status(co) == "dead")

  -- error closing a coroutine
  local x = 0
  co = coroutine.create(function()
    local y <close> = func2close(function (self,err)
      assert(err == 111)
      x = 200
      error(200)
    end)
    local x <close> = func2close(function (self, err)
      assert(err == nil); error(111)
    end)
    coroutine.yield()
  end)
  coroutine.resume(co)
  assert(x == 0)
  local st, msg = coroutine.close(co)
  assert(st == false and coroutine.status(co) == "dead" and msg == 200)
  assert(x == 200)
  -- after closing, no more errors
  st, msg = coroutine.close(co)
  assert(st and msg == nil)
end"###,
        "testing 'coroutine.close'\ncannot close main thread\ncannot close a normal coroutine\n",
        None,
    );
}

/// coroutine.lua:234-279
#[test]
fn coroutine_close_and_pcall() {
    check_cli(
        r###"local function func2close (f)
  return setmetatable({}, {__close = f})
end

do
  -- <close> versus pcall in coroutines
  local X = false
  local Y = false
  local function foo ()
    local x <close> = func2close(function (self, err)
      Y = debug.getinfo(2)
      X = err
    end)
    error(43)
  end
  local co = coroutine.create(function () return pcall(foo) end)
  local st1, st2, err = coroutine.resume(co)
  assert(st1 and not st2 and err == 43)
  assert(X == 43 and Y.what == "C")

  -- recovering from errors in __close metamethods
  local track = {}

  local function h (o)
    local hv <close> = o
    return 1
  end

  local function foo ()
    local x <close> = func2close(function(_,msg)
      track[#track + 1] = msg or false
      error(20)
    end)
    local y <close> = func2close(function(_,msg)
      track[#track + 1] = msg or false
      return 1000
    end)
    local z <close> = func2close(function(_,msg)
      track[#track + 1] = msg or false
      error(10)
    end)
    coroutine.yield(1)
    h(func2close(function(_,msg)
        track[#track + 1] = msg or false
        error(2)
      end))
  end

  local co = coroutine.create(pcall)

  local st, res = coroutine.resume(co, foo)    -- call 'foo' protected
  assert(st and res == 1)   -- yield 1
  local st, res1, res2 = coroutine.resume(co)   -- continue
  assert(coroutine.status(co) == "dead")
  assert(st and not res1 and res2 == 20)   -- last error (20)
  assert(track[1] == false and track[2] == 2 and track[3] == 10 and
         track[4] == 10)
end"###,
        "",
        None,
    );
}

/// coroutine.lua:282-337, with `ccall` for `string.gsub`, `error` for
/// `os.exit` and the message of the last check printed.
#[test]
fn coroutine_closing_itself() {
    check_cli(
        r###"local function func2close (f)
  return setmetatable({}, {__close = f})
end

do print("coroutines closing itself")
  global <const> coroutine, ccall, error
  global <const> assert, pcall, print

  local X = nil

  local function new ()
    return coroutine.create(function (what)

      local <close>var = func2close(function (t, err)
        if what == "yield" then
          coroutine.yield()
        elseif what == "error" then
          error(200)
        else
          X = "Ok"
          return X
        end
      end)

      -- do an unprotected call so that coroutine becomes non-yieldable
      ccall(function ()
        assert(not coroutine.isyieldable())
        -- do protected calls while non-yieldable, to add recovery
        -- entries (setjmp) to the stack
        assert(pcall(pcall, function ()
          -- 'close' works even while non-yieldable
          coroutine.close()   -- close itself
          error("not reachable")
        end))
      end)
    end)
  end

  local co = new()
  local st, msg = coroutine.resume(co, "ret")
  assert(st and msg == nil)
  assert(X == "Ok")

  local co = new()
  local st, msg = coroutine.resume(co, "error")
  assert(not st and msg == 200)

  local co = new()
  local st, msg = coroutine.resume(co, "yield")
  assert(not st); print(msg)

end"###,
        "coroutines closing itself\nattempt to yield across a C-call boundary\n",
        None,
    );
}

/// coroutine.lua:340-386, with `ccall` for `table.sort` and
/// `string.gsub`.
#[test]
fn coroutine_c_boundaries() {
    check_cli(
        r###"local co = coroutine.wrap(function()
       assert(not pcall(ccall, coroutine.yield))
       assert(coroutine.isyieldable())
       coroutine.yield(20)
       return 30
     end)

assert(co() == 20)
assert(co() == 30)


local f = function (s, i) return coroutine.yield(i) end

local f1 = coroutine.wrap(function ()
             return xpcall(pcall, function (...) return ... end,
               function ()
                 local s = 0
                 for i in f, nil, 1 do pcall(function () s = s + i end) end
                 error({s})
               end)
           end)

f1()
for i = 1, 10 do assert(f1(i) == i) end
local r1, r2, v = f1(nil)
assert(r1 and not r2 and v[1] ==  (10 + 1)*10/2)


local function f (a, b) a = coroutine.yield(a);  error{a + b} end
local function g(x) return x[1]*2 end

co = coroutine.wrap(function ()
       coroutine.yield(xpcall(f, g, 10, 20))
     end)

assert(co() == 10)
local r, msg = co(100)
assert(not r and msg == 240)


-- unyieldable C call
do
  local function f (c)
          assert(not coroutine.isyieldable())
          return c .. c
        end

  local co = coroutine.wrap(function (c)
               assert(coroutine.isyieldable())
               local s = ccall(f, "a")
               return s
             end)
  assert(co() == "aa")
end"###,
        "",
        None,
    );
}

/// coroutine.lua:399-449; the `string.find` check prints the message.
#[test]
fn coroutine_errors_and_for_loops() {
    check_cli(
        r###"do   -- testing single trace of coroutines
  local X
  local co = coroutine.create(function ()
    coroutine.yield(10)
    return 20;
  end)
  local trace = {}
  local function dotrace (event)
    trace[#trace + 1] = event
  end
  debug.sethook(co, dotrace, "clr")
  repeat until not coroutine.resume(co)
  local correcttrace = {"call", "line", "call", "return", "line", "return"}
  assert(#trace == #correcttrace)
  for k, v in pairs(trace) do
    assert(v == correcttrace[k])
  end
end

-- errors in coroutines
function foo ()
  assert(debug.getinfo(1).currentline == debug.getinfo(foo).linedefined + 1)
  assert(debug.getinfo(2).currentline == debug.getinfo(goo).linedefined)
  coroutine.yield(3)
  error(foo)
end

function goo() foo() end
x = coroutine.wrap(goo)
assert(x() == 3)
local a,b = pcall(x)
assert(not a and b == foo)

x = coroutine.create(goo)
a,b = coroutine.resume(x)
assert(a and b == 3)
a,b = coroutine.resume(x)
assert(not a and b == foo and coroutine.status(x) == "dead")
a,b = coroutine.resume(x)
assert(not a and coroutine.status(x) == "dead"); print(b)

goo = nil

-- co-routines x for loop
local function all (a, n, k)
  if k == 0 then coroutine.yield(a)
  else
    for i=1,n do
      a[k] = i
      all(a, n, k-1)
    end
  end
end

local a = 0
for t in coroutine.wrap(function () all({}, 5, 4) end) do
  a = a+1
end
assert(a == 5^4)"###,
        "cannot resume dead coroutine\n",
        None,
    );
}
