use super::*;
use crate::heap::{Gc, GcState, StaleHandle, TableMode};
use crate::table::Table;
use crate::value::{LuaFunction, RustFunction, Upvalue, Userdata};
use alloc::format;
use alloc::vec;
use alloc::vec::Vec;

fn roots(registry: Value) -> Roots<'static> {
    Roots {
        registry,
        threads: &[],
        extra: &[],
        running: None,
        shrink_stack_max: None,
    }
}

fn set(heap: &mut Heap, t: Gc<Table>, k: Value, v: Value) {
    heap.table_set(t, k, v).unwrap();
}

#[test]
fn unreachable_objects_are_freed() {
    let mut heap = Heap::default();
    let registry = heap.alloc(Table::new());
    let kept = heap.alloc(Table::new());
    set(&mut heap, registry, Value::Integer(1), Value::Table(kept));
    let garbage = heap.alloc(Table::new());
    let f = LuaFunction::alloc_for_tests(&mut heap);
    let r = heap.alloc(RustFunction::default());
    let u = heap.alloc(Userdata::default());
    let th = heap.alloc(Thread::default());
    let s = heap.new_string(&[b'g'; 100]);

    let freed = heap.full_gc(&roots(Value::Table(registry)));
    // The six objects and the closure's prototype.
    assert_eq!(freed, 7);
    assert!(heap.contains(registry));
    assert!(heap.contains(kept));
    assert_eq!(heap.get(garbage).err(), Some(StaleHandle));
    assert!(!heap.contains(f));
    assert!(!heap.contains(r));
    assert!(!heap.contains(u));
    assert!(!heap.contains(th));
    assert!(!heap.contains(s));
}

#[test]
fn everything_reachable_survives() {
    let mut heap = Heap::default();
    let registry = heap.alloc(Table::new());
    // Through table values and keys, and a metatable.
    let value = heap.alloc(Table::new());
    let key = LuaFunction::alloc_for_tests(&mut heap);
    let key_value = heap.new_string(b"value of a table key");
    let mt = heap.alloc(Table::new());
    let with_mt = heap.alloc(Table::new());
    heap.set_metatable(Value::Table(with_mt), Some(mt)).unwrap();
    let name = heap.new_string(b"name");
    set(
        &mut heap,
        registry,
        Value::String(name),
        Value::Table(value),
    );
    set(
        &mut heap,
        registry,
        Value::LuaFunction(key),
        Value::String(key_value),
    );
    set(
        &mut heap,
        registry,
        Value::Integer(1),
        Value::Table(with_mt),
    );
    // Through a thread stack.
    let on_stack = heap.alloc(Userdata::default());
    let thread = heap.alloc(Thread::from_inner(crate::value::ThreadInner {
        stack: vec![Value::Nil, Value::Userdata(on_stack)],
        top: 2, // both slots are live
        ..crate::value::ThreadInner::default()
    }));
    // Through the extra roots.
    let extra = heap.alloc(RustFunction::default());
    let long = heap.new_string(&[b'x'; 80]);
    let threads = [thread];
    let extras = [
        Value::RustFunction(extra),
        Value::String(long),
        Value::Integer(3),
    ];

    let freed = heap.full_gc(&Roots {
        registry: Value::Table(registry),
        threads: &threads,
        extra: &extras,
        running: None,
        shrink_stack_max: None,
    });
    assert_eq!(freed, 0);
    assert!(heap.contains(value));
    assert!(heap.contains(key));
    assert!(heap.contains(key_value));
    assert!(heap.contains(mt));
    assert!(heap.contains(name));
    assert!(heap.contains(thread));
    assert!(heap.contains(on_stack));
    assert!(heap.contains(extra));
    assert!(heap.contains(long));
}

#[test]
fn cycles_are_freed() {
    let mut heap = Heap::default();
    let a = heap.alloc(Table::new());
    let b = heap.alloc(Table::new());
    set(&mut heap, a, Value::Integer(1), Value::Table(b));
    set(&mut heap, b, Value::Integer(1), Value::Table(a));
    // A table that is its own metatable and key.
    let c = heap.alloc(Table::new());
    heap.set_metatable(Value::Table(c), Some(c)).unwrap();
    set(&mut heap, c, Value::Table(c), Value::Table(c));

    // Reachable, the cycle survives...
    assert_eq!(heap.full_gc(&roots(Value::Table(a))), 1);
    assert!(heap.contains(a) && heap.contains(b));
    assert!(!heap.contains(c));
    // ...unreachable, it is freed.
    assert_eq!(heap.full_gc(&roots(Value::Nil)), 2);
    assert!(!heap.contains(a) && !heap.contains(b));
}

#[test]
fn deep_chain_needs_no_recursion() {
    const DEPTH: usize = 1_000_000;
    let mut heap = Heap::default();
    let head = heap.alloc(Table::new());
    let mut last = head;
    for _ in 1..DEPTH {
        let next = heap.alloc(Table::new());
        set(&mut heap, last, Value::Integer(1), Value::Table(next));
        last = next;
    }
    assert_eq!(heap.full_gc(&roots(Value::Table(head))), 0);
    assert!(heap.contains(last));
    assert_eq!(heap.full_gc(&roots(Value::Nil)), DEPTH);
    assert!(!heap.contains(head));
    assert_eq!(heap.total_bytes(), crate::heap::fixed_bytes());
}

#[test]
fn dead_strings_leave_the_intern_table() {
    let mut heap = Heap::default();
    let registry = heap.alloc(Table::new());
    let kept = heap.new_string(b"kept");
    set(
        &mut heap,
        registry,
        Value::String(kept),
        Value::Boolean(true),
    );
    let old = heap.new_string(b"temporary");
    let fixed = crate::heap::FIXED_STRINGS;
    assert_eq!(heap.interned.len(), fixed + 2);

    heap.full_gc(&roots(Value::Table(registry)));
    // The freed string is unlinked from the intern table during sweep.
    assert_eq!(heap.interned.live_len(&heap.strings), fixed + 1);
    assert_eq!(heap.interned.len(), fixed + 1);
    assert!(!heap.contains(old));
    assert_eq!(heap.new_string(b"kept"), kept);
    // Re-creating a freed string gives a new, working object.
    let new = heap.new_string(b"temporary");
    assert_ne!(new, old);
    assert_eq!(heap.get(new).unwrap().as_bytes(), b"temporary");
    assert_eq!(heap.new_string(b"temporary"), new);
    assert_eq!(heap.get(old).err(), Some(StaleHandle));
}

#[test]
fn byte_accounting_goes_down() {
    let mut heap = Heap::default();
    let registry = heap.alloc(Table::new());
    for i in 0..100 {
        let t = heap.alloc(Table::new());
        set(&mut heap, t, Value::Integer(1), Value::Integer(i));
        let _ = heap.new_string(format!("garbage string {i}").as_bytes());
    }
    let before = heap.total_bytes();
    heap.full_gc(&roots(Value::Table(registry)));
    let after = heap.total_bytes();
    assert!(after < before, "{after} >= {before}");
    assert_eq!(
        after,
        crate::heap::fixed_bytes() + size_of::<Table>() + heap.get(registry).unwrap().heap_bytes()
    );
}

#[test]
fn should_collect_after_pause() {
    let mut heap = Heap::default();
    let registry = heap.alloc(Table::new());
    let mut keep = Vec::new();
    for i in 0..10 {
        keep.push(Value::String(heap.new_string(format!("{i}").as_bytes())));
    }
    let roots = Roots {
        registry: Value::Table(registry),
        threads: &[],
        extra: &keep,
        running: None,
        shrink_stack_max: None,
    };
    heap.full_gc(&roots);
    let live = heap.total_bytes();
    // `setpause` waits for the heap to reach `pause`% (250) of the bytes
    // marked in the cycle that just ended.
    assert!(!heap.should_collect());
    while heap.total_bytes() <= live * 250 / 100 {
        assert!(!heap.should_collect());
        heap.alloc(Table::new());
    }
    assert!(heap.should_collect());
    heap.full_gc(&roots);
    assert!(!heap.should_collect());
    assert_eq!(heap.total_bytes(), live);
}

