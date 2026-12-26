//! Optional ordering for a single list of providers, independent of other slots.
//! The owner can sort during assembly and keep just the returned items.
//! IDs are local to this list. Reuse a public constant for each shared ID.
//! A typo in an optional dependency is indistinguishable from an absent plugin.
//! Use explicit edges for meaningful order, since renaming an ID can break ties
//! differently.
//!
//! ```
//! use ecs_app::order::{Node, order};
//! let phases = order(vec![
//!     Node::new("move", 2).after("spawn"),
//!     Node::new("spawn", 1),
//! ])?;
//! assert_eq!(phases, [1, 2]);
//! # Ok::<(), ecs_app::order::Error>(())
//! ```
use crate::{Slot, Slots};
use std::any::type_name;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

/// Unique within one call to [`order()`].
pub type Id = &'static str;

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    Duplicate(Id),
    Missing {
        owner: Id,
        dependency: Id,
    },
    /// A closed path in execution order, including the first ID again at the end.
    Cycle(Vec<Id>),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Duplicate(id) => write!(f, "duplicate node {id:?}"),
            Self::Missing { owner, dependency } => {
                write!(f, "node {owner:?} requires missing node {dependency:?}")
            }
            Self::Cycle(path) => write!(f, "cyclic order: {}", path.join(" -> ")),
        }
    }
}

impl std::error::Error for Error {}

/// An ordering failure qualified by its slot. Node IDs are local to a slot.
#[derive(Debug, PartialEq, Eq)]
pub struct SlotError {
    /// Diagnostic type name of the slot, independent of its provider type.
    pub slot: &'static str,
    pub cause: Error,
}

impl fmt::Display for SlotError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.slot, self.cause)
    }
}

impl std::error::Error for SlotError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.cause)
    }
}

/// Automatically implemented for every [`Slot`] whose item is a [`Node`].
pub trait OrderedSlot: Slot<Item = Node<Self::Provider>> {
    type Provider: 'static;
}

impl<T: 'static, S: Slot<Item = Node<T>> + ?Sized> OrderedSlot for S {
    type Provider = T;
}

impl Slots<'_> {
    /// Claim a slot once and [sort](order()) its providers. The slot remains
    /// claimed even on error. Use [`Self::take`] for installation order.
    ///
    /// ```
    /// use ecs_app::{App, Slot, order::Node};
    /// struct Phase;
    /// impl Slot for Phase { type Item = Node<u32>; }
    /// let mut app = App::new();
    /// app.provide::<Phase>(Node::new("move", 2).after("spawn"));
    /// app.provide::<Phase>(Node::new("spawn", 1));
    /// let phases = app.try_finish(|slots| slots.take_ordered::<Phase>())?;
    /// assert_eq!(phases, [1, 2]);
    /// # Ok::<(), ecs_app::SlotError>(())
    /// ```
    #[track_caller]
    pub fn take_ordered<S: OrderedSlot + ?Sized>(&mut self) -> Result<Vec<S::Provider>, SlotError> {
        self.take_projected::<S, _>(|_, item| item)
    }

    /// Like [`Self::take_ordered`], retaining local node IDs for diagnostics.
    #[track_caller]
    pub fn take_ordered_with_ids<S: OrderedSlot + ?Sized>(
        &mut self,
    ) -> Result<Vec<(Id, S::Provider)>, SlotError> {
        self.take_projected::<S, _>(|id, item| (id, item))
    }

    #[track_caller]
    fn take_projected<S: OrderedSlot + ?Sized, U>(
        &mut self,
        project: impl Fn(Id, S::Provider) -> U,
    ) -> Result<Vec<U>, SlotError> {
        order_by(self.take::<S>(), project).map_err(|cause| SlotError {
            slot: type_name::<S>(),
            cause,
        })
    }
}

#[derive(Clone, Copy)]
enum Relation {
    Requires,
    Before,
    After,
    BeforeIfPresent,
    AfterIfPresent,
}

