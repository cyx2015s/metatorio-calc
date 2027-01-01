#[path = "support/route.rs"]
mod route;
use metatorio_core::PlanColumn;
use metatorio_core::Resource;
use metatorio_core::mechanic::MechanicKind;
use metatorio_core::{
    DualVar, IdWithQuality, Location, ProcessKey,
    process::{orbital_drop, orbital_export},
};
use metatorio_data::store::PrototypeStore;
use metatorio_factorio_catalog::preset::{MechanicAction, NewMechanic, SelectionEdit};
use metatorio_factorio_engine::{SolveStatus, expand_located_mechanic};
use metatorio_factorio_model::FactoryId;
use metatorio_factorio_model::ProductionEntry;
use metatorio_factorio_model::{MechanicId, ProjectId};
#[cfg(feature = "highs")]
use metatorio_factorio_project::settings::fields;
use metatorio_factorio_project::{AppMessage, document::AppDocument, state::read::ReadScope};
use metatorio_runtime::Runtime;
use serde_json::json;
#[cfg(feature = "highs")]
#[path = "support/planner.rs"]
mod planner;

fn ore() -> IdWithQuality {
    IdWithQuality::new("ore", "rare")
}
fn shipment(direction: ProcessKey) -> PlanColumn {
    route::shipment(direction, Location::planet("a"), ore())
}
fn route_template(direction: ProcessKey) -> NewMechanic {
    NewMechanic::new(MechanicKind::Process).with(MechanicAction::Select(SelectionEdit::Process(
        direction.into(),
    )))
}
fn store() -> PrototypeStore {
    PrototypeStore::load(&json!({"item":{"ore":{"stack_size":50,"weight":2000}},"planet":{"a":{},"b":{}},"quality":{"normal":{"level":0,"next":"rare"},"rare":{"level":2}}})).unwrap()
}
fn runtime() -> Runtime {
    with_universe(|_| {})
}
fn with_universe(
    configure: impl FnOnce(&mut metatorio_factorio_project::FactoryDocument),
) -> Runtime {
    let mut doc:AppDocument=serde_json::from_value(json!({"projects":[{"id":1,"settings":{"all_accessible":true,"quality_limit":"rare"},"planning":{"preserve_existing_mechanics":false},"universes":[{"id":3,"strict_source":true,"targets":[{"id":4,"flow":{"location":{"kind":"planet","name":"b"},"flow":{"Item":{"id":"ore","quality":"rare"}}},"amount":100}],"external_inputs":[{"id":5,"flow":{"location":{"kind":"planet","name":"a"},"flow":{"Item":{"id":"ore","quality":"rare"}}},"penalty":0},{"id":6,"flow":{"location":{"kind":"planet","name":"a"},"flow":"RocketWeightCapacity"},"penalty":0}]}]}]})).unwrap();
    configure(doc.projects[0].factories_mut().last().unwrap());
    let mut r = Runtime::from_document(doc).unwrap();
    r.install_context("cargo".into(), store()).unwrap();
    r.set_active_context(Some("cargo".into()));
    r
}
fn universe(r: &Runtime) -> ReadScope<'_> {
    r.state().read_scope(ProjectId(1), FactoryId(3)).unwrap()
}
#[test]
fn opposite_directions_preserve_quality_and_charge_weight_or_stacks() {
    let store = store();
    let game = Default::default();
    let up = expand_located_mechanic(&store, &game, &shipment(orbital_export())).unwrap();
    let down = expand_located_mechanic(&store, &game, &shipment(orbital_drop())).unwrap();
    let local = Resource::new(Location::planet("a"), DualVar::item(ore()));
    let space = Resource::new(Location::space(), DualVar::item(ore()));
    assert_eq!(up[0].0[&local], -1.0);
    assert_eq!(up[0].0[&space], 1.0);
    assert_eq!(
        up[0].0[&Resource::new(Location::planet("a"), DualVar::rocket_weight())],
        -2000.0
    );
    assert_eq!(up[0].1, 2.0 * 262_144.0);
    assert_eq!(down[0].0.len(), 2);
    assert_eq!(down[0].0[&space], -1.0);
    assert_eq!(down[0].0[&local], 1.0);
    assert_eq!(down[0].1, 1.28);
    for transport in [orbital_export(), orbital_drop()] {
        assert!(
            expand_located_mechanic(
                &store,
                &game,
                &route::shipment(transport, Location::space(), ore())
            )
            .is_err()
        );
    }
}

