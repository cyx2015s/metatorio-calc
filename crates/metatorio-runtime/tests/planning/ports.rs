use super::*;
use metatorio_core::{Fuel, LocalActivity, mechanic::MechanicKind};
use metatorio_data::store::PrototypeGroup;
use metatorio_factorio_catalog::preset::{MechanicAction, SelectionEdit};
use metatorio_factorio_model::ExternalInput;
use metatorio_factorio_model::MechanicId;
use metatorio_factorio_model::ProductionEntry;
use metatorio_factorio_project::validate::{MechanicOptions, MechanicPicker};
use metatorio_factorio_project::{AppMessage, ScopeAction};
use metatorio_runtime::solve::factory_candidates;
use serde_json::{Value, json};
use std::collections::BTreeSet;

const P: ProjectId = ProjectId(1);
const F: FactoryId = FactoryId(2);
fn at(t: impl Into<f64>) -> metatorio_core::Temperature {
    metatorio_core::Temperature::new(t.into()).unwrap()
}
fn fluid(name: &str, t: impl Into<f64>) -> DualVar {
    DualVar::fluid(name.into(), at(t).point())
}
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

    let mut doc = nauvis_order("unused", "normal", "normal", 1., vec![]);
    let f = doc.projects[0].factories_mut().next().unwrap();

    let feeds: &[(&str, f64)] = if kind == MechanicKind::Generator {
        // Two physical grades inside the turbine window, absent from the dump.
        &[("water", 15.), ("empty", 24.5), ("water", 24.5)]
    } else {
        &[("water", 15.)]
    };
    f.external_inputs = feeds
        .iter()
        .copied()
        .enumerate()
        .map(|(idx, (name, t))| ExternalInput {
            id: ExternalInputId(100 + idx as u64),
            flow: fluid(name, t).into(),
            penalty: 0.,
        })
        .collect();
    f.targets.clear();
    let rt = installed(&store, &doc);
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

    doc.projects[0]
        .factories_mut()
        .next()
        .unwrap()
        .mechanics
        .push(ProductionEntry {
            id: MechanicId(81),
            enabled: true,
            mechanic: activity.into(),
        });
    let mut rt = installed(&store, &doc);
    for record in store.group(PrototypeGroup::Fluid) {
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
        } else {
            rt.undo().unwrap();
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

#[test]
fn repair_a_saved_fuel_on_an_electric_machine_and_reject_the_reverse_edit() {
    let store=PrototypeStore::load(&json!({
        "quality":{"normal":{"level":0}},
        "planet":{"nauvis":{}},
        "item":{"coal":{"stack_size":100,"fuel_value":"600J","fuel_category":"chemical"},"product":{"stack_size":10}},
        "recipe":{"make":{"enabled":true,"energy_required":1,"ingredients":[],
                "results":[{"type":"item","name":"product","amount":1}]}},
        "assembling-machine":{"plant":{"crafting_speed":1,"crafting_categories":["crafting"],
            "energy_usage":"600W","energy_source":{"type":"electric","usage_priority":"secondary-input"},
            "collision_box":[[0,0],[1,1]]}}
    })).unwrap();
    let mut doc = nauvis_order("product", "normal", "normal", 1., vec![]);
    let f = doc.projects[0].factories_mut().next().unwrap();
    f.external_inputs = vec![ExternalInput {
        id: ExternalInputId(3),
        flow: DualVar::electricity().into(),
        penalty: 0.,
    }];
    let fuel = Fuel::Item {
        item: "coal".into(),
    };
    f.mechanics.push(ProductionEntry {
        id: MechanicId(4),
        enabled: true,
        mechanic: LocalActivity::recipe(metatorio_core::RecipeMechanic {
            recipe: "make".into(),
            machine: "plant".into(),
            fuel: Some(fuel.clone()),
            module_config: Default::default(),
        })
        .into(),
    });
    let mut rt = installed(&store, &doc);
    assert!(rt.solve(P, F).is_err());
    let edit = |value| {
        AppMessage::edit(
            P,
            F,
            ScopeAction::Mechanic {
                mechanic: MechanicId(4),
                action: MechanicAction::SetFuel(value),
            },
        )
    };
    rt.dispatch(edit(None)).unwrap();
    let before = rt.state().checkpoint();
    rt.dispatch(edit(Some(fuel))).unwrap_err();
    assert_eq!(rt.state().checkpoint(), before);
    assert!(
        matches!(rt.solve(P,F).unwrap().status, SolveStatus::Solved{cost,..} if (cost-1.).abs()<1e-7)
    );
}
