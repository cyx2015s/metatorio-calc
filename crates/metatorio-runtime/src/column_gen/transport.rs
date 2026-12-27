//! Delayed pricing of orbital cargo. A negative reduced cost needs at least
//! one positive contribution to the dual dot product (costs are nonnegative).
//! Visit only those directions. A negative launch-capacity dual is special:
//! even an item absent from all rows could improve the objective.

use std::collections::HashSet;

use crate::document::OrbitalTransportCosts;
use crate::universe::cargo::{CargoItem, Route, spoil_multiplier};
use metatorio_core::{
    DualVar, IdWithQuality, LocatedDualVar, LocatedMechanic, Location, OrbitalCargoMechanic,
};
use metatorio_data::store::{PrototypeGroup, PrototypeStore};
use metatorio_solver::AIndexMap;

pub(super) struct TransportPricingPool {
    pub planets: Vec<Location>,
    items: AIndexMap<String, CargoItem>,
    qualities: AIndexMap<String, f64>,
    pub costs: OrbitalTransportCosts,
    added_drops: HashSet<(Location, IdWithQuality)>,
    added_exports: HashSet<(Location, IdWithQuality)>,
}

impl TransportPricingPool {
    pub fn new(
        store: &PrototypeStore,
        planets: Vec<Location>,
        allowed_qualities: &[String],
        costs: OrbitalTransportCosts,
    ) -> Self {
        let items = store
            .group(PrototypeGroup::Item)
            .map(|record| (record.name.clone(), CargoItem::new(store, &record.name)))
            .filter(|(_, item)| item.stack_size > 0)
            .collect();
        let qualities = allowed_qualities
            .iter()
            .map(|name| (name.clone(), spoil_multiplier(store, name)))
            .collect();
        Self {
            planets,
            items,
            qualities,
            costs,
            added_drops: HashSet::new(),
            added_exports: HashSet::new(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.planets.is_empty() || self.items.is_empty() || self.qualities.is_empty()
    }

    /// Route fees are independent of the planet. Check them once without
    /// instantiating routes or waiting for their first nonzero material price.
    pub fn check_budget_prices(&self, store: &PrototypeStore) -> Result<(), String> {
        if self.planets.is_empty() || self.qualities.is_empty() {
            return Ok(());
        }
        // Full enumeration diagnoses a malformed drop. Excluding that item
        // from the pool must not turn a broken budgeted model into a success.
        if self.items.len() != store.group(PrototypeGroup::Item).count() {
            return Err("轨道投送物品缺少有效堆叠数量，预算需要完整模型复核".into());
        }
        for (i, (name, data)) in self.items.iter().enumerate() {
            if i % 1024 == 0 {
                metatorio_solver::control::check_cancelled()?;
            }
            if data.weight > 0. {
                super::limits::check_price(data.export_cost(&self.costs))?;
            }
            for mult in self.qualities.values() {
                super::limits::check_price(data.drop_cost(name, *mult, &self.costs)?)?;
            }
        }
        Ok(())
    }

    pub fn can_drop_item(&self, planet: &Location, item: &IdWithQuality) -> bool {
        self.planets.contains(planet)
            && self.qualities.contains_key(&item.quality)
            && self.can_drop_item_name(&item.id)
    }

    pub fn can_export_item(&self, item: &IdWithQuality) -> bool {
        self.qualities.contains_key(&item.quality) && self.can_export_item_name(&item.id)
    }

    pub fn can_drop_item_name(&self, name: &str) -> bool {
        self.items.contains_key(name)
    }

    pub fn can_export_item_name(&self, name: &str) -> bool {
        self.items.get(name).is_some_and(|item| item.weight > 0.0)
    }

    pub fn mark_added(&mut self, mech: &LocatedMechanic) {
        match mech {
            LocatedMechanic::OrbitalDrop(c) => {
                self.added_drops
                    .insert((c.location.clone(), c.item.clone()));
            }
            LocatedMechanic::RocketExport(c) => {
                self.added_exports
                    .insert((c.location.clone(), c.item.clone()));
            }
            LocatedMechanic::Local(_) => {}
        }
    }

    /// No mutation until the caller has applied its batch limit.
    pub fn price_candidates(
        &self,
        duals: &AIndexMap<LocatedDualVar, f64>,
        phase_one: bool,
    ) -> Result<Vec<(LocatedMechanic, f64)>, String> {
        let mut winners = Vec::new();
        for (trigger, &pi) in duals {
            crate::solve::check_solve_cancelled().map_err(|e| e.to_string())?;
            if pi == 0.0 {
                continue;
            }
            let mut offer =
                |planet: &Location, item: &IdWithQuality, route: Route| -> Result<(), String> {
                    let Some(&data) = self.items.get(&item.id) else {
                        return Ok(());
                    };
                    let Some(&mult) = self.qualities.get(&item.quality) else {
                        return Ok(());
                    };
                    let added = match route {
                        Route::Export if data.weight <= 0.0 => return Ok(()),
                        Route::Export => &self.added_exports,
                        Route::Drop => &self.added_drops,
                    };
                    if added.contains(&(planet.clone(), item.clone())) {
                        return Ok(());
                    }
                    let (terms, cost) = data.column(route, planet, item, mult, &self.costs)?;
                    let cost = if phase_one { 0.0 } else { cost };
                    let mut scale = 1.0 + cost.abs();
                    let mut reduced = metatorio_solver::CompensatedSum::default();
                    reduced.add(cost);
                    let mut owner = false;
                    for (key, coefficient) in terms {
                        let value = duals.get(&key).copied().unwrap_or(0.0) * coefficient;
                        // Several terms can trigger the same route. Price it only
                        // from the first favorable term, in column order.
                        if !owner && value > 0.0 {
                            if &key != trigger {
                                return Ok(());
                            }
                            owner = true;
                        }
                        reduced.add(-value);
                        scale += value.abs();
                    }
                    let rc = reduced.value();
                    if !scale.is_finite() || !rc.is_finite() {
                        return Err("运输检验数溢出".into());
                    }
                    if super::improves(rc, cost) {
                        let cargo = OrbitalCargoMechanic {
                            location: planet.clone(),
                            item: item.clone(),
                        };
                        let mechanic = match route {
                            Route::Export => LocatedMechanic::RocketExport(cargo),
                            Route::Drop => LocatedMechanic::OrbitalDrop(cargo),
                        };
                        winners.push((mechanic, rc / scale));
                    }
                    Ok(())
                };

            match (&trigger.location, &trigger.flow) {
                (Location::Space, DualVar::Item(item)) => {
                    let route = if pi > 0.0 { Route::Export } else { Route::Drop };
                    for planet in &self.planets {
                        offer(planet, item, route)?;
                    }
                }
                (planet, DualVar::Item(item)) if self.planets.contains(planet) => {
                    let route = if pi > 0.0 { Route::Drop } else { Route::Export };
                    offer(planet, item, route)?;
                }
                (planet, DualVar::RocketWeightCapacity)
                    if pi < 0.0 && self.planets.contains(planet) =>
                {
                    for name in self.items.keys() {
                        crate::solve::check_solve_cancelled().map_err(|e| e.to_string())?;
                        for quality in self.qualities.keys() {
                            offer(planet, &IdWithQuality::new(name, quality), Route::Export)?;
                        }
                    }
                }
                _ => {}
            }
        }
        Ok(winners)
    }
}

#[test]
fn signed_sparse_pricing_matches_every_route_exactly_once() {
    let store = PrototypeStore::load(&serde_json::json!({
        "item":{"sample":{"weight":1000,"stack_size":50,"spoil_ticks":100}},
        "quality":{"normal":{"level":0},"rare":{"level":2,"spoil_ticks_multiplier":2}}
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
    let mut pool = TransportPricingPool::new(&store, planets.to_vec(), &qualities, costs);
    let mut columns = Vec::new();
    for location in &planets {
        for quality in &qualities {
            let cargo = OrbitalCargoMechanic {
                location: location.clone(),
                item: IdWithQuality::new("sample", quality),
            };
            for mechanic in [
                LocatedMechanic::OrbitalDrop(cargo.clone()),
                LocatedMechanic::RocketExport(cargo),
            ] {
                let (flow, cost) = crate::universe::expand_located_mechanic_with_costs(
                    &store,
                    &Default::default(),
                    &mechanic,
                    &costs,
                )
                .unwrap()
                .pop()
                .unwrap();
                columns.push((mechanic, flow, cost));
            }
        }
    }
    pool.mark_added(&columns[0].0);
    columns.remove(0);

    let sample = || DualVar::Item(IdWithQuality::new("sample", "normal"));
    let rows = [
        LocatedDualVar::new(Location::Space, sample()),
        LocatedDualVar::new(planets[0].clone(), sample()),
        LocatedDualVar::new(planets[1].clone(), sample()),
        LocatedDualVar::new(planets[0].clone(), DualVar::RocketWeightCapacity),
        LocatedDualVar::new(planets[1].clone(), DualVar::RocketWeightCapacity),
    ];
    // 3^5 assignments. Missing rows (including every rare item) have zero dual.
    for mut sample in 0..3usize.pow(rows.len() as u32) {
        let mut duals = AIndexMap::default();
        for row in &rows {
            let scale = if matches!(row.flow, DualVar::Item(_)) {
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
        for phase_one in [false, true] {
            let mut quotes = pool.price_candidates(&duals, phase_one).unwrap();
            for (mechanic, flow, cost) in &columns {
                let cost = if phase_one { 0. } else { *cost };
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
