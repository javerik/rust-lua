//! Lua strings: immutable byte strings (manual §2.1).
//!
//! Like the reference (`lstring.c`), strings come in two kinds. Short strings
//! (at most [`MAX_SHORT_LEN`] bytes) are interned by the heap, so two equal
//! short strings are the same object and compare by handle. Long strings are
//! not interned and compare by content. Every string has a seeded hash
//! ([`hash_bytes`]), which tables (#23) use: short strings get it when they
//! are created (interning needs it), long strings when it is first asked for.
//!
//! Create strings with `Heap::new_string`, never with `Heap::alloc`: a short
//! string allocated directly would bypass interning and break equality.

use alloc::boxed::Box;
use alloc::vec::Vec;
use core::cell::Cell;

use crate::heap::{Trace, Tracer};

/// The longest string that is interned (`LUAI_MAXSHORTLEN`).
pub(crate) const MAX_SHORT_LEN: usize = 40;

/// Whether a string is interned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StringKind {
    /// At most [`MAX_SHORT_LEN`] bytes; interned, compared by handle.
    Short,
    /// Longer; not interned, compared by content.
    Long,
}

/// The reference string hash (`luaS_hash` in `lstring.c`), with a per-heap
/// seed. The bytes are mixed in from the last to the first, as in the
/// reference.
#[inline]
pub(crate) fn hash_bytes(bytes: &[u8], seed: u32) -> u32 {
    // The reference uses `cast_uint(l)`: the length truncated to 32 bits.
    let mut h = seed ^ bytes.len() as u32;
    for &b in bytes.iter().rev() {
        h ^= (h << 5).wrapping_add(h >> 2).wrapping_add(u32::from(b));
    }
    h
}

/// Storage for a [`LuaString`]: short strings (<= [`MAX_SHORT_LEN`] bytes)
/// are stored inline with zero heap allocation; long strings own a boxed
/// slice. `Repr` has a niche so `Option<LuaString>` is 56 bytes and
/// `Slot<LuaString>` fits in a single 64-byte cache line.
#[derive(Debug)]
enum Repr {
    Short { len: u8, buf: [u8; MAX_SHORT_LEN] },
    Long(Box<[u8]>),
}

/// An immutable Lua string. The bytes are arbitrary: they may contain zeros
/// and need not be UTF-8.
///
/// A long string is hashed only when its hash is first needed, as a table
/// key (`luaS_hashlongstr`): until then `hash` holds the seed and `hashed`
/// is false. Building long strings, for example by repeated concatenation,
/// therefore never reads their bytes just to hash them.
#[derive(Debug)]
pub(crate) struct LuaString {
    repr: Repr,
    /// The hash, or the seed while `hashed` is false.
    hash: Cell<u32>,
    hashed: Cell<bool>,
}

impl LuaString {
    /// A string with a copy of `bytes` and its precomputed `hash`. The kind
    /// follows from the length. Only tests call this.
    #[cfg(test)]
    #[inline]
    pub(crate) fn new(bytes: &[u8], hash: u32) -> Self {
        let repr = if bytes.len() <= MAX_SHORT_LEN {
            let mut buf = [0u8; MAX_SHORT_LEN];
            buf[..bytes.len()].copy_from_slice(bytes);
            Repr::Short {
                len: bytes.len() as u8,
                buf,
            }
        } else {
            Repr::Long(bytes.into())
        };
        LuaString {
            repr,
            hash: Cell::new(hash),
            hashed: Cell::new(true),
        }
    }

    /// A short string (`bytes.len() <= MAX_SHORT_LEN`) stored inline.
    #[inline]
    pub(crate) fn new_short(bytes: &[u8], hash: u32) -> Self {
        debug_assert!(bytes.len() <= MAX_SHORT_LEN);
        let mut buf = [0u8; MAX_SHORT_LEN];
        buf[..bytes.len()].copy_from_slice(bytes);
        LuaString {
            repr: Repr::Short {
                len: bytes.len() as u8,
                buf,
            },
            hash: Cell::new(hash),
            hashed: Cell::new(true),
        }
    }

    /// A long string (longer than [`MAX_SHORT_LEN`]) with a copy of
    /// `bytes`, hashed with `seed` only when [`hash`](Self::hash) is first
    /// called. Only the heap calls this.
    #[inline]
    pub(crate) fn new_long(bytes: &[u8], seed: u32) -> Self {
        debug_assert!(bytes.len() > MAX_SHORT_LEN);
        LuaString {
            repr: Repr::Long(bytes.into()),
            hash: Cell::new(seed),
            hashed: Cell::new(false),
        }
    }

