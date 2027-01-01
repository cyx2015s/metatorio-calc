#![cfg(feature = "highs")]
use metatorio_data::store::PrototypeStore;
use metatorio_factorio_engine::SolveStatus;
use metatorio_factorio_model::{FactoryId, ProjectId};
use metatorio_runtime::Runtime;
use serde_json::json;
#[test]
fn fuel_orders_pay_for_compatible_watts_without_bridging_categories() {
    let mut runtime = Runtime::new();
    runtime
        .install_context(
            "fuels".to_owned(),
            PrototypeStore::load(&json!({
                "fuel-category": {"a":{}, "b":{}, "c":{}}
            }))
            .unwrap(),
        )
        .unwrap();
    runtime.set_active_context(Some("fuels".to_owned()));
    let factory = |id, supply: &[&str], spent, accepts: &[&str], slot| {
        let wanted = json!({"ItemFuel":{"category":accepts, "has_burnt_result":slot}});
        json!({"id":id, "strict_source":true, "targets":[{"id":11,"flow":wanted,"amount":10}],
        "external_inputs":[
            {"id":12,"flow":{"ItemFuelSupply":{"category":supply,"has_burnt_result":spent}},"penalty":1},
            {"id":13,"flow":wanted,"penalty":3}
        ]})
    };
    runtime
        .import_document_value(json!({"projects":[{"id":1,"factories":[
            factory(2, &["a"], false, &["a","b"], false),
            factory(3, &["b","a"], false, &["a"], true),
            factory(4, &["a","b"], false, &["b"], false),
            factory(5, &["a","b"], false, &["c"], false),
            factory(6, &["a"], true, &["a"], false),
            factory(7, &["a"], true, &["a"], true)
        ]}]}))
        .unwrap();
    for (id, expected) in [(2, 10.), (3, 10.), (4, 10.), (5, 30.), (6, 30.), (7, 10.)] {
        let solved = runtime.solve(ProjectId(1), FactoryId(id)).unwrap();
        assert!(
            matches!(solved.status, SolveStatus::Solved{cost,..} if (cost-expected).abs()<1e-8),
            "order {id}: {:?}",
            solved.status
        );
    }
}
