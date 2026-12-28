//! Verify row identity across a real, settled two-site cargo plan.
#![cfg(feature = "highs")]

use metatorio_core::{IdWithQuality, LocatedMechanic, Location, OrbitalCargoMechanic};
use metatorio_data::store::PrototypeStore;
use metatorio_runtime::{
    AppMessage, MechanicId, MechanicListAction, ProjectId, Runtime, ScopeAction, UniverseAction,
    UniverseId,
    analysis::AnalysisScope,
    document::AppDocument,
    state::{DisplayAnnotation, RowAnnotation, SessionComponent},
    universe::UniverseSolveStatus,
};
use serde::{Deserialize, Serialize};
use serde_json::json;

const P: ProjectId = ProjectId(1);
const U: UniverseId = UniverseId(3);
const SCOPE: AnalysisScope = AnalysisScope::Universe(U);

fn freight() -> Runtime {
    let store = PrototypeStore::load(&json!({
        "item":{"ore":{"stack_size":50,"weight":2000}},
        "planet":{"a":{},"b":{}},
        "quality":{"normal":{"level":0,"next":"rare"},"rare":{"level":2}}
    }))
    .unwrap();
    let a = Location::planet("a");
    let b = Location::planet("b");
    let ore = IdWithQuality::new("ore", "rare");
    let doc: AppDocument = serde_json::from_value(json!({"projects":[{
        "id":P, "settings":{"all_accessible":true,"quality_limit":"rare"},
        "planning":{"preserve_existing_mechanics":false},
        "universes":[{
            "id":U, "strict_source":true,
            "mechanics":[
                {"id":7,"enabled":false,"mechanic":{"type":"orbital-drop","location":b,"item":ore}},
                {"id":8,"mechanic":{"type":"rocket-export","location":a,"item":ore}}
            ],
            "targets":[{"id":4,"flow":{"location":b,"flow":{"Item":ore}},"amount":100}],
            "external_inputs":[
                {"id":5,"flow":{"location":a,"flow":{"Item":ore}},"penalty":0},
                {"id":6,"flow":{"location":a,"flow":"RocketWeightCapacity"},"penalty":0}
            ]
        }]
    }]}))
    .unwrap();
    let mut runtime = Runtime::from_document(doc).unwrap();
    runtime.install_context("cargo".into(), store).unwrap();
    runtime.set_active_context(Some("cargo".into()));
    runtime
}

#[derive(Clone, Debug, PartialEq)]
struct Pinned;
impl SessionComponent for Pinned {}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Destination(String);
impl DisplayAnnotation for Destination {
    const KEY: &'static str = "logistics.destination@1";
}

#[test]
fn exact_cargo_replacement_keeps_order_ids_and_both_kinds_of_metadata() {
    let mut runtime = freight();
    let view = runtime.state().read_snapshot();
    let scope = view.scope(P, SCOPE).unwrap();
    let drop = scope.row_entity(0).unwrap();
    let launch = scope.row_entity(1).unwrap();
    let note = RowAnnotation {
        value: Destination("b".into()),
        links: vec![Some(launch)],
    };
    runtime
        .set_row_annotation(&view, drop, Some(note.clone()))
        .unwrap();
    runtime
        .edit_components(&runtime.state().read_snapshot(), "pin", |edit| {
            edit.set(drop, Pinned)
        })
        .unwrap();
    let before = runtime.state().read_snapshot();
    let result = runtime.auto_plan_universe(P, U).unwrap();
    let UniverseSolveStatus::Solved {
        cost, mechanics, ..
    } = result.status
    else {
        panic!("the only viable plan is to export at A and deliver to B")
    };
    assert!((cost - 52_428_928.0).abs() < 1e-7);
    let after = runtime.state().read_snapshot();
    assert_eq!(after.revision(), before.revision() + 1);
    let check = |runtime: &Runtime, enabled: bool| {
        let now = runtime.state().read_snapshot();
        let rows = now.scope(P, SCOPE).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows.row_entity(0), Some(drop));
        assert_eq!(rows.row_entity(1), Some(launch));
        assert_eq!(rows.row_id(0), Some(MechanicId(7)));
        assert_eq!(rows.row(0).enabled, enabled);
        assert!(rows.row(1).enabled);
        assert_eq!(now.world().get::<Pinned>(drop), Some(&Pinned));
        assert_eq!(
            now.row_annotation::<Destination>(drop).unwrap().as_ref(),
            Some(&note)
        );
    };
    check(&runtime, true);
    assert!(mechanics.iter().any(|row| row.mechanic == MechanicId(7)));
    let mut expected = before.document_for_save(P).unwrap();
    expected.projects[0].universes[0].mechanics[0].enabled = true;
    assert_eq!(after.document_for_save(P).unwrap(), expected);
    runtime.auto_plan_universe(P, U).unwrap();
    assert!(after.is_current(runtime.state()));
    runtime.undo().unwrap();
    check(&runtime, false);
    runtime.redo().unwrap();
    check(&runtime, true);
}

