use super::*;
use crate::app::DEMO_DUMP;
use crate::host::testing::NoEffects as MemoryHost;
use metatorio_core::{DualVar, IdWithQuality, Location, Resource};
use metatorio_data::store::PrototypeStore;
use metatorio_runtime::{
    AppDocument, AppMessage, FactoryId, HistoryAction, MechanicAction, Runtime, ScopeAction,
    TemperatureEdit,
};
use serde_json::{Value, json};

mod environment;
mod located;

const PROJECT: ProjectId = ProjectId(1);
const FACTORY: FactoryId = FactoryId(2);

fn at(
    host: &Arc<dyn FactorioHost>,
    scope: impl Into<AnalysisScope>,
    revision: u64,
) -> PreviewRequest {
    PreviewRequest {
        revision,
        ..request(host.state(), PROJECT, scope)
    }
}

fn columns(previews: Vec<Option<MechanicPreview>>) -> Vec<Option<MechanicColumn>> {
    previews
        .into_iter()
        .map(|p| {
            p.map(|p| {
                assert_eq!(p.expansion.error, None);
                p.expansion.flows.unwrap_or_default()
            })
        })
        .collect()
}

fn local(activity: Value) -> Value {
    json!({"activity":activity})
}

fn host(size: usize) -> Arc<dyn FactorioHost> {
    with_heat_input(size, None)
}

fn with_heat_input(size: usize, temperature: Option<i32>) -> Arc<dyn FactorioHost> {
    let mut dump: Value = serde_json::from_str(DEMO_DUMP).unwrap();
    dump["planet"] = json!({"home":{"solar_power_in_space":300, "map_gen_settings":{"autoplace_controls":{"patches":{}}}}});
    dump["resource"]["patch"] =
        json!({"autoplace":{"control":"patches"},"minable":{"mining_time":1,"result":"iron-ore"}});
    dump["solar-panel"] = json!({"panel":{"production":"60kW"}});
    dump["quality"] = json!({"normal":{"level":0,"next":"rare"},"rare":{"level":2}});
    dump["fluid"]["water"] =
        json!({"heat_capacity":"200J","default_temperature":15,"max_temperature":100});
    let mut document = AppDocument::from_projects(serde_json::from_value(json!([{
        "id":1,"context_id":"demo","settings":{"all_accessible":true},
        "scopes":[{"id":2, "settings":{"planet":"home","surface":"space-platform"},"mechanics":[
            {"id":10,"enabled":false,"mechanic":local(json!({"type":"recipe",
             "recipe":{"id":"iron-gear-wheel","quality":"rare"},
             "machine":{"id":"assembling-machine-1","quality":"normal"}}))},
            {"id":11,"mechanic":local(json!({"type":"fluid-heat","fluid":"water","temperature":65}))},
            {"id":12,"mechanic":local(json!({"type":"fluid-heat","fluid":"water","temperature":temperature}))},
            {"id":13,"mechanic":local(json!({"type":"solar","solar_panel":{"id":"panel","quality":"normal"}}))}
        ]}, {"id":3}]
    }])).unwrap());
    let entries = &mut document.projects[0].scopes[0].mechanics;
    for index in entries.len()..size {
        let mut row = entries[0].clone();
        row.id = MechanicId(10 + index as u64);
        row.enabled = true;
        entries.push(row);
    }
    let mut runtime = Runtime::from_document(document).unwrap();
    runtime
        .install_context("demo".into(), PrototypeStore::load(&dump).unwrap())
        .unwrap();
    runtime.set_active_context(Some("demo".into()));
    let state = FactorioEditor::default();
    *state.runtime.lock().unwrap() = runtime;
    Arc::new(MemoryHost(state))
}

