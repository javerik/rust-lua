//! Differential cases captured from `lua5.5` (5.5.1). See `tests/mod.rs`.

#[test]
fn index_functions_and_redirects() {
    check(
        r#"local fallback = {x=7, [3]=9}
local middle = setmetatable({}, {__index=fallback})
local t = setmetatable({present=false}, {__index=middle})
print(t.x, t[3], t.present, t.missing)
local seen
setmetatable(middle, {__index=function(self,key) seen=self print(self==middle,key) return 11,22 end})
print(t.x, seen==middle)
local methods={f=function(self,x) print(self==t,x) return 17 end}
setmetatable(t, {__index=methods})
print(t:f(4))
local mt = setmetatable({}, {__index=function() return 99 end})
setmetatable(t, mt)
print(t.absent)"#,
        "7\t9\tfalse\tnil\ntrue\tx\n11\ttrue\ntrue\t4\n17\nnil\n",
    );
}

#[test]
fn newindex_functions_and_redirects() {
    check(
        r#"local target={present=1}
local middle=setmetatable({}, {__newindex=target})
local t=setmetatable({present=2}, {__newindex=middle})
t.present=3 t.x=4 t[2]=5
print(t.present,target.present,target.x,target[2],rawget(t,"x"))
setmetatable(middle, {__newindex=function(self,key,value) print(self==middle,key,value) rawset(self,key,value) return 99 end})
t.y=6 t.y=7
print(middle.y)
setmetatable(t, {__newindex=function(self,k,v) print(self==t,k~=k and "nan" or k,v) end})
t[nil]=8 t[0/0]=9"#,
        "3\t1\t4\t5\tnil\ntrue\ty\t6\n7\ntrue\tnil\t8\ntrue\tnan\t9\n",
    );
}

