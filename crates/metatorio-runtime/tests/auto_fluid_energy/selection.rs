//! The editor can leave a fixed inlet or rated endpoint implicit. Compare
//! the *setting on that device*, never just net LP coefficients or file tags.
use super::*;
use metatorio_core::{BoilerMechanic, GeneratorMechanic, LocalLocatedMechanic};

fn retained(p: &mut ProjectDocument, row: &LocalActivity, enabled: bool) {
    p.planning.preserve_existing_mechanics = true;
    p.settings.solver = LpSolver::Highs;
    p.factories[0].mechanics.push(MechanicEntry {
        id: MechanicId(72),
        enabled,
        mechanic: row.clone(),
    });
    p.universes[0].mechanics.push(UniverseMechanicEntry {
        id: MechanicId(73),
        enabled,
        mechanic: LocatedMechanic::Local(LocalLocatedMechanic {
            location: Location::planet("nauvis"),
            mechanic: row.clone(),
        }),
    });
}

// Both devices process one unit per second, or half a unit in the
// physically distinct backup. With the fast row disabled cost must double.
// If enabled, reuse the saved row exactly, including its omitted fields.
fn verify(d: &Value, p: &ProjectDocument, row: LocalActivity) {
    for enabled in [false, true] {
        let mut draft = p.clone();
        retained(&mut draft, &row, enabled);
        for mode in [PlanMode::Optimized, PlanMode::Physical] {
            let mut rt = install(d, draft.clone());
            mode.install(&mut rt);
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
                rt.auto_plan(P, F).unwrap().status,
                rt.auto_plan_universe(P, U).unwrap().status,
                cost,
            );
            expect_cost(
                rt.solve_factory(P, F).unwrap().status,
                rt.solve_universe(P, U).unwrap().status,
                cost,
            );
            for scope in [factory_scope(&rt), universe_scope(&rt)] {
                assert_eq!(scope.len(), if enabled { 1 } else { 2 });
                assert_eq!(scope.row(0).enabled, enabled);
                assert_eq!(scope.row(0).local(), Some(row.components()));
                if !enabled {
                    assert_eq!(scope.row(1).local().unwrap().machine.unwrap().id, "backup");
                }
            }
        }
    }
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
    let p = energy_project(fluid("steam", 165), &[(DualVar::Electricity, 150.)]);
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
    let same = |row: &LocalActivity| {
        implicit
            .components()
            .same_operation(row.components(), &store)
    };
    assert!(same(&explicit));
    assert!(!same(&boiler(
        Some(at(99.75_f64.next_down())),
        Some("coal")
    )));
    assert!(!same(&boiler(None, Some("wood"))));
    assert!(!same(&boiler(None, None)));
    let empty = PrototypeStore::load(&json!({})).unwrap();
    assert!(
        !implicit
            .components()
            .same_operation(explicit.components(), &empty)
    );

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
            .same_operation(engine(Some(at(15))).components(), &store)
    );
}

fn electric() -> (Value, ProjectDocument, LocalActivity) {
    let mut d = data();
    d["item"]["coal"] = json!({"stack_size":100,"fuel_value":"600J","fuel_category":"chemical"});
    d["assembling-machine"]["plant"]["energy_source"] =
        json!({"type":"electric","usage_priority":"secondary-input"});
    d["assembling-machine"]["backup"] = d["assembling-machine"]["plant"].clone();
    d["assembling-machine"]["backup"]["crafting_speed"] = json!(0.5);
    let row = LocalActivity::recipe(metatorio_core::RecipeMechanic {
        recipe: "make".into(),
        machine: "plant".into(),
        fuel: Some(Fuel::Item {
            item: "coal".into(),
        }),
        module_config: Default::default(),
    });
    (
        d,
        energy_project(DualVar::Electricity, &[(product(), 1.)]),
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
            rt.auto_plan(P, F).unwrap().status,
            rt.auto_plan_universe(P, U).unwrap().status,
            2.,
        );
        expect_cost(
            rt.solve_factory(P, F).unwrap().status,
            rt.solve_universe(P, U).unwrap().status,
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
    for error in [
        rt.solve_factory(P, F).unwrap_err(),
        rt.solve_universe(P, U).unwrap_err(),
    ] {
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
        rt.solve_factory(P, F).unwrap().status,
        rt.solve_universe(P, U).unwrap().status,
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
        for action in [SetMachine("plant".into()), SetRecipe("cast".into())] {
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
