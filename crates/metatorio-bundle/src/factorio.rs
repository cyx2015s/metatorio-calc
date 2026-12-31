//! Product policy for Factorio. Direct SDK users can assemble another set
//! of tools without depending on this bundle or reading the environment.
use ecs_app::App;
use metatorio_factorio as game;
use metatorio_games::Games;

pub(super) fn install(app: &mut App) {
    game::install_base(app);
    #[cfg(feature = "highs")]
    game::install_pricing(app);
    #[cfg(feature = "network")]
    game::install_network(app);
    #[cfg(feature = "browser")]
    game::install_browser(app);
    #[cfg(feature = "recommend")]
    game::install_recommend(app);
    #[cfg(feature = "insights")]
    game::install_insights(app);
    #[cfg(feature = "marginals")]
    game::install_marginals(app);
}

/// Absolute manifest paths chosen by the executable owner.
pub const LUA_PROCESSES: &str = "METATORIO_LUA_PROCESSES";

pub(super) fn configured_processes(games: Games) -> Result<Games, String> {
    let Some(paths) = std::env::var_os(LUA_PROCESSES).filter(|v| !v.is_empty()) else {
        return Ok(games);
    };
    with_processes(games, std::env::split_paths(&paths))
}

/// Explicit hosts can supply a list of trusted manifests instead of
/// mutating process-wide environment variables during startup.
pub fn with_processes(
    games: Games,
    paths: impl IntoIterator<Item = impl AsRef<std::path::Path>>,
) -> Result<Games, String> {
    game::extend_processes(games, local_group(paths))
}

#[cfg(feature = "factorio-lua")]
fn local_group(
    paths: impl IntoIterator<Item = impl AsRef<std::path::Path>>,
) -> Result<App, String> {
    let mut app = App::new();
    game::install_processes(&mut app, paths)?;
    Ok(app)
}

#[cfg(not(feature = "factorio-lua"))]
fn local_group(_: impl IntoIterator<Item = impl AsRef<std::path::Path>>) -> Result<App, String> {
    Err(format!(
        "当前发行包未启用 factorio-lua，无法加载 {LUA_PROCESSES}"
    ))
}
