use super::array::ArrayView;
use super::*;
use crate::heap::Heap;
use crate::value::LuaFunction;
use alloc::format;

fn int(v: Value) -> Option<i64> {
    match v {
        Value::Integer(i) => Some(i),
        _ => None,
    }
}

fn set(heap: &mut Heap, t: Gc<Table>, k: Value, v: Value) {
    heap.table_set(t, k, v).unwrap();
}

fn get(heap: &Heap, t: Gc<Table>, k: Value) -> Value {
    heap.table_get(t, k).unwrap()
}

fn table(heap: &Heap, t: Gc<Table>) -> &Table {
    heap.get(t).unwrap()
}

/// Every entry of a traversal with `next`.
fn entries(heap: &Heap, t: Gc<Table>) -> Vec<(Value, Value)> {
    let mut out = Vec::new();
    let mut key = Value::Nil;
    while let Some((k, v)) = heap.table_next(t, key).unwrap() {
        out.push((k, v));
        key = k;
    }
    out
}

fn is_border(heap: &Heap, t: Gc<Table>, n: i64) -> bool {
    let tbl = table(heap, t);
    (n == 0 || !tbl.get_int(n).is_nil()) && (n == i64::MAX || tbl.get_int(n + 1).is_nil())
}

#[test]
fn compact_sizes() {
    assert_eq!(core::mem::size_of::<Node>(), 32);
    assert_eq!(core::mem::size_of::<Table>(), 56);
}

#[test]
fn split_array_resizes_at_exact_byte_budget() {
    let strings = Arena::new();
    let mut t = Table::with_capacity(65, 0);
    // Odd counts exercise the unaligned tag boundary. Growing by just one
    // slot also makes the source and destination tag ranges overlap.
    for i in 1..=65 {
        t.set_int(&strings, i, Value::Integer(-i), None).unwrap();
    }
    assert_eq!(t.heap_bytes(), 65 * 9);
    assert_eq!(Table::layout_bytes(66, 0), Some(66 * 9));
    assert_eq!(
        t.resize_array(&strings, 66, Some(8)),
        Err(TableError::NoMemory)
    );
    assert_eq!(t.array_size(), 65);
    t.resize_array(&strings, 66, Some(9)).unwrap();
    assert_eq!(t.len(1), 65);
    assert!(t.get_int(66).is_nil());
    for i in 1..=65 {
        assert_eq!(int(t.get_int(i)), Some(-i));
    }

    // Move the final two live keys into the hash part and back again.
    t.resize(&strings, 63, 2, None).unwrap();
    assert_eq!(t.len(1), 65);
    let mut key = Value::Nil;
    for i in 1..=63 {
        let (k, v) = t.next(&strings, key).unwrap().unwrap();
        assert_eq!((int(k), int(v)), (Some(i), Some(-i)));
        key = k;
    }
    let mut tail = Vec::new();
    while let Some((k, v)) = t.next(&strings, key).unwrap() {
        tail.push((int(k), int(v)));
        key = k;
    }
    tail.sort_unstable();
    assert_eq!(tail, [(Some(64), Some(-64)), (Some(65), Some(-65))]);
    t.resize(&strings, 66, 0, None).unwrap();
    assert_eq!(t.len(1), 65);
    assert_eq!(t.heap_bytes(), 66 * 9);
    assert_eq!(int(t.get_int(65)), Some(-65));
}

#[test]
fn split_slots_preserve_payload_bits_and_collectable_tags() {
    use crate::value::{RustFunction, Thread, Userdata};
    let mut heap = Heap::default();
    let values = [
        Value::Nil,
        Value::Boolean(false),
        Value::Boolean(true),
        Value::Integer(i64::MIN),
        Value::Float(-0.0),
        Value::Float(f64::from_bits(0xfff8_0000_0000_0123)),
        Value::LightUserdata(u64::MAX),
        Value::String(heap.new_string(b"s")),
        Value::Table(heap.alloc(Table::new())),
        Value::LuaFunction(LuaFunction::alloc_for_tests(&mut heap)),
        Value::RustFunction(heap.alloc(RustFunction::default())),
        Value::Userdata(heap.alloc(Userdata::default())),
        Value::Thread(heap.alloc(Thread::default())),
    ];
    let mut t = Table::with_capacity(values.len(), 0);
    t.set_list(&Arena::new(), values.len(), &values, None)
        .unwrap();
    assert!(
        t.array_view()
            .iter()
            .map(pack_key)
            .eq(values.into_iter().map(pack_key))
    );
    assert!(
        t.array_view()
            .collectables()
            .map(|v| v.gc_ref().unwrap())
            .eq(values.into_iter().filter_map(Value::gc_ref))
    );
}

#[test]
fn float_keys_are_normalized() {
    let mut heap = Heap::default();
    let t = heap.alloc(Table::new());
    set(&mut heap, t, Value::Float(1.0), Value::Integer(10));
    assert_eq!(int(get(&heap, t, Value::Integer(1))), Some(10));
    set(&mut heap, t, Value::Float(-0.0), Value::Integer(20));
    assert_eq!(int(get(&heap, t, Value::Integer(0))), Some(20));
    assert_eq!(int(get(&heap, t, Value::Float(0.0))), Some(20));
    set(
        &mut heap,
        t,
        Value::Float(2f64.powi(53)),
        Value::Integer(30),
    );
    assert_eq!(int(get(&heap, t, Value::Integer(1 << 53))), Some(30));
    // A non-integral float stays a float key.
    set(&mut heap, t, Value::Float(1.5), Value::Integer(40));
    assert_eq!(int(get(&heap, t, Value::Float(1.5))), Some(40));
    assert!(!get(&heap, t, Value::Integer(1)).is_nil());
    // Traversal returns the normalized keys.
    for (k, _) in entries(&heap, t) {
        assert!(!matches!(k, Value::Float(f) if f == 1.0 || f == 0.0));
    }
    // Floats out of the integer range stay floats.
    set(&mut heap, t, Value::Float(1e300), Value::Integer(50));
    set(
        &mut heap,
        t,
        Value::Float(f64::INFINITY),
        Value::Integer(60),
    );
    assert_eq!(int(get(&heap, t, Value::Float(1e300))), Some(50));
    assert_eq!(int(get(&heap, t, Value::Float(f64::INFINITY))), Some(60));
}

#[test]
fn nil_and_nan_keys() {
    let mut heap = Heap::default();
    let t = heap.alloc(Table::new());
    assert_eq!(
        heap.table_set(t, Value::Nil, Value::Integer(1)),
        Err(TableError::NilIndex)
    );
    // The error comes before the "nil value does nothing" rule.
    assert_eq!(
        heap.table_set(t, Value::Nil, Value::Nil),
        Err(TableError::NilIndex)
    );
    assert_eq!(
        heap.table_set(t, Value::Float(f64::NAN), Value::Nil),
        Err(TableError::NanIndex)
    );
    assert_eq!(TableError::NilIndex.message(), "table index is nil");
    assert_eq!(TableError::NanIndex.message(), "table index is NaN");
    // Reading them is fine and gives nil.
    assert!(get(&heap, t, Value::Nil).is_nil());
    assert!(get(&heap, t, Value::Float(f64::NAN)).is_nil());
}

