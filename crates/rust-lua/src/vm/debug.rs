//! Error messages, positions, function names and tracebacks (`ldebug.c`
//! and `luaL_traceback` of `lauxlib.c`).
//!
//! The error helpers build the reference messages and return the error, so
//! callers write `return Err(self.typeerror(...))`. Each faulty value comes
//! with a [`ValueRef`] telling where the interpreter read it. If that is a
//! register or an upvalue of the running Lua function, the message
//! describes the variable (`varinfo`): ` (global 'x')`, ` (local 'x')`,
//! ` (upvalue 'x')`, ` (field 'x')`, ` (method 'm')` or ` (constant 'x')`.
//! The name comes from symbolic execution of the bytecode, as in the
//! reference (`getobjname`): the instruction that last set the register
//! before the current one tells where the value came from.
//!
//! The same symbolic execution names called functions from the calling
//! instruction (`funcnamefromcode`): call errors (`attempt to call a nil
//! value (global 'f')`), tracebacks and argument errors use it.

use alloc::rc::Rc;
use alloc::vec::Vec;

use super::{LuaError, State};
use crate::chunkid::chunk_id;
use crate::compile::opcodes::{
    OpCode, TagMethod, arg_a, arg_ax, arg_b, arg_bx, arg_c, arg_sj, get_opcode,
};
use crate::compile::proto::{Constant, Proto};
use crate::heap::Gc;
use crate::number::{F2I, Number, float_to_int, push_integer};
use crate::table::Table;
use crate::value::{ProtoData, Thread, Value, cist};

/// The levels shown at the top of a long traceback (`LEVELS1`).
const LEVELS1: isize = 10;

/// The levels shown at the bottom of a long traceback (`LEVELS2`).
const LEVELS2: isize = 11;

/// What a name found by symbolic execution is (the `namewhat` strings):
/// `global`, `local`, `method`, `field`, `upvalue`, `constant`,
/// `metamethod` or `for iterator`, and the name.
pub(crate) type ObjName = (&'static str, Vec<u8>);

/// What kind of function a frame runs (`lua_Debug.what`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FuncKind {
    /// The main chunk (`main`).
    Main,
    /// Any other Lua function (`Lua`).
    Lua,
    /// A Rust function (`C`).
    Rust,
}

/// What a traceback shows about a frame (`lua_getinfo` with `Slnt`).
#[derive(Debug, Clone)]
pub(crate) struct FrameInfo {
    /// The printable chunk name (`short_src`), `[C]` for Rust functions.
    pub(crate) short_src: Vec<u8>,
    /// The line being run, for Lua functions (`currentline`).
    pub(crate) current_line: Option<u32>,
    pub(crate) kind: FuncKind,
    /// The line where the function is defined (`linedefined`).
    pub(crate) line_defined: u32,
    /// The function's name from the calling instruction (`namewhat` and
    /// `name`).
    pub(crate) name: Option<ObjName>,
    /// Whether the frame was entered by a tail call (`istailcall`).
    pub(crate) is_tail_call: bool,
    /// How many `__call` metamethods put arguments before the original
    /// ones (`extraargs`).
    pub(crate) extra_args: u32,
    /// The function itself.
    pub(crate) func: Value,
}

/// Where the interpreter read a value, for variable descriptions in error
/// messages (the pointer that `varinfo` receives in the reference).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ValueRef {
    /// The stack slot with this index (`instack`).
    Stack(usize),
    /// The upvalue with this index of the running Lua function.
    Upvalue(usize),
    /// Anywhere else (a constant operand, a temporary).
    Other,
}

impl State {
    /// The line of the instruction that frame `ci` of thread `th` is
    /// running (`getcurrentline`), for a Lua frame.
    pub(crate) fn current_line(&self, th: &Thread, ci: usize) -> Option<u32> {
        let frame = th.frames.get(ci)?;
        if !frame.is_lua() {
            return None;
        }
        let Value::LuaFunction(f) = th.stack[frame.func] else {
            return None;
        };
        let data = &self.heap.get(f).ok()?.data;
        let pc = frame.savedpc.checked_sub(1)? as usize; // `currentpc`
        data.proto.line(pc)
    }

