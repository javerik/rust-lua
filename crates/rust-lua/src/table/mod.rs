//! Lua tables (manual §2.1, §3.4.7, `next` in §6.1).
//!
//! A port of the reference design (`ltable.c`):
//!
//! - The **array part** holds the values of the keys `1..=n` in parallel
//!   tag and payload slices, where `n` is the array size (some entries may be
//!   `nil`). Code outside this module reaches it only through the views and
//!   `Table::array_*` methods of `array.rs`.
//! - The **hash part** is a power-of-two array of nodes with chained scatter
//!   and Brent's variation: every key has a *main position* computed from
//!   its hash. Colliding keys are chained through the `next` offsets of the
//!   nodes. A new key that collides with a key outside its own main position
//!   takes that position and moves the other key to a free node.
//! - When a new key finds no free node, the table is **rehashed**
//!   (`rehash`). If an integer key that could live in the array part is
//!   involved, the array size becomes the largest power of two `n` whose
//!   slots `1..=n` hold at least a third of `n` keys (`computesizes` with
//!   `arrayXhash`: an array slot costs about a third of a node); otherwise
//!   the array part keeps its size. Everything else goes to a hash part
//!   sized for the remaining keys, a quarter larger if the old one had
//!   deleted entries.
//! - The length (`#`) is searched in the array part around a hint, the
//!   last result (`luaH_getn`), and beyond it with a probe randomized by
//!   the heap's seed (`hash_search`), so a crafted table cannot report a
//!   huge length.
//!
//! Keys are normalized: floats with an integral value become integers, so
//! `t[1.0]` is `t[1]`. Assigning `nil` to a field keeps its key in the node
//! (a *dead key*), so `next` can still continue from it during a traversal.
//! Dead keys are dropped at the next rehash.
//!
//! String keys need the heap's string arena for their hash and, for long
//! strings, for comparing contents. The methods therefore take it as a
//! parameter; the `Heap::table_*` methods pass it in.

mod array;
use array::{Array, SLOT_BYTES};
#[cfg(test)]
mod tests;

#[cfg(all(feature = "jit", not(feature = "opcode-stats")))]
pub(crate) use array::{ArrayView, ArrayViewMut, SlotMut};

use alloc::boxed::Box;
use alloc::vec;
use alloc::vec::Vec;
use core::cell::Cell;
use core::fmt;

use crate::heap::{Arena, Gc, StaleHandle, Trace, Tracer};
use crate::number::{F2I, float_to_int};
use crate::value::{LuaString, StringKind, Value};

/// Bits of the largest array part (`MAXABITS`).
const MAX_ABITS: usize = 31;

/// The largest array part (`MAXASIZE`).
const MAX_ASIZE: usize = 1 << MAX_ABITS;

/// Array parts with at least this many slots grow with `realloc` (#140);
/// smaller ones are copied into a fresh block. Allocators serve small blocks
/// from per-thread caches that `realloc` bypasses (glibc's tcache holds blocks
/// up to 1,032 bytes): growing every interior table of
/// `bench/binarytrees.lua` from one slot to two with `realloc` executed 4.4%
/// more instructions. A copy of under 1 KiB costs less than that detour.
const REALLOC_MIN_SLOTS: usize = 64;

/// The largest hash part (`MAXHSIZE`, `2^MAXHBITS` nodes with `MAXHBITS =
/// MAXABITS - 1`).
#[cfg_attr(not(feature = "lib-table"), allow(dead_code))]
pub(crate) const MAX_HSIZE: usize = 1 << (MAX_ABITS - 1);

/// An error from a table operation, with the reference message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TableError {
    /// Assigning to a `nil` key.
    NilIndex,
    /// Assigning to a NaN key.
    NanIndex,
    /// `next` with a key that is not in the table.
    InvalidNextKey,
    /// A handle (the table or a string key) is stale.
    Stale,
    /// A part larger than the reference allows (`table.create`).
    #[cfg_attr(not(feature = "lib-table"), allow(dead_code))]
    Overflow,
    /// The allocator refused the memory for a part (`table.create`).
    #[cfg_attr(not(feature = "lib-table"), allow(dead_code))]
    NoMemory,
}

impl TableError {
    /// The message, as Lua 5.5 reports it (without position information).
    pub(crate) fn message(self) -> &'static str {
        match self {
            TableError::NilIndex => "table index is nil",
            TableError::NanIndex => "table index is NaN",
            TableError::InvalidNextKey => "invalid key to 'next'",
            TableError::Stale => "stale handle: the object has been freed",
            TableError::Overflow => "table overflow",
            TableError::NoMemory => "not enough memory",
        }
    }
}

impl fmt::Display for TableError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.message())
    }
}

impl core::error::Error for TableError {}

impl From<StaleHandle> for TableError {
    fn from(_: StaleHandle) -> Self {
        TableError::Stale
    }
}

const KEY_NIL: u8 = 0;
const KEY_BOOL: u8 = 1;
const KEY_INT: u8 = 2;
const KEY_FLOAT: u8 = 3;
const KEY_LIGHT_UD: u8 = 4;
const KEY_STR: u8 = 5;
const KEY_TABLE: u8 = 6;
const KEY_LUA_FN: u8 = 7;
const KEY_RUST_FN: u8 = 8;
const KEY_UD: u8 = 9;
const KEY_THREAD: u8 = 10;

/// Pack an array value or hash key. Extract the tag separately so the
/// full-width payloads can share one load.
#[inline(always)]
fn pack_key(value: Value) -> (u8, u64) {
    let tag = match value {
        Value::Nil => KEY_NIL,
        Value::Boolean(_) => KEY_BOOL,
        Value::Integer(_) => KEY_INT,
        Value::Float(_) => KEY_FLOAT,
        Value::LightUserdata(_) => KEY_LIGHT_UD,
        Value::String(_) => KEY_STR,
        Value::Table(_) => KEY_TABLE,
        Value::LuaFunction(_) => KEY_LUA_FN,
        Value::RustFunction(_) => KEY_RUST_FN,
        Value::Userdata(_) => KEY_UD,
        Value::Thread(_) => KEY_THREAD,
    };
    let bits = match value {
        Value::Nil => 0,
        Value::Boolean(b) => u64::from(b),
        Value::Integer(i) => i as u64,
        Value::Float(f) => f.to_bits(),
        Value::LightUserdata(p) => p,
        Value::String(h) => h.raw_bits(),
        Value::Table(h) => h.raw_bits(),
        Value::LuaFunction(h) => h.raw_bits(),
        Value::RustFunction(h) => h.raw_bits(),
        Value::Userdata(h) => h.raw_bits(),
        Value::Thread(h) => h.raw_bits(),
    };
    (tag, bits)
}

/// Unpacks a `(tag, payload)` pair back into a [`Value`].
#[inline(always)]
fn unpack_key(tag: u8, val: u64) -> Value {
    match tag {
        KEY_NIL => Value::Nil,
        KEY_BOOL => Value::Boolean(val != 0),
        KEY_INT => Value::Integer(val as i64),
        KEY_FLOAT => Value::Float(f64::from_bits(val)),
        KEY_LIGHT_UD => Value::LightUserdata(val),
        KEY_STR => Gc::from_raw_bits(val).map_or(Value::Nil, Value::String),
        KEY_TABLE => Gc::from_raw_bits(val).map_or(Value::Nil, Value::Table),
        KEY_LUA_FN => Gc::from_raw_bits(val).map_or(Value::Nil, Value::LuaFunction),
        KEY_RUST_FN => Gc::from_raw_bits(val).map_or(Value::Nil, Value::RustFunction),
        KEY_UD => Gc::from_raw_bits(val).map_or(Value::Nil, Value::Userdata),
        KEY_THREAD => Gc::from_raw_bits(val).map_or(Value::Nil, Value::Thread),
        _ => Value::Nil,
    }
}

/// A node of the hash part (32 bytes, power-of-two stride, 2 per cache line).
#[derive(Debug, Clone, Copy)]
pub(crate) struct Node {
    /// `Nil` for a free node or a dead key.
    value: Value,
    /// Packed key payload (handle bits, integer, float bits, boolean).
    key_val: u64,
    /// Offset to the next node in the collision chain, 0 at the end.
    next: i32,
    /// Packed key tag (`KEY_NIL` for a node that has never been used).
    key_tag: u8,
}

