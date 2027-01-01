#[cfg(test)]
pub(super) fn disk_name(path: &Path) -> String {
    let mut runtime = Runtime::new();
    runtime.load_document_file(path).unwrap();
    runtime
        .state()
        .project_rows()
        .next()
        .unwrap()
        .name()
        .to_owned()
}
use crate::host::testing::{FileHost, NoDisk, memory};
use metatorio_runtime::message::{
    ApplicationAction, MechanicAction, NewMechanic, ProjectAction, SettingAction,
};
use metatorio_runtime::settings::fields;
use metatorio_runtime::{AppDocument, SolveStatus};

use super::*;

#[tokio::test]
async fn suggestions_for_a_quality_item_are_not_normal_recipe_rows() {
    let store = PrototypeStore::load(&serde_json::json!({
        "quality":{"normal":{"level":0,"next":"rare"},"rare":{"level":1}},
        "item":{"gear":{"stack_size":10}},
        "recipe":{
            "stamp":{"enabled":true,"ingredients":[],
                "results":[{"type":"item","name":"gear","amount":1}]},
            "use":{"enabled":true,"ingredients":[{"type":"item","name":"gear","amount":1}],
                "results":[]}
        }
    }))
    .unwrap();
    let state = FactorioEditor::default();
    state
        .runtime
        .lock()
        .unwrap()
        .install_context("gears".into(), store)
        .unwrap();
    for quality in ["normal", "rare"] {
        let suggestions = suggest(
            &state,
            "gears",
            DualVar::item(IdWithQuality::new("gear", quality)),
            None,
            0,
            50,
        )
        .await
        .unwrap()
        .into_suggestions();
        for (name, role) in [("stamp", "producer"), ("use", "consumer")] {
            let choice = suggestions
                .iter()
                .find(|s| s.name == name && s.role == role)
                .unwrap();
            assert_eq!(
                choice.preset.fields,
                [MechanicAction::Select(
                    metatorio_runtime::SelectionEdit::Recipe(IdWithQuality::new(name, quality))
                )]
            );
        }
    }
}

#[test]
fn desktop_history_cursor_rejects_incomplete_or_mistyped_project_guards() {
    use serde_json::{from_value, json};
    for invalid in [
        json!(["host", 8]),
        json!(["host", 1, 8, 4]),
        json!({"session":"host","revision":8,"project":1}),
        json!({"session":"host","revision":8,"context_generation":4}),
        json!({"session":"host","revision":8,"project":null,"context_generation":4}),
        json!({"session":"host","revision":8,"contextGeneration":4}),
    ] {
        assert!(from_value::<DispatchGuard>(invalid).is_err());
    }
    assert!(matches!(
        from_value::<DispatchGuard>(json!({"session":"host","revision":8})),
        Ok(DispatchGuard::History(_))
    ));
    assert!(matches!(
        from_value::<DispatchGuard>(
            json!({"session":"host","revision":8,"project":1,"context_generation":4})
        ),
        Ok(DispatchGuard::Project(_))
    ));
}

#[tokio::test]
async fn desktop_history_checks_the_shared_stack_even_when_no_project_is_open() {
    use metatorio_runtime::message::HistoryAction::{Redo, Undo};
    let host = memory(FactorioEditor::default());
    let add =
        |name: &str| AppMessage::Application(ApplicationAction::NewProject { name: name.into() });
    let desktop = |expected, message| dispatch_desktop(&host, expected, message, None);
    let first = desktop(None, add("A")).await.unwrap();
    let project = first.created.projects[0];
    let guard = host
        .state()
        .runtime
        .lock()
        .unwrap()
        .edit_guard(project)
        .unwrap();
    let before = sync_document(&host, None).await.unwrap().snapshot;
    let at = |sync: &metatorio_runtime::DocumentSync| {
        Some(DispatchGuard::History(DocumentCursor {
            session: sync.session.clone(),
            revision: sync.revision,
        }))
    };
    for (expected, message) in [
        (
            None,
            AppMessage::History {
                project: None,
                action: Undo,
            },
        ),
        (
            Some(DispatchGuard::Project(guard)),
            AppMessage::History {
                project: None,
                action: Undo,
            },
        ),
        (at(&before), add("bad")),
    ] {
        assert_eq!(
            desktop(expected, message).await.unwrap_err().code,
            "stale-edit"
        );
    }

    // A second client pushes an edit in a different project.
    let second = dispatch(&host, add("B")).await.unwrap();
    let mut both = sync_document(&host, None).await.unwrap().snapshot;
    assert_eq!(both.revision, first.revision + 1);
    assert_eq!(both.revision, second.revision);
    let original = both.session.clone();
    both.session.push_str("-reconnected");
    for wrong in [at(&before), at(&both)] {
        assert_eq!(
            desktop(
                wrong,
                AppMessage::History {
                    project: None,
                    action: Undo
                }
            )
            .await
            .unwrap_err()
            .code,
            "stale-edit"
        );
    }
    both.session = original;
    let step = |sync: &metatorio_runtime::DocumentSync, action| {
        desktop(
            at(sync),
            AppMessage::History {
                project: None,
                action,
            },
        )
    };
    assert!(step(&both, Undo).await.unwrap().changed);
    let one = sync_document(&host, None).await.unwrap().snapshot;
    assert!(one.history.workspace.redo.is_some());
    assert!(step(&one, Undo).await.unwrap().changed);
    let empty = sync_document(&host, None).await.unwrap().snapshot;
    assert!(empty.history.workspace.redo.is_some());
    assert_eq!(
        host.state()
            .runtime
            .lock()
            .unwrap()
            .state()
            .project_rows()
            .len(),
        0
    );
    assert_eq!(step(&one, Redo).await.unwrap_err().code, "stale-edit");
    assert!(step(&empty, Redo).await.unwrap().changed);
    let runtime = host.state().runtime.lock().unwrap();
    assert_eq!(runtime.state().project_rows().len(), 1);
    assert!(runtime.state().read_project(project).is_some());
}

#[test]
fn quality_limit_checks_the_displayed_workspace_and_catalog_at_capture_and_delivery() {
    tokio::runtime::Builder::new_current_thread()
        .max_blocking_threads(1)
        .enable_all()
        .build()
        .unwrap()
        .block_on(check_quality_limit());
}

async fn check_quality_limit() {
    let project = ProjectId(1);
    let scope = Some(FactoryId(2));
    let doc =
        || {
            AppDocument::from_projects(serde_json::from_value(serde_json::json!([{
                "id":1,"context_id":"game","settings":{"all_accessible":true},"scopes":[{"id":2}]
            }])).unwrap())
        };
    let state =
        FactorioEditor::with_extensions(metatorio_bundle::BUNDLED.install().unwrap()).unwrap();
    *state.runtime.lock().unwrap() = Runtime::from_document(doc()).unwrap();
    let host = memory(state);
    let read = |guard| effective_quality_limit(&host, guard, scope);
    let guard = || {
        host.state()
            .runtime
            .lock()
            .unwrap()
            .edit_guard(project)
            .unwrap()
    };
    let offline = guard();
    assert_eq!(read(offline.clone()).await.unwrap(), None);
    let install = |name: &str| {
        let store = PrototypeStore::load(&serde_json::json!({"quality":{
            "normal":{"level":0,"next":name},(name):{"level":1}
        }}))
        .unwrap();
        host.state()
            .runtime
            .lock()
            .unwrap()
            .install_context("game".into(), store)
            .unwrap();
    };
    install("rare");
    assert!(read(offline).await.is_err());
    let rare = guard();
    assert_eq!(read(rare.clone()).await.unwrap().as_deref(), Some("rare"));
    let (release, gate) = std::sync::mpsc::channel();
    let worker = tokio::task::spawn_blocking(move || gate.recv());
    let mut pending = Box::pin(read(rare.clone()));
    std::future::poll_fn(|cx| {
        assert!(pending.as_mut().poll(cx).is_pending());
        std::task::Poll::Ready(())
    })
    .await;
    assert!(host.state().runtime.try_lock().is_ok());
    install("epic");
    release.send(()).unwrap();
    worker.await.unwrap().unwrap();
    assert!(pending.await.is_err());
    assert_eq!(rare.revision, guard().revision);
    assert!(read(rare).await.is_err());
    let epic = guard();
    assert_eq!(read(epic.clone()).await.unwrap().as_deref(), Some("epic"));
    *host.state().runtime.lock().unwrap() = Runtime::from_document(doc()).unwrap();
    install("rare");
    install("epic");
    let fresh = guard();
    assert_eq!(fresh.revision, epic.revision);
    assert_eq!(fresh.context_generation, epic.context_generation);
    assert_ne!(fresh.session, epic.session);
    assert!(read(epic).await.is_err());
    assert_eq!(read(fresh).await.unwrap().as_deref(), Some("epic"));
}

#[test]
fn best_modules_checks_the_displayed_edit_and_projects_without_the_runtime_lock() {
    tokio::runtime::Builder::new_current_thread()
        .max_blocking_threads(1)
        .enable_all()
        .build()
        .unwrap()
        .block_on(check_best_modules());
}

async fn check_best_modules() {
    use metatorio_runtime::settings::{
        Definition, InspectionRegistry, SettingField, SettingImpact,
    };
    use std::sync::atomic::{AtomicUsize, Ordering};

    static COPIES: AtomicUsize = AtomicUsize::new(0);
    #[derive(Debug, PartialEq, Serialize, Deserialize)]
    struct Probe(u64);
    impl Clone for Probe {
        fn clone(&self) -> Self {
            COPIES.fetch_add(1, Ordering::Relaxed);
            Self(self.0)
        }
    }
    impl SettingField for Probe {
        type Value = Self;
        const DEFINITION: Definition<Self> = Definition::new(
            "test.best-modules@1",
            "读者",
            SettingImpact::Display,
            || Self(7),
        );
    }

    let project = ProjectId(1);
    let mut registry = InspectionRegistry::default();
    registry.register::<Probe>().unwrap();
    let doc = serde_json::from_value(serde_json::json!({"projects":[{
        "id":1,"context_id":"game","settings":{"all_accessible":true}
    }]}))
    .unwrap();
    let mut runtime = Runtime::with_document_and_inspectors(doc, registry).unwrap();
    runtime
        .install_context(
            "game".into(),
            PrototypeStore::load(&serde_json::json!({
                "module":{"boost":{"category":"speed","tier":1}}
            }))
            .unwrap(),
        )
        .unwrap();
    let version = runtime.input_version();
    let old = runtime.edit_guard(project).unwrap();
    runtime
        .dispatch(AppMessage::Project {
            project,
            action: ProjectAction::SetName { name: "new".into() },
        })
        .unwrap();
    let fresh = runtime.edit_guard(project).unwrap();
    let host = memory(FactorioEditor::default());
    let state = host.state();
    *state.runtime.lock().unwrap() = runtime;
    let message = || AppMessage::Settings {
        project,
        target: None,
        action: SettingAction::Planning(metatorio_runtime::PlanningAction::UseBestModules {
            quality: "normal".into(),
        }),
    };
    assert_eq!(
        dispatch_at(&host, Some(version), message())
            .await
            .unwrap_err()
            .code,
        "stale-document"
    );
    assert_eq!(
        dispatch_edit(&host, Some(old), message())
            .await
            .unwrap_err()
            .code,
        "stale-edit"
    );
    assert_eq!(
        state.runtime.lock().unwrap().state().revision(),
        fresh.revision
    );
    // Occupy the only worker. Dispatch must release the editor before
    // projecting the pinned inputs, even if another task is queued.
    // A cancelled waiter must not commit once the worker is released.
    let (release, gate) = std::sync::mpsc::channel();
    let worker = tokio::task::spawn_blocking(move || gate.recv());
    let before = COPIES.load(Ordering::Relaxed);
    let mut pending = Box::pin(dispatch_edit(&host, Some(fresh.clone()), message()));
    std::future::poll_fn(|cx| {
        assert!(pending.as_mut().poll(cx).is_pending());
        std::task::Poll::Ready(())
    })
    .await;
    assert_eq!(
        state.runtime.try_lock().unwrap().state().revision(),
        fresh.revision
    );
    drop(pending);
    release.send(()).unwrap();
    worker.await.unwrap().unwrap();
    tokio::task::spawn_blocking(|| ()).await.unwrap();
    assert_eq!(
        state.runtime.try_lock().unwrap().state().revision(),
        fresh.revision
    );
    let done = dispatch_edit(&host, Some(fresh), message()).await.unwrap();
    assert!(done.changed);
    assert_eq!(
        COPIES.load(Ordering::Relaxed),
        before,
        "must share the plugin payload"
    );
    assert_eq!(
        state
            .runtime
            .lock()
            .unwrap()
            .state()
            .read_project(project)
            .unwrap()
            .setting::<fields::EnumerateModules>()
            .unwrap()
            .as_slice(),
        [IdWithQuality::from("boost")],
    );
}

