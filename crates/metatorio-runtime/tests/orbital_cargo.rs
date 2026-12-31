use metatorio_core::{
    DualVar, IdWithQuality, LocatedDualVar, LocatedMechanic, Location, Transport,
};
use metatorio_data::store::PrototypeStore;
#[cfg(feature = "highs")]
use metatorio_runtime::settings::fields;
use metatorio_runtime::{
    AppMessage, MechanicAction, MechanicId, NewMechanic, ProjectId, Runtime, SelectionEdit,
    SolveStatus, UniverseId,
    analysis::AnalysisScope,
    document::AppDocument,
    state::read::{ReadContent, ReadScope},
    universe::expand_located_mechanic,
};
use serde_json::json;
#[cfg(feature = "highs")]
#[path = "support/planner.rs"]
mod planner;

fn ore() -> IdWithQuality {
    IdWithQuality::new("ore", "rare")
}
fn shipment(direction: Transport) -> LocatedMechanic {
    LocatedMechanic::Cargo(direction.at(&Location::planet("a"), ore()))
}
fn store() -> PrototypeStore {
    PrototypeStore::load(&json!({"item":{"ore":{"stack_size":50,"weight":2000}},"planet":{"a":{},"b":{}},"quality":{"normal":{"level":0,"next":"rare"},"rare":{"level":2}}})).unwrap()
}
fn runtime() -> Runtime {
    with_universe(|_| {})
}
fn with_universe(configure: impl FnOnce(&mut metatorio_runtime::UniverseDocument)) -> Runtime {
    let mut doc:AppDocument=serde_json::from_value(json!({"projects":[{"id":1,"settings":{"all_accessible":true,"quality_limit":"rare"},"planning":{"preserve_existing_mechanics":false},"universes":[{"id":3,"strict_source":true,"targets":[{"id":4,"flow":{"location":{"kind":"planet","name":"b"},"flow":{"Item":{"id":"ore","quality":"rare"}}},"amount":100}],"external_inputs":[{"id":5,"flow":{"location":{"kind":"planet","name":"a"},"flow":{"Item":{"id":"ore","quality":"rare"}}},"penalty":0},{"id":6,"flow":{"location":{"kind":"planet","name":"a"},"flow":"RocketWeightCapacity"},"penalty":0}]}]}]})).unwrap();
    configure(doc.projects[0].universes_mut().next().unwrap());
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
    let up = expand_located_mechanic(&store, &game, &shipment(Transport::RocketExport)).unwrap();
    let down = expand_located_mechanic(&store, &game, &shipment(Transport::OrbitalDrop)).unwrap();
    let local = LocatedDualVar::new(Location::planet("a"), DualVar::item(ore()));
    let space = LocatedDualVar::new(Location::space(), DualVar::item(ore()));
    assert_eq!(up[0].0[&local], -1.0);
    assert_eq!(up[0].0[&space], 1.0);
    assert_eq!(
        up[0].0[&LocatedDualVar::new(Location::planet("a"), DualVar::rocket_weight())],
        -2000.0
    );
    assert_eq!(up[0].1, 2.0 * 262_144.0);
    assert_eq!(down[0].0.len(), 2);
    assert_eq!(down[0].0[&space], -1.0);
    assert_eq!(down[0].0[&local], 1.0);
    assert_eq!(down[0].1, 1.28);
    for transport in [Transport::RocketExport, Transport::OrbitalDrop] {
        assert!(
            expand_located_mechanic(
                &store,
                &game,
                &LocatedMechanic::Cargo(transport.at(&Location::space(), ore()))
            )
            .is_err()
        );
    }
}

