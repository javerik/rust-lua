//! A typed arena with generational indices.
//!
//! Objects live in slots of a `Vec`. A [`Gc`] handle names a slot by its index
//! and the slot's generation at the time the object was inserted. Freeing a
//! slot bumps its generation, so every handle to the freed object becomes
//! stale: accessors return [`StaleHandle`] instead of another object, even
//! after the slot has been reused.
//!
//! A slot whose generation would overflow is retired: it is never reused, so a
//! generation is never handed out twice.

use alloc::vec::Vec;
use core::fmt;
use core::hash::{Hash, Hasher};
use core::marker::PhantomData;
use core::num::{NonZeroU32, NonZeroU64};

const FIRST_GEN: NonZeroU32 = NonZeroU32::MIN;

/// A handle to an object of type `T` in a [`Heap`](super::Heap).
///
/// It is a slot index and a generation (8 bytes), and `Copy` whatever `T` is.
/// Two handles are equal when they name the same slot and generation, that is,
/// the same object.
#[derive(zerocopy::TryFromBytes)]
#[repr(transparent)]
pub(crate) struct Gc<T> {
    bits: NonZeroU64,
    // `fn() -> T`: the handle does not own a `T`, so it is `Send`, `Sync` and
    // `Copy` regardless of `T`.
    marker: PhantomData<fn() -> T>,
}

impl<T> Gc<T> {
    #[inline]
    fn new(index: u32, generation: NonZeroU32) -> Self {
        let bits = (u64::from(generation.get()) << 32) | u64::from(index);
        Gc {
            bits: NonZeroU64::new(bits).expect("generation is non-zero"),
            marker: PhantomData,
        }
    }

    /// The slot index.
    #[inline]
    pub(crate) fn index(self) -> u32 {
        self.bits.get() as u32
    }

    /// The internal non-zero generation of the slot.
    #[inline]
    fn raw_generation(self) -> u32 {
        (self.bits.get() >> 32) as u32
    }

    /// The generation of the slot when the object was inserted.
    #[inline]
    pub(crate) fn generation(self) -> u32 {
        self.raw_generation() - 1
    }

    /// Raw packed representation (`(generation << 32) | index`).
    #[inline(always)]
    pub(crate) fn raw_bits(self) -> u64 {
        self.bits.get()
    }

    /// Reconstructs a handle from its raw packed bits.
    #[inline(always)]
    pub(crate) fn from_raw_bits(bits: u64) -> Option<Self> {
        NonZeroU64::new(bits).map(|bits| Gc {
            bits,
            marker: PhantomData,
        })
    }
}

// Manual impls: derives would require `T: Clone`, `T: PartialEq`, ...

impl<T> Clone for Gc<T> {
    #[inline]
    fn clone(&self) -> Self {
        *self
    }
}

impl<T> Copy for Gc<T> {}

impl<T> PartialEq for Gc<T> {
    #[inline]
    fn eq(&self, other: &Self) -> bool {
        self.bits == other.bits
    }
}

impl<T> Eq for Gc<T> {}

impl<T> Hash for Gc<T> {
    #[inline]
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.bits.hash(state);
    }
}

impl<T> fmt::Debug for Gc<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Gc({}v{})", self.index(), self.generation())
    }
}

/// The error for a handle whose object has been freed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct StaleHandle;

impl fmt::Display for StaleHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("stale handle: the object has been freed")
    }
}

impl core::error::Error for StaleHandle {}

/// The collector's colour of an object (tri-colour marking).
///
/// There are two whites, as in `lgc.h` (`currentwhite` / `otherwhite`): an
/// object is allocated with the current white, and when a cycle ends the
/// collector flips the current white, so every object that was not marked
/// during the cycle is white in the *other* white and is dead. Gray (reached,
/// children not traced yet) and black (reached and traced) complete the
/// tri-colour invariant.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[repr(u8)]
pub(crate) enum Color {
    #[default]
    White0,
    White1,
    Gray,
    Black,
    /// Fixed object (`luaC_fix`): always old, never marked and never swept.
    Fixed,
}

impl Color {
    /// Whether this is either white (`iswhite`).
    #[inline]
    pub(crate) fn is_white(self) -> bool {
        matches!(self, Color::White0 | Color::White1)
    }

    /// Whether this is black (`isblack`).
    #[inline]
    pub(crate) fn is_black(self) -> bool {
        self == Color::Black
    }

    /// The other white (`otherwhite`). Only meaningful for a white.
    #[inline]
    pub(crate) fn other_white(self) -> Color {
        match self {
            Color::White0 => Color::White1,
            Color::White1 => Color::White0,
            _ => self,
        }
    }
}

