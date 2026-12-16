//! The intern table for short strings (`stringtable` in `lstring.c`).
//!
//! An open-addressing hash set with linear probing and backward-shift
//! deletion (no tombstones) over [`Gc<LuaString>`] handles. Each slot stores
//! the string's hash, so growing and probing only touch the string arena on a
//! 32-bit hash match.
//!
//! When the collector sweeps a dead short string, it calls
//! [`StringTable::remove`] with the string's hash and handle, unlinking it in
//! O(1) without walking the table or leaving tombstones. A stale handle (e.g.
//! in tests that remove directly from the arena) is treated as "no match".

use alloc::vec;
use alloc::vec::Vec;

use super::arena::{Arena, Gc};
use crate::value::LuaString;

/// The capacity of the first allocation (`MINSTRTABSIZE` is 128 in the
/// reference; strings of the standard library alone fill a good part).
const MIN_CAPACITY: usize = 128;

/// Whether `len` entries fit in `capacity` slots: the load factor stays at
/// most 3/4. Rebuilding sizes the table for at most 1/4, so it grows
/// fourfold, as often as it did with a limit of 1/2, and ends up half as
/// large: 20,000 strings take 32,768 slots instead of 131,072.
#[inline(always)]
const fn fits(len: usize, capacity: usize) -> bool {
    len * 4 <= capacity * 3
}

/// A slot of the table (`16` bytes).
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
}

impl core::fmt::Debug for StringTable {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("StringTable")
            .field("len", &self.len)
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

    #[inline(always)]
    fn mask(&self) -> usize {
        self.slots.len() - 1
    }

