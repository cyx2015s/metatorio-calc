//! Price uniqueness is a document invariant, including for non-GUI writers.
use metatorio_core::Resource;
use metatorio_factorio_engine::SolveStatus;
use metatorio_factorio_model::{
    Diagnostic, ExternalInput, ExternalInputId, ExternalPrice, FactoryId, FlowTarget, TargetId,
};
use metatorio_factorio_project::{
    AppDocument, AppMessage, ExternalInputAction, ProjectImport, RuntimeCommand, RuntimeState,
    ScopeAction, state,
};
#[path = "support/edit_project.rs"]
mod edit_project;
use edit_project::{F, P};
use metatorio_core::{DualVar, IdWithQuality, Location};
use metatorio_runtime::*;
use serde_json::json;

const U: FactoryId = FactoryId(3);

fn base() -> AppDocument {
    let mut project = edit_project::project("game", U, []);
    project.settings.all_accessible = true;
    project.factories_mut().next().unwrap().name = "factory".into();
    project.factories_mut().next().unwrap().strict_source = true;
    project.factories_mut().last().unwrap().name = "universe".into();
    project.factories_mut().last().unwrap().strict_source = true;
    AppDocument::from_projects(vec![project])
}

fn ordinary(action: ExternalInputAction) -> AppMessage {
    AppMessage::edit(P, F, ScopeAction::ExternalInput(action))
}

fn located(action: ScopeAction) -> AppMessage {
    AppMessage::edit(P, U, action)
}

fn add(flow: DualVar, penalty: f64) -> AppMessage {
    ordinary(ExternalInputAction::add(flow, penalty))
}

fn price(flow: impl Into<metatorio_core::Resource>, penalty: f64) -> ExternalPrice {
    ExternalPrice {
        resource: flow.into(),
        penalty,
    }
}

fn space(flow: DualVar) -> Resource {
    Resource::new(Location::space(), flow)
}

