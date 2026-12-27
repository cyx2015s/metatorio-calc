//! Exercise the actual session, not a separately populated test world.
use metatorio_runtime::{
    analysis::AnalysisScope,
    settings::{Setting, fields::QualityLimit},
    state::{Changed, ChildOf, Enabled},
    *,
};
use serde_json::json;

const P: ProjectId = ProjectId(1);
const F: FactoryId = FactoryId(2);
const U: UniverseId = UniverseId(3);
const M: MechanicId = MechanicId(4);
const HERE: AnalysisScope = AnalysisScope::Factory(F);
const THERE: AnalysisScope = AnalysisScope::Universe(U);

fn session() -> RuntimeState {
    let generator = json!({"type":"generator","temperature":165});
    RuntimeState::new(serde_json::from_value(json!({
        "projects":[{"id":1,"settings":{"quality_limit":"rare"},
         "factories":[{"id":2,
            "mechanics":[{"id":4,"mechanic":generator},{"id":5,"mechanic":{"type":"solar"}}],
            "targets":[{"id":4,"amount":1.0}],
            "target_expressions":[{"id":7,"constant":4,"terms":[{"id":8,"coefficient":2}]}]}],
         "universes":[{"id":3,"mechanics":[
             {"id":4,"mechanic":{"type":"local","location":{"kind":"space"},"mechanic":generator}},
             {"id":6,"mechanic":{"type":"orbital-drop","location":{"kind":"planet","name":"nauvis"}}}]}]
        }]
    })).unwrap())
    .unwrap()
}
fn list(action: MechanicListAction) -> AppMessage {
    AppMessage::Factory {
        project: P,
        factory: F,
        action: FactoryAction::MechanicList(action),
    }
}
fn toggle(enabled: bool) -> AppMessage {
    list(MechanicListAction::SetEnabled {
        mechanic: M,
        enabled,
    })
}
fn local(action: SettingAction) -> AppMessage {
    AppMessage::Settings {
        project: P,
        target: HERE,
        action,
    }
}

#[test]
fn setting_checkpoints_share_tables_but_a_real_edit_detaches_only_the_changed_scope() {
    let mut s = session();
    let pinned = s.document_snapshot();
    let tables = |d: &AppDocument| {
        (
            d.projects[0].factories[0].mechanics.as_ptr(),
            d.projects[0].universes[0].mechanics.as_ptr(),
        )
    };
    let original = tables(&pinned);
    let action = |n| ProjectAction::Planning(PlanningAction::SetAlternativeCount { count: n });
    for i in 0..128 {
        let n = i + 5;
        let change = match i % 3 {
            0 => AppMessage::Project {
                project: P,
                action: action(n),
            },
            1 => local(SettingAction::Set(Box::new(action(n)))),
            _ => AppMessage::Settings {
                project: P,
                target: THERE,
                action: SettingAction::Set(Box::new(action(n))),
            },
        };
        assert!(s.dispatch(change).unwrap().changed);
        assert_eq!(tables(s.document()), original);
    }
    let settings = s.document_snapshot();
    assert!(s.dispatch(toggle(false)).unwrap().changed);
    let edited = s.document_snapshot();
    assert_ne!(tables(&edited).0, original.0);
    assert_eq!(tables(&edited).1, original.1);
    assert!(settings.projects[0].factories[0].mechanics[0].enabled);
    assert!(!edited.projects[0].factories[0].mechanics[0].enabled);
    s.undo().unwrap();
    assert_eq!(s.document(), settings.as_ref());
    for _ in 0..126 {
        assert!(s.undo().unwrap().changed);
        assert_eq!(tables(s.document()), original);
    }
    assert!(!s.history_status().can_undo);
    for _ in 0..127 {
        assert!(s.redo().unwrap().changed);
    }
    assert_eq!(s.document(), edited.as_ref());
    assert_eq!(
        serde_json::from_str::<AppDocument>(&serde_json::to_string(s.document()).unwrap()).unwrap(),
        *edited
    );
    assert_eq!(session().document(), pinned.as_ref());
}

