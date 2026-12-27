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
    AppMessage::Factory {
        project: P,
        factory: F,
        action: FactoryAction::MechanicList(action),
    }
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
fn metadata_is_undoable_without_dirtying_files_or_invalidating_solve() {
    let mut s = session();
    let original = s.document_snapshot();
    let stale = s.read_snapshot();
    let generations = s.generations();
    let (_, _, m) = entities(&s);
    let r = annotate(&mut s);
    assert!(r.changed && r.commands.is_empty());
    assert_eq!(r.history.undo_label.as_deref(), Some("添加标注"));
    assert_eq!(s.generations(), generations);
    assert!(s.dirty_projects.is_empty());
    assert_eq!(s.document(), original.as_ref());
    assert!(stale.world().get::<Caption>(m).is_none());
    assert!(
        s.edit_components(&stale, "拒绝旧版本", |_| unreachable!())
            .is_err()
    );

    let annotated = s.read_snapshot();
    let rev = annotated.revision();
    assert!(!annotate(&mut s).changed);
    assert_eq!(s.revision, rev);
    assert!(s.undo().unwrap().commands.is_empty());
    assert!(s.world().get::<Caption>(m).is_none());
    assert!(s.dirty_projects.is_empty());
    assert!(s.redo().unwrap().commands.is_empty());
    assert!(s.dirty_projects.is_empty());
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
    let dirty = s.dirty_projects.clone();
    let exported = s.document_snapshot();
    assert!(history.can_redo);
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
        assert_eq!(s.dirty_projects, dirty);
        assert!(std::sync::Arc::ptr_eq(&s.document_snapshot(), &exported));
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
            action: ProjectAction::RemoveFactory { factory: F },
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
        assert!(!s.history_status().can_redo);
        s.undo().unwrap();
        verify(s);
    }
    assert_eq!(pin.world().iter::<Caption>().count(), 1);
}

#[test]
fn an_extension_does_not_upgrade_or_downgrade_file_metadata() {
    let mut d = session().document().clone();
    d.schema_version = 3;
    let mut s = RuntimeState::new(d.clone()).unwrap();
    annotate(&mut s);
    assert_eq!(s.document(), &d);
    s.undo().unwrap();
    s.redo().unwrap();
    assert_eq!(s.document(), &d);
    verify(&s);
}
