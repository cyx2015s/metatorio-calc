//! A target is a demand row. It is not the LP objective or a prerequisite
//! for having a production obligation.
use metatorio_production::{BalanceModel, ProductionSolution, analysis::Model};
use metatorio_solver::FailureReason;

type Mill = BalanceModel<&'static str, &'static str>;
fn fixed_mill() -> Mill {
    let mut mill = Mill::new_simple(
        Default::default(),
        [(
            "mill",
            ([("ore", -3.), ("waste", 5.)].into_iter().collect(), 4.),
        )]
        .into_iter()
        .collect(),
    )
    .with_sources([("ore", 2.)].into_iter().collect())
    .with_sinks([("waste", 1.)].into_iter().collect())
    .with_strict_source(true)
    .with_strict_sink(true);
    mill.activities.fix(&"mill", Some(2.)).unwrap();
    mill
}

#[test]
fn fixed_operations_bind_both_purchases_and_disposals_without_a_product_order() {
    let result = fixed_mill().solve();
    let ProductionSolution::Solved {
        cost,
        prim,
        purchases,
        disposals,
        ..
    } = result
    else {
        panic!("{result:?}")
    };
    assert!((cost - 30.).abs() < 1e-7);
    assert!((prim["mill"] - 2.).abs() < 1e-7);
    assert_eq!((purchases.len(), disposals.len()), (1, 1));
    assert!((purchases[0].amount - 6.).abs() < 1e-7);
    assert!((disposals[0].amount - 10.).abs() < 1e-7);
}

#[test]
fn a_closed_waste_port_is_infeasible_even_without_a_product_order() {
    let result = fixed_mill().with_sinks(Default::default()).solve();
    assert!(
        matches!(
            &result,
            ProductionSolution::NotSolved {
                reason: FailureReason::Infeasible,
                ..
            }
        ),
        "{result:?}"
    );
}

#[test]
fn replacing_the_purchase_list_does_not_keep_a_hidden_source() {
    let mill = fixed_mill().with_sources([("coal", 0.)].into_iter().collect());
    assert!(!mill.sources.contains_key("ore"));
    assert!(matches!(
        mill.solve(),
        ProductionSolution::NotSolved {
            reason: FailureReason::Infeasible,
            ..
        }
    ));
}

#[test]
fn a_study_can_impose_the_first_obligation_after_loading_the_balances() {
    let mut mill = fixed_mill();
    mill.activities.fix(&"mill", None).unwrap();
    let mut model = Model::new(mill).unwrap();
    assert!(model.data().target.is_empty());
    let use_count = model.metric(|_, _| 1., |_, _| 0.).unwrap();
    model.limit(&use_count, true, 3., None).unwrap();
    let result = model.decode(model.solve(None).unwrap());
    let ProductionSolution::Solved { cost, prim, .. } = result else {
        panic!("{result:?}")
    };
    assert!((cost - 45.).abs() < 1e-7);
    assert!((prim["mill"] - 3.).abs() < 1e-7);
}

#[test]
fn an_unlimited_sale_is_not_mistaken_for_a_missing_order() {
    let model = Mill::new_simple(Default::default(), Default::default())
        .with_sources([("water", 1.)].into_iter().collect())
        .with_sinks([("water", -3.)].into_iter().collect())
        .with_strict_source(true)
        .with_strict_sink(true);
    let result = model.solve();
    assert!(
        matches!(
            &result,
            ProductionSolution::NotSolved {
                reason: FailureReason::Unbounded,
                ..
            }
        ),
        "{result:?}"
    );
}