impl Node {
    #[inline(always)]
    pub(crate) fn key(self) -> Value {
        unpack_key(self.key_tag, self.key_val)
    }

    /// The stored value (`Value::Nil` for a free node or dead key).
    #[cfg(all(feature = "jit", not(feature = "opcode-stats")))]
    #[inline(always)]
    pub(crate) fn value(self) -> Value {
        self.value
    }

    /// Returns the integer key payload if this node's key is an integer.
    #[cfg(all(feature = "jit", not(feature = "opcode-stats")))]
    #[inline(always)]
    pub(crate) fn int_key(self) -> Option<i64> {
        (self.key_tag == KEY_INT).then_some(self.key_val as i64)
    }

    #[inline(always)]
    fn set_key(&mut self, key: Value) {
        let (tag, val) = pack_key(key);
        self.key_tag = tag;
        self.key_val = val;
    }

    #[inline(always)]
    fn key_is_nil(self) -> bool {
        self.key_tag == KEY_NIL
    }
}

const FREE_NODE: Node = Node {
    value: Value::Nil,
    key_val: 0,
    next: 0,
    key_tag: KEY_NIL,
};

/// A small free-list pool of array and hash buffers recycled when dead tables
/// are swept, avoiding repeated `malloc`/`free` churn for short-lived tables.
#[derive(Debug, Default)]
pub(crate) struct TablePool {
    /// Pooled array parts for lengths `1..=8` (`arrays[len - 1]`).
    arrays: [Vec<Array>; 8],
    /// Pooled hash parts for power-of-two lengths `1, 2, 4, 8`.
    nodes: [Vec<Box<[Node]>>; 4],
}

impl TablePool {
    const MAX_PER_BUCKET: usize = 256;

    /// Returns any small buffers of `table` to the pool before `table` is dropped.
    #[inline]
    pub(crate) fn recycle(&mut self, table: &mut Table) {
        let alen = table.array.len();
        if (1..=8).contains(&alen) {
            let bucket = &mut self.arrays[alen - 1];
            if bucket.len() < Self::MAX_PER_BUCKET {
                let mut buf = core::mem::take(&mut table.array);
                buf.clear_for_pool();
                bucket.push(buf);
            }
        }
        let nlen = table.nodes.len();
        if matches!(nlen, 1 | 2 | 4 | 8) {
            let bucket = &mut self.nodes[nlen.trailing_zeros() as usize];
            if bucket.len() < Self::MAX_PER_BUCKET {
                let mut buf = core::mem::take(&mut table.nodes);
                buf.fill(FREE_NODE);
                bucket.push(buf);
            }
        }
    }

    /// Reuse small buffers when the last SETLIST in a constructor expands
    /// its array. Hash entries, when present, require the normal resize path.
    pub(crate) fn grow_list_array(
        &mut self,
        table: &mut Table,
        n: usize,
        budget: Option<usize>,
    ) -> Result<bool, TableError> {
        let old = table.array.len();
        if n > 8 || !table.nodes.is_empty() {
            return Ok(false);
        }
        if budget.is_some_and(|b| (n - old) * SLOT_BYTES > b) {
            return Err(TableError::NoMemory);
        }
        let mut array = match self.arrays[n - 1].pop() {
            Some(array) => array,
            None => Array::try_new(n)?,
        };
        array.copy_prefix(&table.array);
        let mut previous = core::mem::replace(&mut table.array, array);
        if old > 0 && self.arrays[old - 1].len() < Self::MAX_PER_BUCKET {
            previous.clear_for_pool();
            self.arrays[old - 1].push(previous);
        }
        table.len_hint.set((n / 2) as u32);
        Ok(true)
    }

    /// Allocates a table using pooled buffers when available.
    #[inline]
    pub(crate) fn alloc_table(&mut self, narray: usize, nhash: usize) -> Table {
        let narray = narray.min(MAX_ASIZE);
        let array = if (1..=8).contains(&narray) {
            self.arrays[narray - 1]
                .pop()
                .unwrap_or_else(|| Array::new(narray))
        } else {
            Array::new(narray)
        };
        let nnodes = node_count(nhash);
        let nodes = if matches!(nnodes, 1 | 2 | 4 | 8) {
            self.nodes[nnodes.trailing_zeros() as usize]
                .pop()
                .unwrap_or_else(|| vec![FREE_NODE; nnodes].into_boxed_slice())
        } else if nnodes == 0 {
            Box::new([])
        } else {
            vec![FREE_NODE; nnodes].into_boxed_slice()
        };
        Table {
            last_free: nodes.len() as u32,
            array,
            nodes,
            metatable: None,
            len_hint: Cell::new((narray / 2) as u32),
            flags: Cell::new(0),
        }
    }

    /// Releases all pooled buffers (on full or emergency GC).
    pub(crate) fn clear(&mut self) {
        for b in &mut self.arrays {
            b.clear();
        }
        for b in &mut self.nodes {
            b.clear();
        }
    }
}

/// A Lua table (56 bytes, so `Slot<Table>` is exactly 64 bytes = 1 cache line).
#[derive(Debug, Default)]
pub(crate) struct Table {
    array: Array,
    /// Empty (no hash part) or a power-of-two number of nodes.
    nodes: Box<[Node]>,
    metatable: Option<Gc<Table>>,
    /// Free nodes are searched below this index (`lastfree`).
    last_free: u32,
    /// The last border found in the array part (`lenhint`), where the next
    /// `#` starts searching. Meaningful only with an array part.
    len_hint: Cell<u32>,
    /// Cache of absent fast metamethods (`Table::flags`, `TM_INDEX..=TM_EQ`
    /// in `ltm.h`): bit `1 << tm` is set when `self` has been probed as a
    /// metatable for `tm` and had no such field. Cleared whenever a hash-part
    /// entry is written (`invalidateTMcache`).
    flags: Cell<u8>,
}

/// Turns a float key with an integral value into an integer key.
#[inline]
fn normalize(key: Value) -> Value {
    match key {
        Value::Float(f) => match float_to_int(f, F2I::Exact) {
            Some(i) => Value::Integer(i),
            None => key,
        },
        _ => key,
    }
}

/// The hash of an integer key (`hashint`).
#[inline]
fn int_hash(i: i64) -> u32 {
    let u = i as u64;
    if u <= i32::MAX as u64 {
        u as u32
    } else {
        (u ^ (u >> 32)) as u32
    }
}

/// The hash of a handle key (`hashpointer`), salted by the object kind.
#[inline]
fn handle_hash<T>(h: Gc<T>, kind: u32) -> u32 {
    h.index() ^ h.generation().rotate_left(16) ^ kind.rotate_left(28)
}

/// The hash of a normalized key that is neither `nil` nor NaN.
fn hash_key(strings: &Arena<LuaString>, key: Value) -> Result<u32, StaleHandle> {
    Ok(match key {
        Value::Nil => 0,
        Value::Boolean(b) => u32::from(b),
        Value::Integer(i) => int_hash(i),
        Value::Float(f) => {
            let bits = f.to_bits();
            (bits ^ (bits >> 32)) as u32
        }
        Value::String(h) => strings.get(h)?.hash(),
        Value::Table(h) => handle_hash(h, 1),
        Value::LuaFunction(h) => handle_hash(h, 2),
        Value::RustFunction(h) => handle_hash(h, 3),
        Value::Userdata(h) => handle_hash(h, 4),
        Value::Thread(h) => handle_hash(h, 5),
        Value::LightUserdata(p) => (p ^ (p >> 32)) as u32 ^ 6u32.rotate_left(28),
    })
}

