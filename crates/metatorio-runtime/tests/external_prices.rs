//! Price uniqueness is a document invariant, including for non-GUI writers.
use metatorio_core::{DualVar, IdWithQuality, LocatedDualVar, Location};
use metatorio_runtime::*;
use serde_json::json;

const P: ProjectId = ProjectId(1);
const F: FactoryId = FactoryId(2);
const U: UniverseId = UniverseId(3);

fn base() -> AppDocument {
    serde_json::from_value(json!({"projects":[{"id":1,"context_id":"game",
        "settings":{"all_accessible":true},
        "factories":[{"id":2,"name":"factory","strict_source":true}],
        "universes":[{"id":3,"name":"universe","strict_source":true}]
    }]}))
    .unwrap()
}

fn ordinary(action: ExternalInputAction) -> AppMessage {
    AppMessage::Factory {
        project: P,
        factory: F,
        action: FactoryAction::ExternalInput(action),
    }
}

fn located(action: UniverseAction) -> AppMessage {
    AppMessage::Universe {
        project: P,
        universe: U,
        action,
    }
}

fn add(flow: DualVar, penalty: f64) -> AppMessage {
    ordinary(ExternalInputAction::Add {
        input: ExternalInput {
            id: ExternalInputId(0),
            flow,
            penalty,
        },
    })
}

fn price<F>(flow: F, penalty: f64) -> ExternalPrice<F> {
    ExternalPrice { flow, penalty }
}

fn space(flow: DualVar) -> LocatedDualVar {
    LocatedDualVar::new(Location::Space, flow)
}

#[test]
fn duplicate_add_reuses_id_preserves_price_and_does_not_consume_an_id_or_history() {
    let mut state = RuntimeState::new(base()).unwrap();
    let factory = state
        .dispatch(add(DualVar::Heat, 7.0))
        .unwrap()
        .created
        .external_inputs[0];
    let universe = state
        .dispatch(located(UniverseAction::AddExternalInput {
            flow: space(DualVar::HeatSupply),
            penalty: 8.0,
        }))
        .unwrap()
        .created
        .external_inputs[0];
    state.dirty_projects.clear();
    let before = state.document().clone();
    for (message, id, penalty) in [
        (add(DualVar::Heat, 7.0), factory, 7.0),
        (add(DualVar::HeatSupply, 2.0), factory, 7.0),
        (
            AppMessage::Factory {
                project: P,
                factory: F,
                action: FactoryAction::Flow(FlowAction::AddToExternalInput {
                    flow: DualVar::Heat,
                    penalty: 9.0,
                }),
            },
            factory,
            7.0,
        ),
        (
            located(UniverseAction::AddExternalInput {
                flow: space(DualVar::Heat),
                penalty: 99.0,
            }),
            universe,
            8.0,
        ),
    ] {
        let receipt = state.dispatch(message).unwrap();
        assert!(!receipt.changed && receipt.commands.is_empty());
        assert_eq!(receipt.revision, 2);
        assert!(receipt.created.external_inputs.is_empty());
        let row = receipt.existing_external_input.unwrap();
        assert_eq!((row.id, row.penalty), (id, penalty));
        assert_eq!(state.document(), &before);
        assert!(state.dirty_projects.is_empty());
    }
    let next = state.dispatch(add(DualVar::heat_at(165.0), 1.0)).unwrap();
    assert_eq!(next.created.external_inputs[0].0, universe.0 + 1);
    state.undo().unwrap();
    assert_eq!(state.document(), &before);
    state.undo().unwrap();
    assert!(
        state.document().projects[0].universes[0]
            .external_inputs
            .is_empty()
    );
}