#[test]
fn stale_roots_and_references_are_ignored() {
    let mut heap = Heap::default();
    let gone = heap.alloc(Table::new());
    let gone_thread = heap.alloc(Thread::default());
    let holder = heap.alloc(Table::new());
    set(&mut heap, holder, Value::Integer(1), Value::Table(gone));
    heap.full_gc(&roots(Value::Nil));
    assert!(!heap.contains(gone) && !heap.contains(holder));
    let threads = [gone_thread];
    let extra = [Value::Table(gone)];
    let freed = heap.full_gc(&Roots {
        registry: Value::Table(holder),
        threads: &threads,
        extra: &extra,
        running: None,
        shrink_stack_max: None,
    });
    assert_eq!(freed, 0);
}

#[test]
fn dead_keys_with_freed_objects_do_not_break_tables() {
    let mut heap = Heap::default();
    let registry = heap.alloc(Table::new());
    let key = heap.new_string(&[b'k'; 60]);
    let obj = heap.alloc(Table::new());
    set(&mut heap, registry, Value::String(key), Value::Integer(1));
    set(&mut heap, registry, Value::Table(obj), Value::Integer(2));
    set(&mut heap, registry, Value::String(key), Value::Nil);
    set(&mut heap, registry, Value::Table(obj), Value::Nil);
    heap.full_gc(&roots(Value::Table(registry)));
    assert!(!heap.contains(key) && !heap.contains(obj));
    // The dead keys hold stale handles now; lookups and traversal work.
    let same = heap.new_string(&[b'k'; 60]);
    assert!(
        heap.table_get(registry, Value::String(same))
            .unwrap()
            .is_nil()
    );
    set(&mut heap, registry, Value::String(same), Value::Integer(3));
    assert!(matches!(
        heap.table_get(registry, Value::String(same)),
        Ok(Value::Integer(3))
    ));
    let mut count = 0;
    let mut k = Value::Nil;
    while let Some((next, _)) = heap.table_next(registry, k).unwrap() {
        count += 1;
        k = next;
    }
    assert_eq!(count, 1);
}

#[test]
fn repeated_collections_reset_colours() {
    let mut heap = Heap::default();
    let registry = heap.alloc(Table::new());
    let child = heap.alloc(Table::new());
    set(&mut heap, registry, Value::Integer(1), Value::Table(child));
    for _ in 0..3 {
        assert_eq!(heap.full_gc(&roots(Value::Table(registry))), 0);
        assert!(heap.tables.color(child).unwrap().is_white());
    }
    set(&mut heap, registry, Value::Integer(1), Value::Nil);
    assert_eq!(heap.full_gc(&roots(Value::Table(registry))), 1);
    assert!(!heap.contains(child));
    // Freed slots are reused with new generations.
    let reused = heap.alloc(Table::new());
    assert_eq!(reused.index(), child.index());
    assert_ne!(reused, child);
}

#[test]
fn closures_keep_their_prototype_and_upvalues() {
    let mut heap = Heap::default();
    let registry = heap.alloc(Table::new());
    let f = LuaFunction::alloc_for_tests(&mut heap);
    let proto = heap.get(f).unwrap().proto;
    // A prototype constant, and a closed upvalue holding a table.
    let k = heap.new_string(&[b'k'; 50]);
    let held = heap.alloc(Table::new());
    let uv = heap.alloc(Upvalue::Closed(Value::Table(held)));
    {
        let data = heap.get(f).unwrap().data.clone();
        let mut constants = data.constants.to_vec();
        constants.push(Value::String(k));
        let mut const_hashes = data.const_hashes.to_vec();
        const_hashes.push(None); // a long string
        let p = heap.protos.get_mut(proto).unwrap();
        p.data = alloc::rc::Rc::new(crate::value::ProtoData::new(
            data.proto.clone(),
            constants.into(),
            const_hashes.into(),
            data.protos.clone(),
        ));
        heap.lua_functions.get_mut(f).unwrap().upvals = vec![uv].into();
    }
    set(
        &mut heap,
        registry,
        Value::Integer(1),
        Value::LuaFunction(f),
    );
    assert_eq!(heap.full_gc(&roots(Value::Table(registry))), 0);
    assert!(heap.contains(proto) && heap.contains(k));
    assert!(heap.contains(uv) && heap.contains(held));

    set(&mut heap, registry, Value::Integer(1), Value::Nil);
    assert_eq!(heap.full_gc(&roots(Value::Table(registry))), 5);
    assert!(!heap.contains(f) && !heap.contains(proto) && !heap.contains(k));
    assert!(!heap.contains(uv) && !heap.contains(held));
}

#[test]
fn open_upvalues_keep_their_thread_and_the_running_thread_is_a_root() {
    let mut heap = Heap::default();
    let th = heap.alloc(Thread::default());
    let uv = heap.alloc(Upvalue::Open {
        thread: th,
        index: 0,
    });
    let on_stack = heap.alloc(Table::new());
    let running = Thread::from_inner(crate::value::ThreadInner {
        stack: vec![Value::Table(on_stack)],
        top: 1,
        open_upvals: vec![(0, uv)],
        ..crate::value::ThreadInner::default()
    });
    let freed = heap.full_gc(&Roots {
        registry: Value::Nil,
        threads: &[],
        extra: &[],
        running: Some(&running),
        shrink_stack_max: None,
    });
    assert_eq!(freed, 0);
    assert!(heap.contains(th) && heap.contains(uv) && heap.contains(on_stack));
    assert_eq!(heap.full_gc(&roots(Value::Nil)), 3);
}

#[test]
fn steps_reach_pause() {
    let mut heap = Heap::default();
    assert_eq!(heap.gc_state(), GcState::Pause);
    let registry = heap.alloc(Table::new());
    let roots = roots(Value::Table(registry));
    heap.full_gc(&roots);
    assert_eq!(heap.gc_state(), GcState::Pause);
    // One step starts a cycle but does not finish it.
    heap.step(&roots);
    assert_ne!(heap.gc_state(), GcState::Pause);
    while heap.gc_state() != GcState::Pause {
        heap.step(&roots);
    }
    assert!(heap.gc.gray.is_empty());
}

#[test]
fn the_collector_names_survive_every_cycle() {
    let mut heap = Heap::default();
    let mode = heap.gc.mode_name.unwrap();
    heap.full_gc(&roots(Value::Nil));
    heap.full_gc(&roots(Value::Nil));
    assert!(heap.contains(mode));
    assert_eq!(heap.new_string(b"__mode"), mode);
}

/// A table with the metatable `{__mode = mode}`.
fn weak_table(heap: &mut Heap, mode: Value) -> Gc<Table> {
    let t = heap.alloc(Table::new());
    let mt = heap.alloc(Table::new());
    let name = heap.new_string(b"__mode");
    set(heap, mt, Value::String(name), mode);
    heap.set_metatable(Value::Table(t), Some(mt)).unwrap();
    t
}

#[test]
fn table_modes_follow_mode_strings() {
    let mut heap = Heap::default();
    let plain = heap.alloc(Table::new());
    assert_eq!(heap.table_mode(plain), TableMode::Strong);
    let cases: [(&[u8], TableMode); 7] = [
        (b"", TableMode::Strong),
        (b"k", TableMode::WeakKeys),
        (b"v", TableMode::WeakValues),
        (b"vk", TableMode::AllWeak),
        (b"\0k", TableMode::Strong),
        (b"v\0k", TableMode::WeakValues),
        (&[b'x'; 60], TableMode::Strong),
    ];
    for (mode, expected) in cases {
        let s = heap.new_string(mode);
        let t = weak_table(&mut heap, Value::String(s));
        assert_eq!(heap.table_mode(t), expected, "{mode:?}");
    }
    // Long strings count too; other values do not.
    let mut long = vec![b'x'; 60];
    long.push(b'k');
    let s = heap.new_string(&long);
    let t = weak_table(&mut heap, Value::String(s));
    assert_eq!(heap.table_mode(t), TableMode::WeakKeys);
    let t = weak_table(&mut heap, Value::Integer(34));
    assert_eq!(heap.table_mode(t), TableMode::Strong);
    // A stale table is strong.
    heap.full_gc(&roots(Value::Nil));
    assert_eq!(heap.table_mode(t), TableMode::Strong);
}

