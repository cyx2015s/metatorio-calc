//! Edit the same rows with or without a live prototype catalog. A name in a
//! save is not evidence that it is valid on the receiving machine.
use metatorio_core::{BeaconConfig, IdWithQuality, Location, ModuleConfig, mechanic::MechanicKind};
use metatorio_data::store::PrototypeStore;
use metatorio_factorio_catalog::preset::{
    MechanicAction, ModuleAction, NewMechanic, SelectionEdit, TemperatureEdit,
};
use metatorio_factorio_model::{FactoryId, MechanicId, ProjectId};
use metatorio_factorio_project::{
    AppDocument, AppMessage, FactoryDocument, PlanningAction, ProjectDocument, RuntimeState,
    ScopeAction, SettingAction,
};
use serde_json::json;
const P: ProjectId = ProjectId(1);
const F: FactoryId = FactoryId(2);
const ROW: MechanicId = MechanicId(3);

fn catalog() -> PrototypeStore {
    PrototypeStore::load(&json!({
        "planet":{"home":{}},
        "quality":{"normal":{"level":0,"next":"rare"},"rare":{"level":1,"beacon_module_slots_bonus":1}},
        "item":{"gear":{"stack_size":10}},
        "module":{"speed":{"category":"boost","tier":1,"effect":{"speed":0.2}},
          "incompatible":{"category":"red","tier":1,"effect":{"speed":0.2}},
          "yield":{"category":"boost","tier":1,"effect":{"productivity":0.1}}},
        "recipe":{"gear":{"category":"crafting","allow_speed":true},"chip":{"category":"advanced","allow_speed":true}},
        "assembling-machine":{
            "press":{"crafting_categories":["crafting"],"crafting_speed":1,"module_slots":1,
                "quality_affects_module_slots":true,"module_slots_quality_bonus":{"rare":1},"allowed_effects":["speed"],"allowed_module_categories":["boost"]},
            "sealed":{"crafting_categories":["crafting"],"crafting_speed":3,"module_slots":2,"effect_receiver":{"uses_module_effects":false,"uses_beacon_effects":false}},
            "fast":{"crafting_categories":["advanced"],"crafting_speed":5,"module_slots":2,"allowed_effects":["speed"]},
            "preferred":{"crafting_categories":["advanced"],"crafting_speed":1,"module_slots":1,"allowed_effects":["speed"]}
        },
        "beacon":{"tower":{"module_slots":2,"quality_affects_module_slots":true,"allowed_module_categories":["boost"],"allowed_effects":["speed"]}},
        "boiler":{"unit":{"mode":"output-to-separate-pipe","energy_source":{"type":"heat","min_working_temperature":4999.75}}}
    })).unwrap()
}

fn workshop() -> RuntimeState {
    let mut project = ProjectDocument {
        id: P,
        scopes: vec![FactoryDocument {
            id: F,
            ..Default::default()
        }],
        ..Default::default()
    };
    project.settings.quality_limit = Some("normal".into());
    project.planning.machine_preferences = vec!["preferred".into(), "press".into()];
    project.planning.enumerate_beacons = vec![
        Default::default(),
        serde_json::from_value(json!({"strategy":"single-column-dense"})).unwrap(),
    ];
    RuntimeState::new(AppDocument::from_projects(vec![project])).unwrap()
}
fn action(a: ScopeAction) -> AppMessage {
    AppMessage::edit(P, F, a)
}
fn change(a: MechanicAction) -> AppMessage {
    action(ScopeAction::Mechanic {
        mechanic: ROW,
        action: a,
    })
}
fn module(a: ModuleAction) -> AppMessage {
    change(MechanicAction::Module(a))
}
fn replace(config: ModuleConfig) -> AppMessage {
    module(ModuleAction::ReplaceConfig {
        config: config.into(),
    })
}

fn recipe(quality: &str) -> NewMechanic {
    NewMechanic::new(MechanicKind::Recipe)
        .with(MechanicAction::Select(SelectionEdit::Recipe("gear".into())))
        .with(MechanicAction::Select(SelectionEdit::Machine(
            IdWithQuality::new("press", quality),
        )))
}
fn press(store: &PrototypeStore, quality: &str) -> RuntimeState {
    let mut state = workshop();
    let added = state
        .dispatch_in(
            action(ScopeAction::place(
                recipe(quality),
                Some(Location::planet("home")),
            )),
            Some(store),
            None,
        )
        .unwrap();
    assert_eq!(added.created.mechanics, [ROW]);
    state
}
fn rejected(state: &mut RuntimeState, store: &PrototypeStore, edit: AppMessage) {
    let before = state.checkpoint();
    state.dispatch_in(edit, Some(store), None).unwrap_err();
    assert_eq!(before, state.checkpoint());
}

