//! A whole module paste is one transaction, including all beacon rows.
use metatorio_core::beacon::BeaconLayoutStrategy;
use metatorio_core::mechanic::MechanicKind;
use metatorio_core::{BeaconConfig, IdWithQuality, ModuleConfig};
use metatorio_data::store::PrototypeStore;
use metatorio_factorio_catalog::preset::MechanicAction;
use metatorio_factorio_catalog::preset::ModuleAction;
use metatorio_factorio_catalog::preset::SelectionEdit;
use metatorio_factorio_model::{AutoBeaconPlan, FactoryId, MechanicId, ProjectId, beacon_strategy};
use metatorio_factorio_project::validate;
use metatorio_factorio_project::{
    AppDocument, AppMessage, HistoryAction, PlanningAction, RuntimeCommand, ScopeAction,
    SettingAction,
};
use metatorio_factorio_project::{
    settings::fields::{EnumerateBeacons, QualityLimit},
    state::{mechanism::InstalledModules, read::ReadSnapshot},
};
use metatorio_runtime::*;
use serde_json::json;

#[path = "../../../tests/support/dump_bytes.rs"]
mod dump_bytes;
#[path = "module_config/scalar.rs"]
mod scalar;

fn normal(name: &str) -> IdWithQuality {
    IdWithQuality::new(name, "normal")
}

fn initial_document() -> AppDocument {
    serde_json::from_value(json!({
        "projects": [{
            "id":1, "context_id":"game",
            "planning":{"enumerate_beacons":[{},{"strategy":"single-column-dense"}]},
            "factories":[{"id":2,"mechanics":[{"id":3,"mechanic":{
                "type":"recipe","recipe":normal("part"),
                "machine":{"id":"assembler","quality":"rare"}
            }}]}],
            "universes":[{"id":4,"mechanics":[
                {"id":5,"mechanic":{"type":"local","location":{"kind":"space"},"mechanic":{
                    "type":"mining","machine":{"id":"drill","quality":"rare"}
                }}},
                {"id":6,"mechanic":{"type":"orbital-drop","location":{"kind":"planet","name":"nauvis"}}}
            ]}]
        }]
    })).unwrap()
}

fn runtime() -> Runtime {
    open(initial_document())
}

fn open(document: AppDocument) -> Runtime {
    let mut rt = Runtime::from_document(document).unwrap();
    install_data(&mut rt);
    rt
}

fn install_data(rt: &mut Runtime) {
    let store = PrototypeStore::load(&json!({
        "quality": {
            "normal":{"level":0,"next":"rare"},
            "rare":{"level":1,"beacon_module_slots_bonus":1,"mining_drill_module_slots_bonus":1}
        },
        "item":{"coal":{}},
        "module":{
            "speed":{"category":"boost","effect":{"speed":0.2}},
            "red":{"category":"other","effect":{"speed":0.2}},
            "yield":{"category":"boost","effect":{"productivity":0.1}}
        },
        "recipe":{"part":{"allow_speed":true},"locked":{"allow_speed":false}},
        "assembling-machine":{
            "assembler":{"module_slots":1,"quality_affects_module_slots":true,
                "module_slots_quality_bonus":{"rare":1},
                "allowed_module_categories":["boost"],"allowed_effects":["speed"]},
            "sealed":{"module_slots":2,"effect_receiver":{"uses_module_effects":false,"uses_beacon_effects":false}}
        },
        "mining-drill":{
            "drill":{"module_slots":1,"quality_affects_module_slots":true,
                "allowed_module_categories":["boost"],"allowed_effects":["speed"]}
        },
        "beacon":{"other-tower":{"module_slots":2,"allowed_effects":["speed"],"allowed_module_categories":["other"]},
            "tower":{"module_slots":2,"quality_affects_module_slots":true,
            "allowed_module_categories":["boost"],"allowed_effects":["speed"]}}
    })).unwrap();
    rt.install_context("game".into(), store).unwrap();
}

fn try_offline(rt: &Runtime, edit: AppMessage) {
    // Independent edit against the same committed rows, without a game catalog.
    let mut offline = rt.state().clone();
    offline.dispatch(edit).unwrap();
}

