use super::*;
use metatorio_core::BoilerMechanic;
use metatorio_core::PlanColumn;
use metatorio_core::Resource;
use metatorio_factorio_project::ExternalInput;
use metatorio_factorio_project::FlowTarget;
use metatorio_factorio_project::ProductionEntry;

fn boiler(id: &str, name: &str, input: Option<i32>, output: Option<i32>) -> LocalActivity {
    LocalActivity::boiler(BoilerMechanic {
        boiler: id.into(),
        fluid: name.into(),
        temperature: input.map(Into::into),
        output_temperature: output.map(Into::into),
        ..Default::default()
    })
}

fn fixture() -> Value {
    json!({
        "quality":{"normal":{"level":0}},"planet":{"nauvis":{}},
        "fluid":{"water":{"default_temperature":15,"max_temperature":200,"heat_capacity":"1J"},
            "steam":{"default_temperature":15,"max_temperature":500,"heat_capacity":"1J"}},
        "boiler":{"unit":{
            "mode":"output-to-separate-pipe","target_temperature":250,
            "fluid_box":{"filter":"water"},"output_fluid_box":{"filter":"steam"},
            "energy_consumption":"100W","energy_source":{"type":"void"},
            "collision_box":[[0,0],[1,1]]
        }}
    })
}

#[test]
fn separate_outlet_keeps_its_product_and_prices_the_actual_inlet() {
    for (filter, product, outlet, rate) in [
        (true, "steam", 250, 1.),
        (false, "steam", 250, 1.),
        (false, "water", 200, 2.),
    ] {
        let mut d = fixture();
        let unit = &mut d["boiler"]["unit"];
        if !filter {
            unit["fluid_box"] = json!({});
        }
        if product == "water" {
            unit["output_fluid_box"] = json!({});
        }
        unit["minimum_input_temperature"] = json!(130);
        unit["maximum_input_temperature"] = json!(175);
        check_column(
            &d,
            energy_project(fluid("water", 150), &[(fluid(product, outlet), rate)]),
            boiler("unit", "water", Some(150), None),
            1.,
        );
    }
}

#[test]
fn inside_heaters_use_local_points_and_respect_the_working_window() {
    let mut d = fixture();
    let unit = &mut d["boiler"]["unit"];
    unit["mode"] = json!("heat-fluid-inside");
    unit["output_fluid_box"] = json!({});
    unit["minimum_input_temperature"] = json!(15.1);
    unit["maximum_input_temperature"] = json!(170.9);
    // A rated temperature above the fluid's own limit can be present in the
    // catalogue. Neither that point nor the 200°C fluid maximum is reachable.
    d["generator"]["turbine"] = json!({"fluid_box":{"filter":"water"},
         "maximum_temperature":225,"fluid_usage_per_tick":1});
    let p = signed_project(fluid("water", 50), 1., (fluid("water", 150), 1.));
    let rt = install(&d, p.clone());
    let cs = factory_candidates(&rt.factory_snapshot(P, F).unwrap()).unwrap();
    let mut boilers = cs
        .iter()
        .map(|m| m.components())
        .filter(|m| m.kind == MechanicKind::Boiler);
    assert!(
        boilers
            .clone()
            .any(|b| b.input == Some(&Some(at(15.1))) && b.output == Some(&Some(at(170.9))))
    );
    assert!(boilers.all(|b| {
        b.input.unwrap().is_some_and(|lo| lo >= at(15.1))
            && b.output.unwrap().is_some_and(|hi| hi <= at(170.9))
    }));
    check_column(&d, p, boiler("unit", "water", Some(50), Some(150)), 1.);
}

