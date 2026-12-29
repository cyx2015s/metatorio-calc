use metatorio_core::{
    DualVar, IdWithQuality, LocatedDualVar, LocatedMechanic, Location, OrbitalCargoMechanic,
};
use metatorio_data::store::PrototypeStore;
use metatorio_runtime::{
    AppMessage, MechanicAction, MechanicId, NewMechanic, ProjectId, Runtime, SelectionEdit,
    Transport, UniverseId,
    analysis::AnalysisScope,
    document::AppDocument,
    state::read::ReadScope,
    universe::{UniverseSolveStatus, expand_located_mechanic},
};
#[cfg(feature = "highs")]
use metatorio_runtime::{settings::fields, state::read::ReadContent};
use serde_json::json;

fn cargo() -> OrbitalCargoMechanic {
    OrbitalCargoMechanic {
        location: Location::planet("a"),
        item: IdWithQuality::new("ore", "rare"),
    }
}
fn store() -> PrototypeStore {
    PrototypeStore::load(&json!({"item":{"ore":{"stack_size":50,"weight":2000}},"planet":{"a":{},"b":{}},"quality":{"normal":{"level":0,"next":"rare"},"rare":{"level":2}}})).unwrap()
}
fn runtime() -> Runtime {
    with_universe(|_| {})
}
fn with_universe(configure: impl FnOnce(&mut metatorio_runtime::UniverseDocument)) -> Runtime {
    let mut doc:AppDocument=serde_json::from_value(json!({"projects":[{"id":1,"settings":{"all_accessible":true,"quality_limit":"rare"},"planning":{"preserve_existing_mechanics":false},"universes":[{"id":3,"strict_source":true,"targets":[{"id":4,"flow":{"location":{"kind":"planet","name":"b"},"flow":{"Item":{"id":"ore","quality":"rare"}}},"amount":100}],"external_inputs":[{"id":5,"flow":{"location":{"kind":"planet","name":"a"},"flow":{"Item":{"id":"ore","quality":"rare"}}},"penalty":0},{"id":6,"flow":{"location":{"kind":"planet","name":"a"},"flow":"RocketWeightCapacity"},"penalty":0}]}]}]})).unwrap();
    configure(&mut doc.projects[0].universes[0]);
    let mut r = Runtime::from_document(doc).unwrap();
    r.install_context("cargo".into(), store()).unwrap();
    r.set_active_context(Some("cargo".into()));
    r
}
fn universe(r: &Runtime) -> ReadScope<'_> {
    r.state()
        .read_scope(ProjectId(1), AnalysisScope::Universe(UniverseId(3)))
        .unwrap()
}
#[test]
fn opposite_directions_preserve_quality_and_charge_weight_or_stacks() {
    let store = store();
    let game = Default::default();
    let cargo = cargo();
    let up = expand_located_mechanic(&store, &game, &LocatedMechanic::RocketExport(cargo.clone()))
        .unwrap();
    let down = expand_located_mechanic(&store, &game, &LocatedMechanic::OrbitalDrop(cargo.clone()))
        .unwrap();
    let local = LocatedDualVar::new(cargo.location.clone(), DualVar::Item(cargo.item.clone()));
    let space = LocatedDualVar::new(Location::Space, DualVar::Item(cargo.item.clone()));
    assert_eq!(up[0].0[&local], -1.0);
    assert_eq!(up[0].0[&space], 1.0);
    assert_eq!(
        up[0].0[&LocatedDualVar::new(cargo.location.clone(), DualVar::RocketWeightCapacity)],
        -2000.0
    );
    assert_eq!(up[0].1, 2.0 * 262_144.0);
    assert_eq!(down[0].0.len(), 2);
    assert_eq!(down[0].0[&space], -1.0);
    assert_eq!(down[0].0[&local], 1.0);
    assert_eq!(down[0].1, 1.28);
    for transport in [LocatedMechanic::RocketExport, LocatedMechanic::OrbitalDrop] {
        assert!(
            expand_located_mechanic(
                &store,
                &game,
                &transport(OrbitalCargoMechanic {
                    location: Location::Space,
                    ..cargo.clone()
                })
            )
            .is_err()
        );
    }
    assert!(
        expand_located_mechanic(
            &store,
            &game,
            &LocatedMechanic::OrbitalDrop(OrbitalCargoMechanic {
                item: IdWithQuality::from("missing"),
                ..cargo
            })
        )
        .is_err()
    );
}
#[test]
fn bound_shipments_require_one_item_and_a_planet_before_publication() {
    let mut runtime = runtime();
    let before = runtime.state().checkpoint();
    let guard = runtime.edit_guard(ProjectId(1)).unwrap();
    for direction in [Transport::RocketExport, Transport::OrbitalDrop] {
        let blank = NewMechanic::new(direction);
        let item = MechanicAction::Select(SelectionEdit::Item(cargo().item));
        let one = blank.clone().with(item.clone());
        let planet = Some(Location::planet("b"));
        for bad in [
            blank
                .clone()
                .with(MechanicAction::Select(SelectionEdit::Item(
                    IdWithQuality::new("ore", ""),
                )))
                .at(planet.clone()),
            blank.at(planet.clone()),
            one.clone().with(item).at(planet.clone()),
            one.clone()
                .with(MechanicAction::Select(SelectionEdit::Machine("ore".into())))
                .at(planet),
            one.clone().at(None),
            one.clone().at(Some(Location::Space)),
            one.at(Some(Location::planet(""))),
        ] {
            let message = AppMessage::edit(ProjectId(1), UniverseId(3), bad);
            assert!(runtime.dispatch_checked(&guard, message).is_err());
            assert_eq!(runtime.state().checkpoint(), before);
        }
    }
}

