//! The Factorio game distribution. Hosts select a game once, then opt in to
//! each of its available capabilities. No product shell or other game here.
//! Custom distributions may instead install the runtime contracts and their
//! own providers directly.
use ecs_app::App;
use metatorio_games::Games;

pub fn install(app: &mut App) {
    metatorio_runtime::factorio::install(app);
    #[cfg(feature = "network")]
    {
        use metatorio_runtime::factorio::network::{Network, install_service};
        install_service(app);
        metatorio_factorio_network::install_providers::<Network>(app);
    }
    #[cfg(feature = "browser")]
    metatorio_factorio_browser::install(app);
    #[cfg(feature = "recommend")]
    metatorio_recommend::install(app);
    #[cfg(feature = "insights")]
    {
        metatorio_factorio_insights::review::install(app);
        metatorio_factorio_insights::startup::install(app);
    }
    #[cfg(feature = "marginals")]
    metatorio_factorio_insights::prices::install(app);
}

/// Absolute manifest paths chosen by the executable owner.
pub const LUA_PROCESSES: &str = "METATORIO_LUA_PROCESSES";

/// Loading a project must never select additional code to execute.
/// Only hosts explicitly opting into local scripts call this hook.
pub fn with_local_providers(games: Games) -> Result<Games, String> {
    let Some(paths) = std::env::var_os(LUA_PROCESSES).filter(|v| !v.is_empty()) else {
        return Ok(games);
    };
    metatorio_runtime::factorio::processes::extend(games, local_group(paths))
}

fn local_group(paths: std::ffi::OsString) -> Result<App, String> {
    #[cfg(feature = "lua")]
    {
        let mut app = App::new();
        metatorio_factorio_lua::install_processes(&mut app, std::env::split_paths(&paths))?;
        Ok(app)
    }
    #[cfg(not(feature = "lua"))]
    {
        let _ = paths;
        Err(format!(
            "当前构建未启用 factorio-lua，无法加载 {LUA_PROCESSES}"
        ))
    }
}

/// The project workspace can also request read-only point inspectors.
/// Detached documents do not start the inspection service.
pub fn inspectors() -> Result<App, String> {
    #[cfg(not(feature = "insights"))]
    return Ok(App::new());
    #[cfg(feature = "insights")]
    Ok(App::new()
        .add(metatorio_factorio_insights::equipment)
        .add(metatorio_factorio_insights::profile_trace)
        .add(metatorio_factorio_insights::space_exploration()?))
}
