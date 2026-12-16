//! Lua 5.5.1's parallel array payloads and tag bytes (`getArrVal`, `getArrTag`).
//! The allocation has exactly nine bytes per slot. The boxed slice metadata
//! holds the slot count, so neither the count nor a second pointer enlarges
//! a table. Only this module interprets the bytes as cells followed by tags.

use alloc::{boxed::Box, vec, vec::Vec};
use core::ops::Range;
use zerocopy::{FromBytes, IntoBytes, TryFromBytes};

#[cfg(feature = "lib-table")]
use super::KEY_FLOAT;
use super::{KEY_INT, KEY_NIL, KEY_STR, Table, TableError, pack_key};
#[cfg(feature = "lib-table")]
use crate::heap::{Arena, Gc, StaleHandle};
#[cfg(feature = "lib-table")]
use crate::number::{Number, num_lt};
#[cfg(feature = "lib-table")]
use crate::value::LuaString;
use crate::value::Value;

type Cell = [u8; 8];
pub(super) const SLOT_BYTES: usize = 9;

#[derive(Debug, Default)]
pub(super) struct Array(Box<[[u8; SLOT_BYTES]]>);

impl Array {
    pub(super) fn new(n: usize) -> Self {
        Self(vec![[0; SLOT_BYTES]; n].into_boxed_slice())
    }

    pub(super) fn try_new(n: usize) -> Result<Self, TableError> {
        let mut slots = Vec::new();
        slots
            .try_reserve_exact(n)
            .map_err(|_| TableError::NoMemory)?;
        slots.resize(n, [0; SLOT_BYTES]);
        Ok(Self(slots.into_boxed_slice()))
    }

    #[inline(always)]
    pub(super) fn len(&self) -> usize {
        self.0.len()
    }

    #[inline(always)]
    pub(super) fn view(&self) -> ArrayView<'_> {
        let n = self.len();
        assert!(n <= isize::MAX as usize / SLOT_BYTES);
        let (cells, tags) = self.0.as_flattened().split_at(n * 8);
        ArrayView {
            cells: <[Cell]>::ref_from_bytes(cells).expect("whole cells"),
            tags,
        }
    }

    #[inline(always)]
    fn view_mut(&mut self) -> ArrayViewMut<'_> {
        let n = self.len();
        assert!(n <= isize::MAX as usize / SLOT_BYTES);
        let (cells, tags) = self.0.as_flattened_mut().split_at_mut(n * 8);
        ArrayViewMut {
            cells: <[Cell]>::mut_from_bytes(cells).expect("whole cells"),
            tags,
        }
    }

    /// The pool holds arrays of one to eight slots. Their entire tag
    /// suffix fits in the final nine bytes. Clear it with a fixed-size
    /// store; payload bytes of nil slots are immaterial.
    pub(super) fn clear_for_pool(&mut self) {
        debug_assert!((1..=8).contains(&self.len()));
        *self.0.last_mut().expect("nonempty pooled array") = [0; SLOT_BYTES];
    }

    /// Grow large arrays with realloc (`resizearray`). Cells keep their
    /// offsets. Only the old tags move, and the zero extension supplies the
    /// new nil tags. A failed reservation leaves the table unchanged.
    pub(super) fn grow(&mut self, n: usize) -> Result<(), TableError> {
        let old = self.len();
        let mut slots = core::mem::take(&mut self.0).into_vec();
        if slots.try_reserve_exact(n - old).is_err() {
            self.0 = slots.into_boxed_slice();
            return Err(TableError::NoMemory);
        }
        slots.resize(n, [0; SLOT_BYTES]);
        slots
            .as_flattened_mut()
            .copy_within(old * 8..old * SLOT_BYTES, n * 8);
        self.0 = slots.into_boxed_slice();
        Ok(())
    }

    pub(super) fn copy_prefix(&mut self, from: &Self) {
        let n = self.len().min(from.len());
        let src = from.view();
        let dst = self.view_mut();
        dst.cells[..n].copy_from_slice(&src.cells[..n]);
        dst.tags[..n].copy_from_slice(&src.tags[..n]);
    }

    #[inline(always)]
    pub(super) fn slot_mut(&mut self, i: usize) -> Option<SlotMut<'_>> {
        let view = self.view_mut();
        Some(SlotMut {
            tag: view.tags.get_mut(i)?,
            cell: &mut view.cells[i],
        })
    }
}

