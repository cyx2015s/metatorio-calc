//! A filter names the carrier. The port must also have at least one
//! usable operating point, independent of the currently selected grade.
use super::*;
use metatorio_data::store::PrototypeGroup;
use metatorio_factorio_project::ExternalInput;
use metatorio_factorio_project::ProductionEntry;
use metatorio_factorio_project::validate::{MechanicOptions, MechanicPicker};
use std::collections::BTreeSet;

fn catalog() -> Value {
    json!({
        "quality":{"normal":{"level":0}},
        "planet":{"nauvis":{}},
        "fluid":{
            "oil":{"default_temperature":15,"fuel_value":"120J","heat_capacity":"1J"},
            "water":{"default_temperature":15,"max_temperature":50,"heat_capacity":"1J"},
            "hot":{"default_temperature":400,"max_temperature":455,"heat_capacity":"1J"},
            "empty":{"default_temperature":15,"max_temperature":200,"heat_capacity":"0J"}
        },
        "generator":{"turbine":{
            "fluid_box":{}, "fluid_usage_per_tick":1./60., "maximum_temperature":500,
            "effectivity":1, "burns_fluid":true,"max_power_output":"1kW",
            "destroy_non_fuel_fluid":false,
            "energy_source":{"type":"electric","usage_priority":"secondary-output"},
            "collision_box":[[0,0],[1,1]]
        }},
        "boiler":{"heater":{
            "mode":"heat-fluid-inside", "energy_consumption":"100W",
            "fluid_box":{}, "energy_source":{"type":"void"},
            "collision_box":[[0,0],[1,1]]
        }}
    })
}

fn inspect(d: &Value, kind: MechanicKind, machine: &str, usable: &[&str], automatic: bool) {
    let store = PrototypeStore::load(d).unwrap();
    let mut activity = kind.default_activity().unwrap();
    *activity.components_mut().machine.unwrap() = machine.into();
    let expected: BTreeSet<_> = usable.iter().map(|v| v.to_string()).collect();
    let choices =
        MechanicPicker::Prototype(metatorio_factorio_catalog::preset::PrototypeRole::Fluid)
            .options(&store, activity.components())
            .unwrap();
    let Some(MechanicOptions::Prototype {
        role: metatorio_factorio_catalog::preset::PrototypeRole::Fluid,
        names,
        ..
    }) = choices
    else {
        panic!("installed port must report its permitted names")
    };
    assert_eq!(
        names,
        expected.iter().cloned().collect::<Vec<_>>(),
        "{machine}"
    );

    let mut project = energy_project(fluid("water", 15), &[]);
    if kind == MechanicKind::Generator {
        // Supply a concrete grade in the fractional window. The picker tests
        // physical admissibility, not the existence of a source at this site.
        for (index, name) in ["water", "empty"].into_iter().enumerate() {
            project
                .factories_mut()
                .next()
                .unwrap()
                .external_inputs
                .push(ExternalInput {
                    id: ExternalInputId(100 + index as u64),
                    flow: fluid(name, 24.5).into(),
                    penalty: 0.,
                });
        }
    }
    let rt = install(d, project.clone());
    let autos = factory_candidates(&rt.factory_snapshot(P, F).unwrap()).unwrap();
    let supplied: BTreeSet<_> = autos
        .iter()
        .filter(|v| v.components().kind == kind)
        .filter_map(|v| v.components().fluid.cloned())
        .collect();
    assert_eq!(
        supplied,
        if automatic {
            expected.clone()
        } else {
            BTreeSet::new()
        },
        "{machine}"
    );
    project
        .factories_mut()
        .next()
        .unwrap()
        .mechanics
        .push(ProductionEntry {
            id: MechanicId(81),
            enabled: true,
            mechanic: activity.into(),
        });
    for record in store.group(PrototypeGroup::Fluid) {
        let mut rt = install(d, project.clone());
        let before = rt.state().checkpoint();
        let result = rt.dispatch(AppMessage::edit(
            P,
            F,
            ScopeAction::Mechanic {
                mechanic: MechanicId(81),
                action: MechanicAction::Select(SelectionEdit::Fluid(record.name.clone())),
            },
        ));
        assert_eq!(
            result.is_ok(),
            expected.contains(record.name.as_str()),
            "{machine} {}: {result:?}",
            record.name
        );
        if result.is_err() {
            assert_eq!(before, rt.state().checkpoint());
        }
    }
}

