//! Fixed solves, real physical columns and their activated transfer diagnostics.
use metatorio_core::{
    DualVar, IdWithQuality, LocalActivity, Location, RecipeMechanic, Resource, SpoilMechanic,
    Temperature, dual_var::role as port,
};
use metatorio_data::store::PrototypeStore;
use metatorio_factorio_engine::{SolveResult, SolveStatus};
use metatorio_factorio_model::{FactoryId, MechanicId, ProductionEntry, ProjectId};
use metatorio_factorio_network::{FactoryGraph, extract_factory_graph, partition};
use metatorio_factorio_output::Settlement;
use metatorio_factorio_project::{AppDocument, FactoryDocument, ProjectDocument};
use metatorio_network::{FlowEdge, Graph, Node, Role, SplitCostConfig, fafp_ns_partition};
use metatorio_runtime::{
    FactorySnapshot, Runtime, ScopedSolution,
    factorio::network::{FactoryClusterAnchor, FactoryClusterMember, Network},
};
use serde_json::{Value, json};

fn recipe(ingredients: Value, results: Value) -> Value {
    json!({"category":"crafting","energy_required":1,"enabled":true,
           "ingredients":ingredients,"results":results})
}

fn runtime(recipes: Value, factory: Value) -> Runtime {
    runtime_with_machine(recipes, factory, "mill")
}

fn runtime_with_machine(recipes: Value, factory: Value, machine: &str) -> Runtime {
    let dump = json!({
        "quality":{"normal":{"level":0,"next":"rare","next_probability":1.0},"rare":{"level":2}},
        "planet":{"nauvis":{}},
        "item":{"ore":{"stack_size":100},"wire":{"stack_size":100},"wire@rare":{"stack_size":100}},
        "fluid":{"water":{"default_temperature":15,"max_temperature":500,"heat_capacity":"200J"}},
        "assembling-machine":{(machine):{
            "crafting_categories":["crafting"],"crafting_speed":1,
            "fluid_boxes":[{"production_type":"input","volume":100,"pipe_connections":[]},
                           {"production_type":"output","volume":100,"pipe_connections":[]}],
            "energy_source":{"type":"void"},"collision_box":[[-0.5,-0.5],[0.5,0.5]]
        }},
        "recipe":recipes
    });
    let rows = recipes.as_object().unwrap().keys().map(|name| {
        LocalActivity::recipe(RecipeMechanic {
            recipe: name.as_str().into(),
            machine: machine.into(),
            ..Default::default()
        })
    });
    configured(dump, factory, rows)
}

fn configured(
    dump: Value,
    mut factory: Value,
    rows: impl IntoIterator<Item = LocalActivity>,
) -> Runtime {
    if factory.get("strict_source").is_none() {
        factory["strict_source"] = json!(true);
    }
    let mut factory: FactoryDocument = serde_json::from_value(factory).unwrap();
    factory.id = FactoryId(2);
    factory.mechanics = rows
        .into_iter()
        .enumerate()
        .map(|(i, activity)| ProductionEntry {
            id: MechanicId(3 + i as u64),
            enabled: true,
            mechanic: activity.into(),
        })
        .collect();
    let doc = AppDocument::from_projects(vec![ProjectDocument {
        id: ProjectId(1),
        context_id: Some("test".into()),
        scopes: vec![factory],
        ..Default::default()
    }]);
    let mut rt = Runtime::from_document(doc).unwrap();
    // No stock network is installed by the Factorio document reader.
    assert!(rt.games().select::<Network>(None).is_err());
    rt.install_games(
        ecs_app::App::new()
            .add(metatorio_runtime::factorio::install_game)
            .add(metatorio_runtime::factorio::network::install_service)
            .add(metatorio_factorio_network::install_providers::<Network>)
            .try_finish(metatorio_games::Games::assemble)
            .unwrap(),
    )
    .unwrap();
    let store = PrototypeStore::load_with(&dump, |b| rt.catalog_passes().attach(b)).unwrap();
    rt.install_context("test".into(), store).unwrap();
    rt
}

fn snapshot(rt: &Runtime) -> FactorySnapshot {
    rt.factory_snapshot(ProjectId(1), FactoryId(2)).unwrap()
}

fn settlement(s: &FactorySnapshot, result: &SolveResult) -> Result<Settlement, String> {
    s.settlement(result)
}

fn solved_graph(
    snapshot: &FactorySnapshot,
    result: &ScopedSolution,
) -> Result<FactoryGraph, String> {
    extract_factory_graph(&snapshot.delivery(result)?, 45.)
}

fn graph(input: &FactorySnapshot) -> FactoryGraph {
    let result = input.solve().unwrap();
    assert!(
        matches!(result.status, SolveStatus::Solved { .. }),
        "{result:?}"
    );
    solved_graph(input, &result).unwrap()
}

fn item(name: impl Into<IdWithQuality>) -> Resource {
    DualVar::item(name.into()).into()
}

fn wire() -> Resource {
    item("wire")
}

