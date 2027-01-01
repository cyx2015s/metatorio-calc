#![cfg(feature = "highs")]
use metatorio_production::{ActivityTable, GenerationLimits, Phase, PriceRound, Program, Row};
use metatorio_solver::{Error, LpSolver};

type Key = &'static str;
const DOMAIN: [Key; 2] = ["slow", "fast"];
fn seed() -> ActivityTable<Key, Key> {
    let mut table = ActivityTable::new();
    table.row("part", Row::Equal(1.)).unwrap();
    table
}

fn activity(&key: &Key) -> (Key, f64, [(Key, f64); 1]) {
    (key, if key == "slow" { 4. } else { 1. }, [("part", 1.)])
}

fn alternatives() -> Program<Key, Key> {
    let mut table = seed();
    for step in &DOMAIN {
        let (name, cost, terms) = activity(step);
        table.activity(name, cost, terms).unwrap();
    }
    table.finish().unwrap()
}

type Round<'a> = PriceRound<'a, Key, Key>;

fn first(round: &Round<'_>) -> Result<Vec<usize>, Error> {
    for (i, _) in round.omitted() {
        if round.reduced_cost(i)? < 0. {
            return Ok(vec![i]);
        }
    }
    Ok(Vec::new())
}

#[test]
fn one_policy_works_on_borrowed_alternatives_and_a_reviewed_catalog() {
    let program = alternatives();
    let expected = program.solve(LpSolver::Highs).unwrap();
    let generated = seed()
        .generate_by(&DOMAIN, Default::default(), activity, first)
        .unwrap();
    for plan in [
        program.solve_generated().unwrap(),
        program
            .solve_generated_by(Default::default(), first)
            .unwrap(),
        generated.verify(&program).unwrap(),
    ] {
        assert!(program.owns_plan(&plan));
        assert_eq!(plan.amounts["fast"], 1.);
        assert_eq!(plan.cost, expected.cost);
    }
    // A smaller domain can solve its own problem. It cannot certify a
    // reviewed program if the game silently dropped the cheaper direction.
    let partial = || {
        seed()
            .generate_by(&DOMAIN[..1], Default::default(), activity, first)
            .unwrap()
    };
    assert_eq!(partial().into_values().unwrap().cost, 4.);
    assert!(partial().verify(&program).is_err());
}

fn reject(batch_size: usize, policy: impl Fn(&Round<'_>) -> Result<Vec<usize>, Error>) {
    let limits = GenerationLimits {
        max_passes: 10,
        batch_size,
    };
    let frozen = alternatives()
        .solve_generated_by(limits, &policy)
        .unwrap_err();
    let delayed = seed()
        .generate_by(&DOMAIN, limits, activity, &policy)
        .unwrap_err();
    for failure in [frozen, delayed] {
        assert!(!matches!(failure, Error::Infeasible | Error::Unbounded));
    }
}

#[test]
fn neither_phase_accepts_a_false_certificate_or_illegal_batch() {
    for phase in [Phase::Cost, Phase::Feasibility] {
        reject(2, |r| {
            if r.phase() == phase {
                Ok(Vec::new())
            } else {
                first(r)
            }
        });
    }
    reject(1, |_| Ok(vec![0, 1]));
    reject(2, |_| Ok(vec![0, 0]));
    reject(2, |_| Ok(vec![usize::MAX]));
    reject(2, |_| Ok(vec![0])); // resubmit an already admitted column
}

#[test]
fn plugin_prices_keep_native_row_units_after_equality_subtraction() {
    let d = 2f64.powi(-20);
    let mut table = ActivityTable::new();
    table.row("count", Row::Equal(1.)).unwrap();
    table.row("grade", Row::AtLeast(1. + d / 2.)).unwrap();
    for (i, cost, bonus) in [(0, 0., 0.), (1, 1., d), (2, 4., d / 4.)] {
        table
            .activity(i, cost, [("count", 1.), ("grade", 1. + bonus)])
            .unwrap();
    }
    let program = table.finish().unwrap();
    let mut bid = None;
    let plan = program
        .solve_generated_by(
            GenerationLimits {
                batch_size: 2,
                ..Default::default()
            },
            |r| {
                if r.phase() == Phase::Cost
                    && let Some((i, _)) = r.omitted().find(|(_, k)| **k == 2)
                {
                    let count = r.price(&"count")?;
                    let grade = r.price(&"grade")?;
                    bid = Some((4. - count - (1. + d / 4.) * grade, r.reduced_cost(i)?));
                }
                r.best_by(|k, _| *k as f64)
            },
        )
        .unwrap();
    let (native, quoted) = bid.unwrap();
    assert!((plan.cost - 0.5).abs() < 1e-8);
    assert!((quoted - 3.75).abs() < 1e-8 && (native - quoted).abs() < 1e-8);
}
