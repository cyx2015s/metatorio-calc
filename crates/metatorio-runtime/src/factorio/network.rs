//! Factorio network analysis runs on one solved, immutable game frame.
//! Providers may use the standard material graph or inspect the original
//! mechanics, qualities, temperatures and prototypes themselves.

use crate::{SolveSnapshot, SolveStatus};
pub use metatorio_factorio_output::{
    Solution,
    network::{
        FactoryClusterAnchor, FactoryClusterMember, FactoryClusterReport, FactoryClusterZone,
        Partition,
    },
};
use metatorio_games::Capability;

pub struct Network;

impl Capability for Network {
    const GAME: &'static str = crate::factorio::ID;
    const ID: &'static str = "network";
    type Provider = Partition;
}

pub fn install_service(app: &mut ecs_app::App) {
    use metatorio_games::Service;
    app.provide::<Service>(Service::command::<Network>(
        "工厂网络分区",
        "按求解后实际启用的生产机制估算功能区与跨区物流",
    ));
}

impl Network {
    fn factory(document: &crate::factorio::Project) -> Result<crate::FactoryId, String> {
        match document.scope() {
            crate::analysis::AnalysisScope::Factory(id) => Ok(id),
            crate::analysis::AnalysisScope::Universe(_) => Err("当前分区算法仅支持普通工厂".into()),
        }
    }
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
        if let SolveStatus::NotSolved { description, .. } = &solution.status {
            return Err(format!("工厂未求解成功: {description}"));
        }
        let solved = snapshot.bind_solution(&solution, game)?;
        let report = provider(&solved)?;
        report.validate(&solved)?;
        Ok(report)
    }
}

impl metatorio_games::Operation for Network {
    type Document = crate::factorio::Project;
    type Input = metatorio_games::Empty;
    fn supports(
        document: &Self::Document,
        _: metatorio_games::Selected<'_, Self>,
    ) -> Result<(), String> {
        Self::factory(document).map(drop)
    }
    fn invoke<'a>(
        document: &'a Self::Document,
        selected: metatorio_games::Selected<'a, Self>,
        _: Self::Input,
    ) -> Result<impl metatorio_games::Response + 'a, String> {
        let id = Self::factory(document)?;
        let snapshot = document
            .runtime()
            .solve_snapshot_inputs(document.id(), id)
            .map_err(|e| e.to_string())?;
        Ok(document.answer(Self::execute(&snapshot, selected.provider)?))
    }
}