fn water(lo: f64, hi: f64) -> Resource {
    DualVar::fluid("water".into(), Temperature::range([lo, hi]).unwrap()).into()
}

fn shipment(g: &FactoryGraph, material: Resource) -> &FlowEdge<Resource> {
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
    assert_eq!(g.nodes[g.edges[0].from].data.name, "press");
    assert!(g.nodes[g.edges[0].to].role == Role::Demand);
}

#[test]
fn returned_catalyst_and_a_cancelled_order_need_no_transport() {
    let ore = item("ore");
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
    assert_eq!(shipment(&g, wire()).rate, 1.);
}

#[test]
fn purchased_rare_wire_cannot_supply_the_normal_order() {
    let rare = item(IdWithQuality::new("wire", "rare"));
    let literal = item("wire@rare");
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
    let normal = shipment(&g, wire());
    let imported = shipment(&g, rare);
    assert_eq!(
        (g.nodes[normal.from].data.name.as_str(), normal.rate),
        ("press", 1.)
    );
    assert!(g.nodes[imported.from].role == Role::Boundary);
    assert_eq!(imported.rate, 2.);
    let tagged = shipment(&g, literal);
    assert_eq!(tagged.rate, 3.);
    assert_ne!(tagged.to, imported.to);
    assert_ne!(g.nodes[tagged.to].data.name, g.nodes[imported.to].data.name);
}

#[test]
fn identical_presses_do_not_pool_shipments_across_two_sites_on_one_planet() {
    use metatorio_factorio_project::{AppMessage, MechanicListAction, ScopeAction, TargetAction};
    let planet = Location::planet("nauvis");
    let dock = planet.clone().named("dock");
    let here = Resource::new(planet.clone(), wire().flow);
    let there = Resource::new(dock.clone(), wire().flow);
    let mut rt = runtime(
        json!({"press":recipe(json!([]),one_wire())}),
        json!({"settings":{"planet":"nauvis"}}),
    );
    let edit = |action| AppMessage::edit(ProjectId(1), FactoryId(2), action);
    let first = rt
        .state()
        .read_scope(ProjectId(1), FactoryId(2))
        .unwrap()
        .row(0)
        .id;
    let second = rt
        .dispatch(edit(ScopeAction::MechanicList(MechanicListAction::Clone {
            mechanic: first,
        })))
        .unwrap()
        .created
        .mechanics[0];
    // The first press inherits the factory site. Order the two outputs in
    // reverse order to catch any positional pairing of the identical cargo.
    for action in [
        ScopeAction::SetMechanicLocation {
            mechanic: second,
            location: Some(dock),
        },
        ScopeAction::Target(TargetAction::add(there.clone(), 3.)),
        ScopeAction::Target(TargetAction::add(here.clone(), 2.)),
    ] {
        rt.dispatch(edit(action)).unwrap();
    }
    let s = snapshot(&rt);
    let solved = s.solve().unwrap();
    let delivery = s.delivery(&solved).unwrap();
    let g = extract_factory_graph(&delivery, 45.).unwrap();
    assert_eq!(g.edges.len(), 2);
    for (key, source, rate) in [(here.clone(), first, 2.), (there, second, 3.)] {
        let edge = shipment(&g, key);
        assert_eq!(
            (g.nodes[edge.from].data.mechanic_id(), edge.rate),
            (Some(source), rate)
        );
        assert!(
            matches!(&g.nodes[edge.to].data.anchor,FactoryClusterAnchor::Flow(k) if k==edge.material.as_ref())
        );
    }
    let mut report = partition(&delivery, &SplitCostConfig::default(), true).unwrap();
    assert_eq!(report.zones.len(), 2);
    let zone = report
        .zones
        .iter()
        .position(|z| z.members.iter().any(|m| m.mechanic == first))
        .unwrap();
    report.zones[zone].anchor = Some(FactoryClusterAnchor::Flow(here.clone()));
    report.validate(&delivery).unwrap();
    report.zones[zone].anchor = Some(FactoryClusterAnchor::Flow(Resource::new(
        planet.named("other"),
        here.flow,
    )));
    assert!(report.validate(&delivery).is_err());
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
    assert!(g.nodes[g.edges[0].to].role == Role::Demand);
}

#[test]
fn overlapping_weighted_targets_use_each_observed_export_once() {
    let ore = item("ore");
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
    assert_eq!(shipment(&g, item("ore")).rate, 2.);
    assert_eq!(shipment(&g, wire()).rate, 1.);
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
    let result = s.solve().unwrap();
    assert_eq!(result.report.transfers.len(), 1, "{result:?}");
    let g = solved_graph(&s, &result).unwrap();
    let mut paths: Vec<_> = g
        .edges
        .iter()
        .filter(|e| e.material.flow.is::<port::Fluid>())
        .map(|e| {
            (
                g.nodes[e.from].data.name.as_str(),
                g.nodes[e.to].data.name.as_str(),
                e.rate,
            )
        })
        .collect();
    paths.sort_by_key(|&(from, to, _)| (from, to));
    assert_eq!(paths, [("feed", "heater", 1.), ("heater", "press", 1.)]);
}