#[test]
fn fallback_weight_applies_only_to_existing_items_on_both_routes() {
    // Synthetic sites do not need a planet prototype. A known item can
    // inherit its weight, but a deleted mod item cannot be shipped as 100 g.
    let store = PrototypeStore::load(&json!({
        "item":{"ore":{"stack_size":50}},
        "quality":{"normal":{"level":0}}
    }))
    .unwrap();
    let site = Location::planet("a");
    let expand = |direction: Transport, item: IdWithQuality| {
        let row = LocatedMechanic::Cargo(direction.at(&site, item));
        expand_located_mechanic(&store, &Default::default(), &row)
    };
    for direction in [Transport::RocketExport, Transport::OrbitalDrop] {
        let valid = expand(direction, "ore".into()).unwrap();
        assert_eq!(valid.len(), 1);
        if direction == Transport::RocketExport {
            let capacity = LocatedDualVar::new(site.clone(), DualVar::rocket_weight());
            assert_eq!(
                valid[0].0[&capacity],
                -store.weight_constants().default_item_weight
            );
        }
        assert!(
            expand(direction, "missing".into()).is_err(),
            "{direction:?}"
        );
        assert!(
            expand(direction, ore()).is_err(),
            "rare is not in this catalog: {direction:?}"
        );
    }
}

#[test]
fn legacy_cargo_is_recoverable_but_invalid_references_cannot_supply_a_column() {
    // Exercise the actual file tags, World columns, snapshot preview and
    // solve. Keeping an old row editable must not invent a resource or site.
    for (tag, direction) in [
        ("rocket-export", Transport::RocketExport),
        ("orbital-drop", Transport::OrbitalDrop),
    ] {
        for (planet, item) in [
            ("a", IdWithQuality::from("missing")),
            ("a", IdWithQuality::new("ore", "lost-grade")),
            ("", ore()),
        ] {
            let saved = json!({
                "type": tag,
                "location": {"kind":"planet", "name":planet},
                "item": item,
            });
            let doc: AppDocument = serde_json::from_value(json!({"projects":[{
                "id":1, "universes":[{"id":3, "mechanics":[{"id":7, "mechanic":saved}]}]
            }]}))
            .unwrap();
            let mut runtime = Runtime::from_document(doc).unwrap();
            runtime.install_context("cargo".into(), store()).unwrap();
            runtime.set_active_context(Some("cargo".into()));
            let row = universe(&runtime).row(0);
            assert_eq!(row.id, MechanicId(7));
            assert!(row.enabled);
            assert_eq!(row.location, Some(&Location::planet(planet)));
            assert!(matches!(row.content, ReadContent::Cargo(t, selected,_)
                if t == direction && selected == &item));

            let preview = runtime
                .universe_snapshot_inputs(ProjectId(1), UniverseId(3))
                .unwrap()
                .preview();
            let [entry] = preview.mechanics.as_slice() else {
                panic!("{preview:?}")
            };
            assert_eq!(entry.id, row.id);
            assert!(
                entry.expansion.error.is_some() && entry.expansion.flows.is_none(),
                "{saved}: {entry:?}"
            );
            assert!(
                runtime.solve(ProjectId(1), UniverseId(3)).is_err(),
                "{saved}"
            );
            let exported = runtime.state().read_snapshot().export_document();
            let restored = &exported.projects[0].universes().next().unwrap().mechanics[0].mechanic;
            assert_eq!(serde_json::to_value(restored).unwrap(), saved);
        }
    }
}

