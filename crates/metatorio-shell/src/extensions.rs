//! One assembly entry point for desktop, command line and MCP. Each
//! extension group can also be installed in isolation. No host locks or
//! runtime handles are installed in the providers.

mod inspection;
use crate::profiles::Compilers;

use crate::activities::loaders::{self, Adapter, Loader, Loaders};
use ecs_app::{App, Slots, order::Node};
use metatorio_games::{Games, Preference};
use metatorio_insights::{Inspector, Inspectors};
use std::path::{Path, PathBuf};

/// Explicit host-owned lists using the platform's path separator.
pub const LUA_ADAPTERS: &str = "METATORIO_LUA_ADAPTERS";
pub const LUA_INSPECTORS: &str = "METATORIO_LUA_INSPECTORS";
pub const LUA_PROFILES: &str = "METATORIO_LUA_PROFILES";

/// A comma-separated list of game/service=provider. A single "-" disables
/// the capability. Only the locally configured host can select code here.
pub const PROVIDERS: &str = "METATORIO_PROVIDERS";

pub struct Extensions {
    pub(crate) games: Games,
    pub loaders: Loaders,
    pub inspections: Inspectors,
    pub compilers: Compilers,
}

fn configured_paths(key: &str) -> Vec<PathBuf> {
    std::env::var_os(key)
        .filter(|paths| !paths.is_empty())
        .map(|paths| std::env::split_paths(&paths).collect())
        .unwrap_or_default()
}

