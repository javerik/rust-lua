//! Expected output generated with the installed Lua 5.5.1; every case
//! also runs with collection at every VM safe point.

use super::errors::{check_cli, check_interrupt};

#[test]
fn ignored_values() {
    check_cli(
        r###"local a <close> = nil local b <close> = false print('ok')"###,
        "ok\n",
        None,
    );
}

#[test]
fn non_closable() {
    check_cli(
        r###"local x <close> = {}"###,
        "",
        Some(
            "stdin:1: variable 'x' got a non-closable value\nstack traceback:\n\tstdin:1: in main chunk\n\t[C]: in ?",
        ),
    );
}

#[test]
fn false_method() {
    check_cli(
        r###"local x <close> = setmetatable({}, {__close=false})"###,
        "",
        Some(
            "stdin:1: attempt to call a boolean value (metamethod 'close')\nstack traceback:\n\tstdin:1: in main chunk\n\t[C]: in ?",
        ),
    );
}

#[test]
fn reverse_nested() {
    check_cli(
        r###"local function obj(n) return setmetatable({}, {__close=function(self,e) print(n,e) end}) end
local a <close> = obj(1) do local b <close> = obj(2) local c <close> = obj(3) end print('outer')"###,
        "3\tnil\n2\tnil\nouter\n1\tnil\n",
        None,
    );
}

#[test]
fn break_exit() {
    check_cli(
        r###"local mt={__close=function(self,e) print('close',e) end} for i=1,3 do local x <close> = setmetatable({},mt) print(i) break end print('done')"###,
        "1\nclose\tnil\ndone\n",
        None,
    );
}

#[test]
fn goto_exit() {
    check_cli(
        r###"local mt={__close=function(self,e) print('close',e) end} do local x <close> = setmetatable({},mt) goto out end ::out:: print('done')"###,
        "close\tnil\ndone\n",
        None,
    );
}

#[test]
fn return_values() {
    check_cli(
        r###"local mt={__close=function(self,e) print('close',e) end}
local function f(...) local x <close> = setmetatable({},mt) return ... end print(f('a',nil,'c'))"###,
        "close\tnil\na\tnil\tc\n",
        None,
    );
}

#[test]
fn return_call() {
    check_cli(
        r###"local mt={__close=function(self,e) print('close',e) end}
local function values() return {},{},nil,'end' end
local function f() local x <close> = setmetatable({},mt) return values() end local a,b,c,d=f() print(a==b,c,d)"###,
        "close\tnil\nfalse\tnil\tend\n",
        None,
    );
}

#[test]
fn normal_close_failure() {
    check_cli(
        r###"local function obj(n) return setmetatable({}, {__close=function(self,e) print('close',n,e) if n==2 then error('E2',0) end end}) end
print(pcall(function() local a <close> = obj(1) local b <close> = obj(2) local c <close> = obj(3) end))"###,
        "close\t3\tnil\nclose\t2\tnil\nclose\t1\tE2\nfalse\tE2\n",
        None,
    );
}

#[test]
fn error_replacement() {
    check_cli(
        r###"local function obj(n) return setmetatable({}, {__close=function(self,e) print('close',n,e) error('E'..n,0) end}) end
print(pcall(function() local a <close> = obj(1) local b <close> = obj(2) error('original',0) end))"###,
        "close\t2\toriginal\nclose\t1\tE2\nfalse\tE1\n",
        None,
    );
}

#[test]
fn error_object_root() {
    check_cli(
        r###"local mt={__close=function(self,e) local garbage={} print(e.tag) end}
local ok,e=pcall(function() local a <close> = setmetatable({},mt) local b <close> = setmetatable({},mt) error({tag='object'},0) end) print(ok,e.tag)"###,
        "object\nobject\nfalse\tobject\n",
        None,
    );
}

#[test]
fn replacement_object_root() {
    check_cli(
        r###"local mt={__close=function(self,e) local garbage={} print(e.tag) end}
local ok,e=pcall(function() local a <close> = setmetatable({},mt) local b <close> = setmetatable({}, {__close=function() error({tag='new'},0) end}) error({tag='old'},0) end) print(ok,e.tag)"###,
        "new\nfalse\tnew\n",
        None,
    );
}

#[test]
fn xpcall_order() {
    check_cli(
        r###"local mt={__close=function(self,e) print('close',e) end}
print(xpcall(function() local a <close> = setmetatable({},mt) error('original',0) end,function(e) print('handler',e) return 'handled' end))"###,
        "handler\toriginal\nclose\thandled\nfalse\thandled\n",
        None,
    );
}