#[test]
fn no_hidden_delivery_and_disabled_drop_cannot_satisfy_target() {
    let mut r = with_universe(|u| {
        u.mechanics
            .push(metatorio_runtime::document::UniverseMechanicEntry {
                id: MechanicId(10),
                enabled: true,
                mechanic: LocatedMechanic::RocketExport(cargo()),
            });
    });
    assert!(matches!(
        r.solve_universe(ProjectId(1), UniverseId(3))
            .unwrap()
            .status,
        UniverseSolveStatus::NotSolved { .. }
    ));
    let drop = NewMechanic::new(Transport::OrbitalDrop)
        .with(MechanicAction::Select(SelectionEdit::Item(cargo().item)));
    let added = r
        .dispatch(AppMessage::edit(
            ProjectId(1),
            UniverseId(3),
            drop.at(Some(Location::planet("b"))),
        ))
        .unwrap();
    let [drop_id] = added.created.mechanics.as_slice() else {
        panic!("{added:?}")
    };
    assert_ne!(*drop_id, MechanicId(10));
    let result = r.solve_universe(ProjectId(1), UniverseId(3)).unwrap();
    let UniverseSolveStatus::Solved {
        cost, mechanics, ..
    } = result.status
    else {
        panic!("{result:?}")
    };
    assert!((cost - 52_428_928.0).abs() < 1e-8);
    assert_eq!(mechanics.len(), 2);
    assert_eq!(
        mechanics
            .iter()
            .find(|m| m.mechanic == MechanicId(10))
            .unwrap()
            .cost,
        2.0 * 262_144.0
    );
    assert_eq!(
        mechanics
            .iter()
            .find(|m| m.mechanic == *drop_id)
            .unwrap()
            .cost,
        1.28
    );
    assert_eq!(
        mechanics.iter().map(|m| m.mechanic).collect::<Vec<_>>(),
        [MechanicId(10), *drop_id],
    );
    assert!(mechanics.iter().all(|m| (m.amount - 100.0).abs() < 1e-8));
    r.dispatch(AppMessage::edit(
        ProjectId(1),
        UniverseId(3),
        metatorio_runtime::ScopeAction::MechanicList(
            metatorio_runtime::MechanicListAction::SetEnabled {
                mechanic: *drop_id,
                enabled: false,
            },
        ),
    ))
    .unwrap();
    assert!(matches!(
        r.solve_universe(ProjectId(1), UniverseId(3))
            .unwrap()
            .status,
        UniverseSolveStatus::NotSolved { .. }
    ));
}
#[cfg(feature = "highs")]
#[test]
fn joint_planning_writes_both_directions_with_actual_delivery_cost() {
    let mut r = runtime();
    let result = r.auto_plan_universe(ProjectId(1), UniverseId(3)).unwrap();
    let UniverseSolveStatus::Solved { cost, .. } = result.status else {
        panic!("{result:?}")
    };
    assert!((cost - 52_428_928.0).abs() < 1e-8);
    let entries = universe(&r);
    assert_eq!(entries.len(), 2);
    assert!(
        entries
            .rows()
            .any(|e| matches!(e.content, ReadContent::RocketExport(c)
        if e.location == Some(&Location::planet("a")) && c.quality == "rare"))
    );
    assert!(
        entries
            .rows()
            .any(|e| matches!(e.content, ReadContent::OrbitalDrop(c)
        if e.location == Some(&Location::planet("b")) && c.quality == "rare"))
    );
    assert!(r.state().history_status().can_undo);
}
#[test]
fn transport_commands_are_editable_clonable_and_undoable() {
    let mut r = runtime();
    let before = r.state().read_snapshot().export_document();
    let message = json!({"scope":"edit","action":{
        "project":1, "target":{"universe":3},
        "action":{"add-mechanic":{
            "location":{"kind":"planet","name":"b"},
            "mechanic":{"kind":"orbital-drop","fields":[
                {"select":{"role":"item","value":{"id":"ore","quality":"normal"}}}
            ]}
        }}
    }});
    let reply = r
        .dispatch(serde_json::from_value(message).unwrap())
        .unwrap();
    let id = reply.created.mechanics[0];
    for action in [
        json!({"mechanic":{"mechanic":id,"action":{"select":{"role":"item","value":{"id":"ore","quality":"rare"}}}}}),
        json!({"mechanic-list":{"clone":{"mechanic":id}}}),
    ] {
        r.dispatch(
            serde_json::from_value(
                json!({"scope":"edit","action":{"project":1,"target": {"universe": 3},"action":action}}),
            )
            .unwrap(),
        )
        .unwrap();
    }
    let cloned = universe(&r);
    assert_eq!(cloned.len(), 2);
    assert_ne!(cloned.row_entity(0).unwrap(), cloned.row_entity(1).unwrap());
    assert_eq!(cloned.row_id(0), Some(id));
    for _ in 0..3 {
        r.dispatch(serde_json::from_value(json!({"scope":"history","action":"undo"})).unwrap())
            .unwrap();
    }
    assert_eq!(r.state().read_snapshot().export_document(), before);
    assert!(serde_json::from_value::<LocatedMechanic>(json!({"type":"transfer"})).is_err());
}

