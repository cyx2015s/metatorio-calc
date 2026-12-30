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
    let mut doc = AppDocument::from_projects(serde_json::from_value(json!([{
        "id":1,"context_id":"demo","factories":[{"id":2}],
        "universes":[{"id":3,
            "overrides":[{"field":"all_accessible","value":true}],
            "mechanics":[
                {"id":10,"enabled":false,"mechanic":{"type":"local","location":Location::planet("panel"),
                 "mechanic":{"type":"solar","solar_panel":IdWithQuality::from("collector"),"accumulator":IdWithQuality::from("cell")}}},
                {"id":11,"mechanic":{"type":"orbital-drop","location":Location::Space,
                 "item":IdWithQuality::from("ore")}}],
            "external_inputs":[{"id":20,"flow":at("price"),"penalty":5}],
            "targets":[{"id":21,"flow":at("goal"),"amount":0}],
            "target_expressions":[{"id":22,"constant":1,"terms":[
                {"id":23,"flow":at("term"),"coefficient":1},
                {"id":24,"flow":at("other"),"coefficient":0}
            ]}],
            "budgets":[{"metric":{"supply":at("axis")},"max":2}]
        }]
    }])).unwrap());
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
    let sites = natural_sources(&host, at(&host, U, 0)).await.unwrap();
    assert_eq!(
        sites,
        full(&host)
            .sources
            .into_iter()
            .map(Resource::from)
            .collect::<Vec<_>>()
    );
    for planet in ["panel", "price", "goal", "term", "axis"] {
        assert!(
            sites.contains(&Resource {
                location: Some(Location::planet(planet)),
                flow: DualVar::Entity(IdWithQuality::from("patch"))
            }),
            "{planet} missing in {sites:?}"
        );
    }
    assert!(
        !sites
            .iter()
            .any(|v| v.location == Some(Location::planet("other")))
    );
    assert!(sites.iter().any(|v| v.location == Some(Location::Space)));
    // A zero direct order is a balance. An expression term gives its
    // planet a source only while its coefficient is nonzero.
    use metatorio_runtime::{
        TargetExpressionId, TargetTermId,
        message::{TableAction, TargetExpressionAction, UniverseAction},
    };
    for coefficient in [1., 0.] {
        let revision = {
            let mut rt = host.state().runtime.lock().unwrap();
            rt.dispatch(AppMessage::Universe {
                project: PROJECT,
                universe: U,
                action: UniverseAction::Table(TableAction::TargetExpression(
                    TargetExpressionAction::SetTermCoefficient {
                        expression: TargetExpressionId(22),
                        term: TargetTermId(24),
                        coefficient,
                    },
                )),
            })
            .unwrap();
            rt.state().revision()
        };
        let sources = natural_sources(&host, at(&host, U, revision))
            .await
            .unwrap();
        assert_eq!(
            sources,
            full(&host)
                .sources
                .into_iter()
                .map(Resource::from)
                .collect::<Vec<_>>()
        );
        assert_eq!(
            sources
                .iter()
                .any(|v| v.location == Some(Location::planet("other"))),
            coefficient != 0.
        );
        assert!(
            sources
                .iter()
                .any(|v| v.location == Some(Location::planet("goal")))
        );
    }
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
            (Some(item), Some(i)) => assert_eq!(item, &baseline.mechanics[i]),
            (None, None) => (),
            _ => panic!("wrong preview at {index:?}"),
        }
    }
    assert_eq!(result.len(), expected.len());
    assert!(
        result[0]
            .as_ref()
            .unwrap()
            .expansion
            .solar_balance
            .is_some()
    );
    assert!(result[4].as_ref().unwrap().expansion.error.is_some());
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
        assert!(natural_sources(&host, at(&host, U, stale)).await.is_err());
    }
}

