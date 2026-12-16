//! Debug hooks (#15): calling the hook for an event (`luaD_hook`), the call
//! and return events (`luaD_hookcall`, `rethook`), the line and count
//! events of the interpreter loop (`luaG_tracecall`, `luaG_traceexec`),
//! and the interrupt flag of the embedding API.
//!
//! The hook state lives on each thread ([`HookState`]). The hook itself is
//! the one of the debug library (`hookf`, in `dblib.rs`), which looks up the
//! Lua function `debug.sethook` registered for the thread and calls it with
//! the event name and the line.
//!
//! # Cost when no hook is set
//!
//! The interpreter loop keeps a local `trap` flag, as the reference does,
//! and tests only that flag before each instruction. The flag is refreshed
//! ([`State::hook_trap`]) when a frame starts or continues, after jumps and
//! after instructions that can run other code (calls, metamethods), which
//! is where the reference runs `updatetrap`. A call or return tests the
//! thread's hook mask once.
//!
//! # Interrupts
//!
//! [`State::interrupt`] is an atomic flag that another thread, or a signal
//! handler, can set through the embedding API's `InterruptHandle`. The
//! `trap` refresh reads it, so the next instruction of a Lua function
//! fails with `interrupted!`, as the hook `lstop` of `lua.c` makes it do
//! (a `luaL_error`, so the message has the position of the function that
//! called the interrupted one). Like every hook, it waits while another
//! hook runs.

use core::sync::atomic::Ordering;

use super::builtins::is_function;
use super::{LUA_MINSTACK, LuaError, State};
use crate::compile::opcodes::is_it;
use crate::compile::proto::PF_VAHID;
use crate::value::hook::{Event, MASKCALL, MASKCOUNT, MASKLINE, MASKRET};
use crate::value::{Value, cist};

/// The registry key of the table that maps threads to their hook
/// functions (`HOOKKEY`).
pub(super) const HOOKKEY: &str = "_HOOKKEY";

/// The hook dispatcher (`hookf`): calls the function registered in the
/// registry's `_HOOKKEY` table for the running thread, if any, with the
/// event name and the line of a line event (else `nil`). The call cannot
/// yield, as `lua_call` from a hook cannot.
///
/// Kept in `hook.rs` instead of `dblib.rs` so debug hooks still work when
/// the `lib-debug` Cargo feature is disabled.
fn call_hook(state: &mut State, event: Event, line: Option<u32>) -> Result<(), LuaError> {
    let Value::Table(hooks) = state.raw_get_str(state.registry, HOOKKEY)? else {
        return Ok(());
    };
    let f = state.heap.table_get(hooks, state.running_thread_value())?;
    if !is_function(f) {
        return Ok(());
    }
    let func = state.thread.top;
    state.push(f)?;
    let name = state.new_string(event.name().as_bytes());
    state.push(name)?;
    state.push(line.map_or(Value::Nil, |l| Value::Integer(i64::from(l))))?;
    state.call_noyield(func, 0)
}

impl State {
    /// Whether a line or count hook is set. Only then does `luaG_traceexec`
    /// run before each instruction, so only then is it visible that
    /// `lvm.c` skips it for an `OP_TFORCALL` reached by `goto l_tforcall`
    /// and an `OP_TFORLOOP` reached by `goto l_tforloop`.
    #[inline]
    pub(crate) fn line_or_count_hooked(&self) -> bool {
        self.thread.hooks.mask & (MASKLINE | MASKCOUNT) != 0
    }

    /// Whether the interpreter loop must check hooks before the next
    /// instruction: a line or count hook is set on the running thread, or
    /// an interrupt is pending (the `trap` of `luaV_execute`).
    #[cfg_attr(not(debug_assertions), inline(always))]
    pub(crate) fn hook_trap(&self) -> bool {
        self.thread.hooks.mask & (MASKLINE | MASKCOUNT) != 0
            || self.interrupt.load(Ordering::Relaxed)
    }

