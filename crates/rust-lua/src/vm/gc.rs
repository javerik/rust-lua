//! The VM side of the collector: safe points, roots and finalizer calls
//! (`luaC_checkGC`, `GCTM` and `luaC_freeallobjects` of `lgc.c`).
//!
//! The collector itself lives in `heap/gc/`; it knows nothing about the VM.
//! This file assembles the [`Roots`] from the [`State`], counts the running
//! thread's buffers before a collection reads the heap size, decides when
//! collection runs (the heap's debt), and runs the steps that
//! `collectgarbage` asks for, and calls the `__gc` finalizers.

use super::{LuaError, State};
use crate::heap::{GcKind, GcRef, GcState, Roots};
use crate::value::{Value, cist};

impl State {
    /// A safe point of the collector (`luaC_checkGC`): steps the collector
    /// if the debt is not positive and collection is running
    /// (`collectgarbage("stop")` turns it off, and it is off while a
    /// finalizer runs or the state closes). A step that reaches
    /// `GcState::CallFin` calls one pending finalizer (`GCTM`).
    ///
    /// The tests replace the pacing with two stress modes: `gc_stress`
    /// runs a full collection at every safe point (to find missing roots)
    /// and `gc_step_stress` runs exactly one bounded step (to find missing
    /// barriers).
    #[cfg_attr(not(debug_assertions), inline(always))]
    pub(crate) fn check_gc(&mut self) -> Result<(), LuaError> {
        #[cfg(test)]
        let due = self.gc_stress || self.gc_step_stress || self.heap.should_collect();
        #[cfg(not(test))]
        let due = self.heap.should_collect();
        if due && self.gc_is_running() {
            #[cfg(test)]
            {
                if self.gc_stress {
                    self.collect_garbage();
                    return self.check_memory(0);
                } else if self.gc_step_stress {
                    self.with_roots(|heap, roots| {
                        heap.step_once(roots);
                    });
                    self.call_finalizers_after_step();
                    return self.check_memory(0);
                }
            }
            self.with_roots(|heap, roots| {
                heap.step(roots);
            });
            self.call_finalizers_after_step();
        }
        if self.closed {
            return Ok(());
        }
        self.check_memory(0)
    }

    /// Estimated bytes currently used by the heap and the running thread.
    #[inline]
    pub(crate) fn used_memory(&self) -> usize {
        self.heap.used_bytes(&self.thread)
    }

    /// Whether `extra` more bytes fit under the memory limit without a
    /// collection, counting the running thread's current stack; always
    /// `true` without a limit. Unlike [`check_memory`](Self::check_memory)
    /// it never collects or fails: speculative fast paths (stack windows,
    /// #111) skip their growth when it is `false`.
    #[inline(always)]
    pub(crate) fn has_headroom(&self, extra: usize) -> bool {
        match self.heap.memory_limit() {
            None => true,
            Some(limit) => self.used_memory().saturating_add(extra) <= limit,
        }
    }

    /// Checks that adding `extra` bytes stays within the configured memory
    /// limit (`luaM_malloc_` / `tryagain`). When no limit is configured this
    /// is a no-op. If the limit would be exceeded, runs an emergency full
    /// collection without finalizers and re-checks; if still over the limit,
    /// raises [`Status::Memory`](super::Status::Memory) (`not enough memory`).
    #[cfg_attr(not(debug_assertions), inline(always))]
    pub(crate) fn check_memory(&mut self, extra: usize) -> Result<(), LuaError> {
        let Some(limit) = self.heap.memory_limit() else {
            return Ok(());
        };
        if self.used_memory().saturating_add(extra) <= limit {
            return Ok(());
        }
        self.check_memory_slow(limit, extra)
    }

    #[cold]
    fn check_memory_slow(&mut self, limit: usize, extra: usize) -> Result<(), LuaError> {
        self.emergency_gc();
        if self.used_memory().saturating_add(extra) > limit {
            return Err(self.memory_error());
        }
        Ok(())
    }

    /// Runs an emergency full collection without calling any `__gc`
    /// finalizers (`luaC_fullgc(L, 1)` with `g->gcemergency = 1`).
    ///
    /// Preserves every live stack slot up to [`Thread::live_len`](crate::value::Thread::live_len)
    /// because callers (stack growth, table resize, string building) may
    /// trigger this mid-opcode when `thread.top` is below the running
    /// frame's top.
    #[cold]
    pub(crate) fn emergency_gc(&mut self) {
        if self.gc_emergency || self.closed {
            return;
        }
        self.gc_emergency = true;
        let saved_top = self.thread.top;
        self.thread.top = self.thread.live_len();
        match self.heap.gc_kind() {
            GcKind::GenMinor => {
                // `fullgen` with `gcemergency = 1`: switch to incremental,
                // finish the sweep without calling finalizers, then run the
                // generational full cycle without calling finalizers.
                self.heap.minor_to_inc(GcKind::Incremental);
                self.with_roots(|heap, roots| {
                    heap.finish_cycle(roots);
                    heap.enter_gen(roots);
                });
            }
            GcKind::Incremental => {
                self.with_roots(|heap, roots| {
                    heap.full_gc(roots);
                });
            }
            GcKind::GenMajor => {
                self.heap.set_gc_kind(GcKind::Incremental);
                self.with_roots(|heap, roots| {
                    heap.full_gc(roots);
                });
                self.heap.set_gc_kind(GcKind::GenMajor);
            }
        }
        self.heap.clear_table_pool();
        self.thread.top = saved_top;
        self.gc_emergency = false;
    }