#[test]
fn weak_values_are_cleared_but_strings_stay() {
    let mut heap = Heap::default();
    let v = heap.new_string(b"v");
    let t = weak_table(&mut heap, Value::String(v));
    let kept = heap.alloc(Table::new());
    let dead = heap.alloc(Table::new());
    let s = heap.new_string(&[b's'; 100]);
    let key = heap.new_string(b"key");
    heap.table_set_int(t, 1, Value::Table(dead)).unwrap();
    heap.table_set_int(t, 2, Value::String(s)).unwrap();
    set(&mut heap, t, Value::String(key), Value::Table(dead));
    set(&mut heap, t, Value::Table(kept), Value::Table(kept));
    let registry = heap.alloc(Table::new());
    set(&mut heap, registry, Value::Integer(1), Value::Table(t));
    set(&mut heap, registry, Value::Integer(2), Value::Table(kept));

    heap.full_gc(&roots(Value::Table(registry)));
    assert!(!heap.contains(dead));
    assert!(heap.contains(s));
    assert!(matches!(
        heap.table_get(t, Value::Integer(1)),
        Ok(Value::Nil)
    ));
    assert!(matches!(heap.table_get(t, Value::Integer(2)), Ok(Value::String(x)) if x == s));
    assert!(matches!(heap.table_get(t, Value::Table(kept)), Ok(Value::Table(x)) if x == kept));
    // The cleared entry left a dead key: `next` continues from it.
    assert!(heap.contains(key));
    assert!(heap.table_next(t, Value::String(key)).is_ok());
    assert!(heap.gc.weak.contains(&t));
}

#[test]
fn ephemerons_converge_and_clear_dead_keys() {
    let mut heap = Heap::default();
    let k = heap.new_string(b"k");
    let e1 = weak_table(&mut heap, Value::String(k));
    let e2 = weak_table(&mut heap, Value::String(k));
    let root = heap.alloc(Table::new());
    let a = heap.alloc(Table::new());
    let b = heap.alloc(Table::new());
    let lost = heap.alloc(Table::new());
    let lost_value = heap.alloc(Table::new());
    // root -> a (in e1), a -> b (in e2): `b` is reachable only through `a`,
    // a value of another ephemeron table.
    set(&mut heap, e2, Value::Table(a), Value::Table(b));
    set(&mut heap, e1, Value::Table(root), Value::Table(a));
    set(&mut heap, e1, Value::Table(lost), Value::Table(lost_value));
    let registry = heap.alloc(Table::new());
    for (i, x) in [e1, e2, root].into_iter().enumerate() {
        heap.table_set_int(registry, i as i64 + 1, Value::Table(x))
            .unwrap();
    }

    heap.full_gc(&roots(Value::Table(registry)));
    assert!(heap.contains(a) && heap.contains(b));
    assert!(!heap.contains(lost) && !heap.contains(lost_value));
    assert!(matches!(heap.table_get(e2, Value::Table(a)), Ok(Value::Table(x)) if x == b));
    assert_eq!(
        heap.table_next(e1, Value::Nil)
            .unwrap()
            .map(|(k, _)| k.gc_ref()),
        Some(Value::Table(root).gc_ref())
    );

    // Without `root`, the whole chain goes.
    heap.table_set_int(registry, 3, Value::Nil).unwrap();
    heap.full_gc(&roots(Value::Table(registry)));
    assert!(!heap.contains(root) && !heap.contains(a) && !heap.contains(b));
    assert!(heap.table_next(e1, Value::Nil).unwrap().is_none());
    assert!(heap.table_next(e2, Value::Nil).unwrap().is_none());
}

#[test]
fn all_weak_tables_keep_only_their_metatable() {
    let mut heap = Heap::default();
    let kv = heap.new_string(b"kv");
    let t = weak_table(&mut heap, Value::String(kv));
    let mt = heap.get(t).unwrap().metatable().unwrap();
    let x = heap.alloc(Table::new());
    set(&mut heap, t, Value::Table(x), Value::Integer(1));
    heap.table_set_int(t, 1, Value::Table(x)).unwrap();
    heap.full_gc(&roots(Value::Table(t)));
    assert!(heap.contains(mt));
    assert!(!heap.contains(x));
    assert!(heap.table_next(t, Value::Nil).unwrap().is_none());
    assert_eq!(heap.gc.all_weak, vec![t]);
}

#[test]
fn barrier_aware_setters_store() {
    let mut heap = Heap::default();
    let t = heap.alloc(Table::new());
    let mt = heap.alloc(Table::new());
    heap.table_set_int(t, 1, Value::Table(mt)).unwrap();
    assert!(matches!(heap.table_get(t, Value::Integer(1)), Ok(Value::Table(x)) if x == mt));

    assert_eq!(heap.set_metatable(Value::Table(t), Some(mt)), Ok(true));
    assert_eq!(heap.get(t).unwrap().metatable(), Some(mt));
    let u = heap.alloc(Userdata::default());
    assert_eq!(heap.set_metatable(Value::Userdata(u), Some(mt)), Ok(true));
    assert_eq!(heap.get(u).unwrap().metatable, Some(mt));
    let s = heap.new_string(b"s");
    assert_eq!(heap.set_metatable(Value::String(s), Some(mt)), Ok(false));
    assert_eq!(heap.set_user_value(u, 1, Value::Nil), Ok(false));

    let closed = heap.alloc(Upvalue::Closed(Value::Nil));
    assert_eq!(heap.upvalue_set(closed, Value::Integer(4)), Ok(None));
    assert!(matches!(
        heap.get(closed),
        Ok(Upvalue::Closed(Value::Integer(4)))
    ));
    let th = heap.alloc(Thread::default());
    let open = heap.alloc(Upvalue::Open {
        thread: th,
        index: 3,
    });
    assert_eq!(heap.upvalue_set(open, Value::Integer(5)), Ok(Some((th, 3))));
    heap.close_upvalue(open, Value::Integer(6)).unwrap();
    assert!(matches!(
        heap.get(open),
        Ok(Upvalue::Closed(Value::Integer(6)))
    ));

    // Stale handles are errors, never panics.
    heap.full_gc(&roots(Value::Nil));
    assert_eq!(heap.set_metatable(Value::Table(t), None), Err(StaleHandle));
    assert_eq!(
        heap.table_set_int(t, 1, Value::Nil),
        Err(crate::table::TableError::Stale)
    );
    assert_eq!(heap.close_upvalue(open, Value::Nil), Err(StaleHandle));
}

/// A finalizable object in `fin_objects` moves to `to_be_finalized` when a
/// collection finds it white (`separatetobefnz`).
#[test]
fn finalizable_objects_are_separated_when_white() {
    let mut heap = Heap::default();
    let gc_name = heap.gc.gc_name.expect("__gc is interned");
    let mt = heap.alloc(Table::new());
    heap.table_set(mt, Value::String(gc_name), Value::Integer(1))
        .unwrap();
    let t = heap.alloc(Table::new());
    heap.check_finalizer(GcRef::Table(t), Some(mt));
    assert!(
        heap.gc.fin_objects.contains(&GcRef::Table(t)),
        "the object is marked for finalization"
    );
    heap.separate_to_be_finalized(false);
    assert!(heap.gc.fin_objects.is_empty(), "the list is drained");
    assert!(
        heap.gc.to_be_finalized.contains(&GcRef::Table(t)),
        "the white object waits for its finalizer"
    );
}

/// An object is marked for finalization once (`tofinalize`), also while
/// it waits for its finalizer; taking it off the queue clears the mark, and
/// nothing is marked while the state closes.
#[test]
fn objects_are_marked_for_finalization_once() {
    let mut heap = Heap::default();
    let gc_name = heap.gc.gc_name.expect("__gc is interned");
    let mt = heap.alloc(Table::new());
    heap.table_set(mt, Value::String(gc_name), Value::Integer(1))
        .unwrap();
    let t = GcRef::Table(heap.alloc(Table::new()));
    heap.check_finalizer(t, Some(mt));
    heap.check_finalizer(t, Some(mt));
    assert_eq!(heap.gc.fin_objects, [t]);
    heap.separate_to_be_finalized(true);
    heap.check_finalizer(t, Some(mt));
    assert!(
        heap.gc.fin_objects.is_empty(),
        "a waiting object is still marked"
    );
    assert_eq!(heap.pop_to_be_finalized(), Some(t));
    heap.check_finalizer(t, Some(mt));
    assert_eq!(heap.gc.fin_objects, [t], "its finalizer may mark it again");
    let u = GcRef::Table(heap.alloc(Table::new()));
    heap.separate_all_for_close();
    heap.check_finalizer(u, Some(mt));
    assert_eq!(heap.gc.to_be_finalized, [t]);
    assert!(heap.gc.fin_objects.is_empty(), "nothing is marked at close");
}

