use super::*;
use metatorio_core::{FusionGeneratorMechanic, GeneratorMechanic, LocalLocatedMechanic};

fn turbine(fusion: bool) -> Value {
    let mut d = json!({
        "planet": {"nauvis":{}}, "quality":{"normal":{"level":0}},
        "fluid":{
            "steam":{"default_temperature":15,"max_temperature":500,"heat_capacity":"1J"},
            "used":{"default_temperature":15,"max_temperature":100,"heat_capacity":"1J"}
        }
    });
    if fusion {
        d["fusion-generator"] = json!({"engine": {
            "input_fluid_box":{"filter":"steam"},"output_fluid_box":{"filter":"used"},
            "max_fluid_usage":1./60., "effectivity":1,
            "energy_source":{"type":"electric","output_flow_limit":"1kW"},
            "collision_box":[[0,0],[1,1]]
        }});
    } else {
        d["generator"] = json!({"engine": {
            "fluid_box":{"filter":"steam"}, "fluid_usage_per_tick":1./60.,
            "maximum_temperature":500, "effectivity":1,
            "energy_source":{"type":"electric","usage_priority":"secondary-output"},
            "collision_box":[[0,0],[1,1]]
        }});
    }
    d
}

fn unit(fusion: bool, t: i32) -> Mechanic {
    if fusion {
        Mechanic::FusionGenerator(FusionGeneratorMechanic {
            generator: "engine".into(),
            temperature: Some(t),
        })
    } else {
        Mechanic::Generator(GeneratorMechanic {
            generator: "engine".into(),
            fluid: "steam".into(),
            temperature: Some(t),
        })
    }
}

#[test]
fn thermal_generators_can_use_a_local_grade_absent_from_the_dump() {
    for fusion in [false, true] {
        let d = turbine(fusion);
        // 1/s at 1 J/K, using a 15°C reference for the regular turbine only.
        let want = if fusion { 120. } else { 105. };
        let p = energy_project(fluid("steam", 120), &[(DualVar::Electricity, want)]);
        let mut manual = p.clone();
        let expected = unit(fusion, 120);
        manual.factories[0].mechanics.push(MechanicEntry {
            id: MechanicId(62),
            enabled: true,
            mechanic: expected.clone(),
        });
        manual.universes[0].mechanics.push(UniverseMechanicEntry {
            id: MechanicId(68),
            enabled: true,
            mechanic: LocatedMechanic::Local(LocalLocatedMechanic {
                location: Location::planet("nauvis"),
                mechanic: expected.clone(),
            }),
        });
        let mut rt = install(&d, manual);
        let SolveStatus::Solved { cost, .. } = rt.solve_factory(P, F).unwrap().status else {
            panic!()
        };
        close(cost, 1.);
        let UniverseSolveStatus::Solved { cost, .. } = rt.solve_universe(P, U).unwrap().status
        else {
            panic!()
        };
        close(cost, 1.);

        let mut rt = install(&d, p);
        let candidates = factory_candidates(&rt.solve_snapshot_inputs(P, F).unwrap()).unwrap();
        assert_eq!(candidates.iter().filter(|m| **m == expected).count(), 1);
        let SolveStatus::Solved { cost, .. } = rt.auto_plan(P, F).unwrap().status else {
            panic!()
        };
        close(cost, 1.);
        let UniverseSolveStatus::Solved { cost, .. } = rt.auto_plan_universe(P, U).unwrap().status
        else {
            panic!()
        };
        close(cost, 1.);
        for scope in [factory_scope(&rt), universe_scope(&rt)] {
            assert_eq!(scope.row(0).local(), Some(expected.components()));
        }
    }
}

#[test]
fn supplied_grades_neither_duplicate_catalog_points_nor_bypass_inlet_limits() {
    for fusion in [false, true] {
        let mut d = turbine(fusion);
        let kind = if fusion {
            "fusion-generator"
        } else {
            "generator"
        };
        d[kind]["engine"]["minimum_input_temperature"] = json!(120.1);
        d[kind]["engine"]["maximum_input_temperature"] = json!(300);
        for (temp, expected) in [(120, 0), (300, 1), (301, 0)] {
            let rt = make_runtime(&d, fluid("steam", temp), &[]);
            let candidates = factory_candidates(&rt.solve_snapshot_inputs(P, F).unwrap()).unwrap();
            assert_eq!(
                candidates
                    .iter()
                    .filter(|m| **m == unit(fusion, temp))
                    .count(),
                expected
            );
        }
    }
}