fn finish<T>(
    app: App,
    assemble: impl FnOnce(&mut Slots<'_>) -> Result<T, String>,
) -> Result<T, String> {
    app.try_finish(|slots| {
        let result = assemble(slots)?;
        let mut unused: Vec<_> = slots.unclaimed_names().collect();
        if !unused.is_empty() {
            unused.sort_unstable();
            return Err(format!("以下扩展没有对应的宿主入口：{}", unused.join("、")));
        }
        Ok(result)
    })
}

fn bundled_inspectors() -> Result<App, String> {
    Ok(App::new()
        .add(metatorio_insights::equipment)
        .add(metatorio_insights::profile_trace)
        .add(metatorio_insights::space_exploration()?))
}

/// Install the portable reader with Metatorio's built-in washing example.
/// An embedded host without the example can use `loaders::install` instead.
pub fn bundled_catalog(app: &mut App) {
    app.provide::<Loaders>(Node::new(
        loaders::DEFAULT_ID,
        Loader::catalog().with_example(
            "矿石洗选示例",
            include_str!("../../../example/extensions/ore-washing/washing.json"),
        ),
    ));
}

/// Shared application composition root. Third-party applications may
/// install the contracts alone and supply different implementations.
pub fn bundled_games(app: &mut App) {
    metatorio_runtime::factorio::install(app);
    crate::app::browse::install(app);
    #[cfg(feature = "blueprint")]
    crate::app::blueprint_plugins::install(app);
    metatorio_foundry::install(app);
}

/// Validate the entire selection before installing it. A typo must not
/// silently restore a provider that was meant to be disabled.
pub fn select_providers(mut games: Games, input: &str) -> Result<Games, String> {
    if input.trim().is_empty() {
        return Ok(games);
    }
    let mut seen = std::collections::HashSet::new();
    for pair in input.split(',').map(str::trim) {
        let Some(((game, service), id)) = pair
            .split_once('=')
            .and_then(|(key, id)| Some((key.split_once('/')?, id)))
        else {
            return Err(format!(
                "{PROVIDERS} 需要 game/service=provider，收到 {pair:?}"
            ));
        };
        if !seen.insert((game, service)) {
            return Err(format!("{PROVIDERS} 重复指定 {game}/{service}"));
        }
        let choice = if id == "-" {
            Preference::Disabled
        } else {
            Preference::Provider(id.into())
        };
        games
            .set_preference(game, service, choice)
            .map_err(|e| format!("{PROVIDERS} — {e}"))?;
    }
    Ok(games)
}

impl Extensions {
    pub fn configured_games() -> Result<Games, String> {
        let games = finish(App::new().add(bundled_games), Games::assemble)?;
        match std::env::var(PROVIDERS) {
            Ok(input) => select_providers(games, &input),
            Err(std::env::VarError::NotPresent) => Ok(games),
            Err(_) => Err(format!("{PROVIDERS} 不是有效文本")),
        }
    }

    pub fn games(&self) -> &Games {
        &self.games
    }

    pub fn bundled() -> Result<Self, String> {
        Self::with_lua(std::iter::empty::<PathBuf>())
    }

    /// Single-shot activity commands must not install unrelated analysis
    /// scripts. A loaded document or a remote request never picks the path.
    pub fn configured_loaders() -> Result<Loaders, String> {
        Self::loaders_for_installation(&Self::configured_games()?)
    }

    pub(crate) fn loaders_for_installation(games: &Games) -> Result<Loaders, String> {
        Self::bundled_loaders(games, configured_paths(LUA_ADAPTERS))
    }

    pub fn configured_profiles() -> Result<Compilers, String> {
        Self::profiles(configured_paths(LUA_PROFILES))
    }

    pub fn profiles(
        paths: impl IntoIterator<Item = impl AsRef<Path>>,
    ) -> Result<Compilers, String> {
        let mut app = App::new();
        for path in paths {
            let path = path.as_ref();
            if !path.is_absolute() {
                return Err(format!("{LUA_PROFILES} 需要绝对路径，收到 {path:?}"));
            }
            Compilers::install(&mut app, path)
                .map_err(|e| format!("规则扩展 {} — {e}", path.display()))?;
        }
        finish(app, Compilers::assemble)
    }

    /// A broken optional group cannot replace or disable the built-ins.
    pub(crate) fn configured_inspections(games: &Games) -> Result<Inspectors, String> {
        Self::inspection_group_for(games, configured_paths(LUA_INSPECTORS))
    }

    #[cfg(test)]
    pub(crate) fn inspection_group(
        paths: impl IntoIterator<Item = impl AsRef<Path>>,
    ) -> Result<Inspectors, String> {
        Self::inspection_group_for(&Games::default(), paths)
    }

    fn inspection_group_for(
        games: &Games,
        paths: impl IntoIterator<Item = impl AsRef<Path>>,
    ) -> Result<Inspectors, String> {
        match Self::inspectors_for(games, paths) {
            Ok(inspections) => Ok(inspections),
            Err(error) => {
                let mut app = bundled_inspectors()?;
                app.provide::<dyn Inspector>(Node::new(
                    "lua:configuration",
                    Box::new(inspection::Rejected(error)),
                ));
                Self::finish_inspections(app, games)
            }
        }
    }

    /// Strict assembly for custom hosts. No partially installed group can
    /// escape on a missing manifest, an invalid script or a duplicate ID.
    pub fn inspectors(
        paths: impl IntoIterator<Item = impl AsRef<Path>>,
    ) -> Result<Inspectors, String> {
        Self::inspectors_for(&Games::default(), paths)
    }

    fn finish_inspections(app: App, games: &Games) -> Result<Inspectors, String> {
        finish(app, |slots| {
            games.prepare(metatorio_runtime::factorio::ID, slots)?;
            Inspectors::assemble(slots)
        })
    }

    pub(crate) fn inspectors_for(
        games: &Games,
        paths: impl IntoIterator<Item = impl AsRef<Path>>,
    ) -> Result<Inspectors, String> {
        let mut app = bundled_inspectors()?;
        for path in paths {
            let path = path.as_ref();
            if !path.is_absolute() {
                return Err(format!("{LUA_INSPECTORS} 需要绝对路径，收到 {path:?}"));
            }
            inspection::install(&mut app, path)
                .map_err(|e| format!("Lua 分析插件 {} — {e}", path.display()))?;
        }
        Self::finish_inspections(app, games)
    }

    /// Only the native registration may declare the reserved decoder
    /// and its revision. An optional script cannot replace it or prevent
    /// freezing an existing catalogue. Recovery uses Loaders::portable().
    pub fn for_loader(id: &str) -> Result<Loaders, String> {
        if id == loaders::DEFAULT_ID {
            finish(App::new().add(bundled_catalog), Loaders::assemble)
        } else {
            Self::configured_loaders()
        }
    }

    pub fn with_lua(paths: impl IntoIterator<Item = impl AsRef<Path>>) -> Result<Self, String> {
        let games = finish(App::new().add(bundled_games), Games::assemble)?;
        let loaders = Self::bundled_loaders(&games, paths)?;
        Self::from_parts(games, loaders)
    }

    /// Bind the bundled editors and native loaders to this exact set of
    /// game providers. For a minimal host, assemble the app directly.
    pub fn with_games(
        games: Games,
        paths: impl IntoIterator<Item = impl AsRef<Path>>,
    ) -> Result<Self, String> {
        let loaders = Self::loaders_for(&games, paths)?;
        Self::from_parts(games, loaders)
    }

    fn from_parts(games: Games, loaders: Loaders) -> Result<Self, String> {
        Ok(Self {
            loaders,
            inspections: Self::inspectors_for(&games, std::iter::empty::<PathBuf>())?,
            games,
            compilers: Compilers::default(),
        })
    }

    pub fn loaders(paths: impl IntoIterator<Item = impl AsRef<Path>>) -> Result<Loaders, String> {
        Self::bundled_loaders(
            &finish(App::new().add(bundled_games), Games::assemble)?,
            paths,
        )
    }

    // Opening the packaged example is an explicit application decision.
    // An embedded host must never execute a plugin's example by accident.
    fn bundled_loaders(
        games: &Games,
        paths: impl IntoIterator<Item = impl AsRef<Path>>,
    ) -> Result<Loaders, String> {
        Self::loaders_for(games, paths)?.with_startup_example(metatorio_foundry::LOADER_ID)
    }

    fn loaders_for(
        games: &Games,
        paths: impl IntoIterator<Item = impl AsRef<Path>>,
    ) -> Result<Loaders, String> {
        let mut app = App::new().add(bundled_catalog);
        for path in paths {
            let path = path.as_ref();
            if !path.is_absolute() {
                return Err(format!("{LUA_ADAPTERS} 需要绝对路径，收到 {path:?}"));
            }
            let adapter = metatorio_lua::load(path)
                .map_err(|e| format!("Lua 加载器 {} — {e}", path.display()))?;
            app.provide::<Adapter>(adapter);
        }
        finish(app, |slots| {
            games.bind_adapters(slots)?;
            Loaders::assemble(slots)
        })
    }

    /// All extension groups may also come from a single caller-owned app.
    pub fn assemble(app: App) -> Result<Self, String> {
        finish(app, |slots| {
            let games = Games::assemble(slots)?;
            games.bind_adapters(slots)?;
            games.prepare(metatorio_runtime::factorio::ID, slots)?;
            Ok(Self {
                games,
                loaders: Loaders::assemble(slots)?,
                inspections: Inspectors::assemble(slots)?,
                compilers: Compilers::assemble(slots)?,
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_catalog_commands_keep_the_bundled_registration() {
        let bundled = Extensions::bundled().unwrap().loaders;
        let one = Extensions::for_loader(loaders::DEFAULT_ID).unwrap();
        let descriptor =
            |ls: &Loaders| ls.descriptors().into_iter().find(|d| d.is_default).unwrap();
        assert_eq!(descriptor(&one), descriptor(&bundled));
        assert!(descriptor(&one).example.is_some());
        assert!(descriptor(&Loaders::portable()).example.is_none());
    }
}