#[test]
fn handles_follow_stable_keys_but_do_not_resurrect() {
    let mut state = session();
    let scope = state.scope_entity(P, HERE).unwrap();
    let row = state.child_entity(scope, M).unwrap();
    let other_table = state.child_entity(scope, TargetId(M.0)).unwrap();
    let expression = state.child_entity(scope, TargetExpressionId(7)).unwrap();
    let term = state.child_entity(expression, TargetTermId(8)).unwrap();
    assert_ne!(row, other_table);
    assert_eq!(state.world().get::<ChildOf>(row), Some(&ChildOf(scope)));
    assert_eq!(
        state.world().get::<ChildOf>(term),
        Some(&ChildOf(expression))
    );
    let pinned = state.document_snapshot();
    state
        .dispatch(list(MechanicListAction::Reorder {
            mechanic: M,
            position: 1,
        }))
        .unwrap();
    assert_eq!(state.child_entity(scope, M), Some(row));
    assert!(state.world().get::<Changed>(row).is_none());
    state.dispatch(toggle(false)).unwrap();
    assert_eq!(state.world().get::<Enabled>(row), Some(&Enabled(false)));
    assert_eq!(
        state.world().get::<Changed>(row),
        Some(&Changed(state.revision))
    );
    assert!(pinned.projects[0].factories[0].mechanics[0].enabled);
    assert_eq!(state.factory(P, F).unwrap().mechanics[1].id, M);
    let serialized = serde_json::to_string(state.document()).unwrap();
    state
        .dispatch(list(MechanicListAction::Remove { mechanic: M }))
        .unwrap();
    assert!(!state.world().contains(row));
    assert!(state.world().contains(other_table));
    state.undo().unwrap();
    let restored = state.child_entity(scope, M).unwrap();
    assert_ne!(restored, row);
    assert!(state.production(row).is_none());
    assert_eq!(serialized, serde_json::to_string(state.document()).unwrap());
    state.redo().unwrap();
    assert!(!state.world().contains(restored));
    state.undo().unwrap();

    state.close_project(P).unwrap();
    for old in [scope, expression, term, row, restored, other_table] {
        assert!(!state.world().contains(old));
    }
    state.undo().unwrap();
    assert_ne!(state.scope_entity(P, HERE), Some(scope));
    assert_eq!(serialized, serde_json::to_string(state.document()).unwrap());
}

#[test]
fn local_and_located_roles_are_queryable_and_history_tracks_the_real_components() {
    let mut s = session();
    let here = s.scope_entity(P, HERE).unwrap();
    let there = s.scope_entity(P, THERE).unwrap();
    let a = s.child_entity(here, M).unwrap();
    let b = s.child_entity(there, M).unwrap();
    let drop = s.child_entity(there, MechanicId(6)).unwrap();
    assert_ne!(a, b);
    assert!(s.production(drop).is_none());
    let input = |s: &RuntimeState, e| s.production(e).unwrap().input.copied().unwrap();
    let action = MechanicAction::SetTemperature(TemperatureEdit::Input(Some(500)));
    s.dispatch(AppMessage::Universe {
        project: P,
        universe: U,
        action: UniverseAction::Mechanic {
            mechanic: M,
            action,
        },
    })
    .unwrap();
    assert_eq!(input(&s, a), Some(165));
    assert_eq!(input(&s, b), Some(500));
    let frame = s.generations();
    assert_eq!(frame.solve(P, HERE), Some(0));
    assert_eq!(frame.mechanic(P, THERE, M), Some(1));
    s.undo().unwrap();
    assert_eq!(input(&s, b), Some(165));
    assert_eq!(s.generations().mechanic(P, THERE, M), Some(2));
    assert_eq!(frame.mechanic(P, THERE, M), Some(1));
    s.redo().unwrap();
    assert_eq!(input(&s, b), Some(500));
    assert_eq!(s.child_entity(there, M), Some(b));
    let independent = s.clone();
    assert_eq!(s, independent);
    assert!(independent.production(b).is_none());
    assert!(!independent.world().contains(there));
}

