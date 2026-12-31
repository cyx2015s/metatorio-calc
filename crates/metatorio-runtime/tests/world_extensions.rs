//! A third party needs no serde, IPC type, registration list or built-in
//! message variant to participate in the session's transaction history.
use metatorio_runtime::{
    analysis::AnalysisScope,
    state::{Entity, EntityMap, SessionComponent},
    *,
};
use serde_json::json;

const P: ProjectId = ProjectId(1);
const F: FactoryId = FactoryId(2);
const M: MechanicId = MechanicId(3);

#[derive(Clone, Debug, PartialEq)]
struct Caption(String);
impl SessionComponent for Caption {}

#[derive(Clone, Debug, PartialEq)]
struct Pin(Entity);
impl SessionComponent for Pin {
    fn remap(&self, map: &EntityMap) -> Option<Self> {
        map.get(self.0).map(Self)
    }
}

fn session() -> RuntimeState {
    RuntimeState::new(
        serde_json::from_value(json!({
            "projects":[{"id":1,"factories":[{"id":2,
                "mechanics":[{"id":3,"mechanic":{"type":"solar"}}]}]}]
        }))
        .unwrap(),
    )
    .unwrap()
}

fn change(action: MechanicListAction) -> AppMessage {
    AppMessage::edit(P, F, ScopeAction::MechanicList(action))
}

fn entities(s: &RuntimeState) -> (Entity, Entity, Entity) {
    let p = s.project_entity(P).unwrap();
    let f = s.scope_entity(P, AnalysisScope::Factory(F)).unwrap();
    (p, f, s.child_entity(f, M).unwrap())
}

fn annotate(s: &mut RuntimeState) -> DispatchResult {
    let (p, f, m) = entities(s);
    s.edit_components(&s.read_snapshot(), "添加标注", |edit| {
        edit.set(m, Caption("panel".into()))?;
        edit.set(f, Pin(m))?;
        edit.set(p, Pin(f))?;
        assert_eq!(edit.world().get::<Pin>(f), Some(&Pin(m)));
        Ok(())
    })
    .unwrap()
}

fn verify(s: &RuntimeState) {
    let (p, f, m) = entities(s);
    assert_eq!(s.world().get::<Pin>(p), Some(&Pin(f)));
    assert_eq!(s.world().get::<Pin>(f), Some(&Pin(m)));
    assert_eq!(s.world().get::<Caption>(m), Some(&Caption("panel".into())));
}

#[test]
fn a_tab_follows_its_own_history_even_when_another_project_uses_the_vacated_slot() {
    use HistoryAction::{Redo, Undo};
    let mut s = session();
    annotate(&mut s);
    let (_, factory, deleted) = entities(&s);
    let before = s.export_project(P).unwrap();
    s.dispatch(change(MechanicListAction::SetEnabled {
        mechanic: M,
        enabled: false,
    }))
    .unwrap();
    let disabled = s.export_project(P).unwrap();
    s.dispatch(change(MechanicListAction::Remove { mechanic: M }))
        .unwrap();
    let peer = s
        .dispatch(AppMessage::Application(ApplicationAction::NewProject {
            name: "other".into(),
        }))
        .unwrap()
        .created
        .projects[0];
    let peer_entity = s.project_entity(peer).unwrap();
    let step = |action| AppMessage::History {
        project: Some(P),
        action,
    };
    s.mark_saved(peer);

    let undo = s.dispatch(step(Undo)).unwrap();
    let (_, _, revived) = entities(&s);
    assert_ne!(revived, deleted);
    verify(&s);
    assert_eq!(s.export_project(P).unwrap(), disabled);
    assert_eq!(undo.history.focus.unwrap().project, P);
    assert_eq!(s.dirty_projects(), &[P].into());
    assert!(!s.world().contains(deleted));

    let created = s
        .dispatch(AppMessage::Project {
            project: peer,
            action: ProjectAction::AddFactory {
                name: "peer".into(),
            },
        })
        .unwrap()
        .created;
    let scope = AnalysisScope::Factory(created.single_factory().unwrap());
    let other = s.scope_entity(peer, scope).unwrap();
    let guard = s.project_revision(peer).unwrap();
    let peer_file = s.export_project(peer).unwrap();
    s.mark_saved(peer);
    for (action, document) in [(Undo, &before), (Redo, &disabled)] {
        let revision = s.dispatch(step(action)).unwrap().revision;
        assert_eq!(&s.export_project(P).unwrap(), document);
        verify(&s);
        assert_eq!(entities(&s).2, revived);
        assert_eq!(
            s.read_scope(P, F.into()).unwrap().mechanic_version(M),
            Some(revision)
        );
    }
    s.dispatch(step(Redo)).unwrap();
    assert!(s.child_entity(factory, M).is_none());
    assert!(!s.world().contains(revived));
    assert!(!s.dispatch(step(Redo)).unwrap().changed);
    assert_eq!(s.export_project(peer).unwrap(), peer_file);
    assert_eq!(s.project_revision(peer).unwrap(), guard);
    assert_eq!(s.project_entity(peer), Some(peer_entity));
    assert_eq!(s.scope_entity(peer, scope), Some(other));
    assert!(!s.dirty_projects().contains(&peer));
}

