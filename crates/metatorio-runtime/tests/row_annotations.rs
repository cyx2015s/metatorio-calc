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
    AppDocument::from_projects(serde_json::from_value(json!([
        {"id":1,"planning":{"preserve_existing_mechanics":false},"scopes":[
            {"factory":{"id":2,"mechanics":[
                {"id":3,"mechanic":{"type":"generator","temperature":165}},
                {"id":second,"mechanic":{"type":"generator","temperature":500}}
            ]}},
            {"universe":{"id":2,"mechanics":[
                {"id":3,"mechanic":{"type":"rocket-export","location":{"kind":"planet","name":"a"}}},
                {"id":second,"mechanic":{"type":"orbital-drop","location":{"kind":"planet","name":"a"}}}
            ]}}
        ]},
        {"id":8,"scopes":[{"factory":{"id":9,"mechanics":[{"id":10,"mechanic":{"type":"solar"}}]}}]}
    ])).unwrap())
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
    assert!(receipt.changed && s.dirty_projects().contains(&P));
    assert!(matches!(
        receipt.commands.as_slice(),
        [RuntimeCommand::Persist {
            project: P,
            path: None
        }]
    ));
    assert!(!save(&s).origin.is_legacy());
    let unmarked = s.read_snapshot().document_for_save(ProjectId(8)).unwrap();
    assert!(!unmarked.origin.is_legacy());
    assert!(unmarked.projects[0].row_annotations.is_empty());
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
                project: P,
                target: Some(FactoryId(2).into()),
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
    assert!(!save(&s).origin.is_legacy());
    assert!(
        serde_json::to_value(save(&s)).unwrap()["projects"][0]
            .get("row_annotations")
            .is_none()
    );
    // A plan captured after removing the mark would erase the link brought
    // back by undo. Both sides of this history edge must be restamped.
    let revision = s.revision();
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
fn a_decoder_cannot_round_a_saved_ticket_while_editing_another_field() {
    #[derive(Debug, Serialize, Deserialize, PartialEq)]
    struct FloatingReview {
        ticket: f64,
        loss: Option<f64>,
    }
    impl DisplayAnnotation for FloatingReview {
        const KEY: &'static str = Review::KEY;
    }

    let mut source = RuntimeState::new(fixture(4)).unwrap();
    let mut original = note(vec![Some(row(&source, U, 1))]);
    original.value.ticket = (1 << 53) + 1;
    let owner = row(&source, F, 0);
    source
        .set_row_annotation(&source.read_snapshot(), owner, Some(original))
        .unwrap();
    let file = save(&source);
    let mut s = RuntimeState::new(file.clone()).unwrap();
    let owner = row(&s, F, 0);
    let pinned = s.read_snapshot();
    let decoded = pinned.row_annotation::<FloatingReview>(owner);
    let mut change = read(&s, owner).unwrap();
    let ticket = change.value.ticket;
    let result = s.set_row_annotation(
        &pinned,
        owner,
        Some(RowAnnotation {
            value: FloatingReview {
                ticket: ticket as f64,
                loss: Some(0.5),
            },
            links: change.links.clone(),
        }),
    );
    assert!(
        result.is_err(),
        "a change to loss silently replaced ticket {ticket}: {:?}",
        save(&s).projects[0].row_annotations[0].json
    );
    assert!(decoded.is_err(), "{decoded:?}");
    assert!(
        s.set_row_annotation::<FloatingReview>(&pinned, owner, None)
            .is_err()
    );
    assert!(pinned.is_current(&s));
    assert!(s.history_status().workspace.undo.is_none() && s.dirty_projects().is_empty());
    assert_eq!(save(&s), file);

    // The original reader can still edit the record. A representable
    // integer may also be read as a float without changing the stored JSON.
    change.value.ticket = 1 << 53;
    s.set_row_annotation(&pinned, owner, Some(change)).unwrap();
    let exact = s.read_snapshot();
    let value = exact
        .row_annotation::<FloatingReview>(owner)
        .unwrap()
        .unwrap();
    assert_eq!(value.value.ticket, (1u64 << 53) as f64);
    assert!(
        !s.set_row_annotation(&exact, owner, Some(value))
            .unwrap()
            .changed
    );
    s.undo().unwrap();
    assert_eq!(save(&s), file);

    // A raw payload can contain even wider identifiers. The ordinary
    // serde_json::Value reader would itself round this one through f64.
    let mut wide = file;
    wide.projects[0].row_annotations[0].json =
        r#"{"ticket":18446744073709551617,"loss":0.1}"#.into();
    let s = RuntimeState::new(wide.clone()).unwrap();
    assert!(
        s.read_snapshot()
            .row_annotation::<FloatingReview>(row(&s, F, 0))
            .is_err()
    );
    assert_eq!(save(&s), wide);
}

