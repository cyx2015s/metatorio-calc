//! Fixed solves, real physical columns and their activated transfer diagnostics.
use metatorio_core::{DualVar, IdWithQuality, Temperature};
use metatorio_data::store::PrototypeStore;
use metatorio_network::{
    FactoryGraph, FlowEdge, SplitCostConfig, extract_factory_graph, partition,
};
use metatorio_runtime::{
    FactoryId, MechanicId, ProjectId, Runtime, SolveSnapshot, SolveStatus,
    factorio::network::{FactoryClusterAnchor, Network, NetworkInput},
};
use serde_json::{Value, json};

fn recipe(ingredients: Value, results: Value) -> Value {
    json!({"category":"crafting","energy_required":1,"enabled":true,
           "ingredients":ingredients,"results":results})
}

fn runtime(recipes: Value, mut factory: Value) -> Runtime {
    let dump = json!({
        "quality":{"normal":{"level":0,"next":"rare","next_probability":1.0},"rare":{"level":2}},
        "item":{"ore":{"stack_size":100},"wire":{"stack_size":100},"wire@rare":{"stack_size":100}},
        "fluid":{"water":{"default_temperature":15,"max_temperature":500,"heat_capacity":"200J"}},
        "assembling-machine":{"mill":{
            "crafting_categories":["crafting"],"crafting_speed":1,
            "fluid_boxes":[{"production_type":"input","volume":100,"pipe_connections":[]},
                           {"production_type":"output","volume":100,"pipe_connections":[]}],
            "energy_source":{"type":"void"},"collision_box":[[-0.5,-0.5],[0.5,0.5]]
        }},
        "recipe":recipes
    });
    factory["id"] = json!(2);
    if factory.get("strict_source").is_none() {
        factory["strict_source"] = json!(true);
    }
    let rows = recipes.as_object().unwrap().keys().enumerate().map(|(i, name)| {
        json!({"id":3+i,"enabled":true,"mechanic":{
            "type":"recipe","recipe":IdWithQuality::from(name.as_str()),"machine":IdWithQuality::from("mill")
        }})
    }).collect::<Vec<_>>();
    factory["mechanics"] = json!(rows);
    let doc = serde_json::from_value(json!({"projects":[{
        "id":1,"context_id":"test","factories":[factory]
    }]}))
    .unwrap();
    let mut rt = Runtime::from_document(doc).unwrap();
    // No stock network is installed by the Factorio document reader.
    assert!(rt.games().select::<Network>(None).is_err());
    rt.install_games(
        ecs_app::App::new()
            .add(metatorio_runtime::factorio::install_game)
            .add(metatorio_network::install)
            .try_finish(metatorio_games::Games::assemble)
            .unwrap(),
    )
    .unwrap();
    rt.install_context("test".into(), PrototypeStore::load(&dump).unwrap())
        .unwrap();
    rt
}

fn snapshot(rt: &Runtime) -> SolveSnapshot {
    rt.solve_snapshot_inputs(ProjectId(1), FactoryId(2))
        .unwrap()
}

fn graph(input: &SolveSnapshot) -> FactoryGraph {
    let (result, game) = input.solve_with_environment().unwrap();
    assert!(
        matches!(result.status, SolveStatus::Solved { .. }),
        "{result:?}"
    );
    extract_factory_graph(input, &result, &game, 45.).unwrap()
}

fn wire() -> Value {
    json!({"Item":IdWithQuality::from("wire")})
}

fn shipment(g: &FactoryGraph, material: DualVar) -> &FlowEdge {
    g.edges.iter().find(|e| *e.material == material).unwrap()
}

fn one_wire() -> Value {
    json!([{"type":"item","name":"wire","amount":1}])
}

#[test]
fn opposite_orders_are_one_net_shipment_not_an_extra_import() {
    let rt = runtime(
        json!({"press":recipe(json!([]),one_wire())}),
        json!({
            "targets":[{"id":10,"amount":3,"flow":wire()},{"id":11,"amount":-2,"flow":wire()}]
        }),
    );
    let g = graph(&snapshot(&rt));
    assert_eq!(g.edges.len(), 1, "{:?}", g.edges);
    assert_eq!(g.edges[0].rate, 1.);
    assert_eq!(g.nodes[g.edges[0].from].name, "press");
    assert!(g.nodes[g.edges[0].to].is_target_sink);
}