#[test]
fn fallback_weight_applies_only_to_existing_items_on_both_routes() {
    // With no quality prototypes only normal is implicit. A missing
    // weight has a default, but a missing item or planet does not.
    let mut raw = json!({"item":{"ore":{"stack_size":50}}});
    let without_sites = PrototypeStore::load(&raw).unwrap();
    raw["planet"] = json!({"a":{}});
    let store = PrototypeStore::load(&raw).unwrap();
    let site = Location::planet("a");
    let expand = |direction: &ProcessKey, item: IdWithQuality| {
        let row = route::shipment(direction.clone(), site.clone(), item);
        expand_located_mechanic(&store, &Default::default(), &row)
    };
    for direction in [orbital_export(), orbital_drop()] {
        let unplaced = route::shipment(direction.clone(), site.clone(), "ore".into());
        assert!(expand_located_mechanic(&without_sites, &Default::default(), &unplaced).is_err());
        let valid = expand(&direction, "ore".into()).unwrap();
        assert_eq!(valid.len(), 1);
        if direction == orbital_export() {
            let capacity = Resource::new(site.clone(), DualVar::rocket_weight());
            assert_eq!(
                valid[0].0[&capacity],
                -store.weight_constants().default_item_weight
            );
        }
        assert!(
            expand(&direction, "missing".into()).is_err(),
            "{direction:?}"
        );
        assert!(
            expand(&direction, ore()).is_err(),
            "rare is not in this catalog: {direction:?}"
        );
    }
}

#[test]
fn legacy_cargo_is_recoverable_but_invalid_references_cannot_supply_a_column() {
    // Exercise the actual file tags, World columns, snapshot preview and
    // solve. Keeping an old row editable must not invent a resource or site.
    for (tag, direction) in [
        ("rocket-export", orbital_export()),
        ("orbital-drop", orbital_drop()),
    ] {
        for (planet, item) in [
            ("a", IdWithQuality::from("missing")),
            ("a", IdWithQuality::new("ore", "lost-grade")),
            ("unknown", ore()),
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
            assert_eq!(row.content.process, Some(&direction));
            assert_eq!(row.content.item, Some(&item));
            assert_eq!(row.content.peer, Some(&Location::space()));

            let preview = runtime
                .factory_snapshot(ProjectId(1), FactoryId(3))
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
                runtime.solve(ProjectId(1), FactoryId(3)).is_err(),
                "{saved}"
            );
            let exported = runtime.state().read_snapshot().export_document();
            let reopened: AppDocument =
                serde_json::from_str(&serde_json::to_string(&exported).unwrap()).unwrap();
            let restored = &reopened.projects[0].scopes[0].mechanics[0].mechanic;
            assert_eq!(
                restored,
                &route::shipment(direction.clone(), Location::planet(planet), item)
            );
        }
    }
}

#[test]
fn bound_shipments_require_one_item_and_a_planet_before_publication() {
    let mut runtime = runtime();
    let before = runtime.state().checkpoint();
    let guard = runtime.edit_guard(ProjectId(1)).unwrap();
    for direction in [orbital_export(), orbital_drop()] {
        let blank = route_template(direction);
        let item = MechanicAction::Select(SelectionEdit::Item(ore()));
        let one = blank.clone().with(item.clone());
        let planet = Some(Location::planet("b"));
        for bad in [
            metatorio_factorio_project::ScopeAction::place(
                blank
                    .clone()
                    .with(MechanicAction::Select(SelectionEdit::Item(
                        IdWithQuality::new("ore", ""),
                    ))),
                planet.clone(),
            ),
            metatorio_factorio_project::ScopeAction::place(blank, planet.clone()),
            metatorio_factorio_project::ScopeAction::place(one.clone().with(item), planet.clone()),
            metatorio_factorio_project::ScopeAction::place(
                one.clone()
                    .with(MechanicAction::Select(SelectionEdit::Machine("ore".into()))),
                planet,
            ),
            metatorio_factorio_project::ScopeAction::place(one.clone(), None),
            metatorio_factorio_project::ScopeAction::place(one.clone(), Some(Location::space())),
            metatorio_factorio_project::ScopeAction::place(one, Some(Location::planet(""))),
        ] {
            let message = AppMessage::edit(ProjectId(1), FactoryId(3), bad);
            assert!(runtime.dispatch_checked(&guard, message).is_err());
            assert_eq!(runtime.state().checkpoint(), before);
        }
    }
}

