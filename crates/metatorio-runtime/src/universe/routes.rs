//! Index observed endpoint bindings independently of products and qualities.
//! Only full enumeration or an admitted quote constructs an activity.
//! Negative evidence is specific to a program, both sites and one parcel.
use crate::{
    solve::rockets::{Debit, Lifts},
    universe::UniverseInputs,
};
use metatorio_core::{
    IdWithQuality, LocalActivity, Location, OrbitalLink, PlanColumn, ProcessKey, ProcessMechanic,
    Processes,
    dimensions::Dimensions,
    expand::{ItemProperties, Movement, quality_multiplier},
    process::ItemRoute,
};
use metatorio_data::store::{PrototypeGroup, PrototypeStore};
use metatorio_factorio_project::document::OrbitalTransportCosts;
use metatorio_solver::{AIndexMap, AIndexSet};
use std::collections::HashSet;
use std::sync::Arc;

type Fixed = metatorio_core::ExpandedVariable<(), metatorio_core::Resource>;

struct Program {
    key: ProcessKey,
    route: ItemRoute,
    machine: Option<IdWithQuality>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct LinkId(pub(crate) usize);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Parcel {
    pub item: usize,
    pub quality: usize,
}

struct Binding {
    program: usize,
    fixed: Option<Arc<Fixed>>,
    host: Location,
    peer: Location,
    excluded: HashSet<Parcel>,
}

pub(crate) struct Goods {
    pub properties: ItemProperties,
    /// Smallest usable catalog class. A real supplier at this inventory
    /// is still needed in the master.
    pub debit: Debit,
}

pub(crate) struct RouteIndex {
    programs: Vec<Program>,
    links: Vec<Binding>,
    hosts: AIndexMap<Location, Vec<LinkId>>,
    pub(crate) stops: AIndexMap<Location, AIndexMap<Dimensions, Vec<LinkId>>>,
    pub(crate) costs: OrbitalTransportCosts,
    pub(crate) items: AIndexMap<String, Goods>,
    pub(crate) qualities: AIndexMap<String, f64>,
    #[cfg(feature = "highs")]
    pub(crate) useful: Option<AIndexMap<LinkId, AIndexSet<Parcel>>>,
}

impl RouteIndex {
    pub(crate) fn for_sites(
        inputs: &UniverseInputs<'_>,
        sites: &[Option<Location>],
        options: &crate::auto_plan::EnumerateOptions,
        allows: impl Fn(&ProcessKey) -> bool,
    ) -> Result<Self, String> {
        let (store, effective, doc, access) = inputs.parts();
        let mut hosts: AIndexMap<_, _> = sites
            .iter()
            .flatten()
            .map(|host| (host, (std::collections::HashMap::new(), None)))
            .collect();
        let links = match &effective.planning.orbital_links {
            Some(links) => links
                .iter()
                .filter(|l| hosts.contains_key(&l.ground) && hosts.contains_key(&l.platform))
                .cloned()
                .collect(),
            None if hosts.contains_key(&Location::space()) => hosts
                .keys()
                .filter(|l| l.planet_name().is_some() && !l.is_specific())
                .map(|l| OrbitalLink::shared((*l).clone()))
                .collect(),
            None => vec![],
        };
        let qualities = crate::auto_plan::automatic_qualities(store, options);
        let mut this = Self::compile(
            store,
            links,
            &qualities,
            effective.settings.orbital_transport_costs.clone(),
            inputs.lifts(),
            |key, mode, host| {
                let Some((machines, build_site)) = hosts.get_mut(host) else {
                    return false;
                };
                if !allows(key) {
                    return false;
                }
                crate::auto_plan::OperatingPoint { key, mode }.enabled(
                    store,
                    Some(access),
                    &qualities,
                    options,
                    machines,
                    || {
                        build_site.get_or_insert_with(|| {
                            let (planet, surface) = host.environment();
                            metatorio_core::planet::BuildSite::new(
                                store,
                                planet,
                                surface,
                                options.ignore_surface_conditions,
                            )
                        })
                    },
                )
            },
        )?;
        if effective.planning.preserve_existing_mechanics {
            for row in doc.mechanics.iter().filter(|m| !m.enabled) {
                this.remove(&row.mechanic);
            }
            // A completely blocked connection introduces no natural source.
            // Disabled authored rows can still establish sites separately.
            let empty: HashSet<_> = this
                .all_links()
                .filter(|&id| {
                    !this.links[id.0].excluded.is_empty() && this.offers(id).next().is_none()
                })
                .collect();
            if !empty.is_empty() {
                this.stops.retain(|_, by_axis| {
                    by_axis.retain(|_, ids| {
                        ids.retain(|id| !empty.contains(id));
                        !ids.is_empty()
                    });
                    !by_axis.is_empty()
                });
            }
        }
        for (host, ids) in &this.hosts {
            let mut game = None;
            let mut bases = std::collections::HashMap::new();
            for &id in ids {
                let binding = &mut this.links[id.0];
                let program = &this.programs[binding.program];
                let mode = program.key.get(store)?;
                if mode.machine().is_none()
                    && mode.base_cost() == 0.
                    && mode.port_keys().next().is_none()
                {
                    continue;
                }
                let fixed = match bases.entry(binding.program) {
                    std::collections::hash_map::Entry::Occupied(v) => v.into_mut(),
                    std::collections::hash_map::Entry::Vacant(v) => {
                        let ctx = inputs.lifts().context(
                            store,
                            game.get_or_insert_with(|| inputs.environment(Some(host))),
                        );
                        v.insert(Arc::new(metatorio_core::expand::fixed_terms_at(
                            &program.key,
                            &ctx,
                            Some(host),
                        )?))
                    }
                };
                binding.fixed = Some(Arc::clone(fixed));
            }
        }
        Ok(this)
    }

