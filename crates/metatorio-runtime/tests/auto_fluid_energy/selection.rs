//! The editor can leave a fixed inlet or rated endpoint implicit. Compare
//! the *setting on that device*, never just net LP coefficients or file tags.
use super::*;
use metatorio_core::{
    BeaconConfig, BoilerMechanic, GeneratorMechanic, LocalLocatedMechanic, ModuleConfig,
};
use metatorio_runtime::SelectionEdit;

fn retained(p: &mut ProjectDocument, row: &LocalActivity, enabled: bool) {
    p.planning.preserve_existing_mechanics = true;
    p.settings.solver = LpSolver::Highs;
    let (local, universe) = crate::planner::paired(p);
    local.mechanics.push(MechanicEntry {
        id: MechanicId(72),
        enabled,
        mechanic: row.clone(),
    });
    universe.mechanics.push(UniverseMechanicEntry {
        id: MechanicId(73),
        enabled,
        mechanic: LocatedMechanic::Local(LocalLocatedMechanic {
            location: Location::planet("nauvis"),
            mechanic: row.clone(),
        }),
    });
}

// The primary device exactly covers the target, the backup covers half.
// With the fast row disabled cost must double.
// If enabled, reuse the saved row exactly, including its omitted fields.
fn verify(d: &Value, p: &ProjectDocument, row: LocalActivity) {
    for enabled in [false, true] {
        let mut draft = p.clone();
        retained(&mut draft, &row, enabled);
        for mode in [PlanMode::Optimized, PlanMode::Physical] {
            let mut rt = install(d, draft.clone());
            mode.install(&mut rt);
            let original =
                [factory_scope(&rt), universe_scope(&rt)].map(|s| s.row_entity(0).unwrap());
            let rows = factory_candidates(&rt.solve_snapshot_inputs(P, F).unwrap()).unwrap();
            assert_eq!(
                rows.iter()
                    .filter(|m| m.components().machine == row.components().machine)
                    .count(),
                usize::from(enabled),
                "{rows:?}"
            );
            let cost = if enabled { 1. } else { 2. };
            expect_cost(
                rt.auto_plan(P, F).unwrap().into_result().status,
                rt.auto_plan(P, U).unwrap().into_result().status,
                cost,
            );
            expect_cost(
                rt.solve(P, F).unwrap().into_result().status,
                rt.solve(P, U).unwrap().into_result().status,
                cost,
            );
            for (scope, entity) in [factory_scope(&rt), universe_scope(&rt)]
                .into_iter()
                .zip(original)
            {
                assert_eq!(scope.len(), if enabled { 1 } else { 2 });
                assert_eq!(scope.row_entity(0), Some(entity));
                assert_eq!(scope.row(0).enabled, enabled);
                assert_eq!(scope.row(0).local(), Some(row.components()));
                if !enabled {
                    assert_eq!(scope.row(1).local().unwrap().machine.unwrap().id, "backup");
                }
            }
        }
    }
}

fn beacon_line() -> (Value, ProjectDocument, LocalActivity) {
    let (mut data, p, mut line) = electric_lines();
    for name in ["plant", "backup"] {
        data["assembling-machine"][name]["allowed_effects"] = json!(["speed"]);
    }
    data["beacon"] = json!({"relay":{"collision_box":[[0,0],[1,1]],"distribution_effectivity":1,
         "module_slots":1,"allowed_effects":["speed"],"energy_source":{"type":"electric"},"energy_usage":"10kW"}});
    data["module"] = json!({"fast":{"stack_size":50,"category":"speed","effect":{"speed":2}},
                             "draft":{"stack_size":50,"category":"speed","effect":{"speed":1}}});
    line.modules_mut().unwrap().beacons.push(BeaconConfig {
        beacon: "relay".into(),
        modules: vec![("fast".into(), 1)],
        ..Default::default()
    });
    (data, p, line)
}

