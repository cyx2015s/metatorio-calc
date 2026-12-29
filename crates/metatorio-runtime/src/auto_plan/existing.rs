//! Match physical configurations without serializing every candidate.
//! Index only the (small) requested or saved set. A bucket is a lookup
//! hint. Catalog defaults may alias explicit values on the same machine.
//! Fuel choices, beacon shares and every other physical role still count.
use metatorio_core::mechanic::{MechanicComponents, MechanicKind};
use std::collections::HashMap;

use metatorio_core::{IdWithQuality, LocalActivity, LocatedMechanic, Location};
use metatorio_data::store::{PrototypeGroup, PrototypeRecord, PrototypeStore};

// Ranking and fuel discovery can run while the site's thermal grades are
// growing. Share only the immutable membership index, not the mutable grades.
#[derive(Clone, Default)]
pub(super) struct Exclusions<'a>(Option<std::sync::Arc<Blocked<'a>>>);

struct Blocked<'a> {
    rows: Index<'a, LocalActivity>,
    families: std::collections::HashSet<(PrototypeGroup, &'a str, &'a str, &'a str)>,
}

impl<'a> Exclusions<'a> {
    pub(super) fn new(
        store: &'a PrototypeStore,
        disabled: impl Iterator<Item = &'a LocalActivity>,
    ) -> Self {
        let mut rows = Index::new(store);
        let mut families = std::collections::HashSet::new();
        for row in disabled {
            let fields = row.components();
            // Legacy rows could retain coal after a switch to electricity.
            // Once per disabled row, remove this impossible loadout from
            // the exclusion key ONLY. Fuel never affects its lookup bucket.
            // All consumers (ranking, physical rows, quotes, pricing) must
            // iterate precisely these entries in the same order.
            let choice = if fields.fuel.is_some_and(Option::is_some) && fields.excludes_fuel(store)
            {
                let mut owned = Box::new(row.clone());
                *owned.fuel_mut().expect("configured fuel role") = None;
                Indexed::Adjusted(owned)
            } else {
                Indexed::Borrowed(row)
            };
            rows.insert_at(row.bucket(), choice);
            // A family always admits empty slots and no beacons. Without a
            // disabled bare variant it cannot possibly be fully excluded.
            if let (Some(config), Some(machine)) = (fields.modules, fields.machine)
                && config.modules.is_empty()
                && config.beacons.is_empty()
            {
                let (group, operation) = if let Some(work) = fields.recipe {
                    (PrototypeGroup::Recipe, &work.id)
                } else if let Some(work) = fields.resource {
                    (PrototypeGroup::Entity, work)
                } else {
                    continue;
                };
                families.insert((
                    group,
                    operation.as_str(),
                    machine.id.as_str(),
                    machine.quality.as_str(),
                ));
            }
        }
        if rows.items.is_empty() {
            return Self::default();
        }
        Self(Some(std::sync::Arc::new(Blocked { rows, families })))
    }

    pub(super) fn iter(&self) -> impl Iterator<Item = &LocalActivity> + Clone {
        self.0
            .iter()
            .flat_map(|blocked| blocked.rows.items.iter().map(Indexed::value))
    }

    pub(super) fn is_empty(&self) -> bool {
        self.0.is_none()
    }

    pub(super) fn find(&self, row: &LocalActivity) -> Option<usize> {
        self.0.as_ref()?.rows.find(row)
    }

    /// A constant panel has no storage port at this site. A dormant
    /// accumulator from a ground configuration cannot distinguish it.
    pub(super) fn blocks_solar(
        &self,
        panel: &IdWithQuality,
        storage: Option<&IdWithQuality>,
    ) -> bool {
        let Some(blocked) = &self.0 else { return false };
        let bucket = Bucket::Local {
            location: None,
            kind: MechanicKind::Solar,
            machine: Some(panel),
            recipe: None,
            item: None,
            modules: &[],
        };
        blocked
            .rows
            .find_by(bucket, |m| {
                let row = m.references();
                row.machine == Some(panel) && storage.is_none_or(|s| row.accumulator == Some(s))
            })
            .is_some()
    }

    pub(super) fn blocks_process(&self, key: &metatorio_core::ProcessKey) -> bool {
        self.0.as_ref().is_some_and(|blocked| {
            blocked
                .rows
                .find_by(Bucket::Process(None, key), |_| true)
                .is_some()
        })
    }

    pub(super) fn affects(&self, op: PrototypeRecord<'_>, machine: &str, quality: &str) -> bool {
        self.0.as_ref().is_some_and(|blocked| {
            blocked
                .families
                .contains(&(op.group, op.name.as_str(), machine, quality))
        })
    }
}

