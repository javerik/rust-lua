//! Coroutines: switching the running thread, and resuming and closing
//! threads (`lua_resume`, `lua_closethread` and `luaE_resetthread` of
//! `ldo.c` and `lstate.c`, with the parts of `auxresume` in `lcorolib.c`
//! that move values between threads).
//!
//! # Threads
//!
//! The running thread lives in [`State::thread`], outside the heap, so the
//! interpreter reaches its stack and frames without a heap lookup. Its heap
//! object ([`State::thread_ref`]) is empty while it runs. A resume swaps
//! them: the thread that resumes goes into its heap object, the coroutine
//! comes out of its own ([`switch_to`](State::switch_to)), and the reverse
//! happens when the coroutine yields, returns or fails
//! ([`switch_back`](State::switch_back)). The resumers wait in
//! [`State::resumers`], which are roots of the collector. A thread clears
//! the dead part of its stack when it stops running, because the collector
//! marks the whole stack of a thread in the heap.
//!
//! Open upvalues name their thread, so a closure can use a variable of a
//! thread that is not running: [`State::upval_get`] reads it from the heap
//! object then.
//!
//! # Resuming
//!
//! A resume runs the coroutine on top of the Rust stack of the thread that
//! resumed it, like the reference runs it on the C stack. So a coroutine
//! continues the `n_ccalls` count of its resumer, and resumes nested too
//! deeply are a `C stack overflow`. A yield is a [`Status::Yield`] error
//! (see `error.rs`) that unwinds the Rust stack up to the resume and leaves
//! the coroutine's frames on its thread; the next resume finishes them
//! with [`State::resume_yielded`]. An error that no protected call of the
//! coroutine catches kills it: its frames stay as they were (for
//! `coroutine.close` and tracebacks), and its error object stays on top of
//! its stack.
//!
//! `coroutine.close` resets a suspended or dead coroutine and runs its
//! pending to-be-closed variables ([`State::close_thread`]). A coroutine
//! that closes itself unwinds to its resume with [`Status::CloseSelf`].

use super::stack::{EXTRA_STACK, FAST_WINDOW_STACK_LEN};
use super::{LuaError, State, Status};
use crate::heap::Gc;
use crate::value::{CallInfo, LuaFunction, Thread, ThreadStatus, Value};

/// The status of a coroutine as `coroutine.status` names it (`COS_*` in
/// `lcorolib.c`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CoStatus {
    /// It is the running thread.
    Running,
    /// It finished its body or died of an error.
    Dead,
    /// It yielded or has not started.
    Suspended,
    /// It resumed another coroutine and waits for it.
    Normal,
}

impl CoStatus {
    /// The name `coroutine.status` returns (`statname`).
    pub(crate) fn name(self) -> &'static str {
        match self {
            CoStatus::Running => "running",
            CoStatus::Dead => "dead",
            CoStatus::Suspended => "suspended",
            CoStatus::Normal => "normal",
        }
    }
}

/// Whether `n` more values fit on a stack whose top is `top` within
/// `max_stack` (`lua_checkstack`).
#[inline]
fn stack_has_room(top: usize, n: usize, max_stack: usize) -> bool {
    top + EXTRA_STACK + n <= max_stack
}

impl State {
    // ------------------------------------------------------------------
    // Threads
    // ------------------------------------------------------------------

    /// A new thread whose body is `f` (`lua_newthread` and moving the
    /// function onto its stack). The thread is not rooted.
    pub(crate) fn new_thread(&mut self, f: Value) -> Gc<Thread> {
        let hooks = self.thread.hooks.inherited();
        self.heap.alloc_thread(f, hooks)
    }

    /// The status of thread `co` (`auxstatus`).
    pub(crate) fn co_status(&self, co: Gc<Thread>) -> Result<CoStatus, LuaError> {
        if co == self.thread_ref {
            return Ok(CoStatus::Running);
        }
        let th = self.heap.get(co)?;
        Ok(match th.status {
            ThreadStatus::Yield => CoStatus::Suspended,
            ThreadStatus::Ok if th.frames.len() > 1 => CoStatus::Normal,
            // Nothing on the stack: it has returned.
            ThreadStatus::Ok if th.top == 1 => CoStatus::Dead,
            ThreadStatus::Ok => CoStatus::Suspended, // not started
            ThreadStatus::Error(_) => CoStatus::Dead,
        })
    }