#[test]
fn planning_report_can_cross_metadata_but_not_another_context_or_preference_aba() {
    use metatorio_runtime::{FactoryDocument, ProjectDocument};

    let project = ProjectId(1);
    let factory = FactoryId(2);
    let universe = FactoryId(3);
    let runtime = Runtime::from_document(AppDocument {
        projects: vec![ProjectDocument {
            id: project,
            scopes: vec![
                FactoryDocument {
                    id: factory,
                    ..Default::default()
                }
                .into(),
                FactoryDocument {
                    id: universe,
                    ..Default::default()
                }
                .into(),
            ],
            ..Default::default()
        }],
        ..Default::default()
    })
    .unwrap();
    let state = FactorioEditor::default().with_workspace(runtime).unwrap();
    let publication = SolveOrigin {
        context_generation: Some(7),
        ..SolveOrigin::capture(&state.runtime.lock().unwrap(), project)
    };
    let edit = |message| state.runtime.lock().unwrap().dispatch(message).unwrap();
    let accepts = |revision, context, expected| {
        for scope in [factory, universe] {
            let runtime = state.runtime.lock().unwrap();
            let solved = SolveOrigin {
                revision,
                context_generation: Some(context),
                ..SolveOrigin::read(&runtime, project, scope)
            };
            assert_eq!(publication.covers_plan(solved), expected);
        }
    };
    accepts(publication.revision, 7, true);
    accepts(publication.revision, 8, false);
    let renamed = edit(AppMessage::Project {
        project,
        action: ProjectAction::SetName {
            name: "metadata".into(),
        },
    });
    assert!(renamed.changed);
    accepts(renamed.revision, 7, true);
    let count = *state
        .runtime
        .lock()
        .unwrap()
        .state()
        .read_project(project)
        .unwrap()
        .setting::<fields::AlternativeCount>()
        .unwrap();
    let changed = edit(AppMessage::Settings {
        project,
        target: None,
        action: SettingAction::replace::<fields::AlternativeCount>(Some(if count == Some(1) {
            2
        } else {
            1
        })),
    });
    assert!(changed.changed);
    accepts(changed.revision, 7, false);
    let restored = state.runtime.lock().unwrap().undo().unwrap();
    accepts(restored.revision, 7, false);
    let mut runtime = state.runtime.lock().unwrap();
    // Return to the very same revision and catalog as publication.
    let file = runtime.state().read_snapshot().export_document();
    runtime
        .replace_workspace(metatorio_runtime::RuntimeState::new(file).unwrap())
        .unwrap();
    assert_eq!(runtime.state().revision(), publication.revision);
    drop(runtime);
    accepts(publication.revision, 7, false);
}

#[test]
fn module_slot_quality_overrides_only_report_effective_changes() {
    let store = PrototypeStore::load(&serde_json::json!({
        "quality": {
            "normal":{"level":0,"next":"rare"},
            "rare":{"level":2,"mining_drill_module_slots_bonus":3}
        },
        "assembling-machine": {
            "assembler":{"module_slots":2,"quality_affects_module_slots":true,
                "module_slots_quality_bonus":{"rare":4}},
            "unchanged":{"module_slots":2,"quality_affects_module_slots":true,
                "module_slots_quality_bonus":{"rare":0}}
        },
        "mining-drill":{"drill":{"module_slots":2,"quality_affects_module_slots":true}},
        "beacon":{"tower":{"module_slots":2,"quality_affects_module_slots":true}}
    }))
    .unwrap();
    let state = FactorioEditor::default();
    state
        .runtime
        .lock()
        .unwrap()
        .install_context("slots".into(), store)
        .unwrap();
    let detail = |kind: &str, name: &str| {
        prototype_detail(&state, "slots".into(), kind.into(), name.into(), None)
            .unwrap()
            .unwrap()
    };
    for (kind, name, effective) in [
        ("machine", "assembler", 6),
        ("mining-machine", "drill", 5),
        ("beacon", "tower", 4),
    ] {
        let d = detail(kind, name);
        assert_eq!(d.editor.module_slots, Some(2));
        assert_eq!(
            d.editor.module_slots_by_quality,
            [("rare".into(), effective)].into()
        );
    }
    let d = serde_json::to_value(detail("machine", "unchanged")).unwrap();
    assert!(d.get("module_slots_by_quality").is_none());
}

fn file_host() -> Arc<FileHost> {
    Arc::new(FileHost {
        state: FactorioEditor::default(),
        dir: tempfile::tempdir().unwrap(),
    })
}
#[cfg(any(feature = "highs", feature = "microlp"))]
#[tokio::test]
async fn mcp_factory_recompute_warms_a_cold_pinned_catalog_without_activating_it() {
    use metatorio_runtime::{
        ExternalInput, ExternalInputId, FactoryDocument, FlowTarget, ProjectDocument, TargetId,
    };
    let dir = tempfile::tempdir().unwrap();
    let state =
        FactorioEditor::with_extensions(metatorio_bundle::BUNDLED.install().unwrap()).unwrap();
    state.contexts.lock().unwrap().dir = dir.path().join("contexts");
    let (cached, _) = register_context_files(
        &state,
        "pinned".into(),
        None,
        Vec::new(),
        br#"{"item":{"ore":{}}}"#,
        None,
        &IconSource::None,
    )
    .unwrap();

    let project = ProjectId(1);
    let factory = FactoryId(2);
    let ore = DualVar::item(IdWithQuality::new("ore", "normal"));
    // The manifest remains registered. The new workspace only has
    // its active catalog in memory, as after a restart.
    let mut runtime = Runtime::from_document(AppDocument {
        projects: vec![ProjectDocument {
            id: project,
            context_id: Some(cached.id.clone()),
            scopes: vec![
                FactoryDocument {
                    id: factory,
                    strict_source: true,
                    targets: vec![FlowTarget {
                        id: TargetId(3),
                        flow: ore.clone().into(),
                        amount: 2.,
                    }],
                    external_inputs: vec![ExternalInput {
                        id: ExternalInputId(4),
                        flow: ore.into(),
                        penalty: 3.,
                    }],
                    ..Default::default()
                }
                .into(),
            ],
            ..Default::default()
        }],
        ..Default::default()
    })
    .unwrap();
    runtime
        .install_context(
            "other".into(),
            PrototypeStore::load(&serde_json::json!({})).unwrap(),
        )
        .unwrap();
    runtime.set_active_context(Some("other".into()));
    assert!(runtime.context_generation(project).is_none());
    *state.runtime.lock().unwrap() = runtime;
    let host = crate::host::testing::in_dir(state, dir.path());
    let (result, read) = solve_tracked(&host, host.state(), project, factory.into(), &mut None)
        .await
        .unwrap();
    assert_eq!(result.scope_key(), (project, factory.into()));
    assert!(matches!(result.status, SolveStatus::Solved {cost, ..} if (cost - 6.).abs() < 1e-9));
    let runtime = host.state().runtime.lock().unwrap();
    assert_eq!(read.workspace, runtime.workspace_id());
    assert_eq!(runtime.active_context(), Some("other"));
    assert!(runtime.context_store_by_id(&cached.id).is_some());
    assert_eq!(
        result.report.context_generation,
        runtime.context_generation(project)
    );
}

#[cfg(any(feature = "highs", feature = "microlp"))]
#[test]
fn cleanup_witnesses_are_bound_to_the_scope_and_catalog_of_the_write() {
    use metatorio_runtime::{FactoryDocument, ProjectDocument};
    let project = ProjectId(1);
    let factory = FactoryId(2);
    let universe = FactoryId(3);
    let mut runtime = Runtime::from_document(AppDocument {
        projects: vec![ProjectDocument {
            id: project,
            context_id: Some("pinned".into()),
            scopes: vec![
                FactoryDocument {
                    id: factory,
                    ..Default::default()
                }
                .into(),
                FactoryDocument {
                    id: universe,
                    ..Default::default()
                }
                .into(),
            ],
            ..Default::default()
        }],
        ..Default::default()
    })
    .unwrap();
    let install = |r: &mut Runtime| {
        r.install_context(
            "pinned".into(),
            PrototypeStore::load(&serde_json::json!({})).unwrap(),
        )
        .unwrap();
    };
    install(&mut runtime);
    let written = SolveOrigin::capture(&runtime, project);
    install(&mut runtime);
    let fresh = SolveOrigin::capture(&runtime, project);
    assert_eq!(written.revision, fresh.revision);
    assert_ne!(written.context_generation, fresh.context_generation);
    let previous = fresh;
    let replacement = runtime.state().clone();
    runtime.replace_workspace(replacement).unwrap();
    let fresh = SolveOrigin::capture(&runtime, project);
    for scope in [factory, universe] {
        let mut solution = runtime.solve(project, scope).unwrap();
        let newer_edit = SolveOrigin {
            revision: fresh.revision + 1,
            ..fresh
        };
        for source in [written, previous, newer_edit] {
            assert!(
                production::Publication::Cleanup(source, 7)
                    .attach((project, scope), fresh, &mut solution)
                    .is_none()
            );
            assert_eq!(solution.report.conversion_witnesses, None);
        }
        let sibling = FactoryId(4);
        assert!(
            production::Publication::Cleanup(fresh, 7)
                .attach((project, sibling), fresh, &mut solution)
                .is_none()
        );
        assert_eq!(solution.report.conversion_witnesses, None);
        assert!(
            production::Publication::Cleanup(fresh, 1)
                .attach((project, scope), fresh, &mut solution)
                .is_none()
        );
        assert_eq!(solution.report.conversion_witnesses, Some(1));
    }
}

