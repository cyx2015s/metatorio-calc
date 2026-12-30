//! Compare first-use requirements with the actual solved assignments.
#[path = "../../../tests/support/burner.rs"]
mod burner;
#[path = "../../../tests/support/order.rs"]
mod paired;
#[path = "../../../tests/support/rocket.rs"]
mod rocket;

use metatorio_core::{
    DualVar, Fuel, ItemFuelMechanic, ItemLaunchMechanic, LaunchChoice, LocalActivity,
    LocatedDualVar, Location, RecipeMechanic,
};
use metatorio_factorio_insights::startup;
use metatorio_factorio_output::{FlowChannel, ResourceTransfer, Settlement, SolvedActivity};
use metatorio_runtime::{
    ExternalInputId, FlowTarget, MechanicId, ProjectDocument, Runtime, TargetId,
    analysis::{Budget, Indicator},
    flow::FlowKey,
    solve::ProductionStatus,
    solve_snapshot,
};
use rocket::*;
use serde_json::{Value, json};

fn two_launches(tokens: u32) -> Runtime {
    let mut data = catalog(true);
    // The small launch produces one heavy item. The large launch returns
    // four tokens alongside four science. Only the large silo needs tokens.
    data["item"]["light"]["rocket_launch_products"] = json!([{"name":"heavy","amount":1}]);
    data["item"]["token"] = json!({"stack_size":100});
    data["item"]["payload"]["rocket_launch_products"] =
        json!([{"name":"science","amount":1},{"name":"token","amount":1}]);
    data["rocket-silo"]["large"]["rocket_parts_required"] = json!(1);
    data["rocket-silo"]["large"]["fixed_recipe"] = json!("large-part");
    data["recipe"]["large-part"] = data["recipe"]["rocket-part"].clone();
    data["recipe"]["large-part"]["ingredients"] =
        json!([{"type":"item","name":"token","amount":tokens}]);
    let mut project = local([
        parts("small"),
        LocalActivity::item_launch(ItemLaunchMechanic {
            item: "light".into(),
            launch: LaunchChoice::Silo("small".into()),
        }),
        LocalActivity::recipe(RecipeMechanic {
            recipe: "large-part".into(),
            machine: "large".into(),
            ..Default::default()
        }),
        launch("large"),
    ]);
    let f = &mut project.factories[0];
    let u = &mut project.universes[0];
    f.targets.push(FlowTarget {
        id: TargetId(18),
        flow: item("heavy"),
        amount: 1.,
    });
    u.targets.push(FlowTarget {
        id: TargetId(19),
        flow: at(HOME, item("heavy")),
        amount: 1.,
    });
    for (id, name, price) in [(20, "light", 0.), (22, "token", 1.)] {
        f.external_inputs.push(supply(id, item(name), price));
        u.external_inputs
            .push(supply(id + 1, at(HOME, item(name)), price));
    }
    runtime(&data, project)
}