    /// The position `chunk:line:` of frame `ci`, if it runs a Lua function
    /// (part of `luaG_addinfo`). Without line information the line is -1,
    /// and without a source (a stripped chunk) the position is `?:?:`.
    pub(crate) fn position(&self, ci: usize) -> Option<Vec<u8>> {
        let frame = self.thread.frames.get(ci)?;
        if !frame.is_lua() {
            return None;
        }
        let Value::LuaFunction(f) = self.thread.stack[frame.func] else {
            return None;
        };
        let data = &self.heap.get(f).ok()?.data;
        let Some(source) = &data.proto.source else {
            return Some(b"?:?:".to_vec());
        };
        let mut pos = chunk_id(source);
        pos.push(b':');
        let line = self.current_line(&self.thread, ci);
        push_integer(&mut pos, line.map_or(-1, i64::from));
        pos.push(b':');
        Some(pos)
    }

    /// The position `chunk:line: ` of the function `level` levels up the
    /// call stack, or nothing if that is not a Lua function or its line is
    /// unknown (`luaL_where`). Level 0 is the running function, level 1 the
    /// function that called it.
    pub(crate) fn where_(&self, level: usize) -> Vec<u8> {
        let Some(ci) = self.thread.frames.len().checked_sub(1 + level) else {
            return Vec::new();
        };
        let Some(line) = self.current_line(&self.thread, ci).filter(|&l| l > 0) else {
            return Vec::new();
        };
        let Some(data) = self.lua_data(&self.thread, ci) else {
            return Vec::new();
        };
        let mut pos = chunk_id(data.proto.source_name());
        pos.push(b':');
        push_integer(&mut pos, i64::from(line));
        pos.extend_from_slice(b": ");
        pos
    }

    /// A runtime error with `msg`, prefixed with the position of the
    /// running function if it is a Lua function (`luaG_runerror`). The
    /// message handler runs before it is returned.
    pub(crate) fn runerror(&mut self, msg: impl AsRef<[u8]>) -> LuaError {
        // The message uses memory (`luaC_checkGC`).
        if let Err(e) = self.check_gc() {
            return e;
        }
        let msg = msg.as_ref();
        let ci = self.thread.frames.len() - 1;
        let text = match self.position(ci) {
            Some(mut pos) => {
                pos.push(b' ');
                pos.extend_from_slice(msg);
                pos
            }
            None => msg.to_vec(),
        };
        let s = self.heap.new_string(&text);
        self.error_msg(Value::String(s))
    }

    /// The name of the type of `v` for messages: the `__name` field of its
    /// metatable if that is a string, else the basic type name
    /// (`luaT_objtypename`).
    pub(crate) fn obj_type_name(&mut self, v: Value) -> Vec<u8> {
        let mt = match v {
            Value::Table(t) => self.heap.get(t).ok().and_then(|t| t.metatable()),
            Value::Userdata(u) => self.heap.get(u).ok().and_then(|u| u.metatable),
            _ => None,
        };
        if let Some(mt) = mt {
            let key = Value::String(self.heap.new_string(b"__name"));
            if let Ok(Value::String(name)) = self.heap.table_get(mt, key) {
                if let Ok(name) = self.heap.get(name) {
                    return name.as_bytes().to_vec();
                }
            }
        }
        v.type_name().as_bytes().to_vec()
    }

    /// The variable description of a faulty value, read from `at` by the
    /// running function (`varinfo`), or nothing.
    pub(crate) fn varinfo(&mut self, _v: Value, at: ValueRef) -> Vec<u8> {
        let ci = self.thread.frames.len() - 1;
        let Some(data) = self.lua_data(&self.thread, ci) else {
            return Vec::new();
        };
        let p = &data.proto;
        let frame = &self.thread.frames[ci];
        let name = match at {
            // Only `OP_GETTABUP` and `OP_SETTABUP` use an upvalue directly
            // (`getupvalname`).
            ValueRef::Upvalue(n) => Some(("upvalue", upval_name(p, n))),
            ValueRef::Stack(slot) => {
                let base = frame.func + 1;
                // `instack`: a register of the running function.
                if (base..frame.top).contains(&slot) {
                    get_obj_name(p, current_pc(frame.savedpc), slot - base)
                } else {
                    None
                }
            }
            ValueRef::Other => None,
        };
        format_varinfo(name)
    }