    /// Whether automatic collection runs (`gcrunning`): the user has not
    /// stopped it and no internal stop (`GCSTPGC`, `GCSTPCLS`) is set.
    #[cfg_attr(not(debug_assertions), inline(always))]
    pub(crate) fn gc_is_running(&self) -> bool {
        self.gc_running && !self.gc_stopped_internally()
    }

    /// Whether the collector is stopped internally (`gcstp & (GCSTPGC |
    /// GCSTPCLS)`): a finalizer is running or the state is closing. Every
    /// `collectgarbage` option fails then, as `lua_gc` returns -1.
    #[cfg_attr(not(debug_assertions), inline(always))]
    pub(crate) fn gc_stopped_internally(&self) -> bool {
        self.gc_in_finalizer || self.closed
    }

    /// The finalizer calls of a step, which the heap cannot make: an
    /// incremental step that ends in `GcState::CallFin` calls the next
    /// finalizer (`GCTM`); a minor collection, or a major one that returned
    /// to minor mode, calls all of them (`finishgencycle` →
    /// `callallpendingfinalizers`).
    fn call_finalizers_after_step(&mut self) {
        if self.heap.gc_state() == GcState::CallFin {
            self.call_one_finalizer();
        } else if self.heap.gc_kind() == GcKind::GenMinor {
            self.call_all_pending_finalizers();
        }
    }

    /// One step requested by `collectgarbage("step", n)` (`lua_gc` with
    /// `LUA_GCSTEP`): lowers the debt by `n` bytes, runs a step if the debt
    /// is not positive, and reports whether a cycle finished. The step runs
    /// even when `collectgarbage("stop")` turned automatic collection off,
    /// and it calls a pending finalizer like any step.
    pub(crate) fn collect_step(&mut self, n: i64) -> bool {
        let new_debt = if n <= 0 {
            0
        } else {
            self.heap.debt().saturating_sub(n)
        };
        self.heap.set_debt(new_debt);
        if !self.heap.should_collect() {
            return false;
        }
        self.with_roots(|heap, roots| {
            heap.step(roots);
        });
        self.call_finalizers_after_step();
        self.heap.gc_state() == GcState::Pause
    }

    /// Runs a full collection (`luaC_fullgc`): `fullgen` in minor mode,
    /// `fullinc` otherwise (a major collection runs it as an incremental
    /// cycle and stays in major mode).
    pub(crate) fn collect_garbage(&mut self) {
        match self.heap.gc_kind() {
            GcKind::GenMinor => {
                // `fullgen`
                self.heap.minor_to_inc(GcKind::Incremental);
                self.enter_gen();
            }
            GcKind::Incremental => self.full_inc(),
            GcKind::GenMajor => {
                self.heap.set_gc_kind(GcKind::Incremental);
                self.full_inc();
                self.heap.set_gc_kind(GcKind::GenMajor);
            }
        }
    }

    /// A full incremental collection (`fullinc`). Finalizers left over from
    /// the previous cycle run first, as `fullinc` finishes that cycle; the
    /// finalizers of the objects this collection finds dead run right
    /// after it, and the collection ends in pause once they ran
    /// ([`Heap::finish_full_gc`](crate::heap::Heap::finish_full_gc)). The dead part of the running stack (above
    /// [`Thread::live_len`](crate::value::Thread::live_len)) is cleared
    /// first, so it keeps nothing alive; the other threads clear theirs
    /// when they stop running.
    fn full_inc(&mut self) {
        if self.heap.gc_state() == GcState::CallFin {
            self.call_all_pending_finalizers();
        }
        self.with_roots(|heap, roots| {
            heap.full_gc(roots);
        });
        self.call_all_pending_finalizers();
        self.heap.finish_full_gc();
    }