    /// Calls the hook for `event` with the running frame as the hooked
    /// function (`luaD_hook`), unless the thread has no hook or a hook is
    /// running already. `line` is the line of a line event, else `None`;
    /// `ftransfer` and `ntransfer` are the transferred values of a call or
    /// return event, for `debug.getinfo`'s `r` option.
    ///
    /// The hook runs above the whole frame (its registers are kept), with
    /// at least [`LUA_MINSTACK`] free slots; afterwards the top and the
    /// frame's top are restored.
    #[cold]
    #[inline(never)]
    pub(crate) fn hook(
        &mut self,
        event: Event,
        line: Option<u32>,
        ftransfer: usize,
        ntransfer: usize,
    ) -> Result<(), LuaError> {
        let hooks = &mut self.thread.hooks;
        if !hooks.hook || hooks.in_hook {
            return Ok(());
        }
        hooks.ftransfer = ftransfer as u32;
        hooks.ntransfer = ntransfer as u32;
        let ci = self.thread.frames.len() - 1;
        let top = self.thread.top;
        let ci_top = self.thread.frames[ci].top;
        if self.thread.frames[ci].is_lua() && top < ci_top {
            self.thread.top = ci_top; // protect the entire activation register
        }
        self.check_stack(LUA_MINSTACK)?;
        let min_top = self.thread.top + LUA_MINSTACK;
        let frame = &mut self.thread.frames[ci];
        frame.top = frame.top.max(min_top);
        frame.status |= cist::HOOKED;
        self.thread.hooks.in_hook = true; // no hooks inside a hook
        let result = call_hook(self, event, line);
        self.thread.hooks.in_hook = false;
        let frame = &mut self.thread.frames[ci];
        frame.top = ci_top;
        frame.status &= !cist::HOOKED;
        self.thread.top = top;
        result
    }

    /// The call event of Lua frame `ci`, the running one (`luaD_hookcall`):
    /// a `tail call` event if a tail call entered it. Also starts the line
    /// events of the function (`oldpc`).
    #[cold]
    #[inline(never)]
    pub(crate) fn hook_call(&mut self, ci: usize, numparams: usize) -> Result<(), LuaError> {
        self.thread.hooks.oldpc = 0;
        if self.thread.hooks.mask & MASKCALL == 0 {
            return Ok(());
        }
        let event = if self.thread.frames[ci].status & cist::TAIL != 0 {
            Event::TailCall
        } else {
            Event::Call
        };
        // Hooks assume that `pc` is already incremented.
        self.thread.frames[ci].savedpc += 1;
        let result = self.hook(event, None, 1, numparams);
        self.thread.frames[ci].savedpc -= 1;
        result
    }

    /// The call event of the Rust function that frame `ci` (the running
    /// one) starts, with its `narg` arguments (the hook part of
    /// `precallC`).
    #[cold]
    #[inline(never)]
    pub(crate) fn hook_rust_call(&mut self, narg: usize) -> Result<(), LuaError> {
        if self.thread.hooks.mask & MASKCALL != 0 {
            self.hook(Event::Call, None, 1, narg)?;
        }
        Ok(())
    }

    /// The return event of frame `ci`, the running one, with its `nres`
    /// results on top of the stack (`rethook`). It also sets `oldpc` to the
    /// calling instruction of the caller, even without a return hook, so
    /// that the line hook sees no new line when the caller continues.
    #[cold]
    #[inline(never)]
    pub(crate) fn hook_return(&mut self, ci: usize, nres: usize) -> Result<(), LuaError> {
        if self.thread.hooks.mask & MASKRET != 0 {
            let firstres = self.thread.top - nres;
            let frame = self.thread.frames[ci];
            // A vararg function with hidden arguments: back to the virtual
            // `func`.
            let mut delta = 0;
            if let Some(data) = self.lua_data(&self.thread, ci) {
                let p = &data.proto;
                if p.flag & PF_VAHID != 0 {
                    delta = frame.nextraargs as usize + usize::from(p.numparams) + 1;
                }
            }
            self.thread.frames[ci].func += delta;
            let ftransfer = firstres - (frame.func + delta);
            let result = self.hook(Event::Return, None, ftransfer, nres);
            self.thread.frames[ci].func -= delta;
            result?;
        }
        if let Some(caller) = ci.checked_sub(1) {
            let frame = self.thread.frames[caller];
            if frame.is_lua() {
                self.thread.hooks.oldpc = frame.savedpc.saturating_sub(1);
            }
        }
        Ok(())
    }

