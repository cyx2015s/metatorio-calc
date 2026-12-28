//! The Factorio layout SDK. An unpinned host offers all strategies in
//! installation order. Both a user choice and a configured default are
//! strict: an inapplicable strategy may not fall through to another one.
use ecs_app::App;
use metatorio_blueprint::Planner;
use metatorio_games::{Capability, Games, Provider, Service};
use std::sync::Arc;

pub struct Layout;
impl Capability for Layout {
    const GAME: &'static str = metatorio_runtime::factorio::ID;
    const ID: &'static str = "blueprint";
    type Provider = dyn Planner;
}

pub fn install_service(app: &mut App) {
    app.provide::<Service>(Service::new::<Layout>(
        "蓝图生成",
        "根据生产需求提议布局，交由独立的物理检查验证",
    ));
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
