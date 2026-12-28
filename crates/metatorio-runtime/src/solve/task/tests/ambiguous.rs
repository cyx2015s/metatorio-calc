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
    LocatedDualVar::new(Location::Space, flow)
}

fn snapshots() -> (SolveSnapshot, UniverseSnapshot) {
    let rt = runtime();
    (
        rt.solve_snapshot_inputs(P, F).unwrap(),
        rt.universe_snapshot_inputs(P, U).unwrap(),
    )
}

fn reject(f: SolveSnapshot, u: UniverseSnapshot, reason: &str) {
    for error in [
        crate::solve_snapshot(&f).unwrap_err().to_string(),
        f.plan(|_| {}).unwrap_err().to_string(),
        u.solve_with(&u.resolve_accessibility()).unwrap_err(),
        u.plan(|_| {}).unwrap_err().to_string(),
    ] {
        assert!(error.contains(reason), "{error}");
    }
}

#[test]
fn forged_snapshots_cannot_bypass_the_unique_price_rule() {
    let (mut f, mut u) = snapshots();
    for (id, flow, penalty) in [(8, DualVar::Heat, 2.0), (9, DualVar::HeatSupply, 3.0)] {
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
    reject(f, u, "重复定价");
}

#[test]
fn a_bad_price_fails_before_either_book_is_exposed() {
    for candidates in [false, true] {
        let (mut f, mut u) = snapshots();
        for id in [ExternalInputId(8), ExternalInputId(9)] {
            f.frame.external_inputs.push(ExternalInput {
                id,
                flow: DualVar::Electricity,
                penalty: 2.,
            });
            u.frame.external_inputs.push(LocatedExternalInput {
                id,
                flow: space(DualVar::Electricity),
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
            assert!(err.to_string().contains("重复"), "{err}");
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
                flow: DualVar::Electricity,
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
                flow: space(DualVar::Electricity),
                coefficient: 1.,
            })
            .into(),
    });
    reject(f, u, "重复");
}