#[test]
fn sparse_roles_keep_scope_and_borrow_the_live_values() {
    use metatorio_runtime::state::mechanism::{self, InputTemperature, Machine};
    let mut s = session();
    let read = |state: &RuntimeState| {
        mechanism::rows::<InputTemperature>(state.world())
            .map(|(project, scope, id, value)| ((project, scope, id), *value.value()))
            .collect::<std::collections::HashMap<_, _>>()
    };
    // The solar panel and the orbital drop have no inlet column. The two
    // generators share an ID but their owners differ.
    s.dispatch(toggle(false)).unwrap();
    let before = read(&s);
    assert_eq!(before.len(), 2);
    assert_eq!(before[&(P, HERE, M)], Some(165));
    assert_eq!(before[&(P, THERE, M)], Some(165));
    assert_eq!(mechanism::rows::<Enabled>(s.world()).count(), 4);
    {
        let world = s.world();
        let enabled = world.reader::<Enabled>();
        let inlet = world.reader::<InputTemperature>();
        let mut active = world
            .iter::<Machine>()
            .filter(|(e, _)| enabled(*e).unwrap().0 && inlet(*e).is_some());
        let (e, machine) = active.next().unwrap();
        assert!(active.next().is_none());
        assert_eq!(
            s.child_entity(s.scope_entity(P, THERE).unwrap(), M),
            Some(e)
        );
        assert!(std::ptr::eq(
            machine.value(),
            s.production(e).unwrap().machine.unwrap()
        ));
    }
    s.dispatch(list(MechanicListAction::Remove { mechanic: M }))
        .unwrap();
    assert_eq!(
        read(&s),
        std::collections::HashMap::from([((P, THERE, M), Some(165))])
    );
    s.undo().unwrap();
    assert_eq!(read(&s), before);
}

#[test]
fn owner_switches_and_copies_rebind_even_with_equal_payloads() {
    let mut s = session();
    let p = s.project_entity(P).unwrap();
    let a = s.scope_entity(P, HERE).unwrap();
    let b = s.scope_entity(P, THERE).unwrap();
    type Limit = Setting<QualityLimit>;
    assert!(matches!(s.world().get::<Limit>(a),Some(Setting::Inherit(parent)) if *parent==p));
    let key = SettingKey::of::<QualityLimit>();
    s.dispatch(local(SettingAction::Localize { fields: vec![key] }))
        .unwrap();
    assert!(matches!(s.world().get::<Limit>(a),Some(Setting::Own(Some(q))) if q=="rare"));
    assert_eq!(s.generations().solve(P, HERE), Some(0));
    s.dispatch(AppMessage::Project {
        project: P,
        action: ProjectAction::SetQualityLimit {
            quality: Some("epic".into()),
        },
    })
    .unwrap();
    assert_eq!(
        Limit::resolve(s.world(), a).unwrap().as_deref(),
        Some("rare")
    );
    assert_eq!(
        Limit::resolve(s.world(), b).unwrap().as_deref(),
        Some("epic")
    );
    assert_eq!(s.generations().solve(P, HERE), Some(0));
    assert_eq!(s.generations().solve(P, THERE), Some(2));
    let file = serde_json::to_value(s.document()).unwrap();
    let saved: AppDocument = serde_json::from_value(file.clone()).unwrap();
    let reopened = RuntimeState::new(saved).unwrap();
    assert_eq!(serde_json::to_value(reopened.document()).unwrap(), file);
    let new_project = reopened.project_entity(P).unwrap();
    assert_ne!(p, new_project);
    let new_child = reopened.scope_entity(P, THERE).unwrap();
    assert!(
        matches!(reopened.world().get::<Limit>(new_child),Some(Setting::Inherit(owner)) if *owner==new_project)
    );
    s.dispatch(local(SettingAction::Inherit { fields: vec![key] }))
        .unwrap();
    assert_eq!(
        Limit::resolve(s.world(), a).unwrap().as_deref(),
        Some("epic")
    );
    s.undo().unwrap();
    assert_eq!(
        Limit::resolve(s.world(), a).unwrap().as_deref(),
        Some("rare")
    );
    s.redo().unwrap();
    assert_eq!(
        Limit::resolve(s.world(), a).unwrap().as_deref(),
        Some("epic")
    );
}