    /// `attempt to <op> a <type> value<extra>` (`typeerror`).
    fn typeerror_with(&mut self, v: Value, op: &str, extra: &[u8]) -> LuaError {
        let mut msg = Vec::new();
        msg.extend_from_slice(b"attempt to ");
        msg.extend_from_slice(op.as_bytes());
        msg.extend_from_slice(b" a ");
        msg.extend_from_slice(&self.obj_type_name(v));
        msg.extend_from_slice(b" value");
        msg.extend_from_slice(extra);
        self.runerror(msg)
    }

    /// An operation on a value of the wrong type (`luaG_typeerror`).
    pub(crate) fn typeerror(&mut self, v: Value, at: ValueRef, op: &str) -> LuaError {
        let extra = self.varinfo(v, at);
        self.typeerror_with(v, op, &extra)
    }

    /// A call of a value that cannot be called (`luaG_callerror`).
    ///
    /// The name comes from the calling instruction of the running frame
    /// (`funcnamefromcall`), else from where the value was read.
    pub(crate) fn callerror(&mut self, v: Value, at: ValueRef) -> LuaError {
        let ci = self.thread.frames.len() - 1;
        let extra = match self.func_name_from_call(&self.thread, ci) {
            Some(name) => format_varinfo(Some(name)),
            None => self.varinfo(v, at),
        };
        self.typeerror_with(v, "call", &extra)
    }

    /// A `for` loop value that is not a number (`luaG_forerror`).
    pub(crate) fn forerror(&mut self, v: Value, what: &str) -> LuaError {
        let mut msg = Vec::new();
        msg.extend_from_slice(b"bad 'for' ");
        msg.extend_from_slice(what.as_bytes());
        msg.extend_from_slice(b" (number expected, got ");
        msg.extend_from_slice(&self.obj_type_name(v));
        msg.push(b')');
        self.runerror(msg)
    }

    /// A concatenation of a value that is neither a string nor a number
    /// (`luaG_concaterror`).
    pub(crate) fn concaterror(&mut self, p1: (Value, ValueRef), p2: (Value, ValueRef)) -> LuaError {
        let (v, at) = if is_string_or_number(p1.0) { p2 } else { p1 };
        self.typeerror(v, at, "concatenate")
    }

    /// An arithmetic or bitwise operation on a value that is not a number
    /// (`luaG_opinterror`).
    pub(crate) fn opinterror(
        &mut self,
        p1: (Value, ValueRef),
        p2: (Value, ValueRef),
        msg: &str,
    ) -> LuaError {
        let (v, at) = if is_number(p1.0) { p2 } else { p1 };
        self.typeerror(v, at, msg)
    }

    /// A bitwise operation on a number without an integer value
    /// (`luaG_tointerror`).
    pub(crate) fn tointerror(&mut self, p1: (Value, ValueRef), p2: (Value, ValueRef)) -> LuaError {
        let (v, at) = if to_integer_ns(p1.0).is_none() {
            p1
        } else {
            p2
        };
        let mut msg = b"number".to_vec();
        msg.extend_from_slice(&self.varinfo(v, at));
        msg.extend_from_slice(b" has no integer representation");
        self.runerror(msg)
    }

    /// A comparison of values that cannot be compared (`luaG_ordererror`).
    pub(crate) fn ordererror(&mut self, p1: Value, p2: Value) -> LuaError {
        let t1 = self.obj_type_name(p1);
        let t2 = self.obj_type_name(p2);
        let mut msg = Vec::new();
        if t1 == t2 {
            msg.extend_from_slice(b"attempt to compare two ");
            msg.extend_from_slice(&t1);
            msg.extend_from_slice(b" values");
        } else {
            msg.extend_from_slice(b"attempt to compare ");
            msg.extend_from_slice(&t1);
            msg.extend_from_slice(b" with ");
            msg.extend_from_slice(&t2);
        }
        self.runerror(msg)
    }

