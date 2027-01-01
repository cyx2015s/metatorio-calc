#![cfg(feature = "highs")]

use metatorio_production::{ActivityTable, Program, Replay, Row};
use metatorio_solver::{
    master::{Generated, Generation, Restricted},
    matrix::{Bounds, ColumnId, RowId},
};

fn finite(cheaper: f64, bound: Row) -> Program<&'static str, &'static str> {
    let mut builder = ActivityTable::new();
    builder.row("demand", bound).unwrap();
    builder.activity("base", 3., [("demand", 1.)]).unwrap();
    builder
        .activity("extra", cheaper, [("demand", 1.)])
        .unwrap();
    builder.finish().unwrap()
}

fn restricted() -> (Generated, RowId, ColumnId) {
    let mut master = Restricted::new();
    let row = master.add_row(Bounds::at_least(2.)).unwrap();
    let column = master
        .add_column(Bounds::NONNEGATIVE, 3., [(row, 1.)])
        .unwrap();
    (Generation::new(master).solve().unwrap(), row, column)
}

#[test]
fn circulation_cannot_pay_for_an_unmet_native_order() {
    let mut lp = Restricted::new();
    let row = lp.add_row(Bounds::fixed(0.)).unwrap();
    let buy = lp.add_column(Bounds::fixed(1.), 0., [(row, 1e9)]).unwrap();
    let use_it = lp.add_column(Bounds::fixed(1.), 0., [(row, -1e9)]).unwrap();
    let run = Generation::new(lp).solve().unwrap();
    // This exact zero is valid only for the first order. Even a zero
    // objective and a matching dual cannot certify the second one.
    for target in [0., 1e-10] {
        let bound = Row::Equal(target);
        let mut catalog = ActivityTable::new();
        catalog.row(0, bound).unwrap();
        let mut replay = Replay::new(&run);
        for (key, column, rate) in [(0, buy, 1e9), (1, use_it, -1e9)] {
            catalog.activity(key, 0., [(0, rate)]).unwrap();
            replay
                .activity(column, || (key, 0., [(row, rate)]))
                .unwrap();
        }
        let p = catalog.finish().unwrap();
        let full = p.verify_generated(&run, [(0, row)], [(0, buy), (1, use_it)]);
        assert_eq!(full.is_ok(), target == 0.);
        assert_eq!(replay.finish([(0, row, bound)]).is_ok(), target == 0.);
    }
}

#[test]
fn an_optimal_master_must_also_be_optimal_for_the_claimed_catalog() {
    let (mut run, row, column) = restricted();
    let rows = [("demand", row)];
    let submitted = [("base", column)];
    let p = finite(4., Row::AtLeast(2.));
    let plan = p.verify_generated(&run, rows, submitted).unwrap();
    assert!(p.owns_plan(&plan));
    assert_eq!(plan.amounts["base"], 2.);
    assert_eq!(plan.submitted, 1);
    assert_eq!(plan.cost, 6.);
    let cheaper = finite(1., Row::AtLeast(2.));
    assert!(!cheaper.owns_plan(&plan));
    let error = cheaper.verify_generated(&run, rows, submitted).unwrap_err();
    assert!(
        error.to_string().contains("negative reduced cost"),
        "{error}"
    );
    for bound in [Row::AtLeast(3.), Row::AtLeast(1.), Row::AtMost(2.)] {
        assert!(
            finite(4., bound)
                .verify_generated(&run, rows, submitted)
                .is_err(),
            "{bound:?}"
        );
    }
    run.point.cost = 5.;
    assert!(p.verify_generated(&run, rows, submitted).is_err());
}

#[test]
fn no_aliases_unknown_keys_foreign_handles_or_partial_maps() {
    let p = finite(4., Row::AtLeast(2.));
    let (run, row, col) = restricted();
    let (_, wrong_row, wrong_col) = restricted();
    let rows = vec![("demand", row)];
    let cols = vec![("base", col)];
    for mapping in [
        vec![],
        vec![("other", row)],
        vec![("demand", wrong_row)],
        rows.repeat(2),
    ] {
        assert!(p.verify_generated(&run, mapping, cols.clone()).is_err());
    }
    for mapping in [
        vec![],
        vec![("other", col)],
        vec![("base", wrong_col)],
        cols.repeat(2),
        vec![("base", col), ("extra", col)],
    ] {
        assert!(p.verify_generated(&run, rows.clone(), mapping).is_err());
    }
}

#[test]
fn keys_define_the_correspondence_and_it_is_in_original_units() {
    let mut builder = ActivityTable::new();
    builder.row(0, Row::Equal(2.)).unwrap();
    builder.row(1, Row::AtLeast(2. + 1e-6)).unwrap();
    builder.activity(0, 3., [(0, 1.), (1, 1. + 1e-6)]).unwrap();
    builder.activity(1, 1., [(0, 1.), (1, 1.)]).unwrap();
    let p = builder.finish().unwrap();
    let mut lp = Restricted::new();
    let r1 = lp.add_row(Bounds::at_least(2. + 1e-6)).unwrap();
    let r0 = lp.add_row(Bounds::fixed(2.)).unwrap();
    let c1 = lp
        .add_column(Bounds::NONNEGATIVE, 1., [(r0, 1.), (r1, 1.)])
        .unwrap();
    let c0 = lp
        .add_column(Bounds::NONNEGATIVE, 3., [(r0, 1.), (r1, 1. + 1e-6)])
        .unwrap();
    let run = Generation::new(lp).solve().unwrap();
    let plan = p
        .verify_generated(&run, [(1, r1), (0, r0)], [(1, c1), (0, c0)])
        .unwrap();
    assert!((plan.cost - 4.).abs() < 1e-7);
    assert!(
        p.verify_generated(&run, [(1, r0), (0, r1)], [(0, c0), (1, c1)])
            .is_err()
    );
}