#[test]
fn metadata_is_undoable_without_dirtying_files_or_invalidating_solve() {
    let mut s = session();
    let stale = s.read_snapshot();
    let versions = |view: &state::read::ReadSnapshot| {
        let scope = view.scope(P, AnalysisScope::Factory(F)).unwrap();
        (
            scope.solve_version(),
            scope.planning_version(),
            scope.inputs_version(),
            scope.mechanic_version(M),
        )
    };
    let (_, _, m) = entities(&s);
    let r = annotate(&mut s);
    assert!(r.changed && r.commands.is_empty());
    assert_eq!(r.history.workspace.undo.as_deref(), Some("添加标注"));
    assert_eq!(versions(&s.read_snapshot()), versions(&stale));
    assert!(s.dirty_projects().is_empty());
    assert_eq!(s.read_snapshot().export_document(), stale.export_document());
    assert!(stale.world().get::<Caption>(m).is_none());
    assert!(
        s.edit_components(&stale, "拒绝旧版本", |_| unreachable!())
            .is_err()
    );

    let annotated = s.read_snapshot();
    let rev = annotated.revision();
    assert!(!annotate(&mut s).changed);
    assert_eq!(s.revision(), rev);
    assert!(s.undo().unwrap().commands.is_empty());
    assert!(s.world().get::<Caption>(m).is_none());
    assert!(s.dirty_projects().is_empty());
    assert!(s.redo().unwrap().commands.is_empty());
    assert!(s.dirty_projects().is_empty());
    verify(&s);
    assert!(!annotated.is_current(&s));
    let reader = std::thread::spawn(move || {
        assert_eq!(
            annotated.world().get::<Caption>(m),
            Some(&Caption("panel".into()))
        );
    });
    let removed = s
        .edit_components(&s.read_snapshot(), "清空标注", |edit| {
            edit.remove::<Caption>(m)
        })
        .unwrap();
    assert!(removed.changed && removed.commands.is_empty());
    assert!(s.world().get::<Caption>(m).is_none());
    s.undo().unwrap();
    verify(&s);
    reader.join().unwrap();
}