#[test]
fn a_fresh_plan_snapshot_cannot_insert_a_delivery_to_space() {
    let mut runtime = freight();
    let before = runtime.state().read_snapshot();
    let delivery = OrbitalCargoMechanic {
        location: Location::Space,
        item: IdWithQuality::new("ore", "rare"),
    };
    assert!(
        runtime
            .dispatch(AppMessage::Universe {
                project: P,
                universe: U,
                action: UniverseAction::AddOrbitalDrop {
                    location: delivery.location.clone(),
                    item: delivery.item.clone(),
                },
            })
            .is_err()
    );
    let input = runtime.universe_snapshot_inputs(P, U).unwrap();
    assert!(
        input
            .publish(&mut runtime, vec![LocatedMechanic::OrbitalDrop(delivery)])
            .is_err()
    );
    assert!(before.is_current(runtime.state()));
    assert_eq!(
        before.export_document(),
        runtime.state().read_snapshot().export_document()
    );
}

#[test]
fn dropping_an_unrelated_route_keeps_the_selected_destination_and_expires_its_editor() {
    let mut runtime = freight();
    // Same item and role as the disabled delivery, but the wrong planet.
    let extra = runtime
        .dispatch(AppMessage::Universe {
            project: P,
            universe: U,
            action: UniverseAction::AddOrbitalDrop {
                location: Location::planet("a"),
                item: IdWithQuality::new("ore", "rare"),
            },
        })
        .unwrap()
        .created
        .mechanics[0];
    let rows = runtime.state().read_scope(P, SCOPE).unwrap();
    let drop = rows.row_entity(0).unwrap();
    let launch = rows.row_entity(1).unwrap();
    let note = RowAnnotation {
        value: Destination("b".into()),
        links: vec![Some(drop)],
    };
    runtime
        .set_row_annotation(&runtime.state().read_snapshot(), launch, Some(note.clone()))
        .unwrap();
    let before = runtime.state().read_snapshot();
    let guard = runtime.edit_guard(P).unwrap();
    let edit = |mechanic| {
        AppMessage::edit(
            P,
            U,
            ScopeAction::MechanicList(MechanicListAction::SetEnabled {
                mechanic,
                enabled: false,
            }),
        )
    };
    let result = runtime.auto_plan_universe(P, U).unwrap();
    let UniverseSolveStatus::Solved { cost, .. } = result.status else {
        panic!()
    };
    assert!((cost - 52_428_928.0).abs() < 1e-7);
    let after = runtime.state().read_snapshot();
    let rows = after.scope(P, SCOPE).unwrap();
    assert_eq!(rows.len(), 2);
    assert!(rows.index(extra).is_none());
    assert_eq!(
        rows.row_entity(rows.index(MechanicId(7)).unwrap()),
        Some(drop)
    );
    assert_eq!(
        after.row_annotation::<Destination>(launch).unwrap(),
        Some(note)
    );
    assert_eq!(
        runtime
            .check_edit(&guard, &edit(MechanicId(7)))
            .unwrap_err()
            .code,
        "stale-edit"
    );
    runtime.check_edit(&guard, &edit(MechanicId(8))).unwrap();
    let persisted = after.document_for_save(P).unwrap();
    runtime.undo().unwrap();
    assert_eq!(
        runtime
            .state()
            .read_snapshot()
            .document_for_save(P)
            .unwrap(),
        before.document_for_save(P).unwrap()
    );
    runtime.redo().unwrap();
    assert_eq!(
        runtime
            .state()
            .read_snapshot()
            .document_for_save(P)
            .unwrap(),
        persisted
    );
}
