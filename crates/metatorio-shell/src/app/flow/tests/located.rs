//! Compare the World-backed selectors with the independent full-snapshot
//! reader, including references which contribute no production rows.
use super::*;
use metatorio_core::LocatedDualVar;
use metatorio_runtime::UniverseId;

const U: UniverseId = UniverseId(3);

fn located(size: usize) -> Arc<dyn Host> {
    let planet = json!({"map_gen_settings":{"autoplace_controls":{"ores":{}}},"surface_properties":{"solar-power":20,"day-night-cycle":10800}});
    let data = json!({
        "planet": {"panel":planet, "price":planet, "goal":planet,
                   "term":planet,"axis":planet, "other":planet},
        "solar-panel":{"collector":{"production":"60kW"}},
        "accumulator":{"cell":{"energy_source":{"type":"electric","buffer_capacity":"5MJ"}}},
        "item":{"ore":{},"chunk":{}},
        "resource":{"patch":{"autoplace":{"control":"ores"},"minable":{"result":"ore","mining_time":1}}},
        "asteroid-chunk":{"flake":{"minable":{"result":"chunk","mining_time":1}}}
    });
    let at = |loc| LocatedDualVar::new(Location::planet(loc), DualVar::Electricity);
    let mut doc: AppDocument = serde_json::from_value(json!({"projects":[{
        "id":1,"context_id":"demo","factories":[{"id":2}],
        "universes":[{"id":3,
            "overrides":[{"field":"all_accessible","value":true}],
            "mechanics":[
                {"id":10,"enabled":false,"mechanic":{"type":"local","location":Location::planet("panel"),
                 "mechanic":{"type":"solar","solar_panel":IdWithQuality::from("collector"),"accumulator":IdWithQuality::from("cell")}}},
                {"id":11,"mechanic":{"type":"orbital-drop","location":Location::Space,
                 "item":IdWithQuality::from("ore")}}],
            "external_inputs":[{"id":20,"flow":at("price"),"penalty":5}],
            "targets":[{"id":21,"flow":at("goal"),"amount":1}],
            "target_expressions":[{"id":22,"constant":1,"terms":[{"id":23,"flow":at("term"),"coefficient":1}]}],
            "budgets":[{"metric":{"supply":at("axis")},"max":2}]
        }]
    }]})).unwrap();
    let entries = &mut doc.projects[0].universes[0].mechanics;
    for index in entries.len()..size {
        let mut row = entries[0].clone();
        row.id = MechanicId(100 + index as u64);
        entries.push(row);
    }
    let mut runtime = Runtime::from_document(doc).unwrap();
    runtime
        .install_context("demo".into(), PrototypeStore::load(&data).unwrap())
        .unwrap();
    let state = AppState::default();
    *state.runtime.lock().unwrap() = runtime;
    Arc::new(MemoryHost(state))
}

fn full(host: &Arc<dyn Host>) -> universe::UniversePreview {
    let snapshot = host
        .state()
        .runtime
        .lock()
        .unwrap()
        .universe_task(PROJECT, U)
        .unwrap();
    snapshot.resolve().unwrap().preview()
}

#[tokio::test]
async fn only_referenced_sites_contribute_sources_including_disabled_rows_and_budget_only_planets()
{
    let host = located(4);
    let sites = universe_sources(&host, at(&host, U, 0)).await.unwrap();
    assert_eq!(sites, full(&host).sources);
    for planet in ["panel", "price", "goal", "term", "axis"] {
        assert!(
            sites.contains(&LocatedDualVar::new(
                Location::planet(planet),
                DualVar::Entity(IdWithQuality::from("patch"))
            )),
            "{planet} missing in {sites:?}"
        );
    }
    assert!(
        !sites
            .iter()
            .any(|v| v.location == Location::planet("other"))
    );
    assert!(sites.iter().any(|v| v.location == Location::Space));
    let state = host.state().runtime.lock().unwrap();
    assert!(
        state
            .state()
            .read_scope(PROJECT, FACTORY.into())
            .unwrap()
            .universe_sites()
            .is_none()
    );
}

#[tokio::test]
async fn page_keeps_order_repeated_positions_missing_and_per_row_errors_separate() {
    let host = located(4);
    let rows = vec![
        (2, MechanicId(102)),
        (0, MechanicId(10)),
        (3, MechanicId(102)),
        (usize::MAX, MechanicId(10)),
        (1, MechanicId(11)),
        (2, MechanicId(102)),
    ];
    let result = mechanic_preview_batch(&host, at(&host, U, 0), rows)
        .await
        .unwrap();
    let baseline = full(&host);
    let expected = [Some(2), Some(0), None, None, Some(1), Some(2)];
    for (item, index) in result.iter().zip(expected) {
        match (item, index) {
            (Some(item), Some(i)) => item.assert_located(&baseline.mechanics[i]),
            (None, None) => (),
            _ => panic!("wrong preview at {index:?}"),
        }
    }
    assert_eq!(result.len(), expected.len());
    assert!(result[0].as_ref().unwrap().solar_balance.is_some());
    assert!(result[4].as_ref().unwrap().error.is_some());
    for n in [0, MECHANIC_FLOW_BATCH_LIMIT, MECHANIC_FLOW_BATCH_LIMIT + 1] {
        let batch =
            mechanic_preview_batch(&host, at(&host, U, 0), vec![(0, MechanicId(10)); n]).await;
        if n > MECHANIC_FLOW_BATCH_LIMIT {
            assert!(batch.is_err());
        } else {
            assert_eq!(batch.unwrap().len(), n);
        }
    }
    for stale in [1, u64::MAX] {
        assert!(
            mechanic_preview_batch(&host, at(&host, U, stale), vec![])
                .await
                .is_err()
        );
        assert!(universe_sources(&host, at(&host, U, stale)).await.is_err());
    }
}

#[tokio::test]
#[ignore = "compares full expansion with a page of visible rows and a source-only read"]
async fn universe_preview_10k() {
    use std::time::Instant;
    let host = located(10_000);
    let page = || {
        mechanic_preview_batch(
            &host,
            at(&host, U, 0),
            (0..48)
                .map(|i| {
                    (
                        i,
                        MechanicId(if i < 2 { 10 + i as u64 } else { 100 + i as u64 }),
                    )
                })
                .collect(),
        )
    };
    let sources = || universe_sources(&host, at(&host, U, 0));
    let reference = full(&host);
    let entries = page().await.unwrap();
    assert_eq!(entries.len(), 48);
    for (actual, expected) in entries.iter().zip(&reference.mechanics) {
        actual.as_ref().unwrap().assert_located(expected);
    }
    assert_eq!(sources().await.unwrap(), reference.sources);
    let mut samples = [vec![], vec![], vec![]];
    let mut bytes = [0; 3];
    for i in 0..9 {
        for j in 0..3 {
            let k = (i + j) % 3;
            let start = Instant::now();
            let json = match k {
                0 => serde_json::to_vec(&full(&host)).unwrap(),
                1 => serde_json::to_vec(&page().await.unwrap()).unwrap(),
                _ => serde_json::to_vec(&sources().await.unwrap()).unwrap(),
            };
            samples[k].push(start.elapsed());
            bytes[k] = json.len();
        }
    }
    let times = samples.map(|mut s| {
        s.sort();
        s[s.len() / 2]
    });
    eprintln!("10k located rows with JSON; full, page 48, sites: {times:?}, bytes {bytes:?}");
}