/// Whether two normalized keys are the same key. Long strings compare by
/// content; a stale string handle equals no other handle.
fn keys_equal(strings: &Arena<LuaString>, a: Value, b: Value) -> bool {
    match (a, b) {
        (Value::Boolean(x), Value::Boolean(y)) => x == y,
        (Value::Integer(x), Value::Integer(y)) => x == y,
        (Value::Float(x), Value::Float(y)) => x == y,
        (Value::String(x), Value::String(y)) => {
            x == y
                || match (strings.get(x), strings.get(y)) {
                    (Ok(sx), Ok(sy)) => {
                        sx.kind() == StringKind::Long
                            && sy.kind() == StringKind::Long
                            && sx.as_bytes() == sy.as_bytes()
                    }
                    _ => false,
                }
        }
        (Value::Table(x), Value::Table(y)) => x == y,
        (Value::LuaFunction(x), Value::LuaFunction(y)) => x == y,
        (Value::RustFunction(x), Value::RustFunction(y)) => x == y,
        (Value::Userdata(x), Value::Userdata(y)) => x == y,
        (Value::Thread(x), Value::Thread(y)) => x == y,
        (Value::LightUserdata(x), Value::LightUserdata(y)) => x == y,
        _ => false,
    }
}

/// `ceil(log2(x))` for `x >= 1` (`luaO_ceillog2`).
fn ceil_log2(x: usize) -> usize {
    debug_assert!(x >= 1);
    (usize::BITS - (x - 1).leading_zeros()) as usize
}

/// The number of nodes for a hash part that holds `n` keys.
fn node_count(n: usize) -> usize {
    if n == 0 { 0 } else { n.next_power_of_two() }
}

/// Fallible [`node_count`]: `None` if rounding up to a power of two overflows `usize`.
fn try_node_count(n: usize) -> Option<usize> {
    if n == 0 {
        Some(0)
    } else {
        n.checked_next_power_of_two()
    }
}

/// The key counts of a table for a rehash (`Counters`).
struct Counters {
    /// The number of keys, including the one being inserted.
    total: usize,
    /// The number of keys that are array indices (`1..=MAXASIZE`).
    na: usize,
    /// Whether the hash part has deleted entries.
    deleted: bool,
    /// `nums[i]` is the number of array indices `k` with
    /// `2^(i-1) < k <= 2^i`.
    nums: [usize; MAX_ABITS + 1],
}

impl Counters {
    /// Counts `key` if it is an array index (`countint`).
    fn count_int(&mut self, key: i64) {
        if let Ok(k) = usize::try_from(key) {
            if (1..=MAX_ASIZE).contains(&k) {
                self.nums[ceil_log2(k)] += 1;
                self.na += 1;
            }
        }
    }
}

/// Whether `na` array slots are worth it instead of `nh` hash nodes
/// (`arrayXhash`): a node takes about three times the memory of a slot.
fn array_x_hash(na: usize, nh: usize) -> bool {
    na <= nh.saturating_mul(3)
}

/// The optimal array size (`computesizes`): the largest power of two `n`
/// whose slots `1..=n` hold at least a third of `n` keys, growing only on
/// slices that have keys. `ct.na` becomes the number of keys that go to
/// the array part.
fn compute_sizes(ct: &mut Counters) -> usize {
    let mut a = 0;
    let mut na = 0;
    let mut optimal = 0;
    for (i, &nums) in ct.nums.iter().enumerate() {
        let two_to_i = 1usize << i;
        if !array_x_hash(two_to_i, ct.na) {
            break;
        }
        a += nums;
        if nums > 0 && array_x_hash(two_to_i, a) {
            optimal = two_to_i;
            na = a;
        }
    }
    ct.na = na;
    optimal
}

/// The array slot of the integer key `k`, for a bounds-checked lookup: keys
/// outside the `usize` range (and keys below 1) map to an index no array has,
/// so a 32-bit target cannot truncate them onto a valid slot.
#[inline(always)]
pub(crate) fn int_key_index(k: i64) -> usize {
    usize::try_from((k as u64).wrapping_sub(1)).unwrap_or(usize::MAX)
}

impl Table {
    /// An empty table.
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// An empty table with room for `narray` array entries and `nhash` other
    /// keys (`lua_createtable`, `table.create`).
    pub(crate) fn with_capacity(narray: usize, nhash: usize) -> Self {
        let nodes = vec![FREE_NODE; node_count(nhash)].into_boxed_slice();
        let narray = narray.min(MAX_ASIZE);
        Table {
            last_free: nodes.len() as u32,
            array: Array::new(narray),
            nodes,
            metatable: None,
            // `luaH_resize` sets the initial hint.
            len_hint: Cell::new((narray / 2) as u32),
            flags: Cell::new(0),
        }
    }

    /// A table with room for `narray` array elements and `nhash` other
    /// fields (`luaH_resize` from `lua_createtable`), for sizes that come
    /// from Lua code (`table.create`): a hash part beyond `MAXHSIZE`
    /// (2^30 nodes) is [`TableError::Overflow`], and memory the allocator
    /// refuses is [`TableError::NoMemory`] instead of an abort.
    #[cfg_attr(not(feature = "lib-table"), allow(dead_code))]
    pub(crate) fn try_with_capacity(narray: usize, nhash: usize) -> Result<Self, TableError> {
        if nhash > MAX_HSIZE {
            return Err(TableError::Overflow);
        }
        let narray = narray.min(MAX_ASIZE);
        let nnodes = node_count(nhash);
        let array = Array::try_new(narray)?;
        let mut nodes = Vec::new();
        if nodes.try_reserve_exact(nnodes).is_err() {
            return Err(TableError::NoMemory);
        }
        nodes.resize(nnodes, FREE_NODE);
        let nodes = nodes.into_boxed_slice();
        Ok(Table {
            last_free: nodes.len() as u32,
            array,
            nodes,
            metatable: None,
            len_hint: Cell::new((narray / 2) as u32),
            flags: Cell::new(0),
        })
    }

    /// The size of the array part.
    #[inline]
    pub(crate) fn array_size(&self) -> usize {
        self.array.len()
    }

    /// The number of nodes in the hash part.
    // Used by tests.
    #[allow(dead_code)]
    #[inline]
    pub(crate) fn hash_size(&self) -> usize {
        self.nodes.len()
    }

    /// Bytes owned outside the table struct (for heap accounting).
    #[inline]
    pub(crate) fn heap_bytes(&self) -> usize {
        self.array.len() * SLOT_BYTES + self.nodes.len() * size_of::<Node>()
    }

    /// Allocation estimate for a short `OP_NEWTABLE` with decoded part sizes.
    #[cfg(not(feature = "opcode-stats"))]
    #[inline(always)]
    pub(crate) fn newtable_bytes(narray: usize, nnodes: usize) -> usize {
        size_of::<Table>() + narray * SLOT_BYTES + nnodes * size_of::<Node>()
    }

    /// Estimated heap bytes for an array of `narray` values and a hash part
    /// for `nhash` keys (`None` if the size overflows `usize`).
    pub(crate) fn layout_bytes(narray: usize, nhash: usize) -> Option<usize> {
        let narray = narray.min(MAX_ASIZE);
        let nnodes = try_node_count(nhash)?;
        let array_bytes = narray.checked_mul(SLOT_BYTES)?;
        let node_bytes = nnodes.checked_mul(size_of::<Node>())?;
        array_bytes.checked_add(node_bytes)
    }

    /// The metatable.
    #[inline]
    pub(crate) fn metatable(&self) -> Option<Gc<Table>> {
        self.metatable
    }

    /// Sets the metatable. It is stored only; metamethods come with the VM.
    // For `setmetatable` (#10).
    #[allow(dead_code)]
    #[inline]
    pub(crate) fn set_metatable(&mut self, metatable: Option<Gc<Table>>) {
        self.metatable = metatable;
    }

    /// The hash nodes slice in `luaH_next` traversal order, for hot-loop
    /// generic `for` kernels (`pairs`/`next`).
    #[cfg(all(feature = "jit", not(feature = "opcode-stats")))]
    #[inline(always)]
    pub(crate) fn hash_nodes(&self) -> &[Node] {
        &self.nodes
    }

    /// Updates the cached border hint.
    #[cfg(feature = "lib-table")]
    #[inline]
    pub(crate) fn set_len_hint(&self, hint: u32) {
        self.len_hint.set(hint);
    }

    /// The live entries of the hash part as `(key, value)`, in node order
    /// (dead keys and free nodes are skipped). The collector walks them in
    /// either direction (`traverseephemeron` with `inv`).
    pub(crate) fn node_entries(&self) -> impl DoubleEndedIterator<Item = (Value, Value)> {
        self.nodes
            .iter()
            .filter(|n| !n.value.is_nil())
            .map(|n| (n.key(), n.value))
    }

