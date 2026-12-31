//! With nonnegative effective cost, an improving cargo route needs at least
//! one positive contribution to the dual dot product.
//! Visit only those directions. A negative launch-capacity dual is special:
//! even an item absent from all rows could improve the objective.

use crate::flow::FlowView;
use crate::solve::rockets::freight_capacity;
use crate::universe::cargo::CargoRoutes;
use metatorio_core::DualVar;
use metatorio_core::dual_var::role as port;
use metatorio_core::{IdWithQuality, LocatedDualVar, Location, OrbitalCargoMechanic, Transport};
use metatorio_solver::AIndexMap;

/// Preserve master trigger order. Local and transport pricing borrow one
/// partition of the exact same dual vector. Only AFTER pricing routes may
/// a site take its prices and fold in its own activity meters.
pub(super) struct Prices<'a, K> {
    ordered: &'a AIndexMap<K, f64>,
    sites: std::collections::HashMap<&'a Location, AIndexMap<DualVar, f64>>,
}
impl<'a, K: FlowView> Prices<'a, K> {
    pub fn new(ordered: &'a AIndexMap<K, f64>) -> Self {
        let mut prices = Self {
            ordered,
            sites: Default::default(),
        };
        for (k, &v) in ordered {
            if v != 0. {
                let site = k.location().expect("located master");
                prices
                    .sites
                    .entry(site)
                    .or_default()
                    .insert(k.flow().clone(), v);
            }
        }
        prices
    }
    pub fn take(&mut self, site: &Location) -> AIndexMap<DualVar, f64> {
        self.sites.remove(site).unwrap_or_default()
    }
    fn value(&self, k: &LocatedDualVar) -> f64 {
        self.sites
            .get(&k.location)
            .and_then(|prices| prices.get(&k.flow))
            .copied()
            .unwrap_or_default()
    }
}

impl CargoRoutes {
    pub fn can_offer(&self, route: Transport, planet: &Location, item: &IdWithQuality) -> bool {
        self.planets.contains(planet)
            && self.qualities.contains_key(&item.quality)
            && self
                .items
                .get(&item.id)
                .is_some_and(|&data| self.pending(route, planet, item, data))
    }

    pub fn can_drop_item_name(&self, name: &str) -> bool {
        self.items.contains_key(name)
    }

    pub fn can_export_item_name(&self, name: &str) -> bool {
        self.items
            .get(name)
            .is_some_and(|item| item.eligible(Transport::RocketExport))
    }

    pub(crate) fn freight_class(&self, item: &IdWithQuality) -> Option<f64> {
        self.items.get(&item.id)?.debit.class()
    }