/// The tag and payload occupy the two words of the native `repr(u64)`
/// register value. The checked conversion validates discriminants, booleans
/// and nonzero handles. Handle generations are checked by the arena on use.
#[inline(always)]
fn read_slot(tag: u8, cell: Cell) -> Value {
    if tag == KEY_INT {
        return Value::Integer(i64::from_ne_bytes(cell));
    }
    // The Boolean field starts at byte zero of its payload on both endians.
    #[cfg(target_endian = "big")]
    let cell = if tag == super::KEY_BOOL {
        [cell[7], 0, 0, 0, 0, 0, 0, 0]
    } else {
        cell
    };
    let words = [u64::from(tag), u64::from_ne_bytes(cell)];
    Value::try_read_from_bytes(words.as_bytes()).unwrap_or(Value::Nil)
}

/// A read-only view of consecutive slots. Both slices always have equal length.
#[derive(Clone, Copy)]
pub(crate) struct ArrayView<'a> {
    tags: &'a [u8],
    cells: &'a [Cell],
}

impl<'a> ArrayView<'a> {
    #[cfg(all(feature = "jit", not(feature = "opcode-stats")))]
    #[inline(always)]
    pub(crate) fn len(self) -> usize {
        self.tags.len()
    }

    #[inline(always)]
    pub(crate) fn get(self, i: usize) -> Option<Value> {
        let tag = *self.tags.get(i)?;
        Some(read_slot(tag, self.cells[i]))
    }

    #[cfg(all(feature = "jit", not(feature = "opcode-stats")))]
    #[inline(always)]
    pub(crate) fn at(self, i: usize) -> Value {
        read_slot(self.tags[i], self.cells[i])
    }

    #[inline(always)]
    pub(super) fn tags(self) -> &'a [u8] {
        self.tags
    }

    #[inline(always)]
    pub(crate) fn range(self, range: Range<usize>) -> Self {
        Self {
            tags: &self.tags[range.clone()],
            cells: &self.cells[range],
        }
    }

    #[inline(always)]
    pub(crate) fn iter(self) -> impl DoubleEndedIterator<Item = Value> + ExactSizeIterator + 'a {
        self.tags
            .iter()
            .zip(self.cells)
            .map(|(&tag, &cell)| read_slot(tag, cell))
    }

    /// Scan tags before loading any payload (`traversestrongtable`).
    pub(crate) fn collectables(self) -> impl Iterator<Item = Value> + 'a {
        self.tags
            .iter()
            .enumerate()
            .filter(|&(_, &tag)| tag >= KEY_STR)
            .map(move |(i, &tag)| read_slot(tag, self.cells[i]))
    }

    #[cfg(all(feature = "jit", not(feature = "opcode-stats")))]
    #[inline(always)]
    pub(crate) fn chunks(self, n: usize) -> impl Iterator<Item = Self> + 'a {
        self.tags
            .chunks(n)
            .zip(self.cells.chunks(n))
            .map(|(tags, cells)| Self { tags, cells })
    }
}

pub(crate) struct ArrayViewMut<'a> {
    tags: &'a mut [u8],
    cells: &'a mut [Cell],
}

impl ArrayViewMut<'_> {
    #[cfg(all(feature = "jit", not(feature = "opcode-stats")))]
    #[inline(always)]
    pub(crate) fn fill(&mut self, value: Value) {
        let (tag, bits) = pack_key(value);
        self.tags.fill(tag);
        self.cells.fill(bits.to_ne_bytes());
    }

    #[inline(always)]
    pub(crate) fn range_mut(&mut self, range: Range<usize>) -> ArrayViewMut<'_> {
        ArrayViewMut {
            tags: &mut self.tags[range.clone()],
            cells: &mut self.cells[range],
        }
    }

    #[inline(always)]
    pub(crate) fn iter_mut(
        &mut self,
    ) -> impl DoubleEndedIterator<Item = SlotMut<'_>> + ExactSizeIterator {
        self.tags
            .iter_mut()
            .zip(self.cells.iter_mut())
            .map(|(tag, cell)| SlotMut { tag, cell })
    }
}

pub(crate) struct SlotMut<'a> {
    tag: &'a mut u8,
    cell: &'a mut Cell,
}

impl SlotMut<'_> {
    #[inline(always)]
    pub(crate) fn get(&self) -> Value {
        read_slot(*self.tag, *self.cell)
    }

    #[inline(always)]
    pub(super) fn is_nil(&self) -> bool {
        *self.tag == KEY_NIL
    }

    #[inline(always)]
    pub(crate) fn set(&mut self, value: Value) {
        let (tag, bits) = pack_key(value);
        *self.tag = tag;
        *self.cell = bits.to_ne_bytes();
    }
}