    /// Whether thread `co` can yield (`lua_isyieldable`).
    pub(crate) fn is_yieldable(&self, co: Gc<Thread>) -> Result<bool, LuaError> {
        let nny = if co == self.thread_ref {
            self.thread.nny
        } else {
            self.heap.get(co)?.nny
        };
        Ok(nny == 0)
    }

    /// Makes thread `co`, which is not running, the running thread. The
    /// running one goes into its heap object and waits in
    /// [`resumers`](State::resumers).
    #[inline]
    pub(super) fn switch_to(&mut self, co: Gc<Thread>) -> Result<(), LuaError> {
        self.heap
            .switch_thread(self.thread_ref, co, &mut self.thread)?;
        self.resumers.push(self.thread_ref);
        self.thread_ref = co;
        Ok(())
    }

    /// Gives the control back to the thread that switched to the running
    /// one. The dead part of the stack of the thread that stops running is
    /// not cleared here: the collector clears it when the atomic phase
    /// traverses the thread (#84).
    #[inline]
    fn switch_back(&mut self) -> Result<(), LuaError> {
        let Some(prev) = self.resumers.pop() else {
            debug_assert!(false, "switch_back without a resumer");
            return Err(LuaError::stale());
        };
        self.heap
            .switch_thread(self.thread_ref, prev, &mut self.thread)?;
        self.thread_ref = prev;
        Ok(())
    }

    // ------------------------------------------------------------------
    // Resuming
    // ------------------------------------------------------------------

    /// Resumes thread `co` with the `narg` values on top of the running
    /// stack, which are removed (`auxresume` with `lua_resume`).
    ///
    /// Returns `Some(n)` when the coroutine yielded `n` values or returned
    /// `n` results, which are then on top of the stack, or `None` when the
    /// resume failed, with the error object on top: an error of the
    /// coroutine, which is then dead, or an error of the resume itself
    /// (such as `cannot resume dead coroutine`), which leaves the
    /// coroutine as it was. `Err` is only an internal error.
    #[inline]
    pub(crate) fn resume(
        &mut self,
        co: Gc<Thread>,
        narg: usize,
    ) -> Result<Option<usize>, LuaError> {
        let first = self.thread.top - narg;
        let max_stack = self.max_lua_stack;
        if co == self.thread_ref {
            if !stack_has_room(self.thread.top, narg, max_stack) {
                return self.resume_error(first, "too many arguments to resume");
            }
            return self.resume_error(first, "cannot resume non-suspended coroutine");
        }
        let n_ccalls = self.thread.n_ccalls;
        if n_ccalls >= self.max_c_calls {
            return self.resume_cstack_error(co, first, narg, max_stack);
        }
        if let Some(msg) = self.heap.switch_thread_and_move_args(
            self.thread_ref,
            co,
            &mut self.thread,
            first,
            narg,
            max_stack,
        )? {
            return self.resume_error(first, msg);
        }
        self.resumers.push(self.thread_ref);
        self.thread_ref = co;
        let outcome = self.run_resume(narg, n_ccalls);
        // Move the results, or a copy of the error object, which stays
        // for `close_thread`.
        let (nres, keep) = match outcome {
            Some(n) => (n, 0),
            None => (1, 1),
        };
        let prev = self.resumers.pop().expect("resumer exists");
        let ok = self.heap.switch_thread_and_move_results(
            self.thread_ref,
            prev,
            &mut self.thread,
            nres,
            keep,
            max_stack,
        )?;
        self.thread_ref = prev;
        if !ok {
            self.heap.get_mut(co)?.clear_dead();
            return self.resume_error(self.thread.top, "too many results to resume");
        }
        Ok(outcome)
    }

