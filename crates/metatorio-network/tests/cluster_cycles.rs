use metatorio_network::{
    Attribution, FlowEdge, Graph, Node, NodePlacement, Role, SplitCostConfig, fafp_ns_partition,
};

fn ring(size: usize, outputs: &[usize]) -> Graph<usize, usize> {
    let nodes = (0..size + outputs.len())
        .map(|id| Node {
            data: id,
            units: 1.0,
            role: if id >= size {
                Role::Demand
            } else {
                Role::Activity
            },
            distinct_outputs: 1,
        })
        .collect();
    let edge = |from, to, weight| FlowEdge {
        from,
        to,
        material: from.into(),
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
    Graph { nodes, edges }
}

#[test]
fn large_ring_cuts_return_flows_and_preserves_target_seeds() {
    for targets in [vec![], vec![0], vec![0, 4]] {
        let g = ring(8, &targets);
        for splitting in [false, true] {
            let p = fafp_ns_partition(&g, &SplitCostConfig::default(), splitting).unwrap();
            assert_eq!(p.cyclic_scc_count, 1);
            assert_eq!(p.zone_seeds.len(), 2);
            assert_ne!(p.placements[0], p.placements[4]);
            for i in 0..8 {
                assert_eq!(p.placements[i], p.placements[i / 4 * 4]);
                let NodePlacement::SingleZone(z) = p.placements[i] else {
                    panic!("ring member {i} lost");
                };
                assert_eq!(p.attribution[i][&z], 1.0);
            }
            assert!(
                p.placements[8..]
                    .iter()
                    .all(|x| x == &NodePlacement::Boundary)
            );
            assert_eq!(p.split_node_count, 0);
            assert_eq!(p.inter_zone_distinct_links, 2);
            assert!((p.inter_zone_transport - 0.2).abs() < 1e-9);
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
    let p = fafp_ns_partition(&g, &SplitCostConfig::default(), false).unwrap();
    assert_eq!(p.inter_zone_distinct_links, 2);
    assert!((p.inter_zone_transport / 1e-12 - 0.2).abs() < 1e-12);
}

#[test]
fn trace_ingredients_keep_both_demand_shares() {
    let mut g = ring(4, &[2, 3]);
    g.edges.drain(..4);
    for to in 2..4 {
        g.edges.push(FlowEdge {
            from: 0,
            to,
            material: 0usize.into(),
            rate: 1e-14,
            logistics_weight: 1e-14,
        });
    }
    let p = fafp_ns_partition(&g, &SplitCostConfig::default(), false).unwrap();
    assert_eq!(p.attribution[0], Attribution::from([(0, 0.5), (1, 0.5)]));
    // The shared source serves both zones (two 0.35 interfaces cost
    // less than one plus 0.45 impurity for forcing it into one zone).
    assert_eq!(p.inter_zone_distinct_links, 2);
    assert_eq!(p.inter_zone_transport, 2e-14);
}

#[test]
fn small_feedback_loop_remains_one_unit() {
    let g = ring(4, &[0, 2]);
    let p = fafp_ns_partition(&g, &SplitCostConfig::default(), true).unwrap();
    assert_eq!(p.cyclic_scc_count, 1);
    assert_eq!(p.zone_seeds.len(), 1);
    assert!(p.placements[..4].iter().all(|n| *n == p.placements[0]));
    assert_eq!(p.inter_zone_distinct_links, 0);
}

#[test]
fn independent_orders_only_store_reachable_zones_and_ignore_internal_turnover() {
    let mut g = ring(1024, &(2..1024).collect::<Vec<_>>());
    g.edges.drain(..1024);
    // One very fast catalyst loop feeds the first order. Its only outlet
    // has a tiny rate compared to turnover, but 100% of demand is there.
    for (from, to, rate) in [(0, 1, 1e12), (1, 0, 1e12), (1, 2, 1.)] {
        g.edges.push(FlowEdge {
            from,
            to,
            rate,
            logistics_weight: rate,
            material: from.into(),
        });
    }
    let p = fafp_ns_partition(&g, &SplitCostConfig::default(), false).unwrap();
    assert_eq!(p.zone_seeds.len(), 1022);
    assert_eq!(p.attribution.iter().map(|r| r.len()).sum::<usize>(), 1024);
    for row in &p.attribution[..3] {
        assert_eq!(row, &Attribution::from([(0, 1.)]));
    }
}

#[test]
fn new_cycle_zones_only_claim_connected_production() {
    let mut g = ring(8, &[]);
    for id in 8..12 {
        g.nodes.push(Node {
            data: id,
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
    let p = fafp_ns_partition(&g, &SplitCostConfig::default(), true).unwrap();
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
        g.nodes[u].units = 2.0;
        for v in 2..4 {
            g.edges.push(FlowEdge {
                from: u,
                to: v,
                material: 0usize.into(),
                rate: 1.0,
                logistics_weight: 1.0,
            });
        }
    }
    let cfg = SplitCostConfig::default();
    let hard = fafp_ns_partition(&g, &cfg, false).unwrap();
    assert_eq!(hard.inter_zone_distinct_links, 1);
    assert_eq!(hard.inter_zone_transport, 2.0);
    let split = fafp_ns_partition(&g, &cfg, true).unwrap();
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
                material: (u % 20).into(),
                rate: 1.0,
                logistics_weight: 1.0,
            });
        }
    }
    for _ in 0..5 {
        let start = std::time::Instant::now();
        let p = fafp_ns_partition(&g, &SplitCostConfig::default(), true).unwrap();
        eprintln!(
            "partition {:?} {} {}",
            start.elapsed(),
            p.total_cost,
            p.split_node_count
        );
    }
}