#[test]
fn cooling_and_interval_transfers_form_one_material_route_in_either_order() {
    // No physical machine. Force the two intermediate grades above the
    // receiving interval. The last edge delivers and cools at once.
    let rt = runtime(
        json!({}),
        json!({
            "strict_sink":false,
            "external_inputs":[{"id":10,"flow":water(200.,200.),"penalty":1}],
            "targets":[{"id":11,"flow":water(165.,165.),"amount":0},
                       {"id":12,"flow":water(50.,50.),"amount":0}],
            "target_expressions":[{"id":13,"constant":2,"terms":[
                {"id":14,"flow":water(15.,30.),"coefficient":2}
            ]}]
        }),
    );
    let s = snapshot(&rt);
    let point = s.solve().unwrap();
    let mut delivery = s.delivery(&point).unwrap();
    let mut result = point.clone().into_result();
    let transfers = &result.report.transfers;
    assert_eq!(transfers.len(), 3, "{result:?}");
    assert!(
        transfers
            .iter()
            .all(|t| t.amount == 1. && t.heat.as_ref().is_some_and(|(_, w)| *w > 0.))
    );
    let watts = transfers
        .iter()
        .filter_map(|t| t.heat.as_ref().map(|(_, w)| *w))
        .sum::<f64>();
    assert!((34_000. ..=37_000.).contains(&watts), "{transfers:?}");
    for reversed in [false, true] {
        if reversed {
            result.report.transfers.reverse();
            delivery.settlement = settlement(&s, &result).unwrap();
        }
        let g = extract_factory_graph(&delivery, 45.).unwrap();
        assert_eq!(g.nodes.len(), 2);
        assert_eq!(g.edges.len(), 1);
        let edge = &g.edges[0];
        assert!(g.nodes[edge.from].role == Role::Boundary);
        assert!(g.nodes[edge.to].role == Role::Demand);
        assert_eq!(*edge.material, water(15., 30.));
        assert!(matches!(
            &g.nodes[edge.to].data.anchor,
            FactoryClusterAnchor::Flow(flow) if flow == edge.material.as_ref()
        ));
        assert_eq!(edge.rate, 1.);
        assert_eq!(edge.logistics_weight, 1. / 4800.);
    }
    // A valid material route cannot authenticate two fictitious heat
    // yields, even when every rate and the total heat are unchanged.
    let mut crossed = result.clone();
    crossed.report.transfers[0].heat.as_mut().unwrap().0.flow = DualVar::fluid_heat("steam".into());
    assert!(settlement(&s, &crossed).is_err());
    result.report.transfers[0].heat.as_mut().unwrap().1 += 1.;
    result.report.transfers[1].heat.as_mut().unwrap().1 -= 1.;
    assert!(settlement(&s, &result).is_err());
    // Clearing a receipt must not re-enable an implicit name-only join.
    result.report.transfers.clear();
    assert!(settlement(&s, &result).is_err());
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
            "external_inputs":[{"id":10,"flow":water(200.,200.),"penalty":1}],
            "targets":[{"id":11,"flow":wire(),"amount":1},
                       {"id":12,"flow":item("ore"),"amount":1},
                       {"id":13,"flow":water(15.,30.),"amount":10}]
        }),
    );
    let s = snapshot(&rt);
    let result = s.solve().unwrap();
    let mut rates = result
        .report
        .transfers
        .iter()
        .map(|t| t.amount)
        .collect::<Vec<_>>();
    rates.sort_by(f64::total_cmp);
    assert_eq!(rates, [7., 10.], "{result:?}");
    let g = solved_graph(&s, &result).unwrap();
    let mut paths: Vec<_> = g
        .edges
        .iter()
        .filter(|e| e.material.flow.is::<port::Fluid>())
        .map(|e| {
            assert!(g.nodes[e.to].role == Role::Demand);
            (g.nodes[e.from].data.name.as_str(), e.rate)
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
            ("ext · water (200 °C)", purchase.amount),
            ("hot", 6.)
        ]
    );
    assert_eq!(paths.iter().map(|p| p.1).sum::<f64>(), 10.);
    let direct = partition(
        &s.delivery(&result).unwrap(),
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
                g.nodes[e.from].data.name.as_str(),
                g.nodes[e.to].data.name.as_str(),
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
    let ore = item("ore");
    let mut rt = runtime(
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
    let point = s.solve().unwrap();
    let mut delivery = s.delivery(&point).unwrap();
    let mut result = point.clone().into_result();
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
    for reversed in [false, true] {
        if reversed {
            result.report.supplies.reverse();
            delivery.settlement = settlement(&s, &result).unwrap();
        }
        let g = extract_factory_graph(&delivery, 45.).unwrap();
        assert_eq!(
            paths(&g),
            [
                ("ext · ore", "target · ore", 4.),
                ("ext · wire", "target · wire", 2.),
            ]
        );
    }
    // An empty activity vector also describes a *failed* delivery if a
    // receipt is lost. Rechecking the two equations must catch this even
    // when there would otherwise be no port at all to route.
    let mut stale = rt.state().read_snapshot().export_document();
    stale.projects[0].scopes[0].external_inputs.clear();
    rt.replace_workspace(metatorio_factorio_project::RuntimeState::new(stale).unwrap())
        .unwrap();
    assert!(snapshot(&rt).settlement(&result).is_err());
    result.report.supplies.clear();
    assert!(settlement(&s, &result).is_err());
}

#[test]
fn equal_local_revisions_do_not_authorize_a_foreign_solution() {
    let left = large_batch();
    let right = large_batch();
    let a = snapshot(&left);
    let b = snapshot(&right);
    assert_eq!(
        (a.project, a.revision, a.context_generation),
        (b.project, b.revision, b.context_generation)
    );
    let answer = a.solve().unwrap();
    assert!(solved_graph(&a, &answer).is_ok());
    assert!(solved_graph(&b, &answer).is_err());
    assert!(!graph(&b).nodes.is_empty());
    let wire: ScopedSolution =
        serde_json::from_value(serde_json::to_value(&answer).unwrap()).unwrap();
    assert!(settlement(&a, &wire).is_ok());
    assert!(a.delivery(&wire).is_err());
    assert!(
        a.delivery(&ScopedSolution::detached(answer.into_result()))
            .is_err()
    );
}

fn press() -> Value {
    json!({"press": recipe(json!([{"type":"item","name":"ore","amount":3}]), one_wire())})
}

#[test]
fn a_negative_order_supplies_only_its_share_and_cannot_replace_a_missing_purchase() {
    let ore = item("ore");
    let rt = runtime(
        press(),
        json!({
            "targets":[{"id":10,"amount":1,"flow":wire()}, {"id":11,"amount":-2,"flow":ore}],
            "external_inputs":[{"id":12,"flow":ore,"penalty":2}]
        }),
    );
    let s = snapshot(&rt);
    let result = s.solve().unwrap();
    assert_eq!(result.report.supplies.len(), 1);
    let purchase = &result.report.supplies[0];
    assert_eq!((purchase.amount, purchase.cost), (1., 2.));
    let g = solved_graph(&s, &result).unwrap();
    assert_eq!(
        paths(&g),
        [
            ("ext · ore", "press", 1.),
            ("press", "target · wire", 1.),
            ("reverse · ore", "press", 2.),
        ]
    );
    let mut missing = result.into_result();
    missing.report.supplies.clear();
    assert!(settlement(&s, &missing).is_err());
}

#[test]
fn a_zero_weight_member_obeys_the_same_supply_policy_as_an_omitted_one() {
    let ore = item("ore");
    for factory in [
        json!({"strict_source":false,"targets":[{"id":10,"amount":1,"flow":wire()}]}),
        json!({"strict_source":false, "target_expressions":[{"id":10,"constant":1,"terms":[
            {"id":11,"flow":wire(),"coefficient":1}, {"id":12,"flow":ore,"coefficient":0}
        ]}]}),
    ] {
        let s = snapshot(&runtime(press(), factory));
        let result = s.solve().unwrap();
        assert!(result.report.supplies.is_empty());
        let g = solved_graph(&s, &result).unwrap();
        assert_eq!(
            paths(&g),
            [("open · ore", "press", 3.), ("press", "target · wire", 1.),]
        );
    }
    let mut closed = json!({"strict_source":true, "target_expressions":[{"id":10,"constant":1,"terms":[
        {"id":11,"flow":wire(),"coefficient":1}, {"id":12,"flow":ore,"coefficient":-0.}
    ]}]});
    let s = snapshot(&runtime(press(), closed.clone()));
    let infeasible = s.solve().unwrap();
    assert!(matches!(
        infeasible.status,
        SolveStatus::NotSolved {
            reason: metatorio_solver::FailureReason::Infeasible,
            ..
        }
    ));
    closed["external_inputs"] = json!([{"id":13,"flow":ore,"penalty":0.}]);
    let g = graph(&snapshot(&runtime(press(), closed)));
    assert_eq!(
        paths(&g),
        [("ext · ore", "press", 3.), ("press", "target · wire", 1.)]
    );
    // A declared input remains a real purchase even with loose balances.
    let s = snapshot(&runtime(
        press(),
        json!({
            "strict_source":false,"targets":[{"id":10,"amount":1,"flow":wire()}],
            "external_inputs":[{"id":11,"flow":ore,"penalty":0}]
        }),
    ));
    let result = s.solve().unwrap();
    assert_eq!(result.report.supplies[0].amount, 3.);
    let g = solved_graph(&s, &result).unwrap();
    assert_eq!(
        paths(&g),
        [("ext · ore", "press", 3.), ("press", "target · wire", 1.)]
    );
    let mut missing = result.into_result();
    missing.report.supplies.clear();
    assert!(settlement(&s, &missing).is_err());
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
    assert_eq!(paths(&g), [("press", "target · wire", 1.)]);
}

#[test]
fn an_explicit_sale_is_a_separate_shipment_even_at_a_purchase_port() {
    use metatorio_factorio_engine::analysis::SupplyUsage;
    use metatorio_production::{BalanceModel, ProductionSolution, Trade, analysis::Model};

    // The editor has no sale command. Use the production adapter to settle
    // the same order under a contract to buy at least 5 and sell any excess.
    let s = snapshot(&runtime(
        json!({}),
        json!({
            "targets":[{"id":10,"amount":3,"flow":wire()}],
            "external_inputs":[{"id":11,"flow":wire(),"penalty":2}]
        }),
    ));
    let point = s.solve().unwrap();
    let mut delivery = s.delivery(&point).unwrap();
    let mut result = point.clone().into_result();
    let item = wire();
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
    let receipt = |t: Trade<Resource>| SupplyUsage {
        resource: t.resource,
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
    delivery.settlement = settlement(&s, &result).unwrap();
    let g = extract_factory_graph(&delivery, 45.).unwrap();
    assert_eq!(
        paths(&g),
        [
            ("ext · wire", "dispose · wire", 2.),
            ("ext · wire", "target · wire", 3.),
        ]
    );
    let sale = result.report.disposals[0].clone();
    result.report.disposals.push(sale);
    assert!(settlement(&s, &result).is_err());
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
            "external_inputs":[{"id":11,"penalty":1,"flow":item("ore")}]
        }),
    )
}