    /// Changes the collector mode (`luaC_changemode`), for
    /// `collectgarbage("generational")` / `("incremental")`, the
    /// standalone interpreter's start (`lua.c`) and the state's close
    /// (`luaC_freeallobjects`). Major collections are incremental already;
    /// entering generational mode runs a whole collection.
    pub(crate) fn change_gc_mode(&mut self, generational: bool) {
        if self.heap.gc_kind() == GcKind::GenMajor {
            // Already incremental, but in name.
            self.heap.set_gc_kind(GcKind::Incremental);
        }
        let new = if generational {
            GcKind::GenMinor
        } else {
            GcKind::Incremental
        };
        if new == self.heap.gc_kind() {
            return;
        }
        if generational {
            self.enter_gen();
        } else {
            self.heap.minor_to_inc(GcKind::Incremental);
        }
    }

    /// Enters generational mode (`entergen`): finishes the current cycle
    /// (calling the finalizers it reaches, as `luaC_runtilstate` does),
    /// then runs a new one through the atomic phase and makes every
    /// survivor old. The finalizers of that collection run at the end
    /// (`finishgencycle`).
    fn enter_gen(&mut self) {
        loop {
            let mut paused = false;
            self.with_roots(|heap, roots| {
                paused = heap.run_until(GcState::Pause, roots);
            });
            if paused {
                break;
            }
            self.call_one_finalizer();
        }
        self.with_roots(|heap, roots| {
            heap.enter_gen(roots);
        });
        self.call_all_pending_finalizers();
    }

    /// Calls the finalizers of every object waiting for one
    /// (`callallpendingfinalizers`), oldest separated first and, within a
    /// collection, in reverse order of marking.
    fn call_all_pending_finalizers(&mut self) {
        while self.call_one_finalizer() {}
    }

    /// Calls the finalizer of the next object waiting for one (`GCTM`).
    /// Returns false if none was waiting.
    ///
    /// The finalizer is the object's `__gc` field read raw from its
    /// metatable now; a `nil` one is skipped. Anything else is called with
    /// the object as argument, protected and with yields blocked
    /// (`dothecall`, `luaD_callnoyield`), so a non-function without
    /// `__call` fails like any call. Collection is stopped meanwhile
    /// (`GCSTPGC`), so no other finalizer runs inside it. An error becomes
    /// the warning `error in __gc (message)` (`luaE_warnerror`) and never
    /// propagates.
    fn call_one_finalizer(&mut self) -> bool {
        let Some(obj) = self.heap.pop_to_be_finalized() else {
            return false;
        };
        // Only tables and userdata are marked for finalization.
        let value = match obj {
            GcRef::Table(t) => Value::Table(t),
            GcRef::Userdata(u) => Value::Userdata(u),
            _ => return true,
        };
        let finalizer = match self.get_metafield(value, "__gc") {
            Ok(Some(f)) => f,
            _ => return true,
        };
        let old_stop = self.gc_in_finalizer;
        self.gc_in_finalizer = true;
        // The marked frame (`cist::FIN`) makes a call error name the
        // metamethod, like the reference's `CIST_FIN`.
        let ci = self.thread.frames.len().checked_sub(1);
        if let Some(ci) = ci {
            self.thread.frames[ci].status |= cist::FIN;
        }
        let func = self.thread.top;
        let result = self.pcall_raw(func, 0, |state| {
            // `value` was just popped from `to_be_finalized`, so keep it
            // and `finalizer` rooted if `check_stack` triggers emergency GC.
            let r_val = state.rust_roots.add(value);
            let r_fin = finalizer.gc_ref().map(|_| state.rust_roots.add(finalizer));
            let res = state.check_stack(2);
            if let Some(r) = r_fin {
                state.rust_roots.remove(r);
            }
            state.rust_roots.remove(r_val);
            res?;
            state.push(finalizer)?;
            state.push(value)?;
            state.call_noyield(func, 0)
        });
        if let Some(ci) = ci {
            self.thread.frames[ci].status &= !cist::FIN;
        }
        self.gc_in_finalizer = old_stop;
        if let Err(e) = result {
            // `luaE_warnerror`: only a string error object is shown.
            let msg = match self.error_object(&e) {
                Value::String(s) => self.heap.get(s).map_or_else(
                    |_| b"error object is not a string".to_vec(),
                    |s| s.as_bytes().to_vec(),
                ),
                _ => b"error object is not a string".to_vec(),
            };
            let mut warning = b"error in __gc (".to_vec();
            warning.extend_from_slice(&msg);
            warning.push(b')');
            self.warn(&warning, false);
        }
        true
    }

