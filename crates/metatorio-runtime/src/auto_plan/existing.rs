//! Match physical configurations without serializing every candidate.
//! Index only the (small) requested or saved set. A bucket is a lookup
//! hint, never a definition of equality. In particular fuel, beacon share,
//! temperatures and every future field must still compare equal.
use std::collections::HashMap;
use std::mem::{Discriminant, discriminant};

use metatorio_core::{IdWithQuality, LocatedMechanic, Location, Mechanic};

#[derive(PartialEq, Eq, Hash)]
pub(crate) enum Bucket<'a> {
    Local {
        location: Option<&'a Location>,
        kind: Discriminant<Mechanic>,
        machine: Option<&'a IdWithQuality>,
        recipe: Option<&'a IdWithQuality>,
        item: Option<&'a IdWithQuality>,
        modules: &'a [IdWithQuality],
    },
    Export(&'a Location, &'a IdWithQuality),
    Drop(&'a Location, &'a IdWithQuality),
}

fn local<'a>(mechanic: &'a Mechanic, location: Option<&'a Location>) -> Bucket<'a> {
    let refs = mechanic.references();
    Bucket::Local {
        location,
        kind: discriminant(mechanic),
        machine: refs.machine,
        recipe: refs.recipe,
        item: refs.item,
        modules: refs.modules.map_or(&[], |m| m.modules.as_slice()),
    }
}

pub(crate) trait Configuration: PartialEq {
    fn bucket(&self) -> Bucket<'_>;
}

impl Configuration for Mechanic {
    fn bucket(&self) -> Bucket<'_> {
        local(self, None)
    }
}

impl Configuration for LocatedMechanic {
    fn bucket(&self) -> Bucket<'_> {
        match self {
            Self::Local(m) => local(&m.mechanic, Some(&m.location)),
            Self::RocketExport(m) => Bucket::Export(&m.location, &m.item),
            Self::OrbitalDrop(m) => Bucket::Drop(&m.location, &m.item),
        }
    }
}

pub(crate) struct Index<'a, M> {
    buckets: HashMap<Bucket<'a>, Vec<(&'a M, usize)>>,
    len: usize,
}

impl<'a, M: Configuration> Index<'a, M> {
    pub(crate) fn new() -> Self {
        Self {
            buckets: HashMap::new(),
            len: 0,
        }
    }

    pub(crate) fn insert(&mut self, m: &'a M) -> usize {
        let entries = self.buckets.entry(m.bucket()).or_default();
        if let Some((_, id)) = entries.iter().find(|(item, _)| *item == m) {
            return *id;
        }
        let id = self.len;
        entries.push((m, id));
        self.len += 1;
        id
    }

    pub(crate) fn find(&self, m: &M) -> Option<usize> {
        self.buckets
            .get(&m.bucket())?
            .iter()
            .find_map(|(item, id)| (*item == m).then_some(*id))
    }
}

/// First occurrences in request order. Scan the enumerator's output without
/// retaining a key per generated column, even on the full-enumeration path.
pub(crate) fn additions<'a, 'b, M: Configuration + 'a + 'b>(
    requested: impl IntoIterator<Item = &'a M>,
    existing: impl IntoIterator<Item = &'b M>,
) -> Vec<&'a M> {
    let mut index = Index::new();
    let mut missing = Vec::new();
    for m in requested {
        if index.insert(m) == missing.len() {
            missing.push(Some(m));
        }
    }
    let mut left = missing.len();
    if left != 0 {
        for m in existing {
            if let Some(i) = index.find(m)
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

/// Reserve one original row per occurrence, in display order. Two identical
/// configurations may be intentionally separate editable entries.
pub(crate) fn assignments<'a, M: Configuration + 'a>(
    original: impl DoubleEndedIterator<Item = Option<&'a M>> + ExactSizeIterator,
    planned: &[M],
) -> Vec<Option<usize>> {
    let mut index = Index::new();
    let mut rows: Vec<Vec<usize>> = Vec::new();
    for (i, entry) in original.enumerate().rev() {
        if let Some(entry) = entry {
            let slot = index.insert(entry);
            if slot == rows.len() {
                rows.push(Vec::new());
            }
            rows[slot].push(i);
        }
    }
    planned
        .iter()
        .map(|m| index.find(m).and_then(|slot| rows[slot].pop()))
        .collect()
}

/// A disabled universe entry remains a draft in append mode. Only enabled
/// entries are manual inputs. A generated local or route may still match the
/// draft, in which case the editor appends an enabled row with its own ID.
pub(crate) fn additional_located<'a>(
    universe: &'a crate::UniverseDocument,
    generated: &[crate::document::UniverseMechanicEntry],
) -> Vec<&'a LocatedMechanic> {
    additions(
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
            mechanic: Mechanic::Recipe(r),
        })
    }

    #[test]
    fn matching_agrees_with_direct_comparisons_including_disabled_duplicates_and_bucket_collisions()
    {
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
                assignments(old.iter().map(Option::as_ref), &requested),
                expected
            );
            let mut extra = Vec::new();
            for m in &requested {
                if !old.iter().flatten().any(|e| e == m) && !extra.contains(&m) {
                    extra.push(m);
                }
            }
            assert_eq!(additions(&requested, old.iter().flatten()), extra);
        }
    }
}