    /// A `global` declaration of a global that already has a value
    /// (`luaG_errnnil`). `name` is the constant with the global's name, if
    /// the instruction could name it.
    pub(crate) fn errnnil(&mut self, name: Option<Value>) -> LuaError {
        let mut msg = b"global '".to_vec();
        match name {
            Some(Value::String(s)) => match self.heap.get(s) {
                Ok(s) => msg.extend_from_slice(s.as_bytes()),
                Err(e) => return e.into(),
            },
            _ => msg.push(b'?'),
        }
        msg.extend_from_slice(b"' already defined");
        self.runerror(msg)
    }
}

impl State {
    // ------------------------------------------------------------------
    // Frames and function names
    // ------------------------------------------------------------------

    /// The prototype of frame `ci` of thread `th`, if it runs a Lua
    /// function.
    pub(crate) fn lua_data(&self, th: &Thread, ci: usize) -> Option<Rc<ProtoData>> {
        let frame = th.frames.get(ci)?;
        if !frame.is_lua() {
            return None;
        }
        match th.stack[frame.func] {
            Value::LuaFunction(f) => Some(self.heap.get(f).ok()?.data.clone()),
            _ => None,
        }
    }

    /// The thread `co`: the running one or one in the heap. Its frames
    /// are what the debug library inspects for a `thread` argument.
    pub(crate) fn thread_of(&self, co: Gc<Thread>) -> Result<&Thread, LuaError> {
        if co == self.thread_ref {
            Ok(&self.thread)
        } else {
            Ok(self.heap.get(co)?)
        }
    }

    /// The frame `level` levels up the call stack of the running thread
    /// (`lua_getstack`): level 0 is the running function. The base frame
    /// does not count.
    pub(crate) fn level_frame(&self, level: usize) -> Option<usize> {
        level_frame(&self.thread, level)
    }

    /// The name of the function that frame `ci` of `th` runs, from the
    /// instruction of frame `ci` that called it (`funcnamefromcall`). A
    /// frame running a hook (`cist::HOOKED`) calls `hook '?'`, a frame
    /// running a finalizer call (`cist::FIN`) is named `metamethod
    /// '__gc'`, as the reference reports them. Only Lua frames call by
    /// instructions.
    pub(crate) fn func_name_from_call(&self, th: &Thread, ci: usize) -> Option<ObjName> {
        let status = th.frames.get(ci)?.status;
        if status & cist::HOOKED != 0 {
            return Some(("hook", b"?".to_vec()));
        }
        if status & cist::FIN != 0 {
            return Some(("metamethod", b"__gc".to_vec()));
        }
        let data = self.lua_data(th, ci)?;
        let pc = current_pc(th.frames[ci].savedpc);
        func_name_from_code(&data.proto, pc)
    }

    /// The name of the function frame `ci` of `th` runs, from its caller
    /// (`getfuncname`). A tail call leaves no caller to ask.
    pub(crate) fn func_name(&self, th: &Thread, ci: usize) -> Option<ObjName> {
        let frame = th.frames.get(ci)?;
        if ci == 0 || frame.status & cist::TAIL != 0 {
            return None;
        }
        self.func_name_from_call(th, ci - 1)
    }

    /// What a traceback shows about frame `ci` of `th` (`lua_getinfo` with
    /// `Slnt`).
    pub(crate) fn frame_info(&self, th: &Thread, ci: usize) -> FrameInfo {
        let frame = th.frames[ci];
        let func = th.stack[frame.func];
        let lua = match func {
            Value::LuaFunction(f) => self.heap.get(f).ok().map(|f| f.data.clone()),
            _ => None,
        };
        let (short_src, kind, line_defined) = match &lua {
            Some(data) => {
                let p = &data.proto;
                let kind = if p.linedefined == 0 {
                    FuncKind::Main
                } else {
                    FuncKind::Lua
                };
                (chunk_id(p.source_name()), kind, p.linedefined)
            }
            None => (b"[C]".to_vec(), FuncKind::Rust, 0),
        };
        FrameInfo {
            short_src,
            current_line: self.current_line(th, ci),
            kind,
            line_defined,
            name: self.func_name(th, ci),
            is_tail_call: frame.status & cist::TAIL != 0,
            extra_args: u32::from(frame.status & cist::CCMT),
            func,
        }
    }

