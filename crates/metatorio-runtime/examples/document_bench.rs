//! Compare public document edits offline or with a multi-quality dump.
//! cargo run --release -p metatorio-runtime --example document_bench -- 10000 64
//! Add an optional third argument (e.g. assets/data-raw-dump.json) for online dispatch.
//! Use 10000 128 --inspection to resolve a page with a small or a 1 MiB inspector field.
//! Use 10000 128 --settings to fill the undo log while editing defaults and overrides.
//! Use 10000 127 --world to measure pinned native edits and history after deleting a subtree.
//! Use 10000 127 --batch to undo scalar edits after a single bulk disable.
//! Use 1024 100 --scopes to measure one row edit among unrelated inherited scopes.
//! The only output is JSON. Compare "signature" exactly, "ns" per operation.
//! Default mode retains a full file projection for pinned/frame/first_read.
//! repeat_read reuses that export while the revision is unchanged. Each reader
//! now pins a World for stamps, replacing the old cached generations table.
//! --world exports only the final checksum after all timed operations.
use metatorio_core::{
    GeneratorMechanic, IdWithQuality, LocalActivity, LocalLocatedMechanic, LocatedMechanic,
    Location, ModuleConfig, RecipeMechanic,
};
use metatorio_runtime::settings::{SettingField as _, fields};
use metatorio_runtime::{analysis::AnalysisScope as Scope, *};
use serde::Serialize;
use serde_json::{Value, json};
use std::{hint::black_box, sync::Arc, time::Instant};

const P: ProjectId = ProjectId(1);
const F: FactoryId = FactoryId(2);
const U: UniverseId = UniverseId(3);
const Q: ProjectId = ProjectId(4);
const G: FactoryId = FactoryId(5);
const LOCAL: MechanicId = MechanicId(6);
const OTHER: MechanicId = MechanicId(7);

fn fixture(rows: usize) -> AppDocument {
    let mut doc: AppDocument = serde_json::from_value(json!({"projects":[
        {"id":P,"factories":[{"id":F}],"universes":[{"id":U}]},
        {"id":Q,"factories":[{"id":G}]}
    ]}))
    .unwrap();
    let item = |id: &str| IdWithQuality::new(id, "normal");
    let generator = LocalActivity::generator(GeneratorMechanic {
        generator: item("steam-turbine"),
        fluid: "steam".into(),
        temperature: Some(165.into()),
    });
    doc.projects[0].factories_mut().next().unwrap().mechanics = (0..rows)
        .map(|i| MechanicEntry {
            id: MechanicId(100 + i as u64),
            enabled: true,
            mechanic: if i % 8 == 0 || i + 1 == rows {
                generator.clone()
            } else {
                LocalActivity::recipe(RecipeMechanic {
                    recipe: item(["iron-gear-wheel", "copper-cable", "electronic-circuit"][i % 3]),
                    machine: item("assembling-machine-3"),
                    module_config: ModuleConfig {
                        modules: vec![item("speed-module-3"); i % 5],
                        beacons: vec![],
                    },
                    fuel: None,
                })
            },
        })
        .collect();
    doc.projects[0]
        .universes_mut()
        .next()
        .unwrap()
        .mechanics
        .push(UniverseMechanicEntry {
            id: LOCAL,
            enabled: true,
            mechanic: LocatedMechanic::Local(LocalLocatedMechanic {
                location: Location::Planet("nauvis".into()),
                mechanic: generator.clone(),
            }),
        });
    doc.projects[1]
        .factories_mut()
        .next()
        .unwrap()
        .mechanics
        .push(MechanicEntry {
            id: OTHER,
            enabled: true,
            mechanic: generator,
        });
    doc
}