#[test]
fn stored_modules_outside_the_receiver_do_not_create_a_second_choice() {
    let (mut data, mut p, mut line) = beacon_line();
    data["assembling-machine"]["plant"]["effect_receiver"] =
        json!({"uses_module_effects":false,"uses_beacon_effects":false});
    line.modules_mut().unwrap().modules.push("fast".into());
    verify(&data, &p, line.clone());

    retained(&mut p, &line, true);
    let rt = install(&data, p);
    for scope in [AnalysisScope::Factory(F), AnalysisScope::Universe(U)] {
        let snapshot = || rt.analysis_snapshot(P, scope).unwrap();
        let prices = snapshot()
            .analyze(false, &analysis::AnalysisQuery::RecipeLoss, |_, _| {})
            .unwrap();
        let analysis::AnalysisResult::RecipeLoss(current) = prices.result else {
            panic!()
        };
        let [actual] = current.recipes.as_slice() else {
            panic!()
        };
        close(actual.amount, 1.);
        assert_eq!(actual.modules, ModuleConfig::default());
        // The extra price book should offer only the other machine.
        let extra = snapshot()
            .recipe_quotes(|_, _| {})
            .unwrap()
            .page(0, 10, None)
            .unwrap();
        let analysis::AnalysisResult::RecipeLoss(offers) = extra.result else {
            panic!()
        };
        let site = offers
            .recipes
            .iter()
            .filter(|q| q.location == actual.location);
        assert_eq!(
            site.map(|q| q.machine.id.as_str()).collect::<Vec<_>>(),
            ["backup"]
        );
        // A site-local installation does not exclude the same machine in orbit.
        if matches!(scope, AnalysisScope::Universe(_)) {
            assert!(
                offers
                    .recipes
                    .iter()
                    .any(|q| q.location == Some(Location::space()) && q.machine.id == "plant")
            );
        }
    }
}

#[test]
fn a_tower_slot_being_edited_cannot_bypass_an_exclusion_or_duplicate_a_quote() {
    let (data, mut p, line) = beacon_line();
    let plan = AutoBeaconPlan {
        strategy: BeaconLayoutStrategy::Custom,
        module_config: line.references().modules.unwrap().clone(),
    };
    p.planning.enumerate_beacons.push(plan.clone());
    let mut draft = plan;
    draft.module_config.beacons[0]
        .modules
        .push(("draft".into(), 0));
    p.planning.enumerate_beacons.push(draft);
    retained(&mut p, &line, true);
    for mode in [PlanMode::Optimized, PlanMode::Physical] {
        let mut rt = install(&data, p.clone());
        mode.install(&mut rt);
        for (scope, mechanic) in [
            (AnalysisScope::Factory(F), MechanicId(72)),
            (AnalysisScope::Universe(U), MechanicId(73)),
        ] {
            rt.dispatch(AppMessage::edit(
                P,
                scope,
                ScopeAction::Mechanic {
                    mechanic,
                    action: MechanicAction::Module(ModuleAction::AddBeaconModule {
                        beacon: 0,
                        module: "draft".into(),
                    }),
                },
            ))
            .unwrap();
            let prices = rt
                .analysis_snapshot(P, scope)
                .unwrap()
                .recipe_quotes(|_, _| {})
                .unwrap()
                .page(0, 128, None)
                .unwrap();
            let analysis::AnalysisResult::RecipeLoss(offers) = prices.result else {
                panic!()
            };
            // Three products per second and two tiles at full load. A different
            // machine and the bare machine remain legitimate alternatives.
            close(offers.cost, 2. / 3.);
            let here = |r: &&analysis::RecipePrice| {
                r.machine.id == "plant"
                    && r.location
                        .as_ref()
                        .is_none_or(|l| l == &Location::planet("nauvis"))
            };
            let options: Vec<_> = offers.recipes.iter().filter(here).collect();
            assert_eq!(options.len(), 1, "{options:?}");
            assert!(options[0].modules.beacons.is_empty());
            rt.dispatch(AppMessage::edit(
                P,
                scope,
                ScopeAction::MechanicList(MechanicListAction::SetEnabled {
                    mechanic,
                    enabled: false,
                }),
            ))
            .unwrap();
        }
        // With the tower disabled the one-tile bare machine wins.
        expect_cost(
            rt.auto_plan(P, F).unwrap().into_result().status,
            rt.auto_plan(P, U).unwrap().into_result().status,
            1.,
        );
        expect_cost(
            rt.solve(P, F).unwrap().into_result().status,
            rt.solve(P, U).unwrap().into_result().status,
            1.,
        );
        for scope in [factory_scope(&rt), universe_scope(&rt)] {
            let saved = scope.row(0);
            assert!(!saved.enabled);
            assert_eq!(
                saved.local().unwrap().modules.unwrap().beacons[0].modules[1],
                ("draft".into(), 0)
            );
        }
    }
}

