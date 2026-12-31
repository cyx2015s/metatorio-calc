use super::*;

mod processes;
use metatorio_runtime::{
    AppDocument, AppMessage, ApplicationAction, HistoryAction, ScopeAction, SelectionEdit,
};

fn params<T: serde::de::DeserializeOwned>(json: Value) -> Parameters<T> {
    Parameters(serde_json::from_value(json).unwrap())
}

#[tokio::test]
async fn local_edit_preview_uses_the_published_row_and_never_commits_it() {
    use metatorio_runtime::{MechanicAction as Field, MechanicId, UniverseId};
    let _permit = GATE.acquire().await.unwrap();
    let mcp = handler(BASE);
    let state = mcp.host.state();
    let row = |module: &str, n| {
        json!({"type":"recipe",
            "recipe":IdWithQuality::from("iron-gear-wheel"),
            "machine":IdWithQuality::from("assembling-machine-3"),
            "module_config":{"modules":vec![IdWithQuality::from(module);n]}
        })
    };
    let project = ProjectId(1);
    let f = AnalysisScope::Factory(FactoryId(2));
    let u = AnalysisScope::Universe(UniverseId(2));
    let id = MechanicId(3);
    let machine = Field::Select(SelectionEdit::Machine("assembling-machine-2".into()));
    let recipe = Field::Select(SelectionEdit::Recipe("transport-belt".into()));
    let (view, guard) = {
        let mut rt = state.runtime.lock().unwrap();
        // Direct mount intentionally exercises matching numeric IDs. A
        // file import would reassign those collisions before the trial.
        let doc=AppDocument::from_projects(serde_json::from_value(json!([{
            "id":project,"context_id":"asset",
            "scopes":[{"factory":{"id":2,"mechanics":[{"id":id,"enabled":true,"mechanic":row("speed-module-3",4)}]}},
            {"universe":{"id":2,"mechanics":[{"id":id,"enabled":true,"mechanic":{
            "type":"local","location":{"kind":"planet","name":"nauvis"},"mechanic":row("productivity-module",1)}}]}}]
        }])).unwrap());
        rt.replace_workspace(metatorio_runtime::RuntimeState::new(doc).unwrap())
            .unwrap();
        assert_eq!(rt.state().read_scope(project, u).unwrap().row(0).id, id);
        (rt.state().read_snapshot(), rt.edit_guard(project).unwrap())
    };
    let message = |target: AnalysisScope, action: Field| {
        AppMessage::edit(
            project,
            target,
            ScopeAction::Mechanic {
                mechanic: id,
                action,
            },
        )
    };
    let trial = |target: AnalysisScope, action: &Field| {
        mcp.preview_local_edit(params(
            json!({"target":target,"mechanic":id,"action":action,"expected":guard}),
        ))
    };
    let first = payload(trial(f, &machine).await.unwrap());
    assert_eq!(first["removed_modules"], 2);
    assert_eq!(first["issues"], json!([]));
    let desktop =
        crate::app::preview_local_edit(&mcp.host, message(f, machine.clone()), guard.clone())
            .await
            .unwrap();
    assert_eq!(first, json!(desktop));
    assert_eq!(desktop.machine, Some("assembling-machine-2".into()));
    let second = payload(trial(u, &recipe).await.unwrap());
    assert_eq!(second["removed_modules"], 0);
    let issue = second["issues"][0].as_str().unwrap();
    assert!(
        issue.contains("transport-belt") && issue.contains("插件"),
        "{issue}"
    );
    assert!(
        trial(
            f,
            &Field::Select(SelectionEdit::Machine("solar-panel".into()))
        )
        .await
        .is_err()
    );
    assert!(
        crate::app::preview_local_edit(
            &mcp.host,
            AppMessage::edit(
                project,
                u,
                ScopeAction::SetName {
                    name: "invalid".into()
                }
            ),
            guard.clone()
        )
        .await
        .is_err()
    );
    {
        let mut rt = state.runtime.lock().unwrap();
        assert!(view.is_current(rt.state()));
        rt.dispatch_checked(&guard, message(f, machine.clone()))
            .unwrap();
        let new = rt
            .state()
            .read_scope(project, f)
            .unwrap()
            .row(0)
            .local()
            .unwrap();
        assert_eq!(new.machine, desktop.machine.as_ref());
        assert_eq!(new.modules.unwrap().modules.len(), 2);
    }
    let stale = trial(f, &machine).await.unwrap_err();
    assert_eq!(stale.data.unwrap()["code"], "stale-edit");
    // A different site with the same numeric identifiers was untouched.
    assert_eq!(payload(trial(u, &recipe).await.unwrap()), second);
    {
        let mut rt = state.runtime.lock().unwrap();
        rt.dispatch_checked(&guard, message(u, recipe.clone()))
            .unwrap();
        let actual = rt
            .machine_review_snapshot(project, u)
            .unwrap()
            .inspect()
            .unwrap();
        assert_eq!(actual.issues[0].diagnostic.message, issue);
        rt.undo().unwrap();
    }
    assert_eq!(
        trial(u, &recipe).await.unwrap_err().data.unwrap()["code"],
        "stale-edit"
    );
    let prior = {
        let mut rt = state.runtime.lock().unwrap();
        let fresh = rt.edit_guard(project).unwrap();
        rt.install_context("asset".into(), store(BASE).clone())
            .unwrap();
        fresh
    };
    let error = crate::app::preview_local_edit(&mcp.host, message(f, machine), prior)
        .await
        .unwrap_err();
    assert_eq!(error.code, "stale-edit");
}

