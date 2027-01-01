//! Independent feasibility oracles for sub-degree grades. The gross
//! catalyst ports and the paid objective are checked separately.
use super::*;
use metatorio_factorio_engine::SolveStatus;
use metatorio_factorio_model::ProductionEntry;

fn cycle(returned: f64) -> Value {
    json!({
        "quality":{"normal":{"level":0}},"planet":{"nauvis":{}},
        "fluid":{"f":{"default_temperature":0,"max_temperature":1,"heat_capacity":"1kJ"}},
        "item":{"product":{"stack_size":1}},
        "assembling-machine":{"press":{
            "crafting_categories":["crafting"],"crafting_speed":1,
            "collision_box":[[0,0],[1,1]],"energy_source":{"type":"void"},
            "fluid_boxes":[{"production_type":"input"},{"production_type":"output"}]
        }},
        "recipe":{"cycle":{
            "enabled":true,"category":"crafting","energy_required":1,
            "ingredients":[{"type":"fluid","name":"f","amount":1,"temperature":0.875}],
            "results":[{"type":"fluid","name":"f","amount":1,"temperature":returned},
                       {"type":"item","name":"product","amount":1}]
        }}
    })
}

fn press() -> LocalActivity {
    LocalActivity::recipe(metatorio_core::RecipeMechanic {
        recipe: "cycle".into(),
        machine: "press".into(),
        ..Default::default()
    })
}

#[test]
fn a_cooler_return_cannot_pay_for_the_next_hot_inlet() {
    let demand = [(product(), 1.)];
    let doc = energy_project(DualVar::electricity(), &demand);
    check_column(&cycle(0.875), doc.clone(), press(), 1.);
    let cooled = cycle(0.125);
    for mode in [PlanMode::Physical, PlanMode::Optimized] {
        let mut rt = install(&cooled, doc.clone());
        mode.install(&mut rt);
        let before = rt.state().read_snapshot();
        for error in [
            rt.auto_plan(P, F).unwrap_err(),
            rt.auto_plan(P, U).unwrap_err(),
        ] {
            let diagnostic = Diagnostic::from(error);
            assert_eq!(
                diagnostic.reason,
                Some(metatorio_solver::FailureReason::Infeasible),
                "{diagnostic:?}"
            );
        }
        assert!(before.is_current(rt.state()));
    }
    check_column(
        &cooled,
        energy_project(fluid("f", 0.875), &demand),
        press(),
        1.,
    );
}

#[test]
fn an_impossible_catalog_inlet_invalidates_the_operation_not_just_the_fluid_leg() {
    let mut d = cycle(0.125);
    d["recipe"]["cycle"]["ingredients"][0]["temperature"] = json!(1.0001);
    let rt = make_runtime(&d, fluid("f", 1.), &[(product(), 1.)]);
    let store = rt.context_store(P).unwrap();
    let problem =
        metatorio_factorio_model::validate::category::allowed_machines(store, press().components())
            .unwrap_err()
            .to_string();
    assert!(
        problem.contains("cycle") && problem.contains("温区"),
        "{problem}"
    );
    // The recommendation plugin checks both item and fluid hits against
    // this same inlet validation in its independent port tests.
    assert!(
        store
            .get(metatorio_data::store::PrototypeGroup::Recipe, "cycle")
            .unwrap()
            .recipe_inlets()
            .is_err()
    );
    let candidates = factory_candidates(&rt.factory_snapshot(P, F).unwrap()).unwrap();
    assert!(
        !candidates
            .iter()
            .map(|m| &m.activity)
            .any(|m| m == &press())
    );
}

#[test]
fn below_default_is_diagnosed_even_on_imported_and_signed_ports() {
    let mut d = cycle(0.125);
    d["fluid"]["f"]["default_temperature"] = json!(0.01);
    let invalid = fluid("f", 0);
    for p in [
        energy_project(invalid.clone(), &[(product(), 1.)]),
        signed_project(invalid.clone(), 1., (product(), 1.)),
    ] {
        let mut rt = install(&d, p);
        let before = rt.state().read_snapshot();
        for (scope, location) in [(F, None), (U, Some(Location::planet("nauvis")))] {
            let issue = Diagnostic::from(rt.auto_plan(P, scope).unwrap_err());
            assert_eq!(issue.code, "invalid-flow", "{issue:?}");
            assert_eq!(
                issue.flows,
                [metatorio_core::Resource {
                    dimensions: Default::default(),
                    location,
                    flow: invalid.clone()
                }]
            );
        }
        assert!(before.is_current(rt.state()));
    }
}

#[test]
fn explicit_burn_grade_and_automatic_interval_have_distinct_feasible_supplies() {
    let mut d = data();
    let s = &mut d["assembling-machine"]["plant"]["energy_source"];
    s["minimum_input_temperature"] = json!(34.2);
    s["maximum_input_temperature"] = json!(35.9);
    let setup = |temperature| {
        LocalActivity::recipe(metatorio_core::RecipeMechanic {
            recipe: "make".into(),
            machine: "plant".into(),
            fuel: Some(Fuel::Fluid {
                fluid: "oil".into(),
                temperature,
            }),
            ..Default::default()
        })
    };
    let project = || energy_project(fluid("oil", 34.875), &[(product(), 1.)]);
    check_column(&d, project(), setup(None), 10.);
    let mut p = project();
    p.factories_mut()
        .next()
        .unwrap()
        .mechanics
        .push(ProductionEntry {
            id: MechanicId(70),
            enabled: true,
            mechanic: setup(Some(at(35.))).into(),
        });
    let mut rt = install(&d, p);
    assert!(matches!(
        rt.solve(P, F).unwrap().status,
        SolveStatus::NotSolved { .. }
    ));
    let edit = |t| {
        AppMessage::edit(
            P,
            F,
            ScopeAction::Mechanic {
                mechanic: MechanicId(70),
                action: MechanicAction::SetTemperature(TemperatureEdit::Fuel(Some(at(t)))),
            },
        )
    };
    let original = rt.state().read_snapshot();
    assert!(rt.dispatch(edit(35.901)).is_err());
    assert!(original.is_current(rt.state()));
    rt.dispatch(edit(34.875)).unwrap();
    let SolveStatus::Solved { cost, .. } = rt.solve(P, F).unwrap().status else {
        panic!()
    };
    close(cost, 10.);
    rt.dispatch(AppMessage::History {
        project: None,
        action: HistoryAction::Undo,
    })
    .unwrap();
    assert!(matches!(
        rt.solve(P, F).unwrap().status,
        SolveStatus::NotSolved { .. }
    ));
}