fn temperature(row: MechanicId, input: i32) -> AppMessage {
    let action = MechanicAction::SetTemperature(TemperatureEdit::Input(Some(input.into())));
    if row == LOCAL {
        return AppMessage::edit(
            P,
            U,
            ScopeAction::Mechanic {
                mechanic: row,
                action,
            },
        );
    }
    let (project, factory) = if row == OTHER { (Q, G) } else { (P, F) };
    AppMessage::edit(
        project,
        factory,
        ScopeAction::Mechanic {
            mechanic: row,
            action,
        },
    )
}

fn list(edit: MechanicListAction) -> AppMessage {
    AppMessage::edit(P, F, ScopeAction::MechanicList(edit))
}

fn planning(target: Option<Scope>, count: usize) -> AppMessage {
    AppMessage::Settings {
        project: P,
        target,
        action: SettingAction::replace::<fields::AlternativeCount>(Some(count)),
    }
}

// A portable checksum, outside the hot path. A differing checksum is a diff,
// not a claim of semantic equivalence between arbitrarily reordered JSON.
fn checksum(value: &impl Serialize) -> String {
    let bytes = serde_json::to_vec(value).unwrap();
    let hash = bytes.iter().fold(0xcbf29ce484222325u64, |h, b| {
        (h ^ u64::from(*b)).wrapping_mul(0x100000001b3)
    });
    format!("{}:{hash:016x}", bytes.len())
}

fn stamps(state: &RuntimeState, row: MechanicId) -> Value {
    let scopes = [
        (P, Scope::Factory(F), row),
        (P, Scope::Universe(U), LOCAL),
        (Q, Scope::Factory(G), OTHER),
    ];
    json!(scopes.map(|(p, s, id)| {
        let Some(scope) = state.read_scope(p, s) else {
            return [None; 3];
        };
        // Legacy signatures recorded the scope's input stamp even after a
        // row was deleted. Only this comparison uses that wire convention.
        let stamp = scope
            .mechanic_version(id)
            .unwrap_or_else(|| scope.inputs_version());
        [
            Some(scope.solve_version()),
            Some(scope.planning_version()),
            Some(stamp),
        ]
    }))
}

// Small cold trace. Record every transition, including error and no-op, to
// separate correctness from the cost of serializing ten thousand rows.
fn trace() -> Result<Value, RuntimeError> {
    use MechanicListAction as L;
    let row = MechanicId(107);
    let mut state = RuntimeState::new(fixture(8))?;
    let mut rev = 0;
    let mut log = Vec::new();
    let mut step = |name, msg| {
        let r = state.dispatch(msg);
        let sync = state.sync_document(Some(rev));
        let before = rev;
        rev = sync.revision;
        let new_id = r
            .as_ref()
            .ok()
            .and_then(|r| r.created.mechanics.first().copied());
        let outcome = match r {
            Ok(receipt) => {
                assert_eq!(receipt.revision, rev);
                assert_eq!(rev, before + u64::from(receipt.changed));
                json!(receipt)
            }
            Err(error) => {
                assert_eq!(rev, before);
                json!({"error":error.to_string()})
            }
        };
        let scope = state.read_scope(P, Scope::Factory(F)).unwrap();
        assert_eq!(
            scope.mechanic_version(row).is_none(),
            matches!(name, "remove" | "error-deleted" | "redo-remove")
        );
        let doc = state.read_snapshot().export_document();
        let wire = serde_json::to_vec(&doc).unwrap();
        assert_eq!(serde_json::from_slice::<AppDocument>(&wire).unwrap(), doc);
        log.push(json!({"name":name, "doc":checksum(&doc), "outcome":outcome,
            "sync":checksum(&sync),"stamps":stamps(&state,row)}));
        new_id
    };
    let undo = || AppMessage::History {
        project: None,
        action: HistoryAction::Undo,
    };
    let redo = || AppMessage::History {
        project: None,
        action: HistoryAction::Redo,
    };
    step("temperature", temperature(row, 180));
    step("noop", temperature(row, 180));
    step("error-type", temperature(MechanicId(101), 180));
    step("other-project", temperature(OTHER, 211));
    step("universe", temperature(LOCAL, 187));
    step(
        "location",
        AppMessage::edit(
            P,
            U,
            ScopeAction::SetMechanicLocation {
                mechanic: LOCAL,
                location: Location::Planet("vulcanus".into()),
            },
        ),
    );
    let fields = || vec![fields::AlternativeCount::KEY];
    step(
        "detach",
        AppMessage::edit(P, F, ScopeAction::LocalizeSettings { fields: fields() }),
    );
    step("default", planning(None, 7));
    step("local", planning(Some(Scope::Universe(U)), 8));
    step(
        "inherit",
        AppMessage::edit(P, F, ScopeAction::InheritSettings { fields: fields() }),
    );
    step("undo-inherit", undo());
    step("redo-inherit", redo());
    let copy = step("clone", list(L::Clone { mechanic: row })).unwrap();
    step(
        "reorder",
        list(L::Reorder {
            mechanic: row,
            position: 0,
        }),
    );
    step("remove", list(L::Remove { mechanic: row }));
    step("error-deleted", temperature(row, 199));
    step("undo-remove", undo());
    step("redo-remove", redo());
    step("branch-base", undo());
    step("branch", temperature(copy, 210));
    step("no-redo", redo());
    assert!(state.history_status().workspace.redo.is_none());
    Ok(json!(log))
}

