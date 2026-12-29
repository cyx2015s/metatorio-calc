//! Live quality floors are a projection, not an automatic edit. Use stores
//! with independent quality chains to expose lower or formerly unknown names.
use metatorio_core::{
    BeaconConfig, DualVar, Fuel, IdWithQuality, LocalActivity, LocatedDualVar, LocatedMechanic,
    Location, ModuleConfig, OrbitalCargoMechanic, RecipeMechanic, SolarMechanic,
};
use metatorio_data::store::PrototypeStore;
use metatorio_runtime::SelectionEdit;
use metatorio_runtime::{analysis::AnalysisScope as Scope, *};
use serde_json::json;

const P: ProjectId = ProjectId(1);
const F: FactoryId = FactoryId(2);
const U: UniverseId = UniverseId(2);
const FACTORY: Scope = Scope::Factory(F);
const UNIVERSE: Scope = Scope::Universe(U);

fn item(name: &str) -> IdWithQuality {
    IdWithQuality::new("part", name)
}

fn only(name: &str) -> PrototypeStore {
    PrototypeStore::load(&json!({"quality":{
        "normal":{"level":0,"next":name},
        (name):{"level":5}
    }}))
    .unwrap()
}

fn document(mut factory: FactoryDocument, mut universe: UniverseDocument) -> AppDocument {
    factory.id = F;
    universe.id = U;
    let mut p = ProjectDocument {
        id: P,
        factories: vec![factory],
        universes: vec![universe],
        ..Default::default()
    };
    p.settings.all_accessible = false;
    p.settings.quality_limit = Some("normal".into());
    AppDocument {
        projects: vec![p],
        ..Default::default()
    }
}

fn check(state: &RuntimeState, store: &PrototypeStore, expected: [Option<&str>; 3]) {
    let frame = state.read_snapshot();

    // Import rebuilds all counts, independent of the incremental path.
    let restored = RuntimeState::new(frame.export_document()).unwrap();
    for (scope, want) in [None, Some(FACTORY), Some(UNIVERSE)]
        .into_iter()
        .zip(expected)
    {
        let live = state.resolved_inputs(P, scope, store).unwrap();
        assert_eq!(live, frame.resolved_inputs(P, scope, store).unwrap());
        assert_eq!(
            live.settings.quality_limit.as_deref(),
            want,
            "{scope:?} {:?}",
            store.quality_order()
        );
        assert_eq!(
            live,
            restored.resolved_inputs(P, scope, store).unwrap(),
            "{scope:?}"
        );
    }
}

fn located(flow: DualVar) -> LocatedDualVar {
    LocatedDualVar::new(Location::Space, flow)
}

fn transport(id: u64, export: bool, name: &str) -> UniverseMechanicEntry {
    let cargo = OrbitalCargoMechanic {
        transport: if export {
            Transport::RocketExport
        } else {
            Transport::OrbitalDrop
        },
        item: item(name),
        location: Location::planet("planet"),
    };
    UniverseMechanicEntry {
        id: MechanicId(id),
        enabled: false,
        mechanic: LocatedMechanic::Cargo(cargo),
    }
}

