//! Universe preservation keeps row identity and enabled flags. As in
//! universe_parity::auto_plan_commit_parity, only enabled rows satisfy a
//! plan. A disabled leg blocks regeneration of that exact direction, planet,
//! item and quality. An explicitly enabled duplicate still participates.
use super::*;
use metatorio_core::{LocatedDualVar, LocatedMechanic, Location, OrbitalCargoMechanic};
use metatorio_runtime::{MechanicId, SolveStatus, UniverseId, UniverseMechanicEntry};
use serde_json::json;

fn cargo_catalog() -> serde_json::Value {
    json!({
        "planet":{"a":{},"b":{}},
        "quality":{"normal":{"level":0,"next":"rare"},"rare":{"level":2}},
        "item":{"ore":{"stack_size":50,"weight":2000}}
    })
}

fn route(from: &str, to: &str) -> [LocatedMechanic; 2] {
    let cargo = |transport, planet| OrbitalCargoMechanic {
        platform: metatorio_core::Location::space(),
        transport,
        location: Location::planet(planet),
        item: IdWithQuality::new("ore", "rare"),
    };
    [
        LocatedMechanic::Cargo(cargo(metatorio_core::Transport::RocketExport, from)),
        LocatedMechanic::Cargo(cargo(metatorio_core::Transport::OrbitalDrop, to)),
    ]
}

fn project(from: &str, to: &str, enabled: &[LocatedMechanic]) -> AppDocument {
    let source = |flow| LocatedDualVar::new(Location::planet(from), flow);
    let ore = DualVar::item(IdWithQuality::new("ore", "rare"));
    let target = LocatedDualVar::new(Location::planet(to), ore.clone());
    let mut doc: AppDocument = serde_json::from_value(json!({
        "schema_version": {"game":"factorio","requires":["scoped-settings"]},
        "projects": [{
            "id":1, "context_id":"bench",
            "settings":{
                "all_accessible":true, "solver":"highs",
                "orbital_transport_costs":{"rocket_export_per_kg":3, "orbital_drop_per_stack":10}
            },
            "planning":{"preserve_existing_mechanics":false},
            "universes":[{
                "id":2, "strict_source":true,
                "overrides":[{"field":"preserve_existing_mechanics","value":true}],
                "targets":[{"id":3, "flow":target, "amount":5}],
                "external_inputs":[
                    {"id":4, "flow":source(ore), "penalty":0},
                    {"id":5, "flow":source(DualVar::rocket_weight()), "penalty":0}
                ]
            }]
        }]
    }))
    .unwrap();
    let disabled = route("a", "b");
    for (i, leg) in disabled.iter().chain(enabled).enumerate() {
        doc.projects[0]
            .universes_mut()
            .next()
            .unwrap()
            .mechanics
            .push(UniverseMechanicEntry {
                id: MechanicId(10 + i as u64),
                enabled: i >= disabled.len(),
                mechanic: leg.clone(),
            });
    }
    doc
}

