//! Live quality floors are a projection, not an automatic edit. Use stores
//! with independent quality chains to expose lower or formerly unknown names.
use metatorio_core::PlanColumn;
use metatorio_core::Resource;
use metatorio_core::{
    BeaconConfig, DualVar, Fuel, IdWithQuality, LocalActivity, Location, ModuleConfig, ProcessKey,
    RecipeMechanic, SolarMechanic,
    process::{orbital_drop, orbital_export},
};
use metatorio_data::store::PrototypeStore;
use metatorio_factorio_catalog::preset::MechanicAction;
use metatorio_factorio_catalog::preset::SelectionEdit;
use metatorio_factorio_model::{
    ExternalInput, ExternalInputId, ExternalPrice, FactoryId, FlowTarget, MechanicId,
    ProductionEntry, ProjectId, TargetExpression, TargetExpressionId, TargetId, TargetTerm,
    TargetTermId,
};
use metatorio_factorio_project::{
    AppDocument, AppMessage, ExpressionTerm, ExternalInputAction, FactoryDocument, ProjectDocument,
    RuntimeState, ScopeAction, TargetAction, TargetExpressionAction,
};

use serde_json::json;

const P: ProjectId = ProjectId(1);
const F: FactoryId = FactoryId(2);
const U: FactoryId = FactoryId(3);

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