    /// The name under which `f` is reachable from the loaded modules
    /// (`pushglobalfuncname`): `registry._LOADED` (`LUA_LOADED_TABLE`),
    /// searched two levels deep, without a `_G.` prefix. Without the
    /// package library (#10) there is no such table and no name.
    pub(crate) fn global_func_name(&mut self, f: Value) -> Result<Option<Vec<u8>>, LuaError> {
        let key = Value::String(self.heap.new_string(b"_LOADED"));
        let Value::Table(loaded) = self.heap.table_get(self.registry, key)? else {
            return Ok(None);
        };
        Ok(self
            .find_field(loaded, f, 2)?
            .map(|name| match name.strip_prefix(b"_G.") {
                Some(rest) => rest.to_vec(),
                None => name,
            }))
    }

    /// The string key under which `t` holds `f`, directly or in a table
    /// field, `level` tables deep (`findfield`).
    fn find_field(&self, t: Gc<Table>, f: Value, level: u32) -> Result<Option<Vec<u8>>, LuaError> {
        if level == 0 {
            return Ok(None);
        }
        let mut key = Value::Nil;
        while let Some((k, v)) = self.heap.table_next(t, key)? {
            key = k;
            let Value::String(name) = k else {
                continue; // ignore non-string keys
            };
            if self.heap.raw_equal(v, f)? {
                return Ok(Some(self.heap.get(name)?.as_bytes().to_vec()));
            }
            if let Value::Table(inner) = v {
                if let Some(field) = self.find_field(inner, f, level - 1)? {
                    let mut full = self.heap.get(name)?.as_bytes().to_vec();
                    full.push(b'.');
                    full.extend_from_slice(&field);
                    return Ok(Some(full));
                }
            }
        }
        Ok(None)
    }

    // ------------------------------------------------------------------
    // Tracebacks
    // ------------------------------------------------------------------

    /// A traceback of the running thread from `level` up
    /// (`luaL_traceback`), after `msg` and a newline if there is a
    /// message. Stacks with more than 21 levels to show are shortened to
    /// the first 10 and the last 11.
    ///
    /// For `debug.traceback` and the standalone interpreter's message
    /// handler (#16).
    pub(crate) fn traceback(
        &mut self,
        msg: Option<&[u8]>,
        level: usize,
    ) -> Result<Vec<u8>, LuaError> {
        let level = i64::try_from(level).unwrap_or(i64::MAX);
        self.traceback_of(self.thread_ref, msg, level)
    }

    /// [`traceback`](Self::traceback) of thread `co` (`luaL_traceback` with
    /// `L1`), for `debug.traceback(co)`. A negative `level` shows no
    /// levels, as `lua_getstack` finds none.
    pub(crate) fn traceback_of(
        &mut self,
        co: Gc<Thread>,
        msg: Option<&[u8]>,
        level: i64,
    ) -> Result<Vec<u8>, LuaError> {
        let mut buf = Vec::new();
        if let Some(msg) = msg {
            buf.extend_from_slice(msg);
            buf.push(b'\n');
        }
        buf.extend_from_slice(b"stack traceback:");
        // `lastlevel`: the deepest level there is.
        let last = self.thread_of(co)?.frames.len().saturating_sub(2) as isize;
        let mut level =
            isize::try_from(level).unwrap_or(if level < 0 { isize::MIN } else { isize::MAX });
        let mut limit2show = if last.saturating_sub(level) > LEVELS1 + LEVELS2 {
            LEVELS1
        } else {
            -1
        };
        loop {
            let info = {
                let th = self.thread_of(co)?;
                let Some(ci) = usize::try_from(level).ok().and_then(|l| level_frame(th, l)) else {
                    break;
                };
                level += 1;
                let skip = limit2show == 0;
                limit2show -= 1;
                if skip {
                    let n = last - level - LEVELS2 + 1; // levels to skip
                    buf.extend_from_slice(b"\n\t...\t(skipping ");
                    push_integer(&mut buf, n as i64);
                    buf.extend_from_slice(b" levels)");
                    level += n;
                    continue;
                }
                self.frame_info(th, ci)
            };
            buf.extend_from_slice(b"\n\t");
            buf.extend_from_slice(&info.short_src);
            buf.push(b':');
            if let Some(line) = info.current_line.filter(|&l| l > 0) {
                push_integer(&mut buf, i64::from(line));
                buf.push(b':');
            }
            buf.extend_from_slice(b" in ");
            self.push_func_name(&mut buf, &info)?;
            if info.is_tail_call {
                buf.extend_from_slice(b"\n\t(...tail calls...)");
            }
        }
        Ok(buf)
    }

