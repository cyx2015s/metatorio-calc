//! With nonnegative effective cost, an improving cargo route needs at least
//! one positive contribution to the dual dot product.
//! Visit only those directions. A negative launch-capacity dual is special:
//! even an item absent from all rows could improve the objective.

#[cfg(test)]
use crate::fixtures::shipment;
use metatorio_core::DualVar;
#[cfg(test)]
use metatorio_core::Location;
use metatorio_core::dual_var::role as port;
use metatorio_core::expand::Terminal;
#[cfg(test)]
use metatorio_core::{
    IdWithQuality, OrbitalLink, PlanColumn, Resource,
    process::{orbital_drop, orbital_export},
};
use metatorio_factorio_candidates::lifts::freight_capacity;
use metatorio_factorio_candidates::routes::{LinkId, Parcel, RouteIndex};
use metatorio_solver::AIndexMap;

use super::pricing::{Markets, PortPrice};
use super::{
    Coverage, Failure, auction,
    cone::{Cut, Graph},
    limits::Profiles,
};

// In a dense repricing pass stop scanning after a productive page. The
// common scheduler may defer some or all but one of its offers.
const DENSE_PAGE: usize = 128;

/// Preserve typed manual selections before consuming any pending parcel.
/// The replay boundary survives even if pricing consumes the last route.
pub(super) fn seed(
    routes: &mut RouteIndex,
    manual: &[metatorio_factorio_model::ProductionEntry],
    boundary: &mut super::prepare::Boundary,
    metered: bool,
) -> Result<Vec<metatorio_core::PlanColumn>, Failure> {
    if routes.is_empty() {
        return Ok(vec![]);
    }
    routes
        .check_prices(|cost| {
            if metered {
                super::limits::check_price(cost)
            } else {
                Ok(())
            }
        })
        .map_err(Failure::unsupported)?;
    for row in manual {
        routes.remove(&row.mechanic);
    }
    boundary.connections.extend(routes.stops().cloned());
    boundary.lifts.extend(routes.lift_ports());
    routes.witnesses().map_err(Failure::pricing)
}
/// This heuristic ignores quality and load, as for local recipes. A parcel
/// can take one step only from an endpoint it has actually reached.
pub(super) fn successors<'a>(
    routes: &'a RouteIndex,
    (site, material, dimensions): super::seeds::Node<'a>,
) -> impl Iterator<Item = super::seeds::Node<'a>> {
    use metatorio_core::expand::Terminal;
    use metatorio_data::store::PrototypeGroup;
    let departure = Some(routes).filter(|r| !r.is_empty()).and_then(|routes| {
        let (PrototypeGroup::Item, name) = material else {
            return None;
        };
        let at = Terminal {
            location: site?,
            dimensions,
        };
        Some((routes, at, name))
    });
    departure.into_iter().flat_map(move |(routes, at, name)| {
        routes
            .destinations(at, name)
            .map(move |to| (Some(to.location), material, to.dimensions))
    })
}

impl auction::Domain for RouteIndex {
    fn describe(&self, profiles: &mut Profiles<'_>) -> Result<(), String> {
        for id in self.all_links() {
            let (at, fields) = self.descriptor(id);
            profiles.family(Some(at), fields);
        }
        for (key, _) in self.fixed_materials() {
            profiles.address(key.location.as_ref(), &key.dimensions);
        }
        for input in self.freight_ports() {
            profiles.debit(input);
        }
        Ok(())
    }

    fn search(&mut self, round: &mut auction::Prices<'_>) -> Result<Coverage, Failure> {
        let (coverage, offers) =
            price_candidates(self, round.materials, round.objective, round.offsets)
                .map_err(Failure::backend)?;
        round.submit(coverage, offers, |(lane, item)| {
            if !self.admit(lane, item) {
                return Err(Failure::pricing(
                    "定价未完成：重复提交已进入主问题的活动".into(),
                ));
            }
            Ok(self.manifest(lane, item))
        })
    }