#[test]
fn ordered_world_windows_match_slicing_the_boundary_value() {
    let mut s = session();
    s.dispatch(toggle(false)).unwrap();
    s.dispatch(local(SettingAction::Set(Box::new(
        ProjectAction::SetIgnoreProductivity { ignore: true },
    ))))
    .unwrap();
    let view = s.read_snapshot();
    let expected = view.export_project(P).unwrap();
    let project = view.project_rows().next().unwrap();
    assert_eq!(project.id(), P);
    assert_eq!(project.entity(), s.project_entity(P).unwrap());
    assert_eq!(project.factories().len(), 1);
    assert_eq!(project.universes().len(), 1);
    let f = project.factories().next().unwrap().1;
    assert_eq!(f.row_entity(0), s.child_entity(f.entity(), M));
    assert_eq!(f.target_id(0), Some(TargetId(4)));
    assert_eq!(f.expression_id(0), Some(TargetExpressionId(7)));
    assert_eq!(f.term_id(0, 0), Some(TargetTermId(8)));
    assert_eq!(f.term_id(0, usize::MAX), None);
    assert_eq!(
        f.local_fields().collect::<Vec<_>>(),
        expected.factories[0]
            .overrides
            .iter()
            .map(|x| x.key())
            .collect::<Vec<_>>()
    );
    assert_eq!(
        project.setting::<QualityLimit>().unwrap().as_deref(),
        Some("rare")
    );
    assert_eq!(
        f.setting::<QualityLimit>().unwrap(),
        project.setting::<QualityLimit>().unwrap()
    );
    s.dispatch(toggle(true)).unwrap();
    for (scope, document) in [
        (f, json!(expected.factories[0])),
        (
            project.universes().next().unwrap().1,
            json!(expected.universes[0]),
        ),
    ] {
        for range in [
            0..0,
            0..1,
            1..2,
            0..usize::MAX,
            1..usize::MAX,
            usize::MAX..usize::MAX,
        ] {
            let mut reference = document.clone();
            for k in [
                "targets",
                "target_expressions",
                "external_inputs",
                "mechanics",
            ] {
                let rows = reference[k].as_array_mut().unwrap();
                rows.drain(..range.start.min(rows.len()));
                rows.truncate(range.len());
            }
            assert_eq!(
                json!(scope.document_page(range.clone())),
                reference,
                "{range:?}"
            );
        }
    }
    assert!(!f.row(0).enabled);
    assert!(s.read_scope(P, HERE).unwrap().row(0).enabled);
}

