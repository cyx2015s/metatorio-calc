//! cargo test -p metatorio-production --no-default-features --features highs --test assembly_cost -- --ignored --nocapture --test-threads=1
//!
//! Filter by candidate_readout to isolate the decode comparison. Set
//! METATORIO_DECODE_COLUMNS=1000000 for the largest sparse case.
//!
//! Count all Rust workers including the edit worker. Report separate
//! request totals, changes in live bytes and stage peaks above the initial
//! heap. These measurements do not cover native HiGHS allocations.
#![cfg(feature = "highs")]

use metatorio_production::{BalanceModel, ProductionSolution, analysis::Model};
use metatorio_solver::{
    EditSession, LpSolver, Sparse,
    lp_model::{Expression, ProblemVariables},
    matrix::{Bounds, Matrix},
    study::Study,
};
#[path = "../../../tests/support/heap.rs"]
mod heap;

fn measure<T>(label: &str, task: impl FnOnce() -> T) -> T {
    let (result, elapsed, usage) = heap::measure(task);
    let usage = usage.unwrap();
    println!(
        "{label}: {elapsed:?} requests={} cumulative_bytes={} net_bytes={} peak_above_start_bytes={}",
        usage.allocations, usage.requested_bytes, usage.net_bytes, usage.peak_above_start_bytes
    );
    result
}

const N: usize = 48_000;
const PRODUCTS: usize = N / 16;
const H: LpSolver = LpSolver::Highs;

#[test]
#[ignore = "measure full and support readout of the same candidate catalogue"]
fn candidate_readout() {
    let limit = std::env::var("METATORIO_DECODE_COLUMNS")
        .map(|s| s.parse::<usize>().unwrap())
        .unwrap_or(N);
    assert!((1..=1_000_000).contains(&limit));
    // Bound the number of distinct orders even in the all-active control.
    // Drop each model before constructing the next one.
    for width in [1024, 16, 1] {
        let n = limit.min(N * width);
        let products = n.div_ceil(width);
        let (ore, waste) = (products, products + 1);
        let demand = |i: usize| (1 + i % 3) as f64;
        let id = |j: usize| u64::MAX - 2 * j as u64;
        let winner = |i: usize| ((i + 1) * width).min(n) - 1;
        let mut data = BalanceModel::from_targets((0..products).map(|i| (i, demand(i))).collect())
            .with_solver(H)
            .with_strict_source(true)
            .with_strict_sink(true);
        data.sources.insert(ore, 2.);
        data.sinks.insert(waste, 1.);
        data.activities.reserve(n);
        for j in 0..n {
            let product = j / width;
            let flows = [(product, 1.), (ore, -2.), (waste, 1.)]
                .into_iter()
                .collect();
            let cost = if j == winner(product) { 1. } else { 2. };
            data.activities.activity(id(j), cost, flows).unwrap();
        }
        let model = Model::new(data).unwrap();
        println!("candidate columns={n} active={products} alternatives={width}");
        // Each decoder consumes its point, including its dense LP values.
        // Solve outside the measurement. The last alternative in every
        // group is uniquely optimal, including a short final group.
        let point = model.solve(None).unwrap();
        heap::enable(true);
        let full = measure("full decode", || model.decode(point));
        heap::enable(false);
        let ProductionSolution::Solved {
            prim,
            sum,
            cost,
            report,
            ..
        } = full
        else {
            panic!("full decode failed")
        };
        let units: f64 = (0..products).map(demand).sum();
        assert_eq!(cost, 6. * units); // 1 process + 2 ore at 2 + 1 disposal
        assert_eq!(prim.len(), n);
        assert_eq!(report.columns.total, n + 2);
        assert_eq!(report.columns.nonzero, products + 2);
        assert!((0..products).all(|i| sum[&i] == demand(i)));
        assert_eq!((sum[&ore], sum[&waste]), (-2. * units, units));
        drop(sum);
        let mut active = Vec::with_capacity(products);
        active.extend(prim.into_iter().filter(|(_, x)| *x != 0.));
        assert!(
            active
                .iter()
                .copied()
                .eq((0..products).map(|i| (id(winner(i)), demand(i))))
        );

        let point = model.solve(None).unwrap();
        heap::enable(true);
        let support = measure("support decode", || model.decode_support(point));
        heap::enable(false);
        let ProductionSolution::Solved {
            prim,
            cost: selected,
            report: stats,
            purchases,
            disposals,
            sum,
            ..
        } = support
        else {
            panic!("support decode failed")
        };
        assert_eq!(selected, cost);
        assert_eq!(stats.columns, report.columns);
        assert!(prim.into_iter().eq(active));
        assert_eq!(sum.len(), products + 2);
        assert!((0..products).all(|i| sum[&i] == demand(i)));
        assert_eq!((sum[&ore], sum[&waste]), (-2. * units, units));
        assert_eq!(purchases.len(), 1);
        assert_eq!(
            (purchases[0].resource, purchases[0].amount),
            (ore, 2. * units)
        );
        assert_eq!(disposals.len(), 1);
        assert_eq!((disposals[0].resource, disposals[0].amount), (waste, units));
    }
}

