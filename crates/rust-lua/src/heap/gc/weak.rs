//! Weak tables and ephemerons (manual §2.5.4; `getmode`, `traversetable`,
//! `traverseweakvalue`, `traverseephemeron`, `convergeephemerons`,
//! `clearbykeys`, `clearbyvalues` and `iscleared` of `lgc.c`).
//!
//! # Contract
//!
//! - Propagation (`mod.rs`, `blacken`) traces a table with
//!   [`Heap::trace_table`] (`traversetable`), which asks
//!   [`Heap::table_mode`] how to trace it. A table with weak parts that
//!   may need clearing goes onto one of the lists of
//!   [`GcData`](super::GcData): `weak` (weak values with possibly dead
//!   values), `ephemeron` (weak keys with an entry whose key and value are
//!   both unmarked) or `all_weak` (both weak, or weak keys with unmarked
//!   keys only).
//! - [`Heap::atomic`] then calls, in this order (as the reference's
//!   `atomic`): [`converge_ephemerons`](Heap::converge_ephemerons),
//!   [`clear_by_values`](Heap::clear_by_values)`(0, 0)`, the finalizer
//!   hooks (resurrection), `converge_ephemerons` again,
//!   [`clear_by_keys`](Heap::clear_by_keys) and
//!   `clear_by_values(orig_weak, orig_all)`, where the two arguments are
//!   the lengths of `weak` and `all_weak` before resurrection (`origweak`,
//!   `origall`).
//! - Strings are values, not objects, for weak tables (`iscleared`): a
//!   string key or value is marked when a weak table is traversed or
//!   cleared, and is never removed.
//! - A removed entry keeps its key as a dead key, so `next` keeps working
//!   during a traversal ([`Table::retain_nodes`]).
//!
//! # The weak lists
//!
//! A weak table traversed during `GCSpropagate` goes onto `grayagain`, as
//! the reference does (`lgc.c` links it instead of the weak list), so the
//! atomic phase traverses it again after the mutator has run between two
//! steps. Only in the atomic phase does the table reach `GcData::weak`,
//! `ephemeron` or `all_weak`, exactly as if the cycle had not been
//! interrupted.

use super::super::arena::Color;
use crate::heap::{Gc, Heap, Tracer};
use crate::table::Table;
use crate::value::Value;

/// How a table's entries are traced (`getmode` of `lgc.c`), from the
/// `__mode` field of its metatable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum TableMode {
    /// Keys and values are strong: no `__mode`, or one with neither `k`
    /// nor `v`.
    #[default]
    Strong,
    /// `__mode` contains `k`: an ephemeron table.
    WeakKeys,
    /// `__mode` contains `v`.
    WeakValues,
    /// `__mode` contains `k` and `v`.
    AllWeak,
}

impl Heap {
    /// Traces the gray table `t` (`traversetable`): by its
    /// [`mode`](Self::table_mode), strongly (`traversestrongtable`), as
    /// weak values (`traverseweakvalue`), as an ephemeron
    /// (`traverseephemeron`) or, all weak, not at all except the
    /// metatable. Weak tables that may need clearing go onto the lists of
    /// [`GcData`](super::GcData).
    pub(super) fn trace_table(&mut self, t: Gc<Table>, tracer: &mut Tracer) {
        match self.table_mode(t) {
            TableMode::Strong => {
                // `traversestrongtable`
                self.trace_object(t, tracer);
                self.gen_link(crate::heap::GcRef::Table(t));
            }
            TableMode::WeakValues => self.traverse_weak_value(t, tracer),
            TableMode::WeakKeys => {
                self.traverse_ephemeron(t, false, tracer);
            }
            TableMode::AllWeak => {
                if let Ok(Some(mt)) = self.tables.get(t).map(Table::metatable) {
                    tracer.mark(mt);
                }
                // Nothing to traverse now; the atomic phase traverses the
                // table again and puts it on the all-weak list.
                if self.gc.state == super::GcState::Propagate {
                    self.link_gray_again(crate::heap::GcRef::Table(t));
                } else {
                    self.gc.all_weak.push(t);
                }
            }
        }
    }