#[test]
fn string_keys() {
    let mut heap = Heap::default();
    let t = heap.alloc(Table::new());
    let short = heap.new_string(b"name");
    set(&mut heap, t, Value::String(short), Value::Integer(1));
    let again = heap.new_string(b"name");
    assert_eq!(int(get(&heap, t, Value::String(again))), Some(1));

    // Long strings: different objects with the same content are one key.
    let long = [b'k'; 64];
    let a = heap.new_string(&long);
    let b = heap.new_string(&long);
    assert_ne!(a, b);
    set(&mut heap, t, Value::String(a), Value::Integer(2));
    assert_eq!(int(get(&heap, t, Value::String(b))), Some(2));
    set(&mut heap, t, Value::String(b), Value::Integer(3));
    assert_eq!(int(get(&heap, t, Value::String(a))), Some(3));
    assert_eq!(entries(&heap, t).len(), 2);
}

#[test]
fn every_key_type() {
    let mut heap = Heap::default();
    let t = heap.alloc(Table::new());
    let other = heap.alloc(Table::new());
    let f = LuaFunction::alloc_for_tests(&mut heap);
    let keys = [
        Value::Boolean(true),
        Value::Boolean(false),
        Value::Integer(-5),
        Value::Float(0.5),
        Value::Table(other),
        Value::Table(t),
        Value::LuaFunction(f),
        Value::Integer(i64::MIN),
        Value::Integer(i64::MAX),
    ];
    for (i, &k) in keys.iter().enumerate() {
        set(&mut heap, t, k, Value::Integer(i as i64));
    }
    for (i, &k) in keys.iter().enumerate() {
        assert_eq!(int(get(&heap, t, k)), Some(i as i64), "{k:?}");
    }
    assert_eq!(entries(&heap, t).len(), keys.len());
}

#[test]
fn array_part_grows_with_sequential_keys() {
    let mut heap = Heap::default();
    let t = heap.alloc(Table::new());
    for i in 1..=1000 {
        set(&mut heap, t, Value::Integer(i), Value::Integer(i * 2));
    }
    let tbl = table(&heap, t);
    assert_eq!(tbl.array_size(), 1024);
    assert_eq!(tbl.hash_size(), 0);
    assert_eq!(tbl.len(0), 1000);
    for i in 1..=1000 {
        assert_eq!(int(tbl.get_int(i)), Some(i * 2));
    }
}

#[test]
fn array_size_follows_computesizes() {
    let mut heap = Heap::default();
    let t = heap.alloc(Table::new());
    for k in [1, 2, 3, 100] {
        set(&mut heap, t, Value::Integer(k), Value::Boolean(true));
    }
    // 1..3 fill more than half of 4 slots; 100 goes to the hash part.
    assert_eq!(table(&heap, t).array_size(), 4);
    assert_eq!(table(&heap, t).hash_size(), 1);

    // Sparse keys never get an array part.
    let s = heap.alloc(Table::new());
    for k in [1, 10, 100, 1000, 10000] {
        set(&mut heap, s, Value::Integer(k), Value::Boolean(true));
    }
    assert_eq!(table(&heap, s).array_size(), 1);
    assert_eq!(table(&heap, s).hash_size(), 4);
}

#[test]
fn hash_part_grows_and_shrinks() {
    let mut heap = Heap::default();
    let t = heap.alloc(Table::new());
    let keys: Vec<_> = (0..100)
        .map(|i| Value::String(heap.new_string(format!("key{i}").as_bytes())))
        .collect();
    for (i, &k) in keys.iter().enumerate() {
        set(&mut heap, t, k, Value::Integer(i as i64));
    }
    assert_eq!(table(&heap, t).hash_size(), 128);
    for (i, &k) in keys.iter().enumerate() {
        assert_eq!(int(get(&heap, t, k)), Some(i as i64));
    }
    // Clearing keeps the dead keys until the next rehash...
    for &k in &keys {
        set(&mut heap, t, k, Value::Nil);
    }
    assert_eq!(table(&heap, t).hash_size(), 128);
    assert!(entries(&heap, t).is_empty());
    // ...re-using an existing dead key does not rehash...
    set(&mut heap, t, keys[5], Value::Integer(5));
    assert_eq!(table(&heap, t).hash_size(), 128);
    set(&mut heap, t, keys[5], Value::Nil);
    // ...and a rehash drops them all. Only key 0 stays live; each new key
    // is cleared right away, so the next rehash sees two live keys.
    set(&mut heap, t, keys[0], Value::Integer(0));
    let mut i = 0;
    while table(&heap, t).hash_size() == 128 {
        let k = Value::String(heap.new_string(format!("new{i}").as_bytes()));
        set(&mut heap, t, k, Value::Integer(i));
        if table(&heap, t).hash_size() == 128 {
            set(&mut heap, t, k, Value::Nil);
        }
        i += 1;
    }
    assert_eq!(table(&heap, t).hash_size(), 2);
    assert_eq!(entries(&heap, t).len(), 2);
    assert_eq!(int(get(&heap, t, keys[0])), Some(0));
}

/// A rehash that involves no array index keeps the array size, even if
/// the array part is empty (`rehash` with `ct.na == 0` in 5.5).
#[test]
fn array_part_keeps_its_size_without_array_keys() {
    let mut heap = Heap::default();
    let t = heap.alloc(Table::new());
    for i in 1..=64 {
        set(&mut heap, t, Value::Integer(i), Value::Integer(i));
    }
    assert_eq!(table(&heap, t).array_size(), 64);
    for i in 1..=64 {
        set(&mut heap, t, Value::Integer(i), Value::Nil);
    }
    let k = heap.new_string(b"x");
    set(&mut heap, t, Value::String(k), Value::Integer(1));
    assert_eq!(table(&heap, t).array_size(), 64);
    assert_eq!(table(&heap, t).hash_size(), 1);
    assert_eq!(int(get(&heap, t, Value::String(k))), Some(1));

    // An integer key outside the array part recomputes it: the empty
    // array part shrinks away.
    set(&mut heap, t, Value::Integer(1000), Value::Integer(2));
    assert_eq!(table(&heap, t).array_size(), 0);
    assert_eq!(int(get(&heap, t, Value::Integer(1000))), Some(2));
    assert_eq!(int(get(&heap, t, Value::String(k))), Some(1));
}

#[test]
fn array_tail_moves_to_the_hash_part() {
    let mut heap = Heap::default();
    let t = heap.alloc(Table::with_capacity(8, 0));
    set(&mut heap, t, Value::Integer(8), Value::Integer(8));
    // Only key 8 in an array of 8: a rehash for another array index
    // (100) moves it to the hash part, as 8 slots for one key cost more
    // than a node (`arrayXhash`).
    set(&mut heap, t, Value::Integer(100), Value::Integer(0));
    assert_eq!(table(&heap, t).array_size(), 0);
    assert_eq!(int(get(&heap, t, Value::Integer(8))), Some(8));
    assert_eq!(int(get(&heap, t, Value::Integer(100))), Some(0));
}