fn assert_prices(state: &RuntimeState, expected: &state::read::ReadSnapshot) {
    for target in [F, U] {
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
    assert!(state.import_notices(P).is_empty());
    let factory = state
        .dispatch(add(DualVar::heat(), 7.0))
        .unwrap()
        .created
        .external_inputs[0];
    let universe = state
        .dispatch(located(ScopeAction::ExternalInput(
            ExternalInputAction::add(space(DualVar::heat_supply()), 8.0),
        )))
        .unwrap()
        .created
        .external_inputs[0];
    state.mark_saved(P);
    let before = state.read_snapshot();
    for (message, id, penalty) in [
        (add(DualVar::heat(), 7.0), factory, 7.0),
        (add(DualVar::heat_supply(), 2.0), factory, 7.0),
        (add(DualVar::heat(), 9.0), factory, 7.0),
        (
            located(ScopeAction::ExternalInput(ExternalInputAction::add(
                space(DualVar::heat()),
                99.0,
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
        assert!(state.dirty_projects().is_empty());
    }
    let next = state.dispatch(add(DualVar::heat_at(165.0), 1.0)).unwrap();
    assert_eq!(next.created.external_inputs[0].0, universe.0 + 1);
    state.undo().unwrap();
    assert_prices(&state, &before);
    state.undo().unwrap();
    assert_eq!(state.read_scope(P, U).unwrap().external_input_count(), 0);
}

#[test]
fn explicit_quotes_are_atomic_and_each_scope_undoes_in_one_step() {
    let mut s = RuntimeState::new(base()).unwrap();
    let id = s
        .dispatch(add(DualVar::heat(), 1.0))
        .unwrap()
        .created
        .external_inputs[0];
    let before = s.read_snapshot();
    let prices = vec![
        price(DualVar::heat_supply(), 5.0),
        price(DualVar::electricity(), 3.0),
        price(DualVar::heat(), 5.0),
    ];
    let update = ordinary(ExternalInputAction::SetPrices { prices });
    let receipt = s.dispatch(update.clone()).unwrap();
    assert_eq!(receipt.created.external_inputs.len(), 1);
    let electricity = receipt.created.external_inputs[0];
    assert!(!s.dispatch(update).unwrap().changed);
    let rows = s.read_scope(P, F).unwrap();
    assert_eq!(rows.external_input_count(), 2);
    assert_eq!(rows.external_input_id(0), Some(id));
    assert_eq!(rows.external_input(0), (&DualVar::heat().into(), 5.));
    assert_eq!(rows.external_input_id(1), Some(electricity));
    assert_eq!(rows.external_input(1), (&DualVar::electricity().into(), 3.));
    let middle = s.read_snapshot();
    let other = Resource::new(Location::planet("nauvis"), DualVar::heat());
    let receipt = s
        .dispatch(located(ScopeAction::ExternalInput(
            ExternalInputAction::SetPrices {
                prices: vec![
                    price(space(DualVar::heat_supply()), 2.0),
                    price(other, 3.0),
                    price(space(DualVar::heat()), 2.0),
                ],
            },
        )))
        .unwrap();
    assert!(receipt.commands.contains(&RuntimeCommand::Recompute {
        project: P,
        target: U
    }));
    assert_eq!(receipt.created.external_inputs.len(), 2);
    let after = s.read_snapshot();
    let rows = after.scope(P, U).unwrap();
    assert_eq!(
        rows.external_input(0),
        (
            &metatorio_core::Resource::new(Location::space(), DualVar::heat_supply()),
            2.
        )
    );
    assert_eq!(
        rows.external_input(1),
        (
            &metatorio_core::Resource::new(Location::planet("nauvis"), DualVar::heat()),
            3.
        )
    );
    let planet = receipt.created.external_inputs[1];
    for collision in [
        ordinary(ExternalInputAction::SetFlow {
            input: electricity,
            resource: DualVar::heat_supply().into(),
        }),
        located(ScopeAction::ExternalInput(ExternalInputAction::SetFlow {
            input: planet,
            resource: space(DualVar::heat()).into(),
        })),
    ] {
        let diagnostic = Diagnostic::from(s.dispatch(collision).unwrap_err());
        assert_eq!(diagnostic.code, "duplicate-external-price");
        assert!(after.is_current(&s));
        assert_prices(&s, &after);
    }
    for bad in [6.0, -1.0, f64::NAN, f64::INFINITY] {
        for message in [
            ordinary(ExternalInputAction::SetPrices {
                prices: vec![
                    price(DualVar::heat(), 2.0),
                    price(DualVar::heat_at(500.0), 1.0),
                    price(DualVar::heat_supply(), bad),
                ],
            }),
            located(ScopeAction::ExternalInput(ExternalInputAction::SetPrices {
                prices: vec![
                    price(space(DualVar::heat()), 3.0),
                    price(space(DualVar::electricity()), 0.0),
                    price(space(DualVar::heat_supply()), bad),
                ],
            })),
        ] {
            let diagnostic = Diagnostic::from(s.dispatch(message).unwrap_err());
            // Positions are the only addresses available for uncommitted prices.
            assert!(diagnostic.message.contains("第 3"), "{diagnostic}");
            if bad == 6.0 {
                assert_eq!(diagnostic.code, "duplicate-external-price");
                assert!(diagnostic.message.contains("第 1"));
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
        DualVar::heat(),
        DualVar::heat_at(165.0),
        DualVar::heat_at(500.0),
    ];
    for quality in ["normal", "legendary"] {
        flows.push(DualVar::item(IdWithQuality::new("gear", quality)));
    }
    for temperature in [[15, 100], [100, 100], [80, 150]] {
        flows.push(DualVar::fluid("water".into(), temperature.map(Into::into)));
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
        let rows = s.read_scope(P, F).unwrap();
        assert_eq!(
            rows.external_input_id(i),
            Some(result.created.external_inputs[i])
        );
        assert_eq!(rows.external_input(i), (&flow.clone().into(), i as f64));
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
    let mut doc = json!({"schema_version":{"game":"factorio","requires":[]},"projects":[{
        "id":P,"context_id":"game","settings":{"all_accessible":true},
        "factories":[{"id":F,"name":"factory","strict_source":true}],
        "universes":[{"id":U,"name":"universe","strict_source":true}]
    }]});
    for (name, flow, offset) in [
        ("factories", json!("Electricity"), 0),
        ("universes", json!(space(DualVar::electricity())), 10),
    ] {
        let obj = &mut doc["projects"][0][name][0];
        obj["targets"] = json!([{"id":offset+4,"flow":flow,"amount":6.0}]);
        obj["external_inputs"] = json!([
            {"id":offset+5,"flow":flow,"penalty":1.0},
            {"id":offset+6,"flow":flow,"penalty":2.0},
            {"id":offset+7,"flow":flow,"penalty":3.0}
        ]);
    }
    let current: AppDocument = serde_json::from_value(doc.clone()).unwrap();
    doc["schema_version"] = json!(2);
    let legacy: AppDocument = serde_json::from_value(doc).unwrap();
    assert!(!current.origin.is_legacy() && legacy.origin.is_legacy());
    for source in [legacy, current] {
        assert_merged_prices(source);
    }
}

#[cfg(feature = "highs")]
fn assert_merged_prices(source: AppDocument) {
    let mut r = Runtime::from_document(source).unwrap();
    r.install_context(
        "game".into(),
        metatorio_data::store::PrototypeStore::load(&json!({})).unwrap(),
    )
    .unwrap();
    let messages = r.state().import_notices(P);
    for name in ["factory", "universe"] {
        assert!(
            messages
                .iter()
                .any(|m| m.message.contains(name) && m.message.contains("价格 3"))
        );
    }
    for (scope, id, place) in [(F, 5, None), (U, 15, Some(Location::space()))] {
        let rows = r.state().read_scope(P, scope).unwrap();
        assert_eq!(rows.external_input_count(), 1);
        assert_eq!(rows.external_input_id(0), Some(ExternalInputId(id)));
        assert_eq!(
            rows.external_input(0),
            (
                &metatorio_core::Resource {
                    location: place.clone(),
                    flow: DualVar::electricity(),
                    ..Default::default()
                },
                3.
            )
        );
    }
    let clean = RuntimeState::new(r.state().read_snapshot().export_document()).unwrap();
    assert!(clean.import_notices(P).is_empty());
    let SolveStatus::Solved { cost, .. } = r.solve(P, F).unwrap().status else {
        panic!()
    };
    assert_eq!(cost, 18.0);
    let SolveStatus::Solved { cost, .. } = r.solve(P, U).unwrap().status else {
        panic!()
    };
    assert_eq!(cost, 18.0);
}

#[test]
fn mass_import_bounds_notices_but_still_keeps_the_final_effective_price() {
    let prices = (0..10_000)
        .map(|i| json!({"id":i+4,"flow":"Electricity","penalty":i}))
        .collect::<Vec<_>>();
    let doc = ProjectImport::parse(
        &json!({"projects":[{"id":P,"factories":[{"id":F,"external_inputs":prices}]}]}).to_string(),
    )
    .unwrap()
    .into_document()
    .unwrap();
    let state = RuntimeState::new(doc).unwrap();
    let rows = state.read_scope(P, F).unwrap();
    assert_eq!(rows.external_input_count(), 1);
    assert_eq!(rows.external_input_id(0), Some(ExternalInputId(4)));
    assert_eq!(
        rows.external_input(0),
        (&DualVar::electricity().into(), 9999.)
    );
    let notices = state.import_notices(P);
    assert!(notices.len() < 100);
    assert!(notices.last().unwrap().message.contains("9999"));
}

#[test]
fn duplicate_input_ids_cannot_bypass_the_price_conflict_check() {
    let input = ExternalInputId(8);
    let mut doc = base();
    let p = &mut doc.projects[0];
    for (flow, penalty) in [(DualVar::electricity(), 3.), (DualVar::heat(), 4.)] {
        p.factories_mut()
            .next()
            .unwrap()
            .external_inputs
            .push(ExternalInput {
                id: input,
                flow: flow.clone().into(),
                penalty,
            });
        p.factories_mut()
            .last()
            .unwrap()
            .external_inputs
            .push(ExternalInput {
                id: input,
                flow: space(flow).into(),
                penalty,
            });
    }
    let mut state = RuntimeState::new(doc).unwrap();
    // The old address still means electricity. The error must point to the
    // repaired heat row in the same scope, not to the original shared ID.
    let repaired = [F, U].map(|scope| {
        let id = state
            .read_scope(P, scope)
            .unwrap()
            .external_input_id(1)
            .unwrap();
        assert_ne!(id, input);
        id
    });
    let local = |flow: DualVar| {
        ordinary(ExternalInputAction::SetFlow {
            input,
            resource: flow.into(),
        })
    };
    let remote = |flow| {
        located(ScopeAction::ExternalInput(ExternalInputAction::SetFlow {
            input,
            resource: space(flow).into(),
        }))
    };
    for (msg, id) in [
        local(DualVar::heat_supply()),
        remote(DualVar::heat_supply()),
    ]
    .into_iter()
    .zip(repaired)
    {
        let before = state.checkpoint();
        let diagnostic = Diagnostic::from(state.dispatch(msg).unwrap_err());
        assert_eq!(diagnostic.code, "duplicate-external-price");
        // The displayed address must still lead to the repaired row.
        assert!(
            diagnostic.message.contains(&format!("#{}", id.0)),
            "{diagnostic}"
        );
        assert_eq!(state.checkpoint(), before);
    }
    for msg in [
        local(DualVar::electricity()),
        remote(DualVar::electricity()),
    ] {
        let result = state.dispatch(msg).unwrap();
        assert!(!result.changed);
        assert_eq!(result.revision, 0);
    }
    let check = |state: &RuntimeState, heat| {
        for ((scope, place), id) in [(F, None), (U, Some(Location::space()))]
            .into_iter()
            .zip(repaired)
        {
            let rows = state.read_scope(P, scope).unwrap();
            assert_eq!(rows.external_input_count(), 2);
            assert_eq!(rows.external_input_id(0), Some(input));
            assert_eq!(rows.external_input_id(1), Some(id));
            assert_eq!(
                rows.external_input(0),
                (
                    &metatorio_core::Resource {
                        location: place.clone(),
                        flow: DualVar::electricity(),
                        ..Default::default()
                    },
                    3.
                )
            );
            assert_eq!(
                rows.external_input(1),
                (
                    &metatorio_core::Resource {
                        location: place.clone(),
                        flow: DualVar::heat(),
                        ..Default::default()
                    },
                    heat
                )
            );
        }
    };
    check(&state, 4.);

    // Batch prices resolve by resource and must still hit the second row.
    for msg in [
        ordinary(ExternalInputAction::SetPrices {
            prices: vec![price(DualVar::heat_supply(), 7.)],
        }),
        located(ScopeAction::ExternalInput(ExternalInputAction::SetPrices {
            prices: vec![price(space(DualVar::heat_supply()), 7.)],
        })),
    ] {
        assert!(state.dispatch(msg).unwrap().changed);
    }
    check(&state, 7.);
}

fn prices_for_order(first: u64) -> Runtime {
    let mut doc = base();
    let p = &mut doc.projects[0];
    let flows = [
        DualVar::electricity(),
        DualVar::heat(),
        DualVar::heat_at(165.),
        DualVar::heat_at(500.),
    ];
    for (n, flow) in [first, 12, 13, 14].into_iter().zip(flows) {
        let id = ExternalInputId(n);
        let penalty = n as f64;
        p.factories_mut()
            .next()
            .unwrap()
            .external_inputs
            .push(ExternalInput {
                id,
                flow: flow.clone().into(),
                penalty,
            });
        p.factories_mut()
            .last()
            .unwrap()
            .external_inputs
            .push(ExternalInput {
                id,
                flow: space(flow).into(),
                penalty: penalty + 10.,
            });
    }
    Runtime::from_document(doc).unwrap()
}

fn price_order(scope: FactoryId, inputs: &[u64]) -> AppMessage {
    let action = json!({"set-order":{"inputs":inputs}});
    match scope {
        F => ordinary(serde_json::from_value(action).unwrap()),
        U => located(ScopeAction::ExternalInput(
            serde_json::from_value(action).unwrap(),
        )),
        _ => unreachable!(),
    }
}

#[test]
fn price_permutation_is_one_guarded_undo_without_repricing_or_solving() {
    for (scope, sibling) in [(F, U), (U, F)] {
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
        assert!(undo.history.workspace.undo.is_none() && undo.history.workspace.redo.is_some());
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
    for scope in [F, U] {
        for (first, ids) in [
            (11, &[14, 13, 12][..]),
            (11, &[14, 13, 12, 99]),
            (11, &[14, 13, 12, 12]),
            (12, &[12, 12, 13, 14]), // A caller replaying the unrepaired file order.
        ] {
            let mut rt = prices_for_order(first);
            let before = rt.state().checkpoint();
            let guard = rt.edit_guard(P).unwrap();
            let err = rt
                .dispatch_checked(&guard, price_order(scope, ids))
                .unwrap_err();
            assert_ne!(err.code, "stale-edit");
            assert_eq!(rt.state().checkpoint(), before);
        }
    }
}

#[cfg(feature = "highs")]
#[test]
fn a_free_deposit_can_be_quoted_without_changing_the_requested_quantity() {
    let mut doc = base();
    let project = &mut doc.projects[0];
    let mine = DualVar::entity(IdWithQuality::from("deposit"));
    let here = Resource::new(Location::planet("home"), mine.clone());
    project.factories_mut().next().unwrap().settings.planet = Some("home".into());
    project
        .factories_mut()
        .next()
        .unwrap()
        .targets
        .push(FlowTarget {
            id: TargetId(1),
            flow: mine.clone().into(),
            amount: 2.,
        });
    project
        .factories_mut()
        .last()
        .unwrap()
        .targets
        .push(FlowTarget {
            id: TargetId(1),
            flow: here.clone().into(),
            amount: 2.,
        });
    let mut runtime = Runtime::from_document(doc).unwrap();
    runtime.install_context("game".into(), metatorio_data::store::PrototypeStore::load(&json!({
        "planet":{"home":{"map_gen_settings":{"autoplace_controls":{"ore":{}}}}},
        "item":{"ore":{}},
        "resource":{"deposit":{"autoplace":{"control":"ore"},"minable":{"mining_time":1,"result":"ore"}}}
    })).unwrap()).unwrap();

    let costs = |rt: &Runtime| {
        let SolveStatus::Solved { cost: local, .. } = rt.solve(P, F).unwrap().status else {
            panic!("missing ground source")
        };
        let SolveStatus::Solved { cost: joint, .. } = rt.solve(P, U).unwrap().status else {
            panic!("missing located source")
        };
        (local, joint)
    };
    // Buy exactly two entity units. A natural source is free even under strict
    // supply. Its presence grants neither mining equipment nor ore products.
    assert_eq!(costs(&runtime), (0., 0.));
    runtime.dispatch(add(mine, 3.)).unwrap();
    assert_eq!(costs(&runtime), (6., 0.));
    runtime
        .dispatch(located(ScopeAction::ExternalInput(
            ExternalInputAction::add(here, 3.),
        )))
        .unwrap();
    assert_eq!(costs(&runtime), (6., 6.));
    runtime.undo().unwrap();
    runtime.undo().unwrap();
    assert_eq!(costs(&runtime), (0., 0.));
}
