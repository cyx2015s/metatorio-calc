use super::*;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

#[test]
fn snapshot_identity_tracks_both_tables_in_either_layout() {
    for mut w in [World::default(), World::packed()] {
        let e = w.spawn();
        w.insert(e, 7u32);
        let id = w.snapshot_id();
        let check = |other: &World, shared: bool| {
            assert_eq!(w.same_snapshot(other), shared);
            assert_eq!(id == other.snapshot_id(), shared);
            assert_eq!(id.matches(other), shared);
        };
        let mut fork = w.clone();
        check(&fork, true);
        fork.spawn(); // Only the slots have changed.
        check(&fork, false);
        let mut fork = w.clone();
        *fork.get_mut::<u32>(e).unwrap() = 8; // Only the columns have changed.
        check(&fork, false);
        fork.insert(e, 7u32);
        check(&fork, false);
        assert_eq!(fork.get::<u32>(e), w.get::<u32>(e));
        check(&w, true);
    }
}

#[test]
fn weak_marks_detect_mutable_access_and_do_not_pin_values() {
    let mut w = World::default();
    let empty = w.snapshot_id();
    let e = w.spawn();
    assert_ne!(empty, w.snapshot_id());
    let payload = Arc::new(42);
    let probe = Arc::downgrade(&payload);
    w.insert(e, payload);
    let before = w.snapshot_id();
    assert_eq!(w.reader::<Arc<i32>>()(e).map(Arc::as_ref), Some(&42));
    assert_eq!(before, w.snapshot_id());
    // There is no other World. Even a mutable borrow must detach storage.
    assert!(w.get_mut::<Arc<i32>>(e).is_some());
    let borrowed = w.snapshot_id();
    let retained = borrowed.clone();
    assert_ne!(before, borrowed);
    assert!(w.remove::<Arc<i32>>(e).is_some());
    assert_ne!(borrowed, w.snapshot_id());
    assert!(probe.upgrade().is_none());
    drop(w);
    assert_eq!(retained, borrowed);
    assert_ne!(before, borrowed);
    assert_ne!(empty, World::default().snapshot_id());
}

#[test]
fn a_revived_entity_does_not_restore_a_deleted_snapshot_id() {
    let mut live = World::default();
    let old = live.spawn();
    let original = live.clone();
    assert!(live.despawn(old));
    let vacant = live.snapshot_id();
    let replacement = live.spawn();
    assert_ne!(vacant, live.snapshot_id());
    let (revived, map) = original.restored_after(&live);
    assert_ne!(map.resolve(old), old);
    assert_ne!(map.resolve(old), replacement);
    assert!(!revived.same_snapshot(&original));
    assert_ne!(revived.snapshot_id(), original.snapshot_id());
    assert_ne!(revived.snapshot_id(), live.snapshot_id());
}

#[test]
fn empty_entity_lazy_registration_and_replacement() {
    let mut w = World::default();
    let e = w.spawn();
    assert!(w.contains(e));
    assert_eq!(w.get::<String>(e), None);
    assert_eq!(w.get_mut::<String>(e), None);
    assert_eq!(w.remove::<String>(e), None);
    assert_eq!(w.iter::<String>().count(), 0);
    assert!(w.columns.is_empty());

    assert_eq!(w.insert(e, String::from("old")), None);
    let old = w.insert(e, String::from("new")).unwrap();
    assert_eq!(old, "old");
    w.get_mut::<String>(e).unwrap().push('!');
    assert_eq!(w.remove::<String>(e).as_deref(), Some("new!"));
    assert_eq!(w.iter::<String>().count(), 0);
    assert_eq!(w.columns.len(), 1);
    assert!(w.despawn(e));
}