#[test]
fn traversal_visits_every_entry_once() {
    let mut heap = Heap::default();
    let t = heap.alloc(Table::new());
    for i in 1..=20 {
        set(&mut heap, t, Value::Integer(i), Value::Integer(i));
    }
    for i in 0..30 {
        let k = heap.new_string(format!("s{i}").as_bytes());
        set(&mut heap, t, Value::String(k), Value::Integer(i));
    }
    set(&mut heap, t, Value::Float(0.25), Value::Boolean(true));
    let all = entries(&heap, t);
    assert_eq!(all.len(), 51);
    // The array part comes first, in order.
    for (i, (k, _)) in all.iter().take(20).enumerate() {
        assert_eq!(int(*k), Some(i as i64 + 1));
    }
}

#[test]
fn assignments_during_traversal() {
    let mut heap = Heap::default();
    let t = heap.alloc(Table::new());
    for i in 1..=10 {
        set(&mut heap, t, Value::Integer(i), Value::Integer(i));
    }
    for i in 0..40 {
        let k = heap.new_string(format!("f{i}").as_bytes());
        set(&mut heap, t, Value::String(k), Value::Integer(i));
    }
    let sizes = (table(&heap, t).array_size(), table(&heap, t).hash_size());
    // Clear every other visited field and change the rest.
    let mut key = Value::Nil;
    let mut seen = 0;
    while let Some((k, _)) = heap.table_next(t, key).unwrap() {
        seen += 1;
        let value = if seen % 2 == 0 {
            Value::Nil
        } else {
            Value::Boolean(true)
        };
        set(&mut heap, t, k, value);
        key = k;
    }
    assert_eq!(seen, 50);
    assert_eq!(
        (table(&heap, t).array_size(), table(&heap, t).hash_size()),
        sizes
    );
    let left = entries(&heap, t);
    assert_eq!(left.len(), 25);
    assert!(left.iter().all(|(_, v)| matches!(v, Value::Boolean(true))));
}

#[test]
fn clearing_everything_during_traversal() {
    let mut heap = Heap::default();
    let t = heap.alloc(Table::new());
    for i in 0..10 {
        let k = heap.new_string(format!("{i}").as_bytes());
        set(&mut heap, t, Value::String(k), Value::Integer(i));
    }
    let mut key = Value::Nil;
    while let Some((k, _)) = heap.table_next(t, key).unwrap() {
        set(&mut heap, t, k, Value::Nil);
        key = k;
    }
    assert!(entries(&heap, t).is_empty());
}

#[test]
fn next_errors() {
    let mut heap = Heap::default();
    let t = heap.alloc(Table::new());
    set(&mut heap, t, Value::Integer(1), Value::Integer(10));
    let a = heap.new_string(b"a");
    let missing = heap.new_string(b"missing");
    set(&mut heap, t, Value::String(a), Value::Integer(1));
    assert!(matches!(
        heap.table_next(t, Value::String(missing)),
        Err(TableError::InvalidNextKey)
    ));
    assert!(matches!(
        heap.table_next(t, Value::Integer(99)),
        Err(TableError::InvalidNextKey)
    ));
    // `next` does not normalize its key, like the reference.
    assert!(matches!(
        heap.table_next(t, Value::Float(1.0)),
        Err(TableError::InvalidNextKey)
    ));
    assert_eq!(
        TableError::InvalidNextKey.message(),
        "invalid key to 'next'"
    );
    // Continuing from a dead key works.
    set(&mut heap, t, Value::String(a), Value::Nil);
    assert!(matches!(heap.table_next(t, Value::String(a)), Ok(None)));
    // An empty table.
    let e = heap.alloc(Table::new());
    assert!(matches!(heap.table_next(e, Value::Nil), Ok(None)));
    assert!(matches!(
        heap.table_next(e, Value::Integer(1)),
        Err(TableError::InvalidNextKey)
    ));
}

#[test]
fn borders() {
    let mut heap = Heap::default();
    // {}
    let t = heap.alloc(Table::new());
    assert_eq!(heap.table_len(t), Ok(0));
    // {nil}
    let t = heap.alloc(Table::with_capacity(1, 0));
    assert_eq!(heap.table_len(t), Ok(0));
    // {1, 2, nil, 4}: 2 and 4 are both borders.
    let t = heap.alloc(Table::with_capacity(4, 0));
    for k in [1, 2, 4] {
        set(&mut heap, t, Value::Integer(k), Value::Integer(k));
    }
    let n = heap.table_len(t).unwrap();
    assert!(n == 2 || n == 4, "{n}");
    assert!(is_border(&heap, t, n));
    // {nil, nil, 3}
    let t = heap.alloc(Table::with_capacity(3, 0));
    set(&mut heap, t, Value::Integer(3), Value::Integer(3));
    let n = heap.table_len(t).unwrap();
    assert!(is_border(&heap, t, n), "{n}");
    // Holes in a big array part.
    let t = heap.alloc(Table::with_capacity(100, 0));
    for k in (1..=100).filter(|k| k % 7 != 0) {
        set(&mut heap, t, Value::Integer(k), Value::Integer(k));
    }
    let n = heap.table_len(t).unwrap();
    assert!(is_border(&heap, t, n), "{n}");
}

#[test]
fn borders_in_the_hash_part() {
    let mut heap = Heap::default();
    // Keys 1..=10 only in the hash part.
    let t = heap.alloc(Table::with_capacity(0, 16));
    for k in 1..=10 {
        set(&mut heap, t, Value::Integer(k), Value::Integer(k));
    }
    assert_eq!(table(&heap, t).array_size(), 0);
    assert_eq!(heap.table_len(t), Ok(10));
    // A full array part continued in the hash part.
    let t = heap.alloc(Table::with_capacity(4, 8));
    for k in 1..=7 {
        set(&mut heap, t, Value::Integer(k), Value::Integer(k));
    }
    assert_eq!(table(&heap, t).array_size(), 4);
    assert_eq!(heap.table_len(t), Ok(7));
}

#[test]
fn borders_with_huge_keys() {
    let mut heap = Heap::default();
    let t = heap.alloc(Table::new());
    set(&mut heap, t, Value::Integer(1 << 40), Value::Integer(1));
    set(&mut heap, t, Value::Integer(i64::MAX), Value::Integer(2));
    set(&mut heap, t, Value::Integer(i64::MIN), Value::Integer(3));
    set(&mut heap, t, Value::Integer(-1), Value::Integer(4));
    assert_eq!(heap.table_len(t), Ok(0));
    assert_eq!(int(get(&heap, t, Value::Integer(i64::MAX))), Some(2));
    assert_eq!(int(get(&heap, t, Value::Integer(i64::MIN))), Some(3));

    // The unbound search reaches math.maxinteger: 1, 2, 4, ..., 2^62 and
    // maxinteger are present, so maxinteger is a border.
    let t = heap.alloc(Table::with_capacity(0, 128));
    set(&mut heap, t, Value::Integer(1), Value::Integer(1));
    for k in 1..=62 {
        set(&mut heap, t, Value::Integer(1 << k), Value::Integer(1));
    }
    set(&mut heap, t, Value::Integer(i64::MAX), Value::Integer(1));
    assert_eq!(table(&heap, t).array_size(), 0);
    // With seed 0 the probes are exactly 1, 2, 4, ...; another seed may
    // add one to a doubling and find a smaller border.
    assert_eq!(table(&heap, t).len(0), i64::MAX);
    let n = heap.table_len(t).unwrap();
    assert!(is_border(&heap, t, n), "{n}");

    // Without maxinteger the binary search finds a border below it.
    let t = heap.alloc(Table::with_capacity(0, 128));
    set(&mut heap, t, Value::Integer(1), Value::Integer(1));
    for k in 1..=62 {
        set(&mut heap, t, Value::Integer(1 << k), Value::Integer(1));
    }
    let n = heap.table_len(t).unwrap();
    assert!(is_border(&heap, t, n), "{n}");
}