#[test]
fn duplicated_scope_ids_in_a_dto_keep_all_owners_and_guard_the_first() {
    let mut d = session().document().clone();
    let p = &mut d.projects[0];
    let first = &mut p.factories[0];
    first.overrides = serde_json::from_value(json!([
        {"field":"ignore_productivity","value":false}
    ]))
    .unwrap();
    let mut second = first.clone();
    second.overrides = serde_json::from_value(json!([
        {"field":"ignore_productivity","value":true}
    ]))
    .unwrap();
    p.factories.push(second);
    p.universes.push(p.universes[0].clone());
    // Valid cross-kind and cross-project numbers are not collisions.
    let mut other = p.clone();
    other.factories.truncate(1);
    other.universes.truncate(1);
    other.universes[0].id = UniverseId(F.0);
    d.projects.push(other);
    let mut r = Runtime::from_document(d).unwrap();
    let before = r.state.document_snapshot();
    let [a, b] = before.projects.as_slice() else {
        panic!()
    };
    assert_eq!((a.id, a.factories[0].id, a.universes[0].id), (P, F, U));
    assert_eq!((b.factories[0].id, b.universes[0].id.0), (F, F.0));
    let other = a.factories[1].id;
    let mut fresh = [b.id.0, other.0, a.universes[1].id.0];
    fresh.sort_unstable();
    assert!(fresh[0] > 8 && fresh[0] < fresh[1] && fresh[1] < fresh[2]);
    let guard = r.edit_guard(P).unwrap();
    let set = SettingAction::Set(Box::new(ProjectAction::SetIgnoreProductivity {
        ignore: true,
    }));
    let changed = r.dispatch(local(set)).unwrap();
    assert!(changed.changed);
    assert_eq!(r.state.generations().solve(P, HERE), Some(changed.revision));
    assert_eq!(
        r.state
            .generations()
            .solve(P, AnalysisScope::Factory(other)),
        Some(0)
    );
    assert!(r.dispatch_checked(&guard, toggle(false)).is_err());
    r.state.undo().unwrap();
    assert_eq!(r.state.document(), &*before);
    assert!(r.dispatch_checked(&guard, toggle(false)).is_err());
    r.state.redo().unwrap();
    assert_eq!(
        r.state.export_project(P).unwrap(),
        r.state.document().projects[0]
    );
}

#[cfg(feature = "highs")]
#[test]
fn a_bulk_edit_detected_as_one_row_uses_its_exact_position() {
    // Public Rust constructors can contain duplicate sibling keys. The
    // ordinary key lookup selects the first one. A bulk diff has a position.
    let mut doc = session().document().clone();
    let f = &mut doc.projects[0].factories[0];
    f.strict_source = true;
    f.mechanics[1].id = M;
    f.mechanics[1].enabled = false;
    let plan: Vec<_> = f.mechanics.iter().map(|e| e.mechanic.clone()).collect();
    let mut state = RuntimeState::new(doc.clone()).unwrap();
    let first = state
        .child_entity(state.scope_entity(P, HERE).unwrap(), M)
        .unwrap();
    let base = state.revision;
    state.apply_auto_plan(P, F, plan.clone()).unwrap();
    assert!(matches!(
        state.sync_document(Some(base)).update,
        state::DocumentUpdate::FactoryRow { index: 1, entry, .. } if entry.enabled && entry.mechanic == plan[1]
    ));
    let rows = &state.factory(P, F).unwrap().mechanics;
    assert_eq!(rows[1].mechanic, plan[1]);
    assert!(rows.iter().all(|r| r.enabled));
    assert!(state.world().get::<Changed>(first).is_none());
    state.undo().unwrap();
    assert_eq!(state.document(), &doc);
    state.redo().unwrap();
    assert_eq!(state.factory(P, F).unwrap().mechanics[1].mechanic, plan[1]);
    assert_eq!(state.world().get::<Enabled>(first), Some(&Enabled(true)));
}

#[test]
fn reordering_a_mechanic_only_notifies_the_solver_when_the_file_key_rebinds() {
    for scope in [HERE, THERE] {
        for duplicate in [false, true] {
            let mut d = session().read_snapshot().export_document();
            if duplicate {
                d.projects[0].factories[0].mechanics[1].id = M;
                d.projects[0].universes[0].mechanics[1].id = M;
            }
            let mut s = RuntimeState::new(d).unwrap();
            let before = s.read_scope(P, scope).unwrap().solve_version();
            let (action, command) = match scope {
                AnalysisScope::Factory(factory) => (
                    list(MechanicListAction::Reorder {
                        mechanic: M,
                        position: 1,
                    }),
                    RuntimeCommand::Recompute {
                        project: P,
                        factory,
                    },
                ),
                AnalysisScope::Universe(universe) => (
                    AppMessage::Universe {
                        project: P,
                        universe,
                        action: UniverseAction::ReorderMechanic {
                            mechanic: M,
                            position: 1,
                        },
                    },
                    RuntimeCommand::RecomputeUniverse {
                        project: P,
                        universe,
                    },
                ),
            };
            let moved = s.dispatch(action).unwrap();
            assert!(moved.changed);
            assert_eq!(
                s.read_scope(P, scope).unwrap().solve_version(),
                if duplicate { moved.revision } else { before }
            );
            assert_eq!(moved.commands.contains(&command), duplicate, "{scope:?}");
        }
    }
}