    pub(crate) fn fixed_materials(&self) -> impl Iterator<Item = (&metatorio_core::Resource, f64)> {
        self.all_links()
            .filter(move |&id| {
                self.links[id.0].fixed.is_some() && self.parcels(id).next().is_some()
            })
            .flat_map(|id| {
                self.fixed(id)
                    .into_iter()
                    .flat_map(|f| f.flow.iter().map(|(k, &v)| (k, v)))
            })
    }

    pub fn fixed(&self, id: LinkId) -> Option<&Fixed> {
        self.links[id.0].fixed.as_deref()
    }

    #[cfg(test)]
    pub(crate) fn new(
        store: &PrototypeStore,
        links: Vec<OrbitalLink>,
        qualities: &[String],
        costs: OrbitalTransportCosts,
        lifts: &Lifts,
    ) -> Self {
        Self::compile(store, links, qualities, costs, lifts, |_, _, _| true).unwrap()
    }

    fn compile<'s>(
        store: &'s PrototypeStore,
        links: Vec<OrbitalLink>,
        qualities: &[String],
        costs: OrbitalTransportCosts,
        lifts: &Lifts,
        mut allows: impl FnMut(
            &'s ProcessKey,
            &'s metatorio_core::process::FrozenProcess,
            &Location,
        ) -> bool,
    ) -> Result<Self, String> {
        let mut this = Self {
            programs: vec![],
            links: vec![],
            hosts: Default::default(),
            stops: Default::default(),
            costs,
            items: Default::default(),
            qualities: Default::default(),
            #[cfg(feature = "highs")]
            useful: None,
        };
        let links: AIndexSet<_> = links.into_iter().collect();
        for (key, mode) in Processes::active(store).routes() {
            let route = mode.route().expect("parameterized item program");
            let program = this.programs.len();
            let mut attach = |host: &Location, peer: &Location| {
                if !allows(key, mode, host) {
                    return;
                }
                let id = LinkId(this.links.len());
                this.hosts.entry(host.clone()).or_default().push(id);
                let endpoints = Movement::new(route, host, peer);
                for at in [endpoints.input, endpoints.output]
                    .into_iter()
                    .chain(endpoints.lift)
                {
                    let ids = this
                        .stops
                        .entry(at.location.clone())
                        .or_default()
                        .entry(at.dimensions.clone())
                        .or_default();
                    if ids.last() != Some(&id) {
                        ids.push(id);
                    }
                }
                this.links.push(Binding {
                    host: host.clone(),
                    peer: peer.clone(),
                    program,
                    fixed: None,
                    excluded: Default::default(),
                });
            };
            if let Some(fixed) = &route.fixed {
                attach(&fixed.host, &fixed.peer);
            } else {
                for link in &links {
                    attach(&link.ground, &link.platform);
                }
            }
            this.programs.push(Program {
                key: key.clone(),
                route: route.clone(),
                machine: mode.machine().cloned(),
            });
        }
        if !this.links.is_empty() {
            this.items = metatorio_core::process::parameter_values(store, PrototypeGroup::Item)
                .map(|r| {
                    let properties = ItemProperties::lookup(store, &r.name)
                        .ok_or_else(|| format!("物品 {} 缺少物性记录", r.name))?;
                    Ok::<_, String>((
                        r.name.clone(),
                        Goods {
                            properties,
                            debit: lifts.debit(properties.weight),
                        },
                    ))
                })
                .collect::<Result<_, _>>()?;
            this.qualities = qualities
                .iter()
                .map(|n| (n.clone(), quality_multiplier(store, n)))
                .collect();
        }
        Ok(this)
    }