#[test]
fn stale_and_foreign_handles_do_not_touch_the_new_occupant() {
    let mut w = World::default();
    let old = w.spawn();
    w.insert(old, 1_u32);
    let original = std::mem::take(&mut w);
    let a = w.spawn();
    assert_eq!(a.index(), old.index());
    assert_ne!(a, old);
    assert!(original.contains(old));
    assert_eq!(w.try_insert(old, 2_u32), Err(2));
    assert!(w.columns.is_empty());
    w.insert(a, 3_u32);
    // Both documents currently have slot zero, generation zero.
    assert_eq!(w.get::<u32>(old), None);
    assert_eq!(w.get_mut::<u32>(old), None);
    assert_eq!(w.remove::<u32>(old), None);
    assert!(!w.despawn(old));
    assert_eq!(w.get::<u32>(a), Some(&3));
    assert!(w.despawn(a));
    let b = w.spawn();
    w.insert(b, 4_u32);
    for rejected in [a, old] {
        assert_eq!(w.try_insert(rejected, 5_u32), Err(5));
        assert!(catch_unwind(AssertUnwindSafe(|| w.insert(rejected, 6_u32))).is_err());
        assert!(!w.contains(rejected));
        assert_eq!(w.get::<u32>(rejected), None);
        assert_eq!(w.reader::<u32>()(rejected), None);
        assert_eq!(w.reader::<u32>()(b), Some(&4));
        assert_eq!(w.get_mut::<u32>(rejected), None);
        assert_eq!(w.remove::<u32>(rejected), None);
        assert!(!w.despawn(rejected));
    }
    assert_eq!(original.get::<u32>(old), Some(&1));
    assert_eq!(w.get::<u32>(b), Some(&4));
    assert!(w.despawn(b));
    assert_eq!(w.iter::<u32>().count(), 0);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn worlds_move_and_share_across_threads_with_distinct_owner_ids() {
    let (mut w, e) = std::thread::spawn(|| {
        let mut w = World::default();
        let e = w.spawn();
        w.insert(e, 7_u8);
        (w, e)
    })
    .join()
    .unwrap();
    let other = World::default().spawn();
    assert_ne!(other, e);
    std::thread::scope(|s| {
        s.spawn(|| assert_eq!(w.get::<u8>(e), Some(&7)));
        s.spawn(|| assert_eq!(w.get::<u8>(other), None));
    });
    assert!(!w.despawn(other));
}

#[test]
fn high_index_first_then_cross_page_swaps() {
    let mut w = World::default();
    let ids: Vec<_> = (0..=65536).map(|_| w.spawn()).collect();
    let mut model = HashMap::new();
    for i in [
        65536, 0, 4096, 63, 64, 65, 31, 32, 33, 255, 256, 257, 4095, 4097, 65535, 1,
    ] {
        w.insert(ids[i], i);
        model.insert(ids[i], i);
    }
    while !model.is_empty() {
        let first = w.iter::<usize>().next().unwrap().0;
        assert_eq!(w.remove::<usize>(first), model.remove(&first));
        assert_eq!(w.remove::<usize>(first), None);
        for (&entity, value) in &model {
            assert_eq!(w.get::<usize>(entity), Some(value));
        }
    }
    assert_eq!(w.iter::<usize>().count(), 0);
}

#[cfg(panic = "unwind")]
#[test]
fn panicking_drops_finish_cleanup_and_resume_the_first_failure() {
    #[derive(Clone)]
    struct Tracked<const N: usize>(Arc<AtomicUsize>);
    impl<const N: usize> Drop for Tracked<N> {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::Relaxed);
            if N != 0 {
                std::panic::panic_any(N);
            }
        }
    }
    let mut w = World::default();
    let e = w.spawn();
    let neighbor = w.spawn();
    let drops = Arc::new(AtomicUsize::new(0));
    w.insert(e, Tracked::<1>(drops.clone()));
    w.insert(e, Tracked::<2>(drops.clone()));
    w.insert(e, Tracked::<0>(drops.clone()));
    w.insert(neighbor, Tracked::<0>(drops.clone()));
    let failure = catch_unwind(AssertUnwindSafe(|| w.despawn(e))).unwrap_err();
    assert_eq!(failure.downcast_ref::<usize>(), Some(&1));
    assert_eq!(drops.load(Ordering::Relaxed), 3);
    assert!(!w.contains(e));
    assert_eq!(w.iter::<Tracked<1>>().count(), 0);
    assert_eq!(w.iter::<Tracked<2>>().count(), 0);
    assert!(w.iter::<Tracked<0>>().map(|(e, _)| e).eq([neighbor]));
    let next = w.spawn();
    assert_eq!(next.index(), e.index());
    w.insert(next, Tracked::<0>(drops.clone()));
    assert!(w.despawn(neighbor));
    assert!(w.despawn(next));
    assert_eq!(drops.load(Ordering::Relaxed), 5);
}

#[derive(Debug, Clone, Eq, PartialEq)]
struct Position(i64);
#[derive(Debug, Clone, Eq, PartialEq)]
struct Velocity(i64);
#[derive(Debug, Clone, Eq, PartialEq)]
struct Frozen;

// Independent model: one record per live entity, never indexed by the raw slot.
#[derive(Default, Clone)]
struct Row {
    x: Option<i64>,
    v: Option<i64>,
    frozen: bool,
}
type Model = HashMap<Entity, Row>;

fn assert_invariants(w: &World, model: &Model, seed: u64, step: usize) {
    let mut counts = [0; 3];
    for (&e, row) in model {
        assert!(w.contains(e), "seed={seed} step={step} {e:?}");
        let actual = (
            w.get::<Position>(e).map(|x| x.0),
            w.get::<Velocity>(e).map(|x| x.0),
            w.get::<Frozen>(e).is_some(),
        );
        assert_eq!(
            actual,
            (row.x, row.v, row.frozen),
            "seed={seed} step={step} {e:?}"
        );
        counts[0] += usize::from(row.x.is_some());
        counts[1] += usize::from(row.v.is_some());
        counts[2] += usize::from(row.frozen);
    }
    assert_eq!(
        [
            w.iter::<Position>().count(),
            w.iter::<Velocity>().count(),
            w.iter::<Frozen>().count()
        ],
        counts,
        "seed={seed} step={step}"
    );
}