#[tokio::test]
async fn process_preview_reads_the_pinned_key_with_gross_returns_before_any_row_exists() {
    use ecs_app::App;
    use metatorio_core::{Process, ProcessKey};
    use metatorio_games::{Games, Provider};
    use metatorio_runtime::factorio::{self, processes};
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn item(name: &str) -> Resource {
        Resource::from(DualVar::item(name.into()))
    }
    let imports = Arc::new(AtomicUsize::new(0));
    let count = imports.clone();
    let mut app = App::new().add(factorio::install);
    app.provide::<Provider>(processes::compiled_provider(
        "pickup",
        1,
        "Pickup",
        "No installed machine",
        |_| {
            Ok(vec![processes::Declaration {
                id: "collect".into(),
                title: "收取".into(),
                facets: vec![],
                process: Process {
                    base_cost: 2.,
                    ports: vec![(item("die"), 1.)],
                    ..Default::default()
                },
            }])
        },
    ));
    app.provide::<Provider>(processes::compiled_provider(
        "press",
        3,
        "Press",
        "Two modes with identical labels and net coefficients",
        move |_| {
            count.fetch_add(1, Ordering::Relaxed);
            let mode = |id: &str, ports| processes::Declaration {
                id: id.into(),
                title: "Stamping".into(),
                facets: vec![],
                process: Process {
                    required_tile: Some("coast".into()),
                    machine: Some("press".into()),
                    watts: 25.,
                    ports,
                    ..Default::default()
                },
            };
            Ok(vec![
                mode("single", vec![(item("plate"), -1.)]),
                mode(
                    "cycle",
                    vec![
                        (item("plate"), -20.),
                        (item("plate"), 19.),
                        (item("die"), -2.),
                        (
                            Resource::new(Location::planet("cold"), item("die").flow),
                            2.,
                        ),
                    ],
                ),
            ])
        },
    ));
    let document = AppDocument::from_projects(
        serde_json::from_value(json!([{
            "id":1,"context_id":"modes","scopes":[{"id":2,"settings":{"planet":"cold"}},{"id":3}]
        }]))
        .unwrap(),
    );
    let mut runtime = Runtime::from_document(document).unwrap();
    runtime
        .install_games(app.try_finish(Games::assemble).unwrap())
        .unwrap();
    let dump = json!({
        "item":{"plate":{"stack_size":10}, "die":{"stack_size":1}},
        "container":{"press":{"inventory_size":1,"collision_box":[[0,0],[1,1]],
            "collision_mask":{"layers":{"blocked":true}},"heating_energy":"3kW"}},
        "tile":{"coast":{},"land":{"collision_mask":{"layers":{"blocked":true}}}},
        "planet":{
            "cold":{"entities_require_heating":true,"map_gen_settings":{"autoplace_settings":{"tile":{"settings":{"land":{}}}}}},
            "warm":{"map_gen_settings":{"autoplace_settings":{"tile":{"settings":{"coast":{}}}}}}
        }
    });
    let store = PrototypeStore::load_with(&dump, |b| runtime.catalog_passes().attach(b)).unwrap();
    let pickup = metatorio_factorio_recommend::suggest_for_flow(&store, item("die"))
        .into_iter()
        .find(|s| s.role == "producer" && s.name == "pickup/collect@1")
        .unwrap()
        .preset;
    runtime.install_context("modes".into(), store).unwrap();
    let state = FactorioEditor::default();
    *state.runtime.lock().unwrap() = runtime;
    let host: Arc<dyn FactorioHost> = Arc::new(MemoryHost(state));
    let factory = request(host.state(), PROJECT, FACTORY);
    let ambient = request(host.state(), PROJECT, FactoryId(3));
    let key = |id: &str| ProcessKey {
        provider: "press".into(),
        revision: 3,
        id: id.into(),
    };
    let single = process_preview(&host, factory.clone(), key("single"), None)
        .await
        .unwrap();
    assert_eq!(single.site.planet.as_deref(), Some("cold"));
    assert_eq!(single.site.heating_watts, 3000.);
    assert_eq!(single.site.missing_tile.as_deref(), Some("coast"));
    assert!(!single.site.machine_allowed);
    assert!(!single.site.ignore_surface_conditions);
    let orbit = process_preview(
        &host,
        ambient.clone(),
        key("cycle"),
        Some(Location::space()),
    )
    .await
    .unwrap();
    assert_eq!(orbit.site.surface.as_deref(), Some("space-platform"));
    assert_eq!(orbit.site.heating_watts, 0.);
    let unplaced = process_preview(&host, ambient, key("cycle"), None)
        .await
        .unwrap();
    assert!(unplaced.net.contains(&(item("die"), -2.)));

    // Only the return is fixed to the cold site. It cancels the relative
    // die input there, but the two inventories stay distinct elsewhere.
    let at = |site: &str, name: &str| Resource::new(Location::planet(site), item(name).flow);
    let direct = process_preview(
        &host,
        factory.clone(),
        ProcessKey::new("pickup", 1, &"collect".to_owned()).unwrap(),
        None,
    )
    .await
    .unwrap();
    assert!(direct.machine.is_none());
    assert_eq!(direct.net, [(at("cold", "die"), 1.)]);
    let drafted = preview_template(&host, factory.clone(), pickup, None)
        .await
        .unwrap();
    assert_eq!(drafted.expansion.flows.unwrap(), direct.net);
    assert!(drafted.configuration.machine.is_none() && drafted.controls.is_none());
    let warm = process_preview(
        &host,
        factory.clone(),
        key("cycle"),
        Some(Location::planet("warm")),
    )
    .await
    .unwrap();
    assert_eq!(warm.site.heating_watts, 0.);
    assert_eq!(warm.site.planet.as_deref(), Some("warm"));
    assert_eq!(warm.site.missing_tile, None);
    assert!(warm.site.machine_allowed);
    assert!(warm.net.contains(&(at("warm", "die"), -2.)));
    assert!(warm.net.contains(&(at("cold", "die"), 2.)));
    assert_eq!(warm.returns, [(at("warm", "plate"), -20., 19.)]);
    let cycle = process_preview(&host, factory.clone(), key("cycle"), None)
        .await
        .unwrap();
    assert_eq!(cycle.machine, Some(IdWithQuality::new("press", "normal")));
    assert_eq!(single.machine, cycle.machine);
    assert_eq!(single.net, cycle.net);
    assert_eq!(cycle.net.len(), 2);
    assert!(cycle.net.contains(&(at("cold", "plate"), -1.)));
    assert!(cycle.net.contains(&(
        Resource::new(Location::planet("cold"), DualVar::electricity()),
        -25.
    )));
    assert!(single.returns.is_empty());
    assert_eq!(cycle.returns.len(), 2);
    assert!(cycle.returns.contains(&(at("cold", "plate"), -20., 19.)));
    assert!(cycle.returns.contains(&(at("cold", "die"), -2., 2.)));

    // A selected template goes through the physical expansion too. The
    // cold site requires a separate heating flow even though the nominal
    // operating point is identical. The return loop survives both views.
    let before = host.state().runtime.lock().unwrap().state().checkpoint();
    let planned = metatorio_runtime::NewMechanic::new(metatorio_runtime::MechanicKind::Process)
        .with(metatorio_runtime::MechanicAction::Select(
            metatorio_runtime::SelectionEdit::Process(key("cycle")),
        ));
    let rated = preview_template(&host, factory.clone(), planned.clone(), None)
        .await
        .unwrap();
    assert_eq!(rated.site.unwrap().heating_watts, 3000.);
    assert!(rated.expansion.flows.unwrap().contains(&(
        Resource::new(Location::planet("cold"), DualVar::heat()),
        -3000.
    )));
    assert_eq!(rated.expansion.returns, cycle.returns);
    assert_eq!(rated.configuration.machine, cycle.machine);

    // A key alone cannot determine the payload. With an actual selection
    // both inventories are visible even though no machine is installed.
    let route = metatorio_core::process::orbital_drop();
    assert!(
        process_preview(&host, factory.clone(), route.clone(), None)
            .await
            .is_err()
    );
    let peer = Location::orbit("cold").named("dock");
    let drop = metatorio_runtime::NewMechanic::new(metatorio_runtime::MechanicKind::Process)
        .with(MechanicAction::Select(
            metatorio_runtime::SelectionEdit::Process(route),
        ))
        .with(MechanicAction::Select(
            metatorio_runtime::SelectionEdit::Item("plate".into()),
        ))
        .with(MechanicAction::SetPeer(peer.clone()));
    let delivery = preview_template(&host, factory.clone(), drop, Some(Location::planet("cold")))
        .await
        .unwrap();
    assert!(delivery.configuration.machine.is_none() && delivery.controls.is_none());
    let flows = delivery.expansion.flows.unwrap();
    assert!(flows.contains(&(at("cold", "plate"), 1.)));
    assert!(flows.contains(&(Resource::new(peer, item("plate").flow), -1.)));
    assert_eq!(
        before,
        host.state().runtime.lock().unwrap().state().checkpoint()
    );

    let mut obsolete = key("cycle");
    obsolete.revision += 1;
    assert!(
        process_preview(&host, factory.clone(), obsolete, None)
            .await
            .is_err()
    );
    let mut stale = factory.clone();
    stale.session.push('x');
    assert!(
        process_preview(&host, stale, key("cycle"), None)
            .await
            .is_err()
    );
    let mut stale = factory;
    stale.context_generation = stale.context_generation.map(|g| g + 1);
    assert!(
        process_preview(&host, stale.clone(), key("cycle"), None)
            .await
            .is_err()
    );
    assert!(
        preview_template(&host, stale.clone(), planned, None)
            .await
            .is_err()
    );
    stale.context_generation = None;
    assert!(
        process_preview(&host, stale, key("cycle"), None)
            .await
            .is_err()
    );
    assert_eq!(imports.load(Ordering::Relaxed), 1);
}

