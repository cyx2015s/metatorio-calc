//! File aliases are resolved once, before an edit can address a World row.
use metatorio_factorio_model::{
    ExternalInputId, FactoryId, MechanicId, ProjectId, TargetExpressionId, TargetId, TargetTermId,
};
use metatorio_factorio_project::{
    AppDocument, AppMessage, ProjectImport, RuntimeState, ScopeAction, TargetExpressionAction,
    write_document_file,
};
use serde_json::json;

fn projects() -> serde_json::Value {
    let table = |located: bool| {
        let flow = |id| {
            if located {
                json!({"location":{"kind":"space"},"flow":id})
            } else {
                json!(id)
            }
        };
        json!({
            "id":0,
            "targets":[
                {"id":0, "flow":flow("Heat"), "amount":1.},
                {"id":0, "flow":flow("Heat"), "amount":2.}
            ],
            "external_inputs":[
                {"id":0, "flow":flow("Heat"), "penalty":3.},
                {"id":0, "flow":flow("Electricity"), "penalty":4.}
            ],
            "target_expressions":[
                {"id":0, "terms":[
                    {"id":0, "flow":flow("Heat"), "coefficient":5.},
                    {"id":0, "flow":flow("Electricity"), "coefficient":6.}
                ]},
                {"id":0, "terms":[{"id":0, "flow":flow("Heat"), "coefficient":7.}]}
            ],
            "mechanics":[{"id":0},{"id":0,"enabled":false}]
        })
    };
    json!([
        {"id":0, "factories":[table(false),{"id":0}], "universes":[table(true),{"id":0}]},
        {"id":0, "factories":[{"id":0,"mechanics":[{"id":0}]}]},
        {"id":1,"factories":[{"id":2,"mechanics":[{"id":3}]}]}
    ])
}

fn input() -> AppDocument {
    AppDocument::from_projects(serde_json::from_value(projects()).unwrap())
}

fn reopen(document: &AppDocument) -> AppDocument {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("repaired.metatorio");
    write_document_file(document, &path).unwrap();
    let copy = ProjectImport::read(&path).unwrap().into_document().unwrap();
    assert_eq!(&copy, document);
    copy
}

#[test]
fn direct_rows_are_addressable_within_their_own_parent_and_type() {
    let mut state = RuntimeState::new(input()).unwrap();
    let p = ProjectId(0);
    assert_eq!(state.revision(), 0);
    assert!(state.dirty_projects().is_empty());
    let projects: Vec<_> = state.project_rows().collect();
    assert_eq!(projects[0].id(), p);
    assert_ne!(projects[1].id(), p);
    assert_ne!(projects[1].id(), projects[2].id());
    assert_eq!(projects[2].id(), ProjectId(1));
    assert_eq!(projects[1].factories().next().unwrap().0, FactoryId(0));
    assert_eq!(state.import_notices(p)[0].code, "remapped-duplicate-id");
    assert_eq!(
        state.import_notices(projects[1].id())[0].code,
        "remapped-duplicate-id"
    );
    assert!(state.import_notices(ProjectId(1)).is_empty());
    let (factory, _) = projects[0].factories().nth(1).unwrap();
    let (universe, _) = projects[0].factories().last().unwrap();
    assert_ne!(factory, FactoryId(0));
    assert_ne!(universe, FactoryId(0));
    let local = FactoryId(0);
    let remote = projects[0].factories().nth(2).unwrap().0;
    assert_ne!(local, remote);
    for target in [local, remote] {
        let scope = state.read_scope(p, target).unwrap();
        assert_eq!(scope.target_id(0), Some(TargetId(0)));
        assert_eq!(scope.external_input_id(0), Some(ExternalInputId(0)));
        assert_eq!(scope.expression_id(0), Some(TargetExpressionId(0)));
        assert_eq!(scope.term_id(0, 0), Some(TargetTermId(0)));
        assert_eq!(scope.term_id(1, 0), Some(TargetTermId(0)));
        assert_eq!(scope.row_id(0), Some(MechanicId(0)));
        assert_eq!(scope.target(1).1, 2.);
        assert_eq!(scope.external_input(1).1, 4.);
        assert_ne!(scope.target_id(1).unwrap(), TargetId(0));
        assert_ne!(scope.external_input_id(1).unwrap(), ExternalInputId(0));
        assert_ne!(scope.expression_id(1).unwrap(), TargetExpressionId(0));
        assert_ne!(scope.term_id(0, 1).unwrap(), TargetTermId(0));
        assert_ne!(scope.row_id(1).unwrap(), MechanicId(0));
    }
    // The same term key names four different cells. Only the one identified
    // by the full project, scope and expression address should change.
    state
        .dispatch(AppMessage::edit(
            p,
            local,
            ScopeAction::TargetExpression(TargetExpressionAction::SetTermCoefficient {
                expression: TargetExpressionId(0),
                term: TargetTermId(0),
                coefficient: 9.,
            }),
        ))
        .unwrap();
    let saved = state.read_snapshot().export_document();
    let clean = RuntimeState::new(reopen(&saved)).unwrap();
    assert_eq!(clean.read_snapshot().export_document(), saved);
    for (scope, first) in [(local, 9.), (remote, 5.)] {
        let read = clean.read_scope(p, scope).unwrap();
        assert!(read.terms(0).map(|(_, c)| c).eq([first, 6.]));
        assert!(read.terms(1).map(|(_, c)| c).eq([7.]));
    }
    assert!(
        clean
            .project_rows()
            .all(|p| clean.import_notices(p.id()).is_empty())
    );
}

#[test]
fn only_a_collision_in_the_source_requires_a_save_as_notice() {
    let mut doc = input();
    doc.projects.truncate(1);
    let mut s = RuntimeState::default();
    s.import_projects(doc).unwrap();
    let p = s.project_rows().next().unwrap().id();
    let repaired = s.read_snapshot().export_document();
    assert_eq!(s.import_notices(p).len(), 1);
    assert_eq!(s.import_notices(p)[0].code, "remapped-duplicate-id");
    let old = s.read_project(p).unwrap().entity();
    s.undo().unwrap();
    assert!(s.read_project(p).is_none());
    s.redo().unwrap();
    assert_ne!(s.read_project(p).unwrap().entity(), old);
    assert_eq!(s.read_snapshot().export_document(), repaired);
    assert_eq!(s.import_notices(p)[0].code, "remapped-duplicate-id");
    s.import_projects(reopen(&repaired)).unwrap();
    let other = s.project_rows().nth(1).unwrap().id();
    assert_ne!(p, other);
    assert!(s.import_notices(other).is_empty());
    assert_eq!(
        s.export_project(other).unwrap().scopes,
        repaired.projects[0].scopes
    );
}

#[test]
fn a_headerless_file_still_protects_projects_without_a_collision() {
    let old = json!({"projects": projects()});
    let file = ProjectImport::parse(&old.to_string()).unwrap();
    let state = RuntimeState::new(file.into_document().unwrap()).unwrap();
    let codes = |id| {
        state
            .import_notices(id)
            .iter()
            .map(|n| n.code.as_str())
            .collect::<Vec<_>>()
    };
    let repaired = codes(ProjectId(0));
    assert!(repaired.contains(&"remapped-duplicate-id"));
    // This collision already protects the original; pristine siblings still get the upgrade notice.
    assert_eq!(codes(ProjectId(1)), ["format-upgrade"]);
}