    /// The interned string with these `bytes` and `hash`, if any. `strings`
    /// is the heap's string arena.
    #[cfg(any(test, all(feature = "jit", not(feature = "opcode-stats"))))]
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
        loop {
            let slot = self.slots[i];
            match slot.string {
                None => return None,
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

    /// Looks up `bytes` with `hash`, or returns the empty slot at the end of
    /// the probe path (`Err(Some(i))`) if inserting will stay within the
    /// maximum load factor, or `Err(None)` if the table needs to grow first.
    #[inline]
    pub(crate) fn find_or_slot(
        &self,
        strings: &Arena<LuaString>,
        bytes: &[u8],
        hash: u32,
    ) -> Result<Gc<LuaString>, Option<usize>> {
        let cap = self.slots.len();
        if cap == 0 {
            return Err(None);
        }
        let mask = cap - 1;
        let mut i = hash as usize & mask;
        loop {
            let slot = self.slots[i];
            match slot.string {
                None => {
                    return Err(if fits(self.len + 1, cap) {
                        Some(i)
                    } else {
                        None
                    });
                }
                Some(s) if slot.hash == hash => {
                    if let Ok(str_obj) = strings.get(s) {
                        if str_obj.as_bytes() == bytes {
                            return Ok(s);
                        }
                    }
                }
                Some(_) => {}
            }
            i = (i + 1) & mask;
        }
    }

    /// Inserts `string` at `slot_idx` (returned by [`find_or_slot`](Self::find_or_slot)),
    /// or grows/purges and inserts if `slot_idx` is `None`.
    #[inline]
    pub(crate) fn insert_at(
        &mut self,
        slot_idx: Option<usize>,
        hash: u32,
        string: Gc<LuaString>,
        strings: &Arena<LuaString>,
    ) {
        if let Some(i) = slot_idx {
            self.slots[i] = Slot::full(hash, string);
            self.len += 1;
        } else {
            self.insert(hash, string, strings);
        }
    }

    /// Adds `string`, whose hash is `hash`. The caller has checked that no
    /// equal string is interned.
    pub(crate) fn insert(&mut self, hash: u32, string: Gc<LuaString>, strings: &Arena<LuaString>) {
        if !fits(self.len + 1, self.slots.len()) {
            self.purge(strings, 1);
        }
        let mask = self.mask();
        let mut i = hash as usize & mask;
        while self.slots[i].string.is_some() {
            i = (i + 1) & mask;
        }
        self.slots[i] = Slot::full(hash, string);
        self.len += 1;
    }

    /// Removes `string` (with precomputed `hash`) using backward-shift
    /// deletion so no tombstones are ever created. Called when a dead short
    /// string is swept from the arena.
    #[inline]
    pub(crate) fn remove(&mut self, hash: u32, string: Gc<LuaString>) {
        let cap = self.slots.len();
        if cap == 0 {
            return;
        }
        let mask = cap - 1;
        let mut pos = hash as usize & mask;
        loop {
            match self.slots[pos].string {
                None => return,
                Some(s) if s == string => break,
                Some(_) => pos = (pos + 1) & mask,
            }
        }
        self.remove_at(pos, mask);
    }

    /// Backward-shift deletes the occupied slot at `pos`.
    #[inline]
    fn remove_at(&mut self, mut hole: usize, mask: usize) {
        self.len -= 1;
        let mut cur = (hole + 1) & mask;
        loop {
            let slot = self.slots[cur];
            if slot.string.is_none() {
                self.slots[hole] = Slot::EMPTY;
                return;
            }
            let home = slot.hash as usize & mask;
            if (hole.wrapping_sub(home) & mask) < (cur.wrapping_sub(home) & mask) {
                self.slots[hole] = slot;
                hole = cur;
            }
            cur = (cur + 1) & mask;
        }
    }

    /// Re-inserts every entry into `capacity` empty slots (a power of two
    /// within the maximum load factor).
    fn rebuild(&mut self, capacity: usize) {
        debug_assert!(capacity.is_power_of_two() && fits(self.len, capacity));
        let old = core::mem::replace(&mut self.slots, vec![Slot::EMPTY; capacity]);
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

    /// Drops any stale entries (defensive) and rebuilds the table with a
    /// capacity that keeps the live entries plus `extra` at most 1/4 full.
    fn purge(&mut self, strings: &Arena<LuaString>, extra: usize) {
        let mut live = 0;
        for slot in &mut self.slots {
            if let Some(s) = slot.string {
                if strings.contains(s) {
                    live += 1;
                } else {
                    *slot = Slot::EMPTY;
                }
            }
        }
        self.len = live;
        let mut capacity = MIN_CAPACITY;
        while (self.len + extra) * 4 > capacity {
            capacity *= 2;
        }
        self.rebuild(capacity);
    }

    /// Shrinks the table at the end of a full or major collection if its
    /// live entries fill less than an eighth of it (`checkSizes`).
    pub(crate) fn shrink_if_sparse(&mut self, strings: &Arena<LuaString>) {
        if self.slots.len() <= MIN_CAPACITY {
            return;
        }
        if self.len * 8 < self.slots.len() {
            self.purge(strings, 0);
        }
    }

    /// Keeps only the strings for which `keep` returns `true` (used by tests).
    #[cfg(test)]
    pub(crate) fn retain(&mut self, mut keep: impl FnMut(Gc<LuaString>) -> bool) {
        if self.slots.is_empty() {
            return;
        }
        let mut kept = Vec::with_capacity(self.len);
        for &slot in &self.slots {
            if let Some(s) = slot.string {
                if keep(s) {
                    kept.push(slot);
                }
            }
        }
        self.len = kept.len();
        let mut capacity = self.slots.len();
        while capacity > MIN_CAPACITY && self.len * 8 < capacity {
            capacity /= 2;
        }
        self.slots.clear();
        self.slots.resize(capacity, Slot::EMPTY);
        let mask = self.mask();
        for slot in kept {
            let mut i = slot.hash as usize & mask;
            while self.slots[i].string.is_some() {
                i = (i + 1) & mask;
            }
            self.slots[i] = slot;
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
        assert!(fits(table.len(), table.capacity()));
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
    fn remove_keeps_probe_chains_intact() {
        let mut table = StringTable::default();
        let mut arena = Arena::new();
        // Several strings with the same hash share one probe chain, including
        // wrap-around at the end of the table (`MIN_CAPACITY - 1`).
        let hash = (MIN_CAPACITY - 2) as u32;
        let hs: Vec<_> = (0..6u8)
            .map(|i| {
                let h = arena.insert(LuaString::new(&[b'a' + i], hash));
                table.insert(hash, h, &arena);
                h
            })
            .collect();
        table.remove(hash, hs[0]);
        table.remove(hash, hs[2]);
        assert_eq!(table.len(), 4);
        assert_eq!(table.find(&arena, b"a", hash), None);
        assert_eq!(table.find(&arena, b"c", hash), None);
        for (i, &h) in hs.iter().enumerate() {
            if i != 0 && i != 2 {
                assert_eq!(table.find(&arena, &[b'a' + i as u8], hash), Some(h));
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
        // Freed without `remove`: the lookup must not return the stale handle.
        arena.remove(old).unwrap();
        assert_eq!(table.find(&arena, b"gone", hash_bytes(b"gone", 0)), None);
    }

    #[test]
    fn churn_without_growth_or_tombstones() {
        let mut table = StringTable::default();
        let mut arena = Arena::new();
        for round in 0..50 {
            let mut hs = Vec::new();
            for i in 0..40 {
                let s = format!("r{round}-{i}");
                let hash = hash_bytes(s.as_bytes(), 0);
                let h = intern(&mut table, &mut arena, s.as_bytes());
                hs.push((hash, h));
            }
            for (hash, h) in hs {
                table.remove(hash, h);
                arena.remove(h).unwrap();
            }
            assert_eq!(table.len(), 0);
            assert_eq!(table.capacity(), MIN_CAPACITY);
        }
    }
}