#[test]
fn a_fixed_neighbour_count_tracks_only_the_current_effective_estimate() {
    let mut d = json!({"planet":{"nauvis":{}},"quality":{"normal":{"level":0}},
        "reactor":{"core":{"consumption":"60W","neighbour_bonus":1,
            "energy_source":{"type":"void"},"collision_box":[[0,0],[1,1]],
            "heat_buffer":{"max_temperature":1000,"specific_heat":"1MJ","max_transfer":"1MW",
                "connections":[{"position":[0,0],"direction":0}]}}}
    });
    d["reactor"]["backup"] = d["reactor"]["core"].clone();
    d["reactor"]["backup"]["consumption"] = json!("30W");
    let mut p = energy_project(DualVar::electricity(), &[(DualVar::heat(), 180.)]);
    p.settings.reactor_neighbours = [("core".into(), 2), ("backup".into(), 2)].into();
    let fixed = LocalActivity::reactor(metatorio_core::ReactorMechanic {
        reactor: "core".into(),
        neighbours: Some(2),
        fuel: None,
    });
    // 60 W × (1 + 2) × 1 = 30 W × (1 + 2) × 2. The catalogue fallback is 3.
    verify(&d, &p, fixed.clone());
    retained(&mut p, &fixed, false);

    // Override only the factory. A lower estimate is a real alternative:
    // 60 × (1 + 1) × 1.5 = 180 W. The universe still needs two backups.
    for mode in [PlanMode::Optimized, PlanMode::Physical] {
        let mut rt = install(&d, p.clone());
        mode.install(&mut rt);
        rt.dispatch(AppMessage::Settings {
            project: P,
            target: Some(AnalysisScope::Factory(F)),
            action: SettingAction::replace::<settings::fields::ReactorNeighbours>(
                [("core".into(), 1), ("backup".into(), 2)].into(),
            ),
        })
        .unwrap();
        let SolveStatus::Solved { cost, .. } = rt.auto_plan(P, F).unwrap().status else {
            panic!()
        };
        close(cost, 1.5);
        let SolveStatus::Solved { cost, .. } = rt.auto_plan(P, U).unwrap().status else {
            panic!()
        };
        close(cost, 2.);
        let f = factory_scope(&rt);
        assert_eq!(f.len(), 2);
        assert_eq!(f.row(0).local(), Some(fixed.components()));
        assert!(!f.row(0).enabled);
        assert_eq!(
            f.row(1).local().unwrap().machine,
            fixed.components().machine
        );
        assert_eq!(f.row(1).local().unwrap().neighbours, Some(&None));
    }
}

#[test]
fn a_solar_cell_is_dormant_only_on_the_actual_site() {
    let mut d = json!({"planet":{"nauvis":{"surface_properties":{"day-night-cycle":0}}},
        "quality":{"normal":{"level":0}},
        "solar-panel":{"panel":{"production":"100W","performance_at_day":1,
            "performance_at_night":0,"collision_box":[[0,0],[1,1]]}},
        "accumulator":{"cell":{"energy_source":{"type":"electric","buffer_capacity":"5MJ"}}}
    });
    d["solar-panel"]["backup"] = d["solar-panel"]["panel"].clone();
    d["solar-panel"]["backup"]["production"] = json!("50W");
    let mut p = energy_project(DualVar::electricity(), &[(DualVar::electricity(), 100.)]);
    let (local, universe) = crate::planner::paired(&mut p);
    local.external_inputs.clear();
    universe.external_inputs.clear();
    let pair = |id: &str| {
        LocalActivity::solar(metatorio_core::SolarMechanic {
            solar_panel: "panel".into(),
            accumulator: id.into(),
        })
    };
    verify(&d, &p, pair("cell"));

    // On the ground equal power, capacity and cost do not make different
    // installed equipment interchangeable. Keep the second cell available.
    d["planet"]["nauvis"]["surface_properties"]["day-night-cycle"] = json!(25200);
    d["accumulator"]["other"] = d["accumulator"]["cell"].clone();
    retained(&mut p, &pair("cell"), false);
    let rt = install(&d, p);
    let rows = factory_candidates(&rt.solve_snapshot_inputs(P, F).unwrap()).unwrap();
    assert!(!rows.contains(&pair("cell")));
    assert!(rows.contains(&pair("other")));
}

