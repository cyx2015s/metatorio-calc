use super::*;
use Kind::{Input, Output};
use metatorio_data::{CraftingMachineComponent, RecipeComponent};
use serde_json::{Value, json};

fn opening(x: i32) -> Value {
    json!({"direction":0,"position":[x, -1]})
}

fn storage(production: &str, x: i32) -> Value {
    json!({"production_type":production,"pipe_connections":[opening(x)]})
}

fn fluid(name: &str, index: u32) -> Value {
    json!({"type":"fluid","name":name,"amount":1,"fluidbox_index":index})
}

fn fixture(boxes: Vec<Value>, inputs: Vec<Value>, results: Vec<Value>) -> FluidPortRegistry {
    FluidPortRegistry::from_raw_dump(&json!({
        "assembling-machine":{"m":{"fluid_boxes":boxes}},
        "recipe":{"r":{"ingredients":inputs,"results":results}}
    }))
}

fn contacts(registry: &FluidPortRegistry, name: &str, kind: Kind) -> Vec<i32> {
    registry
        .recipe_ports("m", "r", name, kind, 0)
        .into_iter()
        .map(|i| registry.ports_for("m")[i].position.0 as i32)
        .collect()
}

#[test]
fn explicit_indexes_take_precedence_and_excess_optional_ports_are_skipped() {
    let fixed = json!({
        "type":"fluid","name":"fixed","amount":1,
        "fluidbox_index":2.0,"optional_fluidbox_indexes":[3.0,6]
    });
    let inlet = |x| storage("input", x);
    let ports = fixture(
        vec![inlet(1), inlet(2), inlet(3)],
        vec![fixed.clone(), fluid("auto", 0)],
        vec![],
    );
    assert_eq!(contacts(&ports, "fixed", Input), [2, 3]);
    assert_eq!(contacts(&ports, "auto", Input), [1]);
    let short = fixture(
        vec![inlet(1)],
        vec![fixed.clone(), fluid("auto", 0)],
        vec![],
    );
    assert!(contacts(&short, "fixed", Input).is_empty());
    assert!(contacts(&short, "auto", Input).is_empty());
    let ports = fixture(
        (1..=5).map(inlet).collect(),
        vec![fluid("first", 0), fixed, fluid("last", 0)],
        vec![],
    );
    assert_eq!(contacts(&ports, "first", Input), [1, 4]);
    assert_eq!(contacts(&ports, "fixed", Input), [2, 3]);
    assert_eq!(contacts(&ports, "last", Input), [5]);
}

#[test]
fn unconnected_boxes_keep_their_ordinals_and_energy_is_separate() {
    // The second input has no usable probe. The first output is entirely
    // internal. Both still occupy a slot. The first input has two contacts.
    let machine = json!({
        "fluid_boxes":[
            {"pipe_connections":[opening(70)]},
            storage("none",71), storage("input-output",72),
            {"production_type":"input","pipe_connections":[
                opening(1),{"position":{"x":2,"y":-1},"direction":0,"flow_direction":"input-output"}
            ]},
            {"production_type":"output"},
            {"production_type":"input","pipe_connections":[
                {"position":[73,-1],"direction":0,"flow_direction":"output"},
                {"position":[74,-1],"direction":0,"connection_type":"underground"},
                {"direction":0}
            ]},
            storage("output",8), storage("input",3)
        ],
        "energy_source":{"type":"fluid","fluid_box":{"filter":"steam","pipe_connections":[opening(90)]}}
    });
    let r = json!({"ingredients":[fluid("water",1),fluid("oil",2),fluid("acid",3)],"results":[fluid("gas",2)]});
    let typed: CraftingMachineComponent = serde_json::from_value(machine.clone()).unwrap();
    let boxes = &typed.fluid_boxes;
    assert_eq!((boxes.inputs(), boxes.outputs()), (3, 2));
    assert!(
        typed
            .check_recipe_fluids(&serde_json::from_value::<RecipeComponent>(r.clone()).unwrap())
            .is_ok()
    );
    for category in ["assembling-machine", "furnace", "rocket-silo"] {
        let raw = json!({
            (category):{"m":machine},
            "recipe":{
                "r":r,
                "missing":{"ingredients":[fluid("steam",4)]},
                "mixed":{"ingredients":[fluid("left",0),fluid("right",0)]},
                "inside":{"results":[fluid("gas",1)]}
            }
        });
        let ports = FluidPortRegistry::from_raw_dump(&raw);
        assert_eq!(contacts(&ports, "water", Input), [1, 2]);
        assert!(contacts(&ports, "oil", Input).is_empty());
        assert_eq!(contacts(&ports, "acid", Input), [3]);
        assert_eq!(contacts(&ports, "gas", Output), [8]);
        assert_eq!(contacts(&ports, "steam", Input), [90]);
        assert!(
            ports
                .input_port_for_recipe("m", "missing", "steam", 0)
                .is_none()
        );
        assert!(
            ports
                .output_port_for_recipe("m", "inside", "gas", 0)
                .is_none()
        );
        assert_eq!(ports.recipe_ports("m", "mixed", "left", Input, 0), [0, 1]);
        assert_eq!(ports.recipe_ports("m", "mixed", "right", Input, 0), [3]);
        assert_eq!(ports.box_for_port("m", 0), 3);
        assert_eq!(ports.box_for_port("m", 1), 3);
        assert_eq!(ports.box_for_port("m", 4), 8);
    }
}