    /// Cold error path for [`resume`](Self::resume) when `n_ccalls >= max_c_calls`:
    /// checks status/stack errors first to match reference error priority,
    /// then reports `"C stack overflow"`.
    #[cold]
    #[inline(never)]
    fn resume_cstack_error(
        &mut self,
        co: Gc<Thread>,
        first: usize,
        narg: usize,
        max_stack: usize,
    ) -> Result<Option<usize>, LuaError> {
        let th = self.heap.get(co)?;
        if !stack_has_room(th.top, narg, max_stack) {
            return self.resume_error(first, "too many arguments to resume");
        }
        let err_msg = match th.status {
            ThreadStatus::Yield => None,
            ThreadStatus::Ok if th.frames.len() > 1 => {
                Some("cannot resume non-suspended coroutine")
            }
            ThreadStatus::Ok if th.top == 1 => Some("cannot resume dead coroutine"),
            ThreadStatus::Ok => None,
            ThreadStatus::Error(_) => Some("cannot resume dead coroutine"),
        };
        if let Some(msg) = err_msg {
            return self.resume_error(first, msg);
        }
        self.resume_error(first, "C stack overflow")
    }

    /// Continues the resumed coroutine's frame 1 after
    /// [`try_prep_fast_yield_resume`](Self::try_prep_fast_yield_resume):
    /// from the frame the threaded interpreter parked at the yield (#161),
    /// unless an upvalue was joined since (`debug.upvaluejoin`), which
    /// leaves its cached upvalues stale, or loading it.
    #[cfg(all(not(debug_assertions), not(feature = "opcode-stats")))]
    #[inline(always)]
    fn execute_parked(&mut self, parked: Option<super::Frame>) -> Result<(), LuaError> {
        match parked {
            Some(f) if f.uv_epoch == self.heap.upval_epoch => {
                self.execute_protected(1, 1, Some(&(f, super::execute::FastExit::Resume)))
            }
            _ => self.execute(1),
        }
    }

    /// Continues the resumed coroutine's frame 1; nothing is parked
    /// without the threaded interpreter.
    #[cfg(any(debug_assertions, feature = "opcode-stats"))]
    #[inline(never)]
    fn execute_parked(&mut self, _parked: Option<()>) -> Result<(), LuaError> {
        self.execute(1)
    }

    /// Prepares the fast path for resuming a coroutine that yielded directly
    /// from `coroutine.yield` inside its top-level Lua frame (`OP_CALL`).
    /// Returns `Ok(true)` if the frame is ready for `self.execute(1)`,
    /// `Ok(false)` to fall back to `self.resume_yielded(1, narg)`. When frame
    /// 1 runs `parked`, the closure of the frame the threaded interpreter
    /// parked at its yield, that yield was its `OP_CALL` (#161), and the
    /// instruction need not be checked.
    #[cfg_attr(not(debug_assertions), inline(always))]
    #[cfg_attr(debug_assertions, inline(never))]
    fn try_prep_fast_yield_resume(
        &mut self,
        narg: usize,
        parked: Option<Gc<LuaFunction>>,
    ) -> Result<bool, LuaError> {
        if self.thread.stack.len() < FAST_WINDOW_STACK_LEN
            && FAST_WINDOW_STACK_LEN <= self.max_lua_stack + EXTRA_STACK
            && self.has_headroom(
                FAST_WINDOW_STACK_LEN.saturating_sub(self.thread.stack.capacity())
                    * size_of::<Value>(),
            )
        {
            let len = self.thread.stack.len();
            self.thread.stack.reserve_exact(FAST_WINDOW_STACK_LEN - len);
            self.thread.stack.resize(FAST_WINDOW_STACK_LEN, Value::Nil);
            self.thread.refresh_extra_bytes();
            self.heap.sync_running_thread(&self.thread);
        }
        let fast_call = self.thread.frames.len() == 3
            && self.thread.hooks.mask == 0
            && self.thread.continuations.is_empty()
            && self.thread.frames[1].is_lua()
            && {
                let f1 = self.thread.frames[1];
                f1.savedpc > 0
                    && matches!(
                        self.thread.stack[f1.func],
                        Value::LuaFunction(cl)
                            if parked == Some(cl) || self
                                .heap
                                .get(cl)
                                .is_ok_and(|lf| {
                                    (lf.data.proto.code[f1.savedpc as usize - 1] & 0x7f)
                                        == u32::from(crate::compile::opcodes::op::Call)
                                })
                    )
            };
        if !fast_call {
            return Ok(false);
        }
        let yield_ci = self.thread.frames[2];
        let wanted = i32::from(yield_ci.nresults);
        if wanted == 1 && narg == 1 {
            let th = &mut *self.thread;
            th.stack[yield_ci.func] = th.stack[th.top - 1];
            th.top = yield_ci.func + 1;
        } else if wanted == 0 {
            self.thread.top = yield_ci.func;
        } else {
            self.move_results(yield_ci.func, narg, wanted)?;
        }
        self.thread.frames.truncate(2);
        Ok(true)
    }

