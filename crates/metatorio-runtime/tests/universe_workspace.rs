#[path = "support/route.rs"]
mod route;
use metatorio_core::PlanColumn;
use metatorio_core::Resource;
use metatorio_data::store::PrototypeStore;
use metatorio_factorio_model::FactoryId;
use metatorio_factorio_model::FlowTarget;
use metatorio_factorio_model::ProductionEntry;
use metatorio_factorio_model::ProjectId;
use metatorio_factorio_project::FactoryDocument;
use metatorio_factorio_project::ScopeAction;
use metatorio_factorio_project::{AppDocument, ProjectDocument, message::AppMessage};
use metatorio_runtime::solve::Runtime;
use serde_json::{Value, json};

fn dispatch(runtime: &mut Runtime, value: Value) {
    runtime
        .dispatch(serde_json::from_value::<AppMessage>(value).unwrap())
        .unwrap();
}

fn add_factory(runtime: &mut Runtime, p: ProjectId) -> FactoryId {
    dispatch(
        runtime,
        json!({"scope":"project","action":{"project":p,"action":{"add-factory":{"name":"宇宙"}}}}),
    );
    runtime
        .state()
        .read_project(p)
        .unwrap()
        .factories()
        .last()
        .unwrap()
        .0
}

const P: ProjectId = ProjectId(1);
const U: FactoryId = FactoryId(2);

fn installed(store: PrototypeStore, mut universe: FactoryDocument) -> Runtime {
    universe.id = U;
    let mut runtime = Runtime::from_document(AppDocument {
        projects: vec![ProjectDocument {
            scopes: vec![universe],
            id: P,
            context_id: Some("test".into()),
            ..Default::default()
        }],
        ..Default::default()
    })
    .unwrap();
    runtime.install_context("test".into(), store).unwrap();
    runtime
}

#[test]
fn universe_external_inputs_override_only_the_same_location_and_survive_history_and_import() {
    let mut runtime = Runtime::new();
    runtime
        .install_context(
            "test".into(),
            PrototypeStore::load(&json!({"planet":{"nauvis":{},"fulgora":{}}})).unwrap(),
        )
        .unwrap();
    runtime.set_active_context(Some("test".into()));
    dispatch(
        &mut runtime,
        json!({"scope":"application","action":{"new-project":{"name":"test"}}}),
    );
    let p = runtime.state().project_rows().next().unwrap().id();
    let u = add_factory(&mut runtime, p);
    let scope = u;
    let send = |runtime: &mut Runtime, action: Value| {
        dispatch(
            runtime,
            json!({"scope":"edit","action":{"project":p,"target":scope,"action":action}}),
        )
    };
    for (planet, penalty) in [("nauvis", 2.0), ("fulgora", 5.0)] {
        let flow = json!({"location":{"kind":"planet","name":planet},"flow":"Electricity"});
        send(
            &mut runtime,
            json!({"external-input":{"add":{"resource":flow,"penalty":penalty}}}),
        );
        send(
            &mut runtime,
            json!({"target":{"add":{"resource":flow,"amount":3.0}}}),
        );
    }
    dispatch(
        &mut runtime,
        json!({"scope":"edit","action":{"project":p,"target":scope,"action":{"set-strict-source":{"strict":true}}}}),
    );
    let result = runtime.solve(p, u).unwrap();
    let metatorio_factorio_engine::SolveStatus::Solved { cost, .. } = result.status else {
        panic!("{result:?}")
    };
    assert!((cost - 21.0).abs() < 1e-6, "{cost}");
    let id = runtime
        .state()
        .read_scope(p, scope)
        .unwrap()
        .external_input_id(0)
        .unwrap();
    send(
        &mut runtime,
        json!({"external-input":{"set-penalty":{"input":id,"penalty":0}}}),
    );
    dispatch(
        &mut runtime,
        json!({"scope":"history","action":{"project":null,"action":"undo"}}),
    );
    let before = runtime.state().read_snapshot();
    let original = before.scope(p, scope).unwrap();
    assert_eq!(original.external_input_id(0), Some(id));
    assert_eq!(original.external_input(0).1, 2.0);
    let invalid = AppMessage::edit(
        p,
        u,
        ScopeAction::ExternalInput(
            metatorio_factorio_project::ExternalInputAction::SetPenalty {
                input: id,
                penalty: -1.,
            },
        ),
    );
    assert!(runtime.dispatch(invalid).is_err());
    assert!(before.is_current(runtime.state()));
    assert_eq!(
        runtime.state().read_snapshot().export_document(),
        before.export_document()
    );
    send(
        &mut runtime,
        json!({"external-input":{"set-flow":{"input":id,"resource":{"location":{"kind":"space"},"flow":"Heat"}}}}),
    );
    let (resource, _) = runtime
        .state()
        .read_scope(p, scope)
        .unwrap()
        .external_input(0);
    assert_eq!(
        resource,
        &metatorio_core::Resource::new(
            metatorio_core::Location::space(),
            metatorio_core::DualVar::heat()
        )
    );
    dispatch(
        &mut runtime,
        json!({"scope":"project","action":{"project":p,"action":{"clone-scope":{"target":u}}}}),
    );
    let frame = runtime.state().read_snapshot();
    let (copy, cloned) = frame.project(p).unwrap().factories().last().unwrap();
    assert_ne!(cloned.external_input_id(0).unwrap(), id);
    let mut imported = Runtime::new();
    imported
        .import_project_file(
            metatorio_factorio_project::ProjectImport::parse(
                &serde_json::to_string(&frame.export_document()).unwrap(),
            )
            .unwrap(),
        )
        .unwrap();
    let imported_frame = imported.state().read_snapshot();
    let loaded = imported_frame.project_rows().next().unwrap().id();
    let first = imported_frame.scope(loaded, scope).unwrap();
    let second = imported_frame.scope(loaded, copy).unwrap();
    assert_eq!(first.external_input_id(0), Some(id));
    assert_eq!(second.external_input_id(0), cloned.external_input_id(0));
    assert_eq!(first.external_input(0), second.external_input(0));
    assert_eq!(second.external_input(0), cloned.external_input(0));
    send(
        &mut runtime,
        json!({"external-input":{"remove":{"input":id}}}),
    );
    assert_eq!(
        runtime
            .state()
            .read_scope(p, scope)
            .unwrap()
            .external_input_count(),
        1
    );
    assert_eq!(
        runtime
            .state()
            .read_scope(p, copy)
            .unwrap()
            .external_input_count(),
        2
    );
}

