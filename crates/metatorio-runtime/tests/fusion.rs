use metatorio_core::*;
use metatorio_data::store::PrototypeStore;
use metatorio_runtime::{
    FactoryId, MechanicKind, ProjectId, UniverseId,
    analysis::AnalysisScope,
    message::{AppMessage, SettingAction},
    settings::fields::{self, ReactorNeighbours},
    solve::Runtime,
    state::read::{ReadContent, ReadScope},
};
#[cfg(feature = "highs")]
use metatorio_runtime::{
    auto_plan::{EnumerateOptions, enumerate_all},
    solve::SolveStatus,
};
use serde_json::{Value, json};
fn dump() -> Value {
    json!({
     "quality":{"normal":{"level":0,"next":"rare","order":"a"},"rare":{"level":2,"default_multiplier":1.6,"order":"b"}},
     "fluid":{"cold":{"default_temperature":-150,"max_temperature":-150},"hot":{"default_temperature":180},"plasma":{"default_temperature":1000000,"max_temperature":10000000,"heat_capacity":"25J","fuel_value":"100MJ"}},
     "item":{"cell":{"fuel_value":"40GJ","fuel_categories":["fusion"]},"coal":{"fuel_value":"4MJ","fuel_categories":["chemical"]},"junk":{}},
     "fusion-reactor":{"r":{"max_fluid_usage":4.0/60.0,"power_input":"10MW","heating_energy":"1MW","collision_box":[[-3,-3],[3,3]],
        "burner":{"fuel_categories":["fusion"],"effectivity":1},"energy_source":{"type":"electric","usage_priority":"primary-input"},
        "input_fluid_box":{"filter":"cold"},"output_fluid_box":{"filter":"plasma"}}},
     "fusion-generator":{"g":{"max_fluid_usage":2.0/60.0,"heating_energy":"2MW","collision_box":[[-1.5,-2.5],[1.5,2.5]],
        "input_fluid_box":{"filter":"plasma"},"output_fluid_box":{"filter":"hot"},"energy_source":{"type":"electric","usage_priority":"secondary-output","output_flow_limit":"50MW"}}},
     "reactor":{"n":{"consumption":"40MW","neighbour_bonus":1,"energy_source":{"type":"burner","fuel_categories":["fusion"]},"heat_buffer":{"connections":[{"position":[0,0],"direction":0}],"max_transfer":"10GW","specific_heat":"10MJ","max_temperature":1000}}}
    })
}

#[test]
fn legacy_import_keeps_explicit_neighbours_and_inherits_when_missing() {
    let old = json!({"proj":{},"factories":[{"mechanics":[{
        "type":"factorio:reactor","instances":[
            {"reactor":["n",0]},
            {"reactor":["n",0],"neighbours":0},
            {"reactor":["n",0],"neighbours":5}
        ]
    }]}]});
    let migrated =
        metatorio_runtime::migrate::migrate_old_project(&old, None, &["normal".into()], None)
            .unwrap();
    let doc: metatorio_runtime::document::AppDocument = serde_json::from_value(migrated).unwrap();
    let entries = &doc.projects[0].factories[0].mechanics;
    for (entry, expected) in entries.iter().zip([None, Some(0), Some(5)]) {
        let reactor = entry.mechanic.components();
        assert_eq!(reactor.kind, MechanicKind::Reactor);
        assert_eq!(reactor.neighbours, Some(&expected));
    }
    assert_eq!(entries.len(), 3);
}

fn send(rt: &mut Runtime, v: Value) {
    rt.dispatch(serde_json::from_value::<AppMessage>(v).unwrap())
        .unwrap();
}
fn setup() -> (Runtime, ProjectId, FactoryId) {
    let mut rt = Runtime::new();
    rt.install_context("test".into(), PrototypeStore::load(&dump()).unwrap())
        .unwrap();
    rt.set_active_context(Some("test".into()));
    send(
        &mut rt,
        json!({"scope":"application","action":{"new-project":{"name":"fusion"}}}),
    );
    let frame = rt.state().read_snapshot();
    let (project, _) = frame.projects().next().unwrap();
    let (AnalysisScope::Factory(factory), _) = frame.scopes(project).next().unwrap() else {
        panic!("expected a starter factory");
    };
    rt.dispatch(AppMessage::Settings {
        project,
        target: None,
        action: SettingAction::replace::<fields::AllAccessible>(true),
    })
    .unwrap();
    (rt, project, factory)
}

fn first_universe(rt: &Runtime, project: ProjectId) -> UniverseId {
    rt.state()
        .read_snapshot()
        .scopes(project)
        .find_map(|(scope, _)| match scope {
            AnalysisScope::Universe(id) => Some(id),
            _ => None,
        })
        .unwrap()
}

fn assert_fusion_pair(scope: ReadScope<'_>) {
    let includes = |kind| {
        (0..scope.len())
            .any(|i| matches!(scope.row(i).content, ReadContent::Local(m) if m.kind == kind))
    };
    assert!(includes(MechanicKind::FusionReactor));
    assert!(includes(MechanicKind::FusionGenerator));
}