#[test]
fn session_history_omits_focus_but_document_removals_keep_the_affected_project() {
    let mut s = session();
    annotate(&mut s);
    for step in [HistoryAction::Undo, HistoryAction::Redo] {
        let result = s
            .dispatch(AppMessage::History {
                project: None,
                action: step,
            })
            .unwrap();
        assert!(result.changed);
        assert_eq!(result.history.focus, None);
        assert!(
            serde_json::to_value(result.history)
                .unwrap()
                .get("focus")
                .is_none()
        );
    }

    for message in [
        AppMessage::Project {
            project: P,
            action: ProjectAction::SetName {
                name: "demo".into(),
            },
        },
        AppMessage::Project {
            project: P,
            action: ProjectAction::RemoveScope { target: F.into() },
        },
        AppMessage::Application(ApplicationAction::CloseProject {
            project: P,
            decision: CloseDecision::Discard,
        }),
        AppMessage::Application(ApplicationAction::DeleteProject {
            project: P,
            decision: DeleteDecision::Confirm,
        }),
    ] {
        let mut s = session();
        assert!(s.dispatch(message).unwrap().changed);
        for step in [HistoryAction::Undo, HistoryAction::Redo] {
            let result = s
                .dispatch(AppMessage::History {
                    project: None,
                    action: step,
                })
                .unwrap();
            assert!(result.changed);
            assert_eq!(result.history.focus.unwrap().project, P);
        }
    }
}

#[test]
fn a_successful_batch_with_no_net_change_keeps_the_branch_and_the_original_frame() {
    let mut s = session();
    annotate(&mut s);
    let (_, f, m) = entities(&s);
    s.dispatch(change(MechanicListAction::SetEnabled {
        mechanic: M,
        enabled: false,
    }))
    .unwrap();
    s.undo().unwrap();
    let before = s.read_snapshot();
    let history = s.history_status();
    assert!(history.workspace.redo.is_some());
    let result = s
        .edit_components(&before, "临时标注", |edit| {
            edit.set(f, Caption("tmp".into()))?;
            edit.remove::<Caption>(f)?;
            edit.remove::<Pin>(f)?;
            edit.set(f, Pin(m))?;
            edit.set(m, Caption("new".into()))?;
            assert_eq!(edit.world().get::<Caption>(m).unwrap().0, "new");
            edit.set(m, Caption("panel".into()))
        })
        .unwrap();
    assert!(!result.changed && result.commands.is_empty());
    assert_eq!(result.history, history);
    assert!(before.is_current(&s));
    assert!(std::ptr::eq(
        before.world().get::<Caption>(m).unwrap(),
        s.world().get::<Caption>(m).unwrap(),
    ));
    assert!(s.redo().unwrap().changed);
    assert!(
        !s.world()
            .get::<metatorio_runtime::state::Enabled>(m)
            .unwrap()
            .0
    );
    verify(&s);
}

#[test]
fn a_real_component_change_survives_reversions_on_other_types_and_entities() {
    let mut s = session();
    annotate(&mut s);
    let (_, f, m) = entities(&s);
    let before = s.read_snapshot();
    let result = s
        .edit_components(&before, "工厂标注", |edit| {
            edit.set(f, Caption("factory".into()))?;
            edit.remove::<Pin>(f)?;
            edit.set(f, Pin(m))?;
            edit.remove::<Caption>(m)?;
            edit.set(m, Caption("panel".into()))
        })
        .unwrap();
    assert!(result.changed && result.commands.is_empty());
    assert_eq!(s.revision(), before.revision() + 1);
    assert_eq!(s.world().get::<Caption>(f).unwrap().0, "factory");
    verify(&s);
    s.undo().unwrap();
    assert!(s.world().get::<Caption>(f).is_none());
    verify(&s);
}

#[test]
fn a_failed_batch_drops_real_writes_and_preserves_redo_and_pinned_frames() {
    let mut s = session();
    annotate(&mut s);
    let (_, f, m) = entities(&s);
    let foreign = entities(&session()).2;
    s.dispatch(change(MechanicListAction::SetEnabled {
        mechanic: M,
        enabled: false,
    }))
    .unwrap();
    s.undo().unwrap();
    let before = s.read_snapshot();
    let history = s.history_status();
    let dirty = s.dirty_projects().clone();
    let exported = before.export_document();
    assert!(history.workspace.redo.is_some());
    for cancel in [false, true] {
        let result = s.edit_components(&before, "丢弃修改", |edit| {
            edit.remove::<Pin>(f)?;
            edit.set(m, Caption("new".into()))?;
            assert!(edit.world().get::<Pin>(f).is_none());
            if cancel {
                return Err(RuntimeError::InvalidOperation("取消批量编辑"));
            }
            edit.set(foreign, Caption("wrong".into()))
        });
        assert!(result.is_err());
        assert!(before.is_current(&s));
        assert_eq!(s.history_status(), history);
        assert_eq!(s.dirty_projects(), &dirty);
        assert_eq!(s.read_snapshot().export_document(), exported);
        assert!(std::ptr::eq(
            before.world().get::<Caption>(m).unwrap(),
            s.world().get::<Caption>(m).unwrap(),
        ));
        verify(&s);
    }
    assert!(s.redo().unwrap().changed);
    verify(&s);
}