#[tokio::test]
async fn a_configured_converter_at_the_default_grade_is_not_an_unfinished_draft() {
    let host = with_heat_input(4, Some(15));
    let page = mechanic_preview_batch(
        &host,
        at(&host, FACTORY, 0),
        vec![(2, MechanicId(12)), (1, MechanicId(11))],
    )
    .await
    .unwrap();
    let rejected = page[0].as_ref().unwrap();
    assert!(
        rejected
            .expansion
            .error
            .as_deref()
            .is_some_and(|e| e.contains("15℃") && e.contains("water"))
    );
    assert!(rejected.expansion.flows.is_none());
    assert!(page[1].as_ref().unwrap().expansion.error.is_none());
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
    let flows = mechanic_preview_batch(&host, at(&host, FACTORY, 0), rows.clone())
        .await
        .unwrap();
    assert_eq!(flows.len(), rows.len());
    assert!(flows[0].as_ref().unwrap().expansion.solar_balance.is_some());
    for (preview, (_, id)) in flows.iter().zip(&rows).take(5) {
        assert_eq!(preview.as_ref().unwrap().id, *id);
    }
    let flows = columns(flows);
    for ((_, id), result) in rows.iter().zip(&flows).take(5) {
        let full = mechanic_flow_from_snapshot(&snapshot, *id).unwrap();
        assert_eq!(result.as_ref().unwrap(), &full);
    }
    // Disabled rows still preview coefficients. Empty is not a failed lookup.
    let Some([(flow, watts)]) = flows[0].as_deref() else {
        panic!("unexpected solar flows: {:?}", flows[0]);
    };
    let orbit = |key| Resource::new(Location::orbit("home"), key);
    assert_eq!(flow, &orbit(DualVar::electricity()));
    // Prototype energy unit conversion can round 60 kW * 300% by one ULP.
    assert!(watts.to_bits().abs_diff(180_000_f64.to_bits()) <= 1);
    let heat = flows[1].as_ref().unwrap();
    assert!(heat.contains(&(orbit(DualVar::fluid("water".into(), [65.into(); 2])), -1.0)));
    assert!(heat.contains(&(orbit(DualVar::fluid_heat("water".into())), 10_000.0)));
    assert!(flows[2].as_ref().unwrap().contains(&(
        orbit(DualVar::item(IdWithQuality::new("iron-plate", "rare"))),
        -2.0
    )));
    assert_eq!(flows[3], Some(vec![]));
    assert_eq!(flows[5..], [None, None]);
    let runtime = host.state().runtime.lock().unwrap();
    assert_eq!(runtime.state().revision(), 0);
    assert!(runtime.state().history_status().workspace.undo.is_none());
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
    let mut runtime = Runtime::from_document(AppDocument::from_projects(
        serde_json::from_value(json!([{
            "id":1,"context_id":"demo","settings":{"all_accessible":true},
            "scopes":[{"id":2,"mechanics":[
                {"id":10,"enabled":false,"mechanic":local(stale.clone())},
                {"id":11,"enabled":false,"mechanic":local(valid)},
                {"id":12,"enabled":true,
                 "mechanic":{"location":Location::space(),"activity":stale}}
            ]}]
        }]))
        .unwrap(),
    ))
    .unwrap();
    runtime.install_context("demo".into(), store).unwrap();
    let version = runtime.input_version();
    let snapshot = runtime.solve_snapshot_inputs(PROJECT, FACTORY).unwrap();
    let state = FactorioEditor::default();
    *state.runtime.lock().unwrap() = runtime;
    let host: Arc<dyn FactorioHost> = Arc::new(MemoryHost(state));
    let page = mechanic_preview_batch(
        &host,
        at(&host, FACTORY, 0),
        vec![(0, MechanicId(10)), (1, MechanicId(11))],
    )
    .await
    .unwrap();
    let bad = page[0].as_ref().unwrap();
    assert!(bad.expansion.flows.is_none());
    assert_eq!(bad.id, MechanicId(10));
    let good = page[1].as_ref().unwrap();
    assert_eq!(good.expansion.error, None);
    assert!(
        good.expansion
            .flows
            .as_ref()
            .unwrap()
            .contains(&(Resource::from(DualVar::item("part".into())), 1.))
    );
    for error in [
        bad.expansion.error.clone().unwrap(),
        mechanic_flow_from_snapshot(&snapshot, MechanicId(10)).unwrap_err(),
        mechanic_preview(&host, PROJECT, FACTORY, version, 0, MechanicId(10))
            .await
            .unwrap()
            .expansion
            .error
            .unwrap(),
        mechanic_preview(&host, PROJECT, FACTORY, version, 2, MechanicId(12))
            .await
            .unwrap()
            .expansion
            .error
            .unwrap(),
    ] {
        assert!(error.contains("script-module"), "{error}");
    }
}