// Retain receipts only. A reader is present exclusively in the named stages.
fn run(rows: usize, edits: usize) -> Result<Value, RuntimeError> {
    use MechanicListAction as L;
    let row = MechanicId(99 + rows as u64);
    let mut ns = json!({});
    let mut sig = json!({"trace":trace()?, "rows":rows, "edits":edits});
    let doc = fixture(rows);
    let start = Instant::now();
    let mut state = RuntimeState::new(doc)?;
    ns["new"] = json!(start.elapsed().as_nanos());
    sig["initial"] = json!(checksum(&state.read_snapshot().export_document()));
    let mut rev = 0;
    let mut batch =
        |label: &str,
         count: usize,
         state: &mut RuntimeState,
         op: &mut dyn FnMut(&mut RuntimeState, usize) -> DispatchResult| {
            let mut receipts = Vec::with_capacity(count);
            let start = Instant::now();
            for i in 0..count {
                receipts.push(op(state, i));
            }
            ns[label] = json!(start.elapsed().as_nanos() / count as u128);
            for receipt in &receipts {
                rev += 1;
                assert!(receipt.changed, "{label} at revision {rev}");
                assert_eq!(receipt.revision, rev);
            }
            sig[label] = json!({"receipts":checksum(&receipts),"stamps":stamps(state,row)});
        };
    batch("temperature", edits, &mut state, &mut |s, i| {
        s.dispatch(temperature(row, 180 + (i % 20) as i32)).unwrap()
    });
    batch("enable", edits, &mut state, &mut |s, i| {
        s.dispatch(list(L::SetEnabled {
            mechanic: row,
            enabled: i % 2 == 1,
        }))
        .unwrap()
    });

    let count = edits.min(12);
    batch("undo", count, &mut state, &mut |s, _| s.undo().unwrap());
    batch("redo", count, &mut state, &mut |s, _| s.redo().unwrap());

    let frozen = state.read_snapshot();
    let pinned = frozen.export_document();
    let old_stamp = frozen
        .scope(P, Scope::Factory(F))
        .unwrap()
        .mechanic_version(row)
        .unwrap();
    let old_doc = checksum(&pinned);
    batch("pinned", edits, &mut state, &mut |s, i| {
        s.dispatch(temperature(row, 220 + (i % 20) as i32)).unwrap()
    });
    assert_eq!(old_doc, checksum(&pinned));
    assert_eq!(frozen.export_document(), pinned);
    assert_eq!(
        frozen
            .scope(P, Scope::Factory(F))
            .unwrap()
            .mechanic_version(row),
        Some(old_stamp)
    );
    assert_ne!(
        state
            .read_scope(P, Scope::Factory(F))
            .unwrap()
            .mechanic_version(row)
            .unwrap(),
        old_stamp
    );
    drop((frozen, pinned));

    batch("frame", count, &mut state, &mut |s, i| {
        let frame = s.read_snapshot();
        let export = Arc::new(frame.export_document());
        let r = s.dispatch(temperature(row, 250 + i as i32)).unwrap();
        drop(black_box((export, frame)));
        r
    });
    batch("sync", count, &mut state, &mut |s, i| {
        let r = s.dispatch(temperature(row, 270 + i as i32)).unwrap();
        let sync = s.sync_document(Some(r.revision - 1));
        assert!(
            matches!(sync.update,DocumentUpdate::Row { project: P, scope: Scope::Factory(F), ref entry, .. } if entry.id == row && entry.location.is_none())
        );
        drop(black_box(sync));
        r
    });
    batch("structure", 6, &mut state, &mut |s, i| {
        match i {
            0 => s.dispatch(list(L::Clone { mechanic: row })),
            1 => s.dispatch(list(L::Reorder {
                mechanic: row,
                position: 0,
            })),
            2 => s.dispatch(list(L::Remove { mechanic: row })),
            3 | 5 => s.undo(),
            _ => s.redo(),
        }
        .unwrap()
    });
    batch("cross", 6, &mut state, &mut |s, i| {
        let target = Scope::Factory(F);
        s.dispatch(match i {
            0 => temperature(LOCAL, 219),
            1 => temperature(OTHER, 213),
            2 => AppMessage::edit(
                P,
                target,
                ScopeAction::LocalizeSettings {
                    fields: vec![fields::AlternativeCount::KEY],
                },
            ),
            3 => planning(None, 6),
            4 => planning(Some(Scope::Universe(U)), 9),
            _ => AppMessage::edit(
                P,
                target,
                ScopeAction::InheritSettings {
                    fields: vec![fields::AlternativeCount::KEY],
                },
            ),
        })
        .unwrap()
    });

    let start = Instant::now();
    let final_doc = Arc::new(state.read_snapshot().export_document());
    ns["first_read"] = json!(start.elapsed().as_nanos());
    let start = Instant::now();
    for _ in 0..edits {
        drop(black_box((Arc::clone(&final_doc), state.read_snapshot())));
    }
    ns["repeat_read"] = json!(start.elapsed().as_nanos() / edits as u128);
    sig["pinned_doc"] = json!(old_doc);
    let full = state.sync_document(None);
    assert!(
        matches!(&full.update, DocumentUpdate::Full { document } if document == &state.read_snapshot().editor_document())
    );
    sig["final"] = json!({"doc":checksum(&*final_doc), "sync":checksum(&full),
        "history":state.history_status(), "revision":rev});
    assert_eq!(
        final_doc.projects[0].factories().next().unwrap().mechanics[0].id,
        row
    );
    Ok(json!({"signature":sig, "ns":ns}))
}

