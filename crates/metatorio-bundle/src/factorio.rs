//! Product policy for Factorio. Direct SDK users can assemble another set
//! of tools without depending on this bundle or reading the environment.
use ecs_app::App;
use metatorio_factorio as game;
use metatorio_games::Games;

pub type Companion = (&'static str, &'static [(&'static str, &'static str)]);

/// The product links these adapters. Their own registration still decides
/// whether a particular game dump has the required prototypes.
pub struct Native {
    pub id: &'static str,
    pub title: &'static str,
    pub description: &'static str,
    pub revision: u32,
    pub companion: Option<Companion>,
    pub install: fn(&mut App),
    #[cfg(feature = "specta")]
    pub types: fn() -> specta::Types,
}
#[cfg(feature = "space-exploration")]
use metatorio_factorio_se as se;

pub const NATIVE: &[Native] = &[
    #[cfg(feature = "space-exploration")]
    Native {
        id: se::ID,
        title: se::TITLE,
        description: se::SUMMARY,
        revision: se::REVISION,
        companion: Some(se::COMPANION),
        install: se::install,
        #[cfg(feature = "specta")]
        types: se::editor_types,
    },
];

pub(super) fn install(app: &mut App, enabled: impl Fn(&str) -> bool) {
    game::install_base(app);
    for plugin in NATIVE {
        if enabled(plugin.id) {
            (plugin.install)(app);
        }
    }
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

#[cfg(not(feature = "factorio-extensions"))]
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
pub(super) fn local_group(
    paths: impl IntoIterator<Item = impl AsRef<std::path::Path>>,
) -> Result<App, String> {
    let mut app = App::new();
    game::install_processes(&mut app, paths)?;
    Ok(app)
}

#[cfg(not(feature = "factorio-lua"))]
pub(super) fn local_group(
    _: impl IntoIterator<Item = impl AsRef<std::path::Path>>,
) -> Result<App, String> {
    Err(format!(
        "当前发行包未启用 factorio-lua，无法加载 {LUA_PROCESSES}"
    ))
}