#[tokio::test]
async fn mcp_history_cursor_pins_the_shared_stack_even_without_an_open_project() {
    let state = AppState::with_extensions(metatorio_bundle::BUNDLED.install().unwrap());
    // Restoring the focused factory schedules its ordinary solve as a follow-up.
    {
        let mut runtime = state.runtime.lock().unwrap();
        let store = PrototypeStore::load(&json!({"quality":{"normal":{"level":0}}})).unwrap();
        runtime.install_context("fixture".into(), store).unwrap();
        runtime.set_active_context(Some("fixture".into()));
    }
    let mcp = MetatorioMcp::for_tests(Arc::new(TestHost { state }));
    let index = || mcp.get_planning_state(params(json!({})));
    let send = |args| mcp.dispatch(params(args));
    let add =
        |name: &str| AppMessage::Application(ApplicationAction::NewProject { name: name.into() });
    let undo = json!({"scope":"history","action":{"project":null,"action":"undo"}});
    let redo = json!({"scope":"history","action":{"project":null,"action":"redo"}});
    payload(send(json!({"message":add("A")})).await.unwrap());
    let first = payload(index().await.unwrap());
    assert!(first["history"]["workspace"]["undo"].is_string());
    assert_eq!(first["history_cursor"]["revision"], first["revision"]);
    assert!(first["history_cursor"]["session"].is_string());

    // Another client publishes an unrelated project before we confirm.
    crate::app::dispatch(&mcp.host, add("B")).await.unwrap();
    let both = payload(index().await.unwrap());
    let project = payload(
        mcp.get_planning_state(params(json!({"project":both["projects"][0]["id"]})))
            .await
            .unwrap(),
    );
    let checked = |cursor: &Value| json!({"message":undo,"expected":cursor,"request_id":"undo-b"});
    for request in [
        checked(&first["history_cursor"]),
        checked(&project["edit_guard"]),
        json!({"message":add("wrong"),"expected":both["history_cursor"]}),
    ] {
        let error = send(request).await.unwrap_err();
        assert_eq!(error.data.unwrap()["code"], "stale-edit");
    }
    assert_eq!(payload(index().await.unwrap()), both);
    let request = checked(&both["history_cursor"]);
    let result = payload(send(request.clone()).await.unwrap());
    assert_eq!(result["changed"], true);
    assert_eq!(
        payload(send(request).await.unwrap())["idempotent_replay"],
        true
    );
    let again = payload(index().await.unwrap());
    assert_eq!(again["projects"], first["projects"]);
    assert_ne!(again["history_cursor"], first["history_cursor"]);

    // Omitting the cursor intentionally retains the original latest-entry action.
    payload(send(json!({"message":undo})).await.unwrap());
    let empty = payload(index().await.unwrap());
    assert_eq!(empty["projects"], json!([]));
    assert!(empty["history"]["workspace"]["redo"].is_string());
    {
        let mut runtime = mcp.host.state().runtime.lock().unwrap();
        let other = runtime.state().clone();
        runtime.replace_workspace(other).unwrap();
    }
    let mounted = payload(index().await.unwrap());
    assert_eq!(mounted["revision"], empty["revision"]);
    assert_ne!(mounted["history_cursor"], empty["history_cursor"]);
    let restore = |frame: &Value| send(json!({"message":redo,"expected":frame["history_cursor"]}));
    let stale = restore(&empty).await.unwrap_err();
    assert_eq!(stale.data.unwrap()["code"], "stale-edit");
    assert_eq!(payload(index().await.unwrap()), mounted);
    assert_eq!(payload(restore(&mounted).await.unwrap())["changed"], true);
    assert_eq!(
        payload(index().await.unwrap())["projects"],
        first["projects"]
    );
}

#[tokio::test]
async fn mcp_read_edit_retry_and_stale_undo_share_one_runtime_guard() {
    let _permit = GATE.acquire().await.unwrap();
    let mcp = handler(BASE);
    let host = &mcp.host;
    host.state().runtime.lock().unwrap().import_document_value(json!({
        "schema_version":{"game":"factorio","requires":["ordered-scopes"]},
        "projects":[{"id":1,"context_id":"asset",
            "scopes":[{"factory":{"id":2,"mechanics":[
                {"id":3, "enabled":true,"mechanic":{"type":"solar","solar_panel":{"id":"solar-panel","quality":"normal"},
                    "accumulator":{"id":"accumulator","quality":"normal"}}}
            ]}},
            {"universe":{"id":4}}]}]
    })).unwrap();
    let read = |request| mcp.get_planning_state(params(request));
    let project = payload(read(json!({"project":1})).await.unwrap());
    let guard = &project["edit_guard"];
    assert_eq!(guard["project"], 1);
    assert_eq!(guard["revision"], project["revision"]);
    assert!(guard["session"].is_string());
    assert!(guard["context_generation"].is_u64());
    for request in [
        json!({"project":1,"target":{"factory":2}}),
        json!({"project":1,"target":{"factory":2},"mechanic":3,"recompute":true}),
        json!({"project":1,"target":{"universe":4},"recompute":true}),
    ] {
        let result = payload(read(request).await.unwrap());
        assert_eq!(result["edit_guard"], *guard);
    }
    let message = AppMessage::edit(
        ProjectId(1),
        FactoryId(2),
        ScopeAction::SetName {
            name: "first".into(),
        },
    );
    let edit = |id: &str, expected: &Value| {
        mcp.dispatch(params(json!({
            "message":message, "expected":expected, "request_id":id,
        })))
    };
    let receipt = payload(edit("one", guard).await.unwrap());
    assert_eq!(receipt["changed"], true);
    let retry = payload(edit("one", guard).await.unwrap());
    assert_eq!(retry["idempotent_replay"], true);
    assert_eq!(retry["revision"], receipt["revision"]);

    // A desktop undo restores the exact displayed values. No old handle
    // can reclaim that row or clear redo. A failed claim can be retried.
    crate::app::dispatch(
        host,
        AppMessage::History {
            project: None,
            action: HistoryAction::Undo,
        },
    )
    .await
    .unwrap();
    let before = host.state().runtime.lock().unwrap().state().checkpoint();
    let conflict = edit("two", guard).await.unwrap_err();
    assert_eq!(conflict.data.unwrap()["code"], "stale-edit");
    assert_eq!(
        host.state().runtime.lock().unwrap().state().checkpoint(),
        before
    );
    let current = payload(
        read(json!({"project":1,"target":{"factory":2}}))
            .await
            .unwrap(),
    );
    assert_eq!(
        payload(edit("two", &current["edit_guard"]).await.unwrap())["changed"],
        true
    );
}