#[test]
fn large_batches_keep_the_real_fraction_of_a_machine_and_small_purchases() {
    let s = snapshot(&large_batch());
    let g = graph(&s);
    let (id, row) = g
        .nodes
        .iter()
        .enumerate()
        .find(|(_, n)| n.data.mechanic_id() == Some(MechanicId(3)))
        .unwrap();
    assert!((row.units / 5e-10 - 1.).abs() < 1e-12);
    let ore = shipment(&g, item("ore"));
    assert!(g.nodes[ore.from].role == Role::Boundary);
    assert_eq!(ore.to, id);
    assert!((ore.rate / 5e-7 - 1.).abs() < 1e-12);
    let (_, report) = Network::analyze(&s, None).unwrap();
    let mut members = report
        .zones
        .iter()
        .flat_map(|z| &z.members)
        .chain(&report.unassigned);
    let only = members.next().unwrap();
    assert_eq!(only.mechanic, MechanicId(3));
    assert_eq!(only.machines, row.units);
    assert!(members.next().is_none());
}

#[test]
fn a_provider_cannot_round_a_positive_share_down_to_zero() {
    use metatorio_games::{Games, Provider};
    use metatorio_runtime::factorio::network::{FactoryClusterReport, Solution};
    let mut rt = large_batch();
    let mut app = ecs_app::App::new()
        .add(metatorio_runtime::factorio::install_game)
        .add(metatorio_runtime::factorio::network::install_service);
    for (id, round) in [("rounded", true), ("exact", false)] {
        app.provide::<Provider>(Provider::new::<Network>(
            id,
            id,
            "Route one press",
            std::sync::Arc::new(move |input: &Solution<'_>| {
                let machine = input
                    .activities
                    .iter()
                    .find(|a| a.machines().is_some())
                    .unwrap();
                let amount = machine.machines().unwrap();
                assert!(amount > 0. && amount < 1e-9);
                Ok(FactoryClusterReport {
                    unassigned: vec![FactoryClusterMember {
                        mechanic: machine.row.mechanic,
                        name: "press".into(),
                        machines: if round { 0. } else { amount },
                        share: 1.,
                    }],
                    ..Default::default()
                })
            }),
        ));
    }
    rt.install_games(app.try_finish(Games::assemble).unwrap())
        .unwrap();
    let capture = snapshot(&rt);
    let (_, valid) = Network::analyze(&capture, Some("exact")).unwrap();
    assert!(valid.unassigned[0].machines > 0.);
    assert!(Network::analyze(&capture, Some("rounded")).is_err());
}