    /// The mode of table `t` (`getmode`): read raw from the `__mode` field
    /// of its metatable (`gfasttm` with the heap's interned `__mode` name,
    /// `GcData::mode_name`). Any other value than a string is ignored, and
    /// a string counts only up to its first `\0` (the reference uses
    /// `strchr`). A stale `t` is [`TableMode::Strong`].
    pub(crate) fn table_mode(&self, t: Gc<Table>) -> TableMode {
        let Some(name) = self.gc.mode_name else {
            return TableMode::Strong;
        };
        let Ok(Some(mt)) = self.tables.get(t).map(Table::metatable) else {
            return TableMode::Strong;
        };
        let Ok(mt) = self.tables.get(mt) else {
            return TableMode::Strong;
        };
        let Ok(mode_hash) = self.strings.get(name).map(crate::value::LuaString::hash) else {
            return TableMode::Strong;
        };
        let Value::String(mode) = mt.fast_tm(
            name,
            mode_hash,
            1 << (crate::compile::opcodes::TagMethod::Mode as u8),
        ) else {
            return TableMode::Strong;
        };
        let Ok(mode) = self.strings.get(mode) else {
            return TableMode::Strong;
        };
        let bytes = mode.as_bytes();
        let bytes = bytes.split(|&b| b == 0).next().unwrap_or(bytes);
        match (bytes.contains(&b'k'), bytes.contains(&b'v')) {
            (false, false) => TableMode::Strong,
            (true, false) => TableMode::WeakKeys,
            (false, true) => TableMode::WeakValues,
            (true, true) => TableMode::AllWeak,
        }
    }

    /// Propagates marks through the ephemeron tables until nothing changes
    /// (`convergeephemerons`): a value is marked once its key is marked.
    /// Each round walks the hash parts in the other direction, as the
    /// reference does, so a chain of ephemerons converges in few rounds.
    /// Called twice by [`Heap::atomic`], before and after resurrection.
    pub(crate) fn converge_ephemerons(&mut self) {
        let mut inv = false;
        loop {
            // Tables return to the list when they are traversed again.
            let list = core::mem::take(&mut self.gc.ephemeron);
            let mut changed = false;
            for t in list {
                let mut tracer = core::mem::take(&mut self.gc.gray);
                let start = tracer.gray.len();
                let marked = self.traverse_ephemeron(t, inv, &mut tracer);
                self.shade(&mut tracer, start);
                self.gc.gray = tracer;
                if marked {
                    self.propagate_all();
                    // Every ephemeron table has to be visited again.
                    changed = true;
                }
            }
            inv = !inv;
            if !changed {
                break;
            }
        }
    }

    /// Removes the entries with dead (white) keys from the tables of
    /// `GcData::ephemeron` and `GcData::all_weak` (`clearbykeys`), leaving
    /// dead keys so `next` keeps working. Called by [`Heap::atomic`] after
    /// resurrection.
    pub(crate) fn clear_by_keys(&mut self) {
        for i in 0..self.gc.ephemeron.len() {
            let t = self.gc.ephemeron[i];
            self.with_table(t, |heap, table| {
                table.retain_nodes(|key, _| !heap.is_cleared(key));
            });
        }
        for i in 0..self.gc.all_weak.len() {
            let t = self.gc.all_weak[i];
            self.with_table(t, |heap, table| {
                table.retain_nodes(|key, _| !heap.is_cleared(key));
            });
        }
    }