fn replay(mut w: World, seed: u64, width: usize, steps: usize) {
    let mut state = seed;
    let mut rand = || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    let mut live: Vec<_> = (0..width).map(|_| w.spawn()).collect();
    let mut model: Model = live.iter().map(|&e| (e, Row::default())).collect();
    assert_eq!(model.len(), width);
    let mut stale = Vec::new();
    let mut pinned = None;
    for step in 0..steps {
        // Keep a nonempty checkpoint alive across all remaining writes.
        if step == steps / 2 {
            pinned = Some((w.clone(), model.clone()));
        }
        let i = rand() as usize % width;
        let e = live[i];
        let value = rand() as i64;
        let row = model.get_mut(&e).unwrap();
        match rand() % 12 {
            0..=2 => assert_eq!(
                w.insert(e, Position(value)),
                row.x.replace(value).map(Position)
            ),
            3 | 4 => assert_eq!(
                w.insert(e, Velocity(value)),
                row.v.replace(value).map(Velocity)
            ),
            5 => assert_eq!(w.remove::<Position>(e), row.x.take().map(Position)),
            6 => assert_eq!(w.remove::<Velocity>(e), row.v.take().map(Velocity)),
            7 => {
                if row.frozen {
                    assert_eq!(w.remove::<Frozen>(e), Some(Frozen));
                } else {
                    assert_eq!(w.insert(e, Frozen), None);
                }
                row.frozen = !row.frozen;
            }
            8 | 9 => {
                assert!(w.despawn(e));
                assert!(!w.contains(e));
                model.remove(&e);
                stale.push(e);
                live[i] = w.spawn();
                assert_ne!(live[i], e);
                assert!(model.insert(live[i], Row::default()).is_none());
            }
            10 if !stale.is_empty() => {
                let old = stale[rand() as usize % stale.len()];
                assert!(!w.contains(old));
                assert_eq!(w.try_insert(old, Velocity(value)), Err(Velocity(value)));
                assert_eq!(w.remove::<Position>(old), None);
                assert!(!w.despawn(old));
            }
            _ => {
                if let Some(x) = w.get_mut::<Position>(e) {
                    x.0 ^= value;
                }
                if let Some(x) = &mut row.x {
                    *x ^= value;
                }
            }
        }
        if step % width == 0 {
            assert_invariants(&w, &model, seed, step);
        }
    }
    assert_invariants(&w, &model, seed, steps);
    for e in live {
        assert!(w.despawn(e));
    }
    assert_invariants(&w, &Model::new(), seed, steps);
    if let Some((held, rows)) = pinned {
        assert_invariants(&held, &rows, seed, steps / 2);
    }
}

#[test]
fn randomized_world_against_rows() {
    for seed in [1, 42, 20261222, u64::MAX] {
        replay(World::default(), seed, 513, 50_000);
        replay(World::packed(), seed, 513, 50_000);
    }
}

