//! Pure indexes owned by the sealed catalog. The data reader cannot name
//! downstream index types. Builders cannot initialize an index from a half
//! decorated catalog and callers cannot supply differing cache parameters.
use super::PrototypeStore;
use std::{any::Any, sync::OnceLock};

/// Deterministic function of one published catalog only. Dependencies
/// between indexes must be acyclic. Put selected plugins and configuration
/// on the builder, never in a global or an argument to an index lookup.
pub trait Projection: Send + Sync + 'static {
    fn build(store: &PrototypeStore) -> Self;
}

/// A handful of cold indexes per game, not a per-entity component map.
/// Stable addresses give callers borrowed slices without a guard or unsafe.
/// Publish the typed cell before initializing its value so a projection can
/// ask for any other projection without holding a catalog lock.
#[derive(Default)]
pub(super) struct Projections(OnceLock<Box<Index>>);
struct Index {
    value: Box<dyn Any + Send + Sync>,
    next: Projections,
}

impl PrototypeStore {
    pub fn projection<T: Projection>(&self) -> &T {
        let mut next = &self.derived;
        loop {
            let node = next.0.get_or_init(|| {
                Box::new(Index {
                    value: Box::new(OnceLock::<T>::new()),
                    next: Projections::default(),
                })
            });
            if let Some(cell) = node.value.downcast_ref::<OnceLock<T>>() {
                return cell.get_or_init(|| T::build(self));
            }
            next = &node.next;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Annotation;
    use serde_json::json;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct Label(u32);
    impl Annotation for Label {}
    struct A(u32);
    struct B(u32);
    static CALLS: AtomicUsize = AtomicUsize::new(0);
    impl Projection for A {
        fn build(store: &PrototypeStore) -> Self {
            CALLS.fetch_add(1, Ordering::Relaxed);
            A(store.projection::<B>().0 + 1)
        }
    }
    impl Projection for B {
        fn build(store: &PrototypeStore) -> Self {
            B(store.resource::<Label>().unwrap().0)
        }
    }
    #[test]
    fn parallel_queries_only_build_once_and_follow_the_published_catalog() {
        let read = |n| {
            PrototypeStore::load_with(&json!({}), |builder| builder.attach_resource(Label(n)))
                .unwrap()
        };
        let store = read(7);
        std::thread::scope(|scope| {
            for _ in 0..8 {
                let clone = store.clone();
                scope.spawn(move || assert_eq!(clone.projection::<A>().0, 8));
            }
        });
        assert_eq!(CALLS.load(Ordering::Relaxed), 1);
        assert_eq!(read(9).projection::<A>().0, 10);
        assert_eq!(CALLS.load(Ordering::Relaxed), 2);
        assert_eq!(store.projection::<B>().0, 7);
    }
}
