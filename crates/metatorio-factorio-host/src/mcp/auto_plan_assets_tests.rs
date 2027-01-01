//! Real-context tests of the actual MCP handlers, including asynchronous writeback.
//! No GUI, running game, network listener or user application directory is needed.
use super::*;
use crate::host::testing::NoDisk as TestHost;
use metatorio_runtime::analysis::AnalysisScope;
#[cfg(feature = "highs")]
use metatorio_runtime::{SolveStatus, settings::fields};
use serde_json::{Value, json};
use std::sync::OnceLock;
use std::time::Duration;
#[cfg(feature = "highs")]
use std::time::Instant;

// Keep protocol and standalone validation tests on every backend.
// Calls through auto_plan, including rejected requests, require HiGHS in tests.
mod edit_generation;
mod games;
#[cfg(feature = "highs")]
mod identities;
mod import_location_tests;
mod inspection_tests;
mod network;
#[cfg(feature = "highs")]
mod plan_persist;
#[cfg(feature = "highs")]
mod plan_publication;
#[cfg(feature = "highs")]
mod project_regressions;
#[cfg(feature = "highs")]
mod quote_windows;
#[path = "../../../../tests/support/factorio.rs"]
mod test_dumps;

const BASE: &str = "data-raw-dump.json";
const MODDED: &str = "data-raw-dump-heavily-modded.json";
// Each solve enumerates the full context. Serialize tests to keep memory bounded
// even when Cargo's test runner starts many cases simultaneously.
static GATE: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1);
static MODDED_STORE: OnceLock<PrototypeStore> = OnceLock::new();

fn store(asset: &str) -> &'static PrototypeStore {
    match asset {
        BASE => &test_dumps::VANILLA,
        MODDED => MODDED_STORE.get_or_init(|| test_dumps::load(MODDED).store),
        _ => panic!("unknown test dump {asset}"),
    }
}

fn handler(asset: &str) -> FactoryTools {
    let state = FactorioEditor::default();
    {
        let mut runtime = state.runtime.lock().unwrap();
        runtime
            .install_context("asset".into(), store(asset).clone())
            .unwrap();
        runtime.set_active_context(Some("asset".into()));
    }
    FactoryTools::new(Arc::new(TestHost { state }))
}

fn payload(result: CallToolResult) -> Value {
    assert_ne!(result.is_error, Some(true), "{result:?}");
    result.structured_content.expect("MCP structured content")
}

#[test]
fn desktop_and_mcp_keep_the_exact_fluid_interval() {
    let index = CatalogIndex {
        context_id: "fixture".into(),
        qualities: vec!["normal".into()],
        names: Default::default(),
        entries: vec![IndexEntry {
            kind: "fluid".into(),
            name: "steam".into(),
            localized_name: "蒸汽".into(),
            ..Default::default()
        }],
        ..Default::default()
    };
    let flow = |temperature| DualVar::fluid("steam".into(), temperature);
    for (low, high) in [
        (15.25, Some(99.75)),
        (-8.75, Some(-1.25)),
        (15.75, Some(16.25)),
        (20., None),
        (35.25, Some(35.75)),
        (40.5, None),
        (0.01, Some(19.9999)),
        (41., Some(40.5)),
    ] {
        let expected = metatorio_core::Temperature::range([low, high.unwrap_or(low)]);
        let mut fluid = json!({"default_temperature": low});
        if let Some(high) = high {
            fluid["max_temperature"] = json!(high);
        }
        let store = PrototypeStore::load(&json!({"fluid": {"steam": fluid}})).unwrap();
        let state = FactorioEditor::default();
        state
            .runtime
            .lock()
            .unwrap()
            .install_context(index.context_id.clone(), store.clone())
            .unwrap();
        let detail = prototype_detail(
            &state,
            index.context_id.clone(),
            "fluid".into(),
            "steam".into(),
            None,
        )
        .unwrap()
        .unwrap();
        assert_eq!(detail.default_temperature, Some(low));
        assert_eq!(detail.maximum_temperature, Some(high.unwrap_or(low)));
        let wire = serde_json::to_value(detail).unwrap();
        assert_eq!(wire["fluid_temperature_range"], json!(expected));

        let resolve = |temperature| {
            resolve_auto_plan_targets(
                &index,
                &store,
                &[AutoPlanTarget {
                    item: "蒸汽".into(),
                    quality: None,
                    temperature,
                    amount: 1.0,
                }],
            )
        };
        match expected {
            Some(range) => assert_eq!(resolve(None).unwrap(), [(flow(range), 1.0)]),
            None => {
                let error = resolve(None).unwrap_err();
                assert!(
                    error.contains("steam") && error.contains("温度范围无效"),
                    "{error}"
                );
            }
        }
        // Explicit flow identities are not narrowed to a prototype-derived default.
        let explicit = metatorio_core::Temperature::range([-50.25, 120.75]).unwrap();
        if high.is_none_or(|v| v >= low) {
            assert_eq!(resolve(Some(explicit)).unwrap(), [(flow(explicit), 1.0)]);
        } else {
            assert!(resolve(Some(explicit)).is_err());
        }
        assert!(
            resolve(Some([(-55).into(); 2]))
                .unwrap_err()
                .contains("没有交集")
        );
    }
}

#[cfg(feature = "highs")]
async fn start(mcp: &FactoryTools, args: Value) -> Value {
    payload(
        mcp.auto_plan(Parameters(serde_json::from_value(args).unwrap()))
            .await
            .expect("auto_plan should accept valid configuration"),
    )
}

#[cfg(feature = "highs")]
async fn poll(mcp: &FactoryTools, ids: &Value, limit: usize, offset: usize) -> Value {
    payload(
        mcp.get_planning_state(Parameters(
            serde_json::from_value(json!({
                "project": ids["project"], "target":ids["factory"],
                "limit": limit, "offset": offset
            }))
            .unwrap(),
        ))
        .await
        .unwrap(),
    )
}

