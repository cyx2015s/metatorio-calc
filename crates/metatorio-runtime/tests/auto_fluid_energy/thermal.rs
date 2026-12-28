use super::*;

#[test]
fn recipe_quotes_keep_the_same_boiler_grades_as_full_candidates() {
    use metatorio_core::{Context, GameState};
    use metatorio_runtime::auto_plan::{EnumerateOptions, enumerate_with_coverage};
    let mut d = data();
    d["assembling-machine"]["plant"]["energy_source"] = json!({
        "type":"fluid","fluid_box":{"filter":"steam"},"scale_fluid_usage":true
    });
    d["fluid"]["water"] = json!({"default_temperature":15,"heat_capacity":"1J"});
    d["boiler"]["boil"] = json!({
        "mode":"output-to-separate-pipe","target_temperature":165,
        "fluid_box":{"filter":"water"},"output_fluid_box":{"filter":"steam"},
        "energy_consumption":"600W","energy_source":{"type":"void"}
    });
    let store = PrototypeStore::load(&d).unwrap();
    let game = GameState::default();
    let ctx = Context::new(&store, &game);
    let options = EnumerateOptions {
        alternative_count: Some(1),
        machine_preferences: vec![],
        enumerate_modules: vec![],
        enumerate_beacons: vec![],
        quality_limit: 0,
        major_quality: 0,
        planet: Some("nauvis".into()),
        surface: None,
        ignore_surface_conditions: false,
        heat_temperatures: vec![],
        accessibility: None,
    };
    for quote in [false, true] {
        let all = enumerate_with_coverage(&store, &ctx, &options, None, quote);
        let points: Vec<_> = all
            .mechanics
            .iter()
            .filter_map(|m| match m {
                Mechanic::Recipe(r) => match &r.fuel {
                    Some(Fuel::Fluid { temperature, .. }) => *temperature,
                    _ => None,
                },
                _ => None,
            })
            .collect();
        assert_eq!(
            points,
            [165, 500].map(metatorio_core::Temperature::from),
            "quote={quote}"
        );
        if quote {
            assert!(
                all.mechanics
                    .iter()
                    .all(|m| matches!(m, Mechanic::Recipe(_)))
            );
        }
    }
}

#[test]
fn local_supply_can_be_the_only_usable_thermal_grade() {
    let mut d = data();
    d["assembling-machine"]["plant"]["energy_source"] = json!({
        "type":"fluid","fluid_box":{"filter":"steam"},"burns_fluid":false,
        "fluid_usage_per_tick":0.1,"scale_fluid_usage":true
    });
    let mut rt = make_runtime(&d, fluid("steam", 165), &[(product(), 1.)]);
    check_both(
        &mut rt,
        Fuel::Fluid {
            fluid: "steam".into(),
            temperature: Some(165.into()),
        },
        1.,
    );
}

#[test]
fn a_local_supply_can_also_feed_a_standalone_heat_converter() {
    let mut rt = make_runtime(
        &data(),
        fluid("steam", 165),
        &[(
            DualVar::FluidHeat {
                filter: "steam".into(),
            },
            150.,
        )],
    );
    let candidates = factory_candidates(&rt.solve_snapshot_inputs(P, F).unwrap()).unwrap();
    assert!(candidates.iter().any(
        |m| matches!(m,Mechanic::FluidHeat(h) if h.fluid=="steam"&&h.temperature==Some(165.into()))
    ));
    assert!(matches!(
        rt.auto_plan(P, F).unwrap().status,
        SolveStatus::Solved { .. }
    ));
    assert!(matches!(
        rt.auto_plan_universe(P, U).unwrap().status,
        UniverseSolveStatus::Solved { .. }
    ));
}

fn hot_output() -> Value {
    let mut d = data();
    d["recipe"]["heat"] = json!({"category":"warm","enabled":true,"energy_required":1,
        "ingredients":[],"results":[{"type":"fluid","name":"steam","temperature":165,"amount":1}]});
    d["assembling-machine"]["warmer"] = json!({
        "crafting_speed":1,"crafting_categories":["warm"],"collision_box":[[0,0],[1,1]],
        "fluid_boxes":[{"production_type":"output"}],"energy_source":{"type":"void"}
    });
    d
}

#[test]
fn local_recipe_can_supply_both_heat_extraction_and_an_explicit_inlet() {
    for standalone in [true, false] {
        let mut d = hot_output();
        let target = if standalone {
            (
                DualVar::FluidHeat {
                    filter: "steam".into(),
                },
                150.,
            )
        } else {
            d["assembling-machine"]["plant"]["energy_source"] = json!({
                "type":"fluid","fluid_box":{"filter":"steam"},"burns_fluid":false,
                "scale_fluid_usage":true,"minimum_input_temperature":120,"maximum_input_temperature":300,
            });
            (product(), 1.)
        };
        let mut rt = make_runtime(&d, fluid("oil", 15), &[target]);
        // One warmer supplies 150 W, four supply 600 W for one additional plant.
        let expected = if standalone { 1. } else { 5. };
        let SolveStatus::Solved { cost, .. } = rt.auto_plan(P, F).unwrap().status else {
            panic!()
        };
        close(cost, expected);
        let UniverseSolveStatus::Solved { cost, .. } = rt.auto_plan_universe(P, U).unwrap().status
        else {
            panic!()
        };
        close(cost, expected);
    }
}