/// Tags tested per block by the run scans: one 16-byte vector compare.
#[cfg(all(feature = "jit", not(feature = "opcode-stats")))]
const SCAN_BLOCK: usize = 16;

/// Length of the leading run of tags that satisfy `ok`. Whole blocks of
/// [`SCAN_BLOCK`] tags are tested without early exits, so the compiler turns
/// each block into one vector compare; the run's last block is then scanned
/// tag by tag.
#[cfg(all(feature = "jit", not(feature = "opcode-stats")))]
#[inline(always)]
fn tag_run(tags: &[u8], ok: impl Fn(u8) -> bool) -> usize {
    let mut n = 0;
    for block in tags.chunks_exact(SCAN_BLOCK) {
        if !block.iter().fold(true, |all, &t| all & ok(t)) {
            break;
        }
        n += SCAN_BLOCK;
    }
    n + tags[n..].iter().take_while(|&&t| ok(t)).count()
}

/// Length of the trailing run of tags that satisfy `ok` (see [`tag_run`]).
#[cfg(all(feature = "jit", not(feature = "opcode-stats")))]
#[inline(always)]
fn tag_run_rev(tags: &[u8], ok: impl Fn(u8) -> bool) -> usize {
    let mut n = 0;
    for block in tags.rchunks_exact(SCAN_BLOCK) {
        if !block.iter().fold(true, |all, &t| all & ok(t)) {
            break;
        }
        n += SCAN_BLOCK;
    }
    let rest = &tags[..tags.len() - n];
    n + rest.iter().rev().take_while(|&&t| ok(t)).count()
}

/// Wrapping sum of integer cells. `(Z / 2^64 Z, wrapping_add)` is an abelian
/// group, so the vectorized order gives the same bits as a sequential sum.
#[cfg(all(feature = "jit", not(feature = "opcode-stats")))]
#[inline(always)]
fn sum_int_cells(cells: &[Cell]) -> i64 {
    cells
        .iter()
        .fold(0i64, |s, c| s.wrapping_add(i64::from_ne_bytes(*c)))
}

/// The payloads of consecutive slots that are all integers (`ttisinteger` on
/// `getArrTag`). Found by scanning only the tag bytes; reading it touches
/// only the 8-byte cells.
#[cfg(all(feature = "jit", not(feature = "opcode-stats")))]
#[derive(Clone, Copy)]
pub(crate) struct IntRun<'a> {
    cells: &'a [Cell],
}

#[cfg(all(feature = "jit", not(feature = "opcode-stats")))]
impl IntRun<'_> {
    #[inline(always)]
    pub(crate) fn len(self) -> usize {
        self.cells.len()
    }

    #[inline(always)]
    pub(crate) fn first(self) -> Option<i64> {
        self.cells.first().map(|&c| i64::from_ne_bytes(c))
    }

    #[inline(always)]
    pub(crate) fn last(self) -> Option<i64> {
        self.cells.last().map(|&c| i64::from_ne_bytes(c))
    }

    /// Wrapping sum of the run.
    #[inline(always)]
    pub(crate) fn sum(self) -> i64 {
        sum_int_cells(self.cells)
    }
}

/// Consecutive slots that are each nil or an integer, as `next` visits them.
/// Nil slots contribute nothing to the sums, whatever their stale payload.
#[cfg(all(feature = "jit", not(feature = "opcode-stats")))]
#[derive(Clone, Copy)]
pub(crate) struct IntOrNilRun<'a> {
    tags: &'a [u8],
    cells: &'a [Cell],
}

#[cfg(all(feature = "jit", not(feature = "opcode-stats")))]
impl IntOrNilRun<'_> {
    #[inline(always)]
    pub(crate) fn len(self) -> usize {
        self.tags.len()
    }

    /// Wrapping sum of the integer values.
    #[inline(always)]
    pub(crate) fn sum_values(self) -> i64 {
        self.tags.iter().zip(self.cells).fold(0i64, |s, (&t, c)| {
            let v = i64::from_ne_bytes(*c);
            s.wrapping_add(if t == KEY_INT { v } else { 0 })
        })
    }

    /// Wrapping sum of `first_key + i` over the integer slots `i`: the keys
    /// `next` returns for them.
    #[inline(always)]
    pub(crate) fn sum_keys(self, first_key: i64) -> i64 {
        live_key_sum(self.tags, first_key)
    }
}

