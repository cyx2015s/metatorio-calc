//! One assembly entry point for desktop, command line and MCP. Each
//! extension group can also be installed in isolation. No host locks or
//! runtime handles are installed in the providers.

#[cfg(feature = "lua")]
mod inspection;
pub mod profiles;
use crate::profiles::Compilers;

use ecs_app::{App, order::Node};
use metatorio_activity_io::loaders::{self, Loaders};
pub use metatorio_games::select_providers;
use metatorio_games::{Games, finish};
use metatorio_runtime::analysis::inspection::{Findings, Inspector, Inspectors, PointViewV1};
use std::path::{Path, PathBuf};

/// Explicit host-owned lists using the platform's path separator.
pub const LUA_ADAPTERS: &str = "METATORIO_LUA_ADAPTERS";
pub const LUA_INSPECTORS: &str = "METATORIO_LUA_INSPECTORS";
pub const LUA_PROFILES: &str = "METATORIO_LUA_PROFILES";

pub struct Extensions {
    games: Games,
    loaders: Loaders,
    pub inspections: Inspectors,
    pub compilers: Compilers,
}

fn configured_paths(key: &str) -> Vec<PathBuf> {
    std::env::var_os(key)
        .filter(|paths| !paths.is_empty())
        .map(|paths| std::env::split_paths(&paths).collect())
        .unwrap_or_default()
}

impl Extensions {
    pub fn games(&self) -> &Games {
        &self.games
    }

    /// Adapters are bound to this game installation. Replacing the entire
    /// group would allow activity commands to bypass its editor selection.
    pub fn loaders(&self) -> &Loaders {
        &self.loaders
    }
    pub fn into_loaders(self) -> Loaders {
        self.loaders
    }

    /// Take all groups together. A host must verify the catalog and game
    /// installation match before it mounts a workspace.
    pub fn into_parts(self) -> (Games, Loaders, Inspectors, Compilers) {
        (self.games, self.loaders, self.inspections, self.compilers)
    }
    pub fn configured_profiles() -> Result<Compilers, String> {
        Self::profiles(configured_paths(LUA_PROFILES))
    }

    pub fn profiles(
        paths: impl IntoIterator<Item = impl AsRef<Path>>,
    ) -> Result<Compilers, String> {
        let mut app = App::new();
        install_paths(&mut app, paths, LUA_PROFILES, "规则扩展", scripts::PROFILE)?;
        finish(app, Compilers::assemble)
    }
    /// All extension groups may also come from a single caller-owned app.
    pub fn assemble(app: App) -> Result<Extensions, String> {
        finish(app, |slots| {
            let games = Games::assemble(slots)?;
            games.bind_adapters(slots)?;
            let inspections = Inspectors::for_games(&games, slots)?;
            Ok(Extensions {
                games,
                loaders: Loaders::assemble(slots)?,
                inspections,
                compilers: Compilers::assemble(slots)?,
            })
        })
    }
}

/// A product chooses how to bootstrap each group. In particular an
/// inspection failure must not prevent reopening and saving existing files.
/// Embedders may instead supply a complete App to Extensions::assemble.
#[derive(Clone, Copy)]
pub struct Distribution {
    /// Embedded hosts explicitly install code, ignoring machine preferences.
    pub games: fn(&mut App),
    /// Desktop, shell and detached hosts share one product-owned installer.
    pub configured_games: fn() -> Result<Games, String>,
    pub catalog: fn(&mut App),
    pub inspectors: fn() -> Result<App, String>,
    pub startup_example: Option<&'static str>,
}

impl Distribution {
    /// Install only the declared groups, without reading the environment.
    pub fn install(&self) -> Result<Extensions, String> {
        self.with_lua(std::iter::empty::<PathBuf>())
    }

    /// Single-shot activity commands must not install unrelated analysis
    /// scripts. A loaded document or a remote request never picks the path.
    pub fn configured_loaders(&self) -> Result<Loaders, String> {
        self.loaders_for_installation(&(self.configured_games)()?)
    }

    pub fn loaders_for_installation(&self, games: &Games) -> Result<Loaders, String> {
        self.bundled_loaders(games, configured_paths(LUA_ADAPTERS))
    }

    /// A broken optional group cannot replace or disable the built-ins.
    pub fn configured_inspections(&self, games: &Games) -> Result<Inspectors, String> {
        self.inspection_group_for(games, configured_paths(LUA_INSPECTORS))
    }

    pub fn inspection_group_for(
        &self,
        games: &Games,
        paths: impl IntoIterator<Item = impl AsRef<Path>>,
    ) -> Result<Inspectors, String> {
        match self.inspectors_for(games, paths) {
            Ok(inspections) => Ok(inspections),
            Err(error) => {
                let mut app = (self.inspectors)()?;
                app.provide::<dyn Inspector>(Node::new(
                    "lua:configuration",
                    Box::new(Rejected(error)),
                ));
                self.finish_inspections(app, games)
            }
        }
    }

    /// Strict assembly for custom hosts. No partially installed group can
    /// escape on a missing manifest, an invalid script or a duplicate ID.
    pub fn inspectors(
        &self,
        paths: impl IntoIterator<Item = impl AsRef<Path>>,
    ) -> Result<Inspectors, String> {
        self.inspectors_for(&Games::default(), paths)
    }