#[test]
fn returned_catalyst_and_a_cancelled_order_need_no_transport() {
    let ore = json!({"Item":IdWithQuality::from("ore")});
    let rt = runtime(
        json!({"press":recipe(
            json!([{"type":"item","name":"ore","amount":2}]),
            json!([{"type":"item","name":"ore","amount":2},{"type":"item","name":"wire","amount":1}])
        )}),
        json!({"targets":[{"id":10,"amount":2,"flow":ore},{"id":11,"amount":-2,"flow":ore},
                          {"id":12,"amount":1,"flow":wire()}]}),
    );
    let g = graph(&snapshot(&rt));
    assert_eq!(g.nodes.len(), 2);
    assert_eq!(g.edges.len(), 1);
    assert_eq!(shipment(&g, DualVar::Item("wire".into())).rate, 1.);
}

#[test]
fn purchased_rare_wire_cannot_supply_the_normal_order() {
    let rare = json!({"Item":IdWithQuality::new("wire","rare")});
    let literal = json!({"Item":IdWithQuality::from("wire@rare")});
    let rt = runtime(
        json!({"press":recipe(json!([]),one_wire())}),
        json!({
            "targets":[{"id":10,"amount":1,"flow":wire()},{"id":11,"amount":2,"flow":rare},
                       {"id":13,"amount":3,"flow":literal}],
            "external_inputs":[{"id":12,"penalty":1,"flow":rare},{"id":14,"penalty":1,"flow":literal}]
        }),
    );
    let g = graph(&snapshot(&rt));
    assert_eq!(g.edges.len(), 3, "{:?}", g.edges);
    let normal = shipment(&g, DualVar::Item("wire".into()));
    let imported = shipment(&g, DualVar::Item(IdWithQuality::new("wire", "rare")));
    assert_eq!(
        (g.nodes[normal.from].name.as_str(), normal.rate),
        ("press", 1.)
    );
    assert!(g.nodes[imported.from].is_external_source);
    assert_eq!(imported.rate, 2.);
    let tagged = shipment(&g, DualVar::Item("wire@rare".into()));
    assert_eq!(tagged.rate, 3.);
    assert_ne!(tagged.to, imported.to);
    assert_ne!(g.nodes[tagged.to].name, g.nodes[imported.to].name);
}

#[test]
fn expression_uses_observed_exports_once_not_the_weighted_rhs() {
    let rt = runtime(
        json!({"press":recipe(json!([]),one_wire())}),
        json!({
            "target_expressions":[{"id":10,"constant":6,"terms":[{"id":11,"flow":wire(),"coefficient":2}]}]
        }),
    );
    let g = graph(&snapshot(&rt));
    assert_eq!(g.edges.len(), 1, "{:?}", g.edges);
    assert_eq!(g.edges[0].rate, 3.);
    assert!(g.nodes[g.edges[0].to].is_target_sink);
}

#[test]
fn overlapping_weighted_targets_use_each_observed_export_once() {
    let ore = json!({"Item":IdWithQuality::from("ore")});
    let rt = runtime(
        json!({"press":recipe(json!([]),json!([
            {"type":"item","name":"ore","amount":2},{"type":"item","name":"wire","amount":1}
        ]))}),
        json!({
            "targets":[{"id":10,"amount":2,"flow":ore}],
            "target_expressions":[{"id":11,"constant":5,"terms":[
                {"id":12,"flow":wire(),"coefficient":3},
                {"id":13,"flow":ore,"coefficient":1}
            ]}]
        }),
    );
    let g = graph(&snapshot(&rt));
    assert_eq!(g.edges.len(), 2, "{:?}", g.edges);
    assert_eq!(shipment(&g, DualVar::Item("ore".into())).rate, 2.);
    assert_eq!(shipment(&g, DualVar::Item("wire".into())).rate, 1.);
}

#[test]
fn the_heater_cannot_be_bypassed_by_pooling_cold_and_hot_water() {
    let water = |t| json!([{"type":"fluid","name":"water","temperature":t,"amount":1}]);
    let steam = json!([{"type":"fluid","name":"water","minimum_temperature":150,
                        "maximum_temperature":210,"amount":1}]);
    let rt = runtime(
        json!({
            "feed":recipe(json!([]),water(15)),
            "heater":recipe(water(15),water(200)),
            "press":recipe(steam,one_wire())
        }),
        json!({"targets":[{"id":10,"amount":1,"flow":wire()}]}),
    );
    let s = snapshot(&rt);
    let (result, game) = s.solve_with_environment().unwrap();
    assert_eq!(result.report.transfers.len(), 1, "{result:?}");
    let g = extract_factory_graph(&s, &result, &game, 45.).unwrap();
    let mut paths: Vec<_> = g
        .edges
        .iter()
        .filter(|e| matches!(e.material.as_ref(), DualVar::Fluid { .. }))
        .map(|e| {
            (
                g.nodes[e.from].name.as_str(),
                g.nodes[e.to].name.as_str(),
                e.rate,
            )
        })
        .collect();
    paths.sort_by_key(|&(from, to, _)| (from, to));
    assert_eq!(paths, [("feed", "heater", 1.), ("heater", "press", 1.)]);
}

