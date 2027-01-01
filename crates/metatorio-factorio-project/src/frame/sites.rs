//! Natural sources come from the locations the user mentioned. A budget
//! may additionally refer to an unlocked planet without a single machine.
//! Source discovery never needs coefficients, modules or a transport plan.
use super::FactoryFrame;
use crate::budget::Indicator;
use metatorio_core::Accessibility;
use metatorio_core::{Location, Resource};
use metatorio_data::store::PrototypeStore;
use std::collections::BTreeSet;

/// Distinguish explicit locations from those mentioned only in an indicator.
/// Only the latter need the research check performed after resolving settings.
pub struct SourceSites {
    explicit: BTreeSet<Location>,
    ambient: Option<crate::FactoryEnvironment>,
    metrics: BTreeSet<Location>,
}

impl SourceSites {
    pub(crate) fn collect<'a, 'm>(
        environment: &crate::FactoryEnvironment,
        locations: impl IntoIterator<Item = &'a Location>,
        metrics: impl IntoIterator<Item = &'m Indicator>,
    ) -> Self {
        let mut explicit: BTreeSet<_> = environment.default_location().into_iter().collect();
        let ambient = explicit.is_empty().then(|| environment.clone());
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
        Self {
            explicit,
            metrics,
            ambient,
        }
    }

    pub fn frame<'a>(
        store: &PrototypeStore,
        universe: &FactoryFrame,
        metrics: impl IntoIterator<Item = &'a Indicator>,
    ) -> Self {
        let locations = universe.inventory_sites(store);
        Self::collect(&universe.environment, locations, metrics)
    }

    pub fn locations(
        self,
        store: &PrototypeStore,
        accessibility: &Accessibility,
    ) -> (BTreeSet<Location>, Option<crate::FactoryEnvironment>) {
        let mut locations = self.explicit;
        // Metric-only planets must be real and accessible. The metric
        // cannot grant a previously unavailable energy or resource source.
        for location in self.metrics {
            if location.accessible(store, accessibility) {
                locations.insert(location);
            }
        }
        (locations, self.ambient)
    }

    /// Addresses already in the table, including disabled cargo platforms.
    /// Listing pickable sites requires neither a solve nor source expansion.
    pub fn mentioned(&self) -> impl Iterator<Item = &Location> {
        self.explicit.iter().chain(&self.metrics)
    }

    /// A picker needs no progression query if all sites are explicit.
    pub fn needs_accessibility(&self) -> bool {
        !self.metrics.is_empty()
    }

    pub fn sources(self, store: &PrototypeStore, accessibility: &Accessibility) -> Vec<Resource> {
        natural_sources(store, self.locations(store, accessibility)).collect()
    }
}

/// The picker and the LP use the same physical sources. Preserve duplicate
/// keys at distinct sites without constructing an extra map per location.
pub(super) fn natural_sources(
    store: &PrototypeStore,
    (locations, ambient): (BTreeSet<Location>, Option<crate::FactoryEnvironment>),
) -> impl Iterator<Item = Resource> {
    locations
        .into_iter()
        .flat_map(move |location| {
            let flows = location.natural_sources(store);
            flows
                .into_iter()
                .map(move |key| Resource::new(location.clone(), key))
        })
        .chain(ambient.into_iter().flat_map(move |environment| {
            environment
                .natural_sources(store)
                .into_iter()
                .map(Resource::from)
        }))
}