fn document(mut factory: FactoryDocument, mut universe: FactoryDocument) -> AppDocument {
    factory.id = F;
    universe.id = U;
    let mut p = ProjectDocument {
        scopes: vec![factory, universe],
        id: P,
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
    for (scope, want) in [None, Some(F), Some(U)].into_iter().zip(expected) {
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

fn located(flow: DualVar) -> Resource {
    Resource::new(Location::space(), flow)
}

fn transport(id: u64, key: ProcessKey, name: &str) -> ProductionEntry {
    ProductionEntry {
        id: MechanicId(id),
        enabled: false,
        mechanic: PlanColumn::placed(
            LocalActivity::process(metatorio_core::ProcessMechanic {
                process: key,
                item: Some(item(name)),
                peer: Some(Location::space()),
                ..Default::default()
            }),
            Some(Location::planet("planet")),
        ),
    }
}

#[test]
fn configured_roles_and_inactive_terms_respect_each_quality_limit() {
    let mut f = FactoryDocument::default();
    f.mechanics.push(ProductionEntry {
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
        })
        .into(),
    });
    f.targets.push(FlowTarget {
        id: TargetId(7),
        flow: DualVar::entity(item("target")).into(),
        amount: 0.,
    });
    f.target_expressions.push(TargetExpression {
        id: TargetExpressionId(8),
        constant: 0.,
        terms: vec![TargetTerm {
            id: TargetTermId(9),
            flow: DualVar::item(item("term")).into(),
            coefficient: 0.,
        }],
    });
    f.external_inputs.push(ExternalInput {
        id: ExternalInputId(10),
        flow: DualVar::item(item("source")).into(),
        penalty: 0.,
    });

    let mut u = FactoryDocument {
        discover_sites: true,
        overrides: serde_json::from_value(json!([{"field":"quality_limit","value":null}])).unwrap(),
        ..Default::default()
    };
    u.mechanics.push(transport(5, orbital_export(), "export"));
    u.mechanics.push(transport(6, orbital_drop(), "drop"));
    u.mechanics.push(ProductionEntry {
        id: MechanicId(11),
        enabled: false,
        mechanic: PlanColumn::placed(
            LocalActivity::solar(SolarMechanic {
                solar_panel: item("panel"),
                accumulator: item("storage"),
            }),
            Some(Location::space()),
        ),
    });
    u.targets.push(FlowTarget {
        id: TargetId(7),
        flow: located(DualVar::entity(item("located-target"))).into(),
        amount: 0.,
    });
    u.target_expressions.push(TargetExpression {
        id: TargetExpressionId(8),
        constant: 0.,
        terms: vec![TargetTerm {
            id: TargetTermId(9),
            flow: located(DualVar::item(item("located-term"))).into(),
            coefficient: 0.,
        }],
    });
    u.external_inputs.push(ExternalInput {
        id: ExternalInputId(10),
        flow: located(DualVar::entity(item("located-source"))).into(),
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
    use metatorio_factorio_project::state::mechanism::{self, Item};
    let mut u = FactoryDocument::default();
    u.mechanics.push(transport(5, orbital_export(), "rare"));
    u.mechanics.push(transport(6, orbital_drop(), "normal"));
    let mut rt = RuntimeState::new(document(FactoryDocument::default(), u)).unwrap();
    let store = PrototypeStore::load(&json!({
        "planet":{"planet":{}, "other":{}},
        "quality":{"normal":{"level":0,"next":"rare"},"rare":{"level":2}},
        "item":{"part":{"stack_size":50,"weight":1000}}
    }))
    .unwrap();
    let before = rt.read_snapshot();
    let rows = before.scope(P, U).unwrap();
    let export = rows.row_entity(0).unwrap();
    let w = before.world();
    let initial = rows.row(0);
    assert_eq!(initial.content.process, Some(&orbital_export()));
    assert_eq!(rows.row(1).content.process, Some(&orbital_drop()));
    assert_eq!(initial.location, Some(&Location::planet("planet")));
    assert_eq!(initial.content.item, Some(&item("rare")));
    assert_eq!(initial.content.peer, Some(&Location::space()));
    assert_eq!(rt.production(export), Some(initial.content));
    assert_eq!(
        mechanism::rows::<Item>(w)
            .filter(|(p, scope, ..)| (*p, *scope) == (P, U))
            .count(),
        2
    );

    let command = |action| AppMessage::edit(P, U, action);
    let relocate = |location| {
        command(ScopeAction::SetMechanicLocation {
            mechanic: MechanicId(5),
            location: Some(location),
        })
    };
    assert!(
        rt.dispatch_in(relocate(Location::space()), Some(&store), None)
            .is_err()
    );
    assert!(before.is_current(&rt));
    let next = Location::planet("other");
    assert!(
        rt.dispatch_in(relocate(next.clone()), Some(&store), None)
            .unwrap()
            .changed
    );
    let moved = rt.read_snapshot();
    let row = moved.scope(P, U).unwrap().row(0);
    assert_eq!(row.location, Some(&next));
    assert_eq!(row.content, initial.content);
    let change = AppMessage::edit(
        P,
        U,
        ScopeAction::Mechanic {
            mechanic: MechanicId(5),
            action: MechanicAction::Select(SelectionEdit::Item(item("normal"))),
        },
    );
    assert!(
        rt.dispatch_in(change.clone(), Some(&store), None)
            .unwrap()
            .changed
    );
    assert!(!rt.dispatch_in(change, Some(&store), None).unwrap().changed);
    let after = rt.read_snapshot();
    let edited = after.scope(P, U).unwrap().row(0);
    assert_eq!(edited.location, Some(&next));
    assert_eq!(edited.content.item, Some(&item("normal")));
    assert_eq!(edited.content.process, initial.content.process);
    assert_eq!(edited.content.peer, initial.content.peer);
    assert_eq!(
        after.scope(P, U).unwrap().row(1).editor_row(),
        rows.row(1).editor_row()
    );
    for snapshot in [&moved, &before] {
        rt.undo().unwrap();
        assert_eq!(
            rt.read_snapshot().export_document(),
            snapshot.export_document()
        );
    }
    rt.redo().unwrap();
    rt.redo().unwrap();
    assert_eq!(
        rt.read_snapshot().export_document(),
        after.export_document()
    );
    assert_eq!(rt.read_scope(P, U).unwrap().row_entity(0), Some(export));
}

#[test]
fn offline_deltas_preserve_duplicate_references_across_bulk_edits_and_history() {
    let mut u = FactoryDocument::default();
    u.mechanics.push(transport(5, orbital_export(), "rare"));
    u.mechanics.push(transport(6, orbital_drop(), "rare"));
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
    let target = AppMessage::edit(
        P,
        F,
        ScopeAction::Target(TargetAction::add(DualVar::item(item("rare")), 1.)),
    );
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
                let u = FactoryDocument {
                    discover_sites: true,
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
        FactoryDocument::default(),
    ))
    .unwrap();
    let store = only("rare");
    let rare = || DualVar::item(item("rare"));
    let expr = TargetExpressionId(10);
    let ordinary = |action| AppMessage::edit(P, F, ScopeAction::TargetExpression(action));
    let remote = |action| AppMessage::edit(P, U, action);
    let term = |n| ExpressionTerm {
        id: Some(TargetTermId(n)),
        resource: DualVar::item(IdWithQuality::new(format!("part-{n}"), "rare")).into(),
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
                resource: DualVar::heat().into(),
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
            remote(ScopeAction::ExternalInput(ExternalInputAction::SetPrices {
                prices: vec![ExternalPrice {
                    resource: located(rare()).into(),
                    penalty: 0.,
                }],
            })),
            true,
        ),
        (
            remote(ScopeAction::ExternalInput(ExternalInputAction::SetFlow {
                input: ExternalInputId(13),
                resource: located(DualVar::heat()).into(),
            })),
            false,
        ),
        (
            remote(ScopeAction::Target(TargetAction::add(located(rare()), 0.))),
            true,
        ),
        (
            remote(ScopeAction::Target(TargetAction::Remove {
                target: TargetId(14),
            })),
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