#[test]
fn a_direct_heating_step_is_not_a_sequence_when_the_intermediate_flow_is_budgeted() {
    use metatorio_factorio_project::budget::{
        Budget, Indicator, LinearIndicator, LinearTerm, Measure,
    };
    let mut d = fixture();
    d["boiler"]["unit"]["mode"] = json!("heat-fluid-inside");
    d["boiler"]["unit"]["output_fluid_box"] = json!({});
    d["boiler"]["unit"]["energy_consumption"] = json!("185W");
    d["recipe"]["observe"] = json!({"ingredients":[{"type":"fluid","name":"water","temperature":100,"amount":1}],"results":[]});
    let mut p = energy_project(fluid("water", 15), &[(fluid("water", 200), 1.)]);
    let budget = |location| Budget {
        metric: Indicator::Linear(Box::new(LinearIndicator {
            version: 1,
            id: "test:loop".into(),
            label: "Intermediate flow".into(),
            unit: "/s".into(),
            assumptions: vec![],
            terms: vec![LinearTerm {
                dimensions: Default::default(),
                location,
                measure: Measure::NetInput(fluid("water", 100)),
                factor: 1.,
            }],
        })),
        min: None,
        max: Some(0.),
        penalty: None,
    };
    let (local, universe) = crate::planner::paired(&mut p);
    local.budgets.push(budget(None));
    universe
        .budgets
        .push(budget(Some(Location::planet("nauvis"))));
    let rt = install(&d, p.clone());
    assert!(
        rt.factory_snapshot(P, F)
            .unwrap()
            .store
            .temperatures("water")
            .unwrap()
            .contains(&100.into())
    );
    check_column(&d, p, boiler("unit", "water", Some(15), Some(200)), 1.);
}

#[test]
fn inside_heaters_can_serve_an_interval_at_its_economical_endpoint() {
    let mut d = fixture();
    d["boiler"]["unit"]["mode"] = json!("heat-fluid-inside");
    d["boiler"]["unit"]["output_fluid_box"] = json!({});
    let interval = |lo, hi| DualVar::fluid("water".into(), [lo, hi].map(Into::into));
    check_column(
        &d,
        energy_project(fluid("water", 15), &[(interval(115, 160), 1.)]),
        boiler("unit", "water", Some(15), Some(115)),
        1.,
    );
    // A range on the supply side is no guarantee of reaching either
    // endpoint. Even an otherwise available 115→200 step cannot spend it.
    let mut rt = make_runtime(&d, interval(15, 115), &[(fluid("water", 200), 1.)]);
    assert!(rt.auto_plan(P, F).is_err());
    assert!(rt.auto_plan(P, U).is_err());
}

#[test]
fn narrow_inlets_and_fractional_outlets_replay_the_same_physical_grade() {
    for (mode, lo, hi, target) in [
        ("output-to-separate-pipe", 15.5, 15.9, 250.),
        ("heat-fluid-inside", 15.4, 16.9, 250.),
        ("output-to-separate-pipe", 15., 200., 250.5),
    ] {
        let mut d = fixture();
        let unit = &mut d["boiler"]["unit"];
        unit["mode"] = json!(mode);
        let inside = mode == "heat-fluid-inside";
        if inside {
            unit["output_fluid_box"] = json!({});
        }
        unit["minimum_input_temperature"] = json!(lo);
        unit["maximum_input_temperature"] = json!(hi);
        unit["target_temperature"] = json!(target);
        let top = if inside { hi } else { target };
        // Both carriers have 1 J/(unit K). Match one unit per second
        // with one boiler. Narrowing the interval to integers loses a port.
        unit["energy_consumption"] = json!(format!("{}W", top - lo));
        let p = energy_project(
            fluid("water", lo),
            &[(fluid(if inside { "water" } else { "steam" }, top), 1.)],
        );
        check_column(
            &d,
            p,
            LocalActivity::boiler(BoilerMechanic {
                boiler: "unit".into(),
                fluid: "water".into(),
                temperature: (lo != 15.).then(|| at(lo)),
                output_temperature: inside.then(|| at(top)),
                ..Default::default()
            }),
            1.,
        );
    }
}