#[test]
fn binary_arithmetic_and_bitwise() {
    check(
        r#"local a,b={name="a"},{name="b"}
local function method(name)
 return function(x,y) print(name,x==a and "a" or x==b and "b" or x,y==a and "a" or y==b and "b" or y) return name,99 end
end
local mt={__add=method("add"),__sub=method("sub"),__mul=method("mul"),__div=method("div"),__idiv=method("idiv"),__mod=method("mod"),__pow=method("pow"),__band=method("band"),__bor=method("bor"),__bxor=method("bxor"),__shl=method("shl"),__shr=method("shr")}
setmetatable(a,mt)
print(a+b,a-b,a*b,a/b,a//b,a%b,a^b,a&b,a|b,a~b,a<<b,a>>b)
print(b+a,b-a,b*a,b/a,b//a,b%a,b^a,b&a,b|a,b~a,b<<a,b>>a)
setmetatable(b,{__add=function() return "right" end})
print(a+b,b+a)"#,
        "add\ta\tb\nsub\ta\tb\nmul\ta\tb\ndiv\ta\tb\nidiv\ta\tb\nmod\ta\tb\npow\ta\tb\nband\ta\tb\nbor\ta\tb\nbxor\ta\tb\nshl\ta\tb\nshr\ta\tb\nadd\tsub\tmul\tdiv\tidiv\tmod\tpow\tband\tbor\tbxor\tshl\tshr\nadd\tb\ta\nsub\tb\ta\nmul\tb\ta\ndiv\tb\ta\nidiv\tb\ta\nmod\tb\ta\npow\tb\ta\nband\tb\ta\nbor\tb\ta\nbxor\tb\ta\nshl\tb\ta\nshr\tb\ta\nadd\tsub\tmul\tdiv\tidiv\tmod\tpow\tband\tbor\tbxor\tshl\tshr\nadd\ta\tb\nadd\tright\n",
    );
}

#[test]
fn constant_and_immediate_operand_order() {
    check(
        r#"local t={}
local function m(a,b) print(a==t and "t" or a,b==t and "t" or b) return 10,20 end
setmetatable(t,{__add=m,__sub=m,__mul=m,__div=m,__idiv=m,__mod=m,__pow=m,__band=m,__bor=m,__bxor=m,__shl=m,__shr=m})
print(t+1,1+t,t-2,2-t,t*3,3*t,t/4,4/t,t//5,5//t)
print(t%6,6%t,t^7,7^t,t&8,8&t,t|9,9|t,t~10,10~t)
print(t<<2,2<<t,t>>3,3>>t,t+1.5,1.5+t,t*2.5,2.5*t)"#,
        "t\t1\n1\tt\nt\t2\n2\tt\nt\t3\n3\tt\nt\t4\n4\tt\nt\t5\n5\tt\n10\t10\t10\t10\t10\t10\t10\t10\t10\t10\nt\t6\n6\tt\nt\t7\n7\tt\nt\t8\n8\tt\nt\t9\n9\tt\nt\t10\n10\tt\n10\t10\t10\t10\t10\t10\t10\t10\t10\t10\nt\t2\n2\tt\nt\t3\n3\tt\nt\t1.5\n1.5\tt\nt\t2.5\n2.5\tt\n10\t10\t10\t10\t10\t10\t10\t10\n",
    );
}

#[test]
fn unary_length_and_result_adjustment() {
    check(
        r#"local t={1,2,3}
setmetatable(t, {__unm=function(a,b) print("unm",a==t,b==t) return 4,5 end,
 __bnot=function(a,b) print("bnot",a==t,b==t) return 6,7 end,
 __len=function(a,b) print("len",a==t,b==t) return "length",9 end})
print(-t,~t,#t)
setmetatable(t,{__add=function() end,__len=function() return false end})
print(t+1,#t)
setmetatable(t,{}) print(#t)"#,
        "unm\ttrue\ttrue\nbnot\ttrue\ttrue\nlen\ttrue\ttrue\n4\t6\tlength\nnil\tfalse\n3\n",
    );
}

#[test]
fn comparison_methods() {
    check(
        r#"local a,b={},{}
local mt={__eq=function(x,y) print("eq",rawequal(x,a),rawequal(y,b)) return 0, false end,
 __lt=function(x,y) print("lt",rawequal(x,a),rawequal(y,b)) return "", false end,
 __le=function(x,y) print("le",rawequal(x,a),rawequal(y,b)) return nil,true end}
setmetatable(a,mt)
print(a==a,a==b,b==a,a~=b,a==1,a==false)
print(a<b,b>a,a<=b,b>=a)
setmetatable(a,{}) setmetatable(b,{__eq=function() return true end})
print(a==b,b==a)
setmetatable(a,{__lt=function(x,y) print(x==a and "a" or x,y==a and "a" or y) return true end,
__le=function(x,y) print(x==a and "a" or x,y==a and "a" or y) return true end})
print(a<1,1<a,a<=2,2<=a,a<1.0,1.0<a,a<=2.0,2.0<=a)"#,
        "eq\ttrue\ttrue\neq\tfalse\tfalse\neq\ttrue\ttrue\ntrue\ttrue\ttrue\tfalse\tfalse\tfalse\nlt\ttrue\ttrue\nlt\ttrue\ttrue\nle\ttrue\ttrue\nle\ttrue\ttrue\ntrue\ttrue\tfalse\tfalse\ntrue\ttrue\na\t1\n1\ta\na\t2\n2\ta\na\t1.0\n1.0\ta\na\t2.0\n2.0\ta\ntrue\ttrue\ttrue\ttrue\ttrue\ttrue\ttrue\ttrue\n",
    );
}

#[test]
fn le_has_no_lt_fallback() {
    check_err(
        r#"local t=setmetatable({},{__lt=function() return true end})
print(t<=t)"#,
        "",
        "stdin:2: attempt to compare two table values",
    );
}

#[test]
fn concat_right_association() {
    check(
        r#"local a,b,c={name="a"},{name="b"},{name="c"}
local function name(v) return v==a and "a" or v==b and "b" or v==c and "c" or v end
local function cat(x,y) print("cat",name(x),name(y)) return "["..name(x)..name(y).."]",999 end
local mt={__concat=cat}
setmetatable(a,mt) setmetatable(b,mt) setmetatable(c,mt)
print(a..b..c)
print(a .. 1 .. 2.0, 1 .. a, a .. 1)
setmetatable(a,{}) print(a..b)"#,
        "cat\tb\tc\ncat\ta\t[bc]\n[a[bc]]\ncat\ta\t12.0\ncat\t1\ta\ncat\ta\t1\n[a12.0]\t[1a]\t[a1]\ncat\ta\tb\n[ab]\n",
    );
}

#[test]
fn call_chains_and_tailcalls() {
    check(
        r#"local a,b={},{}
setmetatable(a,{__call=b})
setmetatable(b,{__call=function(self,prev,x,y) print(self==b,prev==a,x,y) return y,x,30 end})
print(a(1,2))
local function f(...) return a(...) end
print(f(3,4))
local c=setmetatable({x=5},{__call=rawget}) print(c("x"))"#,
        "true\ttrue\t1\t2\n2\t1\t30\ntrue\ttrue\t3\t4\n4\t3\t30\n5\n",
    );
}

#[test]
fn callable_metamethod() {
    check(
        r#"local t={}
local m={}
local target=m
setmetatable(m,{__call=function(self,a,b) print(self==target,a==t,b) return 8,9 end})
setmetatable(t,{__add=m}) print(t+2)"#,
        "true\ttrue\t2\n8\n",
    );
}

#[test]
fn index_callable_table_redirects() {
    check(
        r#"local redirect=setmetatable({x=7},{__call=function() print("unexpected call") end})
local t=setmetatable({}, {__index=redirect,__newindex=redirect})
print(t.x) t.y=8 print(redirect.y)"#,
        "7\n8\n",
    );
}

#[test]
fn index_loop() {
    check_err(
        r#"local t={} setmetatable(t,{__index=t})
print(t.x)"#,
        "",
        "stdin:2: '__index' chain too long; possible loop",
    );
}

#[test]
fn newindex_loop() {
    check_err(
        r#"local t={} setmetatable(t,{__newindex=t})
t.x=1"#,
        "",
        "stdin:2: '__newindex' chain too long; possible loop",
    );
}

#[test]
fn call_loop() {
    check_err(
        r#"local t={} setmetatable(t,{__call=t})
t()"#,
        "",
        "stdin:2: '__call' chain too long",
    );
}

#[test]
fn index_chain_boundary() {
    check(
        r#"local last={x=42}
for i=1,2000 do last=setmetatable({}, {__index=last}) end
print(last.x)"#,
        "42\n",
    );
}

#[test]
fn index_chain_past_boundary() {
    check_err(
        r#"local last={x=42}
for i=1,2001 do last=setmetatable({}, {__index=last}) end
print(last.x)"#,
        "",
        "stdin:3: '__index' chain too long; possible loop",
    );
}

#[test]
fn newindex_chain_boundary() {
    check(
        r#"local target={x=1} local last=target
for i=1,2000 do last=setmetatable({}, {__newindex=last}) end
last.x=42 print(target.x)"#,
        "42\n",
    );
}

#[test]
fn newindex_chain_past_boundary() {
    check_err(
        r#"local target={x=1} local last=target
for i=1,2001 do last=setmetatable({}, {__newindex=last}) end
last.x=42"#,
        "",
        "stdin:3: '__newindex' chain too long; possible loop",
    );
}

#[test]
fn call_chain_boundary() {
    check(
        r#"local final=function(...args) print(args.n) return 42 end
local t=final
for i=1,15 do t=setmetatable({}, {__call=t}) end
print(t(1,2))"#,
        "17\n42\n",
    );
}

#[test]
fn call_chain_past_boundary() {
    check_err(
        r#"local t=function() print("unexpected") end
for i=1,16 do t=setmetatable({}, {__call=t}) end
t()"#,
        "",
        "stdin:3: '__call' chain too long",
    );
}

#[test]
fn recursive_index_c_call_limit() {
    check_err(
        r#"local t
t=setmetatable({}, {__index=function() return t.x end})
print(t.x)"#,
        "",
        "stdin:2: C stack overflow",
    );
}

#[test]
fn primitive_metatables() {
    check(
        r#"settypemt(nil, {__index=function(self,key) print(self==nil,key) return 42 end})
print((nil).x)
settypemt(false,{__newindex=function(self,key,v) print(self,key,v) end})
local b=true b.x=7
settypemt(0,{__len=function(a,b) return a+b end,__band=function(a,b) return 17 end})
print(#3, 1.5 & 2, 1 & 2)
settypemt("", {__len=function() return 99 end,__index={x=8},__add=function(a,b) return a..b end})
print(#"abc",("abc").x,"s"+4)
local t=setmetatable({}, {__index=false})
settypemt(false,{__index=function(self,k) print(self,k) return 6 end})
print(t.x)"#,
        "true\tx\n42\ntrue\tx\t7\n6\t17\t0\n3\t8\ts4\nfalse\tx\n6\n",
    );
}

#[test]
fn metatable_mutation() {
    check(
        r#"local mt={} local t=setmetatable({},mt)
print(t.x)
mt.__index=function() return 3 end print(t.x)
mt.__index=nil print(t.x)
mt.__add=function() return 4 end print(t+1)
mt.__add=function() return 5 end print(t+1)"#,
        "nil\n3\nnil\n4\n5\n",
    );
}

#[test]
fn userdata_metatables() {
    check(
        r#"local a,b=newuserdata(),newuserdata()
local mt={__eq=function(x,y) print("eq",rawequal(x,a),rawequal(y,b)) return 1 end,
__index=function(self,k) print("get",rawequal(self,a),k) return 12 end,
__newindex=function(self,k,v) print("set",rawequal(self,a),k,v) end,
__len=function(x,y) print("len",rawequal(x,a),rawequal(y,a)) return 7 end,
__add=function(x,y) print("add",rawequal(x,a),y) return 8 end,
__call=function(self,x) print("call",rawequal(self,a),x) return 9 end}
settypemt(a,mt) settypemt(b,mt)
print(a==a,a==b,b==a,a=={},{}==a)
print(a.x) a.x=6 print(#a,a+2,a(3))"#,
        "eq\ttrue\ttrue\neq\tfalse\tfalse\ntrue\ttrue\ttrue\tfalse\tfalse\nget\ttrue\tx\n12\nset\ttrue\tx\t6\nlen\ttrue\ttrue\nadd\ttrue\t2\ncall\ttrue\t3\n7\t8\t9\n",
    );
}

#[test]
fn rust_metamethods() {
    check(
        r#"local t=setmetatable({[1]=7}, {__add=rawget,__index=rawget,__newindex=rawset})
print(t+1,t.x)
t.y=8 print(t.y)
setmetatable(t,{__len=function() end}) print(#t)"#,
        "7\tnil\n8\nnil\n",
    );
}

#[test]
fn numeric_strings_need_library() {
    check_err(
        r#"settypemt("",nil)
local function f() return "10" end
print(f()+1)"#,
        "",
        "stdin:3: attempt to perform arithmetic on a string value",
    );
}

#[test]
fn non_function_index_error() {
    check_err(
        r#"local t=setmetatable({}, {__index=false})
print(t.x)"#,
        "",
        "stdin:2: attempt to index a boolean value",
    );
}

#[test]
fn non_function_newindex_error() {
    check_err(
        r#"local t=setmetatable({}, {__newindex=42})
t.x=1"#,
        "",
        "stdin:2: attempt to index a number value",
    );
}

#[test]
fn nil_key_without_newindex() {
    check_err(
        r#"local t=setmetatable({}, {})
t[nil]=1"#,
        "",
        "stdin:2: table index is nil",
    );
}

#[test]
fn nan_key_without_newindex() {
    check_err(
        r#"local t={}
t[0/0]=1"#,
        "",
        "stdin:2: table index is NaN",
    );
}
use super::{Outcome, run_with_setup};
use crate::value::Value;
use crate::vm::{LuaError, State};

// Test-only substitutes for the base/debug libraries (#10/#15). These
// snippets run unchanged in lua5.5, with `settypemt` aliased to
// `debug.setmetatable` and `newuserdata` to `io.tmpfile`.
fn setup(state: &mut State) {
    state.register("setmetatable", set_metatable);
    state.register("settypemt", set_metatable);
    state.register("rawget", raw_get);
    state.register("rawset", raw_set);
    state.register("rawequal", raw_equal);
    state.register("newuserdata", new_userdata);
}

fn set_metatable(state: &mut State) -> Result<usize, LuaError> {
    let v = state.arg(1);
    let mt = match state.arg(2) {
        Value::Table(t) => Some(t),
        Value::Nil => None,
        _ => return Err(state.runerror("test metatable must be a table or nil")),
    };
    if !state.heap.set_metatable(v, mt)? {
        state.type_metatables[State::type_metatable_index(v)] = mt;
    }
    state.push(v)?;
    Ok(1)
}

fn raw_get(state: &mut State) -> Result<usize, LuaError> {
    let Value::Table(t) = state.arg(1) else {
        return Err(state.runerror("test rawget needs a table"));
    };
    let v = state.heap.table_get(t, state.arg(2))?;
    state.push(v)?;
    Ok(1)
}

fn raw_set(state: &mut State) -> Result<usize, LuaError> {
    let Value::Table(t) = state.arg(1) else {
        return Err(state.runerror("test rawset needs a table"));
    };
    state.table_set(t, state.arg(2), state.arg(3))?;
    state.push(Value::Table(t))?;
    Ok(1)
}

fn raw_equal(state: &mut State) -> Result<usize, LuaError> {
    let equal = state.heap.raw_equal(state.arg(1), state.arg(2))?;
    state.push(Value::Boolean(equal))?;
    Ok(1)
}

fn check(src: &str, output: &str) {
    for stress in [false, true] {
        assert_eq!(
            run_with_setup(src, stress, setup),
            Outcome {
                output: output.into(),
                error: None
            },
            "{src} (GC stress: {stress})"
        );
    }
}

fn check_err(src: &str, output: &str, error: &str) {
    for stress in [false, true] {
        assert_eq!(
            run_with_setup(src, stress, setup),
            Outcome {
                output: output.into(),
                error: Some(error.into())
            },
            "{src} (GC stress: {stress})"
        );
    }
}

fn new_userdata(state: &mut State) -> Result<usize, LuaError> {
    let u = state.heap.alloc(crate::value::Userdata::default());
    state.push(Value::Userdata(u))?;
    Ok(1)
}

#[test]
fn false_equality_result() {
    check(
        r#"local a,b={},{}
setmetatable(a,{__eq=function() return false,true end})
print(a==b,a~=b)
setmetatable(a,{__eq=function() end}) print(a==b)"#,
        "false\ttrue\nfalse\n",
    );
}

#[test]
fn recursive_arithmetic_c_call_limit() {
    check_err(
        r#"local t
t=setmetatable({}, {__add=function() return t+1 end})
print(t+1)"#,
        "",
        "stdin:2: C stack overflow",
    );
}

#[test]
fn recursive_concat_c_call_limit() {
    check_err(
        r#"local t
t=setmetatable({}, {__concat=function() return t .. "x" end})
print(t .. "x")"#,
        "",
        "stdin:2: C stack overflow",
    );
}

#[test]
fn recursive_newindex_c_call_limit() {
    check_err(
        r#"local t
t=setmetatable({}, {__newindex=function() t.x=1 end})
t.x=1"#,
        "",
        "stdin:2: C stack overflow",
    );
}

// Userdata naming (#45): `tostring` shows `__name` from the metatable.
#[test]
fn tostring_userdata_uses_the_metatable_name() {
    check_tostring_prefix(
        r#"local u = newuserdata()
setmetatable(u, {__name = 'MyType'})
print(tostring(u))"#,
        "MyType: 0x",
    );
}

// Userdata without `__name` falls back to the type name.
#[test]
fn tostring_userdata_without_name() {
    check_tostring_prefix(
        r#"local u = newuserdata()
print(tostring(u))"#,
        "userdata: 0x",
    );
}

/// Runs `src` in every collector mode and checks that it succeeds and
/// prints a line starting with `prefix` (the address after it is the
/// handle's, which differs from the reference).
#[track_caller]
fn check_tostring_prefix(src: &str, prefix: &str) {
    for mode in super::MODES {
        let outcome = super::run_mode(src, mode, setup);
        assert_eq!(outcome.error, None, "for {src:?} ({mode:?})");
        assert!(
            outcome.output.starts_with(prefix),
            "{} ({mode:?})",
            outcome.output
        );
    }
}

// Concatenation errors name the userdata type through `__name`.
#[test]
fn concat_userdata_uses_the_metatable_name() {
    check_err(
        r#"local u = newuserdata()
setmetatable(u, {__name = 'MyType'})
local x = u .. """#,
        "",
        "stdin:3: attempt to concatenate a MyType value (local 'u')",
    );
}

/// The single-lookup write (#80) must leave absent and dead fields to the
/// slow path, so `__newindex` still runs for them, and must work for field,
/// upvalue-table and computed keys.
#[test]
fn fast_writes_respect_newindex_and_dead_keys() {
    check(
        "local log = {}
         local t = setmetatable({a = 1}, {__newindex = function(t, k, v)
             log[#log + 1] = k
             rawset(t, k, v)
         end})
         t.a = 2          -- existing: fast, no __newindex
         t.b = 3          -- absent: __newindex
         t.a = nil        -- existing: fast, becomes a dead key
         t.a = 4          -- dead key: __newindex again
         local k = 'c'
         t[k] = 5         -- absent computed key: __newindex
         t[k] = 6         -- existing computed key: fast
         g = 1            -- SETTABUP on _ENV
         g = g + 1
         print(t.a, t.b, t.c, g, log[1] .. log[2] .. log[3], log[4])",
        "4\t3\t6\t2\tbac\tnil\n",
    );
}

/// Type errors name the value with the `__name` of its metatable, and an
/// indexing chain through a table with a non-string, non-integer key uses
/// the general table lookup.
#[test]
fn named_types_and_general_keys() {
    check(
        r#"settypemt(1, {})
print(pcall(function () return (1).x end))
settypemt(1, nil)
local base = {[true] = 42}
local t = setmetatable({}, {__index = base})
print(t[true])
local named = setmetatable({}, {__name = "named"})
print(pcall(function () return named + 1 end))
print(pcall(function () return named < named end))"#,
        "false\tstdin:2: attempt to index a number value\n42\nfalse\tstdin:8: attempt to perform arithmetic on a named value (upvalue 'named')\nfalse\tstdin:9: attempt to compare two named values\n",
    );
}

/// The type slot of every kind of value, including the object slots that a
/// per-type metatable assignment cannot reach from Lua.
#[test]
fn type_metatable_indices() {
    use crate::heap::Heap;
    use crate::table::Table;
    use crate::value::{LuaFunction, RustFunction, Thread, Userdata, Value};
    let mut heap = Heap::default();
    let string = heap.new_string(b"s");
    let table = heap.alloc(Table::new());
    let lua_function = LuaFunction::alloc_for_tests(&mut heap);
    let rust_function = heap.alloc(RustFunction::default());
    let userdata = heap.alloc(Userdata::default());
    let thread = heap.alloc(Thread::default());
    let cases = [
        (Value::Nil, 0),
        (Value::Boolean(false), 1),
        (Value::Integer(0), 2),
        (Value::Float(0.0), 2),
        (Value::String(string), 3),
        (Value::Table(table), 4),
        (Value::LuaFunction(lua_function), 5),
        (Value::RustFunction(rust_function), 5),
        (Value::Userdata(userdata), 6),
        (Value::Thread(thread), 7),
        (Value::LightUserdata(0), 8),
    ];
    for (v, index) in cases {
        assert_eq!(State::type_metatable_index(v), index, "{v:?}");
    }
}

/// A metamethod that is not a function names itself in the error of the
/// failed call (`funcnamefromcode`): one arm per metamethod opcode.
#[test]
fn non_function_metamethods_name_their_opcode() {
    check(
        r#"local function try(f) print(pcall(f)) end
local u = setmetatable({}, {__unm = 5})
try(function () return -u end)
local b = setmetatable({}, {__bnot = 5})
try(function () return ~b end)
local l = setmetatable({}, {__len = 5})
try(function () return #l end)
local c = setmetatable({}, {__concat = 5})
try(function () return c .. "x" end)
local e = setmetatable({}, {__eq = 5})
try(function () return e == {} end)
local lt = setmetatable({}, {__lt = 5})
try(function () return lt < {} end)
local le = setmetatable({}, {__le = 5})
try(function () return le <= {} end)
try(function () local x <close> = setmetatable({}, {__close = 5}) end)"#,
        "false\tstdin:3: attempt to call a number value (metamethod 'unm')\n\
         false\tstdin:5: attempt to call a number value (metamethod 'bnot')\n\
         false\tstdin:7: attempt to call a number value (metamethod 'len')\n\
         false\tstdin:9: attempt to call a number value (metamethod 'concat')\n\
         false\tstdin:11: attempt to call a number value (metamethod 'eq')\n\
         false\tstdin:13: attempt to call a number value (metamethod 'lt')\n\
         false\tstdin:15: attempt to call a number value (metamethod 'le')\n\
         false\tstdin:16: attempt to call a number value (metamethod 'close')\n",
    );
}
