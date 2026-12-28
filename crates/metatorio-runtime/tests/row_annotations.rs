//! Third-party file metadata uses only the public World and project APIs.
use metatorio_runtime::{
    analysis::AnalysisScope,
    state::{DisplayAnnotation, Entity, RowAnnotation, RowAnnotations},
    *,
};
use serde::{Deserialize, Serialize};
use serde_json::json;

const P: ProjectId = ProjectId(1);
const F: AnalysisScope = AnalysisScope::Factory(FactoryId(2));
const U: AnalysisScope = AnalysisScope::Universe(UniverseId(2));

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
struct Review {
    ticket: u64,
    loss: Option<f64>,
}
impl DisplayAnnotation for Review {
    const KEY: &'static str = "factory.review@1";
}

fn note(links: Vec<Option<Entity>>) -> RowAnnotation<Review> {
    RowAnnotation {
        value: Review {
            ticket: 101,
            loss: Some(0.1),
        },
        links,
    }
}

// Same scope and row numbers in two namespaces. The second local row is
// deliberately a different configuration even when its file ID repeats.
fn fixture(second: u64) -> AppDocument {
    serde_json::from_value(json!({
        "projects":[{"id":1,"planning":{"preserve_existing_mechanics":false},
            "factories":[{"id":2,"mechanics":[
                {"id":3,"mechanic":{"type":"generator","temperature":165}},
                {"id":second,"mechanic":{"type":"generator","temperature":500}}
            ]}],
            "universes":[{"id":2,"mechanics":[
                {"id":3,"mechanic":{"type":"rocket-export","location":{"kind":"planet","name":"a"}}},
                {"id":second,"mechanic":{"type":"orbital-drop","location":{"kind":"planet","name":"a"}}}
            ]}]
        },{"id":8,"factories":[{"id":9,"mechanics":[{"id":10,"mechanic":{"type":"solar"}}]}]}]
    })).unwrap()
}

fn row(s: &RuntimeState, scope: AnalysisScope, i: usize) -> Entity {
    s.read_scope(P, scope).unwrap().row_entity(i).unwrap()
}

fn read(s: &RuntimeState, owner: Entity) -> Option<RowAnnotation<Review>> {
    s.read_snapshot().row_annotation(owner).unwrap()
}

fn save(s: &RuntimeState) -> AppDocument {
    s.read_snapshot().document_for_save(P).unwrap()
}

fn list(scope: AnalysisScope, action: MechanicListAction) -> AppMessage {
    AppMessage::edit(P, scope, ScopeAction::MechanicList(action))
}

#[test]
fn a_note_is_one_persistent_edit_without_a_numerical_invalidation() {
    let mut s = RuntimeState::new(fixture(4)).unwrap();
    let start = s.read_snapshot();
    let owner = row(&s, F, 0);
    let other = row(&s, U, 1);
    let change = note(vec![Some(owner), None, Some(other)]);
    let receipt = s
        .set_row_annotation(&start, owner, Some(change.clone()))
        .unwrap();
    assert!(receipt.changed && s.dirty_projects.contains(&P));
    assert!(matches!(
        receipt.commands.as_slice(),
        [RuntimeCommand::Persist {
            project: P,
            path: None
        }]
    ));
    assert_eq!(save(&s).schema_version, 5);
    assert_eq!(
        s.read_snapshot()
            .document_for_save(ProjectId(8))
            .unwrap()
            .schema_version,
        2
    );
    for target in [F, U] {
        let old = start.scope(P, target).unwrap();
        let new = s.read_scope(P, target).unwrap();
        assert_eq!(old.inputs_version(), new.inputs_version());
        assert_eq!(old.solve_version(), new.solve_version());
        assert_eq!(new.planning_version(), receipt.revision);
    }
    assert!(start.row_annotation::<Review>(owner).unwrap().is_none());
    assert!(s.set_row_annotation::<Review>(&start, owner, None).is_err());
    let marked = s.read_snapshot();
    assert!(
        !s.set_row_annotation(&marked, owner, Some(change.clone()))
            .unwrap()
            .changed
    );
    assert!(marked.is_current(&s));
    assert_eq!(
        marked
            .world()
            .get::<RowAnnotations>(owner)
            .unwrap()
            .keys()
            .collect::<Vec<_>>(),
        [Review::KEY]
    );
    for redo in [false, true] {
        let receipt = if redo { s.redo() } else { s.undo() }.unwrap();
        assert_eq!(
            receipt.history.focus,
            Some(HistoryFocus {
                project: Some(P),
                factory: Some(FactoryId(2)),
                universe: None,
            })
        );
        assert!(matches!(
            receipt.commands.as_slice(),
            [RuntimeCommand::Persist {
                project: P,
                path: None
            }]
        ));
        assert_eq!(read(&s, owner), redo.then(|| change.clone()));
        for target in [F, U] {
            let now = s.read_scope(P, target).unwrap();
            assert_eq!(now.planning_version(), receipt.revision);
            assert_eq!(now.solve_version(), 0);
        }
    }
    assert!(!marked.is_current(&s));
    s.set_row_annotation::<Review>(&s.read_snapshot(), owner, None)
        .unwrap();
    assert!(s.world().get::<RowAnnotations>(owner).is_none());
    assert_eq!(save(&s).schema_version, 2);
    assert!(
        serde_json::to_value(save(&s)).unwrap()["projects"][0]
            .get("row_annotations")
            .is_none()
    );
    // A plan captured after removing the mark would erase the link brought
    // back by undo. Both sides of this history edge must be restamped.
    let revision = s.revision;
    s.undo().unwrap();
    assert!(s.read_scope(P, U).unwrap().planning_version() > revision);
    assert_eq!(read(&s, owner), Some(change));
}

