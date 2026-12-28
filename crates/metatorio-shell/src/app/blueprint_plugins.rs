//! The Factorio layout SDK. An unpinned host offers all strategies in
//! installation order. Both a user choice and a configured default are
//! strict: an inapplicable strategy may not fall through to another one.
use super::BlueprintGenerateOptions;
use ecs_app::{App, Slots, order::Node};
use metatorio_blueprint::{FluidPortRegistry, Planner};
use metatorio_data::store::{CatalogBuilder, PrototypeCatalog};
use metatorio_games::{Capability, Games, Operation, Provider, Service};
use metatorio_runtime::{
    analysis::AnalysisScope,
    factorio::{CatalogPass, Project},
};
use std::sync::Arc;

pub struct Layout;
impl Capability for Layout {
    const GAME: &'static str = metatorio_runtime::factorio::ID;
    const ID: &'static str = "blueprint";
    type Provider = dyn Planner;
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
        planner: metatorio_games::Selected<'a, Self>,
        input: Self::Input,
    ) -> Result<impl serde::Serialize + 'a, String> {
        if input.planner.is_some() {
            return Err("布局策略请用 provider 指定，命令参数不能再次指定 planner。".into());
        }
        let AnalysisScope::Factory(factory) = document.scope() else {
            return Err("蓝图生成仅支持普通工厂。".into());
        };
        let ports = document
            .store()
            .resource::<FluidPortRegistry>()
            .ok_or("当前目录缺少蓝图设备数据。请启用蓝图服务后重新载入原型。")?;
        ports.check_profile(Some(document.store()))?;
        let snapshot = document
            .runtime()
            .solve_snapshot_inputs(document.id(), factory)
            .map_err(|e| e.to_string())?;
        let result = input.generate(snapshot, ports.clone(), |demand, options| {
            metatorio_blueprint::build_with_planner(demand, options, planner.provider)
        })?;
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
        planner.clone(),
    ));
}

pub fn install(app: &mut App) {
    install_service(app);
    for planner in metatorio_blueprint::standard_planners() {
        register(app, planner);
    }
}

pub(super) fn available(games: &Games) -> Result<Vec<Arc<dyn Planner>>, String> {
    games
        .alternatives::<Layout>()?
        .into_iter()
        .map(|selected| {
            if selected.id() != selected.provider.id() {
                return Err(format!("蓝图策略标识与注册信息不符：{}", selected.id()));
            }
            Ok(selected.shared())
        })
        .collect()
}

pub(super) fn choose(games: &Games, requested: Option<&str>) -> Result<Option<String>, String> {
    let selected = match requested {
        Some(id) => Some(games.select::<Layout>(Some(id))?),
        None => games.optional::<Layout>()?,
    };
    Ok(selected.map(|p| p.id().to_owned()))
}

#[cfg(all(test, feature = "highs"))]
mod tests;