    /// Removes the entries with dead values from the tables of
    /// `GcData::weak` from index `weak_from` on and of `GcData::all_weak`
    /// from `all_weak_from` on (`clearbyvalues(g, l, f)`; the reference's
    /// lists grow at the front, these at the back). Called by
    /// [`Heap::atomic`] with `(0, 0)` before resurrection and with the
    /// list lengths from before resurrection after it.
    pub(crate) fn clear_by_values(&mut self, weak_from: usize, all_weak_from: usize) {
        for i in weak_from..self.gc.weak.len() {
            let t = self.gc.weak[i];
            self.clear_values_of(t);
        }
        for i in all_weak_from..self.gc.all_weak.len() {
            let t = self.gc.all_weak[i];
            self.clear_values_of(t);
        }
    }

    /// Removes the entries of `t` whose value is dead, in both parts.
    fn clear_values_of(&mut self, t: Gc<Table>) {
        self.with_table(t, |heap, table| {
            table.retain_array(|value| !heap.is_cleared(value));
            table.retain_nodes(|_, value| !heap.is_cleared(value));
        });
    }

    /// Traces a table with weak values (`traverseweakvalue`): marks the
    /// metatable and the keys of the hash part, not the values. If some
    /// value may be dead (an unmarked object, or any array part, which is
    /// not worth checking now), the table goes onto `GcData::weak`.
    fn traverse_weak_value(&mut self, t: Gc<Table>, tracer: &mut Tracer) {
        let has_clears = self.with_table(t, |heap, table| {
            if let Some(mt) = table.metatable() {
                tracer.mark(mt);
            }
            let mut has_clears = table.array_size() != 0;
            for (key, value) in table.node_entries() {
                tracer.mark_value(key);
                if !has_clears && heap.is_cleared(value) {
                    has_clears = true;
                }
            }
            has_clears
        });
        if self.gc.state == super::GcState::Propagate {
            // The mutator may change the table before the atomic phase.
            self.link_gray_again(crate::heap::GcRef::Table(t));
        } else if has_clears == Some(true) {
            self.gc.weak.push(t);
        } else {
            self.gen_link(crate::heap::GcRef::Table(t));
        }
    }

    /// Traces an ephemeron table (`traverseephemeron`): marks the
    /// metatable, the array part (its keys are integers) and every value
    /// whose key is marked, walking the hash part backwards if `inv`.
    /// A table with an entry whose key and value are both unmarked goes onto
    /// `GcData::ephemeron` (to propagate again); one with only unmarked
    /// keys onto `GcData::all_weak` (to clear). Returns whether it marked a
    /// value.
    fn traverse_ephemeron(&mut self, t: Gc<Table>, inv: bool, tracer: &mut Tracer) -> bool {
        let traversed = self.with_table(t, |heap, table| {
            if let Some(mt) = table.metatable() {
                tracer.mark(mt);
            }
            let mut marked = false;
            let mut has_clears = false;
            let mut has_white_white = false;
            for value in table.array_view().collectables() {
                if heap.is_white(value) {
                    marked = true;
                    tracer.mark_value(value);
                }
            }
            let mut visit = |(key, value)| {
                if heap.is_cleared(key) {
                    // The key is not marked (yet): the table may need
                    // clearing, or propagating again if the value is not
                    // marked either.
                    has_clears = true;
                    if heap.is_white(value) {
                        has_white_white = true;
                    }
                } else if heap.is_white(value) {
                    marked = true;
                    tracer.mark_value(value);
                }
            };
            if inv {
                table.node_entries().rev().for_each(&mut visit);
            } else {
                table.node_entries().for_each(&mut visit);
            }
            (marked, has_clears, has_white_white)
        });
        let Some((marked, has_clears, has_white_white)) = traversed else {
            return false;
        };
        if self.gc.state == super::GcState::Propagate {
            // The mutator may change the table before the atomic phase.
            self.link_gray_again(crate::heap::GcRef::Table(t));
        } else if has_white_white {
            self.gc.ephemeron.push(t);
        } else if has_clears {
            self.gc.all_weak.push(t);
        } else {
            // The collector may still need to see it (`genlink`).
            self.gen_link(crate::heap::GcRef::Table(t));
        }
        marked
    }