#[tokio::test]
async fn empty_net_column_is_distinct_from_a_missing_operation_in_both_scopes() {
    let store = PrototypeStore::load(&json!({
        "item":{"die":{},"sample":{},
            "cell":{"fuel_categories":["chemical"],"fuel_value":"60kJ","burnt_result":"case"},
            "case":{}},
        "assembling-machine":{
            "press":{"crafting_speed":1,"energy_source":{"type":"void"}},
            "charger":{"crafting_speed":1,"energy_usage":"60kW","crafting_categories":["crafting"],
                "energy_source":{"type":"burner","fuel_categories":["chemical"],
                    "fuel_inventory_size":1,"burnt_inventory_size":1,"effectivity":1}}},
        "recipe":{"trace":{"energy_required":2e12,"ingredients":[],
                   "results":[{"type":"item","name":"sample","amount":1}]},
                  "refill":{"energy_required":1,
            "ingredients":[{"type":"item","name":"case","amount":1},{"type":"item","name":"sample","amount":1}],
            "results":[{"type":"item","name":"cell","amount":1},
                       {"type":"item","name":"case","amount":1,"independent_probability":0.1}]},
                  "loop":{"energy_required":1,
            "ingredients":[{"type":"item","name":"die","amount":1}],
            "results":[{"type":"item","name":"die","amount":1}]}}
    }))
    .unwrap();
    let cycle = json!({"type":"recipe","recipe":IdWithQuality::from("loop"),"machine":IdWithQuality::from("press")});
    let trace = json!({"type":"recipe","recipe":IdWithQuality::from("trace"),"machine":IdWithQuality::from("press")});
    let refill = json!({"type":"recipe","recipe":IdWithQuality::from("refill"),
        "machine":IdWithQuality::from("charger"),"fuel":{"kind":"item","item":IdWithQuality::from("cell")}});
    let draft = json!({"type":"fluid-heat"});
    let here =
        |mechanic: &Value| json!({"type":"local","location":Location::Space,"mechanic":mechanic});
    let input = json!({"projects":[{
        "id":1,"context_id":"demo","settings":{"all_accessible":true},
        "factories":[{"id":2,"mechanics":[{"id":7,"mechanic":cycle},{"id":8,"mechanic":draft},
            {"id":9,"mechanic":trace},{"id":10,"mechanic":refill}]}],
        "universes":[{"id":3,"mechanics":[{"id":7,"mechanic":here(&cycle)},{"id":8,"mechanic":here(&draft)},
            {"id":9,"mechanic":here(&trace)},{"id":10,"mechanic":here(&refill)}]}]
    }]});
    let mut runtime = Runtime::from_document(serde_json::from_value(input).unwrap()).unwrap();
    runtime.install_context("demo".into(), store).unwrap();
    let version = runtime.input_version();
    let state = AppState::default();
    *state.runtime.lock().unwrap() = runtime;
    let host: Arc<dyn Host> = Arc::new(MemoryHost(state));
    for scope in [AnalysisScope::Factory(FACTORY), AnalysisScope::Universe(U)] {
        let request =
            |index, id| mechanic_preview(&host, PROJECT, scope, version, index, MechanicId(id));
        let zero = request(0, 7).await.unwrap();
        let unfinished = request(1, 8).await.unwrap();
        let trace = request(2, 9).await.unwrap();
        let refill = request(3, 10).await.unwrap();
        assert_eq!(zero.expansion.flows, Some(MechanicColumn::new()));
        assert_eq!(
            zero.expansion.returns,
            [(DualVar::Item("die".into()), -1., 1.)]
        );
        assert!(zero.expansion.error.is_none());
        assert!(unfinished.expansion.flows.is_none() && unfinished.expansion.error.is_none());
        assert!(request(0, 8).await.is_err());
        let expected_location =
            matches!(scope, AnalysisScope::Universe(_)).then_some(Location::Space);
        assert_eq!(
            trace.expansion.flows,
            Some(vec![(
                expected_location.clone(),
                DualVar::Item("sample".into()),
                5e-13
            )])
        );
        // The charger burns exactly the cell it produces. The sample is the
        // only net input and the expected case return is 0.1/s. Subtracting
        // already-rounded gross rates 1.1 - 1.0 would alter the net column.
        let case = DualVar::Item("case".into());
        let net = refill.expansion.flows.as_ref().unwrap();
        assert_eq!(net.len(), 2);
        assert!(net.contains(&(
            expected_location.clone(),
            DualVar::Item("sample".into()),
            -1.
        )));
        assert!(net.contains(&(expected_location, case.clone(), 0.1)));
        let ports = &refill.expansion.returns;
        assert_eq!(ports.len(), 2);
        assert!(ports.contains(&(case, -1., 1.1)));
        assert!(ports.contains(&(DualVar::Item("cell".into()), -1., 1.)));
        let values = mechanic_preview_batch(
            &host,
            at(&host, scope, 0),
            vec![
                (0, MechanicId(7)),
                (1, MechanicId(8)),
                (2, MechanicId(9)),
                (3, MechanicId(10)),
            ],
        )
        .await
        .unwrap();
        assert_eq!(
            values,
            [Some(zero), Some(unfinished), Some(trace), Some(refill)]
        );
        assert_eq!(json!(values[0])["flows"], json!([]));
        assert_eq!(
            json!(values[0])["returns"],
            json!([[DualVar::Item("die".into()), -1., 1.]])
        );
        assert_eq!(json!(values[1])["flows"], Value::Null);
        assert!(json!(values[1]).get("returns").is_none());
        assert!(json!(values[2]).get("returns").is_none());
        let task = host
            .state()
            .runtime
            .lock()
            .unwrap()
            .settings_task(PROJECT, Some(scope))
            .unwrap();
        let page = serde_json::to_value(task.scope().unwrap().editor_page(1..2)).unwrap();
        let row = &page["mechanics"][0]["mechanic"];
        assert_eq!(row.get("input"), Some(&Value::Null));
        assert!(row.get("temperature").is_none());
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
    let sources = || natural_sources(&host, at(&host, U, 0));
    let reference = full(&host);
    let entries = page().await.unwrap();
    assert_eq!(entries.len(), 48);
    for (actual, expected) in entries.iter().zip(&reference.mechanics) {
        assert_eq!(actual.as_ref().unwrap(), expected);
    }
    assert_eq!(
        sources().await.unwrap(),
        reference
            .sources
            .into_iter()
            .map(Resource::from)
            .collect::<Vec<_>>()
    );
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
