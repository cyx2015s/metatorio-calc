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

fn project_input() -> serde_json::Value {
    let generator = json!({"type":"generator","temperature":165});
    json!({
        "id":1,"settings":{"quality_limit":"rare"},
        "scopes":[{"factory":{"id":2,
            "mechanics":[{"id":4,"mechanic":generator},{"id":5,"mechanic":{"type":"solar"}}],
            "targets":[{"id":4,"amount":1.0}],
            "target_expressions":[{"id":7,"constant":4,"terms":[{"id":8,"coefficient":2}]}]}},
        {"universe":{"id":3,"mechanics":[
            {"id":4,"mechanic":{"type":"local","location":{"kind":"space"},"mechanic":generator}},
            {"id":6,"mechanic":{"type":"orbital-drop","location":{"kind":"planet","name":"nauvis"}}}]}}]
    })
}
fn session() -> RuntimeState {
    let project = serde_json::from_value(project_input()).unwrap();
    RuntimeState::new(AppDocument::from_projects(vec![project])).unwrap()
}
fn list(action: MechanicListAction) -> AppMessage {
    AppMessage::edit(P, F, ScopeAction::MechanicList(action))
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
        target: Some(HERE),
        action,
    }
}

#[test]
fn setting_edits_and_row_history_keep_the_other_scope_intact() {
    use settings::fields::AlternativeCount;
    let mut s = session();
    let base = s.read_snapshot();
    let pinned = base.export_document();
    for i in 0..128 {
        let target = [None, Some(HERE), Some(THERE)][i % 3];
        let count = Some(i + 5);
        let change = AppMessage::Settings {
            project: P,
            target,
            action: SettingAction::replace::<AlternativeCount>(count),
        };
        assert!(s.dispatch(change).unwrap().changed);
        assert_eq!(s.setting::<AlternativeCount>(P, target).unwrap(), &count);
    }
    let settings = s.read_snapshot();
    let mut expected = settings.export_document();
    let factory = expected.projects[0].factories_mut().next().unwrap();
    assert_eq!(
        factory.mechanics,
        pinned.projects[0].factories().next().unwrap().mechanics
    );
    factory.mechanics[0].enabled = false;
    assert_eq!(
        expected.projects[0].universes().next().unwrap().mechanics,
        pinned.projects[0].universes().next().unwrap().mechanics
    );
    assert!(s.dispatch(toggle(false)).unwrap().changed);
    assert_eq!(s.read_snapshot().export_document(), expected);

    s.undo().unwrap();
    assert_eq!(
        s.read_snapshot().export_document(),
        settings.export_document()
    );
    while s.history_status().workspace.undo.is_some() {
        assert!(s.undo().unwrap().changed);
        for scope in [HERE, THERE] {
            assert!(s.read_scope(P, scope).unwrap().row(0).enabled);
        }
    }
    while s.history_status().workspace.redo.is_some() {
        assert!(s.redo().unwrap().changed);
    }
    assert_eq!(s.read_snapshot().export_document(), expected);
    assert_eq!(base.export_document(), pinned);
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
    let pinned = state.read_snapshot();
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
        Some(&Changed(state.revision()))
    );
    assert!(pinned.scope(P, HERE).unwrap().row(0).enabled);
    assert_eq!(state.read_scope(P, HERE).unwrap().row_id(1), Some(M));
    let serialized = serde_json::to_string(&state.read_snapshot().export_document()).unwrap();
    state
        .dispatch(list(MechanicListAction::Remove { mechanic: M }))
        .unwrap();
    assert!(!state.world().contains(row));
    assert!(state.world().contains(other_table));
    state.undo().unwrap();
    let restored = state.child_entity(scope, M).unwrap();
    assert_ne!(restored, row);
    assert!(state.production(row).is_none());
    assert_eq!(
        serialized,
        serde_json::to_string(&state.read_snapshot().export_document()).unwrap()
    );
    state.redo().unwrap();
    assert!(!state.world().contains(restored));
    state.undo().unwrap();

    state.close_project(P).unwrap();
    for old in [scope, expression, term, row, restored, other_table] {
        assert!(!state.world().contains(old));
    }
    state.undo().unwrap();
    assert_ne!(state.scope_entity(P, HERE), Some(scope));
    assert_eq!(
        serialized,
        serde_json::to_string(&state.read_snapshot().export_document()).unwrap()
    );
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
    let action = MechanicAction::SetTemperature(TemperatureEdit::Input(Some(500.into())));
    s.dispatch(AppMessage::edit(
        P,
        U,
        ScopeAction::Mechanic {
            mechanic: M,
            action,
        },
    ))
    .unwrap();
    assert_eq!(input(&s, a), Some(165.into()));
    assert_eq!(input(&s, b), Some(500.into()));
    let frame = s.read_snapshot();
    assert_eq!(frame.scope(P, HERE).unwrap().solve_version(), 0);
    assert_eq!(frame.scope(P, THERE).unwrap().mechanic_version(M), Some(1));
    s.undo().unwrap();
    assert_eq!(input(&s, b), Some(165.into()));
    assert_eq!(s.read_scope(P, THERE).unwrap().mechanic_version(M), Some(2));
    assert_eq!(frame.scope(P, THERE).unwrap().mechanic_version(M), Some(1));
    s.redo().unwrap();
    assert_eq!(input(&s, b), Some(500.into()));
    assert_eq!(s.child_entity(there, M), Some(b));
    let independent = s.clone();
    assert_ne!(s.checkpoint(), independent.checkpoint());
    assert_eq!(
        s.read_snapshot().export_document(),
        independent.read_snapshot().export_document()
    );
    assert_eq!(s.history_status(), independent.history_status());
    let other = independent.read_scope(P, THERE).unwrap();
    assert_eq!(
        s.read_scope(P, THERE).unwrap().mechanic_version(M),
        other.mechanic_version(M)
    );
    assert_eq!(
        input(
            &independent,
            independent.child_entity(other.entity(), M).unwrap()
        ),
        Some(500.into())
    );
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
    assert_eq!(before[&(P, HERE, M)], Some(165.into()));
    assert_eq!(before[&(P, THERE, M)], Some(165.into()));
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
        assert_eq!(machine.value(), s.production(e).unwrap().machine.unwrap());
    }
    s.dispatch(list(MechanicListAction::Remove { mechanic: M }))
        .unwrap();
    assert_eq!(
        read(&s),
        std::collections::HashMap::from([((P, THERE, M), Some(165.into()))])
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
    s.dispatch(AppMessage::edit(
        P,
        HERE,
        ScopeAction::LocalizeSettings { fields: vec![key] },
    ))
    .unwrap();
    assert!(
        matches!(s.world().get::<Limit>(a),Some(Setting::Own(v)) if v.as_deref()==Some("rare"))
    );
    assert_eq!(s.read_scope(P, HERE).map(|r| r.solve_version()), Some(0));
    s.dispatch(AppMessage::Settings {
        project: P,
        target: None,
        action: SettingAction::replace::<QualityLimit>(Some("epic".into())),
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
    assert_eq!(s.read_scope(P, HERE).map(|r| r.solve_version()), Some(0));
    assert_eq!(s.read_scope(P, THERE).map(|r| r.solve_version()), Some(2));
    let file = serde_json::to_value(s.read_snapshot().export_document()).unwrap();
    let saved: AppDocument = serde_json::from_value(file.clone()).unwrap();
    let reopened = RuntimeState::new(saved).unwrap();
    assert_eq!(
        serde_json::to_value(reopened.read_snapshot().export_document()).unwrap(),
        file
    );
    let new_project = reopened.project_entity(P).unwrap();
    assert_ne!(p, new_project);
    let new_child = reopened.scope_entity(P, THERE).unwrap();
    assert!(
        matches!(reopened.world().get::<Limit>(new_child),Some(Setting::Inherit(owner)) if *owner==new_project)
    );
    s.dispatch(AppMessage::edit(
        P,
        HERE,
        ScopeAction::InheritSettings { fields: vec![key] },
    ))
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
    let mut input = project_input();
    let factory = &mut input["scopes"][0]["factory"];
    factory["name"] = json!("Smelter");
    factory["settings"] = json!({"planet":"vulcanus","surface":"foundry","debug":true});
    factory["strict_source"] = json!(true);
    factory["budgets"] = json!([{"metric":"machines","max":9}]);
    factory["external_inputs"] = json!([{"id":9,"flow":"Heat","penalty":1.5}]);
    let orbit = json!({"location":{"kind":"space"},"flow":"Electricity"});
    let ground = json!({"location":{"kind":"planet","name":"nauvis"},"flow":"Electricity"});
    let universe = &mut input["scopes"][1]["universe"];
    universe["name"] = json!("Orbital supply");
    universe["strict_sink"] = json!(true);
    universe["budgets"] = json!([{"metric":"power","max":25,"penalty":3}]);
    universe["overrides"] = json!([{"field":"all_accessible","value":true}]);
    universe["targets"] = json!([{"id":4,"flow":orbit,"amount":8}]);
    universe["external_inputs"] = json!([{"id":9,"flow":ground,"penalty":2}]);
    universe["target_expressions"] = json!([{"id":7,"constant":6,"terms":[
        {"id":8,"flow":ground,"coefficient":2},
        {"id":10,"flow":orbit,"coefficient":-1}
    ]}]);

    // Keep the input independent of both world projections. A field omitted
    // by both the full editor publication and its pages must still fail.
    let mut expected = AppDocument::from_projects(vec![serde_json::from_value(input).unwrap()]);
    let mut s = RuntimeState::new(expected.clone()).unwrap();
    assert_eq!(s.read_snapshot().export_document(), expected);
    s.dispatch(toggle(false)).unwrap();
    s.dispatch(local(SettingAction::replace::<
        settings::fields::IgnoreProductivity,
    >(true)))
        .unwrap();
    let edited = expected.projects[0].factories_mut().next().unwrap();
    edited.mechanics[0].enabled = false;
    edited.overrides =
        serde_json::from_value(json!([{"field":"ignore_productivity","value":true}])).unwrap();
    let view = s.read_snapshot();
    assert_eq!(view.export_document(), expected);
    let editor = view.editor_document();
    let expected = &expected.projects[0];
    let project = view.project_rows().next().unwrap();
    assert_eq!(project.id(), P);
    assert_eq!(project.entity(), s.project_entity(P).unwrap());
    assert!(project.scopes().map(|(id, _)| id).eq([HERE, THERE]));
    let f = view.scope(P, HERE).unwrap();
    let factory = expected.factories().next().unwrap();
    let universe = expected.universes().next().unwrap();
    assert_eq!(f.row_entity(0), s.child_entity(f.entity(), M));
    assert_eq!(f.target_id(0), Some(TargetId(4)));
    assert_eq!(f.expression_id(0), Some(TargetExpressionId(7)));
    assert_eq!(f.term_id(0, 0), Some(TargetTermId(8)));
    assert_eq!(f.term_id(0, usize::MAX), None);
    assert_eq!(
        f.local_fields().collect::<Vec<_>>(),
        factory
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
    let [local, across] = editor.projects[0].scopes.as_slice() else {
        panic!()
    };
    assert_eq!((local.id, across.id), (HERE, THERE));
    // A legacy display preference survives export but is not an environment.
    assert_eq!(
        json!(local.settings),
        json!({"planet":"vulcanus","surface":"foundry"})
    );
    assert!(across.settings.is_none());
    assert_eq!(local.mechanics[0].mechanic, across.mechanics[0].mechanic);
    assert_eq!(json!(local.mechanics[0])["mechanic"]["input"], 165);
    assert!(!local.mechanics[0].enabled && across.mechanics[0].enabled);
    assert!(local.mechanics.iter().all(|row| row.location.is_none()));
    assert_eq!(json!(across.mechanics[0].location), orbit["location"]);
    assert_eq!(json!(across.mechanics[1].location), ground["location"]);

    assert_eq!(json!(local.targets), json!(factory.targets));
    assert_eq!(json!(local.external_inputs), json!(factory.external_inputs));
    assert_eq!(
        json!(local.target_expressions),
        json!(factory.target_expressions)
    );
    assert_eq!(
        json!(across.targets),
        json!([{"id":4,"location":orbit["location"],"flow":"Electricity","amount":8.0}])
    );
    assert_eq!(
        json!(across.external_inputs),
        json!([{"id":9,"location":ground["location"],"flow":"Electricity","penalty":2.0}])
    );
    assert_eq!(
        json!(across.target_expressions),
        json!([{"id":7,"constant":6.0,"terms":[
            {"id":8,"location":ground["location"],"flow":"Electricity","coefficient":2.0},
            {"id":10,"location":orbit["location"],"flow":"Electricity","coefficient":-1.0}
        ]}])
    );
    assert_eq!(local.name, factory.name);
    assert_eq!(across.name, universe.name);
    assert!(local.strict_source && !local.strict_sink);
    assert!(across.strict_sink && !across.strict_source);
    assert_eq!(local.budgets, factory.budgets);
    assert_eq!(across.budgets, universe.budgets);
    assert_eq!(local.overrides, factory.overrides);
    assert_eq!(across.overrides, universe.overrides);
    assert_eq!(local.inspection_settings, factory.inspection_settings);
    assert_eq!(across.inspection_settings, universe.inspection_settings);
    assert!(
        local
            .mechanics
            .iter()
            .map(|m| (m.id, m.enabled))
            .eq(factory.mechanics.iter().map(|m| (m.id, m.enabled)))
    );
    assert!(
        across
            .mechanics
            .iter()
            .map(|m| (m.id, m.enabled))
            .eq(universe.mechanics.iter().map(|m| (m.id, m.enabled)))
    );

    for document in [local, across] {
        let scope = view.scope(P, document.id).unwrap();
        let document = json!(document);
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
                json!(scope.editor_page(range.clone())),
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
    let mut d = session().read_snapshot().export_document();
    let p = &mut d.projects[0];
    let first = p.factories_mut().next().unwrap();
    first.overrides = serde_json::from_value(json!([
        {"field":"ignore_productivity","value":false}
    ]))
    .unwrap();
    let mut second = first.clone();
    second.overrides = serde_json::from_value(json!([
        {"field":"ignore_productivity","value":true}
    ]))
    .unwrap();
    // Valid cross-kind and cross-project numbers are not collisions.
    let mut other = p.clone();
    other.universes_mut().next().unwrap().id = UniverseId(F.0);
    p.scopes.push(second.into());
    p.scopes.push(p.scopes[1].clone());
    d.projects.push(other);
    let mut r = Runtime::from_document(d).unwrap();
    let pinned = r.state().read_snapshot();
    let before = pinned.export_document();
    let [a, b] = before.projects.as_slice() else {
        panic!()
    };
    assert_eq!(a.id, P);
    assert_ne!(b.id, P);
    let other = a.factories().nth(1).unwrap().id;
    let remote = a.universes().nth(1).unwrap().id;
    assert_ne!(other, F);
    assert_ne!(remote, U);
    assert!(
        a.scopes
            .iter()
            .map(StoredScope::id)
            .eq([HERE, THERE, other.into(), remote.into()])
    );
    assert!(
        b.scopes
            .iter()
            .map(StoredScope::id)
            .eq([HERE, UniverseId(F.0).into()])
    );
    assert!(
        !*r.state()
            .setting::<settings::fields::IgnoreProductivity>(P, Some(HERE))
            .unwrap()
    );
    assert!(
        *r.state()
            .setting::<settings::fields::IgnoreProductivity>(P, Some(other.into()))
            .unwrap()
    );
    let guard = r.edit_guard(P).unwrap();
    let set = SettingAction::replace::<settings::fields::IgnoreProductivity>(true);
    let changed = r.dispatch(local(set)).unwrap();
    assert!(changed.changed);
    assert_eq!(
        r.state().read_scope(P, HERE).map(|r| r.solve_version()),
        Some(changed.revision)
    );
    assert_eq!(
        r.state()
            .read_scope(P, AnalysisScope::Factory(other))
            .map(|r| r.solve_version()),
        Some(0)
    );
    assert!(r.dispatch_checked(&guard, toggle(false)).is_err());
    r.undo().unwrap();
    assert_eq!(r.state().read_snapshot().export_document(), before);
    assert!(r.dispatch_checked(&guard, toggle(false)).is_err());
    r.redo().unwrap();
    assert_eq!(
        r.state().export_project(P).unwrap(),
        r.state().read_snapshot().export_document().projects[0]
    );
}

#[cfg(feature = "highs")]
#[test]
fn a_bulk_edit_detected_as_one_row_uses_its_exact_position() {
    // The second duplicate receives a distinct key at import. The delta,
    // history and World must all keep that same address after publication.
    let mut doc = session().read_snapshot().export_document();
    let f = doc.projects[0].factories_mut().next().unwrap();
    f.strict_source = true;
    f.mechanics[1].id = M;
    f.mechanics[1].enabled = false;
    let plan: Vec<_> = f.mechanics.iter().map(|e| e.mechanic.clone()).collect();
    let mut rt = Runtime::from_document(doc.clone()).unwrap();
    rt.install_context(
        "game".into(),
        metatorio_data::store::PrototypeStore::load(&json!({})).unwrap(),
    )
    .unwrap();
    rt.set_active_context(Some("game".into()));
    let first = rt
        .state()
        .child_entity(rt.state().scope_entity(P, HERE).unwrap(), M)
        .unwrap();
    let rows = rt.state().read_scope(P, HERE).unwrap();
    let repaired = rows.row_id(1).unwrap();
    assert_ne!(repaired, M);
    assert_eq!(rows.row_id(0), Some(M));
    assert_eq!(
        rt.state().child_entity(rows.entity(), repaired),
        rows.row_entity(1)
    );
    doc.projects[0].factories_mut().next().unwrap().mechanics[1].id = repaired;
    assert_eq!(rt.state().read_snapshot().export_document(), doc);
    let base = rt.state().revision();
    rt.factory_task(P, F)
        .unwrap()
        .resolve()
        .unwrap()
        .publish(&mut rt, plan.clone())
        .unwrap();
    assert!(matches!(
        rt.state().sync_document(Some(base)).update,
        state::DocumentUpdate::Row { project:P, scope:HERE, index: 1, entry, .. }
            if entry.id == repaired && entry.enabled && entry.location.is_none()
                && entry.mechanic.kind == editor::ActivityKind::Local(MechanicKind::Solar)
                && entry == rt.state().read_scope(P,HERE).unwrap().row(1).editor_row()
    ));
    let rows = rt.state().read_scope(P, HERE).unwrap();
    assert_eq!(rows.row(1).local(), Some(plan[1].components()));
    assert!(rows.rows().all(|r| r.enabled));
    assert!(rt.state().world().get::<Changed>(first).is_none());
    rt.undo().unwrap();
    assert_eq!(rt.state().read_snapshot().export_document(), doc);
    rt.redo().unwrap();
    assert_eq!(
        rt.state().read_scope(P, HERE).unwrap().row_id(1),
        Some(repaired)
    );
    assert_eq!(
        rt.state().read_scope(P, HERE).unwrap().row(1).local(),
        Some(plan[1].components())
    );
    assert_eq!(
        rt.state().world().get::<Enabled>(first),
        Some(&Enabled(true))
    );
}

#[test]
fn reordering_repaired_rows_keeps_the_same_address_and_solution() {
    for scope in [HERE, THERE] {
        for duplicate in [false, true] {
            let mut d = session().read_snapshot().export_document();
            if duplicate {
                d.projects[0].factories_mut().next().unwrap().mechanics[1].id = M;
                d.projects[0].universes_mut().next().unwrap().mechanics[1].id = M;
            }
            let mut s = RuntimeState::new(d).unwrap();
            let rows = s.read_scope(P, scope).unwrap();
            let version = rows.solve_version();
            let first = rows.row_entity(0).unwrap();
            let second = rows.row_entity(1).unwrap();
            let key = rows.row_id(1).unwrap();
            assert_ne!(key, M);
            let moved = s
                .dispatch(AppMessage::edit(
                    P,
                    scope,
                    ScopeAction::MechanicList(MechanicListAction::Reorder {
                        mechanic: M,
                        position: 1,
                    }),
                ))
                .unwrap();
            assert!(moved.changed);
            let check = |s: &RuntimeState, i: usize, result: DispatchResult| {
                let rows = s.read_scope(P, scope).unwrap();
                assert_eq!(rows.solve_version(), version);
                assert!(!result.commands.contains(&RuntimeCommand::Recompute {
                    project: P,
                    target: scope
                }));
                assert_eq!(rows.row_entity(i), Some(first));
                assert_eq!(rows.row_entity(1 - i), Some(second));
                assert_eq!(s.child_entity(rows.entity(), M), Some(first));
                assert_eq!(s.child_entity(rows.entity(), key), Some(second));
            };
            check(&s, 1, moved);
            let undo = s.undo().unwrap();
            check(&s, 0, undo);
            let redo = s.redo().unwrap();
            check(&s, 1, redo);
        }
    }
}

#[test]
fn removing_then_restoring_a_repaired_key_invalidates_pending_edits() {
    let mut d = session().read_snapshot().export_document();
    d.projects[0].factories_mut().next().unwrap().mechanics[1].id = M;
    let mut runtime = Runtime::from_document(d).unwrap();
    let rows = runtime.state().read_scope(P, HERE).unwrap();
    let first = rows.row_entity(0).unwrap();
    let second = rows.row_entity(1).unwrap();
    let key = rows.row_id(1).unwrap();
    assert_ne!(key, M);
    let old = runtime.edit_guard(P).unwrap();
    let changed = runtime
        .dispatch(list(MechanicListAction::Remove { mechanic: M }))
        .unwrap();
    assert!(changed.changed);
    let rows = runtime.state().read_scope(P, HERE).unwrap();
    assert_eq!(rows.solve_version(), changed.revision);
    assert_eq!(rows.row_entity(0), Some(second));
    assert_eq!(rows.row_id(0), Some(key));
    assert_eq!(runtime.state().child_entity(rows.entity(), M), None);
    assert!(runtime.dispatch_checked(&old, toggle(false)).is_err());
    let next = runtime.edit_guard(P).unwrap();
    let undo = runtime.undo().unwrap();
    let rows = runtime.state().read_scope(P, HERE).unwrap();
    assert_eq!(rows.solve_version(), undo.revision);
    assert_eq!(rows.row_id(0), Some(M));
    assert_ne!(rows.row_entity(0).unwrap(), first);
    assert_eq!(rows.row_entity(1), Some(second));
    assert!(runtime.dispatch_checked(&old, toggle(false)).is_err());
    assert!(runtime.dispatch_checked(&next, toggle(false)).is_err());
    let restored = runtime.edit_guard(P).unwrap();
    runtime.redo().unwrap();
    assert!(runtime.dispatch_checked(&restored, toggle(false)).is_err());
    let rows = runtime.state().read_scope(P, HERE).unwrap();
    assert_eq!(rows.row_id(0), Some(key));
    assert!(rows.row(0).enabled);
}

#[test]
fn inheriting_a_project_setting_updates_inputs_without_stealing_focus() {
    let mut s = session();
    s.dispatch(AppMessage::Settings {
        project: P,
        target: None,
        action: SettingAction::replace::<QualityLimit>(Some("epic".into())),
    })
    .unwrap();
    for action in [HistoryAction::Undo, HistoryAction::Redo] {
        let r = s
            .dispatch(AppMessage::History {
                project: None,
                action,
            })
            .unwrap();
        let focus = r.history.focus.unwrap();
        assert_eq!((focus.project, focus.target), (P, None));
        for scope in [HERE, THERE] {
            assert_eq!(
                s.read_scope(P, scope).map(|r| r.solve_version()),
                Some(r.revision)
            );
        }
    }
}

#[test]
fn a_source_file_header_never_becomes_editable_history() {
    let mut doc = session().read_snapshot().export_document();
    doc.origin = serde_json::from_str::<AppDocument>(r#"{"projects":[]}"#)
        .unwrap()
        .origin;
    let mut state = RuntimeState::new(doc.clone()).unwrap();
    doc.origin = Default::default();
    assert_eq!(state.read_snapshot().export_document(), doc);
    let changed = state.dispatch(toggle(false)).unwrap();
    let edited = state.read_snapshot().export_document();
    assert!(!edited.origin.is_legacy());
    assert!(!matches!(
        state.sync_document(Some(0)).update,
        DocumentUpdate::Full { .. }
    ));
    state.undo().unwrap();
    assert_eq!(state.read_snapshot().export_document(), doc);
    assert!(!matches!(
        state.sync_document(Some(changed.revision)).update,
        DocumentUpdate::Full { .. }
    ));
    state.redo().unwrap();
    assert_eq!(state.read_snapshot().export_document(), edited);
}

#[test]
fn an_unknown_requirement_cannot_enter_a_world_even_through_decoded_json() {
    let state = session();
    let mut file = serde_json::to_value(state.read_snapshot().export_document()).unwrap();
    file["schema_version"]["requires"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!("no-such-rule"));
    assert!(serde_json::from_value::<AppDocument>(file.clone()).is_err());
    let mut runtime = metatorio_runtime::Runtime::new();
    let before = runtime.state().checkpoint();
    assert!(runtime.import_document_value(file).is_err());
    assert_eq!(runtime.state().checkpoint(), before);
}

#[test]
fn mixed_history_branches_keep_the_world_and_read_model_identical() {
    let mut s = session();
    let mut random = 0xa580_bbe7_9b2e_0133_u64;
    for step in 0..1500 {
        random ^= random << 13;
        random ^= random >> 7;
        random ^= random << 17;
        let rows = s.read_scope(P, HERE).unwrap();
        let row = rows.row((random >> 20) as usize % rows.len());
        let fields = vec![SettingKey::of::<QualityLimit>()];
        let msg = match random % 14 {
            0..=1 => AppMessage::History {
                project: None,
                action: HistoryAction::Undo,
            },
            2 => AppMessage::History {
                project: None,
                action: HistoryAction::Redo,
            },
            3 if rows.len() > 1 => list(MechanicListAction::Remove { mechanic: row.id }),
            4 if rows.len() < 32 => list(MechanicListAction::Clone { mechanic: row.id }),
            5 => list(MechanicListAction::Reorder {
                mechanic: row.id,
                position: (random >> 40) as usize % rows.len(),
            }),
            6 => AppMessage::edit(P, HERE, ScopeAction::LocalizeSettings { fields }),
            7 => AppMessage::edit(P, HERE, ScopeAction::InheritSettings { fields }),
            8 => AppMessage::Settings {
                project: P,
                target: None,
                action: SettingAction::replace::<QualityLimit>(Some(
                    if random & 128 == 0 { "epic" } else { "rare" }.into(),
                )),
            },
            9 => AppMessage::edit(
                P,
                U,
                ScopeAction::MechanicList(MechanicListAction::SetEnabled {
                    mechanic: M,
                    enabled: random & 1024 != 0,
                }),
            ),
            10 => AppMessage::edit(
                P,
                U,
                ScopeAction::Mechanic {
                    mechanic: M,
                    action: MechanicAction::SetTemperature(TemperatureEdit::Input(Some(
                        (200 + (random >> 16) as i32 % 35).into(),
                    ))),
                },
            ),
            _ => list(MechanicListAction::SetEnabled {
                mechanic: row.id,
                enabled: !row.enabled,
            }),
        };
        let pinned = (random & 16 != 0).then(|| {
            let previous = s.read_snapshot();
            let row = previous.scope(P, HERE).unwrap().row(0);
            let saved = (row.id, row.enabled);
            (previous, saved)
        });
        s.dispatch(msg).unwrap();
        let current = s.read_snapshot();
        let exported = current.export_project(P).unwrap();
        let local = current.scope(P, HERE).unwrap();
        let located = current.scope(P, THERE).unwrap();
        let factory = exported.factories().next().unwrap();
        let universe = exported.universes().next().unwrap();
        assert_eq!(factory.mechanics.len(), local.len(), "step {step}");
        for (i, saved) in factory.mechanics.iter().enumerate() {
            let row = local.row(i);
            assert_eq!(
                (row.id, row.enabled, row.local()),
                (saved.id, saved.enabled, Some(saved.mechanic.components())),
                "step {step}"
            );
        }
        assert_eq!(universe.mechanics.len(), located.len());
        for (i, saved) in universe.mechanics.iter().enumerate() {
            assert_eq!(&located.universe_entry(i).unwrap(), saved, "step {step}");
        }
        let restored = RuntimeState::new(current.export_document()).unwrap();
        for target in [HERE, THERE] {
            let resolved = s.resolved_settings(P, Some(target)).unwrap();
            assert_eq!(
                resolved,
                restored.resolved_settings(P, Some(target)).unwrap()
            );
            assert_eq!(
                s.setting::<QualityLimit>(P, Some(target)).unwrap(),
                &resolved.settings.quality_limit
            );
        }
        if let Some((previous, saved)) = pinned {
            let row = previous.scope(P, HERE).unwrap().row(0);
            assert_eq!((row.id, row.enabled), saved, "step {step}");
        }
    }
}

#[test]
fn backtracking_past_a_deletion_keeps_the_new_incarnation_and_its_links() {
    let mut r = Runtime::from_document(session().read_snapshot().export_document()).unwrap();
    r.dispatch(toggle(false)).unwrap();
    r.dispatch(AppMessage::edit(
        P,
        HERE,
        ScopeAction::LocalizeSettings {
            fields: vec![SettingKey::of::<QualityLimit>()],
        },
    ))
    .unwrap();
    let draft = r.edit_guard(P).unwrap();
    let held = r.state().read_snapshot();
    let p = r.state().project_entity(P).unwrap();
    let f = r.state().scope_entity(P, HERE).unwrap();
    let row = r.state().child_entity(f, M).unwrap();
    r.close_project(P).unwrap();
    r.mark_saved(P);
    r.undo().unwrap();
    assert!(r.state().dirty_projects().contains(&P));
    let owner = r.state().project_entity(P).unwrap();
    let scope = r.state().scope_entity(P, HERE).unwrap();
    let renewed = r.state().child_entity(scope, M).unwrap();
    assert_eq!(
        r.state().read_snapshot().export_document(),
        held.export_document()
    );
    for (forward, enabled) in [(false, false), (false, true), (true, false)] {
        if forward {
            r.redo().unwrap();
        } else {
            r.undo().unwrap();
        }
        let w = r.state().world();
        for expired in [p, f, row] {
            assert!(!w.contains(expired));
        }
        assert_eq!(r.state().project_entity(P), Some(owner));
        assert_eq!(r.state().scope_entity(P, HERE), Some(scope));
        assert_eq!(r.state().child_entity(scope, M), Some(renewed));
        assert_eq!(w.get::<ChildOf>(renewed), Some(&ChildOf(scope)));
        assert_eq!(w.get::<Enabled>(renewed), Some(&Enabled(enabled)));
        assert!(
            matches!(w.get::<Setting<QualityLimit>>(scope), Some(Setting::Inherit(parent)) if *parent == owner)
        );
        assert!(r.check_edit(&draft, &toggle(true)).is_err());
        assert_eq!(
            &r.state().export_project(P).unwrap(),
            &r.state().read_snapshot().export_document().projects[0]
        );
    }
    r.redo().unwrap();
    assert_eq!(
        r.state().read_snapshot().export_document(),
        held.export_document()
    );
    assert_eq!(r.state().child_entity(scope, M), Some(renewed));
}
