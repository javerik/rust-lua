//! Lua errors as Rust values, protected calls, message handlers and
//! continuations (the error and continuation parts of `ldo.c`, `lapi.c`
//! and `ldebug.c`).
//!
//! # Errors
//!
//! The reference raises an error with `longjmp` (`luaD_throw`) to the
//! nearest protected call. Here an error is the `Err` of a `Result` that
//! every fallible VM function returns, so it propagates with `?` up to the
//! nearest protected call ([`State::pcall_raw`]), which unwinds the call
//! frames, closes the upvalues above its level and restores the top, the
//! C-call counts and the message handler (`luaD_pcall`). Any value can be an
//! error object.
//!
//! A message handler (`xpcall`) runs at the point of the error, before
//! anything is unwound, so it can inspect the stack: every runtime error
//! goes through [`State::error_msg`] (`luaG_errormsg`), which calls the
//! handler and turns a `nil` error object into `<no error object>`. An
//! error inside the handler goes through the handler again, until the
//! C-call limit turns it into `error in error handling`, as in the
//! reference. Errors of [`Status::ErrorHandling`] (`luaD_errerr`) and
//! internal errors skip the handler.
//!
//! While an error propagates, its object is only held in Rust, so no
//! collection may run before it is back on a stack: [`State::error_msg`]
//! pushes it before calling the handler, and the unwinding code runs no
//! safe point. [`State::close_protected`] and [`State::finish_pcall_k`]
//! run pending `__close` methods while unwinding, with the error object
//! rooted on the stack before calling them.
//!
//! # Continuations and yields
//!
//! A yield (#8) has to leave a coroutine with its Lua frames intact but the
//! Rust stack unwound, like the reference's `luaD_throw(L, LUA_YIELD)`.
//! Here a yield is a [`LuaError`] with [`Status::Yield`] ([`State::yield_k`])
//! that propagates like an error, but protected calls let it pass without
//! unwinding anything, so all [`CallInfo`](crate::value::CallInfo)s stay
//! on the thread. Everything the interpreter needs is in the frames
//! (`savedpc`, the registers), so the interrupted calls can be finished
//! later ([`State::resume_yielded`], the `resume` and `precover` parts of
//! `lua_resume`):
//!
//! - The function that yielded returns the values passed to the resume.
//! - Then [`State::unroll`] finishes the frames from the top down. A Lua
//!   frame first completes the instruction a metamethod call interrupted
//!   ([`State::finish_op`], `luaV_finishOp`): it takes the metamethod's
//!   result from the top of the stack, where `call_tm` in `meta.rs` leaves
//!   it, and stores it or uses it as the condition of a jump. Then the
//!   frame runs on in [`State::execute`] until a fresh frame returns.
//! - A Rust frame cannot continue in the middle of its body, so it must
//!   have called Lua through [`State::call_k`] or [`State::pcall_k`] with a
//!   [`Continuation`], which now runs in place of the rest of the body
//!   (`finishCcall`). A Rust function that calls Lua without one uses
//!   [`State::call_noyield`], which counts in the thread's `nny`; a yield
//!   inside is the error `attempt to yield across a C-call boundary`.
//!   Message handlers are called that way too. Calls of metamethods and
//!   `for` iterators from Lua code can yield.
//! - `pcall_k` marks its frame (`CIST_YPCALL`) with the function's slot and
//!   the previous message handler. An error after the resume has no Rust
//!   protected call to catch it, so `resume_yielded` finds the topmost
//!   marked frame (`findpcall`), drops the frames above it, and continues
//!   unrolling with the error recorded in the frame (`CIST_RECST`):
//!   [`State::finish_pcall_k`] then unwinds as `luaD_pcall` would have and
//!   calls the continuation with [`KStatus::Error`].
//!
//! `coroutine.rs` builds `lua_resume` and `lua_closethread` on these
//! functions; the C-call counts and the message handler belong to each
//! thread. The mechanism is also tested on its own with a test-only
//! `interrupt` function (`vm/tests/errors.rs`) that yields on the main
//! thread.
//!
//! A running coroutine that closes itself (`coroutine.close()`) unwinds
//! the same way with [`Status::CloseSelf`], from wherever it is up to
//! its resume (`luaD_throwbaselevel`).

use super::State;
use super::execute::is_false;
use crate::compile::opcodes::{OpCode, arg_a, arg_k, get_opcode};
use crate::heap::StaleHandle;
use crate::table::TableError;
use crate::value::{Continuation, FastFn, KStatus, Value, cist};

/// The message of an internal error caused by a stale handle.
pub(crate) const STALE_MESSAGE: &str = "stale handle (interpreter bug)";