#[test]
fn pre_sizing() {
    let mut heap = Heap::default();
    let t = heap.alloc(Table::with_capacity(10, 5));
    assert_eq!(table(&heap, t).array_size(), 10);
    assert_eq!(table(&heap, t).hash_size(), 8);
    for k in 1..=10 {
        set(&mut heap, t, Value::Integer(k), Value::Integer(k));
    }
    for i in 0..5 {
        let k = heap.new_string(format!("h{i}").as_bytes());
        set(&mut heap, t, Value::String(k), Value::Integer(i));
    }
    // No rehash was needed.
    assert_eq!(table(&heap, t).array_size(), 10);
    assert_eq!(table(&heap, t).hash_size(), 8);
    assert_eq!(heap.table_len(t), Ok(10));
    let empty = Table::with_capacity(0, 0);
    assert_eq!((empty.array_size(), empty.hash_size()), (0, 0));
}

#[test]
fn metatable_is_stored() {
    let mut heap = Heap::default();
    let mt = heap.alloc(Table::new());
    let t = heap.alloc(Table::new());
    assert_eq!(table(&heap, t).metatable(), None);
    heap.set_metatable(Value::Table(t), Some(mt)).unwrap();
    assert_eq!(table(&heap, t).metatable(), Some(mt));
}

#[test]
fn trace_marks_live_entries_only() {
    use crate::heap::GcRef;
    let mut heap = Heap::default();
    let mt = heap.alloc(Table::new());
    let in_array = heap.alloc(Table::new());
    let live_key = heap.new_string(b"live");
    let live_val = heap.alloc(Table::new());
    let dead_key = heap.new_string(b"dead");
    let t = heap.alloc(Table::new());
    heap.set_metatable(Value::Table(t), Some(mt)).unwrap();
    set(&mut heap, t, Value::Integer(1), Value::Table(in_array));
    set(
        &mut heap,
        t,
        Value::String(live_key),
        Value::Table(live_val),
    );
    set(&mut heap, t, Value::String(dead_key), Value::Integer(0));
    set(&mut heap, t, Value::String(dead_key), Value::Nil);

    let mut tracer = Tracer::new();
    table(&heap, t).trace(&mut tracer);
    let mut marked = Vec::new();
    while let Some(r) = tracer.pop() {
        marked.push(r);
    }
    assert_eq!(marked.len(), 4, "{marked:?}");
    for r in [
        GcRef::Table(mt),
        GcRef::Table(in_array),
        GcRef::String(live_key),
        GcRef::Table(live_val),
    ] {
        assert!(marked.contains(&r), "{r:?}");
    }
    assert!(!marked.contains(&GcRef::String(dead_key)));
}

#[test]
fn growth_is_counted_in_heap_bytes() {
    let mut heap = Heap::default();
    let t = heap.alloc(Table::new());
    let before = heap.total_bytes();
    for i in 1..=100 {
        set(&mut heap, t, Value::Integer(i), Value::Integer(i));
    }
    assert_eq!(heap.total_bytes(), before + table(&heap, t).heap_bytes());
    assert!(heap.total_bytes() >= before + 100 * SLOT_BYTES);
}

#[test]
fn stale_handles() {
    let mut heap = Heap::default();
    let t = heap.alloc(Table::new());
    let mut other = Heap::default();
    let foreign = other.alloc(Table::new());
    for _ in 0..3 {
        other.alloc(Table::new());
    }
    let foreign_later = other.alloc(Table::new());
    assert!(heap.table_get(foreign_later, Value::Nil).is_err());
    assert_eq!(heap.table_len(foreign_later), Err(StaleHandle));
    assert_eq!(
        heap.table_set(foreign_later, Value::Integer(1), Value::Nil),
        Err(TableError::Stale)
    );
    // A stale string key.
    let s = other.new_string(b"x");
    for i in 0..10 {
        other.new_string(format!("{i}").as_bytes());
    }
    let s_later = other.new_string(b"later");
    let _ = (foreign, s);
    assert!(matches!(
        heap.table_get(t, Value::String(s_later)),
        Err(StaleHandle)
    ));
    assert_eq!(
        heap.table_set(t, Value::String(s_later), Value::Integer(1)),
        Err(TableError::Stale)
    );
}

/// A tiny deterministic random generator for the model test.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

#[test]
fn random_operations_match_a_simple_model() {
    let mut heap = Heap::new(crate::heap::HeapConfig { seed: Some(1) });
    let strings: Vec<_> = (0..40)
        .map(|i| {
            let bytes = if i % 4 == 0 {
                format!("long string key number {i} padded to be long")
            } else {
                format!("s{i}")
            };
            heap.new_string(bytes.as_bytes())
        })
        .collect();
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
    for round in 0..20 {
        let t = heap.alloc(Table::with_capacity(
            rng.below(8) as usize,
            rng.below(8) as usize,
        ));
        // The model: a list of (key, value) with integer values.
        let mut model: Vec<(Value, i64)> = Vec::new();
        for step in 0..2000 {
            let key = match rng.below(4) {
                0 | 1 => Value::Integer(rng.below(64) as i64 - 4),
                2 => Value::String(strings[rng.below(40) as usize]),
                _ => Value::Float(rng.below(16) as f64 / 4.0),
            };
            let key = normalize(key);
            let pos = model
                .iter()
                .position(|(k, _)| keys_equal(heap.strings_for_tests(), *k, key));
            if rng.below(3) == 0 {
                set(&mut heap, t, key, Value::Nil);
                if let Some(p) = pos {
                    model.swap_remove(p);
                }
            } else {
                let v = (round * 10_000 + step) as i64;
                set(&mut heap, t, key, Value::Integer(v));
                match pos {
                    Some(p) => model[p].1 = v,
                    None => model.push((key, v)),
                }
            }
        }
        for &(k, v) in &model {
            assert_eq!(int(get(&heap, t, k)), Some(v), "round {round}: {k:?}");
        }
        let all = entries(&heap, t);
        assert_eq!(all.len(), model.len(), "round {round}");
        let n = heap.table_len(t).unwrap();
        assert!(is_border(&heap, t, n), "round {round}: {n}");
    }
}