/// An item and its local ordering constraints. The item need not be cloneable.
#[must_use]
pub struct Node<T> {
    id: Id,
    item: T,
    constraints: Vec<(Relation, Id)>,
}

impl<T> Node<T> {
    pub fn new(id: Id, item: T) -> Self {
        Self {
            id,
            item,
            constraints: Vec::new(),
        }
    }

    /// Require the other node to exist without imposing an order.
    pub fn requires(mut self, other: Id) -> Self {
        self.constraints.push((Relation::Requires, other));
        self
    }

    /// Require the other node to exist and precede this one.
    pub fn after(mut self, other: Id) -> Self {
        self.constraints.push((Relation::After, other));
        self
    }

    /// Require the other node to exist and follow this one.
    pub fn before(mut self, other: Id) -> Self {
        self.constraints.push((Relation::Before, other));
        self
    }

    /// Run after the other node if it exists.
    pub fn after_if_present(mut self, other: Id) -> Self {
        self.constraints.push((Relation::AfterIfPresent, other));
        self
    }

    /// Run before the other node if it exists.
    pub fn before_if_present(mut self, other: Id) -> Self {
        self.constraints.push((Relation::BeforeIfPresent, other));
        self
    }
}

/// Topologically sort the items, always choosing the lexically smallest ready ID.
/// Registration order has no effect on a successful result. Duplicate IDs,
/// missing required nodes and ordering cycles return an [`Error`].
pub fn order<T>(nodes: Vec<Node<T>>) -> Result<Vec<T>, Error> {
    order_by(nodes, |_, item| item)
}