    #[cfg(feature = "highs")]
    pub fn descriptor(
        &self,
        id: LinkId,
    ) -> (&Location, metatorio_core::mechanic::MechanicRefs<'_>) {
        let b = &self.links[id.0];
        let p = &self.programs[b.program];
        (
            &b.host,
            metatorio_core::mechanic::MechanicRefs {
                process: Some(&p.key),
                machine: p.machine.as_ref(),
                ..Default::default()
            },
        )
    }
    #[cfg(feature = "highs")]
    pub(crate) fn lift_ports(&self) -> AIndexSet<metatorio_core::Resource> {
        if self.is_empty() || !self.items.values().any(|v| v.debit.class().is_some()) {
            return Default::default();
        }
        self.all_links()
            .filter_map(|id| self.movement(id).lift)
            .map(|at| at.resource(metatorio_core::DualVar::rocket_weight()))
            .collect()
    }
    pub fn route(&self, id: LinkId) -> &ItemRoute {
        &self.programs[self.links[id.0].program].route
    }
    #[cfg(feature = "highs")]
    pub fn movement(&self, id: LinkId) -> Movement<'_> {
        let b = &self.links[id.0];
        Movement::new(self.route(id), &b.host, &b.peer)
    }

    #[cfg(feature = "highs")]
    pub fn incident(
        &self,
        at: metatorio_core::expand::Terminal<'_>,
    ) -> impl Iterator<Item = LinkId> + '_ {
        self.stops
            .get(at.location)
            .and_then(|d| d.get(at.dimensions))
            .into_iter()
            .flatten()
            .copied()
    }
    pub fn all_links(&self) -> impl ExactSizeIterator<Item = LinkId> + use<> {
        (0..self.links.len()).map(LinkId)
    }
    pub fn parcel(&self, item: &IdWithQuality) -> Option<Parcel> {
        Some(Parcel {
            item: self.items.get_index_of(&item.id)?,
            quality: self.qualities.get_index_of(&item.quality)?,
        })
    }

    pub fn manifest(&self, id: LinkId, key: Parcel) -> PlanColumn {
        let b = &self.links[id.0];
        let item = IdWithQuality::new(
            self.items.get_index(key.item).unwrap().0,
            self.qualities.get_index(key.quality).unwrap().0,
        );
        PlanColumn::placed(
            LocalActivity::process(ProcessMechanic {
                process: self.programs[b.program].key.clone(),
                item: Some(item),
                peer: Some(b.peer.clone()),
                machine: self.programs[b.program].machine.clone(),
                ..Default::default()
            }),
            Some(b.host.clone()),
        )
    }

    fn offers(&self, id: LinkId) -> impl Iterator<Item = PlanColumn> + '_ {
        self.parcels(id).map(move |key| self.manifest(id, key))
    }
    pub fn parcels(&self, id: LinkId) -> impl Iterator<Item = Parcel> + '_ {
        (0..self.items.len())
            .flat_map(move |item| {
                (0..self.qualities.len()).map(move |quality| Parcel { item, quality })
            })
            .filter(move |&key| self.pending(id, key))
    }
    pub fn at(&self, host: &Location) -> impl Iterator<Item = PlanColumn> + '_ {
        self.hosts
            .get(host)
            .into_iter()
            .flatten()
            .flat_map(|&id| self.offers(id))
    }
    pub fn is_empty(&self) -> bool {
        self.stops.is_empty() || self.items.is_empty() || self.qualities.is_empty()
    }

    /// Keep the same addition order as priced_at and device_cost.
    pub(crate) fn price(&self, id: LinkId, per_slot: f64) -> f64 {
        match self.fixed(id) {
            Some(base) => {
                crate::solve::device_cost(base.cost + per_slot, base.items_per_second, &self.costs)
            }
            None => per_slot,
        }
    }

    /// A parcel at a fixed material port can change its sign after
    /// substitution. Seed these few intersections explicitly: only
    /// disjoint supports may add their directional prices independently.
    /// One real column witnesses the other fixed ports for temperature
    /// conversions and the exact/private row policy. A bare template
    /// would give the solver an impossible way to run without a payload.
    #[cfg(feature = "highs")]
    pub(crate) fn witnesses(&mut self) -> Result<Vec<PlanColumn>, String> {
        let mut seeds = vec![];
        for id in self.all_links() {
            let Some(base) = self.fixed(id) else {
                continue;
            };
            if base.flow.is_empty() {
                continue;
            }
            metatorio_tasks::check_cancelled()?;
            let movement = self.movement(id);
            let mut keys = AIndexSet::default();
            for port in base.flow.keys() {
                let (Some(location), Some(item)) = (&port.location, port.flow.item_id()) else {
                    continue;
                };
                let at = metatorio_core::expand::Terminal {
                    location,
                    dimensions: &port.dimensions,
                };
                if (at == movement.input || at == movement.output)
                    && let Some(k) = self.parcel(item)
                    && self.pending(id, k)
                {
                    keys.insert(k);
                }
            }
            if keys.is_empty()
                && let Some(k) = self.parcels(id).next()
            {
                keys.insert(k);
            }
            for key in keys {
                seeds.push(self.manifest(id, key));
                self.admit(id, key);
            }
        }
        Ok(seeds)
    }

    #[cfg(feature = "highs")]
    pub(crate) fn admit(&mut self, id: LinkId, key: Parcel) -> bool {
        self.links[id.0].excluded.insert(key)
    }

    /// Validate a tariff once per item and quality, never once per
    /// location. A malformed parcel matters only if a real offer uses it.
    pub fn check_prices(&self, check: impl Fn(f64) -> Result<(), String>) -> Result<(), String> {
        if self.is_empty() {
            return Ok(());
        }
        self.costs.validate()?;
        let mut schedules = AIndexMap::<_, Vec<LinkId>>::default();
        for id in self.all_links() {
            let b = &self.links[id.0];
            let route = self.route(id);
            route.check_pair(&b.host, &b.peer)?;
            let c = &route.charges;
            let (cost, handling) = self
                .fixed(id)
                .map_or((0., 0.), |b| (b.cost, b.items_per_second));
            let terms = [
                c.fixed,
                c.kilograms,
                c.stacks,
                c.spoilage,
                route.rate,
                cost,
                handling,
            ]
            .map(f64::to_bits);
            schedules
                .entry((terms, route.lift.is_some()))
                .or_default()
                .push(id);
        }
        for bindings in schedules.values() {
            let route = self.route(bindings[0]);
            for (item, (name, goods)) in self.items.iter().enumerate() {
                if item % 1024 == 0 {
                    metatorio_tasks::check_cancelled()?;
                }
                if route.lift.is_some() && goods.debit == Debit::Blocked {
                    continue;
                }
                for (quality, &mult) in self.qualities.values().enumerate() {
                    let price = goods
                        .properties
                        .check(route, name)
                        .and_then(|_| {
                            goods
                                .properties
                                .cost(route, name, mult, self.costs.handling())
                        })
                        .and_then(|v| {
                            let cost = self.price(bindings[0], v);
                            if !cost.is_finite() {
                                return Err(format!("物品 {name} 的总活动费用溢出"));
                            }
                            check(cost)
                        });
                    if let Err(e) = price
                        && bindings
                            .iter()
                            .any(|&id| self.pending(id, Parcel { item, quality }))
                    {
                        return Err(e);
                    }
                }
            }
        }
        Ok(())
    }
    pub(crate) fn pending(&self, id: LinkId, key: Parcel) -> bool {
        if self.route(id).lift.is_some() {
            if self.items[key.item].debit == Debit::Blocked {
                return false;
            }
            #[cfg(feature = "highs")]
            if let Some(useful) = &self.useful
                && !useful.get(&id).is_some_and(|v| v.contains(&key))
            {
                return false;
            }
        }
        !self.links[id.0].excluded.contains(&key)
    }

    pub(crate) fn remove(&mut self, column: &PlanColumn) -> bool {
        let row = column.components();
        let (Some(host), Some(peer), Some(key), Some(item)) =
            (column.location(), row.peer, row.process, row.item)
        else {
            return false;
        };
        let Some(parcel) = self.parcel(item) else {
            return false;
        };
        for &id in self.hosts.get(host).into_iter().flatten() {
            let b = &mut self.links[id.0];
            if &b.peer == peer && self.programs[b.program].key == *key {
                return b.excluded.insert(parcel);
            }
        }
        false
    }
}