#[test]
fn configured_roles_and_inactive_terms_respect_each_quality_limit() {
    let mut f = FactoryDocument::default();
    f.mechanics.push(MechanicEntry {
        id: MechanicId(5),
        enabled: false,
        mechanic: LocalActivity::recipe(RecipeMechanic {
            machine: item("machine"),
            recipe: item("recipe"),
            fuel: Some(Fuel::Item { item: item("fuel") }),
            module_config: ModuleConfig {
                modules: vec![item("module")],
                beacons: vec![BeaconConfig {
                    beacon: item("tower"),
                    modules: vec![(item("tower-module"), 0)],
                    count: 0,
                    share: 1.,
                }],
            },
        }),
    });
    f.targets.push(FlowTarget {
        id: TargetId(7),
        flow: DualVar::Entity(item("target")),
        amount: 0.,
    });
    f.target_expressions.push(TargetExpression {
        id: TargetExpressionId(8),
        constant: 0.,
        terms: vec![TargetTerm {
            id: TargetTermId(9),
            flow: DualVar::Item(item("term")),
            coefficient: 0.,
        }],
    });
    f.external_inputs.push(ExternalInput {
        id: ExternalInputId(10),
        flow: DualVar::Item(item("source")),
        penalty: 0.,
    });

    let mut u = UniverseDocument {
        overrides: serde_json::from_value(json!([{"field":"quality_limit","value":null}])).unwrap(),
        ..Default::default()
    };
    u.mechanics.push(transport(5, true, "export"));
    u.mechanics.push(transport(6, false, "drop"));
    u.mechanics.push(UniverseMechanicEntry {
        id: MechanicId(11),
        enabled: false,
        mechanic: LocatedMechanic::Local(metatorio_core::LocalLocatedMechanic {
            location: Location::Space,
            mechanic: LocalActivity::solar(SolarMechanic {
                solar_panel: item("panel"),
                accumulator: item("storage"),
            }),
        }),
    });
    u.targets.push(LocatedTarget {
        id: TargetId(7),
        flow: located(DualVar::Entity(item("located-target"))),
        amount: 0.,
    });
    u.target_expressions.push(TargetExpression {
        id: TargetExpressionId(8),
        constant: 0.,
        terms: vec![TargetTerm {
            id: TargetTermId(9),
            flow: located(DualVar::Item(item("located-term"))),
            coefficient: 0.,
        }],
    });
    u.external_inputs.push(LocatedExternalInput {
        id: ExternalInputId(10),
        flow: located(DualVar::Entity(item("located-source"))),
        penalty: 0.,
    });

    let doc = document(f, u);
    let state = RuntimeState::new(doc.clone()).unwrap();
    for id in [
        "machine",
        "recipe",
        "fuel",
        "module",
        "tower",
        "tower-module",
        "target",
        "source",
    ] {
        check(&state, &only(id), [Some(id), Some(id), None]);
    }
    for id in [
        "export",
        "drop",
        "panel",
        "storage",
        "located-target",
        "located-source",
    ] {
        check(
            &state,
            &only(id),
            [Some("normal"), Some("normal"), Some(id)],
        );
    }
    for id in ["term", "located-term", "unmentioned"] {
        check(&state, &only(id), [Some("normal"), Some("normal"), None]);
    }
    assert_eq!(state.read_snapshot().export_document(), doc);
    assert_eq!(state.revision(), 0);
}

