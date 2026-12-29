use super::*;
use crate::app::{IconSource, implicit_sources, register_context_files};

pub(super) async fn panel(
    host: &Arc<dyn Host>,
    factory: FactoryId,
    index: usize,
    id: MechanicId,
) -> Result<Option<metatorio_core::SolarBalance>, String> {
    let request = request(host.state(), PROJECT, factory);
    let row = mechanic_preview_batch(host, request, vec![(index, id)])
        .await?
        .pop()
        .unwrap()
        .ok_or("机制不存在")?;
    if let Some(error) = row.expansion.error {
        return Err(error);
    }
    Ok(row.expansion.solar_balance)
}

#[tokio::test]
async fn cold_queries_use_the_pinned_world_and_preserve_exact_sources_and_panel_quality() {
    let directory = tempfile::tempdir().unwrap();
    let state = AppState::with_extensions(metatorio_bundle::BUNDLED.install().unwrap());
    state.contexts.lock().unwrap().dir = directory.path().join("contexts");
    let resource =
        json!({"autoplace":{"control":"ores"},"minable":{"result":"ore","mining_time":1}});
    let raw = json!({
        "quality":{"normal":{"level":0,"next":"rare"},
                   "rare":{"level":2,"default_multiplier":1.5,"accumulator_capacity_multiplier":3}},
        "planet":{"home":{"map_gen_settings":{"autoplace_controls":{"ores":{}}},
            "surface_properties":{"solar-power":20,"day-night-cycle":10800}}},
        "item":{"ore":{}},
        "resource":{"z":resource, "covered":resource, "a":resource},
        "solar-panel":{"panel":{"production":"60kW"}},
        "accumulator":{"cell":{"energy_source":{"type":"electric","buffer_capacity":"5MJ"}}}
    });
    let (catalog, _) = register_context_files(
        &state,
        "pinned".into(),
        None,
        Vec::new(),
        raw.to_string().as_bytes(),
        None,
        &IconSource::None,
    )
    .unwrap();
    // Simulate a restart with a different, already active catalog.
    let entity = |name, grade| DualVar::Entity(IdWithQuality::new(name, grade));
    let mut runtime = Runtime::from_document(
        serde_json::from_value(json!({
            "projects":[{"id":1,"context_id":catalog.id,"factories":[{
                "id":2, "settings":{"planet":"home"},
                "external_inputs":[
                    {"id":4,"flow":entity("covered","normal"),"penalty":0},
                    {"id":5,"flow":entity("a","rare"),"penalty":9}],
                "mechanics":[{"id":6,"enabled":false,"mechanic":{"type":"solar",
                    "solar_panel":{"id":"panel","quality":"rare"},
                    "accumulator":{"id":"cell","quality":"rare"}}}]
            }]}]
        }))
        .unwrap(),
    )
    .unwrap();
    runtime
        .install_context("other".into(), PrototypeStore::load(&json!({})).unwrap())
        .unwrap();
    runtime.set_active_context(Some("other".into()));
    *state.runtime.lock().unwrap() = runtime;
    let host: Arc<dyn Host> = Arc::new(MemoryHost(state));
    assert_eq!(
        implicit_sources(&host, PROJECT, FACTORY).await.unwrap(),
        [entity("a", "normal"), entity("z", "normal")]
    );
    host.state()
        .runtime
        .lock()
        .unwrap()
        .remove_context(&catalog.id);
    let balance = panel(&host, FACTORY, 0, MechanicId(6))
        .await
        .unwrap()
        .unwrap();
    assert!(!balance.continuous_daylight);
    assert!((balance.peak_power - 18_000.).abs() < 1e-9);
    assert!((balance.average_power - 12_600.).abs() < 1e-9);
    assert_eq!(balance.cycle_seconds, 180.);
    assert_eq!(balance.accumulator_capacity, 15_000_000.);
    let runtime = host.state().runtime.lock().unwrap();
    assert_eq!(runtime.active_context(), Some("other"));
    assert_eq!(runtime.state().revision(), 0);
}

#[tokio::test]
async fn environment_errors_are_distinct_from_empty_and_non_solar_rows() {
    let host = host(4);
    let solar = |id| panel(&host, FACTORY, if id == 10 { 0 } else { 3 }, MechanicId(id));
    assert!(
        implicit_sources(&host, PROJECT, FACTORY)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(solar(10).await.unwrap().is_none());
    assert_eq!(solar(99).await.unwrap_err(), "机制不存在");
    let info = solar(13).await.unwrap().unwrap();
    assert!(info.continuous_daylight);
    assert!((info.peak_power - 180_000.).abs() < 1e-9);
    // A universe exists at this address, not an ordinary factory.
    let missing = implicit_sources(&host, PROJECT, FactoryId(3))
        .await
        .unwrap_err();
    assert_eq!(
        panel(&host, FactoryId(3), 3, MechanicId(13))
            .await
            .unwrap_err(),
        missing
    );
    host.state().runtime.lock().unwrap().remove_context("demo");
    let offline = solar(13).await.unwrap_err();
    assert!(offline.contains("demo"));
    assert_eq!(
        implicit_sources(&host, PROJECT, FACTORY).await.unwrap_err(),
        offline
    );
}

#[tokio::test]
async fn worker_holds_one_coherent_read_without_the_runtime_mutex() {
    let host = host(4);
    let concurrent = host.clone();
    let error = read_factory_environment(
        host.state(),
        PROJECT,
        FACTORY,
        move |store, settings, scope| {
            *concurrent.state().runtime.try_lock().unwrap() = Runtime::new();
            assert!(store.entity("panel").is_some());
            assert_eq!(settings.planet.as_deref(), Some("home"));
            assert_eq!(scope.index(MechanicId(13)), Some(3));
            Err::<(), _>("worker diagnostic".to_owned())
        },
    )
    .await
    .unwrap_err();
    assert_eq!(error, "worker diagnostic");
}