fn config() -> ModuleConfig {
    let tower = BeaconConfig {
        beacon: normal("tower"),
        count: 2,
        share: 1.5,
        modules: vec![
            (normal("speed"), 2),
            (normal("speed"), 2),
            (normal("speed"), 0),
        ],
    };
    let rare = BeaconConfig {
        beacon: IdWithQuality::new("tower", "rare"),
        modules: vec![(normal("speed"), 3)],
        ..Default::default()
    };
    ModuleConfig {
        modules: vec![normal("speed"); 2],
        beacons: vec![tower, rare],
    }
}

fn edit(row: u64, action: ModuleAction) -> AppMessage {
    let mechanic = MechanicId(row);
    if row == 3 {
        AppMessage::edit(
            ProjectId(1),
            FactoryId(2),
            ScopeAction::Mechanic {
                mechanic,
                action: MechanicAction::Module(action),
            },
        )
    } else {
        AppMessage::edit(
            ProjectId(1),
            FactoryId(4),
            ScopeAction::Mechanic {
                mechanic,
                action: MechanicAction::Module(action),
            },
        )
    }
}

fn replace(row: u64, config: ModuleConfig) -> AppMessage {
    edit(
        row,
        ModuleAction::ReplaceConfig {
            config: config.into(),
        },
    )
}

fn plan(index: usize, config: ModuleConfig) -> AppMessage {
    AppMessage::Settings {
        project: ProjectId(1),
        target: None,
        action: SettingAction::Planning(PlanningAction::EnumeratedBeaconModule {
            beacon: index,
            action: ModuleAction::ReplaceConfig {
                config: config.into(),
            },
        }),
    }
}

fn installed(rt: &Runtime) -> &ModuleConfig {
    let factory = rt.state().scope_entity(ProjectId(1), FactoryId(2)).unwrap();
    let row = rt.state().child_entity(factory, MechanicId(3)).unwrap();
    let world = rt.state().world();
    assert_eq!(world.get::<MechanicKind>(row), Some(&MechanicKind::Recipe));
    world.get::<InstalledModules>(row).unwrap().value()
}

fn assert_saved_state(rt: &Runtime, expected: &ReadSnapshot) {
    assert_eq!(
        rt.state().read_snapshot().export_document(),
        expected.export_document()
    );
}

fn reject(rt: &mut Runtime, msg: AppMessage) {
    let before = rt.state().read_snapshot();
    let history = rt.state().history_status();
    let dirty = rt.state().dirty_projects();
    let version = rt.input_version();
    assert!(
        rt.dispatch(msg.clone()).is_err(),
        "accepted invalid edit {msg:?}"
    );
    assert_eq!(rt.input_version(), version);
    assert!(before.is_current(rt.state()));
    assert_saved_state(rt, &before);
    assert_eq!(rt.state().history_status(), history);
    assert_eq!(rt.state().dirty_projects(), dirty);
}

