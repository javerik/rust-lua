//! The intern table for short strings (`stringtable` in `lstring.c`).
//!
//! An open-addressing hash set with linear probing over [`Gc<LuaString>`]
//! handles. Each slot also stores the string's hash, so growing and
//! rebuilding the table never touches the strings themselves. Lookups compare
//! the bytes through the string arena.
//!
//! Removing a string leaves a tombstone, which keeps the probe sequences of
//! later entries intact; tombstones are reused by insertions and dropped
//! when the table is rebuilt, which happens only when entries plus
//! tombstones reach the load factor or the table shrinks. (Rebuilding after
//! every collection that freed a string cost 13% of the `strings` benchmark,
//! #79.)
//!
//! The collector (#24) calls [`StringTable::retain`] to drop the handles of
//! strings it is about to free, **before** freeing them. A handle that is
//! stale anyway is treated as "no match", so a missed removal can never make
//! a lookup return a freed or wrong string.
//!
//! With an incremental collector (#14), a lookup can find a string that the
//! current cycle has not marked yet; #14 must then mark it (as the reference
//! does with `changewhite` in `internshrstr`) before handing it out.

use alloc::vec;
use alloc::vec::Vec;

use super::arena::{Arena, Gc};
use crate::value::LuaString;

/// The capacity of the first allocation (`MINSTRTABSIZE` is 128 in the
/// reference; strings of the standard library alone fill a good part).
const MIN_CAPACITY: usize = 128;

/// A slot of the table (`16` bytes). When `string` is `None`, `hash == 0`
/// is an empty slot and `hash != 0` is a tombstone (which keeps the probe
/// sequences of the entries after it intact without rebuilding the table).
#[derive(Clone, Copy)]
struct Slot {
    hash: u32,
    string: Option<Gc<LuaString>>,
}

impl Slot {
    const EMPTY: Self = Self {
        hash: 0,
        string: None,
    };

    const TOMBSTONE: Self = Self {
        hash: 1,
        string: None,
    };

    #[inline]
    fn full(hash: u32, string: Gc<LuaString>) -> Self {
        Self {
            hash,
            string: Some(string),
        }
    }
}

/// The set of interned short strings.
#[derive(Default)]
pub(crate) struct StringTable {
    /// A power-of-two number of slots, or none before the first insert.
    slots: Vec<Slot>,
    /// The number of occupied (`Some`) slots.
    len: usize,
    /// The number of tombstone slots.
    tombstones: usize,
}

impl core::fmt::Debug for StringTable {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("StringTable")
            .field("len", &self.len)
            .field("tombstones", &self.tombstones)
            .field("capacity", &self.slots.len())
            .finish()
    }
}

impl StringTable {
    /// The number of interned strings.
    // Used by tests.
    #[allow(dead_code)]
    pub(crate) fn len(&self) -> usize {
        self.len
    }

    /// The number of interned strings that are not freed yet.
    #[cfg(test)]
    pub(crate) fn live_len(&self, strings: &Arena<LuaString>) -> usize {
        self.slots
            .iter()
            .filter(|slot| slot.string.is_some_and(|s| strings.get(s).is_ok()))
            .count()
    }

    /// The number of slots.
    // Used by tests.
    #[allow(dead_code)]
    pub(crate) fn capacity(&self) -> usize {
        self.slots.len()
    }

    #[inline]
    fn mask(&self) -> usize {
        self.slots.len() - 1
    }

    /// The interned string with these `bytes` and `hash`, if any. `strings`
    /// is the heap's string arena.
    #[cfg(test)]
    pub(crate) fn find(
        &self,
        strings: &Arena<LuaString>,
        bytes: &[u8],
        hash: u32,
    ) -> Option<Gc<LuaString>> {
        if self.slots.is_empty() {
            return None;
        }
        let mask = self.mask();
        let mut i = hash as usize & mask;
        // Entries and tombstones together never exceed 3/4 of the slots,
        // so the loop ends at an empty slot.
        loop {
            let slot = self.slots[i];
            match slot.string {
                None if slot.hash == 0 => return None,
                Some(s)
                    if slot.hash == hash
                        && strings
                            .get(s)
                            .is_ok_and(|str_obj| str_obj.as_bytes() == bytes) =>
                {
                    return Some(s);
                }
                _ => {}
            }
            i = (i + 1) & mask;
        }
    }