#[test]
fn a_decoder_cannot_replace_an_incompatible_record_under_the_same_version() {
    #[derive(Serialize, Deserialize, PartialEq)]
    struct WrongReview {
        ticket: u64,
    }
    impl DisplayAnnotation for WrongReview {
        const KEY: &'static str = Review::KEY;
    }
    let mut s = RuntimeState::new(fixture(4)).unwrap();
    let owner = row(&s, U, 0);
    s.set_row_annotation(&s.read_snapshot(), owner, Some(note(vec![])))
        .unwrap();
    let view = s.read_snapshot();
    assert!(view.row_annotation::<WrongReview>(owner).is_err());
    assert!(
        s.set_row_annotation::<WrongReview>(&view, owner, None)
            .is_err()
    );
    assert!(
        s.set_row_annotation(
            &view,
            owner,
            Some(RowAnnotation {
                value: WrongReview { ticket: 102 },
                links: vec![]
            })
        )
        .is_err()
    );
    assert!(view.is_current(&s));
    assert_eq!(read(&s, owner), Some(note(vec![])));
}

#[test]
fn failed_writes_do_not_consume_history_or_project_addresses() {
    let mut s = RuntimeState::new(fixture(4)).unwrap();
    let owner = row(&s, F, 0);
    let pinned = s.read_snapshot();
    let outside = s
        .read_scope(ProjectId(8), FactoryId(9).into())
        .unwrap()
        .row_entity(0)
        .unwrap();
    let foreign = row(&s.clone(), F, 0);
    for invalid in [outside, foreign, s.project_entity(P).unwrap()] {
        let change = note(vec![Some(row(&s, U, 0)), Some(invalid)]);
        assert!(s.set_row_annotation(&pinned, owner, Some(change)).is_err());
    }
    let mut invalid = note(vec![]);
    invalid.value.loss = Some(f64::NAN);
    assert!(s.set_row_annotation(&pinned, owner, Some(invalid)).is_err());
    assert!(
        s.set_row_annotation(&pinned, outside, Some(note(vec![Some(owner)])))
            .is_err()
    );
    assert!(pinned.is_current(&s));
    assert_eq!(
        pinned.export_document(),
        s.read_snapshot().export_document()
    );
    assert!(!s.history_status().can_undo && s.dirty_projects.is_empty());
    assert!(s.world().iter::<RowAnnotations>().next().is_none());
}

