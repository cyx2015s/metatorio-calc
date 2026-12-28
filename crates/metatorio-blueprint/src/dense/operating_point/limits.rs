//! Real LP columns and the material boundary of a physical plan are
//! deliberately different quantities. Exercise the complete hand-off.
mod physical;
use crate::dense::demand::tests::{DATA, scenario};
use crate::{
    LayoutOptions, build_factory_blueprint, decode_blueprint_string, extract::production_plan,
};
use metatorio_core::{
    BeaconConfig, DualVar, GameState, IdWithQuality, Mechanic, RecipeMechanic, Temperature,
    mechanic::{SolarMechanic, TileExtractMechanic},
};
use metatorio_runtime::{
    AppDocument, ExternalInput, ExternalInputId, FactoryDocument, FactoryId, FlowTarget,
    MechanicEntry, MechanicId, ProjectDocument, ProjectId, Runtime, SolveResult, SolveStatus,
    TargetId,
    analysis::{Budget, Indicator, LinearIndicator, LinearTerm, Measure, Resource},
    solve::{FactoryFrame, SolveSnapshot},
};

fn id(name: &str) -> IdWithQuality {
    IdWithQuality::new(name, "normal")
}

fn plate() -> DualVar {
    DualVar::Item(id("iron-plate"))
}

fn source(flow: DualVar) -> Indicator {
    Indicator::Supply(Resource {
        location: None,
        flow,
    })
}

fn linear(terms: Vec<(Measure, f64)>) -> Indicator {
    Indicator::Linear(Box::new(LinearIndicator {
        version: 1,
        id: "test:flow".into(),
        label: "外供与负载".into(),
        unit: "点".into(),
        assumptions: vec![],
        terms: terms
            .into_iter()
            .map(|(measure, factor)| LinearTerm {
                location: None,
                measure,
                factor,
            })
            .collect(),
    }))
}

fn floor(metric: Indicator, value: f64) -> Budget {
    Budget {
        metric,
        min: Some(value),
        max: None,
        penalty: None,
    }
}

fn fixture(machine: &str, recipe: &str) -> FactoryDocument {
    let (rows, _) = scenario(machine, &[(recipe, 1.)]);
    FactoryDocument {
        id: FactoryId(2),
        mechanics: rows.mechanics,
        ..Default::default()
    }
}

fn gears() -> FactoryDocument {
    let mut f = fixture("assembling-machine-2", "iron-gear-wheel");
    f.strict_source = true;
    f.targets.push(FlowTarget {
        id: TargetId(3),
        flow: DualVar::Item(id("iron-gear-wheel")),
        amount: 2.4,
    });
    f.external_inputs = vec![
        ExternalInput {
            id: ExternalInputId(4),
            flow: plate(),
            penalty: 1.,
        },
        ExternalInput {
            id: ExternalInputId(5),
            flow: DualVar::Electricity,
            penalty: 0.,
        },
    ];
    f
}

pub(super) fn accelerated_gears() -> FactoryDocument {
    let mut f = gears();
    let Mechanic::Recipe(recipe) = &mut f.mechanics[0].mechanic else {
        unreachable!()
    };
    recipe.module_config.beacons.push(BeaconConfig {
        beacon: id("beacon"),
        count: 4,
        share: 2.,
        modules: vec![(id("speed-module-3"), 8)],
    });
    f
}

pub(super) fn solve(f: &FactoryDocument) -> (GameState, SolveResult, SolveSnapshot) {
    let (store, _) = &*DATA;
    solve_using(f, store)
}

fn solve_using(
    f: &FactoryDocument,
    store: &metatorio_data::store::PrototypeStore,
) -> (GameState, SolveResult, SolveSnapshot) {
    let mut project = ProjectDocument {
        id: ProjectId(1),
        context_id: Some("ctx".into()),
        factories: vec![f.clone()],
        ..Default::default()
    };
    project.settings.all_accessible = true;
    project.settings.solver = metatorio_solver::LpSolver::Highs;
    let mut runtime = Runtime::from_document(AppDocument {
        projects: vec![project],
        ..Default::default()
    })
    .unwrap();
    runtime
        .install_context("ctx".into(), store.clone())
        .unwrap();
    let snapshot = runtime.solve_snapshot_inputs(ProjectId(1), f.id).unwrap();
    let (result, game) = snapshot.solve_with_environment().unwrap();
    (game, result, snapshot)
}

