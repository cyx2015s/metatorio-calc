//! Exact set of generated routes, shared by physical enumeration and delayed
//! pricing. Keep the item x quality x planet product implicit until requested.
use super::{CargoItem, spoil_multiplier};
use crate::{document::OrbitalTransportCosts, universe::UniverseInputs};
use metatorio_core::{IdWithQuality, LocatedMechanic, Location, OrbitalCargoMechanic, Transport};
use metatorio_data::store::{PrototypeGroup, PrototypeStore};
use metatorio_solver::AIndexMap;
use std::collections::{HashMap, HashSet};

// Excluded direction/quality pairs are sparse. Membership must not need
// cloning three strings per reduced-cost probe.
type ByPlanet = HashMap<Location, HashSet<IdWithQuality>>;

pub(crate) struct CargoRoutes {
    pub(crate) planets: Vec<Location>,
    pub(crate) costs: OrbitalTransportCosts,
    pub(crate) items: AIndexMap<String, CargoItem>,
    pub(crate) qualities: AIndexMap<String, f64>,
    // A negative lift price can reach exports that are otherwise outside
    // the material closure. When pruning is enabled, price only the routes
    // retained by that same proof, including Phase I.
    #[cfg(feature = "highs")]
    pub(crate) useful_exports:
        Option<HashMap<Location, metatorio_solver::AIndexSet<IdWithQuality>>>,
    excluded: HashMap<Transport, ByPlanet>,
}

impl CargoRoutes {
    pub(crate) fn for_sites(inputs: &UniverseInputs<'_>, sites: &[Location]) -> Self {
        let (store, effective, doc, _) = inputs.parts();
        let planets = sites
            .iter()
            .filter(|p| matches!(p, Location::Planet(_)))
            .cloned()
            .collect();
        let mut this = Self::new(
            store,
            planets,
            inputs.qualities(),
            effective.settings.orbital_transport_costs.clone(),
            inputs.lifts(),
        );
        if effective.planning.preserve_existing_mechanics {
            for row in doc.mechanics.iter().filter(|m| !m.enabled) {
                if let LocatedMechanic::Cargo(cargo) = &row.mechanic {
                    this.remove(cargo);
                }
            }
            // Do not introduce an implicit supply on a planet with no
            // remaining route. A retained local row still supplies its site.
            if !this.excluded.is_empty() {
                this.planets = std::mem::take(&mut this.planets)
                    .into_iter()
                    .filter(|p| this.at(p).next().is_some())
                    .collect();
            }
        }
        this
    }

    pub(crate) fn new(
        store: &PrototypeStore,
        planets: Vec<Location>,
        qualities: &[String],
        costs: OrbitalTransportCosts,
        lifts: &crate::solve::rockets::Lifts,
    ) -> Self {
        let items = store
            .group(PrototypeGroup::Item)
            .map(|r| {
                (
                    r.name.clone(),
                    CargoItem::with_lifts(store, &r.name, Some(lifts)),
                )
            })
            .collect();
        let qualities = qualities
            .iter()
            .map(|name| (name.clone(), spoil_multiplier(store, name)))
            .collect();
        Self {
            planets,
            items,
            qualities,
            costs,
            #[cfg(feature = "highs")]
            useful_exports: None,
            excluded: HashMap::new(),
        }
    }

    pub(crate) fn at<'a>(
        &'a self,
        planet: &'a Location,
    ) -> impl Iterator<Item = OrbitalCargoMechanic> + 'a {
        self.items.iter().flat_map(move |(id, data)| {
            self.qualities.keys().flat_map(move |q| {
                let item = IdWithQuality::new(id, q);
                [Transport::OrbitalDrop, Transport::RocketExport]
                    .into_iter()
                    .filter_map(move |route| {
                        self.pending(route, planet, &item, *data)
                            .then(|| route.at(planet, item.clone()))
                    })
            })
        })
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.planets.is_empty() || self.items.is_empty() || self.qualities.is_empty()
    }

    /// Full enumeration cannot silently skip a malformed item. Validate each
    /// quality once, without traversing planets unless the check fails. In
    /// that case a blocked transfer is harmless if every site excludes it.
    pub(crate) fn check_prices(
        &self,
        check: impl Fn(f64) -> Result<(), String>,
    ) -> Result<(), String> {
        if self.is_empty() {
            return Ok(());
        }
        self.costs.validate()?;
        for planet in &self.planets {
            crate::validate::cargo_site(planet).map_err(|e| e.to_string())?;
        }
        let check = |price: f64| {
            if price.is_finite() && price >= 0. {
                check(price)
            } else {
                Err("星际运输成本必须为有限非负数".into())
            }
        };
        for (i, (name, data)) in self.items.iter().enumerate() {
            if i % 1024 == 0 {
                metatorio_tasks::check_cancelled()?;
            }
            let export = check(data.export_cost(&self.costs));
            for (quality, mult) in &self.qualities {
                let drop = data.drop_cost(name, *mult, &self.costs).and_then(check);
                for (route, result) in [
                    (Transport::OrbitalDrop, &drop),
                    (Transport::RocketExport, &export),
                ] {
                    if let Err(error) = result {
                        let item = IdWithQuality::new(name, quality);
                        if self
                            .planets
                            .iter()
                            .any(|p| self.pending(route, p, &item, *data))
                        {
                            return Err(error.clone());
                        }
                    }
                }
            }
        }
        Ok(())
    }

    pub(crate) fn pending(
        &self,
        route: Transport,
        planet: &Location,
        item: &IdWithQuality,
        data: CargoItem,
    ) -> bool {
        #[cfg(feature = "highs")]
        if matches!(route, Transport::RocketExport)
            && let Some(useful) = &self.useful_exports
            && !useful.get(planet).is_some_and(|items| items.contains(item))
        {
            return false;
        }
        data.eligible(route)
            && !self
                .excluded
                .get(&route)
                .and_then(|by_planet| by_planet.get(planet))
                .is_some_and(|items| items.contains(item))
    }

    /// An explicitly disabled route, or a column already in the master,
    /// must never be proposed by a later pricing pass.
    /// Returns true only for the first exclusion of this route.
    pub(crate) fn remove(&mut self, cargo: &OrbitalCargoMechanic) -> bool {
        self.excluded
            .entry(cargo.transport)
            .or_default()
            .entry(cargo.location.clone())
            .or_default()
            .insert(cargo.item.clone())
    }
}
