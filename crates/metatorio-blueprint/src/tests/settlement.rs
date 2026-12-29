//! Read actual solve reports at the physical hand-off. No layout search,
//! game installation, or large prototype dump is needed.
use crate::{FluidPortRegistry, ProductionBoundary, ProductionDemand};
use metatorio_core::{DualVar, GameState, IdWithQuality};
use metatorio_data::store::PrototypeStore;
use metatorio_runtime::{
    FactoryId, MechanicId, ProjectId, Runtime, SolveResult, SolveSnapshot, SolveStatus,
    analysis::{Resource, SupplyUsage},
};
use serde_json::{Value, json};

mod cooling;

fn item(name: &str) -> DualVar {
    DualVar::Item(IdWithQuality::from(name))
}

struct Order {
    snapshot: SolveSnapshot,
    game: GameState,
    ports: FluidPortRegistry,
    result: SolveResult,
}

impl Order {
    fn solve(mut factory: Value, recipes: Value) -> Self {
        let dump = json!({
            "quality":{"normal":{"level":0}},
            "item":{"wire":{"stack_size":100}, "ore":{"stack_size":100}},
            "assembling-machine":{"press":{
                "crafting_categories":["crafting"],"crafting_speed":1,
                "energy_source":{"type":"void"},"collision_box":[[-0.5,-0.5],[0.5,0.5]]
            }},
            "recipe":recipes
        });
        factory["mechanics"] = Value::Array(recipes.as_object().unwrap().keys().map(|key| json!({
            "id":3,"enabled":true,"mechanic":{"type":"recipe","recipe":IdWithQuality::from(key.as_str()),
                "machine":IdWithQuality::from("press")}
        })).collect());
        Self::from_dump(factory, dump)
    }

    fn from_dump(mut factory: Value, dump: Value) -> Self {
        factory["id"] = json!(2);
        let doc = serde_json::from_value(
            json!({"projects":[{"id":1,"context_id":"test","factories":[factory]}]}),
        )
        .unwrap();
        let mut rt = Runtime::from_document(doc).unwrap();
        rt.install_context("test".into(), PrototypeStore::load(&dump).unwrap())
            .unwrap();
        let snapshot = rt
            .solve_snapshot_inputs(ProjectId(1), FactoryId(2))
            .unwrap();
        let (result, game) = snapshot.solve_with_environment().unwrap();
        assert!(
            matches!(result.status, SolveStatus::Solved { .. }),
            "{result:?}"
        );
        Self {
            snapshot,
            game,
            result,
            ports: FluidPortRegistry::from_raw_dump(&dump),
        }
    }

    fn cut(&self, onsite: &[MechanicId]) -> Result<ProductionBoundary, String> {
        ProductionDemand::from_snapshot(&self.snapshot, &self.result, &self.ports, &self.game)
            .and_then(|d| d.boundary(onsite.iter().copied()))
            .map_err(|e| e.to_string())
    }
}

#[test]
fn two_equations_and_no_machines_still_deliver_two_order_lines() {
    let mut order = Order::solve(
        json!({
            "strict_source":true,
            "target_expressions":[
                {"id":10,"constant":8,"terms":[
                    {"id":11,"flow":item("wire"),"coefficient":2},
                    {"id":12,"flow":item("ore"),"coefficient":1}
                ]},
                {"id":13,"constant":-2,"terms":[
                    {"id":14,"flow":item("wire"),"coefficient":1},
                    {"id":15,"flow":item("ore"),"coefficient":-1}
                ]}
            ],
            "external_inputs":[{"id":16,"flow":item("wire"),"penalty":3},
                               {"id":17,"flow":item("ore"),"penalty":0}]
        }),
        json!({}),
    );
    let SolveStatus::Solved {
        mechanics, flows, ..
    } = &order.result.status
    else {
        unreachable!()
    };
    assert!(mechanics.is_empty() && flows.is_empty());
    let cut = order.cut(&[]).unwrap();
    assert_eq!(cut.flows.len(), 2);
    for (name, amount) in [("wire", 2.), ("ore", 4.)] {
        let p = cut.flows.iter().find(|p| p.flow == item(name)).unwrap();
        assert_eq!((p.input, p.output, p.offsite), (0., 0., 0.));
        assert_eq!((p.solved, p.goal), (None, Some(amount)));
        let e = p.exchange.unwrap();
        assert_eq!(e.purchase, amount);
        assert_eq!((e.disposal, e.surplus, e.open_input), (0., 0., 0.));
    }
    order.result.report.supplies.reverse();
    assert_eq!(order.cut(&[]).unwrap(), cut);
    order.result.report.supplies.pop();
    assert!(order.cut(&[]).unwrap_err().contains("目标表达式"));
}

