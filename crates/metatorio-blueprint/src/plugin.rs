//! The Factorio layout SDK. Both document commands and the workspace resolve
//! one registered policy. Only an automatic policy tries further strategies
//! in installation order, and only after an explicit "not applicable".
mod report;
pub use report::*;
mod ports;
pub use ports::{CachedPorts, PortSource, resolve_ports};

use crate::{FluidPortRegistry, Planner, PlannerInfo};
use ecs_app::{App, Slots, order::Node};
use metatorio_data::store::{CatalogBuilder, PrototypeCatalog};
use metatorio_games::{Capability, Games, Operation, Provider, Selected, Service};
use metatorio_runtime::{
    analysis::AnalysisScope,
    factorio::{CatalogPass, Project},
};
use std::sync::Arc;

pub struct Layout;
impl Capability for Layout {
    const GAME: &'static str = metatorio_runtime::factorio::ID;
    const ID: &'static str = "blueprint";
    type Provider = Policy;
}

/// Selection is separate from placement. An automatic policy resolves the
/// named planners of the frozen installation, including later extensions.
/// A concrete planner can be registered under multiple independent aliases.
pub enum Policy {
    Automatic,
    Planner(Arc<dyn Planner>),
}

struct PortPass;

impl CatalogPass for PortPass {
    fn attach(&self, builder: &mut CatalogBuilder<'_>) -> Result<(), String> {
        let ports = FluidPortRegistry::from_raw_dump(builder.source());
        builder.attach_resource(ports)
    }

    // A desktop host can decode a verified original dump on demand. Other
    // operations (solve, browse) do not depend on physical layout data.
    fn accepts_preloaded(&self, _catalog: &PrototypeCatalog) -> bool {
        true
    }
}

fn install_catalog(slots: &mut Slots<'_>) -> Result<(), String> {
    slots.provide::<dyn CatalogPass>(Node::new("blueprint-ports", Box::new(PortPass)))
}

impl Operation for Layout {
    type Document = Project;
    type Input = BlueprintGenerateOptions;

    fn invoke<'a>(
        document: &'a Project,
        planner: Selected<'a, Self>,
        input: Self::Input,
    ) -> Result<impl metatorio_games::Response + 'a, String> {
        if input.planner.is_some() {
            return Err("布局策略请用 provider 指定，命令参数不能再次指定 planner。".into());
        }
        let AnalysisScope::Factory(factory) = document.scope() else {
            return Err("蓝图生成仅支持普通工厂。".into());
        };
        let ports = resolve_ports(document.store(), None)?;
        let snapshot = document
            .runtime()
            .solve_snapshot_inputs(document.id(), factory)
            .map_err(|e| e.to_string())?;
        let planners = expand(&snapshot.games, planner)?;
        let result = input.generate(&snapshot, ports, &planners)?;
        Ok(document.answer(result))
    }
}

pub fn install_service(app: &mut App) {
    app.provide::<Service>(
        Service::command::<Layout>(
            "蓝图生成",
            "求解普通工厂并按所选策略布置，返回蓝图、场外交接、假设与静态校验结果",
        )
        .prepare(install_catalog),
    );
}

pub fn register(app: &mut App, planner: Arc<dyn Planner>) {
    app.provide::<Provider>(Provider::new::<Layout>(
        planner.id(),
        planner.label(),
        "为适用的生产需求生成布局",
        Arc::new(Policy::Planner(planner.clone())),
    ));
}

/// Optional for hosts that require an explicit planner. Use an ordinary
/// preferred registration so discovery, transport and the workspace agree.
pub fn install_automatic(app: &mut App) {
    app.provide::<Provider>(
        Provider::new::<Layout>(
            "factorio.automatic",
            "自动",
            "按安装顺序选择首个适用的布局器，报告实际采用的布局器",
            Arc::new(Policy::Automatic),
        )
        .preferred(),
    );
}

pub fn install(app: &mut App) {
    install_service(app);
    install_automatic(app);
    for planner in crate::standard_planners() {
        register(app, planner);
    }
}

type Binding<'a> = (PlannerInfo, &'a dyn Planner);

fn bind(selected: Selected<'_, Layout>) -> Option<Binding<'_>> {
    let Policy::Planner(planner) = selected.provider else {
        return None;
    };
    let info = PlannerInfo {
        id: selected.id().to_owned(),
        label: selected.label().to_owned(),
    };
    Some((info, planner.as_ref()))
}

fn planners(games: &Games) -> Result<Vec<Binding<'_>>, String> {
    let planners: Vec<_> = games
        .alternatives::<Layout>()?
        .into_iter()
        .filter_map(bind)
        .collect();
    if planners.is_empty() {
        return Err("没有可用的蓝图布局器".into());
    }
    Ok(planners)
}

fn available(games: &Games) -> Result<Vec<PlannerInfo>, String> {
    Ok(planners(games)?.into_iter().map(|(info, _)| info).collect())
}

fn expand<'a>(
    games: &'a Games,
    selected: Selected<'a, Layout>,
) -> Result<Vec<Binding<'a>>, String> {
    match bind(selected) {
        Some(one) => Ok(vec![one]),
        None => planners(games),
    }
}

fn choose<'a>(games: &'a Games, requested: Option<&str>) -> Result<Vec<Binding<'a>>, String> {
    expand(games, games.select::<Layout>(requested)?)
}

#[cfg(test)]
mod identity;

#[cfg(all(test, feature = "highs"))]
mod tests;
