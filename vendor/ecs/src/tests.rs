use super::*;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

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

#[derive(Debug, Eq, PartialEq)]
struct Position(i64);
#[derive(Debug, Eq, PartialEq)]
struct Velocity(i64);
#[derive(Debug, Eq, PartialEq)]
struct Frozen;

// Independent model: one record per live entity, never indexed by the raw slot.
#[derive(Default)]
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

fn replay(seed: u64, width: usize, steps: usize) {
    let mut state = seed;
    let mut rand = || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    let mut w = World::default();
    let mut live: Vec<_> = (0..width).map(|_| w.spawn()).collect();
    let mut model: Model = live.iter().map(|&e| (e, Row::default())).collect();
    assert_eq!(model.len(), width);
    let mut stale = Vec::new();
    for step in 0..steps {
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
}

#[test]
fn randomized_world_against_rows() {
    for seed in [1, 42, 20261222, u64::MAX] {
        replay(seed, 513, 50_000);
    }
}

#[test]
#[ignore = "cargo test --release world_ten_million -- --ignored"]
fn world_ten_million() {
    for seed in 1..=10 {
        replay(seed, 1021, 1_000_000);
    }
}