#[test]
fn explicit_quotes_are_atomic_and_each_scope_undoes_in_one_step() {
    let mut s = RuntimeState::new(base()).unwrap();
    let id = s
        .dispatch(add(DualVar::Heat, 1.0))
        .unwrap()
        .created
        .external_inputs[0];
    let before = s.document().clone();
    let prices = vec![
        price(DualVar::HeatSupply, 5.0),
        price(DualVar::Electricity, 3.0),
        price(DualVar::Heat, 5.0),
    ];
    let update = ordinary(ExternalInputAction::SetPrices { prices });
    let receipt = s.dispatch(update.clone()).unwrap();
    assert_eq!(receipt.created.external_inputs.len(), 1);
    let electricity = receipt.created.external_inputs[0];
    assert!(!s.dispatch(update).unwrap().changed);
    let rows = &s.document().projects[0].factories[0].external_inputs;
    assert_eq!(rows.len(), 2);
    assert_eq!(
        (&rows[0].flow, rows[0].id, rows[0].penalty),
        (&DualVar::Heat, id, 5.0)
    );
    assert_eq!((rows[1].id, rows[1].penalty), (electricity, 3.0));
    let middle = s.document().clone();
    let other = LocatedDualVar::new(Location::planet("nauvis"), DualVar::Heat);
    let receipt = s
        .dispatch(located(UniverseAction::SetExternalPrices {
            prices: vec![
                price(space(DualVar::HeatSupply), 2.0),
                price(other, 3.0),
                price(space(DualVar::Heat), 2.0),
            ],
        }))
        .unwrap();
    assert!(
        receipt
            .commands
            .contains(&RuntimeCommand::RecomputeUniverse {
                project: P,
                universe: U
            })
    );
    assert_eq!(receipt.created.external_inputs.len(), 2);
    let after = s.document().clone();
    let planet = receipt.created.external_inputs[1];
    for collision in [
        ordinary(ExternalInputAction::SetFlow {
            input: electricity,
            flow: DualVar::HeatSupply,
        }),
        located(UniverseAction::SetExternalInputFlow {
            input: planet,
            flow: space(DualVar::Heat),
        }),
    ] {
        assert!(
            s.dispatch(collision)
                .unwrap_err()
                .to_string()
                .contains("已有外供")
        );
    }
    for bad in [6.0, -1.0, f64::NAN, f64::INFINITY] {
        for message in [
            ordinary(ExternalInputAction::SetPrices {
                prices: vec![
                    price(DualVar::Heat, 2.0),
                    price(DualVar::heat_at(500.0), 1.0),
                    price(DualVar::HeatSupply, bad),
                ],
            }),
            located(UniverseAction::SetExternalPrices {
                prices: vec![
                    price(space(DualVar::Heat), 3.0),
                    price(space(DualVar::Electricity), 0.0),
                    price(space(DualVar::HeatSupply), bad),
                ],
            }),
        ] {
            let reason = s.dispatch(message).unwrap_err().to_string();
            assert!(reason.contains("第 3"), "{reason}");
            if bad == 6.0 {
                assert!(reason.contains("第 1") && reason.contains("冲突"));
            }
            assert_eq!(s.document(), &after);
        }
    }
    s.undo().unwrap();
    assert_eq!(s.document(), &middle);
    s.undo().unwrap();
    assert_eq!(s.document(), &before);
    s.redo().unwrap();
    s.redo().unwrap();
    assert_eq!(s.document(), &after);
}

#[test]
fn overlapping_temperature_ranges_and_distinct_qualities_keep_independent_prices() {
    let mut s = RuntimeState::new(base()).unwrap();
    let mut flows = vec![
        DualVar::Heat,
        DualVar::heat_at(165.0),
        DualVar::heat_at(500.0),
    ];
    for quality in ["normal", "legendary"] {
        flows.push(DualVar::Item(IdWithQuality::new("gear", quality)));
    }
    for temperature in [[15, 100], [100, 100], [80, 150]] {
        flows.push(DualVar::Fluid {
            name: "water".into(),
            temperature,
        });
    }
    let prices = flows
        .iter()
        .enumerate()
        .map(|(i, f)| price(f.clone(), i as f64))
        .collect();
    let result = s
        .dispatch(ordinary(ExternalInputAction::SetPrices { prices }))
        .unwrap();
    assert_eq!(result.created.external_inputs.len(), flows.len());
    for (i, flow) in flows.into_iter().enumerate() {
        let reused = s
            .dispatch(add(flow, 100.0))
            .unwrap()
            .existing_external_input
            .unwrap();
        assert_eq!(
            (reused.id, reused.penalty),
            (result.created.external_inputs[i], i as f64)
        );
    }
}

#[test]
#[cfg(feature = "highs")]
fn old_conflicting_prices_are_migrated_once_preserving_the_pre_migration_objective() {
    let mut doc = serde_json::to_value(base()).unwrap();
    for (name, flow, offset) in [
        ("factories", json!("Electricity"), 0),
        ("universes", json!(space(DualVar::Electricity)), 10),
    ] {
        let obj = &mut doc["projects"][0][name][0];
        obj["targets"] = json!([{"id":offset+4,"flow":flow,"amount":6.0}]);
        obj["external_inputs"] = json!([
            {"id":offset+5,"flow":flow,"penalty":1.0},
            {"id":offset+6,"flow":flow,"penalty":2.0},
            {"id":offset+7,"flow":flow,"penalty":3.0}
        ]);
    }
    let mut r = Runtime::from_document(serde_json::from_value(doc).unwrap()).unwrap();
    r.install_context(
        "game".into(),
        metatorio_data::store::PrototypeStore::load(&json!({})).unwrap(),
    );
    let messages = r.state.import_notices(P);
    for name in ["factory", "universe"] {
        assert!(
            messages
                .iter()
                .any(|m| m.message.contains(name) && m.message.contains("价格 3"))
        );
    }
    let p = &r.state.document().projects[0];
    let f = &p.factories[0].external_inputs;
    let u = &p.universes[0].external_inputs;
    assert_eq!(
        (f.len(), f[0].id, f[0].penalty),
        (1, ExternalInputId(5), 3.0)
    );
    assert_eq!(
        (u.len(), u[0].id, u[0].penalty),
        (1, ExternalInputId(15), 3.0)
    );
    let clean = RuntimeState::new(r.state.document().clone()).unwrap();
    assert!(clean.import_notices(P).is_empty());
    let SolveStatus::Solved { cost, .. } = r.solve_factory(P, F).unwrap().status else {
        panic!()
    };
    assert_eq!(cost, 18.0);
    let UniverseSolveStatus::Solved { cost, .. } = r.solve_universe(P, U).unwrap().status else {
        panic!()
    };
    assert_eq!(cost, 18.0);
}