#[test]
fn factory_graph_does_not_invent_an_external_source_for_local_productivity() {
    use metatorio_factorio_project::{AppMessage, RecipeProductivity, SettingAction};
    let mut press = recipe(json!([]), one_wire());
    press["allow_productivity"] = json!(true);
    press["maximum_productivity"] = json!(3.);
    let mut runtime = runtime(
        json!({"press":press}),
        json!({
           "targets":[{"id":10,"amount":1,"flow":wire()}]
        }),
    );
    let (p, f) = (ProjectId(1), FactoryId(2));
    let adjust = |productivity| AppMessage::Settings {
        project: p,
        target: Some(f),
        action: SettingAction::SetRecipeProductivity {
            productivity: RecipeProductivity {
                recipe: "press".into(),
                productivity,
            },
        },
    };
    runtime.dispatch(adjust(1.)).unwrap();
    let original = runtime.factory_snapshot(p, f).unwrap();
    let change = runtime.dispatch(adjust(3.)).unwrap();
    assert!(change.changed);
    assert!(!original.current(&runtime));
    let changed = runtime.factory_snapshot(p, f).unwrap();
    for (snap, expected) in [(&original, 0.5), (&changed, 0.25)] {
        let solved = snap.solve().unwrap();
        let SolveStatus::Solved { mechanics, .. } = &solved.status else {
            panic!("{solved:?}")
        };
        assert_eq!(mechanics[0].amount, expected);
        let graph = solved_graph(snap, &solved).unwrap();
        assert_eq!(graph.edges.len(), 1, "{:?}", graph.edges);
        assert_eq!(graph.edges[0].rate, 1.);
        assert_eq!(
            graph.nodes[graph.edges[0].from].data.mechanic_id(),
            Some(snap.frame().mechanics[0].id)
        );
    }
}