#[test]
fn locally_preserved_routes_reuse_only_enabled_instances_in_both_planners() {
    use metatorio_runtime::{AppMessage, MechanicListAction, ScopeAction, solve::FailureReason};

    column_generation_session(|| {
        let store = PrototypeStore::load(&cargo_catalog()).unwrap();

        // Both legs disabled, either one already enabled too, both already
        // enabled, or the same ore needed on the opposite planet.
        let forward = route("a", "b");
        for (from, to, enabled) in [
            ("a", "b", &[][..]),
            ("a", "b", &forward[..1]),
            ("a", "b", &forward[1..]),
            ("a", "b", &forward[..]),
            ("b", "a", &[][..]),
        ] {
            let doc = project(from, to, enabled);
            let required = route(from, to);
            let complete = enabled.len() == required.len();
            let initial = doc.projects[0].universes().next().unwrap();
            let run = |mode: PlanMode| {
                let mut rt = Runtime::from_document(doc.clone()).unwrap();
                mode.install(&mut rt);
                rt.install_context("bench".into(), store.clone()).unwrap();
                let manual = rt.solve(ProjectId(1), UniverseId(2)).unwrap();
                match manual.status {
                    SolveStatus::Solved { .. } => assert!(complete),
                    SolveStatus::NotSolved { reason, .. } => {
                        assert!(!complete);
                        assert_eq!(reason, FailureReason::Infeasible);
                    }
                }
                let mut expected = initial.mechanics.clone();
                if from == "a" && !complete {
                    assert_infeasible_plan(&mut rt, ProjectId(1), initial.id);
                    assert_eq!(rt.state().read_snapshot().export_document(), doc);
                    // Reactivate only the missing legs. If a duplicate was
                    // already enabled it must carry the load on its original ID.
                    for row in expected
                        .iter_mut()
                        .filter(|e| !enabled.contains(&e.mechanic))
                    {
                        rt.dispatch(AppMessage::edit(
                            ProjectId(1),
                            initial.id,
                            ScopeAction::MechanicList(MechanicListAction::SetEnabled {
                                mechanic: row.id,
                                enabled: true,
                            }),
                        ))
                        .unwrap();
                        row.enabled = true;
                    }
                }
                let before = rt.state().revision();
                let result = rt
                    .auto_plan(ProjectId(1), initial.id)
                    .unwrap()
                    .into_result();
                let SolveStatus::Solved {
                    cost,
                    flows,
                    mechanics,
                } = result.status
                else {
                    panic!("failed to deliver {from} -> {to}: {:?}", result.status);
                };
                // 5 ore/s, 2 kg each at 3/kg, 50 per stack at 10/stack.
                assert!((cost - 31.).abs() < 1e-8, "{cost}");
                assert!(
                    flows
                        .iter()
                        .any(|f| f.resource.is_balance(&initial.targets[0].flow)
                            && (f.amount - 5.).abs() < 1e-8)
                );
                let saved = rt
                    .state()
                    .read_scope(ProjectId(1), AnalysisScope::Universe(UniverseId(2)))
                    .unwrap();
                for (i, existing) in expected.iter().enumerate() {
                    assert_eq!(saved.universe_entry(i).as_ref(), Some(existing));
                }
                let generated = from == "b";
                assert_eq!(saved.len(), expected.len() + if generated { 2 } else { 0 });
                assert_eq!(mechanics.len(), 2);
                for disabled in expected.iter().filter(|e| !e.enabled) {
                    assert!(!mechanics.iter().any(|m| m.mechanic == disabled.id));
                }
                for leg in &required {
                    let row = saved
                        .rows()
                        .find(|e| {
                            use metatorio_runtime::state::read::ReadContent;
                            e.enabled
                                && match (e.content, leg) {
                                    (
                                        ReadContent::Cargo(direction, actual, _),
                                        LocatedMechanic::Cargo(expected),
                                    ) => {
                                        direction == expected.transport
                                            && e.location == Some(&expected.location)
                                            && actual == &expected.item
                                    }
                                    _ => false,
                                }
                        })
                        .unwrap();
                    assert!(
                        mechanics
                            .iter()
                            .any(|m| m.mechanic == row.id && (m.amount - 5.).abs() < 1e-8)
                    );
                }

                let after = rt.state().read_snapshot().export_document();
                let revision = before + u64::from(generated);
                assert_eq!(rt.state().revision(), revision);
                rt.auto_plan(ProjectId(1), UniverseId(2)).unwrap();
                assert_eq!(rt.state().revision(), revision);
                assert_eq!(rt.state().read_snapshot().export_document(), after);
                if generated {
                    rt.undo().unwrap();
                    assert_eq!(rt.state().read_snapshot().export_document(), doc);
                    rt.redo().unwrap();
                    assert_eq!(rt.state().read_snapshot().export_document(), after);
                }
                result.report.plan.as_ref().unwrap().candidates
            };
            let full = run(PlanMode::Physical);
            let cg = run(PlanMode::Optimized);
            assert!(
                cg < full,
                "expected delayed cargo pricing: full {full}, CG {cg}"
            );
        }
    });
}

