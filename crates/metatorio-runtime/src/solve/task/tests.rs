use super::*;

use serde_json::json;

const P: ProjectId = ProjectId(1);
const F: FactoryId = FactoryId(2);
const U: FactoryId = FactoryId(3);

fn reject_stale(runtime: &mut Runtime, source: FactorySnapshot) {
    let before = runtime.state().checkpoint();
    assert!(!source.current(runtime));
    assert!(
        source
            .publish(runtime, &[] as &[metatorio_core::PlanColumn])
            .is_err()
    );
    assert_eq!(before, runtime.state().checkpoint());
}

fn catalog() -> PrototypeStore {
    PrototypeStore::load(&json!({
        "quality":{"normal":{"level":0,"next":"rare"},"rare":{"level":1}},
        "item":{"ore":{}}
    }))
    .unwrap()
}

fn runtime() -> Runtime {
    let ore = json!({"Item":IdWithQuality::new("ore","rare")});
    let doc = metatorio_factorio_project::AppDocument::from_projects(
        serde_json::from_value(
            json!([{"id":1,"context_id":"game","settings":{"all_accessible":false},
                "factories":[
                    {"id":2,"strict_source":true},
                    {"id":4,"targets":[{"id":5,"flow":ore,"amount":1.0}]}
                ],
                "universes":[{"id":3,"strict_sink":true,
                    "overrides":[{"field":"quality_limit","value":"normal"}]}]
            }]),
        )
        .unwrap(),
    );
    let mut r = Runtime::from_document(doc).unwrap();
    r.install_context("game".into(), catalog()).unwrap();
    r
}

#[test]
fn captured_scopes_keep_their_own_settings_and_lazy_graph_across_reinstall() {
    let mut r = runtime();
    let first = r.factory_task(P, F).unwrap();
    let second = r.factory_task(P, U).unwrap();
    let settings = r.settings_task(P, None).unwrap();
    let pinned_catalog = first.store().clone();
    let graph = metatorio_core::build_graph(&pinned_catalog);
    assert!(!graph.is_initialized());

    let original = r.state.read_snapshot();
    let store = r.context_arc(P).unwrap();
    let effective = |scope| original.resolved_inputs(P, Some(scope), &store).unwrap();
    r.dispatch(AppMessage::edit(
        P,
        F,
        metatorio_factorio_project::ScopeAction::SetStrictSource { strict: false },
    ))
    .unwrap();
    r.install_context("game".into(), catalog()).unwrap();

    let first = first.resolve().unwrap();
    let second = second.resolve().unwrap();
    let settings = settings.resolve().unwrap();
    assert_eq!(first.frame().id, F);
    assert!(first.frame().strict_source);
    assert_eq!(first.selected, effective(F));
    assert_eq!(second.frame().id, U);
    assert!(second.frame().strict_sink);
    assert_eq!(second.selected, effective(U));
    assert_eq!(
        first.selected.settings.quality_limit.as_deref(),
        Some("rare")
    );
    assert_eq!(
        second.selected.settings.quality_limit.as_deref(),
        Some("normal")
    );
    assert_eq!(settings.selected.settings, first.selected.settings);
    assert_eq!(first.project, P);
    assert_eq!(second.project, P);
    assert_eq!(first.resolved_context_id, "game");
    assert_eq!(second.resolved_context_id, "game");
    assert!(first.graph().shares_index(graph));
    assert!(second.graph().shares_index(graph));
    assert!(settings.graph().shares_index(graph));
    assert!(!graph.is_initialized());
    let _ = first.resolve_accessibility();
    assert!(graph.is_initialized());
    assert!(!r.contexts["game"].graph().is_initialized());
    reject_stale(&mut r, first);
    reject_stale(&mut r, second);
    let new = r.factory_task(P, F).unwrap().resolve().unwrap();
    assert!(!new.frame().strict_source);
    assert!(!new.graph().shares_index(graph));
}