/// A full collection runs `separatetobefnz` in its atomic phase, so an
/// unreachable finalizable object ends up in `to_be_finalized`.
#[test]
fn full_gc_separates_unreachable_finalizable_objects() {
    let mut heap = Heap::default();
    let gc_name = heap.gc.gc_name.expect("__gc is interned");
    let mt = heap.alloc(Table::new());
    heap.table_set(mt, Value::String(gc_name), Value::Integer(1))
        .unwrap();
    let t = heap.alloc(Table::new());
    heap.set_metatable(Value::Table(t), Some(mt)).unwrap();
    heap.check_finalizer(GcRef::Table(t), Some(mt));
    assert!(heap.gc.fin_objects.contains(&GcRef::Table(t)));
    // Nothing roots the object: the collection must separate it.
    let roots = roots(Value::Nil);
    heap.full_gc(&roots);
    assert!(
        heap.gc.to_be_finalized.contains(&GcRef::Table(t)),
        "the unreachable object waits for its finalizer"
    );
}

/// Runs bounded steps until `t` is black. The collector is then still in
/// propagate, the state in which the write barriers must hold the
/// tri-colour invariant.
fn step_until_black(heap: &mut Heap, roots: &Roots<'_>, t: Gc<Table>) {
    for _ in 0..1000 {
        if heap.tables.color(t) == Ok(Color::Black) {
            assert_eq!(heap.gc_state(), GcState::Propagate);
            return;
        }
        heap.step_once(roots);
    }
    panic!("the table was never blackened");
}

/// Runs bounded steps until propagation has traversed `r` and queued it for
/// the atomic phase (`grayagain`), as it does with threads and weak tables.
/// It stays gray there, so a backward barrier does not queue it again.
fn step_until_queued_again(heap: &mut Heap, roots: &Roots<'_>, r: crate::heap::GcRef) {
    for _ in 0..1000 {
        if heap.gc.gray_again.gray.contains(&r) {
            assert_eq!(heap.gc_state(), GcState::Propagate);
            assert_eq!(heap.color_of(r), Some(Color::Gray));
            return;
        }
        heap.step_once(roots);
    }
    panic!("{r:?} was never queued for the atomic phase");
}

/// Runs bounded steps until the current cycle finishes.
fn finish_steps(heap: &mut Heap, roots: &Roots<'_>) {
    for _ in 0..100_000 {
        if heap.gc_state() == GcState::Pause {
            return;
        }
        heap.step_once(roots);
    }
    panic!("the cycle never finished");
}

#[test]
fn barrier_back_keeps_a_stored_value_alive() {
    let mut heap = Heap::default();
    let registry = heap.alloc(Table::new());
    let holder = heap.alloc(Table::new());
    set(&mut heap, registry, Value::Integer(1), Value::Table(holder));
    // Allocated before the cycle and not a root: white when marking starts.
    let victim = heap.alloc(Table::new());
    let roots = roots(Value::Table(registry));
    step_until_black(&mut heap, &roots, holder);
    assert_eq!(heap.tables.color(victim), Ok(heap.gc.current_white));
    set(&mut heap, holder, Value::Integer(2), Value::Table(victim));
    // The backward barrier put the table back on the gray-again list.
    assert_eq!(heap.tables.color(holder), Ok(Color::Gray));
    finish_steps(&mut heap, &roots);
    assert!(heap.contains(victim), "the barrier lost a live value");
    assert!(matches!(
        heap.table_get(holder, Value::Integer(2)),
        Ok(Value::Table(v)) if v == victim
    ));
}

#[test]
fn barrier_back_keeps_a_stored_key_alive() {
    let mut heap = Heap::default();
    let registry = heap.alloc(Table::new());
    let holder = heap.alloc(Table::new());
    set(&mut heap, registry, Value::Integer(1), Value::Table(holder));
    let victim = heap.alloc(Table::new());
    let roots = roots(Value::Table(registry));
    step_until_black(&mut heap, &roots, holder);
    assert_eq!(heap.tables.color(victim), Ok(heap.gc.current_white));
    set(&mut heap, holder, Value::Table(victim), Value::Integer(1));
    assert_eq!(heap.tables.color(holder), Ok(Color::Gray));
    finish_steps(&mut heap, &roots);
    assert!(heap.contains(victim), "the barrier lost a live key");
    assert!(matches!(
        heap.table_get(holder, Value::Table(victim)),
        Ok(Value::Integer(1))
    ));
}

#[test]
fn barrier_keeps_a_new_metatable_alive() {
    let mut heap = Heap::default();
    let registry = heap.alloc(Table::new());
    let holder = heap.alloc(Table::new());
    set(&mut heap, registry, Value::Integer(1), Value::Table(holder));
    let mt = heap.alloc(Table::new());
    let roots = roots(Value::Table(registry));
    step_until_black(&mut heap, &roots, holder);
    assert_eq!(heap.set_metatable(Value::Table(holder), Some(mt)), Ok(true));
    finish_steps(&mut heap, &roots);
    assert!(heap.contains(mt), "the forward barrier lost the metatable");
    assert_eq!(heap.get(holder).unwrap().metatable(), Some(mt));
}

#[test]
fn barrier_keeps_a_user_value_alive() {
    let mut heap = Heap::default();
    let registry = heap.alloc(Table::new());
    let holder = heap.alloc(Userdata {
        user_values: vec![Value::Nil].into_boxed_slice(),
        ..Userdata::default()
    });
    set(
        &mut heap,
        registry,
        Value::Integer(1),
        Value::Userdata(holder),
    );
    // Allocated before the cycle and not a root: white when marking starts.
    let victim = heap.alloc(Table::new());
    let roots = roots(Value::Table(registry));
    let holder_ref = crate::heap::GcRef::Userdata(holder);
    for _ in 0..1000 {
        if heap.color_of(holder_ref) == Some(Color::Black) {
            break;
        }
        heap.step_once(&roots);
    }
    assert_eq!(heap.color_of(holder_ref), Some(Color::Black));
    assert_eq!(heap.gc_state(), GcState::Propagate);
    assert_eq!(heap.tables.color(victim), Ok(heap.gc.current_white));
    assert_eq!(
        heap.set_user_value(holder, 1, Value::Table(victim)),
        Ok(true)
    );
    // The backward barrier queued the holder again (`luaC_barrierback`,
    // as `lua_setiuservalue`).
    assert_eq!(heap.color_of(holder_ref), Some(Color::Gray));
    assert!(heap.gc.gray_again.gray.contains(&holder_ref));
    finish_steps(&mut heap, &roots);
    assert!(
        heap.contains(victim),
        "the backward barrier lost a user value"
    );
    assert!(matches!(
        heap.user_value(holder, 1),
        Ok(Some(Value::Table(v))) if v == victim
    ));
}

#[test]
fn barrier_keeps_an_upvalue_value_alive() {
    let mut heap = Heap::default();
    let registry = heap.alloc(Table::new());
    let holder = heap.alloc(Table::new());
    set(&mut heap, registry, Value::Integer(1), Value::Table(holder));
    let uv = heap.alloc(Upvalue::Closed(Value::Nil));
    let victim = heap.alloc(Table::new());
    let roots = roots(Value::Table(registry));
    step_until_black(&mut heap, &roots, holder);
    // Nothing traces this upvalue; make it black as if a closure had.
    heap.set_color(crate::heap::GcRef::Upvalue(uv), Color::Black);
    assert_eq!(heap.upvalue_set(uv, Value::Table(victim)), Ok(None));
    assert_eq!(
        heap.color_of(crate::heap::GcRef::Table(victim)),
        Some(Color::Gray)
    );
    finish_steps(&mut heap, &roots);
    assert!(heap.contains(victim), "the forward barrier lost an upvalue");
}