fn order_by<T, U>(nodes: Vec<Node<T>>, project: impl Fn(Id, T) -> U) -> Result<Vec<U>, Error> {
    let mut all = BTreeMap::new();
    for node in nodes {
        let id = node.id;
        if all.insert(id, node).is_some() {
            return Err(Error::Duplicate(id));
        }
    }
    let mut deps: BTreeMap<Id, BTreeSet<Id>> =
        all.keys().map(|&id| (id, BTreeSet::new())).collect();
    let mut next = BTreeMap::<Id, Vec<Id>>::new();
    for (&owner, n) in &all {
        for &(relation, dependency) in &n.constraints {
            if !all.contains_key(dependency) {
                if matches!(
                    relation,
                    Relation::BeforeIfPresent | Relation::AfterIfPresent
                ) {
                    continue;
                }
                return Err(Error::Missing { owner, dependency });
            }
            let (from, to) = match relation {
                Relation::Requires => continue,
                Relation::Before | Relation::BeforeIfPresent => (owner, dependency),
                Relation::After | Relation::AfterIfPresent => (dependency, owner),
            };
            if deps.get_mut(to).unwrap().insert(from) {
                next.entry(from).or_default().push(to);
            }
        }
    }
    let mut ready: BTreeSet<Id> = deps
        .iter()
        .filter_map(|(&id, d)| d.is_empty().then_some(id))
        .collect();
    let mut out = Vec::with_capacity(all.len());
    while let Some(id) = ready.pop_first() {
        out.push(project(id, all.remove(id).unwrap().item));
        for to in next.remove(id).unwrap_or_default() {
            let left = deps.get_mut(to).unwrap();
            left.remove(id);
            if left.is_empty() {
                ready.insert(to);
            }
        }
    }
    if let Some(&start) = all.keys().next() {
        // Every remaining node has a remaining predecessor. Walk backwards to
        // the first repeated node, discarding any downstream tail.
        let mut path = vec![];
        let mut seen = BTreeMap::new();
        let mut id = start;
        loop {
            if let Some(i) = seen.insert(id, path.len()) {
                path.push(id);
                let mut cycle = path.split_off(i);
                cycle.reverse();
                return Err(Error::Cycle(cycle));
            }
            path.push(id);
            id = *deps[id].first().unwrap();
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::App;

    struct First;
    struct Second;
    impl Slot for First {
        type Item = Node<Id>;
    }
    impl Slot for Second {
        type Item = Node<Id>;
    }

    #[test]
    fn ids_follow_their_providers_after_sorting() {
        let mut app = App::new();
        app.provide::<First>(Node::new("a", "last").after("b"));
        app.provide::<First>(Node::new("b", "first"));
        let items = app
            .try_finish(|slots| slots.take_ordered_with_ids::<First>())
            .unwrap();
        assert_eq!(items, [("b", "first"), ("a", "last")]);
    }

    fn item(id: Id) -> Node<Id> {
        Node::new(id, id)
    }

    #[test]
    fn empty_list_and_mutual_presence_requirements() {
        assert!(order::<()>(vec![]).unwrap().is_empty());
        assert_eq!(
            order(vec![item("b").requires("a"), item("a").requires("b")]),
            Ok(vec!["a", "b"])
        );
    }

    #[test]
    fn deterministic_ties_and_optional_edges() {
        assert_eq!(
            order(vec![
                item("z"),
                item("a").requires("z").after_if_present("k")
            ]),
            Ok(vec!["a", "z"])
        );
        assert_eq!(
            order(vec![
                item("k"),
                item("z"),
                item("a").requires("z").after_if_present("k")
            ]),
            Ok(vec!["k", "a", "z"])
        );
        assert_eq!(
            order(vec![item("z").before("a"), item("a").after("z")]),
            Ok(vec!["z", "a"])
        );
        assert_eq!(
            order(vec![
                item("z").before_if_present("a").before_if_present("absent"),
                item("a")
            ]),
            Ok(vec!["z", "a"])
        );
    }

    #[test]
    fn rejects_missing_and_duplicate() {
        assert_eq!(
            order(vec![item("a").after("b")]),
            Err(Error::Missing {
                owner: "a",
                dependency: "b"
            })
        );
        assert_eq!(
            order(vec![item("a"), item("a")]),
            Err(Error::Duplicate("a"))
        );
        assert_eq!(
            order(vec![item("a").before("b")]),
            Err(Error::Missing {
                owner: "a",
                dependency: "b"
            })
        );
    }

    #[test]
    fn reports_only_the_cycle() {
        assert_eq!(
            order(vec![
                item("a").after("b"),
                item("b").before("c"),
                item("c").before("d"),
                item("d").before("b")
            ]),
            Err(Error::Cycle(vec!["b", "c", "d", "b"]))
        );
        assert_eq!(
            order(vec![item("a").before("a")]),
            Err(Error::Cycle(vec!["a", "a"]))
        );
    }

    #[test]
    fn same_two_modules_can_have_opposite_orders_in_two_slots() {
        let mut app = App::new();
        app.provide::<First>(item("fire"));
        app.provide::<Second>(item("fire").after("water"));
        app.provide::<First>(item("water").after("fire"));
        app.provide::<Second>(item("water"));
        app.finish(|slots| {
            assert_eq!(slots.take_ordered::<First>().unwrap(), ["fire", "water"]);
            assert_eq!(slots.take_ordered::<Second>().unwrap(), ["water", "fire"]);
        });
    }

    #[test]
    fn slot_error_preserves_cycle_and_its_source() {
        let mut app = App::new();
        app.provide::<First>(item("a").after("a"));
        let err = app.try_finish(|s| s.take_ordered::<First>()).unwrap_err();
        assert_eq!(err.slot, type_name::<First>());
        assert_eq!(err.cause, Error::Cycle(vec!["a", "a"]));
        assert_eq!(err.to_string(), format!("{}: {}", err.slot, err.cause));
        assert_eq!(
            std::error::Error::source(&err).unwrap().downcast_ref(),
            Some(&err.cause)
        );
    }

    #[test]
    #[should_panic(expected = "plugin slot already claimed")]
    fn failed_order_still_claims_the_slot() {
        let mut app = App::new();
        app.provide::<First>(item("a").requires("b"));
        app.finish(|s| {
            assert!(s.take_ordered::<Second>().unwrap().is_empty());
            assert!(s.take_ordered::<First>().is_err());
            s.take::<First>();
        });
    }
}