#[test]
fn both_scopes_match_individual_edits_with_one_history_step() {
    use ModuleAction::*;
    for (row, raised) in [(3, false), (5, false), (3, true), (5, true)] {
        // A new project-wide quality ceiling invalidates both scopes.
        // With the ceiling already set, preserve the single-scope check.
        let setup = || {
            let mut doc = initial_document();
            if !raised {
                doc.projects[0].settings.quality_limit = Some("rare".into());
            }
            open(doc)
        };
        let mut rt = setup();
        let before = rt.state().read_snapshot();
        let target = config();
        let mut reference = setup();
        let mut issue = |action| reference.dispatch(edit(row, action)).unwrap();
        for (slot, m) in target.modules.iter().enumerate() {
            issue(SetModuleSlot {
                slot,
                module: Some(m.clone()),
            });
        }
        for (beacon, b) in target.beacons.iter().enumerate() {
            issue(AddBeacon {
                beacon: b.beacon.clone(),
            });
            issue(SetBeaconCount {
                beacon,
                count: b.count,
            });
            issue(SetBeaconShare {
                beacon,
                share: b.share,
            });
            for (module, (m, n)) in b.modules.iter().enumerate() {
                issue(AddBeaconModule {
                    beacon,
                    module: m.clone(),
                });
                issue(SetBeaconModuleCount {
                    beacon,
                    module,
                    count: *n,
                });
            }
        }
        let msg = replace(row, target);
        let wire = serde_json::to_string(&msg).unwrap();
        let first = rt.dispatch(serde_json::from_str(&wire).unwrap()).unwrap();
        assert!(first.changed);
        assert_eq!(first.revision, 1);
        assert_eq!(
            first
                .commands
                .iter()
                .filter(|c| matches!(c, RuntimeCommand::Recompute { .. }))
                .count(),
            if raised { 2 } else { 1 }
        );
        assert_eq!(
            first.commands.contains(&RuntimeCommand::Recompute {
                project: ProjectId(1),
                target: FactoryId(2),
            }),
            raised || row == 3
        );
        assert_eq!(
            first.commands.contains(&RuntimeCommand::Recompute {
                project: ProjectId(1),
                target: FactoryId(4),
            }),
            raised || row == 5
        );
        assert_eq!(
            rt.state()
                .setting::<QualityLimit>(ProjectId(1), None)
                .unwrap()
                .as_deref(),
            Some("rare")
        );
        assert_saved_state(&rt, &reference.state().read_snapshot());
        let after = rt.state().read_snapshot();
        let repeat = rt.dispatch(msg).unwrap();
        assert!(!repeat.changed && repeat.commands.is_empty());
        assert_eq!(repeat.revision, first.revision);
        rt.dispatch(AppMessage::History {
            project: None,
            action: HistoryAction::Undo,
        })
        .unwrap();
        assert_saved_state(&rt, &before);
        assert!(rt.state().history_status().workspace.undo.is_none());
        let mut invalid = config();
        invalid.beacons[1].share = f64::INFINITY;
        reject(&mut rt, replace(row, invalid));
        rt.dispatch(AppMessage::History {
            project: None,
            action: HistoryAction::Redo,
        })
        .unwrap();
        assert_saved_state(&rt, &after);
    }
}

#[test]
fn two_loadouts_for_one_tower_model_round_trip_on_all_recipients() {
    use ModuleAction::*;
    for (row, scope) in [(3, FactoryId(2)), (5, FactoryId(4))] {
        let mut rt = runtime();
        let mut groups = config();
        groups.modules.clear();
        groups.beacons[1] = BeaconConfig {
            beacon: normal("tower"),
            count: 1,
            share: 3.,
            modules: vec![(IdWithQuality::new("speed", "rare"), 1)],
        };
        // Already expressible as a custom planning template. Its actual
        // loadouts must survive a paste or independent hand configuration.
        rt.dispatch(plan(0, groups.clone())).unwrap();
        rt.dispatch(replace(row, groups.clone())).unwrap();
        let saved = rt.state().read_snapshot();
        let read = |rt: &Runtime| {
            rt.state()
                .read_scope(ProjectId(1), scope)
                .unwrap()
                .row(0)
                .content
                .modules
                .unwrap()
                .clone()
        };
        assert_eq!(read(&rt), groups);
        let mut reopened = open(saved.export_document());
        assert_eq!(read(&reopened), groups);
        reopened
            .dispatch(edit(row, RemoveBeacon { beacon: 1 }))
            .unwrap();
        reopened
            .dispatch(edit(
                row,
                AddBeacon {
                    beacon: normal("tower"),
                },
            ))
            .unwrap();
        reopened
            .dispatch(edit(
                row,
                SetBeaconShare {
                    beacon: 1,
                    share: 3.,
                },
            ))
            .unwrap();
        reopened
            .dispatch(edit(
                row,
                AddBeaconModule {
                    beacon: 1,
                    module: IdWithQuality::new("speed", "rare"),
                },
            ))
            .unwrap();
        reopened
            .dispatch(edit(
                row,
                SetBeaconModuleCount {
                    beacon: 1,
                    module: 0,
                    count: 1,
                },
            ))
            .unwrap();
        assert_eq!(read(&reopened), groups);
        reopened.undo().unwrap();
        assert_eq!(read(&reopened).beacons[0], groups.beacons[0]);
        assert_eq!(
            read(&reopened).beacons[1].modules,
            [(IdWithQuality::new("speed", "rare"), 0)]
        );
        reopened.redo().unwrap();
        assert_eq!(read(&reopened), groups);
    }
}