/// The age of an object in generational mode (`G_*` of `lgc.h`).
///
/// New objects are young (`New`, then `Survival` after one minor
/// collection); a survivor becomes old in two more collections (`Old1`,
/// then `Old`). A young object caught by the forward barrier from an old one
/// becomes `Old0`; an old table caught by the backward barrier becomes
/// `Touched1` and then `Touched2` before it is plain `Old` again. In
/// incremental mode every object is `New` (the incremental sweep resets it,
/// as `sweeplist` does).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
#[repr(u8)]
pub(crate) enum Age {
    /// Created in the current cycle (`G_NEW`).
    #[default]
    New,
    /// Created in the previous cycle (`G_SURVIVAL`).
    Survival,
    /// Marked old by the forward barrier in this cycle (`G_OLD0`).
    Old0,
    /// The first full cycle as old (`G_OLD1`).
    Old1,
    /// Really old: not visited by a minor collection (`G_OLD`).
    Old,
    /// Old and touched by the backward barrier in this cycle
    /// (`G_TOUCHED1`).
    Touched1,
    /// Old and touched in the previous cycle (`G_TOUCHED2`).
    Touched2,
}

impl Age {
    /// Whether this is an old age (`isold`): anything after `Survival`.
    #[inline]
    pub(crate) fn is_old(self) -> bool {
        self > Age::Survival
    }
}

struct Slot<T> {
    generation: NonZeroU32,
    color: Color,
    /// The generational age (`AGEBITS` of `marked`).
    age: Age,
    /// The object is marked for finalization (`FINALIZEDBIT`): it is on
    /// the collector's `fin_objects` or `to_be_finalized` list.
    finalizable: bool,
    /// The slot's index is on [`Arena::young`].
    listed: bool,
    value: Option<T>,
}

/// Where one bounded sweep step stopped, and what it freed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SweepStep {
    /// The first slot the next step visits (the arena length when done).
    pub(crate) next: usize,
    /// The number of objects this step freed.
    pub(crate) freed: usize,
    /// Whether the arena has been swept to its end.
    pub(crate) done: bool,
}

/// Objects of one type, addressed by [`Gc`] handles.
pub(crate) struct Arena<T> {
    slots: Vec<Slot<T>>,
    /// Indices of empty slots that can be reused.
    free: Vec<u32>,
    len: usize,
    /// The slots a minor collection must visit (#78): every live object
    /// whose age is not [`Age::Old`] is on it (marked by `Slot::listed`).
    /// It may also hold old objects and freed slots; the minor sweep and
    /// [`rebuild_young`](Self::rebuild_young) drop those.
    young: Vec<u32>,
}

impl<T> Default for Arena<T> {
    fn default() -> Self {
        Arena {
            slots: Vec::new(),
            free: Vec::new(),
            len: 0,
            young: Vec::new(),
        }
    }
}

impl<T> fmt::Debug for Arena<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Arena")
            .field("len", &self.len)
            .field("slots", &self.slots.len())
            .finish()
    }
}

impl<T> Arena<T> {
    /// Creates an empty arena.
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// The number of live objects.
    // Used by tests and the collector of #14.
    #[allow(dead_code)]
    pub(crate) fn len(&self) -> usize {
        self.len
    }

    /// The number of slots, live or free, the arena has allocated.
    pub(crate) fn slots_len(&self) -> usize {
        self.slots.len()
    }

    /// Whether the arena holds no objects.
    // Used by tests and the collector of #14.
    #[allow(dead_code)]
    pub(crate) fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Stores `value` and returns its handle. The object starts white
    /// (`White0`).
    ///
    /// # Panics
    ///
    /// If the arena would need more than `u32::MAX` slots. That is far beyond
    /// what fits in memory, like an allocation failure.
    // Used by the arena tests; the heap allocates with `insert_colored`.
    #[cfg(test)]
    pub(crate) fn insert(&mut self, value: T) -> Gc<T> {
        self.insert_colored(value, Color::White0)
    }