#[test]
fn restoring_a_deleted_subtree_rebinds_extension_links_in_every_snapshot() {
    let mut s = session();
    annotate(&mut s);
    let pin = s.read_snapshot();
    let mut copy = s.clone();
    assert!(!pin.is_current(&copy));
    assert!(
        copy.edit_components(&pin, "另一工作区", |_| unreachable!())
            .is_err()
    );
    assert_ne!(entities(&s), entities(&copy));
    verify(&copy);
    copy.undo().unwrap();
    assert!(copy.world().get::<Caption>(entities(&copy).2).is_none());
    copy.redo().unwrap();
    verify(&copy);

    for s in [&mut s, &mut copy] {
        let (p, first_f, first_m) = entities(s);
        s.dispatch(AppMessage::Project {
            project: P,
            action: ProjectAction::RemoveScope { target: F.into() },
        })
        .unwrap();
        assert!(!s.world().contains(first_m));
        assert_eq!(s.world().get::<Pin>(p), Some(&Pin(first_f)));
        let mut dead = first_m;
        for _ in 0..4 {
            s.undo().unwrap();
            verify(s);
            let (_, f, m) = entities(s);
            assert_ne!(f, first_f);
            assert_ne!(m, dead);
            assert_ne!(m, first_m);
            assert!(!s.world().contains(dead));
            dead = m;
            s.redo().unwrap();
            assert!(!s.world().contains(m));
        }
        s.undo().unwrap();
        verify(s);
        s.dispatch(change(MechanicListAction::Remove { mechanic: M }))
            .unwrap();
        assert!(s.history_status().workspace.redo.is_none());
        s.undo().unwrap();
        verify(s);
    }
    assert_eq!(pin.world().iter::<Caption>().count(), 1);
}

#[test]
fn decoded_imports_cannot_silently_drop_mixed_quality_preferences() {
    let mut s = session();
    let base = s.read_snapshot();
    for overrides in [
        json!([]),
        json!([{"field":"major_quality","value":"normal"}]),
    ] {
        let mut d: AppDocument = serde_json::from_value(json!({
            "schema_version":{"game":"factorio","requires":["scoped-settings"]}, "projects":[{"id":5,
            "factories":[{"id":6,"overrides":overrides}]}]
        })).unwrap();
        d.projects[0]
            .factories_mut()
            .next()
            .unwrap()
            .settings
            .legacy_major_quality = "rare".into();
        for err in [
            RuntimeState::new(d.clone()).unwrap_err(),
            s.import_projects(d).unwrap_err(),
        ] {
            assert!(err.to_string().contains("settings.major_quality"), "{err}");
        }
        assert!(base.is_current(&s));
        assert_eq!(s.read_snapshot().export_document(), base.export_document());
    }
}

