//! Independent tests of the numerical contract. No production keys.
use metatorio_solver::{
    Error, LpSolver,
    matrix::{Bounds as B, Matrix},
    study::Study,
};

fn backends() -> impl Iterator<Item = LpSolver> {
    LpSolver::ALL.into_iter().filter(|s| s.is_available())
}

fn near(x: f64, y: f64) {
    assert!(
        (x - y).abs() <= 1e-6 * x.abs().max(y.abs()).max(1.),
        "{x} != {y}"
    );
}

#[test]
fn same_width_is_not_the_same_coordinate_system() {
    let (mut a, mut b) = (Matrix::new(), Matrix::new());
    let x = a.column(B::NONNEGATIVE, 2.).unwrap();
    let y = b.column(B::NONNEGATIVE, 2.).unwrap();
    assert!(a.row(B::FREE, [(y, 0.)]).is_err());
    assert!(a.row(B::at_most(1.), [(x, 1.), (y, 1.)]).is_err());
    assert_eq!(a.num_rows(), 0);
    let r = a.row(B::fixed(3.), [(x, 1.)]).unwrap();
    let s = b.row(B::fixed(3.), [(y, 1.)]).unwrap();
    let p = Study::new(a, LpSolver::default()).unwrap();
    assert!(p.metric([(y, 2.)]).is_err());
    let result = p.sensitivity().unwrap();
    near(result.price(r).unwrap(), 2.);
    assert_eq!(result.price(s), None);
    assert_eq!(result.reduced(y), None);
    assert_eq!(result.solution().get(y), None);
    assert_eq!(p.binding(s, result.solution()), None);
}

#[test]
fn captured_column_ranges_keep_their_origin_and_extent_when_the_table_grows() {
    let mut model = Matrix::new();
    let _ = model.column(B::fixed(7.), 1.).unwrap();
    let x = model.column(B::fixed(2.), 2.).unwrap();
    let selected = model.column_range(1..2).unwrap();
    let empty = model.column_range(2..2).unwrap();
    assert!(model.column_range(2..x.index()).is_err());
    assert!(model.column_range(1..3).is_err());
    let y = model.column(B::fixed(3.), 3.).unwrap();
    assert!(empty.is_empty());
    assert_eq!(selected.get(0), Some(x));
    assert_eq!(selected.get(1), None);
    assert_eq!(selected.get(usize::MAX), None);
    assert_eq!(selected.iter().collect::<Vec<_>>(), [x]);
    let mut other = Matrix::new();
    for _ in 0..3 {
        other.column(B::fixed(2.), 1.).unwrap();
    }
    let foreign = other.sparse_row();
    let point = other.solve(LpSolver::default()).unwrap();
    assert_eq!(selected.values(&point), None);
    assert_eq!(empty.values(&point), None);
    let study = Study::new(model, LpSolver::default()).unwrap();
    assert!(study.metric_from_row(foreign).is_err());
    let mut row = study.sparse_row();
    let terms = [(y, 1.), (x, 1e16), (x, 1.), (x, -1e16)];
    for (id, value) in terms {
        row.add(id, value).unwrap();
    }
    let point = study.solve(None).unwrap();
    near(selected.values(&point).unwrap()[0], 2.);
    assert!(empty.values(&point).unwrap().is_empty());
    let metric = study.metric_from_row(row).unwrap();
    near(metric.value(&point), 5.);
    near(
        metric.value(&point),
        study.metric(terms).unwrap().value(&point),
    );
}

