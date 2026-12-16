//! The value stack of a thread (the stack parts of `ldo.c`).
//!
//! The stack is a `Vec<Value>` whose length is the stack size plus
//! [`EXTRA_STACK`]: the reference's `stack` up to `stack_last +
//! EXTRA_STACK`. Code that pushes a few values without checking (calls of
//! metamethods) may use the extra slots. Every position is an index, so
//! reallocating the stack invalidates nothing (`relstack`/`correctstack`
//! are not needed).

use super::{LuaError, State, Status};
use crate::value::{Thread, ThreadInner, Value};

/// The largest stack size, in slots (`LUAI_MAXSTACK`).
pub(crate) const LUAI_MAXSTACK: usize = 1_000_000;

/// Slots after the stack size that are always allocated (`EXTRA_STACK`).
pub(crate) const EXTRA_STACK: usize = 5;

/// Free slots a Rust function gets (`LUA_MINSTACK`).
pub(crate) const LUA_MINSTACK: usize = 20;

/// The initial stack size (`BASIC_STACK_SIZE`).
pub(crate) const BASIC_STACK_SIZE: usize = 2 * LUA_MINSTACK;

/// Slots added to the Lua stack limit to handle a stack overflow
/// (`STACKERRSPACE`).
const STACK_ERR_SPACE: usize = 200;

/// Stack allocation length (including [`EXTRA_STACK`]) that the threaded
/// VM's 256-slot register window needs for a frame with `base <= 8`
/// (`grow_fast_window`).
pub(crate) const FAST_WINDOW_STACK_LEN: usize = 264;

impl Thread {
    /// A stack of the initial size, with nothing on it.
    pub(crate) fn with_basic_stack() -> Thread {
        let mut thread = Thread::from_inner(ThreadInner {
            stack: alloc::vec![Value::Nil; BASIC_STACK_SIZE + EXTRA_STACK],
            ..ThreadInner::default()
        });
        thread.refresh_extra_bytes();
        thread
    }
}

impl ThreadInner {
    /// The stack size (`stacksize`): the slots up to `stack_last`.
    #[inline]
    pub(crate) fn stack_size(&self) -> usize {
        self.stack.len() - EXTRA_STACK
    }

    /// Reallocates the stack to `size` slots plus [`EXTRA_STACK`]
    /// (`luaD_reallocstack`). New slots are `nil`.
    fn realloc_stack(&mut self, size: usize) {
        self.stack.resize(size + EXTRA_STACK, Value::Nil);
        if self.stack.capacity() > 2 * self.stack.len() {
            self.stack.shrink_to_fit();
        }
        self.refresh_extra_bytes();
    }

    /// Shrinks the stack if it is much larger than the part in use
    /// (`luaD_shrinkstack`). Never shrinks below `min_size` (a logical stack
    /// size, clamped to `max_stack`).
    pub(crate) fn shrink_stack_min(&mut self, max_stack: usize, min_size: usize) {
        let min_size = min_size.min(max_stack);
        let in_use = (self.live_len() + 1).max(LUA_MINSTACK);
        let max = if in_use > max_stack / 3 {
            max_stack
        } else {
            in_use * 3
        }
        .max(min_size);
        if in_use <= max_stack && self.stack_size() > max {
            let size = if in_use > max_stack / 2 {
                max_stack
            } else {
                (in_use * 2).max(min_size)
            };
            self.realloc_stack(size);
        }
        // `luaE_shrinkCI`: release excess call-frame capacity after deep
        // recursion so catching an error leaves the state usable.
        let min_frames = (self.frames.len() * 2).max(16);
        if self.frames.capacity() > min_frames * 2 {
            self.frames.shrink_to(min_frames);
            self.refresh_extra_bytes();
        }
    }

    /// Shrinks the running thread's stack (`luaD_shrinkstack`) after a
    /// caught error or a collection. With `keep_window`, a stack that
    /// already holds the threaded register window keeps at least
    /// [`FAST_WINDOW_STACK_LEN`] logical slots (clamped to `max_stack`), the
    /// minimum the collector has always kept: those bytes are already
    /// counted, and the next fast-path entry does not grow the stack again.
    /// The headroom of [`EXTRA_STACK`] above the window also keeps frames
    /// whose base is up to 13 inside it. A smaller stack is never enlarged.
    ///
    /// Pass `keep_window = false` under memory pressure (emergency GC or
    /// recovery from [`Status::Memory`]) so the window can be reclaimed.
    ///
    /// [`Status::Memory`]: super::Status::Memory
    pub(crate) fn shrink_stack_keeping_window(&mut self, max_stack: usize, keep_window: bool) {
        let min_size = if keep_window && self.stack.len() >= FAST_WINDOW_STACK_LEN {
            FAST_WINDOW_STACK_LEN
        } else {
            0
        };
        self.shrink_stack_min(max_stack, min_size);
    }

