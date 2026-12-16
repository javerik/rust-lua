//! Generational mode (manual §2.5.2; the "Generational Collector" section
//! of `lgc.c`: `sweep2old`, `sweepgen`, `correctgraylist(s)`, `markold`,
//! `finishgencycle`, `minor2inc`, `checkminormajor`, `youngcollection`,
//! `atomic2gen`, `setminordebt`, `entergen` and `checkmajorminor`).
//!
//! # Ages
//!
//! Every arena slot carries an [`Age`] next to its colour, with the
//! reference's meaning (`lgc.h`): objects are created `New`, survive one
//! minor collection as `Survival`, and become `Old1` and then `Old`. A young
//! object stored into an old one by the forward barrier becomes `Old0`; an
//! old table changed by the backward barrier becomes `Touched1` and then
//! `Touched2`. Between collections young objects are white, and old ones
//! black, except threads, which stay gray on the gray-again list because
//! their stacks have no barrier.
//!
//! # Mapping of the reference's lists
//!
//! The reference keeps every object in `allgc`/`finobj`/`tobefnz` ordered
//! by age and points into them (`survival`, `old1`, `reallyold`,
//! `firstold1`, `finobjsur`, ...) so a minor collection only walks the
//! young part. The arenas have no order, so:
//!
//! - `sweepgen` walks every slot of every arena and applies the age
//!   transition to each live object ([`Heap::sweep_gen`]). For old objects
//!   it is the identity (`nextage` keeps `Old`, `Touched1`, `Touched2`), so
//!   visiting them is harmless; an old object is never white in a minor
//!   collection, so none is freed. The cost is one pass over the slots per
//!   minor collection, without tracing, while marking (the expensive part)
//!   still visits only young and touched objects.
//! - `firstold1` becomes the flag `GcData::has_old1`: whether the last
//!   minor collection made any object `Old1`, so `markold` must scan the
//!   arenas for them ([`Heap::mark_old`]). The finalizer lists live in the
//!   same arenas, so one scan covers `allgc`, `finobj` and `tobefnz`.
//! - The `weak`/`allweak`/`ephemeron` lists are `Vec`s of tables;
//!   `correctgraylists` coalesces them into the gray-again list.
//!
//! # Contract
//!
//! - [`Heap::step`] runs a young collection in [`GcKind::GenMinor`] and an
//!   incremental step otherwise (`luaC_step`); the atomic step of a major
//!   collection may return to minor mode (`checkmajorminor`).
//! - Pending finalizers: after a minor collection (or the switch back to
//!   minor mode) the VM calls all of them (`finishgencycle` →
//!   `callallpendingfinalizers`), because the heap cannot call Lua. The
//!   switches that run a cycle to its end (`entergen`) are split the same
//!   way: [`Heap::run_until`] stops when a finalizer must run, and
//!   [`Heap::enter_gen`] does the rest from `GcState::Pause`.

use super::{GcState, applyparam, param};
use crate::heap::{Age, Color, GcRef, Heap, object_bytes};

/// The collector mode (`gckind`, `KGC_*` of `lstate.h`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum GcKind {
    /// Incremental mode (`KGC_INC`), the library's default.
    #[default]
    Incremental,
    /// Generational mode doing minor collections (`KGC_GENMINOR`).
    GenMinor,
    /// Generational mode doing major collections, which are incremental
    /// cycles (`KGC_GENMAJOR`).
    GenMajor,
}

/// The age after one more minor collection (`nextage` of `sweepgen`).
/// `New` is handled by the caller; `Old1` never reaches `sweepgen` because
/// `markold` advanced it.
fn next_age(age: Age) -> Age {
    match age {
        Age::New => Age::Survival,
        Age::Survival | Age::Old0 => Age::Old1,
        Age::Old1 | Age::Old => Age::Old,
        Age::Touched1 => Age::Touched1,
        Age::Touched2 => Age::Touched2,
    }
}

