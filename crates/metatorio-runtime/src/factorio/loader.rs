//! One installation per reader. Combine native declarations with optional
//! host passes before ordering them, and bind the settings before importing
//! the first project. A loader never accepts a caller-supplied context ID.
use super::{CatalogPass, CatalogPasses, Project, Selection};
use crate::{ProjectImport, settings::InspectionRegistry};
use ecs_app::Slots;
use metatorio_games::Games;

pub struct ProjectLoader {
    games: Games,
    passes: CatalogPasses,
    settings: InspectionRegistry,
}

impl ProjectLoader {
    /// Capture a prepared workspace. Replaying prepare would reconstruct
    /// private host imports and give catalog passes different identities.
    pub fn installed(runtime: &crate::Runtime) -> Self {
        Self {
            games: runtime.games().clone(),
            passes: runtime.catalog_passes().clone(),
            settings: runtime.state().inspection_registry().as_ref().clone(),
        }
    }

    /// A standalone runtime has no additional host passes or fields.
    pub fn for_games(games: &Games) -> Result<Self, String> {
        let mut loader = None;
        games.prepare::<Project>(|slots| {
            loader = Some(Self::assemble(games, slots)?);
            Ok(())
        })?;
        loader.ok_or_else(|| "当前宿主没有安装 Factorio 工程读取器".into())
    }

    /// Assemble an embedded workspace once. Only slots understood by the
    /// native reader are forwarded. In particular a provider cannot claim
    /// the host's tools or inject another inspector through an import hook.
    pub fn for_workspace(
        games: &Games,
        host: &mut Slots<'_>,
        add_fields: impl FnOnce(&mut InspectionRegistry) -> Result<(), String>,
    ) -> Result<Self, String> {
        games.prepare::<Project>(|imports| {
            for pass in imports.take::<dyn CatalogPass>() {
                host.provide::<dyn CatalogPass>(pass)?;
            }
            for producer in imports.take::<super::processes::Registration>() {
                host.provide::<super::processes::Registration>(producer)?;
            }
            for field in imports.take::<InspectionRegistry>() {
                host.provide::<InspectionRegistry>(field)?;
            }
            Ok(())
        })?;
        // Standalone inspectors can operate with no reader. Never bind an
        // unrelated game's algorithms to an unprepared Factorio runtime.
        let empty = Games::default();
        let mut loader = Self::assemble(
            if games.contains_document::<Project>() {
                games
            } else {
                &empty
            },
            host,
        )?;
        add_fields(&mut loader.settings)?;
        Ok(loader)
    }

    pub(super) fn assemble(games: &Games, imports: &mut Slots<'_>) -> Result<Self, String> {
        let passes = CatalogPasses::assemble(games, imports)?;
        let mut settings = InspectionRegistry::default();
        for register in imports.take::<InspectionRegistry>() {
            register(&mut settings).map_err(|e| e.to_string())?;
        }
        Ok(Self {
            games: games.clone(),
            passes,
            settings,
        })
    }

    pub fn games(&self) -> &Games {
        &self.games
    }

    pub fn catalog_passes(&self) -> &CatalogPasses {
        &self.passes
    }

    pub fn settings(&self) -> &InspectionRegistry {
        &self.settings
    }

    /// Offline tools use the same migration and context checks as an open
    /// session. Hash and compile the exact same bytes with the pinned passes.
    pub fn open(
        &self,
        file: ProjectImport,
        raw: &[u8],
        selection: Selection,
    ) -> Result<Project, String> {
        if !self.games.contains_document::<Project>() {
            return Err("当前宿主没有安装 Factorio 工程读取器".into());
        }
        let source = metatorio_data::dump::Source::new(raw);
        let id = source.id().to_owned();
        let store = source.parse_with(|b| self.passes.attach(b))?.store;
        Project::from_import(self, file, id, store, selection)
    }
}