#[test]
fn tower_picker_matches_commit_for_each_grade_of_a_retained_loadout() {
    use validate::{MechanicOptions, MechanicPicker};
    for (id, scope) in [(3, FactoryId(2)), (5, FactoryId(4))] {
        let mut rt = runtime();
        rt.dispatch(replace(id, config())).unwrap();
        let options = |at: Option<usize>| {
            let store = rt.context_store(ProjectId(1)).unwrap();
            let row = rt.state().read_scope(ProjectId(1), scope).unwrap().row(0);
            MechanicPicker::Beacon { beacon: at }.options(store, row.content)
        };
        assert!(options(Some(2)).is_err());
        let Some(MechanicOptions::Beacon { choices }) = options(Some(1)).unwrap() else {
            panic!()
        };
        // Three modules fit only in the rare tower. The "other" model
        // rejects their category. Both checks apply to retained modules.
        assert_eq!(choices, vec![IdWithQuality::new("tower", "rare")]);
        let Some(MechanicOptions::Beacon { choices: all }) = options(None).unwrap() else {
            panic!()
        };
        assert_eq!(all.len(), 4);
        for value in all {
            let msg = edit(
                id,
                ModuleAction::SetBeacon {
                    beacon: 1,
                    value: value.clone(),
                },
            );
            if choices.contains(&value) {
                assert!(!rt.dispatch(msg).unwrap().changed);
            } else {
                reject(&mut rt, msg);
            }
        }
    }
}

#[test]
fn no_partial_writes_even_when_the_last_tower_is_invalid() {
    let mut rt = runtime();
    for row in [3, 5] {
        rt.dispatch(edit(
            row,
            ModuleAction::SetModuleSlot {
                slot: 0,
                module: Some(normal("speed")),
            },
        ))
        .unwrap();
        let changes: &[fn(&mut ModuleConfig)] = &[
            |c: &mut ModuleConfig| c.modules.push(normal("speed")),
            |c: &mut ModuleConfig| c.modules[1] = normal("coal"),
            |c: &mut ModuleConfig| c.modules[1] = normal("red"),
            |c: &mut ModuleConfig| c.modules[1] = normal("yield"),
            |c: &mut ModuleConfig| c.modules[1].quality = "unknown".into(),
            |c: &mut ModuleConfig| c.beacons[1].beacon = normal("tower"),
            |c: &mut ModuleConfig| c.beacons[1].beacon = normal("assembler"),
            |c: &mut ModuleConfig| c.beacons[1].share = f64::NAN,
            |c: &mut ModuleConfig| c.beacons[1].share = 0.,
            |c: &mut ModuleConfig| c.beacons[1].count = 0,
            |c: &mut ModuleConfig| c.beacons[1].count = usize::MAX,
            |c: &mut ModuleConfig| c.beacons[1].count = usize::MAX / 2,
            |c: &mut ModuleConfig| c.beacons[1].modules[0].0 = normal("red"),
            |c: &mut ModuleConfig| c.beacons[1].modules[0].0 = normal("yield"),
            |c: &mut ModuleConfig| c.beacons[1].modules[0].0 = normal("coal"),
            |c: &mut ModuleConfig| c.beacons[0].modules[2].1 = 1,
            |c: &mut ModuleConfig| c.beacons[0].modules[2].1 = usize::MAX,
        ];
        for change in changes {
            let mut invalid = config();
            change(&mut invalid);
            reject(&mut rt, replace(row, invalid));
        }
    }
    reject(&mut rt, replace(6, config()));
}