    /// Stores `value` with the collector colour `color` and returns its
    /// handle. The heap allocates with its current white (`luaC_newobj`).
    ///
    /// # Panics
    ///
    /// If the arena would need more than `u32::MAX` slots. That is far beyond
    /// what fits in memory, like an allocation failure.
    pub(crate) fn insert_colored(&mut self, value: T, color: Color) -> Gc<T> {
        self.len += 1;
        // In incremental mode nothing gets old, so the list holds every
        // object plus freed slots; keep it within twice the live objects.
        if self.young.len() > 2 * self.len + 64 {
            self.rebuild_young();
        }
        if let Some(index) = self.free.pop() {
            let slot = &mut self.slots[index as usize];
            debug_assert!(slot.value.is_none());
            slot.color = color;
            slot.age = Age::New;
            slot.finalizable = false;
            slot.value = Some(value);
            let generation = slot.generation;
            self.list(index as usize);
            return Gc::new(index, generation);
        }
        let index = u32::try_from(self.slots.len()).expect("arena is full");
        self.slots.push(Slot {
            generation: FIRST_GEN,
            color,
            age: Age::New,
            finalizable: false,
            listed: false,
            value: Some(value),
        });
        self.list(index as usize);
        Gc::new(index, FIRST_GEN)
    }

    /// Puts slot `index` on the young list unless it is there already.
    fn list(&mut self, index: usize) {
        let slot = &mut self.slots[index];
        if !slot.listed {
            slot.listed = true;
            // `insert` guarantees that every index fits in a `u32`.
            self.young.push(index as u32);
        }
    }

    /// Rebuilds the young list from the slots: every live object that is
    /// not [`Age::Old`], in slot order.
    fn rebuild_young(&mut self) {
        self.young.clear();
        for (index, slot) in self.slots.iter_mut().enumerate() {
            slot.listed = slot.value.is_some() && slot.age != Age::Old;
            if slot.listed {
                self.young.push(index as u32);
            }
        }
    }

    /// The live slot `h` names.
    #[inline]
    fn slot(&self, h: Gc<T>) -> Result<&Slot<T>, StaleHandle> {
        match self.slots.get(h.index() as usize) {
            Some(slot) if slot.generation.get() == h.raw_generation() && slot.value.is_some() => {
                Ok(slot)
            }
            _ => Err(StaleHandle),
        }
    }

    #[inline]
    fn slot_mut(&mut self, h: Gc<T>) -> Result<&mut Slot<T>, StaleHandle> {
        match self.slots.get_mut(h.index() as usize) {
            Some(slot) if slot.generation.get() == h.raw_generation() && slot.value.is_some() => {
                Ok(slot)
            }
            _ => Err(StaleHandle),
        }
    }

    /// Whether `h` names a live object.
    // Used by tests and the collector of #14.
    #[allow(dead_code)]
    #[inline]
    pub(crate) fn contains(&self, h: Gc<T>) -> bool {
        self.slot(h).is_ok()
    }

    /// The object `h` names.
    #[inline(always)]
    pub(crate) fn get(&self, h: Gc<T>) -> Result<&T, StaleHandle> {
        if let Some(slot) = self.slots.get(h.index() as usize) {
            if slot.generation.get() == h.raw_generation() {
                if let Some(value) = &slot.value {
                    return Ok(value);
                }
            }
        }
        Err(StaleHandle)
    }

    /// The object `h` names, mutably.
    #[inline(always)]
    pub(crate) fn get_mut(&mut self, h: Gc<T>) -> Result<&mut T, StaleHandle> {
        if let Some(slot) = self.slots.get_mut(h.index() as usize) {
            if slot.generation.get() == h.raw_generation() {
                if let Some(value) = &mut slot.value {
                    return Ok(value);
                }
            }
        }
        Err(StaleHandle)
    }

