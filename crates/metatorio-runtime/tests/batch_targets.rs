//! Target rows are an ordered list, unlike the external price table.
use metatorio_core::{DualVar, IdWithQuality, LocatedDualVar, Location};
use metatorio_data::store::PrototypeStore;
use metatorio_runtime::{analysis::AnalysisScope as Scope, settings::fields, *};
use serde_json::json;

const P: ProjectId = ProjectId(1);
const F: FactoryId = FactoryId(2);
const U: UniverseId = UniverseId(3);

fn setup() -> Runtime {
    let doc = AppDocument::from_projects(
        serde_json::from_value(json!([{
            "id":1, "context_id":"game",
            "settings":{"quality_limit":"normal","all_accessible":false},
            "factories":[{"id":2}],
            "universes":[{"id":3,"overrides":[{"field":"quality_limit","value":"normal"}]}]
        }]))
        .unwrap(),
    );
    let mut r = Runtime::from_document(doc).unwrap();
    let store = PrototypeStore::load(&json!({
        "quality":{"normal":{"level":0,"next":"rare"},"rare":{"level":1}},
        "item":{"part":{}},
        "planet":{"nauvis":{}}
    }))
    .unwrap();
    r.install_context("game".into(), store).unwrap();
    r
}

fn exercise<T: Clone>(
    scope: Scope,
    edit: impl Fn(TargetAction<T>) -> AppMessage,
    first: T,
    rare: T,
    invalid: &[T],
) {
    let mut r = setup();
    let mut serial = setup();
    let reserved = edit(TargetAction::Add {
        id: Some(TargetId(99)),
        flow: first.clone(),
        amount: 4.,
    });
    for runtime in [&mut r, &mut serial] {
        let receipt = runtime.dispatch(reserved.clone()).unwrap();
        assert_eq!(receipt.created.targets, [TargetId(99)]);
        assert!(matches!(
            runtime.dispatch(reserved.clone()),
            Err(RuntimeError::DuplicateId("目标"))
        ));
    }

    let before = r.state().read_snapshot();
    let batch = |last, amount| {
        edit(TargetAction::AddMany {
            targets: vec![
                NewTarget {
                    flow: rare.clone(),
                    amount: 2.,
                },
                NewTarget {
                    flow: first.clone(),
                    amount: 0.,
                },
                NewTarget { flow: last, amount },
            ],
        })
    };
    // Catalog checks happen before the edit. A non-finite final row fails
    // inside the transaction, after two private rows have already been staged.
    for bad in invalid {
        assert!(r.dispatch(batch(bad.clone(), 1.)).is_err());
    }
    assert!(r.dispatch(batch(rare.clone(), f64::NAN)).is_err());
    assert_eq!(r.state().revision(), before.revision());
    assert_eq!(
        r.state().read_snapshot().export_document(),
        before.export_document()
    );

    let receipt = r.dispatch(batch(rare.clone(), 3.)).unwrap();
    assert_eq!(receipt.revision, before.revision() + 1);
    assert_eq!(
        receipt.created.targets,
        [TargetId(100), TargetId(101), TargetId(102)]
    );
    assert_eq!(
        receipt
            .commands
            .iter()
            .filter(|c| **c
                == RuntimeCommand::Recompute {
                    project: P,
                    target: scope
                })
            .count(),
        1
    );
    let table = r.state().read_scope(P, scope).unwrap();
    assert_eq!(table.target_count(), 4);
    assert_eq!(
        table.setting::<fields::QualityLimit>().unwrap().as_deref(),
        Some("rare")
    );
    assert_eq!(table.solve_version(), receipt.revision);
    for (index, id) in receipt.created.targets.iter().enumerate() {
        assert_eq!(table.target_id(index + 1), Some(*id));
    }
    // Compare the full saved form including old IDs, locations, repeated
    // supply goals, local/default quality and unrelated scopes.
    for (flow, amount) in [(rare.clone(), 2.), (first, 0.), (rare.clone(), 3.)] {
        serial
            .dispatch(edit(TargetAction::add(flow, amount)))
            .unwrap();
    }
    let after = serial.state().read_snapshot().export_document();
    assert_eq!(r.state().read_snapshot().export_document(), after);

    let undone = r.undo().unwrap();
    assert_eq!(
        r.state().read_snapshot().export_document(),
        before.export_document()
    );
    let empty = r
        .dispatch(edit(TargetAction::AddMany { targets: vec![] }))
        .unwrap();
    assert!(!empty.changed && empty.created.is_empty() && empty.commands.is_empty());
    assert_eq!(empty.revision, undone.revision);
    assert!(empty.history.can_redo);
    r.redo().unwrap();
    assert_eq!(r.state().read_snapshot().export_document(), after);
}

#[test]
fn factory_and_universe_append_atomically_and_preserve_id_order() {
    let item = |quality| DualVar::Item(IdWithQuality::new("part", quality));
    let unknown = DualVar::Item(IdWithQuality::new("unknown", "normal"));
    exercise(
        Scope::Factory(F),
        |action| AppMessage::Factory {
            project: P,
            factory: F,
            action: FactoryAction::Table(TableAction::Target(action)),
        },
        item("normal"),
        item("rare"),
        &[unknown.clone(), item("unknown")],
    );
    let at = |location, flow| LocatedDualVar { location, flow };
    exercise(
        Scope::Universe(U),
        |action| AppMessage::Universe {
            project: P,
            universe: U,
            action: UniverseAction::Table(TableAction::Target(action)),
        },
        at(Location::Space, item("normal")),
        at(Location::planet("nauvis"), item("rare")),
        &[
            at(Location::planet("unknown"), item("normal")),
            at(Location::Space, unknown),
        ],
    );
}

#[test]
fn new_targets_require_named_fields_without_file_defaults_or_id_reservations() {
    let decode = |row: &str| {
        serde_json::from_str::<TableAction>(&format!(
            r#"{{"target":{{"add-many":{{"targets":[{row}]}}}}}}"#
        ))
    };
    assert_eq!(
        decode(r#"{"flow":"Electricity","amount":0}"#).unwrap(),
        TableAction::Target(TargetAction::AddMany {
            targets: vec![NewTarget {
                flow: DualVar::Electricity,
                amount: 0.
            }]
        })
    );
    for row in [
        r#"{"id":42,"flow":"Electricity","amount":1}"#,
        r#"{"flow":"Electricity","amount":1,"amount":2}"#,
        r#"{"flow":"Electricity"}"#,
        r#"{"amount":1}"#,
        r#"["Electricity",1]"#,
    ] {
        assert!(decode(row).is_err(), "{row}");
    }
}