    /// Looks up `bytes` with `hash`, or returns the first available slot on
    /// the probe path (`Err(Some(i))`) so the caller can insert without
    /// probing a second time. Stale entries encountered on the probe path
    /// are turned into tombstones and reused.
    #[inline]
    pub(crate) fn find_or_slot(
        &mut self,
        strings: &Arena<LuaString>,
        bytes: &[u8],
        hash: u32,
    ) -> Result<Gc<LuaString>, Option<usize>> {
        if self.slots.is_empty() {
            return Err(None);
        }
        let mask = self.mask();
        let mut i = hash as usize & mask;
        let mut first_free = None;
        loop {
            let slot = self.slots[i];
            match slot.string {
                None => {
                    if slot.hash == 0 {
                        // Empty slot ends the probe chain.
                        if first_free.is_none()
                            && (self.len + self.tombstones + 1) * 4 <= self.slots.len() * 3
                        {
                            first_free = Some(i);
                        }
                        return Err(first_free);
                    }
                    if first_free.is_none() {
                        first_free = Some(i);
                    }
                }
                Some(s) if slot.hash == hash => match strings.get(s) {
                    Ok(str_obj) => {
                        if str_obj.as_bytes() == bytes {
                            return Ok(s);
                        }
                    }
                    Err(_) => {
                        self.slots[i] = Slot::TOMBSTONE;
                        self.len -= 1;
                        self.tombstones += 1;
                        if first_free.is_none() {
                            first_free = Some(i);
                        }
                    }
                },
                Some(s) if first_free.is_none() && !strings.contains(s) => {
                    self.slots[i] = Slot::TOMBSTONE;
                    self.len -= 1;
                    self.tombstones += 1;
                    first_free = Some(i);
                }
                Some(_) => {}
            }
            i = (i + 1) & mask;
        }
    }

    /// Inserts `string` at `slot_idx` (returned by [`find_or_slot`](Self::find_or_slot)),
    /// or purges and inserts if `slot_idx` is `None`.
    #[inline]
    pub(crate) fn insert_at(
        &mut self,
        slot_idx: Option<usize>,
        hash: u32,
        string: Gc<LuaString>,
        strings: &Arena<LuaString>,
    ) {
        if let Some(i) = slot_idx {
            if self.slots[i].hash != 0 {
                self.tombstones -= 1;
            }
            self.slots[i] = Slot::full(hash, string);
            self.len += 1;
        } else {
            self.insert(hash, string, strings);
        }
    }

    /// Adds `string`, whose hash is `hash`. The caller has checked with
    /// [`find`](Self::find) that no equal string is interned, so the first
    /// tombstone on the probe path can take it. `strings` is the heap's
    /// string arena: when the table must be rebuilt, entries of freed
    /// strings are dropped then (#86).
    pub(crate) fn insert(&mut self, hash: u32, string: Gc<LuaString>, strings: &Arena<LuaString>) {
        // Keep entries plus tombstones at most 3/4 of the slots: rebuild
        // without the stale entries, sized for the live ones.
        if (self.len + self.tombstones + 1) * 4 > self.slots.len() * 3 {
            self.purge(strings, 1);
        }
        let mask = self.mask();
        let mut i = hash as usize & mask;
        loop {
            let slot = self.slots[i];
            match slot.string {
                None => {
                    if slot.hash != 0 {
                        self.tombstones -= 1;
                    }
                    self.len += 1;
                    break;
                }
                Some(s) if !strings.contains(s) => {
                    // Reuse a freed string's slot in place (`self.len` is unchanged).
                    break;
                }
                Some(_) => i = (i + 1) & mask,
            }
        }
        self.slots[i] = Slot::full(hash, string);
    }

    /// Re-inserts every entry into `capacity` empty slots (a power of two
    /// that keeps the load factor at most 3/4), dropping the tombstones.
    fn rebuild(&mut self, capacity: usize) {
        debug_assert!(capacity.is_power_of_two() && self.len * 4 <= capacity * 3);
        let old = core::mem::replace(&mut self.slots, vec![Slot::EMPTY; capacity]);
        self.tombstones = 0;
        let mask = self.mask();
        for slot in old {
            if let Some(string) = slot.string {
                let mut i = slot.hash as usize & mask;
                while self.slots[i].string.is_some() {
                    i = (i + 1) & mask;
                }
                self.slots[i] = Slot::full(slot.hash, string);
            }
        }
    }

