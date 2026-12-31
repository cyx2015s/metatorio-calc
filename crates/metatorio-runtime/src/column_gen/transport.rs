//! With nonnegative effective cost, an improving cargo route needs at least
//! one positive contribution to the dual dot product.
//! Visit only those directions. A negative launch-capacity dual is special:
//! even an item absent from all rows could improve the objective.

use crate::flow::FlowView;
use crate::solve::rockets::freight_capacity;
use crate::solve::stocks::Lookup;
use crate::universe::cargo::{CargoRoutes, LinkId, Parcel};
#[cfg(test)]
use metatorio_core::DualVar;
use metatorio_core::dual_var::role as port;
#[cfg(test)]
use metatorio_core::{IdWithQuality, OrbitalLink, Resource};
use metatorio_core::{Location, OrbitalCargoMechanic, Transport};
use metatorio_solver::AIndexMap;

use super::pricing::{Bids, PortPrice};

/// The sparse price surface is shared by all local and orbital families.
/// Extension axes are independently priced against full Stock keys. They
/// cannot be used as bids on otherwise identical unqualified resources.
#[derive(Default)]
pub(super) struct Prices<'a> {
    sites: AIndexMap<Option<&'a Location>, Bids>,
}

impl<'a> Prices<'a> {
    pub fn new<K>(book: &'a impl Lookup<K>, ordered: &'a AIndexMap<K, f64>) -> Self {
        let mut all = Self::default();
        for (k, &p) in ordered {
            if p == 0. {
                continue;
            }
            let port = book.read(k);
            if port.dimensions.is_empty() {
                all.at(port.location)
                    .insert(port.flow.clone(), PortPrice::balance(p));
            }
        }
        all
    }
    pub fn at(&mut self, site: Option<&'a Location>) -> &mut Bids {
        self.sites.entry(site).or_default()
    }
    pub fn take(&mut self, site: Option<&'a Location>) -> Bids {
        self.sites.swap_remove(&site).unwrap_or_default()
    }
    fn ports(&self) -> impl Iterator<Item = (crate::solve::stocks::Port<'_>, PortPrice)> {
        self.sites.iter().flat_map(|(&location, prices)| {
            prices.iter().map(move |(flow, &price)| {
                (
                    crate::solve::stocks::Port {
                        location,
                        flow,
                        dimensions: metatorio_core::dimensions::Dimensions::empty(),
                    },
                    price,
                )
            })
        })
    }
}

/// Nonzero quotes only. The ordinal identifies the trigger in the master
/// without a second structural comparison of sites, names or grade data.
#[derive(Default)]
struct Rates {
    material: AIndexMap<Parcel, (usize, PortPrice)>,
    lift: AIndexMap<Option<u64>, (usize, PortPrice)>,
}

impl CargoRoutes {
    pub fn can_drop_item_name(&self, name: &str) -> bool {
        self.items.contains_key(name)
    }
    pub fn can_export_item_name(&self, name: &str) -> bool {
        self.items
            .get(name)
            .is_some_and(|item| item.eligible(Transport::RocketExport))
    }

    pub fn freight_class(&self, item: Parcel) -> Option<f64> {
        self.items[item.item].debit.class()
    }