#[test]
fn parameter_readouts_bind_original_row_signs_and_column_blocks() {
    for solver in backends() {
        let mut m = Matrix::new();
        let a = m.column(B::fixed(1.), 0.).unwrap();
        let x = m.column(B::NONNEGATIVE, 1.).unwrap();
        let y = m.column(B::fixed(2.), 0.).unwrap();
        let middle = m.column_range(1..2).unwrap();
        let all = m.column_range(0..3).unwrap();
        let empty = m.column_range(1..1).unwrap();
        let target = m.row(B::fixed(2.), [(x, 1.)]).unwrap();
        let mut forms = Vec::new();
        for bound in [B::at_least(1.), B::at_most(9.), B::new(1., 9.)] {
            let row = m.row(bound, [(y, 1.), (x, 2.), (a, -1.)]).unwrap();
            forms.push(m.readout(row).unwrap());
        }
        let mut expr = m.sparse_row();
        for (id, value) in [(x, 5.), (y, 1.), (x, -3.), (a, -1.)] {
            expr.add(id, value).unwrap();
        }
        forms.push(m.readout_from_row(expr).unwrap());
        let discarded = m.row(B::FREE, [(x, 1.)]).unwrap();
        assert!(m.readout(discarded).is_err());

        let mut other = Matrix::new();
        let key = other.column(B::fixed(1.), 1.).unwrap();
        let row = other.row(B::fixed(1.), [(key, 1.)]).unwrap();
        let alien = other.readout(row).unwrap();
        let wrong_empty = other.column_range(0..0).unwrap();
        assert!(m.readout(row).is_err());
        assert!(m.readout_from_row(other.sparse_row()).is_err());
        let foreign = other.solve(solver).unwrap();
        let p = m.parameters(solver, [target]).unwrap();
        for rhs in [2., 3., 2.] {
            let point = p.solve(&[rhs], None).unwrap();
            for form in &forms {
                near(p.contribution(form, middle, &point).unwrap(), 2. * rhs);
                near(p.contribution(form, all, &point).unwrap(), 2. * rhs + 1.);
                assert_eq!(p.contribution(form, empty, &point).unwrap(), 0.);
                assert!(p.contribution(form, wrong_empty, &point).is_err());
                assert!(p.contribution(form, empty, &foreign).is_err());
            }
            assert!(p.contribution(&alien, all, &point).is_err());
        }
    }
}

#[test]
fn a_zero_demand_equality_has_a_finite_price_alongside_a_positive_delivery() {
    for solver in backends() {
        let mut m = Matrix::new();
        let x = m.column(B::NONNEGATIVE, 1.).unwrap();
        let y = m.column(B::NONNEGATIVE, 1.).unwrap();
        let delivery = m.row(B::fixed(1.), [(x, 1.)]).unwrap();
        let idle = m.row(B::fixed(0.), [(y, 1.)]).unwrap();
        let study = Study::new(m, solver).unwrap();
        let point = study.sensitivity().unwrap();
        near(point.solution().value(x), 1.);
        near(point.solution().value(y), 0.);
        near(point.solution().cost, 1.);
        near(point.dual_cost(), 1.);
        near(point.price(delivery).unwrap(), 1.);
        // The price at zero is not unique. It must certify the idle column.
        let reduced = point.reduced(y).unwrap();
        assert!(reduced >= -1e-7);
        near(point.price(idle).unwrap() + reduced, 1.);
    }
}

#[cfg(feature = "microlp")]
#[test]
fn an_unconstrained_free_column_is_unbounded_only_when_it_changes_the_objective() {
    for cost in [-1., 0., 1.] {
        let mut m = Matrix::new();
        let free = m.column(B::FREE, cost).unwrap();
        let x = m.column(B::NONNEGATIVE, 1.).unwrap();
        m.row(B::fixed(1.), [(x, 1.)]).unwrap();
        let result = m.solve(LpSolver::Microlp);
        if cost == 0. {
            let point = result.unwrap();
            assert!(point.value(free).is_finite());
            near(point.value(x), 1.);
            near(point.cost, 1.);
            assert_eq!(point.report.columns.total, 2);
        } else {
            assert!(matches!(result, Err(Error::Unbounded)));
        }
    }
}

#[test]
fn bounded_column_price_includes_its_upper_endpoint() {
    for solver in backends() {
        let mut m = Matrix::new();
        let x = m.column(B::new(0., 1.), 1.).unwrap();
        let y = m.column(B::NONNEGATIVE, 4.).unwrap();
        let row = m.row(B::fixed(3.), [(x, 1.), (y, 1.)]).unwrap();
        let point = Study::new(m, solver).unwrap().sensitivity().unwrap();
        near(point.solution().value(x), 1.);
        near(point.solution().value(y), 2.);
        near(point.solution().cost, 9.);
        near(point.dual_cost(), 9.);
        near(point.price(row).unwrap(), 4.);
        near(point.reduced(x).unwrap(), -3.);
        near(point.reduced(y).unwrap(), 0.);
    }
}