#[test]
fn clone_relinks_within_the_copied_set_and_preserves_external_links() {
    for (scope, other) in [(F, U), (U, F)] {
        let mut s = RuntimeState::new(fixture(4)).unwrap();
        let owner = row(&s, scope, 0);
        let sibling = row(&s, scope, 1);
        let external = row(&s, other, 1);
        let links = |x, y| note(vec![Some(x), Some(y), Some(external)]);
        s.set_row_annotation(&s.read_snapshot(), owner, Some(links(owner, sibling)))
            .unwrap();
        let created = s
            .dispatch(AppMessage::Project {
                project: P,
                action: match scope {
                    AnalysisScope::Factory(factory) => ProjectAction::CloneFactory { factory },
                    AnalysisScope::Universe(universe) => ProjectAction::CloneUniverse { universe },
                },
            })
            .unwrap()
            .created;
        let copy: AnalysisScope = match scope {
            AnalysisScope::Factory(_) => created.factories[0].into(),
            AnalysisScope::Universe(_) => created.universes[0].into(),
        };
        let inspect = |s: &RuntimeState| {
            let one = row(s, copy, 0);
            assert_eq!(read(s, one), Some(links(one, row(s, copy, 1))));
            assert_eq!(read(s, owner), Some(links(owner, sibling)));
            one
        };
        let copied = inspect(&s);
        s.undo().unwrap();
        s.redo().unwrap();
        assert_ne!(copied, inspect(&s));
        let id = s
            .dispatch(list(
                scope,
                MechanicListAction::Clone {
                    mechanic: MechanicId(3),
                },
            ))
            .unwrap()
            .created
            .mechanics[0];
        let single = s
            .child_entity(s.scope_entity(P, scope).unwrap(), id)
            .unwrap();
        assert_eq!(read(&s, single), Some(links(single, sibling)));
        let fork = s.clone();
        assert!(
            fork.read_snapshot()
                .row_annotation::<Review>(owner)
                .is_err()
        );
        let new_owner = row(&fork, copy, 0);
        assert_eq!(
            read(&fork, new_owner),
            Some(note(vec![
                Some(new_owner),
                Some(row(&fork, copy, 1)),
                Some(row(&fork, other, 1))
            ]))
        );
    }
}

#[test]
fn no_decoder_round_trip_duplicate_legacy_leaves_and_conflicting_import() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("review.metatorio");
    let mut s = RuntimeState::new(fixture(3)).unwrap();
    let owner = row(&s, F, 1);
    let related = row(&s, U, 1);
    s.set_row_annotation(
        &s.read_snapshot(),
        owner,
        Some(note(vec![Some(related), Some(row(&s, F, 0))])),
    )
    .unwrap();
    let mut doc = save(&s);
    let raw = r#"{ "loss": 0.10, "ticket" : 101 }"#;
    doc.projects[0].row_annotations[0].json = raw.into();
    doc.schema_version = 2; // detached DTO with a stale file header
    write_document_file(&doc, &path).unwrap();
    let reloaded = ProjectImport::read(&path).unwrap().into_document().unwrap();
    assert_eq!(reloaded.schema_version, 5);
    let stored = &reloaded.projects[0].row_annotations[0];
    assert_eq!(stored.owner.occurrence, 1);
    assert_eq!(stored.links[0].unwrap().occurrence, 1);
    assert_eq!(stored.links[1].unwrap().occurrence, 0);

    // No type registration or reads between opening and saving again.
    let mut other = RuntimeState::new(reloaded).unwrap();
    other
        .dispatch(list(
            F,
            MechanicListAction::Remove {
                mechanic: MechanicId(3),
            },
        ))
        .unwrap();
    let saved = save(&other);
    let stored = &saved.projects[0].row_annotations[0];
    assert_eq!(stored.owner.occurrence, 0);
    assert_eq!(stored.links[1], None);
    assert_eq!(stored.json, raw);
    write_document_file(&saved, &path).unwrap();
    let imported = ProjectImport::read(&path).unwrap().into_document().unwrap();
    s.import_projects(imported).unwrap();
    let fresh = s.read_snapshot();
    let project = fresh.project_rows().last().unwrap();
    assert_ne!(project.id(), P);
    let one = project.factories().next().unwrap().1.row_entity(0).unwrap();
    let two = project.universes().next().unwrap().1.row_entity(1).unwrap();
    assert_eq!(read(&s, one), Some(note(vec![Some(two), None])));
    assert_eq!(
        read(&s, owner),
        Some(note(vec![Some(related), Some(row(&s, F, 0))]))
    );
    let copy = fresh.export_project(project.id()).unwrap();
    let stored = &copy.row_annotations[0];
    assert_eq!(stored.json, raw);
    assert_eq!(stored.links[0].unwrap().occurrence, 0);
    assert_ne!(stored.links[0].unwrap().mechanic, MechanicId(3));
}

