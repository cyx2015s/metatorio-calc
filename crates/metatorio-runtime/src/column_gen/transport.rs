//! With nonnegative effective cost, an improving cargo route needs at least
//! one positive contribution to the dual dot product.
//! Visit only those directions. A negative launch-capacity dual is special:
//! even an item absent from all rows could improve the objective.

use crate::flow::FlowView;
use crate::solve::rockets::freight_capacity;
use crate::solve::stocks::Lookup;
use crate::universe::routes::{LinkId, Parcel, RouteIndex};
#[cfg(test)]
use crate::universe::shipment;
#[cfg(test)]
use metatorio_core::DualVar;
use metatorio_core::dual_var::role as port;
#[cfg(test)]
use metatorio_core::{
    IdWithQuality, OrbitalLink, PlanColumn, Resource,
    process::{orbital_drop, orbital_export},
};
use metatorio_core::{Location, dimensions::Dimensions, expand::Terminal};
use metatorio_solver::AIndexMap;

use super::pricing::{Bids, PortPrice};

/// The sparse price surface is shared by all local and orbital families.
/// Extension axes are independently priced against full Stock keys. They
/// cannot be used as bids on otherwise identical unqualified resources.
#[derive(Default)]
pub(super) struct Prices<'a> {
    sites: AIndexMap<(Option<&'a Location>, &'a Dimensions), Bids>,
}