    /// The object `h` names mutably together with its GC color.
    #[cfg(all(
        any(not(debug_assertions), feature = "jit"),
        not(feature = "opcode-stats")
    ))]
    #[inline(always)]
    pub(crate) fn get_mut_with_color(&mut self, h: Gc<T>) -> Result<(&mut T, Color), StaleHandle> {
        if let Some(slot) = self.slots.get_mut(h.index() as usize) {
            if slot.generation.get() == h.raw_generation() {
                let color = slot.color;
                if let Some(value) = &mut slot.value {
                    return Ok((value, color));
                }
            }
        }
        Err(StaleHandle)
    }

    /// Two distinct objects `a` and `b`, mutably.
    #[cfg_attr(not(debug_assertions), inline(always))]
    #[cfg_attr(debug_assertions, inline)]
    pub(crate) fn get2_mut(&mut self, a: Gc<T>, b: Gc<T>) -> Result<(&mut T, &mut T), StaleHandle> {
        let ia = a.index() as usize;
        let ib = b.index() as usize;
        let len = self.slots.len();
        if ia == ib || ia >= len || ib >= len {
            return Err(StaleHandle);
        }
        let (sa, sb) = if ia < ib {
            let (left, right) = self.slots.split_at_mut(ib);
            (&mut left[ia], &mut right[0])
        } else {
            let (left, right) = self.slots.split_at_mut(ia);
            (&mut right[0], &mut left[ib])
        };
        if sa.generation.get() != a.raw_generation() || sb.generation.get() != b.raw_generation() {
            return Err(StaleHandle);
        }
        match (&mut sa.value, &mut sb.value) {
            (Some(va), Some(vb)) => Ok((va, vb)),
            _ => Err(StaleHandle),
        }
    }

    /// Frees the object `h` names and returns it. Every handle to it becomes
    /// stale.
    // Used by tests and the collector of #14.
    #[allow(dead_code)]
    pub(crate) fn remove(&mut self, h: Gc<T>) -> Result<T, StaleHandle> {
        let slot = self.slot_mut(h)?;
        let value = slot.value.take().ok_or(StaleHandle)?;
        slot.color = Color::White0;
        // A slot whose generation cannot be bumped any more is retired, so an
        // old handle can never match a new object.
        let reusable = match slot.generation.checked_add(1) {
            Some(next) => {
                slot.generation = next;
                true
            }
            None => false,
        };
        if reusable {
            self.free.push(h.index());
        }
        self.len -= 1;
        Ok(value)
    }

    /// The collector colour of the object `h` names.
    #[inline]
    pub(crate) fn color(&self, h: Gc<T>) -> Result<Color, StaleHandle> {
        Ok(self.slot(h)?.color)
    }

    /// Sets the collector colour of the object `h` names.
    #[inline]
    pub(crate) fn set_color(&mut self, h: Gc<T>, color: Color) -> Result<(), StaleHandle> {
        self.slot_mut(h)?.color = color;
        Ok(())
    }

    /// The generational age of the object `h` names (`getage`).
    #[inline]
    pub(crate) fn age(&self, h: Gc<T>) -> Result<Age, StaleHandle> {
        Ok(self.slot(h)?.age)
    }

    /// Sets the generational age of the object `h` names (`setage`).
    #[inline]
    pub(crate) fn set_age(&mut self, h: Gc<T>, age: Age) -> Result<(), StaleHandle> {
        self.slot_mut(h)?.age = age;
        if age != Age::Old {
            // A barrier made an old object `Touched1` or `Old0`: the next
            // minor collection must visit it.
            self.list(h.index() as usize);
        }
        Ok(())
    }

    /// Whether the object `h` names is marked for finalization
    /// (`tofinalize`). A stale handle is not.
    #[inline]
    pub(crate) fn is_finalizable(&self, h: Gc<T>) -> bool {
        self.slot(h).is_ok_and(|slot| slot.finalizable)
    }

    /// Marks the object `h` names for finalization, or clears the mark
    /// (`l_setbit` / `resetbit` of `FINALIZEDBIT`).
    #[inline]
    pub(crate) fn set_finalizable(&mut self, h: Gc<T>, on: bool) -> Result<(), StaleHandle> {
        self.slot_mut(h)?.finalizable = on;
        Ok(())
    }

    /// Marks the object `h` names as fixed (`luaC_fix`): always `Color::Fixed`
    /// and `Age::Old`, never marked and never swept, and removed from the
    /// young list when it is the most recently listed slot. Returns `Ok(Some)`
    /// with the object the first time it is fixed, or `Ok(None)` if it was
    /// already fixed.
    pub(crate) fn fix(&mut self, h: Gc<T>) -> Result<Option<&T>, StaleHandle> {
        let index = h.index() as usize;
        let slot = self.slot_mut(h)?;
        if slot.color == Color::Fixed {
            return Ok(None);
        }
        slot.color = Color::Fixed;
        slot.age = Age::Old;
        let listed = slot.listed;
        if listed && self.young.last() == Some(&h.index()) {
            self.young.pop();
            self.slots[index].listed = false;
        }
        Ok(self.slots[index].value.as_ref())
    }

    /// The sweep phase of a collection: frees every dead object (white in
    /// the white `white` is not, `isdead`), turns every other object white
    /// again (`makewhite`), calls `on_free` on the dead ones and
    /// `on_survive` on the others. Returns the number of freed objects.
    /// Freed slots get a new generation, as in [`remove`](Self::remove).
    pub(crate) fn sweep(
        &mut self,
        white: Color,
        mut on_free: impl FnMut(Gc<T>, T),
        mut on_survive: impl FnMut(&T),
    ) -> usize {
        self.sweep_step(0, usize::MAX, white, &mut on_free, &mut on_survive)
            .freed
    }

    /// One bounded sweep step (`sweeplist`): visits at most `max` slots from
    /// `start`, frees the dead ones and turns the survivors white and `New`. `on_free`
    /// receives every freed object by value, `on_survive` every survivor.
    /// Returns where to continue and how many objects were freed.
    ///
    /// Slots that were empty when the sweep started are skipped: the caller
    /// passes a `start` and stops at the length it recorded, so objects
    /// allocated during the sweep are not swept in this cycle.
    pub(crate) fn sweep_step(
        &mut self,
        start: usize,
        max: usize,
        white: Color,
        on_free: &mut impl FnMut(Gc<T>, T),
        on_survive: &mut impl FnMut(&T),
    ) -> SweepStep {
        let dead = white.other_white();
        let end = self.slots.len().min(start.saturating_add(max));
        let mut freed = 0;
        for index in start..end {
            let slot = &mut self.slots[index];
            if slot.value.is_none() {
                continue;
            }
            if slot.color == dead {
                let h = Gc::new(index as u32, slot.generation);
                if let Some(value) = slot.value.take() {
                    on_free(h, value);
                }
                freed += 1;
                if let Some(next) = slot.generation.checked_add(1) {
                    slot.generation = next;
                    // `insert` guarantees that every index fits in a `u32`.
                    self.free.push(index as u32);
                }
            } else if slot.color != Color::Fixed {
                if let Some(value) = &slot.value {
                    // `makewhite` and age `G_NEW`, as `sweeplist` does.
                    on_survive(value);
                    slot.color = white;
                    slot.age = Age::New;
                    if !slot.listed {
                        slot.listed = true;
                        self.young.push(index as u32);
                    }
                }
            }
        }
        self.len -= freed;
        SweepStep {
            next: end,
            freed,
            done: end >= self.slots.len(),
        }
    }

    /// A whole-arena sweep for the generational collector (`sweepgen`,
    /// `sweep2old`): `visit` sees every live object with its handle, colour
    /// and age, may change both, and returns whether the object is dead.
    /// Dead objects are freed (their handles become stale, as in
    /// [`remove`](Self::remove)) and passed by value to `on_free`. Returns
    /// the number of freed objects.
    pub(crate) fn sweep_with(
        &mut self,
        mut visit: impl FnMut(Gc<T>, &T, &mut Color, &mut Age) -> bool,
        mut on_free: impl FnMut(Gc<T>, T),
    ) -> usize {
        let mut freed = 0;
        for (index, slot) in self.slots.iter_mut().enumerate() {
            let Some(value) = &slot.value else {
                continue;
            };
            // `insert` guarantees that every index fits in a `u32`.
            let h = Gc::new(index as u32, slot.generation);
            if !visit(h, value, &mut slot.color, &mut slot.age) {
                continue;
            }
            if let Some(value) = slot.value.take() {
                on_free(h, value);
            }
            freed += 1;
            if let Some(next) = slot.generation.checked_add(1) {
                slot.generation = next;
                self.free.push(index as u32);
            }
        }
        self.len -= freed;
        self.rebuild_young();
        freed
    }

    /// [`sweep_with`](Self::sweep_with) over the young list only: the
    /// minor collection's sweep (#78), which leaves `Old` objects alone.
    /// Objects are visited in list order, not slot order, so freed slots
    /// are queued for reuse in a different order than by a whole-arena
    /// sweep (sorting the list first cost more than the sweep saved in
    /// allocation-heavy code). Afterwards the list holds exactly the live
    /// objects that are not `Old`.
    pub(crate) fn sweep_young_with(
        &mut self,
        mut visit: impl FnMut(Gc<T>, &T, &mut Color, &mut Age) -> bool,
        mut on_free: impl FnMut(Gc<T>, T),
    ) -> usize {
        let mut young = core::mem::take(&mut self.young);
        let mut kept = 0;
        let mut freed = 0;
        for i in 0..young.len() {
            let index = young[i];
            let slot = &mut self.slots[index as usize];
            let Some(value) = &slot.value else {
                slot.listed = false; // a slot freed since it was listed
                continue;
            };
            let h = Gc::new(index, slot.generation);
            if visit(h, value, &mut slot.color, &mut slot.age) {
                if let Some(value) = slot.value.take() {
                    on_free(h, value);
                }
                slot.listed = false;
                freed += 1;
                if let Some(next) = slot.generation.checked_add(1) {
                    slot.generation = next;
                    self.free.push(index);
                }
            } else if slot.age == Age::Old {
                slot.listed = false;
            } else {
                young[kept] = index;
                kept += 1;
            }
        }
        young.truncate(kept);
        self.young = young;
        self.len -= freed;
        freed
    }

    /// Calls `f` with the handle, colour and age of every object on the
    /// young list, in list order (for `markold`, which looks for `Old1`
    /// objects; only young-listed objects can be `Old1`).
    pub(crate) fn for_each_young_mut(&mut self, mut f: impl FnMut(Gc<T>, &mut Color, &mut Age)) {
        for &index in &self.young {
            let slot = &mut self.slots[index as usize];
            if slot.value.is_some() {
                f(
                    Gc::new(index, slot.generation),
                    &mut slot.color,
                    &mut slot.age,
                );
            }
        }
    }

    /// Whether every live object that is not `Old` is on the young list
    /// (the invariant of [`young`](Self::young)), for tests.
    #[cfg(test)]
    pub(crate) fn young_list_is_complete(&self) -> bool {
        let mut on_list = alloc::vec![false; self.slots.len()];
        for &index in &self.young {
            on_list[index as usize] = true;
        }
        self.slots.iter().zip(&on_list).all(|(slot, &on)| {
            slot.listed == on && (slot.value.is_none() || slot.age == Age::Old || on)
        })
    }

    /// The live objects and their handles, in slot order.
    // Used by tests and the collector of #14.
    #[allow(dead_code)]
    pub(crate) fn iter(&self) -> impl Iterator<Item = (Gc<T>, &T)> {
        self.slots.iter().enumerate().filter_map(|(index, slot)| {
            let value = slot.value.as_ref()?;
            // `insert` guarantees that every index fits in a `u32`.
            let index = index as u32;
            Some((Gc::new(index, slot.generation), value))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn insert_get_and_mutate() {
        let mut arena = Arena::new();
        let a = arena.insert(1);
        let b = arena.insert(2);
        assert_ne!(a, b);
        assert_eq!(arena.len(), 2);
        assert_eq!(arena.get(a), Ok(&1));
        *arena.get_mut(b).unwrap() = 20;
        assert_eq!(arena.get(b), Ok(&20));
    }

    #[test]
    fn stale_handle_after_reuse() {
        let mut arena = Arena::new();
        let old = arena.insert("old");
        assert_eq!(arena.remove(old), Ok("old"));
        assert!(arena.is_empty());

        // The freed slot is reused with a new generation.
        let new = arena.insert("new");
        assert_eq!(new.index(), old.index());
        assert_ne!(new.generation(), old.generation());
        assert_ne!(new, old);

        // Every accessor rejects the old handle and leaves the new object alone.
        assert_eq!(arena.get(old), Err(StaleHandle));
        assert_eq!(arena.get_mut(old), Err(StaleHandle));
        assert_eq!(arena.remove(old), Err(StaleHandle));
        assert_eq!(arena.color(old), Err(StaleHandle));
        assert_eq!(arena.set_color(old, Color::Black), Err(StaleHandle));
        assert!(!arena.contains(old));
        assert_eq!(arena.get(new), Ok(&"new"));
        assert_eq!(arena.color(new), Ok(Color::White0));
        assert_eq!(arena.len(), 1);
    }

    #[test]
    fn double_remove_is_an_error() {
        let mut arena = Arena::new();
        let h = arena.insert(());
        assert_eq!(arena.remove(h), Ok(()));
        assert_eq!(arena.remove(h), Err(StaleHandle));
        assert_eq!(arena.len(), 0);
    }

    #[test]
    fn out_of_range_handle_is_stale() {
        let mut other = Arena::new();
        other.insert(0);
        let h = other.insert(1);
        let arena: Arena<i32> = Arena::new();
        assert_eq!(arena.get(h), Err(StaleHandle));
    }

    #[test]
    fn colors() {
        let mut arena = Arena::new();
        let h = arena.insert(0);
        assert_eq!(arena.color(h), Ok(Color::White0));
        arena.set_color(h, Color::Gray).unwrap();
        assert_eq!(arena.color(h), Ok(Color::Gray));
        arena.set_color(h, Color::Black).unwrap();
        assert_eq!(arena.color(h), Ok(Color::Black));

        // A reused slot starts white again.
        arena.remove(h).unwrap();
        let h = arena.insert(1);
        assert_eq!(arena.color(h), Ok(Color::White0));
    }

    #[test]
    fn exhausted_generation_retires_the_slot() {
        let mut arena = Arena::new();
        let h = arena.insert(0);
        arena.slots[h.index() as usize].generation = NonZeroU32::MAX;
        let h = Gc::new(h.index(), NonZeroU32::MAX);
        assert_eq!(arena.remove(h), Ok(0));
        assert!(arena.free.is_empty());

        let next = arena.insert(1);
        assert_ne!(next.index(), h.index());
        assert_eq!(arena.get(h), Err(StaleHandle));
    }

    #[test]
    fn iter_skips_free_slots() {
        let mut arena = Arena::new();
        let a = arena.insert('a');
        let b = arena.insert('b');
        let c = arena.insert('c');
        arena.remove(b).unwrap();
        let items: Vec<_> = arena.iter().collect();
        assert_eq!(items, [(a, &'a'), (c, &'c')]);
    }

    #[test]
    fn handle_is_eight_bytes() {
        assert_eq!(size_of::<Gc<alloc::string::String>>(), 8);
    }

    #[test]
    fn young_list_tracks_non_old_objects() {
        let mut arena: Arena<u32> = Arena::new();
        let a = arena.insert(1);
        let b = arena.insert(2);
        assert!(arena.young_list_is_complete());
        assert_eq!(arena.young.len(), 2);
        // A whole-arena sweep that makes everything old empties the list.
        arena.sweep_with(
            |_, _, _, age| {
                *age = Age::Old;
                false
            },
            |_, _| {},
        );
        assert!(arena.young.is_empty() && arena.young_list_is_complete());
        // A barrier that touches an old object lists it again, once.
        arena.set_age(a, Age::Touched1).unwrap();
        arena.set_age(a, Age::Touched1).unwrap();
        arena.set_age(b, Age::Old).unwrap();
        assert_eq!(arena.young, [a.index()]);
        // The young sweep visits only listed objects, keeps the non-old ones
        // and frees the dead ones.
        let c = arena.insert(3);
        let mut seen = Vec::new();
        let freed = arena.sweep_young_with(
            |h, &v, _, age| {
                seen.push(v);
                if h == a {
                    *age = Age::Touched2; // stays listed
                }
                h == c // dead
            },
            |_, _| {},
        );
        seen.sort_unstable();
        assert_eq!((freed, seen), (1, alloc::vec![1, 3]));
        assert!(arena.get(c).is_err());
        assert_eq!(arena.young, [a.index()]);
        // Becoming old leaves the list; for_each_young_mut sees list entries.
        let mut visited = 0;
        arena.for_each_young_mut(|_, _, age| {
            visited += 1;
            *age = Age::Old;
        });
        assert_eq!(visited, 1);
        arena.sweep_young_with(|_, _, _, _| false, |_, _| {});
        assert!(arena.young.is_empty() && arena.young_list_is_complete());
    }

    /// A hasher that folds every byte into one value, so a test can compare
    /// the hashes of two handles without `std`.
    struct FoldHasher(u64);

    impl Hasher for FoldHasher {
        fn finish(&self) -> u64 {
            self.0
        }

        fn write(&mut self, bytes: &[u8]) {
            for &byte in bytes {
                self.0 = self.0.wrapping_mul(31).wrapping_add(u64::from(byte));
            }
        }
    }

    fn hash_of<T>(h: Gc<T>) -> u64 {
        let mut hasher = FoldHasher(0);
        h.hash(&mut hasher);
        hasher.finish()
    }

    #[test]
    fn handles_hash_and_debug_by_object() {
        let mut arena = Arena::new();
        let a = arena.insert(1);
        let b = arena.insert(2);
        assert_eq!(hash_of(a), hash_of(a));
        assert_ne!(hash_of(a), hash_of(b));
        assert_eq!(alloc::format!("{a:?}"), "Gc(0v0)");
        arena.remove(a).unwrap();
        let a2 = arena.insert(3);
        assert_ne!(hash_of(a2), hash_of(a));
    }

    #[test]
    fn stale_handle_display_and_color_predicates() {
        assert_eq!(
            alloc::format!("{StaleHandle}"),
            "stale handle: the object has been freed"
        );
        assert!(Color::White0.is_white() && Color::White1.is_white());
        assert!(!Color::Gray.is_white() && !Color::Black.is_white());
        assert!(Color::Black.is_black());
        assert!(!Color::Gray.is_black());
        assert_eq!(Color::White0.other_white(), Color::White1);
        assert_eq!(Color::White1.other_white(), Color::White0);
        assert_eq!(Color::Gray.other_white(), Color::Gray);
        assert_eq!(Color::Black.other_white(), Color::Black);
        assert!(!Age::New.is_old());
        assert!(Age::Old.is_old());
    }

    #[test]
    fn arena_debug_reports_live_and_slot_counts() {
        let mut arena = Arena::new();
        arena.insert(1);
        arena.insert(2);
        let text = alloc::format!("{arena:?}");
        assert!(text.contains("len: 2"), "{text}");
        assert!(text.contains("slots: 2"), "{text}");
    }

    #[test]
    fn get2_mut_rejects_invalid_pairs() {
        let mut arena = Arena::new();
        let a = arena.insert(1);
        let b = arena.insert(2);
        // The same object twice.
        assert_eq!(arena.get2_mut(a, a).err(), Some(StaleHandle));
        // A handle past the end of this arena.
        let mut other = Arena::new();
        other.insert(3);
        other.insert(4);
        let foreign = other.insert(5);
        assert_eq!(arena.get2_mut(a, foreign).err(), Some(StaleHandle));
        // A stale generation.
        arena.remove(b).unwrap();
        assert_eq!(arena.get2_mut(a, b).err(), Some(StaleHandle));
        let c = arena.insert(3);
        let d = arena.insert(4);
        let (x, y) = arena.get2_mut(c, d).unwrap();
        assert_eq!((*x, *y), (3, 4));
        let (x, y) = arena.get2_mut(d, c).unwrap();
        assert_eq!((*x, *y), (4, 3));
    }

    #[test]
    fn sweep_with_visits_and_frees_dead_objects() {
        let mut arena = Arena::new();
        let dead = arena.insert("dead");
        let live = arena.insert("live");
        let mut visited = Vec::new();
        let mut freed = Vec::new();
        let count = arena.sweep_with(
            |h, &v, _, _| {
                visited.push(v);
                h == dead
            },
            |_, v| freed.push(v),
        );
        assert_eq!(count, 1);
        assert_eq!(visited, ["dead", "live"]);
        assert_eq!(freed, ["dead"]);
        assert!(arena.get(dead).is_err());
        assert_eq!(arena.get(live), Ok(&"live"));

        // The young sweep has its own free callback.
        let dead = arena.insert("young dead");
        let mut visited = Vec::new();
        let mut freed = Vec::new();
        let count = arena.sweep_young_with(
            |h, &v, _, _| {
                visited.push(v);
                h == dead
            },
            |_, v| freed.push(v),
        );
        assert_eq!(count, 1);
        assert_eq!(visited, ["live", "young dead"]);
        assert_eq!(freed, ["young dead"]);
        assert!(arena.get(dead).is_err());
    }

    #[test]
    fn get_mut_accepts_live_handles_only() {
        let mut arena = Arena::new();
        let a = arena.insert(10);
        *arena.get_mut(a).unwrap() += 1;
        assert_eq!(arena.get(a), Ok(&11));
        let other = Arena::new();
        assert_eq!(other.get(a).err(), Some(StaleHandle));
    }

    #[test]
    fn young_list_skips_freed_slots_and_stays_bounded() {
        let mut arena: Arena<u32> = Arena::new();
        let handles: Vec<_> = (0..10).map(|i| arena.insert(i)).collect();
        // Removed objects leave stale entries; the sweep drops them.
        for &h in &handles[..5] {
            arena.remove(h).unwrap();
        }
        let mut seen = 0;
        arena.for_each_young_mut(|_, _, _| seen += 1);
        assert_eq!(seen, 5);
        arena.sweep_young_with(|_, _, _, _| false, |_, _| {});
        assert_eq!(arena.young.len(), 5);
        assert!(arena.young_list_is_complete());
        // Incremental mode: nothing gets old and many objects die; the list
        // is compacted instead of growing with every allocation.
        for round in 0..20u32 {
            let hs: Vec<_> = (0..50).map(|i| arena.insert(round * 100 + i)).collect();
            for h in hs {
                arena.remove(h).unwrap();
            }
        }
        assert!(
            arena.young.len() <= 2 * arena.len() + 64 + 1,
            "{}",
            arena.young.len()
        );
        assert!(arena.young_list_is_complete());
        // The incremental sweep step lists the survivors it makes `New`.
        let survivor = handles[7];
        arena.set_age(survivor, Age::Old).unwrap();
        arena.sweep_young_with(|_, _, _, _| false, |_, _| {});
        assert!(!arena.young.contains(&survivor.index()));
        arena.sweep_step(0, usize::MAX, Color::White0, &mut |_, _| {}, &mut |_| {});
        assert!(arena.young.contains(&survivor.index()));
        assert!(arena.young_list_is_complete());
    }
}