#[cfg(any(feature = "highs", feature = "microlp"))]
#[tokio::test]
async fn factory_analysis_previews_are_read_only_cancelable_and_single_use() {
    use metatorio_core::{DualVar, IdWithQuality};
    use metatorio_runtime::analysis::{AnalysisQuery, AnalysisRequest, Indicator};
    use metatorio_runtime::{
        ExternalInput, ExternalInputId, FactoryDocument, FlowTarget, ProjectDocument, TargetId,
    };

    let host = memory(FactorioEditor::default());
    let state = host.state();
    let project = ProjectId(1);
    let factory = FactoryId(2);
    let flow = DualVar::item(IdWithQuality::new("ore", "normal"));
    let original = AppDocument {
        projects: vec![ProjectDocument {
            id: project,
            context_id: Some("test".into()),
            scopes: vec![
                FactoryDocument {
                    id: factory,
                    strict_source: true,
                    targets: vec![FlowTarget {
                        id: TargetId(3),
                        flow: flow.clone().into(),
                        amount: 1.,
                    }],
                    external_inputs: vec![ExternalInput {
                        id: ExternalInputId(4),
                        flow: flow.into(),
                        penalty: 1.,
                    }],
                    ..Default::default()
                }
                .into(),
            ],
            ..Default::default()
        }],
        ..Default::default()
    };
    let mut runtime = Runtime::from_document(original.clone()).unwrap();
    let store = metatorio_data::store::PrototypeStore::load(&serde_json::json!({
        "item": { "ore": {} }
    }))
    .unwrap();
    runtime.install_context("test".into(), store).unwrap();
    *state.runtime.lock().unwrap() = runtime;
    let request = AnalysisRequest {
        project,
        scope: factory,
        candidates: false,
        query: AnalysisQuery::Frontier {
            x: Indicator::Cost,
            y: Indicator::ExternalCost,
            budgets: vec![],
            budget: 8,
            tolerance: 1e-6,
        },
    };
    let preview = |id: &str| analyze_factory(&host, id.into(), request.clone());
    let cancelled = preview("old").await.unwrap().frontier_ticket.unwrap();
    assert!(preview("old").await.is_err());
    let frame = || state.runtime.lock().unwrap().state().read_snapshot();
    assert_eq!(frame().export_document(), original);
    cancel_analysis(state, "old").unwrap();
    assert!(
        apply_frontier(&host, "old", &cancelled, 0, None)
            .await
            .is_err()
    );
    // The next reader uses the same name, workspace, query and revision.
    // Only the publication ticket distinguishes the two proposals.
    let old = preview("old").await.unwrap().frontier_ticket.unwrap();
    assert!(inspect_frontier(state, "old", &cancelled, 0).is_err());
    assert!(
        apply_frontier(&host, "old", &cancelled, 0, None)
            .await
            .is_err()
    );
    assert!(inspect_frontier(state, "old", &old, 0).is_ok());
    assert_eq!(frame().export_document(), original);
    state
        .runtime
        .lock()
        .unwrap()
        .dispatch(AppMessage::Settings {
            project,
            target: None,
            action: SettingAction::replace::<fields::IgnoreSurfaceConditions>(true),
        })
        .unwrap();
    let edited = frame();
    assert!(
        apply_frontier(&host, "old", &old, 0, Some(vec![]))
            .await
            .is_err()
    );
    assert_eq!(frame().export_document(), edited.export_document());
    assert!(inspect_frontier(state, "old", &old, 0).is_err());
    assert!(
        frame()
            .scope(project, factory)
            .unwrap()
            .budgets()
            .is_empty()
    );
    let chosen = preview("chosen").await.unwrap().frontier_ticket.unwrap();
    assert_eq!(
        inspect_frontier(state, "chosen", &chosen, 0)
            .unwrap()
            .supplies
            .len(),
        1
    );
    assert!(inspect_frontier(state, "chosen", &chosen, 1).is_err());
    assert!(
        apply_frontier(&host, "chosen", &chosen, 1, None)
            .await
            .is_err()
    );
    assert!(
        apply_frontier(&host, "chosen", &chosen, 0, Some(vec![]))
            .await
            .unwrap()
            .changed
    );
    assert!(
        apply_frontier(&host, "chosen", &chosen, 0, None)
            .await
            .is_err()
    );
    assert!(inspect_frontier(state, "chosen", &chosen, 0).is_err());
    assert_eq!(
        frame().scope(project, factory).unwrap().budgets()[0].max,
        Some(1.)
    );
    // Another open editor was still showing an empty budget list when
    // "chosen" committed. Its next preview starts on a *current* snapshot.
    let current = frame();
    let late = preview("late").await.unwrap().frontier_ticket.unwrap();
    assert!(
        apply_frontier(&host, "late", &late, 0, Some(vec![]))
            .await
            .is_err()
    );
    assert_eq!(frame().export_document(), current.export_document());
    assert!(inspect_frontier(state, "late", &late, 0).is_err());
}

#[test]
fn universe_preview_publishes_only_live_completed_local_accessibility() {
    use metatorio_runtime::FactoryId;
    use serde_json::json;
    use std::future::Future;

    let project = ProjectId(1);
    let universe = FactoryId(2);
    let host = memory(FactorioEditor::default());
    let projects = serde_json::from_value(json!([{
        "id":1,"context_id":"demo","scopes":[{"discover_sites":true,"id":2,
            "overrides":[{"field":"all_accessible","value":true}],
            "mechanics":[{"id":3,"enabled":false,"mechanic":{
                "location":{"kind":"planet","name":"home"},
                "activity":{"type":"recipe",
                    "recipe":IdWithQuality::from("iron-gear-wheel"),
                    "machine":IdWithQuality::from("assembling-machine-1")}
            }}]
        }]
    }]))
    .unwrap();
    let mut runtime = Runtime::from_document(AppDocument::from_projects(projects)).unwrap();
    let mut dump: serde_json::Value = serde_json::from_str(DEMO_DUMP).unwrap();
    dump["planet"] = json!({"home":{}});
    runtime
        .install_context("demo".into(), PrototypeStore::load(&dump).unwrap())
        .unwrap();
    *host.state().runtime.lock().unwrap() = runtime;

    let capture = || {
        let task = host
            .state()
            .runtime
            .lock()
            .unwrap()
            .factory_task(project, universe)
            .unwrap();
        task.resolve().unwrap()
    };
    let preview = || {
        let request = flow::request(host.state(), project, universe);
        mechanic_preview_batch(&host, request, vec![(0, metatorio_runtime::MechanicId(3))])
    };
    let reference = capture().preview();
    assert_eq!(reference.mechanics.len(), 1);
    assert!(
        !reference.mechanics[0]
            .expansion
            .flows
            .as_ref()
            .unwrap()
            .is_empty()
    );
    let reference = reference
        .mechanics
        .into_iter()
        .map(Some)
        .collect::<Vec<_>>();
    assert!(!capture().has_cached_accessibility());

    // Occupy the only worker so the request is pinned before either the
    // cancel or the edit. No timers or assumptions about graph build time.
    tokio::runtime::Builder::new_current_thread()
        .max_blocking_threads(1)
        .build()
        .unwrap()
        .block_on(async {
            for cancel in [true, false] {
                let (release, gate) = std::sync::mpsc::channel();
                let worker = tokio::task::spawn_blocking(move || gate.recv());
                let mut request = Box::pin(preview());
                std::future::poll_fn(|cx| {
                    assert!(request.as_mut().poll(cx).is_pending());
                    std::task::Poll::Ready(())
                })
                .await;
                if cancel {
                    drop(request);
                    release.send(()).unwrap();
                    tokio::task::spawn_blocking(|| ()).await.unwrap();
                } else {
                    // Same store and same options, only the revision changed.
                    host.state()
                        .runtime
                        .try_lock()
                        .unwrap()
                        .dispatch(AppMessage::Project {
                            project,
                            action: ProjectAction::SetName {
                                name: "edited".into(),
                            },
                        })
                        .unwrap();
                    release.send(()).unwrap();
                    assert_eq!(json!(request.await.unwrap()), json!(reference));
                }
                worker.await.unwrap().unwrap();
                assert!(!capture().has_cached_accessibility());
            }

            for _ in 0..2 {
                assert_eq!(json!(preview().await.unwrap()), json!(reference));
                assert!(capture().has_cached_accessibility());
            }
            let defaults = host
                .state()
                .runtime
                .lock()
                .unwrap()
                .settings_task(project, None)
                .unwrap();
            assert!(!defaults.resolve().unwrap().has_cached_accessibility());
        });
}

#[test]
fn snapshot_accessibility_is_published_only_after_current_success() {
    let host = NoDisk {
        state: FactorioEditor::default(),
    };
    let store = || PrototypeStore::load(&serde_json::from_str(DEMO_DUMP).unwrap()).unwrap();
    let (project, snapshot) = {
        let mut runtime = host.state.runtime.lock().unwrap();
        runtime
            .install_context("snapshot-test".into(), store())
            .unwrap();
        runtime.set_active_context(Some("snapshot-test".into()));
        runtime
            .dispatch(AppMessage::Application(
                metatorio_runtime::ApplicationAction::NewProject {
                    name: "test".into(),
                },
            ))
            .unwrap();
        let project = runtime.state().project_rows().next().unwrap().id();
        (project, runtime.project_settings_snapshot(project).unwrap())
    };
    let current = || {
        with_runtime(&host.state, |runtime| {
            runtime
                .project_settings_snapshot(project)
                .map_err(|error| error.to_string())
        })
        .unwrap()
    };
    let failure: Result<(), &str> = with_snapshot_accessibility(&host, &snapshot, || {
        assert!(
            !snapshot.has_cached_accessibility(),
            "compute owns the first graph query"
        );
        snapshot.resolve_accessibility();
        Err("failure")
    });
    assert!(snapshot.has_cached_accessibility());
    assert_eq!(failure, Err("failure"));
    assert!(
        !current().has_cached_accessibility(),
        "failed computations must leave the cache cold"
    );

    with_snapshot_accessibility(&host, &snapshot, || {
        snapshot.resolve_accessibility();
        host.state
            .runtime
            .try_lock()
            .expect("compute must run outside runtime lock")
            .dispatch(AppMessage::Project {
                project,
                action: ProjectAction::SetName {
                    name: "edited".into(),
                },
            })
            .unwrap();
        Ok::<_, &str>(())
    })
    .unwrap();
    assert!(
        !current().has_cached_accessibility(),
        "a newer document must reject old accessibility"
    );

    let snapshot = current();
    with_snapshot_accessibility(&host, &snapshot, || {
        snapshot.resolve_accessibility();
        let mut runtime = host.state.runtime.lock().unwrap();
        runtime
            .install_context("snapshot-test".into(), store())
            .unwrap();
        assert_eq!(runtime.state().revision(), snapshot.revision);
        Ok::<_, &str>(())
    })
    .unwrap();
    assert!(
        !current().has_cached_accessibility(),
        "context replacement must reject old accessibility even at the same revision"
    );

    let snapshot = current();
    assert_eq!(
        with_snapshot_accessibility(&host, &snapshot, || {
            snapshot.resolve_accessibility();
            Ok::<_, &str>(42)
        }),
        Ok(42)
    );
    assert!(current().has_cached_accessibility());
}

fn fixture_project(id: u64) -> metatorio_runtime::document::ProjectDocument {
    metatorio_runtime::document::ProjectDocument {
        id: ProjectId(id),
        name: format!("p{id}"),
        ..Default::default()
    }
}

#[tokio::test]
async fn dispatch_publishes_document_before_running_persistence() {
    let file = file_host();
    let project = {
        let mut runtime = file.state.runtime.lock().unwrap();
        runtime
            .dispatch(AppMessage::Application(ApplicationAction::NewProject {
                name: "before".into(),
            }))
            .unwrap()
            .created
            .projects[0]
    };
    let destination = file.dir.path().join("saved.metatorio");
    let app: Arc<dyn FactorioHost> = file.clone();
    prepare_test_destination(&app, project, &destination).await;
    let seen = Arc::new(Mutex::new(vec![]));
    let observations = seen.clone();
    let path = destination.clone();
    file.state.documents().on_change(move |change| {
        if let Some(revision) = change.revision {
            observations.lock().unwrap().push((revision, path.exists()));
        }
    });
    let result = dispatch(
        &app,
        AppMessage::Project {
            project,
            action: ProjectAction::SetName {
                name: "after".into(),
            },
        },
    )
    .await
    .unwrap();
    assert_eq!(seen.lock().unwrap().as_slice(), &[(result.revision, false)]);
    assert_eq!(disk_name(&destination), "after");
}

#[tokio::test]
async fn opening_project_does_not_attach_unrelated_unsaved_projects_and_reuses_edits() {
    let host = file_host();
    host.state
        .runtime
        .lock()
        .unwrap()
        .import_document_value(
            serde_json::to_value(AppDocument {
                projects: vec![fixture_project(1)],
                ..Default::default()
            })
            .unwrap(),
        )
        .unwrap();
    let file = host.dir.path().join("中文 空格.metatorio");
    let document = AppDocument {
        projects: vec![fixture_project(1)],
        ..Default::default()
    };
    // Exercise UTF-8 BOM compatibility through the real file reader.
    std::fs::write(
        &file,
        format!("\u{feff}{}", serde_json::to_string(&document).unwrap()),
    )
    .unwrap();
    let app: Arc<dyn FactorioHost> = host.clone();
    let result = open_project_file(&app, file.to_string_lossy().into())
        .await
        .unwrap();
    assert_eq!(result.projects.len(), 1);
    assert_ne!(result.projects[0], ProjectId(1));
    assert!(project_save_path(&host.state, ProjectId(1)).is_none());
    assert_eq!(
        project_save_path(&host.state, result.projects[0]).unwrap(),
        result.path
    );
    {
        let mut runtime = host.state.runtime.lock().unwrap();
        let project = result.projects[0];
        let snapshot = runtime.state().read_snapshot();
        let guard = runtime.edit_guard(project).unwrap();
        let rename = |name: &str| AppMessage::Project {
            project,
            action: ProjectAction::SetName { name: name.into() },
        };
        runtime
            .dispatch_checked(&guard, rename("unsaved edit"))
            .unwrap();
        let stale = runtime
            .dispatch_checked(&guard, rename("stale edit"))
            .unwrap_err();
        assert_eq!(stale.code, "stale-edit");
        assert_eq!(
            snapshot.project_rows().last().unwrap().name(),
            document.projects[0].name
        );
        assert!(runtime.state().dirty_projects().contains(&project));
    }
    let alias = host.dir.path().join(".").join("中文 空格.metatorio");
    let repeated = open_project_file(&app, alias.to_string_lossy().into())
        .await
        .unwrap();
    assert!(repeated.reused);
    assert_eq!(repeated.projects, result.projects);
    assert_eq!(
        host.state
            .runtime
            .lock()
            .unwrap()
            .state()
            .read_project(result.projects[0])
            .unwrap()
            .name(),
        "unsaved edit"
    );
    assert_eq!(disk_name(&file), document.projects[0].name);
}