/// What kind of error a call ended with (the error codes of `lua.h`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum Status {
    /// A runtime error (`LUA_ERRRUN`).
    Runtime = 1,
    /// An error while handling an error (`LUA_ERRERR`): a stack overflow
    /// or a C stack overflow while an earlier one is being handled.
    ErrorHandling = 2,
    /// A stale handle: the VM used an object the collector had freed. That
    /// is an interpreter bug; it is reported as a Lua error with
    /// [`STALE_MESSAGE`] instead of a panic.
    Internal = 3,
    /// Not an error: a yield unwinding the Rust stack (`LUA_YIELD`).
    /// Protected calls let it pass; see the module documentation.
    Yield = 4,
    /// Not an error: the running coroutine has closed itself and unwinds
    /// the Rust stack up to its resume (`luaD_throwbaselevel` in
    /// `lua_closethread`). Its frames are already reset, and its status
    /// says whether closing failed. Protected calls let it pass.
    CloseSelf = 5,
    /// An out-of-memory error (`LUA_ERRMEM`): a configured memory limit
    /// was exceeded or a fallible allocation failed. Uses the preallocated
    /// `not enough memory` string (`memerrmsg`) and skips any message
    /// handler.
    Memory = 6,
}

impl Status {
    pub(crate) fn from_u32(v: u32) -> Option<Self> {
        match v {
            1 => Some(Status::Runtime),
            2 => Some(Status::ErrorHandling),
            3 => Some(Status::Internal),
            4 => Some(Status::Yield),
            5 => Some(Status::CloseSelf),
            6 => Some(Status::Memory),
            _ => None,
        }
    }
}

/// A Lua error: a status; the error object is stored in
/// [`State::error_value`](super::State::error_value) (`nil` for
/// [`Status::Internal`], whose message is [`STALE_MESSAGE`]; see
/// [`State::error_object`](super::State::error_object)).
#[derive(Debug, Clone, Copy)]
#[repr(transparent)]
pub(crate) struct LuaError {
    pub(crate) status: Status,
}

impl LuaError {
    /// The internal error for a stale handle.
    #[inline]
    pub(crate) fn stale() -> Self {
        LuaError {
            status: Status::Internal,
        }
    }

    /// Whether this is a yield rather than an error.
    #[inline]
    pub(crate) fn is_yield(&self) -> bool {
        self.status == Status::Yield
    }

    /// Whether protected calls let this pass instead of unwinding: a
    /// yield, or a coroutine closing itself.
    #[inline]
    pub(crate) fn passes_protected(&self) -> bool {
        matches!(self.status, Status::Yield | Status::CloseSelf)
    }
}

impl From<StaleHandle> for LuaError {
    #[inline]
    fn from(_: StaleHandle) -> Self {
        LuaError::stale()
    }
}

impl From<TableError> for LuaError {
    /// Only for stale handles: the other table errors are runtime errors
    /// with a position, see `State::table_set`.
    #[inline]
    fn from(e: TableError) -> Self {
        debug_assert_eq!(e, TableError::Stale);
        LuaError::stale()
    }
}

/// Action after unwinding one flat coroutine boundary in [`State::recover_in_run`] (#162).
#[cfg(all(
    not(debug_assertions),
    not(feature = "opcode-stats"),
    feature = "lib-coroutine"
))]
enum FlatUnwind {
    /// Continue execution in the resumer at frame `ci`.
    Continue(usize),
    /// Propagate error `LuaError` into the resumer (e.g. `aux_wrap` re-raising).
    Propagate(LuaError),
}

impl State {
    // ------------------------------------------------------------------
    // Raising errors
    // ------------------------------------------------------------------

    /// Records `value` as the error object for `status` and returns the
    /// [`LuaError`] to propagate.
    #[inline]
    pub(crate) fn error_with_status(&mut self, status: Status, value: Value) -> LuaError {
        self.error_value = value;
        LuaError { status }
    }

    /// A runtime error with this error object. Runtime errors raised by
    /// the VM go through [`State::error_msg`] instead, which calls the
    /// message handler.
    #[inline]
    pub(crate) fn runtime_error(&mut self, value: Value) -> LuaError {
        self.error_with_status(Status::Runtime, value)
    }

    /// An out-of-memory error (`LUA_ERRMEM`, `luaD_throw(L, LUA_ERRMEM)`):
    /// uses the preallocated `not enough memory` string (`memerrmsg`) so
    /// raising it never allocates, and skips any message handler.
    #[cold]
    pub(crate) fn memory_error(&mut self) -> LuaError {
        self.error_with_status(Status::Memory, Value::String(self.mem_err_msg))
    }
    // ------------------------------------------------------------------