#[test]
fn cooling_and_interval_transfers_form_one_material_route_in_either_order() {
    let water = |lo, hi| json!({"Fluid":{"name":"water","temperature":[lo,hi]}});
    // No physical machine. Force the two intermediate grades above the
    // receiving interval. The last edge delivers and cools at once.
    let rt = runtime(
        json!({}),
        json!({
            "strict_sink":false,
            "external_inputs":[{"id":10,"flow":water(200,200),"penalty":1}],
            "targets":[{"id":11,"flow":water(165,165),"amount":0},
                       {"id":12,"flow":water(50,50),"amount":0}],
            "target_expressions":[{"id":13,"constant":2,"terms":[
                {"id":14,"flow":water(15,30),"coefficient":2}
            ]}]
        }),
    );
    let s = snapshot(&rt);
    let (mut result, game) = s.solve_with_environment().unwrap();
    let transfers = &result.report.transfers;
    assert_eq!(transfers.len(), 3, "{result:?}");
    assert!(
        transfers
            .iter()
            .all(|t| t.amount == 1. && t.released_heat_watts > 0.)
    );
    let watts = transfers.iter().map(|t| t.released_heat_watts).sum::<f64>();
    assert!((34_000. ..=37_000.).contains(&watts), "{transfers:?}");
    for _ in 0..2 {
        let g = extract_factory_graph(&s, &result, &game, 45.).unwrap();
        assert_eq!(g.nodes.len(), 2);
        assert_eq!(g.edges.len(), 1);
        let edge = &g.edges[0];
        assert!(g.nodes[edge.from].is_external_source);
        assert!(g.nodes[edge.to].is_target_sink);
        assert_eq!(
            *edge.material,
            DualVar::Fluid {
                name: "water".into(),
                temperature: Temperature::range([15., 30.]).unwrap(),
            }
        );
        assert!(matches!(
            &g.nodes[edge.to].anchor,
            Some(FactoryClusterAnchor::Flow(flow)) if flow == edge.material.as_ref()
        ));
        assert_eq!(edge.rate, 1.);
        assert_eq!(edge.logistics_weight, 1. / 4800.);
        result.report.transfers.reverse();
    }
    // A valid material route cannot authenticate two fictitious heat
    // yields, even when every rate and the total heat are unchanged.
    result.report.transfers[0].released_heat_watts += 1.;
    result.report.transfers[1].released_heat_watts -= 1.;
    assert!(extract_factory_graph(&s, &result, &game, 45.).is_err());
    // Clearing a receipt must not re-enable an implicit name-only join.
    result.report.transfers.clear();
    assert!(extract_factory_graph(&s, &result, &game, 45.).is_err());
}

