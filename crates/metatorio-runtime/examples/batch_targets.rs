//! Compare draft preparation and publication with identical resolved MCP targets.
//! cargo run --release -p metatorio-runtime --example batch_targets -- 100 1000
//! Excludes the prototype load, name resolution, output comparison and any LP.
use metatorio_core::{DualVar, IdWithQuality};
use metatorio_data::store::PrototypeStore;
use metatorio_runtime::*;
use serde_json::json;
use std::time::{Duration, Instant};

fn stage(
    targets: &[(DualVar, f64)],
    batch: bool,
) -> (Duration, Duration, DispatchResult, AppDocument) {
    let mut runtime = Runtime::new();
    let store = PrototypeStore::load(&json!({
        "quality":{"normal":{"level":0}},
        "item":{"part":{}}
    }))
    .unwrap();
    runtime.install_context("game".into(), store).unwrap();
    let start = Instant::now();
    let prepared = runtime
        .new_project_task("game")
        .unwrap()
        .build(
            "bench".into(),
            "factory".into(),
            FactoryTemplate::Empty,
            |project, factory| {
                let edit = |action| AppMessage::Factory {
                    project,
                    factory,
                    action: FactoryAction::Table(TableAction::Target(action)),
                };
                if batch {
                    let targets = targets
                        .iter()
                        .map(|(flow, amount)| NewTarget {
                            flow: flow.clone(),
                            amount: *amount,
                        })
                        .collect();
                    vec![edit(TargetAction::AddMany { targets })]
                } else {
                    targets
                        .iter()
                        .map(|(flow, amount)| edit(TargetAction::add(flow.clone(), *amount)))
                        .collect()
                }
            },
        )
        .unwrap();
    let build = start.elapsed();
    let start = Instant::now();
    let receipt = prepared.publish(&mut runtime).unwrap();
    let publish = start.elapsed();
    assert_eq!(receipt.created.targets.len(), targets.len());
    (
        build,
        publish,
        receipt,
        runtime.state().read_snapshot().export_document(),
    )
}

fn main() {
    let mut sizes: Vec<usize> = std::env::args()
        .skip(1)
        .map(|s| s.parse().expect("expected a target count"))
        .collect();
    if sizes.is_empty() {
        sizes = vec![100, 1000];
    }
    for n in sizes {
        let targets: Vec<_> = (1..=n)
            .map(|i| {
                (
                    DualVar::Item(IdWithQuality::new("part", "normal")),
                    i as f64,
                )
            })
            .collect();
        let (build, publish, receipt, doc) = stage(&targets, false);
        let (batch_build, batch_publish, batch_receipt, batch_doc) = stage(&targets, true);
        assert_eq!(receipt, batch_receipt);
        assert_eq!(doc, batch_doc);
        println!(
            "n={n} build={build:?}/{batch_build:?} publish={publish:?}/{batch_publish:?} (single/batch)"
        );
    }
}
