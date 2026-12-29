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