#[test]
fn purchases_and_production_mix_only_after_cooling_and_the_provider_replays_the_same_point() {
    // Two separate item orders force 3/s at 15 °C and 6/s at 200 °C.
    // One more unit must be purchased at 200 °C. All 7 hot units pass
    // through 15 °C before joining the [15,30] delivery interval.
    let rt = runtime(
        json!({
            "cold":recipe(json!([]),json!([
                {"type":"item","name":"wire","amount":1},
                {"type":"fluid","name":"water","temperature":15,"amount":3}
            ])),
            "hot":recipe(json!([]),json!([
                {"type":"item","name":"ore","amount":1},
                {"type":"fluid","name":"water","temperature":200,"amount":6}
            ]))
        }),
        json!({
            "strict_sink":false,
            "external_inputs":[{"id":10,"flow":{"Fluid":{"name":"water","temperature":[200,200]}},"penalty":1}],
            "targets":[{"id":11,"flow":wire(),"amount":1},
                       {"id":12,"flow":{"Item":IdWithQuality::from("ore")},"amount":1},
                       {"id":13,"flow":{"Fluid":{"name":"water","temperature":[15,30]}},"amount":10}]
        }),
    );
    let s = snapshot(&rt);
    let (result, game) = s.solve_with_environment().unwrap();
    let mut rates = result
        .report
        .transfers
        .iter()
        .map(|t| t.amount)
        .collect::<Vec<_>>();
    rates.sort_by(f64::total_cmp);
    assert_eq!(rates, [7., 10.], "{result:?}");
    let g = extract_factory_graph(&s, &result, &game, 45.).unwrap();
    let mut paths: Vec<_> = g
        .edges
        .iter()
        .filter(|e| matches!(e.material.as_ref(), DualVar::Fluid { .. }))
        .map(|e| {
            assert!(g.nodes[e.to].is_target_sink);
            (g.nodes[e.from].name.as_str(), e.rate)
        })
        .collect();
    paths.sort_by_key(|&(name, _)| name);
    // The receipt is the source of truth. microlp may return 1 + 2 ulps
    // here. The graph must transport that exact purchase without rounding
    // it to the residual of two larger, already rounded flow totals.
    let [purchase] = result.report.supplies.as_slice() else {
        panic!("expected one water purchase: {:?}", result.report.supplies);
    };
    assert!(
        purchase.amount.to_bits().abs_diff(1_f64.to_bits()) <= 2,
        "{purchase:?}"
    );
    assert_eq!(6. + purchase.amount, 7.);
    assert_eq!(
        paths,
        [
            ("cold", 3.),
            ("ext:water (200 °C)", purchase.amount),
            ("hot", 6.)
        ]
    );
    assert_eq!(paths.iter().map(|p| p.1).sum::<f64>(), 10.);
    let direct = partition(
        NetworkInput {
            snapshot: &s,
            solution: &result,
            game: &game,
        },
        &SplitCostConfig::default(),
        true,
    )
    .unwrap();
    let (_, through_provider) = Network::analyze(&s, Some("fafp-ns")).unwrap();
    assert_eq!(
        serde_json::to_value(direct).unwrap(),
        serde_json::to_value(through_provider).unwrap()
    );
}

fn paths(g: &FactoryGraph) -> Vec<(&str, &str, f64)> {
    let mut paths = g
        .edges
        .iter()
        .map(|e| {
            (
                g.nodes[e.from].name.as_str(),
                g.nodes[e.to].name.as_str(),
                e.rate,
            )
        })
        .collect::<Vec<_>>();
    paths.sort_by_key(|&(from, to, _)| (from, to));
    paths
}

#[test]
fn overlapping_orders_settle_once_per_material_even_with_only_purchases() {
    // 2 wire + ore = 8, wire - ore = -2. No activity or conversion at all.
    let ore = json!({"Item":IdWithQuality::from("ore")});
    let rt = runtime(
        json!({}),
        json!({
            "target_expressions":[
                {"id":10,"constant":8,"terms":[
                    {"id":11,"flow":wire(),"coefficient":2},
                    {"id":12,"flow":ore,"coefficient":1}
                ]},
                {"id":13,"constant":-2,"terms":[
                    {"id":14,"flow":wire(),"coefficient":1},
                    {"id":15,"flow":ore,"coefficient":-1}
                ]}
            ],
            "external_inputs":[{"id":16,"flow":wire(),"penalty":3},
                               {"id":17,"flow":ore,"penalty":0}]
        }),
    );
    let s = snapshot(&rt);
    let (mut result, game) = s.solve_with_environment().unwrap();
    let SolveStatus::Solved {
        mechanics,
        flows,
        cost,
    } = &result.status
    else {
        panic!("{result:?}")
    };
    assert!(mechanics.is_empty() && flows.is_empty());
    assert_eq!(*cost, 6.);
    assert_eq!(result.report.supplies.len(), 2);
    assert!(result.report.disposals.is_empty());
    for _ in 0..2 {
        let g = extract_factory_graph(&s, &result, &game, 45.).unwrap();
        assert_eq!(
            paths(&g),
            [
                ("ext:ore", "target:ore", 4.),
                ("ext:wire", "target:wire", 2.),
            ]
        );
        result.report.supplies.reverse();
    }
    // An empty activity vector also describes a *failed* delivery if a
    // receipt is lost. Rechecking the two equations must catch this even
    // when there would otherwise be no port at all to route.
    let mut stale = s.frame().clone();
    stale.external_inputs.clear();
    assert!(
        metatorio_runtime::boundary::FactoryBoundary::from_result(&stale, &result, &s.store)
            .is_err()
    );
    result.report.supplies.clear();
    assert!(
        extract_factory_graph(&s, &result, &game, 45.)
            .unwrap_err()
            .contains("目标表达式")
    );
}

fn press() -> Value {
    json!({"press": recipe(json!([{"type":"item","name":"ore","amount":3}]), one_wire())})
}