    /// Drops the entries of freed strings and rebuilds the table with a
    /// capacity that keeps the live entries plus `extra` at most 3/8 full,
    /// so it can grow before the next rebuild.
    fn purge(&mut self, strings: &Arena<LuaString>, extra: usize) {
        for slot in &mut self.slots {
            if let Some(s) = slot.string {
                if !strings.contains(s) {
                    *slot = Slot::TOMBSTONE;
                    self.len -= 1;
                    self.tombstones += 1;
                }
            }
        }
        let mut capacity = MIN_CAPACITY;
        while (self.len + extra) * 8 > capacity * 3 {
            capacity *= 2;
        }
        self.rebuild(capacity);
    }

    /// Shrinks the table at the end of a full or major collection if its
    /// live entries fill less than an eighth of it (`checkSizes`), dropping
    /// the entries of strings freed since the last rebuild. Minor
    /// collections never walk the table (#86).
    pub(crate) fn shrink_if_sparse(&mut self, strings: &Arena<LuaString>) {
        if self.slots.len() <= MIN_CAPACITY {
            return;
        }
        let live = self
            .slots
            .iter()
            .filter(|slot| slot.string.is_some_and(|s| strings.contains(s)))
            .count();
        if live * 8 < self.slots.len() {
            self.purge(strings, 0);
        }
    }

