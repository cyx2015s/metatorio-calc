//! Bind the games selected by an executable to its finite model tools.
//! No dependency on any particular workspace or script interpreter.
use crate::{
    game::reader,
    loaders::{self, Adapter, Loaders},
};
use ecs_app::App;
use metatorio_games::{Games, Provider, finish};
use std::path::Path;

/// Host configuration only. Documents can select an installed ID, never a path.
pub const LUA_ADAPTERS: &str = "METATORIO_LUA_ADAPTERS";

#[derive(Clone, Copy)]
pub struct CatalogHost {
    pub catalog: fn(&mut App),
    pub read: Option<fn(&Path) -> Result<Adapter, String>>,
    /// Set only for a distribution's own trusted example.
    pub startup_example: Option<&'static str>,
}

impl CatalogHost {
    /// Freeze every explicitly installed reader before publishing any of
    /// them. Their editors and examples use exactly the same installation.
    pub fn extend(
        &self,
        games: &Games,
        paths: impl IntoIterator<Item = impl AsRef<Path>>,
    ) -> Result<Games, String> {
        let mut app = App::new();
        for path in paths {
            let path = path.as_ref();
            if !path.is_absolute() {
                return Err(format!("{LUA_ADAPTERS} 需要绝对路径，收到 {path:?}"));
            }
            let load = self
                .read
                .ok_or_else(|| format!("当前构建未启用 Lua，无法加载 {LUA_ADAPTERS}"))?;
            let provider = load(path)
                .and_then(reader)
                .map_err(|e| format!("Lua 加载器 {} — {e}", path.display()))?;
            app.provide::<Provider>(provider);
        }
        finish(app, |slots| games.extend(slots))
    }

    /// Embedded hosts do not automatically open the product example.
    pub fn bind(&self, games: &Games) -> Result<Loaders, String> {
        bind(self.catalog, games)
    }

    pub fn bundled(&self, games: &Games) -> Result<Loaders, String> {
        let loaders = self.bind(games)?;
        match self.startup_example {
            Some(id) => loaders.with_startup_example(id),
            None => Ok(loaders),
        }
    }

    /// Recovery of an existing catalogue is independent of plugin health.
    /// Do not even initialize third-party code for this path.
    pub fn for_loader(
        &self,
        id: &str,
        configured: impl FnOnce() -> Result<Games, String>,
    ) -> Result<Loaders, String> {
        if id == loaders::DEFAULT_ID {
            finish(App::new().add(self.catalog), Loaders::assemble)
        } else {
            self.bundled(&configured()?)
        }
    }
}

pub fn bind(catalog: fn(&mut App), games: &Games) -> Result<Loaders, String> {
    finish(App::new().add(catalog), |slots| {
        games.bind_adapters(slots)?;
        Loaders::assemble(slots)
    })
}