#[test]
fn a_negative_order_supplies_only_its_share_and_cannot_replace_a_missing_purchase() {
    let ore = json!({"Item":IdWithQuality::from("ore")});
    let rt = runtime(
        press(),
        json!({
            "targets":[{"id":10,"amount":1,"flow":wire()}, {"id":11,"amount":-2,"flow":ore}],
            "external_inputs":[{"id":12,"flow":ore,"penalty":2}]
        }),
    );
    let s = snapshot(&rt);
    let (mut result, game) = s.solve_with_environment().unwrap();
    assert_eq!(result.report.supplies.len(), 1);
    let purchase = &result.report.supplies[0];
    assert_eq!((purchase.amount, purchase.cost), (1., 2.));
    let g = extract_factory_graph(&s, &result, &game, 45.).unwrap();
    assert_eq!(
        paths(&g),
        [
            ("ext:ore", "press", 1.),
            ("press", "target:wire", 1.),
            ("reverse:ore", "press", 2.),
        ]
    );
    result.report.supplies.clear();
    assert!(extract_factory_graph(&s, &result, &game, 45.).is_err());
}

#[test]
fn a_zero_weight_member_obeys_the_same_supply_policy_as_an_omitted_one() {
    let ore = json!({"Item":IdWithQuality::from("ore")});
    for factory in [
        json!({"strict_source":false,"targets":[{"id":10,"amount":1,"flow":wire()}]}),
        json!({"strict_source":false, "target_expressions":[{"id":10,"constant":1,"terms":[
            {"id":11,"flow":wire(),"coefficient":1}, {"id":12,"flow":ore,"coefficient":0}
        ]}]}),
    ] {
        let s = snapshot(&runtime(press(), factory));
        let (result, game) = s.solve_with_environment().unwrap();
        assert!(result.report.supplies.is_empty());
        let g = extract_factory_graph(&s, &result, &game, 45.).unwrap();
        assert_eq!(
            paths(&g),
            [("open:ore", "press", 3.), ("press", "target:wire", 1.),]
        );
    }
    let mut closed = json!({"strict_source":true, "target_expressions":[{"id":10,"constant":1,"terms":[
        {"id":11,"flow":wire(),"coefficient":1}, {"id":12,"flow":ore,"coefficient":-0.}
    ]}]});
    let s = snapshot(&runtime(press(), closed.clone()));
    let (infeasible, _) = s.solve_with_environment().unwrap();
    assert!(matches!(
        infeasible.status,
        SolveStatus::NotSolved {
            reason: metatorio_runtime::solve::FailureReason::Infeasible,
            ..
        }
    ));
    closed["external_inputs"] = json!([{"id":13,"flow":ore,"penalty":0.}]);
    let g = graph(&snapshot(&runtime(press(), closed)));
    assert_eq!(
        paths(&g),
        [("ext:ore", "press", 3.), ("press", "target:wire", 1.)]
    );
    // A declared input remains a real purchase even with loose balances.
    let s = snapshot(&runtime(
        press(),
        json!({
            "strict_source":false,"targets":[{"id":10,"amount":1,"flow":wire()}],
            "external_inputs":[{"id":11,"flow":ore,"penalty":0}]
        }),
    ));
    let (mut result, game) = s.solve_with_environment().unwrap();
    assert_eq!(result.report.supplies[0].amount, 3.);
    result.report.supplies.clear();
    assert!(extract_factory_graph(&s, &result, &game, 45.).is_err());
}

#[test]
fn surplus_is_not_a_disposal_receipt() {
    let rt = runtime(
        json!({"press":recipe(json!([]),json!([
            {"type":"item","name":"ore","amount":2}, {"type":"item","name":"wire","amount":1}
        ]))}),
        json!({"strict_sink":false,"targets":[{"id":10,"amount":1,"flow":wire()}]}),
    );
    let g = graph(&snapshot(&rt));
    assert_eq!(paths(&g), [("press", "target:wire", 1.)]);
}