#[test]
fn rebinding_a_legacy_duplicate_key_cannot_retarget_a_pending_edit() {
    for action in [
        MechanicListAction::Reorder {
            mechanic: M,
            position: 1,
        },
        MechanicListAction::Remove { mechanic: M },
    ] {
        let mut d = session().document().clone();
        d.projects[0].factories[0].mechanics[1].id = M;
        let mut runtime = Runtime::from_document(d).unwrap();
        let old = runtime.edit_guard(P).unwrap();
        let changed = runtime.dispatch(list(action)).unwrap();
        assert!(changed.changed);
        assert_eq!(
            runtime.state.generations().solve(P, HERE),
            Some(changed.revision)
        );
        assert!(runtime.dispatch_checked(&old, toggle(false)).is_err());
        let next = runtime.edit_guard(P).unwrap();
        let undo = runtime.state.undo().unwrap();
        assert_eq!(
            runtime.state.generations().solve(P, HERE),
            Some(undo.revision)
        );
        assert!(runtime.dispatch_checked(&next, toggle(false)).is_err());
        let restored = runtime.edit_guard(P).unwrap();
        runtime.state.redo().unwrap();
        assert!(runtime.dispatch_checked(&restored, toggle(false)).is_err());
    }
}

#[test]
fn inheriting_a_project_setting_updates_inputs_without_stealing_focus() {
    let mut s = session();
    s.dispatch(AppMessage::Project {
        project: P,
        action: ProjectAction::SetQualityLimit {
            quality: Some("epic".into()),
        },
    })
    .unwrap();
    for action in [HistoryAction::Undo, HistoryAction::Redo] {
        let r = s.dispatch(AppMessage::History(action)).unwrap();
        let focus = r.history.focus.unwrap();
        assert_eq!(
            (focus.project, focus.factory, focus.universe),
            (Some(P), None, None)
        );
        for scope in [HERE, THERE] {
            assert_eq!(s.generations().solve(P, scope), Some(r.revision));
        }
    }
}

#[test]
fn first_row_edit_normalizes_an_overspecified_schema_once() {
    let mut doc = session().document().clone();
    doc.schema_version = 3;
    let mut state = RuntimeState::new(doc.clone()).unwrap();
    state.dispatch(toggle(false)).unwrap();
    assert_eq!(state.document().schema_version, 2);
    state.undo().unwrap();
    assert_eq!(state.document(), &doc);
    state.redo().unwrap();
    assert_eq!(state.document().schema_version, 2);
}