#[test]
fn both_sides_of_bands_and_free_and_shifted_columns_have_one_signed_price() {
    for solver in backends() {
        for sign in [-1., 1.] {
            let mut m = Matrix::new();
            m.offset(7.).unwrap();
            let x = m.column(B::FREE, sign * 3.).unwrap();
            let y = m.column(B::at_most(-2.), -4.).unwrap();
            let z = m.column(B::fixed(-3.), -5.).unwrap();
            let q = m.column(B::at_least(-4.), 2.).unwrap();
            let p = m.column(B::new(-2., 5.), 1.).unwrap();
            let band = m.row(B::new(-7., -1.), [(x, 1.), (z, 1.)]).unwrap();
            let free = m.row(B::FREE, [(y, 1.)]).unwrap();
            let inactive = m.row(B::at_least(-1.), []).unwrap();
            let result = Study::new(m, solver).unwrap().sensitivity().unwrap();
            let value = if sign > 0. { -4. } else { 2. };
            for (id, want) in [(x, value), (y, -2.), (z, -3.), (q, -4.), (p, -2.)] {
                near(result.solution().value(id), want);
            }
            near(result.price(band).unwrap(), 3. * sign);
            near(result.price(free).unwrap(), 0.);
            near(result.price(inactive).unwrap(), 0.);
            near(result.reduced(z).unwrap(), -5. - 3. * sign);
            near(
                result.dual_cost(),
                7. + 3. * value * sign + 8. + 15. - 8. - 2.,
            );
            near(result.solution().cost, result.dual_cost());
        }
    }
}

#[test]
fn duplicate_terms_use_compensated_sums_and_bad_rows_are_atomic() {
    let mut m = Matrix::new();
    let x = m.column(B::FREE, 1.).unwrap();
    assert!(m.column(B::fixed(f64::INFINITY), 0.).is_err());
    assert!(m.column(B::FREE, f64::NAN).is_err());
    assert_eq!(m.num_columns(), 1);
    assert!(m.row(B::FREE, [(x, f64::NAN)]).is_err());
    assert!(m.row(B::fixed(0.), [(x, f64::MAX), (x, f64::MAX)]).is_err());
    assert_eq!(m.num_rows(), 0);
    let r = m
        .row(
            B::fixed(2.),
            [(x, 1e32), (x, 1.), (x, 1e16), (x, -1e32), (x, -1e16)],
        )
        .unwrap();
    let point = Study::new(m, LpSolver::default())
        .unwrap()
        .sensitivity()
        .unwrap();
    near(point.solution().value(x), 2.);
    near(point.price(r).unwrap(), 1.);
}

#[test]
fn constants_and_empty_models_have_mathematical_status() {
    for solver in backends() {
        let mut m = Matrix::new();
        m.offset(-4.).unwrap();
        m.row(B::new(0., 2.), []).unwrap();
        near(m.solve(solver).unwrap().cost, -4.);
        let mut m = Matrix::new();
        m.row(B::at_least(1e-90), []).unwrap();
        assert!(matches!(m.solve(solver), Err(Error::Infeasible)));
    }
}

#[test]
fn explicit_parameter_rows_survive_later_limits_and_reordering() {
    use metatorio_solver::EditSession;
    for solver in backends() {
        let mut m = Matrix::new();
        let x = m.column(B::NONNEGATIVE, 1.).unwrap();
        let y = m.column(B::NONNEGATIVE, 3.).unwrap();
        let a = m.row(B::fixed(0.), [(x, 1.)]).unwrap();
        let b = m.row(B::fixed(0.), [(y, 1.)]).unwrap();
        m.row(B::new(1., 7.), [(x, 1.), (y, 1.)]).unwrap();
        let parameters = m.parameters(solver, [b, a]).unwrap();
        let session = EditSession::default();
        let solve = |xs: &[f64]| parameters.solve(xs, Some(&session));
        assert!(solve(&[2.]).is_err());
        assert!(solve(&[2., f64::NAN]).is_err());
        let first = solve(&[1., 2.]).unwrap();
        near(first.cost, 5.);
        assert!(matches!(solve(&[4., 4.]), Err(Error::Infeasible)));
        let second = solve(&[4., 1.]).unwrap();
        near(second.cost, 13.);
        near(second.value(x), 1.);
        near(second.value(y), 4.);
        near(first.value(y), 1.);
    }
}

#[test]
fn duplicate_and_wrong_parameter_slots_are_rejected_before_solve() {
    let setup = || {
        let mut m = Matrix::new();
        let x = m.column(B::NONNEGATIVE, 1.).unwrap();
        let a = m.row(B::fixed(1.), [(x, 1.)]).unwrap();
        let b = m.row(B::at_most(1.), [(x, 1.)]).unwrap();
        (m, a, b)
    };
    let (m, a, _) = setup();
    let solver = LpSolver::default();
    assert!(m.parameters(solver, [a, a]).is_err());
    let (m, _, b) = setup();
    assert!(m.parameters(solver, [b]).is_err());
    let (m, _, _) = setup();
    assert!(m.parameters(solver, [a]).is_err());
}