#[cfg(feature = "highs")]
#[test]
fn effective_fusion_choices_match_expansion_without_changing_document_identity() {
    let store = PrototypeStore::load(&dump()).unwrap();
    let game = GameState {
        reactor_neighbours: [("r".into(), 5)].into(),
        ..Default::default()
    };
    let ctx = Context::new(&store, &game);
    let reactor = |neighbours| {
        LocalActivity::fusion_reactor(FusionReactorMechanic {
            reactor: "r".into(),
            neighbours,
            fuel: None,
        })
    };
    let generator = |temperature| {
        LocalActivity::fusion_generator(FusionGeneratorMechanic {
            generator: "g".into(),
            temperature,
        })
    };
    for (automatic, selected, different) in [
        (reactor(None), reactor(Some(5)), reactor(Some(3))),
        (
            generator(None),
            generator(Some(1_000_000.into())),
            generator(Some(2_000_000.into())),
        ),
    ] {
        assert_ne!(automatic, selected);
        let flow = |m: &LocalActivity| {
            metatorio_core::expand::expand_one((), m.components(), &ctx)
                .unwrap()
                .flow
        };
        assert_eq!(flow(&automatic), flow(&selected));
        assert_ne!(flow(&automatic), flow(&different));
        assert!(
            automatic
                .components()
                .same_operation(selected.components(), &ctx)
        );
        assert!(
            selected
                .components()
                .same_operation(automatic.components(), &ctx)
        );
        assert!(
            !automatic
                .components()
                .same_operation(different.components(), &ctx)
        );
    }
}

#[test]
fn hidden_neighbour_estimates_validate_persist_undo_and_invalidate_snapshots() {
    let (mut rt, p, f) = setup();
    let snapshot = rt.solve_snapshot_inputs(p, f).unwrap();
    send(
        &mut rt,
        json!({"scope":"settings","action":{"project":p,"target":null,"action":{"set-value":{"field":"reactor_neighbours","value":{"r":5,"n":1}}}}}),
    );
    assert!(!snapshot.current(&rt));
    assert_eq!(
        rt.state().setting::<ReactorNeighbours>(p, None).unwrap()["r"],
        5
    );
    let wire = serde_json::to_string(&rt.state().read_snapshot().export_document()).unwrap();
    let restored: metatorio_runtime::document::AppDocument = serde_json::from_str(&wire).unwrap();
    assert_eq!(restored.projects[0].settings.reactor_neighbours["n"], 1);
    send(&mut rt, json!({"scope":"history","action":"undo"}));
    assert!(
        rt.state()
            .setting::<ReactorNeighbours>(p, None)
            .unwrap()
            .is_empty()
    );
    send(&mut rt, json!({"scope":"history","action":"redo"}));
    assert_eq!(
        rt.state().setting::<ReactorNeighbours>(p, None).unwrap()["r"],
        5
    );
    let bad=serde_json::from_value(json!({"scope":"settings","action":{
        "project":p,"target":null,"action":{"set-value":{"field":"reactor_neighbours","value":{"g":7}}}
    }})).unwrap();
    assert!(rt.dispatch(bad).is_err());
    assert_eq!(
        rt.state().setting::<ReactorNeighbours>(p, None).unwrap()["r"],
        5
    );
}
#[cfg(feature = "highs")]
#[test]
fn enumeration_uses_overridden_temperatures_and_major_quality() {
    let (mut rt, project, _) = setup();
    rt.dispatch(AppMessage::Settings {
        project,
        target: None,
        action: SettingAction::replace::<ReactorNeighbours>([("r".into(), 5)].into()),
    })
    .unwrap();

    let inputs = rt.project_settings_snapshot(project).unwrap();
    let game = inputs.base_game_state();
    let ctx = Context::new(&inputs.store, &game);
    let options = EnumerateOptions {
        heat_temperatures: Vec::new(),
        ignore_surface_conditions: false,
        alternative_count: Some(1),
        machine_preferences: vec![],
        enumerate_modules: vec![],
        enumerate_beacons: vec![],
        quality_limit: 1,
        major_quality: 1,
        planet: None,
        surface: None,
        accessibility: None,
    };
    let all = enumerate_all(&inputs.store, &ctx, &options);
    assert!(
        all.iter()
            .map(LocalActivity::components)
            .any(|r| r.kind == MechanicKind::FusionReactor
                && r.neighbours == Some(&None)
                && r.machine.unwrap().quality == "rare")
    );
    assert!(
        all.iter()
            .map(LocalActivity::components)
            .any(|g| g.kind == MechanicKind::FusionGenerator
                && g.input == Some(&Some(6000000.into()))
                && g.machine.unwrap().quality == "rare")
    );
    assert!(
        all.iter()
            .any(|m| m.kind() == MechanicKind::Reactor && m.components().neighbours == Some(&None))
    );
}
#[cfg(feature = "highs")]
#[test]
fn automatic_planning_and_writeback_can_supply_net_fusion_electricity() {
    let (mut rt, p, f) = setup();
    send(
        &mut rt,
        json!({"scope":"edit","action":{"project":p,"target":{"factory":f},"action":{"set-strict-sink":{"strict":false}}}}),
    );
    let mut action = |a| {
        send(
            &mut rt,
            json!({"scope":"factory","action":{"project":p,"factory":f,"action":{"table":a}}}),
        )
    };
    for flow in [
        json!({"Item":{"id":"cell","quality":"normal"}}),
        json!({"Fluid":{"name":"cold","temperature":[-150,-150]}}),
    ] {
        action(json!({"external-input":{"add":{"flow":flow,"penalty":1}}}));
    }
    action(json!({"target":{"add":{"flow":"Electricity","amount":50000000.0}}}));
    let solved = rt.auto_plan(p, f).unwrap();
    assert!(
        matches!(solved.status, SolveStatus::Solved { .. }),
        "{solved:?}"
    );
    let frame = rt.state().read_snapshot();
    assert_fusion_pair(frame.scope(p, AnalysisScope::Factory(f)).unwrap());
    assert!(matches!(
        rt.solve_factory(p, f).unwrap().status,
        SolveStatus::Solved { .. }
    ));
}
#[test]
fn both_new_mechanisms_are_editable_in_factories_and_universe_locations() {
    let (mut rt, p, f) = setup();
    for kind in ["fusion-reactor", "fusion-generator"] {
        send(
            &mut rt,
            json!({"scope":"edit","action":{"project":p,"target":{"factory":f},"action":{"add-mechanic":{"mechanic":{"kind":kind}}}}}),
        );
    }
    let frame = rt.state().read_snapshot();
    let table = frame.scope(p, AnalysisScope::Factory(f)).unwrap();
    let ids = [0, 1].map(|i| table.row_id(i).unwrap());
    assert_fusion_pair(table);
    send(
        &mut rt,
        json!({"scope":"edit","action":{"project":p,"target": {"factory": f},"action":{"mechanic":{"mechanic":ids[0],"action":{"select":{"role":"machine","value":{"id":"r","quality":"rare"}}}}}}}),
    );
    send(
        &mut rt,
        json!({"scope":"edit","action":{"project":p,"target": {"factory": f},"action":{"mechanic":{"mechanic":ids[1],"action":{"select":{"role":"machine","value":{"id":"g","quality":"normal"}}}}}}}),
    );
    send(
        &mut rt,
        json!({"scope":"project","action":{"project":p,"action":{"add-universe":{"name":"fusion universe"}}}}),
    );
    let u = first_universe(&rt, p);
    send(
        &mut rt,
        json!({"scope":"edit","action":{"project":p,"target":{"universe":u},"action":{"add-mechanic":{"location":{"kind":"space"},"mechanic":{"kind":"fusion-reactor"}}}}}),
    );
    let frame = rt.state().read_snapshot();
    let row = frame.scope(p, AnalysisScope::Universe(u)).unwrap().row(0);
    assert_eq!(row.location, Some(&Location::Space));
    let id = row.id;
    send(
        &mut rt,
        json!({"scope":"edit","action":{"project":p,"target": {"universe": u},"action":{"mechanic":{"mechanic":id,"action":{"select":{"role":"machine","value":{"id":"r","quality":"normal"}}}}}}}),
    );
}