#[test]
fn universe_manual_space_input_overrides_free_asteroids_with_explicit_delivery() {
    use metatorio_core::{DualVar, IdWithQuality, Location};
    use metatorio_factorio_engine::SolveStatus;
    use metatorio_factorio_model::TargetId;
    let store=PrototypeStore::load(&json!({"planet":{"nauvis":{}},"item":{"chunk":{"stack_size":50}},"asteroid-chunk":{"direct":{"minable":{"mining_time":1,"result":"chunk"}}}})).unwrap();
    let flow = DualVar::item(IdWithQuality {
        id: "chunk".into(),
        quality: "normal".into(),
    });
    // Old files have no external_inputs field and still load normally.
    let mut universe: FactoryDocument = serde_json::from_value(json!({"targets":[]})).unwrap();
    universe.strict_source = true;
    universe.targets.push(FlowTarget {
        id: TargetId(1),
        flow: Resource::new(Location::planet("nauvis"), flow.clone()),
        amount: 2.0,
    });
    universe.mechanics.push(ProductionEntry {
        id: metatorio_factorio_model::MechanicId(3),
        enabled: true,
        mechanic: route::shipment(
            metatorio_core::process::orbital_drop(),
            Location::planet("nauvis"),
            IdWithQuality::new("chunk", "normal"),
        ),
    });
    assert!(universe.external_inputs.is_empty());
    let mut runtime = installed(store, universe);
    let solve_cost = |rt: &Runtime| match rt.solve(P, U).unwrap().into_result().status {
        SolveStatus::Solved { cost, .. } => cost,
        status => panic!("{status:?}"),
    };
    assert!((solve_cost(&runtime) - 2.56).abs() < 1e-6);
    let delivery = Resource::new(Location::space(), flow);
    runtime
        .dispatch(AppMessage::edit(
            P,
            U,
            ScopeAction::ExternalInput(metatorio_factorio_project::ExternalInputAction::add(
                delivery, 7.,
            )),
        ))
        .unwrap();
    assert!((solve_cost(&runtime) - 16.56).abs() < 1e-6);
    runtime.undo().unwrap();
    assert!((solve_cost(&runtime) - 2.56).abs() < 1e-6);
}
#[test]
fn universe_editor_commands_clone_and_transfer_edits_are_undoable_and_scoped() {
    let mut runtime = Runtime::new();
    runtime.install_context("test".into(),PrototypeStore::load(&json!({"item":{"iron":{"stack_size":100,"weight":1000},"copper":{"stack_size":100,"weight":2000}},"planet":{"nauvis":{}}})).unwrap()).unwrap();
    runtime.set_active_context(Some("test".into()));
    dispatch(
        &mut runtime,
        json!({"scope":"application","action":{"new-project":{"name":"test"}}}),
    );
    let p = runtime.state().project_rows().next().unwrap().id();
    let initial = runtime.state().export_project(p).unwrap();
    let u = add_factory(&mut runtime, p);
    let scope = u;
    let send = |runtime: &mut Runtime, action: Value| {
        dispatch(
            runtime,
            json!({"scope":"edit","action":{"project":p,"target": scope,"action":action}}),
        )
    };
    send(
        &mut runtime,
        json!({"add-mechanic":{
            "location":{"kind":"planet","name":"nauvis"},
            "mechanic":{"kind":"process","fields":[
               {"select":{"role":"process","value":metatorio_core::process::orbital_export()}},
                {"select":{"role":"item","value":{"id":"iron","quality":"normal"}}}
            ]}
        }}),
    );
    let m = runtime
        .state()
        .read_scope(p, scope)
        .unwrap()
        .row_id(0)
        .unwrap();
    send(
        &mut runtime,
        json!({"mechanic":{"mechanic":m,"action":{"select":{"role":"item","value":{"id":"copper","quality":"normal"}}}}}),
    );
    send(
        &mut runtime,
        json!({"mechanic-list":{"clone":{"mechanic":m}}}),
    );
    let entries = runtime.state().read_scope(p, scope).unwrap();
    assert_eq!(entries.len(), 2);
    let (first, second) = (entries.row(0), entries.row(1));
    assert_ne!(first.id, second.id);
    assert_eq!(
        first.location,
        Some(&metatorio_core::Location::planet("nauvis"))
    );
    assert_eq!(first.location, second.location);
    assert_eq!(
        first.content.process,
        Some(&metatorio_core::process::orbital_export())
    );
    assert_eq!(first.content.item, Some(&"copper".into()));
    assert_eq!(first.content.peer, Some(&metatorio_core::Location::space()));
    assert_eq!(first.content, second.content);
    dispatch(
        &mut runtime,
        json!({"scope":"history","action":{"project":null,"action":"undo"}}),
    );
    let before = runtime.state().read_snapshot();
    assert_eq!(before.scope(p, scope).unwrap().len(), 1);
    let expected = before.export_document();
    assert_eq!(
        expected.projects[0].factories().next().unwrap(),
        initial.factories().next().unwrap()
    );
    let invalid:AppMessage=serde_json::from_value(json!({"scope":"edit","action":{"project":p,"target": scope,"action":{"mechanic":{"mechanic":m,"action":{"select":{"role":"item","value":{"id":"missing","quality":"normal"}}}}}}})).unwrap();
    assert!(runtime.dispatch(invalid).is_err());
    assert!(before.is_current(runtime.state()));
    assert_eq!(runtime.state().read_snapshot().export_document(), expected);
}