    /// Raises `v` as a runtime error (`luaG_errormsg`): calls the message
    /// handler, if there is one, with `v`, and makes its result the error
    /// object; then a `nil` error object becomes `<no error object>`.
    /// Returns the error to propagate.
    pub(crate) fn error_msg(&mut self, mut v: Value) -> LuaError {
        if self.thread.errfunc != 0 {
            let handler = self.thread.stack[self.thread.errfunc];
            let old_top = self.thread.top;
            // The handler and its argument go above everything in use; a
            // Lua frame's registers reach its frame top. The extra stack
            // slots leave room for both (`assume EXTRA_STACK`).
            let ci = self.ci();
            let func = if ci.is_lua() {
                old_top.max(ci.top)
            } else {
                old_top
            };
            self.thread.stack[func] = handler;
            self.thread.stack[func + 1] = v;
            self.thread.top = func + 2;
            if let Err(e) = self.call_noyield(func, 1) {
                return e;
            }
            v = self.thread.stack[func];
            self.thread.top = old_top;
        }
        if v.is_nil() {
            v = Value::String(self.heap.new_string(b"<no error object>"));
        }
        self.runtime_error(v)
    }

    /// Starts a yield of the running Rust function (`lua_yieldk`): returns
    /// the [`Status::Yield`] "error" for the function to return, or the
    /// error `attempt to yield across a C-call boundary` if a call that
    /// does not allow yields is running (`attempt to yield from outside a
    /// coroutine` on the main thread). The `nresults` values to yield are
    /// on top of the stack. When the thread is resumed, `k` runs in place
    /// of the function, or without one, the function returns the values
    /// passed to the resume.
    pub(crate) fn yield_k(&mut self, nresults: usize, k: Option<Continuation>) -> LuaError {
        if self.thread.nny > 0 {
            return if self.thread_ref == self.main_thread {
                self.runerror("attempt to yield from outside a coroutine")
            } else {
                self.runerror("attempt to yield across a C-call boundary")
            };
        }
        let ci = self.thread.frames.len() - 1;
        let th = &mut *self.thread;
        if k.is_some() {
            let mut cont = th.get_cont(ci);
            cont.k = k;
            th.set_cont(ci, cont);
        } else {
            if !th.continuations.is_empty() {
                th.clear_cont_from(ci);
            }
            // Without a continuation, this frame is popped immediately on
            // resume (`poscall`), so it does not need `LUA_MINSTACK` headroom
            // while suspended (#154).
            th.frames[ci].top = th.top;
        }
        th.frames[ci].nres = nresults as u32;
        LuaError {
            status: Status::Yield,
        }
    }

    // ------------------------------------------------------------------
    // Protected calls
    // ------------------------------------------------------------------

    /// Runs `body` as a protected call without a message handler
    /// (`luaD_pcall` with the current top as the level and no `errfunc`).
    /// See [`pcall_raw`](Self::pcall_raw).
    pub(crate) fn protected<T>(
        &mut self,
        body: impl FnOnce(&mut Self) -> Result<T, LuaError>,
    ) -> Result<T, LuaError> {
        self.pcall_raw(self.thread.top, 0, body)
    }

    /// Runs `body` as a protected call with the message handler at stack
    /// slot `errfunc` (0 for none) (`luaD_rawrunprotected` and
    /// `luaD_pcall`). If it fails, the frames it pushed are dropped, the
    /// upvalues (and with #38 the to-be-closed variables) at or above
    /// `level` are closed, the top goes back to `level`, the C-call counts
    /// and the message handler are restored, and the stack shrinks back if
    /// it grew for a stack overflow. The error is returned; its object is
    /// not on the stack. A yield passes through without any of this.
    pub(crate) fn pcall_raw<T>(
        &mut self,
        level: usize,
        errfunc: usize,
        body: impl FnOnce(&mut Self) -> Result<T, LuaError>,
    ) -> Result<T, LuaError> {
        let old_frames = self.thread.frames.len();
        let old_ccalls = self.thread.n_ccalls;
        let old_nny = self.thread.nny;
        let old_in_hook = self.thread.hooks.in_hook;
        let old_errfunc = core::mem::replace(&mut self.thread.errfunc, errfunc);
        match body(self) {
            Ok(v) => {
                self.thread.errfunc = old_errfunc;
                Ok(v)
            }
            Err(e) if e.passes_protected() => Err(e),
            Err(e) => {
                self.thread.frames.truncate(old_frames);
                self.thread.n_ccalls = old_ccalls;
                self.thread.nny = old_nny;
                self.thread.hooks.in_hook = old_in_hook; // `allowhook`
                let e = self.close_protected(level, e);
                if e.passes_protected() {
                    return Err(e); // a `__close` closed the coroutine
                }
                self.thread.top = level;
                self.thread
                    .shrink_stack_after_error(self.max_lua_stack, e.status != Status::Memory);
                self.heap.sync_running_thread(&self.thread);
                self.thread.errfunc = old_errfunc;
                Err(e)
            }
        }
    }

