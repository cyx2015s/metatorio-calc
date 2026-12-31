use super::*;
use metatorio_core::{FusionGeneratorMechanic, GeneratorMechanic};
use metatorio_runtime::ProductionEntry;
use metatorio_runtime::TargetExpression;
use metatorio_runtime::TargetTerm;
use metatorio_runtime::analysis::PlanColumn;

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

fn unit(fusion: bool, t: i32) -> LocalActivity {
    if fusion {
        LocalActivity::fusion_generator(FusionGeneratorMechanic {
            generator: "engine".into(),
            temperature: Some(t.into()),
        })
    } else {
        LocalActivity::generator(GeneratorMechanic {
            generator: "engine".into(),
            fluid: "steam".into(),
            temperature: Some(t.into()),
        })
    }
}

#[test]
fn thermal_generators_can_use_a_local_grade_absent_from_the_dump() {
    for fusion in [false, true] {
        let d = turbine(fusion);
        // 1/s at 1 J/K, using a 15°C reference for the regular turbine only.
        let want = if fusion { 120. } else { 105. };
        let p = energy_project(fluid("steam", 120), &[(DualVar::electricity(), want)]);
        let mut manual = p.clone();
        let expected = unit(fusion, 120);
        let (factory, universe) = crate::planner::paired(&mut manual);
        factory.mechanics.push(ProductionEntry {
            id: MechanicId(62),
            enabled: true,
            mechanic: expected.clone().into(),
        });
        universe.mechanics.push(ProductionEntry {
            id: MechanicId(68),
            enabled: true,
            mechanic: PlanColumn::placed(expected.clone(), Some(Location::planet("nauvis"))),
        });
        let rt = install(&d, manual);
        let SolveStatus::Solved { cost, .. } = rt.solve(P, F).unwrap().status else {
            panic!()
        };
        close(cost, 1.);
        let SolveStatus::Solved { cost, .. } = rt.solve(P, U).unwrap().status else {
            panic!()
        };
        close(cost, 1.);

        let mut rt = install(&d, p);
        let candidates = factory_candidates(&rt.solve_snapshot_inputs(P, F).unwrap()).unwrap();
        assert_eq!(
            candidates
                .iter()
                .filter(|m| m.activity() == Some(&expected))
                .count(),
            1
        );
        let SolveStatus::Solved { cost, .. } = rt.auto_plan(P, F).unwrap().status else {
            panic!()
        };
        close(cost, 1.);
        let SolveStatus::Solved { cost, .. } = rt.auto_plan(P, U).unwrap().status else {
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
                    .filter(|m| m.activity() == Some(&unit(fusion, temp)))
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
        let project = signed_project(fluid("steam", 120), 1., (DualVar::electricity(), want));
        let expected = unit(fusion, 120);
        check_column(&dump, project, expected, 1.);
    }
}

#[test]
fn explicit_pricing_sees_the_same_signed_expression_in_both_scopes() {
    use metatorio_runtime::column_gen::solve_autoplan_column_gen;

    let key = fluid("steam", 120);
    let mut p = signed_project(key.clone(), 1., (DualVar::electricity(), 105.));
    // As in the located case, the expression is the only mention of 120°C.
    let f = p.factories_mut().next().unwrap();
    f.targets.retain(|t| t.flow.flow != key);
    f.target_expressions.push(TargetExpression {
        id: TargetExpressionId(15),
        constant: 2.,
        terms: vec![TargetTerm {
            id: TargetTermId(16),
            flow: key.into(),
            coefficient: -2.,
        }],
    });
    let rt = install(&turbine(false), p);
    let factory = rt.solve_snapshot_inputs(P, F).unwrap();
    let universe = rt.solve_snapshot_inputs(P, U).unwrap();
    assert!(factory.frame().external_inputs.is_empty());
    assert!(universe.frame().external_inputs.is_empty());
    let (selected, cost, _) = solve_autoplan_column_gen(&factory, |_, _| {}).unwrap();
    close(cost, 1.);
    assert!(
        selected
            .iter()
            .filter_map(|m| m.activity())
            .any(|m| m == &unit(false, 120))
    );
    let (selected, cost, _) = solve_autoplan_column_gen(&universe, |_, _| {}).unwrap();
    close(cost, 1.);
    assert!(selected.contains(&PlanColumn::placed(
        unit(false, 120),
        Some(Location::planet("nauvis"))
    )));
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
        let project = energy_project(fluid("steam", 120), &[(DualVar::electricity(), 105.)]);
        let expected = LocalActivity::generator(GeneratorMechanic {
            generator: "engine".into(),
            fluid: "steam".into(),
            temperature: (!burns).then_some(120.into()),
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
            .filter(|m| m.local().unwrap().kind == MechanicKind::Generator)
            .map(|m| {
                let g = m.local().unwrap();
                (g.fluid.unwrap().clone(), *g.input.unwrap())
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
    assert_eq!(
        candidates(&dump),
        [("steam".to_owned(), None), ("oil".to_owned(), None)].into()
    );
    let notes = |d: &Value| {
        let rt = make_runtime(d, fluid("steam", 15), &[(fluid("steam", 15), 1.)]);
        rt.analysis_snapshot(P, F)
            .unwrap()
            .candidate_recipe_prices(|_, _| {})
            .unwrap()
            .page(0, 1, None)
            .unwrap()
            .planning_notices
    };
    assert!(!notes(&dump).iter().any(|n| n.contains("engine")));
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
            let sink = LocalActivity::generator(GeneratorMechanic {
                generator: "engine".into(),
                fluid: "used".into(),
                temperature: (!burns).then_some(15.into()),
            });
            assert_eq!(
                candidates
                    .iter()
                    .filter(|c| c.activity() == Some(&sink))
                    .count(),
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
    let mut p = signed_project(fluid("steam", 15), 1., (DualVar::electricity(), 105.));
    p.planning.preserve_existing_mechanics = true;
    let (local, universe) = crate::planner::paired(&mut p);
    local.strict_sink = true;
    universe.strict_sink = true;
    let heater = LocalActivity::boiler(BoilerMechanic {
        boiler: "heater".into(),
        fluid: "steam".into(),
        temperature: Some(15.into()),
        output_temperature: Some(120.into()),
        ..Default::default()
    });
    local.mechanics.push(ProductionEntry {
        id: MechanicId(70),
        mechanic: heater.clone().into(),
        ..Default::default()
    });
    universe.mechanics.push(ProductionEntry {
        id: MechanicId(71),
        mechanic: PlanColumn::placed(heater, Some(Location::planet("nauvis"))),
        ..Default::default()
    });
    let turbine = unit(false, 120);
    for (preserve, enabled) in [(true, false), (false, true)] {
        let mut draft = p.clone();
        draft.planning.preserve_existing_mechanics = preserve;
        draft.factories_mut().next().unwrap().mechanics[0].enabled = enabled;
        let rt = install(&d, draft);
        assert!(
            !factory_candidates(&rt.solve_snapshot_inputs(P, F).unwrap())
                .unwrap()
                .iter()
                .filter_map(|m| m.activity())
                .any(|m| m == &turbine)
        );
    }
    check_column(&d, p, turbine, 2.);
}