    /// [`shrink_stack_keeping_window`](Self::shrink_stack_keeping_window)
    /// after a protected call caught an error: with `keep_window`, the stack
    /// also keeps 256 slots above the ones in use, the window of the next
    /// frame the caller pushes, whose base is at most that. Otherwise an
    /// error caught in a loop shrank the stack below the window that the
    /// loop's next call grew back, a `realloc` down and up on every error
    /// (#159). The collector keeps the smaller minimum: there the larger one
    /// changed how often a run of the threaded interpreter left it.
    pub(crate) fn shrink_stack_after_error(&mut self, max_stack: usize, keep_window: bool) {
        let min_size = if keep_window && self.stack.len() >= FAST_WINDOW_STACK_LEN {
            FAST_WINDOW_STACK_LEN.max(self.live_len() + 256)
        } else {
            0
        };
        self.shrink_stack_min(max_stack, min_size);
    }

    /// Shrinks the stack if it is much larger than the part in use
    /// (`luaD_shrinkstack`). Called after errors and by the collector, so a
    /// stack that grew by [`STACK_ERR_SPACE`] for a stack overflow can be
    /// used normally again.
    pub(crate) fn shrink_stack(&mut self, max_stack: usize) {
        self.shrink_stack_min(max_stack, 0);
    }
}

impl State {
    /// Makes sure that more than `n` slots are free above the top
    /// (`luaD_checkstack`).
    #[cfg_attr(not(debug_assertions), inline(always))]
    pub(crate) fn check_stack(&mut self, n: usize) -> Result<(), LuaError> {
        let th = &self.thread;
        if th.stack.len() <= th.top + n + EXTRA_STACK {
            self.grow_stack(n)?;
        }
        Ok(())
    }

    /// Grows the stack by at least `n` slots (`luaD_growstack`). Beyond
    /// [`State::max_lua_stack`] this is a `stack overflow` error; the stack
    /// then gets room to handle it, and needing more while it is handled is
    /// an `error in error handling`.
    #[cold]
    pub(crate) fn grow_stack(&mut self, n: usize) -> Result<(), LuaError> {
        let max_stack = self.max_lua_stack;
        let size = self.thread.stack_size();
        if size > max_stack {
            // Already using the extra space for a stack overflow.
            return Err(self.error_in_error_handling());
        }
        if n < max_stack {
            let needed = self.thread.top + n;
            let new_size = (size + (size >> 1)).min(max_stack).max(needed);
            if new_size <= max_stack {
                let extra = (new_size + EXTRA_STACK)
                    .saturating_sub(self.thread.stack.capacity())
                    .saturating_mul(core::mem::size_of::<Value>());
                if self.check_memory(extra).is_err() {
                    let min_extra = (needed + EXTRA_STACK)
                        .saturating_sub(self.thread.stack.capacity())
                        .saturating_mul(core::mem::size_of::<Value>());
                    if needed < new_size && self.check_memory(min_extra).is_ok() {
                        self.thread.realloc_stack(needed);
                        self.heap.sync_running_thread(&self.thread);
                        return Ok(());
                    }
                    return Err(self.memory_error());
                }
                // Emergency GC inside `check_memory` may have shrunk the stack;
                // ensure the new size still covers `needed`.
                let cur_size = self.thread.stack_size();
                let final_size = (cur_size + (cur_size >> 1)).min(max_stack).max(needed);
                self.thread.realloc_stack(final_size);
                self.heap.sync_running_thread(&self.thread);
                return Ok(());
            }
        }
        let err_size = max_stack + STACK_ERR_SPACE;
        let err_extra = (err_size + EXTRA_STACK)
            .saturating_sub(self.thread.stack.capacity())
            .saturating_mul(core::mem::size_of::<Value>());
        self.check_memory(err_extra)?;
        self.thread.realloc_stack(err_size);
        self.heap.sync_running_thread(&self.thread);
        Err(self.runerror("stack overflow"))
    }

    /// The `error in error handling` error (`luaD_errerr`).
    #[cold]
    pub(crate) fn error_in_error_handling(&mut self) -> LuaError {
        let msg = self.heap.new_string(b"error in error handling");
        self.error_with_status(Status::ErrorHandling, Value::String(msg))
    }

    /// Pushes `value` onto the stack, growing it if needed.
    #[inline]
    pub(crate) fn push(&mut self, value: Value) -> Result<(), LuaError> {
        let th = &mut self.thread;
        if let Some(ci) = th.frames.last() {
            if th.top < ci.top {
                let top = th.top;
                if let Some(slot) = th.stack.get_mut(top) {
                    *slot = value;
                    th.top = top + 1;
                    return Ok(());
                }
            }
        }
        self.push_slow(value)
    }

    #[cold]
    fn push_slow(&mut self, value: Value) -> Result<(), LuaError> {
        if self.thread.stack.len() <= self.thread.top + 1 + EXTRA_STACK {
            // Keep a freshly allocated `value` alive if `grow_stack` triggers
            // an emergency collection.
            let root = value.gc_ref().map(|_| self.rust_roots.add(value));
            let res = self.grow_stack(1);
            if let Some(root) = root {
                self.rust_roots.remove(root);
            }
            res?;
        }
        let th = &mut *self.thread;
        th.stack[th.top] = value;
        th.top += 1;
        if let Some(ci) = th.frames.last_mut() {
            ci.top = ci.top.max(th.top);
        }
        Ok(())
    }
}