#[derive(PartialEq, Eq, Hash)]
pub(crate) enum Bucket<'a> {
    Local {
        location: Option<&'a Location>,
        kind: MechanicKind,
        machine: Option<&'a IdWithQuality>,
        recipe: Option<&'a IdWithQuality>,
        item: Option<&'a IdWithQuality>,
        modules: &'a [IdWithQuality],
    },
    Process(Option<&'a Location>, &'a metatorio_core::ProcessKey),
    Export(&'a Location, &'a IdWithQuality),
    Drop(&'a Location, &'a IdWithQuality),
}

pub(crate) fn local<'a>(
    mechanic: MechanicComponents<'a>,
    location: Option<&'a Location>,
) -> Bucket<'a> {
    if let Some(key) = mechanic.process {
        return Bucket::Process(location, key);
    }
    let refs = mechanic.references();
    Bucket::Local {
        location,
        kind: mechanic.kind,
        machine: refs.machine,
        recipe: refs.recipe,
        item: refs.item,
        modules: refs.modules.map_or(&[], |m| m.modules.as_slice()),
    }
}

pub(crate) trait Configuration: PartialEq {
    fn bucket(&self) -> Bucket<'_>;
    fn same_operation(&self, other: &Self, store: &PrototypeStore) -> bool;
}

impl Configuration for LocalActivity {
    fn same_operation(&self, other: &Self, store: &PrototypeStore) -> bool {
        self.components().same_operation(other.components(), store)
    }

    fn bucket(&self) -> Bucket<'_> {
        local(self.components(), None)
    }
}

impl Configuration for LocatedMechanic {
    fn same_operation(&self, other: &Self, store: &PrototypeStore) -> bool {
        match (self, other) {
            (Self::Local(a), Self::Local(b)) => {
                a.location == b.location && a.mechanic.same_operation(&b.mechanic, store)
            }
            _ => self == other,
        }
    }

    fn bucket(&self) -> Bucket<'_> {
        match self {
            Self::Local(m) => local(m.mechanic.components(), Some(&m.location)),
            Self::RocketExport(m) => Bucket::Export(&m.location, &m.item),
            Self::OrbitalDrop(m) => Bucket::Drop(&m.location, &m.item),
        }
    }
}

// Keep the ordered sequence and lookup together. Box only a legacy
// adjustment, never copy module arrays for normal rows or large plans.
enum Indexed<'a, M> {
    Borrowed(&'a M),
    Adjusted(Box<M>),
}
impl<M> Indexed<'_, M> {
    fn value(&self) -> &M {
        match self {
            Self::Borrowed(m) => m,
            Self::Adjusted(m) => m,
        }
    }
}

pub(crate) struct Index<'a, M> {
    store: &'a PrototypeStore,
    buckets: HashMap<Bucket<'a>, Vec<usize>>,
    items: Vec<Indexed<'a, M>>,
}

impl<'a, M: Configuration> Index<'a, M> {
    fn new(store: &'a PrototypeStore) -> Self {
        Self {
            store,
            buckets: HashMap::new(),
            items: Vec::new(),
        }
    }

    fn insert(&mut self, m: &'a M) -> usize {
        self.insert_at(m.bucket(), Indexed::Borrowed(m))
    }

    fn insert_at(&mut self, key: Bucket<'a>, choice: Indexed<'a, M>) -> usize {
        let entries = self.buckets.entry(key).or_default();
        if let Some(&id) = entries.iter().find(|&&i| {
            self.items[i]
                .value()
                .same_operation(choice.value(), self.store)
        }) {
            return id;
        }
        let id = self.items.len();
        entries.push(id);
        self.items.push(choice);
        id
    }

    pub(crate) fn find(&self, m: &M) -> Option<usize> {
        self.find_by(m.bucket(), |item| item.same_operation(m, self.store))
    }

    /// A borrowed component row can use the same index as a complete
    /// configuration. A bucket hit still requires a complete comparison.
    pub(crate) fn find_by(&self, key: Bucket<'_>, equal: impl Fn(&M) -> bool) -> Option<usize> {
        self.buckets
            .get(&key)?
            .iter()
            .copied()
            .find(|&i| equal(self.items[i].value()))
    }
}

/// First occurrences in request order. Scan the enumerator's output without
/// retaining a key per generated column, even on the full-enumeration path.
pub(crate) fn additions<'a, 'b, M: Configuration + 'a + 'b>(
    store: &PrototypeStore,
    requested: impl IntoIterator<Item = &'a M>,
    existing: impl IntoIterator<Item = &'b M>,
) -> Vec<&'a M> {
    missing(
        store,
        requested.into_iter().map(|m| (m, m)),
        existing,
        |index, m| index.find(m),
    )
}