    /// Closes the state (`lua_close` → `close_state`). Called by
    /// `os.exit(…, true)` (#13), `Lua::close` / `Drop` and the CLI (#16).
    /// Never panics.
    ///
    /// 1. Only the main thread is closed (`mainthread(G(L))`): if a
    ///    coroutine is running, the main thread becomes the running one
    ///    (the caller exits the process afterwards).
    /// 2. Its open upvalues and pending to-be-closed variables are closed
    ///    with a `nil` error (`luaD_closeprotected(L, 1, LUA_OK)`). An error
    ///    in a `__close` becomes the error argument of the next one, and the
    ///    last one is dropped, without a warning (#56).
    /// 3. `luaC_freeallobjects`: the collector stops (`GCSTPCLS`: objects
    ///    marked for finalization from now on get no finalizer, and every
    ///    `collectgarbage` option fails), returns to incremental mode, and
    ///    every pending finalizer runs, including those of objects that are
    ///    still reachable (`separatetobefnz(g, 1)`,
    ///    `callallpendingfinalizers`).
    ///
    /// The reference's `resetCI` drops the frames and the message handler
    /// first; here only the handler goes, the frames stay as nothing
    /// returns into them. A close that a finalizer or `__close`
    /// starts with `os.exit(…, true)` runs the whole sequence again, like a
    /// nested `lua_close`: it closes the variables of the frames that are
    /// running then, and calls the finalizers that are still pending
    /// before the process exits (#56). Only a close that ran to its end
    /// makes later calls do nothing.
    pub(crate) fn close_state(&mut self) {
        if self.close_finished {
            return;
        }
        if self.thread_ref != self.main_thread && self.switch_to(self.main_thread).is_err() {
            // The main thread is always alive; not reached.
            return;
        }
        // `resetCI` also drops the message handler: a `__close` error stays
        // the raised value, without the CLI's traceback.
        self.thread.errfunc = 0;
        // `luaD_closeprotected` reports the last `__close` error, which
        // `close_state` ignores.
        let _ = self.close_normally(1);
        self.closed = true;
        // `luaC_freeallobjects` returns to incremental mode first.
        self.change_gc_mode(false);
        self.heap.separate_all_for_close();
        self.call_all_pending_finalizers();
        self.close_finished = true;
    }

    /// Clears the dead part of the running stack, builds the roots and
    /// calls `f` with the heap and them; afterwards the running stack
    /// shrinks.
    ///
    /// The roots are the registry, the running thread, the threads
    /// waiting in a resume, the per-type metatables, the public userdata
    /// metatables and [`State::rust_roots`]. The metamethod names, type
    /// names and memory-error message are fixed strings (`luaC_fix`), so
    /// collections skip them without listing them as roots.
    fn with_roots(&mut self, f: impl FnOnce(&mut crate::heap::Heap, &Roots<'_>)) {
        // Drop cached `Rc<ProtoData>` entries before collection so collected
        // prototypes do not linger in the cache.
        // Only the populated slots are visited (`proto_cache_filled`,
        // `closure_cache_filled`): a collector step runs every few
        // allocations, and walking all 192 slots cost more than the step's
        // other root work.
        let mut filled = core::mem::take(&mut self.proto_cache_filled);
        while filled != 0 {
            self.proto_cache[filled.trailing_zeros() as usize] = None;
            filled &= filled - 1;
        }
        #[cfg(not(feature = "opcode-stats"))]
        self.clear_closure_slots();
        self.thread.clear_dead();
        // The running thread's stack grew outside the heap since the last
        // safe point: count it before the collector reads the heap size.
        self.heap.sync_running_thread(&self.thread);
        // The root buffers are reused from step to step: a step runs every
        // few allocations, and allocating them each time was a measurable part
        // of it (#151).
        let mut extra = core::mem::take(&mut self.gc_extra_roots);
        extra.clear();
        self.rust_roots.extend_values(&mut extra);
        for mt in self.type_metatables.iter().flatten() {
            extra.push(Value::Table(*mt));
        }
        if !self.userdata_metatables.is_empty() {
            extra.extend(self.userdata_metatables.values().copied().map(Value::Table));
        }
        let mut threads = core::mem::take(&mut self.gc_thread_roots);
        threads.clear();
        threads.extend([self.thread_ref, self.main_thread]);
        threads.extend_from_slice(&self.resumers);
        let roots = Roots {
            registry: Value::Table(self.registry),
            threads: &threads,
            extra: &extra,
            running: Some(&self.thread),
            shrink_stack_max: (!self.gc_emergency).then_some(self.max_lua_stack),
        };
        f(&mut self.heap, &roots);
        // The buffers' values may name objects this step collected: empty
        // them before keeping them.
        extra.clear();
        threads.clear();
        self.gc_extra_roots = extra;
        self.gc_thread_roots = threads;
        // Keep the threaded VM's register window (see `run_fast_step`) if the
        // stack already has it: those bytes are counted, so keeping them
        // cannot break a memory limit. An emergency collection gives them
        // back, as `luaD_shrinkstack` would.
        self.thread
            .shrink_stack_keeping_window(self.max_lua_stack, !self.gc_emergency);
        // The shrink frees part of the running stack.
        self.heap.sync_running_thread(&self.thread);
    }
}