/// Runs `$body` once for every arena of `$heap`, with `$arena` bound to it
/// and `$wrap` to the [`GcRef`] constructor of its object kind.
macro_rules! for_each_arena {
    ($heap:expr, |$arena:ident, $wrap:ident| $body:block) => {{
        {
            let $arena = &mut $heap.strings;
            let $wrap = GcRef::String;
            $body
        }
        {
            let $arena = &mut $heap.tables;
            let $wrap = GcRef::Table;
            $body
        }
        {
            let $arena = &mut $heap.lua_functions;
            let $wrap = GcRef::LuaFunction;
            $body
        }
        {
            let $arena = &mut $heap.rust_functions;
            let $wrap = GcRef::RustFunction;
            $body
        }
        {
            let $arena = &mut $heap.userdata;
            let $wrap = GcRef::Userdata;
            $body
        }
        {
            let $arena = &mut $heap.threads;
            let $wrap = GcRef::Thread;
            $body
        }
        {
            let $arena = &mut $heap.protos;
            let $wrap = GcRef::Proto;
            $body
        }
        {
            let $arena = &mut $heap.upvalues;
            let $wrap = GcRef::Upvalue;
            $body
        }
    }};
}

impl Heap {
    /// The collector mode.
    pub(crate) fn gc_kind(&self) -> GcKind {
        self.gc.kind
    }

    /// Sets the collector mode without any conversion. `luaC_fullgc` uses
    /// this to run a major collection's full cycle as an incremental one.
    pub(crate) fn set_gc_kind(&mut self, kind: GcKind) {
        self.gc.kind = kind;
    }

    /// A minor collection (`youngcollection`): marks the `Old1` objects,
    /// runs the atomic phase over the young and touched objects, sweeps
    /// (advancing every age), and then either stays in minor mode
    /// (`finishgencycle`) or shifts to major collections when too many
    /// bytes became old (`checkminormajor`). Returns the number of freed
    /// objects.
    pub(crate) fn young_collection(&mut self, roots: &super::Roots<'_>) -> usize {
        debug_assert_eq!(self.gc.state, GcState::Propagate);
        let marked = self.gc.marked;
        if self.gc.has_old1 {
            self.mark_old();
            self.gc.has_old1 = false;
        }
        self.atomic(roots);
        self.gc.state = GcState::SwpAllGc;
        let (freed, added_old1) = self.sweep_gen();
        self.sweep_fin_objects();
        self.sweep_to_be_finalized();
        // The bytes that became old since the last major collection.
        self.gc.marked = marked + added_old1;
        if self.check_minor_major() {
            self.minor_to_inc(GcKind::GenMajor);
            // No pause before the first major cycle (`setpause`).
            self.gc.marked = 0;
        } else {
            self.finish_gen_cycle();
        }
        freed
    }

    /// Marks the black `Old1` objects again at the start of a minor
    /// collection and makes them `Old` (`markold`): they may still point
    /// to `Survival` objects. Gray ones are on a gray list already.
    fn mark_old(&mut self) {
        let mut black = alloc::vec::Vec::new();
        for_each_arena!(self, |arena, wrap| {
            arena.for_each_young_mut(|h, color, age| {
                if *age == Age::Old1 {
                    debug_assert!(!color.is_white());
                    *age = Age::Old;
                    if color.is_black() {
                        black.push(wrap(h));
                    }
                }
            });
        });
        // `reallymarkobject` on a black object: count it and queue it.
        for r in black {
            self.gc.marked += self.object_bytes_of(r);
            self.set_color(r, Color::Gray);
            self.gc.gray.gray.push(r);
        }
    }

