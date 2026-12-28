//! Install plugins once, then hand each extension point to its owner.
//! Each [`Slot`] defines the type of item it accepts. After [`App::finish`],
//! the owner decides when to invoke its providers and what to lend them.
//! To declare dependencies within a slot, use [`order::Node<T>`] as its
//! item and call [`Slots::take_ordered`] inside [`App::try_finish`]. Other slots
//! still receive items in installation order.
//!
//! ```
//! use ecs_app::{App, Slot};
//!
//! trait Counter { fn next(&mut self) -> usize; }
//! impl Slot for dyn Counter { type Item = Box<Self>; }
//! #[derive(Default)]
//! struct Ticks(usize);
//! impl Counter for Ticks {
//!     fn next(&mut self) -> usize { self.0 += 1; self.0 }
//! }
//! let mut counters = App::new()
//!     .add(|app: &mut App| app.provide::<dyn Counter>(Box::new(Ticks::default())))
//!     .finish(|slots| slots.take::<dyn Counter>());
//! assert_eq!(counters[0].next(), 1);
//! ```
pub mod order;
pub use order::{OrderedSlot, SlotError};

use std::any::{Any, TypeId, type_name};
use std::collections::{HashMap, HashSet};

/// A slot is keyed by its own type. Distinct slots can store the same item type.
/// Use separate structs for distinct keys. Type aliases share the original key.
///
/// ```compile_fail
/// use ecs_app::{App, Slot};
/// struct Count;
/// impl Slot for Count { type Item = u32; }
/// App::new().provide::<Count>("wrong type");
/// ```
pub trait Slot: 'static {
    type Item: 'static;
}

pub trait Plugin {
    fn build(self, app: &mut App);
}

impl<F: FnOnce(&mut App)> Plugin for F {
    fn build(self, app: &mut App) {
        self(app)
    }
}

#[derive(Default)]
pub struct App {
    entries: HashMap<TypeId, Entry>,
}

impl App {
    pub fn new() -> Self {
        Self::default()
    }

    /// Install in call order. A plugin can also install other plugins.
    #[must_use]
    #[allow(clippy::should_implement_trait)]
    pub fn add(mut self, plugin: impl Plugin) -> Self {
        self.install(plugin);
        self
    }

    pub fn install(&mut self, plugin: impl Plugin) {
        plugin.build(self);
    }

    /// Append one item to the named slot, preserving installation order.
    pub fn provide<S: Slot + ?Sized>(&mut self, provider: S::Item) {
        append::<S>(&mut self.entries, provider);
    }

    /// End installation and transfer ownership. No registry is needed at runtime.
    /// Panics if a plugin was installed without a consumer for its slot.
    #[track_caller]
    pub fn finish<T>(self, assemble: impl FnOnce(&mut Slots<'_>) -> T) -> T {
        let Ok(result) = self.try_finish(|s| Ok::<T, std::convert::Infallible>(assemble(s)));
        result
    }

    /// Return an assembly error unchanged, even if some slots are still pending.
    /// Installation and assembly side effects are not rolled back.
    ///
    /// # Panics
    ///
    /// As in [`Self::finish`], leaving providers unclaimed after successful
    /// assembly or taking a slot twice is a programming error.
    #[track_caller]
    pub fn try_finish<T, E>(
        mut self,
        assemble: impl FnOnce(&mut Slots<'_>) -> Result<T, E>,
    ) -> Result<T, E> {
        let result = assemble(&mut Slots {
            entries: &mut self.entries,
            claimed: HashSet::new(),
        })?;
        if let Some(entry) = self.entries.values().next() {
            panic!("unclaimed plugin slot: {}", entry.name);
        }
        Ok(result)
    }
}

fn append<S: Slot + ?Sized>(entries: &mut HashMap<TypeId, Entry>, provider: S::Item) {
    let slot = entries.entry(TypeId::of::<S>()).or_insert_with(|| Entry {
        name: type_name::<S>(),
        providers: Box::new(Vec::<S::Item>::new()),
    });
    slot.providers
        .downcast_mut::<Vec<S::Item>>()
        .unwrap()
        .push(provider);
}

struct Entry {
    name: &'static str,
    providers: Box<dyn Any>,
}

/// A scoped view of the current assembly. Only the provider vectors
/// obtained through [`Self::take`] may outlive the callback.
///
/// ```compile_fail
/// use ecs_app::App;
/// let escaped = App::new().finish(|s| std::mem::take(s));
/// ```
///
/// ```compile_fail
/// use ecs_app::App;
/// App::new().finish(|outer| {
///     App::new().finish(|inner| std::mem::swap(outer, inner));
/// });
/// ```
pub struct Slots<'a> {
    entries: &'a mut HashMap<TypeId, Entry>,
    claimed: HashSet<TypeId>,
}

impl Slots<'_> {
    /// Local host diagnostic. Report unused slots before committing assembly.
    pub fn unclaimed_names(&self) -> impl Iterator<Item = &'static str> + '_ {
        self.entries.values().map(|entry| entry.name)
    }