#[test]
fn no_hidden_delivery_and_disabled_drop_cannot_satisfy_target() {
    let mut r = with_universe(|u| {
        u.mechanics.push(ProductionEntry {
            id: MechanicId(10),
            enabled: true,
            mechanic: shipment(orbital_export()),
        });
    });
    assert!(matches!(
        r.solve(ProjectId(1), FactoryId(3)).unwrap().status,
        SolveStatus::NotSolved { .. }
    ));
    let drop =
        route_template(orbital_drop()).with(MechanicAction::Select(SelectionEdit::Item(ore())));
    let added = r
        .dispatch(AppMessage::edit(
            ProjectId(1),
            FactoryId(3),
            metatorio_factorio_project::ScopeAction::place(drop, Some(Location::planet("b"))),
        ))
        .unwrap();
    let [drop_id] = added.created.mechanics.as_slice() else {
        panic!("{added:?}")
    };
    assert_ne!(*drop_id, MechanicId(10));
    let snapshot = r.factory_snapshot(ProjectId(1), FactoryId(3)).unwrap();
    let result = snapshot.solve().unwrap();
    let delivered = snapshot.delivery(&result).unwrap();
    let item = |location| Resource::new(location, DualVar::item(ore()));
    let source = item(Location::planet("a"));
    let transit = item(Location::space());
    let destination = item(Location::planet("b"));
    let capacity = Resource::new(Location::planet("a"), DualVar::rocket_weight());
    let port = |key| delivered.settlement.get(key).unwrap();
    assert_eq!(port(&source).exchange.purchase, 100.);
    assert_eq!(port(&destination).goal, Some(100.));
    assert_eq!(port(&capacity).exchange.purchase, 200_000.);
    assert_eq!(port(&transit).solved, Some(0.));
    let rate = |id, key: &Resource| {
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
        FactoryId(3),
        metatorio_factorio_project::ScopeAction::MechanicList(
            metatorio_factorio_project::MechanicListAction::SetEnabled {
                mechanic: *drop_id,
                enabled: false,
            },
        ),
    ))
    .unwrap();
    assert!(matches!(
        r.solve(ProjectId(1), FactoryId(3)).unwrap().status,
        SolveStatus::NotSolved { .. }
    ));
}
#[cfg(feature = "highs")]
#[test]
fn joint_planning_writes_both_directions_with_actual_delivery_cost() {
    let mut r = runtime();
    let result = r.auto_plan(ProjectId(1), FactoryId(3)).unwrap();
    let SolveStatus::Solved { cost, .. } = result.status else {
        panic!("{result:?}")
    };
    assert!((cost - 52_428_928.0).abs() < 1e-8);
    let entries = universe(&r);
    assert_eq!(entries.len(), 2);
    for (process, planet) in [(orbital_export(), "a"), (orbital_drop(), "b")] {
        let expected = route::shipment(process, Location::planet(planet), ore());
        assert!(entries.rows().any(|row| row.enabled
            && row.location == expected.location()
            && row.content == expected.components()));
    }
    assert!(r.state().history_status().workspace.undo.is_some());
}
#[test]
fn transport_commands_are_editable_clonable_and_undoable() {
    let mut r = runtime();
    let before = r.state().read_snapshot().export_document();
    use metatorio_factorio_project::{MechanicListAction, ScopeAction};
    let edit = |action| AppMessage::edit(ProjectId(1), FactoryId(3), action);
    let delivery = metatorio_factorio_project::ScopeAction::place(
        route_template(orbital_drop())
            .with(MechanicAction::Select(SelectionEdit::Item("ore".into()))),
        Some(Location::planet("b")),
    );
    let id = r.dispatch(edit(delivery)).unwrap().created.mechanics[0];
    r.dispatch(edit(ScopeAction::Mechanic {
        mechanic: id,
        action: MechanicAction::Select(SelectionEdit::Item(ore())),
    }))
    .unwrap();
    r.dispatch(edit(ScopeAction::MechanicList(MechanicListAction::Clone {
        mechanic: id,
    })))
    .unwrap();
    let cloned = universe(&r);
    assert_eq!(cloned.len(), 2);
    assert_ne!(cloned.row_entity(0).unwrap(), cloned.row_entity(1).unwrap());
    assert_eq!(cloned.row_id(0), Some(id));
    let expected = route::shipment(orbital_drop(), Location::planet("b"), ore());
    assert!(
        cloned
            .rows()
            .all(|row| row.location == expected.location() && row.content == expected.components())
    );
    for _ in 0..3 {
        r.undo().unwrap();
    }
    assert_eq!(r.state().read_snapshot().export_document(), before);
    assert!(
        serde_json::from_value::<metatorio_factorio_project::FactoryDocument>(
            json!({"mechanics":[{"mechanic":{"type":"transfer"}}]})
        )
        .is_err()
    );
}