    /// Removes every value of the array part for which `keep` is false
    /// (`clearbyvalues`, array part).
    pub(crate) fn retain_array(&mut self, mut keep: impl FnMut(Value) -> bool) {
        for mut slot in self.array_view_mut().iter_mut() {
            if !slot.is_nil() && !keep(slot.get()) {
                slot.set(Value::Nil);
            }
        }
    }

    /// Removes every live entry of the hash part for which `keep(key,
    /// value)` is false (`clearbykeys`, `clearbyvalues`). A removed entry
    /// keeps its key as a dead key, so `next` can still continue from it;
    /// the next rehash drops it.
    pub(crate) fn retain_nodes(&mut self, mut keep: impl FnMut(Value, Value) -> bool) {
        for node in &mut self.nodes {
            if !node.value.is_nil() && !keep(node.key(), node.value) {
                node.value = Value::Nil;
            }
        }
    }

    /// The array index of the integer key `k`, if it is in the array part.
    #[inline]
    fn array_index(&self, k: i64) -> Option<usize> {
        let i = (k as u64).wrapping_sub(1);
        if i < self.array.len() as u64 {
            Some(i as usize)
        } else {
            None
        }
    }

    /// The main position of a key with this hash (`mainposition`). The hash
    /// part must not be empty.
    #[inline]
    fn main_position(&self, key: Value, hash: u32) -> usize {
        let size = self.nodes.len();
        debug_assert!(size.is_power_of_two());
        match key {
            // String hashes are well mixed: use the low bits (`hashpow2`).
            Value::String(_) | Value::Boolean(_) => hash as usize & (size - 1),
            // Others: modulo an odd number (`hashmod`).
            _ => hash as usize % ((size - 1) | 1),
        }
    }

    /// The node holding a key with this hash for which `eq` is true,
    /// including dead keys.
    #[inline]
    fn find_node(&self, key: Value, hash: u32, eq: impl Fn(Value) -> bool) -> Option<usize> {
        if self.nodes.is_empty() {
            return None;
        }
        let mut i = self.main_position(key, hash);
        loop {
            let node = self.nodes.get(i)?;
            if !node.key_is_nil() && eq(node.key()) {
                return Some(i);
            }
            if node.next == 0 {
                return None;
            }
            i = i.wrapping_add_signed(node.next as isize);
        }
    }

    /// The node holding integer key `k` in the hash part, including dead keys.
    #[inline]
    fn find_int_node(&self, k: i64, hash: u32) -> Option<usize> {
        let size = self.nodes.len();
        if size == 0 {
            return None;
        }
        let mut i = hash as usize % ((size - 1) | 1);
        let target = k as u64;
        loop {
            let node = self.nodes.get(i)?;
            if node.key_tag == KEY_INT && node.key_val == target {
                return Some(i);
            }
            if node.next == 0 {
                return None;
            }
            i = i.wrapping_add_signed(node.next as isize);
        }
    }

    /// `t[k]` for an integer key (`luaH_getint`).
    #[cfg_attr(not(debug_assertions), inline(always))]
    pub(crate) fn get_int(&self, k: i64) -> Value {
        if let Some(v) = self.array_view().get(int_key_index(k)) {
            return v;
        }
        if self.nodes.is_empty() {
            return Value::Nil;
        }
        self.get_int_hash(k)
    }

    #[cold]
    fn get_int_hash(&self, k: i64) -> Value {
        self.find_int_node(k, int_hash(k))
            .map_or(Value::Nil, |n| self.nodes[n].value)
    }

    /// Calls `store` with `t[k]` if it is not `nil` (`luaH_getint`), and
    /// returns whether it did. Like [`Table::array_get_int_with`], but it
    /// also searches the hash part, for the slow paths of the threaded
    /// handlers.
    #[cfg(all(not(debug_assertions), not(feature = "opcode-stats")))]
    #[inline(always)]
    pub(crate) fn get_int_with(&self, k: i64, store: impl FnOnce(Value)) -> bool {
        let found = match self.array_view().get(int_key_index(k)) {
            Some(v) => (!v.is_nil()).then_some(v),
            None if self.nodes.is_empty() => None,
            None => self.get_int_hash_ref(k).copied(),
        };
        match found {
            Some(v) => {
                store(v);
                true
            }
            None => false,
        }
    }

    /// The non-nil value of `k` in the hash part.
    #[cfg(all(not(debug_assertions), not(feature = "opcode-stats")))]
    #[cold]
    fn get_int_hash_ref(&self, k: i64) -> Option<&Value> {
        let n = self.find_int_node(k, int_hash(k))?;
        let v = &self.nodes[n].value;
        (!v.is_nil()).then_some(v)
    }

    /// Stores `value` into the array slot of `k` without resizing or
    /// clearing `flags`: over a non-nil entry, or into a nil slot of a table
    /// without a metatable (no `__newindex` to consult), as
    /// [`array_set_int`](Self::array_set_int) does, so appends inside the
    /// array part stay on the fast path (#152). Callers must only pass
    /// non-collectable `value` (no GC barrier needed).
    #[cfg(all(not(debug_assertions), not(feature = "opcode-stats")))]
    #[inline(always)]
    pub(crate) fn set_existing_array_nocoll(&mut self, k: i64, value: Value) -> bool {
        if let Some(mut slot) = self.array.slot_mut(int_key_index(k)) {
            if self.metatable.is_none() || !slot.is_nil() {
                slot.set(value);
                return true;
            }
        }
        false
    }

    /// Fast in-place write for a short-string key without resizing or GC
    /// barriers. When `allow_insert` is true (table is not black), also
    /// inserts into an empty main-position `KEY_NIL` slot on metatable-free
    /// tables (e.g. table constructors `{ x = x, y = y }`).
    #[cfg(all(not(debug_assertions), not(feature = "opcode-stats")))]
    #[inline(always)]
    pub(crate) fn set_fast_short_str_nobarrier(
        &mut self,
        key: Gc<LuaString>,
        hash: u32,
        value: Value,
        allow_insert: bool,
    ) -> bool {
        let nodes = &mut self.nodes[..];
        let len = nodes.len();
        if len == 0 {
            return false;
        }
        let mp = (hash as usize) & (len - 1);
        let key_bits = key.raw_bits();
        let Some(first) = nodes.get_mut(mp) else {
            return false;
        };
        if first.key_tag == KEY_STR && first.key_val == key_bits {
            if !first.value.is_nil() {
                first.value = value;
                return true;
            }
            return false;
        }
        if first.key_tag == KEY_NIL {
            if allow_insert && self.metatable.is_none() && !value.is_nil() {
                first.key_tag = KEY_STR;
                first.key_val = key_bits;
                first.value = value;
                self.flags.set(0);
                return true;
            }
            return false;
        }
        let mut next = first.next;
        let mut i = mp;
        while next != 0 {
            i = i.wrapping_add_signed(next as isize);
            let Some(node) = nodes.get_mut(i) else {
                return false;
            };
            if node.key_tag == KEY_STR && node.key_val == key_bits {
                if !node.value.is_nil() {
                    node.value = value;
                    return true;
                }
                return false;
            }
            next = node.next;
        }
        false
    }

    /// Reference to the non-nil value at short-string key `key` with
    /// precomputed `hash`.
    #[cfg(all(not(debug_assertions), not(feature = "opcode-stats")))]
    #[inline(always)]
    pub(crate) fn get_short_str_ref(&self, key: Gc<LuaString>, hash: u32) -> Option<&Value> {
        let nodes = &self.nodes[..];
        let len = nodes.len();
        if len == 0 {
            return None;
        }
        let mp = (hash as usize) & (len - 1);
        let first = nodes.get(mp)?;
        let key_bits = key.raw_bits();
        if first.key_tag == KEY_STR && first.key_val == key_bits {
            return (!first.value.is_nil()).then_some(&first.value);
        }
        let mut next = first.next;
        let mut i = mp;
        while next != 0 {
            i = i.wrapping_add_signed(next as isize);
            let node = nodes.get(i)?;
            if node.key_tag == KEY_STR && node.key_val == key_bits {
                return (!node.value.is_nil()).then_some(&node.value);
            }
            next = node.next;
        }
        None
    }