#[test]
fn single_tower_edits_observe_capacity_and_allow_repair_of_legacy_overloads() {
    use ModuleAction::*;
    let units = |count| SetBeaconCount { beacon: 0, count };
    let quantity = |module, count| SetBeaconModuleCount {
        beacon: 0,
        module,
        count,
    };
    for row in [3, 5] {
        let mut rt = runtime();
        rt.dispatch(replace(row, config())).unwrap();
        reject(&mut rt, edit(row, units(1)));
        reject(&mut rt, edit(row, units(usize::MAX)));
        reject(&mut rt, edit(row, quantity(2, 1)));
        // New rows start empty, even when all slots are already occupied.
        rt.dispatch(edit(
            row,
            AddBeaconModule {
                beacon: 0,
                module: normal("speed"),
            },
        ))
        .unwrap();
        reject(&mut rt, edit(row, quantity(3, 1)));
        rt.dispatch(edit(row, quantity(1, 0))).unwrap();
        rt.dispatch(edit(row, units(1))).unwrap();
        let mut rare = config();
        rare.beacons.remove(0);
        rt.dispatch(replace(row, rare)).unwrap();
        let downgrade = || {
            edit(
                row,
                SetBeacon {
                    beacon: 0,
                    value: normal("tower"),
                },
            )
        };
        reject(&mut rt, downgrade());
        rt.dispatch(edit(row, quantity(0, 2))).unwrap();
        rt.dispatch(downgrade()).unwrap();

        // A second tower with more slots can overflow slots × total count
        // even though each tower's own count and capacity fit separately.
        let mut huge = config();
        huge.beacons.truncate(1);
        huge.beacons[0].count = usize::MAX / 3;
        rt.dispatch(replace(row, huge)).unwrap();
        let add = AddBeacon {
            beacon: IdWithQuality::new("tower", "rare"),
        };
        reject(&mut rt, edit(row, add));
    }

    // Without prototypes the old scalar edits remain available. Reinstall
    // data with an overfilled row and repair it gradually, without clearing it.
    let mut rt = runtime();
    rt.dispatch(replace(3, config())).unwrap();
    rt.remove_context("game");
    rt.dispatch(edit(3, units(1))).unwrap();
    rt.dispatch(edit(3, quantity(0, 6))).unwrap();
    install_data(&mut rt);
    rt.dispatch(edit(3, units(2))).unwrap();
    rt.dispatch(edit(3, quantity(0, 4))).unwrap();
    reject(&mut rt, edit(3, quantity(0, 5)));
    rt.dispatch(edit(3, quantity(0, 2))).unwrap();
    assert!(!rt.dispatch(replace(3, config())).unwrap().changed);
}

#[test]
fn automatic_templates_have_one_tower_of_slots_even_for_scalar_edits() {
    let mut rt = runtime();
    let mut towers = config();
    towers.modules.clear();
    towers.beacons.truncate(1);
    towers.beacons[0].modules.truncate(1);
    let change = |beacon| AppMessage::Settings {
        project: ProjectId(1),
        target: None,
        action: SettingAction::Planning(PlanningAction::EnumeratedBeaconModule {
            beacon,
            action: ModuleAction::SetBeaconModuleCount {
                beacon: 0,
                module: 0,
                count: 3,
            },
        }),
    };
    rt.dispatch(plan(0, towers.clone())).unwrap();
    rt.dispatch(plan(1, towers)).unwrap();
    rt.dispatch(change(0)).unwrap();
    reject(&mut rt, change(1));
}