    /// The sweep of a minor collection (`sweepgen` over every list): frees
    /// the dead (white, so young) objects, turns `New` survivors white and
    /// `Survival`, and advances the other ages, keeping their colour.
    /// Returns the number of freed objects and the bytes that became `Old1`.
    fn sweep_gen(&mut self) -> (usize, usize) {
        let white = self.gc.current_white;
        let mut freed = 0;
        let mut freed_bytes = 0;
        let mut added_old1 = 0;
        let mut has_old1 = false;
        // Sweep tables with buffer recycling for small short-lived tables.
        let pool = &mut self.table_pool;
        freed += self.tables.sweep_young_with(
            |_, obj, color, age| {
                if color.is_white() {
                    debug_assert!(!age.is_old() && *color == white.other_white());
                    return !age.is_old();
                }
                if *age == Age::New {
                    *color = white;
                    *age = Age::Survival;
                } else {
                    debug_assert_ne!(*age, Age::Old1, "advanced in markold");
                    *age = next_age(*age);
                    if *age == Age::Old1 {
                        added_old1 += object_bytes(obj);
                        has_old1 = true;
                    }
                }
                false
            },
            |_, mut obj| {
                freed_bytes += object_bytes(&obj);
                pool.recycle(&mut obj);
            },
        );
        // Sweep strings, unlinking freed short strings from the intern table.
        let interned = &mut self.interned;
        freed += self.strings.sweep_young_with(
            |_, obj, color, age| {
                if *color == Color::Fixed {
                    return false;
                }
                if color.is_white() {
                    debug_assert!(!age.is_old() && *color == white.other_white());
                    return !age.is_old();
                }
                if *age == Age::New {
                    *color = white;
                    *age = Age::Survival;
                } else {
                    debug_assert_ne!(*age, Age::Old1, "advanced in markold");
                    *age = next_age(*age);
                    if *age == Age::Old1 {
                        added_old1 += object_bytes(obj);
                        has_old1 = true;
                    }
                }
                false
            },
            |h, obj| {
                freed_bytes += object_bytes(&obj);
                if obj.kind() == crate::value::StringKind::Short {
                    interned.remove(obj.hash(), h);
                }
            },
        );
        // Sweep threads, recycling short-lived coroutine allocations.
        let thread_pool = &mut self.thread_pool;
        freed += self.threads.sweep_young_with(
            |_, obj, color, age| {
                if color.is_white() {
                    debug_assert!(!age.is_old() && *color == white.other_white());
                    return !age.is_old();
                }
                if *age == Age::New {
                    *color = white;
                    *age = Age::Survival;
                } else {
                    debug_assert_ne!(*age, Age::Old1, "advanced in markold");
                    *age = next_age(*age);
                    if *age == Age::Old1 {
                        added_old1 += object_bytes(obj);
                        has_old1 = true;
                    }
                }
                false
            },
            |_, obj| {
                freed_bytes += object_bytes(&obj);
                thread_pool.recycle(obj);
            },
        );
        macro_rules! sweep_other_arena {
            ($arena:expr) => {
                freed += $arena.sweep_young_with(
                    |_, obj, color, age| {
                        if color.is_white() {
                            debug_assert!(!age.is_old() && *color == white.other_white());
                            return !age.is_old();
                        }
                        if *age == Age::New {
                            *color = white;
                            *age = Age::Survival;
                        } else {
                            debug_assert_ne!(*age, Age::Old1, "advanced in markold");
                            *age = next_age(*age);
                            if *age == Age::Old1 {
                                added_old1 += object_bytes(obj);
                                has_old1 = true;
                            }
                        }
                        false
                    },
                    |_, obj| freed_bytes += object_bytes(&obj),
                );
            };
        }
        sweep_other_arena!(self.lua_functions);
        sweep_other_arena!(self.rust_functions);
        sweep_other_arena!(self.userdata);
        sweep_other_arena!(self.protos);
        sweep_other_arena!(self.upvalues);
        self.gc.has_old1 = has_old1;
        self.account_free(freed_bytes);
        #[cfg(test)]
        for_each_arena!(self, |arena, _wrap| {
            debug_assert!(
                arena.young_list_is_complete(),
                "a young object is off the young list"
            );
        });
        (freed, added_old1)
    }

    /// Sweeps every object to enter generational mode (`sweep2old`): frees
    /// the dead ones and makes every survivor `Old`. Threads go onto the
    /// gray-again list (they must be traversed by every minor collection);
    /// everything else turns black. Returns the number of freed objects.
    ///
    /// The reference keeps open upvalues gray; here they turn black like
    /// everything else, because an open upvalue refers only to its thread
    /// (its value is on the thread's stack) and closing it goes through
    /// the forward barrier, which needs a black parent.
    fn sweep_to_old(&mut self) -> usize {
        let mut freed = 0;
        let mut freed_bytes = 0;
        let mut threads = alloc::vec::Vec::new();
        let interned = &mut self.interned;
        freed += self.strings.sweep_with(
            |_, _, color, age| {
                if *color == Color::Fixed {
                    return false;
                }
                if color.is_white() {
                    return true;
                }
                *age = Age::Old;
                *color = Color::Black;
                false
            },
            |h, obj| {
                freed_bytes += object_bytes(&obj);
                if obj.kind() == crate::value::StringKind::Short {
                    interned.remove(obj.hash(), h);
                }
            },
        );
        macro_rules! sweep_to_old_arena {
            ($arena:expr, $wrap:expr) => {
                freed += $arena.sweep_with(
                    |h, _, color, age| {
                        if color.is_white() {
                            return true;
                        }
                        *age = Age::Old;
                        let r = $wrap(h);
                        if matches!(r, GcRef::Thread(_)) {
                            *color = Color::Gray;
                            threads.push(r);
                        } else {
                            *color = Color::Black;
                        }
                        false
                    },
                    |_, obj| freed_bytes += object_bytes(&obj),
                );
            };
        }
        sweep_to_old_arena!(self.tables, GcRef::Table);
        sweep_to_old_arena!(self.lua_functions, GcRef::LuaFunction);
        sweep_to_old_arena!(self.rust_functions, GcRef::RustFunction);
        sweep_to_old_arena!(self.userdata, GcRef::Userdata);
        sweep_to_old_arena!(self.threads, GcRef::Thread);
        sweep_to_old_arena!(self.protos, GcRef::Proto);
        sweep_to_old_arena!(self.upvalues, GcRef::Upvalue);
        self.gc.gray_again.gray.extend(threads);
        self.account_free(freed_bytes);
        freed
    }