#[test]
fn solar_storage_needs_both_ports_before_ranking_or_expanding_a_saved_row() {
    let data = json!({
        "planet":{"nauvis":{"surface_properties":{"solar-power":100,"day-night-cycle":25200}}},
        "quality":{"normal":{"level":0}},
        "solar-panel":{"panel":{"production":"100W","collision_box":[[0,0],[1,1]]}},
        "accumulator":{
            "receiver":{"energy_source":{"type":"electric","buffer_capacity":"30TJ",
                "input_flow_limit":"60GW","output_flow_limit":"0W"}},
            "source":{"energy_source":{"type":"electric","buffer_capacity":"10TJ",
                "input_flow_limit":"0W","output_flow_limit":"1MW"}},
            "cell":{"energy_source":{"type":"electric","buffer_capacity":"7056J"},
                "collision_box":[[0,0],[1,1]]}
        }
    });
    let pair = |id: &str| {
        LocalActivity::solar(metatorio_core::SolarMechanic {
            solar_panel: "panel".into(),
            accumulator: id.into(),
        })
    };
    let mut p = order::project(
        "energy",
        [([TargetId(10), TargetId(20)], DualVar::electricity(), 70.)],
        [],
    );
    p.planning.alternative_count = Some(1);
    for blocked in ["receiver", "source"] {
        let mut saved = p.clone();
        retained(&mut saved, &pair(blocked), true);
        let rt = install(&data, saved);
        let factory = rt.solve_snapshot_inputs(P, F).unwrap();
        let local = editor::PreviewRows::new(
            &factory.store,
            &factory.game_state(),
            &factory.selected.settings.orbital_transport_costs,
        )
        .row(factory_scope(&rt).row(0));
        let located = rt.universe_snapshot_inputs(P, U).unwrap().preview();
        for row in [&local, &located.mechanics[0]] {
            assert!(row.expansion.solar_balance.is_none(), "{blocked}");
            assert!(row.expansion.flows.is_none(), "{blocked}");
        }
        assert!(matches!(
            rt.solve(P, F).unwrap().status,
            SolveStatus::NotSolved {
                reason: solve::FailureReason::Infeasible,
                ..
            }
        ));
        assert!(matches!(
            rt.solve(P, U).unwrap().status,
            SolveStatus::NotSolved {
                reason: solve::FailureReason::Infeasible,
                ..
            }
        ));
    }
    // 70 W continuous from one 100 W panel. Its 420 s cycle needs
    // 0.168 × 420 × 100 = 7056 J, exactly one working one-tile cell.
    check_column(&data, p, pair("cell"), 2.);
}

#[test]
fn fixed_turbine_inlet_is_the_same_choice_when_implicit() {
    let mut d = json!({"planet":{"nauvis":{}},"quality":{"normal":{"level":0}},
        "fluid":{"steam":{"default_temperature":15,"max_temperature":165,"heat_capacity":"1J"}},
        "generator":{"engine":{"fluid_box":{"filter":"steam"}, "fluid_usage_per_tick":1./60.,
         "minimum_input_temperature":165,"maximum_input_temperature":165,
         "maximum_temperature":165,"effectivity":1,
         "energy_source":{"type":"electric","usage_priority":"secondary-output"},
         "collision_box":[[0,0],[1,1]]}}
    });
    d["generator"]["backup"] = d["generator"]["engine"].clone();
    d["generator"]["backup"]["fluid_usage_per_tick"] = json!(0.5 / 60.);
    let p = energy_project(fluid("steam", 165), &[(DualVar::electricity(), 150.)]);
    verify(
        &d,
        &p,
        LocalActivity::generator(GeneratorMechanic {
            generator: "engine".into(),
            fluid: String::new(),
            temperature: Some(at(165)),
        }),
    );
}