    /// How a traceback names a function (`pushfuncname`).
    fn push_func_name(&mut self, buf: &mut Vec<u8>, info: &FrameInfo) -> Result<(), LuaError> {
        if let Some((what, name)) = &info.name {
            buf.extend_from_slice(what.as_bytes());
            buf.extend_from_slice(b" '");
            buf.extend_from_slice(name);
            buf.push(b'\'');
        } else if info.kind == FuncKind::Main {
            buf.extend_from_slice(b"main chunk");
        } else if let Some(name) = self.global_func_name(info.func)? {
            buf.extend_from_slice(b"function '");
            buf.extend_from_slice(&name);
            buf.push(b'\'');
        } else if info.kind == FuncKind::Lua {
            buf.extend_from_slice(b"function <");
            buf.extend_from_slice(&info.short_src);
            buf.push(b':');
            push_integer(buf, i64::from(info.line_defined));
            buf.push(b'>');
        } else {
            buf.push(b'?');
        }
        Ok(())
    }
}

// ----------------------------------------------------------------------
// Symbolic execution
// ----------------------------------------------------------------------

/// The frame `level` levels up the call stack of `th` (`lua_getstack`):
/// level 0 is the running function. The base frame does not count.
pub(crate) fn level_frame(th: &Thread, level: usize) -> Option<usize> {
    let n = th.frames.len();
    (level < n - 1).then(|| n - 1 - level)
}

/// The index of the running instruction from a frame's `savedpc`
/// (`currentpc`).
pub(crate) fn current_pc(savedpc: u32) -> usize {
    savedpc.saturating_sub(1) as usize
}

/// ` (<kind> '<name>')`, or nothing without a name (`formatvarinfo`).
fn format_varinfo(name: Option<ObjName>) -> Vec<u8> {
    let Some((kind, name)) = name else {
        return Vec::new();
    };
    let mut buf = b" (".to_vec();
    buf.extend_from_slice(kind.as_bytes());
    buf.extend_from_slice(b" '");
    buf.extend_from_slice(&name);
    buf.extend_from_slice(b"')");
    buf
}

/// The name of the `local_number`-th (from 1) local variable active at
/// instruction `pc` (`luaF_getlocalname`).
pub(crate) fn local_name(p: &Proto, local_number: usize, pc: usize) -> Option<&[u8]> {
    let mut n = local_number;
    for var in p.locvars.iter().take_while(|v| v.startpc as usize <= pc) {
        if pc < var.endpc as usize {
            // The variable is active.
            n -= 1;
            if n == 0 {
                return Some(&var.name);
            }
        }
    }
    None
}

/// The name of upvalue `uv` (`upvalname`).
fn upval_name(p: &Proto, uv: usize) -> Vec<u8> {
    match p.upvalues.get(uv).and_then(|desc| desc.name.as_deref()) {
        Some(name) => name.to_vec(),
        None => b"?".to_vec(),
    }
}