#[cfg(feature = "highs")]
async fn finish(mcp: &FactoryTools, ids: &Value) -> Value {
    assert_eq!(ids["auto_plan"]["status"], "running");
    assert_eq!(ids["poll"]["arguments"]["project"], ids["project"]);
    let deadline = Instant::now() + Duration::from_secs(1860);
    loop {
        let state = poll(mcp, ids, 1000, 0).await;
        match state["auto_plan"]["status"].as_str() {
            Some("done" | "failed") => return state,
            Some("running") => {}
            other => panic!("unexpected async status: {other:?}: {state}"),
        }
        assert!(
            Instant::now() < deadline,
            "auto_plan did not finish within 1860s: {ids}"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

// Full wire-document comparisons must cover untouched tables too.
fn export_for_comparison(state: &FactorioEditor) -> metatorio_runtime::AppDocument {
    let frame = state.runtime.lock().unwrap().state().read_snapshot();
    frame.export_document()
}

#[cfg(feature = "highs")]
fn assert_solved(mcp: &FactoryTools, ids: &Value, state: &Value) -> f64 {
    assert_eq!(state["auto_plan"]["status"], "done", "{state}");
    let result: metatorio_runtime::SolveResult =
        serde_json::from_value(state["auto_plan"]["result"].clone()).unwrap();
    assert_eq!(result.report.solver, metatorio_solver::LpSolver::Highs);
    let SolveStatus::Solved {
        cost,
        mechanics,
        flows,
    } = &result.status
    else {
        panic!("auto_plan returned an unsolved result: {result:?}");
    };
    assert!(cost.is_finite() && *cost >= 0.0, "cost={cost}");
    let runtime = mcp.host.state().runtime.lock().unwrap();
    let project = ProjectId(ids["project"].as_u64().unwrap());
    let factory = FactoryId(ids["factory"].as_u64().unwrap());
    assert_eq!((result.project, result.scope), (project, factory.into()));
    let scope = runtime.state().read_scope(project, result.scope).unwrap();
    assert!(
        scope.strict_source(),
        "auto_plan must enforce strict supply"
    );
    for mechanic in mechanics {
        assert_eq!(
            mechanic.location,
            scope.factory_environment().default_location()
        );
        assert!(mechanic.amount.is_finite() && mechanic.amount >= -1e-9);
        assert!(scope.index(mechanic.mechanic).is_some());
    }
    for flow in flows {
        assert_eq!(
            flow.resource.location,
            scope.factory_environment().default_location()
        );
        assert!(flow.amount.is_finite());
    }
    let inputs = runtime.factory_task(project, factory).unwrap();
    let rechecked = runtime
        .solve(project, factory)
        .expect("solve written document")
        .into_result();
    drop(runtime);
    // A trade-only target need not have a production row. Settle both
    // answers against the committed orders, including repeated targets,
    // actual purchases, disposals and transfers.
    let snapshot = inputs.resolve().unwrap();
    for point in [&result, &rechecked] {
        snapshot
            .settlement(point)
            .expect("solved balances and trades must fulfill the written orders");
    }
    let SolveStatus::Solved { cost: new_cost, .. } = rechecked.status else {
        panic!("written factory is infeasible: {rechecked:?}");
    };
    assert!((new_cost - cost).abs() <= cost.abs().max(1.0) * 1e-5);
    *cost
}

#[cfg(feature = "highs")]
async fn success(asset: &str, args: Value) {
    let _permit = GATE.acquire().await.unwrap();
    let mcp = handler(asset);
    let ids = start(&mcp, args.clone()).await;
    assert_eq!(
        ids["created"]["targets"].as_array().unwrap().len(),
        args["targets"].as_array().unwrap().len()
    );
    let state = finish(&mcp, &ids).await;
    assert_solved(&mcp, &ids, &state);
    let runtime = mcp.host.state().runtime.lock().unwrap();
    assert_eq!(runtime.state().project_rows().len(), 1);
    let project = runtime.state().project_rows().next().unwrap();
    assert_eq!(project.scopes().len(), 1);
    let (_, factory) = project.factories().next().unwrap();
    if let Some(name) = args["project_name"].as_str() {
        assert_eq!(project.name(), name);
    }
    if let Some(name) = args["factory_name"].as_str() {
        assert_eq!(factory.name(), name);
    }
    if let Some(context) = args["context_id"].as_str() {
        assert_eq!(project.context_id(), Some(context));
    }
    if let Some(inputs) = args["external_inputs"].as_array() {
        assert_eq!(factory.external_input_count(), inputs.len());
        assert_eq!(
            ids["created"]["external_inputs"].as_array().unwrap().len(),
            inputs.len()
        );
    }
    if let Some(excluded) = args["modules"]["exclude"].as_array() {
        let modules = project.setting::<fields::EnumerateModules>().unwrap();
        for entry in excluded {
            let module: IdWithQuality = serde_json::from_value(entry.clone()).unwrap();
            assert!(
                !modules.contains(&module),
                "excluded module still enumerated: {module:?}"
            );
        }
    }
    if let Some(beacons) = args["beacons"].as_array() {
        assert_eq!(
            project.setting::<fields::EnumerateBeacons>().unwrap().len(),
            beacons.len()
        );
    }
}

macro_rules! item_cases {
    ($asset:expr; $($name:ident => $item:literal),* $(,)?) => {$ (
        #[cfg(feature = "highs")]
        #[tokio::test]
        async fn $name() {
            success($asset, json!({"targets":[{"item":$item,"amount":1.0}]})).await;
        }
    )*};
}

item_cases!(BASE;
    base_iron => "iron-plate", base_copper => "copper-plate",
    base_steel => "steel-plate", base_gears => "iron-gear-wheel",
    base_cable => "copper-cable", base_green_circuit => "electronic-circuit",
    base_red_circuit => "advanced-circuit", base_blue_circuit => "processing-unit",
    base_plastic => "plastic-bar", base_sulfur => "sulfur", base_battery => "battery",
    base_engine => "engine-unit", base_electric_engine => "electric-engine-unit",
    base_robot_frame => "flying-robot-frame", base_rocket_fuel => "rocket-fuel",
    base_low_density => "low-density-structure", base_concrete => "concrete",
    base_red_science => "automation-science-pack", base_green_science => "logistic-science-pack",
    base_blue_science => "chemical-science-pack", base_military_science => "military-science-pack",
    base_purple_science => "production-science-pack", base_yellow_science => "utility-science-pack",
    base_transport_belt => "transport-belt", base_fast_belt => "fast-transport-belt",
    base_express_belt => "express-transport-belt", base_inserter => "inserter",
    base_piercing_ammo => "piercing-rounds-magazine", base_explosives => "explosives",
    base_solar_panel => "solar-panel", base_accumulator => "accumulator",
);

item_cases!(MODDED;
    modded_iron => "iron-plate", modded_copper => "copper-plate",
    modded_steel => "steel-plate", modded_gears => "iron-gear-wheel",
    modded_green_circuit => "electronic-circuit", modded_plastic => "plastic-bar",
    modded_sulfur => "sulfur", modded_battery => "battery",
    modded_red_circuit => "advanced-circuit", modded_blue_circuit => "processing-unit",
    modded_engine => "engine-unit", modded_low_density => "low-density-structure",
);

macro_rules! planet_cases {
    ($($name:ident => ($planet:literal, $item:literal)),* $(,)?) => {$ (
        #[cfg(feature = "highs")]
        #[tokio::test]
        async fn $name() {
            let mut args = json!({"planet":$planet,"targets":[{"item":$item,"amount":1.0}]});
            // Aquilo has no native iron/copper/oil production. Supply imports
            // explicitly; never silently relax the planner's strict supply.
            if $planet == "aquilo" {
                args["external_inputs"] = json!([
                    {"flow":"Electricity"}, {"flow":"Heat"},
                    {"flow":{"Item":{"id":"iron-plate","quality":"normal"}}},
                    {"flow":{"Item":{"id":"copper-plate","quality":"normal"}}},
                    {"flow":{"Item":{"id":"coal","quality":"normal"}}},
                    {"flow":{"Item":{"id":"stone","quality":"normal"}}},
                    {"flow":{"Item":{"id":"calcite","quality":"normal"}}},
                    {"flow":{"Item":{"id":"holmium-plate","quality":"normal"}}},
                    {"flow":{"Item":{"id":"processing-unit","quality":"normal"}}},
                    {"flow":{"Item":{"id":"low-density-structure","quality":"normal"}}},
                    {"flow":{"Fluid":{"name":"water","temperature":[15,15]}}},
                    {"flow":{"Fluid":{"name":"crude-oil","temperature":[25,25]}}}
                ]);
            }
            success(BASE, args).await;
        }
    )*};
}
planet_cases!(
    vulcanus_tungsten => ("vulcanus", "tungsten-plate"),
    vulcanus_carbide => ("vulcanus", "tungsten-carbide"),
    vulcanus_science => ("vulcanus", "metallurgic-science-pack"),
    fulgora_holmium => ("fulgora", "holmium-plate"),
    fulgora_science => ("fulgora", "electromagnetic-science-pack"),
    gleba_bioflux => ("gleba", "bioflux"),
    gleba_science => ("gleba", "agricultural-science-pack"),
    aquilo_lithium => ("aquilo", "lithium-plate"),
    aquilo_science => ("aquilo", "cryogenic-science-pack"),
);

macro_rules! imported_module_cases {
    ($($name:ident => ($item:literal, $import:literal)),* $(,)?) => {$ (
        #[cfg(feature = "highs")]
        #[tokio::test]
        async fn $name() {
            success(BASE, json!({"targets":[{"item":$item,"amount":1.0}],
                "external_inputs":[{"flow":{"Item":{"id":$import,"quality":"normal"}}}]})).await;
        }
    )*};
}
imported_module_cases!(
    base_speed_module => ("speed-module-3", "tungsten-carbide"),
    base_productivity_module => ("productivity-module-3", "biter-egg"),
    base_efficiency_module => ("efficiency-module-3", "spoilage"),
    base_quality_module => ("quality-module-3", "superconductor"),
);

#[cfg(feature = "highs")]
#[tokio::test]
async fn simultaneous_same_request_id_creates_only_one_project() {
    let _permit = GATE.acquire().await.unwrap();
    let mcp = handler(BASE);
    let args =
        json!({"targets":[{"item":"iron-plate","amount":1.0}],"request_id":"concurrent-retry"});
    let (a, b) = tokio::join!(start(&mcp, args.clone()), start(&mcp, args));
    // Drain both tasks even if the assertion below detects duplicate creation.
    let (a_state, b_state) = tokio::join!(finish(&mcp, &a), finish(&mcp, &b));
    assert_solved(&mcp, &a, &a_state);
    assert_solved(&mcp, &b, &b_state);
    assert_eq!(
        a["project"], b["project"],
        "concurrent retries created duplicate projects"
    );
    assert_eq!(a["factory"], b["factory"]);
    assert_eq!(
        mcp.host
            .state()
            .runtime
            .lock()
            .unwrap()
            .state()
            .project_rows()
            .len(),
        1
    );
}

#[cfg(feature = "highs")]
#[tokio::test]
async fn concurrent_distinct_requests_do_not_overwrite_each_other() {
    let _permit = GATE.acquire().await.unwrap();
    let mcp = handler(BASE);
    let (a, b) = tokio::join!(
        start(
            &mcp,
            json!({"targets":[{"item":"iron-plate","amount":1.0}],"request_id":"a"})
        ),
        start(
            &mcp,
            json!({"targets":[{"item":"copper-plate","amount":7.0}],"request_id":"b"})
        )
    );
    assert_ne!(a["project"], b["project"]);
    let (a_state, b_state) = tokio::join!(finish(&mcp, &a), finish(&mcp, &b));
    assert_solved(&mcp, &a, &a_state);
    assert_solved(&mcp, &b, &b_state);
    let runtime = mcp.host.state().runtime.lock().unwrap();
    assert_eq!(runtime.state().project_rows().len(), 2);
    for project in runtime.state().project_rows() {
        assert_eq!(project.scopes().len(), 1);
        let (_, factory) = project.factories().next().unwrap();
        assert_eq!(factory.target_count(), 1);
    }
}

/// dispatch 的并发幂等：同一个 request_id 同时进来，也只能应用一次。
/// （auto_plan 那条路径见 simultaneous_same_request_id_creates_only_one_project。）
#[tokio::test]
async fn concurrent_same_request_id_applies_dispatch_once() {
    let _permit = GATE.acquire().await.unwrap();
    let mcp = handler(BASE);
    let args = json!({
        "message": {"scope": "application", "action": {"new-project": {"name": "并发幂等"}}},
        "request_id": "dispatch-concurrent-retry",
    });
    let call = |args: Value| async {
        payload(
            mcp.dispatch(Parameters(serde_json::from_value(args).unwrap()))
                .await
                .unwrap(),
        )
    };
    let (a, b) = tokio::join!(call(args.clone()), call(args));
    // 一个真正执行、一个回放：两个回执指向同一批新建对象。
    assert_eq!(a["created"]["projects"], b["created"]["projects"]);
    assert!(
        a["idempotent_replay"].as_bool().unwrap_or(false)
            || b["idempotent_replay"].as_bool().unwrap_or(false),
        "同 id 的第二个调用必须回放：a={a} b={b}"
    );
    let projects = mcp
        .host
        .state()
        .runtime
        .lock()
        .unwrap()
        .state()
        .project_rows()
        .len();
    assert_eq!(projects, 1, "并发同 request_id 只应建一个项目");
}

#[tokio::test]
async fn dispatch_new_project_returns_its_empty_factory_and_replays_ids() {
    let _permit = GATE.acquire().await.unwrap();
    let mcp = handler(BASE);
    let args = json!({
        "message": {"scope":"application", "action":{"new-project":{"name":"空工厂"}}},
        "request_id":"project-with-default-factory"
    });
    let a = payload(
        mcp.dispatch(Parameters(serde_json::from_value(args.clone()).unwrap()))
            .await
            .unwrap(),
    );
    let b = payload(
        mcp.dispatch(Parameters(serde_json::from_value(args).unwrap()))
            .await
            .unwrap(),
    );
    assert_eq!(a["created"]["projects"].as_array().unwrap().len(), 1);
    assert_eq!(a["created"]["scopes"].as_array().unwrap().len(), 1);
    assert_eq!(a["created"], b["created"]);
    assert_eq!(b["idempotent_replay"], true);
    let runtime = mcp.host.state().runtime.lock().unwrap();
    let mut projects = runtime.state().project_rows();
    assert_eq!(projects.len(), 1);
    let project = projects.next().unwrap();
    assert_eq!(
        project.id().0,
        a["created"]["projects"][0].as_u64().unwrap()
    );
    assert_eq!(project.scopes().len(), 1);
    let (id, factory) = project.factories().next().unwrap();
    assert_eq!(id.0, a["created"]["scopes"][0].as_u64().unwrap());
    assert!(factory.is_empty());
    assert_eq!(factory.target_count(), 0);
    assert_eq!(factory.external_input_count(), 0);
}

#[tokio::test]
async fn temperature_edit_crosses_mcp_desktop_and_persistence_once() {
    use metatorio_runtime::{AppDocument, HistoryAction, RuntimeState};

    let _permit = GATE.acquire().await.unwrap();
    let mcp = handler(BASE);
    let state = mcp.host.state();
    let detail = prototype_detail(
        state,
        "asset".into(),
        "boiler".into(),
        "heat-exchanger".into(),
        None,
    )
    .unwrap()
    .unwrap();
    assert_eq!(detail.editor.heat_working_temperature, Some(500.));
    assert_eq!(
        detail.editor.boiler_mode.as_deref(),
        Some("output-to-separate-pipe")
    );
    let doc = AppDocument::from_projects(serde_json::from_value(json!([{
        "id": 1, "context_id": "asset", "settings":{"all_accessible": true},
        "scopes":[{"id": 2, "mechanics": [{"id": 3, "mechanic":{"activity":{
            "type":"boiler", "boiler":{"id":"heat-exchanger","quality":"normal"}, "fluid":"water"
        }}}]}]
    }])).unwrap());
    state
        .runtime
        .lock()
        .unwrap()
        .replace_workspace(RuntimeState::new(doc.clone()).unwrap())
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("exchanger.metatorio");
    crate::app::prepare_test_destination(&mcp.host, ProjectId(1), &path).await;
    let read = || serde_json::from_slice::<AppDocument>(&std::fs::read(&path).unwrap()).unwrap();
    let args = |value| {
        Parameters(
            serde_json::from_value(json!({
                "request_id":"temperature-attempt",
                "message":{"scope":"edit", "action":{"project":1,"target":2,"action":{
                    "mechanic":{"mechanic":3,"action":{"set-temperature":{"heat":value}}}
                }}}
            }))
            .unwrap(),
        )
    };
    assert!(mcp.dispatch(args(500.)).await.is_err());
    assert!(!path.exists());
    let base = state.runtime.lock().unwrap().input_version();
    let saved = payload(mcp.dispatch(args(500.01)).await.unwrap());
    assert_eq!(saved["changed"], true);
    let edited = read();
    let saved_row = &serde_json::to_value(&edited.projects[0].scopes[0]).unwrap()["mechanics"][0];
    assert_eq!(
        saved_row["mechanic"]["activity"]["heat_temperature"],
        500.01
    );
    // File keys are independent of editor roles. Automatic temperatures are
    // editable slots even after undo, so they must survive as explicit nulls.
    let editor_delta = |base: u64, heat: Option<f64>| {
        json!({
            "kind":"row", "project":1, "scope":2, "base":base, "index":0,
            "entry":{"id":3,"enabled":true,"mechanic":{
                "type":"boiler","machine":{"id":"heat-exchanger","quality":"normal"},
                "fluid":"water","input":null,"output":null,"heat":heat,"fuel":null
            }}
        })
    };
    let delta = crate::app::sync_document(&mcp.host, Some(0))
        .await
        .unwrap()
        .snapshot;
    // An in-process editor was drafting another temperature at revision 0
    // while the MCP client committed. It must not overwrite the newer value.
    let stale = crate::app::dispatch_at(
        &mcp.host,
        Some(base),
        serde_json::from_value(json!({
            "scope":"edit","action":{"project":1,"target":2,"action":{
                "mechanic":{"mechanic":3,"action":{"set-temperature":{"heat":515.0}}}
            }}
        }))
        .unwrap(),
    )
    .await
    .unwrap_err();
    assert_eq!(stale.code, "stale-document");
    assert_eq!(read(), edited);
    assert_eq!(
        state.runtime.lock().unwrap().state().revision(),
        delta.revision
    );
    assert_eq!(
        serde_json::to_value(&delta.update).unwrap(),
        editor_delta(0, Some(500.01))
    );
    let undo = crate::app::dispatch(
        &mcp.host,
        AppMessage::History {
            project: None,
            action: HistoryAction::Undo,
        },
    )
    .await
    .unwrap();
    assert_eq!(
        undo.history.focus.unwrap().target,
        Some(metatorio_runtime::FactoryId(2).into())
    );
    let restored = crate::app::sync_document(&mcp.host, Some(delta.revision))
        .await
        .unwrap()
        .snapshot;
    assert_eq!(restored.revision, undo.revision);
    assert!(restored.history.workspace.redo.is_some());
    assert_eq!(
        serde_json::to_value(&restored.update).unwrap(),
        editor_delta(delta.revision, None)
    );
    assert_eq!(read(), doc);
    let replay = payload(mcp.dispatch(args(500.01)).await.unwrap());
    assert_eq!(replay["idempotent_replay"], true);
    assert_eq!(export_for_comparison(state), doc);
    crate::app::dispatch(
        &mcp.host,
        AppMessage::History {
            project: None,
            action: HistoryAction::Redo,
        },
    )
    .await
    .unwrap();
    assert_eq!(read(), edited);
}

#[tokio::test]
async fn scripted_area_crosses_real_mcp_preview_commit_and_desktop_undo() {
    use metatorio_runtime::{AppDocument, HistoryAction, RuntimeState, analysis::LinearIndicator};

    let _permit = GATE.acquire().await.unwrap();
    let mcp = handler(BASE);
    let state = mcp.host.state();
    let area = LinearIndicator::parse(include_str!(
        "../../../../example/extensions/furnace-area.json"
    ))
    .unwrap();
    let metric = json!({"linear": area});
    let doc = AppDocument::from_projects(serde_json::from_value(json!([{
        "id":1,"context_id":"asset","settings":{"all_accessible":true},
        "scopes":[{"id":2, "settings":{"planet":"nauvis"}, "strict_source":true,
            "mechanics":[{"id":3, "enabled":true, "mechanic":{"activity":{
                "type":"recipe","machine":{"id":"electric-furnace","quality":"normal"},
                "recipe":{"id":"iron-plate","quality":"normal"}
            }}}],
            "targets":[{"id":4,"flow":{"flow":{"Item":{"id":"iron-plate","quality":"normal"}}},"amount":10.}],
            "external_inputs":[
                {"id":5,"flow":{"flow":{"Item":{"id":"iron-ore","quality":"normal"}}},"penalty":1.},
                {"id":6,"flow":{"flow":"Electricity"},"penalty":1e-6}
            ]
        }]
    }])).unwrap());
    state
        .runtime
        .lock()
        .unwrap()
        .replace_workspace(RuntimeState::new(doc.clone()).unwrap())
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("furnaces.metatorio");
    crate::app::prepare_test_destination(&mcp.host, ProjectId(1), &path).await;
    let analyze = |id, budgets: Value| {
        Parameters(serde_json::from_value(json!({
        "run_id":id,"point":0,"request":{"project":1,"scope":2,"candidates":false,
            "query":{"frontier":{"x":metric,"y":"cost","budget":12,"tolerance":1e-6,"budgets":budgets}}}
    })).unwrap())
    };
    // 10 plates/s * 3.2 s per craft / speed 2 * 9 tiles per furnace = 144.
    assert!(
        mcp.analyze_factory(analyze("short", json!([{"metric":metric,"max":143.}])))
            .await
            .is_err()
    );
    let result = payload(
        mcp.analyze_factory(analyze("layout", json!([])))
            .await
            .unwrap(),
    );
    let point = &result["report"]["result"]["frontier"]["points"][0];
    assert!(
        (point["x"].as_f64().unwrap() - 144.).abs() < 1e-6,
        "{result}"
    );
    assert!((point["mechanics"][0]["amount"].as_f64().unwrap() - 16.).abs() < 1e-6);
    assert_eq!(point["inspections"][0]["id"], "factory:equipment");
    assert!(
        (point["inspections"][0]["facts"][0]["value"]
            .as_f64()
            .unwrap()
            - 16.)
            .abs()
            < 1e-6
    );
    assert_eq!(point["inspections"].as_array().unwrap().len(), 1);
    assert!(!path.exists());
    assert_eq!(export_for_comparison(state), doc);
    let choice = || {
        Parameters(FrontierSelection {
            run_id: "layout".into(),
            frontier_ticket: result["frontier_ticket"].as_str().unwrap().to_owned(),
            index: 0,
        })
    };
    assert_eq!(
        payload(mcp.apply_frontier(choice()).await.unwrap())["changed"],
        true
    );
    assert!(mcp.apply_frontier(choice()).await.is_err());
    let read = || serde_json::from_slice::<AppDocument>(&std::fs::read(&path).unwrap()).unwrap();
    let applied = read();
    let budget = &applied.projects[0].factories().next().unwrap().budgets[0];
    assert_eq!(serde_json::to_value(&budget.metric).unwrap(), metric);
    assert!((budget.max.unwrap() - 144.).abs() < 1e-6);
    crate::app::dispatch(
        &mcp.host,
        AppMessage::History {
            project: None,
            action: HistoryAction::Undo,
        },
    )
    .await
    .unwrap();
    assert_eq!(read(), doc);
    crate::app::dispatch(
        &mcp.host,
        AppMessage::History {
            project: None,
            action: HistoryAction::Redo,
        },
    )
    .await
    .unwrap();
    assert_eq!(read(), applied);
}

#[cfg(feature = "highs")]
#[tokio::test]
async fn repeated_planning_keeps_equivalent_document_revision() {
    let _permit = GATE.acquire().await.unwrap();
    let mcp = handler(BASE);
    let ids = start(
        &mcp,
        json!({"targets":[{"item":"iron-plate","amount":1.0}]}),
    )
    .await;
    assert_solved(&mcp, &ids, &finish(&mcp, &ids).await);
    let project = ProjectId(ids["project"].as_u64().unwrap());
    let factory = FactoryId(ids["factory"].as_u64().unwrap());
    // This is a full persisted-factory equality check, including settings
    // not involved in the successful solve. Pin first, then export off-lock.
    let capture = || {
        mcp.host
            .state()
            .runtime
            .lock()
            .unwrap()
            .state()
            .read_snapshot()
    };
    let before = capture();
    let guard = mcp
        .host
        .state()
        .runtime
        .lock()
        .unwrap()
        .edit_guard(project)
        .unwrap();
    spawn_auto_plan(mcp.host.clone(), factory.into(), guard);
    assert_solved(&mcp, &ids, &finish(&mcp, &ids).await);
    let after = capture();
    assert_eq!(
        after.export_project(project).unwrap(),
        before.export_project(project).unwrap()
    );
    assert_eq!(after.revision(), before.revision());
}

#[cfg(feature = "highs")]
#[tokio::test]
async fn target_order_and_duplicate_targets_preserve_cost() {
    let _permit = GATE.acquire().await.unwrap();
    let mcp = handler(BASE);
    let configurations = [
        json!([{"item":"iron-plate","amount":2.0},{"item":"copper-plate","amount":1.0}]),
        json!([{"item":"copper-plate","amount":1.0},{"item":"iron-plate","amount":2.0}]),
        json!([{"item":"iron-plate","amount":1.0},{"item":"iron-plate","amount":1.0},{"item":"copper-plate","amount":1.0}]),
    ];
    let mut baseline = None;
    for targets in configurations {
        let ids = start(&mcp, json!({"targets":targets})).await;
        let cost = assert_solved(&mcp, &ids, &finish(&mcp, &ids).await);
        let first: f64 = *baseline.get_or_insert(cost);
        assert!(
            (cost - first).abs() <= first.abs().max(1.0) * 1e-5,
            "ordering or target splitting changed cost: {first} -> {cost}"
        );
    }
}

#[cfg(feature = "highs")]
#[tokio::test]
async fn nonfinite_target_rates_are_rejected_before_mutation() {
    let _permit = GATE.acquire().await.unwrap();
    let mcp = handler(BASE);
    for amount in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -0.0] {
        let mut params: AutoPlanParams = serde_json::from_value(json!({
            "targets":[{"item":"iron-plate","amount":1.0}]
        }))
        .unwrap();
        params.targets[0].amount = amount;
        assert!(mcp.auto_plan(Parameters(params)).await.is_err());
        assert!(
            mcp.host
                .state()
                .runtime
                .lock()
                .unwrap()
                .state()
                .project_rows()
                .next()
                .is_none()
        );
    }
}

#[cfg(feature = "highs")]
#[tokio::test]
async fn missing_active_context_rejects_without_creating_documents() {
    let mcp = FactoryTools::new(Arc::new(TestHost {
        state: FactorioEditor::default(),
    }));
    let params =
        serde_json::from_value(json!({"targets":[{"item":"iron-plate","amount":1.0}]})).unwrap();
    assert!(mcp.auto_plan(Parameters(params)).await.is_err());
    assert!(
        mcp.host
            .state()
            .runtime
            .lock()
            .unwrap()
            .state()
            .project_rows()
            .next()
            .is_none()
    );
}

#[cfg(feature = "highs")]
#[tokio::test]
async fn explicit_context_survives_active_context_change_during_planning() {
    let _permit = GATE.acquire().await.unwrap();
    let mcp = handler(BASE);
    let ids = start(
        &mcp,
        json!({"context_id":"asset","targets":[{"item":"steel-plate","amount":1.0}]}),
    )
    .await;
    mcp.host
        .state()
        .runtime
        .lock()
        .unwrap()
        .set_active_context(None);
    assert_solved(&mcp, &ids, &finish(&mcp, &ids).await);
}

#[cfg(feature = "highs")]
#[tokio::test]
async fn cheaper_external_supply_cannot_increase_optimal_cost() {
    let _permit = GATE.acquire().await.unwrap();
    let mcp = handler(BASE);
    let mut baseline: Option<f64> = None;
    for inputs in [
        json!([]),
        json!([{"flow":"Electricity","penalty":0.0}]),
        json!([{"flow":"Electricity","penalty":0.0},
            {"flow":{"Item":{"id":"iron-ore","quality":"normal"}},"penalty":0.0}]),
    ] {
        let ids = start(
            &mcp,
            json!({"targets":[{"item":"iron-plate","amount":1.0}],"external_inputs":inputs}),
        )
        .await;
        let cost = assert_solved(&mcp, &ids, &finish(&mcp, &ids).await);
        if let Some(previous) = baseline {
            assert!(cost <= previous + previous.max(1.0) * 1e-5);
        }
        baseline = Some(cost);
    }
}

#[cfg(feature = "highs")]
#[tokio::test]
async fn fluid_interval_target_and_explicit_import() {
    success(BASE, json!({"targets":[{"item":"steam","temperature":[165,500],"amount":10.0}],
        "external_inputs":[{"flow":{"Fluid":{"name":"water","temperature":[15,15]}},"penalty":0.1}]})).await;
}

/// Draft publication rejects attempts to create another factory or launch
/// a solve against provisional IDs. Check the actual rows behind the receipt.
#[cfg(feature = "highs")]
#[tokio::test]
async fn auto_plan_draft_publishes_ordered_resources_and_project_defaults() {
    let _permit = GATE.acquire().await.unwrap();
    let mcp = handler(BASE);
    let state = mcp.host.state();
    let task = state
        .runtime
        .lock()
        .unwrap()
        .new_project_task("asset")
        .unwrap();
    let index = catalog_for_store(state, "asset", task.store().clone())
        .await
        .unwrap();
    let iron = DualVar::item(IdWithQuality::from("iron-plate"));
    let legendary = |id: &str| IdWithQuality::new(id, "legendary");
    let copper = DualVar::item(legendary("copper-plate"));
    let speed = legendary("speed-module-3");
    let excluded = legendary("efficiency-module-3");
    let params: AutoPlanParams = serde_json::from_value(json!({
        "planet":"vulcanus", "major_quality":"legendary",
        "targets":[{"item":"iron-plate","amount":60.},
                   {"item":"copper-plate","quality":"legendary","amount":30.}],
        "external_inputs":[{"flow":iron}],
        "modules":{"best":true,"exclude":[excluded]},
        "beacons":[{"beacon":legendary("beacon"),"count":2,"share":8.,
                    "modules":[{"module":speed,"count":2}]}]
    }))
    .unwrap();
    let targets = resolve_auto_plan_targets(&index, task.store(), &params.targets).unwrap();
    let prepared = task
        .build("p".into(), "f".into(), |p, f| {
            auto_plan_body_messages(&params, p, f, &targets)
        })
        .unwrap();
    let mut runtime = state.runtime.lock().unwrap();
    let ids = prepared.publish(&mut runtime).unwrap().created;
    let project = runtime.state().read_project(ids.projects[0]).unwrap();
    let factory = project.scope(ids.single_factory().unwrap().into()).unwrap();
    assert_eq!(project.scopes().len(), 1);
    assert_eq!(
        factory.factory_environment().planet.as_deref(),
        Some("vulcanus")
    );
    assert_eq!(factory.target_count(), 2);
    assert_eq!(factory.target(0), (&iron.clone().into(), 60.));
    assert_eq!(factory.target(1), (&copper.clone().into(), 30.));
    assert_eq!(
        ids.targets,
        [factory.target_id(0).unwrap(), factory.target_id(1).unwrap()]
    );
    assert_eq!(factory.external_input_count(), 1);
    assert_eq!(factory.external_input(0), (&iron.clone().into(), 1.));
    assert_eq!(ids.external_inputs, [factory.external_input_id(0).unwrap()]);
    assert_eq!(
        project.setting::<fields::MajorQuality>().unwrap(),
        "legendary"
    );
    let modules = project.setting::<fields::EnumerateModules>().unwrap();
    assert!(modules.contains(&speed));
    assert!(!modules.contains(&excluded));
    let plans = project.setting::<fields::EnumerateBeacons>().unwrap();
    assert_eq!(plans.len(), 1);
    assert_eq!(
        plans[0].module_config.beacons,
        [BeaconConfig {
            beacon: legendary("beacon"),
            count: 2,
            share: 8.,
            modules: vec![(speed, 2)],
        }]
    );
}

#[cfg(feature = "highs")]
#[tokio::test]
async fn module_exclusion_is_applied_after_best_selection() {
    success(
        BASE,
        json!({"targets":[{"item":"electronic-circuit","amount":1.0}],
        "modules":{"best":true,"exclude":[
            {"id":"speed-module-3","quality":"normal"},
            {"id":"productivity-module-3","quality":"normal"},
            {"id":"efficiency-module-3","quality":"normal"},
            {"id":"quality-module-3","quality":"normal"}
        ]}}),
    )
    .await;
}

#[cfg(feature = "highs")]
#[tokio::test]
async fn impossible_temperature_is_rejected_before_creating_a_project() {
    let _permit = GATE.acquire().await.unwrap();
    let mcp = handler(BASE);
    let params = serde_json::from_value(
        json!({"targets":[{"item":"steam","temperature":[20000,20000],"amount":1.0}]}),
    )
    .unwrap();
    let error = mcp.auto_plan(Parameters(params)).await.unwrap_err();
    assert!(
        error.message.contains("steam") && error.message.contains("没有交集"),
        "{error:?}"
    );
    assert!(
        mcp.host
            .state()
            .runtime
            .lock()
            .unwrap()
            .state()
            .project_rows()
            .next()
            .is_none()
    );
}

/// Only explicitly declared import locations, using the item's own planet.
/// Aquilo is excluded. The report retains every unavailable target for review.
#[cfg(feature = "highs")]
#[tokio::test]
#[ignore = "real import-location sweep; run with --release; supports offset/limit"]
async fn stress_import_location_products() {
    import_location_tests::run_import_location_sweep().await;
}

#[cfg(feature = "highs")]
#[tokio::test]
async fn fluid_temperature_matrix() {
    for (item, temperature) in [
        ("water", None),
        ("steam", Some([165, 165])),
        ("steam", Some([500, 500])),
        ("petroleum-gas", None),
        ("lubricant", None),
        ("sulfuric-acid", None),
    ] {
        let mut target = json!({"item":item,"amount":1.0});
        if let Some(temperature) = temperature {
            target["temperature"] = json!(temperature);
        }
        success(BASE, json!({"targets":[target]})).await;
    }
}

#[cfg(feature = "highs")]
#[tokio::test]
async fn multi_target_shared_upstream() {
    success(
        BASE,
        json!({"targets":[
            {"item":"iron-plate","amount":3.0}, {"item":"steel-plate","amount":0.25},
            {"item":"electronic-circuit","amount":2.0}, {"item":"advanced-circuit","amount":0.1}
        ]}),
    )
    .await;
}

#[cfg(feature = "highs")]
#[tokio::test]
async fn external_input_supply_and_penalties() {
    success(
        BASE,
        json!({"context_id":"asset", "project_name":"外部供给", "factory_name":"test",
        "targets":[{"item":"processing-unit","amount":2.0}], "external_inputs":[
            {"flow":{"Item":{"id":"electronic-circuit","quality":"normal"}},"penalty":1.0},
            {"flow":{"Item":{"id":"advanced-circuit","quality":"normal"}},"penalty":100.0}
        ]}),
    )
    .await;
}

#[cfg(feature = "highs")]
#[tokio::test]
async fn request_id_replay_before_and_after_completion() {
    let _permit = GATE.acquire().await.unwrap();
    let mcp = handler(BASE);
    let args = json!({"targets":[{"item":"iron-plate","amount":1.0}],"request_id":"retry"});
    let restricted = mcp.server.clone().select(&["auto_plan".into()]).unwrap();
    let submit = async |server: &GameServer| {
        payload(
            test_client::call(server, "auto_plan", args.clone())
                .await
                .unwrap(),
        )
    };
    let ids = submit(&mcp.server).await;
    assert_eq!(ids["poll"]["tool"], "get_planning_state");
    let mut expected = ids.clone();
    expected["idempotent_replay"] = json!(true);
    assert_eq!(submit(&mcp.server).await, expected);
    let replay = submit(&restricted).await;
    assert_eq!(replay["idempotent_replay"], true);
    assert_eq!(replay["poll"]["tool"], Value::Null);
    assert_eq!(replay["poll"]["arguments"], ids["poll"]["arguments"]);
    let state = finish(&mcp, &ids).await;
    assert_solved(&mcp, &ids, &state);
    let revision = mcp.host.state().runtime.lock().unwrap().state().revision();
    assert_eq!(submit(&mcp.server).await, expected);
    let runtime = mcp.host.state().runtime.lock().unwrap();
    assert_eq!(runtime.state().revision(), revision);
    assert_eq!(runtime.state().project_rows().len(), 1);
}

#[cfg(feature = "highs")]
#[tokio::test]
async fn invalid_configuration_is_atomic_and_retryable() {
    let _permit = GATE.acquire().await.unwrap();
    let mcp = handler(BASE);
    let valid = json!({"targets":[{"item":"iron-plate","amount":1.0}],"request_id":"invalid"});
    let mut cases = vec![
        json!({"targets":[]}),
        json!({"targets":[{"item":"iron-plte","amount":1.0}]}),
        json!({"targets":[{"item":"iron-plate","amount":0.0}]}),
        json!({"targets":[{"item":"iron-plate","amount":-1.0}]}),
        json!({"targets":[{"item":"steam","amount":1.0,"temperature":[500,15]}]}),
        json!({"targets":[{"item":"iron-plate","amount":1.0,"temperature":[15,500]}]}),
    ];
    for (field, value) in [
        ("planet", json!("does-not-exist")),
        ("major_quality", json!("does-not-exist")),
        ("context_id", json!("missing-context")),
        ("modules", json!({"best":true,"quality":"does-not-exist"})),
        (
            "modules",
            json!({"exclude":[{"id":"bad-module","quality":"normal"}]}),
        ),
        (
            "beacons",
            json!([{"beacon":{"id":"bad-beacon","quality":"normal"},"modules":[]}]),
        ),
        (
            "external_inputs",
            json!([{"flow":{"Item":{"id":"bad-input","quality":"normal"}}}]),
        ),
    ] {
        let mut args = valid.clone();
        args[field] = value;
        cases.push(args);
    }
    for mut args in cases {
        args["request_id"] = json!("invalid");
        let result = mcp
            .auto_plan(Parameters(serde_json::from_value(args.clone()).unwrap()))
            .await;
        assert!(
            result.is_err(),
            "accepted invalid arguments: {args}: {result:?}"
        );
        assert!(
            mcp.host
                .state()
                .runtime
                .lock()
                .unwrap()
                .state()
                .project_rows()
                .next()
                .is_none(),
            "invalid call left a partial project: {args}"
        );
    }
    let ids = start(&mcp, valid).await;
    assert_ne!(ids["idempotent_replay"], true);
    assert_solved(&mcp, &ids, &finish(&mcp, &ids).await);
}

#[cfg(feature = "highs")]
#[tokio::test]
async fn result_pagination_preserves_totals_and_revision() {
    let _permit = GATE.acquire().await.unwrap();
    let mcp = handler(BASE);
    let ids = start(
        &mcp,
        json!({"targets":[{"item":"processing-unit","amount":1.0}]}),
    )
    .await;
    let full = finish(&mcp, &ids).await;
    assert_solved(&mcp, &ids, &full);
    let small = poll(&mcp, &ids, 1, 0).await;
    let second = poll(&mcp, &ids, 1, 1).await;
    let all = full["auto_plan"]["result"]["status"]["mechanics"]
        .as_array()
        .unwrap();
    assert!(all.len() > 1);
    for (page, index) in [(&small, 0), (&second, 1)] {
        assert_eq!(page["auto_plan"]["revision"], full["auto_plan"]["revision"]);
        assert_eq!(
            page["auto_plan"]["result"]["status"]["mechanics"],
            json!([all[index]])
        );
        assert_eq!(page["page"]["totals"]["auto_plan.mechanics"], all.len());
    }
}

#[cfg(feature = "highs")]
#[tokio::test]
#[ignore = "full-context module, beacon and quality enumeration; run explicitly"]
async fn stress_modules_beacons_quality_and_scale() {
    let limit = std::env::var("AUTOPLAN_STRESS_LIMIT")
        .ok()
        .map(|s| s.parse::<usize>().unwrap())
        .unwrap_or(usize::MAX);
    assert!(
        limit > 0,
        "AUTOPLAN_STRESS_LIMIT must allow at least one scenario"
    );
    let mut tested = 0;
    for quality in ["normal", "uncommon", "rare", "epic", "legendary"] {
        for amount in [1e-6, 1.0, 1e6] {
            for beacons in [
                json!([]),
                json!([{"beacon":{"id":"beacon","quality":quality},
                "count":8,"share":8.0,"modules":[{"module":{"id":"speed-module-3","quality":quality},"count":16}]}]),
            ] {
                if tested >= limit {
                    return;
                }
                eprintln!("module stress: quality={quality}, amount={amount}, beacons={beacons}");
                success(BASE, json!({"targets":[{"item":"electronic-circuit","quality":quality,"amount":amount}],
                    "major_quality":quality,"modules":{"best":true,"quality":quality},"beacons":beacons})).await;
                tested += 1;
            }
        }
    }
}

/// Keep the same factory, settings and target identity across both runs.
/// The second job starts with the first job's actual persisted mechanics.
#[cfg(feature = "highs")]
#[tokio::test]
#[ignore = "Fulgora with legendary modules, a fresh plan and a micro-rate replan"]
async fn fulgora_legendary_plant_auto_plan_scale_invariance() {
    let _permit = GATE.acquire().await.unwrap();
    let mcp = handler(BASE);
    let ids = start(
        &mcp,
        json!({
            "planet":"fulgora","major_quality":"legendary",
            "modules":{"best":true,"quality":"legendary"},
            "targets":[{"item":"electromagnetic-plant","quality":"legendary","amount":1.}]
        }),
    )
    .await;
    let unit = assert_solved(&mcp, &ids, &finish(&mcp, &ids).await);
    assert!(unit > 0.);
    let project = ProjectId(ids["project"].as_u64().unwrap());
    let factory = FactoryId(ids["factory"].as_u64().unwrap());
    let site = factory;
    let runtime = &mcp.host.state().runtime;
    let target = runtime
        .lock()
        .unwrap()
        .state()
        .read_scope(project, site)
        .unwrap()
        .target_id(0)
        .unwrap();
    let amount = 1e-6;
    crate::app::dispatch(
        &mcp.host,
        AppMessage::edit(
            project,
            site,
            ScopeAction::Target(TargetAction::SetAmount { target, amount }),
        ),
    )
    .await
    .unwrap();
    let guard = {
        let runtime = runtime.lock().unwrap();
        let scope = runtime.state().read_scope(project, site).unwrap();
        assert_eq!(scope.target_count(), 1);
        assert_eq!(scope.target_id(0), Some(target));
        assert_eq!(scope.target(0).1, amount);
        runtime.edit_guard(project).unwrap()
    };
    spawn_auto_plan(mcp.host.clone(), site, guard);
    let small = assert_solved(&mcp, &ids, &finish(&mcp, &ids).await) / amount;
    assert!(
        (unit - small).abs() <= 1e-5 * unit,
        "unit cost at 1/s = {unit}, at {amount}/s = {small}"
    );
}

#[cfg(feature = "highs")]
#[tokio::test]
#[ignore = "scale metamorphism over both complete asset contexts"]
async fn stress_scale_invariance() {
    let _permit = GATE.acquire().await.unwrap();
    for asset in [BASE, MODDED] {
        let mcp = handler(asset);
        for item in ["iron-plate", "electronic-circuit", "plastic-bar"] {
            let mut unit_cost = None;
            for amount in [1e-9, 1e-6, 0.001, 1.0, 1000.0, 1e6, 1e9] {
                eprintln!("[LP-SCALE] {asset}/{item}/{amount}");
                let ids = start(&mcp, json!({"targets":[{"item":item,"amount":amount}]})).await;
                let cost = assert_solved(&mcp, &ids, &finish(&mcp, &ids).await) / amount;
                let baseline: f64 = *unit_cost.get_or_insert(cost);
                assert!(
                    (cost - baseline).abs() <= baseline.abs().max(1e-9) * 1e-4,
                    "{asset}/{item}/{amount}: unit cost {cost}, baseline {baseline}"
                );
            }
        }
    }
}

#[cfg(feature = "highs")]
#[tokio::test]
async fn modded_large_plastic_target_preserves_solvability() {
    success(
        MODDED,
        json!({"targets":[{"item":"plastic-bar","amount":1e9}]}),
    )
    .await;
}

#[cfg(feature = "highs")]
#[tokio::test]
async fn epic_large_circuit_with_shared_beacons_preserves_solvability() {
    success(BASE, epic_beacon_request(1e6)).await;
}

#[cfg(feature = "highs")]
#[tokio::test]
async fn epic_unit_circuit_with_shared_beacons_preserves_solvability() {
    success(BASE, epic_beacon_request(1.0)).await;
}

// Absolute feasibility tolerances used to accept missing fusion cells at
// 1e-6/s, and a negative producer at 1/s. Check the compact persisted LP,
// not just a successful phase II status or an absolute cost tolerance.
#[cfg(feature = "highs")]
#[tokio::test]
async fn epic_shared_beacon_unit_cost_is_stable_at_micro_rates() {
    let _permit = GATE.acquire().await.unwrap();
    let mcp = handler(BASE);
    let mut reference = None;
    for amount in [1e6, 1., 0.005, 0.002, 0.001, 1e-6, 1e-9, 1e-12] {
        let ids = start(&mcp, epic_beacon_request(amount)).await;
        let cost = assert_solved(&mcp, &ids, &finish(&mcp, &ids).await) / amount;
        let expected: f64 = *reference.get_or_insert(cost);
        assert!(expected > 0.);
        assert!(
            (cost - expected).abs() <= 1e-8 * expected,
            "{amount}/s: {cost} vs {expected}"
        );
    }
}

#[cfg(feature = "highs")]
fn epic_beacon_request(amount: f64) -> Value {
    json!({
        "targets":[{"item":"electronic-circuit","quality":"epic","amount":amount}],
        "major_quality":"epic","modules":{"best":true,"quality":"epic"},
        "beacons":[{"beacon":{"id":"beacon","quality":"epic"},"count":8,"share":8.0,
            "modules":[{"module":{"id":"speed-module-3","quality":"epic"},"count":16}]}]
    })
}

#[cfg(feature = "highs")]
#[tokio::test]
async fn legendary_large_circuit_preserves_solvability() {
    success(
        BASE,
        json!({"targets":[{"item":"electronic-circuit","quality":"legendary","amount":1e6}],
            "major_quality":"legendary","modules":{"best":true,"quality":"legendary"}}),
    )
    .await;
}

#[cfg(feature = "highs")]
#[tokio::test]
async fn legendary_large_circuit_with_shared_beacons_preserves_solvability() {
    success(
        BASE,
        json!({"targets":[{"item":"electronic-circuit","quality":"legendary","amount":1e6}],
            "major_quality":"legendary","modules":{"best":true,"quality":"legendary"},
            "beacons":[{"beacon":{"id":"beacon","quality":"legendary"},"count":8,"share":8.0,
                "modules":[{"module":{"id":"speed-module-3","quality":"legendary"},"count":16}]}]}),
    )
    .await;
}
