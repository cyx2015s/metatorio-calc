//! Read-only Factorio partition contract. Implementing a partition algorithm
//! needs neither a document host nor a solver.
use crate::{MechanicId, Solution};
use metatorio_core::{Context, DualVar, expand::port_flows_components};
use serde::Serialize;
use std::collections::{HashMap, HashSet};

pub type Partition = dyn Fn(&Solution<'_>) -> Result<FactoryClusterReport, String> + Send + Sync;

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
#[serde(rename_all = "snake_case")]
pub enum FactoryClusterAnchor {
    Mechanic(MechanicId),
    Flow(DualVar),
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
pub struct FactoryClusterZone {
    /// Provider text. A client may use the typed reference below to show
    /// the localized production row or material that seeded the zone.
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub anchor: Option<FactoryClusterAnchor>,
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

impl FactoryClusterReport {
    pub fn validate(&self, solved: &Solution<'_>) -> Result<(), String> {
        if [self.inter_zone_transport, self.extra_rounded_machines]
            .iter()
            .any(|n| !n.is_finite() || *n < 0.0)
        {
            return Err("网络分区返回了无效的跨区物流或额外机器数量".into());
        }
        // A provider is free to exclude e.g. utilities. It cannot invent
        // machines or double count a solved mechanism in different zones.
        let mut amounts: HashMap<_, _> = solved
            .activities
            .iter()
            .filter(|m| m.row.amount > 0.0)
            .map(|m| (m.row.mechanic, (m.machines(), 0.0_f64, None)))
            .collect();
        let mut missing = HashSet::new();
        for zone in &self.zones {
            match &zone.anchor {
                Some(FactoryClusterAnchor::Mechanic(id)) if !amounts.contains_key(id) => {
                    return Err(format!("网络分区的依据引用了当前解中不存在的机制 {}", id.0));
                }
                Some(FactoryClusterAnchor::Flow(flow)) => {
                    if flow.internal() || matches!(flow, DualVar::Unknown) {
                        return Err("网络分区引用了未知资源或求解内部流".into());
                    }
                    // A settled port can carry traffic even when its net rate is zero.
                    if solved.settlement.get(flow).is_none() {
                        missing.insert(flow);
                    }
                }
                _ => {}
            }
        }
        if !missing.is_empty() {
            // A returned catalyst can cancel inside a single column, before
            // settlement. Resolve all such references in one lazy pass.
            let ctx = Context::new(solved.store, &solved.game);
            for activity in solved.activities.iter().filter(|a| a.row.amount > 0.) {
                if let Some(ports) = port_flows_components(activity.definition.components(), &ctx) {
                    for flow in ports.iter().flat_map(|port| port.keys()) {
                        missing.remove(flow);
                    }
                    if missing.is_empty() {
                        break;
                    }
                }
            }
            if !missing.is_empty() {
                return Err("网络分区的依据引用了当前解中不存在的资源".into());
            }
        }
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
                let Some(amount) = amount else {
                    return Err(format!(
                        "网络分区将非设备活动 {} 计入机器数量",
                        m.mechanic.0
                    ));
                };
                let expected = *amount * m.share;
                if *last == Some(zone)
                    || !m.share.is_finite()
                    || m.share <= 0.0
                    || m.share > 1.0 + 1e-9
                    || !m.machines.is_finite()
                    || m.machines <= 0.0
                    || (m.machines - expected).abs() > 1e-9 * expected.abs()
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
