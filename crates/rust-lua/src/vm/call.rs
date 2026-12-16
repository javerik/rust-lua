//! Calls and returns (the call parts of `ldo.c`), and varargs (the vararg
//! parts of `ltm.c`).

use super::{LUA_MINSTACK, LuaError, State, ValueRef};
use crate::compile::proto::PF_VATAB;
use crate::table::Table;
use crate::value::{CallInfo, ProtoData, Value, cist};

impl State {
    /// Moves `nres` results from the top to `res` and leaves `wanted` of
    /// them there, adjusting with `nil` (`moveresults` and
    /// `genmoveresults`). `wanted` is -1 for all results. The top is then
    /// after the last result.
    #[inline]
    pub(super) fn move_results(
        &mut self,
        res: usize,
        nres: usize,
        wanted: i32,
    ) -> Result<(), LuaError> {
        let th = &mut self.thread;
        match wanted {
            0 => th.top = res,
            1 => {
                th.stack[res] = if nres == 0 {
                    Value::Nil
                } else {
                    th.stack[th.top - nres]
                };
                th.top = res + 1;
            }
            _ => {
                // #38: close to-be-closed variables first if the frame has
                // any (`CIST_TBC`).
                let wanted = if wanted < 0 { nres } else { wanted as usize };
                let first = th.top - nres;
                let n = nres.min(wanted);
                th.stack.copy_within(first..first + n, res);
                th.stack[res + n..res + wanted].fill(Value::Nil);
                th.top = res + wanted;
            }
        }
        Ok(())
    }

    /// Finishes a call: moves the `nres` results on top of the stack to the
    /// function's slot and returns to the caller's frame (`luaD_poscall`).
    #[inline]
    pub(crate) fn poscall(&mut self, ci: usize, nres: usize) -> Result<(), LuaError> {
        if self.thread.hooks.mask != 0 {
            self.hook_return(ci, nres)?;
        }
        let (func, nresults) = {
            let frame = &self.thread.frames[ci];
            (frame.func, i32::from(frame.nresults))
        };
        self.move_results(func, nres, nresults)?;
        self.thread.frames.truncate(ci);
        self.thread.clear_cont_from(ci);
        Ok(())
    }

    /// The `__call` metamethod of the value at `func`, inserted as the
    /// function to call (`tryfuncTM`). Returns `status` with the `__call`
    /// count incremented.
    fn try_func_tm(&mut self, func: usize, status: u16) -> Result<u16, LuaError> {
        let f = self.thread.stack[func];
        let tm = self.get_tm(f, crate::compile::opcodes::TagMethod::Call)?;
        if tm.is_nil() {
            return Err(self.callerror(f, ValueRef::Stack(func)));
        }
        let top = self.thread.top;
        self.thread.stack.copy_within(func..top, func + 1);
        self.thread.stack[func] = tm;
        self.thread.top += 1;
        if status & cist::CCMT == cist::CCMT {
            return Err(self.runerror("'__call' chain too long"));
        }
        Ok(status + cist::CCMT_ONE)
    }

    /// Fast path for calling a Rust function from unhooked `exec_fast`
    /// (`FastExit::RustCall`).
    #[cfg_attr(not(debug_assertions), inline(always))]
    pub(super) fn precall_rust_fast(
        &mut self,
        h: crate::heap::Gc<crate::value::RustFunction>,
        func: usize,
        nresults: i32,
        status: u16,
    ) -> Result<(), LuaError> {
        let (f, has_closure) = {
            let function = self.heap.get(h)?;
            (function.func, function.closure.is_some())
        };
        self.precall_rust_resolved(h, f, has_closure, func, nresults, status)
    }

    /// Body of [`precall_rust_fast`](Self::precall_rust_fast) when the caller
    /// already resolved `h` from the heap (e.g. to check for `aux_wrap`, #162).
    #[cfg_attr(not(debug_assertions), inline(always))]
    pub(super) fn precall_rust_resolved(
        &mut self,
        h: crate::heap::Gc<crate::value::RustFunction>,
        f: crate::value::RustFn,
        has_closure: bool,
        func: usize,
        nresults: i32,
        status: u16,
    ) -> Result<(), LuaError> {
        let top = self.thread.top;
        if self.thread.stack.len() <= top + LUA_MINSTACK + super::stack::EXTRA_STACK {
            self.grow_stack(LUA_MINSTACK)?;
        }
        let ci = self.thread.frames.len();
        self.thread.push_frame(CallInfo::rust(
            func,
            top + LUA_MINSTACK,
            nresults,
            status | cist::C,
        ));
        self.check_gc()?;
        let n = if has_closure {
            let closure = self.heap.get(h)?.closure.clone().unwrap();
            closure(self)?
        } else {
            f(self)?
        };
        let th = &mut *self.thread;
        if th.hooks.mask == 0 && th.continuations.is_empty() {
            if nresults == 1 && n == 1 {
                th.stack[func] = th.stack[th.top - 1];
                th.top = func + 1;
                th.frames.truncate(ci);
                return Ok(());
            } else if nresults == 2 && n == 2 {
                let first = th.top - 2;
                th.stack[func] = th.stack[first];
                th.stack[func + 1] = th.stack[first + 1];
                th.top = func + 2;
                th.frames.truncate(ci);
                return Ok(());
            } else if nresults == 0 {
                th.top = func;
                th.frames.truncate(ci);
                return Ok(());
            }
        }
        self.poscall(ci, n)
    }

