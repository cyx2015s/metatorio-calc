//! Corrupt private trial copies. A caller cannot modify a captured public
//! snapshot, but a failure in an internal transform must still fail closed.
use super::*;
use crate::{
    ExternalInputId, TargetExpression, TargetExpressionId, TargetTerm, TargetTermId,
    analysis::AnalysisSnapshot,
    document::{ExternalInput, LocatedExternalInput, LocatedTargetExpression, LocatedTargetTerm},
};
use metatorio_core::{DualVar, LocatedDualVar, Location};

fn space(flow: DualVar) -> LocatedDualVar {
    LocatedDualVar::new(Location::space(), flow)
}

fn snapshots() -> (SolveSnapshot, UniverseSnapshot) {
    let rt = runtime();
    (
        rt.solve_snapshot_inputs(P, F).unwrap(),
        rt.universe_snapshot_inputs(P, U).unwrap(),
    )
}

fn reject(f: SolveSnapshot, u: UniverseSnapshot, code: &str) {
    for error in [
        crate::solve_snapshot(&f).unwrap_err(),
        u.solve().unwrap_err(),
        #[cfg(feature = "highs")]
        crate::column_gen::solve_autoplan_column_gen(&f, |_, _| {}).unwrap_err(),
        #[cfg(feature = "highs")]
        crate::column_gen::solve_universe_autoplan_column_gen(&u, |_, _| {}).unwrap_err(),
        AnalysisSnapshot::Factory(f).plan(|_| {}).unwrap_err(),
        AnalysisSnapshot::Universe(u).plan(|_| {}).unwrap_err(),
    ] {
        let diagnostic = crate::Diagnostic::from(error);
        assert_eq!(diagnostic.code, code, "{diagnostic:?}");
    }
}

#[test]
fn forged_snapshots_cannot_bypass_the_unique_price_rule() {
    let (mut f, mut u) = snapshots();
    for (id, flow, penalty) in [(8, DualVar::heat(), 2.0), (9, DualVar::heat_supply(), 3.0)] {
        f.frame.external_inputs.push(ExternalInput {
            id: ExternalInputId(id),
            flow: flow.clone(),
            penalty,
        });
        u.frame.external_inputs.push(LocatedExternalInput {
            id: ExternalInputId(id),
            flow: space(flow),
            penalty,
        });
    }
    reject(f, u, "duplicate-external-price");
}

#[test]
fn a_bad_price_fails_before_either_book_is_exposed() {
    for candidates in [false, true] {
        let (mut f, mut u) = snapshots();
        for id in [ExternalInputId(8), ExternalInputId(9)] {
            f.frame.external_inputs.push(ExternalInput {
                id,
                flow: DualVar::electricity(),
                penalty: 2.,
            });
            u.frame.external_inputs.push(LocatedExternalInput {
                id,
                flow: space(DualVar::electricity()),
                penalty: 2.,
            });
        }
        for s in [AnalysisSnapshot::Factory(f), AnalysisSnapshot::Universe(u)] {
            let err = if candidates {
                s.candidate_recipe_prices(|_, _| {})
            } else {
                s.recipe_quotes(|_, _| {})
            }
            .err()
            .expect("duplicate price");
            assert_eq!(
                crate::Diagnostic::from(err).code,
                "duplicate-external-price"
            );
        }
    }
}

#[test]
fn solver_and_planning_reject_duplicate_expression_flows() {
    let (mut f, mut u) = snapshots();
    let id = TargetExpressionId(6);
    f.frame.target_expressions.push(TargetExpression {
        id,
        constant: 6.,
        terms: [8, 9]
            .map(|i| TargetTerm {
                id: TargetTermId(i),
                flow: DualVar::electricity(),
                coefficient: 1.,
            })
            .into(),
    });
    u.frame.target_expressions.push(LocatedTargetExpression {
        id,
        constant: 6.,
        terms: [8, 9]
            .map(|i| LocatedTargetTerm {
                id: TargetTermId(i),
                flow: space(DualVar::electricity()),
                coefficient: 1.,
            })
            .into(),
    });
    reject(f, u, "duplicate-expression-flow");
}
