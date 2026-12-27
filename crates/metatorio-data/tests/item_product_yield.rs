use metatorio_data::types::{ItemProduct, ProbabilityInfo, Production, SharedProbabilityInfo};

#[test]
fn fixed_amount_keeps_priority_and_extra_item_probabilities() {
    let mut item = ItemProduct {
        amount: Some(2),
        amount_min: Some(40),
        amount_max: Some(80),
        extra_count_fraction: 0.25,
        probability_info: ProbabilityInfo {
            independent_probability: 0.5,
            ..Default::default()
        },
        ..Default::default()
    };
    // Two items with probability 3/8, three with 1/8, one extra alone with 1/8.
    assert_eq!(
        item.normalized_output(),
        Production {
            base: 1.25,
            productivity: 1.25
        }
    );
    item.ignored_by_stats = 1;
    assert_eq!(
        item.normalized_output(),
        Production {
            base: 1.25,
            productivity: 0.625
        }
    );
}

#[test]
fn uniform_integer_yield_matches_enumerating_fixed_amounts() {
    for (min, max) in [
        (0, Some(0)),
        (0, Some(4)),
        (1, Some(2)),
        (2, None),
        (4, Some(2)),
        (4, Some(8)),
        (10, Some(11)),
        (u16::MAX - 2, Some(u16::MAX)),
    ] {
        let end = max.unwrap_or(min).max(min);
        for ignore in [
            None,
            Some(0),
            Some(1),
            Some(3),
            Some(6),
            Some(10),
            Some(u16::MAX),
        ] {
            for p in [0., 0.5, 1.] {
                for extra in [0., 0.25, 0.5, 1.] {
                    for (lo, hi) in [(0., 1.), (0.25, 0.75)] {
                        let range = ItemProduct {
                            amount_min: Some(min),
                            amount_max: max,
                            ignored_by_stats: 1,
                            ignored_by_productivity: ignore,
                            extra_count_fraction: extra,
                            probability_info: ProbabilityInfo {
                                independent_probability: p,
                                shared_probability: SharedProbabilityInfo { min: lo, max: hi },
                            },
                            ..Default::default()
                        };
                        let mut total = Production::default();
                        for n in min..=end {
                            let one = ItemProduct {
                                amount: Some(n),
                                ..range.clone()
                            }
                            .normalized_output();
                            total.base += one.base;
                            total.productivity += one.productivity;
                        }
                        let count = f64::from(end) - f64::from(min) + 1.;
                        let actual = range.normalized_output();
                        for (got, expected) in [
                            (actual.base, total.base / count),
                            (actual.productivity, total.productivity / count),
                        ] {
                            assert!(
                                (got - expected).abs()
                                    <= 8. * f64::EPSILON * expected.abs().max(1.),
                                "{range:?}: {got} != {expected}"
                            );
                        }
                    }
                }
            }
        }
    }
}