#[tokio::test]
async fn collection_imports_have_no_unsafe_single_project_save_destination() {
    let host = file_host();
    let file = host.dir.path().join("collection.json");
    std::fs::write(
        &file,
        serde_json::to_vec(&AppDocument {
            projects: vec![fixture_project(1), fixture_project(2)],
            ..Default::default()
        })
        .unwrap(),
    )
    .unwrap();
    let app: Arc<dyn FactorioHost> = host.clone();
    let result = open_project_file(&app, file.to_string_lossy().into())
        .await
        .unwrap();
    assert_eq!(result.projects.len(), 2);
    assert!(
        result
            .projects
            .iter()
            .all(|project| project_save_path(&host.state, *project).is_none())
    );
    assert!(open_project_file(&app, result.path).await.unwrap().reused);
}

#[tokio::test]
async fn invalid_project_files_report_paths_and_leave_the_document_unchanged() {
    let host = file_host();
    let app: Arc<dyn FactorioHost> = host.clone();
    for content in [
        "not json",
        "{}",
        r#"{"projects":[]}"#,
        r#"{"projects":[{"id":1,"id":2}]}"#,
        r#"{"schema_version":999,"projects":[{}]}"#,
    ] {
        let file = host.dir.path().join("invalid.metatorio");
        std::fs::write(&file, content).unwrap();
        let error = open_project_file(&app, file.to_string_lossy().into())
            .await
            .unwrap_err();
        assert!(error.contains("invalid.metatorio"), "{error}");
        assert!(
            host.state
                .runtime
                .lock()
                .unwrap()
                .state()
                .project_rows()
                .next()
                .is_none()
        );
    }
    let error = open_project_file(
        &app,
        host.dir
            .path()
            .join("missing.metatorio")
            .to_string_lossy()
            .into(),
    )
    .await
    .unwrap_err();
    assert!(error.contains("missing.metatorio"));
    let error = open_project_file(&app, host.dir.path().to_string_lossy().into())
        .await
        .unwrap_err();
    assert!(
        error.contains(host.dir.path().file_name().unwrap().to_str().unwrap()),
        "{error}"
    );
    assert!(
        host.state
            .runtime
            .lock()
            .unwrap()
            .state()
            .project_rows()
            .next()
            .is_none()
    );
}

#[tokio::test]
async fn auto_pair_recipe_and_reject_explicit_wrong_machine_in_both_factory_modes() {
    for universe_mode in [false, true] {
        let app = memory(FactorioEditor::default());
        let state = app.state();
        let (project, target, mechanic) = {
            let mut runtime = state.runtime.lock().unwrap();
            let dump = serde_json::from_str(include_str!(
                "../../../metatorio-data/tests/fixtures/ammonia-fluid-smelting.json"
            ))
            .unwrap();
            let store = PrototypeStore::load(&dump).unwrap();
            let index = catalog_index_from_store(&store, &HashMap::new());
            for (name, expected) in [
                ("stone-furnace", false),
                ("steel-furnace", false),
                ("assembling-machine-1", false),
                ("assembling-machine-2", true),
                ("blast-furnace", true),
            ] {
                assert!(
                    index
                        .iter()
                        .any(|entry| entry.kind == "machine" && entry.name == name)
                );
                assert_eq!(
                    store
                        .entity(name)
                        .unwrap()
                        .component::<CraftingMachineComponent>()
                        .unwrap()
                        .supports_fluid_input(),
                    expected,
                    "{name}"
                );
            }
            runtime.install_context("test".into(), store).unwrap();
            runtime.set_active_context(Some("test".into()));
            let project = runtime
                .dispatch(AppMessage::Application(ApplicationAction::NewProject {
                    name: "fluid input".into(),
                }))
                .unwrap()
                .created
                .projects[0];
            let (factory, _) = runtime
                .state()
                .read_project(project)
                .unwrap()
                .factories()
                .next()
                .unwrap();
            runtime
                .dispatch(AppMessage::Settings {
                    project,
                    target: None,
                    action: SettingAction::replace::<fields::AllAccessible>(true),
                })
                .unwrap();
            let universe=runtime.dispatch(serde_json::from_value(serde_json::json!({"scope":"project","action":{"project":project,"action":{"add-factory":{"name":"test"}}}})).unwrap()).unwrap().created.single_factory().unwrap();
            let target = if universe_mode { universe } else { factory };
            let location = universe_mode.then(|| metatorio_core::Location::planet("nauvis"));
            let mechanic = runtime
                .dispatch(AppMessage::edit(
                    project,
                    target,
                    NewMechanic::new(metatorio_runtime::MechanicKind::Recipe).at(location),
                ))
                .unwrap()
                .created
                .mechanics[0];
            (project, target, mechanic)
        };
        let empty = preview_request(state, project, target);
        let role = metatorio_runtime::PrototypeRole::Machine;
        let field = metatorio_runtime::validate::MechanicPicker::Prototype(role);
        let location = universe_mode.then(|| metatorio_core::Location::planet("nauvis"));
        let draft = serde_json::from_value(
            serde_json::json!({"template":{"kind":"recipe"},"location":location}),
        )
        .unwrap();
        let available = mechanic_options(&app, empty.clone(), draft, field)
            .await
            .unwrap();
        assert_eq!(
            available,
            mechanic_options(&app, empty.clone(), PickerTarget::Row(mechanic), field)
                .await
                .unwrap()
        );
        assert!(
            mechanic_options(
                &app,
                empty.clone(),
                PickerTarget::Template {
                    template: NewMechanic::new(metatorio_runtime::MechanicKind::Plant),
                    location: location.clone(),
                },
                field
            )
            .await
            .is_err()
        );
        let preset = NewMechanic::new(metatorio_runtime::MechanicKind::Recipe)
                .with(serde_json::from_value(serde_json::json!({"select":{"role":"recipe","value":{"id":"reduce-iron-chloride","quality":"normal"}}})).unwrap());
        let conditional = mechanic_options(
            &app,
            empty.clone(),
            PickerTarget::Template {
                template: preset.clone(),
                location: location.clone(),
            },
            field,
        )
        .await
        .unwrap();
        let preview = preview_template(&app, empty.clone(), preset, location)
            .await
            .unwrap();
        assert_eq!(preview.configuration.machine.unwrap().id, "blast-furnace");
        let now = preview_request(state, project, target);
        assert_eq!(empty.revision, now.revision);
        for (edit, valid) in [
            (
                serde_json::json!({"select":{"role":"recipe","value":{"id":"reduce-iron-chloride","quality":"normal"}}}),
                true,
            ),
            (
                serde_json::json!({"select":{"role":"machine","value":{"id":"stone-furnace","quality":"normal"}}}),
                false,
            ),
        ] {
            let message = serde_json::json!({
                "scope":"edit", "action":{
                    "project":project, "target":target,
                    "action":{"mechanic":{"mechanic":mechanic,"action":edit}}
                }
            });
            if !valid {
                use metatorio_runtime::validate::{MechanicOptions, MechanicPicker};
                let machine = MechanicPicker::Prototype(metatorio_runtime::PrototypeRole::Machine);
                assert!(
                    mechanic_options(&app, empty.clone(), PickerTarget::Row(mechanic), machine)
                        .await
                        .is_err()
                );
                let current = preview_request(state, project, target);
                let offered = mechanic_options(&app, current, PickerTarget::Row(mechanic), machine)
                    .await
                    .unwrap();
                assert_eq!(offered, conditional);
                assert_eq!(
                    offered,
                    Some(MechanicOptions::Prototype {
                        role: metatorio_runtime::PrototypeRole::Machine,
                        inherited_name: None,
                        names: vec!["blast-furnace".into()]
                    })
                );
            }
            let before = state.runtime.lock().unwrap().state().read_snapshot();
            let result = dispatch(&app, serde_json::from_value(message).unwrap()).await;
            let runtime = state.runtime.lock().unwrap();
            if valid {
                assert!(result.unwrap().changed);
            } else {
                let issue = result.unwrap_err();
                assert!(issue.message.contains("流体输入"), "{issue:?}");
                assert!(before.is_current(runtime.state()));
            }
            let scope = runtime.state().read_scope(project, target).unwrap();
            let row = scope.row(0);
            assert_eq!(row.id, mechanic);
            let selected = row.content;
            assert_eq!(
                selected.kind,
                metatorio_runtime::document::MechanicKind::Recipe
            );
            assert_eq!(selected.machine.unwrap().id, "blast-furnace");
        }
    }
}

#[tokio::test]
async fn concurrent_file_opens_are_deduplicated_and_save_as_updates_origin() {
    let host = file_host();
    let app: Arc<dyn FactorioHost> = host.clone();
    let file = host.dir.path().join("p.metatorio");
    std::fs::write(
        &file,
        serde_json::to_vec(&AppDocument {
            projects: vec![fixture_project(1)],
            ..Default::default()
        })
        .unwrap(),
    )
    .unwrap();
    let path = file.to_string_lossy().into_owned();
    let (a, b) = tokio::join!(
        open_project_file(&app, path.clone()),
        open_project_file(&app, path.clone())
    );
    let (a, b) = (a.unwrap(), b.unwrap());
    assert_eq!(a.projects, b.projects);
    assert_ne!(a.reused, b.reused);
    let new_file = host.dir.path().join("saved-as.metatorio");
    persist_project(
        &app,
        a.projects[0],
        SaveTo::As(new_file.to_string_lossy().into()),
    )
    .await
    .unwrap();
    assert!(
        open_project_file(&app, new_file.to_string_lossy().into())
            .await
            .unwrap()
            .reused
    );
    assert!(!open_project_file(&app, path).await.unwrap().reused);
    assert_eq!(disk_name(&new_file), "p1");
}

/// 机制流（MCP `get_planning_state {mechanic}` 与 GUI 机制卡读的同一份）的语义：
/// **系数 = 1 时每秒**的产/耗。用演示 dump（2 铁板 → 1 铁齿轮）断言两件事：
/// 比率必须与配方一致；速率必须带上机器速度（`assembling-machine-1` 速度 0.5、
/// 铁齿轮 0.5 s/个 → 1 个/秒）。速率写死数字会把「机器速度没生效」这种错也一起
/// 写进期望值里，所以这里断言的是**语义**。
#[test]
fn mechanic_flow_reports_recipe_rates_at_coefficient_one() {
    let dump: serde_json::Value = serde_json::from_str(DEMO_DUMP).expect("内置示例 dump");
    let mut runtime = Runtime::new();
    runtime
        .install_context(
            "demo".to_string(),
            PrototypeStore::load(&dump).expect("加载内置示例 dump"),
        )
        .unwrap();
    runtime.set_active_context(Some("demo".to_string()));
    runtime
        .dispatch(AppMessage::Application(ApplicationAction::NewProject {
            name: "p".to_string(),
        }))
        .unwrap();
    let project = runtime.state().project_rows().next().unwrap().id();
    runtime
        .dispatch(AppMessage::Project {
            project,
            action: ProjectAction::AddFactory {
                name: "f".to_string(),
            },
        })
        .unwrap();
    let (factory, _) = runtime
        .state()
        .read_project(project)
        .unwrap()
        .factories()
        .next()
        .unwrap();
    runtime
        .dispatch(AppMessage::edit(
            project,
            factory,
            NewMechanic::new(metatorio_runtime::document::MechanicKind::Recipe).at(None),
        ))
        .unwrap();
    let mechanic = runtime
        .state()
        .read_scope(project, factory)
        .unwrap()
        .row_id(0)
        .unwrap();
    for action in [
        MechanicAction::Select(metatorio_runtime::SelectionEdit::Recipe(
            IdWithQuality::new("iron-gear-wheel", "normal"),
        )),
        MechanicAction::Select(metatorio_runtime::SelectionEdit::Machine(
            IdWithQuality::new("assembling-machine-1", "normal"),
        )),
    ] {
        runtime
            .dispatch(AppMessage::edit(
                project,
                factory,
                ScopeAction::Mechanic { mechanic, action },
            ))
            .unwrap();
    }

    let snapshot = runtime
        .solve_snapshot_inputs(project, factory)
        .expect("求解快照");
    let flow = mechanic_flow_from_snapshot(&snapshot, mechanic).expect("机制流");
    let amount = |id: &str| {
        flow.iter()
            .find(|(flow, _)| flow.flow == DualVar::item(IdWithQuality::new(id, "normal")))
            .map(|(_, amount)| *amount)
    };
    let iron = amount("iron-plate").expect("消耗铁板");
    let gear = amount("iron-gear-wheel").expect("产出铁齿轮");
    // 约定：正数产出、负数消耗（MCP 层负责拆成 inputs / outputs 的正数）。
    assert!(iron < 0.0 && gear > 0.0, "{flow:?}");
    assert!(
        (iron.abs() / gear - 2.0).abs() < 1e-9,
        "比率应与配方一致（2 铁板 : 1 铁齿轮）：{flow:?}"
    );
    assert!(
        (gear - 1.0).abs() < 1e-9,
        "速率应带上机器速度（速度 0.5 × 0.5 s/个）：{flow:?}"
    );
}

