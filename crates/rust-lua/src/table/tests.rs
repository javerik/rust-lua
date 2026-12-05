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
    assert!(heap.total_bytes() >= before + 100 * size_of::<Value>());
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