#[test]
fn geometry_only_fallback_counts_boxes_including_empty_ones() {
    let registry = FluidPortRegistry::from_raw_dump(&json!({
        "assembling-machine":{"m":{"fluid_boxes":[
            {"production_type":"input","pipe_connections":[opening(1),opening(2)]},
            {"production_type":"input","pipe_connections":[]},
            storage("input",3)
        ]}}
    }));
    assert_eq!(
        registry.recipe_ports("m", "unknown", "water", Input, 0),
        [0, 1]
    );
    assert!(
        registry
            .recipe_ports("m", "unknown", "water", Input, 1)
            .is_empty()
    );
    assert_eq!(
        registry.recipe_ports("m", "unknown", "water", Input, 2),
        [2]
    );
}

#[test]
fn a_conflict_or_malformed_claim_cannot_route_just_the_first_fluid() {
    let mut extra = fluid("water", 1);
    extra["optional_fluidbox_indexes"] = json!([2, 4]);
    let mut fractional = fluid("oil", 2);
    fractional["fluidbox_index"] = json!(1.5);
    let mut broken_optional = fluid("oil", 2);
    broken_optional["optional_fluidbox_indexes"] = json!([3.5]);
    for inputs in [
        vec![fluid("water", 1), fluid("oil", 1)],
        vec![extra, fluid("oil", 0)],
        vec![fluid("water", 0), fluid("oil", 0), fluid("brine", 0)],
        vec![fluid("water", 1), fractional],
        vec![fluid("water", 1), broken_optional],
    ] {
        let ports = fixture(
            vec![storage("input", 1), storage("input", 2)],
            inputs,
            vec![],
        );
        assert!(contacts(&ports, "water", Input).is_empty());
        assert!(contacts(&ports, "oil", Input).is_empty());
    }
}

#[test]
fn repeated_products_are_not_alternative_openings_of_one_storage() {
    let boxes = || (1..=3).map(|x| storage("output", x)).collect();
    let independent = fixture(
        boxes(),
        vec![],
        vec![fluid("gas", 1), fluid("gas", 2), fluid("waste", 3)],
    );
    assert!(contacts(&independent, "gas", Output).is_empty());
    assert_eq!(contacts(&independent, "waste", Output), [3]);
    let mut single = fluid("gas", 1);
    single["optional_fluidbox_indexes"] = json!([2]);
    let unified = fixture(boxes(), vec![], vec![single, fluid("waste", 3)]);
    assert_eq!(contacts(&unified, "gas", Output), [1, 2]);
}

#[test]
fn only_the_active_ambiguous_layout_port_requires_independent_storage_routes() {
    // Neither other recipes nor an independent inlet of the same name
    // should be rejected by a layout policy on the two steam products.
    let mut cold = fluid("steam", 1);
    let mut hot = fluid("steam", 2);
    cold["temperature"] = json!(165);
    hot["temperature"] = json!(500);
    let ports = fixture(
        vec![
            storage("input", 0),
            storage("output", 1),
            storage("output", 2),
            storage("output", 3),
        ],
        vec![fluid("steam", 1)],
        vec![cold, hot, fluid("water", 3)],
    );
    let steam = [("steam".to_owned(), 5.0)];
    let message = ports.check_recipe_storages("r", &[], &steam).unwrap_err();
    assert!(
        message.contains("配方 r")
            && message.contains("输出")
            && message.contains("steam")
            && message.contains("多个独立储槽"),
        "{message}"
    );
    ports.check_recipe_storages("another", &[], &steam).unwrap();
    ports
        .check_recipe_storages("r", &steam, &[("steam".into(), 0.), ("water".into(), 2.)])
        .unwrap();
    assert_eq!(contacts(&ports, "steam", Input), [0]);
    assert!(contacts(&ports, "steam", Output).is_empty());
}