#[cfg(any(feature = "highs", feature = "microlp"))]
#[tokio::test]
async fn universe_mechanic_reads_match_full_preview_and_reject_late_catalog_changes() {
    use metatorio_runtime::{RuntimeState, UniverseId};
    let _permit = GATE.acquire().await.unwrap();
    let mcp = handler(BASE);
    let state = mcp.host.state();
    let project = ProjectId(1);
    let universe = UniverseId(4);
    let target = AnalysisScope::Universe(universe);
    let planet = json!({"kind":"planet","name":"nauvis"});
    let item = IdWithQuality::from("iron-plate");
    let local = json!({"type":"local","location":planet,"mechanic":{"type":"solar",
        "solar_panel":IdWithQuality::from("solar-panel"),
        "accumulator":IdWithQuality::from("accumulator")}});
    let rows = json!([
        {"id":5, "enabled":false, "mechanic":local},
        {"id":6, "mechanic":{"type":"rocket-export","location":planet,"item":item}},
        {"id":7, "mechanic":{"type":"orbital-drop","location":planet,"item":item}},
        {"id":8, "mechanic":{"type":"orbital-drop","location":{"kind":"space"},"item":item}},
        {"id":9, "mechanic":{"type":"local","location":planet,"mechanic":{"type":"recipe",
            "machine":IdWithQuality::from("centrifuge"),
            "recipe":IdWithQuality::from("kovarex-enrichment-process")}}}
    ]);
    let projects = serde_json::from_value(json!([{
        "id":1, "context_id":"asset",
        "scopes":[{"universe":{"id":4,"overrides":[{"field":"all_accessible","value":true}],"mechanics":rows}}]
    }])).unwrap();
    let replacement = RuntimeState::new(AppDocument::from_projects(projects)).unwrap();
    state
        .runtime
        .lock()
        .unwrap()
        .replace_workspace(replacement)
        .unwrap();
    let task = state
        .runtime
        .lock()
        .unwrap()
        .universe_task(project, universe)
        .unwrap();
    let full = task.resolve().unwrap().preview();
    let request = crate::app::preview_request(state, project, universe);
    let page = mechanic_preview_batch(
        &mcp.host,
        request.clone(),
        full.mechanics
            .iter()
            .enumerate()
            .map(|(i, e)| (i, e.id))
            .collect(),
    )
    .await
    .unwrap();
    assert_eq!(page.len(), full.mechanics.len());
    for (actual, expected) in page.iter().zip(&full.mechanics) {
        assert_eq!(actual.as_ref(), Some(expected));
    }
    assert_eq!(
        natural_sources(&mcp.host, request).await.unwrap(),
        full.sources
            .into_iter()
            .map(metatorio_runtime::flow::Resource::from)
            .collect::<Vec<_>>()
    );
    let guard = state.runtime.lock().unwrap().edit_guard(project).unwrap();
    assert_eq!(full.mechanics.len(), 5);
    assert!(full.mechanics[0].expansion.solar_balance.is_some());
    assert!(
        full.mechanics[1..3]
            .iter()
            .all(|r| r.expansion.error.is_none()
                && r.expansion.flows.as_ref().is_some_and(|v| !v.is_empty()))
    );
    assert!(full.mechanics[3].expansion.error.is_some());
    // One normal centrifuge runs one enrichment cycle per minute. The two
    // uranium grades have opposite net signs and both circulate through it.
    let enrichment = &full.mechanics[4].expansion;
    assert_eq!(enrichment.returns.len(), 2);
    for (isotope, consumed, produced) in [("uranium-235", 40., 41.), ("uranium-238", 5., 2.)] {
        let key = DualVar::item(isotope.into());
        let (_, input, output) = enrichment.returns.iter().find(|(k, ..)| k == &key).unwrap();
        let (site, _, net) = enrichment
            .flows
            .as_ref()
            .unwrap()
            .iter()
            .find(|(_, k, _)| k == &key)
            .unwrap();
        assert_eq!(json!(site), planet);
        assert!((60. * input + consumed).abs() < 1e-12);
        assert!((60. * output - produced).abs() < 1e-12);
        assert!((60. * net - (produced - consumed)).abs() < 1e-12);
    }
    let table = payload(
        mcp.get_planning_state(params(json!({"project":1,"target":{"universe":4}})))
            .await
            .unwrap(),
    );
    let rows = &table["scope"]["mechanics"];
    assert_eq!(rows[0]["location"], planet);
    assert_eq!(rows[0]["mechanic"]["type"], "solar");
    assert_eq!(rows[0]["mechanic"]["machine"]["id"], "solar-panel");
    assert_eq!(rows[1]["mechanic"]["type"], "rocket-export");
    assert_eq!(rows[2]["mechanic"]["type"], "orbital-drop");
    let request = |id| params(json!({"project":1,"target":{"universe":4},"mechanic":id}));
    for (index, expected) in full.mechanics.iter().enumerate() {
        let response = payload(
            mcp.get_planning_state(request(expected.id.0))
                .await
                .unwrap(),
        );
        assert_eq!(response["edit_guard"], json!(guard));
        assert_eq!(response["mechanic"]["id"], expected.id.0);
        assert_eq!(response["mechanic"]["enabled"], index != 0);
        assert_eq!(response["mechanic"], rows[index]);
        if !expected.expansion.returns.is_empty() {
            assert_eq!(response["returns"], json!(expected.expansion.returns));
            assert_eq!(
                response["page"]["totals"]["returns"],
                expected.expansion.returns.len()
            );
        }
        let expansion = &response["expansion"];
        if let Some(error) = &expected.expansion.error {
            assert_eq!(expansion["error"], *error);
            assert!(expansion.get("outputs").is_none());
        } else if let Some(rates) = &expected.expansion.flows {
            for (name, sign) in [("inputs", -1.), ("outputs", 1.)] {
                let entries:Vec<_>=rates.iter().filter(|(_,_,v)|v*sign>0.)
                    .map(|(location,flow,v)|json!({"location":location,"flow":flow,"amount":v.abs()})).collect();
                assert_eq!(expansion[name], json!(entries));
                assert_eq!(
                    response["page"]["totals"][format!("expansion.{name}")],
                    entries.len()
                );
            }
            assert_eq!(
                expansion["solar_balance"],
                json!(expected.expansion.solar_balance)
            );
        } else {
            assert!(expansion.is_null());
        }
    }
    assert!(mcp.get_planning_state(request(50)).await.is_err());

    // A new catalog at the same key and revision must not replace the
    // coefficients of a request already in flight or authorize its publication.
    let (read, row) = PlanningRead::pin(
        state,
        Some(project),
        Some(target),
        Some(7),
        Page {
            offset: 0,
            limit: 1,
        },
    )
    .unwrap();
    let row = row.unwrap();
    let index = read.scope(project, target).unwrap().index(row.id).unwrap();
    state
        .runtime
        .lock()
        .unwrap()
        .install_context("asset".into(), PrototypeStore::load(&json!({})).unwrap())
        .unwrap();
    let detail = focus_row(state, row.task, index).await.unwrap();
    let saved = read.scope(project, target).unwrap().row(index).editor_row();
    assert_eq!(saved.id.0, 7);
    assert_eq!(saved.id, full.mechanics[2].id);
    assert_eq!(detail.configuration, saved.mechanic);
    assert_eq!(detail.expansion, full.mechanics[2].expansion);
    let stale = verify_expansion_read(&mcp.host, read.guard.as_ref().unwrap()).unwrap_err();
    assert_eq!(stale.data.unwrap()["code"], "stale-read");
    let current = payload(mcp.get_planning_state(request(7)).await.unwrap());
    assert!(current["expansion"]["error"].is_string());
    assert_ne!(current["edit_guard"], json!(guard));
}

