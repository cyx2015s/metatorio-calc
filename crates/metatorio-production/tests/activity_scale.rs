//! cargo test --release -p metatorio-production --no-default-features --features highs --test activity_scale -- --ignored --nocapture
//! Measures a finite native catalog, not Factorio's lazy combinatorial oracle.

#![cfg(feature = "highs")]

use metatorio_production::{ActivityTable, GenerationLimits, Phase, Row};
use metatorio_solver::Sparse;
use std::time::Instant;

#[test]
#[ignore = "million-column release benchmark"]
fn million_activities() {
    const N: u32 = 1_000_000;
    const ORE: u32 = 0;
    const PRODUCT: u32 = 1;
    const STRESS: u32 = 2;
    const POWER: u32 = 3;
    let start = Instant::now();
    let mut b = ActivityTable::new();
    b.row(ORE, Row::Equal(0.)).unwrap();
    b.row(PRODUCT, Row::Equal(1_000.)).unwrap();
    b.row(STRESS, Row::AtMost(1_500.)).unwrap();
    b.row(POWER, Row::AtMost(8_000.)).unwrap();
    for i in 0..N - 1 {
        let (stress, power, base) = [(1., 1., 3.), (2., 3., 1.), (4., 5., 0.75)][(i % 3) as usize];
        let cost = base + f64::from(i / 3) / 1000.;
        b.activity(
            i,
            cost,
            [(PRODUCT, 1.), (ORE, -1.), (STRESS, stress), (POWER, power)],
        )
        .unwrap();
    }
    b.activity(N - 1, 2., [(ORE, 1.)]).unwrap();
    let p = b.finish().unwrap();
    let build = start.elapsed();
    // This feasible dual is a lower bound 7*1000 - 2*1500 = 4000.
    let prices = Sparse::from_iter([(ORE, 2.), (PRODUCT, 7.), (STRESS, -2.), (POWER, 0.)]);
    let mut timings = Vec::new();
    for _ in 0..11 {
        let start = Instant::now();
        let rc = p.quote(&prices, Phase::Cost).unwrap();
        timings.push(start.elapsed());
        assert_eq!(rc.len(), N as usize);
        for i in 0..N - 1 {
            let expected = f64::from(i / 3) / 1000. + if i % 3 == 2 { 3.75 } else { 0. };
            assert!((rc[i as usize] - expected).abs() < 1e-10);
        }
        assert_eq!(*rc.last().unwrap(), 0.);
    }
    timings.sort_unstable();
    let start = Instant::now();
    let plan = p
        .solve_generated_with(GenerationLimits {
            max_passes: 64,
            batch_size: 128,
        })
        .unwrap();
    let solve = start.elapsed();
    // An equally expensive primal certifies optimality without constructing a
    // second million-column LP. No pass count or duration is asserted.
    assert!((plan.cost - 4_000.).abs() < 1e-7);
    assert!((plan.amounts[&0] - 500.).abs() < 1e-7);
    assert!((plan.amounts[&1] - 500.).abs() < 1e-7);
    assert!((plan.amounts[&(N - 1)] - 1000.).abs() < 1e-7);
    assert!(plan.max_violation < 1e-7);
    println!(
        "N={N}, nnz={}, build={build:?}, quote min/median/max={:?}/{:?}/{:?}, solve={solve:?}, passes={}, submitted={}, cost={}",
        4 * (N - 1) + 1,
        timings[0],
        timings[5],
        timings[10],
        plan.pricing_passes,
        plan.submitted,
        plan.cost
    );
}
