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
            for field in imports.take::<InspectionRegistry>() {
                host.provide::<InspectionRegistry>(field)?;
            }
            Ok(())
        })?;
        let mut loader = Self::assemble(games, host)?;
        add_fields(&mut loader.settings)?;
        Ok(loader)
    }

    pub(super) fn assemble(games: &Games, imports: &mut Slots<'_>) -> Result<Self, String> {
        let passes = CatalogPasses::assemble(imports)?;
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
        let id = metatorio_data::profile::context_id(raw);
        let store = metatorio_data::dump::parse_with(raw, |b| self.passes.attach(b))?.store;
        Project::from_import(
            self.games.clone(),
            file,
            id,
            store,
            selection,
            &self.settings,
        )
    }
}