#[tokio::test]
async fn batch_checks_scope_revision_after_edits_undo_redo_and_page_size() {
    let host = host(4);
    let read = |version| {
        mechanic_preview_batch(
            &host,
            at(&host, FACTORY, version),
            vec![(1, MechanicId(11))],
        )
    };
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
    let pinned = request(host.state(), PROJECT, FACTORY)
        .pin(host.state())
        .await
        .unwrap();
    let changed = edit(AppMessage::edit(
        PROJECT,
        FACTORY,
        ScopeAction::Mechanic {
            mechanic: MechanicId(11),
            action: MechanicAction::SetTemperature(TemperatureEdit::Input(Some(75.into()))),
        },
    ));
    assert!(read(0).await.is_err());
    // The old task must expand the original setting and publish the
    // corresponding role, even after a new value has been committed.
    let row = pinned.scope().unwrap().row(1).editor_row();
    let focus = focus_row(host.state(), pinned, 1).await.unwrap();
    assert_eq!(focus.configuration.input, Some(Some(65.into())));
    assert_eq!(focus.configuration, row.mechanic);
    assert_eq!(row.id, old[0].as_ref().unwrap().id);
    assert_eq!(focus.expansion, old[0].as_ref().unwrap().expansion);
    let new = read(changed).await.unwrap();
    assert_ne!(new, old);
    let undo = edit(AppMessage::History {
        project: None,
        action: HistoryAction::Undo,
    });
    assert!(read(changed).await.is_err());
    assert_eq!(read(undo).await.unwrap(), old);
    let redo = edit(AppMessage::History {
        project: None,
        action: HistoryAction::Redo,
    });
    assert_eq!(read(redo).await.unwrap(), new);
    assert!(
        mechanic_preview_batch(
            &host,
            at(&host, FactoryId(4), redo),
            vec![(1, MechanicId(11))]
        )
        .await
        .is_err()
    );
    assert!(
        mechanic_preview_batch(
            &host,
            at(&host, FACTORY, redo),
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
    mechanic_preview_batch(&host, at(&host, FACTORY, 0), rows[..4].to_vec())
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
    let first = mechanic_preview_batch(&host, at(&host, FACTORY, 0), rows[..32].to_vec())
        .await
        .unwrap();
    eprintln!("32 rows in one page: {:?}", start.elapsed());
    assert_eq!(columns(first), reference);
    let start = Instant::now();
    let mut actual = Vec::new();
    for page in rows.chunks(MECHANIC_FLOW_BATCH_LIMIT) {
        let results = mechanic_preview_batch(&host, at(&host, FACTORY, 0), page.to_vec())
            .await
            .unwrap();
        assert_eq!(results.len(), page.len());
        actual.extend(columns(results));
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
    for rows in [4, 10_004] {
        let host = host(rows);
        let query = || async {
            assert!(
                natural_sources(&host, request(host.state(), PROJECT, FACTORY))
                    .await
                    .unwrap()
                    .is_empty()
            );
            let balance = environment::panel(&host, FACTORY, 3, MechanicId(13))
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
            "{rows} rows, natural_sources + solar_balance, warm: median={:?} p95={:?}",
            (times[15] + times[16]) / 2,
            times[30]
        );
    }
}

#[tokio::test]
async fn preview_requires_its_own_inputs_and_workspace_not_an_exact_global_revision() {
    let host = host(4);
    let page = request(host.state(), PROJECT, FACTORY);
    let sources = request(host.state(), PROJECT, FactoryId(3));
    let read = |p| mechanic_preview_batch(&host, p, vec![(1, MechanicId(11))]);
    let old = read(page.clone()).await.unwrap();
    let edit = |message| {
        host.state()
            .runtime
            .lock()
            .unwrap()
            .dispatch(message)
            .unwrap()
    };
    // Renames do not trigger a new read. The old in-flight request is valid.
    edit(AppMessage::edit(
        PROJECT,
        FactoryId(3),
        ScopeAction::SetName {
            name: "elsewhere".into(),
        },
    ));
    assert_eq!(read(page.clone()).await.unwrap(), old);
    assert!(natural_sources(&host, sources.clone()).await.is_ok());
    // Yet a different row in the same factory may have changed meanwhile.
    edit(AppMessage::edit(
        PROJECT,
        FACTORY,
        ScopeAction::Mechanic {
            mechanic: MechanicId(11),
            action: MechanicAction::SetTemperature(TemperatureEdit::Input(Some(75.into()))),
        },
    ));
    assert!(read(page.clone()).await.is_err());
    let other = mechanic_preview_batch(&host, page.clone(), vec![(0, MechanicId(10))])
        .await
        .unwrap();
    assert!(other[0].is_some());
    assert!(natural_sources(&host, sources.clone()).await.is_ok());

    let latest = request(host.state(), PROJECT, FACTORY);
    host.state()
        .runtime
        .lock()
        .unwrap()
        .install_context(
            "demo".into(),
            PrototypeStore::load(&serde_json::from_str(DEMO_DUMP).unwrap()).unwrap(),
        )
        .unwrap();
    assert!(read(latest).await.is_err());
    assert!(natural_sources(&host, sources.clone()).await.is_err());
    // Restore a different workspace with exactly the same numerical IDs
    // and catalog counter. A late request belongs to the old workspace.
    let replacement = self::host(4);
    *host.state().runtime.lock().unwrap() = std::mem::replace(
        &mut *replacement.state().runtime.lock().unwrap(),
        Runtime::new(),
    );
    let fresh = request(host.state(), PROJECT, FACTORY);
    assert_eq!(fresh.context_generation, page.context_generation);
    assert_eq!(fresh.revision, page.revision);
    assert!(read(page).await.is_err());
    assert!(natural_sources(&host, sources).await.is_err());
    assert_eq!(read(fresh).await.unwrap(), old);
}