#[test]
fn universe_expression_reordering_uses_the_same_wire_contract_as_shared_panels() {
    let mut runtime = Runtime::new();
    dispatch(
        &mut runtime,
        json!({"scope":"application","action":{"new-project":{"name":"test"}}}),
    );
    let p = runtime.state().project_rows().next().unwrap().id();
    let u = add_factory(&mut runtime, p);
    let scope = u;
    let send = |runtime: &mut Runtime, action: Value| {
        dispatch(
            runtime,
            json!({"scope":"edit","action":{"project":p,"target":scope,"action":action}}),
        )
    };
    send(
        &mut runtime,
        json!({"target-expression":{"add":{"constant":1.0,"terms":[]}}}),
    );
    send(
        &mut runtime,
        json!({"target-expression":{"add":{"constant":1.0,"terms":[]}}}),
    );
    let e = runtime
        .state()
        .read_scope(p, scope)
        .unwrap()
        .expression_id(0)
        .unwrap();
    send(
        &mut runtime,
        json!({"target-expression":{"reorder":{"expression":e,"position":1}}}),
    );
    assert_eq!(
        runtime
            .state()
            .read_scope(p, scope)
            .unwrap()
            .expression_id(1),
        Some(e)
    );
    for name in ["nauvis", "fulgora"] {
        send(
            &mut runtime,
            json!({"target-expression":{"add-term":{"expression":e,"resource":{"location":{"kind":"planet","name":name},"flow":"Electricity"},"coefficient":1.0}}}),
        );
    }
    let term = runtime
        .state()
        .read_scope(p, scope)
        .unwrap()
        .term_id(1, 0)
        .unwrap();
    send(
        &mut runtime,
        json!({"target-expression":{"reorder-term":{"expression":e,"term":term,"position":1}}}),
    );
    assert_eq!(
        runtime.state().read_scope(p, scope).unwrap().term_id(1, 1),
        Some(term)
    );
}

