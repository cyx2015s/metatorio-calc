//! An affine shift of either observable is unrelated to a tolerance
//! defined on endpoint spans. Use a simplex with a known lower hull.
use metatorio_solver::{
    LpSolver,
    matrix::{Bounds, Matrix},
    study::{Frontier, FrontierOptions, Study},
};

fn envelope(points: &[(f64, f64)], x0: f64, y0: f64, options: FrontierOptions) -> Frontier {
    let mut matrix = Matrix::new();
    let mut columns = Vec::new();
    for &(x, _) in points {
        columns.push(matrix.column(Bounds::NONNEGATIVE, x0 + x).unwrap());
    }
    matrix
        .row(Bounds::fixed(1.), columns.iter().map(|&c| (c, 1.)))
        .unwrap();
    let model = Study::new(matrix, LpSolver::default()).unwrap();
    let y = model
        .metric(columns.iter().zip(points).map(|(&c, &(_, y))| (c, y0 + y)))
        .unwrap();
    let mut solves = 0;
    let result = model
        .frontier(&model.cost(), &y, options, |n, total| {
            solves += 1;
            assert_eq!((n, total), (solves, options.budget));
            assert!(solves <= total);
        })
        .unwrap();
    assert_eq!(result.solves, solves);
    for p in &result.points {
        assert!((p.x - p.solution.cost).abs() < 1e-6);
        assert!((p.y - y.value(&p.solution)).abs() < 1e-6);
    }
    result
}

fn shifted(expected: &[(f64, f64)], coordinates: &[(f64, f64)]) {
    let options = FrontierOptions {
        tolerance: 0.02,
        budget: 24,
    };
    for (x0, y0) in [(0., 0.), (100., 0.), (0., -1000.), (-100., 1000.)] {
        let answer = envelope(coordinates, x0, y0, options);
        let values: Vec<_> = answer.points.iter().map(|p| (p.x - x0, p.y - y0)).collect();
        assert_eq!(answer.pending, 0);
        assert_eq!(
            values.len(),
            expected.len(),
            "origin ({x0},{y0}), got {values:?}"
        );
        for (&(a, b), &(x, y)) in values.iter().zip(expected) {
            assert!(
                (a - x).abs().max((b - y).abs()) < 1e-6,
                "origin ({x0},{y0}): {values:?}"
            );
        }
    }
}

#[test]
fn an_unavoidable_cost_does_not_hide_a_real_tradeoff() {
    let endpoints = [(0., 10.), (1., 0.)];
    shifted(&endpoints, &endpoints);
}

#[test]
fn support_certification_and_interior_vertices_ignore_the_choice_of_origin() {
    let points = [(0., 10.), (0.5, 2.), (1., 0.)];
    shifted(
        &points,
        &[points[0], points[2], (0.5, 8.), points[1], (1., 12.)],
    );
    let unprobed = envelope(
        &points,
        100.,
        1000.,
        FrontierOptions {
            tolerance: 0.02,
            budget: 4,
        },
    );
    assert_eq!(unprobed.points.len(), 2);
    assert_eq!(
        unprobed.pending, 1,
        "the endpoint solves do not certify their chord"
    );
}

#[test]
fn a_genuinely_flat_axis_retains_only_the_undominated_tie_break() {
    shifted(&[(0., 0.)], &[(0., 10.), (0., 0.)]);
    shifted(&[(0., 0.)], &[(1., 0.), (0., 0.)]);
    shifted(&[(0., 0.)], &[(1., 1.), (0., 0.)]);
}

#[test]
fn the_callers_work_limit_is_independent_of_the_interactive_host() {
    let endpoints = [(0., 10.), (1., 0.)];
    for tolerance in [1e-12, 0.1] {
        let result = envelope(
            &endpoints,
            100.,
            1000.,
            FrontierOptions {
                tolerance,
                budget: 1024,
            },
        );
        assert_eq!(result.points.len(), 2);
        assert_eq!(result.pending, 0);
        assert_eq!(result.solves, 5);
    }
}
