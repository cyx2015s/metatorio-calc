//! Factorio network analysis runs on one solved, immutable game frame.
//! Providers may use the standard material graph or inspect the original
//! mechanics, qualities, temperatures and prototypes themselves.

use crate::{MechanicId, SolveResult, SolveSnapshot, SolveStatus};
use metatorio_core::{DualVar, GameState};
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

pub fn install_service(app: &mut ecs_app::App) {
    use metatorio_games::Service;
    app.provide::<Service>(Service::command::<Network>(
        "工厂网络分区",
        "按求解后实际启用的生产机制估算功能区与跨区物流",
    ));
}

impl Network {
    /// Resolve the provider before starting the LP. No fallback on errors.
    pub fn analyze(
        snapshot: &SolveSnapshot,
        provider: Option<&str>,
    ) -> Result<(String, FactoryClusterReport), String> {
        let selected = snapshot.games.select::<Network>(provider)?;
        Ok((
            selected.id().to_owned(),
            Self::execute(snapshot, selected.provider)?,
        ))
    }

    fn execute(
        snapshot: &SolveSnapshot,
        provider: &<Network as Capability>::Provider,
    ) -> Result<FactoryClusterReport, String> {
        let (solution, game) = snapshot
            .solve_with_environment()
            .map_err(|e| format!("工厂求解失败: {e}"))?;
        let mechanics = match &solution.status {
            SolveStatus::Solved { mechanics, .. } => mechanics,
            SolveStatus::NotSolved { description, .. } => {
                return Err(format!("工厂未求解成功: {description}"));
            }
        };
        let report = provider(NetworkInput {
            snapshot,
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
            .filter(|m| m.amount > 0.0)
            .map(|m| (m.mechanic, (m.amount, 0.0_f64, None)))
            .collect();
        for zone in &self.zones {
            match &zone.anchor {
                Some(FactoryClusterAnchor::Mechanic(id)) if !amounts.contains_key(id) => {
                    return Err(format!("网络分区的依据引用了当前解中不存在的机制 {}", id.0));
                }
                Some(FactoryClusterAnchor::Flow(flow)) if flow.internal() => {
                    return Err("网络分区引用了求解内部流".into());
                }
                _ => {}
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
impl metatorio_games::Operation for Network {
    type Document = crate::factorio::Project;
    type Input = metatorio_games::Empty;
    fn invoke<'a>(
        document: &'a Self::Document,
        selected: metatorio_games::Selected<'a, Self>,
        _: Self::Input,
    ) -> Result<impl metatorio_games::Response + 'a, String> {
        let crate::analysis::AnalysisScope::Factory(id) = document.scope() else {
            return Err("当前分区算法仅支持普通工厂".into());
        };
        let snapshot = document
            .runtime()
            .solve_snapshot_inputs(document.id(), id)
            .map_err(|e| e.to_string())?;
        Ok(document.answer(Self::execute(&snapshot, selected.provider)?))
    }
}