    /// The feasibility oracle and Phase II visit precisely the incident
    /// links. A negative capacity price also reaches missing material rows.
    pub(super) fn visit_direction(
        &self,
        trigger: &impl FlowView,
        supplies: bool,
        mut offer: impl FnMut(LinkId, Parcel, Transport) -> Result<(), String>,
    ) -> Result<(), String> {
        let Some(site) = trigger
            .location()
            .filter(|_| trigger.dimensions().is_empty())
        else {
            return Ok(());
        };
        if let Some(material) = trigger.flow().item_id() {
            if let Some(item) = self.parcel(material) {
                for lane in self.incident(site) {
                    let direction = self.link(lane).direction(site, supplies);
                    if self.pending(direction, lane, item) {
                        offer(lane, item, direction)?;
                    }
                }
            }
            return Ok(());
        }
        let class = freight_capacity(trigger.flow());
        if supplies || (class.is_none() && !trigger.flow().is::<port::RocketWeightCapacity>()) {
            return Ok(());
        }
        for lane in self.incident(site) {
            if self.link(lane).ground != site {
                continue;
            }
            let mut consider = |item: Parcel| {
                if self.pending(Transport::RocketExport, lane, item) {
                    offer(lane, item, Transport::RocketExport)?;
                }
                Ok::<_, String>(())
            };
            if let Some(useful) = &self.useful_exports {
                if let Some(items) = useful.get(&lane) {
                    for &item in items {
                        metatorio_tasks::check_cancelled()?;
                        if class == self.freight_class(item) {
                            consider(item)?;
                        }
                    }
                }
                continue;
            }
            for (item, data) in self.items.values().enumerate() {
                metatorio_tasks::check_cancelled()?;
                if data.debit.class() != class {
                    continue;
                }
                for quality in 0..self.qualities.len() {
                    consider(Parcel { item, quality })?;
                }
            }
        }
        Ok(())
    }

    pub(super) fn price_candidates(
        &self,
        duals: &Prices<'_>,
        objective: super::limits::Objective,
    ) -> Result<Vec<(OrbitalCargoMechanic, f64)>, String> {
        if self.is_empty() {
            return Ok(Vec::new());
        }
        let mut rates = AIndexMap::<&Location, Rates>::default();
        for (n, (key, price)) in duals.ports().enumerate() {
            if price == PortPrice::default() {
                continue;
            }
            let Some(site) = key.location else {
                continue;
            };
            let flow = key.flow;
            if let Some(item) = flow.item_id() {
                if let Some(item) = self.parcel(item) {
                    rates
                        .entry(site)
                        .or_default()
                        .material
                        .insert(item, (n, price));
                }
            } else {
                let grade = freight_capacity(flow);
                if grade.is_some() || flow.is::<port::RocketWeightCapacity>() {
                    rates
                        .entry(site)
                        .or_default()
                        .lift
                        .insert(grade.map(f64::to_bits), (n, price));
                }
            }
        }
        // Only admitted shipments allocate a document item. Missing duals
        // are exactly zero, including for a material absent at both ends.
        let quote = |trigger: Option<usize>,
                     lane: LinkId,
                     item: Parcel,
                     route: Transport|
         -> Result<Option<f64>, String> {
            let (name, &data) = self.items.get_index(item.item).unwrap();
            let shipment = data.column(
                route,
                self.link(lane),
                name,
                self.qualities[item.quality],
                &self.costs,
            )?;
            let terms = shipment.terms(
                |site| rates.get(site).and_then(|r| r.material.get(&item)),
                |site, grade| {
                    rates
                        .get(site)
                        .and_then(|r| r.lift.get(&grade.class().map(f64::to_bits)))
                },
            );
            let weighted = objective.factor * shipment.cost;
            let mut scale = 1. + weighted.abs();
            let mut reduced = metatorio_solver::CompensatedSum::default();
            reduced.add(weighted);
            let mut owner = trigger;
            for (price, coefficient) in terms {
                let Some(&(index, price)) = price else {
                    continue;
                };
                let value = price.at(coefficient) * coefficient;
                if value > 0. && owner.take().is_some_and(|k| k != index) {
                    return Ok(None);
                }
                reduced.add(-value);
                scale += value.abs();
            }
            let rc = reduced.value();
            if !scale.is_finite() || !rc.is_finite() {
                return Err("运输检验数溢出".into());
            }
            Ok(super::improves(rc, objective.direct(shipment.cost)).then_some(rc / scale))
        };
        let mut winners = Vec::new();
        if objective.factor < 0.
            && (self.costs.rocket_export_per_kg > 0.
                || self.costs.orbital_drop_per_stack > 0.
                || self.costs.orbital_drop_spoil_penalty > 0.)
        {
            // A cost floor can make an untouched material attractive. Stream
            // the actual links and remove columns only upon admission.
            for lane in self.all_links() {
                for item in 0..self.items.len() {
                    metatorio_tasks::check_cancelled()?;
                    for quality in 0..self.qualities.len() {
                        let k = Parcel { item, quality };
                        for route in [Transport::OrbitalDrop, Transport::RocketExport] {
                            if self.pending(route, lane, k)
                                && let Some(rc) = quote(None, lane, k, route)?
                            {
                                winners.push((self.manifest(lane, route, k), rc));
                                if winners.len() >= super::MIN_ROUTE_BATCH {
                                    return Ok(winners);
                                }
                            }
                        }
                    }
                }
            }
        } else {
            for (n, (trigger, price)) in duals.ports().enumerate() {
                metatorio_tasks::check_cancelled()?;
                let mut bid = |lane, item, route| {
                    if let Some(rc) = quote(Some(n), lane, item, route)? {
                        winners.push((self.manifest(lane, route, item), rc));
                    }
                    Ok(())
                };
                // Either, neither or both signs may pay even if the
                // inventory itself has no nonzero shadow price.
                if price.input < 0. {
                    self.visit_direction(&trigger, false, &mut bid)?;
                }
                if price.output > 0. {
                    self.visit_direction(&trigger, true, bid)?;
                }
            }
        }
        Ok(winners)
    }
}

