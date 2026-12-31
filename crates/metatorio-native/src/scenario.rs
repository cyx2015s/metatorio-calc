//! Deterministic input shared by both frame drivers. The desktop does not
//! evaluate a second implementation of the edits or the undo/redo rules.
use metatorio_core::{
    BoilerMechanic, DualVar, Fuel, IdWithQuality, LocalActivity, RecipeMechanic, Temperature,
};
use metatorio_runtime::*;

fn item(id: &str) -> IdWithQuality {
    IdWithQuality::new(id, "normal")
}

/// A small, editable project, including a located recipe and a two-leg
/// delivery. Source material and rocket capacity are explicit purchases.
pub fn demo() -> AppDocument {
    use metatorio_core::{
        LocalLocatedMechanic, LocatedDualVar, LocatedMechanic, Location, OrbitalCargoMechanic,
    };
    use metatorio_runtime::document::LocatedExternalInput;

    let mut document = document(7);
    let project = &mut document.projects[0];
    let f = project.factories_mut().next().unwrap();
    f.name = "冶炼与电路".into();
    for (row, (recipe, machine)) in f.mechanics[2..].iter_mut().zip([
        ("copper-plate", "electric-furnace"),
        ("steel-plate", "electric-furnace"),
        ("iron-gear-wheel", "assembling-machine-2"),
        ("copper-cable", "assembling-machine-2"),
        ("electronic-circuit", "assembling-machine-2"),
    ]) {
        row.mechanic = LocalActivity::recipe(RecipeMechanic {
            recipe: item(recipe),
            machine: item(machine),
            ..Default::default()
        });
    }
    f.external_inputs.push(ExternalInput {
        id: ExternalInputId(17),
        flow: DualVar::item(item("copper-ore")),
        penalty: 1.,
    });
    for (i, product) in ["steel-plate", "iron-gear-wheel", "electronic-circuit"]
        .into_iter()
        .enumerate()
    {
        f.targets.push(FlowTarget {
            id: TargetId(18 + i as u64),
            flow: DualVar::item(item(product)),
            amount: 2.,
        });
    }
    let origin = Location::planet("nauvis");
    let destination = Location::planet("fulgora");
    let cargo = |transport, location: Location| OrbitalCargoMechanic {
        platform: metatorio_core::Location::space(),
        transport,
        location,
        item: item("iron-plate"),
    };
    let local = |index: usize| {
        LocatedMechanic::Local(LocalLocatedMechanic {
            location: origin.clone(),
            mechanic: f.mechanics[index].mechanic.clone(),
        })
    };
    let mut u = UniverseDocument {
        id: UniverseId(21),
        name: "Nauvis → Fulgora".into(),
        strict_source: true,
        mechanics: [
            local(0),
            local(1),
            LocatedMechanic::Cargo(cargo(
                metatorio_core::Transport::RocketExport,
                origin.clone(),
            )),
            LocatedMechanic::Cargo(cargo(
                metatorio_core::Transport::OrbitalDrop,
                destination.clone(),
            )),
        ]
        .into_iter()
        .enumerate()
        .map(|(i, mechanic)| UniverseMechanicEntry {
            id: MechanicId(22 + i as u64),
            enabled: true,
            mechanic,
        })
        .collect(),
        targets: vec![
            FlowTarget {
                id: TargetId(26),
                flow: LocatedDualVar::new(destination, f.targets[0].flow.clone()),
                amount: 1.,
            },
            FlowTarget {
                id: TargetId(27),
                flow: LocatedDualVar::new(origin.clone(), f.targets[1].flow.clone()),
                amount: 60.,
            },
        ],
        external_inputs: f
            .external_inputs
            .iter()
            .enumerate()
            .map(|(i, input)| LocatedExternalInput {
                id: ExternalInputId(28 + i as u64),
                flow: LocatedDualVar::new(origin.clone(), input.flow.clone()),
                penalty: input.penalty,
            })
            .collect(),
        ..Default::default()
    };
    u.external_inputs.push(LocatedExternalInput {
        id: ExternalInputId(34),
        flow: LocatedDualVar::new(origin, DualVar::rocket_weight()),
        penalty: 0.,
    });
    project.scopes.push(u.into());
    document
}

pub fn document(rows: usize) -> AppDocument {
    assert!(rows >= 3);
    let fluid = |name: &str, t: Temperature| DualVar::fluid(name.into(), t.point());
    let furnace = LocalActivity::recipe(RecipeMechanic {
        recipe: item("iron-plate"),
        machine: item("electric-furnace"),
        ..Default::default()
    });
    let boiler = LocalActivity::boiler(BoilerMechanic {
        boiler: item("boiler"),
        fluid: "water".into(),
        temperature: Some(15.into()),
        fuel: Some(Fuel::Item { item: item("coal") }),
        ..Default::default()
    });
    let factory = FactoryDocument {
        id: FactoryId(2),
        name: "铁板与蒸汽".into(),
        settings: FactorySettings {
            planet: Some("nauvis".into()),
            ..Default::default()
        },
        mechanics: (0..rows)
            .map(|i| MechanicEntry {
                id: MechanicId(10 + i as u64),
                enabled: true,
                mechanic: if i == 0 {
                    boiler.clone()
                } else {
                    furnace.clone()
                },
            })
            .collect(),
        strict_source: true,
        targets: vec![
            FlowTarget {
                id: TargetId(3),
                flow: DualVar::item(item("iron-plate")),
                amount: 10.,
            },
            FlowTarget {
                id: TargetId(4),
                flow: fluid("steam", 165.into()),
                amount: 60.,
            },
        ],
        external_inputs: [
            (DualVar::item(item("iron-ore")), 1.),
            (DualVar::item(item("coal")), 1.),
            (DualVar::electricity(), 1e-6),
            (fluid("water", 15.into()), 0.),
            (fluid("water", 35.into()), 0.),
        ]
        .into_iter()
        .enumerate()
        .map(|(i, (flow, penalty))| ExternalInput {
            id: ExternalInputId(5 + i as u64),
            flow,
            penalty,
        })
        .collect(),
        ..Default::default()
    };
    AppDocument {
        projects: vec![ProjectDocument {
            scopes: vec![factory.into()],
            id: ProjectId(1),
            name: "冶炼试验线".into(),
            settings: ProjectSettings {
                all_accessible: true,
                ..Default::default()
            },
            ..Default::default()
        }],
        ..Default::default()
    }
}

pub fn cycle(rows: usize, round: usize) -> [(&'static str, AppMessage); 5] {
    let even = round.is_multiple_of(2);
    let edit = |action| AppMessage::edit(ProjectId(1), FactoryId(2), action);
    [
        (
            "temperature",
            edit(ScopeAction::Mechanic {
                mechanic: MechanicId(10),
                action: MechanicAction::SetTemperature(TemperatureEdit::Input(Some(
                    Temperature::from(if even { 35 } else { 15 }),
                ))),
            }),
        ),
        (
            "enabled",
            edit(ScopeAction::MechanicList(MechanicListAction::SetEnabled {
                mechanic: MechanicId(9 + rows as u64),
                enabled: !even,
            })),
        ),
        (
            "modules",
            edit(ScopeAction::Mechanic {
                mechanic: MechanicId(11),
                action: MechanicAction::Module(ModuleAction::SetModuleSlot {
                    slot: 0,
                    module: even.then(|| item("speed-module")),
                }),
            }),
        ),
        (
            "undo",
            AppMessage::History {
                project: None,
                action: HistoryAction::Undo,
            },
        ),
        (
            "redo",
            AppMessage::History {
                project: None,
                action: HistoryAction::Redo,
            },
        ),
    ]
}
