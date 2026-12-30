//! Replay each delta against its captured editor snapshot and check wire roles independently.
use metatorio_runtime::{state::read::ReadSnapshot, *};
use serde_json::{Value, json};

fn state(n: u64) -> RuntimeState {
    let rows: Vec<_> = (0..n)
        .map(|i| {
            json!({
                "id": 10+i, "enabled": true,
                "mechanic": {"type":"recipe","machine":{"id":"electric-furnace","quality":"normal"},
                             "recipe":{"id":"iron-plate","quality":"normal"}}
            })
        })
        .collect();
    RuntimeState::new(
        serde_json::from_value(json!({
            "projects":[{"id":1,"context_id":"game",
                "factories":[{"id":2,"mechanics":rows}],
                "universes":[{"id":3,"mechanics":[
                    {"id":4,"enabled":true,"mechanic":{"type":"local","location":{"kind":"space"},
                                                      "mechanic":{"type":"boiler"}}}
                ]}]
            }]
        }))
        .unwrap(),
    )
    .unwrap()
}

fn factory(action: MechanicListAction) -> AppMessage {
    AppMessage::edit(
        ProjectId(1),
        FactoryId(2),
        ScopeAction::MechanicList(action),
    )
}

fn enabled(id: u64, enabled: bool) -> AppMessage {
    factory(MechanicListAction::SetEnabled {
        mechanic: MechanicId(id),
        enabled,
    })
}

fn rename(name: &str) -> AppMessage {
    AppMessage::Project {
        project: ProjectId(1),
        action: ProjectAction::SetName { name: name.into() },
    }
}