#[test]
fn signed_sparse_pricing_matches_every_route_exactly_once() {
    use crate::document::OrbitalTransportCosts;
    use metatorio_data::store::PrototypeStore;
    let store = PrototypeStore::load(&serde_json::json!({
        "item":{"sample":{"weight":1000,"stack_size":50,"spoil_ticks":100}},
        "quality":{"normal":{"level":0,"next":"rare"},"rare":{"level":2,"spoil_ticks_multiplier":2}}
    }))
    .unwrap();
    let costs = OrbitalTransportCosts {
        rocket_export_per_kg: 1.7,
        orbital_drop_per_stack: 10.,
        orbital_drop_spoil_penalty: 20.,
        ..Default::default()
    };
    let planets = [Location::planet("a"), Location::planet("b")];
    let qualities = ["normal".to_owned(), "rare".to_owned()];
    let lifts = crate::solve::rockets::Lifts::compile(&store, &crate::FactoryFrame::default());
    let mut pool = CargoRoutes::new(
        &store,
        planets.iter().cloned().map(OrbitalLink::shared).collect(),
        &qualities,
        costs,
        &lifts,
    );
    let mut columns = Vec::new();
    for location in &planets {
        for quality in &qualities {
            for direction in [Transport::OrbitalDrop, Transport::RocketExport] {
                let mechanic = direction.at(location, IdWithQuality::new("sample", quality));
                let (flow, cost) =
                    crate::universe::expand_model_cargo(&store, &mechanic, &costs, &lifts).unwrap();
                columns.push((mechanic, flow, cost));
            }
        }
    }
    pool.remove(&columns[0].0);
    columns.remove(0);

    let sample = || DualVar::item(IdWithQuality::new("sample", "normal"));
    let rows = [
        Resource::new(Location::space(), sample()),
        Resource::new(planets[0].clone(), sample()),
        Resource::new(planets[1].clone(), sample()),
        Resource::new(planets[0].clone(), DualVar::rocket_weight()),
        Resource::new(planets[1].clone(), DualVar::rocket_weight()),
    ];
    // 3^5 assignments. Missing rows (including every rare item) have zero dual.
    check_sparse_prices(&pool, &columns, &rows);
}