#[test]
fn legacy_plan_commands_observe_the_resolvers_actual_input_shape() {
    use BeaconLayoutStrategy::*;
    let set = |strategy, module_config| AppMessage::Settings {
        project: ProjectId(1),
        target: None,
        action: SettingAction::Planning(PlanningAction::SetEnumeratedBeacon {
            beacon: 1,
            plan: AutoBeaconPlan {
                strategy,
                module_config,
            },
        }),
    };
    let change = |action| AppMessage::Settings {
        project: ProjectId(1),
        target: None,
        action: SettingAction::Planning(PlanningAction::EnumeratedBeaconModule {
            beacon: 1,
            action,
        }),
    };
    let mut rt = runtime();
    let mut towers = config();
    towers.modules.clear();
    reject(&mut rt, set(SingleColumnDense, towers.clone()));
    towers.beacons.truncate(1);
    reject(&mut rt, set(SingleColumnDense, towers.clone()));
    try_offline(&rt, set(SingleColumnDense, towers.clone()));
    towers.beacons[0].modules.truncate(1);
    rt.dispatch(set(SingleColumnDense, towers.clone())).unwrap();
    reject(
        &mut rt,
        change(ModuleAction::AddBeacon {
            beacon: IdWithQuality::new("tower", "rare"),
        }),
    );
    reject(
        &mut rt,
        change(ModuleAction::SetModuleSlot {
            slot: 0,
            module: Some(normal("speed")),
        }),
    );

    // Same tower, two different mixes in a pre-existing custom template.
    let mut other = towers.beacons[0].clone();
    other.modules = vec![(IdWithQuality::new("speed", "rare"), 1)];
    towers.beacons.push(other);
    rt.dispatch(set(Custom, towers.clone())).unwrap();
    towers.beacons[1].share = 2.;
    rt.dispatch(plan(1, towers.clone())).unwrap();
    let store = rt.context_arc(ProjectId(1)).unwrap();
    let saved = &rt
        .state()
        .setting::<EnumerateBeacons>(ProjectId(1), None)
        .unwrap()[1];
    let resolved =
        beacon_strategy::resolve_auto_beacon_plan(&store, saved, "assembler", None).unwrap();
    assert_eq!(resolved, towers.beacons);
}

#[test]
fn new_input_is_complete_but_legacy_documents_still_have_defaults() {
    let legacy: ModuleConfig = serde_json::from_str("{}").unwrap();
    assert_eq!(legacy, ModuleConfig::default());
    for config in [
        json!({}),
        json!({"modules":[]}),
        json!({"beacons":[]}),
        json!({"modules":[],"beacons":[],"moduels":[]}),
        json!({"modules":[],"beacons":[{"beacon":normal("tower"),"count":1,"modules":[]}]}),
        json!({"modules":[],"beacons":[{"beacon":normal("tower"),"count":1,"modules":[],"share":1,"extra":1}]}),
    ] {
        assert!(
            serde_json::from_value::<ModuleAction>(json!({"replace-config":{"config":config}}))
                .is_err()
        );
    }
}

#[test]
fn no_data_allows_only_identical_or_empty_replacements() {
    let mut offline = runtime();
    offline.dispatch(replace(3, config())).unwrap();
    offline.remove_context("game");
    let equal = offline.dispatch(replace(3, config())).unwrap();
    assert!(!equal.changed);
    reject(&mut offline, replace(5, config()));
    assert!(
        offline
            .dispatch(replace(3, ModuleConfig::default()))
            .unwrap()
            .changed
    );
}

#[test]
fn planning_templates_have_towers_but_no_machine_or_recipe() {
    let mut rt = runtime();
    reject(&mut rt, plan(0, config()));
    let mut towers = config();
    towers.modules.clear();
    rt.dispatch(plan(0, towers.clone())).unwrap();
    reject(&mut rt, plan(1, towers.clone()));
    towers.beacons.truncate(1);
    reject(&mut rt, plan(1, towers.clone()));
    towers.beacons[0].modules.truncate(1);
    rt.dispatch(plan(1, towers)).unwrap();
}

#[test]
fn switching_to_automatic_layout_must_not_discard_custom_towers_or_extra_modules() {
    use BeaconLayoutStrategy::*;
    let switch = |strategy| AppMessage::Settings {
        project: ProjectId(1),
        target: None,
        action: SettingAction::Planning(PlanningAction::SetEnumeratedBeaconStrategy {
            beacon: 0,
            strategy,
        }),
    };
    let mut rt = runtime();
    let mut towers = config();
    towers.modules.clear();
    rt.dispatch(plan(0, towers.clone())).unwrap();
    // The old automatic resolver would silently ignore the second row.
    reject(&mut rt, switch(SingleColumnDense));
    towers.beacons.truncate(1);
    rt.dispatch(plan(0, towers.clone())).unwrap();
    // Four modules fit across two towers but not in one automatic template.
    reject(&mut rt, switch(DualColumnSandwich));
    try_offline(&rt, switch(SingleColumnDense));
    towers.beacons[0].modules.truncate(1);
    rt.dispatch(plan(0, towers)).unwrap();
    let before = rt.state().read_snapshot();
    rt.dispatch(switch(SingleColumnDense)).unwrap();
    rt.dispatch(switch(DualColumnSandwich)).unwrap();
    rt.dispatch(switch(Custom)).unwrap();
    assert_saved_state(&rt, &before);
}