fn write_test_icon(game: &Path, name: &str) -> Vec<u8> {
    let source = game.join("data/base").join(name);
    std::fs::create_dir_all(source.parent().unwrap()).unwrap();
    let png = metatorio_icons::Rgba8::from_pixels(64, 64, [37, 131, 209, 255].repeat(64 * 64))
        .encode_png()
        .unwrap();
    std::fs::write(source, &png).unwrap();
    png
}

/// 在独立的游戏数据目录中验证注册、渲染与旧图标缓存失效。
#[test]
fn context_registration_renders_icons_without_running_the_game() {
    let root = tempfile::tempdir().unwrap();
    let game = root.path().join("game");
    write_test_icon(&game, "graphics/icons/iron-plate.png");
    let dump = serde_json::json!({
        "item": {
            "iron-plate": {
                "type": "item",
                "name": "iron-plate",
                "icon": "__base__/graphics/icons/iron-plate.png"
            }
        }
    });
    let raw = serde_json::to_vec(&dump).unwrap();
    let state = FactorioEditor::default();
    state.contexts.lock().unwrap().dir = root.path().join("contexts");
    let (info, needs_icons) = register_context_files(
        &state,
        "test".to_string(),
        Some("2.1.17".to_string()),
        vec![ModEntry {
            name: "quality".to_string(),
            version: "2.1.17".to_string(),
        }],
        &raw,
        None,
        &IconSource::Render {
            game_root: game.clone(),
            mod_dir: None,
        },
    )
    .expect("注册上下文");
    assert!(needs_icons, "新上下文必须要求渲染图标");
    let id = info.id;
    let icon_root = {
        let registry = state.contexts.lock().expect("contexts 锁");
        registry.icon_root(&id)
    };
    assert!(icon_root.is_dir(), "注册时应建出图标目录");

    // 报告校验写入独立目录，以免直接渲染掩盖注册阶段漏写的图标。
    let probe = root.path().join("probe");
    let (report, utility) = render_icons_into(&raw, &probe, &game, None).expect("渲染图标");
    assert_eq!(report.written, 1, "{report:?}");
    assert_eq!(report.failed(), 0, "{report:?}");
    let check_icon = || {
        let bytes = state
            .documents()
            .asset(
                metatorio_runtime::factorio::ID,
                &id,
                &metatorio_games::AssetKey::new("item", "iron-plate"),
            )
            .unwrap()
            .expect("读渲染结果");
        let image = metatorio_icons::Rgba8::decode_png(&bytes).expect("解码渲染结果");
        assert_eq!((image.width, image.height), (64, 64));
        assert_eq!(image.pixels.len(), 64 * 64 * 4);
        assert!(
            image
                .pixels
                .chunks_exact(4)
                .all(|rgba| rgba == [37, 131, 209, 255])
        );
    };
    check_icon();
    // 这份最小 dump 里没有 `utility-sprites`：如实报「没得画」，不是失败。
    assert_eq!(utility.written, 0, "{utility:?}");
    assert_eq!(utility.total, 0, "{utility:?}");
    // 渲染完会写下布局版本标记：布局口径变了才认得出旧缓存。
    assert_eq!(read_layout_marker(&icon_root), Some(ICON_LAYOUT_VERSION));

    // 旧布局的缓存：往图标目录塞一个「按原型 type 命名」的假目录 + 旧版本标记，
    //     重新注册必须要求**重渲染**，并且把旧目录丢掉（否则前端永远取不到图标）。
    std::fs::create_dir_all(icon_root.join("module")).unwrap();
    std::fs::write(icon_root.join("module/speed-module.png"), b"stale").unwrap();
    std::fs::write(icon_root.join("item/iron-plate.png"), b"stale").unwrap();
    std::fs::write(icon_root.join(".layout"), b"1\n").unwrap();
    let (_, needs_icons) = register_context_files(
        &state,
        "test".to_string(),
        Some("2.1.17".to_string()),
        Vec::new(),
        &raw,
        None,
        &IconSource::Render {
            game_root: game.clone(),
            mod_dir: None,
        },
    )
    .expect("重新注册");
    assert!(needs_icons, "布局版本不符必须重新渲染");
    assert!(!icon_root.join("module").exists(), "旧布局的目录要被丢掉");
    check_icon();
}

#[test]
fn incomplete_icon_cache_retries_and_tile_catalog_reads_generated_pngs() {
    let root = tempfile::tempdir().unwrap();
    let game = root.path().join("game");
    let base = game.join("data/base");
    let png = write_test_icon(&game, "good.png");
    let dump = serde_json::json!({
        "item": {"good": {"icon": "__base__/good.png"}, "recover": {"icon": "__base__/recover.png"}},
        "tile": {"water": {"variants": {"main": [{"picture": "__base__/good.png", "size": 1, "scale": 0.5}]}}}
    });
    let raw = serde_json::to_vec(&dump).unwrap();
    let state = FactorioEditor::default();
    state.contexts.lock().unwrap().dir = root.path().join("contexts");
    let source = IconSource::Render {
        game_root: game.clone(),
        mod_dir: None,
    };
    let register = || {
        register_context_files(
            &state,
            "retry".into(),
            None,
            Vec::new(),
            &raw,
            None,
            &source,
        )
        .unwrap()
    };
    let (info, needed) = register();
    let id = info.id;
    assert!(needed);
    let icons = state.contexts.lock().unwrap().icon_root(&id);
    let probe = root.path().join("probe");
    let report = || render_icons_into(&raw, &probe, &game, None).unwrap().0;
    assert_eq!(report().missing_source, 1);
    assert!(icons.join(".incomplete").is_file());
    assert_eq!(read_layout_marker(&icons), Some(ICON_LAYOUT_VERSION));
    assert!(register().1, "部分缺图必须重试");
    assert!(icons.join("item/good.png").is_file(), "重试前保留可用图标");
    let store = PrototypeStore::load(&dump).unwrap();
    let catalog = catalog_index_from_store(&store, &HashMap::new());
    let tile = catalog
        .iter()
        .find(|entry| entry.kind == "tile" && entry.name == "water")
        .unwrap();
    assert_eq!(tile.icon_type, "tile");
    let load = |kind: &str, name: &str| {
        state
            .documents()
            .asset(
                metatorio_runtime::factorio::ID,
                &id,
                &metatorio_games::AssetKey::new(kind, name),
            )
            .unwrap()
    };
    assert!(load(&tile.icon_type, &tile.name).is_some());
    // 缺文件变成损坏文件仍需重试；之后修复，不改变 dump/id 也能补齐。
    std::fs::write(base.join("recover.png"), b"bad png").unwrap();
    assert_eq!(report().decode_failed, 1);
    assert!(register().1);
    assert!(load("item", "recover").is_none());
    std::fs::write(base.join("recover.png"), &png).unwrap();
    let report = report();
    assert_eq!(report.missing_source + report.decode_failed, 0);
    let (repaired, refreshed) = register();
    assert!(refreshed);
    assert_eq!(repaired.id, id);
    assert!(!icons.join(".incomplete").exists());
    assert!(!register().1, "补齐后应复用完整缓存");
    assert!(load("item", "recover").is_some());
}

/// 导出时启用的 mod：只收 `mod-list.json` 里 enabled 的（去掉 `base`），
/// 版本从 `info.json` 读；名字对不上就留空串（不猜版本）。
#[test]
fn enabled_mods_filters_mod_list_and_reads_versions() {
    let root = tempfile::tempdir().unwrap();
    let mods = root.path().join("mods");
    std::fs::create_dir_all(mods.join("quality")).unwrap();
    std::fs::create_dir_all(mods.join("disabled-mod")).unwrap();
    std::fs::write(
        mods.join("mod-list.json"),
        r#"{"mods":[
                {"name":"base","enabled":true},
                {"name":"quality","enabled":true},
                {"name":"disabled-mod","enabled":false},
                {"name":"ghost-mod","enabled":true}
            ]}"#,
    )
    .unwrap();
    std::fs::write(
        mods.join("quality").join("info.json"),
        r#"{"name":"quality","version":"2.1.17"}"#,
    )
    .unwrap();
    std::fs::write(
        mods.join("disabled-mod").join("info.json"),
        r#"{"name":"disabled-mod","version":"1.0.0"}"#,
    )
    .unwrap();

    let mods = enabled_mods(Some(&mods));
    // `disabled-mod` 没启用不出现；`ghost-mod` 虽然启用但文件不在（游戏也不会加载它）
    // → 不记；`base` 不算 mod。
    assert_eq!(
        mods,
        vec![ModEntry {
            name: "quality".to_string(),
            version: "2.1.17".to_string(),
        }]
    );
    // `None` = 这次导出**不加载 mod**（原版 + DLC）：必须是空表，不许去猜 `<游戏>/mods`。
    assert!(enabled_mods(None).is_empty());
}

/// 本地化 key：`planet` 的汉化在 `space-location` 段（游戏就是这么存的），
/// 品质、物品、流体直接用同名 section；机器的派生 kind 回退到 `entity`。
#[test]
fn localized_name_maps_planet_to_space_location() {
    let mut map = HashMap::new();
    map.insert("space-location/nauvis".to_string(), "新地星".to_string());
    map.insert("quality/uncommon".to_string(), "精良".to_string());
    map.insert("entity/beacon".to_string(), "插件塔".to_string());
    map.insert("item/speed-module".to_string(), "速度插件".to_string());

    // 星球：索引里的 kind 是 planet，汉化在 space-location
    assert_eq!(localized_name(&map, "planet", "nauvis"), "新地星");
    // 品质：section 同名，直接命中
    assert_eq!(localized_name(&map, "quality", "uncommon"), "精良");
    // 机器的派生 kind 回退到 entity；插件回退到 item
    assert_eq!(localized_name(&map, "machine", "beacon"), "插件塔");
    assert_eq!(localized_name(&map, "module", "speed-module"), "速度插件");
    // 查不到 → 空串（调用方显示原 id）
    assert_eq!(localized_name(&map, "item", "nope"), "");
}

/// 上下文元数据：旧缓存（只有 `source`，没有 `game_version`/`mods`）必须照常载入；
/// 新缓存把「游戏版本 + 启用的 mod」写全；两者都不记路径。
#[test]
fn context_manifest_records_mods_and_tolerates_old_caches() {
    // 旧格式（历史上写的是 `source: "exe: …"`）：不能因为多了/少了字段就载不进来。
    let old: ContextMeta = serde_json::from_str(
            r#"{"id":"hash-a","name":"vanilla-2.1","source":"exe: D:\\game\\factorio.exe","created_at":1}"#,
        )
        .expect("旧缓存要能载入");
    assert_eq!(old.game_version, None);
    assert!(old.mods.is_empty());

    // 新格式：版本 + 启用的 mod 逐条记录，路径不出现。
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("context.json");
    let meta = ContextMeta {
        id: "hash-b".to_string(),
        profile: None,
        name: "py".to_string(),
        created_at: 2,
        game_version: Some("2.1.17".to_string()),
        mods: vec![
            ModEntry {
                name: "pyalienlife".to_string(),
                version: "3.1.0".to_string(),
            },
            ModEntry {
                name: "space-age".to_string(),
                version: String::new(),
            },
        ],
    };
    write_manifest(&path, &meta).unwrap();
    let raw: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert!(
        raw.get("source").is_none(),
        "元数据里不该再有路径字段：{raw}"
    );
    let back = read_manifest(&path).expect("读回");
    assert_eq!(back.game_version.as_deref(), Some("2.1.17"));
    assert_eq!(back.mods, meta.mods);
}