/// Wrapping sum of `first_key + i` over the non-nil tags `i`.
#[cfg(all(feature = "jit", not(feature = "opcode-stats")))]
#[inline(always)]
fn live_key_sum(tags: &[u8], first_key: i64) -> i64 {
    let mut key = first_key;
    let mut sum = 0i64;
    for &t in tags {
        sum = sum.wrapping_add(if t == KEY_NIL { 0 } else { key });
        key = key.wrapping_add(1);
    }
    sum
}

/// The mutable payloads of consecutive integer slots. Updates rewrite only
/// the cells; the tags stay `KEY_INT`.
#[cfg(all(feature = "jit", not(feature = "opcode-stats")))]
pub(crate) struct IntRunMut<'a> {
    cells: &'a mut [Cell],
}

#[cfg(all(feature = "jit", not(feature = "opcode-stats")))]
impl IntRunMut<'_> {
    #[inline(always)]
    pub(crate) fn len(&self) -> usize {
        self.cells.len()
    }

    #[inline(always)]
    pub(crate) fn get(&self, i: usize) -> i64 {
        i64::from_ne_bytes(self.cells[i])
    }

    /// Replaces every integer `x` of the run with `f(x)`.
    #[inline(always)]
    pub(crate) fn map(&mut self, f: impl Fn(i64) -> i64) {
        for c in self.cells.iter_mut() {
            *c = f(i64::from_ne_bytes(*c)).to_ne_bytes();
        }
    }
}

#[cfg(all(feature = "jit", not(feature = "opcode-stats")))]
impl<'a> ArrayView<'a> {
    /// The leading integer run.
    #[inline(always)]
    pub(crate) fn int_prefix(self) -> IntRun<'a> {
        let n = tag_run(self.tags, |t| t == KEY_INT);
        IntRun {
            cells: &self.cells[..n],
        }
    }

    /// The trailing integer run.
    #[inline(always)]
    pub(crate) fn int_suffix(self) -> IntRun<'a> {
        let n = tag_run_rev(self.tags, |t| t == KEY_INT);
        IntRun {
            cells: &self.cells[self.cells.len() - n..],
        }
    }

    /// Length of the leading run of non-nil slots (`ipairs`' traversal).
    #[inline(always)]
    pub(crate) fn non_nil_prefix(self) -> usize {
        tag_run(self.tags, |t| t != KEY_NIL)
    }

    /// The leading run of slots that are nil or integers.
    #[inline(always)]
    pub(crate) fn int_or_nil_prefix(self) -> IntOrNilRun<'a> {
        let n = tag_run(self.tags, |t| t == KEY_NIL || t == KEY_INT);
        IntOrNilRun {
            tags: &self.tags[..n],
            cells: &self.cells[..n],
        }
    }

    /// Wrapping sum of `first_key + i` over the non-nil slots `i`.
    #[inline(always)]
    pub(crate) fn live_key_sum(self, first_key: i64) -> i64 {
        live_key_sum(self.tags, first_key)
    }
}

#[cfg(all(feature = "jit", not(feature = "opcode-stats")))]
impl ArrayViewMut<'_> {
    /// The leading integer run.
    #[inline(always)]
    pub(crate) fn int_prefix_mut(&mut self) -> IntRunMut<'_> {
        let n = tag_run(self.tags, |t| t == KEY_INT);
        IntRunMut {
            cells: &mut self.cells[..n],
        }
    }

    /// The trailing integer run.
    #[inline(always)]
    pub(crate) fn int_suffix_mut(&mut self) -> IntRunMut<'_> {
        let n = tag_run_rev(self.tags, |t| t == KEY_INT);
        let len = self.cells.len();
        IntRunMut {
            cells: &mut self.cells[len - n..],
        }
    }

    /// Stores the integers `first, first + delta, first + 2 * delta, ...`
    /// (wrapping): one fill of the tag bytes, then the cells.
    #[inline(always)]
    pub(crate) fn set_int_sequence(&mut self, first: i64, delta: i64) {
        self.tags.fill(KEY_INT);
        let mut cur = first;
        for c in self.cells.iter_mut() {
            *c = cur.to_ne_bytes();
            cur = cur.wrapping_add(delta);
        }
    }
}