/// Array and hash sizes after typical insertion orders, from the 5.5
/// sizing rules (`computesizes` with `arrayXhash`, `rehash`).
#[test]
fn sizes_after_insertion_orders() {
    let mut heap = Heap::default();
    let cases: [(&str, Vec<i64>, usize, usize, i64); 4] = [
        ("ascending", (1..=100).collect(), 128, 0, 100),
        ("descending", (1..=100).rev().collect(), 128, 0, 100),
        ("sparse", (1..=50).map(|i| i * 3).collect(), 0, 64, 0),
        ("squares", (1..=20).map(|i| i * i).collect(), 4, 32, 1),
    ];
    for (name, keys, array, hash, len) in cases {
        let t = heap.alloc(Table::new());
        for &k in &keys {
            set(&mut heap, t, Value::Integer(k), Value::Integer(1));
        }
        let tbl = table(&heap, t);
        assert_eq!((tbl.array_size(), tbl.hash_size()), (array, hash), "{name}");
        assert_eq!(heap.table_len(t), Ok(len), "{name}");
    }
}

/// The table-length attack of `nextvar.lua:349-358`: keys `2^61` down to
/// `1`. The keys stay in the hash part, and the randomized probes of
/// `hash_search` find a small border; only seed 0 (no random bits) doubles
/// exactly up to `2^61`, as in the reference.
#[test]
fn table_length_attack() {
    let mut heap = Heap::default();
    let t = heap.alloc(Table::new());
    for i in (0..=61).rev() {
        set(
            &mut heap,
            t,
            Value::Float(f64::from(2u32).powi(i)),
            Value::Boolean(true),
        );
    }
    let tbl = table(&heap, t);
    assert_eq!(tbl.array_size(), 0);
    assert_eq!(tbl.len(1), 2);
    assert_eq!(tbl.len(u32::MAX), 2);
    // Bit 0 clear, bit 1 set: 1, 2, 4, then 9 is absent.
    assert_eq!(tbl.len(0b10), 4);
    assert_eq!(tbl.len(0), 1 << 61);
    for seed in [3, 0x5a5a_5a5a, 0xdead_beef, 12345] {
        let n = tbl.len(seed);
        assert!(is_border(&heap, t, n) && n <= 1 << 32, "seed {seed}: {n}");
    }
    let n = heap.table_len(t).unwrap();
    assert!(is_border(&heap, t, n), "{n}");
}

/// `#` starts at the hint (the last border, or half the array size after a
/// resize) and checks its vicinity before a binary search, so with several
/// borders it can return another one than a plain binary search
/// (`luaH_getn`).
#[test]
fn length_uses_the_hint() {
    let mut heap = Heap::default();
    let t = heap.alloc(Table::with_capacity(16, 0));
    for k in 1..=16 {
        set(&mut heap, t, Value::Integer(k), Value::Integer(k));
    }
    // Hint 8 (half of 16); the last slot is used, so the border is 16.
    assert_eq!(heap.table_len(t), Ok(16));
    // Holes at 3 and 16: the hint 16 is empty, so the vicinity 15 is the
    // border, not 2.
    set(&mut heap, t, Value::Integer(3), Value::Nil);
    set(&mut heap, t, Value::Integer(16), Value::Nil);
    assert_eq!(heap.table_len(t), Ok(15));
    // Emptying 11..=15 leaves the vicinity of 15 empty: a binary search
    // in [0, 11) finds 10.
    for k in 11..=15 {
        set(&mut heap, t, Value::Integer(k), Value::Nil);
    }
    assert_eq!(heap.table_len(t), Ok(10));
}

/// `OP_SETLIST` sizes the array part for a multi-value tail at once
/// (`luaH_resizearray`), keeping the hash part.
#[test]
fn resize_array_keeps_the_hash_part() {
    let mut heap = Heap::default();
    let t = heap.alloc(Table::with_capacity(0, 1));
    let k = heap.new_string(b"n");
    set(&mut heap, t, Value::String(k), Value::Integer(1));
    heap.table_resize_array(t, 7).unwrap();
    assert_eq!(table(&heap, t).array_size(), 7);
    assert_eq!(table(&heap, t).hash_size(), 1);
    assert_eq!(int(get(&heap, t, Value::String(k))), Some(1));
    assert_eq!(heap.recount_bytes(), heap.total_bytes());
}

#[test]
fn short_string_probe_compares_handles() {
    let mut heap = Heap::default();
    let t = heap.alloc(Table::new());
    let x = heap.new_string(b"x");
    let y = heap.new_string(b"y");
    let hx = heap.get(x).unwrap().hash();
    let hy = heap.get(y).unwrap().hash();
    // Empty hash part.
    assert!(heap.table_get_short_str(t, x, hx).unwrap().is_nil());
    set(&mut heap, t, Value::String(x), Value::Integer(1));
    assert_eq!(int(heap.table_get_short_str(t, x, hx).unwrap()), Some(1));
    assert!(heap.table_get_short_str(t, y, hy).unwrap().is_nil());
    // A collision chain: many keys, every one found by handle.
    let keys: Vec<_> = (0..100)
        .map(|i| heap.new_string(format!("k{i}").as_bytes()))
        .collect();
    for (i, &k) in keys.iter().enumerate() {
        set(&mut heap, t, Value::String(k), Value::Integer(i as i64));
    }
    for (i, &k) in keys.iter().enumerate() {
        let h = heap.get(k).unwrap().hash();
        assert_eq!(
            int(heap.table_get_short_str(t, k, h).unwrap()),
            Some(i as i64)
        );
    }
}

#[test]
fn set_existing_writes_only_non_nil_fields() {
    let mut heap = Heap::default();
    let t = heap.alloc(Table::new());
    let x = heap.new_string(b"x");
    let hx = heap.get(x).unwrap().hash();
    let long = heap.new_string(&[b'L'; 60]);
    let long2 = heap.new_string(&[b'L'; 60]);
    // Absent keys of every kind: not written.
    for key in [
        Value::String(x),
        Value::Integer(1),
        Value::Integer(100),
        Value::Float(2.5),
    ] {
        assert!(
            !heap
                .table_set_existing(t, key, None, Value::Integer(9))
                .unwrap()
        );
    }
    assert!(
        !heap
            .table_set_existing(t, Value::String(x), Some(hx), Value::Integer(9))
            .unwrap()
    );
    // Nil and NaN keys are never fast.
    assert!(
        !heap
            .table_set_existing(t, Value::Nil, None, Value::Integer(9))
            .unwrap()
    );
    assert!(
        !heap
            .table_set_existing(t, Value::Float(f64::NAN), None, Value::Integer(9))
            .unwrap()
    );
    // Present keys: array part, hash part (integer, float, short string
    // with and without hash, long string by content).
    set(&mut heap, t, Value::Integer(1), Value::Integer(10));
    set(&mut heap, t, Value::Integer(100), Value::Integer(100));
    set(&mut heap, t, Value::Float(2.5), Value::Integer(25));
    set(&mut heap, t, Value::String(x), Value::Integer(0));
    set(&mut heap, t, Value::String(long), Value::Integer(60));
    assert!(table(&heap, t).array_index(1).is_some());
    for (key, hash) in [
        (Value::Integer(1), None),
        (Value::Float(1.0), None), // normalized to 1
        (Value::Integer(100), None),
        (Value::Float(2.5), None),
        (Value::String(x), Some(hx)),
        (Value::String(x), None),
        (Value::String(long2), None),
    ] {
        assert!(
            heap.table_set_existing(t, key, hash, Value::Integer(7))
                .unwrap(),
            "{key:?}"
        );
        assert_eq!(int(get(&heap, t, key)), Some(7), "{key:?}");
    }
    // A dead key (assigned nil) is left to the slow path.
    set(&mut heap, t, Value::String(x), Value::Nil);
    assert!(
        !heap
            .table_set_existing(t, Value::String(x), Some(hx), Value::Integer(1))
            .unwrap()
    );
    // A nil slot in the array part too.
    set(&mut heap, t, Value::Integer(1), Value::Nil);
    assert!(
        !heap
            .table_set_existing(t, Value::Integer(1), None, Value::Integer(1))
            .unwrap()
    );
    // Writing nil to an existing field is a fast write (it becomes dead).
    assert!(
        heap.table_set_existing(t, Value::Integer(100), None, Value::Nil)
            .unwrap()
    );
    assert!(get(&heap, t, Value::Integer(100)).is_nil());
}