#[test]
fn bound_shipments_require_one_item_and_a_planet_before_publication() {
    let mut runtime = runtime();
    let before = runtime.state().checkpoint();
    let guard = runtime.edit_guard(ProjectId(1)).unwrap();
    for direction in [Transport::RocketExport, Transport::OrbitalDrop] {
        let blank = NewMechanic::new(direction);
        let item = MechanicAction::Select(SelectionEdit::Item(ore()));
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
            one.clone().at(Some(Location::space())),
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
                mechanic: shipment(Transport::RocketExport),
            });
    });
    assert!(matches!(
        r.solve(ProjectId(1), UniverseId(3)).unwrap().status,
        SolveStatus::NotSolved { .. }
    ));
    let drop = NewMechanic::new(Transport::OrbitalDrop)
        .with(MechanicAction::Select(SelectionEdit::Item(ore())));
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
    let snapshot = r
        .universe_snapshot_inputs(ProjectId(1), UniverseId(3))
        .unwrap();
    let result = snapshot.solve().unwrap();
    let delivered = snapshot.delivery(&result).unwrap();
    let item = |location| LocatedDualVar::new(location, DualVar::item(ore()));
    let source = item(Location::planet("a"));
    let transit = item(Location::space());
    let destination = item(Location::planet("b"));
    let capacity = LocatedDualVar::new(Location::planet("a"), DualVar::rocket_weight());
    let port = |key| delivered.settlement.get(key).unwrap();
    assert_eq!(port(&source).exchange.purchase, 100.);
    assert_eq!(port(&destination).goal, Some(100.));
    assert_eq!(port(&capacity).exchange.purchase, 200_000.);
    assert_eq!(port(&transit).solved, Some(0.));
    let rate = |id, key: &LocatedDualVar| {
        delivered
            .activities
            .iter()
            .find(|a| a.row.mechanic == id)
            .unwrap()
            .ports
            .iter()
            .find(|(f, _)| *f == key)
            .unwrap()
            .1
    };
    assert_eq!(rate(MechanicId(10), &source), -100.);
    assert_eq!(rate(MechanicId(10), &capacity), -200_000.);
    assert_eq!(rate(MechanicId(10), &transit), 100.);
    assert_eq!(rate(*drop_id, &transit), -100.);
    assert_eq!(rate(*drop_id, &destination), 100.);
    let result = result.into_result();
    let SolveStatus::Solved {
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
        r.solve(ProjectId(1), UniverseId(3)).unwrap().status,
        SolveStatus::NotSolved { .. }
    ));
}
#[cfg(feature = "highs")]
#[test]
fn joint_planning_writes_both_directions_with_actual_delivery_cost() {
    let mut r = runtime();
    let result = r.auto_plan(ProjectId(1), UniverseId(3)).unwrap();
    let SolveStatus::Solved { cost, .. } = result.status else {
        panic!("{result:?}")
    };
    assert!((cost - 52_428_928.0).abs() < 1e-8);
    let entries = universe(&r);
    assert_eq!(entries.len(), 2);
    assert!(entries.rows().any(
        |e| matches!(e.content, ReadContent::Cargo(Transport::RocketExport, c,_)
        if e.location == Some(&Location::planet("a")) && c.quality == "rare")
    ));
    assert!(entries.rows().any(
        |e| matches!(e.content, ReadContent::Cargo(Transport::OrbitalDrop, c,_)
        if e.location == Some(&Location::planet("b")) && c.quality == "rare")
    ));
    assert!(r.state().history_status().workspace.undo.is_some());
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
        r.dispatch(
            serde_json::from_value(
                json!({"scope":"history","action":{"project":null,"action":"undo"}}),
            )
            .unwrap(),
        )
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
        &shipment(Transport::RocketExport),
    )
    .unwrap();
    let down = expand_located_mechanic(
        &store,
        &Default::default(),
        &shipment(Transport::OrbitalDrop),
    )
    .unwrap();
    assert_eq!(up[0].1, 50.0 * 262_144.0);
    assert_eq!(down[0].1, 1.28);
    // A catalog without quality prototypes must retain the declared grade.
    let rare_in_orbit = LocatedDualVar::new(Location::space(), DualVar::item(ore()));
    assert_eq!(up[0].0[&rare_in_orbit], 1.);
    assert_eq!(down[0].0[&rare_in_orbit], -1.);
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
    let result = r.auto_plan(ProjectId(1), UniverseId(3)).unwrap();
    let SolveStatus::Solved { cost, .. } = result.status else {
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
        r.dispatch(
            serde_json::from_value(
                json!({"scope":"history","action":{"project":null,"action":"undo"}}),
            )
            .unwrap(),
        )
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
                    &shipment(Transport::RocketExport),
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
                mechanic: shipment(Transport::RocketExport),
            });
    });
    let result = r.solve(ProjectId(1), UniverseId(3)).unwrap().into_result();
    let SolveStatus::Solved {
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
fn inventory_and_drop_share_effective_lifetime_but_exports_are_unaffected() {
    use metatorio_core::{Context, GameState, LocalActivity, SpoilMechanic, expand::expand};
    use metatorio_runtime::document::OrbitalTransportCosts;
    use metatorio_runtime::universe::expand_located_mechanic_with_costs;
    let store = PrototypeStore::load(&json!({
        "item":{"food":{"stack_size":50,"weight":50000,"spoil_ticks":3600,"spoil_result":"waste"},
        "fixed":{"stack_size":50,"weight":50000,"spoil_ticks":3600,"spoil_result":"waste",
            "quality_affects_spoil_ticks":false},
        "short":{"stack_size":50,"weight":50000,"spoil_ticks":60,"spoil_result":"waste"},
        "brief":{"stack_size":50,"weight":50000,"spoil_ticks":3,"spoil_result":"waste"},
        "waste":{"stack_size":50}},
        "quality":{"normal":{"level":0,"next":"uncommon"},"uncommon":{"level":1,"next":"rare"},
            "rare":{"level":2,"spoil_ticks_multiplier":2,"next":"epic"},
            "epic":{"level":3,"spoil_ticks_multiplier":0.25}}
    }))
    .unwrap();
    let game = GameState {
        qualities: store.quality_order().to_vec(),
        max_quality: store.quality_order().len() - 1,
        ..Default::default()
    };
    let ctx = Context::new(&store, &game);
    for (name, quality, ticks) in [
        ("food", "normal", 3600.0),
        ("food", "rare", 7200.0),
        ("fixed", "normal", 3600.0),
        ("fixed", "rare", 3600.0),
        ("short", "uncommon", 77.0),
        ("brief", "epic", 1.0),
    ] {
        let item = IdWithQuality::new(name, quality);
        let activity = LocalActivity::spoil(SpoilMechanic { item: item.clone() });
        let flow = &expand([((), &activity)], &ctx).variables[0].flow;
        assert_eq!(flow[&DualVar::item(item.clone())], -60. / ticks);
        assert_eq!(
            flow[&DualVar::item(IdWithQuality::new("waste", quality))],
            60. / ticks
        );
        let expected = 1.28 + 262_144.0 / ticks;
        let cargo = |direction: Transport| {
            LocatedMechanic::Cargo(direction.at(&Location::planet("a"), item.clone()))
        };
        let down =
            expand_located_mechanic(&store, &Default::default(), &cargo(Transport::OrbitalDrop))
                .unwrap();
        assert!((down[0].1 - expected).abs() < 1e-10);
        let up =
            expand_located_mechanic(&store, &Default::default(), &cargo(Transport::RocketExport))
                .unwrap();
        assert_eq!(up[0].1, 50.0 * 262_144.0);
        let costs = OrbitalTransportCosts {
            orbital_drop_spoil_penalty: 0.0,
            ..Default::default()
        };
        let down = expand_located_mechanic_with_costs(
            &store,
            &Default::default(),
            &cargo(Transport::OrbitalDrop),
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
    let result = r
        .auto_plan(ProjectId(1), UniverseId(3))
        .unwrap()
        .into_result();
    let SolveStatus::Solved {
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
        .find(|e| matches!(e.content, ReadContent::Cargo(Transport::OrbitalDrop, _, _)))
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

#[cfg(feature = "highs")]
#[test]
fn separate_warehouses_only_connect_through_chosen_station_and_survive_replay() {
    use metatorio_core::OrbitalLink;
    use metatorio_runtime::{HistoryAction, ScopeAction, SettingAction};
    let (p, u) = (ProjectId(1), UniverseId(3));
    let a = Location::planet("a").named("outpost");
    let b = Location::planet("a").named("factory");
    let pier = Location::orbit("a").named("hub");
    let isolated = Location::orbit("a").named("other");
    let link = |ground: &Location, platform: &Location| OrbitalLink {
        ground: ground.clone(),
        platform: platform.clone(),
    };
    let set = |links| AppMessage::Settings {
        project: p,
        target: Some(u.into()),
        action: SettingAction::replace::<fields::OrbitalLinks>(Some(links)),
    };
    for mode in [planner::PlanMode::Physical, planner::PlanMode::Optimized] {
        let mut r = with_universe(|doc| {
            doc.targets[0].flow.location = b.clone();
            for price in &mut doc.external_inputs {
                price.flow.location = a.clone();
            }
        });
        mode.install(&mut r);
        // No invisible inventory sharing, including through the anonymous network.
        assert!(matches!(
            r.solve(p, u).unwrap().status,
            SolveStatus::NotSolved { .. }
        ));
        r.dispatch(set(vec![link(&a, &isolated), link(&b, &pier)]))
            .unwrap();
        assert!(matches!(
            r.auto_plan(p,u),
            Err(metatorio_runtime::RuntimeError::Diagnostic(report))
                if report.reason==Some(metatorio_runtime::solve::FailureReason::Infeasible)
        ));
        assert!(universe(&r).is_empty());
        // The unused route stands first. Pruning or excluding at just the
        // ground endpoint would lose the useful route to a different pier.
        r.dispatch(set(vec![
            link(&a, &isolated),
            link(&b, &pier),
            link(&a, &pier),
        ]))
        .unwrap();
        let result = r.auto_plan(p, u).unwrap();
        let SolveStatus::Solved { cost, .. } = result.status else {
            panic!("{mode:?}: {result:?}")
        };
        assert!((cost - 52_428_928.).abs() < 1e-8);
        let shipment = universe(&r)
            .rows()
            .find_map(|m| match m.content {
                ReadContent::Cargo(Transport::RocketExport, item, station)
                    if *item == ore() && station == &pier =>
                {
                    Some(m.id)
                }
                _ => None,
            })
            .unwrap();
        let verify = |r: &Runtime| {
            let frame = r.universe_snapshot_inputs(p, u).unwrap();
            let result = frame.solve().unwrap();
            let delivery = frame.delivery(&result).unwrap();
            let goods = |at: &Location| LocatedDualVar::new(at.clone(), DualVar::item(ore()));
            let ledger = &delivery.settlement;
            assert_eq!(ledger.get(&goods(&a)).unwrap().exchange.purchase, 100.);
            assert_eq!(ledger.get(&goods(&b)).unwrap().goal, Some(100.));
            assert_eq!(ledger.get(&goods(&pier)).unwrap().solved, Some(0.));
            assert_eq!(
                ledger
                    .get(&LocatedDualVar::new(a.clone(), DualVar::rocket_weight()))
                    .unwrap()
                    .exchange
                    .purchase,
                200_000.
            );
        };
        verify(&r);
        let select = |site| {
            AppMessage::edit(
                p,
                u,
                ScopeAction::Mechanic {
                    mechanic: shipment,
                    action: MechanicAction::SetPlatform(site),
                },
            )
        };
        assert!(r.dispatch(select(Location::orbit("b"))).is_err());
        r.dispatch(select(isolated.clone())).unwrap();
        assert!(matches!(
            r.solve(p, u).unwrap().status,
            SolveStatus::NotSolved { .. }
        ));
        r.dispatch(AppMessage::History {
            project: Some(p),
            action: HistoryAction::Undo,
        })
        .unwrap();
        verify(&r);
        let file = serde_json::to_vec(&r.document_for_save(p).unwrap()).unwrap();
        let mut loaded = Runtime::from_document(serde_json::from_slice(&file).unwrap()).unwrap();
        loaded.install_context("cargo".into(), store()).unwrap();
        loaded.set_active_context(Some("cargo".into()));
        verify(&loaded);
    }
}