#[test]
fn old_display_flags_and_migrated_preferences_do_not_enter_frozen_environments() {
    let mut s = RuntimeState::new(
        serde_json::from_value(json!({
            "schema_version":2,
            "projects":[{"id":1,"factories":[
                {"id":2,"settings":{"planet":"fulgora","surface":"storm",
                    "debug":true,"major_quality":"rare"}},
                {"id":3,"settings":{"major_quality":"uncommon"}}
            ]}]
        }))
        .unwrap(),
    )
    .unwrap();
    let site = FactoryEnvironment {
        planet: Some("fulgora".into()),
        surface: Some("storm".into()),
    };
    let check = |s: &RuntimeState, key| {
        let scope = AnalysisScope::Factory(key);
        let owner = s.scope_entity(P, scope).unwrap();
        let view = s.read_scope(P, scope).unwrap();
        assert!(s.world().get::<FactorySettings>(owner).is_none());
        assert_eq!(s.world().get::<FactoryEnvironment>(owner), Some(&site));
        assert_eq!(view.factory_environment(), Some(&site));
        assert_eq!(view.factory_frame().unwrap().environment, site);
        let exported = s.export_project(P).unwrap();
        assert_eq!(exported.settings.major_quality, "rare");
        let f = exported.factories().find(|f| f.id == key).unwrap();
        assert!(f.settings.debug);
        let legacy = serde_json::to_value(&f.settings).unwrap();
        assert_eq!(
            legacy,
            json!({"debug":true,"planet":"fulgora","surface":"storm"})
        );
        let other = exported.factories().find(|f| f.id == FactoryId(3)).unwrap();
        assert!(!other.settings.debug);
        assert_eq!(
            serde_json::to_value(&other.overrides).unwrap(),
            json!([{"field":"major_quality","value":"uncommon"}])
        );
    };
    check(&s, F);
    let copy = s
        .dispatch(AppMessage::Project {
            project: P,
            action: ProjectAction::CloneScope { target: F.into() },
        })
        .unwrap()
        .created
        .single_factory()
        .unwrap();
    check(&s, copy);
    s.undo().unwrap();
    check(&s, F);
    s.redo().unwrap();
    check(&s, copy);
    check(&s.clone(), copy);
}

#[test]
fn checkpoints_observe_private_components_and_redo_without_invoking_plugin_code() {
    use std::sync::atomic::{AtomicBool, Ordering};
    static MAY_REMAP: AtomicBool = AtomicBool::new(true);
    #[derive(Clone, PartialEq)]
    struct Note(u8);
    impl SessionComponent for Note {
        fn remap(&self, _: &EntityMap) -> Option<Self> {
            assert!(
                MAY_REMAP.load(Ordering::SeqCst),
                "checking rollback must not invoke a component remapper"
            );
            None
        }
    }
    let mut a = session();
    let mut b = a.clone();
    for (state, n) in [(&mut a, 1), (&mut b, 2)] {
        let p = state.project_entity(P).unwrap();
        state
            .edit_components(&state.read_snapshot(), "note", |batch| {
                batch.set(p, Note(n))
            })
            .unwrap();
    }
    assert_eq!(
        a.read_snapshot().export_document(),
        b.read_snapshot().export_document()
    );
    assert_ne!(a.checkpoint(), b.checkpoint());
    let active = a.checkpoint();
    MAY_REMAP.store(false, Ordering::SeqCst);
    assert_eq!(a.checkpoint(), active);
    MAY_REMAP.store(true, Ordering::SeqCst);
    a.undo().unwrap();
    b.undo().unwrap();
    assert_eq!(
        a.read_snapshot().export_document(),
        b.read_snapshot().export_document()
    );
    assert_ne!(a.checkpoint(), b.checkpoint());
    let base = a.read_snapshot();
    let p = a.project_entity(P).unwrap();
    let undo = a.checkpoint();
    let err = a.edit_components(&base, "aborted", |batch| {
        batch.set(p, Note(9))?;
        Err(RuntimeError::InvalidOperation("rollback".into()))
    });
    assert!(err.is_err());
    assert_eq!(a.checkpoint(), undo);
    let noop = a
        .edit_components(&base, "reverted", |batch| {
            batch.set(p, Note(10))?;
            batch.remove::<Note>(p)
        })
        .unwrap();
    assert!(!noop.changed);
    assert_eq!(a.checkpoint(), undo);
    for (s, n) in [(&mut a, 1), (&mut b, 2)] {
        s.redo().unwrap();
        let p = s.project_entity(P).unwrap();
        assert_eq!(s.world().get::<Note>(p).unwrap().0, n);
    }
    let applied = a.checkpoint();
    let copy = a.clone();
    assert_ne!(
        copy.checkpoint(),
        applied,
        "an independent workspace cannot preserve entity authority"
    );
    assert_eq!(a.checkpoint(), applied);
}