#[test]
#[ignore = "cargo test --release world_ten_million -- --ignored"]
fn world_ten_million() {
    for seed in 1..=10 {
        replay(World::default(), seed, 1021, 1_000_000);
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn sibling_births_are_disjoint_even_with_the_same_free_stack() {
    let mut root = World::default();
    let shared = root.spawn();
    root.insert(shared, Position(0));
    let vacant = root.spawn();
    assert!(root.despawn(vacant));
    let ((mut a, left_ids), (mut b, right_ids)) = std::thread::scope(|s| {
        let fork = |x| {
            let mut w = root.clone();
            w.get_mut::<Position>(shared).unwrap().0 = x;
            let births = [w.spawn(), w.spawn()];
            (w, births)
        };
        let left = s.spawn(move || fork(1));
        let right = s.spawn(move || fork(2));
        (left.join().unwrap(), right.join().unwrap())
    });
    assert_eq!(root.get::<Position>(shared), Some(&Position(0)));
    assert_eq!(a.get::<Position>(shared), Some(&Position(1)));
    assert_eq!(b.get::<Position>(shared), Some(&Position(2)));
    for (i, own) in [root.spawn(), root.spawn()].into_iter().enumerate() {
        let (left, right) = (left_ids[i], right_ids[i]);
        assert_eq!(left.index(), right.index());
        assert_eq!(left.index(), own.index());
        assert!(!root.contains(left) && !root.contains(right));
        assert!(!a.contains(own) && !b.contains(own));
        assert!(!a.despawn(right) && !b.despawn(left));
        assert!(a.contains(left) && b.contains(right));
    }
}

#[cfg(panic = "unwind")]
#[test]
fn panicking_clone_during_removal_keeps_every_column_live() {
    struct Body(usize);
    impl Clone for Body {
        fn clone(&self) -> Self {
            assert_ne!(self.0, 513, "copy failed");
            Self(self.0)
        }
    }
    fn check(count: usize, remove: fn(&mut World, Entity) -> bool) {
        let mut root = World::default();
        let ids: Vec<_> = (0..count)
            .map(|i| {
                let id = root.spawn();
                root.insert(id, Position(i as i64));
                root.insert(id, Body(i));
                root.insert(id, Frozen);
                id
            })
            .collect();
        let mut branch = root.clone();
        let first = ids[0];
        assert!(catch_unwind(AssertUnwindSafe(|| remove(&mut branch, first))).is_err());
        for w in [&root, &branch] {
            assert!(w.contains(first) && w.get::<Frozen>(first).is_some());
            assert!(w.iter::<Position>().map(|(e, _)| e).eq(ids.iter().copied()));
            assert!(
                w.iter::<Body>()
                    .map(|(e, v)| (e, v.0))
                    .eq(ids.iter().copied().zip(0..))
            );
            for (i, &e) in ids.iter().enumerate() {
                assert_eq!(w.get::<Position>(e), Some(&Position(i as i64)));
                assert_eq!(w.get::<Body>(e).unwrap().0, i);
            }
        }
        drop(root);
        assert!(remove(&mut branch, first));
        assert!(branch.get::<Body>(first).is_none());
        assert_eq!(branch.get::<Body>(ids[513]).unwrap().0, 513);
    }
    check(514, World::despawn);
    check(514, World::despawn_ordered::<Position>); // another column's last row
    check(769, World::despawn_ordered::<Body>); // interior of the shifted suffix
}

#[test]
fn history_depth_never_multiplies_the_copy_cost() {
    struct Counted(usize, Arc<AtomicUsize>);
    impl Clone for Counted {
        fn clone(&self) -> Self {
            self.1.fetch_add(1, Ordering::Relaxed);
            Self(self.0, self.1.clone())
        }
    }

    for (mut w, cost) in [(World::default(), 64), (World::packed(), 1024)] {
        let copies = Arc::new(AtomicUsize::new(0));
        let ids: Vec<_> = (0..1024)
            .map(|n| {
                let e = w.spawn();
                w.insert(e, Counted(n, copies.clone()));
                w.insert(e, Position(n as i64));
                e
            })
            .collect();
        let history = vec![w.clone(); 128];
        let missing = w.spawn();
        assert!(w.get_mut::<Counted>(missing).is_none());
        assert!(w.remove::<Counted>(missing).is_none());
        assert_eq!(copies.load(Ordering::Relaxed), 0);
        w.get_mut::<Counted>(ids[129]).unwrap().0 = 1;
        w.get_mut::<Counted>(ids[130]).unwrap().0 = 2;
        assert_eq!(copies.load(Ordering::Relaxed), cost);
        for snapshot in history {
            for i in [129, 130] {
                assert_eq!(snapshot.get::<Counted>(ids[i]).unwrap().0, i);
                assert!(std::ptr::eq(
                    w.get::<Position>(ids[i]).unwrap(),
                    snapshot.get::<Position>(ids[i]).unwrap()
                ));
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
struct Link(Entity);
impl EntityLinks for Link {
    fn remap(&self, map: &EntityMap) -> Option<Self> {
        map.get(self.0).map(Self)
    }
}

#[test]
fn duplicate_a_group_preserves_external_links_and_closes_cycles_locally() {
    for mut w in [World::default(), World::packed()] {
        let outside = w.spawn();
        let a = w.spawn();
        let b = w.spawn();
        let c = w.spawn();
        let empty = w.spawn();
        w.insert_linked(outside, Link(a));
        w.insert_linked(a, Link(b));
        w.insert_linked(b, Link(a));
        w.insert_linked(c, Link(outside));
        w.insert(a, String::from("immutable"));
        let view = w.clone();
        let foreign = World::default().spawn();
        let stale = w.spawn();
        assert!(w.despawn(stale));
        for invalid in [b, stale, foreign] {
            assert!(w.duplicate_group(&[a, b, invalid]).is_none());
        }
        assert_eq!(w.iter::<Link>().count(), 4);
        let map = w.duplicate_group(&[empty, c, a, b]).unwrap();
        let (x, y, z) = (
            map.get(a).unwrap(),
            map.get(b).unwrap(),
            map.get(c).unwrap(),
        );
        assert!(w.contains(map.get(empty).unwrap()));
        assert_eq!(w.get::<Link>(x), Some(&Link(y)));
        assert_eq!(w.get::<Link>(y), Some(&Link(x)));
        assert_eq!(w.get::<Link>(z), Some(&Link(outside)));
        assert_eq!(w.get::<Link>(outside), Some(&Link(a)));
        assert_eq!(w.get::<Link>(b), Some(&Link(a)));
        assert!(!view.contains(x));
        w.get_mut::<String>(x).unwrap().clear();
        assert_eq!(w.get::<String>(a).unwrap(), "immutable");
        assert!(w.despawn(x));
        assert_eq!(w.iter::<Link>().count(), 6);
        assert_eq!(w.iter::<String>().count(), 1);
    }
}

#[test]
fn restoring_survivors_replaces_membership_except_for_live_local_components() {
    for mut live in [World::default(), World::packed()] {
        let parent = live.spawn();
        let child = live.spawn();
        live.insert_linked(parent, Link(child));
        live.insert(child, String::from("child"));
        live.insert(parent, 3u32);
        let checkpoint = live.clone();
        live.despawn(child);
        let peer = live.spawn();
        live.insert(parent, String::from("later"));
        live.insert(peer, String::from("peer"));
        live.remove::<u32>(parent);
        live.insert(parent, 4u64);
        let restored = live
            .restore_group_from(
                &checkpoint,
                &[child],
                &[(parent, parent)],
                &[],
                &[TypeId::of::<u32>(), TypeId::of::<u64>()],
            )
            .unwrap();
        let back = restored.resolve(child);
        assert_eq!(live.get::<Link>(parent), Some(&Link(back)));
        assert_eq!(live.get::<String>(back).map(String::as_str), Some("child"));
        assert_eq!(live.get::<String>(peer).map(String::as_str), Some("peer"));
        assert_eq!(live.get::<String>(parent), None);
        assert_eq!(live.get::<u32>(parent), None);
        assert_eq!(live.get::<u64>(parent), Some(&4));
    }
}

#[test]
fn group_transfer_rebinds_foreign_columns_cycles_and_later_copies() {
    for (mut src, mut dst) in [
        (World::default(), World::packed()),
        (World::packed(), World::default()),
    ] {
        let (a, b, c, external, empty) = (
            src.spawn(),
            src.spawn(),
            src.spawn(),
            src.spawn(),
            src.spawn(),
        );
        src.insert(a, String::from("carried"));
        src.insert_linked(a, Link(b));
        src.insert_linked(b, Link(a));
        src.insert_linked(c, Link(external));
        src.insert(c, 11u16);
        let root = dst.spawn();
        dst.insert(root, 5u16); // reverse the registration order
        dst.insert(root, 9u8);
        dst.insert_linked(root, Link(root));
        let before = dst.clone();
        let map = dst.copy_group_from(&src, &[c, b, empty, a], &[]).unwrap();
        let (x, y, z) = (map.resolve(a), map.resolve(b), map.resolve(c));
        assert!(dst.contains(map.resolve(empty)));
        assert_eq!(dst.get::<String>(x).map(String::as_str), Some("carried"));
        dst.get_mut::<String>(x).unwrap().clear();
        assert_eq!(src.get::<String>(a).map(String::as_str), Some("carried"));
        assert!(!before.contains(x));
        assert_eq!(dst.get::<Link>(x), Some(&Link(y)));
        assert_eq!(dst.get::<Link>(y), Some(&Link(x)));
        assert_eq!(dst.get::<Link>(z), Some(&Link(external)));
        assert!(!dst.contains(external));
        assert_eq!(dst.get::<Link>(root), Some(&Link(root)));
        assert_eq!(dst.get::<u16>(z), Some(&11));
        assert_eq!(dst.get::<u16>(root), Some(&5));
        let again = dst.duplicate_group(&[x, y]).unwrap();
        assert_eq!(
            dst.get::<Link>(again.resolve(y)),
            Some(&Link(again.resolve(x)))
        );
        let mut blank = World::default();
        let imported = blank.copy_group_from(&src, &[a, b], &[]).unwrap();
        let (x, y) = (imported.resolve(a), imported.resolve(b));
        let copies = blank.duplicate_group(&[x, y]).unwrap();
        assert_eq!(
            blank.get::<Link>(copies.resolve(x)),
            Some(&Link(copies.resolve(y)))
        );
    }
}

#[test]
fn transfer_aborts_on_invalid_sources_or_conflicting_link_registration() {
    for source_mapped in [false, true] {
        let (mut src, mut dst) = (World::default(), World::default());
        let (a, b, stale) = (src.spawn(), src.spawn(), src.spawn());
        assert!(src.despawn(stale));
        src.insert(a, String::from("only in donor"));
        let old = dst.spawn();
        for (w, e, mapped) in [
            (&mut src, b, source_mapped),
            (&mut dst, old, !source_mapped),
        ] {
            if mapped {
                w.insert_linked(e, Link(e));
            } else {
                w.insert(e, Link(e));
            }
        }
        for other in [a, stale, old, b] {
            assert!(dst.copy_group_from(&src, &[a, other], &[]).is_none());
            assert_eq!(dst.get::<Link>(old), Some(&Link(old)));
            assert!(dst.try_reader::<String>().is_none());
        }
        assert_eq!(dst.spawn().index(), 1);
    }
}

#[test]
fn a_failing_copy_mapper_cannot_expose_half_a_group() {
    let mut w = World::default();
    let a = w.spawn();
    let b = w.spawn();
    w.insert(a, 11u32);
    w.insert_mapped(b, 12u32, |_, _| panic!("cancel duplication"));
    let mut dst = World::default();
    assert!(catch_unwind(AssertUnwindSafe(|| dst.copy_group_from(&w, &[a, b], &[]))).is_err());
    assert_eq!(dst.spawn().index(), 0);
    assert!(dst.try_reader::<u32>().is_none());
    assert!(catch_unwind(AssertUnwindSafe(|| w.duplicate_group(&[a, b]))).is_err());
    assert_eq!(w.iter::<u32>().count(), 2);
    assert!(w.contains(a) && w.contains(b));
    assert_eq!(w.spawn().index(), 2);
}

#[test]
fn restore_avoids_aba_and_remaps_only_live_links_from_this_snapshot() {
    for mut start in [World::default(), World::packed()] {
        let parent = start.spawn();
        let mut children = Vec::new();
        for n in 0..513 {
            let e = start.spawn();
            start.insert(e, Position(n));
            start.insert_linked(e, Link(parent));
            children.push(e);
        }
        let key = children[256];
        start.insert_linked(parent, Link(key));
        let mut mid = start.clone();
        mid.insert(key, Position(123));
        let mut end = mid.clone();
        assert!(end.despawn_ordered::<Position>(key));
        assert!(!end.despawn_ordered::<Position>(key));
        let other = end.spawn();
        end.insert(other, Position(777));
        end.insert_linked(parent, Link(other));
        let survivors = mid.iter::<Position>().filter(|(e, _)| *e != key);
        assert!(
            end.iter::<Position>()
                .eq(survivors.chain([(other, &Position(777))]))
        );
        for (&e, n) in children.iter().zip(0..) {
            if e != key {
                assert_eq!(end.get::<Position>(e), Some(&Position(n)));
                assert_eq!(end.get::<Link>(e), Some(&Link(parent)));
            }
        }
        let (back, undo) = mid.restored_after(&end);
        let revived = undo.get(key).unwrap();
        assert_ne!(revived, key);
        assert_ne!(revived, other);
        assert_eq!(undo.get(other), None);
        assert_eq!(back.get::<Link>(parent), Some(&Link(revived)));
        assert_eq!(back.get::<Link>(revived), Some(&Link(parent)));
        assert_eq!(back.get::<Position>(revived), Some(&Position(123)));
        assert!(!back.contains(key) && !back.contains(other));
        let (earlier, _) = start.restored_after(&back);
        assert!(earlier.contains(revived) && !earlier.contains(key));
        assert_eq!(earlier.get::<Position>(revived), Some(&Position(256)));
        let (independent, all) = earlier.restored_after(&World::default());
        let root = all.get(parent).unwrap();
        assert!(!independent.contains(parent));
        assert_eq!(
            independent.get::<Link>(root),
            Some(&Link(all.resolve(revived)))
        );
        for e in children {
            let before = undo.resolve(e);
            assert!(!independent.contains(before));
            assert_eq!(
                independent.get::<Link>(all.resolve(before)),
                Some(&Link(root))
            );
        }
        assert_eq!(end.get::<Link>(parent), Some(&Link(other)));
        assert_eq!(start.get::<Link>(parent), Some(&Link(key)));
    }
}

#[test]
fn same_generation_on_different_branches_is_not_a_survivor() {
    let root = World::default();
    let mut a = root.clone();
    let mut b = root.clone();
    let left = a.spawn();
    let right = b.spawn();
    a.insert(left, Position(5));
    let (reset, map) = a.restored_after(&b);
    assert_eq!(map.get(right), None);
    assert!(!reset.contains(left) && !reset.contains(right));
    assert_eq!(reset.get::<Position>(map.resolve(left)), Some(&Position(5)));
}

#[test]
fn changed_pages_skip_shared_columns_and_detect_moved_tail_keys() {
    let mut base = World::default();
    let keys: Vec<_> = (0..256)
        .map(|i| {
            let e = base.spawn();
            base.insert(e, Position(i));
            base.insert(e, Frozen);
            e
        })
        .collect();
    let mut next = base.clone();
    assert_eq!(next.changed_pages::<Position>(&base).count(), 0);
    next.get_mut::<Position>(keys[65]).unwrap().0 = 1234;
    assert_eq!(next.changed_pages::<Position>(&base).count(), 64);
    assert_eq!(next.changed_pages::<Frozen>(&base).count(), 0);
    next.despawn(keys[0]);
    assert_eq!(next.counterpart(&base, keys[0]), None);
    let (restored, map) = base.restored_after(&next);
    let renewed = map.get(keys[0]).unwrap();
    assert_eq!(restored.counterpart(&base, keys[0]), Some(renewed));
    assert!(
        restored
            .changed_pages::<Position>(&base)
            .any(|(e, _)| e == renewed)
    );
    assert!(
        next.changed_pages::<Position>(&base)
            .any(|(e, _)| e == keys[255])
    );
}

#[test]
fn replay_reuses_rekeyed_values_only_for_the_recorded_pair() {
    let mut first = World::default();
    let parent = first.spawn();
    let child = first.spawn();
    first.insert(child, Position(1));
    first.insert(child, Velocity(2));
    first.insert_linked(parent, Link(child));
    let mut second = first.clone();
    second.insert(child, Position(9));
    let mut deleted = second.clone();
    deleted.despawn(child);

    let mut replay = Replay::new([TypeId::of::<Velocity>()]);
    let current = replay.restore(&deleted, &deleted, &second, |w, map| {
        let fresh = map.unwrap().get(child).unwrap();
        w.insert(fresh, Velocity(3));
    });
    let fresh = current.get::<Link>(parent).unwrap().0;
    let previous = replay.clone().restore(&current, &second, &first, |_, map| {
        assert!(map.is_none());
    });
    assert_eq!(previous.get::<Position>(fresh), Some(&Position(1)));
    assert_eq!(previous.get::<Velocity>(fresh), Some(&Velocity(3)));
    assert_eq!(previous.get::<Link>(parent), Some(&Link(fresh)));
    assert!(!previous.contains(child));

    // A fork may differ only in a linked component or an empty slot.
    let full = |_: &mut World, map: Option<&EntityMap>| assert!(map.is_some());
    let mut branch = current.clone();
    branch.insert_linked(parent, Link(parent));
    let restored = replay.clone().restore(&branch, &second, &first, full);
    assert_eq!(restored.get::<Link>(parent), Some(&Link(fresh)));
    let mut branch = current.clone();
    let extra = branch.spawn();
    let restored = replay.clone().restore(&branch, &second, &first, full);
    assert!(!restored.contains(extra));

    let mut branch = second.clone();
    branch.insert(child, Velocity(42));
    replay.clone().restore(&current, &branch, &first, full);
    let mut relinked = first.clone();
    relinked.insert_linked(parent, Link(parent));
    replay.clone().restore(&current, &second, &relinked, full);
    let mut moved = first.clone();
    moved.remove::<Position>(child);
    moved.insert(parent, Position(10));
    let restored = replay.restore(&current, &second, &moved, full);
    assert_eq!(restored.get::<Position>(parent), Some(&Position(10)));
    assert_eq!(restored.get::<Position>(fresh), None);
}

#[test]
fn replay_rejects_a_divergent_adjustment_and_pins_no_payload() {
    let mut original = World::default();
    let e = original.spawn();
    let retained = Arc::new(1);
    original.insert(e, retained.clone());
    original.insert(e, Position(1));
    let mut next = original.clone();
    next.insert(e, Position(5));
    let mut replay = Replay::new([]);
    let altered = replay.restore(&original, &original, &original, |w, _| {
        w.insert(e, Arc::new(3));
    });
    let restored = replay.restore(&altered, &original, &next, |_, map| assert!(map.is_some()));
    assert_eq!(restored.get::<Arc<i32>>(e), Some(&retained));
    drop((restored, altered, original, next));
    assert_eq!(Arc::strong_count(&retained), 1);
    drop(replay);
}

#[test]
fn adjacent_value_replays_keep_live_stamps_without_recopying_the_whole_column() {
    let mut first = World::default();
    let a = first.spawn();
    let b = first.spawn();
    first.insert(a, Position(1));
    first.insert(b, Position(2));
    first.insert(a, Velocity(0));
    let mut next = first.clone();
    next.insert(a, Position(11));
    next.insert(a, Velocity(1));
    let mut batch = next.clone();
    batch.insert(a, Position(21));
    batch.insert(b, Position(22));
    batch.insert(a, Velocity(2));
    batch.insert(b, Velocity(2));

    let mut replay = Replay::new([TypeId::of::<Velocity>()]);
    let undo = replay.restore(&batch, &batch, &next, |w, _| {
        // Undoing the batch stamped both rows, including a first edit of b.
        w.insert(a, Velocity(3));
        w.insert(b, Velocity(3));
    });
    let earlier = replay.restore(&undo, &next, &first, |w, map| {
        assert!(
            map.is_none(),
            "an adjacent value edit needs no full stamp carry"
        );
        w.insert(a, Velocity(4));
    });
    assert_eq!(earlier.get::<Position>(a), Some(&Position(1)));
    assert_eq!(earlier.get::<Position>(b), Some(&Position(2)));
    assert_eq!(earlier.get::<Velocity>(b), Some(&Velocity(3)));
    let again = replay.restore(&earlier, &first, &next, |w, map| {
        assert!(map.is_none());
        w.insert(a, Velocity(5));
    });
    assert_eq!(again.get::<Position>(a), Some(&Position(11)));
    assert_eq!(again.get::<Velocity>(a), Some(&Velocity(5)));
    assert_eq!(again.get::<Velocity>(b), Some(&Velocity(3)));
    assert_eq!(first.get::<Velocity>(b), None);
}

#[test]
fn replay_keeps_local_membership_but_detects_writes_to_either_kind_of_pinned_column() {
    let mut first = World::default();
    let a = first.spawn();
    let b = first.spawn();
    first.insert(a, Position(1));
    first.insert(a, Velocity(2));
    first.insert_linked(a, Link(b));
    let mut next = first.clone();
    next.insert(a, Position(3));

    for shared in [false, true] {
        let mut replay = Replay::new([TypeId::of::<Velocity>()]);
        let current = replay.restore(&first, &first, &first, |w, _| {
            w.remove::<Velocity>(a);
            w.insert(b, Velocity(4));
        });
        let edited = replay.restore(&current, &first, &next, |w, map| {
            assert!(map.is_none());
            assert_eq!(w.get::<Velocity>(a), None);
            assert_eq!(w.get::<Velocity>(b), Some(&Velocity(4)));
            if shared {
                w.insert_linked(a, Link(a));
            } else {
                w.get_mut::<Position>(a).unwrap().0 = 5;
            }
        });
        let mut branch = edited.clone();
        assert!(branch.despawn(a));
        assert!(branch.despawn(b));
        assert_eq!(branch.iter::<Velocity>().count(), 0);
        let clean = replay.restore(&edited, &next, &next, |_, map| assert!(map.is_some()));
        assert_eq!(clean.get::<Link>(a), Some(&Link(b)));
        assert_eq!(clean.get::<Position>(a), Some(&Position(3)));
    }
}

#[test]
fn explicit_bindings_redirect_external_edges_without_copying_a_parent() {
    let mut source = World::default();
    let parent = source.spawn();
    let leaf = source.spawn();
    source.insert(parent, 100u32);
    source.insert_linked(leaf, Link(parent));
    let mut live = World::default();
    let root = live.spawn();
    live.insert(root, 200u32);
    let dead = live.spawn();
    assert!(live.despawn(dead));
    for invalid in [
        vec![(leaf, root)],
        vec![(parent, dead)],
        vec![(root, root)],
        vec![(parent, root), (parent, root)],
    ] {
        assert!(live.copy_group_from(&source, &[leaf], &invalid).is_none());
        assert!(live.try_reader::<Link>().is_none());
    }
    let map = live
        .copy_group_from(&source, &[leaf], &[(parent, root)])
        .unwrap();
    let copied = map.resolve(leaf);
    assert_ne!(copied, dead);
    assert_eq!(map.resolve(parent), root);
    assert_eq!(live.get::<Link>(copied), Some(&Link(root)));
    assert_eq!(live.iter::<u32>().count(), 1);
    assert_eq!(live.get::<u32>(root), Some(&200));
    assert_eq!(source.get::<Link>(leaf), Some(&Link(parent)));
}

#[test]
fn equality_of_one_column_respects_membership_and_ignores_dense_order() {
    for mut w in [World::default(), World::packed()] {
        let ids: Vec<_> = (0..129)
            .map(|i| {
                let e = w.spawn();
                w.insert(e, i);
                e
            })
            .collect();
        let mut fork = w.clone();
        let check = |fork: &World, expected: bool| {
            assert_eq!(w.same_components::<i32>(fork), expected);
            assert_eq!(fork.same_components::<i32>(&w), expected);
        };
        fork.insert(ids[0], "temporary");
        check(&fork, true);
        assert!(!w.same_components::<&str>(&fork));
        fork.remove::<&str>(ids[0]);
        assert!(w.same_components::<&str>(&fork));
        fork.remove::<i32>(ids[128]);
        check(&fork, false);
        fork.insert(ids[128], 128i32);
        fork.remove::<i32>(ids[1]);
        fork.insert(ids[1], 1i32);
        check(&fork, true);
        *fork.get_mut::<i32>(ids[65]).unwrap() = -1;
        check(&fork, false);
        fork.insert(ids[65], 65i32);
        check(&fork, true);
        assert!(fork.despawn(ids[65]));
        let other = fork.spawn();
        fork.insert(other, 65i32);
        check(&fork, false);
    }
}
