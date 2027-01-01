use super::*;

fn read(world: &World, entity: Entity) -> LocalActivity {
    query(world, entity).unwrap().to_activity().unwrap()
}
use metatorio_data::store::PrototypeStore;
use serde_json::{Value, json};

// Choose a distinct non-default value for each native field independently
// of the component schema. In particular, equal Rust types cannot be swapped.
fn sample(kind: MechanicKind) -> LocalActivity {
    let mut wire = serde_json::to_value(kind.default_activity().unwrap()).unwrap();
    if kind == MechanicKind::Boiler {
        wire["heat_temperature"] = json!(581.75);
    }
    for (key, value) in wire.as_object_mut().unwrap() {
        *value = match key.as_str() {
            "type" | "heat_temperature" => continue,
            "tile" | "resource" | "fluid" => json!(key),
            "neighbours" => json!(2),
            "launch" => json!({"silo":"silo"}),
            "process" => json!({"provider":"owner","id":"sort","revision":3}),
            "temperature" => json!(-4),
            "output_temperature" => json!(212),
            "fuel" => json!({"kind":"fluid","fluid":"steam","temperature":121}),
            "module_config" => json!({
                "modules":[{"id":"speed","quality":"rare"}],
                "beacons":[{"beacon":{"id":"tower","quality":"epic"},"share":1.75,
                            "modules":[[{"id":"eco","quality":"normal"},2]]}]
            }),
            _ if value.get("quality").is_some() => json!({"id":key,"quality":"rare"}),
            other => panic!("missing sample for {kind:?}.{other}"),
        };
    }
    serde_json::from_value(wire).unwrap()
}

#[test]
fn every_native_pair_round_trips_with_no_stale_columns() {
    let mut world = World::default();
    let e = world.spawn();
    let samples = MechanicKind::ALL.map(sample);
    for first in &samples {
        for next in &samples {
            write(&mut world, e, first);
            write(&mut world, e, next);
            assert_eq!(query(&world, e).unwrap(), next.components());
            assert_eq!(read(&world, e), *next);
            let empty = next.kind().default_activity().unwrap();
            write(&mut world, e, &empty);
            assert_eq!(read(&world, e), empty);
        }
    }
}

#[test]
fn complete_role_installation_repairs_the_same_kind_without_replacing_the_entity() {
    #[derive(Clone, Debug, PartialEq)]
    struct Extension(u32);

    let mut world = World::default();
    let id = world.spawn();
    let fields = MechanicKind::Recipe.defaults().unwrap();
    write_components(&mut world, id, fields);
    world.insert(id, Extension(42));
    world.remove::<Machine>(id);
    world.insert(id, OutputTemperature(None));
    let pinned = world.clone();

    write_components(&mut world, id, fields);
    assert_eq!(query(&world, id), Some(fields));
    assert_eq!(world.get::<Extension>(id), Some(&Extension(42)));
    assert!(pinned.get::<Machine>(id).is_none());
    assert!(pinned.get::<OutputTemperature>(id).is_some());
    assert!(pinned.same_components::<Extension>(&world));
}

#[test]
fn typed_columns_are_authoritative_and_can_be_queried_without_an_enum() {
    let mut world = World::default();
    let craft = world.spawn();
    let drill = world.spawn();
    let solar = world.spawn();
    write(&mut world, craft, &sample(MechanicKind::Recipe));
    write(&mut world, drill, &sample(MechanicKind::Mining));
    write(&mut world, solar, &sample(MechanicKind::Solar));
    let recipients = world
        .iter::<InstalledModules>()
        .filter(|(entity, _)| world.get::<Machine>(*entity).is_some())
        .count();
    assert_eq!(recipients, 2);
    assert_eq!(world.iter::<Machine>().count(), 3);
    assert_eq!(world.iter::<Recipe>().count(), 1);
    assert_eq!(world.iter::<Accumulator>().count(), 1);
    assert_eq!(world.iter::<LocalActivity>().count(), 0);

    // A direct column edit, independent of the projection path.
    world.get_mut::<Machine>(craft).unwrap().0.id = "other".into();
    world
        .get_mut::<InstalledModules>(craft)
        .unwrap()
        .edit()
        .modules
        .clear();
    world.get_mut::<FuelSlot>(craft).unwrap().0 = None;
    let fields = query(&world, craft).unwrap();
    assert_eq!(fields.fuel, Some(&None));
    assert_eq!(query(&world, solar).unwrap().fuel, None);
    assert_eq!(fields.references().machine.unwrap().id, "other");
    let wire = serde_json::to_value(read(&world, craft)).unwrap();
    assert_eq!(wire["machine"]["id"], "other");
    assert_eq!(wire["recipe"]["id"], "recipe");
    assert_eq!(wire["module_config"]["modules"], json!([]));
    assert_eq!(wire["module_config"]["beacons"][0]["share"], 1.75);
    assert_eq!(wire["fuel"], Value::Null);
    assert_eq!(read(&world, drill), sample(MechanicKind::Mining));
}

#[test]
fn role_queries_resolve_current_prototypes_without_erasing_inactive_values() {
    let mut world = World::default();
    let e = world.spawn();
    let row = sample(MechanicKind::Boiler);
    write(&mut world, e, &row);
    let fields = query(&world, e).unwrap();
    let exchanger = PrototypeStore::load(&json!({"boiler":{"boiler":{
        "mode":"output-to-separate-pipe",
        "energy_source":{"type":"heat","min_working_temperature":575.5}
    }}}))
    .unwrap();
    let thermal = PrototypeStore::load(&json!({"boiler":{"boiler":{
        "energy_source":{"type":"fluid","fluid_box":{"filter":"steam"}}
    }}}))
    .unwrap();
    let slots = fields.temperature_fields(Some(&exchanger));
    assert_eq!(slots.input, Some(&Some((-4).into())));
    assert_eq!(slots.heat, Some((&Some(581.75), 575.5)));
    assert_eq!(slots.output, None);
    assert_eq!(slots.fuel, None);
    let slots = fields.temperature_fields(Some(&thermal));
    assert_eq!(slots.output, Some(&Some(212.into())));
    assert_eq!(slots.fuel, Some(&Some(121.into())));
    assert_eq!(slots.heat, None);
    assert_eq!(read(&world, e), row);
}

#[test]
fn invalid_composition_cannot_be_serialized_and_switching_preserves_other_roles() {
    #[derive(Clone)]
    struct Location;
    let mut world = World::default();
    let e = world.spawn();
    world.insert(e, Location);
    write(&mut world, e, &sample(MechanicKind::Recipe));
    world.insert(e, OutputTemperature(None));
    assert!(query(&world, e).unwrap().to_activity().is_none());
    world.remove::<OutputTemperature>(e);
    world.remove::<Machine>(e);
    assert!(query(&world, e).unwrap().to_activity().is_none());
    let heat = sample(MechanicKind::FluidHeat);
    write(&mut world, e, &heat);
    assert_eq!(read(&world, e), heat);
    assert!(world.get::<Location>(e).is_some());
    assert!(world.get::<Recipe>(e).is_none());
    assert!(world.get::<FuelSlot>(e).is_none());
    assert!(world.get::<InstalledModules>(e).is_none());
    assert!(world.despawn(e));
    assert!(world.get::<Location>(e).is_none());
    assert!(world.get::<MechanicKind>(e).is_none());
    let other = world.spawn();
    assert!(query(&world, e).is_none());
    assert!(query(&world, other).is_none());
    assert!(world.get::<InputTemperature>(other).is_none());
}