#[tokio::test]
async fn recompute_cannot_lend_a_guard_from_a_replacement_world() {
    use std::sync::atomic::{AtomicBool, Ordering};
    // Replace the World after the numerical result has been validated,
    // precisely as the MCP handler comes back to pin its document page.
    struct Swap {
        state: AppState,
        replaced: AtomicBool,
    }
    impl Host for Swap {
        fn state(&self) -> &AppState {
            let key = (ProjectId(1), FactoryId(2).into());
            if (self.state.solve_jobs.has_validated_result(key)
                || self
                    .state
                    .solve_jobs
                    .has_validated_result((key.0, metatorio_runtime::UniverseId(2).into())))
                && !self.replaced.swap(true, Ordering::SeqCst)
            {
                let mut r = self.state.runtime.lock().unwrap();
                let before = r.edit_guard(key.0).unwrap();
                let replacement = r.state().clone();
                r.replace_workspace(replacement).unwrap();
                let after = r.edit_guard(key.0).unwrap();
                assert_eq!(before.revision, after.revision);
                assert_eq!(before.context_generation, after.context_generation);
                assert_ne!(before.session, after.session);
            }
            &self.state
        }
        fn app_data_dir(&self) -> std::path::PathBuf {
            panic!("no files required")
        }
        fn emit(&self, _: &str, _: Value) {}
    }
    for target in [
        AnalysisScope::Factory(FactoryId(2)),
        AnalysisScope::Universe(metatorio_runtime::UniverseId(2)),
    ] {
        let mut r = metatorio_runtime::Runtime::from_document(AppDocument::from_projects(
            serde_json::from_value(json!([{
                "id":1,"context_id":"game","scopes":[{"factory":{"id":2}},{"universe":{"id":2}}]
            }]))
            .unwrap(),
        ))
        .unwrap();
        r.install_context("game".into(), PrototypeStore::load(&json!({})).unwrap())
            .unwrap();
        let host = Arc::new(Swap {
            state: AppState::default().with_workspace(r).unwrap(),
            replaced: AtomicBool::new(false),
        });
        let mcp = MetatorioMcp::for_tests(host.clone());
        let request = json!({"project":1, "target":target, "recompute":true});
        let answer = mcp.get_planning_state(params(request.clone())).await;
        assert!(host.replaced.load(Ordering::SeqCst));
        assert_eq!(
            answer.unwrap_err().data.unwrap()["code"],
            "stale-read",
            "{target:?}"
        );
        let fresh = payload(mcp.get_planning_state(params(request)).await.unwrap());
        assert_eq!(fresh["solve"]["scope"], json!(target));
        assert_eq!(fresh["edit_guard"]["revision"], fresh["solve"]["revision"]);
    }
}

#[cfg(feature = "highs")]
#[tokio::test]
async fn real_plan_poll_does_not_follow_the_same_ids_into_a_new_world() {
    let _permit = GATE.acquire().await.unwrap();
    let mcp = handler(BASE);
    let ids = start(
        &mcp,
        json!({"targets":[{"item":"iron-gear-wheel","amount":1}]}),
    )
    .await;
    let first = finish(&mcp, &ids).await;
    assert_solved(&mcp, &ids, &first);
    assert_eq!(first["auto_plan"]["current"], true, "{first}");
    {
        let mut runtime = mcp.host.state().runtime.lock().unwrap();
        let replacement = runtime.state().clone();
        runtime.replace_workspace(replacement).unwrap();
    }
    let second = poll(&mcp, &ids, 1000, 0).await;
    let (a, b) = (&first["edit_guard"], &second["edit_guard"]);
    assert_eq!(a["revision"], b["revision"]);
    assert_eq!(a["context_generation"], b["context_generation"]);
    assert_ne!(a["session"], b["session"]);
    assert_eq!(second["auto_plan"]["result"], first["auto_plan"]["result"]);
    assert_eq!(second["auto_plan"]["current"], false);
}