#[test]
fn negative_cost_reprices_every_pending_quality_across_batches() {
    use metatorio_data::store::PrototypeStore;
    let count = super::MIN_ROUTE_BATCH + 1;
    let mut data = serde_json::json!({
        "quality":{"normal":{"level":0,"next":"rare"},"rare":{"level":2}},
        "item":{}
    });
    for i in 0..count {
        data["item"][format!("part-{i}")] = serde_json::json!({"weight":1000,"stack_size":1});
    }
    let store = PrototypeStore::load(&data).unwrap();
    let lifts = crate::solve::rockets::Lifts::compile(&store, &crate::FactoryFrame::default());
    let site = Location::planet("test");
    let mut pool = CargoRoutes::new(
        &store,
        vec![OrbitalLink::shared(site.clone())],
        &["normal".into(), "rare".into()],
        crate::document::OrbitalTransportCosts {
            rocket_export_per_kg: 1.,
            orbital_drop_per_stack: 1.,
            ..Default::default()
        },
        &lifts,
    );
    let disabled = Transport::OrbitalDrop.at(&site, IdWithQuality::new("part-0", "rare"));
    assert!(pool.remove(&disabled));
    let mut objective = super::limits::Objective::uncapped(true);
    objective.factor = -1.;
    let mut seen = 0;
    while seen < 4 * count - 1 {
        let batch = pool
            .price_candidates(
                &Prices::new(&(), &AIndexMap::<Resource, f64>::default()),
                objective,
            )
            .unwrap();
        assert!(!batch.is_empty() && batch.len() <= super::MIN_ROUTE_BATCH);
        for (mechanic, rc) in batch {
            assert_eq!(rc, -0.5);
            assert!(pool.remove(&mechanic), "duplicate or disabled {mechanic:?}");
            seen += 1;
        }
    }
    assert_eq!(seen, 4 * count - 1);
    assert!(pool.at(&site).next().is_none());
    assert!(
        pool.price_candidates(
            &Prices::new(&(), &AIndexMap::<Resource, f64>::default()),
            objective
        )
        .unwrap()
        .is_empty()
    );
}

#[test]
fn private_lift_prices_match_physical_exports_across_sites_and_classes() {
    use crate::solve::rockets::freight;
    use metatorio_data::store::PrototypeStore;

    let store = PrototypeStore::load(&serde_json::json!({
        "item":{
            "light":{"weight":1000,"stack_size":50},
            "heavy":{"weight":1250,"stack_size":50},
            "oversize":{"weight":3000,"stack_size":50}
        },
        "quality":{"normal":{"level":0,"next":"rare"},"rare":{"level":2}},
        "rocket-silo":{
            "big":{"launch_to_space_platforms":true,"lift_weight":2500,
                   "surface_conditions":[{"property":"pressure","min":8000}]},
            "slots":{"launch_to_space_platforms":false,"lift_weight":1500,
                     "to_be_inserted_to_rocket_inventory_size":1},
            "small":{"launch_to_space_platforms":true,"lift_weight":1000}
        }
    }))
    .unwrap();
    let costs = crate::document::OrbitalTransportCosts {
        rocket_export_per_kg: 1.7,
        ..Default::default()
    };
    let a = Location::planet("a");
    let b = Location::planet("b");
    let qualities = ["normal".to_owned(), "rare".to_owned()];
    let lifts = crate::solve::rockets::Lifts::compile(&store, &crate::FactoryFrame::default());
    let mut pool = CargoRoutes::new(
        &store,
        vec![
            OrbitalLink::shared(a.clone()),
            OrbitalLink::shared(b.clone()),
        ],
        &qualities,
        costs,
        &lifts,
    );
    let heavy = IdWithQuality::new("heavy", "normal");
    let disabled = Transport::RocketExport.at(&a, IdWithQuality::new("heavy", "rare"));
    assert!(pool.remove(&disabled));

    // Independently check the accounting rows, including the public-only
    // debit on cargo beyond every installed class and a class boundary.
    let mut columns = Vec::new();
    for planet in [&a, &b] {
        let key = |flow| Resource::new(planet.clone(), flow);
        for (name, weight, class) in [
            ("light", 1000., Some(1000.)),
            ("heavy", 1250., Some(2500.)),
            ("oversize", 3000., None),
        ] {
            for quality in &qualities {
                let item = IdWithQuality::new(name, quality);
                assert_eq!(pool.freight_class(pool.parcel(&item).unwrap()), class);
                for route in [Transport::RocketExport, Transport::OrbitalDrop] {
                    let mechanic = route.at(planet, item.clone());
                    if mechanic == disabled {
                        continue;
                    }
                    let (flow, cost) =
                        crate::universe::expand_model_cargo(&store, &mechanic, &costs, &lifts)
                            .unwrap();
                    match route {
                        Transport::OrbitalDrop => assert_eq!(flow.len(), 2),
                        Transport::RocketExport => {
                            assert_eq!(flow.len(), 3);
                            let entry = class.map_or(DualVar::rocket_weight(), freight);
                            assert_eq!(flow[&key(entry)], -weight);
                        }
                    }
                    columns.push((mechanic, flow, cost));
                }
            }
        }
    }

    // Neither the public capacity nor any item needs a nonzero dual.
    let big_a = Resource::new(a.clone(), freight(2500.));
    let prices = [(big_a.clone(), -0.005)].into_iter().collect();
    for phase_one in [true, false] {
        let winners = pool
            .price_candidates(
                &Prices::new(&(), &prices),
                super::limits::Objective::uncapped(phase_one),
            )
            .unwrap();
        assert_eq!(winners.len(), 1);
        assert_eq!(winners[0].0, Transport::RocketExport.at(&a, heavy.clone()));
    }
    // 3^6 assignments exercise combined favorable triggers, exact
    // cancellation, both weight coordinates and the other planet.
    let rows = [
        big_a,
        Resource::new(a.clone(), freight(1000.)),
        Resource::new(b, freight(2500.)),
        Resource::new(a.clone(), DualVar::rocket_weight()),
        Resource::new(a, DualVar::item(heavy.clone())),
        Resource::new(Location::space(), DualVar::item(heavy)),
    ];
    check_sparse_prices(&pool, &columns, &rows);
}

