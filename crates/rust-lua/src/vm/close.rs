//! Upvalues and to-be-closed variables (`lfunc.c`).
//!
//! A thread keeps its open upvalues sorted by stack slot
//! (`Thread::open_upvals`, the reference's `openupval` list). Closing a
//! scope closes the upvalues at or above its first slot: their values move
//! out of the stack into the upvalues.
//!
//! Pending close slots are stored in increasing order on the thread. A
//! slot is removed before its method runs, so errors and yields can resume
//! closing the remaining slots without calling a method twice.

use super::debug::local_name;
use super::execute::is_false;
use super::{LuaError, State, Status};
use crate::compile::opcodes::TagMethod;
use crate::heap::Gc;
use crate::value::{Upvalue, Value};
use alloc::format;

impl State {
    /// The open upvalue for stack slot `level`, created if there is none
    /// (`luaF_findupval`). Closures created in the same scope share it.
    pub(crate) fn find_upval(&mut self, level: usize) -> Gc<Upvalue> {
        let list = &self.thread.open_upvals;
        // The most recent scopes are at the end.
        let mut pos = list.len();
        while pos > 0 {
            let (slot, uv) = list[pos - 1];
            if slot == level {
                return uv;
            }
            if slot < level {
                break;
            }
            pos -= 1;
        }
        let uv = self.heap.alloc(Upvalue::Open {
            thread: self.thread_ref,
            index: level,
        });
        let old_cap = self.thread.open_upvals.capacity();
        if pos == self.thread.open_upvals.len() {
            self.thread.open_upvals.push((level, uv));
        } else {
            self.thread.open_upvals.insert(pos, (level, uv));
        }
        if self.thread.open_upvals.capacity() != old_cap {
            self.thread.refresh_extra_bytes();
        }
        uv
    }

    /// Closes the open upvalues at or above stack slot `level`
    /// (`luaF_closeupval`).
    pub(crate) fn close_upvals(&mut self, level: usize) -> Result<(), LuaError> {
        while let Some(&(slot, uv)) = self.thread.open_upvals.last() {
            if slot < level {
                break;
            }
            self.thread.open_upvals.pop();
            let value = self.thread.stack[slot];
            self.heap.close_upvalue(uv, value)?;
        }
        Ok(())
    }

    /// Closes the upvalues and to-be-closed variables at or above stack
    /// slot `level` (`luaF_close`). `status` is how the scope ends: normally
    /// (`None`) or by an error. Returns `level`, which stays valid because
    /// positions are indices. On error, the caller must put the error
    /// object at `top - 1`; normal closing preserves top and return values.
    pub(crate) fn close(
        &mut self,
        level: usize,
        status: Option<Status>,
    ) -> Result<usize, LuaError> {
        if self
            .thread
            .open_upvals
            .last()
            .is_some_and(|&(slot, _)| slot >= level)
        {
            self.close_upvals(level)?;
        }
        if self.thread.tbc.is_empty() {
            return Ok(level);
        }
        // An error is rooted on top by the unwinder. Copy it before
        // changing top; each close call anchors it again below its arguments.
        let error = status.map(|_| self.thread.stack[self.thread.top - 1]);
        while let Some(&slot) = self.thread.tbc.last() {
            if slot < level {
                break;
            }
            self.thread.tbc.pop();
            let value = self.thread.stack[slot];
            let tm = self.get_tm(value, TagMethod::Close)?;
            if let Some(error) = error {
                // Everything above the variable is dead during unwinding
                // (`prepcallclosemth` / `luaD_seterrorobj`).
                self.thread.stack[slot + 1] = error;
                self.thread.top = slot + 2;
            }
            let top = self.thread.top;
            self.check_stack(3)?;
            self.thread.stack[top] = tm;
            self.thread.stack[top + 1] = value;
            let nargs = if let Some(error) = error {
                self.thread.stack[top + 2] = error;
                2
            } else {
                // Lua 5.5 omits the second argument on a normal exit.
                1
            };
            self.thread.top = top + 1 + nargs;
            self.call(top, 0)?;
            self.thread.top = top;
        }
        if let Some(error) = error {
            self.error_value = error;
        }
        Ok(level)
    }

    /// Marks stack slot `level` as a to-be-closed variable
    /// (`luaF_newtbcupval`, `OP_TBC`).
    pub(crate) fn new_tbc_upval(&mut self, level: usize) -> Result<(), LuaError> {
        let value = self.thread.stack[level];
        if is_false(value) {
            return Ok(());
        }
        if self.get_tm(value, TagMethod::Close)?.is_nil() {
            let frame = *self.ci();
            let name = if let Value::LuaFunction(f) = self.thread.stack[frame.func] {
                let data = self.heap.get(f)?.data.clone();
                local_name(&data.proto, level - frame.func, frame.savedpc as usize - 1)
                    .unwrap_or(b"?")
                    .to_vec()
            } else {
                b"?".to_vec()
            };
            let name = alloc::string::String::from_utf8_lossy(&name);
            return Err(self.runerror(format!("variable '{name}' got a non-closable value")));
        }
        // The compiler declares to-be-closed variables in increasing
        // registers and closes them before reusing one; a binary chunk may
        // not, and the list must stay sorted.
        if self.thread.tbc.last().is_some_and(|&slot| slot >= level) {
            return Err(self.runerror("to-be-closed variable out of order"));
        }
        let old_cap = self.thread.tbc.capacity();
        self.thread.tbc.push(level);
        if self.thread.tbc.capacity() != old_cap {
            self.thread.refresh_extra_bytes();
        }
        Ok(())
    }
}