    /// `t[key]` for a short-string key with the precomputed `hash`
    /// (`luaH_getshortstr`). Short strings are interned, so the probe
    /// compares handles only and needs neither the string arena nor
    /// [`keys_equal`].
    #[cfg_attr(not(debug_assertions), inline(always))]
    pub(crate) fn get_short_str(&self, key: Gc<LuaString>, hash: u32) -> Value {
        let nodes = &self.nodes[..];
        let len = nodes.len();
        if len == 0 {
            return Value::Nil;
        }
        let mp = (hash as usize) & (len - 1);
        let Some(first) = nodes.get(mp) else {
            return Value::Nil;
        };
        let key_bits = key.raw_bits();
        if first.key_tag == KEY_STR && first.key_val == key_bits {
            return first.value;
        }
        let mut next = first.next;
        let mut i = mp;
        while next != 0 {
            i = i.wrapping_add_signed(next as isize);
            let Some(node) = nodes.get(i) else {
                return Value::Nil;
            };
            if node.key_tag == KEY_STR && node.key_val == key_bits {
                return node.value;
            }
            next = node.next;
        }
        Value::Nil
    }

    /// `self[key]` for one of the cached metamethods (`gfasttm` in `ltm.h`),
    /// where `bit` is `1 << (event as u8)` and `hash` is `key`'s hash.
    #[cfg_attr(not(debug_assertions), inline(always))]
    pub(crate) fn fast_tm(&self, key: Gc<LuaString>, hash: u32, bit: u8) -> Value {
        let flags = self.flags.get();
        if flags & bit != 0 {
            return Value::Nil;
        }
        let v = self.get_short_str(key, hash);
        if v.is_nil() {
            self.flags.set(flags | bit);
        }
        v
    }

    /// Whether `self` has already cached that the metamethod for `bit` is
    /// absent (`(t->flags & bit) != 0`).
    #[inline(always)]
    pub(crate) fn has_no_tm(&self, bit: u8) -> bool {
        self.flags.get() & bit != 0
    }

    /// Stores `value` into the integer key `k` if the table has that key with
    /// a non-nil value (`luaV_fastseti`); returns whether it did.
    #[cfg_attr(not(debug_assertions), inline(always))]
    pub(crate) fn set_int_existing(&mut self, k: i64, value: Value) -> bool {
        if let Some(mut slot) = self.array.slot_mut(int_key_index(k)) {
            if slot.is_nil() {
                return false;
            }
            slot.set(value);
            return true;
        }
        match self.find_int_node(k, int_hash(k)) {
            Some(n) if !self.nodes[n].value.is_nil() => {
                self.nodes[n].value = value;
                true
            }
            _ => false,
        }
    }