/// The values `1..=n` of the array part, the hash part's size and entry for
/// key 1000, and the length hint: what a refused resize must leave alone.
fn resize_snapshot(t: &Table, n: i64) -> (usize, usize, u32, Vec<Option<i64>>, Option<i64>) {
    (
        t.array_size(),
        t.hash_size(),
        t.len_hint.get(),
        (1..=n).map(|i| int(t.get_int(i))).collect(),
        int(t.get_int(1000)),
    )
}

/// Array parts of at least `REALLOC_MIN_SLOTS` slots grow in place (#140). A
/// refused growth, by the `max_growth` budget or by a reservation that cannot
/// succeed, leaves the array, the hash part and the length hint as they were;
/// a successful one keeps every value.
#[test]
fn refused_array_growth_leaves_the_table_intact() {
    let n = REALLOC_MIN_SLOTS as i64;
    let strings = Arena::new();
    let mut t = Table::new();
    for i in 1..=n {
        t.set_int(&strings, i, Value::Integer(i * 10), None)
            .unwrap();
    }
    t.set_int(&strings, 1000, Value::Integer(-1), None).unwrap();
    assert_eq!(t.array_size(), REALLOC_MIN_SLOTS);
    let nhash = t.hash_size();
    let before = resize_snapshot(&t, n);

    // Over the budget: refused before anything is reserved.
    assert_eq!(
        t.resize(&strings, 4 * REALLOC_MIN_SLOTS, nhash, Some(0)),
        Err(TableError::NoMemory)
    );
    assert_eq!(resize_snapshot(&t, n), before);

    // More than `isize::MAX` bytes: the reservation fails after the array
    // was taken out of the table, which must put it back unchanged.
    let huge = isize::MAX as usize / SLOT_BYTES + 1;
    assert_eq!(
        t.resize(&strings, huge, nhash, None),
        Err(TableError::NoMemory)
    );
    assert_eq!(resize_snapshot(&t, n), before);

    t.resize(&strings, 4 * REALLOC_MIN_SLOTS, nhash, None)
        .unwrap();
    assert_eq!(t.array_size(), 4 * REALLOC_MIN_SLOTS);
    assert_eq!(t.hash_size(), nhash);
    for i in 1..=n {
        assert_eq!(int(t.get_int(i)), Some(i * 10));
    }
    assert!((n + 1..=4 * n).all(|i| t.get_int(i).is_nil()));
    assert_eq!(int(t.get_int(1000)), Some(-1));
}

/// A pooled array part (`TablePool`, lengths 1 to 8) is cleared when it is
/// recycled, and grows by copying into a fresh block (it is below
/// `REALLOC_MIN_SLOTS`).
#[test]
fn pooled_array_parts_grow() {
    let strings = Arena::new();
    let mut pool = TablePool::default();
    let mut dead = pool.alloc_table(4, 0);
    dead.set_int(&strings, 1, Value::Integer(7), None).unwrap();
    pool.recycle(&mut dead);
    let mut t = pool.alloc_table(4, 0);
    assert_eq!(t.array_size(), 4);
    assert!(t.get_int(1).is_nil());
    for i in 1..=5 {
        t.set_int(&strings, i, Value::Integer(i), None).unwrap();
    }
    assert_eq!(t.array_size(), 8);
    assert_eq!(
        resize_snapshot(&t, 5).3,
        (1..=5).map(Some).collect::<Vec<_>>()
    );
    assert!((6..=8).all(|i| t.get_int(i).is_nil()));
}

#[test]
fn pooled_constructor_growth_respects_budget_and_clears_all_tags() {
    let strings = Arena::new();
    let mut pool = TablePool::default();
    for n in 1..=8 {
        let mut table = pool.alloc_table(n, 0);
        table
            .set_list(&strings, n, &vec![Value::Integer(-1); n], None)
            .unwrap();
        pool.recycle(&mut table);
    }
    let mut table = pool.alloc_table(1, 0);
    table
        .set_int(&strings, 1, Value::Integer(42), None)
        .unwrap();
    for n in 2..=8 {
        assert_eq!(
            pool.grow_list_array(&mut table, n, Some(8)),
            Err(TableError::NoMemory)
        );
        assert_eq!(table.array_size(), n - 1);
        assert!(pool.grow_list_array(&mut table, n, Some(9)).unwrap());
        assert_eq!(int(table.get_int(1)), Some(42));
        assert!(table.array_view().iter().skip(1).all(Value::is_nil));
        assert!(
            pool.alloc_table(n - 1, 0)
                .array_view()
                .iter()
                .all(Value::is_nil)
        );
    }
}

/// A table whose array part holds exactly `values` (#135).
fn array_table(values: &[Value]) -> Table {
    let mut t = Table::with_capacity(values.len(), 0);
    for (i, &v) in values.iter().enumerate() {
        assert!(t.array_replace(i, v).is_some_and(Value::is_nil));
    }
    t
}

fn ints(view: ArrayView<'_>) -> Vec<Option<i64>> {
    view.iter().map(int).collect()
}

/// The numbers of `view` as floats, `None` for anything else.
fn nums(view: ArrayView<'_>) -> Vec<Option<f64>> {
    view.iter()
        .map(|v| match v {
            Value::Integer(i) => Some(i as f64),
            Value::Float(f) => Some(f),
            _ => None,
        })
        .collect()
}

/// `Table::array_view` reads the array part in slot order, empty slots
/// included, and never the hash part.
#[test]
fn array_view_reads_slots_in_order() {
    let strings = Arena::new();
    let mut t = Table::with_capacity(3, 1);
    t.array_replace(0, Value::Integer(1));
    t.array_replace(2, Value::Integer(3));
    t.set_int(&strings, 100, Value::Integer(100), None).unwrap();
    assert_eq!((t.array_size(), t.hash_size()), (3, 1));
    assert_eq!(ints(t.array_view()), [Some(1), None, Some(3)]);
    assert_eq!(t.array_view().iter().rev().find_map(int), Some(3));
    assert_eq!(Table::new().array_view().iter().len(), 0);
}

