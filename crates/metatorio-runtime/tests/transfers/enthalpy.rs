//! Independent LP oracle. Each ordered pair gets its own direct physical
//! conversions. No reliance on the placement or count of runtime edges.
use super::*;
use metatorio_data::Temperature;
use metatorio_production::{BalanceModel, FailureReason, ProductionSolution};
use metatorio_solver::LpSolver;
use std::collections::BTreeSet;

const LOW: f64 = 0.1;
const HIGH: f64 = 0.9;
const CAPACITY: f64 = 1000.;
type Columns = AIndexMap<ExpandedVarId, (Flow, f64)>;

fn fluid(lo: f64, hi: f64) -> DualVar {
    DualVar::Fluid {
        name: "steam".into(),
        temperature: Temperature::range([lo, hi]).unwrap(),
    }
}
fn point(t: f64) -> DualVar {
    fluid(t, t)
}
fn any_heat() -> DualVar {
    DualVar::FluidHeat {
        filter: String::new(),
    }
}
fn catalog() -> PrototypeStore {
    PrototypeStore::load(&json!({"fluid":{"steam":{
        "default_temperature":LOW, "max_temperature":HIGH,"heat_capacity":"1kJ"
    }}}))
    .unwrap()
}

fn oracle(targets: &Flow, sources: &Flow) -> Columns {
    let ports: BTreeSet<_> = targets
        .keys()
        .chain(sources.keys())
        .filter_map(|key| match key {
            DualVar::Fluid { temperature, .. } => Some(*temperature),
            _ => None,
        })
        .collect();
    let mut columns = Columns::default();
    let mut edge = |from, to, watts| {
        let mut row = Flow::from_iter([(from, -1.), (to, 1.)]);
        if watts > 0. {
            row.insert(heat(), watts);
        }
        columns.insert(ExpandedVarId::Conversion(columns.len()), (row, 0.));
    };
    for &[a, b] in &ports {
        let (a, b) = (a.degrees(), b.degrees());
        for &[x, y] in &ports {
            let (x, y) = (x.degrees(), y.degrees());
            if (a, b) == (x, y) {
                continue;
            }
            if a != b {
                // Knowing only an interval never yields an exact point or heat.
                if x <= a && b <= y {
                    edge(fluid(a, b), fluid(x, y), 0.);
                }
                continue;
            }
            // A singleton destination is ordinary exact-to-exact cooling.
            // Otherwise all attainable releases form the convex hull of
            // the two physical endpoints, including zero when a lies inside.
            let cold = x.max(LOW);
            let warm = y.min(HIGH).min(a);
            if cold <= warm {
                edge(point(a), fluid(x, y), CAPACITY * (a - cold));
                if warm != cold {
                    edge(point(a), fluid(x, y), CAPACITY * (a - warm));
                }
            }
        }
    }
    edge(heat(), any_heat(), 0.);
    columns
}

fn costs(
    store: &PrototypeStore,
    targets: &Flow,
    sources: &Flow,
    strict: bool,
) -> (Option<f64>, Option<f64>) {
    let solve = |columns| match BalanceModel::new_simple(targets.clone(), columns)
        .with_sources(sources.clone())
        .with_solver(LpSolver::Highs)
        .with_strict_source(true)
        .with_strict_sink(strict)
        .solve()
    {
        ProductionSolution::Solved { cost, .. } => Some(cost),
        ProductionSolution::NotSolved {
            reason: FailureReason::Infeasible,
            ..
        } => None,
        other => panic!("unexpected solver status {other:?}"),
    };
    let mut generated = Columns::default();
    add_conversion_flows(&mut generated, store, targets, sources);
    (solve(oracle(targets, sources)), solve(generated))
}

fn equal(a: Option<f64>, b: Option<f64>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(x), Some(y)) => (x - y).abs() < 1e-8,
        _ => false,
    }
}