    /// Corrects the gray lists after a minor collection and coalesces them
    /// into the gray-again list (`correctgraylists`, `correctgraylist`):
    /// white (young, just swept) objects leave; `Touched1` objects turn
    /// black and `Touched2` and stay, so the next minor collection
    /// traverses them again; threads stay; everything else becomes plain
    /// old and black and leaves.
    fn correct_gray_lists(&mut self) {
        let mut list = core::mem::take(&mut self.gc.gray_again.gray);
        list.extend(self.gc.weak.drain(..).map(GcRef::Table));
        list.extend(self.gc.all_weak.drain(..).map(GcRef::Table));
        list.extend(self.gc.ephemeron.drain(..).map(GcRef::Table));
        let mut kept = alloc::vec::Vec::with_capacity(list.len());
        for r in list {
            let Some(color) = self.color_of(r) else {
                continue;
            };
            if color.is_white() {
                continue;
            }
            match self.age_of(r) {
                Some(Age::Touched1) => {
                    self.set_color(r, Color::Black);
                    self.set_age(r, Age::Touched2);
                    kept.push(r);
                }
                _ if matches!(r, GcRef::Thread(_)) => kept.push(r),
                age => {
                    debug_assert!(age.is_some_and(Age::is_old));
                    if age == Some(Age::Touched2) {
                        self.set_age(r, Age::Old);
                    }
                    self.set_color(r, Color::Black);
                }
            }
        }
        self.gc.gray_again.gray = kept;
    }

    /// Finishes a minor collection (`finishgencycle`): corrects the gray
    /// lists and waits in `GcState::Propagate`, skipping `restartcollection`
    /// (the old objects stay marked). The VM then calls the pending
    /// finalizers.
    fn finish_gen_cycle(&mut self) {
        self.correct_gray_lists();
        self.gc.state = GcState::Propagate;
    }

    /// Shifts from minor collections to incremental cycles (`minor2inc`),
    /// as major collections ([`GcKind::GenMajor`]) or for good
    /// ([`GcKind::Incremental`]): the cycle continues by sweeping
    /// everything, which turns the (mostly black) objects white and `New`.
    pub(crate) fn minor_to_inc(&mut self, kind: GcKind) {
        self.gc.major_minor = self.gc.marked;
        self.gc.kind = kind;
        self.gc.has_old1 = false;
        self.enter_sweep();
        let stepsize = applyparam(self.gc.params[param::STEPSIZE], 100);
        self.set_debt(stepsize);
    }

    /// Whether minor collections must shift to major ones
    /// (`checkminormajor`): the bytes that became old reach `minormajor`%
    /// of the bytes in use after the last major collection. A
    /// `minormajor` of 0 never shifts.
    fn check_minor_major(&self) -> bool {
        let limit = applyparam(
            self.gc.params[param::MINORMAJOR],
            self.gc.major_minor as i64,
        );
        limit != 0 && self.gc.marked as i64 >= limit
    }

    /// Clears the gray lists, sweeps every object to old and enters minor
    /// mode (`atomic2gen`). Runs right after an atomic phase. Returns the
    /// number of freed objects.
    pub(super) fn atomic_to_gen(&mut self) -> usize {
        self.clear_gray_lists();
        self.gc.state = GcState::SwpAllGc;
        let freed = self.sweep_to_old();
        self.sweep_fin_objects();
        self.sweep_to_be_finalized();
        self.gc.has_old1 = false;
        self.gc.kind = GcKind::GenMinor;
        // The base for the generational pacing; then count the bytes that
        // become old from here on.
        self.gc.major_minor = self.gc.marked;
        self.gc.marked = 0;
        self.finish_gen_cycle();
        freed
    }