#[cfg(feature = "highs")]
#[test]
fn forged_snapshots_cannot_bypass_the_unique_price_rule() {
    let mut r = Runtime::from_document(base()).unwrap();
    r.install_context(
        "game".into(),
        metatorio_data::store::PrototypeStore::load(&json!({})).unwrap(),
    );
    let mut f = r.solve_snapshot_inputs(P, F).unwrap();
    let mut u = r.universe_snapshot_inputs(P, U).unwrap();
    for (id, flow, penalty) in [(8, DualVar::Heat, 2.0), (9, DualVar::HeatSupply, 3.0)] {
        f.factory_doc.external_inputs.push(ExternalInput {
            id: ExternalInputId(id),
            flow: flow.clone(),
            penalty,
        });
        u.universe_doc.external_inputs.push(LocatedExternalInput {
            id: ExternalInputId(id),
            flow: space(flow),
            penalty,
        });
    }
    let access = f.resolve_accessibility();
    for error in [
        solve_snapshot(&f).unwrap_err().to_string(),
        solve::plan_auto_plan(&f, &access).unwrap_err().to_string(),
        u.solve_with(&access).unwrap_err(),
    ] {
        assert!(error.contains("重复定价"), "{error}");
    }
}

#[test]
fn mass_import_bounds_notices_but_still_keeps_the_final_effective_price() {
    let mut doc = base();
    doc.projects[0].factories[0].external_inputs = (0..10_000)
        .map(|i| ExternalInput {
            id: ExternalInputId(i + 4),
            flow: DualVar::Electricity,
            penalty: i as f64,
        })
        .collect();
    let state = RuntimeState::new(doc).unwrap();
    let prices = &state.document().projects[0].factories[0].external_inputs;
    assert_eq!(prices.len(), 1);
    assert_eq!(prices[0].penalty, 9999.);
    let notices = state.import_notices(P);
    assert!(notices.len() < 100);
    assert!(notices.last().unwrap().message.contains("9999"));
}

#[test]
fn duplicate_input_ids_cannot_bypass_the_price_conflict_check() {
    let input = ExternalInputId(8);
    let mut doc = base();
    let p = &mut doc.projects[0];
    for (flow, penalty) in [(DualVar::Electricity, 3.), (DualVar::Heat, 4.)] {
        p.factories[0].external_inputs.push(ExternalInput {
            id: input,
            flow: flow.clone(),
            penalty,
        });
        p.universes[0].external_inputs.push(LocatedExternalInput {
            id: input,
            flow: space(flow),
            penalty,
        });
    }
    let mut state = RuntimeState::new(doc.clone()).unwrap();
    // The address resolves to electricity, the *first* row. The second row
    // is a different entity even when a legacy file reused its stable ID.
    let local = |flow| ordinary(ExternalInputAction::SetFlow { input, flow });
    let remote = |flow| {
        located(UniverseAction::SetExternalInputFlow {
            input,
            flow: space(flow),
        })
    };
    for msg in [local(DualVar::HeatSupply), remote(DualVar::HeatSupply)] {
        assert!(
            matches!(state.dispatch(msg), Err(RuntimeError::InvalidValue(s)) if s.contains("#8"))
        );
    }
    for msg in [local(DualVar::Electricity), remote(DualVar::Electricity)] {
        let result = state.dispatch(msg).unwrap();
        assert!(!result.changed);
        assert_eq!(result.revision, 0);
    }
    assert_eq!(state.document(), &doc);

    // Batch prices resolve by resource and must still hit the second row.
    for msg in [
        ordinary(ExternalInputAction::SetPrices {
            prices: vec![price(DualVar::HeatSupply, 7.)],
        }),
        located(UniverseAction::SetExternalPrices {
            prices: vec![price(space(DualVar::HeatSupply), 7.)],
        }),
    ] {
        assert!(state.dispatch(msg).unwrap().changed);
    }
    let p = &mut doc.projects[0];
    p.factories[0].external_inputs[1].penalty = 7.;
    p.universes[0].external_inputs[1].penalty = 7.;
    assert_eq!(state.document(), &doc);
}