#[test]
fn an_explicit_sale_is_a_separate_shipment_even_at_a_purchase_port() {
    use metatorio_production::{BalanceModel, ProductionSolution, Trade, analysis::Model};
    use metatorio_runtime::analysis::{Resource, SupplyUsage};

    // The editor has no sale command. Use the production adapter to settle
    // the same order under a contract to buy at least 5 and sell any excess.
    let s = snapshot(&runtime(
        json!({}),
        json!({
            "targets":[{"id":10,"amount":3,"flow":wire()}],
            "external_inputs":[{"id":11,"flow":wire(),"penalty":2}]
        }),
    ));
    let (mut result, game) = s.solve_with_environment().unwrap();
    let item = DualVar::Item(IdWithQuality::from("wire"));
    let data = BalanceModel::<_, u64>::new_simple(
        [(item.clone(), 3.)].into_iter().collect(),
        Default::default(),
    )
    .with_solver(result.report.solver)
    .with_sources([(item.clone(), 2.)].into_iter().collect())
    .with_sinks([(item, -1.)].into_iter().collect());
    let mut study = Model::new(data).unwrap();
    let purchase = study.metric(|_, _| 0., |_, _| 1.).unwrap();
    study.limit(&purchase, true, 5., None).unwrap();
    let ProductionSolution::Solved {
        purchases,
        disposals,
        cost,
        ..
    } = study.decode(study.solve(None).unwrap())
    else {
        panic!()
    };
    let receipt = |t: Trade<DualVar>| SupplyUsage {
        resource: Resource {
            flow: t.resource,
            location: None,
        },
        amount: t.amount,
        cost: t.cost,
    };
    let SolveStatus::Solved { cost: expense, .. } = &mut result.status else {
        panic!()
    };
    *expense = cost;
    result.report.supplies = purchases.into_iter().map(receipt).collect();
    result.report.disposals = disposals.into_iter().map(receipt).collect();
    assert_eq!(cost, 8.);
    let g = extract_factory_graph(&s, &result, &game, 45.).unwrap();
    assert_eq!(
        paths(&g),
        [
            ("ext:wire", "dispose:wire", 2.),
            ("ext:wire", "target:wire", 3.),
        ]
    );
    let sale = result.report.disposals[0].clone();
    result.report.disposals.push(sale);
    assert!(extract_factory_graph(&s, &result, &game, 45.).is_err());
}

fn large_batch() -> Runtime {
    // Five units per million seconds from a batch of 10,000. Both the
    // fraction of a machine and the ore shipment fall below old cutoffs.
    runtime(
        json!({"press":recipe(
            json!([{"type":"item","name":"ore","amount":1000}]),
            json!([{"type":"item","name":"wire","amount":10000}])
        )}),
        json!({
            "targets":[{"id":10,"amount":5e-6,"flow":wire()}],
            "external_inputs":[{"id":11,"penalty":1,"flow":{"Item":IdWithQuality::from("ore")}}]
        }),
    )
}

#[test]
fn large_batches_keep_the_real_fraction_of_a_machine_and_small_purchases() {
    let s = snapshot(&large_batch());
    let g = graph(&s);
    let row = g
        .nodes
        .iter()
        .find(|n| n.mechanic_id() == Some(MechanicId(3)))
        .unwrap();
    assert!((row.machines / 5e-10 - 1.).abs() < 1e-12);
    let ore = shipment(&g, DualVar::Item("ore".into()));
    assert!(g.nodes[ore.from].is_external_source);
    assert_eq!(ore.to, row.id);
    assert!((ore.rate / 5e-7 - 1.).abs() < 1e-12);
    let (_, report) = Network::analyze(&s, None).unwrap();
    let mut members = report
        .zones
        .iter()
        .flat_map(|z| &z.members)
        .chain(&report.unassigned);
    let only = members.next().unwrap();
    assert_eq!(only.mechanic, MechanicId(3));
    assert_eq!(only.machines, row.machines);
    assert!(members.next().is_none());
}

#[test]
fn a_provider_cannot_round_a_positive_share_down_to_zero() {
    use metatorio_games::{Games, Provider};
    use metatorio_runtime::factorio::network::{
        FactoryClusterMember, FactoryClusterReport, Network, NetworkInput,
    };
    let mut rt = large_batch();
    let mut app = ecs_app::App::new()
        .add(metatorio_runtime::factorio::install_game)
        .add(metatorio_runtime::factorio::network::install_service);
    app.provide::<Provider>(
        Provider::new::<Network>(
            "rounded",
            "Rounded",
            "Drops tiny loads",
            std::sync::Arc::new(|input: NetworkInput<'_>| {
                let SolveStatus::Solved { mechanics, .. } = &input.solution.status else {
                    unreachable!()
                };
                assert!(mechanics[0].amount > 0. && mechanics[0].amount < 1e-9);
                Ok(FactoryClusterReport {
                    unassigned: vec![FactoryClusterMember {
                        mechanic: mechanics[0].mechanic,
                        name: "press".into(),
                        machines: 0.,
                        share: 1.,
                    }],
                    ..Default::default()
                })
            }),
        )
        .preferred(),
    );
    rt.install_games(app.try_finish(Games::assemble).unwrap())
        .unwrap();
    let err = Network::analyze(&snapshot(&rt), None).unwrap_err();
    assert!(err.contains("数量无效"), "{err}");
}