#[test]
fn invalid_or_semantically_unknown_records_never_mount_or_replace_a_file() {
    let mut state = RuntimeState::new(fixture(3)).unwrap();
    state
        .set_row_annotation(
            &state.read_snapshot(),
            row(&state, F, 1),
            Some(note(vec![Some(row(&state, U, 1))])),
        )
        .unwrap();
    let good = save(&state);
    let json = serde_json::to_value(&good).unwrap();
    for version in 1..5 {
        let mut bad = json.clone();
        bad["schema_version"] = json!(version);
        assert!(ProjectImport::parse(&bad.to_string()).is_err());
    }
    for kind in [
        json!(null),
        json!("constraint"),
        json!("metadata"),
        json!({"display":null}),
    ] {
        let mut bad = json.clone();
        bad["projects"][0]["row_annotations"][0]["kind"] = kind;
        assert!(ProjectImport::parse(&bad.to_string()).is_err());
    }
    let mut bad = json.clone();
    bad["projects"][0]["row_annotations"][0]["bound"] = json!(5);
    assert!(ProjectImport::parse(&bad.to_string()).is_err());
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("old.metatorio");
    write_document_file(&good, &path).unwrap();
    let old = std::fs::read(&path).unwrap();
    for i in 0..7 {
        let mut bad = good.clone();
        let p = &mut bad.projects[0];
        let r = &mut p.row_annotations[0];
        match i {
            0 => r.key = "unversioned".into(),
            1 => r.links[0].as_mut().unwrap().occurrence = 99,
            2 => r.owner.mechanic = MechanicId(999),
            3 => r.json = r#"{"a":0,"a":1}"#.into(),
            4 => r.json = r#"{"value":1e-799}"#.into(),
            5 => p.row_annotations.push(p.row_annotations[0].clone()),
            _ => p.factories.push(p.factories[0].clone()),
        }
        assert!(
            ProjectImport::parse(&serde_json::to_string(&bad).unwrap()).is_err(),
            "{i}"
        );
        assert!(write_document_file(&bad, &path).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), old);
        assert!(RuntimeState::new(bad.clone()).is_err());
        let before = state.read_snapshot();
        assert!(state.import_projects(bad).is_err());
        assert!(before.is_current(&state));
    }
}

#[test]
fn deleted_links_are_null_until_undo_rebinds_the_new_entity() {
    let mut s = RuntimeState::new(fixture(4)).unwrap();
    let owner = row(&s, F, 1);
    let linked = row(&s, U, 0);
    s.set_row_annotation(
        &s.read_snapshot(),
        owner,
        Some(note(vec![Some(linked), Some(owner)])),
    )
    .unwrap();
    let original = s.read_snapshot();
    s.dispatch(list(
        U,
        MechanicListAction::Remove {
            mechanic: MechanicId(3),
        },
    ))
    .unwrap();
    let mut previous = linked;
    for _ in 0..3 {
        assert!(!s.world().contains(previous));
        assert_eq!(read(&s, owner), Some(note(vec![None, Some(owner)])));
        assert!(save(&s).projects[0].row_annotations[0].links[0].is_none());
        s.undo().unwrap();
        let restored = row(&s, U, 0);
        assert_ne!(restored, linked);
        assert_ne!(restored, previous);
        assert_eq!(
            read(&s, owner),
            Some(note(vec![Some(restored), Some(owner)]))
        );
        previous = restored;
        s.redo().unwrap();
    }
    assert_eq!(
        original.row_annotation::<Review>(owner).unwrap(),
        Some(note(vec![Some(linked), Some(owner)]))
    );
    let mut reopened = RuntimeState::new(save(&s)).unwrap();
    let new_owner = row(&reopened, F, 1);
    reopened
        .dispatch(list(
            F,
            MechanicListAction::SetOrder {
                mechanics: vec![MechanicId(4), MechanicId(3)],
            },
        ))
        .unwrap();
    assert_eq!(row(&reopened, F, 0), new_owner);
    assert_eq!(
        read(&reopened, new_owner),
        Some(note(vec![None, Some(new_owner)]))
    );
}

fn mounted(mut doc: AppDocument) -> Runtime {
    doc.projects[0].context_id = Some("demo".into());
    let mut rt = Runtime::from_document(doc).unwrap();
    rt.install_context(
        "demo".into(),
        metatorio_data::store::PrototypeStore::load(&json!({})).unwrap(),
    );
    rt
}

#[test]
fn a_workspace_replacement_never_authorizes_an_old_ticket_at_the_same_revision() {
    let mut rt = mounted(fixture(4));
    let old = rt.state().read_snapshot();
    let owner = row(rt.state(), F, 0);
    rt.replace_workspace(RuntimeState::new(fixture(4)).unwrap())
        .unwrap();
    assert_eq!(old.revision(), rt.state().revision);
    assert!(
        rt.set_row_annotation(&old, owner, Some(note(vec![])))
            .is_err()
    );
    assert!(
        rt.set_row_annotation(&old, row(rt.state(), F, 0), Some(note(vec![])))
            .is_err()
    );
    assert!(rt.state().world().iter::<RowAnnotations>().next().is_none());
}