    /// The call hook when Lua frame `ci` starts (`luaG_tracecall`): only
    /// at its first instruction (not when it continues after a call or a
    /// resume), and for a vararg function only at `OP_VARARGPREP`, after
    /// the arguments are adjusted. Returns `false` if the loop must not
    /// check hooks before that first `OP_VARARGPREP` (its `trap`).
    #[cold]
    #[inline(never)]
    pub(crate) fn trace_call(&mut self, ci: usize) -> Result<bool, LuaError> {
        if self.thread.frames[ci].savedpc != 0 {
            return Ok(true);
        }
        let Some(data) = self.lua_data(&self.thread, ci) else {
            return Ok(true);
        };
        if data.proto.is_vararg() {
            return Ok(false); // hooks will start at `OP_VARARGPREP`
        }
        self.hook_call(ci, usize::from(data.proto.numparams))?;
        Ok(true)
    }

    /// The hooks before instruction `pc` of Lua frame `ci`, the running one
    /// (`luaG_traceexec`): a pending interrupt, the count event, and the
    /// line event when the instruction is on a new line or a jump went
    /// back. Returns whether the loop must keep checking (its `trap`).
    #[cold]
    #[inline(never)]
    pub(crate) fn trace_exec(
        &mut self,
        ci: usize,
        pc: usize,
        code: &[u32],
    ) -> Result<bool, LuaError> {
        if self.interrupt.load(Ordering::Relaxed) && !self.thread.hooks.in_hook {
            self.interrupt.store(false, Ordering::Relaxed);
            self.thread.frames[ci].savedpc = (pc + 1) as u32;
            if !is_it(code[pc]) {
                self.thread.top = self.thread.frames[ci].top; // correct the top
            }
            return Err(self.l_error(b"interrupted!"));
        }
        let mask = self.thread.hooks.mask;
        if mask & (MASKLINE | MASKCOUNT) == 0 {
            return Ok(false); // no hooks: don't stop again
        }
        // The reference is always the next instruction.
        self.thread.frames[ci].savedpc = (pc + 1) as u32;
        let hooks = &mut self.thread.hooks;
        let counthook = mask & MASKCOUNT != 0 && {
            hooks.count -= 1;
            hooks.count == 0
        };
        if counthook {
            hooks.count = hooks.base_count; // reset the count
        } else if mask & MASKLINE == 0 {
            return Ok(true); // no line hook and the count is not 0
        }
        if !is_it(code[pc]) {
            self.thread.top = self.thread.frames[ci].top; // the top is not in use
        }
        if counthook {
            self.hook(Event::Count, None, 0, 0)?;
        }
        if mask & MASKLINE != 0 {
            let Some(data) = self.lua_data(&self.thread, ci) else {
                return Ok(true);
            };
            let p = &data.proto;
            // `oldpc` may be invalid; use 0 then.
            let oldpc = Some(self.thread.hooks.oldpc as usize)
                .filter(|&old| old < code.len())
                .unwrap_or(0);
            // A jump back (a loop) or a new line.
            if pc <= oldpc || p.changed_line(oldpc, pc) {
                let line = p.line(pc);
                self.hook(Event::Line, line, 0, 0)?;
            }
            self.thread.hooks.oldpc = pc as u32;
        }
        Ok(true)
    }

    /// The value of the running thread, the key of its hook function.
    pub(crate) fn running_thread_value(&self) -> Value {
        Value::Thread(self.thread_ref)
    }
}
