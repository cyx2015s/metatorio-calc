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
    for fusion in [false, true] {
        // 1/s steam at 120°C, 15°C ambient for the conventional turbine.
        let dump = turbine(fusion);
        let want = if fusion { 120. } else { 105. };
        let project = signed_project(fluid("steam", 120), 1., (DualVar::Electricity, want));
        let expected = unit(fusion, 120);
        check_column(&dump, project, expected, 1.);
    }
}

#[test]
fn low_level_pricing_sees_the_same_expression_without_a_document() {
    use metatorio_core::{
        AccessibilityOptions, Context, GameState, compute_accessibility, expand::expand,
    };
    use metatorio_production::{BalanceModel, TargetSpec};
    use metatorio_runtime::{auto_plan::EnumerateOptions, column_gen::solve_autoplan_column_gen};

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
            BalanceModel::new_simple([(DualVar::Electricity, 105.)].into_iter().collect(), flows)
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

fn open_engine(burns: bool) -> Value {
    let mut d = turbine(false);
    d["fluid"]["steam"]["fuel_value"] = json!("105J");
    let g = &mut d["generator"]["engine"];
    g["fluid_box"] = json!({});
    g["max_power_output"] = json!("1kW");
    g["burns_fluid"] = json!(burns);
    g["destroy_non_fuel_fluid"] = json!(false);
    d
}

#[test]
fn an_unfiltered_inlet_uses_the_local_carrier_with_one_interval_per_fuel() {
    for burns in [true, false] {
        let mut dump = open_engine(burns);
        dump["generator"]["engine"]["minimum_input_temperature"] = json!(110.5);
        let project = energy_project(fluid("steam", 120), &[(DualVar::Electricity, 105.)]);
        let expected = Mechanic::Generator(GeneratorMechanic {
            generator: "engine".into(),
            fluid: "steam".into(),
            temperature: (!burns).then_some(120),
        });
        check_column(&dump, project, expected, 1.);
    }
}

#[test]
fn unfiltered_limits_are_diagnosed_without_bypassing_the_filter_or_fuel_value() {
    let mut dump = open_engine(true);
    dump["fluid"]["oil"] =
        json!({"default_temperature":15,"max_temperature":150,"fuel_value":"200J"});
    let candidates = |d: &Value| {
        let rt = make_runtime(d, fluid("steam", 15), &[]);
        factory_candidates(&rt.solve_snapshot_inputs(P, F).unwrap())
            .unwrap()
            .into_iter()
            .filter_map(|m| {
                if let Mechanic::Generator(g) = m {
                    Some((g.fluid, g.temperature))
                } else {
                    None
                }
            })
            .collect::<std::collections::BTreeSet<_>>()
    };
    assert_eq!(
        candidates(&dump),
        [("steam".to_owned(), None), ("oil".to_owned(), None)].into()
    );
    dump["generator"]["engine"]["fluid_box"]["filter"] = json!("steam");
    assert_eq!(candidates(&dump), [("steam".to_owned(), None)].into());
    dump["generator"]["engine"]["fluid_box"] = json!({});
    dump["generator"]["engine"]["minimum_input_temperature"] = json!(15.25);
    dump["generator"]["engine"]["maximum_input_temperature"] = json!(15.75);
    assert!(candidates(&dump).is_empty());
    let notes = |d: &Value| {
        let rt = make_runtime(d, fluid("steam", 15), &[(fluid("steam", 15), 1.)]);
        rt.analysis_snapshot(P, AnalysisScope::Factory(F))
            .unwrap()
            .candidate_recipe_prices(|_, _| {})
            .unwrap()
            .page(0, 1, None)
            .unwrap()
            .planning_notices
    };
    let warnings = notes(&dump);
    assert_eq!(warnings.len(), 2, "{warnings:?}");
    for fluid in ["steam", "oil"] {
        assert!(
            warnings
                .iter()
                .any(|n| n.contains("engine") && n.contains(fluid) && n.contains("整数温度"))
        );
    }
    // A filter-less device needs an explicit rating. Do not invent a different
    // rating per possible fluid for a damaged prototype.
    dump["generator"]["engine"]
        .as_object_mut()
        .unwrap()
        .remove("max_power_output");
    assert!(candidates(&dump).is_empty());
    assert!(
        notes(&dump)
            .iter()
            .any(|n| n.contains("engine") && n.contains("max_power_output"))
    );
}

#[test]
fn only_generators_that_destroy_inert_fluid_offer_a_disposal_column() {
    for burns in [false, true] {
        let mut d = open_engine(burns);
        for destroy in [true, false] {
            d["generator"]["engine"]["destroy_non_fuel_fluid"] = json!(destroy);
            let rt = make_runtime(&d, fluid("used", 15), &[]);
            let candidates = factory_candidates(&rt.solve_snapshot_inputs(P, F).unwrap()).unwrap();
            let sink = Mechanic::Generator(GeneratorMechanic {
                generator: "engine".into(),
                fluid: "used".into(),
                temperature: (!burns).then_some(15),
            });
            assert_eq!(
                candidates.iter().filter(|c| **c == sink).count(),
                usize::from(destroy),
                "{burns} {destroy}"
            );
        }
    }
}

#[test]
fn only_retained_local_outlets_can_supply_a_turbine_at_a_non_catalog_grade() {
    use metatorio_core::BoilerMechanic;
    let mut d = turbine(false);
    d["generator"]["engine"]["destroy_non_fuel_fluid"] = json!(false);
    d["boiler"]["heater"] = json!({
        "mode":"heat-fluid-inside","energy_consumption":"105W",
        "fluid_box":{"filter":"steam"},"energy_source":{"type":"void"},
        "collision_box":[[0,0],[1,1]]
    });
    // The user's 120°C outlet isn't in the dump (15 and 500) or balances.
    // A 500°C engine would consume only 105/485 units of the required 1/s.
    let mut p = signed_project(fluid("steam", 15), 1., (DualVar::Electricity, 105.));
    p.planning.preserve_existing_mechanics = true;
    p.factories[0].strict_sink = true;
    p.universes[0].strict_sink = true;
    let heater = Mechanic::Boiler(BoilerMechanic {
        boiler: "heater".into(),
        fluid: "steam".into(),
        temperature: Some(15),
        output_temperature: Some(120),
        ..Default::default()
    });
    p.factories[0].mechanics.push(MechanicEntry {
        id: MechanicId(70),
        mechanic: heater.clone(),
        ..Default::default()
    });
    p.universes[0].mechanics.push(UniverseMechanicEntry {
        id: MechanicId(71),
        mechanic: LocatedMechanic::Local(LocalLocatedMechanic {
            location: Location::planet("nauvis"),
            mechanic: heater,
        }),
        ..Default::default()
    });
    let turbine = unit(false, 120);
    for (preserve, enabled) in [(true, false), (false, true)] {
        let mut draft = p.clone();
        draft.planning.preserve_existing_mechanics = preserve;
        draft.factories[0].mechanics[0].enabled = enabled;
        let rt = install(&d, draft);
        assert!(
            !factory_candidates(&rt.solve_snapshot_inputs(P, F).unwrap())
                .unwrap()
                .contains(&turbine)
        );
    }
    check_column(&d, p, turbine, 2.);
}