// Compare online dispatch without timing the catalog load. Keep the offline
// trace unchanged. The first online edit may need to inspect the project.
fn online(rows: usize, edits: usize, path: String) -> Result<Value, RuntimeError> {
    let data = std::fs::read(path).expect("read prototype dump");
    let store =
        metatorio_data::store::PrototypeStore::load(&serde_json::from_slice(&data).unwrap())
            .unwrap();
    assert!(store.quality_order().len() > 1, "use a multi-quality dump");
    let mut sig = json!({"rows":rows,"edits":edits,"qualities":store.quality_order()});
    let mut runtime = Runtime::new();
    runtime.install_context("bench".into(), store)?;
    runtime.set_active_context(Some("bench".into()));
    let mut ns = json!({});
    let row = MechanicId(99 + rows as u64);
    for accessible in [false, true] {
        let mut document = fixture(rows);
        document.projects[0].settings.all_accessible = accessible;
        runtime.replace_workspace(RuntimeState::new(document)?)?;
        let mut measure = |label: &str, n: usize, op: &dyn Fn(usize) -> AppMessage| {
            let key = if accessible {
                format!("all_{label}")
            } else {
                label.to_owned()
            };
            let mut log = Vec::with_capacity(n);
            let start = Instant::now();
            for i in 0..n {
                log.push(runtime.dispatch(op(i)).unwrap());
            }
            ns[&key] = json!(start.elapsed().as_nanos() / n as u128);
            assert!(log.iter().all(|r| r.changed), "{key}");
            sig[&key] = json!({"receipt":checksum(&log),"stamp":stamps(runtime.state(),row)});
        };
        measure("first", 1, &|_| temperature(row, 175));
        measure("temperature", edits, &|i| {
            temperature(row, 180 + (i % 20) as i32)
        });
        measure("enabled", edits, &|i| {
            list(MechanicListAction::SetEnabled {
                mechanic: row,
                enabled: i % 2 == 1,
            })
        });
        measure("sibling", edits, &|i| {
            temperature(LOCAL, 200 + (i % 20) as i32)
        });
        measure("undo", edits.min(12), &|_| AppMessage::History {
            project: None,
            action: HistoryAction::Undo,
        });
        measure("redo", edits.min(12), &|_| AppMessage::History {
            project: None,
            action: HistoryAction::Redo,
        });
        measure("after", edits, &|i| temperature(row, 240 + (i % 20) as i32));
        sig[if accessible { "all_final" } else { "final" }] =
            json!(checksum(&runtime.state().read_snapshot().export_document()));
    }
    Ok(json!({"signature":sig, "ns":ns}))
}

