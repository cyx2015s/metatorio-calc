//! An explicitly selected input must be one that the device can use.
use super::*;
use MechanicAction::{SetFluid, SetMachine, SetResource};
use analysis::AnalysisScope::{self, Factory, Universe};

fn game(row: Value) -> Runtime {
    let mut rt = Runtime::from_document(document(row, true)).unwrap();
    let store = PrototypeStore::load(&json!({
        "quality":{"normal":{"level":0}},
        "item":{"part":{},"mill":{}},
        "assembling-machine":{"mill":{"crafting_speed":1, "energy_source":{"type":"void"},
            "minable":{"mining_time":0.2,"result":"mill"}}},
        "mining-drill":{
            "drill":{"mining_speed":1,"energy_source":{"type":"void"},"resource_categories":["custom-ore"]},
            "unlisted":{"mining_speed":1,"energy_source":{"type":"void"}}
        },
        "resource":{
            "modded-node":{"category":"custom-ore","minable":{"mining_time":1,"result":"part"}},
            "bare":{"minable":{"mining_time":1,"result":"part"}}
        },
        "fluid":{"water":{"default_temperature":15},"steam":{"default_temperature":15,"max_temperature":500}},
        "generator":{"engine":{"fluid_box":{"filter":"steam"},"maximum_temperature":500},
            "unfiltered-engine":{"maximum_temperature":500}},
        "boiler":{"heater":{"fluid_box":{"filter":"water"},"energy_source":{"type":"void"},
            "energy_consumption":"1MW","mode":"heat-fluid-inside"}}
    })).unwrap();
    rt.install_context("game".into(), store);
    rt
}

fn edit(target: AnalysisScope, action: MechanicAction) -> AppMessage {
    match target {
        Factory(factory) => AppMessage::Factory {
            project: P,
            factory,
            action: FactoryAction::Mechanic {
                mechanic: MechanicId(4),
                action,
            },
        },
        Universe(universe) => AppMessage::Universe {
            project: P,
            universe,
            action: UniverseAction::Mechanic {
                mechanic: MechanicId(5),
                action,
            },
        },
    }
}

fn replace(target: AnalysisScope, kind: MechanicKind, fields: Vec<MechanicAction>) -> AppMessage {
    let row = MechanicReplacement {
        mechanic: MechanicId(if target == Factory(F) { 4 } else { 5 }),
        kind,
        fields,
    };
    match target {
        Factory(factory) => AppMessage::Factory {
            project: P,
            factory,
            action: FactoryAction::ReplaceMechanic(row),
        },
        Universe(universe) => AppMessage::Universe {
            project: P,
            universe,
            action: UniverseAction::ReplaceMechanic(row),
        },
    }
}

fn rejected(
    rt: &mut Runtime,
    target: AnalysisScope,
    kind: MechanicKind,
    name: &str,
    bad: MechanicAction,
    reason: &str,
) {
    let before = rt.state.read_snapshot();
    let machine = SetMachine(name.into());
    for command in [
        edit(target, bad.clone()),
        replace(target, kind, vec![machine.clone(), bad.clone()]),
        replace(target, kind, vec![bad, machine]),
    ] {
        let err = rt.dispatch(command).unwrap_err().to_string();
        assert!(err.contains(reason), "{err}");
        assert!(before.is_current(&rt.state));
    }
}

fn issues(rt: &Runtime, target: AnalysisScope) -> Vec<MachineIssue> {
    rt.machine_review_snapshot(P, target)
        .unwrap()
        .inspect()
        .unwrap()
        .issues
}

#[test]
fn a_dismantlable_machine_is_not_a_mining_resource() {
    let mining =
        |name| json!({"type":"mining","machine":IdWithQuality::from("drill"),"resource":name});
    for target in [Factory(F), Universe(U)] {
        let mut rt = game(mining("modded-node"));
        assert!(issues(&rt, target).is_empty());
        rejected(
            &mut rt,
            target,
            MechanicKind::Mining,
            "drill",
            SetResource("mill".into()),
            "mill",
        );
        // A reduced dump can omit both category metadata and the drill's list.
        rt.dispatch(replace(
            target,
            MechanicKind::Mining,
            vec![SetResource("bare".into()), SetMachine("unlisted".into())],
        ))
        .unwrap();
        assert!(issues(&rt, target).is_empty());

        // Loading preserves the bad reference. The user can repair and undo it.
        let mut rt = game(mining("mill"));
        assert_eq!(issues(&rt, target).len(), 1);
        rt.dispatch(edit(target, SetResource("modded-node".into())))
            .unwrap();
        assert!(issues(&rt, target).is_empty());
        rt.state.undo().unwrap();
        assert_eq!(issues(&rt, target).len(), 1);
    }
}

#[test]
fn explicit_inlets_must_agree_with_device_filters() {
    for (kind, role, machine, right, wrong) in [
        (
            MechanicKind::Generator,
            "generator",
            "engine",
            "steam",
            "water",
        ),
        (MechanicKind::Boiler, "boiler", "heater", "water", "steam"),
    ] {
        for target in [Factory(F), Universe(U)] {
            let mut rt = game(json!({"type":role,(role):IdWithQuality::from(machine)}));
            // An absent fluid uses the device's filter as before.
            assert!(issues(&rt, target).is_empty());
            rejected(
                &mut rt,
                target,
                kind,
                machine,
                SetFluid(wrong.into()),
                right,
            );
            rt.dispatch(edit(target, SetFluid(right.into()))).unwrap();
            assert!(issues(&rt, target).is_empty());
        }
    }
}

#[test]
fn switching_devices_keeps_the_explicit_fluid_available_for_repair() {
    for target in [Factory(F), Universe(U)] {
        let mut rt =
            game(json!({"type":"generator","generator":IdWithQuality::from("unfiltered-engine")}));
        rt.dispatch(edit(target, SetFluid("water".into()))).unwrap();
        assert!(issues(&rt, target).is_empty());
        rt.dispatch(edit(target, SetMachine("engine".into())))
            .unwrap();
        let scope = rt.state.read_scope(P, target).unwrap();
        assert_eq!(scope.row(0).local().unwrap().fluid.unwrap(), "water");
        assert_eq!(issues(&rt, target).len(), 1);
        rt.dispatch(edit(target, SetFluid("steam".into()))).unwrap();
        assert!(issues(&rt, target).is_empty());
        rt.state.undo().unwrap();
        assert_eq!(issues(&rt, target).len(), 1);
    }
}