    /// Fails a resume before it starts (`resume_error`): drops the values
    /// from `first` up and pushes `msg`.
    #[cold]
    fn resume_error(&mut self, first: usize, msg: &str) -> Result<Option<usize>, LuaError> {
        self.thread.top = first;
        let msg = self.heap.new_string(msg.as_bytes());
        self.push(Value::String(msg))?;
        Ok(None)
    }

    /// Runs the coroutine that is now the running thread, with the `narg`
    /// arguments of the resume on top, until it yields, returns or fails
    /// (`resume` and `precover`, run by `lua_resume`). `n_ccalls` is the
    /// count of the resumer.
    ///
    /// Returns the number of values yielded or returned, on top of the
    /// stack, or `None` if the coroutine died of an error; then the error
    /// object is on top.
    #[cfg_attr(not(debug_assertions), inline(always))]
    fn run_resume(&mut self, narg: usize, n_ccalls: u32) -> Option<usize> {
        // `L->nCcalls = getCcalls(from)`: no calls that cannot yield.
        self.thread.n_ccalls = n_ccalls;
        self.thread.nny = 0;
        let result = if self.thread.status == ThreadStatus::Ok {
            // Start the body; `call` counts the resume.
            let func = self.thread.top - narg - 1;
            self.call(func, -1)
        } else {
            self.thread.status = ThreadStatus::Ok;
            self.thread.n_ccalls += 1;
            self.thread.tm_floor = self.thread.frames.len();
            // The frame the threaded interpreter parked at the yield (#161).
            // It is frame 1's if that frame runs its closure; the resume
            // shape (`try_prep_fast_yield_resume`) has no other Lua frame.
            #[cfg(all(not(debug_assertions), not(feature = "opcode-stats")))]
            let parked = self.thread.parked.take();
            #[cfg(all(not(debug_assertions), not(feature = "opcode-stats")))]
            let parked_cl = parked.as_ref().map(|f| f.cl);
            #[cfg(any(debug_assertions, feature = "opcode-stats"))]
            let (parked, parked_cl): (Option<()>, Option<Gc<LuaFunction>>) = (None, None);
            match self.try_prep_fast_yield_resume(narg, parked_cl) {
                Ok(true) => self.execute_parked(parked),
                Ok(false) => self.resume_yielded(1, narg),
                Err(e) => Err(e),
            }
        };
        let e = match result {
            Ok(()) => return Some(self.thread.top - 1), // the results
            Err(e) if e.is_yield() => {
                self.thread.status = ThreadStatus::Yield;
                return Some(self.ci().nres as usize);
            }
            Err(e) if e.status == Status::CloseSelf => {
                // `close_thread` has reset the thread; on an error its
                // object is on top.
                return match self.thread.status {
                    ThreadStatus::Error(_) => None,
                    _ => Some(0),
                };
            }
            Err(e) => e,
        };
        // An error kills the coroutine. Its frames stay; the error object
        // goes on top of its stack (`luaD_seterrorobj`).
        self.thread.status = ThreadStatus::Error(e.status);
        let obj = self.error_object(&e);
        let top = self.thread.top;
        self.thread.stack[top] = obj; // in the extra stack space
        self.thread.top = top + 1;
        let ci = self.thread.frames.len() - 1;
        self.thread.frames[ci].top = top + 1;
        None
    }

    // ------------------------------------------------------------------
    // Closing
    // ------------------------------------------------------------------

