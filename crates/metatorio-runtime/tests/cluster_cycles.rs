use metatorio_runtime::cluster::{
    FactoryGraph, FlowEdge, FlowKind, MechanicNode, NodePlacement, SplitCostConfig,
    fafp_ns_partition,
};

fn ring(size: usize, outputs: &[usize]) -> FactoryGraph {
    let nodes = (0..size + outputs.len())
        .map(|id| MechanicNode {
            id,
            mechanic_id: None,
            name: format!("recipe-{id}"),
            machine: String::new(),
            machines: 1.0,
            is_external_source: false,
            is_target_sink: id >= size,
            distinct_outputs: 1,
            setup_complexity: 1.0,
        })
        .collect();
    let edge = |from, to, weight| FlowEdge {
        from,
        to,
        item: format!("product-{from}"),
        kind: FlowKind::Item,
        rate: weight,
        logistics_weight: weight,
    };
    // Two equal production chains linked by two small return flows.
    let mut edges: Vec<_> = (0..size)
        .map(|i| {
            let weight = if (i + 1) % (size / 2) == 0 { 0.1 } else { 10.0 };
            edge(i, (i + 1) % size, weight)
        })
        .collect();
    edges.extend(
        outputs
            .iter()
            .enumerate()
            .map(|(i, &from)| edge(from, size + i, 1.0)),
    );
    FactoryGraph {
        name: "recycling".into(),
        nodes,
        edges,
    }
}

#[test]
fn large_ring_cuts_return_flows_and_preserves_target_seeds() {
    for targets in [vec![], vec![0], vec![0, 4]] {
        let g = ring(8, &targets);
        for splitting in [false, true] {
            let p = fafp_ns_partition(&g, &SplitCostConfig::default(), splitting);
            assert_eq!(p.cyclic_scc_count, 1);
            assert_eq!(p.zone_names.len(), 2);
            assert_ne!(p.placements[0], p.placements[4]);
            for i in 0..8 {
                assert_eq!(p.placements[i], p.placements[i / 4 * 4]);
                let NodePlacement::SingleZone(z) = p.placements[i] else {
                    panic!("ring member {i} lost");
                };
                assert_eq!(p.attribution[i][z], 1.0);
            }
            assert!(
                p.placements[8..]
                    .iter()
                    .all(|x| x == &NodePlacement::Boundary)
            );
            assert_eq!(p.split_node_count, 0);
            assert_eq!(p.inter_zone_distinct_links, 2);
            assert!((p.inter_zone_belt_flow - 0.2).abs() < 1e-9);
        }
    }
}

#[test]
fn small_return_shipments_are_still_inter_zone_links() {
    let mut g = ring(8, &[]);
    for edge in &mut g.edges {
        edge.rate *= 1e-12;
        edge.logistics_weight *= 1e-12;
    }
    let p = fafp_ns_partition(&g, &SplitCostConfig::default(), false);
    assert_eq!(p.inter_zone_distinct_links, 2);
    assert!((p.inter_zone_belt_flow / 1e-12 - 0.2).abs() < 1e-12);
}

#[test]
fn trace_ingredients_keep_both_demand_shares() {
    let mut g = ring(4, &[2, 3]);
    g.edges.drain(..4);
    for to in 2..4 {
        g.edges.push(FlowEdge {
            from: 0,
            to,
            item: "catalyst".into(),
            kind: FlowKind::Item,
            rate: 1e-14,
            logistics_weight: 1e-14,
        });
    }
    let p = fafp_ns_partition(&g, &SplitCostConfig::default(), false);
    assert_eq!(p.attribution[0], vec![0.5, 0.5]);
    // The shared source serves both zones (two 0.35 interfaces cost
    // less than one plus 0.45 impurity for forcing it into one zone).
    assert_eq!(p.inter_zone_distinct_links, 2);
    assert_eq!(p.inter_zone_belt_flow, 2e-14);
}

#[test]
fn small_feedback_loop_remains_one_unit() {
    let g = ring(4, &[0, 2]);
    let p = fafp_ns_partition(&g, &SplitCostConfig::default(), true);
    assert_eq!(p.cyclic_scc_count, 1);
    assert!(p.placements[..4].iter().all(|n| *n == p.placements[0]));
    assert_eq!(p.inter_zone_distinct_links, 0);
}

#[test]
fn new_cycle_zones_only_claim_connected_production() {
    let mut g = ring(8, &[]);
    for id in 8..12 {
        g.nodes.push(MechanicNode {
            id,
            ..g.nodes[0].clone()
        });
    }
    for (from, to) in [(8, 0), (9, 10), (10, 9)] {
        g.edges.push(FlowEdge {
            from,
            to,
            ..g.edges[0].clone()
        });
    }
    let p = fafp_ns_partition(&g, &SplitCostConfig::default(), true);
    assert_eq!(p.placements[8], p.placements[0]);
    assert!(
        p.placements[9..]
            .iter()
            .all(|pl| *pl == NodePlacement::SharedUtility)
    );
}

#[test]
fn parallel_suppliers_share_one_interface_until_both_split() {
    let mut g = ring(4, &[2, 3]);
    g.edges.drain(..4);
    for u in 0..2 {
        g.nodes[u].machines = 2.0;
        for v in 2..4 {
            g.edges.push(FlowEdge {
                from: u,
                to: v,
                item: "plate".into(),
                kind: FlowKind::Item,
                rate: 1.0,
                logistics_weight: 1.0,
            });
        }
    }
    let cfg = SplitCostConfig::default();
    let hard = fafp_ns_partition(&g, &cfg, false);
    assert_eq!(hard.inter_zone_distinct_links, 1);
    assert_eq!(hard.inter_zone_belt_flow, 2.0);
    let split = fafp_ns_partition(&g, &cfg, true);
    assert_eq!(split.split_node_count, 2);
    assert_eq!(split.inter_zone_distinct_links, 0);
    assert_eq!(split.total_cost, 2.0 * cfg.base_split_setup_cost);
}

#[test]
#[ignore = "release timing"]
fn shared_inputs_timing() {
    let mut g = ring(208, &(200..208).collect::<Vec<_>>());
    g.edges.drain(..208);
    for u in 0..200 {
        for v in 200..208 {
            g.edges.push(FlowEdge {
                from: u,
                to: v,
                item: format!("input-{}", u % 20),
                kind: FlowKind::Item,
                rate: 1.0,
                logistics_weight: 1.0,
            });
        }
    }
    for _ in 0..5 {
        let start = std::time::Instant::now();
        let p = fafp_ns_partition(&g, &SplitCostConfig::default(), true);
        eprintln!(
            "partition {:?} {} {}",
            start.elapsed(),
            p.total_cost,
            p.split_node_count
        );
    }
}