#[test]
fn interleaved_mutation_and_steps_free_nothing_live() {
    let mut heap = Heap::default();
    let registry = heap.alloc(Table::new());
    let holder = heap.alloc(Table::new());
    set(&mut heap, registry, Value::Integer(1), Value::Table(holder));
    let roots = roots(Value::Table(registry));
    let mut kept = Vec::new();
    for i in 0..200 {
        // Garbage that must die.
        heap.alloc(Table::new());
        heap.step_once(&roots);
        // A value the holder must keep alive across the running cycle.
        let value = heap.alloc(Table::new());
        set(&mut heap, holder, Value::Integer(i), Value::Table(value));
        kept.push(value);
        heap.step_once(&roots);
    }
    finish_steps(&mut heap, &roots);
    for (i, &value) in kept.iter().enumerate() {
        assert!(heap.contains(value), "value {i} was freed");
        assert!(
            matches!(
                heap.table_get(holder, Value::Integer(i as i64)),
                Ok(Value::Table(v)) if v == value
            ),
            "value {i} is no longer in the holder"
        );
    }
}

#[test]
fn a_thread_is_traversed_again_at_the_atomic_phase() {
    let mut heap = Heap::default();
    let registry = heap.alloc(Table::new());
    let thread = heap.alloc(Thread::from_inner(crate::value::ThreadInner {
        stack: vec![Value::Nil],
        top: 1, // slot 0 is live (a local of a suspended frame)
        ..crate::value::ThreadInner::default()
    }));
    set(
        &mut heap,
        registry,
        Value::Integer(1),
        Value::Thread(thread),
    );
    let victim = heap.alloc(Table::new());
    let roots = roots(Value::Table(registry));
    step_until_queued_again(&mut heap, &roots, crate::heap::GcRef::Thread(thread));
    // A store into the stack of a thread that is not running, as an open
    // upvalue of a suspended coroutine does. Only the atomic phase's second
    // traversal can find it.
    heap.get_mut(thread).unwrap().stack[0] = Value::Table(victim);
    finish_steps(&mut heap, &roots);
    assert!(
        heap.contains(victim),
        "the thread's stack lost a live value"
    );
}

#[test]
fn the_pause_parameter_controls_the_next_cycle() {
    let mut heap = Heap::default();
    let registry = heap.alloc(Table::new());
    let roots = roots(Value::Table(registry));
    // The default 250% leaves room for the heap to grow.
    let _ = heap.set_gc_param(param::PAUSE, 250);
    heap.full_gc(&roots);
    assert!(!heap.should_collect());
    // At 100% the marked bytes are the threshold, so the cycle is due as
    // soon as it ends.
    let _ = heap.set_gc_param(param::PAUSE, 100);
    heap.full_gc(&roots);
    assert!(heap.should_collect());
}

#[test]
fn a_weak_table_changed_while_marking_is_traversed_again() {
    let mut heap = Heap::default();
    let registry = heap.alloc(Table::new());
    let weak = heap.alloc(Table::new());
    let mt = heap.alloc(Table::new());
    let mode_name = heap.gc.mode_name.unwrap();
    let mode = heap.new_string(b"v");
    set(&mut heap, mt, Value::String(mode_name), Value::String(mode));
    assert_eq!(heap.set_metatable(Value::Table(weak), Some(mt)), Ok(true));
    set(&mut heap, registry, Value::Integer(1), Value::Table(weak));
    let victim = heap.alloc(Table::new());
    let roots = roots(Value::Table(registry));
    let r = crate::heap::GcRef::Table(weak);
    step_until_queued_again(&mut heap, &roots, r);
    // A store through the barrier finds the table gray and does not queue
    // it a second time.
    let other = heap.alloc(Table::new());
    set(&mut heap, weak, Value::Integer(3), Value::Table(other));
    assert_eq!(
        heap.gc.gray_again.gray.iter().filter(|&&q| q == r).count(),
        1
    );
    // Change the table behind the barrier's back: only the atomic phase's
    // second traversal of a weak table can see this entry.
    {
        let strings = &heap.strings;
        heap.tables
            .get_mut(weak)
            .unwrap()
            .set(strings, Value::Integer(2), Value::Table(victim))
            .unwrap();
    }
    finish_steps(&mut heap, &roots);
    assert!(!heap.contains(victim));
    assert!(matches!(
        heap.table_get(weak, Value::Integer(2)),
        Ok(Value::Nil)
    ));
}

#[test]
fn marking_keeps_up_with_allocation() {
    // With the default parameters, `lua5.5` peaks at about 2.7 times the
    // live heap while it allocates garbage next to a large live set. A step
    // that counted its work in bytes instead of slots peaked at almost 6.
    let mut heap = Heap::default();
    let registry = heap.alloc(Table::new());
    for i in 0..20_000 {
        let t = heap.alloc(Table::new());
        set(&mut heap, t, Value::Integer(1), Value::Integer(i));
        set(&mut heap, registry, Value::Integer(i), Value::Table(t));
    }
    let roots = roots(Value::Table(registry));
    heap.full_gc(&roots);
    let live = heap.total_bytes();
    let mut peak = live;
    for i in 0..400_000 {
        let t = heap.alloc(Table::new());
        set(&mut heap, t, Value::Integer(1), Value::Integer(i));
        if heap.should_collect() {
            heap.step(&roots);
        }
        peak = peak.max(heap.total_bytes());
    }
    let ratio = peak as f64 / live as f64;
    assert!(
        ratio < 3.5,
        "the heap peaked at {ratio:.2} times its live size"
    );
}

#[test]
fn a_full_collection_while_marking_starts_over() {
    let mut heap = Heap::default();
    let registry = heap.alloc(Table::new());
    let holder = heap.alloc(Table::new());
    set(&mut heap, registry, Value::Integer(1), Value::Table(holder));
    let garbage = heap.alloc(Table::new());
    let roots = roots(Value::Table(registry));
    // Stop in the middle of marking, with the holder black.
    step_until_black(&mut heap, &roots, holder);
    let kept = heap.alloc(Table::new());
    set(&mut heap, holder, Value::Integer(1), Value::Table(kept));
    // `fullinc` sweeps the abandoned marks away and then runs a whole
    // cycle, which frees the garbage and keeps everything reachable.
    assert_eq!(heap.full_gc(&roots), 1);
    assert_eq!(heap.gc_state(), GcState::Pause);
    assert!(!heap.contains(garbage));
    assert!(heap.contains(kept));
    assert!(heap.tables.color(holder).unwrap().is_white());
}

// Generational mode (#44). The ages are what `T.gcage` reports in the
// official `gengc.lua`.

use crate::heap::{Age, GcKind, GcRef};

/// Enters generational mode as `collectgarbage("generational")` does from
/// a fresh heap (`entergen`).
///
/// The heaps of these tests are tiny, so a few bytes that become old would
/// exceed `minormajor`% of them and shift to major collections; the helper
/// turns that off (`minormajor` 0), except where a test turns it back on.
fn enter_gen(heap: &mut Heap, roots: &Roots<'_>) {
    heap.set_gc_param(super::param::MINORMAJOR, 0);
    assert!(heap.run_until(GcState::Pause, roots));
    heap.enter_gen(roots);
    assert_eq!(heap.gc_kind(), GcKind::GenMinor);
    assert_eq!(heap.gc_state(), GcState::Propagate);
}

fn age(heap: &Heap, r: GcRef) -> Age {
    heap.age_of(r).expect("live object")
}

#[test]
fn entering_generational_mode_makes_survivors_old() {
    let mut heap = Heap::default();
    let registry = heap.alloc(Table::new());
    let kept = heap.alloc(Table::new());
    set(&mut heap, registry, Value::Integer(1), Value::Table(kept));
    let garbage = heap.alloc(Table::new());
    let thread = heap.alloc(Thread::default());
    set(
        &mut heap,
        registry,
        Value::Integer(2),
        Value::Thread(thread),
    );
    let roots = roots(Value::Table(registry));
    enter_gen(&mut heap, &roots);
    assert!(!heap.contains(garbage));
    for r in [GcRef::Table(registry), GcRef::Table(kept)] {
        assert_eq!(age(&heap, r), Age::Old);
        assert_eq!(heap.color_of(r), Some(Color::Black));
    }
    // Threads stay gray on the gray-again list: their stacks have no
    // barrier, so every minor collection traverses them.
    assert_eq!(age(&heap, GcRef::Thread(thread)), Age::Old);
    assert_eq!(heap.color_of(GcRef::Thread(thread)), Some(Color::Gray));
    assert!(heap.gc.gray_again.gray.contains(&GcRef::Thread(thread)));
}

