use super::*;
use crate::validate::{MechanicOptions, MechanicPicker, validate_mechanic_site};
use metatorio_core::IdWithQuality;
use metatorio_data::store::{PrototypeGroup, PrototypeStore};
use metatorio_factorio_catalog::preset::MechanicAction;
use metatorio_factorio_catalog::preset::SelectionEdit;
use metatorio_factorio_catalog::prototype::{DeviceControls, EQUIPMENT, EditorTarget, Inlet};
use serde_json::json;

#[test]
fn every_kind_can_be_created_and_its_active_roles_are_editable() {
    for kind in MechanicKind::ALL {
        let row = kind.defaults().unwrap();
        let fields = &form(kind).unwrap().selectors;
        assert!(!fields.is_empty(), "{kind:?}");
        if let Some(required) = form(kind).unwrap().required_selection {
            assert_eq!(fields[0].role, required);
        }
        for role in PrototypeRole::on(row) {
            assert_eq!(
                fields.iter().filter(|s| s.role == role).count(),
                1,
                "{kind:?} {role:?}"
            );
        }
    }
    assert!(form(MechanicKind::Unsupported).is_none());
}

#[test]
fn each_reference_reads_the_live_slot_and_constructs_a_typed_edit() {
    let item = IdWithQuality::new("cargo", "rare");
    let route = metatorio_core::LocalActivity::process(metatorio_core::ProcessMechanic {
        process: metatorio_core::process::orbital_export(),
        item: Some(item.clone()),
        peer: Some(Location::space()),
        ..Default::default()
    });
    let pump = metatorio_core::LocalActivity::from(metatorio_core::process::offshore::Choice {
        machine: "pump".into(),
        tile: "lake".into(),
    });
    let rows = MechanicKind::ALL
        .into_iter()
        .map(|kind| kind.defaults().unwrap())
        .chain([route.components(), pump.components()]);
    for content in rows {
        let form = form(content.kind).unwrap();
        let row = ReadRow {
            id: MechanicId(2),
            enabled: true,
            location: None,
            content,
        };
        let actual = serde_json::to_value(row.editor_row()).unwrap();
        // A selector retained from a different row must not decompose
        // a provider tuple or write an absent prototype column.
        for field in forms().iter().flat_map(|f| &f.selectors) {
            let offered = PrototypeRole::on(content).any(|role| role == field.role);
            assert_eq!(
                field.reference(row.content).is_some(),
                offered && field.role != PrototypeRole::Process,
                "{:?} {:?}",
                form.kind,
                field.role,
            );
        }
        for role in PrototypeRole::on(content) {
            let field = form.selectors.iter().find(|s| s.role == role).unwrap();
            let role = serde_json::to_value(field.role).unwrap();
            let name = role.as_str().unwrap();
            let expected = &actual["mechanic"][name];
            let (before, after) = match field.reference(row.content) {
                None => {
                    assert_eq!(field.role, PrototypeRole::Process);
                    continue;
                }
                Some(Reference::Name(current, write)) => (json!(current), write("fresh".into())),
                Some(Reference::Graded(current, write)) => (json!(current), write(item.clone())),
            };
            assert_eq!(before, *expected);
            let edit = serde_json::to_value(after).unwrap();
            let answer = if expected.is_string() {
                json!("fresh")
            } else {
                json!(item)
            };
            assert_eq!(
                edit,
                json!({"select":{"role":name,"value":answer}}),
                "{:?} {name}",
                form.kind
            );
            serde_json::from_value::<MechanicAction>(edit).unwrap();
        }
    }
}

fn catalog() -> PrototypeStore {
    PrototypeStore::load(&json!({
        "quality":{"normal":{"level":0}},
        "assembling-machine":{"mill":{"crafting_speed":1,"energy_source":{"type":"void"}}},
        "mining-drill":{"miner":{"mining_speed":1,"energy_source":{"type":"void"}}},
        "reactor":{
            "script":{"consumption":"1MW","energy_source":{"type":"void"},"heat_buffer":{"connections":[]}},
            "heat":{"consumption":"1MW","energy_source":{"type":"void"},
                "heat_buffer":{"connections":[{"position":[0,1],"direction":"south"}]}}
        },
        "burner-generator":{"wheel":{"max_power_output":"10MW",
            "burner":{"type":"burner","fuel_inventory_size":1,"fuel_categories":["chemical"]},
            "energy_source":{"type":"electric","usage_priority":"secondary-output"}}},
        "generator":{"engine":{"fluid_box":{"filter":"steam"},"maximum_temperature":500}},
        "boiler":{
            "inside":{"fluid_box":{"filter":"water"},"energy_source":{"type":"void"},
                "energy_consumption":"1MW","mode":"heat-fluid-inside"},
            "pipe":{"fluid_box":{"filter":"water"},"energy_source":{"type":"heat","min_working_temperature":320},
                "energy_consumption":"1MW","mode":"output-to-separate-pipe"}
        },
        "fusion-reactor":{"fusion":{"energy_source":{"type":"electric"},"burner":{"fuel_inventory_size":1,"fuel_categories":["fusion"]}}},
        "fusion-generator":{"fusion-engine":{"energy_source":{"type":"electric","output_flow_limit":"50MW"},
            "input_fluid_box":{"filter":"plasma"},"output_fluid_box":{"filter":"hot"}}},
        "solar-panel":{"panel":{"production":"60kW"}},
        "tile":{"lava":{"destroys_dropped_items":true},"floor":{}},
        "accumulator":{"cell":{"energy_source":{"type":"electric","buffer_capacity":"5MJ"}}}
    })).unwrap()
}