#[test]
fn background_file_and_ipc_readers_publish_exactly_their_captured_world() {
    let mut r = Runtime::new();
    r.replace_workspace(state(3)).unwrap();
    let project = ProjectId(1);
    let initial = r.state().revision();
    let file = r.state().read_snapshot();
    let save = r.document_for_save(project).unwrap();
    let full_before = r.sync_task(None);
    let before = serde_json::to_value(r.sync_document(None)).unwrap();
    r.dispatch(enabled(11, false)).unwrap();
    r.install_context(
        "game".into(),
        metatorio_data::store::PrototypeStore::load(&json!({})).unwrap(),
    )
    .unwrap();
    let patch = r.sync_task(Some(initial));
    let changed = serde_json::to_value(r.sync_document(Some(initial))).unwrap();
    assert_eq!(changed["update"]["kind"], "row");
    assert_eq!(changed["update"]["scope"], json!({"factory":2}));
    assert!(
        !changed["context_generations"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    r.undo().unwrap();
    r.dispatch(rename("another branch")).unwrap();
    r.replace_workspace(r.state().clone()).unwrap();
    drop(r);
    std::thread::spawn(move || {
        assert_eq!(serde_json::to_value(full_before()).unwrap(), before);
        assert_eq!(serde_json::to_value(patch()).unwrap(), changed);
        assert_eq!(file.document_for_save(project).unwrap(), save);
    })
    .join()
    .unwrap();
}

#[test]
fn context_stamps_are_scoped_captured_before_solve_and_never_saved() {
    let mut runtime = Runtime::from_document(
        serde_json::from_value(json!({
            "projects": [
                {"id":1,"context_id":"a","factories":[{"id":2}],"universes":[{"id":3}]},
                {"id":4},{"id":5,"context_id":"b"}
            ]
        }))
        .unwrap(),
    )
    .unwrap();
    let store = || metatorio_data::store::PrototypeStore::load(&json!({})).unwrap();
    let base = runtime.state().revision();
    let saved = serde_json::to_value(runtime.state().read_snapshot().export_document()).unwrap();
    let stamps = |runtime: &Runtime| {
        let sync = runtime.sync_document(Some(base));
        assert_eq!(sync.revision, base);
        assert!(matches!(sync.update, DocumentUpdate::Current { .. }));
        sync.context_generations
            .into_iter()
            .collect::<std::collections::HashMap<_, _>>()
    };
    assert!(stamps(&runtime).is_empty());
    runtime.install_context("a".into(), store()).unwrap();
    runtime.set_active_context(Some("a".into()));
    let first = stamps(&runtime);
    assert_eq!(first.len(), 2);
    let pinned = first[&ProjectId(1)];
    let factory = runtime
        .solve_snapshot_inputs(ProjectId(1), FactoryId(2))
        .unwrap();
    let universe = runtime
        .universe_snapshot_inputs(ProjectId(1), UniverseId(3))
        .unwrap();
    runtime.install_context("b".into(), store()).unwrap();
    assert_eq!(stamps(&runtime)[&ProjectId(4)], first[&ProjectId(4)]);
    runtime.set_active_context(Some("b".into()));
    runtime.set_active_context(Some("a".into()));
    let switched = stamps(&runtime);
    assert_eq!(switched[&ProjectId(1)], pinned);
    assert_ne!(switched[&ProjectId(4)], first[&ProjectId(4)]);
    runtime.install_context("a".into(), store()).unwrap();
    let replaced = stamps(&runtime);
    assert_ne!(replaced[&ProjectId(1)], pinned);
    assert_ne!(replaced[&ProjectId(4)], switched[&ProjectId(4)]);
    assert_eq!(replaced[&ProjectId(5)], switched[&ProjectId(5)]);
    // Finishing an old job after a reinstall must never give it the new stamp.
    let ordinary = solve_snapshot(&factory).unwrap();
    let located = universe.solve().unwrap();
    for report in [&ordinary.report, &located.report] {
        assert_eq!(report.context_generation, Some(pinned));
        assert_eq!(
            serde_json::to_value(report).unwrap()["context_generation"],
            pinned
        );
    }
    runtime.remove_context("a");
    assert_eq!(stamps(&runtime).len(), 1);
    assert_eq!(
        serde_json::to_value(runtime.state().read_snapshot().export_document()).unwrap(),
        saved
    );
}

fn stamp(stamps: &state::SolveGenerations, scope: impl Into<analysis::AnalysisScope>) -> u64 {
    let scope = scope.into();
    stamps
        .iter()
        .find_map(|&(project, s, v)| (project == ProjectId(1) && s == scope).then_some(v))
        .expect("missing scope")
}

fn verify(state: &RuntimeState, old: &ReadSnapshot, kind: &str) -> Value {
    let sync = state.sync_document(Some(old.revision()));
    assert_eq!(sync.revision, state.revision());
    assert_eq!(sync.history, state.history_status());
    let stamps = &sync.solve_generations;
    let expected = state.project_rows().flat_map(|p| {
        p.factories()
            .map(move |(id, scope)| {
                (
                    p.id(),
                    analysis::AnalysisScope::Factory(id),
                    scope.solve_version(),
                )
            })
            .chain(p.universes().map(move |(id, scope)| {
                (
                    p.id(),
                    analysis::AnalysisScope::Universe(id),
                    scope.solve_version(),
                )
            }))
    });
    assert!(expected.eq(stamps.iter().copied()));
    let update = serde_json::to_value(&sync.update).unwrap();
    assert_eq!(update["kind"], kind);
    let mut actual = serde_json::to_value(old.editor_document()).unwrap();
    if kind != "full" {
        assert_eq!(update["base"], old.revision());
    }
    match kind {
        "full" => {
            assert!(update.get("tracked").is_none());
            actual = update["document"].clone();
        }
        "current" => assert_eq!(sync.revision, old.revision()),
        "revision-only" => {
            assert!(sync.revision > old.revision());
            assert_eq!(
                update,
                json!({"kind":"revision-only","base":old.revision()})
            );
        }
        "factory-table" | "universe-table" => {
            let project = &mut actual["projects"][0];
            assert_eq!(update["project"], project["id"]);
            let (group, owner) = if kind == "factory-table" {
                ("factories", "factory")
            } else {
                ("universes", "universe")
            };
            let scope = &mut project[group][0];
            assert_eq!(update[owner], scope["id"]);
            let table = update["table"].as_object().unwrap();
            assert_eq!(table.len(), 1);
            let (key, rows) = table.iter().next().unwrap();
            assert!(matches!(
                key.as_str(),
                "targets" | "target_expressions" | "external_inputs"
            ));
            assert!(rows.is_array());
            scope[key.as_str()] = rows.clone();
        }
        "scalar" => {
            let project = &mut actual["projects"][0];
            assert_eq!(update["project"], project["id"]);
            let target: analysis::AnalysisScope =
                serde_json::from_value(update["scope"].clone()).unwrap();
            assert!(stamp(stamps, target) > old.revision());
            let (table, owner) = match target {
                analysis::AnalysisScope::Factory(f) => ("factories", f.0),
                analysis::AnalysisScope::Universe(u) => ("universes", u.0),
            };
            let scope = &mut project[table][0];
            assert_eq!(scope["id"], owner);
            let cell = &update["cell"];
            let (list, field) = match cell["kind"].as_str().unwrap() {
                "amount" => ("targets", "amount"),
                "penalty" => ("external_inputs", "penalty"),
                "constant" => ("target_expressions", "constant"),
                "coefficient" => ("target_expressions", "coefficient"),
                _ => panic!("unknown scalar: {cell}"),
            };
            let mut row = &mut scope[list][cell["index"].as_u64().unwrap() as usize];
            assert_eq!(row["id"], cell["id"]);
            if field == "coefficient" {
                row = &mut row["terms"][cell["term_index"].as_u64().unwrap() as usize];
                assert_eq!(row["id"], cell["term"]);
            }
            row[field] = update["value"].clone();
        }
        "row" => {
            let project = &mut actual["projects"][0];
            assert_eq!(update["project"], project["id"]);
            let (group, id) = if let Some(id) = update["scope"].get("factory") {
                ("factories", id)
            } else {
                ("universes", &update["scope"]["universe"])
            };
            let container = &mut project[group][0];
            assert_eq!(&container["id"], id);
            let row = &mut container["mechanics"][update["index"].as_u64().unwrap() as usize];
            assert_eq!(row["id"], update["entry"]["id"]);
            *row = update["entry"].clone();
        }
        _ => panic!("unknown update: {kind}"),
    }
    let cold = state.sync_document(None);
    let wire: Value = serde_json::to_value(cold).unwrap();
    assert_eq!(actual, wire["update"]["document"]);
    // An opt-in cross-language check replays exactly these Rust cases through
    // the desktop client's merge function. No Node dependency for cargo test.
    if std::env::var("METATORIO_TRACE_SYNC").as_deref() == Ok("1") {
        println!(
            "METATORIO_SYNC {}",
            json!({
                "previous": old.editor_document(),
                "base": old.revision(),
                "sync": sync,
                "expected": actual,
            })
        );
    }
    assert_eq!(
        actual,
        serde_json::to_value(state.read_snapshot().editor_document()).unwrap()
    );
    update
}

fn verify_row(
    state: &RuntimeState,
    old: &ReadSnapshot,
    scope: impl Into<analysis::AnalysisScope>,
) -> Value {
    let update = verify(state, old, "row");
    let scope: analysis::AnalysisScope = scope.into();
    assert_eq!(update["scope"], json!(scope));
    update["entry"].clone()
}

#[test]
fn editor_roles_and_addresses_are_independent_of_file_variants() {
    use analysis::AnalysisScope::{Factory, Universe};

    // Both kinds of owners deliberately share their numeric address, row ID
    // and index. Neither a row key nor the presence of a machine picks a scope.
    let gear = json!({"id":"gear","quality":"rare"});
    let machine = json!({"id":"assembler","quality":"normal"});
    let modules = json!({"modules":[{"id":"speed-module","quality":"normal"}],"beacons":[]});
    let recipe = json!({"type":"recipe","machine":machine,"recipe":gear,
                        "module_config":modules,"fuel":null});
    let planet = json!({"kind":"planet","name":"nauvis"});
    let local_file = json!({"type":"local","location":{"kind":"space"},"mechanic":recipe});
    let mut state = RuntimeState::new(serde_json::from_value(json!({
        "projects":[{"id":1,
            "factories":[{"id":2,"mechanics":[{"id":10,"enabled":true,"mechanic":recipe}]}],
            "universes":[{"id":2,"mechanics":[
                {"id":10,"enabled":true,"mechanic":local_file},
                {"id":11,"enabled":true,"mechanic":{"type":"rocket-export","item":gear,"location":planet}},
                {"id":12,"enabled":true,"mechanic":{"type":"orbital-drop","item":gear,"location":planet}}
            ]}]
        }]
    })).unwrap()).unwrap();

    // The file retains the local wrapper and module_config. IPC flattens
    // location, names the modules role, and keeps fuel:null only where legal.
    let saved = json!(state.read_snapshot().export_document());
    let saved = &saved["projects"][0];
    assert_eq!(saved["factories"][0]["mechanics"][0]["mechanic"], recipe);
    assert_eq!(
        saved["universes"][0]["mechanics"][0]["mechanic"],
        local_file
    );
    let ordinary = json!({"id":10,"enabled":true,"mechanic":{
        "type":"recipe","machine":machine,"recipe":gear,"modules":modules,"fuel":null
    }});
    let mut placed = ordinary.clone();
    placed["location"] = json!({"kind":"space"});
    let rocket = json!({"id":11,"enabled":true,"location":planet,
                        "mechanic":{"type":"rocket-export","item":gear}});
    let drop = json!({"id":12,"enabled":true,"location":planet,
                      "mechanic":{"type":"orbital-drop","item":gear}});
    let full = json!(state.sync_document(None).update);
    let published = &full["document"]["projects"][0];
    assert_eq!(published["factories"][0]["mechanics"], json!([ordinary]));
    assert_eq!(
        published["universes"][0]["mechanics"],
        json!([placed, rocket, drop])
    );

    let universe = Universe(UniverseId(2));
    for (scope, mut expected) in [
        (Factory(FactoryId(2)), ordinary),
        (universe, placed),
        (universe, rocket),
        (universe, drop),
    ] {
        let before = state.read_snapshot();
        let mechanic = MechanicId(expected["id"].as_u64().unwrap());
        state
            .dispatch(AppMessage::edit(
                ProjectId(1),
                scope,
                ScopeAction::MechanicList(MechanicListAction::SetEnabled {
                    mechanic,
                    enabled: false,
                }),
            ))
            .unwrap();
        expected["enabled"] = json!(false);
        assert_eq!(verify_row(&state, &before, scope), expected);
    }
}

fn scalar_state() -> RuntimeState {
    // The first occurrence keeps its ID. Later siblings receive fresh ones.
    let scope = |id, located: bool| {
        let flow = |name: &str| {
            if located {
                json!({"location":{"kind":"space"},"flow":name})
            } else {
                json!(name)
            }
        };
        json!({
            "id":id,
            "targets":[{"id":7,"flow":flow("Heat")},{"id":8,"flow":flow("Electricity")},{"id":8,"flow":flow("Heat"),"amount":7}],
            "external_inputs":[{"id":5,"flow":flow("Heat"),"penalty":1},{"id":6,"flow":flow("Electricity"),"penalty":3}],
            "target_expressions":[{"id":11},{"id":12,"terms":[
                {"id":13,"flow":flow("Heat")},{"id":14,"flow":flow("Electricity")},{"id":14,"flow":flow("HeatSupply")}
            ]},{"id":12,"constant":12}]
        })
    };
    RuntimeState::new(
        serde_json::from_value(json!({"projects":[{
            "id":1,"factories":[scope(2,false)],"universes":[scope(3,true)]
        }]}))
        .unwrap(),
    )
    .unwrap()
}

#[test]
fn scalar_cells_match_full_publication_for_both_scopes_and_history() {
    let project = ProjectId(1);
    let here = |action| AppMessage::Factory {
        project,
        factory: FactoryId(2),
        action,
    };
    let there = |action| AppMessage::Universe {
        project,
        universe: UniverseId(3),
        action,
    };
    let target = TargetId(8);
    let input = ExternalInputId(6);
    let expression = TargetExpressionId(12);
    let term = TargetTermId(14);
    let mut s = scalar_state();
    for message in [
        here(FactoryAction::Table(TableAction::Target(
            TargetAction::SetAmount {
                target,
                amount: 2.5,
            },
        ))),
        there(UniverseAction::Table(TableAction::Target(
            TargetAction::SetAmount {
                target,
                amount: 2.5,
            },
        ))),
        here(FactoryAction::Table(TableAction::ExternalInput(
            ExternalInputAction::SetPenalty {
                input,
                penalty: 0.0,
            },
        ))),
        there(UniverseAction::Table(TableAction::ExternalInput(
            ExternalInputAction::SetPenalty {
                input,
                penalty: 0.0,
            },
        ))),
        here(FactoryAction::Table(TableAction::TargetExpression(
            TargetExpressionAction::SetConstant {
                expression,
                constant: 0.0,
            },
        ))),
        there(UniverseAction::Table(TableAction::TargetExpression(
            TargetExpressionAction::SetConstant {
                expression,
                constant: 0.0,
            },
        ))),
        here(FactoryAction::Table(TableAction::TargetExpression(
            TargetExpressionAction::SetTermCoefficient {
                expression,
                term,
                coefficient: -2.0,
            },
        ))),
        there(UniverseAction::Table(TableAction::TargetExpression(
            TargetExpressionAction::SetTermCoefficient {
                expression,
                term,
                coefficient: -2.0,
            },
        ))),
    ] {
        let before = s.read_snapshot();
        assert!(s.dispatch(message.clone()).unwrap().changed);
        verify(&s, &before, "scalar");
        let changed = s.read_snapshot();
        assert!(!s.dispatch(message).unwrap().changed);
        verify(&s, &changed, "current");
        s.undo().unwrap();
        verify(&s, &changed, "scalar");
        let undone = s.read_snapshot();
        s.redo().unwrap();
        verify(&s, &undone, "scalar");
        verify(&s, &before, "full");
    }
}

#[test]
fn pinned_scalar_combines_only_the_same_address_across_missed_commits() {
    let price = |penalty| AppMessage::Universe {
        project: ProjectId(1),
        universe: UniverseId(3),
        action: UniverseAction::Table(TableAction::ExternalInput(
            ExternalInputAction::SetPenalty {
                input: ExternalInputId(6),
                penalty,
            },
        )),
    };
    let mut r = Runtime::new();
    r.replace_workspace(scalar_state()).unwrap();
    let base = r.state().read_snapshot();
    r.dispatch(price(9.0)).unwrap();
    let pinned = r.sync_task(Some(base.revision()));
    let note = r.state().read_snapshot();
    let project = note.project(ProjectId(1)).unwrap().entity();
    let receipt = r
        .edit_components(&note, "标注", |edit| edit.set(project, Note(1)))
        .unwrap();
    assert!(receipt.changed && receipt.commands.is_empty());
    r.dispatch(price(3.0)).unwrap();
    verify(r.state(), &base, "scalar"); // A → B → A still invalidates earlier results
    assert_eq!(
        serde_json::to_value(pinned()).unwrap()["update"]["value"],
        9.0
    );
    let latest = r.state().read_snapshot();
    for _ in 0..3 {
        r.undo().unwrap();
    }
    verify(r.state(), &latest, "scalar");
    let fresh = r.state().read_snapshot();
    r.dispatch(price(11.0)).unwrap();
    verify(r.state(), &latest, "full"); // dropped branch
    r.dispatch(AppMessage::Universe {
        project: ProjectId(1),
        universe: UniverseId(3),
        action: UniverseAction::Table(TableAction::Target(TargetAction::SetAmount {
            target: TargetId(8),
            amount: 3.0,
        })),
    })
    .unwrap();
    verify(r.state(), &fresh, "full");
    let fresh = r.state().read_snapshot();
    r.dispatch(AppMessage::Universe {
        project: ProjectId(1),
        universe: UniverseId(3),
        action: UniverseAction::Table(TableAction::ExternalInput(ExternalInputAction::Reorder {
            input: ExternalInputId(6),
            position: 0,
        })),
    })
    .unwrap();
    verify(r.state(), &fresh, "universe-table");
    let pinned = r.sync_task(Some(fresh.revision()));
    r.dispatch(price(4.0)).unwrap();
    verify(r.state(), &fresh, "universe-table");
    let pinned = pinned();
    assert!(stamp(&pinned.solve_generations, UniverseId(3)) <= fresh.revision());
    let reordered = serde_json::to_value(pinned.update).unwrap();
    assert_eq!(reordered["table"]["external_inputs"][0]["penalty"], 11.0);
    let repriced = r.sync_document(Some(fresh.revision()));
    assert!(stamp(&repriced.solve_generations, UniverseId(3)) > fresh.revision());
}

#[test]
fn structural_flow_edits_replay_only_their_table_in_both_namespaces() {
    use metatorio_core::{DualVar, IdWithQuality, LocatedDualVar, Location};
    fn exercise<F: Clone>(
        scope: metatorio_runtime::analysis::AnalysisScope,
        at: impl Fn(TableAction<F>) -> AppMessage,
        item: F,
        power: F,
    ) {
        let mut s = scalar_state();
        let kind = match scope {
            metatorio_runtime::analysis::AnalysisScope::Factory(_) => "factory-table",
            metatorio_runtime::analysis::AnalysisScope::Universe(_) => "universe-table",
        };
        let rows = s.read_scope(ProjectId(1), scope).unwrap();
        let repaired = rows.target_id(2).unwrap();
        assert_eq!(rows.target_id(1), Some(TargetId(8)));
        assert_ne!(repaired, TargetId(8));
        assert_ne!(rows.expression_id(2).unwrap(), TargetExpressionId(12));
        assert_ne!(rows.term_id(1, 2).unwrap(), TargetTermId(14));
        for edit in [
            TableAction::Target(TargetAction::AddMany {
                targets: [1.0, 2.0]
                    .map(|amount| NewTarget {
                        flow: item.clone(),
                        amount,
                    })
                    .into(),
            }),
            // After removal the repaired sibling still has its own key.
            TableAction::Target(TargetAction::Remove {
                target: TargetId(8),
            }),
            TableAction::Target(TargetAction::SetFlow {
                target: repaired,
                flow: item.clone(),
            }),
            TableAction::TargetExpression(TargetExpressionAction::SetTermFlow {
                expression: TargetExpressionId(12),
                term: TargetTermId(14),
                flow: item.clone(),
            }),
            TableAction::TargetExpression(TargetExpressionAction::RemoveTerm {
                expression: TargetExpressionId(12),
                term: TargetTermId(14),
            }),
            TableAction::ExternalInput(ExternalInputAction::SetPrices {
                prices: vec![
                    ExternalPrice {
                        flow: power,
                        penalty: 0.5,
                    },
                    ExternalPrice {
                        flow: item,
                        penalty: 2.0,
                    },
                ],
            }),
        ] {
            let before = s.read_snapshot();
            assert!(s.dispatch(at(edit)).unwrap().changed);
            verify(&s, &before, kind);
            let stamps = s.sync_document(Some(before.revision())).solve_generations;
            assert_eq!(stamps.len(), 2);
            for (p, key, version) in stamps {
                assert_eq!(p, ProjectId(1));
                assert_eq!(version > before.revision(), key == scope);
            }
            let after = s.read_snapshot();
            s.undo().unwrap();
            verify(&s, &after, kind);
            let undone = s.read_snapshot();
            s.redo().unwrap();
            verify(&s, &undone, kind);
            verify(&s, &before, "full"); // obsolete publication of this checkpoint
        }
    }
    let project = ProjectId(1);
    let ore = DualVar::Item(IdWithQuality::new("ore", "normal"));
    exercise(
        FactoryId(2).into(),
        |action| AppMessage::Factory {
            project,
            factory: FactoryId(2),
            action: FactoryAction::Table(action),
        },
        ore.clone(),
        DualVar::Electricity,
    );
    exercise(
        UniverseId(3).into(),
        |action| AppMessage::Universe {
            project,
            universe: UniverseId(3),
            action: UniverseAction::Table(action),
        },
        LocatedDualVar::new(Location::Planet("nauvis".into()), ore),
        LocatedDualVar::new(Location::Space, DualVar::Electricity),
    );
}

#[test]
fn missed_table_edits_coalesce_only_within_one_scope_and_list() {
    use metatorio_core::{DualVar, LocatedDualVar, Location};
    let here = |action| AppMessage::Factory {
        project: ProjectId(1),
        factory: FactoryId(2),
        action: FactoryAction::Table(action),
    };
    let mut s = scalar_state();
    let aba = s.read_snapshot();
    for flow in [DualVar::Heat, DualVar::Electricity] {
        s.dispatch(here(TableAction::Target(TargetAction::SetFlow {
            target: TargetId(8),
            flow,
        })))
        .unwrap();
    }
    verify(&s, &aba, "factory-table");
    assert_eq!(s.read_snapshot().export_document(), aba.export_document());
    let sync = s.sync_document(Some(aba.revision()));
    assert!(stamp(&sync.solve_generations, FactoryId(2)) > aba.revision());
    let start = s.read_snapshot();
    // A scalar on a removed row must not transfer to the sibling taking its
    // position. The later scalar explicitly names the repaired ID.
    let repaired = start
        .scope(ProjectId(1), FactoryId(2).into())
        .unwrap()
        .target_id(2)
        .unwrap();
    assert_ne!(repaired, TargetId(8));
    for action in [
        TargetAction::SetAmount {
            target: TargetId(8),
            amount: 4.0,
        },
        TargetAction::Remove {
            target: TargetId(8),
        },
        TargetAction::SetAmount {
            target: repaired,
            amount: 9.0,
        },
        TargetAction::add(DualVar::Heat, 2.0),
    ] {
        assert!(
            s.dispatch(here(TableAction::Target(action)))
                .unwrap()
                .changed
        );
    }
    verify(&s, &start, "factory-table");
    let end = s.read_snapshot();
    let rows = end.scope(ProjectId(1), FactoryId(2).into()).unwrap();
    assert_eq!(rows.target_id(1), Some(repaired));
    assert_eq!(rows.target(1).2, 9.);
    for _ in 0..4 {
        s.undo().unwrap();
    }
    verify(&s, &end, "factory-table");
    let branch = s.read_snapshot();
    s.dispatch(here(TableAction::Target(TargetAction::add(
        DualVar::Heat,
        5.0,
    ))))
    .unwrap();
    verify(&s, &end, "full"); // abandoned redo
    s.dispatch(here(TableAction::ExternalInput(
        ExternalInputAction::Remove {
            input: ExternalInputId(5),
        },
    )))
    .unwrap();
    verify(&s, &branch, "full"); // same scope, different lists
    let both = s.read_snapshot();
    s.dispatch(here(TableAction::Target(TargetAction::Remove {
        target: TargetId(7),
    })))
    .unwrap();
    s.dispatch(AppMessage::Universe {
        project: ProjectId(1),
        universe: UniverseId(3),
        action: UniverseAction::Table(TableAction::Target(TargetAction::add(
            LocatedDualVar::new(Location::Space, DualVar::Heat),
            2.0,
        ))),
    })
    .unwrap();
    verify(&s, &both, "full"); // same list, different scopes
}

#[test]
fn raising_the_shared_quality_ceiling_cannot_be_reported_as_a_table_only_edit() {
    use metatorio_core::{DualVar, IdWithQuality};
    let mut runtime = Runtime::from_document(
        serde_json::from_value(json!({
            "projects":[{"id":1, "context_id":"game", "settings":{"quality_limit":"normal"},
                "factories":[{"id":2}], "universes":[{"id":3}]}]
        }))
        .unwrap(),
    )
    .unwrap();
    runtime
        .install_context(
            "game".into(),
            metatorio_data::store::PrototypeStore::load(&json!({
                "quality":{"normal":{"level":0,"next":"rare"},"rare":{"level":1}}, "item":{"ore":{}}
            }))
            .unwrap(),
        )
        .unwrap();
    let before = runtime.state().read_snapshot();
    runtime
        .dispatch(AppMessage::Factory {
            project: ProjectId(1),
            factory: FactoryId(2),
            action: FactoryAction::Table(TableAction::Target(TargetAction::add(
                DualVar::Item(IdWithQuality::new("ore", "rare")),
                1.0,
            ))),
        })
        .unwrap();
    verify(runtime.state(), &before, "full");
    let sync = runtime.sync_document(Some(before.revision()));
    assert!(stamp(&sync.solve_generations, UniverseId(3)) > before.revision());
    assert_eq!(
        serde_json::to_value(sync.update).unwrap()["document"]["projects"][0]["settings"]["quality_limit"],
        "rare"
    );
}

#[test]
fn either_scope_and_history_navigation_match_fresh_snapshots() {
    let mut s = state(3);
    let start = s.read_snapshot();
    verify(&s, &start, "current");
    s.dispatch(enabled(12, false)).unwrap();
    verify_row(&s, &start, FactoryId(2));
    let edited = s.read_snapshot();
    s.dispatch(enabled(12, false)).unwrap();
    verify(&s, &edited, "current");
    s.undo().unwrap();
    verify_row(&s, &edited, FactoryId(2));
    let undone = s.read_snapshot();
    s.redo().unwrap();
    verify_row(&s, &undone, FactoryId(2));
    // Revisiting a history slot retires the revision that used to occupy it.
    verify(&s, &start, "full");
    let redone = s.read_snapshot();
    s.dispatch(AppMessage::edit(
        ProjectId(1),
        UniverseId(3),
        ScopeAction::MechanicList(MechanicListAction::SetEnabled {
            mechanic: MechanicId(4),
            enabled: false,
        }),
    ))
    .unwrap();
    verify_row(&s, &redone, UniverseId(3));
    let old_branch = s.read_snapshot();
    s.undo().unwrap();
    verify_row(&s, &old_branch, UniverseId(3));
    s.dispatch(enabled(10, false)).unwrap();
    verify(&s, &old_branch, "full");
    assert!(!s.history_status().can_redo);
}

#[test]
fn filling_empty_module_slots_is_one_edit_and_can_be_replayed() {
    use metatorio_core::IdWithQuality;
    let mut s = state(3);
    let original = s.read_snapshot();
    let slot = |slot| {
        AppMessage::edit(
            ProjectId(1),
            FactoryId(2),
            ScopeAction::Mechanic {
                mechanic: MechanicId(11),
                action: MechanicAction::Module(ModuleAction::SetModuleSlot {
                    slot,
                    module: Some(IdWithQuality::new("speed-module", "normal")),
                }),
            },
        )
    };
    for invalid in [usize::MAX, 2 * usize::from(u16::MAX)] {
        assert!(s.dispatch(slot(invalid)).is_err());
        verify(&s, &original, "current");
    }
    let receipt = s.dispatch(slot(1)).unwrap();
    assert!(receipt.changed && receipt.history.can_undo);
    assert!(
        receipt
            .commands
            .iter()
            .any(|c| matches!(c, RuntimeCommand::Recompute { .. }))
    );
    let target = analysis::AnalysisScope::Factory(FactoryId(2));
    let current = s.read_scope(ProjectId(1), target).unwrap();
    let previous = original.scope(ProjectId(1), target).unwrap();
    assert_eq!(current.row_id(1), Some(MechanicId(11)));
    assert_eq!(current.row_entity(1), previous.row_entity(1));
    assert!(
        previous
            .row(1)
            .local()
            .unwrap()
            .modules
            .unwrap()
            .modules
            .is_empty()
    );
    assert_eq!(
        current.row(1).local().unwrap().modules.unwrap().modules,
        vec![IdWithQuality::new("speed-module", "normal"); 2]
    );
    verify_row(&s, &original, FactoryId(2));
    let edited = s.read_snapshot();
    assert!(!s.dispatch(slot(0)).unwrap().changed);
    verify(&s, &edited, "current");
    s.undo().unwrap();
    assert_eq!(
        s.read_snapshot().export_document(),
        original.export_document()
    );
    verify_row(&s, &edited, FactoryId(2));
    s.redo().unwrap();
    assert_eq!(
        s.read_snapshot().export_document(),
        edited.export_document()
    );
}

#[test]
fn structural_changes_and_simultaneous_edits_cannot_be_lost() {
    let seed = state(3);
    let start = seed.read_snapshot();
    for message in [
        rename("settings"),
        factory(MechanicListAction::Reorder {
            mechanic: MechanicId(12),
            position: 0,
        }),
        factory(MechanicListAction::Clone {
            mechanic: MechanicId(10),
        }),
        enabled(10, false),
        AppMessage::edit(
            ProjectId(1),
            UniverseId(3),
            ScopeAction::MechanicList(MechanicListAction::SetEnabled {
                mechanic: MechanicId(4),
                enabled: false,
            }),
        ),
    ] {
        let mut s = seed.clone();
        s.dispatch(enabled(11, false)).unwrap();
        s.dispatch(message).unwrap();
        verify(&s, &start, "full");
    }
    let mut s = seed.clone();
    s.import_projects(start.export_document()).unwrap();
    assert_eq!(s.revision(), start.revision() + 1);
    verify(&s, &start, "full");
    let imported = s.read_snapshot();
    s.undo().unwrap();
    verify(&s, &imported, "full");
    for i in 0..140 {
        s.dispatch(rename(&format!("v{i}"))).unwrap();
    }
    verify(&s, &start, "full");
}

#[test]
fn immutable_views_share_the_commit_and_survive_history_eviction() {
    use metatorio_runtime::{analysis::AnalysisScope, state::Enabled};
    let mut s = state(1);
    let p = ProjectId(1);
    let f = AnalysisScope::Factory(FactoryId(2));
    let row = s
        .child_entity(s.scope_entity(p, f).unwrap(), MechanicId(10))
        .unwrap();
    let first = s.read_snapshot();
    let original = first.world().get::<Enabled>(row).unwrap();
    let shares = |field: &Enabled, state: &RuntimeState| {
        std::ptr::eq(field, state.world().get::<Enabled>(row).unwrap())
    };
    assert!(shares(original, &s));
    s.dispatch(enabled(10, false)).unwrap();
    let second = s.read_snapshot();
    let changed = second.world().get::<Enabled>(row).unwrap();
    assert!(!std::ptr::eq(original, changed));
    s.undo().unwrap();
    assert!(shares(original, &s));
    assert!(!first.is_current(&s), "undo publishes a new revision");
    s.redo().unwrap();
    assert!(shares(changed, &s));
    let mut detached = second.export_document();
    detached.projects[0].name = "outside transaction".into();
    assert_ne!(detached, s.read_snapshot().export_document());
    assert!(shares(changed, &s));
    assert_eq!(
        second.export_document(),
        s.read_snapshot().export_document()
    );
    for i in 0..140 {
        s.dispatch(rename(&format!("updated {i}"))).unwrap();
    }
    assert!(first.scope(p, f).unwrap().row(0).enabled);
    assert!(!second.scope(p, f).unwrap().row(0).enabled);
    assert_eq!(first.project_name(p), second.project_name(p));
    assert_ne!(first.project_name(p), s.read_snapshot().project_name(p));
}

#[test]
fn a_detached_write_cannot_change_a_patch_base() {
    let mut s = state(1);
    let original = s.checkpoint();
    let base = s.read_snapshot();
    let DocumentUpdate::Full { mut document } = s.sync_document(None).update else {
        panic!("expected a committed document")
    };
    document.projects[0].factories[0].mechanics[0].enabled = false;
    assert_ne!(s.read_snapshot().editor_document(), document);
    assert_eq!(s.checkpoint(), original);
    verify(&s, &base, "current");
    for revision in [None, Some(u64::MAX)] {
        let DocumentUpdate::Full {
            document: published,
        } = s.sync_document(revision).update
        else {
            panic!("an unknown revision cannot be a patch base")
        };
        assert_eq!(published, base.editor_document());
    }
    s.dispatch(enabled(10, false)).unwrap();
    assert_eq!(s.read_snapshot().editor_document(), document);
    verify_row(&s, &base, FactoryId(2));
    s.undo().unwrap();
    assert_eq!(s.read_snapshot().editor_document(), base.editor_document());
}

#[derive(Clone, PartialEq)]
struct Note(u32);
impl metatorio_runtime::state::SessionComponent for Note {}

#[test]
fn inspection_controls_only_travel_with_full_documents() {
    use metatorio_runtime::settings::{
        Definition, InspectionRegistry, SettingField, SettingImpact,
    };

    struct Layout;
    impl SettingField for Layout {
        type Value = String;
        const DEFINITION: Definition<String> =
            Definition::new("test.layout@1", "布局", SettingImpact::Display, String::new);
    }
    let mut registry = InspectionRegistry::default();
    let preset = "x".repeat(64 * 1024);
    registry
        .register_with_presets::<Layout>([("展开", preset.clone())])
        .unwrap();

    let mut runtime = Runtime::new();
    runtime.replace_workspace(state(2)).unwrap();
    let old = runtime.sync_task(None);
    runtime.attach_inspectors(&registry).unwrap();
    let full = runtime.sync_document(None);
    let old = old();
    assert_eq!(full.revision, old.revision);
    assert_ne!(full.session, old.session);
    assert!(old.inspection_catalog.is_empty());
    assert_eq!(full.inspection_catalog, registry.controls());
    let catalog = &full.inspection_catalog;
    assert_eq!(
        serde_json::to_value(&full).unwrap()["inspection_catalog"],
        json!(catalog)
    );

    // Compare bytes on the very same receipt, with and without the old
    // unconditional catalog. No assumed row or envelope size.
    let check = |mut reply: DocumentSync, kind: &str| {
        let wire = serde_json::to_vec(&reply).unwrap();
        let json: Value = serde_json::from_slice(&wire).unwrap();
        assert_eq!(json["update"]["kind"], kind);
        assert!(json.get("inspection_catalog").is_none());
        assert!(reply.inspection_catalog.is_empty());
        reply.inspection_catalog.clone_from(catalog);
        let previous = serde_json::to_vec(&reply).unwrap().len();
        eprintln!("document sync {kind}: {previous} -> {} bytes", wire.len());
        assert!(previous >= wire.len() + preset.len());
    };
    check(runtime.sync_document(Some(full.revision)), "current");
    runtime.dispatch(enabled(11, false)).unwrap();
    check(runtime.sync_document(Some(full.revision)), "row");
    let snapshot = runtime.state().read_snapshot();
    let project = snapshot.project(ProjectId(1)).unwrap().entity();
    runtime
        .edit_components(&snapshot, "标注", |edit| edit.set(project, Note(1)))
        .unwrap();
    check(
        runtime.sync_document(Some(snapshot.revision())),
        "revision-only",
    );

    // A request with a base can still require the full document.
    runtime.dispatch(rename("new name")).unwrap();
    let fallback = runtime.sync_document(Some(snapshot.revision()));
    assert!(matches!(fallback.update, DocumentUpdate::Full { .. }));
    assert_eq!(fallback.inspection_catalog, full.inspection_catalog);
}

fn annotate(s: &mut RuntimeState, n: u32) {
    let base = s.read_snapshot();
    let project = base.project(ProjectId(1)).unwrap().entity();
    let receipt = s
        .edit_components(&base, "标注", |edit| edit.set(project, Note(n)))
        .unwrap();
    assert!(receipt.changed && receipt.commands.is_empty());
}

#[test]
fn session_only_intervals_advance_history_and_never_guess_a_lost_base() {
    let mut s = state(2);
    let original = s.read_snapshot();
    annotate(&mut s, 1);
    annotate(&mut s, 2);
    verify(&s, &original, "revision-only");
    let latest = s.read_snapshot();
    verify(&s, &latest, "current");
    s.undo().unwrap();
    s.undo().unwrap();
    verify(&s, &latest, "revision-only");
    verify(&s, &original, "full"); // republished slot
    let undone = s.read_snapshot();
    s.redo().unwrap();
    s.redo().unwrap();
    verify(&s, &undone, "revision-only");
    let abandoned = s.read_snapshot();
    s.undo().unwrap();
    annotate(&mut s, 3);
    verify(&s, &abandoned, "full");
    let old = s.read_snapshot();
    for i in 4..140 {
        annotate(&mut s, i);
    }
    verify(&s, &old, "full");
}

#[test]
fn session_edits_can_bridge_one_row_but_not_a_different_row_or_structure() {
    let mut s = state(2);
    let original = s.read_snapshot();
    annotate(&mut s, 1);
    s.dispatch(enabled(10, false)).unwrap();
    annotate(&mut s, 2);
    s.dispatch(enabled(10, true)).unwrap();
    annotate(&mut s, 3);
    verify_row(&s, &original, FactoryId(2));
    let latest = s.read_snapshot();
    for _ in 0..5 {
        s.undo().unwrap();
    }
    verify_row(&s, &latest, FactoryId(2));
    let restored = s.read_snapshot();
    s.dispatch(enabled(10, false)).unwrap();
    annotate(&mut s, 4);
    s.dispatch(enabled(11, false)).unwrap();
    verify(&s, &restored, "full");
    let mixed = s.read_snapshot();
    annotate(&mut s, 5);
    s.dispatch(AppMessage::edit(
        ProjectId(1),
        UniverseId(3),
        ScopeAction::MechanicList(MechanicListAction::SetEnabled {
            mechanic: MechanicId(4),
            enabled: false,
        }),
    ))
    .unwrap();
    annotate(&mut s, 6);
    verify_row(&s, &mixed, UniverseId(3));
    s.dispatch(factory(MechanicListAction::Remove {
        mechanic: MechanicId(10),
    }))
    .unwrap();
    annotate(&mut s, 7);
    verify(&s, &mixed, "full");
    let removed = s.read_snapshot();
    s.undo().unwrap();
    s.undo().unwrap(); // revives a removed entity
    verify(&s, &removed, "full");
}

#[test]
#[ignore = "time and bytes, run with --release --ignored --nocapture"]
fn document_sync_10k() {
    use std::hint::black_box;
    use std::time::Instant;
    let mut s = state(10_000);
    let base = s.revision();
    s.dispatch(enabled(10_009, false)).unwrap();
    assert!(matches!(
        s.sync_document(Some(base)).update,
        DocumentUpdate::Row {
            scope: analysis::AnalysisScope::Factory(FactoryId(2)),
            index: 9999,
            ..
        }
    ));
    let before_note = s.revision();
    annotate(&mut s, 1);
    assert!(matches!(
        s.sync_document(Some(before_note)).update,
        DocumentUpdate::RevisionOnly { .. }
    ));
    for (mode, version) in [
        ("full", None),
        ("row", Some(base)),
        ("revision-only", Some(before_note)),
        ("current", Some(s.revision())),
    ] {
        let mut times = Vec::new();
        let mut bytes = 0;
        for _ in 0..51 {
            let now = Instant::now();
            let json = serde_json::to_vec(&black_box(&s).sync_document(version)).unwrap();
            times.push(now.elapsed());
            bytes = black_box(json).len();
        }
        times.sort_unstable();
        println!(
            "{mode}: {bytes} bytes, median {:?}, p95 {:?}",
            times[25], times[48]
        );
    }
}

/// The reference timeline stores an independent, deep document copy on
/// every change. It must never pin the live snapshot for the unshared path.
#[test]
fn reversible_rows_match_full_checkpoints_across_eviction_and_branches() {
    use metatorio_runtime::analysis::AnalysisScope;
    for pin_interval in [0, 1, 17] {
        let mut s = state(6);
        let mut history = vec![(s.read_snapshot().export_document(), None)];
        let mut cursor: usize = 0;
        let mut pin = None;
        let mut seed: u32 = 37;
        for step in 0..1350 {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            let old = s.revision();
            if pin_interval > 0 && step % pin_interval == 0 {
                let snapshot = s.read_snapshot();
                pin = Some((snapshot.clone(), snapshot.export_document()));
            }
            // Cross the eviction boundary at both ends of a row-only run,
            // then mix structural and row changes, discarding redo branches.
            let op = match step {
                0..180 => 9,
                180..315 => 0,
                315..450 => 1,
                1080..1215 => 0,
                1215.. => 1,
                _ => seed % 13,
            };
            match op {
                0 | 2 | 3 => {
                    s.undo().unwrap();
                    cursor = cursor.saturating_sub(1);
                }
                1 | 4 => {
                    s.redo().unwrap();
                    cursor = (cursor + 1).min(history.len() - 1);
                }
                _ => {
                    let view = s.read_snapshot();
                    let p = ProjectId(1);
                    let rows = view.scope(p, AnalysisScope::Factory(FactoryId(2))).unwrap();
                    let universe = UniverseId(3);
                    let row = rows.row((seed as usize >> 8) % rows.len());
                    let mechanic = row.id;
                    let message = match op {
                        5 => rename(&format!("revision {step}")),
                        6 if rows.len() < 10 => factory(MechanicListAction::Clone { mechanic }),
                        7 if rows.len() > 2 => factory(MechanicListAction::Remove { mechanic }),
                        8 if rows.row_id(0) != Some(mechanic) => {
                            factory(MechanicListAction::Reorder {
                                mechanic,
                                position: 0,
                            })
                        }
                        10 => AppMessage::edit(
                            p,
                            universe,
                            ScopeAction::MechanicList(MechanicListAction::SetEnabled {
                                mechanic: MechanicId(4),
                                enabled: !view
                                    .scope(p, AnalysisScope::Universe(universe))
                                    .unwrap()
                                    .row(0)
                                    .enabled,
                            }),
                        ),
                        _ => enabled(mechanic.0, !row.enabled),
                    };
                    let result = s.dispatch(message).unwrap();
                    assert_ne!(s.revision(), old);
                    history.truncate(cursor + 1);
                    history.push((
                        s.read_snapshot().export_document(),
                        result.history.undo_label,
                    ));
                    if history.len() > 128 {
                        history.remove(0);
                        history[0].1 = None; // its predecessor is no longer available
                    }
                    cursor = history.len() - 1;
                }
            }
            let status = s.history_status();
            assert_eq!(status.can_undo, cursor > 0);
            assert_eq!(status.can_redo, cursor + 1 < history.len());
            assert_eq!(status.undo_label, history[cursor].1);
            assert_eq!(
                status.redo_label,
                history.get(cursor + 1).and_then(|x| x.1.clone())
            );
            let frame = s.read_snapshot();
            assert_eq!(frame.export_document(), history[cursor].0, "step {step}");
            assert!(frame.is_current(&s));
            assert!(matches!(
                s.sync_document(Some(s.revision())).update,
                DocumentUpdate::Current { .. }
            ));
            if let Some((pinned, saved)) = &pin {
                assert_eq!(
                    &pinned.export_document(),
                    saved,
                    "pinned snapshot at step {step}"
                );
            }
        }
    }
}

#[test]
fn consecutive_changes_to_one_row_can_collapse_but_not_cross_checkpoints() {
    let mut s = state(2);
    let original = s.read_snapshot();
    for toggle in [false, true, false] {
        s.dispatch(enabled(10, toggle)).unwrap();
    }
    verify_row(&s, &original, FactoryId(2));
    let latest = s.read_snapshot();
    for _ in 0..3 {
        s.undo().unwrap();
    }
    verify_row(&s, &latest, FactoryId(2));
    s.redo().unwrap();
    let unmodified = s.read_snapshot();
    s.redo().unwrap();
    let mut detached = s.read_snapshot().export_document();
    detached.projects.clear();
    assert_ne!(s.project_rows().len(), 0);
    s.undo().unwrap();
    assert_eq!(
        s.read_snapshot().export_document(),
        unmodified.export_document()
    );
    s.dispatch(rename("checkpoint")).unwrap();
    s.dispatch(enabled(10, true)).unwrap();
    verify(&s, &latest, "full");
}

/// The World, not a second client-side serialization of the whole plan,
/// decides which numerical results remain valid after a publication.
#[test]
fn solve_stamps_cover_both_scope_types_without_touching_unaffected_siblings() {
    let mut state = RuntimeState::new(
        serde_json::from_value(json!({"projects":[{
            "id":1, "context_id":"game","settings":{"time_scale":"seconds"},
            "factories":[{"id":2,"mechanics":[
                {"id":10, "enabled":true,"mechanic":{"type":"solar"}},
                {"id":11, "enabled":true,"mechanic":{"type":"boiler"}}
            ],"targets":[{"id":8,"flow":"Electricity","amount":1}]}],
            "universes":[{"id":3,"external_inputs":[
                {"id":5,"flow":{"location":{"kind":"space"},"flow":"Electricity"},"penalty":0},
                {"id":6,"flow":{"location":{"kind":"space"},"flow":"Heat"},"penalty":0}
            ]},{"id":7}]
        }]}))
        .unwrap(),
    )
    .unwrap();
    let versions = |state: &RuntimeState| {
        let v = state
            .sync_document(Some(state.revision()))
            .solve_generations;
        [
            stamp(&v, FactoryId(2)),
            stamp(&v, UniverseId(3)),
            stamp(&v, UniverseId(7)),
        ]
    };
    let mut edit = |message: AppMessage, affected: [bool; 3]| {
        let before = versions(&state);
        let label = format!("{message:?}");
        let result = state.dispatch(message).unwrap();
        assert!(result.changed, "{label}");
        let expected = std::array::from_fn(|i| {
            if affected[i] {
                result.revision
            } else {
                before[i]
            }
        });
        assert_eq!(versions(&state), expected, "{label}");
    };
    let defaults = |action| AppMessage::Settings {
        project: ProjectId(1),
        target: None,
        action,
    };
    let here = |action| AppMessage::Factory {
        project: ProjectId(1),
        factory: FactoryId(2),
        action,
    };
    let there = |action| AppMessage::Universe {
        project: ProjectId(1),
        universe: UniverseId(3),
        action,
    };
    let [none, all] = [[false; 3], [true; 3]];
    let local = [true, false, false];
    let remote = [false, true, false];
    edit(
        AppMessage::edit(
            ProjectId(1),
            FactoryId(2),
            ScopeAction::SetName { name: "f".into() },
        ),
        none,
    );
    edit(
        AppMessage::edit(
            ProjectId(1),
            UniverseId(3),
            ScopeAction::SetName { name: "u".into() },
        ),
        none,
    );
    edit(
        defaults(SettingAction::replace::<settings::fields::TimeScale>(
            TimeScale::Minutes,
        )),
        none,
    );
    edit(
        factory(MechanicListAction::Reorder {
            mechanic: MechanicId(10),
            position: 1,
        }),
        none,
    );
    edit(
        there(UniverseAction::Table(TableAction::ExternalInput(
            ExternalInputAction::Reorder {
                input: ExternalInputId(5),
                position: 1,
            },
        ))),
        none,
    );
    edit(
        there(UniverseAction::Table(TableAction::ExternalInput(
            ExternalInputAction::SetPenalty {
                input: ExternalInputId(5),
                penalty: 8.0,
            },
        ))),
        remote,
    );
    edit(enabled(10, false), local);
    edit(
        here(FactoryAction::Table(TableAction::Target(
            TargetAction::SetAmount {
                target: TargetId(8),
                amount: 2.0,
            },
        ))),
        local,
    );
    edit(
        here(FactoryAction::Context(FactoryContextAction::SetPlanet {
            planet: Some("fulgora".into()),
        })),
        local,
    );
    let budgets = || serde_json::from_value(json!([{"metric":"machines","max":2}])).unwrap();
    edit(
        AppMessage::edit(
            ProjectId(1),
            FactoryId(2),
            ScopeAction::SetBudgets(metatorio_runtime::BudgetEdit {
                budgets: budgets(),
                expected: None,
            }),
        ),
        local,
    );
    edit(
        AppMessage::edit(
            ProjectId(1),
            UniverseId(3),
            ScopeAction::SetBudgets(metatorio_runtime::BudgetEdit {
                budgets: budgets(),
                expected: None,
            }),
        ),
        remote,
    );
    edit(
        defaults(
            SettingAction::replace::<settings::fields::ReactorNeighbours>(
                [("reactor".into(), 2)].into(),
            ),
        ),
        all,
    );
    edit(
        AppMessage::Project {
            project: ProjectId(1),
            action: ProjectAction::SetContext {
                context: Some("other".into()),
            },
        },
        all,
    );
    edit(
        defaults(SettingAction::replace::<
            settings::fields::IgnoreSurfaceConditions,
        >(true)),
        all,
    );
    let solver = if LpSolver::default() == LpSolver::Highs {
        LpSolver::Microlp
    } else {
        LpSolver::Highs
    };
    edit(
        defaults(SettingAction::replace::<settings::fields::Solver>(solver)),
        all,
    );
}

#[test]
fn project_setting_stamps_follow_only_the_scopes_that_inherit_the_field() {
    // Same owners as the settings browser fixture. A change in either
    // direction must leave the foundry's cached analysis alone.
    let mut s = RuntimeState::new(metatorio_runtime::AppDocument::from_projects(serde_json::from_value(json!([{
        "id":1, "settings":{"all_accessible":true,"mining_productivity":0.0,"time_scale":"minutes"},
        "factories":[{"id":2,"overrides":[
            {"field":"mining_productivity","value":0.4},
            {"field":"all_accessible","value":false}
        ]},{"id":3}],
        "universes":[{"id":9}]
    }])).unwrap())).unwrap();
    let project = ProjectId(1);
    let expected = |s: &RuntimeState, since| {
        for base in [None, Some(s.revision())] {
            let v = s.sync_document(base).solve_generations;
            assert_eq!(
                v,
                [
                    (project, FactoryId(2).into(), 0),
                    (project, FactoryId(3).into(), since),
                    (project, UniverseId(9).into(), since),
                ]
            );
        }
    };
    let edit = |action| AppMessage::Settings {
        project,
        target: None,
        action,
    };
    expected(&s, 0);
    let receipt = s
        .dispatch(edit(SettingAction::replace::<
            settings::fields::MiningProductivity,
        >(0.6)))
        .unwrap();
    assert!(receipt.changed);
    expected(&s, receipt.revision);
    s.dispatch(edit(SettingAction::replace::<settings::fields::TimeScale>(
        TimeScale::Seconds,
    )))
    .unwrap();
    expected(&s, receipt.revision);
    let access = s
        .dispatch(edit(SettingAction::replace::<
            settings::fields::AllAccessible,
        >(false)))
        .unwrap();
    assert!(access.changed);
    expected(&s, access.revision);
    s.undo().unwrap();
    expected(&s, s.revision());
    s.redo().unwrap();
    expected(&s, s.revision());
}