    /// Bind a downstream provider after consuming its prerequisites. Entries
    /// installed by the application keep their relative order. A slot cannot
    /// be reopened after its owner has taken it, even when it was empty.
    pub fn provide<S: Slot + ?Sized>(&mut self, provider: S::Item) -> Result<(), String> {
        if self.claimed.contains(&TypeId::of::<S>()) {
            return Err(format!("plugin slot already claimed: {}", type_name::<S>()));
        }
        append::<S>(self.entries, provider);
        Ok(())
    }

    /// Take all providers in installation order. An empty slot yields an empty list.
    /// Panics if a second owner tries to claim the same slot.
    #[track_caller]
    pub fn take<S: Slot + ?Sized>(&mut self) -> Vec<S::Item> {
        assert!(
            self.claimed.insert(TypeId::of::<S>()),
            "plugin slot already claimed: {}",
            type_name::<S>()
        );
        self.entries
            .remove(&TypeId::of::<S>())
            .map_or_else(Vec::new, |entry| {
                *entry.providers.downcast::<Vec<S::Item>>().unwrap()
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    struct Tick;
    impl Slot for Tick {
        type Item = Box<dyn FnMut() -> usize>;
    }

    struct Empty;
    impl Slot for Empty {
        type Item = fn();
    }

    #[test]
    fn late_binding_keeps_order_and_cannot_reopen_a_consumed_slot() {
        struct Input;
        struct Output;
        impl Slot for Input {
            type Item = usize;
        }
        impl Slot for Output {
            type Item = usize;
        }
        let mut app = App::new();
        app.provide::<Input>(3);
        app.provide::<Output>(1);
        app.try_finish(|slots| {
            let n = slots.take::<Input>()[0];
            slots.provide::<Output>(n * 2)?;
            assert!(slots.provide::<Input>(1).is_err());
            assert!(slots.take::<Empty>().is_empty());
            assert!(slots.provide::<Empty>(|| {}).is_err());
            assert_eq!(slots.take::<Output>(), [1, 6]);
            Ok::<(), String>(())
        })
        .unwrap();
    }

    #[test]
    fn same_item_different_keys() {
        struct Before;
        struct After;
        impl Slot for Before {
            type Item = fn(&mut String);
        }
        impl Slot for After {
            type Item = fn(&mut String);
        }
        let mut text = String::new();
        App::new()
            .add(|app: &mut App| {
                app.provide::<After>(|s| s.push('C'));
                app.provide::<Before>(|s| s.push('A'));
                app.provide::<Before>(|s| s.push('B'));
            })
            .finish(|s| {
                let after = s.take::<After>();
                for f in s.take::<Before>() {
                    f(&mut text);
                }
                for f in after {
                    f(&mut text);
                }
            });
        assert_eq!(text, "ABC");
    }

    struct Pair;
    impl Plugin for Pair {
        fn build(self, app: &mut App) {
            let mut count = 0;
            app.provide::<Tick>(Box::new(move || {
                count += 1;
                count
            }));
            app.install(|app: &mut App| app.provide::<Tick>(Box::new(|| 42)));
        }
    }

    #[test]
    fn nested_installation_preserves_order_state_and_isolation() {
        let make = || {
            App::new().add(Pair).finish(|slots| {
                assert!(slots.take::<Empty>().is_empty());
                slots.take::<Tick>()
            })
        };
        let mut a = make();
        assert_eq!(a[0](), 1);
        assert_eq!(a[1](), 42);
        assert_eq!(a[0](), 2);
        assert_eq!(make()[0](), 1);
    }

    #[test]
    #[should_panic(expected = "already claimed")]
    fn a_slot_has_only_one_owner() {
        App::new().add(Pair).finish(|slots| {
            let _first = slots.take::<Tick>();
            let _second = slots.take::<Tick>();
        });
    }

    #[test]
    fn nested_assembly_preserves_outer_claims_and_pending_entries() {
        let mut handlers = App::new().add(Pair).finish(|outer| {
            assert!(outer.take::<Empty>().is_empty());
            let err = App::new().add(Pair).try_finish(|inner| {
                assert!(inner.take::<Empty>().is_empty());
                Err::<(), _>("cancel nested assembly")
            });
            assert!(err.is_err());
            outer.take::<Tick>()
        });
        assert_eq!(handlers.len(), 2);
        assert_eq!(handlers[1](), 42);
    }

    #[test]
    fn assembly_errors_take_precedence_over_unclaimed_slots() {
        let result = App::new()
            .add(Pair)
            .try_finish(|_| Err::<(), _>("invalid order"));
        assert_eq!(result, Err("invalid order"));
    }

    #[test]
    #[should_panic(expected = "unclaimed plugin slot")]
    fn missing_consumer_is_reported_at_startup() {
        App::new().add(Pair).finish(|_| ());
    }
}
