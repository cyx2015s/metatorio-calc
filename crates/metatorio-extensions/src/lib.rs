//! Factorio workspace rules and inspection providers. The application
//! selects the games before assembling these groups.

#[cfg(feature = "lua")]
mod inspection;
pub mod profiles;
use crate::profiles::Compilers;

use ecs_app::{App, order::Node};
pub use metatorio_games::select_providers;
use metatorio_games::{Games, finish};
use metatorio_runtime::analysis::inspection::{Findings, Inspector, Inspectors, PointViewV1};
use std::path::{Path, PathBuf};

/// Explicit host-owned lists using the platform's path separator.
pub const LUA_INSPECTORS: &str = "METATORIO_LUA_INSPECTORS";
pub const LUA_PROFILES: &str = "METATORIO_LUA_PROFILES";

pub struct Extensions {
    games: Games,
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

    pub fn into_parts(self) -> (Games, Inspectors, Compilers) {
        (self.games, self.inspections, self.compilers)
    }

    /// Explicit SDK installation. Product commands use their distribution's
    /// selected readers even when a user supplies a path on the command line.
    pub fn profiles(
        paths: impl IntoIterator<Item = impl AsRef<Path>>,
    ) -> Result<Compilers, String> {
        WorkspaceScripts::LUA.profiles(paths)
    }
    /// All extension groups may also come from a single caller-owned app.
    pub fn assemble(app: App) -> Result<Extensions, String> {
        finish(app, |slots| {
            let games = Games::assemble(slots)?;
            let inspections = Inspectors::for_games(&games, slots)?;
            Ok(Extensions {
                games,
                inspections,
                compilers: Compilers::assemble(slots)?,
            })
        })
    }
}

/// Local manifest readers selected by the executable. A dependency may
/// compile Lua support without granting either reader to this workspace.
#[derive(Clone, Copy)]
pub struct WorkspaceScripts {
    pub profile: Option<Installer>,
    pub inspector: Option<Installer>,
}

impl WorkspaceScripts {
    pub const DISABLED: Self = Self {
        profile: None,
        inspector: None,
    };

    #[cfg(feature = "lua")]
    pub const LUA: Self = Self {
        profile: Some(Compilers::install),
        inspector: Some(inspection::install),
    };
    #[cfg(not(feature = "lua"))]
    const LUA: Self = Self::DISABLED;

    pub fn profiles(
        &self,
        paths: impl IntoIterator<Item = impl AsRef<Path>>,
    ) -> Result<Compilers, String> {
        let mut app = App::new();
        install_paths(&mut app, paths, LUA_PROFILES, "规则扩展", self.profile)?;
        finish(app, Compilers::assemble)
    }
}

/// A product chooses how to bootstrap each group. In particular an
/// inspection failure must not prevent reopening and saving existing files.
/// Embedders may instead supply a complete App to Extensions::assemble.
#[derive(Clone, Copy)]
pub struct Distribution {
    /// Embedded hosts explicitly install code, ignoring machine preferences.
    pub games: fn(&mut App),
    pub configured_games: fn() -> Result<Games, String>,
    pub inspectors: fn() -> Result<App, String>,
    pub scripts: WorkspaceScripts,
}

impl Distribution {
    /// Install only the declared groups, without reading the environment.
    pub fn install(&self) -> Result<Extensions, String> {
        self.with_games(finish(App::new().add(self.games), Games::assemble)?)
    }

    pub fn configured_profiles(&self) -> Result<Compilers, String> {
        self.scripts.profiles(configured_paths(LUA_PROFILES))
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
            self.scripts.inspector,
        )?;
        self.finish_inspections(app, games)
    }

    pub fn with_games(&self, games: Games) -> Result<Extensions, String> {
        Ok(Extensions {
            inspections: self.inspectors_for(&games, std::iter::empty::<PathBuf>())?,
            games,
            compilers: Compilers::default(),
        })
    }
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
        let load = install.ok_or_else(|| format!("当前宿主未启用 Lua，无法加载 {key}"))?;
        load(app, path).map_err(|e| format!("{kind} {} — {e}", path.display()))?;
    }
    Ok(())
}