#[test]
fn an_unconfigured_row_cannot_supply_a_network_member() {
    let mut rt = runtime(
        json!({"press":recipe(json!([]),one_wire())}),
        json!({"targets":[{"id":10,"amount":1,"flow":wire()}]}),
    );
    let mut doc = rt.state().read_snapshot().export_document();
    doc.projects[0].scopes[0].mechanics.push(ProductionEntry {
        id: MechanicId(4),
        enabled: true,
        ..Default::default()
    });
    rt.replace_workspace(metatorio_factorio_project::RuntimeState::new(doc).unwrap())
        .unwrap();
    let capture = snapshot(&rt);
    let solved = capture.solve().unwrap();

    let delivery = capture.delivery(&solved).unwrap();
    assert!(delivery.enabled.contains_key(&MechanicId(4)));
    let g = extract_factory_graph(&delivery, 45.).unwrap();
    assert_eq!(paths(&g), [("press", "target · wire", 1.)]);
    assert!(
        !g.nodes
            .iter()
            .any(|n| n.data.mechanic_id() == Some(MechanicId(4)))
    );

    // The card exists in the editor, but even a tiny load reported by
    // a provider must belong to a machine in the published solution.
    let mut report = partition(&delivery, &SplitCostConfig::default(), true).unwrap();
    report.validate(&delivery).unwrap();
    report.unassigned.push(FactoryClusterMember {
        mechanic: MechanicId(4),
        name: "unfinished".into(),
        machines: 1e-12,
        share: 1.,
    });
    assert!(report.validate(&delivery).is_err());
}

#[test]
fn disabled_alias_cannot_relabel_the_active_graph_node() {
    let mut rt = runtime(
        json!({"cheap":recipe(json!([]),one_wire()),"expensive":recipe(json!([]),one_wire())}),
        json!({"targets":[{"id":10,"amount":1,"flow":wire()}]}),
    );
    let mut doc = rt.state().read_snapshot().export_document();
    let rows = &mut doc.projects[0].scopes[0].mechanics;
    for row in rows.iter_mut() {
        row.id = MechanicId(0);
        row.enabled = row
            .mechanic
            .components()
            .recipe
            .is_some_and(|recipe| recipe.id == "cheap");
    }
    rt.replace_workspace(metatorio_factorio_project::RuntimeState::new(doc).unwrap())
        .unwrap();
    let g = graph(&snapshot(&rt));
    assert!(
        g.nodes
            .iter()
            .any(|m| m.data.mechanic_id() == Some(MechanicId(0)) && m.data.name == "cheap")
    );
    assert!(!g.nodes.iter().any(|m| m.data.name == "expensive"));
}

