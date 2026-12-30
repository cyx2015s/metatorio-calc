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
        let mut explicit = BTreeSet::from([Location::Space]);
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
            .map(|e| e.mechanic.location())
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
            if let Location::Planet(name) = &location
                && store.get(PrototypeGroup::Planet, name).is_some()
                && accessibility.is_accessible(&Accessible::Planet(name.clone()))
            {
                locations.insert(location);
            }
        }
        locations
    }

    pub fn sources(
        self,
        store: &PrototypeStore,
        accessibility: &Accessibility,
    ) -> Vec<LocatedDualVar> {
        natural_sources(store, self.locations(store, accessibility))
            .map(|(key, _)| key)
            .collect()
    }
}

/// The picker and the LP use the same physical sources. Preserve duplicate
/// keys at distinct sites without constructing an extra map per location.
pub(super) fn natural_sources(
    store: &PrototypeStore,
    locations: BTreeSet<Location>,
) -> impl Iterator<Item = (LocatedDualVar, f64)> {
    locations.into_iter().flat_map(move |location| {
        let flows = match &location {
            Location::Planet(name) => crate::planet::implicit_source_flows(store, name, None),
            Location::Space => metatorio_core::planet::space_source_flows(store),
        };
        flows
            .into_iter()
            .map(move |(key, price)| (LocatedDualVar::new(location.clone(), key), price))
    })
}