#[test]
fn generator_choices_include_exactly_generation_or_physical_disposal() {
    let mut d = catalog();
    let check =
        |d: &Value, names: &[&str]| inspect(d, MechanicKind::Generator, "turbine", names, true);
    check(&d, &["oil"]);
    d["generator"]["turbine"]["destroy_non_fuel_fluid"] = json!(true);
    check(&d, &["empty", "hot", "oil", "water"]);
    d["generator"]["turbine"]["energy_source"]["output_flow_limit"] = json!("0W");
    check(&d, &["empty", "hot", "water"]);
    d["generator"]["turbine"]["minimum_input_temperature"] = json!(24.25);
    d["generator"]["turbine"]["maximum_input_temperature"] = json!(24.5);
    check(&d, &["empty", "water"]);
    d["generator"]["turbine"]["burns_fluid"] = json!(false);
    // Zero heat capacity means no generation even above the default.
    check(&d, &["empty"]);
    d["generator"]["turbine"]["destroy_non_fuel_fluid"] = json!(false);
    check(&d, &[]);
    d["generator"]["turbine"]["energy_source"]["output_flow_limit"] = json!("100W");
    check(&d, &["water"]);
    d["generator"]["turbine"]["fluid_box"] = json!({"filter":"hot"});
    check(&d, &[]);
}

#[test]
fn a_manual_choice_can_establish_a_rating_for_an_open_generator() {
    let mut d = catalog();
    d["generator"]["turbine"]
        .as_object_mut()
        .unwrap()
        .remove("max_power_output");
    inspect(&d, MechanicKind::Generator, "turbine", &["oil"], false);
}

#[test]
fn boiler_choices_require_a_positive_heat_step_in_the_actual_outlet() {
    let mut d = catalog();
    let check = |d: &Value, names: &[&str]| inspect(d, MechanicKind::Boiler, "heater", names, true);
    check(&d, &["water", "hot"]);
    d["boiler"]["heater"]["mode"] = json!("output-to-separate-pipe");
    d["boiler"]["heater"]["target_temperature"] = json!(40.);
    d["boiler"]["heater"]["output_fluid_box"] = json!({"filter":"water"});
    // Oil can now be heated to the fixed product, hot cannot be cooled.
    check(&d, &["oil", "water"]);
    d["boiler"]["heater"]["output_fluid_box"] = json!({"filter":"empty"});
    check(&d, &[]);
}

#[test]
fn a_fixed_name_cannot_create_a_heating_step_in_a_singleton_interval() {
    let mut d = catalog();
    d["boiler"]["heater"]["fluid_box"] = json!({"filter":"water"});
    d["fluid"]["water"]["max_temperature"] = json!(15);
    inspect(&d, MechanicKind::Boiler, "heater", &[], true);
    d["fluid"]["water"]["max_temperature"] = json!(15.125);
    inspect(&d, MechanicKind::Boiler, "heater", &["water"], true);
}

#[test]
fn empty_filter_names_use_the_same_open_boxes_in_the_picker_and_expansion() {
    let mut d = catalog();
    d["generator"]["turbine"]["fluid_box"] = json!({"filter":""});
    d["boiler"]["heater"]["fluid_box"] = json!({"filter":""});
    d["boiler"]["heater"]["output_fluid_box"] = json!({"filter":""});
    d["boiler"]["heater"]["mode"] = json!("output-to-separate-pipe");
    d["boiler"]["heater"]["target_temperature"] = json!(65);
    inspect(&d, MechanicKind::Generator, "turbine", &["oil"], true);
    inspect(&d, MechanicKind::Boiler, "heater", &["water"], true);
    let store = PrototypeStore::load(&d).unwrap();
    let game = metatorio_core::GameState::default();
    let ctx = metatorio_core::Context::new(&store, &game);
    let generator = LocalActivity::generator(metatorio_core::GeneratorMechanic {
        generator: "turbine".into(),
        fluid: "oil".into(),
        temperature: None,
    });
    let heater = LocalActivity::boiler(metatorio_core::BoilerMechanic {
        boiler: "heater".into(),
        fluid: "water".into(),
        ..Default::default()
    });
    let powered =
        metatorio_core::expand::port_flows_components(generator.components(), &ctx).unwrap();
    let rate = |ports: &[metatorio_core::Flow], flow: DualVar| {
        ports.iter().filter_map(|p| p.get(&flow)).sum::<f64>()
    };
    assert!((rate(&powered, DualVar::electricity()) - 120.).abs() < 1e-10);
    assert!((rate(&powered, fluid("oil", 15)) + 1.).abs() < 1e-10);
    let steam = metatorio_core::expand::port_flows_components(heater.components(), &ctx).unwrap();
    assert!((rate(&steam, fluid("water", 50)) - 100. / 35.).abs() < 1e-10);
    assert!((rate(&steam, fluid("water", 15)) + 100. / 35.).abs() < 1e-10);
}
