use super::*;

#[test]
fn boxed_variables_and_row_intervals_have_different_dual_signs() -> Result<(), Error> {
    // x+y>=3, x<=1 and y-z in [-3,-1]. With positive c, x=1,y=2,z=3.
    let mut lp = Restricted::new();
    lp.set_offset(-7.)?;
    let demand = lp.add_row(Bounds::at_least(3.))?;
    let band = lp.add_row_with(
        Bounds::new(-3., -1.),
        RowOptions {
            unit: 0.5,
            ..Default::default()
        },
    )?;
    let x = lp.add_column(Bounds::new(0., 1.), 1., [(demand, 1.)])?;
    let y = lp.add_column(Bounds::NONNEGATIVE, 4., [(demand, 1.), (band, 1.)])?;
    let z = lp.add_column(Bounds::FREE, 2., [(band, -1.)])?;
    let point = lp.solve_phase2()?;
    assert_eq!(
        (point.value(x)?, point.value(y)?, point.value(z)?),
        (1., 2., 3.)
    );
    assert_eq!(point.cost, 8.);
    let prices = point.prices();
    assert_eq!((prices.get(demand)?, prices.get(band)?), (6., -2.));
    assert_eq!(point.reduced_cost(x)?, -5.);
    assert_eq!(
        point.cost,
        -7. + 3. * prices.get(demand)? - prices.get(band)? + point.reduced_cost(x)?
    );
    // The finite upper bound matters even for a column with no coefficients.
    let bargain = lp.add_column(Bounds::new(0., 2.), -1., [])?;
    assert!(point.value(bargain).is_err());
    assert_eq!(lp.solve_phase2()?.cost, 6.);
    lp.add_column(Bounds::NONNEGATIVE, -1., [])?;
    assert_eq!(lp.solve_phase2().unwrap_err(), Error::Unbounded);
    Ok(())
}

#[test]
fn atomic_appends_check_row_ownership_and_repeated_terms_in_both_phases() -> Result<(), Error> {
    let mut a = Restricted::new();
    let mut b = Restricted::new();
    let row = a.add_row(Bounds::fixed(1.))?;
    let foreign = b.add_row(Bounds::fixed(1.))?;
    let other = b.add_column(Bounds::NONNEGATIVE, 1., [(foreign, 1.)])?;
    let terms = [(row, 1e15), (row, 1.), (row, -1e15)];
    let x = a.add_column(Bounds::NONNEGATIVE, 3., terms)?;
    let old = a.solve_phase2()?;
    assert_eq!(old.value(x)?, 1.);
    assert_eq!(old.prices().reduced_cost(3., terms)?, 0.);
    assert!(old.value(other).is_err());
    assert!(old.prices().get(foreign).is_err());
    for inputs in [
        vec![(row, 1.), (foreign, 0.)],
        vec![(row, f64::NAN)],
        vec![(row, 1e-10)],
    ] {
        assert!(a.add_column(Bounds::NONNEGATIVE, 0., inputs).is_err());
    }
    let mut extra = [(Bounds::fixed(0.), RowOptions::default(), 1.); 2];
    extra[1].2 = 1e-15;
    let err = a
        .add_column_with_rows(Bounds::NONNEGATIVE, 2., [(row, 1.)], &extra)
        .unwrap_err();
    assert!(matches!(err, Error::UnsupportedModel(s) if s.contains("row 2, column 1")));
    assert_eq!(
        (a.num_cols(), a.num_rows(), a.solve_phase2()?.cost),
        (1, 1, 3.)
    );
    let y = a.add_column_with_rows(Bounds::NONNEGATIVE, 2., [(row, 1.)], &extra[..1])?;
    let late = a.row(1).unwrap();
    assert!(old.prices().get(late).is_err());
    assert_eq!(a.solve_phase2()?.value(y)?, 0.);
    a.add_column(Bounds::NONNEGATIVE, 0., [(late, -1.)])?;
    assert_eq!(a.solve_phase2()?.value(y)?, 1.);
    Ok(())
}

#[test]
fn mandatory_signed_column_cannot_be_ignored_in_compact_phase_one() -> Result<(), Error> {
    let mut problem = Restricted::new();
    problem.use_compact_phase_one();
    problem.set_offset(41.)?;
    let row = problem.add_row_with(
        Bounds::at_most(0.),
        RowOptions {
            unit: 8.,
            ..Default::default()
        },
    )?;
    let x = problem.add_column(Bounds::fixed(-3.), 7., [(row, -1.)])?;
    assert_eq!(problem.solve_phase2().unwrap_err(), Error::Infeasible);
    let repair = problem.solve_phase1()?;
    assert_eq!(repair.violation, 3.);
    assert_eq!(repair.prices().phase(), Phase::Feasibility);
    assert_eq!(repair.prices().get(row)?, -1.);
    assert_eq!(repair.prices().reduced_cost(100., [(row, -1.)])?, -1.);
    let y = problem.add_column(Bounds::NONNEGATIVE, 100., [(row, -1.)])?;
    let point = problem.solve_phase2()?;
    assert_eq!(
        (point.value(x)?, point.value(y)?, point.cost),
        (-3., 3., 320.)
    );
    assert_eq!(problem.solve_phase1()?.violation, 0.);
    assert_eq!(problem.solve_phase2()?.cost, 320.);
    Ok(())
}