#[cfg(test)]
fn check_sparse_prices(
    pool: &CargoRoutes,
    columns: &[(
        OrbitalCargoMechanic,
        metatorio_solver::Sparse<Resource>,
        f64,
    )],
    rows: &[Resource],
) {
    for mut sample in 0..3usize.pow(rows.len() as u32) {
        let mut duals = AIndexMap::default();
        for row in rows {
            let scale = if row.flow.is::<port::Item>() {
                3.5
            } else {
                0.005
            };
            let price = (sample % 3) as f64 - 1.;
            sample /= 3;
            if price != 0.0 {
                duals.insert(row.clone(), price * scale);
            }
        }
        for (phase_one, shadow) in [
            (false, 0.),
            (true, 0.),
            (false, 0.25),
            (true, 2.),
            (false, -1.75),
            (true, -0.75),
        ] {
            let mut objective = super::limits::Objective::uncapped(phase_one);
            objective.factor += shadow;
            let mut quotes = pool
                .price_candidates(&Prices::new(&(), &duals), objective)
                .unwrap();
            for (mechanic, flow, cost) in columns {
                let cost = if phase_one { 0. } else { *cost } + shadow * cost;
                let mut scale = 1. + cost.abs();
                let mut rc = cost;
                for (row, &amount) in flow {
                    let value = duals.get(row).copied().unwrap_or_default() * amount;
                    rc -= value;
                    scale += value.abs();
                }
                if rc < 0. {
                    let idx = quotes
                        .iter()
                        .position(|(m, _)| m == mechanic)
                        .unwrap_or_else(|| panic!("missing {mechanic:?} at {duals:?}"));
                    let (_, actual) = quotes.swap_remove(idx);
                    assert!((actual - rc / scale).abs() < 1e-12);
                }
            }
            assert!(
                quotes.is_empty(),
                "duplicate or non-improving quotes {quotes:?}"
            );
        }
    }
}