#[test]
fn implicit_boiler_endpoints_reuse_the_explicit_candidate() {
    let mut d = json!({"planet":{"nauvis":{}},"quality":{"normal":{"level":0}},
        "fluid":{"water":{"default_temperature":15,"max_temperature":100,"heat_capacity":"1J"}},
        "boiler":{"heater":{"mode":"heat-fluid-inside","energy_consumption":"85W",
          "fluid_box":{"filter":"water"},"energy_source":{"type":"void"},
          "collision_box":[[0,0],[1,1]]}}
    });
    d["boiler"]["backup"] = d["boiler"]["heater"].clone();
    d["boiler"]["backup"]["energy_consumption"] = json!("42.5W");
    let p = energy_project(fluid("water", 15), &[(fluid("water", 100), 1.)]);
    for (fluid, temperature, output_temperature) in [
        ("", Some(at(15)), Some(at(100))),
        ("water", None, None),
        ("", None, None),
    ] {
        verify(
            &d,
            &p,
            LocalActivity::boiler(BoilerMechanic {
                boiler: "heater".into(),
                fluid: fluid.into(),
                temperature,
                output_temperature,
                ..Default::default()
            }),
        );
    }
}

#[test]
fn inactive_boiler_settings_cannot_reintroduce_a_disabled_operation() {
    // Heat-fluid-inside exposes a configurable outlet. After changing to
    // this separate-pipe boiler the old setting is retained, but the outlet
    // is fixed at 165 °C. Likewise a former heat grade has no effect here.
    let mut d = json!({"planet":{"nauvis":{}},"quality":{"normal":{"level":0}},
        "fluid":{
            "water":{"default_temperature":15,"max_temperature":100,"heat_capacity":"1J"},
            "steam":{"default_temperature":15,"max_temperature":165,"heat_capacity":"1J"}
        },
        "boiler":{"heater":{"mode":"output-to-separate-pipe","energy_consumption":"150W",
          "fluid_box":{"filter":"water"},"output_fluid_box":{"filter":"steam"},
          "target_temperature":165,"maximum_input_temperature":15,
          "energy_source":{"type":"void"},"collision_box":[[0,0],[1,1]]}}
    });
    d["boiler"]["backup"] = d["boiler"]["heater"].clone();
    d["boiler"]["backup"]["energy_consumption"] = json!("75W");
    let p = energy_project(fluid("water", 15), &[(fluid("steam", 165), 1.)]);
    for (output_temperature, heat_temperature) in [
        (Some(at(90)), None),
        (None, Some(400.)),
        (Some(at(90)), Some(400.)),
    ] {
        verify(
            &d,
            &p,
            LocalActivity::boiler(BoilerMechanic {
                boiler: "heater".into(),
                fluid: "water".into(),
                output_temperature,
                heat_temperature,
                ..Default::default()
            }),
        );
    }
}

#[test]
fn a_fixed_boiler_outlet_does_not_hide_inlet_or_heat_grade_constraints() {
    let mut d = data();
    d["boiler"] = json!({"exchanger":{
        "mode":"output-to-separate-pipe","energy_consumption":"150W",
        "fluid_box":{"filter":"steam"},"output_fluid_box":{"filter":"steam"},
        "target_temperature":165,
        "energy_source":{"type":"heat","min_working_temperature":320,
            "max_temperature":1000,"specific_heat":"1MJ","max_transfer":"1MW"}
    }});
    let store = PrototypeStore::load(&d).unwrap();
    let game = metatorio_core::GameState::default();
    let ctx = metatorio_core::Context::new(&store, &game);
    let row = |input, output, heat| {
        LocalActivity::boiler(BoilerMechanic {
            boiler: "exchanger".into(),
            temperature: input,
            output_temperature: output,
            heat_temperature: heat,
            ..Default::default()
        })
    };
    let saved = row(None, Some(at(90)), Some(400.));
    let same = |other: LocalActivity| {
        let a = saved.components();
        let b = other.components();
        assert_eq!(a.same_operation(b, &ctx), b.same_operation(a, &ctx));
        a.same_operation(b, &ctx)
    };
    assert!(same(row(Some(at(15)), None, Some(400.))));
    assert!(!same(row(Some(at(16)), None, Some(400.))));
    assert!(!same(row(None, None, Some(401.))));
    assert!(!same(row(None, None, None)));
}

