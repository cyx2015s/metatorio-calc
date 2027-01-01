//! Deterministic input shared by both frame drivers. The desktop does not
//! evaluate a second implementation of the edits or the undo/redo rules.
use metatorio_core::PlanColumn;
use metatorio_core::{
    BoilerMechanic, DualVar, Fuel, IdWithQuality, LocalActivity, Location, ProcessMechanic,
    RecipeMechanic, Resource, Temperature,
};
use metatorio_factorio_catalog::preset::{MechanicAction, ModuleAction, TemperatureEdit};
use metatorio_factorio_model::{
    ExternalInput, ExternalInputId, FactoryId, FlowTarget, MechanicId, ProductionEntry, ProjectId,
    TargetId,
};
use metatorio_factorio_project::{
    AppDocument, AppMessage, FactoryDocument, FactorySettings, HistoryAction, MechanicListAction,
    ProjectDocument, ProjectSettings, ScopeAction,
};

fn item(id: &str) -> IdWithQuality {
    IdWithQuality::new(id, "normal")
}

/// A small, editable project, including a located recipe and a two-leg
/// delivery. Source material and rocket capacity are explicit purchases.
pub fn demo() -> AppDocument {
    let mut document = document(7);
    let project = &mut document.projects[0];
    let f = &mut project.scopes[0];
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
        })
        .into();
    }
    f.external_inputs.push(ExternalInput {
        id: ExternalInputId(17),
        flow: DualVar::item(item("copper-ore")).into(),
        penalty: 1.,
    });
    for (i, product) in ["steel-plate", "iron-gear-wheel", "electronic-circuit"]
        .into_iter()
        .enumerate()
    {
        f.targets.push(FlowTarget {
            id: TargetId(18 + i as u64),
            flow: DualVar::item(item(product)).into(),
            amount: 2.,
        });
    }
    let origin = Location::planet("nauvis");
    let destination = Location::planet("fulgora");
    let move_item = |process, location| {
        PlanColumn::placed(
            LocalActivity::process(ProcessMechanic {
                process,
                peer: Some(Location::space()),
                item: Some(item("iron-plate")),
                ..Default::default()
            }),
            Some(location),
        )
    };
    let local = |index: usize| {
        PlanColumn::placed(
            f.mechanics[index].mechanic.activity.clone(),
            Some(origin.clone()),
        )
    };
    let mut u = FactoryDocument {
        id: FactoryId(21),
        discover_sites: true,
        name: "Nauvis → Fulgora".into(),
        strict_source: true,
        mechanics: [
            local(0),
            local(1),
            move_item(metatorio_core::process::orbital_export(), origin.clone()),
            move_item(metatorio_core::process::orbital_drop(), destination.clone()),
        ]
        .into_iter()
        .enumerate()
        .map(|(i, mechanic)| ProductionEntry {
            id: MechanicId(22 + i as u64),
            enabled: true,
            mechanic,
        })
        .collect(),
        targets: vec![
            FlowTarget {
                id: TargetId(26),
                flow: f.targets[0].flow.at_default(Some(&destination)),
                amount: 1.,
            },
            FlowTarget {
                id: TargetId(27),
                flow: f.targets[1].flow.at_default(Some(&origin)),
                amount: 60.,
            },
        ],
        external_inputs: f
            .external_inputs
            .iter()
            .enumerate()
            .map(|(i, input)| ExternalInput {
                id: ExternalInputId(28 + i as u64),
                flow: input.flow.at_default(Some(&origin)),
                penalty: input.penalty,
            })
            .collect(),
        ..Default::default()
    };
    u.external_inputs.push(ExternalInput {
        id: ExternalInputId(34),
        flow: Resource::new(origin, DualVar::rocket_weight()),
        penalty: 0.,
    });
    project.scopes.push(u);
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
            .map(|i| ProductionEntry {
                id: MechanicId(10 + i as u64),
                enabled: true,
                mechanic: if i == 0 {
                    boiler.clone()
                } else {
                    furnace.clone()
                }
                .into(),
            })
            .collect(),
        strict_source: true,
        targets: vec![
            FlowTarget {
                id: TargetId(3),
                flow: DualVar::item(item("iron-plate")).into(),
                amount: 10.,
            },
            FlowTarget {
                id: TargetId(4),
                flow: fluid("steam", 165.into()).into(),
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
            flow: flow.into(),
            penalty,
        })
        .collect(),
        ..Default::default()
    };
    AppDocument {
        projects: vec![ProjectDocument {
            scopes: vec![factory],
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