    /// Waits until the heap grew by `minormul`% of the bytes in use after
    /// the last major collection (`setminordebt`).
    pub(crate) fn set_minor_debt(&mut self) {
        let debt = applyparam(self.gc.params[param::MINORMUL], self.gc.major_minor as i64);
        self.set_debt(debt);
    }

    /// Enters generational mode from `GcState::Pause` (the part of
    /// `entergen` after `luaC_runtilstate(L, GCSpause, 1)`): starts a cycle,
    /// runs it through the atomic phase in one go and makes every survivor
    /// old. Returns the number of freed objects. The caller runs the
    /// earlier cycle to pause first ([`run_until`](Self::run_until)) and
    /// calls the pending finalizers afterwards.
    pub(crate) fn enter_gen(&mut self, roots: &super::Roots<'_>) -> usize {
        debug_assert_eq!(self.gc.state, GcState::Pause);
        self.restart_collection(roots);
        self.atomic(roots);
        let freed = self.atomic_to_gen();
        self.set_minor_debt();
        freed
    }

    /// After the atomic phase of an incremental cycle, decides whether a
    /// major collection returns to minor ones (`checkmajorminor`): when it
    /// will free more than `majorminor`% of the bytes added since the last
    /// major collection. Returns true if it did (the heap is then in minor
    /// mode, with its debt set).
    pub(super) fn check_major_minor(&mut self) -> (bool, usize) {
        if self.gc.kind == GcKind::GenMajor {
            let numbytes = self.total_bytes as i64;
            let added = numbytes - self.gc.major_minor as i64;
            let limit = applyparam(self.gc.params[param::MAJORMINOR], added);
            let to_be_collected = numbytes - self.gc.marked as i64;
            if to_be_collected > limit {
                let freed = self.atomic_to_gen();
                self.set_minor_debt();
                return (true, freed);
            }
        }
        self.gc.major_minor = self.gc.marked;
        (false, 0)
    }

    /// Advances the collector until it is in `target`
    /// (`luaC_runtilstate(L, target, 1)`). Returns false, earlier, when it
    /// waits in `GcState::CallFin` for a finalizer, which only the VM can
    /// call; the VM calls one and runs this again.
    pub(crate) fn run_until(&mut self, target: GcState, roots: &super::Roots<'_>) -> bool {
        while self.gc.state != target {
            if self.gc.state == GcState::CallFin && self.has_pending_finalizers() {
                return false;
            }
            self.single_step(roots, true);
        }
        true
    }

    /// Empties every gray list (`cleargraylists`).
    pub(super) fn clear_gray_lists(&mut self) {
        let gc = &mut self.gc;
        gc.gray.gray.clear();
        gc.gray_again.gray.clear();
        gc.weak.clear();
        gc.all_weak.clear();
        gc.ephemeron.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::heap::Roots;
    use crate::table::Table;
    use crate::value::Value;

    fn roots() -> Roots<'static> {
        Roots {
            registry: Value::Nil,
            threads: &[],
            extra: &[],
            running: None,
            shrink_stack_max: None,
        }
    }

    #[test]
    fn next_age_advances_every_age() {
        assert_eq!(super::next_age(Age::New), Age::Survival);
        assert_eq!(super::next_age(Age::Survival), Age::Old1);
        assert_eq!(super::next_age(Age::Old0), Age::Old1);
        assert_eq!(super::next_age(Age::Old1), Age::Old);
        assert_eq!(super::next_age(Age::Old), Age::Old);
        assert_eq!(super::next_age(Age::Touched1), Age::Touched1);
        assert_eq!(super::next_age(Age::Touched2), Age::Touched2);
    }

    #[test]
    fn correcting_gray_lists_drops_stale_and_white_entries() {
        let mut heap = Heap::default();
        let stale = heap.alloc(Table::new());
        heap.free(stale).unwrap();
        heap.gc.gray_again.gray.push(GcRef::Table(stale));
        // A young white object is not kept either.
        let white = heap.alloc(Table::new());
        heap.gc.gray_again.gray.push(GcRef::Table(white));
        heap.correct_gray_lists();
        assert!(heap.gc.gray_again.gray.is_empty());
    }

    #[test]
    fn run_until_stops_for_a_pending_finalizer() {
        let mut heap = Heap::default();
        let table = heap.alloc(Table::new());
        heap.gc.state = GcState::CallFin;
        heap.gc.to_be_finalized.push(GcRef::Table(table));
        assert!(!heap.run_until(GcState::Pause, &roots()));
        assert_eq!(heap.gc.state, GcState::CallFin);
    }
}