#[test]
fn replacing_an_identical_workspace_changes_only_the_document_lifetime() {
    let mut r = runtime();
    r.set_active_context(Some("game".into()));
    let mut doc = r.state().read_snapshot().export_document();
    doc.projects[0].context_id = None;
    r.replace_workspace(RuntimeState::new(doc).unwrap())
        .unwrap();
    let original = r.factory_task(P, F).unwrap().resolve().unwrap();
    let first = r.factory_task(P, F.into()).unwrap().numerical_key();
    let prior = r.state().read_snapshot();
    let before = r.edit_guard(P).unwrap();
    let next = r.state().clone();
    let unmounted = next.read_snapshot();
    r.replace_workspace(next).unwrap();
    let current = r.factory_task(P, F).unwrap().resolve().unwrap();
    let second = r.factory_task(P, F.into()).unwrap().numerical_key();
    assert_eq!(r.active_context(), Some("game"));
    assert!(original.graph().shares_index(current.graph()));
    assert_eq!(original.revision, current.revision);
    assert_eq!((first.1, first.2), (second.1, second.2));
    assert_ne!(first.0, second.0);
    assert_ne!(r.edit_guard(P).unwrap().session, before.session);
    for base in [prior, unmounted] {
        assert!(!base.is_current(r.state()));
        assert!(r.edit_components(&base, "stale", |_| panic!()).is_err());
    }
    assert!(current.current(&r));
    reject_stale(&mut r, original);
}

#[test]
fn delayed_work_keeps_its_world_and_never_seeds_a_replaced_workspace() {
    let mut r = runtime();
    let task = r.factory_task(P, F).unwrap();
    let before = r.factory_snapshot(P, F).unwrap();
    let published = r.state.read_snapshot();
    let mut next = published.export_document();
    next.projects[0]
        .factories_mut()
        .next()
        .unwrap()
        .strict_source = false;
    let workspace = RuntimeState::new(next).unwrap();
    let detached = workspace.read_snapshot();
    r.replace_workspace(workspace).unwrap();
    assert!(!detached.is_current(r.state()));
    assert!(!published.is_current(&r.state));
    let target = F;
    assert!(published.scope(P, target).unwrap().strict_source());
    assert!(!r.state.read_scope(P, target).unwrap().strict_source());
    let job = task.resolve().unwrap();
    assert!(!job.current(&r));
    let old = &job;
    assert!(old.frame().strict_source);
    assert_eq!(r.state.revision(), before.revision);
    old.resolve_accessibility();
    assert!(!r.cache_accessibility_if_current(old));
    assert!(
        !r.factory_task(P, F)
            .unwrap()
            .resolve()
            .unwrap()
            .has_cached_accessibility()
    );
}

#[test]
fn pinned_plans_tolerate_sibling_edits_but_keep_the_full_source_check() {
    let mut r = runtime();
    // Persist the legacy shared limit first. The first numerical edit of
    // that old document legitimately writes the shared setting.
    r.dispatch(AppMessage::Settings {
        target: None,
        project: P,
        action: metatorio_factorio_project::SettingAction::replace::<
            metatorio_factorio_project::settings::fields::QualityLimit,
        >(Some("rare".into())),
    })
    .unwrap();
    let factory = r.factory_task(P, F).unwrap().resolve().unwrap();
    let change = |factory: FactoryId, action| AppMessage::edit(P, factory, action);
    r.dispatch(change(
        FactoryId(4),
        metatorio_factorio_project::ScopeAction::SetStrictSource { strict: true },
    ))
    .unwrap();
    assert!(factory.current(&r));
    r.dispatch(change(
        F,
        metatorio_factorio_project::ScopeAction::SetName {
            name: "edited".into(),
        },
    ))
    .unwrap();
    reject_stale(&mut r, factory);
}

fn touch_header(rt: &mut Runtime, scope: FactoryId) {
    // Force a real display-only change. Restore the title without
    // invalidating the numerical inputs or changing the source rows.
    let before = rt.state.read_scope(P, scope).unwrap().name().to_owned();
    for name in [format!("{before}-temporary"), before] {
        rt.dispatch(AppMessage::edit(
            P,
            scope,
            metatorio_factorio_project::ScopeAction::SetName { name },
        ))
        .unwrap();
    }
}

#[test]
fn a_touched_scope_rechecks_the_complete_planning_frame() {
    let mut r = runtime();
    let ordinary = r.factory_snapshot(P, F).unwrap();
    touch_header(&mut r, F.into());
    assert!(ordinary.current(&r));
    r.dispatch(AppMessage::edit(
        P,
        F,
        metatorio_factorio_project::ScopeAction::SetStrictSource { strict: false },
    ))
    .unwrap();
    reject_stale(&mut r, ordinary);
    let universe = r.factory_snapshot(P, U).unwrap();
    touch_header(&mut r, U.into());
    assert!(universe.current(&r));
    r.dispatch(AppMessage::Settings {
        project: P,
        target: Some(U),
        action: metatorio_factorio_project::SettingAction::replace::<
            metatorio_factorio_project::settings::fields::QualityLimit,
        >(Some("rare".into())),
    })
    .unwrap();
    reject_stale(&mut r, universe);
}