    /// Closes the upvalues at or above `level` after error `e`
    /// (`luaD_closeprotected`). Returns the error to report: `e`, or the
    /// error of a failed `__close`, which replaces it and closes the rest.
    pub(crate) fn close_protected(&mut self, level: usize, mut e: LuaError) -> LuaError {
        let frames = self.thread.frames.len();
        let ccalls = self.thread.n_ccalls;
        let nny = self.thread.nny;
        self.thread.nny += 1; // luaD_closeprotected cannot yield.
        loop {
            // Root the error before a close method can collect. Pending
            // variables remain below top until close moves it down.
            let top = self.thread.top;
            self.set_error_obj(top, &e);
            match self.close(level, Some(e.status)) {
                Ok(_) => {
                    self.thread.nny = nny;
                    return e;
                }
                Err(new) if new.passes_protected() => return new,
                Err(new) => {
                    self.thread.frames.truncate(frames);
                    self.thread.n_ccalls = ccalls;
                    self.thread.nny = nny + 1;
                    e = new;
                }
            }
        }
    }

    /// Puts the error object of `e` at stack slot `level` and the top after
    /// it (`luaD_seterrorobj`).
    pub(crate) fn set_error_obj(&mut self, level: usize, e: &LuaError) {
        let v = self.error_object(e);
        self.thread.stack[level] = v;
        self.thread.top = level + 1;
    }

    /// After a call with all results (-1) from a Rust function, extends its
    /// frame to the results (`adjustresults`).
    fn adjust_results(&mut self, nresults: i32) {
        let top = self.thread.top;
        let ci = self.thread.frames.len() - 1;
        let frame = &mut self.thread.frames[ci];
        if nresults < 0 && frame.top < top {
            frame.top = top;
        }
    }

    /// Calls the value at `func` with the arguments above it from the
    /// running Rust function (`lua_callk`). With a continuation `k`, and if
    /// the running code can yield, the call can yield, and `k` runs in place
    /// of the rest of the function when it is resumed; otherwise yields
    /// inside are errors.
    pub(crate) fn call_k(
        &mut self,
        func: usize,
        nresults: i32,
        k: Option<Continuation>,
    ) -> Result<(), LuaError> {
        match k {
            Some(k) if self.thread.nny == 0 => {
                let ci = self.thread.frames.len() - 1;
                let mut cont = self.thread.get_cont(ci);
                cont.k = Some(k);
                self.thread.set_cont(ci, cont);
                self.call(func, nresults)?;
            }
            _ => self.call_noyield(func, nresults)?,
        }
        self.adjust_results(nresults);
        Ok(())
    }

    /// Calls the value at `func` with the arguments above it in protected
    /// mode from the running Rust function, with the message handler at
    /// stack slot `errfunc` (0 for none) (`lua_pcallk`).
    ///
    /// Returns [`KStatus::Ok`] with the results at `func`, or
    /// [`KStatus::Error`] with the error object at `func` and the top after
    /// it. With a continuation `k`, and if the running code can yield, the
    /// call can yield: then `Err` with the yield is returned, the function
    /// must return it, and `k` runs when the thread is resumed, also if
    /// the call fails after that. `Err` is only ever a yield, or the
    /// coroutine closing itself ([`Status::CloseSelf`]).
    pub(crate) fn pcall_k(
        &mut self,
        func: usize,
        nresults: i32,
        errfunc: usize,
        k: Option<Continuation>,
    ) -> Result<KStatus, LuaError> {
        let result = match k {
            Some(k) if self.thread.nny == 0 => {
                // Record what an error recovery after a yield needs.
                let ci = self.thread.frames.len() - 1;
                let old_errfunc = self.thread.errfunc as u32;
                self.thread.set_cont(
                    ci,
                    crate::value::FrameCont {
                        k: Some(k),
                        funcidx: func as u32,
                        old_errfunc,
                    },
                );
                self.thread.frames[ci].status |= cist::YPCALL;
                // Yieldable pcall recovery must use finishpcallk even
                // when the body fails before its first yield: __close
                // itself may be the first operation to yield.
                let ccalls = self.thread.n_ccalls;
                self.thread.errfunc = errfunc;
                let mut result = self.call(func, nresults);
                loop {
                    match result {
                        Ok(()) => {
                            self.thread.frames[ci].status &= !cist::YPCALL;
                            self.thread.errfunc = self.thread.get_cont(ci).old_errfunc as usize;
                            break Ok(());
                        }
                        Err(e) if e.passes_protected() => return Err(e),
                        Err(e) => {
                            self.thread.frames.truncate(ci + 1);
                            self.thread.clear_cont_from(ci + 1);
                            self.thread.n_ccalls = ccalls;
                            self.thread.nny = 0;
                            self.thread.frames[ci].set_recst(Some(e.status));
                            self.set_error_obj(self.thread.top, &e);
                            match self.finish_pcall_k(ci) {
                                Ok(status) => return Ok(status),
                                Err(e) => result = Err(e),
                            }
                        }
                    }
                }
            }
            _ => self.pcall_raw(func, errfunc, |s| s.call_noyield(func, nresults)),
        };
        match result {
            Ok(()) => {
                self.adjust_results(nresults);
                Ok(KStatus::Ok)
            }
            Err(e) if e.passes_protected() => Err(e),
            Err(e) => {
                self.set_error_obj(func, &e);
                Ok(KStatus::Error(e.status))
            }
        }
    }