    fn finish_inspections(&self, app: App, games: &Games) -> Result<Inspectors, String> {
        finish(app, |slots| Inspectors::for_games(games, slots))
    }

    pub fn inspectors_for(
        &self,
        games: &Games,
        paths: impl IntoIterator<Item = impl AsRef<Path>>,
    ) -> Result<Inspectors, String> {
        let mut app = (self.inspectors)()?;
        install_paths(
            &mut app,
            paths,
            LUA_INSPECTORS,
            "Lua 分析插件",
            scripts::INSPECTOR,
        )?;
        self.finish_inspections(app, games)
    }

    /// Only the native registration may declare the reserved decoder
    /// and its revision. An optional script cannot replace it or prevent
    /// freezing an existing catalogue. Recovery uses Loaders::portable().
    pub fn for_loader(&self, id: &str) -> Result<Loaders, String> {
        if id == loaders::DEFAULT_ID {
            finish(App::new().add(self.catalog), Loaders::assemble)
        } else {
            self.configured_loaders()
        }
    }

    pub fn with_lua(
        &self,
        paths: impl IntoIterator<Item = impl AsRef<Path>>,
    ) -> Result<Extensions, String> {
        let games = finish(App::new().add(self.games), Games::assemble)?;
        let loaders = self.bundled_loaders(&games, paths)?;
        self.assemble_groups(games, loaders)
    }

    /// Bind the bundled editors and native loaders to this exact set of
    /// game providers. For a minimal host, assemble the app directly.
    pub fn with_games(
        &self,
        games: Games,
        paths: impl IntoIterator<Item = impl AsRef<Path>>,
    ) -> Result<Extensions, String> {
        let loaders = self.loaders_for(&games, paths)?;
        self.assemble_groups(games, loaders)
    }

    fn assemble_groups(&self, games: Games, loaders: Loaders) -> Result<Extensions, String> {
        Ok(Extensions {
            loaders,
            inspections: self.inspectors_for(&games, std::iter::empty::<PathBuf>())?,
            games,
            compilers: Compilers::default(),
        })
    }

    pub fn loaders(
        &self,
        paths: impl IntoIterator<Item = impl AsRef<Path>>,
    ) -> Result<Loaders, String> {
        self.bundled_loaders(&finish(App::new().add(self.games), Games::assemble)?, paths)
    }

    // Opening the packaged example is an explicit application decision.
    // An embedded host must never execute a plugin's example by accident.
    fn bundled_loaders(
        &self,
        games: &Games,
        paths: impl IntoIterator<Item = impl AsRef<Path>>,
    ) -> Result<Loaders, String> {
        let loaders = self.loaders_for(games, paths)?;
        match self.startup_example {
            Some(id) => loaders.with_startup_example(id),
            None => Ok(loaders),
        }
    }

    pub fn loaders_for(
        &self,
        games: &Games,
        paths: impl IntoIterator<Item = impl AsRef<Path>>,
    ) -> Result<Loaders, String> {
        load_adapters(App::new().add(self.catalog), games, paths)
    }
}

/// Bind activity adapters to an existing installation, without adding any product examples.
pub fn portable_loaders(games: &Games) -> Result<Loaders, String> {
    load_adapters(
        App::new().add(loaders::install),
        games,
        std::iter::empty::<PathBuf>(),
    )
}

fn load_adapters(
    mut app: App,
    games: &Games,
    paths: impl IntoIterator<Item = impl AsRef<Path>>,
) -> Result<Loaders, String> {
    install_paths(
        &mut app,
        paths,
        LUA_ADAPTERS,
        "Lua 加载器",
        scripts::ADAPTER,
    )?;
    finish(app, |slots| {
        games.bind_adapters(slots)?;
        Loaders::assemble(slots)
    })
}

/// Report a rejected group on the same surface as a runtime script error.
/// The original solution and the other groups are still usable.
struct Rejected(String);
impl Inspector for Rejected {
    fn inspect(&self, _: &PointViewV1<'_>) -> Result<Option<Findings>, String> {
        Err(self.0.clone())
    }
}

type Installer = fn(&mut App, &Path) -> Result<(), String>;

fn install_paths(
    app: &mut App,
    paths: impl IntoIterator<Item = impl AsRef<Path>>,
    key: &str,
    kind: &str,
    install: Option<Installer>,
) -> Result<(), String> {
    for path in paths {
        let path = path.as_ref();
        if !path.is_absolute() {
            return Err(format!("{key} 需要绝对路径，收到 {path:?}"));
        }
        let load = install.ok_or_else(|| format!("当前构建未启用 Lua，无法加载 {key}"))?;
        load(app, path).map_err(|e| format!("{kind} {} — {e}", path.display()))?;
    }
    Ok(())
}

#[cfg(feature = "lua")]
mod scripts {
    use super::*;
    pub const PROFILE: Option<Installer> = Some(Compilers::install);
    pub const INSPECTOR: Option<Installer> = Some(inspection::install);
    pub const ADAPTER: Option<Installer> = Some(|app, path| {
        app.provide::<metatorio_activity_io::loaders::Adapter>(metatorio_lua::load(path)?);
        Ok(())
    });
}

#[cfg(not(feature = "lua"))]
mod scripts {
    use super::Installer;
    pub const PROFILE: Option<Installer> = None;
    pub const INSPECTOR: Option<Installer> = None;
    pub const ADAPTER: Option<Installer> = None;
}