#[test]
fn factory_graph_does_not_invent_an_external_source_for_local_productivity() {
    use metatorio_runtime::{
        AppMessage, RecipeProductivity, SettingAction, analysis::AnalysisScope,
    };
    let mut press = recipe(json!([]), one_wire());
    press["allow_productivity"] = json!(true);
    press["maximum_productivity"] = json!(3.);
    let mut runtime = runtime(
        json!({"press":press}),
        json!({
           "targets":[{"id":10,"amount":1,"flow":wire()}],
           "overrides":[{"field":"recipe_productivity","value":[{"recipe":"press","productivity":1.0}]}]
        }),
    );
    let (p, f) = (ProjectId(1), FactoryId(2));
    let original = runtime.solve_snapshot_inputs(p, f).unwrap();
    let change = runtime
        .dispatch(AppMessage::Settings {
            project: p,
            target: Some(AnalysisScope::Factory(f)),
            action: SettingAction::SetRecipeProductivity {
                productivity: RecipeProductivity {
                    recipe: "press".into(),
                    productivity: 3.,
                },
            },
        })
        .unwrap();
    assert!(change.changed);
    assert!(!original.current(&runtime));
    let changed = runtime.solve_snapshot_inputs(p, f).unwrap();
    for (snap, expected) in [(&original, 0.5), (&changed, 0.25)] {
        let (solved, game) = snap.solve_with_environment().unwrap();
        let SolveStatus::Solved { mechanics, .. } = &solved.status else {
            panic!("{solved:?}")
        };
        assert_eq!(mechanics[0].amount, expected);
        let graph = extract_factory_graph(snap, &solved, &game, 45.).unwrap();
        assert_eq!(graph.edges.len(), 1, "{:?}", graph.edges);
        assert_eq!(graph.edges[0].rate, 1.);
        assert_eq!(
            graph.nodes[graph.edges[0].from].mechanic_id(),
            Some(snap.frame().mechanics[0].id)
        );
    }
}

#[test]
fn unconfigured_row_cannot_hide_a_positive_load() {
    let mut rt = runtime(
        json!({"press":recipe(json!([]),one_wire())}),
        json!({"targets":[{"id":10,"amount":1,"flow":wire()}]}),
    );
    let mut doc = rt.state().read_snapshot().export_document();
    doc.projects[0].factories[0].mechanics.push(
        serde_json::from_value(json!({"id":4,"enabled":true,"mechanic":{"type":"recipe"}}))
            .unwrap(),
    );
    rt.replace_workspace(metatorio_runtime::RuntimeState::new(doc).unwrap())
        .unwrap();
    let capture = snapshot(&rt);
    let (solved, game) = capture.solve_with_environment().unwrap();

    // The installed recipe still supplies the entire target. A balance
    // check alone cannot see an invented load on the unfinished card.
    let graph_with = |amount| {
        let mut result = solved.clone();
        let SolveStatus::Solved { mechanics, .. } = &mut result.status else {
            panic!("{solved:?}")
        };
        mechanics.retain(|row| row.mechanic != MechanicId(4));
        mechanics.push(metatorio_runtime::solve::MechanicSolution {
            mechanic: MechanicId(4),
            amount,
            cost: 0.,
            fuel_draws: None,
        });
        extract_factory_graph(&capture, &result, &game, 45.)
    };
    assert_eq!(graph_with(0.).unwrap().edges.len(), 1);
    let error = graph_with(1e-12).unwrap_err();
    assert!(
        error.contains("#4") && error.contains("无法展开"),
        "{error}"
    );
    assert!(graph_with(-1.).unwrap_err().contains("用量无效"));
}

#[test]
fn disabled_alias_cannot_relabel_the_active_graph_node() {
    let mut rt = runtime(
        json!({"cheap":recipe(json!([]),one_wire()),"expensive":recipe(json!([]),one_wire())}),
        json!({"targets":[{"id":10,"amount":1,"flow":wire()}]}),
    );
    let mut doc = rt.state().read_snapshot().export_document();
    let rows = &mut doc.projects[0].factories[0].mechanics;
    for row in rows.iter_mut() {
        row.id = MechanicId(0);
        row.enabled = row
            .mechanic
            .components()
            .recipe
            .is_some_and(|recipe| recipe.id == "cheap");
    }
    rt.replace_workspace(metatorio_runtime::RuntimeState::new(doc).unwrap())
        .unwrap();
    let g = graph(&snapshot(&rt));
    assert!(
        g.nodes
            .iter()
            .any(|m| m.mechanic_id() == Some(MechanicId(0)) && m.name == "cheap")
    );
    assert!(!g.nodes.iter().any(|m| m.name == "expensive"));
}

