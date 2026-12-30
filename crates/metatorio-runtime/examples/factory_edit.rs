//! Measure an ordinary numeric target edit with constant matrix size.
//! The disabled rows and repeated demands intentionally separate World
//! extraction costs from LP growth. No catalog install or input validation
//! is included in the timings. Use --release --no-default-features --features highs.
use metatorio_core::DualVar;
use metatorio_data::store::PrototypeStore;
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
    let mut doc: AppDocument = serde_json::from_value(json!({"projects":[{
        "id":P,"context_id":"bench","factories":[{"id":F,"strict_source":true,
            "mechanics":[{"id":4,"enabled":true,"mechanic":{"type":"recipe",
                "machine":{"id":"mill","quality":"normal"},"recipe":{"id":"press","quality":"normal"}}}],
            "targets":[{"id":T,"flow":{"Item":{"id":"plate","quality":"normal"}},"amount":1}],
            "external_inputs":[{"id":5,"flow":"Electricity","penalty":0},
                {"id":6,"flow":{"Item":{"id":"ore","quality":"normal"}},"penalty":3}]
        }]
    }]})).unwrap();
    let table = &mut doc.projects[0].factories[0];
    let first = table.mechanics[0].clone();
    for n in 0..idle {
        table.mechanics.push(MechanicEntry {
            id: MechanicId(7 + n as u64),
            enabled: false,
            ..first.clone()
        });
    }
    for n in 0..extra {
        table.targets.push(FlowTarget {
            id: TargetId(7 + (idle + n) as u64),
            flow: DualVar::Item("plate".into()),
            amount: 1. / 1024.,
        });
    }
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
            rt.dispatch(AppMessage::Factory {
                project: P,
                factory: F,
                action: FactoryAction::Table(TableAction::Target(TargetAction::SetAmount {
                    target: T,
                    amount: (2 + i % 9) as f64,
                })),
            })
            .unwrap();
            let mut pair = [None, None];
            for mode in [i % 2, 1 - i % 2] {
                let start = Instant::now();
                let result = if mode == 0 {
                    let snapshot = rt.solve_snapshot_inputs(P, F).unwrap();
                    solve_snapshot(&snapshot).unwrap().into_result()
                } else {
                    rt.solve_factory(P, F).unwrap()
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