#[test]
fn minor_collections_free_young_garbage_only() {
    let mut heap = Heap::default();
    let registry = heap.alloc(Table::new());
    let old = heap.alloc(Table::new());
    set(&mut heap, registry, Value::Integer(1), Value::Table(old));
    let roots = roots(Value::Table(registry));
    enter_gen(&mut heap, &roots);
    // `old` becomes garbage, and a new object is garbage from the start.
    set(&mut heap, registry, Value::Integer(1), Value::Nil);
    let young = heap.alloc(Table::new());
    heap.young_collection(&roots);
    assert!(!heap.contains(young));
    // A minor collection never frees an old object.
    assert!(heap.contains(old));
    heap.young_collection(&roots);
    assert!(heap.contains(old));
    // A full collection (`fullgen`) does.
    heap.minor_to_inc(GcKind::Incremental);
    enter_gen(&mut heap, &roots);
    assert!(!heap.contains(old));
}

#[test]
fn young_objects_age_through_minor_collections() {
    let mut heap = Heap::default();
    let registry = heap.alloc(Table::new());
    let roots = roots(Value::Table(registry));
    enter_gen(&mut heap, &roots);
    let t = heap.alloc(Table::new());
    let r = GcRef::Table(t);
    assert_eq!(age(&heap, r), Age::New);
    set(&mut heap, registry, Value::Integer(1), Value::Table(t));
    heap.young_collection(&roots);
    assert_eq!(age(&heap, r), Age::Survival);
    assert!(heap.color_of(r).is_some_and(Color::is_white));
    heap.young_collection(&roots);
    assert_eq!(age(&heap, r), Age::Old1);
    assert_eq!(heap.color_of(r), Some(Color::Black));
    heap.young_collection(&roots);
    assert_eq!(age(&heap, r), Age::Old);
    assert_eq!(heap.color_of(r), Some(Color::Black));
}

#[test]
fn table_barrier_evolves_correctly() {
    // `gengc.lua`: U[1] = {x = {234}} on an old U.
    let mut heap = Heap::default();
    let registry = heap.alloc(Table::new());
    let u = heap.alloc(Table::new());
    set(&mut heap, registry, Value::Integer(1), Value::Table(u));
    let roots = roots(Value::Table(registry));
    enter_gen(&mut heap, &roots);
    let (ur, inner) = (GcRef::Table(u), heap.alloc(Table::new()));
    let leaf = heap.alloc(Table::new());
    set(&mut heap, inner, Value::Integer(1), Value::Table(leaf));
    set(&mut heap, u, Value::Integer(1), Value::Table(inner));
    assert_eq!(age(&heap, ur), Age::Touched1);
    assert_eq!(heap.color_of(ur), Some(Color::Gray));
    assert_eq!(age(&heap, GcRef::Table(inner)), Age::New);
    heap.young_collection(&roots);
    assert_eq!(age(&heap, ur), Age::Touched2);
    assert_eq!(heap.color_of(ur), Some(Color::Black));
    assert_eq!(age(&heap, GcRef::Table(inner)), Age::Survival);
    heap.young_collection(&roots);
    assert_eq!(age(&heap, ur), Age::Old);
    assert_eq!(age(&heap, GcRef::Table(inner)), Age::Old1);
    assert!(heap.contains(leaf));
    assert!(matches!(
        heap.table_get(inner, Value::Integer(1)),
        Ok(Value::Table(t)) if t == leaf
    ));
}

#[test]
fn a_touched2_table_touched_again_is_not_queued_twice() {
    let mut heap = Heap::default();
    let registry = heap.alloc(Table::new());
    let u = heap.alloc(Table::new());
    set(&mut heap, registry, Value::Integer(1), Value::Table(u));
    let roots = roots(Value::Table(registry));
    enter_gen(&mut heap, &roots);
    let first = heap.alloc(Table::new());
    set(&mut heap, u, Value::Integer(1), Value::Table(first));
    heap.young_collection(&roots);
    assert_eq!(age(&heap, GcRef::Table(u)), Age::Touched2);
    // Still on the gray-again list: the barrier only turns it gray.
    let second = heap.alloc(Table::new());
    set(&mut heap, u, Value::Integer(2), Value::Table(second));
    assert_eq!(age(&heap, GcRef::Table(u)), Age::Touched1);
    let queued = |heap: &Heap| {
        heap.gc
            .gray_again
            .gray
            .iter()
            .filter(|&&r| r == GcRef::Table(u))
            .count()
    };
    assert_eq!(queued(&heap), 1);
    heap.young_collection(&roots);
    assert_eq!(queued(&heap), 1);
    assert!(heap.contains(first));
    assert!(heap.contains(second));
}

#[test]
fn forward_barrier_makes_a_young_object_old0() {
    // `gengc.lua`: setmetatable(old, {}) makes the new metatable `old0`.
    let mut heap = Heap::default();
    let registry = heap.alloc(Table::new());
    let old = heap.alloc(Table::new());
    set(&mut heap, registry, Value::Integer(1), Value::Table(old));
    let roots = roots(Value::Table(registry));
    enter_gen(&mut heap, &roots);
    let mt = heap.alloc(Table::new());
    let inner = heap.alloc(Table::new());
    set(&mut heap, mt, Value::Integer(1), Value::Table(inner));
    heap.set_metatable(Value::Table(old), Some(mt)).unwrap();
    assert_eq!(age(&heap, GcRef::Table(mt)), Age::Old0);
    heap.young_collection(&roots);
    assert_eq!(age(&heap, GcRef::Table(mt)), Age::Old1);
    // `old0` objects may point to young ones: `inner` survived.
    assert_eq!(age(&heap, GcRef::Table(inner)), Age::Survival);
    heap.young_collection(&roots);
    assert_eq!(age(&heap, GcRef::Table(mt)), Age::Old);
    // `markold` traversed the `old1` metatable, so `inner` survived again.
    assert_eq!(age(&heap, GcRef::Table(inner)), Age::Old1);
    heap.young_collection(&roots);
    assert!(heap.contains(inner));
}

#[test]
fn userdata_barrier_evolves_correctly() {
    // `gengc.lua` (with `T`): debug.setuservalue(U, {x = {234}}) on an old
    // userdata makes it `touched1`, as `lua_setiuservalue` uses the
    // backward barrier.
    let mut heap = Heap::default();
    let registry = heap.alloc(Table::new());
    let u = heap.alloc(Userdata {
        user_values: vec![Value::Nil].into_boxed_slice(),
        ..Userdata::default()
    });
    set(&mut heap, registry, Value::Integer(1), Value::Userdata(u));
    let roots = roots(Value::Table(registry));
    enter_gen(&mut heap, &roots);
    let value = heap.alloc(Table::new());
    assert_eq!(heap.set_user_value(u, 1, Value::Table(value)), Ok(true));
    let ur = GcRef::Userdata(u);
    assert_eq!(age(&heap, ur), Age::Touched1);
    assert_eq!(age(&heap, GcRef::Table(value)), Age::New);
    heap.young_collection(&roots);
    assert_eq!(age(&heap, ur), Age::Touched2);
    assert_eq!(age(&heap, GcRef::Table(value)), Age::Survival);
    heap.young_collection(&roots);
    assert_eq!(age(&heap, ur), Age::Old);
    assert_eq!(age(&heap, GcRef::Table(value)), Age::Old1);
    assert!(matches!(
        heap.user_value(u, 1),
        Ok(Some(Value::Table(t))) if t == value
    ));
}