    /// Hash-part and growth fallback for `table_fast_set_int` when `k` is
    /// outside the array part.
    pub(crate) fn fast_set_int_fallback(
        &mut self,
        strings: &Arena<LuaString>,
        k: i64,
        value: Value,
        max_growth: Option<usize>,
    ) -> Result<bool, TableError> {
        let key = Value::Integer(k);
        let hash = int_hash(k);
        match self.find_int_node(k, hash) {
            Some(n) if !self.nodes[n].value.is_nil() || self.metatable.is_none() => {
                self.nodes[n].value = value;
                Ok(true)
            }
            None if self.metatable.is_none() => {
                if !value.is_nil() {
                    self.insert_absent(strings, key, hash, value, max_growth)?;
                }
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    /// Stores `value` into the short-string field `key` (with precomputed
    /// `hash`) if the table has that field with a non-nil value; returns
    /// whether it did.
    #[cfg_attr(not(debug_assertions), inline(always))]
    pub(crate) fn set_short_str_existing(
        &mut self,
        key: Gc<LuaString>,
        hash: u32,
        value: Value,
    ) -> bool {
        let len = self.nodes.len();
        if len == 0 {
            return false;
        }
        let key_bits = key.raw_bits();
        let mut i = (hash as usize) & (len - 1);
        loop {
            let node = &mut self.nodes[i];
            if node.key_tag == KEY_STR && node.key_val == key_bits {
                if node.value.is_nil() {
                    return false;
                }
                node.value = value;
                return true;
            }
            let next = node.next;
            if next == 0 {
                return false;
            }
            i = i.wrapping_add_signed(next as isize);
        }
    }

    /// Fast in-place short-string store without resizing:
    /// - returns `Some((true, true))` if inserted into an empty main position;
    /// - returns `Some((true, false))` if updated an existing node (or a nil
    ///   value when `metatable.is_none()`);
    /// - returns `Some((false, false))` if the table has a metatable and the
    ///   key is absent or nil;
    /// - returns `None` if `metatable.is_none()` and the key is absent with
    ///   an occupied main position (caller should call
    ///   [`fast_set_short_str_insert`](Self::fast_set_short_str_insert)).
    #[cfg_attr(not(debug_assertions), inline(always))]
    pub(crate) fn fast_set_short_str_in_place(
        &mut self,
        key: Gc<LuaString>,
        hash: u32,
        value: Value,
    ) -> Option<(bool, bool)> {
        let len = self.nodes.len();
        if len == 0 {
            return if self.metatable.is_none() {
                None
            } else {
                Some((false, false))
            };
        }
        let mp = (hash as usize) & (len - 1);
        let first = &mut self.nodes[mp];
        let key_bits = key.raw_bits();
        if first.key_tag == KEY_STR && first.key_val == key_bits {
            if first.value.is_nil() {
                if self.metatable.is_some() {
                    return Some((false, false));
                }
                self.flags.set(0);
            }
            first.value = value;
            return Some((true, false));
        }
        if first.key_tag == KEY_NIL {
            if self.metatable.is_none() {
                if !value.is_nil() {
                    first.key_tag = KEY_STR;
                    first.key_val = key_bits;
                    first.value = value;
                    self.flags.set(0);
                    return Some((true, true));
                }
                return Some((true, false));
            }
            return Some((false, false));
        }
        let mut next = first.next;
        let mut i = mp;
        while next != 0 {
            i = i.wrapping_add_signed(next as isize);
            let Some(node) = self.nodes.get_mut(i) else {
                break;
            };
            if node.key_tag == KEY_STR && node.key_val == key_bits {
                if node.value.is_nil() {
                    if self.metatable.is_some() {
                        return Some((false, false));
                    }
                    self.flags.set(0);
                }
                node.value = value;
                return Some((true, false));
            }
            next = node.next;
        }
        if self.metatable.is_none() {
            None
        } else {
            Some((false, false))
        }
    }

    /// Inserts an absent short-string key `key` (with `hash`) when the
    /// table has no metatable and the main position was occupied or the
    /// hash part was empty.
    pub(crate) fn fast_set_short_str_insert(
        &mut self,
        strings: &Arena<LuaString>,
        key: Gc<LuaString>,
        hash: u32,
        value: Value,
        max_growth: Option<usize>,
    ) -> Result<(), TableError> {
        self.flags.set(0);
        if !value.is_nil() {
            self.insert_absent(strings, Value::String(key), hash, value, max_growth)?;
        }
        Ok(())
    }

    /// Stores `value` into `key` for `OP_SETTABLE`: updates an existing
    /// non-nil field in place, or inserts directly when the table has no
    /// metatable (`metatable.is_none()`).
    #[inline]
    pub(crate) fn fast_set(
        &mut self,
        strings: &Arena<LuaString>,
        key: Value,
        value: Value,
        max_growth: Option<usize>,
    ) -> Result<bool, TableError> {
        let key = normalize(key);
        let (hash, slot, is_str) = match key {
            Value::Integer(k) => {
                if let Some(written) = self.array_set_int(k, value) {
                    return Ok(written);
                }
                return self.fast_set_int_fallback(strings, k, value, max_growth);
            }
            Value::Nil => return Ok(false),
            Value::Float(f) if f.is_nan() => return Ok(false),
            Value::String(h) => {
                let s = strings.get(h)?;
                let hash = s.hash();
                if s.kind() == StringKind::Short {
                    if let Some((done, _)) = self.fast_set_short_str_in_place(h, hash, value) {
                        return Ok(done);
                    }
                    self.fast_set_short_str_insert(strings, h, hash, value, max_growth)?;
                    return Ok(true);
                }
                (
                    hash,
                    self.find_node(key, hash, |n| keys_equal(strings, n, key)),
                    true,
                )
            }
            _ => {
                let hash = hash_key(strings, key)?;
                (
                    hash,
                    self.find_node(key, hash, |n| keys_equal(strings, n, key)),
                    false,
                )
            }
        };
        match slot {
            Some(n) if !self.nodes[n].value.is_nil() || self.metatable.is_none() => {
                self.nodes[n].value = value;
                if is_str {
                    self.flags.set(0);
                }
                Ok(true)
            }
            None if self.metatable.is_none() => {
                if !value.is_nil() {
                    if is_str {
                        self.flags.set(0);
                    }
                    self.insert_absent(strings, key, hash, value, max_growth)?;
                }
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    /// Stores `value` into the field `key` if the table has that field with
    /// a non-nil value, finding the slot once (the fast track of
    /// `luaV_fastset`); returns whether it did. `hash` is the key's hash if
    /// the caller knows it (a short-string constant), which saves reading
    /// it through the string arena. A `nil` field (absent or a dead key)
    /// is left to [`set`](Self::set), so `__newindex` and growth still
    /// happen. Fails only for a stale string key.
    #[inline]
    pub(crate) fn set_existing(
        &mut self,
        strings: &Arena<LuaString>,
        key: Value,
        hash: Option<u32>,
        value: Value,
    ) -> Result<bool, StaleHandle> {
        let key = normalize(key);
        let slot = match key {
            Value::Integer(k) => return Ok(self.set_int_existing(k, value)),
            Value::Nil => return Ok(false),
            Value::Float(f) if f.is_nan() => return Ok(false),
            Value::String(h) => {
                if let Some(hash) = hash {
                    return Ok(self.set_short_str_existing(h, hash, value));
                }
                let s = strings.get(h)?;
                let hash = s.hash();
                if s.kind() == StringKind::Short {
                    return Ok(self.set_short_str_existing(h, hash, value));
                }
                self.find_node(key, hash, |n| keys_equal(strings, n, key))
            }
            _ => {
                let hash = hash_key(strings, key)?;
                self.find_node(key, hash, |n| keys_equal(strings, n, key))
            }
        };
        match slot {
            Some(n) if !self.nodes[n].value.is_nil() => {
                self.nodes[n].value = value;
                self.flags.set(0);
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    /// `t[key]` without metamethods (`rawget`). A `nil` or NaN key gives
    /// `nil`. Fails only for a stale string key.
    #[inline]
    pub(crate) fn get(&self, strings: &Arena<LuaString>, key: Value) -> Result<Value, StaleHandle> {
        let key = normalize(key);
        match key {
            Value::Nil => return Ok(Value::Nil),
            Value::Integer(k) => return Ok(self.get_int(k)),
            Value::Float(f) if f.is_nan() => return Ok(Value::Nil),
            Value::String(h) => {
                let s = strings.get(h)?;
                let hash = s.hash();
                if s.kind() == StringKind::Short {
                    return Ok(self.get_short_str(h, hash));
                }
                return Ok(self
                    .find_node(key, hash, |n| keys_equal(strings, n, key))
                    .map_or(Value::Nil, |n| self.nodes[n].value));
            }
            _ => {}
        }
        let hash = hash_key(strings, key)?;
        Ok(self
            .find_node(key, hash, |n| keys_equal(strings, n, key))
            .map_or(Value::Nil, |n| self.nodes[n].value))
    }

    /// `t[key] = value` without metamethods (`rawset`). Assigning `nil`
    /// to an existing field keeps its key as a dead key; assigning `nil` to
    /// an absent key does nothing.
    #[cfg(test)]
    pub(crate) fn set(
        &mut self,
        strings: &Arena<LuaString>,
        key: Value,
        value: Value,
    ) -> Result<(), TableError> {
        self.set_with_hash(strings, key, None, value, None)
    }

    /// `t[key] = value` without metamethods (`rawset`), with an optional
    /// precomputed short-string `hash`. Assigning `nil` to an existing
    /// field keeps its key as a dead key; assigning `nil` to an absent key
    /// does nothing.
    pub(crate) fn set_with_hash(
        &mut self,
        strings: &Arena<LuaString>,
        key: Value,
        hash: Option<u32>,
        value: Value,
        max_growth: Option<usize>,
    ) -> Result<(), TableError> {
        let key = normalize(key);
        match key {
            Value::Nil => return Err(TableError::NilIndex),
            Value::Float(f) if f.is_nan() => return Err(TableError::NanIndex),
            Value::Integer(k) => {
                return self.set_int(strings, k, value, max_growth);
            }
            Value::String(h) => {
                let (hash, is_short) = match hash {
                    Some(hash) => (hash, true),
                    None => {
                        let s = strings.get(h)?;
                        (s.hash(), s.kind() == StringKind::Short)
                    }
                };
                self.flags.set(0);
                let found = if is_short {
                    self.find_node(key, hash, |n| matches!(n, Value::String(x) if x == h))
                } else {
                    self.find_node(key, hash, |n| keys_equal(strings, n, key))
                };
                if let Some(n) = found {
                    self.nodes[n].value = value;
                } else if !value.is_nil() {
                    self.insert_absent(strings, key, hash, value, max_growth)?;
                }
                return Ok(());
            }
            _ => {}
        }
        let hash = hash_key(strings, key)?;
        if let Some(n) = self.find_node(key, hash, |n| keys_equal(strings, n, key)) {
            self.nodes[n].value = value;
            return Ok(());
        }
        if !value.is_nil() {
            self.insert_absent(strings, key, hash, value, max_growth)?;
        }
        Ok(())
    }

    /// `t[k] = value` for an integer key.
    pub(crate) fn set_int(
        &mut self,
        strings: &Arena<LuaString>,
        k: i64,
        value: Value,
        max_growth: Option<usize>,
    ) -> Result<(), TableError> {
        if let Some(mut slot) = self.array.slot_mut(int_key_index(k)) {
            slot.set(value);
            return Ok(());
        }
        let key = Value::Integer(k);
        let hash = int_hash(k);
        if let Some(n) = self.find_int_node(k, hash) {
            self.nodes[n].value = value;
        } else if !value.is_nil() {
            self.insert_absent(strings, key, hash, value, max_growth)?;
        }
        Ok(())
    }

    /// Sets a contiguous batch of values into the array part (`OP_SETLIST`).
    #[inline]
    pub(crate) fn set_list(
        &mut self,
        strings: &Arena<LuaString>,
        last: usize,
        values: &[Value],
        max_growth: Option<usize>,
    ) -> Result<(), TableError> {
        let n = values.len();
        if n == 0 {
            return Ok(());
        }
        let start = last - n;
        if last <= self.array.len() {
            for (mut slot, &value) in self
                .array_view_mut()
                .range_mut(start..last)
                .iter_mut()
                .zip(values)
            {
                slot.set(value);
            }
        } else {
            for (idx, &v) in values.iter().enumerate() {
                self.set_int(strings, (start + idx + 1) as i64, v, max_growth)?;
            }
        }
        Ok(())
    }

    /// Stores a key that is not in the table (or only as a dead key in a
    /// node that is not reachable any more after a rehash).
    fn insert_absent(
        &mut self,
        strings: &Arena<LuaString>,
        key: Value,
        hash: u32,
        value: Value,
        max_growth: Option<usize>,
    ) -> Result<(), TableError> {
        if let Value::Integer(k) = key {
            if let Some(mut slot) = self.array.slot_mut(int_key_index(k)) {
                slot.set(value);
                return Ok(());
            }
        }
        if !self.insert_node(strings, key, hash, value)? {
            self.rehash(strings, key, max_growth)?;
            // The resized table has room for the key, in one of the parts.
            self.insert_absent(strings, key, hash, value, None)?;
        }
        Ok(())
    }

    /// Puts a new key into the hash part (`luaH_newkey`). Returns `false` if
    /// there is no free node.
    fn insert_node(
        &mut self,
        strings: &Arena<LuaString>,
        key: Value,
        hash: u32,
        value: Value,
    ) -> Result<bool, TableError> {
        if self.nodes.is_empty() {
            return Ok(false);
        }
        let mut mp = self.main_position(key, hash);
        // A node with a dead key at the main position is reused directly.
        if !self.nodes[mp].value.is_nil() {
            let Some(free) = self.free_position() else {
                return Ok(false);
            };
            let colliding = self.nodes[mp];
            let colliding_key = colliding.key();
            let colliding_hash = hash_key(strings, colliding_key)?;
            let other = self.main_position(colliding_key, colliding_hash);
            if other != mp {
                // The colliding node is not in its main position: move it to
                // the free node and give its place to the new key.
                let mut prev = other;
                while prev.wrapping_add_signed(self.nodes[prev].next as isize) != mp {
                    prev = prev.wrapping_add_signed(self.nodes[prev].next as isize);
                }
                self.nodes[prev].next = offset(prev, free);
                self.nodes[free] = colliding;
                if colliding.next != 0 {
                    self.nodes[free].next += offset(free, mp);
                    self.nodes[mp].next = 0;
                }
                self.nodes[mp].value = Value::Nil;
            } else {
                // The colliding node is in its main position: chain the new
                // key behind it, in the free node.
                if colliding.next != 0 {
                    let after = mp.wrapping_add_signed(colliding.next as isize);
                    self.nodes[free].next = offset(free, after);
                } else {
                    debug_assert_eq!(self.nodes[free].next, 0);
                }
                self.nodes[mp].next = offset(mp, free);
                mp = free;
            }
        }
        let node = &mut self.nodes[mp];
        node.set_key(key);
        node.value = value;
        Ok(true)
    }

    /// A node that has never been used (`getfreepos`).
    fn free_position(&mut self) -> Option<usize> {
        while self.last_free > 0 {
            self.last_free -= 1;
            let idx = self.last_free as usize;
            if self.nodes[idx].key_is_nil() {
                return Some(idx);
            }
        }
        None
    }

    /// Resizes the table for its live keys plus `extra` (`rehash`). The
    /// array part is resized only if an array index is involved, in the
    /// hash part or as `extra`.
    fn rehash(
        &mut self,
        strings: &Arena<LuaString>,
        extra: Value,
        max_growth: Option<usize>,
    ) -> Result<(), TableError> {
        let mut ct = Counters {
            total: 1, // the extra key
            na: 0,
            deleted: false,
            nums: [0; MAX_ABITS + 1],
        };
        if let Value::Integer(k) = extra {
            ct.count_int(k);
        }
        self.count_hash(&mut ct);
        let array_size = if ct.na == 0 {
            // No new keys for the array part: keep its size.
            self.array.len()
        } else {
            self.count_array(&mut ct);
            compute_sizes(&mut ct)
        };
        let mut nhash = ct.total - ct.na;
        if ct.deleted {
            // Insertion-deletion-insertion: some extra room avoids
            // repeated resizes.
            nhash += nhash >> 2;
        }
        self.resize(strings, array_size, nhash, max_growth)
    }

    /// Counts the used array slots per power-of-two slice (`numusearray`).
    fn count_array(&self, ct: &mut Counters) {
        let mut used = 0;
        let mut start = 0;
        for (lg, num) in ct.nums.iter_mut().enumerate() {
            let end = (1usize << lg).min(self.array.len());
            if start >= end {
                break;
            }
            let count = self.array_view().tags()[start..end]
                .iter()
                .filter(|&&tag| tag != KEY_NIL)
                .count();
            *num += count;
            used += count;
            start = end;
        }
        ct.total += used;
        ct.na += used;
    }

    /// Counts the live keys of the hash part and notes deleted entries
    /// (`numusehash`), from the last node to the first.
    fn count_hash(&self, ct: &mut Counters) {
        for node in self.nodes.iter().rev() {
            if node.value.is_nil() {
                // A key whose value was removed (a dead key); free nodes
                // have no key.
                if !node.key_is_nil() {
                    ct.deleted = true;
                }
            } else {
                ct.total += 1;
                if node.key_tag == KEY_INT {
                    ct.count_int(node.key_val as i64);
                }
            }
        }
    }

    /// Gives the array part `array_size` slots, keeping the hash part's
    /// size (`luaH_resizearray`, for `OP_SETLIST`).
    pub(crate) fn resize_array(
        &mut self,
        strings: &Arena<LuaString>,
        array_size: usize,
        max_growth: Option<usize>,
    ) -> Result<(), TableError> {
        self.resize(
            strings,
            array_size.min(MAX_ASIZE),
            self.nodes.len(),
            max_growth,
        )
    }

    /// Gives the table an array part of `array_size` and a hash part for
    /// `nhash` keys, moving every live entry (`luaH_resize`). Dead keys are
    /// dropped. Checks `max_growth` (if configured) and reserves the new
    /// buffers before mutating `self`, returning [`TableError::NoMemory`]
    /// without altering the table if the growth is refused.
    fn resize(
        &mut self,
        strings: &Arena<LuaString>,
        array_size: usize,
        nhash: usize,
        max_growth: Option<usize>,
    ) -> Result<(), TableError> {
        let nnodes = try_node_count(nhash).ok_or(TableError::NoMemory)?;
        if let Some(budget) = max_growth {
            let new_bytes = array_size
                .checked_mul(SLOT_BYTES)
                .and_then(|a| nnodes.checked_mul(size_of::<Node>())?.checked_add(a))
                .ok_or(TableError::NoMemory)?;
            let old_bytes = self.heap_bytes();
            if new_bytes.saturating_sub(old_bytes) > budget {
                return Err(TableError::NoMemory);
            }
        }
        let mut new_nodes = Vec::new();
        if new_nodes.try_reserve_exact(nnodes).is_err() {
            return Err(TableError::NoMemory);
        }
        let old_size = self.array.len();
        let new_array = if array_size > old_size && old_size >= REALLOC_MIN_SLOTS {
            self.array.grow(array_size)?;
            None
        } else if array_size != old_size {
            let mut array = Array::try_new(array_size)?;
            array.copy_prefix(&self.array);
            Some(array)
        } else {
            None
        };
        new_nodes.resize(nnodes, FREE_NODE);
        let old_nodes = core::mem::replace(&mut self.nodes, new_nodes.into_boxed_slice());
        self.last_free = self.nodes.len() as u32;
        if let Some(new_array) = new_array {
            let old_array = core::mem::replace(&mut self.array, new_array);
            if array_size < old_array.len() {
                for (i, value) in old_array
                    .view()
                    .range(array_size..old_array.len())
                    .iter()
                    .enumerate()
                {
                    if !value.is_nil() {
                        // `array_size + i + 1 <= MAX_ASIZE` fits in an `i64`.
                        let k = (array_size + i + 1) as i64;
                        let _ = self.insert_absent(
                            strings,
                            Value::Integer(k),
                            int_hash(k),
                            value,
                            None,
                        );
                    }
                }
            }
        }
        if array_size > 0 {
            // An initial hint for `#`.
            self.len_hint.set((array_size / 2) as u32);
        }
        for node in old_nodes.iter() {
            if !node.value.is_nil() {
                let key = node.key();
                let hash = hash_key(strings, key)?;
                let _ = self.insert_absent(strings, key, hash, node.value, None);
            }
        }
        Ok(())
    }

    /// The entry after `key` in traversal order (`luaH_next`): the array
    /// part in order, then the hash part in node order. `nil` starts the
    /// traversal; `Ok(None)` ends it. `key` is not normalized, as in the
    /// reference.
    pub(crate) fn next(
        &self,
        strings: &Arena<LuaString>,
        key: Value,
    ) -> Result<Option<(Value, Value)>, TableError> {
        let asize = self.array.len();
        let start = self.next_index(strings, key)?;
        if start < asize {
            for (i, value) in self.array_view().iter().enumerate().skip(start) {
                if !value.is_nil() {
                    // `i + 1 <= MAX_ASIZE` fits in an `i64`.
                    return Ok(Some((Value::Integer(i as i64 + 1), value)));
                }
            }
        }
        let node_start = start.saturating_sub(asize);
        Ok(self
            .nodes
            .iter()
            .skip(node_start)
            .find(|n| !n.value.is_nil())
            .map(|n| (n.key(), n.value)))
    }

    /// The traversal position after `key` (`findindex` of `luaH_next`): array
    /// slots `0..array_size()` come first, then hash nodes
    /// `array_size()..array_size() + hash_size()`. Returns
    /// [`TableError::InvalidNextKey`] if `key` is neither `nil` nor present
    /// (live or dead) in the table.
    #[cfg(all(feature = "jit", not(feature = "opcode-stats")))]
    #[inline]
    pub(crate) fn next_position(
        &self,
        strings: &Arena<LuaString>,
        key: Value,
    ) -> Result<usize, TableError> {
        self.next_index(strings, key)
    }

    /// The traversal index after `key`: array slots are numbered first, then
    /// the nodes (`findindex`). Dead keys are found as well.
    fn next_index(&self, strings: &Arena<LuaString>, key: Value) -> Result<usize, TableError> {
        match key {
            Value::Nil => return Ok(0),
            Value::Integer(k) => {
                if let Some(i) = self.array_index(k) {
                    return Ok(i + 1);
                }
            }
            _ => {}
        }
        let hash = hash_key(strings, key)?;
        match self.find_node(key, hash, |n| keys_equal(strings, n, key)) {
            Some(n) => Ok(self.array.len() + n + 1),
            None => Err(TableError::InvalidNextKey),
        }
    }

    /// Whether array slot `k` (1-based) is empty (`arraykeyisempty`).
    fn array_key_is_empty(&self, k: usize) -> bool {
        self.array_view().tags()[k - 1] == KEY_NIL
    }

    /// A border in the array part between `i` and `j`, with `t[i]` present
    /// (or `i == 0`) and `t[j]` absent (`binsearch`).
    fn bin_search(&self, mut i: usize, mut j: usize) -> usize {
        debug_assert!(i <= j);
        while j - i > 1 {
            let m = (i + j) / 2;
            if self.array_key_is_empty(m) {
                j = m;
            } else {
                i = m;
            }
        }
        i
    }

    /// Returns `hint` as a border and keeps it as the next hint
    /// (`newhint`).
    fn new_hint(&self, hint: usize) -> i64 {
        // The hint is at most the array size, below `2^31`.
        self.len_hint.set(hint as u32);
        hint as i64
    }

    /// A border of the table (`luaH_getn`, the `#` operator): an `n >= 0`
    /// with `t[n] ~= nil` (or `n == 0`) and `t[n + 1] == nil`, or
    /// `math.maxinteger` if that key is present.
    ///
    /// With an array part the search starts at the hint (the last result)
    /// and looks at its vicinity first, so `t[#t + 1] = v` and `t[#t] =
    /// nil` stay cheap; then it searches the array part. Only if the last
    /// array slot is used does the border lie in the hash part, where
    /// [`hash_search`](Self::hash_search) uses `seed` (the global seed).
    /// [`Table::len`]'s result when it needs no search (#156): the border
    /// at the length hint or one slot after it (an append since the last
    /// `#`) inside the array part, or a full array part with no hash part,
    /// or an empty table. Moves the hint as `len` would. `None` leaves the
    /// rest to `len`.
    #[cfg(any(test, all(not(debug_assertions), not(feature = "opcode-stats"))))]
    #[inline(always)]
    pub(crate) fn len_at_hint(&self) -> Option<i64> {
        let tags = self.array_view().tags();
        let asize = tags.len();
        let hint = self.len_hint.get() as usize;
        let mut limit = hint;
        // `t[hint]` (or `hint == 0`) and `t[hint + 1]` present: one step
        // forward, as `len`'s vicinity loop. With `t[hint]` absent `len`
        // searches backward, which the match below leaves to it.
        if hint < asize && tags[hint] != KEY_NIL && (hint == 0 || tags[hint - 1] != KEY_NIL) {
            limit += 1;
        }
        let border = if limit == asize {
            // Full array part (or an empty table) and no hash part.
            if !(self.nodes.is_empty() && (asize == 0 || tags[asize - 1] != KEY_NIL)) {
                return None;
            }
            asize
        } else {
            // `t[limit]` present and `t[limit + 1]` absent, `1 <= limit < asize`.
            match (tags.get(limit.wrapping_sub(1)), tags.get(limit)) {
                (Some(&present), Some(&KEY_NIL)) if present != KEY_NIL => limit,
                _ => return None,
            }
        };
        if border != hint {
            // The hint is at most the array size, below `2^31`.
            self.len_hint.set(border as u32);
        }
        Some(border as i64)
    }

    pub(crate) fn len(&self, seed: u32) -> i64 {
        const MAX_VICINITY: usize = 4;
        let asize = self.array.len();
        if asize > 0 {
            let mut limit = (self.len_hint.get() as usize).clamp(1, asize);
            if self.array_key_is_empty(limit) {
                // There is a border before `limit`: look near it first.
                for _ in 0..MAX_VICINITY {
                    if limit <= 1 {
                        break;
                    }
                    limit -= 1;
                    if !self.array_key_is_empty(limit) {
                        return self.new_hint(limit);
                    }
                }
                return self.new_hint(self.bin_search(0, limit));
            }
            // `t[limit]` is present: look for a border after it.
            for _ in 0..MAX_VICINITY {
                if limit >= asize {
                    break;
                }
                limit += 1;
                if self.array_key_is_empty(limit) {
                    return self.new_hint(limit - 1);
                }
            }
            if self.array_key_is_empty(asize) {
                return self.new_hint(self.bin_search(limit, asize));
            }
            // The last slot is used; keys in the hash part cannot be hints.
            self.len_hint.set(asize as u32);
        }
        // `asize < 2^31` fits in an `i64`.
        let asize = asize as i64;
        if self.nodes.is_empty() || self.get_int(asize + 1).is_nil() {
            asize
        } else {
            self.hash_search(asize as u64, seed)
        }
    }

    /// Whether `t[key]` is absent, for a key beyond the array part
    /// (`hashkeyisempty`).
    fn hash_key_is_empty(&self, key: u64) -> bool {
        // Callers pass keys up to `math.maxinteger`.
        self.get_int(key as i64).is_nil()
    }

    /// The border search beyond the array part (`hash_search`): `t[asize +
    /// 1]` is present. An unbound search doubles `j` until `t[j]` is
    /// absent, then a binary search finds a border between the last present
    /// and the absent index. The first step adds a random number about as
    /// wide as `asize`, and each doubling may add one, both from `seed`, so
    /// a crafted table cannot steer the probes to a huge length.
    fn hash_search(&self, asize: u64, seed: u32) -> i64 {
        const MAX: u64 = i64::MAX as u64;
        let mut i = asize + 1;
        let mut rnd = seed;
        // The width of `asize`; `asize < 2^31`, so `n <= 31`.
        let n = if asize > 0 {
            ceil_log2(asize as usize) as u32
        } else {
            0
        };
        let mask = (1u32 << n) - 1;
        let incr = u64::from(rnd & mask) + 1;
        let mut j = if incr <= MAX - i { i + incr } else { i + 1 };
        rnd >>= n;
        while !self.hash_key_is_empty(j) {
            i = j;
            // `j <= MAX / 2 - 1` in the reference.
            if j < MAX / 2 {
                j = j * 2 + u64::from(rnd & 1);
                rnd >>= 1;
            } else {
                j = MAX;
                if self.hash_key_is_empty(j) {
                    break;
                }
                // Every probe up to `math.maxinteger` is present: that is
                // a border.
                return MAX as i64;
            }
        }
        // `i < j`, `t[i]` present and `t[j]` absent.
        while j - i > 1 {
            let m = (i + j) / 2;
            if self.hash_key_is_empty(m) {
                j = m;
            } else {
                i = m;
            }
        }
        i as i64
    }
}

/// The `next` offset from node `from` to node `to`. Node counts stay far
/// below `2^31`, so the offset fits.
fn offset(from: usize, to: usize) -> i32 {
    (to as isize - from as isize) as i32
}

impl Trace for Table {
    /// Marks the metatable and every live key and value
    /// (`traversestrongtable`). Dead keys are not marked: they never keep
    /// an object alive. Weak tables are traced by the collector instead
    /// (`heap/gc/weak.rs`).
    fn trace(&self, tracer: &mut Tracer) {
        if let Some(mt) = self.metatable {
            tracer.mark(mt);
        }
        for value in self.array_view().collectables() {
            tracer.mark_value(value);
        }
        for node in &self.nodes {
            if !node.value.is_nil() {
                tracer.mark_value(node.key());
                tracer.mark_value(node.value);
            }
        }
    }
}
