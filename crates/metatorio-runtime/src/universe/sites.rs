//! Natural sources come from the locations the user mentioned. A budget
//! may additionally refer to an unlocked planet without a single machine.
//! Source discovery never needs coefficients, modules or a transport plan.
use super::*;
use crate::analysis::Indicator;
use metatorio_core::{Accessibility, Accessible};
use std::collections::BTreeSet;

/// Distinguish explicit locations from those mentioned only in an indicator.
/// Only the latter need the research check performed after resolving settings.
pub struct SourceSites {
    explicit: BTreeSet<Location>,
    metrics: BTreeSet<Location>,
}

impl SourceSites {
    pub(crate) fn collect<'a, 'm>(
        locations: impl IntoIterator<Item = &'a Location>,
        metrics: impl IntoIterator<Item = &'m Indicator>,
    ) -> Self {
        let mut explicit = BTreeSet::from([Location::space()]);
        for location in locations {
            // Thousands of rows can refer to the same planet.
            if !explicit.contains(location) {
                explicit.insert(location.clone());
            }
        }
        let metrics = metrics
            .into_iter()
            .flat_map(Indicator::supply_locations)
            .filter(|loc| !explicit.contains(*loc))
            .cloned()
            .collect();
        Self { explicit, metrics }
    }

    pub(super) fn frame<'a>(
        universe: &UniverseFrame,
        metrics: impl IntoIterator<Item = &'a Indicator>,
    ) -> Self {
        let locations = universe
            .mechanics
            .iter()
            .flat_map(|e| e.mechanic.sites())
            .chain(&universe.environment.retained)
            .chain(universe.balance_keys().map(|f| &f.location));
        Self::collect(locations, metrics)
    }

    pub(super) fn locations(
        self,
        store: &PrototypeStore,
        accessibility: &Accessibility,
    ) -> BTreeSet<Location> {
        let mut locations = self.explicit;
        // Metric-only planets must be real and accessible. The metric
        // cannot grant a previously unavailable energy or resource source.
        for location in self.metrics {
            if available(store, accessibility, &location) {
                locations.insert(location);
            }
        }
        locations
    }

    /// Addresses already in the table, including disabled cargo platforms.
    /// Listing pickable sites requires neither a solve nor source expansion.
    pub fn mentioned(&self) -> impl Iterator<Item = &Location> {
        self.explicit.iter().chain(&self.metrics)
    }

    pub fn sources(
        self,
        store: &PrototypeStore,
        accessibility: &Accessibility,
    ) -> Vec<LocatedDualVar> {
        natural_sources(store, self.locations(store, accessibility)).collect()
    }
}

/// The picker and the LP use the same physical sources. Preserve duplicate
/// keys at distinct sites without constructing an extra map per location.
pub(super) fn natural_sources(
    store: &PrototypeStore,
    locations: BTreeSet<Location>,
) -> impl Iterator<Item = LocatedDualVar> {
    locations.into_iter().flat_map(move |location| {
        let flows = location.natural_sources(store);
        flows
            .into_iter()
            .map(move |key| LocatedDualVar::new(location.clone(), key))
    })
}

pub(super) fn available(
    store: &PrototypeStore,
    accessibility: &Accessibility,
    location: &Location,
) -> bool {
    let Some(name) = location.environment().0 else {
        return true;
    };
    let group = if location.is_space() && store.get(PrototypeGroup::Planet, name).is_none() {
        PrototypeGroup::SpaceLocation
    } else {
        PrototypeGroup::Planet
    };
    store.get(group, name).is_some()
        && accessibility.is_accessible(&Accessible::for_prototype(group, name.into()))
}