#[test]
fn nested_calls() {
    check_cli(
        r###"local mt={__close=function(self,e) print(self.n,e) end}
local function f() local a <close> = setmetatable({n='inner'},mt) error('bad',0) end
local function g() local a <close> = setmetatable({n='outer'},mt) f() end print(pcall(g))"###,
        "inner\tbad\nouter\tbad\nfalse\tbad\n",
        None,
    );
}

#[test]
fn upvalues_before_close() {
    check_cli(
        r###"local get local mt={__close=function() print(get()) end}
do local x='captured' get=function() return x end local a <close> = setmetatable({},mt) end print(get())"###,
        "captured\ncaptured\n",
        None,
    );
}

#[test]
fn method_lookup_at_close() {
    check_cli(
        r###"local mt={__close=function() print('old') end} local a <close> = setmetatable({},mt) mt.__close=function() print('new') end"###,
        "new\n",
        None,
    );
}

#[test]
fn close_nested_error() {
    check_cli(
        r###"local mt={__close=function() print(pcall(function() local x <close> = setmetatable({}, {__close=function() print('nested') end}) error('inner',0) end)) end}
local a <close> = setmetatable({},mt)"###,
        "nested\nfalse\tinner\n",
        None,
    );
}

#[test]
fn loop_repeated() {
    check_cli(
        r###"for i=1,3 do local a <close> = setmetatable({}, {__close=function() print(i) end}) end"###,
        "1\n2\n3\n",
        None,
    );
}

#[test]
fn generic_for_close() {
    check_cli(
        r###"local function iter(s,n) if n<2 then return n+1 end end local function values() return iter,nil,0,setmetatable({}, {__close=function(self,e) print('iterator',e) end}) end for x in values() do print(x) end"###,
        "1\n2\niterator\tnil\n",
        None,
    );
}

#[test]
fn normal_argument_count() {
    check_cli(
        r###"local a <close> = setmetatable({}, {__close=function(self,...) local t={...} print(t[1],#t) end})"###,
        "nil\t0\n",
        None,
    );
}

#[test]
fn counted_close_reentry() {
    check_cli(
        r###"local mt local function f() local a <close> = setmetatable({},mt) end mt={__close=f} local ok,e=pcall(f) print(ok,e)"###,
        "false\tstdin:1: C stack overflow\n",
        None,
    );
}

#[test]
fn nonclosable_after_pending() {
    check_cli(
        r###"local mt={__close=function(self,e) print('pending',e) end} print(pcall(function() local a <close> = setmetatable({},mt) local invalid <close> = 42 end))"###,
        "pending\tstdin:1: variable 'invalid' got a non-closable value\nfalse\tstdin:1: variable 'invalid' got a non-closable value\n",
        None,
    );
}

#[test]
fn empty_return() {
    check_cli(
        r###"local function f() local a <close> = setmetatable({}, {__close=function() print('closed') end}) return end print(f())"###,
        "closed\n\n",
        None,
    );
}

#[test]
fn many_return_results() {
    check_cli(
        r###"local function values() return {n=1},{n=2},{n=3},{n=4},{n=5},{n=6},{n=7},{n=8} end local function f() local x <close> = setmetatable({}, {__close=function() local g={} print('closed') end}) return values() end local a,b,c,d,e,f,g,h=f() print(a.n,b.n,c.n,d.n,e.n,f.n,g.n,h.n)"###,
        "closed\n1\t2\t3\t4\t5\t6\t7\t8\n",
        None,
    );
}

#[test]
fn return_failure() {
    check_cli(
        r###"local function f() local a <close> = setmetatable({}, {__close=function() error('closing',0) end}) return 'discard' end print(pcall(f))"###,
        "false\tclosing\n",
        None,
    );
}

#[test]
fn uncaught_close_failure() {
    check_cli(
        r###"local a <close> = setmetatable({}, {__close=function() error('closing',0) end})"###,
        "",
        Some(
            "closing\nstack traceback:\n\t[C]: in global 'error'\n\tstdin:1: in metamethod 'close'\n\tstdin:1: in main chunk\n\t[C]: in ?",
        ),
    );
}

#[test]
fn uncaught_original_error() {
    check_cli(
        r###"local a <close> = setmetatable({}, {__close=function(self,e) print(e) end}) error('original',0)"###,
        "original\nstack traceback:\n\t[C]: in global 'error'\n\tstdin:1: in main chunk\n\t[C]: in ?\n",
        Some(
            "original\nstack traceback:\n\t[C]: in global 'error'\n\tstdin:1: in main chunk\n\t[C]: in ?",
        ),
    );
}

#[test]
fn captured_error_object() {
    check_cli(
        r###"local get local mt={__close=function(self,e) print(get().tag,e.tag) end} local ok,e=pcall(function() local t={tag='captured'} get=function() return t end local a <close> = setmetatable({},mt) error(t,0) end) print(ok,e==get())"###,
        "captured\tcaptured\nfalse\ttrue\n",
        None,
    );
}