#[test]
fn mixed_expansion_or_result_does_not_grant_a_new_edit_guard() {
    let guard = metatorio_runtime::EditGuard {
        session: "read".into(),
        project: ProjectId(1),
        revision: 8,
        context_generation: 12,
    };
    let runtime = metatorio_runtime::Runtime::new();
    let workspace = runtime.workspace_id();
    let mut origin = crate::app::SolveOrigin::capture(&runtime, guard.project);
    origin.revision = 8;
    origin.context_generation = Some(12);
    verify_solve_read(&guard, workspace, origin).unwrap();
    for (revision, game) in [(7, Some(12)), (8, None), (8, Some(11))] {
        origin.revision = revision;
        origin.context_generation = game;
        assert_eq!(
            verify_solve_read(&guard, workspace, origin)
                .unwrap_err()
                .data
                .unwrap()["code"],
            "stale-read",
        );
    }
}

#[tokio::test]
async fn import_and_repeated_add_report_the_price_that_will_be_used() {
    let _permit = GATE.acquire().await.unwrap();
    let mcp = handler(BASE);
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("dups.metatorio");
    let doc = AppDocument::from_projects(serde_json::from_value(json!([{
        "id":1, "context_id":"asset", "scopes":[{"factory":{"id":2,
            "external_inputs":[{"id":3,"flow":"Electricity","penalty":5},{"id":4,"flow":"Electricity","penalty":1}]
        }}]
    }])).unwrap());
    metatorio_runtime::write_document_file(&doc, &source).unwrap();
    let open = AppMessage::Application(ApplicationAction::OpenProject {
        path: source.to_string_lossy().into_owned(),
    });
    let result = payload(mcp.dispatch(params(json!({"message":open}))).await.unwrap());
    assert_eq!(result["diagnostics"][0]["code"], "merged-external-price");
    let read = payload(
        mcp.get_planning_state(params(json!({"project":1})))
            .await
            .unwrap(),
    );
    assert_eq!(
        read["import_notices"][0],
        result["diagnostics"][0]["message"]
    );
    let add = AppMessage::edit(
        ProjectId(1),
        FactoryId(2),
        ScopeAction::ExternalInput(ExternalInputAction::add(DualVar::electricity(), 9.0)),
    );
    let receipt = payload(
        mcp.dispatch(params(json!({"message":add,"expected":read["edit_guard"]})))
            .await
            .unwrap(),
    );
    assert_eq!(receipt["changed"], false);
    assert_eq!(
        receipt["existing_external_input"],
        json!({"id":3,"penalty":1.0})
    );
    assert_eq!(receipt["revision"], read["revision"]);
    let current = payload(
        mcp.get_planning_state(params(json!({"project":1,"target":{"factory":2}})))
            .await
            .unwrap(),
    );
    assert_eq!(
        current["scope"]["external_inputs"],
        json!([{"id":3,"flow":"Electricity","penalty":1.0}])
    );
}

#[cfg(feature = "highs")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn price_conflict_precedes_all_writes_and_equal_quotes_coalesce() {
    let _permit = GATE.acquire().await.unwrap();
    let mcp = handler(BASE);
    let state = || {
        mcp.host
            .state()
            .runtime
            .lock()
            .unwrap()
            .state()
            .checkpoint()
    };
    let before = state();
    let flow = json!({"Item":{"id":"iron-plate","quality":"normal"}});
    let mut request = json!({"targets":[{"item":"iron-plate","amount":1.0}],
        "request_id":"price-conflict",
        "external_inputs":[{"flow":flow,"penalty":0.1},{"flow":flow,"penalty":40.0}]});
    let error = mcp.auto_plan(params(request.clone())).await.unwrap_err();
    assert!(error.message.contains("冲突"), "{error:?}");
    assert_eq!(state(), before);
    request["external_inputs"][1]["penalty"] = json!(0.1);
    let ids = start(&mcp, request).await;
    assert_eq!(ids["applied"]["external_inputs"], 1);
    assert_eq!(
        ids["created"]["external_inputs"].as_array().unwrap().len(),
        1
    );
    let done = finish(&mcp, &ids).await;
    // The optimum buys the target directly. Its net local production is
    // zero, so the generic "produced by mechanics" assertion does not apply.
    let result: metatorio_runtime::SolveResult =
        serde_json::from_value(done["auto_plan"]["result"].clone()).unwrap();
    let SolveStatus::Solved { cost, .. } = result.status else {
        panic!("{done}")
    };
    assert!((cost - 0.1).abs() < 1e-9, "{cost}");
    let project = ProjectId(ids["project"].as_u64().unwrap());
    let factory = FactoryId(ids["factory"].as_u64().unwrap());
    let replay = mcp
        .host
        .state()
        .runtime
        .lock()
        .unwrap()
        .solve(project, factory)
        .unwrap();
    assert!(matches!(replay.status, SolveStatus::Solved { cost, .. } if (cost-0.1).abs()<1e-9));
    assert_eq!(
        mcp.host
            .state()
            .runtime
            .lock()
            .unwrap()
            .state()
            .read_scope(project, AnalysisScope::Factory(factory))
            .unwrap()
            .external_input_count(),
        1
    );
}

#[cfg(feature = "highs")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn late_configuration_failure_leaves_no_revision_or_undoable_ghost() {
    let _permit = GATE.acquire().await.unwrap();
    let mcp = handler(BASE);
    let state = || {
        mcp.host
            .state()
            .runtime
            .lock()
            .unwrap()
            .state()
            .checkpoint()
    };
    let before = state();
    let request = json!({"targets":[{"item":"iron-plate","amount":2.0}],"request_id":"late-rollback","major_quality":"not-a-quality"});
    assert!(mcp.auto_plan(params(request)).await.is_err());
    let after = state();
    assert_eq!(after.revision(), before.revision());
    assert_eq!(after, before);
}

