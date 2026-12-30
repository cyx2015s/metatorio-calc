//! Bind the games selected by an executable to its finite model tools.
//! No dependency on any particular workspace or script interpreter.
use crate::{
    game::{Readers, reader},
    loaders::{self, Adapter, Loaders},
};
use ecs_app::App;
use metatorio_games::{Games, Provider, finish};
use std::path::Path;

/// Host configuration only. Documents can select an installed ID, never a path.
pub const LUA_ADAPTERS: &str = "METATORIO_LUA_ADAPTERS";

#[derive(Clone, Copy)]
pub struct CatalogHost {
    select: fn() -> Result<Games, String>,
    catalog: fn(&mut App),
    read: Option<fn(&Path) -> Result<Adapter, String>>,
    /// Set only for a distribution's own trusted example.
    startup_example: Option<&'static str>,
}

/// Publish both views of a single host selection. A failed optional loader
/// group must not prevent opening other games or a portable catalogue.
pub struct Installation {
    pub games: Result<Games, String>,
    pub loaders: Result<Loaders, String>,
}

fn has_readers(games: &Games) -> bool {
    games.contributors::<Readers>().is_ok_and(|r| !r.is_empty())
}

impl CatalogHost {
    pub const fn new(
        select: fn() -> Result<Games, String>,
        catalog: fn(&mut App),
        read: Option<fn(&Path) -> Result<Adapter, String>>,
        startup_example: Option<&'static str>,
    ) -> Self {
        Self {
            select,
            catalog,
            read,
            startup_example,
        }
    }

    /// A document-only host still shares the activity loader namespace
    /// when an active reader can be addressed through both entry points.
    pub fn configured_games(&self) -> Result<Games, String> {
        let games = (self.select)()?;
        if has_readers(&games) {
            self.install(games).games
        } else {
            Ok(games)
        }
    }

    pub fn configured(&self) -> Installation {
        match (self.select)() {
            Ok(games) => self.install(games),
            Err(e) => Installation {
                games: Err(e.clone()),
                loaders: Err(e),
            },
        }
    }

    fn install(&self, mut games: Games) -> Installation {
        // Bind once, after provider selection. A script and a native game
        // can each be valid yet publish the same loader ID. Quarantine the
        // complete active group on failure so neither surface can run it.
        let bound = self.bind(&games);
        let published = if let Err(reason) = &bound
            && has_readers(&games)
        {
            games.reject_group::<Readers>(reason.clone())
        } else {
            Ok(())
        };
        Installation {
            games: published.map(|()| games),
            // Choosing a startup example is unrelated to reader validity.
            loaders: bound.and_then(|ls| self.startup(ls)),
        }
    }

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
        self.startup(self.bind(games)?)
    }

    fn startup(&self, loaders: Loaders) -> Result<Loaders, String> {
        match self.startup_example {
            Some(id) => loaders.with_startup_example(id),
            None => Ok(loaders),
        }
    }

    /// Recovery of an existing catalogue is independent of plugin health.
    /// Do not even initialize third-party code for this path.
    pub fn for_loader(&self, id: &str) -> Result<Loaders, String> {
        if id == loaders::DEFAULT_ID {
            finish(App::new().add(self.catalog), Loaders::assemble)
        } else {
            self.configured().loaders
        }
    }
}

pub fn bind(catalog: fn(&mut App), games: &Games) -> Result<Loaders, String> {
    finish(App::new().add(catalog), |slots| {
        games.bind_adapters(slots)?;
        Loaders::assemble(slots)
    })
}
