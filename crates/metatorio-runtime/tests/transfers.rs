//! A direct all-pairs oracle for the continuous cooling graph.
//! It has no recipe, plant, machine or search dependency.
use metatorio_core::{DualVar, Flow};
use metatorio_data::store::PrototypeStore;
#[cfg(feature = "highs")]
use metatorio_runtime::solve::ExpandedVarId;
use metatorio_runtime::solve::add_conversion_flows;
use metatorio_solver::AIndexMap;
use serde_json::json;

fn store() -> PrototypeStore {
    PrototypeStore::load(&json!({"fluid":{
        "steam":{"default_temperature":15,"max_temperature":5000,"heat_capacity":"200J"}
    }}))
    .unwrap()
}

fn steam(grade: i32) -> DualVar {
    DualVar::Fluid {
        name: "steam".into(),
        temperature: [grade.into(); 2],
    }
}

fn heat() -> DualVar {
    DualVar::FluidHeat {
        filter: "steam".into(),
    }
}

#[test]
fn many_fixed_grades_take_linear_space() {
    const N: i32 = 320;
    let store = store();
    let target = (0..N).map(|i| (steam(i + 20), 0.)).collect();
    let mut columns = AIndexMap::default();
    let t = std::time::Instant::now();
    add_conversion_flows(&mut columns, &store, &target, &Flow::default());
    let elapsed = t.elapsed();
    eprintln!(
        "{N} grades, {} edges, {} coefficients in {elapsed:?}",
        columns.len(),
        columns.values().map(|(f, _)| f.len()).sum::<usize>()
    );
    assert_eq!(columns.len(), (N - 1) as usize);
    assert!(
        columns
            .values()
            .all(|(f, c)| *c == 0. && f.len() == 3 && f[&heat()] == 200.)
    );
}

#[test]
fn every_direct_edge_factors_through_observed_temperatures_with_identical_heat() {
    let store = store();
    let grades = [15, 27, 91, 100, 165, 221, 413, 511, 4900];
    // Scramble insertion order and split endpoints between inputs and targets.
    let target = grades.iter().step_by(2).map(|&t| (steam(t), 0.)).collect();
    let sources = grades
        .iter()
        .rev()
        .skip(1)
        .step_by(2)
        .map(|&t| (steam(t), 1.))
        .collect();
    let mut columns = AIndexMap::default();
    add_conversion_flows(&mut columns, &store, &target, &sources);
    for (i, &from) in grades.iter().enumerate() {
        let mut coefficients = Flow::default();
        for j in (0..i).rev() {
            let edge = columns
                .values()
                .map(|(f, _)| f)
                .find(|f| {
                    f.get(&steam(grades[j + 1])) == Some(&-1.)
                        && f.get(&steam(grades[j])) == Some(&1.)
                })
                .unwrap();
            for (k, &v) in edge {
                *coefficients.entry(k.clone()).or_default() += v;
            }
            coefficients.retain(|_, v| *v != 0.);
            assert_eq!(coefficients.len(), 3);
            assert_eq!(coefficients[&steam(from)], -1.);
            assert_eq!(coefficients[&steam(grades[j])], 1.);
            assert_eq!(coefficients[&heat()], 200. * f64::from(from - grades[j]));
        }
    }
}

#[cfg(feature = "highs")]
#[test]
fn path_and_complete_graph_agree_on_prices_and_infeasibility() {
    use metatorio_production::{BalanceModel, ProductionSolution};
    use metatorio_solver::LpSolver;
    let store = store();
    let grades = [15, 50, 165, 201, 500];
    let mut complete = AIndexMap::default();
    for &a in &grades {
        for &b in &grades {
            if a > b {
                let key = ExpandedVarId::Conversion(complete.len());
                complete.insert(
                    key,
                    (
                        [
                            (steam(a), -1.),
                            (steam(b), 1.),
                            (heat(), 200. * f64::from(a - b)),
                        ]
                        .into_iter()
                        .collect::<Flow>(),
                        0.,
                    ),
                );
            }
        }
    }
    // A named heat port may also feed the unnamed receiving balance.
    // In an open model excess heat can therefore leave through that port.
    complete.insert(
        ExpandedVarId::Conversion(complete.len()),
        (
            [
                (heat(), -1.),
                (
                    DualVar::FluidHeat {
                        filter: String::new(),
                    },
                    1.,
                ),
            ]
            .into_iter()
            .collect(),
            0.,
        ),
    );
    let mut feasible = 0;
    let mut infeasible = 0;
    for strict in [false, true] {
        for grade in grades {
            for wanted in [0., 123., 8500., 48000., 97000., 120000.] {
                let mut targets: Flow = grades.iter().map(|&t| (steam(t), 0.)).collect();
                targets[&steam(grade)] = 1.;
                targets.insert(heat(), wanted);
                let sources = [
                    (steam(15), 1.),
                    (steam(165), 2.),
                    (steam(201), 5.),
                    (steam(500), 11.),
                ]
                .into_iter()
                .collect::<Flow>();
                let mut sparse = AIndexMap::default();
                add_conversion_flows(&mut sparse, &store, &targets, &sources);
                let solve = |flows| match BalanceModel::new_simple(targets.clone(), flows)
                    .with_sources(sources.clone())
                    .with_solver(LpSolver::Highs)
                    .with_strict_source(true)
                    .with_strict_sink(strict)
                    .solve()
                {
                    ProductionSolution::Solved { cost, .. } => Some(cost),
                    ProductionSolution::NotSolved { .. } => None,
                };
                let expected = solve(complete.clone());
                let actual = solve(sparse);
                match (expected, actual) {
                    (Some(x), Some(y)) => {
                        assert!((x - y).abs() < 1e-8);
                        feasible += 1;
                    }
                    (None, None) => infeasible += 1,
                    pair => panic!("strict={strict} grade={grade} heat={wanted}: {pair:?}"),
                }
            }
        }
    }
    assert!(feasible > 10 && infeasible > 10, "{feasible}, {infeasible}");
}

#[cfg(feature = "highs")]
#[path = "transfers/enthalpy.rs"]
mod enthalpy;