#[test]
fn mixed_history_branches_keep_the_world_and_read_model_identical() {
    let mut s = session();
    let mut random = 0xa580_bbe7_9b2e_0133_u64;
    for step in 0..1500 {
        random ^= random << 13;
        random ^= random >> 7;
        random ^= random << 17;
        let rows = &s.factory(P, F).unwrap().mechanics;
        let row = &rows[(random >> 20) as usize % rows.len()];
        let fields = vec![SettingKey::of::<QualityLimit>()];
        let msg = match random % 14 {
            0..=1 => AppMessage::History(HistoryAction::Undo),
            2 => AppMessage::History(HistoryAction::Redo),
            3 if rows.len() > 1 => list(MechanicListAction::Remove { mechanic: row.id }),
            4 if rows.len() < 32 => list(MechanicListAction::Clone { mechanic: row.id }),
            5 => list(MechanicListAction::Reorder {
                mechanic: row.id,
                position: (random >> 40) as usize % rows.len(),
            }),
            6 => local(SettingAction::Localize { fields }),
            7 => local(SettingAction::Inherit { fields }),
            8 => AppMessage::Project {
                project: P,
                action: ProjectAction::SetQualityLimit {
                    quality: Some(if random & 128 == 0 { "epic" } else { "rare" }.into()),
                },
            },
            9 => AppMessage::Universe {
                project: P,
                universe: U,
                action: UniverseAction::SetMechanicEnabled {
                    mechanic: M,
                    enabled: random & 1024 != 0,
                },
            },
            10 => AppMessage::Universe {
                project: P,
                universe: U,
                action: UniverseAction::Mechanic {
                    mechanic: M,
                    action: MechanicAction::SetTemperature(TemperatureEdit::Input(Some(
                        200 + (random >> 16) as i32 % 35,
                    ))),
                },
            },
            _ => list(MechanicListAction::SetEnabled {
                mechanic: row.id,
                enabled: !row.enabled,
            }),
        };
        let pinned = (random & 16 != 0).then(|| s.document_snapshot());
        s.dispatch(msg).unwrap();
        assert_eq!(
            &s.export_project(P).unwrap(),
            s.project(P).unwrap(),
            "step {step}"
        );
        for target in [HERE, THERE] {
            let resolved = s.resolved_settings(P, Some(target)).unwrap();
            assert_eq!(
                resolved,
                s.project(P).unwrap().resolved_settings(target).unwrap()
            );
            assert_eq!(
                s.setting::<QualityLimit>(P, Some(target)).unwrap(),
                &resolved.settings.quality_limit
            );
        }
        drop(pinned);
    }
}

#[test]
fn backtracking_past_a_deletion_keeps_the_new_incarnation_and_its_links() {
    let mut r = Runtime::from_document(session().document().clone()).unwrap();
    r.state.dispatch(toggle(false)).unwrap();
    r.state
        .dispatch(local(SettingAction::Localize {
            fields: vec![SettingKey::of::<QualityLimit>()],
        }))
        .unwrap();
    let draft = r.edit_guard(P).unwrap();
    let held = r.state.document_snapshot();
    let p = r.state.project_entity(P).unwrap();
    let f = r.state.scope_entity(P, HERE).unwrap();
    let row = r.state.child_entity(f, M).unwrap();
    r.state.close_project(P).unwrap();
    r.mark_saved(P);
    r.state.undo().unwrap();
    assert!(r.state.dirty_projects.contains(&P));
    let owner = r.state.project_entity(P).unwrap();
    let scope = r.state.scope_entity(P, HERE).unwrap();
    let renewed = r.state.child_entity(scope, M).unwrap();
    assert_eq!(r.state.document(), held.as_ref());
    for (forward, enabled) in [(false, false), (false, true), (true, false)] {
        if forward {
            r.state.redo().unwrap();
        } else {
            r.state.undo().unwrap();
        }
        let w = r.state.world();
        for expired in [p, f, row] {
            assert!(!w.contains(expired));
        }
        assert_eq!(r.state.project_entity(P), Some(owner));
        assert_eq!(r.state.scope_entity(P, HERE), Some(scope));
        assert_eq!(r.state.child_entity(scope, M), Some(renewed));
        assert_eq!(w.get::<ChildOf>(renewed), Some(&ChildOf(scope)));
        assert_eq!(w.get::<Enabled>(renewed), Some(&Enabled(enabled)));
        assert!(
            matches!(w.get::<Setting<QualityLimit>>(scope), Some(Setting::Inherit(parent)) if *parent == owner)
        );
        assert!(r.check_edit(&draft, &toggle(true)).is_err());
        assert_eq!(
            &r.state.export_project(P).unwrap(),
            r.state.project(P).unwrap()
        );
    }
    r.state.redo().unwrap();
    assert_eq!(r.state.document(), held.as_ref());
    assert_eq!(r.state.child_entity(scope, M), Some(renewed));
}