struct Recipe<'a> {
    calls: &'a mut Vec<Phase>,
    terms: Vec<(RowId, f64)>,
    cost: f64,
}

impl Pricing for Recipe<'_> {
    fn price(&mut self, prices: Prices<'_>, offers: &mut Offers<'_>) -> Result<Coverage, Error> {
        self.calls.push(prices.phase());
        let key = usize::MAX;
        assert!(
            !offers.contains(key),
            "exhausted providers must not be called again"
        );
        if prices.reduced_cost(self.cost, self.terms.iter().copied())? >= 0. {
            return Ok(Coverage::NoImprovement);
        }
        offers.add(
            key,
            Bounds::NONNEGATIVE,
            self.cost,
            self.terms.iter().copied(),
        )?;
        Ok(Coverage::Exhausted)
    }
}

#[test]
fn multiple_independent_oracles_share_duals_and_never_share_keys() -> Result<(), Error> {
    // Only the shipping family can repair demand initially. The production
    // family has *zero* reduced cost in the first repair. Reprice it after
    // inserting transport even though it already certified those first prices.
    let mut lp = Restricted::new();
    lp.use_compact_phase_one();
    let item = lp.add_row(Bounds::fixed(0.))?;
    let target = lp.add_row(Bounds::fixed(1.))?;
    let capacity = lp.add_row(Bounds::at_most(0.5))?;
    let mut log_make = Vec::new();
    let mut log_ship = Vec::new();
    let mut log_direct = Vec::new();
    let mut g = Generation::new(lp);
    let make = g.register(Recipe {
        calls: &mut log_make,
        terms: vec![(item, 1.), (capacity, 1.)],
        cost: 2.,
    });
    let ship = g.register(Recipe {
        calls: &mut log_ship,
        terms: vec![(item, -1.), (target, 1.)],
        cost: 1.,
    });
    let direct = g.register(Recipe {
        calls: &mut log_direct,
        terms: vec![(target, 1.)],
        cost: 9.,
    });
    let out = g.solve_with(GenerationLimits {
        batch_size: 1,
        max_passes: 2,
    })?;
    assert_eq!(out.point.cost, 6.);
    assert_eq!(out.point.prices().get(capacity)?, -6.);
    assert_eq!(out.pricing_passes, 2);
    assert_eq!(log_ship, [Phase::Feasibility]);
    assert_eq!(log_direct, [Phase::Feasibility]);
    assert_eq!(log_make, [Phase::Feasibility, Phase::Cost]);
    for family in [make, ship, direct] {
        let mut columns = out.columns(family)?;
        assert_eq!(columns.len(), 1);
        let (key, id) = columns.next().unwrap();
        assert_eq!(key, usize::MAX);
        assert_eq!(out.point.value(id)?, 0.5);
    }
    Ok(())
}

#[test]
fn no_progress_is_distinct_from_a_certificate_and_a_bad_offer_cannot_be_ignored() {
    enum Action {
        Pending,
        Failure,
        Mandatory,
        Duplicate,
        Cancel,
    }
    impl Pricing for Action {
        fn price(&mut self, _: Prices<'_>, offers: &mut Offers<'_>) -> Result<Coverage, Error> {
            match self {
                Action::Pending => return Ok(Coverage::Pending),
                Action::Failure => return Err(Error::Infeasible),
                Action::Mandatory => {
                    let _ = offers.add(0, Bounds::fixed(1.), 2., []);
                }
                Action::Duplicate => {
                    offers.add(0, Bounds::NONNEGATIVE, 2., [])?;
                    let _ = offers.add(0, Bounds::NONNEGATIVE, 2., []);
                }
                Action::Cancel => crate::control::current_token().unwrap().cancel(),
            }
            Ok(Coverage::Exhausted)
        }
    }
    for action in [
        Action::Pending,
        Action::Failure,
        Action::Mandatory,
        Action::Duplicate,
        Action::Cancel,
    ] {
        let mut g = Generation::new(Restricted::new());
        g.register(action);
        let err = crate::control::CancellationToken::default()
            .scope(|| g.solve())
            .unwrap_err();
        assert!(!matches!(err, Error::Infeasible | Error::Unbounded));
    }
}