    // ------------------------------------------------------------------
    // Resuming interrupted frames
    // ------------------------------------------------------------------

    /// Resumes the frames above the first `base` ones after a yield: the
    /// running Rust function, which yielded, returns the `n` values on top
    /// of the stack (or its continuation runs), and the interrupted frames
    /// are finished ([`unroll`](Self::unroll)). An error is recovered by
    /// the topmost `pcall_k` that was interrupted, if any (the
    /// `common yield` part of `resume`, and `precover`). Returns another
    /// yield, or an error no interrupted `pcall_k` caught, as `Err`;
    /// the caller then unwinds the frames.
    pub(crate) fn resume_yielded(&mut self, base: usize, n: usize) -> Result<(), LuaError> {
        let ccalls = self.thread.n_ccalls;
        let nny = self.thread.nny;
        let mut result = self.resume_top(base, n);
        loop {
            match result {
                Err(e) if !e.passes_protected() => {
                    let Some(ci) = self.find_pcall(base) else {
                        return Err(e);
                    };
                    // Go down to the recovery frame, keeping the error
                    // object on the stack.
                    self.thread.frames.truncate(ci + 1);
                    self.thread.clear_cont_from(ci + 1);
                    self.thread.frames[ci].set_recst(Some(e.status));
                    self.thread.n_ccalls = ccalls;
                    self.thread.nny = nny;
                    let obj = self.error_object(&e);
                    let top = self.thread.top;
                    self.thread.stack[top] = obj; // in the extra stack space
                    self.thread.top = top + 1;
                    result = self.unroll(base);
                }
                result => return result,
            }
        }
    }

    /// Finishes the Rust function that yielded and then the frames below
    /// it.
    fn resume_top(&mut self, base: usize, n: usize) -> Result<(), LuaError> {
        let ci = self.thread.frames.len() - 1;
        let n = match self.thread.get_cont(ci).k {
            Some(k) => (k.func)(self, KStatus::Yield, k.ctx)?,
            None => n,
        };
        self.poscall(ci, n)?;
        self.unroll(base)
    }

    /// The topmost frame above the first `base` ones that is in a `pcall_k`
    /// that can recover from errors (`findpcall`).
    fn find_pcall(&self, base: usize) -> Option<usize> {
        let frames = &self.thread.frames;
        (base..frames.len())
            .rev()
            .find(|&ci| frames[ci].status & cist::YPCALL != 0)
    }

    /// Finishes the frames above the first `base` ones, from the top down,
    /// after an interruption (`unroll`).
    pub(crate) fn unroll(&mut self, base: usize) -> Result<(), LuaError> {
        while self.thread.frames.len() > base {
            let ci = self.thread.frames.len() - 1;
            if self.thread.frames[ci].is_lua() {
                self.finish_op(ci)?;
                self.execute(ci)?;
            } else {
                self.finish_ccall(ci)?;
            }
        }
        Ok(())
    }

    /// Finishes an interrupted Rust function by running its continuation,
    /// and returns from it (`finishCcall`). The interruption happened while
    /// it was closing to-be-closed variables on return (#38), or in
    /// `call_k` or `pcall_k`.
    fn finish_ccall(&mut self, ci: usize) -> Result<(), LuaError> {
        let frame = self.thread.frames[ci];
        let n = if frame.status & cist::CLSRET != 0 {
            frame.nres as usize // redo the return (#38)
        } else {
            let Some(k) = self.thread.get_cont(ci).k else {
                // `yield_k` refuses to yield without a continuation.
                debug_assert!(false, "interrupted Rust function without a continuation");
                return Err(LuaError::stale());
            };
            let status = if frame.status & cist::YPCALL != 0 {
                self.finish_pcall_k(ci)?
            } else {
                KStatus::Yield
            };
            self.adjust_results(-1);
            (k.func)(self, status, k.ctx)?
        };
        self.poscall(ci, n)
    }