#[test]
fn invalid_separate_outlet_is_still_reported() {
    let mut d = fixture();
    d["boiler"]["unit"]["target_temperature"] = json!(500.5);
    let rt = make_runtime(&d, fluid("water", 15), &[(fluid("water", 15), 1.)]);
    for scope in [F, U] {
        let notes = rt
            .factory_snapshot(P, scope)
            .unwrap()
            .candidate_recipe_prices(|_, _| {})
            .unwrap()
            .page(0, 1, None)
            .unwrap()
            .planning_notices;
        assert!(
            notes
                .iter()
                .any(|s| s.contains("unit") && s.contains("出口")),
            "{notes:?}"
        );
    }
}

#[test]
fn the_default_separate_inlet_has_one_identity_even_if_it_is_also_a_balance() {
    let rt = make_runtime(&fixture(), fluid("water", 15), &[]);
    let cs = factory_candidates(&rt.factory_snapshot(P, F).unwrap()).unwrap();
    assert_eq!(
        cs.iter()
            .filter(|m| m.activity == boiler("unit", "water", None, None))
            .count(),
        1
    );
    assert!(
        !cs.iter()
            .map(|m| &m.activity)
            .any(|m| m == &boiler("unit", "water", Some(15), None))
    );
}

#[test]
#[ignore = "set METATORIO_TURD_BASE to the unmodified Py data-raw dump"]
fn real_py_hot_water_and_custom_salt_grade_reach_the_same_cost_after_writeback() {
    let path = std::env::var_os("METATORIO_TURD_BASE").unwrap();
    let raw: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    let cases = [
        (
            "stirling-concentrator",
            "molten-salt",
            1000,
            "molten-salt",
            3000,
            0.8,
            25.,
        ),
        (
            "boiler",
            "water",
            200,
            "steam",
            250,
            35.25,
            6. + 3.70125 / 4.,
        ),
    ];
    for (id, input, lo, output, hi, rate, cost) in cases {
        let mut d = json!({
            "planet":{"nauvis":{"map_gen_settings":{"autoplace_settings":{"tile":{"settings":{"grass-1":{}}}}}}},
            "tile":{"grass-1":raw["tile"]["grass-1"]},
            "quality":{"normal":raw["quality"]["normal"]},
            "boiler":{(id):raw["boiler"][id]},
            "fluid":{(input):raw["fluid"][input]},
        });
        d["fluid"][output] = raw["fluid"][output].clone();
        let mut p = energy_project(fluid(input, lo), &[(fluid(output, hi), rate)]);
        if id == "boiler" {
            assert!(
                raw["recipe"]["cooling-water-2"]["results"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|v| v["name"] == "water" && v["temperature"] == lo)
            );
            // Py gives this burner a spent-item slot. Use the unmodified
            // fuel and require the actual ash byproduct in the same plan.
            d["item"] = json!({"coal":raw["item"]["coal"],"ash":raw["item"]["ash"]});
            let fuel = DualVar::item("coal".into());
            let ash = DualVar::item("ash".into());
            let here = Location::planet("nauvis");
            let converter = LocalActivity::item_fuel(metatorio_core::ItemFuelMechanic {
                item: "coal".into(),
            });
            let (local, universe) = crate::planner::paired(&mut p);
            local.mechanics.push(ProductionEntry {
                id: MechanicId(50),
                mechanic: converter.clone().into(),
                ..Default::default()
            });
            universe.mechanics.push(ProductionEntry {
                id: MechanicId(51),
                mechanic: PlanColumn::placed(converter, Some(here.clone())),
                ..Default::default()
            });
            local.external_inputs.push(ExternalInput {
                id: ExternalInputId(31),
                flow: fuel.clone().into(),
                penalty: 1.,
            });
            universe.external_inputs.push(ExternalInput {
                id: ExternalInputId(41),
                flow: Resource::new(here.clone(), fuel),
                penalty: 1.,
            });
            let amount = 3.70125 / 4.;
            local.targets.push(FlowTarget {
                id: TargetId(11),
                flow: ash.clone().into(),
                amount,
            });
            universe.targets.push(FlowTarget {
                id: TargetId(21),
                flow: Resource::new(here, ash),
                amount,
            });
        }
        check_column(
            &d,
            p,
            boiler(id, input, Some(lo), (input == output).then_some(hi)),
            cost,
        );
    }
}