#[test]
fn a_session_extension_does_not_change_the_canonical_export() {
    // A header on its own carries no state. Both an inherited value and
    // a genuine local value must survive a session-only edit and replay.
    for local in [false, true] {
        let mut d = session().read_snapshot().export_document();
        if local {
            d.projects[0].factories_mut().next().unwrap().overrides =
                serde_json::from_value(json!([{"field":"major_quality","value":"rare"}])).unwrap();
        }
        let mut s = RuntimeState::new(d.clone()).unwrap();
        assert_eq!(s.read_snapshot().export_document(), d);
        annotate(&mut s);
        assert_eq!(s.read_snapshot().export_document(), d);
        s.undo().unwrap();
        assert_eq!(s.read_snapshot().export_document(), d);
        s.redo().unwrap();
        assert_eq!(s.read_snapshot().export_document(), d);
        verify(&s);
    }
}

#[test]
fn duplicating_subtrees_rekeys_files_and_remaps_only_internal_pins() {
    let mut s = RuntimeState::new(serde_json::from_value(json!({
        "projects":[{"id":1,"factories":[{"id":2,"name":"Solar",
           "mechanics":[{"id":3,"mechanic":{"type":"solar"}}],
           "targets":[{"id":4,"amount":3.0}],
           "target_expressions":[{"id":5,"constant":1,"terms":[{"id":6,"coefficient":2}]}],
           "external_inputs":[{"id":7,"penalty":3}]
        }],"universes":[{"id":8,"mechanics":[
            {"id":9,"mechanic":{"type":"local","location":{"kind":"space"},"mechanic":{"type":"solar"}}}
        ]}]}]
    })).unwrap()).unwrap();
    let (p, f, m) = entities(&s);
    let term = s
        .child_entity(
            s.child_entity(f, TargetExpressionId(5)).unwrap(),
            TargetTermId(6),
        )
        .unwrap();
    let u = s
        .scope_entity(P, AnalysisScope::Universe(UniverseId(8)))
        .unwrap();
    let located = s.child_entity(u, MechanicId(9)).unwrap();
    annotate(&mut s);
    s.edit_components(&s.read_snapshot(), "关联行", |edit| {
        edit.set(m, Pin(term))?;
        edit.set(term, Pin(p))?;
        edit.set(located, Pin(u))?;
        edit.set(u, Pin(located))?;
        Ok(())
    })
    .unwrap();
    // Keep the frozen solver table alive while cloning the scope.
    let pinned = s.read_snapshot().export_document();
    let receipt = s
        .dispatch(AppMessage::Project {
            project: P,
            action: ProjectAction::CloneScope { target: F.into() },
        })
        .unwrap();
    let cloned = receipt.created.single_factory().unwrap();
    let inspect = |s: &RuntimeState| {
        let view = s.read_scope(P, AnalysisScope::Factory(cloned)).unwrap();
        assert_eq!(view.name(), "Solar copy");
        let expression = view.expression_id(0).unwrap();
        let term_id = view.term_id(0, 0).unwrap();
        assert_eq!(
            [
                cloned.0,
                view.target_id(0).unwrap().0,
                expression.0,
                term_id.0,
                view.external_input_id(0).unwrap().0,
                view.row_id(0).unwrap().0
            ],
            [10, 11, 12, 13, 14, 15]
        );
        let scope = s.scope_entity(P, AnalysisScope::Factory(cloned)).unwrap();
        let new_row = s.child_entity(scope, view.row_id(0).unwrap()).unwrap();
        let new_term = s
            .child_entity(s.child_entity(scope, expression).unwrap(), term_id)
            .unwrap();
        assert_eq!(s.world().get::<Pin>(scope), Some(&Pin(new_row)));
        assert_eq!(s.world().get::<Pin>(new_row), Some(&Pin(new_term)));
        assert_eq!(s.world().get::<Pin>(new_term), Some(&Pin(p)));
        assert_eq!(
            s.world().get::<Caption>(new_row),
            s.world().get::<Caption>(m)
        );
        assert_eq!(s.world().get::<Pin>(m), Some(&Pin(term)));
        verify(s);
        new_row
    };
    let first = inspect(&s);
    s.undo().unwrap();
    assert_eq!(s.read_snapshot().export_document(), pinned);
    s.redo().unwrap();
    assert_ne!(first, inspect(&s));
    let receipt = s
        .dispatch(change(MechanicListAction::Clone { mechanic: M }))
        .unwrap();
    let single = s.child_entity(f, receipt.created.mechanics[0]).unwrap();
    assert_eq!(s.world().get::<Pin>(single), Some(&Pin(term)));
    assert_eq!(
        s.world().get::<Caption>(single),
        s.world().get::<Caption>(m)
    );

    let cloned = s
        .dispatch(AppMessage::Project {
            project: P,
            action: ProjectAction::CloneScope {
                target: UniverseId(8).into(),
            },
        })
        .unwrap()
        .created
        .single_universe()
        .unwrap();
    let scope = s.scope_entity(P, AnalysisScope::Universe(cloned)).unwrap();
    let row = s
        .read_scope(P, AnalysisScope::Universe(cloned))
        .unwrap()
        .row_id(0)
        .unwrap();
    let new_row = s.child_entity(scope, row).unwrap();
    assert_eq!(s.world().get::<Pin>(scope), Some(&Pin(new_row)));
    assert_eq!(s.world().get::<Pin>(new_row), Some(&Pin(scope)));
    let second = s
        .dispatch(AppMessage::edit(
            P,
            cloned,
            ScopeAction::MechanicList(MechanicListAction::Clone { mechanic: row }),
        ))
        .unwrap()
        .created
        .mechanics[0];
    assert_eq!(
        s.world().get::<Pin>(s.child_entity(scope, second).unwrap()),
        Some(&Pin(scope))
    );
}

