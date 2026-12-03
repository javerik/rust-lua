//! Objects with finalizers (`__gc`, manual §2.5.3; `luaC_checkfinalizer`,
//! `separatetobefnz` and `markbeingfnz` of `lgc.c`).
//!
//! [`Heap::check_finalizer`] fills `GcData::fin_objects`; the collector's
//! atomic phase separates the dead ones into `GcData::to_be_finalized`
//! and resurrects them. The collector then stays in `GcState::CallFin`
//! while objects wait there, and the VM calls one finalizer per step
//! (`GCTM` in `vm/gc.rs`), all of them after a full collection, and all
//! of them, reachable or not, when the state closes
//! (`State::close_state`).
//!
//! `to_be_finalized` is kept in reverse calling order: its *last* entry
//! is the head of the reference's `tobefnz` list, the next object whose
//! finalizer runs.
//!
//! # Contract
//!
//! - `setmetatable` (`vm/baselib.rs`) and `debug.setmetatable` (#15) call
//!   [`Heap::check_finalizer`] after storing a metatable. An object whose
//!   new metatable has a `__gc` field moves to `GcData::fin_objects`.
//! - [`Heap::atomic`] calls [`separate_to_be_finalized`](Heap::separate_to_be_finalized)`(false)`
//!   after the first value clearing, then
//!   [`mark_being_finalized`](Heap::mark_being_finalized) and propagation,
//!   which resurrect the separated objects for one more cycle.
//!   `restartcollection` calls `mark_being_finalized` too, so objects
//!   waiting in `GcData::to_be_finalized` stay alive until their finalizer
//!   has run.
//! - `separate_to_be_finalized(true)` (`luaC_freeallobjects`) separates
//!   every object, reachable or not, for `State::close_state`.
//! - The sweep states `SwpFinObj` / `SwpToBeFnz` sweep the two lists
//!   (`sweep_fin_objects`, `sweep_to_be_finalized`).

use crate::heap::{Gc, GcRef, Heap};
use crate::table::Table;
use alloc::vec::Vec;

impl Heap {
    /// Marks `obj` for finalization if its new metatable `mt` has a `__gc`
    /// field (`luaC_checkfinalizer`; the field is looked up raw with the
    /// interned `GcData::gc_name`). Called after the metatable has been
    /// stored. Nothing happens if the object is already marked (it is on
    /// `fin_objects` or still waiting on `to_be_finalized`), or while the
    /// state closes (`GCSTPCLS`).
    #[cfg_attr(not(debug_assertions), inline(always))]
    pub(crate) fn check_finalizer(&mut self, obj: GcRef, mt: Option<Gc<Table>>) {
        let (Some(mt), Some(gc_name)) = (mt, self.gc.gc_name) else {
            return;
        };
        if self.gc.closing {
            return;
        }
        let Ok(mt) = self.tables.get(mt) else {
            return;
        };
        let gc_bit = 1 << (crate::compile::opcodes::TagMethod::Gc as u8);
        if mt.has_no_tm(gc_bit) {
            return;
        }
        if self.is_finalizable(obj) {
            return;
        }
        let Ok(gc_hash) = self.strings.get(gc_name).map(crate::value::LuaString::hash) else {
            return;
        };
        let has_gc = !mt.fast_tm(gc_name, gc_hash, gc_bit).is_nil();
        if has_gc && self.set_finalizable(obj, true) {
            self.gc.fin_objects.push(obj);
        }
    }

    /// Whether `obj` is marked for finalization (`tofinalize`). Only
    /// tables and userdata can be.
    fn is_finalizable(&self, obj: GcRef) -> bool {
        match obj {
            GcRef::Table(h) => self.tables.is_finalizable(h),
            GcRef::Userdata(h) => self.userdata.is_finalizable(h),
            _ => false,
        }
    }

    /// Sets or clears the finalization mark of `obj` (`FINALIZEDBIT`).
    /// Returns false for an object that cannot have a finalizer or a stale
    /// handle.
    fn set_finalizable(&mut self, obj: GcRef, on: bool) -> bool {
        match obj {
            GcRef::Table(h) => self.tables.set_finalizable(h, on).is_ok(),
            GcRef::Userdata(h) => self.userdata.set_finalizable(h, on).is_ok(),
            _ => false,
        }
    }

    /// Moves the objects of `GcData::fin_objects` that are white (or every
    /// one, if `all`) behind the objects already waiting in
    /// `GcData::to_be_finalized` (`separatetobefnz`), so the older ones
    /// still run first. Within the moved batch the newest marked object
    /// runs first. Called by [`Heap::atomic`] with `false`, and with
    /// `true` when the state closes.
    pub(crate) fn separate_to_be_finalized(&mut self, all: bool) {
        let mut batch = Vec::new();
        let tables = &self.tables;
        let userdata = &self.userdata;
        let is_white = |obj: GcRef| {
            match obj {
                GcRef::Table(h) => tables.color(h).ok(),
                GcRef::Userdata(h) => userdata.color(h).ok(),
                _ => None,
            }
            .is_some_and(crate::heap::Color::is_white)
        };
        self.gc.fin_objects.retain(|&obj| {
            if all || is_white(obj) {
                batch.push(obj);
                false
            } else {
                true
            }
        });
        // `fin_objects` is oldest first; the batch keeps that order at the
        // front of the reversed queue, so it runs after the waiting objects
        // and newest first.
        self.gc.to_be_finalized.splice(0..0, batch);
    }