#[test]
fn a_delayed_worker_prices_the_captured_ordinary_and_located_rows() {
    let space = json!({"location":{"kind":"space"},"flow":"Electricity"});
    let doc = serde_json::from_value(json!({"projects":[{
        "id":1,"factories":[{"id":2,"strict_source":true,
            "targets":[{"id":6,"flow":"Electricity","amount":3.0}],
            "external_inputs":[{"id":7,"flow":"Electricity","penalty":5.0}]}],
        "universes":[{"id":3,"strict_source":true,
            "targets":[{"id":8,"flow":space,"amount":4.0}],
            "external_inputs":[{"id":9,"flow":space,"penalty":7.0}]}]
    }]}))
    .unwrap();
    let mut r = Runtime::from_document(doc).unwrap();
    r.install_context("game".into(), catalog()).unwrap();
    r.set_active_context(Some("game".into()));
    let f = r.factory_task(P, F).unwrap();
    let u = r.factory_task(P, U).unwrap();
    r.remove_context("game");
    let f = f.resolve().unwrap();
    let u = u.resolve().unwrap();
    let SolveStatus::Solved { cost, .. } = f.solve().unwrap().status else {
        panic!()
    };
    assert!((cost - 15.).abs() < 1e-6, "{cost}");
    let metatorio_factorio_engine::SolveStatus::Solved { cost, .. } = u.solve().unwrap().status
    else {
        panic!()
    };
    assert!((cost - 28.).abs() < 1e-6, "{cost}");
    reject_stale(&mut r, f);
    reject_stale(&mut r, u);
}

#[test]
fn current_sync_and_removal_read_live_bindings_in_project_order() {
    let other = ProjectId(9);
    let mut r = Runtime::from_document(
        serde_json::from_value(json!({
            "projects":[{"id":9},{"id":1,"context_id":"pinned"}]
        }))
        .unwrap(),
    )
    .unwrap();
    r.install_context("pinned".into(), catalog()).unwrap();
    r.install_context("active".into(), catalog()).unwrap();
    r.set_active_context(Some("active".into()));
    let guard = |r: &Runtime, id| (id, r.edit_guard(id).unwrap().context_generation);
    let active = guard(&r, other);
    let pinned = guard(&r, P);
    assert_eq!(
        r.sync_document(Some(0)).context_generations,
        [active, pinned]
    );

    r.remove_context("pinned");
    let published = r.sync_document(Some(0));
    assert_eq!(published.context_generations, [active]);
    let offline = guard(&r, P);
    assert_ne!(offline, pinned);
    assert_eq!(published.offline_generations, [offline]);
    r.remove_context("active");
    let published = r.sync_document(Some(0));
    assert!(published.context_generations.is_empty());
    assert_eq!(published.offline_generations, [guard(&r, other), offline]);
    assert_eq!(published.revision, 0);
}

#[cfg(feature = "highs")]
mod publication;

#[test]
fn provider_reinstallation_rejects_stale_work_even_if_the_original_plugin_returns() {
    let mut runtime = runtime();
    let original = runtime.games().clone();
    let revision = runtime.state().revision();
    let f = runtime.factory_task(P, F).unwrap();
    let u = runtime.factory_task(P, U).unwrap();
    let key = f.numerical_key();
    runtime.install_games(original.clone()).unwrap();
    assert_eq!(runtime.factory_task(P, F).unwrap().numerical_key(), key);
    let other = crate::factorio::bundled();
    runtime.install_games(other).unwrap();
    let old = f.resolve().unwrap();
    assert!(old.games.same_instance(&original));
    assert!(!old.current(&runtime));
    runtime.install_games(original).unwrap();
    assert_ne!(runtime.factory_task(P, F).unwrap().numerical_key(), key);
    assert!(!old.current(&runtime));
    assert!(!u.resolve().unwrap().current(&runtime));
    assert_eq!(runtime.state().revision(), revision);
}