    /// Finishes the `pcall_k` of frame `ci` after an interruption
    /// (`finishpcallk`): after an error, recorded by
    /// [`resume_yielded`](Self::resume_yielded) with its object on top of
    /// the stack, unwinds like [`pcall_raw`](Self::pcall_raw) and puts the
    /// error object at the called function's slot. Returns the status for
    /// the continuation.
    pub(crate) fn finish_pcall_k(&mut self, ci: usize) -> Result<KStatus, LuaError> {
        let frame = self.thread.frames[ci];
        let cont = self.thread.get_cont(ci);
        let status = match frame.recst() {
            None => KStatus::Yield,
            Some(status) => {
                let value = self.thread.stack[self.thread.top - 1];
                let e = self.error_with_status(status, value);
                // Close to-be-closed variables with the rooted error
                // object (`luaF_close`); this may yield or fail again.
                let func = self.close(cont.funcidx as usize, Some(status))?;
                self.set_error_obj(func, &e);
                self.thread
                    .shrink_stack_after_error(self.max_lua_stack, status != Status::Memory);
                self.heap.sync_running_thread(&self.thread);
                self.thread.frames[ci].set_recst(None);
                KStatus::Error(status)
            }
        };
        self.thread.frames[ci].status &= !cist::YPCALL;
        self.thread.errfunc = cont.old_errfunc as usize;
        Ok(status)
    }

    /// The topmost frame above frame `base` that runs a protected call the
    /// threaded interpreter pushed (#159, [`cist::PCALLED`]), which recovers
    /// from an error of its run (`findpcall`). Rust frames reuse its bit for
    /// the recovered status.
    /// After error `e` in a run of the interpreter loop whose `FRESH` frame
    /// is `base` (and whose flat-coroutine boundaries start at `resume_base`,
    /// #162): unwinds any flat-entered coroutine boundary first, then recovers
    /// at the topmost protected call's frame of the run (#159,
    /// [`find_pcall_frame`](Self::find_pcall_frame)) and returns the frame to
    /// go on with; an error of the recovery goes to the next boundary or
    /// `pcall` frame. `Err` is the error for the run to return: a yield, a
    /// closing coroutine, or one no boundary or `pcall` frame catches.
    #[cfg(all(not(debug_assertions), not(feature = "opcode-stats")))]
    #[cold]
    #[inline(never)]
    pub(crate) fn recover_in_run(
        &mut self,
        base: usize,
        #[cfg(feature = "lib-coroutine")] resume_base: usize,
        mut e: LuaError,
    ) -> Result<usize, LuaError> {
        loop {
            #[cfg(feature = "lib-coroutine")]
            if self.flat_resumes.len() > resume_base {
                match self.unwind_flat_resume(e)? {
                    FlatUnwind::Continue(ci) => return Ok(ci),
                    FlatUnwind::Propagate(next) => {
                        e = next;
                        continue;
                    }
                }
            }
            if e.passes_protected() {
                return Err(e);
            }
            let Some(callee) = self.find_pcall_frame(base) else {
                return Err(e);
            };
            match self.recover_pcall_frame(callee, e) {
                Ok(()) => return Ok(callee - 2),
                Err(next) => e = next,
            }
        }
    }