#[test]
fn recipe_permissions_and_receivers_belong_to_the_current_target() {
    let mut rt = runtime();
    let set = |action| {
        AppMessage::edit(
            ProjectId(1),
            FactoryId(2),
            ScopeAction::Mechanic {
                mechanic: MechanicId(3),
                action,
            },
        )
    };
    rt.dispatch(set(MechanicAction::Select(SelectionEdit::Recipe(normal(
        "locked",
    )))))
    .unwrap();
    reject(&mut rt, replace(3, config()));
    rt.dispatch(set(MechanicAction::Select(SelectionEdit::Recipe(normal(
        "part",
    )))))
    .unwrap();
    rt.dispatch(set(MechanicAction::Select(SelectionEdit::Machine(normal(
        "sealed",
    )))))
    .unwrap();
    let mut modules = config();
    modules.beacons.clear();
    reject(&mut rt, replace(3, modules));
    let mut towers = config();
    towers.modules.clear();
    reject(&mut rt, replace(3, towers));
}

#[test]
fn vanilla_gear_assembler_consumes_the_committed_module_and_beacon_effects() {
    use metatorio_core::{Context, GameState};
    let source: serde_json::Value =
        serde_json::from_slice(&dump_bytes::read("data-raw-dump.json")).unwrap();
    let mut selected = json!({});
    for (kind, name) in [
        ("assembling-machine", "assembling-machine-2"),
        ("recipe", "iron-gear-wheel"),
        ("module", "speed-module"),
        ("module", "productivity-module"),
        ("beacon", "beacon"),
        ("quality", "normal"),
    ] {
        selected[kind][name] = source[kind][name].clone();
    }
    drop(source);
    let mut document = initial_document();
    let row = document.projects[0]
        .factories_mut()
        .next()
        .unwrap()
        .mechanics[0]
        .mechanic
        .activity
        .components_mut();
    *row.machine.unwrap() = normal("assembling-machine-2");
    *row.recipe.unwrap() = normal("iron-gear-wheel");
    let mut rt = Runtime::from_document(document).unwrap();
    rt.install_context("game".into(), PrototypeStore::load(&selected).unwrap())
        .unwrap();
    let mut modules = ModuleConfig {
        modules: vec![normal("productivity-module"); 2],
        beacons: vec![BeaconConfig {
            beacon: normal("beacon"),
            modules: vec![(normal("speed-module"), 2)],
            count: 1,
            share: 1.5,
        }],
    };
    rt.dispatch(replace(3, modules.clone())).unwrap();
    modules.beacons[0].modules[0].0 = normal("productivity-module");
    reject(&mut rt, replace(3, modules));
    let store = rt.context_arc(ProjectId(1)).unwrap();
    let game = GameState::default();
    let ctx = Context::new(&store, &game);
    let committed = installed(&rt);
    let machine = "assembling-machine-2";
    let host = metatorio_core::modules::ModuleHost::Crafting(
        store.entity(machine).unwrap().component().unwrap(),
        store
            .get(
                metatorio_data::store::PrototypeGroup::Recipe,
                "iron-gear-wheel",
            )
            .unwrap()
            .component(),
    );
    let effects = committed.combined_effect(&ctx, machine, host).total();
    assert!((effects.productivity - 0.08).abs() < 1e-10);
    // Two -5% penalties plus 2 × 20% × 1.5 from one beacon.
    assert!((effects.speed - 0.50).abs() < 1e-10);
    assert!((committed.beacon_watts(&ctx, host) - 320_000.).abs() < 1e-6);
}