#[cfg(feature = "highs")]
#[test]
fn universe_auto_plan_uses_fusion_and_inherits_project_estimates() {
    let (mut rt, p, _) = setup();
    send(
        &mut rt,
        json!({"scope":"settings","action":{"project":p,"target":null,"action":{"set-value":{"field":"reactor_neighbours","value":{"r":5}}}}}),
    );
    send(
        &mut rt,
        json!({"scope":"project","action":{"project":p,"action":{"add-universe":{"name":"space fusion"}}}}),
    );
    let u = first_universe(&rt, p);
    send(
        &mut rt,
        json!({"scope":"edit","action":{"project":p,"target":{"universe":u},"action":{"set-strict-sink":{"strict":false}}}}),
    );
    let mut action = |a| {
        send(
            &mut rt,
            json!({"scope":"universe","action":{"project":p,"universe":u,"action":{"table":a}}}),
        )
    };
    for flow in [
        json!({"Item":{"id":"cell","quality":"normal"}}),
        json!({"Fluid":{"name":"cold","temperature":[-150,-150]}}),
    ] {
        action(
            json!({"external-input":{"add":{"flow":{"location":{"kind":"space"},"flow":flow},"penalty":1}}}),
        );
    }
    action(
        json!({"target":{"add":{"flow":{"location":{"kind":"space"},"flow":"Electricity"},"amount":50000000.0}}}),
    );
    let solved = rt.auto_plan_universe(p, u).unwrap();
    assert!(
        matches!(
            solved.status,
            metatorio_runtime::universe::UniverseSolveStatus::Solved { .. }
        ),
        "{solved:?}"
    );
    let frame = rt.state().read_snapshot();
    let scope = AnalysisScope::Universe(u);
    assert_fusion_pair(frame.scope(p, scope).unwrap());
    assert_eq!(
        rt.state()
            .setting::<ReactorNeighbours>(p, Some(scope))
            .unwrap()["r"],
        5
    );
}