    /// A long string taking ownership of an already-built `Vec<u8>`,
    /// avoiding a second allocation and copy when the buffer is exact-sized.
    #[inline]
    pub(crate) fn new_long_owned(bytes: Vec<u8>, seed: u32) -> Self {
        debug_assert!(bytes.len() > MAX_SHORT_LEN);
        LuaString {
            repr: Repr::Long(bytes.into_boxed_slice()),
            hash: Cell::new(seed),
            hashed: Cell::new(false),
        }
    }

    /// The string's bytes.
    #[inline(always)]
    pub(crate) fn as_bytes(&self) -> &[u8] {
        match &self.repr {
            Repr::Short { len, buf } => &buf[..usize::from(*len)],
            Repr::Long(b) => b,
        }
    }

    /// The length in bytes.
    #[inline(always)]
    pub(crate) fn len(&self) -> usize {
        match &self.repr {
            Repr::Short { len, .. } => usize::from(*len),
            Repr::Long(b) => b.len(),
        }
    }

    /// Whether the string is empty.
    #[inline(always)]
    pub(crate) fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The seeded hash, computed on the first call for a long string.
    #[inline]
    pub(crate) fn hash(&self) -> u32 {
        if !self.hashed.get() {
            self.hash.set(hash_bytes(self.as_bytes(), self.hash.get()));
            self.hashed.set(true);
        }
        self.hash.get()
    }

    /// Whether the string is short (interned) or long.
    #[inline(always)]
    pub(crate) fn kind(&self) -> StringKind {
        match self.repr {
            Repr::Short { .. } => StringKind::Short,
            Repr::Long(_) => StringKind::Long,
        }
    }
}

impl Trace for LuaString {
    /// Strings refer to no other objects.
    fn trace(&self, _tracer: &mut Tracer) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_strings_hash_lazily_to_the_same_value() {
        let bytes = [b'x'; MAX_SHORT_LEN + 10];
        let lazy = LuaString::new_long(&bytes, 0xabcd);
        assert!(!lazy.hashed.get());
        assert_eq!(lazy.kind(), StringKind::Long);
        let eager = LuaString::new(&bytes, hash_bytes(&bytes, 0xabcd));
        assert_eq!(lazy.hash(), eager.hash());
        assert!(lazy.hashed.get());
        // Cached: a second call gives the same value.
        assert_eq!(lazy.hash(), eager.hash());
    }

    #[test]
    fn hash_matches_the_reference_algorithm() {
        // h = 0 ^ 1 = 1; h ^= (1 << 5) + (1 >> 2) + 'a' = 129; h = 128
        assert_eq!(hash_bytes(b"a", 0), 128);
        // Empty string: only the seed and the length.
        assert_eq!(hash_bytes(b"", 0x1234), 0x1234);
        // Bytes are mixed from the end: "ab" and "ba" differ.
        assert_ne!(hash_bytes(b"ab", 7), hash_bytes(b"ba", 7));
        // No overflow panic on long input.
        let long = [0xffu8; 1000];
        let _ = hash_bytes(&long, u32::MAX);
    }

    #[test]
    fn hash_depends_on_the_seed() {
        assert_ne!(hash_bytes(b"hello", 1), hash_bytes(b"hello", 2));
        assert_eq!(hash_bytes(b"hello", 1), hash_bytes(b"hello", 1));
    }

    #[test]
    fn kind_follows_the_length() {
        let short = [b'x'; MAX_SHORT_LEN];
        let long = [b'x'; MAX_SHORT_LEN + 1];
        assert_eq!(LuaString::new(&short, 0).kind(), StringKind::Short);
        assert_eq!(LuaString::new(&long, 0).kind(), StringKind::Long);
        assert_eq!(LuaString::new(b"", 0).kind(), StringKind::Short);
    }

    #[test]
    fn arbitrary_bytes() {
        let s = LuaString::new(b"a\0b\xff\xfe", 9);
        assert_eq!(s.as_bytes(), b"a\0b\xff\xfe");
        assert_eq!(s.len(), 5);
        assert!(!s.is_empty());
        assert_eq!(s.hash(), 9);
        assert!(LuaString::new(b"", 0).is_empty());
    }
}
