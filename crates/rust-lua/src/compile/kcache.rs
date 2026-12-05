//! The constant cache of a function being compiled (`fs->kcache` in the
//! reference, a Lua table there): which constant index a constant already
//! has, so equal constants share one slot of `k`.
//!
//! A small open-addressing hash map with linear probing, because the
//! library is `no_std` + `alloc` (no `HashMap`) and an ordered `BTreeMap`
//! cost 5% of compiling the official test suite (#85). Entries are never
//! removed; the cache lives as long as the function state.

use alloc::rc::Rc;
use alloc::vec;
use alloc::vec::Vec;

use super::code::KCacheKey;

/// The number of slots of the first allocation.
const MIN_CAPACITY: usize = 8;

/// A map from [`KCacheKey`] to constant indices.
#[derive(Debug, Default)]
pub(super) struct KCache<'a> {
    /// A power-of-two number of slots (`(hash, key, value)`), or none before
    /// the first insert.
    slots: Vec<Option<(u64, KCacheKey<'a>, u32)>>,
    len: usize,
}

/// FNV-1a over `bytes`, continuing from `h`.
#[inline]
fn fnv(mut h: u64, bytes: &[u8]) -> u64 {
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

/// Mixes a 64-bit integer with `tag`.
#[inline]
fn mix64(tag: u64, x: u64) -> u64 {
    let mut z = x.wrapping_add(tag.wrapping_mul(0x9e37_79b9_7f4a_7c15));
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

/// The hash of a key.
#[inline]
pub(super) fn hash_key(key: &KCacheKey<'_>, owned: &[Rc<[u8]>]) -> u64 {
    const BASIS: u64 = 0xcbf2_9ce4_8422_2325;
    match *key {
        KCacheKey::Nil => 0x1000_0001,
        KCacheKey::Bool(false) => 0x1000_0002,
        KCacheKey::Bool(true) => 0x1000_0003,
        KCacheKey::FloatZero => 0x1000_0004,
        KCacheKey::Int(i) => mix64(2, i as u64),
        KCacheKey::Float(bits) => mix64(4, bits),
        KCacheKey::Str(s) => {
            let h = fnv(BASIS, s);
            h ^ (h >> 32)
        }
        KCacheKey::OwnedStr(id) => {
            let h = fnv(BASIS, &owned[id as usize]);
            h ^ (h >> 32)
        }
    }
}

/// Compares two keys for equality, treating [`KCacheKey::Str`] and
/// [`KCacheKey::OwnedStr`] with identical bytes as equal.
#[inline]
fn keys_eq(a: &KCacheKey<'_>, b: &KCacheKey<'_>, owned: &[Rc<[u8]>]) -> bool {
    match (*a, *b) {
        (KCacheKey::Str(x), KCacheKey::Str(y)) => x == y,
        (KCacheKey::Str(x), KCacheKey::OwnedStr(id))
        | (KCacheKey::OwnedStr(id), KCacheKey::Str(x)) => x == &*owned[id as usize],
        (KCacheKey::OwnedStr(i), KCacheKey::OwnedStr(j)) => {
            i == j || owned[i as usize] == owned[j as usize]
        }
        (x, y) => x == y,
    }
}

impl<'a> KCache<'a> {
    /// Resets the cache for reuse in another function without freeing its
    /// backing allocation.
    #[inline]
    pub(super) fn clear(&mut self) {
        if self.len > 0 {
            self.slots.fill(None);
            self.len = 0;
        }
    }

    /// The slot holding `key` (with precomputed `h`), or the empty slot
    /// where it would go. The table must not be empty.
    #[inline]
    fn slot(&self, h: u64, key: &KCacheKey<'a>, owned: &[Rc<[u8]>]) -> usize {
        let mask = self.slots.len() - 1;
        let mut i = h as usize & mask;
        // The load factor stays at most 3/4, so an empty slot ends the loop.
        while let Some((sh, k, _)) = &self.slots[i] {
            if *sh == h && keys_eq(k, key, owned) {
                break;
            }
            i = (i + 1) & mask;
        }
        i
    }

    /// The constant index cached under `key` with precomputed hash `h`.
    #[inline]
    pub(super) fn get_hashed(
        &self,
        h: u64,
        key: &KCacheKey<'a>,
        owned: &[Rc<[u8]>],
    ) -> Option<u32> {
        if self.slots.is_empty() {
            return None;
        }
        let mask = self.slots.len() - 1;
        let mut i = h as usize & mask;
        while let Some((sh, k, v)) = &self.slots[i] {
            if *sh == h && keys_eq(k, key, owned) {
                return Some(*v);
            }
            i = (i + 1) & mask;
        }
        None
    }

    /// The constant index cached under `key`.
    #[cfg(test)]
    #[inline]
    pub(super) fn get(&self, key: &KCacheKey<'a>) -> Option<u32> {
        self.get_hashed(hash_key(key, &[]), key, &[])
    }

    /// Caches `value` under `key` with precomputed hash `h`.
    #[inline]
    pub(super) fn insert_hashed(
        &mut self,
        h: u64,
        key: KCacheKey<'a>,
        value: u32,
        owned: &[Rc<[u8]>],
    ) {
        if (self.len + 1) * 4 > self.slots.len() * 3 {
            self.grow();
        }
        let i = self.slot(h, &key, owned);
        if self.slots[i].is_none() {
            self.len += 1;
        }
        self.slots[i] = Some((h, key, value));
    }

    /// Caches `value` under `key`, replacing an earlier value.
    #[cfg(test)]
    pub(super) fn insert(&mut self, key: KCacheKey<'a>, value: u32) {
        let h = hash_key(&key, &[]);
        self.insert_hashed(h, key, value, &[]);
    }

    /// Doubles the number of slots (or allocates the first ones).
    fn grow(&mut self) {
        let capacity = (self.slots.len() * 2).max(MIN_CAPACITY);
        let old = core::mem::replace(&mut self.slots, vec![None; capacity]);
        let mask = capacity - 1;
        for (h, key, value) in old.into_iter().flatten() {
            let mut i = h as usize & mask;
            while self.slots[i].is_some() {
                i = (i + 1) & mask;
            }
            self.slots[i] = Some((h, key, value));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::format;
    use alloc::string::String;

    #[test]
    fn every_key_kind_round_trips() {
        let mut cache = KCache::default();
        assert_eq!(cache.get(&KCacheKey::Nil), None);
        let keys = [
            KCacheKey::Nil,
            KCacheKey::Bool(false),
            KCacheKey::Bool(true),
            KCacheKey::Int(0),
            KCacheKey::Int(-1),
            KCacheKey::FloatZero,
            KCacheKey::Float(1.5f64.to_bits()),
            KCacheKey::Float((-0.0f64).to_bits()),
            KCacheKey::Str(b""),
            KCacheKey::Str(b"x"),
        ];
        for (i, k) in keys.iter().enumerate() {
            cache.insert(*k, i as u32);
        }
        for (i, k) in keys.iter().enumerate() {
            assert_eq!(cache.get(k), Some(i as u32), "{k:?}");
        }
        // Distinct kinds with equal payloads stay distinct.
        assert_eq!(cache.get(&KCacheKey::Float(0)), None);
        cache.insert(KCacheKey::Int(0), 99);
        assert_eq!(cache.get(&KCacheKey::Int(0)), Some(99));
        assert_eq!(cache.len, keys.len());
    }

    #[test]
    fn grows_and_keeps_every_entry() {
        let names: Vec<String> = (0..1000).map(|i| format!("k{i}")).collect();
        let mut cache = KCache::default();
        for (i, n) in names.iter().enumerate() {
            cache.insert(KCacheKey::Str(n.as_bytes()), i as u32);
            cache.insert(KCacheKey::Int(i as i64), i as u32 + 5000);
        }
        assert_eq!(cache.len, 2000);
        assert!(cache.slots.len().is_power_of_two() && cache.len * 4 <= cache.slots.len() * 3);
        for (i, n) in names.iter().enumerate() {
            assert_eq!(cache.get(&KCacheKey::Str(n.as_bytes())), Some(i as u32));
            assert_eq!(cache.get(&KCacheKey::Int(i as i64)), Some(i as u32 + 5000));
        }
        assert_eq!(cache.get(&KCacheKey::Str(b"missing")), None);
    }
}