#[cfg(feature = "highs")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn undo_configuration_never_resurrects_an_intermediate_form() {
    let _permit = GATE.acquire().await.unwrap();
    let mcp = handler(BASE);
    let host = &mcp.host;
    let ids = start(
        &mcp,
        json!({
            "project_name":"published once", "targets":[{"item":"iron-plate","amount":1.0}],
            "external_inputs":[{"flow":"Electricity","penalty":0.0}]
        }),
    )
    .await;
    let done = finish(&mcp, &ids).await;
    assert_solved(&mcp, &ids, &done);
    let mut r = host.state().runtime.lock().unwrap();
    let complete = r.state().read_snapshot();
    let want = |snapshot: &metatorio_runtime::state::read::ReadSnapshot| {
        let p = snapshot.project_rows().next().unwrap();
        assert_eq!(p.id().0, ids["project"]);
        assert_eq!(p.scopes().len(), 1);
        let (id, f) = p.factories().next().unwrap();
        assert_eq!(id.0, ids["factory"]);
        assert_eq!(f.target_id(0).unwrap().0, ids["created"]["targets"][0]);
        assert_eq!(
            f.external_input_id(0).unwrap().0,
            ids["created"]["external_inputs"][0]
        );
    };
    want(&complete);
    assert_eq!(
        r.state().revision(),
        2,
        "one configuration and one solver write-back"
    );
    r.undo().unwrap();
    want(&r.state().read_snapshot());
    r.undo().unwrap();
    assert_eq!(r.state().project_rows().len(), 0);
    assert!(r.state().history_status().workspace.undo.is_none());
    r.redo().unwrap();
    want(&r.state().read_snapshot());
    r.redo().unwrap();
    assert_eq!(
        r.state().read_snapshot().export_document(),
        complete.export_document()
    );
}

#[tokio::test]
async fn per_factory_settings_and_effective_reads_share_the_same_document_and_guard() {
    let _permit = GATE.acquire().await.unwrap();
    let mcp = handler(BASE);
    let host = &mcp.host;
    host.state()
        .runtime
        .lock()
        .unwrap()
        .import_document_value(json!({
            "schema_version":{"game":"factorio","requires":["ordered-scopes"]},
            "projects":[{"id":1,"context_id":"asset","scopes":[
                {"factory":{"id":2}}, {"factory":{"id":3}}, {"universe":{"id":4}}
            ]}]
        }))
        .unwrap();
    let read = |request| mcp.get_planning_state(params(request));
    let initial = payload(
        read(json!({"project":1,"target":{"factory":2}}))
            .await
            .unwrap(),
    );
    let set = |target, amount: f64, guard: &Value| {
        mcp.dispatch(params(json!({
            "message":{"scope":"settings","action":{"project":1,"target":target,
               "action":{"set-value":{"field":"mining_productivity","value":amount}}}},
            "expected":guard
        })))
    };
    let guard = &initial["edit_guard"];
    let normal = json!({"factory":2});
    let universe = json!({"universe":4});
    set(normal.clone(), 0.5, guard).await.unwrap();
    set(universe, 0.8, guard).await.unwrap();
    let stale = set(normal, 0.7, guard).await.unwrap_err();
    assert_eq!(stale.data.unwrap()["code"], "stale-edit");
    let parent = payload(read(json!({"project":1})).await.unwrap());
    assert_eq!(parent["settings"]["mining_productivity"], 0.0);
    let scopes = parent["scopes"].as_array().unwrap();
    assert_eq!(scopes.len(), 3);
    for (scope, (target, cost)) in scopes.iter().zip([
        (json!({"factory":2}), 0.5),
        (json!({"factory":3}), 0.0),
        (json!({"universe":4}), 0.8),
    ]) {
        assert_eq!(scope["id"], target);
        let fields = if cost == 0.0 {
            json!([])
        } else {
            json!(["mining_productivity"])
        };
        assert_eq!(scope["local_fields"], fields);
        let value = payload(
            read(json!({"project":1, "target":scope["id"]}))
                .await
                .unwrap(),
        );
        assert_eq!(value["effective"]["settings"]["mining_productivity"], cost);
        assert_eq!(
            value["effective"]["planning"].get("alternative_count"),
            Some(&serde_json::Value::Null)
        );
        assert_eq!(value["edit_guard"], parent["edit_guard"]);
    }
}

