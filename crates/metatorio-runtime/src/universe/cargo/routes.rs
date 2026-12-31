//! The candidate network is sparse. There is a row for each physical
//! connection and two incidence entries for the sites it joins. Parcel
//! coordinates are indices in the item and quality columns, never an
//! eagerly populated table of products, stations and qualities.
use super::{CargoItem, spoil_multiplier};
use crate::{document::OrbitalTransportCosts, universe::UniverseInputs};
use metatorio_core::{IdWithQuality, Location, OrbitalCargoMechanic, OrbitalLink, Transport};
use metatorio_data::store::{PrototypeGroup, PrototypeStore};
use metatorio_solver::{AIndexMap, AIndexSet};
use std::collections::HashSet;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct LinkId(usize);

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct Parcel {
    pub item: usize,
    pub quality: usize,
}

pub(crate) struct CargoRoutes {
    links: AIndexMap<OrbitalLink, HashSet<(Transport, Parcel)>>,
    pub(crate) stops: AIndexMap<Location, Vec<LinkId>>,
    pub(crate) costs: OrbitalTransportCosts,
    pub(crate) items: AIndexMap<String, CargoItem>,
    pub(crate) qualities: AIndexMap<String, f64>,
    // A negative lift price can reach exports outside the material closure.
    // The same proof must hold in Phase I, and independently on each link.
    #[cfg(feature = "highs")]
    pub(crate) useful_exports: Option<AIndexMap<LinkId, AIndexSet<Parcel>>>,
}

impl CargoRoutes {
    pub(crate) fn for_sites(inputs: &UniverseInputs<'_>, sites: &[Option<Location>]) -> Self {
        let (store, effective, doc, _) = inputs.parts();
        let links = match &effective.planning.orbital_links {
            Some(links) => {
                let unlocked: AIndexSet<_> = sites.iter().flatten().collect();
                links
                    .iter()
                    .filter(|l| unlocked.contains(&l.ground) && unlocked.contains(&l.platform))
                    .cloned()
                    .collect()
            }
            None if sites.iter().flatten().any(|l| l == &Location::space()) => sites
                .iter()
                .flatten()
                .filter(|p| p.planet_name().is_some() && !p.is_specific())
                .cloned()
                .map(OrbitalLink::shared)
                .collect(),
            None => vec![],
        };
        let mut this = Self::new(
            store,
            links,
            inputs.qualities(),
            effective.settings.orbital_transport_costs.clone(),
            inputs.lifts(),
        );
        if effective.planning.preserve_existing_mechanics {
            for row in doc.mechanics.iter().filter(|m| !m.enabled) {
                if let crate::analysis::PlanColumn::Cargo(cargo) = &row.mechanic {
                    this.remove(cargo);
                }
            }
            // A completely blocked connection introduces no implicit sources.
            // Rows physically present in the document keep their own sites.
            if this.links.values().any(|excluded| !excluded.is_empty()) {
                let mut stops = std::mem::take(&mut this.stops);
                stops.retain(|_, ids| {
                    ids.retain(|&id| {
                        this.links[id.0].is_empty() || this.offers(id).next().is_some()
                    });
                    !ids.is_empty()
                });
                this.stops = stops;
            }
        }
        this
    }

    pub(crate) fn new(
        store: &PrototypeStore,
        links: Vec<OrbitalLink>,
        qualities: &[String],
        costs: OrbitalTransportCosts,
        lifts: &crate::solve::rockets::Lifts,
    ) -> Self {
        let links: AIndexMap<_, _> = links
            .into_iter()
            .map(|link| (link, HashSet::new()))
            .collect();
        let mut stops = AIndexMap::<Location, Vec<LinkId>>::default();
        for (id, link) in links.keys().enumerate() {
            for site in [&link.ground, &link.platform] {
                stops.entry(site.clone()).or_default().push(LinkId(id));
            }
        }
        let mut this = Self {
            links,
            stops,
            costs,
            items: Default::default(),
            qualities: Default::default(),
            #[cfg(feature = "highs")]
            useful_exports: None,
        };
        if !this.links.is_empty() {
            this.items = store
                .group(PrototypeGroup::Item)
                .map(|r| {
                    (
                        r.name.clone(),
                        CargoItem::with_lifts(store, &r.name, Some(lifts)),
                    )
                })
                .collect();
            this.qualities = qualities
                .iter()
                .map(|name| (name.clone(), spoil_multiplier(store, name)))
                .collect();
        }
        this
    }