/// The last instruction before `lastpc` that changed register `reg`, if
/// it is sure to have run (`findsetreg`): code that a jump before
/// `lastpc` can skip does not count.
fn find_set_reg(p: &Proto, mut lastpc: usize, reg: usize) -> Option<usize> {
    if matches!(
        get_opcode(p.code[lastpc]),
        OpCode::MmBin | OpCode::MmBinI | OpCode::MmBinK
    ) {
        lastpc -= 1; // the previous instruction was not actually executed
    }
    let mut setreg = None;
    let mut jmptarget = 0; // any code before this address is conditional
    for (pc, &i) in p.code.iter().enumerate().take(lastpc) {
        let op = get_opcode(i);
        let a = arg_a(i) as usize;
        let change = match op {
            OpCode::LoadNil => (a..=a + arg_b(i) as usize).contains(&reg),
            OpCode::TForCall => reg >= a + 2,
            OpCode::Call | OpCode::TailCall => reg >= a, // all registers above the base
            OpCode::Jmp => {
                let dest = (pc + 1).wrapping_add_signed(arg_sj(i) as isize);
                // A forward jump within the code before `lastpc`.
                if dest <= lastpc && dest > jmptarget {
                    jmptarget = dest;
                }
                false
            }
            _ => op.test_a_mode() && reg == a,
        };
        if change {
            setreg = (pc >= jmptarget).then_some(pc);
        }
    }
    setreg
}

/// The name of constant `index` if it is a string (`kname`): the kind
/// `constant`, else no kind and the name `?`.
fn kname(p: &Proto, index: usize) -> (Option<&'static str>, Vec<u8>) {
    match p.constants.get(index) {
        Some(Constant::Str(s)) => (Some("constant"), s.to_vec()),
        _ => (None, b"?".to_vec()),
    }
}

/// A name for register `reg` at instruction `*pc` without table accesses
/// (`basicgetobjname`): a local variable, or what the instruction that set
/// the register copied (another register, an upvalue or a constant).
/// `*pc` becomes that instruction, or `None` if there is none.
fn basic_get_obj_name(p: &Proto, pc: &mut Option<usize>, reg: usize) -> Option<ObjName> {
    let at = (*pc)?;
    if let Some(name) = local_name(p, reg + 1, at) {
        return Some(("local", name.to_vec()));
    }
    // Symbolic execution.
    *pc = find_set_reg(p, at, reg);
    let set = (*pc)?;
    let i = p.code[set];
    match get_opcode(i) {
        OpCode::Move => {
            let b = arg_b(i) as usize; // a move from `b` to `a`
            if b < arg_a(i) as usize {
                return basic_get_obj_name(p, pc, b);
            }
            None
        }
        OpCode::GetUpval => Some(("upvalue", upval_name(p, arg_b(i) as usize))),
        OpCode::LoadK => named(kname(p, arg_bx(i) as usize)),
        OpCode::LoadKX => named(kname(p, arg_ax(p.code[set + 1]) as usize)),
        _ => None,
    }
}

/// A name with a kind, if there is one.
fn named((kind, name): (Option<&'static str>, Vec<u8>)) -> Option<ObjName> {
    kind.map(|kind| (kind, name))
}

/// The name of register `c` used as a key: a constant's name, else `?`
/// (`rname`).
fn rname(p: &Proto, pc: usize, c: usize) -> Vec<u8> {
    match basic_get_obj_name(p, &mut Some(pc), c) {
        Some(("constant", name)) => name,
        _ => b"?".to_vec(),
    }
}

/// Whether the table that instruction `i` at `pc` indexes is `_ENV`:
/// then the key is a `global`, else a `field` (`isEnv`). `isup` if the
/// table is an upvalue.
fn is_env(p: &Proto, pc: usize, i: u32, isup: bool) -> &'static str {
    let t = arg_b(i) as usize;
    let name = if isup {
        Some(upval_name(p, t))
    } else {
        // It must be a local variable (here or in an enclosing function).
        match basic_get_obj_name(p, &mut Some(pc), t) {
            Some(("local" | "upvalue", name)) => Some(name),
            _ => None,
        }
    };
    if name.as_deref() == Some(b"_ENV") {
        "global"
    } else {
        "field"
    }
}