#[tokio::test]
async fn machine_review_can_page_and_repair_unsolvable_projects_without_trusting_row_numbers() {
    let _permit = GATE.acquire().await.unwrap();
    let mcp = handler(BASE);
    let bad = json!({"type":"recipe",
        "machine":{"id":"stone-furnace","quality":"normal"},
        "recipe":{"id":"iron-gear-wheel","quality":"normal"}});
    mcp.host.state().runtime.lock().unwrap().import_document_value(json!({
        "schema_version":{"game":"factorio","requires":["ordered-scopes"]},
        "projects":[{"id":1,"context_id":"asset",
            "scopes":[{"factory":{"id":2,"mechanics":[
                {"id":3,"enabled":true,"mechanic":bad},
                {"id":4,"enabled":true,"mechanic":bad},
                {"id":5,"enabled":false,"mechanic":bad}
            ]}},
            {"universe":{"id":6,"mechanics":[
                {"id":7,"enabled":true,"mechanic":{"type":"local","location":{"kind":"space"},"mechanic":bad}}
            ]}}]}]
    })).unwrap();
    let read = |request| mcp.get_planning_state(params(request));
    for invalid in [
        json!({"project":1,"target":{"factory":2,"universe":6},"check_machines":true}),
        json!({"project":1,"target":{"factory":2,"universe":6},"mechanic":3,"picker":{"prototype":"machine"}}),
        json!({"project":1,"factory":2}),
    ] {
        assert!(serde_json::from_value::<PlanningStateParams>(invalid).is_err());
    }
    for invalid in [
        json!({"check_machines":true}),
        json!({"project":1,"target":{"factory":2},"recompute":true,"check_machines":true}),
        json!({"project":1,"target":{"factory":2},"mechanic":3,"check_machines":true}),
    ] {
        assert!(read(invalid).await.is_err());
    }
    let page = |offset| {
        read(
            json!({"project":1,"target":{"factory":2},"check_machines":true,"limit":1,"offset":offset}),
        )
    };
    let first = payload(page(0).await.unwrap());
    let next = payload(page(1).await.unwrap());
    assert_eq!(first["issues"][0]["mechanic"], 3);
    assert_eq!(next["issues"][0]["mechanic"], 4);
    assert_eq!(first["page"]["totals"]["issues"], 2);
    assert_eq!(first["page"]["truncated"], json!(["issues"]));
    let guard = &first["edit_guard"];
    assert_eq!(guard, &next["edit_guard"]);
    let universe = payload(
        read(json!({"project":1,"target":{"universe":6},"check_machines":true}))
            .await
            .unwrap(),
    );
    assert_eq!(universe["issues"][0]["location"]["kind"], "space");
    let message = json!({"scope":"disable-incompatible","action":{
        "project":1,"target":first["target"],"mechanics":[3,4]
    }});
    assert!(
        mcp.dispatch(params(json!({"message":message})))
            .await
            .is_err()
    );
    let apply = |id| {
        mcp.dispatch(params(
            json!({"message":message,"expected":guard,"request_id":id}),
        ))
    };
    let result = payload(apply("repair").await.unwrap());
    assert_eq!(result["changed"], true);
    assert_eq!(
        payload(apply("repair").await.unwrap())["idempotent_replay"],
        true
    );
    assert_eq!(
        apply("stale").await.unwrap_err().data.unwrap()["code"],
        "stale-edit"
    );
    assert_eq!(payload(page(0).await.unwrap())["issues"], json!([]));
    // The universe did not change. Its own older view is still usable.
    let repaired = payload(
        mcp.dispatch(params(json!({
            "message":{"scope":"disable-incompatible","action":{
                "project":1, "target":universe["target"], "mechanics":[7]
            }},
            "expected":universe["edit_guard"]
        })))
        .await
        .unwrap(),
    );
    assert_eq!(repaired["changed"], true);
    crate::app::dispatch(
        &mcp.host,
        AppMessage::History {
            project: None,
            action: HistoryAction::Undo,
        },
    )
    .await
    .unwrap();
    let rt = mcp.host.state().runtime.lock().unwrap();
    let project = rt.state().read_project(ProjectId(1)).unwrap();
    let universe = project
        .scope(AnalysisScope::Universe(metatorio_runtime::UniverseId(6)))
        .unwrap();
    assert!(universe.row(0).enabled);
    let factory = project.scope(AnalysisScope::Factory(FactoryId(2))).unwrap();
    assert!((0..factory.len()).all(|i| !factory.row(i).enabled));
}

#[tokio::test]
async fn conversion_and_cargo_pickers_follow_the_world_role_even_at_the_same_number() {
    let _permit = GATE.acquire().await.unwrap();
    let mcp = handler(BASE);
    // Installing a workspace preserves separate address domains. Appending
    // an imported project would deliberately renumber the colliding IDs.
    let doc = AppDocument::from_projects(serde_json::from_value(json!([{
        "id":1,"context_id":"asset",
        "scopes":[{"factory":{"id":2,"mechanics":[
            {"id":7,"enabled":false,"mechanic":{"type":"plant"}},
            {"id":8,"mechanic":{"type":"spoil"}}
        ]}},
        {"universe":{"id":2,"mechanics":[
            {"id":7,"mechanic":{"type":"orbital-drop","location":{"kind":"planet","name":"nauvis"}}},
            {"id":8,"mechanic":{"type":"local","location":{"kind":"space"},"mechanic":{"type":"fluid-fuel"}}}
        ]}}]
    }])).unwrap());
    mcp.host
        .state()
        .runtime
        .lock()
        .unwrap()
        .replace_workspace(metatorio_runtime::RuntimeState::new(doc).unwrap())
        .unwrap();
    let read = |request| mcp.get_planning_state(params(request));
    let plants = payload(
        read(
            json!({"project":1,"target":{"factory":2},"mechanic":7,"picker":{"prototype":"item"}}),
        )
        .await
        .unwrap(),
    );
    let seeds = plants["options"]["names"].as_array().unwrap();
    assert!(seeds.contains(&json!("yumako-seed")));
    assert!(!seeds.contains(&json!("yumako")));
    let template = json!({"template":{"kind":"plant","fields":[]}});
    let initial = payload(
        read(json!({"project":1,"target":{"factory":2},"mechanic":template,"picker":{"prototype":"item"}}))
            .await
            .unwrap(),
    );
    assert_eq!(initial["mechanic"], template);
    assert_eq!(initial["options"], plants["options"]);
    assert_eq!(initial["edit_guard"], plants["edit_guard"]);
    let cargo = payload(
        read(
            json!({"project":1,"target":{"universe":2},"mechanic":7,"picker":{"prototype":"item"}}),
        )
        .await
        .unwrap(),
    );
    assert_eq!(cargo.get("options"), Some(&Value::Null));
    assert_eq!(plants["edit_guard"], cargo["edit_guard"]);
    let first_item = |scope: &str, location: Value| {
        read(json!({"project":1,"target":{(scope):2},
        "mechanic":{"template":{"kind":"orbital-drop"},"location":location},"picker":{"prototype":"item"}}))
    };
    assert!(first_item("factory", Value::Null).await.is_err());
    assert!(first_item("universe", Value::Null).await.is_err());
    assert!(
        first_item("universe", json!({"kind":"space"}))
            .await
            .is_err()
    );
    let initial_cargo = payload(
        first_item("universe", json!({"kind":"planet","name":"nauvis"}))
            .await
            .unwrap(),
    );
    assert_eq!(initial_cargo.get("options"), Some(&Value::Null));
    assert_eq!(initial_cargo["edit_guard"], cargo["edit_guard"]);
    let spoil = payload(
        read(
            json!({"project":1,"target":{"factory":2},"mechanic":8,"picker":{"prototype":"item"}}),
        )
        .await
        .unwrap(),
    );
    // This item expires on a timer but has no named spoil product.
    assert!(
        spoil["options"]["names"]
            .as_array()
            .unwrap()
            .contains(&json!("biter-egg"))
    );
    let fuel = payload(
        read(json!({"project":1,"target":{"universe":2},"mechanic":8,"picker":{"prototype":"fluid"}}))
            .await
            .unwrap(),
    );
    let names = fuel["options"]["names"].as_array().unwrap();
    assert!(names.contains(&json!("thruster-fuel")));
    assert!(!names.contains(&json!("water")));
    assert!(
        read(
            json!({"project":1,"target":{"universe":2},"mechanic":8,"picker":{"prototype":"item"}})
        )
        .await
        .is_err()
    );
}

