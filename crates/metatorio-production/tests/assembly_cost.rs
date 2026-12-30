//! cargo test -p metatorio-production --no-default-features --features highs --test assembly_cost -- --ignored --nocapture --test-threads=1
//!
//! The counter belongs to this benchmark executable only. It measures Rust
//! allocation requests, including the edit worker, counting each realloc at
//! its requested size. The template release measurement counts just the
//! layouts freed during its drop, after the worker has edited its own copy.
//! Neither measures peak memory or native HiGHS heaps.
#![cfg(feature = "highs")]

use metatorio_production::{BalanceModel, FlowSpec, analysis::Model};
use metatorio_solver::{
    EditSession, LpSolver, Sparse,
    lp_model::{Expression, ProblemVariables},
    matrix::{Bounds, Matrix},
    study::Study,
};
use std::{
    alloc::{GlobalAlloc, Layout, System},
    sync::atomic::{AtomicUsize, Ordering::Relaxed},
    time::Instant,
};

static COUNT: AtomicUsize = AtomicUsize::new(0);
static BYTES: AtomicUsize = AtomicUsize::new(0);
static RELEASED: AtomicUsize = AtomicUsize::new(0);

struct Counter;
#[global_allocator]
static ALLOCATOR: Counter = Counter;

// SAFETY: forward every allocation and deallocation, including its original
// pointer and layout, unchanged to System. The counters cannot allocate.
unsafe impl GlobalAlloc for Counter {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        COUNT.fetch_add(1, Relaxed);
        BYTES.fetch_add(layout.size(), Relaxed);
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, p: *mut u8, layout: Layout) {
        RELEASED.fetch_add(layout.size(), Relaxed);
        unsafe { System.dealloc(p, layout) }
    }
    unsafe fn realloc(&self, p: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        COUNT.fetch_add(1, Relaxed);
        BYTES.fetch_add(size, Relaxed);
        unsafe { System.realloc(p, layout, size) }
    }
}

fn measure<T>(label: &str, task: impl FnOnce() -> T) -> T {
    let (count, bytes) = (COUNT.load(Relaxed), BYTES.load(Relaxed));
    let start = Instant::now();
    let result = task();
    let elapsed = start.elapsed();
    let (count, bytes) = (COUNT.load(Relaxed) - count, BYTES.load(Relaxed) - bytes);
    println!("{label}: {elapsed:?} requests={count} cumulative_bytes={bytes}");
    result
}

const N: usize = 48_000;
const PRODUCTS: usize = N / 16;
const H: LpSolver = LpSolver::Highs;

#[test]
#[ignore = "allocation and timing probe for a closed sparse catalogue"]
fn repeated_target_edits() {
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
        model
            .flows
            .extend((0..N).map(|j| (j, FlowSpec::variable(coefficients(j), cost(j)))));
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
    let before = RELEASED.load(Relaxed);
    drop(prepared);
    let freed = RELEASED.load(Relaxed) - before;
    println!("drop production template: released_bytes={freed}");
}