/// `Table::array_replace` swaps one 0-based slot and refuses slots outside
/// the array part.
#[test]
fn array_replace_swaps_one_slot() {
    let mut t = array_table(&[Value::Integer(1), Value::Integer(2)]);
    assert_eq!(t.array_replace(1, Value::Nil).map(int), Some(Some(2)));
    assert!(t.array_replace(2, Value::Integer(3)).is_none());
    assert!(t.array_replace(usize::MAX, Value::Integer(3)).is_none());
    assert_eq!(ints(t.array_view()), [Some(1), None]);
}

/// `Table::array_set_int` (the array case of `luaV_fastseti`): it overwrites
/// any slot of a table without a metatable, only non-empty slots of a table
/// with one, and leaves keys outside the array part to the caller.
#[test]
fn array_set_int_respects_the_metatable() {
    let mut heap = Heap::default();
    let mt = heap.alloc(Table::new());
    let mut t = array_table(&[Value::Integer(1), Value::Nil]);
    assert_eq!(t.array_set_int(2, Value::Integer(20)), Some(true));
    assert_eq!(t.array_set_int(1, Value::Nil), Some(true));
    assert_eq!(t.array_set_int(0, Value::Integer(0)), None);
    assert_eq!(t.array_set_int(3, Value::Integer(3)), None);
    assert_eq!(t.array_set_int(i64::MIN, Value::Integer(3)), None);
    assert_eq!(ints(t.array_view()), [None, Some(20)]);

    t.set_metatable(Some(mt));
    assert_eq!(t.array_set_int(1, Value::Integer(10)), Some(false));
    assert_eq!(t.array_set_int(2, Value::Integer(21)), Some(true));
    assert_eq!(ints(t.array_view()), [None, Some(21)]);
}

/// `Table::sort_array_fast` sorts integer, float, mixed and string prefixes
/// in place, and leaves anything Lua's `<` could not order without a
/// metamethod or an error to `auxsort`.
#[test]
fn sort_array_fast_handles_plain_arrays() {
    let mut heap = Heap::default();
    let (hb, ha) = (heap.new_string(b"b"), heap.new_string(b"a"));
    let (a, b) = (Value::String(ha), Value::String(hb));
    let mt = heap.alloc(Table::new());
    let strings = heap.strings_for_tests();

    let mut t = array_table(&[3, 1, 2, 0].map(Value::Integer));
    assert_eq!(t.sort_array_fast(strings, 3), Ok(true));
    assert_eq!(ints(t.array_view()), [Some(1), Some(2), Some(3), Some(0)]);

    let mut t = array_table(&[Value::Integer(4), Value::Float(2.5), Value::Integer(-1)]);
    assert_eq!(t.sort_array_fast(strings, 3), Ok(true));
    assert_eq!(nums(t.array_view()), [Some(-1.0), Some(2.5), Some(4.0)]);

    let mut t = array_table(&[Value::Float(2.5), Value::Integer(1), Value::Float(-1.0)]);
    assert_eq!(t.sort_array_fast(strings, 3), Ok(true));
    assert_eq!(nums(t.array_view()), [Some(-1.0), Some(1.0), Some(2.5)]);

    let mut t = array_table(&[Value::Float(2.0), Value::Float(-3.0), Value::Float(2.0)]);
    assert_eq!(t.sort_array_fast(strings, 3), Ok(true));
    assert_eq!(nums(t.array_view()), [Some(-3.0), Some(2.0), Some(2.0)]);
    assert!(t.array_view().iter().all(|v| matches!(v, Value::Float(_))));

    let mut t = array_table(&[b, a, b]);
    assert_eq!(t.sort_array_fast(strings, 3), Ok(true));
    let order: Vec<bool> = t
        .array_view()
        .iter()
        .map(|v| matches!(v, Value::String(s) if s == ha))
        .collect();
    assert_eq!(order, [true, false, false]);

    for values in [
        &[Value::Integer(1), a][..],
        &[Value::Float(f64::NAN), Value::Integer(1)],
        &[Value::Float(1.0), a],
        &[a, Value::Integer(1)],
        &[Value::Boolean(true), Value::Boolean(false)],
    ] {
        let mut t = array_table(values);
        assert_eq!(t.sort_array_fast(strings, values.len()), Ok(false));
    }
    let mut t = array_table(&[Value::Integer(2), Value::Integer(1)]);
    assert_eq!(t.sort_array_fast(strings, 3), Ok(false));
    t.set_metatable(Some(mt));
    assert_eq!(t.sort_array_fast(strings, 2), Ok(false));
    assert_eq!(ints(t.array_view()), [Some(2), Some(1)]);
}

/// The views the hot-loop kernels use (#135, #137): reads, runs found by
/// scanning only the tag bytes, and payload-only integer updates.
#[cfg(all(feature = "jit", not(feature = "opcode-stats")))]
mod views {
    use super::*;

    fn mixed() -> Table {
        array_table(&[
            Value::Integer(1),
            Value::Integer(2),
            Value::Integer(3),
            Value::Integer(4),
            Value::Integer(5),
            Value::Float(6.5),
            Value::Integer(7),
            Value::Integer(8),
            Value::Nil,
            Value::Integer(10),
        ])
    }

    /// `n` integers `1..=n`, with `breaks` replaced by `Float(0.5)` and
    /// `holes` by nil: runs that end inside and at the edges of the
    /// 16-tag scan blocks.
    fn long(n: usize, breaks: &[usize], holes: &[usize]) -> Table {
        let values: Vec<Value> = (0..n)
            .map(|i| {
                if breaks.contains(&i) {
                    Value::Float(0.5)
                } else if holes.contains(&i) {
                    Value::Nil
                } else {
                    Value::Integer(i as i64 + 1)
                }
            })
            .collect();
        array_table(&values)
    }

    #[test]
    fn read_views_cover_ranges_and_chunks() {
        let t = mixed();
        let view = t.array_view();
        assert_eq!(view.len(), 10);
        assert_eq!(int(view.at(0)), Some(1));
        assert!(view.get(8).is_some_and(Value::is_nil));
        assert!(view.get(10).is_none());
        let middle = view.range(2..6);
        assert_eq!(middle.len(), 4);
        assert_eq!(int(middle.at(0)), Some(3));
        let chunks: Vec<usize> = view.chunks(4).map(ArrayView::len).collect();
        assert_eq!(chunks, [4, 4, 2]);
    }

    #[test]
    fn integer_runs_stop_at_the_first_other_tag() {
        let t = mixed();
        let view = t.array_view();
        let run = view.int_prefix();
        assert_eq!(
            (run.len(), run.first(), run.last(), run.sum()),
            (5, Some(1), Some(5), 15)
        );
        let run = view.int_suffix();
        assert_eq!(
            (run.len(), run.first(), run.last()),
            (1, Some(10), Some(10))
        );
        let run = view.range(6..8).int_suffix();
        assert_eq!((run.len(), run.first(), run.sum()), (2, Some(7), 15));
        let run = view.range(5..10).int_prefix();
        assert_eq!(
            (run.len(), run.first(), run.last(), run.sum()),
            (0, None, None, 0)
        );
        assert_eq!(view.non_nil_prefix(), 8);
        assert_eq!(view.range(8..10).non_nil_prefix(), 0);
        assert_eq!(view.range(0..0).int_prefix().len(), 0);
        assert_eq!(view.range(0..0).int_suffix().len(), 0);
    }