    /// A pending route can both propagate a feasibility price and disprove
    /// a missing-direction hint. Keep the signed trigger rules together.
    pub(super) fn visit_direction(
        &self,
        trigger: &impl FlowView,
        supplies: bool,
        mut offer: impl FnMut(&Location, &IdWithQuality, Transport) -> Result<(), String>,
    ) -> Result<(), String> {
        match (
            trigger.location().expect("located trigger"),
            trigger.flow().item_id(),
        ) {
            (Location::Space, Some(item)) => {
                let route = if supplies {
                    Transport::RocketExport
                } else {
                    Transport::OrbitalDrop
                };
                for planet in &self.planets {
                    offer(planet, item, route)?;
                }
            }
            (planet, Some(item)) if self.planets.contains(planet) => {
                let route = if supplies {
                    Transport::OrbitalDrop
                } else {
                    Transport::RocketExport
                };
                offer(planet, item, route)?;
            }
            (planet, None) if !supplies => {
                let class = freight_capacity(trigger.flow());
                if (class.is_none() && !trigger.flow().is::<port::RocketWeightCapacity>())
                    || !self.planets.contains(planet)
                {
                    return Ok(());
                }
                // Each export debits either the public weight balance
                // or a single freight class.
                if let Some(useful) = &self.useful_exports {
                    if let Some(items) = useful.get(planet) {
                        for item in items {
                            crate::solve::check_solve_cancelled().map_err(|e| e.to_string())?;
                            if class == self.freight_class(item) {
                                offer(planet, item, Transport::RocketExport)?;
                            }
                        }
                    }
                    return Ok(());
                }
                for (name, data) in &self.items {
                    crate::solve::check_solve_cancelled().map_err(|e| e.to_string())?;
                    if class != data.debit.class() {
                        continue;
                    }
                    for quality in self.qualities.keys() {
                        offer(
                            planet,
                            &IdWithQuality::new(name, quality),
                            Transport::RocketExport,
                        )?;
                    }
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// No mutation until the caller has applied its batch limit.
    pub(super) fn price_candidates<K: FlowView>(
        &self,
        duals: &Prices<'_, K>,
        objective: super::limits::Objective,
    ) -> Result<Vec<(OrbitalCargoMechanic, f64)>, String> {
        let quote = |trigger: Option<&K>,
                     planet: &Location,
                     item: &IdWithQuality,
                     route: Transport|
         -> Result<Option<f64>, String> {
            let Some(&data) = self.items.get(&item.id) else {
                return Ok(None);
            };
            let Some(&mult) = self.qualities.get(&item.quality) else {
                return Ok(None);
            };
            if !self.pending(route, planet, item, data) {
                return Ok(None);
            }
            let (terms, cost) = data.column(route, planet, item, mult, &self.costs)?;
            let weighted = objective.factor * cost;
            let mut scale = 1.0 + weighted.abs();
            let mut reduced = metatorio_solver::CompensatedSum::default();
            reduced.add(weighted);
            let mut owner = trigger;
            for (key, coefficient) in terms {
                let value = duals.value(&key) * coefficient;
                // Several terms can trigger the same route. Price it only
                // from the first favorable term, in column order.
                if value > 0.
                    && let Some(expected) = owner.take()
                    && (key.location() != expected.location() || key.flow() != expected.flow())
                {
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
        if objective.factor < 0.
            && (self.costs.rocket_export_per_kg > 0.
                || self.costs.orbital_drop_per_stack > 0.
                || self.costs.orbital_drop_spoil_penalty > 0.)
        {
            // A cost floor can give a negative quote even when the item,
            // both sites and the lift class all have zero price. Stream
            // pending routes, stopping early only with actual improvements.
            // Only admitted columns are removed; an empty result therefore
            // certifies a complete scan, including the last rare quality.
            for planet in &self.planets {
                for name in self.items.keys() {
                    crate::solve::check_solve_cancelled().map_err(|e| e.to_string())?;
                    for quality in self.qualities.keys() {
                        let item = IdWithQuality::new(name, quality);
                        for route in [Transport::OrbitalDrop, Transport::RocketExport] {
                            if let Some(rc) = quote(None, planet, &item, route)? {
                                winners.push((route.at(planet, item.clone()), rc));
                                if winners.len() >= super::MIN_ROUTE_BATCH {
                                    return Ok(winners);
                                }
                            }
                        }
                    }
                }
            }
        } else {
            for (trigger, &pi) in duals.ordered {
                crate::solve::check_solve_cancelled().map_err(|e| e.to_string())?;
                if pi == 0.0 {
                    continue;
                }
                self.visit_direction(trigger, pi > 0., |planet, item, route| {
                    if let Some(rc) = quote(Some(trigger), planet, item, route)? {
                        winners.push((route.at(planet, item.clone()), rc));
                    }
                    Ok(())
                })?;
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
    let lifts = crate::solve::rockets::Lifts::compile(&store, &crate::UniverseFrame::default());
    let mut pool = CargoRoutes::new(&store, planets.to_vec(), &qualities, costs, &lifts);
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
        LocatedDualVar::new(Location::Space, sample()),
        LocatedDualVar::new(planets[0].clone(), sample()),
        LocatedDualVar::new(planets[1].clone(), sample()),
        LocatedDualVar::new(planets[0].clone(), DualVar::rocket_weight()),
        LocatedDualVar::new(planets[1].clone(), DualVar::rocket_weight()),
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
    let lifts = crate::solve::rockets::Lifts::compile(&store, &crate::UniverseFrame::default());
    let site = Location::planet("test");
    let mut pool = CargoRoutes::new(
        &store,
        vec![site.clone()],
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
                &Prices::new(&AIndexMap::<LocatedDualVar, f64>::default()),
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
            &Prices::new(&AIndexMap::<LocatedDualVar, f64>::default()),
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
    let lifts = crate::solve::rockets::Lifts::compile(&store, &crate::UniverseFrame::default());
    let mut pool = CargoRoutes::new(
        &store,
        vec![a.clone(), b.clone()],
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
        let key = |flow| LocatedDualVar::new(planet.clone(), flow);
        for (name, weight, class) in [
            ("light", 1000., Some(1000.)),
            ("heavy", 1250., Some(2500.)),
            ("oversize", 3000., None),
        ] {
            for quality in &qualities {
                let item = IdWithQuality::new(name, quality);
                assert_eq!(pool.freight_class(&item), class);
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
    let big_a = LocatedDualVar::new(a.clone(), freight(2500.));
    let prices = [(big_a.clone(), -0.005)].into_iter().collect();
    for phase_one in [true, false] {
        let winners = pool
            .price_candidates(
                &Prices::new(&prices),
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
        LocatedDualVar::new(a.clone(), freight(1000.)),
        LocatedDualVar::new(b, freight(2500.)),
        LocatedDualVar::new(a.clone(), DualVar::rocket_weight()),
        LocatedDualVar::new(a, DualVar::item(heavy.clone())),
        LocatedDualVar::new(Location::Space, DualVar::item(heavy)),
    ];
    check_sparse_prices(&pool, &columns, &rows);
}

#[cfg(test)]
fn check_sparse_prices(
    pool: &CargoRoutes,
    columns: &[(
        OrbitalCargoMechanic,
        metatorio_solver::Sparse<LocatedDualVar>,
        f64,
    )],
    rows: &[LocatedDualVar],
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
                .price_candidates(&Prices::new(&duals), objective)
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