/// The display title and the required terrain deliberately coincide.
/// Only the pump abstracts a natural source. The washer still needs the
/// pump's shipment and must remain eligible for factory partitioning.
#[cfg(feature = "highs")]
#[test]
fn a_tiled_processor_still_receives_the_real_intake_shipment() {
    use metatorio_core::{
        Process, ProcessKey,
        process::{Declaration, offshore},
    };
    use metatorio_games::{Games, Provider};
    use metatorio_runtime::{
        AppMessage, ApplicationAction, FactoryAction, MechanicAction, MechanicKind, NewMechanic,
        ScopeAction, SelectionEdit, TableAction, TargetAction,
        factorio::{self, processes},
    };

    let raw = json!({
        "quality":{"normal":{"level":0}},
        "tile":{"lake":{"fluid":"water"}},
        "fluid":{"water":{"default_temperature":15,"max_temperature":100}},
        "item":{"wire":{"stack_size":50}},
        "offshore-pump":{"pump":{"pumping_speed":1,"energy_source":{"type":"void"}}},
        "container":{"washer":{"inventory_size":1,"collision_box":[[0,0],[1,1]]}}
    });
    let mut app = ecs_app::App::new()
        .add(factorio::install)
        .add(metatorio_network::install);
    app.provide::<Provider>(processes::compiled_provider(
        "tidal",
        1,
        "washing",
        "test",
        |_| {
            Ok(vec![Declaration {
                id: "job".into(),
                title: "地格抽取".into(),
                facets: vec![],
                process: Process {
                    machine: "washer".into(),
                    required_tile: Some("lake".into()),
                    watts: 0.,
                    ports: vec![
                        (
                            DualVar::Fluid {
                                name: "water".into(),
                                temperature: Temperature::from(15).point(),
                            },
                            -2.,
                        ),
                        (DualVar::Item("wire".into()), 1.),
                    ],
                },
            }])
        },
    ));
    let mut rt = Runtime::new();
    rt.install_games(app.try_finish(Games::assemble).unwrap())
        .unwrap();
    let store =
        PrototypeStore::load_with(&raw, |builder| rt.catalog_passes().attach(builder)).unwrap();
    rt.install_context("test".into(), store).unwrap();
    rt.set_active_context(Some("test".into()));
    let new = rt
        .dispatch(AppMessage::Application(ApplicationAction::NewProject {
            name: "shore".into(),
        }))
        .unwrap()
        .created;
    let (project, factory) = (new.projects[0], new.factories[0]);
    let add = |action| AppMessage::Factory {
        project,
        factory,
        action,
    };
    rt.dispatch(AppMessage::edit(
        project,
        factory,
        ScopeAction::SetStrictSource { strict: true },
    ))
    .unwrap();
    let [pump, washer] = [
        offshore::Choice {
            tile: "lake".into(),
            machine: "pump".into(),
        }
        .key(),
        ProcessKey::new("tidal", 1, &"job".to_owned()).unwrap(),
    ]
    .map(|key| {
        let row = NewMechanic::new(MechanicKind::Process)
            .with(MechanicAction::Select(SelectionEdit::Process(key)));
        rt.dispatch(AppMessage::edit(project, factory, row.at(None)))
            .unwrap()
            .created
            .mechanics[0]
    });
    rt.dispatch(add(FactoryAction::Table(TableAction::Target(
        TargetAction::Add {
            id: None,
            flow: DualVar::Item("wire".into()),
            amount: 1.,
        },
    ))))
    .unwrap();
    let g = graph(&rt.solve_snapshot_inputs(project, factory).unwrap());
    let node = |id| {
        g.nodes
            .iter()
            .find(|n| n.mechanic_id() == Some(id))
            .unwrap()
    };
    let (source, processor) = (node(pump), node(washer));
    assert_eq!(source.name, "地格抽取 · lake");
    assert_eq!(processor.name, source.name);
    assert!(source.is_external_source);
    assert!(!processor.is_external_source);
    assert_eq!(
        (source.setup_complexity, processor.setup_complexity),
        (0., 1.)
    );
    let supply = shipment(
        &g,
        DualVar::Fluid {
            name: "water".into(),
            temperature: Temperature::from(15).point(),
        },
    );
    assert_eq!((supply.from, supply.to), (source.id, processor.id));
    assert!((supply.rate - 2.).abs() < 1e-9);
}