#[test]
fn a_process_replacement_requires_a_provider_and_preserves_identity_and_site() {
    use metatorio_core::process::orbital_export;
    let store = catalog();
    let mut s = press(&store, "normal");
    let select = MechanicAction::Select;
    let rows = s.read_snapshot();
    let entity = rows.scope(P, F).unwrap().row_entity(0);
    let bare = NewMechanic::new(MechanicKind::Process);
    let cargo = bare
        .clone()
        .with(select(SelectionEdit::Process(orbital_export().into())));
    for invalid in [
        bare,
        cargo
            .clone()
            .with(select(SelectionEdit::Item("unknown".into()))),
    ] {
        rejected(
            &mut s,
            &store,
            action(ScopeAction::place(invalid.clone(), None)),
        );
        rejected(&mut s, &store, action(ScopeAction::replace(ROW, invalid)));
    }
    let new = cargo.with(select(SelectionEdit::Item("gear".into())));
    s.dispatch_in(action(ScopeAction::replace(ROW, new)), Some(&store), None)
        .unwrap();
    let f = s.read_scope(P, F).unwrap();
    let m = f.row(0);
    assert_eq!(entity, f.row_entity(0));
    assert_eq!(m.location, Some(&Location::planet("home")));
    assert_eq!(m.content.item.unwrap().id, "gear");
    assert!(
        m.content.machine.is_none() && m.content.recipe.is_none() && m.content.modules.is_none()
    );
    rejected(
        &mut s,
        &store,
        action(ScopeAction::SetMechanicLocation {
            mechanic: ROW,
            location: Some(Location::space()),
        }),
    );
    s.undo().unwrap();
    assert_eq!(
        s.read_scope(P, F).unwrap().row(0).content,
        rows.scope(P, F).unwrap().row(0).content
    );
    s.redo().unwrap();
    let reopened = RuntimeState::new(
        serde_json::from_value(json!(s.read_snapshot().export_document())).unwrap(),
    )
    .unwrap();
    let m = reopened.read_scope(P, F).unwrap().row(0);
    assert_eq!(m.id, ROW);
    assert_eq!(m.content.item.unwrap().id, "gear");
}

#[test]
fn a_rejected_machine_never_erases_the_redo_of_a_recipe_change() {
    let store = catalog();
    let mut s = press(&store, "rare");
    let load = ModuleConfig {
        modules: vec!["speed".into(); 2],
        ..Default::default()
    };
    s.dispatch_in(replace(load.clone()), Some(&store), None)
        .unwrap();
    s.dispatch_in(
        change(MechanicAction::Select(SelectionEdit::Recipe(
            IdWithQuality::new("chip", "rare"),
        ))),
        Some(&store),
        None,
    )
    .unwrap();
    s.undo().unwrap();
    rejected(
        &mut s,
        &store,
        change(MechanicAction::Select(SelectionEdit::Machine(
            "fast".into(),
        ))),
    );
    assert_eq!(
        s.read_scope(P, F).unwrap().row(0).content.modules,
        Some(&load)
    );
    s.redo().unwrap();
    let m = s.read_scope(P, F).unwrap().row(0).content;
    assert_eq!(m.recipe.unwrap().quality, "rare");
    assert_eq!(m.machine.unwrap().id, "preferred");
    assert_eq!(m.modules.unwrap().modules.len(), 1);
}