#[test]
fn strict_enthalpy_envelope_includes_both_endpoints_and_no_more() {
    let store = catalog();
    let mut mismatches = Vec::new();
    for (hot, range, duties) in [
        (
            0.9,
            (0.2, 0.3),
            &[
                (599., false),
                (600., true),
                (647., true),
                (700., true),
                (701., false),
            ][..],
        ),
        // Accept the source directly or cool it to the physical minimum.
        (
            0.9,
            (-10., 1.),
            &[(0., true), (400., true), (800., true), (801., false)],
        ),
        (
            0.6,
            (0.4, 0.9),
            &[(0., true), (25., true), (200., true), (201., false)],
        ),
        (0.1, (0.1, 0.4), &[(0., true), (1., false)]),
        (0.1, (0.2, 0.4), &[(0., false)]),
    ] {
        let sources = Flow::from_iter([(point(hot), 3.)]);
        for &(watts, feasible) in duties {
            // No named heat port outside the cooling graph, no spare
            // commodity allowed to absorb unreported heat.
            let targets = Flow::from_iter([(fluid(range.0, range.1), 1.), (any_heat(), watts)]);
            let (reference, actual) = costs(&store, &targets, &sources, true);
            assert!(
                equal(reference, feasible.then_some(3.)),
                "oracle: {targets:?} {reference:?}"
            );
            if !equal(reference, actual) {
                mismatches.push((hot, range, watts, reference, actual));
            }
        }
    }
    assert!(
        mismatches.is_empty(),
        "(source, inlet, watts, expected, actual): {mismatches:?}"
    );
}

#[test]
fn an_interval_can_widen_but_cannot_be_separated_or_cooled() {
    let store = catalog();
    let sources = Flow::from_iter([(fluid(0.4, 0.6), 3.)]);
    for (port, watts, expected) in [
        (fluid(0.1, 0.9), 0., Some(3.)),
        (fluid(0.1, 0.9), 25., None),
        (fluid(0.5, 0.9), 0., None),
        (point(0.4), 0., None),
        (point(0.1), 300., None),
    ] {
        let targets = Flow::from_iter([(port, 1.), (heat(), watts)]);
        let (reference, actual) = costs(&store, &targets, &sources, true);
        assert!(
            equal(reference, expected) && equal(actual, reference),
            "{targets:?}: {expected:?} {reference:?} {actual:?}"
        );
    }
}

#[test]
fn multiple_prices_and_windows_match_the_all_pairs_oracle() {
    let store = catalog();
    // For the first window, cheap fuel yields at most 200 W per unit,
    // expensive fuel at most 700 W. At 450 W buy exactly half of each.
    let sources = Flow::from_iter([(point(0.9), 6.), (point(0.4), 1.)]);
    let mut mismatch = Vec::new();
    let mut feasible = 0;
    let mut infeasible = 0;
    for coupled in [false, true] {
        for strict in [false, true] {
            for watts in [0., 200., 450., 700., 950., 1600.] {
                let mut targets = Flow::from_iter([(fluid(0.2, 0.3), 1.), (heat(), watts)]);
                if coupled {
                    targets.extend([
                        (fluid(0.45, 0.55), 1.),
                        (fluid(0.1, 0.8), 0.25),
                        (point(0.35), 0.5),
                    ]);
                }
                let (expected, actual) = costs(&store, &targets, &sources, strict);
                if !coupled && strict && watts == 450. {
                    assert!(equal(expected, Some(3.5)));
                }
                if expected.is_some() {
                    feasible += 1;
                } else {
                    infeasible += 1;
                }
                if !equal(expected, actual) {
                    mismatch.push((coupled, strict, watts, expected, actual));
                }
            }
        }
    }
    assert!(feasible >= 10 && infeasible >= 5, "{feasible}/{infeasible}");
    assert!(
        mismatch.is_empty(),
        "(coupled, strict, watts, expected, actual): {mismatch:?}"
    );
}
