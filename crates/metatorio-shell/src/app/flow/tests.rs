use super::*;
use crate::app::{DEMO_DUMP, mechanic_flow};
use metatorio_core::IdWithQuality;
use metatorio_data::store::PrototypeStore;
use metatorio_runtime::{
    AppDocument, AppMessage, FactoryAction, HistoryAction, MechanicAction, Runtime, TemperatureEdit,
};
use serde_json::{Value, json};
use std::path::PathBuf;

mod environment;

const PROJECT: ProjectId = ProjectId(1);
const FACTORY: FactoryId = FactoryId(2);
struct MemoryHost(AppState);
impl Host for MemoryHost {
    fn state(&self) -> &AppState {
        &self.0
    }
    fn app_data_dir(&self) -> PathBuf {
        panic!("previews must not write files")
    }
    fn emit(&self, _: &str, _: Value) {
        panic!("previews must not emit events")
    }
}

fn host(size: usize) -> Arc<dyn Host> {
    let mut dump: Value = serde_json::from_str(DEMO_DUMP).unwrap();
    dump["planet"] = json!({"home":{"solar_power_in_space":300}});
    dump["solar-panel"] = json!({"panel":{"production":"60kW"}});
    dump["quality"] = json!({"normal":{"level":0,"next":"rare"},"rare":{"level":2}});
    dump["fluid"]["water"] =
        json!({"heat_capacity":"200J","default_temperature":15,"max_temperature":100});
    let mut document: AppDocument = serde_json::from_value(json!({
        "projects":[{"id":1,"context_id":"demo","settings":{"all_accessible":true},
            "universes":[{"id":3}],
            "factories":[{"id":2, "settings":{"planet":"home","surface":"space-platform"},"mechanics":[
                {"id":10,"enabled":false,"mechanic":{"type":"recipe",
                 "recipe":{"id":"iron-gear-wheel","quality":"rare"},
                 "machine":{"id":"assembling-machine-1","quality":"normal"}}},
                {"id":11,"mechanic":{"type":"fluid-heat","fluid":"water","temperature":65}},
                {"id":12,"mechanic":{"type":"fluid-heat","fluid":"water","temperature":15}},
                {"id":13,"mechanic":{"type":"solar","solar_panel":{"id":"panel","quality":"normal"}}}
            ]}]
        }]
    })).unwrap();
    let entries = &mut document.projects[0].factories[0].mechanics;
    for index in entries.len()..size {
        let mut row = entries[0].clone();
        row.id = MechanicId(10 + index as u64);
        row.enabled = true;
        entries.push(row);
    }
    let mut runtime = Runtime::from_document(document).unwrap();
    runtime.install_context("demo".into(), PrototypeStore::load(&dump).unwrap());
    runtime.set_active_context(Some("demo".into()));
    let state = AppState::default();
    *state.runtime.lock().unwrap() = runtime;
    Arc::new(MemoryHost(state))
}

#[tokio::test]
async fn batch_preserves_order_empty_rows_quality_temperature_and_environment() {
    let host = host(4);
    let snapshot = {
        let runtime = host.state().runtime.lock().unwrap();
        let inputs = runtime.project_settings_snapshot(PROJECT).unwrap();
        let snapshot = runtime.solve_snapshot_inputs(PROJECT, FACTORY).unwrap();
        assert_eq!(inputs.selected, snapshot.selected);
        assert_eq!(inputs.revision, snapshot.revision);
        snapshot
    };
    let rows = vec![
        (3, MechanicId(13)),
        (1, MechanicId(11)),
        (0, MechanicId(10)),
        (2, MechanicId(12)),
        (0, MechanicId(10)),
        (1, MechanicId(12)),
        (9, MechanicId(11)),
    ];
    let flows = mechanic_flow_batch(&host, PROJECT, FACTORY, 0, rows.clone())
        .await
        .unwrap();
    assert_eq!(flows.len(), rows.len());
    for ((_, id), result) in rows.iter().zip(&flows).take(5) {
        let full = mechanic_flow_from_snapshot(&snapshot, *id).unwrap();
        assert_eq!(result.as_ref().unwrap(), &full);
        assert_eq!(
            mechanic_flow(&host, PROJECT, FACTORY, *id).await.unwrap(),
            full
        );
    }
    // Disabled rows still preview coefficients. Empty is not a failed lookup.
    let Some([(DualVar::Electricity, watts)]) = flows[0].as_deref() else {
        panic!("unexpected solar flows: {:?}", flows[0]);
    };
    // Prototype energy unit conversion can round 60 kW * 300% by one ULP.
    assert!(watts.to_bits().abs_diff(180_000_f64.to_bits()) <= 1);
    let heat = flows[1].as_ref().unwrap();
    assert!(heat.contains(&(
        DualVar::Fluid {
            name: "water".into(),
            temperature: [65, 65]
        },
        -1.0
    )));
    assert!(heat.contains(&(
        DualVar::FluidHeat {
            filter: "water".into()
        },
        10_000.0
    )));
    assert!(flows[2].as_ref().unwrap().contains(&(
        DualVar::Item(IdWithQuality::new("iron-plate", "rare")),
        -2.0
    )));
    assert_eq!(flows[3], Some(vec![]));
    assert_eq!(flows[5..], [None, None]);
    assert!(
        mechanic_flow(&host, PROJECT, FACTORY, MechanicId(99))
            .await
            .is_err()
    );
    let runtime = host.state().runtime.lock().unwrap();
    assert_eq!(runtime.state().revision, 0);
    assert!(!runtime.state().history_status().can_undo);
    assert!(
        runtime
            .project_settings_snapshot(PROJECT)
            .unwrap()
            .has_cached_accessibility()
    );
}