#[test]
fn a_productivity_module_can_be_the_only_source_of_a_thermal_grade() {
    let mut d = hot_output();
    d["assembling-machine"]["warmer"]["module_slots"] = json!(1);
    d["assembling-machine"]["warmer"]["allowed_effects"] = json!(["productivity"]);
    d["assembling-machine"]["warmer"]["fluid_boxes"] =
        json!([{"production_type":"input"},{"production_type":"output"}]);
    d["recipe"]["heat"]["allow_productivity"] = json!(true);
    d["recipe"]["heat"]["maximum_productivity"] = json!(1.);
    d["recipe"]["heat"]["ingredients"] =
        json!([{"type":"fluid","name":"steam","temperature":165,"amount":1}]);
    d["module"]["boost"] =
        json!({"category":"a","tier":1,"stack_size":10,"effect":{"productivity":0.5}});
    let mut p = energy_project(
        fluid("oil", 15),
        &[(
            DualVar::FluidHeat {
                filter: "steam".into(),
            },
            150.,
        )],
    );
    p.planning.enumerate_modules = vec![IdWithQuality::new("boost", "normal")];
    let mut rt = install(&d, p);
    // The seed returns exactly what it consumed. Only a loaded machine has
    // positive net output. 2 * 0.5 unit/s * 150 J/unit = 150 W.
    let SolveStatus::Solved { cost, .. } = rt.auto_plan(P, F).unwrap().status else {
        panic!()
    };
    close(cost, 2.);
    let UniverseSolveStatus::Solved { cost, .. } = rt.auto_plan_universe(P, U).unwrap().status
    else {
        panic!()
    };
    close(cost, 2.);
}

fn disable_first(rt: &mut Runtime, rows: Vec<Mechanic>) -> Vec<MechanicId> {
    // Seed both copies before enabling preservation. In append mode
    // equal requests deliberately collapse to one new configuration.
    let count = rows.len();
    let ids = rt
        .solve_snapshot_inputs(P, F)
        .unwrap()
        .publish(rt, rows)
        .unwrap()
        .created
        .mechanics;
    assert_eq!(ids.len(), count);
    preserve_existing(rt);
    rt.dispatch(AppMessage::edit(
        P,
        F,
        ScopeAction::MechanicList(MechanicListAction::SetEnabled {
            mechanic: ids[0],
            enabled: false,
        }),
    ))
    .unwrap();
    ids
}

#[test]
fn newly_available_thermal_inlet_can_make_another_usable_spent_grade() {
    let mut d = hot_output();
    d["fluid"]["used"]["heat_capacity"] = json!("1J");
    d["assembling-machine"]["plant"]["energy_source"] = json!({
        "type":"fluid","fluid_box":{"filter":"steam"},"maximum_input_temperature":300,
        "scale_fluid_usage":true,"output_fluid_box":{"filter":"used"},
        "spent_fluid":{"name":"used","temperature":75,"amount":0.25}
    });
    d["item"]["dry"] = json!({"stack_size":10});
    d["recipe"]["dry"] = json!({"category":"dry","enabled":true,"energy_required":1,
        "ingredients":[],"results":[{"type":"item","name":"dry","amount":1}]});
    d["assembling-machine"]["dryer"] = json!({
        "crafting_speed":1,"crafting_categories":["dry"],"collision_box":[[0,0],[1,1]],
        "energy_usage":"50W","energy_source":{"type":"fluid","fluid_box":{"filter":"used"},"scale_fluid_usage":true}
    });
    let mut rt = make_runtime(
        &d,
        fluid("oil", 15),
        &[(DualVar::Item(IdWithQuality::new("dry", "normal")), 1.)],
    );
    let candidate = factory_candidates(&rt.solve_snapshot_inputs(P, F).unwrap())
        .unwrap()
        .into_iter()
        .find(|m| {
            matches!(
                m.references().fuel,
                Some(Fuel::Fluid {
                    temperature:Some(grade),
                    ..
                }) if grade.degrees()==300.
            )
        })
        .unwrap();
    disable_first(&mut rt, vec![candidate]);
    // Only the 165-degree plant emits usable spent fluid now. Four warmers,
    // one plant (4 steam/s -> 1 spent/s), one dryer (1 spent/s -> 50 W).
    let SolveStatus::Solved { cost, .. } = rt.auto_plan(P, F).unwrap().status else {
        panic!()
    };
    close(cost, 6.);
}