/// A name for register `reg` at instruction `lastpc`, including table
/// accesses (`getobjname`).
pub(crate) fn get_obj_name(p: &Proto, lastpc: usize, reg: usize) -> Option<ObjName> {
    let mut pc = Some(lastpc);
    if let Some(name) = basic_get_obj_name(p, &mut pc, reg) {
        return Some(name);
    }
    let pc = pc?;
    let i = p.code[pc];
    match get_opcode(i) {
        OpCode::GetTabUp => {
            let (_, name) = kname(p, arg_c(i) as usize);
            Some((is_env(p, pc, i, true), name))
        }
        // `OP_GETVARG` reads the vararg table like `OP_GETTABLE` (5.5.1).
        OpCode::GetTable | OpCode::GetVarg => {
            let name = rname(p, pc, arg_c(i) as usize);
            Some((is_env(p, pc, i, false), name))
        }
        OpCode::GetI => Some(("field", b"integer index".to_vec())),
        OpCode::GetField => {
            let (_, name) = kname(p, arg_c(i) as usize);
            Some((is_env(p, pc, i, false), name))
        }
        OpCode::OpSelf => {
            let (_, name) = kname(p, arg_c(i) as usize);
            Some(("method", name))
        }
        _ => None,
    }
}

/// The name of the function that instruction `pc` calls
/// (`funcnamefromcode`): from the called register for calls, `for
/// iterator`, or the metamethod an operation calls.
pub(crate) fn func_name_from_code(p: &Proto, pc: usize) -> Option<ObjName> {
    let i = p.code[pc];
    let tm = match get_opcode(i) {
        OpCode::Call | OpCode::TailCall => return get_obj_name(p, pc, arg_a(i) as usize),
        OpCode::TForCall => return Some(("for iterator", b"for iterator".to_vec())),
        // Other instructions can call through metamethods.
        OpCode::OpSelf | OpCode::GetTabUp | OpCode::GetTable | OpCode::GetI | OpCode::GetField => {
            TagMethod::Index
        }
        OpCode::SetTabUp | OpCode::SetTable | OpCode::SetI | OpCode::SetField => {
            TagMethod::NewIndex
        }
        OpCode::MmBin | OpCode::MmBinI | OpCode::MmBinK => *TagMethod::ALL.get(arg_c(i) as usize)?,
        OpCode::Unm => TagMethod::Unm,
        OpCode::BNot => TagMethod::BNot,
        OpCode::Len => TagMethod::Len,
        OpCode::Concat => TagMethod::Concat,
        OpCode::Eq => TagMethod::Eq,
        // `OP_EQI` and `OP_EQK` call no metamethods.
        OpCode::Lt | OpCode::LtI | OpCode::GtI => TagMethod::Lt,
        OpCode::Le | OpCode::LeI | OpCode::GeI => TagMethod::Le,
        OpCode::Close | OpCode::Return => TagMethod::Close,
        _ => return None,
    };
    Some(("metamethod", super::tm_name(tm).as_bytes()[2..].to_vec()))
}

/// Whether `v` is a number (`ttisnumber`).
pub(crate) fn is_number(v: Value) -> bool {
    matches!(v, Value::Integer(_) | Value::Float(_))
}

/// Whether `v` is a string or can be converted to one (`ttisstring ||
/// cvt2str`).
pub(crate) fn is_string_or_number(v: Value) -> bool {
    matches!(v, Value::String(_)) || is_number(v)
}

/// The integer value of `v` without string coercion (`tointegerns` with
/// `LUA_FLOORN2I`, which is `F2Ieq`).
pub(crate) fn to_integer_ns(v: Value) -> Option<i64> {
    match v {
        Value::Integer(i) => Some(i),
        Value::Float(f) => float_to_int(f, F2I::Exact),
        _ => None,
    }
}

/// The value of a number as a [`Number`].
pub(crate) fn as_number(v: Value) -> Option<Number> {
    match v {
        Value::Integer(i) => Some(Number::Int(i)),
        Value::Float(f) => Some(Number::Float(f)),
        _ => None,
    }
}
