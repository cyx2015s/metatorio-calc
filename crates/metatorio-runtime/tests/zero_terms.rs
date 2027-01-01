//! A zero multiplier is not a heat inlet. Even the zero-cost 600→500
//! conversion needs a real source for the 0.06 MW consumed at its hot end.
use metatorio_core::Resource;
use metatorio_core::{DualVar, Location};
use metatorio_data::store::PrototypeStore;
use metatorio_factorio_engine::SolveStatus;
use metatorio_factorio_model::{FactoryId, ProjectId};
use metatorio_runtime::*;
use metatorio_solver::FailureReason;
use serde_json::json;

const P: ProjectId = ProjectId(1);
const F: FactoryId = FactoryId(2);
const U: FactoryId = FactoryId(3);

fn runtime(with_zero: bool) -> Runtime {
    let expression = |id: u64, located: bool| {
        let heat = |temperature| {
            let flow = DualVar::heat_at(temperature);
            if located {
                json!(Resource::new(Location::space(), flow))
            } else {
                json!(flow)
            }
        };
        let mut terms = vec![json!({"id":id+1,"flow":heat(500.),"coefficient":1.})];
        if with_zero {
            terms.push(json!({"id":id+2,"flow":heat(600.),"coefficient":0.}));
        }
        json!({"id":id,"constant":60000.,"terms":terms})
    };
    let doc = serde_json::from_value(json!({"projects":[{
        "id":P,"context_id":"game",
        "factories":[{"id":F,"strict_source":true,"target_expressions":[expression(4,false)]}],
        "universes":[{"id":U,"strict_source":true,"target_expressions":[expression(7,true)]}]
    }]}))
    .unwrap();
    let mut runtime = Runtime::from_document(doc).unwrap();
    runtime
        .install_context("game".into(), PrototypeStore::load(&json!({})).unwrap())
        .unwrap();
    runtime
}

#[test]
fn a_zero_weight_heat_grade_cannot_supply_the_factory() {
    for with_zero in [false, true] {
        let result = runtime(with_zero).solve(P, F).unwrap();
        assert!(
            matches!(
                result.status,
                SolveStatus::NotSolved {
                    reason: FailureReason::Infeasible,
                    ..
                }
            ),
            "with_zero={with_zero}: {:?}",
            result.status
        );
    }
}

#[test]
fn a_zero_weight_heat_grade_cannot_supply_a_universe_location() {
    for with_zero in [false, true] {
        let result = runtime(with_zero).solve(P, U).unwrap();
        assert!(
            matches!(
                result.status,
                SolveStatus::NotSolved {
                    reason: FailureReason::Infeasible,
                    ..
                }
            ),
            "with_zero={with_zero}: {:?}",
            result.status
        );
    }
}
