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
        action: FactoryAction::Table(TableAction::ExternalInput(action)),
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
    ordinary(ExternalInputAction::add(flow, penalty))
}

fn price<F>(flow: F, penalty: f64) -> ExternalPrice<F> {
    ExternalPrice { flow, penalty }
}

fn space(flow: DualVar) -> LocatedDualVar {
    LocatedDualVar::new(Location::Space, flow)
}

const FACTORY: analysis::AnalysisScope = analysis::AnalysisScope::Factory(F);
const UNIVERSE: analysis::AnalysisScope = analysis::AnalysisScope::Universe(U);

fn assert_prices(state: &RuntimeState, expected: &state::read::ReadSnapshot) {
    for target in [FACTORY, UNIVERSE] {
        let rows = state.read_scope(P, target).unwrap();
        let saved = expected.scope(P, target).unwrap();
        assert_eq!(rows.external_input_count(), saved.external_input_count());
        for i in 0..saved.external_input_count() {
            assert_eq!(rows.external_input_id(i), saved.external_input_id(i));
            assert_eq!(rows.external_input(i), saved.external_input(i));
        }
    }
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
        .dispatch(located(UniverseAction::Table(TableAction::ExternalInput(
            ExternalInputAction::add(space(DualVar::HeatSupply), 8.0),
        ))))
        .unwrap()
        .created
        .external_inputs[0];
    state.dirty_projects.clear();
    let before = state.read_snapshot();
    for (message, id, penalty) in [
        (add(DualVar::Heat, 7.0), factory, 7.0),
        (add(DualVar::HeatSupply, 2.0), factory, 7.0),
        (add(DualVar::Heat, 9.0), factory, 7.0),
        (
            located(UniverseAction::Table(TableAction::ExternalInput(
                ExternalInputAction::add(space(DualVar::Heat), 99.0),
            ))),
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
        assert!(before.is_current(&state));
        assert_prices(&state, &before);
        assert!(state.dirty_projects.is_empty());
    }
    let next = state.dispatch(add(DualVar::heat_at(165.0), 1.0)).unwrap();
    assert_eq!(next.created.external_inputs[0].0, universe.0 + 1);
    state.undo().unwrap();
    assert_prices(&state, &before);
    state.undo().unwrap();
    assert_eq!(
        state
            .read_scope(P, UNIVERSE)
            .unwrap()
            .external_input_count(),
        0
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
    let before = s.read_snapshot();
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
    let rows = s.read_scope(P, FACTORY).unwrap();
    assert_eq!(rows.external_input_count(), 2);
    assert_eq!(rows.external_input_id(0), Some(id));
    assert_eq!(rows.external_input(0), (None, &DualVar::Heat, 5.));
    assert_eq!(rows.external_input_id(1), Some(electricity));
    assert_eq!(rows.external_input(1), (None, &DualVar::Electricity, 3.));
    let middle = s.read_snapshot();
    let other = LocatedDualVar::new(Location::planet("nauvis"), DualVar::Heat);
    let receipt = s
        .dispatch(located(UniverseAction::Table(TableAction::ExternalInput(
            ExternalInputAction::SetPrices {
                prices: vec![
                    price(space(DualVar::HeatSupply), 2.0),
                    price(other, 3.0),
                    price(space(DualVar::Heat), 2.0),
                ],
            },
        ))))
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
    let after = s.read_snapshot();
    let rows = after.scope(P, UNIVERSE).unwrap();
    assert_eq!(
        rows.external_input(0),
        (Some(&Location::Space), &DualVar::HeatSupply, 2.)
    );
    assert_eq!(
        rows.external_input(1),
        (Some(&Location::planet("nauvis")), &DualVar::Heat, 3.)
    );
    let planet = receipt.created.external_inputs[1];
    for collision in [
        ordinary(ExternalInputAction::SetFlow {
            input: electricity,
            flow: DualVar::HeatSupply,
        }),
        located(UniverseAction::Table(TableAction::ExternalInput(
            ExternalInputAction::SetFlow {
                input: planet,
                flow: space(DualVar::Heat),
            },
        ))),
    ] {
        assert!(
            s.dispatch(collision)
                .unwrap_err()
                .to_string()
                .contains("已有外供")
        );
        assert!(after.is_current(&s));
        assert_prices(&s, &after);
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
            located(UniverseAction::Table(TableAction::ExternalInput(
                ExternalInputAction::SetPrices {
                    prices: vec![
                        price(space(DualVar::Heat), 3.0),
                        price(space(DualVar::Electricity), 0.0),
                        price(space(DualVar::HeatSupply), bad),
                    ],
                },
            ))),
        ] {
            let reason = s.dispatch(message).unwrap_err().to_string();
            assert!(reason.contains("第 3"), "{reason}");
            if bad == 6.0 {
                assert!(reason.contains("第 1") && reason.contains("冲突"));
            }
            assert!(after.is_current(&s));
            assert_prices(&s, &after);
        }
    }
    s.undo().unwrap();
    assert_prices(&s, &middle);
    s.undo().unwrap();
    assert_prices(&s, &before);
    s.redo().unwrap();
    s.redo().unwrap();
    assert_prices(&s, &after);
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
        let rows = s.read_scope(P, FACTORY).unwrap();
        assert_eq!(
            rows.external_input_id(i),
            Some(result.created.external_inputs[i])
        );
        assert_eq!(rows.external_input(i), (None, &flow, i as f64));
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
    let messages = r.state().import_notices(P);
    for name in ["factory", "universe"] {
        assert!(
            messages
                .iter()
                .any(|m| m.message.contains(name) && m.message.contains("价格 3"))
        );
    }
    for (scope, id, place) in [(FACTORY, 5, None), (UNIVERSE, 15, Some(Location::Space))] {
        let rows = r.state().read_scope(P, scope).unwrap();
        assert_eq!(rows.external_input_count(), 1);
        assert_eq!(rows.external_input_id(0), Some(ExternalInputId(id)));
        assert_eq!(
            rows.external_input(0),
            (place.as_ref(), &DualVar::Electricity, 3.)
        );
    }
    let clean = RuntimeState::new(r.state().read_snapshot().export_document()).unwrap();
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
    let rows = state.read_scope(P, FACTORY).unwrap();
    assert_eq!(rows.external_input_count(), 1);
    assert_eq!(rows.external_input_id(0), Some(ExternalInputId(4)));
    assert_eq!(rows.external_input(0), (None, &DualVar::Electricity, 9999.));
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
    let mut state = RuntimeState::new(doc).unwrap();
    // The address resolves to electricity, the *first* row. The second row
    // is a different entity even when a legacy file reused its stable ID.
    let local = |flow| ordinary(ExternalInputAction::SetFlow { input, flow });
    let remote = |flow| {
        located(UniverseAction::Table(TableAction::ExternalInput(
            ExternalInputAction::SetFlow {
                input,
                flow: space(flow),
            },
        )))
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
    let check = |state: &RuntimeState, heat| {
        for (scope, place) in [(FACTORY, None), (UNIVERSE, Some(Location::Space))] {
            let rows = state.read_scope(P, scope).unwrap();
            assert_eq!(rows.external_input_count(), 2);
            assert_eq!(rows.external_input_id(0), Some(input));
            assert_eq!(rows.external_input_id(1), Some(input));
            assert_eq!(
                rows.external_input(0),
                (place.as_ref(), &DualVar::Electricity, 3.)
            );
            assert_eq!(
                rows.external_input(1),
                (place.as_ref(), &DualVar::Heat, heat)
            );
        }
    };
    check(&state, 4.);

    // Batch prices resolve by resource and must still hit the second row.
    for msg in [
        ordinary(ExternalInputAction::SetPrices {
            prices: vec![price(DualVar::HeatSupply, 7.)],
        }),
        located(UniverseAction::Table(TableAction::ExternalInput(
            ExternalInputAction::SetPrices {
                prices: vec![price(space(DualVar::HeatSupply), 7.)],
            },
        ))),
    ] {
        assert!(state.dispatch(msg).unwrap().changed);
    }
    check(&state, 7.);
}

fn prices_for_order(first: u64) -> Runtime {
    let mut doc = base();
    let p = &mut doc.projects[0];
    let flows = [
        DualVar::Electricity,
        DualVar::Heat,
        DualVar::heat_at(165.),
        DualVar::heat_at(500.),
    ];
    for (n, flow) in [first, 12, 13, 14].into_iter().zip(flows) {
        let id = ExternalInputId(n);
        let penalty = n as f64;
        p.factories[0].external_inputs.push(ExternalInput {
            id,
            flow: flow.clone(),
            penalty,
        });
        p.universes[0].external_inputs.push(LocatedExternalInput {
            id,
            flow: space(flow),
            penalty: penalty + 10.,
        });
    }
    Runtime::from_document(doc).unwrap()
}

fn price_order(scope: analysis::AnalysisScope, inputs: &[u64]) -> AppMessage {
    let action = json!({"set-order":{"inputs":inputs}});
    match scope {
        FACTORY => ordinary(serde_json::from_value(action).unwrap()),
        UNIVERSE => located(UniverseAction::Table(TableAction::ExternalInput(
            serde_json::from_value(action).unwrap(),
        ))),
        _ => unreachable!(),
    }
}

#[test]
fn price_permutation_is_one_guarded_undo_without_repricing_or_solving() {
    for (scope, sibling) in [(FACTORY, UNIVERSE), (UNIVERSE, FACTORY)] {
        let mut rt = prices_for_order(11);
        let guard = rt.edit_guard(P).unwrap();
        let before = rt.state().read_snapshot();
        let noop = rt
            .dispatch_checked(&guard, price_order(scope, &[11, 12, 13, 14]))
            .unwrap();
        assert!(!noop.changed && noop.commands.is_empty());
        let ids = &[14, 13, 12, 11];
        let changed = rt
            .dispatch_checked(&guard, price_order(scope, ids))
            .unwrap();
        assert!(changed.changed);
        assert_eq!(changed.revision, noop.revision + 1);
        assert_eq!(
            changed.commands,
            [RuntimeCommand::Persist {
                project: P,
                path: None
            }]
        );
        let after = rt.state().read_snapshot();
        for target in [scope, sibling] {
            let old = before.scope(P, target).unwrap();
            let new = after.scope(P, target).unwrap();
            assert_eq!(new.solve_version(), old.solve_version());
            assert_eq!(new.external_input_count(), 4);
            for i in 0..4 {
                let j = if scope == target { 3 - i } else { i };
                assert_eq!(new.external_input_id(i), old.external_input_id(j));
                assert_eq!(new.external_input(i), old.external_input(j));
            }
        }
        rt.check_edit(&guard, &price_order(sibling, ids)).unwrap();
        let undo = rt.undo().unwrap();
        assert!(!undo.history.can_undo && undo.history.can_redo);
        assert_prices(rt.state(), &before);
        let err = rt
            .dispatch_checked(&guard, price_order(scope, ids))
            .unwrap_err();
        assert_eq!(err.code, "stale-edit");
        rt.redo().unwrap();
        assert_prices(rt.state(), &after);
    }
}

#[test]
fn price_permutation_requires_each_current_id_exactly_once_before_writing() {
    for scope in [FACTORY, UNIVERSE] {
        for (first, ids) in [
            (11, &[14, 13, 12][..]),
            (11, &[14, 13, 12, 99]),
            (11, &[14, 13, 12, 12]),
            (12, &[12, 12, 13, 14]), // Legacy ambiguous IDs, even in unchanged order.
        ] {
            let mut rt = prices_for_order(first);
            let before = rt.state().clone();
            let guard = rt.edit_guard(P).unwrap();
            let err = rt
                .dispatch_checked(&guard, price_order(scope, ids))
                .unwrap_err();
            assert_ne!(err.code, "stale-edit");
            assert_eq!(*rt.state(), before);
        }
    }
}