    fn graph(&self) -> Result<Option<Graph<'_>>, Failure> {
        let mut fixed = (Vec::new(), Vec::new());
        for (row, rate) in self.fixed_materials() {
            if rate < 0. {
                fixed.0.push(row.clone());
            }
            if rate > 0. {
                fixed.1.push(row.clone());
            }
        }
        Ok(Some(Graph {
            groups: vec![fixed],
            // Price witnesses protect collisions with a fixed input. A fixed
            // output, exact debit or target can make the lane useful for an
            // entirely different reason than delivery of its payload.
            can_cut: Some(Box::new(|problem| {
                !problem
                    .target
                    .iter()
                    .flat_map(|t| t.coefficients.keys())
                    .chain(&problem.exact_balance)
                    .any(|k| k.flow.is::<port::RocketWeightCapacity>())
                    && !self.fixed_materials().any(|(row, rate)| {
                        !problem.unconstrained.contains(row)
                            && (rate > 0.
                                || problem.exact_balance.contains(row)
                                || problem
                                    .target
                                    .iter()
                                    .any(|t| t.coefficients.contains_key(row)))
                    })
            })),
            probe: Some(Box::new(|row, output, push| {
                let mut found = false;
                if let Some(location) = row.location.as_ref() {
                    let at = Terminal {
                        location,
                        dimensions: &row.dimensions,
                    };
                    self.visit_direction(at, &row.flow, output, |id, key| {
                        found = true;
                        let m = self.movement(id);
                        if let Some(base) = self.fixed(id) {
                            for port in base.flow.keys() {
                                push(port.clone());
                            }
                        }
                        // Either endpoint can require exact balance.
                        push(if output { m.input } else { m.output }.resource(row.flow.clone()));
                        if let Some(lift) = m.lift {
                            push(lift.resource(DualVar::rocket_weight()));
                            if let Some(class) = self.freight_class(key) {
                                push(lift.resource(metatorio_factorio_candidates::lifts::freight(
                                    class,
                                )));
                            }
                        }
                        Ok(())
                    })
                    .map_err(Failure::backend)?;
                }
                Ok(found)
            })),
        }))
    }

    fn freeze(&mut self, cut: Option<Cut<'_>>) -> Result<(), Failure> {
        let Some(cut) = cut else {
            return Ok(());
        };
        let mut exports = AIndexMap::<_, metatorio_solver::AIndexSet<_>>::default();
        for row in cut.rows {
            let Some(item) = row.flow.item_id().and_then(|item| self.parcel(item)) else {
                continue;
            };
            let Some(location) = row.location.as_ref() else {
                continue;
            };
            let at = Terminal {
                location,
                dimensions: &row.dimensions,
            };
            for id in self.incident(at) {
                let m = self.movement(id);
                if m.lift.is_some()
                    && (m.output == at || (m.input == at && cut.bidirectional.contains(row)))
                    && self.pending(id, item)
                {
                    exports.entry(id).or_default().insert(item);
                }
            }
        }
        self.restrict_exports(exports);
        Ok(())
    }
}

/// Nonzero quotes only. The ordinal identifies the trigger in the master
/// without a second structural comparison of sites, names or grade data.
#[derive(Default)]
struct Rates {
    material: AIndexMap<Parcel, (usize, PortPrice)>,
    lift: AIndexMap<Option<u64>, (usize, PortPrice)>,
}