#[test]
fn disposal_can_satisfy_the_lp_but_not_a_material_inlet() {
    let (store, ports) = &*DATA;
    let opts = LayoutOptions::default();
    let supply = || linear(vec![(Measure::Supply(plate()), 1.)]);
    let SolveStatus::Solved { cost, .. } = solve(&gears()).1.status else {
        panic!()
    };
    for (i, budget) in [
        floor(supply(), 6.),
        Budget {
            metric: linear(vec![(Measure::Supply(plate()), -1.)]),
            min: None,
            max: Some(-6.),
            penalty: None,
        },
        Budget {
            penalty: Some(4.),
            ..floor(supply(), 6.)
        },
        floor(source(plate()), 6.),
        floor(Indicator::ExternalCost, 6.),
        floor(Indicator::Cost, cost + 1.2),
        // 2*4.8 - 2*2.4 + 1.6 = 6.4 in activities, plus 6 in imports.
        floor(
            linear(vec![
                (Measure::Supply(plate()), 1.),
                (Measure::NetInput(plate()), 2.),
                (Measure::NetOutput(plate()), 100.),
                (
                    Measure::NetOutput(DualVar::Item(id("iron-gear-wheel"))),
                    -2.,
                ),
                (Measure::Recipe(id("iron-gear-wheel")), 1.),
            ]),
            12.4,
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let mut f = gears();
        f.strict_source = i % 2 == 0;
        f.budgets.push(budget);
        let (game, solved, snapshot) = solve(&f);
        let usage = &solved.report.budgets[0];
        assert!(usage.excess < 1e-8 && usage.charge < 1e-8, "{i} {usage:?}");
        assert!((usage.value - f.budgets[0].min.or(f.budgets[0].max).unwrap()).abs() < 1e-8);
        let plan =
            production_plan(snapshot.frame(), &solved.status, store, ports, &game, &opts).unwrap();
        assert_eq!(plan.external_items[0].0, "iron-plate");
        assert!((plan.external_items[0].1 - 4.8).abs() < 1e-9);
        assert!(
            plan.unverified_production
                .iter()
                .any(|s| s.contains("预算 1") && s.contains("超限")),
            "{i} {plan:?}"
        );
        if i == 0 {
            let bp = build_factory_blueprint(
                snapshot.frame(),
                &solved.status,
                store,
                ports,
                &game,
                &opts,
            )
            .unwrap();
            assert!(!bp.verification.passed && bp.verification.routing_passed());
            let note = decode_blueprint_string(&bp.blueprint_string)
                .unwrap()
                .description
                .unwrap();
            assert!(
                note.contains("预算 1")
                    && note.contains("外供")
                    && !note.contains("信标覆盖已调整"),
                "{note}"
            );
            assert_eq!(bp.plan.unverified_production, plan.unverified_production);
        }
    }
}

#[test]
fn exact_balances_and_unchanged_soft_excess_are_valid() {
    let (store, ports) = &*DATA;
    for (strict_source, strict_sink, target) in [
        (false, true, 0.),
        (true, true, 0.),
        (true, false, 0.),
        (true, true, -2.),
    ] {
        let mut f = gears();
        f.strict_source = strict_source;
        f.strict_sink = strict_sink;
        if target != 0. {
            f.targets.push(FlowTarget {
                id: TargetId(6),
                flow: plate(),
                amount: target,
            });
        }
        let billable = 4.8 + target;
        f.budgets = vec![
            floor(source(plate()), billable),
            Budget {
                metric: source(plate()),
                min: None,
                max: Some(billable - 0.8),
                penalty: Some(5.),
            },
        ];
        let (game, solved, snapshot) = solve(&f);
        assert!((solved.report.budgets[0].value - billable).abs() < 1e-9);
        assert!((solved.report.budgets[1].charge - 4.).abs() < 1e-8);
        let plan = production_plan(
            snapshot.frame(),
            &solved.status,
            store,
            ports,
            &game,
            &LayoutOptions::default(),
        )
        .unwrap();
        assert!((plan.external_items[0].1 - 4.8).abs() < 1e-9);
        assert!(plan.unverified_production.is_empty(), "{plan:?}");
    }
}

#[test]
fn local_production_does_not_count_as_import() {
    let (store, ports) = &*DATA;
    let mut f = gears();
    f.mechanics.push(MechanicEntry {
        id: MechanicId(6),
        enabled: true,
        mechanic: Mechanic::Recipe(RecipeMechanic {
            machine: id("electric-furnace"),
            recipe: id("iron-plate"),
            ..Default::default()
        }),
    });
    f.external_inputs.push(ExternalInput {
        id: ExternalInputId(7),
        flow: DualVar::Item(id("iron-ore")),
        penalty: 1.,
    });
    f.budgets = vec![
        floor(linear(vec![(Measure::NetOutput(plate()), 1.)]), 4.8),
        floor(source(plate()), 1.),
    ];
    let (game, solved, snapshot) = solve(&f);
    assert!((solved.report.budgets[1].value - 1.).abs() < 1e-9);
    let plan = production_plan(
        snapshot.frame(),
        &solved.status,
        store,
        ports,
        &game,
        &LayoutOptions::default(),
    )
    .unwrap();
    assert!(
        !plan
            .external_items
            .iter()
            .any(|(name, _)| name == "iron-plate")
    );
    assert!(
        plan.unverified_production
            .iter()
            .any(|s| s.contains("预算 2")),
        "{plan:?}"
    );
}

#[test]
fn off_site_water_is_an_inlet_but_only_the_remainder_is_a_supply_column() {
    let (store, ports) = &*DATA;
    let mut f = fixture("chemical-plant", "sulfur");
    f.strict_source = true;
    f.strict_sink = true;
    f.targets.push(FlowTarget {
        id: TargetId(3),
        flow: DualVar::Item(id("sulfur")),
        amount: 2.,
    });
    f.mechanics.push(MechanicEntry {
        id: MechanicId(4),
        enabled: true,
        mechanic: Mechanic::TileExtract(TileExtractMechanic {
            tile: "water".into(),
            machine: id("offshore-pump"),
        }),
    });
    let water = DualVar::Fluid {
        name: "water".into(),
        temperature: Temperature::from(15).point(),
    };
    f.external_inputs = vec![
        ExternalInput {
            id: ExternalInputId(5),
            flow: water.clone(),
            penalty: 1.,
        },
        ExternalInput {
            id: ExternalInputId(6),
            flow: DualVar::Electricity,
            penalty: 0.,
        },
        ExternalInput {
            id: ExternalInputId(7),
            flow: DualVar::Fluid {
                name: "petroleum-gas".into(),
                temperature: Temperature::from(25).point(),
            },
            penalty: 1.,
        },
    ];
    f.budgets.push(Budget {
        max: Some(10.),
        ..floor(source(water), 10.)
    });
    let (game, solved, snapshot) = solve(&f);
    assert!((solved.report.budgets[0].value - 10.).abs() < 1e-8);
    let plan = production_plan(
        snapshot.frame(),
        &solved.status,
        store,
        ports,
        &game,
        &LayoutOptions::default(),
    )
    .unwrap();
    assert!(
        plan.external_fluids
            .iter()
            .any(|(key, rate)| key == "water" && (rate - 30.).abs() < 1e-8)
    );
    assert!(
        plan.offsite
            .iter()
            .flat_map(|m| &m.ports)
            .any(|port| matches!(&port.flow, DualVar::Fluid { name, temperature } if name == "water" && *temperature == Temperature::from(15).point())
                && (port.rate - 20.).abs() < 1e-8)
    );
    assert!(plan.unverified_production.is_empty(), "{plan:?}");
}

#[test]
fn mixed_supply_and_equipment_limits_use_the_actual_margin() {
    let (store, ports) = &*DATA;
    for (max, expected) in [(0.5, 0.4), (0.7, 0.64)] {
        let mut f = accelerated_gears();
        f.budgets.push(Budget {
            metric: linear(vec![
                (Measure::Supply(plate()), 1.),
                (Measure::NetInput(plate()), -1.),
                (Measure::Machine(id("assembling-machine-2")), 1.),
            ]),
            min: None,
            max: Some(max),
            penalty: None,
        });
        let (game, solved, snapshot) = solve(&f);
        assert!((solved.report.budgets[0].value - 0.4).abs() < 1e-9);
        let bp = build_factory_blueprint(
            snapshot.frame(),
            &solved.status,
            store,
            ports,
            &game,
            &LayoutOptions::default(),
        )
        .unwrap();
        assert!(bp.verification.passed, "{:?}", bp.verification);
        let duty = bp
            .plan
            .branches
            .iter()
            .map(|b| b.exact_machines)
            .sum::<f64>();
        assert!((duty - expected).abs() < 1e-9);
    }
}

#[test]
fn small_final_limit_cannot_be_hidden_by_an_unrelated_large_initial_value() {
    let (store, _) = &*DATA;
    let machine = "assembling-machine-2";
    let (mut f, solved) = scenario(machine, &[("iron-gear-wheel", 1.)]);
    f.budgets.push(floor(
        linear(vec![
            (Measure::Machine(id(machine)), 12e9),
            (Measure::NetInput(plate()), -2e9),
        ]),
        1.,
    ));
    // An operating point at twice the speed still needs 3 plates/s.
    // Original 12e9 - 3*2e9 = 6e9, revised 6e9 - 3*2e9 = 0.
    let game = GameState::default();
    let loads = super::SolvedLoads::new(&f, &solved, metatorio_core::Context::new(store, &game));
    let change = super::EquipmentDelta {
        machine: id(machine),
        recipe: id("iron-gear-wheel"),
        amount: -0.5,
    };
    assert!(
        loads
            .check(&[change], |_| None)
            .unwrap_err()
            .contains("超限")
    );
}

#[test]
fn a_closed_power_balance_cannot_follow_a_material_only_substitution() {
    let (store, ports) = &*DATA;
    let mut f = accelerated_gears();
    f.strict_sink = true;
    f.external_inputs.pop();
    f.mechanics.push(MechanicEntry {
        id: MechanicId(6),
        enabled: true,
        mechanic: Mechanic::Solar(SolarMechanic {
            solar_panel: id("solar-panel"),
            accumulator: id("accumulator"),
        }),
    });
    f.budgets
        .push(floor(Indicator::Machine(id("solar-panel")), 16.));
    let (game, solved, snapshot) = solve(&f);
    assert!(solved.report.budgets[0].value > 16.);
    let mut one = f.clone();
    let Mechanic::Recipe(recipe) = &mut one.mechanics[0].mechanic else {
        unreachable!()
    };
    recipe.module_config.beacons[0].count = 1;
    recipe.module_config.beacons[0].modules[0].1 = 2;
    assert!(!matches!(solve(&one).1.status, SolveStatus::Solved { .. }));
    let opts = LayoutOptions::default();
    let bp = build_factory_blueprint(snapshot.frame(), &solved.status, store, ports, &game, &opts)
        .unwrap();
    assert!(bp.verification.passed, "{:?}", bp.verification);
    assert!(bp.layout_report.beacon_adjustments.is_empty());
    assert!(!bp.covers_all_activities());
    assert_eq!(bp.boundary.offsite, [MechanicId(6)]);
    let electricity = bp
        .boundary
        .flows
        .iter()
        .find(|p| p.flow == DualVar::Electricity)
        .unwrap();
    assert!(electricity.input > 0.);
    assert!((electricity.input - electricity.offsite).abs() < 1e-6);
    assert_eq!(bp.plan.offsite[0].devices[1].entity, id("accumulator"));
    assert!(bp.blueprint.description.as_ref().unwrap().contains("场外"));
    // With an open sink and unbounded external power the smaller layout is
    // allowed. Closing the sink must keep checking the on-site generator,
    // even if a grid connection can still cover a shortfall.
    let mut grid = f.clone();
    grid.external_inputs.push(ExternalInput {
        id: ExternalInputId(7),
        flow: DualVar::Electricity,
        penalty: 0.,
    });
    grid.strict_sink = false;
    let (game, open, open_snapshot) = solve(&grid);
    let compact = build_factory_blueprint(
        open_snapshot.frame(),
        &open.status,
        store,
        ports,
        &game,
        &opts,
    )
    .unwrap();
    assert!(compact.verification.passed && !compact.layout_report.beacon_adjustments.is_empty());
    let (width, height) = compact.layout_report.dimensions();
    let mut site = LayoutOptions::default();
    site.search.max_width = Some(width);
    site.search.max_height = Some(height);
    grid.strict_sink = true;
    let (_, closed, closed_snapshot) = solve(&grid);
    let mut relaxed = f.clone();
    relaxed.strict_source = false;
    let (_, relaxed_result, relaxed_snapshot) = solve(&relaxed);
    for (doc, result) in [
        (snapshot.frame(), &solved),
        (closed_snapshot.frame(), &closed),
        (relaxed_snapshot.frame(), &relaxed_result),
    ] {
        let partial =
            build_factory_blueprint(doc, &result.status, store, ports, &game, &site).unwrap();
        assert!(partial.verification.routing_passed() && !partial.verification.passed);
        assert!(
            partial
                .verification
                .unverified
                .iter()
                .any(|s| s.contains("电力平衡"))
        );
    }
}
