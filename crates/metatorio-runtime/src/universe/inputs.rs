use super::{FactoryFrame, UniversePreview};
use metatorio_factorio_candidates::FactoryInputs;

impl crate::ProjectSnapshot {
    pub(crate) fn bind_factory<'a>(&'a self, frame: &'a FactoryFrame) -> FactoryInputs<'a> {
        FactoryInputs::bind(
            self.project,
            &self.games,
            &self.store,
            self.selected.factory_rules(),
            frame,
            self.resolve_accessibility(),
            self.base_game_state(),
        )
    }
}

impl crate::FactorySnapshot {
    pub fn factory_inputs(&self) -> FactoryInputs<'_> {
        self.bind_factory(self.frame())
    }

    /// Expand exactly the captured rows and effective research used by solve().
    pub fn preview(&self) -> UniversePreview {
        super::preview_selected(&self.factory_inputs())
    }
}