/// Same-name products at exactly the same temperature deliberately share
/// one LP balance. The name-based layout cannot inherit that simplification.
#[cfg(feature = "highs")]
#[test]
fn two_same_grade_outlets_share_a_balance_but_require_separate_pipes() {
    use crate::ProductionDemand;
    use metatorio_core::{DualVar, Temperature};
    use metatorio_data::store::PrototypeStore;
    use metatorio_runtime::{
        AppMessage, ApplicationAction, FactoryAction, MechanicAction, MechanicKind, NewMechanic,
        Runtime, ScopeAction, SelectionEdit, TableAction, TargetAction,
    };

    let raw = json!({
        "quality":{"normal":{"level":0}},
        "fluid":{"steam":{"default_temperature":15,"max_temperature":500,"heat_capacity":"1kJ"}},
        "assembling-machine":{"m":{
            "crafting_categories":["crafting"],"crafting_speed":1,"energy_source":{"type":"void"},
            "collision_box":[[-1.4,-1.4],[1.4,1.4]],
            "fluid_boxes":[storage("output",-1),storage("output",1)]
        }},
        "recipe":{"split":{
            "category":"crafting","energy_required":1,"ingredients":[],
            "results":[
                {"type":"fluid","name":"steam","temperature":165,"amount":1,"fluidbox_index":1},
                {"type":"fluid","name":"steam","temperature":165,"amount":3,"fluidbox_index":2}
            ]
        }}
    });
    let ports = FluidPortRegistry::from_raw_dump(&raw);
    let mut runtime = Runtime::new();
    runtime
        .install_context("test".into(), PrototypeStore::load(&raw).unwrap())
        .unwrap();
    runtime.set_active_context(Some("test".into()));
    let new = runtime
        .dispatch(AppMessage::Application(ApplicationAction::NewProject {
            name: "steam".into(),
        }))
        .unwrap()
        .created;
    let (project, factory) = (new.projects[0], new.factories[0]);
    let add = |action| AppMessage::Factory {
        project,
        factory,
        action,
    };
    let mechanism = NewMechanic::new(MechanicKind::Recipe)
        .with(MechanicAction::Select(SelectionEdit::Recipe(
            "split".into(),
        )))
        .with(MechanicAction::Select(SelectionEdit::Machine("m".into())));
    let row = runtime
        .dispatch(AppMessage::edit(project, factory, mechanism.at(None)))
        .unwrap()
        .created
        .mechanics[0];
    runtime
        .dispatch(AppMessage::edit(
            project,
            factory,
            ScopeAction::SetStrictSource { strict: true },
        ))
        .unwrap();
    let steam = DualVar::Fluid {
        name: "steam".into(),
        temperature: Temperature::from(165).point(),
    };
    runtime
        .dispatch(add(FactoryAction::Table(TableAction::Target(
            TargetAction::Add {
                id: None,
                flow: steam.clone(),
                amount: 4.,
            },
        ))))
        .unwrap();
    let snapshot = runtime.solve_snapshot_inputs(project, factory).unwrap();
    let (result, game) = snapshot.solve_with_environment().unwrap();
    let demand = ProductionDemand::from_snapshot(&snapshot, &result, &ports, &game).unwrap();
    let boundary = demand.boundary([row]).unwrap();
    let flow = boundary.flows.iter().find(|f| f.flow == steam).unwrap();
    assert!((flow.output - 4.).abs() < 1e-9);
    assert_eq!(flow.input, 0.);
    let error = demand
        .production_plan(&crate::LayoutOptions::default())
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("split") && error.contains("steam") && error.contains("多个独立储槽"),
        "{error}"
    );
    assert_eq!(demand.boundary([row]).unwrap(), boundary);
}