// A preview requests effective settings once per page. A diagnostic field
// may be expensive to copy even when the numerical model is unchanged.
fn inspection_pages(rows: usize, pages: usize) -> Result<Value, RuntimeError> {
    use metatorio_runtime::settings::{
        Definition, InspectionRegistry, SettingField, SettingImpact,
    };
    struct Notes;
    impl SettingField for Notes {
        type Value = String;
        const DEFINITION: Definition<String> =
            Definition::new("test.notes@1", "Notes", SettingImpact::Display, String::new);
    }
    let mut registry = InspectionRegistry::default();
    registry.register::<Notes>()?;
    let mut r = Runtime::with_document_and_inspectors(fixture(rows), registry)?;
    let store = metatorio_data::store::PrototypeStore::load(&json!({})).unwrap();
    r.install_context("test".into(), store)?;
    r.set_active_context(Some("test".into()));
    let mut ns = json!({});
    let mut sig = json!({"rows":rows,"pages":pages});
    for (name, len) in [("empty", 0), ("large", 1024 * 1024)] {
        if len > 0 {
            r.dispatch(AppMessage::Inspection {
                project: P,
                target: None,
                field: Notes::KEY.name().to_owned(),
                action: metatorio_runtime::message::InspectionAction::Set {
                    json: json!("w".repeat(len)).to_string(),
                },
            })?;
        }
        let page = || {
            let snapshot = r.settings_task(P, Some(Scope::Factory(F)))?.resolve()?;
            Ok::<_, RuntimeError>(snapshot)
        };
        let initial = page()?;
        let actual = initial.selected.extensions.value::<Notes>().unwrap();
        assert_eq!(actual.len(), len);
        sig[name] = json!(checksum(actual));
        let mut bytes = 0;
        let start = Instant::now();
        for _ in 0..pages {
            let frame = page()?;
            bytes += black_box(frame.selected.extensions.value::<Notes>().unwrap()).len();
        }
        ns[name] = json!(start.elapsed().as_nanos() / pages as u128);
        assert_eq!(bytes, len * pages);
        assert_eq!(actual, &"w".repeat(len));
    }
    Ok(json!({"signature":sig, "ns":ns}))
}

