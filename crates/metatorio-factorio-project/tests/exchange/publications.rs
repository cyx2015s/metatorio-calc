//! Real publications for the desktop merge contract. The client applies its own
//! code to these snapshots (pnpm test:world-sync). No second patcher in Rust.
use metatorio_core::{
    DualVar, IdWithQuality, Location, Resource,
    process::{orbital_drop, orbital_export},
};
use metatorio_factorio_model::{
    ExternalInputId, FactoryId, MechanicId, ProjectId, TargetExpressionId, TargetId, TargetTermId,
};
use metatorio_factorio_project::{
    AppDocument, AppMessage, DocumentUpdate, ExternalInputAction, MechanicListAction, RuntimeState,
    ScopeAction, TargetAction, TargetExpressionAction, state::read::ReadSnapshot,
};
use serde_json::json;

const PROJECT: ProjectId = ProjectId(1);
const FACTORY: FactoryId = FactoryId(2);

fn project() -> RuntimeState {
    let power = Resource::from(DualVar::electricity());
    let heat = Resource::new(Location::space(), DualVar::heat());
    let gear = IdWithQuality::new("gear", "rare");
    let placed = |key| {
        json!({"location":Location::planet("nauvis"),"activity":{
             "type":"process","process":key, "item":gear,"peer":Location::space()
        }})
    };
    let file = json!([{"id":PROJECT,"scopes":[{
        "id":FACTORY,
        "mechanics":[
          {"id":1,"enabled":true,"mechanic":{"activity":{"type":"recipe","recipe":gear}}},
          {"id":2,"enabled":true,"mechanic":placed(orbital_export())},
          {"id":3,"enabled":true,"mechanic":placed(orbital_drop())}
        ],
        "targets":[{"id":1,"flow":power},{"id":2,"flow":heat}],
        "external_inputs":[{"id":1,"flow":heat,"penalty":1},{"id":2,"flow":power,"penalty":3}],
        "target_expressions":[{"id":1,"terms":[{"id":1,"flow":power},{"id":2,"flow":heat}]}]
      },{"id":3,"targets":[{"id":1,"flow":power}]}]}]);
    RuntimeState::new(AppDocument::from_projects(
        serde_json::from_value(file).unwrap(),
    ))
    .unwrap()
}

fn publish(s: &RuntimeState, base: &ReadSnapshot) -> DocumentUpdate {
    let sync = s.sync_document(Some(base.revision()));
    assert_eq!(sync.revision, s.revision());
    assert_eq!(sync.timeline, s.history_status().workspace);
    let stamps = s.project_rows().flat_map(|p| {
        p.scopes()
            .map(move |(id, scope)| (p.id(), id, scope.solve_version()))
    });
    assert!(stamps.eq(sync.solve_generations.iter().copied()));
    if std::env::var_os("METATORIO_TRACE_SYNC").is_some() {
        println!(
            "METATORIO_SYNC {}",
            json!({
               "previous":base.editor_document(),"base":base.revision(),
               "sync":sync,"expected":s.read_snapshot().editor_document()
            })
        );
    }
    sync.update
}

fn change(state: &mut RuntimeState, action: ScopeAction) -> DocumentUpdate {
    let old = state.read_snapshot();
    assert!(
        state
            .dispatch(AppMessage::edit(PROJECT, FACTORY, action))
            .unwrap()
            .changed
    );
    publish(state, &old)
}

fn amount(amount: f64) -> ScopeAction {
    ScopeAction::Target(TargetAction::SetAmount {
        target: TargetId(1),
        amount,
    })
}

#[test]
fn mixed_placements_and_tables_roundtrip_through_the_client() {
    use DocumentUpdate::*;
    let mut s = project();
    let start = s.read_snapshot();
    assert!(matches!(publish(&s, &start), Current { .. }));
    for id in 1..=3 {
        let cmd = ScopeAction::MechanicList(MechanicListAction::SetEnabled {
            mechanic: MechanicId(id),
            enabled: false,
        });
        assert!(
            matches!(change(&mut s,cmd),Row{entry,..} if entry.id==MechanicId(id) && !entry.enabled)
        );
    }
    assert!(matches!(publish(&s, &start), Full { .. }));
    let expression = TargetExpressionId(1);
    let term = TargetTermId(2);
    let input = ExternalInputId(1);
    for cmd in [
        amount(2.5),
        ScopeAction::ExternalInput(ExternalInputAction::SetPenalty { input, penalty: 0. }),
        ScopeAction::TargetExpression(TargetExpressionAction::SetConstant {
            expression,
            constant: 1.5,
        }),
        ScopeAction::TargetExpression(TargetExpressionAction::SetTermCoefficient {
            expression,
            term,
            coefficient: -2.,
        }),
    ] {
        assert!(matches!(change(&mut s, cmd), Scalar { .. }));
        let old = s.read_snapshot();
        s.undo().unwrap();
        publish(&s, &old);
        let old = s.read_snapshot();
        s.redo().unwrap();
        publish(&s, &old);
    }
    let local = Resource::from(DualVar::item("ore".into()));
    let remote = Resource::new(Location::space(), local.flow.clone());
    for cmd in [
        ScopeAction::Target(TargetAction::SetFlow {
            target: TargetId(1),
            resource: local,
        }),
        ScopeAction::ExternalInput(ExternalInputAction::SetFlow {
            input,
            resource: remote.clone(),
        }),
        ScopeAction::TargetExpression(TargetExpressionAction::SetTermFlow {
            expression,
            term,
            resource: remote,
        }),
    ] {
        assert!(matches!(change(&mut s, cmd), Table { .. }));
    }
}

#[derive(Clone, PartialEq)]
struct Note(u32);
impl metatorio_factorio_project::state::SessionComponent for Note {}

#[test]
fn skipped_revisions_follow_the_live_branch_and_preserve_the_original_snapshot() {
    use DocumentUpdate::*;
    let mut s = project();
    let start = s.read_snapshot();
    let p = start.project(PROJECT).unwrap().entity();
    s.edit_components(&start, "标注", |edit| edit.set(p, Note(1)))
        .unwrap();
    assert!(matches!(publish(&s, &start), RevisionOnly { .. }));
    change(&mut s, amount(3.));
    change(&mut s, amount(4.));
    assert!(matches!(publish(&s, &start), Scalar { value: 4., .. }));
    let abandoned = s.read_snapshot();
    s.undo().unwrap();
    change(&mut s, amount(5.));
    assert!(matches!(publish(&s, &abandoned), Full { .. }));
    let before = s.read_snapshot();
    let fixed = json!(before.editor_document());
    for i in 0..150 {
        s.dispatch(AppMessage::edit(PROJECT, FACTORY, amount((i + 6) as f64)))
            .unwrap();
    }
    assert!(matches!(publish(&s, &before), Full { .. }));
    assert_eq!(json!(before.editor_document()), fixed);
}
