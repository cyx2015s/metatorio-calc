//! Measure an ordinary numeric target edit with constant matrix size.
//! The disabled rows and repeated demands intentionally separate World
//! extraction costs from LP growth. No catalog install or input validation
//! is included in the timings. Use --release --no-default-features --features highs.
use metatorio_core::{DualVar, LocalActivity, RecipeMechanic};
use metatorio_data::store::PrototypeStore;
use metatorio_factorio_engine::SolveStatus;
use metatorio_factorio_model::{
    ExternalInput, ExternalInputId, FactoryId, FlowTarget, MechanicId, ProductionEntry, ProjectId,
    TargetId,
};
use metatorio_factorio_project::{
    AppDocument, AppMessage, FactoryDocument, ProjectDocument, ScopeAction, TargetAction,
};
use metatorio_runtime::*;
use serde_json::json;
use std::{hint::black_box, time::Instant};

const P: ProjectId = ProjectId(1);
const F: FactoryId = FactoryId(2);
const T: TargetId = TargetId(3);

fn scenario(idle: usize, extra: usize) -> Runtime {
    let dump = json!({
        "item":{"ore":{"stack_size":100},"plate":{"stack_size":100}},
        "assembling-machine":{"mill":{"crafting_categories":["crafting"],"crafting_speed":1,
            "energy_usage":"90kW","energy_source":{"type":"electric"}}},
        "recipe":{"press":{"enabled":true,"category":"crafting","energy_required":1,
            "ingredients":[{"type":"item","name":"ore","amount":2}],
            "results":[{"type":"item","name":"plate","amount":1}]}}
    });
    let first = ProductionEntry {
        id: MechanicId(4),
        enabled: true,
        mechanic: LocalActivity::recipe(RecipeMechanic {
            machine: "mill".into(),
            recipe: "press".into(),
            ..Default::default()
        })
        .into(),
    };
    let mut table = FactoryDocument {
        id: F,
        strict_source: true,
        mechanics: vec![first.clone()].into(),
        targets: vec![FlowTarget {
            id: T,
            flow: DualVar::item("plate".into()).into(),
            amount: 1.,
        }],
        external_inputs: vec![
            ExternalInput {
                id: ExternalInputId(5),
                flow: DualVar::electricity().into(),
                penalty: 0.,
            },
            ExternalInput {
                id: ExternalInputId(6),
                flow: DualVar::item("ore".into()).into(),
                penalty: 3.,
            },
        ],
        ..Default::default()
    };
    for n in 0..idle {
        table.mechanics.push(ProductionEntry {
            id: MechanicId(7 + n as u64),
            enabled: false,
            ..first.clone()
        });
    }
    for n in 0..extra {
        table.targets.push(FlowTarget {
            id: TargetId(7 + (idle + n) as u64),
            flow: table.targets[0].flow.clone(),
            amount: 1. / 1024.,
        });
    }
    let doc = AppDocument::from_projects(vec![ProjectDocument {
        id: P,
        context_id: Some("bench".into()),
        scopes: vec![table],
        ..Default::default()
    }]);
    let mut rt = Runtime::from_document(doc).unwrap();
    rt.install_context("bench".into(), PrototypeStore::load(&dump).unwrap())
        .unwrap();
    rt
}

fn main() {
    let samples: usize = std::env::args()
        .nth(1)
        .map(|s| s.parse().unwrap())
        .unwrap_or(51);
    assert!(samples > 0);
    for (idle, extra) in [(0, 0), (10_000, 0), (0, 1_000), (10_000, 10_000)] {
        let mut rt = scenario(idle, extra);
        let mut speed = [Vec::new(), Vec::new()];
        let mut checksum = 0.;
        for i in 0..=samples {
            rt.dispatch(AppMessage::edit(
                P,
                F,
                ScopeAction::Target(TargetAction::SetAmount {
                    target: T,
                    amount: (2 + i % 9) as f64,
                }),
            ))
            .unwrap();
            let mut pair = [None, None];
            for mode in [i % 2, 1 - i % 2] {
                let start = Instant::now();
                let result = if mode == 0 {
                    let snapshot = rt.factory_snapshot(P, F).unwrap();
                    snapshot.solve().unwrap().into_result()
                } else {
                    rt.solve(P, F).unwrap().into_result()
                };
                let elapsed = start.elapsed().as_nanos();
                if i > 0 {
                    speed[mode].push(elapsed);
                }
                pair[mode] = Some(black_box(result));
            }
            let [Some(a), Some(b)] = pair else {
                unreachable!()
            };
            assert_eq!(a.status, b.status);
            assert_eq!(a.revision, b.revision);
            let SolveStatus::Solved { cost, .. } = a.status else {
                panic!("expected a solved factory")
            };
            checksum += cost;
        }
        let [full, direct] = speed.map(|mut s| {
            s.sort_unstable();
            json!({"median":s[samples/2],"p95":s[samples*95/100]})
        });
        println!(
            "{}",
            json!({"disabled":idle,"extra_targets":extra,"n":samples,"snapshot_ns":full,"runtime_ns":direct,"cost_sum":checksum})
        );
    }
}