#[test]
fn orbital_items_and_locations_are_independent_world_components() {
    use metatorio_runtime::state::mechanism::{self, Item, Transport};
    let mut u = UniverseDocument::default();
    u.mechanics.push(transport(5, true, "rare"));
    u.mechanics.push(transport(6, false, "normal"));
    let mut state = RuntimeState::new(document(FactoryDocument::default(), u)).unwrap();
    let before = state.read_snapshot();
    let rows = before.scope(P, UNIVERSE).unwrap();
    let export = rows.row_entity(0).unwrap();
    let drop = rows.row_entity(1).unwrap();
    let w = before.world();
    assert_eq!(w.get::<Transport>(export), Some(&Transport::RocketExport));
    assert_eq!(w.get::<Transport>(drop), Some(&Transport::OrbitalDrop));
    assert_eq!(w.get::<Location>(export), Some(&Location::planet("planet")));
    assert_eq!(w.get::<Item>(export).unwrap().value(), &item("rare"));
    assert!(state.production(export).is_none());
    assert_eq!(
        mechanism::rows::<Item>(w)
            .filter(|(p, scope, ..)| (*p, *scope) == (P, UNIVERSE))
            .count(),
        2
    );

    let command = |action| AppMessage::Universe {
        project: P,
        universe: U,
        action,
    };
    let relocate = |location| {
        command(UniverseAction::SetMechanicLocation {
            mechanic: MechanicId(5),
            location,
        })
    };
    assert!(state.dispatch(relocate(Location::Space)).is_err());
    assert!(before.is_current(&state));
    let next = Location::planet("other");
    assert!(state.dispatch(relocate(next.clone())).unwrap().changed);
    let moved = state.read_snapshot();
    assert_eq!(moved.world().get::<Location>(export), Some(&next));
    assert!(std::ptr::eq(
        w.get::<Item>(export).unwrap(),
        moved.world().get::<Item>(export).unwrap()
    ));
    let change = AppMessage::edit(
        P,
        U,
        ScopeAction::Mechanic {
            mechanic: MechanicId(5),
            action: MechanicAction::Select(SelectionEdit::Item(item("normal"))),
        },
    );
    assert!(state.dispatch(change.clone()).unwrap().changed);
    assert!(!state.dispatch(change).unwrap().changed);
    assert!(std::ptr::eq(
        moved.world().get::<Location>(export).unwrap(),
        state.world().get::<Location>(export).unwrap()
    ));
    assert!(std::ptr::eq(
        w.get::<Transport>(export).unwrap(),
        state.world().get::<Transport>(export).unwrap()
    ));
    assert_eq!(
        state.world().get::<Item>(export).unwrap().value(),
        &item("normal")
    );
    let after = state.read_snapshot();
    for snapshot in [&moved, &before] {
        state.undo().unwrap();
        assert_eq!(
            state.read_snapshot().export_document(),
            snapshot.export_document()
        );
    }
    state.redo().unwrap();
    state.redo().unwrap();
    assert_eq!(
        state.read_snapshot().export_document(),
        after.export_document()
    );
    assert_eq!(
        state.read_scope(P, UNIVERSE).unwrap().row_entity(0),
        Some(export)
    );
}

#[test]
fn offline_deltas_preserve_duplicate_references_across_bulk_edits_and_history() {
    let mut u = UniverseDocument::default();
    u.mechanics.push(transport(5, true, "rare"));
    u.mechanics.push(transport(6, false, "rare"));
    let mut state = RuntimeState::new(document(FactoryDocument::default(), u)).unwrap();
    let store = only("rare");
    let assert_state = |state: &RuntimeState, needed: bool| {
        check(
            state,
            &store,
            [Some(if needed { "rare" } else { "normal" }); 3],
        );
    };
    let edit = |mechanic| {
        AppMessage::edit(
            P,
            U,
            ScopeAction::Mechanic {
                mechanic: MechanicId(mechanic),
                action: MechanicAction::Select(SelectionEdit::Item(item("normal"))),
            },
        )
    };
    let target = AppMessage::Factory {
        project: P,
        factory: F,
        action: FactoryAction::Table(TableAction::Target(TargetAction::add(
            DualVar::Item(item("rare")),
            1.,
        ))),
    };
    assert_state(&state, true);
    for (action, needed) in [(edit(5), true), (edit(6), false), (target, true)] {
        assert!(state.dispatch(action).unwrap().changed);
        assert_state(&state, needed);
    }
    for needed in [false, true, true] {
        state.undo().unwrap();
        assert_state(&state, needed);
    }
    for needed in [true, false, true] {
        state.redo().unwrap();
        assert_state(&state, needed);
    }
    let mut other = state.clone();
    other.undo().unwrap();
    assert_state(&other, false);
    assert_state(&state, true);
}