    /// Keeps only the strings for which `keep` returns `true` (the
    /// collector's hook for removing dead strings). Removed entries become
    /// tombstones; the table is rebuilt only to shrink it when it has become
    /// sparse (as `checkSizes` in the reference), not after every removal.
    // The collector no longer walks the table (#86); tests still use it.
    #[cfg(test)]
    pub(crate) fn retain(&mut self, mut keep: impl FnMut(Gc<LuaString>) -> bool) {
        for slot in &mut self.slots {
            if let Some(s) = slot.string {
                if !keep(s) {
                    *slot = Slot::TOMBSTONE;
                    self.len -= 1;
                    self.tombstones += 1;
                }
            }
        }
        // Shrink while the table would be less than an eighth full.
        let mut capacity = self.slots.len();
        while capacity > MIN_CAPACITY && self.len * 4 < capacity / 2 {
            capacity /= 2;
        }
        if capacity < self.slots.len() {
            self.rebuild(capacity);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::value::hash_bytes;
    use alloc::format;

    /// Allocates `bytes` in `arena` and interns it, like `Heap::new_string`.
    fn intern(
        table: &mut StringTable,
        arena: &mut Arena<LuaString>,
        bytes: &[u8],
    ) -> Gc<LuaString> {
        let hash = hash_bytes(bytes, 0);
        if let Some(h) = table.find(arena, bytes, hash) {
            return h;
        }
        let h = arena.insert(LuaString::new(bytes, hash));
        table.insert(hash, h, arena);
        h
    }

    #[test]
    fn find_and_insert() {
        let mut table = StringTable::default();
        let mut arena = Arena::new();
        assert_eq!(table.find(&arena, b"a", hash_bytes(b"a", 0)), None);
        let a = intern(&mut table, &mut arena, b"a");
        let b = intern(&mut table, &mut arena, b"b");
        assert_ne!(a, b);
        assert_eq!(intern(&mut table, &mut arena, b"a"), a);
        assert_eq!(table.len(), 2);
        assert_eq!(arena.len(), 2);
    }

    #[test]
    fn grows_and_keeps_every_string() {
        let mut table = StringTable::default();
        let mut arena = Arena::new();
        let handles: Vec<_> = (0..1000)
            .map(|i| intern(&mut table, &mut arena, format!("s{i}").as_bytes()))
            .collect();
        assert_eq!(table.len(), 1000);
        assert!(table.capacity().is_power_of_two());
        assert!(table.len() * 4 <= table.capacity() * 3);
        for (i, &h) in handles.iter().enumerate() {
            let bytes = format!("s{i}");
            assert_eq!(
                table.find(&arena, bytes.as_bytes(), hash_bytes(bytes.as_bytes(), 0)),
                Some(h)
            );
        }
    }

    #[test]
    fn equal_hashes_are_told_apart_by_content() {
        let mut table = StringTable::default();
        let mut arena = Arena::new();
        // Force a collision: the same hash for different bytes.
        let x = arena.insert(LuaString::new(b"x", 5));
        table.insert(5, x, &arena);
        let y = arena.insert(LuaString::new(b"y", 5));
        table.insert(5, y, &arena);
        assert_eq!(table.find(&arena, b"x", 5), Some(x));
        assert_eq!(table.find(&arena, b"y", 5), Some(y));
        assert_eq!(table.find(&arena, b"z", 5), None);
    }

    #[test]
    fn retain_removes_and_keeps_probe_chains_intact() {
        let mut table = StringTable::default();
        let mut arena = Arena::new();
        // Several strings with the same hash share one probe chain.
        let hs: Vec<_> = (0..5u8)
            .map(|i| {
                let h = arena.insert(LuaString::new(&[b'a' + i], 1));
                table.insert(1, h, &arena);
                h
            })
            .collect();
        // Remove the head and the middle of the chain.
        table.retain(|h| h != hs[0] && h != hs[2]);
        assert_eq!(table.len(), 3);
        assert_eq!(table.find(&arena, b"a", 1), None);
        assert_eq!(table.find(&arena, b"c", 1), None);
        for (i, &h) in hs.iter().enumerate() {
            if i != 0 && i != 2 {
                assert_eq!(table.find(&arena, &[b'a' + i as u8], 1), Some(h));
            }
        }
    }

    #[test]
    fn retain_shrinks_a_sparse_table() {
        let mut table = StringTable::default();
        let mut arena = Arena::new();
        let keep = intern(&mut table, &mut arena, b"keep");
        for i in 0..2000 {
            intern(&mut table, &mut arena, format!("t{i}").as_bytes());
        }
        let big = table.capacity();
        table.retain(|h| h == keep);
        assert_eq!(table.len(), 1);
        assert_eq!(table.capacity(), MIN_CAPACITY);
        assert!(table.capacity() < big);
        assert_eq!(
            table.find(&arena, b"keep", hash_bytes(b"keep", 0)),
            Some(keep)
        );
    }

    #[test]
    fn stale_entries_never_match() {
        let mut table = StringTable::default();
        let mut arena = Arena::new();
        let old = intern(&mut table, &mut arena, b"gone");
        // Freed without `retain` (a collector bug): the lookup must not
        // return the stale handle.
        arena.remove(old).unwrap();
        assert_eq!(table.find(&arena, b"gone", hash_bytes(b"gone", 0)), None);
    }

    #[test]
    fn removal_leaves_tombstones_that_keep_probing_intact() {
        let mut table = StringTable::default();
        let mut arena = Arena::new();
        let handles: Vec<_> = (0..64)
            .map(|i| intern(&mut table, &mut arena, format!("t{i}").as_bytes()))
            .collect();
        let capacity = table.capacity();
        // Remove every other string: no rebuild, the rest is still found.
        table.retain(|h| handles.iter().position(|&x| x == h).unwrap() % 2 == 0);
        assert_eq!((table.len(), table.tombstones), (32, 32));
        assert_eq!(table.capacity(), capacity);
        for (i, &h) in handles.iter().enumerate() {
            let bytes = format!("t{i}");
            let found = table.find(&arena, bytes.as_bytes(), hash_bytes(bytes.as_bytes(), 0));
            assert_eq!(found, (i % 2 == 0).then_some(h), "t{i}");
        }
        // Re-interning a removed string reuses a tombstone (or an empty slot).
        let before = table.len() + table.tombstones;
        intern(&mut table, &mut arena, b"t1");
        assert_eq!(table.len(), 33);
        assert!(table.len() + table.tombstones <= before + 1);
    }

    #[test]
    fn tombstones_trigger_a_rebuild_at_the_load_factor() {
        let mut table = StringTable::default();
        let mut arena = Arena::new();
        // Churn: intern and remove many distinct strings. The table must
        // not grow without bound, and tombstones never reach 3/4.
        for round in 0..50 {
            for i in 0..40 {
                intern(&mut table, &mut arena, format!("r{round}-{i}").as_bytes());
            }
            table.retain(|_| false);
            assert_eq!(table.len(), 0);
            assert!(table.tombstones * 4 <= table.capacity() * 3);
            assert_eq!(table.capacity(), MIN_CAPACITY);
        }
    }

    #[test]
    fn sparse_table_shrinks_and_drops_tombstones() {
        let mut table = StringTable::default();
        let mut arena = Arena::new();
        let handles: Vec<_> = (0..1000)
            .map(|i| intern(&mut table, &mut arena, format!("s{i}").as_bytes()))
            .collect();
        let big = table.capacity();
        let keep = handles[7];
        table.retain(|h| h == keep);
        assert!(table.capacity() < big);
        assert_eq!((table.len(), table.tombstones), (1, 0));
        let debug = format!("{table:?}");
        assert!(debug.contains("len: 1, tombstones: 0"), "{debug}");
        assert_eq!(table.find(&arena, b"s7", hash_bytes(b"s7", 0)), Some(keep));
    }
}