/// Share the append policy between the frozen candidate list and live
/// component rows. Return a reference or a position chosen by the caller.
pub(crate) fn missing<'a, M: Configuration + 'a, T, R>(
    store: &PrototypeStore,
    requested: impl IntoIterator<Item = (&'a M, T)>,
    existing: impl IntoIterator<Item = R>,
    lookup: impl Fn(&Index<'_, M>, R) -> Option<usize>,
) -> Vec<T> {
    let mut index = Index::new(store);
    let mut missing = Vec::new();
    for (m, value) in requested {
        if index.insert(m) == missing.len() {
            missing.push(Some(value));
        }
    }
    let mut left = missing.len();
    if left != 0 {
        for m in existing {
            if let Some(i) = lookup(&index, m)
                && missing[i].take().is_some()
            {
                left -= 1;
                if left == 0 {
                    break;
                }
            }
        }
    }
    missing.into_iter().flatten().collect()
}

/// One FIFO per distinct request without allocating a vector per occurrence.
/// The same policy matches frozen records and directly borrowed World rows.
pub(crate) fn reservations<'a, M: Configuration, R>(
    store: &'a PrototypeStore,
    planned: &'a [M],
    lookup: impl Fn(&Index<'_, M>, R) -> Option<usize>,
) -> impl FnMut(R) -> Option<usize> {
    let mut index = Index::new(store);
    let mut heads: Vec<Option<usize>> = Vec::new();
    let mut next = vec![None; planned.len()];
    for (i, item) in planned.iter().enumerate().rev() {
        let slot = index.insert(item);
        if slot == heads.len() {
            heads.push(None);
        }
        next[i] = heads[slot].replace(i);
    }
    move |row| {
        let slot = lookup(&index, row)?;
        let request = heads[slot]?;
        heads[slot] = next[request];
        Some(request)
    }
}

#[cfg(all(test, feature = "highs"))]
pub(crate) fn assignments<'a, M: Configuration + 'a>(
    store: &PrototypeStore,
    original: impl Iterator<Item = Option<&'a M>>,
    planned: &[M],
) -> Vec<Option<usize>> {
    let mut take = reservations(store, planned, |index, m| index.find(m));
    let mut selected = vec![None; planned.len()];
    for (i, entry) in original.enumerate() {
        if let Some(request) = entry.and_then(&mut take) {
            selected[request] = Some(i);
        }
    }
    selected
}

/// Exact disabled matches have been removed from generated candidates.
/// An enabled twin is still a valid manual input. It keeps its entity on commit.
pub(crate) fn additional_located<'a>(
    store: &PrototypeStore,
    universe: &'a crate::UniverseFrame,
    generated: &[crate::document::UniverseMechanicEntry],
) -> Vec<&'a LocatedMechanic> {
    additions(
        store,
        universe
            .mechanics
            .iter()
            .filter(|e| e.enabled)
            .map(|e| &e.mechanic),
        generated.iter().map(|e| &e.mechanic),
    )
}

#[cfg(all(test, feature = "highs"))]
mod tests {
    use super::*;
    use metatorio_core::{BeaconConfig, LocalLocatedMechanic, RecipeMechanic};

    fn row(n: u32) -> LocatedMechanic {
        let mut r = RecipeMechanic {
            recipe: IdWithQuality::new(format!("item-{}", n % 2), "normal"),
            ..Default::default()
        };
        let beacon = BeaconConfig {
            share: 1. + ((n / 2) % 4) as f64 / 16.,
            ..Default::default()
        };
        r.module_config.beacons.push(beacon);
        LocatedMechanic::Local(LocalLocatedMechanic {
            location: Location::planet(if n % 16 < 8 { "a" } else { "b" }),
            mechanic: LocalActivity::recipe(r),
        })
    }

    #[test]
    fn matching_agrees_with_direct_comparisons_including_disabled_duplicates_and_bucket_collisions()
    {
        let store = PrototypeStore::load(&serde_json::json!({})).unwrap();
        let mut state = 41u32;
        let mut next = || {
            state = state.wrapping_mul(1664525).wrapping_add(1013904223);
            state >> 12
        };
        for _ in 0..256 {
            let old: Vec<_> = (0..next() % 64)
                .map(|_| (next() % 4 != 0).then(|| row(next())))
                .collect();
            let requested: Vec<_> = (0..next() % 64).map(|_| row(next())).collect();
            let mut available: Vec<_> = old.iter().map(Option::as_ref).collect();
            let expected: Vec<_> = requested
                .iter()
                .map(|request| {
                    let i = available.iter().position(|&m| m == Some(request))?;
                    available[i] = None;
                    Some(i)
                })
                .collect();
            assert_eq!(
                assignments(&store, old.iter().map(Option::as_ref), &requested),
                expected
            );
            let mut extra = Vec::new();
            for m in &requested {
                if !old.iter().flatten().any(|e| e == m) && !extra.contains(&m) {
                    extra.push(m);
                }
            }
            assert_eq!(additions(&store, &requested, old.iter().flatten()), extra);
        }
    }
}