impl Table {
    #[inline(always)]
    pub(crate) fn array_view(&self) -> ArrayView<'_> {
        self.array.view()
    }

    #[inline(always)]
    pub(crate) fn array_view_mut(&mut self) -> ArrayViewMut<'_> {
        self.array.view_mut()
    }

    /// Copies a non-nil array hit into the caller's register (`luaH_fastgeti`).
    #[cfg(any(
        feature = "lib-table",
        all(not(debug_assertions), not(feature = "opcode-stats"))
    ))]
    #[inline(always)]
    pub(crate) fn array_get_int_with(&self, k: i64, store: impl FnOnce(Value)) -> bool {
        let view = self.array_view();
        let i = super::int_key_index(k);
        let Some(&tag) = view.tags.get(i) else {
            return false;
        };
        if tag == KEY_NIL {
            return false;
        }
        store(read_slot(tag, view.cells[i]));
        true
    }

    /// The array case of `luaH_psetint`. The caller applies the backward barrier.
    #[inline(always)]
    pub(crate) fn array_set_int(&mut self, k: i64, value: Value) -> Option<bool> {
        let mut slot = self.array.slot_mut(super::int_key_index(k))?;
        let write = self.metatable.is_none() || !slot.is_nil();
        if write {
            slot.set(value);
        }
        Some(write)
    }

    #[cfg_attr(
        not(any(
            feature = "lib-table",
            all(feature = "jit", not(feature = "opcode-stats"))
        )),
        allow(dead_code)
    )]
    #[inline(always)]
    pub(crate) fn array_replace(&mut self, idx: usize, value: Value) -> Option<Value> {
        let mut slot = self.array.slot_mut(idx)?;
        let old = slot.get();
        slot.set(value);
        Some(old)
    }

    /// In-place fast path for `ltablib.c`'s `sort`. A homogeneous prefix
    /// needs only its cells sorted. Mixed numbers must move their tags too.
    #[cfg(feature = "lib-table")]
    pub(crate) fn sort_array_fast(
        &mut self,
        strings: &Arena<LuaString>,
        n: usize,
    ) -> Result<bool, StaleHandle> {
        if self.metatable.is_some() || n > self.array.len() {
            return Ok(false);
        }
        let mut view = self.array_view_mut();
        let mut prefix = view.range_mut(0..n);
        let tags = &prefix.tags;
        let cells = &mut prefix.cells;
        if tags.iter().all(|&t| t == KEY_INT) {
            if let Ok(integers) = <[i64]>::mut_from_bytes(cells.as_mut_bytes()) {
                integers.sort_unstable();
            } else {
                cells.sort_unstable_by_key(|&c| i64::from_ne_bytes(c));
            }
        } else if tags.first() == Some(&KEY_STR) {
            let handle = |cell: Cell| {
                Gc::from_raw_bits(u64::from_ne_bytes(cell)).expect("stored string handle")
            };
            for (&tag, &cell) in tags.iter().zip(cells.iter()) {
                if tag != KEY_STR {
                    return Ok(false);
                }
                if !strings.contains(handle(cell)) {
                    return Err(StaleHandle);
                }
            }
            cells.sort_unstable_by(|a, b| {
                let bytes = |c| strings.get(handle(c)).map_or(&[][..], LuaString::as_bytes);
                bytes(*a).cmp(bytes(*b))
            });
        } else {
            for (&tag, &cell) in tags.iter().zip(cells.iter()) {
                if tag != KEY_INT && (tag != KEY_FLOAT || f64::from_ne_bytes(cell).is_nan()) {
                    return Ok(false);
                }
            }
            if tags.iter().all(|&t| t == KEY_FLOAT) {
                cells.sort_unstable_by(|a, b| {
                    f64::from_ne_bytes(*a)
                        .partial_cmp(&f64::from_ne_bytes(*b))
                        .unwrap()
                });
            } else {
                prefix.sort_mixed_numbers();
            }
        }
        Ok(true)
    }
}

#[cfg(feature = "lib-table")]
impl ArrayViewMut<'_> {
    /// Heapsort keeps tag and cell permutations in sync without allocating a
    /// temporary array of Values outside the VM's memory accounting.
    fn sort_mixed_numbers(&mut self) {
        let n = self.tags.len();
        for root in (0..n / 2).rev() {
            self.sift_down(root, n);
        }
        for end in (1..n).rev() {
            self.tags.swap(0, end);
            self.cells.swap(0, end);
            self.sift_down(0, end);
        }
    }

    fn sift_down(&mut self, mut root: usize, end: usize) {
        while root < end / 2 {
            let number = |i: usize| {
                if self.tags[i] == KEY_INT {
                    Number::Int(i64::from_ne_bytes(self.cells[i]))
                } else {
                    Number::Float(f64::from_ne_bytes(self.cells[i]))
                }
            };
            let mut child = 2 * root + 1;
            if child + 1 < end && num_lt(number(child), number(child + 1)) {
                child += 1;
            }
            if !num_lt(number(root), number(child)) {
                break;
            }
            self.tags.swap(root, child);
            self.cells.swap(root, child);
            root = child;
        }
    }
}