#[test]
fn default_prices_match_50kg_and_50_item_stack_examples() {
    let store = PrototypeStore::load(&json!({
        "item":{"ore":{"stack_size":50,"weight":50000}},
        "planet":{"a":{}},
        "quality":{"normal":{"level":0,"next":"rare"},"rare":{"level":2}}
    }))
    .unwrap();
    let up =
        expand_located_mechanic(&store, &Default::default(), &shipment(orbital_export())).unwrap();
    let down =
        expand_located_mechanic(&store, &Default::default(), &shipment(orbital_drop())).unwrap();
    assert_eq!(up[0].1, 50.0 * 262_144.0);
    assert_eq!(down[0].1, 1.28);
    // Prices and both flow addresses must preserve the selected grade.
    let rare_in_orbit = Resource::new(Location::space(), DualVar::item(ore()));
    assert_eq!(up[0].0[&rare_in_orbit], 1.);
    assert_eq!(down[0].0[&rare_in_orbit], -1.);
}

#[cfg(feature = "highs")]
#[test]
fn project_price_overrides_roundtrip_and_reach_joint_planning() {
    use metatorio_factorio_model::OrbitalTransportCosts;
    use metatorio_factorio_project::SettingAction;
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
        metatorio_factorio_project::RuntimeCommand::Recompute { target: _, .. }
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
    let result = r.auto_plan(ProjectId(1), FactoryId(3)).unwrap();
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
                metatorio_factorio_engine::expand_located_mechanic_with_costs(
                    &store(),
                    &Default::default(),
                    &shipment(orbital_export()),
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
        universe.targets[0].flow.location = Some(Location::planet("a"));
        universe.strict_sink = false;
        universe.mechanics.push(ProductionEntry {
            id: MechanicId(10),
            enabled: true,
            mechanic: shipment(orbital_export()),
        });
    });
    let result = r.solve(ProjectId(1), FactoryId(3)).unwrap().into_result();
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
    use metatorio_factorio_engine::expand_located_mechanic_with_costs;
    use metatorio_factorio_model::OrbitalTransportCosts;
    let store = PrototypeStore::load(&json!({
        "planet":{"a":{}},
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
        let cargo = |direction| route::shipment(direction, Location::planet("a"), item.clone());
        let down =
            expand_located_mechanic(&store, &Default::default(), &cargo(orbital_drop())).unwrap();
        assert!((down[0].1 - expected).abs() < 1e-10);
        let up =
            expand_located_mechanic(&store, &Default::default(), &cargo(orbital_export())).unwrap();
        assert_eq!(up[0].1, 50.0 * 262_144.0);
        let costs = OrbitalTransportCosts {
            orbital_drop_spoil_penalty: 0.0,
            ..Default::default()
        };
        let down = expand_located_mechanic_with_costs(
            &store,
            &Default::default(),
            &cargo(orbital_drop()),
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
        .auto_plan(ProjectId(1), FactoryId(3))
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
        .find(|e| e.content.process == Some(&orbital_drop()))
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
    use metatorio_factorio_project::{HistoryAction, ScopeAction, SettingAction};
    let (p, u) = (ProjectId(1), FactoryId(3));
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
            doc.targets[0].flow.location = Some(b.clone());
            for price in &mut doc.external_inputs {
                price.flow.location = Some(a.clone());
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
            Err(metatorio_factorio_model::RuntimeError::Diagnostic(report))
                if report.reason==Some(metatorio_solver::FailureReason::Infeasible)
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
            .find(|m| {
                m.location == Some(&a)
                    && m.content.process == Some(&orbital_export())
                    && m.content.item == Some(&ore())
                    && m.content.peer == Some(&pier)
            })
            .unwrap()
            .id;
        let verify = |r: &Runtime| {
            let frame = r.factory_snapshot(p, u).unwrap();
            let result = frame.solve().unwrap();
            let delivery = frame.delivery(&result).unwrap();
            let goods = |at: &Location| Resource::new(at.clone(), DualVar::item(ore()));
            let ledger = &delivery.settlement;
            assert_eq!(ledger.get(&goods(&a)).unwrap().exchange.purchase, 100.);
            assert_eq!(ledger.get(&goods(&b)).unwrap().goal, Some(100.));
            assert_eq!(ledger.get(&goods(&pier)).unwrap().solved, Some(0.));
            assert_eq!(
                ledger
                    .get(&Resource::new(a.clone(), DualVar::rocket_weight()))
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
                    action: MechanicAction::SetPeer(site),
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