    /// Unwinds one flat-entered coroutine boundary (#162) on a general yield
    /// (`Status::Yield`), self-close (`Status::CloseSelf`), or error (`lua_resume`,
    /// `auxresume`, `auxwrap`).
    #[cfg(all(
        not(debug_assertions),
        not(feature = "opcode-stats"),
        feature = "lib-coroutine"
    ))]
    #[cold]
    #[inline(never)]
    fn unwind_flat_resume(&mut self, e: LuaError) -> Result<FlatUnwind, LuaError> {
        if e.is_yield() {
            self.thread.status = crate::value::ThreadStatus::Yield;
            let nres = self.ci().nres as usize;
            return match self.finish_flat_return_nres(nres) {
                Ok(ci) => Ok(FlatUnwind::Continue(ci)),
                Err(next) => Ok(FlatUnwind::Propagate(next)),
            };
        }
        if e.status == Status::CloseSelf {
            if !matches!(self.thread.status, crate::value::ThreadStatus::Error(_)) {
                return match self.finish_flat_return_nres(0) {
                    Ok(ci) => Ok(FlatUnwind::Continue(ci)),
                    Err(next) => Ok(FlatUnwind::Propagate(next)),
                };
            }
        } else {
            // An error kills the coroutine. Its frames stay; the error object
            // goes on top of its stack (`luaD_seterrorobj`, matching `run_resume`).
            self.thread.status = crate::value::ThreadStatus::Error(e.status);
            let obj = self.error_object(&e);
            let top = self.thread.top;
            self.thread.stack[top] = obj;
            self.thread.top = top + 1;
            let last_ci = self.thread.frames.len() - 1;
            self.thread.frames[last_ci].top = top + 1;
        }
        let flat = self.flat_resumes.pop().expect("flat resume boundary");
        let co = self.thread_ref;
        let prev = self.resumers.pop().expect("resumer exists");
        let ok = self.heap.switch_thread_and_move_results(
            co,
            prev,
            &mut self.thread,
            1,
            1,
            self.max_lua_stack,
        )?;
        self.thread_ref = prev;
        self.thread.parked = None;
        if !flat.frame_pushed() {
            let func = flat.func as usize;
            let first = func + 1 + usize::from(flat.is_resume());
            self.thread.push_frame(crate::value::CallInfo::rust(
                func,
                first,
                i32::from(flat.nresults),
                cist::C,
            ));
        }
        if !ok {
            self.heap.get_mut(co)?.clear_dead();
            let msg = self.heap.new_string(b"too many results to resume");
            self.push(Value::String(msg))?;
        }
        let resumer_ci = flat.ci as usize;
        if flat.is_resume() {
            let first = self.thread.top - 1;
            self.thread.stack[first - 1] = Value::Boolean(false);
            match self.poscall(resumer_ci + 1, 2) {
                Ok(()) => Ok(FlatUnwind::Continue(resumer_ci)),
                Err(next) => Ok(FlatUnwind::Propagate(next)),
            }
        } else {
            match super::corolib::finish_aux_wrap_error(self, co) {
                Ok(err) | Err(err) => Ok(FlatUnwind::Propagate(err)),
            }
        }
    }

    /// The topmost frame of a protected call that the threaded interpreter
    /// pushed (#159, [`cist::PCALLED`]) in the run whose `FRESH` frame is
    /// `base`. The run's frames end below the next `FRESH` frame: above it
    /// lie the frames of the runs nested in this one that the error left,
    /// which hold no such frame (each recovered at its own), so the search
    /// goes up from `base` and stops there. Every run the error passes
    /// through thus reads only its own frames, not the whole stack again.
    #[cfg(all(not(debug_assertions), not(feature = "opcode-stats")))]
    pub(crate) fn find_pcall_frame(&self, base: usize) -> Option<usize> {
        let mut found = None;
        for (ci, frame) in self.thread.frames.iter().enumerate().skip(base + 1) {
            if frame.status & cist::FRESH != 0 {
                break;
            }
            if frame.is_lua() && frame.status & cist::PCALLED != 0 {
                found = Some(ci);
            }
        }
        found
    }

    /// The slots that `pcall` frame `ci` (#159) keeps below its function:
    /// `true` for `pcall`; `msgh` and `true` above `f` for `xpcall`
    /// (`f, msgh, true, f, args`).
    fn pcall_frame_extra(&self, ci: usize) -> usize {
        let Value::RustFunction(h) = self.thread.stack[self.thread.frames[ci].func] else {
            return 1;
        };
        match self.fast_fns.slots.get(h.index() as usize) {
            Some(Some((g, FastFn::XPCall))) if *g == h => 3,
            _ => 1,
        }
    }

    /// Returns from `pcall` frame `ci` that the threaded interpreter pushed
    /// (#159) after its function returned its results above it, restoring
    /// the `n_ccalls` and message handler the frame kept: `true` and the
    /// results (`finishpcall`).
    pub(crate) fn finish_pcall_frame(&mut self, ci: usize) -> Result<(), LuaError> {
        let frame = self.thread.frames[ci];
        self.thread.n_ccalls = frame.savedpc;
        self.thread.errfunc = frame.nres as usize;
        let first = frame.func + self.pcall_frame_extra(ci);
        let n = self.thread.top - first;
        self.poscall(ci, n)
    }

    /// Recovers from error `e` in the protected call whose function's frame
    /// `ci` the threaded interpreter pushed (#159, [`cist::PCALLED`]), as
    /// [`pcall_raw`](Self::pcall_raw) and `finishpcall` do for
    /// [`pcall_k`](Self::pcall_k): drops the frames above the `pcall` frame
    /// below it, restores the C-call counts, the hook flag and the message
    /// handler, closes the upvalues and to-be-closed variables from the
    /// function's slot, and returns `false` and the error object from the
    /// `pcall` to its caller. `Err` is the error to recover from further
    /// down: one of a `__close` that closed the coroutine, or of the return.
    #[cfg(all(not(debug_assertions), not(feature = "opcode-stats")))]
    pub(crate) fn recover_pcall_frame(&mut self, ci: usize, e: LuaError) -> Result<(), LuaError> {
        let pci = ci - 1;
        let frame = self.thread.frames[pci];
        let level = frame.func + self.pcall_frame_extra(pci) + 1;
        self.thread.frames.truncate(pci + 1);
        self.thread.clear_cont_from(pci + 1);
        self.thread.n_ccalls = frame.savedpc;
        self.thread.nny = frame.nextraargs;
        // `in_hook` (`allowhook`) is what it was at the push: a hook call
        // only starts with it clear and clears it again, also on an error,
        // and a protected call inside restores its own.
        let e = self.close_protected(level, e);
        if e.passes_protected() {
            return Err(e); // a `__close` closed the coroutine
        }
        self.thread.top = level;
        self.thread
            .shrink_stack_after_error(self.max_lua_stack, e.status != Status::Memory);
        self.heap.sync_running_thread(&self.thread);
        self.thread.errfunc = frame.nres as usize;
        self.set_error_obj(level, &e);
        let msg = self.thread.stack[level];
        self.push(Value::Boolean(false))?;
        self.push(msg)?;
        self.poscall(pci, 2)
    }

    /// After a metamethod frame that the threaded interpreter pushed
    /// returned (#150; `status` is its status, with [`cist::TMRES`]) with
    /// its result on top: uncounts it from `n_ccalls` unless it survived a
    /// yield ([`ThreadInner::tm_floor`](crate::value::ThreadInner)) and
    /// completes the caller `ci`'s instruction.
    pub(crate) fn finish_tm_return(&mut self, ci: usize) -> Result<(), LuaError> {
        if ci + 1 >= self.thread.tm_floor {
            self.thread.n_ccalls -= 1;
        }
        self.finish_op(ci)
    }

    /// Completes the instruction of Lua frame `ci` that a call of a
    /// metamethod interrupted (`luaV_finishOp`). The metamethod's result
    /// is on top of the stack.
    pub(crate) fn finish_op(&mut self, ci: usize) -> Result<(), LuaError> {
        let frame = self.thread.frames[ci];
        let Value::LuaFunction(cl) = self.thread.stack[frame.func] else {
            unreachable!("finish_op on a frame without a Lua function")
        };
        let savedpc = frame.savedpc as usize;
        let (inst, prev) = {
            let code = &self.heap.get(cl)?.data.proto.code;
            let inst = code[savedpc - 1];
            let prev = if savedpc >= 2 { code[savedpc - 2] } else { 0 };
            (inst, prev)
        };
        let base = frame.func + 1;
        let th = &mut *self.thread;
        match get_opcode(inst) {
            OpCode::MmBin | OpCode::MmBinI | OpCode::MmBinK => {
                // The result goes to the arithmetic instruction's target.
                th.top -= 1;
                th.stack[base + arg_a(prev) as usize] = th.stack[th.top];
            }
            OpCode::Unm
            | OpCode::BNot
            | OpCode::Len
            | OpCode::GetTabUp
            | OpCode::GetTable
            | OpCode::GetI
            | OpCode::GetField
            | OpCode::OpSelf => {
                th.top -= 1;
                th.stack[base + arg_a(inst) as usize] = th.stack[th.top];
            }
            OpCode::Lt
            | OpCode::Le
            | OpCode::LtI
            | OpCode::LeI
            | OpCode::GtI
            | OpCode::GeI
            | OpCode::Eq => {
                // `OP_EQI` and `OP_EQK` call no metamethods.
                th.top -= 1;
                let res = !is_false(th.stack[th.top]);
                // The next instruction is the jump.
                if res != (arg_k(inst) != 0) {
                    th.frames[ci].savedpc += 1; // the condition failed: skip it
                }
            }
            OpCode::Concat => {
                let top = th.top - 1; // the top when `try_concat_tm` ran
                let a = arg_a(inst) as usize;
                let total = top - 1 - (base + a); // values left to concatenate
                th.stack[top - 2] = th.stack[top]; // the result of `__concat`
                th.top = top - 1;
                self.concat(total)?;
            }
            OpCode::Close => {
                // A `__close` yielded: repeat the instruction for the
                // remaining variables (#38).
                th.frames[ci].savedpc -= 1;
            }
            OpCode::Return => {
                // A `__close` yielded while returning: repeat the return,
                // with the top marking the results (#38).
                let ra = base + arg_a(inst) as usize;
                th.top = ra + frame.nres as usize;
                th.frames[ci].savedpc -= 1;
            }
            // Calls, `for` iterators and `__newindex` leave nothing to do.
            _ => {}
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_status_code_decodes() {
        for status in [
            Status::Runtime,
            Status::ErrorHandling,
            Status::Internal,
            Status::Yield,
            Status::CloseSelf,
            Status::Memory,
        ] {
            assert_eq!(Status::from_u32(status as u32), Some(status));
        }
        assert_eq!(Status::from_u32(0), None);
        assert_eq!(Status::from_u32(7), None);
    }

    #[test]
    fn a_stale_table_error_is_an_internal_error() {
        let error: LuaError = TableError::Stale.into();
        assert_eq!(error.status, Status::Internal);
        assert!(!error.passes_protected());
        assert!(!error.is_yield());
        let yield_error = LuaError {
            status: Status::Yield,
        };
        assert!(yield_error.is_yield() && yield_error.passes_protected());
    }
}