/// 上下文删除的引用守卫：只有 `context_id` 精确等于目标 id 的项目才算引用；
/// `None`（跟随激活上下文）不算引用。GUI 命令与消息层共用它，避免 agent 走
/// dispatch 时能删掉正在被引用的上下文。
#[test]
fn context_reference_guard_is_exact() {
    let mut document = AppDocument::default();
    let pinned = metatorio_runtime::document::ProjectDocument {
        context_id: Some("hash-a".to_string()),
        ..Default::default()
    };
    let follows_active = metatorio_runtime::document::ProjectDocument {
        context_id: None,
        ..Default::default()
    };
    document.projects.push(pinned);
    document.projects.push(follows_active);

    let state = metatorio_runtime::RuntimeState::new(document).unwrap();
    assert!(context_referenced(&state, "hash-a"));
    assert!(!context_referenced(&state, "hash-b"));
    assert!(!context_referenced(&state, ""));
}

/// `list_prototypes` 的过滤契约：kind 精确、名字大小写不敏感、同时匹配
/// 本地化名；两个条件都不给时返回全部（工具只负责过滤，不做截断）。
#[test]
fn index_entry_filter_matches_kind_and_name() {
    let entry = |kind: &str, name: &str, localized: &str| IndexEntry {
        kind: kind.to_string(),
        name: name.to_string(),
        localized_name: localized.to_string(),
        ..Default::default()
    };
    let entries = vec![
        entry("item", "iron-plate", "铁板"),
        entry("item", "iron-gear-wheel", "铁齿轮"),
        entry("recipe", "iron-gear-wheel", "铁齿轮"),
        entry("fluid", "water", "水"),
    ];

    let names = |filtered: &[&IndexEntry]| {
        filtered
            .iter()
            .map(|entry| (entry.kind.clone(), entry.name.clone()))
            .collect::<Vec<_>>()
    };

    // 无过滤 → 全部
    assert_eq!(filter_index_entries(&entries, None, None).len(), 4);
    // kind 精确：recipe 不会连带 item
    assert_eq!(
        names(&filter_index_entries(&entries, Some("recipe"), None)),
        vec![("recipe".to_string(), "iron-gear-wheel".to_string())]
    );
    // 名字子串：大小写不敏感
    assert_eq!(filter_index_entries(&entries, None, Some("IRON-")).len(), 3);
    // 本地化名也参与匹配
    assert_eq!(
        names(&filter_index_entries(&entries, None, Some("水"))),
        vec![("fluid".to_string(), "water".to_string())]
    );
    // 两个条件叠加
    assert_eq!(
        names(&filter_index_entries(
            &entries,
            Some("item"),
            Some("iron-plate")
        )),
        vec![("item".to_string(), "iron-plate".to_string())]
    );
}

/// 测试用目录条目（只填与匹配相关的字段）。
fn index_entry(kind: &str, name: &str, localized: &str) -> IndexEntry {
    IndexEntry {
        kind: kind.to_string(),
        name: name.to_string(),
        localized_name: localized.to_string(),
        ..Default::default()
    }
}

#[test]
fn auxiliary_names_keep_categories_separate_and_only_export_display_sections() {
    let locale: HashMap<String, String> = [
        ("item-group/logistics", "物流"),
        ("item-subgroup/belts", "传送带"),
        ("fuel-category/chemical", "[color=red]化学燃料[/color]"),
        ("module-category/speed", "速度"),
        ("recipe-category/crafting", "制造"),
        ("resource-category/solid", "固体矿物"),
        ("surface-property/pressure", "气压"),
        ("space-location/edge", "边缘"),
        ("airborne-pollutant/pollution", "污染"),
        ("virtual-signal/signal-A", "信号 A"),
        ("item/chemical", "同名物品"),
        ("unrelated/secret", "其他文本"),
        ("fuel-category/empty", ""),
    ]
    .into_iter()
    .map(|(key, value)| (key.into(), value.into()))
    .collect();
    let names = auxiliary_names(&locale);
    assert_eq!(names.len(), 10);
    assert_eq!(
        names["fuel-category/chemical"],
        "[color=red]化学燃料[/color]"
    );
    assert_eq!(names["item-subgroup/belts"], "传送带");
    assert!(!names.contains_key("item/chemical"));
    assert!(!names.contains_key("fuel-category/empty"));
}

#[test]
fn recipe_condition_labels_are_localized_without_changing_prototype_constraints() {
    let dump = serde_json::json!({"recipe": {"test": {
        "surface_conditions": [{"property": "pressure", "min": 10}, {"property": "custom", "max": 50}]
    }}});
    let state = FactorioEditor::default();
    let dir = tempfile::tempdir().unwrap();
    state.contexts.lock().unwrap().dir = dir.path().join("contexts");
    let locale = serde_json::json!({
        "surface-property/pressure": "[color=red]气压[/color]",
        "item/custom": "同名物品",
    });
    let (context, _) = register_context_files(
        &state,
        "test".into(),
        None,
        Vec::new(),
        &serde_json::to_vec(&dump).unwrap(),
        Some(&serde_json::to_vec(&locale).unwrap()),
        &IconSource::None,
    )
    .unwrap();
    let detail = prototype_detail(
        &state,
        context.id.clone(),
        "recipe".into(),
        "test".into(),
        None,
    )
    .unwrap()
    .unwrap();
    assert_eq!(detail.surface_conditions, ["气压: ≥ 10", "custom: ≤ 50"]);
    let runtime = state.runtime.lock().unwrap();
    let record = runtime
        .context_store_by_id(&context.id)
        .unwrap()
        .get(PrototypeGroup::Recipe, "test")
        .unwrap();
    assert_eq!(
        record
            .component::<RecipeComponent>()
            .unwrap()
            .surface_conditions[0]
            .property,
        "pressure"
    );
}

#[test]
fn rich_text_search_uses_visible_words_and_keeps_raw_labels() {
    let raw = "[color=#FF4040]量[/color][color=#FFA020]子[/color]点催化剂";
    let entries = vec![
        index_entry("item", "quantum-dot-catalyst", raw),
        index_entry("item", "iron-plate", "铁板"),
        index_entry("item", "reference", "[item=iron-plate]催化剂"),
    ];
    for query in ["量子点催化剂", "[font=default-bold]量子点催化剂[/font]"] {
        let result = resolve_index_entry(&entries, query, 10);
        assert_eq!(result.exact.len(), 1);
        assert_eq!(result.exact[0].localized_name, raw);
        assert_eq!(result.exact[0].name, "quantum-dot-catalyst");
    }
    for query in ["量子点", "ＱＵＡＮＴＵＭ＿ＤＯＴ", "铁板催化剂"] {
        assert_eq!(
            filter_index_entries(&entries, Some("item"), Some(query)).len(),
            1,
            "{query}"
        );
    }
    assert_eq!(
        resolve_index_entry(&entries, "铁板催化剂", 10).exact[0].name,
        "reference"
    );
    let typo = resolve_index_entry(&entries, "量子点催化济", 10);
    assert_eq!(typo.typo_suggestion.unwrap().name, "quantum-dot-catalyst");
    for query in ["FF4040", "FFA020", "[color=red][/color]"] {
        assert!(
            filter_index_entries(&entries, None, Some(query)).is_empty(),
            "{query}"
        );
    }
}

/// 名字解析的两个方向共用排序规则：精确优先，跨组同名保留，截断如实上报。
#[test]
fn resolve_index_entry_handles_both_directions() {
    let entries = vec![
        index_entry("item", "iron-plate", "铁板"),
        index_entry("recipe", "iron-plate", "铁板"),
        index_entry("item", "iron-stick", "铁棒"),
        index_entry("item", "iron-plate-long", "铁板条"),
        index_entry("fluid", "water", "水"),
        index_entry("item", "no-translation", ""),
    ];

    // 方向一：id → 本地化名。同名跨组（item/recipe）都要返回，且都是精确命中。
    // `iron-plate-long` 会作为「id 前缀」进入模糊结果（有意如此：id 也只记得
    // 前半截时仍能找回来），所以这里只钉精确组。
    let by_name = resolve_index_entry(&entries, "iron-plate", 8);
    assert_eq!(by_name.exact.len(), 2, "item 与 recipe 都应返回");
    assert!(
        by_name
            .exact
            .iter()
            .all(|hit| hit.localized_name == "铁板" && hit.matched_by == "name-exact")
    );
    assert!(
        by_name
            .partial
            .iter()
            .any(|hit| hit.name == "iron-plate-long" && hit.matched_by == "name-prefix"),
        "{:?}",
        by_name.partial
    );

    // 方向二：口述名 → id。
    let by_localized = resolve_index_entry(&entries, "铁板", 8);
    assert_eq!(by_localized.exact.len(), 2);
    assert!(
        by_localized
            .exact
            .iter()
            .all(|hit| hit.name == "iron-plate" && hit.matched_by == "localized-exact")
    );
    assert!(
        by_localized
            .partial
            .iter()
            .any(|hit| hit.name == "iron-plate-long"),
        "「铁板条」应与「铁板」区分开：只出现在模糊结果里"
    );

    // 大小写不敏感（口述名多半是中文，但 id 会被随手打成大写）。
    assert_eq!(
        resolve_index_entry(&entries, "IRON-PLATE", 8).exact.len(),
        2
    );

    // 模糊排序 + 确定性：全是 name-prefix 时，按本地化名长度再按名字排序。
    let partial = resolve_index_entry(&entries, "iron", 8).partial;
    assert_eq!(
        partial
            .iter()
            .map(|hit| hit.name.as_str())
            .collect::<Vec<_>>(),
        vec![
            "iron-plate",      // item（铁板）
            "iron-plate",      // recipe（同名同长，保持索引顺序）
            "iron-stick",      // 铁棒
            "iron-plate-long", // 铁板条
        ]
    );
    assert!(partial.iter().all(|hit| hit.matched_by == "name-prefix"));

    // 截断要如实上报：命中 4 条、只取 2 条。
    let truncated = resolve_index_entry(&entries, "iron", 2);
    assert_eq!(truncated.partial.len(), 2);
    assert_eq!(truncated.partial_matched, 4);

    // 空/空白查询不匹配任何东西（否则 `contains("")` 会把全库倒出来）。
    for query in ["", "   "] {
        let empty = resolve_index_entry(&entries, query, 8);
        assert!(empty.exact.is_empty() && empty.partial.is_empty());
        assert_eq!(empty.partial_matched, 0);
    }

    // 无翻译的条目不会因为「本地化名为空」而被误命中。
    assert!(
        resolve_index_entry(&entries, "no-translation", 8)
            .exact
            .len()
            == 1
    );
}

/// 分隔符归一化：`-` / `_` / 空白（含全角、Unicode 破折号）在比较时等同，
/// 因此 `processing unit` / `processing_unit` / `PROCESSING-UNIT` 都能命中
/// `processing-unit`——同一件事在群里会被写成三种样子。
#[test]
fn resolve_index_entry_ignores_separators() {
    let entries = vec![
        index_entry("item", "processing-unit", "处理器"),
        index_entry("item", "processing-unit-2", "处理器2"),
        index_entry("fluid", "sulfuric-acid", "硫酸"),
    ];

    for query in [
        "processing unit",
        "processing_unit",
        "PROCESSING-UNIT",
        "  processing   unit  ",
        "processing\u{2011}unit", // Unicode 连字符
        "processing\u{ff0d}unit", // 全角连字符
    ] {
        let resolved = resolve_index_entry(&entries, query, 8);
        assert_eq!(
            resolved.exact.len(),
            1,
            "`{query}` 应精确命中 processing-unit：{:?}",
            resolved
        );
        assert_eq!(resolved.exact[0].name, "processing-unit");
        assert_eq!(resolved.exact[0].matched_by, "name-exact");
    }

    // 带序号的名字同样能被「用空格念出来」的写法找到。
    let numbered = resolve_index_entry(&entries, "processing unit 2", 8);
    assert_eq!(numbered.exact.len(), 1);
    assert_eq!(numbered.exact[0].name, "processing-unit-2");

    // 反方向：本地化名里的空格也归一化。
    let with_space = vec![index_entry("item", "weird-item", "奇怪 物品")];
    let resolved = resolve_index_entry(&with_space, "奇怪物品", 8);
    assert_eq!(resolved.exact.len(), 1, "本地化名里的空格应被忽略");
}