#[test]
fn a_default_is_not_an_arbitrary_grade_or_fuel() {
    let mut dump = data();
    dump["boiler"] = json!({"boil":{
        "mode":"heat-fluid-inside","energy_consumption":"100W",
        "fluid_box":{"filter":"steam"},"minimum_input_temperature":15,
        "maximum_input_temperature":99.75,
        "energy_source":{"type":"burner","fuel_categories":["chemical"]}
    }});
    dump["generator"] = json!({"oil-engine":{
        "fluid_box":{"filter":"oil"},"burns_fluid":true,
        "fluid_usage_per_tick":1., "maximum_temperature":100,
        "energy_source":{"type":"electric","usage_priority":"secondary-output"}
    }});
    let store = PrototypeStore::load(&dump).unwrap();
    let boiler = |t, fuel: Option<&str>| {
        LocalActivity::boiler(BoilerMechanic {
            boiler: "boil".into(),
            output_temperature: t,
            fuel: fuel.map(|id| Fuel::Item { item: id.into() }),
            ..Default::default()
        })
    };
    let implicit = boiler(None, Some("coal"));
    let explicit = boiler(Some(at(99.75)), Some("coal"));
    assert_ne!(implicit, explicit);
    let game = metatorio_core::GameState::default();
    let ctx = metatorio_core::Context::new(&store, &game);
    let same = |row: &LocalActivity| implicit.components().same_operation(row.components(), &ctx);
    assert!(same(&explicit));
    assert!(!same(&boiler(
        Some(at(99.75_f64.next_down())),
        Some("coal")
    )));
    assert!(!same(&boiler(None, Some("wood"))));
    assert!(!same(&boiler(None, None)));
    let empty = PrototypeStore::load(&json!({})).unwrap();
    assert!(!implicit.components().same_operation(
        explicit.components(),
        &metatorio_core::Context::new(&empty, &game)
    ));

    // With a chemical inlet a blank grade accepts a range. Fixing 15 C
    // adds a constraint even though the fluid default also happens to be 15.
    let engine = |t| {
        LocalActivity::generator(GeneratorMechanic {
            generator: "oil-engine".into(),
            fluid: "oil".into(),
            temperature: t,
        })
    };
    assert!(
        !engine(None)
            .components()
            .same_operation(engine(Some(at(15))).components(), &ctx)
    );
}

fn electric() -> (Value, ProjectDocument, LocalActivity) {
    let (mut d, p, mut row) = electric_lines();
    d["item"]["coal"] = json!({"stack_size":100,"fuel_value":"600J","fuel_category":"chemical"});
    *row.fuel_mut().unwrap() = Some(Fuel::Item {
        item: "coal".into(),
    });
    (d, p, row)
}

fn electric_lines() -> (Value, ProjectDocument, LocalActivity) {
    let mut d = data();
    d["assembling-machine"]["plant"]["energy_source"] =
        json!({"type":"electric","usage_priority":"secondary-input"});
    d["assembling-machine"]["backup"] = d["assembling-machine"]["plant"].clone();
    d["assembling-machine"]["backup"]["crafting_speed"] = json!(0.5);
    let row = LocalActivity::recipe(metatorio_core::RecipeMechanic {
        recipe: "make".into(),
        machine: "plant".into(),
        fuel: None,
        module_config: Default::default(),
    });
    (
        d,
        energy_project(DualVar::electricity(), &[(product(), 1.)]),
        row,
    )
}

#[test]
fn disabled_electric_machine_with_an_obsolete_fuel_is_absent_from_quotes_and_both_planners() {
    use metatorio_runtime::analysis::AnalysisResult;
    let (data, mut project, row) = electric();
    retained(&mut project, &row, false);
    for mode in [PlanMode::Physical, PlanMode::Optimized] {
        let mut rt = install(&data, project.clone());
        mode.install(&mut rt);
        for (scope, location) in [
            (AnalysisScope::Factory(F), None),
            (AnalysisScope::Universe(U), Some(Location::planet("nauvis"))),
        ] {
            let page = rt
                .analysis_snapshot(P, scope)
                .unwrap()
                .candidate_recipe_prices(|_, _| {})
                .unwrap()
                .page(0, 128, Some("make"))
                .unwrap();
            let AnalysisResult::RecipeLoss(prices) = page.result else {
                panic!()
            };
            close(prices.cost, 2.);
            let matches = prices
                .recipes
                .iter()
                .filter(|r| r.location == location)
                .collect::<Vec<_>>();
            assert_eq!(matches.len(), 1, "{matches:?}");
            assert_eq!(matches[0].machine.id, "backup");
            assert!(matches[0].fuel.is_none());
        }
        expect_cost(
            rt.auto_plan(P, F).unwrap().into_result().status,
            rt.auto_plan(P, U).unwrap().into_result().status,
            2.,
        );
        expect_cost(
            rt.solve(P, F).unwrap().into_result().status,
            rt.solve(P, U).unwrap().into_result().status,
            2.,
        );
        for scope in [factory_scope(&rt), universe_scope(&rt)] {
            assert_eq!(scope.len(), 2);
            assert!(!scope.row(0).enabled);
            assert_eq!(
                scope.row(0).local(),
                Some(row.components()),
                "saved draft is untouched"
            );
            assert_eq!(scope.row(1).local().unwrap().machine.unwrap().id, "backup");
        }
    }
}