    /// Calls the Rust function at `func` with the arguments above it
    /// (`precallC`). Returns the number of results, which `poscall` has
    /// moved to `func`.
    #[cfg_attr(not(debug_assertions), inline(always))]
    pub(super) fn precall_rust(
        &mut self,
        func: usize,
        nresults: i32,
        status: u16,
    ) -> Result<usize, LuaError> {
        let Value::RustFunction(h) = self.thread.stack[func] else {
            unreachable!("precall_rust on a value that is not a Rust function")
        };
        let (f, has_closure) = {
            let function = self.heap.get(h)?;
            (function.func, function.closure.is_some())
        };
        self.check_stack(LUA_MINSTACK)?;
        let top = self.thread.top;
        self.thread.push_frame(CallInfo::rust(
            func,
            top + LUA_MINSTACK,
            nresults,
            status | cist::C,
        ));
        // Like Lua 5.4 (`checkstackGCp`), a call of a Rust function is a
        // safe point; the arguments are below the frame top.
        self.check_gc()?;
        if self.thread.hooks.mask & crate::value::hook::MASKCALL != 0 {
            self.hook_rust_call(top - func - 1)?;
        }
        let ci = self.thread.frames.len() - 1;
        let n = if has_closure {
            let closure = self.heap.get(h)?.closure.clone().unwrap();
            closure(self)?
        } else {
            f(self)?
        };
        debug_assert!(
            n <= self.thread.top - (func + 1),
            "results above the arguments"
        );
        self.poscall(ci, n)?;
        Ok(n)
    }

    /// Prepares the call of the value at `func`, with the arguments up to
    /// the top, `nresults` results wanted (-1 for all) (`luaD_precall`).
    /// A Rust function is called right away and `None` returned, with the
    /// results at `func`. For a Lua function, the new frame is pushed and
    /// its index returned, for [`execute`](State::execute) to run.
    #[cfg_attr(not(debug_assertions), inline(always))]
    pub(crate) fn precall(
        &mut self,
        func: usize,
        nresults: i32,
    ) -> Result<Option<usize>, LuaError> {
        let mut status = 0;
        loop {
            match self.thread.stack[func] {
                Value::RustFunction(_) => {
                    self.precall_rust(func, nresults, status)?;
                    return Ok(None);
                }
                Value::LuaFunction(f) => {
                    // Read the sizes through a borrow: no `Rc` clone (#83).
                    let p = &self.heap.get(f)?.data.proto;
                    let fsize = usize::from(p.maxstacksize);
                    let nfixparams = usize::from(p.numparams);
                    self.check_stack(fsize)?;
                    let th = &mut *self.thread;
                    let narg = th.top - func - 1;
                    th.push_frame(CallInfo::lua(func, func + 1 + fsize, nresults, status));
                    if narg < nfixparams {
                        let missing = nfixparams - narg;
                        th.stack[th.top..th.top + missing].fill(Value::Nil);
                        th.top += missing;
                    }
                    return Ok(Some(th.frames.len() - 1));
                }
                _ => {
                    self.check_stack(1)?; // space for the metamethod
                    status = self.try_func_tm(func, status)?;
                }
            }
        }
    }