#[test]
fn a_tagged_annotation_cannot_drop_an_unknown_nested_field() {
    #[derive(Serialize, Deserialize, PartialEq)]
    #[serde(tag = "kind")]
    enum Badge {
        Issue { label: String },
    }
    #[derive(Serialize, Deserialize, PartialEq)]
    struct ReviewWithBadge {
        badge: Badge,
    }
    impl DisplayAnnotation for ReviewWithBadge {
        const KEY: &'static str = Review::KEY;
    }
    let mut source = RuntimeState::new(fixture(4)).unwrap();
    let owner = row(&source, U, 0);
    source
        .set_row_annotation(&source.read_snapshot(), owner, Some(note(vec![])))
        .unwrap();
    let mut file = save(&source);
    file.projects[0].row_annotations[0].json =
        r#"{"badge":{"kind":"Issue","label":"待核对","priority":3}}"#.into();
    let mut s = RuntimeState::new(file.clone()).unwrap();
    let owner = row(&s, U, 0);
    let pinned = s.read_snapshot();
    assert!(pinned.row_annotation::<ReviewWithBadge>(owner).is_err());
    assert!(
        s.set_row_annotation::<ReviewWithBadge>(&pinned, owner, None)
            .is_err()
    );
    assert!(pinned.is_current(&s));
    assert_eq!(save(&s), file);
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
    assert!(s.history_status().workspace.undo.is_none() && s.dirty_projects().is_empty());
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
        let project = |action| AppMessage::Project { project: P, action };
        let receipt = s
            .dispatch(project(ProjectAction::CloneScope { target: scope }))
            .unwrap();
        let &[copy] = receipt.created.scopes.as_slice() else {
            panic!("unexpected copy of {scope:?}: {:?}", receipt.created);
        };
        assert_eq!(
            receipt
                .commands
                .iter()
                .filter(|c| matches!(c, RuntimeCommand::Recompute { .. }))
                .collect::<Vec<_>>(),
            [&RuntimeCommand::Recompute {
                project: P,
                target: copy
            }]
        );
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

        // Both kinds now occupy a single ordered list. Moving the source to
        // the end must leave the opposite kind and both copies in order.
        let created = s
            .dispatch(project(ProjectAction::CloneScope { target: other }))
            .unwrap()
            .created;
        let [other_copy] = created.scopes.as_slice() else {
            panic!()
        };
        let order = |s: &RuntimeState| {
            s.read_snapshot()
                .scopes(P)
                .map(|(key, _)| key)
                .collect::<Vec<_>>()
        };
        assert_eq!(order(&s), [F, U, copy, *other_copy]);
        s.dispatch(project(ProjectAction::ReorderScope {
            target: scope,
            position: 3,
        }))
        .unwrap();
        assert_eq!(order(&s), [other, copy, *other_copy, scope]);
        assert_eq!(row(&s, other, 1), external);
        let retained = inspect(&s);
        s.dispatch(project(ProjectAction::RemoveScope { target: scope }))
            .unwrap();
        assert_eq!(order(&s), [other, copy, *other_copy]);
        assert_eq!(row(&s, other, 1), external);
        assert_eq!(read(&s, retained), Some(links(retained, row(&s, copy, 1))));
    }
}