/// A single display name and terrain. Only the first installation adds
/// water. The next one moves it between two independent inventories and
/// the last one consumes it in a different operating mode of the pump.
#[cfg(feature = "highs")]
#[test]
fn one_shore_source_can_supply_a_transfer_and_a_processor() {
    use metatorio_core::mechanic::MechanicKind;
    use metatorio_core::{
        Process, ProcessKey,
        process::{Declaration, offshore},
    };
    use metatorio_factorio_catalog::preset::{MechanicAction, NewMechanic, SelectionEdit};
    use metatorio_factorio_catalog::processes;
    use metatorio_factorio_project::{AppMessage, ApplicationAction, ScopeAction, TargetAction};
    use metatorio_games::{Games, Provider};
    use metatorio_runtime::factorio;

    let raw = json!({
           "quality":{"normal":{"level":0}},
    "planet":{"nauvis":{},"vulcanus":{}},
           "tile":{"lake":{"fluid":"water"}},
           "fluid":{"water":{"default_temperature":15,"max_temperature":100}},
           "item":{"wire":{"stack_size":50}},
    "offshore-pump":{"pump":{"pumping_speed":1,"energy_source":{"type":"void"}}}
       });
    let mut app = ecs_app::App::new()
        .add(factorio::install)
        .add(metatorio_runtime::factorio::network::install_service)
        .add(metatorio_factorio_network::install_providers::<Network>);
    app.provide::<Provider>(processes::compiled_provider(
        "tidal",
        1,
        "washing",
        "test",
        |_| {
            let mode = |id: &str, input: Resource, output: Resource, rate| Declaration {
                id: id.into(),
                title: "地格抽取".into(),
                facets: vec![],
                process: Process {
                    machine: Some("pump".into()),
                    required_tile: Some("lake".into()),
                    ports: vec![(input, -2.), (output, rate)],
                    ..Default::default()
                },
            };
            let water = DualVar::fluid("water".into(), Temperature::from(15).point());
            Ok(vec![
                mode(
                    "ferry",
                    Resource::new(Location::planet("vulcanus"), water.clone()),
                    water.clone().into(),
                    2.,
                ),
                mode("job", water.into(), DualVar::item("wire".into()).into(), 1.),
            ])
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
    let (project, factory) = (new.projects[0], new.single_factory().unwrap());
    let add = |action| AppMessage::edit(project, factory, action);
    rt.dispatch(AppMessage::edit(
        project,
        factory,
        ScopeAction::SetStrictSource { strict: true },
    ))
    .unwrap();
    let [pump, lift, washer] = [
        (
            offshore::Choice {
                tile: "lake".into(),
                machine: "pump".into(),
            }
            .into(),
            Some(Location::planet("vulcanus")),
        ),
        (
            ProcessKey::new("tidal", 1, &"ferry".to_owned())
                .unwrap()
                .into(),
            None,
        ),
        (
            ProcessKey::new("tidal", 1, &"job".to_owned())
                .unwrap()
                .into(),
            None,
        ),
    ]
    .map(|(key, location)| {
        let row = NewMechanic::new(MechanicKind::Process)
            .with(MechanicAction::Select(SelectionEdit::Process(key)));
        rt.dispatch(AppMessage::edit(
            project,
            factory,
            ScopeAction::place(row, location),
        ))
        .unwrap()
        .created
        .mechanics[0]
    });
    rt.dispatch(add(ScopeAction::Target(TargetAction::Add {
        id: None,
        resource: DualVar::item("wire".into()).into(),
        amount: 1.,
    })))
    .unwrap();
    let g = graph(&rt.factory_snapshot(project, factory).unwrap());
    let node = |id| {
        g.nodes
            .iter()
            .enumerate()
            .find(|(_, n)| n.data.mechanic_id() == Some(id))
            .unwrap()
    };
    let ((source_id, source), (processor_id, processor)) = (node(pump), node(washer));
    let (lift_id, transfer) = node(lift);
    assert_eq!(transfer.data.name, source.data.name);
    assert_eq!(transfer.role, Role::Activity);
    assert_eq!(processor.data.name, source.data.name);
    assert_eq!(source.role, Role::Boundary);
    assert_eq!(processor.role, Role::Activity);
    let p = fafp_ns_partition(&g, &SplitCostConfig::default(), true).unwrap();
    assert_eq!(
        p.placements[source_id],
        metatorio_network::NodePlacement::Boundary
    );
    assert!(matches!(
        p.placements[processor_id],
        metatorio_network::NodePlacement::SingleZone(_)
    ));
    for (site, from, to) in [
        ("vulcanus", source_id, lift_id),
        ("nauvis", lift_id, processor_id),
    ] {
        let supply = shipment(
            &g,
            Resource::new(Location::planet(site), water(15., 15.).flow),
        );
        assert_eq!((supply.from, supply.to), (from, to));
        assert!((supply.rate - 2.).abs() < 1e-9);
    }
}

#[test]
fn parallel_links_share_only_identical_receiving_materials() {
    use metatorio_core::{
        ResourceId,
        dimensions::{DimensionValue, Dimensions},
    };
    let mut g: Graph<usize, Resource> = Graph {
        nodes: (0..8)
            .map(|i| Node {
                data: i,
                role: Role::Activity,
                units: 1.,
                distinct_outputs: 1,
            })
            .collect(),
        edges: (0..8)
            .map(|from| {
                let rate = if from % 4 == 3 { 0.1 } else { 10. };
                FlowEdge {
                    from,
                    to: (from + 1) % 8,
                    rate,
                    logistics_weight: rate,
                    material: item(format!("product-{from}")).into(),
                }
            })
            .collect(),
    };
    let literal = item("gear@rare");
    g.edges[3].material = literal.clone().into();
    let channel = |member: &str| Resource {
        dimensions: Dimensions::new([DimensionValue {
            axis: ResourceId::new("transport", 1, "lane").unwrap(),
            member: member.into(),
        }])
        .unwrap(),
        ..item("gear@rare")
    };
    for material in [
        literal, // Same value in another allocation shares its interface.
        item(IdWithQuality::new("gear", "rare")),
        item("water"),
        channel("north"),
        channel("south"),
        channel("north"),
        water(15., 15.),
        water(15., 200.),
        water(200., 200.),
        water(200., 200.),
    ] {
        g.edges.push(FlowEdge {
            from: 3,
            to: 4,
            material: material.into(),
            rate: 0.01,
            logistics_weight: 0.01,
        });
    }
    for split in [false, true] {
        let p = fafp_ns_partition(&g, &SplitCostConfig::default(), split).unwrap();
        assert_ne!(p.placements[3], p.placements[4]);
        // Three unqualified items, two lanes, three intervals, one reverse link.
        assert_eq!(p.inter_zone_distinct_links, 9);
        assert!((p.inter_zone_transport - 0.30).abs() < 1e-12);
    }
}

fn spoilage(factory: Value, recipes: &[&str]) -> Runtime {
    let storage = LocalActivity::spoil(SpoilMechanic { item: "ore".into() });
    let presses = recipes.iter().map(|&name| {
        LocalActivity::recipe(RecipeMechanic {
            recipe: name.into(),
            machine: "press".into(),
            ..Default::default()
        })
    });
    configured(
        json!({
            "quality":{"normal":{"level":0}},
            "item":{
                "ore":{"stack_size":100,"spoil_ticks":120,"spoil_result":"wire"},
                "wire":{"stack_size":100}, "coil":{"stack_size":100}
            },
            "assembling-machine":{"press":{
                "crafting_categories":["crafting"],"crafting_speed":1,"energy_source":{"type":"void"}
            }},
            "recipe":{
                "make":recipe(json!([]),json!([{"type":"item","name":"ore","amount":1}])),
                "wind":recipe(one_wire(),json!([{"type":"item","name":"coil","amount":1}]))
            }
        }),
        factory,
        std::iter::once(storage).chain(presses),
    )
}

#[test]
fn two_items_spoiling_in_inventory_are_not_two_installed_machines() {
    let rt = spoilage(
        json!({
            "external_inputs":[{"id":4,"flow":item("ore"),"penalty":1}],
            "targets":[{"id":5,"amount":1,"flow":wire()}]
        }),
        &[],
    );
    let s = snapshot(&rt);
    let g = graph(&s);
    let ore = shipment(&g, item("ore"));
    let wire = shipment(&g, wire());
    assert_eq!((ore.rate, wire.rate), (1., 1.));
    assert_eq!(ore.to, wire.from);
    let inventory = &g.nodes[ore.to];
    assert_eq!(inventory.data.mechanic_id(), Some(MechanicId(3)));
    assert_eq!((inventory.data.amount, inventory.units), (2., 0.));
    let (_, report) = Network::analyze(&s, None).unwrap();
    assert!(report.zones.is_empty() && report.unassigned.is_empty());
    // An independent provider must not relabel the same inventory as hardware.
    let point = s.solve().unwrap();
    let solution = s.delivery(&point).unwrap();
    let mut invented = report;
    invented.unassigned.push(FactoryClusterMember {
        mechanic: MechanicId(3),
        name: "buffer".into(),
        machines: inventory.data.amount,
        share: 1.,
    });
    assert!(invented.validate(&solution).is_err());
}

#[test]
fn an_order_after_passive_storage_still_accounts_for_the_upstream_press() {
    // A press produces the stock. Deliver either the aged material itself
    // or a product made from it on a second press.
    for (target, recipes) in [
        (wire(), &["make"][..]),
        (item("coil"), &["make", "wind"][..]),
    ] {
        let rt = spoilage(
            json!({"targets":[{"id":10,"amount":1,"flow":target}]}),
            recipes,
        );
        let s = snapshot(&rt);
        for provider in ["attribution", "fafp-ns"] {
            let (_, report) = Network::analyze(&s, Some(provider)).unwrap();
            assert!(report.unassigned.is_empty());
            assert_eq!(report.zones.len(), 1);
            let members = &report.zones[0].members;
            assert_eq!(members.len(), recipes.len());
            assert!(
                members
                    .iter()
                    .all(|m| m.mechanic != MechanicId(3) && m.machines == 1.)
            );
            assert_eq!(report.inter_zone_links, 0);
        }
    }
}

#[test]
fn renaming_identical_hardware_cannot_change_split_costs() {
    // Both branches need one full upstream unit. A name-based 2.2x
    // multiplier used to make only "oil-refinery" prefer a central depot.
    let ore = json!([{"type":"item","name":"ore","amount":1}]);
    let second = json!([{"type":"item","name":"wire@rare","amount":1}]);
    for machine in ["oil-refinery", "mill"] {
        let rt = runtime_with_machine(
            json!({
                "mine":recipe(json!([]),ore.clone()),
                "press":recipe(ore.clone(),one_wire()),
                "coil":recipe(ore.clone(),second.clone()),
            }),
            json!({"targets":[
                {"id":10,"amount":1,"flow":wire()},
                {"id":11,"amount":1,"flow":item("wire@rare")}
            ]}),
            machine,
        );
        let (_, report) = Network::analyze(&snapshot(&rt), None).unwrap();
        assert_eq!(report.zones.len(), 2);
        assert_eq!(report.split_mechanics, 1, "{machine} {report:?}");
        assert_eq!(report.inter_zone_links, 0);
        assert_eq!(report.extra_rounded_machines, 0.);
    }
}