    /// Prepares a tail call from frame `ci` of the value at `func` with
    /// `narg1 - 1` arguments (`luaD_pretailcall`). `delta` is how far the
    /// frame's function slot moved for hidden varargs. A Lua function
    /// replaces the frame and `None` is returned; a Rust function is called
    /// and the number of its results returned.
    pub(crate) fn pretailcall(
        &mut self,
        ci: usize,
        func: usize,
        mut narg1: usize,
        delta: usize,
    ) -> Result<Option<usize>, LuaError> {
        let mut status = 0;
        loop {
            match self.thread.stack[func] {
                Value::RustFunction(_) => {
                    return self.precall_rust(func, -1, status).map(Some);
                }
                Value::LuaFunction(f) => {
                    let p = &self.heap.get(f)?.data.proto; // no `Rc` clone (#83)
                    let fsize = usize::from(p.maxstacksize);
                    let nfixparams = usize::from(p.numparams);
                    self.check_stack(fsize.saturating_sub(delta))?;
                    let th = &mut *self.thread;
                    let frame = &mut th.frames[ci];
                    frame.func -= delta; // restore `func` (if vararg)
                    let new_func = frame.func;
                    // Move the function and the arguments down.
                    th.stack.copy_within(func..func + narg1, new_func);
                    while narg1 <= nfixparams {
                        th.stack[new_func + narg1] = Value::Nil; // missing arguments
                        narg1 += 1;
                    }
                    frame.top = new_func + 1 + fsize;
                    frame.savedpc = 0;
                    frame.nextraargs = 0;
                    frame.status |= cist::TAIL;
                    th.top = new_func + narg1;
                    return Ok(None);
                }
                _ => {
                    self.check_stack(1)?; // space for the metamethod
                    status = self.try_func_tm(func, status)?;
                    narg1 += 1;
                }
            }
        }
    }

    /// Calls the value at `func` with the arguments up to the top, from
    /// Rust (`luaD_call`, `ccall`): a Lua function runs in a new run of the
    /// interpreter loop. The nesting is counted against
    /// [`State::max_c_calls`]. Afterwards the results are at `func`,
    /// `nresults` of them (all for -1), and the top is after them.
    pub(crate) fn call(&mut self, func: usize, nresults: i32) -> Result<(), LuaError> {
        self.thread.n_ccalls += 1;
        if self.thread.n_ccalls >= self.max_c_calls {
            self.check_stack(0)?; // free any use of the extra stack
            self.check_cstack()?;
        }
        #[cfg(all(not(debug_assertions), not(feature = "opcode-stats")))]
        if self.call_lua_fresh(func, nresults)? {
            self.thread.n_ccalls -= 1;
            return Ok(());
        }
        if let Some(ci) = self.precall(func, nresults)? {
            self.thread.frames[ci].status |= cist::FRESH;
            self.execute(ci)?;
        }
        self.thread.n_ccalls -= 1;
        Ok(())
    }

    /// [`call`](Self::call) without allowing a yield inside it
    /// (`luaD_callnoyield`): for Rust functions that call Lua without a
    /// continuation, and message handlers.
    pub(crate) fn call_noyield(&mut self, func: usize, nresults: i32) -> Result<(), LuaError> {
        self.thread.nny += 1;
        self.call(func, nresults)?;
        self.thread.nny -= 1;
        Ok(())
    }

    /// The error for too many nested calls (`luaE_checkcstack`): `C stack
    /// overflow` at the limit, and `error in error handling` if handling
    /// that error nests more than 10% further (`limit + limit / 10`, matching
    /// `LUAI_MAXCCALLS / 10 * 11` for multiples of 10 and preserving 10%
    /// headroom for every limit in `20..=200`).
    #[cold]
    pub(super) fn check_cstack(&mut self) -> Result<(), LuaError> {
        let limit = self.max_c_calls;
        if self.thread.n_ccalls == limit {
            Err(self.runerror("C stack overflow"))
        } else if self.thread.n_ccalls >= limit + limit / 10 {
            Err(self.error_in_error_handling())
        } else {
            Ok(())
        }
    }

    // ------------------------------------------------------------------
    // Varargs (`ltm.c`)
    // ------------------------------------------------------------------

    /// Prepares the varargs of a vararg function at the start of frame `ci`
    /// (`luaT_adjustvarargs`, `OP_VARARGPREP`). With a vararg table
    /// (`PF_VATAB`) the extra arguments go into a table in the vararg
    /// parameter's slot. Otherwise they stay hidden below a copy of the
    /// frame: the function and its fixed parameters are copied above them
    /// and the frame starts there (`buildhiddenargs`).
    pub(crate) fn adjust_varargs(&mut self, ci: usize, p: &ProtoData) -> Result<(), LuaError> {
        let proto = &p.proto;
        let func = self.thread.frames[ci].func;
        let totalargs = self.thread.top - func - 1;
        let nfixparams = usize::from(proto.numparams);
        let nextra = totalargs.saturating_sub(nfixparams);
        if proto.flag & PF_VATAB != 0 {
            self.create_vararg_table(func + nfixparams + 1, nextra)?;
            let th = &mut self.thread;
            th.top -= 1;
            th.stack[func + nfixparams + 1] = th.stack[th.top];
        } else {
            self.thread.frames[ci].nextraargs = nextra as u32;
            self.check_stack(usize::from(proto.maxstacksize) + 1)?;
            let th = &mut *self.thread;
            // Copy the function and the fixed parameters above the extra
            // arguments, erasing the originals.
            th.stack[th.top] = th.stack[func];
            th.top += 1;
            for i in 1..=nfixparams {
                th.stack[th.top] = th.stack[func + i];
                th.stack[func + i] = Value::Nil;
                th.top += 1;
            }
            let frame = &mut th.frames[ci];
            frame.func += totalargs + 1;
            frame.top += totalargs + 1;
            // The vararg parameter is nil.
            let new_func = frame.func;
            th.stack[new_func + nfixparams + 1] = Value::Nil;
        }
        Ok(())
    }