#[test]
fn a_replayed_component_uses_the_authored_snapshot_even_after_two_independent_clones() {
    // A pure mapper need not obey composition: this value records which
    // snapshot's handle was mapped directly to this owner for a displayed note.
    #[derive(Clone, Debug, PartialEq)]
    struct Origin {
        target: Entity,
        previous: Option<Entity>,
    }
    impl SessionComponent for Origin {
        fn remap(&self, map: &EntityMap) -> Option<Self> {
            map.get(self.target).map(|target| Self {
                target,
                previous: Some(self.target),
            })
        }
    }
    let mut base = session();
    let (p, _, m) = entities(&base);
    base.edit_components(&base.read_snapshot(), "实体来源", |edit| {
        edit.set(
            p,
            Origin {
                target: m,
                previous: None,
            },
        )
    })
    .unwrap();
    for enabled in [false, true, false] {
        base.dispatch(change(MechanicListAction::SetEnabled {
            mechanic: M,
            enabled,
        }))
        .unwrap();
    }
    let first = base.clone();
    let mut second = first.clone();
    let (p2, _, m2) = entities(&second);
    let from_first = Origin {
        target: m2,
        previous: Some(entities(&first).2),
    };
    assert_eq!(second.world().get::<Origin>(p2), Some(&from_first));
    let pinned = second.read_snapshot();
    for redo in [false, false, true, true] {
        if redo {
            second.redo().unwrap();
        } else {
            second.undo().unwrap();
        }
        assert_eq!(entities(&second).2, m2);
        assert_eq!(
            second.world().get::<Origin>(p2),
            Some(&Origin {
                target: m2,
                previous: Some(m)
            })
        );
        assert_eq!(pinned.world().get::<Origin>(p2), Some(&from_first));
    }
}

#[path = "world_extensions/draft.rs"]
mod draft;
#[cfg(feature = "highs")]
#[path = "world_extensions/plans.rs"]
mod plans;