#[test]
fn all_weak_table_ends_black_after_being_touched() {
    // `gengc.lua` (bug introduced in commit 9cf3299fa).
    let mut heap = Heap::default();
    let registry = heap.alloc(Table::new());
    let kv = Value::String(heap.new_string(b"kv"));
    let t = weak_table(&mut heap, kv);
    set(&mut heap, registry, Value::Integer(1), Value::Table(t));
    let roots = roots(Value::Table(registry));
    enter_gen(&mut heap, &roots);
    let tr = GcRef::Table(t);
    assert_eq!(age(&heap, tr), Age::Old);
    let v = heap.alloc(Table::new());
    set(&mut heap, t, Value::Integer(1), Value::Table(v));
    assert_eq!(age(&heap, tr), Age::Touched1);
    assert_eq!(heap.color_of(tr), Some(Color::Gray));
    heap.young_collection(&roots);
    assert_eq!(age(&heap, tr), Age::Touched2);
    assert_eq!(heap.color_of(tr), Some(Color::Black));
    heap.young_collection(&roots);
    assert_eq!(age(&heap, tr), Age::Old);
    assert_eq!(heap.color_of(tr), Some(Color::Black));
    // Black, so this store hits the barrier and the entry is cleared.
    let v = heap.alloc(Table::new());
    set(&mut heap, t, Value::Integer(1), Value::Table(v));
    heap.young_collection(&roots);
    assert!(matches!(
        heap.table_get(t, Value::Integer(1)),
        Ok(Value::Nil)
    ));
}

#[test]
fn an_old_thread_is_traversed_by_every_minor_collection() {
    let mut heap = Heap::default();
    let registry = heap.alloc(Table::new());
    let thread = heap.alloc(Thread::from_inner(crate::value::ThreadInner {
        stack: vec![Value::Nil],
        top: 1, // slot 0 is live (a local of a suspended frame)
        ..crate::value::ThreadInner::default()
    }));
    set(
        &mut heap,
        registry,
        Value::Integer(1),
        Value::Thread(thread),
    );
    let roots = roots(Value::Table(registry));
    enter_gen(&mut heap, &roots);
    for _ in 0..3 {
        // The stack changes without a barrier.
        let young = heap.alloc(Table::new());
        heap.get_mut(thread).unwrap().stack[0] = Value::Table(young);
        heap.young_collection(&roots);
        assert!(heap.contains(young));
        assert!(heap.gc.gray_again.gray.contains(&GcRef::Thread(thread)));
    }
}

#[test]
fn finalizable_young_objects_are_separated_by_a_minor_collection() {
    let mut heap = Heap::default();
    let registry = heap.alloc(Table::new());
    let roots = roots(Value::Table(registry));
    enter_gen(&mut heap, &roots);
    let gc_name = Value::String(heap.new_string(b"__gc"));
    let mt = heap.alloc(Table::new());
    set(&mut heap, mt, gc_name, Value::Boolean(true));
    let obj = heap.alloc(Table::new());
    heap.set_metatable(Value::Table(obj), Some(mt)).unwrap();
    heap.check_finalizer(GcRef::Table(obj), Some(mt));
    heap.young_collection(&roots);
    // Resurrected for its finalizer, with its metatable.
    assert!(heap.contains(obj));
    assert!(heap.contains(mt));
    assert_eq!(heap.pop_to_be_finalized(), Some(GcRef::Table(obj)));
}

#[test]
fn minor_collections_shift_to_major_and_back() {
    let mut heap = Heap::default();
    let registry = heap.alloc(Table::new());
    let roots = roots(Value::Table(registry));
    enter_gen(&mut heap, &roots);
    heap.set_gc_param(super::param::MINORMAJOR, 70);
    // Many bytes that become old: past `minormajor`% of the base.
    let keep = heap.alloc(Table::new());
    set(&mut heap, registry, Value::Integer(1), Value::Table(keep));
    for i in 1..=2000 {
        let t = heap.alloc(Table::new());
        set(&mut heap, keep, Value::Integer(i), Value::Table(t));
    }
    let mut shifted = false;
    for _ in 0..4 {
        heap.step(&roots);
        if heap.gc_kind() == GcKind::GenMajor {
            shifted = true;
            break;
        }
    }
    assert!(shifted, "no shift to major collections");
    // The old tables become garbage: the next major collection frees much
    // more than `majorminor`% of what was added, and returns to minor
    // collections at its atomic step.
    set(&mut heap, registry, Value::Integer(1), Value::Nil);
    let mut back = false;
    for _ in 0..10_000 {
        heap.step(&roots);
        if heap.gc_kind() == GcKind::GenMinor {
            back = true;
            break;
        }
    }
    assert!(back, "no return to minor collections");
    assert!(!heap.contains(keep));
    assert_eq!(heap.gc_state(), GcState::Propagate);
}

/// A short string that the current cycle found dead, but that the sweep has
/// not freed yet, is resurrected when it is interned again (`changewhite`
/// in `internshrstr`), and survives the sweep (#86).
#[test]
fn a_dead_unswept_string_is_resurrected_by_new_string() {
    let mut heap = Heap::default();
    let registry = heap.alloc(Table::new());
    let roots = roots(Value::Table(registry));
    let s = heap.new_string(b"resurrect me");
    // Step until the atomic phase is over: the white has flipped, `s` (not
    // reachable) is dead but the strings are not swept yet.
    for _ in 0..100_000 {
        if heap.gc_state() == GcState::SwpAllGc {
            break;
        }
        heap.step_once(&roots);
    }
    assert_eq!(heap.gc_state(), GcState::SwpAllGc);
    let dead = heap.gc.current_white.other_white();
    assert_eq!(heap.strings.color(s), Ok(dead));
    // Found again: the same object, now with the current white.
    assert_eq!(heap.new_string(b"resurrect me"), s);
    assert_eq!(heap.strings.color(s), Ok(heap.gc.current_white));
    // Keep it reachable from now on, and finish the cycle: it survives.
    set(&mut heap, registry, Value::Integer(1), Value::String(s));
    finish_steps(&mut heap, &roots);
    assert!(heap.contains(s));
}

/// Entries of freed strings are dropped when the table is rebuilt and when
/// a cycle ends with a sparse table; a churn of short strings does not make
/// the table grow without bound (#86).
#[test]
fn stale_intern_entries_are_purged() {
    let mut heap = Heap::default();
    let registry = heap.alloc(Table::new());
    let roots = roots(Value::Table(registry));
    let fixed = crate::heap::FIXED_STRINGS;
    let mut max_capacity = 0;
    for round in 0..40 {
        for i in 0..200 {
            heap.new_string(alloc::format!("churn-{round}-{i}").as_bytes());
        }
        heap.full_gc(&roots);
        max_capacity = max_capacity.max(heap.interned.capacity());
        assert_eq!(heap.interned.live_len(&heap.strings), fixed);
    }
    // 200 strings per round at most are live between collections.
    assert!(max_capacity <= 2048, "{max_capacity}");
    // A full collection with a sparse table shrinks it and drops the stale
    // entries.
    for i in 0..3000 {
        heap.new_string(alloc::format!("big-{i}").as_bytes());
    }
    let big = heap.interned.capacity();
    heap.full_gc(&roots);
    assert!(heap.interned.capacity() < big);
    assert_eq!(heap.interned.len(), fixed);
}

/// The dead part of a thread's stack (above the top) is not marked, and the
/// atomic phase clears it (`traversethread`), so switching threads need not
/// (#84).
#[test]
fn dead_stack_slots_are_cleared_by_the_atomic_phase_not_marked() {
    let mut heap = Heap::default();
    let registry = heap.alloc(Table::new());
    let live = heap.alloc(Table::new());
    let dead = heap.alloc(Table::new());
    let thread = heap.alloc(Thread::from_inner(crate::value::ThreadInner {
        stack: vec![Value::Table(live), Value::Table(dead), Value::Integer(7)],
        top: 1,
        ..crate::value::ThreadInner::default()
    }));
    set(
        &mut heap,
        registry,
        Value::Integer(1),
        Value::Thread(thread),
    );
    heap.full_gc(&roots(Value::Table(registry)));
    assert!(heap.contains(live));
    assert!(
        !heap.contains(dead),
        "a dead stack slot kept its value alive"
    );
    let th = heap.get(thread).unwrap();
    assert!(matches!(th.stack[0], Value::Table(h) if h == live));
    assert!(
        th.stack[1].is_nil() && th.stack[2].is_nil(),
        "the dead part was not cleared"
    );
}