#[cfg(any(feature = "microlp", feature = "highs"))]
#[test]
fn a_new_annotation_invalidates_pending_cleanup_and_frontier_apply_but_not_the_solve() {
    use metatorio_runtime::analysis::{AnalysisQuery, Indicator};
    let power = json!({"location":{"kind":"space"},"flow":"Electricity"});
    let doc:AppDocument=serde_json::from_value(json!({"projects":[{"id":1,
        "factories":[{"id":2,"strict_source":true,
            "targets":[{"id":10,"flow":"Electricity","amount":1}],
            "external_inputs":[{"id":11,"flow":"Electricity","penalty":2}],
            "mechanics":[{"id":3,"enabled":false,"mechanic":{"type":"solar"}}]}],
        "universes":[{"id":2,"strict_source":true,
            "targets":[{"id":20,"flow":power,"amount":1}],
            "external_inputs":[{"id":21,"flow":power,"penalty":3}],
            "mechanics":[{"id":3,"enabled":false,"mechanic":{"type":"local","location":{"kind":"space"},"mechanic":{"type":"solar"}}}]}]
    }]})).unwrap();
    for scope in [F, U] {
        let mut r = mounted(doc.clone());
        let key = |r: &Runtime| match scope {
            AnalysisScope::Factory(id) => r
                .factory_calculation(P, id)
                .unwrap()
                .numerical_key()
                .unwrap(),
            AnalysisScope::Universe(id) => r
                .universe_calculation(P, id)
                .unwrap()
                .numerical_key()
                .unwrap(),
        };
        let initial = key(&r);
        let cleanup = r
            .analysis_task(P, scope)
            .unwrap()
            .resolve()
            .unwrap()
            .prepare_cleanup(CleanupAction::RemoveUnused)
            .unwrap();
        let query = AnalysisQuery::Frontier {
            x: Indicator::Cost,
            y: Indicator::Machines,
            budgets: vec![],
            budget: 5,
            tolerance: 1e-6,
        };
        let run = r
            .analysis_task(P, scope)
            .unwrap()
            .resolve()
            .unwrap()
            .analyze_run(false, query, |_, _| {})
            .unwrap();
        let old = r.state().read_snapshot();
        let owner = row(r.state(), scope, 0);
        r.set_row_annotation(&old, owner, Some(note(vec![])))
            .unwrap();
        let saved = r.state().read_snapshot();
        assert_eq!(key(&r), initial);
        let update = r.sync_document(Some(old.revision())).update;
        let DocumentUpdate::Full { document } = update else {
            panic!("expected metadata in full IPC frame")
        };
        assert_eq!(document, saved.export_document());
        assert!(cleanup.apply(&mut r).is_err());
        assert!(run.apply(&mut r, 0).is_err());
        assert!(saved.is_current(r.state()));
        assert!(read(r.state(), owner).is_some());
    }
}

#[cfg(feature = "highs")]
#[test]
fn plan_publication_guards_both_ends_and_retains_only_the_selected_occurrence() {
    let mut rt = mounted(fixture(3));
    let factory = FactoryId(2);
    let universe = UniverseId(2);
    let first = rt.factory_task(P, factory).unwrap().resolve().unwrap();
    let second = rt.universe_task(P, universe).unwrap().resolve().unwrap();
    let pinned = rt.state().read_snapshot();
    let owner = row(rt.state(), F, 1);
    let linked = row(rt.state(), U, 1);
    rt.set_row_annotation(&pinned, owner, Some(note(vec![Some(linked)])))
        .unwrap();
    assert!(first.publish(&mut rt, vec![]).is_err());
    assert!(second.publish(&mut rt, vec![]).is_err());
    let next = rt.factory_task(P, factory).unwrap().resolve().unwrap();
    next.publish(
        &mut rt,
        vec![next.factory_doc.mechanics[1].mechanic.clone()],
    )
    .unwrap();
    assert_eq!(row(rt.state(), F, 0), owner);
    assert_eq!(
        save(rt.state()).projects[0].row_annotations[0]
            .owner
            .occurrence,
        0
    );
    let after = rt.universe_task(P, universe).unwrap().resolve().unwrap();
    after
        .publish(
            &mut rt,
            vec![after.universe_doc.mechanics[0].mechanic.clone()],
        )
        .unwrap();
    assert_eq!(read(rt.state(), owner), Some(note(vec![None])));
    rt.undo().unwrap();
    let restored = row(rt.state(), U, 1);
    assert_ne!(restored, linked);
    assert_eq!(read(rt.state(), owner), Some(note(vec![Some(restored)])));
    rt.redo().unwrap();
    assert_eq!(read(rt.state(), owner), Some(note(vec![None])));
}