#[tokio::test]
async fn profile_conflicts_are_diagnostic_without_poisoning_the_rest_of_a_page() {
    use metatorio_data::profile::{context_id, prepare};
    use metatorio_runtime::UniverseId;

    let raw = serde_json::to_vec(&json!({
        "module":{"script-module":{"hidden":true,"category":"speed","effect":{"speed":0.5}}},
        "assembling-machine":{"press":{"crafting_speed":1,"crafting_categories":["crafting"],
            "module_slots":1,"energy_source":{"type":"void"}}},
        "recipe":{"craft":{"enabled":true,"energy_required":1,
            "results":[{"type":"item","name":"part","amount":1}]}},
        "item":{"part":{}}
    }))
    .unwrap();
    let rules = json!({"version":2,"base_context":context_id(&raw),
        "save":"test","force":"player","revision":"1",
        "selections":[{"source":"demo","choice":"mode","reserved_modules":["script-module"]}]});
    let store = prepare(&raw, &rules.to_string()).unwrap().store;
    let valid = json!({"type":"recipe","machine":IdWithQuality::from("press"),
        "recipe":IdWithQuality::from("craft")});
    let mut stale = valid.clone();
    stale["module_config"] = json!({"modules":[IdWithQuality::from("script-module")]});
    let mut runtime = Runtime::from_document(
        serde_json::from_value(json!({
            "projects":[{"id":1,"context_id":"demo","settings":{"all_accessible":true},
                "factories":[{"id":2,"mechanics":[
                    {"id":10,"enabled":false,"mechanic":stale},
                    {"id":11,"enabled":false,"mechanic":valid}
                ]}],
                "universes":[{"id":3,"mechanics":[{"id":12,"enabled":true,
                    "mechanic":{"type":"local","location":Location::Space,"mechanic":stale}}]}]
            }]
        }))
        .unwrap(),
    )
    .unwrap();
    runtime.install_context("demo".into(), store);
    let version = runtime.input_version();
    let snapshot = runtime.solve_snapshot_inputs(PROJECT, FACTORY).unwrap();
    let state = AppState::default();
    *state.runtime.lock().unwrap() = runtime;
    let host: Arc<dyn Host> = Arc::new(MemoryHost(state));
    let page = mechanic_flow_batch(
        &host,
        PROJECT,
        FACTORY,
        0,
        vec![(0, MechanicId(10)), (1, MechanicId(11))],
    )
    .await
    .unwrap();
    assert_eq!(page[0], None);
    let good = mechanic_flow_for(host.state(), PROJECT, FACTORY, MechanicId(11))
        .await
        .unwrap();
    assert!(good.contains(&(DualVar::Item("part".into()), 1.)));
    assert_eq!(page[1], Some(good));
    for error in [
        mechanic_flow_for(host.state(), PROJECT, FACTORY, MechanicId(10))
            .await
            .unwrap_err(),
        mechanic_flow_from_snapshot(&snapshot, MechanicId(10)).unwrap_err(),
        mechanic_columns(
            &host,
            PROJECT,
            AnalysisScope::Factory(FACTORY),
            version,
            0,
            MechanicId(10),
        )
        .await
        .unwrap_err(),
        mechanic_columns(
            &host,
            PROJECT,
            AnalysisScope::Universe(UniverseId(3)),
            version,
            0,
            MechanicId(12),
        )
        .await
        .unwrap_err(),
    ] {
        assert!(error.contains("script-module"), "{error}");
    }
}

