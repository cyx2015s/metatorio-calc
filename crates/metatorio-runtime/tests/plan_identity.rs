//! Verify row identity across a real, settled two-site cargo plan.
#![cfg(feature = "highs")]

#[path = "support/route.rs"]
mod route;
use metatorio_core::mechanic::MechanicKind;
use metatorio_core::{
    IdWithQuality, Location,
    process::{orbital_drop, orbital_export},
};
use metatorio_data::store::PrototypeStore;
use metatorio_factorio_catalog::preset::{MechanicAction, NewMechanic, SelectionEdit};
use metatorio_factorio_engine::SolveStatus;
use metatorio_factorio_model::FactoryId;
use metatorio_factorio_model::{MechanicId, ProjectId};
use metatorio_factorio_project::{
    AppMessage, MechanicListAction, ScopeAction,
    document::AppDocument,
    state::{DisplayAnnotation, RowAnnotation, SessionComponent},
};
use metatorio_runtime::Runtime;
use serde::{Deserialize, Serialize};
use serde_json::json;

const P: ProjectId = ProjectId(1);
const U: FactoryId = FactoryId(3);
const SCOPE: FactoryId = U;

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
    let result = runtime.auto_plan(P, U).unwrap().into_result();
    let SolveStatus::Solved {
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
    expected.projects[0]
        .factories_mut()
        .last()
        .unwrap()
        .mechanics[0]
        .enabled = true;
    assert_eq!(after.document_for_save(P).unwrap(), expected);
    runtime.auto_plan(P, U).unwrap();
    assert!(after.is_current(runtime.state()));
    runtime.undo().unwrap();
    check(&runtime, false);
    runtime.redo().unwrap();
    check(&runtime, true);
}

fn add_drop(location: Location, item: IdWithQuality) -> AppMessage {
    let delivery = NewMechanic::new(MechanicKind::Process)
        .with(MechanicAction::Select(SelectionEdit::Process(
            orbital_drop().into(),
        )))
        .with(MechanicAction::Select(SelectionEdit::Item(item)));
    AppMessage::edit(
        P,
        U,
        metatorio_factorio_project::ScopeAction::place(delivery, Some(location)),
    )
}

#[test]
fn an_active_reverse_route_cannot_steal_a_disabled_delivery_or_its_notes() {
    let mut runtime = freight();
    let planet = Location::planet("b");
    let ore = IdWithQuality::new("ore", "rare");
    // Reservations prefer active twins. Neither an active export of the
    // exact item nor an active drop of a different grade is a twin of #7.
    let reverse = NewMechanic::new(MechanicKind::Process)
        .with(MechanicAction::Select(SelectionEdit::Process(
            orbital_export().into(),
        )))
        .with(MechanicAction::Select(SelectionEdit::Item(ore.clone())));
    let reverse_id = runtime
        .dispatch(AppMessage::edit(
            P,
            U,
            metatorio_factorio_project::ScopeAction::place(reverse, Some(planet.clone())),
        ))
        .unwrap()
        .created
        .mechanics[0];
    let normal_id = runtime
        .dispatch(add_drop(planet.clone(), IdWithQuality::from("ore")))
        .unwrap()
        .created
        .mechanics[0];
    let initial = runtime.state().read_snapshot();
    let rows = initial.scope(P, SCOPE).unwrap();
    let delivery = rows.row_entity(rows.index(MechanicId(7)).unwrap()).unwrap();
    let launch = rows.row_entity(rows.index(MechanicId(8)).unwrap()).unwrap();
    let reverse = rows.row_entity(rows.index(reverse_id).unwrap()).unwrap();
    let note = RowAnnotation {
        value: Destination("b".into()),
        links: vec![Some(launch)],
    };
    runtime
        .set_row_annotation(&initial, delivery, Some(note.clone()))
        .unwrap();
    let other_note = RowAnnotation {
        value: Destination("space".into()),
        links: vec![],
    };
    runtime
        .set_row_annotation(
            &runtime.state().read_snapshot(),
            reverse,
            Some(other_note.clone()),
        )
        .unwrap();
    let before = runtime.state().read_snapshot();
    let result = runtime.auto_plan(P, U).unwrap().into_result();
    let SolveStatus::Solved { mechanics, .. } = result.status else {
        panic!("a -> space -> b must deliver rare ore")
    };
    assert!(
        mechanics
            .iter()
            .any(|m| m.mechanic == MechanicId(7) && (m.amount - 100.).abs() < 1e-8)
    );
    let check = |runtime: &Runtime| {
        let view = runtime.state().read_snapshot();
        let rows = view.scope(P, SCOPE).unwrap();
        assert_eq!(rows.len(), 2);
        assert!(rows.index(reverse_id).is_none());
        assert!(rows.index(normal_id).is_none());
        let i = rows.index(MechanicId(7)).unwrap();
        assert_eq!(rows.row_entity(i), Some(delivery));
        assert!(rows.row(i).enabled);
        assert_eq!(rows.row(i).location, Some(&planet));
        assert_eq!(rows.row(i).content.process, Some(&orbital_drop()));
        assert_eq!(rows.row(i).content.item, Some(&ore));
        assert_eq!(rows.row(i).content.peer, Some(&Location::space()));
        assert_eq!(
            view.row_annotation::<Destination>(delivery)
                .unwrap()
                .as_ref(),
            Some(&note)
        );
    };
    check(&runtime);
    runtime.undo().unwrap();
    let restored = runtime.state().read_snapshot();
    assert_eq!(
        restored.document_for_save(P).unwrap(),
        before.document_for_save(P).unwrap()
    );
    // Undo restores the document ID. A resurrected row must not revive
    // a stale ECS handle, while surviving linked rows retain their identity.
    let rows = restored.scope(P, SCOPE).unwrap();
    let revived = rows.row_entity(rows.index(reverse_id).unwrap()).unwrap();
    assert_ne!(revived, reverse);
    assert!(restored.row_annotation::<Destination>(reverse).is_err());
    assert_eq!(
        restored.row_annotation::<Destination>(revived).unwrap(),
        Some(other_note)
    );
    assert_eq!(
        rows.row_entity(rows.index(MechanicId(7)).unwrap()),
        Some(delivery)
    );
    assert_eq!(
        restored.row_annotation::<Destination>(delivery).unwrap(),
        Some(note.clone())
    );
    runtime.redo().unwrap();
    check(&runtime);
}

#[test]
fn a_fresh_plan_snapshot_cannot_insert_a_delivery_to_space() {
    let mut runtime = freight();
    let before = runtime.state().read_snapshot();
    let ore = IdWithQuality::new("ore", "rare");
    assert!(
        runtime
            .dispatch(add_drop(Location::space(), ore.clone()))
            .is_err()
    );
    let input = runtime.factory_snapshot(P, SCOPE).unwrap();
    let delivery = route::shipment(orbital_drop(), Location::space(), ore);
    assert!(input.publish(&mut runtime, &[delivery]).is_err());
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
        .dispatch(add_drop(
            Location::planet("a"),
            IdWithQuality::new("ore", "rare"),
        ))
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
    let result = runtime.auto_plan(P, U).unwrap();
    let SolveStatus::Solved { cost, .. } = result.status else {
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