// Exercise structural snapshots that don't touch a single production row.
// Include both scope kinds and keep an older view pinned until the end.
fn settings_history(rows: usize, edits: usize) -> Result<Value, RuntimeError> {
    let mut state = RuntimeState::new(fixture(rows))?;
    let original = state.read_snapshot();
    let initial = original.export_document();
    let row = MechanicId(99 + rows as u64);
    let mut sig = json!({"rows":rows,"edits":edits,"initial":checksum(&initial)});
    let mut ns = json!({});
    let mut measure = |name: &str, n: usize, message: &dyn Fn(usize) -> AppMessage| {
        let mut log = Vec::with_capacity(n);
        let start = Instant::now();
        for i in 0..n {
            log.push(state.dispatch(message(i)).unwrap());
        }
        ns[name] = json!(start.elapsed().as_nanos() / n as u128);
        assert!(log.iter().all(|r| r.changed), "{name}");
        sig[name] = json!({
            "receipts":checksum(&log), "view":checksum(&state.read_snapshot().export_document()),
            "stamps":stamps(&state,row), "history":state.history_status()
        });
    };
    measure("set", edits, &|i| {
        let target = [None, Some(Scope::Factory(F)), Some(Scope::Universe(U))][i % 3];
        planning(target, 5 + i)
    });
    // The log includes the current document in its 128 slots.
    let steps = edits.min(127);
    measure("undo", steps, &|_| AppMessage::History {
        project: None,
        action: HistoryAction::Undo,
    });
    measure("redo", steps, &|_| AppMessage::History {
        project: None,
        action: HistoryAction::Redo,
    });
    assert_eq!(sig["initial"], checksum(&initial));
    assert_eq!(original.export_document(), initial);
    assert_eq!(sig["set"]["view"], sig["redo"]["view"]);
    Ok(json!({"signature":sig, "ns":ns}))
}

/// The file/IPC benchmark above times full exports. This one times native reads.
/// Here a native editor pins a World, reads one row and submits one edit.
/// Deletion in the last frame exercises repeated restoration past a rekey.
fn world_history(rows: usize, edits: usize) -> Result<Value, RuntimeError> {
    let row = MechanicId(99 + rows as u64);
    let scope = Scope::Factory(F);
    let steps = edits.min(127);
    let mut ns = json!({});
    let mut sig = json!({"rows": rows, "steps": steps});
    for case in ["value", "row", "factory"] {
        let mut state = RuntimeState::new(fixture(rows))?;
        let f = state.scope_entity(P, scope).unwrap();
        let id = state.child_entity(f, row).unwrap();
        let initial = state.read_snapshot();
        let start = Instant::now();
        for _ in 0..10_000 {
            drop(black_box(state.read_snapshot()));
        }
        ns[case]["pin"] = json!(start.elapsed().as_nanos() / 10_000);

        let mut receipts = Vec::with_capacity(3 * steps);
        let start = Instant::now();
        for i in 0..(steps - 1) {
            let frame = state.read_snapshot();
            let table = frame.scope(P, scope).unwrap();
            let index = table.index(row).unwrap();
            black_box(table.row(index));
            receipts.push(state.dispatch(temperature(row, 180 + (i % 20) as i32))?);
            assert_eq!(table.mechanic_version(row), Some(i as u64));
        }
        ns[case]["pinned_edit"] = json!(start.elapsed().as_nanos() / (steps - 1) as u128);
        let last = match case {
            "row" => list(MechanicListAction::Remove { mechanic: row }),
            "factory" => AppMessage::Project {
                project: P,
                action: ProjectAction::RemoveScope { target: F.into() },
            },
            _ => temperature(row, 400),
        };
        let start = Instant::now();
        receipts.push(state.dispatch(last)?);
        ns[case]["last_edit"] = json!(start.elapsed().as_nanos());
        assert_eq!(state.world().contains(id), case == "value");
        let end = state.read_snapshot();
        let start = Instant::now();
        receipts.push(state.undo()?);
        let owner = state.scope_entity(P, scope).unwrap();
        let restored = state.child_entity(owner, row).unwrap();
        assert_eq!(restored == id, case == "value");
        ns[case]["first_undo"] = json!(start.elapsed().as_nanos());
        let start = Instant::now();
        for _ in 1..steps {
            receipts.push(state.undo()?);
            assert!(state.world().contains(restored));
        }
        ns[case]["older_undo"] = json!(start.elapsed().as_nanos() / (steps - 1) as u128);
        assert_eq!(state.read_snapshot().scope(P, scope).unwrap().len(), rows);
        assert_eq!(
            initial.scope(P, scope).unwrap().mechanic_version(row),
            Some(0)
        );
        assert!(initial.world().contains(id));
        assert!(state.history_status().workspace.undo.is_none());
        let start = Instant::now();
        for _ in 0..steps {
            receipts.push(state.redo()?);
        }
        ns[case]["redo"] = json!(start.elapsed().as_nanos() / steps as u128);
        assert_eq!(state.world().contains(restored), case == "value");
        assert_eq!(
            end.scope(P, scope).map(|s| s.len()),
            state.read_snapshot().scope(P, scope).map(|s| s.len())
        );
        assert!(receipts.iter().all(|r| r.changed));
        let current = state.read_scope(P, scope);
        assert_eq!(current.is_none(), case == "factory");
        assert_eq!(
            current.and_then(|s| s.mechanic_version(row)).is_some(),
            case == "value"
        );
        sig[case] = json!({"receipts":checksum(&receipts),"file":checksum(&state.read_snapshot().export_document()),
            "revision":state.revision(),"stamps":stamps(&state,row)});
    }
    Ok(json!({"signature":sig,"ns":ns}))
}