#[tokio::test]
async fn batch_checks_scope_revision_after_edits_undo_redo_and_page_size() {
    let host = host(4);
    let read =
        |version| mechanic_flow_batch(&host, PROJECT, FACTORY, version, vec![(1, MechanicId(11))]);
    let edit = |message| {
        host.state()
            .runtime
            .lock()
            .unwrap()
            .dispatch(message)
            .unwrap()
            .revision
    };
    let old = read(0).await.unwrap();
    let changed = edit(AppMessage::Factory {
        project: PROJECT,
        factory: FACTORY,
        action: FactoryAction::Mechanic {
            mechanic: MechanicId(11),
            action: MechanicAction::SetTemperature(TemperatureEdit::Input(Some(75))),
        },
    });
    assert!(read(0).await.is_err());
    let new = read(changed).await.unwrap();
    assert_ne!(new, old);
    let undo = edit(AppMessage::History(HistoryAction::Undo));
    assert!(read(changed).await.is_err());
    assert_eq!(read(undo).await.unwrap(), old);
    let redo = edit(AppMessage::History(HistoryAction::Redo));
    assert_eq!(read(redo).await.unwrap(), new);
    assert!(
        mechanic_flow_batch(
            &host,
            PROJECT,
            FactoryId(3),
            redo,
            vec![(1, MechanicId(11))]
        )
        .await
        .is_err()
    );
    assert!(
        mechanic_flow_batch(
            &host,
            PROJECT,
            FACTORY,
            redo,
            vec![(1, MechanicId(11)); MECHANIC_FLOW_BATCH_LIMIT + 1]
        )
        .await
        .is_err()
    );
}

#[tokio::test]
#[ignore = "manual comparison; run in release mode with --ignored --nocapture"]
async fn benchmark_mechanic_flow_pages() {
    use std::time::Instant;
    let host = host(10_000);
    let rows: Vec<_> = (0..10_000)
        .map(|index| (index, MechanicId(10 + index as u64)))
        .collect();
    // Warm access to prototypes, the blocking pool and the accessibility cache.
    mechanic_flow_batch(&host, PROJECT, FACTORY, 0, rows[..4].to_vec())
        .await
        .unwrap();
    // Bound work on the old path. It cloned the full project and factory
    // for every item, even if only the first screen was visible.
    let start = Instant::now();
    let mut reference = Vec::new();
    for (_, id) in &rows[..32] {
        let full = host
            .state()
            .runtime
            .lock()
            .unwrap()
            .solve_snapshot_inputs(PROJECT, FACTORY)
            .unwrap();
        reference.push(Some(mechanic_flow_from_snapshot(&full, *id).unwrap()));
    }
    eprintln!(
        "32 separate full snapshots and expansions: {:?}",
        start.elapsed()
    );
    let start = Instant::now();
    let first = mechanic_flow_batch(&host, PROJECT, FACTORY, 0, rows[..32].to_vec())
        .await
        .unwrap();
    eprintln!("32 rows in one page: {:?}", start.elapsed());
    assert_eq!(first, reference);
    let start = Instant::now();
    let mut actual = Vec::new();
    for page in rows.chunks(MECHANIC_FLOW_BATCH_LIMIT) {
        let results = mechanic_flow_batch(&host, PROJECT, FACTORY, 0, page.to_vec())
            .await
            .unwrap();
        assert_eq!(results.len(), page.len());
        actual.extend(results);
    }
    eprintln!(
        "10000 rows in {} pages: {:?}",
        rows.chunks(MECHANIC_FLOW_BATCH_LIMIT).len(),
        start.elapsed()
    );
    assert_eq!(actual[..32], reference);
    assert!(actual.iter().all(Option::is_some));
}

/// Manual comparison on the same installed catalog and identical first four
/// mechanics, with and without ten thousand unrelated recipe rows.
#[tokio::test]
#[ignore = "manual timing"]
async fn time_environment_reads() {
    use crate::app::{implicit_sources, solar_balance};
    for rows in [4, 10_004] {
        let host = host(rows);
        let query = || async {
            assert!(
                implicit_sources(&host, PROJECT, FACTORY)
                    .await
                    .unwrap()
                    .is_empty()
            );
            let balance = solar_balance(&host, PROJECT, FACTORY, MechanicId(13))
                .await
                .unwrap()
                .unwrap();
            assert!(balance.continuous_daylight);
            assert!((balance.peak_power - 180_000.).abs() < 1e-9);
        };
        query().await;
        let mut times = Vec::new();
        for _ in 0..32 {
            let start = std::time::Instant::now();
            query().await;
            times.push(start.elapsed());
        }
        times.sort_unstable();
        eprintln!(
            "{rows} rows, implicit_sources + solar_balance, warm: median={:?} p95={:?}",
            (times[15] + times[16]) / 2,
            times[30]
        );
    }
}