    pub fn incident(&self, site: &Location) -> impl Iterator<Item = LinkId> + '_ {
        self.stops.get(site).into_iter().flatten().copied()
    }

    pub fn link(&self, id: LinkId) -> OrbitalLink<&Location> {
        self.links.get_index(id.0).unwrap().0.view()
    }
    #[cfg(feature = "highs")]
    pub fn all_links(&self) -> impl Iterator<Item = LinkId> {
        (0..self.links.len()).map(LinkId)
    }
    pub fn parcel(&self, item: &IdWithQuality) -> Option<Parcel> {
        Some(Parcel {
            item: self.items.get_index_of(&item.id)?,
            quality: self.qualities.get_index_of(&item.quality)?,
        })
    }
    pub fn content(&self, key: Parcel) -> IdWithQuality {
        IdWithQuality::new(
            self.items.get_index(key.item).unwrap().0,
            self.qualities.get_index(key.quality).unwrap().0,
        )
    }

    pub fn manifest(&self, link: LinkId, route: Transport, key: Parcel) -> OrbitalCargoMechanic {
        self.link(link).ship(route, self.content(key))
    }

    fn offers(&self, id: LinkId) -> impl Iterator<Item = OrbitalCargoMechanic> + '_ {
        (0..self.items.len()).flat_map(move |item| {
            (0..self.qualities.len()).flat_map(move |quality| {
                let k = Parcel { item, quality };
                [Transport::OrbitalDrop, Transport::RocketExport]
                    .into_iter()
                    .filter_map(move |route| {
                        self.pending(route, id, k)
                            .then(|| self.manifest(id, route, k))
                    })
            })
        })
    }

    /// Emit a connection at its ground endpoint only, in declaration order.
    pub(crate) fn at<'a>(
        &'a self,
        ground: &'a Location,
    ) -> impl Iterator<Item = OrbitalCargoMechanic> + 'a {
        self.incident(ground)
            .filter(move |&id| self.link(id).ground == ground)
            .flat_map(|id| self.offers(id))
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.stops.is_empty() || self.items.is_empty() || self.qualities.is_empty()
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
        for link in self.links.keys() {
            link.view().check()?;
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
            for (quality, mult) in self.qualities.values().enumerate() {
                let drop = data.drop_cost(name, *mult, &self.costs).and_then(check);
                for (route, result) in [
                    (Transport::OrbitalDrop, &drop),
                    (Transport::RocketExport, &export),
                ] {
                    if let Err(error) = result {
                        let k = Parcel { item: i, quality };
                        if (0..self.links.len()).any(|j| self.pending(route, LinkId(j), k)) {
                            return Err(error.clone());
                        }
                    }
                }
            }
        }
        Ok(())
    }

    pub(crate) fn pending(&self, route: Transport, link: LinkId, item: Parcel) -> bool {
        #[cfg(feature = "highs")]
        if matches!(route, Transport::RocketExport)
            && let Some(useful) = &self.useful_exports
            && !useful.get(&link).is_some_and(|items| items.contains(&item))
        {
            return false;
        }
        self.items[item.item].eligible(route) && !self.links[link.0].contains(&(route, item))
    }

    pub(crate) fn remove(&mut self, cargo: &OrbitalCargoMechanic) -> bool {
        let Some(key) = self.parcel(&cargo.item) else {
            return false;
        };
        let edge = OrbitalLink {
            ground: cargo.location.clone(),
            platform: cargo.platform.clone(),
        };
        self.links
            .get_mut(&edge)
            .is_some_and(|set| set.insert((cargo.transport, key)))
    }
}