// A catalog replacement makes all assembly rows incompatible. The review
// disables them in one transaction. Their edit stamps must survive the rest
// of the undo/redo sequence even though it only edits one unrelated row.
fn batch_history(rows: usize, edits: usize) -> Result<Value, RuntimeError> {
    let steps = edits.min(127);
    let target = Scope::Factory(F);
    let mut state = RuntimeState::new(fixture(rows))?;
    let start_doc = state.read_snapshot();
    let last = MechanicId(99 + rows as u64);
    for i in 0..steps - 1 {
        assert!(
            state
                .dispatch(temperature(last, 180 + (i % 20) as i32))?
                .changed
        );
    }
    let mut rt = Runtime::new();
    rt.replace_workspace(state)?;
    let store = metatorio_data::store::PrototypeStore::load(&json!({
        "recipe":{"iron-gear-wheel":{},"copper-cable":{},"electronic-circuit":{}},
        "assembling-machine":{"assembling-machine-3":{"crafting_categories":["other"]}}
    }))
    .unwrap();
    rt.install_context("bench".into(), store)?;
    rt.set_active_context(Some("bench".into()));
    let review = rt.machine_review_snapshot(P, target)?.inspect()?;
    let mechanics: Vec<_> = review.issues.iter().map(|i| i.mechanic).collect();
    assert!(mechanics.len() > rows / 2);
    let changed = mechanics.len();
    rt.dispatch_checked(
        &review.guard,
        AppMessage::DisableIncompatible {
            project: P,
            target,
            mechanics,
        },
    )
    .expect("apply reviewed rows");
    let disabled = rt.state().read_snapshot();
    let mut ns = json!({});
    let mut receipts = Vec::with_capacity(2 * steps);
    let start = Instant::now();
    receipts.push(rt.undo()?);
    ns["undo_batch"] = json!(start.elapsed().as_nanos());
    let stamp = rt.state().revision();
    let start = Instant::now();
    for _ in 1..steps {
        receipts.push(rt.undo()?);
    }
    ns["undo_row"] = json!(start.elapsed().as_nanos() / (steps - 1) as u128);
    let restored = rt.state().read_snapshot();
    let start = Instant::now();
    for _ in 1..steps {
        receipts.push(rt.redo()?);
    }
    ns["redo_row"] = json!(start.elapsed().as_nanos() / (steps - 1) as u128);
    for snapshot in [&restored, &rt.state().read_snapshot()] {
        let scope = snapshot.scope(P, target).unwrap();
        for issue in &review.issues {
            assert_eq!(scope.mechanic_version(issue.mechanic), Some(stamp));
        }
    }
    let start = Instant::now();
    receipts.push(rt.redo()?);
    ns["redo_batch"] = json!(start.elapsed().as_nanos());
    assert_eq!(start_doc.export_document(), restored.export_document());
    let end = rt.state().read_snapshot();
    assert_eq!(end.export_document(), disabled.export_document());
    assert!(receipts.iter().all(|r| r.changed));
    let mut sig = json!({"rows":rows,"changed":changed,"steps":steps,"receipts":checksum(&receipts),
        "file":checksum(&end.export_document()),"revision":rt.state().revision()});
    let scope = end.scope(P, target).unwrap();
    sig["versions"] = checksum(
        &scope
            .rows()
            .map(|r| scope.mechanic_version(r.id))
            .collect::<Vec<_>>(),
    )
    .into();
    Ok(json!({"signature":sig,"ns":ns}))
}