#[test]
fn device_picker_and_edit_accept_exactly_the_physical_family() {
    use MechanicKind::*;
    let store = catalog();
    let expected = [
        (Recipe, &["mill"][..]),
        (Mining, &["miner"][..]),
        (Generator, &["engine", "wheel"][..]),
        (Boiler, &["inside", "pipe"][..]),
        (Reactor, &["heat"][..]),
        (Solar, &["panel"][..]),
        (FusionGenerator, &["fusion-engine"][..]),
        (FusionReactor, &["fusion"][..]),
    ];
    assert_eq!(EQUIPMENT.len(), expected.len());
    for (kind, accepted) in expected {
        let Some(MechanicOptions::Prototype {
            role: PrototypeRole::Machine,
            names,
            ..
        }) = MechanicPicker::Prototype(PrototypeRole::Machine)
            .options(&store, kind.defaults().unwrap())
            .unwrap()
        else {
            panic!("no picker for {kind:?}");
        };
        assert_eq!(names, accepted, "{kind:?}");
        for entity in store.group(PrototypeGroup::Entity) {
            let name = entity.name.as_str();
            let action = MechanicAction::Select(SelectionEdit::Machine(IdWithQuality::from(name)));
            assert_eq!(
                validate_mechanic_site(&store, kind.defaults().unwrap(), &action).is_ok(),
                accepted.contains(&name),
                "{kind:?} {name}"
            );
        }
    }
    assert!(store.entity("script").is_some());
    assert!(
        MechanicPicker::Prototype(PrototypeRole::Machine)
            .options(&store, Process.defaults().unwrap())
            .is_err()
    );
    let test = |kind: MechanicKind, role, group, name| {
        let selector = form(kind)
            .unwrap()
            .selectors
            .iter()
            .find(|s| s.role == role)
            .unwrap();
        let admitted = selector
            .picker
            .and_then(|p| p.options(&store, kind.defaults().unwrap()).unwrap());
        selector.accepts(store.get(group, name).unwrap())
            && admitted.is_none_or(|o| matches!(o, MechanicOptions::Prototype {names, ..} if names.iter().any(|n| n == name)))
    };
    assert!(test(
        TileDispose,
        PrototypeRole::Tile,
        PrototypeGroup::Tile,
        "lava"
    ));
    assert!(!test(
        TileDispose,
        PrototypeRole::Tile,
        PrototypeGroup::Tile,
        "floor"
    ));
    assert!(test(
        Solar,
        PrototypeRole::Accumulator,
        PrototypeGroup::Entity,
        "cell"
    ));
    assert!(!test(
        Solar,
        PrototypeRole::Accumulator,
        PrototypeGroup::Entity,
        "panel"
    ));
}

#[test]
fn a_selected_device_can_disable_part_of_a_layout_without_dropping_the_role() {
    use MechanicKind::*;
    let store = catalog();
    let limits = |kind: MechanicKind, name: &str| {
        let machine = IdWithQuality::from(name);
        let mut row = kind.defaults().unwrap();
        row.machine = Some(&machine);
        let native = DeviceControls::for_row(&store, row);
        let ipc = EditorTarget::Device { kind, fluid: None }
            .facts(&store, name)
            .unwrap()
            .controls
            .unwrap();
        assert_eq!(
            serde_json::to_value(&native).unwrap(),
            serde_json::to_value(&ipc).unwrap()
        );
        native
    };
    let a = limits(Generator, "wheel");
    assert!(a.converted_fuel && !a.fluid && !a.input && a.fuel.is_none());
    let b = limits(Generator, "engine");
    assert!(!b.converted_fuel && b.fluid && b.input && !b.output);
    assert_eq!(b.fixed_fluid.as_deref(), Some("steam"));
    assert_eq!(a.fixed_fluid, None);
    assert!(form(Reactor).unwrap().allows_fluid_fuel);
    assert!(!form(FusionReactor).unwrap().allows_fluid_fuel);
    let hot = limits(Boiler, "inside");
    assert!(hot.fluid && hot.input && hot.output && hot.heat.is_none());
    let pipe = limits(Boiler, "pipe");
    assert!(pipe.input && !pipe.output && pipe.heat == Some(320.));
    let fusion = limits(FusionReactor, "fusion");
    assert_eq!(fusion.fuel, Some(Inlet::Item));
    assert!(!fusion.input && !fusion.output && fusion.heat.is_none());
    assert!(limits(FusionGenerator, "fusion-engine").input);
}