    /// Closes thread `co`, which is suspended, dead, or the running
    /// coroutine (`lua_closethread`): drops its frames and closes its open
    /// upvalues and pending to-be-closed variables, with the error object
    /// if it died of an error. Returns the error object if it died of an
    /// error or closing failed, which is then removed from its stack.
    ///
    /// If `co` is the running coroutine, its frames are dropped and the
    /// [`Status::CloseSelf`] error is returned, which unwinds to its
    /// resume.
    pub(crate) fn close_thread(&mut self, co: Gc<Thread>) -> Result<Option<Value>, LuaError> {
        let n_ccalls = self.thread.n_ccalls;
        if co == self.thread_ref {
            self.thread.nny = 0;
            let e = self.reset_thread()?;
            self.thread.status = match e {
                Some(e) => ThreadStatus::Error(e.status),
                None => ThreadStatus::Ok,
            };
            return Err(LuaError {
                status: Status::CloseSelf,
            });
        }
        self.switch_to(co)?;
        self.thread.n_ccalls = n_ccalls;
        self.thread.nny = 0;
        let failed = match self.reset_thread() {
            Ok(e) => Ok(e.is_some()),
            // A `__close` closed the coroutine again, from inside: that
            // finished the closing, and its unwinding stops here (the
            // base level of the thread is this close).
            Err(e) if e.status == Status::CloseSelf => {
                let failed = matches!(self.thread.status, ThreadStatus::Error(_));
                self.thread.status = ThreadStatus::Ok;
                Ok(failed)
            }
            Err(e) => Err(e),
        };
        let result = failed.map(|failed| {
            failed.then(|| {
                // Move the error object (`lua_xmove`).
                self.thread.top -= 1;
                self.thread.stack[self.thread.top]
            })
        });
        self.switch_back()?;
        self.heap.get_mut(co)?.clear_dead();
        result
    }

    /// Resets the running thread to its base frame and closes everything
    /// pending (`luaE_resetthread`). Returns the error it died of or that
    /// closing raised, whose object is then the only value on the stack;
    /// otherwise the stack is empty.
    fn reset_thread(&mut self) -> Result<Option<LuaError>, LuaError> {
        let status = self.thread.status;
        // `resetCI`
        #[cfg(all(not(debug_assertions), not(feature = "opcode-stats")))]
        {
            self.thread.parked = None;
        }
        self.thread.frames.truncate(1);
        self.thread.clear_cont_from(1);
        self.thread.frames[0] = CallInfo::base();
        self.thread.stack[0] = Value::Nil;
        self.thread.status = ThreadStatus::Ok;
        self.thread.errfunc = 0;
        let e = match status {
            ThreadStatus::Error(status) => {
                // The error object is on top (see `run_resume`).
                let value = self.thread.stack[self.thread.top - 1];
                let e = self.error_with_status(status, value);
                Some(self.close_protected(1, e))
            }
            _ => self.close_normally(1),
        };
        if let Some(e) = e {
            if e.passes_protected() {
                return Err(e); // a `__close` closed the coroutine itself
            }
            let obj = self.error_object(&e);
            self.thread.stack[1] = obj;
            self.thread.top = 2;
        } else {
            self.thread.top = 1;
        }
        self.thread.shrink_stack(self.max_lua_stack);
        self.heap.sync_running_thread(&self.thread);
        Ok(e)
    }

    /// Closes the upvalues and to-be-closed variables at or above `level`
    /// without an error (`luaD_closeprotected` with `LUA_OK`). If a
    /// `__close` fails, the rest are closed with its error, which is
    /// returned.
    pub(super) fn close_normally(&mut self, level: usize) -> Option<LuaError> {
        let frames = self.thread.frames.len();
        let n_ccalls = self.thread.n_ccalls;
        let nny = self.thread.nny;
        self.thread.nny += 1; // closing cannot yield
        let result = self.close(level, None);
        self.thread.nny = nny;
        match result {
            Ok(_) => None,
            Err(e) => {
                if !e.passes_protected() {
                    self.thread.frames.truncate(frames);
                    self.thread.n_ccalls = n_ccalls;
                    return Some(self.close_protected(level, e));
                }
                Some(e)
            }
        }
    }
}