#[test]
fn scalar_and_pasted_modules_obey_the_same_receiver_at_its_actual_quality() {
    let store = catalog();
    for (q, slots) in [("normal", 1), ("rare", 2)] {
        let mut s = press(&store, q);
        let set = |slot, item: &str| {
            module(ModuleAction::SetModuleSlot {
                slot,
                module: Some(IdWithQuality::from(item)),
            })
        };
        for item in ["incompatible", "yield", "gear"] {
            rejected(&mut s, &store, set(0, item));
            rejected(
                &mut s,
                &store,
                replace(ModuleConfig {
                    modules: vec![item.into()],
                    ..Default::default()
                }),
            );
        }
        for i in 0..slots {
            s.dispatch_in(set(i, "speed"), Some(&store), None).unwrap();
        }
        rejected(&mut s, &store, set(slots, "speed"));
        rejected(
            &mut s,
            &store,
            replace(ModuleConfig {
                modules: vec!["speed".into(); slots + 1],
                ..Default::default()
            }),
        );
        let read = s.read_scope(P, F).unwrap().row(0).content.modules.unwrap();
        assert_eq!(read.modules.len(), slots);
        assert!(!s.dispatch(replace(read.clone())).unwrap().changed);
        s.dispatch(replace(ModuleConfig::default())).unwrap();
        s.undo().unwrap();
        assert_eq!(
            s.read_scope(P, F)
                .unwrap()
                .row(0)
                .content
                .modules
                .unwrap()
                .modules
                .len(),
            slots
        );
    }
}

#[test]
fn the_same_tower_can_have_distinct_loadouts_and_a_bad_last_slot_cannot_partially_commit() {
    let store = catalog();
    let mut s = press(&store, "normal");
    let tower = |grade, n| BeaconConfig {
        beacon: "tower".into(),
        modules: vec![(IdWithQuality::new("speed", grade), n)],
        count: 1,
        share: 1.,
    };
    let config = ModuleConfig {
        modules: vec![],
        beacons: vec![tower("normal", 2), tower("rare", 1)],
    };
    s.dispatch_in(replace(config.clone()), Some(&store), None)
        .unwrap();
    let mut over = config.clone();
    over.modules.push("speed".into());
    over.beacons[1] = tower("rare", 3);
    rejected(&mut s, &store, replace(over));
    rejected(
        &mut s,
        &store,
        module(ModuleAction::SetBeaconModuleCount {
            beacon: 1,
            module: 0,
            count: 3,
        }),
    );
    let mut reopened = RuntimeState::new(s.read_snapshot().export_document()).unwrap();
    assert_eq!(
        reopened.read_scope(P, F).unwrap().row(0).content.modules,
        Some(&config)
    );
    reopened
        .dispatch_in(
            module(ModuleAction::RemoveBeacon { beacon: 1 }),
            Some(&store),
            None,
        )
        .unwrap();
    assert_eq!(
        reopened
            .read_scope(P, F)
            .unwrap()
            .row(0)
            .content
            .modules
            .unwrap()
            .beacons,
        &config.beacons[..1]
    );
}
fn normal(name: &str) -> IdWithQuality {
    IdWithQuality::new(name, "normal")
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
#[test]
fn automatic_templates_have_one_tower_of_slots_even_for_scalar_edits() {
    let mut rt = workshop();
    let store = catalog();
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
    rt.dispatch_in(plan(0, towers.clone()), Some(&store), None)
        .unwrap();
    rt.dispatch_in(plan(1, towers), Some(&store), None).unwrap();
    rt.dispatch_in(change(0), Some(&store), None).unwrap();
    rejected(&mut rt, &store, change(1));
}

#[test]
fn a_boiler_with_a_separate_outlet_requires_heat_above_the_working_threshold() {
    let store = catalog();
    let mut s = workshop();
    let boiler = NewMechanic::new(MechanicKind::Boiler).with(MechanicAction::Select(
        SelectionEdit::Machine("unit".into()),
    ));
    s.dispatch_in(action(ScopeAction::place(boiler, None)), Some(&store), None)
        .unwrap();
    let temp = |value| change(MechanicAction::SetTemperature(value));
    rejected(
        &mut s,
        &store,
        temp(TemperatureEdit::Output(Some(500.into()))),
    );
    for low in [100., 4999.75, f64::INFINITY, f64::NAN] {
        rejected(&mut s, &store, temp(TemperatureEdit::Heat(Some(low))));
    }
    let hot = temp(TemperatureEdit::Heat(Some(4999.76)));
    assert!(
        s.dispatch_in(hot.clone(), Some(&store), None)
            .unwrap()
            .changed
    );
    assert!(!s.dispatch_in(hot, Some(&store), None).unwrap().changed);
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
fn temperature_edits_require_one_typed_field() {
    for invalid in [
        json!({}),
        json!({"input":"1.5"}),
        json!({"input":[123.]}),
        json!({"output":100,"input":90}),
        json!({"other":null}),
    ] {
        assert!(
            serde_json::from_value::<MechanicAction>(json!({"set-temperature": invalid})).is_err()
        );
    }
}