#[test]
fn signed_fluid_balances_can_feed_turbines_without_a_purchase_row() {
    use metatorio_runtime::auto_plan::{with_default_planner, with_full_enumeration};
    for fusion in [false, true] {
        // 1/s steam at 120°C, 15°C ambient for the conventional turbine.
        let dump = turbine(fusion);
        let want = if fusion { 120. } else { 105. };
        let project = signed_project(fluid("steam", 120), 1., (DualVar::Electricity, want));
        let expected = unit(fusion, 120);
        let mut manual = project.clone();
        manual.factories[0].mechanics.push(MechanicEntry {
            id: MechanicId(63),
            mechanic: expected.clone(),
            ..Default::default()
        });
        manual.universes[0].mechanics.push(UniverseMechanicEntry {
            id: MechanicId(69),
            mechanic: LocatedMechanic::Local(LocalLocatedMechanic {
                location: Location::planet("nauvis"),
                mechanic: expected.clone(),
            }),
            ..Default::default()
        });
        let mut rt = install(&dump, manual);
        expect_unit_cost(
            rt.solve_factory(P, F).unwrap().status,
            rt.solve_universe(P, U).unwrap().status,
        );
        let run = || {
            let mut rt = install(&dump, project.clone());
            let candidates = factory_candidates(&rt.solve_snapshot_inputs(P, F).unwrap()).unwrap();
            assert_eq!(candidates.iter().filter(|m| **m == expected).count(), 1);
            expect_unit_cost(
                rt.auto_plan(P, F).unwrap().status,
                rt.auto_plan_universe(P, U).unwrap().status,
            );
            expect_unit_cost(
                rt.solve_factory(P, F).unwrap().status,
                rt.solve_universe(P, U).unwrap().status,
            );
            for scope in [factory_scope(&rt), universe_scope(&rt)] {
                assert!(
                    scope
                        .rows()
                        .any(|m| m.local() == Some(expected.components()))
                );
            }
        };
        with_default_planner(run);
        with_full_enumeration(run);
    }
}

#[test]
fn low_level_pricing_sees_the_same_expression_without_a_document() {
    use metatorio_core::{
        AccessibilityOptions, Context, GameState, compute_accessibility, expand::expand,
    };
    use metatorio_runtime::{auto_plan::EnumerateOptions, column_gen::solve_autoplan_column_gen};
    use metatorio_solver::{SolverData, TargetSpec};

    let store = PrototypeStore::load(&turbine(false)).unwrap();
    let game = GameState::default();
    let ctx = Context::new(&store, &game);
    let access = compute_accessibility(
        &store,
        &AccessibilityOptions {
            all_accessible: true,
            ..Default::default()
        },
    );
    let options = EnumerateOptions {
        alternative_count: 1,
        machine_preferences: vec![],
        enumerate_modules: vec![],
        enumerate_beacons: vec![],
        quality_limit: 0,
        major_quality: 0,
        planet: Some("nauvis".into()),
        surface: None,
        ignore_surface_conditions: false,
        heat_temperatures: vec![],
        accessibility: Some(access.clone()),
    };
    let make = |rows: &[Mechanic]| {
        let indexed = rows
            .iter()
            .enumerate()
            .map(|(i, m)| (MechanicId(i as u64), m));
        let flows = expand(indexed, &ctx)
            .variables
            .into_iter()
            .map(|v| (ExpandedVarId::Mechanic(v.config), (v.flow, v.cost)))
            .collect();
        let mut lp =
            SolverData::new_simple([(DualVar::Electricity, 105.)].into_iter().collect(), flows)
                .with_strict_source(true)
                .with_solver(LpSolver::Highs);
        lp.target.push(TargetSpec {
            constant: 2.,
            coefficients: [(fluid("steam", 120), -2.)].into_iter().collect(),
        });
        lp
    };
    let (selected, cost, _) = solve_autoplan_column_gen(
        &store,
        &ctx,
        &options,
        &Default::default(),
        &access,
        make,
        &[],
        |_, _| {},
    )
    .unwrap();
    close(cost, 1.);
    assert!(selected.contains(&unit(false, 120)));
}