#[test]
fn pending_inner_and_outer() {
    check_cli(
        r###"local mt={__close=function(self,e) print(self.n,e) end} local a <close> = setmetatable({n='outer'},mt) print(pcall(function() local b <close> = setmetatable({n='inner'},mt) error('bad',0) end)) print('after')"###,
        "inner\tbad\nfalse\tbad\nafter\nouter\tnil\n",
        None,
    );
}

#[test]
fn callable_close_method() {
    check_cli(
        r###"local method=setmetatable({}, {__call=function(self,obj,e) print('called',e) end}) local a <close> = setmetatable({}, {__close=method})"###,
        "called\tnil\n",
        None,
    );
}

#[test]
fn close_method_removed() {
    check_cli(
        r###"print(pcall(function() local mt={__close=function() end} local a <close> = setmetatable({},mt) mt.__close=nil end))"###,
        "false\tstdin:1: attempt to call a nil value (metamethod 'close')\n",
        None,
    );
}

#[test]
fn xpcall_close_failure() {
    check_cli(
        r###"local function obj(n) return setmetatable({}, {__close=function(self,e) print('close',n,e) if n==2 then error('E2',0) end end}) end print(xpcall(function() local a <close> = obj(1) local b <close> = obj(2) error('E0',0) end,function(e) print('handler',e) return e..'!' end))"###,
        "handler\tE0\nclose\t2\tE0!\nhandler\tE2\nclose\t1\tE2!\nfalse\tE2!\n",
        None,
    );
}

#[test]
fn yield_error_close_without_prior_yield() {
    check_interrupt(
        r###"print(pcall(function() local a <close> = setmetatable({}, {__close=function() interrupt() end}) error('bad',0) end))"###,
        "--interrupt--\nfalse\tbad\n",
        None,
    );
}

#[test]
fn error_close_fails_before_first_yield() {
    check_interrupt(
        r###"local ok,e=pcall(function() local a <close> = setmetatable({}, {__close=function(self,e) print('last',e.tag) interrupt() end}) local b <close> = setmetatable({}, {__close=function() error({tag='new'},0) end}) error({tag='old'},0) end) print(ok,e.tag)"###,
        "last\tnew\n--interrupt--\nfalse\tnew\n",
        None,
    );
}

#[test]
fn error_close_cannot_cross_rust_boundary() {
    check_interrupt(
        r###"print(pcall(function() ccall(function() local a <close> = setmetatable({}, {__close=function() interrupt() end}) error('bad',0) end) end))"###,
        "--interrupt--\nfalse\tbad\n",
        None,
    );
}

#[test]
fn yield_error_replacement() {
    check_interrupt(
        r###"local ok,e=pcall(function() local a <close> = setmetatable({}, {__close=function(self,e) print('last',e.tag) interrupt() end}) local b <close> = setmetatable({}, {__close=function() interrupt() error({tag='new'},0) end}) interrupt() error({tag='old'},0) end) print(ok,e.tag)"###,
        "--interrupt--\n--interrupt--\nlast\tnew\n--interrupt--\nfalse\tnew\n",
        None,
    );
}

#[test]
fn yield_on_block_exit() {
    check_interrupt(
        r###"do local a <close> = setmetatable({}, {__close=function() print('before') interrupt() print('after') end}) end print('done')"###,
        "before\n--interrupt--\nafter\ndone\n",
        None,
    );
}

#[test]
fn yield_on_return() {
    check_interrupt(
        r###"local function f() local a <close> = setmetatable({}, {__close=function() interrupt() end}) return 'a',nil,'c' end print(f())"###,
        "--interrupt--\na\tnil\tc\n",
        None,
    );
}

#[test]
fn yield_then_error() {
    check_interrupt(
        r###"print(pcall(function() local a <close> = setmetatable({}, {__close=function(self,e) print('close',e) end}) interrupt() error('bad',0) end))"###,
        "--interrupt--\nclose\tbad\nfalse\tbad\n",
        None,
    );
}

#[test]
fn yield_in_error_close() {
    check_interrupt(
        r###"print(pcall(function() local a <close> = setmetatable({}, {__close=function(self,e) print('close',e) interrupt() print('closed') end}) interrupt() error('bad',0) end))"###,
        "--interrupt--\nclose\tbad\n--interrupt--\nclosed\nfalse\tbad\n",
        None,
    );
}

#[test]
fn yield_then_close_error() {
    check_interrupt(
        r###"print(pcall(function() local a <close> = setmetatable({}, {__close=function(self,e) print('last',e) end}) local b <close> = setmetatable({}, {__close=function() interrupt() error('bad',0) end}) end))"###,
        "--interrupt--\nlast\tbad\nfalse\tbad\n",
        None,
    );
}
