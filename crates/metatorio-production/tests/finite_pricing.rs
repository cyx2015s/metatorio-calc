#![cfg(feature = "highs")]
use metatorio_production::{ActivityTable, GenerationLimits, Phase, PriceRound, Program, Row};
use metatorio_solver::{Error, LpSolver};

fn alternatives() -> Program<&'static str, &'static str> {
    let mut b = ActivityTable::new();
    b.row("part", Row::Equal(1.)).unwrap();
    b.activity("slow", 4., [("part", 1.)]).unwrap();
    b.activity("fast", 1., [("part", 1.)]).unwrap();
    b.finish().unwrap()
}

fn first(round: &PriceRound<'_, &'static str, &'static str>) -> Result<Vec<usize>, Error> {
    for (i, _) in round.omitted() {
        if round.reduced_cost(i)? < 0. {
            return Ok(vec![i]);
        }
    }
    Ok(Vec::new())
}

#[test]
fn custom_search_covers_both_phases_and_matches_reference() {
    let p = alternatives();
    let mut chosen = Vec::new();
    let plan = p
        .solve_generated_by(GenerationLimits::default(), |r| {
            let keys = first(r)?;
            for key in &keys {
                chosen.push((r.phase(), *key));
            }
            Ok(keys)
        })
        .unwrap();
    assert_eq!(chosen, [(Phase::Feasibility, 0), (Phase::Cost, 1)]);
    assert_eq!(plan.cost, 1.);
    assert_eq!(plan.cost, p.solve(LpSolver::Highs).unwrap().cost);
    assert_eq!(plan.cost, p.solve_generated().unwrap().cost);
}

#[test]
fn empty_batch_is_not_an_unchecked_completeness_claim() {
    for fail_phase in [Phase::Cost, Phase::Feasibility] {
        let error = alternatives()
            .solve_generated_by(GenerationLimits::default(), |r| {
                if r.phase() == fail_phase {
                    Ok(Vec::new())
                } else {
                    first(r)
                }
            })
            .err()
            .unwrap();
        assert!(error.to_string().contains("missed an improving"), "{error}");
    }
}

#[test]
fn bad_keys_and_admission_overflow_are_rejected() {
    let p = alternatives();
    for (batch, keys, reason) in [
        (1, vec![0, 1], "exceeds limit"),
        (2, vec![0, 0], "duplicate"),
        (2, vec![2], "outside"),
    ] {
        let error = p
            .solve_generated_by(
                GenerationLimits {
                    max_passes: 10,
                    batch_size: batch,
                },
                |_| Ok(keys.clone()),
            )
            .err()
            .unwrap();
        assert!(error.to_string().contains(reason), "{error}");
    }
    let error = p
        .solve_generated_by(GenerationLimits::default(), |_| Ok(vec![0]))
        .err()
        .unwrap();
    assert!(error.to_string().contains("outside"), "{error}");
}