    /// Pushes a vararg table with the `n` values at `first` and the field
    /// `n` (`createvarargtab`).
    fn create_vararg_table(&mut self, first: usize, n: usize) -> Result<(), LuaError> {
        let needed = Table::layout_bytes(n, 1)
            .and_then(|bytes| bytes.checked_add(core::mem::size_of::<Table>()))
            .ok_or_else(|| self.memory_error())?;
        self.check_memory(needed)?;
        let t = self.heap.alloc(Table::with_capacity(n, 1));
        let th = &mut *self.thread;
        th.stack[th.top] = Value::Table(t);
        th.top += 1;
        let key = Value::String(self.heap.new_string(b"n"));
        self.table_set(t, key, Value::Integer(n as i64))?;
        for i in 0..n {
            let v = self.thread.stack[first + i];
            self.table_set_int(t, i as i64 + 1, v)?;
        }
        self.check_gc()
    }

    /// `R[A] := varargs[key]` for a function without a vararg table
    /// (`luaT_getvararg`, `OP_GETVARG`): an integer key in range gives that
    /// argument, the key `"n"` their number, anything else `nil`.
    pub(crate) fn get_vararg(&mut self, ci: usize, key: Value) -> Result<Value, LuaError> {
        let frame = &self.thread.frames[ci];
        let nextra = frame.nextraargs as usize;
        if let Some(n) = super::debug::to_integer_ns(key) {
            if (n as u64).wrapping_sub(1) < nextra as u64 {
                return Ok(self.thread.stack[frame.func - nextra + n as usize - 1]);
            }
        } else if let Value::String(s) = key {
            if self.heap.get(s)?.as_bytes() == b"n" {
                return Ok(Value::Integer(nextra as i64));
            }
        }
        Ok(Value::Nil)
    }

    /// The number of extra arguments (`getnumargs`): from the frame, or the
    /// field `n` of the vararg table, which must be a proper count.
    fn num_varargs(&mut self, ci: usize, vatab: Option<Value>) -> Result<usize, LuaError> {
        let Some(t) = vatab else {
            return Ok(self.thread.frames[ci].nextraargs as usize);
        };
        let n = match t {
            Value::Table(t) => {
                let key = Value::String(self.heap.new_string(b"n"));
                self.heap.table_get(t, key)?
            }
            _ => Value::Nil,
        };
        match n {
            Value::Integer(n) if (n as u64) <= (i32::MAX / 2) as u64 => Ok(n as usize),
            _ => Err(self.runerror("vararg table has no proper 'n'")),
        }
    }

    /// Copies `wanted` varargs (-1 for all, then setting the top) to
    /// `where_` (`luaT_getvarargs`, `OP_VARARG`). `vatab` is the register
    /// of the vararg table, if the function has one.
    pub(crate) fn get_varargs(
        &mut self,
        ci: usize,
        where_: usize,
        wanted: i32,
        vatab: Option<usize>,
    ) -> Result<(), LuaError> {
        let base = self.thread.frames[ci].func + 1;
        let table = vatab.map(|r| self.thread.stack[base + r]);
        let nargs = self.num_varargs(ci, table)?;
        let (wanted, touse) = if wanted < 0 {
            // The top is the frame's top (`Protect`), above `where_`.
            self.thread.top = self.thread.frames[ci].top;
            self.check_stack(nargs)?;
            self.thread.top = where_ + nargs;
            (nargs, nargs)
        } else {
            let wanted = wanted as usize;
            (wanted, nargs.min(wanted))
        };
        let func = self.thread.frames[ci].func;
        match table {
            None => {
                let th = &mut self.thread;
                th.stack
                    .copy_within(func - nargs..func - nargs + touse, where_);
            }
            Some(t) => {
                let Value::Table(t) = t else {
                    unreachable!("num_varargs checked the table")
                };
                for i in 0..touse {
                    let v = self.heap.get(t)?.get_int(i as i64 + 1);
                    self.thread.stack[where_ + i] = v;
                }
            }
        }
        for slot in &mut self.thread.stack[where_ + touse..where_ + wanted] {
            *slot = Value::Nil;
        }
        Ok(())
    }
}