#[test]
fn default_prices_match_50kg_and_50_item_stack_examples() {
    let store =
        PrototypeStore::load(&json!({"item":{"ore":{"stack_size":50,"weight":50000}}})).unwrap();
    let up = expand_located_mechanic(
        &store,
        &Default::default(),
        &LocatedMechanic::RocketExport(cargo()),
    )
    .unwrap();
    let down = expand_located_mechanic(
        &store,
        &Default::default(),
        &LocatedMechanic::OrbitalDrop(cargo()),
    )
    .unwrap();
    assert_eq!(up[0].1, 50.0 * 262_144.0);
    assert_eq!(down[0].1, 1.28);
}

#[cfg(feature = "highs")]
#[test]
fn project_price_overrides_roundtrip_and_reach_joint_planning() {
    use metatorio_runtime::{SettingAction, document::OrbitalTransportCosts};
    let default: OrbitalTransportCosts = serde_json::from_value(json!({})).unwrap();
    assert_eq!(default, OrbitalTransportCosts::default());
    assert_eq!(default.rocket_export_per_kg, 262_144.0);
    assert_eq!(default.orbital_drop_per_stack, 64.0);
    assert_eq!(default.orbital_drop_spoil_penalty, 262_144.0);
    // Persisted coefficients remain explicit overrides.
    let saved: OrbitalTransportCosts = serde_json::from_value(json!({
        "rocket_export_per_kg": 1, "orbital_drop_per_stack": 64,
        "orbital_drop_spoil_penalty": 216000
    }))
    .unwrap();
    assert_eq!(saved.rocket_export_per_kg, 1.0);
    assert_eq!(saved.orbital_drop_spoil_penalty, 216000.0);
    let partial: OrbitalTransportCosts =
        serde_json::from_value(json!({"rocket_export_per_kg":3})).unwrap();
    assert_eq!(partial.orbital_drop_per_stack, 64.0);
    assert_eq!(partial.orbital_drop_spoil_penalty, 262_144.0);
    let mut r = runtime();
    let prices = |value| {
        serde_json::from_value::<AppMessage>(json!({
            "scope":"settings","action":{"project":1,"target":null,
                "action":{"set-value":{"field":"orbital_transport_costs","value":value}}}
        }))
    };
    let reply = r
        .dispatch(prices(json!({"rocket_export_per_kg":3,"orbital_drop_per_stack":100})).unwrap())
        .unwrap();
    assert!(reply.changed);
    assert!(reply.commands.iter().any(|c| matches!(
        c,
        metatorio_runtime::RuntimeCommand::Recompute {
            target: metatorio_runtime::analysis::AnalysisScope::Universe(_),
            ..
        }
    )));
    assert_eq!(
        r.state()
            .setting::<fields::OrbitalTransportCosts>(ProjectId(1), None)
            .unwrap()
            .orbital_drop_spoil_penalty,
        262_144.0
    );
    let saved = r.state().read_snapshot().export_document();
    let document: AppDocument =
        serde_json::from_value(serde_json::to_value(&saved).unwrap()).unwrap();
    assert_eq!(document, saved);
    let result = r.auto_plan_universe(ProjectId(1), UniverseId(3)).unwrap();
    let UniverseSolveStatus::Solved { cost, .. } = result.status else {
        panic!("{result:?}")
    };
    assert!((cost - 800.0).abs() < 1e-8);
    let document = r.state().read_snapshot().export_document();
    assert!(prices(json!({"orbital_drop_spoil_penalty":-1})).is_err());
    let invalid = AppMessage::Settings {
        project: ProjectId(1),
        target: None,
        action: SettingAction::replace::<fields::OrbitalTransportCosts>(OrbitalTransportCosts {
            orbital_drop_spoil_penalty: -1.,
            ..default
        }),
    };
    assert!(r.dispatch(invalid).is_err());
    assert_eq!(r.state().read_snapshot().export_document(), document);
    // Undo planning, then the price edit; coefficients use the normal history path.
    for _ in 0..2 {
        r.dispatch(serde_json::from_value(json!({"scope":"history","action":"undo"})).unwrap())
            .unwrap();
    }
    assert_eq!(
        r.state()
            .setting::<fields::OrbitalTransportCosts>(ProjectId(1), None)
            .unwrap(),
        &default
    );
    for bad in [-1.0, f64::NAN, f64::INFINITY] {
        for costs in [
            OrbitalTransportCosts {
                rocket_export_per_kg: bad,
                ..default
            },
            OrbitalTransportCosts {
                orbital_drop_per_stack: bad,
                ..default
            },
            OrbitalTransportCosts {
                orbital_drop_spoil_penalty: bad,
                ..default
            },
        ] {
            assert!(
                metatorio_runtime::universe::expand_located_mechanic_with_costs(
                    &store(),
                    &Default::default(),
                    &LocatedMechanic::RocketExport(cargo()),
                    &costs
                )
                .is_err()
            );
        }
    }
}

