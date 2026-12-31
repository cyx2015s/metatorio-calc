//! Factorio policy for the game-independent solved-flow network.
//! Captions and prototype IDs do not determine partition costs.
use metatorio_core::Resource;
use metatorio_factorio_output::{
    MechanicId, Solution,
    network::{
        FactoryClusterAnchor, FactoryClusterMember, FactoryClusterReport, FactoryClusterZone,
        Partition,
    },
};
use metatorio_network::{Graph, SplitCostConfig, fafp_ns_partition};
use std::sync::Arc;

mod materials;
pub use materials::extract_factory_graph;

pub type FactoryGraph = Graph<FactoryNode, Resource>;

#[derive(Debug, Clone)]
pub struct FactoryNode {
    pub name: String,
    pub anchor: FactoryClusterAnchor,
    /// Original solved amount (e.g. inventory for spoilage) or unsigned
    /// trade rate per second. Only equipment contributes to Node::units.
    pub amount: f64,
}

impl FactoryNode {
    pub fn mechanic_id(&self) -> Option<MechanicId> {
        match &self.anchor {
            FactoryClusterAnchor::Mechanic(id) => Some(*id),
            _ => None,
        }
    }
}

/// The game installs its operation and supplies the marker. Its document
/// and LP dependencies stay out of this algorithm crate.
pub fn install_providers<C: metatorio_games::Capability<Provider = Partition>>(
    app: &mut ecs_app::App,
) {
    use metatorio_games::Provider;
    let scope = "按设备等效台数分区，无设备的活动只保留物流。物品区分品质，流体区分接收温区，带当量按 45/s 折算。";
    app.provide::<Provider>(
        Provider::new::<C>(
            "fafp-ns",
            "允许拆分",
            format!("从交付目标向上游归因，比较分区复制与跨区运输成本。{scope}"),
            Arc::new(|input| partition(input, &SplitCostConfig::default(), true)),
        )
        .preferred(),
    );
    app.provide::<Provider>(Provider::new::<C>(
        "attribution",
        "整行归区",
        format!("从交付目标向上游归因，同一行只放在一个区或公共设施中。{scope}"),
        Arc::new(|input| partition(input, &SplitCostConfig::default(), false)),
    ));
}

/// The standard Factorio graph and cost model. Independent algorithms
/// can construct a report directly without using FAFP attributions.
pub fn partition(
    input: &Solution<'_>,
    config: &SplitCostConfig,
    allow_splitting: bool,
) -> Result<FactoryClusterReport, String> {
    let graph = extract_factory_graph(input, 45.0)?;
    let partition = fafp_ns_partition(&graph, config, allow_splitting)?;
    let mut zones: Vec<_> = partition
        .zone_seeds
        .into_iter()
        .map(|id| FactoryClusterZone {
            name: graph.nodes[id].data.name.clone(),
            anchor: Some(graph.nodes[id].data.anchor.clone()),
            members: Vec::new(),
        })
        .collect();
    let mut unassigned = Vec::new();
    for (id, node) in graph.nodes.into_iter().enumerate() {
        let Some(mechanic) = node.data.mechanic_id().filter(|_| node.units > 0.) else {
            continue;
        };
        for (zone, share) in partition.placements[id].zone_shares(&partition.attribution[id]) {
            let member = FactoryClusterMember {
                mechanic,
                name: node.data.name.clone(),
                machines: node.units * share,
                share,
            };
            if let Some(zone) = zone {
                zones[zone].members.push(member);
            } else {
                unassigned.push(member);
            }
        }
    }
    zones.retain(|zone| !zone.members.is_empty());
    Ok(FactoryClusterReport {
        zones,
        unassigned,
        inter_zone_links: partition.inter_zone_distinct_links,
        inter_zone_transport: partition.inter_zone_transport,
        split_mechanics: partition.split_node_count,
        extra_rounded_machines: partition.extra_rounded_units,
        cyclic_groups: partition.cyclic_scc_count,
    })
}