    #[test]
    fn runs_cross_scan_blocks() {
        for n in [15, 16, 17, 31, 32, 33, 47, 64, 100] {
            let t = long(n, &[], &[]);
            let view = t.array_view();
            let expect = (n * (n + 1) / 2) as i64;
            assert_eq!(view.int_prefix().len(), n);
            assert_eq!(view.int_prefix().sum(), expect);
            assert_eq!(view.int_suffix().len(), n);
            assert_eq!(view.non_nil_prefix(), n);
            for stop in [0, 1, 15, 16, 17, 31, 32, 33, n - 1] {
                if stop >= n {
                    continue;
                }
                let t = long(n, &[stop], &[]);
                let view = t.array_view();
                let run = view.int_prefix();
                assert_eq!(run.len(), stop, "n {n}, float at {stop}");
                assert_eq!(run.sum(), (stop * (stop + 1) / 2) as i64);
                let run = view.int_suffix();
                assert_eq!(run.len(), n - 1 - stop, "n {n}, float at {stop}");
                assert_eq!(run.first(), (stop + 1 < n).then_some(stop as i64 + 2));
                let t = long(n, &[], &[stop]);
                assert_eq!(t.array_view().non_nil_prefix(), stop);
            }
        }
    }

    #[test]
    fn int_or_nil_runs_skip_nil_payloads() {
        // Pooled array parts keep stale payloads under cleared tags.
        let strings = Arena::new();
        let mut pool = TablePool::default();
        let mut dead = pool.alloc_table(8, 0);
        dead.set_list(&strings, 8, &[Value::Integer(-1); 8], None)
            .unwrap();
        pool.recycle(&mut dead);
        let mut t = pool.alloc_table(8, 0);
        for i in [2, 3, 6] {
            t.set_int(&strings, i, Value::Integer(10 * i), None)
                .unwrap();
        }
        t.set_int(&strings, 8, Value::Float(0.5), None).unwrap();
        let view = t.array_view();
        let run = view.int_or_nil_prefix();
        assert_eq!(run.len(), 7);
        assert_eq!(run.sum_values(), 20 + 30 + 60);
        assert_eq!(run.sum_keys(1), 2 + 3 + 6);
        assert_eq!(view.live_key_sum(1), 2 + 3 + 6 + 8);
        assert_eq!(view.range(4..8).live_key_sum(5), 6 + 8);
        assert_eq!(view.non_nil_prefix(), 0);

        let t = long(40, &[33], &[0, 15, 16, 31]);
        let run = t.array_view().int_or_nil_prefix();
        let live: Vec<i64> = (1..=33).filter(|k| ![1, 16, 17, 32].contains(k)).collect();
        assert_eq!(run.len(), 33);
        assert_eq!(run.sum_values(), live.iter().sum::<i64>());
        assert_eq!(run.sum_keys(1), live.iter().sum::<i64>());
    }

    #[test]
    fn integer_run_updates_rewrite_only_cells() {
        let mut t = long(40, &[20], &[]);
        let mut view = t.array_view_mut();
        let mut run = view.int_prefix_mut();
        assert_eq!((run.len(), run.get(19)), (20, 20));
        run.map(|x| x.wrapping_mul(10));
        let mut run = view.int_suffix_mut();
        assert_eq!((run.len(), run.get(0)), (19, 22));
        run.map(|x| x + 1);
        let got = ints(t.array_view());
        for (i, v) in got.iter().enumerate() {
            let k = i as i64 + 1;
            let want = match i {
                0..20 => Some(10 * k),
                20 => None,
                _ => Some(k + 1),
            };
            assert_eq!(*v, want, "slot {i}");
        }
        assert_eq!(nums(t.array_view())[20], Some(0.5));

        let mut t = mixed();
        let mut view = t.array_view_mut();
        let mut tail = view.range_mut(5..10);
        let mut run = tail.int_prefix_mut();
        assert_eq!(run.len(), 0);
        run.map(|_| unreachable!());
        assert_eq!(nums(t.array_view())[5], Some(6.5));
    }

    #[test]
    fn writes_cover_sequences_fill_and_slots() {
        let mut t = mixed();
        let mut view = t.array_view_mut();
        view.range_mut(0..8).set_int_sequence(i64::MAX - 1, 1);
        let seen: Vec<Option<i64>> = view
            .range_mut(8..10)
            .iter_mut()
            .rev()
            .map(|mut slot| {
                let old = int(slot.get());
                slot.set(Value::Boolean(true));
                old
            })
            .collect();
        assert_eq!(seen, [Some(10), None]);
        let wrapped = (0..8).map(|k| Some((i64::MAX - 1).wrapping_add(k)));
        assert_eq!(
            ints(t.array_view().range(0..8)),
            wrapped.collect::<Vec<_>>()
        );
        assert!(
            t.array_view()
                .range(8..10)
                .iter()
                .all(|v| matches!(v, Value::Boolean(true)))
        );

        let mut view = t.array_view_mut();
        view.range_mut(1..3).fill(Value::Float(0.5));
        view.range_mut(4..7).set_int_sequence(30, -10);
        assert_eq!(nums(t.array_view().range(1..3)), [Some(0.5), Some(0.5)]);
        assert_eq!(
            ints(t.array_view().range(3..8)),
            [
                Some(i64::MIN + 1),
                Some(30),
                Some(20),
                Some(10),
                Some(i64::MIN + 5)
            ]
        );
    }
}

/// `Table::len_at_hint` (the inline `#` of `op_len`, #156) agrees with
/// `Table::len` on the border and the hint it leaves, for arrays with holes,
/// every hint, and with and without a hash part.
#[test]
fn len_at_hint_agrees_with_len() {
    let strings = Arena::new();
    let mut rnd: u32 = 0x9e37_79b9;
    let mut next = || {
        rnd ^= rnd << 13;
        rnd ^= rnd >> 17;
        rnd ^= rnd << 5;
        rnd
    };
    let mut decided = 0;
    for case in 0..4000 {
        let asize = (next() % 12) as usize;
        let values: Vec<Value> = (0..asize)
            .map(|i| {
                if next() % 4 == 0 {
                    Value::Nil
                } else {
                    Value::Integer(i as i64 + 1)
                }
            })
            .collect();
        let mut t = Table::with_capacity(asize, usize::from(case % 3 == 0));
        t.set_list(&strings, asize, &values, None).unwrap();
        if case % 3 == 0 {
            t.set_int(
                &strings,
                asize as i64 + 1 + (case % 2) as i64,
                Value::Integer(9),
                None,
            )
            .unwrap();
        }
        let hint = (next() as usize) % (asize + 2);
        t.len_hint.set(hint as u32);
        let fast = t.len_at_hint();
        let fast_hint = t.len_hint.get();
        t.len_hint.set(hint as u32);
        let slow = t.len(1);
        if let Some(n) = fast {
            decided += 1;
            assert_eq!(n, slow, "values {values:?}, hint {hint}");
            assert_eq!(
                fast_hint,
                t.len_hint.get(),
                "values {values:?}, hint {hint}"
            );
        }
    }
    assert!(decided > 1000, "only {decided} cases decided inline");
}