#[test]
fn a_sale_and_a_purchase_do_not_cancel_out_of_the_report() {
    let mut order = Order::solve(
        json!({
            "strict_source":true,
            "targets":[{"id":10,"flow":item("wire"),"amount":1e16},
                       {"id":11,"flow":item("wire"),"amount":3},
                       {"id":12,"flow":item("wire"),"amount":-1e16}],
            "external_inputs":[{"id":13,"flow":item("wire"),"penalty":2}]
        }),
        json!({}),
    );
    assert_eq!(order.result.report.supplies[0].amount, 3.);
    // Replay the buy-at-least-five contract from the network test. The
    // editor has no sale operation, the production adapter does.
    order.result.report.supplies[0].amount = 5.;
    order.result.report.supplies[0].cost = 10.;
    if let SolveStatus::Solved { cost, .. } = &mut order.result.status {
        *cost = 8.;
    }
    let sale = SupplyUsage {
        resource: Resource {
            location: None,
            flow: item("wire"),
        },
        amount: 2.,
        cost: -2.,
    };
    order.result.report.disposals.push(sale.clone());
    let cut = order.cut(&[]).unwrap();
    let p = &cut.flows[0];
    assert_eq!(p.goal, Some(3.));
    let e = p.exchange.unwrap();
    assert_eq!((e.purchase, e.disposal, e.surplus), (5., 2., 0.));
    order.result.report.disposals.push(sale);
    assert!(order.cut(&[]).is_err());
    order.result.report.disposals.clear();
    assert!(order.cut(&[]).is_err());
}

#[test]
fn cutting_the_site_does_not_relabel_unused_output_as_a_sale() {
    let mut order = Order::solve(
        json!({
            "strict_source":true,"strict_sink":false,
            "targets":[{"id":10,"flow":item("wire"),"amount":1}]
        }),
        json!({"split":{"category":"crafting","energy_required":1,"enabled":true,
        "ingredients":[], "results":[{"type":"item","name":"ore","amount":2},
                                     {"type":"item","name":"wire","amount":1}]}}),
    );
    let local = order.cut(&[MechanicId(3)]).unwrap();
    let remote = order.cut(&[]).unwrap();
    let a = local.flows.iter().find(|p| p.flow == item("ore")).unwrap();
    let b = remote.flows.iter().find(|p| p.flow == item("ore")).unwrap();
    assert_eq!((a.output, a.offsite, b.output, b.offsite), (2., 0., 0., 2.));
    assert_eq!(a.exchange, b.exchange);
    let e = a.exchange.unwrap();
    assert_eq!((e.disposal, e.surplus), (0., 2.));

    // One of the two units now has a committed off-site outlet. It
    // must not share the low-priority overflow classification.
    order.result.report.disposals.push(SupplyUsage {
        resource: Resource {
            location: None,
            flow: item("ore"),
        },
        amount: 1.,
        cost: 0.,
    });
    let demand =
        ProductionDemand::from_snapshot(&order.snapshot, &order.result, &order.ports, &order.game)
            .unwrap();
    let e = demand
        .settlement()
        .get(&item("ore"))
        .unwrap()
        .exchange
        .unwrap();
    assert_eq!((e.disposal, e.surplus), (1., 1.));
    let plan = demand
        .production_plan(&crate::LayoutOptions::default())
        .unwrap();
    assert_eq!(plan.terrain_demand_items, [("ore".into(), 1.)]);
    assert_eq!(plan.overflow_items, [("ore".into(), 1.)]);
}

#[test]
fn loose_and_free_are_distinct_and_a_missing_receipt_is_not_an_open_input() {
    for quoted in [false, true] {
        let mut factory =
            json!({"strict_source":false, "targets":[{"id":10,"flow":item("wire"),"amount":1}]});
        if quoted {
            factory["external_inputs"] = json!([{"id":11,"flow":item("ore"),"penalty":0}]);
        }
        let mut order = Order::solve(
            factory,
            json!({"press":{"category":"crafting","energy_required":1,"enabled":true,
            "ingredients":[{"type":"item","name":"ore","amount":3}],
            "results":[{"type":"item","name":"wire","amount":1}]}}),
        );
        let cut = order.cut(&[MechanicId(3)]).unwrap();
        let p = cut.flows.iter().find(|p| p.flow == item("ore")).unwrap();
        let e = p.exchange.unwrap();
        assert_eq!(p.input, 3.);
        if quoted {
            assert_eq!((e.purchase, e.open_input), (3., 0.));
            order.result.report.supplies.clear();
            assert!(order.cut(&[]).is_err());
        } else {
            assert_eq!((e.purchase, e.open_input), (0., 3.));
        }
    }
}