#[test]
fn each_planning_field_follows_its_own_owner_including_explicit_null() {
    let store = only("rare");
    for field in [
        json!({"field":"major_quality","value":"rare"}),
        json!({"field":"machine_preferences","value":[item("rare")]}),
        json!({"field":"enumerate_modules","value":[item("rare")]}),
        json!({"field":"enumerate_beacons","value":[{"module_config":{
            "beacons":[{"modules":[[item("rare"),0]],"beacon":item("normal"),"count":1,"share":1.}]
        }}]}),
    ] {
        for own in [true, false] {
            for all in [true, false] {
                let mut layer = vec![field.clone(), json!({"field":"all_accessible","value":all})];
                if own {
                    layer.push(json!({"field":"quality_limit","value":null}));
                }
                let u = UniverseDocument {
                    overrides: serde_json::from_value(json!(layer)).unwrap(),
                    ..Default::default()
                };
                let mut d = document(FactoryDocument::default(), u);
                d.projects[0].settings.all_accessible = !all;
                let s = RuntimeState::new(d).unwrap();
                let shared = Some(if !all && !own { "rare" } else { "normal" });
                let local = if !all {
                    Some("rare")
                } else if own {
                    None
                } else {
                    shared
                };
                check(&s, &store, [shared, shared, local]);
            }
        }
    }
}

#[test]
fn scoped_flow_edits_match_the_full_quality_scan_through_history() {
    let mut state = RuntimeState::new(document(
        FactoryDocument::default(),
        UniverseDocument::default(),
    ))
    .unwrap();
    let store = only("rare");
    let rare = || DualVar::Item(item("rare"));
    let expr = TargetExpressionId(10);
    let ordinary = |action| AppMessage::Factory {
        project: P,
        factory: F,
        action: FactoryAction::Table(TableAction::TargetExpression(action)),
    };
    let remote = |action| AppMessage::Universe {
        project: P,
        universe: U,
        action,
    };
    let term = |n| ExpressionTerm {
        id: Some(TargetTermId(n)),
        flow: DualVar::Item(IdWithQuality::new(format!("part-{n}"), "rare")),
        coefficient: 0.,
    };
    let steps = [
        (
            ordinary(TargetExpressionAction::Add {
                id: Some(expr),
                constant: 1.,
                terms: vec![term(11), term(12)],
            }),
            false,
        ),
        (
            ordinary(TargetExpressionAction::SetTermCoefficient {
                expression: expr,
                term: TargetTermId(11),
                coefficient: 1.,
            }),
            true,
        ),
        (
            ordinary(TargetExpressionAction::SetTermCoefficient {
                expression: expr,
                term: TargetTermId(12),
                coefficient: -1e-20,
            }),
            true,
        ),
        (
            ordinary(TargetExpressionAction::SetTermFlow {
                expression: expr,
                term: TargetTermId(11),
                flow: DualVar::Heat,
            }),
            true,
        ),
        (
            ordinary(TargetExpressionAction::SetTermCoefficient {
                expression: expr,
                term: TargetTermId(12),
                coefficient: -0.,
            }),
            false,
        ),
        (
            ordinary(TargetExpressionAction::Remove { expression: expr }),
            false,
        ),
        (
            remote(UniverseAction::Table(TableAction::ExternalInput(
                ExternalInputAction::SetPrices {
                    prices: vec![ExternalPrice {
                        flow: located(rare()),
                        penalty: 0.,
                    }],
                },
            ))),
            true,
        ),
        (
            remote(UniverseAction::Table(TableAction::ExternalInput(
                ExternalInputAction::SetFlow {
                    input: ExternalInputId(13),
                    flow: located(DualVar::Heat),
                },
            ))),
            false,
        ),
        (
            remote(UniverseAction::Table(TableAction::Target(
                TargetAction::add(located(rare()), 0.),
            ))),
            true,
        ),
        (
            remote(UniverseAction::Table(TableAction::Target(
                TargetAction::Remove {
                    target: TargetId(14),
                },
            ))),
            false,
        ),
    ];
    let verify =
        |s: &RuntimeState, high| check(s, &store, [Some(if high { "rare" } else { "normal" }); 3]);
    for (action, high) in &steps {
        assert!(state.dispatch(action.clone()).unwrap().changed);
        verify(&state, *high);
    }
    for i in (0..steps.len()).rev() {
        state.undo().unwrap();
        verify(&state, i > 0 && steps[i - 1].1);
    }
    for (_, high) in steps {
        state.redo().unwrap();
        verify(&state, high);
    }
}