#[tokio::test]
async fn field_choices_share_the_world_even_before_expansion_and_page_before_delivery() {
    let _permit = GATE.acquire().await.unwrap();
    let mcp = handler(BASE);
    let row = json!({"type":"recipe","recipe":{"id":"iron-gear-wheel","quality":"normal"}});
    mcp.host.state().runtime.lock().unwrap().import_document_value(json!({
        "schema_version":{"game":"factorio","requires":["ordered-scopes"]},
        "projects":[{"id":1,"context_id":"asset",
        "scopes":[{"factory":{"id":2,"mechanics":[{"id":3,"enabled":true,"mechanic":row}]}},
        {"universe":{"id":6,"mechanics":[
           {"id":7,"enabled":false,"mechanic":{"type":"local","location":{"kind":"space"},"mechanic":row}},
           {"id":8,"enabled":false,"mechanic":{"type":"orbital-drop","location":{"kind":"planet","name":"nauvis"}}}
        ]}}]
    }]})).unwrap();
    let read = |request| mcp.get_planning_state(params(request));
    for invalid in [
        json!({"picker":{"prototype":"machine"},"mechanic":3}),
        json!({"project":1,"target":{"factory":2},"picker":{"prototype":"machine"}}),
        json!({"project":1,"target":{"factory":2},"mechanic":3,"picker":{"prototype":"machine"},"recompute":true}),
        json!({"project":1,"target":{"factory":2},"mechanic":3,"picker":{"prototype":"machine"},"check_machines":true}),
        json!({"project":1,"target":{"factory":2},"mechanic":7,"picker":{"prototype":"machine"}}),
        json!({"project":1,"target":{"universe":6},"mechanic":8,"picker":{"prototype":"machine"}}),
        json!({"project":1,"target":{"universe":6},"mechanic":7,"picker":{"beacon-module":{"beacon":0}}}),
    ] {
        assert!(read(invalid.clone()).await.is_err(), "{invalid}");
    }
    let full = payload(
        read(json!({"project":1,"target":{"universe":6},"mechanic":7,"picker":{"prototype":"machine"}}))
            .await
            .unwrap(),
    );
    let names = full["options"]["names"].as_array().unwrap();
    assert!(names.contains(&json!("assembling-machine-2")));
    assert!(!names.contains(&json!("stone-furnace")));
    assert!(names.len() >= 2);
    for (i, name) in names.iter().enumerate() {
        let part=payload(read(json!({"project":1,"target":{"factory":2},"mechanic":3,"picker":{"prototype":"machine"},"limit":1,"offset":i})).await.unwrap());
        assert_eq!(
            part["options"],
            json!({"kind":"prototype","role":"machine","names":[name]})
        );
        assert_eq!(part["page"]["totals"]["options.names"], names.len());
        assert_eq!(part["page"]["truncated"], json!(["options.names"]));
        assert_eq!(part["edit_guard"], full["edit_guard"]);
    }
    let modules =
        || read(json!({"project":1,"target":{"factory":2},"mechanic":3,"picker":"module"}));
    assert_eq!(payload(modules().await.unwrap())["options"], Value::Null);
    let message = json!({"scope":"edit","action":{"project":1,"target":{"factory":2},
        "action":{"mechanic":{"mechanic":3,"action":{"select":{"role":"machine","value":{"id":"assembling-machine-2","quality":"normal"}}}}}}});
    let send = |id| {
        mcp.dispatch(params(
            json!({"message":message,"expected":full["edit_guard"],"request_id":id}),
        ))
    };
    assert_eq!(payload(send("first").await.unwrap())["changed"], true);
    assert!(send("stale").await.is_err());
    let now = payload(modules().await.unwrap());
    assert_eq!(now["options"]["slots"], 2);
    assert!(
        now["options"]["names"]
            .as_array()
            .unwrap()
            .contains(&json!("speed-module"))
    );
    assert_ne!(now["edit_guard"], full["edit_guard"]);
    let tower = |offset: usize| {
        read(json!({"project":1,"target":{"factory":2},"mechanic":3,
        "picker":{"beacon":{"beacon":null}}, "limit":1,"offset":offset}))
    };
    let first = payload(tower(0).await.unwrap());
    let pair = &first["options"]["choices"][0];
    assert_eq!(first["options"]["kind"], "beacon");
    assert!(pair["id"].is_string() && pair["quality"].is_string());
    assert_eq!(first["edit_guard"], now["edit_guard"]);
    let total = first["page"]["totals"]["options.choices"].as_u64().unwrap();
    let end = payload(tower(total as usize).await.unwrap());
    assert_eq!(end["options"]["choices"], json!([]));
    assert!(
        read(json!({"project":1,"target":{"factory":2},"mechanic":3,
        "picker":{"beacon":{"beacon":0}}}))
        .await
        .is_err()
    );
}