#[test]
fn same_numbered_rows_keep_their_links_across_reorder_edit_and_reopen() {
    let mut s = RuntimeState::new(fixture(4)).unwrap();
    s.set_row_annotation(
        &s.read_snapshot(),
        row(&s, F, 0),
        Some(note(vec![Some(row(&s, U, 0))])),
    )
    .unwrap();
    let before = save(&s);
    s.dispatch(AppMessage::Project {
        project: P,
        action: ProjectAction::ReorderScope {
            target: U,
            position: 0,
        },
    })
    .unwrap();
    s.dispatch(list(
        F,
        MechanicListAction::SetEnabled {
            mechanic: MechanicId(3),
            enabled: false,
        },
    ))
    .unwrap();
    let check = |state: &RuntimeState| {
        let editor = state.read_snapshot().editor_document();
        let [remote, local] = editor.projects[0].scopes.as_slice() else {
            panic!()
        };
        assert_eq!((remote.id, local.id), (U, F));
        assert!(remote.mechanics[0].enabled && !local.mechanics[0].enabled);
        assert_eq!(
            read(state, row(state, F, 0)),
            Some(note(vec![Some(row(state, U, 0))]))
        );
    };
    check(&s);
    s.undo().unwrap();
    s.undo().unwrap();
    assert_eq!(save(&s), before);
    s.redo().unwrap();
    s.redo().unwrap();
    check(&s);

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("mixed.metatorio");
    write_document_file(&save(&s), &path).unwrap();
    let mut fresh = Runtime::new();
    fresh.load_document_file(&path).unwrap();
    check(fresh.state());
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
    // A live World now always has unique sibling keys. Recreate the actual
    // legacy file, including links to *both* occurrences of the old key.
    let project = &mut doc.projects[0];
    project.factories_mut().next().unwrap().mechanics[1].id = MechanicId(3);
    project.universes_mut().next().unwrap().mechanics[1].id = MechanicId(3);
    let annotation = &mut project.row_annotations[0];
    annotation.json = raw.into();
    for r in [&mut annotation.owner, annotation.links[0].as_mut().unwrap()] {
        r.mechanic = MechanicId(3);
        r.occurrence = 1;
    }
    write_document_file(&doc, &path).unwrap();
    let reloaded = ProjectImport::read(&path).unwrap().into_document().unwrap();
    assert!(!reloaded.origin.is_legacy());
    let stored = &reloaded.projects[0].row_annotations[0];
    assert_eq!(stored.owner.occurrence, 1);
    assert_eq!(stored.links[0].unwrap().occurrence, 1);
    assert_eq!(stored.links[1].unwrap().occurrence, 0);

    // Import repairs duplicate rows without confusing the two scope kinds.
    let mut fresh = RuntimeState::default();
    fresh.import_projects(reloaded.clone()).unwrap();
    let project = fresh.read_project(P).unwrap();
    let local = project.factories().next().unwrap().1;
    let remote = project.universes().next().unwrap().1;
    assert_eq!(fresh.import_notices(P)[0].code, "remapped-duplicate-id");
    assert_eq!(read(&fresh, local.row_entity(0).unwrap()), None);
    assert_eq!(
        read(&fresh, local.row_entity(1).unwrap()),
        Some(note(vec![remote.row_entity(1), local.row_entity(0)]))
    );

    // No type registration or annotation reads between opening and saving again.
    let mut other = RuntimeState::new(reloaded).unwrap();
    assert_eq!(other.import_notices(P)[0].code, "remapped-duplicate-id");
    let repaired_owner = other.read_scope(P, F).unwrap().row_id(1).unwrap();
    let repaired_link = other.read_scope(P, U).unwrap().row_id(1).unwrap();
    assert_ne!(repaired_owner, MechanicId(3));
    assert_ne!(repaired_link, MechanicId(3));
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
    assert_eq!(stored.owner.mechanic, repaired_owner);
    assert_eq!(stored.links[0].unwrap().mechanic, repaired_link);
    assert_eq!(stored.links[0].unwrap().occurrence, 0);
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
    assert_eq!(
        json["schema_version"]["requires"],
        json!(["extension-records", "ordered-scopes"])
    );
    assert_eq!(
        ProjectImport::parse(&json.to_string())
            .unwrap()
            .into_document()
            .unwrap(),
        good
    );
    let mut undeclared = json.clone();
    undeclared["schema_version"]["requires"] = json!(["ordered-scopes"]);
    assert!(ProjectImport::parse(&undeclared.to_string()).is_err());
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
            _ => p.scopes.push(p.scopes[0].clone()),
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
    )
    .unwrap();
    rt
}

#[test]
fn a_workspace_replacement_never_authorizes_an_old_ticket_at_the_same_revision() {
    let mut rt = mounted(fixture(4));
    let old = rt.state().read_snapshot();
    let owner = row(rt.state(), F, 0);
    rt.replace_workspace(RuntimeState::new(fixture(4)).unwrap())
        .unwrap();
    assert_eq!(old.revision(), rt.state().revision());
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
        let key = |r: &Runtime| r.calculation(P, scope).unwrap().numerical_key().unwrap();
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
        assert_eq!(document, saved.editor_document());
        assert_eq!(
            document.projects[0].row_annotations,
            saved.export_document().projects[0].row_annotations
        );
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
    let key = rt.state().read_scope(P, F).unwrap().row_id(1).unwrap();
    assert_ne!(key, MechanicId(3));
    rt.set_row_annotation(&pinned, owner, Some(note(vec![Some(linked)])))
        .unwrap();
    assert!(first.publish(&mut rt, vec![]).is_err());
    assert!(second.publish(&mut rt, vec![]).is_err());
    let next = rt.factory_task(P, factory).unwrap().resolve().unwrap();
    next.publish(&mut rt, vec![next.frame().mechanics[1].mechanic.clone()])
        .unwrap();
    assert_eq!(row(rt.state(), F, 0), owner);
    let stored = save(rt.state()).projects[0].row_annotations[0].owner;
    assert_eq!(stored.mechanic, key);
    assert_eq!(stored.occurrence, 0);
    let after = rt.universe_task(P, universe).unwrap().resolve().unwrap();
    after
        .publish(&mut rt, vec![after.frame().mechanics[0].mechanic.clone()])
        .unwrap();
    assert_eq!(read(rt.state(), owner), Some(note(vec![None])));
    rt.undo().unwrap();
    let restored = row(rt.state(), U, 1);
    assert_ne!(restored, linked);
    assert_eq!(read(rt.state(), owner), Some(note(vec![Some(restored)])));
    rt.redo().unwrap();
    assert_eq!(read(rt.state(), owner), Some(note(vec![None])));
}