fn waits<D, K: FlowKey, M>(
    rows: &[SolvedActivity<'_, D, K>],
    point: &Settlement<K>,
    status: &ProductionStatus<M, K>,
    purchased: f64,
) -> usize {
    let ProductionStatus::Solved { cost, .. } = status else {
        unreachable!()
    };
    // Two silos, two launches, one plate and only the net token deficit.
    assert_eq!(*cost, 2. + 2. * 16. + 1. + purchased);
    assert_eq!(rows.len(), 4);
    assert!(rows.iter().all(|a| a.row.amount == 1.));
    let port = |key: DualVar| point.ports().find(|(k, _)| k.flow() == &key).unwrap().1;
    assert_eq!(port(item("token")).exchange.purchase, purchased);
    assert_eq!(port(DualVar::RocketWeightCapacity).solved, Some(0.));
    let report = startup::inspect(rows, point);
    assert_eq!(report.active, 4);
    report.blocked
}

#[test]
fn a_small_rocket_cannot_start_a_large_launch_that_returns_its_own_parts() {
    for (tokens, purchased, blocked) in [(5, 1., 0), (4, 0., 2)] {
        let rt = two_launches(tokens);
        let factory = rt.solve_snapshot_inputs(P, F).unwrap();
        let universe = rt.universe_snapshot_inputs(P, U).unwrap();
        let f = solve_snapshot(&factory).unwrap();
        let u = universe.solve().unwrap();
        let here = factory.delivery(&f).unwrap();
        let there = universe.delivery(&u).unwrap();
        // The 500 g batch can launch only the small order. Without an
        // actual token purchase the 2000 g silo and its launch wait on each other.
        let actual = [
            waits(&here.activities, &here.settlement, &f.status, purchased),
            waits(&there.activities, &there.settlement, &u.status, purchased),
        ];
        assert_eq!(actual, [blocked; 2], "purchased {purchased} token/s");
    }
}

fn purchase(report: &startup::Report, flow: &DualVar) -> f64 {
    report
        .inputs
        .iter()
        .find(|i| &i.resource.flow == flow)
        .map_or(0., |i| i.purchased)
}

#[test]
fn freight_can_start_with_purchased_lift_or_a_larger_physical_rocket() {
    let weight = DualVar::RocketWeightCapacity;
    let mut purchased = heavy();
    purchased.universes[0]
        .external_inputs
        .push(supply(21, at(HOME, weight.clone()), 0.01));
    let mut physical = local([parts("large"), launch("large")]);
    ship(&mut physical, HOME, "light", 1.);

    // A small silo stays idle for heavy cargo. In the second order one
    // 2000 g batch launches locally and a quarter batch carries 500 g.
    for (p, cargo, active, grams) in [(purchased, "heavy", 1, 1500.), (physical, "light", 3, 0.)] {
        let rt = runtime(&catalog(true), p);
        let universe = rt.universe_snapshot_inputs(P, U).unwrap();
        let result = universe.solve().unwrap();
        let point = universe.delivery(&result).unwrap();
        let landed = LocatedDualVar::new(Location::Space, item(cargo));
        assert_eq!(point.settlement.get(&landed).unwrap().solved, Some(1.));
        let report = startup::inspect(&point.activities, &point.settlement);
        assert_eq!((report.active, report.blocked), (active, 0), "{cargo}");
        assert_eq!(purchase(&report, &weight), grams);
    }
}

fn two_burners(named: bool, second: (DualVar, f64), cap: f64) -> (Value, ProjectDocument) {
    use burner::*;
    let mut data = raw();
    // One item powers one machine for one second. Both fuels have the
    // same category and the first line returns one wood per craft.
    for (name, multiplier) in [("wood", 0.5), (CARBON, 2.)] {
        data["item"][name]["fuel_value"] = json!("75kJ");
        data["item"][name]["fuel_emissions_multiplier"] = json!(multiplier);
    }
    data["assembling-machine"][MACHINE]["energy_source"]["emissions_per_minute"]["pollution"] =
        json!(60);
    data["item"]["brick"] = json!({"stack_size":100});
    data["recipe"]["brick"] = data["recipe"][RECIPE].clone();
    data["recipe"]["brick"]["results"] = json!([{"type":"item","name":"brick","amount":1}]);
    data["recipe"][RECIPE]["emissions_multiplier"] = json!(10);
    data["recipe"][RECIPE]["results"] = json!([
        {"type":"item","name":PRODUCT,"amount":1},
        {"type":"item","name":"wood","amount":1}
    ]);

    let mut p = paired::project(
        "burner",
        [
            ([TargetId(4), TargetId(5)], item(PRODUCT), 1.),
            ([TargetId(6), TargetId(7)], second.0, second.1),
        ],
        [
            ([ExternalInputId(8), ExternalInputId(9)], item("soil"), 0.),
            ([ExternalInputId(10), ExternalInputId(11)], item(CARBON), 1.),
        ],
    );
    let f = &mut p.factories[0];
    let u = &mut p.universes[0];
    f.budgets.push(Budget {
        metric: Indicator::Pollution("pollution".into()),
        min: None,
        max: Some(cap),
        penalty: None,
    });
    u.budgets.clone_from(&f.budgets);
    let mut add = |id, activity| {
        paired::add_local(&mut p, [MechanicId(id), MechanicId(id + 1)], activity, true);
    };
    for (id, recipe, fuel) in [(12, RECIPE, "wood"), (14, "brick", CARBON)] {
        add(
            id,
            LocalActivity::recipe(RecipeMechanic {
                machine: MACHINE.into(),
                recipe: recipe.into(),
                fuel: named.then(|| Fuel::Item { item: fuel.into() }),
                ..Default::default()
            }),
        );
        if !named {
            add(
                id + 4,
                LocalActivity::item_fuel(ItemFuelMechanic { item: fuel.into() }),
            );
        }
    }
    (data, p)
}

fn burner_waits<D, K: FlowKey>(
    rows: &[SolvedActivity<'_, D, K>],
    point: &Settlement<K>,
    named: bool,
) -> [bool; 2] {
    use burner::*;
    let report = startup::inspect(rows, point);
    assert!(
        report
            .inputs
            .iter()
            .any(|p| p.resource.flow == item(CARBON) && p.purchased > 0.)
    );
    [(PRODUCT, "wood"), ("brick", CARBON)].map(|(product, fuel)| {
        let line = rows
            .iter()
            .find(|a| {
                a.ports
                    .iter()
                    .any(|(k, n)| n > 0. && k.flow() == &item(product))
            })
            .unwrap();
        let supplier = if named {
            line
        } else {
            let [draw] = line.row.fuel_draws.as_deref().unwrap() else {
                panic!("expected a single assigned fuel")
            };
            rows.iter().find(|a| a.row.mechanic == draw.source).unwrap()
        };
        assert!(
            supplier
                .ports
                .iter()
                .any(|(k, n)| n < 0. && k.flow() == &item(fuel))
        );
        report
            .missing
            .iter()
            .any(|m| m.mechanic == line.row.mechanic)
    })
}

#[test]
fn purchased_carbon_cannot_bootstrap_the_other_burners_assigned_wood() {
    for named in [true, false] {
        // 10 * 0.5 + 1 * 2 = 7. Any diversion of wood to brick breaks the cap.
        let (data, p) = two_burners(named, (item("brick"), 1.), 7.);
        let rt = paired::install(&data, p);
        let factory = rt.solve_snapshot_inputs(paired::P, paired::F).unwrap();
        let universe = rt.universe_snapshot_inputs(paired::P, paired::U).unwrap();
        let f = solve_snapshot(&factory).unwrap();
        let u = universe.solve().unwrap();
        let here = factory.delivery(&f).unwrap();
        let there = universe.delivery(&u).unwrap();
        // Compare the two production lines, not the extra conversion rows.
        let actual = [
            burner_waits(&here.activities, &here.settlement, named),
            burner_waits(&there.activities, &there.settlement, named),
        ];
        assert_eq!(actual, [[true, false]; 2], "named fuels: {named}");
    }
}

fn check_startup(
    data: &Value,
    mut p: ProjectDocument,
    carbon: f64,
    (active, blocked): (usize, usize),
) -> [Vec<ResourceTransfer>; 2] {
    use burner::*;
    p.factories[0].strict_sink = true;
    p.universes[0].strict_sink = true;
    let rt = paired::install(data, p);
    let factory = rt.solve_snapshot_inputs(paired::P, paired::F).unwrap();
    let universe = rt.universe_snapshot_inputs(paired::P, paired::U).unwrap();
    let f = solve_snapshot(&factory).unwrap();
    let u = universe.solve().unwrap();
    let here = factory.delivery(&f).unwrap();
    let there = universe.delivery(&u).unwrap();
    for port in [
        here.settlement.get(&item(PRODUCT)),
        there.settlement.get(&at(HOME, item(PRODUCT))),
    ] {
        assert_eq!(port.unwrap().solved, Some(1.));
    }
    for report in [
        startup::inspect(&here.activities, &here.settlement),
        startup::inspect(&there.activities, &there.settlement),
    ] {
        let bought = purchase(&report, &item(CARBON));
        assert!(
            (bought - carbon).abs() < 1e-8,
            "bought {bought}, expected {carbon}"
        );
        assert_eq!(
            (report.active, report.blocked),
            (active, blocked),
            "bought {bought} carbon/s"
        );
    }
    [
        f.into_result().report.transfers,
        u.into_result().report.transfers,
    ]
}

// Row order is product, wood, brick, carbon. Swap only the equivalent
// pair. The individual bookkeeping split must not dictate first use.
fn check_both_orders(data: Value, mut p: ProjectDocument, first: usize) {
    check_startup(&data, p.clone(), 1., (4, 0));
    p.factories[0].mechanics.swap(first, first + 2);
    p.universes[0].mechanics.swap(first, first + 2);
    check_startup(&data, p, 1., (4, 0));
}

#[test]
fn equivalent_burners_can_start_in_either_row_order() {
    // Both burners emit 1 per second before fuel adjustment. Purchased
    // carbon can run the wood-producing line first, then wood fires brick.
    let (mut data, p) = two_burners(false, (item("brick"), 1.), 0.5 + 2.);
    data["recipe"][burner::RECIPE]["emissions_multiplier"] = json!(1);
    check_both_orders(data, p, 0);
}

#[test]
fn equivalent_fuels_can_start_in_either_row_order() {
    // Distinct burners (10 and 1) but both fuels double emissions.
    let (mut data, p) = two_burners(false, (item("brick"), 1.), (10. + 1.) * 2.);
    data["item"]["wood"]["fuel_emissions_multiplier"] = json!(2.);
    check_both_orders(data, p, 1);
}

#[test]
fn a_neutral_burn_and_an_energy_order_on_the_same_ports_keep_their_sources() {
    let demand = DualVar::ItemFuel {
        category: vec!["chemical".into(), "biomass".into()],
        has_burnt_result: true,
    };
    // The cap permits only the neutral fuel to burn. The other 75 kW
    // leaves on the very same public supply -> demand pair.
    for (neutral, exported, blocked) in [("wood", burner::CARBON, 2), (burner::CARBON, "wood", 0)] {
        let (mut data, p) = two_burners(false, (demand.clone(), 75_000.), 10.);
        data["item"][neutral]["fuel_emissions_multiplier"] = json!(1.);
        data["item"][exported]["fuel_emissions_multiplier"] = json!(2.);
        for transfers in check_startup(&data, p, 1., (3, blocked)) {
            let edges: Vec<_> = transfers
                .iter()
                .filter(|t| matches!(t.from, DualVar::ItemFuelSupply { .. }) && t.to == demand)
                .collect();
            assert_eq!(edges.len(), 2, "{transfers:?}");
            assert_eq!(edges[0].from, edges[1].from);
            assert!(edges.iter().all(|t| (t.amount - 75_000.).abs() < 1e-6));
            assert!(edges.iter().any(|t| matches!(
                (t.from_channel, t.to_channel),
                (FlowChannel::Shared, FlowChannel::Shared)
            )));
            assert!(edges.iter().any(|t| matches!(
                (t.from_channel, t.to_channel),
                (FlowChannel::Fuel(_), FlowChannel::Outlet)
            )));
        }
    }
}

#[test]
fn a_positive_fraction_of_bought_fuel_starts_the_wood_loop() {
    // Delivering x of the wood leaves 1-x to burn. The first fraction of
    // work can use carbon alone, before the wood converter has any input.
    for (x, counts) in [(0., (2, 2)), (1. / 64., (3, 0))] {
        let cap = 10. * (0.5 * (1. - x) + 2. * x);
        let (data, p) = two_burners(false, (item("wood"), x), cap);
        check_startup(&data, p, x, counts);
    }
}