/// 打字错误候选：只在精确与模糊都为空时计算，按编辑距离排序，并给出置信证据
/// ——**绝不替调用方选一个「最佳答案」**。
#[test]
fn resolve_index_entry_reports_typo_candidates_with_evidence() {
    let entries = vec![
        index_entry("item", "processing-unit", "处理器"),
        index_entry("item", "chemical-plant", "化工厂"),
    ];

    // 唯一且领先的错拼（漏一个字母 / 相邻换位）→ 给出高置信度建议。
    for query in ["procesing-unit", "processnig-unit"] {
        let resolved = resolve_index_entry(&entries, query, 8);
        assert!(resolved.exact.is_empty() && resolved.partial.is_empty());
        assert_eq!(resolved.typo_matched, 1, "`{query}`：{:?}", resolved.typo);
        assert_eq!(resolved.typo[0].name, "processing-unit");
        assert_eq!(resolved.typo[0].matched_by, "typo");
        assert_eq!(resolved.typo[0].distance, Some(1));
        assert_eq!(resolved.typo_best_distance, Some(1));
        assert_eq!(resolved.typo_best_name_count, 1);
        assert_eq!(
            resolved.typo_suggestion.map(|hit| hit.name),
            Some("processing-unit".to_string()),
            "唯一最接近的候选应作为高置信度建议给出"
        );
    }

    // 同名跨组（item + recipe）**不算歧义**：名字确定，只是 kind 要调用方选。
    let same_name_two_kinds = vec![
        index_entry("item", "processing-unit", "处理器"),
        index_entry("recipe", "processing-unit", "处理器"),
    ];
    let same_name = resolve_index_entry(&same_name_two_kinds, "procesing-unit", 8);
    assert_eq!(same_name.typo_best_name_count, 1);
    assert_eq!(same_name.typo_matched, 2);
    assert!(
        same_name.typo_suggestion.is_some(),
        "同名跨组不该被判成歧义：{:?}",
        same_name.typo
    );

    // 更远的候选仍会列出（供人判断），但不会影响「最佳唯一」的结论。
    let with_numbers = vec![
        index_entry("item", "processing-unit", "处理器"),
        index_entry("item", "processing-unit-2", "处理器2"),
    ];
    let ranked = resolve_index_entry(&with_numbers, "procesing-unit", 8);
    assert_eq!(ranked.typo[0].name, "processing-unit");
    assert_eq!(ranked.typo_best_distance, Some(1));
    assert_eq!(ranked.typo_best_name_count, 1);
    assert!(ranked.typo.len() >= 2, "{:?}", ranked.typo);

    // 两个不同的名字同样接近（`-2` 与 `-3`）→ 不给建议，必须人工确认。
    let ambiguous_entries = vec![
        index_entry("item", "processing-unit-2", "处理器2"),
        index_entry("item", "processing-unit-3", "处理器3"),
    ];
    let ambiguous = resolve_index_entry(&ambiguous_entries, "processing-unit-4", 8);
    assert_eq!(ambiguous.typo.len(), 2, "{:?}", ambiguous.typo);
    assert_eq!(ambiguous.typo_best_distance, Some(1));
    assert_eq!(ambiguous.typo_best_name_count, 2);
    assert!(
        ambiguous.typo_suggestion.is_none(),
        "并列时不能给「高置信度建议」：{:?}",
        ambiguous.typo_suggestion
    );

    // 命中精确/模糊时不计算 typo：正常查询不被近似结果干扰。
    let normal = resolve_index_entry(&entries, "chemical-plant", 8);
    assert_eq!(normal.exact.len(), 1);
    assert!(normal.typo.is_empty() && normal.typo_best_distance.is_none());

    // 查询太短（≤2 字符）时不做错拼匹配：那时任何名字都「差不多」。
    let short = resolve_index_entry(&entries, "zz", 8);
    assert!(short.typo.is_empty());

    // 差距过大时不硬凑答案。
    let unrelated = resolve_index_entry(&entries, "uranium-enrichment", 8);
    assert!(
        unrelated.typo.is_empty(),
        "不该凑近似答案：{:?}",
        unrelated.typo
    );
}

/// 错拼候选对**中文名**同样有效——群里玩家报的是中文，`铁版` 应该能查到 `铁板`。
///
/// 以前这里有两个拉丁中心的假设，把中文名彻底挡在门外：
/// 1. 长度预筛拿 `candidate.len()`（UTF-8 **字节数**）对比 `needle_chars.len()`
///    （**字符数**）——`铁齿轮` 是 9 字节 / 3 字符，差距 6 直接超阈值，于是所有
///    非 ASCII 名字都被跳过，错拼匹配对中文**从未生效**；
/// 2. 门槛「3 个字符起」——`铁板` 只有两个字，却是一个完整的词。
#[test]
fn typo_candidates_work_for_cjk_names() {
    let entries = vec![
        index_entry("item", "iron-plate", "铁板"),
        index_entry("item", "steel-plate", "钢板"),
        index_entry("item", "iron-gear-wheel", "铁齿轮"),
    ];

    // 两个汉字打错一个：`铁版` → `铁板`（群里最典型的一幕）。`钢板` 有两处不同、
    // 距离 2，超出「2 字名」的阈值，所以这里是**唯一**候选 → 可以给高置信度建议。
    let resolved = resolve_index_entry(&entries, "铁版", 8);
    assert!(resolved.exact.is_empty() && resolved.partial.is_empty());
    assert_eq!(resolved.typo_best_distance, Some(1));
    assert_eq!(resolved.typo_best_name_count, 1, "{:?}", resolved.typo);
    assert_eq!(
        resolved.typo_suggestion.map(|hit| hit.name),
        Some("iron-plate".to_string()),
        "{:?}",
        resolved.typo
    );

    // 三个汉字打错一个：旧写法（字节长度预筛）在这里一条候选都给不出来。
    let resolved = resolve_index_entry(&entries, "铁齿抡", 8);
    assert_eq!(resolved.typo_best_distance, Some(1), "{:?}", resolved.typo);
    assert_eq!(
        resolved.typo_suggestion.map(|hit| hit.name),
        Some("iron-gear-wheel".to_string()),
        "{:?}",
        resolved.typo
    );

    // 单个汉字仍然太短：任何名字都「差不多」，不给候选。
    let short = resolve_index_entry(&entries, "铁", 8);
    assert!(short.typo.is_empty(), "{:?}", short.typo);
    // ASCII 两个字母同样太短（这条旧行为不能因为放宽中文而回退）。
    let short_ascii = resolve_index_entry(&entries, "zz", 8);
    assert!(short_ascii.typo.is_empty(), "{:?}", short_ascii.typo);
}