pub(super) fn price_candidates(
    routes: &RouteIndex,
    duals: &Markets<'_>,
    objective: super::limits::Objective,
    offsets: &[f64],
) -> Result<(Coverage, Vec<((LinkId, Parcel), f64)>), String> {
    if routes.is_empty() {
        return Ok((Coverage::Exhausted, Vec::new()));
    }
    debug_assert!(offsets.is_empty() || offsets.len() == routes.all_links().len());
    let mut rates = AIndexMap::<Terminal<'_>, Rates>::default();
    for (n, (site, flow, price)) in duals.terminals().enumerate() {
        if price == PortPrice::default() {
            continue;
        }
        if let Some(item) = flow.item_id() {
            if let Some(item) = routes.parcel(item) {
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
    for id in routes.all_links() {
        let Some(base) = routes.fixed(id) else {
            continue;
        };
        if base.flow.is_empty() {
            continue;
        }
        let mut bias = metatorio_solver::CompensatedSum::default();
        bias.add(offsets.get(id.index()).copied().unwrap_or_default());
        for (key, &amount) in &base.flow {
            bias.add(-duals.price(key).at(amount) * amount);
        }
        if !bias.value().is_finite() {
            return Err("工作点固定端口检验数溢出".into());
        }
        if offsets.is_empty() {
            offsets = std::borrow::Cow::Owned(vec![0.; routes.all_links().len()]);
        }
        offsets.to_mut()[id.index()] = bias.value();
    }
    let offset = |id: LinkId| offsets.get(id.index()).copied().unwrap_or(0.);
    let quote =
        |trigger: Option<usize>, lane: LinkId, item: Parcel| -> Result<Option<f64>, String> {
            let (properties, cost) = routes.terms(lane, item)?;
            let terms = routes.movement(lane).terms(
                properties,
                |at| rates.get(&at).and_then(|r| r.material.get(&item)),
                |at, _| {
                    rates
                        .get(&at)
                        .and_then(|r| r.lift.get(&routes.freight_class(item).map(f64::to_bits)))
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
        for lane in routes.all_links().filter(|id| dense(*id)) {
            for (n, key) in routes.parcels(lane).enumerate() {
                if n % 1024 == 0 {
                    metatorio_tasks::check_cancelled()?;
                }
                if let Some(rc) = quote(None, lane, key)? {
                    winners.push(((lane, key), rc));
                    if winners.len() >= DENSE_PAGE {
                        return Ok((Coverage::Pending, winners));
                    }
                }
            }
        }
    }
    if objective.factor >= 0. {
        for (n, (at, trigger, price)) in duals.terminals().enumerate() {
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
                routes.visit_direction(at, trigger, false, &mut bid)?;
            }
            if price.output > 0. {
                routes.visit_direction(at, trigger, true, bid)?;
            }
        }
    }
    Ok((
        if winners.is_empty() {
            Coverage::NoImprovement
        } else {
            Coverage::Pending
        },
        winners,
    ))
}

#[cfg(test)]
pub(super) fn routes(
    store: &metatorio_data::store::PrototypeStore,
    links: Vec<OrbitalLink>,
    costs: metatorio_factorio_model::OrbitalTransportCosts,
) -> RouteIndex {
    let settings = metatorio_factorio_model::PlanningPreferences {
        orbital_links: Some(links),
        ..Default::default()
    };
    crate::fixtures::with_inputs(store, &Default::default(), &settings, costs, |inputs| {
        inputs
            .search(metatorio_factorio_candidates::MeasuredGrades::default())
            .unwrap()
            .routes
    })
}

#[cfg(test)]
fn physical(
    store: &metatorio_data::store::PrototypeStore,
    mechanic: &PlanColumn,
    costs: &metatorio_factorio_model::OrbitalTransportCosts,
    lifts: &metatorio_factorio_candidates::lifts::Lifts,
) -> (metatorio_solver::Sparse<Resource>, f64) {
    let game = metatorio_core::GameState::default();
    crate::compile::column(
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
    use metatorio_data::store::PrototypeStore;
    use metatorio_factorio_model::OrbitalTransportCosts;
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
    let lifts = metatorio_factorio_candidates::lifts::Lifts::compile(
        &store,
        &metatorio_factorio_model::FactoryFrame::default(),
    );
    let mut pool = routes(
        &store,
        planets.iter().cloned().map(OrbitalLink::shared).collect(),
        costs,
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
    let count = DENSE_PAGE + 1;
    let mut data = serde_json::json!({
        "planet":{"test":{}}, "quality":{"normal":{"level":0,"next":"rare"},"rare":{"level":2}},
        "item":{}
    });
    for i in 0..count {
        data["item"][format!("part-{i}")] = serde_json::json!({"weight":1000,"stack_size":1});
    }
    let store = PrototypeStore::load(&data).unwrap();
    let site = Location::planet("test");
    let mut pool = routes(
        &store,
        vec![OrbitalLink::shared(site.clone())],
        metatorio_factorio_model::OrbitalTransportCosts {
            rocket_export_per_kg: 1.,
            orbital_drop_per_stack: 1.,
            ..Default::default()
        },
    );
    let disabled = shipment(orbital_drop(), &site, IdWithQuality::new("part-0", "rare"));
    assert!(pool.remove(&disabled));
    let mut objective = super::limits::Objective::uncapped(true);
    objective.factor = -1.;
    let mut seen = 0;
    while seen < 4 * count - 1 {
        let (coverage, batch) = price_candidates(
            &pool,
            &Markets::new(&AIndexMap::<Resource, f64>::default()),
            objective,
            &[],
        )
        .unwrap();
        assert_eq!(coverage, Coverage::Pending);
        assert!(!batch.is_empty());
        for ((id, key), rc) in batch {
            let mechanic = pool.manifest(id, key);
            assert_eq!(rc, -0.5);
            assert!(pool.remove(&mechanic), "duplicate or disabled {mechanic:?}");
            seen += 1;
        }
    }
    assert_eq!(seen, 4 * count - 1);
    assert!(pool.at(&site).next().is_none());
    let (coverage, last) = price_candidates(
        &pool,
        &Markets::new(&AIndexMap::<Resource, f64>::default()),
        objective,
        &[],
    )
    .unwrap();
    assert_ne!(coverage, Coverage::Pending);
    assert!(last.is_empty());
}

#[test]
fn private_lift_prices_match_physical_exports_across_sites_and_classes() {
    use metatorio_data::store::PrototypeStore;
    use metatorio_factorio_candidates::lifts::freight;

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
    let costs = metatorio_factorio_model::OrbitalTransportCosts {
        rocket_export_per_kg: 1.7,
        ..Default::default()
    };
    let a = Location::planet("a");
    let b = Location::planet("b");
    let qualities = ["normal".to_owned(), "rare".to_owned()];
    let lifts = metatorio_factorio_candidates::lifts::Lifts::compile(
        &store,
        &metatorio_factorio_model::FactoryFrame::default(),
    );
    let mut pool = routes(
        &store,
        vec![
            OrbitalLink::shared(a.clone()),
            OrbitalLink::shared(b.clone()),
        ],
        costs,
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
        let (_, winners) = price_candidates(
            &pool,
            &Markets::new(&prices),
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
            let mut quotes = price_candidates(&pool, &Markets::new(&duals), objective, &[])
                .unwrap()
                .1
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