#[test]
#[ignore = "allocation and timing probe for a closed sparse catalogue"]
fn repeated_target_edits() {
    heap::enable(true);
    // For each product choose among 16 unit-output alternatives with costs
    // 1..16. Four coproduct rows remain nonbinding. Same 5*N nonzeros in
    // the sparse builder, algebraic notation and production adapter.
    let cost = |j: usize| 1. + (j % 16) as f64;
    let build = || {
        let mut m = Matrix::new();
        let xs = (0..N)
            .map(|j| m.column(Bounds::NONNEGATIVE, cost(j)).unwrap())
            .collect::<Vec<_>>();
        let rows = xs
            .chunks_exact(16)
            .map(|r| {
                m.row(Bounds::fixed(1.), r.iter().map(|&x| (x, 1.)))
                    .unwrap()
            })
            .collect::<Vec<_>>();
        for k in 1..=4 {
            m.row(Bounds::NONNEGATIVE, xs.iter().map(|&x| (x, k as f64)))
                .unwrap();
        }
        (m, rows[0])
    };
    let session = EditSession::default();
    let params = measure("direct", || {
        let (m, row) = build();
        m.parameters(H, [row]).unwrap()
    });
    for (i, amount) in [1., 2., 3., 4., 1.].into_iter().enumerate() {
        let label = match i {
            0 => "first",
            1 => "first edit",
            _ => "later edit",
        };
        let point = measure(label, || params.solve(&[amount], Some(&session)).unwrap());
        assert_eq!(point.cost, PRODUCTS as f64 + amount - 1.);
    }
    let study = Study::new(build().0, H).unwrap();
    let point = measure("study", || study.solve(None).unwrap());
    assert_eq!(point.cost, PRODUCTS as f64);

    let algebra = measure("algebra", || {
        let mut vars = ProblemVariables::new();
        let xs = (0..N)
            .map(|_| vars.add(Bounds::NONNEGATIVE))
            .collect::<Vec<_>>();
        let objective = xs
            .iter()
            .enumerate()
            .fold(Expression::default(), |c, (j, &x)| c + cost(j) * x);
        let mut rows = xs
            .chunks_exact(16)
            .map(|r| r.iter().fold(Expression::default(), |s, &x| s + x).eq(1.))
            .collect::<Vec<_>>();
        for k in 1..=4 {
            rows.push(
                xs.iter()
                    .fold(Expression::default(), |s, &x| s + k as f64 * x)
                    .geq(0.),
            );
        }
        vars.minimise(objective, rows).unwrap()
    });
    assert_eq!(algebra.num_rows(), PRODUCTS + 4);
    assert_eq!(algebra.solve(H).unwrap().cost, PRODUCTS as f64);

    // Compare the same five coefficients per column, including the order
    // map in both measurements. Avoid timing an artificial clone. Both
    // builds continue into an independent solve (study and RHS replay).
    let orders = || (0..PRODUCTS).map(|id| (id, 1.)).collect();
    let coefficients = |j: usize| -> Sparse<usize> {
        std::iter::once((j / 16, 1.))
            .chain((1..=4).map(|k| (PRODUCTS + k, k as f64)))
            .collect()
    };
    let data = measure("staged columns", || {
        let columns = (0..N).map(|j| (j, (coefficients(j), cost(j)))).collect();
        BalanceModel::new_simple(orders(), columns).with_solver(H)
    });
    let for_edits = measure("in-place columns", || {
        let mut model = BalanceModel::from_targets(orders()).with_solver(H);
        model.activities.reserve(N);
        for j in 0..N {
            model
                .activities
                .activity(j, cost(j), coefficients(j))
                .unwrap();
        }
        model
    });
    let model = measure("production", || Model::new(data).unwrap());
    let size = model.size();
    assert_eq!((size.variables, size.constraints), (N, PRODUCTS + 4));
    let metric = measure("dense metric", || {
        model.metric(|_, flow| flow.cost, |_, _| 0.).unwrap()
    });
    let point = model.solve(None).unwrap();
    assert_eq!(metric.value(&point), PRODUCTS as f64);
    assert_eq!(point.cost, PRODUCTS as f64);
    drop(model);

    let session = EditSession::default();
    let mut prepared = None;
    let point = measure("production template", || {
        for_edits.solve_and_prepare(Some(&session), |_| {}, Some(&mut prepared))
    });
    assert_eq!(point.get_cost(), Some(PRODUCTS as f64));
    drop(point);
    let prepared = prepared.unwrap();
    let mut rhs = vec![1.; PRODUCTS];
    for (i, amount) in [2., 3., 4., 1.].into_iter().enumerate() {
        rhs[0] = amount;
        let label = if i == 0 { "detach RHS" } else { "reuse RHS" };
        let point = measure(label, || prepared.resolve(&rhs, &session).unwrap());
        let expected = PRODUCTS as f64 + amount - 1.;
        assert_eq!(point.get_cost(), Some(expected));
        assert_eq!(point.get_sum_of(&0), Some(amount));
        assert_eq!(point.get_sum_of(&(PRODUCTS + 4)), Some(4. * expected));
    }
    measure("drop production template", || drop(prepared));
}