#[test]
fn replacement_ignores_drafts_and_other_qualities_are_still_possible() {
    use metatorio_runtime::solve::PlanMethod;

    column_generation_session(|| {
        let store = PrototypeStore::load(&cargo_catalog()).unwrap();
        let draft = UniverseMechanicEntry {
            id: MechanicId(12),
            enabled: true,
            mechanic: LocatedMechanic::Local(Default::default()),
        };
        for mode in [PlanMode::Physical, PlanMode::Optimized] {
            for replace in [false, true] {
                let mut doc = project("a", "b", &[]);
                let u = doc.projects[0].universes_mut().next().unwrap();
                u.mechanics.push(draft.clone());
                if replace {
                    u.overrides = Default::default();
                } else {
                    for flow in [
                        &mut u.targets[0].flow.flow,
                        &mut u.external_inputs[0].flow.flow,
                    ] {
                        *flow = DualVar::item("ore".into());
                    }
                }
                let mut rt = Runtime::from_document(doc).unwrap();
                mode.install(&mut rt);
                rt.install_context("bench".into(), store.clone()).unwrap();
                let plan = rt
                    .auto_plan(ProjectId(1), UniverseId(2))
                    .unwrap()
                    .into_result();
                let SolveStatus::Solved {
                    cost, mechanics, ..
                } = plan.status
                else {
                    panic!("{mode:?} {replace}")
                };
                assert!((cost - 31.).abs() < 1e-8);
                assert_eq!(mechanics.len(), 2);
                let summary = plan.report.plan.unwrap();
                assert_eq!(summary.candidates_used, 2);
                match (mode, summary.method) {
                    // Two sites × two qualities × two directions. Preservation
                    // blocks the two disabled routes. The blank row adds none.
                    (PlanMode::Physical, PlanMethod::Enumerated) => {
                        assert_eq!(summary.candidates, if replace { 8 } else { 6 });
                    }
                    // No production or enabled transport seeds. Every physical
                    // column in the final master came from route pricing.
                    (PlanMode::Optimized, PlanMethod::ColumnGeneration { added_columns, .. }) => {
                        assert_eq!(summary.candidates, added_columns);
                    }
                    other => panic!("unexpected planner {other:?}"),
                }
                let saved = rt
                    .state()
                    .read_scope(ProjectId(1), AnalysisScope::Universe(UniverseId(2)))
                    .unwrap();
                assert_eq!(saved.len(), if replace { 2 } else { 5 });
                if !replace {
                    assert_eq!(saved.universe_entry(2).as_ref(), Some(&draft));
                }
                assert_eq!(
                    saved.rows().filter(|e| !e.enabled).count(),
                    if replace { 0 } else { 2 }
                );
            }
        }
    })
}

#[test]
fn delayed_transport_cannot_conceal_invalid_unpriced_routes() {
    column_generation_session(|| {
        let mut catalog = cargo_catalog();
        catalog["item"]["broken"] = json!({"stack_size":0, "weight":500});
        let store = PrototypeStore::load(&catalog).unwrap();
        for mode in [PlanMode::Physical, PlanMode::Optimized] {
            for blocked in [false, true] {
                let mut doc = project("b", "a", &[]);
                if blocked {
                    let u = doc.projects[0].universes_mut().next().unwrap();
                    for planet in ["a", "b"] {
                        for quality in ["normal", "rare"] {
                            let id = MechanicId(100 + u.mechanics.len() as u64);
                            u.mechanics.push(UniverseMechanicEntry {
                                id,
                                enabled: false,
                                mechanic: LocatedMechanic::Cargo(OrbitalCargoMechanic {
                                    platform: metatorio_core::Location::space(),
                                    transport: metatorio_core::Transport::OrbitalDrop,
                                    location: Location::planet(planet),
                                    item: IdWithQuality::new("broken", quality),
                                }),
                            });
                        }
                    }
                }
                let mut rt = Runtime::from_document(doc).unwrap();
                mode.install(&mut rt);
                rt.install_context("bench".into(), store.clone()).unwrap();
                let before = rt.state().read_snapshot();
                let result = rt.auto_plan(ProjectId(1), UniverseId(2));
                if blocked {
                    assert!(
                        matches!(result.unwrap().status,SolveStatus::Solved{cost,..} if (cost-31.).abs()<1e-8)
                    );
                } else {
                    let message = result.unwrap_err().to_string();
                    assert!(
                        message.contains("broken") && message.contains("堆叠"),
                        "{message}"
                    );
                    assert!(before.is_current(rt.state()));
                }
            }
        }
    })
}