#[test]
fn positive_export_price_avoids_surplus_without_strict_space_balance() {
    let r = with_universe(|universe| {
        universe.targets[0].flow.location = Location::planet("a");
        universe.strict_sink = false;
        universe
            .mechanics
            .push(metatorio_runtime::document::UniverseMechanicEntry {
                id: MechanicId(10),
                enabled: true,
                mechanic: LocatedMechanic::RocketExport(cargo()),
            });
    });
    let result = r.solve_universe(ProjectId(1), UniverseId(3)).unwrap();
    let UniverseSolveStatus::Solved {
        cost, mechanics, ..
    } = result.status
    else {
        panic!("{result:?}")
    };
    assert_eq!(cost, 0.0);
    assert!(mechanics.iter().all(|m| m.amount == 0.0));
    assert!(!universe(&r).strict_sink());
}

#[test]
fn drop_spoil_penalty_uses_ticks_and_quality_but_exports_are_unaffected() {
    use metatorio_runtime::document::OrbitalTransportCosts;
    use metatorio_runtime::universe::expand_located_mechanic_with_costs;
    let store = PrototypeStore::load(&json!({
        "item":{"food":{"stack_size":50,"weight":50000,"spoil_ticks":3600,"spoil_result":"waste"},"waste":{"stack_size":50}},
        "quality":{"normal":{"level":0,"next":"rare"},"rare":{"level":2,"spoil_ticks_multiplier":2}}
    })).unwrap();
    for (quality, ticks) in [("normal", 3600.0), ("rare", 7200.0)] {
        let expected = 1.28 + 262_144.0 / ticks;
        let cargo = OrbitalCargoMechanic {
            location: Location::planet("a"),
            item: IdWithQuality::new("food", quality),
        };
        let down = expand_located_mechanic(
            &store,
            &Default::default(),
            &LocatedMechanic::OrbitalDrop(cargo.clone()),
        )
        .unwrap();
        assert!((down[0].1 - expected).abs() < 1e-10);
        let up = expand_located_mechanic(
            &store,
            &Default::default(),
            &LocatedMechanic::RocketExport(cargo.clone()),
        )
        .unwrap();
        assert_eq!(up[0].1, 50.0 * 262_144.0);
        let costs = OrbitalTransportCosts {
            orbital_drop_spoil_penalty: 0.0,
            ..Default::default()
        };
        let down = expand_located_mechanic_with_costs(
            &store,
            &Default::default(),
            &LocatedMechanic::OrbitalDrop(cargo),
            &costs,
        )
        .unwrap();
        assert_eq!(down[0].1, 1.28);
    }
}