    /// Whether `value` is a dead (white) object for a weak table
    /// (`iscleared`). Strings are values, not objects, here: a string is
    /// marked (black at once, it refers to nothing) and never cleared.
    /// Values that are not objects, and stale handles, are not cleared.
    fn is_cleared(&mut self, value: Value) -> bool {
        match value {
            Value::String(s) => {
                if self.strings.color(s).is_ok_and(Color::is_white) {
                    let _ = self.strings.set_color(s, Color::Black);
                }
                false
            }
            _ => self.is_white(value),
        }
    }

    /// Whether `value` is an unmarked object (`valiswhite`). An object
    /// pushed onto the worklist but not shaded yet still counts as white;
    /// that only makes the table look like it needs more work.
    fn is_white(&self, value: Value) -> bool {
        value
            .gc_ref()
            .is_some_and(|r| self.color_of(r).is_some_and(Color::is_white))
    }

    /// Runs `f` on table `t`, moved out of its slot meanwhile so `f` can use
    /// the whole heap (colours, marking) while it reads or changes the
    /// table. `f` must not reach `t`'s contents through the heap; its
    /// colour stays in the slot. `None` for a stale `t`.
    fn with_table<R>(
        &mut self,
        t: Gc<Table>,
        f: impl FnOnce(&mut Self, &mut Table) -> R,
    ) -> Option<R> {
        let mut table = core::mem::take(self.tables.get_mut(t).ok()?);
        let result = f(self, &mut table);
        if let Ok(slot) = self.tables.get_mut(t) {
            *slot = table;
        }
        Some(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::value::Value;

    #[test]
    fn table_mode_without_the_interned_name_is_strong() {
        let mut heap = Heap::default();
        let table = heap.alloc(Table::new());
        let name = heap.gc.mode_name;
        heap.gc.mode_name = None;
        assert_eq!(heap.table_mode(table), TableMode::Strong);
        heap.gc.mode_name = name;
    }

    #[test]
    fn table_mode_ignores_stale_metatables_and_names() {
        let mut heap = Heap::default();
        let table = heap.alloc(Table::new());

        // A stale metatable handle.
        let mt = heap.alloc(Table::new());
        heap.set_metatable(Value::Table(table), Some(mt)).unwrap();
        heap.free(mt).unwrap();
        assert_eq!(heap.table_mode(table), TableMode::Strong);

        // A stale interned `__mode` name.
        let name = heap.gc.mode_name.expect("the heap interns __mode");
        let mt = heap.alloc(Table::new());
        heap.set_metatable(Value::Table(table), Some(mt)).unwrap();
        heap.interned.retain(|h| h != name);
        heap.free(name).unwrap();
        assert_eq!(heap.table_mode(table), TableMode::Strong);
    }

    #[test]
    fn table_mode_ignores_a_stale_mode_string() {
        let mut heap = Heap::default();
        let table = heap.alloc(Table::new());
        let mt = heap.alloc(Table::new());
        let name = heap.gc.mode_name.expect("the heap interns __mode");
        let mode = heap.new_string(b"k");
        heap.table_set(mt, Value::String(name), Value::String(mode))
            .unwrap();
        heap.set_metatable(Value::Table(table), Some(mt)).unwrap();
        heap.interned.retain(|h| h != mode);
        heap.free(mode).unwrap();
        assert_eq!(heap.table_mode(table), TableMode::Strong);
    }

    #[test]
    fn converging_ephemerons_ignores_a_stale_table() {
        let mut heap = Heap::default();
        let table = heap.alloc(Table::new());
        heap.free(table).unwrap();
        heap.gc.ephemeron.push(table);
        heap.converge_ephemerons();
        assert!(heap.gc.ephemeron.is_empty());
    }
}