impl<'a> Prices<'a> {
    pub fn new<K>(book: &'a impl Lookup<K>, ordered: &'a AIndexMap<K, f64>) -> Self {
        let mut all = Self::default();
        for (k, &p) in ordered {
            if p == 0. {
                continue;
            }
            let port = book.read(k);
            all.at(port.location, port.dimensions)
                .insert(port.flow.clone(), PortPrice::balance(p));
        }
        all
    }
    pub fn at(&mut self, site: Option<&'a Location>, dimensions: &'a Dimensions) -> &mut Bids {
        self.sites.entry((site, dimensions)).or_default()
    }
    pub fn take(&mut self, site: Option<&'a Location>) -> Bids {
        self.sites
            .swap_remove(&(site, Dimensions::empty()))
            .unwrap_or_default()
    }
    fn ports(&self) -> impl Iterator<Item = (crate::solve::stocks::Port<'_>, PortPrice)> {
        self.sites
            .iter()
            .flat_map(|(&(location, dimensions), prices)| {
                prices.iter().map(move |(flow, &price)| {
                    (
                        crate::solve::stocks::Port {
                            location,
                            flow,
                            dimensions,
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

impl RouteIndex {
    pub fn freight_class(&self, item: Parcel) -> Option<f64> {
        self.items[item.item].debit.class()
    }

    /// The feasibility oracle and Phase II visit precisely the incident
    /// links. A negative capacity price also reaches missing material rows.
    pub(super) fn visit_direction(
        &self,
        trigger: &impl FlowView,
        supplies: bool,
        mut offer: impl FnMut(LinkId, Parcel) -> Result<(), String>,
    ) -> Result<(), String> {
        let Some(location) = trigger.location() else {
            return Ok(());
        };
        let at = Terminal {
            location,
            dimensions: trigger.dimensions(),
        };
        if let Some(material) = trigger.flow().item_id() {
            if let Some(key) = self.parcel(material) {
                for id in self.incident(at) {
                    let m = self.movement(id);
                    if (if supplies { m.output } else { m.input }) == at && self.pending(id, key) {
                        offer(id, key)?;
                    }
                }
            }
            return Ok(());
        }
        let class = freight_capacity(trigger.flow());
        if supplies || (class.is_none() && !trigger.flow().is::<port::RocketWeightCapacity>()) {
            return Ok(());
        }
        for id in self.incident(at) {
            if self.movement(id).lift != Some(at) {
                continue;
            }
            let mut consider = |key| {
                if self.pending(id, key) {
                    offer(id, key)?;
                }
                Ok::<_, String>(())
            };
            if let Some(useful) = &self.useful {
                if let Some(items) = useful.get(&id) {
                    for &key in items {
                        metatorio_tasks::check_cancelled()?;
                        if class == self.freight_class(key) {
                            consider(key)?;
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
        offsets: &[f64],
    ) -> Result<Vec<((LinkId, Parcel), f64)>, String> {
        if self.is_empty() {
            return Ok(Vec::new());
        }
        debug_assert!(offsets.is_empty() || offsets.len() == self.all_links().len());
        let mut rates = AIndexMap::<Terminal<'_>, Rates>::default();
        for (n, (key, price)) in duals.ports().enumerate() {
            if price == PortPrice::default() {
                continue;
            }
            let Some(location) = key.location else {
                continue;
            };
            let site = Terminal {
                location,
                dimensions: key.dimensions,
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
        // Fixed item intersections have gone into the master. The
        // remaining template now has disjoint variable and fixed support.
        // Price power, cooling, and any other fixed ports once per link.
        let mut offsets = std::borrow::Cow::Borrowed(offsets);
        for id in self.all_links() {
            let Some(base) = self.fixed(id) else {
                continue;
            };
            if base.flow.is_empty() {
                continue;
            }
            let mut bias = metatorio_solver::CompensatedSum::default();
            bias.add(offsets.get(id.0).copied().unwrap_or_default());
            for (key, &amount) in &base.flow {
                if let Some(price) = duals
                    .sites
                    .get(&(key.location.as_ref(), &key.dimensions))
                    .and_then(|r| r.get(&key.flow))
                {
                    bias.add(-price.at(amount) * amount);
                }
            }
            if !bias.value().is_finite() {
                return Err("工作点固定端口检验数溢出".into());
            }
            if offsets.is_empty() {
                offsets = std::borrow::Cow::Owned(vec![0.; self.all_links().len()]);
            }
            offsets.to_mut()[id.0] = bias.value();
        }
        let offset = |id: LinkId| offsets.get(id.0).copied().unwrap_or(0.);
        let quote =
            |trigger: Option<usize>, lane: LinkId, item: Parcel| -> Result<Option<f64>, String> {
                let (name, data) = self.items.get_index(item.item).unwrap();
                let cost = data.properties.cost(
                    self.route(lane),
                    name,
                    self.qualities[item.quality],
                    self.costs.handling(),
                )?;
                let cost = self.price(lane, cost);
                let terms = self.movement(lane).terms(
                    data.properties,
                    |at| rates.get(&at).and_then(|r| r.material.get(&item)),
                    |at, _| {
                        rates
                            .get(&at)
                            .and_then(|r| r.lift.get(&data.debit.class().map(f64::to_bits)))
                    },
                );
                let weighted = objective.factor * cost;
                let bias = offset(lane);
                let mut scale = 1. + weighted.abs() + bias.abs();
                let mut reduced = metatorio_solver::CompensatedSum::default();
                reduced.add(weighted);
                reduced.add(bias);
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
                Ok(super::improves(rc, objective.direct(cost)).then_some(rc / scale))
            };
        let mut winners = Vec::new();
        // Only a negative fixed contribution (mode quota or reversed
        // cost) can pay for a column untouched by all material bids.
        // Stream just those links, keeping the others on the sparse path.
        let dense = |id| objective.factor < 0. || offset(id) < 0.;
        if objective.factor < 0. || offsets.iter().any(|v| *v < 0.) {
            for lane in self.all_links().filter(|id| dense(*id)) {
                for item in 0..self.items.len() {
                    metatorio_tasks::check_cancelled()?;
                    for quality in 0..self.qualities.len() {
                        let key = Parcel { item, quality };
                        if self.pending(lane, key)
                            && let Some(rc) = quote(None, lane, key)?
                        {
                            winners.push(((lane, key), rc));
                            if winners.len() >= super::MIN_ROUTE_BATCH {
                                return Ok(winners);
                            }
                        }
                    }
                }
            }
        }
        if objective.factor >= 0. {
            for (n, (trigger, price)) in duals.ports().enumerate() {
                metatorio_tasks::check_cancelled()?;
                let mut bid = |lane, item| {
                    if !dense(lane)
                        && let Some(rc) = quote(Some(n), lane, item)?
                    {
                        winners.push(((lane, item), rc));
                    }
                    Ok(())
                };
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

#[cfg(test)]
fn physical(
    store: &metatorio_data::store::PrototypeStore,
    mechanic: &PlanColumn,
    costs: &crate::document::OrbitalTransportCosts,
    lifts: &crate::solve::rockets::Lifts,
) -> (metatorio_solver::Sparse<Resource>, f64) {
    let game = metatorio_core::GameState::default();
    crate::universe::column(
        &lifts.context(store, &game),
        mechanic.location(),
        mechanic.components(),
        costs,
        Some(lifts),
    )
    .unwrap()
    .expect("installed process")
}

#[test]
fn signed_sparse_pricing_matches_every_route_exactly_once() {
    use crate::document::OrbitalTransportCosts;
    use metatorio_data::store::PrototypeStore;
    let store = PrototypeStore::load(&serde_json::json!({
        "planet":{"a":{},"b":{}},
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
    let mut pool = RouteIndex::new(
        &store,
        planets.iter().cloned().map(OrbitalLink::shared).collect(),
        &qualities,
        costs,
        &lifts,
    );
    let mut columns = Vec::new();
    for location in &planets {
        for quality in &qualities {
            for direction in [orbital_drop(), orbital_export()] {
                let mechanic = shipment(direction, location, IdWithQuality::new("sample", quality));
                let (flow, cost) = physical(&store, &mechanic, &costs, &lifts);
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
    let mut pool = RouteIndex::new(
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
    let disabled = shipment(orbital_drop(), &site, IdWithQuality::new("part-0", "rare"));
    assert!(pool.remove(&disabled));
    let mut objective = super::limits::Objective::uncapped(true);
    objective.factor = -1.;
    let mut seen = 0;
    while seen < 4 * count - 1 {
        let batch = pool
            .price_candidates(
                &Prices::new(&(), &AIndexMap::<Resource, f64>::default()),
                objective,
                &[],
            )
            .unwrap();
        assert!(!batch.is_empty() && batch.len() <= super::MIN_ROUTE_BATCH);
        for ((id, key), rc) in batch {
            let mechanic = pool.manifest(id, key);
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
            objective,
            &[]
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
        "planet":{"a":{},"b":{}},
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
    let mut pool = RouteIndex::new(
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
    let disabled = shipment(orbital_export(), &a, IdWithQuality::new("heavy", "rare"));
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
                for route in [orbital_export(), orbital_drop()] {
                    let export = route == orbital_export();
                    let mechanic = shipment(route, planet, item.clone());
                    if mechanic == disabled {
                        continue;
                    }
                    let (flow, cost) = physical(&store, &mechanic, &costs, &lifts);
                    if !export {
                        assert_eq!(flow.len(), 2);
                    } else {
                        assert_eq!(flow.len(), 3);
                        let entry = class.map_or(DualVar::rocket_weight(), freight);
                        assert_eq!(flow[&key(entry)], -weight);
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
                &[],
            )
            .unwrap();
        assert_eq!(winners.len(), 1);
        let (id, k) = winners[0].0;
        assert_eq!(
            pool.manifest(id, k),
            shipment(orbital_export(), &a, heavy.clone())
        );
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
    pool: &RouteIndex,
    columns: &[(PlanColumn, metatorio_solver::Sparse<Resource>, f64)],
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
                .price_candidates(&Prices::new(&(), &duals), objective, &[])
                .unwrap()
                .into_iter()
                .map(|((id, k), v)| (pool.manifest(id, k), v))
                .collect::<Vec<_>>();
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
