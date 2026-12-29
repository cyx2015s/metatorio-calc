//! The catalogue is one document format. It can be used without a
//! Factorio workspace, with or without author-supplied script readers.
use ecs_app::{App, order::Node};
use metatorio_activity_io::{
    game::Readers,
    installation::{CatalogHost, LUA_ADAPTERS},
    loaders::{self, Loader, Loaders},
};
use metatorio_games::Games;

pub(super) const WASHING: &str =
    include_str!("../../../example/extensions/ore-washing/washing.json");

pub const CATALOG: CatalogHost = CatalogHost {
    catalog: bundled_catalog,
    #[cfg(feature = "lua-adapters")]
    read: Some(metatorio_lua::load),
    #[cfg(not(feature = "lua-adapters"))]
    read: None,
    #[cfg(feature = "foundry")]
    startup_example: Some(metatorio_foundry::LOADER_ID),
    #[cfg(not(feature = "foundry"))]
    startup_example: None,
};

pub fn bundled_catalog(app: &mut App) {
    app.provide::<Loaders>(Node::new(
        loaders::DEFAULT_ID,
        Loader::catalog().with_example("矿石洗选示例", WASHING),
    ));
}

pub(super) fn configured_readers(mut games: Games) -> Result<Games, String> {
    let Some(paths) = std::env::var_os(LUA_ADAPTERS).filter(|s| !s.is_empty()) else {
        return Ok(games);
    };
    match CATALOG.extend(&games, std::env::split_paths(&paths)) {
        Ok(extended) => Ok(extended),
        Err(reason) => {
            // One invalid manifest must neither silently drop constraints
            // nor disable the other games or a frozen archive.
            games.reject_group::<Readers>(reason)?;
            Ok(games)
        }
    }
}

pub fn configured_loaders() -> Result<Loaders, String> {
    CATALOG.bundled(&super::configured_games()?)
}