/// Change one physical value in a fixed small factory. The other scopes
/// inherit every setting. File headers are needed only on full exports.
fn many_scopes(scopes: usize, edits: usize) -> Result<Value, RuntimeError> {
    let mut doc = fixture(8);
    for id in 0..scopes as u64 {
        let p = &mut doc.projects[0];
        if id % 2 == 0 {
            p.scopes.push(
                FactoryDocument {
                    id: FactoryId(1_000 + id),
                    ..Default::default()
                }
                .into(),
            );
        } else {
            p.scopes.push(
                UniverseDocument {
                    id: UniverseId(1_000 + id),
                    ..Default::default()
                }
                .into(),
            );
        }
    }
    let mut state = RuntimeState::new(doc)?;
    let row = MechanicId(107);
    let scope = Scope::Factory(F);
    let pin = state.read_snapshot();
    let start = Instant::now();
    for i in 0..edits {
        let receipt = state.dispatch(temperature(row, 180 + (i % 20) as i32))?;
        assert!(receipt.changed);
        black_box(receipt);
    }
    let ns = start.elapsed().as_nanos() / edits as u128;
    assert_eq!(pin.scope(P, scope).unwrap().mechanic_version(row), Some(0));
    let current = state.read_snapshot();
    assert_eq!(
        current.scope(P, scope).unwrap().mechanic_version(row),
        Some(edits as u64)
    );
    Ok(
        json!({"signature": {"siblings":scopes,"edits":edits,"document":checksum(&current.export_document())},
              "ns": {"edit":ns}}),
    )
}

fn main() -> Result<(), RuntimeError> {
    let mut args = std::env::args().skip(1);
    let rows = args
        .next()
        .map(|arg| arg.parse().unwrap())
        .unwrap_or(10_000);
    let edits = args.next().map(|arg| arg.parse().unwrap()).unwrap_or(64);
    let dump = args.next();
    assert!(rows >= 8 && (2..=512).contains(&edits) && args.next().is_none());
    let result = match dump {
        Some(mode) if mode == "--scopes" => many_scopes(rows, edits)?,
        Some(mode) if mode == "--inspection" => inspection_pages(rows, edits)?,
        Some(mode) if mode == "--settings" => settings_history(rows, edits)?,
        Some(mode) if mode == "--world" => world_history(rows, edits)?,
        Some(mode) if mode == "--batch" => batch_history(rows, edits)?,
        Some(path) => online(rows, edits, path)?,
        None => run(rows, edits)?,
    };
    println!("{result}");
    Ok(())
}
