//! Factorio network analysis runs on one solved, immutable game frame.
//! Providers may use the standard material graph or inspect the original
//! mechanics, qualities, temperatures and prototypes themselves.

use super::{SplitCostConfig, extract_factory_graph, fafp_ns_partition};
use crate::{MechanicId, SolveResult, SolveSnapshot, SolveStatus};
use metatorio_core::GameState;
use metatorio_games::Capability;
use serde::Serialize;
use std::collections::HashMap;

pub struct Network;

impl Capability for Network {
    const GAME: &'static str = crate::factorio::ID;
    const ID: &'static str = "network";
    type Provider = dyn Fn(NetworkInput<'_>) -> Result<FactoryClusterReport, String> + Send + Sync;
}

#[derive(Clone, Copy)]
pub struct NetworkInput<'a> {
    pub snapshot: &'a SolveSnapshot,
    pub solution: &'a SolveResult,
    pub game: &'a GameState,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
pub struct FactoryClusterMember {
    pub mechanic: MechanicId,
    pub name: String,
    /// Solved amount multiplied by this placement's share.
    pub machines: f64,
    pub share: f64,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
pub struct FactoryClusterZone {
    pub name: String,
    pub members: Vec<FactoryClusterMember>,
}

/// Providers choose which solved mechanisms participate. For every included
/// mechanic all its placements together must account for its full amount.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Default, Serialize)]
pub struct FactoryClusterReport {
    pub zones: Vec<FactoryClusterZone>,
    pub unassigned: Vec<FactoryClusterMember>,
    pub inter_zone_links: usize,
    /// Express belt equivalents (45 items/s); standard fluid weight 0.25 per 1200/s.
    pub inter_zone_transport: f64,
    pub split_mechanics: usize,
    pub extra_rounded_machines: f64,
    pub cyclic_groups: usize,
}

impl SolveSnapshot {
    /// Resolve the provider before starting the LP. No fallback on errors.
    pub fn analyze_clusters(
        &self,
        provider: Option<&str>,
    ) -> Result<(String, FactoryClusterReport), String> {
        let selected = self.games.select::<Network>(provider)?;
        Ok((
            selected.id().to_owned(),
            self.analyze_network(selected.provider)?,
        ))
    }

    fn analyze_network(
        &self,
        provider: &<Network as Capability>::Provider,
    ) -> Result<FactoryClusterReport, String> {
        let (solution, game) = self
            .solve_with_environment(&self.resolve_accessibility())
            .map_err(|e| format!("工厂求解失败: {e}"))?;
        let mechanics = match &solution.status {
            SolveStatus::Solved { mechanics, .. } => mechanics,
            SolveStatus::NotSolved { description, .. } => {
                return Err(format!("工厂未求解成功: {description}"));
            }
        };
        let report = provider(NetworkInput {
            snapshot: self,
            solution: &solution,
            game: &game,
        })?;
        report.validate(mechanics)?;
        Ok(report)
    }
}

impl FactoryClusterReport {
    fn validate(&self, solved: &[crate::solve::MechanicSolution]) -> Result<(), String> {
        if [self.inter_zone_transport, self.extra_rounded_machines]
            .iter()
            .any(|n| !n.is_finite() || *n < 0.0)
        {
            return Err("网络分区返回了无效的跨区物流或额外机器数量".into());
        }
        // A provider is free to exclude e.g. utilities. It cannot invent
        // machines or double count a solved mechanism in different zones.
        let mut amounts: HashMap<_, _> = solved
            .iter()
            .filter(|m| !m.is_virtual && m.amount > 0.0)
            .map(|m| (m.mechanic, (m.amount, 0.0_f64, None)))
            .collect();
        for (zone, members) in self
            .zones
            .iter()
            .map(|z| &z.members)
            .chain([&self.unassigned])
            .enumerate()
        {
            for m in members {
                let Some((amount, sum, last)) = amounts.get_mut(&m.mechanic) else {
                    return Err(format!(
                        "网络分区引用了当前解中不存在的机制 {}",
                        m.mechanic.0
                    ));
                };
                let expected = *amount * m.share;
                if *last == Some(zone)
                    || !m.share.is_finite()
                    || m.share <= 0.0
                    || m.share > 1.0 + 1e-9
                    || !m.machines.is_finite()
                    || m.machines < 0.0
                    || (m.machines - expected).abs() > 1e-9 * expected.abs().max(1.0)
                {
                    return Err(format!(
                        "网络分区中机制 {} 的分配重复或数量无效",
                        m.mechanic.0
                    ));
                }
                *sum += m.share;
                *last = Some(zone);
            }
        }
        for (id, (_, sum, last)) in amounts {
            if last.is_some() && (sum - 1.0).abs() > 1e-9 {
                return Err(format!("网络分区中机制 {} 的分配比例之和不为 1", id.0));
            }
        }
        Ok(())
    }
}

impl NetworkInput<'_> {
    /// The standard Factorio graph and cost model. Independent algorithms
    /// can construct a report directly without dense FAFP attributions.
    pub fn partition(
        self,
        config: &SplitCostConfig,
        allow_splitting: bool,
    ) -> Result<FactoryClusterReport, String> {
        let graph = extract_factory_graph(self.snapshot, &self.solution.status, self.game, 45.0)?;
        let partition = fafp_ns_partition(&graph, config, allow_splitting);
        let mut zones: Vec<_> = partition
            .zone_names
            .into_iter()
            .map(|name| FactoryClusterZone {
                name,
                members: Vec::new(),
            })
            .collect();
        let mut unassigned = Vec::new();
        for node in graph.nodes {
            let Some(mechanic) = node.mechanic_id else {
                continue;
            };
            for (zone, share) in
                partition.placements[node.id].zone_shares(&partition.attribution[node.id])
            {
                let member = FactoryClusterMember {
                    mechanic,
                    name: node.name.clone(),
                    machines: node.machines * share,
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
            inter_zone_transport: partition.inter_zone_belt_flow,
            split_mechanics: partition.split_node_count,
            extra_rounded_machines: partition.extra_rounded_machines,
            cyclic_groups: partition.cyclic_scc_count,
        })
    }
}

impl metatorio_games::Operation for Network {
    type Document = crate::factorio::Project;
    type Input = metatorio_games::Empty;
    fn invoke<'a>(
        document: &'a Self::Document,
        provider: &'a Self::Provider,
        _: Self::Input,
    ) -> Result<impl Serialize + 'a, String> {
        let crate::analysis::AnalysisScope::Factory(id) = document.scope() else {
            return Err("当前分区算法仅支持普通工厂".into());
        };
        let snapshot = document
            .runtime()
            .solve_snapshot_inputs(document.id(), id)
            .map_err(|e| e.to_string())?;
        Ok(document.answer(snapshot.analyze_network(provider)?))
    }
}