    /// Marks every object of `GcData::to_be_finalized` (`markbeingfnz`)
    /// with `Heap::mark_object`; the caller propagates. Called when a
    /// cycle starts and by [`Heap::atomic`] after
    /// [`separate_to_be_finalized`](Self::separate_to_be_finalized).
    /// Returns the number of objects marked.
    pub(crate) fn mark_being_finalized(&mut self) -> usize {
        let mut count = 0;
        for i in 0..self.gc.to_be_finalized.len() {
            let r = self.gc.to_be_finalized[i];
            self.mark_object(r);
            count += 1;
        }
        count
    }

    /// Drops the handles of freed objects from `GcData::fin_objects`
    /// (`GCSswpfinobj`). The objects share the arenas with every other
    /// object, so the arena sweep has already freed the dead ones; a live
    /// object on the list is marked, or was separated, so in practice this
    /// only guards against stale entries.
    pub(super) fn sweep_fin_objects(&mut self) {
        let fin = core::mem::take(&mut self.gc.fin_objects);
        self.gc.fin_objects = fin
            .into_iter()
            .filter(|&obj| self.color_of(obj).is_some())
            .collect();
    }

    /// The `GCSswptobefnz` sweep of `GcData::to_be_finalized`. The objects
    /// there were resurrected, so nothing is freed; stale entries are
    /// dropped.
    pub(super) fn sweep_to_be_finalized(&mut self) {
        let pending = core::mem::take(&mut self.gc.to_be_finalized);
        self.gc.to_be_finalized = pending
            .into_iter()
            .filter(|&obj| self.color_of(obj).is_some())
            .collect();
    }

    /// Takes the next object waiting for its finalizer (`udata2finalize`
    /// of `lgc.c`) and clears its finalization mark, so the object is
    /// "normal" again and a `setmetatable` in its finalizer can mark it
    /// once more. Objects run in reverse order of marking. Returns `None`
    /// when nothing is queued.
    pub(crate) fn pop_to_be_finalized(&mut self) -> Option<GcRef> {
        let obj = self.gc.to_be_finalized.pop()?;
        self.set_finalizable(obj, false);
        Some(obj)
    }

    /// Whether an object is waiting for its finalizer (`tobefnz` is not
    /// empty).
    pub(crate) fn has_pending_finalizers(&self) -> bool {
        !self.gc.to_be_finalized.is_empty()
    }

    /// Stops new objects from being marked for finalization, then
    /// separates every finalizable object, reachable or not
    /// (`luaC_freeallobjects`: `gcstp = GCSTPCLS`, `separatetobefnz(g,
    /// 1)`). The VM then calls all of them.
    pub(crate) fn separate_all_for_close(&mut self) {
        self.gc.closing = true;
        self.separate_to_be_finalized(true);
    }
}

#[cfg(test)]
mod tests {
    use crate::heap::{GcRef, Heap};
    use crate::table::Table;
    use crate::value::{RustFunction, Thread, Value};

    #[test]
    fn check_finalizer_ignores_stale_handles() {
        let mut heap = Heap::default();
        let table = heap.alloc(Table::new());
        // A metatable that was already freed.
        let mt = heap.alloc(Table::new());
        heap.free(mt).unwrap();
        heap.check_finalizer(GcRef::Table(table), Some(mt));
        assert!(!heap.is_finalizable(GcRef::Table(table)));

        // A metatable with `__gc` and a stale interned `__gc` name.
        let name = heap.gc.gc_name.expect("the heap interns __gc");
        let gc = heap.alloc(RustFunction::default());
        let mt = heap.alloc(Table::new());
        heap.table_set(mt, Value::String(name), Value::RustFunction(gc))
            .unwrap();
        heap.interned.retain(|h| h != name);
        heap.free(name).unwrap();
        heap.check_finalizer(GcRef::Table(table), Some(mt));
        assert!(!heap.is_finalizable(GcRef::Table(table)));
    }

    #[test]
    fn only_tables_and_userdata_are_finalizable() {
        let mut heap = Heap::default();
        let thread = heap.alloc(Thread::default());
        assert!(!heap.is_finalizable(GcRef::Thread(thread)));
        assert!(!heap.set_finalizable(GcRef::Thread(thread), true));
        let string = heap.new_string(&[b'x'; 50]);
        assert!(!heap.is_finalizable(GcRef::String(string)));
    }

    #[test]
    fn separate_to_be_finalized_ignores_other_kinds() {
        let mut heap = Heap::default();
        let thread = heap.alloc(Thread::default());
        heap.gc.fin_objects.push(GcRef::Thread(thread));
        heap.separate_to_be_finalized(false);
        assert_eq!(heap.gc.fin_objects, [GcRef::Thread(thread)]);
        // `all` moves everything, including the non-finalizable kind.
        heap.separate_to_be_finalized(true);
        assert!(heap.gc.fin_objects.is_empty());
        assert_eq!(heap.gc.to_be_finalized, [GcRef::Thread(thread)]);
    }
}