/// `list_prototypes` 的 `name_contains` 与名字解析共用同一套归一化。
#[test]
fn index_entry_filter_ignores_separators() {
    let entries = vec![
        index_entry("item", "processing-unit", "处理器"),
        index_entry("item", "iron-plate", "铁板"),
    ];
    let names = |filtered: Vec<&IndexEntry>| {
        filtered
            .into_iter()
            .map(|entry| entry.name.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        names(filter_index_entries(
            &entries,
            None,
            Some("processing unit")
        )),
        vec!["processing-unit".to_string()]
    );
    assert_eq!(
        names(filter_index_entries(&entries, None, Some("IRON_PLATE"))),
        vec!["iron-plate".to_string()]
    );
}

/// 命令汇总契约：求解产出取第一个、错误全部收集、命令按序序列化。
/// 这是「求解失败必须让 agent 看见」的实现基础。
#[tokio::test]
async fn run_commands_collects_errors_and_solve() {
    use metatorio_runtime::{SolveResult, message::RuntimeCommand};
    let commands = vec![
        RuntimeCommand::SaveProject {
            project: ProjectId(1),
        },
        RuntimeCommand::Recompute {
            project: ProjectId(1),
            target: FactoryId(2).into(),
        },
    ];
    let CommandResults {
        solve,
        errors,
        diagnostics,
        ..
    } = run_commands(&commands, |command| {
        let failed = matches!(command, RuntimeCommand::SaveProject { .. });
        async move {
            if failed {
                let mut diagnostic = metatorio_runtime::Diagnostic::new("test", "boom");
                diagnostic.flows.push(DualVar::heat().into());
                CommandOutcome::failed(diagnostic)
            } else {
                CommandOutcome::done(
                    ScopedSolution::detached(SolveResult {
                        revision: 0,
                        project: ProjectId(1),
                        scope: FactoryId(2).into(),
                        report: Default::default(),
                        status: SolveStatus::NotSolved {
                            reason: metatorio_runtime::solve::FailureReason::NotRun,
                            no_provider: Vec::new(),
                            no_consumer: Vec::new(),
                            description: "test".to_string(),
                        },
                    }),
                    SolveOrigin::capture(&Runtime::new(), ProjectId(1)),
                )
            }
        }
    })
    .await;

    assert!(solve.is_some(), "应保留求解产出");
    assert_eq!(errors, vec!["boom".to_string()], "错误必须被收集");
    assert_eq!(diagnostics[0].message, "boom");
    assert_eq!(
        diagnostics[0].flows,
        [metatorio_runtime::analysis::Resource::from(DualVar::heat())]
    );
    assert_eq!(
        serde_json::to_value(&commands).unwrap(),
        serde_json::json!([
            serde_json::json!({"save-project":{"project":1}}),
            serde_json::json!({"recompute":{"project":1,"target":2}}),
        ]),
        "失败与成功命令均按原顺序保留"
    );

    let mut sibling = solve;
    let primary = RuntimeCommand::Recompute {
        project: ProjectId(1),
        target: FactoryId(3),
    };
    let reply = run_commands(&[primary.clone(), commands[1].clone()], |command| {
        std::future::ready(if command == &primary {
            CommandOutcome::failed("failed to read universe".to_owned())
        } else {
            CommandOutcome::done(
                sibling.take().unwrap(),
                SolveOrigin::capture(&Runtime::new(), ProjectId(1)),
            )
        })
    })
    .await;
    assert!(sibling.is_none(), "the sibling still runs and can publish");
    assert!(
        reply.solve.is_none(),
        "the sibling cannot answer for the primary table"
    );
    assert_eq!(reply.errors, ["failed to read universe"]);
}

#[cfg(feature = "highs")]
#[derive(Default)]
struct DiagnosticHost {
    state: FactorioEditor,
    events: Mutex<Vec<(String, serde_json::Value)>>,
}
#[cfg(feature = "highs")]
impl FactorioHost for DiagnosticHost {
    fn state(&self) -> &FactorioEditor {
        &self.state
    }
    fn app_data_dir(&self) -> PathBuf {
        panic!("diagnostic publication accessed an application directory")
    }
    fn emit(&self, event: &str, payload: serde_json::Value) {
        self.events.lock().unwrap().push((event.into(), payload));
    }
}
#[cfg(feature = "highs")]
#[tokio::test]
async fn cleanup_and_plan_cannot_adopt_a_replacement_during_context_load() {
    let project = ProjectId(1);
    for command in [
        RuntimeCommand::Cleanup {
            project,
            target: FactoryId(2).into(),
            action: metatorio_runtime::message::CleanupAction::RemoveUnused,
        },
        RuntimeCommand::AutoPlan {
            project,
            target: metatorio_runtime::FactoryId(3).into(),
        },
    ] {
        let runtime = Runtime::from_document(AppDocument::from_projects(
            serde_json::from_value(serde_json::json!([{
                "id":1,"context_id":"late",
                "scopes":[{"id":2,"mechanics":[
                    {"id":7,"enabled":false,"mechanic":{"activity":{"type":"recipe"}}}
                ]},
                {"discover_sites":true,"id":3}]
            }]))
            .unwrap(),
        ))
        .unwrap();
        let concrete = Arc::new(DiagnosticHost {
            state: FactorioEditor::default().with_workspace(runtime).unwrap(),
            events: Mutex::default(),
        });
        let host: Arc<dyn FactorioHost> = concrete.clone();
        let state = host.state();
        let gate = state.context_loads.lock("late".to_owned()).await;
        // Poll synchronously up to the first catalog wait, without a
        // client-supplied guard, timers, a real dump or a disk write.
        let pending = execute_command(&host, state, &command);
        tokio::pin!(pending);
        tokio::select! {
            biased;
            _ = &mut pending => panic!("command did not wait for its catalog"),
            _ = std::future::ready(()) => {}
        }
        let old = {
            let mut runtime = state.runtime.lock().unwrap();
            let original = SolveOrigin::capture(&runtime, project);
            let replacement = runtime.state().clone();
            runtime.replace_workspace(replacement).unwrap();
            runtime
                .install_context(
                    "late".into(),
                    PrototypeStore::load(&serde_json::json!({})).unwrap(),
                )
                .unwrap();
            assert_ne!(original.workspace, runtime.workspace_id());
            assert_eq!(original.revision, runtime.state().revision());
            original
        };
        drop(gate);
        let outcome = pending.await;
        assert!(!outcome.changed && outcome.effect.is_none());
        assert_eq!(outcome.diagnostics.len(), 1);
        assert_eq!(outcome.diagnostics[0].code, "stale-edit");
        let runtime = state.runtime.lock().unwrap();
        assert_eq!(runtime.state().revision(), old.revision);
        assert!(runtime.state().history_status().workspace.undo.is_none());
        drop(runtime);
        let events = concrete.events.lock().unwrap();
        let (_, error) = events
            .iter()
            .find(|(event, _)| event == "solve-error")
            .unwrap();
        assert_eq!(error["session"], old.workspace.wire_session());
        assert_eq!(error["diagnostic"]["code"], "stale-edit");
        assert!(!events.iter().any(|(event, _)| event == "solve-result"));
    }
}

#[cfg(feature = "highs")]
#[tokio::test]
async fn a_delayed_failure_or_cancel_cannot_end_a_replacement_poll() {
    let mut runtime = Runtime::from_document(AppDocument::from_projects(
        serde_json::from_value(serde_json::json!([{
            "id":1, "context_id":"game", "scopes":[{"id":2},{"discover_sites":true,"id":3}]
        }]))
        .unwrap(),
    ))
    .unwrap();
    runtime
        .install_context(
            "game".into(),
            PrototypeStore::load(&serde_json::json!({})).unwrap(),
        )
        .unwrap();
    let host = Arc::new(DiagnosticHost {
        state: FactorioEditor::default().with_workspace(runtime).unwrap(),
        events: Mutex::default(),
    });
    let (p, f) = (ProjectId(1), FactoryId(2));
    let queue = || {
        let guard = host.state.runtime.lock().unwrap().edit_guard(p).unwrap();
        queued_auto_plan(host.clone(), f.into(), guard)
    };
    let old = queue();
    {
        let mut runtime = host.state.runtime.lock().unwrap();
        let replacement = runtime.state().clone();
        runtime.replace_workspace(replacement).unwrap();
    }
    let abandoned = queue();
    let current = queue();
    let universe = FactoryId(3);
    let guard = host.state.runtime.lock().unwrap().edit_guard(p).unwrap();
    let other = queued_auto_plan(host.clone(), universe, guard);
    // Drive the old, now stale request to completion after the new one
    // reserved its slot. No scheduling or timer assumptions.
    drop(abandoned);
    old.await;
    assert!(
        host.events.lock().unwrap().is_empty(),
        "a delayed job attributed progress or failure to the replacement"
    );
    assert!(matches!(
        &host.state.auto_plan_status(p, f.into()).unwrap().state,
        AutoPlanState::Running
    ));
    drop(current);
    assert!(
        matches!(&host.state.auto_plan_status(p, f.into()).unwrap().state, AutoPlanState::Failed(error) if error.code == "cancelled")
    );
    assert!(matches!(
        &host.state.auto_plan_status(p, universe).unwrap().state,
        AutoPlanState::Running
    ));
    drop(other);
    assert!(
        matches!(&host.state.auto_plan_status(p, universe).unwrap().state, AutoPlanState::Failed(error) if error.code == "cancelled")
    );
}

#[cfg(feature = "highs")]
#[tokio::test]
async fn autoplan_failure_emits_structured_flow_diagnostic() {
    let concrete = Arc::new(DiagnosticHost::default());
    let (project, factory) = {
        let mut runtime = concrete.state.runtime.lock().unwrap();
        runtime
            .install_context(
                "test".into(),
                PrototypeStore::load(&serde_json::from_str(DEMO_DUMP).unwrap()).unwrap(),
            )
            .unwrap();
        runtime.set_active_context(Some("test".into()));
        runtime
            .dispatch(AppMessage::Application(ApplicationAction::NewProject {
                name: "p".into(),
            }))
            .unwrap();
        let owner = runtime.state().project_rows().next().unwrap();
        let project = owner.id();
        let (factory, _) = owner.factories().next().unwrap();
        runtime
            .dispatch(AppMessage::Settings {
                project,
                target: None,
                action: SettingAction::replace::<fields::AllAccessible>(true),
            })
            .unwrap();
        runtime
            .dispatch(AppMessage::edit(
                project,
                factory,
                ScopeAction::Target(metatorio_runtime::TargetAction::add(
                    DualVar::item(IdWithQuality::new("iron-gear-wheel", "normal")),
                    1.0,
                )),
            ))
            .unwrap();
        (project, factory)
    };
    let host: Arc<dyn FactorioHost> = concrete.clone();
    let guard = host
        .state()
        .runtime
        .lock()
        .unwrap()
        .edit_guard(project)
        .unwrap();
    spawn_auto_plan(host, factory.into(), guard);
    let diagnostic = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            let poll = concrete
                .state
                .auto_plan_status(project, factory.into())
                .unwrap();
            if let AutoPlanState::Failed(diagnostic) = &poll.state {
                break diagnostic.clone();
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(diagnostic.code, "auto-plan-not-solved");
    assert!(
        diagnostic
            .no_provider
            .contains(&DualVar::item(IdWithQuality::new("iron-plate", "normal")).into())
    );
    let events = concrete.events.lock().unwrap();
    let (_, payload) = events
        .iter()
        .find(|(name, _)| name == "solve-error")
        .unwrap();
    assert_eq!(
        payload["session"],
        concrete
            .state
            .runtime
            .lock()
            .unwrap()
            .edit_guard(project)
            .unwrap()
            .session
    );
    assert_eq!(
        payload["context_generation"].as_u64(),
        concrete
            .state
            .runtime
            .lock()
            .unwrap()
            .context_generation(project)
    );
    assert_eq!(payload["target"], factory.0);
    assert_eq!(
        serde_json::from_value::<metatorio_runtime::Diagnostic>(payload["diagnostic"].clone())
            .unwrap(),
        diagnostic
    );
    assert!(!diagnostic.message.contains("Item("));
}

/// 品质上限自动提升必须看到**文档里显式引用的每一个品质**，包括那些
/// 「当前模型没用到」的字段（蓄电器品质）与容易漏掉的分支（太阳能、
/// 插件塔及其塔内插件）：漏掉就会让自动规划按过低的上限枚举品质，
/// 把用户显式选的更高品质设备静默降级。
#[test]
fn mechanic_quality_level_covers_every_quality_bearing_field() {
    let qualities: Vec<String> = ["normal", "uncommon", "rare", "epic", "legendary"]
        .iter()
        .map(|quality| quality.to_string())
        .collect();
    let q = |name: &str| IdWithQuality::new("thing", name);
    let level = |mechanic: &LocalActivity| {
        metatorio_runtime::state::mechanic_quality_level(&qualities, mechanic)
    };

    // 各机制主设备（含曾被 `_` 吞掉的 Solar）。
    assert_eq!(
        level(&LocalActivity::from(
            metatorio_core::process::offshore::Choice {
                machine: q("epic"),
                ..Default::default()
            }
        )),
        3
    );
    assert_eq!(
        level(&LocalActivity::tile_dispose(
            metatorio_core::TileDisposeMechanic {
                item: q("rare"),
                ..Default::default()
            }
        )),
        2
    );
    assert_eq!(
        level(&LocalActivity::boiler(metatorio_core::BoilerMechanic {
            boiler: q("normal"),
            fuel: Some(metatorio_core::Fuel::Item {
                item: q("legendary")
            }),
            ..Default::default()
        })),
        4
    );
    assert_eq!(
        level(&LocalActivity::solar(metatorio_core::SolarMechanic {
            solar_panel: q("legendary"),
            accumulator: q("normal"),
        })),
        4
    );
    assert_eq!(
        level(&LocalActivity::solar(metatorio_core::SolarMechanic {
            solar_panel: q("normal"),
            accumulator: q("rare"),
        })),
        2,
        "蓄电器品质同样要计入（它是文档里的显式选择）"
    );
    assert_eq!(
        level(&LocalActivity::reactor(metatorio_core::ReactorMechanic {
            reactor: q("epic"),
            ..Default::default()
        })),
        3
    );

    // 插件清单（recipe / mining）。
    let recipe_with_module = LocalActivity::recipe(metatorio_core::RecipeMechanic {
        recipe: q("normal"),
        machine: q("normal"),
        module_config: metatorio_core::ModuleConfig {
            modules: vec![q("uncommon")],
            beacons: Vec::new(),
        },
        ..Default::default()
    });
    assert_eq!(level(&recipe_with_module), 1);

    // 插件塔本体品质影响覆盖效率/耗电，塔内插件品质影响其效果——两者都要计入。
    let recipe_with_beacon = LocalActivity::recipe(metatorio_core::RecipeMechanic {
        recipe: q("normal"),
        machine: q("normal"),
        module_config: metatorio_core::ModuleConfig {
            modules: Vec::new(),
            beacons: vec![metatorio_core::BeaconConfig {
                beacon: q("epic"),
                modules: vec![(q("normal"), 1)],
                ..Default::default()
            }],
        },
        ..Default::default()
    });
    assert_eq!(level(&recipe_with_beacon), 3, "插件塔本体品质要计入");
    let recipe_with_beacon_module = LocalActivity::recipe(metatorio_core::RecipeMechanic {
        recipe: q("normal"),
        machine: q("normal"),
        module_config: metatorio_core::ModuleConfig {
            modules: Vec::new(),
            beacons: vec![metatorio_core::BeaconConfig {
                beacon: q("normal"),
                modules: vec![(q("legendary"), 2)],
                ..Default::default()
            }],
        },
        ..Default::default()
    });
    assert_eq!(level(&recipe_with_beacon_module), 4, "塔内插件品质要计入");

    // 没有品质字段的机制（流体燃料/流体热只有流体名）恒为 normal。
    assert_eq!(
        level(&LocalActivity::fluid_fuel(
            metatorio_core::FluidFuelMechanic {
                fluid: "steam".to_string(),
                ..Default::default()
            }
        )),
        0
    );
}

/// 游戏安装目录推断：`bin/x64/`、`bin/`、根目录三种布局都要命中，
/// 且返回的是 `data` 目录本身（read-data 的语义）；找不到时返回 None。
#[test]
fn factorio_data_dir_handles_common_layouts() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("install");
    std::fs::create_dir_all(root.join("data")).unwrap();
    let expected = root.join("data");
    let bin_x64 = root.join("bin").join("x64");
    std::fs::create_dir_all(&bin_x64).unwrap();
    let exe = bin_x64.join("factorio.exe");
    std::fs::write(&exe, b"").unwrap();
    assert_eq!(factorio_data_dir(&exe), Some(expected.clone()));

    let flat = root.join("bin").join("factorio");
    std::fs::write(&flat, b"").unwrap();
    assert_eq!(factorio_data_dir(&flat), Some(expected.clone()));

    let bare = root.join("factorio");
    std::fs::write(&bare, b"").unwrap();
    assert_eq!(factorio_data_dir(&bare), Some(expected));

    let elsewhere = dir.path().join("elsewhere");
    std::fs::create_dir_all(&elsewhere).unwrap();
    let stray = elsewhere.join("factorio");
    std::fs::write(&stray, b"").unwrap();
    assert_eq!(factorio_data_dir(&stray), None, "没有 data/ 时不应猜");
}

#[test]
fn empty_recipe_categories_default_to_crafting() {
    let recipe = RecipeComponent {
        categories: None,
        ..Default::default()
    };
    assert_eq!(effective_recipe_categories(&recipe), vec!["crafting"]);
    let recipe = RecipeComponent {
        categories: Some(vec!["smelting".to_string()]),
        ..Default::default()
    };
    assert_eq!(effective_recipe_categories(&recipe), vec!["smelting"]);
}

#[test]
fn empty_resource_category_defaults_to_basic_solid() {
    let resource = ResourceEntityComponent {
        category: String::new(),
        ..Default::default()
    };
    assert_eq!(effective_resource_category(&resource), "basic-solid");
    let resource = ResourceEntityComponent {
        category: "calcite".to_string(),
        ..Default::default()
    };
    assert_eq!(effective_resource_category(&resource), "calcite");
}