#[test]
fn ages_are_kept_for_every_object_kind() {
    let mut heap = Heap::default();
    let function = LuaFunction::alloc_for_tests(&mut heap);
    let proto = heap.get(function).unwrap().proto;
    let string = heap.new_string(&[b'a'; 100]);
    let table = heap.alloc(Table::new());
    let rust_function = heap.alloc(RustFunction::default());
    let userdata = heap.alloc(Userdata::default());
    let thread = heap.alloc(Thread::default());
    let upvalue = heap.alloc(Upvalue::Closed(Value::Nil));
    let kinds = [
        GcRef::String(string),
        GcRef::Table(table),
        GcRef::LuaFunction(function),
        GcRef::RustFunction(rust_function),
        GcRef::Userdata(userdata),
        GcRef::Thread(thread),
        GcRef::Proto(proto),
        GcRef::Upvalue(upvalue),
    ];
    for r in kinds {
        assert_eq!(heap.age_of(r), Some(Age::New), "{r:?}");
        assert!(!heap.is_old(r));
        heap.set_age(r, Age::Old);
        assert_eq!(heap.age_of(r), Some(Age::Old), "{r:?}");
        assert!(heap.is_old(r));
    }
    // Stale handles have no age, and setting one does nothing.
    heap.free(table).unwrap();
    assert_eq!(heap.age_of(GcRef::Table(table)), None);
    heap.set_age(GcRef::Table(table), Age::New);
    assert_eq!(heap.age_of(GcRef::Table(table)), None);
}

#[test]
fn mark_value_marks_heap_values_and_ignores_primitives() {
    let mut heap = Heap::default();
    let table = heap.alloc(Table::new());
    heap.mark_value(Value::Table(table));
    assert_eq!(heap.color_of(GcRef::Table(table)), Some(Color::Gray));
    // A non-heap value marks nothing.
    heap.mark_value(Value::Integer(1));
    heap.mark_value(Value::Nil);
}

#[test]
fn codeparam_and_applyparam_handle_their_limits() {
    // The exponent would overflow: the largest encoding.
    assert_eq!(super::codeparam((0x1F << 7) * 100), 0xFF);
    assert_eq!(super::codeparam(u32::MAX), 0xFF);
    assert_eq!(super::codeparam(0), 0);
    // `e >= 0` with an `x` near `i64::MAX` saturates.
    assert_eq!(super::applyparam(0xFF, i64::MAX), i64::MAX);
    // `p = 0x70` has `e == -1`; both overflow checks of the other branch.
    let limit = i64::MAX / 0x1F;
    assert_eq!(
        super::applyparam(0x70, limit + 1),
        ((limit + 1) >> 1) * 0x10
    );
    assert_eq!(super::applyparam(0x70, i64::MAX), i64::MAX);
}

#[test]
fn suspended_thread_stack_shrinks_in_non_emergency_atomic() {
    let mut heap = Heap::default();
    let registry = heap.alloc(Table::new());
    let mut th = Thread::with_base_frame();
    th.stack.resize(264, Value::Nil);
    th.refresh_extra_bytes();
    let thread = heap.alloc(th);
    set(
        &mut heap,
        registry,
        Value::Integer(1),
        Value::Thread(thread),
    );
    assert_eq!(heap.total_bytes(), heap.recount_bytes());

    // Emergency collection (`shrink_stack_max: None`): stack is not shrunk.
    let emergency_roots = Roots {
        registry: Value::Table(registry),
        threads: &[],
        extra: &[],
        running: None,
        shrink_stack_max: None,
    };
    heap.full_gc(&emergency_roots);
    assert_eq!(heap.get(thread).unwrap().stack.len(), 264);
    assert_eq!(heap.total_bytes(), heap.recount_bytes());

    // Non-emergency incremental collection shrinks the stack and updates byte accounting.
    let normal_roots = Roots {
        registry: Value::Table(registry),
        threads: &[],
        extra: &[],
        running: None,
        shrink_stack_max: Some(crate::vm::stack::LUAI_MAXSTACK),
    };
    // `CallInfo::base()` has `top = 1 + LUA_MINSTACK = 21`, so `in_use = 22`
    // and `luaD_shrinkstack` shrinks to `2 * in_use + EXTRA_STACK = 49`.
    let expected_shrunk = 2 * (1 + crate::vm::LUA_MINSTACK + 1) + crate::vm::stack::EXTRA_STACK;
    let bytes_before = heap.total_bytes();
    heap.full_gc(&normal_roots);
    let shrunk_len = heap.get(thread).unwrap().stack.len();
    assert_eq!(shrunk_len, expected_shrunk);
    assert!(heap.total_bytes() < bytes_before);
    assert_eq!(heap.total_bytes(), heap.recount_bytes());

    // Generational mode: enter generational mode, grow the old thread's stack again,
    // and verify a minor collection shrinks it and keeps byte accounting exact.
    heap.enter_gen(&normal_roots);
    assert_eq!(heap.total_bytes(), heap.recount_bytes());
    {
        let t = heap.get_mut(thread).unwrap();
        let before = t.extra_bytes;
        t.stack.resize(264, Value::Nil);
        t.refresh_extra_bytes();
        let after = t.extra_bytes;
        heap.account_alloc(after - before);
    }
    assert_eq!(heap.total_bytes(), heap.recount_bytes());
    let bytes_before_minor = heap.total_bytes();
    heap.young_collection(&normal_roots);
    assert_eq!(heap.get(thread).unwrap().stack.len(), expected_shrunk);
    assert!(heap.total_bytes() < bytes_before_minor);
    assert_eq!(heap.total_bytes(), heap.recount_bytes());
}

#[test]
fn fixed_strings_survive_incremental_and_generational_collections() {
    let mut heap = Heap::default();
    let s1 = heap.new_string(b"__fixed_test_a");
    let s2 = heap.new_string(b"__fixed_test_b");
    heap.fix_string(s1);
    heap.fix_string(s2);
    // Fixing an already-fixed string is idempotent and does not double-count.
    let fixed_bytes_before = heap.gc.fixed_bytes;
    heap.fix_string(s1);
    assert_eq!(heap.gc.fixed_bytes, fixed_bytes_before);
    assert_eq!(heap.color_of(GcRef::String(s1)), Some(Color::Fixed));
    assert_eq!(heap.age_of(GcRef::String(s1)), Some(Age::Old));

    // Allocate garbage and run incremental full GC with empty roots.
    let garbage = heap.new_string(b"ephemeral_string");
    let empty = roots(Value::Nil);
    heap.full_gc(&empty);
    assert!(!heap.contains(garbage));
    assert!(heap.contains(s1) && heap.contains(s2));
    assert_eq!(heap.color_of(GcRef::String(s1)), Some(Color::Fixed));
    assert_eq!(heap.new_string(b"__fixed_test_a"), s1);
    assert_eq!(heap.color_of(GcRef::String(s1)), Some(Color::Fixed));
    assert_eq!(heap.total_bytes(), heap.recount_bytes());

    // Step through an incremental cycle with empty roots.
    let garbage2 = heap.new_string(b"ephemeral_inc");
    loop {
        heap.step_once(&empty);
        if heap.gc_state() == GcState::Pause {
            break;
        }
    }
    assert!(!heap.contains(garbage2));
    assert!(heap.contains(s1) && heap.contains(s2));
    assert_eq!(heap.color_of(GcRef::String(s1)), Some(Color::Fixed));
    assert_eq!(heap.total_bytes(), heap.recount_bytes());

    // Enter generational mode and run minor collections with empty roots.
    heap.enter_gen(&empty);
    assert!(heap.contains(s1) && heap.contains(s2));
    assert_eq!(heap.color_of(GcRef::String(s1)), Some(Color::Fixed));
    assert_eq!(heap.age_of(GcRef::String(s1)), Some(Age::Old));
    assert_eq!(heap.total_bytes(), heap.recount_bytes());

    let garbage3 = heap.new_string(b"ephemeral_gen");
    heap.young_collection(&empty);
    assert!(!heap.contains(garbage3));
    assert!(heap.contains(s1) && heap.contains(s2));
    assert_eq!(heap.new_string(b"__fixed_test_b"), s2);
    assert_eq!(heap.color_of(GcRef::String(s2)), Some(Color::Fixed));
    assert_eq!(heap.total_bytes(), heap.recount_bytes());
}