#[cfg(feature = "highs")]
#[test]
fn spoil_penalty_reaches_joint_planning_and_written_mechanic_cost() {
    let mut r = runtime();
    r.install_context("cargo".into(),PrototypeStore::load(&json!({
        "item":{"ore":{"stack_size":50,"weight":2000,"spoil_ticks":3600,"spoil_result":"waste"},"waste":{"stack_size":50}},
        "planet":{"a":{},"b":{}},
        "quality":{"normal":{"level":0,"next":"rare"},"rare":{"level":2,"spoil_ticks_multiplier":2}}
    })).unwrap()).unwrap();
    let result = r.auto_plan_universe(ProjectId(1), UniverseId(3)).unwrap();
    let UniverseSolveStatus::Solved {
        cost, mechanics, ..
    } = result.status
    else {
        panic!("{result:?}")
    };
    let expected_drop = 1.28 + 262_144.0 / 7200.0;
    let expected = 100.0 * (2.0 * 262_144.0 + expected_drop);
    assert!((cost - expected).abs() <= 4.0 * f64::EPSILON * expected);
    let drop = universe(&r)
        .rows()
        .find(|e| matches!(e.content, ReadContent::OrbitalDrop(_)))
        .unwrap();
    assert!(
        (mechanics
            .iter()
            .find(|m| m.mechanic == drop.id)
            .unwrap()
            .cost
            - expected_drop)
            .abs()
            < 1e-10
    );
}