#[test]
fn saved_active_fuel_without_an_inlet_is_diagnosed_and_repairable() {
    let (d, mut p, row) = electric();
    retained(&mut p, &row, true);
    let mut rt = install(&d, p);
    for error in [rt.solve(P, F).unwrap_err(), rt.solve(P, U).unwrap_err()] {
        assert!(error.to_string().contains("燃料入口"), "{error}");
    }
    for (scope, id) in [
        (AnalysisScope::Factory(F), 72),
        (AnalysisScope::Universe(U), 73),
    ] {
        let edit = |value| {
            AppMessage::edit(
                P,
                scope,
                ScopeAction::Mechanic {
                    mechanic: MechanicId(id),
                    action: MechanicAction::SetFuel(value),
                },
            )
        };
        rt.dispatch(edit(None)).unwrap();
        let before = rt.state().checkpoint();
        let err = rt
            .dispatch(edit(Some(Fuel::Item {
                item: "coal".into(),
            })))
            .unwrap_err();
        assert!(err.to_string().contains("燃料入口"), "{err}");
        assert_eq!(rt.state().checkpoint(), before);
    }
    expect_cost(
        rt.solve(P, F).unwrap().into_result().status,
        rt.solve(P, U).unwrap().into_result().status,
        1.,
    );
}

#[test]
fn explicit_and_work_inferred_machine_changes_share_preview_and_undo() {
    use MechanicAction::*;
    let (mut d, mut p, mut row) = electric();
    d["assembling-machine"]["stove"] = d["assembling-machine"]["plant"].clone();
    d["assembling-machine"]["stove"]["energy_source"] =
        json!({"type":"burner","fuel_categories":["chemical"]});
    d["assembling-machine"]["stove"]["crafting_categories"] = json!(["crafting"]);
    d["recipe"]["cast"] = d["recipe"]["make"].clone();
    d["recipe"]["cast"]["category"] = json!("casting");
    d["assembling-machine"]["plant"]["crafting_categories"] = json!(["crafting", "casting"]);
    *row.components_mut().machine.unwrap() = "stove".into();
    retained(&mut p, &row, true);
    let mut rt = install(&d, p);
    for (scope, id) in [
        (AnalysisScope::Factory(F), 72),
        (AnalysisScope::Universe(U), 73),
    ] {
        let id = MechanicId(id);
        for action in [
            Select(SelectionEdit::Machine("plant".into())),
            Select(SelectionEdit::Recipe("cast".into())),
        ] {
            let snapshot = rt.state().read_scope(P, scope).unwrap();
            let preview = snapshot
                .preview_local_edit(rt.context_store(P).unwrap(), id, action.clone())
                .unwrap();
            assert_eq!(preview.cleared_fields, ["燃料"]);
            assert_eq!(preview.machine.unwrap().id, "plant");
            assert_eq!(snapshot.row(0).local(), Some(row.components()));
            rt.dispatch(AppMessage::edit(
                P,
                scope,
                ScopeAction::Mechanic {
                    mechanic: id,
                    action,
                },
            ))
            .unwrap();
            let after = rt
                .state()
                .read_scope(P, scope)
                .unwrap()
                .row(0)
                .local()
                .unwrap();
            assert_eq!(after.machine.unwrap().id, "plant");
            assert_eq!(after.fuel, Some(&None));
            rt.undo().unwrap();
            assert_eq!(
                rt.state().read_scope(P, scope).unwrap().row(0).local(),
                Some(row.components())
            );
        }
    }
}