#[test]
fn universe_preview_preserves_locations_disabled_entries_and_individual_errors() {
    use metatorio_core::{IdWithQuality, ItemFuelMechanic, LocalActivity, Location};

    use metatorio_factorio_model::id::MechanicId;
    let store=PrototypeStore::load(&json!({"planet":{"nauvis":{}},"item":{"coal":{"stack_size":50,"weight":1000,"fuel_value":"1MJ","fuel_categories":["chemical"]}}})).unwrap();
    let item = IdWithQuality::new("coal", "normal");
    let universe = FactoryDocument {
        discover_sites: true,
        mechanics: vec![
            ProductionEntry {
                id: MechanicId(1),
                enabled: false,
                mechanic: PlanColumn::placed(
                    LocalActivity::item_fuel(ItemFuelMechanic { item: item.clone() }),
                    Some(Location::planet("nauvis")),
                ),
            },
            ProductionEntry {
                id: MechanicId(2),
                enabled: true,
                mechanic: route::shipment(
                    metatorio_core::process::orbital_export(),
                    Location::planet("nauvis"),
                    item,
                ),
            },
            ProductionEntry {
                id: MechanicId(3),
                enabled: true,
                mechanic: route::shipment(
                    metatorio_core::process::orbital_export(),
                    Location::space(),
                    IdWithQuality::new("coal", "normal"),
                ),
            },
        ]
        .into(),
        ..Default::default()
    };
    let preview = installed(store, universe)
        .factory_snapshot(P, U)
        .unwrap()
        .preview();
    assert_eq!(preview.mechanics.len(), 3);
    assert!(
        !preview.mechanics[0]
            .expansion
            .flows
            .as_ref()
            .unwrap()
            .is_empty()
    );
    assert!(
        preview.mechanics[0]
            .expansion
            .flows
            .as_ref()
            .unwrap()
            .iter()
            .all(|f| f.0.location == Some(Location::planet("nauvis")))
    );
    let transfer = preview.mechanics[1].expansion.flows.as_ref().unwrap();
    assert_eq!(transfer.len(), 3);
    assert!(
        transfer
            .iter()
            .any(|f| f.0.location == Some(Location::space()) && f.1 == 1.0)
    );
    assert!(transfer.iter().any(|f| f.1 == -1000.0));
    assert!(preview.mechanics[2].expansion.error.is_some());
    assert!(preview.mechanics[2].expansion.flows.is_none());
}

#[test]
fn universe_solar_preview_matches_the_same_location_expansion() {
    use metatorio_core::{DualVar, IdWithQuality, LocalActivity, Location, SolarMechanic};

    use metatorio_factorio_model::id::MechanicId;
    let store = PrototypeStore::load(&json!({
        "planet":{"home":{"surface_properties":{"solar-power":100,"day-night-cycle":25200}}},
        "solar-panel":{"panel":{"production":"60kW"}},
        "accumulator":{"storage":{"energy_source":{"type":"electric","buffer_capacity":"5MJ"}}}
    }))
    .unwrap();
    let mechanics = [Location::planet("home"), Location::space()]
        .into_iter()
        .enumerate()
        .map(|(i, location)| ProductionEntry {
            id: MechanicId(i as u64 + 1),
            enabled: true,
            mechanic: PlanColumn::placed(
                LocalActivity::solar(SolarMechanic {
                    solar_panel: IdWithQuality::from("panel"),
                    accumulator: IdWithQuality::from("storage"),
                }),
                Some(location),
            ),
        })
        .collect();
    let preview = installed(
        store,
        FactoryDocument {
            discover_sites: true,
            mechanics,
            ..Default::default()
        },
    )
    .factory_snapshot(P, U)
    .unwrap()
    .preview();
    assert_eq!(preview.mechanics.len(), 2);
    for (i, entry) in preview.mechanics.iter().enumerate() {
        let balance = entry.expansion.solar_balance.as_ref().unwrap();
        assert_eq!(balance.continuous_daylight, i == 1);
        let power = entry
            .expansion
            .flows
            .as_ref()
            .unwrap()
            .iter()
            .find(|f| f.0.flow == DualVar::electricity())
            .unwrap()
            .1;
        assert!((balance.average_power - power).abs() < 1e-6);
    }
}