#[test]
fn a_budget_alone_can_require_an_intermediate_temperature() {
    use metatorio_runtime::analysis::{Budget, Indicator, LinearIndicator, LinearTerm, Measure};
    let mut p = energy_project(fluid("oil", 15), &[(product(), 1.)]);
    let budget = |location| Budget {
        metric: Indicator::Linear(Box::new(LinearIndicator {
            version: 1,
            id: "test:heat-output".into(),
            label: "Extracted heat".into(),
            unit: "W".into(),
            assumptions: vec![],
            terms: vec![LinearTerm {
                location,
                measure: Measure::NetOutput(DualVar::FluidHeat {
                    filter: "steam".into(),
                }),
                factor: 1e6,
            }],
        })),
        min: Some(150.),
        max: None,
        penalty: None,
    };
    p.factories[0].budgets.push(budget(None));
    p.universes[0]
        .budgets
        .push(budget(Some(Location::planet("nauvis"))));
    let mut rt = install(&hot_output(), p);
    let SolveStatus::Solved { cost, .. } = rt.auto_plan(P, F).unwrap().status else {
        panic!()
    };
    close(cost, 11.);
    let UniverseSolveStatus::Solved { cost, .. } = rt.auto_plan_universe(P, U).unwrap().status
    else {
        panic!()
    };
    close(cost, 11.);
}

#[test]
fn disabled_hot_output_is_not_a_local_temperature_witness() {
    let mut p = energy_project(
        fluid("steam", 500),
        &[
            (
                DualVar::Fluid {
                    name: "steam".into(),
                    temperature: [120, 200].map(Into::into),
                },
                1.,
            ),
            (
                DualVar::FluidHeat {
                    filter: "steam".into(),
                },
                335.,
            ),
        ],
    );
    // With free unlimited supply a second purchase could be turned
    // into heat in a standalone converter. Fix total steam at one.
    let f = &mut p.factories[0];
    f.strict_sink = true;
    f.targets.push(FlowTarget {
        id: TargetId(41),
        flow: f.external_inputs.pop().unwrap().flow,
        amount: -1.,
    });
    let mut rt = install(&hot_output(), p);
    let candidate = factory_candidates(&rt.solve_snapshot_inputs(P, F).unwrap())
        .unwrap()
        .into_iter()
        .find(|m| matches!(m,Mechanic::Recipe(r) if r.recipe.id=="heat"))
        .unwrap();
    disable_first(&mut rt, vec![candidate]);
    let candidates = factory_candidates(&rt.solve_snapshot_inputs(P, F).unwrap()).unwrap();
    assert!(!candidates.iter().any(
        |m| matches!(m,Mechanic::FluidHeat(h) if h.fluid=="steam"&&h.temperature==Some(165.into()))
    ));
    // The declared [120,200] receiver and hot external supply already
    // span the requested heat. The disabled recipe never runs.
    let result = rt.auto_plan(P, F).unwrap();
    let SolveStatus::Solved { cost, .. } = result.status else {
        panic!("{result:?}")
    };
    close(cost, 0.);
    assert_eq!(result.report.conversion_witnesses, None);
    assert!(factory_scope(&rt).rows().all(|r| !r.enabled));
    close(
        result
            .report
            .transfers
            .iter()
            .map(|row| row.released_heat_watts)
            .sum::<f64>(),
        335.,
    );
}

#[test]
fn a_disabled_duplicate_does_not_hide_the_enabled_rows_steam_grade() {
    let target = DualVar::FluidHeat {
        filter: "steam".into(),
    };
    let mut rt = make_runtime(&hot_output(), fluid("oil", 15), &[(target, 150.)]);
    let hot = factory_candidates(&rt.solve_snapshot_inputs(P, F).unwrap())
        .unwrap()
        .into_iter()
        .find(|m| matches!(m, Mechanic::Recipe(r) if r.recipe.id == "heat"))
        .unwrap();
    let ids = disable_first(&mut rt, vec![hot.clone(), hot.clone()]);
    assert_eq!(ids.len(), 2);
    assert_ne!(ids[0], ids[1]);
    let candidates = factory_candidates(&rt.solve_snapshot_inputs(P, F).unwrap()).unwrap();
    assert_eq!(candidates.iter().filter(|m| **m == hot).count(), 1);
    assert!(candidates.iter().any(
        |m| matches!(m, Mechanic::FluidHeat(h) if h.fluid == "steam" && h.temperature == Some(165.into()))
    ));
    let SolveStatus::Solved { cost, .. } = rt.auto_plan(P, F).unwrap().status else {
        panic!("an enabled warmer can provide all 150 W")
    };
    close(cost, 1.);
    let f = factory_scope(&rt);
    assert!(f.rows().any(|m| m.id == ids[0] && !m.enabled));
    assert!(f.rows().any(|m| m.id == ids[1] && m.enabled));
    assert_eq!(
        f.rows()
            .filter(|m| m.local() == Some(hot.components()))
            .count(),
        2
    );
}
